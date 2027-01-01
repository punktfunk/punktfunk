// What a pad or remote press does to the quick-action ring (design/touch-client-overlay.md
// §2.6) and to the menu over it: the highlight, the menu's tab and tile, and the armed slot it
// leaves, and what the overlay performs. Pure, so `swift test` checks it (`RingNavStepTests`);
// `RingOverlay` applies it.

extension RingNav {
    /// Where the pad stands in the menu. A tile goes by its id: one that comes or goes beside it
    /// moves the tiles, never the cursor.
    public enum Cursor: Equatable, Sendable {
        case tabs
        case tile(String)
    }

    /// Where the pad stands: the ring's highlight (a slot 0…5, 6 the centre, nil until a pad
    /// moves it), the slot awaiting its second press, and the menu's part.
    public struct State: Equatable, Sendable {
        public var highlight: Int?
        public var armed: String?
        /// The menu is up.
        public var sheet: Bool
        public var tab: RingMenu.Tab
        /// Nil until a pad moves it, and after a finger or a mouse.
        public var cursor: Cursor?
        /// The tile whose choices are up, and the choice the pad is on.
        public var opened: String?
        public var choice: Int
        /// The direction the stick is held in, which moved the cursor once already.
        public var held: RingNav?

        public init(
            highlight: Int? = nil, armed: String? = nil, sheet: Bool = false,
            tab: RingMenu.Tab = .stream, cursor: Cursor? = nil, opened: String? = nil,
            choice: Int = 0, held: RingNav? = nil
        ) {
            self.highlight = highlight
            self.armed = armed
            self.sheet = sheet
            self.tab = tab
            self.cursor = cursor
            self.opened = opened
            self.choice = choice
            self.held = held
        }
    }

    /// What a ring slot or a tile offers a press.
    public struct Row: Equatable, Sendable {
        /// The slot's id, the one `State.armed` names.
        public var id: String
        public var enabled: Bool
        /// Destructive: the first press arms it, the second fires.
        public var twoPress: Bool
        /// How many choices a press opens, 0 for none, and which of them is the one in force.
        public var choices: Int
        public var current: Int

        public init(
            id: String = "", enabled: Bool = true, twoPress: Bool = false, choices: Int = 0,
            current: Int = 0
        ) {
            self.id = id
            self.enabled = enabled
            self.twoPress = twoPress
            self.choices = choices
            self.current = current
        }
    }

    /// The menu as a press meets it: its tabs with their tiles, and how many tiles stand side by
    /// side.
    public struct Menu: Sendable {
        public var pages: [(tab: RingMenu.Tab, tiles: [Row])]
        public var across: Int

        public init(pages: [(tab: RingMenu.Tab, tiles: [Row])], across: Int) {
            self.pages = pages
            self.across = max(across, 1)
        }

        /// `tab`, or the first one where `tab` is not shown any more.
        public func page(_ tab: RingMenu.Tab) -> Int {
            pages.firstIndex { $0.tab == tab } ?? 0
        }
    }

    public enum Haptic: Sendable {
        case press, refuse, warn
    }

    /// What the overlay does after a step, in order. `k` is a ring slot, or with the menu up a
    /// tile of the tab the step leaves.
    public enum Effect: Equatable, Sendable {
        case haptic(Haptic)
        /// Say why `k` is dimmed.
        case explain(Int)
        /// Ask for `k`'s second press.
        case ask(Int)
        /// Run `k`.
        case fire(Int)
        /// Take choice `i` of tile `k`.
        case choose(Int, Int)
        case close
    }

    public typealias Step = (state: State, effects: [Effect])

    /// One press. On the ring, whose six slots are `rows` (nil for an empty one), the stick aims
    /// (its sector is the highlight, neutral the centre) and the D-pad steps: Right clockwise, Left
    /// anticlockwise, Up to 12 o'clock, Down to 6. Y returns to the centre, A fires the highlight
    /// (the centre opens the menu) and B closes.
    public static func step(state: State, event: RingNav, rows: [Row?], menu: Menu) -> Step {
        var s = state
        if s.sheet { return menuStep(s, event, menu) }
        let h = s.highlight ?? 6
        switch event {
        // The weapon-wheel idiom: the thumb's sector is the slot, neutral is the centre.
        case .sector(let k), .swipe(let k):
            let next = k ?? 6
            guard s.highlight != next else { return (s, []) }
            s.highlight = next
        case .right: s.highlight = h >= 6 ? 0 : (h + 1) % 6
        case .left: s.highlight = h >= 6 ? 5 : (h + 5) % 6
        case .up: s.highlight = 0
        case .down: s.highlight = 3
        case .centre: s.highlight = 6
        case .tertiary, .previousTab, .nextTab: return (s, [])
        case .confirm:
            guard h < 6 else {
                s.sheet = true
                land(&s, menu)
                return (s, [.haptic(.press)])
            }
            guard row(rows, h) != nil else { return (s, [.haptic(.refuse)]) }
            return fire(state: s, slot: h, rows: rows)
        case .back:
            return (State(), [.close])
        }
        return (s, [.haptic(.press)])
    }

