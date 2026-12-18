//! The crate against packets captured from a PS VR2 lying still on a desk, nobody wearing it.
//! `fixtures/still-desk.hallrec`: 2.4 s of pose and motion reports and 0.25 s of gaze reports.

use pf_psvr2::math::{Quat, Vec3};
use pf_psvr2::psvr2::protocol::{ParseError, SlamRecord, StatusReport, GYRO_SCALE_DEG_S};
use pf_psvr2::recording::{Reader, Record, Stream};
use pf_psvr2::tracking::head::SLAM_CORRECTION;
use pf_psvr2::tracking::replay;
use pf_psvr2::{parse_gaze, Headset, PredictedPose, Refused};

const STILL: &[u8] = include_bytes!("fixtures/still-desk.hallrec");
const MS: i64 = 1_000_000;

fn records(bytes: &[u8]) -> Vec<Record> {
    Reader::new(bytes)
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn of(records: &[Record], stream: Stream) -> Vec<&Record> {
    records.iter().filter(|r| r.stream == stream).collect()
}

/// Feeds every pose and motion report in arrival order; all of them must be taken.
fn feed(headset: &Headset, records: &[Record]) {
    for r in records {
        let t = r.t_ns as i64;
        match r.stream {
            Stream::Slam => headset.feed_pose(&r.data, t).unwrap(),
            Stream::Status => drop(headset.feed_motion(&r.data, t).unwrap()),
            _ => {}
        }
    }
}

fn distance_mm(a: Vec3, b: Vec3) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt() * 1000.0
}

fn degrees(a: Quat, b: Quat) -> f32 {
    let d = a.conjugate() * b;
    let v = (d.x * d.x + d.y * d.y + d.z * d.z).sqrt();
    (2.0 * v.atan2(d.w.abs())).to_degrees()
}

/// Over a still capture, asked at every report's arrival from half a second after the first pose: the
/// largest turn from the first answer (degrees), the position's standard deviation and largest
/// distance from its mean (mm), the answers, and the reports refused.
fn stillness(records: &[Record]) -> (f32, f32, f32, usize, usize) {
    let headset = Headset::new();
    let first = records.iter().find(|r| r.stream == Stream::Slam).unwrap();
    let start = first.t_ns as i64 + 500 * MS;
    let mut poses: Vec<PredictedPose> = Vec::new();
    let mut refused = 0;
    for r in records {
        let t = r.t_ns as i64;
        let taken = match r.stream {
            Stream::Slam => headset.feed_pose(&r.data, t).is_ok(),
            Stream::Status => headset.feed_motion(&r.data, t).is_ok(),
            _ => continue,
        };
        refused += usize::from(!taken);
        if t >= start {
            poses.push(headset.pose_at(t).unwrap());
        }
    }
    assert!(poses.iter().all(|p| p.predicted));
    let drift = poses
        .iter()
        .map(|p| degrees(poses[0].orientation, p.orientation))
        .fold(0.0, f32::max);
    // In f64: thousands of f32 positions some metres from the origin lose millimetres in a sum.
    let n = poses.len() as f64;
    let mean = [0, 1, 2].map(|i| poses.iter().map(|p| f64::from(p.position[i])).sum::<f64>() / n);
    let d: Vec<f32> = poses
        .iter()
        .map(|p| distance_mm(p.position, mean.map(|m| m as f32)))
        .collect();
    let sd = (d.iter().map(|&x| f64::from(x * x)).sum::<f64>() / n).sqrt() as f32;
    let worst = d.iter().copied().fold(0.0, f32::max);
    (drift, sd, worst, poses.len(), refused)
}

#[test]
fn parsers_read_the_captured_packets() {
    let all = records(STILL);
    let poses = of(&all, Stream::Slam);
    assert_eq!(poses.len(), 144);
    let mut last = None;
    for r in &poses {
        assert_eq!(&r.data[0..4], b"SLP\x01");
        let s = SlamRecord::parse(&r.data).unwrap();
        assert_eq!(s.unknown1, 3);
        let q = s.orientation;
        assert!((q.dot(q) - 1.0).abs() < 1e-4);
        if let Some(prev) = last {
            // 60 poses a second on the headset's clock.
            assert!((16_600..16_800).contains(&(s.vts_us - prev)));
        }
        last = Some(s.vts_us);
    }

    let motion = of(&all, Stream::Status);
    assert_eq!(motion.len(), 1200);
    let mut samples = 0;
    for r in &motion {
        let s = StatusReport::parse(&r.data).unwrap();
        assert_eq!(
            (s.dprx_status, s.worn, s.function_button),
            (1, false, false)
        );
        assert_eq!(s.ipd_mm, 59);
        samples += s.imu.len();
        for rec in &s.imu {
            let a = rec.accel_m_s2();
            let g = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
            assert!((9.3..10.3).contains(&g), "{g} m/s²");
            // At rest: what is left is the gyro's own offset, about 1.6 °/s on one axis.
            assert!(rec.gyro.iter().all(|&c| c.abs() < 40), "{:?}", rec.gyro);
        }
    }
    // 2,000 samples a second.
    assert_eq!(samples, 4808);

    let gaze = of(&all, Stream::Gaze);
    assert_eq!(gaze.len(), 30);
    for r in gaze {
        let g = parse_gaze(&r.data).unwrap();
        assert!(!g.valid);
        assert_eq!(g.left.direction, None);
        assert_eq!(g.right.direction, None);
    }
}

