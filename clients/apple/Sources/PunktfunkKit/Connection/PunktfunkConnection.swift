// Swift wrapper around the punktfunk-core C ABI's punktfunk/1 connection API.
//
// Threading contract (mirrors the C header): each plane has one puller thread. Video pulls
// nextAU() and nextHdrMeta(); each further screen's pump pulls nextScreenAU(); audio pulls
// withNextAudioPcm()/withAudioPlc(); feedback pulls nextRumbleCommand() and nextHidOutput() in
// turn; cursor pulls nextCursorShape()/nextCursorState(); nextClipboard() and nextHostTiming()
// each have their own. The core keeps per-plane borrow slots, so the planes never alias. send() is
// enqueue-only and safe alongside all of them.
// A borrowed pointer is valid only until the next call of the same kind, so every puller
// copies into an owned value.
//
// Trust: pass the pins the host is known by. `hostPins` reports what a connect held it to: show a
// person its `certificate` to compare, and once they agree save both pins for every later connect.
//
// close() is safe from any thread: it flags the pullers to exit at their next poll
// boundary, then takes the per-plane locks (each held across its blocking C poll), so the
// handle is never freed under an in-flight call — the C contract ("never close with a
// next_au/next_audio call in flight") is enforced here rather than left to callers. After
// close, the pull methods throw `.closed` and the threads unwind on their own.

import Foundation
import Network
import PunktfunkCore
import PunktfunkShared

// cbindgen's C17-compatible header spells the typedefs as plain integers
// (`typedef int32_t PunktfunkStatus`, `typedef uint8_t PunktfunkInputKind`) while the enum
// constants import as a distinct same-named Swift type — bridge by raw value once here.
private let statusOK: Int32 = PUNKTFUNK_STATUS_OK.rawValue
private let statusNoFrame: Int32 = PUNKTFUNK_STATUS_NO_FRAME.rawValue
private let statusClosed: Int32 = PUNKTFUNK_STATUS_CLOSED.rawValue

private let capsLog = ClientLog(category: "session")

/// The screens a connect asks the host for, screen 0 first; none for one picture. `views` holds
/// the size each is shown at when smaller than its mode, zero for none.
public struct ScreenAsk: Sendable {
    let records: [PunktfunkScreen]
    let views: [PunktfunkScreenView]
    /// Each further screen's area and panel size; zero for none.
    let areas: [PunktfunkScreenArea]
    public static let none = ScreenAsk(records: [], views: [], areas: [])
}

/// The size a picture has on the glass and the size of the whole monitor it is on, both in
/// millimetres. Zero on a side is unknown, and a picture of unknown size states no monitor.
public struct PictureMM: Sendable {
    public let width: UInt16
    public let height: UInt16
    public let monitor: (width: UInt16, height: UInt16)

    public init(
        _ picture: (width: UInt16, height: UInt16) = (0, 0),
        monitor: (width: UInt16, height: UInt16) = (0, 0)
    ) {
        (width, height) = picture
        self.monitor = picture.width > 0 && picture.height > 0 ? monitor : (0, 0)
    }
}

/// One reassembled, FEC-recovered, decrypted access unit in the session's codec
/// (`PunktfunkConnection.videoCodec`).
public struct AccessUnit: Sendable {
    /// The AU's bytes: a copy, or with `inPlace` a view of the lender's slot that holds until
    /// the next pull.
    public let data: Data
    /// Where the AU lies in memory the embedder lent (`setAccessUnitMemory`): the lender's
    /// token for the slot and the byte offset from the lender's base. The decoder reads it
    /// there until the lender frees the slot.
    public struct InPlace: Sendable {
        public let token: UInt64
        public let offset: Int
        public let count: Int
    }
    public let inPlace: InPlace?
    public var byteCount: Int { inPlace?.count ?? data.count }
    public let ptsNs: UInt64
    public let frameIndex: UInt32
    public let flags: UInt32
    /// Client `CLOCK_REALTIME` instant the AU finished reassembly in the core (post-FEC,
    /// decrypted — `PunktfunkFrame.received_ns`) — the **received** measurement point of
    /// design/stats-unification.md. NOT the pull instant, which would fold the pre-decode
    /// hand-off wait into the network term. The decode stage is `decodedNs - receivedNs`,
    /// both client-local (no skew offset applies).
    public let receivedNs: Int64
    /// Client `CLOCK_REALTIME` instant this pull returned. `pulledNs - receivedNs` is the
    /// client-queue wait (kernel hand-off + FrameChannel dwell) — the term the HUD splits out
    /// so a client-side standing backlog can never masquerade as network latency again.
    public let pulledNs: Int64

    /// The stream's format changed at this AU: rebuild the decoder for the connection's codec,
    /// colour, depth and chroma, which already read the new one, before decoding it.
    public var newFormat: Bool { flags & UInt32(PUNKTFUNK_FRAME_NEW_FORMAT) != 0 }

    /// `pulledNs` defaults to `receivedNs` (zero queue wait) for callers with no pull instant —
    /// the synthetic probe AUs and decode tests, where the split is meaningless.
    public init(
        data: Data, ptsNs: UInt64, frameIndex: UInt32, flags: UInt32,
        receivedNs: Int64, pulledNs: Int64? = nil, inPlace: InPlace? = nil
    ) {
        self.data = data
        self.inPlace = inPlace
        self.ptsNs = ptsNs
        self.frameIndex = frameIndex
        self.flags = flags
        self.receivedNs = receivedNs
        self.pulledNs = pulledNs ?? receivedNs
    }

    /// The same access unit with its bytes replaced — a concealed rewrite of the same length.
    public func replacing(data: Data) -> AccessUnit {
        AccessUnit(
            data: data, ptsNs: ptsNs, frameIndex: frameIndex, flags: flags,
            receivedNs: receivedNs, pulledNs: pulledNs)
    }
}

/// Memory the core assembles access units in, one slot per AU, so a decoder reads each AU
/// where it was written. `take` and `release` run on core threads and must return at once;
/// `locate` runs on the pump thread.
public protocol AccessUnitMemory: AnyObject {
    /// A writable buffer of at least `count` bytes and its token, or nil for the heap.
    func take(_ count: Int) -> (base: UnsafeMutableRawPointer, count: Int, token: UInt64)?
    /// The core is done with the buffer `token` names.
    func release(_ token: UInt64)
    /// The slot `pointer` lies in and its byte offset from the lender's base, or nil for
    /// memory that is not the lender's.
    func locate(_ pointer: UnsafeRawPointer) -> (token: UInt64, offset: Int)?
}

/// The lender behind the C callbacks' `userdata`, with a count of the buffers it has lent the core.
private final class AccessUnitMemoryBox {
    let memory: AccessUnitMemory
    private let lock = NSLock()
    private var lentBuffers = 0
    private var asked = false

    init(_ memory: AccessUnitMemory) { self.memory = memory }

    /// The core asked for a buffer: this lender is the one it assembles in.
    func lend() {
        lock.lock()
        asked = true
        lentBuffers += 1
        lock.unlock()
    }

    func returned() {
        lock.lock()
        lentBuffers -= 1
        lock.unlock()
    }

    var wasAsked: Bool {
        lock.lock()
        defer { lock.unlock() }
        return asked
    }

    var holdsBuffers: Bool {
        lock.lock()
        defer { lock.unlock() }
        return lentBuffers > 0
    }
}

private let accessUnitTake:
    @convention(c) (UnsafeMutableRawPointer?, UInt, UnsafeMutablePointer<PunktfunkAuStore>?) -> Bool = {
        userdata, count, out in
        guard let userdata, let out else { return false }
        let box = Unmanaged<AccessUnitMemoryBox>.fromOpaque(userdata).takeUnretainedValue()
        box.lend()
        guard let slot = box.memory.take(Int(count)) else {
            box.returned()
            return false
        }
        out.pointee = PunktfunkAuStore(
            data: slot.base.assumingMemoryBound(to: UInt8.self), len: UInt(slot.count),
            token: slot.token)
        return true
    }

private let accessUnitRelease: @convention(c) (UnsafeMutableRawPointer?, UInt64) -> Void = {
    userdata, token in
    guard let userdata else { return }
    let box = Unmanaged<AccessUnitMemoryBox>.fromOpaque(userdata).takeUnretainedValue()
    box.memory.release(token)
    box.returned()
}

/// The lenders the core was given. One stays until a later one has been asked for a buffer, so
/// the core takes from it no more, and every buffer it lent is back. Under `pumpLock`.
final class AccessUnitLenders {
    private var boxes: [AccessUnitMemoryBox] = []

    var retained: Int { boxes.count }

    /// Hands `install` the callbacks for `memory`; the lender is kept when it returns true.
    func lend(_ memory: AccessUnitMemory, install: (inout PunktfunkAuMemory) -> Bool) -> Bool {
        let box = AccessUnitMemoryBox(memory)
        var callbacks = PunktfunkAuMemory(
            take: accessUnitTake, release: accessUnitRelease,
            userdata: Unmanaged.passUnretained(box).toOpaque())
        guard install(&callbacks) else { return false }
        boxes.append(box)
        return true
    }

    /// Drops the lenders nothing can call. The core installs a lender on its own thread some
    /// time after `install`, and assembles in the newest one it has been given.
    func sweep() {
        guard let newest = boxes.lastIndex(where: { $0.wasAsked }) else { return }
        boxes = boxes[..<newest].filter { $0.holdsBuffers } + boxes[newest...]
    }

    /// For after the core's threads are joined.
    func removeAll() { boxes.removeAll() }
}

/// One raw audio packet as it came off the wire. The app reads decoded PCM from `withNextAudioPcm`;
/// this form is for tests (`nextAudio`).
public struct AudioPacket: Sendable {
    public let data: Data
    public let ptsNs: UInt64
    public let seq: UInt32
}

public enum PunktfunkClientError: Error {
    /// Connect failed — wrong host/port, timeout, or a certificate-pin mismatch.
    case connectFailed
    /// `pinSHA256` was non-nil but not exactly 32 bytes. Failing closed: connecting
    /// unpinned when the caller asked for verification would be a silent trust downgrade.
    case invalidPin
    /// Pairing rejected — wrong PIN.
    case wrongPIN
    case closed
    case status(Int32)
    /// The host deliberately turned the attempt away and said why (its typed QUIC
    /// application close) — distinct from `.connectFailed` (unreachable/timeout) so the UI
    /// can show the stated reason instead of blaming the network. `said` is the host's own
    /// sentence when it sent one, which outranks the typed reason's wording.
    case rejected(HostRejection, said: String? = nil)
    /// A join through an invite led to no host.
    case invite(InviteFailure)
}

/// Why a host turned a connect/pair attempt away — decoded from the
/// `PUNKTFUNK_STATUS_REJECTED_*` block. Lets the UI say "approve the request on the host"
/// or "pairing isn't armed" instead of a generic "could not connect".
public enum HostRejection: Sendable {
    case pairingNotArmed
    case pairingBoundToOtherDevice
    case pairingRateLimited
    case identityRequired
    case denied
    case approvalTimeout
    case superseded
    case wireVersionMismatch
    case busy
    /// This device's access grant expired (per-client access §4) — at connect (an expired
    /// record races the knock path), or as the typed close ending a live session.
    case accessExpired
    /// The Hello asked to launch a title but this device's grants exclude `LAUNCH` — refused
    /// at the handshake so the user gets a sentence, not a bare desktop they didn't ask for.
    case launchNotPermitted
    /// A host power action (`design/host-actions.md`) is ending every session: the host is
    /// going to sleep or shutting down, deliberately, not failing.
    case hostPower
    /// The host accepted the connection and then failed to bring the stream up — no encoder
    /// for the codec, pf-vdisplay missing, capture open failed. Everything host-side funnels
    /// here, so the cause is in the host's log, not on this device. The host is reachable:
    /// nothing here calls for Wake-on-LAN.
    case setupFailed
    /// The hello named a profile the host doesn't list. The saved pick is stale: the app drops it.
    case profileUnknown
    case noSeat
    case seatOccupied
    case seatUnavailable
    /// The profile is on a person's own account and needs its password, or refused the unlock
    /// this connect sent. A close with no sentence means the password is needed; one with a
    /// sentence is the refusal.
    case profileLocked
    /// The host shows an ML-DSA-87 certificate and this device's record of it has only the
    /// P-256 one, or the host no longer knows this device's. Only a PIN pairing starts them over.
    case pairAgain
    /// The host has no ML-DSA-87 certificate, or takes none from a device: it runs too old a
    /// version for this app.
    case hostNeedsUpdate
    /// Another device took the profile over, which ended this stream.
    case takenOver

    init?(status: Int32) {
        switch status {
        case PUNKTFUNK_STATUS_REJECTED_NOT_ARMED.rawValue: self = .pairingNotArmed
        case PUNKTFUNK_STATUS_REJECTED_BOUND_OTHER.rawValue: self = .pairingBoundToOtherDevice
        case PUNKTFUNK_STATUS_REJECTED_RATE_LIMITED.rawValue: self = .pairingRateLimited
        case PUNKTFUNK_STATUS_REJECTED_IDENTITY_REQUIRED.rawValue: self = .identityRequired
        case PUNKTFUNK_STATUS_REJECTED_DENIED.rawValue: self = .denied
        case PUNKTFUNK_STATUS_REJECTED_APPROVAL_TIMEOUT.rawValue: self = .approvalTimeout
        case PUNKTFUNK_STATUS_REJECTED_SUPERSEDED.rawValue: self = .superseded
        case PUNKTFUNK_STATUS_REJECTED_WIRE_VERSION.rawValue: self = .wireVersionMismatch
        case PUNKTFUNK_STATUS_REJECTED_BUSY.rawValue: self = .busy
        case PUNKTFUNK_STATUS_REJECTED_ACCESS_EXPIRED.rawValue: self = .accessExpired
        case PUNKTFUNK_STATUS_REJECTED_LAUNCH_NOT_PERMITTED.rawValue: self = .launchNotPermitted
        case PUNKTFUNK_STATUS_REJECTED_HOST_POWER.rawValue: self = .hostPower
        case PUNKTFUNK_STATUS_REJECTED_SETUP_FAILED.rawValue: self = .setupFailed
        case PUNKTFUNK_STATUS_REJECTED_PROFILE_UNKNOWN.rawValue: self = .profileUnknown
        case PUNKTFUNK_STATUS_REJECTED_NO_SEAT.rawValue: self = .noSeat
        case PUNKTFUNK_STATUS_REJECTED_SEAT_OCCUPIED.rawValue: self = .seatOccupied
        case PUNKTFUNK_STATUS_REJECTED_SEAT_UNAVAILABLE.rawValue: self = .seatUnavailable
        case PUNKTFUNK_STATUS_REJECTED_PROFILE_LOCKED.rawValue: self = .profileLocked
        case PUNKTFUNK_STATUS_REJECTED_PAIR_AGAIN.rawValue: self = .pairAgain
        case PUNKTFUNK_STATUS_REJECTED_HOST_NEEDS_UPDATE.rawValue: self = .hostNeedsUpdate
        case PUNKTFUNK_STATUS_REJECTED_TAKEN_OVER.rawValue: self = .takenOver
        default: return nil
        }
    }

    /// The status this rejection decodes from: the inverse of `init(status:)`.
    var status: Int32 {
        switch self {
        case .pairingNotArmed: return PUNKTFUNK_STATUS_REJECTED_NOT_ARMED.rawValue
        case .pairingBoundToOtherDevice: return PUNKTFUNK_STATUS_REJECTED_BOUND_OTHER.rawValue
        case .pairingRateLimited: return PUNKTFUNK_STATUS_REJECTED_RATE_LIMITED.rawValue
        case .identityRequired: return PUNKTFUNK_STATUS_REJECTED_IDENTITY_REQUIRED.rawValue
        case .denied: return PUNKTFUNK_STATUS_REJECTED_DENIED.rawValue
        case .approvalTimeout: return PUNKTFUNK_STATUS_REJECTED_APPROVAL_TIMEOUT.rawValue
        case .superseded: return PUNKTFUNK_STATUS_REJECTED_SUPERSEDED.rawValue
        case .wireVersionMismatch: return PUNKTFUNK_STATUS_REJECTED_WIRE_VERSION.rawValue
        case .busy: return PUNKTFUNK_STATUS_REJECTED_BUSY.rawValue
        case .accessExpired: return PUNKTFUNK_STATUS_REJECTED_ACCESS_EXPIRED.rawValue
        case .launchNotPermitted: return PUNKTFUNK_STATUS_REJECTED_LAUNCH_NOT_PERMITTED.rawValue
        case .hostPower: return PUNKTFUNK_STATUS_REJECTED_HOST_POWER.rawValue
        case .setupFailed: return PUNKTFUNK_STATUS_REJECTED_SETUP_FAILED.rawValue
        case .profileUnknown: return PUNKTFUNK_STATUS_REJECTED_PROFILE_UNKNOWN.rawValue
        case .noSeat: return PUNKTFUNK_STATUS_REJECTED_NO_SEAT.rawValue
        case .seatOccupied: return PUNKTFUNK_STATUS_REJECTED_SEAT_OCCUPIED.rawValue
        case .seatUnavailable: return PUNKTFUNK_STATUS_REJECTED_SEAT_UNAVAILABLE.rawValue
        case .profileLocked: return PUNKTFUNK_STATUS_REJECTED_PROFILE_LOCKED.rawValue
        case .pairAgain: return PUNKTFUNK_STATUS_REJECTED_PAIR_AGAIN.rawValue
        case .hostNeedsUpdate: return PUNKTFUNK_STATUS_REJECTED_HOST_NEEDS_UPDATE.rawValue
        case .takenOver: return PUNKTFUNK_STATUS_REJECTED_TAKEN_OVER.rawValue
        }
    }

    /// The sentence to show for this refusal, from the shared `host` messages.
    public var userMessage: String {
        switch self {
        case .pairingNotArmed: return String(localized: L10n.rejectNotArmed)
        case .pairingBoundToOtherDevice: return String(localized: L10n.rejectBoundOther)
        case .pairingRateLimited: return String(localized: L10n.rejectRateLimited)
        case .identityRequired: return String(localized: L10n.rejectIdentityRequired)
        case .denied: return String(localized: L10n.rejectDenied)
        case .approvalTimeout: return String(localized: L10n.rejectApprovalTimeout)
        case .superseded: return String(localized: L10n.rejectSuperseded)
        case .wireVersionMismatch: return String(localized: L10n.rejectWireVersion)
        case .busy: return String(localized: L10n.rejectBusy)
        case .accessExpired: return String(localized: L10n.rejectAccessExpired)
        case .launchNotPermitted: return String(localized: L10n.rejectLaunchNotPermitted)
        case .hostPower: return String(localized: L10n.rejectHostPower)
        case .setupFailed: return String(localized: L10n.rejectSetupFailed)
        case .profileUnknown: return String(localized: L10n.rejectProfileUnknown)
        case .noSeat: return String(localized: L10n.rejectNoSeat)
        case .seatOccupied: return String(localized: L10n.rejectSeatOccupied)
        case .seatUnavailable: return String(localized: L10n.rejectSeatUnavailable)
        case .profileLocked: return String(localized: L10n.rejectProfileLocked)
        case .pairAgain: return String(localized: L10n.rejectPairAgain)
        case .hostNeedsUpdate: return String(localized: L10n.rejectHostNeedsUpdate)
        case .takenOver: return String(localized: L10n.rejectTakenOver)
        }
    }
}

/// `withCString` over an optional — nil maps to a NULL C pointer.
func withOptionalCString<R>(_ s: String?, _ body: (UnsafePointer<CChar>?) -> R) -> R {
    guard let s else { return body(nil) }
    return s.withCString { body($0) }
}

/// An identity's certificate and key as C strings; nil maps to two NULL pointers.
private func withPEMs<R>(
    _ identity: ClientIdentity?,
    _ body: (UnsafePointer<CChar>?, UnsafePointer<CChar>?) -> R
) -> R {
    withOptionalCString(identity?.certPEM) { cert in
        withOptionalCString(identity?.keyPEM) { key in body(cert, key) }
    }
}

/// `withUnsafeBytes` over an optional — nil maps to a NULL pointer.
private func withOptionalBytes<R>(_ data: Data?, _ body: (UnsafePointer<UInt8>?) -> R) -> R {
    guard let data else { return body(nil) }
    return data.withUnsafeBytes { body($0.bindMemory(to: UInt8.self).baseAddress) }
}

/// An invite's server, code and rejoin token; nil maps to three NULL pointers. A token that isn't
/// 16 bytes long is left out, and the operator is asked again.
private func withInvite<R>(
    _ invite: HostInvite?,
    _ body: (UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<UInt8>?) -> R
) -> R {
    withOptionalCString(invite?.server) { server in
        withOptionalCString(invite?.code) { code in
            withOptionalBytes(invite?.rejoin.flatMap { $0.count == 16 ? $0 : nil }) { rejoin in
                body(server, code, rejoin)
            }
        }
    }
}

/// Called once when a host asks its operator about this device, with the device code the host
/// lists it under. That is the only code to show, and there is none to show before this call.
public typealias OnPending = @Sendable (_ deviceCode: String) -> Void

/// `body` with `onPending` as C takes it: the callback and its context, both nil for none. The C
/// call runs inside `body`, so the context only has to outlive that. The code is copied in the
/// callback, because the core frees it after.
func withPending<R>(
    _ onPending: OnPending?, _ body: (PunktfunkOnPending?, UnsafeMutableRawPointer?) -> R
) -> R {
    guard var call = onPending else { return body(nil, nil) }
    return withUnsafeMutablePointer(to: &call) { call in
        body(
            { ctx, code in
                ctx?.assumingMemoryBound(to: OnPending.self)
                    .pointee(code.map { String(cString: $0) } ?? "")
            }, call)
    }
}

public extension PunktfunkConnection {
    /// Send a Wake-on-LAN magic packet to wake a sleeping host. `macs` are the host's NIC MAC(s)
    /// (`aa:bb:cc:dd:ee:ff`, learned from its mDNS `mac` TXT while awake); malformed entries are
    /// skipped. `lastKnownIP`, when an IPv4 address, is additionally unicast. The core broadcasts to every
    /// interface's subnet-directed broadcast + 255.255.255.255 on ports 9/7, repeated.
    ///
    /// Returns true if at least one datagram went out. Does blocking sends — call OFF the main
    /// thread. On iOS/tvOS this requires the `com.apple.developer.networking.multicast` entitlement
    /// (broadcast is otherwise blocked by the OS); macOS needs only the existing network entitlements.
    @discardableResult
    static func wakeOnLAN(macs: [String], lastKnownIP: String? = nil) -> Bool {
        var bytes: [UInt8] = []
        var count = 0
        for mac in macs {
            let parts = mac.split(separator: ":")
            guard parts.count == 6 else { continue }
            let octets = parts.compactMap { UInt8($0, radix: 16) }
            guard octets.count == 6 else { continue }
            bytes.append(contentsOf: octets)
            count += 1
        }
        guard count > 0 else { return false }
        let rc: Int32 = bytes.withUnsafeBufferPointer { buf in
            withOptionalCString(lastKnownIP) { ip in
                punktfunk_wake_on_lan(buf.baseAddress, UInt(count), ip)
            }
        }
        return rc == statusOK
    }

    /// Who answers at `host:port` within `timeoutMs`: the SHA-256 of the certificate presented,
    /// or nil when nothing completed a handshake. mDNS-INDEPENDENT, so a host reached over a
    /// routed network (Tailscale/VPN/another subnet), which never advertises, still answers.
    ///
    /// The handshake is unpinned, so this names whoever holds the address rather than verifying
    /// one — compare it against the saved pin. A stranger who inherits a sleeping host's lease
    /// answers too, and counting that as the host lights the pip and shuts the wake gate against
    /// the machine that needs waking. Blocking (builds its own runtime) — call OFF the main thread.
    static func probeIdentity(host: String, port: UInt16, timeoutMs: UInt32 = 1500) -> Data? {
        var fp = [UInt8](repeating: 0, count: 32)
        let rc: Int32 = host.withCString { h in
            fp.withUnsafeMutableBufferPointer { punktfunk_probe(h, port, timeoutMs, $0.baseAddress) }
        }
        return rc == statusOK ? Data(fp) : nil
    }
}

