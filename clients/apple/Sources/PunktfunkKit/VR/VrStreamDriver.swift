// The Mac app's VR stream: whether one can start, the wait for its headset, the one that runs,
// its window on the Mac with the mirror, the stats overlay and a Disconnect button, and how it ends.
//
// The Mac's mouse and keyboard are the game's while the stream runs and the headset is worn, with
// no click: `input` captures them in the stream's window, as a flat stream's view does. Gamepads
// are the game's for as long as a connection lives, worn or not: a pad can't click this Mac.
//
// A start without the headset opens the window and waits, with no session and no dial, until
// `VrHeadsetWait` says the headset can be opened. Every way out ends the wait or reaches the
// session's `stop`: the button, closing the window, sleep and quit. An unplugged headset ends the
// session by itself. Only sleep waits here, shortly, for the controllers' last reports: the
// session tears down on its own queue. An end the headset still shows (`VrStreamState.ending`) shows
// in the window too; until it is over the stream counts as live, and every way out ends it.

#if os(macOS)
import AppKit
import Combine
import SwiftUI

/// What the driver needs of a VR stream; `VrStreamSession` is one.
public protocol VrStreamControl: AnyObject {
    func start()
    func stop()
    /// After a `stop`, returns soon: once nothing is left on in a controller, or too late for it.
    func waitForControllers()
    var worn: Bool { get }
    /// Shows `words` in the headset, nil for none.
    @MainActor func say(_ words: VrWords?)
    func stats() -> VrStreamStats
    /// A view that shows what the wearer sees; nil until the headset shows something.
    @MainActor func makeMirror() -> NSView?
}

extension VrStreamSession: VrStreamControl {}

/// What the stream's window shows. Only that window observes it, so a home never redraws for a
/// state or a stats tick.
@MainActor
public final class VrStreamStatus: ObservableObject {
    @Published public internal(set) var state = VrStreamState.openingHeadset
    /// The core's overlay lines at the player's tier, then the VR lines, once a second.
    @Published public internal(set) var lines: [PunktfunkConnection.HudLine] = []
    /// What the host last told this stream's player, at any statistics tier; nil when nothing.
    @Published public internal(set) var notice: String?
    /// What the headset says; nil when it says nothing.
    @Published public internal(set) var words: VrWords?
    /// What the wearer sees, for as long as the headset shows anything.
    @Published var mirror: NSView?
    /// The stream's window is in full screen, or on its way in or out.
    @Published var fullScreen = false
    /// Why the last stream ended, or did not start; nil when the player ended it.
    @Published public internal(set) var endMessage: String?
}

/// Whether pictures arrive on the stream's newest link.
enum VrPictures {
    /// The stream has had none yet.
    case awaited
    case arriving
    /// None came for a second or two, or none since the last link.
    case stopped
}

/// What a home observes: whether a VR stream can start, and which host one runs to.
@MainActor
public final class VrStreamDriver: ObservableObject {
    public static let shared = VrStreamDriver(
        access: VrUsbAccess.current, watches: true, askForDesktop: VrDisplay.askForDesktop,
        takeOffDesktop: VrDisplay.takeOffDesktop)

    /// How long a quit waits for a live stream to end, as `SessionModel.quitAll` waits for its
    /// connections to close.
    nonisolated static let quitWaitS = 3.0
    /// How long a notice of the host covers the game, in seconds of wearing the headset: time to
    /// find it and to read four lines.
    static let noticeS = 15.0

    public struct Live: Equatable {
        public let hostID: UUID
        public let hostName: String
    }

    /// The host the stream runs to, or waits for the headset to dial; nil before the first and
    /// after each end.
    @Published public private(set) var live: Live?
    public let status = VrStreamStatus()
    /// This Mac has seen a PS VR2, now or in an earlier launch.
    @Published private var seen: Bool
    private var headset = VrHeadsetWait()

    /// This build may read the headset, this Mac has seen one, and no VR stream runs or waits.
    public var canStart: Bool { access && seen && live == nil }

