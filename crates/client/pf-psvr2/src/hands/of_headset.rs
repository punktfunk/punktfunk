//! [`Calibration::of_headset`]: the calibration a headset has before anything is measured on it,
//! from its factory numbers, its head pose record and constants.
//!
//! The factory says how each camera sits beside the others, not how they sit in the head. The
//! head pose record holds the places of cameras 0, 2 and 3 in the head: those three points turn
//! and place camera 0, and with it all four. Turns and lens sizes are the factory's, which on the
//! one headset measured are up to 0.8 degrees and 0.8 percent off.
//!
//! Axes are OpenXR's, as in the calibration file: x right, y up, z backwards. Quaternions are
//! x, y, z, w.

use super::calibration::{Calibration, CalibrationError, Camera, Controller, Place};
use super::{conj, from_rotvec, light_table, rotate, Rigid};
use crate::psvr2::protocol::SlamRecord;
use crate::tracking::head::SLAM_TO_HEAD;
use crate::{CameraCalibration, CameraLink, Side, CAMERAS};

/// fx fy cx cy k1 k2 k3 k4, near the mean of the four lenses measured. Any smooth lens close to a
/// camera's own serves: each light is moved onto it by that camera's factory formula, and by at
/// most 2.4 pixels.
const MOVED_ONTO: [f64; 8] = [190.4, 190.4, 254.2, 252.8, 0.0263, -0.0107, 0.0043, -0.0013];
/// A light report's pixel is this many of the size the calibration names.
const PICTURE_PIXELS: u16 = 2;
/// The head pose stamped 0.5 ms before an exposure belongs to it: measured on one headset.
const HEAD_LATE_NS: f64 = -0.5e6;
/// m/s²: the accelerometers' 8 g. The four axes seen at their end stop at 78.38 to 78.79.
const ACCEL_END: f64 = 78.4;
/// Degrees a second. The gyroscope's end is not measured: the fastest swing recorded reads 3,170.
const GYRO_END_DEGREES: f64 = 4000.0;
/// Radians: a light shines into the half space it faces.
const LIGHT_HALF_ANGLE: f64 = std::f64::consts::FRAC_PI_2;
/// Metres, left hand; the right hand's has the other x. Monado's grip pose in its light frame
/// (`pssense_driver.c`, BSL-1.0), which names no source for it.
const GRIP_PLACE: [f64; 3] = [0.02132, -0.006_130_9, -0.007_592];
/// Metres, from the wrist to the motion sensor in the sensor's axes: the mean of the two hands
/// of the one person measured, for either hand.
const LEVER: [f64; 3] = [-0.014, 0.0755, -0.0695];
/// The motion clock runs this late: 3.5 to 11.5 ms find the hands equally often.
const MOTION_LATE_NS: f64 = 7.5e6;

/// Camera 0 in the head of the one headset measured, with the turn of [`turn_back`] taken back.
const CAMERA0: Rigid = Rigid {
    p: [-0.0364, -0.0106, -0.1076],
    q: [-0.256_178, 0.110_912, -0.038_096, 0.959_489],
};

/// The cameras whose places the head pose record holds, and the first 32-bit word of each.
const PLACES: [(usize, usize); 3] = [(0, 81), (2, 100), (3, 107)];
/// Metres one place may miss the factory's by. The headset measured leaves 0.00 mm.
const PLACES_MISS: f64 = 1e-3;
/// Radians: the left turn that [`turn_back`] takes back.
const TURN_WORD: usize = 90;
/// Radians, 5 degrees: a larger turn is not the one that word was seen to hold, 0 to 1.91 degrees.
const TURN_LIMIT: f64 = 0.0873;

