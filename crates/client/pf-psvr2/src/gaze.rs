//! The gaze report: interface 5, bulk IN `0x85`, 328 bytes, once the gaze stream is enabled.
//!
//! The layout is Monado's `pkt_gaze_state` (`psvr2_protocol.h`, BSL-1.0), checked against the
//! `gaze_status_t` of GAV PSVR2 Player's `tools/psvr2_gaze.c` (MIT). Both agree on every offset
//! read here. Directions and origins are turned into the tracking axes as Monado's `psvr2_eye.c`
//! does: the headset sends +z forward and +x to the wearer's left.
//!
//! Both sources name the per-eye direction, pupil and blink fields and the combined direction
//! alike. The other three differ: see [`Eye::origin_mm`], [`Gaze::valid`], [`Gaze::timestamp_us`]. Neither source names an
//! eye-openness value: the headset reports a blink flag per eye instead. A value the headset marks
//! valid but that is not finite, or a direction far from unit length, reads as `None`.

use crate::psvr2::protocol::ParseError;
use std::fmt;

/// Size of one gaze report.
pub const GAZE_REPORT_SIZE: usize = 0x148;

const LEFT: usize = 92;
const RIGHT: usize = 164;
const COMBINED: usize = 236;

/// One eye as the headset measures it. `None` where the headset marks the value invalid.
#[derive(Clone, Copy, PartialEq)]
pub struct Eye {
    /// Unit gaze direction in the tracking axes: +x right, +y up, -z forward.
    pub direction: Option<[f32; 3]>,
    /// GAV's `gaze_origin_mm`, Monado's `gaze_point_mm`: where the gaze starts, in millimetres, in
    /// the tracking axes.
    pub origin_mm: Option<[f32; 3]>,
    pub pupil_diameter_mm: Option<f32>,
    /// True while the eye is closed.
    pub blink: Option<bool>,
}

/// Which values are there. A gaze is personal, so no value reaches a log.
impl fmt::Debug for Eye {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Eye")
            .field("direction", &self.direction.map(drop))
            .field("origin_mm", &self.origin_mm.map(drop))
            .field("pupil_diameter_mm", &self.pupil_diameter_mm.map(drop))
            .field("blink", &self.blink.map(drop))
            .finish()
    }
}

/// A parsed gaze report.
#[derive(Clone, Copy, PartialEq)]
pub struct Gaze {
    pub left: Eye,
    pub right: Eye,
    /// Both eyes together, in the same axes as [`Eye::direction`].
    pub combined_direction: Option<[f32; 3]>,
    /// Byte 268: Monado's `combined.is_valid`, GAV's `is_convergence_distance_valid`. Read it
    /// as a hint, not as the validity of the whole sample.
    pub valid: bool,
    /// Byte 272: Monado's `combined.timestamp`, a `u32` it reads as microseconds; GAV's low half
    /// of an `int64` timestamp. It runs on the clock of the headset's motion samples.
    pub timestamp_us: u32,
}

/// Which values are there, as in [`Eye`].
impl fmt::Debug for Gaze {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gaze")
            .field("left", &self.left)
            .field("right", &self.right)
            .field("combined_direction", &self.combined_direction.map(drop))
            .field("valid", &self.valid)
            .field("timestamp_us", &self.timestamp_us)
            .finish()
    }
}

/// Parses one gaze report. Refuses a short packet or one without the `GS` signature.
pub fn parse_gaze(buf: &[u8]) -> Result<Gaze, ParseError> {
    if buf.len() < GAZE_REPORT_SIZE {
        return Err(ParseError::TooShort {
            need: GAZE_REPORT_SIZE,
            got: buf.len(),
        });
    }
    if &buf[0..2] != b"GS" {
        return Err(ParseError::BadSignature);
    }
    Ok(Gaze {
        left: eye(buf, LEFT),
        right: eye(buf, RIGHT),
        combined_direction: flag(buf, COMBINED + 16)
            .then(|| direction(buf, COMBINED + 20))
            .flatten(),
        valid: flag(buf, COMBINED + 32),
        timestamp_us: u32_at(buf, COMBINED + 36),
    })
}

fn eye(b: &[u8], o: usize) -> Eye {
    Eye {
        origin_mm: flag(b, o).then(|| tracking_axes(b, o + 4)).flatten(),
        direction: flag(b, o + 16).then(|| direction(b, o + 20)).flatten(),
        pupil_diameter_mm: flag(b, o + 32)
            .then(|| f32_at(b, o + 36))
            .filter(|d| d.is_finite() && *d >= 0.0),
        blink: flag(b, o + 64).then(|| flag(b, o + 68)),
    }
}

/// A vector turned into the tracking axes, or `None` if any part is not finite.
fn tracking_axes(b: &[u8], o: usize) -> Option<[f32; 3]> {
    let v = vec3(b, o);
    v.iter()
        .all(|x| x.is_finite())
        .then_some([-v[0], v[1], -v[2]])
}

/// A direction made unit length, or `None` unless it is within 10 % of unit length already.
fn direction(b: &[u8], o: usize) -> Option<[f32; 3]> {
    let d = tracking_axes(b, o)?;
    let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    ((n - 1.0).abs() < 0.1).then(|| d.map(|x| x / n))
}

fn flag(b: &[u8], o: usize) -> bool {
    u32_at(b, o) != 0
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_bits(u32_at(b, o))
}

