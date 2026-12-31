// The window: fullscreen, the start screen, deep links, the menu bar's session commands, host
// window requests and this app's own home (HomeView in the Mac shell or the touch tabs). Its side
// (`Side`, drawn by `SideView`) holds the session, the console, the ring and the connect prompts.
// The connect, trust and wake flow (ConnectFlow) and the live stream (StreamScene) live in their
// own files.

#if os(macOS)
import AppKit
#endif
import PunktfunkKit
import SwiftUI

struct ContentView: View {
    /// The window's sides, each with its session, ring, wake wait and connect prompts. Only a
    /// Mac offers more than one.
    @StateObject private var sides = WindowSides()
    /// The side the window's links and fullscreen act on.
    private var side: Side { sides.main }
    private var model: SessionModel { side.model }
    private var ring: RingState { side.ring }
    private var waker: HostWaker { side.waker }
    private var flowLife: ConnectFlow.Life { side.flowLife }
    @ObservedObject private var store = HostStore.shared
    /// The settings-preset catalog (design/client-settings-profiles.md §4.2) — read at every
    /// connect to resolve the session's `EffectiveSettings`, and edited by the settings surface.
    @ObservedObject private var presets = PresetStore.shared
    @StateObject private var discovery = HostDiscovery()
    // The dev auto-connect hook (DEBUG-only — see `autoConnectIfAsked`) writes these three, so
    // they stay observed here; every OTHER stream setting reaches a session through
    // `EffectiveSettings`, resolved once per connect.
    @AppStorage(DefaultsKey.streamWidth) private var width = SettingDefault.streamWidth
    @AppStorage(DefaultsKey.streamHeight) private var height = SettingDefault.streamHeight
    @AppStorage(DefaultsKey.streamHz) private var hz = SettingDefault.streamHz
    @AppStorage(DefaultsKey.fullscreenWhileStreaming) private var fullscreenWhileStreaming =
        SettingDefault.fullscreenWhileStreaming
    @AppStorage(DefaultsKey.fullscreenAlways) private var fullscreenAlways = SettingDefault.fullscreenAlways
    /// Fullscreen-while-streaming is presetable (a Game preset goes fullscreen, a Work one
    /// doesn't), so a live session obeys ITS value and the host list obeys the global.
    private var fullscreenForSession: Bool {
        model.connection != nil ? model.settings.fullscreenWhileStreaming : fullscreenWhileStreaming
    }
    /// The window is in a fullscreen THIS app drove it into (FullscreenController owns it).
    @State private var appDrivenFullscreen = false
    @State private var showAddHost = false
    /// A `punktfunk://` deep link (widget / Siri / Shortcuts) couldn't be honored — unknown host, or
    /// a live session is already up. Surfaced as an informational alert (distinct from the
    /// "Connection failed" one, which is for actual connect errors).
    @State private var deepLinkNotice: String?
    /// A `punktfunk://` deep link that named a saved host by something GUESSABLE — its display
    /// name, its address, or the `host=` recovery parameter — instead of by its stable record id.
    /// Anything that can open a URL can guess "Gaming PC", so the link's action waits for this
    /// confirmation; a link that names the id (every shortcut this app emits) still runs on its own.
    struct DeepLinkConfirm {
        /// Which question an answer belongs to: a newer link replaces the one on screen.
        let id = UUID()
        let host: StoredHost
        let launch: String?
        let preset: PresetSelection
        /// A `browse` link: open the host's library instead of dialing it.
        let browse: Bool
        /// The link's `as=`: the host profile to play as, this connect only.
        var asProfile: String?

        var actionTitle: String {
            String(localized: browse ? L10n.appleLinkOpenLibrary : L10n.commonConnect)
        }
        /// Where the connect goes. A host joined through an invite may have no address.
        private var route: String { host.invite?.cardLine ?? host.address }
        var message: String {
            var paragraphs =
                browse
                ? [L10n.appleLinkConfirmAsksLibrary(host: host.displayName)]
                : [L10n.linkConfirmAsks(host: host.displayName, address: route)]
            if !browse, let launch { paragraphs.append(L10n.linkConfirmLaunch(game: launch)) }
            paragraphs.append(String(localized: L10n.linkConfirmGuessable))
            return paragraphs.joined(separator: "\n\n")
        }
    }
    @State private var deepLinkConfirm: DeepLinkConfirm?
    #if os(iOS)
    /// Owns the Live Activity for the running session (Lock Screen / Dynamic Island). Driven from
    /// the session model's published state below; iPhone/iPad only.
    @State private var liveActivity = SessionActivityController()
    @State private var joinHold = JoinHold()
    #endif
    @State private var speedTestTarget: StoredHost?
    @State private var libraryTarget: LibraryTarget?
    /// The start screen's stream, once the touch or Mac UI took it. A pad arriving while that
    /// connect still waits on who plays hands it to the console (`handStartToConsole`).
    @State private var startStream: LibraryTarget?
    #if os(iOS) || os(visionOS) || os(tvOS)
    /// The touch and TV UIs' tab. A written `libraryTarget` lands on the Library tab.
    @State private var touchTab: TouchTab = .hosts
    #endif
    #if os(iOS) || os(visionOS)
    /// What the search tab is looking for.
    @State private var librarySearch = ""
    #endif
    @AppStorage(DefaultsKey.libraryShelf) private var libraryShelfID = ""
    #if os(macOS)
    /// The Mac's source-list selection. A written `libraryTarget` opens the Library row on it.
    @State private var macDestination: MacDestination = .hosts
    /// What a host window hands over: this window streams, browses, wakes and pairs for it.
    @ObservedObject private var hostRouter = MacHostRouter.shared
    @Environment(\.openWindow) private var openWindow
    /// `.key` while this window is the one in front.
    @Environment(\.controlActiveState) private var controlActiveState
    #endif
    #if os(macOS)
    /// Whether the hosting window is native-fullscreen right now (reported by
    /// FullscreenController). Holds the error alert back while a fullscreen we drove leaves.
    @State private var isFullscreen = false
    /// The fullscreen edge and ownership, outliving the controller views SwiftUI rebuilds.
    @State private var fullscreenEdge = FullscreenController.Edge()
    #endif