impl Calibration {
    /// The calibration of the headset that sent `cameras`, with no file. `pose_record` is any of
    /// its head pose records (interface 3, 512 bytes). Without one, or with one whose camera
    /// places do not fit the factory's, camera 0 sits where it does in the headset measured, and
    /// a log line says why.
    ///
    /// An error means that the factory's own numbers are out of range or do not name four cameras.
    pub fn of_headset(
        cameras: &CameraCalibration,
        pose_record: Option<&[u8]>,
    ) -> Result<Calibration, CalibrationError> {
        let range = CalibrationError::Range;
        if cameras.lenses.len() != CAMERAS {
            return Err(range("cameras"));
        }
        let beside = beside_camera0(&cameras.links).ok_or(range("camera links"))?;
        let camera0 = camera0_in_head(&beside, pose_record).unwrap_or_else(|cause| {
            tracing::warn!(%cause, "vr camera places not read from the headset, assumed ones used");
            CAMERA0
        });
        let camera = |c: usize| {
            let lens = &cameras.lenses[c];
            let matrix = lens.matrix.iter().flatten().map(|v| f64::from(*v));
            let mut factory = [0.0; 29];
            for (to, from) in factory.iter_mut().zip(matrix.chain(lens.distortion)) {
                *to = from;
            }
            let Rigid { p, q } = camera0.compose(beside[c]);
            Camera {
                factory,
                moved_onto: MOVED_ONTO,
                lens: MOVED_ONTO,
                size: [lens.width, lens.height].map(|v| u32::from(v / PICTURE_PIXELS)),
                in_head: Place {
                    position: p,
                    orientation: q,
                },
            }
        };
        Calibration {
            cameras: std::array::from_fn(camera),
            head_late_ns: HEAD_LATE_NS,
            controllers: [Side::Left, Side::Right].map(controller),
        }
        .checked()
    }
}

/// What every controller of the model shares.
fn controller(side: Side) -> Controller {
    let [x, y, z] = GRIP_PLACE;
    Controller {
        lights: light_table::lights(side),
        sensor_turn: light_table::SENSOR_TURN,
        sensor_place: light_table::sensor_place(side),
        accel_end: [ACCEL_END; 3],
        gyro_end: GYRO_END_DEGREES.to_radians(),
        light_half_angle: LIGHT_HALF_ANGLE,
        grip_place: match side {
            Side::Left => [x, y, z],
            Side::Right => [-x, y, z],
        },
        lever: LEVER,
        motion_late_ns: MOTION_LATE_NS,
    }
}

/// Every camera in camera 0's frame, by the factory's links. `None` unless they join all four
/// and each turn is one.
fn beside_camera0(links: &[CameraLink]) -> Option<[Rigid; CAMERAS]> {
    let mut at = [None; CAMERAS];
    at[0] = Some(Rigid {
        p: [0.0; 3],
        q: [0.0, 0.0, 0.0, 1.0],
    });
    // Each round joins at least one more camera, in whatever order the links come.
    for _ in 1..CAMERAS {
        for link in links {
            let (to, from) = (usize::from(link.to), usize::from(link.from));
            // The factory's axes have y down and z forwards.
            let [x, y, z] = link.translation.map(f64::from);
            let [qx, qy, qz, qw] = turn_of(link.rotation.map(|row| row.map(f64::from)))?;
            let to_in_from = Rigid {
                p: [x, -y, -z],
                q: [qx, -qy, -qz, qw],
            };
            match (*at.get(from)?, *at.get(to)?) {
                (Some(known), None) => at[to] = Some(known.compose(to_in_from)),
                (None, Some(known)) => at[from] = Some(known.compose(to_in_from.inverse())),
                _ => {}
            }
        }
    }
    let [a, b, c, d] = at;
    Some([a?, b?, c?, d?])
}

/// Camera 0 in the head, from the camera places in a head pose record, or why they do not give it.
fn camera0_in_head(beside: &[Rigid; CAMERAS], pose_record: Option<&[u8]>) -> Result<Rigid, String> {
    let record = pose_record.ok_or("no head pose record")?;
    SlamRecord::parse(record).map_err(|e| e.to_string())?;
    // The record is 512 bytes: 128 words.
    let word = |w: usize| {
        let b: [u8; 4] = std::array::from_fn(|k| record[w * 4 + k]);
        f64::from(f32::from_le_bytes(b))
    };
    let sent = PLACES.map(|(_, w)| in_head([word(w), word(w + 1), word(w + 2)]));
    let turn = word(TURN_WORD);
    if !(sent.iter().flatten().all(|v| v.is_finite()) && turn.is_finite()) {
        return Err("a number that is not finite".into());
    }
    let factory = PLACES.map(|(c, _)| beside[c].p);
    let (camera0, miss) = lay(factory, sent).ok_or("camera places on one line")?;
    if miss > PLACES_MISS {
        let mm = miss * 1e3;
        return Err(format!("camera places {mm:.2} mm off the factory's"));
    }
    if turn.abs() > TURN_LIMIT {
        return Err(format!("a turn of {:.1} degrees", turn.to_degrees()));
    }
    Ok(turn_back(camera0, turn))
}

