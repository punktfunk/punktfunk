// Apple Pencil → state-full wire pen samples (design/pen-tablet-input.md §7).
//
// Every sample carries the COMPLETE pen state (in-range/touching/buttons + all axes) — the
// host diffs consecutive samples and synthesizes down/up/button transitions itself, so a lost
// datagram self-heals and this file never sends edge events. Three sources feed one stream:
// UITouch contacts (with coalesced samples for full 240 Hz fidelity), hover (the view's
// Pencil-only recognizer, or under the pointer lock, where no recognizer fires, the window's
// own hover events, which carry no hover height), and UIPencilInteraction (squeeze and
// double-tap, which do what the Pencil settings in iPadOS pick — Apple Pencil has no eraser
// end or barrel buttons, so these gestures are how host apps get them). `PencilState` holds the
// range and axis rules; it is pure, so `swift test` runs it on macOS.
//
// HEARTBEAT (wire contract — see `PUNKTFUNK_PEN_TOUCH_TIMEOUT_MS` in punktfunk_core.h): while
// the pen is in range or touching, the last sample repeats every ≤100 ms even when nothing
// changed. UIKit is silent for a stationary Pencil, and the host force-releases the stroke after
// `PUNKTFUNK_PEN_TOUCH_TIMEOUT_MS` without samples (its dead-client failsafe) — the timer keeps a
// held stroke alive.

import Foundation
import PunktfunkCore

/// The Pencil's range and contact as wire state bits, plus the axis conversions. `PencilStream`
/// steps it with UIKit's events and the heartbeat's clock. Pure and on every platform, so
/// `swift test` runs its table (`PencilStateTests`).
struct PencilState {
    /// How long range held with neither contact nor hover waits to be claimed. A Pencil that
    /// sends neither in that time has gone.
    static let grace: TimeInterval = 0.15
    /// How long a hover from the window holds range without another hover. UIKit sends the
    /// window a hovering Pencil's position about 60 times a second and may send no exit:
    /// 0.25 s is 15 missed events.
    static let lapse: TimeInterval = 0.25
    private(set) var inRange = false
    private(set) var touching = false
    /// Squeeze held (wire BARREL1).
    var squeezeHeld = false
    /// A double-tap or squeeze switched to the eraser. Every sample carries it as the wire tool.
    var eraser = false
    /// This device has hovered, so a lift keeps range. Hardware that never hovers leaves range
    /// on lift, or the host would park a phantom hovering pen.
    private(set) var sawHover = false
    /// When a lift left range held with no contact; a hover or contact claims it. A Pencil
    /// pulled straight off the glass starts no hover, so no recognizer `.ended` ends that range.
    private(set) var unclaimedSince: TimeInterval?
    /// The Pencil has reported a roll other than 0. A model without barrel roll reports only 0.
    private(set) var rollSeen = false
    /// When the current hover leaves range unless another hover renews it. nil for a hover from
    /// the recognizer, which ends on its own.
    private(set) var lapsesAt: TimeInterval?

    var stateBits: UInt8 {
        var bits: UInt8 = 0
        if inRange || touching { bits |= UInt8(PUNKTFUNK_PEN_IN_RANGE) }
        if touching { bits |= UInt8(PUNKTFUNK_PEN_TOUCHING) }
        if squeezeHeld { bits |= UInt8(PUNKTFUNK_PEN_BARREL1) }
        return bits
    }

    var tool: UInt8 { UInt8(eraser ? PUNKTFUNK_PEN_TOOL_ERASER : PUNKTFUNK_PEN_TOOL_PEN) }

    mutating func contact() {
        touching = true
        inRange = true
        unclaimedSince = nil
        lapsesAt = nil
    }

    mutating func lift(at now: TimeInterval) {
        touching = false
        inRange = sawHover
        unclaimedSince = sawHover ? now : nil
    }

    /// A hover takes range until `lapsesAt`, or until its end when nil, and returns true. While
    /// the Pencil touches, a hover changes nothing and returns false: UIKit can send one hover
    /// just before a contact ends, at the spot the Pencil hovered before the contact began.
    @discardableResult
    mutating func hover(lapsesAt: TimeInterval? = nil) -> Bool {
        guard !touching else { return false }
        sawHover = true
        inRange = true
        unclaimedSince = nil
        self.lapsesAt = lapsesAt
        return true
    }

