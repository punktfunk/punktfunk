// What a VR session carries across the C ABI, as Swift values: the headset a connect describes,
// the state this client sends and each frame's render pose.
// Space is OpenVR's tracking space: metres, right-handed, +x right, +y up, -z forward.

import PunktfunkCore
import simd

/// The headset a VR connect describes to the host (`PunktfunkConnection(vrHeadset:)`). The
/// panel's size and current rate are the connect's mode, both eyes side by side.
public struct VrHeadset: Sendable, Equatable {
    /// Each eye's tangents as OpenVR's `GetProjectionRaw` gives them: left, right, top, bottom.
    public var leftProjection: SIMD4<Float>
    public var rightProjection: SIMD4<Float>
    /// Each eye's offset from the head, metres.
    public var leftEyeOffset: SIMD3<Float>
    public var rightEyeOffset: SIMD3<Float>
    /// Refresh rates the panel offers, millihertz; the core takes the first 8.
    public var refreshMilliHz: [UInt32]
    /// The panel's peak over SDR white.
    public var peakOverSdrWhite: Float
    public var gaze: Bool
    /// The strongest shape this client reads (`CONTEXT.md`), along x and along y; zero asks for flat
    /// pictures.
    public var strongestShape: SIMD2<Float>

    public init(
        leftProjection: SIMD4<Float>, rightProjection: SIMD4<Float>,
        leftEyeOffset: SIMD3<Float>, rightEyeOffset: SIMD3<Float>,
        refreshMilliHz: [UInt32], peakOverSdrWhite: Float = 1,
        gaze: Bool = false, strongestShape: SIMD2<Float> = .zero
    ) {
        self.leftProjection = leftProjection
        self.rightProjection = rightProjection
        self.leftEyeOffset = leftEyeOffset
        self.rightEyeOffset = rightEyeOffset
        self.refreshMilliHz = refreshMilliHz
        self.peakOverSdrWhite = peakOverSdrWhite
        self.gaze = gaze
        self.strongestShape = strongestShape
    }

    /// Writes this headset into the connect options' VR fields.
    func apply(to o: inout PunktfunkConnectOpts) {
        let (l, r) = (leftProjection, rightProjection)
        o.vr_projection = (l[0], l[1], l[2], l[3], r[0], r[1], r[2], r[3])
        let (a, b) = (leftEyeOffset, rightEyeOffset)
        o.vr_eye_offset = (a.x, a.y, a.z, b.x, b.y, b.z)
        let rate = { (i: Int) in i < refreshMilliHz.count ? refreshMilliHz[i] : 0 }
        o.vr_refresh_mhz = (rate(0), rate(1), rate(2), rate(3), rate(4), rate(5), rate(6), rate(7))
        o.vr_peak_over_sdr_white = peakOverSdrWhite
        o.vr_devices = gaze ? UInt8(PUNKTFUNK_VR_GAZE) : 0
        o.vr_strongest_shape = (strongestShape.x, strongestShape.y)
        o.vr_headset = 1
    }
}

typealias CVec3 = (Float, Float, Float)
typealias CQuat = (Float, Float, Float, Float)

func vec3(_ t: CVec3) -> SIMD3<Float> { SIMD3(t.0, t.1, t.2) }
func cVec3(_ v: SIMD3<Float>) -> CVec3 { (v.x, v.y, v.z) }
/// The wire's quaternion order is `w, x, y, z`.
func quat(_ t: CQuat) -> simd_quatf { simd_quatf(ix: t.1, iy: t.2, iz: t.3, r: t.0) }
func cQuat(_ q: simd_quatf) -> CQuat { (q.real, q.imag.x, q.imag.y, q.imag.z) }

/// Where one tracked device is and how it moves: m/s, and rad/s as axis × rate.
public struct VrBody: Sendable, Equatable {
    public enum Tracking: UInt8, Sendable {
        case lost = 0, tracked, rotationOnly, outOfRange
    }

    public var position: SIMD3<Float>
    public var orientation: simd_quatf
    public var linearVelocity: SIMD3<Float>
    public var angularVelocity: SIMD3<Float>
    public var tracking: Tracking

    public init(
        position: SIMD3<Float>, orientation: simd_quatf,
        linearVelocity: SIMD3<Float> = .zero, angularVelocity: SIMD3<Float> = .zero,
        tracking: Tracking = .tracked
    ) {
        self.position = position
        self.orientation = orientation
        self.linearVelocity = linearVelocity
        self.angularVelocity = angularVelocity
        self.tracking = tracking
    }

    var c: PunktfunkVrBody {
        PunktfunkVrBody(
            position: cVec3(position), orientation: cQuat(orientation),
            linear_velocity: cVec3(linearVelocity), angular_velocity: cVec3(angularVelocity),
            tracking: tracking.rawValue, reserved: (0, 0, 0))
    }
}

/// Both eyes: each gaze a unit vector in head space, each openness 0 closed to 1 open; nil
/// while the tracker has no reading.
public struct VrEyes: Sendable, Equatable {
    public var leftGaze: SIMD3<Float>?
    public var rightGaze: SIMD3<Float>?
    public var leftOpenness: Float?
    public var rightOpenness: Float?
    /// When the headset's report reached this client, in host time. 0 is no time, and a gaze
    /// without a time is no gaze.
    public var measuredNs: UInt64

