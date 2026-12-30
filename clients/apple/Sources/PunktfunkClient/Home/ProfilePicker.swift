// The profile picker: who is playing on this box. A connect asks the paired host for its profiles
// (`ProfileFetch`) and shows this when the console's rule says so (`ConnectPlan.afterProfiles`).
// "Switch profile…" opens it directly: a pick is remembered, Ask every time forgets it. A sheet on
// every platform, with larger tiles on tvOS. `SeatWait` is the sheet a connect shows while the
// picked profile's seat starts.

import PunktfunkKit
import SwiftUI

/// What the host answered `GET /api/v1/profiles/enumerate` with.
enum ProfileAnswer {
    /// nil: the box has no profiles.
    case listed([ListedProfile]?)
    case failed
}

enum ProfileFetch {
    /// Seconds a connect waits for the list before it dials with the remembered pick.
    static let wait: TimeInterval = 3

    /// Ask `host` for its profiles, giving up after `seconds` (nil waits for the transport).
    /// `mgmt` overrides the saved management port, as the console's row carries it. An unpaired
    /// host fails without a request. Every list lands in `HostProfileStore` too.
    static func list(
        _ host: StoredHost, mgmt: UInt16? = nil, within seconds: TimeInterval? = nil
    ) async -> ProfileAnswer {
        guard case .success(let target) = MgmtTarget.make(host: host, port: mgmt) else {
            return .failed
        }
        let ask: @Sendable () async -> ProfileAnswer = {
            do {
                let rows = try await LibraryClient.profiles(target)
                // An empty list is a box with no profiles to choose from.
                return .listed(rows?.isEmpty == false ? rows : nil)
            } catch {
                return .failed
            }
        }
        // The transport does not stop on a cancel, so the cap must not wait for it.
        let answer = if let seconds {
            await Deadline.first(within: seconds, fallback: .failed, ask)
        } else {
            await ask()
        }
        await HostProfileStore.shared.learn(host, answer)
        return answer
    }
}

/// How many profiles each paired host listed, from every list this app asked for. A card offers
/// Switch profile from it, as the console does from its own.
@MainActor
final class HostProfileStore: ObservableObject {
    static let shared = HostProfileStore()

    /// 300 s, as host power: profiles change when an operator edits them.
    private var cache = TTLCache<Int>(ttl: 300)

    /// What `host` last listed; 0 until a list lands.
    func listed(_ host: StoredHost) -> Int { cache[host.id.uuidString] ?? 0 }

    /// Ask unless the last ask is younger than the TTL. A miss waits the TTL out too, so a host
    /// that refuses the list is not asked on every beat.
    func refresh(_ host: StoredHost) {
        guard !DemoMode.isDemo(host), cache.ask(host.id.uuidString, now: Date()) != nil
        else { return }
        Task { @MainActor in _ = await ProfileFetch.list(host) }
    }

    func learn(_ host: StoredHost, _ answer: ProfileAnswer) {
        guard case .listed(let rows) = answer else { return }
        objectWillChange.send()
        cache.store(rows?.count ?? 0, for: host.id.uuidString, now: Date())
    }
}

extension ProfileFetch {
    /// Start profile `id`'s stopped seat on `host`. Throws what stopped it, for
    /// `LibraryClient.wakeFailedLine`; an unpaired host fails without a request.
    static func wake(_ host: StoredHost, mgmt: UInt16? = nil, id: String) async throws {
        let target = try MgmtTarget.make(host: host, port: mgmt).get()
        try await LibraryClient.wakeProfile(id: id, on: target)
    }
}

/// A connect waiting for a profile's seat to come up. Closing the sheet cancels the poll.
@MainActor
final class SeatWait: ObservableObject, Identifiable {
    let title: String
    @Published var detail: String?
    var task: Task<Void, Never>?

    init(title: String, detail: String?) {
        self.title = title
        self.detail = detail
    }
}

struct SeatWaitView: View {
    @ObservedObject var wait: SeatWait
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(spacing: 24) {
            ProgressView()
            Text(wait.title)
                .font(.geist(PickerType.title, .bold, relativeTo: .title2))
                .multilineTextAlignment(.center)
            if let detail = wait.detail {
                Text(detail).foregroundStyle(.secondary).multilineTextAlignment(.center)
            }
            Button(L10n.commonCancel) { dismiss() }
        }
        .padding(32)
        #if os(macOS)
        .frame(minWidth: 380)
        #endif
        .onDisappear { wait.task?.cancel() }
    }
}

