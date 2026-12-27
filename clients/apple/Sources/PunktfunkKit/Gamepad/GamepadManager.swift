// Controller discovery and player numbers, app-lifetime. One GamepadManager (`.shared`) watches
// GCController connect and disconnect from launch, so Settings and the console show live
// controller state without a session. The session components (GamepadCapture, GamepadFeedback)
// follow `forwarded`: every extended controller, each streamed on wire pad index number − 1
// once it has a player number (`PlayerNumbers.swift`). A resting controller has none.
//
// `active` stays the single "primary" pad, the most recently connected extended one, which the
// button legends, the input test and the connect-time controller type read. The menus read every
// controller (`GamepadMenuInput`).
//
// A singleton (not a SwiftUI environment object) because macOS shows Settings in its own
// `Settings{}` scene — there is no common ancestor view to inject from.

import Combine
import Foundation
import GameController
import PunktfunkShared

#if os(visionOS)
private let log = ClientLog(category: "gamepad")
#endif

@MainActor
public final class GamepadManager: ObservableObject {
    public static let shared = GamepadManager()

    /// One detected controller, decorated for the Settings UI.
    public struct DiscoveredController: Identifiable, Equatable {
        /// Stable-ish fingerprint: `vendorName|productCategory` (+ `#n` for twins).
        public let id: String
        /// User-facing name (the vendor string, e.g. "DualSense Wireless Controller").
        public let name: String
        public let productCategory: String
        /// The full extended profile exists — only these are forwardable.
        public let isExtended: Bool
        /// The virtual-pad type a physical match resolves to under `.auto` (`padKind` decides).
        /// `.auto` is never stored here.
        public let kind: PunktfunkConnection.GamepadType
        public let hasLight: Bool
        public let hasHaptics: Bool
        /// This controller has a GYROSCOPE — not merely a `GCMotion`. The distinction is the whole
        /// point: an X-Box pad exposes a `GCMotion` that reports gravity and nothing else, so
        /// `motion != nil` is true for a controller with no angular rate to give. Read
        /// `hasRotationRate`, which is GameController's own answer to the question we mean.
        public let hasMotion: Bool
        public let hasAdaptiveTriggers: Bool
        /// Specifically a DualSense (incl. the Edge — same feedback surface); the controller
        /// tester draws the PlayStation glyph off it.
        public var isDualSense: Bool { kind == .dualSense || kind == .dualSenseEdge }
        /// A PlayStation pad with a touchpad + motion (DualSense family OR DualShock 4); the
        /// Settings controller row draws the PlayStation glyph off it.
        public var hasTouchpadAndMotion: Bool {
            kind == .dualSense || kind == .dualSenseEdge || kind == .dualShock4
        }
        /// Above 0 to 1, nil when the controller has no battery or no reading. GameController's
        /// level defaults to 0, and a DualSense at its emptiest reads 0.05.
        public let batteryLevel: Float?
        public let isCharging: Bool
        public let controller: GCController

        public static func == (l: DiscoveredController, r: DiscoveredController) -> Bool {
            l.id == r.id && l.controller === r.controller
                && l.batteryLevel == r.batteryLevel && l.isCharging == r.isCharging
        }
    }

    /// Every detected controller, in connect order (Settings lists these).
    @Published public internal(set) var controllers: [DiscoveredController] = []

    /// The single "primary" controller, the most recently connected extended gamepad; nil when
    /// none qualifies. The Settings / launcher / menu UI and the
    /// connect-time `resolveType` read this; the streaming input path uses `forwarded`.
    @Published public private(set) var active: DiscoveredController?

    /// The controllers forwarded to the host (pf-client-core's `forwarded_ids`): every extended
    /// controller but a Steam Controller 2 the passthrough holds. Republished whenever a number
    /// moves. GamepadCapture opens a slot per numbered entry and GamepadFeedback routes feedback
    /// back to it, each on the index from `padIndex(for:)`.
    @Published public internal(set) var forwarded: [DiscoveredController] = []

