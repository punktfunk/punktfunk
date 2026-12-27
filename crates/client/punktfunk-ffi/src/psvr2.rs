//! The PS VR2 headset as bytes (`pf_psvr2`): the head tracker behind an opaque handle, the Sense
//! controllers behind another, the gaze parser, the control requests the transport may send and
//! the lens calibration. No USB or HID here: the embedder reads the reports, stamps each with its
//! arrival on one monotonic nanosecond clock, and sends the requests and reports built here.

use crate::*;
use pf_psvr2::psvr2::protocol::{self, report, DistortionCalibration, ParseError};
use pf_psvr2::{sense, Refused, Side};
use std::sync::Arc;

/// A PS VR2 head tracker from [`punktfunk_psvr2_headset_new`]. Feed it from the USB threads, ask
/// it from one real-time thread.
pub struct PunktfunkPsvr2Headset {
    inner: Arc<pf_psvr2::Headset>,
}

/// Why a report was not taken (`refused` of the feed calls). A refused report changes nothing.
pub const PUNKTFUNK_PSVR2_TAKEN: u8 = 0;
/// Shorter than its layout, or without its signature.
pub const PUNKTFUNK_PSVR2_REFUSED_PARSE: u8 = 1;
/// Not newer than the last report taken.
pub const PUNKTFUNK_PSVR2_REFUSED_OUT_OF_ORDER: u8 = 2;
/// A pose report over 500 ms older than the motion stream: left in the endpoint from before.
pub const PUNKTFUNK_PSVR2_REFUSED_STALE: u8 = 3;
/// A motion report that ends inside a sample.
pub const PUNKTFUNK_PSVR2_REFUSED_TRUNCATED: u8 = 4;
/// A pose report with no unit quaternion or a position past 100 m.
pub const PUNKTFUNK_PSVR2_REFUSED_BAD_POSE: u8 = 5;
/// The report's headset time is out of step with its arrival. Three in a row from one stream
/// start a new tracker, with a new `tracking_generation`.
pub const PUNKTFUNK_PSVR2_REFUSED_OUT_OF_STEP: u8 = 6;

/// [`PunktfunkPsvr2Pose::flags`]: `linear_velocity` is measured; zero otherwise.
pub const PUNKTFUNK_PSVR2_LINEAR_VELOCITY: u8 = 1;
/// [`PunktfunkPsvr2Pose::flags`]: `angular_velocity` is measured; zero otherwise.
pub const PUNKTFUNK_PSVR2_ANGULAR_VELOCITY: u8 = 2;
/// [`PunktfunkPsvr2Pose::flags`]: carried on by motion samples. Clear until they arrive: the
/// pose is then the last pose report.
pub const PUNKTFUNK_PSVR2_PREDICTED: u8 = 4;

/// The head at one moment, in OpenVR's tracking space: metres, right-handed, +x right, +y up,
/// −z forward. Height 0 is the floor, assumed 1.6 m under the eyes of a player who puts the
/// headset on; sideways the origin is where the headset's own tracker put it. The library writes
/// it whole; growing it is an ABI bump.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkPsvr2Pose {
    /// Changes when the tracker jumps (a gap, a large correction): a picture drawn for another
    /// generation must not be turned to this one.
    pub tracking_generation: u64,
    /// How far the asked moment lies past the pose report the answer starts from.
    pub pose_age_ns: i64,
    /// The centre between the eyes. Its height jumps when the headset first goes on and when a
    /// player who put it on sitting has stood up; `tracking_generation` stays.
    pub position: [f32; 3],
    /// `w, x, y, z`, turning head axes into tracking axes.
    pub orientation: [f32; 4],
    /// m/s, tracking axes.
    pub linear_velocity: [f32; 3],
    /// rad/s as axis × rate, tracking axes.
    pub angular_velocity: [f32; 3],
    /// `PUNKTFUNK_PSVR2_LINEAR_VELOCITY`, `_ANGULAR_VELOCITY` and `_PREDICTED` bits.
    pub flags: u8,
    /// Zero.
    pub reserved: [u8; 3],
}

/// What a motion report says about the headset. The library writes it whole; growing it is an
/// ABI bump.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkPsvr2Status {
    /// The DisplayPort receiver's state; `0` not ready.
    pub display_link: u8,
    /// Non-zero while the proximity sensor says the headset is worn.
    pub worn: u8,
    /// Non-zero while the function button under the visor is held.
    pub function_button: u8,
    /// The IPD dial, 59 to 72 mm.
    pub ipd_mm: u8,
}

/// [`PunktfunkPsvr2Eye::valid`]: `direction` is set.
pub const PUNKTFUNK_PSVR2_EYE_DIRECTION: u8 = 1;
/// [`PunktfunkPsvr2Eye::valid`]: `origin_mm` is set.
pub const PUNKTFUNK_PSVR2_EYE_ORIGIN: u8 = 2;
/// [`PunktfunkPsvr2Eye::valid`]: `pupil_diameter_mm` is set.
pub const PUNKTFUNK_PSVR2_EYE_PUPIL: u8 = 4;
/// [`PunktfunkPsvr2Eye::valid`]: `blink` is set.
pub const PUNKTFUNK_PSVR2_EYE_BLINK: u8 = 8;

/// One eye as the headset measures it, in tracking axes. A value whose `valid` bit is clear is
/// zero.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct PunktfunkPsvr2Eye {
    /// Unit gaze direction.
    pub direction: [f32; 3],
    /// Where the gaze starts, millimetres.
    pub origin_mm: [f32; 3],
    pub pupil_diameter_mm: f32,
    /// `PUNKTFUNK_PSVR2_EYE_*` bits.
    pub valid: u8,
    /// Non-zero while the eye is closed.
    pub blink: u8,
    /// Zero.
    pub reserved: [u8; 2],
}

/// Which values are there. A gaze is personal, so no value reaches a log.
impl std::fmt::Debug for PunktfunkPsvr2Eye {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PunktfunkPsvr2Eye")
            .field("valid", &self.valid)
            .finish_non_exhaustive()
    }
}

/// One gaze report. The library writes it whole; growing it is an ABI bump.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct PunktfunkPsvr2Gaze {
    pub left: PunktfunkPsvr2Eye,
    pub right: PunktfunkPsvr2Eye,
    /// Both eyes together, a unit direction; zero unless `combined_valid`.
    pub combined_direction: [f32; 3],
    /// The headset's own microsecond stamp, on the clock of its motion samples.
    pub timestamp_us: u32,
    /// Non-zero when `combined_direction` is set.
    pub combined_valid: u8,
    /// The headset's convergence flag. A hint, not the validity of the whole sample.
    pub valid: u8,
    /// Zero.
    pub reserved: [u8; 2],
}

/// Which values are there, as in [`PunktfunkPsvr2Eye`].
impl std::fmt::Debug for PunktfunkPsvr2Gaze {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PunktfunkPsvr2Gaze")
            .field("left", &self.left)
            .field("right", &self.right)
            .field("combined_valid", &self.combined_valid)
            .field("valid", &self.valid)
            .field("timestamp_us", &self.timestamp_us)
            .finish_non_exhaustive()
    }
}

/// The headset's lens calibration: Monado's 8 parameters, per eye an x and y offset and a
/// rotation's cosine and sine. The library writes it whole; growing it is an ABI bump.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkPsvr2Distortion {
    /// Left x, left y, right x, right y offsets, then left cos, left sin, right cos, right sin.
    pub params: [f32; 8],
    /// The calibration block's version. Under 4, `params` are the fallback lens offsets.
    pub version: u8,
    /// Zero.
    pub reserved: [u8; 3],
}

/// The longest control request built here: the camera mode's 16 bytes.
pub const PUNKTFUNK_PSVR2_REQUEST_MAX: usize = 16;

/// Bytes the lens calibration's GET (report `0x8F`) asks for, after its 8-byte header.
pub const PUNKTFUNK_PSVR2_DISTORTION_BLOCK_SIZE: usize = 0x100;

// No padding anywhere, and one layout on 32- and 64-bit targets.
const _: () = {
    use core::mem::size_of;
    assert!(size_of::<PunktfunkPsvr2Pose>() == 72);
    assert!(size_of::<PunktfunkPsvr2Status>() == 4);
    assert!(size_of::<PunktfunkPsvr2Eye>() == 32);
    assert!(size_of::<PunktfunkPsvr2Gaze>() == 84);
    assert!(PUNKTFUNK_PSVR2_DISTORTION_BLOCK_SIZE == protocol::DISTORTION_BLOCK_SIZE);
    assert!(size_of::<PunktfunkPsvr2Distortion>() == 36);
};

fn refusal(r: &Refused) -> u8 {
    match r {
        Refused::Parse(_) => PUNKTFUNK_PSVR2_REFUSED_PARSE,
        Refused::OutOfOrder => PUNKTFUNK_PSVR2_REFUSED_OUT_OF_ORDER,
        Refused::Stale => PUNKTFUNK_PSVR2_REFUSED_STALE,
        Refused::Truncated => PUNKTFUNK_PSVR2_REFUSED_TRUNCATED,
        Refused::BadPose => PUNKTFUNK_PSVR2_REFUSED_BAD_POSE,
        Refused::OutOfStep => PUNKTFUNK_PSVR2_REFUSED_OUT_OF_STEP,
    }
}

/// A new head tracker. Free with [`punktfunk_psvr2_headset_free`].
#[unsafe(no_mangle)]
pub extern "C" fn punktfunk_psvr2_headset_new() -> *mut PunktfunkPsvr2Headset {
    std::panic::catch_unwind(|| {
        Box::into_raw(Box::new(PunktfunkPsvr2Headset {
            inner: Arc::new(pf_psvr2::Headset::new()),
        }))
    })
    .unwrap_or(ptr::null_mut())
}

/// Free a tracker. NULL is a no-op.
///
/// # Safety
/// `h` came from [`punktfunk_psvr2_headset_new`], no other call on it is running, and it is not
/// used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_headset_free(h: *mut PunktfunkPsvr2Headset) {
    // SAFETY: a live handle from `punktfunk_psvr2_headset_new`, freed once (contract).
    unsafe { free(h) }
}

