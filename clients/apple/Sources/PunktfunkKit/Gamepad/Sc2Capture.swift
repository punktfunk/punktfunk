// Captured Steam Controller 2 pads: the glue between a transport link and the punktfunk wire.
// Exactly one transport runs (`startTransport`): `Sc2UsbLink` for a wired pad or a Puck (macOS
// only), else `Sc2BleLink`. Running both would double-feed a pad that is charging and paired.
// A 2015 pad (`Sc1Device`), on a Mac's USB or on Bluetooth, rides the same path.
//
// Each HID source (a USB collection or the BLE link) is its own `PadSource` with its own wire
// slot, so a Puck with four pads claims four. A slot is claimed on the source's first state
// report and released on link drop, suspend, stop or a Puck disconnect; the index is the pad's
// player number minus one, as in the menus (`GamepadManager.claimSc2Pad`). A pad claims only
// while a new controller lands on the session's side (`PadSides.newcomersLand`), and one its
// window moves to another side is released here.
//
// - Raw plane: every report goes to core (`sendHidReport`), which gates it (`setSc2Gate`). When
//   the Controller type names another kind, core sends its trackpads and motion typed instead.
// - Typed mirror: buttons, sticks and triggers also go out typed, for such a host pad.
// - Shortcuts: the engine reads the HARDWARE mask (`Sc2RingGate`), so no gate hides the way out.
// - Raw return: host writes arrive through `GamepadFeedback` → `onHidRaw` → the link; a host pad
//   of another kind sends rumble levels (`onRumble`).
//
// macOS also shows the pad to GameController; `syncShadowSuppression` drops that twin only while a
// slot is claimed. Reports arrive on the link queue, host writes on the feedback thread, lifecycle
// on the main actor; all mutable state sits behind `lock`.

#if os(macOS)
import AppKit
#else
import UIKit
#endif
import Combine
import Foundation
import GameController

private let log = ClientLog(category: "gamepad")

public final class Sc2Capture {
    private let connection: PunktfunkConnection
    private let manager: GamepadManager
    /// The session's side (`GamepadCapture.side`).
    private let side: UUID
    private var movedSub: AnyCancellable?
    /// The link delegate/report queue — USER_INTERACTIVE (SDL's warning: BLE packets are
    /// silently dropped if the consumer stalls).
    private let queue = DispatchQueue(
        label: "io.unom.punktfunk.sc2-ble",
        qos: .userInteractive)
    private var link: Sc2BleLink!
    #if os(macOS)
    /// The USB transport — wired pads or a Puck dongle. macOS only: the iOS SDK (27.1) ships no
    /// IOHID headers, which is why BLE remains the only iOS transport.
    private var usbLink: Sc2UsbLink!
    #endif
    /// Which transport `start` engaged. Exactly one runs at a time, deliberately: a single pad
    /// can be BLE-paired AND plugged in (charging), and running both links would stream the same
    /// controller onto two wire slots, doubling every input.
    private enum Transport { case none, ble, usb }
    private var observers: [NSObjectProtocol] = []

    /// The BLE link's source key. The USB link keys sources by IOKit registry entry id, which
    /// is never 0 for a real device, so the spaces cannot collide.
    private static let bleSource: UInt64 = 0

    /// Everything one physical pad owns: its wire slot, typed-mirror diff state and shortcuts.
    /// One per live HID source, in `sources`.
    /// All fields are guarded by the capture's `lock`.
    private final class PadSource {
        var padIndex: UInt8?
        /// The player rules' handle for this pad while it holds `padIndex`.
        var padHandle: Int32?
        /// The pad's own kind and the kind its arrival declared, while it holds `padIndex`.
        var kind = PunktfunkConnection.GamepadType.auto
        var declared = PunktfunkConnection.GamepadType.auto
        var claimPending = false
        /// Its claim waits for a side (`PadSides.newcomersLand`), with `claimPending` still set.
        var waiting = false
        /// What the HOST has been told is held (wire layout) — the typed mirror's diff state,
        /// gated, so it is 0 for anything the ring swallowed.
        var wireButtons: UInt32 = 0
        /// This pad's shortcuts and ring state, read off the ungated hardware.
        let ring: Sc2RingGate
        var lastAxis = noAxes
        /// `lastAxis` before the host has heard any.
        static let noAxes = [Int32](repeating: Int32.min, count: 6)
        /// Reusable up-path buffer: the gated report is copied in and sent from here, so the
        /// raw plane costs no per-report allocation beyond the link's own framing.
        var rawBuf = [UInt8](repeating: 0, count: 64)
        init(_ bindings: [Shortcuts.Binding]) {
            ring = Sc2RingGate(bindings)
        }
    }

