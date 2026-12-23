//! The learner on made-up lights, where the truth is known. Both controllers move in front of the
//! made-up cameras of `solver_tests.rs`; the learner starts from cameras that are a little off, as
//! a factory's numbers are. No recording is needed.

use std::ffi::c_int;
use std::ptr::{null, null_mut};

use super::learn::{check, Learner};
use super::solver_tests::{noise, rig, seen_at};
use super::sys::Learned;
use super::*;

/// Hands are looked for ten times a second.
const STEP_NS: i64 = 100 * MS;

/// Where a camera is in camera 0's frame, and how much larger its picture is than its lens says.
#[derive(Clone, Copy)]
pub(super) struct Eye {
    pub at: Rigid,
    pub size: f64,
}

/// The made-up cameras.
pub(super) fn eyes() -> [Eye; 4] {
    let rig = rig();
    rig.calibration.cameras.map(|c| {
        let in_head = Rigid {
            p: c.in_head.position,
            q: c.in_head.orientation,
        };
        Eye {
            at: rig.camera0.inverse().compose(in_head),
            size: 1.0,
        }
    })
}

fn turn(degrees: [f64; 3]) -> [f64; 4] {
    from_rotvec(degrees.map(f64::to_radians))
}

/// How far each camera is off: degrees and millimetres of cameras 1 to 3, sizes of all four.
pub(super) struct Off {
    turned: [[f64; 3]; 3],
    moved: [[f64; 3]; 3],
    pub size: [f64; 4],
}

const NONE: Off = Off {
    turned: [[0.0; 3]; 3],
    moved: [[0.0; 3]; 3],
    size: [1.0; 4],
};

/// What a usual headset's factory numbers are off by.
pub(super) const USUAL: Off = Off {
    turned: [[0.4, -0.3, 0.2], [-0.5, 0.3, 0.4], [0.3, 0.6, -0.3]],
    moved: [[0.3, -0.2, 0.2], [-0.3, 0.1, 0.3], [0.2, 0.3, -0.2]],
    size: [1.002, 0.997, 1.004, 0.998],
};

/// Five starts from which another rig than the true one explains three cameras: the fourth stays
/// unexplained, and both halves of the poses agree on that rig.
const TRAPS: [Off; 5] = [
    Off {
        turned: [[-0.65, 0.45, 0.22], [0.15, 0.01, 0.27], [0.3, 0.02, -0.15]],
        moved: [
            [-0.27, 0.29, 0.18],
            [-0.37, -0.08, -0.24],
            [-0.39, -0.13, 0.0],
        ],
        size: [0.9986, 1.0065, 1.005, 0.9864],
    },
    Off {
        turned: [
            [-0.45, -0.36, -0.17],
            [2.66, 0.18, -0.28],
            [-0.31, 0.39, -0.19],
        ],
        moved: [
            [-1.01, -0.12, -0.43],
            [-0.14, -0.33, -0.53],
            [0.48, -0.1, 0.01],
        ],
        size: [1.0108, 1.0038, 0.9965, 0.9987],
    },
    Off {
        turned: [[-1.04, 0.72, 0.36], [0.24, 0.02, 0.44], [0.48, 0.03, -0.23]],
        moved: [
            [-0.27, 0.29, 0.18],
            [-0.37, -0.08, -0.24],
            [-0.39, -0.13, 0.0],
        ],
        size: [0.9981, 1.0091, 1.007, 0.981],
    },
    Off {
        turned: [[0.5, 1.36, 0.13], [1.96, 0.33, -1.48], [-2.08, -0.1, -1.4]],
        moved: [
            [-0.28, -0.39, 0.37],
            [-0.48, 0.8, 0.1],
            [-0.31, -0.24, -0.36],
        ],
        size: [1.0055, 0.9994, 0.9941, 1.0041],
    },
    Off {
        turned: [
            [-2.93, 2.16, 1.37],
            [-0.66, 1.17, -0.37],
            [-0.12, 0.65, -0.73],
        ],
        moved: [
            [-0.16, 0.39, 0.14],
            [-0.16, -0.4, 0.23],
            [0.06, -0.45, 0.42],
        ],
        size: [1.0019, 1.0033, 1.0041, 0.9899],
    },
];

pub(super) fn spoiled(off: &Off) -> [Eye; 4] {
    let mut eyes = eyes();
    for (c, eye) in eyes.iter_mut().enumerate() {
        eye.size = off.size[c];
        if c > 0 {
            eye.at.q = qmul(eye.at.q, turn(off.turned[c - 1]));
            eye.at.p = std::array::from_fn(|k| eye.at.p[k] + off.moved[c - 1][k] * 1e-3);
        }
    }
    eyes
}

fn cameras(eyes: &[Eye; 4]) -> [sys::Camera; 4] {
    let made = rig().cameras;
    std::array::from_fn(|c| sys::Camera {
        fx: (f64::from(made[c].fx) * eyes[c].size) as f32,
        fy: (f64::from(made[c].fy) * eyes[c].size) as f32,
        in_head: eyes[c].at.into_sys(),
        ..made[c]
    })
}

/// A hand `s` seconds in, in the head's axes: it wanders through half a metre and turns by up to
/// 50 degrees.
fn wander(side: usize, s: f64) -> Rigid {
    let out = [-1.0, 1.0][side];
    let wave = |hz: f64, late: f64| (std::f64::consts::TAU * (hz * s + late)).sin();
    Rigid {
        p: [
            out * 0.12 + 0.2 * wave(0.23, 0.1 * out),
            -0.2 + 0.2 * wave(0.31, 0.2 * out),
            -0.42 + 0.12 * wave(0.17, 0.3),
        ],
        q: qmul(
            from_rotvec([0.9 * wave(0.37, 0.2), 0.0, 0.0]),
            from_rotvec([0.0, 0.6 * wave(0.29, 0.15 * out), 0.4 * wave(0.13, 0.4)]),
        ),
    }
}