    /// A hover whose source fell silent without an end now lapses at `at` unless another hover
    /// renews it. A stroke, a lift's grace or a lapse already set is left alone.
    mutating func lapseHover(at: TimeInterval) {
        guard inRange, !touching, unclaimedSince == nil, lapsesAt == nil else { return }
        lapsesAt = at
    }

    /// This device has hovered, and no hover holds range now. Read at a contact, it says the
    /// hover ended before the contact began.
    var hoverEnded: Bool { sawHover && (!inRange || unclaimedSince != nil) }

    /// Range went unclaimed for `grace`, or a hover lapsed: the heartbeat leaves it.
    func rangeExpired(at now: TimeInterval) -> Bool {
        if let lapsesAt, now >= lapsesAt { return true }
        return unclaimedSince.map { now - $0 >= Self.grace } ?? false
    }

    mutating func leave() {
        touching = false
        inRange = false
        unclaimedSince = nil
        lapsesAt = nil
    }

    /// Session stop: out of range, the device forgotten, and the pen back from the eraser.
    mutating func reset() {
        leave()
        sawHover = false
        squeezeHeld = false
        eraser = false
        rollSeen = false
    }

    /// Roll in wire degrees, unknown until the Pencil reports one other than 0.
    mutating func roll(_ radians: CGFloat) -> UInt16 {
        if radians != 0 { rollSeen = true }
        return rollSeen ? Self.rollDeg(radians) : UInt16(PUNKTFUNK_PEN_ANGLE_UNKNOWN)
    }

    /// Altitude (π/2 = perpendicular) → wire tilt-from-normal in degrees, 0...90.
    static func tiltDeg(altitude: CGFloat) -> UInt8 {
        UInt8((90 - altitude * 180 / .pi).rounded().clamped(to: 0...90))
    }

    /// Apple azimuth (0 = cap end along the view's +x axis, growing clockwise, y-down) → wire
    /// azimuth (0 = cap end toward screen-up, clockwise): +90°.
    static func azimuthDeg(_ apple: CGFloat) -> UInt16 {
        let deg = (apple * 180 / .pi + 90).truncatingRemainder(dividingBy: 360)
        return UInt16((deg + 360).truncatingRemainder(dividingBy: 360).rounded()) % 360
    }

    /// A host-mode pixel coordinate as 0...1 across `span` pixels, sub-pixel kept (the wire's f32).
    static func norm(_ px: CGFloat, span: CGFloat) -> Float {
        let last = max(span - 1, 1)
        return Float(px.clamped(to: 0...last) / last)
    }

    /// Pencil Pro roll (radians, −π...π, counter-clockwise) → wire barrel roll 0...359°,
    /// clockwise: the flip WebKit makes for pointer-event `twist`.
    private static func rollDeg(_ roll: CGFloat) -> UInt16 {
        let deg = (-roll * 180 / .pi).truncatingRemainder(dividingBy: 360)
        return UInt16(((deg + 360).truncatingRemainder(dividingBy: 360)).rounded()) % 360
    }
}

/// Which Pencil contacts go to the pen plane. A contact keeps the route it began on: the host may
/// offer or withdraw its pen while the Pencil is down.
struct PencilRoute {
    /// The host takes pen input. Turning it off ends the pen's part of a contact under way, and
    /// the next contact is a finger.
    var on = false {
        didSet { if !on { contacts.removeAll() } }
    }
    private var contacts: Set<ObjectIdentifier> = []

    /// Whether `touch` is a pen contact. `began` decides it, `ended` forgets it.
    mutating func isPen(_ touch: ObjectIdentifier, began: Bool, ended: Bool) -> Bool {
        if began, on { contacts.insert(touch) }
        return ended ? contacts.remove(touch) != nil : contacts.contains(touch)
    }
}

#if os(iOS) || os(visionOS)
import UIKit

final class PencilStream: NSObject {
    enum Phase { case down, move, up, cancel }