#[test]
fn a_still_headset_holds_its_pose() {
    let (drift, sd, worst, n, refused) = stillness(&records(STILL));
    println!("{n} answers: drift {drift:.4}°, position sd {sd:.3} mm, worst {worst:.3} mm");
    assert_eq!(refused, 0);
    assert!(drift < 0.05, "drift {drift}°");
    // The headset's own pose wanders this much at rest: 0.75 mm standard deviation over 60 s.
    assert!(sd < 1.0 && worst < 2.5, "sd {sd} mm, worst {worst} mm");
}

#[test]
fn twenty_ms_ahead_of_a_still_headset_stays_put() {
    let all = records(STILL);
    let headset = Headset::new();
    feed(&headset, &all);
    let last = all.iter().map(|r| r.t_ns as i64).max().unwrap();
    let now = headset.pose_at(last).unwrap();
    let ahead = headset.pose_at(last + 20 * MS).unwrap();
    let (turn, moved) = (
        degrees(now.orientation, ahead.orientation),
        distance_mm(now.position, ahead.position),
    );
    println!("20 ms ahead: {turn:.4}°, {moved:.3} mm");
    // The gyro's resting offset, 1.8 °/s here, is carried ahead too: 0.036° in 20 ms at most.
    assert!(turn < 0.04 && moved < 0.1, "{turn}° {moved} mm");
    assert_eq!(now.tracking_generation, ahead.tracking_generation);
}

/// Raw pose report for a tracking-axes orientation and position (inverse of the parser's map).
fn pose_report(vts_us: u32, q: Quat, p: Vec3) -> Vec<u8> {
    let mut b = vec![0u8; 512];
    b[0..4].copy_from_slice(b"SLP\x01");
    b[8..12].copy_from_slice(&vts_us.to_le_bytes());
    b[12..16].copy_from_slice(&3u32.to_le_bytes());
    let raw = [-p[2], p[1], p[0], q.w, -q.y, -q.x, q.z];
    for (i, v) in raw.iter().enumerate() {
        b[16 + i * 4..20 + i * 4].copy_from_slice(&v.to_le_bytes());
    }
    b
}

/// Raw motion report: four samples 500 µs apart from `vts_us`, at rest under gravity.
fn motion_report(vts_us: u32, gyro: [i16; 3]) -> Vec<u8> {
    let mut b = vec![0u8; 32];
    for k in 0..4u32 {
        let early = k % 2 == 0;
        let mut rec = [0u8; 24];
        rec[0..4].copy_from_slice(&(vts_us + (k / 2) * 1000).to_le_bytes());
        rec[8..10].copy_from_slice(&8192i16.to_le_bytes());
        for (i, g) in gyro.iter().enumerate() {
            rec[10 + i * 2..12 + i * 2].copy_from_slice(&g.to_le_bytes());
        }
        rec[22..24].copy_from_slice(&u16::from(early).to_le_bytes());
        b.extend(rec);
    }
    b
}

#[test]
fn a_constant_turn_is_predicted_forward() {
    // 1.5 rad/s about a tilted axis of the head, from a tilted start.
    let axis = {
        let a = [0.3f32, 1.0, -0.2];
        let n = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
        a.map(|x| x / n)
    };
    let s = GYRO_SCALE_DEG_S.to_radians();
    let counts = [-axis[2], -axis[0], axis[1]].map(|v| (v * 1.5 / s).round() as i16);
    // The rate the headset reports after rounding to whole counts.
    let w = [
        -(counts[1] as f32) * s,
        counts[2] as f32 * s,
        -(counts[0] as f32) * s,
    ];
    let q0 = Quat::from_axis_angle([1.0, 0.0, 0.0], 0.4);
    let at = |us: i64| q0 * Quat::from_rotation_vector(w.map(|x| x * us as f32 * 1e-6));
    let offset = 5_000 * MS;
    let headset = Headset::new();
    let mut next_pose = 1i64;
    let mut last_arrival = 0;
    for packet in 0..300i64 {
        let vts = packet * 2000;
        // A packet arrives 1 ms after its last sample; a pose 21 ms after its moment.
        let arrival = (vts + 1500 + 1000) * 1000 + offset;
        headset
            .feed_motion(&motion_report(vts as u32, counts), arrival)
            .unwrap();
        while next_pose * 16_667 + 21_000 <= vts + 2500 {
            let us = next_pose * 16_667;
            let report = pose_report(us as u32, at(us), [0.0, 1.6, 0.0]);
            headset
                .feed_pose(&report, (us + 21_000) * 1000 + offset)
                .unwrap();
            next_pose += 1;
        }
        last_arrival = arrival;
    }
    let target = last_arrival + 20 * MS;
    let got = headset.pose_at(target).unwrap();
    let us = (target - offset) / 1000;
    let want = SLAM_CORRECTION * at(us);
    let error = degrees(got.orientation, want);
    let held = headset.pose_at(last_arrival).unwrap();
    println!(
        "20 ms ahead at 86 °/s: {error:.3}° off (held: {:.3}°)",
        degrees(held.orientation, want)
    );
    // The clock estimate is off by the 1 ms transport delay: 0.09° at this rate.
    assert!(error < 0.15, "{error}°");
    let w_world = want.rotate(w);
    for (got_w, want_w) in got.angular_velocity.iter().zip(w_world) {
        assert!((got_w - want_w).abs() < 0.01, "{got:?}");
    }
    assert!(got.predicted && got.angular_velocity_known);
}

