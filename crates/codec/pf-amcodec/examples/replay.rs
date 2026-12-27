//! Plays a recorded H.264 or HEVC stream through the decoder at its own rate, on the box:
//! `replay <file.h264|file.h265> <width>x<height> <fps> [seconds] [lose every N-th picture]`.
//! Stop Kodi first; only one program can hold the decoder.

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use pf_amcodec::{Config, Decoder, Rect};
    use pf_bitstream::testing::{split_h264_aus, split_h265_aus};
    use pf_video_codec::Codec;

    let args: Vec<String> = std::env::args().collect();
    let num = |i: usize, d: u32| args.get(i).and_then(|a| a.parse().ok()).unwrap_or(d);
    let stream = std::fs::read(&args[1])?;
    let (codec, aus) = match args[1].ends_with(".h264") {
        true => (Codec::H264, split_h264_aus(&stream)),
        false => (Codec::H265, split_h265_aus(&stream)),
    };
    let (w, h) = args[2].split_once('x').expect("a size as 1920x1080");
    let (width, height) = (w.parse().expect("width"), h.parse().expect("height"));
    let (fps, seconds, lose) = (num(3, 60), num(4, 10), num(5, 0));
    println!("{:?}, profile {:?}", codec, pf_amcodec::caps());

    // Fed at, by timestamp; and each picture's time in the decoder, in microseconds.
    let fed = Arc::new(Mutex::new(HashMap::<u64, Instant>::new()));
    let took = Arc::new(Mutex::new(Vec::<u32>::new()));
    let (fed_too, took_too) = (fed.clone(), took.clone());
    let full = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    let config = Config {
        codec,
        width,
        height,
        fps,
    };
    let mut decoder = Decoder::open(config, full, move |pts| {
        if let Some(at) = fed_too.lock().unwrap().remove(&pts) {
            took_too
                .lock()
                .unwrap()
                .push(at.elapsed().as_micros() as u32);
        }
    })?;
    let start = Instant::now();
    let period = Duration::from_secs(1) / fps;
    let (mut sent, mut lost, mut slowest) = (0u32, 0u32, Duration::ZERO);
    for (i, au) in aus
        .iter()
        .cycle()
        .take((fps * seconds) as usize)
        .enumerate()
    {
        std::thread::sleep((start + period * i as u32).saturating_duration_since(Instant::now()));
        if lose > 0 && i as u32 % lose == lose - 1 {
            lost += 1;
            continue;
        }
        let pts = 1_000_000 + i as u64 * 1_000_000 / u64::from(fps);
        let at = Instant::now();
        fed.lock().unwrap().insert(pts, at);
        decoder.feed(au, pts)?;
        slowest = slowest.max(at.elapsed());
        sent += 1;
        if i as u32 % fps == fps - 1 {
            let read = |p| std::fs::read_to_string(p).unwrap_or_default();
            let held = fed.lock().unwrap().len();
            println!(
                "{sent} fed, {held} in the decoder, {}",
                read("/sys/class/video/fps_info").trim()
            );
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    let mut took = took.lock().unwrap();
    took.sort_unstable();
    let at = |q: usize| took.get((took.len() * q / 100).min(took.len().saturating_sub(1)));
    println!(
        "fed {sent}, left out {lost}, shown {}, decode us p50 {:?} p99 {:?} max {:?}, slowest feed {slowest:?}",
        took.len(), at(50), at(99), at(100),
    );
    print!(
        "{}",
        std::fs::read_to_string("/sys/class/vdec/vdec_status")?
    );
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("the decoder is a Linux device");
}
