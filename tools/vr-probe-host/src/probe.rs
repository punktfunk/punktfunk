use crate::read::Reader;
use anyhow::{bail, Context, Result};
use pf_capture::{Capturer, Feed, FirstFrame};
use pf_frame::FramePayload;
use pf_vr::proto::msg::{range, SessionStart};
use pf_vr::proto::pose::{present, tracking, BodyPose, PoseSample};
use pf_vr::proto::{XB24, XB30};
use pf_vr::{PoolKind, SessionSpec, VrServer};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Mixed frames printed in full; the rest are only counted.
const MIXED_SHOWN: u64 = 20;

struct Options {
    seconds: f64,
    cycles: u32,
    on: f64,
    off: f64,
    fourcc: u32,
    eye: (u32, u32),
    hz: u32,
    node: PathBuf,
    report: f64,
}

fn options(args: Vec<String>) -> Result<Options> {
    let mut o = Options {
        seconds: 60.0,
        cycles: 0,
        on: 20.0,
        off: 10.0,
        fourcc: XB30,
        eye: (2000, 2040),
        hz: 90,
        node: "/dev/dri/renderD128".into(),
        report: 10.0,
    };
    let mut it = args.into_iter();
    while let Some(flag) = it.next() {
        if flag == "--xb24" {
            o.fourcc = XB24;
            continue;
        }
        let value = it.next().with_context(|| format!("{flag} wants a value"))?;
        let num = || {
            value
                .parse::<f64>()
                .with_context(|| format!("{flag} {value}"))
        };
        match flag.as_str() {
            "--seconds" => o.seconds = num()?,
            "--cycles" => o.cycles = num()? as u32,
            "--on" => o.on = num()?,
            "--off" => o.off = num()?,
            "--hz" => o.hz = num()? as u32,
            "--report" => o.report = num()?,
            "--node" => o.node = value.into(),
            "--eye" => {
                let (w, h) = value.split_once('x').context("--eye WxH")?;
                o.eye = (w.parse()?, h.parse()?);
            }
            _ => bail!("unknown flag {flag}"),
        }
    }
    Ok(o)
}

pub fn run(args: Vec<String>) -> Result<()> {
    let o = options(args)?;
    let path = VrServer::default_path()?;
    let server = VrServer::bind(&path).with_context(|| format!("bind {}", path.display()))?;
    println!("listening on {}", path.display());
    let mut reader = Reader::new()?;
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| write_poses(&server, &stop));
        let out = if o.cycles == 0 {
            session(&server, &mut reader, &o, o.seconds).map(|_| ())
        } else {
            cycles(&server, &mut reader, &o)
        };
        stop.store(true, Ordering::Relaxed);
        out
    })
}

fn cycles(server: &VrServer, reader: &mut Reader, o: &Options) -> Result<()> {
    for n in 1..=o.cycles {
        println!("== cycle {n}: session open");
        let frames = session(server, reader, o, o.on)?;
        println!("== cycle {n}: session closed after {frames} frames");
        let end = Instant::now() + Duration::from_secs_f64(o.off);
        while Instant::now() < end {
            std::thread::sleep(Duration::from_millis(500));
        }
        println!(
            "   driver connected between sessions: {}",
            server.driver_connected()
        );
    }
    Ok(())
}