    /// The player-number rules' last answer that moved something (`PlayerNumbers.swift`).
    @Published public internal(set) var board = PlayerBoard.empty
    /// Each board that moved or removed a number, before `forwarded` republishes it: a capture
    /// sends the removes it owes before any arrival.
    let boards = PassthroughSubject<PlayerBoard, Never>()
    /// The rules' handle for each counted GameController pad, by controller identity.
    var handles: [ObjectIdentifier: Int32] = [:]
    var nextHandle: Int32 = 1
    /// Handles for pads with no GameController device count down from here.
    var nextExternal: Int32 = -1
    /// When each numbered controller last reached the rules with a press.
    var pressedAt: [Int32: Date] = [:]
    /// The rules' handle for the Steam Controller `Sc2MenuPad` reads, from its attach until it
    /// leaves or a stream's capture claims it (`claimSc2Pad`).
    var sc2Pad: Int32?
    /// A person used that controller in this process, so it does not rest when it comes back.
    var sc2Used = false
    /// The Steam Controller whose claim is being declared to the host.
    var sc2Claiming: Int32?
    /// The card a claim took from each GameController twin, which takes it back afterwards.
    var sc2Lent: [ObjectIdentifier: Int32] = [:]
    /// Streams running in this process. Numbers hold still while any does.
    var streams: Int { sides.streams.count }
    /// Every window's sides and the side each controller is on (`PadSides.swift`).
    public internal(set) var sides = PadSides()
    /// Each move of `sides`, in two halves (`SidesMove`).
    public let sidesMoved = PassthroughSubject<SidesMove, Never>()
    /// The wire pads each side's host keeps for held numbers, as that side's capture keeps them.
    var holding: [UUID: Set<UInt32>] = [:]
    /// The rules have heard the controllers connected when this manager started. Those rest
    /// until their first press.
    var opened = false
    /// A "Use controller" choice stored by an older version (`DefaultsKey.gamepadID`): the first
    /// time its controller connects, the rules place it first, and the key is cleared.
    var pin: String
    /// The lights `syncLights` wrote, by controller identity.
    var lights: [ObjectIdentifier: ShownLight] = [:]
    var consoles = ShownConsoles()
    var appActive = true

    /// The kind of the last controller that was actually attached — persisted under
    /// `DefaultsKey.lastGamepadKind` and deliberately NEVER cleared on disconnect. Button
    /// legends read it (through `GamepadGlyphs`) whenever `active` is nil, so a DualSense user's
    /// ✕/◯ hints don't turn into A/B the moment the pad sleeps. `.auto` = nothing has ever been
    /// seen on this device (⇒ neutral glyphs).
    ///
    /// @Published so the legends re-render when a pad of a different family arrives; the screens
    /// already observe this object for `active`.
    @Published public private(set) var lastKnownKind: PunktfunkConnection.GamepadType

    /// A Steam Controller 2 is delivering state reports to `Sc2MenuPad` — iOS, visionOS and tvOS,
    /// where GameController surfaces no such device and `active` therefore stays nil with the pad
    /// in the user's hands. Published because it is half of `uiPadConnected`; the pad's BUTTONS are
    /// deliberately not published (`sc2MenuState` is polled instead — a 66 Hz @Published would
    /// re-render every observing screen for every report).
    @Published public private(set) var sc2MenuAttached = false

    /// The system refuses this app Bluetooth, so the Steam Controller switch reveals nothing.
    /// Re-read each time a Steam Controller link's radio changes state.
    @Published public private(set) var bluetoothRefused = Sc2BleLink.accessRefused

    /// A controller the gamepad UI can be driven by: an extended GameController pad, or an SC2
    /// only `Sc2MenuPad` can see. What `GamepadUIEnvironment.isActive` wants for
    /// `gamepadConnected` — `active` alone would leave an iOS SC2 owner on the touch UI with a
    /// controller attached, and `GamepadMenuInput` reads the same two sources.
    public var uiPadConnected: Bool { active != nil || sc2MenuAttached }

    private static let lastKindKey = DefaultsKey.lastGamepadKind
    /// Connect order (identity-keyed) — drives both twin de-dup suffixes and auto-pick.
    private var connectOrder: [ObjectIdentifier] = []
    var observers: [NSObjectProtocol] = []

