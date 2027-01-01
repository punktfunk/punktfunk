// The home screen: a grid of saved hosts + an "On this network" section of mDNS-discovered
// hosts, with its toolbar and the pairing / speed-test / add navigation. The connect
// logic lives in ContentView (it reads the @AppStorage stream mode) and is passed in as closures.

import PunktfunkKit
import SwiftUI
// The tvOS slide transition ships with the Xcode PROJECT only — its manifest breaks SwiftPM's
// whole-graph validation, so `swift build` never sees it. `canImport` rather than `os(tvOS)` so
// the tvOS sources still TYPECHECK from the command line, where the module is genuinely absent;
// in the app it is present and the transition applies.
#if os(tvOS) && canImport(SwiftUINavigationTransitions)
import SwiftUINavigationTransitions
#endif

struct HomeView: View {
    @ObservedObject var store: HostStore
    @ObservedObject var model: SessionModel
    @ObservedObject var discovery: HostDiscovery
    /// The preset catalog — the source of the card chips, the "Connect with ▸" menu, and the
    /// pinned host+preset cards the grid renders alongside their host (design §5.2a).
    @ObservedObject private var presets = PresetStore.shared
    @Binding var showAddHost: Bool
    @Binding var pairingTarget: StoredHost?
    @Binding var speedTestTarget: StoredHost?
    @Binding var libraryTarget: LibraryTarget?
    /// Start a session with this host, using the given preset selection — `.inherit` for a plain
    /// card tap (the host's binding), an explicit pick from "Connect with ▸" or a pinned card.
    let connect: (StoredHost, PresetSelection) -> Void
    /// Make this device a controller for this host.
    let useAsController: (StoredHost) -> Void
    let connectDiscovered: (DiscoveredHost) -> Void
    /// Pairing succeeded (tvOS PairSheet route) — pin it (ContentView guards staleness).
    let onPaired: (StoredHost, PairedHost) -> Void
    /// Picked a title in the library — start a session that launches it, with the
    /// shelf's preset (a pinned card's own; the host's binding on its primary card).
    let onLaunchTitle: (LibraryTarget, String) -> Void
    /// Stream a shelf's host without launching anything (its menu's Connect / Resume row).
    let onConnectShelf: (LibraryTarget) -> Void
    /// Explicit Wake-on-LAN of an offline host — fires the packet and waits for it to come online
    /// (the "Waking…" overlay), without connecting. Routed through ContentView's HostWaker.
    let wake: (StoredHost) -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    #if os(macOS)
    @Environment(\.openWindow) private var openWindow
    /// The first headset this Mac sees, and a VR stream's start and end, change a card's menu.
    @ObservedObject private var vr = VrStreamDriver.shared
    #else
    /// The host whose page is pushed.
    @State private var detailTarget: StoredHost.ID?
    #endif
    #if os(visionOS)
    /// A VR stream's start and end change a card's menu.
    @ObservedObject private var vr = VisionVrLauncher.shared
    #endif
    #if os(iOS) || os(visionOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    /// The host whose page is up as the iPad's sheet of sections.
    @State private var sectionsHost: StoredHost?
    #endif
    #if os(iOS) || os(visionOS) || os(tvOS)
    /// An act the sectioned page handed back, run once the page is gone.
    @State private var pendingHandOff: HostPageRequest?
    #endif
    #if !os(tvOS)
    /// A link pasted into the Add host form, until its sheet is gone.
    @State private var typedLink: URL?
    #endif
    /// The start-screen pointer; the default host's tile carries a star.
    @AppStorage(DefaultsKey.defaultHost) private var defaultHostID = ""
    /// The outcome of the last "Send Logs to Host" — drives its alert.
    @State private var sendLogsResult: (ok: Bool, message: String)?
    /// The saved host a typed address turned out to belong to — drives its alert.
    @State private var joinedHost: StoredHost?
    /// What each paired host says this device may do to it (`design/host-actions.md` §7).
    @StateObject private var hostPower = HostPowerStore.shared
    /// The screen each paired host streams this device, on the same beat.
    @StateObject private var hostScreens = HostScreenStore.shared
    /// How many profiles each paired host lists, on the same beat.
    @StateObject private var hostProfiles = HostProfileStore.shared
    /// "Switch profile…": the picker, opened from a card's menu.
    @StateObject private var profileSwitch = ProfileSwitch()
    /// What each paired host is playing right now — refreshed on the same beat below.
    @StateObject private var nowPlaying = NowPlayingStore.shared
    /// A destructive host action awaiting its confirmation.
    @State private var confirmHostAction: PendingHostAction?
    @State private var hostActionResult: (ok: Bool, message: String)?
    /// "Link copied", a moment over the screen's foot (`DoneLine`).
    @State private var linkCopied: String?
    /// A VR start that waits for the answer about gaze (`VrGazeQuestion`).
    @State private var vrGazeAsk: VrGazeAsk?
    // How this device shows its own list. The sort defaults to `.added`, so an update never
    // rearranges anyone's hosts.
    @AppStorage(DefaultsKey.hostSort) private var sortRaw = SettingDefault.hostSort
    @AppStorage(DefaultsKey.hostGrouping) private var groupingRaw = SettingDefault.hostGrouping

