//! One log line every 10 s for each controller that is connected, or was in those 10 s, and only
//! while light reports arrive: how its reports came, how often the cameras placed its hand, and what kept them from it.

use std::fmt;
use std::time::Duration;

use super::light_log::name;
use super::sys::Counts;
use crate::{Side, CAMERAS};

const EVERY_NS: i64 = 10_000_000_000;
/// A controller reports every 15 ms. This long without a report is a gap.
const GAP_NS: i64 = 100_000_000;
/// The headset takes 60 exposures a second, so 10 s of them fit.
const SOLVES: usize = 1024;

/// What became of one hand.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Places {
    /// Exposures that placed it, and of them those out of reach of the head, which are not used.
    pub(super) seen: u32,
    pub(super) far: u32,
    /// Times it was found again after it was shown held, and the furthest it then was from where it
    /// was held, metres.
    pub(super) returns: u32,
    pub(super) jump_m: f32,
    pub(super) solver: Counts,
    /// Solved exposures in which its controller turned faster than one that lies still.
    pub(super) moving: u32,
    /// The lights that no hand's place explains, while its flash was at its own place and while it
    /// looked beside it. They are the room's, and those of a hand that is seen and not placed.
    pub(super) left_over: [LeftOver; 2],
}

/// Lights of some exposures.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct LeftOver {
    lights: i64,
    of: u32,
}

/// Counts one solved exposure. `lights`: of each camera in it. `moves`: which controllers turned.
/// `at_look`: whether each one's flash looked beside its place, `None` when it was at neither.
pub(super) fn count(
    places: &mut [Places; 2],
    lights: [u32; CAMERAS],
    moves: [bool; 2],
    at_look: [Option<bool>; 2],
) {
    // The last exposure's second solve is in these counts too, so one difference can be below zero.
    let explained: u32 = places.iter().map(|p| p.solver.matched).sum();
    let left = i64::from(lights.iter().sum::<u32>()) - i64::from(explained);
    for (i, place) in places.iter_mut().enumerate() {
        place.moving += u32::from(moves[i]);
        if let Some(look) = at_look[i] {
            let sum = &mut place.left_over[usize::from(look)];
            sum.lights += left;
            sum.of += 1;
        }
    }
}

impl std::ops::AddAssign for Places {
    fn add_assign(&mut self, more: Places) {
        self.seen += more.seen;
        self.far += more.far;
        self.returns += more.returns;
        self.jump_m = self.jump_m.max(more.jump_m);
        self.solver += more.solver;
        self.moving += more.moving;
        for (sum, more) in self.left_over.iter_mut().zip(more.left_over) {
            sum.lights += more.lights;
            sum.of += more.of;
        }
    }
}

/// One hand since the last line.
#[derive(Clone, Copy, Default)]
struct Hand {
    /// The newest report, from before the last line too. `None` once the controller left.
    heard_ns: Option<i64>,
    reports: u32,
    gaps: u32,
    longest_gap_ns: i64,
    /// When the hand was last placed within reach, or its controller came if that is later. `None`
    /// once the controller left.
    seen_ns: Option<i64>,
    longest_unseen_ns: i64,
    places: Places,
}

/// What is counted for the next lines.
pub(super) struct TrackingLog {
    /// When the last lines were due.
    last_ns: Option<i64>,
    hands: [Hand; 2],
    /// The headset's number of the newest exposure that arrived.
    exposure: Option<u32>,
    missed: u32,
    /// Exposures solved, and the lights each camera had in them.
    of: u32,
    lights: [u32; CAMERAS],
    /// How long each solve took, [`SOLVES`] of them at most: no push allocates.
    solves: Vec<Duration>,
}