/// A place in the pose record's axes and from its origin, in the head: the record has x backwards,
/// y left and z up, and its origin lies behind the eyes.
fn in_head([x, y, z]: [f64; 3]) -> [f64; 3] {
    let eyes = SLAM_TO_HEAD.position.map(f64::from);
    [-y - eyes[0], z - eyes[1], -x - eyes[2]]
}

/// Takes the head pose record's own left turn, `turn` radians about the head's y, back from a
/// place in the head.
///
/// Measured: the word grows from 0 to 0.033 as the headset is used, the words 2 and 3 after it are
/// the cosine and sine of its half, and controllers at rest stay best in one place with this turn
/// taken back (20.4 mm of spread, 22.0 without). That it is a turn about y through the point
/// between the eyes, and belongs to the camera places, is a guess. Wrong, it puts both hands
/// 1.5 cm to one side at arm's length.
fn turn_back(place: Rigid, turn: f64) -> Rigid {
    Rigid {
        p: [0.0; 3],
        q: from_rotvec([0.0, -turn, 0.0]),
    }
    .compose(place)
}

/// The turn and place that lay the triangle `from` onto `onto` with the least squares, and how far
/// the worst corner stays off. `None` for corners on one line.
fn lay(from: [[f64; 3]; 3], onto: [[f64; 3]; 3]) -> Option<(Rigid, f64)> {
    let (a, b) = (Triangle::new(from), Triangle::new(onto));
    // The planes fall together. In them, one angle is left.
    let (mut sin, mut cos) = (0.0, 0.0);
    for ([ax, ay], [bx, by]) in a.corners.iter().zip(&b.corners) {
        sin += ax * by - ay * bx;
        cos += ax * bx + ay * by;
    }
    let long = f64::hypot(sin, cos);
    let (sin, cos) = (sin / long, cos / long);
    let [u, v, n] = b.axes;
    let turned = [
        std::array::from_fn(|k| cos * u[k] + sin * v[k]),
        std::array::from_fn(|k| cos * v[k] - sin * u[k]),
        n,
    ];
    let matrix = std::array::from_fn(|row| {
        std::array::from_fn(|col| (0..3).map(|k| turned[k][row] * a.axes[k][col]).sum())
    });
    let q = turn_of(matrix)?;
    let centre = rotate(q, a.centre);
    let laid = Rigid {
        p: std::array::from_fn(|k| b.centre[k] - centre[k]),
        q,
    };
    let miss = |(f, o): (&[f64; 3], &[f64; 3])| {
        let at = rotate(q, *f);
        length(std::array::from_fn(|k| at[k] + laid.p[k] - o[k]))
    };
    let worst = from.iter().zip(&onto).map(miss).fold(0.0, f64::max);
    Some((laid, worst))
}

/// Three points as their centre, two axes in their plane with its normal, and each point along
/// those two from the centre.
struct Triangle {
    centre: [f64; 3],
    axes: [[f64; 3]; 3],
    corners: [[f64; 2]; 3],
}

impl Triangle {
    fn new(p: [[f64; 3]; 3]) -> Triangle {
        let centre = std::array::from_fn(|k| (p[0][k] + p[1][k] + p[2][k]) / 3.0);
        let off = p.map(|p| std::array::from_fn(|k| p[k] - centre[k]));
        let unit = |v: [f64; 3]| v.map(|x| x / length(v));
        let u = unit(off[0]);
        let n = unit(cross(off[0], off[1]));
        let v = cross(n, u);
        Triangle {
            centre,
            axes: [u, v, n],
            corners: off.map(|p| [dot(p, u), dot(p, v)]),
        }
    }
}

