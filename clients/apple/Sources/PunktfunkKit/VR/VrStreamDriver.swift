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

@MainActor
public final class VrStreamDriver: ObservableObject {
    public static let shared = VrStreamDriver(access: VrUsbAccess.current, watches: true)

    /// How long a quit waits for a live stream to end, as `SessionModel.quitAll` waits for its
    /// connections to close.
    static let quitWaitS = 3.0

    public struct Live: Equatable {
        public let hostID: UUID
        public let hostName: String
        public var state: VrStreamState
    }

    /// The stream that runs; nil before the first and after each end.
    @Published public private(set) var live: Live?
    /// The core's overlay lines at the player's tier, then the VR lines, once a second.
    @Published public private(set) var lines: [PunktfunkConnection.HudLine] = []
    /// Why the last stream ended, while its window says so; nil when the player ended it.
    @Published public private(set) var endMessage: String?
    @Published private var headset = (display: false, usb: false)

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

    func headsetChanged(display: Bool, usb: Bool) {
        if headset != (display, usb) { headset = (display, usb) }
    }

    /// Starts a VR stream to the host when `canStart`, and opens its window. `make` builds the
    /// session around the state callback it is handed. `coreLines` gives the connection's own
    /// overlay lines at a tier; `tier` is the player's statistics tier.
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
        guard let session = make({ [weak self] in self?.changed($0, generation: mine) }) else {
            return false
        }
        self.session = session
        self.tier = tier
        self.coreLines = coreLines
        live = Live(hostID: hostID, hostName: hostName, state: .openingHeadset)
        endMessage = nil
        lines = []
        if windows { window = VrStreamWindow(driver: self) }
        let timer = Timer(timeInterval: 1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tick() }
        }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
        session.start()
        return true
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
        endMessage = nil
        window?.close()
    }

    /// The window closed, by its close button or by `dismissEnd`.
    func windowClosed() {
        window = nil
        endMessage = nil
        stop()
    }

    func tick() {
        guard let session else { return }
        let next = tier == .off ? [] : coreLines(tier) + VrStatsLines.lines(session.stats(), tier: tier)
        if next != lines { lines = next }
    }

    private func changed(_ state: VrStreamState, generation: Int) {
        guard generation == self.generation, var live else { return }
        guard case .ended(let end) = state else {
            live.state = state
            self.live = live
            return
        }
        self.live = nil
        session = nil
        timer?.invalidate()
        timer = nil
        lines = []
        answerQuit()
        endMessage = end.message(host: live.hostName)
        if endMessage == nil { window?.close() }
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

    init(driver: VrStreamDriver) {
        self.driver = driver
        window = NSWindow(
            contentViewController: NSHostingController(rootView: VrStreamView(driver: driver)))
        super.init()
        window.title = String(localized: L10n.appleVrWindowTitle)
        window.styleMask = [.titled, .closable, .miniaturizable]
        window.isReleasedWhenClosed = false
        window.isRestorable = false
        window.delegate = self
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

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(headline)
                .font(.geist(15, .bold, relativeTo: .title3))
            if !driver.lines.isEmpty {
                VStack(alignment: .leading, spacing: 3) {
                    ForEach(Array(driver.lines.enumerated()), id: \.offset) { i, line in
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
            get: { driver.endMessage != nil }, set: { if !$0 { driver.dismissEnd() } })
        ) {
            Button(L10n.commonOk, role: .cancel) { driver.dismissEnd() }
        } message: {
            Text(driver.endMessage ?? "")
        }
    }

    private var headline: String {
        guard let live = driver.live else { return "" }
        switch live.state {
        case .openingHeadset, .connecting: return L10n.dialConnectingTo(host: live.hostName)
        case .reconnecting: return String(localized: L10n.noticeReconnecting)
        case .streaming, .ended: return L10n.appleVrStreaming(host: live.hostName)
        }
    }
}
#endif
