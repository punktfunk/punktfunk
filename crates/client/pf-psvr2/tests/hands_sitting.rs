//! A real sitting through [`Hands`] in the order it arrived, as the app feeds it, judged by the
//! proof's own counts and by a few figures it only prints. Needs files outside the repository, so
//! it is ignored:
//!
//! ```sh
//! PF_HANDS_RECORDING=sitting-hands-3.rec PF_HANDS_CALIBRATION=hands-calibration.json \
//! [PF_HANDS_REFERENCE=sitting-hands-3.judge.json] [PF_HANDS_OUT=dir] \
//! cargo test -p pf-psvr2 --features hands --release --test hands_sitting -- --ignored --nocapture
//! ```
//!
//! The reference file is what the judge said of the proof's run (`hands-lib/replay/calibration.py`):
//! each exposure's headset time, the fast part's exposures and where five lights of a hand show,
//! and the raises. With `PF_HANDS_OUT` the run is written as the proof's tool writes its own, for
//! `hands-lib/replay/headline.py`. A play session that the app recorded has no judge: the figures
//! are then of all of it, and nothing is asserted.
//!
//! Without `PF_HANDS_CALIBRATION` the hands start as the app does without a file: from the
//! recording's camera calibration, with the learner running and nothing stored. That run is fed at
//! the recorded speed, so it takes as long as the sitting and differs a little from run to run.
//! The proof's counts are asserted with a file only.
#![cfg(feature = "hands")]

use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pf_psvr2::hands::{Calibration, Hands, Place};
use pf_psvr2::math::Quat;
use pf_psvr2::recording::{Reader, Record, RecordingError, Stream};
use pf_psvr2::sense::{self, Controller};
use pf_psvr2::tracking::clock::VtsUnwrapper;
use pf_psvr2::{calibration_entries, CameraCalibration, LightReport, CAMERA_CALIBRATION};
use pf_psvr2::{Headset, Side, SILENT_NS};

const ORIGIN_NS: i64 = 1_000_000_000;
const TICK_NS: i64 = 8_333_333;
const AHEAD_MS: [i64; 5] = [0, 15, 25, 35, 50];
const SIDES: [Side; 2] = [Side::Left, Side::Right];
/// How far ahead the app asks, on the arrivals' clock.
const APP_AHEAD_NS: i64 = 35_000_000;
/// What the solver gives on sitting-hands-3 with that headset's first calibration, whose light
/// places are Sony's, unscaled; with places times 1.02 it is 93.0. A share in percent: of the fast
/// part's exposures in which five lights of a hand show, the ones that placed that hand (a new
/// `seen_ns`), both hands together.
const SEEN_SHOWN: f64 = 93.1;
/// A controller turning slower than this, rad/s, is resting or turning slowly.
const SLOW: f32 = 1.0;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set: see this file's head"))
}

/// What the run gives: for each hand the exposures it was placed by, with the place; the answers
/// asked 120 times a second; the restarts; the time each light report took.
#[derive(Default)]
pub struct Run {
    pub placed: [Vec<(i64, Place)>; 2],
    pub asked: Vec<(i64, [[Option<Place>; 5]; 2])>,
    /// Beside each of `asked`: what `place_at` answers the app then, [`APP_AHEAD_NS`] ahead.
    pub shown: Vec<[Option<Place>; 2]>,
    pub restarts: Vec<(i64, usize)>,
    pub lights_ms: Vec<f64>,
    pub motion_ms: Vec<f64>,
    /// Per ask of a placed hand: how far the answer given while a solve runs lies from the
    /// solver's own, in cm, and how far the hand went since that answer, in cm.
    pub carried_cm: Vec<(f64, f64)>,
    /// Asks 5 ms before the newest exposure that placed a hand, and those answered as placed.
    pub past: (u32, u32),
    /// At each light report after the first 10 s: the asked moment on the exposures' clock by
    /// the headset's own clock, less the same by the light reports' fastest way, ns.
    pub clocks_apart: Vec<f64>,
    /// Each controller's own turn, report by report.
    pub sensor: [Vec<Sensed>; 2],
}

