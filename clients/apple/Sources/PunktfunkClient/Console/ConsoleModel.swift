// The service side of the console: this app's stores pushed in, and what the shell raises
// turned back into the calls the gamepad shell already made. The Kotlin twin is
// `SkiaConsole.kt`; the JSON both write is `ConsoleJSON`.
//
// Everything here runs on the main actor, which is also the console's own thread: the display
// link calls `consoleDidDrawFrame` there, and that is where events and commands are drained.

import Combine
import Foundation
import GameController
import Metal
import PunktfunkKit
import PunktfunkShared
import SwiftUI

@MainActor
final class ConsoleModel: ObservableObject, ConsoleViewDelegate {
    /// What the console asks the app to do: connect, launch, wake, pair.
    struct Actions {
        /// The trailing choice is the profile the console's picker chose, and what opens it.
        var connect: (StoredHost, PresetSelection, ConnectFlow.ProfileChoice) -> Void
        var connectDiscovered: (DiscoveredHost) -> Void
        var launchTitle: (LibraryTarget, String, ConnectFlow.ProfileChoice) -> Void
        var connectShelf: (LibraryTarget) -> Void
        /// Makes this device a controller for the host: a pad session, as this profile.
        var useAsController: (StoredHost, ConnectFlow.ProfileChoice) -> Void
        var wakeOnly: (StoredHost) -> Void
        var cancelConnect: () -> Void
        var showStream: () -> Void
        /// The console's launch hold went up (`true`) or let go.
        var holding: (Bool) -> Void
        var paired: (StoredHost, PairedHost) -> Void
        /// The shell asked to quit, or the pad's Back found it at its root. Only a Mac acts on it.
        var quit: () -> Void
    }

    let bridge: ConsoleBridge
    let device: MTLDevice
    let queue: MTLCommandQueue

    let store: HostStore
    let discovery: HostDiscovery
    let presets: PresetStore
    let power: HostPowerStore
    let screens = HostScreenStore.shared
    let nowPlaying: NowPlayingStore
    let waker: HostWaker
    /// The side this console draws.
    let side: UUID
    let actions: Actions
    /// The pairing ceremony the console's PIN screen drives.
    let ceremony = PairCeremony()
    /// The request access whose answer the Pair screen waits on; a later pairing of either
    /// kind supersedes it.
    var accessRequest = UUID()
    private let pads = GamepadMenuInput(manager: .shared)
    private let haptics = MenuHaptics(manager: .shared)
    /// A console field the system keyboard is typing into (Apple TV). The pad rests meanwhile:
    /// on a TV it drives the keyboard through the focus engine.
    @Published var systemEntry: SystemEntry? {
        didSet {
            guard (systemEntry == nil) != (oldValue == nil) else { return }
            if systemEntry == nil { pads.start() } else { pads.stop() }
        }
    }
    /// The field the console named just before it raised `editing`.
    private var openedField: SystemEntry?
    /// Sends the pad's reading while the console's input test is up; the menu poller rests.
    private var padTestTimer: Timer?
    /// The launch hold as last reported through `actions.holding`.
    private var holding = false
    /// The window's sides, where the device offers more than one (`join`).
    private weak var sides: WindowSides?

    struct SystemEntry: Identifiable, Equatable {
        let id = UUID()
        let label: String
        let text: String
        let digits: Bool
    }

