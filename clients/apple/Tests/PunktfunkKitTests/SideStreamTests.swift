// What a side of a split Mac window asks, over the C ABI: the size its stream asks
// (`side_ask`). The rule's own table is pf-client-core's `sides::stream`; these rows hold the
// Swift side of the bridge to it.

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
}