/// The controller's own motion sensor at one report.
#[derive(Clone, Copy)]
pub struct Sensed {
    /// On the exposures' clock.
    ns: i64,
    turn: Quat,
    /// rad/s, in the sensor's axes.
    rate: [f32; 3],
    /// Goes up when the controller starts over, and its heading with it.
    start: u32,
}

fn open(path: &str) -> Reader<BufReader<std::fs::File>> {
    let file = std::fs::File::open(path).expect("open the recording");
    Reader::new(BufReader::new(file)).expect("read the recording")
}

/// The next record, `None` at the end. A file of an app that quit or crashed ends inside a record.
fn next<R: Read>(reader: &mut Reader<R>) -> Option<Record> {
    match reader.next_record() {
        Ok(record) => record,
        Err(RecordingError::Truncated) => None,
        Err(e) => panic!("read the recording: {e}"),
    }
}

/// The headset's time of the recording's first exposure, ns. A report that an earlier reader left
/// in the headset lies far from the one after it.
fn first_exposure_ns(path: &str) -> i64 {
    let (mut reader, mut last) = (open(path), None::<u32>);
    while let Some(r) = next(&mut reader) {
        let Some(report) = (r.stream == Stream::Lights)
            .then(|| LightReport::parse(&r.data).ok())
            .flatten()
        else {
            continue;
        };
        let us = report.time_us();
        match last.replace(us) {
            Some(first) if us.wrapping_sub(first) < 1_000_000 => return i64::from(first) * 1000,
            _ => {}
        }
    }
    panic!("the recording holds no light reports");
}

/// The headset's camera calibration, from the recording's first transfer that holds one.
fn cameras(path: &str) -> CameraCalibration {
    let mut reader = open(path);
    while let Some(r) = next(&mut reader) {
        if r.stream != Stream::CameraCalibration {
            continue;
        }
        let found = calibration_entries(&r.data)
            .filter(|(kind, _)| *kind == CAMERA_CALIBRATION)
            .find_map(|(_, bytes)| CameraCalibration::parse(bytes).ok());
        if let Some(found) = found {
            return found;
        }
    }
    panic!("the recording holds no camera calibration");
}

