// One side of a window on screen: its stream or pad session, its console or the window's own
// home, its launch hold, its connect overlay and every prompt its connect raises. The window
// mounts one per side, keyed by `Side.id`, so mounting another never rebuilds this one's stream.

#if os(macOS)
import AppKit
#endif
import PunktfunkKit
import SwiftUI

struct SideView<Shell: View>: View {
    @ObservedObject var side: Side
    /// Who draws the window, which the window resolves from this side's session.
    let owner: ScreenOwner
    /// The console is the home screen (`ContentView.gamepadUIActive`).
    let console: Bool
    let flow: ConnectFlow
    let discovery: HostDiscovery
    /// The window's shelf to open, which the console takes as its entry.
    @Binding var entry: LibraryTarget?
    /// The window's link notice and link question, which the console asks in its own way.
    @Binding var notice: String?
    @Binding var linkConfirm: ContentView.DeepLinkConfirm?
    let runLink: (ContentView.DeepLinkConfirm) -> Void
    let launchTitle: (LibraryTarget, String, ConnectFlow.ProfileChoice) -> Void
    let connectShelf: (LibraryTarget) -> Void
    /// The window's sides, where the device offers more than one.
    var sides: WindowSides?
    /// The window shows more than this side.
    var split = false
    /// This side has the window's keyboard: it is the one side clicked last.
    var keyboard = true
    /// The window's own home, shown while the console is not.
    @ViewBuilder let shell: Shell

    @ObservedObject private var store = HostStore.shared
    // The raw string is what @AppStorage observes (so cycles from any surface re-render this
    // view); the absent-key default runs the legacy-hudEnabled migration once per init.
    @AppStorage(DefaultsKey.statsVerbosity) private var statsVerbosityRaw
        = StatsVerbosity.current.rawValue
    /// What the screen's rounded corners and the camera take from each side of the session, which
    /// ignores it.
    @State private var safeArea = EdgeInsets()
    /// The window row a keyboard starts at, infinite without one.
    @State private var keyboardTop = CGFloat.infinity

    private var model: SessionModel { side.model }
    private var ring: RingState { side.ring }
    private var waker: HostWaker { side.waker }
    private var flowLife: ConnectFlow.Life { side.flowLife }

    /// The tier the overlay actually shows: the live session's (its preset's, then whatever the
    /// ⌃⌥⇧S/three-finger cycle moved it to) while streaming, the persisted global otherwise.
    private var statsVerbosity: StatsVerbosity {
        model.connection != nil
            ? model.statsVerbosity
            : (StatsVerbosity(rawValue: statsVerbosityRaw) ?? .normal)
    }

    /// The code the host's operator sees, as a paragraph under the approval wait's message.
    private static func codeLine(_ req: ApprovalRequest) -> String {
        guard let code = req.deviceCode, !code.isEmpty else { return "" }
        return "\n\n" + L10n.pairDeviceCode(code: code)
    }

