// Copied from Halliday (https://github.com/ThiagoTelho/halliday) at commit 328ce69,
// core/halliday-core/src/psvr2/protocol.rs. MIT licence, Copyright (c) 2026 Thiago Telho: LICENSE beside
// this file.
// Halliday took the PS VR2 layouts and frame conventions from Monado's psvr2 driver (BSL-1.0,
// LICENSE-MONADO) and the prediction scheme from GAV PSVR2 Player (MIT, LICENSE-GAV).
// Changed here: control requests, firmware info and distortion calibration removed, with their
// tests and `ParseError::TooLong`: this crate sends nothing to the headset.

//! PS VR2 USB protocol: endpoint map, packet layouts and parsers.
//!
//! Ported from Monado's `psvr2` driver (`psvr2_protocol.h`, `psvr2.c`; BSL-1.0, authors Jan Schmidt,
//! Joel Valenciano, Beyley Cardellio) and cross-checked against GAV PSVR2 Player's `cpsvr2.c` (MIT),
//! which runs this protocol on macOS. See THIRD-PARTY.md.
//!
//! Everything here is pure parsing: no I/O, so it is unit tested without a headset. All multi-byte
//! fields are little-endian.

use thiserror::Error;

// --- Interfaces and endpoints -------------------------------------------------------------------

/// Headset-computed SLAM pose stream (bulk IN).
pub const SLAM_INTERFACE: u8 = 3;
pub const SLAM_ENDPOINT: u8 = 0x83;

/// Eye-gaze stream (bulk IN). Not used yet.
pub const GAZE_INTERFACE: u8 = 5;
pub const GAZE_ENDPOINT: u8 = 0x85;

/// Camera stream (bulk IN). Not used yet.
pub const CAMERA_INTERFACE: u8 = 6;
pub const CAMERA_ENDPOINT: u8 = 0x87;

/// Status + IMU stream (interrupt IN). Only exists in alternate setting 1, and only on a
/// high-speed-or-better link: at full speed (USB 2 hub or cable) alt setting 1 is missing.
pub const STATUS_INTERFACE: u8 = 7;
pub const STATUS_ALT_SETTING: u8 = 1;
pub const STATUS_ENDPOINT: u8 = 0x88;

/// Buffer size for a single SLAM or status read.
pub const READ_BUFFER_SIZE: usize = 1024;

// --- Errors -------------------------------------------------------------------------------------

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ParseError {
    #[error("packet too short: need {need} bytes, got {got}")]
    TooShort { need: usize, got: usize },
    #[error("bad packet signature")]
    BadSignature,
}

fn need(buf: &[u8], n: usize) -> Result<(), ParseError> {
    if buf.len() < n {
        Err(ParseError::TooShort {
            need: n,
            got: buf.len(),
        })
    } else {
        Ok(())
    }
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn i16_at(b: &[u8], o: usize) -> i16 {
    i16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_bits(u32_at(b, o))
}

// --- Math types ---------------------------------------------------------------------------------

pub use crate::math::Quat;

// --- Status + IMU stream ------------------------------------------------------------------------

/// Status header at the start of every status-stream packet.
pub const STATUS_HEADER_SIZE: usize = 32;
/// One IMU record following the status header.
pub const IMU_RECORD_SIZE: usize = 24;

/// Gyro full scale: ±2000 °/s.
pub const GYRO_SCALE_DEG_S: f32 = 2000.0 / 32767.0;
/// Accelerometer full scale: ±4 g.
pub const ACCEL_SCALE_M_S2: f32 = 4.0 * 9.80665 / 32767.0;
/// IMU sample rate.
pub const IMU_RATE_HZ: f32 = 2000.0;

/// A status-stream packet: headset state plus a batch of IMU samples.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusReport {
    /// DisplayPort receiver status (0 = not ready).
    pub dprx_status: u8,
    /// Proximity sensor: the headset is being worn.
    pub worn: bool,
    /// Fn button on the underside of the visor.
    pub function_button: bool,
    /// IPD dial, 59..=72 mm.
    pub ipd_mm: u8,
    pub imu: Vec<ImuRecord>,
}