/// Feeds the recording at `path` through `hands` and `headset`, `paced` at the recorded speed.
pub fn run(path: &str, headset: &Headset, hands: &Hands, first_tick: i64, paced: bool) -> Run {
    let mut reader = open(path);
    let began = Instant::now();
    let mut own = SIDES.map(Controller::new);
    let mut own_calibration = [None::<sense::Calibration>; 2];
    let mut own_start = [0u32; 2];
    let mut out = Run::default();
    let mut parts: [[Option<Vec<u8>>; 2]; 2] = Default::default();
    let mut heard = [None::<i64>; 2];
    let mut next_tick = first_tick;
    let (mut vts, mut fastest, mut first) = (VtsUnwrapper::default(), i64::MAX, None);
    while let Some(r) = next(&mut reader) {
        let t = r.t_ns as i64;
        let data = &r.data[..];
        if paced {
            std::thread::sleep(Duration::from_nanos(r.t_ns).saturating_sub(began.elapsed()));
        }
        // What the app would be told up to this arrival, before it is fed.
        if let Some(now) = hands.exposure_clock(t) {
            while next_tick <= now {
                let ask =
                    |h: usize| AHEAD_MS.map(|ms| hands.place(SIDES[h], next_tick + ms * 1_000_000));
                out.asked.push((next_tick, [ask(0), ask(1)]));
                let arrival = t - (now - next_tick);
                let mut shown = [None; 2];
                for side in SIDES {
                    let busy = hands.place_while_solving(side, next_tick);
                    // Asked before `free`, whose answer is the one the next `busy` carries.
                    shown[side as usize] = hands.place_at(side, arrival + APP_AHEAD_NS);
                    let free = hands.place_at(side, arrival);
                    if let (Some(b), Some(f)) = (busy, free) {
                        if b.tracked && f.tracked {
                            let speed = f.linear_velocity.map(|v| v * TICK_NS as f32 * 1e-9);
                            let off = apart_cm(b.position, f.position);
                            out.carried_cm.push((off, apart_cm(speed, [0.0; 3])));
                        }
                    }
                }
                out.shown.push(shown);
                next_tick += TICK_NS;
            }
        }
        let side = match r.stream {
            Stream::Status => {
                let _ = headset.feed_motion(data, t);
                continue;
            }
            Stream::Slam => {
                let _ = headset.feed_pose(data, t);
                continue;
            }
            Stream::CameraCalibration => {
                assert_ne!(
                    hands.camera_calibration(data),
                    Some(false),
                    "the file is of this headset"
                );
                continue;
            }
            Stream::Lights => {
                let start = Instant::now();
                let _ = hands.lights(data, t);
                out.lights_ms.push(start.elapsed().as_secs_f64() * 1e3);
                if let Ok(report) = LightReport::parse(data) {
                    let vts_ns = vts.unwrap_ns(report.time_us());
                    fastest = fastest.min(t - vts_ns);
                    let since = *first.get_or_insert(t);
                    if let Some(now) = hands
                        .exposure_clock(t)
                        .filter(|_| t - since > 10_000_000_000)
                    {
                        let by_lights = t - fastest + ORIGIN_NS;
                        out.clocks_apart.push((now - by_lights) as f64);
                    }
                }
                None
            }
            Stream::LeftIn => Some(0),
            Stream::RightIn => Some(1),
            _ => continue,
        };
        if let Some(h) = side {
            match data.first() {
                Some(0x05) if data.len() > 1 => {
                    parts[h][usize::from(data[1] & 0x80 != 0)] = Some(data.to_vec());
                    if let [Some(a), Some(b)] = &parts[h] {
                        hands.calibrate(SIDES[h], a, b);
                        own_calibration[h] = sense::Calibration::parse(a, b);
                        if let Some(c) = own_calibration[h] {
                            own[h].set_calibration(c);
                        }
                    }
                    continue;
                }
                Some(0x31) => {
                    if heard[h].is_some_and(|before| t - before >= SILENT_NS) {
                        out.restarts.push((t, h));
                        own[h] = Controller::new(SIDES[h]);
                        if let Some(c) = own_calibration[h] {
                            own[h].set_calibration(c);
                        }
                        own_start[h] += 1;
                    }
                    heard[h] = Some(t);
                    let start = Instant::now();
                    hands.motion(SIDES[h], data, t);
                    out.motion_ms.push(start.elapsed().as_secs_f64() * 1e3);
                    if own[h].ingest_at(data, t).is_ok() && own[h].is_settled() {
                        let at = own[h].sample_host_ns();
                        if let Some(ns) = at.and_then(|at| hands.exposure_clock(at)) {
                            out.sensor[h].push(Sensed {
                                ns,
                                turn: own[h].orientation(),
                                rate: own[h].angular_velocity(),
                                start: own_start[h],
                            });
                        }
                    }
                }
                _ => continue,
            }
        }
        let status = hands.status();
        for (h, list) in out.placed.iter_mut().enumerate() {
            let Some(seen) = status.hands[h].seen_ns else {
                continue;
            };
            if list.last().is_none_or(|(ns, _)| *ns != seen) {
                if let Some(place) = hands.place(SIDES[h], seen) {
                    list.push((seen, place));
                    let before = hands.place(SIDES[h], seen - 5_000_000);
                    out.past.0 += 1;
                    out.past.1 += u32::from(before.is_some_and(|p| p.tracked));
                }
            }
        }
    }
    out
}

fn apart_cm(a: [f32; 3], b: [f32; 3]) -> f64 {
    let d = (0..3).map(|k| f64::from(a[k] - b[k]).powi(2));
    d.sum::<f64>().sqrt() * 100.0
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(((v.len() as f64 * p) as usize).min(v.len().saturating_sub(1)))
        .copied()
        .unwrap_or(f64::NAN)
}

fn angle(a: Quat, b: Quat) -> f64 {
    f64::from(a.angle_to(b)).to_degrees()
}

fn three(v: &mut [f64], p: [f64; 3]) -> String {
    let [a, b, c] = p.map(|p| percentile(v, p));
    format!("{a:.2} / {b:.2} / {c:.2}")
}

/// Middle, worst tenth, largest.
fn spread(v: &mut [f64]) -> String {
    three(v, [0.5, 0.9, 1.0])
}

