//! A VR session from the command line: dial with the VR bit and a headset, count frames and
//! the frames that carry a render pose, then end as the user's stop does, or as a drop with
//! `--drop`. No decode, no presentation. A missing `CERT` and `KEY` are written new, so a host
//! can trust them. [`USAGE`] names the arguments, and [`Look`] says what `--gaze` sends.
//!
//! It sends a head that moves slowly from connect on: without one SteamVR shows plain grey.
//! `--no-head` sends no VR state at all. `--lead-ms N` stamps each state N ms (0 to 100) early.
//!
//! `--controllers` adds both hands and both controllers. 5 s after the first frame a row of
//! steps starts. `KIND` is `rest` (no step), `inputs` (every input in turn), `poses` (a hand
//! absent, a hand rotation-only, all silent for a while) or `all`, the default. `--wait-file`
//! holds the row for that file instead, at most `--wait-s` seconds (45); when it holds `dash=1`,
//! SteamVR's dashboard is open and the row closes it first.
//!
//! `--hdr` offers 10 bits, HDR, format epochs and a panel of [`HDR_PEAK`] times SDR white;
//! without it the client asks for nothing. `--codec` names the codec to prefer. With either, or
//! `--dump`, each frame prints an `F` line, each format epoch an `EPOCH` and a `SWITCH` line.
//! `--dump` writes the first `--dump-n` frames (20) of each epoch to `DIR`: HEVC as it is, any
//! other codec with a little-endian `u32` length before each unit.
//!
//! Times in the output are Unix seconds; an `F` line's is the frame's arrival. The `LEAD` line at
//! the end says how far the moment SteamVR predicted a frame for lies ahead of that arrival, and
//! ahead of the frame's stamp, set as the host took it from the driver. A minus: already past.

use punktfunk_core::client::{ConnectParams, NativeClient};
use punktfunk_core::quic::v2::registry::VR_MODEL_PSVR2_SENSE;
use punktfunk_core::quic::v2::vr::{
    button, is_shape, plays, BodyPose, Controller, DynamicRange, Eye, Eyes, Head, Moment, Power,
    Shape, State, Tracking, Vec3, VrHeadset, FLAT,
};
use punktfunk_core::quic::{
    wall_clock_ns, Codec, CodecPreference, CODEC_HEVC, CODEC_PYROWAVE, VIDEO_CAP_10BIT,
    VIDEO_CAP_HDR,
};
use punktfunk_core::session::Frame;
use punktfunk_core::{Mode, PunktfunkError};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const USAGE: &str = "usage: vr-smoke <host> <port> <CERT> <KEY> [seconds] [--drop] [--no-head] \
     [--controllers[=rest|inputs|poses|all]] [--wait-file PATH] [--wait-s N] \
     [--gaze[=walk|fixed|left|none]] \
     [--hdr] [--codec=hevc|pyrowave] [--dump DIR] [--dump-n N] [--lead-ms N] \
     [--strongest-shape X,Y] [--window L,R,T,B]";

/// What `--hdr` says the panel reaches over SDR white while it shows HDR.
const HDR_PEAK: f32 = 2.4;
/// One state a refresh at 90 Hz.
const REFRESH: Duration = Duration::from_micros(11_111);
/// A frame this long after the one before is late: 1.3 refreshes.
const LATE: Duration = Duration::from_micros(14_444);
/// The buttons in the order the row presses them: name, number, whether a finger rests on it.
/// PS comes last: it opens SteamVR's dashboard, which takes the input focus.
const BUTTONS: [(&str, usize, bool); 7] = [
    ("trigger", button::TRIGGER, true),
    ("grip", button::GRIP, true),
    ("stick", button::STICK, true),
    ("lower", button::LOWER, true),
    ("upper", button::UPPER, true),
    ("menu", button::MENU, false),
    ("system", button::SYSTEM, false),
];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Rest,
    Inputs,
    Poses,
    All,
}

#[derive(Clone, Copy)]
enum Op {
    Touch(usize, bool),
    Press(usize),
    Release(usize),
    /// A press and a release in one change: the edge count moves by two.
    Tap(usize),
    Stick(f32, f32),
    Trigger(f32),
    Near(f32),
}

struct Step {
    at_ms: u64,
    hand: usize,
    op: Op,
    label: String,
    /// Leaves in a datagram of its own the moment it happens; else the next refresh carries it.
    at_once: bool,
}

/// What the hands and the head do in a stretch of the row.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Moving,
    RightGone,
    LeftRotationOnly,
    Silent,
}

/// The gaze `--gaze` makes up, never a person's. It goes out while the newest trailer asks for
/// one; a `WANTED` line says when that changes. Once a second a `GAZE` line says where the made
/// gaze points and its session time.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Look {
    /// A circle 10° around straight ahead, once in 8 s.
    Walk,
    /// 10° right, 5° up.
    Fixed,
    /// The walk, with the left eye alone.
    Left,
    /// The gaze field with no valid eye in it.
    None,
}

impl Look {
    /// Where it points at second `t`: degrees right and up.
    fn at(self, t: f64) -> [f64; 2] {
        let turn = t * std::f64::consts::TAU / 8.0;
        match self {
            Look::Walk | Look::Left => [10.0 * turn.cos(), 10.0 * turn.sin()],
            Look::Fixed => [10.0, 5.0],
            Look::None => [f64::NAN; 2],
        }
    }

