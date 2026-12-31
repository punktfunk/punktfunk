// The in-stream menu over the ring: what plays, the tabs, and the current tab's tiles, each as
// large as every other. A tile with choices opens them in a list over it. `RingMenu` says which
// tiles a stream has, `RingNav.step` walks them, and `RingOverlay` runs what they do.

#if os(iOS) || os(visionOS) || os(tvOS) || os(macOS)
import GameController
import PunktfunkKit
import PunktfunkShared
import SwiftUI
#if os(macOS)
import AppKit
#endif

/// The menu's measures for a stage of one size.
struct SheetLayout {
    /// Points to a design unit. A TV is 1920 points wide and read from across the room.
    #if os(tvOS)
    static let k: CGFloat = 1.5
    #else
    static let k: CGFloat = 1
    #endif

    /// The picture's facts take a line of their own.
    let narrow: Bool
    /// A tile lies flat: its words stand beside its icon.
    let flat: Bool
    let across: Int
    let width: CGFloat
    let tile: CGFloat
    /// The tiles' height, the same on every tab. More rows than fit scroll.
    let grid: CGFloat

    init(stage: CGSize) {
        let k = Self.k
        narrow = stage.width < 600 * k
        flat = !narrow && stage.height < 600 * k
        across = narrow ? 2 : flat ? 3 : 4
        width = min(stage.width - 32 * k, 736 * k)
        tile = (flat ? 72 : 120) * k
        let full = (narrow ? 3 : 2) * (tile + 8 * k) - 8 * k
        // The head, the tabs, the air around them, and the hint over the sheet.
        let rest: CGFloat = (narrow ? 240 : 214) * k
        grid = max(min(full, stage.height - rest), tile)
    }
}

/// One mode a tile offers. `on` is the one the stream runs.
struct SheetChoice {
    var label: String
    var on: Bool
    var mode: RingNav.Mode
}

struct RingSheet: View {
    /// A finger's or a mouse's press.
    enum Press {
        case tab(RingMenu.Tab), tile(Int), choice(Int), back
    }

    let layout: SheetLayout
    let nav: RingNav.State
    let title: String
    let host: String
    /// Asked once a second: the bitrate and the latency move by themselves.
    let picture: () -> [String]
    let tabs: [RingMenu.Tab]
    let tiles: [SlotSpec]
    /// The open tile's.
    let choices: [SheetChoice]
    let act: (Press) -> Void

    private let k = SheetLayout.k

    var body: some View {
        VStack(alignment: .leading, spacing: 12 * k) {
            TimelineView(.periodic(from: .now, by: 1)) { _ in head(picture().joined(separator: " · ")) }
            strip
            grid
        }
        .padding(12 * k)
        .frame(width: layout.width)
        #if !os(tvOS)
        // A press between the tiles is the menu's, and never the scrim's behind it.
        .background(Color.clear.contentShape(Rectangle()).onTapGesture {})
        #endif
        .glassBackground(RoundedRectangle(cornerRadius: 28 * k))
        .overlayPreferenceValue(OpenTile.self) { tile in
            if let tile, !choices.isEmpty { list(over: tile) }
        }
        .animation(.easeOut(duration: 0.12), value: nav.opened)
        // The tiles have one height, which the largest text sizes do not fit.
        .dynamicTypeSize(...DynamicTypeSize.xLarge)
    }

    // MARK: - The head

    private func head(_ facts: String) -> some View {
        let words = Text(facts)
            .font(.geist(13 * k, .medium, relativeTo: .footnote))
            .foregroundStyle(.white.opacity(0.7))
            .lineLimit(1)
            .minimumScaleFactor(0.7)
        return VStack(alignment: .leading, spacing: 8 * k) {
            HStack(spacing: 14 * k) {
                VStack(alignment: .leading, spacing: 2 * k) {
                    Text(title.isEmpty ? host : title)
                        .font(.geist(21 * k, .bold, relativeTo: .title3))
                        .foregroundStyle(.white)
                    if !title.isEmpty, !host.isEmpty {
                        Text(host)
                            .font(.geist(13 * k, .regular, relativeTo: .footnote))
                            .foregroundStyle(.white.opacity(0.7))
                    }
                }
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
                if !layout.narrow { words.layoutPriority(1) }
            }
            .frame(height: 52 * k)
            if layout.narrow { words.frame(height: 18 * k) }
        }
        .padding(.horizontal, 8 * k)
    }

    // MARK: - The tabs

