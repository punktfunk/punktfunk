// Hosts grid ⇄ trust prompt ⇄ live stream. ContentView owns the session model, host store and
// LAN discovery, and switches between the home grid (HomeView) and the live session. The connect,
// trust and wake flow (ConnectFlow), the grid + cards (HomeView/HostCards), the trust prompt
// (TrustCardView) and the live stream with its overlays (StreamScene) live in their own files.

#if os(macOS)
import AppKit
#endif
import PunktfunkKit
import SwiftUI

struct ContentView: View {
    @StateObject private var model = SessionModel()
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
    // The raw string is what @AppStorage observes (so cycles from any surface re-render this
    // view); the absent-key default runs the legacy-hudEnabled migration once per init.
    @AppStorage(DefaultsKey.statsVerbosity) private var statsVerbosityRaw
        = StatsVerbosity.current.rawValue
    /// The tier the overlay actually shows: the live session's (its preset's, then whatever the
    /// ⌃⌥⇧S/three-finger cycle moved it to) while streaming, the persisted global otherwise.
    private var statsVerbosity: StatsVerbosity {
        model.connection != nil
            ? model.statsVerbosity
            : (StatsVerbosity(rawValue: statsVerbosityRaw) ?? .normal)
    }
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
        var message: String {
            var paragraphs =
                browse
                ? [L10n.appleLinkConfirmAsksLibrary(host: host.displayName)]
                : [L10n.linkConfirmAsks(host: host.displayName, address: host.address)]
            if !browse, let launch { paragraphs.append(L10n.linkConfirmLaunch(game: launch)) }
            paragraphs.append(String(localized: L10n.linkConfirmGuessable))
            return paragraphs.joined(separator: "\n\n")
        }
    }
    @State private var deepLinkConfirm: DeepLinkConfirm?
    /// The console could not be built on this device (`ConsoleHomeView.onFailed`).
    @State private var consoleFailed = false
    #if os(iOS)
    /// Owns the Live Activity for the running session (Lock Screen / Dynamic Island). Driven from
    /// the session model's published state below; iPhone/iPad only.
    @State private var liveActivity = SessionActivityController()
    #endif
    @State private var pairingTarget: StoredHost?
    /// A link's connect, waiting on the PIN pairing it detoured through (`pairingBinding`
    /// drops it when the pair screen closes).
    @State private var pairThen: (@MainActor (StoredHost) -> Void)?
    /// A fresh `pair=required`/unknown host the user tapped: drives the choice between no-PIN
    /// delegated approval ("Request Access") and the SPAKE2 PIN ceremony.
    @State private var approvalChoice: ApprovalRequest?
    /// A delegated-approval connect is in flight (host parks it until the operator approves):
    /// drives the cancelable "Waiting for approval" prompt and the pin-as-paired on success.
    @State private var awaitingApproval: ApprovalRequest?
    /// The profile picker a connect waits on.
    @State private var profileAsk: ProfileAsk?
    /// The wait for a profile's seat to come up, before the dial.
    @State private var seatWait: SeatWait?
    /// The password prompt of a profile on a person's own account, before the dial.
    @State private var unlockAsk: UnlockAsk?
    /// What this window's connect flow keeps between taps.
    @State private var flowLife = ConnectFlow.Life()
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
    /// Wakes a sleeping host and waits for it to come back online before connecting (drives the
    /// "Waking…" phase of the connect overlay). Available on every platform (`WakePolicy`).
    @StateObject private var waker = HostWaker()
    #if os(macOS)
    /// Whether the hosting window is native-fullscreen right now (reported by
    /// FullscreenController). Holds the error alert back while a fullscreen we drove leaves.
    @State private var isFullscreen = false
    /// The fullscreen edge and ownership, outliving the controller views SwiftUI rebuilds.
    @State private var fullscreenEdge = FullscreenController.Edge()
    #endif
    /// The stats-OFF tier's touch-exit disc window (`StreamScene`), opened at each session start.
    /// Read on iOS and visionOS only.
    @State private var showTouchExit = false
    /// The quick-action ring (design/touch-client-overlay.md §2), one per session. iOS opens it
    /// with the two-finger twist or the exit disc, tvOS with a short Back on the remote, macOS
    /// with ⌃⌥⇧O or the Stream menu, an iPad keyboard with ⌃⌥⇧O; a pad opens it with `Select+A`
    /// on all three (§2.5, §2.6).
    @StateObject private var ring = RingState()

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
            consoleHold: model.consoleHold, error: model.errorMessage != nil,
            fullscreen: fullscreen, appDrivenFullscreen: appDrivenFullscreen,
            fullscreenAlways: fullscreenAlways)
    }

    /// This device's code as a paragraph under the approval wait's message. The identity is
    /// loaded by the time a request waits, so this reads the store's cached copy.
    private var deviceCodeLine: String {
        guard let code = (try? ClientIdentityStore.shared.load())?.identity.deviceCode else {
            return ""
        }
        return "\n\n" + L10n.pairDeviceCode(code: code)
    }

    /// A console that could not be built hands the screen back to this app's own UI.
    private var gamepadUIActive: Bool {
        !consoleFailed
            && GamepadUIEnvironment.isActive(
                gamepadConnected: gamepadManager.uiPadConnected, enabledSetting: gamepadUIEnabled,
                mode: gamepadUIMode)
    }

    // The body is split in two — `driven` (the screen plus its lifecycle drivers and sheets) and
    // the prompt chain below. Not a style choice: as ONE expression this blew Swift's
    // type-checker budget on the iOS slice ("unable to type-check in reasonable time"), which
    // macOS builds never reveal. Keep new modifiers on whichever half is shorter.
    var body: some View {
        driven
            #if os(iOS) || os(visionOS)
            // Full Keyboard Access is noticed here, before any stream (`FullKeyboardAccessProbe`).
            .background { FullKeyboardAccessProbe() }
            #endif
            // Fresh pair=required / unknown host: the two ways in. An alert, since iOS 26 draws a
            // confirmation dialog as a narrow popover that squeezes this message. "Request Access"
            // is the no-PIN approval path, "Pair with PIN…" the SPAKE2 ceremony. The follow-on
            // presentation waits a tick so this alert is fully dismissed first.
            .alert(
                L10n.pairRequiredTitle,
                isPresented: approvalChoicePresented,
                presenting: approvalChoice
            ) { req in
                // A request names the fingerprint the host must show. A typed host has none.
                if req.advertisedFingerprint != nil {
                    Button(L10n.pairRequestAccess) {
                        DispatchQueue.main.async { flow.requestAccess(req) }
                    }
                }
                Button(L10n.pairUsePin) {
                    DispatchQueue.main.async {
                        pairThen = req.thenConnect
                        pairingTarget = req.host
                    }
                }
                Button(L10n.commonCancel, role: .cancel) {}
            } message: { req in
                Text(
                    L10n.pairRequiredBody(host: req.host.displayName) + "\n\n"
                        + String(
                            localized: req.advertisedFingerprint == nil
                                ? L10n.pairIntroPinOnly : L10n.pairIntro))
            }
            // One "Connection failed" surface for every home screen (touch grid, gamepad launcher)
            // and platform — SessionModel funnels all connect/session errors into `errorMessage`.
            .alert(L10n.appleDialFailedTitle, isPresented: connectionErrorPresented) {
                Button(L10n.commonOk, role: .cancel) {}
            } message: {
                Text(model.errorMessage ?? "")
            }
            // The delegated-approval wait: the host holds the request until the operator approves
            // it. Cancel returns the UI at once and ends a dial the host parked (`cancelApproval`).
            .alert(
                L10n.pairWaitingForApproval,
                isPresented: awaitingApprovalPresented,
                presenting: awaitingApproval
            ) { req in
                Button(L10n.commonCancel, role: .cancel) { flow.cancelApproval(req) }
            } message: { req in
                Text(L10n.dialApproveNoPin(host: req.host.displayName) + deviceCodeLine)
            }
            // Who is playing: shown by a connect when its host lists several profiles.
            .sheet(item: $profileAsk) { ProfilePickerView(ask: $0) }
            // The seat of the picked profile is starting; the dial follows once it is up.
            .sheet(item: $seatWait) { SeatWaitView(wait: $0) }
            .sheet(item: $unlockAsk) { UnlockPromptView(ask: $0) }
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

    private var driven: some View {
        ZStack {
            // The stream view's structural identity MUST be stable across the
            // awaiting-trust → streaming transition: recreating it restarts the pump,
            // which has then already missed the opening IDR (infinite GOP — no other
            // keyframe ever comes) and decodes nothing. So: one branch per connection,
            // trust prompt as an overlay.
            if model.connection != nil {
                sessionView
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
            let approval = $awaitingApproval
            model.onAwaitingApproval = { host in
                if approval.wrappedValue == nil {
                    approval.wrappedValue = ApprovalRequest(
                        host: host, advertisedFingerprint: nil, viaDial: true)
                }
            }
            model.currentRecord = { [store] id in store.hosts.first { $0.id == id } }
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
        // Deep links (widget quick-launch, Siri/Shortcuts): route into the SAME connect path a card
        // tap uses, so trust policy / WoL / the approval sheet all come along. Never starts a
        // parallel session — this drives the one `model` ContentView owns.
        .onOpenURL { handleDeepLink($0) }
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
        // cannot tell that from a viewer. `BackgroundPolicy` decides which.
        .onChange(of: scenePhase) { _, phase in
            switch phase {
            case .background:
                applyBackgroundPolicy()
                // A kill from the background runs no teardown.
                presets.flush()
            case .active:
                model.exitBackground()
            default:
                break
            }
        }
        // A dial in flight when the user swiped home can land before suspension: same rule.
        .onChange(of: model.phase) { _, phase in
            if phase == .streaming, scenePhase == .background { applyBackgroundPolicy() }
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
        .onChange(of: flowLife.asking == nil && profileAsk == nil) { _, idle in
            // The start screen's stream stopped asking who plays (the player cancelled): a pad
            // arriving later must not hand a later connect to the console.
            if idle { startStream = nil }
        }
        .onChange(of: model.phase) { _, phase in
            // A parked dial that streamed, failed or was cancelled has nothing left to wait for.
            if awaitingApproval?.viaDial == true, phase != .connecting { awaitingApproval = nil }
            // The start screen's stream dialed: no pad can take it over now.
            if phase != .idle { startStream = nil }
            switch phase {
            case .streaming:
                #if os(iOS) || os(visionOS)
                showTouchExit = true // the off-tier exit disc's 8 s window, per session start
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
                model.onRingNav = { [ring] nav in ring.nav(nav) }
                // A session actually started — remember it on the card ("Connected … ago"
                // plus the accent ring on the most recent host).
                guard let host = model.activeHost else { break }
                // The session's Welcome names the library's port without an mDNS advert, so a
                // host reached by address over a VPN has one too. 0 is not advertised.
                let liveMgmtPort = model.connection?.hostMgmtPort
                // The host's ML-DSA-87 pin this connect learned, kept on the record.
                let learnedPQ = model.connection?.pqPin
                let store = store
                // On the next run-loop turn: a store write inside `.onChange` publishes from
                // within a view update.
                DispatchQueue.main.async {
                    store.markConnected(host.id, mgmtPort: liveMgmtPort, pqPin: learnedPQ)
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
        // Expose the session to the Scene-level Stream menu (Disconnect ⌃⌥⇧D works even when
        // the HUD is hidden). tvOS has no such menu.
        #if !os(tvOS)
        .focusedSceneValue(\.sessionFocus, SessionFocus(
            isStreaming: model.connection != nil,
            // Host cap AND this device's CLIPBOARD grant (per-client access §7) — an
            // ungranted session's menu item greys out instead of inviting a refused enable.
            clipboardAvailable: model.connection.map {
                $0.hostSupportsClipboard && $0.canUseClipboard
            } == true,
            clipboardOn: model.clipboardEnabled,
            toggleClipboard: { model.toggleClipboardSync() },
            micAvailable: model.micAvailable,
            micMuted: model.micMuted,
            toggleMicMute: { model.toggleMicMute() },
            cycleStats: { model.cycleStats() },
            toggleQuickActions: { if model.phase == .streaming { ring.toggleCentred() } },
            disconnect: { model.disconnect() }))
        #endif
        #if os(macOS)
        // Fullscreen from launch under Always, else only while a session is up (incl. the trust
        // prompt over the blurred stream). The session's mode picks native or panel fullscreen
        // and hides the title bar.
        .background(FullscreenController(
            active: fullscreenAlways || (fullscreenForSession && model.connection != nil),
            stream: model.connection.map { CGSize(width: Int($0.width), height: Int($0.height)) },
            captured: model.mouseCaptured,
            spansDisplays: model.connection?.showsScreens == true,
            isFullscreen: $isFullscreen, appDriven: $appDrivenFullscreen, edge: fullscreenEdge))
        #endif
        // A game launched from the library just exited, so the session ended on purpose: put the
        // player back in that host's library rather than on host selection. Set on the outer Group
        // (like the sheets below) so it survives the streaming → home transition the disconnect
        // drives, and consumed here — the model hands the host over once and we clear it, so a
        // later manual dismiss of the library can't be undone by a stale value.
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
            guard state == .key else { return }
            if model.phase == .streaming {
                model.claimControllers()
            } else {
                GamepadCapture.releaseControllers()
            }
        }
        #endif
        // On the outer Group so the sheet survives the trust-prompt → home transition
        // (the trust card's "Pair with PIN…" disconnects first).
        #if !os(tvOS)
        // The touch UI's pairing sheet. The console pairs on its own screen, so the sheet hides
        // while the console owns the screen (see `touchPairingTarget`).
        .sheet(item: touchPairingTarget) { host in
            PairSheet(host: host) { paired in handlePaired(host, paired) }
        }
        #endif
    }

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
        let waiting = flowLife.asking?.hostID == shelf.host.id || profileAsk?.host.id == shelf.host.id
        guard waiting, model.phase == .idle else { return }
        flowLife.asking = nil
        profileAsk = nil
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
            case .connect, .pair: .hostDial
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
            if let host = saved(id) { pairingTarget = host }
        }
    }
    #endif

    /// The pairing sheet's item. On iOS it hides while the gamepad shell presents the pair screen
    /// in place — the same proxy the library uses, and for the same reason: every writer keeps
    /// writing `pairingTarget`, and whichever presentation the current mode owns picks it up.
    /// macOS has no shell, so the sheet stays and switches its CONTENT by mode instead.
    private var touchPairingTarget: Binding<StoredHost?> {
        #if os(macOS)
        Binding(
            get: { owner.consoleOwnsScreen ? nil : pairingTarget },
            set: { pairingBinding.wrappedValue = $0 })
        #else
        Binding(
            get: { gamepadUIActive ? nil : pairingTarget },
            set: { pairingBinding.wrappedValue = $0 })
        #endif
    }

    /// `pairingTarget` for every pair screen: closing one drops a link's waiting connect, so a
    /// cancelled link never streams after a later pairing of the same host.
    private var pairingBinding: Binding<StoredHost?> {
        Binding(
            get: { pairingTarget },
            set: {
                pairingTarget = $0
                if $0 == nil { pairThen = nil }
            })
    }

    private var approvalChoicePresented: Binding<Bool> {
        Binding(
            get: { approvalChoice != nil && !owner.consoleOwnsScreen },
            set: { if !$0 { approvalChoice = nil } })
    }

    private var awaitingApprovalPresented: Binding<Bool> {
        Binding(
            get: { awaitingApproval != nil && !owner.consoleOwnsScreen },
            set: { if !$0 { awaitingApproval = nil } })
    }

    private var connectionErrorPresented: Binding<Bool> {
        Binding(
            get: { owner.showsError },
            set: { if !$0 { model.errorMessage = nil } })
    }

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
        case .end: model.disconnect(deliberate: false)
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
            activeHostName: model.activeHost?.displayName)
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
        }
    }

    private var home: some View {
        // The full-screen connect takeover rides over BOTH home UIs (and the pre-connect window is
        // still `home`, so it covers the whole dial → wake → online → connect sequence): instant
        // "Connecting…" feedback on any dial, flowing seamlessly into the "Waking…" wait if the host
        // turns out to be asleep.
        homeBase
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
            .onChange(of: gamepadUIActive) { _, up in if up { handStartToConsole() } }
    }

    /// The host label for the connect takeover's "Connecting…" phase (`ConnectPlan.takeover`).
    private var connectingOverlayName: String? {
        ConnectPlan.takeover(
            phase: model.phase, dialing: model.activeHost?.displayName,
            asking: flowLife.asking.flatMap { $0.late ? $0.hostName : nil },
            redialing: model.redial?.host.displayName,
            approvalWait: awaitingApproval != nil, launchHold: model.launchHold != nil)
    }

    @ViewBuilder private var homeBase: some View {
        #if os(macOS)
        Group {
            if gamepadUIActive {
                console
            } else {
                MacShellView(
                    store: store, selection: $macDestination,
                    hosts: HomeView(
                        store: store, model: model, discovery: discovery,
                        showAddHost: $showAddHost, pairingTarget: pairingBinding,
                        speedTestTarget: $speedTestTarget, libraryTarget: $libraryTarget,
                        connect: { flow.connect($0, preset: $1) },
                        connectDiscovered: flow.connectDiscovered,
                        onPaired: handlePaired, onLaunchTitle: launchTitle,
                        onConnectShelf: connectFromShelf, wake: { flow.wakeOnly($0) }),
                    onLaunch: launchTitle, onConnectShelf: connectFromShelf,
                    onConnectHost: { flow.connect($0, preset: .inherit, fromLibrary: true) },
                    wake: { flow.wakeOnly($0, onOnline: $1) })
                // On appear too: `returnToLibrary` writes the shelf while the stream is still up.
                .onAppear(perform: showShelfInSidebar)
                .onChange(of: libraryTarget) { _, _ in showShelfInSidebar() }
                .modifier(HomePresence(store: store, discovery: discovery))
            }
        }
        #else
        Group {
            if gamepadUIActive {
                console
            } else {
                touchTabs
                    // On appear too: `returnToLibrary` writes the shelf while the stream is still up.
                    .onAppear(perform: showShelfInTab)
                    .onChange(of: libraryTarget) { _, _ in showShelfInTab() }
                    .modifier(HomePresence(store: store, discovery: discovery))
            }
        }
        #endif
    }

    /// The shared console (`pf-console-ui`): home, library, settings,
    /// pairing and the host menu are all drawn by it, so this branch mounts nothing else. A
    /// shelf written while it is up is a navigation inside it, not a presentation over it.
    private var console: some View {
        ConsoleHomeView(
            store: store, model: model, discovery: discovery, waker: waker,
            entry: $libraryTarget, notice: $deepLinkNotice, pairing: pairingBinding,
            linkConfirm: $deepLinkConfirm, runLink: runDeepLinkConfirm,
            onFailed: { consoleFailed = true }, onPaired: handlePaired,
            connect: { flow.connect($0, preset: $1, profile: $2) },
            connectDiscovered: flow.connectDiscovered,
            launchTitle: { launch($0, $1, profile: $2) }, connectShelf: connectFromShelf,
            wakeOnly: { flow.wakeOnly($0) }, onQuit: quitApp,
            awaitingApproval: awaitingApproval != nil)
    }

    /// The console's exit question was answered yes. Only a Mac asks it: no other Apple app
    /// may close itself.
    private func quitApp() {
        #if os(macOS)
        NSApplication.shared.terminate(nil)
        #endif
    }

    #if !os(macOS)
    /// The host list of the touch and remote UIs.
    private var touchHome: some View {
        HomeView(
            store: store, model: model, discovery: discovery,
            showAddHost: $showAddHost, pairingTarget: pairingBinding,
            speedTestTarget: $speedTestTarget, libraryTarget: $libraryTarget,
            connect: { flow.connect($0, preset: $1) }, connectDiscovered: flow.connectDiscovered,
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
    /// and Menu inside a tab returns to it.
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
    }
    #endif

    /// The Library tab, or with `search` the search tab over the same shelf.
    private func libraryTab(search: Binding<String>? = nil) -> some View {
        LibraryTabView(
            store: store, onLaunch: launchTitle, onConnectShelf: connectFromShelf,
            onConnectHost: { flow.connect($0, preset: .inherit, fromLibrary: true) },
            showHosts: { touchTab = .hosts }, wake: { flow.wakeOnly($0, onOnline: $1) },
            search: search)
    }
    #endif

    // MARK: - Session

    private var sessionView: some View {
        let pendingFingerprint: Data? = {
            if case .awaitingTrust(let fp) = model.phase { return fp }
            return nil
        }()
        return ZStack {
            StreamScene(
                model: model, ring: ring,
                captureEnabled: owner.streamTakesInput,
                statsVerbosity: statsVerbosity, showTouchExit: $showTouchExit)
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
                            if let fp = model.confirmTrust(), let host = model.activeHost {
                                store.pin(host.id, fingerprint: fp)
                            }
                        },
                        onPairInstead: {
                            let host = model.activeHost
                            model.rejectTrust()
                            pairingTarget = host
                        })
                        .overFlatPicture()
                }
            }
            .animation(.easeOut(duration: 0.2), value: pendingFingerprint != nil)
        }
        #if os(macOS)
        .frame(minWidth: 640, minHeight: 360)
        .background(Color.black)
        // Edge-to-edge: FullscreenController hides the title bar for a session, and the panel
        // fullscreen covers the camera housing on purpose (a thin top-centre strip occluded).
        .ignoresSafeArea()
        #elseif os(iOS) || os(visionOS)
        // Streaming is immersive: edge-to-edge under the status bar and home
        // indicator, both hidden for the session (they return with the hosts grid).
        .background(Color.black)
        .ignoresSafeArea()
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

    // MARK: - Connect

    /// The connect, trust and wake flow over this window's model, stores and prompts.
    private var flow: ConnectFlow {
        ConnectFlow(
            model: model, store: store, presets: presets, discovery: discovery, waker: waker,
            life: flowLife, autoWake: $autoWakeEnabled, approvalChoice: $approvalChoice,
            awaitingApproval: $awaitingApproval, profileAsk: $profileAsk, seatWait: $seatWait,
            unlockAsk: $unlockAsk)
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

    /// Pairing ceremony succeeded — pin the host. Only a link's pairing goes on to stream;
    /// otherwise the next tap does. The guard backstops a stale ceremony surfacing after
    /// dismissal (PairSheet also self-discards those).
    private func handlePaired(_ host: StoredHost, _ paired: PairedHost) {
        guard pairingTarget?.id == host.id else { return }
        // The record that holds the pin now, which is another when this one folded.
        let kept = store.pin(host.id, fingerprint: paired.fingerprint, pqPin: paired.pqPin)
        guard let then = pairThen else { return }
        pairThen = nil
        var pinned = host
        (pinned.pinnedSHA256, pinned.pqPin) = (paired.fingerprint, paired.pqPin)
        then(kept ?? pinned)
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
        var pad = GamepadManager.shared.resolveType(
            setting: PunktfunkConnection.GamepadType(
                rawValue: UInt32(clamping: effective.gamepadType)) ?? .auto)
        if let name = ProcessInfo.processInfo.environment["PUNKTFUNK_REMOTE_GAMEPAD"],
           let g = PunktfunkConnection.GamepadType(name: name) {
            // Back through resolveType so the lever is adopted as the session's setting: the
            // per-pad arrivals declare it too, which is what the host actually builds from.
            pad = GamepadManager.shared.resolveType(setting: g)
        }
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
