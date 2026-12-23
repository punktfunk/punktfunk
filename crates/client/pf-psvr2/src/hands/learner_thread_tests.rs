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
use super::tests::{moving_report, T0};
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
        let dir = std::env::temp_dir().join(format!("pf-rig-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Dir(dir)
    }

    fn files(&self) -> Vec<PathBuf> {
        let Ok(all) = std::fs::read_dir(&self.0) else {
            return Vec::new();
        };
        let mut all: Vec<PathBuf> = all.map(|f| f.unwrap().path()).collect();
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
struct Made {
    factory: CameraCalibration,
    /// Where the pose record's places put camera 0 in the head, before word 88 is taken back.
    camera0: Rigid,
    /// Those places: cameras 0, 2 and 3 in the head.
    places: [[f64; 3]; 3],
    play: Play,
}

/// `number` tells two headsets apart: by one number of a lens.
fn made(number: usize) -> Made {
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

/// The messages logged by this test and by the learner threads it starts.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn count(&self, message: &str) -> usize {
        lock(&self.0).iter().filter(|m| *m == message).count()
    }
}

impl tracing::field::Visit for Log {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            lock(&self.0).push(format!("{value:?}"));
        }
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

    /// Plays until the thread stands before a piece of work. The test holds the gate.
    fn until_held(&mut self) {
        while !self.hands.learner().desk().held() {
            self.expose();
            self.t += 100 * MS;
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Plays for `ms` at 60 exposures a second, with the controllers' reports. After each exposure,
    /// where each hand is said to be at it.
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

/// The rig in use, put out once more by the learner's side.
fn hand_out_again(h: &Hands) {
    let (factory, rig) = {
        let st = lock(&h.state);
        (
            st.learning.as_ref().unwrap().factory.clone(),
            st.rig.clone(),
        )
    };
    h.learner()
        .desk()
        .hand_out(&factory, (*rig).clone(), None, false);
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
    let (factory, rig) = (
        learning(&s.hands, |l| l.factory.clone()),
        lock(&s.hands.state).rig.clone(),
    );
    s.change(made(1));
    s.hands
        .learner()
        .desk()
        .hand_out(&factory, (*rig).clone(), None, false);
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
    std::fs::create_dir(dir.files()[0].with_extension("new")).unwrap();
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
    let given = rig.for_tracker(&full).map(|l| l.len());
    assert_eq!(given, std::array::from_fn(|c| usize::from(c != out)));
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

/// The three rules of a swap, with the rig in use handed out again: not while a hand is seen, but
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

/// A headset that starts again at 0 gets the turn its file holds, until its own is over 1 degree.
/// The file follows, once a minute.
#[test]
fn a_small_turn_gives_way_to_the_stored_one() {
    let dir = Dir::new("turn");
    let mut s = Session::new(made(0), Some(&dir));
    s.word = 0.4;
    let used = |s: &Session| learning(&s.hands, |l| l.turn.unwrap()).to_degrees();
    assert!(s.learn(60, Session::placed).is_some());
    assert!((used(&s) - 0.4).abs() < 1e-3, "nothing is stored");
    assert!(dir.json()["turn"].is_null());
    s.word = 1.8;
    let stored = |_: &Session| dir.json()["turn"].is_number();
    let late = s.learn(100, stored).unwrap();
    assert!((50.0..62.0).contains(&late), "{late} s");
    drop(s);

    let mut s = Session::new(made(0), Some(&dir));
    s.word = 0.4;
    s.expose();
    assert!((used(&s) - 1.8).abs() < 1e-3);
    s.hands.learner().settle();
    s.t += 1_100 * MS;
    s.word = 1.1;
    s.expose();
    assert!((used(&s) - 1.1).abs() < 1e-3);

    // A file read after the first look counts at once, not a second later.
    s.hands.learner().settle();
    s.change(made(1));
    s.change(made(0));
    (s.word, s.t) = (0.4, s.t + EXPOSURE_NS);
    s.expose();
    assert!((used(&s) - 0.4).abs() < 1e-3);
    s.hands.learner().settle();
    s.t += EXPOSURE_NS;
    s.expose();
    assert!((used(&s) - 1.1).abs() < 1e-3);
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

/// One second of play as packets, and what they take: with the learner's thread inside a piece of
/// work, or at its mutex, a light report takes what it takes with the thread idle.
#[test]
fn a_light_report_never_waits_for_the_learner() {
    let mut s = learned(made(0), None);
    s.play(1_000);
    let longest = |s: &mut Session| {
        let mut worst = Duration::ZERO;
        for _ in 0..60 {
            let packet = s.packet();
            let _ = s.headset.feed_pose(&s.pose_record(), s.t);
            (0..2).for_each(|side| s.report(side, s.t));
            let from = std::time::Instant::now();
            s.hands.lights(&packet, s.t + LIGHTS_WAY_NS).unwrap();
            worst = worst.max(from.elapsed());
            s.t += EXPOSURE_NS;
        }
        worst
    };
    s.hands.learner().settle();
    let idle = longest(&mut s);
    let desk = s.hands.learner().desk().clone();
    let gate = lock(&desk.gate);
    s.until_held();
    let held = longest(&mut s);
    assert!(desk.held());
    let mail = desk.hold();
    let at_mutex = longest(&mut s);
    drop((mail, gate));
    println!("longest light report: idle {idle:?}, in a piece {held:?}, at the mutex {at_mutex:?}");
    // From another thread, so a call that waits fails here and does not hang.
    let gate = lock(&desk.gate);
    let mail = desk.hold();
    let (packet, at) = (s.packet(), s.t + LIGHTS_WAY_NS);
    let (done, returned) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let _ = s.hands.lights(&packet, at);
            done.send(()).unwrap();
        });
        let back = returned.recv_timeout(Duration::from_secs(5));
        drop((mail, gate));
        assert!(back.is_ok(), "the call waited for the learner");
    });
}

/// The slot holds one exposure: while the learner works the others are dropped.
#[test]
fn the_slot_holds_one_exposure() {
    let mut s = Session::new(made(0), None);
    let desk = s.hands.learner().desk().clone();
    let mail = desk.hold();
    s.expose();
    drop(mail);
    assert_eq!(desk.waiting(), None, "dropped at the mutex");
    let gate = lock(&desk.gate);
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

/// Packets of ten exposures a second, for a session that is closed at any moment.
fn packets(made: &Made, n: usize) -> Vec<(i64, Vec<u8>)> {
    let lens = &made.play.rig.calibration.cameras[0].lens;
    let at = |k: usize| T0 + k as i64 * 100 * MS;
    let packet = |t: i64| light_packet((t / 1000) as u32, lens, &made.play.lights(t));
    (0..n).map(|k| (at(k), packet(at(k)))).collect()
}

/// Closed with work due, before the first exposure, right after a rig was handed out, by
/// `finish` or without: the thread is gone each time, and dropping took no longer than a piece.
#[test]
fn it_can_be_closed_at_any_moment() {
    let dir = Dir::new("close");
    let made = made(0);
    let packets = packets(&made, 60);
    let worst = std::cell::Cell::new(Duration::ZERO);
    let close = |hands: Hands, finish: bool| {
        let desk = Arc::downgrade(hands.learner().desk());
        if finish {
            hands.finish();
        }
        let from = std::time::Instant::now();
        drop(hands);
        worst.set(worst.get().max(from.elapsed()));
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
            let _ = hands.lights(packet, *t);
            if k < 20 {
                hands.learner().settle();
            }
        }
        std::thread::sleep(Duration::from_micros(37 * round as u64));
        close(hands, round % 2 == 0);
    }
    // A stored rig is handed out at the start: closed before, while and after it is put in.
    let hands = open(Some(&dir));
    for (t, packet) in &packets {
        let _ = hands.lights(packet, *t);
        hands.learner().settle();
    }
    drop(hands);
    assert_eq!(dir.files().len(), 1);
    let mut put_in = 0;
    for round in 0..300 {
        let hands = open(Some(&dir));
        std::thread::sleep(Duration::from_micros(7 * round));
        std::thread::scope(|scope| {
            if round % 3 == 0 {
                scope.spawn(|| hands.finish());
            }
            for (t, packet) in &packets[..round as usize % 4] {
                let _ = hands.lights(packet, *t);
            }
        });
        put_in += usize::from(lock(&hands.state).tracker.is_some());
        close(hands, round % 2 == 0);
    }
    println!(
        "{put_in} of 300 closed after the rig was put in, longest drop {:?}",
        worst.get()
    );
    assert!(put_in > 20 && put_in < 280);
    assert!(worst.get() < Duration::from_secs(2));
}

/// The end of the placing waits for the thread, so that no drop does.
#[test]
fn a_finished_one_has_no_thread() {
    let mut s = Session::new(made(0), None);
    let desk = s.hands.learner().desk().clone();
    let gate = lock(&desk.gate);
    s.until_held();
    s.hands.finish();
    let end = s.t + 10_000 * MS;
    s.hands.due(end);
    assert!(lock(&s.hands.timing).timing.finished(end));
    assert!(!s.hands.finished(end), "the thread is inside a piece");
    let pieces = desk.pieces();
    drop(gate);
    let from = std::time::Instant::now();
    while !s.hands.learner().ended() {
        assert!(
            from.elapsed() < Duration::from_secs(20),
            "it was not told to end"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(s.hands.finished(end));
    assert_eq!(desk.pieces(), pieces + 1, "no piece after the stop");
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