    public init(
        measuredNs: UInt64, leftGaze: SIMD3<Float>? = nil, rightGaze: SIMD3<Float>? = nil,
        leftOpenness: Float? = nil, rightOpenness: Float? = nil
    ) {
        self.measuredNs = measuredNs
        self.leftGaze = leftGaze
        self.rightGaze = rightGaze
        self.leftOpenness = leftOpenness
        self.rightOpenness = rightOpenness
    }

    var c: PunktfunkVrEyes {
        let bit = { (on: Bool, b: Int32) in on ? UInt8(b) : 0 }
        return PunktfunkVrEyes(
            gaze: (cVec3(leftGaze ?? .zero), cVec3(rightGaze ?? .zero)),
            openness: (leftOpenness ?? 0, rightOpenness ?? 0),
            valid: bit(leftGaze != nil, PUNKTFUNK_VR_EYE_LEFT_GAZE)
                | bit(rightGaze != nil, PUNKTFUNK_VR_EYE_RIGHT_GAZE)
                | bit(leftOpenness != nil, PUNKTFUNK_VR_EYE_LEFT_OPENNESS)
                | bit(rightOpenness != nil, PUNKTFUNK_VR_EYE_RIGHT_OPENNESS),
            reserved: (0, 0, 0))
    }
}

/// Which values are there. A gaze is personal, so no value reaches a log.
extension VrEyes: CustomStringConvertible, CustomDebugStringConvertible, CustomReflectable {
    public var description: String { "VrEyes(valid: \(c.valid), measuredNs: \(measuredNs))" }
    public var debugDescription: String { description }
    public var customMirror: Mirror { Mirror(self, children: [:]) }
}

/// Swift prints every field of a C struct too. `PunktfunkVrState` prints its eyes through this.
extension PunktfunkVrEyes: @retroactive CustomStringConvertible,
    @retroactive CustomDebugStringConvertible, @retroactive CustomReflectable
{
    public var description: String { "PunktfunkVrEyes(valid: \(valid))" }
    public var debugDescription: String { description }
    public var customMirror: Mirror { Mirror(self, children: [:]) }
}

/// Everything this client knows at one instant but the controllers, which `SenseControllers` adds
/// to the C struct: for `PunktfunkConnection.sendVrState`. The core numbers the states.
public struct VrState: Sendable, Equatable {
    /// The poses' stamp, in host time: this client's clock plus the connection's clock offset.
    /// SteamVR carries the poses from it, so a stamp before their own instant carries them further.
    public var poseNs: UInt64
    /// Frame shown to light leaving the panel; 0 not measured.
    public var photonLatencyUs: UInt32
    /// The distance between the lens centres, metres; 0 not measured.
    public var lensDistanceM: Float
    public var head: VrBody?
    public var eyes: VrEyes?

    public init(
        poseNs: UInt64, photonLatencyUs: UInt32 = 0, lensDistanceM: Float = 0,
        head: VrBody? = nil, eyes: VrEyes? = nil
    ) {
        self.poseNs = poseNs
        self.photonLatencyUs = photonLatencyUs
        self.lensDistanceM = lensDistanceM
        self.head = head
        self.eyes = eyes
    }

    /// A complete state: the host takes what it lacks for gone.
    var c: PunktfunkVrState {
        var s = PunktfunkVrState.empty
        s.pose_ns = poseNs
        s.photon_latency_us = photonLatencyUs
        s.lens_distance_m = lensDistanceM
        let bit = { (on: Bool, b: Int32) in on ? UInt8(b) : 0 }
        s.present = UInt8(PUNKTFUNK_VR_STATE_COMPLETE)
            | bit(head != nil, PUNKTFUNK_VR_STATE_HEAD)
            | bit(eyes != nil, PUNKTFUNK_VR_STATE_EYES)
        if let head { s.head = head.c }
        if let eyes { (s.eyes, s.eyes_ns) = (eyes.c, eyes.measuredNs) }
        return s
    }
}

extension PunktfunkVrState {
    /// Nothing yet, and not complete: what is added is all it tells.
    static var empty: PunktfunkVrState {
        var s = PunktfunkVrState()
        s.struct_size = UInt32(MemoryLayout<PunktfunkVrState>.size)
        return s
    }
}

/// The pose the host rendered one frame at: where the head was predicted to be, and for when.
public struct VrRenderPose: Sendable, Equatable {
    /// The session clock, in a video pts's form.
    public var predictedNs: UInt64
    public var position: SIMD3<Float>
    public var orientation: simd_quatf
    /// The frame's picture is BT.2020 with the PQ curve; false is BT.709 with the sRGB curve.
    public var pq: Bool
    /// The host asks for the player's gaze.
    public var gazeWanted: Bool
    /// The shape of the frame's picture as the host names it. `VrFrameShapes` says how it is drawn.
    public var shape: SIMD2<Float>

    init(_ c: PunktfunkVrRenderPose) {
        predictedNs = c.predicted_ns
        position = vec3(c.position)
        orientation = quat(c.orientation)
        pq = c.range == UInt8(PUNKTFUNK_VR_RANGE_PQ)
        gazeWanted = c.gaze_wanted != 0
        shape = SIMD2(c.shape.0, c.shape.1)
    }
}

extension PunktfunkVrOutput {
    /// Stops the motor and frees the trigger.
    static func silence(_ hand: SenseHand) -> PunktfunkVrOutput {
        var o = PunktfunkVrOutput()
        o.struct_size = UInt32(MemoryLayout<PunktfunkVrOutput>.size)
        o.hand = hand.rawValue
        return o
    }
}
