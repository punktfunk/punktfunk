// Where a controller's press goes, as the captures and the consoles ask `PadSides`: forwarded to
// its side's host, a menu move, its side's ring, a wake, or nothing in a parked window. The table
// of today's one side runs alone, beside a side on the console and beside a side that streams,
// as pf-client-core's `route.rs` tables do.

import XCTest

@testable import PunktfunkKit

final class PadSidesTests: XCTestCase {
    private enum Heard: Equatable { case forwarded, ring, wakes, menu }

    /// What a side shows. `launch` is a stream with its console still up over it.
    private enum Shows: Equatable { case console, stream, ring, launch }

    private enum Name: Hashable { case a, b, x }

    /// What each side does with one press: a capture whose window is in front takes the
    /// controllers on its side (`GamepadCapture.mine`, `parked`), waking a resting one and
    /// handing a numbered one to the host, or to its open ring or launch hold; a console reads
    /// what `menuReads` gives it (`GamepadMenuInput.livePads`).
    private static func press(
        _ pad: Int32, resting: Bool, _ s: PadSides, _ shows: [UUID: Shows]
    ) -> [UUID: Heard] {
        var heard: [UUID: Heard] = [:]
        for (side, show) in shows {
            if show != .console, s.on(pad, side), !s.parked(side) {
                heard[side] = resting ? .wakes : show == .stream ? .forwarded : .ring
            }
            if show == .console || show == .launch, s.menuReads(pad, side: side) {
                heard[side] = .menu
            }
        }
        return heard
    }

    private struct Row {
        let name: String
        /// Side A, in window 1.
        let a: Shows
        /// Side B, the one side of window 2, when there is one.
        var b: Shows?
        /// Window 2 is in front, else window 1.
        var bFront = false
        var resting = false
        let heard: [Name: Heard]
    }

    /// Today: one side per window.
    private static let rows: [Row] = [
        Row(name: "a console reads a controller", a: .console, heard: [.a: .menu]),
        Row(name: "a console reads a resting controller, and the press wakes it", a: .console,
            resting: true, heard: [.a: .menu]),
        Row(name: "a stream forwards a controller", a: .stream, heard: [.a: .forwarded]),
        Row(name: "a stream wakes a resting controller", a: .stream, resting: true, heard: [.a: .wakes]),
        Row(name: "an open ring takes the press", a: .ring, heard: [.a: .ring]),
        Row(name: "a resting controller wakes under an open ring", a: .ring, resting: true,
            heard: [.a: .wakes]),
        Row(name: "a launch hold hears its stream's controller as a ring does", a: .launch,
            heard: [.a: .ring]),
        Row(name: "a parked window's stream hears nothing", a: .stream, b: .console, bFront: true,
            heard: [.b: .menu]),
        Row(name: "a parked window's stream wakes nothing", a: .stream, b: .console, bFront: true,
            resting: true, heard: [.b: .menu]),
        Row(name: "a stream in front holds the controller from every console", a: .console,
            b: .stream, bFront: true, heard: [.b: .forwarded]),
        Row(name: "a parked window's console reads what no stream holds", a: .console, b: .console,
            bFront: true, heard: [.a: .menu, .b: .menu]),
        Row(name: "of two streams only the front one forwards", a: .stream, b: .stream, bFront: true,
            heard: [.b: .forwarded]),
        Row(name: "a stream in front parks the other window", a: .stream, b: .stream,
            heard: [.a: .forwarded]),
    ]

    private let pad: Int32 = 7
    /// A second controller, on side X when there is one.
    private let other: Int32 = 8

