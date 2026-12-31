// RingNav.step and .fire: the ring's pad navigation and the arm-then-confirm rule, a row each.

import XCTest

@testable import PunktfunkKit

final class RingNavStepTests: XCTestCase {
    private typealias S = RingNav.State
    private typealias Row = RingNav.Row

    /// End stream in slot 0, a dimmed mic in 1, Stats in 2, slot 3 empty, a host reboot in 4.
    private let ring: [Row?] = [
        Row(id: "end_stream", twoPress: true), Row(id: "mic", enabled: false), Row(id: "stats"),
        nil, Row(id: "host:power.reboot", twoPress: true), Row(id: "keyboard"),
    ]
    /// Four tiles across: Stream's five, the last alone in its row; View's three, a dimmed one, then
    /// one with four choices, the third in force; and Host's one, which the host refuses.
    private let menu = RingNav.Menu(
        pages: [
            (.stream, ["end_stream", "linger", "mic", "mute", "files"].map {
                Row(id: $0, twoPress: $0 == "end_stream")
            }),
            (.view, [
                Row(id: "stats", enabled: false), Row(id: "resolution", choices: 4, current: 2),
                Row(id: "refresh", choices: 2),
            ]),
            (.host, [Row(id: "host:power.sleep", enabled: false)]),
        ], across: 4)

    private func step(_ s: S, _ e: RingNav) -> RingNav.Step {
        RingNav.step(state: s, event: e, rows: ring, menu: menu)
    }

    /// The menu on `tab` with the pad on tile `id`.
    private func on(_ id: String, _ tab: RingMenu.Tab = .stream) -> S {
        S(sheet: true, tab: tab, cursor: .tile(id))
    }

    /// The D-pad steps disc by disc and wraps; from the centre Right lands on 12 o'clock, Left
    /// on 10. Up and Down jump to 12 and 6, Y back to the centre.
    func testTheDpadStepsTheHighlight() {
        let cases: [(Int?, RingNav, Int)] = [
            (nil, .right, 0), (6, .right, 0), (0, .right, 1), (5, .right, 0),
            (nil, .left, 5), (6, .left, 5), (0, .left, 5), (3, .left, 2),
            (4, .up, 0), (1, .down, 3), (2, .centre, 6), (nil, .centre, 6),
        ]
        for (from, e, to) in cases {
            let r = step(S(highlight: from), e)
            XCTAssertEqual(r.state.highlight, to, "\(String(describing: from)) \(e)")
            XCTAssertEqual(r.effects, [.haptic(.press)])
        }
    }

    /// The stick aims: its sector is the highlight and neutral the centre; a sector it already
    /// holds does nothing.
    func testTheStickAimsTheHighlight() {
        XCTAssertEqual(step(S(), .sector(2)).state.highlight, 2)
        XCTAssertEqual(step(S(), .sector(2)).effects, [.haptic(.press)])
        XCTAssertEqual(step(S(highlight: 2), .sector(nil)).state.highlight, 6)
        XCTAssertEqual(step(S(), .sector(nil)).state.highlight, 6)
        XCTAssertEqual(step(S(highlight: 2), .sector(2)).effects, [])
        XCTAssertEqual(step(S(highlight: 6), .sector(nil)).effects, [])
        XCTAssertEqual(step(S(), .swipe(2)).state.highlight, 2)
    }

    /// A at the centre opens the menu on Stream's first tile; B closes the ring and forgets the
    /// highlight and the armed slot. The shoulders and X do nothing on the ring.
    func testTheCentreOpensTheMenuAndBackCloses() {
        let open = step(S(highlight: 6), .confirm)
        XCTAssertEqual(open.state, S(highlight: 6, sheet: true, cursor: .tile("end_stream")))
        XCTAssertEqual(open.effects, [.haptic(.press)])
        XCTAssertEqual(step(S(), .confirm).state.sheet, true)
        let back = step(S(highlight: 2, armed: "end_stream"), .back)
        XCTAssertEqual(back.state, S())
        XCTAssertEqual(back.effects, [.close])
        for idle in [RingNav.previousTab, .nextTab, .tertiary] {
            XCTAssertEqual(step(S(highlight: 2), idle).state, S(highlight: 2))
            XCTAssertEqual(step(S(highlight: 2), idle).effects, [])
        }
    }

