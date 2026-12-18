//! The gaze report: interface 5, bulk IN `0x85`, 328 bytes, once the gaze stream is enabled.
//!
//! The layout is Monado's `pkt_gaze_state` (`psvr2_protocol.h`, BSL-1.0), checked against the
//! `gaze_status_t` of GAV PSVR2 Player's `tools/psvr2_gaze.c` (MIT). Both agree on every offset
//! read here. Directions are turned into the tracking axes as Monado's `psvr2_eye.c` does: the
//! headset sends +z forward and +x to the wearer's left.
//!
//! Only fields both sources name the same way are read. Neither names an eye-openness value: the
//! headset reports a blink flag per eye instead.

use crate::psvr2::protocol::ParseError;

/// Size of one gaze report.
pub const GAZE_REPORT_SIZE: usize = 0x148;

const LEFT: usize = 92;
const RIGHT: usize = 164;
const COMBINED: usize = 236;

/// One eye as the headset measures it. `None` where the headset marks the value invalid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Eye {
    /// Unit gaze direction in the tracking axes: +x right, +y up, -z forward.
    pub direction: Option<[f32; 3]>,
    /// Where the gaze starts, in millimetres, x turned to +x right as Monado does.
    pub origin_mm: Option<[f32; 3]>,
    pub pupil_diameter_mm: Option<f32>,
    /// True while the eye is closed.
    pub blink: Option<bool>,
}

/// A parsed gaze report.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gaze {
    pub left: Eye,
    pub right: Eye,
    /// Both eyes together, in the same axes as [`Eye::direction`].
    pub combined_direction: Option<[f32; 3]>,
    /// The headset's own verdict on the whole sample.
    pub valid: bool,
    /// The headset's microsecond clock at the sample. Its relation to the pose clock is unknown.
    pub timestamp_us: u32,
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
        combined_direction: flag(buf, COMBINED + 16).then(|| direction(buf, COMBINED + 20)),
        valid: flag(buf, COMBINED + 32),
        timestamp_us: u32_at(buf, COMBINED + 36),
    })
}

fn eye(b: &[u8], o: usize) -> Eye {
    let origin = vec3(b, o + 4);
    Eye {
        origin_mm: flag(b, o).then_some([-origin[0], origin[1], origin[2]]),
        direction: flag(b, o + 16).then(|| direction(b, o + 20)),
        pupil_diameter_mm: flag(b, o + 32).then(|| f32_at(b, o + 36)),
        blink: flag(b, o + 64).then(|| flag(b, o + 68)),
    }
}

fn direction(b: &[u8], o: usize) -> [f32; 3] {
    let d = vec3(b, o);
    [-d[0], d[1], -d[2]]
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

    #[test]
    fn a_valid_left_eye_is_turned_into_tracking_axes() {
        let mut b = vec![0u8; GAZE_REPORT_SIZE];
        b[0..2].copy_from_slice(b"GS");
        b[LEFT + 16] = 1;
        put(&mut b, LEFT + 20, &[-0.205, 0.138, 0.969]);
        b[LEFT + 32] = 1;
        put(&mut b, LEFT + 36, &[3.5]);
        b[LEFT + 64] = 1;
        b[COMBINED + 32] = 1;
        b[COMBINED + 36..COMBINED + 40].copy_from_slice(&1234u32.to_le_bytes());
        let g = parse_gaze(&b).unwrap();
        assert_eq!(g.left.direction, Some([0.205, 0.138, -0.969]));
        assert_eq!(g.left.pupil_diameter_mm, Some(3.5));
        assert_eq!(g.left.blink, Some(false));
        assert_eq!(g.left.origin_mm, None);
        assert_eq!(g.right.direction, None);
        assert!(g.valid);
        assert_eq!(g.timestamp_us, 1234);
    }

    #[test]
    fn the_gaze_enable_request_is_the_one_the_spike_sent() {
        use crate::psvr2::protocol::{encode_control, report};
        let bytes = encode_control(report::SET_GAZE_STREAM, 1, &[]).unwrap();
        assert_eq!(bytes, [0x0C, 0, 1, 0, 0, 0, 0, 0]);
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
