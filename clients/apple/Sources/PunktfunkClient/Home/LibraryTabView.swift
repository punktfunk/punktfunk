// The Library tab (design/apple-touch-ui-overhaul.md §2.5) on iPhone, iPad and Apple TV, and the
// Mac's Library row: one shelf, picked from the host filter over it and remembered. `LibraryView`
// owns the fetch, cache, wake and art; this view picks the shelf, holds the title, toolbar and
// search over it, and says what to do with no paired host. A written `libraryTarget` lands here
// through ContentView's `showShelfInTab` or `showShelfInSidebar`.

import PunktfunkKit
import SwiftUI

#if os(iOS) || os(visionOS) || os(tvOS)
/// The touch UI's destinations: the remote-desktop face, the gaming face and Settings. iOS 18+
/// and visionOS add the title search as its own tab.
enum TouchTab: Hashable {
    case hosts
    case library
    case settings
    #if os(iOS) || os(visionOS)
    case search
    #endif
}

#if os(tvOS)
extension TouchTab {
    /// The Hosts tab's label. Its symbol draws in one layer: in its preferred two, the focused
    /// tab's white pill leaves it white.
    static var hostsLabel: some View {
        Label {
            Text(L10n.hostsTab)
        } icon: {
            Image(systemName: "desktopcomputer").symbolRenderingMode(.monochrome)
        }
    }
}
#endif
#endif

struct LibraryTabView: View {
    @ObservedObject var store: HostStore
    let onLaunch: (LibraryTarget, String) -> Void
    let onConnectShelf: (LibraryTarget) -> Void
    /// Stream a saved host's desktop: the Desktops section.
    let onConnectHost: (StoredHost) -> Void
    let showHosts: () -> Void
    /// The shelf's wake offer (`LibraryView.wake`).
    var wake: ((StoredHost, @escaping () -> Void) -> Void)? = nil
    /// The search tab's query: this view is then the search tab over the remembered shelf, with
    /// no toolbar. nil for the Library tab.
    var search: Binding<String>?
    #if DEBUG
    /// Shot harness: a canned catalog in place of the fetch.
    var shotPhase: ShotLibraryPhase?
    /// Shot harness: a section layout, favorites and a hiding profile (by name) that never touch
    /// the device's own.
    var shotLayout: String?
    var shotFavorites: [String]?
    var shotHides: String?
    /// Shot harness: opens Customize once the shelf has reported who it hides for.
    var shotCustomize = false
    #endif
    @ObservedObject private var presets = PresetStore.shared
    @AppStorage(DefaultsKey.libraryShelf) private var shelfID = ""
    @AppStorage(DefaultsKey.defaultHost) private var defaultHostID = ""
    /// The shelf last picked from the host filter. Only that pick animates its shelf in and
    /// reopens the filter where it was; any other change of shelf clears it.
    @State private var pickedID: String?
    /// The filter row's leading chip, so the row rebuilt with each shelf opens where it was.
    @State private var chipAnchor: String?
    /// The Library tab's own title search (`InlineSearch`), kept across shelves.
    @State private var query = ""
    @State private var showCustomize = false
    /// Reload presses for the shelf (`LibraryView.reloadRequest`).
    @State private var reloadRequest = 0
    /// The shelf whose hidden titles are pushed; another shelf or profile closes them.
    @State private var hiddenShelf: String?
    /// Customize's hidden-titles row was picked: the push waits for the panel to close.
    @State private var hiddenAfterPanel = false
    /// The profile the shelf may hide titles for, reported by the shelf (`LibraryHidesFor`).
    @State private var hidesFor: ListedProfile?
    @Environment(\.horizontalSizeClass) private var sizeClass

    /// Every shelf there is: each paired host, then each preset pinned to it.
    private var shelves: [LibraryTarget] {
        LibraryTarget.shelves(of: store.hosts, presets: presets)
    }

    /// The remembered shelf, else the default host's, else the first one.
    private var shelf: LibraryTarget? {
        let all = shelves
        if let remembered = all.first(where: { $0.id == shelfID }) { return remembered }
        if let host = StartScreen.defaultHost(id: defaultHostID, hosts: store.hosts).host,
           let fallback = all.first(where: { $0.id == LibraryTarget(host: host).id }) {
            return fallback
        }
        return all.first
    }

    /// The title, toolbar and search sit outside the shelf's identity, so a new shelf redraws
    /// only its titles. With no shelf the Library tab keeps only its title.
    var body: some View {
        NavigationStack {
            if let search {
                if let shelf {
                    Group { library(shelf, query: search.wrappedValue).id(identity(shelf)) }
                        #if os(iOS) || os(visionOS)
                        .modifier(SearchScreen(text: search, host: shelf.title(in: presets)))
                        #endif
                } else {
                    LibraryNoHostView(showHosts: showHosts)
                }
            } else {
                Group {
                    if let shelf {
                        Group { library(shelf, query: query).id(identity(shelf)) }
                            #if !os(tvOS)
                            .toolbar { toolbar }
                            .modifier(InlineSearch(text: $query))
                            #endif
                            .onPreferenceChange(LibraryHidesFor.self) { hidesFor = $0 }
                    } else {
                        LibraryNoHostView(showHosts: showHosts)
                    }
                }
                #if !os(tvOS)
                .modifier(TabTitle(L10n.libTitle, compact: sizeClass == .compact))
                #endif
            }
        }
        .onChange(of: shelfID) { _, id in if id != pickedID { pickedID = nil } }
        .onChange(of: shelf.map(identity)) { hiddenShelf = nil }
        #if DEBUG && os(iOS)
        .task {
            guard shotCustomize else { return }
            try? await Task.sleep(for: .seconds(1))
            showCustomize = true
        }
        #endif
        #if os(macOS)
        // The host grid's floor, so the window can't squeeze the Library past it.
        .frame(minWidth: 480, minHeight: 360)
        #endif
    }

