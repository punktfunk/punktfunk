//! VideoToolbox hardware encode on macOS: H.264 and HEVC on the media engine.
//!
//! A `FramePayload::PixelBuffer` goes to the session as it is; VideoToolbox retains it until
//! the frame is encoded, and reads the layout and range off the buffer itself. A CPU frame
//! (packed RGB or NV12) is copied into a pixel buffer first. VideoToolbox writes NAL units
//! behind lengths and keeps the parameter sets aside; `vt_au` turns that into the Annex-B the
//! wire carries, parameter sets in-band on each keyframe. VideoToolbox's H.264 SPS states no
//! reorder bound; `vt_au` restates it with reorder 0, true because the session never reorders.
//!
//! The session asks for speed: no frame reordering, no periodic keyframe (one comes only on
//! request), and `RealTime` off, which on the media engine encodes each frame as fast as it can
//! instead of pacing it.
//!
//! HEVC runs under low-latency rate control, the one mode with long-term references: a loss is
//! repaired from a picture the client confirmed (`vt_ltr`). It is about half a millisecond slower
//! a frame than the ordinary mode, encodes one frame at a time, and drops a frame when even its
//! coarsest picture overspends the rate. So a session past [`LOW_LATENCY_PIXELS`], one the host
//! queues frames for, and one that drops two frames within a second each run in the ordinary
//! mode. So does H.264: a decoder shows wrong pictures after its long-term repair. There loss
//! recovery is a keyframe.
//!
//! Output arrives on VideoToolbox's own thread in submit order. The callback only queues the
//! sample buffer and rings the loop's AU wake; `poll` assembles it on the encode thread.

