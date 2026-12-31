//! Live VideoToolbox tests: synthetic frames through the encoder, read back with the repo's
//! parsers. They need the media engine, so they are ignored; run them on a Mac with
//! `cargo test -p pf-encode --lib videotoolbox -- --ignored --test-threads=1`.

use super::*;
use crate::parameter_sets::parameter_set_prefix;
use objc2_core_video::{
    kCVImageBufferColorPrimariesKey, kCVImageBufferTransferFunction_sRGB,
    kCVImageBufferYCbCrMatrixKey, kCVImageBufferYCbCrMatrix_ITU_R_601_4,
    kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord,
    VTDecompressionSession,
};
use pf_bitstream::{h264::H264Planner, h265::H265Planner};
use pf_frame::PixelBufferFrame;

/// What the parsers read off one AU.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Read {
    idr: bool,
    params: bool,
    full_range: bool,
    primaries: u8,
    transfer: u8,
    depth: u8,
    chroma_idc: u8,
    slices: usize,
    /// Pictures the SPS lets a decoder hold back for reordering.
    reorder: u32,
}

/// Plans every AU of a stream in order.
enum Planner {
    H264(Box<H264Planner>),
    H265(Box<H265Planner>),
}

impl Planner {
    fn new(codec: Codec) -> Planner {
        match codec {
            Codec::H264 => Planner::H264(Box::default()),
            _ => Planner::H265(Box::default()),
        }
    }

    fn read(&mut self, codec: Codec, au: &[u8]) -> Read {
        let params = parameter_set_prefix(codec, au).is_some();
        match self {
            Planner::H264(p) => {
                let plan = p.plan_au(au).expect("H.264 AU plans");
                let pic = plan.picture;
                Read {
                    slices: plan.slices.len(),
                    reorder: plan.sps.vui_parameters.max_num_reorder_frames,
                    idr: pic.is_idr,
                    params,
                    full_range: pic.colour.video_full_range,
                    primaries: pic.colour.colour_primaries,
                    transfer: pic.colour.transfer_characteristics,
                    depth: 8 + pic.bit_depth_luma_minus8,
                    chroma_idc: pic.chroma_format_idc,
                }
            }
            Planner::H265(p) => {
                let plan = p.plan_au(au).expect("HEVC AU plans");
                let pic = plan.picture;
                Read {
                    slices: plan.slices.len(),
                    reorder: plan.sps.max_num_reorder_pics[0] as u32,
                    idr: pic.is_idr,
                    params,
                    full_range: pic.colour.video_full_range,
                    primaries: pic.colour.colour_primaries,
                    transfer: pic.colour.transfer_characteristics,
                    depth: 8 + pic.bit_depth_luma_minus8,
                    chroma_idc: pic.chroma_format_idc,
                }
            }
        }
    }
}

fn reads(codec: Codec, aus: &[EncodedFrame]) -> Vec<Read> {
    let mut planner = Planner::new(codec);
    aus.iter().map(|au| planner.read(codec, &au.data)).collect()
}

fn params(codec: Codec, width: u32, height: u32, bitrate_bps: u64) -> OpenParams {
    OpenParams {
        codec,
        format: PixelFormat::Bgrx,
        width,
        height,
        fps: 60,
        bitrate_bps,
        cuda: false,
        bit_depth: 8,
        hdr: false,
        chroma: ChromaFormat::Yuv420,
        cursor_blend: false,
        slices: 1,
        single_reference: false,
        full_range: false,
        min_qp: Default::default(),
    }
}

fn frame(
    width: u32,
    height: u32,
    n: u32,
    format: PixelFormat,
    payload: FramePayload,
) -> CapturedFrame {
    CapturedFrame {
        width,
        height,
        pts_ns: u64::from(n) * 16_666_667,
        format,
        payload,
        cursor: None,
        provenance: Default::default(),
    }
}

/// A moving gradient with a bar, so every frame differs from the last.
fn cpu_frame(width: u32, height: u32, n: u32) -> CapturedFrame {
    let (w, h) = (width as usize, height as usize);
    let mut px = vec![0xFFu8; w * h * 4];
    for (i, p) in px.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % w, i / w);
        p[0] = (x * 255 / w) as u8;
        p[1] = (y * 255 / h) as u8;
        p[2] = if (x + n as usize * 8) % w < w / 8 {
            255
        } else {
            (n * 3) as u8
        };
    }
    frame(width, height, n, PixelFormat::Bgrx, FramePayload::Cpu(px))
}

/// Noise, the same picture scrolled `step` pixels each frame, inverted every 20 frames: detail
/// the rate control cannot meet, and hard cuts.
fn hard_frame(width: u32, height: u32, n: u32, step: usize) -> CapturedFrame {
    let row = width as usize * 4;
    let mut s = 0x9E37_79B9u32;
    let noise: Vec<u8> = (0..row * height as usize)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as u8
        })
        .collect();
    let shift = (n as usize * step * 4) % row;
    let invert = if (n / 20) % 2 == 1 { 0xFF } else { 0 };
    let px = noise
        .chunks(row)
        .flat_map(|r| r[shift..].iter().chain(&r[..shift]).map(|b| b ^ invert))
        .collect();
    frame(width, height, n, PixelFormat::Bgrx, FramePayload::Cpu(px))
}

/// An IOSurface-backed 4:2:0 pixel buffer of `format` (8-bit NV12 or 10-bit P010), as capture
/// hands one over.
fn pixel_frame(width: u32, height: u32, n: u32, format: u32) -> CapturedFrame {
    let (w, h) = (width as usize, height as usize);
    let buffer = new_pixel_buffer(w, h, format).expect("pixel buffer");
    let ten = format == kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange;
    let luma = |i: usize| ((i % w + n as usize * 8) % 256) as u16 / 2 + 40;
    let (y, uv) = if ten {
        let y: Vec<u8> = (0..w * h)
            .flat_map(|i| ((luma(i) << 2) << 6).to_le_bytes())
            .collect();
        (
            y,
            [(512u16 << 6).to_le_bytes(); 2].concat().repeat(w * h / 4),
        )
    } else {
        let y: Vec<u8> = (0..w * h).map(|i| luma(i) as u8).collect();
        (y, vec![128u8; w * h / 2])
    };
    let bpp = if ten { 2 } else { 1 };
    copy_into(&buffer, &[(&y, w * bpp, h), (&uv, w * bpp, h / 2)]).expect("fill");
    let fmt = if ten {
        PixelFormat::P010
    } else {
        PixelFormat::Nv12
    };
    frame(
        width,
        height,
        n,
        fmt,
        FramePayload::PixelBuffer(PixelBufferFrame(buffer)),
    )
}

/// Submit each frame, calling `before(i, enc)` first, and collect every AU in order. A dropped
/// or failed frame fails the test.
fn run(
    enc: &mut VtEncoder,
    frames: impl IntoIterator<Item = CapturedFrame>,
    mut before: impl FnMut(u32, &mut VtEncoder),
) -> Vec<EncodedFrame> {
    let mut aus = Vec::new();
    for (i, f) in frames.into_iter().enumerate() {
        before(i as u32, enc);
        enc.submit(&f).expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            aus.push(au);
        }
    }
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        aus.push(au);
    }
    aus
}

/// The AU carries an HEVC prefix SEI holding the mastering display volume.
fn has_mastering_sei(au: &[u8]) -> bool {
    au.windows(7).any(|w| {
        w == [
            0,
            0,
            0,
            1,
            39 << 1,
            1,
            pf_frame::hdr::SEI_TYPE_MASTERING_DISPLAY_COLOUR_VOLUME as u8,
        ]
    })
}

