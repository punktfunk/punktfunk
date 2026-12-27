#if os(macOS)
import AppKit
import PunktfunkCore
import XCTest

@testable import PunktfunkKit

/// A touchscreen's fingers on a Mac: what the host hears of each, and when the recognizer that
/// claims them starts and ends.
@MainActor
final class HostFingersTests: XCTestCase {
    private let a = "a" as NSString
    private let b = "b" as NSString
    private let c = "c" as NSString

    private func at(_ x: Int32, _ y: Int32, screen: UInt8 = 0) -> HostFingers.Point {
        (screen, x, y, 1920, 1080)
    }

    func testEachFingerIsItsOwnContactUntilItLifts() throws {
        var fingers = HostFingers()
        let first = try XCTUnwrap(fingers.event(a, .began, at: at(10, 20)))
        XCTAssertEqual(UInt32(first.kind), PUNKTFUNK_INPUT_KIND_TOUCH_DOWN.rawValue)
        XCTAssertEqual([first.x, first.y], [10, 20])
        XCTAssertEqual(first.flags, 1920 << 16 | 1080)
        XCTAssertEqual(first.code, 0)
        XCTAssertEqual(fingers.event(b, .began, at: at(30, 40))?.code, 1)

        let moved = try XCTUnwrap(fingers.event(b, .moved, at: at(31, 41, screen: 2)))
        XCTAssertEqual(UInt32(moved.kind), PUNKTFUNK_INPUT_KIND_TOUCH_MOVE.rawValue)
        XCTAssertEqual(moved.code, 1)
        XCTAssertEqual(moved._pad.0, 2)

        let up = try XCTUnwrap(fingers.event(a, .ended, at: at(10, 20)))
        XCTAssertEqual(UInt32(up.kind), PUNKTFUNK_INPUT_KIND_TOUCH_UP.rawValue)
        XCTAssertEqual(up.code, 0)
        XCTAssertEqual(fingers.event(c, .began, at: at(1, 1))?.code, 0, "a lifted id is free again")
    }

    func testTheBarsTakeNoContactAndKeepOneThatSlidesIntoThem() {
        var fingers = HostFingers()
        XCTAssertNil(fingers.event(a, .began, at: nil))
        XCTAssertNil(fingers.event(a, .moved, at: at(5, 5)), "a move without its press")
        XCTAssertNil(fingers.event(a, .ended, at: at(5, 5)))

        XCTAssertNotNil(fingers.event(b, .began, at: at(5, 5)))
        XCTAssertNil(fingers.event(b, .moved, at: nil))
        XCTAssertNotNil(fingers.event(b, .ended, at: nil), "it lifts from the bars")
    }

    func testALiftedContactWaitsForItsFingerToLandAgain() {
        var fingers = HostFingers()
        _ = fingers.event(a, .began, at: at(1, 1))
        _ = fingers.event(b, .began, at: at(2, 2))
        XCTAssertEqual(fingers.liftAll().map(\.code), [0, 1])
        XCTAssertTrue(fingers.liftAll().isEmpty)
        XCTAssertNil(fingers.event(a, .moved, at: at(3, 3)))
        XCTAssertNil(fingers.event(a, .ended, at: at(3, 3)))
        XCTAssertNotNil(fingers.event(a, .began, at: at(3, 3)))
    }

    // MARK: - The recognizer

    private final class Touch: NSTouch, @unchecked Sendable {
        let finger: NSString
        let point: NSPoint
        init(_ finger: NSString, _ point: NSPoint = .zero) {
            (self.finger, self.point) = (finger, point)
            super.init()
        }
        override var identity: any NSObjectProtocol & NSCopying { finger }
        override func location(in view: NSView?) -> NSPoint { point }
    }

    private final class TouchEvent: NSEvent {
        var touches: Set<NSTouch> = []
        override func touches(matching phase: NSTouch.Phase, in view: NSView?) -> Set<NSTouch> {
            touches
        }
    }

    private func event(_ touches: Touch...) -> NSEvent {
        let event = TouchEvent()
        event.touches = Set(touches)
        return event
    }

    private final class ClickView: NSView {
        var clicks = 0
        override func mouseDown(with event: NSEvent) { clicks += 1 }
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    }

