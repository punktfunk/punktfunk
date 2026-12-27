//! A VR session's calls: the host's answer, each frame's render pose, the state this client
//! sends, and what the controllers shall play. All of them work only after a connect that set
//! `PunktfunkConnectOpts::vr_headset` and a host that took it; a plain session answers none.
//! Space and units are the wire's: OpenVR's tracking space, metres, quaternions `w, x, y, z`.

#[cfg(feature = "quic")]
use crate::*;
#[cfg(feature = "quic")]
use punktfunk_core::quic::v2::vr;

/// `PunktfunkConnectOpts::vr_devices`: the headset tracks the eyes.
pub const PUNKTFUNK_VR_GAZE: u8 = 1;

/// [`PunktfunkVrState::present`]: `head` and `lens_distance_m` are set.
pub const PUNKTFUNK_VR_STATE_HEAD: u8 = 1;
/// [`PunktfunkVrState::present`]: `left_hand` holds a pose.
pub const PUNKTFUNK_VR_STATE_LEFT_HAND: u8 = 2;
/// [`PunktfunkVrState::present`]: `right_hand` holds a pose.
pub const PUNKTFUNK_VR_STATE_RIGHT_HAND: u8 = 4;
/// [`PunktfunkVrState::present`]: `eyes` holds a reading. The library sends it only while the
/// newest frame's [`PunktfunkVrRenderPose::gaze_wanted`] is set.
pub const PUNKTFUNK_VR_STATE_EYES: u8 = 8;
/// [`PunktfunkVrState::present`]: `left` holds a controller.
pub const PUNKTFUNK_VR_STATE_LEFT: u8 = 16;
/// [`PunktfunkVrState::present`]: `right` holds a controller.
pub const PUNKTFUNK_VR_STATE_RIGHT: u8 = 32;
/// [`PunktfunkVrState::present`]: the state is complete, so whatever has no bit here is gone.
/// Without it the state tells only of the controllers it holds, and the rest is not read.
pub const PUNKTFUNK_VR_STATE_COMPLETE: u8 = 64;

/// [`PunktfunkVrBody::tracking`]: connected, no pose to trust. Any unknown value reads as this.
pub const PUNKTFUNK_VR_TRACKING_LOST: u8 = 0;
/// [`PunktfunkVrBody::tracking`]: tracked.
pub const PUNKTFUNK_VR_TRACKING_TRACKED: u8 = 1;
/// [`PunktfunkVrBody::tracking`]: orientation from the device's own sensors, position held.
pub const PUNKTFUNK_VR_TRACKING_ROTATION_ONLY: u8 = 2;
/// [`PunktfunkVrBody::tracking`]: tracked, outside the space the tracker covers well.
pub const PUNKTFUNK_VR_TRACKING_OUT_OF_RANGE: u8 = 3;

/// Button n as a bit: 1 << n, as [`PunktfunkVrController::touched`] has it. Its count is
/// `PunktfunkVrController::edges[n]`.
pub const PUNKTFUNK_VR_BUTTON_TRIGGER: u32 = 1 << 0;
/// See [`PUNKTFUNK_VR_BUTTON_TRIGGER`].
pub const PUNKTFUNK_VR_BUTTON_GRIP: u32 = 1 << 1;
/// See [`PUNKTFUNK_VR_BUTTON_TRIGGER`].
pub const PUNKTFUNK_VR_BUTTON_STICK: u32 = 1 << 2;
/// See [`PUNKTFUNK_VR_BUTTON_TRIGGER`].
pub const PUNKTFUNK_VR_BUTTON_SYSTEM: u32 = 1 << 3;
/// See [`PUNKTFUNK_VR_BUTTON_TRIGGER`].
pub const PUNKTFUNK_VR_BUTTON_MENU: u32 = 1 << 4;
/// The lower face button: Cross or Square.
pub const PUNKTFUNK_VR_BUTTON_LOWER: u32 = 1 << 5;
/// The upper face button: Circle or Triangle.
pub const PUNKTFUNK_VR_BUTTON_UPPER: u32 = 1 << 6;

/// [`PunktfunkVrController::model`]: some controller. Any unknown number reads as this.
pub const PUNKTFUNK_VR_MODEL_OTHER: u16 = 0;
/// [`PunktfunkVrController::model`]: a PS VR2 Sense controller.
pub const PUNKTFUNK_VR_MODEL_PSVR2_SENSE: u16 = 1;