/// The made-up play: the true cameras, what the hands do, and what of it the headset reports.
pub(super) struct Play {
    pub rig: Rig,
    pub truth: [Eye; 4],
    /// The place of a hand in the head's axes, by side and second.
    pub hands: fn(usize, f64) -> Rigid,
    /// Which hands hold a controller.
    pub held: [bool; 2],
    /// Bit c: camera c sees nothing.
    pub covered: u32,
    /// The part of camera 1's lights that it misses.
    pub missed: f64,
    /// How far a light's centre may be off along x and y, px.
    pub noise: f64,
}

impl Default for Play {
    fn default() -> Play {
        Play {
            rig: rig(),
            truth: eyes(),
            hands: wander,
            held: [true; 2],
            covered: 0,
            missed: 0.0,
            noise: 0.15,
        }
    }
}

impl Play {
    pub(super) fn lights(&self, t: i64) -> [Vec<sys::Light>; 4] {
        let mut off = noise(t, self.noise);
        let mut chance = noise(!t, 0.5);
        std::array::from_fn(|c| {
            let mut out = Vec::new();
            let eye = &self.truth[c];
            let mut lens = self.rig.calibration.cameras[c].lens;
            lens[0] *= eye.size;
            lens[1] *= eye.size;
            let from_head = self.rig.camera0.compose(eye.at).inverse();
            for side in (0..2).filter(|&s| self.held[s] && self.covered >> c & 1 == 0) {
                let held = from_head.compose((self.hands)(side, t as f64 * 1e-9));
                for light in self.rig.calibration.controllers[side].lights {
                    let Some([u, v]) = seen_at(&lens, held, light) else {
                        continue;
                    };
                    let missed = c == 1 && chance() + 0.5 < self.missed;
                    // The corners of the picture are dark.
                    if (u - 254.0).hypot(v - 254.0) < 245.0 && !missed {
                        out.push(sys::Light {
                            x: (u + off()) as f32,
                            y: (v + off()) as f32,
                        });
                    }
                }
            }
            out
        })
    }

    /// Lets the learner watch from second `from` to `to`, all its work done at once, until `stop`
    /// says so of its result.
    fn watch(&self, l: &mut Learner, from: f64, to: f64, stop: fn(&Learned) -> bool) -> f64 {
        let mut t = (from * 1e9) as i64;
        while (t as f64) < to * 1e9 {
            if l.add(t, &self.lights(t)) {
                while l.work() {}
            }
            if stop(&l.result()) {
                break;
            }
            t += STEP_NS;
        }
        t as f64 * 1e-9
    }
}

fn learner(start: &[Eye; 4], known: Option<&[Eye; 4]>) -> Learner {
    let known = known.map(cameras);
    Learner::new(&cameras(start), known.as_ref(), &rig().controllers).expect("the numbers are sane")
}

/// The worst of the learned cameras: degrees and millimetres from the truth.
fn away(r: &Learned, truth: &[Eye; 4]) -> (f64, f64) {
    let mut worst = (0.0f64, 0.0f64);
    for c in (1..4).filter(|c| r.learned >> c & 1 != 0) {
        let k = &r.cameras[c].in_head;
        let q = qmul(conj(truth[c].at.q), k.orientation.map(f64::from));
        let turned = rotvec(q).iter().map(|v| v * v).sum::<f64>().sqrt();
        let moved = (0..3).map(|i| (f64::from(k.position[i]) - truth[c].at.p[i]).powi(2));
        worst.0 = worst.0.max(turned.to_degrees());
        worst.1 = worst.1.max(1e3 * moved.sum::<f64>().sqrt());
    }
    worst
}

const TAKEN: fn(&Learned) -> bool = |r| r.version > 0;
const NEVER: fn(&Learned) -> bool = |_| false;

#[test]
fn a_usual_headset_is_learned_within_a_twentieth_of_a_degree() {
    let w = Play::default();
    let mut l = learner(&spoiled(&USUAL), None);
    let first = w.watch(&mut l, 0.0, 60.0, TAKEN);
    let r = l.result();
    let (deg, mm) = away(&r, &w.truth);
    println!("first after {first:.1} s: {deg:.3} degrees, {mm:.2} mm, {r:?}");
    assert_eq!((r.version, r.learned, r.refused), (1, 0b1111, 0));
    let last = w.watch(&mut l, first + 0.1, 240.0, |r| r.done != 0);
    let r = l.result();
    let (deg, mm) = away(&r, &w.truth);
    println!("done after {last:.1} s: {deg:.3} degrees, {mm:.2} mm, {r:?}");
    assert!(r.done != 0 && r.poses <= 400);
    assert!(deg < 0.05 && mm < 0.5, "{deg:.3} degrees, {mm:.2} mm");
}

