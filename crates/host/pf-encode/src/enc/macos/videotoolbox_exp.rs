//! Experiment: the trail a moving pointer leaves on a still 2752x2064@120 PQ desktop, and the
//! encode time per frame. `PF_VT_EXP` sets session properties (`speed=0`, `quality=0.9`,
//! `maxqp=24`, `aq=0`, `realtime=1`) and content (`dark`, `scroll`, `ramp`, `sdrlevels`);
//! `PF_VT_EXP_THR` is the error that counts as wrong (10-bit code values, default 48).
//! `PF_VT_EXP_DIR=<dir> cargo test --release -p pf-encode -p pf-capture --lib exp_pointer_trail
//! -- --ignored --nocapture`. `pf-capture` in the build unifies the IOSurface features.

use super::*;
use objc2_core_video::kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange;
use pf_frame::PixelBufferFrame;
use std::io::Read as _;

const XW: usize = 2752;
const XH: usize = 2064;
const CUR_W: usize = 34;
const CUR_H: usize = 52;

/// A light window of text on the left two thirds, a gradient wallpaper on the right, in 10-bit
/// video-range code values scaled by `white` (572 ≈ SDR white in PQ, 940 = SDR white).
fn desk(white: u16, dark: bool) -> (Vec<u16>, Vec<u16>) {
    let sc = |v: u16| 64 + ((u32::from(v - 64) * u32::from(white - 64)) / 508) as u16;
    // Dark mode in PQ: window ≈ #1E1E1E (Y 239), text ≈ #DDDDDD (Y 546), wallpaper 0–5 nits.
    let (paper, ink, wall) = if dark {
        (239, 546, (70, 200))
    } else {
        (560, 120, (150, 400))
    };
    let mut y = vec![0u16; XW * XH];
    let mut uv = vec![512u16; XW * XH / 2];
    for r in 0..XH {
        for c in 0..XW {
            let v = if c > XW * 2 / 3 {
                let (lo, hi) = wall;
                (lo + (hi - lo) * (r + c - XW * 2 / 3) / (XH + XW / 3)) as u16
            } else {
                let (cell, cx, cy) = ((r / 34) * 1000 + c / 16, c % 16, r % 34);
                let mut h = (cell as u32).wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995;
                h ^= h >> 15;
                let bit = (cy / 2) * 6 + cx / 2;
                let ink_v = ink;
                let ink =
                    (6..28).contains(&cy) && cx < 12 && (h.rotate_left(bit as u32 % 32) & 3 == 0);
                if ink {
                    ink_v
                } else {
                    paper
                }
            };
            y[r * XW + c] = sc(v);
        }
    }
    for r in 0..XH / 2 {
        for c in 0..XW / 2 {
            if c * 2 > XW * 2 / 3 {
                uv[r * XW + c * 2] = 512 + ((r * 2 * 160 / XH) as u16);
                uv[r * XW + c * 2 + 1] = 600 - ((c * 2 % 400) as u16 / 5);
            }
        }
    }
    (y, uv)
}

/// The 2x arrow: 0 none, 1 border (white), 2 fill (black).
fn arrow(x: usize, y: usize) -> u8 {
    let inside = |x: f32, y: f32, inset: f32| {
        y >= inset && y < 44.0 - inset && x >= inset && x < (y * 0.72) - inset * 1.4
            || (y >= 30.0 && y < 52.0 - inset && x >= 12.0 + inset && x < 22.0 - inset)
    };
    let (fx, fy) = (x as f32, y as f32);
    if inside(fx, fy, 2.5) {
        2
    } else if inside(fx, fy, 0.0) {
        1
    } else {
        0
    }
}

fn cursor_at(n: u32) -> (usize, usize) {
    let t = n.min(120) as usize;
    (1000 + t * 14, 300 + t * 9)
}

fn planes(desk: &(Vec<u16>, Vec<u16>), white: u16, n: u32) -> (Vec<u16>, Vec<u16>) {
    let (mut y, mut uv) = desk.clone();
    if std::env::var("PF_VT_EXP")
        .unwrap_or_default()
        .contains("scroll")
    {
        // The whole desk scrolls 6 rows a frame: every frame is new content.
        let rows = (n as usize * 6) % XH;
        y.rotate_left(rows * XW);
        uv.rotate_left((rows / 2) * XW);
    }
    let (cx, cy) = cursor_at(n);
    for dy in 0..CUR_H {
        for dx in 0..CUR_W {
            match arrow(dx, dy) {
                1 => y[(cy + dy) * XW + cx + dx] = white,
                2 => y[(cy + dy) * XW + cx + dx] = 64,
                _ => continue,
            }
            let i = ((cy + dy) / 2) * XW + ((cx + dx) / 2) * 2;
            uv[i] = 512;
            uv[i + 1] = 512;
        }
    }
    (y, uv)
}