    /// Open prompts by id, each with what its answer does.
    private var prompts: [String: (Int?) -> Void] = [:]
    private var watching: [AnyCancellable] = []
    /// The shelf the console has open, so a fetch knows whose catalog it is filling.
    private var shelf: StoredHost?
    var fetching: Task<Void, Never>?
    /// Bumped by each list fetch. A running-titles answer from before it is another host's.
    var fetchSerial = 0
    /// The last `FetchLibrary`'s host and `req`: that shelf's list and phase go up under it.
    var fetchReq: (fp: String, req: Any) = ("", ConsoleJSON.unasked)
    /// The console's `Wake` in flight: the row it woke and its `req`.
    var wakeReq: (key: String, req: Any)?
    /// What the Pair screen the app last raised (`pair`) says of its host: the console hands back
    /// only the name.
    private(set) var pairPins: HostPins?
    /// The pad session the console asked for. It outlives a failed dial until `failed` said why.
    var pad: ConsolePadSession?
    /// The posters of the last list fetch; a new fetch cancels it.
    var artTask: Task<Void, Never>?
    /// Titles the current list fetch already has a poster for.
    var artShown = Set<String>()
    /// Where the open shelf's picture asks are fetched from, and each title's art by its id.
    var shelfArt: (loader: LibraryArtLoader, titles: [String: Artwork])?
    /// The titles the last hidden list held: a title shown again joins the cached catalog as
    /// that list had it.
    var hiddenSeen: [GameEntry] = []

    init?(entry: StoredHost?, stream: Bool, pin: StreamPreset?, store: HostStore,
          discovery: HostDiscovery, presets: PresetStore, power: HostPowerStore,
          nowPlaying: NowPlayingStore, waker: HostWaker, side: UUID, actions: Actions) {
        guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue(),
            let bridge = ConsoleBridge(
                options: Self.options(
                    entry: entry, stream: stream, pin: pin, presets: presets.presets,
                    hosts: store.hosts),
                device: device, queue: queue)
        else { return nil }
        self.device = device
        self.queue = queue
        self.bridge = bridge
        self.store = store
        self.discovery = discovery
        self.presets = presets
        self.power = power
        self.nowPlaying = nowPlaying
        self.waker = waker
        self.side = side
        self.actions = actions
        self.shelf = entry
        wirePads()
    }

    // MARK: - lifecycle

    /// The console is on screen: push what it starts from and follow the stores.
    func attach() {
        pushHosts()
        pushPresets()
        pushKnownHosts()
        bridge.push(.settings, ConsoleJSON.string(Self.settings(store.hosts)))
        discovery.start()
        pads.start()
        GamepadManager.shared.consoleShowing(true, by: self)
        for object in [store.objectWillChange, presets.objectWillChange, power.objectWillChange,
                       screens.objectWillChange, nowPlaying.objectWillChange,
                       discovery.objectWillChange] {
            watching.append(
                object.receive(on: RunLoop.main).sink { [weak self] _ in
                    self?.pushHosts()
                })
        }
        watching.append(
            store.objectWillChange.receive(on: RunLoop.main).sink { [weak self] _ in
                self?.pushKnownHosts()
            })
        watching.append(
            presets.objectWillChange.receive(on: RunLoop.main).sink { [weak self] _ in
                self?.pushPresets()
            })
        pushPads()
        #if canImport(UIKit)
        watching.append(
            NotificationCenter.default
                .publisher(for: UIApplication.didEnterBackgroundNotification)
                .sink { [weak self] _ in self?.haptics.stop() })
        #endif
        watching.append(
            GamepadManager.shared.objectWillChange.receive(on: RunLoop.main).sink { [weak self] _ in
                self?.pushPads()
            })
        let plugs: [Notification.Name] = [
            .GCKeyboardDidConnect, .GCKeyboardDidDisconnect, .GCMouseDidConnect,
            .GCMouseDidDisconnect, .GCControllerDidConnect, .GCControllerDidDisconnect,
        ]
        for name in plugs {
            watching.append(
                NotificationCenter.default.publisher(for: name).receive(on: RunLoop.main)
                    .sink { [weak self] _ in self?.pushPads() })
        }
    }

    func detach() {
        // A console off screen holds nothing.
        report(holding: false)
        watching.removeAll()
        padTest(false)
        pads.stop()
        GamepadManager.shared.consoleShowing(false, by: self)
        haptics.stop()
        fetching?.cancel()
        // The touch UI runs its own browse; two subscribers would keep the radio up between them.
        discovery.stop()
    }

