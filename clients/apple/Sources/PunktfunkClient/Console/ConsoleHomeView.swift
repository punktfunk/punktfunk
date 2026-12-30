// The console as this app mounts it: one Metal view over the shared shell, where the controller
// home goes. Everything inside — home, library, settings, pairing, the host menu —
// is drawn by the console; this view only owns its lifetime and the wiring to the app.

import PunktfunkKit
import PunktfunkShared
import SwiftUI

struct ConsoleHomeView: View {
    @ObservedObject var store: HostStore
    @ObservedObject var model: SessionModel
    @ObservedObject var discovery: HostDiscovery
    @ObservedObject var waker: HostWaker
    @ObservedObject var presets = PresetStore.shared
    /// A shelf to open: at first mount it is where the console starts, later it is a
    /// navigation inside it. Cleared once taken, so it never lingers as an open layer.
    @Binding var entry: LibraryTarget?
    /// Something to say that has no screen of its own — a deep link that went nowhere. The
    /// console shows it as a toast; the app's alert stays out of the way while the console is up.
    @Binding var notice: String?
    /// A pairing asked for outside the console (the trust card's "Pair with PIN…", a Mac host
    /// window): the console's Pair screen takes it. Cleared once taken.
    @Binding var pairing: StoredHost?
    /// A connect to a host with no pin, in place of the app's alert: the console's Pair screen
    /// takes it, with the fingerprints a request for access needs. Cleared once taken.
    @Binding var approval: ApprovalRequest?
    /// A link waiting on the player's word: the console asks, in place of a system alert.
    @Binding var linkConfirm: ContentView.DeepLinkConfirm?
    let runLink: (ContentView.DeepLinkConfirm) -> Void
    /// The console could not be built (no Metal device, or the shell refused).
    let onFailed: () -> Void
    let onPaired: (StoredHost, PairedHost) -> Void
    /// The last argument is the profile the console's own picker chose, and what opens it.
    let connect: (StoredHost, PresetSelection, ConnectFlow.ProfileChoice) -> Void
    let connectDiscovered: (DiscoveredHost) -> Void
    let launchTitle: (LibraryTarget, String, ConnectFlow.ProfileChoice) -> Void
    let connectShelf: (LibraryTarget) -> Void
    let wakeOnly: (StoredHost) -> Void
    /// Cancel on the console's connect card.
    var cancelConnect: () -> Void = {}
    /// "Use as controller" in a host's details: this device becomes a controller for the host.
    var useAsController: (StoredHost, ConnectFlow.ProfileChoice) -> Void = { _, _ in }
    /// The console asked to quit: a Mac's exit question answered yes, or a Back the console
    /// did not take. Only a Mac acts on it (`SideView.quitApp`).
    var onQuit: () -> Void = {}
    /// The host parked the connect for its operator, who sees this device under this code; the
    /// console draws the wait.
    var approvalCode: String?
    /// The window's sides, where the device offers more than one.
    var sides: WindowSides?

    @State private var console: ConsoleModel?
    @AppStorage(DefaultsKey.gamepadUIMode) private var mode = GamepadUIEnvironment.modeWhenConnected

    /// Only the launch hold keeps this console up, so it closes as the hold lets go. A side other
    /// than the window's main one keeps its console whatever the controllers do.
    private var leavesWithHold: Bool {
        if let sides, sides.main.model !== model { return false }
        return !GamepadUIEnvironment.isActive(
            gamepadConnected: GamepadManager.shared.uiPadConnected, enabledSetting: true,
            mode: mode, holdsStream: false)
    }

    var body: some View {
        content
            .ignoresSafeArea()
            .onAppear(perform: start)
            .onDisappear {
                if let console { sides?.consoleLeft(console, on: model.side) }
                console?.detach()
                console = nil
            }
            // The console's host rows read the same sweep as the touch home, and nothing else
            // runs it while the console is up.
            .task {
                await store.keepPresence(
                    discovery: discovery, power: .shared, nowPlaying: .shared)
            }
            .onChange(of: model.phase) { was, now in report(from: was, to: now) }
            .onChange(of: model.pictureText) { _, _ in reportPicture() }
            .onChange(of: approvalCode) { _, code in
                if let code, model.phase == .connecting { console?.awaitingApproval(code: code) }
            }
            .onChange(of: model.errorMessage) { _, message in
                // The app's "Connection failed" alert stays down while the console is up, so the
                // console says it. A console about to close leaves it to the alert.
                guard let message, !message.isEmpty, !leavesWithHold else { return }
                console?.failed(message, pairs: model.pairAgain)
                model.errorMessage = nil
            }
            .onChange(of: notice) { _, text in
                guard let text, !text.isEmpty else { return }
                console?.notice(text)
                notice = nil
            }
            .onChange(of: entry) { _, shelf in
                guard let shelf, let console else { return }
                console.navigate(to: shelf, pin: preset(of: shelf))
                entry = nil
            }
            .onChange(of: pairing?.id) { _, _ in takePairing() }
            .onChange(of: approval?.token) { _, _ in takeApproval() }
            .onChange(of: linkConfirm?.id) { _, _ in takeLinkConfirm() }
            .onChange(of: waker.waking) { _, _ in console?.pushWake() }
    }