/// [`PunktfunkVrController::plays`]: pulses of a frequency, a strength and a length.
pub const PUNKTFUNK_VR_PLAYS_PULSES: u8 = 1;
/// [`PunktfunkVrController::plays`]: waveforms. No host sends one.
pub const PUNKTFUNK_VR_PLAYS_WAVEFORMS: u8 = 2;
/// [`PunktfunkVrController::plays`]: trigger effects.
pub const PUNKTFUNK_VR_PLAYS_TRIGGER_EFFECTS: u8 = 4;

/// [`PunktfunkVrController::charge`]: the charge is not known.
pub const PUNKTFUNK_VR_BATTERY_UNKNOWN: u8 = 0xFF;

/// [`PunktfunkVrController::power`]: not known. Any unknown number reads as this.
pub const PUNKTFUNK_VR_POWER_UNKNOWN: u8 = 0;
/// [`PunktfunkVrController::power`]: on battery.
pub const PUNKTFUNK_VR_POWER_BATTERY: u8 = 1;
/// [`PunktfunkVrController::power`]: charging.
pub const PUNKTFUNK_VR_POWER_CHARGING: u8 = 2;
/// [`PunktfunkVrController::power`]: full, on a charger.
pub const PUNKTFUNK_VR_POWER_FULL: u8 = 3;
/// [`PunktfunkVrController::power`]: on a charger that does not charge it, for a voltage, a
/// temperature or a charging fault.
pub const PUNKTFUNK_VR_POWER_FAULT: u8 = 4;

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

/// [`PunktfunkVrOutput::hand`]: the left controller.
pub const PUNKTFUNK_VR_HAND_LEFT: u8 = 0;
/// [`PunktfunkVrOutput::hand`]: the right controller.
pub const PUNKTFUNK_VR_HAND_RIGHT: u8 = 1;

/// Where one device is and how it moves, in tracking axes. Velocities are m/s and rad/s; the
/// angular velocity's direction is the axis, its length the rate.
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

/// What one hand's controller reported last.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkVrController {
    /// `PUNKTFUNK_VR_MODEL_*`.
    pub model: u16,
    /// `PUNKTFUNK_VR_PLAYS_*` bits: what it can play now.
    pub plays: u8,
    /// Charge in percent, at most 100, or [`PUNKTFUNK_VR_BATTERY_UNKNOWN`].
    pub charge: u8,
    /// `PUNKTFUNK_VR_POWER_*`.
    pub power: u8,
    /// `PUNKTFUNK_VR_BUTTON_*` bits a finger rests on.
    pub touched: u8,
    /// How often each button was pressed or released in this session, wrapping at 256. Odd while
    /// it is down.
    pub edges: [u8; 8],
    /// Zero.
    pub reserved: [u8; 2],
    /// When its newest report arrived, in host time.
    pub reported_ns: u64,
    /// −1..1, x right, y away from the player.
    pub stick: [f32; 2],
    /// 0 released to 1 fully pulled.
    pub trigger: f32,
    /// 0..1; a grip that is only a button reads 0 or 1.
    pub grip: f32,
    /// 0 no finger near the trigger, 1 a finger on it.
    pub trigger_near: f32,
    /// 0 no hand near the grip, 1 a hand on it.
    pub grip_near: f32,
}

/// Both eyes, left first: each gaze a unit vector in head space, each openness 0 closed to 1
/// open. A value whose `valid` bit is clear is not read.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct PunktfunkVrEyes {
    pub gaze: [[f32; 3]; 2],
    pub openness: [f32; 2],
    /// `PUNKTFUNK_VR_EYE_*` bits.
    pub valid: u8,
    /// Zero.
    pub reserved: [u8; 3],
}

/// Which values are there. A gaze is personal, so no value reaches a log.
#[cfg(feature = "quic")]
impl std::fmt::Debug for PunktfunkVrEyes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PunktfunkVrEyes")
            .field("valid", &self.valid)
            .finish_non_exhaustive()
    }
}

