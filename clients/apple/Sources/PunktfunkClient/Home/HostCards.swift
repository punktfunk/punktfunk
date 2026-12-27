// The host grid's cards: a saved host (tap to connect, ⓘ for its page, a short context menu) and
// an mDNS-discovered host (tap to save + connect). Both share one look: a squared tile beside a
// bold Geist name and one line under it, in a hairline panel. The tile says whether the host
// answers. A saved card's line is its status and preset; a found card's is its address.

import PunktfunkKit
import SwiftUI

/// Shared host-card sizing — touch-first on iOS, compact on macOS, roomy on tvOS.
struct CardMetrics {
    let tile: CGFloat       // monogram tile side
    let monogram: CGFloat   // monogram letter point size
    let name: CGFloat       // host-name point size
    let meta: CGFloat       // second line: a saved card's status, a found card's address
    let chip: CGFloat       // preset-chip point size
    let padding: CGFloat
    let spacing: CGFloat    // tile ↔ text gap
    let tileRadius: CGFloat

    /// The card's corners: the tile's plus the padding between the two, so the curves run
    /// parallel.
    var radius: CGFloat { tileRadius + padding }

    static var current: CardMetrics {
        #if os(iOS) || os(visionOS)
        CardMetrics(tile: 54, monogram: 26, name: 19, meta: 13, chip: 11,
                    padding: 16, spacing: 14, tileRadius: 9)
        #elseif os(tvOS)
        // 10-foot sizes: the name is larger than a phone card's, to read from the couch.
        CardMetrics(tile: 84, monogram: 42, name: 30, meta: 20, chip: 17,
                    padding: 24, spacing: 22, tileRadius: 15)
        #else
        CardMetrics(tile: 44, monogram: 21, name: 15, meta: 12, chip: 10.5,
                    padding: 13, spacing: 12, tileRadius: 7)
        #endif
    }
}

/// What a host's tile says about it.
enum HostTileState {
    /// The host answers and is paired: the brand fill.
    case lit
    /// The host doesn't answer: grey.
    case asleep
    /// Found on the network, or not paired yet: a tinted outline.
    case outline

    /// A saved host's tile for its `status`.
    init(_ status: HostStatus, paired: Bool) {
        switch status {
        case .offline, .offlineWakes: self = .asleep
        case .notPaired: self = .outline
        case .connecting, .playing, .online: self = paired ? .lit : .outline
        // Whether the host answers is known only once this device joins it.
        case .invited(let mark): self = mark == .active ? .outline : .asleep
        }
    }
}

/// First letter of a host name, uppercased — the monogram glyph. Falls back to a bullet.
func monogram(_ name: String) -> String {
    guard let first = name.trimmingCharacters(in: .whitespacesAndNewlines).first else { return "•" }
    return String(first).uppercased()
}

/// The squared host tile in its `state`'s fill. Shows a spinner in place of the glyph while
/// connecting.
///
/// `mark` is the host's OS mark, and it REPLACES the monogram when we have one: it identifies the
/// machine better than its initial ever did, and on a row of similarly-named boxes the initial says
/// nothing the name beneath it doesn't already say. A host that advertises no OS chain — or one we
/// ship no art for — keeps its letter, so a mixed row still reads as one set.
func monogramTile(
    _ letter: String, osChain: String?, m: CardMetrics, connecting: Bool, state: HostTileState
) -> some View {
    let shape = RoundedRectangle(cornerRadius: m.tileRadius, style: .continuous)
    let fill: AnyShapeStyle = switch state {
    case .lit: AnyShapeStyle(LinearGradient(
        colors: [Color.brand, Color.brand.opacity(0.72)], startPoint: .top, endPoint: .bottom))
    case .asleep: AnyShapeStyle(Color.primary.opacity(0.1))
    case .outline: AnyShapeStyle(Color.brand.opacity(0.14))
    }
    let ink: Color = switch state {
    case .lit: .white
    case .asleep: .secondary
    case .outline: .brand
    }
    return ZStack {
        shape.fill(fill)
        if connecting {
            ProgressView().tint(ink)
        } else if let mark = osIconImage(for: osChain) {
            // Template asset — tints from foregroundStyle exactly like the letter it stands in for.
            // Labelled, because this is where the card announces the OS: the status row does not.
            mark
                .resizable()
                .scaledToFit()
                .frame(width: m.monogram, height: m.monogram)
                .foregroundStyle(ink)
                .accessibilityLabel(osIconName(for: osChain) ?? "")
        } else {
            // Fixed size (not Dynamic Type): the glyph is pinned inside a fixed tile, so it must
            // not scale up and spill out at large accessibility text sizes. minimumScaleFactor +
            // the clip below are belt-and-suspenders for an unusually wide glyph.
            Text(letter)
                .font(.geistFixed(m.monogram, .bold))
                .minimumScaleFactor(0.5)
                .lineLimit(1)
                .foregroundStyle(ink)
                .accessibilityHidden(true) // the name beside it says it
        }
    }
    .frame(width: m.tile, height: m.tile)
    .clipShape(shape)
    .overlay {
        if state == .outline {
            shape.strokeBorder(Color.brand.opacity(0.45), lineWidth: 1)
        }
    }
}