/// A 4K HDR session uses the hardware HEVC Main 10 path.
fn uhd_hdr() -> OpenParams {
    OpenParams {
        fps: 120,
        bit_depth: 10,
        hdr: true,
        format: PixelFormat::P010,
        ..params(Codec::H265, 3840, 2160, 80_000_000)
    }
}

/// A repeat, and a stamp behind the last one, get the time that has passed; a later stamp is
/// taken as it is.
#[test]
fn a_repeat_is_encoded_at_the_time_that_has_passed() {
    let ms = Duration::from_millis;
    assert_eq!(encode_time(5_000_000, None), 5_000_000);
    let last = Some((5_000_000, ms(16)));
    assert_eq!(encode_time(20_000_000, last), 20_000_000);
    assert_eq!(encode_time(5_000_000, last), 21_000_000);
    assert_eq!(encode_time(1_000_000, last), 21_000_000);
    assert_eq!(encode_time(5_000_000, Some((5_000_000, ms(0)))), 5_000_001);
}

/// Closing a session waits for what it owes, and only so long.
#[test]
fn a_session_that_owes_a_frame_is_not_waited_for_without_end() {
    let shared = Shared::default();
    let t0 = Instant::now();
    assert!(shared.settled(0, SETTLE), "nothing owed");
    assert!(t0.elapsed() < SETTLE);
    assert!(!shared.settled(1, Duration::from_millis(20)), "hung");
    std::thread::scope(|s| {
        s.spawn(|| {
            shared.push(Output {
                seq: 0,
                status: 0,
                dropped: true,
                sample: None,
            })
        });
        assert!(shared.settled(1, Duration::from_secs(5)), "it came back");
    });
    // A polled output still counts as returned.
    assert!(shared.take(Duration::ZERO).is_some());
    assert!(shared.settled(1, Duration::ZERO));
}

/// A busy encoder service is told from a refused profile through the context `open` adds.
#[test]
fn a_busy_service_is_not_a_refusal() {
    let e = |status| Err::<(), _>(os_error("create", status)).context("open");
    for status in [
        kVTVideoEncoderNotAvailableNowErr,
        kVTVideoEncoderMalfunctionErr,
    ] {
        assert!(e(status).unwrap_err().is::<Unavailable>(), "{status}");
    }
    let refused = e(objc2_video_toolbox::kVTPropertyNotSupportedErr).unwrap_err();
    assert!(!refused.is::<Unavailable>());
}

/// Queueing, two frames fit and a lone one is not waited for. Held to one frame, or sync,
/// one fits and each is waited for.
#[test]
fn the_retrieve_mode_sets_room_and_wait() {
    let budget = Duration::from_millis(u64::from(poll_budget_ms(120)));
    assert_eq!(retrieve_bounds(true, false, 1, 120), (2, Duration::ZERO));
    assert_eq!(retrieve_bounds(true, false, 2, 120), (2, budget));
    assert_eq!(retrieve_bounds(true, true, 1, 120), (1, budget));
    assert_eq!(retrieve_bounds(false, false, 1, 120), (1, budget));
}

/// A keyframe starts the HEVC reference repair. A unit it cannot parse goes out as it came,
/// and only the next keyframe starts the repair again.
#[test]
fn a_unit_the_hevc_repair_cannot_parse_goes_out_as_it_came() {
    // An access unit delimiter, and a P slice that names a PPS nobody sent.
    let delimiter = [0, 0, 0, 1, 35 << 1, 1, 0x50];
    let orphan = [0, 0, 0, 1, 1 << 1, 1, 0xd0, 0x80];
    let mut refs = None;
    let mut au = delimiter.to_vec();
    repair_hevc_refs(&mut refs, &mut au, true);
    assert!(refs.is_some());
    assert_eq!(au, delimiter);
    au = orphan.to_vec();
    repair_hevc_refs(&mut refs, &mut au, false);
    assert!(refs.is_none());
    assert_eq!(au, orphan);
    au = delimiter.to_vec();
    repair_hevc_refs(&mut refs, &mut au, false);
    assert!(refs.is_none());
    repair_hevc_refs(&mut refs, &mut au, true);
    assert!(refs.is_some());
}

const CODECS: [Codec; 2] = [Codec::H264, Codec::H265];

#[test]
#[ignore = "needs the media engine"]
fn the_loop_can_hold_a_live_videotoolbox_queue_to_one_frame() {
    let p = uhd_hdr();
    let mut enc = VtEncoder::open(&p).unwrap();
    enc.set_au_wake(Some(Arc::new(|| {})));
    assert!(!enc.pipelined);
    let frame = |n| {
        pixel_frame(
            p.width,
            p.height,
            n,
            kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
        )
    };

    let first = frame(1);
    let second = frame(2);
    assert!(enc.can_submit());
    enc.submit(&first).unwrap();
    assert!(
        !enc.can_submit(),
        "a wake alone must leave one frame in flight"
    );
    assert!(enc.set_pipelined(true));
    assert!(enc.can_submit());
    enc.submit(&second).unwrap();
    assert!(!enc.can_submit());

    enc.hold_to_one(true);
    assert!(enc.pipelined);
    enc.flush().unwrap();
    assert_eq!(enc.poll().unwrap().unwrap().pts_ns, first.pts_ns);
    assert!(!enc.can_submit());
    assert_eq!(enc.poll().unwrap().unwrap().pts_ns, second.pts_ns);
    assert!(enc.can_submit());

    let third = frame(3);
    enc.submit(&third).unwrap();
    assert!(!enc.can_submit());
    enc.hold_to_one(false);
    assert!(enc.can_submit());
    enc.flush().unwrap();
    assert_eq!(enc.poll().unwrap().unwrap().pts_ns, third.pts_ns);
}

#[test]
#[ignore = "needs the media engine"]
fn the_hardware_list_names_h264_and_hevc() {
    let found = hardware_codecs();
    assert!(found.h264 && found.h265, "{found:?}");
}

#[test]
#[ignore = "needs the media engine"]
fn the_first_unit_is_a_keyframe_with_parameter_sets_from_cpu_and_pixel_buffers() {
    for codec in CODECS {
        for pixel in [false, true] {
            let mut enc = VtEncoder::open(&params(codec, 1280, 720, 8_000_000)).unwrap();
            let frames = (0..30).map(|n| {
                if pixel {
                    pixel_frame(
                        1280,
                        720,
                        n,
                        kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                    )
                } else {
                    cpu_frame(1280, 720, n)
                }
            });
            let aus = run(&mut enc, frames, |_, _| {});
            assert_eq!(aus.len(), 30, "{codec:?} pixel={pixel}: one AU per frame");
            let r = reads(codec, &aus);
            assert!(
                aus[0].keyframe && r[0].idr && r[0].params,
                "{codec:?}: {:?}",
                r[0]
            );
            // The HEVC reference repair reads single-slice pictures only, and a decoder told to
            // reorder holds each picture back.
            assert!(
                r.iter().all(|r| r.slices == 1 && r.reorder == 0),
                "{codec:?}: {r:?}"
            );
            for (i, (au, r)) in aus.iter().zip(&r).enumerate().skip(1) {
                assert!(
                    !au.keyframe && !r.idr && !r.params,
                    "{codec:?} AU {i}: {r:?}"
                );
            }
            assert!(
                aus.windows(2).all(|w| w[0].pts_ns < w[1].pts_ns),
                "AUs come back in order with their own times"
            );
        }
    }
}

