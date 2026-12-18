//! The PS VR2 headset as bytes (`pf_psvr2`): the head tracker behind an opaque handle, the gaze
//! parser, the control requests the transport may send and the lens calibration. No USB here:
//! the embedder reads the reports, stamps each with its arrival on one monotonic nanosecond
//! clock, and sends the requests built here.

use crate::*;
use pf_psvr2::psvr2::protocol::{self, report, DistortionCalibration, ParseError};
use pf_psvr2::Refused;

/// A PS VR2 head tracker from [`punktfunk_psvr2_headset_new`]. Feed it from the USB threads, ask
/// it from one real-time thread.
pub struct PunktfunkPsvr2Headset {
    inner: pf_psvr2::Headset,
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
            inner: pf_psvr2::Headset::new(),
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
    guard_void(|| {
        if !h.is_null() {
            // SAFETY: a live handle from `punktfunk_psvr2_headset_new`, freed once (contract).
            drop(unsafe { Box::from_raw(h) });
        }
    });
}

/// Borrow the tracker, or `NullPointer`.
///
/// # Safety
/// `h` is null or a live handle.
unsafe fn headset<'a>(
    h: *const PunktfunkPsvr2Headset,
) -> Result<&'a pf_psvr2::Headset, PunktfunkStatus> {
    // SAFETY: null or a live handle (contract); `as_ref` maps null to `None`.
    let h = unsafe { h.as_ref() }.ok_or(PunktfunkStatus::NullPointer)?;
    Ok(&h.inner)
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
    let h = unsafe { headset(h) }?;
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
        let h = match unsafe { headset(h) } {
            Ok(h) => h,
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
}