/// The default host's mark: a star after its name.
private struct DefaultHostStar: View {
    let size: CGFloat

    var body: some View {
        Image(systemName: "star.fill")
            .font(.system(size: size))
            .foregroundStyle(Color.brand)
            .accessibilityLabel(L10n.hostcardDefaultHost)
            #if os(macOS)
            .help(L10n.appleHostcardDefaultHostHint)
            #endif
    }
}

/// Everything a card's preset affordances need: the catalog to offer, what this host is bound
/// and pinned to, and the acts a menu can perform (design/client-settings-profiles.md §5.2/§5.2a).
///
/// Passed as one value rather than loose closures because every surface that renders a host card
/// has to offer the SAME set — a menu that quietly lacks "Pin as card" on one screen is how a
/// feature becomes folklore.
struct HostPresetMenu {
    var presets: [StreamPreset]
    /// The host's default preset — the chip, and the checkmark in "Connect with ▸".
    var boundID: String?
    var pinnedIDs: [String]
    /// A ONE-OFF connect. Never rebinds: rebinding is `setDefault`, an explicit act (§5.2).
    var connectWith: (PresetSelection) -> Void
    var setDefault: (String?) -> Void
    var togglePin: (String) -> Void
}

/// Everything a saved host's card and its page can do. The grid builds one per card and the
/// host page asks the same builder, so the menu and the page never offer different sets. An
/// optional act is nil where the host can't take it yet: the library, the speed test and the
/// logs need a pairing, a wake needs an offline host with a known MAC.
struct HostActions {
    var connect: () -> Void
    /// Back into the game this device left running there, and its title; nil while there is none.
    var resume: (title: String, run: () -> Void)?
    var pair: () -> Void
    var forget: () -> Void
    var remove: () -> Void
    var browseLibrary: (() -> Void)?
    var speedTest: (() -> Void)?
    var sendLogs: (() -> Void)?
    var wake: (() -> Void)?
    /// Opens the profile picker to change who plays. nil until the host remembers a pick or
    /// lists two profiles.
    var switchProfile: (() -> Void)?
    var copyLink: (() -> Void)?
    /// Opens the host page. nil on a pinned card, which is a shortcut rather than a host.
    var showDetails: (() -> Void)?
    /// What the host says this device may do to it (`design/host-actions.md` §7).
    var power: [HostAction] = []
    var runPower: (HostAction) -> Void = { _ in }
    var presets: HostPresetMenu?
    /// What this device streams from the host (`GET /display/targets`); nil: no Screen section.
    var screens: DisplayTargets?
    /// The preset this card connects with, when it pins the host screen: where it decides, the
    /// Screen section shows its row alone (`DisplayTargets.rows(under:)`).
    var screenPreset: BoundPreset?
    /// Writes the row's pick on the host; a row without one does nothing.
    var pickScreen: (ScreenRow) -> Void = { _ in }
    /// Starts the host in VR; nil unless the host offers VR and this Mac has seen a headset, or this device
    /// is a Vision Pro with `DefaultsKey.visionVr` on.
    var startVr: (() -> Void)?
    /// Makes this device a controller for the host; nil unless a paired host answers.
    var useAsController: (() -> Void)?
}