    private var strip: some View {
        ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 4 * k) {
                    ForEach(tabs, id: \.self) { tab in
                        let current = tab == nav.tab
                        let shape = RoundedRectangle(cornerRadius: 12 * k)
                        pressable(.tab(tab)) {
                            Text(name(tab))
                                .font(.geist(14 * k, .semibold, relativeTo: .subheadline))
                                .foregroundStyle(.white.opacity(current ? 1 : 0.7))
                                .padding(.horizontal, 14 * k)
                                .frame(height: 36 * k)
                                .background(.white.opacity(current ? 0.14 : 0), in: shape)
                                .overlay(outline(shape, on: current && nav.cursor == .tabs))
                                .contentShape(shape)
                        }
                        .accessibilityAddTraits(current ? .isSelected : [])
                        .id(tab)
                    }
                }
            }
            .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
            .onChange(of: nav.tab) { _, tab in
                withAnimation(.easeOut(duration: 0.15)) { proxy.scrollTo(tab) }
            }
        }
    }

    private func name(_ tab: RingMenu.Tab) -> LocalizedStringResource {
        switch tab {
        case .stream: L10n.ringGroupSession
        case .view: L10n.ringGroupView
        case .input: L10n.ringGroupInput
        case .controller: L10n.controlsGroupPad
        case .host: L10n.ringGroupHost
        case .keys: L10n.ringGroupShortcuts
        }
    }

    // MARK: - The tiles

    private var grid: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVGrid(
                    columns: Array(repeating: GridItem(.flexible(), spacing: 8 * k), count: layout.across),
                    spacing: 8 * k
                ) {
                    ForEach(Array(tiles.enumerated()), id: \.element.id) { i, tile in
                        pressable(.tile(i)) { face(tile) }
                            .anchorPreference(key: OpenTile.self, value: .bounds) {
                                nav.opened == tile.id ? $0 : nil
                            }
                    }
                }
            }
            .scrollBounceBehavior(.basedOnSize)
            .onChange(of: nav.cursor) { _, cursor in
                guard case .tile(let id) = cursor else { return }
                withAnimation(.easeOut(duration: 0.15)) { proxy.scrollTo(id) }
            }
        }
        .frame(height: layout.grid)
        .id(nav.tab) // each tab starts at its top
    }

    private func face(_ tile: SlotSpec) -> some View {
        let asks = tile.armed && nav.armed == tile.id
        let value = asks
            ? String(localized: L10n.ringPressAgain) : tile.enabled ? tile.state : tile.reason
        let shape = RoundedRectangle(cornerRadius: 16 * k)
        let stack = layout.flat
            ? AnyLayout(HStackLayout(spacing: 12 * k)) : AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
        return stack {
            chip(tile)
            if !layout.flat { Spacer(minLength: 6 * k) }
            VStack(alignment: .leading, spacing: 1) {
                Text(tile.label)
                    .font(.geist(14 * k, .semibold, relativeTo: .subheadline))
                    .foregroundStyle(.white.opacity(tile.enabled ? 1 : 0.45))
                if !value.isEmpty {
                    Text(value)
                        .font(.geist(13 * k, .medium, relativeTo: .footnote))
                        .foregroundStyle(asks ? Color.red : .white.opacity(0.7))
                }
            }
            .lineLimit(2)
            .minimumScaleFactor(0.75)
            .multilineTextAlignment(.leading)
        }
        .padding(.horizontal, 14 * k)
        .padding(.vertical, 12 * k)
        .frame(maxWidth: .infinity, minHeight: layout.tile, maxHeight: layout.tile, alignment: .leading)
        .background(.white.opacity(asks || nav.opened == tile.id ? 0.13 : 0.06), in: shape)
        .overlay(outline(shape, on: nav.cursor == .tile(tile.id)))
        .contentShape(shape)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(tile.label)
        .accessibilityValue(asks ? String(localized: L10n.ringArmedA11y) : value)
        .accessibilityAddTraits(.isButton)
    }

    /// A tile's icon: filled where the tile is on, red where it ends something.
    private func chip(_ tile: SlotSpec) -> some View {
        let lit = tile.on && tile.enabled
        return Group {
            if let mark = tile.mark {
                mark.resizable().scaledToFit().frame(width: 22 * k, height: 22 * k)
            } else {
                Image(systemName: tile.icon ?? "command").font(.system(size: 16 * k, weight: .semibold))
            }
        }
        .foregroundStyle((lit ? Color.black : tile.armed ? .red : .white).opacity(tile.enabled ? 1 : 0.35))
        .frame(width: 36 * k, height: 36 * k)
        .background(
            lit ? Color.white : tile.armed ? .red.opacity(0.16) : .white.opacity(0.09),
            in: RoundedRectangle(cornerRadius: 11 * k))
    }

    // MARK: - The choices

    private func list(over tile: Anchor<CGRect>) -> some View {
        GeometryReader { geo in
            let at = geo[tile]
            let width = max(at.width, 220 * k)
            let height = (CGFloat(choices.count) * 40 + 12) * k
            let shape = RoundedRectangle(cornerRadius: 16 * k)
            #if !os(tvOS)
            Color.clear.contentShape(Rectangle()).onTapGesture { act(.back) }
            #endif
            VStack(spacing: 0) {
                ForEach(choices.indices, id: \.self) { i in
                    pressable(.choice(i)) { choice(choices[i], marked: nav.choice == i) }
                }
            }
            .padding(6 * k)
            .frame(width: width)
            #if os(visionOS)
            .glassBackground(shape)
            #else
            // A material and no glass: glass over the sheet's glass does not blur the tiles.
            .background(.regularMaterial, in: shape)
            #endif
            .overlay(shape.strokeBorder(.white.opacity(0.18)))
            .accessibilityAddTraits(.isModal)
            .offset(
                x: min(at.minX, geo.size.width - width - 12 * k),
                y: max(min(at.midY - height / 2, geo.size.height - height - 12 * k), 12 * k))
        }
        .transition(.opacity)
    }

    private func choice(_ c: SheetChoice, marked: Bool) -> some View {
        let shape = RoundedRectangle(cornerRadius: 10 * k)
        return HStack {
            Text(c.label).font(.geist(15 * k, .regular)).foregroundStyle(.white).lineLimit(1)
                .minimumScaleFactor(0.75)
            Spacer(minLength: 8 * k)
            if c.on {
                Image(systemName: "checkmark").font(.system(size: 13 * k, weight: .semibold))
                    .foregroundStyle(.white)
            }
        }
        .padding(.horizontal, 12 * k)
        .frame(height: 40 * k)
        .background(.white.opacity(marked ? 0.12 : 0), in: shape)
        .contentShape(shape)
        .accessibilityAddTraits(c.on ? .isSelected : [])
    }

    // MARK: - The parts

    /// The pad's mark, the discs' outline.
    private func outline(_ shape: RoundedRectangle, on: Bool) -> some View {
        shape.strokeBorder(.white.opacity(on ? 0.85 : 0), lineWidth: 2 * k)
    }

    /// tvOS draws the plain view: a press there comes from the pad or the remote as `RingNav`, and
    /// a Button would take the focus engine's idle focus.
    private func pressable(_ press: Press, @ViewBuilder label: () -> some View) -> some View {
        #if os(tvOS)
        label()
        #else
        Button { act(press) } label: { label() }.buttonStyle(.plain)
        #endif
    }
}

