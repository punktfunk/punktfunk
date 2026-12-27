//! Whole sessions without a calibration file, through [`Hands`] and its learner thread: packets in,
//! places and files out. Cameras, hands and lights are those of `learn_tests.rs`, put into the
//! packets a headset and two controllers would send. No recording is needed.
//!
//! The learner thread runs beside the test. [`Session::learn`] waits for it after each exposure, so
//! what is learned does not depend on the machine's speed.

use std::path::PathBuf;
use std::time::Duration;

use super::calibration::tests::FACTORY;
use super::learn_tests::{eyes, spoiled, turned, Play, USUAL};
use super::of_headset::tests::{headset, record};
use super::of_headset::CAMERA0;
use super::solver_tests::{reading_of, rig};
use super::tests::{moving_report, status_report, T0};
use super::tracking_log::tests::number;
use super::*;

const EXPOSURE_NS: i64 = 16_683_000;
const REPORT_NS: i64 = 15 * MS;
/// How long a light report and a controller's report take to the host.
const LIGHTS_WAY_NS: i64 = 9 * MS;
const REPORT_WAY_NS: i64 = 2 * MS;
/// How long before its arrival a report is taken to be read: the way of the lights, and how late a
/// controller's motion clock runs.
const READ_BEFORE_NS: i64 = LIGHTS_WAY_NS + 7_500_000;

/// A directory of its own under the system's, removed at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        // Tests of one process run at once, and two may ask for one name.
        static MADE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("pf-rig-{name}-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        Dir(dir)
    }

    fn files(&self) -> Vec<PathBuf> {
        let Ok(all) = std::fs::read_dir(&self.0) else {
            return Vec::new();
        };
        let all = all.map(|f| f.unwrap().path());
        let mut all: Vec<PathBuf> = all.filter(|f| f.is_file()).collect();
        all.sort();
        all
    }

    /// The one file in it, as JSON.
    fn json(&self) -> serde_json::Value {
        let files = self.files();
        assert_eq!(files.len(), 1, "{files:?}");
        serde_json::from_slice(&std::fs::read(&files[0]).unwrap()).unwrap()
    }

    fn put(&self, json: &serde_json::Value) {
        std::fs::write(&self.files()[0], serde_json::to_vec(json).unwrap()).unwrap();
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A made-up headset: what its factory says, and where its cameras really look.
pub(crate) struct Made {
    pub(crate) factory: CameraCalibration,
    /// Where the pose record's places put camera 0 in the head, before word 88 is taken back.
    camera0: Rigid,
    /// Those places: cameras 0, 2 and 3 in the head.
    places: [[f64; 3]; 3],
    play: Play,
}

/// `number` tells two headsets apart: by one number of a lens.
pub(crate) fn made(number: usize) -> Made {
    let mut camera0 = CAMERA0;
    camera0.p[0] += 0.005;
    let at = spoiled(&USUAL).map(|eye| camera0.compose(eye.at));
    let mut factory = headset(at);
    factory.lenses[1].distortion[3] += number as f64 * 1e-6;
    let own = FactoryRig::new(&factory).unwrap().rig;
    let mut rig = Rig {
        grip: own.grip,
        ..rig()
    };
    rig.calibration.controllers = own.calibration.controllers.clone();
    for c in &mut rig.calibration.cameras {
        c.lens = own.calibration.cameras[0].moved_onto;
    }
    let mut truth = eyes();
    for (eye, size) in truth.iter_mut().zip(USUAL.size) {
        eye.size = size;
    }
    Made {
        factory,
        camera0,
        places: [at[0].p, at[2].p, at[3].p],
        play: Play {
            rig,
            truth,
            ..Play::default()
        },
    }
}

/// The light report of these lights, whose centres are on the lens lights are moved onto.
fn light_packet(time_us: u32, lens: &[f64; 8], lights: &[Vec<sys::Light>; 4]) -> Vec<u8> {
    let mut b = vec![0; crate::LIGHT_REPORT_SIZE];
    b[..2].copy_from_slice(b"LD");
    b[8..12].copy_from_slice(&time_us.to_le_bytes());
    for (c, lights) in lights.iter().enumerate() {
        let camera = 64 + c * 9220;
        b[camera] = lights.len() as u8;
        for (n, light) in lights.iter().enumerate() {
            let at = camera + 3 + n * 36;
            let part = f64::from(1u32 << 16);
            let mut put = |o: usize, v: &[u8]| b[at + o..at + o + v.len()].copy_from_slice(v);
            put(13, &(part as u32).to_le_bytes());
            let px = in_report(lens, [f64::from(light.x), f64::from(light.y)]);
            for (v, edge, sum) in [(px[0], 5, 17), (px[1], 9, 21)] {
                put(edge, &(v.floor() as u16).to_le_bytes());
                put(sum, &(((v - v.floor()) * part) as u32).to_le_bytes());
            }
        }
    }
    b
}

/// The pixel that [`calibration::move_light`] moves to `px`.
fn in_report(lens: &[f64; 8], px: [f64; 2]) -> [f64; 2] {
    let d = [(px[0] - lens[2]) / lens[0], (px[1] - lens[3]) / lens[1]];
    let r = d[0].hypot(d[1]).max(1e-9);
    let (mut low, mut high) = (0.0, 1.5);
    for _ in 0..50 {
        let a: f64 = (low + high) / 2.0;
        let b = a * a;
        let at = a * (1.0 + b * (lens[4] + b * (lens[5] + b * (lens[6] + b * lens[7]))));
        *(if at < r { &mut low } else { &mut high }) = a;
    }
    let far = f64::tan(low) / r;
    calibration::factory(&FACTORY, d[0] * far, d[1] * far)
}

/// The messages logged by this test and by the learner threads it starts, and their fields' values.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    /// How often `message` came. No line may tell the path to the store: [`Dir`]'s name is in it.
    #[track_caller]
    fn count(&self, message: &str) -> usize {
        let all = lock(&self.0);
        assert!(!all.iter().any(|v| v.contains("pf-rig-")), "{all:?}");
        all.iter().filter(|m| *m == message).count()
    }
}

impl tracing::field::Visit for Log {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        let named = match field.name() {
            "message" => String::new(),
            other => format!("{other}="),
        };
        lock(&self.0).push(format!("{named}{value:?}"));
    }
}

impl tracing::Subscriber for Log {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut self.clone());
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// How far a hand is from the truth, and whether the cameras place it.
#[derive(Debug, Clone, Copy)]
struct Seen {
    /// In tracking axes, metres.
    at: Vec3,
    mm: f64,
    degrees: f64,
    tracked: bool,
}

struct Session {
    made: Made,
    headset: Arc<Headset>,
    hands: Hands,
    t: i64,
    reported: i64,
    /// Degrees: word 88.
    word: f64,
    /// When each rig was put in.
    swaps: Vec<i64>,
    /// A controller is heard with each exposure.
    heard: bool,
}

impl Session {
    fn new(made: Made, store: Option<&Dir>) -> Session {
        Session::at(made, store, T0)
    }

    fn at(made: Made, store: Option<&Dir>, t: i64) -> Session {
        let headset = Arc::new(Headset::new());
        let dir = store.map(|d| &*d.0);
        let hands = Hands::of_headset(headset.clone(), &made.factory, dir).unwrap();
        hands.learner().settle();
        Session {
            made,
            headset,
            hands,
            t,
            reported: t,
            word: 1.5,
            swaps: Vec::new(),
            heard: true,
        }
    }

    /// Another headset on the same cable.
    fn change(&mut self, made: Made) {
        assert!(self.hands.check(&made.factory));
        self.made = made;
        self.swaps.clear();
    }

    /// Where a hand really is in tracking axes: the head is level at the origin.
    fn truth(&self, side: usize, t: i64) -> Rigid {
        let turn = from_rotvec([0.0, -self.word.to_radians(), 0.0]);
        let camera0 = Rigid {
            q: qmul(turn, self.made.camera0.q),
            ..self.made.camera0
        };
        let play = &self.made.play;
        let hand = (play.hands)(side, t as f64 * 1e-9);
        camera0.compose(play.rig.camera0.inverse()).compose(hand)
    }

    fn pose_record(&self) -> Vec<u8> {
        let mut b = record(self.made.places, self.word.to_radians() as f32);
        b[8..12].copy_from_slice(&((self.t / 1000) as u32).to_le_bytes());
        // Undoes the eighth turn about z that the head's pose takes: level.
        let half = std::f32::consts::FRAC_1_SQRT_2;
        b[28..32].copy_from_slice(&half.to_le_bytes());
        b[40..44].copy_from_slice(&(-half).to_le_bytes());
        // The eyes at the origin.
        b[16..20].copy_from_slice(&0.104_826f32.to_le_bytes());
        b
    }

    fn packet(&self) -> Vec<u8> {
        let play = &self.made.play;
        let lens = &play.rig.calibration.cameras[0].lens;
        light_packet((self.t / 1000) as u32, lens, &play.lights(self.t))
    }

    /// One exposure now, with its head pose record.
    fn expose(&mut self) {
        let _ = self.headset.feed_pose(&self.pose_record(), self.t);
        if self.heard {
            self.hands.hear(self.t);
        }
        let _ = (self.hands).lights(&self.packet(), self.t + LIGHTS_WAY_NS);
        let swapped = (lock(&self.hands.state).learning.as_ref()).and_then(|l| l.swapped_ns);
        if let Some(at) = swapped.filter(|at| self.swaps.last() != Some(at)) {
            self.swaps.push(at);
        }
    }

    /// Plays for up to `s` seconds at ten exposures each, all of the learner's work done after each,
    /// until `stop` says so. Seconds taken; `None` when it never did.
    fn learn(&mut self, s: i64, stop: impl Fn(&Session) -> bool) -> Option<f64> {
        let from = self.t;
        while self.t < from + s * 1_000 * MS {
            self.expose();
            self.hands.learner().settle();
            self.t += 100 * MS;
            if stop(self) {
                return Some((self.t - from) as f64 * 1e-9);
            }
        }
        None
    }