/// Where one surface runs the acts that need more than the store: a sheet, a dial, a window.
struct HostActionSurface {
    var connect: (PresetSelection) -> Void
    /// Launches a title by its library id. Only the grid's card menus offer Resume.
    var launch: ((String, PresetSelection) -> Void)?
    var pair: () -> Void
    var browse: (PresetSelection) -> Void
    var speedTest: () -> Void
    var sendLogs: () -> Void
    var wake: () -> Void
    var showDetails: () -> Void
    var runPower: (HostAction) -> Void
    /// Only the grid opens the profile picker; a surface that can't leaves this empty.
    var switchProfile: () -> Void = {}
    /// The host refused a screen pick: the sentence to show.
    var screenRefused: (String) -> Void = { _ in }
    /// The link is on the clipboard: the surface says so, where it has a place to.
    var linkCopied: () -> Void = {}
    /// Starts the host in VR (`VrLauncher`, `VisionVrLauncher`); surfaces that can't leave it empty.
    var startVr: (PresetSelection) -> Void = { _ in }
    /// Starts a pad session with the host.
    var useAsController: () -> Void
}

extension HostActionSurface {
    /// This surface with Start in VR on the Mac and a Vision Pro, and as it is elsewhere. `asking` is shown
    /// by the surface's `VrGazeQuestion`, on the Mac alone: visionOS tells no app where the wearer looks.
    @MainActor func startingVr(_ host: StoredHost, asking: Binding<VrGazeAsk?>) -> HostActionSurface {
        #if os(macOS)
        var surface = self
        surface.startVr = { VrLauncher.start(host, preset: $0, asking: asking) }
        return surface
        #elseif os(visionOS)
        var surface = self
        surface.startVr = { VisionVrLauncher.shared.start(host, preset: $0) }
        return surface
        #else
        self
        #endif
    }
}

extension HostActions {
    /// What `host` offers (`HostOffers.resolve`), run on `surface`. A pinned card connects,
    /// browses and starts VR with ITS preset. `screens` is the host's answer for this device, the
    /// pick it streams; the pinned or bound preset's `host_screen` may decide it. `profiles` is how
    /// many profiles the host listed (`HostProfileStore`). Copy Link tells `surface` once it copied.
    /// Start in VR needs a Mac that has seen a headset (`VrStreamDriver.canStart`) and a host no
    /// window dials or streams, and waits while this Mac is a controller for one. On a Vision Pro
    /// `VisionVrLauncher.canStart` decides.
    @MainActor init(
        host: StoredHost, pinned: StreamPreset?, online: Bool, store: HostStore,
        presets: [StreamPreset], power: [HostAction], screens: DisplayTargets?,
        profiles: Int = 0, surface: HostActionSurface
    ) {
        let selection: PresetSelection = pinned.map { .preset($0.id) } ?? .inherit
        let preset = pinned ?? host.presetID.flatMap { id in presets.first { $0.id == id } }
        #if os(macOS)
        let vrReady = VrStreamDriver.shared.canStart && !SessionModel.isStreaming(host.id)
            && SessionModel.controllerHost == nil
        #elseif os(visionOS)
        let vrReady = VisionVrLauncher.shared.canStart
        #else
        let vrReady = false
        #endif
        let offers = HostOffers.resolve(
            host: host, pinned: pinned != nil, online: online, isDemo: DemoMode.isDemo(host),
            canWake: WakePolicy.canWake(host.wakeMacs), profiles: profiles, vrReady: vrReady)
        var resume: (title: String, run: () -> Void)?
        if online, let launch = surface.launch, let game = NowPlayingStore.shared.resume(on: host),
           let id = game.appID {
            resume = (game.title, { launch(id, selection) })
        }
        self.init(
            connect: { surface.connect(selection) },
            resume: resume,
            pair: surface.pair,
            forget: { store.forgetIdentity(host) },
            remove: { store.remove(host) },
            browseLibrary: offers.contains(.browse) ? { surface.browse(selection) } : nil,
            speedTest: offers.contains(.speedTest) ? surface.speedTest : nil,
            sendLogs: offers.contains(.sendLogs) ? surface.sendLogs : nil,
            wake: offers.contains(.wake) ? surface.wake : nil,
            switchProfile: offers.contains(.switchProfile) ? surface.switchProfile : nil,
            copyLink: LinkClipboard.isAvailable && host.invite == nil
                ? {
                    LinkClipboard.copy(DeepLink.forHost(host, preset: pinned?.id).urlString)
                    surface.linkCopied()
                }
                : nil,
            showDetails: offers.contains(.details) ? surface.showDetails : nil,
            power: offers.contains(.power) ? power : [],
            runPower: surface.runPower,
            presets: HostPresetMenu(
                presets: presets,
                boundID: host.presetID,
                pinnedIDs: host.pinnedPresetIDs ?? [],
                connectWith: surface.connect,
                setDefault: { store.setPreset(host.id, presetID: $0) },
                togglePin: { id in
                    let pinned = (host.pinnedPresetIDs ?? []).contains(id)
                    store.setPinned(host.id, presetID: id, pinned: !pinned)
                }),
            screens: host.invite == nil ? screens : nil,
            screenPreset: preset.flatMap { p in
                p.overrides.hostScreen.map { BoundPreset(name: p.name, hostScreen: $0) }
            },
            pickScreen: { row in
                guard let pick = row.pick else { return }
                Task {
                    let said = await HostScreenStore.shared.pick(pick, label: row.label, on: host)
                    if let said { surface.screenRefused(said) }
                }
            },
            startVr: offers.contains(.vr) ? { surface.startVr(selection) } : nil,
            useAsController: offers.contains(.controller) ? surface.useAsController : nil)
    }
}