#[test]
#[ignore = "needs the media engine"]
fn request_keyframe_produces_one_where_asked() {
    for codec in CODECS {
        let mut enc = VtEncoder::open(&params(codec, 1280, 720, 8_000_000)).unwrap();
        let aus = run(
            &mut enc,
            (0..40).map(|n| cpu_frame(1280, 720, n)),
            |i, e| {
                if i == 20 {
                    e.request_keyframe();
                }
            },
        );
        let keys: Vec<usize> = (0..aus.len()).filter(|&i| aus[i].keyframe).collect();
        assert_eq!(keys, [0, 20], "{codec:?}");
        let r = reads(codec, &aus);
        assert!(r[20].idr && r[20].params, "{codec:?}: {:?}", r[20]);
    }
}

/// The one AU `enc` owes, `None` when it dropped the frame.
fn owed(enc: &mut VtEncoder) -> Option<EncodedFrame> {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        match enc.poll() {
            Ok(None) => continue,
            Err(e) if e.is::<FrameDropped>() => return None,
            au => return au.expect("poll"),
        }
    }
    panic!("the frame never came");
}

/// Noise no quality fits into the rate: H.264 drops nothing and sends one keyframe. HEVC loses
/// two frames at most, then goes on in the ordinary mode from a second keyframe.
#[test]
#[ignore = "needs the media engine"]
fn hard_content_costs_two_frames_at_most() {
    for codec in CODECS {
        let mut enc = VtEncoder::open(&params(codec, 1920, 1080, 10_000_000)).unwrap();
        let aus: Vec<EncodedFrame> = (0..120)
            .filter_map(|n| {
                enc.submit(&hard_frame(1920, 1080, n, 16)).expect("submit");
                owed(&mut enc)
            })
            .collect();
        let (dropped, keys) = (120 - aus.len(), aus.iter().filter(|a| a.keyframe).count());
        println!("{codec:?}: {dropped} dropped, {keys} keyframes");
        let rebuilt = usize::from(codec == Codec::H265);
        assert_eq!((dropped, keys), (2 * rebuilt, 1 + rebuilt), "{codec:?}");
        assert!(!enc.caps().supports_rfi, "{codec:?}: the ordinary mode");
    }
}

#[test]
#[ignore = "needs the media engine"]
fn a_bitrate_change_takes_effect_without_a_keyframe() {
    for codec in CODECS {
        let mut enc = VtEncoder::open(&params(codec, 1280, 720, 20_000_000)).unwrap();
        let mut accepted = false;
        // A slow scroll, which both codecs predict, so the rate decides the size.
        let aus = run(
            &mut enc,
            (0..240).map(|n| CapturedFrame {
                pts_ns: u64::from(n) * 16_666_667,
                ..hard_frame(1280, 720, n % 20, 2)
            }),
            |i, e| {
                if i == 120 {
                    accepted = e.reconfigure_bitrate(2_000_000);
                }
            },
        );
        assert!(accepted, "{codec:?}: retarget accepted");
        assert_eq!(enc.applied_bitrate_bps(), Some(2_000_000));
        assert_eq!(aus.iter().filter(|a| a.keyframe).count(), 1, "{codec:?}");
        let mean = |r: std::ops::Range<usize>| {
            aus[r.clone()].iter().map(|a| a.data.len()).sum::<usize>() / r.len()
        };
        let (high, low) = (mean(60..120), mean(180..240));
        println!("{codec:?}: mean AU {high} B at 20 Mb/s, {low} B at 2 Mb/s");
        let budget = 2_000_000 / 8 / 60;
        assert!(
            low <= budget * 21 / 20 && low * 2 < high,
            "{codec:?}: {high} B → {low} B, budget {budget} B"
        );
    }
}

/// A still desktop with a 16×24 pointer at the `n`th step of its path, shown at `pts_ns`.
fn pointer_frame(width: u32, height: u32, n: u32, pts_ns: u64) -> CapturedFrame {
    let (w, h) = (width as usize, height as usize);
    let mut px = vec![0u8; w * h * 4];
    for (i, p) in px.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % w, i / w);
        // Rows of dark "text" on a light window.
        let ink = (y / 12) % 3 != 2 && (x / 7 + y / 12) % 5 != 0 && (x % 7 < 5) && (y % 12 < 9);
        p[..3].fill(if ink { 40 } else { 225 });
    }
    let (px0, py0) = (
        100 + (n as usize * 7) % (w - 200),
        100 + (n as usize * 3) % (h - 200),
    );
    for dy in 0..24 {
        for dx in 0..=(dy * 2 / 3) {
            let edge = dx == 0 || dx == dy * 2 / 3 || dy == 23;
            let i = ((py0 + dy) * w + px0 + dx) * 4;
            px[i..i + 3].fill(if edge { 0 } else { 255 });
        }
    }
    let mut f = frame(width, height, n, PixelFormat::Bgrx, FramePayload::Cpu(px));
    f.pts_ns = pts_ns;
    f
}

/// The QP of each AU's first slice.
fn slice_qps(codec: Codec, aus: &[EncodedFrame]) -> Vec<i32> {
    let mut p = Planner::new(codec);
    aus.iter()
        .map(|a| match &mut p {
            Planner::H264(p) => {
                let plan = p.plan_au(&a.data).expect("H.264 AU plans");
                26 + i32::from(plan.pps.pic_init_qp_minus26)
                    + i32::from(plan.slices[0].header.slice_qp_delta)
            }
            Planner::H265(p) => {
                let plan = p.plan_au(&a.data).expect("HEVC AU plans");
                26 + i32::from(plan.pps.init_qp_minus26) + i32::from(plan.slices[0].header.qp_delta)
            }
        })
        .collect()
}

/// Capture hands over a frame only when the screen changed, one to four 120 Hz slots apart. Five
/// FEC steps, a drop and a rise must not starve that calm stream. HEVC rests at QP 4 at 60 Mbit/s
/// and at QP 20 from 30 to 45, H.264 at its floor; a starved stream sits at 51.
#[test]
#[ignore = "needs the media engine"]
fn bitrate_changes_keep_a_calm_frame_driven_stream_sharp() {
    for codec in CODECS {
        let mut p = params(codec, 1920, 1080, 60_000_000);
        p.fps = 120;
        let mut enc = VtEncoder::open(&p).unwrap();
        let mut pts = 0;
        let frames = (0..240u32).map(|n| {
            pts += [8_333_333, 16_666_667, 33_333_333, 12_500_000][n as usize % 4];
            pointer_frame(1920, 1080, n, pts)
        });
        let aus = run(&mut enc, frames, |i, e| {
            let bps = match i {
                60 | 62 | 64 | 66 | 68 => 60_000_000 + u64::from(i - 58) * 500_000,
                120 => 30_000_000,
                180 => 45_000_000,
                _ => return,
            };
            assert!(e.reconfigure_bitrate(bps));
        });
        let qps = slice_qps(codec, &aus);
        let after = *qps[90..].iter().max().unwrap();
        assert!(
            after <= 26,
            "{codec:?}: QP {after} after the changes: {qps:?}"
        );
    }
}