/// The turns the sensor did not feel: how far each shown turn lies from the sensor's own.
///
/// The sensor's heading is its own and drifts, so for each second the two are lined up by the one
/// turn that most poses within 10 s of it agree on. A wrong stretch shorter than half of that does
/// not line itself up.
fn unfelt(run: &Run, h: usize, first_tick: i64) {
    let sensor = &run.sensor[h];
    // Per shown pose: its time, the sensor's start, the turn that would line the two up, its rate.
    let poses: Vec<(i64, u32, Quat, f32)> = run.placed[h]
        .iter()
        .filter(|(_, p)| p.tracked)
        .filter_map(|&(ns, p)| {
            let i = sensor.partition_point(|s| s.ns < ns);
            let near = [i.checked_sub(1), Some(i)];
            let s = near.into_iter().flatten().filter_map(|i| sensor.get(i));
            let s = s.min_by_key(|s| (s.ns - ns).abs())?;
            let dt = (ns - s.ns) as f32 * 1e-9;
            if dt.abs() > 0.1 {
                return None;
            }
            let own = s.turn * Quat::from_rotation_vector(s.rate.map(|v| v * dt));
            let align = (p.sensor_orientation * own.conjugate()).normalized();
            let rate = s.rate.iter().map(|v| v * v).sum::<f32>().sqrt();
            Some((ns, s.start, align, rate))
        })
        .collect();
    let second = |ns: i64| (ns - first_tick).div_euclid(1_000_000_000);
    let mut lined = HashMap::new();
    let mut off = Vec::with_capacity(poses.len());
    for &(ns, start, align, rate) in &poses {
        let by = *lined.entry((second(ns), start)).or_insert_with(|| {
            let around: Vec<Quat> = poses
                .iter()
                .filter(|p| p.1 == start && (second(p.0) - second(ns)).abs() <= 10)
                .map(|p| p.2)
                .collect();
            // How badly `q` fits them: each pose counts 20 degrees at most.
            let misfit = |q: &Quat| {
                let each = around.iter().step_by(around.len() / 200 + 1);
                each.map(|a| angle(*q, *a).min(20.0)).sum::<f64>()
            };
            let tried = around.iter().step_by(around.len() / 60 + 1);
            *tried
                .min_by(|a, b| misfit(a).total_cmp(&misfit(b)))
                .expect("the pose itself")
        });
        off.push((ns, angle(by, align), rate < SLOW));
    }
    let slow = off.iter().filter(|o| o.2).count();
    let over = |deg: f64| off.iter().filter(|o| o.2 && o.1 > deg).count();
    let name = ["left", "right"][h];
    println!(
        "{name} hand: turns the sensor did not feel, of {slow} exposures turning under {SLOW} rad/s ({} shown in all): over 5 degrees {}, over 10 degrees {}",
        off.len(),
        over(5.0),
        over(10.0)
    );
    // A stretch ends at a pose that agrees, a faster turn or 0.1 s without a pose.
    for deg in [5.0, 10.0] {
        let wrong = |o: &(i64, f64, bool)| o.2 && o.1 > deg;
        let stretches = off.chunk_by(|a, b| wrong(a) && wrong(b) && b.0 - a.0 <= 100_000_000);
        for s in stretches.filter(|s| wrong(&s[0])) {
            println!(
                "  {name} over {deg}: from {:.3} s, {} pictures, largest {:.1} degrees",
                (s[0].0 - first_tick) as f64 / 1e9,
                s.len(),
                s.iter().map(|o| o.1).fold(0.0, f64::max)
            );
        }
    }
}

