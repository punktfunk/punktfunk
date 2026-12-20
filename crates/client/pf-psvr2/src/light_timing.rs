//! When a controller's LEDs flash, so that the headset's cameras see them.
//!
//! The cameras expose for an instant, 60 times a second, and a flash beside that instant is not
//! seen. The **delay** to add to the headset's clock is not known: light reports and Bluetooth
//! reports both take an unknown time to the Mac. So a **search** tries one delay after the other
//! until the headset counts more lights, then half a step to each side, and keeps the middle. A
//! delay once found is the first try of every later search, for either hand.
//!
//! LEDs that got many commands, long flashes and a changing cycle have stayed lit until the
//! controller was switched off (Mac port of Monado, `macos-pssense-6dof-integration.md`). Here a
//! flash is short, the cycle is fixed, and [`Timing::command`] gives a controller at most one
//! command a second, whatever asks for it.
//!
//! One controller is searched for at a time. The other one flashes half a cycle beside the
//! exposures meanwhile, where no camera sees it. "Off" is sent once, at the end.

use std::collections::VecDeque;

use crate::sense::{led_phase, LedBlink};
use crate::Side;

const MS: i64 = 1_000_000;
/// The length of a flash in units of 50 µs: 1.6 ms.
const PULSE: u8 = 32;
/// From one flash to the next in thirds of a nanosecond, 59.94 a second: what Sony's app sends,
/// and the time between two exposures within one part in a million.
const CYCLE: u32 = 50_050_050;
const CYCLE_NS: i64 = CYCLE as i64 / 3;
/// The least time between two commands to one controller.
pub const COMMAND_NS: i64 = 1_000 * MS;
/// Delays a full search tries. They are 1.52 ms apart, less than a flash is long.
const TRIES: i64 = 11;
const TRY_NS: i64 = CYCLE_NS / TRIES;
/// A command's light is in the reports that arrive this long after the controller took it.
pub const LATE_NS: i64 = 60 * MS;
/// Exposures to count before lights are compared.
const ENOUGH: u32 = 10;
/// Lights an exposure that a flash must add to count as seen. One camera that sees a controller
/// well counts six and more.
const CONTRAST: f32 = 3.0;
/// After a search that saw nothing, another controller gets its light, or its search, for this
/// long.
const REST_NS: i64 = 5_000 * MS;

/// A device's clock against the Mac's: the smallest `arrival - device time` of the last
/// [`Clock::WINDOW`] reports. The first estimate is kept until the window is full, and what it was
/// off by stays in every later one, so that a step found early does not move.
#[derive(Default)]
struct Clock {
    window: VecDeque<i64>,
    offset: Option<i64>,
    bias: Option<i64>,
}

impl Clock {
    const WINDOW: usize = 240;

    /// Takes one report. The first estimate waits for `need` of them.
    fn take(&mut self, device_ns: i64, arrival_ns: i64, need: usize) {
        self.window.push_back(arrival_ns - device_ns);
        if self.window.len() > Self::WINDOW {
            self.window.pop_front();
        }
        let least = *self.window.iter().min().expect("a report was just added");
        if self.window.len() == Self::WINDOW {
            let bias = *self
                .bias
                .get_or_insert(self.offset.unwrap_or(least) - least);
            self.offset = Some(least + bias);
        } else if self.offset.is_none() && self.window.len() >= need {
            self.offset = Some(least);
        }
    }

    /// How much later than the fastest report in the window this estimate puts the device's clock.
    fn excess(&self) -> i64 {
        let least = self.window.iter().min().copied();
        self.offset.zip(least).map_or(0, |(o, l)| o - l)
    }
}

/// The exposures, from the light reports.
#[derive(Default)]
struct Exposures {
    clock: Clock,
    last_us: Option<u32>,
    /// The newest one, on the headset's clock without its wraps.
    newest_ns: i64,
    heard_ns: i64,
    gaps_ns: VecDeque<i64>,
}