    // The body is split in two — `driven` (the screen plus its lifecycle drivers and sheets) and
    // the prompt chain below. Not a style choice: as ONE expression this blew Swift's
    // type-checker budget on the iOS slice ("unable to type-check in reasonable time"), which
    // macOS builds never reveal. Keep new modifiers on whichever half is shorter.
    var body: some View {
        driven
            // Fresh pair=required / unknown host: the two ways in. An alert, since iOS 26 draws a
            // confirmation dialog as a narrow popover that squeezes this message. "Request Access"
            // is the no-PIN approval path, "Pair with PIN…" the SPAKE2 ceremony. The follow-on
            // presentation waits a tick so this alert is fully dismissed first.
            .alert(
                L10n.pairRequiredTitle,
                isPresented: approvalChoicePresented,
                presenting: side.approvalChoice
            ) { req in
                // A request names the certificate the host must show. A typed host has none.
                if req.pins != nil {
                    Button(L10n.pairRequestAccess) {
                        DispatchQueue.main.async { flow.requestAccess(req) }
                    }
                }
                Button(L10n.pairUsePin) {
                    DispatchQueue.main.async {
                        store.keep(req.host)
                        side.pairThen = req.thenConnect
                        side.pairingTarget = req.host
                    }
                }
                Button(L10n.commonCancel, role: .cancel) {}
            } message: { req in
                Text(
                    req.said ?? L10n.pairRequiredBody(host: req.host.displayName) + "\n\n"
                        + String(
                            localized: req.pins == nil
                                ? L10n.pairIntroPinOnly : L10n.pairIntro))
            }
            // One "Connection failed" surface for every home screen (touch grid, gamepad launcher)
            // and platform — SessionModel funnels all connect/session errors into `errorMessage`.
            // One that asks for a new pairing opens it from here.
            .alert(L10n.appleDialFailedTitle, isPresented: connectionErrorPresented) {
                if let host = model.pairAgain {
                    Button(L10n.appleHostcardPairAgainWithPin) {
                        DispatchQueue.main.async { side.pairingTarget = host }
                    }
                }
                Button(L10n.commonOk, role: .cancel) {}
            } message: {
                Text(model.errorMessage ?? "")
            }
            // The delegated-approval wait: the host holds the request until the operator approves
            // it. Cancel returns the UI at once and ends a dial the host parked (`cancelApproval`).
            // Up only with the code in hand: an alert keeps the text it came up with.
            .alert(
                L10n.pairWaitingForApproval,
                isPresented: awaitingApprovalPresented,
                presenting: side.awaitingApproval
            ) { req in
                Button(L10n.commonCancel, role: .cancel) { flow.cancelApproval(req) }
            } message: { req in
                Text(L10n.dialApproveNoPin(host: req.host.displayName) + Self.codeLine(req))
            }
            // Who is playing: shown by a connect when its host lists several profiles.
            .sheet(item: $side.profileAsk) { ProfilePickerView(ask: $0) }
            // The seat of the picked profile is starting; the dial follows once it is up.
            .sheet(item: $side.seatWait) { SeatWaitView(wait: $0) }
            .sheet(item: $side.unlockAsk) { UnlockPromptView(ask: $0) }
            .modifier(TakeOverPrompt(ask: $side.takeOverAsk))
            .modifier(JoinPrompt(side: side, flow: flow))
    }