    /// Re-root the console on a shelf — a deep link, the shelf a game was launched from, or the
    /// start screen's stream.
    func navigate(to shelf: LibraryTarget, pin: StreamPreset?) {
        bridge.push(
            .navigate,
            ConsoleJSON.entry(
                shelf.host, pin: pin, presets: presets.presets, stream: shelf.stream))
    }

    /// Open the console's Pair screen for `host`: a pairing the app was asked for elsewhere.
    /// `pins` are what a request for access must be answered as; without them it offers the PIN.
    func pair(_ host: StoredHost, pins: HostPins? = nil) {
        pairPins = pins
        bridge.push(
            .navigate, ConsoleJSON.pairEntry(host, pins: pins, presets: presets.presets))
    }

    /// Ask in the console instead of a system alert a pad cannot answer. `answer` gets the
    /// chosen index, or nil for Back.
    func prompt(
        id: String, title: String, message: String, choices: [String],
        answer: @escaping (Int?) -> Void
    ) {
        prompts[id] = answer
        bridge.push(.prompt, ConsoleJSON.prompt(id: id, title: title, message: message, choices: choices))
    }

    func answerPrompt(id: String, choice: Int?) {
        prompts.removeValue(forKey: id)?(choice)
    }

    /// Where the session the console asked for stands, so the takeover can narrate it.
    func session(_ phase: ConsoleBridge.Phase, message: String = "") {
        bridge.phase(phase, message: message)
    }

    func firstPicture() { bridge.push(.firstPicture, "true") }

    /// The code the host's operator sees this device as. The console shows the last one pushed on
    /// every approval wait, so it goes out before the wait does.
    func show(deviceCode: String) {
        bridge.push(.deviceCode, ConsoleJSON.string(deviceCode))
    }

    /// The host holds the dial for its operator, who sees this device as `code`.
    func awaitingApproval(code: String) {
        show(deviceCode: code)
        guard let pad else { return session(.awaitingApproval) }
        bridge.push(.padSession, pad.push(.connecting, approval: true))
    }

    /// Why the dial failed. A launch says it on its card. A pad session's card goes, and the
    /// console says it as a notice. `pairs`: the host to pair again with, whose Pair screen opens
    /// under the message.
    func failed(_ message: String, pairs host: StoredHost? = nil) {
        if let pad {
            bridge.push(.padSession, pad.push(.idle))
            self.pad = nil
            notice(message)
        } else if host != nil {
            bridge.push(.dialEnd, ConsoleJSON.dialRefused("pair-again", said: message))
        } else {
            session(.failed, message: message)
        }
        // The console opens it only for a dial it raised itself; a link's or a shelf's lands here.
        if let host { pair(host) }
    }

    /// Tells the console how its pad session goes. `app`'s phase is heard here and not by a view:
    /// the update that puts the live session on screen takes the console off it.
    func follow(_ app: SessionModel) {
        watching.append(
            app.phases.sink { [weak self, weak app] phase in
                guard let self, let pad else { return }
                bridge.push(.padSession, pad.push(phase, leave: app?.padLeaveHint))
            })
    }

    // MARK: - ConsoleViewDelegate

    func consoleDidDrawFrame() {
        while let raw = bridge.nextEvent() { handle(event: raw) }
        drainCommands()
        answerPictureAsks()
        report(holding: bridge.holdsLaunch)
        followMap()
    }

    /// This console's window has `sides`: it reads only its own side's controllers, and ☰ opens
    /// the map.
    func join(_ sides: WindowSides) {
        guard sides.bridge != nil else { return }
        self.sides = sides
        pads.side = side
        sides.console(self, on: side)
    }

    /// What the map asked, carried out on the window's sides. An open map hears only who it is
    /// open for: one controller, or for the keyboard any controller's Back and no other press.
    private func followMap() {
        guard let sides, let shared = sides.bridge else { return }
        if let board = bridge.takeMap(shared) { sides.apply(board) }
        let who = bridge.mapWho
        let only: Set<Int32>? = if case .pad(let pad) = who { [pad] } else { nil }
        if pads.only != only { pads.only = only }
        pads.backAlone = who == .keyboard
    }