    /// The eyes at second `t`, measured at `now`. Two eyes turn 1° inward each, so their middle
    /// points where [`Look::at`] says. The left eye alone points there itself.
    fn eyes(self, t: f64, now: u64) -> Eyes {
        let [right, up] = self.at(t);
        let eye = |inward: f64| Eye {
            gaze: Some(direction(right + inward, up)),
            openness: Some(1.0),
        };
        Eyes {
            eyes: match self {
                Look::Walk | Look::Fixed => [eye(1.0), eye(-1.0)],
                Look::Left => [eye(0.0), Eye::default()],
                Look::None => [Eye::default(); 2],
            },
            measured_ns: now,
        }
    }
}

/// The unit vector in head space that points this many degrees right and up.
fn direction(right: f64, up: f64) -> Vec3 {
    let ((sr, cr), (su, cu)) = (right.to_radians().sin_cos(), up.to_radians().sin_cos());
    [sr * cu, su, -cr * cu].map(|x| x as f32)
}

/// `--strongest-shape X,Y` as a shape: the strongest one this client says it reads. Without the
/// option it reads none.
fn shape_of(arg: &str) -> Option<Shape> {
    let (x, y) = arg.split_once(',')?;
    let shape = [x.parse().ok()?, y.parse().ok()?];
    is_shape(&shape).then_some(shape)
}