    /// A on an empty slot refuses; on a slot it fires through the arm-then-confirm rule.
    func testConfirmFiresTheHighlight() {
        XCTAssertEqual(step(S(highlight: 3), .confirm).effects, [.haptic(.refuse)])
        XCTAssertEqual(step(S(highlight: 2), .confirm).effects, [.haptic(.press), .fire(2)])
        XCTAssertEqual(step(S(highlight: 0), .confirm).effects, [.haptic(.warn), .ask(0)])
    }

    /// A dimmed slot refuses, says why and disarms; a destructive one arms on its first press,
    /// fires on the second, and a press on another destructive slot arms that one instead.
    func testTheArmThenConfirmRule() {
        let refused = RingNav.fire(state: S(armed: "end_stream"), slot: 1, rows: ring)
        XCTAssertNil(refused.state.armed)
        XCTAssertEqual(refused.effects, [.haptic(.refuse), .explain(1)])

        let armed = RingNav.fire(state: S(), slot: 0, rows: ring)
        XCTAssertEqual(armed.state.armed, "end_stream")
        XCTAssertEqual(armed.effects, [.haptic(.warn), .ask(0)])

        let fired = RingNav.fire(state: armed.state, slot: 0, rows: ring)
        XCTAssertNil(fired.state.armed)
        XCTAssertEqual(fired.effects, [.haptic(.press), .fire(0)])

        let other = RingNav.fire(state: armed.state, slot: 4, rows: ring)
        XCTAssertEqual(other.state.armed, "host:power.reboot")
        XCTAssertEqual(other.effects, [.haptic(.warn), .ask(4)])

        let plain = RingNav.fire(state: armed.state, slot: 2, rows: ring)
        XCTAssertNil(plain.state.armed)
        XCTAssertEqual(plain.effects, [.haptic(.press), .fire(2)])

        XCTAssertEqual(RingNav.fire(state: S(), slot: 3, rows: ring).effects, [])
    }

    /// The D-pad goes from tile to tile and stops at the edges. Down over a short last row goes to
    /// its last tile, and Up from the top row to the tabs.
    func testTheDpadWalksTheTiles() {
        let moves: [(String, RingNav, RingNav.Cursor)] = [
            ("end_stream", .right, .tile("linger")), ("mute", .left, .tile("mic")),
            ("mute", .down, .tile("files")), ("files", .up, .tile("end_stream")),
            ("mic", .up, .tabs),
        ]
        for (from, e, to) in moves {
            let r = step(on(from), e)
            XCTAssertEqual(r.state.cursor, to, "\(from) \(e)")
            XCTAssertEqual(r.effects, [.haptic(.press)])
        }
        for (at, e) in [("end_stream", RingNav.left), ("mute", .right), ("files", .down), ("files", .right)] {
            let r = step(on(at), e)
            XCTAssertEqual(r.state, on(at), "\(at) \(e)")
            XCTAssertEqual(r.effects, [])
        }
        // Y and X are the ring's and the map's.
        XCTAssertEqual(step(on("mic"), .centre).effects, [])
        XCTAssertEqual(step(on("mic"), .tertiary).effects, [])
    }

    /// The cursor stays on its tile when another comes or goes before it, and starts over when its
    /// own is gone. A menu that a finger opened marks none until the first press, which moves nothing.
    func testTheCursorGoesByTheTile() {
        var shorter = menu
        shorter.pages[0].tiles.remove(at: 1)
        let right = RingNav.step(state: on("mic"), event: .right, rows: ring, menu: shorter)
        XCTAssertEqual(right.state.cursor, .tile("mute"))
        let gone = RingNav.step(state: on("linger"), event: .right, rows: ring, menu: shorter)
        XCTAssertEqual(gone.state.cursor, .tile("end_stream"))
        let first = step(S(sheet: true), .confirm)
        XCTAssertEqual(first.state.cursor, .tile("end_stream"))
        XCTAssertNil(first.state.armed)
        // A tab that went, as the host's does with its actions, gives way to the first.
        let lost = step(on("x", .keys), .down)
        XCTAssertEqual(lost.state, on("end_stream"))
    }

