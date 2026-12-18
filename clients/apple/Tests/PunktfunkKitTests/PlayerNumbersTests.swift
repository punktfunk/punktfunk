// Player numbers as the Apple pad stack uses them: the wire index a controller plays on, the
// held pad a dropped player leaves on the host, the menu input every controller merges into, and
// the retired "Use controller" pin. The rules are the process's one Rust table, reached through
// `punktfunk_players_step`; no test opens a directory, so nothing is saved. Each test uses its
// own handles and keys, and leaves no controller and no stream behind.

import XCTest

@testable import PunktfunkKit

@MainActor
final class PlayerNumbersTests: XCTestCase {
    @discardableResult
    private func send(_ event: [String: Any]) throws -> PlayerBoard {
        try XCTUnwrap(PlayerBoard.step(event))
    }

    @discardableResult
    private func connect(_ pad: Int32, _ key: String) throws -> PlayerBoard {
        try send(["event": "connected", "pad": pad, "key": key, "name": key])
    }

    private func leave(_ pads: [Int32]) throws {
        for pad in pads {
            try send(["event": "forget", "pad": pad])
            try send(["event": "gone", "pad": pad])
        }
        try send(["event": "playing", "on": false])
    }

    func testTheArrivalWordCarriesThePlacedMark() {
        XCTAssertEqual(GamepadWire.arrival(index: 2, placed: false), 2)
        XCTAssertEqual(GamepadWire.arrival(index: 2, placed: true), 2 | 1 << 10)
    }

    /// A controller plays on its number minus one, and a step that swaps two numbers swaps
    /// their indices and places both.
    func testAControllerPlaysOnItsNumber() throws {
        try connect(9101, "index|A")
        let b = try connect(9102, "index|B")
        XCTAssertEqual(b.index(9101), 0)
        XCTAssertEqual(b.index(9102), 1)
        XCTAssertFalse(b.placed(0))

        let stepped = try send(["event": "step", "pad": 9102, "to": 1])
        XCTAssertEqual(stepped.index(9102), 0)
        XCTAssertEqual(stepped.index(9101), 1)
        XCTAssertTrue(stepped.placed(0) && stepped.placed(1))
        XCTAssertEqual(stepped.card(9102)?.id, "9102")
        try leave([9101, 9102])
    }

    /// With two playing, a dropped player's pad stays on the host. A spare takes the number and
    /// declares the kind the host built there. The stream's end removes the next hold.
    func testAHeldNumberIsResumedAsTheKindTheHostBuilt() throws {
        try connect(9201, "hold|A")
        try connect(9202, "hold|B")
        try send(["event": "playing", "on": true])
        try send(["event": "pressed", "pad": 9201])
        try send(["event": "pressed", "pad": 9202])

        let dropped = try send(["event": "gone", "pad": 9202])
        XCTAssertTrue(dropped.removed.isEmpty)
        XCTAssertTrue(dropped.holds(1))
        XCTAssertEqual(dropped.controllers.first { $0.pad == nil }?.id, "held:2")
        var held = HeldPads()
        XCTAssertFalse(held.keep(1, kind: .dualSense, leaves: false, board: dropped),
                       "a slot closed to reopen is not held")
        XCTAssertTrue(held.keep(1, kind: .dualSense, leaves: true, board: dropped))

        let spare = try connect(9203, "hold|Spare")
        XCTAssertEqual(spare.index(9203), 1)
        XCTAssertEqual(held.ended(spare), [])
        XCTAssertEqual(held.resume(1, detected: .xbox360), .dualSense)
        XCTAssertEqual(held.resume(1, detected: .xbox360), .xbox360, "a resume is used once")

        let again = try send(["event": "gone", "pad": 9203])
        XCTAssertTrue(again.holds(1), "the spare played, so it is held too")
        XCTAssertTrue(held.keep(1, kind: .dualSense, leaves: true, board: again))
        let ended = try send(["event": "playing", "on": false])
        XCTAssertEqual(ended.removed, [2])
        XCTAssertEqual(held.ended(ended), [1])
        XCTAssertTrue(held.endAll().isEmpty)
        try leave([9201])
    }

    /// A lone player's drop leaves the host at once, so a single-player game pauses.
    func testALonePlayerIsRemovedAtOnce() throws {
        try connect(9301, "lone|A")
        try send(["event": "playing", "on": true])
        try send(["event": "pressed", "pad": 9301])
        let gone = try send(["event": "gone", "pad": 9301])
        XCTAssertEqual(gone.removed, [1])
        var held = HeldPads()
        XCTAssertFalse(held.keep(0, kind: .xbox360, leaves: true, board: gone))
        try leave([])
    }

    /// A held index another pad took, such as the passthrough, owes neither a remove nor a resume.
    func testAHeldIndexTakenElsewhereIsLetGo() throws {
        let holding = try XCTUnwrap(PlayerBoard.parse("""
            {"controllers": [{"pad": null, "id": "held:1", "name": "A", "number": 1, "placed": false,
              "held": 300, "acting": false, "awaits": false, "colour": null}],
             "removed": [], "waits_on": null, "board": true}
            """))
        var held = HeldPads()
        XCTAssertTrue(held.keep(0, kind: .dualShock4, leaves: true, board: holding))
        XCTAssertEqual(held.settle(.empty, sides: PadSides(), side: UUID()), [])
        XCTAssertTrue(held.kinds.isEmpty)
    }