fn pixel_frame(
    pool: &[CFRetained<CVPixelBuffer>],
    p: &(Vec<u16>, Vec<u16>),
    n: u32,
) -> CapturedFrame {
    let buffer = pool[n as usize % pool.len()].clone();
    let y: Vec<u8> = p.0.iter().flat_map(|v| (v << 6).to_le_bytes()).collect();
    let uv: Vec<u8> = p.1.iter().flat_map(|v| (v << 6).to_le_bytes()).collect();
    copy_into(&buffer, &[(&y, XW * 2, XH), (&uv, XW * 2, XH / 2)]).expect("fill");
    CapturedFrame {
        width: XW as u32,
        height: XH as u32,
        pts_ns: u64::from(n) * 8_333_333,
        format: PixelFormat::P010,
        payload: FramePayload::PixelBuffer(PixelBufferFrame(buffer)),
        cursor: None,
        provenance: Default::default(),
    }
}

fn apply(enc: &VtEncoder, spec: &str) {
    use objc2_video_toolbox::*;
    for item in spec.split(',').filter(|s| !s.is_empty()) {
        let (k, v) = item.split_once('=').unwrap_or((item, ""));
        let flag = |on: bool| -> CFRetained<CFType> { CFBoolean::new(on).into() };
        // SAFETY: immutable keys VideoToolbox exports.
        let (key, val): (&CFString, CFRetained<CFType>) = unsafe {
            match k {
                "speed" => (
                    kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,
                    flag(v == "1"),
                ),
                "realtime" => (kVTCompressionPropertyKey_RealTime, flag(v == "1")),
                "quality" => (
                    kVTCompressionPropertyKey_Quality,
                    CFNumber::new_f64(v.parse().unwrap()).into(),
                ),
                "maxqp" => (
                    kVTCompressionPropertyKey_MaxAllowedFrameQP,
                    number(v.parse().unwrap()).into(),
                ),
                "minqp" => (
                    kVTCompressionPropertyKey_MinAllowedFrameQP,
                    number(v.parse().unwrap()).into(),
                ),
                "aq" => (
                    kVTCompressionPropertyKey_SpatialAdaptiveQPLevel,
                    number(v.parse().unwrap()).into(),
                ),
                _ => continue,
            }
        };
        let st = set(&enc.session.vt, key, &val);
        eprintln!("exp set {k}={v}: OSStatus {st}");
    }
    // SAFETY: a live session.
    let st = unsafe { enc.session.vt.prepare_to_encode_frames() };
    eprintln!("exp prepare: {st}");
}