    /// Plays until the thread stands at the test's gate.
    fn until_held(&mut self) {
        let desk = self.hands.learner().desk().clone();
        while !desk.held() {
            self.expose();
            self.t += 100 * MS;
            while !self.hands.learner().settled() && !desk.held() {
                std::thread::sleep(Duration::from_micros(20));
            }
        }
    }

    /// Plays for `ms` at 60 exposures a second, with the controllers' reports and all of the
    /// learner's work done after each. After each exposure, where each hand is said to be at it.
    fn play(&mut self, ms: i64) -> Vec<[Option<Seen>; 2]> {
        let end = self.t + ms * MS;
        let mut out = Vec::new();
        self.reported = self.reported.max(self.t);
        while self.t < end {
            while self.reported <= self.t {
                for side in 0..2 {
                    self.report(side, self.reported);
                }
                self.reported += REPORT_NS;
            }
            self.expose();
            self.hands.learner().settle();
            out.push([0, 1].map(|side| self.seen(side)));
            self.t += EXPOSURE_NS;
        }
        out
    }

    /// The report of `side` made at `t`.
    fn report(&self, side: usize, t: i64) {
        let of = t + REPORT_WAY_NS - READ_BEFORE_NS;
        let rig = &self.made.play.rig;
        let (gyro, accel, _) = reading_of(rig, side, of, |t| self.truth(side, t));
        let c = sense::Calibration::default();
        let counts = |v: [f32; 3], scale: [f32; 3]| {
            std::array::from_fn(|k| (v[k] / scale[k]).round() as i16)
        };
        let ticks = (t / 1000 * 3) as u32;
        let (gyro, accel) = (counts(gyro, c.gyro_scale), counts(accel, c.accel_scale));
        let report = moving_report((t / REPORT_NS) as u32, ticks, ticks, gyro, accel);
        let side = [Side::Left, Side::Right][side];
        self.hands.motion(side, &report, t + REPORT_WAY_NS);
    }

    fn seen(&self, side: usize) -> Option<Seen> {
        let place = {
            let st = lock(&self.hands.state);
            // A report that arrives then was read at the exposure.
            st.place(side, st.newest?.1, Some(self.t + READ_BEFORE_NS))?
        };
        let truth = self.truth(side, self.t);
        let grip = rotate(truth.q, self.made.play.rig.grip[side].map(f64::from));
        let off = (0..3).map(|k| f64::from(place.position[k]) - truth.p[k] - grip[k]);
        let o = place.orientation;
        let turned = qmul(conj(truth.q), [o.x, o.y, o.z, o.w].map(f64::from));
        let long = |v: [f64; 3]| v.iter().map(|v| v * v).sum::<f64>().sqrt();
        Some(Seen {
            at: place.position,
            mm: off.map(|v| v * v).sum::<f64>().sqrt() * 1e3,
            degrees: long(rotvec(turned)).to_degrees(),
            tracked: place.tracked,
        })
    }

    fn placed(&self) -> bool {
        lock(&self.hands.state).tracker.is_some()
    }
}

impl Hands {
    fn learner(&self) -> &LearnerThread {
        self.learner.as_ref().unwrap()
    }

    /// The left controller is there and reported at `t`; the solver gets no report.
    fn hear(&self, t: i64) {
        let mut lights = lock(&self.timing);
        (lights.heard_ns[0], lights.gone[0]) = (Some(t), false);
    }
}

#[track_caller]
fn all_near(seen: &[[Option<Seen>; 2]]) {
    for (k, hands) in seen.iter().enumerate() {
        for hand in hands {
            let ok = hand.is_some_and(|h| h.tracked && h.mm < 5.0 && h.degrees < 2.0);
            assert!(ok, "exposure {k}: {hands:?}");
        }
    }
}

/// `None` for every hand: it keeps the assumed place beside the head.
fn none(seen: &[[Option<Seen>; 2]]) -> bool {
    seen.iter().flatten().all(Option::is_none)
}

fn learning<T>(h: &Hands, f: impl Fn(&Learning) -> T) -> T {
    f(lock(&h.state).learning.as_ref().unwrap())
}

/// The rig in use, put out once more by the learner's side, with one thing changed.
fn hand_out(h: &Hands, edit: impl FnOnce(&mut NewRig)) {
    let mut new = {
        let st = lock(&h.state);
        NewRig {
            factory: st.learning.as_ref().unwrap().factory.clone(),
            rig: (*st.rig).clone(),
            tracker: st.rig.tracker().unwrap(),
            turn: None,
            stored: false,
            moved: st.learning.as_ref().unwrap().moved,
        }
    };
    edit(&mut new);
    h.learner().desk().put_out(new);
}

fn hand_out_again(h: &Hands) {
    hand_out(h, |_| {});
}

/// The made-up headset is learned within a minute.
#[track_caller]
fn learned(made: Made, dir: Option<&Dir>) -> Session {
    let mut s = Session::new(made, dir);
    assert!(s.learn(60, Session::placed).is_some());
    s
}

/// With the learner's work done after each exposure the first rig comes after 2.7 s of play.
#[test]
fn a_session_learns_places_and_starts_again_from_its_file() {
    let dir = Dir::new("session");
    let mut s = Session::new(made(0), Some(&dir));
    assert!(none(&s.play(500)) && s.hands.status().exposures == 0);
    assert!(s.learn(60, Session::placed).is_some());
    all_near(&s.play(2_000)[30..]);

    // The file, field by field.
    let file = dir.json();
    assert_eq!(
        (&file["format"], &file["version"]),
        (&"punktfunk-psvr2-rig".into(), &1.into())
    );
    for (c, lens) in s.made.factory.lenses.iter().enumerate() {
        let own = file["factory"][c].as_array().unwrap();
        let own: Vec<f64> = own.iter().map(|v| v.as_f64().unwrap()).collect();
        let matrix = lens.matrix.iter().flatten().map(|v| f64::from(*v));
        let sent: Vec<f64> = matrix.chain(lens.distortion).collect();
        assert!(
            own.len() == 29
                && own
                    .iter()
                    .zip(&sent)
                    .all(|(a, b)| (a - b).abs() < 1e-12 * b.abs().max(1e-3))
        );
    }
    let rig: sys::Learned = serde_json::from_value(file["rig"].clone()).unwrap();
    assert_eq!(
        (rig.version, rig.learned, rig.stale, rig.refused),
        (1, 0b1111, 0, 0)
    );
    assert!(rig.poses >= 40 && rig.cells >= 8 && rig.fits > 0 && rig.halves_px < 0.35);
    assert_eq!(rig.cameras, lock(&s.hands.state).rig.cameras);
    for c in 1..4 {
        // In camera 0's frame, where the camera really is.
        let (at, truth) = (rig.cameras[c].in_head, s.made.play.truth[c].at);
        assert!((0..3).all(|k| (f64::from(at.position[k]) - truth.p[k]).abs() < 1e-3));
    }
    let turn = file["turn"].as_f64().unwrap();
    assert!((turn - 1.5f64.to_radians()).abs() < 1e-7, "{turn}");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let age = now.unwrap().as_secs() - file["written"].as_u64().unwrap();
    assert!(age < 600, "{age} s");

    // The next start: placed as soon as a tracker with a known rig can be.
    let made_again = made(0);
    drop(s);
    let mut s = Session::new(made_again, Some(&dir));
    let seen = s.play(1_000);
    let first = seen.iter().position(|h| h.iter().all(Option::is_some));
    assert!(first.is_some_and(|k| k < 12), "{first:?}");
    all_near(&seen[12..]);
    assert_eq!(s.swaps, [T0 + LIGHTS_WAY_NS]);
    // The learner knows it: it does not learn the same again.
    s.learn(20, |_| false);
    assert!(learning(&s.hands, |l| l.waiting.is_none()));
}

/// Whoever sees a new rig finds it in the file.
#[test]
fn a_rig_is_written_before_it_is_handed_out() {
    let dir = Dir::new("order");
    let mut s = Session::new(made(0), Some(&dir));
    loop {
        assert!(s.t < T0 + 60_000 * MS);
        s.expose();
        s.t += 100 * MS;
        let mut settled = false;
        while !settled {
            settled = s.hands.learner().settled();
            if s.hands.learner().take_rig().is_some() {
                assert_eq!(dir.files().len(), 1);
                return;
            }
        }
    }
}

/// The lights reach the learner without a head pose too. Nothing is placed then.
#[test]
fn lights_without_a_head_pose_are_learned_from() {
    let mut s = Session::new(made(0), None);
    let from = s.t;
    while !s.placed() {
        assert!(s.t < from + 60_000 * MS);
        s.hands.hear(s.t);
        let _ = s.hands.lights(&s.packet(), s.t + LIGHTS_WAY_NS);
        s.hands.learner().settle();
        s.t += 100 * MS;
    }
    assert_eq!(s.hands.status().exposures, 0);
}

/// Each headset has its own file, whichever way the second one comes: with a new start, or in
/// place of the first. Neither is placed by the other's cameras.
#[test]
fn two_headsets_have_a_file_each() {
    let dir = Dir::new("two");
    let mut s = learned(made(0), Some(&dir));
    s.play(500);
    s.hands.learner().settle();
    let first = std::fs::read(&dir.files()[0]).unwrap();
    s.change(made(1));
    assert_eq!(s.hands.status().headset, Match::Same);
    assert!(none(&s.play(500)) && !s.placed());
    assert!(s.learn(60, Session::placed).is_some());
    all_near(&s.play(1_000)[30..]);
    let files = dir.files();
    assert_eq!(files.len(), 2);
    assert_eq!(
        files
            .iter()
            .filter(|f| std::fs::read(f).unwrap() == first)
            .count(),
        1
    );
    // Back to the first one: its file is there.
    s.hands.learner().settle();
    s.change(made(0));
    s.expose();
    s.hands.learner().settle();
    s.t += EXPOSURE_NS;
    all_near(&s.play(1_000)[15..]);
    drop(s);
    // A third one finds nothing of its own.
    let mut s = Session::new(made(2), Some(&dir));
    assert!(none(&s.play(300)));
}