    var body: some View {
        NavigationStack {
            Group {
                if store.hosts.isEmpty && discoveredUnsaved.isEmpty {
                    #if os(tvOS)
                    emptyState // no pull-to-refresh on a remote; the action row carries Refresh
                    #else
                    // Inside a ScrollView purely so the pull gesture works on the ONE screen
                    // where a rescan matters most: the one that found nothing.
                    ScrollView {
                        emptyState
                            .frame(maxWidth: .infinity)
                            .containerRelativeFrame(.vertical)
                    }
                    .refreshable { await discovery.rescan() }
                    #endif
                } else {
                    ScrollView {
                        if !store.hosts.isEmpty {
                            LazyVStack(alignment: .leading, spacing: gridSpacing) {
                                ForEach(hostGroups) { group in
                                    if let title = group.title {
                                        groupHeader(title, accent: group.accent)
                                    }
                                    LazyVGrid(columns: gridColumns, spacing: gridSpacing) {
                                        ForEach(group.cards) { card in
                                            hostCard(card.host, pinned: card.pinned)
                                        }
                                    }
                                }
                            }
                            .padding()
                            // Cards slide to their new place when a sort, a group or a host's
                            // reachability reorders them.
                            .animation(reduceMotion ? nil : .snappy, value: gridOrder)
                            // Mirror of the action row's focusSection below: an UPWARD move from
                            // the centered buttons must land back in the grid even when no card
                            // sits in the buttons' columns (a lone top-left card, say). The grid
                            // spans the row, so the section catches every upward ray.
                            #if os(tvOS)
                            .focusSection()
                            #endif
                        }
                        if !discoveredUnsaved.isEmpty {
                            discoveredSection
                        }
                        #if os(tvOS)
                        // Actions live below the hosts, not between them.
                        HStack(spacing: 32) {
                            Button {
                                showAddHost = true
                            } label: {
                                Label(L10n.hostsAdd, systemImage: "plus")
                            }
                            refreshButton
                        }
                        .padding(.top, 24)
                        // One FULL-WIDTH focus target for any downward move out of the grid.
                        // focusSection alone is not enough: the engine tests the section's
                        // FRAME, and a content-hugging centered HStack only overlaps the middle
                        // columns — a swipe down from an outer card dead-ends and the actions
                        // are unreachable by remote. Stretching the section across the row means
                        // every column's downward ray hits it.
                        .frame(maxWidth: .infinity)
                        .focusSection()
                        #endif
                    }
                    #if !os(tvOS)
                    .refreshable { await discovery.rescan() }
                    #endif
                }
            }
            // A TV's tab bar names the place, so its root carries no title.
            #if os(iOS) || os(visionOS)
            .modifier(TabTitle(L10n.hostsTab, compact: sizeClass == .compact))
            #elseif os(macOS)
            .navigationTitle(L10n.hostsTab)
            #endif
            // The host page, from a card's ⓘ or its menu (design/apple-touch-ui-overhaul.md
            // §2.4), and the speed test pushed from it. The Mac opens both in the host's own
            // window (`MacHostWindow`).
            #if !os(macOS)
            .navigationDestination(item: $detailTarget) { id in
                #if os(tvOS)
                // The iPad's sectioned page; what it hands back runs once the pop has finished.
                HostSectionsView(hostID: id, store: store) { request in
                    pendingHandOff = request
                    detailTarget = nil
                }
                .onDisappear(perform: runHandOff)
                #else
                HostDetailView(
                    store: store, hostID: id, actions: { hostActions(for: $0, pinned: nil) })
                #endif
            }
            .navigationDestination(item: $speedTestTarget) { host in
                SpeedTestView(host: host)
                    .navigationTitle(L10n.speedtestTitle)
                    #if os(iOS) || os(visionOS)
                    .navigationBarTitleDisplayMode(.inline)
                    #endif
            }
            #endif
            #if os(tvOS)
            // Pushed routes — the Settings-app navigation feel (push animation, Menu
            // pops) instead of modal overlays.
            .navigationDestination(isPresented: $showAddHost) {
                AddHostSheet(onSave: addTyped, onLink: DeepLinkInbox.post)
            }
            .navigationDestination(item: $pairingTarget) { host in
                PairSheet(host: host) { paired in onPaired(host, paired) }
            }
            #endif
            #if !os(tvOS)
            .toolbar {
                #if os(iOS) || os(visionOS)
                // Arrange and Add in two glass pills: one changes the view, one adds a host. A
                // touch screen rescans with a pull.
                if showsArrangeMenu {
                    ToolbarItem(placement: .topBarTrailing) { arrangeMenu }
                    #if os(iOS)
                    if #available(iOS 26, *) { ToolbarSpacer(.fixed, placement: .topBarTrailing) }
                    #endif
                }
                ToolbarItem(placement: .topBarTrailing) { addHostButton }
                #if os(visionOS)
                ToolbarItem(placement: .topBarTrailing) { NewWindowButton() }
                #endif
                #else
                if showsArrangeMenu {
                    ToolbarItem(placement: .primaryAction) {
                        arrangeMenu
                            .help(L10n.appleHostsArrangeHint)
                    }
                }
                ToolbarItem(placement: .primaryAction) {
                    refreshButton
                        .help(L10n.hostsRescanHint)
                }
                ToolbarItem(placement: .primaryAction) {
                    addHostButton
                        .help(L10n.hostsAddTileHint)
                }
                ToolbarItem {
                    SettingsLink {
                        Label(L10n.hostsOpenSettings, systemImage: "gearshape")
                    }
                    .help(L10n.appleHostsSettingsHint)
                }
                #endif
            }
            #endif
        }
        .alert(
            sendLogsResult?.ok == true
                ? L10n.appleHostcardLogsSentTitle : L10n.appleHostcardLogsFailedTitle,
            isPresented: Binding(
                get: { sendLogsResult != nil },
                set: { if !$0 { sendLogsResult = nil } })
        ) {
            Button(L10n.commonOk, role: .cancel) {}
        } message: {
            Text(sendLogsResult?.message ?? "")
        }
        .alert(
            joinedHost.map { L10n.hostsAddressJoined(host: $0.displayName) } ?? "",
            isPresented: Binding(
                get: { joinedHost != nil },
                set: { if !$0 { joinedHost = nil } })
        ) {
            Button(L10n.commonOk, role: .cancel) {}
        }
        // A host action that loses something running on that machine asks first: a mis-tap on a
        // phone must not be able to do that. Sleep is reversible from the same menu
        // ("Wake Host"), so it never reaches here.
        .alert(
            confirmHostAction.map { L10n.hostPowerConfirmTitle(action: $0.action.label) } ?? "",
            isPresented: Binding(
                get: { confirmHostAction != nil },
                set: { if !$0 { confirmHostAction = nil } })
        ) {
            Button(L10n.commonCancel, role: .cancel) { confirmHostAction = nil }
            if let pending = confirmHostAction {
                Button(pending.action.label, role: .destructive) {
                    confirmHostAction = nil
                    runHostAction(pending.action, on: pending.host)
                }
            }
        } message: {
            Text(
                confirmHostAction.map {
                    SlotId.hostConfirmBody($0.action.id, host: $0.host.displayName)
                } ?? "")
        }
        .alert(
            hostActionResult?.ok == true
                ? L10n.appleHostcardActionDoneTitle : L10n.appleHostcardActionFailedTitle,
            isPresented: Binding(
                get: { hostActionResult != nil },
                set: { if !$0 { hostActionResult = nil } })
        ) {
            Button(L10n.commonOk, role: .cancel) {}
        } message: {
            Text(hostActionResult?.message ?? "")
        }
        .modifier(DoneLine(line: $linkCopied))
        .modifier(VrGazeQuestion(ask: $vrGazeAsk))
        #if os(macOS)
        .frame(minWidth: 480, minHeight: 360)
        #endif
        .tvPushSlide()
        .sheet(item: $profileSwitch.ask) { ProfilePickerView(ask: $0) }
        #if !os(tvOS)
        // The join prompt is a sheet too, so the link waits until this one is gone.
        .sheet(isPresented: $showAddHost, onDismiss: openTypedLink) {
            AddHostSheet(onSave: addTyped, onLink: { typedLink = $0 })
        }
        #if os(iOS) || os(visionOS)
        // The iPad's host page, laid out like the Mac's host window.
        .sheet(item: $sectionsHost, onDismiss: runHandOff) { host in
            HostSectionsView(hostID: host.id, store: store) { request in
                pendingHandOff = request
                sectionsHost = nil
            }
            .settingsSheetSizing()
        }
        #endif
        #endif
    }

