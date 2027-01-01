// A window's sides (CONTEXT.md, *Side*) as the window lays them out. The rules are
// pf-client-core's `sides`, behind one `SidesBridge` per window: Swift sends what happened and
// lays out the board that comes back. Only a Mac offers more than one side; elsewhere this holds
// the window's one side and nothing else.
//
// The map is the console's own. Over a side whose console shows, that console draws it. Over a
// side that streams, and for a controller with no side, `MapOverlay` draws it alone over the
// picture, from a console of its own that lives only while the map is open.
//
// The keyboard, the mouse and the clipboard belong to the side clicked last, the board's
// `keyboard`; the microphone to the side whose microphone opened last. Every side plays its sound.

#if os(macOS)
import AppKit
#endif
import Combine
import Metal
import PunktfunkKit
import PunktfunkShared
import SwiftUI

@MainActor
final class WindowSides: ObservableObject {
    /// The window's id in `PadSides`.
    let window = UUID()
    /// The side the window's links and fullscreen act on: the first on the board.
    @Published private(set) var main: Side
    /// Every side, in the board's order.
    @Published private(set) var all: [Side]
    @Published private(set) var board: SidesBridge.Board?
    /// What each streaming side of a split shows of its players.
    @Published private(set) var players: [UUID: SidesBridge.Players] = [:]
    /// The map drawn over the picture, while one is open there.
    @Published private(set) var overlay: MapOverlay?
    /// The console shows on the main side, so its ring offers the map.
    var consoleOnMain = false {
        didSet { if consoleOnMain != oldValue { offerMap() } }
    }

    /// Nil where the device offers one side.
    let bridge: SidesBridge?
    /// The map's words that Swift draws itself.
    static let words = SidesBridge.words
    private var ids: [UInt32: Side]
    private var consoles: [UUID: ConsoleModel] = [:]
    private var discoveries: [UUID: HostDiscovery] = [:]
    private var inUse: [Int32] = []
    private var plays: [UInt32: String] = [:]
    /// The window's width, as the board was last told it.
    private var width: UInt32 = 0
    /// Each side's microphone, open or not, at the last look (`micTick`).
    private var micWas: [UUID: Bool] = [:]
    private var relays: [AnyCancellable] = []
    private var watch: AnyCancellable?
    private var moved: AnyCancellable?
    private var timer: Timer?

    init() {
        let side = Side()
        main = side
        all = [side]
        ids = [0: side]
        #if os(macOS)
        bridge = SidesBridge(mac: true)
        #else
        bridge = nil
        #endif
        relay()
        guard let bridge else { return }
        board = bridge.step(nil)
        watch = GamepadManager.shared.$board.receive(on: RunLoop.main).sink { [weak self] board in
            self?.used(board)
        }
        // The front window moved: only the front window offers the compact map.
        moved = GamepadManager.shared.sidesMoved.sink { [weak self] move in
            guard move == .take else { return }
            MainActor.assumeIsolated {
                guard let self, let board = self.board else { return }
                self.compactFollows(board)
            }
        }
    }

    isolated deinit { timer?.invalidate() }

    var split: Bool { all.count > 1 }

    /// The window's smallest content size while split, held to its screen; nil leaves the
    /// window's own.
    var smallest: CGSize? {
        let least = board?.least.flatMap { wh in
            wh.count == 2 ? CGSize(width: Int(wh[0]), height: Int(wh[1])) : nil
        }
        return SidesBridge.within(least, room: room)
    }

    /// The most content the window's screen shows; nil until the window is on a screen.
    @Published private(set) var room: CGSize?

    #if os(macOS)
    /// Measures `room` on `window`'s screen: the screen's frame in fullscreen, else its visible
    /// frame less the title bar.
    func measure(_ window: NSWindow) {
        guard let screen = window.screen else { return }
        let area = window.styleMask.contains(.fullScreen) ? screen.frame : screen.visibleFrame
        let next = window.contentRect(forFrameRect: area).size
        if room != next { room = next }
    }
    #endif

    /// The side the keyboard, the mouse and the menu bar's session commands act on: the one
    /// clicked last. The main side until the board names one.
    var keyboardSide: Side { board.flatMap { ids[$0.keyboard] } ?? main }

