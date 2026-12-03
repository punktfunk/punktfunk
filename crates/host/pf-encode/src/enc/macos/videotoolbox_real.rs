//! Experiment: the real Mac pipeline under a moving pointer, in two halves.
//!
//! `exp_real_capture` makes the session's virtual display (2752x2064@120 HDR, `PF_VT_EXP_TOPO`
//! exclusive or extend), captures it through ScreenCaptureKit and the white lift as a session
//! does, posts pointer moves across it at 120 Hz, and writes every tick's frame (a fresh one or
//! the repeat) raw to `<dir>/src.yuv`, with `<dir>/ticks.txt`. Changes the desktop for seconds.
//!
//! `exp_real_encode` encodes that recording with the session's VideoToolbox settings
//! (`PF_VT_EXP` as in `videotoolbox_exp`), decodes it with ffmpeg and scores each decoded frame
//! against the frame it was made from.

use super::*;
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGDisplayBounds, CGEvent, CGEventTapLocation, CGEventType, CGMouseButton,
};
use objc2_core_video::{
    kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferLockFlags,
};
use pf_frame::PixelBufferFrame;
use pf_vdisplay::policy::Topology;
use pf_vdisplay::{Compositor, Mode};
use std::io::{BufRead, Read as _, Write as _};
use std::time::Instant;

const W: usize = 2752;
const H: usize = 2064;
const HZ: u32 = 120;
/// One frame: luma, then interleaved chroma, 16 bits a sample.
const FRAME_BYTES: usize = W * H * 3;

fn dir() -> String {
    std::env::var("PF_VT_EXP_DIR").unwrap_or_else(|_| "/tmp".into())
}

fn move_to(at: CGPoint) {
    if let Some(e) =
        CGEvent::new_mouse_event(None, CGEventType::MouseMoved, at, CGMouseButton::Left)
    {
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&e));
    }
}

fn pointer() -> CGPoint {
    CGEvent::location(CGEvent::new(None).as_deref())
}

/// The buffer's two 10-bit planes, rows packed.
fn planes_of(buf: &CVPixelBuffer) -> Vec<u8> {
    let mut out = Vec::with_capacity(FRAME_BYTES);
    // SAFETY: locked read-only across the reads; each row read stays inside its plane.
    unsafe {
        assert_eq!(
            CVPixelBufferLockBaseAddress(buf, CVPixelBufferLockFlags::ReadOnly),
            0
        );
        for plane in 0..2 {
            let base = CVPixelBufferGetBaseAddressOfPlane(buf, plane).cast::<u8>();
            let pitch = CVPixelBufferGetBytesPerRowOfPlane(buf, plane);
            for y in 0..CVPixelBufferGetHeightOfPlane(buf, plane) {
                out.extend_from_slice(std::slice::from_raw_parts(base.add(y * pitch), W * 2));
            }
        }
        CVPixelBufferUnlockBaseAddress(buf, CVPixelBufferLockFlags::ReadOnly);
    }
    out
}