/// The learner's own rig is what the tracker takes: a hand is where it is.
#[test]
fn the_tracker_takes_a_learned_rig() {
    let w = Play::default();
    let mut l = learner(&spoiled(&USUAL), None);
    w.watch(&mut l, 0.0, 60.0, TAKEN);
    let [left, right] = &w.rig.controllers;
    let head = w.rig.camera0;
    let mut tracker = sys::Tracker::new(&l.result().cameras, left, right).expect("a whole rig");
    // The hands are held still, and the motion sensors say so.
    let w = Play {
        hands: |side, _| wander(side, 4.0),
        ..w
    };
    for t in (0..30).map(|k| 1_000 * MS + k * 16 * MS) {
        for side in 0..2 {
            let sensor = w.rig.calibration.controllers[side].sensor_turn;
            let q = qmul(wander(side, 4.0).q, sensor);
            let up = rotate(conj(q), [0.0, 9.80665, 0.0]).map(|v| v as f32);
            tracker.motion(side, t, &[0.0; 3], &up, &q.map(|v| v as f32));
        }
        tracker.lights(t, head.into_sys(), &w.lights(t));
    }
    for side in 0..2 {
        let h = tracker.pose(side, 1_480 * MS).expect("the hand is found");
        let want = wander(side, 4.0);
        let far = (0..3).map(|k| (f64::from(h.position[k]) - want.p[k]).powi(2));
        assert!(
            h.place_tracked != 0 && far.sum::<f64>().sqrt() < 2e-3,
            "{h:?}"
        );
    }
}

/// Hands lying still show one scene, whatever the noise: no start is spent on them.
#[test]
fn a_still_scene_starts_nothing() {
    let w = Play {
        hands: |side, _| wander(side, 4.0),
        ..Play::default()
    };
    let mut l = learner(&spoiled(&USUAL), None);
    w.watch(&mut l, 0.0, 120.0, NEVER);
    let r = l.result();
    assert_eq!((r.version, r.starts), (0, 0));
}

/// No start of these ends in a wrong rig, neither the first one passed nor any after it.
#[test]
fn a_start_that_traps_a_simple_search_is_learned_right_or_refused() {
    for (k, off) in TRAPS.iter().enumerate() {
        for from in [0.0, 100.0, 200.0, 300.0] {
            let w = Play::default();
            let mut l = learner(&spoiled(off), None);
            let mut version = 0;
            let mut t = from;
            while t < from + 15.0 {
                t = w.watch(&mut l, t, t + 1.0, NEVER);
                let r = l.result();
                if r.version != version {
                    version = r.version;
                    let (deg, mm) = away(&r, &w.truth);
                    println!(
                        "trap {k} from {from}: {:.1} s, {deg:.3} degrees, {mm:.2} mm",
                        t - from
                    );
                    assert!(
                        deg < 0.15 && mm < 1.0,
                        "trap {k}: {deg:.2} degrees, {mm:.2} mm"
                    );
                }
            }
            let r = l.result();
            println!(
                "trap {k} from {from}: version {version}, refused {}",
                r.refused
            );
            assert!(version > 0 || r.refused != 0 || r.fits == 0);
        }
    }
}

/// Factory numbers far off are refused, not learned to something near them.
#[test]
fn numbers_far_off_are_refused() {
    let turned = [[12.0, -9.0, 5.0], [-10.0, 14.0, -6.0], [9.0, 11.0, 13.0]];
    let w = Play::default();
    let mut l = learner(&spoiled(&Off { turned, ..NONE }), None);
    w.watch(&mut l, 0.0, 120.0, NEVER);
    assert_eq!(l.result().version, 0);
}

/// One camera turned by `degrees` about its x axis.
pub(super) fn turned(camera: usize, degrees: f64) -> [Eye; 4] {
    let mut off = Off { ..NONE };
    off.turned[camera - 1][0] = degrees;
    spoiled(&off)
}

/// A hand that turns and hardly moves.
fn in_place(side: usize, s: f64) -> Rigid {
    let (h, still) = (wander(side, s), wander(side, 4.0));
    let p = std::array::from_fn(|k| still.p[k] + 0.03 * (h.p[k] - still.p[k]));
    Rigid { p, q: h.q }
}

/// Scenes in which one check alone holds a rig back, and the check. Hands that turn in place;
/// a camera that joins late and has seen little; blurred lights; the same late camera; a camera
/// that misses a third of its lights; a camera further off than a factory's can be; a camera that
/// faces the hands and sees nothing.
fn rows() -> [(u32, Play, [Eye; 4]); 7] {
    fn aside(side: usize, s: f64) -> Rigid {
        let mut h = wander(side, s);
        h.p[0] = -0.45 + 0.3 * (h.p[0] + 0.12);
        h
    }
    let u = Play::default;
    let left = || Play {
        hands: aside,
        held: [true, false],
        ..u()
    };
    let usual = spoiled(&USUAL);
    [
        (
            check::POSES,
            Play {
                hands: in_place,
                ..u()
            },
            usual,
        ),
        (check::HALVES, left(), usual),
        (check::UNSEEN, Play { noise: 0.7, ..u() }, usual),
        (check::LIGHTS, left(), usual),
        (
            check::EXPLAINED,
            Play {
                missed: 0.35,
                ..u()
            },
            usual,
        ),
        (check::RANGE, u(), turned(1, 5.5)),
        (check::CAMERAS, Play { covered: 8, ..u() }, usual),
    ]
}

/// Each check alone holds back what it is there for, and without it that rig is handed out.
#[test]
fn every_check_holds_a_rig_back() {
    const ALL: u32 = 127;
    for (bit, w, start) in rows() {
        // Whether the check failed, and whether a rig that fails it was handed out.
        let run = |ignored: u32| {
            let mut l = learner(&start, None);
            l.ignore(ignored);
            let (mut failed, mut out) = (false, false);
            let (mut version, mut t) = (0, 0.0);
            while t < 40.0 && !out {
                t = w.watch(&mut l, t, t + 0.1, NEVER);
                let r = l.result();
                let bad = r.refused & bit != 0;
                failed |= bad;
                out = bad && r.version != version;
                version = r.version;
            }
            (failed, out)
        };
        assert_eq!(run(ALL & !bit), (true, false), "with check {bit} alone");
        assert_eq!(run(ALL), (true, true), "without check {bit}");
    }
}