/// YUV pixel buffers keep their own range; BGRA comes out studio whatever the session asks,
/// which `resolve/macos.rs` reports as `rgb_full_range`.
#[test]
#[ignore = "needs the media engine"]
fn the_stream_signals_the_buffer_range_and_session_colour() {
    for codec in CODECS {
        for (format, full) in [
            (kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, false),
            (kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, true),
        ] {
            let mut enc = VtEncoder::open(&params(codec, 640, 360, 4_000_000)).unwrap();
            let aus = run(
                &mut enc,
                (0..3).map(|n| pixel_frame(640, 360, n, format)),
                |_, _| {},
            );
            let r = reads(codec, &aus)[0];
            assert_eq!(
                (r.full_range, r.primaries, r.transfer),
                (full, 1, 1),
                "{codec:?}"
            );
        }
        for full_range in [false, true] {
            let p = OpenParams {
                full_range,
                ..params(codec, 640, 360, 4_000_000)
            };
            let mut enc = VtEncoder::open(&p).unwrap();
            let aus = run(&mut enc, (0..3).map(|n| cpu_frame(640, 360, n)), |_, _| {});
            assert!(
                !reads(codec, &aus)[0].full_range,
                "{codec:?} BGRA asked full={full_range}"
            );
        }
    }
}

/// One dropped frame costs that frame alone, and a dropped keyframe is made again. After a
/// second drop within a second the encoder goes on in the ordinary mode, where that is a failure.
#[test]
#[ignore = "needs the media engine"]
fn one_dropped_frame_is_forgiven() {
    let mut enc = VtEncoder::open(&params(Codec::H265, 640, 360, 4_000_000)).unwrap();
    // The frame is encoded; its output is replaced by a drop.
    let drop_one = |enc: &mut VtEncoder, n: u32| {
        enc.submit(&cpu_frame(640, 360, n)).expect("submit");
        let mut out = (enc.session.shared.take(Duration::from_secs(3))).expect("an output");
        (out.dropped, out.sample) = (true, None);
        enc.session.shared.push(out);
        enc.poll().err().expect("dropped")
    };
    assert!(drop_one(&mut enc, 0).is::<FrameDropped>());
    assert!(enc.force_kf, "the keyframe is owed again");
    let aus = run(&mut enc, (1..62).map(|n| cpu_frame(640, 360, n)), |_, _| {});
    let keys = aus.iter().enumerate().filter(|(_, a)| a.keyframe);
    assert_eq!(keys.map(|(i, _)| i).collect::<Vec<_>>(), [0]);
    assert!(drop_one(&mut enc, 62).is::<FrameDropped>());
    assert!(!enc.force_kf, "nothing refers to a dropped frame");
    run(&mut enc, [cpu_frame(640, 360, 63)], |_, _| {});
    assert!(enc.caps().supports_rfi);
    assert!(drop_one(&mut enc, 64).is::<FrameDropped>());
    assert!(run(&mut enc, [cpu_frame(640, 360, 65)], |_, _| {})[0].keyframe);
    assert!(!enc.caps().supports_rfi, "the ordinary mode");
    assert!(drop_one(&mut enc, 66).is::<FrameDropped>());
    assert!(!drop_one(&mut enc, 67).is::<FrameDropped>());
    assert!(enc.force_kf);
}

/// A 10-bit HDR session over P010 buffers: Main 10, BT.2020 PQ, and the mastering volume on
/// each keyframe once the capturer hands one over.
#[test]
#[ignore = "needs the media engine"]
fn a_ten_bit_hdr_session_signals_pq_and_carries_the_mastering_volume() {
    assert_eq!(
        opens(Codec::H265, true, ChromaFormat::Yuv420),
        Some(true),
        "Main 10 opens"
    );
    let p = OpenParams {
        bit_depth: 10,
        hdr: true,
        format: PixelFormat::P010,
        ..params(Codec::H265, 1280, 720, 8_000_000)
    };
    let mut enc = VtEncoder::open(&p).unwrap();
    let frames = (0..30).map(|n| {
        pixel_frame(
            1280,
            720,
            n,
            kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
        )
    });
    let aus = run(&mut enc, frames, |i, e| {
        if i == 10 {
            e.set_hdr_meta(Some(pf_frame::hdr::generic_hdr10()));
            e.request_keyframe();
        }
    });
    let r = reads(Codec::H265, &aus);
    assert_eq!(
        (r[0].depth, r[0].primaries, r[0].transfer, r[0].chroma_idc),
        (10, 9, 16, 1)
    );
    assert!(
        !has_mastering_sei(&aus[0].data),
        "no volume before the capturer names one"
    );
    assert!(aus[10].keyframe && has_mastering_sei(&aus[10].data));
    assert!(
        !has_mastering_sei(&aus[11].data),
        "the volume rides keyframes only"
    );
}

/// VideoToolbox's decoder hands its picture to the `*mut` behind `slot`, retained.
unsafe extern "C-unwind" fn on_decoded(
    slot: *mut c_void,
    _: *mut c_void,
    status: i32,
    _: VTDecodeInfoFlags,
    image: *mut CVPixelBuffer,
    _: CMTime,
    _: CMTime,
) {
    assert_eq!(status, 0, "decode");
    let image = NonNull::new(image).expect("a decoded picture");
    // SAFETY: `image` is live for the callback; `slot` is the caller's `Option`, borrowed until
    // the synchronous decode returns.
    unsafe { *slot.cast() = Some(CFRetained::retain(image)) };
}

/// The `[Y, Cb, Cr]` codes at pixel `(x, y)` of the first unit `enc` makes of `f`, decoded into
/// studio-range 4:2:0 at the session's depth.
fn decoded(enc: &mut VtEncoder, f: &CapturedFrame, (x, y): (usize, usize)) -> [u16; 3] {
    enc.submit(f).expect("submit");
    let out = enc.session.shared.take(Duration::from_secs(3));
    enc.pending.clear();
    let sample = out.and_then(|o| o.sample).expect("a sample").0;
    let mut image: Option<CFRetained<CVPixelBuffer>> = None;
    let mut vt: *mut VTDecompressionSession = ptr::null_mut();
    let ten = enc.cfg.ten_bit;
    let layout = if ten {
        kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
    } else {
        kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
    };
    // SAFETY: a synchronous decode of a complete sample: the callback writes `image` before
    // `decode_frame` returns. The buffer stays locked across the reads, each inside its plane.
    unsafe {
        let format = sample.format_description().expect("a format");
        let callback = VTDecompressionOutputCallbackRecord {
            decompressionOutputCallback: Some(on_decoded),
            decompressionOutputRefCon: (&raw mut image).cast(),
        };
        let attrs = CFDictionary::<CFString, CFNumber>::from_slices(
            &[kCVPixelBufferPixelFormatTypeKey],
            &[&number(i64::from(layout))],
        );
        let made = VTDecompressionSession::create(
            None,
            &format,
            None,
            Some(attrs.as_opaque()),
            &callback,
            NonNull::from(&mut vt),
        );
        assert_eq!(made, 0, "open a decoder");
        let vt = CFRetained::from_raw(NonNull::new(vt).unwrap());
        let status = vt.decode_frame(
            &sample,
            VTDecodeFrameFlags(0),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        assert_eq!(status, 0, "decode");
        vt.invalidate();
        let image = image.expect("the decode was synchronous");
        CVPixelBufferLockBaseAddress(&image, CVPixelBufferLockFlags::ReadOnly);
        // Little-endian: an 8-bit code is the low byte of the two read.
        let code = |plane: usize, column: usize, row: usize| {
            let base = CVPixelBufferGetBaseAddressOfPlane(&image, plane).cast::<u8>();
            let row = base.add(row * CVPixelBufferGetBytesPerRowOfPlane(&image, plane));
            let at = row.add(if ten { column * 2 } else { column });
            let raw = at.cast::<u16>().read_unaligned();
            if ten {
                raw >> 6
            } else {
                raw & 0xFF
            }
        };
        let at = x / 2 * 2;
        let codes = [code(0, x, y), code(1, at, y / 2), code(1, at + 1, y / 2)];
        CVPixelBufferUnlockBaseAddress(&image, CVPixelBufferLockFlags::ReadOnly);
        codes
    }
}

fn assert_codes(got: [u16; 3], want: [u16; 3], what: &str) {
    let close = got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 2);
    assert!(close, "{what}: {got:?}, want {want:?}");
}