use crate::cpu_ingest::{CpuIngest, Target};
use crate::stall::poll_budget_ms;
use crate::vt_au::{annex_b, no_reorder_unit};
use crate::vt_ltr::Confirmations;
use crate::{
    Acked, AuWake, ChromaFormat, Codec, CodecSupport, EncodedFrame, Encoder, EncoderApi,
    EncoderCaps, FrameDropped, OpenParams,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use cros_codecs::codec::h265::parser as h265;
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, Type,
};
use objc2_core_media::{
    kCMSampleAttachmentKey_NotSync, kCMTimeInvalid, kCMVideoCodecType_H264, kCMVideoCodecType_HEVC,
    CMFormatDescription, CMSampleBuffer, CMTime,
    CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
    CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
};
use objc2_core_video::{
    kCVImageBufferCGColorSpaceKey, kCVImageBufferColorPrimaries_ITU_R_2020,
    kCVImageBufferColorPrimaries_ITU_R_709_2, kCVImageBufferTransferFunctionKey,
    kCVImageBufferTransferFunction_ITU_R_709_2, kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ,
    kCVImageBufferYCbCrMatrix_ITU_R_2020, kCVImageBufferYCbCrMatrix_ITU_R_709_2,
    kCVPixelBufferExtendedPixelsBottomKey, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    kCVPixelFormatType_444YpCbCr8BiPlanarVideoRange, CVAttachmentMode, CVPixelBuffer,
    CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_video_toolbox::{
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AverageBitRate,
    kVTCompressionPropertyKey_ColorPrimaries, kVTCompressionPropertyKey_DataRateLimits,
    kVTCompressionPropertyKey_EnableLTR, kVTCompressionPropertyKey_ExpectedFrameRate,
    kVTCompressionPropertyKey_MaxKeyFrameInterval,
    kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
    kVTCompressionPropertyKey_MinAllowedFrameQP,
    kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,
    kVTCompressionPropertyKey_ProfileLevel, kVTCompressionPropertyKey_RealTime,
    kVTCompressionPropertyKey_TransferFunction, kVTCompressionPropertyKey_YCbCrMatrix,
    kVTEncodeFrameOptionKey_AcknowledgedLTRTokens, kVTEncodeFrameOptionKey_ForceKeyFrame,
    kVTEncodeFrameOptionKey_ForceLTRRefresh, kVTInvalidSessionErr,
    kVTProfileLevel_H264_High_AutoLevel, kVTProfileLevel_HEVC_Main10_AutoLevel,
    kVTProfileLevel_HEVC_Main_AutoLevel, kVTSampleAttachmentKey_RequireLTRAcknowledgementToken,
    kVTSessionMalfunctionErr, kVTVideoEncoderList_CodecType,
    kVTVideoEncoderList_IsHardwareAccelerated, kVTVideoEncoderMalfunctionErr,
    kVTVideoEncoderNotAvailableNowErr, kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder, VTCompressionSession,
    VTCopyVideoEncoderList, VTEncodeInfoFlags, VTSessionSetProperty,
};
use pf_bitstream::h265::poc_widen::PocWidener;
use pf_frame::{CapturedFrame, FramePayload, HdrMeta, PixelFormat};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::ffi::{c_char, c_void};
use std::ptr::{self, NonNull};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The 4:4:4 HEVC profiles have no VideoToolbox constant; these are the values its encoder
/// list reports.
const HEVC_MAIN_444: &str = "HEVC_Main444_AutoLevel";
const HEVC_MAIN_444_10: &str = "HEVC_Main44410_AutoLevel";

/// The most pixels a second a low-latency session is opened for, 1440p at 144 Hz. An M4 encodes
/// a fifth more in that mode, and 4K at 120 Hz not even in the ordinary one.
const LOW_LATENCY_PIXELS: u64 = 2560 * 1440 * 144;

/// The property and value of VideoToolbox's fastest mode, which has no constant. Low-latency rate
/// control takes 1.7 times as long per frame without it.
const THROUGHPUT_MODE: &str = "ThroughputMode";
const TURBO: i64 = 5;
/// The attachment of a frame that answers `ForceLTRRefresh` from a long-term reference. It has no
/// constant.
const REFERENCE_WAS_REFRESHED: &str = "ReferenceWasRefreshed";

/// The session's `AllowFrameReordering`. The H.264 SPS states reorder 0 only while it is false.
const ALLOW_FRAME_REORDERING: bool = false;

/// The shortest window of the hard rate limit, in seconds. Under a shorter one the rate control
/// holds QP 51 after a rate change, a keyframe or a scene cut, from 60 to 240 fps.
const LIMIT_WINDOW_S: f64 = 0.5;

/// The finest QP an H.264 session codes at. Without a floor, the first frame of noise after a
/// still picture hangs the hardware encoder at 100 Mbit/s, even under a one-frame limit window,
/// and macOS can panic on the hung session. A still picture stops refining here.
const H264_MIN_QP: u8 = 20;

/// The profile a session opens at: H.264 High, HEVC Main, Main 10 or the 4:4:4 pair. H.264 at
/// 4:4:4, AV1 and PyroWave are refused.
fn profile(codec: Codec, ten_bit: bool, chroma: ChromaFormat) -> Result<CFRetained<CFString>> {
    // SAFETY: the profile constants are immutable CFStrings VideoToolbox exports.
    let (high, main, main10) = unsafe {
        (
            kVTProfileLevel_H264_High_AutoLevel,
            kVTProfileLevel_HEVC_Main_AutoLevel,
            kVTProfileLevel_HEVC_Main10_AutoLevel,
        )
    };
    Ok(match (codec, ten_bit, chroma) {
        (Codec::H264, _, ChromaFormat::Yuv420) => high.retain(),
        (Codec::H265, false, ChromaFormat::Yuv420) => main.retain(),
        (Codec::H265, true, ChromaFormat::Yuv420) => main10.retain(),
        (Codec::H265, false, ChromaFormat::Yuv444) => CFString::from_static_str(HEVC_MAIN_444),
        (Codec::H265, true, ChromaFormat::Yuv444) => CFString::from_static_str(HEVC_MAIN_444_10),
        (Codec::H264, _, ChromaFormat::Yuv444) | (Codec::Av1 | Codec::PyroWave, _, _) => {
            bail!("VideoToolbox encodes H.264 4:2:0 and HEVC only, not {codec:?} {chroma:?}")
        }
    })
}

fn codec_type(codec: Codec) -> Result<u32> {
    match codec {
        Codec::H264 => Ok(kCMVideoCodecType_H264),
        Codec::H265 => Ok(kCMVideoCodecType_HEVC),
        Codec::Av1 | Codec::PyroWave => {
            bail!("VideoToolbox encodes H.264 and HEVC only, not {codec:?}")
        }
    }
}

/// What a session is opened for. A reset reopens from it.
#[derive(Clone, Copy, Debug)]
struct Config {
    codec: Codec,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u64,
    ten_bit: bool,
    hdr: bool,
    chroma: ChromaFormat,
    /// The range a CPU NV12 frame is copied at; a pixel buffer carries its own.
    full_range: bool,
    /// Low-latency rate control, until the session has to leave it.
    low_latency: bool,
    /// The minimum QP asked for, 0 for none ([`Session::min_qp`]).
    min_qp: u8,
}

/// Whether a session opens under low-latency rate control.
fn low_latency(codec: Codec, width: u32, height: u32, fps: u32) -> bool {
    let pixels = u64::from(width) * u64::from(height) * u64::from(fps);
    codec == Codec::H265 && pixels <= LOW_LATENCY_PIXELS
}

impl Config {
    fn from_params(p: &OpenParams) -> Config {
        let ten_bit = p.bit_depth >= 10 && p.codec == Codec::H265;
        let depth = if ten_bit { 10 } else { 8 };
        Config {
            codec: p.codec,
            width: p.width,
            height: p.height,
            fps: p.fps,
            bitrate_bps: p.bitrate_bps,
            ten_bit,
            hdr: p.hdr,
            chroma: p.chroma,
            full_range: p.full_range,
            low_latency: low_latency(p.codec, p.width, p.height, p.fps),
            min_qp: (p.min_qp).limit(
                EncoderApi::VideoToolbox,
                pf_gpu::VENDOR_APPLE,
                p.codec,
                depth,
                p.hdr,
            ),
        }
    }
}

/// One encoded frame, or its failure, as the output callback queued it.
struct Output {
    seq: u64,
    status: i32,
    dropped: bool,
    sample: Option<Sample>,
}

/// A retained `CMSampleBuffer` crossing from VideoToolbox's thread to the encode thread.
struct Sample(CFRetained<CMSampleBuffer>);

// SAFETY: a `CMSampleBuffer` retains and releases atomically, and the encode thread reads it only
// after VideoToolbox has handed it over complete; nothing writes it after the callback.
unsafe impl Send for Sample {}

/// The outputs `poll` has not taken yet, and how many the session has returned in all.
#[derive(Default)]
struct Outputs {
    waiting: VecDeque<Output>,
    returned: u64,
}

/// The queue the output callback fills and `poll` drains, and the wake it rings.
#[derive(Default)]
struct Shared {
    q: Mutex<Outputs>,
    ready: Condvar,
    wake: AuWake,
}

impl Shared {
    fn push(&self, out: Output) {
        let mut q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        q.waiting.push_back(out);
        q.returned += 1;
        drop(q);
        self.ready.notify_one();
        self.wake.ring();
    }

    /// The oldest output, waiting up to `budget` for one.
    fn take(&self, budget: Duration) -> Option<Output> {
        let q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        let (mut q, _) = self
            .ready
            .wait_timeout_while(q, budget, |q| q.waiting.is_empty())
            .unwrap_or_else(|e| e.into_inner());
        q.waiting.pop_front()
    }

    /// Whether all `sent` frames have come back, waiting up to `budget` for them.
    fn settled(&self, sent: u64, budget: Duration) -> bool {
        let q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        let (q, _) = self
            .ready
            .wait_timeout_while(q, budget, |q| q.returned < sent)
            .unwrap_or_else(|e| e.into_inner());
        q.returned >= sent
    }
}

/// The compression callback. `refcon` is the session's [`Shared`]; `frame` is the sequence
/// number `submit` passed. Never panics: it runs on VideoToolbox's thread inside C.
unsafe extern "C-unwind" fn on_output(
    refcon: *mut c_void,
    frame: *mut c_void,
    status: i32,
    flags: VTEncodeInfoFlags,
    sample: *mut CMSampleBuffer,
) {
    // SAFETY: `refcon` is the `Arc<Shared>` pointer `Session::open` leaked. `Session::drop`
    // reclaims it only after every frame has come back and `invalidate` has returned.
    let shared = unsafe { &*(refcon as *const Shared) };
    // SAFETY: a non-null `sample` is a live sample buffer for the duration of the callback; the
    // retain keeps it past it.
    let sample = NonNull::new(sample).map(|s| Sample(unsafe { CFRetained::retain(s) }));
    shared.push(Output {
        seq: frame as usize as u64,
        status,
        dropped: flags.contains(VTEncodeInfoFlags::FrameDropped),
        sample,
    });
}

/// The encoder service is busy or restarting, so a refused session says nothing about what the
/// media engine can do. Rides on the error as its context.
#[derive(Debug)]
struct Unavailable;

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the encoder service is busy or restarting")
    }
}

/// `what` ended with `status`, marked [`Unavailable`] when the status says so.
fn os_error(what: impl std::fmt::Display, status: i32) -> anyhow::Error {
    const BUSY: [i32; 4] = [
        kVTVideoEncoderNotAvailableNowErr,
        kVTVideoEncoderMalfunctionErr,
        kVTSessionMalfunctionErr,
        kVTInvalidSessionErr,
    ];
    let e = anyhow!("{what}: OSStatus {status}");
    if BUSY.contains(&status) {
        e.context(Unavailable)
    } else {
        e
    }
}

fn set(session: &VTCompressionSession, key: &CFString, value: &CFType) -> i32 {
    // SAFETY: a live session, a property key VideoToolbox exports and a CF value of the type that
    // key documents.
    unsafe { VTSessionSetProperty(session, key, Some(value)) }
}

