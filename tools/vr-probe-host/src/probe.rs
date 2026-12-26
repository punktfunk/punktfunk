use crate::read::Reader;
use anyhow::{bail, Context, Result};
use pf_capture::{Capturer, Feed, FirstFrame};
use pf_frame::FramePayload;
use pf_vr::proto::msg::{range, SessionStart};
use pf_vr::proto::pose::{present, tracking, BodyPose, PoseSample};
use pf_vr::proto::shape::{is_shape, Shape, FLAT};
use pf_vr::proto::{XB24, XB30};
use pf_vr::{PoolKind, SessionSpec, VrServer};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Mixed frames printed in full; the rest are only counted.
const MIXED_SHOWN: u64 = 20;
/// How long each kind of pose lasts in `--poses mixed`.
const PHASE_S: f32 = 3.0;
/// A jump back of more than [`RESTART_BACK`] to a frame number below this is a new `hdr-app`
/// counting from zero; SteamVR's fade-in hides a new game's first frames.
const RESTART_BELOW: u16 = 512;
const RESTART_BACK: u16 = 16;
/// Frames after tracking returns in which SteamVR may show an older game frame again: 200 ms at
/// 90 Hz. On the box such frames came at most 6 frames after the return.
const RETURN_WINDOW: u64 = 18;

/// How long the probe watches SteamVR's processes end after its quit.
const QUIT_WATCH: Duration = Duration::from_secs(20);

/// The poses the probe writes.
#[derive(Clone, Copy, PartialEq)]
enum Poses {
    Fresh,
    /// Fresh, then 600 ms old, then 300 ms ahead, each for [`PHASE_S`], round and round.
    Mixed,
}

/// Which pose `--poses mixed` writes at `t` seconds: 0 fresh, 1 stale, 2 leading.
fn phase(t: f32) -> usize {
    (t / PHASE_S) as usize % 3
}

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
    poses: Poses,
    /// Where the head stays, in metres; it turns at standing height without it.
    head: Option<[f32; 3]>,
    /// The strongest shape the driver may squeeze a frame with; flat without it.
    shape: Shape,
    /// The left eye's tangents: left, right, top, bottom. The right eye mirrors left and right.
    window: [f32; 4],
    /// Seconds before the first session opens.
    wait: f64,
    /// Seconds after the start at which the probe asks SteamVR to quit; never without it.
    quit: Option<f64>,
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
        poses: Poses::Fresh,
        head: None,
        shape: FLAT,
        window: [-1.2, 1.0, -1.1, 1.1],
        wait: 0.0,
        quit: None,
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
            "--wait" => o.wait = num()?,
            "--quit" => o.quit = Some(num()?),
            "--node" => o.node = value.into(),
            "--poses" => {
                o.poses = match value.as_str() {
                    "fresh" => Poses::Fresh,
                    "mixed" => Poses::Mixed,
                    _ => bail!("--poses fresh|mixed"),
                }
            }
            "--head" => o.head = Some(numbers(&value).context("--head X,Y,Z")?),
            "--shape" => {
                let shape = numbers(&value).filter(is_shape);
                o.shape = shape.context("--shape X,Y, each from 0 to 1")?;
            }
            "--window" => {
                let window = numbers(&value).filter(|w: &[f32; 4]| w.iter().all(|t| t.is_finite()));
                o.window = window.context("--window L,R,T,B, four finite tangents")?;
            }
            "--eye" => {
                let (w, h) = value.split_once('x').context("--eye WxH")?;
                o.eye = (w.parse()?, h.parse()?);
            }
            _ => bail!("unknown flag {flag}"),
        }
    }
    Ok(o)
}

/// `N` numbers with commas between them.
fn numbers<const N: usize>(text: &str) -> Option<[f32; N]> {
    let all: Result<Vec<f32>, _> = text.split(',').map(str::parse).collect();
    all.ok()?.try_into().ok()
}

/// Runs the sessions; an error when any session counted a failure, so a run that passes exits 0.
pub fn run(args: Vec<String>) -> Result<()> {
    let o = options(args)?;
    let path = VrServer::default_path()?;
    let server = VrServer::bind(&path).with_context(|| format!("bind {}", path.display()))?;
    println!("listening on {}", path.display());
    let mut reader = Reader::new()?;
    let stop = AtomicBool::new(false);
    let begin = Instant::now();
    std::thread::scope(|s| {
        s.spawn(|| write_poses(&server, &stop, &o, begin));
        s.spawn(|| watch_driver(&server, &stop, begin));
        std::thread::sleep(Duration::from_secs_f64(o.wait));
        let out = if o.cycles == 0 {
            session(&server, &mut reader, &o, o.seconds, begin).map(|_| ())
        } else {
            cycles(&server, &mut reader, &o, begin)
        };
        let quitted = o.quit.map_or(Ok(()), |at| {
            let at = begin + Duration::from_secs_f64(at);
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
            quit(&server)
        });
        stop.store(true, Ordering::Relaxed);
        out.and(quitted)
    })
}