    private let access: Bool
    private let windows: Bool
    private let defaults: UserDefaults
    private let askForDesktop: @MainActor () -> VrDisplay.Asked
    private let takeOffDesktop: @MainActor () -> Void
    private let now: @MainActor () -> TimeInterval
    private let quitWaitS: Double
    private var watch: VrHeadsetWatch?
    private var session: VrStreamControl? {
        didSet {
            holdScreen()
            if session == nil { status.mirror = nil }
        }
    }
    /// Told whether to hold this Mac's screen awake, repeatedly; the app holds it.
    public var holdAwake: (Bool) -> Void = { _ in }
    /// Builds a session; nil once the stream may open the headset no more.
    private var make: Make?
    /// Counts sessions, so a state from an earlier one changes nothing.
    private var generation = 0
    private(set) var window: VrStreamWindow?
    /// Takes the Mac's mouse and keyboard for the game. It lies over the window's content.
    private(set) lazy var input: StreamLayerView = {
        let view = StreamLayerView(inputOnly: true)
        view.onShortcut = { [weak self] action, _ in self?.run(action) }
        return view
    }()
    /// The gamepads of the connection `input` has, as a flat session runs them.
    let pads = SessionResources()
    /// The stream's side of its window (CONTEXT.md, *Side*), and that window's id: it has one side.
    let side = UUID()
    /// How many ticks in a row the headset must be worn before it takes the mouse and keyboard. A
    /// hand that passes its sensor counts as worn for a second.
    static let wornTicksToCapture = 2
    private var wornTicks = 0
    /// Brings the stream's window in front of other apps.
    lazy var comeToFront: () -> Void = { [weak self] in self?.window?.comeToFront() }
    /// The newest connection the session dialed, nil while there is none.
    private var connection: () -> PunktfunkConnection? = { nil }
    private var timer: Timer?
    private var tier = StatsVerbosity.normal
    private var pictures = VrPictures.awaited
    /// The presenters the session had when the mirror was last asked for. A mirror shows one presenter's
    /// pictures, so the next presenter needs a new one.
    private var mirrored = 0
    /// The pictures the session had received when they were last looked at.
    private var counted = 0
    /// How long the host's notice may still cover the game, and when `tick` last looked.
    private var noticeLeftS = 0.0
    private var tickedAt: TimeInterval = 0
    private var coreLines: (StatsVerbosity) -> [PunktfunkConnection.HudLine] = { _ in [] }
    private var hostNotice: () -> String? = { nil }
    private var quitReplies: [(Bool) -> Void] = []
    private var sleepObserver: NSObjectProtocol?