/// Five wrong rigs, each with one camera turned by 1 to 4 degrees. Given as learned before, none is
/// handed out again: what comes out is right.
#[test]
fn a_wrong_rig_is_never_handed_out() {
    let w = Play::default();
    for (camera, degrees) in [(1, 1.9), (2, 3.1), (1, -3.5), (3, 1.3), (1, 3.6)] {
        let mut l = learner(&spoiled(&USUAL), Some(&turned(camera, degrees)));
        let (mut version, mut t) = (0, 0.0);
        while t < 90.0 {
            t = w.watch(&mut l, t, t + 0.1, NEVER);
            let r = l.result();
            if r.version != version {
                version = r.version;
                let (deg, mm) = away(&r, &w.truth);
                println!("camera {camera} by {degrees}: {t:.1} s, {deg:.3} degrees, {mm:.2} mm");
                assert!(deg < 0.15 && mm < 1.0);
            }
        }
        assert!(
            version > 0,
            "camera {camera} by {degrees} is never put right"
        );
    }
}

/// A camera that sees no hand is left out, and joins the rig when it does. Left out, it has a
/// picture of one pixel, which the tracker takes.
#[test]
fn a_camera_the_hand_never_faced_joins_later() {
    fn left(side: usize, s: f64) -> Rigid {
        let mut h = wander(side, s);
        if s < 60.0 {
            h.p[0] = -0.55 + 0.3 * (h.p[0] + 0.12);
        }
        h
    }
    let w = Play {
        hands: left,
        held: [true, false],
        ..Play::default()
    };
    let mut l = learner(&spoiled(&USUAL), None);
    w.watch(&mut l, 0.0, 60.0, TAKEN);
    let r = l.result();
    assert_eq!((r.version, r.learned, r.cameras[3].width), (1, 0b0111, 1));
    let [a, b] = &w.rig.controllers;
    assert!(sys::Tracker::new(&r.cameras, a, b).is_some());
    w.watch(&mut l, 60.0, 180.0, |r| r.learned == 0b1111);
    let r = l.result();
    let (deg, mm) = away(&r, &w.truth);
    assert!(r.learned == 0b1111 && r.cameras[3].width == 508);
    assert!(deg < 0.15 && mm < 1.0, "{deg:.3} degrees, {mm:.2} mm");
}

/// A camera turned by a degree is noticed and learned again; half a degree is not taken for it.
#[test]
fn a_camera_that_moved_is_learned_again() {
    for camera in 1..4 {
        for (degrees, moved) in [(1.0, true), (0.5, false)] {
            let before = Play::default();
            let mut l = learner(&spoiled(&USUAL), None);
            before.watch(&mut l, 0.0, 200.0, |r| r.done != 0);
            assert!(l.result().done != 0);
            let after = Play {
                truth: turned(camera, degrees),
                ..Play::default()
            };
            let starts = l.result().starts;
            let t = after.watch(&mut l, 200.0, 300.0, |r| r.stale != 0);
            println!(
                "camera {camera} by {degrees}: stale after {:.1} s",
                t - 200.0
            );
            assert_eq!(l.result().stale != 0, moved, "camera {camera} by {degrees}");
            if moved {
                assert_eq!(
                    l.result().starts,
                    starts,
                    "told before the search for a new rig"
                );
                after.watch(&mut l, t, t + 60.0, |r| r.stale == 0);
                let r = l.result();
                let (deg, mm) = away(&r, &after.truth);
                println!("  {deg:.3} degrees, {mm:.2} mm");
                assert!(r.stale == 0 && deg < 0.15 && mm < 1.0);
            }
        }
    }
}

/// Exposures that hide a hand by one camera now and by another then are bad exposures. Only a camera
/// that hides most of them has moved.
#[test]
fn bad_exposures_of_two_cameras_are_no_moved_camera() {
    let good = Play::default();
    let mut l = learner(&spoiled(&USUAL), None);
    good.watch(&mut l, 0.0, 200.0, |r| r.done != 0);
    assert!(l.result().done != 0);
    let bad = [1, 2].map(|camera| Play {
        truth: turned(camera, 1.0),
        ..Play::default()
    });
    for second in 200..300 {
        let w = match second % 4 {
            0 => &bad[0],
            2 => &bad[1],
            _ => &good,
        };
        w.watch(&mut l, f64::from(second), f64::from(second + 1), NEVER);
        assert_eq!(l.result().stale, 0, "after {} s", second - 200);
    }
}

/// A start that leaves a camera's lights unexplained ends before a fit over all its poses.
#[test]
fn a_start_that_explains_too_little_ends_there() {
    let w = Play {
        missed: 0.35,
        ..Play::default()
    };
    let mut l = learner(&spoiled(&USUAL), None);
    w.watch(&mut l, 0.0, 30.0, |r| r.refused != 0);
    let r = l.result();
    assert_eq!((r.refused, r.fits), (check::EXPLAINED, 0));
}

/// A known rig that finds no hand, not even with one camera left out, gives way to a new one.
#[test]
fn a_known_rig_that_finds_no_hand_is_replaced() {
    let off = Off {
        turned: [[2.0, 0.0, 0.0], [0.0, 2.5, 0.0], [-2.0, 1.0, 0.0]],
        ..NONE
    };
    let w = Play::default();
    let mut l = learner(&spoiled(&USUAL), Some(&spoiled(&off)));
    w.watch(&mut l, 0.0, 60.0, TAKEN);
    let (deg, mm) = away(&l.result(), &w.truth);
    assert!(l.result().version == 1 && deg < 0.15 && mm < 1.0);
}