/// A mid grey keeps its code through a BGRA buffer, whatever curve capture tagged it with.
#[test]
#[ignore = "needs the media engine"]
fn an_srgb_tag_leaves_the_desktop_codes_alone() {
    let (w, h) = (640usize, 360usize);
    let want = [16 + (219 * 119 + 127) / 255, 128, 128];
    for srgb in [false, true] {
        let buffer = new_pixel_buffer(w, h, kCVPixelFormatType_32BGRA).unwrap();
        let px = [119, 119, 119, 255].repeat(w * h);
        copy_into(&buffer, &[(&px, w * 4, h)]).unwrap();
        if srgb {
            // SAFETY: a live buffer; static keys and values.
            unsafe {
                for (key, value) in [
                    (
                        kCVImageBufferColorPrimariesKey,
                        kCVImageBufferColorPrimaries_ITU_R_709_2,
                    ),
                    (
                        kCVImageBufferTransferFunctionKey,
                        kCVImageBufferTransferFunction_sRGB,
                    ),
                ] {
                    buffer.set_attachment(key, value, CVAttachmentMode::ShouldPropagate);
                }
            }
        }
        let payload = FramePayload::PixelBuffer(PixelBufferFrame(buffer));
        let f = frame(w as u32, h as u32, 0, PixelFormat::Bgra, payload);
        let mut enc = VtEncoder::open(&params(Codec::H265, 640, 360, 20_000_000)).unwrap();
        let got = decoded(&mut enc, &f, (320, 180));
        assert_codes(got, want, &format!("tagged sRGB: {srgb}"));
    }
}

/// ScreenCaptureKit writes 10-bit SDR in BT.601 and the session signals BT.709: a red capture
/// tagged as `tag_bt601` tags it decodes to BT.709's red.
#[test]
#[ignore = "needs the media engine"]
fn a_ten_bit_sdr_capture_is_converted_to_bt709() {
    let (w, h) = (640usize, 360usize);
    let format = kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange;
    let buffer = new_pixel_buffer(w, h, format).unwrap();
    let codes = |codes: &[u16], n: usize| {
        let bytes: Vec<u8> = codes.iter().flat_map(|c| (c << 6).to_le_bytes()).collect();
        bytes.repeat(n)
    };
    let (y, cbcr) = (codes(&[326], w * h), codes(&[361, 960], w * h / 4));
    copy_into(&buffer, &[(&y, w * 2, h), (&cbcr, w * 2, h / 2)]).unwrap();
    // SAFETY: a live buffer; static keys and values.
    unsafe {
        for (key, value) in [
            (
                kCVImageBufferYCbCrMatrixKey,
                kCVImageBufferYCbCrMatrix_ITU_R_601_4,
            ),
            (
                kCVImageBufferColorPrimariesKey,
                kCVImageBufferColorPrimaries_ITU_R_709_2,
            ),
            (
                kCVImageBufferTransferFunctionKey,
                kCVImageBufferTransferFunction_ITU_R_709_2,
            ),
        ] {
            buffer.set_attachment(key, value, CVAttachmentMode::ShouldPropagate);
        }
    }
    let payload = FramePayload::PixelBuffer(PixelBufferFrame(buffer));
    let f = frame(w as u32, h as u32, 0, PixelFormat::P010, payload);
    let p = OpenParams {
        bit_depth: 10,
        format: PixelFormat::P010,
        ..params(Codec::H265, 640, 360, 20_000_000)
    };
    let mut enc = VtEncoder::open(&p).unwrap();
    let got = decoded(&mut enc, &f, (320, 180));
    assert_codes(got, [250, 409, 960], "red");
}

/// A 10-bit SDR session over P010 buffers is Main 10 under BT.709, as the handshake labels it.
#[test]
#[ignore = "needs the media engine"]
fn a_ten_bit_sdr_session_signals_bt709_main_10() {
    let p = OpenParams {
        bit_depth: 10,
        format: PixelFormat::P010,
        ..params(Codec::H265, 640, 360, 4_000_000)
    };
    let mut enc = VtEncoder::open(&p).unwrap();
    let frames = (0..3).map(|n| {
        pixel_frame(
            640,
            360,
            n,
            kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
        )
    });
    let r = reads(Codec::H265, &run(&mut enc, frames, |_, _| {}))[0];
    assert_eq!(
        (r.depth, r.primaries, r.transfer, r.full_range),
        (10, 1, 1, false)
    );
}

/// The 4:4:4 answer is VideoToolbox's: when the profile opens, the stream is 4:4:4 from BGRA.
#[test]
#[ignore = "needs the media engine"]
fn four_four_four_follows_what_videotoolbox_opens() {
    let p = OpenParams {
        chroma: ChromaFormat::Yuv444,
        ..params(Codec::H265, 1280, 720, 8_000_000)
    };
    let offered = opens(Codec::H265, false, ChromaFormat::Yuv444).expect("the service answers");
    println!(
        "HEVC 4:4:4 opens: {offered}, 10-bit 4:4:4: {:?}",
        opens(Codec::H265, true, ChromaFormat::Yuv444)
    );
    let Ok(mut enc) = VtEncoder::open(&p) else {
        assert!(!offered, "the probe and the open agree");
        return;
    };
    assert!(offered, "the probe and the open agree");
    assert!(enc.caps().chroma_444);
    let aus = run(
        &mut enc,
        (0..10).map(|n| cpu_frame(1280, 720, n)),
        |_, _| {},
    );
    assert_eq!(reads(Codec::H265, &aus)[0].chroma_idc, 3);
}

/// Hardware HEVC preserves the actual 10-bit 4:4:4 input, including PQ signalling.
#[test]
#[ignore = "needs the media engine"]
fn hdr_444_encodes_10bit_pq() {
    for (width, height, fps) in [(1280, 720, 60), (3840, 2160, 120)] {
        let p = OpenParams {
            bit_depth: 10,
            hdr: true,
            chroma: ChromaFormat::Yuv444,
            format: PixelFormat::P410,
            fps,
            ..params(Codec::H265, width, height, 40_000_000)
        };
        let mut enc = VtEncoder::open(&p).unwrap();
        let (w, h) = (width as usize, height as usize);
        let buffer = new_pixel_buffer(w, h, u32::from_be_bytes(*b"x444")).unwrap();
        let y = [512u16 << 6].map(u16::to_le_bytes).concat().repeat(w * h);
        let uv = [512u16 << 6, 600u16 << 6]
            .map(u16::to_le_bytes)
            .concat()
            .repeat(w * h);
        copy_into(&buffer, &[(&y, w * 2, h), (&uv, w * 4, h)]).unwrap();
        let frames = (0..5).map(|n| {
            let mut f = frame(
                width,
                height,
                n,
                PixelFormat::P410,
                FramePayload::PixelBuffer(PixelBufferFrame(buffer.clone())),
            );
            f.pts_ns = u64::from(n) * 1_000_000_000 / u64::from(fps);
            f
        });
        let aus = run(&mut enc, frames, |_, _| {});
        let r = reads(Codec::H265, &aus);
        println!("{width}x{height}@{fps} actual HDR 4:4:4: {:?}", r[0]);
        assert_eq!(
            (r[0].depth, r[0].primaries, r[0].transfer, r[0].chroma_idc),
            (10, 9, 16, 3)
        );
    }
}