    // A connected controller (+ the Settings toggle) swaps the whole home screen for the console
    // (ConsoleHomeView) instead of retrofitting HomeView's touch/desktop UI — see `home` below.
    // On tvOS the same screens are focus-engine-driven, so the Siri Remote keeps working;
    // with no (extended) controller attached tvOS falls back to HomeView.
    @ObservedObject private var gamepadManager = GamepadManager.shared
    @AppStorage(DefaultsKey.gamepadUIEnabled) private var gamepadUIEnabled = SettingDefault.gamepadUIEnabled
    /// When the switch above takes over — "connected" (default) or "always". See
    /// `GamepadUIEnvironment`.
    @AppStorage(DefaultsKey.gamepadUIMode) private var gamepadUIMode =
        GamepadUIEnvironment.modeWhenConnected
    /// Auto-wake on connect (Settings → General). On: a dial to an offline saved host fires
    /// Wake-on-LAN up front and falls into the "Waking…" wait if the dial fails. Off: connects
    /// go straight through with no wake. The explicit "Wake Host" action is unaffected either way.
    @AutoWake private var autoWakeEnabled
    /// Where a bare launch opens (`StartIn`, Settings → Library). Hosts opens the host list,
    /// Library the default host's shelf, Stream also dials its desktop. Resolved once per
    /// process by `applyStartScreen`, never on foregrounding — see `startApplied`.
    @AppStorage(DefaultsKey.startIn) private var startInRaw = SettingDefault.startIn
    /// Which host that is, when several are paired. Empty until somebody picks one; with exactly
    /// one paired host the default is derived and this stays empty.
    @AppStorage(DefaultsKey.defaultHost) private var defaultHostID = ""
    /// The start screen is a once-per-process decision, so a second window never re-runs it. Set
    /// by `applyStartScreen` and by `handleDeepLink`, so whichever fires first on a cold start
    /// wins and the other stands down.
    @MainActor private static var startApplied = false
    /// Background keep-alive (Settings → General; touch and TV, not macOS). Off: backgrounding a
    /// live session ends it. On: it keeps audio + the connection alive and drops video,
    /// auto-disconnecting after `backgroundTimeoutMinutes` (`BackgroundPolicy.decide`).
    @AppStorage(DefaultsKey.backgroundKeepAlive) private var backgroundKeepAlive = SettingDefault.backgroundKeepAlive
    @AppStorage(DefaultsKey.backgroundTimeoutMinutes) private var backgroundTimeoutMinutes =
        SettingDefault.backgroundTimeoutMinutes
    /// scenePhase drives the keep-alive: use THIS, not the willResignActive observers — resign-active
    /// also fires for Control Center / app-switcher peeks, where the disconnect timer must not start.
    @Environment(\.scenePhase) private var scenePhase

    /// Who draws the window, this app or the console, and what each hand-off shows.
    private var owner: ScreenOwner {
        #if os(macOS)
        let fullscreen = isFullscreen
        #else
        let fullscreen = false
        #endif
        return ScreenOwner.resolve(
            console: gamepadUIActive, phase: model.phase, live: model.connection != nil,
            consoleHold: model.consoleHold, launchHold: model.launchHold != nil,
            error: model.errorMessage != nil,
            fullscreen: fullscreen, appDrivenFullscreen: appDrivenFullscreen,
            fullscreenAlways: fullscreenAlways)
    }

    /// A console that could not be built hands the screen back to this app's own UI.
    private var gamepadUIActive: Bool {
        !side.consoleFailed
            && GamepadUIEnvironment.isActive(
                gamepadConnected: gamepadManager.uiPadConnected, enabledSetting: gamepadUIEnabled,
                mode: gamepadUIMode, holdsStream: model.consoleHold)
    }

    // The body is split in two, `driven` and the link prompts below: as ONE expression it blew
    // Swift's type-checker budget on the iOS slice, which macOS builds never reveal. Keep new
    // modifiers on whichever half is shorter.
    var body: some View {
        driven
            #if os(iOS) || os(visionOS)
            // Full Keyboard Access is noticed here, before any stream (`FullKeyboardAccessProbe`).
            .background { FullKeyboardAccessProbe() }
            #endif
            // Informational deep-link outcome (unknown host, a refused preset, already
            // streaming). Not an error.
            .alert(L10n.linkRefusedTitle, isPresented: deepLinkNoticePresented) {
                Button(L10n.commonOk, role: .cancel) {}
            } message: {
                Text(deepLinkNotice ?? "")
            }
            // A link that named a saved host by a guessable reference: the dial (or the library)
            // happens on the user's word rather than on the link's.
            .alert(
                L10n.linkConfirmTitle,
                isPresented: deepLinkConfirmPresented,
                presenting: deepLinkConfirm
            ) { confirm in
                Button(confirm.actionTitle) { runDeepLinkConfirm(confirm) }
                Button(L10n.commonCancel, role: .cancel) {}
            } message: { confirm in
                Text(confirm.message)
            }
            #if os(iOS)
            // A phone holds landscape under both; `home` shows the console.
            .onChange(of: owner.showsConsole, initial: true) { _, shown in
                LandscapeLock.console = shown
            }
            .onChange(of: model.connection != nil, initial: true) { _, up in
                LandscapeLock.streaming = up
            }
            #endif
            #if os(visionOS)
            // The Home sits on the system glass; a stream is a square-cornered rectangle, like
            // the monitor it shows.
            .glassBackgroundEffect(displayMode: model.phase == .streaming ? .never : .always)
            #endif
    }

    /// The confirmed link's action: exactly what a `.known` (id-referenced) link would have done,
    /// one tap later.
    private func runDeepLinkConfirm(_ confirm: DeepLinkConfirm) {
        deepLinkConfirm = nil
        if confirm.browse {
            libraryTarget = LibraryTarget(host: confirm.host, preset: confirm.preset)
        } else {
            flow.connect(
                confirm.host, launchID: confirm.launch, preset: confirm.preset,
                profile: .ask(link: confirm.asProfile), fromLink: true)
        }
    }

