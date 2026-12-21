//! What the headset says of its four tracking cameras: the lights it finds in each exposure
//! (interface 8, bulk `0x89`) and the cameras' factory calibration (interface 10, bulk `0x8B`).
//!
//! The places of the fields are from Monado merge request !2865 (BSL-1.0). Bytes whose meaning
//! nobody has shown stay bytes: [`Light::raw`] holds a light's whole record.
//!
//! Everything here comes from USB and is checked for length before it is read. The numbers
//! themselves are as sent: whoever uses a focal length or a rotation checks it.

use crate::psvr2::protocol::ParseError;

/// Cameras of one headset. In a [`LightReport`] they come in this order, seen by the wearer:
/// bottom left, bottom right, top left, top right.
pub const CAMERAS: usize = 4;

/// A light report always has room for 256 lights a camera, used or not.
pub const LIGHT_REPORT_SIZE: usize = LIGHT_HEADER + CAMERAS * CAMERA_LIGHTS;
const LIGHT_HEADER: usize = 64;
const LIGHT_SIZE: usize = 36;
/// A count, two unknown bytes, 256 lights and one byte of padding.
const CAMERA_LIGHTS: usize = 3 + 256 * LIGHT_SIZE + 1;

/// The lights of one exposure, as the headset found them.
#[derive(Debug, Clone, Copy)]
pub struct LightReport<'a>(&'a [u8]);

/// The box around one light. A unit is one pixel of a camera mode 4 picture, which is two pixels
/// of the size the calibration names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Light<'a> {
    pub left: u16,
    pub right: u16,
    pub top: u16,
    pub bottom: u16,
    pub raw: &'a [u8],
}

impl<'a> LightReport<'a> {
    pub fn parse(report: &'a [u8]) -> Result<LightReport<'a>, ParseError> {
        let got = report.len();
        if got < LIGHT_REPORT_SIZE {
            let need = LIGHT_REPORT_SIZE;
            return Err(ParseError::TooShort { need, got });
        }
        if got > LIGHT_REPORT_SIZE {
            let max = LIGHT_REPORT_SIZE;
            return Err(ParseError::TooLong { max, got });
        }
        if !report.starts_with(b"LD") {
            return Err(ParseError::BadSignature);
        }
        Ok(LightReport(report))
    }

    /// Microseconds on a clock of the headset's; it wraps.
    pub fn time_us(&self) -> u32 {
        u32_at(self.0, 8)
    }

    pub fn counter(&self) -> u32 {
        u32_at(self.0, 20)
    }

    /// How many lights `camera` saw; 0 for one that does not exist.
    pub fn count(&self, camera: usize) -> usize {
        self.camera(camera).map_or(0, |c| usize::from(c[0]))
    }

    pub fn lights(&self, camera: usize) -> impl Iterator<Item = Light<'a>> + use<'a> {
        let lights = self.camera(camera).map_or(&[][..], |c| &c[3..]);
        lights
            .chunks_exact(LIGHT_SIZE)
            .take(self.count(camera))
            .map(|raw| Light {
                left: u16_at(raw, 5),
                right: u16_at(raw, 7),
                top: u16_at(raw, 9),
                bottom: u16_at(raw, 11),
                raw,
            })
    }

    fn camera(&self, camera: usize) -> Option<&'a [u8]> {
        self.0[LIGHT_HEADER..]
            .chunks_exact(CAMERA_LIGHTS)
            .nth(camera)
    }
}

/// The kind of the entry that holds a [`CameraCalibration`]. Other kinds are not decoded; `0x0C`
/// is named as the motion sensor's calibration.
pub const CAMERA_CALIBRATION: u16 = 0x11;
const MESSAGE_HEADER: usize = 32;
const ENTRY_SIZE: usize = 12;