/// One line. What is counted is counted since the line before.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Line {
    side: Side,
    /// The time the line is about: longer than 10 s when no light report came for a while.
    window_ns: i64,
    reports: u32,
    /// A silence that still goes on is in it, and counts as a gap once it ends.
    longest_gap_ns: i64,
    gaps: u32,
    places: Places,
    of: u32,
    /// Exposures whose lights never arrived: lost on the cable, or dropped by a busy app.
    missed: u32,
    /// Of both controllers and the room.
    lights: [u32; CAMERAS],
    /// The median and the longest first solve. A second one, from the motion path, is not timed.
    solves: Option<(Duration, Duration)>,
    /// How long ago the cameras last placed the hand, `None` once its controller left, and the
    /// longest stretch without. Time before the controller came is not in them.
    unseen_ns: Option<i64>,
    longest_unseen_ns: i64,
}

impl TrackingLog {
    pub(super) fn new() -> TrackingLog {
        TrackingLog {
            last_ns: None,
            hands: Default::default(),
            exposure: None,
            missed: 0,
            of: 0,
            lights: [0; CAMERAS],
            solves: Vec::with_capacity(SOLVES),
        }
    }

    /// The controller of `side` reported at `at_ns`.
    pub(super) fn report(&mut self, side: Side, at_ns: i64) {
        let hand = &mut self.hands[side as usize];
        hand.reports += 1;
        if let Some(before) = hand.heard_ns.replace(at_ns) {
            hand.gaps += u32::from(at_ns - before > GAP_NS);
            hand.longest_gap_ns = hand.longest_gap_ns.max(at_ns - before);
        } else {
            hand.seen_ns = Some(at_ns);
        }
    }

    /// The controller of `side` left: what comes before its next report is no gap.
    pub(super) fn gone(&mut self, side: Side) {
        let hand = &mut self.hands[side as usize];
        (hand.heard_ns, hand.seen_ns) = (None, None);
    }

    /// The lights of the exposure that the headset numbers `number` arrived. `solve`: how long its
    /// solve took and the lights of each camera in it, when it was solved.
    pub(super) fn exposure(&mut self, number: u32, solve: Option<(Duration, [u32; CAMERAS])>) {
        if let Some(before) = self.exposure.replace(number) {
            // A step back is a new count, not a gap.
            if let on @ 2..0x8000_0000 = number.wrapping_sub(before) {
                self.missed += on - 1;
            }
        }
        if let Some((took, lights)) = solve {
            self.of += 1;
            for (sum, more) in self.lights.iter_mut().zip(lights) {
                *sum += more;
            }
            if self.solves.len() < SOLVES {
                self.solves.push(took);
            }
        }
    }