/// `@unchecked Sendable` because the safety argument is the plane locks, not the type system:
/// every mutable field is either immutable after init or reached only under `abiLock` or a plane
/// lock, and `close()` takes them all before freeing the handle. Callers hand this to detached
/// tasks and raw pump threads, which the Swift 6 checker will require this to state.
public final class PunktfunkConnection: @unchecked Sendable {
    /// One-shot ABI version-equality gate (`static let` = dispatch_once), touched before the
    /// first C call a connection makes. A header and library from different builds must fail
    /// HERE, loudly, not later as an out-of-bounds write when the core fills an out-struct the
    /// header sized differently. In-tree the xcframework bundles header + staticlib from one
    /// build, so this can only fire on a stale or hand-assembled bundle.
    private static let abiVersionGate: Void = {
        let linked = punktfunk_abi_version()
        let built = UInt32(PUNKTFUNK_ABI_VERSION)
        if linked != built {
            fatalError(
                "punktfunk-core ABI mismatch: header is v\(built), linked core is v\(linked)"
                    + " — rebuild the xcframework")
        }
    }()

    private var handle: OpaquePointer?
    /// Set by close() before it contends for the plane locks: the pullers see it at their
    /// next poll boundary and exit, so close() can't be starved by back-to-back polls
    /// (NSLock is not fair).
    private var closeRequested = false
    /// Serializes send()/close() against each other and guards `handle`/`closeRequested`.
    private let abiLock = NSLock()
    /// Held across the blocking next_au call; close() takes it (same plane-lock → abiLock
    /// order as the pullers) so it can never free the handle under an in-flight poll.
    private let pumpLock = NSLock()
    /// The device's network path, watched from the end of init until close(): see `pathChanged()`.
    private let pathMonitor = NWPathMonitor()
    /// The lender `setAccessUnitMemory` installed, for `nextAU` to place pulls. Under `pumpLock`.
    private var accessUnitMemory: AccessUnitMemory?
    /// The lenders the core can still call, kept until it can't. Under `pumpLock`.
    private let accessUnitLenders = AccessUnitLenders()
    /// The capability sequence `noteCaps` last saw. Under `pumpLock`.
    private var seenCapsSeq: UInt32 = 0
    /// The live mode, to the millihertz, and the refusal count `noteMode` last saw. Under `pumpLock`.
    private var seenMode = SIMD4<UInt32>()
    /// Same role for the audio drain thread (its own plane in the core).
    private let audioLock = NSLock()
    /// Same role for the feedback drain thread (rumble + HID-output — two core planes,
    /// drained sequentially by one thread).
    private let feedbackLock = NSLock()
    /// Same role for the HDR metadata pull, which the video pump drains every frame with a
    /// zero timeout: on its own lock a blocking feedback pull never starves it.
    private let hdrLock = NSLock()
    /// Same role for the host-timing (0xCF) puller — its own plane in the core, drained
    /// non-blockingly by the app's 1 s stats tick (never contends with the blocking pullers).
    private let statsLock = NSLock()
    /// Same role for the shared-clipboard drain thread (`nextClipboard` — its own plane in the
    /// core). The clip *sends* take `abiLock` instead: this one is held across a 200 ms poll.
    private let clipboardLock = NSLock()
    /// Same role for the file-send drain thread (`nextFileEvent`). The send calls take
    /// `abiLock` instead: this one is held across a poll.
    private let fileLock = NSLock()
    /// Held across `copiedItems`, which waits for the host's answer: under `abiLock` the wait
    /// would stall every send.
    private let listLock = NSLock()
    /// The handlers of the asks and pulls this connection began (`FileAnswers`).
    private let answersLock = NSLock()
    private var answers = FileAnswers()
    /// Serializes the (single) cursor pull thread against close() — both cursor planes are
    /// drained by ONE thread, so one lock covers them.
    private let cursorLock = NSLock()
    /// Held across `networkCheck`, which blocks for ten to twenty seconds: under `abiLock` it
    /// would stall every send and `probeResult`, which the speed test polls while the check runs.
    private let checkLock = NSLock()
    /// Same role for each further screen's pump, screens 1 to 3: one screen's poll never waits on
    /// another's.
    private let screenLocks = [NSLock(), NSLock(), NSLock()]
    /// Same role for the puller of what VR controllers play (`nextVrOutput`, its own core plane).
    private let vrOutputLock = NSLock()
    #if os(macOS)
    /// Same role for the pad-audio thread (`withNextPadPcm`, its own core plane).
    private let padAudioLock = NSLock()
    #endif
    /// Held by `renderPose` alone, so the presenter never waits on `abiLock`, which a send
    /// holds across a clipboard copy or a datagram. close() takes it before clearing `handle`.
    private let renderPoseLock = NSLock()

    /// What this session resolved at connect: the kit-side readers (presenter, input, the
    /// match-window follower) read these, never the globals, so two windows keep their own.
    public let settings: EffectiveSettings
    /// The caller opens a window per screen: the session may show more than one picture.
    public let showsScreens: Bool
    /// The view the connect asked for beside its mode; nil shows the mode itself.
    public let connectView: (width: UInt32, height: UInt32)?

    /// Negotiated session mode (host-confirmed).
    public private(set) var width: UInt32 = 0
    public private(set) var height: UInt32 = 0
    public private(set) var refreshHz: UInt32 = 0
    /// `refreshHz` to the millihertz, as the host delivers it: 59 940 where it took the
    /// display's 59.94 Hz, the whole rate from a host that takes no fraction.
    public private(set) var refreshMilliHz: UInt32 = 0

    /// The host's name, 32 bytes: the `pinSHA256` this connect was given, else the fingerprint of
    /// the certificate the host showed. Only a connect on `pinSHA256` alone proves it; one with an
    /// ML-DSA-87 pin beside it proves that pin (`pqPin`).
    public private(set) var hostFingerprint: Data = Data()

    /// The ML-DSA-87 pin the host proved in this connect, or nil when the pin dialed was
    /// confirmed before and stands. Keep it beside the saved host.
    public private(set) var pqPin: PQPin?

    /// What this connect held the host to: its name, and the ML-DSA-87 pin it proved, learned
    /// here or confirmed before.
    public private(set) var hostPins = HostPins(name: Data(), pq: nil)

    /// What a join leaves to save: the invite with the token for the next join, and the host's
    /// own name, which may be empty. nil for a connect without an invite.
    public private(set) var joined: (invite: HostInvite, hostName: String)?

    /// Compositor preference for the host's per-session virtual output (the
    /// `PUNKTFUNK_COMPOSITOR_*` ABI values). `.auto` lets the host auto-detect from its
    /// running desktop; a concrete backend is honored only if available on the host right
    /// now — else the host falls back to auto-detect and logs the real choice.
    public enum Compositor: UInt32, CaseIterable, Sendable {
        case auto = 0
        case kwin = 1
        case wlroots = 2
        case mutter = 3
        case gamescope = 4
        case hyprland = 5
        /// A Windows host's only backend. The host reports it; a client never requests it.
        case windows = 6
        case niri = 7
        case umbriel = 8
        case mango = 9
        case aqueous = 10

        /// The stream runs in Game Mode: the game's own output, whose size the host may refuse to
        /// change, and the mouse stays in the capture model (`MouseModel`).
        public var isGameMode: Bool { self == .gamescope }

        /// Loose name parsing for env/dev hooks: the same names as the host's
        /// `CompositorPref::from_name`.
        public init?(name: String) {
            switch name.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
            case "auto", "detect", "default": self = .auto
            case "kwin", "kde", "plasma": self = .kwin
            case "wlroots", "sway", "river", "wlr": self = .wlroots
            case "mutter", "gnome": self = .mutter
            case "gamescope": self = .gamescope
            case "hyprland", "hypr": self = .hyprland
            case "windows": self = .windows
            case "niri", "biri": self = .niri
            case "umbriel": self = .umbriel
            case "mango", "mangowm", "mangowc": self = .mango
            case "aqueous": self = .aqueous
            default: return nil
            }
        }