    // MARK: - Cards

    /// The grid's bands, ordered and divided per this device's preference — cards and all, so a
    /// pinned card can be filed under the preset it connects with rather than under its host's
    /// binding (`HostArrangement`).
    private var hostGroups: [HostGroup] {
        HostArrangement.groups(
            hosts: store.hosts, catalog: presets.catalog,
            online: Set(store.hosts.filter(isOnline).map(\.id)),
            sort: HostSort(rawValue: sortRaw) ?? .added,
            grouping: HostGrouping(rawValue: groupingRaw) ?? .none)
    }

    /// Every card id in the order the grid draws them, bands included: what the grid's motion
    /// follows.
    private var gridOrder: [String] {
        hostGroups.flatMap { [$0.id] + $0.cards.map(\.id) }
    }

    /// Online = answered the last reachability probe. A live advert is deliberately NOT enough:
    /// it is a cache entry a sleeping host keeps alive for up to 75 minutes (`HostStore.isReachable`).
    /// One definition, used by the cards and by the Status grouping alike.
    private func isOnline(_ host: StoredHost) -> Bool {
        store.probedOnline.contains(host.id)
    }

    /// Save what the Add host form gave. When a saved host answers at that address, say that
    /// the address went onto its card (`HostStore.addTyped`).
    private func addTyped(_ host: StoredHost) {
        Task { joinedHost = await store.addTyped(host) }
    }