    /// Guards every field below (see the threading note in the header).
    private let lock = NSLock()
    /// Written on the main actor (`startTransport`/`stopTransport`), read on the link queue and
    /// the feedback drain thread — which is why it sits under `lock` with the rest.
    private var transport: Transport = .none
    /// Per-source pad state, keyed by the link's source id (`bleSource` for BLE, the IOKit
    /// registry entry id per USB collection). Entries materialize on a source's first report
    /// and die with `releaseSource`.
    private var sources: [UInt64: PadSource] = [:]
    private var stopped = false
    /// iOS/tvOS app inactive → BLE is released and the slot freed; resume re-acquires (the
    /// recommended backgrounding behavior for a CoreBluetooth central). Never set on macOS.
    private var suspended = false
    /// The side's Controller type, as `GamepadCapture.padType`.
    private var padType: PunktfunkConnection.GamepadType

    /// The session's shortcuts (`EffectiveSettings.resolvedShortcuts`), read before any report.
    private let shortcuts: Shortcuts

    /// The End stream shortcut fired on a captured pad, ON MAIN — the session owner disconnects
    /// (same contract as `GamepadCapture.onDisconnectRequest`).
    public var onDisconnectRequest: (() -> Void)?

    /// The capture's claim/release edges, for the stream surface. `captured` fires whenever a
    /// wire slot lands (the host is building a virtual SC2 — at stream start, or whenever a
    /// pad powers on mid-session); `released` only when the LAST claimed slot goes away, so a
    /// badge over a multi-pad Puck does not flicker off while other pads are still captured.
    /// `refused`: macOS keeps a connected pad from this app, over Bluetooth or (false) over USB,
    /// so it plays through GameController with its lizard keyboard and mouse still live.
    /// Delivered ON MAIN, like `onDisconnectRequest` —
    /// the capture otherwise leaves no UI trace at all, since the device never enters the
    /// GameController world the Controllers page lists.
    public enum Phase: Equatable {
        case captured(pad: UInt8)
        case released
        case refused(bluetooth: Bool)
    }
    /// Fired ON MAIN on `Phase` edges — the session owner surfaces the passthrough badge.
    public var onPhaseChange: ((Phase) -> Void)?

    /// A pad was declared as a kind whose host pad has no motion, ON MAIN: the contract of
    /// `GamepadCapture.onMotionUnreachable`.
    public var onMotionUnreachable: ((PunktfunkConnection.GamepadType) -> Void)?

    /// Any other shortcut fired on a captured pad, the dial's opener included — the contract of
    /// `GamepadCapture.onShortcut`, with no wire pad. Fired ON MAIN. Set before `start`.
    public var onShortcut: ((Shortcuts.Action, Shortcuts.Phase) -> Void)?
    /// A press while the ring owns the pad (`ringOpen`), with the pad's wire index — fired ON
    /// MAIN.
    public var onRingNav: ((RingNav, UInt32) -> Void)?
    /// The ring is up: the pad drives it, and the host sees a neutral report at the same cadence
    /// instead — the raw plane's answer to GamepadCapture's flush, which a frozen last frame (a
    /// held sprint surviving a menu) is exactly what it must avoid. Set from the session owner
    /// on main; read on the link queue, hence the lock.
    public var ringOpen: Bool {
        get {
            lock.lock()
            defer { lock.unlock() }
            return ringOpenLocked
        }
        set {
            lock.lock()
            ringOpenLocked = newValue
            // Every live pad, plus whatever arrives while the dial is up (`sourceLocked`).
            for src in sources.values {
                src.ring.ringOpen = newValue
                if let pad = src.padIndex { pushGateLocked(pad: pad) }
            }
            lock.unlock()
        }
    }
    private var ringOpenLocked = false

    /// Core holds back of this pad's raw reports what it can of the typed plane's gate: the
    /// open ring, and Select then A while that opens it. Steam and QAM always go to the host's
    /// Steam. Caller holds `lock`.
    private func pushGateLocked(pad: UInt8) {
        let selectA = Shortcuts.Trigger.pad(buttons: [GamepadWire.back, GamepadWire.a], hold: false)
        let chords = padBindings.contains { $0.action == .ring && $0.trigger.ids == selectA.ids && !$0.trigger.hold }
        connection.setSc2Gate(pad: pad, masked: ringOpenLocked, systemLocal: false, chords: chords)
    }

    /// The bindings a pad engine runs; the dial only while the session opens it.
    private var padBindings: [Shortcuts.Binding] { shortcuts.runnable(dial: onShortcut != nil) }

