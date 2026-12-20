//! A VR session's calls: the host's answer, each frame's render pose, the pose this client
//! sends, and the controllers' haptic pulses. All of them work only after a connect that set
//! `PunktfunkConnectOpts::vr_headset` and a host that took it; a plain session answers none.
//! Space and units are the wire's: OpenVR's tracking space, metres, quaternions `w, x, y, z`.

#[cfg(feature = "quic")]
use crate::*;
#[cfg(feature = "quic")]
use punktfunk_core::quic::v2::vr;

/// `PunktfunkConnectOpts::vr_devices`: the headset tracks the eyes.
pub const PUNKTFUNK_VR_GAZE: u8 = 1;
/// `PunktfunkConnectOpts::vr_devices`: a left controller.
pub const PUNKTFUNK_VR_LEFT_CONTROLLER: u8 = 2;
/// `PunktfunkConnectOpts::vr_devices`: a right controller.
pub const PUNKTFUNK_VR_RIGHT_CONTROLLER: u8 = 4;

/// [`PunktfunkVrPose::present`]: `head` holds a pose.
pub const PUNKTFUNK_VR_POSE_HEAD: u8 = 1;
/// [`PunktfunkVrPose::present`]: `left` holds a controller.
pub const PUNKTFUNK_VR_POSE_LEFT: u8 = 2;
/// [`PunktfunkVrPose::present`]: `right` holds a controller.
pub const PUNKTFUNK_VR_POSE_RIGHT: u8 = 4;
/// [`PunktfunkVrPose::present`]: `eyes` holds a reading.
pub const PUNKTFUNK_VR_POSE_EYES: u8 = 8;

/// [`PunktfunkVrBody::tracking`]: connected, no pose to trust. Any unknown value reads as this.
pub const PUNKTFUNK_VR_TRACKING_LOST: u8 = 0;
/// [`PunktfunkVrBody::tracking`]: tracked.
pub const PUNKTFUNK_VR_TRACKING_TRACKED: u8 = 1;
/// [`PunktfunkVrBody::tracking`]: orientation from the device's own sensors, position held.
pub const PUNKTFUNK_VR_TRACKING_ROTATION_ONLY: u8 = 2;
/// [`PunktfunkVrBody::tracking`]: tracked, outside the space the tracker covers well.
pub const PUNKTFUNK_VR_TRACKING_OUT_OF_RANGE: u8 = 3;

/// [`PunktfunkVrController::buttons`] and `touches` bits. A touch bit is a finger resting on the
/// control the same bit presses.
pub const PUNKTFUNK_VR_BUTTON_TRIGGER: u32 = 1 << 0;
/// See [`PUNKTFUNK_VR_BUTTON_TRIGGER`].
pub const PUNKTFUNK_VR_BUTTON_GRIP: u32 = 1 << 1;
/// See [`PUNKTFUNK_VR_BUTTON_TRIGGER`].
pub const PUNKTFUNK_VR_BUTTON_STICK: u32 = 1 << 2;
/// See [`PUNKTFUNK_VR_BUTTON_TRIGGER`].
pub const PUNKTFUNK_VR_BUTTON_SYSTEM: u32 = 1 << 3;
/// See [`PUNKTFUNK_VR_BUTTON_TRIGGER`].
pub const PUNKTFUNK_VR_BUTTON_MENU: u32 = 1 << 4;
/// The lower face button.
pub const PUNKTFUNK_VR_BUTTON_A: u32 = 1 << 5;
/// The upper face button.
pub const PUNKTFUNK_VR_BUTTON_B: u32 = 1 << 6;

/// [`PunktfunkVrController::battery`]: the charge is not known.
pub const PUNKTFUNK_VR_BATTERY_UNKNOWN: u8 = 0xFF;

/// [`PunktfunkVrEyes::valid`]: the left gaze is set.
pub const PUNKTFUNK_VR_EYE_LEFT_GAZE: u8 = 1;
/// [`PunktfunkVrEyes::valid`]: the right gaze is set.
pub const PUNKTFUNK_VR_EYE_RIGHT_GAZE: u8 = 2;
/// [`PunktfunkVrEyes::valid`]: the left openness is set.
pub const PUNKTFUNK_VR_EYE_LEFT_OPENNESS: u8 = 4;
/// [`PunktfunkVrEyes::valid`]: the right openness is set.
pub const PUNKTFUNK_VR_EYE_RIGHT_OPENNESS: u8 = 8;