impl Exposures {
    fn take(&mut self, time_us: u32, arrival_ns: i64) {
        let gap_ns = match self.last_us {
            Some(last) => i64::from(time_us.wrapping_sub(last) as i32) * 1000,
            None => 0,
        };
        if !(0..1000 * MS).contains(&gap_ns) {
            *self = Exposures::default();
        } else if gap_ns > 0 {
            self.gaps_ns.push_back(gap_ns);
            if self.gaps_ns.len() > 60 {
                self.gaps_ns.pop_front();
            }
        }
        self.last_us = Some(time_us);
        self.newest_ns += gap_ns.clamp(0, 1000 * MS);
        self.heard_ns = arrival_ns;
        self.clock.take(self.newest_ns, arrival_ns, 10);
    }

    /// The time from one to the next. `None` without a second of fresh ones.
    fn period_ns(&self, now_ns: i64) -> Option<i64> {
        if self.gaps_ns.len() < 60 || now_ns - self.heard_ns > 500 * MS {
            return None;
        }
        // A report that never came doubles a gap: the mean of the gaps near the median.
        let mut gaps: Vec<i64> = self.gaps_ns.iter().copied().collect();
        gaps.sort_unstable();
        let median = gaps[gaps.len() / 2];
        gaps.retain(|gap| (gap - median).abs() < median / 8);
        Some(gaps.iter().sum::<i64>() / gaps.len().max(1) as i64)
    }
}

/// Lights, and the exposures they are from.
#[derive(Default, Clone, Copy)]
struct Count {
    lights: usize,
    exposures: u32,
}

impl Count {
    fn add(&mut self, lights: usize) {
        self.lights += lights;
        self.exposures += 1;
    }

    fn mean(self) -> f32 {
        self.lights as f32 / self.exposures.max(1) as f32
    }
}

#[derive(Default)]
struct Hand {
    clock: Clock,
    /// The controller's clock in thirds of a microsecond, without its wraps.
    ticks: Option<i64>,
    since_ns: i64,
    /// The delay it flashes at, by its own [`Clock`]. `None` until a search found it.
    delay: Option<i64>,
    /// The delay of the last search that found one, by a clock without [`Clock::excess`]. This and
    /// all below outlive a connection.
    known: Option<i64>,
    misses: i64,
    rest_until_ns: i64,
    told_ns: Option<i64>,
    /// When the controller took the last command.
    taken_ns: Option<i64>,
    sequence: u8,
    /// The last command was a flash.
    flashes: bool,
    /// The last command put the flash beside the exposures.
    aside: bool,
    ended: bool,
}

impl Hand {
    /// Whether reports that arrive now show the last command.
    fn settled(&self, arrival_ns: i64) -> bool {
        !self.flashes || self.taken_ns.is_some_and(|t| arrival_ns >= t + LATE_NS)
    }
}

struct Search {
    side: Side,
    tries: VecDeque<i64>,
    trying: Option<i64>,
    /// Before the first try.
    dark: Count,
    /// The fewest lights an exposure so far. A controller that was not seen goes on flashing at its
    /// last try, so the count before a new search may hold its light.
    least: f32,
    count: Count,
    /// The first delay that was seen, its lights, and when its command went out.
    hit: Option<(i64, f32, i64)>,
    /// From the hit to the middle of the delays that were seen.
    shift: i64,
    story: String,
}

#[derive(Default)]
pub struct Timing {
    exposures: Exposures,
    hands: [Hand; 2],
    search: Option<Search>,
    finishing: bool,
    misfit: bool,
    news: Vec<String>,
}

fn other(side: Side) -> Side {
    match side {
        Side::Left => Side::Right,
        Side::Right => Side::Left,
    }
}

impl Timing {
    /// `delay_ms`: the one an earlier recording found, as its `light` note says.
    pub fn new(delay_ms: Option<f64>) -> Timing {
        let mut timing = Timing::default();
        for hand in &mut timing.hands {
            hand.known = delay_ms.map(|ms| (ms * MS as f64) as i64);
        }
        timing
    }

    /// Takes a light report: how many lights all cameras saw, and the headset's time.
    pub fn exposure(&mut self, lights: usize, time_us: u32, arrival_ns: i64) {
        self.exposures.take(time_us, arrival_ns);
        let Some(search) = &mut self.search else {
            return;
        };
        let beside = &self.hands[other(search.side) as usize];
        // One without a delay was searched for and not seen where it flashes now.
        let unseen = !beside.flashes || beside.delay.is_none();
        let hidden = unseen || beside.aside && beside.settled(arrival_ns);
        if !hidden || !self.hands[search.side as usize].settled(arrival_ns) {
            return;
        }
        match search.trying {
            None => search.dark.add(lights),
            Some(_) => search.count.add(lights),
        }
    }