/// What this client knows at one instant, for [`punktfunk_connection_send_vr_state`]. A body
/// whose `present` bit is clear is not read. Zero-init, set
/// `struct_size = sizeof(PunktfunkVrState)`; a later field appends behind it.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkVrState {
    /// `sizeof(PunktfunkVrState)` as this caller was compiled.
    pub struct_size: u32,
    /// `PUNKTFUNK_VR_STATE_*` bits.
    pub present: u8,
    /// Zero.
    pub reserved: [u8; 3],
    /// The stamp of every pose here, host time: this client's clock plus
    /// `punktfunk_connection_clock_offset_now_ns`. SteamVR carries the poses from it to the
    /// moment it predicts for, so a stamp earlier than the poses' own instant makes SteamVR
    /// carry them further.
    pub pose_ns: u64,
    /// Frame shown to light leaving the panel; 0 not measured.
    pub photon_latency_us: u32,
    /// The distance between the lens centres, metres; 0 not measured.
    pub lens_distance_m: f32,
    pub head: PunktfunkVrBody,
    /// The OpenXR grip pose: the origin in the closed palm, +x to the right with the thumbs up,
    /// −z from the little finger to the thumb.
    pub left_hand: PunktfunkVrBody,
    /// As `left_hand`.
    pub right_hand: PunktfunkVrBody,
    pub eyes: PunktfunkVrEyes,
    /// Zero.
    pub reserved2: [u8; 4],
    pub left: PunktfunkVrController,
    pub right: PunktfunkVrController,
    /// When the report `eyes` comes from reached this client, on the clock of `pose_ns`. 0 is no
    /// time, and a gaze without a time is no gaze. A caller whose struct ends before this field
    /// sends 0.
    pub eyes_ns: u64,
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
    /// Non-zero while the host asks for the player's gaze.
    pub gaze_wanted: u8,
    /// Zero.
    pub reserved: [u8; 2],
    /// How strongly the frame's picture is squeezed towards its rim, along x and along y, each
    /// from 0 to 1. 0 is flat: even in tangents from one edge of the eye's window to the other. A
    /// tangent x lies in the picture where `x / sqrt(1 + shape² · x²)` lies between its values at
    /// the two edges. The library does not compare it with the connect's `vr_strongest_shape`:
    /// a caller takes a frame over that on either axis as flat.
    pub shape: [f32; 2],
}

/// Everything one hand's controller shall play. [`punktfunk_connection_next_vr_output`] writes it
/// whole, so growing it is an ABI bump; `punktfunk_psvr2_controllers_output` takes it unread.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkVrOutput {
    /// `sizeof(PunktfunkVrOutput)`.
    pub struct_size: u32,
    /// `PUNKTFUNK_VR_HAND_*`.
    pub hand: u8,
    /// The pulse's number. The same one again is the same pulse, which plays once.
    pub pulse: u8,
    /// Zero.
    pub reserved: [u8; 2],
    pub frequency_hz: f32,
    /// 0 to 1; 0 is silence.
    pub amplitude: f32,
    /// What is left of the pulse, from now.
    pub remaining_us: u32,
    /// The trigger's mode byte and its ten parameters, as a controller takes them. Mode 0 or 5 is
    /// no effect.
    pub trigger_effect: [u8; 11],
    /// Zero.
    pub reserved2: u8,
}

// No padding anywhere, and one layout on 32- and 64-bit targets.
#[cfg(feature = "quic")]
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<PunktfunkVrBody>() == 56);
    assert!(
        size_of::<PunktfunkVrController>() == 48
            && offset_of!(PunktfunkVrController, edges) == 6
            && offset_of!(PunktfunkVrController, reported_ns) == 16
            && offset_of!(PunktfunkVrController, stick) == 24
    );
    assert!(size_of::<PunktfunkVrEyes>() == 36);
    assert!(
        size_of::<PunktfunkVrState>() == 336
            && offset_of!(PunktfunkVrState, pose_ns) == 8
            && offset_of!(PunktfunkVrState, head) == 24
            && offset_of!(PunktfunkVrState, eyes) == 192
            && offset_of!(PunktfunkVrState, left) == 232
            && offset_of!(PunktfunkVrState, eyes_ns) == VR_STATE_MIN_SIZE
    );
    assert!(
        size_of::<PunktfunkVrRenderPose>() == 48
            && offset_of!(PunktfunkVrRenderPose, gaze_wanted) == 37
            && offset_of!(PunktfunkVrRenderPose, shape) == 40
    );
    assert!(
        size_of::<PunktfunkVrOutput>() == 32
            && offset_of!(PunktfunkVrOutput, frequency_hz) == 8
            && offset_of!(PunktfunkVrOutput, trigger_effect) == 20
    );
    // C takes `trigger_effect`'s length as a literal. It runs up to `reserved2`, and the wire's
    // trigger effect is as long.
    assert!(
        offset_of!(PunktfunkVrOutput, reserved2) - offset_of!(PunktfunkVrOutput, trigger_effect)
            == punktfunk_core::quic::TRIGGER_EFFECT_MAX
    );
};