/// [`PunktfunkVrRenderPose::range`]: BT.709 with the sRGB curve.
pub const PUNKTFUNK_VR_RANGE_SDR: u8 = 0;
/// [`PunktfunkVrRenderPose::range`]: BT.2020 with the PQ curve.
pub const PUNKTFUNK_VR_RANGE_PQ: u8 = 1;

/// [`PunktfunkVrHapticPulse::hand`]: the left controller.
pub const PUNKTFUNK_VR_HAND_LEFT: u8 = 0;
/// [`PunktfunkVrHapticPulse::hand`]: the right controller.
pub const PUNKTFUNK_VR_HAND_RIGHT: u8 = 1;

/// Where one device is and how it moves. Velocities are m/s and rad/s, angular velocity as
/// axis × angle.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkVrBody {
    pub position: [f32; 3],
    /// `w, x, y, z`.
    pub orientation: [f32; 4],
    pub linear_velocity: [f32; 3],
    pub angular_velocity: [f32; 3],
    /// `PUNKTFUNK_VR_TRACKING_*`.
    pub tracking: u8,
    /// Zero.
    pub reserved: [u8; 3],
}

/// One hand's controller: its pose and every input.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkVrController {
    /// The OpenXR grip pose: the origin in the closed palm, +x to the right with the thumbs up,
    /// −z from the little finger to the thumb. Velocities are in tracking axes.
    pub pose: PunktfunkVrBody,
    /// `PUNKTFUNK_VR_BUTTON_*` bits held down.
    pub buttons: u32,
    /// `PUNKTFUNK_VR_BUTTON_*` bits a finger rests on.
    pub touches: u32,
    /// −1..1, x right, y away from the player.
    pub stick: [f32; 2],
    /// 0..1.
    pub trigger: f32,
    /// 0..1; a grip that is only a button reads 0 or 1.
    pub grip: f32,
    /// How near the finger is to the trigger, 0..1.
    pub trigger_proximity: f32,
    /// How near the hand is to the grip, 0..1.
    pub grip_proximity: f32,
    /// Charge in percent, at most 100, or [`PUNKTFUNK_VR_BATTERY_UNKNOWN`].
    pub battery: u8,
    /// Non-zero while charging.
    pub charging: u8,
    /// Zero.
    pub reserved: [u8; 2],
}

/// Both eyes, left first: each gaze a unit vector in head space, each openness 0 closed to 1
/// open. A value whose `valid` bit is clear is not read.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkVrEyes {
    pub gaze: [[f32; 3]; 2],
    pub openness: [f32; 2],
    /// `PUNKTFUNK_VR_EYE_*` bits.
    pub valid: u8,
    /// Zero.
    pub reserved: [u8; 3],
}

/// One pose sample for [`punktfunk_connection_send_vr_pose`]: the newest of everything this
/// client tracks, at one instant. A body whose `present` bit is clear is not read. Zero-init,
/// set `struct_size = sizeof(PunktfunkVrPose)`; a later field appends behind it.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkVrPose {
    /// `sizeof(PunktfunkVrPose)` as this caller was compiled.
    pub struct_size: u32,
    /// `PUNKTFUNK_VR_POSE_*` bits.
    pub present: u8,
    /// Zero.
    pub reserved: [u8; 3],
    /// When the sample was taken: host time, this client's clock plus
    /// `punktfunk_connection_clock_offset_now_ns`.
    pub sample_ns: u64,
    /// Frame shown to light leaving the panel; 0 not measured.
    pub photon_latency_us: u32,
    /// The distance between the lens centres, metres; 0 not measured.
    pub lens_distance_m: f32,
    pub head: PunktfunkVrBody,
    pub left: PunktfunkVrController,
    pub right: PunktfunkVrController,
    pub eyes: PunktfunkVrEyes,
    /// Zero.
    pub reserved2: [u8; 4],
}

