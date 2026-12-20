//! A VR session from the command line: dial with the VR bit and a headset, count frames and
//! the frames that carry a render pose, then end as the user's stop does, or as a drop with
//! `--drop`. No decode, no presentation. Writes a new identity to `CERT` and `KEY` when they
//! do not exist, so a host can trust it.
//!
//! Usage: `vr-smoke <host> <port> <CERT> <KEY> [seconds] [--drop] [--controllers[=KIND]]
//! [--wait-file PATH] [--wait-s N]`
//!
//! `--controllers` sends VR state from connect on: a head and both hands that move slowly, and
//! both controllers. 5 s after the first frame a row of steps starts. `KIND` is `rest` (no step),
//! `inputs` (every button, stick, trigger, grip and proximity in turn), `poses` (a hand absent,
//! a hand rotation-only, all silent for a while) or `all`, the default. Each step prints a
//! `STEP` line, each VR output the host sends an `OUT` line, both with Unix seconds. With
//! `--wait-file` the row waits for that file instead, at most `--wait-s` seconds (45). A file
//! that holds `dash=1` says SteamVR's dashboard is open, and the row closes it first.

use punktfunk_core::client::{ConnectParams, NativeClient};
use punktfunk_core::quic::v2::registry::VR_MODEL_PSVR2_SENSE;
use punktfunk_core::quic::v2::vr::{
    button, plays, BodyPose, Controller, Head, Moment, Power, State, Tracking, VrHeadset,
};
use punktfunk_core::quic::wall_clock_ns;
use punktfunk_core::{Mode, PunktfunkError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// One state a refresh at 90 Hz.
const REFRESH: Duration = Duration::from_micros(11_111);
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

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let kind = args.iter().find_map(|a| match a.as_str() {
        "--controllers=rest" => Some(Some(Kind::Rest)),
        "--controllers=inputs" => Some(Some(Kind::Inputs)),
        "--controllers=poses" => Some(Some(Kind::Poses)),
        "--controllers" | "--controllers=all" => Some(Some(Kind::All)),
        a => a.starts_with("--controllers").then_some(None),
    });
    if args.len() < 5 || kind == Some(None) {
        eprintln!(
            "usage: vr-smoke <host> <port> <CERT> <KEY> [seconds] [--drop] [--controllers[=KIND]] \
             [--wait-file PATH] [--wait-s N]"
        );
        std::process::exit(2);
    }
    let host = args[1].clone();
    let port: u16 = args[2].parse().expect("port");
    let (cert, key) = (&args[3], &args[4]);
    let drop_only = args.iter().any(|a| a == "--drop");
    let kind = kind.flatten();
    let after = |flag: &str| {
        let at = args.iter().position(|a| a == flag)?;
        args.get(at + 1).cloned()
    };
    let wait_file = after("--wait-file");
    let wait_s: u64 = after("--wait-s").and_then(|s| s.parse().ok()).unwrap_or(45);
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
        let written = opts.open(key).and_then(|mut f| {
            use std::io::Write;
            f.write_all(k.as_bytes())
        });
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
        projection: [[-1.2, 1.0, -1.1, 1.1], [-1.0, 1.2, -1.1, 1.1]],
        eye_offset: [[-0.032, 0.0, 0.0], [0.032, 0.0, 0.0]],
        refresh_mhz: vec![90_000, 120_000],
        peak_over_sdr_white: 1.0,
        gaze: false,
    };
    let started = Instant::now();
    let client = match NativeClient::connect(ConnectParams {
        vr: Some(headset),
        identity: Some(identity),
        name: Some("vr-smoke".into()),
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
    let deadline = Instant::now() + Duration::from_secs(secs);
    let first = OnceLock::<Duration>::new();
    let ended = AtomicBool::new(false);
    let (mut frames, mut posed) = (0u64, 0u64);
    std::thread::scope(|s| {
        let states = kind.map(|kind| {
            let scene = Scene::new(&client, kind);
            let (first, ended, wait) = (&first, &ended, wait_file.as_deref());
            s.spawn(move || scene.run(first, ended, deadline, wait, wait_s))
        });
        while Instant::now() < deadline && !ended.load(Ordering::Relaxed) {
            match client.next_frame(Duration::from_millis(100)) {
                Ok(f) => {
                    frames += 1;
                    posed += u64::from(client.render_pose(f.frame_index).is_some());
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
    if !drop_only {
        client.disconnect_quit();
    }
    drop(client);
}

/// The VR state this client sends, and the row it plays.
struct Scene<'a> {
    client: &'a NativeClient,
    born: Instant,
    steps: Vec<Step>,
    /// Where the pose phases start in the row, in ms.
    poses_from_ms: Option<u64>,
    /// Where the row ends, in ms; `None` goes on until the session does.
    end_ms: Option<u64>,
    held: [Controller; 2],
    /// Datagrams sent: complete ones, then the controllers' alone.
    sent: [u64; 2],
}

impl<'a> Scene<'a> {
    fn new(client: &'a NativeClient, kind: Kind) -> Self {
        let mut steps = Vec::new();
        let inputs_end = matches!(kind, Kind::Inputs | Kind::All).then(|| inputs(&mut steps));
        let poses_from_ms =
            matches!(kind, Kind::Poses | Kind::All).then(|| inputs_end.unwrap_or(0));
        let end_ms = match kind {
            Kind::Rest => None,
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
            born: Instant::now(),
            steps,
            poses_from_ms,
            end_ms,
            held,
            sent: [0; 2],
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

    /// Send a state every refresh from connect on. The row starts at the first frame, after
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
            if row.is_none() && first.get().is_some() {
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

    /// One datagram: a complete state, or the controllers alone.
    fn send(&mut self, phase: Phase, complete: bool) {
        let now = (wall_clock_ns() as i64 + self.client.clock_offset_now_ns()) as u64;
        let shown = [
            phase != Phase::Silent,
            !matches!(phase, Phase::RightGone | Phase::Silent),
        ];
        let mut state = State {
            controllers: [0, 1].map(|h| {
                shown[h].then_some(Controller {
                    reported_ns: now,
                    ..self.held[h]
                })
            }),
            ..State::default()
        };
        if complete {
            let t = self.born.elapsed().as_secs_f64();
            let left = match phase {
                Phase::LeftRotationOnly => Tracking::RotationOnly,
                _ => Tracking::Tracked,
            };
            state.moment = Some(Moment {
                pose_ns: now,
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
        if self.client.send_vr_state(&state).is_ok() {
            self.sent[usize::from(!complete)] += 1;
        }
    }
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