/// A camera turned far about its own axis sees no light near where it is expected. It joins in
/// steps, within the first start.
#[test]
fn a_camera_far_off_joins_in_steps() {
    let mut off = Off { ..NONE };
    off.turned[2][2] = -4.5;
    let w = Play::default();
    let mut l = learner(&spoiled(&off), None);
    w.watch(&mut l, 0.0, 30.0, TAKEN);
    let r = l.result();
    assert_eq!((r.version, r.learned, r.starts), (1, 0b1111, 1));
}

/// Two cameras are too few for a rig, so each start fails. After minutes of that the learner still
/// starts soon once all four see the hands.
#[test]
fn failed_starts_do_not_delay_the_next_for_long() {
    let covered = Play {
        covered: 0b1100,
        ..Play::default()
    };
    let mut l = learner(&spoiled(&USUAL), None);
    covered.watch(&mut l, 0.0, 300.0, NEVER);
    assert!(l.result().starts > 5 && l.result().version == 0);
    let t = Play::default().watch(&mut l, 300.0, 340.0, TAKEN);
    assert!(l.result().version == 1 && t < 320.0, "{:.1} s", t - 300.0);
}

/// Poses found in blurred pictures are given up when their rig keeps failing: good pictures are not
/// weighed against them.
#[test]
fn poses_of_blurred_pictures_are_given_up() {
    let blurred = Play {
        noise: 0.9,
        ..Play::default()
    };
    let mut l = learner(&spoiled(&USUAL), None);
    blurred.watch(&mut l, 0.0, 60.0, NEVER);
    assert_eq!(l.result().version, 0);
    let t = Play::default().watch(&mut l, 60.0, 100.0, TAKEN);
    assert!(l.result().version == 1 && t < 80.0, "{:.1} s", t - 60.0);
}

/// A hand that stays in one place gives a dozen poses there and no more.
#[test]
fn a_hand_in_one_place_does_not_fill_the_store() {
    let w = Play {
        hands: in_place,
        ..Play::default()
    };
    let mut l = learner(&spoiled(&USUAL), None);
    w.watch(&mut l, 0.0, 120.0, NEVER);
    let r = l.result();
    assert!(r.poses > 0 && r.poses <= 12 * r.cells, "{r:?}");
}

/// Ten minutes of play with cameras that stay where they are: no rig is ever called old, be it
/// learned here or known from before.
#[test]
fn a_rig_that_did_not_move_is_kept() {
    let w = Play::default();
    for known in [None, Some(eyes())] {
        let mut l = learner(&spoiled(&USUAL), known.as_ref());
        w.watch(&mut l, 0.0, 600.0, |r| r.stale != 0);
        assert_eq!(l.result().stale, 0);
    }
}

/// A known rig stays at work and in use while hands turn in one place: too little for a fit that
/// passes, and a fit over it alone is worse.
#[test]
fn few_poses_do_not_spoil_a_known_rig() {
    fn in_one_place(side: usize, s: f64) -> Rigid {
        let (h, there) = (wander(side, s), wander(side, 4.0));
        let p = std::array::from_fn(|k| there.p[k] + 0.01 * (h.p[k] - there.p[k]));
        Rigid { p, q: h.q }
    }
    let w = Play {
        hands: in_one_place,
        noise: 0.4,
        ..Play::default()
    };
    let mut l = learner(&spoiled(&USUAL), Some(&eyes()));
    w.watch(&mut l, 0.0, 60.0, |r| r.version > 0 || r.stale != 0);
    let r = l.result();
    assert!(r.fits > 0 && r.version == 0 && r.stale == 0, "{r:?}");
}

/// A known rig 0.15 degrees off is replaced by a better one, but only over 400 poses.
#[test]
fn a_known_rig_is_replaced_only_over_many_poses() {
    let mut l = learner(&spoiled(&USUAL), Some(&turned(1, 0.15)));
    Play::default().watch(&mut l, 0.0, 200.0, |r| r.version > 0);
    let r = l.result();
    assert!(r.version == 1 && r.poses >= 400, "{r:?}");
}

/// The known rigs of the next tests are the true one, with its cameras changed by `edit`.
fn known_with(edit: impl FnOnce(&mut [sys::Camera; 4])) -> Learner {
    let mut known = cameras(&eyes());
    edit(&mut known);
    let start = cameras(&spoiled(&USUAL));
    Learner::new(&start, Some(&known), &rig().controllers).expect("the numbers are sane")
}

/// Of a known lens its size alone is taken. The rest is the factory's, in the fit and in the result.
#[test]
fn a_known_lens_with_other_numbers_makes_no_wrong_rig() {
    let edits: [fn(&mut [sys::Camera; 4]); 3] = [
        |c| c[1].fy *= 1.02,
        |c| c[1].cx += 3.0,
        |c| c[1].kb4[0] += 0.01,
    ];
    let w = Play::default();
    let lens = |c: &sys::Camera| (c.cx, c.cy, c.kb4, c.width, c.height);
    for (k, edit) in edits.into_iter().enumerate() {
        let mut l = known_with(edit);
        let mut t = 0.0;
        while t < 200.0 {
            t = w.watch(&mut l, t, t + 5.0, NEVER);
            let r = l.result();
            let (deg, mm) = away(&r, &w.truth);
            assert!(deg < 0.15 && mm < 1.0, "{k}: {deg:.2} degrees, {mm:.2} mm");
            for (c, f) in r.cameras.iter().zip(&rig().cameras) {
                assert_eq!(lens(c), lens(f));
                assert!((c.fy / c.fx - f.fy / f.fx).abs() < 1e-5);
            }
        }
        assert_eq!((l.result().learned, l.result().stale), (0b1111, 0));
    }
}

