//! Software H.264 encoder (openh264): the GPU-less path, Linux only. A `software` pin of
//! `PUNKTFUNK_ENCODER` or `open_software_h264` opens it; `auto` never does. Low-latency
//! config: single-reference, Baseline (no B-frames), bitrate RC, in-band SPS/PPS each IDR.
//! `submit` encodes immediately and stashes the AU for `poll`. The library's mode follows the
//! content ([`step`]).
//!
//! RGB→YUV is ours, BT.709 at the session's range (full, or studio where the
//! client asked). The crate `YUVBuffer` converter is BT.601; decoded-as-709 that
//! is a constant hue error, so it is not used. [`VuiConfig::bt709`] is written in
//! `open`: vendor TV decoders guess colorimetry from resolution when VUI is
//! unspecified (4K SDR as BT.2020).
//!
//! Pin the VUI bits with `sps_signals_bt709_at_the_session_range`. Conversion
//! anchors live in the tests below.

use super::{EncodedFrame, Encoder, OpenParams};
use crate::cpu_ingest::{chroma709, luma709};
use crate::env_knobs::Knobs;
use anyhow::{bail, ensure, Context, Result};
use openh264::encoder::{
    BitRate, Complexity, Encoder as Oh264, EncoderConfig, FrameRate, FrameType, IntraFramePeriod,
    Profile, QpRange, RateControlMode, SpsPpsStrategy, UsageType, VuiConfig,
};
use openh264::formats::YUVSlices;
use openh264::OpenH264API;
use pf_frame::{CapturedFrame, FramePayload, PixelFormat};
use std::collections::VecDeque;
use std::sync::LazyLock;

/// sRGB code → light in 0..=1.
static SRGB_LIGHT: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|code| {
        let e = code as f32 / 255.0;
        if e <= 0.04045 {
            e / 12.92
        } else {
            ((e + 0.055) / 1.055).powf(2.4)
        }
    })
});

/// Light × 65535 → sRGB code, unrounded. Rounding light to the index costs under 0.026 of a code.
static LIGHT_SRGB: LazyLock<Vec<f32>> = LazyLock::new(|| {
    (0..=u16::MAX)
        .map(|i| {
            let l = f32::from(i) / 65535.0;
            255.0
                * if l <= 0.003_130_8 {
                    l * 12.92
                } else {
                    1.055 * l.powf(1.0 / 2.4) - 0.055
                }
        })
        .collect()
});

pub struct OpenH264Encoder {
    enc: Oh264,
    mode: Mode,
    run: Run,
    /// The luma rows [`changed_percent`] compares the next picture with.
    seen: Vec<u8>,
    spec: Spec,
    width: u32,
    height: u32,
    src_format: PixelFormat,
    /// Reused I420 planes (BT.709 CSC; see the module doc).
    y_plane: Vec<u8>,
    u_plane: Vec<u8>,
    v_plane: Vec<u8>,
    force_kf: bool,
    /// FIFO of AUs for `poll`. A single-slot `Option` would overwrite when two
    /// submits precede a poll and skew pts pairing (opening IDR).
    pending: VecDeque<EncodedFrame>,
}

// SAFETY: `Oh264` holds a raw `ISVCEncoder` handle and is not auto-`Send`;
// the other fields (plane `Vec`s, scalars, `pending`) are owned. The session
// creates this value, calls `submit`/`poll`/`flush`, and drops it on one
// encode thread, never sharing it by reference, so the handle is only ever
// touched from that thread.
unsafe impl Send for OpenH264Encoder {}

/// How openh264 codes a stream. Both modes write the same SPS and PPS, so a decoder runs on
/// through a change of mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Finds scrolled and repeated blocks, so text stays sharp and small. A picture that changes
    /// in four fifths of its blocks is an IDR, and that can't be switched off: motion of the
    /// whole picture costs about four times the bitrate.
    Screen,
    /// Codes that motion as P frames at the bitrate, but blurs scrolled text and spends a
    /// keyframe's bits on every jump of a terminal.
    Camera,
}

/// What a library encoder of this session is opened with, in either mode.
#[derive(Clone, Copy)]
struct Spec {
    fps: u32,
    /// The session's bitrate after [`BITRATE_CEIL`], which [`library_bitrate`] scales.
    bitrate_bps: u64,
    /// Frames from one periodic IDR to the next, 0 for none.
    intra_period: u32,
    /// The range the planes are written at and the SPS signals; `false` is studio.
    full_range: bool,
}

/// An access unit as the library codes it.
struct Coded {
    data: Vec<u8>,
    idr: bool,
}

/// What the stream has done since its last change of mode, counted in frames.
#[derive(Clone, Copy, Debug, Default)]
struct Run {
    /// IDRs nobody asked for in a row, as [`cuts`] counts them.
    cuts: u32,
    /// Since the last IDR. `None` before the encoder's first.
    since_idr: Option<u32>,
    /// Since the picture last moved as a whole. Counted in camera mode only, as is `still`.
    unmoved: u32,
    /// Since more than a twentieth of the picture last changed.
    still: u32,
    /// Since the last change of mode, or the last [`Step::Try`] that kept the mode.
    settled: u32,
    /// Camera mode was left on a jump within half a second: it gains nothing on this content.
    futile: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Stay,
    /// Code this frame again as the other mode's opening IDR.
    Move,
    /// [`Step::Move`], unless that IDR is larger than the P frame it replaces.
    Try,
}

/// Unrequested IDRs that move the stream to camera mode. A flash is two, there and back.
const CUTS: u32 = 3;
/// How far apart they may be: 15 pictures a second in a 60 fps stream. An IDR is about four
/// frames' bits, so further apart they stay within the bitrate.
const CUT_GAP: u32 = 4;
/// A P frame of this many frames' bits has met a jump or a cut. Steady motion stays under 2.5.
const BIG_FRAMES: u64 = 3;

/// The IDRs in a row with one more nobody asked for, `gap` frames after the last. Once camera mode
/// was futile, only those at most two frames apart count. Unrelated pictures further apart cost as
/// much in camera mode, and would go there and back again.
fn cuts(run: Run, gap: u32) -> u32 {
    let near = if run.futile { CUT_GAP / 2 } else { CUT_GAP };
    if gap <= near {
        run.cuts + 1
    } else {
        1
    }
}