/// A head at standing height that turns 30° either way every eight seconds.
fn write_poses(server: &VrServer, stop: &AtomicBool) {
    let start = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let t = start.elapsed().as_secs_f32();
        let w = std::f32::consts::TAU / 8.0;
        let yaw = 0.5 * (w * t).sin();
        let head = BodyPose {
            position: [0.0, 1.6, 0.0],
            orientation: [(yaw / 2.0).cos(), 0.0, (yaw / 2.0).sin(), 0.0],
            linear_velocity: [0.0; 3],
            angular_velocity: [0.0, 0.5 * w * (w * t).cos(), 0.0],
            tracking: tracking::TRACKED,
        };
        server.write_pose(&PoseSample {
            sample_ns: pf_vr::proto::monotonic_ns(),
            present: present::HEAD,
            head,
            ..PoseSample::default()
        });
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[derive(Default, Debug)]
struct Count {
    frames: u64,
    mixed: u64,
    early: u64,
    repeated: u64,
    skipped: u64,
    out_of_order: u64,
    unread: u64,
    other: u64,
    pq: u64,
    sdr: u64,
    /// Sum and worst of target time minus arrival, in ms.
    lead_sum: f64,
    lead_min: f64,
}

/// One session of `seconds`; the frames it got.
fn session(server: &VrServer, reader: &mut Reader, o: &Options, seconds: f64) -> Result<u64> {
    let mut cap = server.open(SessionSpec {
        headset: SessionStart {
            session: 0,
            eye_width: o.eye.0,
            eye_height: o.eye.1,
            refresh_mhz: o.hz * 1000,
            flags: 0,
            vsync_to_photons_ns: 11_000_000,
            ipd_m: 0.063,
            projection: [[-1.2, 1.0, -1.1, 1.1], [-1.0, 1.2, -1.1, 1.1]],
        },
        fourcc: o.fourcc,
        pool: PoolKind::Gbm {
            node: o.node.clone(),
        },
        depth: 3,
        encoder_modifiers: None,
    })?;
    let control = cap.control();
    let (mut c, mut last) = (Count::default(), None::<u16>);
    let start = Instant::now();
    let mut report_at = start + Duration::from_secs_f64(o.report);
    let end = start + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        let frame = match cap.next_frame(FirstFrame::Within(Duration::from_secs(60))) {
            Ok(f) => f,
            Err(e) => {
                print_count(&c, server, &cap);
                bail!("session ended: {e:#}");
            }
        };
        let arrived = pf_vr::proto::monotonic_ns();
        let meta = control.frame(frame.pts_ns);
        c.frames += 1;
        if let Some(m) = meta {
            match m.range {
                range::PQ => c.pq += 1,
                _ => c.sdr += 1,
            }
            let lead = (m.target_ns as f64 - arrived as f64) / 1e6;
            c.lead_sum += lead;
            c.lead_min = if c.frames == 1 {
                lead
            } else {
                c.lead_min.min(lead)
            };
        }
        let key = meta.map(|m| (m.generation, buffer_of(&frame)));
        match key.and_then(|k| read_marker(reader, &frame, k)) {
            Some(Marker::Early) => c.early += 1,
            Some(Marker::Other) => c.other += 1,
            Some(Marker::Mixed(marks)) => {
                c.mixed += 1;
                if c.mixed <= MIXED_SHOWN {
                    let t = start.elapsed().as_secs_f64();
                    println!("{t:6.1}s mixed: rows/eyes read {marks:04x?}, last frame {last:04x?}");
                }
            }
            Some(Marker::Frame(n)) => {
                if let Some(l) = last {
                    match n.wrapping_sub(l) {
                        0 => c.repeated += 1,
                        d if d < 0x8000 => c.skipped += u64::from(d - 1),
                        _ => c.out_of_order += 1,
                    }
                }
                last = Some(n);
            }
            None => c.unread += 1,
        }
        drop(frame);
        if Instant::now() >= report_at {
            report_at += Duration::from_secs_f64(o.report);
            print!("{:6.1}s ", start.elapsed().as_secs_f64());
            print_count(&c, server, &cap);
        }
    }
    print!("end    ");
    print_count(&c, server, &cap);
    Ok(c.frames)
}

fn print_count(c: &Count, server: &VrServer, cap: &pf_vr::VrCapturer) {
    let lead = if c.frames > 0 {
        c.lead_sum / c.frames as f64
    } else {
        0.0
    };
    println!(
        "frames {} mixed {} early {} repeated {} skipped {} out-of-order {} unread {} compositor {} pq {} sdr {} \
         lead avg {lead:.1} ms min {:.1} ms pool {:?} health {:?}",
        c.frames,
        c.mixed,
        c.early,
        c.repeated,
        c.skipped,
        c.out_of_order,
        c.unread,
        c.other,
        c.pq,
        c.sdr,
        c.lead_min,
        cap.pool_use().map(|p| (p.depth, p.withheld_peak)),
        server.driver_health(),
    );
}