/// One raw IMU record, in the headset's own axes.
///
/// Samples are nominally 2000 Hz but USB reports can regroup them. Bit 0 of `status` marks the
/// early half-cycle; when clear, the sample is 500 us later than its `vts_us` label. Common early/
/// late pairs share VTS, but consecutive late samples can have different VTS labels: do not infer
/// phase from packet size or equality with the previous record. `imu_ts_us` is a separate precise
/// wrapping 16-bit clock; its long-run rate must not be assumed identical to SLAM's VTS domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImuRecord {
    /// Timestamp on the VTS timeline, shared with SLAM poses.
    pub vts_us: u32,
    pub accel: [i16; 3],
    pub gyro: [i16; 3],
    /// Display frame and line counters: where scanout was when the sample was taken.
    pub dp_frame_count: u16,
    pub dp_line_count: u16,
    /// Wrapping 16-bit microsecond IMU clock.
    pub imu_ts_us: u16,
    pub status: u16,
}

impl ImuRecord {
    fn parse(b: &[u8]) -> ImuRecord {
        ImuRecord {
            vts_us: u32_at(b, 0),
            accel: [i16_at(b, 4), i16_at(b, 6), i16_at(b, 8)],
            gyro: [i16_at(b, 10), i16_at(b, 12), i16_at(b, 14)],
            dp_frame_count: u16_at(b, 16),
            dp_line_count: u16_at(b, 18),
            imu_ts_us: u16_at(b, 20),
            status: u16_at(b, 22),
        }
    }

    /// Angular velocity in rad/s, in tracking axes (x right, y up, -z forward), as Monado maps it.
    pub fn gyro_rad_s(&self) -> [f32; 3] {
        let s = GYRO_SCALE_DEG_S.to_radians();
        [
            -(self.gyro[1] as f32) * s,
            (self.gyro[2] as f32) * s,
            -(self.gyro[0] as f32) * s,
        ]
    }

    /// Acceleration in m/s², in tracking axes, as Monado maps it.
    pub fn accel_m_s2(&self) -> [f32; 3] {
        let s = ACCEL_SCALE_M_S2;
        [
            -(self.accel[1] as f32) * s,
            (self.accel[2] as f32) * s,
            -(self.accel[0] as f32) * s,
        ]
    }
}

impl StatusReport {
    pub fn parse(buf: &[u8]) -> Result<StatusReport, ParseError> {
        need(buf, STATUS_HEADER_SIZE)?;
        let imu = buf[STATUS_HEADER_SIZE..]
            .chunks_exact(IMU_RECORD_SIZE)
            .map(ImuRecord::parse)
            .collect();
        Ok(StatusReport {
            dprx_status: buf[0],
            worn: buf[1] != 0,
            function_button: buf[2] != 0,
            ipd_mm: buf[5],
            imu,
        })
    }
}

// --- SLAM stream --------------------------------------------------------------------------------

/// Size of one SLAM record.
pub const SLAM_RECORD_SIZE: usize = 512;

/// A pose computed by the headset's own SLAM tracker (~60 Hz), in the headset's raw axes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlamRecord {
    /// Timestamp on the VTS timeline, shared with the IMU.
    pub vts_us: u32,
    /// Usually 3; other values are not understood yet.
    pub unknown1: u32,
    /// Raw position in meters.
    pub position: [f32; 3],
    /// Raw orientation as sent (w, x, y, z order on the wire).
    pub orientation: Quat,
}

impl SlamRecord {
    pub fn parse(buf: &[u8]) -> Result<SlamRecord, ParseError> {
        need(buf, SLAM_RECORD_SIZE)?;
        // "SLP" then a version byte (1) on firmware 07000102, on a real headset;
        // "SLA" was a guess from before it. Monado checks no signature.
        if &buf[0..3] != b"SLP" && &buf[0..3] != b"SLA" {
            return Err(ParseError::BadSignature);
        }
        Ok(SlamRecord {
            vts_us: u32_at(buf, 8),
            unknown1: u32_at(buf, 12),
            position: [f32_at(buf, 16), f32_at(buf, 20), f32_at(buf, 24)],
            orientation: Quat {
                w: f32_at(buf, 28),
                x: f32_at(buf, 32),
                y: f32_at(buf, 36),
                z: f32_at(buf, 40),
            },
        })
    }

    /// Position in tracking axes (x right, y up, -z forward), as Monado maps it.
    pub fn tracking_position(&self) -> [f32; 3] {
        let p = self.position;
        [p[2], p[1], -p[0]]
    }