    /// One assembled batch (≤ `PUNKTFUNK_PEN_BATCH_MAX` samples) ready for the connection.
    var send: (([PunktfunkPenSample]) -> Void)?
    /// View-space point → unrounded 0...1 video coordinates, through the letterbox mapping the
    /// touch path uses. nil until a mode is negotiated; samples are dropped then.
    var videoNorm: ((CGPoint) -> (Float, Float)?)?

    private var state = PencilState()
    /// See `PencilState.hoverEnded`: the first-contact log line reads it.
    var hoverEnded: Bool { state.hoverEnded }
    /// In range or touching on the pen plane.
    var inRange: Bool { state.inRange || state.touching }
    private var last = PencilStream.idleSample()
    private var heartbeat: Timer?
    /// When the last batch (event or keepalive) went out — the heartbeat tick's idle test.
    private var lastSendTs: TimeInterval = 0

    // MARK: - Contact path (UITouch, `.pencil` only)

    func touches(_ touches: Set<UITouch>, event: UIEvent?, phase: Phase, in view: UIView) {
        // At most one Pencil exists; a set with several is UIKit batching phases of the same
        // stylus — the last one carries the freshest state.
        guard let touch = touches.max(by: { $0.timestamp < $1.timestamp }) else { return }
        switch phase {
        case .down, .move:
            state.contact()
            // Coalesced samples restore the Pencil's full capture rate (UIKit delivers at
            // display cadence); oldest first, `dt_us` preserving their spacing. The whole run
            // is kept — emit() splits anything over the wire's batch cap.
            let raw = event?.coalescedTouches(for: touch) ?? [touch]
            var batch: [PunktfunkPenSample] = []
            var prevTs: TimeInterval?
            for t in raw {
                guard let s = contactSample(t, in: view, prevTs: prevTs) else { continue }
                prevTs = t.timestamp
                batch.append(s)
            }
            emit(batch)
        case .up:
            // Hover hardware lifts back to hover until `PencilState.grace` runs out unclaimed.
            // Otherwise a lift IS the range exit (mirror of the host's GameStream heuristic).
            state.lift(at: CACurrentMediaTime())
            var s = last
            s.pressure = 0
            s.state = state.stateBits
            if let posSample = contactSample(touch, in: view, prevTs: nil) {
                s.x = posSample.x
                s.y = posSample.y
            }
            emit([s])
        case .cancel:
            release()
        }
    }

    // MARK: - Hover path (the view's Pencil-only recognizer, or the window's hover events)

    /// The recognizer admits `.pencil` only, so every event is the Pencil. `zOffset` is just
    /// the distance: it never decides whose hover this is.
    func hover(_ r: UIHoverGestureRecognizer, in view: UIView) {
        switch r.state {
        case .began, .changed:
            var roll: CGFloat?
            if #available(iOS 17.5, *) { roll = r.rollAngle }
            hover(
                at: r.location(in: view), zOffset: r.zOffset, altitude: r.altitudeAngle,
                azimuth: r.azimuthAngle(in: view), roll: roll, lapsesAt: nil)
        case .ended, .cancelled, .failed:
            // A hover that ends on contact leaves the stroke alone.
            if state.inRange, !state.touching { release() }
        default:
            break
        }
    }

    #if os(iOS)
    /// A Pencil hover from the window that the view's Pencil recognizer did not act on, as under
    /// the pointer lock. `phase` is the touch's phase as the window received it. UITouch has no
    /// hover height, so the distance stays unknown. UIKit may send the window no exit, so each
    /// hover holds range for `PencilState.lapse` only.
    func hover(_ t: UITouch, phase: UITouch.Phase, in view: UIView) {
        switch phase {
        case .regionEntered, .regionMoved:
            // No altitude leaves both angles unknown rather than flat on the glass.
            let angled = t.altitudeAngle > 0
            var roll: CGFloat?
            if #available(iOS 17.5, *) { roll = t.rollAngle }
            hover(
                at: t.location(in: view), zOffset: nil,
                altitude: angled ? t.altitudeAngle : nil,
                azimuth: angled ? t.azimuthAngle(in: view) : nil, roll: roll,
                lapsesAt: CACurrentMediaTime() + PencilState.lapse)
        case .regionExited, .cancelled:
            if state.inRange, !state.touching { release() }
        default:
            break
        }
    }
    #endif

