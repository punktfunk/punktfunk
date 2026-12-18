// What a VR session carries across the C ABI, as Swift values: the headset a connect describes,
// the pose this client sends, each frame's render pose and the controllers' haptic pulses.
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
    public var leftController: Bool
    public var rightController: Bool

    public init(
        leftProjection: SIMD4<Float>, rightProjection: SIMD4<Float>,
        leftEyeOffset: SIMD3<Float>, rightEyeOffset: SIMD3<Float>,
        refreshMilliHz: [UInt32], peakOverSdrWhite: Float = 1,
        gaze: Bool = false, leftController: Bool = false, rightController: Bool = false
    ) {
        self.leftProjection = leftProjection
        self.rightProjection = rightProjection
        self.leftEyeOffset = leftEyeOffset
        self.rightEyeOffset = rightEyeOffset
        self.refreshMilliHz = refreshMilliHz
        self.peakOverSdrWhite = peakOverSdrWhite
        self.gaze = gaze
        self.leftController = leftController
        self.rightController = rightController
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
        o.vr_devices = (gaze ? UInt8(PUNKTFUNK_VR_GAZE) : 0)
            | (leftController ? UInt8(PUNKTFUNK_VR_LEFT_CONTROLLER) : 0)
            | (rightController ? UInt8(PUNKTFUNK_VR_RIGHT_CONTROLLER) : 0)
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

    init(_ c: PunktfunkVrBody) {
        self.init(
            position: vec3(c.position), orientation: quat(c.orientation),
            linearVelocity: vec3(c.linear_velocity), angularVelocity: vec3(c.angular_velocity),
            tracking: Tracking(rawValue: c.tracking) ?? .lost)
    }

    var c: PunktfunkVrBody {
        PunktfunkVrBody(
            position: cVec3(position), orientation: cQuat(orientation),
            linear_velocity: cVec3(linearVelocity), angular_velocity: cVec3(angularVelocity),
            tracking: tracking.rawValue, reserved: (0, 0, 0))
    }
}

/// One hand's controller: its pose and every input. `buttons` and `touches` are
/// `PUNKTFUNK_VR_BUTTON_*` bits.
public struct VrController: Sendable, Equatable {
    public var pose: VrBody
    public var buttons: UInt32
    public var touches: UInt32
    /// -1...1, x right, y away from the player.
    public var stick: SIMD2<Float>
    public var trigger: Float
    public var grip: Float
    public var triggerProximity: Float
    public var gripProximity: Float
    /// Percent, at most 100; nil unknown.
    public var battery: UInt8?
    public var charging: Bool

    public init(
        pose: VrBody, buttons: UInt32 = 0, touches: UInt32 = 0, stick: SIMD2<Float> = .zero,
        trigger: Float = 0, grip: Float = 0, triggerProximity: Float = 0, gripProximity: Float = 0,
        battery: UInt8? = nil, charging: Bool = false
    ) {
        self.pose = pose
        self.buttons = buttons
        self.touches = touches
        self.stick = stick
        self.trigger = trigger
        self.grip = grip
        self.triggerProximity = triggerProximity
        self.gripProximity = gripProximity
        self.battery = battery
        self.charging = charging
    }

    init(_ c: PunktfunkVrController) {
        let unknown = c.battery == UInt8(PUNKTFUNK_VR_BATTERY_UNKNOWN)
        self.init(
            pose: VrBody(c.pose), buttons: c.buttons, touches: c.touches,
            stick: SIMD2(c.stick.0, c.stick.1), trigger: c.trigger, grip: c.grip,
            triggerProximity: c.trigger_proximity, gripProximity: c.grip_proximity,
            battery: unknown ? nil : c.battery, charging: c.charging != 0)
    }

    var c: PunktfunkVrController {
        PunktfunkVrController(
            pose: pose.c, buttons: buttons, touches: touches, stick: (stick.x, stick.y),
            trigger: trigger, grip: grip, trigger_proximity: triggerProximity,
            grip_proximity: gripProximity,
            battery: battery.map { min($0, 100) } ?? UInt8(PUNKTFUNK_VR_BATTERY_UNKNOWN),
            charging: charging ? 1 : 0, reserved: (0, 0))
    }
}

/// Both eyes: each gaze a unit vector in head space, each openness 0 closed to 1 open; nil
/// while the tracker has no reading.
public struct VrEyes: Sendable, Equatable {
    public var leftGaze: SIMD3<Float>?
    public var rightGaze: SIMD3<Float>?
    public var leftOpenness: Float?
    public var rightOpenness: Float?

