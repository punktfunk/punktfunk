//! The C++ solver on made-up motion, where the truth is known. Both controllers swing in front of
//! four made-up cameras; their lights, from the built-in table, are projected into the pictures
//! and their motion sensors read what such a swing gives. No recording is needed.
//! `tests/hands_sitting.rs` runs the same solver on a real one.

use std::ffi::c_int;

use super::*;
use crate::hands::calibration::kb4;
use crate::hands::calibration::tests::{file, without_a_table};
use crate::hands::of_headset::tests::{headset, record};
use crate::hands::of_headset::CAMERA0;

/// 66 motion reports and 60 exposures a second, as the devices send.
const REPORT_NS: i64 = 15 * MS;
const EXPOSURE_NS: i64 = 16_683_333;
const START_NS: i64 = ORIGIN_NS;
/// A light shows while the camera is within 70 degrees of where it faces.
const SHOWS: f64 = 0.342;
const NAN: f32 = f32::NAN;
/// Each controller tells its turn in a world of its own: this far about y from the head's.
const OWN_WORLD: f64 = 1.2;

pub(super) fn rig() -> Rig {
    let bytes = file(|v| {
        without_a_table(v);
        // Two cameras above and two below, turned outwards and down as x, y degrees.
        let places = [
            ([-0.06, 0.02], [-25.0, 12.0]),
            ([0.06, 0.02], [-25.0, -12.0]),
            ([-0.05, -0.03], [-40.0, 35.0]),
            ([0.05, -0.03], [-40.0, -35.0]),
        ];
        for (c, ([x, y], [down, side])) in places.into_iter().enumerate() {
            let turn = |v: [f64; 3]| from_rotvec(v.map(f64::to_radians));
            let q = qmul(turn([0.0, side, 0.0]), turn([down, 0.0, 0.0]));
            v["cameras"][c]["in_head"] =
                serde_json::json!({"position": [x, y, -0.08], "orientation": q});
        }
    });
    Rig::new(Calibration::parse(&bytes).unwrap())
}

/// The light frame of a controller `t_ns` into its swing: up to 1.2 m/s and 7 rad/s.
fn truth(side: usize, t_ns: i64) -> Rigid {
    let s = (t_ns - START_NS) as f64 * 1e-9;
    let out = [-1.0, 1.0][side];
    let wave = |hz: f64, late: f64| (std::f64::consts::TAU * (hz * s + late)).sin();
    Rigid {
        p: [
            out * 0.17 + 0.06 * wave(0.7, 0.1),
            -0.25 + 0.15 * wave(1.2, 0.0),
            -0.42 + 0.05 * wave(0.9, 0.3),
        ],
        q: qmul(
            from_rotvec([0.9 * wave(1.2, 0.2), 0.0, 0.0]),
            from_rotvec([0.0, out * 0.3 * wave(0.8, 0.0), 0.2 * wave(0.5, 0.4)]),
        ),
    }
}

/// What the motion sensor of `side` reads at `t`: turn rate, push and its own turn.
fn reading(rig: &Rig, side: usize, t: i64) -> ([f32; 3], [f32; 3], [f32; 4]) {
    reading_of(rig, side, t, |t| truth(side, t))
}

/// The same for a hand whose light frame is at `at` in the world.
pub(super) fn reading_of(
    rig: &Rig,
    side: usize,
    t: i64,
    at: impl Fn(i64) -> Rigid,
) -> ([f32; 3], [f32; 3], [f32; 4]) {
    let c = &rig.calibration.controllers[side];
    let sensor = |t: i64| {
        at(t).compose(Rigid {
            p: c.sensor_place,
            q: c.sensor_turn,
        })
    };
    let h = 1e-3;
    let (before, now, after) = (sensor(t - MS), sensor(t), sensor(t + MS));
    let gyro = rotvec(qmul(conj(before.q), after.q)).map(|v| (v / (2.0 * h)) as f32);
    let mut felt: [f64; 3] =
        std::array::from_fn(|k| (after.p[k] - 2.0 * now.p[k] + before.p[k]) / (h * h));
    felt[1] += 9.80665;
    let accel = rotate(conj(now.q), felt).map(|v| v as f32);
    let own = qmul(from_rotvec([0.0, OWN_WORLD, 0.0]), now.q);
    (gyro, accel, own.map(|v| v as f32))
}

/// Offsets of up to `most` either way, the same ones for the same `t`.
pub(super) fn noise(t: i64, most: f64) -> impl FnMut() -> f64 {
    let mut state = t as u64;
    move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((state >> 40) as f64 / (1u64 << 24) as f64 - 0.5) * 2.0 * most
    }
}

/// Where a camera with this lens sees a light of the controller held at `held` in the camera's
/// frame. `None` when the light does not face it.
pub(super) fn seen_at(
    lens: &[f64; 8],
    held: Rigid,
    [x, y, z, nx, ny, nz]: [f64; 6],
) -> Option<[f64; 2]> {
    let p = rotate(held.q, [x, y, z]);
    let p: [f64; 3] = std::array::from_fn(|k| p[k] + held.p[k]);
    let n = rotate(held.q, [nx, ny, nz]);
    let far = p.iter().map(|v| v * v).sum::<f64>().sqrt();
    let facing = -(0..3).map(|k| p[k] * n[k]).sum::<f64>() / far;
    // The lens looks along +z with y down.
    (facing > SHOWS && p[2] < -0.05).then(|| kb4(lens, [p[0], -p[1], -p[2]]))
}

/// The lights of the hands in `seen` that face each camera, each up to 0.15 px off its place.
fn pictures(rig: &Rig, seen: [bool; 2], t: i64) -> [Vec<sys::Light>; 4] {
    let hands = (0..2).filter(|&side| seen[side]);
    let hands: Vec<_> = hands.map(|side| (side, truth(side, t))).collect();
    pictures_of(rig, &hands, t, 0.15, |_, _| true)
}

/// The same of `hands`, each a side and its place, up to `most` px off. `shows`: whether a
/// camera has the light with that number.
fn pictures_of(
    rig: &Rig,
    hands: &[(usize, Rigid)],
    t: i64,
    most: f64,
    shows: impl Fn(usize, usize) -> bool,
) -> [Vec<sys::Light>; 4] {
    let of = |side| hands.iter().find(|hand| hand.0 == side).map(|hand| hand.1);
    lit(rig, t, most, |c, side, k| of(side).filter(|_| shows(c, k)))
}

/// The same with the hands anywhere: `at` says for a side and one of its lights where the hand
/// is, or `None` to hide that light.
fn drawn(rig: &Rig, t: i64, at: impl Fn(usize, usize) -> Option<Rigid>) -> [Vec<sys::Light>; 4] {
    lit(rig, t, 0.15, |_, side, k| at(side, k))
}

