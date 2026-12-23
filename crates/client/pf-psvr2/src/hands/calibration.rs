//! The hand calibration file: one headset's cameras, lenses, head fit and controllers, as JSON
//! with `format` and `version`. The fields are those of [`Calibration`] and its parts; the file's
//! own `about` field names every unit and axis. A controller's `lights`, `sensor_turn` and
//! `sensor_place` may be left out: module `light_table` has them. Every number is checked here,
//! before any of them reaches the library, and so are those of [`Calibration::of_headset`].

use std::io::Read;
use std::path::Path;

use serde::Deserialize;
use thiserror::Error;

use super::light_table;
use super::of_headset::lenses;
use crate::{CameraCalibration, CameraLens, Side};

/// The only format and version read.
pub const FORMAT: &str = "punktfunk-psvr2-hands";
pub const VERSION: u32 = 1;
/// A file larger than this is not a calibration.
const MAX_BYTES: u64 = 1 << 20;

#[derive(Debug, Error)]
pub enum CalibrationError {
    #[error("read the hand calibration file: {0}")]
    Read(#[from] std::io::Error),
    #[error("hand calibration file over 1 MiB")]
    TooLarge,
    #[error("parse the hand calibration file: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("hand calibration file is not format {FORMAT} version {VERSION}")]
    Format,
    #[error("hand calibration value out of range: {0}")]
    Range(&'static str),
}

#[derive(Deserialize)]
struct File {
    format: String,
    version: u32,
    cameras: Vec<CameraFile>,
    head_late_ns: f64,
    controllers: Vec<ControllerFile>,
}

#[derive(Deserialize)]
struct PlaceFile {
    position: [f64; 3],
    orientation: [f64; 4],
}

#[derive(Deserialize)]
struct CameraFile {
    factory_lens: Vec<f64>,
    moved_onto: [f64; 8],
    lens: [f64; 8],
    size: [u32; 2],
    in_head: PlaceFile,
}

#[derive(Deserialize)]
struct ControllerFile {
    lights: Option<Vec<[f64; 6]>>,
    sensor_turn: Option<[f64; 4]>,
    sensor_place: Option<[f64; 3]>,
    accel_end: [f64; 3],
    gyro_end: f64,
    light_half_angle: f64,
    grip_place: [f64; 3],
    lever: [f64; 3],
    motion_late_ns: f64,
}

/// A place and a turn: metres; x, y, z, w.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub position: [f64; 3],
    pub orientation: [f64; 4],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Camera {
    /// The factory's matrix (9) and distortion (20) numbers.
    pub factory: [f64; 29],
    /// fx fy cx cy k1 k2 k3 k4: the lens each light is moved onto.
    pub moved_onto: [f64; 8],
    /// The same terms as the tracker takes them.
    pub lens: [f64; 8],
    pub size: [u32; 2],
    pub in_head: Place,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Controller {
    /// Place, in true metres, and facing of each light, in the light frame.
    pub lights: [[f64; 6]; 17],
    /// Turns the motion sensor's axes into the light frame: x, y, z, w.
    pub sensor_turn: [f64; 4],
    pub sensor_place: [f64; 3],
    pub accel_end: [f64; 3],
    /// rad/s: a turn rate reading this large is at its end.
    pub gyro_end: f64,
    /// Radians: the half angle of the cone a light is seen in.
    pub light_half_angle: f64,
    /// Metres: the grip pose's origin in the light frame, where a hand's place is given.
    pub grip_place: [f64; 3],
    pub lever: [f64; 3],
    pub motion_late_ns: f64,
}

/// One headset's calibration, every number checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Calibration {
    pub cameras: [Camera; 4],
    pub head_late_ns: f64,
    pub controllers: [Controller; 2],
}

/// The file at `path`; `None` when it is too large for a calibration.
pub(super) fn bytes_of(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= MAX_BYTES).then_some(bytes))
}

/// The same number, but for the last bit that reading a decimal may cost.
pub(super) fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-12 * a.abs().max(b.abs())
}

fn within(v: &[f64], limit: f64, what: &'static str) -> Result<(), CalibrationError> {
    match v.iter().all(|x| x.is_finite() && x.abs() <= limit) {
        true => Ok(()),
        false => Err(CalibrationError::Range(what)),
    }
}