/// A known rig the range check would refuse counts as none: a start is made at once.
#[test]
fn a_known_rig_out_of_range_counts_as_none() {
    let edits: [fn(&mut [sys::Camera; 4]); 3] = [
        |c| c[2].in_head.orientation = turn([20.0, 0.0, 0.0]).map(|v| v as f32),
        |c| c[2].in_head.position[1] += 0.01,
        |c| c[2].fx *= 1.05,
    ];
    let w = Play::default();
    for edit in edits {
        let mut l = known_with(edit);
        assert_eq!(l.result().learned, 0);
        w.watch(&mut l, 0.0, 60.0, TAKEN);
        let r = l.result();
        let (deg, mm) = away(&r, &w.truth);
        assert!(r.version == 1 && r.starts == 1 && deg < 0.15 && mm < 1.0);
    }
}

/// A known rig with camera 0's lens size alone wrong is replaced too.
#[test]
fn a_wrong_size_of_camera_0_is_worth_a_new_version() {
    for size in [1.004, 1.01, 1.02] {
        let mut known = eyes();
        known[0].size = size;
        let mut l = learner(&spoiled(&USUAL), Some(&known));
        Play::default().watch(&mut l, 0.0, 200.0, TAKEN);
        let r = l.result();
        let got = r.cameras[0].fx / rig().cameras[0].fx;
        assert!(r.version > 0 && (got - 1.0).abs() < 0.001, "{size}: {got}");
    }
}

/// One second in a minute shows a camera a degree off its place. An hour of that makes no rig stale,
/// be it learned here or known from before.
#[test]
fn a_bad_second_a_minute_never_makes_a_rig_stale() {
    let good = Play::default();
    let bad = Play {
        truth: turned(1, 1.0),
        ..Play::default()
    };
    for known in [None, Some(&eyes())] {
        let mut l = learner(&spoiled(&USUAL), known);
        good.watch(&mut l, 0.0, 60.0, TAKEN);
        for t in (0..9_000).map(|k| 60_000 * MS + k * 400 * MS) {
            let minute = t % (60_000 * MS);
            let w = if minute < 1_000 * MS { &bad } else { &good };
            if l.add(t, &w.lights(t)) {
                while l.work() {}
            }
            assert_eq!(l.result().stale, 0, "after {} minutes", t / (60_000 * MS));
        }
    }
}

/// A camera moves and moves back: the start lands on the rig handed out before. The rig stays marked
/// stale until a new version, and that comes.
#[test]
fn only_a_new_version_ends_stale() {
    let w = Play::default();
    let mut l = learner(&spoiled(&USUAL), None);
    w.watch(&mut l, 0.0, 200.0, |r| r.done != 0);
    let moved = Play {
        truth: turned(1, 1.0),
        ..Play::default()
    };
    let mut t = moved.watch(&mut l, 200.0, 300.0, |r| r.stale != 0);
    let before = l.result().version;
    while t < 400.0 && l.result().version == before {
        assert_eq!(l.result().stale, 1);
        if l.add((t * 1e9) as i64, &w.lights((t * 1e9) as i64)) {
            while l.work() {
                let r = l.result();
                assert!(r.stale == 1 || r.version > before);
            }
        }
        t += 0.1;
    }
    let r = l.result();
    let (deg, _) = away(&r, &w.truth);
    assert!(r.version > before && r.stale == 0 && deg < 0.15);
}

/// Memory runs out in each of many pieces in turn, before and after the first rig: the rig handed
/// out is untouched and not called stale, and the learner goes on.
#[test]
fn no_memory_costs_the_poses_and_not_the_rig() {
    let w = Play::default();
    let mut l = learner(&spoiled(&USUAL), None);
    let mut t = 0.0;
    for piece in 0..60 {
        let mut n = 0;
        while n <= piece {
            if l.add((t * 1e9) as i64, &w.lights((t * 1e9) as i64)) {
                while n < piece && l.work() {
                    n += 1;
                }
                n += 1;
            }
            t += 0.1;
        }
        l.ignore(check::NO_MEMORY);
        l.work();
        l.ignore(0);
        assert_eq!(l.result().stale, 0);
    }
    t = w.watch(&mut l, t, t + 60.0, TAKEN);
    let r = l.result();
    assert!(r.version > 0);
    l.ignore(check::NO_MEMORY);
    t = w.watch(&mut l, t + 0.5, t + 2.0, NEVER);
    let after = l.result();
    assert_eq!((after.version, after.stale), (r.version, 0));
    assert_eq!(format!("{:?}", after.cameras), format!("{:?}", r.cameras));
    t = w.watch(&mut l, t, t + 200.0, |r| r.done != 0);
    // The rig handed out went on by itself: no search for another was needed.
    let done = l.result();
    assert_eq!((done.done, done.starts), (1, r.starts));
    let moved = Play {
        truth: turned(1, 1.0),
        ..Play::default()
    };
    moved.watch(&mut l, t, t + 100.0, |r| r.stale != 0);
    assert_eq!(l.result().stale, 1);
}