    /// A shelf's view identity: the shelf and the profile its host plays as, so a profile
    /// switch remounts it on that profile's own titles.
    private func identity(_ shelf: LibraryTarget) -> String {
        "\(shelf.id)|\(shelf.host.pickedProfile?.id ?? "")"
    }

    /// Whether `id`'s hidden titles are pushed.
    private func hiddenPushed(_ id: String) -> Binding<Bool> {
        Binding(get: { hiddenShelf == id }, set: { hiddenShelf = $0 ? id : nil })
    }

    /// The shelf's view, filtered by `query`. A shelf picked from the filter comes in animated,
    /// any other at once.
    private func library(_ shelf: LibraryTarget, query: String) -> LibraryView {
        let picked = pickedID == shelf.id
        var view = LibraryView(
            store: store, target: shelf, onLaunch: { onLaunch(shelf, $0) },
            onConnect: { onConnectShelf(shelf) }, inTab: true, query: query,
            isSearch: search != nil, showHidden: hiddenPushed(shelf.id), reloadRequest: reloadRequest,
            onConnectHost: onConnectHost, tabHeader: filter(current: shelf, picked: picked),
            animateIn: picked, wake: wake)
        #if DEBUG
        view.shotPhase = shotPhase
        view.shotLayout = shotLayout
        view.shotFavorites = shotFavorites
        view.shotHides = shotHides
        #endif
        return view
    }

    #if !os(tvOS)
    /// Sort/Group and Customize; a Mac adds Reload, where a touch screen pulls. A press while
    /// the shelf loads starts the load again.
    @ToolbarContentBuilder private var toolbar: some ToolbarContent {
        #if os(macOS)
        ToolbarItemGroup {
            LibrarySortMenu()
            customizeButton
            Button { reloadRequest += 1 } label: {
                Label(L10n.libReload, systemImage: "arrow.clockwise")
            }
        }
        #else
        ToolbarItem(placement: .primaryAction) { LibrarySortMenu() }
        ToolbarItem(placement: .primaryAction) { customizeButton }
        #endif
    }

    /// Customize as a popover: a sheet on a compact iPhone width, from half height. Its
    /// hidden-titles row closes the panel, then pushes the titles.
    private var customizeButton: some View {
        Button { showCustomize = true } label: {
            Label(L10n.libCustomize, systemImage: "slider.horizontal.3")
        }
        .popover(isPresented: $showCustomize) {
            let hidden = HideForMe.hiddenEntry(hidesFor)
            LibrarySectionsPanel(hidden: hidden) {
                hiddenAfterPanel = true
                showCustomize = false
            }
            .onDisappear {
                guard hiddenAfterPanel else { return }
                hiddenAfterPanel = false
                hiddenShelf = shelf?.id
            }
            #if os(iOS)
            .frame(
                minWidth: sizeClass == .compact ? nil : 320,
                minHeight: sizeClass == .compact ? nil : 440)
            .presentationDetents([.medium, .large])
            #elseif os(visionOS)
            // Larger type and insets than an iPad's rows.
            .frame(minWidth: 440, minHeight: 440)
            #else
            .frame(width: 320, height: hidden == nil ? 250 : 290)
            #endif
        }
    }
    #endif

    /// The host filter, when there is more than one shelf to pick. A pick opens the shelf at its
    /// top: its remembered title is for coming back from a stream, not for switching hosts.
    /// After a pick (`picked`) the row reopens where it was.
    private func filter(current: LibraryTarget, picked: Bool) -> AnyView? {
        let all = shelves
        guard all.count > 1 else { return nil }
        return AnyView(ShelfFilter(
            shelves: all, current: current.id, anchor: $chipAnchor, restores: picked
        ) { id in
            if let chosen = all.first(where: { $0.id == id }) {
                LibraryScrollMemory.forget(hostID: chosen.host.id.uuidString)
            }
            pickedID = id
            shelfID = id
        })
    }
}

/// The Library tab's own title search where there is no search tab: iOS 17 and the Mac. A TV's
/// `.searchable` is a keyboard band over the shelf, so a TV has none.
private struct InlineSearch: ViewModifier {
    @Binding var text: String

    func body(content: Content) -> some View {
        #if os(macOS)
        content.searchable(text: $text, prompt: String(localized: L10n.libSearchTitles))
        #elseif os(iOS)
        if #available(iOS 18, *) {
            content
        } else {
            content.searchable(text: $text, prompt: String(localized: L10n.libSearchTitles))
        }
        #else
        content
        #endif
    }
}