    /// The recognizer fell silent without an end, as when the scene takes the pointer lock: its
    /// hover lapses unless the window renews it.
    func lapseHover() { state.lapseHover(at: CACurrentMediaTime() + PencilState.lapse) }

    /// One hover reading → an in-range sample, once a mode is negotiated. A hover while the
    /// Pencil touches sends nothing; the contact's own end lifts the tip. A nil reading goes out
    /// as unknown.
    private func hover(
        at point: CGPoint, zOffset: CGFloat?, altitude: CGFloat?, azimuth: CGFloat?,
        roll: CGFloat?, lapsesAt: TimeInterval?
    ) {
        guard let (x, y) = videoNorm?(point), state.hover(lapsesAt: lapsesAt) else { return }
        var s = PencilStream.idleSample()
        s.state = state.stateBits
        s.x = x
        s.y = y
        if let zOffset { s.distance = UInt16((zOffset.clamped(to: 0...1) * 65534).rounded()) }
        if let altitude { s.tilt_deg = PencilState.tiltDeg(altitude: altitude) }
        if let azimuth { s.azimuth_deg = PencilState.azimuthDeg(azimuth) }
        if let roll { s.roll_deg = state.roll(roll) }
        emit([s])
    }

    // MARK: - Lifecycle

    /// Session stop / view teardown: leave range so the host lifts anything held.
    func reset() {
        if state.inRange || state.touching { release() }
        state.reset()
    }

    private func release() {
        state.leave()
        var s = last
        s.pressure = 0
        s.state = 0
        emit([s])
    }

    // MARK: - Sample assembly

    /// One contact sample at the Pencil's precise location, which Apple recommends for drawing.
    private func contactSample(
        _ t: UITouch, in view: UIView, prevTs: TimeInterval?
    ) -> PunktfunkPenSample? {
        guard let (x, y) = videoNorm?(t.preciseLocation(in: view)) else { return nil }
        var s = PencilStream.idleSample()
        s.state = state.stateBits
        s.x = x
        s.y = y
        // maximumPossibleForce is 0 until the system knows the stylus — full force then
        // (binary-stylus semantics, matching the host's unknown-pressure rule).
        let maxForce = t.maximumPossibleForce
        s.pressure =
            maxForce > 0
            ? UInt16((Double(t.force / maxForce).clamped(to: 0...1) * 65535).rounded())
            : UInt16.max
        s.distance = 0
        s.tilt_deg = PencilState.tiltDeg(altitude: t.altitudeAngle)
        s.azimuth_deg = PencilState.azimuthDeg(t.azimuthAngle(in: view))
        if #available(iOS 17.5, *) { s.roll_deg = state.roll(t.rollAngle) }
        if let prevTs {
            s.dt_us = UInt16(((t.timestamp - prevTs) * 1_000_000).clamped(to: 0...65535))
        }
        return s
    }

    /// Sends `batch` with the current tool. A tool change in range makes the host re-enter the pen.
    private func emit(_ batch: [PunktfunkPenSample]) {
        guard !batch.isEmpty else { return }
        let batch = batch.map { sample -> PunktfunkPenSample in
            var s = sample
            s.tool = state.tool
            return s
        }
        last = batch[batch.count - 1]
        last.dt_us = 0
        // A run longer than the wire's batch cap is SPLIT into consecutive sends, never
        // truncated (the send_pen contract): an over-cap run means the main thread hitched
        // past a frame of 240 Hz samples, and dropping its head would notch exactly the
        // stroke geometry a drawing app can least afford to lose.
        var start = 0
        while start < batch.count {
            let end = min(start + Int(PUNKTFUNK_PEN_BATCH_MAX), batch.count)
            send?(Array(batch[start..<end]))
            start = end
        }
        lastSendTs = CACurrentMediaTime()
        syncHeartbeat()
    }