/// A host's state as one plain sentence: a saved card's second line and the host page's subtitle.
enum HostStatus: Equatable {
    case connecting
    case playing(String)
    case online
    case notPaired
    /// Offline, and a tap sends a Wake-on-LAN packet before it dials.
    case offlineWakes
    case offline
    /// Joined through an invite, which has ended or not.
    case invited(InviteMark)

    init(
        host: StoredHost, isOnline: Bool, isConnecting: Bool, nowPlaying: String?, autoWake: Bool
    ) {
        if isConnecting {
            self = .connecting
        } else if let invite = host.invite {
            self = .invited(invite)
        } else if isOnline {
            if host.pinnedSHA256 == nil {
                self = .notPaired
            } else if let nowPlaying {
                self = .playing(nowPlaying)
            } else {
                self = .online
            }
        } else if WakePolicy.autoWakes(host.wakeMacs, autoWake: autoWake) {
            self = .offlineWakes
        } else {
            self = .offline
        }
    }

    var text: String {
        switch self {
        case .connecting: return String(localized: L10n.hostcardStatusConnecting)
        case .playing(let title): return L10n.hostcardStatusPlaying(game: title)
        case .online: return String(localized: L10n.hostcardStatusOnline)
        case .notPaired: return String(localized: L10n.hostcardStatusNotPaired)
        case .offlineWakes: return String(localized: L10n.hostcardStatusOfflineWakes)
        case .offline: return String(localized: L10n.hostcardStatusOffline)
        case .invited(let mark): return mark.cardLine
        }
    }

    var isPlaying: Bool {
        if case .playing = self { return true }
        return false
    }
}

/// The status sentence, with `detail` after a dot. A game up reads in green; the tile beside
/// the sentence says whether the host answers.
struct HostStatusLine: View {
    let status: HostStatus
    let size: CGFloat
    /// What a connect streams when it is not the only screen: "Streams LG TV".
    var detail: String? = nil

    var body: some View {
        Text(detail.map { "\(status.text) \u{b7} \($0)" } ?? status.text)
            .font(.geist(size, .medium, relativeTo: .footnote))
            .foregroundStyle(status.isPlaying ? AnyShapeStyle(Color.green) : AnyShapeStyle(.secondary))
            // An ended invite says what to do next: a second line, rather than half a sentence.
            .lineLimit(status == .invited(.ended) ? 2 : 1)
    }
}