    private var driven: some View {
        ZStack {
            // The stream view's structural identity MUST be stable across the
            // awaiting-trust → streaming transition: recreating it restarts the pump,
            // which has then already missed the opening IDR (infinite GOP — no other
            // keyframe ever comes) and decodes nothing. So: one branch per connection,
            // trust prompt as an overlay.
            if model.connection != nil {
                sessionView
                    #if os(iOS)
                    .modifier(SendTextBar(model: model, shown: owner.streamTakesInput))
                    #endif
            }
            if model.phase == .controlling {
                ControllerScreen(model: model)
            }
            // The console stays mounted over the stream while its launch hold is up.
            if owner.showsHome {
                home
            }
        }
        // The launch hold rides OVER this switch, because it starts before it: the cover leaves
        // its shelf tile at the tap, while `home` is still up, and the swap to `sessionView`
        // happens behind it. Mounting is instant (the view fades its own backdrop in over the
        // shelf — that fade IS the transition); only the reveal fades out.
        .overlay {
            if let hold = model.launchHold {
                LaunchHoldView(
                    entry: hold.entry, host: model.activeHost,
                    connecting: model.connection == nil, windowWait: model.launchWindowWait,
                    start: model.startStage?.line, download: model.launchDownload,
                    sourceRect: hold.sourceRect,
                    onShow: { model.revealStream() })
                    .overFlatPicture()
                    // Its own view per launch — a reused one keeps the last flight's state.
                    .id(hold.seq)
                    .transition(.asymmetric(insertion: .identity, removal: .opacity))
            }
        }
        .animation(.easeInOut(duration: 0.3), value: model.launchHold)
        .onAppear {
            flowLife.open()
            // A plain connect the host parked for its operator gets the request-access wait.
            // Weak: the model holds this hook for its whole life, and the side holds the model.
            // A joined host's wait shows the code on the join's sheet instead, for a redial too.
            model.onAwaitingApproval = { [weak side = side] host, code in
                guard let side else { return }
                if host.invite != nil {
                    if side.join == nil { side.join = InviteJoin(waitingFor: host, code: code) }
                    side.join?.waiting(code: code)
                } else if side.awaitingApproval == nil {
                    side.awaitingApproval = ApprovalRequest(
                        host: host, pins: nil, viaDial: true, deviceCode: code)
                }
            }
            model.onJoinFailed = { [weak side = side] error in
                guard side?.join != nil else { return false }
                side?.join?.failed(error)
                return true
            }
            model.currentRecord = { [store] id in store.hosts.first { $0.id == id } }
        }
        // A Settings change to the stored tier moves a live session too.
        .onChange(of: statsVerbosityRaw) { _, raw in
            model.setStatsVerbosity(StatsVerbosity(rawValue: raw) ?? .normal)
        }
        // The in-stream cycle (⌃⌥⇧S, the three-finger tap, a pad chord) moves only the session
        // it names, never the stored tier.
        .onReceive(NotificationCenter.default.publisher(for: .punktfunkStatsCycled)) { note in
            guard let conn = model.connection, note.object == nil || note.object as AnyObject === conn
            else { return }
            model.cycleStats()
        }
        .onChange(of: model.phase) { _, phase in
            // A parked dial that streamed, failed or was cancelled has nothing left to wait for.
            if side.awaitingApproval?.viaDial == true, phase != .connecting {
                side.awaitingApproval = nil
            }
            // One that streams while the app is away is settled on its return (`ContentView`).
            if phase == .streaming, side.join?.isAway != true { side.join = nil }
            switch phase {
            case .streaming:
                #if os(iOS) || os(visionOS)
                side.showTouchExit = true // the off-tier exit disc's 8 s window, per session start
                #endif
                ring.close()
                ring.native = model.connection.map { // the sheet's Native: this session's Welcome
                    RingNav.Mode(width: $0.width, height: $0.height, hz: $0.refreshHz)
                }
                // Host-action slots are pre-fetched here, never when the ring opens (§3.1).
                if let host = model.activeHost { HostPowerStore.shared.refresh(host) }
                // The remote's short Back opens the ring in the middle of the stage; a pad's
                // Quick actions shortcut does the same through `onShortcut`. While it is up the
                // pad belongs to it.
                model.onRingChord = { [ring] pad in ring.chordToggle(pad: pad) }
                model.onShortcut = { [weak model, ring] action, phase, pad in
                    model?.runShortcut(action, phase, pad: pad, ring: ring)
                }
                model.onRingNav = { [weak model, ring] nav, pad in
                    if let map = model?.mapNav { map(nav, pad) } else { ring.nav(nav) }
                }
                // A session actually started — remember it on the card ("Connected … ago"
                // plus the accent ring on the most recent host).
                guard let host = model.activeHost else { break }
                // The session's Welcome names the library's port without an mDNS advert, so a
                // host reached by address over a VPN has one too. 0 is not advertised.
                let liveMgmtPort = model.connection?.hostMgmtPort
                // The host's ML-DSA-87 pin this connect learned, kept on the record.
                let learnedPQ = model.connection?.pqPin
                // For a host reached without an advert, as for the library's port.
                let offersVr = model.connection?.hostOffersVr
                let store = store
                // On the next run-loop turn: a store write inside `.onChange` publishes from
                // within a view update.
                DispatchQueue.main.async {
                    store.markConnected(
                        host.id, mgmtPort: liveMgmtPort, pqPin: learnedPQ, offersVr: offersVr)
                }
            case .controlling:
                guard let host = model.activeHost, let learned = model.padHostFacts else { break }
                let store = store
                // On the next run-loop turn, as above. Nothing here speaks of VR.
                DispatchQueue.main.async {
                    store.markConnected(host.id, mgmtPort: learned.mgmtPort, pqPin: learned.pqPin)
                }
            default:
                break
            }
        }
        .onDisappear { // window closed mid-session or mid-wake (Cmd+N spawns more)
            waker.cancel() // its onOnline would dial for a window that is gone
            flowLife.close() // and so would the connect flow's deferred work
            model.disconnect()
        }
        // On the outer view so the sheet survives the trust-prompt → home transition
        // (the trust card's "Pair with PIN…" disconnects first).
        #if !os(tvOS)
        // The touch UI's pairing sheet. The console pairs on its own screen, so the sheet hides
        // while the console owns the screen (see `touchPairingTarget`).
        .sheet(item: touchPairingTarget) { host in
            PairSheet(host: host) { paired in side.handlePaired(host, paired, store: store) }
        }
        #endif
    }