    /// During a split a controller back on its held number keeps the hold until it has a side.
    /// On the side that holds it, it resumes there; on another side this host removes the pad.
    func testAReturningControllerWithNoSideKeepsItsHold() throws {
        let (a, b) = (UUID(), UUID())
        try connect(9801, "back|A")
        try connect(9802, "back|B")
        try send(["event": "split", "on": true])
        try send(["event": "playing", "on": true])
        try send(["event": "pressed", "pad": 9801])
        try send(["event": "pressed", "pad": 9802])
        let dropped = try send(["event": "gone", "pad": 9802])
        var held = HeldPads()
        XCTAssertTrue(held.keep(1, kind: .dualSense, leaves: true, board: dropped))
        let back = try connect(9803, "back|B")
        XCTAssertEqual(back.index(9803), 1)
        var sides = PadSides()
        sides.place(a, .init(sides: [a, b], pads: [9801: a], rest: nil))
        sides.streamStarts(a)
        XCTAssertFalse(sides.on(9803, a))
        XCTAssertEqual(held.settle(back, sides: sides, side: a), [])
        XCTAssertEqual(held.kinds[1], .dualSense, "side A's host still holds index 1")

        var there = held
        sides.place(a, .init(sides: [a, b], pads: [9801: a, 9803: a], rest: nil))
        XCTAssertEqual(there.resume(1, detected: .xbox360), .dualSense, "it plays on as before")
        XCTAssertEqual(there.settle(back, sides: sides, side: a), [])
        sides.place(a, .init(sides: [a, b], pads: [9801: a, 9803: b], rest: nil))
        XCTAssertEqual(held.settle(back, sides: sides, side: a), [1], "side B took it")
        XCTAssertTrue(held.kinds.isEmpty)
        try send(["event": "split", "on": false])
        try leave([9801, 9803])
    }

    /// A stream shows the places its own host keeps and those no host keeps, each dimmed with
    /// the time it still waits in the card's words.
    func testAStreamShowsThePlacesHeldForIt() throws {
        let board = try XCTUnwrap(PlayerBoard.parse("""
            {"controllers": [
              {"pad": null, "id": "held:2", "name": "B", "number": 2, "placed": false,
               "held": 272, "acting": false, "awaits": false, "colour": null},
              {"pad": null, "id": "held:3", "name": "C", "number": 3, "placed": false,
               "held": 30, "acting": false, "awaits": false, "colour": null}],
             "removed": [], "waits_on": null, "board": true}
            """))
        let (a, b) = (UUID(), UUID())
        let holding: [UUID: Set<UInt32>] = [b: [1]]
        XCTAssertEqual(board.held(on: a, holding: holding).map(\.number), [3], "B's host keeps 2")
        XCTAssertEqual(board.held(on: b, holding: holding).map(\.number), [2, 3])
        let tags = SidesBridge.held(board.held(on: b, holding: holding))
        XCTAssertEqual(tags.map(\.number), [2, 3])
        XCTAssertLessThan(try XCTUnwrap(tags.first?.alpha), 1)
        XCTAssertTrue(try XCTUnwrap(tags.first?.line).contains("4:32"))
        XCTAssertTrue(try XCTUnwrap(tags.last?.line).contains("0:30"))
        XCTAssertEqual(SidesBridge.held([]), [])
    }

    /// Twins drop from two sides of a split. The one back first takes the other's place, so it
    /// lands on no side and picks one, as a twin always does.
    @MainActor
    func testATwinBackOnAHeldPlaceLandsOnNoSide() throws {
        try connect(9901, "twin|P")
        try connect(9902, "twin|X")
        try connect(9903, "twin|X")
        let sides = SidesBridge(mac: true)
        sides.step(["event": "in_use", "pads": [9901, 9902, 9903]])
        sides.step(["event": "open", "pad": 9903])
        try send(["event": "split", "on": true])
        try send(["event": "playing", "on": true])
        for pad: Int32 in [9901, 9902, 9903] { try send(["event": "pressed", "pad": pad]) }
        try send(["event": "gone", "pad": 9902])
        try send(["event": "gone", "pad": 9903])
        sides.step(["event": "in_use", "pads": [9901]])
        let back = try connect(9904, "twin|X")
        XCTAssertEqual(back.index(9904), 1, "it takes the first twin's place")
        XCTAssertEqual(back.card(9904)?.twin, true)
        let holder: (UInt32) -> UInt32? = { [1: 0, 2: 1][$0] }
        let held = back.landings([9901, 9904], holder: holder)
        XCTAssertEqual(held, [])
        let board = sides.step(["event": "in_use", "pads": [9901, 9904], "held": held])
        XCTAssertEqual(board?.sideless, [9904], "it picks its side")
        try send(["event": "split", "on": false])
        try leave([9901, 9904])
        for number in [2, 3] { try send(["event": "hold_ends", "number": number]) }
    }

