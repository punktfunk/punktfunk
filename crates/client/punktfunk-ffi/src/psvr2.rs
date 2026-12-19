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
/// −z forward. The origin is where the headset's own tracker put it. The library writes it
/// whole; growing it is an ABI bump.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkPsvr2Pose {
    /// Changes when the tracker jumps (a gap, a large correction): a picture drawn for another
    /// generation must not be turned to this one.
    pub tracking_generation: u64,
    /// How far the asked moment lies past the pose report the answer starts from.
    pub pose_age_ns: i64,
    /// The centre between the eyes.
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
#[derive(Clone, Copy, Debug, Default, PartialEq)]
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

/// One gaze report. The library writes it whole; growing it is an ABI bump.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PunktfunkPsvr2Gaze {
    pub left: PunktfunkPsvr2Eye,
    pub right: PunktfunkPsvr2Eye,
    /// Both eyes together, a unit direction; zero unless `combined_valid`.
    pub combined_direction: [f32; 3],
    /// The headset's own microsecond stamp; its relation to the pose clock is unknown.
    pub timestamp_us: u32,
    /// Non-zero when `combined_direction` is set.
    pub combined_valid: u8,
    /// The headset's convergence flag. A hint, not the validity of the whole sample.
    pub valid: u8,
    /// Zero.
    pub reserved: [u8; 2],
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
/// stream first: a stale pose is then refused.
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
            Ok(()) => PunktfunkStatus::Ok,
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
/// a real-time one may call: a camera feed takes as long as its tracker needs, every other call
/// holds a lock for a few microseconds. `arrival_ns`, `now_ns` and `at_ns` are nanoseconds on one
/// monotonic clock, the one the headset's reports are fed with: `CLOCK_UPTIME_RAW` on a Mac.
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

/// Bytes of every report [`punktfunk_psvr2_controllers_next_output`] makes, report id first.
pub const PUNKTFUNK_PSVR2_OUTPUT_REPORT_SIZE: usize = 78;
const _: () = assert!(PUNKTFUNK_PSVR2_OUTPUT_REPORT_SIZE == sense::OUTPUT_REPORT_LEN);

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