/// The mode for the frame just coded, `asked` when it answers a keyframe request and `big` when
/// it is over [`BIG_FRAMES`]. Motion of the whole picture belongs in camera mode, all else in
/// screen mode. Only the return after a `second` at rest costs a keyframe: every other move
/// takes the place of a frame that is one, or is as large.
fn step(mode: Mode, run: Run, asked: bool, big: bool, second: u32) -> Step {
    match mode {
        Mode::Screen if run.cuts >= CUTS => Step::Move,
        Mode::Camera if run.still >= second => Step::Move,
        Mode::Camera if asked && run.unmoved > CUT_GAP => Step::Move,
        Mode::Camera if big && run.settled >= second / 4 => Step::Try,
        _ => Step::Stay,
    }
}

/// How much of the picture changed since the last call, in percent of its runs of 16 pixels.
/// Every fourth row of `luma`, `w` wide, is compared with `seen` and kept there.
fn changed_percent(luma: &[u8], w: usize, seen: &mut [u8]) -> usize {
    let mut changed = 0;
    for (row, before) in luma.chunks(w).step_by(4).zip(seen.chunks_mut(w)) {
        let runs = row.chunks(16).zip(before.chunks(16));
        changed += runs.filter(|(now, before)| now != before).count();
        before.copy_from_slice(row);
    }
    changed * 100 / (seen.len() / w * w.div_ceil(16))
}

/// The most a session opens at: openh264 misconfigures its rate control at a hardware session's
/// bitrate.
pub(crate) const BITRATE_CEIL: u64 = 100_000_000;

/// openh264 level 5.2: long edge ≤ 3840, short edge ≤ 2160. Orientation-aware,
/// not `w <= 3840 && h <= 2160` — portrait 2160×3840 is legal.
const OPENH264_MAX_LONG_EDGE: u32 = 3840;
const OPENH264_MAX_SHORT_EDGE: u32 = 2160;

/// The rate openh264 clips a faster session to when it divides the bitrate among frames.
const OPENH264_MAX_FPS: u32 = 60;

/// The bitrate openh264 is given for a session at `bps`. Above [`OPENH264_MAX_FPS`] it is less,
/// so a frame gets `bps / fps` rather than a 60 fps frame's share.
fn library_bitrate(bps: u64, fps: u32) -> u32 {
    let scaled = bps.saturating_mul(OPENH264_MAX_FPS.into()) / u64::from(fps.max(OPENH264_MAX_FPS));
    scaled.try_into().unwrap_or(u32::MAX)
}

/// Bundled openh264's `reinit` check, which runs on the first encode, not at
/// construction. Without this, a too-large mode opens and then fails every
/// `submit`. `Codec::max_dimension` is 4096 for H.264 hardware; this ceiling
/// is software-only.
fn openh264_supports_dimensions(width: u32, height: u32) -> bool {
    width.max(height) <= OPENH264_MAX_LONG_EDGE && width.min(height) <= OPENH264_MAX_SHORT_EDGE
}

/// A library encoder in `mode`. It allocates on its first frame, which it codes as an IDR.
fn library(mode: Mode, spec: Spec) -> Result<Oh264> {
    let (usage, scene_cuts) = match mode {
        Mode::Screen => (UsageType::ScreenContentRealTime, true),
        Mode::Camera => (UsageType::CameraVideoRealTime, false),
    };
    // No thread count is set: openh264 runs at most one thread per slice, and a picture is one
    // slice. More slices blur scrolled text and save a desktop no time.
    let cfg = EncoderConfig::new()
        .usage_type(usage)
        .max_frame_rate(FrameRate::from_hz(spec.fps.max(1) as f32))
        .rate_control_mode(RateControlMode::Bitrate)
        .bitrate(BitRate::from_bps(library_bitrate(
            spec.bitrate_bps,
            spec.fps,
        )))
        // The library's whole range. A minimum of 0 makes its screen mode use 26..=35
        // instead: too coarse a floor for a high target, too fine a ceiling for a low one.
        .qp(QpRange::new(12, 51))
        .skip_frames(false)
        .intra_frame_period(IntraFramePeriod::from_num_frames(spec.intra_period))
        .sps_pps_strategy(SpsPpsStrategy::ConstantId) // SPS/PPS in-band on every IDR
        // Screen mode runs with these three whatever it is asked. Camera mode takes them, and
        // its background detection blurs scrolled text further.
        .scene_change_detect(scene_cuts)
        .adaptive_quantization(false)
        .background_detection(false)
        .complexity(Complexity::Low) // latency over BD-rate
        .profile(Profile::Baseline) // no B-frames
        .vui(VuiConfig::bt709().full_range(spec.full_range));
    let api = OpenH264API::from_source(); // statically-bundled build (default `source` feature)
    Oh264::with_api_config(api, cfg).context("openh264 Encoder::with_api_config")
}

/// The I420 `planes` of a `w`x`h` picture as the next access unit of `enc`.
fn encode(enc: &mut Oh264, planes: (&[u8], &[u8], &[u8]), (w, h): (u32, u32)) -> Result<Coded> {
    let (w, h) = (w as usize, h as usize);
    let slices = YUVSlices::new(planes, (w, h), (w, w / 2, w / 2));
    let bs = enc.encode(&slices).context("openh264 encode")?;
    let mut data = Vec::new();
    bs.write_vec(&mut data); // AnnexB start codes; SPS/PPS prepended on IDR
    let idr = matches!(bs.frame_type(), FrameType::IDR | FrameType::I);
    Ok(Coded { data, idr })
}

impl OpenH264Encoder {
    /// A session writing and signalling BT.709 at `full_range` (`false` is studio), in screen
    /// mode.
    pub fn open(
        format: PixelFormat,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
        full_range: bool,
        knobs: &Knobs,
    ) -> Result<Self> {
        let spec = Spec {
            fps,
            bitrate_bps,
            intra_period: intra_period_frames(fps, knobs.oh264_gop),
            full_range,
        };
        Self::start(Mode::Screen, spec, format, (width, height))
    }

    /// A session of `spec` in `mode`, at no more than [`BITRATE_CEIL`].
    fn start(
        mode: Mode,
        spec: Spec,
        format: PixelFormat,
        (width, height): (u32, u32),
    ) -> Result<Self> {
        // `validate_dimensions` already passed (even, ≤ 4096). Refuse here, at
        // `open`, the 4096-wide modes this encoder cannot serve.
        ensure!(
            openh264_supports_dimensions(width, height),
            "openh264 cannot encode {width}x{height}: the software encoder tops out at \
             {OPENH264_MAX_LONG_EDGE}x{OPENH264_MAX_SHORT_EDGE} (or \
             {OPENH264_MAX_SHORT_EDGE}x{OPENH264_MAX_LONG_EDGE} portrait) — lower the client \
             resolution, or use a host with a hardware encoder"
        );
        let spec = Spec {
            bitrate_bps: spec.bitrate_bps.min(BITRATE_CEIL),
            ..spec
        };
        let enc = library(mode, spec)?;
        let (w, h) = (width as usize, height as usize);
        tracing::info!(
            "openh264 software encoder: {width}x{height}@{} {} Mbps (Baseline)",
            spec.fps,
            spec.bitrate_bps / 1_000_000
        );
        Ok(Self {
            enc,
            mode,
            run: Run::default(),
            seen: vec![0; w * h.div_ceil(4)],
            spec,
            width,
            height,
            src_format: format,
            y_plane: vec![0; w * h],
            u_plane: vec![0; (w / 2) * (h / 2)],
            v_plane: vec![0; (w / 2) * (h / 2)],
            force_kf: false,
            pending: VecDeque::new(),
        })
    }

