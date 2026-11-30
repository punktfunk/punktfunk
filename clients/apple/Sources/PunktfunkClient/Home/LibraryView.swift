// The host's game library: a poster grid fetched over the management API, from which titles are
// launched. Reached from the Library tab, a host card's Browse Library action, a `browse` link
// or the Start in setting.
//
// Three behaviours here make the round trip (browse → play → quit → browse) hold together:
// the catalog is cached so a sleeping host still shows its titles, opening the screen wakes
// that host so it is warm by the time one is picked, and the position in the grid survives
// the stream. Titles already running are marked and sorted first.
//
// Gated on the host being PAIRED: the library dials with the pinned identity
// (`HostOffers.resolve`).

import PunktfunkKit
import SwiftUI

/// Which library shelf is open: a host, and — when it was opened from a PINNED host+preset card
/// (design/client-settings-profiles.md §5.2a) — that card's preset, which every title launched off
/// the shelf then runs with, exactly as the card's own tap would.
///
/// One value rather than a host plus a preset carried beside it: a host and its pinned cards are
/// different cards on the grid, so "which library" is not answered by the host alone. That is also
/// why `id` folds the preset in — a presentation keyed on the host would not re-present when you
/// move between a host's own shelf and one of its pins.
struct LibraryTarget: Identifiable, Hashable {
    let host: StoredHost
    /// `.inherit` from the host's own card (its binding decides); `.preset` from
    /// a pinned card. `.defaults` never reaches here — nothing opens a library "with the globals".
    var preset: PresetSelection = .inherit
    /// Start in Stream: the UI that takes this shelf also connects to the host's desktop.
    var stream = false

    var id: String {
        switch preset {
        case .inherit: host.id.uuidString
        case .defaults: "\(host.id.uuidString)#defaults"
        case .preset(let id): "\(host.id.uuidString)#\(id)"
        }
    }

    /// The pinned preset's id, if this shelf belongs to a pinned card.
    var pinnedPresetID: String? {
        if case .preset(let id) = preset { return id }
        return nil
    }

    /// What the screen calls itself: the host, and the preset when a pinned card opened it — the
    /// same `host · preset` shape that card wears, so which shelf you are on is on screen rather
    /// than remembered from the card you pressed. A pin whose preset has since been deleted
    /// resolves as no preset everywhere else, and reads as the plain host here.
    @MainActor func title(in catalog: PresetStore) -> String {
        guard let id = pinnedPresetID, let preset = catalog.preset(id: id) else {
            return host.displayName
        }
        return "\(host.displayName) \u{b7} \(preset.name)"
    }
}

extension LibraryTarget {
    /// Every shelf there is: each paired host, then each preset pinned to it. The Library's host
    /// filter lists these, on the touch UI and the Mac alike.
    @MainActor static func shelves(of hosts: [StoredHost], presets: PresetStore) -> [LibraryTarget] {
        hosts.filter { $0.pinnedSHA256 != nil }.flatMap { host in
            [LibraryTarget(host: host)]
                + presets.catalog.pinned(for: host).map {
                    LibraryTarget(host: host, preset: .preset($0.id))
                }
        }
    }
}

struct LibraryView: View {
    @ObservedObject var store: HostStore
    /// The shelf being browsed — the host, plus the pinned preset when a pinned card opened it.
    let target: LibraryTarget
    /// Tapping a title starts a session that asks the host to launch it (the library id is passed
    /// through). `nil` ⇒ browse-only (cards aren't tappable). The PRESET a launch runs with is the
    /// caller's to apply: it holds `target` and connects with `target.preset`.
    var onLaunch: ((String) -> Void)? = nil
    /// Stream this shelf's host without launching anything — "Resume <title>" while it has a
    /// game up. nil ⇒ browse-only, the same gate `onLaunch` uses.
    var onConnect: (() -> Void)? = nil
    /// The Library tab's presentation (design §2.5): sections, no Close. `LibraryTabView` holds
    /// the tab's title, toolbar and search, which outlive a shelf.
    var inTab = false
    /// The title search over the tab's sections, owned by the tab.
    var query = ""
    /// The search tab's presentation (`searchBody`): it follows the Library tab's shelf and
    /// loads only what that shelf lacks. No watch, poll, stale note or scroll restore.
    var isSearch = false
    /// The tab's push of the hidden titles; nil keeps it here.
    var showHidden: Binding<Bool>?
    /// The tab's Reload presses: each change reloads the shelf.
    var reloadRequest = 0
    /// Stream a saved host's desktop, launching nothing: the tab's Desktops section.
    var onConnectHost: ((StoredHost) -> Void)?
    /// Drawn above the tab's sections, inside the scroll, so it moves with the title: the host
    /// filter.
    var tabHeader: AnyView?
    /// A pick from the host filter opened this shelf: the tab's sections come in on appear. Any
    /// other opening shows them on the first frame.
    var animateIn = false
    /// Wake the host and wait for it (the Waking… overlay), then run the closure. Offered when
    /// auto-wake is off and the host didn't answer; nil offers nothing.
    var wake: ((StoredHost, @escaping () -> Void) -> Void)?
    #if DEBUG
    /// Shot harness: a canned phase in place of the fetch (`ShotGallery.swift`).
    var shotPhase: ShotLibraryPhase?
    /// Shot harness: a section layout and favorites that never touch the device's own.
    var shotLayout: String?
    var shotFavorites: [String]?
    /// Shot harness: opens Customize.
    var shotCustomize = false
    /// Shot harness: the profile this shelf may hide titles for, by name.
    var shotHides: String?
    #endif
    /// The touch grid's sort (the shared `library_sort` key, the same one the console's bar
    /// writes) and its grouping (touch-only — sections are the touch analogue of the console's
    /// Collections place).
    @AppStorage(DefaultsKey.librarySort) private var sortRaw = SettingDefault.librarySort
    @AppStorage(DefaultsKey.libraryGroupBy) private var groupByRaw = ""
    @AutoWake private var autoWake
    @Environment(\.dismiss) private var dismiss
    /// Resolves a pinned shelf's preset NAME for the title (the target carries only its id).
    @ObservedObject private var presets = PresetStore.shared
    /// The shared "what is up on this host" answer, which this screen both READS (the menu's
    /// Resume row) and FEEDS: its own `/status` fetch below is the freshest one anybody has.
    @ObservedObject private var nowPlayingStore = NowPlayingStore.shared
    @ObservedObject private var favorites = LibraryFavorites.shared
    @AppStorage(DefaultsKey.librarySections) private var sectionsRaw =
        SettingDefault.librarySections
    #if os(tvOS)
    @State private var showCustomize = false
    #endif
    /// The title whose details sheet is up (the title menu's Details…).
    @State private var detailGame: GameEntry?
    /// An act pressed on that sheet that runs once the sheet is down
    /// (`LibraryShelf.Act.waitsForDetailsToClose`).
    @State private var afterDetails: (act: LibraryShelf.Act, game: GameEntry)?
    /// The title End Game is asking about, and what the host said when it refused.
    @State private var endingGame: GameEntry?
    @State private var endGameNotice: String?
    /// The title Remove Download is asking about.
    @State private var removingGame: GameEntry?
    /// The shelf went behind a full-screen details page (tvOS) or the hidden titles with its
    /// catalog loaded.
    @State private var keptForDetail = false
    /// The profile this shelf plays as, while the host lets this device hide its titles
    /// (`HideForMe.offer`). nil offers nothing.
    @State private var hidesFor: ListedProfile?
    /// The hidden titles are pushed over the shelf, when no tab holds that push (`showHidden`).
    @State private var ownShowHidden = false
    /// What a hide, or its undo, came to: a moment over the shelf.
    @State private var doneLine: String?
    @Environment(\.undoManager) private var undoManager
    #if os(tvOS)
    /// The focused tile's key: a hidden title hands focus to its neighbour.
    @FocusState private var focusedTile: String?
    /// The hidden titles' button, which takes focus back when they close.
    @FocusState private var hiddenFocused: Bool
    #endif

    /// The host this shelf belongs to — every fetch, every poster URL and the launch itself address
    /// it, and a pinned shelf is the same host seen through one of its cards.
    private var host: StoredHost { target.host }

