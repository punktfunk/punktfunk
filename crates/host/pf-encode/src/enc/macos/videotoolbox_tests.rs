//! Live VideoToolbox tests: synthetic frames through the encoder, read back with the repo's
//! parsers. They need the media engine, so they are ignored; run them on a Mac with
//! `cargo test -p pf-encode --lib videotoolbox -- --ignored --test-threads=1`.

use super::*;
use crate::parameter_sets::parameter_set_prefix;
use objc2_core_video::kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange;
use pf_bitstream::{h264::H264Planner, h265::H265Planner};
use pf_frame::PixelBufferFrame;
use std::time::Instant;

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
                let pic = p.plan_au(au).expect("H.264 AU plans").picture;
                Read {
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
                let pic = p.plan_au(au).expect("HEVC AU plans").picture;
                Read {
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
        full_range: false,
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

/// Hard cuts and detail past the rate: one AU per frame, and no keyframe but the first. With
/// `RealTime` on, VideoToolbox dropped frames here.
#[test]
#[ignore = "needs the media engine"]
fn hard_content_drops_no_frame_and_brings_no_keyframe() {
    for codec in CODECS {
        let mut enc = VtEncoder::open(&params(codec, 1920, 1080, 10_000_000)).unwrap();
        let aus = run(
            &mut enc,
            (0..120).map(|n| hard_frame(1920, 1080, n, 16)),
            |_, _| {},
        );
        assert_eq!(aus.len(), 120, "{codec:?}");
        let keys = aus.iter().filter(|a| a.keyframe).count();
        assert_eq!(keys, 1, "{codec:?}: only the first AU is a keyframe");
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
            (0..240).map(|n| hard_frame(1280, 720, n % 20, 2)),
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
        assert!(low * 3 < high, "{codec:?}: {high} B → {low} B");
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
/// FEC steps, a drop and a rise must not starve that calm stream. It rests at QP 4 at 60 Mbit/s
/// and at QP 20 from 30 to 45; a starved stream sits at 51.
/// HEVC only: H.264 keeps the one-frame limit window, which starves it.
#[test]
#[ignore = "needs the media engine"]
fn bitrate_changes_keep_a_calm_frame_driven_stream_sharp() {
    let codec = Codec::H265;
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
    assert!(after <= 26, "QP {after} after the changes: {qps:?}");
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

/// A 10-bit HDR session over P010 buffers: Main 10, BT.2020 PQ, and the mastering volume on
/// each keyframe once the capturer hands one over.
#[test]
#[ignore = "needs the media engine"]
fn a_ten_bit_hdr_session_signals_pq_and_carries_the_mastering_volume() {
    assert!(
        opens(Codec::H265, true, ChromaFormat::Yuv420),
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
    let offered = opens(Codec::H265, false, ChromaFormat::Yuv444);
    println!(
        "HEVC 4:4:4 opens: {offered}, 10-bit 4:4:4: {}",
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

/// Encode time per frame, submit to AU, one frame in flight at 60 Hz, pixel buffers prepared
/// ahead.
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
                while enc.poll().unwrap().is_none() {}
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
