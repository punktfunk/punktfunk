// `StreamLayerView.returnCaptureStep`: what a stream window back in front does about the
// capture it lost to a focus or Space switch.

#if os(macOS)
import XCTest
@testable import PunktfunkKit

final class ReturnCaptureTests: XCTestCase {
    private func step(
        fullscreen: Bool = true, buttonDown: Bool = false, dialOpen: Bool = false,
        inFront: Bool = true, modifierDown: Bool = false
    ) -> StreamLayerView.ReturnCaptureStep {
        StreamLayerView.returnCaptureStep(
            fullscreen: fullscreen, buttonDown: buttonDown, dialOpen: dialOpen,
            inFront: inFront, modifierDown: modifierDown)
    }

    func testAFullscreenWindowInFrontTakesCaptureBack() {
        XCTAssertEqual(step(), .engage)
    }

    func testAWindowedStreamWaitsForItsClick() {
        XCTAssertEqual(step(fullscreen: false), .drop)
    }

    /// The click that brought the window back goes to `mouseDown`, which keeps it from the host.
    func testAReturnByClickIsLeftToTheClick() {
        XCTAssertEqual(step(buttonDown: true), .drop)
        XCTAssertEqual(step(buttonDown: true, inFront: false, modifierDown: true), .drop)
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