/// Prints each change of the driver's link and of what it says about another headset.
fn watch_driver(server: &VrServer, stop: &AtomicBool, begin: Instant) {
    let mut last = (false, false);
    while !stop.load(Ordering::Relaxed) {
        let now = (server.driver_connected(), server.other_headset());
        if now != last {
            let t = begin.elapsed().as_secs_f64();
            println!(
                "{t:6.1}s driver connected {}, other headset {}",
                now.0, now.1
            );
            last = now;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// SteamVR's processes, by a command line that names its install folder.
fn steamvr_processes() -> Vec<(u32, String)> {
    let me = std::process::id();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|&pid| pid != me)
        .filter_map(|pid| {
            let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            let cmd = String::from_utf8_lossy(&cmd).replace('\0', " ");
            cmd.contains("common/SteamVR")
                .then(|| (pid, cmd.chars().take(120).collect()))
        })
        .collect()
}

/// A process that has not exited; a zombie has.
fn running(pid: u32) -> bool {
    std::fs::read_to_string(Path::new("/proc").join(pid.to_string()).join("stat")).is_ok_and(|s| {
        s.rsplit(')')
            .next()
            .is_some_and(|r| !r.trim_start().starts_with('Z'))
    })
}

/// Asks SteamVR to quit through the driver and prints when each of its processes ends; an error
/// when one is still running after [`QUIT_WATCH`].
fn quit(server: &VrServer) -> Result<()> {
    let mut left = steamvr_processes();
    let sent = Instant::now();
    if !server.quit_steamvr(|_| true) {
        bail!("quit: no driver connected");
    }
    println!("quit sent to {} SteamVR processes", left.len());
    while !left.is_empty() && sent.elapsed() < QUIT_WATCH {
        std::thread::sleep(Duration::from_millis(10));
        left.retain(|(pid, cmd)| {
            let alive = running(*pid);
            if !alive {
                println!("quit: {:5} ms {pid} {cmd}", sent.elapsed().as_millis());
            }
            alive
        });
    }
    for (pid, cmd) in &left {
        println!("quit: still running after {QUIT_WATCH:?}: {pid} {cmd}");
    }
    if !left.is_empty() {
        bail!("{} SteamVR processes outlived the quit", left.len());
    }
    Ok(())
}

fn cycles(server: &VrServer, reader: &mut Reader, o: &Options, begin: Instant) -> Result<()> {
    for n in 1..=o.cycles {
        println!("== cycle {n}: session open");
        let frames = session(server, reader, o, o.on, begin)?;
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

/// The head at `t` seconds: still at `fixed`, facing forward, or at standing height and turning
/// 30° either way every eight seconds.
fn head_at(t: f32, fixed: Option<[f32; 3]>) -> BodyPose {
    let w = std::f32::consts::TAU / 8.0;
    let swing = if fixed.is_some() { 0.0 } else { 0.5 };
    let yaw = swing * (w * t).sin();
    BodyPose {
        position: fixed.unwrap_or([0.0, 1.6, 0.0]),
        orientation: [(yaw / 2.0).cos(), 0.0, (yaw / 2.0).sin(), 0.0],
        linear_velocity: [0.0; 3],
        angular_velocity: [0.0, swing * w * (w * t).cos(), 0.0],
        tracking: tracking::TRACKED,
    }
}

/// Writes the head's pose every 2 ms, at the times `--poses` asks for.
fn write_poses(server: &VrServer, stop: &AtomicBool, o: &Options, begin: Instant) {
    while !stop.load(Ordering::Relaxed) {
        let t = begin.elapsed().as_secs_f32();
        let now = pf_vr::proto::monotonic_ns();
        let pose_ns = match (o.poses, phase(t)) {
            (Poses::Mixed, 1) => now - 600_000_000,
            (Poses::Mixed, 2) => now + 300_000_000,
            _ => now,
        };
        server.write_pose(&PoseSample {
            pose_ns,
            present: present::HEAD,
            head: head_at(t, o.head),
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
    /// Frames that fail the ramp between two game frames: the game ran, so they are no
    /// compositor frame.
    broken: u64,
    /// Not-game frames since the last game frame: compositor frames unless a game frame follows.
    pending_other: u64,
    /// Per `--poses mixed` phase, the frames that arrived in it, and the out-of-order ones.
    phases: [u64; 3],
    out_of_order_in: [u64; 3],
    /// The phase the next frame arrives in, and whether the poses are stale then.
    phase: usize,
    stale: bool,
    /// A pending not-game frame arrived while tracking was lost.
    pending_stale: bool,
    /// Compositor frames between game frames while tracking was lost: SteamVR's own.
    lost: u64,
    /// Frames since tracking returned, while the leading poses that follow the stale ones last.
    since_return: Option<u64>,
    /// Game frames that step back within [`RETURN_WINDOW`] of the return: SteamVR's choice of
    /// frame, as the driver's order and semaphore waits show.
    regained: u64,
    /// The most frames after the return at which a regained frame arrived.
    regained_last: u64,
    pq: u64,
    sdr: u64,
    /// Sum and worst of target time minus arrival, in ms.
    lead_sum: f64,
    lead_min: f64,
    /// The last game frame's number.
    last: Option<u16>,
    /// The driver's number of the last frame, and frames whose number did not rise: the driver
    /// numbers frames in `Present` order, so these are its own reordering.
    last_sent: Option<u64>,
    unordered: u64,
    /// The last frame's shape, and each shape a frame had.
    shape: Option<Shape>,
    shapes: Vec<Shape>,
}

impl Count {
    /// Whether a frame's shape is another than the frame's before, as the first one's is.
    fn moved(&mut self, shape: Shape) -> bool {
        if !self.shapes.contains(&shape) {
            self.shapes.push(shape);
        }
        self.shape.replace(shape) != Some(shape)
    }

    /// Counts one frame's marker; `None` for a frame that could not be read.
    fn add(&mut self, marker: Option<Marker>) {
        match marker {
            Some(Marker::Early) => self.early += 1,
            Some(Marker::Other) => {
                self.pending_other += 1;
                self.pending_stale |= self.stale;
            }
            Some(Marker::Mixed(_)) => self.mixed += 1,
            Some(Marker::Frame(n)) => {
                if let Some(l) = self.last {
                    // A new game counting from zero follows the compositor's own frames.
                    let d = n.wrapping_sub(l);
                    let restart = d >= 0x8000 && n < RESTART_BELOW && l - n > RESTART_BACK;
                    if !restart {
                        let n = std::mem::take(&mut self.pending_other);
                        if self.pending_stale {
                            self.lost += n;
                        } else {
                            self.broken += n;
                        }
                    }
                    match d {
                        0 => self.repeated += 1,
                        d if d < 0x8000 => self.skipped += u64::from(d - 1),
                        _ if restart => {}
                        _ => match self.since_return.filter(|&k| k < RETURN_WINDOW) {
                            Some(k) => {
                                self.regained += 1;
                                self.regained_last = self.regained_last.max(k);
                            }
                            None => {
                                self.out_of_order += 1;
                                self.out_of_order_in[self.phase] += 1;
                            }
                        },
                    }
                }
                self.other += std::mem::take(&mut self.pending_other);
                self.pending_stale = false;
                self.last = Some(n);
            }
            None => self.unread += 1,
        }
    }

    /// What makes the run fail; empty when it passes.
    fn failures(&self, poses: Poses) -> Vec<String> {
        let mut out = Vec::new();
        for (n, what) in [
            (self.mixed, "mixed"),
            (self.early, "early"),
            (self.out_of_order, "out-of-order"),
            (self.unordered, "out of the driver's order"),
            (self.unread, "unread"),
            (self.broken, "broken"),
        ] {
            if n > 0 {
                out.push(format!("{n} {what}"));
            }
        }
        if poses == Poses::Mixed && self.phases.contains(&0) {
            out.push(format!("a pose phase got no frames: {:?}", self.phases));
        }
        out
    }
}

/// One session of `seconds`; the frames it got.
fn session(
    server: &VrServer,
    reader: &mut Reader,
    o: &Options,
    seconds: f64,
    begin: Instant,
) -> Result<u64> {
    let [left, right, top, bottom] = o.window;
    let mut cap = server.open(SessionSpec {
        headset: SessionStart {
            session: 0,
            eye_width: o.eye.0,
            eye_height: o.eye.1,
            refresh_mhz: o.hz * 1000,
            flags: 0,
            vsync_to_photons_ns: 11_000_000,
            ipd_m: 0.063,
            projection: [o.window, [-right, -left, top, bottom]],
            strongest_shape: o.shape,
        },
        fourcc: o.fourcc,
        pool: PoolKind::Gbm {
            node: o.node.clone(),
        },
        depth: 3,
        encoder_modifiers: None,
    })?;
    let control = cap.control();
    let mut c = Count::default();
    let start = Instant::now();
    let mut report_at = start + Duration::from_secs_f64(o.report);
    let end = start + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        let frame = match cap.next_frame(FirstFrame::Within(Duration::from_secs(60))) {
            Ok(f) => f,
            Err(e) => {
                print_count(&c, o, server, &cap);
                bail!("session ended: {e:#}");
            }
        };
        let arrived = pf_vr::proto::monotonic_ns();
        let meta = control.frame(frame.pts_ns);
        c.frames += 1;
        c.phase = phase(begin.elapsed().as_secs_f32());
        c.stale = o.poses == Poses::Mixed && c.phase == 1;
        c.since_return =
            (o.poses == Poses::Mixed && c.phase == 2).then(|| c.since_return.map_or(0, |k| k + 1));
        c.phases[c.phase] += 1;
        if let Some(m) = meta {
            c.unordered += u64::from(c.last_sent.is_some_and(|l| m.frame <= l));
            c.last_sent = Some(m.frame);
            if c.moved(m.shape) {
                let (t, [x, y]) = (start.elapsed().as_secs_f64(), m.shape);
                println!("SHAPE t={t:.1} frame={} x={x} y={y}", m.frame);
            }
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
        let marker = key
            .filter(|_| o.shape == FLAT)
            .and_then(|k| read_marker(reader, &frame, k));
        if let Some(Marker::Mixed(marks)) = marker
            && c.mixed < MIXED_SHOWN
        {
            let (t, last) = (start.elapsed().as_secs_f64(), c.last);
            println!("{t:6.1}s mixed: rows/eyes read {marks:04x?}, last frame {last:04x?}");
        }
        if o.shape == FLAT {
            c.add(marker);
        }
        drop(frame);
        if Instant::now() >= report_at {
            report_at += Duration::from_secs_f64(o.report);
            print!("{:6.1}s ", start.elapsed().as_secs_f64());
            print_count(&c, o, server, &cap);
        }
    }
    c.other += std::mem::take(&mut c.pending_other);
    print!("end    ");
    print_count(&c, o, server, &cap);
    let failures = c.failures(o.poses);
    if !failures.is_empty() {
        bail!("session failed: {}", failures.join(", "));
    }
    Ok(c.frames)
}

fn print_count(c: &Count, o: &Options, server: &VrServer, cap: &pf_vr::VrCapturer) {
    let lead = if c.frames > 0 {
        c.lead_sum / c.frames as f64
    } else {
        0.0
    };
    let markers = if o.shape == FLAT {
        format!(
            "mixed {} early {} repeated {} skipped {} out-of-order {} {:?} unread {} \
             broken {} lost {} regained {} (last {} frames after the return) compositor {}",
            c.mixed,
            c.early,
            c.repeated,
            c.skipped,
            c.out_of_order,
            c.out_of_order_in,
            c.unread,
            c.broken,
            c.lost,
            c.regained,
            c.regained_last,
            c.other + c.pending_other,
        )
    } else {
        "markers not read".to_owned()
    };
    println!(
        "frames {} unordered {} {markers} shapes {:?} pq {} sdr {} phases {:?} \
         lead avg {lead:.1} ms min {:.1} ms pool {:?} health {:?}",
        c.frames,
        c.unordered,
        c.shapes,
        c.pq,
        c.sdr,
        c.phases,
        c.lead_min,
        cap.pool_use().map(|p| (p.depth, p.withheld_peak)),
        server.driver_health(),
    );
}

#[derive(Clone, Copy)]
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

#[cfg(test)]
mod tests {
    use super::*;

    /// `--head` holds the head still at its place; three numbers make a place.
    #[test]
    fn a_head_with_a_place_stays_there() {
        let args = ["--head", "0.3,1.2,-0.5"].map(String::from).to_vec();
        let head = options(args).expect("options").head;
        assert_eq!(head, Some([0.3, 1.2, -0.5]));
        assert_eq!(head_at(1.0, head), head_at(2.0, head));
        assert_eq!(head_at(1.0, head).position, [0.3, 1.2, -0.5]);
        assert_ne!(head_at(1.0, None), head_at(2.0, None));
        for bad in ["1.2", "0,1.2", "0,1.2,0,0", "0,x,0"] {
            assert!(options(vec!["--head".into(), bad.into()]).is_err(), "{bad}");
        }
    }

    /// Without `--shape` a session is flat. Two numbers from 0 to 1 make a shape.
    #[test]
    fn a_shape_is_two_parts() {
        assert_eq!(options(Vec::new()).expect("options").shape, FLAT);
        let of = |text: &str| options(vec!["--shape".into(), text.into()]);
        assert_eq!(of("0.8,1").expect("options").shape, [0.8, 1.0]);
        for bad in ["0.8", "0.8,1,0", "1.1,0", "-0.1,0", "nan,0", "x,0"] {
            assert!(of(bad).is_err(), "{bad}");
        }
    }

    /// Four finite numbers make a window, which is all the link asks of one.
    #[test]
    fn a_window_is_four_tangents() {
        let of = |text: &str| options(vec!["--window".into(), text.into()]);
        let window = of("-1.8418,0.9490,-1.3270,1.3270").expect("options").window;
        assert_eq!(window, [-1.8418, 0.9490, -1.3270, 1.3270]);
        for bad in [
            "-1,1,-1",
            "-1,1,-1,1,0",
            "nan,1,-1,1",
            "-1,inf,-1,1",
            "x,1,-1,1",
        ] {
            assert!(of(bad).is_err(), "{bad}");
        }
    }

    /// The first frame's shape is news and so is each change. The summary has each one once.
    #[test]
    fn a_change_of_shape_is_news() {
        let (mut c, a, b) = (Count::default(), FLAT, [0.8, 0.7]);
        assert_eq!(
            [a, a, b, b, a].map(|s| c.moved(s)),
            [true, false, true, false, true]
        );
        assert_eq!(c.shapes, [a, b]);
    }

    fn count(markers: &[Marker]) -> Count {
        let mut c = Count::default();
        for &m in markers {
            c.add(Some(m));
        }
        c.other += std::mem::take(&mut c.pending_other);
        c
    }

    /// Compositor frames before the game and after it pass; one between two game frames fails,
    /// except where a new game starts counting from zero.
    #[test]
    fn a_frame_without_the_ramp_inside_the_game_fails() {
        use Marker::{Frame, Other};
        let c = count(&[Other, Frame(1), Frame(2), Frame(3), Other, Other]);
        assert!(c.failures(Poses::Fresh).is_empty(), "{c:?}");
        assert_eq!(c.other, 3);
        let c = count(&[Frame(1), Other, Frame(2)]);
        assert_eq!(c.broken, 1);
        assert!(!c.failures(Poses::Fresh).is_empty());
        let c = count(&[Frame(900), Other, Frame(0), Frame(1)]);
        assert!(c.failures(Poses::Fresh).is_empty(), "{c:?}");
        let c = count(&[Frame(900), Frame(890)]);
        assert_eq!(c.out_of_order, 1);
        let c = count(&[Frame(5000), Frame(4000)]);
        assert_eq!(c.out_of_order, 1);
        let c = count(&[Frame(300), Other, Frame(299)]);
        assert_eq!((c.out_of_order, c.broken), (1, 1));
    }

    /// While tracking is lost SteamVR shows its own frames, between the game's.
    #[test]
    fn a_compositor_frame_while_tracking_is_lost_is_not_broken() {
        let mut c = Count::default();
        c.add(Some(Marker::Frame(1)));
        c.stale = true;
        c.add(Some(Marker::Other));
        c.stale = false;
        c.add(Some(Marker::Other));
        c.add(Some(Marker::Frame(2)));
        c.add(Some(Marker::Other));
        c.add(Some(Marker::Frame(3)));
        assert_eq!((c.lost, c.broken), (2, 1));
    }

    /// Only just after tracking returns may a game frame step back without failing the run.
    #[test]
    fn a_step_back_just_after_tracking_returns_is_not_out_of_order() {
        let step_back = |since_return| {
            let mut c = Count::default();
            c.add(Some(Marker::Frame(1000)));
            c.since_return = since_return;
            c.add(Some(Marker::Frame(998)));
            (c.regained, c.out_of_order)
        };
        assert_eq!(step_back(Some(0)), (1, 0));
        assert_eq!(step_back(Some(RETURN_WINDOW - 1)), (1, 0));
        assert_eq!(step_back(Some(RETURN_WINDOW)), (0, 1));
        assert_eq!(step_back(None), (0, 1));
    }

    #[test]
    fn a_bad_or_unread_frame_fails() {
        for m in [Marker::Mixed([1, 2, 1, 1]), Marker::Early] {
            assert!(!count(&[m]).failures(Poses::Fresh).is_empty());
        }
        let mut c = Count::default();
        c.add(None);
        assert!(!c.failures(Poses::Fresh).is_empty());
        let c = Count {
            phases: [5, 0, 5],
            ..Count::default()
        };
        assert!(c.failures(Poses::Fresh).is_empty());
        assert!(!c.failures(Poses::Mixed).is_empty());
    }
}