    /// `row` laid out, with side X beside A in window 1 when `beside` is set: then the press's
    /// controller is on A and `other` on X.
    private func layout(_ row: Row, beside: Shows?) -> (PadSides, [UUID: Shows], [UUID: Name]) {
        let (a, b, x, w1, w2) = (UUID(), UUID(), UUID(), UUID(), UUID())
        var shows: [UUID: Shows] = [a: row.a]
        var names: [UUID: Name] = [a: .a]
        var s = PadSides()
        if let beside {
            s.place(w1, .init(sides: [a, x], pads: [pad: a, other: x], rest: nil))
            shows[x] = beside
            names[x] = .x
        } else {
            s.place(w1, .one(a))
        }
        if let show = row.b {
            s.place(w2, .one(b))
            shows[b] = show
            names[b] = .b
        }
        for (side, show) in shows where show != .console { s.streamStarts(side) }
        s.bringToFront(row.bFront ? w2 : w1)
        return (s, shows, names)
    }

    private func named(_ heard: [UUID: Heard], _ names: [UUID: Name]) -> [Name: Heard] {
        Dictionary(uniqueKeysWithValues: heard.map { (names[$0.key]!, $0.value) })
    }

    func testEachRowAloneBesideAConsoleAndBesideAStream() {
        for row in Self.rows {
            for beside in [nil, Shows.console, .stream] {
                let (s, shows, names) = layout(row, beside: beside)
                let label = "\(row.name), beside \(beside.map { "\($0)" } ?? "nothing")"
                XCTAssertEqual(named(Self.press(pad, resting: row.resting, s, shows), names),
                               row.heard, label)
                guard let beside else { continue }
                let theirs = named(Self.press(other, resting: false, s, shows), names)
                XCTAssertNil(theirs[.a], "\(label): side X's controller reached A")
                if !row.bFront {
                    XCTAssertEqual(theirs, [.x: beside == .console ? .menu : .forwarded], label)
                }
            }
        }
    }

    /// During a split a controller the window has not placed steers no side; a prompt that
    /// names no side reads it.
    func testAnUnplacedControllerSteersNoSideDuringASplit() {
        let (a, x, w) = (UUID(), UUID(), UUID())
        var s = PadSides()
        s.place(w, .init(sides: [a, x], pads: [pad: a], rest: nil))
        s.streamStarts(x)
        XCTAssertTrue(Self.press(other, resting: false, s, [a: .console, x: .stream]).isEmpty)
        XCTAssertTrue(s.menuReads(other, side: nil))
        XCTAssertFalse(s.newcomersLand(on: a))
        XCTAssertTrue(s.split)
    }

    /// During a split a press that no stream holds is no game's: on a side with its console up,
    /// or on no side yet. Without a split no press says so.
    func testAPressOffEveryStreamIsNoGamesDuringASplit() {
        let (a, x, w) = (UUID(), UUID(), UUID())
        var s = PadSides()
        s.place(w, .one(a))
        XCTAssertFalse(s.outOfGame(pad), "one side never says so")
        s.place(w, .init(sides: [a, x], pads: [pad: a, 9: x], rest: nil))
        s.streamStarts(a)
        XCTAssertFalse(s.outOfGame(pad), "its side streams")
        XCTAssertTrue(s.outOfGame(9), "its side shows the console")
        XCTAssertTrue(s.outOfGame(other), "it has no side yet")
    }

    /// A controller the window moves from A to X is heard on X alone from then on.
    func testAControllerThatChangesSideIsHeardOnItsNewSide() {
        let (a, x, w) = (UUID(), UUID(), UUID())
        var s = PadSides()
        s.place(w, .init(sides: [a, x], pads: [pad: a], rest: nil))
        s.streamStarts(a)
        s.streamStarts(x)
        XCTAssertEqual(Self.press(pad, resting: false, s, [a: .stream, x: .stream]), [a: .forwarded])
        s.place(w, .init(sides: [a, x], pads: [pad: x], rest: nil))
        XCTAssertEqual(Self.press(pad, resting: false, s, [a: .stream, x: .stream]), [x: .forwarded])
        XCTAssertFalse(s.on(pad, a))
    }