/// A rig that was made for the headset before is not put in for the one there now.
#[test]
fn a_rig_that_comes_after_its_headset_left_is_dropped() {
    let mut s = learned(made(0), None);
    let (first, rig) = {
        let st = lock(&s.hands.state);
        (
            st.learning.as_ref().unwrap().factory.clone(),
            st.rig.clone(),
        )
    };
    s.change(made(1));
    s.hands.learner().desk().put_out(NewRig {
        factory: first,
        tracker: rig.tracker().unwrap(),
        rig: (*rig).clone(),
        turn: None,
        stored: false,
        moved: 0,
    });
    s.play(300);
    assert!(!s.placed());
}

/// A calibration no headset can have places nothing, and is no reason for a new learner.
#[test]
fn a_headset_with_impossible_numbers_is_foreign() {
    let mut s = learned(made(0), None);
    hand_out_again(&s.hands);
    let mut bad = made(1).factory;
    bad.links.clear();
    assert!(!s.hands.check(&bad) && !s.hands.check(&s.made.factory));
    assert_eq!(s.hands.status().headset, Match::Foreign);
    s.t += 70_000 * MS;
    s.expose();
    assert!(!s.placed() && s.hands.finishing());
}

/// A file that cannot be used is as good as none, and gives way to a good one.
#[test]
fn a_bad_file_is_replaced_by_a_good_one() {
    type Edit = fn(&mut serde_json::Value);
    let edits: [(&str, Edit); 9] = [
        ("not a rig", |v| *v = serde_json::json!({"a": 1})),
        ("a number missing", |v| {
            v["rig"]["cameras"][2]["fx"] = serde_json::Value::Null
        }),
        ("another format", |v| {
            v["format"] = "punktfunk-psvr2-hands".into()
        }),
        ("another version", |v| v["version"] = 2.into()),
        ("another headset", |v| v["factory"][3][28] = 0.5.into()),
        ("marked old", |v| v["rig"]["stale"] = 1.into()),
        ("a turn too large", |v| v["turn"] = 0.1.into()),
        ("no lens", |v| v["rig"]["cameras"][1]["fx"] = 0.0.into()),
        ("a camera 1 cm off", |v| {
            let x = &mut v["rig"]["cameras"][1]["in_head"]["position"][0];
            *x = (x.as_f64().unwrap() + 0.01).into();
        }),
    ];
    let dir = Dir::new("bad");
    drop(learned(made(0), Some(&dir)));
    let good = dir.json();
    let start = || {
        let mut s = Session::new(made(0), Some(&dir));
        s.expose();
        s
    };
    assert!(start().placed(), "the good file");
    for (what, edit) in edits {
        let mut bad = good.clone();
        edit(&mut bad);
        dir.put(&bad);
        let log = Log::default();
        let on = tracing::subscriber::set_default(log.clone());
        let mut s = start();
        assert!(!s.placed(), "{what}");
        assert_eq!(log.count("stored vr camera rig not used"), 1, "{what}");
        drop(on);
        assert!(s.learn(60, Session::placed).is_some(), "{what}");
        assert_eq!(dir.json()["rig"], good["rig"], "{what}");
    }
    dir.put(&good);
    let log = Log::default();
    let on = tracing::subscriber::set_default(log.clone());
    // One headset later, so that the thread starts over with a tracker that refuses.
    let mut s = Session::new(made(1), Some(&dir));
    s.hands.learner().desk().refuse(true);
    s.change(made(0));
    s.expose();
    s.hands.learner().settle();
    s.t += EXPOSURE_NS;
    s.expose();
    assert!(!s.placed() && log.count("stored vr camera rig not used") == 1);
    s.hands.learner().desk().refuse(false);
    assert!(s.learn(60, Session::placed).is_some(), "learned anew");
    drop((s, on));
    std::fs::write(&dir.files()[0], b"{\"format\"").unwrap();
    let log = Log::default();
    let _on = tracing::subscriber::set_default(log.clone());
    assert!(!start().placed(), "half a file");
    assert_eq!(log.count("stored vr camera rig not used"), 1);
}

/// A write that fails leaves the file before it whole, and the learned rig is used all the same.
#[test]
fn a_write_that_fails_spoils_nothing() {
    let dir = Dir::new("write");
    drop(learned(made(0), Some(&dir)));
    let mut old = dir.json();
    old["rig"]["stale"] = 1.into();
    dir.put(&old);
    // In the way of this process's temporary file. Another process has another name.
    let beside = format!("{}.new", std::process::id());
    std::fs::create_dir(dir.files()[0].with_extension(beside)).unwrap();
    let log = Log::default();
    let _on = tracing::subscriber::set_default(log.clone());
    drop(learned(made(0), Some(&dir)));
    let left = std::fs::read(&dir.files()[0]).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&left).unwrap(),
        old
    );
    assert!(log.count("vr camera rig not stored") > 0);
}

/// A learned rig the tracker refuses is neither written nor put out.
#[test]
fn a_rig_the_tracker_refuses_is_not_written() {
    let dir = Dir::new("refused");
    let log = Log::default();
    let _on = tracing::subscriber::set_default(log.clone());
    let mut s = Session::new(made(0), Some(&dir));
    s.hands.learner().desk().refuse(true);
    assert!(s.learn(10, Session::placed).is_none());
    assert!(dir.files().is_empty());
    assert!(log.count("learned vr camera rig refused") > 0);
}

/// A headset clock that starts over makes a new tracker of the rig in use, and none before there
/// is one.
#[test]
fn a_new_headset_clock_keeps_the_rig_in_use() {
    let mut s = Session::new(made(0), None);
    let jump = |s: &mut Session| {
        let of = lock(&s.hands.state).newest;
        s.t += 100_000 * MS;
        let us = |s: &Session| ((s.t - 90_000 * MS) / 1000) as u32;
        for _ in 0..3 {
            let lens = &s.made.play.rig.calibration.cameras[0].lens;
            let packet = light_packet(us(s), lens, &s.made.play.lights(s.t));
            let _ = s.hands.lights(&packet, s.t + LIGHTS_WAY_NS);
            s.t += EXPOSURE_NS;
        }
        assert!(lock(&s.hands.state).newest.unwrap().1 < of.unwrap().1 + 50_000 * MS);
    };
    s.play(500);
    jump(&mut s);
    assert!(!s.placed());
    let mut s = learned(made(0), None);
    let rig = lock(&s.hands.state).rig.cameras;
    jump(&mut s);
    assert!(s.placed() && lock(&s.hands.state).rig.cameras == rig);
}

/// The learned numbers are checked as a file's are, before they are used.
#[test]
fn a_learned_rig_with_a_number_out_of_range_is_refused() {
    let s = learned(made(0), None);
    let factory = learning(&s.hands, |l| l.factory.clone());
    let good = sys::Learned {
        cameras: lock(&s.hands.state).rig.cameras,
        learned: 0b1111,
        ..Default::default()
    };
    let refused = |edit: fn(&mut sys::Learned)| {
        let mut bad = good;
        edit(&mut bad);
        Rig::learned(&factory, &bad).is_err()
    };
    assert!(!refused(|_| {}));
    assert!(refused(|r| r.cameras[2].fx = f32::NAN));
    assert!(refused(|r| r.cameras[1].in_head.position[0] = 2.0));
    assert!(refused(|r| r.cameras[3].in_head.orientation = [0.0; 4]));
    // The place of a camera in the head goes through camera 0.
    let c = Rig::learned(&factory, &good).unwrap().calibration;
    let (at, camera0) = (c.cameras[1].in_head, factory.rig.camera0);
    let want = camera0.compose(s.made.play.truth[1].at).p;
    assert!((0..3).all(|k| (at.position[k] - want[k]).abs() < 1e-3));
    assert_eq!(
        c.cameras[1].moved_onto,
        factory.rig.calibration.cameras[1].moved_onto
    );
}

/// A camera that is not learned gets no lights in the tracker, the learner still gets them. The
/// file brings the three others back.
#[test]
fn a_camera_that_is_not_learned_is_left_out_of_the_tracker() {
    let dir = Dir::new("three");
    let covered = || {
        let mut made = made(0);
        made.play.hands = |side, s| {
            let mut h = eyes_left(side, s);
            h.p[0] = -0.45 + 0.3 * (h.p[0] + 0.12);
            h
        };
        made.play.held = [true, false];
        made
    };
    let mut s = learned(covered(), Some(&dir));
    let rig = lock(&s.hands.state).rig.clone();
    println!("learned {:04b}", rig.learned);
    assert!(rig.learned != 0b1111 && rig.learned.count_ones() == 3);
    let out = (0..4).find(|c| rig.learned >> c & 1 == 0).unwrap();
    assert_eq!((rig.cameras[out].width, rig.cameras[out].height), (1, 1));
    let full = std::array::from_fn(|_| vec![sys::Light { x: 100.0, y: 100.0 }]);
    // Borrowed, for this is done while the solver's lock is held.
    let given = rig.for_tracker(&full);
    assert!((0..4).all(|c| match c == out {
        true => given[c].is_empty(),
        false => std::ptr::eq(given[c], &full[c][..]),
    }));
    let seen = s.play(700);
    assert!(seen[30..]
        .iter()
        .all(|h| h[0].is_some_and(|h| h.tracked && h.mm < 6.0)));
    drop(s);
    let mut s = Session::new(covered(), Some(&dir));
    s.expose();
    assert_eq!(lock(&s.hands.state).rig.learned, rig.learned);
}