/// Free a handle. Null is a no-op.
///
/// # Safety
/// `h` is null or came from `Box::into_raw`, and nothing uses it during or after this call.
unsafe fn free<T>(h: *mut T) {
    guard_void(|| {
        if !h.is_null() {
            // SAFETY: from `Box::into_raw`, and this is its one free (contract).
            drop(unsafe { Box::from_raw(h) });
        }
    });
}

/// Borrow what a handle points at, or `NullPointer`.
///
/// # Safety
/// `h` is null or a live handle.
unsafe fn live<'a, T>(h: *const T) -> Result<&'a T, PunktfunkStatus> {
    // SAFETY: null or a live handle (contract); `as_ref` maps null to `None`.
    unsafe { h.as_ref() }.ok_or(PunktfunkStatus::NullPointer)
}

/// Borrow the tracker and the report, or the status that refuses them.
///
/// # Safety
/// `h` is null or a live handle; `report` is null or readable for `len` bytes.
unsafe fn feed_args<'a>(
    h: *const PunktfunkPsvr2Headset,
    report: *const u8,
    len: usize,
) -> Result<(&'a pf_psvr2::Headset, &'a [u8]), PunktfunkStatus> {
    // SAFETY: null or a live handle (contract).
    let h: &pf_psvr2::Headset = &unsafe { live(h) }?.inner;
    // SAFETY: null or readable for `len` bytes (contract).
    let bytes = unsafe { in_bytes(report, len) }?;
    Ok((h, bytes))
}

/// What a feed's result returns, with the reason it was refused into `refused`.
///
/// # Safety
/// `refused` is null or writable for one byte.
unsafe fn fed<T>(r: Result<T, Refused>, refused: *mut u8) -> Result<T, PunktfunkStatus> {
    let why = r.as_ref().err().map_or(PUNKTFUNK_PSVR2_TAKEN, refusal);
    // SAFETY: null or writable for one byte (contract).
    unsafe { put(refused, why) };
    r.map_err(|_| PunktfunkStatus::BadPacket)
}

/// Feed one pose report (interface 3, bulk `0x83`, 512 bytes) that arrived at `arrival_ns`.
/// `BadPacket` when refused, with the reason in `refused` (`PUNKTFUNK_PSVR2_TAKEN` when taken;
/// null skips it). `refused` is untouched on `NullPointer` and `InvalidArg`. Open the motion
/// stream first: a stale pose is then refused. A move of the floor is logged here, so not for a
/// real-time thread.
///
/// # Safety
/// `h` is a live handle; `report` is readable for `len` bytes; `refused` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_headset_feed_pose(
    h: *const PunktfunkPsvr2Headset,
    report: *const u8,
    len: usize,
    arrival_ns: i64,
    refused: *mut u8,
) -> PunktfunkStatus {
    guard(|| {
        // SAFETY: this function's contract is `feed_args`'s.
        let (h, report) = match unsafe { feed_args(h, report, len) } {
            Ok(args) => args,
            Err(s) => return s,
        };
        // SAFETY: `refused` is null or writable (contract).
        match unsafe { fed(h.feed_pose(report, arrival_ns), refused) } {
            Ok(moved) => {
                if let Some(m) = moved {
                    tracing::info!("vr floor {m}");
                }
                PunktfunkStatus::Ok
            }
            Err(s) => s,
        }
    })
}

/// Feed one motion report (interface 7 alternate 1, interrupt `0x88`) that arrived at
/// `arrival_ns`, and write what it says about the headset to `status` (null skips it). Refused
/// as [`punktfunk_psvr2_headset_feed_pose`], with `status` untouched. May allocate: not for a
/// real-time thread.
///
/// # Safety
/// `h` is a live handle; `report` is readable for `len` bytes; `status` and `refused` are null
/// or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_headset_feed_motion(
    h: *const PunktfunkPsvr2Headset,
    report: *const u8,
    len: usize,
    arrival_ns: i64,
    status: *mut PunktfunkPsvr2Status,
    refused: *mut u8,
) -> PunktfunkStatus {
    guard(|| {
        // SAFETY: this function's contract is `feed_args`'s.
        let (h, report) = match unsafe { feed_args(h, report, len) } {
            Ok(args) => args,
            Err(s) => return s,
        };
        // SAFETY: `refused` is null or writable (contract).
        match unsafe { fed(h.feed_motion(report, arrival_ns), refused) } {
            Ok(s) => {
                let s = PunktfunkPsvr2Status {
                    display_link: s.dprx_status,
                    worn: u8::from(s.worn),
                    function_button: u8::from(s.function_button),
                    ipd_mm: s.ipd_mm,
                };
                // SAFETY: null or writable for one struct (contract).
                unsafe { put(status, s) };
                PunktfunkStatus::Ok
            }
            Err(s) => s,
        }
    })
}

/// The head predicted for `at_ns`, on the clock the feeds' arrival times use, into `out`.
/// `NoFrame`, with `out` untouched, before the first pose report and 500 ms after the last.
/// The presenter's call, once a refresh from one thread: it never waits for a feed, never
/// allocates and never logs.
///
/// # Safety
/// `h` is a live handle; `out` is writable for one [`PunktfunkPsvr2Pose`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_headset_pose_at(
    h: *const PunktfunkPsvr2Headset,
    at_ns: i64,
    out: *mut PunktfunkPsvr2Pose,
) -> PunktfunkStatus {
    guard(|| {
        // SAFETY: null or a live handle (contract).
        let h = match unsafe { live(h) } {
            Ok(h) => &h.inner,
            Err(status) => return status,
        };
        if out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        let Some(p) = h.pose_at(at_ns) else {
            return PunktfunkStatus::NoFrame;
        };
        let q = p.orientation;
        let flag = |on: bool, bit: u8| if on { bit } else { 0 };
        let pose = PunktfunkPsvr2Pose {
            tracking_generation: p.tracking_generation,
            pose_age_ns: p.pose_age_ns,
            position: p.position,
            orientation: [q.w, q.x, q.y, q.z],
            linear_velocity: p.linear_velocity,
            angular_velocity: p.angular_velocity,
            flags: flag(p.linear_velocity_known, PUNKTFUNK_PSVR2_LINEAR_VELOCITY)
                | flag(p.angular_velocity_known, PUNKTFUNK_PSVR2_ANGULAR_VELOCITY)
                | flag(p.predicted, PUNKTFUNK_PSVR2_PREDICTED),
            reserved: [0; 3],
        };
        // SAFETY: `out` is non-null and writable for one struct (contract).
        unsafe { put(out, pose) };
        PunktfunkStatus::Ok
    })
}

fn eye(e: &pf_psvr2::Eye) -> PunktfunkPsvr2Eye {
    let bit = |on: bool, b: u8| if on { b } else { 0 };
    PunktfunkPsvr2Eye {
        direction: e.direction.unwrap_or_default(),
        origin_mm: e.origin_mm.unwrap_or_default(),
        pupil_diameter_mm: e.pupil_diameter_mm.unwrap_or_default(),
        valid: bit(e.direction.is_some(), PUNKTFUNK_PSVR2_EYE_DIRECTION)
            | bit(e.origin_mm.is_some(), PUNKTFUNK_PSVR2_EYE_ORIGIN)
            | bit(e.pupil_diameter_mm.is_some(), PUNKTFUNK_PSVR2_EYE_PUPIL)
            | bit(e.blink.is_some(), PUNKTFUNK_PSVR2_EYE_BLINK),
        blink: u8::from(e.blink == Some(true)),
        reserved: [0; 2],
    }
}

/// Parse one gaze report (interface 5, bulk `0x85`, 328 bytes) into `out`. `BadPacket`, with
/// `out` untouched, for a short report or one without the `GS` signature.
///
/// # Safety
/// `report` is readable for `len` bytes; `out` is writable for one [`PunktfunkPsvr2Gaze`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_parse_gaze(
    report: *const u8,
    len: usize,
    out: *mut PunktfunkPsvr2Gaze,
) -> PunktfunkStatus {
    guard(|| {
        // SAFETY: null or readable for `len` bytes (contract).
        let bytes = match unsafe { in_bytes(report, len) } {
            Ok(b) => b,
            Err(s) => return s,
        };
        if out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        let Ok(g) = pf_psvr2::parse_gaze(bytes) else {
            return PunktfunkStatus::BadPacket;
        };
        let gaze = PunktfunkPsvr2Gaze {
            left: eye(&g.left),
            right: eye(&g.right),
            combined_direction: g.combined_direction.unwrap_or_default(),
            timestamp_us: g.timestamp_us,
            combined_valid: u8::from(g.combined_direction.is_some()),
            valid: u8::from(g.valid),
            reserved: [0; 2],
        };
        // SAFETY: `out` is non-null and writable for one struct (contract).
        unsafe { put(out, gaze) };
        PunktfunkStatus::Ok
    })
}

/// Parse the lens calibration: the bytes the GET of report `0x8F` returned after its 8-byte
/// header. `BadPacket`, with `out` untouched, for fewer than 40 bytes or a parameter that is not
/// finite, which would otherwise reach the lens shader.
///
/// # Safety
/// `bytes` is readable for `len` bytes; `out` is writable for one [`PunktfunkPsvr2Distortion`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_parse_distortion(
    bytes: *const u8,
    len: usize,
    out: *mut PunktfunkPsvr2Distortion,
) -> PunktfunkStatus {
    guard(|| {
        // SAFETY: null or readable for `len` bytes (contract).
        let bytes = match unsafe { in_bytes(bytes, len) } {
            Ok(b) => b,
            Err(s) => return s,
        };
        if out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        let Ok(d) = DistortionCalibration::parse(bytes) else {
            return PunktfunkStatus::BadPacket;
        };
        if !d.params.iter().all(|p| p.is_finite()) {
            return PunktfunkStatus::BadPacket;
        }
        let d = PunktfunkPsvr2Distortion {
            params: d.params,
            version: d.version,
            reserved: [0; 3],
        };
        // SAFETY: `out` is non-null and writable for one struct (contract).
        unsafe { put(out, d) };
        PunktfunkStatus::Ok
    })
}