fn number(v: i64) -> CFRetained<CFNumber> {
    CFNumber::new_i64(v)
}

/// How long a session may take to return the frames it owes before it counts as hung. Two 8K
/// keyframes take 0.2 s on an M4.
const SETTLE: Duration = Duration::from_millis(500);

/// A live compression session and the queue its callback fills.
struct Session {
    vt: CFRetained<VTCompressionSession>,
    shared: Arc<Shared>,
    /// Frames VideoToolbox accepted. Each comes back once, encoded, dropped or failed.
    sent: u64,
    /// It runs under low-latency rate control with long-term references.
    low_latency: bool,
    /// Its hard rate limit may span [`LIMIT_WINDOW_S`]: HEVC, or H.264 that took [`H264_MIN_QP`].
    wide_limit: bool,
    /// The minimum QP it took, 0 for none.
    min_qp: u8,
    /// The `Arc<Shared>` the callback holds as its refcon, reclaimed on drop.
    refcon: *const Shared,
}

impl Session {
    /// A session for `cfg` whose outputs ring `wake`. Where the Mac refuses the low-latency one
    /// `cfg` asks for, it is an ordinary one.
    fn open(cfg: &Config, wake: &AuWake) -> Result<Session> {
        if cfg.low_latency {
            match Session::open_as(cfg, wake, true) {
                Err(e) if !e.is::<Unavailable>() => {
                    tracing::info!(error = %format!("{e:#}"), "no low-latency HEVC session, a loss is a keyframe");
                }
                opened => return opened,
            }
        }
        Session::open_as(cfg, wake, false)
    }

    /// Create a hardware session and configure it; the profile, colour, mode and rate must all
    /// take, or the open fails. A refused minimum QP leaves the session without one.
    fn open_as(cfg: &Config, wake: &AuWake, low_latency: bool) -> Result<Session> {
        let codec = codec_type(cfg.codec)?;
        let profile = profile(cfg.codec, cfg.ten_bit, cfg.chroma)?;
        // SAFETY: immutable keys VideoToolbox exports.
        let asked = unsafe {
            [
                kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
                kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
            ]
        };
        let asked = &asked[..1 + usize::from(low_latency)];
        let spec = CFDictionary::<CFString, CFBoolean>::from_slices(
            asked,
            &vec![CFBoolean::new(true); asked.len()],
        );
        // Capture hands 8-bit 4:4:4 over as BGRA. A low-latency session takes its chroma from the
        // layout its source names, and encodes BGRA as 4:2:0 under a 4:4:4 profile.
        let source = (low_latency && cfg.chroma.is_444() && !cfg.ten_bit).then(|| {
            CFDictionary::<CFString, CFNumber>::from_slices(
                // SAFETY: an immutable key CoreVideo exports.
                &[unsafe { kCVPixelBufferPixelFormatTypeKey }],
                &[&number(i64::from(
                    kCVPixelFormatType_444YpCbCr8BiPlanarVideoRange,
                ))],
            )
        });
        let shared = Arc::new(Shared {
            wake: wake.clone(),
            ..Shared::default()
        });
        let refcon = Arc::into_raw(shared.clone());
        let mut out: *mut VTCompressionSession = ptr::null_mut();
        // SAFETY: plain create with a specification dictionary of CFBoolean values, source
        // attributes of the documented type or none, and a callback whose refcon outlives the session (reclaimed in `Drop`, or
        // below when the create fails and no callback can come).
        let status = unsafe {
            VTCompressionSession::create(
                None,
                cfg.width as i32,
                cfg.height as i32,
                codec,
                Some(spec.as_opaque()),
                source.as_deref().map(|d| d.as_opaque()),
                None,
                Some(on_output),
                refcon as *mut c_void,
                NonNull::from(&mut out),
            )
        };
        let Some(vt) = NonNull::new(out).filter(|_| status == 0) else {
            // SAFETY: the create failed, so VideoToolbox holds no copy of the refcon.
            drop(unsafe { Arc::from_raw(refcon) });
            return Err(os_error("VTCompressionSessionCreate", status));
        };
        let mut session = Session {
            // SAFETY: a successful create hands over one retain.
            vt: unsafe { CFRetained::from_raw(vt) },
            shared,
            sent: 0,
            low_latency,
            wide_limit: cfg.codec == Codec::H265,
            min_qp: 0,
            refcon,
        };
        session.configure(cfg, &profile)?;
        Ok(session)
    }

    fn configure(&mut self, cfg: &Config, profile: &CFString) -> Result<()> {
        let turbo = CFString::from_static_str(THROUGHPUT_MODE);
        // SAFETY: immutable CFString constants VideoToolbox and CoreVideo export.
        let mut props: Vec<(&CFString, CFRetained<CFType>)> = unsafe {
            let colour = if cfg.hdr {
                [
                    kCVImageBufferColorPrimaries_ITU_R_2020,
                    kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ,
                    kCVImageBufferYCbCrMatrix_ITU_R_2020,
                ]
            } else {
                [
                    kCVImageBufferColorPrimaries_ITU_R_709_2,
                    kCVImageBufferTransferFunction_ITU_R_709_2,
                    kCVImageBufferYCbCrMatrix_ITU_R_709_2,
                ]
            };
            let no: CFRetained<CFType> = CFBoolean::new(false).into();
            let reorder: CFRetained<CFType> = CFBoolean::new(ALLOW_FRAME_REORDERING).into();
            vec![
                (
                    kVTCompressionPropertyKey_ProfileLevel,
                    profile.retain().into(),
                ),
                (kVTCompressionPropertyKey_RealTime, no),
                (kVTCompressionPropertyKey_AllowFrameReordering, reorder),
                // The longest interval VideoToolbox takes: zero would let it pick its own.
                (
                    kVTCompressionPropertyKey_MaxKeyFrameInterval,
                    number(i64::from(i32::MAX)).into(),
                ),
                (
                    kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
                    number(0).into(),
                ),
                (
                    kVTCompressionPropertyKey_ExpectedFrameRate,
                    number(i64::from(cfg.fps)).into(),
                ),
                (
                    kVTCompressionPropertyKey_ColorPrimaries,
                    colour[0].retain().into(),
                ),
                (
                    kVTCompressionPropertyKey_TransferFunction,
                    colour[1].retain().into(),
                ),
                (
                    kVTCompressionPropertyKey_YCbCrMatrix,
                    colour[2].retain().into(),
                ),
            ]
        };
        let yes: CFRetained<CFType> = CFBoolean::new(true).into();
        // SAFETY: as above.
        let (speed, ltr) = unsafe {
            (
                kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,
                kVTCompressionPropertyKey_EnableLTR,
            )
        };
        if self.low_latency {
            props.extend([(&*turbo, number(TURBO).into()), (ltr, yes)]);
        } else {
            props.push((speed, yes));
        }
        for (key, value) in &props {
            let status = set(&self.vt, key, value);
            if status != 0 {
                return Err(os_error(format_args!("set {key}"), status));
            }
        }
        // Low-latency rate control answers a minimum with frames twice as large, so it gets none.
        let floor = match cfg.codec {
            Codec::H264 => cfg.min_qp.max(H264_MIN_QP),
            Codec::H265 if self.low_latency => 0,
            Codec::H265 | Codec::Av1 | Codec::PyroWave => cfg.min_qp,
        };
        if floor > 0 {
            // SAFETY: an immutable key VideoToolbox exports.
            let key = unsafe { kVTCompressionPropertyKey_MinAllowedFrameQP };
            let status = set(&self.vt, key, &number(floor.into()));
            if status == 0 {
                (self.min_qp, self.wide_limit) = (floor, true);
            } else {
                tracing::warn!(status, "session takes no minimum QP");
            }
        }
        ensure!(self.set_bitrate(cfg, cfg.bitrate_bps), "set the bitrate");
        // SAFETY: a configured live session.
        let status = unsafe { self.vt.prepare_to_encode_frames() };
        if status != 0 {
            return Err(os_error(
                "VTCompressionSessionPrepareToEncodeFrames",
                status,
            ));
        }
        Ok(())
    }