    /// Takes an input report's `device_ticks`.
    pub fn heard(&mut self, side: Side, device_ticks: u32, arrival_ns: i64) {
        let hand = &mut self.hands[side as usize];
        let ticks = match hand.ticks {
            Some(t) => t + i64::from(device_ticks.wrapping_sub(t as u32) as i32),
            None => {
                hand.since_ns = arrival_ns;
                i64::from(device_ticks)
            }
        };
        hand.ticks = Some(ticks);
        // Half a second of reports: their shortest way is then known to a fraction of a flash.
        hand.clock.take(ticks * 1000 / 3, arrival_ns, 30);
    }

    /// The controller is off.
    pub fn gone(&mut self, side: Side) {
        let hand = &mut self.hands[side as usize];
        (hand.clock, hand.ticks, hand.delay) = (Clock::default(), None, None);
        (hand.flashes, hand.aside) = (false, false);
        hand.rest_until_ns = 0;
        if self.search.as_ref().is_some_and(|s| s.side == side) {
            self.search = None;
        }
    }

    /// The controller took the command with this number.
    pub fn taken(&mut self, side: Side, sequence: u8, at_ns: i64) {
        let hand = &mut self.hands[side as usize];
        if hand.sequence == sequence {
            hand.taken_ns = Some(at_ns);
        }
    }

    /// What happened since the last call, a line for each search that ended.
    pub fn news(&mut self) -> Vec<String> {
        std::mem::take(&mut self.news)
    }

    /// Whether `side` flashes at a delay that was found.
    pub fn found(&self, side: Side) -> bool {
        self.hands[side as usize].delay.is_some()
    }

    /// From now on [`Self::due`] gives only each controller's last command, "off".
    pub fn finish(&mut self) {
        self.finishing = true;
        self.search = None;
    }

    /// After [`Self::finish`]: every controller that flashed got its last command.
    pub fn finished(&self) -> bool {
        self.hands.iter().all(|h| !h.flashes)
    }

    /// The commands to send now. Call it often: the second between two is kept here.
    pub fn due(&mut self, now_ns: i64) -> Vec<(Side, LedBlink)> {
        const BOTH: [Side; 2] = [Side::Left, Side::Right];
        let mut due = Vec::new();
        if self.finishing {
            for side in BOTH {
                if self.hands[side as usize].flashes {
                    let off = self.command(side, led_phase::ALL_OFF, 0, now_ns);
                    due.extend(off.map(|blink| (side, blink)));
                }
            }
            return due;
        }
        if !self.fits(now_ns) {
            self.search = None;
            return due;
        }
        if self.search.is_none() {
            let next = BOTH.into_iter().find(|&s| {
                let h = &self.hands[s as usize];
                h.ticks.is_some() && h.delay.is_none() && now_ns >= h.rest_until_ns
            });
            self.search = next.map(|side| Search {
                side,
                tries: VecDeque::new(),
                trying: None,
                dark: Count::default(),
                least: f32::MAX,
                count: Count::default(),
                hit: None,
                shift: 0,
                story: String::new(),
            });
        }
        if let Some(search) = self.search.take() {
            due.extend(self.go_on(search, now_ns));
        }
        let searched = self.search.as_ref().map(|s| s.side);
        for side in BOTH.into_iter().filter(|&s| searched != Some(s)) {
            if let Some(delay) = self.hands[side as usize].delay {
                let aside = searched.is_some();
                let delay = delay + i64::from(aside) * CYCLE_NS / 2;
                if let Some(blink) = self.flash(side, delay, now_ns) {
                    self.hands[side as usize].aside = aside;
                    due.push((side, blink));
                }
            }
        }
        due
    }

    /// Whether a fresh, steady stream of exposures comes that the fixed cycle can follow: off by
    /// 1 part in 1000, a flash would leave the exposure within a second.
    fn fits(&mut self, now_ns: i64) -> bool {
        let Some(period) = self.exposures.period_ns(now_ns) else {
            return false;
        };
        let misfit = (period - CYCLE_NS).abs() > CYCLE_NS / 2000;
        if misfit && !self.misfit {
            self.news.push(format!(
                "light off: exposures come every {} us, a flash every {}",
                period / 1000,
                CYCLE_NS / 1000
            ));
        }
        self.misfit = misfit;
        !misfit
    }