/// The hand of `learn_tests.rs` that wanders.
fn eyes_left(side: usize, s: f64) -> Rigid {
    (Play::default().hands)(side, s)
}

/// The rules of a swap, with the rig in use handed out again: not while a hand is seen, but
/// after 5 s all the same; at once when no hand was seen for 250 ms; no two within a minute. The
/// held hand stays where it is through the swap.
#[test]
fn a_swap_waits_for_no_hand_and_for_a_minute() {
    let mut s = learned(made(0), None);
    let first = s.swaps[0];
    // Nothing is learned beside this test.
    s.hands.learner().stop();
    s.play(500);
    hand_out_again(&s.hands);
    let camera0 = lock(&s.hands.state).rig.camera0;
    // Both hands are seen all the time. A newer rig in place of the waiting one waits no longer.
    while s.swaps.len() < 2 {
        assert!(s.t < first + 70_000 * MS);
        hand_out_again(&s.hands);
        let seen = s.play(1_000);
        if s.swaps.len() < 2 {
            all_near(&seen);
        }
    }
    let gap = s.swaps[1] - first;
    assert!(
        (0..20 * MS).contains(&(gap - SWAP_EVERY_NS - SWAP_WITHIN_NS)),
        "{} ms",
        gap / MS
    );
    assert_eq!(lock(&s.hands.state).rig.camera0, camera0);

    // Out of view 300 ms after it may be put in: it waits for the 250 ms alone.
    hand_out_again(&s.hands);
    let free = s.swaps[1] + SWAP_EVERY_NS;
    while s.t < free + 300 * MS {
        s.play(100);
    }
    let gone = s.t;
    s.made.play.held = [false; 2];
    s.play(500);
    let late = s.swaps[2] - gone;
    assert!((200 * MS..290 * MS).contains(&late), "{} ms", late / MS);
}

/// A rig with another camera, and one learned after a camera moved, do not wait for the minute:
/// for a moment without a hand, or 5 s.
#[test]
fn a_better_rig_does_not_wait_for_the_minute() {
    let edits: [fn(&mut NewRig); 2] = [|new| new.rig.learned = 0b0111, |new| new.moved += 1];
    for edit in edits {
        let mut s = learned(made(0), None);
        s.hands.learner().stop();
        s.play(500);
        // One that only refines waits for the minute already, and gives its place up.
        hand_out_again(&s.hands);
        s.play(1_000);
        let from = s.t;
        hand_out(&s.hands, edit);
        all_near(&s.play(4_900));
        s.play(300);
        let late = s.swaps[1] - from - LIGHTS_WAY_NS;
        assert!((0..20 * MS).contains(&(late - SWAP_WITHIN_NS)), "{late}");
        // What it is known by goes with it: the same again only refines.
        hand_out_again(&s.hands);
        s.play(6_000);
        assert_eq!(s.swaps.len(), 2);
    }
}

/// A controller report newer than the newest exposure has placed a hand: the swap keeps that place.
#[test]
fn the_place_kept_at_a_swap_is_the_newest() {
    let mut s = learned(made(0), None);
    s.play(1_000);
    // Told late, so that its moment is after the newest exposure's.
    s.report(0, s.t + 25 * MS);
    hand_out_again(&s.hands);
    let new = s.hands.learner().take_rig();
    let st = &mut lock(&s.hands.state);
    let (newest, given) = (st.newest.unwrap().1, st.hands[0].given_ns.unwrap());
    assert!(given > newest + MS, "{} ms", (given - newest) / MS);
    let place = |st: &State| st.hands[0].held.unwrap().position;
    let before = place(st);
    st.learning.as_mut().unwrap().swapped_ns = None;
    st.renew(new, None, s.t);
    let put_in = st.renew(None, None, s.t + SWAP_WITHIN_NS).put_in;
    assert!(put_in.is_some());
    let off = crate::math::length(crate::math::sub(place(st), before)) * 1e3;
    assert!(off < 0.1, "{off:.2} mm back");
}

/// Both hands are seen at a swap: each stands where it was, for under 200 ms, until the new
/// tracker has it. None goes back to the assumed place.
#[test]
fn a_held_hand_does_not_jump_at_the_swap() {
    let mut s = learned(made(0), None);
    s.play(1_000);
    hand_out_again(&s.hands);
    lock(&s.hands.state).learning.as_mut().unwrap().swapped_ns = None;
    let before = s.swaps.len();
    let seen = s.play(6_000);
    assert_eq!(s.swaps.len(), before + 1);
    let mut held = [0; 2];
    for (k, pair) in seen.windows(2).enumerate() {
        for side in 0..2 {
            let [before, now] = [pair[0][side].unwrap(), pair[1][side].unwrap()];
            if !now.tracked {
                held[side] += 1;
                let step = crate::math::length(crate::math::sub(now.at, before.at)) * 1e3;
                assert!(step < 15.0, "exposure {k}: {step:.1} mm in one step");
                assert!(
                    now.degrees < 0.6,
                    "exposure {k}: {:.2} degrees off",
                    now.degrees
                );
            }
        }
    }
    println!("held for {held:?} exposures");
    assert!(held.iter().all(|n| (1..12).contains(n)), "{held:?}");
}

/// A camera is turned by 1.5 degrees: the file is marked, the rig stays in use until the new one
/// comes, and no two are put in within a minute.
#[test]
fn a_moved_camera_marks_the_file_and_is_learned_again() {
    let dir = Dir::new("moved");
    let log = Log::default();
    let _on = tracing::subscriber::set_default(log.clone());
    let mut s = learned(made(0), Some(&dir));
    s.learn(90, |_| false);
    assert_eq!(dir.json()["rig"]["stale"], 0);
    s.made.play.truth[2].at = turned(2, 1.5)[2].at;
    let marked = |_: &Session| dir.json()["rig"]["stale"] == 1;
    let stale = s.learn(200, marked).expect("the move is noticed");
    assert!(s.placed());
    assert_eq!(log.count("a vr camera moved, its rig is learned again"), 1);
    // A start now does not use it.
    let mut other = Session::new(made(0), Some(&dir));
    other.expose();
    assert!(!other.placed());
    drop(other);
    let swaps = s.swaps.len();
    let again = s
        .learn(100, |s| s.swaps.len() > swaps)
        .expect("a new rig comes");
    println!(
        "noticed after {stale:.1} s, a new one {again:.1} s later, {} swaps",
        s.swaps.len()
    );
    assert_eq!(dir.json()["rig"]["stale"], 0);
    assert_eq!(learning(&s.hands, |l| l.moved), 1);
    s.learn(60, |_| false);
    assert!(
        s.swaps.windows(2).all(|w| w[1] - w[0] >= 60_000 * MS),
        "{:?}",
        s.swaps
    );
    all_near(&s.play(1_000)[30..]);
    assert_eq!(log.count("vr hands placed by a camera rig"), s.swaps.len());
    assert_eq!(log.count("a vr camera moved, its rig is learned again"), 1);
    // One line a minute at most, of far more fits.
    let (lines, minutes) = (log.count("vr camera fit"), (s.t - T0) / (60_000 * MS));
    println!("{lines} fit lines in {minutes} minutes");
    assert!((2..=minutes as usize + 1).contains(&lines), "{lines}");
    drop(s);
    let mut s = Session::new(made(0), Some(&dir));
    s.expose();
    assert!(s.placed());
}

/// Word 88 moves camera 0 alone, up and down, at 0.05 degrees and once a second. No tracker is made.
#[test]
fn the_headsets_own_turn_moves_camera_0_alone() {
    let mut s = learned(made(0), None);
    s.play(1_000);
    let turn = |s: &Session| learning(&s.hands, |l| l.turn.unwrap()).to_degrees();
    let swaps = s.swaps.len();
    let mut taken = s.hands.status().hands.map(|h| h.seen);
    for word in [1.6, 1.87, 1.7, 1.2, 1.5] {
        s.word = word;
        all_near(&s.play(1_500)[62..]);
        assert!((turn(&s) - word).abs() < 1e-3, "{word}: {}", turn(&s));
        let seen = s.hands.status().hands.map(|h| h.seen);
        assert!(
            (0..2).all(|h| seen[h] - taken[h] > 80),
            "a hand was lost: {seen:?}"
        );
        taken = seen;
    }
    assert_eq!(s.swaps.len(), swaps);
    // A smaller change moves nothing.
    s.word = 1.54;
    s.play(1_500);
    assert!((turn(&s) - 1.5).abs() < 1e-3);
    // Not before the second is over.
    s.word = 1.9;
    let looked = learning(&s.hands, |l| l.looked_ns.unwrap());
    while s.t + LIGHTS_WAY_NS < looked + 1_000 * MS {
        assert!((turn(&s) - 1.5).abs() < 1e-3);
        s.expose();
        s.t += EXPOSURE_NS;
    }
    s.expose();
    assert!((turn(&s) - 1.9).abs() < 1e-3);
}

/// Degrees: the turn taken back from camera 0.
fn used(s: &Session) -> f64 {
    learning(&s.hands, |l| l.turn.unwrap()).to_degrees()
}

/// A file that holds a turn of `word` degrees.
fn stored_with(dir: &Dir, word: f64) {
    let mut s = Session::new(made(0), Some(dir));
    s.word = word;
    assert!(s.learn(60, Session::placed).is_some());
    assert!((stored(dir) - word).abs() < 1e-3);
}

/// Degrees: the turn in the file.
fn stored(dir: &Dir) -> f64 {
    dir.json()["turn"].as_f64().unwrap().to_degrees()
}

