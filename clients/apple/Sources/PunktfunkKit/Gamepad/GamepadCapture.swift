// Gamepad capture → punktfunk/1 datagrams. Forwards every controller GamepadManager selected,
// each on its player number minus one (pf-client-core's slot model), for a streaming session. A
// resting controller has no number: its first press gives it one, then its slot opens.
//
// Each numbered controller gets a `Slot`: its GC handlers plus the wire state for its pad index.
// A slot opens with GamepadArrival and closes with held state flushed, then GamepadRemove, unless
// the rules hold the number of a controller that left: then the host keeps the pad at rest until
// a controller resumes it or the hold ends (`HeldPads`).
//
// The wire is incremental (one button/axis transition per event), so each burst of valueChanged
// calls snapshots the pad once (`BurstFold`) and sends the diff. Sticks are ±32767 with +y up,
// triggers 0...255. Touchpad contacts (0...65535, +y down) and motion (DualSense units,
// converted in `GamepadWire`) ride the rich-input plane, which a host Xbox pad does not have.
//
// A controller cannot click local UI, so forwarding ignores the mouse-capture toggle. Deactivation,
// a controller switch or stop releases every held control on the wire.
//
// GameController holds one handler per element, so a controller drives one capture at a time.
// Each capture streams for one side and forwards the controllers its window puts on that side
// (`PadSides`). The controllers follow the front window; a capture in another window is parked:
// slots and pad indices kept, handlers detached, nothing sent.

#if os(macOS)
import AppKit
#else
import UIKit
#endif
import Combine
import Foundation
import GameController

@MainActor
public final class GamepadCapture {
    private let connection: PunktfunkConnection
    private let manager: GamepadManager
    private var forwardedSub: AnyCancellable?
    private var observers: [NSObjectProtocol] = []
    /// App inactive → GC stops delivering; everything is released and stays silent.
    private var suspended = false
    /// The side this capture streams for (`Side`): it forwards the controllers placed there.
    public let side: UUID
    /// This side's window is not in front: no handlers attached, nothing sent. True until
    /// `start` reads `PadSides`.
    private var parked = true
    /// Input reaches the wire only while neither holds.
    private var live: Bool { !suspended && !parked }
    private var movedSub: AnyCancellable?
    /// Fired ON MAIN when this side's window comes to the front (`true`) or leaves it — the
    /// session quiets its pad feedback while another window plays.
    public var onOwnershipChange: ((Bool) -> Void)?

    /// One forwarded controller: the open device plus the last wire state for its pad index (the
    /// diff base — also what `flush` unwinds). Held per Slot so two controllers never clobber each
    /// other's held buttons/axes/fingers. Mirrors pf-client-core's `Slot`. Main-actor like its
    /// owner, so the main-run-loop timers that fire on it may hold it.
    @MainActor private final class Slot {
        let controller: GCController
        /// Wire pad index, the controller's player number minus one, threaded onto every event
        /// this controller sends — the low byte of `flags`.
        let pad: UInt32
        /// The controller KIND declared to the host (GamepadArrival) when the slot opened — the
        /// user's explicit "Controller type" setting when they picked one, else the detected
        /// kind (`declaredKind(for:)`). NOT the physical pad's kind: local feedback
        /// keys off the live `GCController` subclass instead, so whatever the host DOES send is
        /// applied natively to the pad in the user's hands. What the host sends is bounded by the
        /// emulated type, though — a virtual DualShock 4 has no adaptive-trigger reports in its
        /// protocol, so emulating one gives those up by construction (rumble + lightbar remain).
        let pref: PunktfunkConnection.GamepadType
        var buttons: UInt32 = 0
        var axes: [Int32] = [0, 0, 0, 0, 0, 0]
        var fingerActive: [Bool] = [false, false]
        /// A motion sample went out on this pad — `flush` then owes the wire a zero-gyro
        /// sample: the host holds motion as STATE and re-emits it, so a nonzero angular
        /// velocity left behind reads as endless rotation.
        var motionSent = false
        /// The last accel sent, re-used by the flush zero so "rotation stopped" doesn't
        /// also replace a plausible gravity vector with free-fall.
        var lastAccel: (Int16, Int16, Int16) = (0, 0, 0)
        /// This pad's shortcuts (design/client-shortcuts.md §4). Every hardware transition goes
        /// through it, and only what it forwards reaches `buttons`.
        var engine: Shortcuts.Engine
        /// The hardware buttons last fed to `engine`, the guide included.
        var physical: UInt32 = 0
        /// System buttons a held shortcut keeps down on the host, outside `buttons`.
        var synthetic: UInt32 = 0
        /// The element behind each wire grip on this pad (`GamepadCapture.grips`). A pad's
        /// elements never change while it is connected.
        let grips: [UInt32: String]
        /// The face buttons, Share and the grips as `buttonMask` reads them (`GamepadCapture.named`).
        let named: [(bit: UInt32, button: GCControllerButtonInput)]
        init(controller: GCController, pad: UInt32, pref: PunktfunkConnection.GamepadType,
             engine: Shortcuts.Engine) {
            self.controller = controller
            self.pad = pad
            self.pref = pref
            self.engine = engine
            self.grips = GamepadCapture.grips(on: controller.physicalInputProfile)
            self.named = controller.extendedGamepad.map(GamepadCapture.named(on:)) ?? []
        }
    }

    /// Open forwarded controllers, one Slot per physical pad on its own wire index. Reconciled
    /// against `manager.forwarded` (empty until a session's `start`, cleared by `stop`).
    private var slots: [Slot] = []
    /// The wire pads this stream keeps on the host for held numbers. The manager hears each
    /// change, so a controller back on a held number lands on this side.
    private var held = HeldPads() {
        didSet { manager.holding[side] = held.kinds.isEmpty ? nil : Set(held.kinds.keys) }
    }
    private var boardSub: AnyCancellable?
    /// Resting controllers whose press this capture listens for, while it owns the pads.
    private var watched: [ObjectIdentifier: GCController] = [:]

    /// The GameController element of each wire bit a shortcut can read: what a NON-forwarding
    /// slot claims from the OS, so its shortcuts still complete. Leave one out and that button's
    /// press stays the system's; on tvOS the exit hold is the only controller way out.
    static let elements: [UInt32: String] = [
        GamepadWire.leftShoulder: GCInputLeftShoulder, GamepadWire.rightShoulder: GCInputRightShoulder,
        GamepadWire.start: GCInputButtonMenu, GamepadWire.back: GCInputButtonOptions,
        GamepadWire.a: GCInputButtonA, GamepadWire.b: GCInputButtonB,
        GamepadWire.x: GCInputButtonX, GamepadWire.y: GCInputButtonY,
        GamepadWire.leftStickClick: GCInputLeftThumbstickButton,
        GamepadWire.rightStickClick: GCInputRightThumbstickButton,
        GamepadWire.dpadUp: GCInputDirectionPad, GamepadWire.dpadDown: GCInputDirectionPad,
        GamepadWire.dpadLeft: GCInputDirectionPad, GamepadWire.dpadRight: GCInputDirectionPad,
        GamepadWire.guide: GCInputButtonHome, GamepadWire.misc1: GCInputButtonShare,
        GamepadWire.touchpadClick: GCInputDualShockTouchpadButton,
    ]