    #if !os(tvOS)
    private func openTypedLink() {
        guard let link = typedLink else { return }
        typedLink = nil
        DeepLinkInbox.post(link)
    }
    #endif

    private func groupHeader(_ title: String, accent: String?) -> some View {
        HStack(spacing: 7) {
            Circle()
                .fill(Color(hex: accent ?? "") ?? Color.secondary.opacity(0.5))
                .frame(width: 7, height: 7)
                .accessibilityHidden(true) // the title says it
            Text(title)
                .font(.geist(13, .semibold, relativeTo: .subheadline))
                .foregroundStyle(.secondary)
        }
        .padding(.top, 4)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }

    private func hostCard(_ host: StoredHost, pinned: StreamPreset?) -> some View {
        HostCardView(
            host: host,
            isOnline: isOnline(host),
            isConnecting: model.phase == .connecting && model.activeHost?.id == host.id,
            // The star marks the default HOST; pinned cards stay quiet.
            isDefaultHost: pinned == nil && host.id == defaultHost,
            isBusy: model.isBusy,
            actions: hostActions(for: host, pinned: pinned),
            pinnedPreset: pinned,
            nowPlaying: nowPlaying.title(for: host))
    }

    /// Everything a card and the host page can do for `host`, run on this grid's sheets; a copied
    /// link says so over the grid.
    private func hostActions(for host: StoredHost, pinned: StreamPreset?) -> HostActions {
        HostActions(
            host: host, pinned: pinned, online: isOnline(host), store: store,
            presets: presets.presets, power: hostPower.actions(for: host),
            screens: hostScreens.targets(for: host), profiles: hostProfiles.listed(host),
            surface: HostActionSurface(
                connect: { connect(host, $0) },
                launch: { onLaunchTitle(LibraryTarget(host: host, preset: $1), $0) },
                pair: { if !model.isBusy { pairingTarget = host } },
                browse: { libraryTarget = LibraryTarget(host: host, preset: $0) },
                speedTest: { if !model.isBusy { speedTestTarget = host } },
                sendLogs: { Task { sendLogsResult = await SendLogs.toHost(host) } },
                wake: { wake(host) },
                showDetails: { showDetails(host) },
                runPower: { hostAction($0, on: host) },
                switchProfile: { profileSwitch.start(host, store: store) },
                screenRefused: { hostActionResult = (false, $0) },
                linkCopied: { linkCopied = String(localized: L10n.hostcardLinkCopied) },
                useAsController: { useAsController(host) }
            ).startingVr(host, asking: $vrGazeAsk))
    }