    /// The window's sides. Off a Mac, or with one side, it is that side alone, at the window's
    /// size. Split, each side takes its part of the board; a side keyed by its id keeps its
    /// view, and so its stream, while another opens or closes beside it.
    @ViewBuilder private var sidesLayer: some View {
        #if os(macOS)
        ZStack(alignment: .topLeading) {
            ForEach(sides.all) { s in
                let part = sides.rect(of: s)
                sideView(s)
                    .frame(width: part?.width, height: part?.height)
                    // Split, a press into a side gives it the keyboard first.
                    .background {
                        if part != nil { SideClicks { [sides] in sides.click(s) } }
                    }
                    .offset(x: part?.minX ?? 0, y: part?.minY ?? 0)
                    .overlay(alignment: .topLeading) {
                        if let shown = sides.players[s.id], let part {
                            SidePlayers(shown: shown)
                                .frame(width: part.width, height: part.height)
                                .offset(x: part.minX, y: part.minY)
                        }
                    }
            }
            if let o = sides.overlay {
                let part = sides.overlayRect
                ConsoleView(
                    bridge: o.bridge, device: o.device, queue: o.queue, delegate: o, mapOnly: true
                )
                // The view keeps the bridge it was made with: a new overlay gets a new view.
                .id(ObjectIdentifier(o))
                .frame(width: part?.width, height: part?.height)
                .offset(x: part?.minX ?? 0, y: part?.minY ?? 0)
                .ignoresSafeArea()
            }
        }
        // While split the window never gets smaller than its sides can lay out, nor larger
        // than its screen shows.
        .frame(
            minWidth: sides.smallest?.width, maxWidth: .infinity,
            minHeight: sides.smallest?.height, maxHeight: .infinity, alignment: .topLeading)
        .background(ScreenRoom(sides: sides, full: isFullscreen))
        .onGeometryChange(for: CGSize.self) { $0.size } action: { sides.resize($0) }
        #else
        sideView(side)
        #endif
    }

    /// One side. The main side carries the window's links and its own home; every other side
    /// opened as a console and stays one.
    private func sideView(_ s: Side) -> some View {
        let isMain = s === side
        let flow = flow(for: s)
        return SideView(
            side: s, owner: isMain ? owner : sideOwner(s), console: isMain ? gamepadUIActive : !s.consoleFailed,
            flow: flow, discovery: sides.discovery(for: s, main: discovery),
            entry: isMain ? $libraryTarget : .constant(nil),
            notice: isMain ? $deepLinkNotice : .constant(nil),
            linkConfirm: isMain ? $deepLinkConfirm : .constant(nil),
            runLink: runDeepLinkConfirm,
            launchTitle: { shelf, id, profile in
                if isMain {
                    launch(shelf, id, profile: profile)
                } else {
                    flow.connect(shelf.host, launchID: id, preset: shelf.preset, profile: profile)
                }
            },
            connectShelf: { shelf in
                if isMain {
                    connectFromShelf(shelf)
                } else {
                    flow.connect(shelf.host, preset: shelf.preset, fromLibrary: true)
                }
            },
            sides: sides, split: sides.split, keyboard: sides.keyboardSide === s
        ) {
            home(of: s, flow: flow)
        }
        // The side's own identity: another side mounting beside it never rebuilds its stream.
        .id(s.id)
    }

    /// What a side shows when its console is down. Only the main side shows the window's home and
    /// takes its links; any other side shows its own host list.
    @ViewBuilder private func home(of s: Side, flow: ConnectFlow) -> some View {
        #if os(macOS)
        if s === side {
            shell
        } else {
            SideHome(side: s, flow: flow, discovery: sides.discovery(for: s, main: discovery))
        }
        #else
        shell
        #endif
    }

    /// Who draws a side other than the main one, which always shows the console.
    private func sideOwner(_ s: Side) -> ScreenOwner {
        ScreenOwner.resolve(
            console: !s.consoleFailed, phase: s.model.phase, live: s.model.connection != nil,
            consoleHold: s.model.consoleHold, launchHold: s.model.launchHold != nil,
            error: s.model.errorMessage != nil,
            fullscreen: false, appDrivenFullscreen: false, fullscreenAlways: false)
    }