    /// The pairing sheet's item. On iOS it hides while the gamepad shell presents the pair screen
    /// in place — the same proxy the library uses, and for the same reason: every writer keeps
    /// writing `pairingTarget`, and whichever presentation the current mode owns picks it up.
    /// macOS has no shell, so the sheet stays and switches its CONTENT by mode instead.
    private var touchPairingTarget: Binding<StoredHost?> {
        #if os(macOS)
        Binding(
            get: { owner.consoleOwnsScreen ? nil : side.pairingTarget },
            set: { side.pairingBinding.wrappedValue = $0 })
        #else
        Binding(
            get: { console ? nil : side.pairingTarget },
            set: { side.pairingBinding.wrappedValue = $0 })
        #endif
    }

    // Presentation flags for the prompt chain, extracted from their `.alert`/`.confirmationDialog`
    // calls so each manual get/set Binding type-checks on its own instead of inflating the body's
    // budget (inline, they tip SwiftUI's per-expression limit — see the note above `body`).

    private var approvalChoicePresented: Binding<Bool> {
        Binding(
            get: { side.approvalChoice != nil && !owner.consoleOwnsScreen },
            set: { if !$0 { side.approvalChoice = nil } })
    }

    private var awaitingApprovalPresented: Binding<Bool> {
        Binding(
            get: { side.awaitingApproval?.deviceCode != nil && !owner.consoleOwnsScreen },
            set: { if !$0 { side.awaitingApproval = nil } })
    }

    private var connectionErrorPresented: Binding<Bool> {
        Binding(
            get: { owner.showsError },
            set: { if !$0 { model.errorMessage = nil } })
    }

    private var home: some View {
        // The full-screen connect takeover rides over BOTH home UIs (and the pre-connect window is
        // still `home`, so it covers the whole dial → wake → online → connect sequence): instant
        // "Connecting…" feedback on any dial, flowing seamlessly into the "Waking…" wait if the host
        // turns out to be asleep.
        Group {
            if console {
                consoleView
            } else {
                shell
            }
        }
        #if os(tvOS)
        // The focus engine only enters the takeover once nothing under it can hold focus;
        // then Menu reaches the overlay's `.onExitCommand` instead of the launcher — or the app.
        // Never while the console owns the screen: disabling its view would stop the very
        // input it draws the connect card for.
        .disabled(
            !owner.consoleOwnsScreen
                && (connectingOverlayName != nil || waker.waking != nil
                    || model.launchHold != nil))
        #endif
        .overlay {
            // The console draws its own dial, wake wait and launch hold.
            if !owner.consoleOwnsScreen {
                ConnectOverlay(
                    connectingHostName: connectingOverlayName,
                    waker: waker,
                    onCancelConnect: { flow.cancelConnect() })
                    // The overlay's own fade needs a driver to run on.
                    .animation(
                        .easeOut(duration: 0.2),
                        value: connectingOverlayName != nil || waker.waking != nil)
            }
        }
    }