/// Smallest `struct_size` of a [`PunktfunkVrState`]. Frozen when the struct grows, so older
/// callers keep sending.
#[cfg(feature = "quic")]
pub(crate) const VR_STATE_MIN_SIZE: usize = 328;
/// Smallest `struct_size` of a [`PunktfunkVrOutput`], frozen alike.
#[cfg(feature = "quic")]
pub(crate) const VR_OUTPUT_MIN_SIZE: usize = 32;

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

#[cfg(feature = "quic")]
impl From<&PunktfunkVrController> for vr::Controller {
    fn from(c: &PunktfunkVrController) -> Self {
        vr::Controller {
            model: c.model,
            plays: c.plays,
            charge: (c.charge != PUNKTFUNK_VR_BATTERY_UNKNOWN).then_some(c.charge),
            power: vr::Power::from_u8(c.power),
            touched: c.touched,
            edges: vr::Edges(c.edges),
            reported_ns: c.reported_ns,
            stick: c.stick,
            trigger: c.trigger,
            grip: c.grip,
            trigger_near: c.trigger_near,
            grip_near: c.grip_near,
        }
    }
}

/// The wire form of `s`'s eyes and their time.
#[cfg(feature = "quic")]
fn wire_eyes(s: &PunktfunkVrState) -> vr::Eyes {
    let e = &s.eyes;
    let eye = |i: usize| vr::Eye {
        gaze: (e.valid & (1 << i) != 0).then_some(e.gaze[i]),
        openness: (e.valid & (1 << (i + 2)) != 0).then_some(e.openness[i]),
    };
    vr::Eyes {
        eyes: [eye(0), eye(1)],
        measured_ns: s.eyes_ns,
    }
}

/// What `s` says: everything, or the controllers alone.
#[cfg(feature = "quic")]
fn wire_state(s: &PunktfunkVrState) -> vr::State {
    let has = |bit: u8| s.present & bit != 0;
    let all = has(PUNKTFUNK_VR_STATE_COMPLETE);
    vr::State {
        moment: all.then_some(vr::Moment {
            pose_ns: s.pose_ns,
            photon_latency_us: s.photon_latency_us,
        }),
        head: (all && has(PUNKTFUNK_VR_STATE_HEAD)).then(|| vr::Head {
            pose: (&s.head).into(),
            lens_distance_m: s.lens_distance_m,
        }),
        hands: [
            (all && has(PUNKTFUNK_VR_STATE_LEFT_HAND)).then(|| (&s.left_hand).into()),
            (all && has(PUNKTFUNK_VR_STATE_RIGHT_HAND)).then(|| (&s.right_hand).into()),
        ],
        gaze: (all && has(PUNKTFUNK_VR_STATE_EYES)).then(|| wire_eyes(s)),
        controllers: [
            has(PUNKTFUNK_VR_STATE_LEFT).then(|| (&s.left).into()),
            has(PUNKTFUNK_VR_STATE_RIGHT).then(|| (&s.right).into()),
        ],
    }
}

/// The size of an eye in the stream, as the host answered the headset; `0`/`0` in a session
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
        gaze_wanted: u8::from(t.gaze_wanted),
        reserved: [0; 2],
        shape: t.shape,
    }
}

/// The C form of what `hand` plays.
#[cfg(feature = "quic")]
fn c_output((hand, o): (vr::Hand, vr::HandOutput)) -> PunktfunkVrOutput {
    PunktfunkVrOutput {
        struct_size: std::mem::size_of::<PunktfunkVrOutput>() as u32,
        hand: hand as u8,
        pulse: o.pulse,
        reserved: [0; 2],
        frequency_hz: o.frequency_hz,
        amplitude: o.amplitude,
        remaining_us: o.remaining_us,
        trigger_effect: o.trigger_effect,
        reserved2: 0,
    }
}

