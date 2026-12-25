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

    /// Takes the keys its views pass on, as AppKit's Esc handling does.
    private final class KeyWindow: NSWindow {
        var keys = 0
        override func keyDown(with event: NSEvent) { keys += 1 }
    }

    /// Esc typed while the Space still slides must not take the window out of fullscreen.
    @MainActor
    func testAKeyDuringTheReturnPollStaysInTheView() throws {
        _ = NSApplication.shared
        let frame = NSRect(x: 0, y: 0, width: 100, height: 100)
        let window = KeyWindow(contentRect: frame, styleMask: .borderless, backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        let view = StreamLayerView(frame: frame)
        view.captureEnabled = false
        window.contentView = view
        let esc = try XCTUnwrap(NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: 0, context: nil, characters: "\u{1b}",
            charactersIgnoringModifiers: "\u{1b}", isARepeat: false, keyCode: 53))

        view.keyDown(with: esc)
        XCTAssertEqual(window.keys, 1, "no capture is owed")

        view.captureEnabled = true // the window is not in front: capture is owed
        view.keyDown(with: esc)
        XCTAssertEqual(window.keys, 2, "no poll runs yet")

        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: window)
        view.keyDown(with: esc)
        XCTAssertEqual(window.keys, 2, "the return poll runs")

        RunLoop.main.run(until: Date().addingTimeInterval(0.3)) // no connection: one step ends it
        view.keyDown(with: esc)
        XCTAssertEqual(window.keys, 3, "the poll is over")

        view.captureEnabled = false
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: window)
        view.keyDown(with: esc)
        XCTAssertEqual(window.keys, 4, "no poll starts for a capture nothing can take")
    }
}
#endif