    /// The shoulders turn the tabs round and round and land on the first tile that takes a press, or
    /// on the strip where none does. On the strip Left and Right turn them and stay there. A turn
    /// disarms.
    func testTheTabsTurn() {
        var armed = on("end_stream")
        armed.armed = "end_stream"
        XCTAssertEqual(step(armed, .nextTab).state, on("resolution", .view))
        let last = step(on("end_stream"), .previousTab).state
        XCTAssertEqual(last, S(sheet: true, tab: .host, cursor: .tabs))
        XCTAssertEqual(step(last, .nextTab).state, on("end_stream"))
        XCTAssertEqual(step(last, .right).state, S(sheet: true, cursor: .tabs))
        XCTAssertEqual(step(last, .left).state, S(sheet: true, tab: .view, cursor: .tabs))
        XCTAssertEqual(step(last, .up).effects, [])
        let strip = S(sheet: true, tab: .view, cursor: .tabs)
        XCTAssertEqual(step(strip, .down).state, on("resolution", .view))
        XCTAssertEqual(step(strip, .confirm).state, on("resolution", .view))
    }

    /// A runs a tile by the arm-then-confirm rule, a dimmed one says why, and B leaves the menu for
    /// the ring.
    func testConfirmRunsATile() {
        XCTAssertEqual(step(on("mic"), .confirm).effects, [.haptic(.press), .fire(2)])
        XCTAssertEqual(step(on("stats", .view), .confirm).effects, [.haptic(.refuse), .explain(0)])
        let armed = step(on("end_stream"), .confirm)
        XCTAssertEqual(armed.effects, [.haptic(.warn), .ask(0)])
        XCTAssertEqual(step(armed.state, .confirm).effects, [.haptic(.press), .fire(0)])
        var s = on("mic")
        s.highlight = 6
        XCTAssertEqual(step(s, .back).state, S(highlight: 6))
        XCTAssertEqual(step(s, .back).effects, [.haptic(.press)])
    }

    /// A tile with choices opens them on the one in force. They take every press until A picks one
    /// or B leaves them; the menu stays.
    func testChoicesTakeEveryPress() {
        let tile = on("resolution", .view)
        var open = tile
        (open.opened, open.choice) = ("resolution", 2)
        XCTAssertEqual(step(tile, .confirm).state, open)
        XCTAssertEqual(step(tile, .confirm).effects, [.haptic(.press)])
        XCTAssertEqual(step(open, .up).state.choice, 1)
        let end = step(open, .down).state
        XCTAssertEqual(end.choice, 3)
        XCTAssertEqual(step(end, .down).state.choice, 3)
        XCTAssertEqual(step(end, .down).effects, [])
        for other in [RingNav.left, .right, .nextTab, .previousTab] {
            XCTAssertEqual(step(open, other).state, open)
            XCTAssertEqual(step(open, other).effects, [])
        }
        let picked = step(end, .confirm)
        XCTAssertEqual(picked.effects, [.haptic(.press), .choose(1, 3)])
        XCTAssertNil(picked.state.opened)
        XCTAssertTrue(picked.state.sheet)
        XCTAssertNil(step(open, .back).state.opened)
        XCTAssertTrue(step(open, .back).state.sheet)
    }

    /// One push of the stick is one move: a second sector of the same direction moves nothing, and
    /// neutral lets it move again. Each step of a swipe is a move.
    func testAPushOfTheStickIsOneMove() {
        let right = step(on("end_stream"), .sector(1))
        XCTAssertEqual(right.state.cursor, .tile("linger"))
        let rolled = step(right.state, .sector(2))
        XCTAssertEqual(rolled.state, right.state)
        XCTAssertEqual(rolled.effects, [])
        XCTAssertEqual(step(rolled.state, .sector(3)).state.cursor, .tile("files"))
        let again = step(step(rolled.state, .sector(nil)).state, .sector(2))
        XCTAssertEqual(again.state.cursor, .tile("mic"))
        XCTAssertEqual(step(on("mic"), .sector(4)).state.cursor, .tile("linger"))
        XCTAssertEqual(step(on("mic"), .sector(0)).state.cursor, .tabs)

        let swiped = step(step(on("end_stream"), .swipe(2)).state, .swipe(2))
        XCTAssertEqual(swiped.state, on("mic"))
        XCTAssertEqual(step(on("mic"), .swipe(nil)).effects, [])
    }
}