/// Send what this client knows. With [`PUNKTFUNK_VR_STATE_COMPLETE`] at each refresh, and at once
/// when a controller reports before the moment that refresh's poses are for; without it after. `InvalidArg` for
/// a `struct_size` under the first one, for a state that says nothing, and for a value that is not
/// finite in a present body. `Unsupported` outside VR, `Closed` after the end. Callable from any
/// thread.
///
/// # Safety
/// `c` is a valid connection handle; `state` is null or readable for its own `struct_size` bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_send_vr_state(
    c: *const PunktfunkConnection,
    state: *const PunktfunkVrState,
) -> PunktfunkStatus {
    with_conn!(c => {
        // SAFETY: null or readable for its own `struct_size` bytes (caller contract).
        let wire = match unsafe { sized(state, VR_STATE_MIN_SIZE) } {
            Ok(s) => wire_state(&s),
            Err(s) => return s,
        };
        // The host refuses a state with a value that is not finite: refuse it here, aloud.
        let says_nothing = wire.moment.is_none() && wire.controllers == [None, None];
        if says_nothing || vr::State::decode(&wire.encode(0)).is_none() {
            return PunktfunkStatus::InvalidArg;
        }
        status_of(c.inner.send_vr_state(&wire))
    })
}

/// How many bytes the struct at `p` declares in its leading `struct_size`: `NullPointer` without
/// one, `InvalidArg` under `min`.
///
/// # Safety
/// `p` is null or points to a struct whose first field is a readable `u32` `struct_size`.
#[cfg(feature = "quic")]
pub(crate) unsafe fn declared_size<T>(p: *const T, min: usize) -> Result<usize, PunktfunkStatus> {
    if p.is_null() {
        return Err(PunktfunkStatus::NullPointer);
    }
    // SAFETY: the first four bytes are readable (contract); the read asks for no alignment.
    let declared = unsafe { p.cast::<u32>().read_unaligned() } as usize;
    match declared < min {
        true => Err(PunktfunkStatus::InvalidArg),
        false => Ok(declared),
    }
}

/// The struct at `p` as this build lays it out: the bytes it declares, over zeros.
///
/// # Safety
/// `p` is null or readable for its own `struct_size` bytes, and any bytes are a valid `T`.
#[cfg(feature = "quic")]
pub(crate) unsafe fn sized<T: Default>(p: *const T, min: usize) -> Result<T, PunktfunkStatus> {
    // SAFETY: as the contract says.
    let declared = unsafe { declared_size(p, min) }?;
    let mut v = T::default();
    let take = declared.min(std::mem::size_of::<T>());
    // SAFETY: `p` is readable for `declared >= take` bytes; `v` is a local, so they cannot
    // overlap, and any bytes are a valid `T` (contract).
    unsafe { std::ptr::copy_nonoverlapping(p.cast::<u8>(), (&raw mut v).cast::<u8>(), take) };
    Ok(v)
}