/// The pose the host rendered one frame at: where the head was predicted to be, and for when.
/// The library writes it whole; growing it is an ABI bump.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkVrRenderPose {
    /// The session clock, in a video pts's form.
    pub predicted_ns: u64,
    pub position: [f32; 3],
    /// `w, x, y, z`.
    pub orientation: [f32; 4],
    /// `PUNKTFUNK_VR_RANGE_*`: what the frame's picture holds.
    pub range: u8,
    /// Zero.
    pub reserved: [u8; 3],
}

/// One vibration on one controller. The library writes it whole; growing it is an ABI bump.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkVrHapticPulse {
    /// `PUNKTFUNK_VR_HAND_*`.
    pub hand: u8,
    /// Zero.
    pub reserved: [u8; 3],
    /// 0 to 1000.
    pub frequency_hz: f32,
    /// 0 to 1.
    pub amplitude: f32,
    /// 0 to 5; 0 is the shortest pulse the controller plays.
    pub duration_s: f32,
}

// No padding anywhere, and one layout on 32- and 64-bit targets.
#[cfg(feature = "quic")]
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<PunktfunkVrBody>() == 56);
    assert!(size_of::<PunktfunkVrController>() == 92);
    assert!(size_of::<PunktfunkVrEyes>() == 36);
    assert!(
        size_of::<PunktfunkVrPose>() == 304
            && offset_of!(PunktfunkVrPose, sample_ns) == 8
            && offset_of!(PunktfunkVrPose, head) == 24
            && offset_of!(PunktfunkVrPose, eyes) == 264
    );
    assert!(size_of::<PunktfunkVrRenderPose>() == 40);
    assert!(size_of::<PunktfunkVrHapticPulse>() == 16);
};

/// Smallest `struct_size` [`punktfunk_connection_send_vr_pose`] takes. Frozen when the struct
/// grows, so older callers keep sending.
#[cfg(feature = "quic")]
const VR_POSE_MIN_SIZE: usize = 304;

#[cfg(feature = "quic")]
impl From<&PunktfunkVrBody> for vr::BodyPose {
    fn from(b: &PunktfunkVrBody) -> Self {
        vr::BodyPose {
            position: b.position,
            orientation: b.orientation,
            linear_velocity: b.linear_velocity,
            angular_velocity: b.angular_velocity,
            tracking: match b.tracking {
                PUNKTFUNK_VR_TRACKING_TRACKED => vr::Tracking::Tracked,
                PUNKTFUNK_VR_TRACKING_ROTATION_ONLY => vr::Tracking::RotationOnly,
                PUNKTFUNK_VR_TRACKING_OUT_OF_RANGE => vr::Tracking::OutOfRange,
                _ => vr::Tracking::Lost,
            },
        }
    }
}

/// `c` read at `at`. Its struct holds no edge counts, so each button reads one edge while it is
/// down and none while it is up: the host sees what is held and no tap between two sends.
#[cfg(feature = "quic")]
fn wire_controller(c: &PunktfunkVrController, at: u64) -> vr::Controller {
    vr::Controller {
        plays: vr::plays::PULSES,
        charge: (c.battery != PUNKTFUNK_VR_BATTERY_UNKNOWN).then_some(c.battery),
        power: match c.charging {
            0 => vr::Power::Unknown,
            _ => vr::Power::Charging,
        },
        touched: c.touches as u8,
        edges: vr::Edges(std::array::from_fn(|n| (c.buttons >> n) as u8 & 1)),
        reported_ns: at,
        stick: c.stick,
        trigger: c.trigger,
        grip: c.grip,
        trigger_near: c.trigger_proximity,
        grip_near: c.grip_proximity,
        ..Default::default()
    }
}

#[cfg(feature = "quic")]
impl From<&PunktfunkVrEyes> for vr::Eyes {
    fn from(e: &PunktfunkVrEyes) -> Self {
        let eye = |i: usize| vr::Eye {
            gaze: (e.valid & (1 << i) != 0).then_some(e.gaze[i]),
            openness: (e.valid & (1 << (i + 2)) != 0).then_some(e.openness[i]),
        };
        vr::Eyes([eye(0), eye(1)])
    }
}