/// Copy a control request into `out` and its length into `len_out`. The length is written even
/// when `cap` is too small, which is `InvalidArg` with `out` untouched.
///
/// # Safety
/// `out` is null or writable for `cap` bytes; `len_out` is null or writable.
unsafe fn put_request(
    request: Result<Vec<u8>, ParseError>,
    out: *mut u8,
    cap: usize,
    len_out: *mut usize,
) -> PunktfunkStatus {
    let Ok(bytes) = request else {
        return PunktfunkStatus::InvalidArg;
    };
    // SAFETY: null or writable for one value (contract).
    unsafe { put(len_out, bytes.len()) };
    if out.is_null() {
        return PunktfunkStatus::NullPointer;
    }
    if bytes.len() > cap {
        return PunktfunkStatus::InvalidArg;
    }
    // SAFETY: `out` is non-null and writable for `cap >= bytes.len()` bytes (contract); `bytes`
    // is Rust memory and cannot overlap it.
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
    PunktfunkStatus::Ok
}

/// The vendor SET (`wValue` `0x12`, sub-command 1, one byte 0 to 31) that sets the panel's
/// brightness: `brightness` 0 to 1 onto its 32 steps, clamped. `InvalidArg` when not finite.
///
/// # Safety
/// `out` is writable for `cap` bytes; `len_out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_brightness_request(
    brightness: f32,
    out: *mut u8,
    cap: usize,
    len_out: *mut usize,
) -> PunktfunkStatus {
    guard(|| {
        if !brightness.is_finite() {
            return PunktfunkStatus::InvalidArg;
        }
        let payload = protocol::brightness_payload(brightness);
        let request = protocol::encode_control(report::SET_BRIGHTNESS, 1, &payload);
        // SAFETY: this function's contract is `put_request`'s.
        unsafe { put_request(request, out, cap, len_out) }
    })
}

/// [`punktfunk_psvr2_camera_mode_request`]: the tracking cameras off.
pub const PUNKTFUNK_PSVR2_CAMERAS_OFF: u32 = 0;
/// [`punktfunk_psvr2_camera_mode_request`]: the two bottom cameras side by side, 640 × 640 each.
pub const PUNKTFUNK_PSVR2_CAMERAS_BOTTOM_PAIR: u32 = 1;
/// [`punktfunk_psvr2_camera_mode_request`]: controller tracking, short exposures as two
/// 512 × 508 fisheye pictures, top and bottom pairs in turn.
pub const PUNKTFUNK_PSVR2_CAMERAS_CONTROLLERS: u32 = 4;

/// The vendor SET (`wValue` `0x0B`, sub-command 1, eight bytes) that starts the tracking cameras
/// in `mode`, one of `PUNKTFUNK_PSVR2_CAMERAS_*`; any other mode is `InvalidArg`. The transport
/// claims interface 6 before a mode other than off.
///
/// # Safety
/// `out` is writable for `cap` bytes; `len_out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_camera_mode_request(
    mode: u32,
    out: *mut u8,
    cap: usize,
    len_out: *mut usize,
) -> PunktfunkStatus {
    guard(|| {
        let known = [
            PUNKTFUNK_PSVR2_CAMERAS_OFF,
            PUNKTFUNK_PSVR2_CAMERAS_BOTTOM_PAIR,
            PUNKTFUNK_PSVR2_CAMERAS_CONTROLLERS,
        ];
        if !known.contains(&mode) {
            return PunktfunkStatus::InvalidArg;
        }
        // Halliday's `set_camera_mode`: `1u32` then the mode, both little-endian.
        let mut payload = [0u8; 8];
        payload[..4].copy_from_slice(&1u32.to_le_bytes());
        payload[4..].copy_from_slice(&mode.to_le_bytes());
        let request = protocol::encode_control(report::SET_CAMERA_MODE, 1, &payload);
        // SAFETY: this function's contract is `put_request`'s.
        unsafe { put_request(request, out, cap, len_out) }
    })
}

/// Both Sense controllers of one headset, from [`punktfunk_psvr2_controllers_new`]. Any thread but
/// a real-time one may call. While [`punktfunk_psvr2_controllers_hands`] or
/// [`punktfunk_psvr2_controllers_learn_hands`] places the hands, a light report solves, and a
/// controller's report now and then does too: at most 15 ms of work, longer when the thread waits
/// for a core (134 ms measured on a loaded Mac). The states, the output reports and the controllers'
/// reports never wait for another call's solve; the calibrations and the hands status do. Everything
/// else takes microseconds. `arrival_ns`, `now_ns` and `at_ns` are nanoseconds on one monotonic
/// clock, the one the headset's reports are fed with: `CLOCK_UPTIME_RAW` on a Mac.
pub struct PunktfunkPsvr2Controllers {
    inner: pf_psvr2::Controllers,
}

/// [`punktfunk_psvr2_controllers_feed`]: the left controller's input report.
pub const PUNKTFUNK_PSVR2_SOURCE_LEFT: u8 = 0;
/// [`punktfunk_psvr2_controllers_feed`]: the right controller's input report.
pub const PUNKTFUNK_PSVR2_SOURCE_RIGHT: u8 = 1;
/// [`punktfunk_psvr2_controllers_feed`]: a picture of the headset's tracking cameras, as their
/// bulk endpoint gave it. `Unsupported`: this library has no camera tracker.
pub const PUNKTFUNK_PSVR2_SOURCE_CAMERA: u8 = 2;
/// [`punktfunk_psvr2_controllers_feed`]: a light report of the tracking cameras (interface 8,
/// bulk `0x89`, 36,944 bytes), for [`punktfunk_psvr2_controllers_hands`].
pub const PUNKTFUNK_PSVR2_SOURCE_LIGHTS: u8 = 3;
/// [`punktfunk_psvr2_controllers_feed`]: one transfer from the camera calibration endpoint
/// (interface 10, bulk `0x8B`), for [`punktfunk_psvr2_controllers_hands`].
pub const PUNKTFUNK_PSVR2_SOURCE_CAMERA_CALIBRATION: u8 = 4;

/// Bytes of the longest report for a controller.
pub const PUNKTFUNK_PSVR2_REPORT_MAX: usize = 78;

/// [`PunktfunkPsvr2Report::kind`]: nothing to send.
pub const PUNKTFUNK_PSVR2_REPORT_NONE: u8 = 0;
/// [`PunktfunkPsvr2Report::kind`]: a HID output report.
pub const PUNKTFUNK_PSVR2_REPORT_OUTPUT: u8 = 1;
/// [`PunktfunkPsvr2Report::kind`]: a HID feature report, to be set.
pub const PUNKTFUNK_PSVR2_REPORT_FEATURE: u8 = 2;

/// A report for a controller. The library writes it whole; growing it is an ABI bump.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PunktfunkPsvr2Report {
    /// `PUNKTFUNK_PSVR2_REPORT_*`.
    pub kind: u8,
    /// How many of `bytes` to send: 78, or 39 to a controller on a cable.
    pub length: u8,
    /// The report id is the first byte, which is sent too.
    pub bytes: [u8; PUNKTFUNK_PSVR2_REPORT_MAX],
    /// When to ask for the next one, on the clock the call was given; `INT64_MAX` with nothing
    /// under way.
    pub due_ns: i64,
}

const _: () = assert!(
    core::mem::size_of::<PunktfunkPsvr2Report>() == 88
        && core::mem::offset_of!(PunktfunkPsvr2Report, due_ns) == 80
);
const _: () = assert!(PUNKTFUNK_PSVR2_REPORT_MAX == sense::OUTPUT_REPORT_LEN);

/// Both Sense controllers beside `headset`, whose head pose places them. They keep the tracker
/// alive: either handle may be freed first. Null for a null `headset`. Free with
/// [`punktfunk_psvr2_controllers_free`].
///
/// # Safety
/// `headset` is null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_new(
    headset: *const PunktfunkPsvr2Headset,
) -> *mut PunktfunkPsvr2Controllers {
    std::panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: null or a live handle (contract).
        let Ok(headset) = (unsafe { live(headset) }) else {
            return ptr::null_mut();
        };
        Box::into_raw(Box::new(PunktfunkPsvr2Controllers {
            inner: pf_psvr2::Controllers::new(headset.inner.clone()),
        }))
    }))
    .unwrap_or(ptr::null_mut())
}

/// Free both controllers. NULL is a no-op. After [`punktfunk_psvr2_controllers_learn_hands`] end the
/// placing first and wait for `NoFrame`: this waits for the learner's piece of work otherwise.
///
/// # Safety
/// `c` came from [`punktfunk_psvr2_controllers_new`], no other call on it is running, and it is
/// not used after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_free(c: *mut PunktfunkPsvr2Controllers) {
    // SAFETY: a live handle from `punktfunk_psvr2_controllers_new`, freed once (contract).
    unsafe { free(c) }
}

/// [`guard`] for a call on the controllers, which refuses with `?`.
fn answer(call: impl FnOnce() -> Result<(), PunktfunkStatus>) -> PunktfunkStatus {
    guard(|| call().err().unwrap_or(PunktfunkStatus::Ok))
}

/// Borrow the controllers and which of them `hand` (`PUNKTFUNK_VR_HAND_*`) is.
///
/// # Safety
/// `c` is null or a live handle.
unsafe fn one_controller<'a>(
    c: *const PunktfunkPsvr2Controllers,
    hand: u8,
) -> Result<(&'a pf_psvr2::Controllers, Side), PunktfunkStatus> {
    // SAFETY: null or a live handle (contract).
    let c = &unsafe { live(c) }?.inner;
    match hand {
        PUNKTFUNK_PSVR2_SOURCE_LEFT => Ok((c, Side::Left)),
        PUNKTFUNK_PSVR2_SOURCE_RIGHT => Ok((c, Side::Right)),
        _ => Err(PunktfunkStatus::InvalidArg),
    }
}

