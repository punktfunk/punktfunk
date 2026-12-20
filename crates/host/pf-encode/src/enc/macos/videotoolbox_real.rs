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
use std::io::{BufRead, Read as _, Seek as _, Write as _};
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
    let mode = Mode {
        width: W as u32,
        height: H as u32,
        refresh_hz: HZ,
        refresh_mhz: HZ * 1000,
    };
    let out = vd
        .create(&pf_vdisplay::Screen::without_client(vd.kind(), mode))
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
    avg_below_cap(&enc, 127_734_000);
    set_by_name(&enc, "PF_VT_EXP_SET");
    // `PF_VT_EXP_ERATE=<fps>` states another ExpectedFrameRate before the first frame.
    if let Some(fps) = std::env::var("PF_VT_EXP_ERATE")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
    {
        // SAFETY: an immutable property key VideoToolbox exports; a live session.
        let key = unsafe { kVTCompressionPropertyKey_ExpectedFrameRate };
        assert_eq!(set(&enc.session.vt, key, &number(fps)), 0);
    }
    // `PF_VT_EXP_PIPE=1`: frames in flight, as the host runs in pipelined retrieve.
    let pipe = std::env::var_os("PF_VT_EXP_PIPE").is_some();
    if pipe {
        enc.set_au_wake(Some(Arc::new(|| {})));
        assert!(enc.set_pipelined(true));
    }
    let pool: Vec<_> = (0..4)
        .map(|_| new_pixel_buffer(W, H, kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange).unwrap())
        .collect();
    let mut src = std::fs::File::open(format!("{}/src.yuv", dir())).unwrap();
    let mut raw = vec![0u8; FRAME_BYTES];
    let mut aus: Vec<EncodedFrame> = Vec::new();
    // A still desk before the recording: the first frame LEAD times, one buffer. `ns` stamps
    // the copies as the host stamps repeats (the encoder adds 1 ns each); `tick` spaces them
    // one frame interval apart.
    let lead: usize = std::env::var("PF_VT_EXP_LEAD")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let lead_ticks = std::env::var("PF_VT_EXP_LEAD_PTS").as_deref() == Ok("tick");
    if lead > 0 {
        let buf = new_pixel_buffer(W, H, kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange).unwrap();
        src.read_exact(&mut raw).unwrap();
        src.seek(std::io::SeekFrom::Start(0)).unwrap();
        copy_into(
            &buf,
            &[
                (&raw[..W * H * 2], W * 2, H),
                (&raw[W * H * 2..], W * 2, H / 2),
            ],
        )
        .unwrap();
        let interval = 1_000_000_000 / u64::from(HZ);
        let start = ticks[0].1 - lead as u64 * interval;
        // `PF_VT_EXP_LEAD_RETARGET=k:kbps` sets the rate before lead frame k.
        let lead_retarget = std::env::var("PF_VT_EXP_LEAD_RETARGET").ok().and_then(|s| {
            let (a, b) = s.split_once(':')?;
            Some((a.parse::<usize>().ok()?, b.parse::<u64>().ok()?))
        });
        for k in 0..lead {
            if let Some((at, kbps)) = lead_retarget
                && at == k
            {
                // `PF_VT_EXP_RT_MODE`: avg = AverageBitRate alone, limits = DataRateLimits alone,
                // same = both at the open rate; otherwise both at `kbps`.
                let bps = kbps * 1000;
                let window = crate::vbv_frames_env() / f64::from(HZ);
                let limits = CFArray::<CFType>::from_retained_objects(&[
                    number((bps as f64 / 8.0 * window).round() as i64).into(),
                    CFNumber::new_f64(window).into(),
                ]);
                // SAFETY: immutable property keys VideoToolbox exports.
                let (avg, lim) = unsafe {
                    (
                        kVTCompressionPropertyKey_AverageBitRate,
                        kVTCompressionPropertyKey_DataRateLimits,
                    )
                };
                match std::env::var("PF_VT_EXP_RT_MODE").as_deref() {
                    Ok("avg") => assert_eq!(set(&enc.session.vt, avg, &number(bps as i64)), 0),
                    Ok("limits") => assert_eq!(set(&enc.session.vt, lim, &limits), 0),
                    Ok("same") => assert!(enc.reconfigure_bitrate(127_734_000)),
                    Ok("clear") => {
                        let none = CFArray::<CFType>::from_retained_objects(&[]);
                        assert_eq!(set(&enc.session.vt, lim, &none), 0);
                        assert_eq!(set(&enc.session.vt, lim, &limits), 0);
                        assert_eq!(set(&enc.session.vt, avg, &number(bps as i64)), 0);
                    }
                    Ok("twice") => {
                        assert!(enc.reconfigure_bitrate(bps));
                        assert!(enc.reconfigure_bitrate(bps));
                    }
                    Ok("lim_avg") => {
                        assert_eq!(set(&enc.session.vt, lim, &limits), 0);
                        assert_eq!(set(&enc.session.vt, avg, &number(bps as i64)), 0);
                    }
                    _ => assert!(enc.reconfigure_bitrate(bps)),
                }
            }
            let f = CapturedFrame {
                width: W as u32,
                height: H as u32,
                pts_ns: if lead_ticks {
                    start + k as u64 * interval
                } else {
                    start
                },
                format: PixelFormat::P010,
                payload: FramePayload::PixelBuffer(PixelBufferFrame(buf.clone())),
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
    }
    let mut pts_last = 0u64;
    // `PF_VT_EXP_PACE=1` submits each tick in its own 1/HZ slot of wall time, as the host does.
    let pace = std::env::var_os("PF_VT_EXP_PACE").is_some();
    let paced_from = Instant::now();
    // `PF_VT_EXP_FRESH_ONLY=1` submits fresh frames only, as the frame-driven host loop does.
    let fresh_only = std::env::var_os("PF_VT_EXP_FRESH_ONLY").is_some();
    // `PF_VT_EXP_HEAL=1`: the frame after the rate change goes in twice, the copy 1 ns later.
    let (mut heal_now, mut extra) = (false, 0usize);
    let mut snap = None;
    for (i, &(fresh, pts, _, _)) in ticks.iter().enumerate() {
        src.read_exact(&mut raw).unwrap();
        if fresh_only && !fresh {
            continue;
        }
        if pace {
            let slot = paced_from + Duration::from_nanos(i as u64 * 1_000_000_000 / u64::from(HZ));
            std::thread::sleep(slot.saturating_duration_since(Instant::now()));
        }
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
        // `PF_VT_EXP_RETARGET=tick:kbps` sets the rate mid-stream, as an FEC move does.
        if let Some((at, kbps)) = std::env::var("PF_VT_EXP_RETARGET")
            .ok()
            .and_then(|s| {
                s.split_once(':')
                    .map(|(a, b)| (a.parse::<usize>(), b.parse::<u64>()))
            })
            .and_then(|(a, b)| Some((a.ok()?, b.ok()?)))
            && at == i
        {
            let before = props(&enc);
            if std::env::var_os("PF_VT_EXP_PROPS").is_some() {
                for (k, v) in &before {
                    eprintln!("PROPS at {i}: {k} = {v}");
                }
            }
            retarget(&mut enc, kbps * 1000);
            diff_props("after change", &before, &props(&enc));
            snap = Some(props(&enc));
            heal_now = std::env::var_os("PF_VT_EXP_HEAL").is_some();
        }
        let pts = if fresh { pts } else { pts_last };
        // `PF_VT_EXP_GRID=1`: every submitted frame one interval after the one before.
        // `PF_VT_EXP_REP_TICK=1`: a repeat at its own tick's time, not 1 ns after the last.
        let pts = if !fresh && std::env::var_os("PF_VT_EXP_REP_TICK").is_some() {
            ticks[0].1 + i as u64 * (1_000_000_000 / u64::from(HZ))
        } else {
            pts
        };
        let pts = if std::env::var_os("PF_VT_EXP_GRID").is_some() {
            ticks[0].1
                + (aus.len() - lead) as u64
                    * (1_000_000_000
                        / std::env::var("PF_VT_EXP_GRID")
                            .ok()
                            .and_then(|s| s.parse::<u64>().ok())
                            .filter(|&r| r > 1)
                            .unwrap_or(u64::from(HZ)))
        } else {
            pts
        };
        // `PF_VT_EXP_REBASE=<ns>`: stamps counted from the first tick, plus this offset.
        let pts = match std::env::var("PF_VT_EXP_REBASE")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
        {
            Some(off) => pts - ticks[0].1 + off,
            None => pts,
        };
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
        // Pipelined, the host collects what is ready and moves on.
        while (pipe || aus.len() == before) && t0.elapsed() < Duration::from_millis(100) {
            let Some(au) = enc.poll().unwrap() else {
                if pipe {
                    break;
                }
                continue;
            };
            aus.push(au);
        }
        if let Some(s) = &snap
            && aus.len() == lead + 60
        {
            diff_props("20 frames on", s, &props(&enc));
        }
        if std::mem::take(&mut heal_now) {
            enc.submit(&f).unwrap();
            extra += 1;
            while let Some(au) = enc.poll().unwrap() {
                aus.push(au);
            }
        }
    }
    enc.flush().unwrap();
    while let Some(au) = enc.poll().unwrap() {
        aus.push(au);
    }
    let sent = ticks.iter().filter(|t| t.0 || !fresh_only).count();
    assert_eq!(aus.len(), lead + sent + extra);
    let path = format!("{}/{tag}.h265", dir());
    std::fs::write(
        &path,
        aus.iter()
            .flat_map(|a| a.data.iter().copied())
            .collect::<Vec<u8>>(),
    )
    .unwrap();
    if extra > 0 {
        eprintln!("SUMMARY tag={tag} healed: scoring skipped");
        return;
    }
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
    for _ in 0..lead {
        out.read_exact(&mut dec).unwrap();
    }
    let (mut sum_bad, mut sum_near, mut kb) = (0u64, 0u64, 0usize);
    let mut worst = (0u64, 0usize);
    let mut j = lead;
    for (i, &(fresh, _, px, py)) in ticks.iter().enumerate() {
        src.read_exact(&mut raw).unwrap();
        if fresh_only && !fresh {
            continue;
        }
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
        let size = aus[j].data.len();
        j += 1;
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

/// `exp_real_live`: the captured buffers straight into VideoToolbox, fresh frames only, as the
/// frame-driven host loop sends them. Still for a second, then the zig-zag. Writes
/// `<dir>/<PF_VT_EXP_TAG>.h265`; `PF_VT_EXP_STRIP=1` removes each buffer's attachments first.
#[test]
#[ignore = "experiment: adds a display and moves the pointer"]
fn exp_real_live() {
    let secs: f64 = std::env::var("PF_VT_EXP_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4.0);
    let strip = std::env::var_os("PF_VT_EXP_STRIP").is_some();
    let tag = std::env::var("PF_VT_EXP_TAG").unwrap_or_else(|_| "live_direct".into());
    let spec = std::env::var("PF_VT_EXP").unwrap_or_default();
    let home = pointer();
    let mut vd = pf_vdisplay::open(Compositor::MacOs).expect("virtual display backend");
    vd.set_hdr(true);
    vd.set_topology(Some(Topology::Exclusive));
    let mode = Mode {
        width: W as u32,
        height: H as u32,
        refresh_hz: HZ,
        refresh_mhz: HZ * 1000,
    };
    let out = vd
        .create(&pf_vdisplay::Screen::without_client(vd.kind(), mode))
        .expect("create the display");
    let id = out.cg_display.expect("a CoreGraphics display");
    std::thread::sleep(Duration::from_millis(1500));
    let bounds = CGDisplayBounds(id);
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
    let first = cap
        .next_frame(pf_capture::FirstFrame::Default)
        .expect("first frame");
    let FramePayload::PixelBuffer(b) = &first.payload else {
        panic!("not a pixel buffer")
    };
    for mode in [
        objc2_core_video::CVAttachmentMode::ShouldPropagate,
        objc2_core_video::CVAttachmentMode::ShouldNotPropagate,
    ] {
        eprintln!("attachments {mode:?}: {:?}", b.0.attachments(mode));
    }
    let mut enc = VtEncoder::open(&OpenParams {
        codec: Codec::H265,
        format: first.format,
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
    })
    .expect("open");
    super::exp::apply(&enc, &spec);
    let (ox, oy, bw, bh) = (
        bounds.origin.x,
        bounds.origin.y,
        bounds.size.width,
        bounds.size.height,
    );
    let path = |t: f64| -> CGPoint {
        let t = (t - 1.0).max(0.0);
        let span = bw * 0.6;
        let d = (t * 1200.0) % (2.0 * span);
        let x = if d < span { d } else { 2.0 * span - d };
        CGPoint::new(ox + bw * 0.2 + x, oy + bh * 0.3 + (t * 90.0) % (bh * 0.4))
    };
    let mut aus: Vec<EncodedFrame> = Vec::new();
    let mut send = |enc: &mut VtEncoder, f: &CapturedFrame| {
        if strip && let FramePayload::PixelBuffer(b) = &f.payload {
            b.0.remove_all_attachments();
        }
        enc.submit(f).unwrap();
        while let Some(au) = enc.poll().unwrap() {
            aus.push(au);
        }
    };
    send(&mut enc, &first);
    let period = Duration::from_secs(1) / HZ;
    let start = Instant::now();
    let mut tick = 0u32;
    while start.elapsed().as_secs_f64() < secs {
        move_to(path(f64::from(tick) / f64::from(HZ)));
        tick += 1;
        std::thread::sleep((start + period * tick).saturating_duration_since(Instant::now()));
        if let Some(f) = cap.try_latest().expect("capture") {
            send(&mut enc, &f);
        }
    }
    move_to(home);
    enc.flush().unwrap();
    while let Some(au) = enc.poll().unwrap() {
        aus.push(au);
    }
    drop(cap);
    drop(out);
    drop(vd);
    let path = format!("{}/{tag}.h265", dir());
    std::fs::write(
        &path,
        aus.iter()
            .flat_map(|a| a.data.iter().copied())
            .collect::<Vec<u8>>(),
    )
    .unwrap();
    eprintln!("wrote {} AUs to {path}", aus.len());
}

/// One mid-stream rate change, the way `PF_VT_EXP_FIX` says: unset is `reconfigure_bitrate`;
/// `erate` also re-sets ExpectedFrameRate, `prep` prepares the session again, `two` sets a
/// second hard limit of one second.
fn retarget(enc: &mut VtEncoder, bps: u64) {
    assert!(enc.reconfigure_bitrate(bps));
    avg_below_cap(enc, bps);
    // SAFETY: immutable property keys VideoToolbox exports; a live session.
    unsafe {
        match std::env::var("PF_VT_EXP_FIX").as_deref() {
            Ok("erate") => assert_eq!(
                set(
                    &enc.session.vt,
                    kVTCompressionPropertyKey_ExpectedFrameRate,
                    &number(i64::from(HZ))
                ),
                0
            ),
            Ok("prep") => assert_eq!(enc.session.vt.prepare_to_encode_frames(), 0),
            Ok("kf") => enc.request_keyframe(),
            Ok("two") => {
                let frame = (bps as f64 / 8.0 / f64::from(HZ)).round() as i64;
                let limits = CFArray::<CFType>::from_retained_objects(&[
                    number(frame).into(),
                    CFNumber::new_f64(1.0 / f64::from(HZ)).into(),
                    number((bps / 8) as i64).into(),
                    CFNumber::new_f64(1.0).into(),
                ]);
                assert_eq!(
                    set(
                        &enc.session.vt,
                        kVTCompressionPropertyKey_DataRateLimits,
                        &limits
                    ),
                    0
                );
            }
            _ => {}
        }
    }
}

/// Every property the session supports, by key, with its current value; `-` when unreadable.
fn props(enc: &VtEncoder) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let mut dict: *const CFDictionary = std::ptr::null();
    // SAFETY: a live session; the out pointer receives a +1 dictionary.
    let st = unsafe {
        objc2_video_toolbox::VTSessionCopySupportedPropertyDictionary(
            &enc.session.vt,
            std::ptr::NonNull::from(&mut dict),
        )
    };
    assert_eq!(st, 0);
    // SAFETY: non-null on success, owned.
    let dict = unsafe { CFRetained::from_raw(std::ptr::NonNull::new(dict.cast_mut()).unwrap()) };
    let n = dict.count() as usize;
    let mut keys = vec![std::ptr::null::<c_void>(); n];
    // SAFETY: room for every key; values not asked for.
    unsafe { dict.keys_and_values(keys.as_mut_ptr(), std::ptr::null_mut()) };
    for k in keys {
        // SAFETY: the dictionary's keys are CFStrings, alive while `dict` is.
        let key = unsafe { &*(k as *const CFString) };
        let mut v: *const CFType = std::ptr::null();
        // SAFETY: a live session and key; the out pointer receives a +1 value or nothing.
        let st = unsafe {
            objc2_video_toolbox::VTSessionCopyProperty(
                &enc.session.vt,
                key,
                None,
                (&mut v as *mut *const CFType).cast(),
            )
        };
        let shown = if st != 0 || v.is_null() {
            "-".to_string()
        } else {
            // SAFETY: non-null, owned.
            let v = unsafe { CFRetained::from_raw(std::ptr::NonNull::new(v.cast_mut()).unwrap()) };
            format!("{v:?}").replace('\n', " ")
        };
        out.insert(key.to_string(), shown);
    }
    out
}

/// What changed between two `props` snapshots.
fn diff_props(
    label: &str,
    a: &std::collections::BTreeMap<String, String>,
    b: &std::collections::BTreeMap<String, String>,
) {
    for (k, v) in b {
        if a.get(k) != Some(v) {
            eprintln!(
                "PROPS {label}: {k}: {} -> {v}",
                a.get(k).map_or("(none)", String::as_str)
            );
        }
    }
}

/// `PF_VT_EXP_AVG=<factor>`: AverageBitRate at `factor` x `bps`, the cap left at `bps`.
fn avg_below_cap(enc: &VtEncoder, bps: u64) {
    let Some(f) = std::env::var("PF_VT_EXP_AVG")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
    else {
        return;
    };
    // SAFETY: an immutable property key VideoToolbox exports; a live session.
    let key = unsafe { kVTCompressionPropertyKey_AverageBitRate };
    assert_eq!(
        set(&enc.session.vt, key, &number((bps as f64 * f) as i64)),
        0
    );
}

/// Session properties by name from env `var`: `Key=value,...`; true/false, integers or decimals.
fn set_by_name(enc: &VtEncoder, var: &str) {
    let Ok(spec) = std::env::var(var) else { return };
    for item in spec.split(',').filter(|s| !s.is_empty()) {
        let (k, v) = item.split_once('=').expect("Key=value");
        let value: CFRetained<CFType> = match v {
            "true" => CFBoolean::new(true).retain().into(),
            "false" => CFBoolean::new(false).retain().into(),
            _ if v.contains('.') => CFNumber::new_f64(v.parse().unwrap()).into(),
            _ => number(v.parse().unwrap()).into(),
        };
        let st = set(&enc.session.vt, &CFString::from_str(k), &value);
        eprintln!("SET {k}={v}: OSStatus {st}");
    }
}