/// A saved host in two lines: the name, then its status with the preset chip at the line's
/// end. The text never stands taller than the tile, so the tile's inset is the same on three
/// sides. A tap connects; ⓘ and the menu's Host Details… open the host page; a star after the
/// name marks the default host. The same view renders a pinned host+preset card, a shortcut
/// whose menu carries only its own acts (§5.2a).
struct HostCardView: View {
    let host: StoredHost
    /// Answered the last reachability probe.
    let isOnline: Bool
    let isConnecting: Bool
    /// The host Start in opens on, explicit or derived. Its name carries a star.
    let isDefaultHost: Bool
    let isBusy: Bool
    let actions: HostActions
    /// Set on a pinned card: the preset it connects with. nil = the host's own card.
    var pinnedPreset: StreamPreset? = nil
    /// What the host has up right now (`NowPlayingStore`), if anything.
    var nowPlaying: String? = nil
    @AutoWake private var autoWake

    /// The preset this card announces: a pinned card's own, else the host's binding.
    private var shownPreset: StreamPreset? {
        pinnedPreset ?? actions.presets.flatMap { menu in
            menu.boundID.flatMap { id in menu.presets.first { $0.id == id } }
        }
    }

    var body: some View {
        let m = CardMetrics.current
        let status = HostStatus(
            host: host, isOnline: isOnline, isConnecting: isConnecting, nowPlaying: nowPlaying,
            autoWake: autoWake)
        let tile = HostTileState(status, paired: host.pinnedSHA256 != nil)
        return ZStack(alignment: .trailing) {
            Button(action: actions.connect) {
                HStack(spacing: m.spacing) {
                    monogramTile(monogram(host.displayName), osChain: host.osChain,
                                 m: m, connecting: isConnecting, state: tile)
                        .overlay(alignment: .topTrailing) {
                            // Who plays here; the pick stores no colour.
                            if let pick = host.pickedProfile {
                                ProfileAvatar(
                                    name: pick.displayName, size: m.tile * 0.38,
                                    picture: pick.avatar, host: host)
                                    .overlay(Circle().strokeBorder(.background, lineWidth: 2))
                                    .offset(x: m.tile * 0.06, y: -m.tile * 0.06)
                                    .accessibilityLabel(L10n.hostcardPlayingAs(profile: pick.displayName))
                            }
                        }
                    VStack(alignment: .leading, spacing: 4) {
                        HStack(spacing: 6) {
                            // A host that doesn't answer steps back with its tile.
                            Text(host.displayName)
                                .font(.geist(m.name, .bold, relativeTo: .title3))
                                .foregroundStyle(tile == .asleep ? .secondary : .primary)
                                .lineLimit(1)
                            if isDefaultHost { DefaultHostStar(size: m.name * 0.7) }
                        }
                        HStack(spacing: 8) {
                            // "Streams LG TV", "Second screen" after the status; the only screen
                            // says nothing.
                            HostStatusLine(
                                status: status, size: m.meta,
                                detail: actions.screens?.cardLine(under: actions.screenPreset))
                            if let preset = shownPreset {
                                Spacer(minLength: 0)
                                // Whole even when the status has to shorten: the preset says what a
                                // tap does, and the host page has the full status.
                                PresetChip(
                                    preset: preset, size: m.chip,
                                    prominent: pinnedPreset != nil)
                                    .fixedSize()
                            }
                        }
                        // One height with or without a chip, so preset cards line up with the rest;
                        // a larger text size grows it.
                        .frame(minHeight: m.meta * 1.4, alignment: .leading)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(m.padding)
                .padding(.trailing, infoInset(m))
                .frame(maxWidth: .infinity, alignment: .leading)
                .modifier(HostCardPanel(radius: m.radius))
            }
            #if os(tvOS)
            .buttonStyle(.card)
            #elseif os(iOS) || os(visionOS)
            .buttonStyle(HostCardButtonStyle(cornerRadius: m.radius))
            #if os(visionOS)
            .cardHover(RoundedRectangle(cornerRadius: m.radius, style: .continuous))
            #endif
            #else
            .buttonStyle(.plain)
            #endif
            .disabled(isBusy || !host.canConnect)
            #if !os(macOS)
            // The lifted preview is the card's rounded rect, not its square bounds.
            .contentShape(
                .contextMenuPreview,
                RoundedRectangle(cornerRadius: m.radius, style: .continuous))
            #endif
            .contextMenu { menuItems }
            #if os(tvOS)
            // A TV card has no ⓘ: Play/Pause opens the page, as the menu's Host Details… does.
            .onPlayPauseCommand { actions.showDetails?() }
            #endif
            #if !os(tvOS)
            // A sibling of the card, not part of its label: a button inside a button never
            // receives the tap. tvOS reaches the page from the context menu instead.
            if let showDetails = actions.showDetails {
                Button(action: showDetails) {
                    Image(systemName: "info.circle")
                        .font(.system(size: m.name * 0.95))
                        .frame(width: Self.info.width, height: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .foregroundStyle(.secondary)
                #if os(iOS) || os(visionOS)
                .hoverEffect(.highlight)
                #endif
                .padding(.trailing, 4)
                .accessibilityLabel(L10n.hostcardDetailsA11y(host: host.displayName))
                #if os(macOS)
                .help(L10n.hostcardDetailsHint)
                #endif
            }
            #endif
        }
        #if os(macOS)
        .help(host.invite == nil ? "\(host.address):\(String(host.port))" : status.text)
        #endif
    }

    #if os(macOS)
    /// The ⓘ's target and the room kept clear for it at the card's trailing edge: a pointer's.
    private static let info = (width: CGFloat(24), clear: CGFloat(32))
    #else
    /// The ⓘ's target and the room kept clear for it at the card's trailing edge: a finger's.
    private static let info = (width: CGFloat(44), clear: CGFloat(48))
    #endif

    /// Room kept at the trailing edge for ⓘ, so the preset chip never slides under it.
    private func infoInset(_ m: CardMetrics) -> CGFloat {
        #if os(tvOS)
        0
        #else
        actions.showDetails == nil ? 0 : max(0, Self.info.clear - m.padding)
        #endif
    }

    /// The daily acts (design/apple-touch-ui-overhaul.md §2.3). Setup, diagnostics, power and
    /// removal live on the host page. A pinned card offers only its shortcut's acts.
    @ViewBuilder private var menuItems: some View {
        if let resume = actions.resume {
            Button(
                L10n.libResumeTitle(title: resume.title), systemImage: "play.fill",
                action: resume.run)
        }
        if let startVr = actions.startVr {
            Button(L10n.appleVrStart, systemImage: "view.3d", action: startVr)
        }
        if let pinned = pinnedPreset {
            if let browse = actions.browseLibrary {
                Button(L10n.hostcardBrowseLibrary, systemImage: "square.grid.2x2", action: browse)
            }
            if let copyLink = actions.copyLink {
                Button(L10n.hostcardCopyLink, systemImage: "link", action: copyLink)
            }
            if let presets = actions.presets {
                Button(L10n.hostcardUnpinCard, systemImage: "pin.slash", role: .destructive) {
                    presets.togglePin(pinned.id)
                }
            }
        } else {
            if let presets = actions.presets, host.canConnect {
                connectWithMenu(presets)
            }
            if let screens = actions.screens {
                screenMenu(screens)
            }
            if let browse = actions.browseLibrary {
                Button(L10n.hostcardBrowseLibrary, systemImage: "square.grid.2x2", action: browse)
            }
            if let wake = actions.wake {
                Button(L10n.hostcardWake, systemImage: "power", action: wake)
            }
            if let useAsController = actions.useAsController {
                Button(
                    L10n.hostcardUseAsController, systemImage: "gamecontroller",
                    action: useAsController)
            }
            if let switchProfile = actions.switchProfile {
                Button(
                    L10n.hostcardSwitchProfile, systemImage: "person.crop.circle",
                    action: switchProfile)
            }
            if let copyLink = actions.copyLink {
                Button(L10n.hostcardCopyLink, systemImage: "link", action: copyLink)
            }
            if let showDetails = actions.showDetails {
                Button(L10n.hostcardDetails, systemImage: "info.circle", action: showDetails)
            }
        }
    }

    /// "Connect with ▸": a one-off pick that never rebinds the host, with a checkmark on what a
    /// plain tap uses. Rebinding lives on the host page.
    @ViewBuilder private func connectWithMenu(_ menu: HostPresetMenu) -> some View {
        if !menu.presets.isEmpty {
            Menu {
                Button {
                    menu.connectWith(.defaults)
                } label: {
                    checkable(String(localized: L10n.hostcardDefaultSettings), on: menu.boundID == nil)
                }
                ForEach(menu.presets) { preset in
                    Button {
                        menu.connectWith(.preset(preset.id))
                    } label: {
                        checkable(preset.name, on: menu.boundID == preset.id)
                    }
                }
            } label: {
                Label(L10n.hostcardConnectWith, systemImage: "slider.horizontal.3")
            }
        }
    }

    /// "Screen ▸": the roles, then the host's monitors under their header, the pick checked. A
    /// greyed row says why under it; when the host or the card's preset decides, its pick greyed
    /// and the note.
    @ViewBuilder private func screenMenu(_ screens: DisplayTargets) -> some View {
        let rows = screens.rows(under: actions.screenPreset)
        let split = rows.firstIndex { $0.header != nil } ?? rows.endIndex
        if screens.hasSection {
            Menu {
                Section {
                    ForEach(rows[..<split]) { screenItem($0) }
                }
                if split < rows.endIndex {
                    Section(rows[split].header ?? "") {
                        ForEach(rows[split...]) { screenItem($0) }
                    }
                }
                if let note = screens.note(under: actions.screenPreset) {
                    Text(note)
                }
            } label: {
                Label(L10n.hostcardSectionScreen, systemImage: "display")
            }
        }
    }

    /// One Screen row as a menu item: the checked one does nothing, a greyed one can't be picked.
    private func screenItem(_ row: ScreenRow) -> some View {
        Button {
            actions.pickScreen(row)
        } label: {
            checkable(row.label, on: row.checked)
            if let line = row.line {
                Text(line)
            }
        }
        .disabled(!row.pickable)
    }

    /// A menu row that carries a checkmark when it is the current choice. Built as two shapes
    /// rather than one `Label` with an empty symbol name — `Image(systemName: "")` is not a
    /// blank image, it is an invalid one.
    @ViewBuilder private func checkable(_ title: String, on: Bool) -> some View {
        if on {
            Label(title, systemImage: "checkmark")
        } else {
            Text(title)
        }
    }
}

/// The preset a card connects with, as a tinted pill after the status. Quiet on a bound primary
/// card (it only answers "what will a click do?"); prominent on a pinned card, where the preset
/// IS the reason the card exists — which is where the catalog's `accent` earns its keep.
///
/// Prominence is fill and weight only, never TYPE SIZE: the card fixes its second line's height,
/// and a chip taller than that would make pinned cards taller than their host's.
struct PresetChip: View {
    let preset: StreamPreset
    let size: CGFloat
    var prominent = false

    var body: some View {
        let tint = preset.accentColor
        return HStack(spacing: 5) {
            Circle()
                .fill(tint)
                .frame(width: size * 0.55, height: size * 0.55)
                .accessibilityHidden(true) // the name is right there
            Text(preset.name)
                .font(.geist(size, prominent ? .bold : .semibold, relativeTo: .caption2))
                .lineLimit(1)
        }
        .foregroundStyle(tint)
        .padding(.horizontal, 7)
        .padding(.vertical, 2)
        .background(Capsule().fill(tint.opacity(prominent ? 0.24 : 0.12)))
        .accessibilityLabel(L10n.appleHostcardPresetA11y(preset: preset.name))
    }
}

/// A host found on the LAN but not yet saved, in a saved card's two lines. A tinted-outline
/// tile and a dashed panel border tell it from one; its line is its address, the one fact its
/// section's title doesn't give. Tapping saves it and connects (or pairs, if required).
struct DiscoveredCardView: View {
    let discovered: DiscoveredHost
    let isBusy: Bool
    let onConnect: () -> Void

    var body: some View {
        let m = CardMetrics.current
        let address = "\(discovered.host):\(String(discovered.port))"
        let line = discovered.requiresPairing
            ? "\(String(localized: L10n.hostcardStatusPairingRequired)) \u{b7} \(address)" : address
        return Button(action: onConnect) {
            HStack(spacing: m.spacing) {
                monogramTile(monogram(discovered.name), osChain: discovered.osChain,
                              m: m, connecting: false, state: .outline)
                VStack(alignment: .leading, spacing: 4) {
                    Text(discovered.name)
                        .font(.geist(m.name, .bold, relativeTo: .title3))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    HStack(spacing: 6) {
                        // A lock: a tap pairs before it connects.
                        if discovered.requiresPairing {
                            Image(systemName: "lock.fill")
                                .font(.system(size: m.meta * 0.85))
                                .accessibilityHidden(true) // the words beside it say it
                        }
                        Text(line)
                            .lineLimit(1)
                    }
                    .font(.geist(m.meta, .medium, relativeTo: .footnote))
                    .foregroundStyle(.secondary)
                    // A saved card's line height, so both kinds of card stand the same.
                    .frame(minHeight: m.meta * 1.4, alignment: .leading)
                }
                Spacer(minLength: 0)
            }
            .padding(m.padding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .modifier(HostCardPanel(radius: m.radius, dashed: true))
        }
        #if os(tvOS)
        .buttonStyle(.card)
        #elseif os(iOS) || os(visionOS)
        .buttonStyle(HostCardButtonStyle(cornerRadius: m.radius))
        #if os(visionOS)
        .cardHover(RoundedRectangle(cornerRadius: m.radius, style: .continuous))
        #endif
        #else
        .buttonStyle(.plain)
        #endif
        .disabled(isBusy)
    }
}

/// A host card's panel: material and a hairline, dashed for a host not saved yet. Under a Mac's
/// pointer the fill and the line lift. A TV's card style owns its platter and focus motion, and
/// chrome under it mutes them.
private struct HostCardPanel: ViewModifier {
    let radius: CGFloat
    var dashed = false
    @State private var hovered = false

    func body(content: Content) -> some View {
        #if os(tvOS)
        return content
        #else
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        return content
            .background(Color.primary.opacity(hovered ? 0.06 : 0))
            .background(.regularMaterial)
            .clipShape(shape)
            .overlay {
                if dashed {
                    shape.strokeBorder(
                        Color.secondary.opacity(hovered ? 0.5 : 0.3),
                        style: StrokeStyle(lineWidth: 1, dash: [4, 3]))
                } else {
                    shape.strokeBorder(hovered ? .tertiary : .quaternary, lineWidth: 1)
                }
            }
            #if os(macOS)
            .onHover { hovered = $0 }
            .animation(.easeOut(duration: 0.12), value: hovered)
            #endif
        #endif
    }
}

#if os(iOS) || os(visionOS)
/// The touch host-card press/hover treatment:
/// - iPhone: a subtle scale-down on press + a light impact haptic on press-down. (`hoverEffect` is
///   inert without a pointer.)
/// - iPad: the system pointer "magnet" — the cursor morphs into a highlight that conforms to the
///   card's rounded rect on hover. (`sensoryFeedback` is inert without a Taptic Engine, and the
///   press scale doubles as click feedback.)
/// - Vision Pro: the press scale; the gaze highlight is `cardHover` on the button itself.
struct HostCardButtonStyle: ButtonStyle {
    var cornerRadius: CGFloat

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? 0.96 : 1)
            .animation(.spring(response: 0.3, dampingFraction: 0.65), value: configuration.isPressed)
            #if os(iOS)
            // Conform the pointer highlight to the card's rounded rect, not its square bounds.
            .contentShape(.hoverEffect, RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
            .hoverEffect(.highlight)
            #endif
            // Light tap on press-down (nil on release so it fires once, on touch). No haptic
            // hardware on iPad → silently ignored there.
            .sensoryFeedback(trigger: configuration.isPressed) { _, pressed in
                pressed ? .impact(weight: .light) : nil
            }
    }
}
#endif

#if os(visionOS)
extension View {
    /// The gaze highlight in `shape`, on a button itself. The system draws its own platter round
    /// the whole button at a large radius, outside any shape the label or style sets; that one is
    /// switched off here, and the highlight above it takes its place.
    func cardHover(_ shape: some Shape) -> some View {
        hoverEffectDisabled()
            .contentShape(.hoverEffect, shape)
            .hoverEffect(.highlight)
    }
}
#endif