/// A picker waiting on the player.
struct ProfileAsk: Identifiable {
    enum Content {
        /// `saved` is the id of the listed profile that leads: the saved pick before a connect,
        /// the remembered pick on Switch profile. `gone` names a remembered pick the box no
        /// longer lists.
        case choose([ListedProfile], saved: String?, gone: String?)
        case failed
    }

    let id = UUID()
    let host: StoredHost
    var hostName: String { host.displayName }
    let content: Content
    /// A connect waits on the pick: the sheet offers Remember on this device. Without one it
    /// is Switch profile, which offers Ask every time.
    var connects = false
    /// Runs once the player has picked, before the sheet closes: the pick, with `remember` set
    /// when this device keeps it, or nil for Ask every time.
    let pick: (ProfilePick?) -> Void
}

/// A connect waiting on "Play on this device instead?". Cancel drops it, so nothing is dialed.
struct TakeOverAsk {
    let body: String
    let confirm: @MainActor () -> Void
}

struct TakeOverPrompt: ViewModifier {
    @Binding var ask: TakeOverAsk?

    func body(content: Content) -> some View {
        content.alert(
            L10n.profileTakeOverTitle,
            isPresented: Binding(get: { ask != nil }, set: { if !$0 { ask = nil } }),
            presenting: ask
        ) { ask in
            Button(L10n.commonCancel, role: .cancel) {}
            // Destructive: it ends the other device's stream, and Cancel stays the default.
            Button(L10n.profileTakeOverConfirm, role: .destructive) { ask.confirm() }
        } message: { ask in
            Text(ask.body)
        }
    }
}

/// Opens the picker for "Switch profile…": a pick is remembered, Ask every time forgets it, and
/// nothing connects.
@MainActor
final class ProfileSwitch: ObservableObject {
    @Published var ask: ProfileAsk?
    private var fetching: Task<Void, Never>?

    func start(_ host: StoredHost, store: HostStore) {
        fetching?.cancel()
        fetching = Task { [weak self] in
            let answer = await ProfileFetch.list(host)
            guard !Task.isCancelled, let self else { return }
            let saved = (store.hosts.first { $0.id == host.id } ?? host).pickedProfile
            let remembered = saved?.remember == true ? saved?.id : nil
            switch answer {
            case .listed(let rows):
                ask = ProfileAsk(
                    host: host,
                    content: .choose(
                        rows ?? [], saved: rows?.first { $0.id == remembered }?.id, gone: nil),
                    pick: { store.setProfile(host.id, $0) })
            case .failed:
                ask = ProfileAsk(host: host, content: .failed, pick: { _ in })
            }
        }
    }
}


/// The picker's type: Geist at the size each system style had, a TV's in ten-foot sizes.
private enum PickerType {
    #if os(tvOS)
    static let title: CGFloat = 57
    static let question: CGFloat = 57
    static let name: CGFloat = 38
    static let note: CGFloat = 25
    #else
    static let title: CGFloat = 22
    /// The picker's own heading, a size above a sheet's title.
    static let question: CGFloat = 28
    static let name: CGFloat = 17
    static let note: CGFloat = 13
    #endif
    #if os(macOS)
    static let control: CGFloat = 13
    #else
    /// The Remember switch's label.
    static let control: CGFloat = 15
    #endif
}

/// A picker tile's measures. A tile is wider than its face, so a name has room past the circle.
private enum TileSize {
    #if os(tvOS)
    static let face: CGFloat = 200
    static let pad: CGFloat = 30
    static let gap: CGFloat = 24
    /// The most tiles in a row: five fill a TV's width, and a second row outgrows its card.
    static let across = 5
    /// The width of the line round a face.
    static let edge: CGFloat = 2
    #else
    static let face: CGFloat = 112
    static let pad: CGFloat = 14
    static let gap: CGFloat = 8
    static let across = 4
    static let edge: CGFloat = 1
    #endif
    static let width = face + 2 * pad
    /// The lock badge's diameter, and how far it sits in from the face's corner.
    static let badge = face * 0.27
    static let badgeInset = face * 0.025
    /// The gap the face leaves round the badge.
    static let notch = face * 0.03
}