/// `--window L,R,T,B` as the left eye's tangents: left, right, top, bottom. A host gives no VR to
/// a client whose window is not finite.
fn window_of(arg: &str) -> Option<[f32; 4]> {
    let all: Result<Vec<f32>, _> = arg.split(',').map(str::parse).collect();
    let window: [f32; 4] = all.ok()?.try_into().ok()?;
    window.iter().all(|t| t.is_finite()).then_some(window)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let kind = args.iter().find_map(|a| match a.as_str() {
        "--controllers=rest" => Some(Some(Kind::Rest)),
        "--controllers=inputs" => Some(Some(Kind::Inputs)),
        "--controllers=poses" => Some(Some(Kind::Poses)),
        "--controllers" | "--controllers=all" => Some(Some(Kind::All)),
        a => a.starts_with("--controllers").then_some(None),
    });
    let look = args.iter().find_map(|a| match a.as_str() {
        "--gaze" | "--gaze=walk" => Some(Some(Look::Walk)),
        "--gaze=fixed" => Some(Some(Look::Fixed)),
        "--gaze=left" => Some(Some(Look::Left)),
        "--gaze=none" => Some(Some(Look::None)),
        a => a.starts_with("--gaze").then_some(None),
    });
    let head = !args.iter().any(|a| a == "--no-head");
    let unknown = kind == Some(None) || look == Some(None);
    if args.len() < 5 || unknown || (kind.is_some() || look.is_some()) && !head {
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    let host = args[1].clone();
    let port: u16 = args[2].parse().expect("port");
    let (cert, key) = (&args[3], &args[4]);
    let drop_only = args.iter().any(|a| a == "--drop");
    let (kind, look) = (kind.flatten(), look.flatten());
    let after = |flag: &str| {
        let at = args.iter().position(|a| a == flag)?;
        args.get(at + 1).cloned()
    };
    let wait_file = after("--wait-file");
    let wait_s: u64 = after("--wait-s").and_then(|s| s.parse().ok()).unwrap_or(45);
    let hdr = args.iter().any(|a| a == "--hdr");
    let codec = args.iter().find_map(|a| match a.as_str() {
        "--codec=hevc" => Some(Codec::H265),
        "--codec=pyrowave" => Some(Codec::PyroWave),
        _ => None,
    });
    let dump = after("--dump").map(PathBuf::from);
    let dump_n: u32 = after("--dump-n").and_then(|s| s.parse().ok()).unwrap_or(20);
    let lead_ms = match args.iter().position(|a| a == "--lead-ms") {
        None => 0.0,
        Some(at) => args
            .get(at + 1)
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|ms| (0.0..=100.0).contains(ms))
            .unwrap_or_else(|| {
                eprintln!("vr-smoke: --lead-ms wants milliseconds from 0 to 100");
                std::process::exit(2);
            }),
    };
    let strongest_shape = match args.iter().position(|a| a == "--strongest-shape") {
        None => FLAT,
        Some(at) => args
            .get(at + 1)
            .and_then(|s| shape_of(s))
            .unwrap_or_else(|| {
                eprintln!("vr-smoke: --strongest-shape wants two numbers from 0 to 1, as 1,0.8");
                std::process::exit(2);
            }),
    };
    let window = match args.iter().position(|a| a == "--window") {
        None => [-1.2, 1.0, -1.1, 1.1],
        Some(at) => args
            .get(at + 1)
            .and_then(|s| window_of(s))
            .unwrap_or_else(|| {
                eprintln!(
                    "vr-smoke: --window wants the left eye's four tangents, as -1.2,1,-1.1,1.1"
                );
                std::process::exit(2);
            }),
    };
    let [left, right, top, bottom] = window;
    let lead_ns = (lead_ms * 1e6).round() as u64;
    let default_s = if kind.is_some() { 300 } else { 20 };
    let secs: u64 = args
        .get(5)
        .and_then(|s| s.parse().ok())
        .unwrap_or(default_s);
    if !std::path::Path::new(cert).exists() {
        let (c, k) = punktfunk_core::quic::endpoint::generate_identity().expect("identity");
        std::fs::write(cert, c).expect("write the cert");
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        // The key is the identity a host trusts: only its owner reads it.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let written = opts.open(key).and_then(|mut f| f.write_all(k.as_bytes()));
        written.expect("write the key");
    }
    let identity = (
        std::fs::read_to_string(cert).expect("read the cert"),
        std::fs::read_to_string(key).expect("read the key"),
    );
    // A PS VR2's panels side by side, at 90 Hz.
    let mode = Mode {
        width: 4000,
        height: 2040,
        refresh_hz: 90,
        refresh_mhz: 0,
    };
    let headset = VrHeadset {
        projection: [window, [-right, -left, top, bottom]],
        eye_offset: [[-0.032, 0.0, 0.0], [0.032, 0.0, 0.0]],
        refresh_mhz: vec![90_000, 120_000],
        peak_over_sdr_white: if hdr { HDR_PEAK } else { 1.0 },
        gaze: look.is_some(),
        strongest_shape,
    };
    let started = Instant::now();
    let client = match NativeClient::connect(ConnectParams {
        vr: Some(headset),
        identity: Some(identity),
        name: Some("vr-smoke".into()),
        video_caps: if hdr {
            VIDEO_CAP_10BIT | VIDEO_CAP_HDR
        } else {
            0
        },
        rebuilds_decoder: hdr,
        // HEVC stays on offer: a host that can't do the preferred codec answers with it.
        video_codecs: codec.map_or(0, |_| CODEC_HEVC | CODEC_PYROWAVE),
        preferred_codec: codec.map_or(CodecPreference::None, CodecPreference::Known),
        ..ConnectParams::new(host, port, mode, Duration::from_secs(40))
    }) {
        Ok(client) => client,
        Err(PunktfunkError::Rejected(r, said)) => {
            println!("RESULT refused={r:?} id={}", said.reason_id);
            std::process::exit(2);
        }
        Err(e) => panic!("connect: {e:?}"),
    };
    println!("vr-smoke: answered {:?}", client.vr());
    println!("STAMP lead_ms={lead_ms}");
    let mut watch = (hdr || codec.is_some() || dump.is_some()).then(|| Watch::new(dump, dump_n));
    if watch.is_some() {
        println!("FORMAT0 {}", describe(&client.video_format()));
    }
    let deadline = Instant::now() + Duration::from_secs(secs);
    let first = OnceLock::<Duration>::new();
    let ended = AtomicBool::new(false);
    // What the newest trailer says.
    let gaze_wanted = AtomicBool::new(false);
    let (mut frames, mut posed) = (0u64, 0u64);
    let mut shape = None;
    std::thread::scope(|s| {
        let states = head.then(|| {
            let look = look.map(|look| (look, &gaze_wanted));
            let scene = Scene::new(&client, kind, look, lead_ns);
            let (first, ended, wait) = (&first, &ended, wait_file.as_deref());
            s.spawn(move || scene.run(first, ended, deadline, wait, wait_s))
        });
        while Instant::now() < deadline && !ended.load(Ordering::Relaxed) {
            match client.next_frame(Duration::from_millis(100)) {
                Ok(f) => {
                    if let Some(watch) = watch.as_mut() {
                        watch.frame(&client, &f);
                    }
                    frames += 1;
                    if let Some(t) = client.render_pose(f.frame_index) {
                        posed += 1;
                        let before = gaze_wanted.swap(t.gaze_wanted, Ordering::Relaxed);
                        if before != t.gaze_wanted {
                            println!("WANTED t={:.6} gaze={}", unix_s(), t.gaze_wanted);
                        }
                        // The first frame's shape, and each change with the frame's index.
                        if shape.replace(t.shape) != Some(t.shape) {
                            let ([x, y], i) = (t.shape, f.frame_index);
                            println!("SHAPE t={:.6} i={i} x={x} y={y}", unix_s());
                        }
                    }
                    if first.set(started.elapsed()).is_ok() {
                        println!("FIRST t={:.6}", unix_s());
                    }
                }
                Err(PunktfunkError::NoFrame) => {}
                Err(e) => {
                    eprintln!("vr-smoke: session ended: {e:?}");
                    break;
                }
            }
        }
        ended.store(true, Ordering::Relaxed);
        if let Some(states) = states {
            states.join().expect("the state thread");
        }
    });
    let words = client.end_reject_words().map(|w| w.reason_id.clone());
    println!(
        "RESULT frames={frames} posed={posed} first_frame_ms={} ended={words:?}",
        first.get().map_or(0, |d| d.as_millis())
    );
    if let Some(watch) = &watch {
        println!(
            "WATCH epochs={} late={} skipped={} {}",
            watch.epochs,
            watch.late,
            watch.skipped,
            watch.per_format()
        );
        println!(
            "LEAD frames={} ahead_of_arrival_ms {} ahead_of_stamp_ms {}",
            watch.leads.len(),
            spread_ms(watch.leads.iter().map(|l| l[0]).collect()),
            spread_ms(watch.leads.iter().map(|l| l[1]).collect())
        );
    }
    if !drop_only {
        client.disconnect_quit();
    }
    drop(client);
}

/// A format as a log field: codec, bit depth, CICP colour, chroma.
fn describe(f: &punktfunk_core::quic::VideoFormat) -> String {
    format!(
        "{:?}/{}bit/cicp={:?}/chroma={}",
        f.codec,
        f.bit_depth,
        f.color.cicp(),
        f.chroma_format
    )
}