/// What both draw with: `at` says for a camera, a side and a light where the hand is, if at all.
fn lit(
    rig: &Rig,
    t: i64,
    most: f64,
    at: impl Fn(usize, usize, usize) -> Option<Rigid>,
) -> [Vec<sys::Light>; 4] {
    let mut off = noise(t, most);
    std::array::from_fn(|c| {
        let cam = &rig.calibration.cameras[c];
        let from_world = Rigid {
            p: cam.in_head.position,
            q: cam.in_head.orientation,
        }
        .inverse();
        let mut out = Vec::new();
        for side in 0..2 {
            let lights = rig.calibration.controllers[side].lights;
            for (k, light) in lights.into_iter().enumerate() {
                let Some(hand) = at(c, side, k) else { continue };
                let inside = |v: f64| (0.0..508.0).contains(&v);
                match seen_at(&cam.lens, from_world.compose(hand), light) {
                    Some([u, v]) if inside(u) && inside(v) => out.push(sys::Light {
                        x: (u + off()) as f32,
                        y: (v + off()) as f32,
                    }),
                    _ => {}
                }
            }
        }
        out
    })
}

/// The solver under test, fed in time order.
struct World {
    /// Where each hand is, as its sensor feels it.
    at: Box<dyn Fn(usize, i64) -> Rigid>,
    rig: Rig,
    tracker: sys::Tracker,
    reported: i64,
    exposed: i64,
}

impl World {
    fn new() -> World {
        World::with(rig())
    }

    fn with(rig: Rig) -> World {
        let tracker = rig.tracker().expect("the library takes the rig");
        World {
            at: Box::new(truth),
            rig,
            tracker,
            reported: START_NS,
            exposed: START_NS,
        }
    }

    fn report(&mut self, side: usize, t: i64) {
        let (gyro, accel, turn) = reading_of(&self.rig, side, t, |t| (self.at)(side, t));
        self.tracker.motion(side, t, &gyro, &accel, &turn);
    }

    fn expose(&mut self, t: i64, lights: &[Vec<sys::Light>; 4]) {
        self.tracker.lights(t, self.rig.camera0.into_sys(), lights);
    }

    /// Runs `ms` on, the lights of the hands in `seen` showing. For every exposure, how far each
    /// hand is from the truth: millimetres and degrees, or `None` while it is not tracked.
    fn run(&mut self, ms: i64, seen: [bool; 2]) -> Vec<[Option<(f64, f64)>; 2]> {
        let end = self.exposed + ms * MS;
        let mut off = Vec::new();
        while self.exposed < end {
            let t = self.exposed;
            self.step(&pictures(&self.rig, seen, t));
            off.push([0, 1].map(|side| self.off(side, t)));
        }
        off
    }

    /// The next exposure, after the reports up to it.
    fn step(&mut self, lights: &[Vec<sys::Light>; 4]) {
        while self.reported <= self.exposed {
            for side in 0..2 {
                self.report(side, self.reported);
            }
            self.reported += REPORT_NS;
        }
        self.expose(self.exposed, lights);
        self.exposed += EXPOSURE_NS;
    }

    /// What the library did for each hand since the last call.
    fn counts(&mut self) -> [sys::Counts; 2] {
        [0, 1].map(|side| self.tracker.take_counts(side))
    }

    /// The next exposure, with the head `x` metres to the side of where it is: what the cameras see
    /// is that much further there.
    fn step_beside(&mut self, x: f64, seen: [bool; 2]) {
        let (camera0, lights) = (self.rig.camera0, pictures(&self.rig, seen, self.exposed));
        self.rig.camera0.p[0] += x;
        self.step(&lights);
        self.rig.camera0 = camera0;
    }

    /// Runs `count` exposures on with both hands in view. For each exposure and hand: whether
    /// five of its lights show in one camera, which the search for a first pose needs, and
    /// whether this very exposure placed it.
    fn placed_by(&mut self, count: usize) -> Vec<[(bool, bool); 2]> {
        let one = |w: &mut World| {
            let t = w.exposed;
            w.run(1, [true; 2]);
            [0, 1].map(|side| {
                let own = pictures(&w.rig, [side == 0, side == 1], t);
                let placed = w.tracker.pose(side, t).is_some_and(|h| h.seen_ns == t);
                if placed {
                    let (mm, degrees) = w.off(side, t).expect("a hand just placed is tracked");
                    assert!(
                        mm < 5.0 && degrees < 2.0,
                        "{mm:.1} mm, {degrees:.2} degrees"
                    );
                }
                (own.iter().any(|lights| lights.len() >= 5), placed)
            })
        };
        (0..count).map(|_| one(self)).collect()
    }

    fn off(&self, side: usize, t: i64) -> Option<(f64, f64)> {
        let h = self.tracker.pose(side, t)?;
        let numbers = [&h.position[..], &h.orientation, &h.velocity];
        assert!(numbers.concat().iter().all(|v| v.is_finite()));
        let want = (self.at)(side, t);
        let apart = (0..3).map(|k| (f64::from(h.position[k]) - want.p[k]).powi(2));
        let turned = rotvec(qmul(conj(want.q), h.orientation.map(f64::from)));
        let turned = turned.iter().map(|v| v * v).sum::<f64>().sqrt();
        let off = (apart.sum::<f64>().sqrt() * 1e3, turned.to_degrees());
        (h.place_tracked != 0).then_some(off)
    }
}

/// Every hand of every exposure tracked, and no further off than `mm` and `degrees`.
#[track_caller]
fn all_within(off: &[[Option<(f64, f64)>; 2]], mm: f64, degrees: f64) {
    for (k, hands) in off.iter().enumerate() {
        for (side, off) in hands.iter().enumerate() {
            let (p, q) = off.unwrap_or_else(|| panic!("exposure {k}: hand {side} is not tracked"));
            assert!(
                p < mm && q < degrees,
                "exposure {k}: hand {side} {p:.1} mm, {q:.2} degrees"
            );
        }
    }
}

#[test]
fn swinging_hands_are_found_and_followed() {
    let mut w = World::new();
    w.run(300, [true; 2]);
    let off = w.run(4_000, [true; 2]);
    all_within(&off, 5.0, 2.0);
}

/// The same with no file: the made-up cameras come from what their headset would send. They are
/// moved together, so that camera 0 sits 5 mm beside its usual place.
#[test]
fn a_rig_of_the_headset_alone_follows_the_hands() {
    let mut camera0 = CAMERA0;
    camera0.p[0] += 0.005;
    let move_all = camera0.compose(rig().camera0.inverse());
    let at = rig().calibration.cameras.map(|c| {
        move_all.compose(Rigid {
            p: c.in_head.position,
            q: c.in_head.orientation,
        })
    });
    let record = record([at[0].p, at[2].p, at[3].p], 0.0);
    let own = Rig::new(Calibration::of_headset(&headset(at), Some(&record)).unwrap());
    assert!((0..3).all(|k| (own.camera0.p[k] - camera0.p[k]).abs() < 1e-6));
    let mut w = World::with(own);
    w.run(300, [true; 2]);
    all_within(&w.run(4_000, [true; 2]), 5.0, 2.0);
}

/// Lights of one hand alone place that hand, and never the other.
#[test]
fn a_hand_is_not_taken_for_the_other() {
    for side in 0..2 {
        let mut w = World::new();
        let seen = [side == 0, side == 1];
        w.run(300, seen);
        for hands in w.run(1_500, seen) {
            assert!(hands[side].is_some() && hands[1 - side].is_none());
        }
    }
}