/// The picker's colours, the console's own (`pf-console-ui`): the four darkest of its default
/// field, its dark glass and its hairline.
private enum PickerInk {
    static let field = ["#0e093a", "#21186e", "#302593", "#6c5bf3"].map { Color(hex: $0) ?? .brand }
    static let glass = Color(red: 22 / 255, green: 22 / 255, blue: 32 / 255)
    /// A white edge, strong at the top and nearly gone at the bottom.
    static let edge = LinearGradient(
        colors: [.white.opacity(0.34), .white.opacity(0.06)], startPoint: .top, endPoint: .bottom)
}

private extension ListedProfile {
    /// The profile's colour: the brand tint when it has none, or one this build can't read.
    var accentColor: Color { Color(hex: accent ?? "") ?? .brand }
}

private extension EnvironmentValues {
    /// A finger or a click is down on the picker tile this view is in.
    @Entry var pickerTilePressed = false
}

struct ProfilePickerView: View {
    let ask: ProfileAsk
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Before a connect: keep the pick on this device. Off until the player turns it on.
    @State private var remember = false
    /// False for the first frame, so each tile springs in after the tile before it.
    @State private var arrived = false
    /// The id of the picked profile. Its tile stays while the sheet closes; the rest fade.
    @State private var picked: String?

    var body: some View {
        VStack(spacing: 20) {
            Spacer(minLength: 0)
            Text(L10n.profileTitle(host: ask.hostName))
                .font(.geist(PickerType.question, .bold, relativeTo: .title))
                .multilineTextAlignment(.center)
                // Whole at any height: the tiles scroll before the question is cut.
                .fixedSize(horizontal: false, vertical: true)
                #if os(iOS) || os(visionOS)
                // Clear of the close button in the corner.
                .padding(.horizontal, 36)
                #endif
            switch ask.content {
            case .failed:
                Text(L10n.profileLoadFailed).foregroundStyle(.secondary)
            case .choose(let rows, let saved, let gone):
                if let gone {
                    Text(L10n.profileGone(name: gone)).foregroundStyle(.secondary)
                }
                if rows.isEmpty {
                    Text(L10n.profileNone).foregroundStyle(.secondary)
                } else {
                    tiles(rows, saved: saved)
                }
            }
            Spacer(minLength: 0)
            if ask.connects, !rows.isEmpty { rememberSwitch }
            #if os(macOS)
            cancelButton
            #elseif os(tvOS)
            Button(cancelTitle) { dismiss() }
            #endif
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        #if os(iOS) || os(visionOS)
        .overlay(alignment: .topTrailing) { closeButton }
        #endif
        #if !os(visionOS)
        // Vision Pro keeps its window's glass. The field is dark in either appearance, so the
        // ink on it is the dark scheme's.
        .background { PickerField() }
        .environment(\.colorScheme, .dark)
        #endif
        #if os(macOS)
        // A Mac draws its switch and its button in the window's appearance, not the view's.
        .preferredColorScheme(.dark)
        .frame(minWidth: 460, minHeight: 320)
        #endif
        .onAppear { arrived = true }
    }

    /// The listed profiles: none while the list failed.
    private var rows: [ListedProfile] {
        if case .choose(let rows, _, _) = ask.content { rows } else { [] }
    }

    private var cancelTitle: LocalizedStringResource {
        rows.isEmpty ? L10n.commonClose : L10n.commonCancel
    }

    #if os(macOS)
    /// A Mac sheet's way out, at its foot: white on glass, since the app's accent on a system
    /// button is too close to the field's light.
    private var cancelButton: some View {
        Button { dismiss() } label: {
            Text(cancelTitle)
                .font(.geist(PickerType.control, .medium, relativeTo: .subheadline))
                .foregroundStyle(.white)
                .padding(.horizontal, 18)
                .padding(.vertical, 9)
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .glassBackground(Capsule(), interactive: true)
        .keyboardShortcut(.cancelAction)
    }
    #endif

    /// Remember on this device: a switch in a glass capsule. A TV draws the switch's own platter.
    private var rememberSwitch: some View {
        #if os(tvOS)
        Toggle(L10n.profileRememberDevice, isOn: $remember).fixedSize()
        #else
        HStack(spacing: 12) {
            // Drawn here in white: glass picks its own ink for a switch's label, dark at times.
            Text(L10n.profileRememberDevice)
                .font(.geist(PickerType.control, .medium, relativeTo: .subheadline))
                .foregroundStyle(.white)
                .accessibilityHidden(true)
            Toggle(L10n.profileRememberDevice, isOn: $remember)
                .labelsHidden()
                .toggleStyle(.switch)
        }
        .padding(.leading, 18)
        .padding(.trailing, 12)
        .padding(.vertical, 9)
        .glassBackground(Capsule())
        #endif
    }

    #if os(iOS) || os(visionOS)
    /// Closes without a pick: a glass circle in the sheet's corner.
    private var closeButton: some View {
        Button { dismiss() } label: {
            Image(systemName: "xmark")
                .font(.system(size: 15, weight: .semibold))
                .frame(width: 44, height: 44)
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .glassBackground(Circle(), interactive: true)
        .keyboardShortcut(.cancelAction)
        .accessibilityLabel(Text(cancelTitle))
        .padding(16)
    }
    #endif

    /// The tiles in centred rows: the saved pick first, so it is where focus starts, and Ask every
    /// time last on Switch profile. Rows taller than the sheet scroll.
    private func tiles(_ rows: [ListedProfile], saved: String?) -> some View {
        let ordered = rows.sorted { ($0.id == saved) && ($1.id != saved) }
        let grid = BalancedRows(
            spacing: TileSize.gap, rowSpacing: TileSize.gap * 2, across: TileSize.across
        ) {
            ForEach(Array(ordered.enumerated()), id: \.element.id) { index, row in
                entering(card(row, current: !ask.connects && row.id == saved), index, row.id)
            }
            if !ask.connects && rows.count > 1 {
                entering(askCard(current: saved == nil), rows.count, nil)
            }
        }
        // Room for a lifted face's light inside the scroll view's clip. Narrow at the sides, where
        // a tile's own margin holds most of it and a 375 pt phone must fit two tiles.
        .padding(.vertical, TileSize.face * 0.25)
        .padding(.horizontal, TileSize.gap)
        // First to the room, ahead of the spacers: the rows scroll only when they can't fit.
        return ViewThatFits(in: .vertical) {
            grid
            ScrollView { grid }
        }
        .layoutPriority(1)
    }

    /// `tile` springing in, `index` tiles after the first, and fading once another is picked.
    /// The delay stops growing at the ninth tile, so a long list is in within half a second.
    private func entering(_ tile: some View, _ index: Int, _ id: String?) -> some View {
        tile
            .scaleEffect(arrived || reduceMotion ? 1 : 0.6)
            .opacity(!arrived ? 0 : picked == nil || picked == id ? 1 : 0.25)
            .animation(
                reduceMotion
                    ? .easeOut(duration: 0.2)
                    : .spring(response: 0.5, dampingFraction: 0.62)
                        .delay(0.05 * Double(min(index, 8))),
                value: arrived)
            .animation(.easeOut(duration: 0.2), value: picked)
    }

    /// A profile's tile. Switch profile remembers the pick; a connect keeps it only with Remember
    /// on. `current`: what this host does now, ringed.
    private func card(_ row: ListedProfile, current: Bool) -> some View {
        let away = row.seat?.state == .unavailable
        return Button {
            var pick = row.pick
            pick.remember = !ask.connects || remember
            picked = row.id
            ask.pick(pick)
            dismiss()
        } label: {
            PickerTile(
                accent: away ? .clear : row.accentColor, name: row.displayName, note: row.note,
                lastUsed: HostProfiles.takeOver(row).lastUsed,
                locked: row.unlock != .none, current: current
            ) {
                ProfileAvatar(
                    name: row.displayName, accent: row.accent, size: TileSize.face,
                    picture: row.avatar, host: ask.host
                )
                // A seat that can't play now steps back, and its tile has no light.
                .saturation(away ? 0 : 1)
                .opacity(away ? 0.5 : 1)
            }
        }
        .pickerTileButton(current: current)
    }

    /// Ask every time: Switch profile forgets the pick, so every connect asks.
    private func askCard(current: Bool) -> some View {
        Button {
            ask.pick(nil)
            dismiss()
        } label: {
            PickerTile(
                accent: .clear, name: String(localized: L10n.profileAskEveryTime), current: current
            ) {
                Image(systemName: "questionmark")
                    .font(.system(size: TileSize.face * 0.4, weight: .bold, design: .rounded))
                    .foregroundStyle(.white.opacity(0.9))
                    .frame(width: TileSize.face, height: TileSize.face)
                    .background(.white.opacity(0.1), in: Circle())
            }
        }
        .pickerTileButton(current: current)
    }
}

private extension View {
    /// A picker tile's button: one element to VoiceOver, selected when it is what the host does
    /// now.
    func pickerTileButton(current: Bool) -> some View {
        buttonStyle(PickerTileStyle())
            #if os(visionOS)
            .cardHover(RoundedRectangle(cornerRadius: 24, style: .continuous))
            #endif
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(current ? .isSelected : [])
    }
}

/// A picker tile's press: the tile settles to 0.94, with a light tap on an iPhone, and tells its
/// label. A TV draws no platter round it, as it does round a plain button.
private struct PickerTileStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .environment(\.pickerTilePressed, configuration.isPressed)
            .scaleEffect(configuration.isPressed ? 0.94 : 1)
            .animation(.spring(response: 0.3, dampingFraction: 0.65), value: configuration.isPressed)
            .sensoryFeedback(trigger: configuration.isPressed) { _, pressed in
                pressed ? .impact(weight: .light) : nil
            }
    }
}

/// A picker tile: a face over its name and its lines. The face has a hairline edge and a shadow.
/// While the pointer or the focus is on the tile, the face lifts over a light in `accent` and
/// tilts once, left then right, as a wave. A press shows the light alone.
private struct PickerTile<Face: View>: View {
    let accent: Color
    let name: String
    var note: String?
    var lastUsed: String?
    /// Opens with its account password or PIN, or this device's face or finger.
    var locked = false
    /// What this host does now: ringed.
    var current = false
    @ViewBuilder let face: Face
    @Environment(\.isFocused) private var focused
    @Environment(\.pickerTilePressed) private var pressed
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var hovered = false
    /// Counts the arrivals of the pointer or the focus. Each one plays the wave.
    @State private var waves = 0