    /// Judges the delay that was tried for a second and sends the next one.
    fn go_on(&mut self, mut s: Search, now_ns: i64) -> Option<(Side, LedBlink)> {
        let side = s.side;
        let hand = &self.hands[side as usize];
        if s.trying.is_none() {
            if s.dark.exposures < ENOUGH || hand.clock.offset.is_none() {
                self.search = Some(s);
                return None;
            }
            s.tries = self.tries(side);
            s.least = s.dark.mean();
            s.story = format!("dark:{:.1}", s.least);
        }
        if !self.may(side, now_ns) {
            self.search = Some(s);
            return None;
        }
        if let Some(tried) = s.trying {
            let lights = s.count.mean();
            s.least = s.least.min(lights);
            s.story += &format!(" {:.2}:{lights:.1}", tried as f64 / MS as f64);
            match s.hit {
                None if lights >= s.least + CONTRAST => {
                    s.hit = Some((tried, lights, self.hands[side as usize].told_ns?));
                    s.tries = [TRY_NS / 2, -TRY_NS / 2].map(|d| tried + d).into();
                }
                // Both sides seen: the hit is the middle. One: the hit is 0.2 to 0.95 ms off the
                // middle, which a third of a try leaves within half a millisecond.
                Some((hit, best, _)) if lights >= (s.least + best) / 2.0 => {
                    s.shift += (tried - hit).signum() * TRY_NS / 3;
                }
                _ => {}
            }
        }
        if let Some(delay) = s.tries.pop_front() {
            (s.trying, s.count) = (Some(delay), Count::default());
            self.search = Some(s);
            return self.flash(side, delay, now_ns).map(|blink| (side, blink));
        }
        let excess = self.exposures.clock.excess() - self.hands[side as usize].clock.excess();
        let alone = self.hands[other(side) as usize].ticks.is_none();
        let hand = &mut self.hands[side as usize];
        let after = |ns: i64| (ns - hand.since_ns) as f64 * 1e-9;
        let (now, story) = (after(now_ns), s.story);
        let Some((hit, _, hit_ns)) = s.hit else {
            hand.misses += 1;
            hand.rest_until_ns = if alone { now_ns } else { now_ns + REST_NS };
            let line = format!("light hand={side:?} not seen after={now:.1}s {story}");
            self.news.push(line);
            return None;
        };
        let delay = hit + s.shift;
        let known = (delay + excess).rem_euclid(CYCLE_NS);
        let (ms, first) = (known as f64 / MS as f64, after(hit_ns));
        (hand.delay, hand.known, hand.misses) = (Some(delay), Some(known), 0);
        self.news.push(format!(
            "light hand={side:?} delay_ms={ms:.2} first={first:.1}s settled={now:.1}s {story}"
        ));
        None
    }

    /// The delays to try, the nearest to the known one first. All of them when none is known, and
    /// when the known one missed. While that would take the other hand's light for long, it is
    /// three: the known one, and two more that move away with every miss.
    fn tries(&self, side: Side) -> VecDeque<i64> {
        let hand = &self.hands[side as usize];
        let beside = &self.hands[other(side) as usize];
        let known = hand.known.or(beside.known);
        let brief = known.is_some() && (hand.misses == 0 || beside.delay.is_some());
        let excess = self.exposures.clock.excess() - hand.clock.excess();
        let start = known.unwrap_or(0) - excess;
        let further = 1 + hand.misses % (TRIES / 2);
        (0..=TRIES / 2)
            .filter(|&n| !brief || n == 0 || n == further)
            .flat_map(|n| [n, -n].into_iter().take(if n == 0 { 1 } else { 2 }))
            .map(|n| start + n * TRY_NS)
            .collect()
    }

    /// The command to flash `delay` after each exposure.
    fn flash(&mut self, side: Side, delay: i64, now_ns: i64) -> Option<LedBlink> {
        let exposure_ns = self.exposures.newest_ns + self.exposures.clock.offset?;
        let at_ns = exposure_ns + delay - self.hands[side as usize].clock.offset?;
        let blink = self.command(side, led_phase::PRESCAN, (at_ns * 3 / 1000) as u32, now_ns);
        if blink.is_some() {
            self.hands[side as usize].aside = false;
        }
        blink
    }