    /// The host label for the connect takeover's "Connecting…" phase (`ConnectPlan.takeover`).
    private var connectingOverlayName: String? {
        ConnectPlan.takeover(
            phase: model.phase, dialing: model.activeHost?.displayName,
            asking: flowLife.asking.flatMap { $0.late ? $0.hostName : nil }
                ?? side.awaitingApproval?.host.displayName,
            redialing: model.redial?.host.displayName,
            approvalWait: side.awaitingApproval?.deviceCode != nil || side.join?.isShown == true,
            launchHold: model.launchHold != nil)
    }

    /// The shared console (`pf-console-ui`): home, library, settings,
    /// pairing and the host menu are all drawn by it, so this branch mounts nothing else. A
    /// shelf written while it is up is a navigation inside it, not a presentation over it.
    private var consoleView: some View {
        ConsoleHomeView(
            store: store, model: model, discovery: discovery, waker: waker,
            entry: $entry, notice: $notice, pairing: side.pairingBinding,
            approval: $side.approvalChoice, linkConfirm: $linkConfirm, runLink: runLink,
            onFailed: { side.consoleFailed = true },
            onPaired: { side.handlePaired($0, $1, store: store) },
            connect: { flow.connect($0, preset: $1, profile: $2) },
            connectDiscovered: flow.connectDiscovered,
            launchTitle: launchTitle, connectShelf: connectShelf,
            wakeOnly: { flow.wakeOnly($0) }, cancelConnect: { flow.cancelConnect() },
            useAsController: { flow.connect($0, profile: $1, controller: true) },
            onQuit: Self.quitApp,
            approvalCode: side.awaitingApproval?.deviceCode, sides: sides)
    }

    /// The console's exit question was answered yes. Only a Mac asks it: no other Apple app
    /// may close itself.
    static func quitApp() {
        #if os(macOS)
        NSApplication.shared.terminate(nil)
        #endif
    }

    // MARK: - Session

