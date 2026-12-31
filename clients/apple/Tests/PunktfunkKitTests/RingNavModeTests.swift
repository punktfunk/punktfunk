// RingNav.choices, .origin and ModeAsk: the menu's Resolution and Refresh tiles.

import XCTest

@testable import PunktfunkKit

final class RingNavModeTests: XCTestCase {
    private typealias M = RingNav.Mode

    private let uhd = M(width: 3840, height: 2160, hz: 60)

    private func sizes(_ native: M) -> [String] {
        RingNav.choices(native: native).sizes.map { "\($0.width)x\($0.height)" }
    }

    /// Native's size comes first, then the presets, and one that Native has is not there twice.
    func testNativeComesFirstAndNoSizeTwice() {
        XCTAssertEqual(sizes(uhd), ["3840x2160", "2560x1440", "1920x1080", "1280x720"])
        XCTAssertEqual(
            sizes(M(width: 1920, height: 1080, hz: 60)), ["1920x1080", "2560x1440", "1280x720"])
    }

    func testNativesRateComesFirstAndNoRateTwice() {
        XCTAssertEqual(RingNav.choices(native: uhd).rates, [60, 120])
        XCTAssertEqual(RingNav.choices(native: M(width: 3840, height: 2160, hz: 90)).rates, [90, 120, 60])
    }

    /// A session whose mode reads 0×0 (its handle was gone) offers the presets alone, so the host
    /// is never asked for a zero mode.
    func testAZeroModeIsNoChoice() {
        let zero = M(width: 0, height: 0, hz: 0)
        XCTAssertEqual(sizes(zero), ["2560x1440", "1920x1080", "1280x720"])
        XCTAssertEqual(RingNav.choices(native: zero).rates, [120, 60])
    }

    /// A pick changes the last ask while the host still runs the mode it was asked from, so a rate
    /// keeps a size still on its way. Once the host moved anywhere it changes the live mode.
    func testAPickChangesTheModeOnItsWay() {
        let small = M(width: 1280, height: 720, hz: 60)
        let ask = RingNav.ModeAsk(from: uhd, to: small)
        XCTAssertEqual(RingNav.origin(live: uhd, asked: nil), uhd)
        XCTAssertEqual(RingNav.origin(live: uhd, asked: ask), small)
        let other = M(width: 1920, height: 1080, hz: 60)
        XCTAssertEqual(RingNav.origin(live: other, asked: ask), other)
    }

    /// An ask is refused once the host refused one more switch than it had when it was asked.
    func testAnAskIsRefusedByTheNextRefusal() {
        let ask = RingNav.ModeAsk(from: uhd, to: M(width: 2560, height: 1440, hz: 60), refusals: 2)
        XCTAssertFalse(ask.refused(by: 2))
        XCTAssertTrue(ask.refused(by: 3))
    }
}