/// Feed `len` bytes of `source` (`PUNKTFUNK_PSVR2_SOURCE_*`) that arrived at `arrival_ns`. A
/// controller's input report goes in as HID gives it, report id first: 78 bytes over Bluetooth,
/// 64 on a cable. `BadPacket` for anything else or a wrong checksum, which changes nothing.
/// `Unsupported` for the camera, `InvalidArg` for an unknown source.
///
/// Light reports and camera calibration transfers go in as their endpoints give them, while
/// [`punktfunk_psvr2_controllers_hands`] or [`punktfunk_psvr2_controllers_learn_hands`] runs; without
/// one a light report changes nothing, a transfer is kept for the next start, and both answer `Ok`. A
/// light report that is cut short, older than the one before or out of step with its arrival is
/// `BadPacket`. A hand is placed only once the headset's camera calibration came. A calibration the
/// placing cannot use turns the lights off for good: with a file the calibration of another headset,
/// without a file one that no headset can have. [`punktfunk_psvr2_controllers_hands_status`] says so
/// until the app ends the placing. `Unsupported` for both in a library built without the hands.
///
/// `changed` (null skips it) gets 1 when a button or a touch changed, and 0 otherwise. A state
/// leaves after each report that is taken, with [`punktfunk_connection_send_vr_state`].
///
/// # Safety
/// `c` is a live handle; `bytes` is readable for `len` bytes; `changed` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_feed(
    c: *const PunktfunkPsvr2Controllers,
    source: u8,
    bytes: *const u8,
    len: usize,
    arrival_ns: i64,
    changed: *mut u8,
) -> PunktfunkStatus {
    answer(|| {
        if source == PUNKTFUNK_PSVR2_SOURCE_CAMERA {
            return Err(PunktfunkStatus::Unsupported);
        }
        if source == PUNKTFUNK_PSVR2_SOURCE_LIGHTS
            || source == PUNKTFUNK_PSVR2_SOURCE_CAMERA_CALIBRATION
        {
            // SAFETY: null or writable for one value (contract).
            unsafe { put(changed, 0) };
            // SAFETY: this function's contract covers `c`, `bytes` and `len`.
            return unsafe { feed_cameras(c, source, bytes, len, arrival_ns) };
        }
        // SAFETY: null or a live handle (contract).
        let (c, side) = unsafe { one_controller(c, source) }?;
        // SAFETY: null or readable for `len` bytes (contract).
        let bytes = unsafe { in_bytes(bytes, len) }?;
        let fed = c.feed(side, bytes, arrival_ns);
        // SAFETY: null or writable for one value (contract).
        unsafe { put(changed, u8::from(fed == Ok(true))) };
        fed.map(|_| ()).map_err(|_| PunktfunkStatus::BadPacket)
    })
}

/// A light report or a camera calibration transfer for the hands.
///
/// # Safety
/// `c` is null or a live handle; `bytes` is null or readable for `len` bytes.
#[cfg(feature = "hands")]
unsafe fn feed_cameras(
    c: *const PunktfunkPsvr2Controllers,
    source: u8,
    bytes: *const u8,
    len: usize,
    arrival_ns: i64,
) -> Result<(), PunktfunkStatus> {
    // SAFETY: null or a live handle (contract).
    let c = &unsafe { live(c) }?.inner;
    // SAFETY: null or readable for `len` bytes (contract).
    let bytes = unsafe { in_bytes(bytes, len) }?;
    if source == PUNKTFUNK_PSVR2_SOURCE_LIGHTS {
        return match c.feed_lights(bytes, arrival_ns) {
            Some(Err(_)) => Err(PunktfunkStatus::BadPacket),
            _ => Ok(()),
        };
    }
    c.feed_camera_calibration(bytes);
    Ok(())
}

/// Without the hands, no camera report is taken.
///
/// # Safety
/// `c` is null or a live handle.
#[cfg(not(feature = "hands"))]
unsafe fn feed_cameras(
    c: *const PunktfunkPsvr2Controllers,
    _: u8,
    _: *const u8,
    _: usize,
    _: i64,
) -> Result<(), PunktfunkStatus> {
    // SAFETY: null or a live handle (contract).
    unsafe { live(c) }?;
    Err(PunktfunkStatus::Unsupported)
}

/// Place both controllers by the headset's cameras, with the hand calibration file at `path`
/// (UTF-8, NUL-terminated): one headset's cameras, lenses and controllers. Until the cameras saw
/// a hand, and without a file, a hand stays at its assumed place beside the head.
///
/// After `Ok`: send [`punktfunk_psvr2_camera_mode_request`] with
/// `PUNKTFUNK_PSVR2_CAMERAS_CONTROLLERS`, that one SET and no GET; feed every light report and
/// the camera calibration transfer, without which no hand is placed, with
/// `PUNKTFUNK_PSVR2_SOURCE_LIGHTS` and `_CAMERA_CALIBRATION`; send each report
/// [`punktfunk_psvr2_controllers_next_output`] gives, with the light timing in it, and ask it
/// again at its `due_ns`.
///
/// A null `path` ends the placing, at the end of a stream and on every other way out: no flash
/// is handed out after it, and each lit controller's "off" is, by that hand's first `next_output`
/// 1 s after this call at the latest. A silent controller gets it too, a detached one does not.
/// Keep asking `next_output` for both hands until [`punktfunk_psvr2_controllers_hands_status`]
/// answers `NoFrame`, then send the camera mode request with `PUNKTFUNK_PSVR2_CAMERAS_OFF`.
///
/// `Io` when the file cannot be read, `InvalidArg` when it is not a hand calibration or while a
/// placing has not ended, `Unsupported` in a library built without the hands. With a file nothing is
/// learned or stored; [`punktfunk_psvr2_controllers_learn_hands`] starts without one.
///
/// # Safety
/// `c` is a live handle; `path` is null or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_hands(
    c: *const PunktfunkPsvr2Controllers,
    path: *const std::os::raw::c_char,
) -> PunktfunkStatus {
    answer(|| {
        // SAFETY: null or a live handle (contract).
        let c = &unsafe { live(c) }?.inner;
        #[cfg(feature = "hands")]
        {
            // SAFETY: null or NUL-terminated, and read during this call only (contract).
            let path = unsafe { opt_cstr(path) }.map_err(|_| PunktfunkStatus::InvalidArg)?;
            let Some(path) = path else {
                c.end_hands();
                return Ok(());
            };
            let calibration = pf_psvr2::hands::Calibration::read(path.as_ref()).map_err(|e| {
                tracing::warn!(error = %e, "hand calibration refused");
                match e {
                    pf_psvr2::hands::CalibrationError::Read(_) => PunktfunkStatus::Io,
                    _ => PunktfunkStatus::InvalidArg,
                }
            })?;
            match c.start_hands(calibration) {
                true => Ok(()),
                false => Err(PunktfunkStatus::InvalidArg),
            }
        }
        #[cfg(not(feature = "hands"))]
        {
            let _ = (c, path);
            Err(PunktfunkStatus::Unsupported)
        }
    })
}

/// Place both controllers by the headset's cameras without a calibration file. What it needs of the
/// cameras is learned from the light reports during play, in about a minute, by a thread of the
/// library, and only while a controller reports. Until then a hand stays at its assumed place beside
/// the head.
///
/// `store` (UTF-8, NUL-terminated) is a directory for one small file a headset, made with the first
/// file: the next start with it places the hands at once. Null or empty: what is learned lasts until
/// this placing ends.
///
/// What to send, to feed and to ask after `Ok` is as for [`punktfunk_psvr2_controllers_hands`], and
/// so is the end: that call with a null `path`. `NoFrame` then also says that the thread is gone.
/// Without a camera calibration transfer nothing is learned and no controller is lit.
///
/// `InvalidArg` when `store` is not UTF-8 or while a placing has not ended, `Unsupported` in a
/// library built without the hands.
///
/// # Safety
/// `c` is a live handle; `store` is null or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_learn_hands(
    c: *const PunktfunkPsvr2Controllers,
    store: *const std::os::raw::c_char,
) -> PunktfunkStatus {
    answer(|| {
        // SAFETY: null or a live handle (contract).
        let c = &unsafe { live(c) }?.inner;
        #[cfg(feature = "hands")]
        {
            // SAFETY: null or NUL-terminated, and read during this call only (contract).
            let store = unsafe { opt_cstr(store) }.map_err(|_| PunktfunkStatus::InvalidArg)?;
            match c.learn_hands(store.filter(|s| !s.is_empty()).map(str::as_ref)) {
                true => Ok(()),
                false => Err(PunktfunkStatus::InvalidArg),
            }
        }
        #[cfg(not(feature = "hands"))]
        {
            let _ = (c, store);
            Err(PunktfunkStatus::Unsupported)
        }
    })
}

/// [`PunktfunkPsvr2Hands::headset`]: no camera calibration came yet; nothing is placed.
pub const PUNKTFUNK_PSVR2_HEADSET_UNKNOWN: u8 = 0;
/// [`PunktfunkPsvr2Hands::headset`]: the headset is the calibration file's; without a file, its
/// camera calibration can be used.
pub const PUNKTFUNK_PSVR2_HEADSET_SAME: u8 = 1;
/// [`PunktfunkPsvr2Hands::headset`]: another headset than the file's; without a file, a camera
/// calibration no headset can have. Nothing is placed and the lights are off.
pub const PUNKTFUNK_PSVR2_HEADSET_FOREIGN: u8 = 2;

/// One hand in [`PunktfunkPsvr2Hands`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkPsvr2HandStatus {
    /// Light reports in which the cameras placed this hand.
    pub seen: u64,
    /// When the controller's lights flash, µs from the nearest exposure: negative before it, at most
    /// half a camera cycle either way. −1 while not known; a flash 1 µs before reads the same.
    pub light_delay_us: i32,
    /// Times the controller started over after a silence or a clock that jumped.
    pub restarts: u32,
    /// Non-zero while the cameras place the hand at the asked moment.
    pub placed: u8,
    /// Zero.
    pub reserved: [u8; 7],
}

/// How the placing by the cameras goes, for a log line. The library writes it whole; growing it
/// is an ABI bump.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkPsvr2Hands {
    /// Light reports solved.
    pub exposures: u64,
    pub left: PunktfunkPsvr2HandStatus,
    pub right: PunktfunkPsvr2HandStatus,
    /// `PUNKTFUNK_PSVR2_HEADSET_*`: whether the headset's cameras can place the hands.
    pub headset: u8,
    /// Zero.
    pub reserved: [u8; 7],
}

const _: () = assert!(
    core::mem::size_of::<PunktfunkPsvr2HandStatus>() == 24
        && core::mem::size_of::<PunktfunkPsvr2Hands>() == 64
);