/// Free both controllers. NULL is a no-op.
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
/// # Safety
/// `c` is a live handle; `bytes` is readable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_feed(
    c: *const PunktfunkPsvr2Controllers,
    source: u8,
    bytes: *const u8,
    len: usize,
    arrival_ns: i64,
) -> PunktfunkStatus {
    answer(|| {
        if source == PUNKTFUNK_PSVR2_SOURCE_CAMERA {
            return Err(PunktfunkStatus::Unsupported);
        }
        // SAFETY: null or a live handle (contract).
        let (c, side) = unsafe { one_controller(c, source) }?;
        // SAFETY: null or readable for `len` bytes (contract).
        let bytes = unsafe { in_bytes(bytes, len) }?;
        c.feed(side, bytes, arrival_ns)
            .map_err(|_| PunktfunkStatus::BadPacket)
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
/// orientation, calibration and vibration are forgotten.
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

/// Vibrate the controller in `hand` (`PUNKTFUNK_VR_HAND_*`) from `now_ns`, in place of what it
/// plays: the values of a [`PunktfunkVrHapticPulse`]. An `amplitude` of 0 stops it, a
/// `duration_s` of 0 is the shortest pulse. Dropped, with `Ok`, for a controller that is silent
/// or on a cable. [`punktfunk_psvr2_controllers_next_output`] makes its reports: call it next.
///
/// # Safety
/// `c` is a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_play(
    c: *const PunktfunkPsvr2Controllers,
    hand: u8,
    frequency_hz: f32,
    amplitude: f32,
    duration_s: f32,
    now_ns: i64,
) -> PunktfunkStatus {
    answer(|| {
        // SAFETY: null or a live handle (contract).
        let (c, side) = unsafe { one_controller(c, hand) }?;
        c.play(side, frequency_hz, amplitude, duration_s, now_ns);
        Ok(())
    })
}

/// The output report to send to the controller in `hand` (`PUNKTFUNK_VR_HAND_*`) now, into `out`.
/// `NoFrame`, with `out` untouched, when none is due. Either way `due_ns` (null skips it) is when
/// to ask again, `INT64_MAX` with nothing under way; ask again in any case after each play and each
/// camera feed. Send the reports in the order they come, one sender per controller: each carries
/// a running number.
///
/// # Safety
/// `c` is a live handle; `out` is writable for [`PUNKTFUNK_PSVR2_OUTPUT_REPORT_SIZE`] bytes;
/// `due_ns` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_next_output(
    c: *const PunktfunkPsvr2Controllers,
    hand: u8,
    now_ns: i64,
    out: *mut u8,
    due_ns: *mut i64,
) -> PunktfunkStatus {
    answer(|| {
        // SAFETY: null or a live handle (contract).
        let (c, side) = unsafe { one_controller(c, hand) }?;
        if out.is_null() {
            return Err(PunktfunkStatus::NullPointer);
        }
        let next = c.next_output(side, now_ns);
        // SAFETY: null or writable for one value (contract).
        unsafe { put(due_ns, next.due_ns.unwrap_or(i64::MAX)) };
        let report = next.report.ok_or(PunktfunkStatus::NoFrame)?;
        // SAFETY: `out` is non-null and writable for the report's 78 bytes (contract), and a byte
        // array has alignment 1.
        unsafe {
            put(
                out.cast::<[u8; PUNKTFUNK_PSVR2_OUTPUT_REPORT_SIZE]>(),
                report,
            )
        };
        Ok(())
    })
}

/// A controller as the pose datagram carries it.
#[cfg(feature = "quic")]
fn wire_controller(p: &pf_psvr2::ControllerPose) -> PunktfunkVrController {
    use sense::buttons as from;
    let i = &p.inputs;
    let bits = |table: &[(u32, u32)]| {
        let held = table.iter().filter(|(from, _)| i.buttons & from != 0);
        held.fold(0, |bits, (_, to)| bits | to)
    };
    let q = p.orientation;
    PunktfunkVrController {
        pose: PunktfunkVrBody {
            position: p.position,
            orientation: [q.w, q.x, q.y, q.z],
            linear_velocity: [0.0; 3],
            angular_velocity: p.angular_velocity,
            tracking: if p.oriented {
                PUNKTFUNK_VR_TRACKING_ROTATION_ONLY
            } else {
                PUNKTFUNK_VR_TRACKING_LOST
            },
            reserved: [0; 3],
        },
        buttons: bits(&[
            (from::TRIGGER, PUNKTFUNK_VR_BUTTON_TRIGGER),
            (from::GRIP, PUNKTFUNK_VR_BUTTON_GRIP),
            (from::STICK, PUNKTFUNK_VR_BUTTON_STICK),
            (from::PS, PUNKTFUNK_VR_BUTTON_SYSTEM),
            (from::MENU, PUNKTFUNK_VR_BUTTON_MENU),
            (from::LOWER, PUNKTFUNK_VR_BUTTON_A),
            (from::UPPER, PUNKTFUNK_VR_BUTTON_B),
        ]),
        touches: bits(&[
            (from::TRIGGER_TOUCH, PUNKTFUNK_VR_BUTTON_TRIGGER),
            (from::GRIP_TOUCH, PUNKTFUNK_VR_BUTTON_GRIP),
            (from::STICK_TOUCH, PUNKTFUNK_VR_BUTTON_STICK),
            (from::LOWER_TOUCH, PUNKTFUNK_VR_BUTTON_A),
            (from::UPPER_TOUCH, PUNKTFUNK_VR_BUTTON_B),
        ]),
        stick: i.stick,
        trigger: i.trigger,
        // The Sense's grip is a button with a proximity sensor.
        grip: f32::from(u8::from(i.buttons & from::GRIP != 0)),
        trigger_proximity: i.trigger_proximity,
        grip_proximity: i.grip_proximity,
        battery: i.battery_percent,
        charging: u8::from(i.charging),
        reserved: [0; 2],
    }
}

/// Both controllers at `at_ns` as `punktfunk_connection_send_vr_pose` takes them: their grip
/// poses and every input. `present` gets [`PUNKTFUNK_VR_POSE_LEFT`] and
/// [`PUNKTFUNK_VR_POSE_RIGHT`] for those that reported in the last 500 ms; the other's struct is
/// untouched, as both are while the headset has no pose.
///
/// # Safety
/// `c` is a live handle; `left` and `right` are writable for one [`PunktfunkVrController`] each;
/// `present` is writable.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_psvr2_controllers_at(
    c: *const PunktfunkPsvr2Controllers,
    at_ns: i64,
    left: *mut PunktfunkVrController,
    right: *mut PunktfunkVrController,
    present: *mut u8,
) -> PunktfunkStatus {
    answer(|| {
        // SAFETY: null or a live handle (contract).
        let c = &unsafe { live(c) }?.inner;
        if left.is_null() || right.is_null() || present.is_null() {
            return Err(PunktfunkStatus::NullPointer);
        }
        let mut bits = 0;
        let slots = [
            (left, PUNKTFUNK_VR_POSE_LEFT),
            (right, PUNKTFUNK_VR_POSE_RIGHT),
        ];
        for (pose, (out, bit)) in c.poses_at(at_ns).iter().zip(slots) {
            if let Some(pose) = pose {
                // SAFETY: `out` is non-null and writable for one struct (contract).
                unsafe { put(out, wire_controller(pose)) };
                bits |= bit;
            }
        }
        // SAFETY: `present` is non-null and writable (contract).
        unsafe { put(present, bits) };
        Ok(())
    })
}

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
    fn the_tracker_answers_from_the_captured_headset() {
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
    /// every input held but the trigger's click, turning left at 2 rad/s from the second on.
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
    /// a pulse as its output reports; the left hand, the camera and a detached hand have none.
    #[cfg(feature = "quic")]
    #[test]
    fn a_controller_crosses_field_by_field() {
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
            let feed = |source, len| {
                punktfunk_psvr2_controllers_feed(c, source, report.as_ptr(), len, last)
            };
            assert_eq!(feed(PUNKTFUNK_PSVR2_SOURCE_RIGHT, 78), PunktfunkStatus::Ok);
            assert_eq!(
                feed(PUNKTFUNK_PSVR2_SOURCE_LEFT, 77),
                PunktfunkStatus::BadPacket
            );
            assert_eq!(
                feed(PUNKTFUNK_PSVR2_SOURCE_CAMERA, 78),
                PunktfunkStatus::Unsupported
            );
            assert_eq!(feed(3, 78), PunktfunkStatus::InvalidArg);

            let untouched = PunktfunkVrController {
                battery: 7,
                ..Default::default()
            };
            let (mut left, mut right, mut present) = (untouched, untouched, 0xEE);
            assert_eq!(feed(PUNKTFUNK_PSVR2_SOURCE_LEFT, 78), PunktfunkStatus::Ok);
            punktfunk_psvr2_controllers_at(c, last, &mut left, &mut right, &mut present);
            assert_eq!(present, PUNKTFUNK_VR_POSE_LEFT | PUNKTFUNK_VR_POSE_RIGHT);
            assert_ne!(left.pose.position, right.pose.position);
            let s = punktfunk_psvr2_controllers_detach(c, PUNKTFUNK_VR_HAND_LEFT);
            assert_eq!(s, PunktfunkStatus::Ok);
            (left, right) = (untouched, untouched);
            let s = punktfunk_psvr2_controllers_at(c, last, &mut left, &mut right, &mut present);
            assert_eq!((s, present), (PunktfunkStatus::Ok, PUNKTFUNK_VR_POSE_RIGHT));
            assert_eq!(left, untouched);
            assert_eq!(right.pose.tracking, PUNKTFUNK_VR_TRACKING_ROTATION_ONLY);
            assert_eq!(right.pose.linear_velocity, [0.0; 3]);
            assert_ne!(right.pose.position, [0.0; 3]);
            assert!(near(right.pose.angular_velocity, [0.0; 3]));
            // Aimed level where the head looks, the grip's -z points up and 30° ahead.
            let q = head.orientation;
            let ahead = [
                -2.0 * (q[1] * q[3] + q[0] * q[2]),
                2.0 * (q[1] * q[1] + q[2] * q[2]) - 1.0,
            ];
            let flat = ahead[0].hypot(ahead[1]);
            assert!(flat > 0.5);
            let thumb = thumb_side(right.pose.orientation);
            let expected = [0.5 * ahead[0] / flat, 0.866, 0.5 * ahead[1] / flat];
            assert!(near(thumb, expected), "{thumb:?} {expected:?}");

            // A turn to the left is a positive rate about the world's up.
            let turning = sense_report(1);
            let later = last + 15_000_000;
            let right_hand = PUNKTFUNK_PSVR2_SOURCE_RIGHT;
            punktfunk_psvr2_controllers_feed(c, right_hand, turning.as_ptr(), 78, later);
            let mut turned = untouched;
            punktfunk_psvr2_controllers_at(c, later, &mut left, &mut turned, &mut present);
            let rate = turned.pose.angular_velocity;
            assert!(near(rate, [0.0, 2.0, 0.0]), "{rate:?}");
            let thumb = thumb_side(turned.pose.orientation);
            assert!(expected[2] * thumb[0] - expected[0] * thumb[2] > 0.002);
            assert_eq!(
                right.buttons,
                PUNKTFUNK_VR_BUTTON_GRIP
                    | PUNKTFUNK_VR_BUTTON_STICK
                    | PUNKTFUNK_VR_BUTTON_SYSTEM
                    | PUNKTFUNK_VR_BUTTON_MENU
                    | PUNKTFUNK_VR_BUTTON_A
                    | PUNKTFUNK_VR_BUTTON_B
            );
            assert_eq!(
                right.touches,
                PUNKTFUNK_VR_BUTTON_TRIGGER
                    | PUNKTFUNK_VR_BUTTON_GRIP
                    | PUNKTFUNK_VR_BUTTON_STICK
                    | PUNKTFUNK_VR_BUTTON_A
                    | PUNKTFUNK_VR_BUTTON_B
            );
            assert_eq!(right.stick, [0.5, 0.5]);
            let analog = [
                right.trigger,
                right.grip,
                right.trigger_proximity,
                right.grip_proximity,
            ];
            assert_eq!(analog, [0.2, 1.0, 0.4, 0.6]);
            assert_eq!((right.battery, right.charging), (65, 1));

            let hand = PUNKTFUNK_VR_HAND_RIGHT;
            let (mut out, mut due) = ([0xEEu8; PUNKTFUNK_PSVR2_OUTPUT_REPORT_SIZE], 0);
            let mut next = |hand, now| {
                let s = punktfunk_psvr2_controllers_next_output(
                    c,
                    hand,
                    now,
                    out.as_mut_ptr(),
                    &mut due,
                );
                (s, out[0], out[5], due)
            };
            assert_eq!(
                next(hand, last),
                (PunktfunkStatus::NoFrame, 0xEE, 0xEE, i64::MAX)
            );
            let s = punktfunk_psvr2_controllers_play(c, hand, 160.0, 1.0, 0.25, last);
            assert_eq!(s, PunktfunkStatus::Ok);
            let end = last + 250_000_000;
            assert_eq!(next(hand, last), (PunktfunkStatus::Ok, 0x31, 255, end));
            assert_eq!(next(hand, end), (PunktfunkStatus::Ok, 0x31, 0, i64::MAX));
            assert_eq!(next(2, end).0, PunktfunkStatus::InvalidArg);

            assert_eq!(
                punktfunk_psvr2_controllers_detach(c, hand),
                PunktfunkStatus::Ok
            );
            let s = punktfunk_psvr2_controllers_at(c, last, &mut left, &mut right, &mut present);
            assert_eq!((s, present), (PunktfunkStatus::Ok, 0));
            let s =
                punktfunk_psvr2_controllers_at(c, last, &mut left, ptr::null_mut(), &mut present);
            assert_eq!(s, PunktfunkStatus::NullPointer);
            let half = [0u8; 64];
            let s =
                punktfunk_psvr2_controllers_calibrate(c, hand, half.as_ptr(), half.as_ptr(), 64);
            assert_eq!(s, PunktfunkStatus::BadPacket);
            let s = punktfunk_psvr2_controllers_feed(ptr::null(), 0, report.as_ptr(), 78, last);
            assert_eq!(s, PunktfunkStatus::NullPointer);
            punktfunk_psvr2_controllers_free(c);
            punktfunk_psvr2_controllers_free(ptr::null_mut());
        }
    }
}
