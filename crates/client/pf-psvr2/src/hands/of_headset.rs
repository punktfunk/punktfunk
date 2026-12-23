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

use std::sync::Arc;

use super::calibration::{Calibration, CalibrationError, Camera, Controller, Place};
use super::{conj, from_rotvec, light_table, qmul, rotate, rotvec, Rig, Rigid};
use crate::psvr2::protocol::SlamRecord;
use crate::tracking::head::SLAM_TO_HEAD;
use crate::{CameraCalibration, CameraLens, CameraLink, Side, CAMERAS};

/// fx fy cx cy k1 k2 k3 k4, near the mean of the four lenses measured. Any smooth lens close to a
/// camera's own serves: each light is moved onto it by that camera's factory formula, and by at
/// most 2.4 pixels.
const MOVED_ONTO: [f64; 8] = [190.4, 190.4, 254.2, 252.8, 0.0263, -0.0107, 0.0043, -0.0013];
/// A light report's pixel is this many of the size the calibration names.
const PICTURE_PIXELS: u16 = 2;
/// The head pose stamped 0.5 ms before an exposure belongs to it: measured on one headset.
const HEAD_LATE_NS: f64 = -0.5e6;
/// m/s²: an accelerometer reading this large is taken as clipped. The four axes seen at their end
/// stop at 78.38 to 78.79, each a little elsewhere. This is 1 % under the lowest: too high lets a
/// clipped reading pass as a true one, too low marks a true one a little early.
const ACCEL_END: f64 = 77.6;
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
pub(super) const CAMERA0: Rigid = Rigid {
    p: [-0.0399, -0.0106, -0.1063],
    q: [-0.256_17, 0.110_72, -0.038_15, 0.959_51],
};

/// The cameras whose places the head pose record holds, and the first 32-bit word of each.
const PLACES: [(usize, usize); 3] = [(0, 81), (2, 100), (3, 107)];
/// Metres one place may miss the factory's by. The headset measured leaves 0.00 mm.
const PLACES_MISS: f64 = 1e-3;
/// The word that says how far, in radians, the headset's own estimate of camera 0's turn has left
/// its starting value.
const TURN_WORD: usize = 88;
/// Radians, 5 degrees. The word was seen to hold 0 to 1.97 degrees.
pub(super) const TURN_LIMIT: f64 = 0.0873;
/// Radians, 1 degree: under it the headset's estimate has not settled since its start, and the turn
/// kept from before says more.
pub(super) const KEPT_FROM: f64 = 0.017_453;
/// Radians, 0.05 degrees: a smaller change of the turn moves a hand at arm's length by under 1 mm.
pub(super) const TURN_STEP: f64 = 0.000_873;

/// Metres: the smallest height of a triangle that still says how it is turned. Cameras 0, 2 and 3
/// of the headset measured have 7 cm.
const HEIGHT_MIN: f64 = 0.01;
/// Metres, and radians for 10 degrees: how far from [`CAMERA0`] a record may put camera 0. The
/// three places are only compared with each other, so a record read in wrong axes or from another
/// origin fits as well as a right one.
const CAMERA0_OFF: (f64, f64) = (0.02, 0.1745);
/// Metres, and radians for 0.1 degrees: how far two links may disagree about one camera.
const LINKS_MISS: (f64, f64) = (1e-3, 0.001_75);
/// Metres between any two cameras of a headset. Those of the one measured are 7 to 14 cm apart.
const CAMERAS_APART: std::ops::RangeInclusive<f64> = 0.01..=0.3;

