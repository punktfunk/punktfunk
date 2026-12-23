//! How long a real picture takes to encode: per-picture time from `encode` to the coded
//! bytes, over raw NV12 game footage.
//!
//! Ignored: needs a VAAPI encode device and a clip.
//!
//! ```text
//! PF_BENCH_IN=clip.nv12 cargo test --release -p pf-libva --test encode_bench \
//!     -- --ignored --nocapture
//! ```
//!
//! `PF_BENCH_W`/`PF_BENCH_H` (1920x1080), `PF_BENCH_FPS` (60), `PF_BENCH_KBPS` (30000),
//! `PF_BENCH_VBV` (1.0 frames), `PF_BENCH_PACE=1` waits out each frame interval as a host
//! does, `PF_BENCH_OUT` writes the stream for a PSNR check against the clip.
//! `PF_BENCH_STEP_KBPS` retargets the rate halfway, as automatic bitrate does;
//! `PF_BENCH_CODEC=hevc` runs HEVC Main instead, `PF_BENCH_SLICES` cuts each picture (1).

#![cfg(target_os = "linux")]

use std::time::Duration;
use std::time::Instant;

use pf_libva::encode::open;
use pf_libva::encode::CodecParams;
use pf_vaapi::enc_params::SessionParams;

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() as f64 * p).ceil() as usize).clamp(1, sorted.len()) - 1]
}

#[test]
#[ignore = "needs a VAAPI encode device and PF_BENCH_IN"]
fn h264_encode_time() {
    let Ok(path) = std::env::var("PF_BENCH_IN") else {
        eprintln!("skipped: PF_BENCH_IN=<raw nv12 clip> names no clip");
        return;
    };
    let (w, h): (usize, usize) = (env("PF_BENCH_W", 1920), env("PF_BENCH_H", 1080));
    let fps: u32 = env("PF_BENCH_FPS", 60);
    let p = SessionParams {
        width: w as u32,
        height: h as u32,
        fps_num: fps,
        fps_den: 1,
        bitrate_bps: env::<u32>("PF_BENCH_KBPS", 30_000) * 1000,
        slots: 4,
        max_num_reorder_frames: 0,
        initial_qp: 26,
        vbv_frames: env("PF_BENCH_VBV", 1.0),
        full_range: false,
        slices: env("PF_BENCH_SLICES", 1),
    };
    let clip = std::fs::read(&path).expect("read the clip");
    let frame = w * h * 3 / 2;
    let frames = clip.len() / frame;
    assert!(frames > 0, "the clip holds no whole {w}x{h} frame");

    let codec = match std::env::var("PF_BENCH_CODEC").as_deref() {
        Ok("hevc") => CodecParams::Hevc {
            ten_bit: false,
            colour: pf_vaapi::hevc::COLOUR_BT709,
        },
        _ => CodecParams::H264,
    };
    let mut enc = open(p, codec).expect("open the session");
    let pace = std::env::var_os("PF_BENCH_PACE").is_some();
    let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
    let mut times = Vec::with_capacity(frames);
    let mut sizes = Vec::with_capacity(frames);
    // Zero bytes after an access unit's last NAL are padding, never payload.
    let mut data = 0usize;
    let mut data_max = 0usize;
    let mut over = 0usize;
    let mut budget = p.bitrate_bps as usize / 8 / fps as usize;
    let step: Option<u32> = std::env::var("PF_BENCH_STEP_KBPS")
        .ok()
        .and_then(|v| v.parse().ok());
    let mut stream = Vec::new();
    let start = Instant::now();
    for (i, pic) in clip.chunks_exact(frame).enumerate() {
        if pace {
            let due = start + interval * i as u32;
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }
        // The surface is the macroblock-padded size; the padding repeats the bottom rows.
        let (y, uv) = pic.split_at(w * h);
        let hc = h.next_multiple_of(16);
        let mut py = y.to_vec();
        let mut puv = uv.to_vec();
        for _ in h..hc {
            py.extend_from_slice(&y[(h - 1) * w..]);
        }
        for _ in h / 2..hc / 2 {
            puv.extend_from_slice(&uv[(h / 2 - 1) * w..]);
        }
        enc.write_nv12(&py, &puv).expect("fill");
        if i == frames / 2 {
            if let Some(kbps) = step {
                enc.set_bitrate(kbps * 1000);
                budget = kbps as usize * 1000 / 8 / fps as usize;
            }
        }
        let t = Instant::now();
        enc.encode(i == 0).expect("encode");
        let out = enc.collect(true).expect("collect").expect("a picture");
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        sizes.push(out.bytes.len());
        let real = out.bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        data += real;
        if i > 0 {
            data_max = data_max.max(real);
            over += usize::from(real > budget);
        }
        stream.extend_from_slice(&out.bytes);
    }
    if let Ok(out) = std::env::var("PF_BENCH_OUT") {
        std::fs::write(out, &stream).expect("write the stream");
    }
    // The IDR is its own story; the steady state is P pictures.
    let mut p_times = times[1..].to_vec();
    p_times.sort_by(f64::total_cmp);
    let mean = p_times.iter().sum::<f64>() / p_times.len() as f64;
    let avg = sizes[1..].iter().sum::<usize>() as f64 / (sizes.len() - 1) as f64;
    let max = *sizes[1..].iter().max().expect("frames");
    let secs = frames as f64 / f64::from(fps);
    let kbps = stream.len() as f64 * 8.0 / secs / 1000.0;
    let data_kbps = data as f64 * 8.0 / secs / 1000.0;
    println!(
        "BENCH frames={frames} idr_ms={:.2} p50={:.2} p90={:.2} p99={:.2} max={:.2} mean={:.2} \
         kbps={kbps:.0} data_kbps={data_kbps:.0} max/budget={:.2} over={over} avg_kB={:.1} max_kB={:.1} max/avg={:.2}",
        times[0],
        pct(&p_times, 0.5),
        pct(&p_times, 0.9),
        pct(&p_times, 0.99),
        p_times[p_times.len() - 1],
        mean,
        data_max as f64 / budget as f64,
        avg / 1000.0,
        max as f64 / 1000.0,
        max as f64 / avg,
    );
}