    /// The titles, where they came from, and what the host runs: `LibraryShelf.reduce` fills it.
    @State private var shelf = LibraryShelf.State()
    /// Bumped by Reload, Retry and a pull: the load runs in the view's task, which leaving cancels.
    @State private var reloadToken = 0
    /// Where the library watch resumes (`watchLibrary`), from the last catalog the host answered.
    /// nil watches nothing.
    @State private var watchCursor: UInt64?
    /// Held back a moment, so a cache that answers at once never flashes a spinner or the
    /// waking note.
    @State private var spinnerDue = false
    /// A pull's spinner is up (`pull()`).
    @State private var pulling = false
    /// The running load began over remembered titles, so its waking note shows at once.
    @State private var remembered = false
    /// The tab's sections are up: set on appear, animated only under `animateIn`. A later
    /// `animateIn` with no remount (the current chip picked again) finds it set.
    @State private var entered = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Each host's shelf as this run last drew it, per profile (`shownKey`), so a shelf the filter
    /// switches back to opens on its titles, badges and provenance. Written only by
    /// `.onChange(of: shelf)`.
    @MainActor private static var shown: [String: LibraryShelf.State] = [:]

    /// This shelf's slot in `shown`: the host and the profile it plays as, which the catalog
    /// cache is keyed by too.
    private var shownKey: String {
        let current = store.hosts.first { $0.id == host.id } ?? host
        return "\(host.id.uuidString)|\(current.pickedProfile?.id ?? "")"
    }
    /// Guards the one-shot scroll restore. `onAppear` fires again on every re-layout (and once per
    /// section), and re-scrolling after the player has started browsing would yank the grid out
    /// from under them.
    @State private var restoredScroll = false
    /// Cover-art loader (the same paired identity + host pinning as the list fetch, reused across
    /// every poster in the grid). Built on appear for a shelf seen this run, and again by each
    /// `load()`; dropped on disappear.
    @State private var artLoader: (any LibraryArtSource)?
    /// Compact is a phone, or an iPad window as narrow as one: `gridMetrics` fits it three covers.
    @Environment(\.horizontalSizeClass) private var sizeClass
    #if os(iOS) || os(visionOS) || os(macOS)
    /// The plain grid's hardware-keyboard cursor (a game id), and the grid width the column count
    /// is derived from. nil until the first arrow press, so a touch user never sees a selection
    /// they didn't ask for.
    @State private var keyCursor: String?
    @State private var gridWidth: CGFloat = 0
    #endif

    /// Whether the hidden titles are pushed: the tab's flag, else this view's own.
    private var hiddenPushed: Binding<Bool> {
        showHidden ?? $ownShowHidden
    }