    private func report(holding now: Bool) {
        guard now != holding else { return }
        holding = now
        actions.holding(now)
    }

    func consoleDidRequestQuit() { actions.quit() }

    // MARK: - what the app pushes

    /// The settings document with each saved host's favorites under `favorites.<fp>`, where
    /// the console reads them; `LibraryFavorites` keeps them by host record.
    private static func settings(_ hosts: [StoredHost]) -> [String: Any] {
        var doc = ConsoleSettings.document()
        for host in hosts {
            guard let fp = host.pinnedSHA256?.map({ String(format: "%02x", $0) }).joined()
            else { continue }
            let ids = LibraryFavorites.shared.ids(for: host.id.uuidString)
            doc["favorites.\(fp)"] = ids.isEmpty ? nil : ids
        }
        return doc
    }

    /// The console saved favorites: back into `LibraryFavorites`, by record.
    private func applyFavorites(_ doc: [String: Any]) {
        for host in store.hosts {
            guard let fp = host.pinnedSHA256?.map({ String(format: "%02x", $0) }).joined()
            else { continue }
            let ids = doc["favorites.\(fp)"] as? [String] ?? []
            LibraryFavorites.shared.set(ids, host: host.id.uuidString)
        }
    }

    static func options(
        entry: StoredHost?, stream: Bool, pin: StreamPreset?, presets: [StreamPreset],
        hosts: [StoredHost]
    ) -> String {
        var options: [String: Any] = [
            "device_name": DeviceName.current,
            "version": ClientLogRing.appVersion,
            // The console speaks the first of these it ships.
            "languages": Locale.preferredLanguages,
            "gpu_cache_bytes": gpuCacheBytes,
            // Every Apple platform keeps an interface to fall back to, so the console's own
            // off switch always has somewhere to land.
            "fallback_ui": true,
            "tv": isTV,
            "spatial": isVision,
            // tvOS types through its own keyboard, where iPhone typing and dictation live.
            "system_keyboard": isTV,
            "av1_ok": AV1.hardwareDecodeSupported,
            // This app answers `FetchProfiles` and `SetProfile`.
            "profiles": true,
            // Each `Launch` takes the password the console's prompt typed, and a `ProfileLocked`
            // close goes back to that prompt.
            "prompts_unlock": true,
            // This app answers `SetHidden` and `FetchHidden`.
            "hides": true,
            "pyrowave_ok": MetalWaveletDecoder.supported,
            "settings": settings(hosts),
            "presets": presets.map { ["id": $0.id, "name": $0.name, "overrides": [:] as [String: Any]] },
        ]
        if let screen = screenSize {
            options["screen"] = [screen.0, screen.1]
            options["safe_area"] = [screen.0, screen.1]
        }
        if let entry,
            let data = ConsoleJSON.entry(entry, pin: pin, presets: presets, stream: stream)
            .data(using: .utf8),
            let row = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        {
            options["entry"] = row
        }
        return ConsoleJSON.string(options)
    }

    private static var isTV: Bool {
        #if os(tvOS)
        return true
        #else
        return false
        #endif
    }

    private static var isVision: Bool {
        #if os(visionOS)
        return true
        #else
        return false
        #endif
    }

    /// Skia's budget for posters and glyph atlases. A share of this device's memory, floored
    /// so a TV still holds a shelf and capped so a Mac does not hoard.
    private static var gpuCacheBytes: Int {
        let share = Int(ProcessInfo.processInfo.physicalMemory / 32)
        return min(max(share, 64 << 20), 256 << 20)
    }

    /// This device's panel and its safe area, landscape, for the Aspect row. A Mac's or a Vision
    /// Pro's window is not a panel, and a TV's is standard, so none of them sends one.
    private static var screenSize: (Int, Int)? {
        #if os(iOS)
        let mode = NativeDisplay.mode
        return (mode.width, mode.height)
        #else
        return nil
        #endif
    }