/// Without a stored turn the headset's own is used from the first look on. The file gets it once it
/// is over 1 degree, and follows once a minute.
#[test]
fn the_file_gets_the_turn_once_it_is_over_a_degree() {
    let dir = Dir::new("turn");
    let mut s = Session::new(made(0), Some(&dir));
    s.word = 0.4;
    assert!(s.learn(60, Session::placed).is_some());
    assert!((used(&s) - 0.4).abs() < 1e-3);
    assert!(dir.json()["turn"].is_null());
    s.word = 1.8;
    let late = s.learn(100, |_| dir.json()["turn"].is_number()).unwrap();
    assert!((50.0..62.0).contains(&late), "{late} s");
    s.word = 1.6;
    let late = s.learn(100, |_| stored(&dir) < 1.7).unwrap();
    assert!((50.0..62.0).contains(&late), "{late} s");
}

/// The stored turn is used while the headset's own climbs to it, so camera 0 does not go back at 1
/// degree and the file loses nothing. From there on the headset's own is followed both ways.
#[test]
fn a_stored_turn_is_used_until_the_headsets_own_reaches_it() {
    let dir = Dir::new("climb");
    stored_with(&dir, 1.9);
    let mut s = Session::new(made(0), Some(&dir));
    s.word = 0.0;
    let step = TURN_STEP.to_degrees() + 1e-6;
    let mut before = None;
    // 4 minutes: under the time after which the mount counts as changed.
    while s.t < T0 + 240_000 * MS {
        s.expose();
        s.hands.learner().settle();
        let now = used(&s);
        assert!(
            (now - before.unwrap_or(1.9f64)).abs() < step,
            "{now} at {}",
            s.word
        );
        assert!(stored(&dir) > 1.9 - 1e-3, "{} in the file", stored(&dir));
        before = Some(now);
        s.word = (s.word + 0.01).min(1.9);
        s.t += 1_000 * MS;
    }
    for word in [1.8, 1.95] {
        s.word = word;
        s.expose();
        assert!((used(&s) - word).abs() < 1e-3);
        s.t += 1_000 * MS;
    }
    drop(s);

    // A session that ends at 1.2 leaves the file as it was. So does an exposure from before the
    // file was read.
    stored_with(&dir, 1.9);
    let mut s = Session::new(made(0), Some(&dir));
    s.word = 1.2;
    s.hands.learner().give(Exposure {
        factory: learning(&s.hands, |l| l.factory.clone()),
        t_ns: 0,
        lights: Default::default(),
        turn: Some(1.2f64.to_radians()),
        stored: false,
    });
    s.hands.learner().settle();
    assert!((stored(&dir) - 1.9).abs() < 1e-3);
    s.learn(200, |_| false);
    assert!((used(&s) - 1.9).abs() < 1e-3 && (stored(&dir) - 1.9).abs() < 1e-3);

    // A file read after the first look counts at once, and nothing of that look is stored.
    s.change(made(1));
    s.change(made(0));
    s.expose();
    assert!((used(&s) - 1.2).abs() < 1e-3);
    s.hands.learner().settle();
    for _ in 0..2 {
        s.t += EXPOSURE_NS;
        s.expose();
        s.hands.learner().settle();
    }
    assert!((used(&s) - 1.9).abs() < 1e-3 && (stored(&dir) - 1.9).abs() < 1e-3);
}

/// A headset whose own turn stays at 1.2 degrees for 5 minutes has another mount than the file
/// says: camera 0 goes there in steps no hand shows, and the file follows.
#[test]
fn a_mount_that_changed_is_followed_after_five_minutes() {
    let dir = Dir::new("mount");
    stored_with(&dir, 1.9);
    let mut s = Session::new(made(0), Some(&dir));
    s.word = 0.9;
    let step = TURN_STEP.to_degrees() + 1e-6;
    let mut before = 1.9f64;
    let mut left_ns = None;
    while s.t < T0 + 800_000 * MS {
        s.expose();
        s.hands.learner().settle();
        let now = used(&s);
        assert!((now - before).abs() < step, "{before} then {now}");
        if now < 1.9 - 1e-3 {
            left_ns.get_or_insert(s.t);
        }
        before = now;
        s.t += 1_000 * MS;
        // Not at 1 degree before the 100th second.
        if s.t >= T0 + 100_000 * MS {
            s.word = 1.2;
        }
    }
    assert_eq!(left_ns, Some(T0 + 400_000 * MS));
    assert!((before - 1.2).abs() < step && (stored(&dir) - 1.2).abs() < 2.0 * step);
}

/// Records that do not give camera 0's place leave it where it was, with one log line.
#[test]
fn a_spoiled_record_moves_nothing() {
    let log = Log::default();
    let _on = tracing::subscriber::set_default(log.clone());
    let mut s = Session::new(made(0), None);
    s.made.places[1][0] += 0.01;
    s.play(3_000);
    assert_eq!(
        log.count("vr camera places not read from the headset, assumed ones used"),
        1
    );
    let camera0 = |s: &Session| lock(&s.hands.state).rig.camera0;
    assert_eq!(camera0(&s), CAMERA0);
    assert!(learning(&s.hands, |l| l.told && l.turn.is_none()));
    s.made.places[1][0] -= 0.01;
    s.t += 1_100 * MS;
    s.expose();
    assert!((camera0(&s).p[0] - CAMERA0.p[0] - 0.005).abs() < 1e-5);
}

/// While no rig is in use, an exposure says nothing about the controllers' lights: no search asks
/// about a delay. With one, the same play does.
#[test]
fn the_light_timing_is_told_of_solved_exposures_alone() {
    let asked = |known: bool| {
        let mut s = learned(made(0), None);
        if !known {
            s = Session::new(made(0), None);
            s.hands.learner().stop();
        }
        // Hands out of view, and lamps that look like a hand's light once a search runs.
        s.made.play.held = [false; 2];
        let end = s.t + 30_000 * MS;
        let start = s.t;
        while s.t < end {
            for side in 0..2 {
                s.report(side, s.t);
            }
            let _ = s.headset.feed_pose(&s.pose_record(), s.t);
            let us = (s.t / 1000) as u32;
            let _ = s.headset.feed_motion(&tests::status_report(us), s.t);
            let lamps = if s.t > start + 4_000 * MS { 6 } else { 0 };
            let mut b = tests::light_report(us, Some(300));
            b[64] = lamps;
            let _ = s.hands.lights(&b, s.t + LIGHTS_WAY_NS);
            s.hands.learner().settle();
            for (side, blink) in s.hands.due(s.t) {
                s.hands.taken(side, blink.sequence, s.t);
            }
            s.t += EXPOSURE_NS;
        }
        let lights = lock(&s.hands.timing);
        [Side::Left, Side::Right]
            .iter()
            .any(|&side| lights.timing.asked(side))
    };
    assert_eq!((asked(false), asked(true)), (false, true));
}

/// A light report comes back while the learner's thread is inside a piece of work, and while its
/// mutex is held. It is sent from a thread of its own: one that waits is let go after a minute, comes
/// back too late, and fails here.
#[test]
fn a_light_report_never_waits_for_the_learner() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    fn back_while_held<G>(s: &Session, hold: impl FnOnce() -> G) {
        let (packet, at) = (s.packet(), s.t + LIGHTS_WAY_NS);
        let released = AtomicBool::new(false);
        let (done, back) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let held = hold();
            let sent = scope.spawn(|| {
                s.hands.lights(&packet, at).unwrap();
                let in_time = !released.load(SeqCst);
                done.send(()).unwrap();
                in_time
            });
            let _ = back.recv_timeout(Duration::from_secs(60));
            released.store(true, SeqCst);
            drop(held);
            assert!(sent.join().unwrap(), "the call waited for the learner");
        });
    }
    let mut s = learned(made(0), None);
    let desk = s.hands.learner().desk().clone();
    let gate = desk.gate(0);
    s.until_held();
    back_while_held(&s, || ());
    assert!(desk.held());
    drop(gate);
    s.hands.learner().settle();
    s.t += EXPOSURE_NS;
    back_while_held(&s, || desk.hold());
    assert_eq!(desk.waiting(), None, "the exposure is dropped");
}

/// The slot holds one exposure: while the learner works the others are dropped.
#[test]
fn the_slot_holds_one_exposure() {
    let mut s = Session::new(made(0), None);
    let desk = s.hands.learner().desk().clone();
    let gate = desk.gate(0);
    s.until_held();
    s.expose();
    let first = desk.waiting();
    assert!(first.is_some());
    for _ in 0..50 {
        s.t += 100 * MS;
        s.expose();
        assert_eq!(desk.waiting(), first);
    }
    drop(gate);
}

/// Lamps and a moving head give the learner and its tracker no work while no controller is there:
/// none was heard, the last one was silent for 500 ms, or it was detached. One that reports does.
#[test]
fn lights_without_a_controller_are_not_learned_from() {
    let mut s = Session::new(made(0), None);
    let desk = s.hands.learner().desk().clone();
    s.heard = false;
    assert_eq!(s.learn(60, Session::placed), None);
    assert_eq!(desk.exposures(), 0);
    for detached in [false, true] {
        let before = desk.exposures();
        s.hands.hear(s.t);
        // Ten a second: heard 9 ms to 409 ms ago.
        s.learn(1, |_| detached);
        if detached {
            s.hands.gone(Side::Left);
            s.learn(1, |_| false);
        }
        let given = desk.exposures() - before;
        assert_eq!(given, if detached { 1 } else { 5 });
    }
    s.heard = true;
    assert!(s.learn(60, Session::placed).is_some());
    for (heard, solved) in [(false, 0), (true, 10)] {
        s.heard = heard;
        s.t += 1_000 * MS;
        let before = s.hands.status().exposures;
        s.learn(1, |_| false);
        assert_eq!(s.hands.status().exposures - before, solved);
    }
}