/// The turn a matrix, row by row, stands for. `None` if it is no turn.
fn turn_of(m: [[f64; 3]; 3]) -> Option<[f64; 4]> {
    let [[a, b, c], [d, e, f], [g, h, i]] = m;
    // Row k is four times the quaternion's part k times the whole: the row whose own part is the
    // largest loses no digits.
    let rows = [
        [1.0 + a - e - i, b + d, c + g, h - f],
        [b + d, 1.0 - a + e - i, f + h, c - g],
        [c + g, f + h, 1.0 - a - e + i, d - b],
        [h - f, c - g, d - b, 1.0 + a + e + i],
    ];
    let k = (0..4).max_by(|&x, &y| rows[x][x].total_cmp(&rows[y][y]))?;
    let long = rows[k].iter().map(|v| v * v).sum::<f64>().sqrt();
    let q = rows[k].map(|v| v / long);
    let is_it = (0..3).all(|row| {
        let back = rotate(conj(q), std::array::from_fn(|k| f64::from(k == row)));
        (0..3).all(|col| (back[col] - m[row][col]).abs() < 1e-3)
    });
    is_it.then_some(q)
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(v: [f64; 3]) -> f64 {
    dot(v, v).sqrt()
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::calibration::tests::FACTORY;
    use super::super::{lock, qmul, rotvec};
    use super::*;
    use crate::recording::{Reader, Stream};
    use crate::CameraLens;

    /// `turn` as a matrix row by row, in the factory's axes: y down, z forwards.
    fn matrix([x, y, z, w]: [f64; 4]) -> [[f32; 3]; 3] {
        let back = [-x, y, z, w];
        std::array::from_fn(|row| {
            rotate(back, std::array::from_fn(|k| f64::from(k == row))).map(|v| v as f32)
        })
    }

    /// The factory's links between cameras that sit at `at` in the head, each `(to, from)`.
    fn links(at: &[Rigid; 4], pairs: [(usize, usize); 3]) -> Vec<CameraLink> {
        let link = |(to, from): (usize, usize)| {
            let Rigid { p: [x, y, z], q } = at[from].inverse().compose(at[to]);
            CameraLink {
                to: to as u8,
                from: from as u8,
                rotation: matrix(q),
                translation: [x, -y, -z].map(|v| v as f32),
            }
        };
        pairs.map(link).to_vec()
    }

    /// A headset whose cameras sit at `at` in the head, as its factory calibration says it. The
    /// links are the ones the headset measured sends: 0 from 1, 2 from 3, 2 from 0.
    pub(in super::super) fn headset(at: [Rigid; 4]) -> CameraCalibration {
        let lens = |id| CameraLens {
            id,
            width: 1016,
            height: 1016,
            matrix: std::array::from_fn(|r| std::array::from_fn(|c| FACTORY[r * 3 + c] as f32)),
            distortion: std::array::from_fn(|k| FACTORY[9 + k]),
        };
        CameraCalibration {
            lenses: (0..4).map(lens).collect(),
            links: links(&at, [(0, 1), (2, 3), (2, 0)]),
        }
    }

    /// A head pose record with these places of cameras 0, 2 and 3 in the head, and that turn.
    pub(in super::super) fn record(places: [[f64; 3]; 3], turn: f32) -> Vec<u8> {
        let mut b = vec![0; 512];
        b[..3].copy_from_slice(b"SLP");
        let mut put = |w: usize, v: f32| b[w * 4..w * 4 + 4].copy_from_slice(&v.to_le_bytes());
        for ([x, y, z], w) in places.into_iter().zip([81, 100, 107]) {
            put(w, -(z + 0.104_826) as f32);
            put(w + 1, -(x + 0.000_247) as f32);
            put(w + 2, (y - 0.000_273) as f32);
        }
        put(90, turn);
        b
    }

    fn degrees(v: [f64; 3]) -> [f64; 4] {
        from_rotvec(v.map(f64::to_radians))
    }

    /// Four cameras, no two alike and none level.
    fn four() -> [Rigid; 4] {
        let at = |p: [f64; 3], left, up, roll| Rigid {
            p: p.map(|mm| mm * 1e-3),
            q: qmul(
                degrees([0.0, left, 0.0]),
                qmul(degrees([up, 0.0, 0.0]), degrees([0.0, 0.0, roll])),
            ),
        };
        [
            at([-39.9, -10.6, -106.3], 17.3, -28.9, -8.5),
            at([41.0, -11.0, -104.0], -16.0, -29.5, 7.0),
            at([-66.9, 59.1, -101.6], 35.0, 9.0, -30.0),
            at([66.4, 59.0, -101.3], -33.0, 8.0, 31.0),
        ]
    }

    fn sent(at: &[Rigid; 4]) -> [[f64; 3]; 3] {
        [at[0].p, at[2].p, at[3].p]
    }

    /// Millimetres and degrees between a camera's place in the head and `want`.
    fn apart(camera: &Camera, want: Rigid) -> (f64, f64) {
        let Place {
            position,
            orientation,
        } = camera.in_head;
        let turn = length(rotvec(qmul(conj(want.q), orientation))).to_degrees();
        let off = std::array::from_fn(|k| position[k] - want.p[k]);
        (length(off) * 1e3, turn)
    }

    #[track_caller]
    fn same_places(c: &Calibration, want: [Rigid; 4]) {
        for (k, (camera, want)) in c.cameras.iter().zip(want).enumerate() {
            let (mm, turn) = apart(camera, want);
            assert!(mm < 0.001 && turn < 0.001, "camera {k}: {mm} mm, {turn}");
        }
    }

    /// The log lines written on this thread.
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<String>>>);

    impl tracing::Subscriber for Log {
        fn enabled(&self, _: &tracing::Metadata) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event) {
            let mut line = event.metadata().level().to_string();
            event.record(
                &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                    line += &format!(" {field}={value:?}");
                },
            );
            lock(&self.0).push(line);
        }
    }

    /// What `of_headset` makes of `four()` and this record, and what it logs.
    fn made(pose_record: Option<&[u8]>) -> (Calibration, Vec<String>) {
        let log = Log::default();
        let c = tracing::subscriber::with_default(log.clone(), || {
            Calibration::of_headset(&headset(four()), pose_record).unwrap()
        });
        let lines = lock(&log.0).clone();
        (c, lines)
    }

    #[test]
    fn every_camera_sits_where_the_headset_says() {
        let (c, log) = made(Some(&record(sent(&four()), 0.0)));
        same_places(&c, four());
        assert_eq!(log, Vec::<String>::new());
        assert!(c.is_of(&headset(four())));
        // The factory's numbers in their order, and a light report's pixels.
        assert_eq!(
            c.cameras[3].factory.map(|v| v as f32),
            FACTORY.map(|v| v as f32)
        );
        assert_eq!(c.cameras[3].size, [508, 508]);
    }

    /// The links come in any order, and a camera none of them names is no camera.
    #[test]
    fn the_links_join_all_four_or_none() {
        let good = record(sent(&four()), 0.0);
        let of = |edit: &dyn Fn(&mut CameraCalibration)| {
            let mut h = headset(four());
            edit(&mut h);
            Calibration::of_headset(&h, Some(&good))
        };
        same_places(&of(&|h| h.links.reverse()).unwrap(), four());
        same_places(&of(&|h| h.links.rotate_left(1)).unwrap(), four());
        let row = links(&four(), [(3, 2), (2, 1), (1, 0)]);
        same_places(&of(&|h| h.links.clone_from(&row)).unwrap(), four());
        type Edit = fn(&mut CameraCalibration);
        let edits: [Edit; 8] = [
            |h| h.links.truncate(2),
            |h| h.links[0].to = 4,
            |h| h.links[0].from = 200,
            |h| h.links[1].rotation = [[0.0; 3]; 3],
            |h| h.links[1].rotation[2] = h.links[1].rotation[2].map(|v| -v),
            |h| h.links[1].rotation[0][1] = f32::NAN,
            |h| h.lenses.truncate(3),
            |h| h.lenses.push(h.lenses[0].clone()),
        ];
        for (k, edit) in edits.into_iter().enumerate() {
            assert!(of(&edit).is_err(), "edit {k}");
        }
    }

    /// The checks of the file hold here too.
    #[test]
    fn factory_numbers_out_of_range_are_refused() {
        type Edit = fn(&mut CameraCalibration);
        let edits: [(&str, Edit); 5] = [
            ("factory_lens", |h| h.lenses[0].matrix[0][0] = 0.0),
            ("factory_lens", |h| h.lenses[1].distortion[4] = f64::NAN),
            ("size", |h| h.lenses[2].width = 0),
            ("in_head", |h| h.links[0].translation[1] = 3.0),
            ("in_head", |h| h.links[1].translation[0] = f32::INFINITY),
        ];
        for (what, edit) in edits {
            let mut h = headset(four());
            edit(&mut h);
            let refused = Calibration::of_headset(&h, None);
            assert!(
                matches!(refused, Err(CalibrationError::Range(w)) if w == what),
                "{what}: {refused:?}"
            );
        }
    }

    /// Word 90 is taken back about y: a camera goes round to the right.
    #[test]
    fn the_records_own_turn_is_taken_back() {
        for turn in [0.033f32, -0.02] {
            let (c, log) = made(Some(&record(sent(&four()), turn)));
            let (sin, cos) = f64::from(turn).sin_cos();
            same_places(
                &c,
                four().map(|Rigid { p: [x, y, z], q }| Rigid {
                    p: [x * cos - z * sin, y, x * sin + z * cos],
                    q: qmul(degrees([0.0, -f64::from(turn).to_degrees(), 0.0]), q),
                }),
            );
            assert_eq!(log, Vec::<String>::new());
        }
    }

    /// The first record of a headset on a desk. Its places are 81, 100 and 107 in the head by
    /// hand, millimetres. The recording has no factory links, so they are made for a camera 0
    /// turned as the headset measured has it: 17.28 left, 28.89 down, 8.53 to the right.
    #[test]
    fn a_real_record_gives_camera_0_its_place() {
        let bytes: &[u8] = include_bytes!("../../tests/fixtures/still-desk.hallrec");
        let mut records = Reader::new(bytes).unwrap().map(Result::unwrap);
        let first = records.find(|r| r.stream == Stream::Slam).unwrap();
        let mut at = four();
        at[0].p = [-0.03994, -0.01061, -0.10629];
        at[0].q = qmul(
            degrees([0.0, 17.28, 0.0]),
            qmul(degrees([-28.89, 0.0, 0.0]), degrees([0.0, 0.0, -8.53])),
        );
        at[2].p = [-0.06690, 0.05905, -0.10156];
        at[3].p = [0.06639, 0.05903, -0.10130];
        let log = Log::default();
        let c = tracing::subscriber::with_default(log.clone(), || {
            Calibration::of_headset(&headset(at), Some(&first.data)).unwrap()
        });
        assert_eq!(*lock(&log.0), Vec::<String>::new());
        let (mm, turn) = apart(&c.cameras[0], at[0]);
        assert!(mm < 0.05 && turn < 0.05, "{mm} mm, {turn} degrees");
    }

    /// Each spoiled record gives the constant place, and one line that says why.
    #[test]
    fn a_spoiled_record_gives_the_constant_place() {
        let good = record(sent(&four()), 0.03);
        let with = |w: usize, v: f32| {
            let mut b = good.clone();
            b[w * 4..w * 4 + 4].copy_from_slice(&v.to_le_bytes());
            Some(b)
        };
        // One place this much further from the middle of the three: a third of it stays at each
        // of the others, two thirds at that one.
        let moved = |k: usize, mm: f64| {
            let mut p = sent(&four());
            let off = std::array::from_fn(|i| p[k][i] - (p[0][i] + p[1][i] + p[2][i]) / 3.0);
            p[k] = std::array::from_fn(|i| p[k][i] + off[i] / length(off) * mm * 1e-3);
            Some(record(p, 0.03))
        };
        let short = "packet too short: need 512 bytes, got 511";
        let mut spoiled = vec![
            (None, "no head pose record"),
            (Some(good[..511].to_vec()), short),
            (with(0, 0.0), "bad packet signature"),
            (with(90, 0.0875), "a turn of 5.0 degrees"),
            (with(90, -1.0), "a turn of -57.3 degrees"),
            (
                Some(record([[0.0; 3]; 3], 0.0)),
                "camera places on one line",
            ),
            (moved(0, 2.0), "camera places 1.33 mm off the factory's"),
            (moved(1, 2.0), "camera places 1.33 mm off the factory's"),
            (moved(2, 2.0), "camera places 1.33 mm off the factory's"),
        ];
        for w in [81, 82, 83, 90, 100, 101, 102, 107, 108, 109] {
            for v in [f32::NAN, f32::INFINITY] {
                spoiled.push((with(w, v), "a number that is not finite"));
            }
        }
        for (record, cause) in &spoiled {
            let (c, log) = made(record.as_deref());
            let constant = Place {
                position: [-0.0364, -0.0106, -0.1076],
                orientation: [-0.256178, 0.110912, -0.038096, 0.959489],
            };
            let off = apart(
                &c.cameras[0],
                Rigid {
                    p: constant.position,
                    q: constant.orientation,
                },
            );
            assert!(off.0 < 1e-3 && off.1 < 1e-3, "{cause}: {off:?}");
            let line = format!(
                "WARN message=vr camera places not read from the headset, assumed ones used \
                 cause={cause}"
            );
            assert_eq!(log, [line]);
        }
        // Half of that is a place read.
        for k in 0..3 {
            assert_eq!(made(moved(k, 1.0).as_deref()).1, Vec::<String>::new());
        }
        assert_eq!(made(with(90, 0.087).as_deref()).1, Vec::<String>::new());
    }

    /// What neither the headset nor the light table says, number by number.
    #[test]
    fn the_rest_is_constant() {
        let (c, _) = made(None);
        let lens = [190.4, 190.4, 254.2, 252.8, 0.0263, -0.0107, 0.0043, -0.0013];
        for camera in &c.cameras {
            assert_eq!((camera.moved_onto, camera.lens), (lens, lens));
        }
        assert_eq!(c.head_late_ns, -500_000.0);
        for (side, hand) in [Side::Left, Side::Right].into_iter().zip(&c.controllers) {
            let out = [1.0, -1.0][side as usize];
            let want = Controller {
                lights: light_table::lights(side),
                sensor_turn: light_table::SENSOR_TURN,
                sensor_place: light_table::sensor_place(side),
                accel_end: [78.4; 3],
                gyro_end: 69.813_170_079_773_18,
                light_half_angle: 90f64.to_radians(),
                grip_place: [out * 0.02132, -0.0061309, -0.007592],
                lever: [-0.014, 0.0755, -0.0695],
                motion_late_ns: 7_500_000.0,
            };
            assert_eq!(*hand, want);
        }
    }

    /// Every turn comes back from its matrix, those by half a circle too, and nothing else does.
    #[test]
    fn a_matrix_is_a_turn_or_nothing() {
        for v in [
            [0.0, 0.0, 0.0],
            [180.0, 0.0, 0.0],
            [0.0, 180.0, 0.0],
            [0.0, 0.0, 180.0],
            [100.0, -120.0, 60.0],
            [-20.0, 30.0, 170.0],
        ] {
            let q = degrees(v);
            // `matrix` gives the factory's axes: y and z the other way.
            let m = matrix(q).map(|row| row.map(f64::from));
            let [x, y, z, w] = turn_of(m).unwrap();
            let left = length(rotvec(qmul(conj([x, -y, -z, w]), q)));
            assert!(left < 1e-6, "{v:?}: {left}");
        }
        assert_eq!(turn_of([[0.0; 3]; 3]), None);
        assert_eq!(
            turn_of([[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
            None
        );
    }
}