#[test]
#[ignore = "needs the media engine"]
fn a_larger_picture_is_scaled_to_the_session_size() {
    // A 5120x1440 head fitted into a 1080p client.
    let (w, h) = (1920, 540);
    let mut enc = VtEncoder::open(&params(Codec::H265, w, h, 8_000_000)).expect("open");
    assert!(enc.caps().downscales_input);
    let frames = (0..4).map(|n| {
        pixel_frame(
            5120,
            1440,
            n,
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
        )
    });
    let aus = run(&mut enc, frames, |_, _| {});
    assert_eq!(aus.len(), 4);
    let pic = H265Planner::default()
        .plan_au(&aus[0].data)
        .expect("HEVC AU plans")
        .picture;
    assert_eq!(pic.coded_width, w);
    assert!(
        (h..h + 16).contains(&pic.coded_height),
        "coded height {}",
        pic.coded_height
    );
}

/// H.264 through the client's planner: one AU in, one picture out. At 1440p and 200 fps the
/// level's DPB holds 12 or more pictures, which a decoder fills before output when the SPS states
/// no reorder bound. The POC grows in decode order, so the stated bound of 0 is true.
#[test]
#[ignore = "needs the media engine"]
fn h264_at_1440p_200_fps_shows_each_picture_in_its_own_au() {
    let (w, h) = (2560, 1440);
    let p = OpenParams {
        fps: 200,
        ..params(Codec::H264, w, h, 40_000_000)
    };
    let mut enc = VtEncoder::open(&p).unwrap();
    let format = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
    let aus = run(
        &mut enc,
        (0..40).map(|n| pixel_frame(w, h, n, format)),
        |_, _| {},
    );
    assert_eq!(aus.len(), 40);
    let mut planner = H264Planner::default();
    let (mut stored, mut lags, mut last_poc) = (Vec::new(), Vec::new(), None);
    let mut unstated = 0;
    for au in &aus {
        let plan = planner.plan_au(&au.data).expect("H.264 AU plans");
        let vui = &plan.sps.vui_parameters;
        if stored.is_empty() {
            println!(
                "sps: level={:?} poc_type={} refs={} restriction={} reorder={} dpb={}",
                plan.sps.level_idc,
                plan.sps.pic_order_cnt_type,
                plan.sps.max_num_ref_frames,
                vui.bitstream_restriction_flag,
                vui.max_num_reorder_frames,
                vui.max_dec_frame_buffering,
            );
        }
        unstated +=
            usize::from(!(vui.bitstream_restriction_flag && vui.max_num_reorder_frames == 0));
        let poc = plan.picture.pic_order_cnt;
        assert!(
            plan.picture.is_idr || last_poc < Some(poc),
            "POC {poc} after {last_poc:?}"
        );
        last_poc = Some(poc);
        stored.push(plan.dpb.stored.expect("stored"));
        for shown in &plan.dpb.outputs {
            let decoded_at = stored.iter().position(|id| id == shown).expect("known");
            lags.push(stored.len() - 1 - decoded_at);
        }
    }
    assert_eq!(lags, vec![0; aus.len()]);
    assert_eq!(unstated, 0, "AUs whose SPS states no zero reorder bound");
}