/// With a calibration file each exposure is solved, whether a controller was heard or not.
#[test]
fn a_file_is_solved_without_a_controller_too() {
    let mut s = Session::new(made(0), None);
    let calibration = s.made.play.rig.calibration.clone();
    s.hands = Hands::new(s.headset.clone(), calibration).unwrap();
    s.heard = false;
    for _ in 0..10 {
        s.expose();
        s.t += 100 * MS;
    }
    // The head has no pose yet at the first one.
    assert_eq!(s.hands.status().exposures, 9);
}

/// Packets of ten exposures a second, for a session that is closed at any moment.
pub(crate) fn packets(made: &Made, n: usize) -> Vec<(i64, Vec<u8>)> {
    let lens = &made.play.rig.calibration.cameras[0].lens;
    let at = |k: usize| T0 + k as i64 * 100 * MS;
    let packet = |t: i64| light_packet((t / 1000) as u32, lens, &made.play.lights(t));
    (0..n).map(|k| (at(k), packet(at(k)))).collect()
}

/// Closed before the first exposure, with work due, and around the moment a rig is put in, by
/// `finish` or without: the thread is gone each time.
#[test]
fn it_can_be_closed_at_any_moment() {
    let dir = Dir::new("close");
    let made = made(0);
    let packets = packets(&made, 60);
    let close = |hands: Hands, finish: bool| {
        let desk = Arc::downgrade(hands.learner().desk());
        if finish {
            hands.finish();
        }
        drop(hands);
        assert_eq!(desk.strong_count(), 0, "the thread is gone");
    };
    let open = |store: Option<&Dir>| {
        let store = store.map(|d| &*d.0);
        Hands::of_headset(Arc::new(Headset::new()), &made.factory, store).unwrap()
    };
    for round in 0..300 {
        close(open(None), round % 2 == 0);
        // The first start is due at the 20th scene: closed while it runs, each round a little later.
        let hands = open(None);
        for (k, (t, packet)) in packets.iter().enumerate().take(24 + round % 36) {
            hands.hear(*t);
            let _ = hands.lights(packet, *t);
            if k < 20 {
                hands.learner().settle();
            }
        }
        std::thread::sleep(Duration::from_micros(37 * round as u64));
        close(hands, round % 2 == 0);
    }
    let hands = open(Some(&dir));
    for (t, packet) in &packets {
        hands.hear(*t);
        let _ = hands.lights(packet, *t);
        hands.learner().settle();
    }
    drop(hands);
    assert_eq!(dir.files().len(), 1);
    for round in 0..300 {
        let hands = open(Some(&dir));
        let (read, finish) = (round % 2 == 0, round % 3 == 0);
        if read {
            // The stored rig is out, and the next light report puts it in.
            hands.learner().settle();
        }
        std::thread::scope(|scope| {
            if finish {
                scope.spawn(|| hands.finish());
            }
            for (t, packet) in &packets[..round % 5] {
                hands.hear(*t);
                let _ = hands.lights(packet, *t);
            }
        });
        if read && !finish {
            assert_eq!(lock(&hands.state).tracker.is_some(), round % 5 > 0);
        }
        close(hands, round % 4 < 2);
    }
}

/// The end of the placing waits for the thread, so that no drop does.
#[test]
fn a_finished_one_has_no_thread() {
    let mut s = Session::new(made(0), None);
    let desk = s.hands.learner().desk().clone();
    let gate = desk.gate(0);
    s.until_held();
    s.hands.finish();
    let end = s.t + 10_000 * MS;
    s.hands.due(end);
    assert!(lock(&s.hands.timing).timing.finished(end));
    assert!(!s.hands.finished(end), "the thread is inside a piece");
    let pieces = desk.pieces();
    drop(gate);
    // Ended, or idle when nobody told it to end.
    s.hands.learner().settle();
    until_ended(&s);
    assert!(s.hands.finished(end));
    assert_eq!(desk.pieces(), pieces + 1, "no piece after the stop");
}