    /// The shelf with its toast, stale note, confirmations and download poll, apart from `body`
    /// so the type checker answers in time. The note's inset reaches every scroll view in
    /// `content`, and the toast, laid out inside that inset, sits above the note.
    private var prompted: some View {
        content
            .modifier(DoneLine(line: $doneLine))
            #if !os(tvOS)
            .safeAreaInset(edge: .bottom) {
                staleNote.animation(.smooth(duration: 0.25), value: shownStaleness)
            }
            #endif
            .confirmationDialog(
                endingGame.map { L10n.libEndGameConfirmTitle(title: $0.title) } ?? "",
                isPresented: Binding(get: { endingGame != nil }, set: { if !$0 { endingGame = nil } }),
                titleVisibility: .visible,
                presenting: endingGame
            ) { game in
                Button(L10n.libEndGame, role: .destructive) { endGame(game) }
            } message: { _ in
                Text(L10n.libEndGameConfirmBody)
            }
            .confirmationDialog(
                removingGame.map { L10n.libRemoveConfirmTitle(title: $0.title) } ?? "",
                isPresented: Binding(get: { removingGame != nil }, set: { if !$0 { removingGame = nil } }),
                titleVisibility: .visible,
                presenting: removingGame
            ) { game in
                Button(L10n.libDownloadRemove, role: .destructive) { changeInstall(game, .remove) }
            } message: { _ in
                Text(L10n.libRemoveConfirmBody)
            }
            .alert(
                endGameNotice ?? "",
                isPresented: Binding(get: { endGameNotice != nil }, set: { if !$0 { endGameNotice = nil } })
            ) {
                Button(L10n.commonOk, role: .cancel) {}
            }
            .navigationDestination(isPresented: hiddenPushed) {
                if let hidesFor {
                    HiddenTitlesView(
                        host: host, profile: hidesFor, artLoader: artLoader,
                        onShown: { moved($0, hidden: false) })
                }
            }
            #if os(tvOS)
            // Back from the hidden titles, focus returns to the button that opened them.
            .onChange(of: hiddenPushed.wrappedValue) { _, shown in if !shown { hiddenFocused = true } }
            #endif
            // Percentages move while a download runs and the shelf is up.
            .task(id: shelf.polls) {
                while shelf.polls, !isSearch, !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(2))
                    await refreshStatus()
                }
            }
    }

    var body: some View {
        prompted
            // In the tab, `LibraryTabView` draws the title, toolbar and search over every shelf.
            .modifier(LibraryTitle(title: inTab ? nil : L10n.libTitleHost(host: shelfTitle)))
            .toolbar {
                if !inTab {
                    #if os(macOS)
                    ToolbarItemGroup {
                        LibrarySortMenu()
                        hiddenButton
                        reloadButton
                    }
                    #else
                    ToolbarItem(placement: .primaryAction) { reloadButton }
                    ToolbarItem(placement: .primaryAction) { LibrarySortMenu() }
                    if HideForMe.hiddenEntry(hidesFor) != nil {
                        ToolbarItem(placement: .primaryAction) { hiddenButton }
                    }
                    #endif
                    // A gamepad-only user can't swipe a sheet away: Close is focusable. A TV's
                    // Menu button already goes back.
                    #if !os(tvOS)
                    ToolbarItem(placement: .cancellationAction) {
                        Button(L10n.commonClose) { dismiss() }
                    }
                    #endif
                }
            }
            .preference(key: LibraryHidesFor.self, value: hidesFor)
            .onChange(of: reloadRequest) { reload() }
            #if os(tvOS)
            // A TV's sheet is a narrow card; the details want the screen.
            .fullScreenCover(item: $detailGame, onDismiss: runAfterDetails) { detailSheet($0) }
            #else
            .sheet(item: $detailGame, onDismiss: runAfterDetails) { detailSheet($0) }
            #endif
            // Before the first frame: a seen shelf opens as drawn, loading, so the load re-derives
            // its error, wake offer and note; only it builds the loader here (a cold Keychain read
            // can block). A shelf kept behind details stays. Search takes the seen shelf as it
            // stands, since it runs no watch, and with none (a new profile) loads a fresh one.
            .onAppear {
                withAnimation(animateIn && !entered ? .smooth(duration: 0.3) : nil) { entered = true }
                let seen = Self.shown[shownKey]
                if artLoader == nil, seen != nil { artLoader = makeArtLoader() }
                if isSearch {
                    shelf = seen ?? LibraryShelf.State()
                    if seen == nil { shelf.loading = true }
                    return
                }
                guard shelf.games.isEmpty, !keptForDetail else { return }
                var prefill = seen ?? LibraryShelf.State()
                prefill.errorText = nil
                prefill.wakeOffered = false
                prefill.loading = true
                remembered = prefill.servedFromCacheAt != nil
                shelf = prefill
            }
            .onChange(of: shelf) { _, drawn in Self.shown[shownKey] = drawn }
            // Search loads only a shelf nobody has loaded, or one still loading.
            .task(id: reloadToken) {
                if keptForDetail {
                    keptForDetail = false
                    if !isSearch { await watchLibrary() }
                } else if !isSearch || shelf.loading {
                    await load()
                }
            }
            .task(id: shelf.loading) {
                spinnerDue = false
                guard shelf.loading else { return }
                try? await Task.sleep(for: .milliseconds(300))
                spinnerDue = shelf.loading
            }
            .onDisappear {
                // tvOS's full-screen details and the hidden titles hide the shelf without leaving
                // it: keep the loader they draw with, and skip the reload on return unless a load
                // was cut short. A reload would bring back a title the host has not yet dropped.
                if detailGame != nil || hiddenPushed.wrappedValue {
                    keptForDetail = !shelf.loading
                    return
                }
                // Hand the loader off before clearing it, so its pooled connections are closed
                // rather than left open on a screen the user has left.
                let leaving = artLoader
                artLoader = nil
                Task { await leaving?.close() }
            }
            #if os(tvOS)
            .sheet(isPresented: $showCustomize) { LibrarySectionsPanel() }
            #endif
            #if DEBUG && os(tvOS)
            .onAppear { if shotCustomize { showCustomize = true } }
            #endif
    }

    /// The provenance the stale note states. A load over live titles shows its waking note only
    /// once the spinner hold has passed and no pull spins, so a quick fetch shows none; a load
    /// over remembered titles keeps its note. The search tab, and a non-empty filter, show none.
    private var shownStaleness: LibraryStaleness {
        if isSearch || !query.isEmpty { return .none }
        if shelf.staleness == .waking, !remembered, !spinnerDue || pulling { return .none }
        return shelf.staleness
    }

    /// Says the titles are remembered rather than observed, and never as an error: a cached
    /// library is a working library, and a waking host is the case this path serves. A capsule
    /// in the bottom inset (`prompted`), so its coming and going moves no title. A TV keeps it
    /// inline above the titles, where the remote's focus reliably reaches its Wake button.
    @ViewBuilder private var staleNote: some View {
        if let text = shownStaleness.text {
            let note = HStack(spacing: 6) {
                Image(systemName: shownStaleness.symbol)
                    .accessibilityHidden(true)
                Text(text)
                wakeButton
            }
            .font(.geist(12, relativeTo: .caption))
            .foregroundStyle(.secondary)
            #if os(tvOS)
            note
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal)
                .padding(.top, 8)
            #else
            note
                #if os(macOS)
                .controlSize(.small)
                #endif
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .glassBackground(Capsule())
                .padding(.horizontal)
                .padding(.bottom, 8)
                .transition(.opacity)
            #endif
        }
    }

    @ViewBuilder private var content: some View {
        if isSearch {
            searchBody
        } else if inTab {
            tabBody
        } else if shelf.loading && shelf.games.isEmpty {
            ProgressView(String(localized: L10n.libLoading))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let errorText = shelf.errorText, shelf.games.isEmpty {
            errorState(errorText)
        } else if shelf.games.isEmpty {
            emptyState
        } else {
            #if os(tvOS)
            VStack(spacing: 0) {
                staleNote
                grid
            }
            #else
            grid
            #endif
        }
    }

    private var sort: LibrarySortKey { LibrarySortKey(stored: sortRaw) }
    private var groupBy: LibraryGroupBy? { LibraryGroupBy(stored: groupByRaw) }

    /// The plain grid, launchers included. Headers only when there is more than one section.
    /// A touch screen reloads it with a pull.
    private var grid: some View {
        let sections = LibraryShelf.grid(
            shelf.games, sort: sort, groupBy: groupBy, running: Set(shelf.running.keys))
        return ScrollViewReader { proxy in
            keyNavigation(sections: sections, proxy: proxy) {
                ScrollView {
                    gridBlock(sections, showsHeaders: sections.count > 1, proxy: proxy)
                        .padding(.vertical)
                }
                #if os(iOS) || os(visionOS)
                .refreshable { await pull() }
                #endif
            }
        }
    }

    /// Poster sections, each under its group's sub-header when `showsHeaders`: put back where
    /// the player was, and measured for the keyboard cursor. Leaving a stream re-presents this
    /// view, so the last title opened from this shelf is scrolled back to once, without
    /// animation. Search results stay at their top.
    private func gridBlock(
        _ sections: [LibraryShelf.Section], showsHeaders: Bool, proxy: ScrollViewProxy
    ) -> some View {
        VStack(alignment: .leading, spacing: 18) {
            ForEach(Array(sections.enumerated()), id: \.offset) { _, section in
                VStack(alignment: .leading, spacing: 8) {
                    if showsHeaders { sectionHeader(section.label) }
                    tiles(section.games)
                }
            }
        }
        .padding(.horizontal)
        .onAppear {
            guard !restoredScroll, !isSearch,
                  let last = LibraryScrollMemory.last(forHost: host.id.uuidString),
                  sections.contains(where: { $0.games.contains { $0.id == last } })
            else { return }
            restoredScroll = true
            proxy.scrollTo(last, anchor: .center)
        }
        #if os(iOS) || os(visionOS) || os(macOS)
        // Measured without taking part in layout: it tells the keyboard cursor how many columns
        // `.adaptive` produced.
        .background {
            GeometryReader { geo in
                Color.clear
                    .onAppear { gridWidth = geo.size.width }
                    .onChange(of: geo.size.width) { _, w in gridWidth = w }
            }
        }
        #endif
    }

    /// Arrow keys pick a title in the grid and Return launches it: an iPad on a Magic Keyboard
    /// with no pad sees this grid.
    @ViewBuilder private func keyNavigation(
        sections: [LibraryShelf.Section], proxy: ScrollViewProxy,
        @ViewBuilder content: () -> some View
    ) -> some View {
        #if os(iOS) || os(visionOS) || os(macOS)
        content()
            .gamepadKeyNavigation(
                active: onLaunch != nil,
                onMove: { direction in
                    guard let next = gridNav(sections: sections.map(\.games))
                        .move(from: keyCursor, direction) else { return }
                    keyCursor = next
                    withAnimation(.easeOut(duration: 0.18)) { proxy.scrollTo(next, anchor: .center) }
                },
                onConfirm: {
                    guard let launch = launchAndRemember, let id = keyCursor else { return }
                    launch(id)
                })
        #else
        content()
        #endif
    }

    // MARK: - The Library tab

    /// The Library tab: the stored sections in order, each hidden while it has nothing to show.
    /// The rows are computed once here, over the titles the search leaves; a word that leaves
    /// none says so. Under an animation (`animateIn`, a cold load's first titles) the sections
    /// rise in, a beat apart; a touch screen reloads the shelf with a pull.
    private var tabBody: some View {
        let rows = LibraryShelf.rows(
            shelf.games, sort: sort, groupBy: groupBy, running: Set(shelf.running.keys),
            favorites: Set(favoriteIDs), search: query)
        let rise: AnyTransition = reduceMotion ? .opacity : .opacity.combined(with: .offset(y: 8))
        return ScrollViewReader { proxy in
            keyNavigation(sections: rows.games, proxy: proxy) {
                ScrollView {
                    VStack(alignment: .leading, spacing: 26) {
                        #if os(tvOS)
                        tvActions
                        #endif
                        tabHeader
                        #if os(tvOS)
                        staleNote
                        #endif
                        if entered || !animateIn {
                            ForEach(Array(sectionLayout.visible.enumerated()), id: \.element) {
                                index, section in
                                tabSection(section, rows: rows, proxy: proxy)
                                    .transition(rise)
                                    .transaction {
                                        $0.animation = $0.animation?.delay(Double(min(index, 3)) * 0.03)
                                    }
                            }
                        }
                        shelfState
                        if !query.isEmpty, !shelf.games.isEmpty, rows.launchers.isEmpty,
                           rows.games.isEmpty {
                            noMatches
                        }
                    }
                    .padding(.vertical)
                }
                #if os(iOS) || os(visionOS)
                .refreshable { await pull() }
                #endif
            }
        }
    }

    /// What the search shows for `query`: the Recently played row while it is empty, else the
    /// paired hosts whose name matches and the matching titles, launchers first, in the shelf's
    /// sort and in no groups.
    private var searchFound: (recent: [GameEntry], hosts: [StoredHost], titles: [GameEntry]) {
        let rows = LibraryShelf.rows(
            shelf.games, sort: sort, groupBy: nil, running: Set(shelf.running.keys),
            favorites: [], search: query)
        guard !query.isEmpty else { return (rows.recent, [], []) }
        let hosts = store.hosts.filter {
            $0.pinnedSHA256 != nil && $0.displayName.localizedStandardContains(query)
        }
        return ([], hosts, rows.launchers + rows.games.flatMap(\.games))
    }

    /// The search tab: the host filter over `searchFound`. Before a word is typed, a shelf with
    /// nothing played says what the search does; a word that finds nothing says so.
    private var searchBody: some View {
        let found = searchFound
        let results: [LibraryShelf.Section] = [(String(localized: L10n.libSectionGames), found.titles)]
        return ScrollViewReader { proxy in
            keyNavigation(sections: results, proxy: proxy) {
                ScrollView {
                    VStack(alignment: .leading, spacing: 26) {
                        tabHeader
                        if query.isEmpty {
                            if !found.recent.isEmpty {
                                row(.recent) {
                                    ForEach(found.recent) { game in
                                        rowTile(tile(
                                            game, caption: PlayStatsText.lastPlayed(game.stats),
                                            scope: "recent"))
                                    }
                                }
                            } else if !shelf.games.isEmpty {
                                ContentUnavailableView {
                                    Label(L10n.libSearchTitles, systemImage: "magnifyingglass")
                                } description: {
                                    Text(L10n.libSearchBlurb)
                                }
                            }
                        } else {
                            desktops(found.hosts)
                            if !found.titles.isEmpty {
                                gridBlock(results, showsHeaders: false, proxy: proxy)
                            } else if found.hosts.isEmpty, !shelf.games.isEmpty {
                                noMatches
                            }
                        }
                        shelfState
                    }
                    .padding(.vertical)
                }
                #if os(iOS) || os(visionOS)
                .refreshable { await pull() }
                #endif
            }
        }
    }

    @ViewBuilder private func tabSection(
        _ section: LibrarySection, rows: LibraryShelf.Rows, proxy: ScrollViewProxy
    ) -> some View {
        switch section {
        case .desktops:
            desktops(store.hosts.filter { $0.pinnedSHA256 != nil })
        case .recent:
            if !rows.recent.isEmpty {
                row(section) {
                    ForEach(rows.recent) { game in
                        rowTile(
                            tile(game, caption: PlayStatsText.lastPlayed(game.stats), scope: "recent"))
                    }
                }
            }
        case .favorites:
            if !rows.favorites.isEmpty {
                row(section) {
                    ForEach(rows.favorites) { game in
                        rowTile(tile(game, scope: "favorites"))
                    }
                }
            }
        case .launchers:
            if !rows.launchers.isEmpty {
                row(section) {
                    ForEach(rows.launchers) { game in
                        rowTile(tile(game, scope: "launchers"))
                    }
                }
            }
        case .games:
            // Headed "Games" whatever the grouping; a platform or store heads each group under it.
            if !rows.games.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    shelfHeader(section.label)
                        .padding(.horizontal)
                    gridBlock(rows.games, showsHeaders: groupBy != nil, proxy: proxy)
                }
            }
        }
    }

    /// The Desktops row over `hosts`: a tile streams that host's desktop. Nothing with no hosts.
    @ViewBuilder private func desktops(_ hosts: [StoredHost]) -> some View {
        if let onConnectHost, !hosts.isEmpty {
            row(.desktops) {
                ForEach(hosts) { host in
                    LibraryDesktopTile(
                        host: host, isOnline: store.probedOnline.contains(host.id),
                        nowPlaying: nowPlayingStore.title(for: host),
                        action: { onConnectHost(host) })
                }
            }
        }
    }

    /// A horizontal row under its shelf heading, 8 pt apart, with a scroll bar on a Mac.
    private func row<Content: View>(
        _ section: LibrarySection, @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            shelfHeader(section.label)
                .padding(.horizontal)
            ScrollView(.horizontal, showsIndicators: Self.rowIndicators) {
                LazyHStack(alignment: .top, spacing: gridMetrics.spacing) {
                    content()
                }
                .padding(.horizontal)
                .padding(.vertical, Self.rowLift)
            }
            #if os(tvOS)
            // A focused card's shadow reaches past the row; clipped, it ends in a hard edge.
            .scrollClipDisabled()
            #endif
        }
        #if os(tvOS)
        // A full-width target: a move down from anywhere, the actions at the right included,
        // lands in the row even where its tiles don't reach.
        .focusSection()
        #endif
    }

    /// Loading, error or empty, in place of the shelf's sections. Desktops still show above it,
    /// and `stateHeight` keeps it clear of the host filter.
    @ViewBuilder private var shelfState: some View {
        if shelf.games.isEmpty {
            Group {
                if shelf.loading {
                    if spinnerDue { ProgressView(String(localized: L10n.libLoading)) }
                } else if let errorText = shelf.errorText {
                    errorState(errorText)
                } else {
                    emptyState
                }
            }
            .frame(maxWidth: .infinity, minHeight: Self.stateHeight)
        }
    }

    /// A typed word that matches no title, in the tab's filter and the search tab alike.
    private var noMatches: some View {
        ContentUnavailableView {
            Label(L10n.libNoMatches, systemImage: "magnifyingglass")
        } description: {
            Text(L10n.libNoMatchBody(query: query))
        }
        .frame(maxWidth: .infinity, minHeight: Self.stateHeight)
    }

    private var sectionLayout: LibrarySectionLayout {
        #if DEBUG
        if let shotLayout { return LibrarySectionLayout(stored: shotLayout) }
        #endif
        return LibrarySectionLayout(stored: sectionsRaw)
    }

    /// A row's tile at the grid's column width: with the grid's gap between them, a row's
    /// posters stand on the grid's columns. On a TV a row's cards are larger than the grid's,
    /// with room around them for the focused one.
    private func rowTile(_ tile: some View) -> some View {
        #if os(tvOS)
        tile.frame(width: 280)
        #else
        let metrics = gridMetrics
        return tile.containerRelativeFrame(.horizontal) { width, _ in
            LibraryGridNav.fit(
                width: width, minimum: metrics.minimum, spacing: metrics.spacing).width
        }
        #endif
    }

    /// The grid's column minimum and its gap, both ways and between a row's tiles. A compact
    /// width takes a smaller minimum and a tighter gap, three covers across a phone. A TV's gap
    /// leaves a focused card room to grow. The hidden titles' grid shares them.
    static func gridMetrics(compact: Bool) -> (minimum: CGFloat, spacing: CGFloat) {
        #if os(tvOS)
        (220, 40)
        #else
        compact ? (100, 12) : (130, 18)
        #endif
    }

    private var gridMetrics: (minimum: CGFloat, spacing: CGFloat) {
        Self.gridMetrics(compact: sizeClass == .compact)
    }

    #if os(tvOS)
    private static let rowLift: CGFloat = 20
    #else
    private static let rowLift: CGFloat = 0
    #endif

    /// A loading, error, empty or no-match state's least height in the tab, clear of the filter.
    #if os(tvOS)
    private static let stateHeight: CGFloat = 480
    #else
    private static let stateHeight: CGFloat = 320
    #endif

    /// A mouse has no sideways scroll, so a Mac's rows show their scroll bar.
    #if os(macOS)
    private static let rowIndicators = true
    #else
    private static let rowIndicators = false
    #endif

    private var favoriteIDs: [String] {
        #if DEBUG
        if let shotFavorites { return shotFavorites }
        #endif
        return favorites.ids(for: host.id.uuidString)
    }

    /// Opens what this shelf's profile hides. Only where the host lets this device hide its
    /// titles (`HideForMe.hiddenEntry`); anywhere else there is no such button.
    @ViewBuilder private var hiddenButton: some View {
        if let label = HideForMe.hiddenEntry(hidesFor) {
            Button { hiddenPushed.wrappedValue = true } label: { Label(label, systemImage: "eye.slash") }
                .help(label)
                #if os(tvOS)
                .focused($hiddenFocused)
                #endif
        }
    }

    #if os(tvOS)
    /// Sort, the hidden titles, Customize and Reload over the shelf, named: the TV's tab has no
    /// navigation bar, and focus doesn't cross from the tab bar to its row's end. A full-width
    /// target, so a move down from the tab bar lands here.
    private var tvActions: some View {
        HStack(spacing: 24) {
            LibrarySortMenu()
            hiddenButton
            Button { showCustomize = true } label: {
                Label(L10n.libCustomize, systemImage: "slider.horizontal.3")
            }
            reloadButton
        }
        .padding(.horizontal)
        .padding(.vertical, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .focusSection()
    }
    #endif

    #if os(iOS) || os(visionOS) || os(macOS)
    /// The keyboard cursor's model over the two grid sections. Rebuilt per press from the live
    /// sections so it can never point into a stale list.
    private func gridNav(sections: [[GameEntry]]) -> LibraryGridNav {
        LibraryGridNav(
            sections: sections.filter { !$0.isEmpty }.map { $0.map(\.id) },
            columns: columnCount)
    }

    /// The grid's column count at its measured width, so up/down move exactly one visual row.
    /// One column before the first measurement lands.
    private var columnCount: Int {
        LibraryGridNav.fit(
            width: gridWidth, minimum: gridMetrics.minimum, spacing: gridMetrics.spacing).count
    }
    #endif

    private func tiles(_ entries: [GameEntry]) -> some View {
        LazyVGrid(columns: columns, spacing: gridMetrics.spacing) {
            ForEach(entries) { game in
                tile(game, caption: sortCaption(game))
            }
        }
    }

    /// The rows that copy a title out of the games grid, each scoping its tiles' keys.
    private static let rowScopes = ["recent", "favorites", "launchers"]

    /// A tile's scroll id, rect and focus key: `scope` keeps a row's copy of a title from
    /// sharing the grid's, so the launch flies out of the copy that was pressed.
    private static func tileKey(_ id: String, scope: String) -> String {
        scope.isEmpty ? id : "\(scope):\(id)"
    }

    /// One poster: a tap launches it, a long-press or right-click offers the title's own acts.
    private func tile(_ game: GameEntry, caption: String? = nil, scope: String = "") -> some View {
        let key = Self.tileKey(game.id, scope: scope)
        return Group {
            if launchAndRemember != nil {
                Button { launch(game.id, frameID: key) } label: {
                    card(game, caption: caption, frameID: key)
                }
                    // A TV's plain style draws a platter round the label, a second card round the
                    // card; this one lifts the card itself.
                    #if os(tvOS)
                    .buttonStyle(TVCardButtonStyle())
                    #else
                    .buttonStyle(PosterButtonStyle())
                    #endif
                    #if os(visionOS)
                    // Concentric with the poster's corners, 6 pt out.
                    .cardHover(
                        RoundedRectangle(cornerRadius: GameCard.coverRadius, style: .continuous)
                            .inset(by: -6))
                    #endif
                    #if os(tvOS)
                    .focused($focusedTile, equals: key)
                    #endif
            } else {
                card(game, caption: caption, frameID: key)
            }
        }
        .id(key)
        .contextMenu { titleMenu(game) }
    }

    /// The tile's card. The keyboard ring marks only the tile `frameID` names.
    private func card(_ game: GameEntry, caption: String?, frameID: String) -> GameCard {
        GameCard(
            game: game, artLoader: artLoader, selected: isKeyCursor(frameID),
            isRunning: shelf.running[game.id] != nil,
            badge: TileBadge.forTitle(game.install, download: shelf.downloads[game.id]),
            caption: caption, hostName: shelfTitle, frameID: frameID, artRound: shelf.artRound)
    }

    /// A title's own acts, one level below a host card's (design §2.5).
    private func titleMenu(_ game: GameEntry) -> some View {
        ForEach(titleActs(game), id: \.self) { act in
            Button(
                act.label(game.install), systemImage: act.symbol,
                role: act == .endGame ? .destructive : nil
            ) { perform(act, on: game) }
        }
    }

    private func titleActs(_ game: GameEntry) -> [LibraryShelf.Act] {
        LibraryShelf.acts(
            game, running: shelf.running[game.id], download: shelf.downloads[game.id],
            grants: shelf.grants, canLaunch: onLaunch != nil,
            favorite: inTab ? favoriteIDs.contains(game.id) : nil,
            canCopyLink: LinkClipboard.isAvailable, hides: hidesFor?.displayName)
    }

    /// Runs a title act from its menu or its details sheet. A favorite joins or leaves the
    /// Favorites row animated.
    private func perform(_ act: LibraryShelf.Act, on game: GameEntry) {
        switch act {
        case .play, .resume, .desktop: launch(game.id)
        case .favorite, .unfavorite:
            withAnimation(shelfMotion) { favorites.toggle(game.id, host: host.id.uuidString) }
        case .hide: setHidden(game, true)
        case .details: detailGame = game
        case .copyLink: copyLink(game)
        case .files(.remove): removingGame = game
        case .files(let action): changeInstall(game, action)
        case .endGame: endingGame = game
        }
    }

    /// Ask the host to change `game`'s files. A refusal, or no way to ask, says why; a removal
    /// turns the tile to "not installed" here, and `/status` is read again either way.
    private func changeInstall(_ game: GameEntry, _ action: InstallAction) {
        guard let target = MgmtTarget.make(host: host).target(orSay: { endGameNotice = $0 })
        else { return }
        Task {
            let outcome = await LibraryClient.changeInstall(appID: game.id, action: action, on: target)
            if outcome == .done, action == .remove,
               let i = shelf.games.firstIndex(where: { $0.id == game.id }) {
                shelf.games[i].install?.state = "missing"
            }
            if outcome != .done { endGameNotice = outcome.notice(action, title: game.title) }
            await refreshStatus()
        }
    }

    /// Ask the host to hide (`hidden`) or show `game` for this shelf's profile. What it took
    /// moves at once, its line shows and Undo takes it back; a refusal, or no way to ask, says why.
    private func setHidden(_ game: GameEntry, _ hidden: Bool) {
        guard let profile = hidesFor,
              let target = MgmtTarget.make(host: host).target(orSay: { endGameNotice = $0 })
        else { return }
        Task {
            let outcome = await HideForMe.setHidden(
                game.id, hidden: hidden, profile: profile.id, on: target)
            let line = outcome.notice(hidden: hidden, title: game.title, name: profile.displayName)
            guard outcome == .done else {
                endGameNotice = line
                return
            }
            moved(game, hidden: hidden)
            doneLine = line
            undoManager?.registerUndo(withTarget: store) { _ in setHidden(game, !hidden) }
            undoManager?.setActionName(hidden
                ? L10n.libHideFor(name: profile.displayName) : L10n.libShowFor(name: profile.displayName))
        }
    }

    /// The host took `game` off this shelf (`hidden`) or gave it back. The shelf, animated, and
    /// the cached catalog follow with no new fetch; focus and the keyboard cursor take the tile
    /// in its place.
    private func moved(_ game: GameEntry, hidden: Bool) {
        withAnimation(shelfMotion) {
            if hidden {
                handOff(from: [game.id])
                shelf.games.removeAll { $0.id == game.id }
            } else if !shelf.games.contains(where: { $0.id == game.id }) {
                shelf.games.append(game)
            }
        }
        let (hostID, profile) = (host.id.uuidString, hidesFor?.id)
        Task {
            await LibraryCache.shared?.noteHidden(
                game.id, back: hidden ? nil : game, hostID: hostID, profile: profile)
        }
    }

    /// Focus and the keyboard cursor leave the titles in `gone`, which are still on the shelf, for
    /// the tile in their place.
    private func handOff(from gone: Set<String>) {
        guard !gone.isEmpty else { return }
        let lists = tileKeys()
        let leaving = Set(gone.flatMap { id in
            ([""] + Self.rowScopes).map { Self.tileKey(id, scope: $0) }
        })
        #if os(tvOS)
        if let key = focusedTile, leaving.contains(key) {
            focusedTile = LibraryShelf.neighbour(of: key, in: lists, leaving: leaving)
        }
        #else
        if let id = keyCursor, gone.contains(id) {
            keyCursor = LibraryShelf.neighbour(of: id, in: lists, leaving: leaving)
        }
        #endif
    }

    /// Replaces the titles in place as the host's library changes, from `watchCursor`, while the
    /// view's task runs: no spinner, no stale note, no error. Focus and the keyboard cursor keep
    /// their title, else take the tile in its place; an open details sheet follows its title
    /// and closes when it left. tvOS's full-screen details end the task, so there the shelf
    /// catches up once they close.
    private func watchLibrary() async {
        let current = store.hosts.first { $0.id == host.id } ?? host
        guard let since = watchCursor, case .success(let target) = MgmtTarget.make(host: current)
        else { return }
        let hostID = current.id.uuidString
        let changes = LibraryLoad.changes(
            target: target, hostID: hostID, profile: current.pickedProfile?.id, since: since)
        for await change in changes {
            watchCursor = change.cursor
            handOff(from: Set(shelf.games.map(\.id)).subtracting(change.games.map(\.id)))
            shelf = LibraryShelf.reduce(
                shelf, .fetched(change.games, seq: nil), autoWake: autoWake, canWake: false)
            if let open = detailGame { detailGame = change.games.first { $0.id == open.id } }
        }
    }

    /// Every tile key on screen, by row and section in order, as `tile` names them.
    private func tileKeys() -> [[String]] {
        let running = Set(shelf.running.keys)
        if isSearch {
            let found = searchFound
            return query.isEmpty
                ? [found.recent.map { Self.tileKey($0.id, scope: "recent") }]
                : [found.titles.map(\.id)]
        }
        guard inTab else {
            return LibraryShelf.grid(shelf.games, sort: sort, groupBy: groupBy, running: running)
                .map { $0.games.map(\.id) }
        }
        let rows = LibraryShelf.rows(
            shelf.games, sort: sort, groupBy: groupBy, running: running,
            favorites: Set(favoriteIDs), search: query)
        func keys(_ games: [GameEntry], _ scope: String) -> [[String]] {
            [games.map { Self.tileKey($0.id, scope: scope) }]
        }
        return sectionLayout.visible.flatMap { section -> [[String]] in
            switch section {
            case .desktops: []
            case .recent: keys(rows.recent, "recent")
            case .favorites: keys(rows.favorites, "favorites")
            case .launchers: keys(rows.launchers, "launchers")
            case .games: rows.games.map { $0.games.map(\.id) }
            }
        }
    }

    /// What the host runs and downloads, and what this device may do there. A read the host
    /// didn't answer changes nothing.
    private func refreshStatus() async {
        let current = host
        guard case .success(let target) = MgmtTarget.make(host: current) else { return }
        let answer = await LibraryClient.statusIfAnswered(target)
        shelf = shelf.applying(answer)
        // The host cards read what runs from the store: hand it this answer rather than let
        // their TTL ask again. It also carries what no badge can: an untracked launch has no id.
        if let answer { nowPlayingStore.adopt(answer.games, for: current) }
    }

    /// Ask the host to end `game`. Gone either way drops the badge; a refusal, or no way to ask,
    /// says why.
    private func endGame(_ game: GameEntry) {
        let current = host
        guard let target = MgmtTarget.make(host: current).target(orSay: { endGameNotice = $0 })
        else { return }
        Task {
            let outcome = await LibraryClient.endGame(appID: game.id, on: target)
            if outcome.gameGone {
                shelf.running[game.id] = nil
                nowPlayingStore.invalidate(current)
            } else {
                endGameNotice = outcome.notice(title: game.title)
            }
        }
    }

    /// The title menu's acts on the details sheet, less Details and the files act.
    private func detailSheet(_ game: GameEntry) -> some View {
        let acts = titleActs(game)
        let play = acts.first { [.play, .resume, .desktop].contains($0) }
        let heart = acts.first { $0 == .favorite || $0 == .unfavorite }
        func pressed(_ act: LibraryShelf.Act?) -> (() -> Void)? {
            guard let act, acts.contains(act) else { return nil }
            return { fromDetails(act, game) }
        }
        return TitleDetailSheet(
            game: game, artLoader: artLoader, playLabel: play?.label(nil) ?? "",
            isFavorite: heart.map { $0 == .unfavorite }, onToggleFavorite: pressed(heart) ?? {},
            onPlay: pressed(play), onCopyLink: pressed(.copyLink), onEndGame: pressed(.endGame),
            host: host)
            #if os(iOS) || os(visionOS)
            .presentationDetents([.medium, .large])
            #elseif os(macOS)
            .frame(minWidth: 440, minHeight: 360)
            #endif
    }

    /// An act pressed on the details sheet: one that waits for the sheet runs from its dismissal.
    private func fromDetails(_ act: LibraryShelf.Act, _ game: GameEntry) {
        guard act.waitsForDetailsToClose else { return perform(act, on: game) }
        afterDetails = (act, game)
        detailGame = nil
    }

    private func runAfterDetails() {
        guard let pending = afterDetails else { return }
        afterDetails = nil
        perform(pending.act, on: pending.game)
    }

    /// What ends a tile's second line for the active sort (design P6): when it was last played
    /// under Recent, how long under Most played, nothing otherwise.
    private func sortCaption(_ game: GameEntry) -> String? {
        switch sort {
        case .recent: return PlayStatsText.lastPlayed(game.stats)
        case .playTime: return PlayStatsText.playTime(game.stats)
        default: return nil
        }
    }

    /// Put this title's self-emitted `punktfunk://` link on the clipboard: the shelf's host,
    /// the pinned card's preset when a pin opened it, and the game's own `launch=` id — so
    /// the URL boots straight into the title, the way a host card's link opens the desktop
    /// (design/client-deep-links.md §5). The shelf's done line says so, unless the details sheet
    /// is up: the sheet says it there.
    ///
    /// Addressed to the STORE's current record rather than the one the shelf was opened with,
    /// so a host re-addressed while browsing hands out the address it actually has now.
    private func copyLink(_ game: GameEntry) {
        let current = store.hosts.first { $0.id == host.id } ?? host
        LinkClipboard.copy(
            DeepLink.forHost(current, launch: game.id, preset: target.pinnedPresetID).urlString)
        if detailGame == nil { doneLine = String(localized: L10n.hostcardLinkCopied) }
    }

    /// A title joining or leaving the shelf or a row: a short ease, none under Reduce Motion.
    private var shelfMotion: Animation? {
        reduceMotion ? nil : .smooth(duration: 0.25)
    }

    /// Whether the keyboard cursor is on the tile `key` names (`tileKey`); a row's copy of the
    /// title is another tile. Always false where no keyboard navigation moves it.
    private func isKeyCursor(_ key: String) -> Bool {
        #if os(iOS) || os(visionOS) || os(macOS)
        keyCursor == key
        #else
        false
        #endif
    }

    /// A shelf's heading: Desktops, Recently played, Favorites, Launchers, Games.
    private func shelfHeader(_ text: String) -> some View {
        #if os(tvOS)
        let size: CGFloat = 24
        #else
        let size: CGFloat = 17
        #endif
        return Text(text)
            .font(.geist(size, .semibold, relativeTo: .headline))
            .accessibilityAddTraits(.isHeader)
    }

    /// A group's heading inside a poster grid: a platform, a store, or the launchers.
    private func sectionHeader(_ text: String) -> some View {
        #if os(tvOS)
        let size: CGFloat = 24
        #else
        let size: CGFloat = 13
        #endif
        return Text(text)
            .font(.geist(size, .semibold, relativeTo: .subheadline))
            .foregroundStyle(.secondary)
            .accessibilityAddTraits(.isHeader)
    }

    private var columns: [GridItem] {
        // Top-aligned, like the shelves.
        [GridItem(.adaptive(minimum: gridMetrics.minimum), spacing: gridMetrics.spacing, alignment: .top)]
    }

    /// A load that failed with no titles to show: why, then Wake when it is offered, and Retry.
    /// `text` is a whole sentence of what went wrong, so it stands under the symbol with no
    /// headline over it.
    private func errorState(_ text: String) -> some View {
        ContentUnavailableView {
            Image(systemName: "exclamationmark.triangle")
        } description: {
            Text(text)
        } actions: {
            HStack(spacing: 12) {
                wakeButton
                Button(L10n.commonRetry) { reload() }
                    .glassProminentButtonStyle()
            }
        }
    }

    /// The wake offer: the explicit wake, then a reload once the host answers.
    @ViewBuilder private var wakeButton: some View {
        if shelf.wakeOffered, let wake {
            Button(L10n.hostcardWake) {
                wake(store.hosts.first { $0.id == host.id } ?? host) { reload() }
            }
            .buttonStyle(.bordered)
        }
    }

    /// The host answered with no titles: where titles come from.
    private var emptyState: some View {
        ContentUnavailableView {
            Label(L10n.libEmptyTitle, systemImage: "square.grid.2x2")
        } description: {
            Text(L10n.libEmptyBody)
        }
    }

    private var reloadButton: some View {
        Button { reload() } label: {
            Label(L10n.libReload, systemImage: "arrow.clockwise")
        }
        .disabled(shelf.loading)
    }

    /// Loads the shelf again, marked loading first: search loads only a shelf that is loading.
    private func reload() {
        markLoading()
        reloadToken += 1
    }

    /// Marks the shelf loading, noting whether its titles were already remembered.
    private func markLoading() {
        remembered = shelf.servedFromCacheAt != nil
        shelf.loading = true
    }

    #if os(iOS) || os(visionOS)
    /// Pull-to-refresh: the view's task reloads, and the pull's spinner lasts until the fetch
    /// lands, 3 s at most; a slower host hands over to the waking note, which explains the
    /// wait. A pull while a load runs adds nothing.
    private func pull() async {
        guard !shelf.loading else { return }
        pulling = true
        defer { pulling = false }
        reload()
        let deadline = ContinuousClock.now + .seconds(3)
        while shelf.loading, !Task.isCancelled, ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(50))
        }
    }
    #endif

    /// The loader this shelf's posters draw with: the canned one where there is one, else the
    /// paired host's. nil when the host has no identity or pin.
    private func makeArtLoader() -> (any LibraryArtSource)? {
        if let canned = cannedArt() { return canned }
        let current = store.hosts.first { $0.id == host.id } ?? host
        guard case .success(let target) = MgmtTarget.make(host: current) else { return nil }
        return LibraryArtLoader(target)
    }

    /// Art that needs no host: the screenshot shelf's and the demo host's, and for the fake
    /// library a source that fails every URL, so its posters settle on placeholders.
    private func cannedArt() -> (any LibraryArtSource)? {
        #if DEBUG
        if shotPhase != nil { return ShotPosterArt.source }
        #endif
        if DemoMode.isDemo(host) { return DemoMode.art }
        if let fake = ProcessInfo.processInfo.environment["PUNKTFUNK_FAKE_LIBRARY"], !fake.isEmpty {
            return ShotArtSource(fixtures: [:])
        }
        return nil
    }

    /// Fills the shelf: the cached catalog, then the host's, then what it runs, then the watch,
    /// which search leaves to the Library tab. Every path ends with `loading` false unless it is
    /// cancelled, which `pull()` waits for.
    private func load() async {
        // Rebuilt on every load, ahead of the first suspension: every poster on screen waits
        // for it, and a host that moved or re-paired is asked where it is now.
        if let canned = cannedArt() { artLoader = canned }
        #if DEBUG
        if let shotPhase {
            applyShot(shotPhase)
            return
        }
        #endif
        // The demo host serves no management API; its shelf is built in.
        if DemoMode.isDemo(host) {
            shelf.games = DemoMode.games
            shelf.running = [:]
            shelf.servedFromCacheAt = nil
            shelf.errorText = nil
            shelf.loading = false
            return
        }
        markLoading()
        shelf.errorText = nil
        shelf.wakeOffered = false
        // Dev hook, the twin of the desktop console's `PUNKTFUNK_FAKE_LIBRARY`: a file holding
        // the host's `/api/v1/library` JSON (or the shared collate vectors file, whose `library`
        // array is the same shape) stands in for the host, so the grid, the sort bar and the
        // collections can be exercised on a Mac with no host at all. No wake, no cache, no
        // `/status`, and no art — the posters are placeholders.
        if let fake = ProcessInfo.processInfo.environment["PUNKTFUNK_FAKE_LIBRARY"], !fake.isEmpty {
            loadFake(path: fake)
            return
        }
        let current = store.hosts.first { $0.id == host.id } ?? host
        guard let target = MgmtTarget.make(host: current).target(orSay: {
            shelf = LibraryShelf.State()
            shelf.errorText = $0
        })
        else {
            shelf.loading = false
            return
        }
        artLoader = LibraryArtLoader(target)

        // The last-known titles go up before the host is asked, marked as remembered, and the
        // box is woken while the player is still choosing: opening the library is the earliest
        // honest signal that someone intends to play. Auto-wake off asks once and offers a wake.
        let hostID = current.id.uuidString
        let events = LibraryLoad.run(
            target: target, hostID: hostID, wakeMacs: current.wakeMacs, autoWake: autoWake,
            profile: current.pickedProfile?.id)
        let canWake = WakePolicy.canWake(current.wakeMacs)
        watchCursor = nil
        for await event in events {
            let next = LibraryShelf.reduce(shelf, event, autoWake: autoWake, canWake: canWake)
            // The first titles on an empty shelf come in; every later change lands as it is.
            if shelf.games.isEmpty, !next.games.isEmpty {
                withAnimation(.smooth(duration: 0.3)) { shelf = next }
            } else {
                shelf = next
            }
            switch event {
            case .fetched(_, let seq): watchCursor = seq
            case .status(let answer?): nowPlayingStore.adopt(answer.games, for: current)
            case .cached, .waking, .failed, .status(nil): break
            }
        }
        // The profile's own enumerate row says whether this device may hide its titles; with no
        // saved pick nothing is asked.
        var listed: [ListedProfile]?
        let pick = current.pickedProfile?.id
        if pick != nil { listed = (try? await LibraryClient.profiles(target)) ?? nil }
        if Task.isCancelled { return }
        hidesFor = HideForMe.offer(listed: listed, pick: pick)
        if !isSearch { await watchLibrary() }
    }

    #if DEBUG
    /// The shot harness's phase in place of the fetch, over a fresh shelf: the prefill may have
    /// copied another shot's. Only the loading phases keep `loading`.
    private func applyShot(_ phase: ShotLibraryPhase) {
        hidesFor = shotHides.map { ListedProfile(id: "shot", displayName: $0, person: true) }
        shelf = LibraryShelf.State()
        switch phase {
        case .loading:
            shelf.loading = true
        case .error(let text):
            shelf.errorText = text
        case .empty:
            break
        case .catalog(let list, let staleness, let up):
            shelf.games = list.launchersFirst
            shelf.servedFromCacheAt = staleness == .none ? nil : Date()
            shelf.loading = staleness == .waking
            shelf.running = Dictionary(
                up.compactMap { id in ShotMock.running(id).map { (id, $0) } },
                uniquingKeysWith: { first, _ in first })
        }
    }
    #endif

    /// The `PUNKTFUNK_FAKE_LIBRARY` path: a plain `[GameEntry]` array, or a `{ "library": [...] }`
    /// wrapper (the shared vectors file). A bad file reads as an error state, not a crash.
    private func loadFake(path: String) {
        defer { shelf.loading = false }
        struct Wrapped: Decodable { let library: [GameEntry] }
        shelf = LibraryShelf.State()
        guard let data = FileManager.default.contents(atPath: path) else {
            shelf.games = []
            shelf.errorText = "PUNKTFUNK_FAKE_LIBRARY: can't read \(path)"
            return
        }
        let decoder = JSONDecoder()
        if let list = try? decoder.decode([GameEntry].self, from: data) {
            shelf.games = list.launchersFirst
        } else if let wrapped = try? decoder.decode(Wrapped.self, from: data) {
            shelf.games = wrapped.library.launchersFirst
        } else {
            shelf.games = []
            shelf.errorText = "PUNKTFUNK_FAKE_LIBRARY: \(path) is not a library JSON"
        }
    }

    /// Every launch from this shelf goes through here, so the player's position is recorded on
    /// exactly one path however they picked the title — a tap or the keyboard.
    /// `nil` in browse-only mode, which is what keeps the tiles untappable there.
    private var launchAndRemember: ((String) -> Void)? {
        guard onLaunch != nil else { return nil }
        return { launch($0) }
    }

    /// `frameID` names the pressed tile's rect when a title shows more than once; otherwise the
    /// entry's own id.
    private func launch(_ id: String, frameID: String? = nil) {
        guard let onLaunch else { return }
        // The desktop tile is the host, not one of its titles: it connects with no launch id, and
        // there is no position to remember for something that is not in the catalog.
        if id == LibraryCollation.desktopID {
            onConnect?()
            return
        }
        LibraryScrollMemory.remember(id, forHost: host.id.uuidString)
        LaunchedEntry.remember(shelf.games.first { $0.id == id }, from: TileFrames.rect(frameID ?? id))
        onLaunch(id)
    }

    /// `host`, or `host · preset` for a pinned card's shelf — the desktop's title shape.
    private var shelfTitle: String {
        target.title(in: presets)
    }
}