fn range_name(r: Option<DynamicRange>) -> &'static str {
    match r {
        Some(DynamicRange::Sdr) => "sdr",
        Some(DynamicRange::Pq) => "pq",
        None => "none",
    }
}

/// p10, p50 and p90 of nanoseconds, as milliseconds.
fn spread_ms(mut ns: Vec<i64>) -> String {
    ns.sort_unstable();
    let at = |q: usize| {
        ns.get(ns.len() * q / 100)
            .map_or(f64::NAN, |v| *v as f64 / 1e6)
    };
    format!("p10={:.2} p50={:.2} p90={:.2}", at(10), at(50), at(90))
}

/// The frame before the one being read.
struct Seen {
    received_ns: u64,
    index: u32,
    epoch: u8,
}

impl Seen {
    /// Nanoseconds from this frame's arrival to the next one's, and the indices between them.
    fn until(&self, received_ns: u64, index: u32) -> (u64, u64) {
        let gap = received_ns.saturating_sub(self.received_ns);
        (
            gap,
            u64::from(index.wrapping_sub(self.index).saturating_sub(1)),
        )
    }
}

/// What `--hdr`, `--codec` and `--dump` read off the frames: arrivals, epochs, ranges.
struct Watch {
    dir: Option<PathBuf>,
    keep: u32,
    /// The epoch's dump file and the frames still to go into it.
    file: Option<(std::fs::File, u32)>,
    last: Option<Seen>,
    epochs: u32,
    /// Frames that arrived over [`LATE`] after the one before, in the same epoch.
    late: u64,
    /// Frame indices missing between two frames, summed.
    skipped: u64,
    /// Frames per format, in the order the formats came.
    counts: Vec<(String, u64)>,
    /// From each frame's arrival, and from its stamp, to the moment SteamVR predicted it for, in
    /// ns of the host's clock.
    leads: Vec<[i64; 2]>,
}

impl Watch {
    fn new(dir: Option<PathBuf>, keep: u32) -> Watch {
        if let Some(dir) = &dir {
            std::fs::create_dir_all(dir).expect("create the dump folder");
        }
        Watch {
            dir,
            keep,
            file: None,
            last: None,
            epochs: 0,
            late: 0,
            skipped: 0,
            counts: Vec::new(),
            leads: Vec::new(),
        }
    }

    fn per_format(&self) -> String {
        let rows: Vec<String> = self
            .counts
            .iter()
            .map(|(f, n)| format!("{f}={n}"))
            .collect();
        rows.join(" ")
    }

    fn frame(&mut self, client: &NativeClient, f: &Frame) {
        let format = client.video_format();
        let trailer = client.render_pose(f.frame_index);
        let range = trailer.map(|t| t.range);
        if let Some(t) = trailer {
            let arrived = f.received_ns as i64 + client.clock_offset_now_ns();
            let ahead_of = |ns: i64| t.predicted_ns as i64 - ns;
            self.leads
                .push([ahead_of(arrived), ahead_of(f.pts_ns as i64)]);
        }
        let name = format!(
            "{:?}/{}bit/{}",
            format.codec,
            format.bit_depth,
            range_name(range)
        );
        let new_epoch = self.last.as_ref().is_none_or(|l| l.epoch != f.epoch);
        let since = self
            .last
            .as_ref()
            .map(|last| (last.epoch, last.until(f.received_ns, f.frame_index)));
        if let Some((_, (gap, skipped))) = since {
            self.late += u64::from(!new_epoch && gap > LATE.as_nanos() as u64);
            self.skipped += skipped;
        }
        if new_epoch {
            self.epochs += 1;
            println!(
                "EPOCH t={:.6} ep={} index={} new_format={} {}",
                f.received_ns as f64 / 1e9,
                f.epoch,
                f.frame_index,
                f.new_format.is_some(),
                describe(&format)
            );
            if let Some((from, (gap, skipped))) = since {
                println!(
                    "SWITCH ep={from}->{} gap_ms={:.1} skipped={skipped}",
                    f.epoch,
                    gap as f64 / 1e6
                );
            }
            self.file = self.dir.as_ref().map(|dir| {
                let ext = if format.codec == Codec::H265 {
                    "hevc"
                } else {
                    "au"
                };
                let path = dir.join(format!(
                    "e{:02}-{:?}-{}bit-{}.{ext}",
                    self.epochs,
                    format.codec,
                    format.bit_depth,
                    range_name(range)
                ));
                (
                    std::fs::File::create(path).expect("create the dump"),
                    self.keep,
                )
            });
        }
        match self.counts.iter_mut().find(|(n, _)| *n == name) {
            Some((_, n)) => *n += 1,
            None => self.counts.push((name, 1)),
        }
        println!(
            "F t={:.6} i={} ep={} n={} fl={:#x} bits={} r={}",
            f.received_ns as f64 / 1e9,
            f.frame_index,
            f.epoch,
            f.data.len(),
            f.flags,
            format.bit_depth,
            range_name(range)
        );
        if let Some((file, left)) = self.file.as_mut().filter(|(_, left)| *left > 0) {
            if format.codec != Codec::H265 {
                file.write_all(&(f.data.len() as u32).to_le_bytes())
                    .expect("write the dump");
            }
            file.write_all(&f.data).expect("write the dump");
            *left -= 1;
        }
        self.last = Some(Seen {
            received_ns: f.received_ns,
            index: f.frame_index,
            epoch: f.epoch,
        });
    }
}