        /// The host's `CompositorPref::as_str` name: what the console writes.
        public var canonicalName: String {
            switch self {
            case .auto: return "auto"
            case .kwin: return "kwin"
            case .wlroots: return "wlroots"
            case .mutter: return "mutter"
            case .gamescope: return "gamescope"
            case .hyprland: return "hyprland"
            case .windows: return "windows"
            case .niri: return "niri"
            case .umbriel: return "umbriel"
            case .mango: return "mango"
            case .aqueous: return "aqueous"
            }
        }
    }

    /// Which virtual gamepad the host creates for this session's pads (the
    /// `PUNKTFUNK_GAMEPAD_*` ABI values). `.auto` lets the host decide (its env var, else
    /// X-Box 360). A host builds the kinds its OS can (the host's `pick_gamepad`) and folds the
    /// rest, most to `.xbox360`; `resolvedGamepad` is what it built. A PlayStation pad's lightbar
    /// (and, on a DualSense, adaptive-trigger / player-LED) writes come back on the HID-output
    /// plane (`nextHidOutput`). `.xboxOne` is an X-Box-Series-glyph variant of `.xbox360` (same
    /// buttons/sticks/triggers + rumble, no touchpad/motion/lightbar).
    /// `clients/shared/gamepad-kind-vectors.json` pins every case against core's `GamepadPref`;
    /// a test pins the raw values to the header.
    public enum GamepadType: UInt32, CaseIterable, Sendable {
        case auto = 0
        case xbox360 = 1
        case dualSense = 2
        case xboxOne = 3
        case dualShock4 = 4
        // Valve Steam Controller and Steam Deck. `Sc2Capture` declares a classic Steam Controller
        // it opens itself; GameController never surfaces one.
        case steamController = 5
        case steamDeck = 6
        /// DualSense Edge: the DualSense plus native back/Fn buttons. GameController exposes the
        /// Edge as a `GCDualSenseGamepad` with its own product category. The back buttons
        /// GameController exposes on it reach the wire's grips (`GamepadCapture.grips`); the
        /// declared identity + rich planes match the physical pad.
        case dualSenseEdge = 7
        /// Nintendo Switch Pro Controller: correct Nintendo glyphs + positional layout on the
        /// host side.
        case switchPro = 8
        /// New Steam Controller (2026, `28DE:1302`), passed through as-is (raw report
        /// mirroring; Steam Input is the consumer). CAPTURABLE over BLE everywhere
        /// (`Sc2BleLink`) and on macOS over USB (`Sc2UsbLink`) — GameController never surfaces
        /// the raw Valve device, so `Sc2Capture` opens it directly and declares this kind.
        case steamController2 = 9
        /// The Steam Controller Puck dongle (`28DE:1304`/`1305`), passed through with its native
        /// seven-interface topology and four controller slots — the host builds a different
        /// virtual device for it than for a directly-attached pad, which is why it is its own
        /// kind rather than a flag on `.steamController2`.
        ///
        /// Declared ONLY by a capture that owns the physical Puck (macOS `Sc2UsbLink`); a wired
        /// or BLE SC2 stays `.steamController2`. A Puck's wireless connect/disconnect reports are
        /// AUTHORITATIVE; a wired pad's "no radio link" is not (`Sc2Capture`).
        case steamController2Puck = 10
        /// Xbox Elite Series 2. No picker offers it; it exists so the host's echo and the dev
        /// hook's name round-trip.
        case xboxElite = 11
        // The host-built pads below are never captured here. They exist so the echo and the dev
        // hook's name round-trip and the motion answer matches the host's.
        case eightBitDoUltimate2 = 12
        case eightBitDoPro2 = 13
        case eightBitDoPro3 = 14
        case horipadSteam = 15
        case joyConPair = 16
        case switch2Pro = 17
        case switch2GameCube = 18
        // A Razer Kishi, declared by its name (`GamepadManager.padKind(name:)`). Every host builds
        // an Xbox Elite pad for it.
        case razerKishiV2 = 19
        case razerKishiV3 = 20
        case razerKishiV3Pro = 21
        case razerKishiUltra = 22

        /// Loose name parsing for env/dev hooks: the host's `GamepadPref::from_name` names,
        /// trimmed and in any case.
        public init?(name: String) {
            switch name.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
            case "auto", "default": self = .auto
            case "xbox", "xbox360", "x360", "uinput": self = .xbox360
            case "dualsense", "ds", "ps5": self = .dualSense
            case "xboxone", "xbox-one", "xone", "xbox1", "series", "xboxseries": self = .xboxOne
            case "xboxelite", "xbox-elite", "elite", "xboxelite2", "elite2": self = .xboxElite
            case "dualshock4", "dualshock", "ds4", "ps4": self = .dualShock4
            case "steamdeck", "steam-deck", "deck": self = .steamDeck
            case "steamcontroller", "steam-controller", "steamcon": self = .steamController
            case "steamcontroller2", "steam-controller-2", "steamcon2", "sc2", "ibex":
                self = .steamController2
            case "steamcontroller2puck", "steam-controller-2-puck", "sc2puck", "ibexpuck":
                self = .steamController2Puck
            case "dualsenseedge", "dualsense-edge", "edge", "dsedge": self = .dualSenseEdge
            case "switchpro", "switch-pro", "switch", "procontroller", "pro-controller":
                self = .switchPro
            case "8bitdoultimate2", "8bitdo-ultimate-2", "ultimate2": self = .eightBitDoUltimate2
            case "8bitdopro2", "8bitdo-pro-2", "pro2": self = .eightBitDoPro2
            case "8bitdopro3", "8bitdo-pro-3", "pro3": self = .eightBitDoPro3
            case "horipadsteam", "horipad-steam", "hori": self = .horipadSteam
            case "joyconpair", "joycon-pair", "joycons": self = .joyConPair
            case "switch2pro", "switch2-pro", "procontroller2": self = .switch2Pro
            case "switch2gamecube", "switch2-gamecube", "gamecube": self = .switch2GameCube
            case "razerkishiv2", "kishi-v2", "kishiv2": self = .razerKishiV2
            case "razerkishiv3", "kishi-v3", "kishiv3": self = .razerKishiV3
            case "razerkishiv3pro", "kishi-v3-pro", "kishiv3pro": self = .razerKishiV3Pro
            case "razerkishiultra", "kishi-ultra", "kishiultra": self = .razerKishiUltra
            default: return nil
            }
        }

        /// The host's `GamepadPref::as_str` name: what the console and the dev hook write.
        public var canonicalName: String {
            switch self {
            case .auto: return "auto"
            case .xbox360: return "xbox360"
            case .dualSense: return "dualsense"
            case .xboxOne: return "xboxone"
            case .dualShock4: return "dualshock4"
            case .steamController: return "steamcontroller"
            case .steamDeck: return "steamdeck"
            case .dualSenseEdge: return "dualsenseedge"
            case .switchPro: return "switchpro"
            case .steamController2: return "steamcontroller2"
            case .steamController2Puck: return "steamcontroller2puck"
            case .xboxElite: return "xboxelite"
            case .eightBitDoUltimate2: return "8bitdoultimate2"
            case .eightBitDoPro2: return "8bitdopro2"
            case .eightBitDoPro3: return "8bitdopro3"
            case .horipadSteam: return "horipadsteam"
            case .joyConPair: return "joyconpair"
            case .switch2Pro: return "switch2pro"
            case .switch2GameCube: return "switch2gamecube"
            case .razerKishiV2: return "razerkishiv2"
            case .razerKishiV3: return "razerkishiv3"
            case .razerKishiV3Pro: return "razerkishiv3pro"
            case .razerKishiUltra: return "razerkishiultra"
            }
        }

        /// Whether this backend has a motion plane at all — whether a `sendMotion` sample to a
        /// host running it can reach the game, or is decoded and dropped. Mirrors the host's
        /// `GamepadPref::has_motion`: no X-Box pad, Elite included, no Razer Kishi and not the
        /// Switch 2 GameCube pad has a gyro in its HID contract.
        ///
        /// This answers for ONE backend. To ask it of a particular pad, go through
        /// `PunktfunkConnection.motionReaches(declared:)` — `resolvedGamepad` is not that pad's
        /// answer, because the host builds each virtual device from the pad's own
        /// `gamepadArrival` and falls back to the session default only for a pad that never
        /// declared one.
        ///
        /// `.auto` answers `true` on purpose: it means "unknown" — an older host that omitted the
        /// echo, which may well have resolved a DualSense. Suppressing on unknown would silently
        /// break a working gyro, which is the worse of the two failures.
        public var hasMotion: Bool {
            switch self {
            case .auto: return true // unknown; assume it can, see above
            case .xbox360, .xboxOne, .xboxElite, .switch2GameCube,
                 .razerKishiV2, .razerKishiV3, .razerKishiV3Pro, .razerKishiUltra:
                return false
            case .dualSense, .dualShock4, .dualSenseEdge, .switchPro,
                 .steamController, .steamDeck, .steamController2, .steamController2Puck,
                 .eightBitDoUltimate2, .eightBitDoPro2, .eightBitDoPro3, .horipadSteam,
                 .joyConPair, .switch2Pro:
                return true
            }
        }

        /// Whether motion sent for ONE pad can reach the game: `declared` is the kind that pad
        /// announced in its `gamepadArrival`, `asked` is the session default the handshake carried,
        /// and `resolved` is the host's echo. Mirrors punktfunk-core's `pad_motion_reaches`, which
        /// carries the full argument; in short:
        ///
        /// - the host builds each virtual device from that pad's declaration, so the echo is simply
        ///   not this pad's answer when the two differ (under "Automatic" the handshake carries the
        ///   ACTIVE pad's kind, so a couch with an X-Box pad and a DualSense echoes X-Box 360 while
        ///   the host builds the DualSense a working motion plane);
        /// - the host FOLDS what it cannot build — a Switch Pro on Windows, a UHID backend on a
        ///   host whose `/dev/uhid` is unusable — and nothing here can predict that;
        /// - but the echo IS one observed sample of that fold, for the kind we asked about, so it
        ///   is authoritative for a pad that declared exactly that.
        ///
        /// Static and pure so it can be tested without a live session; the connection's
        /// `motionReaches(declared:)` is the call site that fills in the other two.
        public static func motionReaches(
            declared: GamepadType, asked: GamepadType, resolved: GamepadType
        ) -> Bool {
            declared == asked ? resolved.hasMotion : declared.hasMotion
        }

        /// Whether this backend's pad has a Quick Access button, which wire `misc1` presses.
        /// On every other pad `misc1` is another control (mute, Share, Capture) or nothing.
        /// Mirrors punktfunk-core's `GamepadPref::has_quick_access`. `.auto` is `false`: a host
        /// that names no backend builds an Xbox 360 pad.
        public var hasQuickAccess: Bool {
            switch self {
            case .steamDeck, .steamController2, .steamController2Puck, .horipadSteam:
                return true
            case .auto, .xbox360, .dualSense, .xboxOne, .dualShock4, .steamController,
                 .dualSenseEdge, .switchPro, .xboxElite, .eightBitDoUltimate2, .eightBitDoPro2,
                 .eightBitDoPro3, .joyConPair, .switch2Pro, .switch2GameCube, .razerKishiV2,
                 .razerKishiV3, .razerKishiV3Pro, .razerKishiUltra:
                return false
            }
        }

        /// Whether ONE pad's device on the host has that button. The arguments and the rule are
        /// `motionReaches`': the echo answers for a pad that declared the session default, the
        /// pad's own declaration for every other. Mirrors core's `pad_has_quick_access`.
        public static func hasQuickAccess(
            declared: GamepadType, asked: GamepadType, resolved: GamepadType
        ) -> Bool {
            declared == asked ? resolved.hasQuickAccess : declared.hasQuickAccess
        }
    }

    /// The virtual gamepad backend the host actually resolved (the Welcome's echo of the
    /// requested `gamepad`). `.auto` = an older host that didn't say — assume Xbox 360, no
    /// DualSense feedback.
    public private(set) var resolvedGamepad: GamepadType = .auto

    /// The session default this connection's handshake ASKED for, kept beside the host's answer
    /// above. The pair is what makes the echo usable per pad — see `motionReaches(declared:)`.
    public private(set) var requestedGamepad: GamepadType = .auto

    /// Whether motion sent for ONE pad can reach the game, given the kind that pad DECLARED in its
    /// `gamepadArrival` (`GamepadCapture.declaredKind(for:)`) — this session's two halves of
    /// `GamepadType.motionReaches(declared:asked:resolved:)`, which carries the reasoning.
    public func motionReaches(declared: GamepadType) -> Bool {
        GamepadType.motionReaches(
            declared: declared, asked: requestedGamepad, resolved: resolvedGamepad)
    }

    /// Whether the host's device for ONE pad has a Quick Access button, given the kind that pad
    /// declared. A pad that never declared answers with the session default, so pass `nil`.
    public func hasQuickAccess(declared: GamepadType?) -> Bool {
        GamepadType.hasQuickAccess(
            declared: declared ?? requestedGamepad, asked: requestedGamepad,
            resolved: resolvedGamepad)
    }

    /// How often the host changed what this session may do, as when the stream moves to another
    /// compositor: `0` until the first change. `.punktfunkCapsChanged` follows each change, and
    /// says that ``resolvedCompositor``, ``hostCaps``, ``hostCaps2`` and the touchpad getters may
    /// read differently.
    public var capsSeq: UInt32 {
        withLiveHandle(or: 0) { h in
            var seq: UInt32 = 0
            _ = punktfunk_connection_caps_seq(h, &seq)
            return seq
        }
    }

    /// The compositor the stream runs on. Live: it moves with ``capsSeq``. `.auto` = an older host
    /// that didn't say, or a closed connection.
    public var resolvedCompositor: Compositor {
        withLiveHandle(or: .auto) { h in
            var comp: UInt32 = 0
            _ = punktfunk_connection_compositor(h, &comp)
            return Compositor(rawValue: comp) ?? .auto
        }
    }

    /// Host clock minus client clock (nanoseconds) — LIVE: the connect-time skew handshake's
    /// estimate, kept fresh by the core's mid-stream re-syncs (every `CLOCK_RESYNC_INTERVAL` and
    /// immediately on a suspected wall-clock step; `punktfunk_connection_clock_offset_now_ns`).
    /// Add it to a local `CLOCK_REALTIME` instant to express that instant in the host's capture
    /// clock — the clock each `AccessUnit.ptsNs` is stamped in — so a glass-to-glass latency
    /// (present/enqueue time minus `ptsNs`) is valid across machines. `0` = no correction (an
    /// older host that didn't answer, synchronized clocks, or a closed connection).
    ///
    /// Read it at each use, never park it in a `let` or a closure capture: an NTP step or a VM
    /// clock step moves it, and a stale value silently skews every capture-clock comparison. It
    /// is an atomic load behind the FFI.
    public var clockOffsetNs: Int64 {
        return withLiveHandle(or: 0) { h in
            var offset: Int64 = 0
            _ = punktfunk_connection_clock_offset_now_ns(h, &offset)
            return offset
        }
    }

    /// The video encoder bitrate (kbps) the host actually configured — the requested
    /// `bitrateKbps` clamped into the host's range, or the host's default when 0 was requested
    /// (the host's `resolve_bitrate_kbps`). `0` = an older host that didn't report it.
    public private(set) var resolvedBitrateKbps: UInt32 = 0

    /// What the stream decodes as: the CICP transfer, depth and chroma of the newest AU `nextAU`
    /// handed out. The connect-time format until an AU with `newFormat` moves it, read live from
    /// the core; the last connect-time value once the session closed. The decoders read primaries,
    /// matrix and range off the bitstream.
    public struct StreamFormat: Sendable, Equatable {
        public var transfer: UInt8 = 1
        public var bitDepth: UInt8 = 8
        public var chromaFormat: UInt8 = 1
    }

    /// The format the session opened with, for the getters below once the handle is gone.
    private var openedFormat = StreamFormat()
    private var openedCodec: UInt8 = 2 // PUNKTFUNK_CODEC_HEVC

    /// The live format (see `StreamFormat`).
    public var streamFormat: StreamFormat {
        withLiveHandle(or: openedFormat) { Self.readFormat($0) }
    }

    private static func readFormat(_ h: OpaquePointer) -> StreamFormat {
        var trc: UInt8 = 1, depth: UInt8 = 8
        _ = punktfunk_connection_color_info(h, nil, &trc, nil, nil, &depth)
        var chroma: UInt8 = 1
        _ = punktfunk_connection_chroma_format(h, &chroma)
        return StreamFormat(transfer: trc, bitDepth: depth, chromaFormat: chroma)
    }

    /// The transfer the host encodes with now (CICP: 1=BT.709, 16=PQ, 18=HLG); BT.709 for an
    /// older host.
    public var colorTransfer: UInt8 { streamFormat.transfer }
    /// Encoded bit depth (8 or 10).
    public var bitDepth: UInt8 { streamFormat.bitDepth }
    /// The chroma subsampling the host encodes now, as the HEVC `chroma_format_idc`: `1` = 4:2:0
    /// (every pre-4:4:4 host, and the back-compat default) or `3` = full-chroma 4:4:4 (only when
    /// this client advertised `videoCap444` *and* the host could open a real 4:4:4 encoder).
    /// Drive the decoder's requested pixel format from this. See `isChroma444`.
    public var chromaFormat: UInt8 { streamFormat.chromaFormat }
    /// Convenience: the resolved stream is full-chroma 4:4:4 (`chroma_format_idc == 3`).
    public var isChroma444: Bool { chromaFormat == 3 }
    /// True when the negotiated stream is HDR (PQ or HLG transfer) — drive an HDR present path and
    /// drain `nextHdrMeta`.
    public var isHDR: Bool { colorTransfer == 16 || colorTransfer == 18 }

    /// The audio channel count the host resolved for this session (the Welcome's echo of the
    /// requested `audioChannels`, clamped to what the host can capture): `2` (stereo), `6` (5.1)
    /// or `8` (7.1). Build the playback layout from THIS, never the request. `2` for an older host.
    /// PCM from `withNextAudioPcm` is interleaved in the canonical wire order
    /// FL FR FC LFE RL RR SL SR.
    public private(set) var resolvedAudioChannels: UInt8 = 2

    /// The sample rate the host RESOLVED for this session: `48000` on every Opus session and every
    /// host older than the lossless plane, or the rate a hi-res session actually landed on — which
    /// may be LOWER than `audioRateHz` asked for, because the host runs a gate
    /// (design/hi-res-audio.md §8.4) and any failure resolves the session back to Opus at 48 kHz.
    ///
    /// **Open the output device and size the jitter ring from THIS, never from the request.**
    /// Opening at 96 kHz because we asked for 96 kHz, when the host answered 48 kHz, is §4.3's
    /// failure repeated at the client end: everything audits clean and the content is wrong. The
    /// samples `withNextAudioPcm` hands back are at this rate, so it is also what every ms↔sample
    /// conversion in `AudioRing`/`AvSync` has to be denominated in.
    public private(set) var resolvedAudioRateHz: UInt32 = 48_000

    /// The sample depth the host resolved: `16` on every Opus session and every older host, `16` or
    /// `24` on the lossless plane. Reporting only — `withNextAudioPcm` unpacks either depth in
    /// core and hands back f32 regardless. It exists so a UI can state the format HONESTLY; a client that
    /// says "24-bit" while the host declined is the same class of lie as claiming a rate it did not
    /// get. Which PLANE a session runs is `hostCaps & PUNKTFUNK_HOST_CAP_AUDIO_HIRES`, not this:
    /// 48 kHz/16-bit reads identically on both.
    public private(set) var resolvedAudioBits: UInt8 = 16

    /// How much audio one frame carries, in MICROSECONDS: `5000` on the Opus plane and every
    /// host older than the lossless one. On the lossless plane the host takes the longest
    /// `FRAME_US_LADDER` rung one datagram holds (`pcm::frame_us_for`): `4000` at 48 kHz/24-bit
    /// stereo and `2000` at 96 kHz/24-bit stereo at a 1400-byte datagram. A format no datagram
    /// holds goes in parts to a client that joins them (`pcm::parted_frame_us_for`).
    ///
    /// Microseconds because the ladder has fractional-millisecond rungs: 2 500 µs at 48 kHz stereo
    /// is 240 interleaved samples, and 2 ms would make it 192.
    ///
    /// ⚠ It is a LABEL, not a duration, when the rung holds no whole number of samples per
    /// channel (every rung at 44 100 Hz): a nominal 5 ms frame there is really 4 988 662 ns. Size
    /// buffers from it (`AudioRing.setFrameUs`, which routes it through the same floor-per-channel
    /// rule the host filled the frame with); never advance a clock by it.
    ///
    /// Needed only because this client ports the de-jitter policy into Swift rather than letting
    /// core run it: the smooth shed drops exactly one frame and the effective-target floor is a
    /// device quantum plus one, so a ring compiled against 5 ms sheds two and a half frames at a
    /// time on a 96 kHz session. **Not derivable from `withNextAudioPcm`**: concealed frames are
    /// prepended into the same buffer, so `frameCount` is not the length of one frame.
    public private(set) var resolvedAudioFrameUs: UInt16 = UInt16(PUNKTFUNK_AUDIO_FRAME_MS * 1000)

    /// What the audio `withNextAudioPcm` hands back is in now: the `resolvedAudio*` values until it
    /// throws `PUNKTFUNK_STATUS_AUDIO_FORMAT`, which says the host moved the format at the next
    /// frame. Read live from the core; the connect-time values once the session closed.
    public struct AudioFormat: Sendable, Equatable {
        public var channels: UInt8
        public var rateHz: UInt32
        public var frameUs: UInt16
    }

    public var audioFormat: AudioFormat {
        let opened = AudioFormat(
            channels: resolvedAudioChannels, rateHz: resolvedAudioRateHz,
            frameUs: resolvedAudioFrameUs)
        return withLiveHandle(or: opened) { Self.readAudioFormat($0, or: opened) }
    }

    /// The audio format the core reports. A field it does not fill keeps `fallback`'s, and so does
    /// a zero frame length, which means the host stated none: the protocol's default frame.
    private static func readAudioFormat(_ h: OpaquePointer, or fallback: AudioFormat) -> AudioFormat {
        var channels = fallback.channels, rate = fallback.rateHz, frameUs = fallback.frameUs
        _ = punktfunk_connection_audio_channels(h, &channels)
        _ = punktfunk_connection_audio_sample_rate(h, &rate)
        _ = punktfunk_connection_audio_frame_us(h, &frameUs)
        return AudioFormat(
            channels: channels, rateHz: rate, frameUs: frameUs == 0 ? fallback.frameUs : frameUs)
    }

    /// The video codec the host encodes now (`PUNKTFUNK_CODEC_*`): `2` = HEVC (default / older
    /// host), `1` = H.264, `4` = AV1, `8` = PyroWave (see `codecPyroWave`). Build the
    /// decoder from THIS. It honours the client's `preferredCodec` when the host could emit it,
    /// and moves with `streamFormat`.
    public var resolvedCodec: UInt8 {
        withLiveHandle(or: openedCodec) { h in
            var codec: UInt8 = 2 // PUNKTFUNK_CODEC_HEVC
            _ = punktfunk_connection_codec(h, &codec)
            return codec
        }
    }

    /// The session's negotiated wire shard payload (`Welcome.shard_payload`, bytes) — the
    /// parse-window size for `USER_FLAG_CHUNK_ALIGNED` PyroWave AUs
    /// (design/pyrowave-codec-plan.md §4.4). Other codecs never need it.
    public private(set) var shardPayload: UInt32 = 1408

    /// The host capability bitfield: `PUNKTFUNK_HOST_CAP_*` bits. Live: the cursor, pen and text
    /// bits move with ``capsSeq``. `0` for an older host that didn't say, or a closed connection.
    public var hostCaps: UInt8 {
        withLiveHandle(or: 0) { h in
            var caps: UInt8 = 0
            _ = punktfunk_connection_host_caps(h, &caps)
            return caps
        }
    }
    /// The host's management-API port, from this session's `Welcome` — where its game library is
    /// served. `0` when the host advertised none (an older host, or one with no management API);
    /// resolve through `StoredHost.effectiveMgmtPort` rather than dialing a `0`.
    ///
    /// Read this after a connect and persist it: it is the only source that does not depend on
    /// mDNS, so it is what makes a moved mgmt port work for a host reached over a VPN or added by
    /// address on a network where discovery never functions.
    public private(set) var hostMgmtPort: UInt16 = 0

    #if os(macOS)
    /// The host can send a game's DualSense haptics and speaker sound (`HOST_CAP_PAD_AUDIO`),
    /// settled at connect.
    var hostSendsPadAudio: Bool {
        hostCaps & UInt8(PUNKTFUNK_HOST_CAP_PAD_AUDIO) != 0
    }
    #endif

    /// Whether this host advertises the shared clipboard (`HOST_CAP_CLIPBOARD`) — the gate for
    /// offering the clipboard toggle. Absent on an older host, or one whose operator policy
    /// (`PUNKTFUNK_CLIPBOARD=off`) keeps the feature dark.
    public var hostSupportsClipboard: Bool {
        hostCaps & UInt8(PUNKTFUNK_HOST_CAP_CLIPBOARD) != 0
    }

    /// The host can forward the pointer's shape and state on the cursor planes
    /// (`HOST_CAP_CURSOR`). It composites the pointer into the video until
    /// ``setCursorRender(clientDraws:)`` says this client draws it, again after each ``capsSeq``
    /// change that turned the bit on.
    public var hostSupportsCursor: Bool {
        hostCaps & UInt8(PUNKTFUNK_HOST_CAP_CURSOR) != 0
    }

    /// The host injects full-fidelity stylus input (`HOST_CAP_PEN`) — the gate for splitting
    /// Apple Pencil out of the touch path onto the pen plane (``sendPen(_:)``).
    public var hostSupportsPen: Bool {
        hostCaps & UInt8(PUNKTFUNK_HOST_CAP_PEN) != 0
    }

    /// The host types committed Unicode text in its own layout (`HOST_CAP_TEXT_INPUT`).
    public var hostSupportsText: Bool {
        hostCaps & UInt8(PUNKTFUNK_HOST_CAP_TEXT_INPUT) != 0
    }

    /// The second host capability byte (`punktfunk_connection_host_caps2`). Live: the touch bit
    /// moves with ``capsSeq``. `0` from an older host, or on a closed connection.
    public var hostCaps2: UInt8 {
        withLiveHandle(or: 0) { h in
            var caps: UInt8 = 0
            _ = punktfunk_connection_host_caps2(h, &caps)
            return caps
        }
    }

    /// The host injects wire touch contacts (`HOST_CAP2_TOUCH`) — the gate for the passthrough
    /// touch model. Without it the stream view routes fingers through the trackpad engine and the
    /// session says so once, because the host would drop every contact silently.
    public var hostSupportsTouch: Bool {
        hostCaps2 & UInt8(PUNKTFUNK_HOST_CAP2_TOUCH) != 0
    }

    /// The host presents touchpad contacts on a touchpad of its own (`FEATURE_TOUCHPAD`), the
    /// gate for ``touchpadSurface(_:maxContacts:keep:retractTaps:widthDmm:heightDmm:timeUs:)``.
    /// Live: core reads false while scroll is inverted, since the host's pad scrolls by the
    /// host's own setting. `.punktfunkTouchpadChanged` follows each change of the inversion,
    /// `.punktfunkCapsChanged` each change the host makes.
    public var hostPresentsTouchpad: Bool {
        withLiveHandle(or: false) { h in
            var presents = false
            _ = punktfunk_connection_host_touchpad(h, &presents)
            return presents
        }
    }

    /// The host OS turns a tap on that touchpad into a click (`FEATURE_TOUCHPAD_TAPS`). Live, as
    /// ``hostPresentsTouchpad`` is.
    public var hostTapsClick: Bool {
        withLiveHandle(or: false) { h in
            var taps = false
            _ = punktfunk_connection_host_touchpad_taps(h, &taps)
            return taps
        }
    }

    /// The host serves VR (`FEATURE_VR_OFFER`): a headset may ask it for a VR session. Read at
    /// connect; remember it per host.
    public var hostOffersVr: Bool {
        withLiveHandle(or: false) { h in
            var vr = false
            _ = punktfunk_connection_host_offers_vr(h, &vr)
            return vr
        }
    }

    /// The session started on a screen another device opened and sized
    /// (`punktfunk_connection_shares_screen`). As it started: that device may leave later.
    public private(set) var sharesScreen = false

    /// Why the session's screen is not the one its preset asked for
    /// (`punktfunk_connection_screen_role_reason`). As it started; as asked from a host that does
    /// not say.
    public private(set) var screenRoleReason = ScreenRoleReason.asAsked

    /// The size of an eye in the stream, as the host answered `vrHeadset`; nil in a session
    /// without VR. As it started.
    public private(set) var vrEyeSize: (width: UInt32, height: UInt32)?

    /// The stream-start line for a preset's screen the host did not give; nil when it did.
    public var screenWishLine: String? {
        ScreenWish.line(wish: settings.hostScreen, reason: screenRoleReason)
    }

    // MARK: - Per-client access (design/per-client-access.md §7)

    /// The `PUNKTFUNK_GRANT_*` access bits — what a paired device may DO on the host, per the
    /// session's live grants (``accessGrants``).
    public static let grantGamepad = UInt32(PUNKTFUNK_GRANT_GAMEPAD)
    public static let grantPointer = UInt32(PUNKTFUNK_GRANT_POINTER)
    public static let grantKeyboard = UInt32(PUNKTFUNK_GRANT_KEYBOARD)
    public static let grantClipboard = UInt32(PUNKTFUNK_GRANT_CLIPBOARD)
    public static let grantMic = UInt32(PUNKTFUNK_GRANT_MIC)
    public static let grantLaunch = UInt32(PUNKTFUNK_GRANT_LAUNCH)
    /// Host power — the `power.*` host actions (`design/host-actions.md`); route-gated on the
    /// mgmt cert lane, never carried by any input event.
    public static let grantPower = UInt32(PUNKTFUNK_GRANT_POWER)
    /// Pause and remove a title's download; route-gated, never input.
    public static let grantManageGames = UInt32(PUNKTFUNK_GRANT_MANAGE_GAMES)
    /// Choosing the screen this device streams and what the host's monitors do meanwhile;
    /// route-gated and read in the Hello, never input.
    public static let grantDisplay = UInt32(PUNKTFUNK_GRANT_DISPLAY)
    /// Every defined grant — full control, today's behavior and what an old host's Welcome
    /// decodes to.
    public static let grantAll = UInt32(PUNKTFUNK_GRANT_ALL)
    /// `grantAll` before Power existed (hosts ≤ 0.32.x) — see ``normalizedGrants(_:)``.
    public static let grantAllPrePower = UInt32(PUNKTFUNK_GRANT_ALL_PRE_POWER)
    /// `grantAll` before Manage games existed — see ``normalizedGrants(_:)``.
    public static let grantAllPreManage = UInt32(PUNKTFUNK_GRANT_ALL_PRE_MANAGE)
    /// `grantAll` before Choose its screen existed — see ``normalizedGrants(_:)``.
    public static let grantAllPreDisplay = UInt32(PUNKTFUNK_GRANT_ALL_PRE_DISPLAY)

    /// The wire reader's legacy-full rule: exactly an older full mask reads as the current
    /// ``grantAll``, so a Full session against an old host neither wears a chip nor labels
    /// "Custom". A current host's "all but the screen choice" reads as Full too; the host card
    /// says who decides the screen. Any other mask passes through.
    public static func normalizedGrants(_ grants: UInt32) -> UInt32 {
        grants == grantAllPrePower || grants == grantAllPreManage || grants == grantAllPreDisplay
            ? grantAll : grants
    }

    /// The three user-facing access presets plus "Custom", DERIVED from the mask (never
    /// stored — design §3.2, no drift). The label vocabulary is the cross-client one the web
    /// console's Access column uses.
    public enum AccessLevel: Sendable, Equatable {
        case fullControl
        case controllerOnly
        case viewOnly
        case custom

        public init(grants: UInt32) {
            switch PunktfunkConnection.normalizedGrants(grants) & PunktfunkConnection.grantAll {
            case PunktfunkConnection.grantAll: self = .fullControl
            case PunktfunkConnection.grantGamepad: self = .controllerOnly
            case 0: self = .viewOnly
            default: self = .custom
            }
        }

        public var label: String {
            switch self {
            case .fullControl: return String(localized: L10n.grantLevelFull)
            case .controllerOnly: return String(localized: L10n.grantLevelController)
            case .viewOnly: return String(localized: L10n.grantLevelView)
            case .custom: return String(localized: L10n.grantLevelCustom)
            }
        }
    }

    /// The session's LIVE effective access grants (`PUNKTFUNK_GRANT_*`): the Welcome advert
    /// first, then latest-wins over every mid-session `AccessUpdate` (a console edit) — so a
    /// 1 Hz poll of this is how the chip and the capture gates track changes. Full control
    /// against an old host, and after close (nothing to restrict on a dead session).
    ///
    /// Courtesy truth only: the HOST enforces the mask regardless. The client uses it to not
    /// capture what can't land — a keyboard that silently does nothing is the failure mode
    /// this exists to prevent.
    public var accessGrants: UInt32 {
        return withLiveHandle(or: Self.grantAll) { h in
            var grants: UInt32 = Self.grantAll
            _ = punktfunk_connection_grants(h, &grants)
            return grants
        }
    }

    /// Seconds until this session's access expires, LIVE (the core counts it down from the
    /// Welcome / the latest `AccessUpdate`, anchored to this device's clock — skew never moves
    /// it). `0` = permanent — show no countdown then; while a deadline exists it clamps to
    /// ≥ 1, so `0` stays unambiguous. Poll ~1 Hz for the "ends in 1 h 58 min" chip.
    public var accessExpiresInSeconds: UInt32 {
        return withLiveHandle(or: 0) { h in
            var secs: UInt32 = 0
            _ = punktfunk_connection_access_expires_in(h, &secs)
            return secs
        }
    }

    /// The session's grants allow controller input (pads, rich DualSense input).
    public var canSendGamepad: Bool { accessGrants & Self.grantGamepad != 0 }
    /// The session's grants allow pointing input (mouse, scroll, touch, pen) — the
    /// pointer-lock / touch-capture gate.
    public var canSendPointer: Bool { accessGrants & Self.grantPointer != 0 }
    /// The session's grants allow key input — the keyboard-grab gate.
    public var canSendKeyboard: Bool { accessGrants & Self.grantKeyboard != 0 }
    /// The session's grants allow the shared clipboard (AND this with
    /// ``hostSupportsClipboard`` before offering the toggle).
    public var canUseClipboard: Bool { accessGrants & Self.grantClipboard != 0 }
    /// The session's grants allow mic injection — hide the mic UI without it.
    public var canUseMic: Bool { accessGrants & Self.grantMic != 0 }

    /// What controller mouse does with a pad: `touchpad` keeps it in the game and moves the
    /// pointer with its touchpads; `full` makes the whole pad a mouse.
    public enum PadMouseMode: UInt8 {
        case off = 0, touchpad = 1, full = 2
    }

    /// The controller-mouse mode every wire pad in `target` shares; a mixed set reads as off.
    public func padMouseMode(_ target: UInt16) -> PadMouseMode {
        return withLiveHandle(or: .off) { h in
            var mode = UInt8(PUNKTFUNK_PAD_MOUSE_OFF)
            _ = punktfunk_connection_pad_mouse_mode(h, target, &mode)
            return PadMouseMode(rawValue: mode) ?? .off
        }
    }

    /// Step the pads in `target` to the next mode: off, touchpad, full. Nil when the session is
    /// gone or the host did not grant pointer input.
    @discardableResult
    public func cyclePadMouse(_ target: UInt16) -> PadMouseMode? {
        return withLiveHandle(or: nil) { h in
            var mode = UInt8(PUNKTFUNK_PAD_MOUSE_OFF)
            guard punktfunk_connection_cycle_pad_mouse(h, target, &mode) == statusOK else { return nil }
            return PadMouseMode(rawValue: mode)
        }
    }

    /// Live scroll inversion at the connection's one outbound seam — seeded from
    /// `settings.invertScroll` at connect; a mid-session change calls this, never a
    /// per-event reseed. False when the session is gone. A change posts
    /// `.punktfunkTouchpadChanged`: an inverted session keeps the host's touchpad off.
    @discardableResult
    public func setInvertScroll(_ invert: Bool) -> Bool {
        let set = withLiveHandle(or: false) { h in
            return punktfunk_connection_set_invert_scroll(h, invert) == statusOK
        }
        if set { NotificationCenter.default.post(name: .punktfunkTouchpadChanged, object: self) }
        return set
    }

    /// Mute this device's speakers. The host keeps sending, and the drain queues silence of
    /// the same length, so an unmute lands in step. False when the session is gone.
    @discardableResult
    public func setAudioMuted(_ muted: Bool) -> Bool {
        withLiveHandle(or: false) { h in punktfunk_connection_set_audio_muted(h, muted) == statusOK }
    }

    /// This device's own mute (`setAudioMuted`). The host operator's mute is a separate bit: the
    /// host stops encoding, so nothing arrives to silence.
    public var audioMuted: Bool { audioMute.device }

    /// Who keeps this session silent: this device, the host's operator, both or neither.
    public var audioMute: (device: Bool, host: Bool) {
        withLiveHandle(or: (false, false)) { h in
            var mask: UInt8 = 0
            guard punktfunk_connection_audio_mute(h, &mask) == statusOK else { return (false, false) }
            return (mask & UInt8(PUNKTFUNK_AUDIO_MUTE_LOCAL) != 0,
                    mask & UInt8(PUNKTFUNK_AUDIO_MUTE_HOST) != 0)
        }
    }

    /// This is a pad session whose host sends its sound when asked (`requestAudio`). Never in a
    /// stream, whose sound needs no ask.
    public var takesAudioAsks: Bool {
        withLiveHandle(or: false) { h in
            var takes = false
            return punktfunk_connection_takes_audio_asks(h, &takes) == statusOK && takes
        }
    }

    /// Ask a pad session's host to send its sound, or to stop. `withNextAudioPcm` has it a moment
    /// later. False when the ask didn't go out: no `takesAudioAsks`, or the session is gone.
    func requestAudio(_ wanted: Bool) -> Bool {
        withLiveHandle(or: false) { h in
            punktfunk_connection_request_audio(h, wanted) == statusOK
        }
    }

    /// Throw away the sound that waits unplayed. It is decoded all the same, so the decoder sees
    /// no gap before the next packet. The core's queue holds 64 packets.
    func dropQueuedAudio() {
        for _ in 0..<64 { _ = try? withNextAudioPcm(timeoutMs: 0) { _ in } }
    }

    /// Whether this stream holds the screen awake right now: always with `keepAwake` (the
    /// "Keep screen awake" setting) on, else only while the player's input is recent. The core
    /// answers, since every input leaves through it. True once closed.
    public func holdsScreenAwake(keepAwake: Bool) -> Bool {
        return withLiveHandle(or: true) { h in
            var hold = true
            _ = punktfunk_connection_holds_screen_awake(h, keepAwake, &hold)
            return hold
        }
    }

    /// Wire pads the host holds now, a bit per pad: declared or driven, not yet removed.
    public var livePads: UInt16 {
        return withLiveHandle(or: 0) { h in
            var mask: UInt16 = 0
            _ = punktfunk_connection_live_pads(h, &mask)
            return mask
        }
    }

    /// Whether the LIVE grants include `bit`. Call with `abiLock` held and a live handle —
    /// the send paths' shape, so the read and the send see the same session.
    private func granted(_ bit: UInt32, handle h: OpaquePointer) -> Bool {
        var grants: UInt32 = Self.grantAll
        _ = punktfunk_connection_grants(h, &grants)
        return grants & bit != 0
    }

    /// One forwarded host-cursor shape (the cursor channel): straight-alpha RGBA,
    /// `rgba.count == width * height * 4`, hotspot within the bitmap. Cache by `serial` —
    /// states reference shapes by it and a re-shown serial never resends pixels.
    public struct CursorShapeEvent: Sendable {
        public let serial: UInt32
        public let width: Int
        public let height: Int
        public let hotX: Int
        public let hotY: Int
        public let rgba: Data
    }

    /// Per-host-tick cursor state: position (host video px, the pointer/hotspot point),
    /// visibility, and the host-driven relative-mode hint (an app grabbed/hid the pointer ⇒
    /// run captured relative; clear ⇒ absolute, reappearing at `x`/`y`). Latest-wins.
    public struct CursorStateEvent: Sendable {
        public let serial: UInt32
        public let visible: Bool
        public let relativeHint: Bool
        public let x: Int32
        public let y: Int32
    }

    /// Pull the next forwarded cursor SHAPE (nil = timeout). Only a session connected with
    /// `clientCaps` cursor bit against a `hostSupportsCursor` host receives any. Drain shape
    /// AND state from ONE dedicated cursor thread (they share a lock).
    public func nextCursorShape(timeoutMs: UInt32 = 0) throws -> CursorShapeEvent? {
        var out = PunktfunkCursorShape()
        return try poll(cursorLock) { h in
            punktfunk_connection_next_cursor_shape(h, &out, timeoutMs)
        } decode: {
            // Copy out of the ABI borrow (valid until the next shape call) immediately.
            let bytes = out.rgba.map { Data(bytes: $0, count: Int(out.len)) } ?? Data()
            return CursorShapeEvent(
                serial: out.serial, width: Int(out.w), height: Int(out.h),
                hotX: Int(out.hot_x), hotY: Int(out.hot_y), rgba: bytes)
        }
    }

    /// Pull the next cursor STATE (nil = timeout). Latest-wins — drain the queue and apply
    /// only the newest. Same thread + gate as [`nextCursorShape`].
    public func nextCursorState(timeoutMs: UInt32 = 0) throws -> CursorStateEvent? {
        var out = PunktfunkCursorState()
        return try poll(cursorLock) { h in
            punktfunk_connection_next_cursor_state(h, &out, timeoutMs)
        } decode: {
            return CursorStateEvent(
                serial: out.serial,
                visible: out.flags & 0x01 != 0,
                relativeHint: out.flags & 0x02 != 0,
                x: out.x, y: out.y)
        }
    }

    /// Tell the host who renders the pointer (the mid-stream mouse-model flip):
    /// `clientDraws = true` — this client draws it locally (the desktop mouse model; the host
    /// excludes the pointer from the video and forwards shape/state); `false` — the host
    /// composites it into the video (the capture model, full fidelity). Idempotent,
    /// latest-wins; harmless against hosts without the cursor cap. Fire-and-forget — errors
    /// are swallowed (a closed session is the only failure and it moots the flip). A quick
    /// enqueue under `abiLock`: the main thread calls it, and the cursor pull thread holds
    /// `cursorLock` through a 100 ms poll.
    public func setCursorRender(clientDraws: Bool) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_set_cursor_render(h, clientDraws)
        }
    }

    /// The resolved codec as a `VideoCodec` (H.264, HEVC, AV1 or PyroWave): picks the decoder and
    /// the bitstream framing.
    public var videoCodec: VideoCodec { VideoCodec(wire: resolvedCodec) }

    /// Connect and start a session at the requested mode: the host makes a virtual output at
    /// exactly that size and refresh. Blocks up to `timeoutMs`.
    ///
    /// `pinSHA256` is the P-256 fingerprint the host goes by, exactly 32 bytes or `invalidPin`:
    /// the saved one, or its advert's (`HostPins`). `pq` is this device's ML-DSA-87 identity, the
    /// only one the host is shown, and the ML-DSA-87 pin the host must prove. Without that pin a
    /// host that has one refuses as `pairAgain`, unless `pinSHA256` is nil too, which takes
    /// whatever host answers. `identity` then only tells the core the P-256 fingerprint a host
    /// may list this device under. Without `pq` the connect runs on `identity`, which a host may
    /// refuse. An `invite` is joined on `pq` alone, and `host` isn't dialed.
    ///
    /// `compositor`, `gamepad` and `bitrateKbps` default to the host's choice; read the
    /// `resolved…` values after. `audioRateHz`/`audioBits` ask for a format: 48 000/16 is the
    /// Opus plane, anything else the bit-exact `0xD3` plane, an opt-in (2.1–8.5 Mbps for stereo).
    /// A format the host declines falls back to Opus 48 kHz: open the output from `resolvedAudio…`.
    ///
    /// `unlock` opens a profile on a person's own account and goes to a pinned host only
    /// (`invalidPin` without a pin). It is wiped when this returns, so it dials once.
    /// `view` is the size the picture is shown at when smaller than the mode
    /// (`EffectiveSettings.streamView`): a host that reads it encodes that size instead.
    /// `displayMM` is the picture's size on the glass in mm and `monitorMM` its whole monitor's,
    /// `0` on a side unknown: the host declares a display that size, scaled as that monitor.
    public init(
        host: String, port: UInt16 = 9777,
        width: UInt32, height: UInt32, refreshHz: UInt32,
        refreshMilliHz: UInt32 = 0,
        view: (width: UInt32, height: UInt32)? = nil,
        displayMM: (width: UInt16, height: UInt16) = (0, 0),
        monitorMM: (width: UInt16, height: UInt16) = (0, 0),
        pinSHA256: Data? = nil,
        identity: ClientIdentity? = nil,
        pq: PQTrust? = nil,
        invite: HostInvite? = nil,
        compositor: Compositor = .auto,
        gamepad: GamepadType = .auto,
        bitrateKbps: UInt32 = 0,
        videoCaps: UInt8 = 0,
        audioChannels: UInt8 = 2,
        audioRateHz: UInt32 = 48_000,
        audioBits: UInt8 = 16,
        videoCodecs: UInt8 = 0x02, // PUNKTFUNK_CODEC_HEVC — the codecs this client can decode
        preferredCodec: UInt8 = 0, // 0 = auto; else PUNKTFUNK_CODEC_* soft preference
        clientCaps: UInt8 = 0, // PUNKTFUNK_CLIENT_CAP_*; _CURSOR = render the host cursor locally
        videoFit: UInt8 = 0, // PUNKTFUNK_VIDEO_FIT_*: how this view fills; a host framing for another device reframes to it
        launchID: String? = nil,
        profileID: String? = nil, // the host profile to play as; nil lets the host choose
        takeOver: Bool = false, // end the other device's stream of that profile; this dial only
        deviceName: String? = nil, // nil = this device's OS name (`DeviceName.current`)
        timeoutMs: UInt32 = 10_000,
        // `deliveryProbeOnly` dials a network check's probes-only session, `deliveryPadOnly` a
        // pad session; 0 streams.
        deliveryFlags: UInt8 = 0,
        settings: EffectiveSettings = EffectiveSettings(defaults: .standard),
        // Every display the stream shows, screen 0 first at this mode; none for one. With
        // `showsScreens` a later `requestScreens` may ask for them though none is asked here.
        screens: ScreenAsk = .none,
        showsScreens: Bool = false,
        unlock: ProfileUnlock? = nil,
        // The headset this session streams to; nil is a plain session. Read `vrEyeSize` after.
        vrHeadset: VrHeadset? = nil,
        // On this thread; the connect then waits for the operator's verdict, not `timeoutMs`.
        onPending: OnPending? = nil,
        // Ends this connect from another thread; it then fails.
        cancel: ConnectCancel? = nil
    ) throws {
        defer { unlock?.secret.wipe() }
        self.settings = settings
        self.showsScreens = showsScreens
        self.connectView = view
        _ = Self.abiVersionGate // version-equality guard — fail loudly before the first C call
        if let pin = pinSHA256, pin.count != 32 { throw PunktfunkClientError.invalidPin }
        if let pin = pq?.hostPin, pin.sha256.count != 32 { throw PunktfunkClientError.invalidPin }
        if unlock != nil, pinSHA256 == nil { throw PunktfunkClientError.invalidPin }
        // A wiped unlock already dialed once.
        if let unlock, unlock.secret.count == 0 {
            throw PunktfunkClientError.status(PUNKTFUNK_STATUS_INVALID_ARG.rawValue)
        }
        var observed = [UInt8](repeating: 0, count: 32)
        // Why a failed connect failed (PunktfunkStatus): lets a typed host rejection
        // ("denied in the console", "approval timed out", "host busy") surface as
        // `.rejected` instead of the undifferentiated `.connectFailed`.
        var connectStatus: Int32 = 0
        // `videoCaps` gates a 10-bit or PQ stream (0: 8-bit BT.709 SDR); `launchID` (a host
        // library id like "steam:570") asks the host to launch that title. `label` is the name an
        // unpaired knock shows in the host's approval list: `DeviceName.current` unless overridden.
        let override = deviceName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let label = override.isEmpty ? DeviceName.current : override
        // LOAD-BEARING: the pair goes out as `0`/`0` unless a non-default format is asked for.
        // Core reads any explicit pair, 48 000/16 included, as a lossless ask and sets
        // `CLIENT_CAP_AUDIO_HIRES`; `AudioFormatChoice.opus.wire` is `(48_000, 16)`.
        let wantsHiRes = audioRateHz != 48_000 || audioBits != 16
        // Every option by field name; zero is auto/unspecified. The C strings are set below,
        // inside the scopes that keep them alive for the call.
        var opts = PunktfunkConnectOpts()
        opts.struct_size = UInt32(MemoryLayout<PunktfunkConnectOpts>.size)
        opts.port = port
        opts.width = width
        opts.height = height
        opts.refresh_hz = refreshHz
        // The display's exact rate. The core drops one that is not `refreshHz`'s fraction.
        opts.refresh_mhz = refreshMilliHz
        opts.view_width = view?.width ?? 0
        opts.view_height = view?.height ?? 0
        opts.display_width_mm = displayMM.width
        opts.display_height_mm = displayMM.height
        // A picture of unknown size states no monitor.
        let monitor = PictureMM(displayMM, monitor: monitorMM).monitor
        opts.monitor_width_mm = monitor.width
        opts.monitor_height_mm = monitor.height
        opts.compositor = compositor.rawValue
        opts.gamepad = gamepad.rawValue
        opts.bitrate_kbps = bitrateKbps
        opts.pyrowave_bpp_x100 = settings.pyrowaveBppX100
        // The stage-2 pump rebuilds its decoder on an AU flagged `newFormat`.
        opts.reformat = UInt8(PUNKTFUNK_REFORMAT_VIDEO)
        opts.video_caps = videoCaps
        opts.audio_channels = audioChannels
        opts.delivery_flags = deliveryFlags
        opts.audio_rate_hz = wantsHiRes ? audioRateHz : 0
        opts.audio_bits = wantsHiRes ? audioBits : 0
        // The drain reopens playback when `withNextAudioPcm` reports a new audio format.
        opts.reformat |= UInt8(PUNKTFUNK_REFORMAT_AUDIO)
        // The stream views read the compositor and the caps again on `.punktfunkCapsChanged`.
        opts.reformat |= UInt8(PUNKTFUNK_REFORMAT_CAPS)
        opts.video_codecs = videoCodecs
        opts.preferred_codec = preferredCodec
        opts.client_caps = clientCaps
        opts.video_fit = videoFit
        opts.shows_screens = showsScreens ? 1 : 0
        // This build asks for a locked profile's password and dials again.
        opts.prompts_unlock = 1
        opts.take_over = takeOver ? 1 : 0
        opts.timeout_ms = timeoutMs
        opts.cancel = cancel?.handle
        defer { withExtendedLifetime(cancel) {} }
        vrHeadset?.apply(to: &opts)
        let dialed = withPending(onPending) { pending, context in host.withCString { cs in
            (opts.on_pending, opts.on_pending_ctx) = (pending, context)
            return withInvite(invite) { inviteServer, inviteCode, rejoin in
            withPEMs(identity) { cert, key in
                withPEMs(pq?.identity) { pqCert, pqKey in
                    withOptionalCString(launchID) { launch in
                        withOptionalCString(profileID) { profile in
                            withOptionalCString(settings.presetID) { presetID in
                                withOptionalCString(settings.presetName) { presetName in
                                    settings.hostScreen.withCString { hostScreen in
                                        label.withCString { name in
                                            opts.profile_id = profile
                                            opts.host = cs
                                            opts.client_cert_pem = cert
                                            opts.client_key_pem = key
                                            opts.pq_cert_pem = pqCert
                                            opts.pq_key_pem = pqKey
                                            opts.pq_pin_confirmed = pq?.hostPin?.confirmed == true ? 1 : 0
                                            opts.invite_server = inviteServer
                                            opts.invite_code = inviteCode
                                            opts.invite_rejoin = rejoin
                                            opts.launch_id = launch
                                            opts.device_name = name
                                            // This dial's preset; nil names none.
                                            opts.preset_id = presetID
                                            opts.preset_name = presetName
                                            // The preset's screen wish; empty asks for none.
                                            opts.host_screen = hostScreen
                                            func dial(
                                                _ pin: UnsafePointer<UInt8>?, _ pqPin: UnsafePointer<UInt8>?
                                            ) -> OpaquePointer? {
                                                opts.pin_sha256 = pin
                                                opts.pq_pin_sha256 = pqPin
                                                // Read during the call only.
                                                let (views, areas) = (screens.views, screens.areas)
                                                return screens.records.withUnsafeBufferPointer { list in
                                                    views.withUnsafeBufferPointer { views in
                                                        areas.withUnsafeBufferPointer { areas in
                                                        opts.screens = list.baseAddress
                                                        opts.screen_count = UInt8(clamping: list.count)
                                                        opts.screen_views =
                                                            views.count == list.count ? views.baseAddress : nil
                                                        opts.screen_areas =
                                                            areas.count == list.count ? areas.baseAddress : nil
                                                        func call() -> OpaquePointer? {
                                                            punktfunk_connect_opts(
                                                                &opts, &observed, &connectStatus)
                                                        }
                                                        guard let unlock else { return call() }
                                                        return unlock.withC { c in
                                                            opts.unlock = c
                                                            defer { opts.unlock = nil }
                                                            return call()
                                                        }
                                                        }
                                                    }
                                                }
                                            }
                                            return withOptionalBytes(pinSHA256) { pin in
                                                withOptionalBytes(pq?.hostPin?.sha256) { pqPin in
                                                    dial(pin, pqPin)
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            }
        } }
        guard let opened = dialed else {
            // A join proves the link's own certificate, so another one is another host's.
            if invite != nil, connectStatus == PUNKTFUNK_STATUS_CRYPTO.rawValue {
                throw PunktfunkClientError.invite(.identityChanged)
            }
            if let why = InviteFailure(status: connectStatus) {
                throw PunktfunkClientError.invite(why)
            }
            if let rejection = HostRejection(status: connectStatus) {
                throw PunktfunkClientError.rejected(rejection, said: hostRefusalText())
            }
            throw PunktfunkClientError.connectFailed
        }
        // Nothing else holds `self` yet, so the reads below take the local, without a lock.
        handle = opened
        // Scroll inversion lives at the core's outbound seam — seeded once from the session
        // settings; a live change goes through `setInvertScroll`, not a per-event reseed.
        _ = punktfunk_connection_set_invert_scroll(opened, settings.invertScroll)
        hostFingerprint = Data(observed)
        var learned: UInt8 = UInt8(PUNKTFUNK_PQ_PIN_NONE)
        var learnedPin = [UInt8](repeating: 0, count: 32)
        _ = punktfunk_connection_pq_pin(opened, &learned, &learnedPin)
        // A join confirmed the pin it dialed, and takes no other from the host.
        if invite == nil, learned != UInt8(PUNKTFUNK_PQ_PIN_NONE) {
            pqPin = PQPin(
                sha256: Data(learnedPin), confirmed: learned == UInt8(PUNKTFUNK_PQ_PIN_CONFIRMED))
        }
        hostPins = HostPins(name: hostFingerprint, pq: pqPin ?? pq?.hostPin)
        joined = invite.flatMap { Self.readJoined(opened, through: $0) }
        var w: UInt32 = 0, h: UInt32 = 0, hz: UInt32 = 0
        _ = punktfunk_connection_mode(opened, &w, &h, &hz)
        self.width = w
        self.height = h
        self.refreshHz = hz
        var mhz: UInt32 = 0
        _ = punktfunk_connection_refresh_mhz(opened, &mhz)
        self.refreshMilliHz = mhz
        var gp: UInt32 = 0
        _ = punktfunk_connection_gamepad(opened, &gp)
        resolvedGamepad = GamepadType(rawValue: gp) ?? .auto
        // What we asked for, straight off the parameter — the echo above only speaks for a pad
        // that declared this same kind (see `motionReaches(declared:)`).
        requestedGamepad = gamepad
        var br: UInt32 = 0
        _ = punktfunk_connection_bitrate(opened, &br)
        resolvedBitrateKbps = br
        openedFormat = Self.readFormat(opened)
        // The format the host RESOLVED, which may be below what `audioRateHz`/`audioBits` asked
        // for — the host's gate declines to Opus 48 kHz rather than failing the connect.
        let audio = Self.readAudioFormat(opened, or: AudioFormat(
            channels: 2, rateHz: 48_000, frameUs: UInt16(PUNKTFUNK_AUDIO_FRAME_MS * 1000)))
        resolvedAudioChannels = audio.channels
        resolvedAudioRateHz = audio.rateHz
        resolvedAudioFrameUs = audio.frameUs
        var bits: UInt8 = 16
        _ = punktfunk_connection_audio_bits(opened, &bits)
        resolvedAudioBits = bits
        _ = punktfunk_connection_codec(opened, &openedCodec)
        var shard: UInt32 = 1408
        _ = punktfunk_connection_shard_payload(opened, &shard)
        shardPayload = shard
        var shared = false
        _ = punktfunk_connection_shares_screen(opened, &shared)
        sharesScreen = shared
        var reason: UInt8 = 0
        _ = punktfunk_connection_screen_role_reason(opened, &reason)
        screenRoleReason = ScreenRoleReason(rawValue: reason) ?? .asAsked
        // Where this host serves its game library, straight from the session's Welcome. 0 = the
        // host advertised none (older host / no management API), and the caller keeps whatever it
        // already had. This is the answer that does NOT require an mDNS advert to have been seen.
        var mgmt: UInt16 = 0
        _ = punktfunk_connection_mgmt_port(opened, &mgmt)
        hostMgmtPort = mgmt
        var eyeWidth: UInt32 = 0, eyeHeight: UInt32 = 0
        _ = punktfunk_connection_vr_eye_size(opened, &eyeWidth, &eyeHeight)
        vrEyeSize = eyeWidth > 0 && eyeHeight > 0 ? (eyeWidth, eyeHeight) : nil
        // Every update with a route nudges the core, the first included: a nudge is one datagram.
        pathMonitor.pathUpdateHandler = { [weak self] path in
            if path.status == .satisfied { self?.pathChanged() }
        }
        pathMonitor.start(queue: DispatchQueue(label: "punktfunk.path", qos: .userInitiated))
    }

    private static func readJoined(
        _ handle: OpaquePointer, through invite: HostInvite
    ) -> (invite: HostInvite, hostName: String)? {
        var joined = false
        var rejoin = [UInt8](repeating: 0, count: 16)
        var name = [CChar](repeating: 0, count: 65)
        let rc = punktfunk_connection_joined(
            handle, &joined, &rejoin, &name, UInt(name.count))
        guard rc == statusOK, joined else { return nil }
        let next = HostInvite(server: invite.server, code: invite.code, rejoin: Data(rejoin))
        return (next, String(cString: name))
    }

    /// The device's network path changed. The core re-picks the socket's source address and
    /// shows the host where this device now is, so a roam heals within a round trip instead of
    /// a keep-alive. Silently dropped after close.
    public func pathChanged() {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_path_changed(h)
        }
    }

    /// A bandwidth speed-test measurement (see `startSpeedTest`). Partial until `done`.
    public struct ProbeResult: Sendable, Equatable {
        /// The host's end-of-burst report arrived — the numbers are final.
        public let done: Bool
        /// Probe payload bytes / packets the client received.
        public let recvBytes: UInt64
        public let recvPackets: UInt32
        /// Probe payload bytes / packets the host reported sending.
        public let hostBytes: UInt64
        public let hostPackets: UInt32
        /// Client-measured receive window (first→last probe AU), milliseconds.
        public let elapsedMs: UInt32
        /// Measured goodput, kilobits per second.
        public let throughputKbps: UInt32
        /// Link loss `(wire packets sent − received) / wire packets sent`, percent (0 if unknown).
        public let lossPct: Float

        public init(
            done: Bool, recvBytes: UInt64, recvPackets: UInt32, hostBytes: UInt64,
            hostPackets: UInt32, elapsedMs: UInt32, throughputKbps: UInt32, lossPct: Float
        ) {
            self.done = done
            self.recvBytes = recvBytes
            self.recvPackets = recvPackets
            self.hostBytes = hostBytes
            self.hostPackets = hostPackets
            self.elapsedMs = elapsedMs
            self.throughputKbps = throughputKbps
            self.lossPct = lossPct
        }
    }

    /// Start a bandwidth speed test: the host bursts filler over the data plane at
    /// `targetKbps` of goodput for `durationMs` (clamped host-side to ≤ 10 Gbit/s / ≤ 5 s)
    /// beside the video it is already sending. Non-blocking — poll `probeResult()` until
    /// `done`. Starting a probe resets any prior measurement. Silently dropped after close.
    /// Tests only: the loopback test drives one burst end to end; the app runs `networkCheck`.
    func startSpeedTest(targetKbps: UInt32, durationMs: UInt32) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_speed_test(h, targetKbps, durationMs)
        }
    }

    /// The current speed-test measurement (zeros before any probe; partial until `done`).
    /// Safe to poll from any thread; nil after close.
    public func probeResult() -> ProbeResult? {
        return withLiveHandle(or: nil) { h in
            var out = PunktfunkProbeResult()
            guard punktfunk_connection_probe_result(h, &out) == statusOK else { return nil }
            return ProbeResult(
                done: out.done != 0,
                recvBytes: out.recv_bytes, recvPackets: out.recv_packets,
                hostBytes: out.host_bytes, hostPackets: out.host_packets,
                elapsedMs: out.elapsed_ms, throughputKbps: out.throughput_kbps,
                lossPct: out.loss_pct)
        }
    }

    /// `EXT_DELIVERY_PROBE_ONLY`: a diagnostic session that builds no pipeline.
    public static let deliveryProbeOnly: UInt8 = 2

    /// A pad session: this device's controllers and their feedback, with no picture. The
    /// host's sound comes only when asked for (`requestAudio`).
    public static let deliveryPadOnly = UInt8(PUNKTFUNK_EXT_DELIVERY_PAD_ONLY)

    /// One round at a rate the link holds: the loss figure a speed test shows.
    public struct CleanRound: Sendable, Equatable {
        public let rateKbps: UInt32
        public let lossPct: Float
        /// Spread of the inter-arrival gap, microseconds.
        public let jitterUs: UInt32
    }

    /// One finding of the network check, by id (the core's `FindingId` as a byte); the words are
    /// the app's.
    public struct HealthFinding: Sendable, Equatable {
        public let id: UInt8
        public let severity: UInt8
        public let numbers: [UInt32]
    }

    /// The network check's report (see `networkCheck()`).
    public struct HealthReport: Sendable, Equatable {
        /// What the link carries, kbps; `wall` = the ramp found its limit rather than a floor.
        public let ceilingKbps: UInt32
        public let wall: Bool
        /// nil toward a host without a ramp, where no loss figure is honest.
        public let clean: CleanRound?
        public let clientIfaceKind: UInt8
        public let clientLinkMbps: UInt32
        public let clientRcvbufKb: UInt32
        public let hostIfaceKind: UInt8
        public let hostLinkMbps: UInt32
        public let hostSndbufKb: UInt32
        /// Loss of the bursts leg and the capped leg, percent, as many as ran.
        public let legLossPct: [Float]
        public let findings: [HealthFinding]
    }

    /// Run the network check over this connection: the ceiling the bring-up ramp proved, a clean
    /// round under it, two shaped legs, both ends' facts, and the findings. Blocking for ten
    /// to twenty seconds — call it off the main thread. The connection should have been dialled
    /// with `deliveryFlags: deliveryProbeOnly`. nil when the host declined, a round never
    /// reported, or after close.
    public func networkCheck() -> HealthReport? {
        return withLiveHandle(holding: checkLock, or: nil) { h in
            var out = PunktfunkHealthReport()
            guard punktfunk_connection_network_check(h, &out) == statusOK else { return nil }
            let clean: CleanRound? = out.has_clean != 0
                ? CleanRound(rateKbps: out.clean_rate_kbps, lossPct: out.clean_loss_pct,
                             jitterUs: out.clean_jitter_us)
                : nil
            let legs: [Float] = withUnsafeBytes(of: out.leg_loss_pct) { raw in
                Array(raw.bindMemory(to: Float.self).prefix(Int(out.n_legs)))
            }
            let findings: [HealthFinding] = withUnsafeBytes(of: out.findings) { raw in
                raw.bindMemory(to: PunktfunkHealthFinding.self).prefix(Int(out.n_findings)).map { f in
                    let numbers = withUnsafeBytes(of: f.numbers) { n in
                        Array(n.bindMemory(to: UInt32.self))
                    }
                    return HealthFinding(id: f.id, severity: f.severity, numbers: numbers)
                }
            }
            return HealthReport(
                ceilingKbps: out.ceiling_kbps, wall: out.wall != 0, clean: clean,
                clientIfaceKind: out.client_iface_kind, clientLinkMbps: out.client_link_mbps,
                clientRcvbufKb: out.client_rcvbuf_kb,
                hostIfaceKind: out.host_iface_kind,
                hostLinkMbps: out.host_link_mbps, hostSndbufKb: out.host_sndbuf_kb,
                legLossPct: legs, findings: findings)
        }
    }

    /// Ask the host to switch the live session to a new mode (window resized) — no
    /// reconnect. Non-blocking; on acceptance the stream continues at the new mode (the
    /// first new-mode AU is an IDR with fresh parameter sets — `AnnexB.formatDescription`
    /// refresh-on-IDR already handles it) and `currentMode()` reflects the switch.
    /// At the live size the host keeps the view it scales to, so a rate pick leaves its scale.
    public func requestMode(width: UInt32, height: UInt32, refreshHz: UInt32) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_request_mode_exact(
                h, width, height, exactRate(refreshHz, live: h), true, 0, 0)
        }
    }

    /// The exact rate a switch to `refreshHz` asks for, in millihertz. The live rate and the
    /// one this session connected at keep their fraction (a resize, the ring's Native); any
    /// other rate is whole hertz.
    private func exactRate(_ refreshHz: UInt32, live h: OpaquePointer) -> UInt32 {
        var live: UInt32 = 0
        _ = punktfunk_connection_refresh_mhz(h, &live)
        for known in [live, refreshMilliHz] where (known + 500) / 1000 == refreshHz {
            return known
        }
        return refreshHz &* 1000
    }

    /// `requestMode` shown at `view`, the size the picture is shown at when smaller
    /// (`RenderScale.view`). nil asks for the mode itself and clears a view the host keeps.
    /// `exactMilliHz` is `refreshHz` to the millihertz, for a screen whose rate is a fraction.
    /// `sizeMM` is the size the picture then has on the glass and the size of the monitor it
    /// is then on, for one that changed size or moved to another screen: the host scales its
    /// desktop for them. Zero is glass of no known size, and nil a picture as large as before
    /// on the same monitor.
    public func requestMode(
        width: UInt32, height: UInt32, refreshHz: UInt32,
        view: (width: UInt32, height: UInt32)?, exactMilliHz: UInt32? = nil,
        sizeMM: PictureMM? = nil
    ) {
        withLiveHandle(or: ()) { h in
            let mhz = exactMilliHz ?? exactRate(refreshHz, live: h)
            let shown = (width: view?.width ?? 0, height: view?.height ?? 0)
            guard let sizeMM else {
                _ = punktfunk_connection_request_mode_exact(
                    h, width, height, mhz, false, shown.width, shown.height)
                return
            }
            _ = punktfunk_connection_request_mode_on_monitor(
                h, width, height, mhz, false, shown.width, shown.height,
                sizeMM.width, sizeMM.height, sizeMM.monitor.width, sizeMM.monitor.height)
        }
    }

    /// The decoder needs an IDR: under the host's infinite GOP none comes unasked. Safe to call
    /// per frame while it is wedged: with a decoder reporting, the core arms the freeze and
    /// sends one ask per 100 ms window. Fire-and-forget; the keyframe is the only ack.
    /// Silently dropped after close.
    public func requestKeyframe() {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_request_keyframe(h)
        }
    }

    /// Ask the host to send no video, or to send it again. Sound, input and the session go on,
    /// and the first AU afterwards is a keyframe. False when the host can't, or the session is
    /// gone: a host that can't sends on.
    @discardableResult
    public func setVideoPaused(_ paused: Bool) -> Bool {
        withLiveHandle(or: false) { h in
            punktfunk_connection_set_video_paused(h, paused) == statusOK
        }
    }

    /// Background-keep-alive video drop (opt-in). While true, both video pumps keep DRAINING
    /// `nextAU()` but DISCARD each AU before any VideoToolbox/Metal decode or render — the
    /// crash/jetsam-safe way to hold a backgrounded session (audio keeps rendering; no GPU work
    /// off-screen). A host that takes a pause (`setVideoPaused`) sends none. Set on
    /// `SessionModel.enterBackground`, cleared on `exitBackground`. Its own tiny lock — read on
    /// the pump thread every iteration, written on the main actor; never contends the ABI/plane
    /// locks.
    private let videoDropLock = NSLock()
    private var videoDropped = false
    public var isVideoDropped: Bool {
        videoDropLock.lock(); defer { videoDropLock.unlock() }
        return videoDropped
    }
    public func setVideoDropped(_ dropped: Bool) {
        videoDropLock.lock(); videoDropped = dropped; videoDropLock.unlock()
    }

    // MARK: - Loss recovery
    //
    // The freeze, the RFI and keyframe asks and their one ask window live in the core. A pump
    // reports what its decoder saw through these five calls and obeys `admit` and the hold.

    /// Report one AU before decode, in receive order. On a gap the core arms the freeze and asks
    /// the host for the lost range. `admit` false: drop the AU, it sits behind one already seen
    /// and would rewind the decoder. `gap` is the frames lost ahead of it. After close every AU
    /// is admitted.
    public func recoveryOnFrame(_ frameIndex: UInt32) -> (admit: Bool, gap: UInt32) {
        return withLiveHandle(or: (true, 0)) { h in
            var admit = true
            var gap: UInt32 = 0
            _ = punktfunk_connection_recovery_on_frame(h, frameIndex, true, 0, &admit, &gap)
            return (admit, gap)
        }
    }

    /// Report one decoded picture by its AU's wire flags. True: keep the last good picture on
    /// glass instead of this one. VideoToolbox flags no keyframe and the client keeps no
    /// reference ledger, so the flags carry it all.
    public func recoveryOnDecoded(flags: UInt32) -> Bool {
        return withLiveHandle(or: false) { h in
            var hold = false
            _ = punktfunk_connection_recovery_on_decoded(
                h, flags, false, UInt32(PUNKTFUNK_ANCHOR_EVIDENCE_UNAVAILABLE), 0, &hold, nil)
            return hold
        }
    }

    /// Report an AU the decoder refused. Three in a row freeze and ask for a keyframe.
    public func recoveryOnNoOutput() {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_recovery_on_no_output(h)
        }
    }

    /// Report a loss the frame index cannot show, such as a wedged decoder: the core freezes
    /// and asks for a keyframe.
    public func recoveryLost() {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_recovery_lost(h)
        }
    }

    /// The decoder is gone or parked: a pump start, a background drain. Drops the freeze so
    /// the core asks for nothing until the next report starts a fresh one.
    public func recoveryReset() {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_recovery_reset(h)
        }
    }

    /// Whether an intra-refresh wave heals the decoder in use. `false` makes the host answer a
    /// loss it cannot anchor with a keyframe. Say it for each decoder opened.
    public func setWaveHeals(_ heals: Bool) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_set_wave_heals(h, heals)
        }
    }

    /// Report one decoded frame's decode-stage latency, in microseconds (the AU leaving `nextAU`
    /// through its VideoToolbox output). This feeds the Automatic bitrate controller's decode
    /// signal — the only one that sees this device's decoder — so the rate is capped at the real
    /// decode limit instead of climbing to the network link ceiling and choking the decoder. Cheap;
    /// silently dropped after close. Only worth calling when `wantsDecodeLatency()` is true.
    public func reportDecodeUs(_ us: UInt32) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_report_decode_us(h, us)
        }
    }

    /// The decoder gave the picture of frame `frameIndex` (`AccessUnit.frameIndex`) back at
    /// `decodedNs`, client `CLOCK_REALTIME`, for the frame report the host reads. Call it once
    /// per picture. Cheap; dropped after close.
    public func reportPictureOut(frameIndex: UInt32, decodedNs: Int64) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_report_picture_out(h, frameIndex, UInt64(max(0, decodedNs)))
        }
    }

    // MARK: - Stats overlay

    /// One stats-overlay line and how to paint it (the core's `hud::Role` codes).
    public struct HudLine: Sendable, Equatable {
        public enum Role: UInt8, Sendable { case primary = 0, detail, muted, warn }
        public let role: Role
        public let text: String
        public init(role: Role, text: String) {
            self.role = role
            self.text = text
        }

        /// Parse the core's `<role>\t<text>\n` lines. A line with no tab is dropped.
        public static func decode(_ s: String) -> [HudLine] {
            s.split(separator: "\n").compactMap { line in
                guard let tab = line.firstIndex(of: "\t") else { return nil }
                let role = UInt8(line[..<tab]).flatMap(Role.init(rawValue:)) ?? .primary
                return HudLine(role: role, text: String(line[line.index(after: tab)...]))
            }
        }
    }

    /// What only the app knows about the window being drawn: the floor policy, its own audio
    /// ring, the preset, and Apple-only diagnostic lines (Advanced Detailed).
    public struct HudFacts: Sendable {
        public var onGlass = true
        public var shaveOsFloor = false
        public var audioBufferMs: UInt32 = 0
        public var avOffsetMs: Int32 = 0
        public var preset: String?
        public var extras: [HudLine] = []
        /// The decoded picture's size. The core names it beside a larger host mode.
        public var picture: (width: UInt32, height: UInt32)?
        public init() {}
    }

    /// One frame left the decoder (`receivedNs` = the AU's reassembly stamp; both client
    /// `CLOCK_REALTIME`). Cheap; dropped after close.
    public func hudDecoded(ptsNs: UInt64, receivedNs: Int64, decodedNs: Int64) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_hud_decoded(
                h, ptsNs, UInt64(max(0, receivedNs)), UInt64(max(0, decodedNs)))
        }
    }

    /// One frame reached the screen at `displayedNs` (client `CLOCK_REALTIME`).
    public func hudDisplayed(ptsNs: UInt64, decodedNs: Int64, displayedNs: Int64) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_hud_displayed(
                h, ptsNs, UInt64(max(0, decodedNs)), UInt64(max(0, displayedNs)))
        }
    }

    /// One shown frame's Moonlight display time: the decoder returned, rendering started, the
    /// render call returned (all client `CLOCK_REALTIME`).
    public func hudRendered(returnedNs: Int64, startedNs: Int64, presentedNs: Int64) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_hud_rendered(
                h, UInt64(max(0, returnedNs)), UInt64(max(0, startedNs)),
                UInt64(max(0, presentedNs)))
        }
    }

    /// One sample of the OS present pipeline's depth (the display link's vend lead), ns.
    public func hudOsFloor(ns: Int64) {
        guard ns > 0 else { return }
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_hud_os_floor(h, UInt64(ns))
        }
    }

    /// The charge of the device this app runs on, for every window drained from now on; nil = no
    /// battery. The core decides when the figure shows.
    public func hudBattery(_ charge: DeviceBattery.Charge?) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_hud_battery(
                h, Int32(charge?.percent ?? -1), charge?.onPower ?? false)
        }
    }

    /// Close the overlay's window, once a second; `hudPanel` and `hudLines` read what it kept.
    public func hudDrain() {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_hud_drain(h)
        }
    }

    /// The last drained window as overlay lines at `tier`, in the Advanced vocabulary when
    /// `advanced`. Empty after close.
    public func hudLines(tier: StatsVerbosity, advanced: Bool, facts: HudFacts) -> [HudLine] {
        hudText(punktfunk_connection_hud_text, tier, advanced, facts).map(HudLine.decode) ?? []
    }

    /// The last drained window as the panel the overlay draws. nil at Off, before the first drain
    /// and after close.
    public func hudPanel(tier: StatsVerbosity, advanced: Bool, facts: HudFacts) -> StatsPanel? {
        hudText(punktfunk_connection_hud_panel, tier, advanced, facts).flatMap(StatsPanel.decode)
    }

    /// `punktfunk_connection_hud_text`, or its twin with the same arguments.
    private typealias HudCall = (
        OpaquePointer?, UInt32, Bool, UnsafePointer<PunktfunkHudFacts>?,
        UnsafeMutablePointer<CChar>?, UInt, UnsafeMutablePointer<UInt>?
    ) -> Int32

    private func hudText(
        _ call: HudCall, _ tier: StatsVerbosity, _ advanced: Bool, _ facts: HudFacts
    ) -> String? {
        return withLiveHandle(or: nil) { h in
            // The C ABI's tier numbers, 0 off to 3 detailed.
            let index: UInt32 = switch tier {
            case .off: 0
            case .compact: 1
            case .normal: 2
            case .detailed: 3
            }
            let extras = facts.extras.map { "\($0.role.rawValue)\t\($0.text)\n" }.joined()
            return (facts.preset ?? "").withCString { preset in
                extras.withCString { extrasPtr in
                    var f = PunktfunkHudFacts()
                    f.struct_size = UInt32(MemoryLayout<PunktfunkHudFacts>.size)
                    f.on_glass = facts.onGlass
                    f.shave_os_floor = facts.shaveOsFloor
                    f.audio_buffer_ms = facts.audioBufferMs
                    f.av_offset_ms = facts.avOffsetMs
                    f.preset = facts.preset == nil ? nil : preset
                    f.extras = extrasPtr
                    (f.picture_width, f.picture_height) = facts.picture ?? (0, 0)
                    var cap = 8192
                    while true {
                        var buf = [CChar](repeating: 0, count: cap)
                        var needed: UInt = 0
                        let rc = call(h, index, advanced, &f, &buf, UInt(buf.count), &needed)
                        if rc == statusOK { return String(cString: buf) }
                        // Longer than the buffer: grow once to the size the core asked for.
                        guard Int(needed) > cap else { return nil }
                        cap = Int(needed)
                    }
                }
            }
        }
    }

    /// Whether `reportDecodeUs` is worth calling this session: true only when the adaptive-bitrate
    /// controller is armed (Automatic bitrate, non-PyroWave). Query once — constant for the session
    /// — and skip the per-frame decode measurement entirely when it's false. False after close.
    public func wantsDecodeLatency() -> Bool {
        return withLiveHandle(or: false) { h in
            var out = false
            _ = punktfunk_connection_wants_decode_latency(h, &out)
            return out
        }
    }

    /// The currently active session mode (updated by accepted `requestMode` switches).
    public func currentMode() -> (width: UInt32, height: UInt32, refreshHz: UInt32) {
        withLiveHandle(or: (0, 0, 0)) { hd in
            var w: UInt32 = 0, h: UInt32 = 0, hz: UInt32 = 0
            _ = punktfunk_connection_mode(hd, &w, &h, &hz)
            return (w, h, hz)
        }
    }

    /// Mode switches the host refused this session, counted: one more since a `requestMode`
    /// means the stream keeps its mode.
    public var modeRefusals: UInt32 {
        withLiveHandle(or: 0) { h in
            var refusals: UInt32 = 0
            _ = punktfunk_connection_mode_refusals(h, &refusals)
            return refusals
        }
    }

    /// Posts `.punktfunkModeChanged` on main when the live mode moved, or the host refused a
    /// switch, since the last look. The pump thread's, under `pumpLock`.
    private func noteMode(_ h: OpaquePointer) {
        var w: UInt32 = 0, high: UInt32 = 0, mhz: UInt32 = 0, refusals: UInt32 = 0
        _ = punktfunk_connection_mode(h, &w, &high, nil)
        _ = punktfunk_connection_refresh_mhz(h, &mhz)
        _ = punktfunk_connection_mode_refusals(h, &refusals)
        let now = SIMD4(w, high, mhz, refusals)
        guard now != seenMode else { return }
        seenMode = now
        DispatchQueue.main.async {
            NotificationCenter.default.post(name: .punktfunkModeChanged, object: self)
        }
    }

    /// Posts `.punktfunkCapsChanged` on main when the capability sequence moved since the last
    /// look. The pump thread's, under `pumpLock`.
    private func noteCaps(_ h: OpaquePointer) {
        var seq: UInt32 = 0
        guard punktfunk_connection_caps_seq(h, &seq) == statusOK, seq != seenCapsSeq else { return }
        seenCapsSeq = seq
        DispatchQueue.main.async {
            let line = "capabilities changed seq=\(seq) compositor=\(self.resolvedCompositor.canonicalName)"
                + " cursor=\(self.hostSupportsCursor) pen=\(self.hostSupportsPen)"
                + " touch=\(self.hostSupportsTouch) text=\(self.hostSupportsText)"
                + " touchpad=\(self.hostPresentsTouchpad)"
            capsLog.info("\(line, privacy: .public)")
            NotificationCenter.default.post(name: .punktfunkCapsChanged, object: self)
        }
    }

    /// `currentMode()`'s rate to the millihertz: 59 940 while the host delivers 59.94 Hz.
    public func currentRefreshMilliHz() -> UInt32 {
        withLiveHandle(or: 0) { hd in
            var mhz: UInt32 = 0
            _ = punktfunk_connection_refresh_mhz(hd, &mhz)
            return mhz
        }
    }

    /// Pull the next access unit; nil on timeout, throws `.closed` once the session ended.
    /// Call from a single pump thread. Each pull also looks for a change of ``capsSeq`` and of the
    /// mode, so a session follows its host within a frame, or within `timeoutMs` while the picture
    /// is still.
    public func nextAU(timeoutMs: UInt32 = 100) throws -> AccessUnit? {
        var frame = PunktfunkFrame()
        return try poll(pumpLock) { h in
            let rc = punktfunk_connection_next_au(h, &frame, timeoutMs)
            noteCaps(h)
            noteMode(h)
            return rc
        } decode: {
            guard let base = frame.data, frame.len > 0 else { return nil }
            let count = Int(frame.len)
            // In lent memory the AU stays where it is and `data` views it: the view holds until
            // the next pull, and a sample made over the slot holds the slot past that. Anything
            // else is copied out, as the pointer is only valid until the next call.
            let inPlace = accessUnitMemory?.locate(UnsafeRawPointer(base)).map {
                AccessUnit.InPlace(token: $0.token, offset: $0.offset, count: count)
            }
            let data = inPlace == nil
                ? Data(bytes: base, count: count)
                : Data(bytesNoCopy: UnsafeMutableRawPointer(mutating: base), count: count, deallocator: .none)
            let pulledNs = realtimeNowNs()
            // Receipt = the core's reassembly-completion stamp; the pull instant is kept
            // separately so the client-queue wait is its own measured term. A zero stamp falls
            // back to the pull instant rather than record a 1970 receipt.
            let receivedNs = frame.received_ns > 0 ? Int64(frame.received_ns) : pulledNs
            return AccessUnit(
                data: data, ptsNs: frame.pts_ns,
                frameIndex: frame.frame_index, flags: frame.flags,
                receivedNs: receivedNs, pulledNs: pulledNs, inPlace: inPlace)
        }
    }

    /// The screens the host built, screen 0 first, and a generation that moves with each change;
    /// `0` before the host said. A screen it could not build is absent.
    public func screenLayout() -> (generation: UInt32, screens: [PunktfunkScreen]) {
        withLiveHandle(or: (0, [])) { h in
            var out = [PunktfunkScreen](repeating: PunktfunkScreen(), count: Int(PUNKTFUNK_SCREENS_MAX))
            var count: UInt = 0
            var generation: UInt32 = 0
            let rc = out.withUnsafeMutableBufferPointer {
                punktfunk_connection_screen_layout(h, $0.baseAddress, UInt($0.count), &count, &generation)
            }
            guard rc == statusOK else { return (0, []) }
            return (generation, Array(out.prefix(Int(count))))
        }
    }

    /// Show these screens from now on, screen 0 first, each at its view in `views` and its area
    /// in `areas` (zero for none): the host adds, drops and resizes the others and answers with
    /// a new `screenLayout()`. A host without screens ignores it.
    public func requestScreens(
        _ screens: [PunktfunkScreen], views: [PunktfunkScreenView] = [],
        areas: [PunktfunkScreenArea] = []
    ) {
        withLiveHandle(or: ()) { h in
            _ = screens.withUnsafeBufferPointer { list in
                views.withUnsafeBufferPointer { views in
                    areas.withUnsafeBufferPointer { areas in
                        punktfunk_connection_request_screens_areas(
                            h, list.baseAddress,
                            views.count == list.count ? views.baseAddress : nil,
                            areas.count == list.count ? areas.baseAddress : nil,
                            UInt(list.count))
                    }
                }
            }
        }
    }

    /// Screen `screen`'s decoder cannot go on: its access units wait for a keyframe, which the
    /// core asks the host for.
    public func requestScreenKeyframe(_ screen: UInt8) {
        withLiveHandle(or: ()) { h in _ = punktfunk_connection_request_screen_keyframe(h, screen) }
    }

    /// Pull screen `screen`'s (1 to 3) next whole access unit; nil on timeout and before the host
    /// opened it, throws `.closed` once the session ended or the host dropped it. One pump thread
    /// per screen. The bytes are copied out: a further screen never lands in lent memory.
    public func nextScreenAU(screen: UInt8, timeoutMs: UInt32 = 100) throws -> AccessUnit? {
        guard (1...screenLocks.count).contains(Int(screen)) else { return nil }
        var frame = PunktfunkFrame()
        return try poll(screenLocks[Int(screen) - 1]) { h in
            punktfunk_connection_next_screen_au(h, screen, &frame, timeoutMs)
        } decode: {
            guard let base = frame.data, frame.len > 0 else { return nil }
            let pulledNs = realtimeNowNs()
            let receivedNs = frame.received_ns > 0 ? Int64(frame.received_ns) : pulledNs
            return AccessUnit(
                data: Data(bytes: base, count: Int(frame.len)), ptsNs: frame.pts_ns,
                frameIndex: frame.frame_index, flags: frame.flags,
                receivedNs: receivedNs, pulledNs: pulledNs)
        }
    }

    /// Pull the next raw Opus packet; nil on timeout, throws `.closed` once the session ended.
    /// Tests only: it drains the queue `withNextAudioPcm` reads, so a session uses one or the
    /// other.
    func nextAudio(timeoutMs: UInt32 = 100) throws -> AudioPacket? {
        var pkt = PunktfunkAudioPacket()
        return try poll(audioLock) { h in
            punktfunk_connection_next_audio(h, &pkt, timeoutMs)
        } decode: {
            guard let base = pkt.data, pkt.len > 0 else { return nil }
            let data = Data(bytes: base, count: Int(pkt.len)) // copy: ptr valid only until next call
            return AudioPacket(data: data, ptsNs: pkt.pts_ns, seq: pkt.seq)
        }
    }

    /// One decoded audio frame from `withNextAudioPcm`: interleaved 32-bit float at
    /// `resolvedAudioRateHz` — 48 kHz on the Opus plane, any rate on the lossless ladder on `0xD3`
    /// — in the canonical wire channel order FL FR FC LFE RL RR SL SR (the first `channels`).
    /// Lent, not owned: valid only inside the call that hands it over.
    public struct AudioPCM {
        /// Interleaved f32 samples (`frameCount * channels` long), wire channel order, in the
        /// core's slot, which the next PCM call overwrites.
        public let samples: UnsafeBufferPointer<Float>
        /// Samples per channel.
        public let frameCount: Int
        /// Channel count (2/6/8) — `resolvedAudioChannels`.
        public let channels: Int
        public let ptsNs: UInt64
        public let seq: UInt32
    }

    /// Pull the next audio frame, **decoded in-core** to interleaved f32 PCM by the Rust core,
    /// stereo and surround alike (Opus through libopus multistream), and lend it to `play` in
    /// the core's slot with the audio plane locked. `false` on timeout, throws `.closed` once
    /// the session ended. From the dedicated audio thread; `play` must not keep `samples`.
    public func withNextAudioPcm(
        timeoutMs: UInt32 = 100, _ play: (AudioPCM) -> Void
    ) throws -> Bool {
        var out = PunktfunkAudioPcm()
        return try poll(audioLock) { h in
            punktfunk_connection_next_audio_pcm(h, &out, timeoutMs)
        } decode: {
            Self.lend(out, to: play)
        } ?? false
    }

    /// Hand one in-core PCM frame to `play` in its slot; nil when it holds no samples.
    private static func lend(_ out: PunktfunkAudioPcm, to play: (AudioPCM) -> Void) -> Bool? {
        let channels = Int(out.channels)
        let total = Int(out.frame_count) * channels
        guard let base = out.samples, total > 0 else { return nil }
        play(AudioPCM(
            samples: UnsafeBufferPointer(start: base, count: total),
            frameCount: Int(out.frame_count), channels: channels, ptsNs: out.pts_ns, seq: out.seq))
        return true
    }

    /// Synthesize one frame of concealment from the in-core decoder's own state — no packet
    /// involved, nothing pulled off the wire. `false` when there is nothing to extrapolate from
    /// (before the first decode, or when libopus declines), which the caller treats exactly like a
    /// timeout: write nothing this tick. Throws `.closed` once the session ended.
    ///
    /// `withNextAudioPcm` heals a gap the SEQUENCE reveals; that needs a later packet to arrive
    /// and reveal it. This is for the wire simply going quiet, where nothing arrives to reveal
    /// anything and the ring drains into an underrun and a de-prime whose re-prime is a longer
    /// artifact than the audio that was missing. `DroughtConceal` owns WHEN to ask — bounded in
    /// time, and only while the ring is genuinely running out.
    ///
    /// Same audio thread and slot as `withNextAudioPcm`, and lent to `play` the same way.
    /// `ptsNs`/`seq` read 0: this frame was never on the wire, so it has no capture instant and
    /// must not reach an `AvSync` observation.
    public func withAudioPlc(_ play: (AudioPCM) -> Void) throws -> Bool {
        var out = PunktfunkAudioPcm()
        return try poll(audioLock) { h in
            punktfunk_connection_audio_plc(h, &out)
        } decode: {
            Self.lend(out, to: play)
        } ?? false
    }

    #if os(macOS)
    /// Pull the next sound a game sent to DualSense `pad`, decoded in-core to 48 kHz f32 in the
    /// pad's own channel order (speaker, speaker, left coil, right coil), and lend it to `play`
    /// with the pad-audio plane locked. `kinds` is `PUNKTFUNK_PAD_AUDIO_CAP_*` bits.
    ///
    /// Returns whether haptics are live. While they are, no motor level may reach the pad: a
    /// rumble report mutes the coils. Throws `.closed` once the session ended. From the one
    /// pad-audio thread; `play` must not keep `samples`.
    func withNextPadPcm(
        pad: UInt8, kinds: UInt8, timeoutMs: UInt32, _ play: (AudioPCM) -> Void
    ) throws -> Bool {
        var out = PunktfunkAudioPcm()
        var hapticsLive = false
        _ = try poll(padAudioLock) { h in
            punktfunk_connection_next_pad_pcm(h, pad, kinds, &out, &hapticsLive, timeoutMs)
        } decode: {
            Self.lend(out, to: play)
        }
        return hapticsLive
    }

    /// Tell the host which sound this client plays on wire pad `pad`: `PUNKTFUNK_PAD_AUDIO_CAP_*`
    /// bits, 0 for none. Any thread, latest wins; core repeats the pad's arrival on a change.
    func setPadAudioCaps(pad: UInt8, caps: UInt8) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_set_pad_audio_caps(h, pad, caps)
        }
    }
    #endif

    /// Pull the next raw rumble envelope `(pad, low, high, ttlMs)`, reorder gate already applied.
    /// `ttlMs` is `UInt32.max` from a host that sends no lease. Tests only: it is the rumble
    /// plane `nextRumbleCommand` reads, so a session uses one or the other.
    func nextRumble2(timeoutMs: UInt32 = 0) throws
        -> (pad: UInt16, low: UInt16, high: UInt16, ttlMs: UInt32)?
    {
        var pad: UInt16 = 0, low: UInt16 = 0, high: UInt16 = 0, ttl: UInt32 = .max
        return try poll(feedbackLock) { h in
            punktfunk_connection_next_rumble2(h, &pad, &low, &high, &ttl, timeoutMs)
        } decode: {
            return (pad, low, high, ttl)
        }
    }

    /// Pull the next EFFECTIVE rumble command from the core's shared rumble policy engine — the
    /// uniform replacement for per-platform rumble policy. The engine owns every decision
    /// (v2 lease expiry, legacy-host staleness at a uniform 1 s, connection-close drain zeros),
    /// so apply commands verbatim: all-zero = stop now, non-zero = run at this level.
    /// `backstopMs` is a safety-net duration for duration-parameterized platform APIs — the
    /// CoreHaptics renderer ignores it (its finite segment ceiling is the equivalent net).
    /// Drain from the (single) feedback thread, alongside `nextHidOutput`.
    ///
    /// A command carries FOUR motor levels: the two handles plus the two Xbox impulse-trigger
    /// motors (`leftTrigger`/`rightTrigger`, same 0...0xFFFF scale), which arrive on the 0xCA
    /// plane's v3 tail. This calls the core's `_cmd2` entry point — `_cmd` is the frozen
    /// two-handle form kept for out-of-tree embedders, and there is no reason for this client to
    /// stay on it: a pad that reports no `GCHapticsLocality.leftTrigger`/`.rightTrigger` simply
    /// has no engine for those levels and they go nowhere, which is the normal case.
    public func nextRumbleCommand(timeoutMs: UInt32 = 0) throws
        -> (
            pad: UInt16, low: UInt16, high: UInt16, leftTrigger: UInt16, rightTrigger: UInt16,
            backstopMs: UInt32
        )?
    {
        var pad: UInt16 = 0, low: UInt16 = 0, high: UInt16 = 0, backstop: UInt32 = 0
        var lt: UInt16 = 0, rt: UInt16 = 0
        return try poll(feedbackLock) { h in
            punktfunk_connection_next_rumble_cmd2(
                h, &pad, &low, &high, &lt, &rt, &backstop, timeoutMs)
        } decode: {
            return (pad, low, high, lt, rt, backstop)
        }
    }

    /// One HID-output feedback event a game wrote to the host's virtual pad — replay it on the
    /// real controller (GCDeviceLight, GCControllerPlayerIndex, GCDualSenseAdaptiveTrigger for
    /// the DualSense kinds; the SC2 capture's GATT writes for `.hidRaw`). Which kinds a pad's
    /// virtual device emits is the host's: see `nextHidOutput`.
    public enum HidOutputEvent: Sendable, Equatable {
        /// Lightbar color.
        case led(pad: UInt8, r: UInt8, g: UInt8, b: UInt8)
        /// Player-indicator LEDs (low 5 bits).
        case playerLEDs(pad: UInt8, bits: UInt8)
        /// Adaptive-trigger effect: `which` 0 = L2, 1 = R2; `effect` is the raw DualSense
        /// trigger parameter block (mode byte + params, ≤ 11 bytes) — parse with
        /// `DualSenseTriggerEffect`.
        case triggerEffect(pad: UInt8, which: UInt8, effect: [UInt8])
        /// A raw report the host's hidraw consumer (Steam) wrote to an as-is passthrough pad,
        /// to replay verbatim on the physical device: `kind` is `PUNKTFUNK_HID_RAW_OUTPUT` (0,
        /// an OUTPUT report — Triton rumble/haptics) or `PUNKTFUNK_HID_RAW_FEATURE` (1, a
        /// SET_REPORT — lizard mode, IMU enable); `data` the full report, id byte first, ≤ 64
        /// bytes (feature frames arrive whole/zero-padded by design). It also carries a game's
        /// rumble report to a virtual Switch Pro: `kind` 0, `data` 10 bytes, id `0x10`, then
        /// the packet number and 4 bytes per side.
        case hidRaw(pad: UInt8, kind: UInt8, data: [UInt8])
        /// DualSense mic-mute LED: `mode` 0 off, 1 on, 2 pulse.
        case micLED(pad: UInt8, mode: UInt8)
        #if os(macOS)
        /// Where a DualSense plays its sound and how loud: `raw` is bytes 5 to 10 of its USB
        /// output report, `flags` says which of them the game set.
        case audioControl(pad: UInt8, flags: UInt8, raw: [UInt8])
        #endif
    }

    /// Pull the next HID-output feedback event (lightbar / player LEDs / adaptive triggers —
    /// or a raw `.hidRaw` report on an SC2 passthrough pad); nil on timeout, throws `.closed`
    /// once the session ended. Drain from the (single) feedback thread, alongside
    /// `nextRumbleCommand`. Only a pad whose virtual device takes output writes (a PlayStation,
    /// Nintendo or Steam pad, as the host builds it) sends any: poll with a short timeout.
    public func nextHidOutput(timeoutMs: UInt32 = 0) throws -> HidOutputEvent? {
        var out = PunktfunkHidOutput()
        return try poll(feedbackLock) { h in
            punktfunk_connection_next_hidout(h, &out, timeoutMs)
        } decode: {
            switch Int32(out.kind) {
            case PUNKTFUNK_HIDOUT_LED:
                return .led(pad: out.pad, r: out.r, g: out.g, b: out.b)
            case PUNKTFUNK_HIDOUT_PLAYER_LEDS:
                return .playerLEDs(pad: out.pad, bits: out.player_bits)
            case PUNKTFUNK_HIDOUT_TRIGGER:
                // The fixed C array imports as a tuple — copy out the valid prefix.
                let len = Int(min(out.effect_len, UInt8(PUNKTFUNK_HID_EFFECT_MAX)))
                let effect = withUnsafeBytes(of: out.effect) { Array($0.prefix(len)) }
                return .triggerEffect(pad: out.pad, which: out.which, effect: effect)
            case PUNKTFUNK_HIDOUT_HID_RAW:
                // Same tuple-copy idiom for the raw report body.
                let len = Int(min(out.raw_len, UInt8(PUNKTFUNK_HID_REPORT_MAX)))
                let data = withUnsafeBytes(of: out.raw) { Array($0.prefix(len)) }
                return .hidRaw(pad: out.pad, kind: out.hid_kind, data: data)
            case PUNKTFUNK_HIDOUT_MIC_LED:
                return .micLED(pad: out.pad, mode: out.which)
            #if os(macOS)
            case PUNKTFUNK_HIDOUT_AUDIO_CTL:
                let raw = withUnsafeBytes(of: out.effect) { Array($0.prefix(6)) }
                return .audioControl(pad: out.pad, flags: out.which, raw: raw)
            #endif
            default:
                return nil // unknown kind from a newer host — skip (forward-compatible)
            }
        }
    }

    /// Video-capability bit: the client can decode a 10-bit (Main10) HEVC stream.
    public static let videoCap10Bit: UInt8 = UInt8(PUNKTFUNK_VIDEO_CAP_10BIT)
    /// Video-capability bit: the client can present BT.2020 PQ HDR10 (implies 10-bit).
    public static let videoCapHDR: UInt8 = UInt8(PUNKTFUNK_VIDEO_CAP_HDR)
    /// Video-capability bit: the client can decode a full-chroma 4:4:4 HEVC stream (Range
    /// Extensions). Advertise only when the device can *hardware*-decode it (`Stage444Probe`);
    /// the host then emits 4:4:4 only if it too opted in. `chromaFormat` reflects the real value.
    public static let videoCap444: UInt8 = UInt8(PUNKTFUNK_VIDEO_CAP_444)
    /// Video-capability bit: the decoder takes H.264/HEVC pictures cut into several slices.
    public static let videoCapMultiSlice: UInt8 = UInt8(PUNKTFUNK_VIDEO_CAP_MULTI_SLICE)

    /// The capability byte for one session.
    ///
    /// Depth and HDR are separate asks: 10-bit without the HDR bit is an SDR Main10 desktop,
    /// which is what `ten_bit_sdr` buys. The HDR bit always carries the depth with it, so a
    /// caller cannot advertise HDR the decoder would be handed at 8-bit. Multi-slice is always
    /// set: one sample buffer carries every slice of a picture, and VideoToolbox decodes it.
    /// The host splits a frame across NVENC engines only toward this bit.
    public static func videoCaps(tenBit: Bool, hdr: Bool, chroma444: Bool) -> UInt8 {
        var caps: UInt8 = videoCapMultiSlice | (tenBit ? videoCap10Bit : 0)
        if hdr { caps |= videoCap10Bit | videoCapHDR }
        if chroma444 { caps |= videoCap444 }
        return caps
    }

    /// Codec bits for `videoCodecs` / `preferredCodec` and the value `resolvedCodec` returns.
    public static let codecH264: UInt8 = UInt8(PUNKTFUNK_CODEC_H264)
    public static let codecHEVC: UInt8 = UInt8(PUNKTFUNK_CODEC_HEVC)
    public static let codecAV1: UInt8 = UInt8(PUNKTFUNK_CODEC_AV1)
    /// PyroWave (opt-in wired-LAN wavelet codec): never auto-selected. The host resolves it only
    /// for a client that advertises the bit, when that client names it `preferredCodec` or names
    /// none and the host's encoder is pinned to it. Decoded by the Metal wavelet decoder.
    public static let codecPyroWave: UInt8 = UInt8(PUNKTFUNK_CODEC_PYROWAVE)

    /// `clientCaps` bit: ask the host to leave ITS OWN audio devices alone for this session —
    /// it taps whatever its default playback device already is instead of parking the desktop
    /// mix on a silent endpoint, so the host PC's speakers keep playing and this device hears
    /// the same audio. REQUEST-only, no host-cap echo: an older host ignores it and goes quiet
    /// exactly as it always did, so it is safe to set unconditionally from the user's setting.
    public static let clientCapKeepHostAudio: UInt8 = UInt8(PUNKTFUNK_CLIENT_CAP_KEEP_HOST_AUDIO)
    /// `clientCaps` bit: this client can play a game's DualSense haptics and speaker sound on the
    /// pad itself. Which pads do is declared per pad (`setPadAudioCaps`); a host with none
    /// declared sends no such sound and plain rumble.
    static let clientCapPadAudio = UInt8(PUNKTFUNK_CLIENT_CAP_PAD_AUDIO)
    /// `clientCaps` bit: this client draws the host cursor locally.
    public static let clientCapCursor = UInt8(PUNKTFUNK_CLIENT_CAP_CURSOR)
    /// A 4:4:4 ask that only PyroWave can decode.
    public static let clientCapPyroWaveOnly444 = UInt8(PUNKTFUNK_CLIENT_CAP_PYROWAVE_ONLY_444)

    /// The `codec` SETTING (a `DefaultsKey.codec` / preset-overlay string) as a soft-preference
    /// byte; `0` = Automatic, i.e. the host decides. Lives here beside the bits so the settings
    /// string is mapped to the wire in exactly one place — a session and a speed test that
    /// disagreed on what "pyrowave" means would be a silent mismatch.
    public static func codecByte(_ setting: String) -> UInt8 {
        switch setting {
        case "h264": return codecH264
        case "hevc": return codecHEVC
        case "av1": return codecAV1
        case "pyrowave": return codecPyroWave
        default: return 0
        }
    }

    /// `AccessUnit.flags` bit: the AU is shard-aligned self-delimiting chunks (PyroWave
    /// datagram-aligned mode, design/pyrowave-codec-plan.md §4.4) — walk it window-by-window at
    /// `shardPayload`.
    public static let userFlagChunkAligned = UInt32(PUNKTFUNK_USER_FLAG_CHUNK_ALIGNED)
    /// `AccessUnit.flags` bit: the AU is an IDR.
    public static let flagSOF = UInt32(PUNKTFUNK_FLAG_SOF)
    /// `AccessUnit.flags` bit: an intra-refresh wave boundary.
    public static let userFlagRecoveryPoint = UInt32(PUNKTFUNK_USER_FLAG_RECOVERY_POINT)
    /// `AccessUnit.flags` bit: a clean RFI recovery anchor P.
    public static let userFlagRecoveryAnchor = UInt32(PUNKTFUNK_USER_FLAG_RECOVERY_ANCHOR)
    /// `AccessUnit.flags` bit: an idle-keepalive re-encode of the previous picture. Its pts is
    /// the host's submit instant, not a capture — off-cadence.
    public static let userFlagRepeat = UInt32(PUNKTFUNK_USER_FLAG_REPEAT)

    /// Static HDR mastering metadata (SMPTE ST.2086 + content light level) the host sent for an HDR
    /// session. Mirrors the wire/ABI `PunktfunkHdrMeta`; primaries are in ST.2086 **G, B, R** order,
    /// 1/50000 units; mastering luminance in 0.0001 cd/m²; MaxCLL/MaxFALL in nits.
    public struct HdrMeta: Sendable, Equatable {
        public let primariesX: [UInt16] // [green, blue, red]
        public let primariesY: [UInt16]
        public let whitePointX: UInt16
        public let whitePointY: UInt16
        public let maxMasteringLuminance: UInt32 // 0.0001 cd/m²
        public let minMasteringLuminance: UInt32 // 0.0001 cd/m²
        public let maxCLL: UInt16
        public let maxFALL: UInt16

        /// The 24-byte `mastering_display_colour_volume` payload (big-endian, ST.2086 G,B,R) — pass
        /// directly to `kCVImageBufferMasteringDisplayColorVolumeKey` or `CAEDRMetadata`'s displayInfo.
        public func masteringDisplayColorVolume() -> Data {
            var d = Data()
            func be16(_ v: UInt16) { d.append(UInt8(v >> 8)); d.append(UInt8(v & 0xFF)) }
            func be32(_ v: UInt32) {
                d.append(UInt8((v >> 24) & 0xFF)); d.append(UInt8((v >> 16) & 0xFF))
                d.append(UInt8((v >> 8) & 0xFF)); d.append(UInt8(v & 0xFF))
            }
            for i in 0..<3 { be16(primariesX[i]); be16(primariesY[i]) } // G, B, R
            be16(whitePointX); be16(whitePointY)
            be32(maxMasteringLuminance); be32(minMasteringLuminance)
            return d
        }

        /// The 4-byte `content_light_level_info` payload (big-endian: MaxCLL, MaxFALL) — for
        /// `kCVImageBufferContentLightLevelInfoKey` or `CAEDRMetadata`'s contentInfo.
        public func contentLightLevelInfo() -> Data {
            var d = Data()
            func be16(_ v: UInt16) { d.append(UInt8(v >> 8)); d.append(UInt8(v & 0xFF)) }
            be16(maxCLL); be16(maxFALL)
            return d
        }
    }

    /// Pull the next static HDR metadata update; nil on timeout, throws `.closed` once the session
    /// ended. The video pump drains it with timeout 0 every frame, on its own lock.
    /// Only an HDR stream sends it, and a game can enter HDR mid-session.
    public func nextHdrMeta(timeoutMs: UInt32 = 0) throws -> HdrMeta? {
        var out = PunktfunkHdrMeta()
        return try poll(hdrLock) { h in
            punktfunk_connection_next_hdr_meta(h, &out, timeoutMs)
        } decode: {
            // The fixed C `uint16_t[3]` arrays import as tuples — copy them out.
            let px = withUnsafeBytes(of: out.display_primaries_x) {
                Array($0.bindMemory(to: UInt16.self))
            }
            let py = withUnsafeBytes(of: out.display_primaries_y) {
                Array($0.bindMemory(to: UInt16.self))
            }
            return HdrMeta(
                primariesX: px, primariesY: py,
                whitePointX: out.white_point_x, whitePointY: out.white_point_y,
                maxMasteringLuminance: out.max_display_mastering_luminance,
                minMasteringLuminance: out.min_display_mastering_luminance,
                maxCLL: out.max_cll, maxFALL: out.max_fall)
        }
    }

    /// One per-AU host-timing report (0xCF): the host's capture→fully-sent duration for the
    /// access unit whose `AccessUnit.ptsNs` equals `ptsNs` exactly. The core's HUD derives
    /// `network = (receivedNs + clockOffsetNs − ptsNs) − hostUs` when this is pulled — the
    /// host/network split of the HUD's `host+network` stage (design/stats-unification.md Phase 2).
    public struct HostTiming: Sendable, Equatable {
        /// The AU's capture stamp (host capture clock — matches the AU's `ptsNs`).
        public let ptsNs: UInt64
        /// Host capture→sent duration, µs.
        public let hostUs: UInt32
    }

    /// Pull the next per-AU host timing; nil on timeout, throws `.closed` once the session
    /// ended. Best-effort plane: an older host never emits any — keep showing the combined
    /// `host+network` stage then. Drain non-blockingly (`timeoutMs: 0`) from ONE stats
    /// consumer (its own core plane, safe alongside the other pullers).
    public func nextHostTiming(timeoutMs: UInt32 = 0) throws -> HostTiming? {
        var out = PunktfunkHostTiming()
        return try poll(statsLock) { h in
            punktfunk_connection_next_host_timing(h, &out, timeoutMs)
        } decode: {
            return HostTiming(ptsNs: out.pts_ns, hostUs: out.host_us)
        }
    }

    /// The pose the host rendered frame `frameIndex` (`AccessUnit.frameIndex`) at; nil outside VR,
    /// for a frame whose trailer did not check out, and for a frame long since decoded. The
    /// presenter's call, once per decoded frame. It takes only `renderPoseLock`, which nothing
    /// else holds but close(), and the core's own short mutex: it never waits on a send or a pull.
    public func renderPose(frameIndex: UInt32) -> VrRenderPose? {
        renderPoseLock.lock()
        defer { renderPoseLock.unlock() }
        // `handle` changes only in init and in close(), which holds this lock to clear it.
        guard let h = handle else { return nil }
        var out = PunktfunkVrRenderPose()
        guard punktfunk_connection_vr_render_pose(h, frameIndex, &out) == statusOK else {
            return nil
        }
        return VrRenderPose(out)
    }

    /// Send one VR state; the core numbers it. False outside VR, after close, for a state that says
    /// nothing, and for a value that is not finite in a present body. Thread-safe.
    @discardableResult
    public func sendVrState(_ state: PunktfunkVrState) -> Bool {
        var c = state
        return withLiveHandle(or: false) { h in
            punktfunk_connection_send_vr_state(h, &c) == statusOK
        }
    }

    /// Wait for the next change of what one hand's controller shall play; nil on timeout, and
    /// always outside VR. Throws `.closed` once the session ended. One puller.
    public func nextVrOutput(timeoutMs: UInt32 = 0) throws -> PunktfunkVrOutput? {
        var out = PunktfunkVrOutput()
        return try poll(vrOutputLock) { h in
            punktfunk_connection_next_vr_output(h, &out, timeoutMs)
        } decode: {
            out
        }
    }

    /// Send one input event (delivered to the host as a QUIC datagram). Thread-safe;
    /// silently dropped after close. The core drops an event whose class the live grants
    /// refuse, so no caller re-checks after a mid-session grant edit.
    public func send(_ event: PunktfunkInputEvent) {
        var ev = event
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_send_input(h, &ev)
        }
    }

    /// Send one stylus sample batch (≤ `PUNKTFUNK_PEN_BATCH_MAX`, oldest first) on the pen
    /// plane. Gate on ``hostSupportsPen`` — the core refuses toward a host without the cap.
    /// Thread-safe; silently dropped after close (input is lossy by design).
    public func sendPen(_ samples: [PunktfunkPenSample]) {
        guard !samples.isEmpty else { return }
        // The pen plane is pointing input — same courtesy grant gate as `send(_:)`.
        withLiveHandle(or: ()) { h in
            guard granted(Self.grantPointer, handle: h) else { return }
            samples.withUnsafeBufferPointer { buf in
                _ = punktfunk_connection_send_pen(h, buf.baseAddress, UInt32(buf.count))
            }
        }
    }

    /// Every touch on a touch surface now, as the host touchpad's contacts (`x`/`y` fractions of
    /// the surface, origin top-left). `retractTaps`: this source makes its own clicks from taps.
    /// `timeUs`: the touches' capture time, on one monotonic epoch across calls. True: core
    /// forwarded the update, so these touches make no pointer or scroll here too. False: the
    /// gesture is the caller's until an update with no touches. Nil: core refused the call
    /// (no touchpad now, no pointer grant, a closed session), and the caller takes today's path.
    public func touchpadSurface(
        _ touches: [PunktfunkSurfaceTouch], maxContacts: UInt8, keep: Bool, retractTaps: Bool,
        widthDmm: UInt16, heightDmm: UInt16, timeUs: UInt64
    ) -> Bool? {
        withLiveHandle(or: nil) { h in
            guard granted(Self.grantPointer, handle: h) else { return nil }
            var forwarded = false
            let rc = touches.withUnsafeBufferPointer { buf in
                punktfunk_connection_touchpad_surface(
                    h, buf.baseAddress, UInt8(clamping: buf.count), maxContacts, false, keep,
                    retractTaps, widthDmm, heightDmm, timeUs, &forwarded)
            }
            return rc == statusOK ? forwarded : nil
        }
    }

    /// A trackpad's pinch and rotation as two fingers on the host's touchpad: `phase` one of
    /// `PUNKTFUNK_PINCH_*`, `scale` and `rotation` (radians, clockwise) cumulative since its begin.
    /// False when core refused it, as ``touchpadSurface`` answers nil.
    @discardableResult
    public func sendTouchpadPinch(phase: UInt8, scale: Float, rotation: Float) -> Bool {
        withLiveHandle(or: false) { h in
            guard granted(Self.grantPointer, handle: h) else { return false }
            return punktfunk_connection_send_touchpad_pinch(h, phase, scale, rotation) == statusOK
        }
    }

    /// Signal a **deliberate** user-initiated quit before ``close()``: the connection closes with
    /// `QUIT_CLOSE_CODE` (81) so the host tears the session down immediately instead of holding the
    /// keep-alive linger for a reconnect. Call only from an explicit "Disconnect" action — NOT from a
    /// network drop / host-ended / app-background (those keep the linger). Idempotent, safe pre-close.
    public func disconnectQuit() {
        withLiveHandle(or: ()) { h in
            punktfunk_connection_disconnect_quit(h)
        }
    }

    /// Close the connection and free the handle. Safe from any thread, idempotent; waits
    /// for in-flight pulls (≤ their timeouts) before tearing down.
    public func close() {
        pathMonitor.cancel()
        abiLock.lock()
        closeRequested = true
        abiLock.unlock()
        loseAnswers()
        pumpLock.lock() // pullers exit at their next poll boundary, releasing these
        audioLock.lock()
        feedbackLock.lock()
        hdrLock.lock()
        statsLock.lock()
        clipboardLock.lock()
        fileLock.lock()
        listLock.lock()
        cursorLock.lock()
        checkLock.lock()
        screenLocks.forEach { $0.lock() }
        vrOutputLock.lock()
        #if os(macOS)
        padAudioLock.lock()
        #endif
        renderPoseLock.lock()
        abiLock.lock()
        let h = handle
        handle = nil
        abiLock.unlock()
        renderPoseLock.unlock()
        #if os(macOS)
        padAudioLock.unlock()
        #endif
        vrOutputLock.unlock()
        screenLocks.reversed().forEach { $0.unlock() }
        checkLock.unlock()
        cursorLock.unlock()
        listLock.unlock()
        fileLock.unlock()
        clipboardLock.unlock()
        statsLock.unlock()
        hdrLock.unlock()
        feedbackLock.unlock()
        audioLock.unlock()
        pumpLock.unlock()
        if let h {
            punktfunk_connection_close(h) // joins the connection's internal Rust threads
        }
        // Joined: no core thread can call a lender any more.
        pumpLock.lock()
        accessUnitMemory = nil
        accessUnitLenders.removeAll()
        pumpLock.unlock()
    }

    /// Assemble access units in `memory` from the next frame on (nil: the heap). The core
    /// writes into its slots on its own threads, and `nextAU` then names the slot instead of
    /// copying. From the pump thread, between pulls. A lender the core can no longer call is
    /// dropped here (`AccessUnitLenders.sweep`).
    public func setAccessUnitMemory(_ memory: AccessUnitMemory?) {
        pumpLock.lock()
        defer { pumpLock.unlock() }
        installAccessUnitMemory(memory)
    }

    /// `setAccessUnitMemory(nil)`, unless a later call replaced `memory`: a pump that exits after
    /// its successor started must not take the successor's lender away.
    public func releaseAccessUnitMemory(_ memory: AccessUnitMemory) {
        pumpLock.lock()
        defer { pumpLock.unlock() }
        if accessUnitMemory === memory { installAccessUnitMemory(nil) }
    }

    /// Under `pumpLock`.
    private func installAccessUnitMemory(_ memory: AccessUnitMemory?) {
        let installed = withLiveHandle(or: false) { h -> Bool in
            guard let memory else { return punktfunk_connection_set_au_memory(h, nil) == statusOK }
            return accessUnitLenders.lend(memory) {
                punktfunk_connection_set_au_memory(h, &$0) == statusOK
            }
        }
        accessUnitMemory = installed ? memory : nil
        if installed { accessUnitLenders.sweep() }
    }

    /// Send one Opus mic frame (48 kHz) to the host, where it feeds a virtual
    /// microphone source the host's apps can record. Non-blocking enqueue, safe
    /// alongside the pull threads (same discipline as `send`). `seq`/`ptsNs` are the
    /// caller's own counters (host uses them only for diagnostics); empty `opus` is a
    /// DTX silence frame.
    public func sendMic(_ opus: Data, seq: UInt32, ptsNs: UInt64) {
        // Mic injection needs its grant — same courtesy gate as `send(_:)` (the host drops
        // the plane regardless; the UI additionally hides the mic controls via `canUseMic`).
        withLiveHandle(or: ()) { h in
            guard granted(Self.grantMic, handle: h) else { return }
            opus.withUnsafeBytes { p in
                _ = punktfunk_connection_send_mic(
                    h, p.bindMemory(to: UInt8.self).baseAddress, UInt(opus.count), seq, ptsNs)
            }
        }
    }

    /// Send one DualSense touchpad contact to the host's virtual pad (rich-input plane).
    /// `x`/`y` are normalized 0...65535 across the touchpad, origin top-left, +y down.
    /// Non-blocking enqueue (same discipline as `send`); pointless on non-DualSense
    /// sessions — the host ignores it there.
    public func sendTouchpad(pad: UInt8 = 0, finger: UInt8, active: Bool, x: UInt16, y: UInt16) {
        // Rich pad input rides the GAMEPAD grant (it IS controller input) — same gate as `send`.
        withLiveHandle(or: ()) { h in
            guard granted(Self.grantGamepad, handle: h) else { return }
            var rich = PunktfunkRichInput()
            rich.kind = UInt8(PUNKTFUNK_RICH_TOUCHPAD)
            rich.pad = pad
            rich.finger = finger
            rich.active = active ? 1 : 0
            rich.x = x
            rich.y = y
            _ = punktfunk_connection_send_rich_input(h, &rich)
        }
    }

    /// Send one DualSense motion sample to the host's virtual pad (rich-input plane). The
    /// values are raw DualSense sensor units, written verbatim into the virtual pad's input
    /// report — convert with `GamepadWire.gyroLSBPerRadS` and `GamepadWire.accelLSBPerG`.
    public func sendMotion(
        pad: UInt8 = 0,
        gyro: (Int16, Int16, Int16), accel: (Int16, Int16, Int16)
    ) {
        // Motion is controller input too — same GAMEPAD gate as `sendTouchpad`.
        withLiveHandle(or: ()) { h in
            guard granted(Self.grantGamepad, handle: h) else { return }
            var rich = PunktfunkRichInput()
            rich.kind = UInt8(PUNKTFUNK_RICH_MOTION)
            rich.pad = pad
            rich.gyro = gyro
            rich.accel = accel
            _ = punktfunk_connection_send_rich_input(h, &rich)
        }
    }

    /// Send one raw HID input report from a client-captured controller — the as-is Steam
    /// Controller 2 passthrough's up direction (`[0xCC][0x04]` on the wire;
    /// `punktfunk_connection_send_hid_report`). `data` is the report id-first, exactly as the
    /// device produced it; the core clamps to `PUNKTFUNK_HID_REPORT_MAX` and copies before
    /// returning, so the pointer may target a caller-owned REUSABLE buffer — this runs at the
    /// controller's own report rate (~66 Hz over BLE) and must not allocate per call. Best-effort
    /// non-blocking enqueue (state reports are idempotent snapshots). For a pad declared as another
    /// kind, core sends the report's trackpads and motion typed instead. Thread-safe; silently
    /// dropped after close, and gated on the GAMEPAD grant like every other controller send.
    public func sendHidReport(pad: UInt8, _ data: UnsafeRawBufferPointer) {
        guard let base = data.baseAddress, !data.isEmpty else { return }
        // Raw pad input rides the GAMEPAD grant (it IS controller input) — same gate as `send`.
        withLiveHandle(or: ()) { h in
            guard granted(Self.grantGamepad, handle: h) else { return }
            _ = punktfunk_connection_send_hid_report(
                h, pad, base.assumingMemoryBound(to: UInt8.self), UInt(data.count))
        }
    }

    /// A Steam Controller 2's identity for the host's virtual pad: its USB serial and its replies
    /// to the feature queries `sc2IdentityRequests` lists, both id-first.
    public struct PadIdentity: Equatable, Sendable {
        public var serial: String
        public var replies: [Reply]
        /// A Puck pad's slot, 0–3 (its USB interface less 2); 0 on a cable or Bluetooth.
        public var slot: UInt8 = 0

        public struct Reply: Equatable, Sendable {
            public var request: [UInt8]
            public var reply: [UInt8]
        }

        /// `[len][request][len][reply]…`, each part cut at 64 bytes — core's
        /// `pack_identity_replies`.
        var packedReplies: [UInt8] {
            var out: [UInt8] = []
            for r in replies {
                for part in [r.request, r.reply] {
                    let cut = part.prefix(64)
                    out.append(UInt8(cut.count))
                    out.append(contentsOf: cut)
                }
            }
            return out
        }
    }

    /// The feature queries to read off a pad for `sendPadIdentity`, from core
    /// (`punktfunk_sc2_identity_request`). `puck` adds a Puck slot's.
    public static func sc2IdentityRequests(puck: Bool) -> [[UInt8]] {
        var out: [[UInt8]] = []
        var buf = [UInt8](repeating: 0, count: 64)
        while true {
            let n = buf.withUnsafeMutableBufferPointer { p in
                punktfunk_sc2_identity_request(puck, UInt32(out.count), p.baseAddress, UInt(p.count))
            }
            guard n > 0 else { return out }
            out.append(Array(buf[..<Int(n)]))
        }
    }

    /// A fresh state for one 2015 Steam Controller's Bluetooth input (`sc1BleInput`).
    static func sc1BleState() -> [UInt8] {
        [UInt8](repeating: 0, count: Int(PUNKTFUNK_SC1_BLE_STATE_LEN))
    }

    /// One segment of a 2015 Steam Controller's Bluetooth input, `[0x03, header, 18 bytes]`: the
    /// 64-byte wired frame when it completed a state message (core's `classic_ble_input`).
    static func sc1BleInput(state: inout [UInt8], segment: [UInt8]) -> [UInt8]? {
        guard state.count == Int(PUNKTFUNK_SC1_BLE_STATE_LEN) else { return nil }
        var out = [UInt8](repeating: 0, count: 64)
        let done = state.withUnsafeMutableBufferPointer { st in
            segment.withUnsafeBufferPointer { seg in
                out.withUnsafeMutableBufferPointer { o in
                    punktfunk_sc1_ble_input(st.baseAddress, seg.baseAddress, UInt(seg.count), o.baseAddress)
                }
            }
        }
        return done ? out : nil
    }

    /// A wired feature frame for a 2015 Steam Controller, report id 0 first, as its 20-byte
    /// Bluetooth segments.
    static func sc1BleSegments(frame: [UInt8]) -> [[UInt8]] {
        var out = [UInt8](repeating: 0, count: 80)
        let n = frame.withUnsafeBufferPointer { f in
            out.withUnsafeMutableBufferPointer { o in
                punktfunk_sc1_ble_segments(f.baseAddress, UInt(f.count), o.baseAddress, UInt(o.count))
            }
        }
        return stride(from: 0, to: Int(n), by: 20).map { Array(out[$0 ..< $0 + 20]) }
    }

    /// The segments read back for one 2015 Steam Controller feature query, in order: the reply,
    /// report id 0 first, once the last is in.
    static func sc1BleReply(segments: [UInt8]) -> [UInt8]? {
        var out = [UInt8](repeating: 0, count: 73)
        let n = segments.withUnsafeBufferPointer { s in
            out.withUnsafeMutableBufferPointer { o in
                punktfunk_sc1_ble_reply(s.baseAddress, UInt(s.count), o.baseAddress, UInt(o.count))
            }
        }
        return n > 0 ? Array(out[..<Int(n)]) : nil
    }

    /// `sc2IdentityRequests` for a 2015 Steam Controller, report id 0 first.
    public static func sc1IdentityRequests() -> [[UInt8]] {
        var out: [[UInt8]] = []
        var buf = [UInt8](repeating: 0, count: 64)
        while true {
            let n = buf.withUnsafeMutableBufferPointer { p in
                punktfunk_sc1_identity_request(UInt32(out.count), p.baseAddress, UInt(p.count))
            }
            guard n > 0 else { return out }
            out.append(Array(buf[..<Int(n)]))
        }
    }

    /// Tell the host who the Steam Controller 2 on `pad` is, before its arrival
    /// (`punktfunk_connection_send_pad_identity`): its virtual pad then answers Steam as this one.
    public func sendPadIdentity(pad: UInt8, _ identity: PadIdentity) {
        let packed = identity.packedReplies
        withLiveHandle(or: ()) { h in
            guard granted(Self.grantGamepad, handle: h) else { return }
            _ = packed.withUnsafeBufferPointer { buf in
                punktfunk_connection_send_pad_identity(
                    h, pad, identity.slot, identity.serial, buf.baseAddress, UInt(buf.count))
            }
        }
    }

    /// Keep all of the player's input off the host while a cover hides the stream
    /// (`punktfunk_connection_set_input_masked`). Controllers stay connected, at rest.
    public func setInputMasked(_ masked: Bool) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_set_input_masked(h, masked)
        }
    }

    /// What core holds back of a Steam Controller 2's raw reports on `pad`
    /// (`punktfunk_connection_set_sc2_gate`): everything while the client's overlay owns the pad,
    /// Steam and QAM when they stay local, and the ring's own Select+A. Latest wins.
    public func setSc2Gate(pad: UInt8, masked: Bool, systemLocal: Bool, chords: Bool) {
        let gate = (masked ? UInt32(PUNKTFUNK_SC2_GATE_MASKED) : 0)
            | (systemLocal ? UInt32(PUNKTFUNK_SC2_GATE_SYSTEM_LOCAL) : 0)
            | (chords ? UInt32(PUNKTFUNK_SC2_GATE_CHORDS) : 0)
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_set_sc2_gate(h, pad, gate)
        }
    }

    // MARK: - Shared clipboard (design/clipboard-and-file-transfer.md §5)

    /// One advertised clipboard format in a lazy offer — the format list crosses the wire,
    /// the bytes only on a fetch.
    public struct ClipKind: Sendable, Equatable {
        public let mime: String
        /// Best-effort size in bytes; `0` = unknown.
        public let sizeHint: UInt64
        public init(mime: String, sizeHint: UInt64 = 0) {
            self.mime = mime
            self.sizeHint = sizeHint
        }
    }

    /// A shared-clipboard event from `nextClipboard`. The drain thread turns these into
    /// NSPasteboard operations (`ClipboardSync`).
    public enum ClipEvent: Sendable, Equatable {
        /// The host copied: its lazy format list (empty = the host clipboard was cleared).
        /// Fetch a format with `clipFetch(seq:mime:)` when a local app pastes.
        case remoteOffer(seq: UInt32, kinds: [ClipKind])
        /// Host ack / policy / backend update for `clipControl` (`CLIP_REASON_*`).
        case state(enabled: Bool, policy: UInt8, reason: UInt8)
        /// The host is pasting OUR offered data — answer with `clipServe(reqId:...)`.
        case fetchRequest(reqId: UInt32, seq: UInt32, fileIndex: UInt32, mime: String)
        /// Bytes for a fetch we started (`last` = final chunk).
        case data(xferId: UInt32, chunk: Data, last: Bool)
        /// A transfer was cancelled (either side).
        case cancelled(id: UInt32)
        /// A transfer failed (`status` = a PunktfunkStatus code).
        case error(id: UInt32, status: Int32)
    }

    /// Enable/disable the shared clipboard for this session. Opt-in: nothing is announced or
    /// served until enabled. The host answers with a `.state` event carrying the resolved
    /// outcome (its operator policy is authoritative). Best-effort — a dropped call on a
    /// closing session is fine. Copied files cross only with `files`.
    public func clipControl(enabled: Bool, files: Bool = false) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_clipboard_control(
                h, enabled, files ? UInt8(PUNKTFUNK_CLIP_FLAG_FILES) : 0)
        }
    }

    /// Name the files and folders behind the offer `seq`, before `clipOffer` announces it with
    /// the kind `ClipboardFormats.files`. The core reads them when the host pastes, so each must
    /// stay readable while the copy is on the clipboard. False when the core takes none, as for
    /// more than 10 000 of them.
    public func clipFiles(seq: UInt32, paths: [String]) -> Bool {
        withLiveHandle(or: false) { h in
            Self.withCPaths(paths) {
                punktfunk_connection_clipboard_files(h, seq, $0, UInt(paths.count)) == statusOK
            }
        }
    }

    /// `paths` as the C array of NUL-terminated strings a call borrows while `body` runs.
    private static func withCPaths<T>(
        _ paths: [String], _ body: (UnsafePointer<UnsafePointer<CChar>?>?) -> T
    ) -> T {
        let cStrings = paths.map { strdup($0) }
        defer { cStrings.forEach { free($0) } }
        return cStrings.map { UnsafePointer<CChar>($0) }.withUnsafeBufferPointer { body($0.baseAddress) }
    }

    /// Announce that the local pasteboard changed — the lazy format-list offer (`seq` monotonic,
    /// newest wins; empty `kinds` clears the host side). The bytes cross only if the host fetches.
    public func clipOffer(seq: UInt32, kinds: [ClipKind]) {
        withLiveHandle(or: ()) { h in
            guard !kinds.isEmpty else {
                _ = punktfunk_connection_clipboard_offer(h, seq, nil, 0)
                return
            }
            // The C array borrows NUL-terminated strings for the duration of the call only.
            let cStrings = kinds.map { strdup($0.mime) }
            defer { cStrings.forEach { free($0) } }
            let arr = zip(cStrings, kinds).map {
                PunktfunkClipKind(mime: $0.map { UnsafePointer($0) }, size_hint: $1.sizeHint)
            }
            _ = arr.withUnsafeBufferPointer {
                punktfunk_connection_clipboard_offer(h, seq, $0.baseAddress, UInt(arr.count))
            }
        }
    }

    /// Start pulling one format of the host's offer `seq` (a local app is pasting). Returns the
    /// transfer id echoed on the resulting `.data`/`.error`/`.cancelled` events, or nil when the
    /// session is closing.
    public func clipFetch(seq: UInt32, mime: String, fileIndex: UInt32 = UInt32.max) -> UInt32? {
        return withLiveHandle(or: nil) { h in
            var xfer: UInt32 = 0
            let rc = mime.withCString {
                punktfunk_connection_clipboard_fetch(h, seq, $0, fileIndex, &xfer)
            }
            return rc == statusOK ? xfer : nil
        }
    }

    /// Provide bytes answering a `.fetchRequest` (the host is pasting our offered data). Call
    /// repeatedly to stream; `last = true` completes the transfer. An empty final chunk is fine.
    public func clipServe(reqId: UInt32, data: Data, last: Bool) {
        withLiveHandle(or: ()) { h in
            if data.isEmpty {
                _ = punktfunk_connection_clipboard_serve(h, reqId, nil, 0, last)
            } else {
                data.withUnsafeBytes { p in
                    _ = punktfunk_connection_clipboard_serve(
                        h, reqId, p.bindMemory(to: UInt8.self).baseAddress, UInt(data.count), last)
                }
            }
        }
    }

    /// Cancel a clipboard transfer by id — an outbound fetch's `xferId` or an inbound
    /// `.fetchRequest`'s `reqId`.
    public func clipCancel(id: UInt32) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_clipboard_cancel(h, id)
        }
    }

    /// Pull the next shared-clipboard event; nil on timeout, throws `.closed` once the session
    /// ended. Drain from a single dedicated thread (`ClipboardSync`) — the event's borrowed
    /// payload is copied into the returned `ClipEvent` before the next poll can overwrite it.
    public func nextClipboard(timeoutMs: UInt32) throws -> ClipEvent? {
        var ev = PunktfunkClipEvent()
        return try poll(clipboardLock) { h in
            punktfunk_connection_next_clipboard(h, &ev, timeoutMs)
        } decode: {
            return Self.decodeClipEvent(ev)
        }
    }

    /// Copy a raw C clip event (whose `data` borrows a per-connection slot) into an owned Swift
    /// value. Unknown kinds (a newer core) decode to nil and are skipped by the drain.
    private static func decodeClipEvent(_ ev: PunktfunkClipEvent) -> ClipEvent? {
        let payload = ev.data.map { Data(bytes: $0, count: Int(ev.len)) } ?? Data()
        switch Int32(ev.kind) {
        case PUNKTFUNK_CLIP_REMOTE_OFFER:
            // One `mime\tsize_hint\n` line per advertised format.
            let kinds = String(decoding: payload, as: UTF8.self)
                .split(separator: "\n")
                .compactMap { line -> ClipKind? in
                    let parts = line.split(separator: "\t", maxSplits: 1)
                    guard let mime = parts.first, !mime.isEmpty else { return nil }
                    let hint = parts.count > 1 ? UInt64(parts[1]) ?? 0 : 0
                    return ClipKind(mime: String(mime), sizeHint: hint)
                }
            return .remoteOffer(seq: ev.transfer_id, kinds: kinds)
        case PUNKTFUNK_CLIP_STATE:
            return .state(enabled: ev.enabled != 0, policy: ev.policy, reason: ev.reason)
        case PUNKTFUNK_CLIP_FETCH_REQUEST:
            return .fetchRequest(
                reqId: ev.transfer_id, seq: ev.seq, fileIndex: ev.file_index,
                mime: String(decoding: payload, as: UTF8.self))
        case PUNKTFUNK_CLIP_DATA:
            return .data(xferId: ev.transfer_id, chunk: payload, last: ev.last != 0)
        case PUNKTFUNK_CLIP_CANCELLED:
            return .cancelled(id: ev.transfer_id)
        case PUNKTFUNK_CLIP_ERROR:
            return .error(id: ev.transfer_id, status: ev.status)
        default:
            return nil
        }
    }

    // MARK: Sending files

    /// Why the host takes no file, or took none: the `PUNKTFUNK_FILE_*` statuses.
    public enum FileRefusal: Sendable, Equatable {
        case notPermitted, hostOff, hostOld, nobodySignedIn, noRoom, badName, tooMany, hostFailed

        /// A status this build has no case for reads as the host's failure.
        init(status: UInt8) {
            switch Int32(status) {
            case PUNKTFUNK_FILE_NOT_PERMITTED: self = .notPermitted
            case PUNKTFUNK_FILE_OFF: self = .hostOff
            case PUNKTFUNK_FILE_HOST_OLD: self = .hostOld
            case PUNKTFUNK_FILE_NOBODY: self = .nobodySignedIn
            case PUNKTFUNK_FILE_NO_ROOM: self = .noRoom
            case PUNKTFUNK_FILE_BAD_NAME: self = .badName
            case PUNKTFUNK_FILE_TOO_MANY: self = .tooMany
            default: self = .hostFailed
            }
        }
    }

    /// How a send ended.
    public enum FileSendEnd: Sendable, Equatable {
        /// Every file is on the host: `items` sent items, the first as `first`, in `folder`.
        case done(items: UInt32, first: String, folder: String)
        case cancelled
        case refused(FileRefusal)
        /// A file or folder couldn't be read on this device.
        case unreadable
        /// The connection or the host stopped answering.
        case lost
    }

    /// An event of this session's sends and pulls, from `nextFileEvent`.
    public enum FileEvent: Sendable, Equatable {
        case progress(send: UInt32, sent: UInt64, total: UInt64)
        /// The send is over. No further event names it.
        case ended(send: UInt32, end: FileSendEnd)
        /// A pull of the host's files wrote `got` of `total` bytes here.
        case pulling(pull: UInt32, got: UInt64, total: UInt64)
        /// The pull is over. No further event names it.
        case pulled(pull: UInt32, end: FileSendEnd)
    }

    /// Why this session can't send files now, or nil when it can. Read live: ask before each
    /// send, and to grey out a control.
    public var fileRefusal: FileRefusal? {
        withLiveHandle(or: .hostFailed) { h in
            let gate = punktfunk_connection_file_gate(h)
            return Int32(gate) == PUNKTFUNK_FILE_OK ? nil : FileRefusal(status: gate)
        }
    }

    /// Send the files and folders at `paths`; a folder goes with what is in it. The core reads
    /// them, so each must stay readable until the send's `.ended` event. Returns the send's
    /// id, or nil when the session can't send (`fileRefusal`) or is closing.
    public func sendFiles(_ paths: [String]) -> UInt32? {
        guard !paths.isEmpty else { return nil }
        return withLiveHandle(or: nil) { h in
            var send: UInt32 = 0
            let rc = Self.withCPaths(paths) {
                punktfunk_connection_send_files(h, $0, UInt(paths.count), &send)
            }
            return rc == statusOK ? send : nil
        }
    }

    /// Stop the send `send`. Its `.ended` event follows; files that landed stay on the host.
    public func cancelSend(_ send: UInt32) {
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_cancel_send(h, send)
        }
    }

    /// Pull the next event of this session's sends; nil on timeout, throws `.closed` once the
    /// session ended. Drain from one thread (`FileSends`).
    public func nextFileEvent(timeoutMs: UInt32) throws -> FileEvent? {
        var ev = PunktfunkFileEvent()
        return try poll(fileLock) { h in
            punktfunk_connection_next_file_event(h, &ev, timeoutMs)
        } decode: {
            answer(ev)
            return Self.decodeFileEvent(ev)
        }
    }

    /// Copy a raw C file event, whose strings borrow a per-connection slot, into an owned Swift
    /// value. The drain skips nil: an answer to a drag ask, which goes to the code that asked
    /// (`answer`), and a kind this build does not know.
    static func decodeFileEvent(_ ev: PunktfunkFileEvent) -> FileEvent? {
        switch Int32(ev.kind) {
        case PUNKTFUNK_FILE_PROGRESS:
            return .progress(send: ev.send, sent: ev.sent, total: ev.total)
        case PUNKTFUNK_FILE_ENDED:
            let end: FileSendEnd
            switch Int32(ev.end) {
            case PUNKTFUNK_FILE_END_DONE:
                end = .done(
                    items: ev.items,
                    first: ev.name.map { String(cString: $0) } ?? "",
                    folder: ev.folder.map { String(cString: $0) } ?? "")
            case PUNKTFUNK_FILE_END_CANCELLED: end = .cancelled
            case PUNKTFUNK_FILE_END_REFUSED: end = .refused(FileRefusal(status: ev.status))
            case PUNKTFUNK_FILE_END_UNREADABLE: end = .unreadable
            default: end = .lost
            }
            return .ended(send: ev.send, end: end)
        case PUNKTFUNK_FILE_PULLING:
            return .pulling(pull: ev.send, got: ev.sent, total: ev.total)
        case PUNKTFUNK_FILE_PULLED:
            return .pulled(pull: ev.send, end: pullEnd(ev))
        default:
            return nil
        }
    }

    // MARK: Files dragged out of the host

    /// How this device's drag of the host's files ended: `PUNKTFUNK_DRAG_*`.
    public enum DragEnd: UInt8, Sendable {
        /// The pointer is back on the stream, or no drag began here.
        case back = 0
        /// Something on this device took the files.
        case taken = 1
        /// The drag ended and nothing took them.
        case dropped = 2
    }

    /// What the drain hands to the code that began an ask or a pull, each keyed by its id.
    private struct FileAnswers {
        var drags: [UInt32: @Sendable (_ ask: UInt32, _ seq: UInt32) -> Void] = [:]
        var pulls: [UInt32: Pull] = [:]
    }

    private struct Pull {
        let progress: @Sendable (_ got: UInt64, _ total: UInt64) -> Void
        let done: @Sendable (FileSendEnd) -> Void
    }

    /// The pointer left the picture of `screen` with a button held, at `x`, `y` of a surface
    /// `width` by `height`. The host looks whether files are dragged there. `answer` gets, on the
    /// drain thread, the ask's id and the number that names the files, 0 for none. Returns
    /// the ask's id for `dragEnd`, or nil when the host shows no drag or the session is closing.
    public func dragAsk(
        screen: UInt8, x: UInt32, y: UInt32, width: UInt32, height: UInt32,
        answer: @escaping @Sendable (_ ask: UInt32, _ seq: UInt32) -> Void
    ) -> UInt32? {
        // The table is held across the call: the answer can't pass its handler.
        answersLock.lock()
        defer { answersLock.unlock() }
        var ask: UInt32 = 0
        let ok = withLiveHandle(or: false) { h in
            punktfunk_connection_drag_ask(h, screen, x, y, width, height, &ask) == statusOK
        }
        guard ok else { return nil }
        answers.drags[ask] = answer
        return ask
    }

    /// Tell the host how the drag of `ask` ended. Send the button's release after it.
    public func dragEnd(ask: UInt32, _ end: DragEnd) {
        answersLock.lock()
        answers.drags[ask] = nil
        answersLock.unlock()
        withLiveHandle(or: ()) { h in
            _ = punktfunk_connection_drag_end(h, ask, end.rawValue)
        }
    }

    /// The items of the host's copy or drag `seq`, or those of the folder at `path` among them.
    /// Waits up to `timeoutMs` for the host, so call it off the main thread. nil when the host
    /// does not answer or no longer keeps them.
    public func copiedItems(
        seq: UInt32, path: String = "", timeoutMs: UInt32 = 2000
    ) -> [CopiedItem]? {
        withLiveHandle(holding: listLock, or: nil) { h in
            var data: UnsafePointer<UInt8>?
            var len: UInt = 0
            guard punktfunk_connection_clipboard_files_list(h, seq, path, timeoutMs, &data, &len)
                    == statusOK, let data
            else { return nil }
            return Self.copiedItems(records: Data(bytes: data, count: Int(len)))
        }
    }

    /// The records of a list call as items: for each a kind letter, the size in decimal, a
    /// tab, the name and a NUL. A record that reads otherwise is skipped, and so is a name
    /// that is a path: this device writes a file under it.
    static func copiedItems(records: Data) -> [CopiedItem] {
        records.split(separator: 0).compactMap { record in
            let text = String(decoding: record, as: UTF8.self)
            guard let kind = text.first, kind == "f" || kind == "d",
                  let tab = text.firstIndex(of: "\t"),
                  let size = UInt64(text[text.index(after: text.startIndex)..<tab])
            else { return nil }
            let name = String(text[text.index(after: tab)...])
            return CopiedItem.plain(name)
                ? CopiedItem(name: name, folder: kind == "d", size: size) : nil
        }
    }

    /// Copy the host's item `path` of the copy or drag `seq` to `dest`, which must not exist: a file,
    /// or a folder with what is in it. `progress` gets the bytes written here and the bytes of
    /// the whole pull, `done` how it ended, both on the drain thread. Nothing is at `dest`
    /// unless it ended as `.done`. Returns the pull's id for `cancelSend`, or nil when the
    /// session is closing.
    public func pull(
        seq: UInt32, path: String, to dest: URL,
        progress: @escaping @Sendable (_ got: UInt64, _ total: UInt64) -> Void,
        done: @escaping @Sendable (FileSendEnd) -> Void
    ) -> UInt32? {
        answersLock.lock()
        defer { answersLock.unlock() }
        var pull: UInt32 = 0
        let ok = withLiveHandle(or: false) { h in
            punktfunk_connection_clipboard_files_pull(h, seq, path, dest.path, &pull) == statusOK
        }
        guard ok else { return nil }
        answers.pulls[pull] = Pull(progress: progress, done: done)
        return pull
    }

    /// Hand a drag's answer or a pull's event to the code that began it.
    private func answer(_ ev: PunktfunkFileEvent) {
        answersLock.lock()
        var call: (() -> Void)?
        switch Int32(ev.kind) {
        case PUNKTFUNK_FILE_DRAGGED:
            if let answer = answers.drags.removeValue(forKey: ev.send) {
                call = { answer(ev.send, ev.seq) }
            }
        case PUNKTFUNK_FILE_PULLING:
            if let pull = answers.pulls[ev.send] { call = { pull.progress(ev.sent, ev.total) } }
        case PUNKTFUNK_FILE_PULLED:
            if let pull = answers.pulls.removeValue(forKey: ev.send) {
                let end = Self.pullEnd(ev)
                call = { pull.done(end) }
            }
        default: break
        }
        answersLock.unlock()
        call?()
    }

    /// How a pull ended. `.done` carries no names: the caller chose where the item went.
    static func pullEnd(_ ev: PunktfunkFileEvent) -> FileSendEnd {
        switch Int32(ev.end) {
        case PUNKTFUNK_FILE_END_DONE: return .done(items: 1, first: "", folder: "")
        case PUNKTFUNK_FILE_END_CANCELLED: return .cancelled
        case PUNKTFUNK_FILE_END_REFUSED: return .refused(FileRefusal(status: ev.status))
        case PUNKTFUNK_FILE_END_UNREADABLE: return .unreadable
        default: return .lost
        }
    }

    /// The session is closing: every pull still open ends as lost, and no ask is answered.
    private func loseAnswers() {
        answersLock.lock()
        let pulls = answers.pulls.values
        answers = FileAnswers()
        answersLock.unlock()
        pulls.forEach { $0.done(.lost) }
    }

    /// Why a stream session ended — the Swift mirror of `PunktfunkEndReason`.
    ///
    /// The distinction that matters to a UI is normal vs alarming, and it is not a spectrum: a
    /// player quitting their game and a host falling off the network both arrive as "the session
    /// ended", and only this tells them apart.
    public enum SessionEndReason: UInt8, Sendable {
        /// Not ended, or ended before a reason could be observed. Also the fallback for an
        /// unrecognized value — the core may be newer than this code.
        case none = 0
        /// This client closed the session. Nothing to report: the UI initiated it.
        case local = 1
        /// The host's launched game exited. A normal finish, and the one reason worth acting on:
        /// go back to the library the title was launched from.
        case gameExited = 2
        /// The host ended the session deliberately (an operator "End", or it simply finished).
        case hostEnded = 3
        /// The host closed reporting a failure of its own.
        case hostError = 4
        /// The connection died rather than being closed: idle timeout, reset, network gone. This —
        /// and only this — is the "the host may be asleep" case.
        case lost = 5
    }

    /// What a session's end means to the player — the Swift mirror of `PunktfunkEndClass`.
    /// `.unknown` through `.hostEnded` are clean ends.
    public enum SessionEndClass: UInt8, Sendable {
        /// No verdict: the close raced the read, or the core is newer than this code.
        case unknown = 0
        case local = 1
        case gameExited = 2
        case hostEnded = 3
        /// The host closed with a failure it did not name.
        case hostError = 4
        /// The link died: the only class that redials, on a `RedialBudget`.
        case lost = 5
        case accessExpired = 6
        /// The host named another reason (`endRejection`), maybe in its own sentence.
        case rejected = 7
    }

    /// The core's class for a session that ended with `reason` and the typed close `rejection`
    /// (`sessionEndReason`, `endRejection`). A typed close outranks the reason.
    public static func endClass(reason: SessionEndReason, rejection: HostRejection?)
        -> SessionEndClass
    {
        SessionEndClass(rawValue: punktfunk_end_class(reason.rawValue, rejection?.status ?? 0))
            ?? .unknown
    }

    /// Why this session ended. Only meaningful once it HAS ended (a plane threw `.closed`, or
    /// `onSessionEnd` fired) — before that it is `.none`.
    ///
    /// Read it before tearing the connection down: once `close()` has been requested this reports
    /// `.none`, which is the safe direction (the caller falls back to its normal handling).
    public var sessionEndReason: SessionEndReason {
        return withLiveHandle(or: .none) { h in
            var out: UInt8 = 0
            guard punktfunk_connection_end_reason(h, &out) == statusOK else { return .none }
            return SessionEndReason(rawValue: out) ?? .none
        }
    }

    /// The typed rejection a MID-SESSION close carried, if any — an access expiry being the
    /// case this exists for: `sessionEndReason` can only file that deliberate close under
    /// `.hostError`, and "ended with an error" is the wrong sentence for "your access
    /// expired". Same read discipline as `sessionEndReason` (ask after the end, before
    /// teardown); nil for every ordinary end and for connect-time rejections (those surface
    /// from the connect itself as `.rejected`).
    public var endRejection: HostRejection? {
        return withLiveHandle(or: nil) { h in
            var status: Int32 = 0
            guard punktfunk_connection_end_reject(h, &status) == statusOK, status != 0
            else { return nil }
            return HostRejection(status: status)
        }
    }

    /// What the host itself said about that close, when it sent a sentence — it knows
    /// things this client cannot, a capture monitor it no longer has being the case
    /// this exists for. In the app's language when the host names its message, else the
    /// host's English. `nil` for every close the host had nothing specific to say
    /// about: show `HostRejection.userMessage` then. Same read discipline as
    /// `endRejection` (ask after the end, before teardown).
    public var endRejectionMessage: String? {
        return withLiveHandle(or: nil) { h in
            // The wire caps the id at 64 bytes, the sentence at 256 and each of 2 placeholders
            // at 64 + 200; this is that plus room for the separators and the NUL.
            var buf = [CChar](repeating: 0, count: 1024)
            guard punktfunk_connection_end_reject_message(h, &buf, UInt(buf.count)) == statusOK
            else { return nil }
            return HostText.message(lines: String(cString: buf))
        }
    }

    /// How long to wait before dialing again a host whose connect failed with `error`,
    /// `sinceFirst` after its first such refusal (nil: this is the first); nil means show the
    /// failure. A host that just woke answers before it can stream: the rule every client shares.
    public static func wakeRedialDelay(
        after error: Error, autoWake: Bool, sinceFirst: Duration?
    ) -> Duration? {
        guard case .rejected(let rejection, _)? = error as? PunktfunkClientError else { return nil }
        return delay(ms: punktfunk_wake_redial_delay_ms(autoWake, rejection.status, ms(sinceFirst)))
    }

    /// The same for how this session ended: its typed close counts only before any frame. Same
    /// read discipline as `endRejection`.
    public func wakeRedialDelay(autoWake: Bool, sinceFirst: Duration?) -> Duration? {
        return withLiveHandle(or: nil) { h in
            var out: Int64 = -1
            guard punktfunk_connection_wake_redial_delay_ms(h, autoWake, Self.ms(sinceFirst), &out)
                    == statusOK else { return nil }
            return Self.delay(ms: out)
        }
    }

    private static func ms(_ d: Duration?) -> Int64 {
        d.map { $0.components.seconds * 1000 + $0.components.attoseconds / 1_000_000_000_000_000 }
            ?? -1
    }

    /// A core redial answer in ms as a wait; negative means stay ended.
    private static func delay(ms: Int64) -> Duration? { ms < 0 ? nil : .milliseconds(ms) }

    /// The host's sentence when this session's launch did not give the player their game:
    /// refused, died on the spot, or picked up without the host seeing it. In the app's language
    /// when the host names its message, else the host's English. `nil` otherwise, and on a host
    /// too old to say. The latest verdict wins, so poll it.
    public var launchNotice: String? {
        return withLiveHandle(or: nil) { h in
            // The wire caps the id at 64 bytes, the sentence at 200 and each of 3 placeholders at
            // 64 + 200; this is that plus room for the separators and the NUL.
            var buf = [CChar](repeating: 0, count: 1200)
            guard punktfunk_connection_launch_message(h, &buf, UInt(buf.count)) == statusOK
            else { return nil }
            return HostText.message(lines: String(cString: buf))
        }
    }

    /// The profile the host resolved this session to; nil from a host without profiles.
    var resolvedProfileID: String? {
        withLiveHandle(or: nil) { h in
            var buf = [CChar](repeating: 0, count: Int(PUNKTFUNK_PROFILE_ID_MAX) + 1)
            guard punktfunk_connection_profile(h, &buf, UInt(buf.count)) == statusOK, buf[0] != 0 else { return nil }
            return String(cString: buf)
        }
    }

    /// What the host waits on before the stream's first picture.
    public enum StartStage: Equatable, Sendable {
        case closingSteam
        case startingSteam
        /// Steam downloads an update; `percent` is 0–100, nil when the host cannot tell.
        case updatingSteam(percent: UInt8?)
        case installingSteamUpdate

        /// The waiting screen's line, as every client words it (`start_line` in pf-client-core).
        public var line: String {
            switch self {
            case .closingSteam: String(localized: L10n.dialStartClosingSteam)
            case .startingSteam: String(localized: L10n.dialStartSteam)
            case .updatingSteam(let percent?):
                L10n.dialStartSteamUpdatingPercent(percent: String(percent))
            case .updatingSteam(nil): String(localized: L10n.dialStartSteamUpdating)
            case .installingSteamUpdate: String(localized: L10n.dialStartSteamInstalling)
            }
        }
    }

    /// The stage the host last named before the first picture. `nil` until it names one, and
    /// from a host too old to. Poll it until the first frame; show nothing after.
    public var startStage: StartStage? {
        return withLiveHandle(or: nil) { h in
            var stage: UInt8 = 0
            var percent: UInt8 = 0
            guard punktfunk_connection_start_status(h, &stage, &percent) == statusOK
            else { return nil }
            switch Int32(stage) {
            case PUNKTFUNK_START_CLOSING_STEAM: return .closingSteam
            case PUNKTFUNK_START_STEAM: return .startingSteam
            case PUNKTFUNK_START_UPDATING_STEAM:
                let known = Int32(percent) != PUNKTFUNK_START_PERCENT_UNKNOWN
                return .updatingSteam(percent: known ? percent : nil)
            case PUNKTFUNK_START_INSTALLING_STEAM_UPDATE: return .installingSteamUpdate
            default: return nil
            }
        }
    }

    deinit { close() }

    /// Run `body` on the live handle, or return `fallback` once close is pending. The only read
    /// of `handle` outside `close()`, which takes every lock before it frees it, so the handle
    /// outlives the call. `abiLock` is the default; a plane poll holds its own plane lock instead,
    /// so a blocking poll holds up no send.
    private func withLiveHandle<T>(
        holding plane: NSLock? = nil, or fallback: T, _ body: (OpaquePointer) -> T
    ) -> T {
        guard let plane else {
            abiLock.lock()
            defer { abiLock.unlock() }
            guard let h = handle, !closeRequested else { return fallback }
            return body(h)
        }
        plane.lock()
        defer { plane.unlock() }
        abiLock.lock()
        let live = closeRequested ? nil : handle
        abiLock.unlock()
        guard let h = live else { return fallback }
        return body(h)
    }

    /// One plane poll with its plane `lock` held across the C call and the decode: OK decodes
    /// the out-param, no frame is nil, and a closed session throws.
    private func poll<T>(
        _ lock: NSLock, _ call: (OpaquePointer) -> Int32, decode: () -> T?
    ) throws -> T? {
        try withLiveHandle(holding: lock, or: .failure(.closed)) { h -> Result<T?, PunktfunkClientError> in
            let rc = call(h)
            switch rc {
            case statusOK: return .success(decode())
            case statusNoFrame: return .success(nil)
            case statusClosed: return .failure(.closed)
            default: return .failure(.status(rc))
            }
        }.get()
    }
}

extension Notification.Name {
    /// The connection (`object`) changed its scroll inversion, so `hostPresentsTouchpad` may read
    /// differently and every touchpad source decides again. Posted on the caller's thread.
    static let punktfunkTouchpadChanged = Notification.Name("io.unom.punktfunk.touchpad-changed")
    /// The host changed what the connection (`object`) may do, so its compositor and its live
    /// capability getters may read differently (`capsSeq`). Posted on main.
    public static let punktfunkCapsChanged = Notification.Name("io.unom.punktfunk.caps-changed")
    /// Posted on main with the `PunktfunkConnection` when its live mode moved, or its host refused
    /// a switch (`modeRefusals`).
    public static let punktfunkModeChanged = Notification.Name("io.unom.punktfunk.mode-changed")
}