/// The complete VR state `p` asks for.
#[cfg(feature = "quic")]
fn wire_state(p: &PunktfunkVrPose) -> vr::State {
    let has = |bit: u8| p.present & bit != 0;
    let hands = [
        has(PUNKTFUNK_VR_POSE_LEFT).then_some(&p.left),
        has(PUNKTFUNK_VR_POSE_RIGHT).then_some(&p.right),
    ];
    vr::State {
        moment: Some(vr::Moment {
            pose_ns: p.sample_ns,
            photon_latency_us: p.photon_latency_us,
        }),
        head: has(PUNKTFUNK_VR_POSE_HEAD).then(|| vr::Head {
            pose: (&p.head).into(),
            lens_distance_m: p.lens_distance_m,
        }),
        hands: hands.map(|c| c.map(|c| (&c.pose).into())),
        gaze: has(PUNKTFUNK_VR_POSE_EYES).then(|| (&p.eyes).into()),
        controllers: hands.map(|c| c.map(|c| wire_controller(c, p.sample_ns))),
    }
}

/// The size each eye is rendered at, as the host answered the headset; `0`/`0` in a session
/// without VR. Read once after the connect.
///
/// # Safety
/// `c` is a valid connection handle; `width` and `height` are null or writable.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_vr_eye_size(
    c: *const PunktfunkConnection,
    width: *mut u32,
    height: *mut u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        let (w, h) = c.inner.vr().map_or((0, 0), |a| a.eye_render());
        // SAFETY: the caller passes each out-param null or writable for one value.
        unsafe {
            put(width, w);
            put(height, h);
        }
        PunktfunkStatus::Ok
    })
}

/// The render pose of frame `frame_index` (`PunktfunkFrame::frame_index`) into `out`. `NoFrame`,
/// with `out` untouched, outside VR, for a frame whose trailer did not check out, and for a frame
/// long since decoded. Callable from any thread.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable for one [`PunktfunkVrRenderPose`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_vr_render_pose(
    c: *const PunktfunkConnection,
    frame_index: u32,
    out: *mut PunktfunkVrRenderPose,
) -> PunktfunkStatus {
    with_conn!(c => {
        if out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        let Some(t) = c.inner.render_pose(frame_index) else {
            return PunktfunkStatus::NoFrame;
        };
        // SAFETY: `out` is non-null and writable for one struct (caller contract).
        unsafe { put(out, c_render_pose(&t)) };
        PunktfunkStatus::Ok
    })
}

/// The C form of a frame's render pose.
#[cfg(feature = "quic")]
fn c_render_pose(t: &vr::FrameTrailer) -> PunktfunkVrRenderPose {
    PunktfunkVrRenderPose {
        predicted_ns: t.predicted_ns,
        position: t.position,
        orientation: t.orientation,
        range: t.range as u8,
        reserved: [0; 3],
    }
}

/// The C form of the pulse `hand` plays.
#[cfg(feature = "quic")]
fn c_pulse((hand, p): (vr::Hand, vr::HandOutput)) -> PunktfunkVrHapticPulse {
    PunktfunkVrHapticPulse {
        hand: hand as u8,
        reserved: [0; 3],
        frequency_hz: p.frequency_hz,
        amplitude: p.amplitude,
        duration_s: p.remaining_us as f32 / 1e6,
    }
}

/// Send one pose sample. The session numbers the samples; send each once, newest first.
/// `InvalidArg` for a `struct_size` under the first one, a `lens_distance_m` that is not finite,
/// or a value that is not finite in a present body. `Unsupported` outside VR, `Closed` after the
/// end. Callable from any thread.
///
/// # Safety
/// `c` is a valid connection handle; `pose` is null or readable for its own `struct_size` bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_send_vr_pose(
    c: *const PunktfunkConnection,
    pose: *const PunktfunkVrPose,
) -> PunktfunkStatus {
    with_conn!(c => {
        // SAFETY: null or readable for its own `struct_size` bytes (caller contract).
        let p = match unsafe { pose_prefix(pose) } {
            Ok(p) => p,
            Err(s) => return s,
        };
        let wire = wire_state(&p);
        // The host refuses a state with a value that is not finite: refuse it here, aloud.
        if vr::State::decode(&wire.encode(0)).is_none() {
            return PunktfunkStatus::InvalidArg;
        }
        status_of(c.inner.send_vr_state(&wire))
    })
}