    /// This side's part of the window, in points, while the window is split.
    func rect(of side: Side) -> CGRect? {
        guard split, let id = id(of: side), let r = board?.sides.first(where: { $0.id == id })?.rect,
            r.count == 4
        else { return nil }
        return CGRect(x: Int(r[0]), y: Int(r[1]), width: Int(r[2]), height: Int(r[3]))
    }

    /// Where the overlay's map draws: the whole window for the compact map, else its side.
    var overlayRect: CGRect? {
        guard let overlay else { return nil }
        if overlay.compactPad != nil { return nil }
        return overlay.over.flatMap(rect(of:))
    }

    /// The discovery a side's console browses with; the main side's is the window's own.
    func discovery(for side: Side, main window: HostDiscovery) -> HostDiscovery {
        if side === main { return window }
        if let d = discoveries[side.id] { return d }
        let d = HostDiscovery()
        discoveries[side.id] = d
        return d
    }

    private func id(of side: Side) -> UInt32? { ids.first { $0.value === side }?.key }

    /// The window lays out every side from their sessions: a change of any redraws it. A
    /// microphone that opens on any side is weighed at once, and each side's calls to its host
    /// name the profile the board answers for it.
    private func relay() {
        relays = all.map { $0.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() } }
        for side in all {
            side.model.onMicOpened = { [weak self] in self?.micTick() }
            side.model.seatProfile = { [weak self, weak side] in
                guard let self, let side, let bridge = self.bridge, let id = self.id(of: side),
                    let fp = side.model.activeHost?.pinnedSHA256.map(Self.hex)
                else { return nil }
                return bridge.seatProfile(id, host: fp)
            }
        }
    }

    // MARK: - what happened

    func resize(_ size: CGSize) {
        guard let bridge else { return }
        width = UInt32(clamping: Int(size.width))
        apply(bridge.step(["event": "size", "w": Int(size.width), "h": Int(size.height)]))
    }

    /// A click into `side`, before the click itself arrives there: the keyboard moves to it.
    func click(_ side: Side) {
        guard let bridge, let id = id(of: side), board?.keyboard != id else { return }
        apply(bridge.step(["event": "click", "side": id]))
    }

    /// The player rules moved: the controllers with a number are in use. Each but a twin is
    /// paired with the side of this window whose host holds the number it took, if one does.
    private func used(_ players: PlayerBoard) {
        let now = players.controllers.compactMap { $0.number == nil ? nil : $0.pad }.sorted()
        guard now != inUse, let bridge else { return }
        inUse = now
        let held = players.landings(now) { index in
            ids.first { GamepadManager.shared.holds(index, on: $0.value.id) }?.key
        }
        apply(bridge.step(["event": "in_use", "pads": now, "held": held]))
    }

    /// The window's console `console` draws side `side`.
    func console(_ console: ConsoleModel, on side: UUID) {
        consoles[side] = console
        guard let bridge, let id = ids.first(where: { $0.value.id == side })?.key else { return }
        console.bridge.setSides(bridge, side: id)
    }

    /// `console` no longer draws side `side`. A console that took its place stays.
    func consoleLeft(_ console: ConsoleModel, on side: UUID) {
        if consoles[side] === console { consoles[side] = nil }
    }

    /// Opens the map for `who` inside `side`, or inside the keyboard's side. A side whose console
    /// shows draws it there; a side that streams draws it over the picture.
    func openMap(on side: Side? = nil, for who: ConsoleBridge.MapWho) {
        guard let bridge, let board,
            let target = side ?? ids[board.keyboard], let id = id(of: target)
        else { return }
        if let console = consoles[target.id] {
            console.bridge.openMap(bridge, for: who)
            return
        }
        guard target.model.connection != nil else { return }
        // The overlay's console holds one map at a time: the compact map waits for this one.
        if overlay?.compactPad != nil { dropCompact() }
        guard let o = overlay ?? MapOverlay(sides: self) else { return }
        overlay = o
        o.over?.model.mapNav = nil
        o.over = target
        o.bridge.setSides(bridge, side: id)
        o.bridge.openMap(bridge, for: who)
        target.model.mapNav = { [weak o] nav, pad in o?.nav(nav, pad: pad) }
        objectWillChange.send()
    }

    /// The ring's Split screen, from the controller with wire pad `opener`, or the keyboard.
    private func openMap(from side: Side, opener: UInt32?) {
        let card = GamepadManager.shared.board.controllers.first { card in
            opener != nil && card.number.map { UInt32($0) - 1 } == opener
        }
        openMap(on: side, for: card?.pad.map { .pad($0) } ?? .keyboard)
    }

    /// The board after an event: sides made and gone, the controllers placed, every console told.
    /// A side that goes ends its stream, as End stream does; no other side's stream is touched.
    func apply(_ next: SidesBridge.Board?) {
        guard let next, bridge != nil else { return }
        let typed = board.flatMap { ids[$0.keyboard] }
        board = next
        for s in next.sides where ids[s.id] == nil { ids[s.id] = Side() }
        let listed = Set(next.sides.map(\.id))
        for (id, side) in ids where !listed.contains(id) {
            side.model.disconnect()
            ids[id] = nil
            discoveries[side.id] = nil
            players[side.id] = nil
            consoles[side.id] = nil
        }
        let before = all.map(\.id)
        all = next.sides.compactMap { ids[$0.id] }
        if !all.contains(where: { $0 === main }), let first = all.first { main = first }
        if all.map(\.id) != before { relay() }
        var pads: [Int32: UUID] = [:]
        for s in next.sides {
            for pad in s.pads { pads[pad] = ids[s.id]?.id }
        }
        GamepadManager.shared.place(
            window: window,
            PadSides.Window(
                sides: all.map(\.id), pads: pads, rest: next.rest.flatMap { ids[$0]?.id }))
        tellPlays()
        tellConsoles()
        keyboardMoved(from: typed)
        lean()
        if let o = overlay, let over = o.over, !all.contains(where: { $0 === over }) {
            closeOverlay()
        }
        compactFollows(next)
        offerMap()
        follow()
    }

    /// What each side streams and the profile it dialed as, for the map's names and the side's
    /// calls to its host; the consoles hear it at their next sides.
    private func tellPlays() {
        guard let bridge else { return }
        for (id, side) in ids {
            let host = side.model.connection == nil ? nil : side.model.activeHost
            let profile = side.model.dialedProfile
            let key = host.map { "\($0.id) \(profile ?? "")" }
            guard plays[id] != key else { continue }
            plays[id] = key
            bridge.plays(
                id,
                host.map {
                    var doc: [String: Any] = [
                        "host": $0.displayName, "fp_hex": $0.pinnedSHA256.map(Self.hex) ?? "",
                    ]
                    if let profile { doc["profile_id"] = profile }
                    return doc
                })
        }
    }

    /// The keyboard left `old` or stayed: what `old`'s stream holds is let go before the next
    /// event reaches the new side, and only the keyboard's side shares the clipboard.
    private func keyboardMoved(from old: Side?) {
        let now = keyboardSide
        if let old, old !== now, let conn = old.model.connection {
            NotificationCenter.default.post(name: .punktfunkReleaseCapture, object: conn)
        }
        for side in all { side.model.shareClipboard(side === now) }
    }

    /// Each side's sound leans toward its part of the window (`SideSound.leanGains`). One side,
    /// or a side across the whole width, plays both channels whole.
    private func lean() {
        for side in all {
            let gains = rect(of: side).map {
                SideSound.leanGains(
                    partX: UInt32($0.minX), partWidth: UInt32($0.width), width: width)
            } ?? (left: 1, right: 1)
            side.model.lean(left: gains.left, right: gains.right)
        }
    }

    private static func hex(_ data: Data) -> String {
        data.map { String(format: "%02x", $0) }.joined()
    }

    private func tellConsoles() {
        guard let bridge else { return }
        for (side, console) in consoles {
            guard let id = ids.first(where: { $0.value.id == side })?.key else { continue }
            console.bridge.setSides(bridge, side: id)
        }
        if let o = overlay, let over = o.over, let id = id(of: over) {
            o.bridge.setSides(bridge, side: id)
        }
    }

    /// Every side's ring offers the map where a console exists: the main side's while the
    /// console shows, every other side's always.
    private func offerMap() {
        for side in all {
            let offered = bridge != nil && (side !== main || consoleOnMain)
            side.model.openMap = offered
                ? { [weak self, weak side] opener in
                    guard let self, let side else { return }
                    self.openMap(from: side, opener: opener)
                } : nil
        }
    }

    // MARK: - the map over the picture

    /// A controller with no side gets the compact map, one at a time, in the front window only
    /// (`PadSides.sideless`). It steers nothing else until it picks, and waits while a side's
    /// map is open over a stream.
    private func compactFollows(_ board: SidesBridge.Board) {
        guard let bridge else { return }
        let sideless = GamepadManager.shared.sides.sideless(board.sideless, in: window)
        if let pad = overlay?.compactPad, !sideless.contains(pad) { dropCompact() }
        guard overlay?.compactPad == nil, overlay?.over == nil, let pad = sideless.first,
            let o = overlay ?? MapOverlay(sides: self)
        else { return }
        overlay = o
        o.bridge.setSides(bridge, side: board.keyboard)
        o.bridge.openCompact(bridge, pad: pad)
        o.compactPad = pad
        o.pads.only = [pad]
        o.pads.start()
        objectWillChange.send()
    }

    /// Once a frame of the overlay: what its map answered, and whether it is still open. The
    /// window hears only a change of which map shows, never the frame itself.
    fileprivate func overlayTick() {
        guard let o = overlay, let bridge else { return }
        let shown = (o.compactPad, o.over.map(ObjectIdentifier.init))
        let answer = o.bridge.takeMap(bridge)
        let who = o.bridge.mapWho
        if let pad = o.compactPad, who != .pad(pad) {
            o.compactPad = nil
            o.pads.stop()
        }
        // A side's map closes once it answered, or once the stream under it ended.
        if o.compactPad == nil, let over = o.over, who == .none || over.model.connection == nil {
            over.model.mapNav = nil
            o.over = nil
        }
        if o.compactPad == nil, o.over == nil {
            overlay = nil
        } else if (o.compactPad, o.over.map(ObjectIdentifier.init)) != shown {
            objectWillChange.send()
        }
        if let answer { apply(answer) } else if let board { compactFollows(board) }
    }

    /// Lets go of the compact map unanswered, with the console that holds it. The compact map
    /// never shares that console with a side's map.
    private func dropCompact() {
        overlay?.pads.stop()
        overlay = nil
    }

    private func closeOverlay() {
        overlay?.over?.model.mapNav = nil
        overlay?.pads.stop()
        overlay = nil
    }

    // MARK: - players over the picture

    /// While split, a few times a second: each streaming side's player tags, the places held
    /// for it and its lost controller, and what each side streams.
    private func follow() {
        guard split else {
            timer?.invalidate()
            timer = nil
            if !players.isEmpty { players = [:] }
            return
        }
        guard timer == nil else { return }
        let timer = Timer(timeInterval: 0.25, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tick() }
        }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    /// While split, the microphone stays open only on the side whose microphone opened last
    /// (`SideSound.micTaker`); every other side's mutes. One side keeps its microphone.
    private func micTick() {
        guard split else {
            micWas = [:]
            return
        }
        let was = all.map { micWas[$0.id] == true }
        let now = all.map(\.model.micOpen)
        let taker = SideSound.micTaker(was: was, now: now)
        for (i, side) in all.enumerated() {
            if let taker, taker != i, now[i] { side.model.yieldMic() }
            micWas[side.id] = side.model.micOpen
        }
    }

    private func tick() {
        micTick()
        guard let bridge, let board else { return }
        let before = plays
        tellPlays()
        if plays != before { tellConsoles() }
        let cards = GamepadManager.shared.board.controllers
        var shown: [UUID: SidesBridge.Players] = [:]
        for s in board.sides {
            guard let side = ids[s.id], side.model.connection != nil else { continue }
            let numbers = cards.filter { $0.pad.map(s.pads.contains) == true }
                .compactMap(\.number).sorted()
            var here = bridge.players(s.id, numbers: numbers)
            here.held = SidesBridge.held(GamepadManager.shared.held(on: side.id))
            shown[side.id] = here
        }
        if shown != players { players = shown }
    }
}