    public init(
        connection: PunktfunkConnection, manager: GamepadManager, side: UUID,
        padType: PunktfunkConnection.GamepadType = .auto
    ) {
        self.connection = connection
        self.manager = manager
        self.side = side
        self.padType = padType
        shortcuts = connection.settings.resolvedShortcuts
        link = Sc2BleLink(
            queue: queue,
            onReport: { [weak self] report in
                self?.handleReport(source: Sc2Capture.bleSource, report)
            },
            onClosed: { [weak self] in
                // Controller powered off or out of range: the host tears its virtual pad down.
                // The link re-acquires on its own; the next connection's first report claims again.
                self?.releaseSource(Sc2Capture.bleSource, reason: "link closed")
            })
        #if os(macOS)
        usbLink = Sc2UsbLink(
            queue: queue,
            onReport: { [weak self] source, report in
                self?.handleReport(source: source, report)
            },
            onSourceClosed: { [weak self] source in
                self?.releaseSource(source, reason: "usb collection removed")
            },
            onRefused: { [weak self] in
                DispatchQueue.main.async { self?.onPhaseChange?(.refused(bluetooth: false)) }
            })
        #endif
    }

    /// The live transport, safe from any thread. Never call with `lock` held (NSLock does not
    /// re-enter).
    private var currentTransport: Transport {
        lock.lock()
        defer { lock.unlock() }
        return transport
    }

    /// Whether `source` is a Puck-dongle collection. Decides the declared wire kind AND whether
    /// wireless-status reports may be acted on — see `handleWireless`. Safe from any thread;
    /// never call with `lock` held.
    private func isDongleSource(_ source: UInt64) -> Bool {
        #if os(macOS)
        return source != Self.bleSource && usbLink.isDongle(source: source)
        #else
        return false
        #endif
    }

    /// `source`'s own kind. Never call with `lock` held.
    private func wireKind(_ source: UInt64) -> PunktfunkConnection.GamepadType {
        if isClassicSource(source) { return .steamController }
        return isDongleSource(source) ? .steamController2Puck : .steamController2
    }

    /// Whether `source` is a 2015 Steam Controller. Safe from any thread; never call with `lock` held.
    private func isClassicSource(_ source: UInt64) -> Bool {
        if source == Self.bleSource { return link.isClassic }
        #if os(macOS)
        return usbLink.isClassic(source: source)
        #else
        return false
        #endif
    }

    /// Expect a claim before `GamepadCapture` starts forwarding: the controllers numbered after a
    /// Steam Controller wait for it (`GamepadManager.waitsForSc2`). On a Mac that can open an
    /// attached USB SC2 the claim lands within a second (the identity read included); its twin
    /// would otherwise reach the host first as an Xbox pad. Elsewhere it is the pad the menus
    /// had, which this capture connects to again.
    @MainActor
    public static func holdTwins(manager: GamepadManager) {
        #if os(macOS)
        guard Sc2UsbLink.canOpenAttached() else { return }
        #else
        guard manager.sc2Card != nil else { return }
        #endif
        manager.holdSteamController2Twins(for: 3)
    }

    /// The one capture that holds the controller: a second would open the same link twice.
    @MainActor private static weak var running: Sc2Capture?

    /// Begin acquisition. Wire slots are claimed later, on each source's first state report.
    /// A Mac app keeps its HID and Bluetooth access while inactive, so focus changes leave the
    /// capture and its host slots alone; with no pad read yet, becoming active or a new controller
    /// looks for one again (`retryTransport`). iOS and tvOS release BLE while inactive.
    @MainActor
    public func start() {
        guard Self.running == nil || Self.running === self else {
            log.info("SC2: passthrough already runs in another window's session")
            lock.lock()
            stopped = true
            lock.unlock()
            return
        }
        Self.running = self
        lock.lock()
        stopped = false
        suspended = false
        lock.unlock()
        // A scan takes airtime from the stream: only for a pad the menus had.
        link.allowScan(manager.sc2Card != nil)
        // Take the hardware off the menu-nav reader (iOS): one peripheral, one central.
        manager.holdSc2Hardware(for: side)
        movedSub = manager.sidesMoved.sink { [weak self] move in
            MainActor.assumeIsolated { self?.sidesMoved(move) }
        }
        // The observers run on main, where `start` put this object; the weak reference crosses
        // no thread.
        nonisolated(unsafe) weak let weakSelf = self
        #if os(macOS)
        for name in [NSApplication.didBecomeActiveNotification, .GCControllerDidConnect] {
            observers.append(NotificationCenter.default.addObserver(
                forName: name, object: nil, queue: .main
            ) { _ in weakSelf?.retryTransport() })
        }
        observers.append(NotificationCenter.default.addObserver(
            forName: .sc2BluetoothAccess, object: nil, queue: .main
        ) { _ in
            guard let self = weakSelf, self.currentTransport == .ble,
                  Sc2BleLink.accessRefused, Sc2UsbLink.onBluetooth()
            else { return }
            self.onPhaseChange?(.refused(bluetooth: true))
        })
        #else
        observers.append(NotificationCenter.default.addObserver(
            forName: UIApplication.willResignActiveNotification, object: nil, queue: .main
        ) { _ in
            guard let self = weakSelf else { return }
            self.lock.lock()
            self.suspended = true
            self.lock.unlock()
            // The slot goes with the radio: a host pad frozen on the last raw state would hold
            // its buttons for the whole background stay.
            self.releaseAll(reason: "app inactive")
            self.stopTransport()
        })
        observers.append(NotificationCenter.default.addObserver(
            forName: UIApplication.didBecomeActiveNotification, object: nil, queue: .main
        ) { _ in
            guard let self = weakSelf else { return }
            self.lock.lock()
            self.suspended = false
            let dead = self.stopped
            self.lock.unlock()
            if !dead { self.startTransport() } // reacquire; the first report re-claims a slot
        })
        #endif
        startTransport()
    }