    /// The average at `bps`, and a hard limit of the same rate over a window: the VBV window
    /// ([`crate::vbv_frames_env`] frame intervals), or [`LIMIT_WINDOW_S`] where that is longer and
    /// the session is a `wide_limit` one.
    /// Low-latency rate control takes the limit and ignores it: it drops a frame instead.
    fn set_bitrate(&self, cfg: &Config, bps: u64) -> bool {
        let vbv = crate::vbv_frames_env() / f64::from(cfg.fps.max(1));
        let window = if self.wide_limit {
            vbv.max(LIMIT_WINDOW_S)
        } else {
            vbv
        };
        let bytes = (bps as f64 / 8.0 * window).round().max(1.0) as i64;
        let limits = CFArray::<CFType>::from_retained_objects(&[
            number(bytes).into(),
            CFNumber::new_f64(window).into(),
        ]);
        // SAFETY: immutable property keys VideoToolbox exports.
        let (avg, limit) = unsafe {
            (
                kVTCompressionPropertyKey_AverageBitRate,
                kVTCompressionPropertyKey_DataRateLimits,
            )
        };
        let a = set(&self.vt, avg, &number(bps.min(i64::MAX as u64) as i64));
        let l = set(&self.vt, limit, &limits);
        if a != 0 || l != 0 {
            tracing::warn!(avg = a, limits = l, bps, "VideoToolbox refused the bitrate");
        }
        a == 0 && l == 0
    }
}

impl Drop for Session {
    /// Close the session once every frame is back. A hung one stays open for the life of the
    /// process: completing it waits for the frame that never comes, and macOS panicked seconds
    /// after a hung session was freed.
    fn drop(&mut self) {
        if !self.shared.settled(self.sent, SETTLE) {
            tracing::error!("VideoToolbox session hung with a frame inside, left open");
            std::mem::forget(self.vt.clone());
            return;
        }
        // SAFETY: a live session that owes nothing. The refcon is reclaimed only when completing
        // succeeded: the callback has then run its last. Otherwise it leaks.
        unsafe {
            let status = self.vt.complete_frames(kCMTimeInvalid);
            self.vt.invalidate();
            if status == 0 {
                drop(Arc::from_raw(self.refcon));
            }
        }
    }
}

/// The time VideoToolbox gets for a frame stamped `pts_ns`; `last` is the time the previous
/// frame got and how long ago. The rate control reads it as its clock. A repeat carries its
/// source's stamp again, and the wall clock behind the stamps can step back: both get the time
/// that has really passed.
fn encode_time(pts_ns: u64, last: Option<(i64, Duration)>) -> i64 {
    let pts = pts_ns.min(i64::MAX as u64) as i64;
    match last {
        Some((last, ago)) if pts <= last => {
            last.saturating_add(i64::try_from(ago.as_nanos()).unwrap_or(i64::MAX).max(1))
        }
        _ => pts,
    }
}

/// A submitted frame, oldest first, until its output is polled.
#[derive(Clone, Copy, Debug)]
struct Pending {
    seq: u64,
    pts_ns: u64,
    /// The index its access unit carries on the wire.
    wire: i64,
    /// It was submitted as a keyframe.
    forced: bool,
    /// It was asked to refer to a confirmed picture only.
    refresh: bool,
}

pub(crate) struct VtEncoder {
    cfg: Config,
    session: Session,
    pending: VecDeque<Pending>,
    seq: u64,
    /// The last [`encode_time`], and when it was handed over.
    last_time: Option<(i64, Instant)>,
    force_kf: bool,
    /// The last frame this session dropped.
    dropped: Option<u64>,
    hdr_meta: Option<HdrMeta>,
    /// Leaves out each HEVC reference the decoder no longer holds. A keyframe starts a new
    /// one; `None` before the first keyframe and after a unit it could not parse.
    hevc_refs: Option<PocWidener>,
    /// What the client confirmed last ([`Encoder::note_confirmed`]).
    acked: Option<Acked>,
    /// Stays empty in the ordinary mode, whose pictures carry no token.
    confirmed: Confirmations,
    /// How many frames back the encoder still holds a picture, from the last keyframe's SPS.
    reach: i64,
    cpu: CpuIngest,
    /// A fragmented sample's bytes, gathered for the AU being assembled; kept across frames.
    scratch: Vec<u8>,
    /// The loop's AU wake ([`Encoder::set_au_wake`]), handed to every session a reset opens.
    au_wake: AuWake,
    wake_set: bool,
    /// `poll` does not wait for a lone frame in flight: the wake brings the loop back for it.
    pipelined: bool,
    /// [`Encoder::hold_to_one`]: one frame in flight while `pipelined` stays on.
    held_to_one: bool,
}

/// The frames that may be in flight, and how long `poll` waits for the oldest of `pending`.
/// Pipelined and not held to one frame, two may be in flight, and a lone one is not waited
/// for: the wake brings the loop back for it. Otherwise one, waited for up to
/// [`poll_budget_ms`].
fn retrieve_bounds(
    pipelined: bool,
    held_to_one: bool,
    pending: usize,
    fps: u32,
) -> (usize, Duration) {
    let queues = pipelined && !held_to_one;
    let budget = if queues && pending == 1 {
        Duration::ZERO
    } else {
        Duration::from_millis(u64::from(poll_budget_ms(fps)))
    };
    (if queues { 2 } else { 1 }, budget)
}

// SAFETY: the encoder is driven from one thread at a time. The session's callback reaches only
// `Shared`, which is behind its own lock. The retained CF objects and the HEVC parser belong
// to the encoder alone; no parameter-set `Rc` clone escapes.
unsafe impl Send for VtEncoder {}

