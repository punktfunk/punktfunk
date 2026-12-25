// The PS VR2 as bytes, over the core's `punktfunk_psvr2_*`: the head tracker, the gaze parser,
// the control requests the transport may send and the lens calibration. No USB here: the
// transport reads the reports and stamps each with its arrival on one monotonic ns clock.

#if os(macOS)
import Foundation
import PunktfunkCore
import simd

/// Why the tracker did not take a report. A refused report changes nothing.
public enum Psvr2Refusal: Error, Equatable {
    /// Shorter than its layout, or without its signature.
    case parse
    /// Not newer than the last report taken.
    case outOfOrder
    /// A pose report over 500 ms older than the motion stream: left in the endpoint from before.
    case stale
    /// A motion report that ends inside a sample.
    case truncated
    /// A pose report with no unit quaternion or a position past 100 m.
    case badPose
    /// The report's headset time is out of step with its arrival. Three in a row from one stream
    /// start a new tracker, with a new `trackingGeneration`.
    case outOfStep
    /// The core refused the call itself, with this `PunktfunkStatus`.
    case status(Int32)

    init(status: Int32, refused: UInt8) {
        guard status == PUNKTFUNK_STATUS_BAD_PACKET.rawValue else {
            self = .status(status)
            return
        }
        switch Int32(refused) {
        case PUNKTFUNK_PSVR2_REFUSED_OUT_OF_ORDER: self = .outOfOrder
        case PUNKTFUNK_PSVR2_REFUSED_STALE: self = .stale
        case PUNKTFUNK_PSVR2_REFUSED_TRUNCATED: self = .truncated
        case PUNKTFUNK_PSVR2_REFUSED_BAD_POSE: self = .badPose
        case PUNKTFUNK_PSVR2_REFUSED_OUT_OF_STEP: self = .outOfStep
        default: self = .parse
        }
    }
}

/// What a motion report says about the headset.
public struct Psvr2Status: Sendable, Equatable {
    /// The DisplayPort receiver's state; 0 not ready.
    public var displayLink: UInt8
    public var worn: Bool
    /// The function button under the visor is held.
    public var functionButton: Bool
    /// The IPD dial, 59 to 72 mm.
    public var ipdMM: UInt8
}

/// The head at one moment, in OpenVR's tracking space. Height 0 is the floor, where the core
/// assumes it; sideways the origin is where the headset's own tracker put it.
public struct Psvr2Pose: Sendable, Equatable {
    /// Changes when the tracker jumps: a picture drawn for another generation must not be turned
    /// to this one.
    public var trackingGeneration: UInt64
    /// How far the asked moment lies past the pose report the answer starts from.
    public var poseAgeNs: Int64
    /// The centre between the eyes. Its height jumps when the headset first goes on and when a
    /// player who put it on sitting has stood up; `trackingGeneration` stays.
    public var position: SIMD3<Float>
    /// Turns head axes into tracking axes.
    public var orientation: simd_quatf
    /// m/s; nil until measured.
    public var linearVelocity: SIMD3<Float>?
    /// rad/s as axis × rate; nil until measured.
    public var angularVelocity: SIMD3<Float>?
    /// Carried on by motion samples. False until they arrive: the pose is the last pose report.
    public var predicted: Bool
}

/// One PS VR2 head tracker. Feed it from the USB threads; ask `pose(at:)` from one real-time
/// thread, the presenter's.
public final class Psvr2Tracker: @unchecked Sendable {
    let handle: OpaquePointer
    /// Nil unless a developer asked for one. It ends when the tracker goes, with the session.
    let recording: VrRecording?

    public convenience init?() { self.init(recording: .asked()) }

    init?(recording: VrRecording?) {
        guard let h = punktfunk_psvr2_headset_new() else { return nil }
        (handle, self.recording) = (h, recording)
    }

    deinit {
        recording?.end()
        punktfunk_psvr2_headset_free(handle)
    }

    /// Take one pose report (interface 3, bulk `0x83`) that arrived at `arrivalNs`. Open the
    /// motion stream first: a stale pose is then refused.
    public func feedPose(_ report: some ContiguousBytes, arrivalNs: Int64) throws {
        var refused: UInt8 = 0
        let rc = report.withUnsafeBytes { b in
            defer { recording?.write(.pose, b, at: arrivalNs) }
            return punktfunk_psvr2_headset_feed_pose(
                handle, b.baseAddress?.assumingMemoryBound(to: UInt8.self), UInt(b.count),
                arrivalNs, &refused)
        }
        guard rc == PUNKTFUNK_STATUS_OK.rawValue else {
            throw Psvr2Refusal(status: rc, refused: refused)
        }
    }