/// The thread's end, for one that was told to end and is out of its work.
fn until_ended(s: &Session) {
    let from = std::time::Instant::now();
    while !s.hands.learner().ended() {
        let waited = from.elapsed();
        assert!(waited < Duration::from_secs(60), "it was not told to end");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// [`Controllers`](crate::Controllers) started with `dir`, given the made-up headset's camera
/// calibration and ten exposures: too few to learn from. How many of them were solved, which takes
/// a tracker, so a rig from the file.
fn solved_after_a_start(c: &crate::Controllers, s: &mut Session, dir: &Dir) -> u64 {
    assert!(c.learn_hands(Some(&dir.0)));
    assert_eq!(c.take_cameras(s.made.factory.clone()), Some(true));
    let t = c.tracking().unwrap();
    for _ in 0..10 {
        t.learner().settle();
        let _ = s.headset.feed_pose(&s.pose_record(), s.t);
        t.hear(s.t);
        let _ = c.feed_lights(&s.packet(), s.t + LIGHTS_WAY_NS);
        s.t += EXPOSURE_NS;
    }
    c.hands_status().unwrap().exposures
}

/// The app's start without a file: nothing is solved the first time, and from the first exposure on
/// once a session left its file. The placing ends when the learner's thread is gone, and a start
/// after it has a thread of its own that reads the file again.
#[test]
fn a_start_after_an_end_reads_the_stored_file() {
    let dir = Dir::new("app");
    let mut s = Session::new(made(0), None);
    let c = crate::Controllers::new(s.headset.clone());
    assert_eq!(solved_after_a_start(&c, &mut s, &dir), 0);
    assert!(!dir.0.exists(), "made with the first file");
    drop(learned(made(0), Some(&dir)));
    for _ in 0..2 {
        let t = c.tracking().unwrap();
        let gate = t.learner().desk().gate(0);
        while !t.learner().desk().held() {
            t.hear(s.t);
            let _ = c.feed_lights(&s.packet(), s.t + LIGHTS_WAY_NS);
            s.t += 100 * MS;
            std::thread::sleep(Duration::from_millis(1));
        }
        c.end_hands();
        // Every "off" had its time.
        s.t += 10_000 * MS;
        c.next_output(Side::Left, s.t);
        assert!(c.hands_status().is_some(), "the thread is inside a piece");
        assert!(!c.learn_hands(Some(&dir.0)));
        drop(gate);
        let from = std::time::Instant::now();
        while c.hands_status().is_some() {
            assert!(from.elapsed() < Duration::from_secs(60), "it goes on");
            c.next_output(Side::Left, s.t);
        }
        assert!(t.learner().ended());
        assert_eq!(solved_after_a_start(&c, &mut s, &dir), 10);
    }
}

/// A session with a file whose thread stands before the piece of work that finds the first rig.
fn before_the_first_rig(dir: &Dir) -> (Session, learner_thread::Gate) {
    let pieces = {
        let dir = Dir::new("pieces");
        let mut s = Session::new(made(0), Some(&dir));
        s.learn(60, |_| !dir.files().is_empty()).unwrap();
        s.hands.learner().desk().pieces()
    };
    let mut s = Session::new(made(0), Some(dir));
    let gate = s.hands.learner().desk().gate(pieces - 1);
    s.until_held();
    assert!(dir.files().is_empty());
    (s, gate)
}

/// Stopped inside the piece of work that finds the first rig: it is neither written nor put out.
/// Not stopped, the same piece does both.
#[test]
fn no_file_is_written_after_the_stop() {
    for stop in [false, true] {
        let dir = Dir::new("stop");
        let (s, gate) = before_the_first_rig(&dir);
        if stop {
            s.hands.learner().stop();
        }
        drop(gate);
        s.hands.learner().settle();
        if stop {
            until_ended(&s);
        }
        assert_eq!(dir.files().len(), usize::from(!stop));
        assert_eq!(s.hands.learner().take_rig().is_some(), !stop);
    }
}

/// A headset the learner refuses ends nothing: the next one is learned.
#[test]
fn a_refused_headset_does_not_end_the_learning() {
    let own = FactoryRig::new(&made(1).factory).unwrap();
    let mut rig = (*own.rig).clone();
    rig.cameras[0].fx = f32::NAN;
    let bad = Arc::new(FactoryRig {
        rig: Arc::new(rig),
        ..own
    });
    let log = Log::default();
    let _on = tracing::subscriber::set_default(log.clone());
    let mut s = Session::new(made(0), None);
    s.hands.learner = Some(LearnerThread::start(bad.clone(), None).unwrap());
    s.hands.learner().settle();
    assert_eq!(
        log.count("vr camera learner refused the factory's numbers"),
        1
    );
    // An exposure of the refused one changes nothing.
    s.hands.learner().give(Exposure {
        factory: bad,
        t_ns: 0,
        lights: Default::default(),
        turn: None,
        stored: false,
    });
    s.hands.learner().settle();
    assert!(!s.hands.learner().ended());
    assert_eq!(
        log.count("vr camera learner refused the factory's numbers"),
        1
    );
    assert!(s.learn(60, Session::placed).is_some());
}

/// Another headset comes while the thread is inside the piece of work that finds the first one's
/// rig: that rig is stored for the first and never put in, and the second is learned.
#[test]
fn a_headset_can_change_inside_a_piece_of_work() {
    let dir = Dir::new("change");
    let (mut s, gate) = before_the_first_rig(&dir);
    s.change(made(1));
    s.expose();
    assert!(s.hands.learner().desk().waiting().is_some());
    s.t += 100 * MS;
    drop(gate);
    s.hands.learner().settle();
    assert_eq!(dir.files().len(), 1);
    assert!(none(&s.play(300)) && !s.placed());
    assert!(s.learn(60, Session::placed).is_some());
    all_near(&s.play(1_000)[30..]);
    assert_eq!(dir.files().len(), 2);
}

/// Two instances of the app with one headset's file: when one marks it as old, the other's later
/// write of the turn does not make it good again, and an older rig does not take a newer one's place.
#[test]
fn two_writers_of_one_file_undo_nothing() {
    let dir = Dir::new("writers");
    let mut a = learned(made(0), Some(&dir));
    let good = dir.json();
    let mut newer = good.clone();
    (newer["rig"]["version"], newer["written"]) = (7.into(), 1.into());
    // Nothing is written while the turn stays.
    dir.put(&newer);
    a.learn(70, |_| false);
    assert_eq!(dir.json(), newer);
    let mut old = good.clone();
    old["rig"]["stale"] = 1.into();
    for (word, other) in [(1.6, newer), (1.7, old.clone())] {
        dir.put(&other);
        a.word = word;
        a.learn(70, |_| false);
        let now = dir.json();
        assert_eq!(now["rig"], other["rig"]);
        if other != old {
            assert!((stored(&dir) - word).abs() < 1e-3);
        }
    }
}

/// The thread has a name, and on a Mac the class of work the user does not wait for.
#[test]
fn the_thread_gives_way() {
    let s = Session::new(made(0), None);
    let thread = s.hands.learner().handle();
    assert_eq!(thread.thread().name(), Some("vr-rig-learner"));
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::thread::JoinHandleExt;
        let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
        // SAFETY: the thread is not joined while `s` lives; both places are written during the call.
        let got =
            unsafe { libc::pthread_get_qos_class_np(thread.as_pthread_t(), &mut class, &mut 0) };
        assert_eq!(got, 0);
        assert!(matches!(class, libc::qos_class_t::QOS_CLASS_UTILITY));
    }
}

/// The app's refreshes, and how far ahead of one it asks for the hands.
const REFRESH_NS: i64 = 8_333_333;
const AHEAD_NS: i64 = 35 * MS;
const SIDES: [Side; 2] = [Side::Left, Side::Right];

/// A session asked as the app asks: at each refresh for both hands.
struct App {
    s: Session,
    now: i64,
}

/// What the app was told of one hand at a refresh, for `at_ns` on the exposures' clock, and what the
/// solver has for that moment.
#[derive(Clone, Copy)]
struct Told {
    at_ns: i64,
    place: Place,
    solved: Place,
}

/// Hands that swing at up to 1.6 m/s and 4.5 rad/s.
fn swing(side: usize, s: f64) -> Rigid {
    let out = [-1.0, 1.0][side];
    let wave = |hz: f64, late: f64| (std::f64::consts::TAU * (hz * s + late)).sin();
    Rigid {
        p: [
            out * 0.12 + 0.2 * wave(1.2, 0.1 * out),
            -0.2 + 0.12 * wave(0.9, 0.2 * out),
            -0.45 + 0.05 * wave(0.7, 0.3),
        ],
        q: from_rotvec([0.5 * wave(1.1, 0.2), 0.0, 0.2 * wave(0.8, 0.1 * out)]),
    }
}

fn apart(a: Place, b: Place) -> f32 {
    crate::math::length(crate::math::sub(a.position, b.position))
}

/// The larger of the two turns' angles.
fn turn_apart(a: Place, b: Place) -> f32 {
    let sensors = a.sensor_orientation.angle_to(b.sensor_orientation);
    a.orientation.angle_to(b.orientation).max(sensors)
}

/// Every number of a place, bit for bit.
fn bits(p: Place) -> Vec<u32> {
    let (o, s) = (p.orientation, p.sensor_orientation);
    let turns = [o.w, o.x, o.y, o.z, s.w, s.x, s.y, s.z];
    let numbers = [
        &p.position[..],
        &turns,
        &p.linear_velocity,
        &p.angular_velocity,
    ]
    .concat();
    let numbers = numbers.iter().map(|v| v.to_bits());
    numbers.chain([u32::from(p.tracked)]).collect()
}

impl App {
    /// The cameras place both hands, which swing. Nothing more is learned.
    fn new() -> App {
        let mut s = learned(made(0), None);
        s.hands.learner().stop();
        s.made.play.hands = swing;
        s.reported = s.t;
        let mut app = App { now: s.t, s };
        (0..120).for_each(|_| app.arrive());
        app
    }

    /// Takes in all that arrives until the next refresh.
    fn arrive(&mut self) {
        let s = &mut self.s;
        self.now += REFRESH_NS;
        loop {
            let (report, lights) = (s.reported + REPORT_WAY_NS, s.t + LIGHTS_WAY_NS);
            if report.min(lights) > self.now {
                return;
            }
            if report < lights {
                (0..2).for_each(|side| s.report(side, s.reported));
                s.reported += REPORT_NS;
            } else {
                let motion = status_report((s.t / 1000) as u32);
                s.headset.feed_motion(&motion, s.t).unwrap();
                s.expose();
                s.t += EXPOSURE_NS;
            }
        }
    }

    /// The app's question at this refresh, or at one `later`.
    fn ask(&self, side: usize, later: i64) -> Place {
        let shown_at = self.now + later * REFRESH_NS + AHEAD_NS;
        self.s.hands.place_at(SIDES[side], shown_at).unwrap()
    }

    fn told(&self, side: usize) -> Told {
        let place = self.ask(side, 0);
        let shown_at = self.now + AHEAD_NS;
        let at_ns = self.s.hands.exposure_clock(shown_at).unwrap();
        let st = lock(&self.s.hands.state);
        Told {
            at_ns,
            place,
            solved: st.place(side, at_ns, Some(shown_at)).unwrap(),
        }
    }

    /// The next refresh, with both hands in view or neither.
    fn refresh(&mut self, seen: bool) -> [Told; 2] {
        self.s.made.play.held = [seen; 2];
        self.arrive();
        [0, 1].map(|side| self.told(side))
    }

    /// Runs with both hands hidden, then seen until `side` is found. What was told of it last before
    /// that, and then.
    fn find(&mut self, side: usize, hidden: usize) -> Vec<Told> {
        let mut before = self.refresh(false)[side];
        for _ in 1..hidden {
            before = self.refresh(false)[side];
        }
        assert!(!before.place.tracked);
        for _ in 0..60 {
            let now = self.refresh(true)[side];
            if now.place.tracked {
                return vec![before, now];
            }
            before = now;
        }
        panic!("the hand is not found");
    }
}

/// Checks the steps of a glide from the first of `told`, the last place shown before it. The first one
/// takes 2 % of the way from there to where the solver has the hand, a later one an eighth at most.
/// What the solver moves the hand by is in a step by the part of the time that is over, and a turn
/// goes on with the hand's own. Returns the way at the find, metres.
#[track_caller]
fn small_steps(told: &[Told]) -> f32 {
    let from = told[0];
    for (k, w) in told.windows(2).enumerate() {
        let after = (w[1].at_ns - from.at_ns) as f32 / GLIDE_NS as f32;
        // 1.125: the way done is at most this much more than the time is.
        let over = (1.125 * after).min(1.0);
        let step = |f: fn(Place, Place) -> f32| {
            let shown = f(w[0].place, w[1].place);
            match k {
                0 => (shown, 0.02 * f(w[1].solved, from.place)),
                _ => {
                    let own = f(w[0].solved, w[1].solved);
                    (shown, 0.125 * f(w[0].solved, from.place) + own * over)
                }
            }
        };
        let ((shown, most), (turn, turn_most)) = (step(apart), step(turn_apart));
        // 1 mm: the grip swings about the ring. 0.04 rad: the hand's own turn in a refresh.
        assert!(shown < most + 1e-3, "{after:.2}: {shown} m, {most}");
        assert!(
            turn < turn_most + 0.04,
            "{after:.2}: {turn} rad, {turn_most}"
        );
    }
    apart(told[1].solved, from.place)
}

/// Hands lost for different times in a fast swing. Each stands still, then goes to where the solver
/// has it in small steps, and is there after 100 ms, bit for bit.
#[test]
fn a_found_hand_glides_to_its_place() {
    let mut app = App::new();
    let mut ways = Vec::new();
    for turn in 0..10 {
        let side = turn % 2;
        (0..38 + 5 * turn).for_each(|_| _ = app.refresh(false));
        // Six of the finds start from a turn that is 0.5 rad off.
        if turn % 4 < 2 {
            let missed = Quat::from_axis_angle([0.0, 1.0, 0.0], 0.5);
            let held = lock(&app.s.hands.state).hands[side].held.unwrap();
            let align = missed * held.align;
            lock(&app.s.hands.state).hands[side].held = Some(Held { align, ..held });
        }
        let mut told = app.find(side, 2);
        told.extend((0..20).map(|_| app.refresh(true)[side]));
        let way = small_steps(&told);
        for t in &told {
            if t.at_ns >= told[0].at_ns + GLIDE_NS {
                assert_eq!(bits(t.place), bits(t.solved));
            }
        }
        // SteamVR carries each place by its speeds for up to 60 ms. That takes no larger steps.
        let carried = |t: &Told| Told {
            place: carried(t.place, CARRY_NS),
            solved: carried(t.solved, CARRY_NS),
            ..*t
        };
        small_steps(&told.iter().map(carried).collect::<Vec<_>>());
        // Who measures gets the solver's own place, on the way too, and changes nothing shown.
        let again = app.find(side, 40);
        let hands = &app.s.hands;
        let measured = hands.place(SIDES[side], again[1].at_ns).unwrap();
        assert!(measured.tracked && apart(measured, again[1].solved) < 1e-6);
        assert!(apart(again[1].place, again[1].solved) > 0.01);
        assert_eq!(bits(app.ask(side, 0)), bits(again[1].place));
        ways.push(way * 100.0);
    }
    println!("ways, cm: {ways:.0?}");
    assert!(ways.iter().filter(|way| **way > 20.0).count() > 4);
}

/// Each answer about a hand that stays in view is the solver's own, bit for bit, and so is the one
/// carried on while the solver is busy.
#[test]
fn a_hand_that_is_never_lost_does_not_glide() {
    let mut app = App::new();
    for _ in 0..600 {
        for (side, told) in app.refresh(true).into_iter().enumerate() {
            assert!(told.place.tracked);
            assert_eq!(bits(told.place), bits(told.solved));
            let (hands, side) = (&app.s.hands, SIDES[side]);
            for ms in [0, 8, 60] {
                let busy = hands.place_while_solving(side, told.at_ns + ms * MS);
                assert_eq!(bits(busy.unwrap()), bits(carried(told.solved, ms * MS)));
            }
        }
    }
    let st = lock(&app.s.hands.state);
    assert!(st.hands.iter().all(|hand| hand.glide.is_none()));
}

/// What arrives is solved only after two more questions, before the find and in the glide. The
/// carried answers go on as the solver's do, and the glide starts at the newest of them.
#[test]
fn a_glide_goes_on_while_the_solver_is_busy() {
    let mut app = App::new();
    let mut before = app.refresh(false);
    (0..60).for_each(|_| before = app.refresh(false));
    app.s.made.play.held = [true; 2];
    let mut found = 0;
    for _ in 0..40 {
        let busy = {
            let _solving = lock(&app.s.hands.state);
            [0, 1].map(|side| [1, 2].map(|later| app.ask(side, later)))
        };
        app.arrive();
        app.now += REFRESH_NS;
        for side in 0..2 {
            // The solver is busy again at once: this is the answer that its last run left.
            let left = {
                let _solving = lock(&app.s.hands.state);
                app.ask(side, 0)
            };
            let now = app.told(side);
            for busy in [busy[side][1], left] {
                let (off, turn) = (apart(busy, now.place), turn_apart(busy, now.place));
                assert!(off < 0.02 && turn < 0.1, "hand {side}: {off} m, {turn}");
            }
            if !before[side].place.tracked && now.place.tracked {
                let glide = lock(&app.s.hands.state).hands[side].glide.unwrap();
                assert_eq!(glide.from_ns, now.at_ns);
                found += 1;
            }
            before[side] = now;
        }
    }
    assert_eq!(found, 2);
}

/// Both hands are lost and found again four times in 10 s, and by its number a light report comes
/// after two that never came.
#[test]
fn the_log_tells_how_the_hands_were_tracked() {
    let mut app = App::new();
    let log = Log::default();
    let _on = tracing::subscriber::set_default(log.clone());
    // While a program has one log, `tracing` drops for good each line that a thread without it
    // writes first. Other tests write this one.
    let _second = tracing::Dispatch::new(Log::default());
    let lines = |app: &mut App| -> Vec<String> {
        for _ in 0..1_300 {
            app.refresh(true);
            let mut all = std::mem::take(&mut *lock(&log.0));
            all.retain(|line| line.starts_with("vr hand tracking "));
            if !all.is_empty() {
                return all;
            }
        }
        panic!("no line in 10 s");
    };
    assert_eq!(lines(&mut app).len(), 2);
    let before = app.s.hands.status();
    let mut jumps = [0f32; 2];
    for _ in 0..4 {
        (0..59).for_each(|_| _ = app.refresh(false));
        let mut last = app.refresh(false);
        for _ in 0..60 {
            let now = app.refresh(true);
            for (jump, (last, now)) in jumps.iter_mut().zip(last.into_iter().zip(now)) {
                if now.place.tracked && !last.place.tracked {
                    *jump = jump.max(apart(now.solved, last.place));
                }
            }
            last = now;
        }
    }
    let mut packet = app.s.packet();
    // The newest exposure once more, which is not solved.
    packet[8..12].copy_from_slice(&(((app.s.t - EXPOSURE_NS) / 1000) as u32).to_le_bytes());
    packet[20] = 3;
    let _ = app.s.hands.lights(&packet, app.now);
    let told = lines(&mut app);
    let of = app.s.hands.status().exposures - before.exposures;
    for ((line, side), jump) in told.iter().zip(["left", "right"]).zip(jumps) {
        let start = format!("vr hand tracking hand={side} reports=66");
        assert!(line.starts_with(&start), "{line}");
        assert!(line.contains(" longest_gap_ms=15 gaps=0 seen="), "{line}");
        let of = format!(" of={of} far=0 missed=2 solve_ms=");
        assert!(line.contains(&of), "{line}");
        // No light timing runs here, so no flash is at a place or at a look.
        assert_eq!(line.matches("none").count(), 2, "{line}");
        assert_eq!(number(line, "left_over"), "none/none");
        assert!(line.contains(" returns=4 "), "{line}");
        let n = |key| -> f32 { number(line, key).parse().unwrap() };
        // Hidden for 500 ms, then found and confirmed.
        assert!((500.0..600.0).contains(&n("longest_unseen_ms")), "{line}");
        assert!(n("unseen_ms") < 20.0 && n("matched") >= 5.0, "{line}");
        assert!(n("found") >= 4.0 && n("searches") > 4.0 * 30.0, "{line}");
        // The app asks up to 8 ms after the find, and the hand moves at up to 1.6 m/s.
        assert!((n("jump_mm") - jump * 1e3).abs() < 15.0, "{jump} m: {line}");
    }
    assert_eq!(told.len(), 2);
}

/// The headset's clock starts over lower than a glide that is over, so each moment asked for lies far
/// before its start. The hand stays at its newest place, not where it was held for that glide: before
/// the light reports agree on the new clock, and while the first of them is solved.
#[test]
fn a_glide_that_is_over_stays_over_on_a_lower_clock() {
    let mut app = App::new();
    app.find(0, 60);
    let mut last = app.refresh(true)[0];
    for _ in 0..20 {
        last = app.refresh(true)[0];
    }
    let hands = &app.s.hands;
    let glide = lock(&hands.state).hands[0].glide.unwrap();
    let held = glide.held.position;
    assert!(crate::math::length(crate::math::sub(held, last.place.position)) > 0.1);
    let lower = app.now + AHEAD_NS - 5_000 * MS;
    let busy = {
        let _solving = lock(&hands.state);
        hands.place_at(Side::Left, lower).unwrap()
    };
    assert_eq!(bits(busy), bits(carried(last.solved, -CARRY_NS)));
    let free = hands.place_at(Side::Left, lower).unwrap();
    let at_ns = hands.exposure_clock(lower).unwrap();
    assert!(at_ns < glide.from_ns - 1_000 * MS);
    let solved = lock(&hands.state).place(0, at_ns, Some(lower)).unwrap();
    assert_eq!(bits(free), bits(solved));
}

/// 250 ms after a hand's last lights a moment is held and an earlier one is not yet. That is no find.
#[test]
fn a_hand_about_to_be_held_does_not_glide() {
    let mut app = App::new();
    app.s.made.play.held = [false; 2];
    let mut between = 0;
    for _ in 0..60 {
        app.arrive();
        let (later, now) = (app.ask(0, 2), app.ask(0, 0));
        between += usize::from(now.tracked && !later.tracked);
        assert!(lock(&app.s.hands.state).hands[0].glide.is_none());
    }
    assert!(between > 0);
}

/// Another tracker is put in while a hand glides, so the hand is lost and found again on its way. It
/// is held where the solver had it, not where it was shown. The way there goes on in small steps, and
/// the second glide starts from what was shown last.
#[test]
fn a_hand_lost_in_a_glide_glides_on() {
    let mut app = App::new();
    let mut told = app.find(0, 60);
    told.extend((0..3).map(|_| app.refresh(true)[0]));
    let last = told[told.len() - 1];
    hand_out_again(&app.s.hands);
    let new = app.s.hands.learner().take_rig();
    {
        let st = &mut *lock(&app.s.hands.state);
        st.learning.as_mut().unwrap().swapped_ns = None;
        st.renew(new, None, app.now);
        let put_in = st.renew(None, None, app.now + SWAP_WITHIN_NS).put_in;
        assert!(put_in.is_some());
    }
    let lost = app.refresh(true)[0];
    assert!(!lost.place.tracked);
    assert!(apart(lost.solved, last.solved) < apart(lost.solved, last.place) / 2.0);
    told.push(lost);
    for _ in 0..60 {
        if told[told.len() - 1].place.tracked {
            break;
        }
        told.push(app.refresh(true)[0]);
    }
    assert!(told[told.len() - 1].place.tracked, "the hand is not found");
    let again = told.len() - 2;
    let glide = lock(&app.s.hands.state).hands[0].glide.unwrap();
    assert_eq!(glide.from_ns, told[again].at_ns);
    assert!(
        glide.from_ns < told[0].at_ns + GLIDE_NS,
        "the first is over"
    );
    assert!(apart(told[again].place, told[again].solved) > 0.02);
    told.extend((0..14).map(|_| app.refresh(true)[0]));
    small_steps(&told[..=again]);
    small_steps(&told[again..]);
    let end = told[told.len() - 1];
    assert_eq!(bits(end.place), bits(end.solved));
}

/// The app asks for one moment again after each controller report. The place stays the same when
/// nothing came between, and also when the hand was found between.
#[test]
fn a_moment_asked_again_keeps_its_place() {
    let mut app = App::new();
    for _ in 0..60 {
        app.refresh(false);
    }
    app.s.made.play.held = [true; 2];
    let mut found = 0;
    for _ in 0..60 {
        let was = [0, 1].map(|side| app.ask(side, 0));
        assert_eq!(was.map(bits), [0, 1].map(|side| bits(app.ask(side, 0))));
        app.arrive();
        for (side, was) in was.into_iter().enumerate() {
            let again = app.ask(side, -1);
            if !was.tracked && again.tracked {
                found += 1;
                assert!(apart(was, again) < 1e-5 && turn_apart(was, again) < 1e-3);
            }
        }
    }
    assert_eq!(found, 2);
}