#[test]
#[ignore = "experiment: needs the media engine and ffmpeg"]
fn exp_pointer_trail() {
    let spec = std::env::var("PF_VT_EXP").unwrap_or_default();
    let white: u16 = if spec.contains("sdrlevels") { 940 } else { 572 };
    let kbps: u64 = std::env::var("PF_VT_EXP_KBPS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(127_734);
    let frames: u32 = 200;
    let desk = desk(white, spec.contains("dark"));
    let thr: i32 = std::env::var("PF_VT_EXP_THR")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(48);
    let p = OpenParams {
        codec: Codec::H265,
        format: PixelFormat::P010,
        width: XW as u32,
        height: XH as u32,
        fps: 120,
        bitrate_bps: if spec.contains("ramp") {
            20_000_000
        } else {
            kbps * 1000
        },
        cuda: false,
        bit_depth: 10,
        hdr: !spec.contains("sdrlevels"),
        chroma: ChromaFormat::Yuv420,
        cursor_blend: false,
        slices: 1,
        full_range: false,
    };
    let mut enc = VtEncoder::open(&p).expect("open");
    apply(&enc, &spec);
    let pool: Vec<_> = (0..4)
        .map(|_| {
            new_pixel_buffer(XW, XH, kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange).expect("pb")
        })
        .collect();
    let mut aus = Vec::new();
    let mut took = Vec::new();
    for n in 0..frames {
        let f = pixel_frame(&pool, &planes(&desk, white, n), n);
        let t0 = std::time::Instant::now();
        let before = aus.len();
        enc.submit(&f).expect("submit");
        if n == 0 && spec.contains("ramp") {
            assert!(enc.reconfigure_bitrate(kbps * 1000));
        }
        while aus.len() == before && t0.elapsed() < std::time::Duration::from_millis(100) {
            while let Some(au) = enc.poll().expect("poll") {
                aus.push(au);
            }
        }
        if aus.len() > before && n > 0 {
            took.push(t0.elapsed().as_secs_f64() * 1e3);
        }
    }
    took.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let q = |p: f64| took[((took.len() - 1) as f64 * p) as usize];
    eprintln!(
        "ENCODE_MS n={} p50={:.2} p95={:.2} max={:.2}",
        took.len(),
        q(0.5),
        q(0.95),
        q(1.0)
    );
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        aus.push(au);
    }
    assert_eq!(aus.len(), frames as usize);
    let dir = std::env::var("PF_VT_EXP_DIR").unwrap_or_else(|_| "/tmp".into());
    let path = format!("{dir}/trail.h265");
    let bytes: Vec<u8> = aus.iter().flat_map(|a| a.data.iter().copied()).collect();
    std::fs::write(&path, &bytes).unwrap();
    let mut ff = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            &path,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "yuv420p10le",
            "-",
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("ffmpeg");
    let out = ff.stdout.as_mut().unwrap();
    let mut buf = vec![0u8; XW * XH * 3];
    let mut visited = vec![false; XW * XH];
    let (mut bad_moving, mut bad_still, mut kb_total) = (0u64, 0u64, 0usize);
    for n in 0..frames {
        out.read_exact(&mut buf).expect("decoded frame");
        let (sy, _) = planes(&desk, white, n);
        let (cx, cy) = cursor_at(n);
        for dy in 0..CUR_H {
            for dx in 0..CUR_W {
                visited[(cy + dy) * XW + cx + dx] = true;
            }
        }
        let near = |x: usize, y: usize| {
            x + 16 >= cx && x < cx + CUR_W + 16 && y + 16 >= cy && y < cy + CUR_H + 16
        };
        let (mut tse, mut tn, mut tbad, mut tmax) = (0f64, 0u64, 0u64, 0i32);
        let (mut wse, mut wn, mut wbad) = (0f64, 0u64, 0u64);
        let (mut ose, mut on) = (0f64, 0u64);
        for yy in 0..XH {
            for xx in 0..XW {
                let i = yy * XW + xx;
                let d =
                    i32::from(u16::from_le_bytes([buf[i * 2], buf[i * 2 + 1]])) - i32::from(sy[i]);
                if visited[i] && !near(xx, yy) {
                    tse += f64::from(d * d);
                    tn += 1;
                    tmax = tmax.max(d.abs());
                    if d.abs() > thr {
                        tbad += 1;
                    }
                    if xx > XW * 2 / 3 + 8 {
                        wse += f64::from(d * d);
                        wn += 1;
                        if d.abs() > thr {
                            wbad += 1;
                        }
                    }
                } else if !visited[i] {
                    ose += f64::from(d * d);
                    on += 1;
                }
            }
        }
        let psnr =
            |se: f64, n: u64| 10.0 * (876f64 * 876.0 / (se / n.max(1) as f64).max(1e-9)).log10();
        let kb = aus[n as usize].data.len() / 1024;
        kb_total += kb;
        if (1..=120).contains(&n) {
            bad_moving += tbad;
        } else if n > 120 {
            bad_still += tbad;
        }
        if n % 10 == 0 || (118..=126).contains(&n) || n == frames - 1 {
            eprintln!(
                "f{n:3} kb={kb:4} rest_psnr={:5.1} trail_psnr={:5.1} trail_bad={tbad:6} trail_max={tmax} wall_psnr={:5.1} wall_bad={wbad}",
                psnr(ose, on),
                psnr(tse, tn),
                psnr(wse, wn)
            );
        }
    }
    let _ = ff.wait();
    eprintln!(
        "SUMMARY spec={spec:?} kbps={kbps} avg_kb={} bad_moving={bad_moving} bad_still_avg={}",
        kb_total / frames as usize,
        bad_still / u64::from(frames - 121)
    );
}
