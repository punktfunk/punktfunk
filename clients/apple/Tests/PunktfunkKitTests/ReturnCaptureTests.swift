// `StreamLayerView.returnCaptureStep`: what a stream window back in front does about the
// capture it lost to a focus or Space switch.

#if os(macOS)
import XCTest
@testable import PunktfunkKit

final class ReturnCaptureTests: XCTestCase {
    private func step(
        inputOnly: Bool = false, fullscreen: Bool = true, buttonDown: Bool = false, dialOpen: Bool = false,
        inFront: Bool = true, modifierDown: Bool = false
    ) -> StreamLayerView.ReturnCaptureStep {
        StreamLayerView.returnCaptureStep(
            inputOnly: inputOnly, fullscreen: fullscreen, buttonDown: buttonDown,
            dialOpen: dialOpen, inFront: inFront, modifierDown: modifierDown)
    }

    func testAFullscreenWindowInFrontTakesCaptureBack() {
        XCTAssertEqual(step(), .engage)
    }

    func testAWindowedStreamWaitsForItsClick() {
        XCTAssertEqual(step(fullscreen: false), .drop)
    }

    /// A VR stream's window: with the headset on nobody sees where to click.
    func testAnInputOnlyViewTakesCaptureBackInAWindow() {
        XCTAssertEqual(step(inputOnly: true, fullscreen: false), .engage)
        XCTAssertEqual(step(inputOnly: true, fullscreen: false, inFront: false), .wait)
        XCTAssertEqual(step(inputOnly: true, fullscreen: false, modifierDown: true), .wait)
    }

    /// The VR window's own button and texts lie below the input-only view.
    @MainActor
    func testOnlyAnInputOnlyViewLetsClicksThroughWhileReleased() {
        let frame = NSRect(x: 0, y: 0, width: 100, height: 100), middle = NSPoint(x: 50, y: 50)
        XCTAssertNil(StreamLayerView(frame: frame, inputOnly: true).hitTest(middle))
        let video = StreamLayerView(frame: frame)
        XCTAssertTrue(video.hitTest(middle) === video)
    }

    /// A click captures through `mouseDown`; a click in another app must not cancel the return.
    func testAHeldButtonWaitsForItsRelease() {
        XCTAssertEqual(step(buttonDown: true), .wait)
        XCTAssertEqual(step(buttonDown: true, inFront: false, modifierDown: true), .wait)
    }

    func testTheOpenDialKeepsThePointerFree() {
        XCTAssertEqual(step(dialOpen: true), .drop)
    }

    func testAHeldModifierOrAWindowNotYetInFrontWaits() {
        XCTAssertEqual(step(modifierDown: true), .wait)
        XCTAssertEqual(step(inFront: false), .wait)
    }
}
#endif
