//! Every scene of the controllers dumps, walked without a file written: no focus plate is cut by
//! its clip or its canvas, and every scene draws. The walk is the dumps' own scenes, so a scene
//! added to a dump is held here too.

use super::{dump_sides_board as board, dump_sides_map as map, dump_sides_window as window};
use crate::dump::Dump;
use std::sync::Mutex;

/// The sides walked, px and scale: deck-quarter, least-quarter, least-half, deck, tv-quarter,
/// each end of its family. The walk leaves out deck-half, deck-stacked, tv, tv-half and
/// tv-stacked: Skia's glyph cache takes one thread at a time, and all ten take two minutes.
const SIDES: [((i32, i32), Option<f64>); 5] = [
    ((640, 400), Some(0.9)),
    ((534, 450), Some(0.9)),
    ((534, 450), None),
    ((1280, 800), None),
    ((960, 540), Some(0.9)),
];

/// The windows walked. A window 1068x450 holds two sides at most (`Sides::least`), and its
/// dump's scenes of three and four sides are no window a person meets.
const WINDOWS: [(i32, i32); 3] = [(1280, 800), (1920, 1080), (1068, 900)];

/// One group of scenes at one size.
type Job = Box<dyn FnOnce() + Send>;

fn jobs() -> Vec<Job> {
    let mut jobs: Vec<Job> = Vec::new();
    for (size, scale) in SIDES {
        for group in board::GROUPS {
            jobs.push(Box::new(move || {
                group(&board::Rig::new(Dump::probe(size, scale)));
            }));
        }
        for group in map::GROUPS {
            jobs.push(Box::new(move || {
                group(&map::Rig::new(Dump::probe(size, scale)));
            }));
        }
        jobs.push(Box::new(move || {
            crate::stream_chrome::tests::scenes(&Dump::probe(size, scale));
        }));
    }
    for size in WINDOWS {
        jobs.push(Box::new(move || {
            window::scenes(&map::Rig::new(Dump::probe(size, None)));
        }));
    }
    jobs
}

/// The `dump:` lines of every job, in English with the backdrop skipped, the jobs spread over
/// the machine's threads.
fn walk(jobs: Vec<Job>) -> Vec<String> {
    let queue = Mutex::new(jobs);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let said = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                crate::textprobe::set_bare(true);
                loop {
                    // A guard held across the job would run the jobs one at a time.
                    let Some(job) = queue.lock().unwrap().pop() else {
                        break;
                    };
                    pf_l10n::with_language("en", job);
                    said.lock().unwrap().append(&mut crate::dump::said());
                }
            });
        }
    });
    let mut said = said.into_inner().unwrap();
    said.sort();
    said
}

#[test]
fn no_controllers_scene_cuts_a_focus_plate() {
    let said = walk(jobs());
    assert!(said.is_empty(), "\n{}", said.join("\n"));
}