    /// The host page: its own window on the Mac, a sheet of sections on the iPad, pushed on the
    /// iPhone and Apple TV.
    private func showDetails(_ host: StoredHost) {
        #if os(macOS)
        openWindow(id: MacHostWindow.sceneID, value: host.id)
        #elseif os(iOS) || os(visionOS)
        if sizeClass == .regular { sectionsHost = host } else { detailTarget = host.id }
        #else
        detailTarget = host.id
        #endif
    }

    #if os(iOS) || os(visionOS) || os(tvOS)
    /// The iPad's host sheet or the TV's host page closed on an act that belongs to the grid: run
    /// it now it is gone.
    private func runHandOff() {
        guard let request = pendingHandOff else { return }
        pendingHandOff = nil
        guard let host = store.hosts.first(where: { $0.id == request.hostID }) else { return }
        switch request {
        case .connect(_, let selection): connect(host, selection)
        case .browse: libraryTarget = LibraryTarget(host: host)
        case .wake: wake(host)
        case .pair: if !model.isBusy { pairingTarget = host }
        case .controller: useAsController(host)
        }
    }
    #endif

    /// A host action picked from a card's menu, on its `HostOffers.route`.
    private func hostAction(_ action: HostAction, on host: StoredHost) {
        switch HostOffers.route(action: action) {
        case .explain(let why): hostActionResult = (false, why)
        case .confirm: confirmHostAction = PendingHostAction(host: host, action: action)
        case .run: runHostAction(action, on: host)
        }
    }

    private func runHostAction(_ action: HostAction, on host: StoredHost) {
        Task { hostActionResult = await hostPower.invoke(action, on: host) }
    }