/// How the placing goes at `now_ns`, into `out`. `NoFrame`, with `out` untouched, while no
/// placing runs: before [`punktfunk_psvr2_controllers_hands`] or
/// [`punktfunk_psvr2_controllers_learn_hands`], and once the last "off" after the end went. A placing
/// for another headset runs, placing nothing, until the app ends it.
/// `Unsupported` in a library built without the hands.
///
/// # Safety
/// `c` is a live handle; `out` is writable for one [`PunktfunkPsvr2Hands`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_hands_status(
    c: *const PunktfunkPsvr2Controllers,
    now_ns: i64,
    out: *mut PunktfunkPsvr2Hands,
) -> PunktfunkStatus {
    answer(|| {
        // SAFETY: null or a live handle (contract).
        let c = &unsafe { live(c) }?.inner;
        if out.is_null() {
            return Err(PunktfunkStatus::NullPointer);
        }
        #[cfg(feature = "hands")]
        {
            let s = c.hands_status().ok_or(PunktfunkStatus::NoFrame)?;
            let placed = c.hands_placed(now_ns);
            let hand = |i: usize| PunktfunkPsvr2HandStatus {
                seen: s.hands[i].seen,
                light_delay_us: s.hands[i].light_delay_ms.map_or(-1, |ms| (ms * 1e3) as i32),
                restarts: s.hands[i].restarts,
                placed: u8::from(placed[i]),
                reserved: [0; 7],
            };
            let status = PunktfunkPsvr2Hands {
                exposures: s.exposures,
                left: hand(0),
                right: hand(1),
                headset: match s.headset {
                    pf_psvr2::hands::Match::Unknown => PUNKTFUNK_PSVR2_HEADSET_UNKNOWN,
                    pf_psvr2::hands::Match::Same => PUNKTFUNK_PSVR2_HEADSET_SAME,
                    pf_psvr2::hands::Match::Foreign => PUNKTFUNK_PSVR2_HEADSET_FOREIGN,
                },
                reserved: [0; 7],
            };
            // SAFETY: `out` is non-null and writable for one struct (contract).
            unsafe { put(out, status) };
            Ok(())
        }
        #[cfg(not(feature = "hands"))]
        {
            let _ = (c, now_ns);
            Err(PunktfunkStatus::Unsupported)
        }
    })
}

/// Take the motion sensor's calibration of the controller in `hand` (`PUNKTFUNK_VR_HAND_*`): its
/// feature report `0x05`, 64 bytes, read twice in a row, since each read gives one half. Until
/// then an average calibration serves. `BadPacket` when the two are not both halves, as while the
/// controller wakes: read them again.
///
/// # Safety
/// `c` is a live handle; `first` and `second` are readable for `len` bytes each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_calibrate(
    c: *const PunktfunkPsvr2Controllers,
    hand: u8,
    first: *const u8,
    second: *const u8,
    len: usize,
) -> PunktfunkStatus {
    answer(|| {
        // SAFETY: null or a live handle (contract).
        let (c, side) = unsafe { one_controller(c, hand) }?;
        // SAFETY: each null or readable for `len` bytes (contract).
        let (first, second) = unsafe { (in_bytes(first, len)?, in_bytes(second, len)?) };
        let taken = c.calibrate(side, first, second);
        taken.then_some(()).ok_or(PunktfunkStatus::BadPacket)
    })
}

/// The controller in `hand` (`PUNKTFUNK_VR_HAND_*`) is gone, or another one took its place: its
/// orientation and calibration are forgotten. The hand's edge counts go on, and the next
/// controller's first report carries the trigger effect and the pulse that still run.
///
/// # Safety
/// `c` is a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_detach(
    c: *const PunktfunkPsvr2Controllers,
    hand: u8,
) -> PunktfunkStatus {
    answer(|| {
        // SAFETY: null or a live handle (contract).
        let (c, side) = unsafe { one_controller(c, hand) }?;
        c.detach(side);
        Ok(())
    })
}

/// Take what one hand's controller shall play from `now_ns` on, as
/// [`punktfunk_connection_next_vr_output`] gave it. It holds while no controller is there. A
/// state with nothing but its size and hand set stops the motor and frees the trigger: give that
/// before the device is closed. [`punktfunk_psvr2_controllers_next_output`] makes the reports:
/// call it next. `InvalidArg` for an unknown hand or a short `struct_size`.
///
/// # Safety
/// `c` is a live handle; `output` is null or readable for its own `struct_size` bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_output(
    c: *const PunktfunkPsvr2Controllers,
    output: *const PunktfunkVrOutput,
    now_ns: i64,
) -> PunktfunkStatus {
    answer(|| {
        // SAFETY: null or readable for its own `struct_size` bytes (contract); integers and
        // floats alone, so any bytes are valid.
        let o = unsafe { sized(output, VR_OUTPUT_MIN_SIZE) }?;
        // SAFETY: null or a live handle (contract).
        let (c, side) = unsafe { one_controller(c, o.hand) }?;
        let play = pf_psvr2::Play {
            pulse: o.pulse,
            frequency_hz: o.frequency_hz,
            amplitude: o.amplitude,
            remaining_us: o.remaining_us,
            trigger_effect: o.trigger_effect,
        };
        c.play(side, &play, now_ns);
        Ok(())
    })
}

/// The report to send to the controller in `hand` (`PUNKTFUNK_VR_HAND_*`) now, into `out`.
/// `NoFrame` when none is due: `out` then holds only `due_ns`. Ask again at `due_ns`, after each
/// [`punktfunk_psvr2_controllers_output`], after a controller's first report and after each camera
/// feed. Send the reports in the order they come, one sender per controller: each carries a
/// running number. While [`punktfunk_psvr2_controllers_hands`] places the hands, every report
/// carries the controller's light command, a new one at most once a second, and `due_ns` is at
/// most 100 ms away. A command counts as taken once its report is handed out here: send a
/// refused report again until the system takes it.
///
/// # Safety
/// `c` is a live handle; `out` is writable for one [`PunktfunkPsvr2Report`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_next_output(
    c: *const PunktfunkPsvr2Controllers,
    hand: u8,
    now_ns: i64,
    out: *mut PunktfunkPsvr2Report,
) -> PunktfunkStatus {
    answer(|| {
        // SAFETY: null or a live handle (contract).
        let (c, side) = unsafe { one_controller(c, hand) }?;
        if out.is_null() {
            return Err(PunktfunkStatus::NullPointer);
        }
        let next = c.next_output(side, now_ns);
        let mut report = PunktfunkPsvr2Report {
            kind: PUNKTFUNK_PSVR2_REPORT_NONE,
            length: 0,
            bytes: [0; PUNKTFUNK_PSVR2_REPORT_MAX],
            due_ns: next.due_ns.unwrap_or(i64::MAX),
        };
        if let Some(r) = &next.report {
            let r = r.bytes();
            report.kind = PUNKTFUNK_PSVR2_REPORT_OUTPUT;
            report.length = r.len() as u8;
            report.bytes[..r.len()].copy_from_slice(r);
        }
        // SAFETY: `out` is non-null and writable for one struct (contract).
        unsafe { put(out, report) };
        next.report.map(|_| ()).ok_or(PunktfunkStatus::NoFrame)
    })
}

#[cfg(feature = "quic")]
fn hand_body(p: &pf_psvr2::HandPose) -> PunktfunkVrBody {
    let q = p.orientation;
    PunktfunkVrBody {
        position: p.position,
        orientation: [q.w, q.x, q.y, q.z],
        linear_velocity: p.linear_velocity,
        angular_velocity: p.angular_velocity,
        tracking: match (p.placed, p.oriented) {
            (true, _) => PUNKTFUNK_VR_TRACKING_TRACKED,
            (false, true) => PUNKTFUNK_VR_TRACKING_ROTATION_ONLY,
            (false, false) => PUNKTFUNK_VR_TRACKING_LOST,
        },
        reserved: [0; 3],
    }
}

/// A controller as the wire has it. Its arrival clock plus `to_host_ns` is host time.
#[cfg(feature = "quic")]
fn wire_controller(i: &pf_psvr2::Inputs, to_host_ns: i64) -> PunktfunkVrController {
    let grip = i.report.buttons & sense::buttons::GRIP != 0;
    PunktfunkVrController {
        model: PUNKTFUNK_VR_MODEL_PSVR2_SENSE,
        plays: PUNKTFUNK_VR_PLAYS_PULSES | PUNKTFUNK_VR_PLAYS_TRIGGER_EFFECTS,
        charge: i.charge.unwrap_or(PUNKTFUNK_VR_BATTERY_UNKNOWN),
        power: i.power as u8,
        touched: i.touched,
        edges: i.edges,
        reserved: [0; 2],
        reported_ns: i.reported_ns.saturating_add(to_host_ns) as u64,
        stick: i.report.stick,
        trigger: i.report.trigger,
        // The Sense's grip is a button with a proximity sensor.
        grip: f32::from(u8::from(grip)),
        trigger_near: i.report.trigger_proximity,
        grip_near: i.report.grip_proximity,
    }
}

/// Both hands at `at_ns`, into `state`: each controller that reported in the 500 ms before it,
/// and its grip pose while the headset has a pose. Their four `present` bits are set or cleared;
/// the rest of `state` is the caller's and stays. `to_host_ns` is what turns a time on the
/// clock of the arrival times into host time, for `reported_ns`.
///
/// # Safety
/// `c` is a live handle; `state` is null or writable for its own `struct_size` bytes, which is
/// set.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_at(
    c: *const PunktfunkPsvr2Controllers,
    at_ns: i64,
    to_host_ns: i64,
    state: *mut PunktfunkVrState,
) -> PunktfunkStatus {
    answer(|| {
        // SAFETY: null or a live handle (contract).
        let c = &unsafe { live(c) }?.inner;
        // SAFETY: null or readable for its own `struct_size` bytes (contract).
        let mut s = unsafe { sized(state, VR_STATE_MIN_SIZE) }?;
        let mut put_bit = |there: bool, bit: u8| match there {
            true => s.present |= bit,
            false => s.present &= !bit,
        };
        let (poses, inputs) = (c.poses_at(at_ns), c.inputs_at(at_ns));
        put_bit(poses[0].is_some(), PUNKTFUNK_VR_STATE_LEFT_HAND);
        put_bit(poses[1].is_some(), PUNKTFUNK_VR_STATE_RIGHT_HAND);
        put_bit(inputs[0].is_some(), PUNKTFUNK_VR_STATE_LEFT);
        put_bit(inputs[1].is_some(), PUNKTFUNK_VR_STATE_RIGHT);
        for (pose, out) in poses.iter().zip([&mut s.left_hand, &mut s.right_hand]) {
            *out = pose.as_ref().map_or(*out, hand_body);
        }
        for (i, out) in inputs.iter().zip([&mut s.left, &mut s.right]) {
            *out = i.as_ref().map_or(*out, |i| wire_controller(i, to_host_ns));
        }
        // SAFETY: `state` is non-null and writable for the bytes it declares, which cover the
        // first form of the struct (contract, and `sized` took it); `s` is a local.
        unsafe {
            ptr::copy_nonoverlapping(
                (&raw const s).cast::<u8>(),
                state.cast::<u8>(),
                VR_STATE_MIN_SIZE,
            )
        };
        Ok(())
    })
}