    #if os(macOS)
    /// Pick the transport again while no pad reports: for one plugged in or switched on during
    /// the stream, and for an open Input Monitoring refused.
    private func retryTransport() {
        lock.lock()
        let idle = sources.isEmpty && !stopped
        lock.unlock()
        if idle { startTransport() }
    }
    #endif

    /// Engage exactly one transport: USB when an SC2 controller collection is attached right now,
    /// otherwise BLE. A Mac starts BLE only once Bluetooth is allowed or a Steam Controller is
    /// connected over it, so its prompt reaches nobody else.
    ///
    /// USB wins because a plugged-in pad is the lower-latency path and is unambiguous — the
    /// alternative, running both, double-feeds a pad that is simultaneously charging and paired.
    /// The check opens nothing, so it cannot prompt or disturb a device another app holds.
    ///
    /// The choice holds while a pad reports, so plugging that pad in to charge keeps its BLE link.
    private func startTransport() {
        // The link being replaced never fires `onSourceClosed` from its own `stop()`, so its
        // claimed slots would survive the switch: the host keeps a frozen virtual pad for the
        // session and the GameController twin stays suppressed behind it.
        releaseAll(reason: "transport switch")
        #if os(macOS)
        if Sc2UsbLink.attached() {
            // Exactly one link runs, so the other stops FIRST: two would double-feed the pad.
            link.stop()
            lock.lock()
            transport = .usb
            lock.unlock()
            usbLink.start()
            return
        }
        usbLink.stop()
        guard Sc2BleLink.accessGranted || Sc2UsbLink.onBluetooth() else {
            lock.lock()
            transport = .none
            lock.unlock()
            return
        }
        #endif
        lock.lock()
        transport = .ble
        lock.unlock()
        link.start()
    }

    /// Stop whichever transport is live, and forget which it was.
    private func stopTransport() {
        #if os(macOS)
        usbLink.stop()
        #endif
        link.stop()
        lock.lock()
        transport = .none
        lock.unlock()
    }

    /// Tear everything down: link stopped (unsubscribe, cancel, stop scanning), every slot
    /// released, typed state cleared. Idempotent (main actor, like `start`).
    @MainActor
    public func stop() {
        lock.lock()
        let wasStopped = stopped
        stopped = true
        lock.unlock()
        guard !wasStopped else { return }
        if Self.running === self { Self.running = nil }
        movedSub = nil
        manager.steamController2Claims = 0
        manager.holdSc2Hardware(for: nil)
        observers.forEach { NotificationCenter.default.removeObserver($0) }
        observers.removeAll()
        releaseAll(reason: "stop")
        stopTransport()
    }

    /// The sides moved. A claimed pad its window put on another side lets go of this side's host;
    /// a pad that waited for a side tries again with its next report.
    @MainActor
    private func sidesMoved(_ move: GamepadManager.SidesMove) {
        lock.lock()
        let claimed = sources.compactMap { key, src in src.padHandle.map { (key, $0) } }
        if move == .take {
            for src in sources.values where src.waiting { (src.waiting, src.claimPending) = (false, false) }
        }
        lock.unlock()
        guard move == .letGo else { return }
        for (key, handle) in claimed where !manager.sides.on(handle, side) {
            releaseSource(key, reason: "moved to another side", stopRumble: true)
        }
    }