fn unit(v: &[f64], what: &'static str) -> Result<(), CalibrationError> {
    within(v, 1.0 + 1e-6, what)?;
    match (v.iter().map(|x| x * x).sum::<f64>() - 1.0).abs() < 1e-3 {
        true => Ok(()),
        false => Err(CalibrationError::Range(what)),
    }
}

/// fx and fy over 1 pixel, the centre inside the picture, k1 to k4 small.
fn lens(k: &[f64; 8], size: [u32; 2], what: &'static str) -> Result<(), CalibrationError> {
    within(k, 1e4, what)?;
    let inside =
        k[2] >= 0.0 && k[2] <= f64::from(size[0]) && k[3] >= 0.0 && k[3] <= f64::from(size[1]);
    match k[0] > 1.0 && k[1] > 1.0 && inside && k[4..].iter().all(|x| x.abs() < 10.0) {
        true => Ok(()),
        false => Err(CalibrationError::Range(what)),
    }
}

impl Calibration {
    /// Reads and checks the file at `path`.
    pub fn read(path: &Path) -> Result<Calibration, CalibrationError> {
        Calibration::parse(&bytes_of(path)?.ok_or(CalibrationError::TooLarge)?)
    }

    pub fn parse(bytes: &[u8]) -> Result<Calibration, CalibrationError> {
        let file: File = serde_json::from_slice(bytes)?;
        if file.format != FORMAT || file.version != VERSION {
            return Err(CalibrationError::Format);
        }
        let range = CalibrationError::Range;
        let cameras: [CameraFile; 4] = file.cameras.try_into().map_err(|_| range("cameras"))?;
        let [left, right]: [ControllerFile; 2] = file
            .controllers
            .try_into()
            .map_err(|_| range("controllers"))?;
        let cameras = cameras.try_map_each(|c| {
            Ok::<_, CalibrationError>(Camera {
                factory: c
                    .factory_lens
                    .try_into()
                    .map_err(|_| range("factory_lens"))?,
                moved_onto: c.moved_onto,
                lens: c.lens,
                size: c.size,
                in_head: Place {
                    position: c.in_head.position,
                    orientation: c.in_head.orientation,
                },
            })
        })?;
        let controllers = [(Side::Left, left), (Side::Right, right)];
        let controllers = controllers.try_map_each(|(side, c)| {
            Ok::<_, CalibrationError>(Controller {
                lights: match c.lights {
                    Some(own) => own.try_into().map_err(|_| range("lights"))?,
                    None => light_table::lights(side),
                },
                sensor_turn: c.sensor_turn.unwrap_or(light_table::SENSOR_TURN),
                sensor_place: c
                    .sensor_place
                    .unwrap_or_else(|| light_table::sensor_place(side)),
                accel_end: c.accel_end,
                gyro_end: c.gyro_end,
                light_half_angle: c.light_half_angle,
                grip_place: c.grip_place,
                lever: c.lever,
                motion_late_ns: c.motion_late_ns,
            })
        })?;
        Calibration {
            cameras,
            head_late_ns: file.head_late_ns,
            controllers,
        }
        .checked()
    }