extension RingNav {
    /// This press as the map of the sides takes it, or nil.
    var mapEvent: ConsoleBridge.Menu? {
        switch self {
        case .up: .up
        case .down: .down
        case .left: .left
        case .right: .right
        case .confirm: .confirm
        case .back: .back
        // X arms the focused side's close, and the next X closes it, as on the console.
        case .tertiary: .tertiary
        case .centre, .sector, .swipe, .previousTab, .nextTab: nil
        }
    }
}

/// The map alone over the picture: over a side that streams, or the compact map of a
/// controller with no side. Its console draws nothing else and lives while the map is open.
@MainActor
final class MapOverlay: ConsoleViewDelegate {
    let bridge: ConsoleBridge
    let device: MTLDevice
    let queue: MTLCommandQueue
    /// Reads the controller the compact map is open for.
    let pads = GamepadMenuInput(manager: .shared)
    /// The side whose stream the map is over.
    var over: Side?
    /// The controller the compact map is open for.
    var compactPad: Int32?
    private weak var sides: WindowSides?

    init?(sides: WindowSides) {
        guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue(),
            let bridge = ConsoleBridge(
                options: ConsoleModel.options(
                    entry: nil, stream: false, pin: nil, presets: [], hosts: []),
                device: device, queue: queue)
        else { return nil }
        self.device = device
        self.queue = queue
        self.bridge = bridge
        self.sides = sides
        pads.onMove = { [bridge] direction in
            let event: ConsoleBridge.Menu =
                switch direction {
                case .up: .up
                case .down: .down
                case .left: .left
                case .right: .right
                }
            bridge.menu(event, from: .pad)
        }
        pads.onConfirm = { [bridge] in bridge.menu(.confirm, from: .pad) }
        pads.onBack = { [bridge] in bridge.menu(.back, from: .pad) }
        pads.onSecondary = { [bridge] in bridge.menu(.secondary, from: .pad) }
        pads.onTertiary = { [bridge] in bridge.menu(.tertiary, from: .pad) }
    }