    /// A stream whose window placed nothing yet gets a window of its own, which the window's
    /// own placing replaces. Nothing is in front before a window or a stream says so.
    func testAStreamWithNoWindowStillTakesItsControllers() {
        let (a, w) = (UUID(), UUID())
        var s = PadSides()
        XCTAssertTrue(s.parked(a))
        XCTAssertTrue(s.menuReads(pad, side: a))
        s.streamStarts(a)
        XCTAssertFalse(s.parked(a))
        XCTAssertEqual(s.stream(holding: pad), a)
        s.place(w, .one(a))
        XCTAssertEqual(s.windows.count, 1)
        XCTAssertEqual(s.window(of: a), w)
        XCTAssertFalse(s.parked(a), "the front moved to the window that placed the side")
        XCTAssertFalse(s.split)
        XCTAssertTrue(s.newcomersLand(on: a))
        s.streamEnds(a)
        XCTAssertNil(s.stream(holding: pad))
        XCTAssertTrue(s.menuReads(pad, side: a))
    }

    /// A stream's held controllers are its own only beside streams on its split window: two
    /// windows of one side each share every controller, so an ending stream keeps the other's
    /// holds.
    func testHoldsAreOwnOnlyInsideASplitWindow() {
        let (a, b, x, w1, w2) = (UUID(), UUID(), UUID(), UUID(), UUID())
        var s = PadSides()
        s.place(w1, .one(a))
        s.place(w2, .one(b))
        s.streamStarts(a)
        s.streamStarts(b)
        s.streamEnds(a)
        XCTAssertFalse(s.holdsOwn(a), "another window's stream shares every controller")
        s.place(w1, .init(sides: [a, x], rest: nil))
        s.streamStarts(x)
        XCTAssertFalse(s.holdsOwn(a), "a stream in another window still runs")
        s.streamEnds(b)
        XCTAssertTrue(s.holdsOwn(a))
    }

    /// A closed window leaves nothing behind, and no controller follows it.
    func testAClosedWindowGoes() {
        let (a, b, w1, w2) = (UUID(), UUID(), UUID(), UUID())
        var s = PadSides()
        s.place(w1, .one(a))
        s.place(w2, .one(b))
        s.bringToFront(w1)
        s.remove(w1)
        XCTAssertEqual(s.windows.count, 1)
        XCTAssertNil(s.front)
        XCTAssertTrue(s.parked(b))
        s.bringToFront(w2)
        XCTAssertFalse(s.parked(b))
    }

    /// A stream that starts in window 2 takes the controllers from window 1, which stays key. Once
    /// window 2 closes they are window 1's again, unless that has closed too.
    func testAClosedWindowGivesTheControllersBackToTheKeyWindow() {
        let (a, b, w1, w2) = (UUID(), UUID(), UUID(), UUID())
        var s = PadSides()
        s.place(w1, .one(a))
        s.place(w2, .one(b))
        s.streamStarts(a)
        s.bringToFront(w1)
        s.streamStarts(b)
        XCTAssertTrue(s.parked(a))
        var both = s
        s.streamEnds(b)
        s.remove(w2)
        XCTAssertFalse(s.parked(a))
        both.remove(w1)
        both.remove(w2)
        XCTAssertNil(both.front)
    }

    /// Only the front window offers the compact map, and never for a controller another
    /// window placed on a side.
    func testOnlyTheFrontWindowOffersTheCompactMap() {
        let (w1, w2) = (UUID(), UUID())
        let (a1, a2, b) = (UUID(), UUID(), UUID())
        var s = PadSides()
        s.place(w1, PadSides.Window(sides: [a1, a2], pads: [1: a1], rest: nil))
        s.place(w2, PadSides.Window(sides: [b], pads: [7: b], rest: b))
        s.bringToFront(w1)
        let rows: [(String, UUID, [Int32])] = [
            ("the front window offers it", w1, [5]),
            ("a window not in front offers none", w2, []),
        ]
        for (name, window, want) in rows {
            XCTAssertEqual(s.sideless([5, 7], in: window), want, name)
        }
        s.bringToFront(w2)
        XCTAssertEqual(s.sideless([5], in: w1), [], "the front moved away")
    }
}
