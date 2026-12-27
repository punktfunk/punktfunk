// A touchscreen's fingers on a Mac, as contacts on the host: a MacBook's own screen, or an iPad
// in Sidecar. AppKit hands direct touches to gesture recognizers alone, and makes a click, a
// scroll or a pinch of each finger no recognizer claims. StreamView.swift says when the host
// takes them.

#if os(macOS)
import AppKit
import PunktfunkCore

/// The fingers that are contacts on the host now, by `NSTouch.identity`.
struct HostFingers {
    /// A pixel of screen `screen`'s picture, with the picture's size.
    typealias Point = (screen: UInt8, x: Int32, y: Int32, width: UInt32, height: UInt32)

    private var ids: [NSObject: UInt32] = [:]

    /// What the host hears of `finger`, now at `point`, or nil in the bars. One that lands in the
    /// bars never becomes a contact; one that slides there keeps its contact where it left the
    /// picture. A contact lifted by `liftAll` stays lifted: its finger has to land again.
    mutating func event(
        _ finger: NSObject, _ phase: NSTouch.Phase, at point: Point?
    ) -> PunktfunkInputEvent? {
        switch phase {
        case .began:
            guard let point, ids[finger] == nil else { return nil }
            var id: UInt32 = 0
            while ids.values.contains(id) { id += 1 }
            ids[finger] = id
            return .touchDown(
                id: id, x: point.x, y: point.y, surfaceWidth: point.width,
                surfaceHeight: point.height, screen: point.screen)
        case .moved:
            guard let point, let id = ids[finger] else { return nil }
            return .touchMove(
                id: id, x: point.x, y: point.y, surfaceWidth: point.width,
                surfaceHeight: point.height, screen: point.screen)
        case .ended, .cancelled:
            return ids.removeValue(forKey: finger).map { .touchUp(id: $0) }
        default:
            return nil
        }
    }

    /// Lifts every contact.
    mutating func liftAll() -> [PunktfunkInputEvent] {
        defer { ids = [:] }
        return ids.values.sorted().map { .touchUp(id: $0) }
    }
}

/// Every finger on a view of the stream. The first one to land claims the gesture, which keeps
/// macOS from making clicks and scroll of it, and the last one to lift ends it. Mouse and
/// trackpad events pass it by.
final class FingerRecognizer: NSGestureRecognizer, NSGestureRecognizerDelegate {
    private let takes: () -> Bool
    private let report: (_ finger: NSObject, _ phase: NSTouch.Phase, _ inView: NSPoint) -> Void
    private var down = Set<NSObject>()
    private var last = NSPoint.zero

    /// `takes`: whether a finger landing now is the host's. A refused one is macOS's.
    init(
        takes: @escaping () -> Bool,
        report: @escaping (_ finger: NSObject, _ phase: NSTouch.Phase, _ inView: NSPoint) -> Void
    ) {
        self.takes = takes
        self.report = report
        super.init(target: nil, action: nil)
        allowedTouchTypes = .direct
        delegate = self
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    func gestureRecognizer(_: NSGestureRecognizer, shouldReceive touch: NSTouch) -> Bool { takes() }

    /// Asked for mouse and trackpad events only. A recognizer that took one and never finished
    /// would keep every other view's recognizers waiting.
    func gestureRecognizer(
        _: NSGestureRecognizer, shouldAttemptToRecognizeWith event: NSEvent
    ) -> Bool { false }

    override func canBePrevented(by other: NSGestureRecognizer) -> Bool { false }

    override func touchesBegan(with event: NSEvent) { take(event, .began) }
    override func touchesMoved(with event: NSEvent) { take(event, .moved) }
    override func touchesEnded(with event: NSEvent) { take(event, .ended) }
    override func touchesCancelled(with event: NSEvent) { take(event, .cancelled) }

    /// Reports each finger from the event itself: an action method runs a turn of the run loop
    /// later and merges moves.
    private func take(_ event: NSEvent, _ phase: NSTouch.Phase) {
        guard let view else { return }
        let held = !down.isEmpty
        for touch in event.touches(matching: phase, in: view) {
            guard let finger = touch.identity as? NSObject else { continue }
            if phase == .began {
                down.insert(finger)
            } else if !down.contains(finger) {
                continue // refused as it landed
            }
            if phase == .ended || phase == .cancelled { down.remove(finger) }
            last = touch.location(in: view)
            report(finger, phase, last)
        }
        state = Self.step(held: held, holds: !down.isEmpty, cancelled: phase == .cancelled)
    }

    /// The state after an event: `held`, a finger was down before it; `holds`, one still is.
    /// A gesture that never ends or fails keeps every other view's recognizers waiting.
    static func step(held: Bool, holds: Bool, cancelled: Bool) -> State {
        switch (held, holds) {
        case (false, true): return .began
        case (true, true): return .changed
        case (true, false): return cancelled ? .cancelled : .ended
        case (false, false): return .failed
        }
    }

    /// AppKit also resets a gesture it ends itself, with fingers still down.
    override func reset() {
        super.reset()
        let left = down
        down = []
        left.forEach { report($0, .cancelled, last) }
    }

    /// Built with the macOS 27 SDK, AppKit logs an error for a subclass without this.
    override func location(in view: NSView?) -> NSPoint { self.view?.convert(last, to: view) ?? last }
}

extension NSWindow {
    /// From macOS 27.3 the system keeps gestures of three and more touchscreen fingers for itself
    /// while no visible window opts out. The macOS 27.0 SDK does not declare the property.
    func setTouchSystemGestures(_ on: Bool) {
        let key = "disablesDirectTouchSystemGestures"
        guard responds(to: NSSelectorFromString(key)) else { return }
        setValue(!on, forKey: key)
    }
}
#endif