/// A hand that left the pictures for over 0.1 s is placed again by the third exposure with five
/// of its lights in one camera: three solves in a row confirm it.
#[test]
fn a_hand_gone_for_long_is_placed_by_the_third_exposure() {
    let mut w = World::new();
    w.run(1_000, [true; 2]);
    for turn in 0..8 {
        w.run(100, [false; 2]);
        let back = w.placed_by(20);
        for side in 0..2 {
            let unplaced = back.iter().take_while(|hands| !hands[side].1);
            let waited = unplaced.filter(|hands| hands[side].0).count();
            assert!(waited < 3, "return {turn}: hand {side} waited {waited}");
        }
    }
}

/// A hand that missed four exposures, and with them its track, goes on as the same track: the
/// first exposure that finds it places it, with nothing to confirm (`K_OWN`).
#[test]
fn a_hand_gone_for_a_moment_is_placed_by_the_first_exposure() {
    let mut w = World::new();
    w.run(1_000, [true; 2]);
    let mut returns = 0;
    for turn in 0..30 {
        w.run(60, [false; 2]);
        let back = w.placed_by(20);
        for (side, (shows, placed)) in back[0].into_iter().enumerate() {
            if shows {
                returns += 1;
                assert!(placed, "return {turn}: hand {side} is not placed");
            }
        }
    }
    assert!(returns >= 20, "{returns} returns with five lights");
}

/// A controller's own turn is in another world than the head's. The first pose moves its filter
/// from the one to the other, and the exposures after it follow the hand on (`K_REALIGN`).
#[test]
fn a_hand_is_followed_from_its_first_pose_on() {
    let mut w = World::new();
    let start = w.placed_by(60);
    for side in 0..2 {
        let first = start.iter().position(|hands| hands[side].1).unwrap();
        assert!(
            first < 10,
            "hand {side} is first placed by exposure {first}"
        );
        let lost = start[first..].iter().position(|hands| !hands[side].1);
        assert_eq!(lost, None, "hand {side}: exposures after its first pose");
    }
}

