// The Mac app's VR stream: whether one can start, the one that runs, its window on the Mac with
// the stats overlay and a Disconnect button, and how it ends. Every way out reaches the session's
// `stop`: Disconnect, closing the window, sleep and quit. An unplugged headset ends the session
// by itself. Nothing here waits on a stop: the session tears down on its own queue.

#if os(macOS)
import AppKit
import SwiftUI

/// What the driver needs of a VR stream; `VrStreamSession` is one.
public protocol VrStreamControl: AnyObject {
    func start()
    func stop()
    func stats() -> VrStreamStats
}

extension VrStreamSession: VrStreamControl {}

/// What the stream's window shows. Only that window observes it, so a home never redraws for a
/// state or a stats tick.
@MainActor
public final class VrStreamStatus: ObservableObject {
    @Published public internal(set) var state = VrStreamState.openingHeadset
    /// The core's overlay lines at the player's tier, then the VR lines, once a second.
    @Published public internal(set) var lines: [PunktfunkConnection.HudLine] = []
    /// Why the last stream ended, or did not start; nil when the player ended it.
    @Published public internal(set) var endMessage: String?
}

/// What a home observes: whether a VR stream can start, and which host one runs to.
@MainActor
public final class VrStreamDriver: ObservableObject {
    public static let shared = VrStreamDriver(access: VrUsbAccess.current, watches: true)

    /// How long a quit waits for a live stream to end, as `SessionModel.quitAll` waits for its
    /// connections to close.
    static let quitWaitS = 3.0

    public struct Live: Equatable {
        public let hostID: UUID
        public let hostName: String
    }

    /// The host the stream runs to; nil before the first and after each end.
    @Published public private(set) var live: Live?
    public let status = VrStreamStatus()
    private var headset = (display: false, usb: false)

    /// A headset is plugged in, this build may read it, and no VR stream runs.
    public var canStart: Bool { access && headset.display && headset.usb && live == nil }

    private let access: Bool
    private let windows: Bool
    private var watch: VrHeadsetWatch?
    private var session: VrStreamControl?
    /// Counts starts, so a state from an earlier session changes nothing.
    private var generation = 0
    private(set) var window: VrStreamWindow?
    private var timer: Timer?
    private var tier = StatsVerbosity.normal
    private var coreLines: (StatsVerbosity) -> [PunktfunkConnection.HudLine] = { _ in [] }
    private var quitReplies: [(Bool) -> Void] = []
    private var sleepObserver: NSObjectProtocol?