    /// The ≤100 ms keepalive while in range (see the file header): ONE long-lived 50 ms timer
    /// in `.common` run-loop mode, armed on range entry and torn down on exit. `.default`-mode
    /// scheduling pauses during run-loop tracking, where a stationary pen would silently cross
    /// the host's `PUNKTFUNK_PEN_TOUCH_TIMEOUT_MS` force-release mid-stroke. The tick resends
    /// only after ≥50 ms of send silence, so an active stroke costs nothing and the worst-case
    /// gap stays ≈100 ms — the wire bound. The tick also ends a lift no hover claimed, and a
    /// hover that lapsed.
    private func syncHeartbeat() {
        guard state.inRange || state.touching else {
            heartbeat?.invalidate()
            heartbeat = nil
            return
        }
        guard heartbeat == nil else { return }
        let timer = Timer(timeInterval: 0.05, repeats: true) { [weak self] t in
            guard let self, self.state.inRange || self.state.touching else {
                t.invalidate()
                self?.heartbeat = nil
                return
            }
            if self.state.rangeExpired(at: CACurrentMediaTime()) {
                self.release()
                return
            }
            if CACurrentMediaTime() - self.lastSendTs >= 0.05 {
                self.send?([self.last])
                self.lastSendTs = CACurrentMediaTime()
            }
        }
        heartbeat = timer
        RunLoop.main.add(timer, forMode: .common)
    }

    /// All-unknown baseline: sentinel angles/distance, tool = pen until `emit` sets it.
    private static func idleSample() -> PunktfunkPenSample {
        PunktfunkPenSample(
            x: 0, y: 0, pressure: 0,
            distance: UInt16(PUNKTFUNK_PEN_DISTANCE_UNKNOWN),
            azimuth_deg: UInt16(PUNKTFUNK_PEN_ANGLE_UNKNOWN),
            roll_deg: UInt16(PUNKTFUNK_PEN_ANGLE_UNKNOWN),
            dt_us: 0, state: 0,
            tool: UInt8(PUNKTFUNK_PEN_TOOL_PEN),
            tilt_deg: UInt8(PUNKTFUNK_PEN_TILT_UNKNOWN),
            _reserved: (0, 0, 0))
    }
}

#if os(iOS)
// Squeeze and double-tap follow the Pencil settings in iPadOS: the eraser choice flips the tool,
// off sends nothing, and any other choice is a barrel button (squeeze holds 1, double-tap clicks
// 2). iOS only: the visionOS 27 SDK marks UIPencilInteraction visionOS 26.2+, above the visionOS
// 26 deployment target.
extension PencilStream: UIPencilInteractionDelegate {
    /// A squeeze set to run a shortcut is iPadOS's own, so it sends nothing too.
    @available(iOS 17.5, *)
    func pencilInteraction(
        _ interaction: UIPencilInteraction, didReceiveSqueeze squeeze: UIPencilInteraction.Squeeze
    ) {
        let action = UIPencilInteraction.preferredSqueezeAction
        switch squeeze.phase {
        case .began:
            guard ![.ignore, .switchEraser, .runSystemShortcut].contains(action) else { return }
            state.squeezeHeld = true
        case .ended, .cancelled:
            if squeeze.phase == .ended, action == .switchEraser { switchEraser() }
            guard state.squeezeHeld else { return }
            state.squeezeHeld = false
        default:
            return
        }
        guard state.inRange || state.touching else { return }
        var s = last
        s.state = state.stateBits
        emit([s])
    }

    func pencilInteractionDidTap(_ interaction: UIPencilInteraction) {
        switch UIPencilInteraction.preferredTapAction {
        case .ignore:
            return
        case .switchEraser:
            switchEraser()
        default:
            guard state.inRange || state.touching else { return }
            // A momentary barrel-2 click: press + release as two state-full samples in ONE
            // batch — the host's tracker emits the button press and release in order.
            var press = last
            press.state = state.stateBits | UInt8(PUNKTFUNK_PEN_BARREL2)
            var releaseS = last
            releaseS.state = state.stateBits
            emit([press, releaseS])
        }
    }

    /// Flips between the pen and the eraser. Out of range, the next sample carries the switch.
    private func switchEraser() {
        state.eraser.toggle()
        guard state.inRange || state.touching else { return }
        var s = last
        s.state = state.stateBits
        emit([s])
    }
}
#endif
#endif