fn vec3(b: &[u8], o: usize) -> [f32; 3] {
    [f32_at(b, o), f32_at(b, o + 4), f32_at(b, o + 8)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(b: &mut [u8], o: usize, v: &[f32]) {
        for (i, x) in v.iter().enumerate() {
            b[o + i * 4..o + i * 4 + 4].copy_from_slice(&x.to_le_bytes());
        }
    }

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-5)
    }

    fn report() -> Vec<u8> {
        let mut b = vec![0u8; GAZE_REPORT_SIZE];
        b[0..2].copy_from_slice(b"GS");
        b
    }

    #[test]
    fn a_valid_left_eye_is_turned_into_tracking_axes() {
        let mut b = report();
        b[LEFT] = 1;
        put(&mut b, LEFT + 4, &[31.0, 2.0, -10.0]);
        b[LEFT + 16] = 1;
        put(&mut b, LEFT + 20, &[-0.6, 0.0, 0.8]);
        b[LEFT + 32] = 1;
        put(&mut b, LEFT + 36, &[3.5]);
        b[LEFT + 64] = 1;
        b[COMBINED + 32] = 1;
        b[COMBINED + 36..COMBINED + 40].copy_from_slice(&1234u32.to_le_bytes());
        let g = parse_gaze(&b).unwrap();
        assert!(close(g.left.direction.unwrap(), [0.6, 0.0, -0.8]));
        assert_eq!(g.left.origin_mm, Some([-31.0, 2.0, 10.0]));
        assert_eq!(g.left.pupil_diameter_mm, Some(3.5));
        assert_eq!(g.left.blink, Some(false));
        assert_eq!(g.right.direction, None);
        assert_eq!(g.right.origin_mm, None);
        assert!(g.valid);
        assert_eq!(g.timestamp_us, 1234);
    }

    /// `Debug` of a whole report says which values are there and prints none, nor whether an eye
    /// is closed.
    #[test]
    fn the_debug_of_a_gaze_report_holds_no_value() {
        let eye = Eye {
            direction: Some([0.123456, -0.234567, 0.345678]),
            origin_mm: Some([31.456789, 2.567891, -9.678912]),
            pupil_diameter_mm: Some(3.789123),
            blink: Some(true),
        };
        let gaze = |blink| Gaze {
            left: Eye { blink, ..eye },
            right: eye,
            combined_direction: Some([0.891234, 0.912345, -0.135791]),
            valid: true,
            timestamp_us: 7,
        };
        let (closed, open) = (gaze(Some(true)), gaze(Some(false)));
        let said = format!("{eye:?} {closed:?} {eye:#?} {closed:#?}");
        for digits in [
            "123456", "234567", "345678", "456789", "567891", "678912", "789123", "891234",
            "912345", "135791",
        ] {
            assert!(!said.contains(digits), "{digits}");
        }
        assert!(said.contains("combined_direction: Some(())"));
        assert_eq!(format!("{closed:?}"), format!("{open:?}"));
    }

    #[test]
    fn a_direction_near_unit_length_is_made_unit() {
        let mut b = report();
        b[LEFT + 16] = 1;
        put(&mut b, LEFT + 20, &[0.0, 0.0, 1.05]);
        let d = parse_gaze(&b).unwrap().left.direction.unwrap();
        assert!(close(d, [0.0, 0.0, -1.0]), "{d:?}");
    }

    #[test]
    fn impossible_values_marked_valid_read_as_none() {
        // (a direction's z, an origin's x, a pupil diameter)
        let cases = [
            (f32::NAN, f32::NAN, f32::NAN),
            (f32::INFINITY, f32::INFINITY, f32::INFINITY),
            (0.0, f32::NEG_INFINITY, f32::NEG_INFINITY),
            (2.0, f32::NAN, -1.0),
        ];
        for (bad, origin, pupil) in cases {
            let mut b = report();
            b[LEFT] = 1;
            put(&mut b, LEFT + 4, &[origin, 0.0, 0.0]);
            b[RIGHT + 16] = 1;
            put(&mut b, RIGHT + 20, &[0.0, 0.0, bad]);
            b[COMBINED + 16] = 1;
            put(&mut b, COMBINED + 20, &[bad, 0.0, 0.0]);
            b[LEFT + 32] = 1;
            put(&mut b, LEFT + 36, &[pupil]);
            let g = parse_gaze(&b).unwrap();
            assert_eq!(g.left.origin_mm, None, "{bad}");
            assert_eq!(g.right.direction, None, "{bad}");
            assert_eq!(g.combined_direction, None, "{bad}");
            assert_eq!(g.left.pupil_diameter_mm, None, "{bad}");
        }
    }

    /// Sub-command 1 starts the stream and 2 stops it (`psvr2_protocol.h`). The Mac app sends these
    /// bytes itself (`Psvr2Request` in `Psvr2Device.swift`).
    #[test]
    fn the_two_gaze_requests_are_these_bytes() {
        use crate::psvr2::protocol::{encode_control, report};
        let request =
            |subcommand| encode_control(report::SET_GAZE_STREAM, subcommand, &[]).unwrap();
        assert_eq!(request(1), [0x0C, 0, 1, 0, 0, 0, 0, 0]);
        assert_eq!(request(2), [0x0C, 0, 2, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn short_or_foreign_packets_are_refused() {
        let mut b = vec![0u8; GAZE_REPORT_SIZE];
        assert_eq!(parse_gaze(&b), Err(ParseError::BadSignature));
        b[0..2].copy_from_slice(b"GS");
        assert!(matches!(
            parse_gaze(&b[..GAZE_REPORT_SIZE - 1]),
            Err(ParseError::TooShort { .. })
        ));
    }
}