/// With pipelined retrieve, a lone frame rings the wake without waiting, through a reset too.
/// Replacing the wake preserves the retrieve mode; clearing it returns to sync retrieve.
#[test]
#[ignore = "needs the media engine"]
fn each_output_rings_the_wake_across_a_reset() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let rings = Arc::new(AtomicU32::new(0));
    let r = rings.clone();
    let (w, h) = (3840, 2160);
    let format = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
    let mut enc = VtEncoder::open(&params(Codec::H265, w, h, 40_000_000)).unwrap();
    enc.set_au_wake(Some(Arc::new(move || {
        r.fetch_add(1, Ordering::SeqCst);
    })));
    assert!(enc.set_pipelined(true));
    for round in 1..=2 {
        let f = pixel_frame(w, h, round, format);
        enc.submit(&f).unwrap();
        let t = Instant::now();
        let early = enc.poll().unwrap();
        assert!(
            t.elapsed() < Duration::from_millis(5),
            "a lone frame is waited for"
        );
        while rings.load(Ordering::SeqCst) < round {
            assert!(
                t.elapsed() < Duration::from_secs(1),
                "round {round}: no ring"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let au = early.or_else(|| enc.poll().unwrap()).expect("the rung AU");
        assert!(au.keyframe, "round {round}");
        assert!(enc.reset());
    }
    assert!(!enc.set_pipelined(false));
    enc.set_au_wake(Some(Arc::new(|| {})));
    assert!(
        !enc.pipelined,
        "replacing the wake enabled pipelined retrieve"
    );
    enc.submit(&pixel_frame(w, h, 3, format)).unwrap();
    assert!(enc.poll().unwrap().is_some(), "wound back, poll waits");
    assert!(enc.set_pipelined(true));
    enc.set_au_wake(Some(Arc::new(|| {})));
    assert!(
        enc.pipelined,
        "replacing the wake disabled pipelined retrieve"
    );
    enc.hold_to_one(true);
    enc.set_au_wake(None);
    assert!(!enc.pipelined);
    assert!(!enc.held_to_one);
}

/// Encode time per frame, submit to AU, one frame in flight at 60 Hz, pixel buffers prepared
/// ahead.
#[test]
#[ignore = "needs the media engine; prints timings"]
fn encode_time_per_frame() {
    for codec in CODECS {
        for (w, h, bps) in [(1920u32, 1080u32, 30_000_000u64), (3840, 2160, 80_000_000)] {
            let mut enc = VtEncoder::open(&params(codec, w, h, bps)).unwrap();
            let format = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
            let frames: Vec<CFRetained<CVPixelBuffer>> = (0..8)
                .map(|n| match pixel_frame(w, h, n, format).payload {
                    FramePayload::PixelBuffer(b) => b.0,
                    _ => unreachable!(),
                })
                .collect();
            let mut times = Vec::new();
            for i in 0..300u32 {
                let b = frames[i as usize % frames.len()].clone();
                let f = frame(
                    w,
                    h,
                    i,
                    PixelFormat::Nv12,
                    FramePayload::PixelBuffer(PixelBufferFrame(b)),
                );
                let t = Instant::now();
                enc.submit(&f).unwrap();
                while enc.poll().unwrap().is_none() {}
                times.push(t.elapsed().as_micros() as u64);
                std::thread::sleep(Duration::from_micros(16_667).saturating_sub(t.elapsed()));
            }
            times.drain(..30);
            times.sort_unstable();
            let p = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
            println!(
                "{codec:?} {w}x{h}@60: encode p50 {} µs, p95 {} µs, max {} µs",
                p(0.5),
                p(0.95),
                times[times.len() - 1]
            );
        }
    }
}

/// What one 4K HDR frame takes in sync retrieve against its frame interval, and what the
/// queue delivers at its own pace: HEVC Main 10 from pixel buffers, a ramp at 80 Mbit/s and
/// noise at 40 Mbit/s. A game sits between.
#[test]
#[ignore = "needs the media engine; prints timings"]
fn hdr_frames_against_the_frame_interval() {
    let ten = kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange;
    let (w, h) = (3840usize, 2160usize);
    for fps in [120u32, 240] {
        for (noise, bitrate_bps) in [(false, 80_000_000u64), (true, 40_000_000)] {
            let buffers: Vec<CFRetained<CVPixelBuffer>> = (0..4u32)
                .map(|n| {
                    let FramePayload::PixelBuffer(b) = pixel_frame(3840, 2160, n, ten).payload
                    else {
                        unreachable!()
                    };
                    if noise {
                        let mut s = 0x9E37_79B9u32 ^ n;
                        let mut plane = |len: usize| -> Vec<u8> {
                            (0..len)
                                .flat_map(|_| {
                                    s ^= s << 13;
                                    s ^= s >> 17;
                                    s ^= s << 5;
                                    ((s as u16) & 0xFFC0).to_le_bytes()
                                })
                                .collect()
                        };
                        let (y, uv) = (plane(w * h), plane(w * h / 2));
                        copy_into(&b.0, &[(&y, w * 2, h), (&uv, w * 2, h / 2)]).expect("fill");
                    }
                    b.0
                })
                .collect();
            let mut enc = VtEncoder::open(&OpenParams {
                fps,
                bitrate_bps,
                ..uhd_hdr()
            })
            .unwrap();
            let interval = Duration::from_micros(1_000_000 / u64::from(fps));
            let mut times = Vec::new();
            for i in 0..230u32 {
                let b = buffers[i as usize % buffers.len()].clone();
                let payload = FramePayload::PixelBuffer(PixelBufferFrame(b));
                let mut f = frame(3840, 2160, i, PixelFormat::P010, payload);
                f.pts_ns = u64::from(i) * 1_000_000_000 / u64::from(fps);
                let t = Instant::now();
                enc.submit(&f).unwrap();
                owed(&mut enc);
                times.push(t.elapsed());
                std::thread::sleep(interval.saturating_sub(t.elapsed()));
            }
            times.drain(..30);
            let late = times.iter().filter(|t| **t > interval).count();
            times.sort_unstable();
            let p = |q: f64| times[((times.len() - 1) as f64 * q) as usize].as_micros();
            // The queue's own pace: a frame goes in whenever one fits.
            enc.set_au_wake(Some(Arc::new(|| {})));
            assert!(enc.set_pipelined(true));
            let (mut sent, mut out, began) = (0u32, 0u32, Instant::now());
            while out < 200 {
                if sent < 200 && enc.can_submit() {
                    let b = buffers[sent as usize % buffers.len()].clone();
                    let payload = FramePayload::PixelBuffer(PixelBufferFrame(b));
                    let mut f = frame(3840, 2160, 230 + sent, PixelFormat::P010, payload);
                    f.pts_ns = u64::from(230 + sent) * 1_000_000_000 / u64::from(fps);
                    enc.submit(&f).unwrap();
                    sent += 1;
                }
                out += u32::from(enc.poll().unwrap().is_some());
            }
            let queued_fps = 200.0 / began.elapsed().as_secs_f64();
            let content = if noise {
                "noise 40 Mbit/s"
            } else {
                "ramp 80 Mbit/s"
            };
            println!(
                "4K HDR @{fps} {content}: p50 {} µs, p90 {} µs of {} µs; {late} of {} past it; \
                 one frame at a time {:.0} fps, queued {queued_fps:.0} fps",
                p(0.5),
                p(0.9),
                interval.as_micros(),
                times.len(),
                1e6 / p(0.5) as f64,
            );
        }
    }
}

/// A low-delay HEVC picture at the 11-bit POC wrap must keep only available references.
#[test]
#[ignore = "needs the media engine"]
fn hevc_reference_sets_stay_clean_across_poc_wraps() {
    for (width, height, count) in [(640, 360, 4100), (3840, 2160, 2054)] {
        let fps = 120;
        let p = OpenParams {
            bit_depth: 10,
            hdr: true,
            format: PixelFormat::P010,
            fps,
            ..params(Codec::H265, width, height, 80_000_000)
        };
        let mut enc = VtEncoder::open(&p).unwrap();
        let buffers: Vec<_> = (0..4)
            .map(|n| {
                let f = pixel_frame(
                    width,
                    height,
                    n,
                    kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
                );
                let FramePayload::PixelBuffer(buffer) = f.payload else {
                    unreachable!()
                };
                buffer
            })
            .collect();
        let frames = (0..count).map(|n| {
            let mut f = frame(
                width,
                height,
                n,
                PixelFormat::P010,
                FramePayload::PixelBuffer(PixelBufferFrame(buffers[n as usize % 4].0.clone())),
            );
            f.pts_ns = u64::from(n) * 1_000_000_000 / u64::from(fps);
            f
        });
        let aus = run(&mut enc, frames, |_, _| {});
        assert_eq!(aus.len(), count as usize);
        let mut planner = H265Planner::new();
        for (i, au) in aus.iter().enumerate() {
            let plan = planner.plan_au(&au.data).unwrap();
            assert!(
                plan.warnings.is_empty(),
                "{width}x{height} POC {i}: {:?}",
                plan.warnings
            );
            assert!(plan.picture.references_clean);
            assert_eq!(plan.picture.pic_order_cnt, i as i32);
            assert_eq!(plan.picture.is_idr, i == 0);
        }
    }
}

/// Frames between a frame leaving and the host reading its confirmation.
const LAG: u32 = 3;

/// `count` frames of `make` through `enc`, to a client that loses `lost` and reports it, with the
/// `[keyframe, anchor]` marks of each. The client confirms each frame it decodes clean.
fn run_with_loss(
    enc: &mut VtEncoder,
    count: u32,
    lost: std::ops::Range<u32>,
    make: impl Fn(u32) -> CapturedFrame,
) -> (Vec<EncodedFrame>, bool) {
    let (mut aus, mut clean) = (Vec::<EncodedFrame>::new(), Vec::<i64>::new());
    let mut repaired = false;
    for n in 0..count {
        let seen = i64::from(n) - i64::from(LAG);
        let acked = clean.iter().rev().find(|&&w| w <= seen).map(|&last| Acked {
            last,
            mask: (0..16).fold(0, |m, i| {
                m | u16::from(clean.contains(&(last - 1 - i))) << i
            }),
        });
        enc.note_confirmed(acked);
        if n == lost.end + LAG {
            repaired = enc.invalidate_ref_frames(lost.start.into(), i64::from(lost.end) - 1);
        }
        enc.submit_indexed(&make(n), n).expect("submit");
        let au = owed(enc).expect("an AU");
        let follows = clean.last() == Some(&(i64::from(n) - 1));
        if !lost.contains(&n) && (au.keyframe || au.recovery_anchor || follows) {
            clean.push(n.into());
        }
        aus.push(au);
    }
    (aus, repaired)
}

/// After a loss one frame refers to a picture the client confirmed, and it and every later one
/// decode without the lost frames, at each depth and chroma. No keyframe is sent.
#[test]
#[ignore = "needs the media engine"]
fn a_loss_is_repaired_from_a_confirmed_picture() {
    for (ten, chroma) in [
        (false, ChromaFormat::Yuv420),
        (true, ChromaFormat::Yuv420),
        (false, ChromaFormat::Yuv444),
        (true, ChromaFormat::Yuv444),
    ] {
        let what = format!("ten={ten} {chroma:?}");
        let mut enc = VtEncoder::open(&OpenParams {
            bit_depth: if ten { 10 } else { 8 },
            hdr: ten,
            chroma,
            ..params(Codec::H265, 1920, 1080, 20_000_000)
        })
        .unwrap();
        assert!(enc.caps().supports_rfi, "{what}");
        assert!(
            !enc.invalidate_ref_frames(0, 0),
            "{what}: nothing confirmed"
        );
        let lost = 30..33;
        let (aus, repaired) =
            run_with_loss(&mut enc, 60, lost.clone(), |n| cpu_frame(1920, 1080, n));
        assert!(repaired, "{what}");
        let chroma_idc = if chroma.is_444() { 3 } else { 1 };
        assert_eq!(reads(Codec::H265, &aus)[0].chroma_idc, chroma_idc, "{what}");
        let at = |mark: fn(&EncodedFrame) -> bool| -> Vec<usize> {
            (0..aus.len()).filter(|&i| mark(&aus[i])).collect()
        };
        assert_eq!(at(|a| a.keyframe), [0], "{what}");
        assert_eq!(at(|a| a.recovery_anchor), [36], "{what}");
        println!(
            "{what}: anchor {} B, keyframe {} B",
            aus[36].data.len(),
            aus[0].data.len()
        );
        let mut client = H265Planner::new();
        for (n, au) in aus.iter().enumerate() {
            if lost.contains(&(n as u32)) {
                continue;
            }
            let plan = client.plan_au(&au.data).unwrap();
            let broken = (33..36).contains(&n);
            assert_eq!(plan.picture.references_clean, !broken, "{what}: frame {n}");
        }
    }
}

/// A keyframe starts the confirmations over: a loss after it is repaired from a later picture. A
/// client that confirms nothing gets no repair, and nor does an H.264 session.
#[test]
#[ignore = "needs the media engine"]
fn a_keyframe_starts_the_confirmations_over() {
    let p = params(Codec::H265, 1280, 720, 10_000_000);
    let mut enc = VtEncoder::open(&p).unwrap();
    let make = |n| cpu_frame(1280, 720, n);
    let (aus, _) = run_with_loss(&mut enc, 20, 20..20, make);
    assert!(enc.confirmed.ask_refresh());
    enc.request_keyframe();
    let submit = |enc: &mut VtEncoder, n: u32| {
        enc.submit_indexed(&make(n), n).expect("submit");
        owed(enc).expect("an AU")
    };
    assert_eq!(aus.iter().filter(|a| a.keyframe).count(), 1);
    assert!(submit(&mut enc, 20).keyframe);
    assert!(!submit(&mut enc, 21).keyframe, "the ask before it is gone");
    assert!(
        !enc.invalidate_ref_frames(21, 21),
        "the keyframe is not confirmed"
    );
    enc.note_confirmed(Some(Acked { last: 20, mask: 0 }));
    for n in 22..26 {
        assert!(!submit(&mut enc, n).keyframe);
    }
    assert!(enc.invalidate_ref_frames(21, 21));
    let anchor = submit(&mut enc, 26);
    assert!(anchor.recovery_anchor && !anchor.keyframe);

    let h264 = VtEncoder::open(&params(Codec::H264, 1280, 720, 10_000_000)).unwrap();
    assert!(!h264.caps().supports_rfi);
}

/// Low latency encodes one frame at a time, so a session the host queues frames for leaves it
/// once it owes none, on a keyframe, and stays in the ordinary mode.
#[test]
#[ignore = "needs the media engine"]
fn a_queue_ends_low_latency() {
    let mut enc = VtEncoder::open(&params(Codec::H265, 1280, 720, 10_000_000)).unwrap();
    enc.set_au_wake(Some(Arc::new(|| {})));
    enc.submit(&cpu_frame(1280, 720, 0)).expect("submit");
    assert!(enc.set_pipelined(true));
    assert!(!enc.can_submit(), "one frame is owed");
    assert!(owed(&mut enc).expect("an AU").keyframe);
    assert!(enc.can_submit() && enc.caps().supports_rfi);
    enc.submit(&cpu_frame(1280, 720, 1)).expect("submit");
    assert!(enc.can_submit() && !enc.caps().supports_rfi);
    assert!(owed(&mut enc).expect("an AU").keyframe);
    assert!(!enc.set_pipelined(false) && !enc.leaves_low_latency());
    enc.submit(&cpu_frame(1280, 720, 2)).expect("submit");
    assert!(!owed(&mut enc).expect("an AU").keyframe);
}

/// An ordinary HEVC session holds every slice at the minimum QP it took. Auto has one for 10-bit
/// SDR, one for HDR and none in 8-bit. A low-latency session ignores it until it becomes ordinary.
/// H.264 holds [`H264_MIN_QP`] whatever was asked, or a higher number.
#[test]
#[ignore = "needs the media engine"]
fn a_minimum_qp_reaches_an_ordinary_session_alone() {
    use crate::MinQp;
    let coded = |enc: &mut VtEncoder| {
        let ten_bit = enc.cfg.ten_bit;
        let frames = (0..12).map(|n| match ten_bit {
            true => pixel_frame(
                1280,
                720,
                n,
                kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
            ),
            false => cpu_frame(1280, 720, n),
        });
        run(enc, frames, |_, _| {})
    };
    let finest = |codec, aus: &[EncodedFrame]| slice_qps(codec, aus).into_iter().min().unwrap();
    for (codec, bit_depth, hdr, least) in [
        (Codec::H264, 8, false, H264_MIN_QP),
        (Codec::H265, 8, false, 0),
        (Codec::H265, 10, false, 10),
        (Codec::H265, 10, true, 6),
    ] {
        let opened = |min_qp, low| {
            let mut p = params(codec, 1280, 720, 200_000_000);
            p.min_qp = min_qp;
            if bit_depth == 10 {
                (p.bit_depth, p.hdr, p.format) = (10, hdr, PixelFormat::P010);
            }
            let mut enc = VtEncoder::open(&p).unwrap();
            enc.cfg.low_latency &= low;
            assert!(enc.reset());
            enc
        };
        let ordinary = |min_qp| {
            let mut enc = opened(min_qp, false);
            (enc.session.min_qp, finest(codec, &coded(&mut enc)))
        };
        let [(took_none, off), (took, auto), (took_24, at_24)] =
            [MinQp::Off, MinQp::Auto, MinQp::At(24)].map(ordinary);
        let what = format!("{codec:?} {bit_depth}-bit, HDR {hdr}");
        println!("{what}, ordinary: off {off}, auto {auto}, 24 {at_24}");
        assert_eq!((took, took_24), (least, 24), "{what}");
        assert!(at_24 >= 24, "{what}");
        if codec == Codec::H264 || least == 0 {
            assert_eq!((took_none, off), (least, auto), "{what}");
        } else {
            assert!(took_none == 0 && off < auto, "{what}");
        }
        if least > 0 {
            assert_eq!(auto, i32::from(least), "{what}");
        }
    }
    let low = |min_qp| {
        let p = OpenParams {
            min_qp,
            ..params(Codec::H265, 1280, 720, 200_000_000)
        };
        let mut enc = VtEncoder::open(&p).unwrap();
        assert!(
            enc.session.low_latency,
            "this Mac opens no low-latency session"
        );
        assert_eq!(enc.session.min_qp, 0);
        let before = slice_qps(Codec::H265, &coded(&mut enc));
        enc.cfg.low_latency = false;
        (before, finest(Codec::H265, &coded(&mut enc)))
    };
    let ((off, _), (at_20, after)) = (low(MinQp::Off), low(MinQp::At(20)));
    println!("low latency: off {off:?}, 20 {at_20:?}, then ordinary {after}");
    assert_eq!(off, at_20, "low latency takes no minimum");
    assert!(after >= 20);
}

/// The modes a stream opens at in low latency.
#[test]
fn low_latency_stops_where_it_falls_behind() {
    let hevc = |w, h, fps| low_latency(Codec::H265, w, h, fps);
    assert!(hevc(1920, 1080, 240) && hevc(2560, 1440, 144) && hevc(3840, 2160, 60));
    assert!(!hevc(2560, 1440, 240) && !hevc(3840, 2160, 120));
    assert!(!low_latency(Codec::H264, 1280, 720, 60));
}