    /// The elements `bits` need, each once.
    static func elements(for bits: Set<UInt32>) -> [String] {
        Array(Set(bits.compactMap { elements[$0] })).sorted()
    }

    /// The element behind each wire grip, from the extra buttons a pad has. GameController names
    /// them by place: bumpers (a Kishi's L4/R4), the back pair nearest the fingers (its M2/M1,
    /// an Elite's P3/P1), then the far back pair (P4/P2). The first pair present is L4/R4, the
    /// next L5/R5: SDL's Elite order, and a Kishi's printed labels.
    static func grips(has: (String) -> Bool) -> [UInt32: String] {
        guard #available(macOS 14.4, iOS 17.4, tvOS 17.4, *) else { return [:] }
        typealias Name = GCButtonElementName
        let pairs = [
            (Name.leftBumper.rawValue, Name.rightBumper.rawValue),
            (Name.backLeftButton(position: 0).rawValue, Name.backRightButton(position: 0).rawValue),
            (Name.backLeftButton(position: 1).rawValue, Name.backRightButton(position: 1).rawValue),
        ].filter { has($0.0) || has($0.1) }
        let wire = [(GamepadWire.paddle2, GamepadWire.paddle1), (GamepadWire.paddle4, GamepadWire.paddle3)]
        var out: [UInt32: String] = [:]
        for ((left, right), (l, r)) in zip(pairs, wire) {
            out[l] = left
            out[r] = right
        }
        return out
    }

    static func grips(on profile: GCPhysicalInputProfile) -> [UInt32: String] {
        grips { profile.buttons[$0] != nil }
    }

    /// The buttons a pad reads by element, each with its wire bit: the four face buttons by place
    /// (`button(at:)`), the grips, and Share, the wire's misc1. Share is a button apart from View:
    /// a pad that reports one physical button as both sends back + misc1.
    ///
    /// Looked up once per pad and kept. Reading `buttons` copies the profile's whole dictionary,
    /// about 6 µs, and `buttonMask` runs on every report: five lookups there are a quarter of
    /// the main thread at 8000 Hz.
    static func named(on g: GCExtendedGamepad) -> [(bit: UInt32, button: GCControllerButtonInput)] {
        let buttons = g.buttons
        var names = grips { buttons[$0] != nil }
        names[GamepadWire.misc1] = GCInputButtonShare
        let faces: [(bit: UInt32, button: GCControllerButtonInput)] = faceRoles.map { bit, role in
            (bit, g.button(at: role))
        }
        return faces + names.compactMap { bit, name in buttons[name].map { (bit, $0) } }
    }

    /// The wire's face bits by place.
    private static let faceRoles: [(bit: UInt32, role: GamepadButtonRole)] = [
        (GamepadWire.a, .a), (GamepadWire.b, .b), (GamepadWire.x, .x), (GamepadWire.y, .y),
    ]

    /// The wire buttons a profile holds, the guide aside: what the Shortcuts page records.
    public static func heldButtons(_ g: GCExtendedGamepad) -> UInt32 { buttonMask(g, named: named(on: g)) }

    /// The SF Symbol `controller` prints on the button for wire bit `bit`, or nil.
    public static func symbol(for bit: UInt32, on controller: GCController?) -> String? {
        if let g = controller?.extendedGamepad, let role = faceRoles.first(where: { $0.bit == bit })?.role {
            return g.button(at: role).sfSymbolsName
        }
        guard let profile = controller?.physicalInputProfile,
              let alias = elements[bit] ?? grips(on: profile)[bit] else { return nil }
        if let dpad = profile.dpads[alias] {
            let arrows: [UInt32: GCControllerButtonInput] = [
                GamepadWire.dpadUp: dpad.up, GamepadWire.dpadDown: dpad.down,
                GamepadWire.dpadLeft: dpad.left, GamepadWire.dpadRight: dpad.right,
            ]
            return arrows[bit]?.sfSymbolsName
        }
        return profile.buttons[alias]?.sfSymbolsName
    }

    /// pf-client-core's `TAP_PRESS`: a synthetic tap's presses and release this far apart, or
    /// back-to-back transitions fold into nothing in the host's per-pad input fold.
    nonisolated private static let tapPress: TimeInterval = 0.05
    /// Wakes the engines when a hold or an owed tap release comes due, and sends what `owed`
    /// holds.
    private var shortcutTimer: Timer?
    /// Synthetic presses and releases the wire is still owed.
    private var owed = OwedPresses()
    /// The pad's End stream shortcut fired (by default L1+R1+Start+Select held 1 s). On tvOS
    /// this and the Siri Remote's hold-Back are the only ways out of a stream: B and Menu are
    /// swallowed during a session (see SideView's tvOS session branch).
    public var onDisconnectRequest: (() -> Void)?

    /// Fired ON MAIN, once per slot at open, when a controller that HAS a gyro was given a host
    /// backend without a motion plane — its motion is not being sent, because every sample would
    /// be decoded and dropped. The argument is the kind this pad declared, so the UI can name it.
    ///
    /// It fires at open rather than on the first sample precisely because nothing is sampled: the
    /// IMU is never powered in this case (see `attach`), which is also what stops the pad
    /// burning battery streaming gyro nobody reads.
    public var onMotionUnreachable: ((PunktfunkConnection.GamepadType) -> Void)?

    /// A shortcut this capture does not run itself fired on the pad with this wire index:
    /// opening the dial, a key combination, a host action, anything the dial does. Main actor.
    public var onShortcut: ((Shortcuts.Action, Shortcuts.Phase, UInt32) -> Void)?
    /// A pad press while the ring or the launch hold owns the pad (`ringOpen`), with the pad's
    /// wire index.
    public var onRingNav: ((RingNav, UInt32) -> Void)?
    /// The ring is up, or the console's launch hold covers the stream: everything held is
    /// released on the host NOW (a held sprint must not survive a menu), and until it closes the
    /// hardware state is adopted silently while its edges go to `onRingNav`. Touchpad fingers and
    /// motion stay off the wire as well, the phone's mirrored gyro included. On close nothing is
    /// replayed: what is still held is already the slot's state, so the next diff sends only real
    /// changes.
    public var ringOpen = false {
        didSet {
            guard ringOpen != oldValue else { return }
            stickSector = nil
            if ringOpen { for slot in slots { flush(slot) } }
            updateDeviceGyro()
        }
    }
    /// The ring sector the left stick last resolved to — see `ringSector`.
    private var stickSector: Int?