/// A refused call changes nothing: every later answer equals that of a twin that never got it.
/// Every tenth exposure has the bad call and a report with a clipped push, which uses the lever.
#[test]
fn bad_input_changes_nothing() {
    type Bad = (&'static str, fn(&mut World));
    let calls: [Bad; 4] = [
        ("turn rate", |w| {
            let still = [0.0, 0.0, 0.0, 1.0];
            w.tracker
                .motion(0, w.reported, &[NAN, 0.0, 0.0], &[0.0; 3], &still);
        }),
        ("push", |w| {
            let still = [0.0, 0.0, 0.0, 1.0];
            w.tracker
                .motion(1, w.reported, &[0.0; 3], &[0.0, NAN, 0.0], &still);
        }),
        ("lever", |w| w.tracker.lever(0, &[0.0, NAN, 0.0])),
        ("head", |w| {
            let head = sys::Pose {
                position: [0.0, NAN, 0.0],
                orientation: [0.0, 0.0, 0.0, 1.0],
            };
            w.tracker
                .lights(w.exposed, head, &std::array::from_fn(|_| Vec::new()));
        }),
    ];
    let clipped = |w: &mut World| {
        let (gyro, _, turn) = reading(&w.rig, 0, w.reported);
        let push = [200.0, -200.0, 200.0];
        w.tracker.motion(0, w.reported, &gyro, &push, &turn);
    };
    for (what, bad) in calls {
        let (mut w, mut twin) = (World::new(), World::new());
        for k in 0..90 {
            if k % 10 == 0 {
                bad(&mut w);
                clipped(&mut w);
                clipped(&mut twin);
            }
            let lights = pictures(&w.rig, [true; 2], w.exposed);
            w.step(&lights);
            twin.step(&lights);
            same_answers(what, &w, &twin);
        }
        let newest = w.exposed - EXPOSURE_NS;
        assert!(w.off(0, newest).is_some() && w.off(1, newest).is_some());
    }
}

/// Lights that are not finite are left out: 230 a camera change no answer. Only their cost to
/// the searches could show, so both hands leave the pictures and the right one returns alone. The
/// left one is searched for first, and would leave no work for the right.
#[test]
fn lights_that_are_not_finite_are_left_out() {
    let (mut w, mut twin) = (World::new(), World::new());
    let bad = sys::Light { x: NAN, y: 100.0 };
    for k in 0..180 {
        let seen = match k % 60 {
            0..30 => [true; 2],
            30..36 => [false; 2],
            _ => [false, true],
        };
        let lights = pictures(&w.rig, seen, w.exposed);
        w.step(
            &lights
                .each_ref()
                .map(|own| [&[bad; 230], &own[..]].concat()),
        );
        twin.step(&lights);
        same_answers("lights", &w, &twin);
    }
    assert!(w.off(1, w.exposed - EXPOSURE_NS).is_some());
}

#[track_caller]
fn same_answers(what: &str, w: &World, twin: &World) {
    let newest = w.exposed - EXPOSURE_NS;
    for (side, ahead) in [(0, 0), (1, 0), (0, 30 * MS), (1, 30 * MS)] {
        let [a, b] = [w, twin].map(|w| w.tracker.pose(side, newest + ahead));
        let at = (newest - START_NS) / MS;
        assert_eq!(a, b, "{what}: hand {side} at {at} ms");
    }
}

/// As many lights of the room as a camera can have.
fn lamps() -> [Vec<sys::Light>; 4] {
    let lamp = |c: usize, k: usize| sys::Light {
        x: (k * 97 % 508) as f32 + c as f32,
        y: (k * 61 % 508) as f32,
    };
    std::array::from_fn(|c| (0..250).map(|k| lamp(c, k)).collect())
}

/// No fault of one call stays: both hands are tracked, and where they are, within a second.
#[test]
fn a_fault_does_not_stay() {
    type Fault = (&'static str, fn(&mut World));
    let faults: [Fault; 9] = [
        ("a turn rate that is not finite", |w| {
            w.tracker.motion(
                0,
                w.reported,
                &[0.0, NAN, 0.0],
                &[0.0; 3],
                &[0.0, 0.0, 0.0, 1.0],
            );
        }),
        ("a push that is not finite", |w| {
            w.tracker
                .motion(1, w.reported, &[0.0; 3], &[NAN; 3], &[0.0, 0.0, 0.0, 1.0]);
        }),
        ("a turn of zero", |w| {
            w.tracker
                .motion(0, w.reported, &[0.0; 3], &[0.0, 9.8, 0.0], &[0.0; 4]);
        }),
        ("a lever that is not finite", |w| {
            w.tracker.lever(0, &[NAN; 3])
        }),
        ("lights that are not finite", |w| {
            let bad = sys::Light {
                x: NAN,
                y: f32::INFINITY,
            };
            w.expose(w.exposed, &std::array::from_fn(|_| vec![bad; 20]));
        }),
        ("a head that is not finite", |w| {
            let head = sys::Pose {
                position: [NAN; 3],
                orientation: [0.0, 0.0, 0.0, 1.0],
            };
            w.tracker
                .lights(w.exposed, head, &std::array::from_fn(|_| Vec::new()));
        }),
        ("a report from an hour ahead", |w| {
            w.report(0, w.reported + 3_600_000 * MS)
        }),
        ("an exposure from an hour ahead", |w| {
            w.expose(
                w.exposed + 3_600_000 * MS,
                &std::array::from_fn(|_| Vec::new()),
            );
        }),
        ("a picture full of lamps", |w| w.expose(w.exposed, &lamps())),
    ];
    for (what, fault) in faults {
        let mut w = World::new();
        w.run(1_000, [true; 2]);
        fault(&mut w);
        w.exposed += EXPOSURE_NS;
        w.run(1_000, [true; 2]);
        println!("{what}");
        all_within(&w.run(500, [true; 2]), 5.0, 2.0);
    }
}

/// A controller that says nothing for 250 ms is not tracked, though its lights go on.
#[test]
fn a_silent_controller_is_not_tracked() {
    let mut w = World::new();
    w.run(1_000, [true; 2]);
    let silent = w.reported;
    w.reported += 1_000 * MS;
    let off = w.run(900, [true; 2]);
    let after = ((silent + 300 * MS - w.exposed + 900 * MS) / EXPOSURE_NS) as usize;
    assert!(off[after..].iter().all(|hands| *hands == [None; 2]));
}

/// Hands that are followed are not searched for, and nearly all of their lights are matched. Hands
/// that are gone are searched for in each exposure, and once more when the reports reach it. A hand
/// that starts over keeps its counts.
#[test]
fn the_searches_and_the_matched_lights_are_counted() {
    let mut w = World::new();
    w.run(1_000, [true; 2]);
    let start = w.counts();
    assert!(
        start.iter().all(|n| n.found > 0 && n.poses > 40),
        "{start:?}"
    );
    let mut own = [0; 2];
    for _ in 0..60 {
        for (side, own) in own.iter_mut().enumerate() {
            let lights = pictures(&w.rig, [side == 0, side == 1], w.exposed);
            *own += lights.iter().map(Vec::len).sum::<usize>() as u32;
        }
        w.run(1, [true; 2]);
    }
    for (n, own) in w.counts().into_iter().zip(own) {
        assert_eq!((n.poses, n.searches, n.found), (60, 0, 0));
        assert!((own * 9 / 10..=own).contains(&n.matched), "{n:?}, {own}");
    }
    w.run(1, [false; 2]);
    w.counts();
    for _ in 0..10 {
        w.run(1, [false; 2]);
    }
    w.report(0, w.reported + 600 * MS);
    let gone = sys::Counts {
        searches: 20,
        no_candidate: 20,
        ..Default::default()
    };
    assert_eq!(w.counts(), [gone; 2]);
    assert_eq!(w.counts(), [sys::Counts::default(); 2]);
}

/// A lost hand waits while its sensor is silent. No search is made for it, and none is counted.
#[test]
fn a_hand_that_waits_for_its_sensor_counts_no_search() {
    let mut w = World::new();
    w.run(1_000, [true; 2]);
    w.reported += 20 * REPORT_NS;
    w.run(120, [false; 2]);
    assert!(w.counts().iter().all(|n| n.searches > 0));
    w.run(150, [false; 2]);
    assert_eq!(w.counts(), [sys::Counts::default(); 2]);
}

/// The left hand's search spends the work of an exposure full of lamps, and the right one's has none.
/// That exposure is not solved again.
#[test]
fn a_search_that_spends_the_work_is_counted() {
    let mut w = World::new();
    w.step(&lamps());
    w.step(&Default::default());
    for n in w.counts() {
        assert_eq!((n.searches, n.out_of_budget, n.found), (2, 1, 0));
        assert_eq!(n.no_candidate, 1, "{n:?}");
    }
}

/// A new hand with a third of its lights hidden fits what is left, and one whose lights lie up to
/// 1.5 px off does not. With two of five hidden there is nothing to try. No hand is found, and each
/// candidate is refused by its own rule.
#[test]
fn a_refused_candidate_counts_by_its_rule() {
    for (most, hidden, of) in [(0.15, 1, 3), (1.5, 0, 1), (0.15, 2, 5)] {
        let mut w = World::new();
        w.run(300, [false; 2]);
        w.counts();
        for _ in 0..20 {
            let t = w.exposed;
            let hands = [0, 1].map(|side| (side, truth(side, t)));
            let shows = |_, k| k % of >= hidden;
            w.step(&pictures_of(&w.rig, &hands, t, most, shows));
        }
        for n in w.counts() {
            let refused = [n.low_coverage, n.bad_fit, n.rival].map(|n| n > 0);
            assert_eq!(refused, [of == 3, hidden == 0, false], "{n:?}");
            assert_eq!((n.searches, n.found), (40, 0));
            assert_eq!(n.no_candidate == 40, of == 5, "{n:?}");
            assert!((20..=40).contains(&n.no_candidate), "{n:?}");
        }
    }
}

/// Two controllers with the same lights, turned alike, the right one in view. The left one comes back
/// in three of the four cameras, enough for the search that knows how it is turned. Its sensor is by
/// then 6 degrees off, so the right one fits those lights better, and they stay unused. In one camera
/// alone, too many of its lights are missing.
#[test]
fn a_candidate_that_the_other_hand_explains_is_counted() {
    let [left, right] = back_in(3, 0.15);
    assert!(left.rival > 0 && left.found == 0, "{left:?}");
    assert_eq!((right.searches, right.poses), (0, 30));
    let [left, _] = back_in(1, 0.15);
    assert!(left.low_coverage > 0 && left.found == 0, "{left:?}");
    assert_eq!((left.rival, left.bad_fit), (0, 0), "{left:?}");
    // Lights up to 1.5 px off: the search of the one camera refuses its candidate for the fit.
    let [left, _] = back_in(1, 1.5);
    assert!(left.bad_fit > 0 && left.found == 0, "{left:?}");
}

/// The counts of the 30 exposures in which the left one is back in the first `cameras`, its lights
/// up to `most` px off.
fn back_in(cameras: usize, most: f64) -> [sys::Counts; 2] {
    let mut rig = rig();
    rig.controllers[1] = rig.controllers[0];
    rig.calibration.controllers[1] = rig.calibration.controllers[0].clone();
    let mut w = World::with(rig);
    let at = |side: usize, t: i64| {
        let Rigid { p: [x, y, z], q } = truth(0, t);
        Rigid {
            p: [x + 0.3 * side as f64, y, z],
            q,
        }
    };
    let told = |side: usize, t: i64| {
        let late = (t - START_NS - 1_000 * MS) as f64 / (100 * MS) as f64;
        let off = [6f64.to_radians(), 0.0][side] * late.clamp(0.0, 1.0);
        let Rigid { p, q } = at(side, t);
        let q = qmul(q, from_rotvec([0.0, 0.0, off]));
        Rigid { p, q }
    };
    for k in 0..110 {
        while w.reported <= w.exposed {
            for side in 0..2 {
                let (gyro, accel, turn) = reading_of(&w.rig, side, w.reported, |t| told(side, t));
                w.tracker.motion(side, w.reported, &gyro, &accel, &turn);
            }
            w.reported += REPORT_NS;
        }
        if k == 80 {
            assert!(w.counts().iter().all(|n| n.poses > 40 && n.rival == 0));
        }
        let t = w.exposed;
        let cameras = [4, 0, cameras][usize::from(k >= 60) + usize::from(k >= 80)];
        let off = if k < 80 { 0.15 } else { most };
        let left = pictures_of(&w.rig, &[(0, at(0, t))], t, off, |c, _| c < cameras);
        let mut lights = pictures_of(&w.rig, &[(1, at(1, t))], t, 0.15, |_, _| true);
        for (all, left) in lights.iter_mut().zip(left) {
            all.extend(left);
        }
        w.expose(t, &lights);
        w.exposed += EXPOSURE_NS;
    }
    w.counts()
}

/// After four steps towards a slip the fifth is refused, and so is what the two searches then find:
/// three poses. A hand that is only searched for has two refused each time an exposure is solved.
/// Such a search had its candidates.
#[test]
fn a_refused_slip_is_counted() {
    let turn = [0.3, 0.0, 0.0];
    for (degrees, gone, before, searches, slip) in [(15.0, 0, 4, 1, 3), (20.0, 20, 1, 2, 4)] {
        let mut w = World::at_rest(rig(), turn);
        w.turned(60, |side, _| Some(at_rest(side, turn)));
        w.turned(gone, |_, _| None);
        w.turned(before, |side, _| Some(slipped(side, turn, degrees)));
        w.counts();
        w.turned(1, |side, _| Some(slipped(side, turn, degrees)));
        let refused = sys::Counts {
            searches,
            slip,
            ..Default::default()
        };
        assert_eq!(w.counts(), [refused; 2]);
    }
}

/// Both hands come back, each with the lights of a flipped one 25 cm above it. The left one's flip is
/// refused and counted, and the same search finds the hand.
#[test]
fn a_slip_refused_before_a_find_is_counted() {
    let turn = [0.3, 0.0, 0.0];
    let mut w = World::at_rest(rig(), turn);
    w.turned(60, |side, _| Some(at_rest(side, turn)));
    w.turned(6, |_, _| None);
    w.counts();
    let mut lights = drawn(&w.rig, w.exposed, |side, _| Some(at_rest(side, turn)));
    let flipped = drawn(&w.rig, w.exposed, |side, _| {
        let mut hand = slipped(side, turn, 90.0);
        hand.p[1] += 0.25;
        Some(hand)
    });
    for (all, more) in lights.iter_mut().zip(flipped) {
        all.extend(more);
    }
    w.step(&lights);
    let [left, _] = w.counts();
    assert_eq!((left.found, left.slip), (1, 1), "{left:?}");
    let after = w.turned(10, |side, _| Some(at_rest(side, turn)));
    assert_eq!(wrong(&after), 0);
}

/// A hand that shows in one exposure alone is found and never confirmed. So is one that is found
/// 50 cm away each time.
#[test]
fn a_find_that_does_not_last_is_counted() {
    let mut w = World::new();
    w.run(300, [false; 2]);
    w.counts();
    w.step_beside(0.0, [true; 2]);
    w.run(100, [false; 2]);
    for n in w.counts() {
        assert_eq!((n.found, n.unconfirmed, n.poses), (1, 1, 0), "{n:?}");
    }
    for k in 0..6 {
        w.step_beside(0.5 * f64::from(k % 2), [true; 2]);
    }
    for n in w.counts() {
        assert_eq!((n.found, n.unconfirmed, n.poses), (6, 5, 0), "{n:?}");
    }
}

/// One exposure has both hands 5 cm away from where they are before and after it.
#[test]
fn a_pose_that_the_filter_refuses_is_counted() {
    let mut w = World::new();
    w.run(1_000, [true; 2]);
    w.counts();
    w.step_beside(0.05, [true; 2]);
    (0..4).for_each(|_| w.step_beside(0.0, [true; 2]));
    for n in w.counts() {
        assert_eq!((n.poses, n.filter_refused), (5, 1), "{n:?}");
    }
}

#[test]
fn a_rig_with_a_bad_number_is_refused() {
    type Edit = fn(&mut Rig);
    let edits: [Edit; 9] = [
        |r| r.cameras[1].fx = NAN,
        |r| r.cameras[2].fy = 0.0,
        |r| r.cameras[0].kb4[2] = NAN,
        |r| r.cameras[3].in_head.orientation = [0.0; 4],
        |r| r.controllers[0].leds[5].position[1] = NAN,
        |r| r.controllers[1].leds[3].normal = [0.0; 3],
        |r| r.controllers[0].imu_turn[0] = NAN,
        |r| r.controllers[0].accel_end[1] = 0.0,
        |r| r.controllers[1].led_visibility = 0.0,
    ];
    for (k, edit) in edits.into_iter().enumerate() {
        let mut rig = rig();
        edit(&mut rig);
        assert!(rig.tracker().is_none(), "edit {k}");
    }
}

/// A controller at rest 0.9 m from the headset, turned by `turn` (a rotation vector).
fn at_rest(side: usize, turn: [f64; 3]) -> Rigid {
    Rigid {
        p: [[-0.2, 0.2][side], -0.35, -0.8],
        q: from_rotvec(turn),
    }
}

/// The same turned by `degrees` more about its own x: what its lights show when each is taken
/// for another one.
fn slipped(side: usize, turn: [f64; 3], degrees: f64) -> Rigid {
    let more = from_rotvec([degrees.to_radians(), 0.0, 0.0]);
    let hand = at_rest(side, turn);
    Rigid {
        q: qmul(hand.q, more),
        ..hand
    }
}

impl World {
    /// Both controllers at rest, turned by `turn`.
    fn at_rest(rig: Rig, turn: [f64; 3]) -> World {
        World {
            at: Box::new(move |side, _| at_rest(side, turn)),
            ..World::with(rig)
        }
    }

    /// `count` exposures with the hands drawn where `drawn_at` says (see [`drawn`]). For each and
    /// each hand, how far it is shown turned from the truth, degrees; `None` while not tracked.
    fn turned(
        &mut self,
        count: usize,
        drawn_at: impl Fn(usize, usize) -> Option<Rigid>,
    ) -> Vec<[Option<f64>; 2]> {
        let one = |w: &mut World| {
            let t = w.exposed;
            w.step(&drawn(&rig(), t, &drawn_at));
            [0, 1].map(|side| Some(w.off(side, t)?.1))
        };
        (0..count).map(|_| one(self)).collect()
    }
}

/// Exposures that show a hand turned by more than 5 degrees.
fn wrong(off: &[[Option<f64>; 2]]) -> usize {
    let shown = off.iter().flatten().flatten();
    shown.filter(|&&degrees| degrees > 5.0).count()
}

/// How many exposures pass before both hands are shown within 5 degrees.
fn until_right(off: &[[Option<f64>; 2]]) -> usize {
    let right = |hand: &Option<f64>| hand.is_some_and(|degrees| degrees < 5.0);
    let first = off.iter().position(|hands| hands.iter().all(right));
    first.unwrap_or(usize::MAX)
}

/// Two controllers lie 0.9 m away. The solver has one camera 0.1 degrees off, and after a second
/// some lights are hidden. What is left fits a turn of 127 to 167 degrees better than the right
/// one. The hand is lost then, never shown turned.
#[test]
fn a_controller_at_rest_is_never_shown_turned_round() {
    let scenes: [([f64; 3], usize, u32); 4] = [
        ([1.3, -0.2, 1.0], 1, 0x1b652),
        ([1.4, 0.3, 0.7], 0, 0x3470),
        ([1.5, 0.3, -0.4], 0, 0x18875),
        ([1.1, 1.0, 0.4], 2, 0x1ad0f),
    ];
    for (turn, camera, hidden) in scenes {
        let mut own = rig().calibration;
        let q = &mut own.cameras[camera].in_head.orientation;
        *q = qmul(*q, from_rotvec([0.1f64.to_radians(), 0.0, 0.0]));
        let mut w = World::at_rest(Rig::new(own), turn);
        let all = w.turned(60, |side, _| Some(at_rest(side, turn)));
        assert_eq!(until_right(&all[30..]), 0, "{turn:?}");
        let some = w.turned(180, |side, k| {
            (hidden >> k & 1 == 0).then(|| at_rest(side, turn))
        });
        assert_eq!(wrong(&some), 0, "{turn:?}: exposures shown turned");
    }
}

/// For half a second the lights fit a slipped pose without fault, and the sensor feels no turn.
/// The controller is not shown turned: not while it is followed, not when it was out of view for
/// 0.1 s before, and not while reports are lost: three, for which the solver goes by the last one,
/// or eight and more, for which it does not, also where it was followed into that gap. The second
/// right exposure places it again.
#[test]
fn a_slip_the_sensor_did_not_feel_is_refused() {
    let (level, askew) = ([0.3, 0.0, 0.0], [0.9, 0.4, 0.0]);
    let slips = [
        (askew, 28.0, 0, 0, 0),
        (level, 90.0, 0, 0, 0),
        (level, 20.0, 6, 0, 0),
        (level, 180.0, 6, 0, 0),
        (level, 20.0, 6, 3, 0),
        (level, 180.0, 6, 3, 0),
        (askew, 28.0, 0, 8, 0),
        (level, 180.0, 0, 8, 0),
        (level, 20.0, 6, 8, 0),
        (level, 180.0, 6, 12, 0),
        (level, 180.0, 0, 8, 3),
        (askew, 90.0, 0, 20, 8),
    ];
    for slip in slips {
        let (turn, degrees, gone, lost, followed) = slip;
        let mut w = World::at_rest(rig(), turn);
        w.turned(60, |side, _| Some(at_rest(side, turn)));
        w.turned(gone, |_, _| None);
        w.reported += lost * REPORT_NS;
        w.turned(followed, |side, _| Some(at_rest(side, turn)));
        let off = w.turned(30, |side, _| Some(slipped(side, turn, degrees)));
        assert_eq!(wrong(&off), 0, "{slip:?}: exposures shown turned");
        let waited = until_right(&w.turned(30, |side, _| Some(at_rest(side, turn))));
        assert!(waited < 2, "{slip:?}: waited {waited}");
    }
}

/// A hand is followed while it turns at a steady 1 rad/s, so no exposure counts as calm. Then its
/// lights fit a slip or a flip for 0.23 s. The last solve is newer than 0.25 s, so it is refused.
/// A slip of 20 degrees gets in by steps at that rate.
#[test]
fn a_slip_of_a_turning_hand_is_refused() {
    let hand = |side: usize, t: i64, slip: f64| {
        let round = from_rotvec([0.0, (t - START_NS) as f64 * 1e-9 - 0.8, 0.0]);
        let hand = slipped(side, [0.3, 0.0, 0.0], slip);
        Rigid {
            q: qmul(round, hand.q),
            ..hand
        }
    };
    for degrees in [28.0, 90.0, 180.0] {
        let mut w = World::with(rig());
        w.at = Box::new(move |side, t| hand(side, t, 0.0));
        let mut run = |count: usize, slip: f64| -> Vec<_> {
            let one = |w: &mut World| {
                let t = w.exposed;
                w.turned(1, |side, _| Some(hand(side, t, slip)))[0]
            };
            (0..count).map(|_| one(&mut w)).collect()
        };
        assert_eq!(until_right(&run(60, 0.0)[30..]), 0, "not followed");
        assert_eq!(wrong(&run(14, degrees)), 0, "{degrees}: shown turned");
    }
}

/// The lights fit a flipped pose without fault for a second. Half way the controller is touched: its
/// sensor reads 1 rad/s for two reports. That lets no flip in.
#[test]
fn a_touch_lets_no_flip_in() {
    let turn = [0.3, 0.0, 0.0];
    for degrees in [90.0, 180.0] {
        let mut w = World::at_rest(rig(), turn);
        w.turned(60, |side, _| Some(at_rest(side, turn)));
        let touched = w.exposed + 500 * MS;
        let more = move |t: i64| ((t - touched) as f64 * 1e-9).clamp(0.0, 0.03).to_degrees();
        w.at = Box::new(move |side, t| slipped(side, turn, more(t)));
        for k in 0..60 {
            let t = w.exposed;
            let off = w.turned(1, |side, _| Some(slipped(side, turn, degrees + more(t))));
            assert_eq!(wrong(&off), 0, "{degrees}: shown turned at exposure {k}");
        }
    }
}

/// The follow step can walk to a slip of 15 or 20 degrees, each step under the limit. The limit at
/// rest stops that. Not in the list: slips that get there all the same, `level` by 15 degrees and,
/// after 6 exposures out of view, `askew` by 20 degrees.
#[test]
fn small_slips_do_not_add_up() {
    let (level, askew) = ([0.3, 0.0, 0.0], [0.9, 0.4, 0.0]);
    for (turn, degrees, gone) in [
        (level, 20.0, 0),
        (level, 25.0, 0),
        (level, 20.0, 6),
        (level, 25.0, 6),
        (askew, 15.0, 0),
        (askew, 20.0, 0),
        (askew, 25.0, 0),
        (askew, 15.0, 6),
        (askew, 25.0, 6),
    ] {
        let mut w = World::at_rest(rig(), turn);
        w.turned(60, |side, _| Some(at_rest(side, turn)));
        w.turned(gone, |_, _| None);
        let off = w.turned(90, |side, _| Some(slipped(side, turn, degrees)));
        let slip = (turn, degrees, gone);
        assert_eq!(wrong(&off), 0, "{slip:?}: exposures shown turned");
    }
}

/// A hand first found slipped, and shown so for two seconds, is put right within 0.12 s of the
/// first right exposure: the turn it had has no hold on it.
#[test]
fn a_hand_first_found_slipped_is_put_right() {
    let turn = [0.3, 0.0, 0.0];
    for degrees in [15.0, 20.0, 90.0, 180.0] {
        let mut w = World::at_rest(rig(), turn);
        let first = w.turned(120, |side, _| Some(slipped(side, turn, degrees)));
        assert!(wrong(&first[20..]) == 200, "{degrees}: not found slipped");
        let waited = until_right(&w.turned(60, |side, _| Some(at_rest(side, turn))));
        assert!(waited <= 7, "{degrees}: waited {waited}");
    }
}

/// A controller turns and its sensor misses it, as past the end of its range. The sensor's down
/// comes back at the pace of `GRAVITY_GAIN` in `vendor/halliday/sense.rs`. The lights are believed
/// once it is within 10 degrees of them or the expected turn's down is 10 degrees off. The follow
/// step can keep the expected turn's nearer, after up to 30 degrees: 0.75 s then, and with the
/// solves that confirm the pose, 47 exposures.
#[test]
fn a_turn_the_sensor_missed_is_believed_soon() {
    let turn = [0.3, 0.0, 0.0];
    for degrees in [20.0f64, 27.0, 30.0, 60.0, 90.0, 120.0] {
        let mut w = World::at_rest(rig(), turn);
        w.turned(60, |side, _| Some(at_rest(side, turn)));
        w.at = Box::new(move |side, _| slipped(side, turn, degrees));
        let mut missed = degrees.to_radians();
        let mut off = Vec::new();
        for _ in 0..60 {
            while w.reported <= w.exposed {
                for side in 0..2 {
                    let read = |hand: Rigid| reading_of(&w.rig, side, w.reported, |_| hand);
                    let (gyro, accel, _) = read((w.at)(side, 0));
                    let (_, _, own) = read(slipped(side, turn, degrees - missed.to_degrees()));
                    w.tracker.motion(side, w.reported, &gyro, &accel, &own);
                }
                missed -= 1.5 * missed.sin() * REPORT_NS as f64 * 1e-9;
                w.reported += REPORT_NS;
            }
            off.extend(w.turned(1, |side, _| Some(slipped(side, turn, degrees))));
        }
        let waited = until_right(&off);
        assert!(waited <= 47, "{degrees}: waited {waited}");
    }
}

/// The same with the hand moving on, at up to 3 rad/s: too fast for the sensor's down to come back.
/// Its lights are back 0.1 s after they last placed it. Once it has turned faster than 0.5 rad/s for
/// 0.25 s every fit is taken, and three solves confirm one: 12 exposures.
#[test]
fn a_turn_missed_in_motion_is_believed_soon() {
    for degrees in [15.0f64, 25.0, 40.0] {
        let turn = |t: i64| 0.3 + 0.75 * (4.0 * (t - START_NS) as f64 * 1e-9).sin();
        let missed = move |t: i64| turn(t) + degrees.to_radians();
        let mut w = World::with(rig());
        w.at = Box::new(move |side, t| at_rest(side, [turn(t), 0.0, 0.0]));
        let mut run = |count: usize, at: &dyn Fn(i64) -> Option<f64>| {
            let one = |w: &mut World| {
                let t = w.exposed;
                w.turned(1, |side, _| Some(at_rest(side, [at(t)?, 0.0, 0.0])));
                (0..2).all(|side| w.tracker.pose(side, t).is_some_and(|h| h.seen_ns == t))
            };
            (0..count).position(|_| one(&mut w))
        };
        assert!(run(60, &|t| Some(turn(t))).is_some());
        run(6, &|_| None);
        let waited = run(60, &|t| Some(missed(t)));
        assert!(
            waited.is_some_and(|n| n <= 12),
            "{degrees}: waited {waited:?}"
        );
    }
}

/// A hand seen for one exposure has a turn to go by and no pose yet. Out of view it tilts and its
/// sensor misses that. Its lights are believed 0.25 s after they last placed it, at rest and in
/// motion, though each exposure is solved a second time. Those are 15 exposures: 6 out of view and 8
/// refused, then one finds the hand. The next one confirms it, so the tenth back in view shows it.
#[test]
fn a_tilt_missed_before_the_first_pose_is_believed_soon() {
    for (rate, degrees) in [(0.0f64, 40.0f64), (0.0, 90.0), (1.0, 40.0), (1.0, 90.0)] {
        let hand = move |side: usize, t: i64, tilt: f64| {
            let round = from_rotvec([0.0, rate * (t - START_NS) as f64 * 1e-9, 0.0]);
            let hand = slipped(side, [0.3, 0.0, 0.0], tilt);
            Rigid {
                q: qmul(round, hand.q),
                ..hand
            }
        };
        // For each hand this exposure placed: degrees from where its lights are.
        let one = |w: &mut World, tilt: f64| {
            let t = w.exposed;
            w.turned(1, |side, _| Some(hand(side, t, tilt)));
            [0, 1].map(|side| {
                let shown = w.tracker.pose(side, t).filter(|h| h.seen_ns == t)?;
                let lit = conj(hand(side, t, tilt).q);
                let off = rotvec(qmul(lit, shown.orientation.map(f64::from)));
                Some(off.iter().map(|v| v * v).sum::<f64>().sqrt().to_degrees())
            })
        };
        let mut w = World::with(rig());
        w.at = Box::new(move |side, t| hand(side, t, 0.0));
        w.turned(22, |_, _| None);
        assert_eq!(one(&mut w, 0.0), [None; 2], "a hand has a pose already");
        w.turned(6, |_, _| None);
        let shown = (0..60).find_map(|n| match one(&mut w, degrees) {
            [Some(left), Some(right)] => Some((n, left.max(right))),
            _ => None,
        });
        assert!(
            shown.is_some_and(|(n, off)| (9..=12).contains(&n) && off < 5.0),
            "{rate} rad/s, {degrees}: exposures waited, degrees off: {shown:?}"
        );
    }
}

/// The reports of a hand never placed lag its exposures by 0.15 s, so none is within 0.1 s when an
/// exposure is searched. The hand is found all the same: 9 exposures of lag, and three solves.
#[test]
fn a_hand_never_placed_does_not_wait_for_its_sensor() {
    let turn = [0.3, 0.0, 0.0];
    let mut w = World::at_rest(rig(), turn);
    let shown = (0..60).position(|_| {
        let t = w.exposed;
        while w.reported <= t - 150 * MS {
            for side in 0..2 {
                w.report(side, w.reported);
            }
            w.reported += REPORT_NS;
        }
        w.expose(t, &drawn(&rig(), t, |side, _| Some(at_rest(side, turn))));
        w.exposed += EXPOSURE_NS;
        (0..2).all(|side| w.tracker.pose(side, t).is_some())
    });
    assert!(shown.is_some_and(|n| n <= 12), "shown after {shown:?}");
}

/// A hand first found in a swing of up to 18 rad/s, two reports missing at its third exposure: its
/// own turn, carried on from the last one, is off by more than the limit at rest. It is placed all
/// the same, wherever in the swing it was found.
#[test]
fn a_hand_first_found_in_a_fast_swing_is_not_refused() {
    for phase in (0..24).map(|k| 0.26 * f64::from(k)) {
        let swing = move |t: i64| 0.3 + 0.6 * (30.0 * (t - START_NS) as f64 * 1e-9 + phase).sin();
        let hand = move |side: usize, t: i64| at_rest(side, [swing(t), 0.0, 0.0]);
        let mut w = World::with(rig());
        w.at = Box::new(hand);
        w.turned(20, |_, _| None);
        let waited = (0..20).position(|k| {
            let t = w.exposed;
            if k == 1 || k == 2 {
                w.reported += REPORT_NS;
            }
            w.turned(1, |side, _| Some(hand(side, t)));
            (0..2).all(|side| w.tracker.pose(side, t).is_some_and(|h| h.seen_ns == t))
        });
        assert!(waited.is_some_and(|n| n <= 3), "{phase}: waited {waited:?}");
    }
}

/// A swing at 12 rad/s of which the sensor tells a fifth too little while the lights are out of
/// view for 0.07 s: the first exposure with lights places the hand.
#[test]
fn a_swing_told_short_is_not_refused() {
    let gone = START_NS + 1_772 * MS;
    let swing = |t: i64| 1.2 * (10.0 * (t - START_NS) as f64 * 1e-9).sin();
    let told = move |t: i64| swing(t.min(gone)) + 0.8 * (swing(t.max(gone)) - swing(gone));
    let mut w = World::with(rig());
    w.at = Box::new(move |side, t| at_rest(side, [told(t), 0.0, 0.0]));
    loop {
        let t = w.exposed;
        let hidden = (gone..gone + 70 * MS).contains(&t);
        w.step(&drawn(&rig(), t, |side, _| {
            (!hidden).then(|| at_rest(side, [swing(t), 0.0, 0.0]))
        }));
        if t >= gone + 70 * MS {
            let placed = |side| w.tracker.pose(side, t).is_some_and(|h| h.seen_ns == t);
            assert!(placed(0) && placed(1));
            return;
        }
    }
}

/// The motion filter by itself, through its own calls (`t_imu_optical_filter.h`).
mod filter {
    use super::*;

    #[repr(C)]
    #[derive(Default)]
    struct Stats {
        last_imu_ns: i64,
        last_accepted_pose_ns: i64,
        imu_samples: u64,
        updates: u64,
        rejections: u64,
        reinitialisations: u64,
        last_mahalanobis2: f32,
        gyro_bias: [f32; 3],
        accel_bias: [f32; 3],
    }

    #[repr(C)]
    struct Pose {
        orientation: [f32; 4],
        position: [f32; 3],
    }

    #[repr(C)]
    struct Opaque([u8; 0]);

    /// `t_imu_optical_filter_params`, never read here: more than its 96 bytes.
    type Params = [u64; 32];

    unsafe extern "C" {
        fn t_imu_optical_filter_default_params(params: *mut Params);
        fn t_imu_optical_filter_create(params: *const Params) -> *mut Opaque;
        fn t_imu_optical_filter_destroy(filter: *mut *mut Opaque);
        fn t_imu_optical_filter_push_imu(
            filter: *mut Opaque,
            t_ns: i64,
            accel: *const [f32; 3],
            gyro: *const [f32; 3],
            limited: bool,
        );
        fn t_imu_optical_filter_push_pose(
            filter: *mut Opaque,
            t_ns: i64,
            pose: *const Pose,
            position_sigma: f32,
            orientation_sigma: f32,
        ) -> c_int;
        fn t_imu_optical_filter_get_stats(filter: *const Opaque, out: *mut Stats);
    }

    /// A hand that turns about y: a sample every 4 ms, a pose every 16 ms.
    struct Filter {
        raw: *mut Opaque,
        t: i64,
        angle: f64,
    }

    impl Filter {
        fn new() -> Filter {
            let mut params: Params = [0; 32];
            // SAFETY: the buffer is larger than the struct the first call fills and the second reads.
            let raw = unsafe {
                t_imu_optical_filter_default_params(&mut params);
                t_imu_optical_filter_create(&params)
            };
            Filter {
                raw,
                t: START_NS,
                angle: 0.0,
            }
        }

        /// Runs `ms` on, turning at `rate` rad/s while the sensor says `felt`. With `poses`, each
        /// one is turned further by its first number, and by its second more each second.
        /// Returns what the filter did with the first pose: 1 is taken.
        fn run(&mut self, ms: i64, rate: f64, felt: f64, poses: Option<[f64; 2]>) -> Option<c_int> {
            let mut first = None;
            for k in 1..=ms / 4 {
                self.t += 4 * MS;
                self.angle += rate * 0.004;
                let (accel, gyro) = ([0.0, 9.80665, 0.0], [0.0, felt as f32, 0.0]);
                // SAFETY: a live filter; both arrays are read during the call.
                unsafe { t_imu_optical_filter_push_imu(self.raw, self.t, &accel, &gyro, false) };
                let Some([off, drift]) = poses.filter(|_| k % 4 == 0) else {
                    continue;
                };
                let turn = self.angle + off + drift * k as f64 * 0.004;
                let pose = Pose {
                    orientation: from_rotvec([0.0, turn, 0.0]).map(|v| v as f32),
                    position: [0.0; 3],
                };
                // SAFETY: as above.
                let did = unsafe {
                    t_imu_optical_filter_push_pose(self.raw, self.t, &pose, 0.002, 0.008)
                };
                first = first.or(Some(did));
            }
            first
        }

        fn stats(&self) -> Stats {
            let mut out = Stats::default();
            // SAFETY: a live filter; `out` has the header's layout and is written during the call.
            unsafe { t_imu_optical_filter_get_stats(self.raw, &mut out) };
            out
        }
    }

    impl Drop for Filter {
        fn drop(&mut self) {
            // SAFETY: the filter from `create`, freed once.
            unsafe { t_imu_optical_filter_destroy(&mut self.raw) }
        }
    }

    /// A still hand is seen for 10 s, its sensor 1 degree a second off. Poses that then drift must
    /// not teach the restarted filter another bias.
    #[test]
    fn a_restart_keeps_what_the_filter_learnt() {
        let bias = 1f64.to_radians();
        let mut f = Filter::new();
        f.run(10_000, 0.0, bias, Some([0.0; 2]));
        f.run(1_000, 0.0, bias, Some([20f64, 7.0].map(f64::to_radians)));
        let stats = f.stats();
        let off = (f64::from(stats.gyro_bias[1]) - bias).to_degrees().abs();
        assert_eq!(stats.reinitialisations, 1);
        assert!(off < 2.0, "{off:.2} degrees a second");
    }

    /// Straight lines between reports miss some of a fast turn: 8 % here, for 0.1 s without a
    /// pose. The next pose is taken, not refused.
    #[test]
    fn a_fast_hand_is_taken_at_its_first_pose() {
        let mut f = Filter::new();
        f.run(1_000, 12.0, 12.0, Some([0.0; 2]));
        f.run(96, 12.0, 11.04, None);
        assert_eq!(f.run(16, 12.0, 12.0, Some([0.0; 2])), Some(1));
    }
}
