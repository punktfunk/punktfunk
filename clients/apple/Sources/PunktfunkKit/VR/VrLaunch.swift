// What the Mac app needs around a VR stream: whether this build may read the headset, whether a
// headset is plugged in, the connect a VR stream dials, how each end reads, and the VR lines of
// the stats overlay. `VrStreamDriver` ties them to the app.

#if os(macOS)
import AppKit
import Foundation
import Security

/// Whether this process may open the headset's USB interfaces. IOUSBHost opens them through
/// `userClient`, which the app sandbox allows only by a temporary exception. Only the Developer
/// ID build carries it (`.gitea/workflows/apple.yml`), so the App Store build offers no VR.
enum VrUsbAccess {
    static let userClient = "AppleUSBHostFrameworkInterfaceClient"
    static let exceptionKey = "com.apple.security.temporary-exception.iokit-user-client-class"

    static func allowed(sandboxed: Bool, userClients: [String]) -> Bool {
        !sandboxed || userClients.contains(userClient)
    }

    /// This process's own entitlements, read once.
    static let current: Bool = {
        guard let task = SecTaskCreateFromSelf(nil) else { return false }
        func value(_ key: String) -> CFTypeRef? {
            SecTaskCopyValueForEntitlement(task, key as CFString, nil)
        }
        return allowed(
            sandboxed: value("com.apple.security.app-sandbox") as? Bool ?? false,
            userClients: value(exceptionKey) as? [String] ?? [])
    }()
}

/// Watches for a plugged-in PS VR2: its display online and its USB interfaces registered. It only
/// watches and sends the headset nothing. `onChange` runs on the main thread with both facts.
@MainActor
final class VrHeadsetWatch {
    private var display = VrDisplay.find() != nil
    private var usb = false
    private let onChange: (_ display: Bool, _ usb: Bool) -> Void
    private var device: Psvr2Device?
    private var observer: NSObjectProtocol?

    init(onChange: @escaping (_ display: Bool, _ usb: Bool) -> Void) {
        self.onChange = onChange
        observer = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.update(display: VrDisplay.find() != nil) }
        }
        device = Psvr2Device { [weak self] present in
            DispatchQueue.main.async { MainActor.assumeIsolated { self?.update(usb: present) } }
        }
        onChange(display, usb)
    }

    private func update(display: Bool? = nil, usb: Bool? = nil) {
        self.display = display ?? self.display
        self.usb = usb ?? self.usb
        onChange(self.display, self.usb)
    }
}

/// The connect a VR stream dials: the saved host's pins and what the session's settings ask for,
/// as far as a headset can take it.
public enum VrDial {
    /// HEVC, and PyroWave where this Mac decodes it. The player's codec pick decides between the
    /// two; any other pick reads as HEVC.
    static func codecs(setting: String, pyroWave: Bool) -> (offered: UInt8, preferred: UInt8) {
        let offered = PunktfunkConnection.codecHEVC | (pyroWave ? PunktfunkConnection.codecPyroWave : 0)
        let pick = PunktfunkConnection.codecByte(setting)
        return (offered, offered & pick == pick && pick != 0 ? pick : 0)
    }

    /// The window session's own offer for `settings`, at the headset's `mode`. A VR stream is
    /// 8-bit SDR whatever the settings say: the host streams no other (`open_vr`), and
    /// `VrRenderer.convert` keeps 8 bits. Of the video caps only 4:4:4 goes out.
    static func offer(
        _ settings: EffectiveSettings, mode: (width: UInt32, height: UInt32, hz: UInt32),
        pyroWave: Bool, hw444: @autoclosure () -> Bool
    ) -> ConnectOffer {
        var sdr = settings
        sdr.tenBitSdr = false
        var offer = ConnectOffer.resolve(
            sdr, mode: mode, displayHDR: false, pyroWave: pyroWave, av1: false,
            hw444EightBit: hw444(), hw444TenBit: false, mac: false)
        (offer.videoCodecs, offer.preferredCodec) = codecs(setting: settings.codec, pyroWave: pyroWave)
        offer.videoCaps &= PunktfunkConnection.videoCap444
        return offer
    }

    /// Blocks on the handshake: never on the main thread. The connection's settings name the
    /// preset to the host and carry the PyroWave quality; no host screen is asked for.
    public static func connect(
        host: StoredHost, settings: EffectiveSettings, headset: VrHeadset,
        width: UInt32, height: UInt32, refreshHz: UInt32, identity: ClientIdentity?, pq: PQTrust?
    ) throws -> PunktfunkConnection {
        let ask = Self.offer(
            settings, mode: (width, height, refreshHz), pyroWave: MetalWaveletDecoder.supported,
            hw444: Stage444Probe.hwDecode444_8bit)
        var settings = settings
        settings.hostScreen = ""
        return try PunktfunkConnection(
            host: host.address, port: host.port, width: ask.width, height: ask.height,
            refreshHz: ask.hz, pinSHA256: host.pinnedSHA256, identity: identity, pq: pq,
            bitrateKbps: ask.bitrateKbps, videoCaps: ask.videoCaps,
            audioChannels: ask.audioChannels,
            audioRateHz: ask.audioRateHz, audioBits: ask.audioBits,
            videoCodecs: ask.videoCodecs, preferredCodec: ask.preferredCodec,
            clientCaps: ask.clientCaps, settings: settings, vrHeadset: headset)
    }
}

public extension VrStreamEnd {
    /// What the app says when a VR stream to `host` ends this way: the words a normal session's
    /// matching end uses, and words of its own for the headset. Nil when the player ended it.
    /// VR is offered only to a paired host, so a failed connect reads as one to a paired host.
    func message(host: String) -> String? {
        switch self {
        case .stopped: nil
        case .headsetUnavailable: String(localized: L10n.appleVrHeadsetUnavailable)
        case .headsetLeft, .displayGone: String(localized: L10n.appleVrHeadsetLeft)
        case .displayUnavailable: String(localized: L10n.appleVrDisplayUnavailable)
        case .hostAnsweredPlain: L10n.appleVrHostPlain(host: host)
        case .connectFailed: L10n.appleDialUnreachablePinned(host: host)
        case .refused(let why, let said): L10n.dialHostReason(host: host, reason: said ?? why.userMessage)
        case .connectionLost: L10n.appleEndedLost(host: host)
        case .hostEnded: L10n.appleEndedByHost(host: host)
        case .hostError: L10n.appleEndedHostError(host: host)
        case .unknown: L10n.appleEndedUnknown(host: host)
        }
    }
}

/// The stats overlay's VR lines, after the core's own: missed refreshes at every tier, frames
/// held and frames without a pose from Normal up. Counts run from the stream's start.
enum VrStatsLines {
    static func lines(_ s: VrStreamStats, tier: StatsVerbosity) -> [PunktfunkConnection.HudLine] {
        guard tier != .off else { return [] }
        let p = s.present
        let share = p.refreshes > 0 ? Double(p.missedRefreshes) / Double(p.refreshes) * 100 : 0
        var out = [PunktfunkConnection.HudLine(
            role: .detail,
            text: L10n.appleOverlayVrMissed(
                value: "\(p.missedRefreshes) (\(String(format: "%.1f", share))%)"))]
        guard tier != .compact else { return out }
        out.append(.init(role: .detail, text: L10n.appleOverlayVrHeld(value: "\(s.framesHeldForGeneration)")))
        out.append(.init(role: .detail, text: L10n.appleOverlayVrNoPose(value: "\(s.framesWithoutRenderPose)")))
        return out
    }
}
#endif
