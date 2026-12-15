// PencilState: a row per Pencil range and axis rule, against the pure state PencilStream steps.

import PunktfunkCore
import XCTest

@testable import PunktfunkKit

final class PencilStateTests: XCTestCase {
    /// Hardware that never hovered leaves range on lift, with nothing left for the heartbeat.
    func testALiftWithoutHoverLeavesRange() {
        var pen = PencilState()
        pen.contact()
        pen.lift(at: 10)
        XCTAssertFalse(pen.inRange)
        XCTAssertFalse(pen.rangeExpired(at: 11))
    }

    /// Hover hardware keeps range for the grace after a lift; a hover claims it (#2543).
    func testALiftKeepsRangeForTheGrace() {
        var pen = PencilState()
        pen.hover()
        pen.contact()
        pen.lift(at: 10)
        XCTAssertTrue(pen.inRange)
        XCTAssertFalse(pen.rangeExpired(at: 10.1))
        XCTAssertTrue(pen.rangeExpired(at: 10 + PencilState.grace))
        pen.hover()
        XCTAssertFalse(pen.rangeExpired(at: 20))
    }

    /// A window hover holds range for `lapse` unless another hover renews it, and reads as live
    /// until then. A recognizer's hover holds until it ends.
    func testAWindowHoverLapsesUnlessRenewed() {
        var pen = PencilState()
        pen.hover(lapsesAt: 10 + PencilState.lapse)
        XCTAssertFalse(pen.hoverEnded)
        XCTAssertFalse(pen.rangeExpired(at: 10.1))
        pen.hover(lapsesAt: 10.2 + PencilState.lapse)
        XCTAssertFalse(pen.rangeExpired(at: 10 + PencilState.lapse))
        XCTAssertTrue(pen.rangeExpired(at: 10.2 + PencilState.lapse))
        pen.hover()
        XCTAssertFalse(pen.rangeExpired(at: 1000))
    }

    /// No timer ends a stroke: a contact clears the lapse, and a hover during the contact sets
    /// none. The lift's grace still runs, and a window hover claims it.
    func testAContactClearsTheLapse() {
        var pen = PencilState()
        pen.hover(lapsesAt: 10)
        pen.contact()
        XCTAssertFalse(pen.hover(lapsesAt: 15))
        XCTAssertFalse(pen.rangeExpired(at: 20))
        pen.lift(at: 20)
        XCTAssertTrue(pen.rangeExpired(at: 20.2))
        pen.hover(lapsesAt: 20.1 + PencilState.lapse)
        XCTAssertFalse(pen.rangeExpired(at: 20.2))
        XCTAssertTrue(pen.inRange)
    }

    /// A recognizer's hover that falls silent lapses. A stroke, a lift's grace and a lapse
    /// already set are left alone, and an idle Pencil gains no range.
    func testASilentRecognizerHoverLapses() {
        var pen = PencilState()
        pen.lapseHover(at: 5)
        XCTAssertFalse(pen.inRange)
        XCTAssertFalse(pen.rangeExpired(at: 6))
        pen.hover()
        pen.lapseHover(at: 10)
        pen.lapseHover(at: 20)
        XCTAssertFalse(pen.rangeExpired(at: 9.9))
        XCTAssertTrue(pen.rangeExpired(at: 10))
        pen.contact()
        pen.lapseHover(at: 30)
        XCTAssertFalse(pen.rangeExpired(at: 40))
        pen.lift(at: 40)
        pen.lapseHover(at: 40.01)
        XCTAssertFalse(pen.rangeExpired(at: 40.1))
    }

    /// A hover while the Pencil touches leaves the stroke alone.
    func testAHoverDuringContactIsIgnored() {
        var pen = PencilState()
        XCTAssertTrue(pen.hover())
        pen.contact()
        XCTAssertFalse(pen.hover())
        XCTAssertTrue(pen.touching)
        XCTAssertEqual(
            pen.stateBits, UInt8(PUNKTFUNK_PEN_IN_RANGE) | UInt8(PUNKTFUNK_PEN_TOUCHING))
    }