#[cfg(all(test, feature = "quic"))]
pub(crate) use tests::a_controller_crosses_field_by_field;
#[cfg(test)]
pub(crate) use tests::the_tracker_answers_from_the_captured_headset;

#[cfg(test)]
mod tests {
    use super::*;
    use pf_psvr2::recording::{Reader, Stream};

    const STILL: &[u8] = include_bytes!("../../pf-psvr2/tests/fixtures/still-desk.hallrec");

    /// The fixture's records in arrival order: stream, arrival, bytes.
    fn records() -> Vec<(Stream, i64, Vec<u8>)> {
        Reader::new(STILL)
            .unwrap()
            .map(|r| r.unwrap())
            .map(|r| (r.stream, r.t_ns as i64, r.data))
            .collect()
    }

    /// Fed the captured headset through the C calls, the tracker answers with a predicted pose
    /// near the headset's own, and every motion report says the headset lies unworn.
    #[test]
    pub(crate) fn the_tracker_answers_from_the_captured_headset() {
        let h = punktfunk_psvr2_headset_new();
        assert!(!h.is_null());
        let (mut last, mut poses, mut motions) = (0, 0, 0);
        for (stream, t, data) in records() {
            let mut refused = 0xEE;
            let mut status = PunktfunkPsvr2Status::default();
            // SAFETY: `h` is live; `data` is readable for its length; the out-params are locals.
            let s = unsafe {
                match stream {
                    Stream::Slam => {
                        poses += 1;
                        punktfunk_psvr2_headset_feed_pose(
                            h,
                            data.as_ptr(),
                            data.len(),
                            t,
                            &mut refused,
                        )
                    }
                    Stream::Status => {
                        motions += 1;
                        let (p, n) = (data.as_ptr(), data.len());
                        let s = punktfunk_psvr2_headset_feed_motion(
                            h,
                            p,
                            n,
                            t,
                            &mut status,
                            &mut refused,
                        );
                        assert_eq!(
                            (status.display_link, status.worn, status.ipd_mm),
                            (1, 0, 59)
                        );
                        s
                    }
                    _ => continue,
                }
            };
            assert_eq!((s, refused), (PunktfunkStatus::Ok, PUNKTFUNK_PSVR2_TAKEN));
            last = t;
        }
        assert_eq!((poses, motions), (144, 1200));
        let mut pose = PunktfunkPsvr2Pose::default();
        // SAFETY: `h` is live; `pose` is a local.
        let s = unsafe { punktfunk_psvr2_headset_pose_at(h, last + 20_000_000, &mut pose) };
        assert_eq!(s, PunktfunkStatus::Ok);
        assert!(pose.flags & PUNKTFUNK_PSVR2_PREDICTED != 0);
        let q = pose.orientation;
        assert!((q.iter().map(|c| c * c).sum::<f32>() - 1.0).abs() < 1e-3);
        assert!(pose.pose_age_ns > 0);
        // Half a second past the last report there is no answer.
        let before = pose;
        // SAFETY: as above.
        let s = unsafe { punktfunk_psvr2_headset_pose_at(h, last + 600_000_000, &mut pose) };
        assert_eq!((s, pose), (PunktfunkStatus::NoFrame, before));
        // SAFETY: `h` is live and freed once.
        unsafe { punktfunk_psvr2_headset_free(h) };
    }

    /// A refused report names its reason; null and short arguments are statuses, not reads.
    #[test]
    fn bad_reports_and_arguments_are_refused() {
        let h = punktfunk_psvr2_headset_new();
        let short = [0u8; 100];
        let mut refused = 0xEE;
        let mut status = PunktfunkPsvr2Status {
            ipd_mm: 7,
            ..Default::default()
        };
        let mut pose = PunktfunkPsvr2Pose::default();
        let null = std::ptr::null();
        // SAFETY: `h` is live; every buffer is a local of the length passed; null arguments
        // are the documented reported-not-UB cases.
        unsafe {
            let p = short.as_ptr();
            let s = punktfunk_psvr2_headset_feed_pose(h, p, short.len(), 0, &mut refused);
            assert_eq!(
                (s, refused),
                (PunktfunkStatus::BadPacket, PUNKTFUNK_PSVR2_REFUSED_PARSE)
            );
            let s = punktfunk_psvr2_headset_feed_motion(h, p, 33, 0, &mut status, &mut refused);
            let truncated = PUNKTFUNK_PSVR2_REFUSED_TRUNCATED;
            assert_eq!(
                (s, refused, status.ipd_mm),
                (PunktfunkStatus::BadPacket, truncated, 7)
            );
            let s = punktfunk_psvr2_headset_feed_pose(h, null, 512, 0, std::ptr::null_mut());
            assert_eq!(s, PunktfunkStatus::NullPointer);
            let s = punktfunk_psvr2_headset_feed_motion(
                ptr::null(),
                p,
                32,
                0,
                &mut status,
                &mut refused,
            );
            assert_eq!(s, PunktfunkStatus::NullPointer);
            let s = punktfunk_psvr2_headset_feed_pose(h, p, usize::MAX, 0, &mut refused);
            assert_eq!(s, PunktfunkStatus::InvalidArg);
            assert_eq!(
                punktfunk_psvr2_headset_pose_at(h, 0, &mut pose),
                PunktfunkStatus::NoFrame
            );
            let s = punktfunk_psvr2_headset_pose_at(h, 0, std::ptr::null_mut());
            assert_eq!(s, PunktfunkStatus::NullPointer);
            assert_eq!(
                punktfunk_psvr2_headset_pose_at(ptr::null(), 0, &mut pose),
                PunktfunkStatus::NullPointer
            );
            punktfunk_psvr2_headset_free(h);
            punktfunk_psvr2_headset_free(std::ptr::null_mut());
        }
    }

    #[test]
    fn a_gaze_report_crosses_with_its_valid_bits() {
        let mut gaze = PunktfunkPsvr2Gaze {
            timestamp_us: 9,
            ..Default::default()
        };
        let report = records()
            .into_iter()
            .find(|r| r.0 == Stream::Gaze)
            .unwrap()
            .2;
        // SAFETY: `report` is readable for its length; `gaze` is a local.
        unsafe {
            let s = punktfunk_psvr2_parse_gaze(report.as_ptr(), report.len(), &mut gaze);
            assert_eq!(s, PunktfunkStatus::Ok);
            // No eye in the fixture is valid: no direction, no combined gaze.
            assert_eq!(gaze.left.valid & PUNKTFUNK_PSVR2_EYE_DIRECTION, 0);
            assert_eq!((gaze.combined_valid, gaze.valid), (0, 0));
            let s = punktfunk_psvr2_parse_gaze(report.as_ptr(), 327, &mut gaze);
            assert_eq!(s, PunktfunkStatus::BadPacket);
            let s = punktfunk_psvr2_parse_gaze(report.as_ptr(), report.len(), ptr::null_mut());
            assert_eq!(s, PunktfunkStatus::NullPointer);
        }
        // A synthetic report: the left eye looks straight ahead and blinks.
        let mut b = vec![0u8; pf_psvr2::GAZE_REPORT_SIZE];
        b[..2].copy_from_slice(b"GS");
        let mut put = |o: usize, v: &[u8]| b[o..o + v.len()].copy_from_slice(v);
        put(92 + 16, &1u32.to_le_bytes());
        put(92 + 28, &1f32.to_le_bytes());
        put(92 + 64, &1u32.to_le_bytes());
        put(92 + 68, &1u32.to_le_bytes());
        // SAFETY: `b` is readable for its length; `gaze` is a local.
        let s = unsafe { punktfunk_psvr2_parse_gaze(b.as_ptr(), b.len(), &mut gaze) };
        assert_eq!(s, PunktfunkStatus::Ok);
        let want = PUNKTFUNK_PSVR2_EYE_DIRECTION | PUNKTFUNK_PSVR2_EYE_BLINK;
        assert_eq!((gaze.left.valid, gaze.left.blink), (want, 1));
        assert_eq!(gaze.left.direction, [0.0, 0.0, -1.0]);
        assert_eq!(gaze.right.valid, 0);
    }

    /// `Debug` of the C gaze report says which values are there and prints none, a closed eye
    /// included.
    #[test]
    fn the_debug_of_a_c_gaze_report_holds_no_value() {
        let eye = PunktfunkPsvr2Eye {
            direction: [0.123456, -0.234567, 0.345678],
            origin_mm: [31.456789, 2.567891, -9.678912],
            pupil_diameter_mm: 3.789123,
            valid: 0x0F,
            blink: 1,
            reserved: [0; 2],
        };
        let gaze = PunktfunkPsvr2Gaze {
            left: eye,
            right: eye,
            combined_direction: [0.891234, 0.912345, -0.135791],
            combined_valid: 1,
            ..Default::default()
        };
        let said = format!("{eye:?} {gaze:?} {eye:#?} {gaze:#?}");
        for hidden in [
            "123456", "234567", "345678", "456789", "567891", "678912", "789123", "891234",
            "912345", "135791", "blink",
        ] {
            assert!(!said.contains(hidden), "{hidden}");
        }
        assert!(said.contains("valid: 15") && said.contains("combined_valid: 1"));
    }