    private var driven: some View {
        sidesLayer
        .onAppear {
            // Every controller is on the window's one side.
            GamepadManager.shared.place(window: sides.window, .one(side.id))
            DemoMode.resume(in: store)
            autoConnectIfAsked()
            // An intent that ran before this window subscribed. Ahead of the start screen,
            // which stands down for a link.
            if let link = DeepLinkInbox.takePending() { handleDeepLink(link) }
            applyStartScreen()
            #if os(iOS)
            SessionActivityController.sweepOrphans() // end any Activity a prior killed launch left
            model.onEnded = { [liveActivity] in liveActivity.end() }
            #endif
        }
        // A closed window's sides go: no controller follows it.
        .onDisappear { GamepadManager.shared.forget(window: sides.window) }
        // Deep links (widget quick-launch, Siri/Shortcuts): route into the SAME connect path a card
        // tap uses, so trust policy / WoL / the approval sheet all come along. Never starts a
        // parallel session — this drives the one side this window holds.
        .onOpenURL { handleDeepLink($0) }
        #if os(macOS)
        // Without this macOS opens a new window for every link. The frontmost main window takes
        // it instead, and a new one opens only when there is none.
        .handlesExternalEvents(preferring: ["*"], allowing: ["*"])
        #endif
        #if os(iOS) || os(visionOS) || os(tvOS)
        // Coming back to the app re-arms the LAN browse: `onAppear` does not fire across
        // background/foreground, and a browse the system suspended does not resume on its own.
        // No-op unless a browse is running. Mobile only: macOS never suspends the process and
        // its `scenePhase` flips on every focus change; `HostDiscovery`'s sweep catches a dead one.
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { discovery.refreshIfRunning() }
        }
        #endif
        #if os(iOS) || os(visionOS) || os(tvOS)
        // Backgrounding driver: .inactive (a transient peek) is ignored. The `audio` background
        // mode keeps a streaming app running and answering the host's keep-alives, so the session
        // must end or be held under the opt-in keep-alive (bounded by its own timer): the host
        // cannot tell that from a viewer. `BackgroundPolicy` decides which, for a pad session too.
        .onChange(of: scenePhase) { _, phase in
            switch phase {
            case .background:
                #if os(iOS)
                if side.join?.isDialing == true { joinHold.begin() }
                #endif
                side.join?.left()
                applyBackgroundPolicy()
                // A kill from the background runs no teardown.
                presets.flush()
            case .active:
                model.exitBackground()
                #if os(iOS)
                joinHold.end()
                #endif
                // A join the background ended dials again; one that streams is done.
                side.join?.returned()
                if model.phase == .streaming { side.join = nil }
                #if !os(tvOS)
                // Not on a TV: Home is how a player leaves a stream there. A join dials by itself.
                if side.join == nil { model.resumeLeft() } else { model.dropLeft() }
                #endif
            default:
                break
            }
        }
        // A dial in flight when the user swiped home can land before suspension: same rule.
        .onChange(of: model.phase) { _, _ in
            if scenePhase == .background { applyBackgroundPolicy() }
        }
        #endif
        #if os(iOS)
        // Live Activity lifecycle, driven from the model's published state. iPhone/iPad only —
        // ActivityKit (and so `liveActivity`) is absent from the tvOS and visionOS SDKs (27.0),
        // which is why this stays in its own os(iOS) block rather than the backgrounding driver's.
        .onChange(of: model.phase) { _, phase in
            switch phase {
            case .streaming:
                if let host = model.activeHost {
                    liveActivity.begin(
                        hostID: host.id, hostName: host.displayName,
                        modeLine: currentModeLine(), startedAt: Date())
                }
            case .idle:
                liveActivity.end()
            default:
                break
            }
        }
        // The picture's size lands after the activity begins: a host that scales sends less
        // than its mode.
        .onChange(of: model.pictureText) { _, _ in
            let line = currentModeLine()
            liveActivity.update { $0.modeLine = line }
        }
        .onChange(of: model.isBackgrounded) { _, backgrounded in
            liveActivity.update {
                $0.stage = backgrounded ? .background : .streaming
                $0.backgroundDeadline = model.backgroundDeadline
            }
        }
        // The Live Activity's / Shortcuts' End button runs EndStreamIntent in-process, which posts
        // this — tear the session down deliberately (quit-close the host). iOS-only along with
        // the intent itself (LiveActivityIntent is ActivityKit's world).
        .onReceive(NotificationCenter.default.publisher(for: .punktfunkEndActiveSession)) { _ in
            model.disconnect(deliberate: true)
        }
        #endif
        // Connect App Intent (Siri/Shortcuts/Spotlight): route its punktfunk:// URL through the
        // same handler a widget tap uses. NOT iOS-gated — the Connect intent compiles on macOS and
        // tvOS too, and an intent that posts to nobody would be a shortcut that silently does
        // nothing.
        .onReceive(NotificationCenter.default.publisher(for: .punktfunkOpenDeepLink)) { note in
            guard let link = note.object as? NSURL else { return }
            @MainActor func run() {
                guard DeepLinkInbox.take(link) else { return }
                handleDeepLink(link as URL)
            }
            // Every window hears it; the first to take it from the inbox runs it.
            switch LinkArbiter.decide(
                kind: .link(.current), isBusy: !linkSession.isIdle, isFront: isFrontWindow)
            {
            case .runHere: run()
            case .retryAfter(let wait):
                DispatchQueue.main.asyncAfter(deadline: .now() + wait) { run() }
            case .leave: break
            }
        }
        .onChange(of: flowLife.asking == nil && side.profileAsk == nil) { _, idle in
            // The start screen's stream stopped asking who plays (the player cancelled): a pad
            // arriving later must not hand a later connect to the console.
            if idle { startStream = nil }
        }
        .onChange(of: model.phase) { _, phase in
            // The start screen's stream dialed: no pad can take it over now.
            if phase != .idle { startStream = nil }
        }
        // A pad took the screen: the start screen's stream may go to the console.
        .onChange(of: gamepadUIActive) { _, up in if up { handStartToConsole() } }
        // Expose the session to the Scene-level Stream menu (Disconnect ⌃⌥⇧D works even when
        // the HUD is hidden). tvOS has no such menu.
        #if !os(tvOS)
        .focusedSceneValue(\.sessionFocus, sessionFocus(sides.keyboardSide))
        #endif
        #if os(macOS)
        // Fullscreen from launch under Always, else only while a session is up (incl. the trust
        // prompt over the blurred stream). The session's mode picks native or panel fullscreen
        // and hides the title bar.
        .background(FullscreenController(
            active: fullscreenAlways || (fullscreenForSession && model.connection != nil),
            stream: model.connection.map { CGSize(width: Int($0.width), height: Int($0.height)) },
            captured: sides.keyboardSide.model.mouseCaptured,
            spansDisplays: model.connection?.showsScreens == true,
            isFullscreen: $isFullscreen, appDriven: $appDrivenFullscreen, edge: fullscreenEdge))
        #endif
        // A game launched from the library just exited, so the session ended on purpose: put the
        // player back in that host's library rather than on host selection. Set on the window so
        // it survives the streaming → home transition the disconnect drives, and consumed here:
        // the model hands the host over once and this clears it, so a later manual dismiss of the
        // library can't be undone by a stale value.
        .onChange(of: model.returnToLibrary) { _, shelf in
            guard let shelf else { return }
            model.returnToLibrary = nil
            libraryTarget = shelf
        }
        #if os(macOS)
        .onChange(of: hostRouter.pending) { _, request in
            if request != nil { takeHostRequest() }
        }
        .onAppear {
            hostRouter.mainWindows += 1
            takeHostRequest()
        }
        .onDisappear { hostRouter.mainWindows -= 1 }
        // The controllers follow the front window: its stream takes them, or its menus do.
        .onChange(of: controlActiveState) { _, state in
            if state == .key { GamepadManager.shared.bringToFront(side: side.id) }
        }
        .onChange(of: gamepadUIActive, initial: true) { _, up in sides.consoleOnMain = up }
        #endif
    }

    #if !os(tvOS)
    /// The Stream menu's session: the keyboard's side, the one clicked last.
    private func sessionFocus(_ s: Side) -> SessionFocus {
        let model = s.model
        return SessionFocus(
            isStreaming: model.connection != nil,
            isController: model.phase == .controlling,
            // Host cap AND this device's CLIPBOARD grant (per-client access §7) — an
            // ungranted session's menu item greys out instead of inviting a refused enable.
            clipboardAvailable: model.connection.map {
                $0.hostSupportsClipboard && $0.canUseClipboard
            } == true,
            clipboardOn: model.clipboardEnabled,
            toggleClipboard: { model.toggleClipboardSync() },
            sending: model.sending,
            copying: model.copying,
            stopSending: { model.stopSending() },
            micAvailable: model.micAvailable,
            micMuted: model.micMuted,
            toggleMicMute: { model.toggleMicMute() },
            cycleStats: { model.cycleStats() },
            toggleQuickActions: { [ring = s.ring] in
                if model.phase == .streaming { ring.toggleCentred() }
            },
            disconnect: { model.disconnect() },
            splitScreen: sides.bridge == nil ? nil : { [sides] in sides.openMap(for: .keyboard) })
    }
    #endif

    // Presentation flags for the prompt chain, extracted from their `.alert`/`.confirmationDialog`
    // calls so each manual get/set Binding type-checks on its own instead of inflating the body's
    // budget (inline, they tip SwiftUI's per-expression limit — see the note above `body`).

    private var deepLinkNoticePresented: Binding<Bool> {
        Binding(
            get: { deepLinkNotice != nil && !owner.consoleOwnsScreen },
            set: { if !$0 { deepLinkNotice = nil } })
    }

    /// Down while the console is up: it asks the same question in a way a pad can answer.
    private var deepLinkConfirmPresented: Binding<Bool> {
        Binding(
            get: { deepLinkConfirm != nil && !owner.consoleOwnsScreen },
            set: { if !$0 { deepLinkConfirm = nil } })
    }

    #if os(iOS) || os(visionOS) || os(tvOS)
    /// In the touch and TV UIs a shelf is a tab, not a presentation: a written `libraryTarget`
    /// becomes the Library tab's shelf and clears, so the gamepad shell never inherits it as an
    /// open layer. A stream shelf connects over it, so cancelling leaves the shelf underneath.
    /// The search tab, now off screen, starts empty next time.
    private func showShelfInTab() {
        guard !gamepadUIActive, let shelf = libraryTarget else { return }
        libraryShelfID = shelf.id
        touchTab = .library
        libraryTarget = nil
        #if os(iOS) || os(visionOS)
        librarySearch = ""
        #endif
        if shelf.stream { connectStart(shelf) }
    }
    #endif

    #if os(macOS)
    /// On the Mac a shelf is the Library row's pick, not a presentation: a written `libraryTarget`
    /// becomes that pick, selects the row and clears. In gamepad mode the console takes it. A
    /// stream shelf connects over it.
    private func showShelfInSidebar() {
        guard !gamepadUIActive, let shelf = libraryTarget else { return }
        libraryShelfID = shelf.id
        macDestination = .library
        libraryTarget = nil
        if shelf.stream { connectStart(shelf) }
    }
    #endif

    /// The start screen's stream, on this app's UI. It runs at the first appear, before
    /// GameController reports a pad that was connected at launch, so `handStartToConsole` may
    /// still give it to the console.
    private func connectStart(_ shelf: LibraryTarget) {
        startStream = shelf
        flow.connect(shelf.host)
    }

    /// A pad took the screen. While the start screen's stream still waits on who plays, the
    /// console asks instead: the same route as a connect from the gamepad UI. Once it dials, or
    /// once the player cancelled, there is nothing to hand over.
    private func handStartToConsole() {
        guard let shelf = startStream else { return }
        startStream = nil
        let waiting =
            flowLife.asking?.hostID == shelf.host.id || side.profileAsk?.host.id == shelf.host.id
        guard waiting, model.phase == .idle else { return }
        flowLife.asking = nil
        side.profileAsk = nil
        libraryTarget = shelf
    }

    #if os(macOS)
    /// Run a host window's pending request here, unless another main window took it first. A
    /// window `LinkArbiter` sends away leaves it to an idle one, then opens a window of its own
    /// for it.
    private func takeHostRequest() {
        guard let request = hostRouter.pending else { return }
        let kind: LinkArbiter.Kind =
            switch request {
            case .connect, .pair, .controller: .hostDial
            case .browse, .wake: .hostOther
            }
        let decision = LinkArbiter.decide(
            kind: kind, isBusy: !linkSession.isIdle, isFront: isFrontWindow)
        guard decision != .leave else {
            DispatchQueue.main.asyncAfter(deadline: .now() + LinkArbiter.delay) {
                if hostRouter.claimOpening(request) { openWindow(id: PunktfunkClientApp.mainSceneID) }
            }
            return
        }
        _ = hostRouter.take()
        func saved(_ id: StoredHost.ID) -> StoredHost? { store.hosts.first { $0.id == id } }
        switch request {
        case .connect(let id, let selection):
            if let host = saved(id) { flow.connect(host, preset: selection) }
        case .browse(let id):
            if let host = saved(id) { libraryTarget = LibraryTarget(host: host) }
        case .wake(let id):
            if let host = saved(id) { flow.wakeOnly(host) }
        case .pair(let id):
            if let host = saved(id) { side.pairingTarget = host }
        case .controller(let id):
            if let host = saved(id) { flow.connect(host, controller: true) }
        }
    }
    #endif

    #if os(iOS) || os(visionOS)
    /// The Live Activity mode line, e.g. "2560×1440 @120 · HEVC · HDR", from the live connection:
    /// the decoded picture's size once a frame arrived, the mode's before.
    private func currentModeLine() -> String {
        guard let c = model.connection else { return "" }
        let codec: String
        switch c.videoCodec {
        case .h264: codec = "H.264"
        case .hevc: codec = "HEVC"
        case .av1: codec = "AV1"
        case .pyrowave: codec = "PyroWave"
        }
        var line = model.pictureText.isEmpty ? "\(c.width)×\(c.height)" : model.pictureText
        if c.refreshHz > 0 { line += " @\(c.refreshHz)" }
        line += " · \(codec)"
        if c.isHDR { line += " · HDR" }
        return line
    }
    #endif

    #if os(iOS) || os(visionOS) || os(tvOS)
    /// Perform what `BackgroundPolicy` decides for this window's session.
    private func applyBackgroundPolicy() {
        switch BackgroundPolicy.decide(
            phase: model.phase, keepAlive: backgroundKeepAlive, minutes: backgroundTimeoutMinutes)
        {
        case .hold(let minutes): model.enterBackground(timeoutMinutes: minutes)
        case .end:
            side.join?.streamEndedAway()
            model.endAway()
        case .leave:
            // iOS suspends the app soon after this; the hold lets the close reach the host first.
            let hold = UIApplication.shared.beginBackgroundTask(withName: "controller-close")
            model.disconnect(closed: {
                Task { @MainActor in UIApplication.shared.endBackgroundTask(hold) }
            })
        case .none: break
        }
    }
    #endif

    /// The key window on a Mac, a foreground-active scene elsewhere.
    private var isFrontWindow: Bool {
        #if os(macOS)
        controlActiveState == .key
        #else
        scenePhase == .active
        #endif
    }

    /// The wake wait that ends in a connect. A wake alone starts no session, so a link may.
    private var wakeToConnect: HostWaker.Waking? {
        waker.waking.flatMap { $0.connectsAfter ? $0 : nil }
    }

    /// What a link sees of this window: busy with its session, or with a redial, a wake or a
    /// profile fetch on its way to one. The host a redial or a wake is for counts as the live one.
    private var linkSession: DeepLinkRouter.SessionState {
        DeepLinkRouter.SessionState(
            isIdle: LinkIdle.isIdle(
                phase: model.phase, redialPending: model.redial != nil,
                waking: wakeToConnect != nil, preDialFetch: flowLife.asking != nil),
            activeHostID: model.activeHost?.id ?? model.redial?.host.id ?? wakeToConnect?.hostID,
            activeHostName: model.activeHost?.displayName,
            controls: model.phase == .controlling ? model.activeHost?.displayName : nil)
    }

    /// Route a `punktfunk://` deep link into the existing connect path — the whole §2 grammar
    /// (design/client-deep-links.md): a stable id, a unique host name or an `addr[:port]`, with
    /// `fp`/`host` recovery parameters and a one-off `preset`.
    ///
    /// The security posture is the parser's plus four rules that live here, and none of them
    /// bends: a URL never pairs and never trusts on its own (an unknown host becomes a
    /// confirmation, not a connect), never dials on a GUESSABLE reference (only the stable record
    /// id connects unattended — a label or an address becomes a confirmation), never preempts a
    /// live session (same host → focus, different host → say so; NEVER tear one down on a
    /// background tap), and carries only references — a preset it can't honor refuses with a
    /// notice rather than streaming with the wrong settings.
    private func handleDeepLink(_ url: URL) {
        // Explicit intent beats the start-screen policy, and the two race on a cold start:
        // `.onOpenURL` and `.onAppear` have no guaranteed order. Claiming the once-per-process
        // slot here is symmetric with `applyStartScreen`, so either order is benign — if the
        // start already opened a shelf, the link's own rules take over from there.
        Self.startApplied = true
        model.dropLeft()
        let link: DeepLink
        do {
            link = try DeepLink(url: url)
        } catch DeepLinkError.notOurScheme {
            return // not ours — ignore it silently rather than warning about someone else's URL
        } catch {
            deepLinkNotice = (error as? DeepLinkError)?.message
                ?? String(localized: L10n.linkErrorMalformed)
            return
        }
        switch link.route {
        case .connect:
            break
        case .browse:
            // Open the host's game library without starting a session. `launch=`/`preset=` are
            // meaningless on a browse (nothing streams until a title is picked, and that connect
            // resolves its own preset) — ignored, not refused, per the unknown-parameter rule.
            openLibrary(from: link)
            return
        case .wake:
            // Reserved in the grammar, not acted on here: saying so beats silently connecting
            // instead. (Shortcuts users have the Wake Host intent, which never round-trips
            // through a URL.)
            deepLinkNotice = L10n.linkRouteUnsupported(route: "wake")
            return
        case .invite:
            #if os(tvOS) || os(visionOS)
            deepLinkNotice = String(localized: L10n.joinUnsupportedHere)
            return
            #else
            // The link opened again, as a way back to the app: the wait on screen goes on. Another
            // invite takes its place, and that of any connect that has not streamed yet, as the
            // start screen's.
            if let join = side.join, join.isDialing {
                if let invite = link.invite, join.link?.sameLink(as: invite) == true { return }
                flow.cancelJoin()
            } else if model.phase == .connecting || flowLife.asking != nil {
                flow.cancelConnect()
            }
            #endif
        }
        switch DeepLinkRouter.resolve(
            link: link, hosts: store.hosts, catalog: presets.catalog,
            session: linkSession, browse: false
        ) {
        case .notice(let text):
            deepLinkNotice = text
        case .alreadyHere:
            break // deep-linked to the host we're already on — nothing to do
        case .confirm(let host, let selection):
            deepLinkConfirm = DeepLinkConfirm(
                host: host, launch: link.launch, preset: selection, browse: false,
                asProfile: link.asProfile)
        case .proceed(let host, let selection):
            flow.connect(
                host, launchID: link.launch, preset: selection,
                profile: .ask(link: link.asProfile), fromLink: true)
        case .pair(let host, let selection, let pins):
            // Never on first use, whatever an advert allows: a link establishes no trust.
            flow.connect(
                host, launchID: link.launch, preset: selection, allowTofu: false,
                profile: .ask(link: link.asProfile), fromLink: true, linkPins: pins)
        case .join(let host, let invite):
            side.join = InviteJoin(host: host, link: invite)
        }
    }

    /// `punktfunk://browse/<host-ref>` — jump into a host's game library. Drives the SAME
    /// `libraryTarget` every internal surface writes, so the link lands in whichever presentation
    /// the current mode owns: the gamepad console's in-place library screen, the touch cover, the
    /// macOS sheet, or tvOS's cover. Connect's posture minus the connect itself: a pin conflict
    /// refuses, a live session is never preempted (same host → the open already foregrounded the
    /// app, which is all "focus it" can mean mid-stream; different host → say so), and an unsaved
    /// host can't be browsed — the library fetch rides the paired mTLS identity, so there is
    /// nothing to show before the host is saved (the notice says what to do instead).
    private func openLibrary(from link: DeepLink) {
        switch DeepLinkRouter.resolve(
            link: link, hosts: store.hosts, catalog: presets.catalog,
            session: linkSession, browse: true
        ) {
        case .notice(let text):
            deepLinkNotice = text
        case .alreadyHere:
            break // browsing the host we're already streaming — nothing to do
        case .confirm(let host, let selection):
            deepLinkConfirm = DeepLinkConfirm(
                host: host, launch: nil, preset: selection, browse: true)
        case .proceed(let host, let selection):
            libraryTarget = LibraryTarget(host: host, preset: selection)
        case .pair, .join:
            break // a browse link offers no pairing and carries no invite
        }
    }

    /// This app's own home, which the side shows while the console does not: the Mac's source
    /// list, or the touch and TV tabs.
    @ViewBuilder private var shell: some View {
        #if os(macOS)
        MacShellView(
            store: store, selection: $macDestination,
            hosts: HomeView(
                store: store, model: model, discovery: discovery,
                showAddHost: $showAddHost, pairingTarget: side.pairingBinding,
                speedTestTarget: $speedTestTarget, libraryTarget: $libraryTarget,
                connect: { flow.connect($0, preset: $1) },
                useAsController: { flow.connect($0, controller: true) },
                connectDiscovered: flow.connectDiscovered,
                onPaired: handlePaired, onLaunchTitle: launchTitle,
                onConnectShelf: connectFromShelf, wake: { flow.wakeOnly($0) }),
            onLaunch: launchTitle, onConnectShelf: connectFromShelf,
            onConnectHost: { flow.connect($0, preset: .inherit, fromLibrary: true) },
            wake: { flow.wakeOnly($0, onOnline: $1) }, pair: { side.pairingTarget = $0 })
        // On appear too: `returnToLibrary` writes the shelf while the stream is still up.
        .onAppear(perform: showShelfInSidebar)
        .onChange(of: libraryTarget) { _, _ in showShelfInSidebar() }
        .modifier(HomePresence(store: store, discovery: discovery))
        #else
        touchTabs
            // On appear too: `returnToLibrary` writes the shelf while the stream is still up.
            .onAppear(perform: showShelfInTab)
            .onChange(of: libraryTarget) { _, _ in showShelfInTab() }
            .modifier(HomePresence(store: store, discovery: discovery))
        #endif
    }

    #if !os(macOS)
    /// The host list of the touch and remote UIs.
    private var touchHome: some View {
        HomeView(
            store: store, model: model, discovery: discovery,
            showAddHost: $showAddHost, pairingTarget: side.pairingBinding,
            speedTestTarget: $speedTestTarget, libraryTarget: $libraryTarget,
            connect: { flow.connect($0, preset: $1) },
            useAsController: { flow.connect($0, controller: true) },
            connectDiscovered: flow.connectDiscovered,
            onPaired: handlePaired, onLaunchTitle: launchTitle,
            onConnectShelf: connectFromShelf, wake: { flow.wakeOnly($0) })
    }
    #endif

    #if os(iOS) || os(visionOS) || os(tvOS)
    #if os(iOS) || os(visionOS)
    /// Hosts, Library and Settings. iOS 18+ and visionOS add the search tab, whose field iOS 26
    /// keeps in the tab bar; on iPadOS 18 the tab bar turns into a sidebar at a tap, as iPad apps
    /// do. iOS 17 keeps the plain tab bar. Settings brings its own split view.
    @ViewBuilder private var touchTabs: some View {
        if #available(iOS 18, *) {
            TabView(selection: $touchTab) {
                Tab(
                    String(localized: L10n.hostsTab), systemImage: "desktopcomputer",
                    value: TouchTab.hosts
                ) { touchHome }
                Tab(
                    String(localized: L10n.hostsTabLibrary), systemImage: "square.grid.2x2",
                    value: TouchTab.library
                ) { libraryTab() }
                Tab(
                    String(localized: L10n.hostsTabSettings), systemImage: "gearshape",
                    value: TouchTab.settings
                ) { SettingsView() }
                Tab(value: TouchTab.search, role: .search) { libraryTab(search: $librarySearch) }
            }
            .tabViewStyle(.sidebarAdaptable)
            .modifier(TabBarSearch())
        } else {
            TabView(selection: $touchTab) {
                touchHome
                    .tabItem { Label(L10n.hostsTab, systemImage: "desktopcomputer") }
                    .tag(TouchTab.hosts)
                libraryTab()
                    .tabItem { Label(L10n.hostsTabLibrary, systemImage: "square.grid.2x2") }
                    .tag(TouchTab.library)
                SettingsView()
                    .tabItem { Label(L10n.hostsTabSettings, systemImage: "gearshape") }
                    .tag(TouchTab.settings)
            }
        }
    }
    #else
    /// Hosts, Library and Settings as the TV's top tab bar: one swipe up reaches it from anywhere,
    /// and Menu inside a tab returns to it. The Hosts tab pushes the Pair screen, whichever tab or
    /// prompt asked for it.
    private var touchTabs: some View {
        TabView(selection: $touchTab) {
            touchHome
                .tabItem { TouchTab.hostsLabel }
                .tag(TouchTab.hosts)
            libraryTab()
                .tabItem { Label(L10n.hostsTabLibrary, systemImage: "square.grid.2x2") }
                .tag(TouchTab.library)
            NavigationStack { SettingsView() }
                .tvPushSlide()
                .tabItem { Label(L10n.hostsTabSettings, systemImage: "gearshape") }
                .tag(TouchTab.settings)
        }
        .onChange(of: side.pairingTarget?.id) { _, asked in
            if asked != nil { touchTab = .hosts }
        }
    }
    #endif

    /// The Library tab, or with `search` the search tab over the same shelf.
    private func libraryTab(search: Binding<String>? = nil) -> some View {
        LibraryTabView(
            store: store, onLaunch: launchTitle, onConnectShelf: connectFromShelf,
            onConnectHost: { flow.connect($0, preset: .inherit, fromLibrary: true) },
            showHosts: { touchTab = .hosts }, wake: { flow.wakeOnly($0, onOnline: $1) },
            pair: { side.pairingTarget = $0 },
            search: search)
    }
    #endif

    // MARK: - Connect

    /// The connect, trust and wake flow over the main side's model, stores and prompts.
    private var flow: ConnectFlow { flow(for: side) }

    /// The connect, trust and wake flow over `s`'s model and prompts.
    private func flow(for s: Side) -> ConnectFlow {
        ConnectFlow(
            model: s.model, store: store, presets: presets,
            discovery: sides.discovery(for: s, main: discovery), waker: s.waker,
            life: s.flowLife, autoWake: $autoWakeEnabled,
            approvalChoice: s.binding(\.approvalChoice),
            awaitingApproval: s.binding(\.awaitingApproval), join: s.binding(\.join),
            profileAsk: s.binding(\.profileAsk),
            seatWait: s.binding(\.seatWait), unlockAsk: s.binding(\.unlockAsk),
            takeOverAsk: s.binding(\.takeOverAsk))
    }

    /// A title picked on a library shelf: dial its host, booting straight into that title — with
    /// the shelf's preset. A pinned card's shelf carries its card's preset as the one-off, so a
    /// launch made there streams with the preset the card promises; the host's own shelf carries
    /// `.inherit` and the binding decides, exactly as a plain card tap does.
    private func launchTitle(_ shelf: LibraryTarget, _ id: String) {
        launch(shelf, id, profile: .ask())
    }

    private func launch(_ shelf: LibraryTarget, _ id: String, profile: ConnectFlow.ProfileChoice) {
        libraryTarget = nil
        flow.connect(shelf.host, launchID: id, preset: shelf.preset, profile: profile)
    }

    /// A shelf's own Connect / Resume: dial its host launching NOTHING. The host is already
    /// showing whatever is up, and asking it to launch the game it is running is how a second
    /// copy starts — so this is also the only way back into a launch the host cannot track.
    ///
    /// `fromLibrary` is what makes the session remember the shelf: quitting the game (or the
    /// session) comes back here rather than to the host list.
    private func connectFromShelf(_ shelf: LibraryTarget) {
        libraryTarget = nil
        flow.connect(shelf.host, preset: shelf.preset, fromLibrary: true)
    }

    /// A pairing the window's home finished, handed to the side that asked for it.
    private func handlePaired(_ host: StoredHost, _ paired: PairedHost) {
        side.handlePaired(host, paired, store: store)
    }

    // MARK: - First-run + dev hooks

    /// Open where the Start in setting says, once per process. Library shows the default host's
    /// shelf; Stream also dials its desktop, one attempt, with the shelf underneath to cancel
    /// onto. Never on foregrounding and never after a session ends — a policy that reconnected
    /// every time a stream stopped would loop on a host that keeps ending them.
    ///
    /// Silent when anything else already owns the launch: a deep link (`startApplied`), the DEBUG
    /// auto-connect or any live session (`phase`), a library already open, or a confirmation
    /// waiting for an answer.
    private func applyStartScreen() {
        guard !Self.startApplied, model.phase == .idle, libraryTarget == nil, deepLinkConfirm == nil
        else { return }
        Self.startApplied = true
        let start = StartScreen.resolve(
            startIn: startInRaw, defaultHost: defaultHostID, hosts: store.hosts)
        guard let host = start.host else { return }
        // The UI that takes the shelf connects: the console asks with its own profile picker.
        var shelf = LibraryTarget(host: host)
        if case .stream = start { shelf.stream = true }
        libraryTarget = shelf
    }

    /// PUNKTFUNK_AUTOCONNECT=host[:port] connects immediately (trust-on-first-use,
    /// auto-confirmed — dev only) at the saved or PUNKTFUNK_MODE=WxHxHz mode, without
    /// touching the saved host list (`demo` saves the demo host). PUNKTFUNK_COMPOSITOR=
    /// kwin|gamescope|… overrides the compositor preference and PUNKTFUNK_REMOTE_GAMEPAD=
    /// xbox360|dualsense the virtual pad type (same names as the host env knobs).
    /// (IPv4/hostname only.)
    ///
    /// DEBUG-ONLY, and compiled out of a release build: it streams to whatever host an
    /// environment variable names with the trust prompt auto-confirmed, which is a dev lever
    /// (`swift run`, the shot harness), never something a shipped app should answer to.
    private func autoConnectIfAsked() {
        #if DEBUG
        guard let target = ProcessInfo.processInfo.environment["PUNKTFUNK_AUTOCONNECT"],
              !target.isEmpty, model.phase == .idle
        else { return }
        // `demo`: add the demo address as Add Host does, then stream from the saved record.
        if target == "demo" {
            store.add(StoredHost(name: "", address: DemoMode.address))
            if let demo = store.hosts.first(where: DemoMode.isDemo) { flow.connect(demo) }
            return
        }
        let parts = target.split(separator: ":")
        var host = StoredHost(name: "", address: String(parts[0]))
        if parts.count == 2, let p = UInt16(parts[1]) { host.port = p }
        if let mode = ProcessInfo.processInfo.environment["PUNKTFUNK_MODE"] {
            let dims = mode.split(separator: "x").compactMap { Int($0) }
            if dims.count == 3 {
                width = dims[0]
                height = dims[1]
                hz = dims[2]
            }
        }
        // The dev levers layer over the globals (no host record, so no binding to resolve).
        var effective = EffectiveSettings(defaults: .standard)
        if let name = ProcessInfo.processInfo.environment["PUNKTFUNK_COMPOSITOR"],
           let c = PunktfunkConnection.Compositor(name: name) {
            effective.compositor = Int(c.rawValue)
        }
        if let name = ProcessInfo.processInfo.environment["PUNKTFUNK_REMOTE_GAMEPAD"],
           let g = PunktfunkConnection.GamepadType(name: name) {
            // The session's setting, so the per-pad arrivals declare it too: the host builds
            // from those.
            effective.gamepadType = Int(g.rawValue)
        }
        let pad = GamepadManager.shared.resolveType(
            setting: PunktfunkConnection.GamepadType(
                rawValue: UInt32(clamping: effective.gamepadType)) ?? .auto)
        if let kbps = ProcessInfo.processInfo.environment["PUNKTFUNK_BITRATE_KBPS"],
           let v = Int(kbps) {
            effective.bitrateKbps = v
        }
        // PUNKTFUNK_HDR=1|0: the global HDR switch is the only one a record-less connect
        // sees, so an unattended HDR run needs this.
        if let hdr = ProcessInfo.processInfo.environment["PUNKTFUNK_HDR"] {
            effective.hdrEnabled = hdr == "1"
        }
        model.connect(to: host, effective: effective, gamepad: pad, autoTrust: true)
        #endif
    }
}