    func testEveryFingerIsReportedOnceItLanded() {
        var heard: [String] = []
        let recognizer = FingerRecognizer(
            takes: { true }, report: { finger, phase, at in
                heard.append("\(finger) \(phase.rawValue) \(Int(at.x))")
            })
        let view = NSView(frame: NSRect(x: 0, y: 0, width: 100, height: 100))
        view.addGestureRecognizer(recognizer)
        let (began, moved, ended) = (
            NSTouch.Phase.began.rawValue, NSTouch.Phase.moved.rawValue, NSTouch.Phase.ended.rawValue)

        recognizer.touchesBegan(with: event(Touch(a, NSPoint(x: 1, y: 0))))
        recognizer.touchesBegan(with: event(Touch(b, NSPoint(x: 2, y: 0))))
        recognizer.touchesMoved(with: event(Touch(a, NSPoint(x: 3, y: 0)), Touch(c)))
        recognizer.touchesEnded(with: event(Touch(a, NSPoint(x: 4, y: 0))))
        recognizer.touchesEnded(with: event(Touch(b, NSPoint(x: 5, y: 0))))
        XCTAssertEqual(
            heard, ["a \(began) 1", "b \(began) 2", "a \(moved) 3", "a \(ended) 4", "b \(ended) 5"],
            "c was refused as it landed")
    }

    func testTheGestureEndsWithItsLastFinger() {
        func step(_ held: Bool, _ holds: Bool, cancelled: Bool = false) -> NSGestureRecognizer.State {
            FingerRecognizer.step(held: held, holds: holds, cancelled: cancelled)
        }
        XCTAssertEqual(step(false, true), .began)
        XCTAssertEqual(step(true, true), .changed)
        XCTAssertEqual(step(true, true, cancelled: true), .changed, "one finger is still down")
        XCTAssertEqual(step(true, false), .ended)
        XCTAssertEqual(step(true, false, cancelled: true), .cancelled)
        XCTAssertEqual(step(false, false), .failed)
    }

    func testAResetLiftsWhatIsStillDown() {
        var lifted: [NSObject] = []
        let recognizer = FingerRecognizer(
            takes: { true },
            report: { finger, phase, _ in if phase == .cancelled { lifted.append(finger) } })
        let view = NSView()
        view.addGestureRecognizer(recognizer)
        recognizer.touchesBegan(with: event(Touch(a)))
        recognizer.reset()
        XCTAssertEqual(lifted, [a])
        recognizer.reset()
        XCTAssertEqual(lifted, [a])
    }

    func testAFingerIsTheHostsOnlyWhileItTakesThem() {
        var takes = false
        let recognizer = FingerRecognizer(takes: { takes }, report: { _, _, _ in })
        XCTAssertFalse(recognizer.gestureRecognizer(recognizer, shouldReceive: Touch(a)))
        takes = true
        XCTAssertTrue(recognizer.gestureRecognizer(recognizer, shouldReceive: Touch(a)))
    }

    /// Clicks a view twice through the app, as AppKit gathers recognizers for them.
    private func clicks(on view: ClickView) throws -> Int {
        let app = NSApplication.shared
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 100, height: 100), styleMask: [.borderless],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.alphaValue = 0
        window.contentView = view
        window.orderFront(nil) // a hidden window drops its clicks
        defer { window.close() }
        for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp, .leftMouseDown, .leftMouseUp] {
            app.sendEvent(try XCTUnwrap(NSEvent.mouseEvent(
                with: type, location: NSPoint(x: 50, y: 50), modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0,
                clickCount: 1, pressure: 1)))
        }
        return view.clicks
    }

    func testEveryMouseClickPassesTheRecognizerBy() throws {
        try XCTSkipIf(try clicks(on: ClickView()) != 2, "no window takes clicks in this session")
        let recognizer = FingerRecognizer(takes: { true }, report: { _, _, _ in })
        XCTAssertFalse(
            recognizer.gestureRecognizer(recognizer, shouldAttemptToRecognizeWith: NSEvent()))
        let view = ClickView()
        view.addGestureRecognizer(recognizer)
        XCTAssertEqual(try clicks(on: view), 2)
    }

    func testTheWindowGivesUpAndTakesBackTheSystemsGestures() throws {
        let window = NSWindow()
        window.isReleasedWhenClosed = false
        window.setTouchSystemGestures(false) // no property before macOS 27.3, and no throw
        guard #available(macOS 27.3, *) else { return }
        let key = "disablesDirectTouchSystemGestures"
        XCTAssertEqual(window.value(forKey: key) as? Bool, true)
        window.setTouchSystemGestures(true)
        XCTAssertEqual(window.value(forKey: key) as? Bool, false)
    }
}
#endif