impl VtEncoder {
    pub(crate) fn open(p: &OpenParams) -> Result<VtEncoder> {
        let cfg = Config::from_params(p);
        let au_wake = AuWake::default();
        let session = Session::open(&cfg, &au_wake).context("open a VideoToolbox session")?;
        tracing::info!(
            codec = ?cfg.codec,
            width = cfg.width,
            height = cfg.height,
            fps = cfg.fps,
            ten_bit = cfg.ten_bit,
            chroma_444 = cfg.chroma.is_444(),
            low_latency = session.low_latency,
            min_qp = session.min_qp,
            "VideoToolbox encoder open"
        );
        Ok(VtEncoder {
            cfg,
            session,
            pending: VecDeque::new(),
            seq: 0,
            last_time: None,
            force_kf: true,
            dropped: None,
            hdr_meta: None,
            hevc_refs: None,
            acked: None,
            confirmed: Confirmations::default(),
            reach: 0,
            cpu: CpuIngest::default(),
            scratch: Vec::new(),
            au_wake,
            wake_set: false,
            pipelined: false,
            held_to_one: false,
        })
    }

    /// `frame`'s CPU pixels in a new pixel buffer VideoToolbox takes: packed RGB as BGRA, NV12 at
    /// the session's range. The encoder may still read the last frame's buffer.
    fn stage_cpu(&mut self, frame: &CapturedFrame) -> Result<CFRetained<CVPixelBuffer>> {
        let (w, h) = (frame.width as usize, frame.height as usize);
        let nv12 = frame.format == PixelFormat::Nv12;
        let format = match (nv12, self.cfg.full_range) {
            (true, true) => kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            (true, false) => kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            (false, _) => kCVPixelFormatType_32BGRA,
        };
        let buffer = new_pixel_buffer(w, h, format)?;
        if nv12 {
            let FramePayload::Cpu(bytes) = &frame.payload else {
                bail!("stage a CPU frame: the payload holds no CPU pixels");
            };
            let need = w * h * 3 / 2;
            ensure!(
                bytes.len() >= need,
                "CPU NV12 {w}x{h} needs {need} bytes, got {}",
                bytes.len()
            );
            copy_into(
                &buffer,
                &[(&bytes[..w * h], w, h), (&bytes[w * h..need], w, h / 2)],
            )?;
        } else {
            let s = self.cpu.stage(frame, Target::BFirst)?;
            ensure!(
                matches!(s.fmt, PixelFormat::Bgra | PixelFormat::Bgrx),
                "VideoToolbox takes packed 8-bit RGB or NV12 CPU frames, not {:?}",
                frame.format
            );
            copy_into(&buffer, &[(s.bytes, s.row, h)])?;
        }
        Ok(buffer)
    }

    /// Assemble the wire AU. H.264 states a zero reorder bound. HEVC leaves out each
    /// reference the decoder no longer holds ([`PocWidener::repairing_missing`]). A frame that
    /// refers to a confirmed picture only is a `recovery_anchor`; one that was asked to and does
    /// not is followed by a keyframe. A dropped frame is [`FrameDropped`]. A second one
    /// within a second ends low latency; in the ordinary mode it is a failure.
    fn assemble(&mut self, meta: Pending, out: Output) -> Result<EncodedFrame> {
        ensure!(
            out.seq == meta.seq,
            "VideoToolbox returned frame {} where {} was owed",
            out.seq,
            meta.seq
        );
        ensure!(
            out.status == 0,
            "VideoToolbox encode: OSStatus {}",
            out.status
        );
        let Some(Sample(sample)) = out.sample.filter(|_| !out.dropped) else {
            let what = format!("VideoToolbox dropped frame {}", meta.seq);
            // The frames behind it go out one index lower.
            self.pending.iter_mut().for_each(|p| p.wire -= 1);
            let last = self.dropped.replace(meta.seq);
            if last.is_some_and(|last| meta.seq - last <= u64::from(self.cfg.fps)) {
                ensure!(
                    self.session.low_latency,
                    "{what}, the second within a second"
                );
                self.cfg.low_latency = false;
            }
            return Err(anyhow::Error::new(FrameDropped).context(what));
        };
        // SAFETY: a complete sample buffer VideoToolbox handed over; each getter returns a
        // retained object or `None`.
        let (data, attached, format) = unsafe {
            let data = sample
                .data_buffer()
                .ok_or_else(|| anyhow!("sample has no data"))?;
            let format = sample
                .format_description()
                .ok_or_else(|| anyhow!("sample has no format description"))?;
            (data, attachments(&sample), format)
        };
        // SAFETY: immutable keys CoreMedia and VideoToolbox export.
        let (not_sync, token_key) = unsafe {
            (
                kCMSampleAttachmentKey_NotSync,
                kVTSampleAttachmentKey_RequireLTRAcknowledgementToken,
            )
        };
        let keyframe = !flag(attached.as_deref(), not_sync);
        let token = attached
            .as_ref()
            .and_then(|a| a.get(token_key))
            .and_then(|v| v.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64));
        self.confirmed.encoded(meta.wire, token, keyframe);
        let refreshed = CFString::from_static_str(REFERENCE_WAS_REFRESHED);
        let recovery_anchor = meta.refresh && !keyframe && flag(attached.as_deref(), &refreshed);
        self.force_kf |= meta.refresh && !keyframe && !recovery_anchor;
        // A contiguous block buffer is read in place. A fragmented one is gathered into
        // `scratch` first.
        let (mut at, mut base) = (0usize, ptr::null_mut::<c_char>());
        // SAFETY: `data` is retained; both out-pointers are live locals.
        let (len, status) = unsafe {
            let len = data.data_length();
            let status = data.data_pointer(0, &mut at, ptr::null_mut(), &mut base);
            (len, status)
        };
        let sample_bytes: &[u8] = if status == 0 && at == len && !base.is_null() {
            // SAFETY: `base` addresses `len` contiguous bytes owned by `data`, which
            // outlives this borrow.
            unsafe { std::slice::from_raw_parts(base.cast::<u8>(), len) }
        } else {
            self.scratch.resize(len, 0);
            let dst = NonNull::new(self.scratch.as_mut_ptr().cast()).expect("vec pointer");
            // SAFETY: `dst` holds `len` writable bytes, the length the buffer reports.
            let status = unsafe { data.copy_data_bytes(0, len, dst) };
            ensure!(status == 0, "CMBlockBufferCopyDataBytes: OSStatus {status}");
            &self.scratch
        };
        let mut head: Vec<Vec<u8>> = Vec::new();
        let restate = self.cfg.codec == Codec::H264 && !ALLOW_FRAME_REORDERING;
        // SAFETY: `format` stays retained while its units are copied out.
        let len_size = unsafe {
            parameter_sets(self.cfg.codec, &format, &mut |nal| {
                if keyframe {
                    head.push(if restate {
                        no_reorder_unit(nal)
                    } else {
                        nal.to_vec()
                    });
                }
            })?
        };
        if let (true, Codec::H265, true, Some(meta)) =
            (keyframe, self.cfg.codec, self.cfg.hdr, self.hdr_meta)
        {
            // The helper writes an Annex-B unit; `annex_b` adds the start code itself.
            head.push(pf_frame::hdr::hevc_hdr_sei_nal(&meta)[4..].to_vec());
        }
        if let Some(reach) = head.iter().find_map(|nal| hevc_reach(nal)) {
            self.reach = reach;
        }
        let head: Vec<&[u8]> = head.iter().map(Vec::as_slice).collect();
        let mut data = annex_b(&head, sample_bytes, len_size)?;
        if self.cfg.codec == Codec::H265 {
            repair_hevc_refs(&mut self.hevc_refs, &mut data, keyframe);
        }
        Ok(EncodedFrame {
            data,
            pts_ns: meta.pts_ns,
            keyframe,
            recovery_anchor,
            recovery_point: false,
            recovery_close: false,
            chunk_aligned: false,
        })
    }
}