    /// The calibration, if every number in it lies in its range.
    pub(super) fn checked(self) -> Result<Calibration, CalibrationError> {
        let range = CalibrationError::Range;
        within(&[self.head_late_ns], 1e9, "head_late_ns")?;
        for c in &self.cameras {
            within(&c.factory, 1e6, "factory_lens")?;
            if !(c.factory[0] > 1.0 && c.factory[4] > 1.0) {
                return Err(range("factory_lens"));
            }
            if !c.size.iter().all(|s| (1..=4096).contains(s)) {
                return Err(range("size"));
            }
            lens(&c.moved_onto, c.size, "moved_onto")?;
            lens(&c.lens, c.size, "lens")?;
            within(&c.in_head.position, 1.0, "in_head")?;
            unit(&c.in_head.orientation, "in_head")?;
        }
        for c in &self.controllers {
            for light in &c.lights {
                within(&light[..3], 0.2, "lights")?;
                unit(&light[3..], "lights")?;
            }
            unit(&c.sensor_turn, "sensor_turn")?;
            within(&c.sensor_place, 0.2, "sensor_place")?;
            within(&c.accel_end, 1e3, "accel_end")?;
            if !c.accel_end.iter().all(|a| *a > 10.0) {
                return Err(range("accel_end"));
            }
            if !(c.gyro_end.is_finite() && (1.0..=1000.0).contains(&c.gyro_end)) {
                return Err(range("gyro_end"));
            }
            let half = c.light_half_angle;
            if !(half.is_finite() && half > 0.1 && half <= std::f64::consts::PI) {
                return Err(range("light_half_angle"));
            }
            within(&c.grip_place, 0.2, "grip_place")?;
            within(&c.lever, 1.0, "lever")?;
            within(&[c.motion_late_ns], 1e9, "motion_late_ns")?;
        }
        Ok(self)
    }

    /// Whether the headset's own factory calibration is the one this calibration was made for:
    /// each camera's matrix and distortion, the lens found by its number. A file keeps a matrix
    /// entry in the shortest decimal of its `f32`, so that is compared as an `f32`. A distortion
    /// term may differ in its last bit, which reading the decimal may cost.
    pub fn is_of(&self, headset: &CameraCalibration) -> bool {
        let same = |(mine, theirs): (&Camera, &CameraLens)| {
            let mut matrix = mine.factory[..9].iter().zip(theirs.matrix.iter().flatten());
            let mut distortion = mine.factory[9..].iter().zip(&theirs.distortion);
            matrix.all(|(a, b)| *a as f32 == *b) && distortion.all(|(a, b)| close(*a, *b))
        };
        lenses(&headset.lenses).is_some_and(|theirs| self.cameras.iter().zip(theirs).all(same))
    }
}

trait TryMapEach<T, const N: usize> {
    fn try_map_each<U, E>(self, f: impl FnMut(T) -> Result<U, E>) -> Result<[U; N], E>;
}

impl<T, const N: usize> TryMapEach<T, N> for [T; N] {
    fn try_map_each<U, E>(self, f: impl FnMut(T) -> Result<U, E>) -> Result<[U; N], E> {
        let all: Vec<U> = self.into_iter().map(f).collect::<Result<_, E>>()?;
        Ok(all
            .try_into()
            .unwrap_or_else(|_| unreachable!("N in, N out")))
    }
}

/// Tangents of a ray to a light report's pixel, by the factory's formula: the matrix in pixels of
/// the size the calibration names, then the ten radial, the tangential, the thin-prism and the
/// two tilt terms. A light report's pixel is half the size.
pub fn factory(lens: &[f64; 29], x: f64, y: f64) -> [f64; 2] {
    let (m, p) = (&lens[..9], &lens[9..]);
    let r = x * x + y * y;
    let num = 1.0 + r * (p[0] + r * (p[1] + r * (p[4] + r * (p[14] + r * (p[15] + r * p[16])))));
    let den = 1.0 + r * (p[5] + r * (p[6] + r * (p[7] + r * (p[17] + r * (p[18] + r * p[19])))));
    let k = num / den;
    let dx = k * x + 2.0 * p[2] * x * y + p[3] * (r + 2.0 * x * x) + p[8] * r + p[9] * r * r;
    let dy = k * y + p[2] * (r + 2.0 * y * y) + 2.0 * p[3] * x * y + p[10] * r + p[11] * r * r;
    let ((sa, ca), (sb, cb)) = (p[12].sin_cos(), p[13].sin_cos());
    let (tx, tz) = (cb * dx + sb, cb - sb * dx);
    let (ty, tz) = (ca * dy - sa * tz, sa * dy + ca * tz);
    let full = [m[0] * tx / tz + m[2], m[4] * ty / tz + m[5]];
    full.map(|v| (v + 0.5) / 2.0 - 0.5)
}