    /// `coded` in the mode [`step`] puts its picture in: itself, or the same picture as the
    /// opening IDR of the other mode. A mode that doesn't open keeps the stream as it is.
    fn follow(&mut self, coded: Coded, asked: bool) -> Coded {
        let (spec, run) = (self.spec, &mut self.run);
        run.settled += 1;
        // Four seconds in a mode are long enough for other content.
        run.futile &= run.settled < 4 * spec.fps;
        if self.mode == Mode::Camera {
            let changed = changed_percent(&self.y_plane, self.width as usize, &mut self.seen);
            // Screen mode codes an IDR from four fifths up.
            run.unmoved = if changed >= 80 { 0 } else { run.unmoved + 1 };
            run.still = if changed > 5 { 0 } else { run.still + 1 };
        }
        let gap = run.since_idr.map(|frames| frames + 1);
        run.since_idr = if coded.idr { Some(0) } else { gap };
        if let (true, false, Some(gap)) = (coded.idr, asked, gap) {
            let due = spec.intra_period != 0 && gap >= spec.intra_period;
            run.cuts = if due { 0 } else { cuts(*run, gap) };
        }
        let frame_bytes = spec.bitrate_bps / 8 / u64::from(spec.fps.max(1));
        let big = !coded.idr && coded.data.len() as u64 >= frame_bytes * BIG_FRAMES;
        let step = step(self.mode, *run, asked, big, spec.fps);
        if step == Step::Stay {
            return coded;
        }
        let futile = step == Step::Try && run.settled < spec.fps / 2;
        run.settled = 0;
        run.cuts = 0;
        let to = match self.mode {
            Mode::Screen => Mode::Camera,
            Mode::Camera => Mode::Screen,
        };
        let planes = (&*self.y_plane, &*self.u_plane, &*self.v_plane);
        let moved = library(to, spec).and_then(|mut enc| {
            let idr = encode(&mut enc, planes, (self.width, self.height))?;
            Ok((enc, idr))
        });
        match moved {
            Ok((_, idr)) if step == Step::Try && idr.data.len() > coded.data.len() * 5 / 4 => coded,
            Ok((enc, idr)) => {
                tracing::debug!(mode = ?to, "openh264 mode follows the content");
                self.enc = enc;
                self.mode = to;
                self.run = Run {
                    since_idr: Some(0),
                    futile,
                    ..Run::default()
                };
                idr
            }
            Err(e) => {
                tracing::warn!(mode = ?to, error = %format!("{e:#}"), "openh264 mode did not open");
                coded
            }
        }
    }

    /// Packed full-range RGB → I420, BT.709 at the session's range. Luma per pixel. Cb/Cr is
    /// left-sited: the [1 2 1] average, in light, of columns 2i-1..=2i+1 over both rows, clamped
    /// at column 0. Six equal taps keep their coded value.
    fn convert_bt709(&mut self, src: &[u8], bpp: usize, ri: usize, gi: usize, bi: usize) {
        let w = self.width as usize;
        let h = self.height as usize;
        let cw = w / 2;
        let (light, coded) = (&*SRGB_LIGHT, &LIGHT_SRGB[..]);
        for by in 0..h / 2 {
            for bx in 0..cw {
                let cols = [(bx * 2).saturating_sub(1), bx * 2, bx * 2 + 1];
                let taps: [[u8; 3]; 6] = std::array::from_fn(|i| {
                    let at = ((by * 2 + i / 3) * w + cols[i % 3]) * bpp;
                    [src[at + ri], src[at + gi], src[at + bi]]
                });
                for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                    let [r, g, b] = taps[dy * 3 + 1 + dx].map(f32::from);
                    self.y_plane[(by * 2 + dy) * w + bx * 2 + dx] =
                        luma709(r, g, b, self.spec.full_range);
                }
                let [r, g, b] = if taps == [taps[0]; 6] {
                    taps[0].map(f32::from)
                } else {
                    std::array::from_fn(|c| {
                        let sum: f32 = taps
                            .iter()
                            .zip([1.0, 2.0, 1.0, 1.0, 2.0, 1.0])
                            .map(|(tap, k)| k * light[usize::from(tap[c])])
                            .sum();
                        coded[(sum * (65535.0 / 8.0) + 0.5) as usize]
                    })
                };
                let (cb, cr) = chroma709(r, g, b, self.spec.full_range);
                self.u_plane[by * cw + bx] = cb;
                self.v_plane[by * cw + bx] = cr;
            }
        }
    }
}