/// Camera 0 looks 60 degrees further to the left and the hands stay to the right: it faces none, and
/// the factory's numbers alone tie the others to its frame. The rig is within a degree, and camera 0
/// joins when it sees a hand.
#[test]
fn a_rig_without_camera_0_passes_and_camera_0_joins() {
    fn right(side: usize, s: f64) -> Rigid {
        let mut h = wander(side, s);
        let middle = if s < 60.0 { 0.2 } else { -0.2 };
        h.p[0] = middle + 0.4 * h.p[0];
        h
    }
    let left = Rigid {
        p: [0.0; 3],
        q: turn([0.0, 60.0, 0.0]),
    };
    let seen_from_there = |mut eyes: [Eye; 4]| {
        for eye in &mut eyes[1..] {
            eye.at = left.inverse().compose(eye.at);
        }
        eyes
    };
    let mut w = Play {
        hands: right,
        truth: seen_from_there(eyes()),
        ..Play::default()
    };
    w.rig.camera0 = w.rig.camera0.compose(left);
    let mut l = learner(&seen_from_there(spoiled(&USUAL)), None);
    w.watch(&mut l, 0.0, 60.0, TAKEN);
    let r = l.result();
    let (deg, mm) = away(&r, &w.truth);
    println!("without camera 0: {deg:.3} degrees, {mm:.2} mm");
    assert_eq!((r.version, r.learned, r.cameras[0].width), (1, 0b1110, 1));
    assert!(deg < 1.0, "{deg:.3} degrees");
    w.watch(&mut l, 60.0, 180.0, |r| r.learned == 0b1111);
    let r = l.result();
    let (deg, mm) = away(&r, &w.truth);
    println!("with it: {deg:.3} degrees, {mm:.2} mm");
    assert!(r.learned == 0b1111 && deg < 0.15 && mm < 1.0);
}

/// The library takes no camera, light or controller that cannot be.
#[test]
fn a_rig_that_cannot_be_is_refused() {
    type Fault = fn(&mut [sys::Camera; 4], &mut [sys::Controller; 2]);
    let faults: [Fault; 12] = [
        |c, _| c[1].fx = f32::NAN,
        |c, _| c[1].fy = 0.0,
        |c, _| c[2].cx = f32::INFINITY,
        |c, _| c[2].kb4[3] = f32::NAN,
        |c, _| c[3].width = 0,
        |c, _| c[3].height = -1,
        |c, _| c[3].width = i32::MAX,
        |c, _| c[0].in_head.position[1] = f32::NAN,
        |c, _| c[0].in_head.orientation = [0.0; 4],
        |_, h| h[0].leds[16].position[0] = f32::NAN,
        |_, h| h[1].leds[3].normal = [0.0; 3],
        |_, h| h[1].led_visibility = f32::NAN,
    ];
    let good = (cameras(&eyes()), rig().controllers);
    for (k, fault) in faults.iter().enumerate() {
        let (mut c, mut h) = good;
        fault(&mut c, &mut h);
        assert!(Learner::new(&c, None, &h).is_none(), "fault {k} as factory");
        let own = Learner::new(&good.0, Some(&c), &good.1).is_none();
        assert_eq!(own, k < 9, "fault {k} as known");
    }
}

/// Light centres and times that cannot be are dropped: the learner ends where it does without them.
#[test]
fn bad_exposures_change_nothing() {
    let w = Play::default();
    let bad = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -1.0,
        508.5,
        1e30,
    ];
    let run = |spoil: bool| {
        let mut l = learner(&spoiled(&USUAL), None);
        for k in 0..600i64 {
            let t = k * STEP_NS;
            let mut lights = w.lights(t);
            if spoil {
                l.add(i64::MIN, &lights);
                l.add(i64::MAX, &lights);
                for (c, seen) in lights.iter_mut().enumerate() {
                    let x = bad[(k as usize + c) % bad.len()];
                    seen.insert(0, sys::Light { x, y: 100.0 });
                    seen.push(sys::Light { x: 100.0, y: x });
                }
            }
            l.add(t, &lights);
            if spoil {
                // Again, and from before: a single one is late, not a new clock.
                for t in [t, t - 1, t - 2 * JUMP_NS] {
                    l.add(t, &lights);
                }
            }
            while l.work() {}
        }
        l.result()
    };
    let (clean, spoilt) = (run(false), run(true));
    assert!(clean.version > 0);
    assert_eq!(format!("{clean:?}"), format!("{spoilt:?}"));
}

/// The clock starts over an hour earlier: the learner takes the new one.
#[test]
fn a_clock_that_starts_over_is_followed() {
    let w = Play::default();
    let mut l = learner(&spoiled(&USUAL), None);
    let hour = 3_600_000 * MS;
    l.add(hour, &w.lights(0));
    assert!(w.watch(&mut l, 0.0, 60.0, TAKEN) < 30.0);
}

#[test]
fn work_that_is_not_due_does_nothing() {
    let mut l = learner(&eyes(), None);
    assert!(!l.work() && !l.work());
    assert!(!l.add(0, &std::array::from_fn(|_| Vec::new())));
    assert!(!l.work());
    assert_eq!(l.result().version, 0);
}

/// This thread's own processor time, ms: other work on the machine does not count.
fn spent_ms() -> f64 {
    #[repr(C)]
    #[derive(Default)]
    struct Time {
        s: i64,
        ns: i64,
    }
    unsafe extern "C" {
        fn clock_gettime(clock: c_int, out: *mut Time) -> c_int;
    }
    const THREAD: c_int = if cfg!(target_os = "macos") { 16 } else { 3 };
    let mut t = Time::default();
    // SAFETY: `t` has the layout of a 64-bit `timespec` and lives through the call.
    unsafe { clock_gettime(THREAD, &mut t) };
    t.s as f64 * 1e3 + t.ns as f64 * 1e-6
}

/// Lights of lamps, the same number in every camera, in new places each time.
fn lamps(t: i64, n: usize, out: &mut [Vec<sys::Light>; 4]) {
    let mut r = t as u64 | 1;
    let mut next = || {
        r = r.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (r >> 40) as f32 / (1u64 << 24) as f32 * 500.0
    };
    for lights in out {
        while lights.len() < n {
            lights.push(sys::Light {
                x: next(),
                y: next(),
            });
        }
    }
}