/// The entries in one transfer from the calibration endpoint, each a kind and its bytes. A
/// transfer holds several messages one after the other; the first broken one ends the walk, and
/// an entry that points outside its message is left out.
pub fn calibration_entries(transfer: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut rest = transfer;
    std::iter::from_fn(move || {
        if rest.len() < MESSAGE_HEADER || !rest.starts_with(b"VD") || u16_at(rest, 2) != 0x200 {
            return None;
        }
        let len = u32_at(rest, 4) as usize;
        if len < MESSAGE_HEADER || len > rest.len() {
            return None;
        }
        let (message, after) = rest.split_at(len);
        rest = after;
        Some(message)
    })
    .flat_map(|message| {
        message[MESSAGE_HEADER..]
            .chunks_exact(ENTRY_SIZE)
            .take(usize::from(u16_at(message, 8)))
            .filter_map(|entry| {
                let (size, offset) = (u32_at(entry, 4) as usize, u32_at(entry, 8) as usize);
                let bytes = message.get(offset..offset.checked_add(size)?)?;
                Some((u16_at(entry, 0), bytes))
            })
    })
}

/// One camera's lens, as the factory measured it.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraLens {
    pub id: u32,
    pub width: u16,
    pub height: u16,
    /// Row by row: focal lengths on the diagonal, the centre in the last column, in pixels.
    pub matrix: [[f32; 3]; 3],
    pub distortion: [f64; 20],
}

/// Where one camera sits beside another.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraLink {
    pub to: u8,
    pub from: u8,
    pub rotation: [[f32; 3]; 3],
    pub translation: [f32; 3],
}

/// The factory calibration of all cameras: the bytes of a [`CAMERA_CALIBRATION`] entry.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraCalibration {
    pub lenses: Vec<CameraLens>,
    pub links: Vec<CameraLink>,
}

const BLOCK_HEADER: usize = 24;
const LENS_SIZE: usize = 228;
const LINK_SIZE: usize = 52;

impl CameraCalibration {
    pub fn parse(block: &[u8]) -> Result<CameraCalibration, ParseError> {
        let holds = |need: usize| match block.len() {
            got if got < need => Err(ParseError::TooShort { need, got }),
            _ => Ok(()),
        };
        holds(BLOCK_HEADER)?;
        if !block.starts_with(b"SIE\x01") {
            return Err(ParseError::BadSignature);
        }
        holds(usize::from(u16_at(block, 4)))?;
        let links_at = BLOCK_HEADER + usize::from(block[15]) * LENS_SIZE;
        let end = links_at + usize::from(block[16]) * LINK_SIZE;
        holds(end)?;
        Ok(CameraCalibration {
            lenses: block[BLOCK_HEADER..links_at]
                .chunks_exact(LENS_SIZE)
                .map(|b| CameraLens {
                    id: u32_at(b, 0),
                    width: u16_at(b, 4),
                    height: u16_at(b, 6),
                    matrix: matrix_at(b, 8),
                    distortion: std::array::from_fn(|i| f64_at(b, 44 + i * 8)),
                })
                .collect(),
            links: block[links_at..end]
                .chunks_exact(LINK_SIZE)
                .map(|b| CameraLink {
                    to: b[0],
                    from: b[1],
                    rotation: matrix_at(b, 4),
                    translation: std::array::from_fn(|i| f32_at(b, 40 + i * 4)),
                })
                .collect(),
        })
    }
}

fn matrix_at(b: &[u8], o: usize) -> [[f32; 3]; 3] {
    std::array::from_fn(|row| std::array::from_fn(|col| f32_at(b, o + (row * 3 + col) * 4)))
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_bits(u32_at(b, o))
}