    /// Forward this device's controllers to the host at all
    /// (`EffectiveSettings.gamepadForwarding`). Off is for a couch whose controller reaches the
    /// host another way — USB passthrough such as VirtualHere, or a pad plugged into the host
    /// itself — where forwarding as well would give the host two pads for one pair of hands.
    ///
    /// Off still opens slots and tracks button state; it just sends nothing (see `wire`).
    /// The escape chord is read off the same slots, and on tvOS it is the ONLY controller way
    /// out of a stream, so a session with forwarding off would otherwise lose its exit.
    /// Unlike pf-client-core's slots, GameController claims nothing exclusive, so holding one
    /// open costs the host nothing and blocks no passthrough tool.
    public let forwarding: Bool

    /// The connection, or nil while forwarding is off — every wire send goes through this, so
    /// "don't forward" is one fact in one place rather than a condition at every call site.
    private var wire: PunktfunkConnection? { forwarding ? connection : nil }

    /// Forward the raw guide + share/QAM presses (`EffectiveSettings.systemButtonsForward`
    /// decides; the `local` policy keeps them off the wire).
    public let systemForward: Bool
    /// The session's pad shortcuts (`EffectiveSettings.resolvedShortcuts`).
    private let shortcuts: Shortcuts

    #if os(iOS)
    /// Opt-in phone-gyro mirror (`DefaultsKey.gyroFromDevice`): while player 1's forwarded
    /// controller has no rotation sensor, this device's IMU sources pad 0's motion instead —
    /// for clip-on pads without a gyro. Session-scoped (the setting is read once here); nil
    /// when off, unavailable, or forwarding is off (the mirror is wire-only, so with nothing
    /// to send there is nothing to mirror). Engage/stand-down lives in `updateDeviceGyro`.
    private let deviceGyro: DeviceGyro?
    #endif

    public init(
        connection: PunktfunkConnection, manager: GamepadManager, side: UUID,
        padType: PunktfunkConnection.GamepadType = .auto, forwarding: Bool = true,
        systemForward: Bool = true
    ) {
        self.connection = connection
        self.manager = manager
        self.side = side
        self.padType = padType
        self.forwarding = forwarding
        self.systemForward = systemForward
        self.shortcuts = connection.settings.resolvedShortcuts
        #if os(iOS)
        if forwarding, DeviceGyro.isAvailable,
            UserDefaults.standard.bool(forKey: DefaultsKey.gyroFromDevice) {
            deviceGyro = DeviceGyro { [weak connection] gyro, accel in
                // Thread-safe (sendMotion locks); pad 0 by the same rule as the rumble mirror.
                connection?.sendMotion(pad: 0, gyro: gyro, accel: accel)
            }
        } else {
            deviceGyro = nil
        }
        #endif
    }