    /// The parser reads the payload after the GET's header: version 4 turns the raw offsets and
    /// angles into Monado's parameters, an older version gives the fallback.
    #[test]
    fn the_lens_calibration_parses() {
        let mut block = vec![0u8; PUNKTFUNK_PSVR2_DISTORTION_BLOCK_SIZE];
        block[0] = 4;
        let raw = [0.5f32, -0.25, 0.75, 0.125, 2.0, -3.0, 0.1, 0.0];
        for (i, v) in raw.iter().enumerate() {
            block[8 + i * 4..12 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        let mut d = PunktfunkPsvr2Distortion::default();
        let want = DistortionCalibration::parse(&block).unwrap();
        // SAFETY: `block` is readable for every length passed; `d` is a local.
        unsafe {
            let s = punktfunk_psvr2_parse_distortion(block.as_ptr(), block.len(), &mut d);
            assert_eq!(s, PunktfunkStatus::Ok);
            assert_eq!((d.params, d.version), (want.params, 4));
            assert!((d.params[4] - (-2f32).to_radians().cos()).abs() < 1e-6);
            block[0] = 3;
            let s = punktfunk_psvr2_parse_distortion(block.as_ptr(), 40, &mut d);
            assert_eq!(
                (s, d.params),
                (PunktfunkStatus::Ok, DistortionCalibration::FALLBACK)
            );
            let s = punktfunk_psvr2_parse_distortion(block.as_ptr(), 39, &mut d);
            assert_eq!(s, PunktfunkStatus::BadPacket);
            let s = punktfunk_psvr2_parse_distortion(std::ptr::null(), 40, &mut d);
            assert_eq!(s, PunktfunkStatus::NullPointer);
            // A raw offset that is not finite refuses the block.
            block[0] = 4;
            block[8..12].copy_from_slice(&f32::NAN.to_le_bytes());
            let before = d;
            let s = punktfunk_psvr2_parse_distortion(block.as_ptr(), block.len(), &mut d);
            assert_eq!((s, d), (PunktfunkStatus::BadPacket, before));
        }
    }

    /// The requests are the bytes the transport's `Psvr2Request` takes: sub-command 1, brightness
    /// one byte 0 to 31, camera mode eight bytes with a first word of 1. A short buffer gets the
    /// length and no bytes; an unknown mode or a brightness that is not finite gets nothing.
    #[test]
    fn the_control_requests_are_the_known_bytes() {
        let mut buf = [0xAAu8; PUNKTFUNK_PSVR2_REQUEST_MAX];
        let mut len = 0usize;
        let (p, cap) = (buf.as_mut_ptr(), buf.len());
        // SAFETY: `buf` is writable for `cap` bytes; `len` is a local.
        unsafe {
            let s = punktfunk_psvr2_brightness_request(1.0, p, cap, &mut len);
            assert_eq!(s, PunktfunkStatus::Ok);
            assert_eq!(buf[..len], [0x12, 0, 1, 0, 1, 0, 0, 0, 31]);
            let s = punktfunk_psvr2_brightness_request(0.0, p, cap, &mut len);
            assert_eq!(
                (s, &buf[..len]),
                (PunktfunkStatus::Ok, &[0x12, 0, 1, 0, 1, 0, 0, 0, 0][..])
            );
            let s = punktfunk_psvr2_camera_mode_request(0, p, cap, &mut len);
            assert_eq!(s, PunktfunkStatus::Ok);
            assert_eq!(
                buf[..len],
                [0x0B, 0, 1, 0, 8, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]
            );
            let s = punktfunk_psvr2_camera_mode_request(4, p, cap, &mut len);
            assert_eq!(s, PunktfunkStatus::Ok);
            assert_eq!(
                buf[..len],
                [0x0B, 0, 1, 0, 8, 0, 0, 0, 1, 0, 0, 0, 4, 0, 0, 0]
            );
            assert_eq!(len, PUNKTFUNK_PSVR2_REQUEST_MAX);
            buf = [0xAA; PUNKTFUNK_PSVR2_REQUEST_MAX];
            let s = punktfunk_psvr2_brightness_request(0.5, p, 8, &mut len);
            assert_eq!((s, len, buf), (PunktfunkStatus::InvalidArg, 9, [0xAA; 16]));
            let s = punktfunk_psvr2_camera_mode_request(2, p, cap, &mut len);
            assert_eq!(s, PunktfunkStatus::InvalidArg);
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                len = 0;
                let s = punktfunk_psvr2_brightness_request(bad, p, cap, &mut len);
                assert_eq!((s, len, buf), (PunktfunkStatus::InvalidArg, 0, [0xAA; 16]));
            }
            let s = punktfunk_psvr2_brightness_request(0.5, ptr::null_mut(), 9, &mut len);
            assert_eq!(s, PunktfunkStatus::NullPointer);
        }
    }

    /// A right controller's `n`th Bluetooth report, 15 ms after the one before it: its aim level,
    /// every input held but the trigger's click, charging, turning left at 2 rad/s from the second on.
    #[cfg(feature = "quic")]
    fn sense_report(n: u32) -> [u8; 78] {
        let mut b = [0u8; 78];
        b[0] = 0x31;
        b[2..7].copy_from_slice(&[192, 64, 51, 102, 153]); // stick x, y, trigger, proximities
        b[9..12].copy_from_slice(&[0x02 | 0x04 | 0x20, 0x02 | 0x08 | 0x10 | 0x80, 0x0F]);
        b[13..17].copy_from_slice(&n.to_le_bytes());
        // The world's up in the sensor's axes: 1 g is 4080 counts, 2 rad/s are 938.
        let (gyro, accel): ([i16; 3], [i16; 3]) = ([0, 605, 717], [0, 2630, 3120]);
        for k in 0..3 {
            let gyro = if n == 0 { 0 } else { gyro[k] };
            b[17 + k * 2..19 + k * 2].copy_from_slice(&gyro.to_le_bytes());
            b[23 + k * 2..25 + k * 2].copy_from_slice(&accel[k].to_le_bytes());
        }
        b[29..33].copy_from_slice(&(n * 45_000).to_le_bytes()); // thirds of a microsecond
        b[43] = 0x16; // charging, level 6
        let crc = sense::crc32(&[0xA1], &b[..74]);
        b[74..].copy_from_slice(&crc.to_le_bytes());
        b
    }

    /// Where the -z axis of an orientation `w, x, y, z` points.
    #[cfg(feature = "quic")]
    fn thumb_side([w, x, y, z]: [f32; 4]) -> [f32; 3] {
        [
            -2.0 * (x * z + w * y),
            -2.0 * (y * z - w * x),
            2.0 * (x * x + y * y) - 1.0,
        ]
    }

    #[cfg(feature = "quic")]
    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 0.01)
    }

    /// A report fed through the C calls comes back as the wire's controller, field by field, and
    /// an output as its reports; the left hand, the camera and a detached hand have none.
    #[cfg(feature = "quic")]
    #[test]
    pub(crate) fn a_controller_crosses_field_by_field() {
        let h = punktfunk_psvr2_headset_new();
        // SAFETY: every handle is live until its free at the end of this block; every buffer is a
        // local or fixture of the length passed, or a documented null case.
        unsafe {
            let c = punktfunk_psvr2_controllers_new(h);
            assert!(!c.is_null());
            assert!(punktfunk_psvr2_controllers_new(ptr::null()).is_null());
            let mut last = 0;
            for (stream, t, data) in records() {
                let (p, n) = (data.as_ptr(), data.len());
                let (none, skip) = (ptr::null_mut(), ptr::null_mut());
                match stream {
                    Stream::Slam => punktfunk_psvr2_headset_feed_pose(h, p, n, t, none),
                    Stream::Status => punktfunk_psvr2_headset_feed_motion(h, p, n, t, skip, none),
                    _ => continue,
                };
                last = t;
            }
            let mut head = PunktfunkPsvr2Pose::default();
            let s = punktfunk_psvr2_headset_pose_at(h, last, &mut head);
            assert_eq!(s, PunktfunkStatus::Ok);
            // The controllers keep the tracker.
            punktfunk_psvr2_headset_free(h);

            let report = sense_report(0);
            let mut changed = 0xEE;
            let mut feed = |source, len| {
                let p = report.as_ptr();
                let s = punktfunk_psvr2_controllers_feed(c, source, p, len, last, &mut changed);
                (s, changed)
            };
            let right_hand = PUNKTFUNK_PSVR2_SOURCE_RIGHT;
            assert_eq!(feed(right_hand, 78), (PunktfunkStatus::Ok, 1));
            assert_eq!(feed(right_hand, 78), (PunktfunkStatus::Ok, 0));
            let left_hand = PUNKTFUNK_PSVR2_SOURCE_LEFT;
            assert_eq!(feed(left_hand, 77), (PunktfunkStatus::BadPacket, 0));
            assert_eq!(
                feed(PUNKTFUNK_PSVR2_SOURCE_CAMERA, 78).0,
                PunktfunkStatus::Unsupported
            );
            assert_eq!(feed(5, 78).0, PunktfunkStatus::InvalidArg);
            assert_eq!(feed(left_hand, 78).0, PunktfunkStatus::Ok);

            let hands = PUNKTFUNK_VR_STATE_LEFT_HAND | PUNKTFUNK_VR_STATE_RIGHT_HAND;
            let controllers = PUNKTFUNK_VR_STATE_LEFT | PUNKTFUNK_VR_STATE_RIGHT;
            let others = PUNKTFUNK_VR_STATE_HEAD | PUNKTFUNK_VR_STATE_COMPLETE;
            let mut asked = PunktfunkVrState {
                struct_size: VR_STATE_MIN_SIZE as u32,
                // All set, as a state that is used again has them.
                present: others | hands | controllers,
                pose_ns: 5,
                ..Default::default()
            };
            asked.left.charge = 7;
            const TO_HOST: i64 = 3_000;
            let at = |ns: i64| {
                let mut state = asked;
                let s = punktfunk_psvr2_controllers_at(c, ns, TO_HOST, &mut state);
                assert_eq!(s, PunktfunkStatus::Ok);
                state
            };
            let both = at(last);
            assert_eq!(both.present, others | hands | controllers);
            assert_ne!(both.left_hand.position, both.right_hand.position);
            let s = punktfunk_psvr2_controllers_detach(c, PUNKTFUNK_VR_HAND_LEFT);
            assert_eq!(s, PunktfunkStatus::Ok);
            // What is not there is cleared and not written; the caller's own part stays.
            let state = at(last);
            let right_bits = PUNKTFUNK_VR_STATE_RIGHT_HAND | PUNKTFUNK_VR_STATE_RIGHT;
            assert_eq!((state.present, state.pose_ns), (others | right_bits, 5));
            assert_eq!((state.left, state.left_hand), (asked.left, asked.left_hand));
            let (right, hand) = (state.right, state.right_hand);
            assert_eq!(hand.tracking, PUNKTFUNK_VR_TRACKING_ROTATION_ONLY);
            assert_eq!(hand.linear_velocity, [0.0; 3]);
            assert_ne!(hand.position, [0.0; 3]);
            assert!(near(hand.angular_velocity, [0.0; 3]));
            // Aimed level where the head looks, the grip's -z points up and 30° ahead.
            let q = head.orientation;
            let ahead = [
                -2.0 * (q[1] * q[3] + q[0] * q[2]),
                2.0 * (q[1] * q[1] + q[2] * q[2]) - 1.0,
            ];
            let flat = ahead[0].hypot(ahead[1]);
            assert!(flat > 0.5);
            let thumb = thumb_side(hand.orientation);
            let expected = [0.5 * ahead[0] / flat, 0.866, 0.5 * ahead[1] / flat];
            assert!(near(thumb, expected), "{thumb:?} {expected:?}");

            // A turn to the left is a positive rate about the world's up.
            let turning = sense_report(1);
            let later = last + 15_000_000;
            let skip = ptr::null_mut();
            let p = turning.as_ptr();
            punktfunk_psvr2_controllers_feed(c, right_hand, p, 78, later, skip);
            let turned = at(later).right_hand;
            let rate = turned.angular_velocity;
            assert!(near(rate, [0.0, 2.0, 0.0]), "{rate:?}");
            let thumb = thumb_side(turned.orientation);
            assert!(expected[2] * thumb[0] - expected[0] * thumb[2] > 0.002);
            let plays = PUNKTFUNK_VR_PLAYS_PULSES | PUNKTFUNK_VR_PLAYS_TRIGGER_EFFECTS;
            assert_eq!((right.model, right.plays), (1, plays));
            assert_eq!(right.reported_ns, (last + TO_HOST) as u64);
            // Every button but the trigger, every touch there is.
            assert_eq!(right.edges, [0, 1, 1, 1, 1, 1, 1, 0]);
            assert_eq!(
                u32::from(right.touched),
                PUNKTFUNK_VR_BUTTON_TRIGGER
                    | PUNKTFUNK_VR_BUTTON_GRIP
                    | PUNKTFUNK_VR_BUTTON_STICK
                    | PUNKTFUNK_VR_BUTTON_LOWER
                    | PUNKTFUNK_VR_BUTTON_UPPER
            );
            assert_eq!(right.stick, [0.5, 0.5]);
            let analog = [
                right.trigger,
                right.grip,
                right.trigger_near,
                right.grip_near,
            ];
            assert_eq!(analog, [0.2, 1.0, 0.4, 0.6]);
            let charging = PUNKTFUNK_VR_POWER_CHARGING;
            assert_eq!((right.charge, right.power), (65, charging));

            let mut out = PunktfunkPsvr2Report {
                kind: 0xEE,
                length: 0xEE,
                bytes: [0xEE; PUNKTFUNK_PSVR2_REPORT_MAX],
                due_ns: 0,
            };
            let mut next = |hand, now| {
                let s = punktfunk_psvr2_controllers_next_output(c, hand, now, &mut out);
                (s, out)
            };
            let hand = PUNKTFUNK_VR_HAND_RIGHT;
            // The first report frees what an earlier run left on.
            let (s, r) = next(hand, last);
            assert_eq!((s, r.kind), (PunktfunkStatus::Ok, 1));
            assert_eq!((r.length, r.bytes[0], r.bytes[5]), (78, 0x31, 0));
            let (s, r) = next(hand, last);
            assert_eq!((s, r.kind), (PunktfunkStatus::NoFrame, 0));
            assert_eq!((r.length, r.due_ns), (0, i64::MAX));

            let mut output = PunktfunkVrOutput {
                struct_size: VR_OUTPUT_MIN_SIZE as u32,
                hand,
                pulse: 3,
                frequency_hz: 160.0,
                amplitude: 1.0,
                remaining_us: 250_000,
                trigger_effect: [0x21, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
                ..Default::default()
            };
            let play = |o: &PunktfunkVrOutput| punktfunk_psvr2_controllers_output(c, o, last);
            assert_eq!(play(&output), PunktfunkStatus::Ok);
            let end = last + 250_000_000;
            let (s, r) = next(hand, last);
            assert_eq!((s, r.due_ns, r.bytes[5]), (PunktfunkStatus::Ok, end, 255));
            assert_eq!(r.bytes[7..18], output.trigger_effect);
            let (s, r) = next(hand, end);
            assert_eq!((s, r.due_ns), (PunktfunkStatus::Ok, i64::MAX));
            assert_eq!((r.bytes[5], r.bytes[7]), (0, 0x21));
            output = PunktfunkVrOutput {
                struct_size: VR_OUTPUT_MIN_SIZE as u32,
                hand,
                ..Default::default()
            };
            assert_eq!(play(&output), PunktfunkStatus::Ok);
            assert_eq!(next(hand, end).1.bytes[7], 0x05);
            assert_eq!(next(2, end).0, PunktfunkStatus::InvalidArg);
            output.hand = 2;
            assert_eq!(play(&output), PunktfunkStatus::InvalidArg);
            (output.hand, output.struct_size) = (hand, 31);
            assert_eq!(play(&output), PunktfunkStatus::InvalidArg);

            // The controllers are told while the headset has no pose, their hands are not.
            let blind = last + 1_000_000_000;
            for side in [left_hand, right_hand] {
                punktfunk_psvr2_controllers_feed(c, side, p, 78, blind, skip);
            }
            assert_eq!(at(blind).present, others | controllers);
            assert_eq!(
                punktfunk_psvr2_controllers_detach(c, hand),
                PunktfunkStatus::Ok
            );
            assert_eq!(at(blind).present, others | PUNKTFUNK_VR_STATE_LEFT);
            let s = punktfunk_psvr2_controllers_at(c, last, 0, ptr::null_mut());
            assert_eq!(s, PunktfunkStatus::NullPointer);
            let mut short = PunktfunkVrState {
                struct_size: VR_STATE_MIN_SIZE as u32 - 1,
                ..asked
            };
            let s = punktfunk_psvr2_controllers_at(c, last, 0, &mut short);
            assert_eq!(s, PunktfunkStatus::InvalidArg);
            let half = [0u8; 64];
            let s =
                punktfunk_psvr2_controllers_calibrate(c, hand, half.as_ptr(), half.as_ptr(), 64);
            assert_eq!(s, PunktfunkStatus::BadPacket);
            let s = punktfunk_psvr2_controllers_feed(ptr::null(), 0, p, 78, last, skip);
            assert_eq!(s, PunktfunkStatus::NullPointer);
            punktfunk_psvr2_controllers_free(c);
            punktfunk_psvr2_controllers_free(ptr::null_mut());
        }
    }

    /// Without a placing, or in a library without the hands, the camera reports change nothing
    /// and the status has nothing to say.
    #[test]
    fn the_hands_calls_without_a_calibration() {
        let h = punktfunk_psvr2_headset_new();
        let lights = vec![0u8; pf_psvr2::LIGHT_REPORT_SIZE];
        let missing = c"/no/such/hands.json";
        let mut status = PunktfunkPsvr2Hands::default();
        // SAFETY: `h` and `c` are live until freed here; every buffer is a local of the length
        // passed; null arguments are documented cases.
        unsafe {
            let c = punktfunk_psvr2_controllers_new(h);
            let skip = ptr::null_mut();
            let feed = |source| {
                punktfunk_psvr2_controllers_feed(c, source, lights.as_ptr(), lights.len(), 0, skip)
            };
            let on = cfg!(feature = "hands");
            let ok_or_unsupported = if on {
                PunktfunkStatus::Ok
            } else {
                PunktfunkStatus::Unsupported
            };
            assert_eq!(feed(PUNKTFUNK_PSVR2_SOURCE_LIGHTS), ok_or_unsupported);
            assert_eq!(
                feed(PUNKTFUNK_PSVR2_SOURCE_CAMERA_CALIBRATION),
                ok_or_unsupported
            );
            let none = if on {
                PunktfunkStatus::NoFrame
            } else {
                PunktfunkStatus::Unsupported
            };
            assert_eq!(
                punktfunk_psvr2_controllers_hands_status(c, 0, &mut status),
                none
            );
            assert_eq!(status, PunktfunkPsvr2Hands::default());
            let io = if on {
                PunktfunkStatus::Io
            } else {
                PunktfunkStatus::Unsupported
            };
            assert_eq!(punktfunk_psvr2_controllers_hands(c, missing.as_ptr()), io);
            let start = punktfunk_psvr2_controllers_learn_hands;
            assert_eq!(start(c, ptr::null()), ok_or_unsupported);
            assert_eq!(
                punktfunk_psvr2_controllers_hands(c, ptr::null()),
                ok_or_unsupported
            );
            for call in [punktfunk_psvr2_controllers_hands, start] {
                let no_handle = call(ptr::null(), ptr::null());
                assert_eq!(no_handle, PunktfunkStatus::NullPointer);
            }
            #[cfg(feature = "hands")]
            {
                let bad =
                    std::env::temp_dir().join(format!("pf-hands-bad-{}.json", std::process::id()));
                std::fs::write(
                    &bad,
                    b"{\"format\": \"punktfunk-psvr2-hands\", \"version\": 1}",
                )
                .unwrap();
                let path = std::ffi::CString::new(bad.to_str().unwrap()).unwrap();
                assert_eq!(
                    punktfunk_psvr2_controllers_hands(c, path.as_ptr()),
                    PunktfunkStatus::InvalidArg
                );
                std::fs::remove_file(bad).unwrap();
            }
            punktfunk_psvr2_controllers_free(c);
            punktfunk_psvr2_headset_free(h);
        }
    }
}