/// Leave out of `au` each HEVC reference the decoder no longer holds. A keyframe starts a new
/// repair. A unit the repair cannot parse goes out as it came, and the repair stays off until
/// the next keyframe. Forcing one would turn a failure on every P picture into a keyframe on
/// every other picture.
fn repair_hevc_refs(refs: &mut Option<PocWidener>, au: &mut Vec<u8>, keyframe: bool) {
    if keyframe {
        *refs = Some(PocWidener::repairing_missing());
    }
    let Some(repair) = refs else {
        return;
    };
    match repair.recode(au) {
        Some(Cow::Owned(repaired)) => *au = repaired,
        Some(Cow::Borrowed(_)) => {}
        None => {
            tracing::warn!("VideoToolbox HEVC reference repair lost sync");
            *refs = None;
        }
    }
}

/// The pictures an HEVC SPS lets the encoder hold besides the current one: how many frames back
/// it can still refer. `None` for any other unit.
fn hevc_reach(nal: &[u8]) -> Option<i64> {
    if nal.first().map(|h| h >> 1 & 0x3f) != Some(33) {
        return None;
    }
    let unit = [&[0, 0, 0, 1], nal].concat();
    let nalu = h265::Nalu::next(&mut std::io::Cursor::new(&unit[..])).ok()?;
    let mut parser = h265::Parser::default();
    let sps = parser.parse_sps(&nalu).ok()?;
    let top = usize::from(sps.max_sub_layers_minus1);
    Some(i64::from(*sps.max_dec_pic_buffering_minus1.get(top)?))
}

/// What VideoToolbox attached to the one frame `sample` holds.
///
/// # Safety
/// `sample` is a complete sample buffer.
unsafe fn attachments(
    sample: &CMSampleBuffer,
) -> Option<CFRetained<CFDictionary<CFString, CFType>>> {
    // SAFETY: the caller's sample; the array holds one dictionary per frame.
    let all = unsafe { sample.sample_attachments_array(false) }?;
    // SAFETY: CMSampleBuffer documents each element as a CFDictionary of CFString keys.
    let all: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(all) };
    all.get(0)
}

/// Whether `key` is attached and true, as a boolean or as a number.
fn flag(attached: Option<&CFDictionary<CFString, CFType>>, key: &CFString) -> bool {
    let Some(value) = attached.and_then(|a| a.get(key)) else {
        return false;
    };
    let number = || value.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64);
    value
        .downcast_ref::<CFBoolean>()
        .map_or_else(|| number().is_some_and(|n| n != 0), CFBoolean::as_bool)
}

/// Hand each parameter set of `format` to `each`, and return the NAL length field size. Only
/// H.264 and HEVC have a getter; any other codec is refused.
///
/// # Safety
/// `format` is a live H.264 or HEVC video format description; `each` must not keep the slice.
unsafe fn parameter_sets(
    codec: Codec,
    format: &CMFormatDescription,
    each: &mut dyn FnMut(&[u8]),
) -> Result<usize> {
    let get = match codec {
        Codec::H264 => CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
        Codec::H265 => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
        Codec::Av1 | Codec::PyroWave => {
            bail!("VideoToolbox encodes H.264 and HEVC only, not {codec:?}")
        }
    };
    let (mut count, mut len_size) = (0usize, 0i32);
    // SAFETY: null outputs are allowed; the count and length size are written.
    let status = unsafe {
        get(
            format,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut count,
            &mut len_size,
        )
    };
    ensure!(
        status == 0,
        "read the parameter set count: OSStatus {status}"
    );
    for i in 0..count {
        let (mut p, mut len) = (ptr::null::<u8>(), 0usize);
        // SAFETY: `i < count`; the unit points into `format`, which the caller keeps alive.
        let status = unsafe {
            get(
                format,
                i,
                &mut p,
                &mut len,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        ensure!(
            status == 0 && !p.is_null(),
            "read parameter set {i}: OSStatus {status}"
        );
        // SAFETY: VideoToolbox reported `len` bytes at `p`, valid while `format` lives.
        each(unsafe { std::slice::from_raw_parts(p, len) });
    }
    Ok(len_size as usize)
}

/// Tag an RGB buffer with the curve an SDR session signals. VideoToolbox converts between the
/// two when they differ: an sRGB tag darkens mid grey by 10 codes. Every host sends the desktop's
/// own codes.
fn tag_bt709_curve(buffer: &CVPixelBuffer) {
    // SAFETY: a live buffer the encoder has not been given yet; static keys and values.
    unsafe {
        buffer.remove_attachment(kCVImageBufferCGColorSpaceKey);
        buffer.set_attachment(
            kCVImageBufferTransferFunctionKey,
            kCVImageBufferTransferFunction_ITU_R_709_2,
            CVAttachmentMode::ShouldPropagate,
        );
    }
}

/// An IOSurface-backed pixel buffer with rows up to the next whole macroblock, so VideoToolbox
/// reads it without a copy of its own.
fn new_pixel_buffer(w: usize, h: usize, format: u32) -> Result<CFRetained<CVPixelBuffer>> {
    // An empty dictionary asks for default IOSurface properties.
    let surface = CFDictionary::<CFString, CFType>::empty();
    let spare_rows = number((h.next_multiple_of(16) - h) as i64);
    let attrs = CFDictionary::<CFString, CFType>::from_slices(
        // SAFETY: immutable keys CoreVideo exports.
        &unsafe {
            [
                kCVPixelBufferIOSurfacePropertiesKey,
                kCVPixelBufferExtendedPixelsBottomKey,
            ]
        },
        &[surface.as_opaque(), &spare_rows],
    );
    let mut out: *mut CVPixelBuffer = ptr::null_mut();
    // SAFETY: plain create with an attributes dictionary of the documented types.
    let status = unsafe {
        CVPixelBufferCreate(
            None,
            w,
            h,
            format,
            Some(attrs.as_opaque()),
            NonNull::from(&mut out),
        )
    };
    let buffer = NonNull::new(out).filter(|_| status == 0);
    // SAFETY: a successful create hands over one retain.
    buffer
        .map(|b| unsafe { CFRetained::from_raw(b) })
        .ok_or_else(|| anyhow!("CVPixelBufferCreate {w}x{h}: CVReturn {status}"))
}

/// Copy each `(bytes, row pitch, rows)` plane into the buffer's plane of the same index.
fn copy_into(buffer: &CVPixelBuffer, planes: &[(&[u8], usize, usize)]) -> Result<()> {
    // SAFETY: the buffer is locked across the copies, and each row write stays within both the
    // source plane and the destination's bytes-per-row times its height.
    unsafe {
        let status = CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags(0));
        ensure!(
            status == 0,
            "CVPixelBufferLockBaseAddress: CVReturn {status}"
        );
        let mut result = Ok(());
        let (bw, bh) = (
            CVPixelBufferGetWidth(buffer),
            CVPixelBufferGetHeight(buffer),
        );
        for (i, &(src, pitch, rows)) in planes.iter().enumerate() {
            let dst = CVPixelBufferGetBaseAddressOfPlane(buffer, i).cast::<u8>();
            let dst_pitch = CVPixelBufferGetBytesPerRowOfPlane(buffer, i);
            if dst.is_null() || src.len() < pitch * rows || rows > bh {
                result = Err(anyhow!("plane {i} does not fit the {bw}x{bh} pixel buffer"));
                break;
            }
            for y in 0..rows {
                ptr::copy_nonoverlapping(
                    src.as_ptr().add(y * pitch),
                    dst.add(y * dst_pitch),
                    pitch.min(dst_pitch),
                );
            }
        }
        CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags(0));
        result
    }
}