    /// `access`: this build may read the headset (`VrUsbAccess`); without it nothing watches and
    /// nothing starts. `watches` starts the headset watch; `windows` opens the stream's window.
    /// `askForDesktop` and `takeOffDesktop` change this Mac's displays, so only the app's own driver
    /// passes the real ones. `now` is a clock in seconds.
    init(access: Bool, watches: Bool, windows: Bool = true, defaults: UserDefaults = .standard,
         center: NotificationCenter = NSWorkspace.shared.notificationCenter,
         askForDesktop: @escaping @MainActor () -> VrDisplay.Asked = { .unavailable },
         takeOffDesktop: @escaping @MainActor () -> Void = {},
         quitWaitS: Double = VrStreamDriver.quitWaitS,
         now: @escaping @MainActor () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }) {
        self.access = access
        self.windows = windows
        self.defaults = defaults
        self.askForDesktop = askForDesktop
        self.takeOffDesktop = takeOffDesktop
        self.now = now
        self.quitWaitS = quitWaitS
        seen = defaults.bool(forKey: DefaultsKey.vrHeadsetSeen)
        sleepObserver = center.addObserver(
            forName: NSWorkspace.willSleepNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.stop()
                // The Mac sleeps once its observers return.
                self?.session?.waitForControllers()
            }
        }
        guard access, watches else { return }
        // Its first report comes a turn later, so no view sees a change while it draws.
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            watch = VrHeadsetWatch { [weak self] in self?.headsetChanged($0) }
        }
    }

    /// Publishes only the first headset this Mac sees. A waiting stream acts on its next tick.
    func headsetChanged(_ facts: VrHeadsetFacts) {
        headset.note(facts, at: now())
        guard facts.seen, !seen else { return }
        seen = true
        defaults.set(true, forKey: DefaultsKey.vrHeadsetSeen)
    }

    public typealias Make =
        (_ onState: @escaping @MainActor (VrStreamState) -> Void) -> VrStreamControl?

    /// Starts a VR stream to the host when `canStart`, and opens its window: at once with the
    /// headset up, else once it is. `make` builds a session around the state callback it is
    /// handed, once for each time the headset is opened; when it can't, the window says the
    /// headset is unreachable. `coreLines` gives the connection's own overlay lines at a tier, and
    /// `hostNotice` what the host told the player on it; `tier` is the player's statistics tier.
    /// `connection` gives the newest connection dialed, which gets the Mac's input.
    @discardableResult
    public func start(
        hostID: UUID, hostName: String, tier: StatsVerbosity,
        coreLines: @escaping (StatsVerbosity) -> [PunktfunkConnection.HudLine],
        hostNotice: @escaping () -> String? = { nil },
        connection: @escaping () -> PunktfunkConnection? = { nil }, make: @escaping Make
    ) -> Bool {
        guard canStart else { return false }
        // The last stream's window may still say how it ended.
        window?.close()
        status.lines = []
        status.endMessage = nil
        self.tier = tier
        self.coreLines = coreLines
        self.hostNotice = hostNotice
        self.connection = connection
        self.make = make
        live = Live(hostID: hostID, hostName: hostName)
        GamepadManager.shared.place(window: side, .one(side))
        let timer = Timer(timeInterval: 1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tick() }
        }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
        headset.begin()
        // Before the window, so a headset that is up shows no waiting view. An ask for its display
        // holds the main thread and moves windows, so that comes with the timer, after the window.
        if headset.facts.missing == .desktop { status.state = .waiting(nil) } else { advance() }
        openWindow()
        return live != nil
    }

    /// Opens the headset for the stream that waits for it, asks macOS for its display, or says
    /// what it waits for.
    private func advance() {
        guard live != nil, session == nil, let make else { return }
        watch?.lookAgain()
        switch headset.step(at: now()) {
        case .wait(let missing):
            if status.state != .waiting(missing) { status.state = .waiting(missing) }
        case .ask:
            if status.state != .waiting(nil) { status.state = .waiting(nil) }
            let answer = askForDesktop()
            headset.askReturned(answer, at: now())
        case .open:
            generation += 1
            let mine = generation
            status.state = .openingHeadset
            session = make { [weak self] in self?.changed($0, generation: mine) }
            guard let session else { return finish(String(localized: L10n.appleVrHeadsetUnavailable)) }
            (pictures, counted, wornTicks) = (.awaited, 0, 0)
            updateWords()
            session.start()
        }
    }

    private func openWindow() {
        guard windows else { return }
        window = VrStreamWindow(driver: self)
        window?.show()
    }

    /// Ends the stream, or the wait for its headset; the window closes once it has ended. Returns
    /// at once. What is held down is let go on the host first, while its connection is open.
    public func stop() {
        make = nil
        followInput()
        if let session { session.stop() } else if live != nil { finish(nil) }
    }

    /// Ends a wait for the headset, or an end it still shows, that holds `hostID`, so a window may
    /// stream the host. True when a stream runs to the host; it goes on.
    @discardableResult
    public func yieldHost(_ hostID: UUID) -> Bool {
        guard live?.hostID == hostID else { return false }
        if session != nil, !isEnding { return true }
        stop()
        return false
    }

    private var isEnding: Bool { if case .ending = status.state { true } else { false } }

    /// A quit with a stream live: stops it, and answers `reply` once it has ended or after
    /// `quitWaitS`. False when no stream runs: the caller quits at once.
    public func terminate(reply: @escaping (Bool) -> Void) -> Bool {
        guard session != nil else { return false }
        quitReplies.append(reply)
        stop()
        DispatchQueue.main.asyncAfter(deadline: .now() + quitWaitS) { [weak self] in
            self?.answerQuit()
        }
        return true
    }

    /// The end's message was read, so the headset need not show it either.
    func dismissEnd() {
        status.endMessage = nil
        window?.close()
        stop()
    }

    /// The window closed, by its close button or by `dismissEnd`.
    func windowClosed() {
        window = nil
        status.endMessage = nil
        stop()
        GamepadManager.shared.forget(window: side)
    }

    /// Holds the Mac awake while a session has the headset, its waiting room and the end it shows
    /// included: the lock screen covers the headset's display too. With "Keep screen awake" off,
    /// only while the headset is worn. A wait for the headset has no end, so it holds nothing.
    private func holdScreen() {
        let keepAwake = defaults.object(forKey: DefaultsKey.keepAwake) as? Bool ?? SettingDefault.keepAwake
        holdAwake(session.map { keepAwake || $0.worn } ?? false)
    }

    /// Gives the host's game the Mac's gamepads while the stream runs, and the mouse and keyboard
    /// while the headset is worn too, for `wornTicksToCapture` ticks by then. A lost link takes them
    /// all, and the next connection gets them. Once the player let mouse and keyboard go, or the host
    /// took the right to both, they stay the Mac's until ⌘⎋ or until the headset was off and on again.
    private func followInput() {
        let connection = make != nil && status.state == .streaming ? connection() : nil
        if input.connection !== connection {
            pads.stop(then: {})
            if let connection {
                input.start(connection: connection)
                startPads(connection)
            } else {
                input.stop()
            }
        }
        let worn = make != nil && !isEnding && session?.worn == true && wornTicks >= Self.wornTicksToCapture
        if worn, !input.captureEnabled { comeToFront() }
        input.captureEnabled = worn
        if let connection, AccessWarning.releasesCapture(captured: input.captured, grants: connection.accessGrants) {
            NotificationCenter.default.post(name: .punktfunkReleaseCapture, object: connection)
        }
    }

    /// Every gamepad on the connection, with the player's settings, and the host's rumble, lights and
    /// triggers back on it. A Steam Controller 2 goes as an ordinary gamepad, whatever its passthrough
    /// setting says. The pad's End stream shortcut ends the stream; its shortcut for the dial
    /// stays with the game. The VR controllers have no gamepad profile and go another way.
    private func startPads(_ connection: PunktfunkConnection) {
        let settings = connection.settings
        let feedback = GamepadFeedback(connection: connection, manager: .shared, side: side)
        feedback.start()
        pads.add(feedback, join: { feedback.stop() })
        let capture = GamepadCapture(
            connection: connection, manager: .shared, side: side,
            padType: PunktfunkConnection.GamepadType(rawValue: UInt32(clamping: settings.gamepadType)) ?? .auto,
            forwarding: settings.gamepadForwarding, systemForward: settings.systemButtonsForward)
        capture.onDisconnectRequest = { [weak self] in self?.stop() }
        capture.start()
        capture.onOwnershipChange = { [weak feedback] owned in feedback?.setSilenced(!owned) }
        pads.add(capture, stop: capture.stop)
    }

    /// A shortcut of the player's in the stream's window. The others act on a flat stream's picture
    /// or its dial, and do nothing here.
    private func run(_ action: Shortcuts.Action) {
        switch action {
        case .slot(.endStream): stop()
        case .slot(.releaseInput):
            NotificationCenter.default.post(
                name: .punktfunkStreamSlot, object: input.connection,
                userInfo: ["slot": SlotId.releaseInput.id])
        default: break
        }
    }

    /// Once a second while a stream runs or waits.
    func tick() {
        guard let session else { return advance() }
        holdScreen()
        wornTicks = session.worn ? wornTicks + 1 : 0
        followInput()
        guard !isEnding else { return }
        let stats = session.stats()
        let next = tier == .off ? [] : coreLines(tier) + VrStatsLines.lines(stats, tier: tier)
        if next != status.lines { status.lines = next }
        let time = now()
        // Alone on its card: below a headline the notice waits with the picture.
        if let words = status.words, words.overGame, words.headline == nil, session.worn { noticeLeftS -= time - tickedAt }
        tickedAt = time
        let notice = hostNotice()
        if notice != status.notice {
            status.notice = notice
            noticeLeftS = Self.noticeS
        }
        if stats.framesReceived > counted {
            pictures = .arriving
        } else if pictures == .arriving {
            pictures = .stopped
        }
        counted = stats.framesReceived
        updateWords(stats.present)
    }

    /// Hands the headset its words when they changed: each change is drawn once. `present` is the
    /// session's, when the caller has just read it.
    private func updateWords(_ present: VrPresentStats? = nil) {
        let present = present ?? session?.stats().present ?? VrPresentStats()
        let roomScreen: VrPictures? = present.roomScreenWaitS == nil ? nil : present.roomScreenIsStale ? .stopped : .arriving
        let words = live.flatMap {
            Self.words(status.state, pictures: pictures, roomScreen: roomScreen, notice: status.notice,
                       overGame: noticeLeftS > 0, host: $0.hostName)
        }
        guard words != status.words else { return }
        status.words = words
        session?.say(words)
    }

    /// What the headset says; nil while no session holds it. Only the host's notice may cover pictures
    /// that arrive, while `overGame` allows it; without pictures it stands below the headline. An end
    /// beats everything. While the room screen shows, `roomScreen` tells of its pictures: they are the
    /// ones the player waits for, and it would hide every card that is not over it.
    static func words(_ state: VrStreamState, pictures: VrPictures, roomScreen: VrPictures?, notice: String?,
                      overGame: Bool, host: String) -> VrWords? {
        var words = words(state, pictures: roomScreen ?? pictures, notice: notice, overGame: overGame, host: host)
        if roomScreen != nil { words?.overGame = true }
        return words
    }

    private static func words(_ state: VrStreamState, pictures: VrPictures, notice: String?, overGame: Bool,
                              host: String) -> VrWords? {
        switch (state, pictures) {
        case (.openingHeadset, _), (.connecting, _): return VrWords(headline: L10n.dialConnectingTo(host: host))
        case (.streaming, .awaited): return VrWords(headline: String(localized: L10n.appleVrStarting), body: notice)
        case (.streaming, .stopped): return VrWords(headline: L10n.appleVrWaitingPicture(host: host), body: notice)
        case (.reconnecting, _): return VrWords(headline: String(localized: L10n.noticeReconnecting))
        case (.ending(let end), _): return VrWords(body: end.message(host: host))
        case (.streaming, .arriving): return overGame ? notice.map { VrWords(body: $0, overGame: true) } : nil
        case (.waiting, _), (.ended, _): return nil
        }
    }

    /// A session that ended before its dial may wait for the headset again, unless the player
    /// stopped it meanwhile.
    private func changed(_ state: VrStreamState, generation: Int) {
        guard generation == self.generation, let live else { return }
        defer { followInput() }
        if case .ending(let end) = state {
            status.state = state
            (status.lines, status.notice) = ([], nil)
            status.endMessage = end.message(host: live.hostName)
            return updateWords()
        }
        guard case .ended(let end) = state else {
            status.state = state
            let presenters = session?.stats().presenters ?? 0
            if status.mirror == nil || presenters != mirrored {
                (status.mirror, mirrored) = (session?.makeMirror(), presenters)
            }
            // The next link's pictures count anew. SteamVR runs already when the last link had some.
            if state == .reconnecting {
                counted = session?.stats().framesReceived ?? 0
                pictures = counted > 0 ? .stopped : .awaited
            }
            return updateWords()
        }
        session = nil
        if status.state == .openingHeadset, make != nil {
            watch?.lookAgain()
            if headset.waitsAgain(after: end, at: now()) {
                status.state = .waiting(nil)
                return updateWords()
            }
        }
        // An end the headset showed is in the window already, or was read there.
        finish(isEnding ? status.endMessage : end.message(host: live.hostName))
    }

    /// The stream or the wait is over, for the reason `message` gives; nil when the player ended
    /// it. A display that this start put on the desktop leaves it.
    private func finish(_ message: String?) {
        live = nil
        session = nil
        make = nil
        timer?.invalidate()
        timer = nil
        status.lines = []
        status.notice = nil
        status.words = nil
        answerQuit()
        status.endMessage = message
        if message == nil { window?.close() }
        // Last: it holds the main thread and moves windows.
        if headset.broughtDisplay { takeOffDesktop() }
    }

    private func answerQuit() {
        let replies = quitReplies
        quitReplies = []
        for reply in replies { reply(true) }
    }
}

