// What a session follows when its stream moves between Game Mode (gamescope) and a desktop: the
// mouse model, the forwarded pointer, the Pencil's route, the clipboard wish and the window's size.
// The pure rules the stream views step, and the follower against the demo host.

import XCTest

@testable import PunktfunkKit

final class LiveCapsTests: XCTestCase {
    // MARK: Clipboard

    func testAnUnaskedRefusalKeepsTheWish() {
        var wish = ClipboardWish()
        XCTAssertFalse(wish.answered(enabled: true), "the first yes follows the start's own announce")
        XCTAssertFalse(wish.answered(enabled: false))
        XCTAssertFalse(wish.answered(enabled: false))
        XCTAssertTrue(wish.answered(enabled: true), "the host dropped every offer it refused")
        XCTAssertFalse(wish.answered(enabled: true))
    }

    func testAPressWhileTheHostRefusesAsksAgain() {
        XCTAssertEqual(ClipboardWish.press(wished: false, shares: false), .start)
        XCTAssertEqual(ClipboardWish.press(wished: true, shares: true), .stop)
        XCTAssertEqual(ClipboardWish.press(wished: true, shares: false), .ask)
    }
}