impl VtEncoder {
    /// The session is still a low-latency one and has to become an ordinary one.
    fn leaves_low_latency(&self) -> bool {
        self.session.low_latency && !self.cfg.low_latency
    }

    /// What the next frame is asked, `None` when nothing: to be a keyframe, or else to take the
    /// pictures the client confirmed, and to refer to one of those only after a loss.
    fn frame_options(
        &mut self,
        wire: i64,
    ) -> (Option<CFRetained<CFDictionary<CFString, CFType>>>, bool) {
        let yes = || CFBoolean::new(true).into();
        let (mut keys, mut values) = (Vec::<&CFString>::new(), Vec::<CFRetained<CFType>>::new());
        // SAFETY: immutable keys VideoToolbox exports.
        let (keyframe, acknowledged, refer) = unsafe {
            (
                kVTEncodeFrameOptionKey_ForceKeyFrame,
                kVTEncodeFrameOptionKey_AcknowledgedLTRTokens,
                kVTEncodeFrameOptionKey_ForceLTRRefresh,
            )
        };
        if self.force_kf {
            // No picture before a keyframe is referred to after it.
            self.confirmed.restart();
            keys.push(keyframe);
            values.push(yes());
        } else if let Some(acked) = self.acked {
            let tokens = self.confirmed.hand_back(acked, wire, self.reach);
            if !tokens.is_empty() {
                let tokens: Vec<_> = tokens.into_iter().map(|t| number(t).into()).collect();
                let tokens: &CFType = &CFArray::<CFType>::from_retained_objects(&tokens);
                keys.push(acknowledged);
                values.push(tokens.retain());
            }
        }
        let refresh = self.confirmed.take_refresh();
        if refresh {
            keys.push(refer);
            values.push(yes());
        }
        let values: Vec<&CFType> = values.iter().map(|v| &**v).collect();
        let options = (!keys.is_empty()).then(|| CFDictionary::from_slices(&keys, &values));
        (options, refresh)
    }
}

impl Encoder for VtEncoder {
    /// Numbers the frame on from the last one, for a caller that has no wire index.
    fn submit(&mut self, frame: &CapturedFrame) -> Result<()> {
        self.submit_indexed(frame, self.seq as u32)
    }

    fn submit_indexed(&mut self, frame: &CapturedFrame, wire_index: u32) -> Result<()> {
        ensure!(
            frame.width >= self.cfg.width && frame.height >= self.cfg.height,
            "captured frame {}x{} is smaller than the encoder's {}x{}",
            frame.width,
            frame.height,
            self.cfg.width,
            self.cfg.height
        );
        if self.leaves_low_latency() && self.pending.is_empty() {
            ensure!(self.reset(), "reopen the session in the ordinary mode");
            tracing::info!(
                min_qp = self.session.min_qp,
                "HEVC left low-latency rate control, a loss is a keyframe from here"
            );
        }
        let staged;
        let buffer: &CVPixelBuffer = match &frame.payload {
            FramePayload::PixelBuffer(b) => {
                if CVPixelBufferGetPixelFormatType(&b.0) == kCVPixelFormatType_32BGRA {
                    tag_bt709_curve(&b.0);
                }
                &b.0
            }
            FramePayload::Cpu(_) => {
                staged = self.stage_cpu(frame)?;
                &staged
            }
            FramePayload::Pixelless => bail!("VideoToolbox got a pixel-less frame"),
        };
        // The AU keeps the frame's own stamp; VideoToolbox refuses a time that does not grow.
        let now = Instant::now();
        let last = self.last_time.map(|(time, at)| (time, now - at));
        let time = encode_time(frame.pts_ns, last);
        self.last_time = Some((time, now));
        let wire = i64::from(wire_index);
        let (options, refresh) = self.frame_options(wire);
        let forced = std::mem::take(&mut self.force_kf);
        let seq = self.seq;
        // SAFETY: a live session and pixel buffer; VideoToolbox retains the buffer until it is
        // encoded. The refcon is a plain number, never dereferenced.
        let status = unsafe {
            self.session.vt.encode_frame(
                buffer,
                CMTime::new(time, 1_000_000_000),
                CMTime::new(1, self.cfg.fps as i32),
                options.as_deref().map(|d| d.as_opaque()),
                seq as usize as *mut c_void,
                ptr::null_mut(),
            )
        };
        if status != 0 {
            // What the frame was asked is lost with it; a keyframe makes up for any of it.
            self.force_kf |= options.is_some();
            bail!("VTCompressionSessionEncodeFrame: OSStatus {status}");
        }
        self.seq += 1;
        self.session.sent += 1;
        self.pending.push_back(Pending {
            seq,
            pts_ns: frame.pts_ns,
            wire,
            forced,
            refresh,
        });
        Ok(())
    }

    fn caps(&self) -> EncoderCaps {
        EncoderCaps {
            supports_rfi: self.session.low_latency,
            chroma_444: self.cfg.chroma.is_444(),
            // VideoToolbox scales a buffer larger than the session to the session's size.
            downscales_input: true,
            ..EncoderCaps::default()
        }
    }

    fn request_keyframe(&mut self) {
        self.force_kf = true;
    }

    fn note_confirmed(&mut self, acked: Option<Acked>) {
        self.acked = acked;
    }