    /// Take one motion report (interface 7 alternate 1, interrupt `0x88`) that arrived at
    /// `arrivalNs`, and return what it says about the headset. Not for a real-time thread.
    @discardableResult
    public func feedMotion(_ report: some ContiguousBytes, arrivalNs: Int64) throws -> Psvr2Status {
        var refused: UInt8 = 0
        var s = PunktfunkPsvr2Status()
        let rc = report.withUnsafeBytes { b in
            defer { recording?.write(.motion, b, at: arrivalNs) }
            return punktfunk_psvr2_headset_feed_motion(
                handle, b.baseAddress?.assumingMemoryBound(to: UInt8.self), UInt(b.count),
                arrivalNs, &s, &refused)
        }
        guard rc == PUNKTFUNK_STATUS_OK.rawValue else {
            throw Psvr2Refusal(status: rc, refused: refused)
        }
        return Psvr2Status(
            displayLink: s.display_link, worn: s.worn != 0, functionButton: s.function_button != 0,
            ipdMM: s.ipd_mm)
    }

    /// The head predicted for `ns`, on the clock the arrival times use; nil before the first pose
    /// report and 500 ms after the last. Takes no lock beyond the tracker's own and allocates
    /// nothing.
    public func pose(at ns: Int64) -> Psvr2Pose? {
        var p = PunktfunkPsvr2Pose()
        guard punktfunk_psvr2_headset_pose_at(handle, ns, &p) == PUNKTFUNK_STATUS_OK.rawValue else {
            return nil
        }
        let flags = Int32(p.flags)
        return Psvr2Pose(
            trackingGeneration: p.tracking_generation, poseAgeNs: p.pose_age_ns,
            position: vec3(p.position), orientation: quat(p.orientation),
            linearVelocity: flags & PUNKTFUNK_PSVR2_LINEAR_VELOCITY != 0
                ? vec3(p.linear_velocity) : nil,
            angularVelocity: flags & PUNKTFUNK_PSVR2_ANGULAR_VELOCITY != 0
                ? vec3(p.angular_velocity) : nil,
            predicted: flags & PUNKTFUNK_PSVR2_PREDICTED != 0)
    }
}

/// One eye as the headset measures it, in tracking axes; nil where the headset marks the value
/// invalid.
public struct Psvr2Eye: Sendable, Equatable {
    /// Unit gaze direction.
    public var direction: SIMD3<Float>?
    /// Where the gaze starts, millimetres.
    public var originMM: SIMD3<Float>?
    public var pupilDiameterMM: Float?
    /// True while the eye is closed.
    public var blink: Bool?

    init(_ c: PunktfunkPsvr2Eye) {
        let has = { (bit: Int32) in Int32(c.valid) & bit != 0 }
        direction = has(PUNKTFUNK_PSVR2_EYE_DIRECTION) ? vec3(c.direction) : nil
        originMM = has(PUNKTFUNK_PSVR2_EYE_ORIGIN) ? vec3(c.origin_mm) : nil
        pupilDiameterMM = has(PUNKTFUNK_PSVR2_EYE_PUPIL) ? c.pupil_diameter_mm : nil
        blink = has(PUNKTFUNK_PSVR2_EYE_BLINK) ? c.blink != 0 : nil
    }
}

/// Which values are there. A gaze is personal, so no value reaches a log.
extension Psvr2Eye: CustomStringConvertible, CustomDebugStringConvertible, CustomReflectable {
    public var description: String {
        let there = [
            ("direction", direction != nil), ("originMM", originMM != nil),
            ("pupilDiameterMM", pupilDiameterMM != nil), ("blink", blink != nil),
        ]
        return "Psvr2Eye(has: \(there.filter(\.1).map(\.0)))"
    }
    public var debugDescription: String { description }
    public var customMirror: Mirror { Mirror(self, children: [:]) }
}

/// One gaze report.
public struct Psvr2Gaze: Sendable, Equatable {
    public var left: Psvr2Eye
    public var right: Psvr2Eye
    /// Both eyes together, a unit direction.
    public var combinedDirection: SIMD3<Float>?
    /// The headset's convergence flag: a hint, not the validity of the whole sample.
    public var valid: Bool
    /// The headset's own microsecond stamp, on the clock of its motion samples.
    public var timestampUs: UInt32
}

/// Swift prints every field of a C struct too.
extension PunktfunkPsvr2Eye: @retroactive CustomStringConvertible,
    @retroactive CustomDebugStringConvertible, @retroactive CustomReflectable
{
    public var description: String { "PunktfunkPsvr2Eye(valid: \(valid))" }
    public var debugDescription: String { description }
    public var customMirror: Mirror { Mirror(self, children: [:]) }
}

/// As `PunktfunkPsvr2Eye`.
extension PunktfunkPsvr2Gaze: @retroactive CustomStringConvertible,
    @retroactive CustomDebugStringConvertible, @retroactive CustomReflectable
{
    public var description: String {
        "PunktfunkPsvr2Gaze(left: \(left), right: \(right), combined_valid: \(combined_valid))"
    }
    public var debugDescription: String { description }
    public var customMirror: Mirror { Mirror(self, children: [:]) }
}