    public init(
        leftGaze: SIMD3<Float>? = nil, rightGaze: SIMD3<Float>? = nil,
        leftOpenness: Float? = nil, rightOpenness: Float? = nil
    ) {
        self.leftGaze = leftGaze
        self.rightGaze = rightGaze
        self.leftOpenness = leftOpenness
        self.rightOpenness = rightOpenness
    }

    init(_ c: PunktfunkVrEyes) {
        let has = { (bit: Int32) in Int32(c.valid) & bit != 0 }
        self.init(
            leftGaze: has(PUNKTFUNK_VR_EYE_LEFT_GAZE) ? vec3(c.gaze.0) : nil,
            rightGaze: has(PUNKTFUNK_VR_EYE_RIGHT_GAZE) ? vec3(c.gaze.1) : nil,
            leftOpenness: has(PUNKTFUNK_VR_EYE_LEFT_OPENNESS) ? c.openness.0 : nil,
            rightOpenness: has(PUNKTFUNK_VR_EYE_RIGHT_OPENNESS) ? c.openness.1 : nil)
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

/// One pose sample for `PunktfunkConnection.sendVrPose`: the newest of everything this client
/// tracks, at one instant. The core numbers the samples.
public struct VrPose: Sendable, Equatable {
    /// Host time: this client's clock plus the connection's clock offset.
    public var sampleNs: UInt64
    /// Frame shown to light leaving the panel; 0 not measured.
    public var photonLatencyUs: UInt32
    /// The distance between the lens centres, metres; 0 not measured.
    public var lensDistanceM: Float
    public var head: VrBody?
    public var left: VrController?
    public var right: VrController?
    public var eyes: VrEyes?

    public init(
        sampleNs: UInt64, photonLatencyUs: UInt32 = 0, lensDistanceM: Float = 0,
        head: VrBody? = nil, left: VrController? = nil, right: VrController? = nil,
        eyes: VrEyes? = nil
    ) {
        self.sampleNs = sampleNs
        self.photonLatencyUs = photonLatencyUs
        self.lensDistanceM = lensDistanceM
        self.head = head
        self.left = left
        self.right = right
        self.eyes = eyes
    }

    init(_ c: PunktfunkVrPose) {
        let has = { (bit: Int32) in Int32(c.present) & bit != 0 }
        self.init(
            sampleNs: c.sample_ns, photonLatencyUs: c.photon_latency_us,
            lensDistanceM: c.lens_distance_m,
            head: has(PUNKTFUNK_VR_POSE_HEAD) ? VrBody(c.head) : nil,
            left: has(PUNKTFUNK_VR_POSE_LEFT) ? VrController(c.left) : nil,
            right: has(PUNKTFUNK_VR_POSE_RIGHT) ? VrController(c.right) : nil,
            eyes: has(PUNKTFUNK_VR_POSE_EYES) ? VrEyes(c.eyes) : nil)
    }

    var c: PunktfunkVrPose {
        var p = PunktfunkVrPose()
        p.struct_size = UInt32(MemoryLayout<PunktfunkVrPose>.size)
        p.sample_ns = sampleNs
        p.photon_latency_us = photonLatencyUs
        p.lens_distance_m = lensDistanceM
        let bit = { (on: Bool, b: Int32) in on ? UInt8(b) : 0 }
        p.present = bit(head != nil, PUNKTFUNK_VR_POSE_HEAD)
            | bit(left != nil, PUNKTFUNK_VR_POSE_LEFT)
            | bit(right != nil, PUNKTFUNK_VR_POSE_RIGHT)
            | bit(eyes != nil, PUNKTFUNK_VR_POSE_EYES)
        if let head { p.head = head.c }
        if let left { p.left = left.c }
        if let right { p.right = right.c }
        if let eyes { p.eyes = eyes.c }
        return p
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

    init(_ c: PunktfunkVrRenderPose) {
        predictedNs = c.predicted_ns
        position = vec3(c.position)
        orientation = quat(c.orientation)
        pq = c.range == UInt8(PUNKTFUNK_VR_RANGE_PQ)
    }
}

/// One vibration on one controller.
public struct VrHapticPulse: Sendable, Equatable {
    public enum Hand: UInt8, Sendable {
        case left = 0, right
    }

    public var hand: Hand
    /// 0...1000.
    public var frequencyHz: Float
    /// 0...1.
    public var amplitude: Float
    /// 0...5; 0 is the shortest pulse the controller plays.
    public var durationS: Float

    init?(_ c: PunktfunkVrHapticPulse) {
        guard let hand = Hand(rawValue: c.hand) else { return nil }
        self.hand = hand
        frequencyHz = c.frequency_hz
        amplitude = c.amplitude
        durationS = c.duration_s
    }
}