    /// The next frame refers to the newest picture the client confirmed, and to no other. The
    /// client confirms only what it decoded clean, so that picture predates the loss.
    fn invalidate_ref_frames(&mut self, _first_frame: i64, _last_frame: i64) -> bool {
        self.confirmed.ask_refresh()
    }

    fn distrust_references(&mut self) {
        self.confirmed.distrust();
    }

    /// Written in-band ahead of each HEVC keyframe's slices while the session is HDR.
    fn set_hdr_meta(&mut self, meta: Option<HdrMeta>) {
        self.hdr_meta = meta;
    }

    /// The oldest frame's output, waited for as long as [`retrieve_bounds`] allows. Expiry
    /// is `Ok(None)`. A failure makes the next frame a keyframe; a drop does only when the
    /// dropped frame was to be one. The next frame repairs the loss a dropped one was to repair.
    fn poll(&mut self) -> Result<Option<EncodedFrame>> {
        let Some(&meta) = self.pending.front() else {
            return Ok(None);
        };
        let (_, budget) = retrieve_bounds(
            self.pipelined,
            self.held_to_one,
            self.pending.len(),
            self.cfg.fps,
        );
        let Some(out) = self.session.shared.take(budget) else {
            return Ok(None);
        };
        self.pending.pop_front();
        self.assemble(meta, out)
            .inspect_err(|e| {
                self.force_kf |= meta.forced || !e.is::<FrameDropped>();
                if meta.refresh {
                    self.confirmed.ask_refresh();
                }
            })
            .map(Some)
    }

    /// Reopen the session in place, ringing the same wake: in-flight frames are forfeit and the
    /// next one is a keyframe.
    fn reset(&mut self) -> bool {
        match Session::open(&self.cfg, &self.au_wake) {
            Ok(session) => {
                self.session = session;
                self.pending.clear();
                self.dropped = None;
                self.hevc_refs = None;
                self.confirmed.restart();
                self.force_kf = true;
                true
            }
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "VideoToolbox session did not reopen");
                false
            }
        }
    }

    /// Every output rings the wake. Only `set_pipelined` enables pipelined retrieve;
    /// clearing the wake returns to sync retrieve.
    fn set_au_wake(&mut self, wake: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.wake_set = wake.is_some();
        if !self.wake_set {
            self.pipelined = false;
            self.held_to_one = false;
        }
        self.au_wake.set(wake);
    }

    /// Takes effect at once, both ways; on only while a wake is set. Off also ends a hold to
    /// one frame. Low latency gains nothing from a queue, so on ends it for good: the next frame
    /// is a keyframe in the ordinary mode.
    fn set_pipelined(&mut self, on: bool) -> bool {
        self.pipelined = on && self.wake_set;
        if !self.pipelined {
            self.held_to_one = false;
        }
        self.cfg.low_latency &= !self.pipelined;
        self.pipelined
    }

    /// One frame in flight, each waited for as sync retrieve waits. Pipelined retrieve and
    /// the wake stay set.
    fn hold_to_one(&mut self, on: bool) {
        self.held_to_one = on;
    }

    /// Room for another frame by [`retrieve_bounds`]. None while a session that leaves low latency
    /// still owes one.
    fn can_submit(&self) -> bool {
        if self.leaves_low_latency() {
            return self.pending.is_empty();
        }
        let (limit, _) = retrieve_bounds(
            self.pipelined,
            self.held_to_one,
            self.pending.len(),
            self.cfg.fps,
        );
        self.pending.len() < limit
    }

    fn reconfigure_bitrate(&mut self, bps: u64) -> bool {
        if !self.session.set_bitrate(&self.cfg, bps) {
            self.session.set_bitrate(&self.cfg, self.cfg.bitrate_bps);
            return false;
        }
        self.cfg.bitrate_bps = bps;
        true
    }

    fn applied_bitrate_bps(&self) -> Option<u64> {
        Some(self.cfg.bitrate_bps)
    }

    fn flush(&mut self) -> Result<()> {
        let session = &self.session;
        ensure!(
            session.shared.settled(session.sent, SETTLE),
            "VideoToolbox did not return every frame within {SETTLE:?}"
        );
        // SAFETY: a live session that owes nothing, so completing it returns at once.
        let status = unsafe { self.session.vt.complete_frames(kCMTimeInvalid) };
        ensure!(
            status == 0,
            "VTCompressionSessionCompleteFrames: OSStatus {status}"
        );
        Ok(())
    }
}

/// The codecs VideoToolbox encodes in hardware on this Mac, from its encoder list. AV1 is not
/// wired: no Mac this was built on lists a hardware AV1 encoder.
pub(crate) fn hardware_codecs() -> CodecSupport {
    let mut found = CodecSupport {
        h264: false,
        h265: false,
        av1: false,
    };
    let mut list: *const CFArray = ptr::null();
    // SAFETY: plain FFI; a successful call hands over one retain of an array of dictionaries.
    let list = unsafe {
        let status = VTCopyVideoEncoderList(None, NonNull::from(&mut list));
        match NonNull::new(list as *mut CFArray<CFDictionary<CFString, CFType>>) {
            Some(l) if status == 0 => CFRetained::from_raw(l),
            _ => return found,
        }
    };
    // SAFETY: immutable keys VideoToolbox exports.
    let (codec_key, hw_key) = unsafe {
        (
            kVTVideoEncoderList_CodecType,
            kVTVideoEncoderList_IsHardwareAccelerated,
        )
    };
    for encoder in list.iter() {
        let hw = encoder
            .get(hw_key)
            .and_then(|v| v.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool))
            .unwrap_or(false);
        let codec = encoder
            .get(codec_key)
            .and_then(|v| v.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64));
        match codec {
            Some(c) if hw && c == i64::from(kCMVideoCodecType_H264) => found.h264 = true,
            Some(c) if hw && c == i64::from(kCMVideoCodecType_HEVC) => found.h265 = true,
            _ => {}
        }
    }
    found
}

/// Whether VideoToolbox opens a hardware `codec` session at this depth and chroma, as an open
/// would, at a small size. `None` when the encoder service could not answer.
pub(crate) fn opens(codec: Codec, ten_bit: bool, chroma: ChromaFormat) -> Option<bool> {
    let cfg = Config {
        codec,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_bps: 10_000_000,
        ten_bit,
        hdr: ten_bit,
        chroma,
        full_range: false,
        low_latency: codec == Codec::H265,
        min_qp: 0,
    };
    match Session::open(&cfg, &AuWake::default()) {
        Ok(_) => Some(true),
        Err(e) if e.is::<Unavailable>() => {
            tracing::warn!(?codec, ten_bit, ?chroma, error = %format!("{e:#}"), "VideoToolbox profile not probed");
            None
        }
        Err(e) => {
            tracing::debug!(?codec, ten_bit, ?chroma, error = %format!("{e:#}"), "VideoToolbox refused a profile");
            Some(false)
        }
    }
}

#[cfg(test)]
#[path = "videotoolbox_tests.rs"]
mod tests;