/// Where the open tile stands, for the list over it.
private struct OpenTile: PreferenceKey {
    static let defaultValue: Anchor<CGRect>? = nil
    static func reduce(value: inout Anchor<CGRect>?, nextValue: () -> Anchor<CGRect>?) {
        value = value ?? nextValue()
    }
}

// MARK: - What the tiles say and do

extension RingOverlay {
    /// The menu's tabs that hold a tile, and their tiles, as this stream stands.
    var pages: [(tab: RingMenu.Tab, tiles: [RingMenu.Tile])] {
        var facts = RingMenu.Facts()
        facts.game = actions.streamedGame() != nil
        facts.split = actions.splitScreen != nil && WindowSides.words != nil
        facts.sending = actions.sending()
        #if os(macOS)
        facts.capture = true
        facts.minimizes = NSApp.keyWindow.map {
            $0.isMiniaturizable && !$0.styleMask.contains(.fullScreen)
        } ?? true
        #else
        facts.capture = !GCMouse.mice().isEmpty || GCKeyboard.coalesced != nil
        #endif
        facts.host = actions.hostActions().map(\.id)
        facts.keys = cfg.shortcuts.map(\.id)
        return RingMenu.Tab.allCases
            .map { ($0, RingMenu.tiles($0, on: .current, facts)) }
            .filter { !$0.1.isEmpty }
    }

    /// The menu as `RingNav.step` walks it.
    func menu(_ pages: [(tab: RingMenu.Tab, tiles: [RingMenu.Tile])], across: Int) -> RingNav.Menu {
        RingNav.Menu(pages: pages.map { page in (page.tab, page.tiles.map(row)) }, across: across)
    }

    private func row(_ tile: RingMenu.Tile) -> RingNav.Row {
        let s = face(tile), all = choices(tile)
        return RingNav.Row(
            id: s.id, enabled: s.enabled, twoPress: s.armed, choices: all.count,
            current: all.firstIndex(where: \.on) ?? 0)
    }