    var body: some View {
        let lit = focused || hovered
        VStack(spacing: 10) {
            face
                .overlay { Circle().strokeBorder(PickerInk.edge, lineWidth: TileSize.edge) }
                .mask { notched }
                .overlay(alignment: .bottomTrailing) { if locked { lock } }
                .shadow(
                    color: .black.opacity(0.3), radius: TileSize.face * 0.1, y: TileSize.face * 0.05)
                .background {
                    Circle().fill(accent).blur(radius: TileSize.face * 0.3)
                        .opacity(lit || pressed ? 0.8 : 0)
                }
                .overlay {
                    if current { Circle().strokeBorder(.white, lineWidth: 3).padding(-6) }
                }
                .padding(6)
                .scaleEffect(lit ? 1.08 : 1)
                .keyframeAnimator(initialValue: 0.0, trigger: waves) { face, tilt in
                    face.rotationEffect(.degrees(tilt))
                } keyframes: { _ in
                    CubicKeyframe(-7, duration: 0.11)
                    CubicKeyframe(6, duration: 0.15)
                    SpringKeyframe(0, duration: 0.4, spring: .bouncy)
                }
            VStack(spacing: 2) {
                Text(name)
                    .font(.geist(PickerType.name, .semibold, relativeTo: .headline))
                ForEach([note, lastUsed].compactMap { $0 }, id: \.self) { line in
                    Text(line).font(.geist(PickerType.note, relativeTo: .caption))
                        .foregroundStyle(.secondary)
                }
            }
            .lineLimit(2)
            .multilineTextAlignment(.center)
        }
        .frame(width: TileSize.width)
        .contentShape(Rectangle())
        #if !os(tvOS)
        .onHover { hovered = $0 }
        #endif
        .animation(
            reduceMotion ? .easeOut(duration: 0.15) : .spring(response: 0.35, dampingFraction: 0.6),
            value: lit)
        .animation(.easeOut(duration: 0.15), value: pressed)
        .onChange(of: lit) { _, lit in
            if lit, !reduceMotion { waves += 1 }
        }
    }