    /// A hover that ended, or range a lift left unclaimed, reads as ended; a live hover does not.
    func testAHoverThatEndedReadsAsEnded() {
        var pen = PencilState()
        XCTAssertFalse(pen.hoverEnded)
        pen.hover()
        XCTAssertFalse(pen.hoverEnded)
        pen.leave()
        XCTAssertTrue(pen.hoverEnded)
        pen.hover()
        pen.contact()
        pen.lift(at: 10)
        XCTAssertTrue(pen.hoverEnded)
        pen.hover()
        XCTAssertFalse(pen.hoverEnded)
    }

    /// Squeeze rides on the range bits; reset clears them and forgets the device.
    func testStateBitsAndReset() {
        let inRange = UInt8(PUNKTFUNK_PEN_IN_RANGE)
        let touching = UInt8(PUNKTFUNK_PEN_TOUCHING)
        let barrel1 = UInt8(PUNKTFUNK_PEN_BARREL1)
        var pen = PencilState()
        pen.hover()
        pen.squeezeHeld = true
        XCTAssertEqual(pen.stateBits, inRange | barrel1)
        pen.contact()
        XCTAssertEqual(pen.stateBits, inRange | touching | barrel1)
        pen.reset()
        XCTAssertEqual(pen.stateBits, 0)
        XCTAssertFalse(pen.sawHover)
        XCTAssertFalse(pen.squeezeHeld)
    }

    /// The eraser switch is the wire tool until it flips back or the session stops.
    func testEraserIsTheToolUntilReset() {
        let pen = UInt8(PUNKTFUNK_PEN_TOOL_PEN)
        var state = PencilState()
        XCTAssertEqual(state.tool, pen)
        state.eraser.toggle()
        XCTAssertEqual(state.tool, UInt8(PUNKTFUNK_PEN_TOOL_ERASER))
        state.reset()
        XCTAssertEqual(state.tool, pen)
    }

    /// A Pencil without barrel roll reports 0, so roll stays unknown until a reading leaves 0,
    /// then stays known until reset.
    func testRollIsUnknownUntilItLeavesZero() {
        let unknown = UInt16(PUNKTFUNK_PEN_ANGLE_UNKNOWN)
        var pen = PencilState()
        XCTAssertEqual(pen.roll(0), unknown)
        XCTAssertEqual(pen.roll(.pi / 2), 270)
        XCTAssertEqual(pen.roll(-.pi / 2), 90)
        XCTAssertEqual(pen.roll(0), 0)
        pen.reset()
        XCTAssertEqual(pen.roll(0), unknown)
    }

    /// The pen's position stays unrounded, divided by the last pixel and clamped to the picture.
    func testNormKeepsSubPixels() {
        XCTAssertEqual(PencilState.norm(959.5, span: 1920), Float(959.5 / 1919), accuracy: 1e-7)
        XCTAssertNotEqual(PencilState.norm(959.5, span: 1920), PencilState.norm(960, span: 1920))
        XCTAssertEqual(PencilState.norm(1920, span: 1920), 1)
        XCTAssertEqual(PencilState.norm(-2, span: 1920), 0)
    }

    /// Apple's azimuth is 0 with the cap end along +x and grows clockwise; the wire's 0 is the
    /// cap end toward screen-up. Tilt is measured from the screen's normal.
    func testAzimuthIsTheCapEndClockwiseFromUp() {
        XCTAssertEqual(PencilState.azimuthDeg(0), 90)
        XCTAssertEqual(PencilState.azimuthDeg(.pi / 2), 180)
        XCTAssertEqual(PencilState.azimuthDeg(-.pi / 2), 0)
        XCTAssertEqual(PencilState.azimuthDeg(.pi), 270)
        XCTAssertEqual(PencilState.tiltDeg(altitude: .pi / 2), 0)
        XCTAssertEqual(PencilState.tiltDeg(altitude: 0), 90)
        XCTAssertEqual(PencilState.tiltDeg(altitude: .pi / 4), 45)
    }
}