#if os(iOS) || os(visionOS)
/// On iOS 26, picking the search tab opens its field. Applied to the TabView; the field itself
/// belongs to the search tab's screen (`SearchScreen`), since a TabView's own `.searchable`
/// puts a field on every tab.
struct TabBarSearch: ViewModifier {
    func body(content: Content) -> some View {
        #if os(iOS)
        if #available(iOS 26, *) {
            content.tabViewSearchActivation(.searchTabSelection)
        } else {
            content
        }
        #else
        content
        #endif
    }
}

/// The search tab's field, on its own screen so no other tab gets one. iOS 26 draws it in the
/// tab bar and the screen has no title. Before iOS 26 and on visionOS the shelf's host names
/// what is searched, and an iPhone keeps the field open under the title.
private struct SearchScreen: ViewModifier {
    @Binding var text: String
    let host: String

    func body(content: Content) -> some View {
        let prompt = String(localized: L10n.libSearchTitles)
        #if os(iOS)
        if #available(iOS 26, *) {
            content.searchable(text: $text, prompt: prompt)
        } else {
            content
                .navigationTitle(L10n.libSearchHost(host: host))
                .searchable(
                    text: $text, placement: .navigationBarDrawer(displayMode: .always),
                    prompt: prompt)
        }
        #else
        content
            .navigationTitle(L10n.libSearchHost(host: host))
            .searchable(text: $text, prompt: prompt)
        #endif
    }
}
#endif

/// The Library's host filter: one chip per shelf, the current one filled.
private struct ShelfFilter: View {
    let shelves: [LibraryTarget]
    let current: String
    /// The row's leading chip, kept across the rebuild each shelf brings.
    @Binding var anchor: String?
    /// The row opens at `anchor`; otherwise, or with no anchor yet, on the current chip.
    let restores: Bool
    let pick: (String) -> Void
    @ObservedObject private var presets = PresetStore.shared

    /// The row draws no scroll bar, on a Mac either: it would outweigh one line of chips.
    var body: some View {
        ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: chipSpacing) {
                    ForEach(shelves) { shelf in
                        chip(shelf).id(shelf.id)
                    }
                }
                .scrollTargetLayout()
                .padding(.horizontal)
                .padding(.vertical, chipLift)
            }
            .scrollPosition(id: $anchor)
            // A shelf opened anywhere but this row brings its chip into view. The anchor is
            // dropped first, so its restore cannot win over the scroll.
            .onAppear {
                guard anchor == nil || !restores else { return }
                anchor = nil
                proxy.scrollTo(current)
            }
        }
        #if os(tvOS)
        // A full-width target, so a move down from the tab bar's row lands on a chip.
        .focusSection()
        #endif
    }

    #if os(tvOS)
    /// The system's capsule buttons, which draw the focus a remote needs: the pick is the
    /// prominent one, since a tinted bordered button paints its label in the tint.
    @ViewBuilder private func chip(_ shelf: LibraryTarget) -> some View {
        let button = Button { pick(shelf.id) } label: {
            HStack(spacing: 10) {
                if let mark = osIconImage(for: shelf.host.osChain) {
                    mark.resizable().scaledToFit().frame(width: 28, height: 28)
                }
                Text(shelf.title(in: presets))
                    .lineLimit(1)
            }
        }
        .buttonBorderShape(.capsule)
        if shelf.id == current {
            button.buttonStyle(.borderedProminent).tint(Color.brand)
                .accessibilityAddTraits(.isSelected)
        } else {
            button.buttonStyle(.bordered)
        }
    }

    private let chipSpacing: CGFloat = 24
    /// Room for the focused chip to grow without the scroll view clipping it.
    private let chipLift: CGFloat = 16
    #else
    /// A capsule chip, the current shelf's filled. On a touch screen its tap target stands
    /// 44 pt tall round the smaller capsule.
    private func chip(_ shelf: LibraryTarget) -> some View {
        let on = shelf.id == current
        return Button { pick(shelf.id) } label: {
            HStack(spacing: 6) {
                if let mark = osIconImage(for: shelf.host.osChain) {
                    mark.resizable().scaledToFit().frame(width: 14, height: 14)
                }
                Text(shelf.title(in: presets))
                    .lineLimit(1)
            }
            .font(.geist(13, .semibold, relativeTo: .subheadline))
            .foregroundStyle(on ? Color.white : Color.primary)
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
            .background(Capsule().fill(on ? AnyShapeStyle(Color.brand) : AnyShapeStyle(.regularMaterial)))
            .overlay { if !on { Capsule().strokeBorder(.quaternary, lineWidth: 1) } }
            #if os(iOS)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
            .contentShape(.hoverEffect, Capsule())
            #endif
        }
        .buttonStyle(.plain)
        #if os(visionOS)
        // Inside the chip: the system's larger platter is cut by the row's scroll view.
        .cardHover(Capsule())
        #endif
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    private let chipSpacing: CGFloat = 8
    private let chipLift: CGFloat = 2
    #endif
}