    /// A press of the stream's controller on wire pad `pad`, which the map takes as an open ring
    /// takes it. The side's controllers are the map's while it is open; it hears the one it was
    /// opened for, a keyboard's map any Back, and the compact map, while up, only its own.
    func nav(_ nav: RingNav, pad: UInt32?) {
        let who = bridge.mapWho
        let index: UInt32? = if case .pad(let handle) = who {
            GamepadManager.shared.board.index(handle)
        } else {
            nil
        }
        guard compactPad == nil, let event = nav.mapEvent,
            who.hears(press: pad, index: index, back: event == .back)
        else { return }
        bridge.menu(event, from: .pad)
    }

    func consoleDidDrawFrame() { sides?.overlayTick() }
    func consoleDidRequestQuit() {}
}

#if os(macOS)
/// Under a side while the window is split: a press inside the side moves the keyboard there
/// before AppKit hands the press to the view under it. It never takes a press itself.
struct SideClicks: NSViewRepresentable {
    let onPress: () -> Void

    func makeNSView(context: Context) -> Watcher {
        let view = Watcher()
        view.onPress = onPress
        return view
    }

    func updateNSView(_ view: Watcher, context: Context) { view.onPress = onPress }

    final class Watcher: NSView {
        var onPress: (() -> Void)?
        private var monitor: Any?

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            if let monitor { NSEvent.removeMonitor(monitor) }
            monitor = nil
            guard window != nil else { return }
            monitor = NSEvent.addLocalMonitorForEvents(
                matching: [.leftMouseDown, .rightMouseDown, .otherMouseDown]
            ) { [weak self] event in
                if let self, event.window === self.window,
                   self.bounds.contains(self.convert(event.locationInWindow, from: nil)) {
                    self.onPress?()
                }
                return event
            }
        }