    func pushHosts() {
        var running: [String: String] = [:]
        var resume: [String: RunningGame] = [:]
        var actions: [String: [HostAction]] = [:]
        var offered: [String: DisplayTargets] = [:]
        for host in store.hosts {
            guard let fp = host.pinnedSHA256?.map({ String(format: "%02x", $0) }).joined()
            else { continue }
            if let title = nowPlaying.title(for: host) { running[fp] = title }
            resume[fp] = nowPlaying.resume(on: host)
            let list = power.actions(for: host)
            if !list.isEmpty { actions[fp] = list }
            offered[fp] = screens.targets(for: host)
        }
        let autoWake = UserDefaults.standard.object(forKey: DefaultsKey.autoWake) as? Bool
            ?? SettingDefault.autoWake
        bridge.push(
            .hosts,
            ConsoleJSON.hostRows(
                saved: store.hosts, discovered: discovery.hosts, online: store.probedOnline,
                presets: presets.presets, autoWake: autoWake, actions: actions, running: running,
                resume: resume, screens: offered, asked: store.probedAsked))
    }

    private func pushPresets() { bridge.push(.presets, ConsoleJSON.presets(presets.presets)) }

    /// The connected pads, for the Players tab and the legend's chip: each with its player number
    /// and marks, then the held numbers' cards.
    private func pushPads() {
        let m = GamepadManager.shared
        let forwarded = Set(m.forwarded.map(\.id))
        let pad = { (c: GamepadManager.DiscoveredController) in
            var p = ConsoleJSON.Pad(c, forwarded: forwarded.contains(c.id))
            if let card = m.card(for: c) { Self.number(&p, card) }
            return p
        }
        var pads = m.controllers.map(pad)
        var active = m.active.map(pad)
        for card in m.board.controllers where card.pad == nil {
            var held = ConsoleJSON.Pad(
                name: card.name, key: "", pref: 0, detail: "", forwarded: true, rumble: false,
                battery: nil, charging: false)
            Self.number(&held, card)
            pads.append(held)
        }
        // A Bluetooth Steam Controller on iOS or tvOS never reaches GameController: `Sc2MenuPad`
        // reads it, so its card and, with no other pad, the legend's glyphs come from here.
        if let kind = m.sc2MenuKind {
            var sc2 = ConsoleJSON.Pad(
                name: kind.padName, key: "sc2-ble", pref: kind.rawValue, detail: "Bluetooth",
                forwarded: true, rumble: false, battery: nil, charging: false)
            sc2.id = ConsoleJSON.sc2BlePad
            if let card = m.sc2Card { Self.number(&sc2, card) }
            pads.append(sc2)
            if active == nil { active = sc2 }
        }
        var others: [(name: String, kind: String)] = []
        if let keyboard = GCKeyboard.coalesced {
            others.append((keyboard.vendorName ?? "Keyboard", "keyboard"))
        }
        others += GCMouse.mice().map { ($0.vendorName ?? "Mouse", "mouse") }
        // A controller with no extended profile is a remote: the Siri Remote on a TV.
        others += GCController.controllers()
            .filter { $0.extendedGamepad == nil && $0.microGamepad != nil }
            .map { ($0.vendorName ?? "Remote", "remote") }
        bridge.push(
            .pads,
            ConsoleJSON.pads(
                pads, active: active, captured: m.capturedSc2Kind(on: side), others: others,
                waitsOn: m.board.waitsOn, bluetoothOff: m.bluetoothRefused))
    }

    private static func number(_ pad: inout ConsoleJSON.Pad, _ card: PlayerBoard.Card) {
        pad.id = card.id
        pad.number = card.number
        pad.placed = card.placed
        pad.acting = card.acting
        pad.held = card.held
        pad.leftOut = card.leftOut == true
    }