/// `pose` as this build lays it out: the caller's `struct_size` bytes over zeros.
///
/// # Safety
/// `pose` is null or readable for its own `struct_size` bytes.
#[cfg(feature = "quic")]
unsafe fn pose_prefix(pose: *const PunktfunkVrPose) -> Result<PunktfunkVrPose, PunktfunkStatus> {
    if pose.is_null() {
        return Err(PunktfunkStatus::NullPointer);
    }
    // SAFETY: `addr_of!` forms no reference; the first four bytes are readable whatever the
    // caller's size, since any size it may declare covers them.
    let declared = unsafe { std::ptr::addr_of!((*pose).struct_size).read_unaligned() } as usize;
    if declared < VR_POSE_MIN_SIZE {
        return Err(PunktfunkStatus::InvalidArg);
    }
    let mut p = PunktfunkVrPose::default();
    let take = declared.min(std::mem::size_of::<PunktfunkVrPose>());
    // SAFETY: `pose` is readable for `declared >= take` bytes; `p` is a local, so they cannot
    // overlap. Every field is an integer or a float, so any bytes are a valid value.
    unsafe {
        std::ptr::copy_nonoverlapping(pose.cast::<u8>(), (&raw mut p).cast::<u8>(), take);
    }
    Ok(p)
}

/// Pull the next haptic pulse for a controller, waiting up to `timeout_ms`. `NoFrame` on
/// timeout, and until the end outside VR; `Closed` once the session ended. One puller.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable for one [`PunktfunkVrHapticPulse`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_next_vr_haptic(
    c: *const PunktfunkConnection,
    out: *mut PunktfunkVrHapticPulse,
    timeout_ms: u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        if out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        match c
            .inner
            .next_vr_output(std::time::Duration::from_millis(u64::from(timeout_ms)))
        {
            Ok(p) => {
                // SAFETY: `out` is non-null and writable for one struct (caller contract).
                unsafe { put(out, c_pulse(p)) };
                PunktfunkStatus::Ok
            }
            Err(e) => e.status(),
        }
    })
}

#[cfg(all(test, feature = "quic"))]
mod tests {
    use super::*;

    fn body(seed: f32, tracking: u8) -> PunktfunkVrBody {
        PunktfunkVrBody {
            position: [seed, seed + 0.1, seed + 0.2],
            orientation: [seed + 0.3, seed + 0.4, seed + 0.5, seed + 0.6],
            linear_velocity: [seed + 0.7, seed + 0.8, seed + 0.9],
            angular_velocity: [seed + 1.0, seed + 1.1, seed + 1.2],
            tracking,
            reserved: [0; 3],
        }
    }

    fn controller(seed: f32, tracking: u8, battery: u8) -> PunktfunkVrController {
        PunktfunkVrController {
            pose: body(seed, tracking),
            buttons: PUNKTFUNK_VR_BUTTON_A | PUNKTFUNK_VR_BUTTON_TRIGGER,
            touches: PUNKTFUNK_VR_BUTTON_B,
            stick: [seed + 2.0, seed + 2.1],
            trigger: seed + 2.2,
            grip: seed + 2.3,
            trigger_proximity: seed + 2.4,
            grip_proximity: seed + 2.5,
            battery,
            charging: 1,
            reserved: [0; 2],
        }
    }

    /// Every field distinct, every body present.
    fn full() -> PunktfunkVrPose {
        PunktfunkVrPose {
            struct_size: std::mem::size_of::<PunktfunkVrPose>() as u32,
            present: 0x0F,
            sample_ns: 123_456_789_012,
            photon_latency_us: 14_500,
            lens_distance_m: 0.0635,
            head: body(10.0, PUNKTFUNK_VR_TRACKING_TRACKED),
            left: controller(20.0, PUNKTFUNK_VR_TRACKING_ROTATION_ONLY, 55),
            right: PunktfunkVrController {
                charging: 0,
                ..controller(30.0, PUNKTFUNK_VR_TRACKING_OUT_OF_RANGE, 230)
            },
            eyes: PunktfunkVrEyes {
                gaze: [[0.1, 0.2, -0.97], [-0.1, 0.25, -0.96]],
                openness: [0.8, 0.9],
                valid: PUNKTFUNK_VR_EYE_LEFT_GAZE | PUNKTFUNK_VR_EYE_RIGHT_OPENNESS,
                reserved: [0; 3],
            },
            ..Default::default()
        }
    }