    /// Every controller steers: buttons and dpad OR'd, the stick from the pad furthest off
    /// centre.
    func testMenuInputMergesEveryController() {
        var a = Sc2Device.State()
        a.buttons = Sc2Device.btnA
        a.lsX = 8000
        var b = Sc2Device.State()
        b.buttons = Sc2Device.btnDpadUp
        b.lsY = -30000
        let merged = GamepadMenuInput.Snapshot.merged([.init(sc2: a), .init(sc2: b)])
        XCTAssertTrue(merged.confirm && merged.up && merged.pressing)
        XCTAssertFalse(merged.back)
        XCTAssertEqual(merged.x, 0, accuracy: 0.001)
        XCTAssertEqual(merged.y, -30000 / 32767, accuracy: 0.001)
        XCTAssertEqual(GamepadMenuInput.Snapshot.merged([]), GamepadMenuInput.Snapshot())
    }

    /// While Change order waits on a controller it does not steer, and its first press lets it
    /// in. A pad the rules do not count waits until Change order ends.
    func testAControllerChangeOrderWaitsOnDoesNotSteer() throws {
        try connect(9501, "order|A")
        try connect(9502, "order|B")
        let pads: [(id: Int32, pad: GamepadMenuInput.Snapshot)] = [
            (9501, .init()), (9502, .init()), (0, .init()),
        ]
        var board = try send(["event": "tick"])
        var steering = GamepadMenuInput.steering(pads, awaits: board.awaits)
        XCTAssertEqual(steering.map(\.id), [9501, 9502, 0], "no Change order: every pad steers")

        board = try send(["event": "order", "ask": "start"])
        steering = GamepadMenuInput.steering(pads, awaits: board.awaits)
        XCTAssertEqual(steering.map(\.id), [], "every pad waits")

        board = try send(["event": "pressed", "pad": 9502])
        steering = GamepadMenuInput.steering(pads, awaits: board.awaits)
        XCTAssertEqual(steering.map(\.id), [9502])
        XCTAssertEqual(board.index(9502), 0, "the first press takes Player 1")
        board = try send(["event": "order", "ask": "back"])
        steering = GamepadMenuInput.steering(pads, awaits: board.awaits)
        XCTAssertEqual(steering.map(\.id), [9501, 9502, 0], "Back lets every pad steer again")
        try leave([9501, 9502])
    }

    /// A console that leaves with its Change order running owes the Back. Another console that
    /// leaves owes nothing, and a console whose Change order ended owes nothing either.
    func testChangeOrderEndsWithTheConsoleThatStartedIt() throws {
        try connect(9701, "leaves|A")
        try connect(9702, "leaves|B")
        let (a, b) = (NSObject(), NSObject())
        var consoles = ShownConsoles()
        consoles.order("start", by: a)
        let asking = try send(["event": "order", "ask": "start"])
        XCTAssertEqual(asking.waitsOn, 1)
        XCTAssertFalse(consoles.leaves(b), "the other console started nothing")
        XCTAssertTrue(consoles.leaves(a))
        let back = try send(["event": "order", "ask": "back"])
        XCTAssertNil(back.waitsOn)
        XCTAssertFalse(consoles.leaves(a), "one Back per Change order")

        consoles.order("start", by: a)
        consoles.order("done", by: b)
        XCTAssertFalse(consoles.leaves(a), "a Done from any console ends it")
        try leave([9701, 9702])
    }

    /// The numbers show while any console does: one of two leaving keeps them up.
    func testTheNumbersShowWhileAnyConsoleDoes() {
        let (a, b) = (NSObject(), NSObject())
        var consoles = ShownConsoles()
        consoles.shows()
        consoles.shows()
        _ = consoles.leaves(a)
        XCTAssertTrue(consoles.up, "one console still shows")
        _ = consoles.leaves(b)
        XCTAssertFalse(consoles.up)
        _ = consoles.leaves(a)
        consoles.shows()
        XCTAssertTrue(consoles.up, "a leave too many never goes below none")
    }

    /// The retired pin names its controller by the old fingerprint, and placing it makes it
    /// Player 1 though it connected second.
    func testAStoredPinPlacesItsControllerFirst() throws {
        XCTAssertTrue(GamepadManager.placesPin("DualSense|DualSense#2", id: "DualSense|DualSense#2"))
        XCTAssertFalse(GamepadManager.placesPin("", id: ""))
        XCTAssertFalse(GamepadManager.placesPin("DualSense|DualSense", id: "DualSense|DualSense#2"))

        try connect(9601, "pin|A")
        try connect(9602, "pin|B")
        let placed = try send(["event": "place", "pad": 9602])
        XCTAssertEqual(placed.index(9602), 0)
        XCTAssertEqual(placed.card(9602)?.placed, true)
        XCTAssertTrue(placed.placed(0))
        try leave([9601, 9602])
    }
}