        override func hitTest(_ point: NSPoint) -> NSView? { nil }

        isolated deinit {
            if let monitor { NSEvent.removeMonitor(monitor) }
        }
    }
}
#endif

extension Side {
    /// A binding to one of this side's prompts, for a side no view holds as a `@StateObject`.
    func binding<T>(_ path: ReferenceWritableKeyPath<Side, T>) -> Binding<T> {
        Binding(get: { self[keyPath: path] }, set: { self[keyPath: path] = $0 })
    }
}

/// A player number over a stream: a rounded square in the number's colour, the number bold in
/// the ink Rust picks for that colour, dimmed while its place is held. Round is a profile's
/// face, never a player's.
struct PlayerTag: View {
    let tag: SidesBridge.Tag
    /// The console's tag on a stream: its side in points, its corner and its number's size as
    /// shares of the side (`pf-console-ui`'s `widgets::pill`).
    static let side: CGFloat = 20
    static let corner: CGFloat = 0.28
    static let type: CGFloat = 0.6

    var body: some View {
        let colour = tag.rgb.count == 3
            ? Color(red: Double(tag.rgb[0]) / 255, green: Double(tag.rgb[1]) / 255,
                    blue: Double(tag.rgb[2]) / 255)
            : .white
        Text(String(tag.number))
            .font(.geistFixed(Self.side * Self.type, .bold))
            .foregroundStyle(tag.dark ? Color.black : .white)
            .frame(width: Self.side, height: Self.side)
            .background(colour, in: RoundedRectangle(cornerRadius: Self.side * Self.corner))
            .opacity(tag.alpha ?? 1)
    }
}