#[test]
#[ignore = "experiment: adds a display and moves the pointer"]
fn exp_real_capture() {
    let secs: f64 = std::env::var("PF_VT_EXP_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2.0);
    let topo = match std::env::var("PF_VT_EXP_TOPO").as_deref() {
        Ok("extend") => Topology::Extend,
        _ => Topology::Exclusive,
    };
    let home = pointer();
    let mut vd = pf_vdisplay::open(Compositor::MacOs).expect("virtual display backend");
    vd.set_hdr(true);
    vd.set_topology(Some(topo));
    let out = vd
        .create(Mode {
            width: W as u32,
            height: H as u32,
            refresh_hz: HZ,
            refresh_mhz: HZ * 1000,
        })
        .expect("create the display");
    let id = out.cg_display.expect("a CoreGraphics display");
    std::thread::sleep(Duration::from_millis(1500));
    let bounds = CGDisplayBounds(id);
    eprintln!("display {id} bounds {:?}", bounds);
    let mut cap = pf_capture::open_display(pf_capture::DisplayCaptureOpts {
        display_id: id,
        width: W as u32,
        height: H as u32,
        stream_hz: HZ,
        output: pf_frame::OutputFormat {
            gpu: true,
            hdr: true,
            ten_bit_sdr: false,
            sdr10_native: false,
            chroma_444: false,
            pyrowave: false,
            nv12_native: false,
            hw_cursor: false,
            full_range: false,
        },
        metadata_cursor: false,
        keepalive: Box::new(()),
    })
    .expect("capture");
    let mut last = cap
        .next_frame(pf_capture::FirstFrame::Default)
        .expect("first frame");
    let (ox, oy, bw, bh) = (
        bounds.origin.x,
        bounds.origin.y,
        bounds.size.width,
        bounds.size.height,
    );
    // A zig-zag over the middle half: 1,200 points a second, then still for half a second.
    let path = |t: f64| -> CGPoint {
        let span = bw * 0.6;
        let d = (t * 1200.0) % (2.0 * span);
        let x = if d < span { d } else { 2.0 * span - d };
        CGPoint::new(ox + bw * 0.2 + x, oy + bh * 0.3 + (t * 90.0) % (bh * 0.4))
    };
    let mut src =
        std::io::BufWriter::new(std::fs::File::create(format!("{}/src.yuv", dir())).unwrap());
    let mut ticks = std::fs::File::create(format!("{}/ticks.txt", dir())).unwrap();
    let period = Duration::from_secs(1) / HZ;
    let start = Instant::now();
    let total = secs + 0.5;
    let mut tick = 0u64;
    let mut frames = Vec::new();
    while start.elapsed().as_secs_f64() < total {
        let t = tick as f64 / f64::from(HZ);
        let at = path(t.min(secs));
        if t <= secs {
            move_to(at);
        }
        let next = start + period * (tick as u32 + 1);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        let fresh = match cap.try_latest().expect("capture") {
            Some(f) => {
                last = f;
                true
            }
            None => false,
        };
        let FramePayload::PixelBuffer(b) = &last.payload else {
            panic!("not a pixel buffer")
        };
        frames.push(planes_of(&b.0));
        // Pixel position of the pointer in the frame.
        let (px, py) = ((at.x - ox) / bw * W as f64, (at.y - oy) / bh * H as f64);
        writeln!(
            ticks,
            "{tick} {} {} {:.0} {:.0}",
            u8::from(fresh),
            last.pts_ns,
            px,
            py
        )
        .unwrap();
        tick += 1;
    }
    move_to(home);
    drop(cap);
    drop(out);
    drop(vd);
    for f in &frames {
        src.write_all(f).unwrap();
    }
    let fresh = std::fs::read_to_string(format!("{}/ticks.txt", dir()))
        .unwrap()
        .lines()
        .filter(|l| l.split(' ').nth(1) == Some("1"))
        .count();
    eprintln!("recorded {tick} ticks, {fresh} fresh frames");
}

#[test]
#[ignore = "experiment: needs exp_real_capture's recording, the media engine and ffmpeg"]
fn exp_real_encode() {
    let spec = std::env::var("PF_VT_EXP").unwrap_or_default();
    let thr: i32 = std::env::var("PF_VT_EXP_THR")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(24);
    let tag = std::env::var("PF_VT_EXP_TAG").unwrap_or_else(|_| "enc".into());
    let ticks: Vec<(bool, u64, usize, usize)> =
        std::io::BufReader::new(std::fs::File::open(format!("{}/ticks.txt", dir())).unwrap())
            .lines()
            .map(|l| {
                let l = l.unwrap();
                let v: Vec<&str> = l.split(' ').collect();
                (
                    v[1] == "1",
                    v[2].parse().unwrap(),
                    v[3].parse().unwrap(),
                    v[4].parse().unwrap(),
                )
            })
            .collect();
    let p = OpenParams {
        codec: Codec::H265,
        format: PixelFormat::P010,
        width: W as u32,
        height: H as u32,
        fps: HZ,
        bitrate_bps: 127_734_000,
        cuda: false,
        bit_depth: 10,
        hdr: true,
        chroma: ChromaFormat::Yuv420,
        cursor_blend: false,
        slices: 1,
        full_range: false,
    };
    let mut enc = VtEncoder::open(&p).expect("open");
    super::exp::apply(&enc, &spec);
    let pool: Vec<_> = (0..4)
        .map(|_| new_pixel_buffer(W, H, kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange).unwrap())
        .collect();
    let mut src = std::fs::File::open(format!("{}/src.yuv", dir())).unwrap();
    let mut raw = vec![0u8; FRAME_BYTES];
    let mut aus: Vec<EncodedFrame> = Vec::new();
    let mut pts_last = 0u64;
    for (i, &(fresh, pts, _, _)) in ticks.iter().enumerate() {
        src.read_exact(&mut raw).unwrap();
        let buf = pool[i % pool.len()].clone();
        copy_into(
            &buf,
            &[
                (&raw[..W * H * 2], W * 2, H),
                (&raw[W * H * 2..], W * 2, H / 2),
            ],
        )
        .unwrap();
        // The host repeats the last frame at its own time; VideoToolbox gets one that grows.
        let pts = if fresh { pts } else { pts_last };
        pts_last = pts;
        let f = CapturedFrame {
            width: W as u32,
            height: H as u32,
            pts_ns: pts,
            format: PixelFormat::P010,
            payload: FramePayload::PixelBuffer(PixelBufferFrame(buf)),
            cursor: None,
            provenance: Default::default(),
        };
        let before = aus.len();
        let t0 = Instant::now();
        enc.submit(&f).unwrap();
        while aus.len() == before && t0.elapsed() < Duration::from_millis(100) {
            while let Some(au) = enc.poll().unwrap() {
                aus.push(au);
            }
        }
    }
    enc.flush().unwrap();
    while let Some(au) = enc.poll().unwrap() {
        aus.push(au);
    }
    assert_eq!(aus.len(), ticks.len());
    let path = format!("{}/{tag}.h265", dir());
    std::fs::write(
        &path,
        aus.iter()
            .flat_map(|a| a.data.iter().copied())
            .collect::<Vec<u8>>(),
    )
    .unwrap();
    let mut ff = std::process::Command::new("ffmpeg")
        .args([
            "-v", "error", "-i", &path, "-f", "rawvideo", "-pix_fmt", "p010le", "-",
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let out = ff.stdout.as_mut().unwrap();
    let mut src = std::fs::File::open(format!("{}/src.yuv", dir())).unwrap();
    let mut dec = vec![0u8; FRAME_BYTES];
    let (mut sum_bad, mut sum_near, mut kb) = (0u64, 0u64, 0usize);
    let mut worst = (0u64, 0usize);
    for (i, &(fresh, _, px, py)) in ticks.iter().enumerate() {
        src.read_exact(&mut raw).unwrap();
        out.read_exact(&mut dec).unwrap();
        let (mut se, mut bad, mut near_bad, mut maxd) = (0f64, 0u64, 0u64, 0i32);
        for y in 0..H {
            for x in 0..W {
                let o = (y * W + x) * 2;
                // p010: the value sits in the top ten bits of each 16-bit sample.
                let s = i32::from(u16::from_le_bytes([raw[o], raw[o + 1]]) >> 6);
                let d = i32::from(u16::from_le_bytes([dec[o], dec[o + 1]]) >> 6);
                let e = d - s;
                se += f64::from(e * e);
                maxd = maxd.max(e.abs());
                if e.abs() > thr {
                    bad += 1;
                    if x.abs_diff(px) < 200 && y.abs_diff(py) < 200 {
                        near_bad += 1;
                    }
                }
            }
        }
        let psnr = 10.0 * (876f64 * 876.0 / (se / (W * H) as f64).max(1e-9)).log10();
        let size = aus[i].data.len();
        kb += size;
        sum_bad += bad;
        sum_near += near_bad;
        if bad > worst.0 {
            worst = (bad, i);
        }
        if i % 15 == 0 {
            eprintln!(
                "t{i:3} fresh={} kb={:4} psnr={psnr:5.1} bad={bad:6} near_ptr={near_bad:5} max={maxd}",
                u8::from(fresh),
                size / 1024
            );
        }
    }
    let _ = ff.wait();
    eprintln!(
        "SUMMARY tag={tag} spec={spec:?} avg_kb={} bad_sum={sum_bad} near_ptr_sum={sum_near} worst_tick={} ({} px)",
        kb / 1024 / ticks.len(),
        worst.1,
        worst.0
    );
}
