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
            Stream::Slam => drop(headset.feed_pose(&r.data, t).unwrap()),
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

/// A gaze report's stamp runs on the clock of the motion samples: it lies within 10 ms, about one
/// gaze report, of the newest sample that came before it.
#[test]
fn a_gaze_stamp_is_on_the_motion_samples_clock() {
    let mut newest = None;
    let mut gazes = 0;
    for r in records(STILL) {
        match r.stream {
            Stream::Status => {
                newest = StatusReport::parse(&r.data).unwrap().imu.last().copied();
            }
            Stream::Gaze => {
                let sample = newest.expect("a motion sample before each gaze").vts_us;
                let gaze = parse_gaze(&r.data).unwrap().timestamp_us;
                let apart_us = gaze.wrapping_sub(sample) as i32;
                assert!(apart_us.abs() < 10_000, "{apart_us} µs apart");
                gazes += 1;
            }
            _ => {}
        }
    }
    assert_eq!(gazes, 30);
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
    let poses = of(&all, Stream::Slam);
    let pose = &poses[poses.len() - 5].data;
    let motion = &of(&all, Stream::Status).last().unwrap().data;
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

/// What one synthetic report did: a pose or not, and whether it was taken.
type Fed = (bool, Result<(), Refused>);

/// Feeds `ms` of a still headset from `vts_us` on the headset's clock and `at_ns` on the host's:
/// motion every 2 ms, a pose every 16 ms, 21 ms old, the head level. `spoil` may change a time.
fn still(
    h: &Headset,
    vts_us: u32,
    at_ns: i64,
    ms: u32,
    spoil: impl Fn(bool, u32) -> u32,
) -> Vec<Fed> {
    still_at(h, vts_us, at_ns, ms, 1.6, spoil)
}

/// [`still`] with the tracker's point at a raw height of `raw_m`.
fn still_at(
    h: &Headset,
    vts_us: u32,
    at_ns: i64,
    ms: u32,
    raw_m: f32,
    spoil: impl Fn(bool, u32) -> u32,
) -> Vec<Fed> {
    let mut fed = Vec::new();
    for k in 0..ms / 2 {
        let vts = vts_us.wrapping_add(k * 2000);
        let at = at_ns + i64::from(k) * 2_000_000;
        let motion = motion_report(spoil(false, vts), [0; 3]);
        fed.push((false, h.feed_motion(&motion, at).map(|_| ())));
        if k % 8 == 0 {
            let pose = pose_report(
                spoil(true, vts.wrapping_sub(21_000)),
                SLAM_CORRECTION.conjugate(),
                [0.0, raw_m, 0.0],
            );
            fed.push((true, h.feed_pose(&pose, at).map(|_| ())));
        }
    }
    fed
}

fn refused(fed: &[Fed], pose: bool) -> Vec<&Refused> {
    fed.iter()
        .filter(|f| f.0 == pose)
        .filter_map(|f| f.1.as_ref().err())
        .collect()
}

const S: i64 = 1_000_000_000;

#[test]
fn a_clock_restart_recovers_within_three_reports() {
    // The first restart reads as a step far behind, the second as one far ahead (past 2^31 µs).
    for old_clock in [1_000_000_000u32, 3_000_000_000] {
        let h = Headset::new();
        assert!(refused(&still(&h, old_clock, S, 1000, |_, t| t), false).is_empty());
        let before = h.pose_at(2 * S).unwrap().tracking_generation;
        let fed = still(&h, 100_000, 2 * S, 1000, |_, t| t);
        // Two motion reports are refused; the third starts a new tracker and is taken.
        assert_eq!(refused(&fed, false), [&Refused::OutOfStep; 2]);
        assert!(refused(&fed, true).len() <= 1, "{:?}", refused(&fed, true));
        let after = h.pose_at(3 * S).unwrap();
        assert_ne!(after.tracking_generation, before);
        assert!(after.orientation.angle_to(Quat::IDENTITY) < 0.001);
        assert!(
            (after.position[1] - 1.6).abs() < 0.001,
            "{:?}",
            after.position
        );
    }
}

/// The floor stays where it is when the tracker corrects itself by 20 cm, and goes along when a
/// restarted clock brings a starting point 0.5 m away.
#[test]
fn the_floor_outlives_a_generation_and_a_clock() {
    let h = Headset::new();
    let eyes = |s: i64, want: f32| {
        let pose = h.pose_at(s * S).unwrap();
        assert!((pose.position[1] - want).abs() < 0.002, "{pose:?}");
        pose.tracking_generation
    };
    let clock = 1_000_000_000;
    still_at(&h, clock, S, 1000, 0.5, |_, t| t);
    let first = eyes(2, 1.6);
    still_at(&h, clock + 1_000_000, 2 * S, 1000, 0.3, |_, t| t);
    let corrected = eyes(3, 1.4);
    still_at(&h, 100_000, 3 * S, 1000, 0.8, |_, t| t);
    let restarted = eyes(4, 1.4);
    assert!(first != corrected && corrected != restarted);
}

/// The same when pose reports alone tell of the new clock, with no motion report in between.
#[test]
fn the_floor_outlives_a_clock_that_poses_alone_restart() {
    let h = Headset::new();
    still_at(&h, 1_000_000_000, S, 1000, 0.5, |_, t| t);
    still_at(&h, 1_001_000_000, 2 * S, 1000, 0.3, |_, t| t);
    let mut moves = Vec::new();
    for k in 0..4u32 {
        let report = pose_report(
            100_000 + k * 16_000,
            SLAM_CORRECTION.conjugate(),
            [0.0, 0.8, 0.0],
        );
        moves.push(h.feed_pose(&report, 3 * S + i64::from(k) * 16 * MS));
    }
    assert_eq!(
        moves[..2],
        [Err(Refused::OutOfStep), Err(Refused::OutOfStep)]
    );
    assert_eq!(moves[2].as_ref().unwrap().unwrap().why, "restart");
    let y = h.pose_at(3 * S + 50 * MS).unwrap().position[1];
    assert!((y - 1.4).abs() < 0.002, "{y}");
}

#[test]
fn one_corrupt_far_future_report_costs_only_itself() {
    let base = 50_000_000;
    for pose in [false, true] {
        let h = Headset::new();
        still(&h, base, S, 200, |_, t| t);
        let generation = h.pose_at(S + 200_000_000).unwrap().tracking_generation;
        // The 50th motion report of the second run, or its 8th pose (21 ms old).
        let spoilt = base + 300_000 + if pose { 7_000 } else { 0 };
        let fed = still(&h, base + 200_000, S + 200_000_000, 200, |p, t| {
            if p == pose && t == spoilt {
                t | 1 << 30
            } else {
                t
            }
        });
        assert_eq!(refused(&fed, pose), [&Refused::OutOfStep], "pose: {pose}");
        assert!(refused(&fed, !pose).is_empty());
        let now = h.pose_at(S + 400_000_000).unwrap();
        assert_eq!(now.tracking_generation, generation);
    }
}

#[test]
fn a_position_past_100_m_is_refused() {
    let h = Headset::new();
    let far = pose_report(1_000_000, Quat::IDENTITY, [0.0, 0.0, -150.0]);
    assert_eq!(h.feed_pose(&far, S), Err(Refused::BadPose));
    let near = pose_report(1_000_000, Quat::IDENTITY, [0.0, 0.0, -99.0]);
    assert_eq!(h.feed_pose(&near, S), Ok(None));
}

#[test]
fn a_pose_left_over_from_before_the_motion_stream_is_refused() {
    let all = records(STILL);
    let headset = Headset::new();
    let (mut newest, mut at) = (0, 0);
    for r in of(&all, Stream::Status) {
        at = r.t_ns as i64;
        let s = headset.feed_motion(&r.data, at).unwrap();
        newest = s.imu.last().unwrap().vts_us;
    }
    let q = Quat::IDENTITY;
    let old = pose_report(newest - 1_000_000, q, [0.0; 3]);
    assert_eq!(headset.feed_pose(&old, at), Err(Refused::Stale));
    let fresh = pose_report(newest - 21_000, q, [0.0; 3]);
    assert_eq!(headset.feed_pose(&fresh, at), Ok(None));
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

/// The floor over a real sitting, asked 20 ms ahead at each pose as the presenter asks:
/// `PF_PSVR2_CAPTURE=<sitting-hands-2.rec or sitting-hands-3.rec>`.
#[test]
#[ignore = "needs a recording of a sitting"]
fn a_real_sitting_stands_on_the_floor() {
    let path = std::env::var("PF_PSVR2_CAPTURE").expect("PF_PSVR2_CAPTURE");
    // The moves after the start, in seconds, and the stretches of one posture: from, to, and the
    // least and the most that a minute's median may be, by the recording's own
    // minutes and to the centimetre.
    type Move = (f64, &'static str, f32);
    type Stretch = (i64, i64, f32, f32);
    let (moves, stretches): (&[Move], &[Stretch]) = if path.ends_with("sitting-hands-3.rec") {
        (
            &[(2.69, "put_on", 0.03), (234.75, "stood", 0.53)],
            &[(3, 232, 1.6, 1.75), (236, 604, 1.55, 1.7)],
        )
    } else if path.ends_with("sitting-hands-2.rec") {
        (
            &[(242.41, "stood", 0.53)],
            &[
                (1, 240, 1.6, 1.75),
                (243, 601, 1.55, 1.7),
                (965, 1290, 1.15, 1.35),
            ],
        )
    } else {
        panic!("no numbers for {path}");
    };
    let file = std::io::BufReader::new(std::fs::File::open(&path).unwrap());
    let headset = Headset::new();
    let (mut worn, mut found, mut eyes) = (false, Vec::new(), Vec::new());
    for r in Reader::new(file).unwrap() {
        let r = r.unwrap();
        let t = r.t_ns as i64;
        match r.stream {
            Stream::Status => worn = headset.feed_motion(&r.data, t).map_or(worn, |s| s.worn),
            Stream::Slam => {
                if let Ok(Some(m)) = headset.feed_pose(&r.data, t) {
                    println!("{:8.2} s  {m}", t as f64 * 1e-9);
                    found.push((t as f64 * 1e-9, m));
                }
                if let Some(p) = headset.pose_at(t + 20 * MS).filter(|_| worn) {
                    eyes.push((t, p.position[1]));
                }
            }
            _ => {}
        }
    }
    for &(from, to, least, most) in stretches {
        for minute in from / 60..=to / 60 {
            let (from, until) = (from.max(minute * 60), to.min(minute * 60 + 60));
            let mut m: Vec<f32> = eyes
                .iter()
                .filter(|(t, _)| (from * S..until * S).contains(t))
                .map(|(_, m)| *m)
                .collect();
            m.sort_by(f32::total_cmp);
            if from == until {
                continue;
            }
            let median = *m.get(m.len() / 2).expect("a pose in every minute");
            let (low, high) = (m[0], m[m.len() - 1]);
            println!("{from:5} to {until} s: {low:.2}/{median:.3}/{high:.2}");
            let cm = (median * 100.0).round() / 100.0;
            assert!((least..=most).contains(&cm), "{median}");
        }
    }
    assert_eq!(found[0].1.why, "start");
    assert_eq!(found.len(), 1 + moves.len());
    for ((at, m), (want_at, why, moved)) in found[1..].iter().zip(moves) {
        assert_eq!(&m.why, why);
        assert!((at - want_at).abs() < 1.0 && (m.moved_m - moved).abs() < 0.02);
    }
}