    /// The lines due at `now_ns`. `places`: what became of each hand since the call before.
    pub(super) fn lines(&mut self, now_ns: i64, places: [Places; 2]) -> Vec<Line> {
        for (hand, more) in self.hands.iter_mut().zip(places) {
            hand.places += more;
            if let Some(at) = &mut hand.seen_ns {
                hand.longest_unseen_ns = hand.longest_unseen_ns.max(now_ns - *at);
                if more.seen > more.far {
                    *at = now_ns;
                }
            }
        }
        let window_ns = now_ns - *self.last_ns.get_or_insert(now_ns);
        if window_ns < EVERY_NS {
            return Vec::new();
        }
        self.last_ns = Some(now_ns);
        self.solves.sort_unstable();
        let median = self.solves.get(self.solves.len() / 2).copied();
        let solves = median.zip(self.solves.last().copied());
        self.solves.clear();
        let missed = std::mem::take(&mut self.missed);
        let of = std::mem::take(&mut self.of);
        let lights = std::mem::take(&mut self.lights);
        let mut lines = Vec::new();
        for (i, side) in [Side::Left, Side::Right].into_iter().enumerate() {
            let hand = self.hands[i];
            self.hands[i] = Hand {
                heard_ns: hand.heard_ns,
                seen_ns: hand.seen_ns,
                ..Hand::default()
            };
            if hand.reports == 0 && hand.heard_ns.is_none() {
                continue;
            }
            let silent_ns = hand.heard_ns.map_or(0, |at| now_ns - at);
            lines.push(Line {
                side,
                window_ns,
                reports: hand.reports,
                longest_gap_ns: hand.longest_gap_ns.max(silent_ns),
                gaps: hand.gaps,
                places: hand.places,
                of,
                missed,
                lights,
                solves,
                unseen_ns: hand.seen_ns.map(|at| now_ns - at),
                longest_unseen_ns: hand.longest_unseen_ns,
            });
        }
        lines
    }
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        let mean = |sum: u32, of: u32| match of {
            0 => "none".into(),
            _ => format!("{:.1}", f64::from(sum) / f64::from(of)),
        };
        let solves = self.solves.map_or("none".into(), |(median, longest)| {
            format!("{:.1}/{:.1}", ms(median), ms(longest))
        });
        let unseen = (self.unseen_ns).map_or("none".into(), |ns| (ns / 1_000_000).to_string());
        let Places {
            seen,
            far,
            returns,
            jump_m,
            solver: n,
            moving,
            left_over,
        } = self.places;
        let left_over = left_over.map(|sum| match sum.of {
            0 => "none".into(),
            of => format!("{:.1}", sum.lights.max(0) as f64 / f64::from(of)),
        });
        write!(
            f,
            "hand={} reports={} longest_gap_ms={} gaps={} seen={seen} of={} far={far} missed={} \
             solve_ms={solves} lights={} matched={} unseen_ms={unseen} longest_unseen_ms={} \
             returns={returns} jump_mm={:.0} searches={} found={} out_of_budget={} no_candidate={} \
             bad_fit={} low_coverage={} rival={} unconfirmed={} filter_refused={} \
             moving={moving} left_over={} slip={} secs={:.1}",
            name(self.side),
            self.reports,
            self.longest_gap_ns / 1_000_000,
            self.gaps,
            self.of,
            self.missed,
            self.lights.map(|sum| mean(sum, self.of)).join("/"),
            mean(n.matched, n.poses),
            self.longest_unseen_ns / 1_000_000,
            jump_m * 1e3,
            n.searches,
            n.found,
            n.out_of_budget,
            n.no_candidate,
            n.bad_fit,
            n.low_coverage,
            n.rival,
            n.unconfirmed,
            n.filter_refused,
            left_over.join("/"),
            n.slip,
            self.window_ns as f64 / 1e9,
        )
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const MS: i64 = 1_000_000;
    fn none() -> [Places; 2] {
        Default::default()
    }

    fn texts(log: &mut TrackingLog, at_ms: i64, places: [Places; 2]) -> Vec<String> {
        let lines = log.lines(at_ms * MS, places);
        lines.iter().map(Line::to_string).collect()
    }