    /// The "On this network" header and the discovered hosts under it, on the saved grid's margins.
    private var discoveredSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label(L10n.hostsSectionDiscovered, systemImage: "antenna.radiowaves.left.and.right")
                .font(.geist(Self.discoveredHeaderSize, .semibold, relativeTo: .headline))
                .accessibilityAddTraits(.isHeader)
            LazyVGrid(columns: gridColumns, spacing: gridSpacing) {
                ForEach(discoveredUnsaved) { discovered in
                    DiscoveredCardView(
                        discovered: discovered, isBusy: model.isBusy,
                        onConnect: { connectDiscovered(discovered) })
                }
            }
        }
        .padding([.horizontal, .bottom])
        .padding(.top, store.hosts.isEmpty ? 16 : 8)
        // Same reachability contract as the saved grid above — see its focusSection comment.
        #if os(tvOS)
        .focusSection()
        #endif
    }

    #if os(tvOS)
    private static let discoveredHeaderSize: CGFloat = 24
    #else
    private static let discoveredHeaderSize: CGFloat = 17
    #endif

    /// Discovered hosts not already saved (see `HostDiscovery.unsaved` — shared with the gamepad
    /// launcher so both screens classify hosts identically).
    private var discoveredUnsaved: [DiscoveredHost] {
        discovery.unsaved(among: store.hosts)
    }

    /// The host Start in opens on: explicit, or the only paired one.
    private var defaultHost: StoredHost.ID? {
        StartScreen.defaultHost(id: defaultHostID, hosts: store.hosts).host?.id
    }

    // MARK: - Chrome

    private var emptyState: some View {
        ContentUnavailableView {
            Label(L10n.hostsEmptyTitle, systemImage: "rectangle.connected.to.line.below")
        } description: {
            Text(L10n.hostsEmptyBody)
        } actions: {
            Button(L10n.hostsAdd) { showAddHost = true }
                .glassProminentButtonStyle()
                #if os(iOS) || os(visionOS)
                .controlSize(.large)
                #endif
            // The screen a host SHOULD have appeared on is where a rescan is worth offering
            // outright rather than hiding behind a pull gesture.
            Button(L10n.hostsRescan) { discovery.refresh() }
                .disabled(discovery.isScanning)
                #if os(iOS) || os(visionOS)
                .controlSize(.large)
                #endif
        }
    }

    private var addHostButton: some View {
        Button {
            showAddHost = true
        } label: {
            Label(L10n.hostsAdd, systemImage: "plus")
        }
    }

    /// Re-run mDNS discovery from scratch. `HostDiscovery`'s sweep heals a dead browse on its own,
    /// so this is the manual fallback — and the fastest way past the iOS local-network
    /// permission gate, which only a NEW browser can clear.
    private var refreshButton: some View {
        Button {
            discovery.refresh()
        } label: {
            Label(L10n.hostsRescan, systemImage: "arrow.clockwise")
        }
        .disabled(discovery.isScanning)
    }

    #if !os(tvOS)
    /// One host has no order and nothing to divide, so the control stays out of the way until
    /// there is a list to arrange.
    private var showsArrangeMenu: Bool { store.hosts.count > 1 }

    /// Sort and group as two submenu rows in one menu — both are about the same list, and
    /// splitting them across two toolbar items would say otherwise.
    private var arrangeMenu: some View {
        Menu {
            MenuChoices(
                title: String(localized: L10n.hostsSort),
                symbol: "arrow.up.arrow.down",
                choices: HostSort.allCases.map {
                    MenuChoice(label: $0.label, symbol: $0.symbol, tag: $0.rawValue)
                },
                selection: $sortRaw)
            MenuChoices(
                title: String(localized: L10n.hostsGroup),
                symbol: "rectangle.3.group",
                choices: HostGrouping.allCases.map {
                    MenuChoice(label: $0.label, symbol: $0.symbol, tag: $0.rawValue)
                },
                selection: $groupingRaw)
        } label: {
            Label(L10n.hostsArrange, systemImage: "line.3.horizontal.decrease")
        }
        .viewOptionsMenuStyle()
    }
    #endif

    /// The columns fill the width everywhere, so no window width leaves a gutter beside the cards:
    /// adaptive packs as many as fit and widens them to close the gap, which keeps a card under
    /// twice the minimum. Touch-first on iOS: one column on iPhone portrait, 3–4 on iPad.
    private var gridColumns: [GridItem] {
        #if os(macOS)
        [GridItem(.adaptive(minimum: 250), spacing: 16)]
        #elseif os(tvOS)
        // Tracks CardMetrics' 10-foot sizes — at the 30pt name a 320pt column truncates
        // every hostname longer than ~10 characters.
        [GridItem(.adaptive(minimum: 460), spacing: 48)]
        #else
        [GridItem(.adaptive(minimum: 280), spacing: 16)]
        #endif
    }

    private var gridSpacing: CGFloat {
        #if os(tvOS)
        48 // the focused card scales up — give it room instead of overlapping siblings
        #else
        16
        #endif
    }
}