/// The stream's window on the Mac: what it waits for or what runs, the mirror, the stats, the button
/// that ends it, and how it ended. As large as its words until the mirror comes; then the player sizes
/// it, up to full screen. Not restored at the next launch: a stream never outlives its process.
@MainActor
final class VrStreamWindow: NSObject, NSWindowDelegate {
    private let window: NSWindow
    private weak var driver: VrStreamDriver?
    private var mirror: AnyCancellable?
    /// What `fit` made the window's size for.
    private var fitsMirror = false
    /// The mirror's first size may still come in the middle of the screen: the player has not moved the
    /// window.
    private var centres = true

    /// Off screen until `show`.
    init(driver: VrStreamDriver) {
        self.driver = driver
        window = NSWindow(contentViewController: NSHostingController(
            rootView: VrStreamView(driver: driver, status: driver.status)))
        super.init()
        window.title = String(localized: L10n.appleVrWindowTitle)
        window.styleMask = [.titled, .closable, .miniaturizable, .resizable]
        window.collectionBehavior = .fullScreenNone
        window.isReleasedWhenClosed = false
        window.isRestorable = false
        window.delegate = self
        // A turn later: the content allows the new size once it has the mirror.
        mirror = driver.status.$mirror.receive(on: DispatchQueue.main)
            .sink { [weak self] _ in MainActor.assumeIsolated { self?.fit() } }
    }