    /// What a line says of `key`.
    pub(in crate::hands) fn number<'a>(line: &'a str, key: &str) -> &'a str {
        let at = line.find(&format!(" {key}=")).expect(key) + key.len() + 2;
        line[at..].split(' ').next().unwrap()
    }

    /// The start of a line, about the reports.
    fn reports_of(line: &str) -> &str {
        line.split(" seen=").next().unwrap()
    }

    /// Everything counts from the line before.
    #[test]
    fn a_line_comes_every_ten_seconds() {
        let mut log = TrackingLog::new();
        assert!(texts(&mut log, 0, none()).is_empty());
        for n in 0..652 {
            log.report(Side::Right, n * 15 * MS);
        }
        for n in 0..599 {
            // The numbers 100 and 101 never come, and the count starts over at the 400th.
            let number = match n {
                ..100 => n,
                100..400 => n + 2,
                _ => n - 400,
            };
            let us = match n {
                300 => 6_449,
                301 => 400,
                _ => 2_100,
            };
            log.exposure(
                number,
                (n > 0).then(|| (Duration::from_micros(us), [9, 7, 1, 0])),
            );
            let hand = Places {
                seen: u32::from(n > 27),
                far: u32::from(n == 598),
                returns: u32::from(n % 200 == 100),
                jump_m: if n == 300 { 0.1836 } else { 0.02 },
                solver: Counts {
                    poses: 1,
                    matched: 11 + n % 2,
                    searches: 2,
                    found: u32::from(n < 40),
                    out_of_budget: u32::from(n < 5),
                    no_candidate: u32::from(n < 50),
                    bad_fit: u32::from(n < 6),
                    low_coverage: u32::from(n < 7),
                    rival: u32::from(n < 8),
                    unconfirmed: u32::from(n < 9),
                    filter_refused: u32::from(n < 10),
                    slip: u32::from(n < 11),
                },
                ..Places::default()
            };
            let mut places = [Places::default(), hand];
            let at_look = match n {
                ..100 => None,
                100..500 => Some(false),
                _ => Some(true),
            };
            count(&mut places, [9, 7, 1, 0], [true, n < 20], [None, at_look]);
            let at_ms = 100 + i64::from(n) * 16;
            assert!(texts(&mut log, at_ms, places).is_empty());
        }
        assert!(texts(&mut log, 9_792, none()).is_empty());
        log.report(Side::Right, 9_990 * MS);
        assert_eq!(
            texts(&mut log, 10_000, none()),
            [
                "hand=right reports=653 longest_gap_ms=225 gaps=1 seen=571 of=598 far=1 missed=2 \
              solve_ms=2.1/6.4 lights=9.0/7.0/1.0/0.0 matched=11.5 unseen_ms=348 \
              longest_unseen_ms=548 returns=3 jump_mm=184 searches=1198 found=40 out_of_budget=5 \
              no_candidate=50 bad_fit=6 low_coverage=7 rival=8 unconfirmed=9 filter_refused=10 \
              moving=20 left_over=5.5/5.5 slip=11 secs=10.0"
            ]
        );
        log.report(Side::Right, 10_005 * MS);
        assert!(texts(&mut log, 19_999, none()).is_empty());
        log.report(Side::Right, 19_999 * MS);
        assert_eq!(
            texts(&mut log, 20_000, none()),
            [
                "hand=right reports=2 longest_gap_ms=9994 gaps=1 seen=0 of=0 far=0 missed=0 \
              solve_ms=none lights=none/none/none/none matched=none unseen_ms=10348 \
              longest_unseen_ms=10348 returns=0 jump_mm=0 searches=0 found=0 out_of_budget=0 \
              no_candidate=0 bad_fit=0 low_coverage=0 rival=0 unconfirmed=0 filter_refused=0 \
              moving=0 left_over=none/none slip=0 secs=10.0"
            ]
        );
    }

    /// Lights of a hand that is placed are explained, whichever hand it is. Those of one that is
    /// not are left over, at its flash's place or at a look.
    #[test]
    fn lights_that_no_place_explains_are_left_over() {
        let mut log = TrackingLog::new();
        texts(&mut log, 0, none());
        log.report(Side::Left, 0);
        log.report(Side::Right, 0);
        for n in 0..600 {
            let look = n % 4 == 1;
            let mut places = none();
            places[1].solver.matched = 20;
            // The left hand is lit at a look only, and nothing places it.
            let lights = [12, 9, if look { 14 } else { 0 }, 1];
            count(
                &mut places,
                lights,
                [false, true],
                [Some(look), Some(false)],
            );
            assert!(texts(&mut log, 1 + n * 16, places).is_empty());
        }
        let lines = texts(&mut log, 10_000, none());
        let told = |line: &str| ["moving", "left_over"].map(|key| number(line, key).to_string());
        assert_eq!(told(&lines[0]), ["0", "2.0/16.0"]);
        assert_eq!(told(&lines[1]), ["600", "5.5/none"]);
    }

    /// A stretch without a place counts from the last one within reach, or from when the controller
    /// came, and whole in the line of its end.
    #[test]
    fn a_stretch_without_a_place_is_told() {
        let seen = |far| Places {
            seen: 1,
            far,
            ..Places::default()
        };
        let mut log = TrackingLog::new();
        texts(&mut log, 0, [seen(0); 2]);
        log.report(Side::Left, 2_000 * MS);
        texts(&mut log, 5_000, [seen(0); 2]);
        texts(&mut log, 5_017, [seen(0); 2]);
        texts(&mut log, 9_000, [seen(1); 2]);
        let told = |log: &mut TrackingLog, at_ms, places| {
            let lines = texts(log, at_ms, places);
            assert_eq!(lines.len(), 1);
            ["unseen_ms", "longest_unseen_ms"].map(|key| number(&lines[0], key).to_string())
        };
        assert_eq!(told(&mut log, 10_000, none()), ["4983", "4983"]);
        texts(&mut log, 11_017, [seen(0); 2]);
        assert_eq!(told(&mut log, 20_000, [seen(0); 2]), ["0", "8983"]);
        texts(&mut log, 21_000, none());
        log.gone(Side::Left);
        texts(&mut log, 25_000, [seen(0); 2]);
        log.report(Side::Left, 29_000 * MS);
        assert_eq!(told(&mut log, 30_000, none()), ["1000", "1000"]);
        log.gone(Side::Left);
        assert_eq!(texts(&mut log, 40_000, none()), Vec::<String>::new());
        log.report(Side::Left, 41_000 * MS);
        log.gone(Side::Left);
        assert_eq!(told(&mut log, 50_000, none()), ["none", "0"]);
    }

    /// 100 ms between two reports are no gap yet. A silence is in each line while it goes on, and
    /// counts once.
    #[test]
    fn a_silence_counts_once_and_when_it_ends() {
        let mut log = TrackingLog::new();
        texts(&mut log, 0, none());
        log.report(Side::Left, 100 * MS);
        log.report(Side::Left, 200 * MS);
        for (at_ms, silent_ms, reports) in [(10_000, 9_800, 2), (20_000, 19_800, 0)] {
            let line = format!("hand=left reports={reports} longest_gap_ms={silent_ms} gaps=0");
            assert_eq!(reports_of(&texts(&mut log, at_ms, none())[0]), line);
        }
        log.report(Side::Left, 21_200 * MS);
        log.report(Side::Left, 29_990 * MS);
        log.report(Side::Left, 30_000 * MS);
        let line = "hand=left reports=3 longest_gap_ms=21000 gaps=2";
        assert_eq!(reports_of(&texts(&mut log, 30_000, none())[0]), line);
        // No light report for 15 s: the line says how long it is about.
        assert_eq!(number(&texts(&mut log, 45_000, none())[0], "secs"), "15.0");
    }

    /// One that left has a last line for the time it was there, and none after it. Its time away
    /// is no gap.
    #[test]
    fn a_controller_that_left_has_no_line() {
        let mut log = TrackingLog::new();
        assert!(texts(&mut log, 0, none()).is_empty());
        assert!(texts(&mut log, 10_000, none()).is_empty(), "none came yet");
        for at_ms in [11_000, 11_015, 11_030] {
            log.report(Side::Left, at_ms * MS);
        }
        log.gone(Side::Left);
        let there = "hand=left reports=3 longest_gap_ms=15 gaps=0";
        assert_eq!(reports_of(&texts(&mut log, 20_000, none())[0]), there);
        assert!(texts(&mut log, 30_000, none()).is_empty());
        for at_ms in [39_970, 39_985, 40_000] {
            log.report(Side::Left, at_ms * MS);
        }
        assert_eq!(reports_of(&texts(&mut log, 40_000, none())[0]), there);
    }

    /// More solves than fit take no more room.
    #[test]
    fn the_solves_kept_have_a_limit() {
        let mut log = TrackingLog::new();
        let room = log.solves.capacity();
        for n in 0..2 * SOLVES as u32 {
            log.exposure(n, Some((Duration::from_millis(1), [0; CAMERAS])));
        }
        assert_eq!((log.solves.len(), log.solves.capacity()), (SOLVES, room));
    }
}