/// A point in the camera to pixels with the four-term fisheye lens: fx fy cx cy k1 k2 k3 k4.
pub fn kb4(k: &[f64; 8], p: [f64; 3]) -> [f64; 2] {
    let r = p[0].hypot(p[1]).max(1e-12);
    let a = r.atan2(p[2]);
    let b = a * a;
    let d = a * (1.0 + b * (k[4] + b * (k[5] + b * (k[6] + b * k[7])))) / r;
    [k[0] * d * p[0] + k[2], k[1] * d * p[1] + k[3]]
}

/// A light's centre moved to where the four-term lens `k` has the ray that the factory's formula
/// gives it. `None` where the factory's formula cannot be inverted.
pub fn move_light(lens: &[f64; 29], k: &[f64; 8], px: [f64; 2]) -> Option<[f64; 2]> {
    let d = [(px[0] - k[2]) / k[0], (px[1] - k[3]) / k[1]];
    let r = d[0].hypot(d[1]).max(1e-12);
    // The fisheye's angle for that distance from the centre, as the start.
    let mut a = r.min(1.4);
    for _ in 0..12 {
        let b = a * a;
        let f = a * (1.0 + b * (k[4] + b * (k[5] + b * (k[6] + b * k[7])))) - r;
        let g = 1.0 + b * (3.0 * k[4] + b * (5.0 * k[5] + b * (7.0 * k[6] + b * 9.0 * k[7])));
        a = (a - f / g).clamp(0.0, 1.5);
    }
    let mut xy = [d[0] / r * a.tan(), d[1] / r * a.tan()];
    // Newton on the factory's formula, each step at most 0.3 of the way out.
    const E: f64 = 1e-6;
    for _ in 0..15 {
        let at = factory(lens, xy[0], xy[1]);
        let dx = factory(lens, xy[0] + E, xy[1]);
        let dy = factory(lens, xy[0], xy[1] + E);
        let j = [
            [(dx[0] - at[0]) / E + 1e-9, (dy[0] - at[0]) / E],
            [(dx[1] - at[1]) / E, (dy[1] - at[1]) / E + 1e-9],
        ];
        let (rx, ry) = (px[0] - at[0], px[1] - at[1]);
        let det = j[0][0] * j[1][1] - j[0][1] * j[1][0];
        let step = [
            (rx * j[1][1] - ry * j[0][1]) / det,
            (ry * j[0][0] - rx * j[1][0]) / det,
        ];
        let limit = 0.3 * (1.0 + xy[0].hypot(xy[1]));
        let part = (limit / step[0].hypot(step[1]).max(1e-12)).min(1.0);
        xy = [xy[0] + step[0] * part, xy[1] + step[1] * part];
    }
    let back = factory(lens, xy[0], xy[1]);
    let moved = kb4(k, [xy[0], xy[1], 1.0]);
    let close = |a: [f64; 2], limit: f64| (a[0] - px[0]).hypot(a[1] - px[1]) < limit;
    (close(back, 0.01) && close(moved, 10.0)).then_some(moved)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A lens of the headset measured (camera 0 of the first sitting) and its four-term fit.
    pub(crate) const FACTORY: [f64; 29] = [
        380.00977, 0.0, 508.36072, 0.0, 380.00977, 506.99396, 0.0, 0.0, 1.0, 0.5, 0.1, 0.0, 0.0,
        0.0, 0.8, 0.2, 0.01, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
    ];

    /// A file the exporter writes, with one number changed by `edit`.
    pub(crate) fn file(edit: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
        let camera = serde_json::json!({
            "factory_lens": FACTORY,
            "moved_onto": [190.0, 190.0, 254.0, 253.0, 0.026, -0.011, 0.004, -0.001],
            "lens": [190.0, 190.0, 254.0, 253.0, 0.026, -0.011, 0.004, -0.001],
            "size": [508, 508],
            "in_head": {"position": [0.0, 0.0, -0.07], "orientation": [0.0, 0.0, 0.0, 1.0]},
        });
        let light = |i: usize| {
            let a = i as f64 * 0.37;
            [0.06 * a.cos(), 0.06 * a.sin(), 0.02, a.cos(), a.sin(), 0.0]
        };
        let controller = serde_json::json!({
            "lights": (0..17).map(light).collect::<Vec<_>>(),
            "sensor_turn": [-0.4247525, 0.0, 0.0, 0.9053095],
            "sensor_place": [0.009, -0.012, -0.006],
            "accel_end": [78.5, 78.5, 78.5],
            "gyro_end": 69.81317,
            "light_half_angle": std::f64::consts::FRAC_PI_2,
            "grip_place": [0.021, -0.006, -0.008],
            "lever": [-0.01, 0.08, -0.07],
            "motion_late_ns": 7.5e6,
        });
        let mut v = serde_json::json!({
            "format": FORMAT,
            "version": VERSION,
            "about": "a test",
            "cameras": [camera.clone(), camera.clone(), camera.clone(), camera],
            "head_late_ns": -3e6,
            "controllers": [controller.clone(), controller],
        });
        edit(&mut v);
        serde_json::to_vec(&v).unwrap()
    }

    #[test]
    fn a_whole_file_is_read() {
        let c = Calibration::parse(&file(|_| {})).unwrap();
        assert_eq!(c.cameras[3].factory[0], 380.00977);
        assert_eq!(c.controllers[1].motion_late_ns, 7.5e6);
    }

    /// A file without the numbers every controller shares gets the built-in ones; a file that
    /// carries its own keeps them.
    #[test]
    fn the_built_in_table_fills_in_for_the_files_own() {
        let own = Calibration::parse(&file(|_| {})).unwrap();
        assert_eq!(own.controllers[0].sensor_place, [0.009, -0.012, -0.006]);
        assert_eq!(
            own.controllers[1].lights[0],
            [0.06, 0.0, 0.02, 1.0, 0.0, 0.0]
        );
        let bare = Calibration::parse(&file(without_a_table)).unwrap();
        for (side, c) in [Side::Left, Side::Right].into_iter().zip(&bare.controllers) {
            assert_eq!(c.lights, light_table::lights(side));
            assert_eq!(c.sensor_turn, light_table::SENSOR_TURN);
            assert_eq!(c.sensor_place, light_table::sensor_place(side));
        }
    }

    pub(crate) fn without_a_table(v: &mut serde_json::Value) {
        for c in v["controllers"].as_array_mut().unwrap() {
            for field in ["lights", "sensor_turn", "sensor_place"] {
                c.as_object_mut().unwrap().remove(field).unwrap();
            }
        }
    }

    /// The built-in table against the one a real calibration file carries: the same sensor mount,
    /// and the same lights, in true metres or as Sony's driver has them.
    #[test]
    #[ignore = "needs PF_HANDS_CALIBRATION"]
    fn the_built_in_table_is_the_one_a_real_file_carries() {
        let path = std::env::var("PF_HANDS_CALIBRATION").expect("set PF_HANDS_CALIBRATION");
        let c = Calibration::read(path.as_ref()).unwrap();
        // The JSON reader may cost a number its last bit.
        let same = |a: &[f64], b: &[f64]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-12);
        for (side, c) in [Side::Left, Side::Right].into_iter().zip(&c.controllers) {
            assert!(same(&c.sensor_turn, &light_table::SENSOR_TURN));
            assert!(same(&c.sensor_place, &light_table::sensor_place(side)));
            let table = light_table::lights(side);
            let scale = table[0][1] / c.lights[0][1];
            assert!((scale - 1.0).abs() < 1e-12 || (scale - 1.02).abs() < 1e-12);
            for (own, ours) in c.lights.iter().zip(&table) {
                let [x, y, z, facing @ ..] = *own;
                let place = [x, y, z].map(|v| v * scale);
                assert!(
                    same(&place, &ours[..3]) && same(&facing, &ours[3..]),
                    "{own:?} {ours:?}"
                );
            }
            println!("{side:?}: 17 lights equal, the file's places times {scale:.4}");
        }
    }

    /// Each broken part refuses the whole file.
    #[test]
    fn a_bad_file_is_refused() {
        type Edit = Box<dyn Fn(&mut serde_json::Value)>;
        let edits: Vec<(&str, Edit)> = vec![
            ("format", Box::new(|v| v["format"] = "other".into())),
            ("version", Box::new(|v| v["version"] = 2.into())),
            (
                "three cameras",
                Box::new(|v| drop(v["cameras"].as_array_mut().unwrap().pop())),
            ),
            (
                "one controller",
                Box::new(|v| drop(v["controllers"].as_array_mut().unwrap().pop())),
            ),
            (
                "short factory lens",
                Box::new(|v| {
                    drop(
                        v["cameras"][0]["factory_lens"]
                            .as_array_mut()
                            .unwrap()
                            .pop(),
                    )
                }),
            ),
            (
                "focal 0",
                Box::new(|v| v["cameras"][1]["lens"][0] = 0.0.into()),
            ),
            (
                "centre outside",
                Box::new(|v| v["cameras"][1]["moved_onto"][2] = 900.0.into()),
            ),
            (
                "size 0",
                Box::new(|v| v["cameras"][2]["size"][0] = 0.into()),
            ),
            (
                "turn not unit",
                Box::new(|v| v["cameras"][0]["in_head"]["orientation"][3] = 2.0.into()),
            ),
            (
                "16 lights",
                Box::new(|v| drop(v["controllers"][0]["lights"].as_array_mut().unwrap().pop())),
            ),
            (
                "light far off",
                Box::new(|v| v["controllers"][0]["lights"][3][0] = 5.0.into()),
            ),
            (
                "end 0",
                Box::new(|v| v["controllers"][1]["accel_end"][2] = 0.0.into()),
            ),
            (
                "gyro end 0",
                Box::new(|v| v["controllers"][0]["gyro_end"] = 0.0.into()),
            ),
            (
                "cone 0",
                Box::new(|v| v["controllers"][1]["light_half_angle"] = 0.0.into()),
            ),
            (
                "grip 1 m",
                Box::new(|v| v["controllers"][0]["grip_place"][1] = 1.0.into()),
            ),
            (
                "lever 3 m",
                Box::new(|v| v["controllers"][1]["lever"][0] = 3.0.into()),
            ),
            (
                "late 2 s",
                Box::new(|v| v["controllers"][0]["motion_late_ns"] = 2e9.into()),
            ),
            (
                "head late 2 s",
                Box::new(|v| v["head_late_ns"] = 2e9.into()),
            ),
            (
                "missing field",
                Box::new(|v| drop(v.as_object_mut().unwrap().remove("head_late_ns"))),
            ),
            ("a string", Box::new(|v| v["head_late_ns"] = "soon".into())),
        ];
        for (what, edit) in edits {
            assert!(Calibration::parse(&file(edit)).is_err(), "{what}");
        }
        assert!(Calibration::parse(b"{").is_err());
        assert!(Calibration::parse(b"").is_err());
        // JSON has no NaN; the reader refuses the word too.
        let nan = String::from_utf8(file(|_| {}))
            .unwrap()
            .replace("-3000000.0", "NaN");
        assert!(Calibration::parse(nan.as_bytes()).is_err());
    }

    #[test]
    fn no_file_is_an_error_and_a_huge_one_too() {
        let dir = std::env::temp_dir().join(format!("pf-hands-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(matches!(
            Calibration::read(&dir.join("none.json")),
            Err(CalibrationError::Read(_))
        ));
        let big = dir.join("big.json");
        std::fs::write(&big, vec![b' '; (MAX_BYTES + 1) as usize]).unwrap();
        assert!(matches!(
            Calibration::read(&big),
            Err(CalibrationError::TooLarge)
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A light moved onto the fit lies where the fit has the factory's ray, and a point the
    /// factory's formula never reaches is no light.
    #[test]
    fn a_light_moves_onto_the_four_term_lens() {
        let k = [190.0, 190.0, 254.0, 253.0, 0.026, -0.011, 0.004, -0.001];
        for (x, y) in [(0.1, -0.2), (0.6, 0.4), (-1.1, 0.3)] {
            let px = factory(&FACTORY, x, y);
            let moved = move_light(&FACTORY, &k, px).unwrap();
            let want = kb4(&k, [x, y, 1.0]);
            assert!(
                (moved[0] - want[0]).abs() < 1e-3 && (moved[1] - want[1]).abs() < 1e-3,
                "{moved:?} {want:?}"
            );
        }
        assert_eq!(move_light(&FACTORY, &k, [1e7, 1e7]), None);
    }
}