#if DEBUG
/// A shelf phase the shot harness shows without a host.
enum ShotLibraryPhase {
    case loading
    case error(String)
    case empty
    case catalog([GameEntry], staleness: LibraryStaleness = .none, running: [String] = [])
}
#endif

/// One poster tile: the cover with the title's state on it, the title, and a line for where it
/// is from. The art walks the candidate URLs (portrait → header → hero) and finally a text
/// placeholder.
struct GameCard: View {
    let game: GameEntry
    let artLoader: (any LibraryArtSource)?
    /// The hardware-keyboard cursor is on this tile — drawn as an accent ring, since the plain
    /// grid has no other way to say "Return launches THIS one".
    var selected = false
    /// This title is already up on the host, so picking it resumes rather than starts: the host
    /// adopts a running launch instead of starting a second copy. The tile says so, or choosing
    /// a game already being played would look identical to starting one.
    var isRunning = false
    /// The title's files when they aren't simply installed: downloading, paused, failed, missing.
    var badge: TileBadge? = nil
    /// What the current sort or row says about the title: its last play, its play time.
    var caption: String? = nil
    /// The shelf's host, named under its desktop tile: that tile is from no store.
    var hostName: String? = nil
    /// The key the poster publishes its rect under (`TileFrames`); the entry's id when nil.
    var frameID: String? = nil
    /// The shelf's art round (`PosterImage.round`).
    var artRound = 0
    /// The cover's opacity: a hidden title's is dimmed, its words are not.
    var posterOpacity = 1.0