    /// Three quarters of the screen's height when the mirror comes, the words' own size when it goes, and
    /// full screen only with it. The player keeps the place of a window that was moved; it moves only as
    /// far as shows all of it. In full screen this waits until the window has left it.
    private func fit() {
        guard let status = driver?.status, !status.fullScreen, (status.mirror != nil) != fitsMirror,
              let content = window.contentView, let all = (window.screen ?? .main)?.visibleFrame else { return }
        fitsMirror.toggle()
        window.collectionBehavior = fitsMirror ? .fullScreenPrimary : .fullScreenNone
        content.layoutSubtreeIfNeeded()
        let side = all.height * 0.75
        window.setContentSize(fitsMirror ? NSSize(width: side, height: side) : content.fittingSize)
        guard fitsMirror else { return }
        defer { centres = false }
        guard !centres else { return window.center() }
        let now = window.frame
        window.setFrameOrigin(NSPoint(x: max(all.minX, min(now.minX, all.maxX - now.width)),
                                      y: max(all.minY, min(now.minY, all.maxY - now.height))))
    }

    /// Only a drag by the player is announced, no move by code.
    func windowWillMove(_ notification: Notification) { centres = false }

    func windowWillEnterFullScreen(_ notification: Notification) { driver?.status.fullScreen = true }
    func windowDidExitFullScreen(_ notification: Notification) { leftFullScreen() }
    func windowDidFailToEnterFullScreen(_ window: NSWindow) { leftFullScreen() }