    /// Replay one host raw write on the physical pad that claimed `pad` — wire this to
    /// `GamepadFeedback`'s hidRaw sink. Called on the feedback drain thread; `kind` is
    /// `PUNKTFUNK_HID_RAW_OUTPUT` (0) / `PUNKTFUNK_HID_RAW_FEATURE` (1) and `data` the id-first
    /// frame. A write `refusedWrite` names stays off the pad. NO main-actor hop — the rumble
    /// replay runs at Steam's 25–40 ms resend cadence and the device write happens on the link
    /// queue anyway.
    ///
    /// The write queues under `lock` while `pad` still names the source, so the rumble stop
    /// `releaseSource` queues after removing it always lands after this write.
    public func onHidRaw(pad: UInt8, kind: UInt8, data: [UInt8]) {
        lock.lock()
        let source = sources.first(where: { $0.value.padIndex == pad })?.key
        lock.unlock()
        guard let source else { return } // addressed to some other controller
        if let reason = Self.refusedWrite(classic: isClassicSource(source), kind: kind, data: data) {
            log.debug("SC2: host write refused (kind \(kind), head \(Array(data.prefix(2)))): \(reason)")
            return
        }
        lock.lock()
        if sources[source]?.padIndex == pad { write(source: source, kind: kind, frame: data) }
        lock.unlock()
    }

    /// The feature commands a host may send a 2015 pad after its report id 0, and the ones it
    /// never sends a Steam Controller 2: lizard mode off and on, and the factory settings.
    static let classicHostCommands: Set<UInt8> = [0x87, 0x8F, 0x9F, 0xB6, 0xC1, 0xCE]
    static let tritonHeldBack: Set<UInt8> = [0x81, 0x85, 0x8E]

    /// Why a host write must not reach the pad, or nil to write it. `kind` 1 is a feature
    /// report; a Steam Controller 2's command is its first byte from `0x80`, else its second. Its
    /// output reports (`kind` 0) carry an id from `0x80` to `0x89`. pf-client-core
    /// `sc2_capture.rs` refuses the same (`clients/shared/pad-write-vectors.json`).
    static func refusedWrite(classic: Bool, kind: UInt8, data: [UInt8]) -> String? {
        if classic {
            guard kind == 1 else { return "a 2015 pad takes feature reports only" }
            guard data.count >= 2, data[0] == 0 else { return "not a feature frame with report id 0" }
            return classicHostCommands.contains(data[1]) ? nil : "command is not one the host forwards"
        }
        if kind == 0 {
            guard let id = data.first, (0x80...0x89).contains(id) else {
                return "not an output report the pad declares"
            }
            return nil
        }
        guard kind == 1, let first = data.first else { return nil }
        guard first >= 0x80 || data.count >= 2 else { return nil }
        let cmd = first >= 0x80 ? first : data[1]
        return tritonHeldBack.contains(cmd) ? "lizard mode and factory settings stay on the host" : nil
    }

    /// One id-first frame to `source`'s transport, on its link queue.
    private func write(source: UInt64, kind: UInt8, frame: [UInt8]) {
        #if os(macOS)
        if source != Self.bleSource {
            usbLink.writeRaw(source: source, kind: kind, frame: frame)
            return
        }
        #endif
        link.writeRaw(kind: kind, frame: frame)
    }