    #if os(tvOS)
    @Environment(\.isFocused) private var focused
    private static let titleSize: CGFloat = 22
    private static let titleWeight = BrandFont.Weight.semibold
    private static let captionSize: CGFloat = 19
    private static let lineGap: CGFloat = 4
    /// The card's inset round the cover, and the cover's corners: the card's less that inset, so
    /// the two curves run parallel.
    private static let cardPadding: CGFloat = 12
    private static let cardRadius: CGFloat = 22
    private static let coverRadius: CGFloat = cardRadius - cardPadding
    #else
    private static let titleSize: CGFloat = 12
    private static let titleWeight = BrandFont.Weight.medium
    private static let captionSize: CGFloat = 11
    private static let lineGap: CGFloat = 2
    /// The poster's corners; the Vision Pro's hover highlight runs concentric with them.
    static let coverRadius: CGFloat = 10
    #endif

    /// One element to VoiceOver: the title, its line and its badges. The cover is not read; its
    /// placeholder would say the title twice.
    var body: some View {
        #if os(tvOS)
        // One card, the cover inset on it and the title under it. Focused, it turns white as a
        // system row does, and lifts (`TVCardButtonStyle`). The ink covers the poster too: a
        // launcher's placeholder mark would draw white on the white card.
        VStack(alignment: .leading, spacing: 12) {
            poster
            text
                .padding(.horizontal, 8)
                .padding(.bottom, 4)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .foregroundStyle(focused ? Color.black : Color.primary)
        .padding(Self.cardPadding)
        .background(
            focused ? Color.white : Color.primary.opacity(0.1),
            in: RoundedRectangle(cornerRadius: Self.cardRadius, style: .continuous))
        .contentShape(RoundedRectangle(cornerRadius: Self.cardRadius, style: .continuous))
        .accessibilityElement(children: .combine)
        #else
        VStack(alignment: .leading, spacing: 6) {
            poster
            text
        }
        .accessibilityElement(children: .combine)
        #endif
    }

    /// Two lines under every cover, both always filled, so every tile stands the same height
    /// under every sort. A cut title is whole in Details, and in its tooltip where there is one.
    private var text: some View {
        VStack(alignment: .leading, spacing: Self.lineGap) {
            Text(game.title)
                .font(.geist(Self.titleSize, Self.titleWeight, relativeTo: .caption))
                .lineLimit(1)
                #if !os(tvOS)
                .help(game.title)
                #endif
            Text(meta)
                .font(.geist(Self.captionSize, relativeTo: .caption2))
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
    }

    /// Where the title is from; the host's own desktop tile names the host.
    private var meta: String {
        if game.id == LibraryCollation.desktopID, let hostName { return hostName }
        return game.tileMeta(stat: caption)
    }

    /// The cover at `posterOpacity`, hidden from VoiceOver, with the cursor ring and the badges
    /// over it at full strength.
    private var poster: some View {
        PosterImage(
            candidates: game.art.posterCandidates, title: game.title, loader: artLoader,
            icon: game.iconToken, frameID: frameID ?? game.id, round: artRound)
            .aspectRatio(2.0 / 3.0, contentMode: .fit)
            .frame(maxWidth: .infinity)
            .clipShape(RoundedRectangle(cornerRadius: Self.coverRadius, style: .continuous))
            .opacity(posterOpacity)
            .accessibilityHidden(true)
            .overlay {
                if selected {
                    RoundedRectangle(cornerRadius: Self.coverRadius, style: .continuous)
                        .strokeBorder(.tint, lineWidth: 3)
                }
            }
            .overlay(alignment: .topTrailing) {
                if isRunning { RunningBadge() } else if let badge { FilesBadge(badge: badge) }
            }
            .overlay(alignment: .bottomLeading) {
                if let line = game.overrides?.hostLine { HostOverrideBadge(line: line) }
            }
    }
}

/// The navigation title, inline on a touch screen, or none.
private struct LibraryTitle: ViewModifier {
    let title: String?

    func body(content: Content) -> some View {
        if let title {
            content
                .navigationTitle(title)
                #if os(iOS) || os(visionOS)
                .navigationBarTitleDisplayMode(.inline)
                #endif
        } else {
            content
        }
    }
}

/// Sort and group for the shelf: the console's bar, as a menu. The sort is the shared key
/// (`LibrarySortKey`); the grouping is the touch and Mac grid's own (sections stand in for the
/// console's Collections place). Each list is a submenu row (`MenuChoices`).
struct LibrarySortMenu: View {
    @AppStorage(DefaultsKey.librarySort) private var sortRaw = SettingDefault.librarySort
    @AppStorage(DefaultsKey.libraryGroupBy) private var groupByRaw = ""

    var body: some View {
        Menu {
            MenuChoices(
                title: String(localized: L10n.libSort),
                symbol: "arrow.up.arrow.down",
                choices: LibrarySortKey.all.map { MenuChoice(label: $0.label, tag: $0.stored) },
                selection: $sortRaw)
            MenuChoices(
                title: String(localized: L10n.libGroup),
                symbol: "rectangle.3.group",
                choices: [
                    MenuChoice(label: String(localized: L10n.libGroupNone), tag: ""),
                    MenuChoice(label: String(localized: L10n.libGroupPlatform), tag: "platform"),
                    MenuChoice(label: String(localized: L10n.libGroupStore), tag: "store"),
                ],
                selection: $groupByRaw)
        } label: {
            Label(L10n.libSortGroup, systemImage: "line.3.horizontal.decrease")
        }
        .viewOptionsMenuStyle()
    }
}

/// The profile a shelf may hide titles for (`HideForMe.offer`), up to the tab that offers the
/// hidden titles in its Customize panel.
struct LibraryHidesFor: PreferenceKey {
    static let defaultValue: ListedProfile? = nil

    static func reduce(value: inout ListedProfile?, nextValue: () -> ListedProfile?) {
        value = value ?? nextValue()
    }
}

#if os(tvOS)
/// A TV cover card's button: the card lifts under focus, with no platter round it. The card
/// brightens its own fill (`GameCard`).
struct TVCardButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        Lift(label: configuration.label, pressed: configuration.isPressed)
    }