    public func start() {
        // No controller reports while the app is not active: a button that reads as held may be up again.
        suspended = !manager.appActive
        manager.streamStarted(side: side)
        follow()
        movedSub = manager.sidesMoved.sink { [weak self] move in
            MainActor.assumeIsolated { self?.sidesMoved(move) }
        }
        // A hold that ends sends its remove before `forwarded` republishes, so before any
        // arrival takes the index.
        boardSub = manager.boards.sink { [weak self] board in
            MainActor.assumeIsolated {
                guard let self else { return }
                for index in self.held.ended(board) { self.wire?.send(.gamepadRemove(pad: index)) }
            }
        }
        // Fires immediately with the current forwarded set, then on every change — a connect,
        // disconnect, or a number that moves reconciles the open slots against it (opening and
        // closing slots, flushing wire state so nothing sticks down).
        forwardedSub = manager.$forwarded.sink { [weak self] list in
            MainActor.assumeIsolated { self?.reconcile(list) }
        }
        #if os(macOS)
        let resign = NSApplication.willResignActiveNotification
        let activate = NSApplication.didBecomeActiveNotification
        #else
        let resign = UIApplication.willResignActiveNotification
        let activate = UIApplication.didBecomeActiveNotification
        #endif
        observers.append(NotificationCenter.default.addObserver(
            forName: resign, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.suspended = true
                self?.releaseAll()
                // The mirror pauses with capture (its stop parks the host pad's rotation
                // at zero — an overlay pull-down must not leave the game spinning).
                self?.updateDeviceGyro()
            }
        })
        observers.append(NotificationCenter.default.addObserver(
            forName: activate, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.suspended = false
                // Re-send every open pad's current state (GC delivered nothing while inactive).
                for slot in self.slots {
                    if let ext = slot.controller.extendedGamepad { self.adopt(slot, ext) }
                }
                self.updateDeviceGyro()
            }
        })
    }

    public func stop() {
        #if os(iOS)
        deviceGyro?.stop()
        #endif
        closeAllSlots()
        let held = held.endAll()
        for index in held { wire?.send(.gamepadRemove(pad: index)) }
        forwardedSub = nil
        boardSub = nil
        movedSub = nil
        unwatch()
        manager.streamEnded(side: side, held: held)
        observers.forEach { NotificationCenter.default.removeObserver($0) }
        observers.removeAll()
        parked = true
    }

    /// The sides moved. First every capture lets go of what left its side, and parks when its
    /// window left the front; then each takes the controllers that came.
    private func sidesMoved(_ move: GamepadManager.SidesMove) {
        switch move {
        case .letGo:
            if manager.sides.parked(side) { park() }
            reconcile(manager.forwarded, opening: false)
        case .take:
            follow()
            reconcile(manager.forwarded)
        }
    }

    /// Park or take the controllers, as `PadSides` says this side's window is in front or not.
    private func follow() {
        if manager.sides.parked(side) { park() } else { take() }
    }

    /// This side's window came to the front: attach every slot's handlers and send the pads'
    /// current state. The capture that held them parked first.
    private func take() {
        guard parked else { return }
        parked = false
        for slot in slots {
            attach(slot)
            if let ext = slot.controller.extendedGamepad { adopt(slot, ext) }
        }
        watchResting(mine(manager.forwarded))
        updateDeviceGyro()
        onOwnershipChange?(true)
    }

    private func park() {
        guard !parked else { return }
        releaseAll()
        for slot in slots { detach(slot) }
        unwatch()
        parked = true
        updateDeviceGyro()
        onOwnershipChange?(false)
    }

    /// A one-shot synthetic tap of a system button on the host's pad (pf-client-core's
    /// `GamepadService::tap_button`), on wire pad `pad` — by default the first forwarded slot's,
    /// pad 0 when none is open, which is best-effort (the host pad may not exist). The dial's
    /// and the shortcuts' route to the host's guide on a device whose OS keeps the physical Home
    /// press. `misc1` is the Quick Access action, pressed as that pad's host device reads it
    /// (`GamepadWire.quickAccessPresses`). Deliberately outside `slot.buttons` and the
    /// system-buttons policy: this is the client's own press, not the player's.
    public func tapButton(_ bit: UInt32, pad: UInt32? = nil) {
        let pad = pad ?? slots.first?.pad ?? 0
        send(Self.tapEvents(systemPresses(bit, pad: pad)), pad: pad)
    }

    /// `tapButton`'s press held by a shortcut: down until the shortcut lifts. `flush` lifts it
    /// with the slot.
    public func holdButton(_ bit: UInt32, down: Bool, pad: UInt32? = nil) {
        let pad = pad ?? slots.first?.pad ?? 0
        let presses = systemPresses(bit, pad: pad)
        if down {
            send(presses.enumerated().map { (bit: $0.element, down: true, after: Double($0.offset) * Self.tapPress) },
                 pad: pad)
        } else {
            send(presses.reversed().map { (bit: $0, down: false, after: 0) }, pad: pad)
        }
    }

    /// What one system button presses on `pad`'s host device.
    private func systemPresses(_ bit: UInt32, pad: UInt32) -> [UInt32] {
        guard bit == GamepadWire.misc1 else { return [bit] }
        let pref = (slots.first { $0.pad == pad } ?? slots.first)?.pref
        return GamepadWire.quickAccessPresses(hasButton: connection.hasQuickAccess(declared: pref))
    }

    /// Send timed synthetic events on `pad`: the ones due now at once, the rest through `owed`,
    /// behind whatever the pad still owes.
    private func send(_ events: [(bit: UInt32, down: Bool, after: TimeInterval)], pad: UInt32) {
        guard wire != nil else { return }
        for e in owed.push(events, pad: pad, now: .now) { emit(e.bit, down: e.down, pad: pad) }
        scheduleShortcutTick()
    }

    /// One synthetic transition on `pad`'s wire, tracked in its slot's `synthetic` so `flush`
    /// lifts what is down.
    private func emit(_ bit: UInt32, down: Bool, pad: UInt32) {
        wire?.send(.gamepadButton(bit, down: down, pad: pad))
        guard let slot = slots.first(where: { $0.pad == pad }) else { return }
        slot.synthetic = down ? slot.synthetic | bit : slot.synthetic & ~bit
    }

    /// A synthetic tap's wire events (pf-client-core's `pad_events`): each press `tapPress`
    /// after the one before, then every release together, last pressed first. Apart, because
    /// core folds per-transition sends into one state, and because a chord's first button has
    /// to be held before its second counts.
    nonisolated static func tapEvents(
        _ presses: [UInt32]
    ) -> [(bit: UInt32, down: Bool, after: TimeInterval)] {
        let downs = presses.enumerated().map {
            (bit: $0.element, down: true, after: Double($0.offset) * tapPress)
        }
        let up = Double(presses.count) * tapPress
        return downs + presses.reversed().map { (bit: $0, down: false, after: up) }
    }

    /// The side's "Controller type": what every forwarded pad declares (`.auto` = each pad as
    /// itself).
    public private(set) var padType: PunktfunkConnection.GamepadType

    /// The kind `controller` declares under `padType`.
    func declaredKind(for controller: GamepadManager.DiscoveredController) -> PunktfunkConnection.GamepadType {
        GamepadManager.declaredKind(setting: padType, detected: controller.kind)
    }

    /// Whether any physical controller holds a slot.
    public var hasForwardedPads: Bool { !slots.isEmpty }

    /// Emulate `type` for the rest of this stream. The host builds a pad from its arrival and
    /// never swaps a built one, so each slot whose declared kind moves is closed and reopened.
    /// The SC2 passthrough does the same for its pads (`Sc2Capture.setPadType`).
    public func setPadType(_ type: PunktfunkConnection.GamepadType) {
        padType = type
        for slot in slots {
            guard let dc = manager.forwarded.first(where: { $0.controller === slot.controller }),
                  declaredKind(for: dc) != slot.pref else { continue }
            closeSlot(slot)
            openSlot(dc)
        }
        updateDeviceGyro()
    }

    /// Bring `slots` in line with the forwarded controllers on this side and their numbers:
    /// close any slot no longer wanted (flushing its held wire state, then a remove, or a hold
    /// for a controller that left), and with `opening`, open each numbered controller on its
    /// number's index. A controller that keeps its number keeps its slot untouched, so a second
    /// pad connecting never disturbs the first. A resting one is only listened to, and one that
    /// `waitsForSc2` opens with the next `forwarded`. Mirrors pf-client-core's `reconcile_slots`.
    ///
    /// A slot whose index moved is closed and opened on the new one: the host's rumble and HID
    /// output are routed by index. A controller that moved to another side is no leaver, so it
    /// is removed here, not held.
    private func reconcile(_ forwarded: [GamepadManager.DiscoveredController], opening: Bool = true) {
        let mine = mine(forwarded)
        var wanted: [ObjectIdentifier: UInt32] = [:]
        for dc in mine {
            if let pad = manager.padIndex(for: dc) {
                wanted[ObjectIdentifier(dc.controller)] = UInt32(pad)
            }
        }
        let present = Set(forwarded.map { ObjectIdentifier($0.controller) })
        for slot in slots where wanted[ObjectIdentifier(slot.controller)] != slot.pad {
            closeSlot(slot, leaves: !present.contains(ObjectIdentifier(slot.controller)))
        }
        if opening {
            for dc in mine where !slots.contains(where: { $0.controller === dc.controller })
                && !manager.waitsForSc2(dc) {
                openSlot(dc)
            }
            for index in held.settle(manager.board, sides: manager.sides, side: side) {
                wire?.send(.gamepadRemove(pad: index))
            }
        }
        watchResting(mine, adding: opening)
        // Pad 0 may have changed hands — re-evaluate whether this device's IMU speaks for it.
        updateDeviceGyro()
    }

    /// The controllers of `forwarded` its window puts on this side.
    private func mine(_ forwarded: [GamepadManager.DiscoveredController]) -> [GamepadManager.DiscoveredController] {
        let sides = manager.sides
        return forwarded.filter { manager.handle(for: $0).map { sides.on($0, side) } ?? false }
    }

    /// Listen for the first press of each controller of `mine` with no number and no slot: it
    /// rests, and the press gives it both. Only a capture in the front window listens, and
    /// without `adding` it only stops listening.
    private func watchResting(_ mine: [GamepadManager.DiscoveredController], adding: Bool = true) {
        let resting = parked ? [] : mine.filter { dc in
            manager.padIndex(for: dc) == nil && dc.controller.extendedGamepad != nil
                && !slots.contains { $0.controller === dc.controller }
        }
        let keep = Set(resting.map { ObjectIdentifier($0.controller) })
        for (key, c) in watched where !keep.contains(key) {
            // A controller that opened a slot has the slot's handler now.
            if !slots.contains(where: { $0.controller === c }) { c.extendedGamepad?.valueChangedHandler = nil }
            watched[key] = nil
        }
        guard adding else { return }
        for dc in resting where watched[ObjectIdentifier(dc.controller)] == nil {
            let c = dc.controller
            watched[ObjectIdentifier(c)] = c
            c.extendedGamepad?.valueChangedHandler = { [weak self, weak c] g, _ in
                MainActor.assumeIsolated {
                    guard let self, let c, self.live, GamepadMenuInput.Snapshot(g).pressing else { return }
                    self.manager.pressed(c)
                }
            }
        }
    }

    private func unwatch() {
        for c in watched.values where !slots.contains(where: { $0.controller === c }) {
            c.extendedGamepad?.valueChangedHandler = nil
        }
        watched.removeAll()
    }

    /// Open one forwarded controller on its number's wire index: declare its kind (GamepadArrival,
    /// with the placed mark, before any input), wake the host pad, then attach its handlers and
    /// send its initial state unless the capture is parked. A held index is resumed as the kind
    /// the host already built there. Skipped when the pad rests (no number)
    /// or exposes no extended profile.
    private func openSlot(_ dc: GamepadManager.DiscoveredController) {
        guard let index = manager.padIndex(for: dc), let ext = dc.controller.extendedGamepad else { return }
        let pad = UInt32(index)
        let slot = Slot(controller: dc.controller, pad: pad,
                        pref: held.resume(pad, detected: declaredKind(for: dc)),
                        engine: Shortcuts.Engine(padBindings, device: .pad))
        slots.append(slot)
        // Declare the pad's KIND before any input: the host builds its virtual device from this,
        // not the handshake default. Then wake the host pad, which exists from its first event.
        wire?.send(.gamepadArrival(pref: slot.pref.rawValue, pad: manager.arrival(slot.pad)))
        wire?.send(.gamepadAxis(GamepadWire.axisLSX, value: 0, pad: slot.pad))
        if forwarding, dc.controller.motion?.hasRotationRate == true,
           !connection.motionReaches(declared: slot.pref) {
            onMotionUnreachable?(slot.pref)
        }
        guard !parked else { return }
        attach(slot)
        // The press that woke a resting controller acts at once.
        if watched[ObjectIdentifier(dc.controller)] != nil { sync(slot, ext) } else { adopt(slot, ext) }
    }

    /// Read a controller this capture takes up. A button the ring reads that is already down is
    /// no press while the ring or the launch hold owns the pad: the A that launched the game may
    /// still be held, and must not close the hold.
    private func adopt(_ slot: Slot, _ g: GCExtendedGamepad) {
        guard live else { return }
        if ringOpen {
            let nav = Self.ringNav.keys.reduce(0, |)
            slot.physical |= Self.buttonMask(g, named: slot.named) & nav
        }
        sync(slot, g)
    }

    /// Attach a slot's GameController handlers and claim its system gestures and motion sensors.
    /// Only the owning capture's slots are attached.
    private func attach(_ slot: Slot) {
        let c = slot.controller
        guard let ext = c.extendedGamepad else { return }
        // Owned by the handler alone: detaching it drops a `sync` still queued.
        let changes = BurstFold { [weak self, weak slot] in
            if let self, let slot, let ext = slot.controller.extendedGamepad { self.sync(slot, ext) }
        }
        ext.valueChangedHandler = { _, _ in MainActor.assumeIsolated { changes.call() } }
        // A button with a system gesture attached is the system's press, not the host's. While
        // forwarding, claim every element; restored to .enabled on close. Forwarding off, claim
        // only what the shortcuts read: on tvOS the exit hold is the only way out.
        let claimed = forwarding
            ? Array(c.physicalInputProfile.elements.values)
            : (Self.elements(for: slot.engine.buttons) + slot.engine.buttons.compactMap { slot.grips[$0] })
                .compactMap { c.physicalInputProfile.elements[$0] }
        for element in claimed {
            element.preferredSystemGestureState = .disabled
        }
        // Home/PS → the host's guide (the Steam-overlay button). On macOS/iOS 27 the OS honors
        // the claim above only for apps under Home Button Overrides (or macOS with Home Button
        // Actions off); Settings links there (`watchHomeButton`). Driven from this handler: the
        // legacy `extendedGamepad.buttonHome` is often nil when the element exists. tvOS: nil.
        if let home = c.physicalInputProfile.buttons[GCInputButtonHome] {
            home.pressedChangedHandler = { [weak self, weak slot] _, _, pressed in
                MainActor.assumeIsolated { if let self, let slot { self.homeChanged(slot, pressed) } }
            }
        }
        if let tp = Self.touchpad(ext) {
            tp.primary.valueChangedHandler = { [weak self, weak slot] _, x, y in
                MainActor.assumeIsolated { if let self, let slot { self.touch(slot, finger: 0, x: x, y: y) } }
            }
            tp.secondary.valueChangedHandler = { [weak self, weak slot] _, x, y in
                MainActor.assumeIsolated { if let self, let slot { self.touch(slot, finger: 1, x: x, y: y) } }
            }
        }
        // Motion is wire-only and a powered IMU costs the pad battery, so it is switched on
        // only when its samples reach the game: asked per pad, off what this slot declared.
        // Gated on `hasRotationRate`: a pad that reports gravity alone (an Xbox pad) would
        // send a rotation rate of zero as real gyro.
        if forwarding, let motion = c.motion, motion.hasRotationRate,
           connection.motionReaches(declared: slot.pref) {
            if motion.sensorsRequireManualActivation { motion.sensorsActive = true }
            // On main like every handler here: `handlerQueue` belongs to the controller, so
            // moving motion would move the tvOS exit hold too. Jitter? Read the host's
            // `motion_cadence` histogram first.
            motion.valueChangedHandler = { [weak self, weak slot] m in
                MainActor.assumeIsolated { if let self, let slot { self.forwardMotion(slot, m) } }
            }
        }
    }

    /// Flush a slot's held wire state (so nothing sticks down host-side), then signal the host to
    /// tear its virtual device down (GamepadRemove), or keep it when the rules hold the number of
    /// a controller that `leaves`. Then `detach` unless parked. Wire-only until the GC cleanup,
    /// so it is safe even when the device already physically unplugged. Mirrors pf-client-core's
    /// `close_slot_at`.
    private func closeSlot(_ slot: Slot, leaves: Bool = false) {
        resetShortcuts(slot)
        flush(slot)
        // Sent after the flush so the core stamps it with a seq past the zeroing snapshots; the host
        // seq-gates it, so a reordered snapshot can't resurrect the removed pad.
        if !held.keep(slot.pad, kind: slot.pref, leaves: leaves, board: manager.board) {
            wire?.send(.gamepadRemove(pad: slot.pad))
        }
        // A parked slot's handlers belong to the front window's capture now.
        if !parked { detach(slot) }
        slots.removeAll { $0 === slot }
    }

    /// Detach a slot's handlers, hand its system gestures back and power its sensors down.
    private func detach(_ slot: Slot) {
        let c = slot.controller
        if let ext = c.extendedGamepad {
            ext.valueChangedHandler = nil
            let tp = Self.touchpad(ext)
            tp?.primary.valueChangedHandler = nil
            tp?.secondary.valueChangedHandler = nil
        }
        c.physicalInputProfile.buttons[GCInputButtonHome]?.pressedChangedHandler = nil
        // Hand the system gestures back to the OS before letting the pad go — outside a stream the
        // share button's screenshot and the Home overlay are the user's, not ours.
        for element in c.physicalInputProfile.elements.values {
            element.preferredSystemGestureState = .enabled
        }
        if let motion = c.motion {
            motion.valueChangedHandler = nil
            // Power the sensors back down — left active they keep the pad streaming gyro/accel
            // over Bluetooth (battery drain) long after the session.
            if motion.sensorsRequireManualActivation { motion.sensorsActive = false }
        }
    }

    private func closeAllSlots() {
        while let slot = slots.first { closeSlot(slot) }
        owed = OwedPresses() // a tap on a pad that had no slot
        scheduleShortcutTick()
    }

    /// Snapshot the profile into a slot's wire state: buttons through the slot's shortcut
    /// engine (`feed`), the axes as they changed, tagged with the slot's wire pad index.
    private func sync(_ slot: Slot, _ g: GCExtendedGamepad) {
        guard live else { return }
        // The guide (Home/PS) comes from its own handler (`homeChanged`); it stays held here.
        feed(slot, Self.buttonMask(g, named: slot.named) | (slot.physical & GamepadWire.guide))
        let newAxes = Self.axesOf(g)
        // The rules hold only the number of a controller that played in this stream.
        if slot.physical != 0 || newAxes.prefix(4).contains(where: { abs($0) > 16_384 })
            || newAxes.dropFirst(4).contains(where: { $0 > 127 }) {
            manager.pressed(slot.controller)
        }
        if ringOpen {
            // Adopt, don't send: the flush at open released everything.
            slot.axes = newAxes
            // The left stick AIMS: its sector is the slot, so the ring follows the thumb the way
            // a weapon wheel does. Sent on every sector change, neutral included — the D-pad is
            // what steps disc by disc.
            let (lx, ly) = (g.leftThumbstick.xAxis.value, g.leftThumbstick.yAxis.value)
            let sector = Self.ringSector(lx, ly, stickSector)
            if sector != stickSector {
                stickSector = sector
                onRingNav?(.sector(sector), slot.pad)
            }
            return
        }
        for (i, v) in newAxes.enumerated() where v != slot.axes[i] {
            wire?.send(.gamepadAxis(UInt32(i), value: v, pad: slot.pad))
            slot.axes[i] = v
        }
    }

    /// The Home/PS button, which `buttonMask` cannot read, joins the slot's hardware mask.
    private func homeChanged(_ slot: Slot, _ pressed: Bool) {
        guard live else { return }
        let bit = GamepadWire.guide
        feed(slot, pressed ? slot.physical | bit : slot.physical & ~bit)
    }

    /// Every hardware button change of a slot through its shortcut engine, releases first, and
    /// then whatever the engine sends on, lifts or fires.
    private func feed(_ slot: Slot, _ held: UInt32) {
        let changed = held ^ slot.physical
        let now = ContinuousClock.now
        var outs = slot.engine.tick(now)
        for bit in GamepadWire.allButtons where changed & bit != 0 && held & bit == 0 {
            outs += slot.engine.step(.release(bit), at: now)
        }
        for bit in GamepadWire.allButtons where changed & bit != 0 && held & bit != 0 {
            outs += slot.engine.step(.press(bit), at: now)
        }
        slot.physical = held
        apply(slot, outs)
        scheduleShortcutTick()
    }

    private func apply(_ slot: Slot, _ outs: [Shortcuts.Out]) {
        for out in outs {
            switch out {
            case .forward(let bit, let down):
                forward(slot, bit, down: down)
            case .lift(let bits):
                for bit in bits where slot.buttons & bit != 0 {
                    wire?.send(.gamepadButton(bit, down: false, pad: slot.pad))
                    slot.buttons &= ~bit
                }
            case .fire(let action, let phase):
                fire(slot, action, phase)
            }
        }
    }

    /// The ring's buttons while it owns the pad.
    private static let ringNav: [UInt32: RingNav] = [
        GamepadWire.dpadUp: .up, GamepadWire.dpadDown: .down,
        GamepadWire.dpadLeft: .left, GamepadWire.dpadRight: .right,
        GamepadWire.a: .confirm, GamepadWire.b: .back, GamepadWire.y: .centre,
        GamepadWire.x: .tertiary,
        GamepadWire.leftShoulder: .previousTab, GamepadWire.rightShoulder: .nextTab,
    ]

    /// One transition the engine let through: to the host, or to the ring while it owns the pad.
    /// Raw system buttons stay local when passthrough is off.
    private func forward(_ slot: Slot, _ bit: UInt32, down: Bool) {
        if !ringOpen, !systemForward, bit & (GamepadWire.guide | GamepadWire.misc1) != 0 { return }
        let next = down ? slot.buttons | bit : slot.buttons & ~bit
        guard next != slot.buttons else { return }
        slot.buttons = next
        if ringOpen {
            // Adopted, not sent: a press inside the ring must not fire in the game the instant
            // it closes, and on close nothing is replayed.
            if down, let nav = Self.ringNav[bit] { onRingNav?(nav, slot.pad) }
            return
        }
        wire?.send(.gamepadButton(bit, down: down, pad: slot.pad))
    }

    /// A shortcut fired on this pad. End stream and the statistics act here, so they work with
    /// nothing else listening; Guide and Quick access go out on this pad; the rest is the
    /// session's (`onShortcut`).
    private func fire(_ slot: Slot, _ action: Shortcuts.Action, _ phase: Shortcuts.Phase) {
        let system: UInt32? = switch action {
        case .slot(.guide): GamepadWire.guide
        case .slot(.qam): GamepadWire.misc1
        default: nil
        }
        if let bit = system {
            if phase == .tap || phase == .once {
                tapButton(bit, pad: slot.pad)
            } else {
                holdButton(bit, down: phase == .down, pad: slot.pad)
            }
            return
        }
        switch action {
        case .slot(.endStream): onDisconnectRequest?()
        case .slot(.stats): StatsVerbosity.requestCycle(for: connection)
        default: onShortcut?(action, phase, slot.pad)
        }
    }

    /// The bindings a pad engine runs; the dial only while the session opens it.
    private var padBindings: [Shortcuts.Binding] { shortcuts.runnable(dial: onShortcut != nil) }

    /// Wake the engines when a hold or a tap's release comes due, or a synthetic press is owed:
    /// GameController reports changes only, and a held chord changes nothing.
    private func scheduleShortcutTick() {
        shortcutTimer?.invalidate()
        shortcutTimer = nil
        guard let due = (slots.compactMap(\.engine.nextDue) + [owed.nextDue].compactMap { $0 }).min()
        else { return }
        let wait = due - ContinuousClock.now
        let seconds = max(0, Double(wait.components.seconds) + Double(wait.components.attoseconds) / 1e18)
        let timer = Timer(timeInterval: seconds, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.shortcutTimer = nil
                let now = ContinuousClock.now
                for e in self.owed.take(dueBy: now) { self.emit(e.bit, down: e.down, pad: e.pad) }
                for slot in self.slots { self.apply(slot, slot.engine.tick(now)) }
                self.scheduleShortcutTick()
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        shortcutTimer = timer
    }

    /// Forget a slot's held buttons: what its shortcuts hold on the host comes up (a held Guide,
    /// a held key combination), so nothing outlives a suspend or a close.
    private func resetShortcuts(_ slot: Slot) {
        apply(slot, slot.engine.flush())
        slot.physical = 0
    }

    /// A sector, once engaged, keeps the stick until the angle is this far past its 30° edge — a
    /// thumb resting on the boundary between two slots would otherwise flicker between them.
    nonisolated static let sectorOverlapDeg = 5.0

    /// The ring slot the left stick points at, given the sector already engaged: past the dead
    /// zone by MAGNITUDE (a diagonal counts) the angle falls into one of six 60° sectors centred
    /// on the slots, slot `k` at `-90° + 60°·k`, 12 o'clock first, clockwise. The Swift half of
    /// `pf_client_core::menu_nav::ring_sector` — same 0.5 engage / 0.3 release thresholds, so the
    /// dial feels identical on a Mac and on a Steam Deck. GameController is +y = up.
    nonisolated static func ringSector(_ lx: Float, _ ly: Float, _ current: Int?) -> Int? {
        guard hypot(lx, ly) > (current == nil ? 0.5 : 0.3) else { return nil }
        // Degrees clockwise from 12 o'clock, so slot k's centre is at 60·k. atan2 spans
        // (-180°, 180°], so the +90 turn can only reach -90 — one wrap covers it.
        var deg = Double(atan2(-ly, lx)) * 180 / .pi + 90
        if deg < 0 { deg += 360 }
        if let k = current {
            // Signed distance from the engaged slot's centre, folded into ±180°.
            let off = (deg - 60 * Double(k) + 540).truncatingRemainder(dividingBy: 360) - 180
            if abs(off) <= 30 + sectorOverlapDeg { return k }
        }
        return Int((deg + 30) / 60) % 6
    }

    /// The six wire axes from a profile, in the wire's order and scale.
    private static func axesOf(_ g: GCExtendedGamepad) -> [Int32] {
        [
            Int32(g.leftThumbstick.xAxis.value * 32767),
            Int32(g.leftThumbstick.yAxis.value * 32767),
            Int32(g.rightThumbstick.xAxis.value * 32767),
            Int32(g.rightThumbstick.yAxis.value * 32767),
            Int32(g.leftTrigger.value * 255),
            Int32(g.rightTrigger.value * 255),
        ]
    }

    /// The wire buttons `g` holds, the guide aside. `named` is `named(on: g)`.
    private static func buttonMask(
        _ g: GCExtendedGamepad, named: [(bit: UInt32, button: GCControllerButtonInput)]
    ) -> UInt32 {
        var b: UInt32 = 0
        if g.dpad.up.isPressed { b |= GamepadWire.dpadUp }
        if g.dpad.down.isPressed { b |= GamepadWire.dpadDown }
        if g.dpad.left.isPressed { b |= GamepadWire.dpadLeft }
        if g.dpad.right.isPressed { b |= GamepadWire.dpadRight }
        if g.buttonMenu.isPressed { b |= GamepadWire.start }
        if g.buttonOptions?.isPressed == true { b |= GamepadWire.back }
        if g.leftThumbstickButton?.isPressed == true { b |= GamepadWire.leftStickClick }
        if g.rightThumbstickButton?.isPressed == true { b |= GamepadWire.rightStickClick }
        if g.leftShoulder.isPressed { b |= GamepadWire.leftShoulder }
        if g.rightShoulder.isPressed { b |= GamepadWire.rightShoulder }
        // guide (Home/PS) is NOT read here — the Home button's pressedChangedHandler feeds it
        // (`homeChanged`); the legacy `buttonHome` element is unreliable. See `attach`.
        // The face buttons are in `named`, by place.
        if Self.touchpad(g)?.button.isPressed == true {
            b |= GamepadWire.touchpadClick
        }
        for (bit, button) in named where button.isPressed { b |= bit }
        return b
    }

    /// The touchpad surface of a PlayStation pad — present on both `GCDualSenseGamepad` and
    /// `GCDualShockGamepad` (DualShock 4), which don't share a common touchpad type, so we
    /// downcast either and project the identical `touchpad*` properties. `nil` for any other
    /// controller (Xbox, MFi).
    static func touchpad(
        _ g: GCExtendedGamepad
    ) -> (primary: GCControllerDirectionPad, secondary: GCControllerDirectionPad,
          button: GCControllerButtonInput)? {
        if let ds = g as? GCDualSenseGamepad {
            return (ds.touchpadPrimary, ds.touchpadSecondary, ds.touchpadButton)
        }
        if let ds4 = g as? GCDualShockGamepad {
            return (ds4.touchpadPrimary, ds4.touchpadSecondary, ds4.touchpadButton)
        }
        return nil
    }

    /// One touchpad finger moved on a slot's pad. GC reports ±1 positions and snaps to exactly
    /// (0, 0) on lift — treated as the lift signal (a real finger landing on the precise center
    /// momentarily reads as a lift; harmless for a 1-in-65k coincidence). Nothing is sent while
    /// the ring owns the pad: its flush lifted the fingers, and a finger still down when it
    /// closes lands again with its next move.
    private func touch(_ slot: Slot, finger: Int, x: Float, y: Float) {
        guard live, !ringOpen else { return }
        let lifted = x == 0 && y == 0
        if lifted {
            if slot.fingerActive[finger] {
                slot.fingerActive[finger] = false
                wire?.sendTouchpad(pad: UInt8(slot.pad), finger: UInt8(finger), active: false, x: 0, y: 0)
            }
            return
        }
        slot.fingerActive[finger] = true
        let w = GamepadWire.touchpad(x: x, y: y)
        wire?.sendTouchpad(pad: UInt8(slot.pad), finger: UInt8(finger), active: true, x: w.x, y: w.y)
    }

    /// One motion sample of a slot's pad, to the wire. Silent while the ring owns the pad: its
    /// flush parked the host pad's rotation at zero, and a menu must not turn the camera.
    private func forwardMotion(_ slot: Slot, _ m: GCMotion) {
        guard live, !ringOpen else { return }
        #if os(iOS)
        // While the phone-gyro mirror speaks for pad 0, the controller's own motion —
        // necessarily rotation-less, that's the engage condition — stays off the wire:
        // two writers on one pad's motion state would fight, and this accel-only stream
        // would keep stomping the mirror's gyro with zeros.
        if slot.pad == 0, deviceGyro?.isRunning == true { return }
        #endif
        // Every sample goes out, with no rate floor. Angular velocity is a rate the consumer
        // integrates: a dropped sample is rotation lost for good, and the loss is one-signed.

        // Total acceleration in g (gravity + user when split, else the raw vector), negated.
        // Apple reports the gravity vector (flat and face-up reads z = −1); the wire carries
        // proper acceleration like a DualSense report (+1). `rotationRate` needs no flip.
        let ax: Float
        let ay: Float
        let az: Float
        if m.hasGravityAndUserAcceleration {
            ax = -Float(m.gravity.x + m.userAcceleration.x)
            ay = -Float(m.gravity.y + m.userAcceleration.y)
            az = -Float(m.gravity.z + m.userAcceleration.z)
        } else {
            ax = -Float(m.acceleration.x)
            ay = -Float(m.acceleration.y)
            az = -Float(m.acceleration.z)
        }
        let gs = GamepadWire.gyroLSBPerRadS
        let as_ = GamepadWire.accelLSBPerG
        // Into the DualSense report frame: GameController and the pad's own report disagree
        // about which slot is which axis, so GC's x/y/z sent as is would put yaw where the game
        // reads roll. One change of basis (`GamepadWire.appleMotionToWire`) for both planes.
        let g = GamepadWire.appleMotionToWire(
            (Float(m.rotationRate.x), Float(m.rotationRate.y), Float(m.rotationRate.z)))
        let a = GamepadWire.appleMotionToWire((ax, ay, az))
        let gyro = (
            GamepadWire.motionRaw(g.0, scale: gs),
            GamepadWire.motionRaw(g.1, scale: gs),
            GamepadWire.motionRaw(g.2, scale: gs)
        )
        let accel = (
            GamepadWire.motionRaw(a.0, scale: as_),
            GamepadWire.motionRaw(a.1, scale: as_),
            GamepadWire.motionRaw(a.2, scale: as_)
        )
        // Recorded AFTER the frame conversion, deliberately: `flush` replays `lastAccel` beside a
        // zero gyro, so it has to be the vector that actually went on the wire. Stashing the
        // pre-conversion one would park a still pad's gravity in the wrong axis.
        if wire != nil {
            slot.motionSent = true
            slot.lastAccel = accel
        }
        wire?.sendMotion(pad: UInt8(slot.pad), gyro: gyro, accel: accel)
    }

    /// Engage or stand down the phone-gyro mirror: it speaks for pad 0 exactly while a
    /// forwarded controller holds that index but can't rotate for itself — no `GCMotion`,
    /// or a motion object without a rotation rate (gravity-only pads, e.g. an Xbox pad on
    /// iOS), and the host built that pad a backend with a motion plane. It stands down while
    /// the ring owns the pad. Re-evaluated on every reconcile, on suspend/resume and as the ring
    /// opens or closes; `DeviceGyro.stop` parks the host pad's rotation at zero, so standing
    /// down never strands a spin.
    private func updateDeviceGyro() {
        #if os(iOS)
        guard let gyro = deviceGyro else { return }
        let pad0 = slots.first { $0.pad == 0 }
        let wants = live && !ringOpen && pad0 != nil
            && pad0!.controller.motion?.hasRotationRate != true
            && connection.motionReaches(declared: pad0!.pref)
        if wants { gyro.start() } else { gyro.stop() }
        #endif
    }

    /// Unwind everything a slot holds on the wire: button-ups, neutral axes, lifted fingers. The
    /// host's virtual pad returns to rest instead of running with the last state. Synthetic
    /// presses still owed are dropped, so none lands after this. Wire events only (no GC calls)
    /// — safe against an already-removed device. Does NOT close the slot or send GamepadRemove
    /// (that's `closeSlot`).
    private func flush(_ slot: Slot) {
        owed.drop(pad: slot.pad)
        for bit in GamepadWire.allButtons where (slot.buttons | slot.synthetic) & bit != 0 {
            wire?.send(.gamepadButton(bit, down: false, pad: slot.pad))
        }
        slot.buttons = 0
        slot.synthetic = 0
        for (i, v) in slot.axes.enumerated() where v != 0 {
            wire?.send(.gamepadAxis(UInt32(i), value: 0, pad: slot.pad))
            slot.axes[i] = 0
        }
        for (f, active) in slot.fingerActive.enumerated() where active {
            wire?.sendTouchpad(pad: UInt8(slot.pad), finger: UInt8(f), active: false, x: 0, y: 0)
            slot.fingerActive[f] = false
        }
        // Motion is host-side STATE, re-emitted until replaced — a nonzero angular velocity
        // left behind reads as endless rotation. Rest means zero rotation; the last accel is
        // kept so gravity doesn't become free-fall.
        if slot.motionSent {
            slot.motionSent = false
            wire?.sendMotion(pad: UInt8(slot.pad), gyro: (0, 0, 0), accel: slot.lastAccel)
        }
    }

    /// Flush every open slot's held state (app deactivation) — keeps the slots open (GC just stops
    /// delivering; resume re-syncs) and forgets every shortcut press, so no hold fires unseen.
    /// Distinct from `closeAllSlots`, which also sends GamepadRemove and detaches handlers.
    private func releaseAll() {
        for slot in slots {
            resetShortcuts(slot)
            flush(slot)
        }
        scheduleShortcutTick()
    }
}