    private var sessionView: some View {
        let pendingFingerprint: Data? = {
            if case .awaitingTrust(let pins) = model.phase { return pins.certificate }
            return nil
        }()
        return ZStack {
            StreamScene(
                model: model, ring: ring,
                captureEnabled: owner.streamTakesInput, keyboard: keyboard, split: split,
                statsVerbosity: statsVerbosity, safeArea: safeArea, keyboardTop: keyboardTop,
                showTouchExit: $side.showTouchExit)
                // Blur the live stream during the trust prompt (heavy) and during a resize (lighter
                // — the deliberate "hold on" while the host rebuilds its pipeline and the decoder
                // re-inits on the new-mode IDR). Only the resize blur animates; the trust blur snaps
                // (its own overlay handles the transition).
                .blur(radius: pendingFingerprint != nil ? 32 : (model.resizing ? 16 : 0))
                .animation(.easeInOut(duration: 0.22), value: model.resizing)
                .overlay {
                    if pendingFingerprint != nil {
                        Color.black.opacity(0.45).overFlatPicture()
                    }
                }
                // The resize spinner rides over the blurred stream, never under the trust prompt,
                // and never hit-tests, so window-drag resizes keep steering. Mounted ONLY while a
                // resize is live, so no view stays above the CAMetalLayer. Its fade rides the
                // call-site transition, not `if active`.
                .overlay {
                    if pendingFingerprint == nil, model.resizing {
                        ResizeIndicatorView(active: true)
                            .overFlatPicture()
                            .transition(.opacity.combined(with: .scale(scale: 0.92)))
                    }
                }
                .animation(.easeInOut(duration: 0.22), value: model.resizing)
                // Before the first picture: what the host waits on, over the black stream.
                .overlay {
                    if pendingFingerprint == nil, !model.resizing, let stage = model.startStage {
                        ResizeIndicatorView(active: true, caption: Text(stage.line))
                            .overFlatPicture()
                            .transition(.opacity)
                    }
                }
                .animation(.easeInOut(duration: 0.22), value: model.startStage)
            // Its own animation scope: the blur above must not animate.
            Group {
                if let fp = pendingFingerprint {
                    TrustCardView(
                        fingerprint: fp,
                        onCancel: { model.rejectTrust() },
                        onTrust: {
                            if let pins = model.confirmTrust(), let host = model.activeHost {
                                store.pin(host.id, fingerprint: pins.name, pqPin: pins.pq)
                            }
                        },
                        onPairInstead: {
                            let host = model.activeHost
                            model.rejectTrust()
                            side.pairingTarget = host
                        })
                        .overFlatPicture()
                }
            }
            .animation(.easeOut(duration: 0.2), value: pendingFingerprint != nil)
        }
        #if os(macOS)
        // A side of a split window is as small as the board makes it.
        .frame(minWidth: split ? nil : 640, minHeight: split ? nil : 360)
        .background(Color.black)
        // Edge-to-edge: FullscreenController hides the title bar for a session, and the panel
        // fullscreen covers the camera housing on purpose (a thin top-centre strip occluded).
        .ignoresSafeArea()
        #elseif os(iOS) || os(visionOS)
        // Streaming is immersive: edge-to-edge under the status bar and home
        // indicator, both hidden for the session (they return with the hosts grid).
        .background(Color.black)
        .ignoresSafeArea()
        .onGeometryChange(for: EdgeInsets.self) { $0.safeAreaInsets } action: { safeArea = $0 }
        .ignoresSafeArea(.keyboard) // typing must not move the statistics
        // Out here the safe area ends at the keyboard. Its key row alone hides next to nothing.
        .onGeometryChange(for: CGFloat.self) {
            $0.safeAreaInsets.bottom > 100 ? $0.frame(in: .global).maxY : .infinity
        } action: { keyboardTop = $0 }
        .statusBarHidden(true)
        .persistentSystemOverlays(.hidden)
        #else
        .background(Color.black)
        .ignoresSafeArea()
        // Swallow Menu/B during a session: a pad's B is also this UIKit menu press, and unhandled
        // it bubbles out and suspends the app. B still reaches the host via GamepadCapture. The
        // exits are deliberate holds of 1 s: the remote's Back (SiriRemotePointer) and the pad's
        // L1+R1+Start+Select (GamepadCapture), both named by the start-of-stream banner.
        .onExitCommand {}
        #endif
    }
}

/// A side's join through an invite: its sheet, and a dial for each attempt it asks for. A modifier
/// of its own, off the side's type-checker budget.
private struct JoinPrompt: ViewModifier {
    @ObservedObject var side: Side
    let flow: ConnectFlow

    func body(content: Content) -> some View {
        #if os(iOS) || os(macOS)
        content
            .sheet(item: shown) { join in
                JoinSheet(
                    join: join, onJoin: { side.join?.join() }, onCancel: { flow.cancelJoin() })
            }
            .onChange(of: side.join?.attempt) { _, attempt in
                if attempt != nil, let join = side.join { flow.dial(join) }
            }
            // A dial that never started says why through the model alone.
            .onChange(of: side.model.errorMessage) { _, why in
                guard let why, side.join?.isDialing == true else { return }
                side.join?.refused(why)
                side.model.errorMessage = nil
            }
        #else
        content
        #endif
    }

    private var shown: Binding<InviteJoin?> {
        Binding(
            get: { side.join.flatMap { $0.isShown ? $0 : nil } },
            set: { if $0 == nil, side.join?.isShown == true { flow.cancelJoin() } })
    }
}