    /// Orientation in tracking axes, as Monado maps it. Monado then applies a fixed 90° roll
    /// correction about z; that belongs to the tracker, not here.
    pub fn tracking_orientation(&self) -> Quat {
        let q = self.orientation;
        Quat {
            w: q.w,
            x: -q.y,
            y: -q.x,
            z: q.z,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn imu_bytes(vts: u32, accel: [i16; 3], gyro: [i16; 3], ts: u16) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&vts.to_le_bytes());
        for v in accel.iter().chain(gyro.iter()) {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&7u16.to_le_bytes()); // dp_frame_cnt
        b.extend_from_slice(&1234u16.to_le_bytes()); // dp_line_cnt
        b.extend_from_slice(&ts.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(b.len(), IMU_RECORD_SIZE);
        b
    }

    #[test]
    fn status_report_with_two_imu_samples() {
        let mut buf = vec![0u8; STATUS_HEADER_SIZE];
        buf[0] = 2; // dprx ready
        buf[1] = 1; // worn
        buf[2] = 0; // fn released
        buf[5] = 64; // ipd
        buf.extend(imu_bytes(1000, [0, 8192, 0], [32767, 0, -32767], 500));
        buf.extend(imu_bytes(1000, [1, 2, 3], [4, 5, 6], 1000));

        let r = StatusReport::parse(&buf).unwrap();
        assert_eq!(r.dprx_status, 2);
        assert!(r.worn);
        assert!(!r.function_button);
        assert_eq!(r.ipd_mm, 64);
        assert_eq!(r.imu.len(), 2);
        assert_eq!(r.imu[0].vts_us, 1000);
        assert_eq!(r.imu[0].dp_line_count, 1234);
        assert_eq!(r.imu[1].imu_ts_us, 1000);
        assert_eq!(r.imu[1].gyro, [4, 5, 6]);

        // Full-scale gyro on raw x maps to -z at 2000 deg/s; raw z maps to +y.
        let g = r.imu[0].gyro_rad_s();
        assert!((g[2] + 2000f32.to_radians()).abs() < 1e-3);
        assert!((g[1] + 2000f32.to_radians()).abs() < 1e-3);
        assert_eq!(g[0], 0.0);
        // 8192 on raw y is 1 g, mapped to -x.
        let a = r.imu[0].accel_m_s2();
        assert!((a[0] + 9.80665).abs() < 1e-2);
    }

    #[test]
    fn status_report_ignores_partial_trailing_record() {
        let mut buf = vec![0u8; STATUS_HEADER_SIZE];
        buf.extend(imu_bytes(1, [0; 3], [0; 3], 0));
        buf.extend_from_slice(&[0u8; 10]);
        assert_eq!(StatusReport::parse(&buf).unwrap().imu.len(), 1);
    }

    #[test]
    fn status_report_too_short() {
        assert_eq!(
            StatusReport::parse(&[0u8; 10]),
            Err(ParseError::TooShort {
                need: STATUS_HEADER_SIZE,
                got: 10
            })
        );
    }

    fn slam_bytes(vts: u32, pos: [f32; 3], q: [f32; 4]) -> Vec<u8> {
        let mut b = vec![0u8; SLAM_RECORD_SIZE];
        b[0..4].copy_from_slice(b"SLP\x01");
        b[3] = 1;
        b[4..8].copy_from_slice(&512u32.to_le_bytes());
        b[8..12].copy_from_slice(&vts.to_le_bytes());
        b[12..16].copy_from_slice(&3u32.to_le_bytes());
        for (i, v) in pos.iter().chain(q.iter()).enumerate() {
            b[16 + i * 4..20 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    #[test]
    fn slam_record_parses_and_maps_axes() {
        let buf = slam_bytes(42_000, [1.0, 2.0, 3.0], [0.5, 0.1, 0.2, 0.3]);
        let s = SlamRecord::parse(&buf).unwrap();
        assert_eq!(s.vts_us, 42_000);
        assert_eq!(s.unknown1, 3);
        assert_eq!(s.position, [1.0, 2.0, 3.0]);
        assert_eq!(
            s.orientation,
            Quat {
                w: 0.5,
                x: 0.1,
                y: 0.2,
                z: 0.3
            }
        );
        assert_eq!(s.tracking_position(), [3.0, 2.0, -1.0]);
        // Same remap as GAV's `mapped` quaternion: {q0, -q2, -q1, q3}.
        assert_eq!(
            s.tracking_orientation(),
            Quat {
                w: 0.5,
                x: -0.2,
                y: -0.1,
                z: 0.3
            }
        );
    }

    #[test]
    fn slam_record_rejects_bad_signature_and_short_packets() {
        let mut buf = slam_bytes(0, [0.0; 3], [1.0, 0.0, 0.0, 0.0]);
        buf[0] = b'X';
        assert_eq!(SlamRecord::parse(&buf), Err(ParseError::BadSignature));
        assert!(matches!(
            SlamRecord::parse(&buf[..100]),
            Err(ParseError::TooShort { .. })
        ));
    }
}