extension View {
    /// The Settings-app slide for every push in a tvOS stack; SwiftUI's own is a bare crossfade.
    /// Spring-driven at ~0.87 damping: it settles fast, with no visible overshoot.
    @ViewBuilder func tvPushSlide() -> some View {
        #if os(tvOS) && canImport(SwiftUINavigationTransitions)
        customNavigationTransition(
            .slide.animation(.interpolatingSpring(stiffness: 300, damping: 30)))
        #else
        self
        #endif
    }
}

/// LAN browse and host presence for as long as the home is up, whichever tab or page shows.
/// On the container, because a grid that owns them stops both when a tab or a push covers it.
struct HomePresence: ViewModifier {
    let store: HostStore
    let discovery: HostDiscovery

    func body(content: Content) -> some View {
        content
            .onAppear { discovery.start() }
            .onDisappear { discovery.stop() }
            .task {
                await store.keepPresence(
                    discovery: discovery, power: .shared, nowPlaying: .shared)
            }
    }
}

/// One option in a sort or group menu: its words, its symbol, the stored value.
struct MenuChoice: Identifiable {
    let label: String
    var symbol: String?
    let tag: String
    var id: String { tag }
}

/// A sort or group list in a menu: a submenu row showing the current value, with the options
/// inside. tvOS has no submenus, so there the list sits under its heading.
struct MenuChoices: View {
    let title: String
    let symbol: String
    let choices: [MenuChoice]
    @Binding var selection: String

    var body: some View {
        #if os(tvOS)
        Section(title) {
            Picker(title, selection: $selection) { options }
        }
        #else
        Picker(selection: $selection) {
            options
        } label: {
            Label(title, systemImage: symbol)
        }
        .pickerStyle(.menu)
        #endif
    }

    private var options: some View {
        ForEach(choices) { choice in
            if let symbol = choice.symbol {
                Label(choice.label, systemImage: symbol).tag(choice.tag)
            } else {
                Text(choice.label).tag(choice.tag)
            }
        }
    }
}

extension View {
    /// The sort/group button sits in the toolbar next to plain buttons and looks like them.
    func viewOptionsMenuStyle() -> some View {
        #if os(macOS)
        // A Menu draws its label in the accent colour; a Button draws it in the label colour.
        tint(.primary)
        #elseif os(visionOS)
        // The menu indicator would widen the button to a capsule.
        menuIndicator(.hidden).buttonBorderShape(.circle)
        #else
        self
        #endif
    }
}

#if !os(tvOS)
/// A tab root's title: Hosts, Library and the Settings list. On an iOS 26 phone (`compact`, read
/// by the caller outside any split-view column) it is a leading inline title in the large title's
/// typeface, so it stays at the left edge when the content scrolls; iOS would center a collapsed
/// title. Elsewhere it is the system's title.
struct TabTitle: ViewModifier {
    let text: LocalizedStringResource
    let compact: Bool

    init(_ text: LocalizedStringResource, compact: Bool) {
        self.text = text
        self.compact = compact
    }

    /// `compact` switches modifier values, never the view's structure: a size-class change (an
    /// iPad window resized, a large phone turned) must not rebuild the tab's content.
    func body(content: Content) -> some View {
        #if os(iOS)
        if #available(iOS 26, *) {
            content
                .navigationTitle(text)
                .toolbarTitleDisplayMode(compact ? .inline : .automatic)
                .toolbar(removing: compact ? .title : nil)
                .toolbar {
                    if compact {
                        ToolbarItem(placement: .topBarLeading) {
                            // At its own width: the bar clips it otherwise.
                            Text(text)
                                .font(.geist(34, .bold, relativeTo: .largeTitle))
                                .fixedSize()
                                // Past this size a long title runs into the toolbar's buttons.
                                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                                .accessibilityAddTraits(.isHeader)
                        }
                        .sharedBackgroundVisibility(.hidden)
                    }
                }
        } else {
            content.navigationTitle(text)
        }
        #else
        content.navigationTitle(text)
        #endif
    }
}
#endif