/// A place held over a stream: its tag, dimmed, and the time it still waits.
struct HeldPill: View {
    let tag: SidesBridge.Tag

    var body: some View {
        HStack(spacing: 7) {
            PlayerTag(tag: tag)
            Text(tag.line ?? "")
                .font(.geist(12, .medium, relativeTo: .caption))
                .foregroundStyle(.white.opacity(0.9))
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .glassBackground(Capsule())
        .environment(\.colorScheme, .dark)
        .accessibilityElement(children: .combine)
    }
}

#if os(macOS)
/// Has `sides` measure its window's screen when the window lands on a screen and whenever
/// `full`, the window's fullscreen, changes.
struct ScreenRoom: NSViewRepresentable {
    let sides: WindowSides
    let full: Bool

    final class Coordinator {
        var moved: NSObjectProtocol?
        deinit { moved.map(NotificationCenter.default.removeObserver(_:)) }
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        let sides = sides
        context.coordinator.moved = NotificationCenter.default.addObserver(
            forName: NSWindow.didChangeScreenNotification, object: nil, queue: .main
        ) { [weak view] note in
            guard let window = view?.window, note.object as? NSWindow === window else { return }
            MainActor.assumeIsolated { sides.measure(window) }
        }
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {
        let sides = sides
        DispatchQueue.main.async { if let window = view.window { sides.measure(window) } }
    }
}
#endif

/// What a streaming side of a split shows of its players: their tags for a while after a
/// change and each place held for it. Once its last controller is gone, a card over the dimmed
/// picture says each held place's time instead of its pill. It takes no clicks.
struct SidePlayers: View {
    let shown: SidesBridge.Players
    /// The picture under the card, as the console's scrim dims a screen under a sheet.
    static let dim = 0.45

    var body: some View {
        ZStack(alignment: .topLeading) {
            if shown.lost { Color.black.opacity(Self.dim) }
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 4) {
                    ForEach(shown.tags, id: \.number) { PlayerTag(tag: $0) }
                }
                if !shown.lost { ForEach(shown.held, id: \.number) { HeldPill(tag: $0) } }
            }
            .padding(12)
            if shown.lost, let words = WindowSides.words {
                VStack(spacing: 6) {
                    Text(words.lostTitle).font(.geist(17, .semibold))
                    ForEach(shown.held, id: \.number) { Text($0.line ?? "").font(.geist(15, .medium)) }
                    Text(words.lostBody).font(.geist(15, .regular)).opacity(0.7)
                }
                .multilineTextAlignment(.center)
                .foregroundStyle(.white)
                .padding(.horizontal, 20)
                .padding(.vertical, 14)
                .glassBackground(RoundedRectangle(cornerRadius: 16))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .allowsHitTesting(false)
    }
}

/// The host list of a side other than the window's main one, shown when its console couldn't be
/// built: the home the main side falls back to, without the window's links, library or settings.
struct SideHome: View {
    @ObservedObject var side: Side
    let flow: ConnectFlow
    let discovery: HostDiscovery
    @State private var showAddHost = false
    @State private var speedTestTarget: StoredHost?

    var body: some View {
        HomeView(
            store: .shared, model: side.model, discovery: discovery, showAddHost: $showAddHost,
            pairingTarget: side.pairingBinding, speedTestTarget: $speedTestTarget,
            libraryTarget: .constant(nil), connect: { flow.connect($0, preset: $1) },
            useAsController: { flow.connect($0, controller: true) },
            connectDiscovered: flow.connectDiscovered,
            onPaired: { side.handlePaired($0, $1, store: .shared) },
            onLaunchTitle: { flow.connect($0.host, launchID: $1, preset: $0.preset, profile: .ask()) },
            onConnectShelf: { flow.connect($0.host, preset: $0.preset, fromLibrary: true) },
            wake: { flow.wakeOnly($0) })
    }
}