    /// One press in the menu. The D-pad and the stick go from tile to tile, Up from the top row to
    /// the tabs, where Left and Right turn to another; the shoulders do that from anywhere. A
    /// presses a tile, B leaves its choices, then the menu. Choices take every press while they
    /// are up.
    private static func menuStep(_ state: State, _ event: RingNav, _ menu: Menu) -> Step {
        var s = state
        switch event {
        // One push of the stick is one move, however many sectors of a direction it crosses.
        case .sector(let k):
            let turn = k.map(direction)
            guard turn != s.held else { return (s, []) }
            s.held = turn
            return turn.map { menuStep(s, $0, menu) } ?? (s, [])
        case .swipe(let k):
            return k.map { menuStep(s, direction($0), menu) } ?? (s, [])
        default: break
        }
        guard !menu.pages.isEmpty else { return (s, []) }
        let page = menu.page(s.tab)
        let tiles = menu.pages[page].tiles
        s.tab = menu.pages[page].tab
        if let k = tiles.firstIndex(where: { $0.id == s.opened && $0.choices > 0 }) {
            switch event {
            case .up: s.choice = max(s.choice - 1, 0)
            case .down: s.choice = min(s.choice + 1, tiles[k].choices - 1)
            case .confirm: return choose(state: s, tile: k, s.choice)
            case .back:
                s.opened = nil
                return (s, [.haptic(.press)])
            default: return (s, [])
            }
            return (s, s.choice == state.choice ? [] : [.haptic(.press)])
        }
        s.opened = nil
        var at: Int?
        if case .tile(let id) = s.cursor { at = tiles.firstIndex { $0.id == id } }
        let strip = s.cursor == .tabs
        switch event {
        case .back:
            return (State(highlight: s.highlight), [.haptic(.press)])
        case .previousTab, .nextTab:
            let n = menu.pages.count
            s = show(state: s, tab: menu.pages[(page + (event == .nextTab ? 1 : n - 1)) % n].tab)
            land(&s, menu)
        case .left where strip, .right where strip:
            let n = menu.pages.count
            s = show(state: s, tab: menu.pages[(page + (event == .right ? 1 : n - 1)) % n].tab)
            s.cursor = .tabs
        case .up where strip, .centre, .tertiary:
            return (s, [])
        case .confirm:
            if let at { return press(state: s, tile: at, rows: tiles) }
            land(&s, menu)
        case .up, .down, .left, .right:
            guard let at else {
                land(&s, menu)
                break
            }
            let to = next(at, event, count: tiles.count, across: menu.across)
            s.cursor = to.map { .tile(tiles[$0].id) } ?? .tabs
            guard s.cursor != state.cursor else { return (s, []) }
        case .sector, .swipe: break
        }
        return (s, [.haptic(.press)])
    }

    /// The tile a direction leads to from tile `i`; nil is the strip over the top row. Down from the
    /// row over a short last one goes to its last tile.
    private static func next(_ i: Int, _ way: RingNav, count n: Int, across: Int) -> Int? {
        switch way {
        case .up: return i >= across ? i - across : nil
        case .down: return i / across < (n - 1) / across ? min(i + across, n - 1) : i
        case .left: return i % across > 0 ? i - 1 : i
        default: return i % across < across - 1 ? min(i + 1, n - 1) : i
        }
    }

    /// The menu on `tab`, with nothing marked, open or armed.
    public static func show(state: State, tab: RingMenu.Tab) -> State {
        State(highlight: state.highlight, sheet: true, tab: tab, held: state.held)
    }

    /// The first tile that takes a press, or the strip where none does.
    private static func land(_ s: inout State, _ menu: Menu) {
        guard !menu.pages.isEmpty else { return }
        let first = menu.pages[menu.page(s.tab)].tiles.first(where: \.enabled)
        s.cursor = first.map { .tile($0.id) } ?? .tabs
    }

    /// A press on tile `k`, from the pad or a finger: one with choices opens them, on the one in
    /// force; any other fires as a slot does.
    public static func press(state: State, tile k: Int, rows: [Row?]) -> Step {
        guard let r = row(rows, k), r.enabled, r.choices > 0 else {
            return fire(state: state, slot: k, rows: rows)
        }
        var s = state
        s.armed = nil
        s.opened = r.id
        s.choice = min(max(r.current, 0), r.choices - 1)
        return (s, [.haptic(.press)])
    }

    /// Takes choice `i` of tile `k`, and closes the choices.
    public static func choose(state: State, tile k: Int, _ i: Int) -> Step {
        var s = state
        s.opened = nil
        return (s, [.haptic(.press), .choose(k, i)])
    }

    /// A press on ring slot `k`, from the pad or a finger: a dimmed slot refuses and says why, a
    /// destructive one arms on its first press and asks again, anything else runs.
    public static func fire(state: State, slot k: Int, rows: [Row?]) -> Step {
        var s = state
        guard let r = row(rows, k) else { return (s, []) }
        guard r.enabled else {
            s.armed = nil
            return (s, [.haptic(.refuse), .explain(k)])
        }
        if r.twoPress, s.armed != r.id {
            s.armed = r.id
            return (s, [.haptic(.warn), .ask(k)])
        }
        s.armed = nil
        return (s, [.haptic(.press), .fire(k)])
    }

    /// A 60° sector as one of the menu's four directions.
    private static func direction(_ k: Int) -> RingNav {
        k == 0 ? .up : k == 3 ? .down : k < 3 ? .right : .left
    }

    private static func row(_ rows: [Row?], _ i: Int) -> Row? {
        rows.indices.contains(i) ? rows[i] : nil
    }
}