/// How far a new pose moves a hand off its own path, cm: the answer for a moment `look` ahead
/// against the one a tick before, carried a tick on. In the `part` called `named`, apart from the
/// asks within 0.12 s of a find after 50 ms without one.
fn corrections(run: &Run, h: usize, first_tick: i64, named: &str, part: (i64, i64)) {
    let finds: Vec<i64> = run.placed[h]
        .windows(2)
        .filter(|w| w[1].0 - w[0].0 > 50_000_000)
        .map(|w| w[1].0)
        .collect();
    // 0 ms and 35 ms ahead, each with the next look, which says the speed.
    for look in [0, 3] {
        let tick = TICK_NS as f32 / ((AHEAD_MS[look + 1] - AHEAD_MS[look]) * 1_000_000) as f32;
        let (mut near, mut away) = (Vec::new(), Vec::new());
        for w in run.asked.windows(2) {
            let (now, before) = (w[1].0, w[0].1[h]);
            let t = now - first_tick;
            if t < part.0 || t > part.1 {
                continue;
            }
            let tracked = |p: Option<Place>| p.filter(|p| p.tracked);
            let (Some(is), Some(a), Some(b)) = (
                tracked(w[1].1[h][look]),
                tracked(before[look]),
                tracked(before[look + 1]),
            ) else {
                continue;
            };
            let path =
                std::array::from_fn(|k| a.position[k] + (b.position[k] - a.position[k]) * tick);
            let i = finds.partition_point(|&f| f <= now);
            let found = i > 0 && now - finds[i - 1] < 120_000_000;
            let part_of = if found { &mut near } else { &mut away };
            part_of.push(apart_cm(path, is.position));
        }
        for (when, v) in [
            ("no return near", &mut away),
            ("just after a return", &mut near),
        ] {
            println!(
                "{} hand: corrections in {named}, asked {} ms ahead, {when} ({}), cm middle / worst tenth / worst hundredth: {}",
                ["left", "right"][h],
                AHEAD_MS[look],
                v.len(),
                three(v, [0.5, 0.9, 0.99])
            );
        }
    }
}

/// What the judge says of a run.
struct Judged {
    /// Raises found within 0.5 s of their light, and all of them.
    quick: usize,
    raises: usize,
    /// [`SEEN_SHOWN`] of this run.
    share: f64,
    /// The fast part, ns from the judge's zero.
    fast: (i64, i64),
}

/// Holds `run` against the judge's `reference`, and prints how it did.
fn judge(reference: &serde_json::Value, run: &Run) -> Judged {
    let ints = |v: &serde_json::Value| -> Vec<i64> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_i64().unwrap())
            .collect()
    };
    let us = ints(&reference["exposures_us"]);
    // The judge's exposure times, ns from its zero, and each exposure's index by its stamp.
    let mut times = vec![0i64; us.len()];
    for k in 1..us.len() {
        times[k] =
            times[k - 1] + i64::from((us[k] as u32).wrapping_sub(us[k - 1] as u32) as i32) * 1000;
    }
    let index: HashMap<u32, usize> = us.iter().enumerate().map(|(k, &u)| (u as u32, k)).collect();

    let mut found = vec![[false; 2]; us.len()];
    let mut unknown = 0;
    for (h, list) in run.placed.iter().enumerate() {
        for (ns, _) in list {
            match index.get(&((((ns - ORIGIN_NS) / 1000) % (1 << 32)) as u32)) {
                Some(&k) => found[k][h] = true,
                None => unknown += 1,
            }
        }
    }
    println!("{unknown} placed exposures the judge did not keep");

    // Raises within 0.5 s of their first light (judge.py: table).
    let mut late = Vec::new();
    for r in reference["raises"].as_array().unwrap() {
        let h = r["hand"].as_u64().unwrap() as usize;
        let window = ints(&r["exposures"]);
        let first = (window[0] as usize..window[1] as usize).find(|&k| found[k][h]);
        let light = r["first_light"].as_i64().map(|k| k as usize);
        late.push(match (first, light) {
            (Some(got), Some(light)) => ((times[got] - times[light]) as f64 / 1e9).max(0.0),
            _ => f64::INFINITY,
        });
    }
    let quick = late.iter().filter(|&&s| s <= 0.5).count();
    println!(
        "raised hands found within 0.5 s of their light: {quick} of {}, median {:.2} s, longest {:.2} s",
        late.len(),
        percentile(&mut late.clone(), 0.5),
        percentile(&mut late, 1.0)
    );

    // The fast part: where five lights of a hand show, and of all exposures (judge.py: gate_lines).
    let fast = ints(&reference["fast"]["exposures"]);
    let shown: Vec<Vec<i64>> = reference["fast"]["shown"]
        .as_array()
        .unwrap()
        .iter()
        .map(ints)
        .collect();
    let shown_found: usize = (0..2)
        .map(|h| shown[h].iter().filter(|&&k| found[k as usize][h]).count())
        .sum();
    let shown_all: usize = shown.iter().map(Vec::len).sum();
    let share = 100.0 * shown_found as f64 / shown_all as f64;
    let all = fast
        .iter()
        .map(|&k| found[k as usize].iter().filter(|f| **f).count())
        .sum::<usize>();
    let of_all = 100.0 * all as f64 / (2 * fast.len()) as f64;
    let tool = &reference["tool"];
    println!(
        "fast part: placed in {share:.1} % of the exposures where five lights show, {of_all:.1} % of all (proof's tool, confirmed poses: {:.1} % and {:.1} %)",
        tool["fast_found_where_shown"].as_f64().unwrap(),
        tool["fast_found_of_all"].as_f64().unwrap()
    );
    Judged {
        quick,
        raises: late.len(),
        share,
        fast: (
            times[fast[0] as usize],
            times[fast[fast.len() - 1] as usize],
        ),
    }
}