    fn assert_body(b: &vr::BodyPose, c: &PunktfunkVrBody, tracking: vr::Tracking) {
        assert_eq!(b.position, c.position);
        assert_eq!(b.orientation, c.orientation);
        assert_eq!(b.linear_velocity, c.linear_velocity);
        assert_eq!(b.angular_velocity, c.angular_velocity);
        assert_eq!(b.tracking, tracking);
    }

    fn assert_controller(w: &vr::Controller, c: &PunktfunkVrController, battery: Option<u8>) {
        let held = (0..8).fold(0, |b, n| b | u32::from(w.edges.held(n)) << n);
        assert_eq!((held, u32::from(w.touched)), (c.buttons, c.touches));
        assert_eq!(w.stick, c.stick);
        assert_eq!((w.trigger, w.grip), (c.trigger, c.grip));
        assert_eq!(w.trigger_near, c.trigger_proximity);
        assert_eq!(w.grip_near, c.grip_proximity);
        assert_eq!(w.charge, battery);
        assert_eq!(w.power == vr::Power::Charging, c.charging != 0);
    }

    /// Each C field lands in the wire field of its name, and the wire pose survives its own
    /// codec whole: a dropped or swapped field fails here.
    #[test]
    fn a_pose_crosses_into_the_wire_field_by_field() {
        let c = full();
        let (_, w) = vr::State::decode(&wire_state(&c).encode(0)).unwrap();
        let (moment, head) = (w.moment.unwrap(), w.head.unwrap());
        assert_eq!(moment.pose_ns, c.sample_ns);
        assert_eq!(moment.photon_latency_us, c.photon_latency_us);
        assert_eq!(head.lens_distance_m, c.lens_distance_m);
        assert_body(&head.pose, &c.head, vr::Tracking::Tracked);
        let [left, right] = w.hands.map(Option::unwrap);
        assert_body(&left, &c.left.pose, vr::Tracking::RotationOnly);
        assert_body(&right, &c.right.pose, vr::Tracking::OutOfRange);
        let [l, r] = w.controllers.map(Option::unwrap);
        assert_controller(&l, &c.left, Some(55));
        assert_controller(&r, &c.right, Some(100));
        let vr::Eyes([le, re]) = w.gaze.unwrap();
        assert_eq!((le.gaze, le.openness), (Some(c.eyes.gaze[0]), None));
        assert_eq!((re.gaze, re.openness), (None, Some(c.eyes.openness[1])));
    }

    /// Each render-pose field lands in the C field of its name; the range is PQ, not a default.
    #[test]
    fn a_render_pose_crosses_field_by_field() {
        let t = vr::FrameTrailer {
            position: [1.0, 2.0, 3.0],
            orientation: [0.4, 0.5, 0.6, 0.7],
            predicted_ns: 987_654_321,
            range: vr::DynamicRange::Pq,
        };
        let c = c_render_pose(&t);
        assert_eq!(c.predicted_ns, 987_654_321);
        assert_eq!(c.position, [1.0, 2.0, 3.0]);
        assert_eq!(c.orientation, [0.4, 0.5, 0.6, 0.7]);
        assert_eq!(c.range, PUNKTFUNK_VR_RANGE_PQ);
        let sdr = vr::FrameTrailer {
            range: vr::DynamicRange::Sdr,
            ..t
        };
        assert_eq!(c_render_pose(&sdr).range, PUNKTFUNK_VR_RANGE_SDR);
    }