    private init() {
        pin = UserDefaults.standard.string(forKey: DefaultsKey.gamepadID) ?? ""
        // Stored as an Int (what UserDefaults round-trips losslessly) and validated back into a
        // real case: a value written by a NEWER client — a pad family this build has no case for
        // — must fall back to the neutral glyphs, not trap on an invalid raw value.
        lastKnownKind = (UserDefaults.standard.object(forKey: Self.lastKindKey) as? Int)
            .flatMap { UInt32(exactly: $0) }
            .flatMap(PunktfunkConnection.GamepadType.init(rawValue:)) ?? .auto
        observers.append(NotificationCenter.default.addObserver(
            forName: .GCControllerDidConnect, object: nil, queue: .main
        ) { [weak self] n in
            MainActor.assumeIsolated {
                guard let self, let c = n.object as? GCController else { return }
                self.noteConnected(c)
            }
        })
        observers.append(NotificationCenter.default.addObserver(
            forName: .GCControllerDidDisconnect, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.rebuild() }
        })
        openTable()
        for c in GCController.controllers() { connectOrder.append(ObjectIdentifier(c)) }
        rebuild()
        observers.append(NotificationCenter.default.addObserver(
            forName: .sc2BluetoothAccess, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.bluetoothRefused = Sc2BleLink.accessRefused }
        })
        opened = true
        #if !os(macOS)
        // Both switches behind the menu pad live in UserDefaults and only this app writes them,
        // so one notification covers a Settings toggle of either without a call site to forget.
        observers.append(NotificationCenter.default.addObserver(
            forName: UserDefaults.didChangeNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.syncSc2Menu() }
        })
        syncSc2Menu()
        #endif
    }

    /// Re-read battery levels etc. (the notifications only fire on connect/disconnect) —
    /// Settings calls this on appear.
    public func refresh() {
        rebuild()
    }

    /// Scan for nearby wireless controllers while the Settings page is visible.
    public func startDiscovery() {
        GCController.startWirelessControllerDiscovery()
    }

    public func stopDiscovery() {
        GCController.stopWirelessControllerDiscovery()
    }

    /// The kind a controller DECLARES to the host (its `GamepadArrival`) under a side's
    /// "Controller type" `setting` (pf-client-core's `declared_kind`). An explicit setting wins
    /// for every pad: a current host honors the per-pad arrival over the handshake's default
    /// (punktfunk-host's `Pads::set_kind`). `.auto` declares each pad as itself, so a mixed
    /// session (pad 0 a DualSense, pad 1 an Xbox pad) stays honest.
    nonisolated static func declaredKind(
        setting: PunktfunkConnection.GamepadType,
        detected: PunktfunkConnection.GamepadType
    ) -> PunktfunkConnection.GamepadType {
        setting == .auto ? detected : setting
    }

    /// The handshake's default pad for a side's controller-type `setting`: an explicit choice
    /// wins; `.auto` matches the virtual pad to the active physical controller (DualSense →
    /// DualSense, DualShock 4 → DualShock 4, an Xbox pad → Xbox One, anything else → Xbox
    /// 360); no controller at all defers to the host. Each pad's arrival declares the same
    /// setting through its side's `GamepadCapture`.
    public func resolveType(
        setting: PunktfunkConnection.GamepadType
    ) -> PunktfunkConnection.GamepadType {
        guard setting == .auto else { return setting }
        // Refresh from the LIVE controller list first. `active` is otherwise only populated by the
        // async `.GCControllerDidConnect` notification, so at connect time it can still be nil even
        // with a DualSense attached — which would send `.auto` and the host would create an Xbox 360
        // pad. `rebuild()` re-reads `GCController.controllers()` synchronously, closing that race.
        rebuild()
        guard let active else { return .auto }
        return active.kind
    }

    private func noteConnected(_ c: GCController) {
        let key = ObjectIdentifier(c)
        connectOrder.removeAll { $0 == key }
        connectOrder.append(key)
        rebuild()
    }

    /// While the SC2 passthrough owns the physical hardware, its GameController shadow must not
    /// ALSO be forwarded: macOS surfaces a captured Steam Controller 2 / Puck as an ordinary
    /// controller (vendorName "Steam Controller Puck"), and forwarding both
    /// hands the host the same pad twice. Held only while `Sc2Capture` has a claimed wire slot
    /// (`syncShadowSuppression`), never for its lifetime: an SC2 the capture cannot open must
    /// keep the ordinary path rather than be forwarded on neither.
    /// COUNTED, not a flag: a second SC2 the capture never claimed would otherwise be dropped
    /// here as well and forwarded on neither plane.
    var steamController2Claims = 0 {
        didSet { if steamController2Claims != oldValue { rebuild() } }
    }

    /// Until then every SC2 twin is held back, whatever the claim count: a capture about to claim
    /// the pad must beat its twin to the wire, or the host builds the twin as an Xbox pad first.
    private var steamController2HoldUntil = Date.distantPast

    /// Hold every SC2 twin back for `seconds` (`Sc2Capture.holdTwins`). It keeps its card for the
    /// claim. A twin the capture never claims rejoins the ordinary path when the hold ends.
    func holdSteamController2Twins(for seconds: TimeInterval) {
        steamController2HoldUntil = Date().addingTimeInterval(seconds)
        rebuild()
        DispatchQueue.main.asyncAfter(deadline: .now() + seconds + 0.05) { [weak self] in
            MainActor.assumeIsolated { self?.rebuild() }
        }
    }

    /// The Steam Controllers a capture is about to claim: until it does, or the hold ends, the
    /// controllers numbered after them wait (`waitsForSc2`).
    var awaitedSc2: [Int32] {
        let held = steamController2HoldUntil > Date()
            ? gestureClaimedTwins.compactMap { handles[$0] } + [sc2Pad].compactMap { $0 } : []
        return held + [sc2Claiming].compactMap { $0 }
    }

    /// Suppressed twins whose system gestures `reselect` holds; released when they rejoin.
    private var gestureClaimedTwins: Set<ObjectIdentifier> = []

    /// Whether a GameController device is the SC2 family's shadow. Keyed on the measured
    /// vendorName; GameController surfaced no Valve device before the SC2 family, so the prefix
    /// only matches hardware `Sc2Capture` captures.
    static func isSteamController2(_ c: GCController) -> Bool {
        (c.vendorName ?? "").hasPrefix("Steam Controller")
    }

    private func rebuild() {
        let present = GCController.controllers()
        connectOrder.removeAll { key in !present.contains { ObjectIdentifier($0) == key } }
        for c in present where !connectOrder.contains(ObjectIdentifier(c)) {
            connectOrder.append(ObjectIdentifier(c))
            Self.noteSpatial(c)
        }
        // In connect order, fingerprinting twins by their position among same-named pads.
        let ordered = connectOrder.compactMap { key in
            present.first { ObjectIdentifier($0) == key }
        }
        var seen: [String: Int] = [:]
        controllers = ordered.map { c in
            let base = "\(c.vendorName ?? "Controller")|\(c.productCategory)"
            let n = (seen[base] ?? 0) + 1
            seen[base] = n
            return Self.describe(c, id: n == 1 ? base : "\(base)#\(n)")
        }
        reselect()
    }

    /// One hand's controller, as a PlayStation VR2 Sense is on a Vision Pro. A VR stream takes it itself
    /// (`SpatialSystem`), so it is never a gamepad, whatever profile it has.
    private static func isSpatial(_ c: GCController) -> Bool {
        #if os(visionOS)
        c.productCategory == GCProductCategorySpatialController
        #else
        false
        #endif
    }

    /// Its names and elements go to the log, which "Send logs to host" brings back.
    private static func noteSpatial(_ c: GCController) {
        #if os(visionOS)
        guard isSpatial(c) else { return }
        let elements = c.physicalInputProfile.elements.keys.sorted().joined(separator: ",")
        let vendor = c.vendorName ?? "none", battery = c.battery?.batteryLevel ?? -1
        log.info("""
            spatial controller connected vendor=\(vendor) extended=\(c.extendedGamepad != nil) \
            haptics=\(c.haptics != nil) battery=\(battery) elements=\(elements)
            """)
        #endif
    }

    private func reselect() {
        // Suppress at most as many twins as the capture actually holds. They cannot be matched to
        // their captured device from here, so the most recently connected ones are dropped, and a
        // pad beyond the claim count keeps the ordinary path. A hold drops them all, and those
        // still unclaimed keep their cards.
        let twins = controllers.reversed().filter { Self.isSteamController2($0.controller) }
        let unclaimed = steamController2HoldUntil > Date() ? twins.dropFirst(steamController2Claims) : []
        let suppressed = Set((twins.prefix(steamController2Claims) + unclaimed)
            .map { ObjectIdentifier($0.controller) })
        // The passthrough forwards a twin's Steam and share presses, so the OS must not act on
        // them too. `GamepadCapture` claims only forwarded pads; a suppressed twin is claimed here.
        for entry in controllers {
            let key = ObjectIdentifier(entry.controller)
            let claim = suppressed.contains(key)
            guard claim != gestureClaimedTwins.contains(key) else { continue }
            for element in entry.controller.physicalInputProfile.elements.values {
                element.preferredSystemGestureState = claim ? .disabled : .enabled
            }
        }
        gestureClaimedTwins = suppressed
        let candidates = controllers.filter {
            $0.isExtended && !suppressed.contains(ObjectIdentifier($0.controller))
        }
        // The list is in connect order.
        active = candidates.last
        // Remember the family for the legends (see `lastKnownKind`). Only ever WRITTEN, never
        // cleared: `active` going nil is precisely the moment the memory has to survive, and a
        // pad whose `kind` is genuinely unknown never becomes active in the first place.
        if let active, active.kind != lastKnownKind {
            lastKnownKind = active.kind
            UserDefaults.standard.set(Int(active.kind.rawValue), forKey: Self.lastKindKey)
        }
        // The rules hear connects and drops before `forwarded` moves: @Published emits in
        // `willSet`, and the captures read `padIndex(for:)` from the board as it lands.
        count(candidates + unclaimed.filter(\.isExtended))
        forwarded = candidates
        syncLights()
    }

    // MARK: - Steam Controller 2 (menu)

    /// The SC2 reader — see `Sc2MenuPad`. On iOS, visionOS and tvOS it lives as long as the
    /// switches below say something could use it; on macOS only while the input test is up. Nil
    /// otherwise, so the radio and its permission prompt cost nothing by default.
    private var sc2Menu: Sc2MenuPad?
    /// The streaming `Sc2Capture` that holds the physical pad (`holdSc2Hardware`). Published
    /// because the console's legend names its pad, and a hold can end with no claim to drop.
    @Published private var sc2Hold: Sc2Hold?

    struct Sc2Hold {
        let side: UUID
        /// The Steam Controller it has. Until the first claim, which can take over a second or
        /// never come, it is the one the menus had. Nil with none, and in a window that was split
        /// as the stream started: its sides claim no new controller.
        var kind: PunktfunkConnection.GamepadType?

        func kind(on side: UUID) -> PunktfunkConnection.GamepadType? {
            side == self.side ? kind : nil
        }
    }

    #if os(macOS)
    /// The console's input test is up (`readSc2ForTest`).
    private var sc2TestWanted = false
    #endif

    /// The live SC2 state for `GamepadMenuInput`'s poll and the input test — nil whenever no
    /// pad is delivering. Polled rather than published: see `sc2MenuAttached`.
    var sc2MenuState: Sc2Device.State? { sc2Menu?.snapshot }

    /// The console's input test is up (`true`) or gone. On macOS that is the reader's whole life,
    /// and only with the SC2 passthrough switch on, the opt-in that pays for its prompts. iOS,
    /// visionOS and tvOS already run theirs for the menus.
    public func readSc2ForTest(_ on: Bool) {
        #if os(macOS)
        sc2TestWanted = on
        syncSc2Menu()
        #endif
    }

    /// The delivering reader's kind — a 2015 pad or an SC2 — which the input test draws.
    var sc2ReaderKind: PunktfunkConnection.GamepadType? {
        guard let pad = sc2Menu, pad.snapshot != nil else { return nil }
        return pad.isClassic ? .steamController : .steamController2
    }

    /// The menu pad's kind for the console's Controllers card — a 2015 pad or an SC2 — nil on
    /// macOS, and while no pad delivers. GameController never lists this device, so the card and,
    /// until a stream captures it, the legend's glyph family come from here alone.
    public var sc2MenuKind: PunktfunkConnection.GamepadType? {
        #if !os(macOS)
        guard sc2MenuAttached, let pad = sc2Menu else { return nil }
        return pad.isClassic ? .steamController : .steamController2
        #else
        return nil
        #endif
    }

    /// The streaming `Sc2Capture` on `side` is taking the pad, or (nil) handing it back. Two
    /// readers of one pad would double-feed it, so the reader stands down for the stream and
    /// re-acquires after it.
    func holdSc2Hardware(for side: UUID?) {
        guard side != sc2Hold?.side else { return }
        if side == nil { dropSc2Pad() } // the stream never claimed it
        let twin = controllers.contains { Self.isSteamController2($0.controller) }
        let kind = sc2MenuKind ?? (twin ? .steamController2 : nil)
        sc2Hold = side.map { Sc2Hold(side: $0, kind: sides.newcomersLand(on: $0) ? kind : nil) }
        syncSc2Menu()
    }

    /// The `Sc2Capture` that holds the hardware has claimed `count` pads and declared them.
    /// `kind` is the type of one of them, nil with none.
    func claimSc2(_ count: Int, kind: PunktfunkConnection.GamepadType?) {
        sc2Hold?.kind = kind
        steamController2Claims = count
        guard sc2Claiming != nil else { return }
        sc2Claiming = nil
        publishNumbers() // the controllers numbered after it open now
    }

    /// The menus' Steam Controller joins the rules while it is attached and no stream runs, at
    /// rest until its first press. A stream that captures it keeps the card for the claim.
    func countSc2Pad() {
        guard sc2Hold == nil else { return }
        guard sc2MenuAttached, streams == 0, let kind = sc2MenuKind else { return dropSc2Pad() }
        guard sc2Pad == nil else { return }
        sc2Pad = connectExternal(key: Self.sc2Key(kind), atStart: !sc2Used)
        publishNumbers()
    }

    private func dropSc2Pad() {
        guard let pad = sc2Pad else { return }
        sc2Pad = nil
        releaseExternalPad(pad)
        publishNumbers()
    }

    /// The remembered order knows a Steam Controller by its kind.
    static func sc2Key(_ kind: PunktfunkConnection.GamepadType) -> String { "sc2:\(kind.rawValue)" }

    /// A capture claims a Steam Controller of `kind`, which goes on under the card it has: the
    /// one the menus read or, on a Mac, its GameController twin's. That twin closes its slot
    /// first. With no card it joins the rules here. Its handle and wire index, nil when every
    /// number is taken. The capture declares the pad, then calls `claimSc2`; at the end it lowers
    /// that count before it releases the handle, so that the twin has its card back.
    func claimSc2Pad(_ kind: PunktfunkConnection.GamepadType) -> (handle: Int32, index: UInt32)? {
        let twin = controllers.last { Self.isSteamController2($0.controller) && handle(for: $0) != nil }
        guard let pad = sc2Pad ?? twin.flatMap(handle(for:)) else {
            return reserveExternalPad(key: Self.sc2Key(kind))
        }
        (sc2Claiming, sc2Used) = (pad, true)
        if sc2Pad != nil {
            sc2Pad = nil
        } else if let twin {
            sc2Lent[ObjectIdentifier(twin.controller)] = handles.removeValue(
                forKey: ObjectIdentifier(twin.controller))
            steamController2Claims += 1
        }
        // In use, like any claimed pad, though nobody pressed it in the menus.
        guard let index = feed(["event": "pressed", "pad": pad, "in_game": false]).index(pad) else {
            releaseExternalPad(pad)
            return nil
        }
        return (pad, index)
    }

    /// The Steam Controller the stream on `side` captured, which closes the console's launch hold
    /// over that stream. Until the first claim, the one the menus had.
    public func capturedSc2Kind(on side: UUID) -> PunktfunkConnection.GamepadType? {
        sc2Hold?.kind(on: side)
    }

    /// The card of the Steam Controller the menus read, while the rules count it.
    public var sc2Card: PlayerBoard.Card? { sc2Pad.flatMap(board.card) }

    /// Start or stop the reader from what decides whether anything could use it: the SC2
    /// passthrough opt-in, which is what pays for its prompts, then the gamepad UI switch (iOS,
    /// visionOS, tvOS) or the input test (macOS), and `holdSc2Hardware`. Runs on every defaults
    /// write, so it stays an idempotent compare.
    private func syncSc2Menu() {
        let defaults = UserDefaults.standard
        #if os(macOS)
        let user = sc2TestWanted
        #else
        // `gamepadUIEnabled` defaults to ON, which `bool(forKey:)` alone cannot express.
        let user = (defaults.object(forKey: DefaultsKey.gamepadUIEnabled) as? Bool) ?? true
        #endif
        let wanted = defaults.bool(forKey: DefaultsKey.sc2Capture) && user && sc2Hold == nil
        guard wanted != (sc2Menu != nil) else { return }
        guard wanted else {
            sc2Menu?.stop()
            sc2Menu = nil
            sc2MenuAttached = false
            countSc2Pad()
            return
        }
        let pad = Sc2MenuPad()
        // A test reader is not a menu pad: it drives no menu.
        #if !os(macOS)
        pad.onAttachChange = { [weak self] attached in
            self?.sc2MenuAttached = attached
            self?.countSc2Pad()
        }
        #endif
        pad.start()
        sc2Menu = pad
    }

    private static func describe(_ c: GCController, id: String) -> DiscoveredController {
        let extended = c.extendedGamepad
        var kind = padKind(extended, productCategory: c.productCategory)
        // GameController gives a Razer Kishi no class of its own; its name says which one it is.
        if kind == .xbox360, extended != nil, let named = padKind(name: c.vendorName ?? "") {
            kind = named
        }
        let battery = inventsBattery(name: c.vendorName, kind: kind) ? nil : c.battery
        return DiscoveredController(
            id: id,
            name: c.vendorName ?? c.productCategory,
            productCategory: c.productCategory,
            isExtended: extended != nil && !isSpatial(c),
            kind: kind,
            hasLight: c.light != nil,
            hasHaptics: c.haptics != nil,
            // `hasRotationRate`, not `motion != nil` — see the property. The settings row shows a
            // gyroscope badge off this, and promising a gyro an X-Box pad does not have is the
            // same lie as streaming its non-existent rotation to the host.
            hasMotion: c.motion?.hasRotationRate ?? false,
            // GCDualSenseGamepad's triggers are GCDualSenseAdaptiveTrigger by declaration (the
            // Edge included); the DualShock 4 has none.
            hasAdaptiveTriggers: kind == .dualSense || kind == .dualSenseEdge,
            batteryLevel: battery.flatMap { $0.batteryLevel > 0 ? $0.batteryLevel : nil },
            isCharging: battery?.batteryState == .charging,
            controller: c)
    }

    /// A wired GameSir G8 has no battery. It poses as a DualSense and reports 100 %, then 5 % and
    /// charging, which a real DualSense on a cable can report too, so its name decides. The G8+
    /// with a battery poses as a DualShock 4.
    nonisolated static func inventsBattery(
        name: String?, kind: PunktfunkConnection.GamepadType
    ) -> Bool {
        name == "GameSir-G8" && kind == .dualSense
    }

    /// Resolve a physical controller's matching virtual-pad type from its GameController
    /// subclass (+ the product-category string where the subclass is shared). Detection order
    /// (all are `: GCExtendedGamepad`): DualSense family first (the Edge is a
    /// `GCDualSenseGamepad` too — its distinct product category splits it out), then
    /// DualShock 4, any Xbox pad, then Nintendo Switch pads by category (GameController has no
    /// dedicated subclass for them). A non-extended / absent profile falls back to `.xbox360`
    /// (it's never forwarded anyway).
    nonisolated static func padKind(
        _ extended: GCExtendedGamepad?,
        productCategory: String
    ) -> PunktfunkConnection.GamepadType {
        guard let extended else { return .xbox360 }
        let category = productCategory.lowercased()
        // Deployment floor (macOS 14 / iOS 17 / tvOS 17) clears every introduction version
        // here, so no `@available` guard is needed — matching the unguarded
        // `GCDualSenseGamepad` use elsewhere in the package.
        if extended is GCDualSenseGamepad {
            return category.contains("edge") ? .dualSenseEdge : .dualSense
        }
        if extended is GCDualShockGamepad { return .dualShock4 }
        if extended is GCXboxGamepad { return .xboxOne }
        // Single Joy-Cons ("Joy-Con (L)" / "(R)") stay on the Xbox 360 fallback — half a pad.
        // GameController names no Switch 2 pad.
        if category.contains("switch pro") { return .switchPro }
        if category.contains("joy-con (l/r)") { return .joyConPair }
        return .xbox360
    }

    /// A Razer Kishi's kind by the name it gives itself; nil when the name is no Kishi this table
    /// knows. punktfunk-core's `config::pad_kind_for_name`, letter for letter: ASCII case is
    /// ignored, and the longer model name is tried first, so "V3 Pro XL" is a V3 Pro.
    nonisolated static func padKind(name: String) -> PunktfunkConnection.GamepadType? {
        let scalars = name.unicodeScalars.map { scalar -> Unicode.Scalar in
            ("A"..."Z").contains(scalar) ? Unicode.Scalar(scalar.value + 32)! : scalar
        }
        let lower = String(String.UnicodeScalarView(scalars))
        guard lower.contains("kishi") else { return nil }
        let models: [(String, PunktfunkConnection.GamepadType)] = [
            ("v3 pro", .razerKishiV3Pro), ("v3", .razerKishiV3),
            ("ultra", .razerKishiUltra), ("v2", .razerKishiV2),
        ]
        return models.first { lower.contains($0.0) }?.1
    }
}