/// The app's file ends wherever the app did.
#[test]
fn a_cut_record_is_the_end() {
    let whole = include_bytes!("fixtures/play-made-up.hallrec");
    let count = |bytes: &[u8]| {
        let mut reader = Reader::new(bytes).unwrap();
        std::iter::from_fn(|| next(&mut reader)).count()
    };
    let all = count(whole);
    assert!(all > 5);
    for cut in [1, 5, 13] {
        assert_eq!(count(&whole[..whole.len() - cut]), all - 1, "{cut}");
    }
}

#[test]
#[ignore = "needs PF_HANDS_RECORDING"]
fn a_real_sitting_places_the_hands_as_the_proof_does() {
    let reference: Option<serde_json::Value> = std::env::var_os("PF_HANDS_REFERENCE")
        .map(|file| serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap());
    let recording = env("PF_HANDS_RECORDING");
    let zero = match &reference {
        Some(reference) => reference["zero_ns"].as_i64().unwrap(),
        None => first_exposure_ns(&recording),
    };
    let file = std::env::var_os("PF_HANDS_CALIBRATION");
    let headset = Arc::new(Headset::new());
    let hands = match &file {
        Some(file) => {
            let calibration = Calibration::read(file.as_ref()).unwrap();
            Hands::new(headset.clone(), calibration).expect("the library takes the rig")
        }
        None => Hands::of_headset(headset.clone(), &cameras(&recording), None)
            .expect("the headset's numbers are in range"),
    };
    let first_tick = zero + ORIGIN_NS;
    let run = run(&recording, &headset, &hands, first_tick, file.is_none());
    let status = hands.status();
    println!(
        "{} light reports solved; placed left {} right {}",
        status.exposures,
        run.placed[0].len(),
        run.placed[1].len()
    );
    let judged = reference.as_ref().map(|reference| judge(reference, &run));

    // Restarts: a controller back after its silence. The library starts over with both hands.
    let first_after = |h: usize, light: i64| {
        let after = run.placed[h].iter().find(|(ns, _)| *ns > light);
        after.map_or(f64::INFINITY, |(ns, _)| (ns - light) as f64 / 1e9)
    };
    for &(t, h) in &run.restarts {
        let light = hands.exposure_clock(t).unwrap_or(0);
        let other = 1 - h;
        let was = run.placed[other].iter().rev().find(|(ns, _)| *ns <= light);
        let was = was.map_or(f64::INFINITY, |(ns, _)| (light - ns) as f64 / 1e9);
        println!(
            "restart at {:.1} s ({}): placed {:.2} s after its first report; the other hand, last placed {was:.2} s before, placed again {:.2} s after",
            (light - first_tick) as f64 / 1e9,
            ["left", "right"][h],
            first_after(h, light),
            first_after(other, light)
        );
    }

    for (h, list) in run.placed.iter().enumerate() {
        let first = list
            .first()
            .map_or(f64::NAN, |p| (p.0 - first_tick) as f64 / 1e9);
        println!(
            "{} hand: first placed at {first:.1} s",
            ["left", "right"][h]
        );
        unfelt(&run, h, first_tick);
    }
    let (named, part) = match &judged {
        Some(judged) => ("fast play", judged.fast),
        None => ("all of it", (0, i64::MAX)),
    };
    for h in 0..2 {
        corrections(&run, h, first_tick, named, part);
    }

    // Returns: a hand held where it was last placed, then placed again.
    for h in 0..2 {
        let (mut jumps, mut turns, mut long) = (Vec::new(), Vec::new(), 0);
        let mut held_since = None;
        let mut before: Option<Place> = None;
        // The largest step a tick, from the held place to 150 ms after the return, and after it.
        let mut largest: [[Vec<f64>; 2]; 2] = Default::default();
        // The same largest step in the answers the app is shown, cm.
        let mut shown = Vec::new();
        for (i, (now, places)) in run.asked.iter().enumerate() {
            let p = places[h][0];
            match (before, p) {
                (Some(b), Some(p)) if !b.tracked && p.tracked => {
                    let d = (0..3)
                        .map(|k| (p.position[k] - b.position[k]).powi(2))
                        .sum::<f32>()
                        .sqrt();
                    jumps.push(f64::from(d) * 100.0);
                    turns.push(angle(b.orientation, p.orientation));
                    long += usize::from(held_since.is_some_and(|s: i64| now - s > 1_000_000_000));
                    let ticks = (150_000_000 / TICK_NS) as usize;
                    let until = (i + ticks + 1).min(run.asked.len());
                    let steps_shown = run.shown[i - 1..until]
                        .windows(2)
                        .filter_map(|w| Some(apart_cm(w[0][h]?.position, w[1][h]?.position)));
                    shown.push(steps_shown.fold(0.0, f64::max));
                    let after = &run.asked[i - 1..until];
                    let steps: Vec<(f64, f64)> = after
                        .windows(2)
                        .filter_map(|w| Some((w[0].1[h][0]?, w[1].1[h][0]?)))
                        .map(|(a, b)| {
                            let turn = angle(a.orientation, b.orientation);
                            (apart_cm(a.position, b.position), turn)
                        })
                        .collect();
                    for (skip, [cm, degrees]) in largest.iter_mut().enumerate() {
                        let max = |f: fn(&(f64, f64)) -> f64| {
                            steps.iter().skip(skip).map(f).fold(0.0, f64::max)
                        };
                        cm.push(max(|s| s.0));
                        degrees.push(max(|s| s.1));
                    }
                }
                _ => {}
            }
            held_since = match p {
                Some(p) if !p.tracked => held_since.or(Some(*now)),
                _ => None,
            };
            before = p;
        }
        let n = jumps.len();
        println!(
            "{} hand: {n} returns from a held place ({long} after over 1 s); place moves cm median {:.1}, 90th {:.1}, largest {:.1}; turn moves degrees median {:.1}, 90th {:.1}, largest {:.1}",
            ["left", "right"][h],
            percentile(&mut jumps, 0.5),
            percentile(&mut jumps, 0.9),
            percentile(&mut jumps, 1.0),
            percentile(&mut turns, 0.5),
            percentile(&mut turns, 0.9),
            percentile(&mut turns, 1.0)
        );
        for (from, [cm, degrees]) in ["with the return's own", "after the return's own"]
            .iter()
            .zip(&mut largest)
        {
            println!(
                "{} hand: largest step a tick within 150 ms of a return, {from} step, middle / worst tenth / largest: cm {}, degrees {}",
                ["left", "right"][h],
                spread(cm),
                spread(degrees)
            );
        }
        println!(
            "{} hand: largest step between answers the app is shown ({} ms ahead) within 150 ms of a return, middle / worst tenth / largest: cm {}",
            ["left", "right"][h],
            APP_AHEAD_NS / 1_000_000,
            spread(&mut shown)
        );
    }

    let mut apart: Vec<f64> = run.clocks_apart.iter().map(|ns| ns / 1e6).collect();
    println!(
        "the asked moment by the headset's clock against by the light reports' fastest way, ms: median {:.2}, 10th {:.2}, 90th {:.2}",
        percentile(&mut apart, 0.5),
        percentile(&mut apart, 0.1),
        percentile(&mut apart, 0.9)
    );

    let mut ms = run.lights_ms.clone();
    let mean = ms.iter().sum::<f64>() / ms.len() as f64;
    println!(
        "time per light report, ms: mean {mean:.3}, median {:.3}, p99 {:.3}, largest {:.3}",
        percentile(&mut ms, 0.5),
        percentile(&mut ms, 0.99),
        percentile(&mut ms, 1.0)
    );

    let mut ms = run.motion_ms.clone();
    println!(
        "time per controller report, ms: median {:.3}, p99 {:.3}, largest {:.3}",
        percentile(&mut ms, 0.5),
        percentile(&mut ms, 0.99),
        percentile(&mut ms, 1.0)
    );
    let (mut off, mut went): (Vec<f64>, Vec<f64>) = run.carried_cm.iter().copied().unzip();
    println!(
        "carried answer against the solver's, cm: median {:.2}, p99 {:.2}, largest {:.2}; the hand's own way in a tick: median {:.2}, p99 {:.2}",
        percentile(&mut off, 0.5),
        percentile(&mut off, 0.99),
        percentile(&mut off, 1.0),
        percentile(&mut went, 0.5),
        percentile(&mut went, 0.99)
    );
    println!(
        "asked 5 ms before the newest light: {} of {} placed",
        run.past.1, run.past.0
    );
    if let Ok(dir) = std::env::var("PF_HANDS_OUT") {
        write_run(&dir, &run, zero);
    }
    let Some(judged) = judged else {
        println!("no judge's file, so nothing is asserted");
        return;
    };
    assert!(run.past.1 * 100 >= run.past.0 * 99);
    assert!(percentile(&mut off, 0.5) < 0.1);
    if file.is_none() {
        return;
    }
    let Judged {
        quick,
        raises,
        share,
        ..
    } = judged;
    assert_eq!(quick, raises, "every raise found within 0.5 s");
    assert!(
        (share - SEEN_SHOWN).abs() <= 1.0,
        "fast part {share:.1} %, expected {SEEN_SHOWN} %"
    );
}