#[test]
fn bad_reports_are_refused_without_a_panic() {
    let all = records(STILL);
    let headset = Headset::new();
    feed(&headset, &all);
    let last = all.iter().map(|r| r.t_ns as i64).max().unwrap();
    let before = headset.pose_at(last);
    let pose = &of(&all, Stream::Slam)[10].data;
    let motion = &of(&all, Stream::Status)[10].data;
    let gaze = &of(&all, Stream::Gaze)[0].data;

    assert_eq!(headset.feed_pose(pose, last), Err(Refused::OutOfOrder));
    assert_eq!(
        headset.feed_motion(motion, last).unwrap_err(),
        Refused::OutOfOrder
    );
    assert!(matches!(
        headset.feed_pose(&pose[..100], last),
        Err(Refused::Parse(ParseError::TooShort { .. }))
    ));
    assert_eq!(
        headset
            .feed_motion(&motion[..motion.len() - 10], last)
            .unwrap_err(),
        Refused::Truncated
    );
    let mut nan = pose.clone();
    nan[28..32].copy_from_slice(&f32::NAN.to_le_bytes());
    assert_eq!(headset.feed_pose(&nan, last), Err(Refused::BadPose));
    assert_eq!(headset.pose_at(last), before);

    // Every cut of a real packet, and noise of every length: refused or taken, never a panic.
    let mut seed = 1u64;
    for len in 0..600 {
        let noise: Vec<u8> = (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                (seed >> 56) as u8
            })
            .collect();
        for bytes in [&pose[..len.min(pose.len())], &noise[..]] {
            let _ = headset.feed_pose(bytes, last);
            let _ = headset.feed_motion(bytes, last);
            let _ = parse_gaze(bytes);
        }
        let _ = headset.feed_motion(&motion[..len.min(motion.len())], last);
        let _ = parse_gaze(&gaze[..len.min(gaze.len())]);
    }
    let _ = headset.pose_at(last);
}

#[test]
fn a_pose_left_over_from_before_the_motion_stream_is_refused() {
    let all = records(STILL);
    let headset = Headset::new();
    let mut newest = 0;
    for r in of(&all, Stream::Status) {
        let s = headset.feed_motion(&r.data, r.t_ns as i64).unwrap();
        newest = s.imu.last().unwrap().vts_us;
    }
    let q = Quat::IDENTITY;
    let old = pose_report(newest - 1_000_000, q, [0.0; 3]);
    assert_eq!(headset.feed_pose(&old, 0), Err(Refused::Stale));
    let fresh = pose_report(newest - 21_000, q, [0.0; 3]);
    assert_eq!(headset.feed_pose(&fresh, 0), Ok(()));
}

/// The same measurements over a longer capture: `PF_PSVR2_CAPTURE=<file.hallrec>`.
#[test]
#[ignore = "needs a capture from a headset"]
fn measure_a_capture() {
    let path = std::env::var("PF_PSVR2_CAPTURE").expect("PF_PSVR2_CAPTURE");
    let bytes = std::fs::read(path).unwrap();
    let all = records(&bytes);
    let (drift, sd, worst, n, refused) = stillness(&all);
    println!(
        "{n} answers, {refused} refused: drift {drift:.4}°, sd {sd:.3} mm, worst {worst:.3} mm"
    );
    let e = replay::evaluate(Reader::new(&bytes[..]).unwrap()).unwrap();
    println!("{e:?}");
    let config = pf_psvr2::tracking::TrackerConfig::default();
    let h = replay::evaluate_horizon(Reader::new(&bytes[..]).unwrap(), config, 20 * MS, 20 * MS);
    println!("{:?}", h.unwrap());
}