    /// The face's shape: a circle, with a round bite at its lower right where the lock sits.
    private var notched: some View {
        Circle()
            .overlay(alignment: .bottomTrailing) {
                if locked {
                    let bite = TileSize.badge + 2 * TileSize.notch
                    Circle()
                        .frame(width: bite, height: bite)
                        .offset(
                            x: TileSize.notch - TileSize.badgeInset,
                            y: TileSize.notch - TileSize.badgeInset)
                        .blendMode(.destinationOut)
                }
            }
            .compositingGroup()
    }

    /// The lock, a badge in the face's bite.
    private var lock: some View {
        Image(systemName: "lock.fill")
            .font(.system(size: TileSize.face * 0.12, weight: .bold))
            .foregroundStyle(.white)
            .frame(width: TileSize.badge, height: TileSize.badge)
            .background(PickerInk.glass, in: Circle())
            .overlay { Circle().strokeBorder(PickerInk.edge, lineWidth: TileSize.edge) }
            .offset(x: -TileSize.badgeInset, y: -TileSize.badgeInset)
            .accessibilityLabel(L10n.profileLocked)
    }
}

/// The picker's backdrop: the console's field, deep indigo over one violet light at the foot
/// that drifts. It stands still under Reduce Motion, and is a plain fall of the same colours
/// before the mesh exists (iOS 18, macOS 15, tvOS 18).
private struct PickerField: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Group {
            if #available(iOS 18, macOS 15, tvOS 18, visionOS 2, *) {
                // 30 Hz: the light moves a point or two a second.
                TimelineView(.animation(minimumInterval: 1 / 30, paused: reduceMotion)) { clock in
                    mesh(at: clock.date.timeIntervalSinceReferenceDate)
                }
            } else {
                LinearGradient(
                    colors: [PickerInk.field[0], PickerInk.field[1]],
                    startPoint: .top, endPoint: .bottom)
            }
        }
        .ignoresSafeArea()
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    /// The field at `time` seconds: a mesh three across and four down. Its edges hold and its
    /// middle column sways, each point at its own slow rate.
    @available(iOS 18, macOS 15, tvOS 18, visionOS 2, *)
    private func mesh(at time: Double) -> MeshGradient {
        let ink = PickerInk.field
        func sway(_ rate: Double, _ phase: Double, by reach: Double = 0.18) -> Float {
            Float(reach * sin(time * rate + phase))
        }
        return MeshGradient(
            width: 3, height: 4,
            points: [
                [0, 0], [0.5 + sway(0.13, 0), 0], [1, 0],
                [0, 0.38], [0.5 + sway(0.21, 4), 0.38 + sway(0.15, 1, by: 0.08)], [1, 0.38],
                [0, 0.76], [0.5 + sway(0.17, 2), 0.76 + sway(0.11, 3, by: 0.08)], [1, 0.76],
                [0, 1], [0.5 + sway(0.19, 5), 1], [1, 1],
            ],
            colors: [
                ink[0], ink[0], ink[0],
                ink[0], ink[1], ink[0],
                ink[1], ink[2], ink[1],
                ink[1], ink[3], ink[1],
            ])
    }
}

/// A profile's face, the host card's mark and the picker's circle: its picture over its initials
/// on its accent.
struct ProfileAvatar: View {
    let name: String
    /// `#RRGGBB`; the app's brand colour when absent or unreadable.
    var accent: String?
    let size: CGFloat
    /// Host-relative URL of the picture.
    var picture: String?
    var host: StoredHost?

    var body: some View {
        let letters = HostProfiles.initials(name)
        Group {
            if let ink = InitialsInk(letters, fontSize: size * 0.4) {
                ink.fill(.white)
            } else {
                // An emoji has no outline; it keeps the text's own centring.
                Text(letters)
                    .font(.system(size: size * 0.4, weight: .bold, design: .rounded))
                    .foregroundStyle(.white)
                    .minimumScaleFactor(0.5)
                    .lineLimit(1)
            }
        }
        .frame(width: size, height: size)
        .background(Circle().fill((Color(hex: accent ?? "") ?? .brand).gradient))
        .overlay {
            if let picture, let host {
                ProfilePicture(path: picture, host: host, size: size)
            }
        }
    }
}