/// The run as the proof's tool writes it: confirmed poses and the poses asked for, on the judge's
/// clock plus 1 s.
fn write_run(dir: &str, run: &Run, zero: i64) {
    std::fs::create_dir_all(dir).unwrap();
    let judge = |ns: i64| ns - zero;
    let mut csv =
        std::io::BufWriter::new(std::fs::File::create(format!("{dir}/live.csv")).unwrap());
    writeln!(
        csv,
        "timestamp_ns,device,cameras,matches,rms_px,px,py,pz,qx,qy,qz,qw"
    )
    .unwrap();
    let mut rows: Vec<(i64, usize, Place)> = (0..2)
        .flat_map(|h| run.placed[h].iter().map(move |(ns, p)| (*ns, h, *p)))
        .collect();
    rows.sort_by_key(|r| (r.0, r.1));
    for (ns, h, p) in rows {
        let (x, q) = (p.position, p.orientation);
        writeln!(
            csv,
            "{},{h},0,0,0,{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6}",
            judge(ns),
            x[0],
            x[1],
            x[2],
            q.x,
            q.y,
            q.z,
            q.w
        )
        .unwrap();
    }
    let mut query =
        std::io::BufWriter::new(std::fs::File::create(format!("{dir}/live.query")).unwrap());
    for (now, places) in &run.asked {
        for (h, looks) in places.iter().enumerate() {
            let seen = run.placed[h]
                .iter()
                .rev()
                .find(|(ns, _)| ns <= now)
                .map_or(0, |(ns, _)| *ns);
            write!(query, "{},{h},{}", judge(*now), now - seen).unwrap();
            for p in looks {
                match p {
                    None => write!(
                        query,
                        ",0,0.00000,0.00000,0.00000,0.000000,0.000000,0.000000,1.000000"
                    )
                    .unwrap(),
                    Some(p) => {
                        let flags = if p.tracked {
                            1 | 2 | 4 | 8 | 16 | 32
                        } else {
                            1 | 8 | 16
                        };
                        let (x, q) = (p.position, p.orientation);
                        write!(
                            query,
                            ",{flags},{:.5},{:.5},{:.5},{:.6},{:.6},{:.6},{:.6}",
                            x[0], x[1], x[2], q.x, q.y, q.z, q.w
                        )
                        .unwrap();
                    }
                }
            }
            writeln!(query).unwrap();
        }
    }
}