    /// `access`: this build may read the headset (`VrUsbAccess`); without it nothing watches and
    /// nothing starts. `watches` starts the headset watch; `windows` opens the stream's window.
    init(access: Bool, watches: Bool, windows: Bool = true,
         center: NotificationCenter = NSWorkspace.shared.notificationCenter) {
        self.access = access
        self.windows = windows
        sleepObserver = center.addObserver(
            forName: NSWorkspace.willSleepNotification, object: nil, queue: .main
        ) { [weak self] _ in MainActor.assumeIsolated { self?.stop() } }
        guard access, watches else { return }
        // Its first report comes a turn later, so no view sees a change while it draws.
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            watch = VrHeadsetWatch { [weak self] in self?.headsetChanged(display: $0, usb: $1) }
        }
    }

    /// Publishes only when `canStart` changes with it.
    func headsetChanged(display: Bool, usb: Bool) {
        if (access && display && usb && live == nil) != canStart { objectWillChange.send() }
        headset = (display, usb)
    }

    /// Starts a VR stream to the host when `canStart`, and opens its window. `make` builds the
    /// session around the state callback it is handed; when it can't, the window says the
    /// headset is unreachable. `coreLines` gives the connection's own overlay lines at a tier;
    /// `tier` is the player's statistics tier.
    @discardableResult
    public func start(
        hostID: UUID, hostName: String, tier: StatsVerbosity,
        coreLines: @escaping (StatsVerbosity) -> [PunktfunkConnection.HudLine],
        make: (_ onState: @escaping @MainActor (VrStreamState) -> Void) -> VrStreamControl?
    ) -> Bool {
        guard canStart else { return false }
        // The last stream's window may still say how it ended.
        window?.close()
        generation += 1
        let mine = generation
        status.lines = []
        guard let session = make({ [weak self] in self?.changed($0, generation: mine) }) else {
            status.endMessage = String(localized: L10n.appleVrHeadsetUnavailable)
            openWindow()
            return false
        }
        self.session = session
        self.tier = tier
        self.coreLines = coreLines
        live = Live(hostID: hostID, hostName: hostName)
        status.state = .openingHeadset
        status.endMessage = nil
        openWindow()
        let timer = Timer(timeInterval: 1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tick() }
        }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
        session.start()
        return true
    }

    private func openWindow() {
        guard windows else { return }
        window = VrStreamWindow(driver: self)
        window?.show()
    }

    /// Ends the stream; the window closes once it has ended. Returns at once.
    public func stop() { session?.stop() }

    /// A quit with a stream live: stops it, and answers `reply` once it has ended or after
    /// `quitWaitS`. False when no stream runs: the caller quits at once.
    public func terminate(reply: @escaping (Bool) -> Void) -> Bool {
        guard let session else { return false }
        quitReplies.append(reply)
        session.stop()
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.quitWaitS) { [weak self] in
            self?.answerQuit()
        }
        return true
    }

    /// The end's message was read.
    func dismissEnd() {
        status.endMessage = nil
        window?.close()
    }

    /// The window closed, by its close button or by `dismissEnd`.
    func windowClosed() {
        window = nil
        status.endMessage = nil
        stop()
    }

    func tick() {
        guard let session else { return }
        let next = tier == .off ? [] : coreLines(tier) + VrStatsLines.lines(session.stats(), tier: tier)
        if next != status.lines { status.lines = next }
    }

    private func changed(_ state: VrStreamState, generation: Int) {
        guard generation == self.generation, let live else { return }
        guard case .ended(let end) = state else {
            status.state = state
            return
        }
        self.live = nil
        session = nil
        timer?.invalidate()
        timer = nil
        status.lines = []
        answerQuit()
        status.endMessage = end.message(host: live.hostName)
        if status.endMessage == nil { window?.close() }
    }

    private func answerQuit() {
        let replies = quitReplies
        quitReplies = []
        for reply in replies { reply(true) }
    }
}

/// The stream's window on the Mac: what runs, the stats, Disconnect, and how it ended. Not
/// restored at the next launch: a stream never outlives its process.
@MainActor
final class VrStreamWindow: NSObject, NSWindowDelegate {
    private let window: NSWindow
    private weak var driver: VrStreamDriver?

    /// Off screen until `show`.
    init(driver: VrStreamDriver) {
        self.driver = driver
        window = NSWindow(contentViewController: NSHostingController(
            rootView: VrStreamView(driver: driver, status: driver.status)))
        super.init()
        window.title = String(localized: L10n.appleVrWindowTitle)
        window.styleMask = [.titled, .closable, .miniaturizable]
        window.isReleasedWhenClosed = false
        window.isRestorable = false
        window.delegate = self
    }

    func show() {
        window.center()
        window.makeKeyAndOrderFront(nil)
    }

    func close() { window.close() }

    func windowWillClose(_ notification: Notification) {
        window.delegate = nil
        driver?.windowClosed()
    }
}

struct VrStreamView: View {
    @ObservedObject var driver: VrStreamDriver
    @ObservedObject var status: VrStreamStatus

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(headline)
                .font(.geist(15, .bold, relativeTo: .title3))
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
                Button(L10n.commonDisconnect) { driver.stop() }
                    .disabled(driver.live == nil)
            }
        }
        .padding(20)
        .frame(minWidth: 380, alignment: .leading)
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

    private var headline: String {
        guard let live = driver.live else { return "" }
        switch status.state {
        case .openingHeadset, .connecting: return L10n.dialConnectingTo(host: live.hostName)
        case .reconnecting: return String(localized: L10n.noticeReconnecting)
        case .streaming, .ended: return L10n.appleVrStreaming(host: live.hostName)
        }
    }
}
#endif