    func face(_ tile: RingMenu.Tile) -> SlotSpec {
        let a = actions
        func plain(_ label: String, _ icon: String) -> SlotSpec {
            SlotSpec(id: tile.id, label: label, icon: icon)
        }
        switch tile {
        case .slot(let slot):
            return spec(slot, cfg, a)
        case .resolution:
            var s = plain(String(localized: L10n.ringSheetResolution), "aspectratio")
            let live = a.currentMode()
            s.state = sizeName(live.w, live.h)
            return s
        case .refresh:
            var s = plain(String(localized: L10n.ringSheetRefresh), "speedometer")
            s.state = L10n.commonHz(value: String(a.currentMode().hz))
            return s
        case .invertScroll:
            var s = plain(String(localized: L10n.ringSheetInvertScroll), "arrow.up.arrow.down")
            s.enabled = a.pointerGranted()
            s.reason = String(localized: L10n.ringPointerNotAllowed)
            s.on = a.scrollInverted()
            s.state = String(localized: s.on ? L10n.ringScrollInvertOn : L10n.ringScrollInvertOff)
            return s
        case .split:
            return plain(WindowSides.words?.title ?? "", "rectangle.split.2x1")
        case .sendFiles:
            return plain(String(localized: L10n.filesSend), "square.and.arrow.up")
        case .stopSending:
            return plain(String(localized: a.copying() ? L10n.filesStopCopying : L10n.filesStop), "stop.circle")
        }
    }

    func run(_ tile: RingMenu.Tile) {
        switch tile {
        case .slot(let slot): perform(slot, cfg, actions, state)
        case .invertScroll: actions.toggleScrollInversion()
        // The map opens for the ring's opener, which closing forgets.
        case .split: actions.splitScreen?(); state.close()
        case .sendFiles: state.close(); actions.pickFiles()
        case .stopSending: state.close(); actions.stopSending()
        case .resolution, .refresh: break // a press opens their choices
        }
    }

    // MARK: - The mode

    /// The live mode, this session's Native, and the mode a pick changes.
    private var modes: (live: RingNav.Mode, native: RingNav.Mode, from: RingNav.Mode) {
        let m = actions.currentMode()
        let live = RingNav.Mode(width: m.w, height: m.h, hz: m.hz)
        return (live, state.native ?? live, RingNav.origin(live: live, asked: state.asked))
    }

    func choices(_ tile: RingMenu.Tile) -> [SheetChoice] {
        let (live, native, from) = modes
        let all = RingNav.choices(native: native)
        switch tile {
        case .resolution:
            return all.sizes.map { size in
                SheetChoice(
                    label: sizeName(size.width, size.height),
                    on: size == (live.width, live.height),
                    mode: .init(width: size.width, height: size.height, hz: from.hz))
            }
        case .refresh:
            return all.rates.map { hz in
                SheetChoice(
                    label: L10n.commonHz(value: String(hz)), on: hz == live.hz,
                    mode: .init(width: from.width, height: from.height, hz: hz))
            }
        default: return []
        }
    }

    /// Asks the host for `mode`, once. The one it was last asked for, or runs with nothing asked, is
    /// no request.
    func pick(_ mode: RingNav.Mode) {
        let (live, _, from) = modes
        guard mode != from, mode.width > 0, mode.height > 0, mode.hz > 0 else { return }
        state.asked = RingNav.ModeAsk(from: live, to: mode, refusals: actions.modeRefusals())
        actions.requestMode(mode.width, mode.height, mode.hz)
    }

    private func sizeName(_ w: UInt32, _ h: UInt32) -> String {
        if let native = state.native, (w, h) == (native.width, native.height) {
            return L10n.ringSheetNative(width: String(w), height: String(h))
        }
        return RingNav.resolutions.first { ($0.width, $0.height) == (w, h) }?.name ?? "\(w)×\(h)"
    }

    /// What is known of the picture: its size, rate and HDR, then what it takes of the network and
    /// how late it is.
    func picture() -> [String] {
        let mode = actions.currentMode(), now = actions.measured()
        guard mode.w > 0, mode.h > 0 else { return [] }
        let size = RingNav.resolutions.first { ($0.width, $0.height) == (mode.w, mode.h) }?.name
            ?? ((mode.w, mode.h) == (3840, 2160) ? "4K" : "\(mode.w)×\(mode.h)")
        // A whole number from 10 Mbit/s on, which stands still for longer.
        let rate = now.mbits.map { L10n.commonMbits(value: String(format: $0 < 10 ? "%.1f" : "%.0f", $0)) }
        let late = now.latencyMs.map { String(format: "%.0f ms", max($0, 1)) }
        let hz = L10n.commonHz(value: String(mode.hz))
        return [size, hz, now.hdr ? "HDR" : nil, rate, late].compactMap { $0 }
    }
}
#endif