/// The VR state this client sends, and the row it plays.
struct Scene<'a> {
    client: &'a NativeClient,
    /// Hands and controllers go out beside the head, and the row plays.
    controllers: bool,
    born: Instant,
    steps: Vec<Step>,
    /// Where the pose phases start in the row, in ms.
    poses_from_ms: Option<u64>,
    /// Where the row ends, in ms; `None` goes on until the session does.
    end_ms: Option<u64>,
    held: [Controller; 2],
    /// Datagrams sent: complete ones, then the controllers' alone.
    sent: [u64; 2],
    /// How far before now a state's moment is stamped, in ns.
    lead_ns: u64,
    /// The made gaze, and whether the host asks for one.
    look: Option<(Look, &'a AtomicBool)>,
    /// When the next `GAZE` line is due, on the session clock.
    gaze_line_ns: u64,
}

impl<'a> Scene<'a> {
    /// `kind`: the controllers' row; `None` sends no controllers. `look`: the made gaze, and
    /// whether the host asks for one. `lead_ns`: see [`state`].
    fn new(
        client: &'a NativeClient,
        kind: Option<Kind>,
        look: Option<(Look, &'a AtomicBool)>,
        lead_ns: u64,
    ) -> Self {
        let mut steps = Vec::new();
        let inputs_end = matches!(kind, Some(Kind::Inputs | Kind::All)).then(|| inputs(&mut steps));
        let poses_from_ms =
            matches!(kind, Some(Kind::Poses | Kind::All)).then(|| inputs_end.unwrap_or(0));
        let end_ms = match kind {
            None | Some(Kind::Rest) => None,
            _ => Some(poses_from_ms.map_or(inputs_end.unwrap_or(0), |from| from + 33_000)),
        };
        let held = [0, 1].map(|hand| Controller {
            model: VR_MODEL_PSVR2_SENSE,
            plays: plays::PULSES | plays::TRIGGER_EFFECTS,
            // The hands differ, so a swapped hand shows.
            charge: Some([80, 55][hand]),
            power: [Power::Battery, Power::Charging][hand],
            ..Controller::default()
        });
        steps.sort_by_key(|s| s.at_ms);
        Scene {
            client,
            controllers: kind.is_some(),
            born: Instant::now(),
            steps,
            poses_from_ms,
            end_ms,
            held,
            sent: [0; 2],
            lead_ns,
            look,
            gaze_line_ns: 0,
        }
    }

    /// The wait file says SteamVR's dashboard is open and holds the input focus: the row opens
    /// with a left PS press that closes it, and starts 2 s later.
    fn close_dashboard(&mut self) {
        const LEAD_MS: u64 = 2_000;
        for s in &mut self.steps {
            s.at_ms += LEAD_MS;
        }
        self.poses_from_ms = self.poses_from_ms.map(|from| from + LEAD_MS);
        self.end_ms = self.end_ms.map(|e| e + LEAD_MS);
        let ps = |at_ms, op, label: &str| Step {
            at_ms,
            hand: 0,
            op,
            label: label.into(),
            at_once: true,
        };
        self.steps.insert(
            0,
            ps(
                250,
                Op::Release(button::SYSTEM),
                "system release close-dashboard",
            ),
        );
        self.steps.insert(
            0,
            ps(0, Op::Press(button::SYSTEM), "system press close-dashboard"),
        );
    }

    /// Send a state every refresh from connect on. The controllers' row starts at the first frame, after
    /// `wait_file` exists, or after 5 s when there is none.
    fn run(
        mut self,
        first: &OnceLock<Duration>,
        ended: &AtomicBool,
        deadline: Instant,
        wait_file: Option<&str>,
        wait_s: u64,
    ) {
        let (mut row, mut seen_first): (Option<Instant>, Option<Instant>) = (None, None);
        let (mut next_refresh, mut next_step) = (Instant::now(), 0);
        let mut shown_phase = None;
        println!("BORN t={:.6}", unix_s() - self.born.elapsed().as_secs_f64());
        while !ended.load(Ordering::Relaxed) && Instant::now() < deadline {
            let now = Instant::now();
            if self.controllers && row.is_none() && first.get().is_some() {
                let waited = now.duration_since(*seen_first.get_or_insert(now));
                let ready = match wait_file {
                    Some(f) => std::path::Path::new(f).exists(),
                    None => waited > Duration::from_secs(5),
                };
                if ready || waited > Duration::from_secs(wait_s) {
                    println!("ROW start t={:.6} file_there={ready}", unix_s());
                    row = Some(now);
                    let dash = wait_file.and_then(|f| std::fs::read_to_string(f).ok());
                    if dash.is_some_and(|d| d.contains("dash=1")) {
                        self.close_dashboard();
                    }
                }
            }
            let ms = row.map(|r| now.duration_since(r).as_millis() as u64);
            let phase = self.phase(ms);
            if shown_phase != Some(phase) {
                println!("PHASE t={:.6} {phase:?}", unix_s());
                shown_phase = Some(phase);
            }
            while let Some(ms) = ms.filter(|_| next_step < self.steps.len()) {
                if self.steps[next_step].at_ms > ms {
                    break;
                }
                self.apply(next_step, phase);
                next_step += 1;
            }
            if self
                .end_ms
                .is_some_and(|end| ms.is_some_and(|ms| ms > end + 3_000))
            {
                break;
            }
            if now >= next_refresh {
                next_refresh =
                    (next_refresh + REFRESH).max(now.checked_sub(REFRESH).unwrap_or(now));
                if phase != Phase::Silent {
                    self.send(phase, true);
                }
            }
            while let Ok((hand, out)) = self.client.next_vr_output(Duration::ZERO) {
                println!(
                    "OUT t={:.6} hand={} pulse={} hz={:.2} amp={:.3} remaining_us={} effect={}",
                    unix_s(),
                    ["L", "R"][hand as usize],
                    out.pulse,
                    out.frequency_hz,
                    out.amplitude,
                    out.remaining_us,
                    out.trigger_effect
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>(),
                );
            }
            std::thread::sleep(Duration::from_micros(300));
        }
        ended.store(true, Ordering::Relaxed);
        println!(
            "SENT complete={} controllers_only={}",
            self.sent[0], self.sent[1]
        );
    }

    fn phase(&self, ms: Option<u64>) -> Phase {
        let into = ms
            .zip(self.poses_from_ms)
            .and_then(|(ms, from)| ms.checked_sub(from));
        match into.map(|ms| ms / 1_000) {
            Some(6..=10) => Phase::RightGone,
            Some(16..=20) => Phase::LeftRotationOnly,
            Some(24..=26) => Phase::Silent,
            _ => Phase::Moving,
        }
    }

    /// Apply a step to the held controllers and leave it at once when it asks.
    fn apply(&mut self, i: usize, phase: Phase) {
        let Step {
            hand, op, at_once, ..
        } = self.steps[i];
        let c = &mut self.held[hand];
        change(c, op);
        println!(
            "STEP {i} t={:.6} hand={} {} edges={:?} touched={:#04x} trigger={:.2} stick={:?} at_once={at_once}",
            unix_s(),
            ["L", "R"][hand],
            self.steps[i].label,
            c.edges.0,
            c.touched,
            c.trigger,
            c.stick,
        );
        if at_once {
            self.send(phase, false);
        }
    }

    /// One datagram: a complete state, with the made gaze while the host asks for one, or the
    /// controllers alone.
    fn send(&mut self, phase: Phase, complete: bool) {
        let now = (wall_clock_ns() as i64 + self.client.clock_offset_now_ns()) as u64;
        let held = self.controllers.then_some(&self.held);
        let t = complete.then(|| self.born.elapsed().as_secs_f64());
        let mut state = state(held, phase, t, now, self.lead_ns);
        let look = self
            .look
            .filter(|(_, wanted)| wanted.load(Ordering::Relaxed));
        if let Some(((look, _), t)) = look.zip(t) {
            state.gaze = Some(look.eyes(t, now));
            if now >= self.gaze_line_ns {
                self.gaze_line_ns = now + 1_000_000_000;
                let [right, up] = look.at(t);
                println!(
                    "GAZE t={:.6} made={look:?} right_deg={right:.2} up_deg={up:.2} measured_ns={now}",
                    unix_s()
                );
            }
        }
        if self.client.send_vr_state(&state).is_ok() {
            self.sent[usize::from(!complete)] += 1;
        }
    }
}

/// What goes out at `now`: a complete state at second `t` of the paths, or without `t` the
/// controllers alone. With no controller `held` there are no hands either. The state's moment
/// is stamped `lead_ns` before `now`; a controller's `reported_ns` stays `now`.
fn state(
    held: Option<&[Controller; 2]>,
    phase: Phase,
    t: Option<f64>,
    now: u64,
    lead_ns: u64,
) -> State {
    let shown = [
        phase != Phase::Silent,
        !matches!(phase, Phase::RightGone | Phase::Silent),
    ]
    .map(|shown| shown && held.is_some());
    let mut state = State {
        controllers: [0, 1].map(|h| {
            held.filter(|_| shown[h]).map(|held| Controller {
                reported_ns: now,
                ..held[h]
            })
        }),
        ..State::default()
    };
    if let Some(t) = t {
        let left = match phase {
            Phase::LeftRotationOnly => Tracking::RotationOnly,
            _ => Tracking::Tracked,
        };
        state.moment = Some(Moment {
            pose_ns: now.saturating_sub(lead_ns),
            photon_latency_us: 0,
        });
        state.head = Some(Head {
            pose: body(t, head_path, Tracking::Tracked),
            lens_distance_m: 0.063,
        });
        state.hands = [
            shown[0].then(|| body(t, hand_path(0), left)),
            shown[1].then(|| body(t, hand_path(1), Tracking::Tracked)),
        ];
    }
    state
}

/// What a step does to a controller.
fn change(c: &mut Controller, op: Op) {
    match op {
        Op::Touch(b, on) => c.touched = (c.touched & !(1 << b)) | (u8::from(on) << b),
        Op::Press(b) | Op::Release(b) => {
            c.edges.0[b] = c.edges.0[b].wrapping_add(1);
            let down = f32::from(u8::from(c.edges.held(b)));
            match b {
                button::TRIGGER => c.trigger = down,
                button::GRIP => c.grip = down,
                _ => {}
            }
        }
        Op::Tap(b) => c.edges.0[b] = c.edges.0[b].wrapping_add(2),
        Op::Stick(x, y) => c.stick = [x, y],
        Op::Trigger(v) => c.trigger = v,
        Op::Near(v) => (c.trigger_near, c.grip_near) = (v, v),
    }
}

/// The row of inputs, and the ms it ends at. Each hand in turn, each button as: a long press, a
/// 20 ms tap, a 3 ms tap that leaves in two datagrams, and a 3 ms tap only the next refresh
/// carries. Then both hands at once: stick, trigger travel and proximity.
fn inputs(steps: &mut Vec<Step>) -> u64 {
    let mut at = 0;
    let mut add = |at_ms: u64, hand: usize, op: Op, label: String, at_once: bool| {
        steps.push(Step {
            at_ms,
            hand,
            op,
            label,
            at_once,
        });
    };
    for hand in 0..2 {
        for (name, b, touch) in BUTTONS {
            let l = |what: &str| format!("{name} {what}");
            if touch {
                add(at, hand, Op::Touch(b, true), l("touch on"), true);
            }
            add(at + 100, hand, Op::Press(b), l("press long"), true);
            add(at + 350, hand, Op::Release(b), l("release long"), true);
            if b == button::SYSTEM {
                // The first long press opens SteamVR's dashboard, the second closes it.
                add(at + 2_850, hand, Op::Press(b), l("press long 2"), true);
                add(at + 3_100, hand, Op::Release(b), l("release long 2"), true);
                at += 5_000;
            }
            if touch {
                add(at + 400, hand, Op::Touch(b, false), l("touch off"), true);
            }
            add(at + 500, hand, Op::Press(b), l("press 20ms"), true);
            add(at + 520, hand, Op::Release(b), l("release 20ms"), true);
            add(at + 700, hand, Op::Press(b), l("press 3ms"), true);
            add(at + 703, hand, Op::Release(b), l("release 3ms"), true);
            add(at + 900, hand, Op::Tap(b), l("tap 3ms refresh only"), false);
            at += 1_100;
        }
    }
    let quarter = |n: i32| n as f32 * 0.25;
    for hand in 0..2 {
        for (k, n) in (0..=4).chain((-4..4).rev()).chain(-3..=0).enumerate() {
            let k = 100 * k as u64;
            add(
                at + k,
                hand,
                Op::Stick(quarter(n), 0.0),
                format!("stick x {}", quarter(n)),
                false,
            );
            add(
                at + 1_800 + k,
                hand,
                Op::Stick(0.0, quarter(n)),
                format!("stick y {}", quarter(n)),
                false,
            );
        }
        for k in 0..=10u8 {
            let v = f32::from(k) / 10.0;
            let ms = u64::from(k);
            add(
                at + 3_600 + 50 * ms,
                hand,
                Op::Trigger(v),
                format!("trigger {v:.1}"),
                false,
            );
            add(
                at + 4_300 + 50 * ms,
                hand,
                Op::Trigger(1.0 - v),
                format!("trigger {:.1}", 1.0 - v),
                false,
            );
            add(
                at + 5_000 + 100 * ms,
                hand,
                Op::Near(v),
                format!("near {v:.1}"),
                false,
            );
        }
        add(at + 6_200, hand, Op::Near(0.0), "near 0.0".into(), false);
    }
    at + 7_000
}

/// The head's place in metres and its yaw in radians at second `t`.
fn head_path(t: f64) -> ([f64; 3], f64) {
    (
        [0.0, 1.6 + 0.02 * (0.7 * t).sin(), 0.0],
        0.35 * (0.4 * t).sin(),
    )
}

/// A hand's place and yaw: a slow loop either side of the head, each hand out of step.
fn hand_path(hand: usize) -> impl Fn(f64) -> ([f64; 3], f64) {
    let side = [-1.0, 1.0][hand];
    move |t| {
        let p = side * 1.3;
        let place = [
            side * 0.25 + 0.05 * (0.9 * t + p).sin(),
            1.15 + 0.06 * (0.6 * t + p).sin(),
            -0.30 + 0.05 * (0.5 * t).cos(),
        ];
        (place, -side * 0.5 * (0.5 * t + p).sin())
    }
}

/// A pose on a path, its velocities from the path's slope.
fn body(t: f64, path: impl Fn(f64) -> ([f64; 3], f64), tracking: Tracking) -> BodyPose {
    let (place, yaw) = path(t);
    let (before, after) = (path(t - 0.005), path(t + 0.005));
    BodyPose {
        position: place.map(|x| x as f32),
        orientation: [(yaw / 2.0).cos() as f32, 0.0, (yaw / 2.0).sin() as f32, 0.0],
        linear_velocity: [0, 1, 2].map(|i| ((after.0[i] - before.0[i]) / 0.01) as f32),
        angular_velocity: [0.0, ((after.1 - before.1) / 0.01) as f32, 0.0],
        tracking,
    }
}

fn unix_s() -> f64 {
    wall_clock_ns() as f64 / 1e9
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame's arrival after another's: the time between them, and the frame indices that
    /// never came, also across the index's wrap.
    #[test]
    fn a_switch_names_its_gap_and_the_frames_it_skipped() {
        let last = Seen {
            received_ns: 1_000_000_000,
            index: 40,
            epoch: 1,
        };
        assert_eq!(last.until(1_011_000_000, 41), (11_000_000, 0));
        assert_eq!(last.until(1_190_000_000, 44), (190_000_000, 3));
        let wrapped = Seen {
            index: u32::MAX,
            ..last
        };
        assert_eq!(wrapped.until(1_011_000_000, 0), (11_000_000, 0));
        assert_eq!(wrapped.until(1_011_000_000, 2), (11_000_000, 2));
    }

    /// Two numbers from 0 to 1 are a shape, and nothing else is one.
    #[test]
    fn a_strongest_shape_is_two_numbers_from_0_to_1() {
        assert_eq!(shape_of("1,0.8"), Some([1.0, 0.8]));
        for bad in ["", "1", "1,", "1,0.8,0", "1.01,0", "0,-0.1", "NaN,0", "x,y"] {
            assert_eq!(shape_of(bad), None, "{bad}");
        }
    }

    /// Four finite numbers are a window, and nothing else is one.
    #[test]
    fn a_window_is_four_finite_tangents() {
        let psvr2 = Some([-1.8418, 0.9490, -1.3270, 1.3270]);
        assert_eq!(window_of("-1.8418,0.9490,-1.3270,1.3270"), psvr2);
        for bad in [
            "",
            "-1,1,-1",
            "-1,1,-1,1,0",
            "NaN,1,-1,1",
            "-1,inf,-1,1",
            "x,1,-1,1",
        ] {
            assert_eq!(window_of(bad), None, "{bad}");
        }
    }

    /// Without controllers a tracked head goes out alone; with them both hands and both
    /// controllers go beside it.
    #[test]
    fn a_head_goes_out_with_or_without_controllers() {
        let held = [Controller::default(); 2];
        for held in [None, Some(&held)] {
            let s = state(held, Phase::Moving, Some(1.0), 7, 0);
            let head = s.head.expect("a head").pose;
            assert_eq!(head.tracking, Tracking::Tracked);
            let beside = s.hands.map(|h| h.is_some());
            assert_eq!(beside, [held.is_some(); 2]);
            assert_eq!(s.controllers.map(|c| c.is_some()), beside);
        }
    }

    /// A lead moves the state's moment and nothing else: the poses are those of the same second
    /// and a controller still reports at `now`.
    #[test]
    fn a_lead_stamps_the_moment_earlier_and_leaves_the_rest() {
        let held = [Controller::default(); 2];
        let at = |lead_ns| {
            state(
                Some(&held),
                Phase::Moving,
                Some(1.0),
                5_000_000_000,
                lead_ns,
            )
        };
        let (plain, led) = (at(0), at(40_000_000));
        assert_eq!(plain.moment.expect("a moment").pose_ns, 5_000_000_000);
        assert_eq!(led.moment.expect("a moment").pose_ns, 4_960_000_000);
        assert_eq!(
            State {
                moment: plain.moment,
                ..led
            },
            plain
        );
        let reported = |s: State| s.controllers.map(|c| c.map(|c| c.reported_ns));
        assert_eq!(reported(led), [Some(5_000_000_000); 2]);
    }

    /// The middle of both made eyes, and the left eye alone, point where the printed line says.
    /// Each is a unit vector. The eyes turn inward, `none` holds no valid eye, and each carries its
    /// time.
    #[test]
    fn a_made_gaze_points_where_its_line_says() {
        for (look, count) in [(Look::Walk, 2), (Look::Fixed, 2), (Look::Left, 1)] {
            for t in [0.0, 1.0, 3.5, 6.0] {
                let made = look.eyes(t, 7);
                assert_eq!(made.measured_ns, 7);
                let seen: Vec<Vec3> = made.eyes.iter().filter_map(|e| e.gaze).collect();
                assert_eq!(seen.len(), count);
                for [x, y, z] in &seen {
                    let length = (x * x + y * y + z * z).sqrt();
                    assert!((length - 1.0).abs() < 1e-6, "{length}");
                }
                if let [left, right] = seen[..] {
                    assert!(left[0] > right[0], "inward");
                }
                let [x, y, z] = [0, 1, 2].map(|i| seen.iter().map(|g| f64::from(g[i])).sum());
                let got = [f64::atan2(x, -z), f64::atan2(y, x.hypot(z))].map(f64::to_degrees);
                let want = look.at(t);
                let close = (0..2).all(|i| (got[i] - want[i]).abs() < 0.01);
                assert!(close, "{look:?} at {t} s: {got:?}, not {want:?}");
            }
        }
        assert_eq!(Look::Fixed.at(3.0), [10.0, 5.0]);
        let none = Look::None.eyes(1.0, 7);
        assert_eq!((none.eyes, none.measured_ns), ([Eye::default(); 2], 7));
    }

    /// The row leaves every button up, every finger off and every axis at rest, and no press of
    /// any button is missing.
    #[test]
    fn the_row_ends_at_rest() {
        let mut steps = Vec::new();
        let end = inputs(&mut steps);
        steps.sort_by_key(|s| s.at_ms);
        let mut held = [Controller::default(); 2];
        for s in &steps {
            assert!(s.at_ms < end);
            change(&mut held[s.hand], s.op);
        }
        for c in held {
            assert!(c.edges.0.iter().all(|e| e % 2 == 0), "{:?}", c.edges);
            assert_eq!(c.touched, 0);
            let rest = (c.stick, c.trigger, c.grip, c.trigger_near, c.grip_near);
            assert_eq!(rest, ([0.0; 2], 0.0, 0.0, 0.0, 0.0));
            // Eight edges for each button, and two more for PS's second long press.
            let counts: Vec<u8> = BUTTONS.iter().map(|(_, b, _)| c.edges.0[*b]).collect();
            assert_eq!(counts, [8, 8, 8, 8, 8, 8, 10]);
        }
    }
}