    /// Play the host's rumble level for wire pad `pad`; core repeats it for as long as it lasts.
    /// False when no captured pad holds that index, or when the host's Steam writes the pad's
    /// rumble itself (`onHidRaw`). Called on the feedback drain thread.
    public func onRumble(pad: UInt8, low: UInt16, high: UInt16) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard let (source, src) = sources.first(where: { $0.value.padIndex == pad }),
              !Self.readsRaw(own: src.kind, declared: src.declared) else { return false }
        // A 2015 pad has no motors to play it on.
        if src.kind != .steamController {
            write(source: source, kind: 0, frame: Sc2Device.rumbleFrame(low: low, high: high))
        }
        return true
    }

    /// Whether a host pad declared as `declared` reads the raw reports of a pad of kind `own`, as
    /// core decides it (punktfunk-core `client/sc2.rs` `reads`).
    static func readsRaw(
        own: PunktfunkConnection.GamepadType, declared: PunktfunkConnection.GamepadType
    ) -> Bool {
        own == .steamController
            ? declared == own : declared == .steamController2 || declared == .steamController2Puck
    }

    /// The motors off. The firmware can hold the last level it got, so a stream that ends
    /// mid-rumble would leave them running.
    private static let rumbleStop = Sc2Device.rumbleFrame(low: 0, high: 0)

    // MARK: - Report path (link queue)

    private func handleReport(source: UInt64, _ framed: [UInt8]) {
        guard let id = framed.first else { return }
        let classic = isClassicSource(source)
        let wireless = classic
            ? Sc1Device.isFrame(framed, type: Sc1Device.typeWireless)
            : id == Sc2Device.idWireless || id == Sc2Device.idWirelessX
        if wireless {
            handleWireless(source: source, framed, classic: classic)
            return
        }
        var state = Sc2Device.State()
        let isState = classic
            ? Sc1Device.parseState(framed, into: &state)
            : Sc2Device.parseState(framed, into: &state)
        lock.lock()
        if stopped || suspended {
            lock.unlock()
            return
        }
        let src = sourceLocked(source)
        guard let pad = src.padIndex else {
            // Lazy slot claim on the source's FIRST parsed state report, BEFORE any input. The
            // claim hops to the main actor; this source's reports drop until it lands —
            // idempotent snapshots at ~66 Hz, nothing is missed. `claimPending` also clears on
            // a full table (every player number taken), so a later report retries.
            let shouldClaim = isState && !src.claimPending
            if shouldClaim { src.claimPending = true }
            // The A that launched the game may still be down: it must not close the console's hold.
            if isState, ringOpenLocked { src.ring.adopt(state) }
            lock.unlock()
            if shouldClaim { claimSlot(source: source, for: src) }
            return
        }
        if !isState {
            // Battery/status and future report types still belong to the as-is stream.
            forwardRawLocked(src, framed, pad: pad)
            lock.unlock()
            return
        }
        // The gate reads the ungated hardware; the two planes below see what is left of it, so
        // a press the client consumed never reaches the game.
        deliver(src.ring.read(state), pad: UInt32(pad))
        src.ring.apply(&state)
        forwardRawLocked(src, framed, pad: pad)
        mirrorTypedLocked(src, state, pad: pad)
        lock.unlock()
    }

    /// Deliver the shortcut events of the pad on wire index `pad`. The gate decided them off the
    /// ungated hardware; this only routes them to the main actor, where the ring and the overlay
    /// live.
    private func deliver(_ events: [Sc2RingGate.Event], pad: UInt32) {
        guard !events.isEmpty else { return }
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            MainActor.assumeIsolated {
                for event in events {
                    switch event {
                    case .fire(.slot(.endStream), _): self.onDisconnectRequest?()
                    case .fire(.slot(.stats), _): StatsVerbosity.requestCycle(for: self.connection)
                    case .fire(let action, let phase): self.onShortcut?(action, phase)
                    case .nav(let nav): self.onRingNav?(nav, pad)
                    }
                }
            }
        }
    }

    /// The state slot for `source`, created on first sight — a pad that powers on while the ring
    /// is up joins it already gated. Caller holds `lock`.
    private func sourceLocked(_ source: UInt64) -> PadSource {
        if let existing = sources[source] { return existing }
        let fresh = PadSource(padBindings)
        fresh.ring.ringOpen = ringOpenLocked
        sources[source] = fresh
        return fresh
    }

    /// One wireless connect/disconnect report (`0x79`/`0x46`).
    ///
    /// Authoritative ONLY through a Puck dongle, which is why this does nothing on any other
    /// transport. A wired or BLE pad emits these too, truthfully (it has no radio link), and
    /// acting on one would tear the slot down right after its claim. SDL's wired path likewise
    /// marks the controller connected unconditionally and reconnects on any state report.
    ///
    /// A connect needs nothing: the first state report claims the slot, and the host's virtual
    /// Puck queues its own connect edge.
    private func handleWireless(source: UInt64, _ framed: [UInt8], classic: Bool) {
        let off = classic
            ? Sc1Device.isWirelessDisconnect(framed)
            : framed.count >= 2 && framed[1] == Sc2Device.wirelessDisconnect
        guard isDongleSource(source), off else { return }
        log.info("SC2: dongle reports controller powered off — releasing wire slot")
        releaseSource(source, reason: "puck wireless disconnect")
    }

    /// Forward one id-first report on the raw plane: copy into the source's reusable buffer,
    /// send. Caller holds `lock`.
    private func forwardRawLocked(_ src: PadSource, _ report: [UInt8], pad: UInt8) {
        let n = min(report.count, src.rawBuf.count)
        src.rawBuf.replaceSubrange(0 ..< n, with: report[0 ..< n])
        src.rawBuf.withUnsafeBytes { buf in
            connection.sendHidReport(pad: pad, UnsafeRawBufferPointer(rebasing: buf[0 ..< n]))
        }
    }

    /// Diff the parsed state onto the per-transition plane (buttons + axes, on change only).
    /// The state is already gated, so a swallowed button is simply never held here. Caller
    /// holds `lock`.
    private func mirrorTypedLocked(_ src: PadSource, _ state: Sc2Device.State, pad: UInt8) {
        let wired = Sc2Device.wireButtons(state.buttons)
        var changed = wired ^ src.wireButtons
        while changed != 0 {
            let bit = changed & (~changed &+ 1) // lowest changed bit
            connection.send(.gamepadButton(bit, down: wired & bit != 0, pad: UInt32(pad)))
            changed &= ~bit
        }
        src.wireButtons = wired
        axisLocked(src, GamepadWire.axisLSX, state.lsX, pad: pad)
        axisLocked(src, GamepadWire.axisLSY, state.lsY, pad: pad)
        axisLocked(src, GamepadWire.axisRSX, state.rsX, pad: pad)
        axisLocked(src, GamepadWire.axisRSY, state.rsY, pad: pad)
        axisLocked(src, GamepadWire.axisLT, state.lt, pad: pad)
        axisLocked(src, GamepadWire.axisRT, state.rt, pad: pad)
    }

    private func axisLocked(_ src: PadSource, _ id: UInt32, _ value: Int32, pad: UInt8) {
        let i = Int(id)
        guard src.lastAxis[i] != value else { return }
        src.lastAxis[i] = value
        connection.send(.gamepadAxis(id, value: value, pad: UInt32(pad)))
    }

    // MARK: - Slot lifecycle

    /// Whether a captured pad holds a wire slot.
    public var hasPads: Bool {
        lock.lock()
        defer { lock.unlock() }
        return sources.values.contains { $0.padIndex != nil }
    }

    /// Emulate `type` for the rest of this stream, as `GamepadCapture.setPadType`: each pad whose
    /// declared kind moves leaves the host and arrives again. The next report puts its sticks and
    /// what it holds on the new pad.
    @MainActor
    public func setPadType(_ type: PunktfunkConnection.GamepadType) {
        lock.lock()
        padType = type
        var moved: PunktfunkConnection.GamepadType?
        for (source, src) in sources {
            guard let pad = src.padIndex,
                  GamepadManager.declaredKind(setting: type, detected: src.kind) != src.declared
            else { continue }
            connection.send(.gamepadRemove(pad: UInt32(pad)))
            // Whoever drove the motors, the host's Steam or `onRumble`, drives them no longer.
            if src.kind != .steamController { write(source: source, kind: 0, frame: Self.rumbleStop) }
            src.wireButtons = 0
            src.lastAxis = PadSource.noAxes
            declareLocked(src, pad: pad)
            moved = src.declared
        }
        lock.unlock()
        if let moved { noteMotion(moved) }
    }

    /// Declare `src` on wire pad `pad` as the kind the Controller type names, and gate its raw
    /// reports: the host builds the virtual pad from this. Caller holds `lock`, on main.
    @MainActor
    private func declareLocked(_ src: PadSource, pad: UInt8) {
        src.declared = GamepadManager.declaredKind(setting: padType, detected: src.kind)
        connection.send(
            .gamepadArrival(pref: src.declared.rawValue, pad: manager.arrival(UInt32(pad))))
        pushGateLocked(pad: pad)
    }

    /// Say that `declared` has no motion on this host. Never call with `lock` held.
    private func noteMotion(_ declared: PunktfunkConnection.GamepadType) {
        if !connection.motionReaches(declared: declared) { onMotionUnreachable?(declared) }
    }

    /// Reserve a wire index on the main actor and finish `source`'s claim under the lock. On
    /// success the pad is declared (`declareLocked`) before any input can flow on that index.
    private func claimSlot(source: UInt64, for src: PadSource) {
        // The host builds the virtual pad from the identity, so it is read before the arrival.
        readIdentity(source: source) { [weak self] identity in
            self?.finishClaim(source: source, src: src, identity: identity)
        }
    }

    /// `source`'s identity, read on the link queue: synchronously over USB, as a GATT exchange
    /// over Bluetooth. `done` runs on the link queue.
    private func readIdentity(
        source: UInt64, _ done: @escaping (PunktfunkConnection.PadIdentity?) -> Void
    ) {
        #if os(macOS)
        if source != Self.bleSource {
            done(usbLink.identity(source: source))
            return
        }
        #endif
        link.readIdentity(done)
    }

    private func finishClaim(
        source: UInt64, src: PadSource, identity: PunktfunkConnection.PadIdentity?
    ) {
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            MainActor.assumeIsolated {
                // Read the kind before the slot goes live: `padIndex` opens the raw plane, and no
                // report may precede the arrival. Both reads take the link's own lock, which must
                // not be held under `lock`.
                let dongle = self.isDongleSource(source)
                let kind = self.wireKind(source)
                // A pad waits for a side while its window places new controllers elsewhere:
                // `claimPending` holds its reports back until the sides move.
                guard self.manager.sides.newcomersLand(on: self.side) else {
                    self.lock.lock()
                    src.waiting = true
                    self.lock.unlock()
                    return
                }
                // The pad takes its player number's index, as a GameController pad does.
                let reserved = self.manager.claimSc2Pad(kind)
                let index = reserved.map { UInt8($0.index) }
                let abandon = {
                    self.syncShadowSuppression() // the claim counted its twin already
                    if let reserved { self.manager.releaseExternalPad(reserved.handle) }
                }
                self.lock.lock()
                guard self.sources[source] === src, src.claimPending else {
                    // The entry that asked was released, and a later report may have made a
                    // fresh one with its own claim. Completing here would arm a dead source,
                    // or the fresh one under this read's identity. A live source's next state
                    // report schedules its own claim.
                    self.lock.unlock()
                    abandon()
                    return
                }
                src.claimPending = false
                if self.stopped || self.suspended {
                    self.lock.unlock()
                    abandon()
                    return
                }
                guard let index else {
                    // Every player number is taken — drop reports until one frees (a later
                    // report retries).
                    self.lock.unlock()
                    abandon()
                    return
                }
                src.padIndex = index
                src.padHandle = reserved?.handle
                src.kind = kind
                // Under the lock, like the link queue's own sends: a report must not reach the
                // host before the arrival that creates its pad, nor the arrival before its identity.
                if let identity { self.connection.sendPadIdentity(pad: index, identity) }
                self.declareLocked(src, pad: index)
                let declared = src.declared
                self.lock.unlock()
                // This pad is ours now, so its GameController twin must stop being forwarded.
                self.syncShadowSuppression()
                let via = dongle ? "Puck" : (self.currentTransport == .usb ? "USB" : "BLE")
                log.info(
                    "SC2 captured → wire pad \(index) (\(via, privacy: .public), pref \(declared.rawValue))"
                )
                self.noteMotion(declared)
                self.onPhaseChange?(.captured(pad: index))
            }
        }
    }

    /// Free one source's wire slot: `gamepadRemove` (the host tears its virtual pad down — no
    /// stuck last frame), typed-diff state dropped with the source entry, its number handed back
    /// to the player rules. The removal restarts core's gate for that index.
    /// `.released` fires only when no other source still holds a slot, so the badge survives a
    /// single pad of several powering off. `stopRumble` is for a pad that is still there; a
    /// removed one has nothing to write to. Safe from any thread; no-op for an unseen source.
    private func releaseSource(_ source: UInt64, reason: String, stopRumble: Bool = false) {
        lock.lock()
        guard let src = sources.removeValue(forKey: source) else {
            lock.unlock()
            return
        }
        let index = src.padIndex
        let handle = src.padHandle
        let lastClaimed = index != nil && !sources.values.contains { $0.padIndex != nil }
        lock.unlock()
        guard let index else { return }
        // A 2015 pad's haptics are finite pulse trains; `0x80` means something else to it.
        if stopRumble, !isClassicSource(source) { write(source: source, kind: 0, frame: Self.rumbleStop) }
        connection.send(.gamepadRemove(pad: UInt32(index)))
        DispatchQueue.main.async { [weak self, manager] in
            MainActor.assumeIsolated {
                // Hand the GameController twin back, then the card it did not take.
                self?.syncShadowSuppression()
                if let handle { manager.releaseExternalPad(handle) }
                if lastClaimed { self?.onPhaseChange?(.released) }
            }
        }
        log.info("SC2: wire pad \(index) released (\(reason))")
    }

    /// Tell the manager how many pads this capture has claimed and the type of one: it drops
    /// that many GameController shadows, and the console names that type.
    ///
    /// The shadows are not dropped for the capture's lifetime: the capture is built for every
    /// stream the toggle is on for, whether or not an SC2 is reachable, and suppressing on that
    /// would leave a pad the capture cannot open (Input Monitoring refused, nothing paired)
    /// forwarded on NEITHER plane — worse than the double feed this exists to stop. Never called
    /// holding `lock`: the setter rebuilds the manager's published pad list.
    @MainActor
    private func syncShadowSuppression() {
        lock.lock()
        let owned = sources.filter { $0.value.padIndex != nil }.keys
        lock.unlock()
        manager.claimSc2(
            owned.count,
            kind: owned.first.map(wireKind))
    }

    /// Release every source — the stop/suspend teardown, with the pads still attached.
    private func releaseAll(reason: String) {
        lock.lock()
        let keys = Array(sources.keys)
        lock.unlock()
        for key in keys { releaseSource(key, reason: reason, stopRumble: true) }
    }
}
