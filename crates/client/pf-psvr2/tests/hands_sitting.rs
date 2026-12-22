//! A real sitting through [`Hands`] in the order it arrived, as the app feeds it, judged by the
//! proof's own counts. Needs three files outside the repository, so it is ignored:
//!
//! ```sh
//! PF_HANDS_RECORDING=sitting-hands-3.rec PF_HANDS_CALIBRATION=hands-calibration.json \
//! PF_HANDS_REFERENCE=sitting-hands-3.judge.json [PF_HANDS_OUT=dir] \
//! cargo test -p pf-psvr2 --features hands --release --test hands_sitting -- --ignored --nocapture
//! ```
//!
//! The reference file is what the judge said of the proof's run (`hands-lib/replay/calibration.py`):
//! each exposure's headset time, the fast part's exposures and where five lights of a hand show,
//! and the raises. With `PF_HANDS_OUT` the run is written as the proof's tool writes its own, for
//! `hands-lib/replay/headline.py`.
#![cfg(feature = "hands")]

use std::collections::HashMap;
use std::io::{BufReader, Write};
use std::sync::Arc;
use std::time::Instant;

use pf_psvr2::hands::{Calibration, Hands, Place};
use pf_psvr2::math::Quat;
use pf_psvr2::recording::{Reader, Stream};
use pf_psvr2::tracking::clock::VtsUnwrapper;
use pf_psvr2::LightReport;
use pf_psvr2::{Headset, Side, SILENT_NS};

const ORIGIN_NS: i64 = 1_000_000_000;
const TICK_NS: i64 = 8_333_333;
const AHEAD_MS: [i64; 5] = [0, 15, 25, 35, 50];
const SIDES: [Side; 2] = [Side::Left, Side::Right];
/// The proof's library on sitting-hands-3, its replay harness on this Mac counting an exposure as
/// a caller of the six calls sees it: a new `seen_ns`, a pose the filter took. Counted by the
/// confirmed poses, which only the harness's own call shows, it is 92.6 %.
const SEEN_SHOWN: f64 = 88.9;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set: see this file's head"))
}

/// What the run gives: for each hand the exposures it was placed by, with the place; the answers
/// asked 120 times a second; the restarts; the time each light report took.
#[derive(Default)]
pub struct Run {
    pub placed: [Vec<(i64, Place)>; 2],
    pub asked: Vec<(i64, [[Option<Place>; 5]; 2])>,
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
}

/// Feeds the recording at `path` through `hands` and `headset`.
pub fn run(path: &str, headset: &Headset, hands: &Hands, first_tick: i64) -> Run {
    let file = std::fs::File::open(path).expect("open the recording");
    let mut reader = Reader::new(BufReader::new(file)).expect("read the recording");
    let mut out = Run::default();
    let mut parts: [[Option<Vec<u8>>; 2]; 2] = Default::default();
    let mut heard = [None::<i64>; 2];
    let mut next_tick = first_tick;
    let (mut vts, mut fastest, mut first) = (VtsUnwrapper::default(), i64::MAX, None);
    while let Some(r) = reader.next_record().expect("a whole record") {
        let t = r.t_ns as i64;
        let data = &r.data[..];
        // What the app would be told up to this arrival, before it is fed.
        if let Some(now) = hands.exposure_clock(t) {
            while next_tick <= now {
                let ask =
                    |h: usize| AHEAD_MS.map(|ms| hands.place(SIDES[h], next_tick + ms * 1_000_000));
                out.asked.push((next_tick, [ask(0), ask(1)]));
                for side in SIDES {
                    let busy = hands.place_while_solving(side, next_tick);
                    let free = hands.place_at(side, t - (now - next_tick));
                    if let (Some(b), Some(f)) = (busy, free) {
                        if b.tracked && f.tracked {
                            let speed = f.linear_velocity.map(|v| v * TICK_NS as f32 * 1e-9);
                            let off = apart_cm(b.position, f.position);
                            out.carried_cm.push((off, apart_cm(speed, [0.0; 3])));
                        }
                    }
                }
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
                    }
                    continue;
                }
                Some(0x31) => {
                    if heard[h].is_some_and(|before| t - before >= SILENT_NS) {
                        out.restarts.push((t, h));
                    }
                    heard[h] = Some(t);
                    let start = Instant::now();
                    hands.motion(SIDES[h], data, t);
                    out.motion_ms.push(start.elapsed().as_secs_f64() * 1e3);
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

#[test]
#[ignore = "needs PF_HANDS_RECORDING, PF_HANDS_CALIBRATION and PF_HANDS_REFERENCE"]
fn a_real_sitting_places_the_hands_as_the_proof_does() {
    let reference: serde_json::Value =
        serde_json::from_slice(&std::fs::read(env("PF_HANDS_REFERENCE")).unwrap()).unwrap();
    let ints = |v: &serde_json::Value| -> Vec<i64> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_i64().unwrap())
            .collect()
    };
    let us = ints(&reference["exposures_us"]);
    let zero = reference["zero_ns"].as_i64().unwrap();
    // The judge's exposure times, ns from its zero, and each exposure's index by its stamp.
    let mut times = vec![0i64; us.len()];
    for k in 1..us.len() {
        times[k] =
            times[k - 1] + i64::from((us[k] as u32).wrapping_sub(us[k - 1] as u32) as i32) * 1000;
    }
    let index: HashMap<u32, usize> = us.iter().enumerate().map(|(k, &u)| (u as u32, k)).collect();

    let calibration = Calibration::read(env("PF_HANDS_CALIBRATION").as_ref()).unwrap();
    let headset = Arc::new(Headset::new());
    let hands = Hands::new(headset.clone(), calibration).expect("the library takes the rig");
    let first_tick = zero + ORIGIN_NS;
    let run = run(&env("PF_HANDS_RECORDING"), &headset, &hands, first_tick);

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
    let status = hands.status();
    println!(
        "{} light reports solved; placed left {} right {}; {unknown} placed exposures the judge did not keep",
        status.exposures, run.placed[0].len(), run.placed[1].len()
    );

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
        "fast part: placed in {share:.1} % of the exposures where five lights show, {of_all:.1} % of all (proof's tool, confirmed poses: {:.1} % and {:.1} %; proof's library through the six calls: {SEEN_SHOWN} % and 78.9 %)",
        tool["fast_found_where_shown"].as_f64().unwrap(),
        tool["fast_found_of_all"].as_f64().unwrap()
    );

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

    // Returns: a hand held where it was last placed, then placed again.
    for h in 0..2 {
        let (mut jumps, mut turns, mut long) = (Vec::new(), Vec::new(), 0);
        let mut held_since = None;
        let mut before: Option<Place> = None;
        for (now, places) in &run.asked {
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
    assert!(run.past.1 * 100 >= run.past.0 * 99);
    assert!(percentile(&mut off, 0.5) < 0.1);

    if let Ok(dir) = std::env::var("PF_HANDS_OUT") {
        write_run(&dir, &run, zero);
    }
    assert_eq!(quick, late.len(), "every raise found within 0.5 s");
    assert!(
        (share - SEEN_SHOWN).abs() <= 1.0,
        "fast part {share:.1} %, the proof's library {SEEN_SHOWN} %"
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