enum Marker {
    Frame(u16),
    /// The four reads, rows by eyes.
    Mixed([u16; 4]),
    /// Some of the buffer still holds the game's green clear: the copy read before the game drew.
    Early,
    /// No ramp: a frame the compositor drew, not the game.
    Other,
}

/// The marker of a frame: per eye, the ramp a quarter down and the 16 bits at five eighths and
/// fifteen sixteenths down.
fn read_marker(
    reader: &mut Reader,
    frame: &pf_frame::CapturedFrame,
    key: (u32, u32),
) -> Option<Marker> {
    let FramePayload::Dmabuf(d) = &frame.payload else {
        return None;
    };
    let (w, h) = (frame.width, frame.height);
    let ys = [h / 4, h * 5 / 8, h * 15 / 16];
    let rows = match reader.rows(d, (w, h), key, &ys) {
        Ok(rows) => rows,
        Err(e) => {
            warn_once(&format!("{e:#}"));
            return None;
        }
    };
    // Channel 0 is red, 1 green.
    let channel = |row: &[u8], x: u32, ch: u32| -> f32 {
        let px = u32::from_le_bytes(row[x as usize * 4..][..4].try_into().unwrap_or_default());
        if d.fourcc == XB30 {
            (px >> (10 * ch) & 1023) as f32 / 1023.0
        } else {
            (px >> (8 * ch) & 255) as f32 / 255.0
        }
    };
    let red = |row: &[u8], x: u32| channel(row, x, 0);
    let eye_w = w / 2;
    let column = |eye: u32, c: u32, n: u32| eye * eye_w + (2 * c + 1) * eye_w / (2 * n);
    let ramp = &rows[0];
    let cleared = |row: &[u8], x| red(row, x) < 0.02 && channel(row, x, 1) > 0.2;
    let rising = |e| {
        let r: Vec<f32> = (0..16).map(|c| red(ramp, column(e, c, 16))).collect();
        r.windows(2).all(|w| w[1] >= w[0] - 0.01) && r[15] - r[0] > 0.3
    };
    // The compositor redraws a game frame for a new pose, so its eyes no longer match column for
    // column; in PQ it also clips at SDR white (code 0.51), which the ramp's top passes.
    let same =
        (0..16).all(|c| (red(ramp, column(0, c, 16)) - red(ramp, column(1, c, 16))).abs() < 0.02);
    let clipped = d.fourcc == XB30 && red(ramp, column(0, 15, 16)) < 0.6;
    if !(rising(0) && rising(1) && same) || clipped {
        let all_clear = (0..2).all(|e| (0..16).all(|c| cleared(ramp, column(e, c, 16))));
        return Some(if all_clear {
            Marker::Early
        } else {
            Marker::Other
        });
    }
    if (0..2).any(|e| {
        rows[1..]
            .iter()
            .any(|row| (0..16).any(|c| cleared(row, column(e, c, 16))))
    }) {
        return Some(Marker::Early);
    }
    let mut marks = [0u16; 4];
    for (r, row) in rows[1..].iter().enumerate() {
        for e in 0..2 {
            let bits = (0..16).fold(0u16, |m, c| {
                m | (u16::from(red(row, column(e, c, 16)) > 0.2) << c)
            });
            marks[r * 2 + e as usize] = bits;
        }
    }
    Some(if marks.iter().all(|&m| m == marks[0]) {
        Marker::Frame(marks[0])
    } else {
        Marker::Mixed(marks)
    })
}

/// One line on the first failure to read a frame.
fn warn_once(what: &str) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        eprintln!("frame unread: {what}");
    }
}

/// Which buffer of its pool a frame is: its descriptor's inode, the same for every frame of that
/// buffer.
fn buffer_of(frame: &pf_frame::CapturedFrame) -> u32 {
    match &frame.payload {
        FramePayload::Dmabuf(d) => rustix::fs::fstat(&d.fd).map_or(0, |st| st.st_ino as u32),
        _ => 0,
    }
}
