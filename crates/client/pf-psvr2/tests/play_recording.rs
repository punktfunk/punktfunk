//! The file the Mac app writes during a VR stream. `VrRecordingTests.swift` has the app write
//! `fixtures/play-made-up.hallrec` byte for byte from made-up reports; this side has the crate's
//! own writer do the same, then reads it.

use pf_psvr2::recording::{Reader, Record, Stream, Writer};
use pf_psvr2::sense::{crc32, InputReport};
use pf_psvr2::summary::Summary;
use pf_psvr2::Side;

const FILE: &[u8] = include_bytes!("fixtures/play-made-up.hallrec");
const MS: u64 = 1_000_000;

/// A report with the byte `3 * i + 1` at each place `i` the app keeps, and 0 elsewhere.
fn kept(id: u8, len: usize, places: impl IntoIterator<Item = usize>) -> Vec<u8> {
    let mut b = vec![0; len];
    b[0] = id;
    places.into_iter().for_each(|i| b[i] = (i * 3 + 1) as u8);
    b
}

/// A controller's report: number, motion and its clock, then charge, plug and the controller's
/// clock. The stick rests.
fn blanked(id: u8, len: usize, common: usize) -> Vec<u8> {
    let places = [11..31, 41..43, 47..51].into_iter().flatten();
    let mut b = kept(id, len, places.map(|i| common + i));
    (b[common], b[common + 1]) = (128, 128);
    if common == 2 {
        let crc = crc32(&[0xA1], &b[..74]).to_le_bytes();
        b[74..].copy_from_slice(&crc);
    }
    b
}

fn body(floats: [f32; 13], tracking: u8) -> Vec<u8> {
    let mut b = floats.map(f32::to_le_bytes).concat();
    b.extend([tracking, 0, 0, 0]);
    b
}

fn shown() -> Vec<u8> {
    let left = [
        -0.25, 1.5, -0.5, 1.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.25, 0.0,
    ];
    let right = [
        0.25, 1.25, -0.5, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
    ];
    let mut b = [46 * MS, 2 | 4 | 16 | 32].map(u64::to_le_bytes).concat();
    b.extend(body(left, 1));
    b.extend(body(right, 2));
    b
}

#[test]
fn the_crate_and_the_app_write_the_same_file() {
    let records: [(Stream, u64, Vec<u8>); 14] = [
        (Stream::Note, 0, b"uptime_ns=5000000000000".to_vec()),
        (Stream::Note, 1, b"vr cameras on, for the hands".to_vec()),
        (Stream::Status, 2, vec![1, 2, 3, 4]),
        (Stream::Slam, 3, vec![5, 6]),
        (Stream::Lights, 4, vec![7, 8, 9]),
        (Stream::CameraCalibration, 5, vec![10]),
        (Stream::LeftIn, 6, blanked(0x31, 78, 2)),
        (Stream::RightIn, 7, blanked(0x01, 64, 1)),
        (Stream::RightIn, 8, vec![]),
        (Stream::RightIn, 9, vec![5, 0, 1]),
        (Stream::RightIn, 9, vec![5, 0x81, 2]),
        // The time a light command was made, and the light's settings.
        (Stream::LeftOut, 10, kept(0x31, 78, 18..37)),
        (Stream::Shown, 11, shown()),
        (
            Stream::Note,
            12,
            b"vr recording ended dropped=0 reason=end".to_vec(),
        ),
    ];
    let mut out = Writer::new(Vec::new(), 1_766_000_000_000_000_000).unwrap();
    for (stream, ms, data) in &records {
        out.write(*stream, ms * MS, data).unwrap();
    }
    assert_eq!(out.into_inner(), FILE);

    let read: Vec<Record> = Reader::new(FILE).unwrap().map(Result::unwrap).collect();
    let mut summary = Summary::default();
    read.iter().for_each(|r| summary.take(r));
    for (side, n) in [(Side::Left, 6), (Side::Right, 7)] {
        let r = InputReport::parse(side, &read[n].data).expect("a report the core takes");
        assert_eq!((r.stick, r.trigger, r.buttons), ([0.0; 2], 0.0, 0));
        assert_eq!((r.trigger_proximity, r.grip_proximity), (0.0, 0.0));
        assert!(r.sequence != 0 && r.gyro_raw != [0; 3] && r.device_ticks != 0);
    }
    let text = summary.to_string();
    for line in [
        "left hand shown 1 times: 100.0 % tracked, 0.0 % held, 0.0 % turn only",
        "right hand shown 1 times: 0.0 % tracked, 0.0 % held, 100.0 % turn only",
        "left controller: 0 missed, 0 refused, calibration not read",
        "right controller: 0 missed, 1 refused, calibration not read",
        "light commands to left: 1",
        "    0.01  vr recording ended dropped=0 reason=end",
    ] {
        assert!(text.contains(line), "{line} is not in\n{text}");
    }
}