    private struct Lift: View {
        let label: ButtonStyleConfiguration.Label
        let pressed: Bool
        @Environment(\.isFocused) private var focused

        var body: some View {
            label
                .scaleEffect(focused ? 1.08 : 1)
                .shadow(color: .black.opacity(focused ? 0.45 : 0), radius: 14, y: 8)
                .opacity(pressed ? 0.85 : 1)
                .animation(.easeOut(duration: 0.18), value: focused)
        }
    }
}
#else
/// A poster tile's button: the tile settles to 0.96 under a press, with no haptic, since a grid
/// is pressed often. An iPad pointer lifts it and a Mac pointer brightens it; a Vision Pro's
/// gaze highlight is `cardHover` on the button.
private struct PosterButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        Press(label: configuration.label, pressed: configuration.isPressed)
    }

    private struct Press: View {
        let label: ButtonStyleConfiguration.Label
        let pressed: Bool
        #if os(macOS)
        @State private var hovered = false
        #endif

        var body: some View {
            label
                .scaleEffect(pressed ? 0.96 : 1)
                .animation(.spring(response: 0.3, dampingFraction: 0.65), value: pressed)
                #if os(iOS)
                .contentShape(
                    .hoverEffect,
                    RoundedRectangle(cornerRadius: GameCard.coverRadius, style: .continuous))
                .hoverEffect(.lift)
                #elseif os(macOS)
                .brightness(hovered ? 0.06 : 0)
                .onHover { hovered = $0 }
                .animation(.easeOut(duration: 0.12), value: hovered)
                #endif
        }
    }
}
#endif