/// Fits move the poses that are kept. The places they fill are counted where they are now: never more
/// than the hands have been in.
#[test]
fn places_are_counted_where_the_poses_are_now() {
    let mut known = eyes();
    known.iter_mut().for_each(|eye| eye.size = 1.008);
    let w = Play {
        hands: |side, s| wander(side, (s * 2.5).floor() % 20.0 / 2.5),
        ..Play::default()
    };
    let mut l = learner(&spoiled(&USUAL), Some(&known));
    let mut been = std::collections::HashSet::new();
    for t in (0..1_200).map(|k| k * STEP_NS) {
        for side in 0..2 {
            let hand = (w.hands)(side, t as f64 * 1e-9);
            let p = w.rig.camera0.inverse().compose(hand).p;
            been.insert((side, p.map(|v| (v / 0.06).floor() as i32)));
        }
        if l.add(t, &w.lights(t)) {
            while l.work() {}
        }
        let r = l.result();
        assert!(
            r.cells <= been.len() as u32,
            "{} of {}",
            r.cells,
            been.len()
        );
    }
}

/// No piece takes longer than 150 ms of processor time: under 55 on an M-series Mac, the rest is
/// for slower machines. A fit over a full store and a search among lamps are the longest.
#[test]
fn a_piece_of_work_is_short() {
    let play = |covered, missed| Play {
        covered,
        missed,
        ..Play::default()
    };
    // What is seen, lamps a camera, seconds, and whether the rig is known.
    let rows = [
        ("a full store", play(0, 0.0), 0, 90, false),
        ("a camera that only half joins", play(0, 0.5), 0, 120, false),
        ("hands among lamps", play(0, 0.0), 60, 30, false),
        ("lamps alone", play(15, 0.0), 60, 30, false),
        ("lamps alone, a known rig", play(15, 0.0), 60, 30, true),
        ("more lamps than are searched", play(0, 0.0), 61, 5, false),
    ];
    let mut full = f64::MAX; // the first row's longest piece
    for (name, w, n, seconds, known) in rows {
        let mut l = learner(&spoiled(&USUAL), known.then_some(&eyes()));
        l.ignore(check::CAMERAS);
        let (mut longest, mut all, mut add) = (0.0f64, 0.0, 0.0f64);
        for t in (0..10 * seconds).map(|k| k * STEP_NS) {
            let mut lights = w.lights(t);
            lamps(t, n, &mut lights);
            let from = spent_ms();
            let mut due = l.add(t, &lights);
            add = add.max(spent_ms() - from);
            while due {
                let from = spent_ms();
                due = l.work();
                let ms = spent_ms() - from;
                longest = longest.max(ms);
                all += ms;
            }
        }
        let r = l.result();
        println!(
            "{name}: longest piece {longest:.1} ms, all {all:.0} ms, longest add {add:.3} ms, \
             {} poses, {} starts, learned {:04b}",
            r.poses, r.starts, r.learned
        );
        assert!(longest < 150.0 && add < 5.0);
        // One fit or one search, never several in a row.
        assert!(longest < 1.7 * full, "{name}");
        full = if full == f64::MAX { longest } else { full };
        assert!(n > 0 || r.poses == 400);
        assert!(n <= 60 || r.starts == 0);
    }
}

/// The object may be freed after any piece, with work still due, and asked for its result there.
#[test]
fn it_can_be_freed_between_any_two_pieces() {
    let w = Play::default();
    // Runs so many pieces, or up to the first rig; then the learner is freed. Returns how many.
    let run = |most: usize| {
        let mut l = learner(&spoiled(&USUAL), None);
        let (mut done, mut t) = (0, 0);
        while done < most && l.result().version == 0 {
            let mut due = l.add(t, &w.lights(t));
            while due && done < most {
                due = l.work();
                done += 1;
            }
            t += STEP_NS;
        }
        done
    };
    let whole = run(usize::MAX);
    println!("{whole} pieces to the first rig");
    for most in (0..whole).filter(|k| k % 23 == 0 || k + 15 > whole) {
        assert_eq!(run(most), most);
    }
}

/// Null is refused as an argument of `new`. Elsewhere it stands for no object, no lights, no
/// counts or no result.
#[test]
fn null_is_nothing() {
    let (camera, hand) = (cameras(&eyes()), &rig().controllers[0]);
    let (lights, nine): ([*const sys::Light; 4], [u32; 4]) = ([null(); 4], [9; 4]);
    let (camera, at, count) = (camera.as_ptr(), lights.as_ptr(), nine.as_ptr());
    let nothing = null_mut();
    // SAFETY: the header allows null for each of these; what is not null is readable, and the
    // object is live until its one `free`.
    unsafe {
        assert!(sys::pf_hands_learn_new(null(), null(), hand, hand).is_null());
        assert!(sys::pf_hands_learn_new(camera, null(), null(), hand).is_null());
        assert!(sys::pf_hands_learn_new(camera, null(), hand, null()).is_null());
        assert!(!sys::pf_hands_learn_add(nothing, 0, at, count));
        assert!(!sys::pf_hands_learn_work(nothing));
        assert!(!sys::pf_hands_learn_result(
            nothing,
            &mut Learned::default()
        ));
        sys::pf_hands_learn_ignore(nothing, 1);
        sys::pf_hands_learn_free(nothing);
        let live = sys::pf_hands_learn_new(camera, null(), hand, hand);
        assert!(!live.is_null());
        assert!(!sys::pf_hands_learn_add(live, 1, at, count));
        assert!(!sys::pf_hands_learn_add(live, 2, null(), count));
        assert!(!sys::pf_hands_learn_add(live, 3, at, null()));
        assert!(!sys::pf_hands_learn_result(live, null_mut()));
        sys::pf_hands_learn_free(live);
    }
}