    /// The console's input test is up (`true`) or gone. While up, every button and axis of the
    /// controller with card `pad`, or of the active one, goes to the console at 30 Hz, and no pad
    /// moves a menu. A Mac reads an SC2 for as long, which GameController shows without grips and
    /// trackpads.
    func padTest(_ on: Bool, pad card: String? = nil) {
        let pad = card.flatMap { $0.isEmpty ? nil : $0 } // a pad with no card
        padTestTimer?.invalidate()
        padTestTimer = nil
        GamepadManager.shared.readSc2ForTest(on)
        guard on else {
            if systemEntry == nil { pads.start() }
            return
        }
        pads.stop()
        let timer = Timer(timeInterval: 1.0 / 30.0, repeats: true) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                self.bridge.push(
                    .padTest, ConsoleJSON.padTest(pad: pad, leave: self.pads.backHeld, .shared))
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        padTestTimer = timer
    }

    private func pushKnownHosts() {
        bridge.push(.knownHosts, ConsoleJSON.knownHosts(store.hosts))
    }

    func notice(_ text: String) { bridge.push(.notice, ConsoleJSON.string(text)) }

    // MARK: - input

    /// The pad drives the console through `GamepadMenuInput`'s poller: GameController's handlers
    /// do not fire on device outside a stream (its header).
    private func wirePads() {
        pads.onMove = { [weak self] (direction: GamepadMenuInput.Direction) in
            let event: ConsoleBridge.Menu =
                switch direction {
                case .up: .up
                case .down: .down
                case .left: .left
                case .right: .right
                }
            self?.fromPad(event)
        }
        pads.onConfirm = { [weak self] in self?.fromPad(.confirm) }
        pads.onSecondary = { [weak self] in self?.fromPad(.secondary) }
        pads.onTertiary = { [weak self] in self?.fromPad(.tertiary) }
        pads.onBack = { [weak self] in
            guard let self else { return }
            // `false` = the shell is at its root. ConsoleView keeps the pad's B from tvOS.
            if !fromPad(.back) { actions.quit() }
        }
        pads.onShoulder = { [weak self] forward in
            self?.fromPad(forward ? .jumpForward : .jumpBack)
        }
        pads.onView = { [weak self] in self?.fromPad(.view) }
        pads.onTrigger = { [weak self] forward in
            self?.fromPad(forward ? .pageForward : .pageBack)
        }
        // In a window with sides ☰ opens their map for that controller.
        pads.onMenu = { [weak self] pad in
            guard let self else { return }
            if let shared = sides?.bridge {
                bridge.openMap(shared, for: .pad(pad))
            } else {
                _ = bridge.menu(.menu, from: .pad)
            }
        }
    }

    /// A press on a controller the covered stream holds, on wire pad `pad`, which `pads` does not
    /// read. The launch hold answers A and B alone. A map open over it takes the D-pad, A, B and X
    /// of the controller it is open for, and another's only once that one left (`MapWho.ignores`).
    func nav(_ press: RingNav, pad: UInt32) {
        let who = bridge.mapWho
        guard let event = press.mapEvent,
            !who.ignores(press: pad, on: GamepadManager.shared.board, back: event == .back),
            who != .none || event == .confirm || event == .back
        else { return }
        fromPad(event)
    }

    @discardableResult
    private func fromPad(_ event: ConsoleBridge.Menu) -> Bool {
        bridge.menu(event, from: .pad)
    }

    // MARK: - what the console raises