fn f64_at(b: &[u8], o: usize) -> f64 {
    f64::from_bits(u64::from(u32_at(b, o)) | u64::from(u32_at(b, o + 4)) << 32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(b: &mut [u8], o: usize, bytes: &[u8]) {
        b[o..o + bytes.len()].copy_from_slice(bytes);
    }

    /// `counts` lights a camera; light `n` of camera `c` has its left edge at `100 * c + n`.
    fn lights(counts: [u8; CAMERAS]) -> Vec<u8> {
        let mut b = vec![0; 36_944];
        b[..2].copy_from_slice(b"LD");
        put(&mut b, 8, &123_456u32.to_le_bytes());
        put(&mut b, 20, &77u32.to_le_bytes());
        for (c, count) in counts.into_iter().enumerate() {
            let camera = 64 + c * 9220;
            b[camera] = count;
            for n in 0..usize::from(count) {
                let light = camera + 3 + n * 36;
                for (i, edge) in [100 * c + n, 500, 7, 9].into_iter().enumerate() {
                    put(&mut b, light + 5 + i * 2, &(edge as u16).to_le_bytes());
                }
                b[light + 35] = n as u8;
            }
        }
        b
    }

    #[test]
    fn each_camera_gives_its_own_lights() {
        let b = lights([2, 0, 17, 255]);
        let r = LightReport::parse(&b).unwrap();
        assert_eq!((r.time_us(), r.counter()), (123_456, 77));
        assert_eq!([0, 1, 2, 3, 4].map(|c| r.count(c)), [2, 0, 17, 255, 0]);
        for camera in 0..5 {
            assert_eq!(r.lights(camera).count(), r.count(camera));
        }
        let last = r.lights(3).last().unwrap();
        assert_eq!(
            (last.left, last.right, last.top, last.bottom),
            (554, 500, 7, 9)
        );
        assert_eq!((last.raw.len(), last.raw[35]), (36, 254));
    }

    #[test]
    fn a_light_report_of_another_size_or_kind_is_refused() {
        let mut b = lights([1; 4]);
        for cut in [0, 1, 2, 63, 64, 9283, 36_943] {
            let short = ParseError::TooShort {
                need: 36_944,
                got: cut,
            };
            assert_eq!(LightReport::parse(&b[..cut]).err(), Some(short));
        }
        b.push(0);
        let long = ParseError::TooLong {
            max: 36_944,
            got: 36_945,
        };
        assert_eq!(LightReport::parse(&b).err(), Some(long));
        b.pop();
        b[1] = b'E';
        assert_eq!(LightReport::parse(&b).err(), Some(ParseError::BadSignature));
    }

    /// A message with these entries, its length a multiple of 512.
    fn message(entries: &[(u16, &[u8])]) -> Vec<u8> {
        let mut b = vec![0; 32 + entries.len() * 12];
        b[..4].copy_from_slice(b"VD\x00\x02");
        b[8] = entries.len() as u8;
        for (i, (kind, bytes)) in entries.iter().enumerate() {
            let offset = b.len() as u32;
            put(&mut b, 32 + i * 12, &kind.to_le_bytes());
            put(&mut b, 36 + i * 12, &(bytes.len() as u32).to_le_bytes());
            put(&mut b, 40 + i * 12, &offset.to_le_bytes());
            b.extend_from_slice(bytes);
        }
        b.resize(b.len().next_multiple_of(512), 0);
        let len = b.len() as u32;
        put(&mut b, 4, &len.to_le_bytes());
        b
    }

    /// Two lenses and one link in a block of 2,048 bytes, as the headset sends it.
    fn block() -> Vec<u8> {
        let mut b = vec![0; 2048];
        b[..6].copy_from_slice(b"SIE\x01\x00\x08");
        b[15] = 2;
        b[16] = 1;
        for (id, at) in [(0u32, 24), (1, 252)] {
            put(&mut b, at, &id.to_le_bytes());
            put(&mut b, at + 4, &1016u16.to_le_bytes());
            put(&mut b, at + 6, &1000u16.to_le_bytes());
            put(&mut b, at + 8, &401.5f32.to_le_bytes());
            put(&mut b, at + 16, &508.25f32.to_le_bytes());
            put(&mut b, at + 44, &0.125f64.to_le_bytes());
            put(&mut b, at + 44 + 19 * 8, &(-2.5f64).to_le_bytes());
        }
        b[480] = 1;
        put(&mut b, 484, &1f32.to_le_bytes());
        put(&mut b, 480 + 48, &0.09f32.to_le_bytes());
        b
    }

    #[test]
    fn the_calibration_is_found_among_the_entries() {
        let block = block();
        let mut transfer = message(&[(0x0C, b"imu"), (CAMERA_CALIBRATION, &block)]);
        transfer.extend(message(&[(0x12, &[9])]));
        let entries: Vec<_> = calibration_entries(&transfer).collect();
        let kinds: Vec<u16> = entries.iter().map(|e| e.0).collect();
        assert_eq!(kinds, [0x0C, CAMERA_CALIBRATION, 0x12]);
        assert_eq!((entries[0].1, entries[2].1), (&b"imu"[..], &[9][..]));

        let c = CameraCalibration::parse(entries[1].1).unwrap();
        assert_eq!((c.lenses.len(), c.links.len()), (2, 1));
        let lens = &c.lenses[1];
        assert_eq!((lens.id, lens.width, lens.height), (1, 1016, 1000));
        assert_eq!((lens.matrix[0][0], lens.matrix[0][2]), (401.5, 508.25));
        assert_eq!((lens.distortion[0], lens.distortion[19]), (0.125, -2.5));
        let link = &c.links[0];
        assert_eq!((link.to, link.from), (1, 0));
        assert_eq!((link.rotation[0][0], link.translation[2]), (1.0, 0.09));
    }

    #[test]
    fn a_calibration_with_counts_past_its_end_is_refused() {
        let whole = block();
        for (lenses, links) in [(9, 0), (8, 5), (255, 0), (0, 255), (255, 255)] {
            let mut b = whole.clone();
            (b[15], b[16]) = (lenses, links);
            let refused = CameraCalibration::parse(&b);
            assert!(matches!(refused, Err(ParseError::TooShort { .. })));
        }
        for cut in 0..whole.len() {
            assert!(CameraCalibration::parse(&whole[..cut]).is_err(), "{cut}");
        }
        let mut b = whole;
        b[3] = 2;
        assert_eq!(CameraCalibration::parse(&b), Err(ParseError::BadSignature));
    }

    #[test]
    fn a_broken_message_ends_the_walk_and_a_broken_entry_is_left_out() {
        let whole = message(&[(1, b"one"), (2, b"two")]);
        let kinds = |b: &[u8]| calibration_entries(b).map(|e| e.0).collect::<Vec<_>>();
        assert_eq!(kinds(&whole), [1, 2]);
        for cut in 0..whole.len() {
            assert!(kinds(&whole[..cut]).is_empty(), "{cut}");
        }
        let with = |at: usize, bytes: &[u8]| {
            let mut b = whole.clone();
            put(&mut b, at, bytes);
            kinds(&b)
        };
        assert!(with(0, b"LD").is_empty());
        assert!(with(2, &[0, 3]).is_empty());
        for len in [0u32, 31, 513, u32::MAX] {
            assert!(with(4, &len.to_le_bytes()).is_empty(), "{len}");
        }
        // More entries than the message has room for: each one that is there is checked.
        assert!(with(8, &[0xFF, 0xFF]).starts_with(&[1, 2]));
        for (size, offset) in [(u32::MAX, 56u32), (513, 0), (4, 509), (1, u32::MAX)] {
            let broken = [size.to_le_bytes(), offset.to_le_bytes()].concat();
            assert_eq!(with(36, &broken), [2], "{size} {offset}");
        }
    }

    /// No bytes make the readers panic.
    #[test]
    fn noise_is_survived() {
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        };
        for round in 0..2000 {
            let mut b: Vec<u8> = (0..36_944 >> (round % 8)).map(|_| noise()).collect();
            let magic: &[u8] = [&b"LD"[..], b"VD\x00\x02", b"SIE\x01"][round % 3];
            put(&mut b, 0, magic);
            if round % 2 == 0 {
                // A length that fits, so that the noise behind it is read.
                put(&mut b, 4, &512u32.to_le_bytes());
            }
            if let Ok(r) = LightReport::parse(&b) {
                (0..CAMERAS).for_each(|c| assert_eq!(r.lights(c).count(), r.count(c)));
            }
            calibration_entries(&b).for_each(|(_, e)| drop(CameraCalibration::parse(e)));
            let _ = CameraCalibration::parse(&b);
        }
    }
}
