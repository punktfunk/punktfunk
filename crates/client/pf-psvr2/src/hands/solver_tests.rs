//! The C++ solver on made-up motion, where the truth is known. Both controllers swing in front of
//! four made-up cameras; their lights, from the built-in table, are projected into the pictures
//! and their motion sensors read what such a swing gives. No recording is needed.
//! `tests/hands_sitting.rs` runs the same solver on a real one.

use std::ffi::c_int;

use super::*;
use crate::hands::calibration::kb4;
use crate::hands::calibration::tests::{file, without_a_table};

/// 66 motion reports and 60 exposures a second, as the devices send.
const REPORT_NS: i64 = 15 * MS;
const EXPOSURE_NS: i64 = 16_683_333;
const START_NS: i64 = ORIGIN_NS;
/// A light shows while the camera is within 70 degrees of where it faces.
const SHOWS: f64 = 0.342;
const NAN: f32 = f32::NAN;

fn rig() -> Rig {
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
    let c = &rig.calibration.controllers[side];
    let sensor = |t: i64| {
        truth(side, t).compose(Rigid {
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
    (gyro, accel, now.q.map(|v| v as f32))
}

/// The lights of the hands in `seen` that face each camera, each up to 0.15 px off its place.
fn pictures(rig: &Rig, seen: [bool; 2], t: i64) -> [Vec<sys::Light>; 4] {
    let mut noise = t as u64;
    let mut off = || {
        noise = noise
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((noise >> 40) as f64 / (1u64 << 24) as f64 - 0.5) * 0.3
    };
    std::array::from_fn(|c| {
        let cam = &rig.calibration.cameras[c];
        let from_world = Rigid {
            p: cam.in_head.position,
            q: cam.in_head.orientation,
        }
        .inverse();
        let mut out = Vec::new();
        for side in (0..2).filter(|&side| seen[side]) {
            let held = from_world.compose(truth(side, t));
            for [x, y, z, nx, ny, nz] in rig.calibration.controllers[side].lights {
                let p = rotate(held.q, [x, y, z]);
                let p: [f64; 3] = std::array::from_fn(|k| p[k] + held.p[k]);
                let n = rotate(held.q, [nx, ny, nz]);
                let far = p.iter().map(|v| v * v).sum::<f64>().sqrt();
                let facing = -(0..3).map(|k| p[k] * n[k]).sum::<f64>() / far;
                // The lens looks along +z with y down.
                let [u, v] = kb4(&cam.lens, [p[0], -p[1], -p[2]]);
                let inside = |v: f64| (0.0..508.0).contains(&v);
                if facing > SHOWS && p[2] < -0.05 && inside(u) && inside(v) {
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

/// The solver under test, fed in time order.
struct World {
    rig: Rig,
    tracker: sys::Tracker,
    reported: i64,
    exposed: i64,
}

impl World {
    fn new() -> World {
        let rig = rig();
        let tracker = rig.tracker().expect("the library takes the rig");
        World {
            rig,
            tracker,
            reported: START_NS,
            exposed: START_NS,
        }
    }

    fn report(&mut self, side: usize, t: i64) {
        let (gyro, accel, turn) = reading(&self.rig, side, t);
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
            while self.reported <= self.exposed {
                for side in 0..2 {
                    self.report(side, self.reported);
                }
                self.reported += REPORT_NS;
            }
            let t = self.exposed;
            self.expose(t, &pictures(&self.rig, seen, t));
            off.push([0, 1].map(|side| self.off(side, t)));
            self.exposed += EXPOSURE_NS;
        }
        off
    }

    fn off(&self, side: usize, t: i64) -> Option<(f64, f64)> {
        let h = self.tracker.pose(side, t)?;
        let numbers = [&h.position[..], &h.orientation, &h.velocity];
        assert!(numbers.concat().iter().all(|v| v.is_finite()));
        let want = truth(side, t);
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

/// A hand that left the pictures for 0.1 s in a swing is placed again by the third exposure with
/// five of its lights in one camera. The search for a first pose needs that many.
#[test]
fn a_hand_that_returns_is_taken_at_once() {
    let mut w = World::new();
    w.run(1_000, [true; 2]);
    for turn in 0..8 {
        w.run(100, [false; 2]);
        let back = w.exposed;
        let mut waited = [0; 2];
        for _ in 0..20 {
            let t = w.exposed;
            w.run(1, [true; 2]);
            for (side, waited) in waited.iter_mut().enumerate() {
                let seen = w.tracker.pose(side, t).is_some_and(|h| h.seen_ns >= back);
                let own = pictures(&w.rig, [side == 0, side == 1], t);
                if !seen && own.iter().any(|lights| lights.len() >= 5) {
                    *waited += 1;
                }
                if seen {
                    let (mm, degrees) = w.off(side, t).expect("a hand just seen is tracked");
                    assert!(
                        mm < 5.0 && degrees < 2.0,
                        "{mm:.1} mm, {degrees:.2} degrees"
                    );
                }
            }
        }
        println!("return {turn}: exposures with five lights before it was placed: {waited:?}");
        assert!(waited.iter().all(|&n| n < 3));
    }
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
        ("a picture full of lamps", |w| {
            let lamp = |c: usize, k: usize| sys::Light {
                x: (k * 97 % 508) as f32 + c as f32,
                y: (k * 61 % 508) as f32,
            };
            let lamps = std::array::from_fn(|c| (0..250).map(|k| lamp(c, k)).collect());
            w.expose(w.exposed, &lamps);
        }),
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