    private func handle(event raw: String) {
        guard let data = raw.data(using: .utf8),
            let event = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return }
        if let settings = event["settings"] as? [String: Any] {
            ConsoleSettings.apply(settings)
            applyFavorites(settings)
            // The rows carry Auto-wake, which the save may have changed.
            pushHosts()
        } else if let text = event["announce"] as? String {
            announce(text)
        } else if let action = event["action"] {
            handle(action: action)
        } else if let feel = event["feel"] as? [String: Any] {
            if let feel = MenuFeel(feel) { haptics.play(feel, pad: pads.acted) }
        } else if let field = event["edit_text"] as? [String: Any] {
            // A password types on the console's own tray, never the system keyboard.
            guard field["secure"] as? Bool != true else {
                openedField = nil
                return
            }
            openedField = SystemEntry(
                label: field["label"] as? String ?? "", text: field["text"] as? String ?? "",
                digits: field["digits"] as? Bool ?? false)
        } else if let editing = event["editing"] as? Bool {
            #if os(tvOS)
            systemEntry = editing ? openedField : nil
            #endif
            openedField = nil
        }
    }

    /// The system keyboard closed: its text replaces the field's, and the field closes. The
    /// console's Backspace drops one Unicode scalar, so the clear counts scalars, not
    /// characters: a flag or an accent is several.
    func finishEntry(_ text: String) {
        guard let entry = systemEntry else { return }
        systemEntry = nil
        for _ in entry.text.unicodeScalars {
            bridge.key(.backspace)
        }
        bridge.text(text)
        bridge.key(.return)
    }

    /// The console's spoken cue, for VoiceOver. High priority on a Mac, so it interrupts speech
    /// as the UIKit announcement does.
    private func announce(_ text: String) {
        #if canImport(UIKit)
        UIAccessibility.post(notification: .announcement, argument: text)
        #elseif canImport(AppKit)
        NSAccessibility.post(
            element: NSApplication.shared, notification: .announcementRequested,
            userInfo: [.announcement: text, .priority: NSAccessibilityPriorityLevel.high.rawValue])
        #endif
    }

    private func handle(action: Any) {
        if let name = action as? String {
            switch name {
            case "CancelConnect": actions.cancelConnect()
            case "ShowStream": actions.showStream()
            case "Quit": actions.quit()
            default: break
            }
            return
        }
        guard let action = action as? [String: Any] else { return }
        if let launch = action["Launch"] as? [String: Any] {
            self.launch(launch)
        } else if let text = action["CopyText"] as? String {
            LinkClipboard.copy(text)
        }
    }

    /// The console's `Launch`, with its `take_over` answer and the password its prompt typed: only
    /// a dial to a saved host carries the password, and a launch that dials without it drops it,
    /// wiped. A `ProfileLocked` close and the unlock's wait go back to the console.
    private func launch(_ a: [String: Any]) {
        pad = nil
        let unlock = bridge.takeUnlock()
        let fp = a["fp_hex"] as? String ?? ""
        let addr = a["addr"] as? String ?? ""
        let port = UInt16(a["port"] as? Int ?? 0)
        let preset: PresetSelection = (a["preset"] as? String).map { .preset($0) } ?? .inherit
        let profile = ConnectFlow.ProfileChoice.send(
            a["profile"] as? String, unlock: unlock,
            takeOver: a["take_over"] as? Bool ?? false,
            console: ConnectFlow.ConsoleDial(
                locked: { [weak bridge = self.bridge] said in
                    bridge?.push(.dialEnd, ConsoleJSON.dialRefused("profile-locked", said: said))
                },
                starting: { [weak bridge = self.bridge] in bridge?.phase(.awaitingApproval) }))
        guard let host = host(fp: fp, addr: addr, port: port) else {
            // Not saved yet: the row came from an advert, so dial it as a discovery does.
            if let found = discovery.hosts.first(where: { $0.host == addr && $0.port == port }) {
                actions.connectDiscovered(found)
            }
            return
        }
        if let title = a["launch"] as? String {
            actions.launchTitle(LibraryTarget(host: host, preset: preset), title, profile)
        } else {
            actions.connect(host, preset, profile)
        }
    }

    func host(fp: String, addr: String, port: UInt16) -> StoredHost? {
        ConsoleJSON.host(in: store.hosts, fp: fp, addr: addr, port: port)
    }

    func host(key: String) -> StoredHost? {
        ConsoleJSON.host(in: store.hosts, key: key)
    }
}