    /// Each pulse field lands in the C field of its name, every value distinct.
    #[test]
    fn a_haptic_pulse_crosses_field_by_field() {
        let p = vr::HandOutput {
            frequency_hz: 160.0,
            amplitude: 0.25,
            remaining_us: 40_000,
            ..Default::default()
        };
        let c = c_pulse((vr::Hand::Right, p));
        assert_eq!(c.hand, PUNKTFUNK_VR_HAND_RIGHT);
        assert_eq!(
            (c.frequency_hz, c.amplitude, c.duration_s),
            (160.0, 0.25, 0.04)
        );
        assert_eq!(c_pulse((vr::Hand::Left, p)).hand, PUNKTFUNK_VR_HAND_LEFT);
    }

    /// A clear presence bit sends no body, whatever the struct holds; an unknown tracking value
    /// is lost and an unknown battery stays unknown.
    #[test]
    fn absent_bodies_stay_off_the_wire() {
        let mut c = full();
        c.present = PUNKTFUNK_VR_POSE_LEFT;
        c.left.pose.tracking = 9;
        c.left.battery = PUNKTFUNK_VR_BATTERY_UNKNOWN;
        let w = wire_state(&c);
        assert!(w.head.is_none() && w.gaze.is_none());
        assert!(w.hands[1].is_none() && w.controllers[1].is_none());
        assert_eq!(w.hands[0].unwrap().tracking, vr::Tracking::Lost);
        assert_eq!(w.controllers[0].unwrap().charge, None);
    }

    #[test]
    fn the_c_vocabulary_is_the_wires() {
        use vr::button;
        assert_eq!(
            [
                PUNKTFUNK_VR_BUTTON_TRIGGER,
                PUNKTFUNK_VR_BUTTON_GRIP,
                PUNKTFUNK_VR_BUTTON_STICK,
                PUNKTFUNK_VR_BUTTON_SYSTEM,
                PUNKTFUNK_VR_BUTTON_MENU,
                PUNKTFUNK_VR_BUTTON_A,
                PUNKTFUNK_VR_BUTTON_B,
            ],
            [
                button::TRIGGER,
                button::GRIP,
                button::STICK,
                button::SYSTEM,
                button::MENU,
                button::LOWER,
                button::UPPER,
            ]
            .map(|n| 1 << n)
        );
        assert_eq!(vr::Hand::Right as u8, PUNKTFUNK_VR_HAND_RIGHT);
        assert_eq!(vr::DynamicRange::Pq as u8, PUNKTFUNK_VR_RANGE_PQ);
        assert_eq!(
            vr::Tracking::OutOfRange as u8,
            PUNKTFUNK_VR_TRACKING_OUT_OF_RANGE
        );
    }

    /// A short `struct_size` and a null pose are statuses; a longer one reads its own prefix.
    #[test]
    fn a_pose_is_read_by_its_own_size() {
        let mut c = full();
        // SAFETY: `c` is a whole struct, readable for any size up to its own.
        unsafe {
            assert_eq!(pose_prefix(&c).unwrap(), c);
            c.struct_size = VR_POSE_MIN_SIZE as u32 - 1;
            assert_eq!(pose_prefix(&c), Err(PunktfunkStatus::InvalidArg));
            assert_eq!(
                pose_prefix(std::ptr::null()),
                Err(PunktfunkStatus::NullPointer)
            );
        }
        // A caller from a later build: its tail past this build's struct is not read.
        #[repr(C, align(8))]
        struct Later([u8; std::mem::size_of::<PunktfunkVrPose>() + 16]);
        let mut later = Later([0; std::mem::size_of::<PunktfunkVrPose>() + 16]);
        let size = later.0.len() as u32;
        later.0[..4].copy_from_slice(&size.to_ne_bytes());
        later.0[4] = PUNKTFUNK_VR_POSE_HEAD;
        // SAFETY: `later` is aligned for the struct and readable for the size it declares.
        let p = unsafe { pose_prefix((&raw const later).cast()) }.unwrap();
        assert_eq!(p.present, PUNKTFUNK_VR_POSE_HEAD);
        assert_eq!(p.struct_size, size);
    }