    @ViewBuilder private var content: some View {
        if let console {
            ConsoleView(
                bridge: console.bridge, device: console.device, queue: console.queue,
                delegate: console
            )
            #if os(tvOS)
            .modifier(SystemEntryCover(model: console))
            #endif
        } else {
            // Black for the frame before `onFailed` swaps in the app's own UI.
            Color.black
        }
    }

    private func start() {
        guard console == nil else { return }
        let opening = entry
        entry = nil
        guard
            let built = ConsoleModel(
                entry: opening?.host, stream: opening?.stream ?? false,
                pin: opening.flatMap(preset(of:)), store: store,
                discovery: discovery, presets: presets, power: .shared, nowPlaying: .shared,
                waker: waker, side: model.side,
                actions: ConsoleModel.Actions(
                    connect: connect, connectDiscovered: connectDiscovered,
                    launchTitle: launchTitle, connectShelf: connectShelf,
                    useAsController: useAsController, wakeOnly: wakeOnly,
                    cancelConnect: cancelConnect,
                    showStream: { self.model.revealStream() },
                    holding: { held in
                        self.model.consoleHold = held
                        self.model.consoleNav =
                            held ? { [weak console = self.console] in console?.nav($0, pad: $1) } : nil
                    },
                    paired: onPaired, quit: onQuit))
        else {
            entry = opening // the app's own UI takes the shelf, and its stream, instead
            onFailed()
            return
        }
        built.attach()
        built.follow(model)
        if let sides { built.join(sides) }
        console = built
        // `onChange` never sees a session that ended while the console was off screen. Told here,
        // the console says why, and keeps reading what the host runs for a while.
        let message = model.errorMessage ?? ""
        if let host = model.pairAgain {
            built.failed(message, pairs: host)
            model.errorMessage = nil
        } else if !message.isEmpty || NowPlayingStore.shared.settling {
            built.session(.ended, message: message)
            model.errorMessage = nil
        }
        takePairing()
        takeApproval()
        takeLinkConfirm()
    }

    private func takePairing() {
        guard let host = pairing, let console else { return }
        pairing = nil
        console.pair(host)
    }

    private func takeApproval() {
        guard let asked = approval, let console else { return }
        approval = nil
        console.pair(asked.host, pins: asked.pins)
    }

    private func takeLinkConfirm() {
        guard let confirm = linkConfirm, let console else { return }
        console.prompt(
            id: "link", title: String(localized: L10n.linkConfirmTitle), message: confirm.message,
            choices: [confirm.actionTitle, String(localized: L10n.commonCancel)]
        ) { choice in
            // The link may have been replaced while the question was up.
            guard linkConfirm?.id == confirm.id else { return }
            linkConfirm = nil
            if choice == 0 { runLink(confirm) }
        }
    }

    private func preset(of shelf: LibraryTarget) -> StreamPreset? {
        shelf.pinnedPresetID.flatMap { id in presets.presets.first { $0.id == id } }
    }

    /// The stream under the console has its first picture: the console's launch hold counts from it.
    private func reportPicture() {
        if !model.pictureText.isEmpty { console?.firstPicture() }
    }

    /// Where the stream the console asked for stands, in the shell's own vocabulary. Idle is
    /// only news after a session: at launch it is where the app already is. The console hears of
    /// its own pad session through `ConsoleModel.follow`, and of no other.
    private func report(from was: SessionModel.Phase, to now: SessionModel.Phase) {
        guard console?.pad == nil else { return }
        switch now {
        case .connecting, .awaitingTrust: console?.session(.connecting)
        case .streaming:
            console?.session(.streaming)
            // One that the trust card covered decoded before this.
            reportPicture()
        case .idle where was != .idle: console?.session(.ended)
        case .idle, .controlling: break
        }
    }
}

#if os(tvOS)
/// A console field typed on the tvOS keyboard, which is where iPhone typing and dictation
/// live. The model raises it when the console opens a field.
private struct SystemEntryCover: ViewModifier {
    @ObservedObject var model: ConsoleModel

    func body(content: Content) -> some View {
        content.fullScreenCover(item: $model.systemEntry) { entry in
            TVTextEntry(
                title: entry.label, text: entry.text,
                keyboardType: entry.digits ? .numberPad : .default
            ) { text in model.finishEntry(text) }
        }
    }
}
#endif