impl Encoder for OpenH264Encoder {
    fn submit(&mut self, captured: &CapturedFrame) -> Result<()> {
        ensure!(
            captured.width == self.width && captured.height == self.height,
            "captured {}x{} != encoder {}x{}",
            captured.width,
            captured.height,
            self.width,
            self.height
        );
        ensure!(
            captured.format == self.src_format,
            "captured format {:?} != encoder source {:?}",
            captured.format,
            self.src_format
        );
        let FramePayload::Cpu(bytes) = &captured.payload else {
            bail!("openh264 backend requires a CPU frame payload");
        };
        let w = self.width as usize;
        let h = self.height as usize;
        ensure!(
            bytes.len() >= w * h * self.src_format.bytes_per_pixel(),
            "captured buffer {} bytes too small for {w}x{h} {:?}",
            bytes.len(),
            self.src_format
        );

        // Packed-RGB layouts go straight to `convert_bt709`; no BGRA normalize pass.
        let (bpp, ri, gi, bi) = match self.src_format {
            PixelFormat::Rgb => (3, 0, 1, 2),
            PixelFormat::Bgr => (3, 2, 1, 0),
            PixelFormat::Rgba | PixelFormat::Rgbx => (4, 0, 1, 2),
            PixelFormat::Bgra | PixelFormat::Bgrx => (4, 2, 1, 0),
            // 10-bit is GPU-path only; this 8-bit encoder is never negotiated HDR/10-bit.
            PixelFormat::Rgb10a2
            | PixelFormat::Rgb10a2Sdr
            | PixelFormat::RgbaF16
            | PixelFormat::X2Rgb10
            | PixelFormat::X2Bgr10 => {
                anyhow::bail!(
                    "software H.264 encoder cannot encode 10-bit ({:?})",
                    self.src_format
                )
            }
            // These YUV formats are GPU outputs; this path only sees CPU RGB.
            PixelFormat::Nv12 | PixelFormat::P010 | PixelFormat::P410 | PixelFormat::Yuv444 => {
                anyhow::bail!(
                    "software encoder takes CPU RGB frames only, got {:?}",
                    self.src_format
                )
            }
        };
        self.convert_bt709(bytes, bpp, ri, gi, bi);

        let asked = std::mem::take(&mut self.force_kf);
        if asked {
            self.enc.force_intra_frame();
        }
        let planes = (&*self.y_plane, &*self.u_plane, &*self.v_plane);
        let coded = encode(&mut self.enc, planes, (self.width, self.height))?;
        let Coded { data, idr } = self.follow(coded, asked);
        if !data.is_empty() {
            self.pending.push_back(EncodedFrame {
                data,
                pts_ns: captured.pts_ns,
                keyframe: idr,
                recovery_anchor: false,
                recovery_point: false,
                recovery_close: false,
                chunk_aligned: false,
            });
        }
        Ok(())
    }

    fn request_keyframe(&mut self) {
        self.force_kf = true;
    }

    fn poll(&mut self) -> Result<Option<EncodedFrame>> {
        Ok(self.pending.pop_front())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(()) // synchronous: nothing buffered
    }

    /// The next encoder goes on in this one's mode, run of frames and intra period, so a new bitrate
    /// in the middle of motion does not start with screen mode's IDRs.
    fn hand_over(&mut self, p: &OpenParams) -> Option<Box<dyn Encoder>> {
        let spec = Spec {
            fps: p.fps,
            bitrate_bps: p.bitrate_bps,
            full_range: p.full_range,
            ..self.spec
        };
        let mut next = Self::start(self.mode, spec, p.format, (p.width, p.height)).ok()?;
        next.run = self.run;
        Some(Box::new(next))
    }

    fn applied_bitrate_bps(&self) -> Option<u64> {
        Some(self.spec.bitrate_bps)
    }
}