    #[test]
    fn null_handles_and_out_params_are_statuses() {
        let null = std::ptr::null();
        let mut rp = PunktfunkVrRenderPose::default();
        let mut hp = PunktfunkVrHapticPulse::default();
        let pose = full();
        // SAFETY: null handles are the documented reported-not-UB case.
        let statuses = unsafe {
            [
                punktfunk_connection_vr_eye_size(null, std::ptr::null_mut(), std::ptr::null_mut()),
                punktfunk_connection_vr_render_pose(null, 0, &mut rp),
                punktfunk_connection_send_vr_pose(null, &pose),
                punktfunk_connection_next_vr_haptic(null, &mut hp, 0),
            ]
        };
        assert!(statuses.iter().all(|s| *s == PunktfunkStatus::NullPointer));
    }

    /// Against the demo host, which offers no VR: a connect that describes a headset runs a
    /// plain session, and every VR call says so without touching its out-params.
    #[test]
    fn a_plain_session_answers_no_vr() {
        let host = punktfunk_demo_host_start(punktfunk_core::quic::CODEC_HEVC);
        assert!(!host.is_null());
        let mut pin = [0u8; 32];
        // SAFETY: `host` is live; `pin` is 32 writable bytes.
        unsafe {
            assert_eq!(
                punktfunk_demo_host_fingerprint(host, pin.as_mut_ptr()),
                PunktfunkStatus::Ok
            );
        }
        let addr = std::ffi::CString::new("127.0.0.1").unwrap();
        let opts = PunktfunkConnectOpts {
            host: addr.as_ptr(),
            // SAFETY: `host` is live.
            port: unsafe { punktfunk_demo_host_port(host) },
            pin_sha256: pin.as_ptr(),
            width: 1280,
            height: 720,
            refresh_hz: 60,
            timeout_ms: 5000,
            video_codecs: punktfunk_core::quic::CODEC_HEVC,
            vr_headset: 1,
            vr_projection: [-1.2, 1.0, -1.1, 1.1, -1.0, 1.2, -1.1, 1.1],
            vr_eye_offset: [-0.032, 0.0, 0.0, 0.032, 0.0, 0.0],
            vr_refresh_mhz: [90_000, 120_000, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        let mut status = 0;
        // SAFETY: `opts` and the strings and pin it points at outlive the call.
        let c = unsafe { punktfunk_connect_opts(&opts, std::ptr::null_mut(), &mut status) };
        assert_eq!(status, 0, "connect status");
        assert!(!c.is_null());
        let (mut w, mut h) = (7u32, 7u32);
        let mut rp = PunktfunkVrRenderPose {
            predicted_ns: 9,
            ..Default::default()
        };
        let mut hp = PunktfunkVrHapticPulse {
            amplitude: 0.5,
            ..Default::default()
        };
        let pose = full();
        // SAFETY: `c` is live until the close below; every out-param is a local.
        unsafe {
            assert_eq!(
                punktfunk_connection_vr_eye_size(c, &mut w, &mut h),
                PunktfunkStatus::Ok
            );
            assert_eq!((w, h), (0, 0));
            let index = 0;
            assert_eq!(
                punktfunk_connection_vr_render_pose(c, index, &mut rp),
                PunktfunkStatus::NoFrame
            );
            assert_eq!(rp.predicted_ns, 9);
            assert_eq!(
                punktfunk_connection_send_vr_pose(c, &pose),
                PunktfunkStatus::Unsupported
            );
            assert_eq!(
                punktfunk_connection_next_vr_haptic(c, &mut hp, 10),
                PunktfunkStatus::NoFrame
            );
            assert_eq!(hp.amplitude, 0.5);
            assert_eq!(
                punktfunk_connection_vr_render_pose(c, index, std::ptr::null_mut()),
                PunktfunkStatus::NullPointer
            );
            let mut nan = pose;
            nan.head.position[1] = f32::NAN;
            assert_eq!(
                punktfunk_connection_send_vr_pose(c, &nan),
                PunktfunkStatus::InvalidArg
            );
            // With the host gone the session ends, and the haptic puller hears core's `Closed`.
            punktfunk_demo_host_stop(host);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            let ended = loop {
                match punktfunk_connection_next_vr_haptic(c, &mut hp, 100) {
                    PunktfunkStatus::NoFrame if std::time::Instant::now() < deadline => {}
                    s => break s,
                }
            };
            assert_eq!(ended, PunktfunkStatus::Closed);
            punktfunk_connection_close(c);
        }
    }
}