/// Wait up to `timeout_ms` until what one hand's controller shall play changes, and write all of
/// it. A state that a newer one replaced is skipped, a stop never is. After 1 s without word from
/// the host both hands get silence and no trigger effect. `NoFrame` on timeout, and until the end
/// outside VR; `Closed` once the session ended. One puller.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable for one [`PunktfunkVrOutput`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_next_vr_output(
    c: *const PunktfunkConnection,
    out: *mut PunktfunkVrOutput,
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
            Ok(o) => {
                // SAFETY: `out` is non-null and writable for one struct (caller contract).
                unsafe { put(out, c_output(o)) };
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

    /// Every field distinct, from `n` on.
    fn controller(n: u8, charge: u8) -> PunktfunkVrController {
        let seed = f32::from(n);
        PunktfunkVrController {
            model: 0x0100 + u16::from(n),
            plays: n + 1,
            charge,
            power: PUNKTFUNK_VR_POWER_FULL,
            touched: n + 2,
            edges: std::array::from_fn(|k| n + 3 + k as u8),
            reserved: [0; 2],
            reported_ns: 1_000_000_000_000 + u64::from(n),
            stick: [seed + 2.0, seed + 2.1],
            trigger: seed + 2.2,
            grip: seed + 2.3,
            trigger_near: seed + 2.4,
            grip_near: seed + 2.5,
        }
    }

    /// Every field distinct, every body present.
    fn full() -> PunktfunkVrState {
        PunktfunkVrState {
            struct_size: std::mem::size_of::<PunktfunkVrState>() as u32,
            present: 0x7F,
            pose_ns: 123_456_789_012,
            photon_latency_us: 14_500,
            lens_distance_m: 0.0635,
            head: body(10.0, PUNKTFUNK_VR_TRACKING_TRACKED),
            left_hand: body(20.0, PUNKTFUNK_VR_TRACKING_ROTATION_ONLY),
            right_hand: body(30.0, PUNKTFUNK_VR_TRACKING_OUT_OF_RANGE),
            eyes: PunktfunkVrEyes {
                gaze: [[0.1, 0.2, -0.97], [-0.1, 0.25, -0.96]],
                openness: [0.8, 0.9],
                valid: PUNKTFUNK_VR_EYE_LEFT_GAZE | PUNKTFUNK_VR_EYE_RIGHT_OPENNESS,
                reserved: [0; 3],
            },
            left: controller(40, 55),
            right: controller(80, 230),
            eyes_ns: 2_000_000_000_007,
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

    fn assert_controller(w: &vr::Controller, c: &PunktfunkVrController, charge: Option<u8>) {
        assert_eq!((w.model, w.plays, w.charge), (c.model, c.plays, charge));
        assert_eq!((w.power, w.touched), (vr::Power::Full, c.touched));
        assert_eq!(
            (w.edges, w.reported_ns),
            (vr::Edges(c.edges), c.reported_ns)
        );
        assert_eq!(w.stick, c.stick);
        assert_eq!((w.trigger, w.grip), (c.trigger, c.grip));
        assert_eq!((w.trigger_near, w.grip_near), (c.trigger_near, c.grip_near));
    }

    /// Each C field lands in the wire field of its name, and the wire state survives its own
    /// codec whole: a dropped or swapped field fails here.
    #[test]
    fn a_state_crosses_into_the_wire_field_by_field() {
        let c = full();
        let (_, w) = vr::State::decode(&wire_state(&c).encode(0)).unwrap();
        let (moment, head) = (w.moment.unwrap(), w.head.unwrap());
        assert_eq!(moment.pose_ns, c.pose_ns);
        assert_eq!(moment.photon_latency_us, c.photon_latency_us);
        assert_eq!(head.lens_distance_m, c.lens_distance_m);
        assert_body(&head.pose, &c.head, vr::Tracking::Tracked);
        let [left, right] = w.hands.map(Option::unwrap);
        assert_body(&left, &c.left_hand, vr::Tracking::RotationOnly);
        assert_body(&right, &c.right_hand, vr::Tracking::OutOfRange);
        let [l, r] = w.controllers.map(Option::unwrap);
        assert_controller(&l, &c.left, Some(55));
        assert_controller(&r, &c.right, Some(100));
        let vr::Eyes {
            eyes: [le, re],
            measured_ns,
        } = w.gaze.unwrap();
        assert_eq!(measured_ns, c.eyes_ns);
        assert_eq!((le.gaze, le.openness), (Some(c.eyes.gaze[0]), None));
        assert_eq!((re.gaze, re.openness), (None, Some(c.eyes.openness[1])));
    }

    /// Without the complete bit the poses, the gaze and the moment stay off the wire, whatever
    /// the struct holds.
    #[test]
    fn a_press_sends_the_controllers_alone() {
        let mut c = full();
        c.present &= !PUNKTFUNK_VR_STATE_COMPLETE;
        let w = wire_state(&c);
        assert!(w.moment.is_none() && w.head.is_none() && w.gaze.is_none());
        assert_eq!(w.hands, [None, None]);
        assert!(w.controllers.iter().all(Option::is_some));
        c.present = PUNKTFUNK_VR_STATE_RIGHT;
        let w = wire_state(&c);
        assert!(w.controllers[0].is_none() && w.controllers[1].is_some());
    }

    /// `Debug` of the C eyes, alone or in a state, says which values are there and prints none.
    #[test]
    fn the_debug_of_c_eyes_holds_no_gaze() {
        let mut c = full();
        // `full()` has digits here that the search below looks for.
        c.pose_ns = 1;
        c.eyes.gaze = [
            [0.123456, -0.234567, 0.345678],
            [0.567891, 0.678912, -0.789123],
        ];
        c.eyes.openness = [0.456789, 0.891234];
        let said = format!("{:?} {c:?} {:#?} {c:#?}", c.eyes, c.eyes);
        for digits in [
            "123456", "234567", "345678", "456789", "567891", "678912", "789123", "891234",
        ] {
            assert!(!said.contains(digits), "{digits}");
        }
        assert!(said.contains(&format!("valid: {}", c.eyes.valid)));
    }

    /// Each render-pose field lands in the C field of its name; the range and the wish for a gaze
    /// are no defaults.
    #[test]
    fn a_render_pose_crosses_field_by_field() {
        let t = vr::FrameTrailer {
            position: [1.0, 2.0, 3.0],
            orientation: [0.4, 0.5, 0.6, 0.7],
            predicted_ns: 987_654_321,
            range: vr::DynamicRange::Pq,
            gaze_wanted: true,
            shape: [0.25, 0.75],
        };
        let c = c_render_pose(&t);
        assert_eq!(c.predicted_ns, 987_654_321);
        assert_eq!(c.position, [1.0, 2.0, 3.0]);
        assert_eq!(c.orientation, [0.4, 0.5, 0.6, 0.7]);
        assert_eq!((c.range, c.gaze_wanted), (PUNKTFUNK_VR_RANGE_PQ, 1));
        assert_eq!(c.shape, [0.25, 0.75]);
        let sdr = vr::FrameTrailer {
            range: vr::DynamicRange::Sdr,
            ..t
        };
        assert_eq!(c_render_pose(&sdr).range, PUNKTFUNK_VR_RANGE_SDR);
        let unwanted = vr::FrameTrailer {
            gaze_wanted: false,
            ..t
        };
        assert_eq!(c_render_pose(&unwanted).gaze_wanted, 0);
    }

    /// Each field lands in the C field of its name, every value distinct.
    #[test]
    fn an_output_crosses_field_by_field() {
        let o = vr::HandOutput {
            pulse: 7,
            frequency_hz: 160.0,
            amplitude: 0.25,
            remaining_us: 40_000,
            trigger_effect: [0x21, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        };
        let c = c_output((vr::Hand::Right, o));
        assert_eq!((c.struct_size, c.hand, c.pulse), (32, 1, 7));
        let pulse = (c.frequency_hz, c.amplitude, c.remaining_us);
        assert_eq!(pulse, (160.0, 0.25, 40_000));
        assert_eq!(c.trigger_effect, o.trigger_effect);
        assert_eq!(c_output((vr::Hand::Left, o)).hand, PUNKTFUNK_VR_HAND_LEFT);
    }

    /// A clear presence bit sends no body, whatever the struct holds; an unknown tracking value
    /// is lost and an unknown charge stays unknown.
    #[test]
    fn absent_bodies_stay_off_the_wire() {
        let mut c = full();
        c.present =
            PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_LEFT_HAND | PUNKTFUNK_VR_STATE_LEFT;
        c.left_hand.tracking = 9;
        c.left.charge = PUNKTFUNK_VR_BATTERY_UNKNOWN;
        let w = wire_state(&c);
        assert!(w.moment.is_some() && w.head.is_none() && w.gaze.is_none());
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
                PUNKTFUNK_VR_BUTTON_LOWER,
                PUNKTFUNK_VR_BUTTON_UPPER,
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
        assert_eq!(
            [
                PUNKTFUNK_VR_PLAYS_PULSES,
                PUNKTFUNK_VR_PLAYS_WAVEFORMS,
                PUNKTFUNK_VR_PLAYS_TRIGGER_EFFECTS,
            ],
            [
                vr::plays::PULSES,
                vr::plays::WAVEFORMS,
                vr::plays::TRIGGER_EFFECTS
            ]
        );
        for (c, wire) in [
            (PUNKTFUNK_VR_POWER_UNKNOWN, vr::Power::Unknown),
            (PUNKTFUNK_VR_POWER_BATTERY, vr::Power::Battery),
            (PUNKTFUNK_VR_POWER_CHARGING, vr::Power::Charging),
            (PUNKTFUNK_VR_POWER_FULL, vr::Power::Full),
            (PUNKTFUNK_VR_POWER_FAULT, vr::Power::Fault),
        ] {
            assert_eq!((vr::Power::from_u8(c), wire as u8), (wire, c));
        }
        use punktfunk_core::quic::v2::registry;
        assert_eq!(PUNKTFUNK_VR_MODEL_OTHER, registry::VR_MODEL_OTHER);
        assert_eq!(
            PUNKTFUNK_VR_MODEL_PSVR2_SENSE,
            registry::VR_MODEL_PSVR2_SENSE
        );
        assert_eq!(vr::Hand::Right as u8, PUNKTFUNK_VR_HAND_RIGHT);
        assert_eq!(vr::DynamicRange::Pq as u8, PUNKTFUNK_VR_RANGE_PQ);
        assert_eq!(
            vr::Tracking::OutOfRange as u8,
            PUNKTFUNK_VR_TRACKING_OUT_OF_RANGE
        );
    }

    /// A short `struct_size` and a null state are statuses; a longer one reads its own prefix.
    /// A caller whose struct ends before `eyes_ns` is read whole, its gaze with time 0.
    #[test]
    fn a_state_is_read_by_its_own_size() {
        let mut c = full();
        // SAFETY: `c` is a whole struct, readable for any size up to its own.
        unsafe {
            let state = |c: *const PunktfunkVrState| sized(c, VR_STATE_MIN_SIZE);
            assert_eq!(state(&c), Ok(c));
            c.struct_size = VR_STATE_MIN_SIZE as u32;
            let first = PunktfunkVrState { eyes_ns: 0, ..c };
            assert_eq!(state(&c), Ok(first));
            assert_eq!(wire_state(&first).gaze.map(|g| g.measured_ns), Some(0));
            c.struct_size = VR_STATE_MIN_SIZE as u32 - 1;
            assert_eq!(state(&c), Err(PunktfunkStatus::InvalidArg));
            assert_eq!(state(std::ptr::null()), Err(PunktfunkStatus::NullPointer));
        }
        // A caller from a later build: its tail past this build's struct is not read.
        #[repr(C, align(8))]
        struct Later([u8; std::mem::size_of::<PunktfunkVrState>() + 16]);
        let mut later = Later([0; std::mem::size_of::<PunktfunkVrState>() + 16]);
        let size = later.0.len() as u32;
        later.0[..4].copy_from_slice(&size.to_ne_bytes());
        later.0[4] = PUNKTFUNK_VR_STATE_HEAD;
        // SAFETY: `later` is aligned for the struct and readable for the size it declares.
        let later = unsafe { sized((&raw const later).cast(), VR_STATE_MIN_SIZE) };
        let read: PunktfunkVrState = later.unwrap();
        assert_eq!(
            (read.present, read.struct_size),
            (PUNKTFUNK_VR_STATE_HEAD, size)
        );
    }

    #[test]
    fn null_handles_and_out_params_are_statuses() {
        let null = std::ptr::null();
        let mut rp = PunktfunkVrRenderPose::default();
        let mut out = PunktfunkVrOutput::default();
        let state = full();
        // SAFETY: null handles are the documented reported-not-UB case.
        let statuses = unsafe {
            [
                punktfunk_connection_vr_eye_size(null, std::ptr::null_mut(), std::ptr::null_mut()),
                punktfunk_connection_vr_render_pose(null, 0, &mut rp),
                punktfunk_connection_send_vr_state(null, &state),
                punktfunk_connection_next_vr_output(null, &mut out, 0),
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
        let mut out = PunktfunkVrOutput {
            amplitude: 0.5,
            ..Default::default()
        };
        let state = full();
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
                punktfunk_connection_send_vr_state(c, &state),
                PunktfunkStatus::Unsupported
            );
            assert_eq!(
                punktfunk_connection_next_vr_output(c, &mut out, 10),
                PunktfunkStatus::NoFrame
            );
            assert_eq!(out.amplitude, 0.5);
            assert_eq!(
                punktfunk_connection_vr_render_pose(c, index, std::ptr::null_mut()),
                PunktfunkStatus::NullPointer
            );
            let (mut nan, mut mute) = (state, state);
            nan.right.grip_near = f32::NAN;
            mute.present = PUNKTFUNK_VR_STATE_HEAD;
            for refused in [nan, mute] {
                assert_eq!(
                    punktfunk_connection_send_vr_state(c, &refused),
                    PunktfunkStatus::InvalidArg
                );
            }
            // With the host gone the session ends, and the puller hears core's `Closed`.
            punktfunk_demo_host_stop(host);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            let ended = loop {
                match punktfunk_connection_next_vr_output(c, &mut out, 100) {
                    PunktfunkStatus::NoFrame if std::time::Instant::now() < deadline => {}
                    s => break s,
                }
            };
            assert_eq!(ended, PunktfunkStatus::Closed);
            punktfunk_connection_close(c);
        }
    }
}