    fn may(&self, side: Side, now_ns: i64) -> bool {
        let hand = &self.hands[side as usize];
        !hand.ended && hand.told_ns.is_none_or(|t| now_ns - t >= COMMAND_NS)
    }

    /// The one place that makes a command. `None` within a second of the controller's last one,
    /// and for ever after its "off".
    fn command(&mut self, side: Side, phase: u8, position: u32, now_ns: i64) -> Option<LedBlink> {
        if !self.may(side, now_ns) {
            return None;
        }
        let hand = &mut self.hands[side as usize];
        (hand.told_ns, hand.taken_ns) = (Some(now_ns), None);
        hand.sequence = hand.sequence.wrapping_add(1);
        hand.ended = phase == led_phase::ALL_OFF;
        hand.flashes = !hand.ended;
        Some(LedBlink {
            phase,
            sequence: hand.sequence,
            period_id: PULSE,
            cycle_position: position,
            cycle_length: CYCLE,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A headset and two controllers with clocks of their own. Reports take a varying time, and a
    /// controller takes a command 5 to 15 ms after it was due.
    struct World {
        timing: Timing,
        now: i64,
        seed: u32,
        /// From one exposure to the next.
        period: i64,
        /// Per hand: whether it is connected, whether a camera can see it, the light command it
        /// follows, and when the last one was due.
        on: [bool; 2],
        in_view: [bool; 2],
        follows: [Option<LedBlink>; 2],
        told: [Option<i64>; 2],
        offs: [u32; 2],
        arriving: Vec<(i64, Arrival)>,
        exposures: i64,
        reports: i64,
    }

    enum Arrival {
        Light(usize, u32),
        Report(usize, u32),
        Taken(usize, LedBlink),
    }

    impl World {
        fn new(delay_ms: Option<f64>) -> World {
            World::with_period(CYCLE_NS, delay_ms)
        }

        fn with_period(period: i64, delay_ms: Option<f64>) -> World {
            let mut w = World {
                timing: Timing::new(delay_ms),
                now: 5_000 * MS,
                seed: 7,
                period,
                on: [false; 2],
                in_view: [true; 2],
                follows: [None; 2],
                told: [None; 2],
                offs: [0; 2],
                arriving: Vec::new(),
                exposures: 0,
                reports: 0,
            };
            w.run(1500);
            w
        }

        fn random(&mut self, below_ns: i64) -> i64 {
            self.seed = self
                .seed
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            i64::from(self.seed >> 8) % below_ns
        }

        /// The left controller runs 60 parts in a million fast, the right one 40 slow, and the
        /// headset 30 fast. The left one's counter wraps during the test.
        fn ticks(hand: usize, ns: i64) -> i64 {
            let rate = [1.00006, 0.99996][hand];
            (ns as f64 * rate * 3.0 / 1000.0) as i64 + [4_200_000_000, 77][hand]
        }

        fn vts(ns: i64) -> u32 {
            (ns as f64 * 1.00003 / 1000.0) as i64 as u32
        }

        /// Whether a hand's LEDs are on at some moment of the 0.3 ms from `ns`.
        fn lit(&self, hand: usize, ns: i64) -> bool {
            let Some(b) = self.follows[hand].filter(|b| b.phase == led_phase::PRESCAN) else {
                return false;
            };
            let cycle = f64::from(b.cycle_length) / 1000.0;
            let from = Self::ticks(hand, ns + MS * 15 / 100) as u32;
            let past = f64::from(from.wrapping_sub(b.cycle_position) as i32).rem_euclid(cycle);
            past.min(cycle - past) < (f64::from(b.period_id) * 0.025 + 0.15) * 3000.0
        }

        /// Runs for `ms`, asks for commands every half of one, and tells in how many of the
        /// exposures each hand was lit. Every command must keep the rules.
        fn run(&mut self, ms: i64) -> [f64; 2] {
            let mut lit = [0; 2];
            let mut all = 0;
            for _ in 0..ms * 2 {
                self.now += MS / 2;
                let now = self.now;
                let exposed = self.exposures * self.period;
                if now >= exposed {
                    self.exposures = now / self.period + 1;
                    if exposed + self.period > now {
                        let seen = |h: usize| self.on[h] && self.in_view[h] && self.lit(h, exposed);
                        let hands = [seen(0), seen(1)];
                        (0..2).for_each(|h| lit[h] += usize::from(hands[h]));
                        all += 1;
                        let lights = 2 + hands.iter().filter(|h| **h).count() * 9;
                        let at = now + 8 * MS + self.random(4 * MS);
                        let seen = Arrival::Light(lights, Self::vts(exposed));
                        self.arriving.push((at, seen));
                    }
                }
                if now >= self.reports * 16 * MS {
                    self.reports = now / (16 * MS) + 1;
                    let on = self.on;
                    for h in (0..2).filter(|&h| on[h]) {
                        let at = now + 4 * MS + self.random(13 * MS);
                        let report = Arrival::Report(h, Self::ticks(h, now) as u32);
                        self.arriving.push((at, report));
                    }
                }
                for (side, blink) in self.timing.due(now) {
                    let h = side as usize;
                    let gap = self.told[h].replace(now).map_or(COMMAND_NS, |t| now - t);
                    assert!(gap >= COMMAND_NS, "{side:?} again after {gap} ns");
                    assert_eq!((blink.period_id, blink.cycle_length), (32, 50_050_050));
                    assert_eq!(self.offs[h], 0, "a command after the last one");
                    self.offs[h] += u32::from(blink.phase == led_phase::ALL_OFF);
                    let at = now + 5 * MS + self.random(10 * MS);
                    self.arriving.push((at, Arrival::Taken(h, blink)));
                }
                self.arriving.sort_by_key(|a| a.0);
                while self.arriving.first().is_some_and(|a| a.0 <= now) {
                    let side = |h| [Side::Left, Side::Right][h];
                    match self.arriving.remove(0) {
                        (at, Arrival::Light(n, us)) => self.timing.exposure(n, us, at),
                        (at, Arrival::Report(h, t)) => self.timing.heard(side(h), t, at),
                        (at, Arrival::Taken(h, blink)) => {
                            self.follows[h] = Some(blink);
                            self.timing.taken(side(h), blink.sequence, at);
                        }
                    }
                }
            }
            lit.map(|l| f64::from(l as u32) / f64::from(all.max(1)))
        }

        /// Switches a hand on and tells when it was first lit and when its delay was found, in
        /// ms.
        fn switch_on(&mut self, hand: usize) -> (i64, i64) {
            self.on[hand] = true;
            let mut first = None;
            for ms in (0..20_000).step_by(20) {
                if self.run(20)[hand] > 0.0 {
                    first.get_or_insert(ms);
                }
                if self.timing.found([Side::Left, Side::Right][hand]) {
                    return (first.unwrap(), ms);
                }
            }
            panic!("not found: {:?}", self.timing.news());
        }
    }

    #[test]
    fn both_hands_are_found_and_stay_lit_while_the_clocks_drift() {
        let mut w = World::new(None);
        let (_, left) = w.switch_on(0);
        assert!(left < 14_500, "every delay tried: {left} ms");
        let (first, right) = w.switch_on(1);
        assert!(
            first < 1_500 && right < 5_000,
            "by the left one's delay: {first} {right}"
        );
        w.run(1_100);
        // Five minutes: the clocks of left and headset move 9 ms apart.
        for minute in 0..5 {
            let lit = w.run(60_000);
            assert!(lit.iter().all(|&l| l > 0.999), "minute {minute}: {lit:?}");
        }
        assert_eq!(w.timing.news().len(), 2);
    }

    #[test]
    fn a_found_delay_holds_wherever_in_the_cycle_the_search_starts() {
        for n in 0..34 {
            let mut w = World::new(Some(f64::from(n) * 0.49));
            w.seed += n * 7919;
            w.switch_on(0);
            w.run(1_100);
            let lit = w.run(10_000)[0];
            assert!(lit > 0.99, "{n}: {lit} {:?}", w.timing.news());
        }
    }

    #[test]
    fn a_delay_from_an_earlier_recording_lights_a_controller_within_a_second() {
        let mut w = World::new(None);
        w.switch_on(0);
        let news = w.timing.news().pop().unwrap();
        let ms = news.split_once("delay_ms=").unwrap().1.split(' ').next();
        let known: f64 = ms.unwrap().parse().unwrap();
        for seed in 0..30 {
            let mut w = World::new(Some(known));
            w.run(seed * 7);
            w.seed += seed as u32 * 7919;
            let (first, found) = w.switch_on(seed as usize % 2);
            assert!(first < 1_000 && found < 4_000, "{seed}: {first} {found}");
        }
    }

    #[test]
    fn a_hand_out_of_view_leaves_the_other_one_half_of_the_time() {
        let mut w = World::new(None);
        w.switch_on(0);
        w.on = [true; 2];
        w.in_view = [true, false];
        let lit = w.run(60_000)[0];
        assert!((0.45..0.8).contains(&lit), "{lit}");
        assert!(!w.timing.found(Side::Right));
        w.in_view = [true; 2];
        w.run(13_000);
        assert!(w.timing.found(Side::Right));
    }

    #[test]
    fn a_hand_that_was_not_seen_keeps_neither_hand_from_its_light() {
        for delay_ms in [None, Some(3.0)] {
            let mut w = World::new(delay_ms);
            w.on = [true; 2];
            w.in_view = [false, true];
            w.run(45_000);
            assert!(w.timing.found(Side::Right), "{:?}", w.timing.news());
            w.in_view = [true; 2];
            w.run(20_000);
            assert!(w.timing.found(Side::Left), "{:?}", w.timing.news());
            // Both unseen for a while, then both there.
            let mut w = World::new(delay_ms);
            w.on = [true; 2];
            w.in_view = [false; 2];
            w.run(60_000);
            w.in_view = [true; 2];
            w.run(60_000);
            let found = [Side::Left, Side::Right].map(|s| w.timing.found(s));
            assert_eq!(found, [true; 2], "{:?}", w.timing.news());
        }
    }

    #[test]
    fn a_controller_that_comes_back_is_found_by_its_own_delay() {
        let mut w = World::new(None);
        w.switch_on(0);
        w.on[0] = false;
        w.follows[0] = None;
        w.run(50);
        w.timing.gone(Side::Left);
        assert!(!w.timing.found(Side::Left));
        w.run(2_000);
        let (first, found) = w.switch_on(0);
        assert!(first < 1_500 && found < 5_000, "{first} {found}");
    }

    #[test]
    fn a_caller_that_asks_too_often_is_refused() {
        let mut t = Timing::default();
        let on = led_phase::PRESCAN;
        assert!(t.command(Side::Left, on, 0, 0).is_some());
        for ns in [0, 1, MS, COMMAND_NS - 1] {
            assert_eq!(t.command(Side::Left, on, 0, ns), None);
            assert_eq!(t.command(Side::Left, led_phase::ALL_OFF, 0, ns), None);
        }
        assert!(
            t.command(Side::Right, on, 0, 1).is_some(),
            "each has its own second"
        );
        // Switched off and on again, it is the same controller.
        t.gone(Side::Left);
        assert_eq!(t.command(Side::Left, on, 0, COMMAND_NS - 1), None);
        assert!(t.command(Side::Left, on, 0, COMMAND_NS).is_some());
    }

    #[test]
    fn the_end_is_one_off_for_each_controller_then_nothing() {
        for after in [0, 300, 999, 1_700] {
            let mut w = World::new(None);
            w.switch_on(0);
            w.switch_on(1);
            w.run(after);
            w.timing.finish();
            w.run(1_000);
            assert!(w.timing.finished(), "{after}");
            w.run(5_000);
            assert_eq!(w.offs, [1, 1]);
        }
        // One that never got a command gets none at the end.
        let mut w = World::new(None);
        w.on = [true; 2];
        w.run(100);
        w.timing.finish();
        assert!(w.timing.finished());
        w.run(3_000);
        assert_eq!(w.told, [None, None]);
    }

    #[test]
    fn no_command_without_exposures_that_fit_the_cycle() {
        let mut w = World::new(None);
        w.on = [true; 2];
        // The light reports end: nobody hears the clock any more.
        assert!(w.timing.due(w.now + 600 * MS).is_empty());
        // 60 a second, not 59.94.
        let mut w = World::with_period(16_666_667, None);
        w.on = [true; 2];
        w.run(5_000);
        assert_eq!(w.told, [None, None]);
        let news = w.timing.news();
        assert_eq!(
            news,
            ["light off: exposures come every 16667 us, a flash every 16683"]
        );
    }
}