impl Calibration {
    /// The calibration of the headset that sent `cameras`, with no file.
    ///
    /// `pose_record` is one of its head pose records (interface 3, 512 bytes); the caller chooses
    /// which. The camera places are the same in every record. The turn in word 88 is not: it is 0
    /// early in a session and about 1.9 degrees after a minute of head movement, and camera 0 is
    /// turned by it. Without a record, or with one that does not put camera 0 near its usual
    /// place, camera 0 sits where it does in the headset measured, and a log line says why.
    ///
    /// An error is always about `cameras`: a number out of range, links that do not place four
    /// cameras, or a camera without a lens of its own.
    pub fn of_headset(
        cameras: &CameraCalibration,
        pose_record: Option<&[u8]>,
    ) -> Result<Calibration, CalibrationError> {
        let beside = beside(cameras)?;
        let camera0 = camera0_in_head(&beside, pose_record).unwrap_or_else(|cause| {
            not_read(&cause);
            CAMERA0
        });
        Calibration::around(cameras, &beside, camera0)
    }

    /// The same with camera 0 at `camera0` in the head and the others where `beside` has them.
    fn around(
        cameras: &CameraCalibration,
        beside: &[Rigid; CAMERAS],
        camera0: Rigid,
    ) -> Result<Calibration, CalibrationError> {
        let lenses = lenses(&cameras.lenses).ok_or(CalibrationError::Range("cameras"))?;
        let camera = |c: usize| {
            let lens = lenses[c];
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

fn beside(cameras: &CameraCalibration) -> Result<[Rigid; CAMERAS], CalibrationError> {
    beside_camera0(&cameras.links).ok_or(CalibrationError::Range("camera links"))
}

pub(super) fn not_read(cause: &str) {
    tracing::warn!(
        cause,
        "vr camera places not read from the headset, assumed ones used"
    );
}

/// One headset's cameras by its factory numbers alone, before anything is learned. The learner
/// starts from it. The tracker never gets it: it finds few hands with it.
pub(super) struct FactoryRig {
    /// No camera of it is learned, and camera 0 sits at [`CAMERA0`].
    pub rig: Arc<Rig>,
    /// Every camera in camera 0's frame.
    pub beside: [Rigid; CAMERAS],
}

impl FactoryRig {
    pub(super) fn new(cameras: &CameraCalibration) -> Result<FactoryRig, CalibrationError> {
        let beside = beside(cameras)?;
        let calibration = Calibration::around(cameras, &beside, CAMERA0)?;
        Ok(FactoryRig {
            rig: Arc::new(Rig {
                learned: 0,
                ..Rig::new(calibration)
            }),
            beside,
        })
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

/// The lens of each camera, by its number. `None` unless each of the four has one, and only one.
pub(super) fn lenses(all: &[CameraLens]) -> Option<[&CameraLens; CAMERAS]> {
    let mut own = [None; CAMERAS];
    for lens in all {
        if let Some(place) = own.get_mut(lens.id as usize) {
            if place.replace(lens).is_some() {
                return None;
            }
        }
    }
    let [a, b, c, d] = own;
    Some([a?, b?, c?, d?])
}

/// Every camera in camera 0's frame, by the factory's links. `None` unless they join all four,
/// agree with each other and put the cameras as far apart as those of a headset are.
fn beside_camera0(links: &[CameraLink]) -> Option<[Rigid; CAMERAS]> {
    let mut at = [None; CAMERAS];
    at[0] = Some(Rigid {
        p: [0.0; 3],
        q: [0.0, 0.0, 0.0, 1.0],
    });
    // Each round joins at least one more camera, in whatever order the links come. The last one
    // only compares.
    for _ in 0..CAMERAS {
        for link in links {
            let (to, from) = (usize::from(link.to), usize::from(link.from));
            if to.max(from) >= CAMERAS {
                continue;
            }
            // The factory's axes have y down and z forwards.
            let [x, y, z] = link.translation.map(f64::from);
            let [qx, qy, qz, qw] = turn_of(link.rotation.map(|row| row.map(f64::from)))?;
            let to_in_from = Rigid {
                p: [x, -y, -z],
                q: [qx, -qy, -qz, qw],
            };
            match (at[from], at[to]) {
                (Some(known), None) => at[to] = Some(known.compose(to_in_from)),
                (None, Some(known)) => at[from] = Some(known.compose(to_in_from.inverse())),
                (Some(known), Some(placed)) => {
                    let (off, turn) = apart(known.compose(to_in_from), placed);
                    if !(off <= LINKS_MISS.0 && turn <= LINKS_MISS.1) {
                        return None;
                    }
                }
                (None, None) => {}
            }
        }
    }
    let [a, b, c, d] = at;
    let all = [a?, b?, c?, d?];
    let mut pairs = (0..CAMERAS).flat_map(|k| (0..k).map(move |j| (j, k)));
    pairs
        .all(|(j, k)| CAMERAS_APART.contains(&apart(all[j], all[k]).0))
        .then_some(all)
}

/// Metres and radians between two places.
fn apart(a: Rigid, b: Rigid) -> (f64, f64) {
    let off = std::array::from_fn(|k| a.p[k] - b.p[k]);
    (length(off), length(rotvec(qmul(conj(b.q), a.q))))
}

/// Camera 0 in the head, from the camera places in a head pose record, or why they do not give it.
fn camera0_in_head(beside: &[Rigid; CAMERAS], pose_record: Option<&[u8]>) -> Result<Rigid, String> {
    let mount = Mount::read(beside, pose_record.ok_or("no head pose record")?)?;
    mount.camera0(mount.turn)
}

/// What a head pose record says of camera 0.
pub(super) struct Mount {
    /// Where the record's places put it, turned too far left.
    unturned: Rigid,
    /// Radians: word 88.
    pub turn: f64,
}

impl Mount {
    pub(super) fn read(beside: &[Rigid; CAMERAS], record: &[u8]) -> Result<Mount, String> {
        SlamRecord::parse(record).map_err(|e| e.to_string())?;
        // The record is 512 bytes: 128 words.
        let word = |w: usize| {
            let b: [u8; 4] = std::array::from_fn(|k| record[w * 4 + k]);
            f64::from(f32::from_le_bytes(b))
        };
        let sent = PLACES.map(|(_, w)| in_head([word(w), word(w + 1), word(w + 2)]));
        let turn = word(TURN_WORD);
        if !(sent.iter().flatten().all(|v| v.is_finite()) && turn.is_finite()) {
            return Err("head pose record holds a number that is not finite".into());
        }
        let factory = PLACES.map(|(c, _)| beside[c].p);
        let (unturned, miss) = lay(factory, sent).ok_or("camera places nearly on one line")?;
        if miss > PLACES_MISS {
            let mm = miss * 1e3;
            return Err(format!("camera places {mm:.2} mm off the factory's"));
        }
        if turn.abs() > TURN_LIMIT {
            let degrees = turn.to_degrees();
            return Err(format!(
                "head pose record holds a turn of {degrees:.1} degrees"
            ));
        }
        Ok(Mount { unturned, turn })
    }

    /// Camera 0 in the head with `turn` radians taken back, or why that is no place for it.
    pub(super) fn camera0(&self, turn: f64) -> Result<Rigid, String> {
        let camera0 = turn_back(self.unturned, turn);
        let (off, angle) = apart(camera0, CAMERA0);
        if !(off <= CAMERA0_OFF.0 && angle <= CAMERA0_OFF.1) {
            let (mm, degrees) = (off * 1e3, angle.to_degrees());
            return Err(format!(
                "head pose record puts camera 0 {mm:.0} mm and {degrees:.0} degrees off its usual place"
            ));
        }
        Ok(camera0)
    }
}

/// A place in the pose record's axes and from its origin, in the head: the record has x backwards,
/// y left and z up, and its origin lies behind the eyes.
fn in_head([x, y, z]: [f64; 3]) -> [f64; 3] {
    let eyes = SLAM_TO_HEAD.position.map(f64::from);
    [-y - eyes[0], z - eyes[1], -x - eyes[2]]
}

/// Turns camera 0 to the right by `turn` radians about the head's y, in its own place.
///
/// The factory's links and the record's places leave camera 0 turned too far left. The record says
/// by how much ([`TURN_WORD`]), as a size alone: that the axis is the head's y and the way is left
/// is measured on one headset. The places stay, as the record's own do while its turns change.
/// Left out, the hands sit up to 1.9 degrees to one side.
fn turn_back(camera0: Rigid, turn: f64) -> Rigid {
    Rigid {
        p: camera0.p,
        q: qmul(from_rotvec([0.0, -turn, 0.0]), camera0.q),
    }
}

/// The turn and place that lay the triangle `from` onto `onto` with the least squares, and how far
/// the worst corner stays off. `None` for a triangle under [`HEIGHT_MIN`] high.
fn lay(from: [[f64; 3]; 3], onto: [[f64; 3]; 3]) -> Option<(Rigid, f64)> {
    let (a, b) = (Triangle::new(from)?, Triangle::new(onto)?);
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
    fn new(p: [[f64; 3]; 3]) -> Option<Triangle> {
        let centre = std::array::from_fn(|k| (p[0][k] + p[1][k] + p[2][k]) / 3.0);
        let off = p.map(|p| std::array::from_fn(|k| p[k] - centre[k]));
        let unit = |v: [f64; 3]| v.map(|x| x / length(v));
        let u = unit(off[0]);
        let n = unit(cross(off[0], off[1]));
        let v = cross(n, u);
        let side = |a: usize, b: usize| std::array::from_fn(|k| p[a][k] - p[b][k]);
        let sides = [side(1, 0), side(2, 1), side(0, 2)];
        let longest = sides.map(length).into_iter().fold(0.0, f64::max);
        // Twice the area over the longest side. Three points at one place give no number.
        let height = length(cross(sides[0], sides[1])) / longest;
        (height >= HEIGHT_MIN).then(|| Triangle {
            centre,
            axes: [u, v, n],
            corners: off.map(|p| [dot(p, u), dot(p, v)]),
        })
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
    use super::super::calibration::tests::FACTORY;
    use super::*;
    use crate::recording::{Reader, Stream};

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
        put(88, turn);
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
    fn off(camera: &Camera, want: Rigid) -> (f64, f64) {
        let (p, q) = (camera.in_head.position, camera.in_head.orientation);
        let (off, turn) = apart(Rigid { p, q }, want);
        (off * 1e3, turn.to_degrees())
    }

    #[track_caller]
    fn same_places(c: &Calibration, want: [Rigid; 4]) {
        for (k, (camera, want)) in c.cameras.iter().zip(want).enumerate() {
            let (mm, turn) = off(camera, want);
            assert!(mm < 0.001 && turn < 0.001, "camera {k}: {mm} mm, {turn}");
        }
    }

    /// What `of_headset` makes of `four()` and this record.
    fn made(pose_record: Option<&[u8]>) -> Calibration {
        Calibration::of_headset(&headset(four()), pose_record).unwrap()
    }

    /// Camera 0 of `four()` as this record gives it, or why it does not.
    fn read(pose_record: Option<&[u8]>) -> Result<Rigid, String> {
        let beside = beside_camera0(&headset(four()).links).unwrap();
        camera0_in_head(&beside, pose_record)
    }

    #[test]
    fn every_camera_sits_where_the_headset_says() {
        let c = made(Some(&record(sent(&four()), 0.0)));
        same_places(&c, four());
        assert!(c.is_of(&headset(four())));
        // The factory's numbers in their order, and a light report's pixels.
        assert_eq!(
            c.cameras[3].factory.map(|v| v as f32),
            FACTORY.map(|v| v as f32)
        );
        assert_eq!(c.cameras[3].size, [508, 508]);
    }

    /// What `of_headset` makes of `four()` with an edit, or the number it refuses.
    fn edited(edit: impl FnOnce(&mut CameraCalibration)) -> Result<Calibration, &'static str> {
        let mut h = headset(four());
        edit(&mut h);
        match Calibration::of_headset(&h, Some(&record(sent(&four()), 0.0))) {
            Ok(c) => Ok(c),
            Err(CalibrationError::Range(what)) => Err(what),
            Err(e) => panic!("{e}"),
        }
    }

    type Edit = fn(&mut CameraCalibration);

    #[test]
    fn the_links_come_in_any_order() {
        same_places(&edited(|h| h.links.reverse()).unwrap(), four());
        same_places(&edited(|h| h.links.rotate_left(1)).unwrap(), four());
        let row = links(&four(), [(3, 2), (2, 1), (1, 0)]);
        same_places(&edited(|h| h.links = row).unwrap(), four());
        // A link of a camera that is none of the four says nothing about them.
        for (to, from) in [(4, 0), (0, 200)] {
            let more = |h: &mut CameraCalibration| {
                let rotation = [[0.0; 3]; 3];
                let link = CameraLink {
                    to,
                    from,
                    rotation,
                    ..h.links[0].clone()
                };
                h.links.insert(0, link);
            };
            same_places(&edited(more).unwrap(), four());
        }
    }

    #[test]
    fn links_that_do_not_place_four_cameras_are_refused() {
        let edits: [Edit; 8] = [
            |h| h.links.truncate(2),
            |h| h.links[0].to = 4,
            |h| h.links[1].rotation = [[0.0; 3]; 3],
            |h| h.links[1].rotation[2] = h.links[1].rotation[2].map(|v| -v),
            |h| h.links[1].rotation[0][1] = f32::NAN,
            |h| h.links[1].translation[0] = f32::INFINITY,
            |h| h.links[0].translation = [f32::NAN; 3],
            |h| h.links.iter_mut().for_each(|l| l.translation = [0.0; 3]),
        ];
        for (k, edit) in edits.into_iter().enumerate() {
            assert_eq!(edited(edit).err(), Some("camera links"), "edit {k}");
        }
    }

    /// A second link between two cameras, 1 mm or 0.1 degrees from the first, wherever it stands.
    #[test]
    fn a_link_that_disagrees_is_refused() {
        let off = |mm: f64, turn: f64, pair: (usize, usize)| {
            let moved = |at: usize| {
                let mut h = headset(four());
                let mut other = links(&four(), [pair; 3]).remove(0);
                other.translation[1] += (mm * 1e-3) as f32;
                let q = turn_of(other.rotation.map(|r| r.map(f64::from))).unwrap();
                let [x, y, z, w] = qmul(q, degrees([turn, 0.0, 0.0]));
                other.rotation = matrix([x, -y, -z, w]);
                h.links.insert(at, other);
                edited(|own| *own = h).err()
            };
            [moved(0), moved(3)]
        };
        for pair in [(0, 1), (1, 0), (3, 0), (1, 2)] {
            assert_eq!(off(0.8, 0.0, pair), [None; 2], "{pair:?}");
            assert_eq!(off(1.2, 0.0, pair), [Some("camera links"); 2], "{pair:?}");
            assert_eq!(off(0.0, 0.08, pair), [None; 2], "{pair:?}");
            assert_eq!(off(0.0, 0.12, pair), [Some("camera links"); 2], "{pair:?}");
        }
        // A camera beside itself, asked before the camera has a place.
        let mut row = links(&four(), [(3, 2), (2, 1), (1, 0)]);
        row.insert(
            0,
            CameraLink {
                to: 3,
                from: 3,
                ..row[0].clone()
            },
        );
        assert_eq!(edited(|h| h.links = row).err(), Some("camera links"));
    }

    /// Camera 1 `m` to the right of camera `beside`.
    #[test]
    fn cameras_at_one_point_or_far_apart_are_refused() {
        for (beside, m, refused) in [
            (0, 0.009, true),
            (0, 0.011, false),
            (3, 0.009, true),
            (2, 0.29, false),
            (2, 0.31, true),
        ] {
            let mut at = four();
            at[1].p = at[beside].p;
            at[1].p[0] += m;
            let got = edited(|h| *h = headset(at)).err();
            assert_eq!(got, refused.then_some("camera links"), "{m} from {beside}");
        }
    }

    /// A camera takes the lens with its number, wherever it stands.
    #[test]
    fn each_camera_takes_its_own_lens() {
        let numbered = |ids: &[u32]| {
            edited(|h| {
                let lens = |id: &u32| {
                    let mut lens = h.lenses[0].clone();
                    (lens.id, lens.matrix[0][2]) = (*id, 500.0 + *id as f32);
                    lens
                };
                h.lenses = ids.iter().map(lens).collect();
            })
            .map(|c| c.cameras.map(|c| c.factory[2]))
        };
        let own = Ok([500.0, 501.0, 502.0, 503.0]);
        assert_eq!(numbered(&[0, 1, 2, 3]), own);
        assert_eq!(numbered(&[2, 0, 3, 1]), own);
        assert_eq!(numbered(&[7, 0, 1, 2, 3]), own);
        for ids in [
            &[0, 0, 3, 2][..],
            &[0, 1, 2],
            &[1, 2, 3, 4],
            &[0, 1, 2, 3, 1],
        ] {
            assert_eq!(numbered(ids), Err("cameras"), "{ids:?}");
        }
    }

    /// A calibration is its own headset's in whatever order the lenses come, and no other's.
    #[test]
    fn a_headset_is_known_by_its_lenses_in_any_order() {
        let mut h = headset(four());
        for lens in &mut h.lenses {
            lens.matrix[0][2] += lens.id as f32;
        }
        let of = |edit: &dyn Fn(&mut CameraCalibration)| {
            let mut other = h.clone();
            edit(&mut other);
            let own = Calibration::of_headset(&other, None).map(|c| c.is_of(&other));
            (
                Calibration::of_headset(&h, None).unwrap().is_of(&other),
                own.ok(),
            )
        };
        let yes = (true, Some(true));
        assert_eq!(of(&|_| {}), yes);
        assert_eq!(of(&|h| h.lenses.reverse()), yes);
        let fifth = CameraLens {
            id: 4,
            ..h.lenses[0].clone()
        };
        assert_eq!(of(&|h| h.lenses.insert(0, fifth.clone())), yes);
        // The same four lenses on other cameras, or not each once.
        assert_eq!(
            of(&|h| (h.lenses[0].id, h.lenses[1].id) = (1, 0)),
            (false, Some(true))
        );
        assert_eq!(of(&|h| h.lenses[3].id = 2), (false, None));
        assert_eq!(of(&|h| h.lenses.truncate(3)), (false, None));
        // Every number of a lens counts.
        for k in 0..29 {
            let changed = |h: &mut CameraCalibration| match k {
                0..9 => h.lenses[2].matrix[k / 3][k % 3] += 0.01,
                _ => h.lenses[2].distortion[k - 9] += 1e-9,
            };
            assert!(!of(&changed).0, "number {k}");
        }
    }

    /// The checks of the file hold here too.
    #[test]
    fn factory_numbers_out_of_range_are_refused() {
        let edits: [(&str, Edit); 3] = [
            ("factory_lens", |h| h.lenses[0].matrix[0][0] = 0.0),
            ("factory_lens", |h| h.lenses[1].distortion[4] = f64::NAN),
            ("size", |h| h.lenses[2].width = 0),
        ];
        for (what, edit) in edits {
            assert_eq!(edited(edit).err(), Some(what));
        }
    }

    /// Word 88 is taken back about y: camera 0 looks further right from where it was, and the
    /// others go round it.
    #[test]
    fn the_records_own_turn_is_taken_back() {
        let [middle, ..] = four().map(|c| c.p);
        for turn in [0.033f32, -0.02] {
            let c = made(Some(&record(sent(&four()), turn)));
            let (sin, cos) = f64::from(turn).sin_cos();
            same_places(
                &c,
                four().map(|Rigid { p, q }| {
                    let [x, y, z] = std::array::from_fn(|k| p[k] - middle[k]);
                    let round = [x * cos - z * sin, y, x * sin + z * cos];
                    Rigid {
                        p: std::array::from_fn(|k| middle[k] + round[k]),
                        q: qmul(degrees([0.0, -f64::from(turn).to_degrees(), 0.0]), q),
                    }
                }),
            );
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
        let c = Calibration::of_headset(&headset(at), Some(&first.data)).unwrap();
        let (mm, turn) = off(&c.cameras[0], at[0]);
        assert!(mm < 0.05 && turn < 0.05, "{mm} mm, {turn} degrees");
    }

    /// Each spoiled record is refused with its cause, and gives the constant place.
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
            (
                with(88, 0.0875),
                "head pose record holds a turn of 5.0 degrees",
            ),
            (
                with(88, -1.0),
                "head pose record holds a turn of -57.3 degrees",
            ),
            (
                Some(record([[0.0; 3]; 3], 0.0)),
                "camera places nearly on one line",
            ),
            (moved(0, 2.0), "camera places 1.33 mm off the factory's"),
            (moved(1, 2.0), "camera places 1.33 mm off the factory's"),
            (moved(2, 2.0), "camera places 1.33 mm off the factory's"),
        ];
        for w in [81, 82, 83, 88, 100, 101, 102, 107, 108, 109] {
            for v in [f32::NAN, f32::INFINITY] {
                spoiled.push((
                    with(w, v),
                    "head pose record holds a number that is not finite",
                ));
            }
        }
        for (record, cause) in &spoiled {
            assert_eq!(read(record.as_deref()), Err(cause.to_string()));
            let c = made(record.as_deref());
            let constant = Rigid {
                p: [-0.0399, -0.0106, -0.1063],
                q: [-0.25617, 0.11072, -0.03815, 0.95951],
            };
            let (mm, turn) = off(&c.cameras[0], constant);
            assert!(mm < 1e-3 && turn < 1e-3, "{cause}: {mm} mm, {turn}");
        }
        // No number in a record costs the calibration.
        for (w, v) in (0..128).flat_map(|w| [f32::MAX, -1e3, f32::NAN].map(|v| (w, v))) {
            made(with(w, v).as_deref());
        }
        // Half of that is a place read.
        for k in 0..3 {
            assert!(read(moved(k, 1.0).as_deref()).is_ok());
        }
        assert!(read(with(88, 0.087).as_deref()).is_ok());
    }

    /// Records whose three places have the right distances from each other, but not where a
    /// headset has them.
    #[test]
    fn a_misread_record_gives_the_constant_place() {
        type Misread = fn([f64; 3]) -> [f64; 3];
        let rows: [(&str, Misread); 5] = [
            ("half a circle about y", |[x, y, z]| [-x, y, -z]),
            ("mirrored in x", |[x, y, z]| [-x, y, z]),
            ("y and z swapped", |[x, y, z]| [x, z, y]),
            ("0.5 m up", |[x, y, z]| [x, y + 0.5, z]),
            ("2 m up", |[x, y, z]| [x, y + 2.0, z]),
        ];
        for (what, misread) in rows {
            let b = record(sent(&four()).map(misread), 0.0);
            let cause = read(Some(&b)).expect_err(what);
            assert!(
                cause.starts_with("head pose record puts camera 0 "),
                "{cause}"
            );
            let (mm, turn) = off(&made(Some(&b)).cameras[0], CAMERA0);
            assert!(mm < 1e-3 && turn < 1e-3, "{what}: {mm} mm, {turn}");
        }
    }

    /// Camera 0 moved across the plane of the three tilts that plane, and hardly changes their
    /// distances. Under 10 degrees that is a place read.
    #[test]
    fn a_place_across_the_plane_is_read_up_to_ten_degrees() {
        for (mm, tilt) in [(3.0, 2.46), (5.0, 4.09), (10.0, 8.15), (15.0, f64::NAN)] {
            for way in [1.0, -1.0] {
                let mut p = sent(&four());
                let side = |k: usize| std::array::from_fn(|i| p[k][i] - p[0][i]);
                let n = cross(side(1), side(2));
                p[0] = std::array::from_fn(|i| p[0][i] + n[i] / length(n) * way * mm * 1e-3);
                match read(Some(&record(p, 0.0))) {
                    Ok(at) => {
                        let turn = apart(at, four()[0]).1.to_degrees();
                        assert!((turn - tilt).abs() < 0.01, "{mm} mm: {turn} degrees");
                    }
                    Err(cause) => assert!(tilt.is_nan(), "{mm} mm: {cause}"),
                }
            }
        }
    }

    /// A record that is right but 2 cm off, or turned 10 degrees off, is not read.
    #[test]
    fn camera_0_is_near_its_usual_place() {
        let read_with = |mm: f64, turn: [f64; 3], word: f32| {
            let Rigid { p, q } = CAMERA0;
            let usual = Rigid {
                p: [p[0], p[1] + mm * 1e-3, p[2]],
                q: qmul(degrees(turn), q),
            };
            // The cameras of `four()`, with camera 0 there.
            let all = four().map(|c| usual.compose(four()[0].inverse()).compose(c));
            read(Some(&record(sent(&all), word))).is_ok()
        };
        let read_at = |mm: f64, turn: f64| read_with(mm, [0.0, 0.0, turn], 0.0);
        assert!(read_at(19.0, 0.0) && read_at(-19.0, 0.0));
        assert!(!read_at(21.0, 0.0) && !read_at(-21.0, 0.0));
        assert!(read_at(0.0, 9.9) && read_at(0.0, -9.9));
        assert!(!read_at(0.0, 10.1) && !read_at(0.0, -10.1));
        // It counts with the record's own turn, here 4 degrees, taken back.
        assert!(read_with(0.0, [0.0, 12.0, 0.0], 0.07));
        assert!(!read_with(0.0, [0.0, -8.0, 0.0], 0.07));
    }

    #[test]
    fn a_flat_triangle_turns_nothing() {
        let high = |m: f64| [[0.05, m, 0.0], [0.0; 3], [0.13, 0.0, 0.0]];
        for turned in [0, 1, 2] {
            let of = |m: f64| {
                let mut p = high(m);
                p.rotate_left(turned);
                p
            };
            assert!(lay(of(0.011), of(0.011)).is_some());
            assert!(lay(of(0.009), of(0.009)).is_none());
            assert!(lay(of(0.05), of(0.009)).is_none());
            assert!(lay(of(0.009), of(0.05)).is_none());
        }
    }

    /// What neither the headset nor the light table says, number by number.
    #[test]
    fn the_rest_is_constant() {
        let c = made(None);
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
                accel_end: [ACCEL_END; 3],
                gyro_end: 69.813_170_079_773_18,
                light_half_angle: 90f64.to_radians(),
                grip_place: [out * 0.02132, -0.0061309, -0.007592],
                lever: [-0.014, 0.0755, -0.0695],
                motion_late_ns: 7_500_000.0,
            };
            assert_eq!(*hand, want);
        }
    }

    /// The readings at which axes were seen to stop, m/s²: left x, y and z, right y. The constant
    /// lies under all of them by half a percent or more, and by no more than three.
    #[test]
    fn a_reading_at_its_end_counts_as_one() {
        for end in [78.566, 78.476, 78.786, 78.380] {
            let part = ACCEL_END / end;
            assert!((0.97..=0.995).contains(&part), "{part} of {end}");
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