/// Folds a burst of calls into one `run`, on main behind what main has queued at the first.
///
/// GameController calls a profile's handler once per changed element, each call a block on
/// main: a report that moves both sticks is several, and an 8000 Hz pad tens of thousands a
/// second. A handler that works per call falls behind them, and the queue grows without bound.
/// Every call reads the live profile, so the one `run` reads what the last would have.
@MainActor
final class BurstFold {
    private var queued = false
    private let run: @MainActor () -> Void

    init(_ run: @escaping @MainActor () -> Void) { self.run = run }

    func call() {
        guard !queued else { return }
        queued = true
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.queued = false
                self.run()
            }
        }
    }
}

/// Synthetic pad presses and releases not yet sent, in send order (pf-client-core's
/// `synthetic` queue). A pad's new events queue behind what it still owes, so a release never
/// overtakes the press it lifts: a hold let go inside `tapPress` must not leave its second
/// button down on the host.
struct OwedPresses {
    typealias Instant = ContinuousClock.Instant
    private(set) var events: [(pad: UInt32, bit: UInt32, down: Bool, due: Instant)] = []

    /// When the next event comes due, or nil while nothing is owed.
    var nextDue: Instant? { events.map(\.due).min() }

    /// Queue `new` on `pad`, each `after` seconds past the pad's last owed event (or `now`).
    /// Returns what goes out at once: the events due now on a pad that owes nothing.
    mutating func push(
        _ new: [(bit: UInt32, down: Bool, after: TimeInterval)], pad: UInt32, now: Instant
    ) -> [(bit: UInt32, down: Bool)] {
        let behind = events.last { $0.pad == pad }?.due
        let start = max(now, behind ?? now)
        var atOnce: [(bit: UInt32, down: Bool)] = []
        for e in new {
            if behind == nil, e.after <= 0 {
                atOnce.append((e.bit, e.down))
            } else {
                events.append((pad, e.bit, e.down, start + .seconds(e.after)))
            }
        }
        return atOnce
    }

    /// Remove and return the events due by `now`, in send order.
    mutating func take(dueBy now: Instant) -> [(pad: UInt32, bit: UInt32, down: Bool)] {
        let due = events.filter { $0.due <= now }
        events.removeAll { $0.due <= now }
        return due.map { ($0.pad, $0.bit, $0.down) }
    }

    /// Forget what `pad` is owed: its slot was flushed or closed.
    mutating func drop(pad: UInt32) {
        events.removeAll { $0.pad == pad }
    }
}