/// Rare automatic IDRs (recovery is `request_keyframe`; this encoder has no RFI). `gop`
/// (`PUNKTFUNK_OH264_GOP`) overrides (0 = encoder-auto).
fn intra_period_frames(fps: u32, gop: Option<u32>) -> u32 {
    gop.unwrap_or_else(|| fps.max(1).saturating_mul(600)) // ~10 min between automatic IDRs
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_frame::{CapturedFrame, FramePayload, PixelFormat};

    /// Red Cr = 255 because 255(1−Kr)/(2(1−Kr)) = 127.5 and `as u8` saturates. ±1 for
    /// float rounding.
    #[test]
    fn bt709_conversion_anchor_points() {
        assert_eq!(luma709(255.0, 255.0, 255.0, true), 255);
        assert_eq!(luma709(0.0, 0.0, 0.0, true), 0);
        assert_eq!(chroma709(255.0, 255.0, 255.0, true), (128, 128));
        assert_eq!(chroma709(0.0, 0.0, 0.0, true), (128, 128));
        let (cb, cr) = chroma709(255.0, 0.0, 0.0, true);
        assert_eq!(cr, 255, "pure red must reach the Cr extreme");
        assert!((98..=100).contains(&cb), "red Cb ~99, got {cb}");
        let (cb, _) = chroma709(0.0, 0.0, 255.0, true);
        assert_eq!(cb, 255, "pure blue must reach the Cb extreme");
    }

    /// Studio: red Cr = 240 because 255(1−Kr)·(224/255)/(2(1−Kr)) = 112.
    #[test]
    fn bt709_studio_anchor_points() {
        assert_eq!(luma709(255.0, 255.0, 255.0, false), 235);
        assert_eq!(luma709(0.0, 0.0, 0.0, false), 16);
        assert_eq!(chroma709(255.0, 255.0, 255.0, false), (128, 128));
        let (cb, cr) = chroma709(255.0, 0.0, 0.0, false);
        assert_eq!(cr, 240, "pure red must reach the studio Cr extreme");
        assert!((101..=103).contains(&cb), "red Cb ~102, got {cb}");
        let (cb, _) = chroma709(0.0, 0.0, 255.0, false);
        assert_eq!(cb, 240, "pure blue must reach the studio Cb extreme");
    }

    #[test]
    fn bt709_is_not_bt601() {
        // BT.601 green luma: 255·0.587 = 149.7; BT.709: 255·0.7152 = 182.4.
        let y = luma709(0.0, 255.0, 0.0, true);
        assert!((181..=183).contains(&y), "709 green luma ~182, got {y}");
    }

    /// Exercises the 2×2 block loop and plane sizing, not just per-pixel math.
    #[test]
    fn converts_flat_gray_to_neutral_planes() {
        let (w, h) = (16u32, 8u32);
        let mut enc = OpenH264Encoder::open(
            PixelFormat::Bgrx,
            w,
            h,
            60,
            1_000_000,
            true,
            &Knobs::from_env(),
        )
        .expect("open openh264");
        let bytes = vec![0x80u8; (w * h * 4) as usize];
        enc.convert_bt709(&bytes, 4, 2, 1, 0);
        // Grey stays grey at full range.
        assert!(
            enc.y_plane.iter().all(|&y| y == 128),
            "{:?}",
            &enc.y_plane[..4]
        );
        assert!(enc.u_plane.iter().all(|&u| u == 128));
        assert!(enc.v_plane.iter().all(|&v| v == 128));
    }

    fn srgb_to_light(e: f64) -> f64 {
        if e <= 0.04045 {
            e / 12.92
        } else {
            ((e + 0.055) / 1.055).powf(2.4)
        }
    }

    fn light_to_srgb(l: f64) -> f64 {
        if l <= 0.003_130_8 {
            l * 12.92
        } else {
            1.055 * l.powf(1.0 / 2.4) - 0.055
        }
    }

    /// Both edges of every encode step, so this covers any light: the worst error is 0.0252 of an
    /// 8-bit code. Every code also survives the round trip.
    #[test]
    fn the_srgb_tables_are_within_a_fortieth_of_a_code() {
        let mut worst = 0.0f64;
        for (i, &code) in LIGHT_SRGB.iter().enumerate() {
            for edge in [-0.5, 0.5] {
                let l = ((i as f64 + edge) / 65535.0).clamp(0.0, 1.0);
                worst = worst.max((light_to_srgb(l) * 255.0 - f64::from(code)).abs());
            }
        }
        assert!(worst < 0.026, "{worst}");
        for (code, &l) in SRGB_LIGHT.iter().enumerate() {
            let back = LIGHT_SRGB[(l * 65535.0 + 0.5) as usize];
            assert_eq!((back + 0.5) as usize, code);
        }
    }

    /// Cb/Cr against an f64 reference: the [1 2 1] average of light, centred on the left pixel of
    /// each pair. The flat picture keeps the chroma of its own colour.
    #[test]
    fn chroma_is_the_left_sited_average_of_light() {
        const W: usize = 16;
        const H: usize = 8;
        type Picture = fn(usize, usize) -> [u8; 3];
        let pictures: [(&str, Picture); 4] = [
            ("vertical edge", |x, _| {
                if x < 7 {
                    [255, 0, 0]
                } else {
                    [0, 255, 255]
                }
            }),
            ("1 px columns", |x, _| [[0, 0, 0], [255, 0, 0]][x % 2]),
            ("1 px rows", |_, y| [[10, 20, 60], [255, 220, 0]][y % 2]),
            ("flat", |_, _| [200, 30, 90]),
        ];
        for full_range in [true, false] {
            let mut enc = OpenH264Encoder::open(
                PixelFormat::Bgrx,
                W as u32,
                H as u32,
                60,
                1_000_000,
                full_range,
                &Knobs::from_env(),
            )
            .expect("open openh264");
            for (name, picture) in pictures {
                let bytes: Vec<u8> = (0..W * H)
                    .flat_map(|i| {
                        let [r, g, b] = picture(i % W, i / W);
                        [b, g, r, 255]
                    })
                    .collect();
                enc.convert_bt709(&bytes, 4, 2, 1, 0);
                for (by, bx) in (0..H / 2).flat_map(|by| (0..W / 2).map(move |bx| (by, bx))) {
                    let mut light = [0f64; 3];
                    for (x, k) in [((2 * bx).max(1) - 1, 1.0), (2 * bx, 2.0), (2 * bx + 1, 1.0)] {
                        for y in [2 * by, 2 * by + 1] {
                            for (sum, v) in light.iter_mut().zip(picture(x, y)) {
                                *sum += k / 8.0 * srgb_to_light(f64::from(v) / 255.0);
                            }
                        }
                    }
                    let [r, g, b] = light.map(|l| 255.0 * light_to_srgb(l));
                    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    let swing = if full_range { 1.0 } else { 224.0 / 255.0 };
                    let want = [(b - y) / 1.8556, (r - y) / 1.5748]
                        .map(|d| (128.0 + d * swing + 0.5) as u8);
                    let at = by * (W / 2) + bx;
                    assert_eq!(
                        [enc.u_plane[at], enc.v_plane[at]],
                        want,
                        "{name} full={full_range} at {bx},{by}"
                    );
                }
            }
        }
    }

    #[test]
    fn encodes_synthetic_frame_to_annexb_idr() {
        let (w, h, fps) = (1280u32, 720u32, 60u32);
        let mut enc = OpenH264Encoder::open(
            PixelFormat::Bgrx,
            w,
            h,
            fps,
            8_000_000,
            true,
            &Knobs::from_env(),
        )
        .expect("open openh264");
        let frame = CapturedFrame {
            provenance: Default::default(),
            width: w,
            height: h,
            pts_ns: 0,
            format: PixelFormat::Bgrx,
            payload: FramePayload::Cpu(vec![0x80u8; (w * h * 4) as usize]),
            cursor: None,
        };
        enc.submit(&frame).expect("submit");
        let au = enc.poll().expect("poll").expect("an AU");
        assert!(au.keyframe, "first frame must be an IDR");
        assert!(
            au.data.starts_with(&[0, 0, 0, 1]) || au.data.starts_with(&[0, 0, 1]),
            "expected AnnexB start code"
        );
        let has_sps = au
            .data
            .windows(5)
            .any(|w| w[0] == 0 && w[1] == 0 && w[2] == 0 && w[3] == 1 && (w[4] & 0x1f) == 7);
        assert!(has_sps, "IDR must carry an SPS NAL (type 7)");
    }

    fn sps_rbsp(au: &[u8]) -> Vec<u8> {
        let start = au
            .windows(5)
            .position(|w| w[..4] == [0, 0, 0, 1] && (w[4] & 0x1f) == 7)
            .map(|p| p + 5)
            .expect("an SPS NAL");
        let end = au[start..]
            .windows(4)
            .position(|w| w[..3] == [0, 0, 1] || w == [0, 0, 0, 1])
            .map_or(au.len(), |p| start + p);
        let mut rbsp = Vec::new();
        let nal = &au[start..end];
        let mut i = 0;
        while i < nal.len() {
            // 00 00 03 -> the 03 is an emulation-prevention byte, not payload.
            if i + 2 < nal.len() && nal[i] == 0 && nal[i + 1] == 0 && nal[i + 2] == 3 {
                rbsp.extend_from_slice(&[0, 0]);
                i += 3;
            } else {
                rbsp.push(nal[i]);
                i += 1;
            }
        }
        rbsp
    }

    /// SPS colour from ITU-T H.264 §7.3.2.1.1:
    /// `(video_full_range_flag, primaries, transfer, matrix)`. `None` if unsignalled.
    fn sps_colour(rbsp: &[u8]) -> Option<(u8, u8, u8, u8)> {
        // Exp-Golomb ue(v): count leading zeros, then read that many trailing bits.
        fn ue(u: &mut dyn FnMut(u32) -> u32) -> u32 {
            let mut lz = 0;
            while u(1) == 0 {
                lz += 1;
                assert!(lz < 32, "malformed Exp-Golomb");
            }
            if lz == 0 {
                0
            } else {
                (1 << lz) - 1 + u(lz)
            }
        }
        let mut pos = 0usize;
        let mut u = |bits: u32| -> u32 {
            let mut v = 0;
            for _ in 0..bits {
                v = (v << 1) | u32::from((rbsp[pos / 8] >> (7 - (pos % 8))) & 1);
                pos += 1;
            }
            v
        };
        let profile_idc = u(8);
        u(8); // constraint_set flags + reserved
        u(8); // level_idc
        ue(&mut u); // seq_parameter_set_id
        assert_eq!(
            profile_idc, 66,
            "this encoder is pinned to Baseline — a profile change adds the chroma_format_idc \
             block this walk deliberately omits"
        );
        ue(&mut u); // log2_max_frame_num_minus4
        let poc_type = ue(&mut u);
        match poc_type {
            0 => {
                ue(&mut u);
            } // log2_max_pic_order_cnt_lsb_minus4
            1 => panic!("pic_order_cnt_type 1 unhandled — openh264 emits 0 or 2"),
            _ => {}
        }
        ue(&mut u); // max_num_ref_frames
        u(1); // gaps_in_frame_num_value_allowed_flag
        ue(&mut u); // pic_width_in_mbs_minus1
        ue(&mut u); // pic_height_in_map_units_minus1
        if u(1) == 0 {
            u(1); // mb_adaptive_frame_field_flag
        }
        u(1); // direct_8x8_inference_flag
        if u(1) == 1 {
            for _ in 0..4 {
                ue(&mut u); // frame_crop_*_offset
            }
        }
        if u(1) == 0 {
            return None; // vui_parameters_present_flag
        }
        if u(1) == 1 {
            // aspect_ratio_info_present_flag
            if u(8) == 255 {
                u(16);
                u(16);
            }
        }
        if u(1) == 1 {
            u(1); // overscan_info_present_flag -> overscan_appropriate_flag
        }
        if u(1) == 0 {
            return None; // video_signal_type_present_flag
        }
        u(3); // video_format
        let full_range = u(1) as u8;
        if u(1) == 0 {
            return None; // colour_description_present_flag
        }
        Some((full_range, u(8) as u8, u(8) as u8, u(8) as u8))
    }

    /// `VuiConfig::bt709()` is a request to a C library; this asserts the
    /// emitted SPS actually carries BT.709 at the range the planes are written at.
    /// Unsignalled 4K SDR is guessed as BT.2020 by vendor TV decoders.
    #[test]
    fn sps_signals_bt709_at_the_session_range() {
        let (w, h, fps) = (1280u32, 720u32, 60u32);
        for full_range in [true, false] {
            let mut enc = OpenH264Encoder::open(
                PixelFormat::Bgrx,
                w,
                h,
                fps,
                8_000_000,
                full_range,
                &Knobs::from_env(),
            )
            .expect("open openh264");
            let frame = CapturedFrame {
                provenance: Default::default(),
                width: w,
                height: h,
                pts_ns: 0,
                format: PixelFormat::Bgrx,
                payload: FramePayload::Cpu(vec![0x80u8; (w * h * 4) as usize]),
                cursor: None,
            };
            enc.submit(&frame).expect("submit");
            let au = enc.poll().expect("poll").expect("an AU");
            let colour = sps_colour(&sps_rbsp(&au.data)).expect(
                "the SPS must carry video_signal_type + colour_description — \
                 see EncoderConfig::vui in `open`",
            );
            // (video_full_range_flag, colour_primaries, transfer, matrix) — 1 = BT.709.
            assert_eq!(colour, (u8::from(full_range), 1, 1, 1), "full={full_range}");
        }
    }

    /// The stream through the client's planner: one AU in, one picture out.
    #[test]
    fn the_client_shows_each_picture_in_its_own_au() {
        let (w, h, fps) = (640u32, 480u32, 60u32);
        let mut enc = OpenH264Encoder::open(
            PixelFormat::Bgrx,
            w,
            h,
            fps,
            2_000_000,
            true,
            &Knobs::from_env(),
        )
        .expect("open openh264");
        let mut planner = pf_vaapi::H264Planner::new();
        for i in 0..20u64 {
            let frame = CapturedFrame {
                provenance: Default::default(),
                width: w,
                height: h,
                pts_ns: i * 16_666_667,
                format: PixelFormat::Bgrx,
                payload: FramePayload::Cpu(vec![(i * 8) as u8; (w * h * 4) as usize]),
                cursor: None,
            };
            enc.submit(&frame).expect("submit");
            let au = enc.poll().expect("poll").expect("an AU");
            let plan = planner.plan_au(&au.data).expect("plan");
            assert_eq!(
                plan.dpb.outputs,
                [plan.dpb.stored.expect("stored")],
                "AU {i}"
            );
        }
    }

    /// What the encoder spends per second at `fps` when aimed at `bps`: a still picture with a
    /// grainy window over 60 % of it, new grain each frame. The window is too small for a scene
    /// change, and the first half second settles the opening IDR.
    fn measured_bps(fps: u32, bps: u64) -> u64 {
        let (w, h) = (640u32, 360u32);
        let mut enc =
            OpenH264Encoder::open(PixelFormat::Bgrx, w, h, fps, bps, true, &Knobs::from_env())
                .expect("open openh264");
        let mut grain = 0x5bd1_e995u32;
        let (settle, frames) = (30, 90);
        let mut bytes = 0;
        for i in 0..frames {
            let mut px = vec![0x60u8; (w * h * 4) as usize];
            let window = (w * h * 4 * 6 / 10) as usize;
            for p in px[..window].chunks_exact_mut(4) {
                grain ^= grain << 13;
                grain ^= grain >> 17;
                grain ^= grain << 5;
                p.fill(0x60 + (grain & 63) as u8);
            }
            let frame = CapturedFrame {
                provenance: Default::default(),
                width: w,
                height: h,
                pts_ns: i * 1_000_000_000 / u64::from(fps),
                format: PixelFormat::Bgrx,
                payload: FramePayload::Cpu(px),
                cursor: None,
            };
            enc.submit(&frame).expect("submit");
            let au = enc.poll().expect("poll").expect("an AU");
            if i >= settle {
                assert!(!au.keyframe, "AU {i} is an IDR");
                bytes += au.data.len() as u64;
            }
        }
        bytes * 8 * u64::from(fps) / (frames - settle)
    }

    /// Grain costs far more than a low target at the quantizer screen mode stops at by itself.
    #[test]
    fn a_low_target_is_held_on_grain() {
        let target = 500_000;
        let spent = measured_bps(60, target);
        assert!(
            (target / 2..target * 3 / 2).contains(&spent),
            "{spent} bit/s for a target of {target}"
        );
    }

    /// Twice the frames per second is not twice the bitrate.
    #[test]
    fn a_rate_above_60_fps_spends_the_same_bitrate() {
        let target = 1_000_000;
        let (at_60, at_120) = (measured_bps(60, target), measured_bps(120, target));
        assert!(
            at_120 < at_60 * 3 / 2 && at_120 > at_60 / 2,
            "{at_60} bit/s at 60 fps, {at_120} at 120"
        );
        assert_eq!(library_bitrate(10_000_000, 60), 10_000_000);
        assert_eq!(library_bitrate(10_000_000, 30), 10_000_000);
        assert_eq!(library_bitrate(10_000_000, 240), 2_500_000);
        assert_eq!(library_bitrate(u64::MAX, 60), u32::MAX);
    }

    /// Screen mode codes a scene cut as an IDR nobody asked for, and the AU says it is one.
    #[test]
    fn a_scene_cut_is_a_keyframe() {
        let (w, h) = (640u32, 360u32);
        let mut enc = OpenH264Encoder::open(
            PixelFormat::Bgrx,
            w,
            h,
            60,
            2_000_000,
            true,
            &Knobs::from_env(),
        )
        .expect("open openh264");
        let keyframes = [0x10u8, 0x10, 0xd0, 0xd0].map(|level| {
            let frame = CapturedFrame {
                provenance: Default::default(),
                width: w,
                height: h,
                pts_ns: 0,
                format: PixelFormat::Bgrx,
                payload: FramePayload::Cpu(vec![level; (w * h * 4) as usize]),
                cursor: None,
            };
            enc.submit(&frame).expect("submit");
            enc.poll().expect("poll").expect("an AU").keyframe
        });
        assert_eq!(keyframes, [true, false, true, false]);
    }

    /// Portrait 2160×3840 is legal; `w <= 3840 && h <= 2160` would reject it.
    #[test]
    fn openh264_accepts_up_to_4k_in_either_orientation() {
        assert!(openh264_supports_dimensions(1920, 1080));
        assert!(openh264_supports_dimensions(3840, 2160));
        assert!(openh264_supports_dimensions(2160, 3840));
        assert!(openh264_supports_dimensions(1080, 1920));
    }

    #[test]
    fn openh264_rejects_modes_that_would_fail_on_first_submit() {
        // 4096-wide is legal H.264 and passes `Codec::max_dimension`, but exceeds the long edge.
        assert!(!openh264_supports_dimensions(4096, 2160));
        assert!(!openh264_supports_dimensions(2160, 4096));
        // Long edge OK, short edge not.
        assert!(!openh264_supports_dimensions(3840, 2400));
        assert!(!openh264_supports_dimensions(2400, 3840));
    }

    #[test]
    fn open_refuses_a_mode_openh264_cannot_encode() {
        // Match, not `expect_err`: `OpenH264Encoder` is not `Debug` (raw C handle).
        let err = match OpenH264Encoder::open(
            PixelFormat::Bgra,
            4096,
            2160,
            60,
            20_000_000,
            true,
            &Knobs::from_env(),
        ) {
            Ok(_) => panic!("4096x2160 exceeds openh264's long-edge ceiling and must be refused"),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        assert!(msg.contains("openh264 cannot encode 4096x2160"), "{msg}");
    }

    #[test]
    fn a_mode_lasts_until_its_content_leaves() {
        use Mode::{Camera, Screen};
        let second = 60;
        let run = |cuts, unmoved, still, settled| Run {
            cuts,
            unmoved,
            still,
            settled,
            since_idr: Some(9),
            ..Run::default()
        };
        for (mode, run, asked, big, want) in [
            // A cut or two stay, a run of them moves.
            (Screen, run(0, 0, 0, 500), false, true, Step::Stay),
            (Screen, run(CUTS - 1, 0, 0, 500), false, false, Step::Stay),
            (Screen, run(CUTS, 0, 0, 3), false, false, Step::Move),
            // Motion of the whole picture: a request is answered in the mode it is in.
            (Camera, run(0, 0, 0, 500), true, false, Step::Stay),
            (Camera, run(0, CUT_GAP, 0, 500), true, false, Step::Stay),
            (Camera, run(0, CUT_GAP + 1, 0, 9), true, false, Step::Move),
            // A jump, at most four times a second.
            (Camera, run(0, 0, 0, second / 4), false, true, Step::Try),
            (
                Camera,
                run(0, 0, 0, second / 4 - 1),
                false,
                true,
                Step::Stay,
            ),
            // A rest.
            (Camera, run(0, 200, second, 200), false, false, Step::Move),
            (
                Camera,
                run(0, 200, second - 1, 200),
                false,
                false,
                Step::Stay,
            ),
        ] {
            assert_eq!(
                step(mode, run, asked, big, second),
                want,
                "{mode:?} {run:?} asked={asked} big={big}"
            );
        }
        // The IDRs in a row with one more, `gap` frames after the last.
        for (futile, gap, want) in [
            (false, 1, CUTS),
            (false, CUT_GAP, CUTS),
            (false, CUT_GAP + 1, 1),
            // Camera mode gained nothing: only faster motion than that tries it again.
            (true, CUT_GAP / 2, CUTS),
            (true, CUT_GAP / 2 + 1, 1),
        ] {
            let run = Run {
                cuts: CUTS - 1,
                futile,
                ..Run::default()
            };
            assert_eq!(cuts(run, gap), want, "futile={futile} gap={gap}");
        }
    }

    const PAN: (u32, u32) = (640, 360);

    fn session(knobs: &Knobs) -> OpenH264Encoder {
        let (w, h) = PAN;
        OpenH264Encoder::open(PixelFormat::Bgrx, w, h, 60, 1_000_000, true, knobs).expect("open")
    }

    /// A field of 8-pixel squares, `shift` pixels along: every block of it changes with `shift`.
    /// `seed` is the field; two of them half a million apart have nothing in common.
    fn squares(seed: u32, shift: u32) -> CapturedFrame {
        let (w, h) = PAN;
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let cell = (y / 8 * 977 + (x + shift) / 8 + seed).wrapping_mul(0x9e37_79b1);
                let cell = (cell ^ cell >> 15).wrapping_mul(0x85eb_ca6b);
                px.extend_from_slice(&[(cell >> 25) as u8 + 64; 4]);
            }
        }
        CapturedFrame {
            provenance: Default::default(),
            width: w,
            height: h,
            pts_ns: u64::from(shift),
            format: PixelFormat::Bgrx,
            payload: FramePayload::Cpu(px),
            cursor: None,
        }
    }

    /// What the host asks of the next encoder at a new rate.
    fn at_rate(bitrate_bps: u64) -> OpenParams {
        let (width, height) = PAN;
        OpenParams {
            codec: crate::Codec::H264,
            format: PixelFormat::Bgrx,
            width,
            height,
            fps: 60,
            bitrate_bps,
            cuda: false,
            bit_depth: 8,
            hdr: false,
            chroma: crate::ChromaFormat::Yuv420,
            cursor_blend: false,
            slices: 1,
            single_reference: false,
            full_range: true,
            min_qp: Default::default(),
        }
    }

    /// The one AU `enc` makes of `frame`.
    fn au(enc: &mut dyn Encoder, frame: &CapturedFrame) -> EncodedFrame {
        enc.submit(frame).expect("submit");
        let au = enc.poll().expect("poll").expect("an AU");
        assert_eq!(au.pts_ns, frame.pts_ns);
        assert!(enc.poll().expect("poll").is_none(), "one AU per frame");
        au
    }

    /// Pans over field 1 for `frames` frames from `from`, and says which were keyframes.
    fn pan(enc: &mut dyn Encoder, from: u32, frames: u32) -> Vec<u32> {
        (from..from + frames)
            .filter(|&i| au(enc, &squares(1, i * 5)).keyframe)
            .collect()
    }

    /// The third keyframe nobody asked for is camera mode's first, and the last of the pan. The
    /// client's planner takes the stream through the change and back, on one SPS and PPS.
    #[test]
    fn a_pan_moves_to_camera_mode_and_a_jump_moves_back() {
        let mut enc = session(&Knobs::from_env());
        let mut planner = pf_vaapi::H264Planner::new();
        let mut sets = Vec::new();
        for i in 0..80 {
            // Forty frames of the pan, then another field at rest.
            let frame = match i {
                0..40 => squares(1, i * 5),
                _ => squares(500_000, 0),
            };
            let au = au(&mut enc, &frame);
            assert_eq!(au.keyframe, matches!(i, 0..=3 | 40), "AU {i}");
            let mode = [Mode::Screen, Mode::Camera][usize::from((3..40).contains(&i))];
            assert_eq!(enc.mode, mode, "AU {i}");
            let plan = planner.plan_au(&au.data).expect("plan");
            assert_eq!(plan.dpb.outputs, [plan.dpb.stored.expect("stored")]);
            if au.keyframe {
                let idr = au.data.windows(4).position(|w| w == [0, 0, 1, 0x65]);
                sets.push(au.data[..idr.expect("an IDR slice")].to_vec());
            }
        }
        assert!(sets.iter().all(|s| *s == sets[0]), "{sets:?}");
        assert!(!enc.run.futile, "camera mode lasted over half a second");
    }

    #[test]
    fn a_requested_keyframe_leaves_camera_mode_unless_the_pan_goes_on() {
        let mut enc = session(&Knobs::from_env());
        assert_eq!(pan(&mut enc, 0, 10), [0, 1, 2, 3]);
        enc.request_keyframe();
        assert_eq!(pan(&mut enc, 10, 5), [10]);
        assert_eq!(enc.mode, Mode::Camera);
        for _ in 0..10 {
            assert!(!au(&mut enc, &squares(1, 70)).keyframe);
        }
        enc.request_keyframe();
        assert!(au(&mut enc, &squares(1, 70)).keyframe);
        assert_eq!(enc.mode, Mode::Screen);
        assert!(!enc.run.futile, "no jump ended this short stay");
    }

    /// Unrelated pictures at a low rate are keyframes in one mode and as large in the other. They
    /// try camera mode once, also over a new bitrate, and a pan after them gets there at once.
    #[test]
    fn unrelated_pictures_try_camera_mode_once() {
        for every in [3, 4, 5, 6] {
            let picture = |i: usize| squares(i as u32 / every * 500_000, 0);
            let mut enc = session(&Knobs::from_env());
            let (mut moves, mut mode) = (0, enc.mode);
            for i in 0..231 {
                au(&mut enc, &picture(i));
                moves += u32::from(std::mem::replace(&mut mode, enc.mode) != enc.mode);
            }
            assert!(moves <= 2, "every {every}: {moves} moves");
            assert_eq!(enc.mode, Mode::Screen, "every {every}");
            let mut next = enc.hand_over(&at_rate(1_000_000)).expect("hand over");
            let keyframes: Vec<usize> = (0..36)
                .filter(|&i| au(&mut *next, &picture(i)).keyframe)
                .collect();
            let new: Vec<usize> = (0..36).step_by(every as usize).collect();
            assert_eq!(keyframes, new, "every {every}: the next encoder");
            pan(&mut enc, 0, 6);
            assert_eq!(enc.mode, Mode::Camera, "every {every}: the pan");
        }
    }

    /// The next encoder goes on counting them: a pan at a third of the rate gets to camera mode.
    #[test]
    fn four_seconds_in_a_mode_forget_a_futile_try() {
        let mut enc = session(&Knobs::from_env());
        let tried = Run {
            futile: true,
            settled: 4 * 60 - 2,
            ..Run::default()
        };
        enc.run = tried;
        for futile in [true, false] {
            au(&mut enc, &squares(1, 0));
            assert_eq!(enc.run.futile, futile);
        }
        enc.run = tried;
        let mut next = enc.hand_over(&at_rate(1_000_000)).expect("hand over");
        let last = (0..36)
            .filter(|&i| au(&mut *next, &squares(1, i / 3 * 5)).keyframe)
            .max();
        assert!(last < Some(15), "keyframes up to frame {last:?}");
    }

    /// A second of rest costs one keyframe.
    #[test]
    fn a_picture_at_rest_returns_to_screen_mode() {
        let mut enc = session(&Knobs::from_env());
        pan(&mut enc, 0, 10);
        let rest = squares(1, 45);
        let keyframes: Vec<u32> = (0..120).filter(|_| au(&mut enc, &rest).keyframe).collect();
        assert_eq!((keyframes, enc.mode), (vec![59], Mode::Screen));
    }

    /// A keyframe the intra period puts in the stream says nothing about the picture.
    #[test]
    fn periodic_keyframes_keep_screen_mode() {
        let mut enc = session(&Knobs {
            oh264_gop: Some(3),
            ..Knobs::from_env()
        });
        let still = squares(1, 0);
        let keyframes = (0..30).filter(|_| au(&mut enc, &still).keyframe).count();
        assert_eq!((keyframes, enc.mode), (10, Mode::Screen));
    }

    /// The next encoder runs at the new rate and starts the pan with its opening IDR alone. The
    /// one after it is due by the intra period the first was opened with.
    #[test]
    fn a_new_bitrate_keeps_the_mode() {
        let mut enc = session(&Knobs {
            oh264_gop: Some(25),
            ..Knobs::from_env()
        });
        pan(&mut enc, 0, 20);
        let mut next = enc.hand_over(&at_rate(6_000_000)).expect("hand over");
        assert_eq!(next.applied_bitrate_bps(), Some(6_000_000));
        assert_eq!(pan(&mut *next, 20, 40), [20, 45]);
    }
}