    private func leftFullScreen() {
        driver?.status.fullScreen = false
        fit()
    }

    func show() {
        window.center()
        window.makeKeyAndOrderFront(nil)
    }

    /// Takes the keyboard from an app the player can't see with the headset on. macOS may refuse;
    /// then capture waits until the window is in front.
    func comeToFront() {
        NSApp.activate()
        window.makeKeyAndOrderFront(nil)
    }

    func close() { window.close() }

    /// The controllers follow the window in front.
    func windowDidBecomeKey(_ notification: Notification) {
        guard let driver else { return }
        GamepadManager.shared.bringToFront(side: driver.side)
    }

    func windowWillClose(_ notification: Notification) {
        window.delegate = nil
        driver?.status.fullScreen = false
        driver?.windowClosed()
    }
}

/// A view that somebody else made and keeps.
private struct VrHosted<Hosted: NSView>: NSViewRepresentable {
    let view: Hosted

    func makeNSView(context: Context) -> Hosted { view }
    func updateNSView(_ view: Hosted, context: Context) {}
}

struct VrStreamView: View {
    @ObservedObject var driver: VrStreamDriver
    @ObservedObject var status: VrStreamStatus

    var body: some View {
        VStack(spacing: 0) {
            if let mirror = status.mirror {
                VrHosted(view: mirror)
                    .frame(minWidth: 320, maxWidth: .infinity, minHeight: 300, maxHeight: .infinity)
                    .id(ObjectIdentifier(mirror))
            }
            words
        }
        // The window takes its largest size from this. In full screen that is the screen's, also once the
        // mirror is gone and only the words are left.
        .frame(maxWidth: status.fullScreen ? .infinity : nil, maxHeight: status.fullScreen ? .infinity : nil)
        // Over everything: SwiftUI's own text views would take a captured scroll otherwise.
        .overlay { VrHosted(view: driver.input) }
        .font(.geist(13, relativeTo: .body))
        .tint(.brand)
        .alert(L10n.appleDialFailedTitle, isPresented: Binding(
            get: { status.endMessage != nil }, set: { if !$0 { driver.dismissEnd() } })
        ) {
            Button(L10n.commonOk, role: .cancel) { driver.dismissEnd() }
        } message: {
            Text(status.endMessage ?? "")
        }
    }

