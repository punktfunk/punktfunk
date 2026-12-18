// What a side of a split Mac window asks and keeps, over the C ABI: the size its stream asks
// (`side_ask`), whether it has the keyboard (`Sides::click`) and which side keeps the microphone
// (`mic_taker`). The rules' own tables are pf-client-core's; these rows hold the Swift side of
// the bridge to them.

import XCTest

@testable import PunktfunkKit

final class SideStreamTests: XCTestCase {
    typealias Ask = MatchWindow.Ask

    private func ask(split: Bool, matchWindow: Bool, splitSized: Bool, scale: Double = 1) -> Ask? {
        MatchWindow.sideAsk(
            split: split, matchWindow: matchWindow, splitSized: splitSized,
            px: (960, 1080), alone: (1920, 1080), renderScale: scale, maxDimension: 8192)
    }

    func testASideAsksForItsPartWhileSplit() {
        let rows: [(String, (Bool, Bool, Bool), Ask?)] = [
            ("one side, launch size", (false, false, false), nil),
            ("one side, Match-window", (false, true, false), Ask((960, 1080))),
            ("split", (true, false, false), Ask((960, 1080))),
            ("split again", (true, false, true), Ask((960, 1080))),
            ("whole again", (false, false, true), Ask((1920, 1080))),
            ("whole, Match-window", (false, true, true), Ask((960, 1080))),
        ]
        for (name, (split, matchWindow, sized), want) in rows {
            XCTAssertEqual(
                ask(split: split, matchWindow: matchWindow, splitSized: sized), want, name)
        }
        XCTAssertEqual(
            ask(split: true, matchWindow: false, splitSized: false, scale: 2),
            Ask((1920, 2160), view: (960, 1080)), "the render scale holds for a side")
    }

    /// The keyboard, and with it the mouse, the menu bar and the clipboard, is the side clicked
    /// last; one side always has it.
    @MainActor
    func testTheKeyboardGoesToTheSideClickedLast() {
        let sides = SidesBridge(mac: true)
        let rows: [(String, [String: Any], UInt32)] = [
            ("one side has it", ["event": "size", "w": 1600, "h": 900], 0),
            ("the keyboard opens a side and types there", ["event": "open"], 1),
            ("a click on the first side takes it back", ["event": "click", "side": 0], 0),
            ("a click on the second side", ["event": "click", "side": 1], 1),
            ("closing that side gives it to the side left", ["event": "close", "side": 1], 0),
        ]
        for (name, event, want) in rows {
            XCTAssertEqual(sides.step(event)?.keyboard, want, name)
        }
    }

    /// A split side's End game names the profile it dialed as, to its own host only.
    @MainActor
    func testASplitSideNamesItsSeatProfile() {
        let sides = SidesBridge(mac: true)
        sides.plays(0, ["host": "Den", "fp_hex": "aa", "profile_id": "kid"])
        XCTAssertNil(sides.seatProfile(0, host: "aa"), "one side names none")
        sides.step(["event": "open"])
        XCTAssertEqual(sides.seatProfile(0, host: "aa"), "kid")
        XCTAssertNil(sides.seatProfile(0, host: "bb"))
        XCTAssertNil(sides.seatProfile(1, host: "aa"))
    }

    /// A split side's tags arrive with the number's colour and ink from Rust.
    @MainActor
    func testASideTagCarriesItsColour() throws {
        let sides = SidesBridge(mac: true)
        sides.step(["event": "open"])
        let shown = sides.players(1, numbers: [2])
        let tag = try XCTUnwrap(shown.tags.first)
        XCTAssertEqual(tag.number, 2)
        XCTAssertEqual(tag.rgb.count, 3)
        XCTAssertNotEqual(tag.rgb, sides.players(0, numbers: [1]).tags.first?.rgb)
    }

    /// A split window is never smaller than its sides' grid of floors; one side sets none.
    func testASplitWindowHasASmallestSize() {
        let rows: [(String, [[UInt32]], CGSize?)] = [
            ("one side", [[0, 0, 1600, 900]], nil),
            ("side by side", [[0, 0, 800, 900], [800, 0, 800, 900]], CGSize(width: 1066, height: 450)),
            ("stacked", [[0, 0, 1600, 450], [0, 450, 1600, 450]], CGSize(width: 533, height: 900)),
            ("three", [[0, 0, 800, 900], [800, 0, 800, 450], [800, 450, 800, 450]],
             CGSize(width: 1066, height: 900)),
            ("four", [[0, 0, 8, 4], [8, 0, 8, 4], [0, 4, 8, 4], [8, 4, 8, 4]],
             CGSize(width: 1066, height: 900)),
        ]
        for (name, rects, want) in rows {
            XCTAssertEqual(SidesBridge.smallest(rects), want, name)
        }
    }

    /// A split's smallest size never passes the room its screen has: three sides want 900
    /// points of height, and a screen showing 760 gets 760.
    func testASplitsSmallestSizeStaysOnItsScreen() {
        let least = CGSize(width: 1068, height: 900)
        let rows: [(String, CGSize?, CGSize?, CGSize?)] = [
            ("one side sets no limit", nil, CGSize(width: 1440, height: 760), nil),
            ("no screen yet", least, nil, least),
            ("a short screen", least, CGSize(width: 1440, height: 760), CGSize(width: 1068, height: 760)),
            ("a narrow one", least, CGSize(width: 1000, height: 1200), CGSize(width: 1000, height: 900)),
            ("room for all of it", least, CGSize(width: 1920, height: 1080), least),
        ]
        for (name, least, room, want) in rows {
            XCTAssertEqual(SidesBridge.within(least, room: room), want, name)
        }
    }

    func testTheMicrophoneGoesToTheSideThatOpenedItLast() {
        let rows: [(String, [Bool], [Bool], Int?)] = [
            ("nothing opens", [true, false], [true, false], nil),
            ("the second side opens", [true, false], [true, true], 1),
            ("the first side opens", [false, true], [true, true], 0),
            ("both open at once: the later side", [false, false], [true, true], 1),
            ("a side closes its own", [true, false], [false, false], nil),
            ("one side", [false], [true], 0),
        ]
        for (name, was, now, want) in rows {
            XCTAssertEqual(SideSound.micTaker(was: was, now: now), want, name)
        }
    }
}