/// Which values are there, as in `Psvr2Eye`.
extension Psvr2Gaze: CustomStringConvertible, CustomDebugStringConvertible, CustomReflectable {
    public var description: String {
        "Psvr2Gaze(left: \(left), right: \(right), combined: \(combinedDirection != nil), "
            + "valid: \(valid), timestampUs: \(timestampUs))"
    }
    public var debugDescription: String { description }
    public var customMirror: Mirror { Mirror(self, children: [:]) }
}

/// The headset's lens calibration: Monado's parameters, per eye an x and y offset, then per eye
/// a rotation's cosine and sine.
public struct Psvr2Distortion: Sendable, Equatable {
    /// Left x, left y, right x, right y, left cos, left sin, right cos, right sin.
    public var params: SIMD8<Float>
    /// The calibration block's version. Under 4, `params` are the fallback lens offsets.
    public var version: UInt8
}

/// What the tracking cameras deliver (`Psvr2Reports.cameraModeRequest`).
public enum Psvr2CameraMode: UInt32, Sendable {
    case off = 0
    /// The two bottom cameras side by side, 640 × 640 each.
    case bottomPair = 1
    /// Controller tracking: short exposures, top and bottom pairs in turn.
    case controllers = 4
}

/// The headset's reports and requests that are not the tracker's.
public enum Psvr2Reports {
    /// Parse one gaze report (interface 5, bulk `0x85`); nil for a short or foreign one.
    public static func parseGaze(_ report: some ContiguousBytes) -> Psvr2Gaze? {
        var g = PunktfunkPsvr2Gaze()
        let rc = report.withUnsafeBytes { b in
            punktfunk_psvr2_parse_gaze(
                b.baseAddress?.assumingMemoryBound(to: UInt8.self), UInt(b.count), &g)
        }
        guard rc == PUNKTFUNK_STATUS_OK.rawValue else { return nil }
        return Psvr2Gaze(
            left: Psvr2Eye(g.left), right: Psvr2Eye(g.right),
            combinedDirection: g.combined_valid != 0 ? vec3(g.combined_direction) : nil,
            valid: g.valid != 0, timestampUs: g.timestamp_us)
    }

    /// Parse the lens calibration: the bytes the GET of report `0x8F` returned after its 8-byte
    /// header. Nil for fewer than 40.
    public static func parseDistortion(_ payload: some ContiguousBytes) -> Psvr2Distortion? {
        var d = PunktfunkPsvr2Distortion()
        let rc = payload.withUnsafeBytes { b in
            punktfunk_psvr2_parse_distortion(
                b.baseAddress?.assumingMemoryBound(to: UInt8.self), UInt(b.count), &d)
        }
        guard rc == PUNKTFUNK_STATUS_OK.rawValue else { return nil }
        let p = d.params
        return Psvr2Distortion(
            params: SIMD8(p.0, p.1, p.2, p.3, p.4, p.5, p.6, p.7), version: d.version)
    }

    /// The vendor SET of report `0x12` that sets the panel's brightness, 0...1, for the
    /// transport's `Psvr2Request.brightness(packet:)`. Nil when not finite.
    public static func brightnessRequest(_ brightness: Float) -> Data? {
        request { punktfunk_psvr2_brightness_request(brightness, $0, $1, $2) }
    }

    /// The same for one of the panel's 32 levels, 0 to 31.
    static func brightnessRequest(level: Int) -> Data { brightnessRequest(Float(level) / 31)! }

    /// The vendor SET of report `0x0B` that starts the tracking cameras in `mode`, for the
    /// transport's `Psvr2Request.cameraMode(packet:)`. Claim interface 6 before a mode other
    /// than `.off`.
    public static func cameraModeRequest(_ mode: Psvr2CameraMode) -> Data {
        // Every `Psvr2CameraMode` is a mode the core takes.
        request { punktfunk_psvr2_camera_mode_request(mode.rawValue, $0, $1, $2) }!
    }

    private static func request(
        _ build: (UnsafeMutablePointer<UInt8>, UInt, UnsafeMutablePointer<UInt>) -> Int32
    ) -> Data? {
        var buf = [UInt8](repeating: 0, count: Int(PUNKTFUNK_PSVR2_REQUEST_MAX))
        var len: UInt = 0
        let rc = buf.withUnsafeMutableBufferPointer { b in
            build(b.baseAddress!, UInt(b.count), &len)
        }
        // Every request fits `PUNKTFUNK_PSVR2_REQUEST_MAX`: only a refused argument fails.
        return rc == PUNKTFUNK_STATUS_OK.rawValue ? Data(buf[..<Int(len)]) : nil
    }
}
#endif