    private var words: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 8) {
                if waits { ProgressView().controlSize(.small) }
                Text(headline)
                    .font(.geist(15, .bold, relativeTo: .title3))
            }
            if case .waiting(let missing?) = status.state {
                wrapped(Text(missing.message))
            }
            if let notice = status.notice {
                wrapped(Label(notice, systemImage: "exclamationmark.triangle"))
            }
            if !status.lines.isEmpty {
                VStack(alignment: .leading, spacing: 3) {
                    ForEach(Array(status.lines.enumerated()), id: \.offset) { i, line in
                        Text(line.text)
                            .font(.system(i == 0 ? .caption : .caption2, design: .monospaced))
                            .foregroundStyle(line.role.style)
                    }
                }
                .textSelection(.enabled)
            }
            HStack {
                Spacer()
                Button(waits ? L10n.commonCancel : L10n.commonDisconnect) { driver.stop() }
                    .disabled(driver.live == nil)
            }
        }
        .padding(20)
        .frame(minWidth: 380, alignment: .leading)
    }

    /// A fixed width: the window takes its size from its text, and would not wrap it.
    private func wrapped(_ text: some View) -> some View {
        text
            .frame(width: 340, alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
    }

    private var waits: Bool {
        if case .waiting = status.state { driver.live != nil } else { false }
    }

    var headline: String {
        guard let live = driver.live else { return "" }
        switch status.state {
        case .waiting: return String(localized: L10n.appleVrWaiting)
        case .ending: return ""
        default: return status.words?.headline ?? L10n.appleVrStreaming(host: live.hostName)
        }
    }
}
#endif
