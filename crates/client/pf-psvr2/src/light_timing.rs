//! When a controller's LEDs flash, so that the headset's cameras see them.
//!
//! The cameras expose for an instant, 60 times a second, and a flash beside that instant is not
//! seen. The headset's clock comes from its motion packets: a light report arrives the later the
//! more lights it holds. The **delay** to add to an exposure is not known, as Bluetooth takes an
//! unknown time. A **search** tries one delay after the other until the headset counts more
//! lights, then half a step to each side, and keeps the middle. Each hand has its own delay, and
//! it is the first try of that hand's later searches.
//!
//! LEDs that got many commands, long flashes and a changing cycle have stayed lit until the
//! controller was switched off (Mac port of Monado, `macos-pssense-6dof-integration.md`). Here a
//! flash is short, the cycle is fixed, and [`Timing::command`] gives a controller at most one
//! command a second, whatever asks for it.
//!
//! One controller is searched for at a time. The other one flashes half a cycle beside the
//! exposures meanwhile, where no camera sees it. "Off" goes at the end, again each second until
//! the controller took it, [`OFFS`] times at most.

use std::collections::VecDeque;
use std::ops::Range;

use crate::sense::{led_phase, LedBlink};
use crate::Side;

const MS: i64 = 1_000_000;
/// The length of a flash in units of 50 µs: 1.6 ms, longer than one step of a search (1.52 ms)
/// and inside the 1 to 2.1 ms that Monado's driver uses.
const PULSE: u8 = 32;
/// From one flash to the next in thirds of a nanosecond: 1001/60 ms, the time between two
/// exposures of the headset's cameras (16,683,351 ns measured on the headset's clock). A controller
/// counts it on its own clock, about 6 in a million apart, so more digits would be noise.
const CYCLE: u32 = 50_050_000;
const CYCLE_NS: i64 = CYCLE as i64 / 3;
/// The least time between two commands to one controller.
pub const COMMAND_NS: i64 = 1_000 * MS;
/// How often "off" goes to a controller that does not take it.
pub const OFFS: u32 = 3;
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

/// The least ways of a clock are kept per quarter second.
const SLOT_NS: i64 = 250 * MS;
/// A Bluetooth report that took the shortest way can be 10 s apart from the next one.
const HAND_WINDOW_NS: i64 = 30_000 * MS;
/// A new Bluetooth connection starts with a burst: a report each 1 to 2 ms for up to 140 ms, 1 to
/// 2.5 ms faster than any later one. Taken as they come, they put the first try beside the light,
/// and move the flash out of it when they leave the window. So they count as 2 ms slower. Later
/// reports are made 15 ms apart.
const BURST_NS: i64 = 150 * MS;
const BURST_GAP_NS: i64 = 8 * MS;
const BURST_FASTER_NS: i64 = 2 * MS;
/// A controller's first estimate is 0 to 1.8 ms late, and as a rule good after this time.
const YOUNG_NS: i64 = 8_000 * MS;
const YOUNG_LATE_NS: i64 = MS * 8 / 10;
/// The clocks' own noise moves a flash by less than this. A Bluetooth link that changes can move it
/// by more, out of the light.
const MOVED_NS: i64 = MS / 2;
/// How long the place of a flash that was seen counts. Two devices' clocks run 0.2 ms apart
/// meanwhile.
const GOOD_NS: i64 = 30_000 * MS;
/// A controller's clock in thirds of a microsecond, about 52 days. One that counts further starts
/// again, so that the sums on its time stay far from the ends of an `i64`.
const FAR_TICKS: i64 = 3 * (1 << 52) / 1000;
/// The delays [`Timing::new`] takes, in ms: one cycle and a little more.
pub const DELAYS_MS: Range<f64> = 0.0..17.0;

/// A device's clock against the Mac's: the smallest `arrival - device time` of the last
/// `window_ns`. The first estimate is kept until the window is full, and what it was off by stays
/// in every later one, so that a delay found early does not move.
pub(crate) struct Clock {
    window_ns: i64,
    /// Reports to wait for before the first estimate, and how many came.
    need: u32,
    reports: u32,
    /// The number of a slot and its smallest difference.
    slots: VecDeque<(i64, i64)>,
    /// The first and the newest arrival.
    heard_ns: Option<(i64, i64)>,
    offset: Option<i64>,
    bias: Option<i64>,
}

impl Default for Clock {
    fn default() -> Self {
        // Four tenths of a second of reports.
        Clock::new(HAND_WINDOW_NS, 24)
    }
}

impl Clock {
    pub(crate) fn new(window_ns: i64, need: u32) -> Clock {
        Clock {
            window_ns,
            need,
            reports: 0,
            slots: VecDeque::new(),
            heard_ns: None,
            offset: None,
            bias: None,
        }
    }

    pub(crate) fn take(&mut self, device_ns: i64, arrival_ns: i64) {
        let way = arrival_ns - device_ns;
        let slot = arrival_ns / SLOT_NS;
        match self.slots.back_mut() {
            Some((last, least)) if *last == slot => *least = way.min(*least),
            _ => self.slots.push_back((slot, way)),
        }
        while (self.slots.front()).is_some_and(|s| s.0 <= slot - self.window_ns / SLOT_NS) {
            self.slots.pop_front();
        }
        self.heard_ns.get_or_insert((arrival_ns, arrival_ns)).1 = arrival_ns;
        self.reports = self.reports.saturating_add(1);
        let (age, least) = (self.age(), self.least());
        if age >= self.window_ns {
            let bias = self.offset.unwrap_or(least) - least;
            self.offset = Some(least + *self.bias.get_or_insert(bias));
        } else if self.offset.is_none() && self.reports >= self.need {
            self.offset = Some(least);
        }
    }

    fn age(&self) -> i64 {
        self.heard_ns.map_or(0, |(first, last)| last - first)
    }

    fn least(&self) -> i64 {
        self.slots.iter().map(|s| s.1).min().unwrap_or(0)
    }

    /// The fastest `arrival - device time` of the window, robust against one odd report: the
    /// second smallest of the quarter seconds' smallest, or the only one. `None` before any.
    #[cfg(feature = "hands")]
    pub(crate) fn fastest(&self) -> Option<i64> {
        let mut least = [i64::MAX; 2];
        for &(_, way) in &self.slots {
            if way < least[0] {
                least = [way, least[0]];
            } else if way < least[1] {
                least[1] = way;
            }
        }
        match least {
            [i64::MAX, _] => None,
            [only, i64::MAX] => Some(only),
            [_, second] => Some(second),
        }
    }

    /// How much later than the fastest report in the window this estimate puts the device's clock.
    fn excess(&self) -> i64 {
        self.offset.map_or(0, |o| o - self.least())
    }
}

/// Tells a new connection's burst from its later reports, by either of the controller's clocks.
#[derive(Default)]
pub(crate) struct Burst {
    /// When the connection's first report arrived, and the newest report's device time.
    heard_ns: Option<(i64, i64)>,
    on: bool,
}

impl Burst {
    /// Whether this report is of the burst. `None` for a connection's first one, as nothing tells
    /// yet: a [`Clock`] starts with the next.
    pub(crate) fn has(&mut self, device_ns: i64, arrival_ns: i64) -> Option<bool> {
        let since = self.heard_ns.map_or(arrival_ns, |(since, _)| since);
        let (_, last) = self.heard_ns.replace((since, device_ns))?;
        let close = device_ns - last < BURST_GAP_NS;
        self.on = arrival_ns - since < BURST_NS && (self.on || close);
        Some(self.on)
    }
}

/// The exposures, from the light reports, on the headset's clock, from the motion packets.
struct Exposures {
    clock: Clock,
    /// The newest motion packet's time, as sent and without its wraps.
    motion: Option<(u32, i64)>,
    /// The newest exposure, on the same clock.
    newest_ns: Option<i64>,
    heard_ns: i64,
    gaps_ns: VecDeque<i64>,
}

impl Default for Exposures {
    fn default() -> Self {
        Exposures {
            // A fifth of a second: the first packets can be old ones.
            clock: Clock::new(4_000 * MS, 100),
            motion: None,
            newest_ns: None,
            heard_ns: 0,
            gaps_ns: VecDeque::new(),
        }
    }
}

impl Exposures {
    fn motion(&mut self, time_us: u32, arrival_ns: i64) {
        let on = |(us, ns)| (ns, i64::from(time_us.wrapping_sub(us) as i32) * 1000);
        let (mut last_ns, mut step_ns) = self.motion.map_or((0, 0), on);
        if step_ns.abs() > 1_000 * MS {
            *self = Exposures::default();
            (last_ns, step_ns) = (0, 0);
        }
        let ns = last_ns + step_ns;
        self.motion = Some((time_us, ns));
        self.clock.take(ns, arrival_ns);
    }

    fn take(&mut self, time_us: u32, arrival_ns: i64) {
        let (Some((us, ns)), Some(offset)) = (self.motion, self.clock.offset) else {
            return;
        };
        let at_ns = ns + i64::from(time_us.wrapping_sub(us) as i32) * 1000;
        // The first report can be one that an earlier reader left in the headset, hours old.
        if (arrival_ns - at_ns - offset).abs() > 500 * MS {
            return;
        }
        match self.newest_ns.replace(at_ns).map(|last| at_ns - last) {
            Some(gap) if (1..1_000 * MS).contains(&gap) => self.gaps_ns.push_back(gap),
            _ => self.gaps_ns.clear(),
        }
        if self.gaps_ns.len() > 60 {
            self.gaps_ns.pop_front();
        }
        self.heard_ns = arrival_ns;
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
    /// The controller is connected: it was heard, and not said to be gone since. Only one that is
    /// can take an "off".
    here: bool,
    /// The controller's clock in thirds of a microsecond, without its wraps. `None` while silent.
    ticks: Option<i64>,
    since_ns: i64,
    burst: Burst,
    /// The delay it flashes at, by its own [`Clock`]. `None` until a search found it.
    delay: Option<i64>,
    /// Where its last flash was beside an exposure, by the two devices' own clocks.
    place: i64,
    /// The lights since that flash.
    lights: Count,
    /// The lights when nothing of the controller is seen, from its search.
    dark: f32,
    /// The last second that had its light: the flash's place, the lights and when that was.
    good: Option<(i64, f32, i64)>,
    /// The second before this one had its light.
    seen: bool,
    /// For the log, never set back: the lights at its delay, how often [`Timing::step_back`]
    /// moved it, and the searches that ended with something new.
    all: Count,
    steps_back: u32,
    ended: u32,
    /// The delay it had last, by a clock that is not late. This and all below outlive a connection.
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
    /// The controller may be lit: a flash went out, and no "off" was taken since. This outlives a
    /// connection, which a controller can lose while it flashes.
    lit: bool,
    /// "Off" went out this often. After the first one, nothing else goes.
    offs: u32,
}

impl Hand {
    /// Whether reports that arrive now show the last command.
    fn settled(&self, arrival_ns: i64) -> bool {
        !self.flashes || self.taken_ns.is_some_and(|t| arrival_ns >= t + LATE_NS)
    }
}

/// How one controller's light goes, for a log line. The counts only grow.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HandLight {
    /// As [`Timing::delay_ms`], in ns.
    pub delay_ns: Option<i64>,
    /// It flashes at a delay that was found.
    pub found: bool,
    /// The lights an exposure held when its last search saw nothing of it.
    pub dark: f32,
    /// The lights of all cameras in the exposures it flashed for, and how many those were. The
    /// other controller's lights and the room's are among them.
    pub lights: usize,
    pub exposures: u32,
    /// How often the flash went back to where it was last seen.
    pub steps_back: u32,
    /// Searches that ended: each that found it, and the first of those in a row that did not.
    pub searches: u32,
    /// Its fastest way to the Mac less the headset's. Only its changes mean something: both clocks'
    /// starts are in it. It moves evenly, 0.06 ms a minute for each millionth the two clocks run
    /// apart: -0.43 ms for the left controller of a recording, +0.1 for the right. `None` while a
    /// connection's burst is among the reports it is from, its first 30 s.
    pub way_ns: Option<i64>,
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
    /// When the command of the first delay that was seen went out.
    hit_ns: Option<i64>,
    /// That delay and the two or three beside it, with their lights.
    seen: Vec<(i64, f32)>,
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

/// The way from one place in the cycle to another, the shorter one round.
fn around(ns: i64) -> i64 {
    (ns + CYCLE_NS / 2).rem_euclid(CYCLE_NS) - CYCLE_NS / 2
}

fn other(side: Side) -> Side {
    match side {
        Side::Left => Side::Right,
        Side::Right => Side::Left,
    }
}

impl Timing {
    /// `delays_ms`: left and right, as the `light` notes of an earlier recording say. `None` when
    /// one is outside [`DELAYS_MS`].
    pub fn new(delays_ms: [Option<f64>; 2]) -> Option<Timing> {
        let mut timing = Timing::default();
        for (hand, ms) in timing.hands.iter_mut().zip(delays_ms) {
            if ms.is_some_and(|ms| !DELAYS_MS.contains(&ms)) {
                return None;
            }
            hand.known = ms.map(|ms| (ms * MS as f64) as i64);
        }
        Some(timing)
    }

    /// Takes the newest sample's time of a motion packet.
    pub fn motion(&mut self, time_us: u32, arrival_ns: i64) {
        self.exposures.motion(time_us, arrival_ns);
    }

    /// Takes a light report: how many lights all cameras saw, and the headset's time.
    pub fn exposure(&mut self, lights: usize, time_us: u32, arrival_ns: i64) {
        self.exposures.take(time_us, arrival_ns);
        let Some(search) = &mut self.search else {
            for hand in &mut self.hands {
                if hand.delay.is_some() && !hand.aside && hand.settled(arrival_ns) {
                    hand.lights.add(lights);
                    hand.all.add(lights);
                }
            }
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
        if hand.ticks.is_some_and(|t| t.abs() > FAR_TICKS) {
            (hand.ticks, hand.clock) = (None, Clock::default());
        }
        hand.here = true;
        let ticks = match hand.ticks {
            Some(last) => last + i64::from(device_ticks.wrapping_sub(last as u32) as i32),
            None => {
                (hand.since_ns, hand.burst) = (arrival_ns, Burst::default());
                i64::from(device_ticks)
            }
        };
        hand.ticks = Some(ticks);
        let device_ns = ticks * 1000 / 3;
        if let Some(burst) = hand.burst.has(device_ns, arrival_ns) {
            let slower = if burst { BURST_FASTER_NS } else { 0 };
            hand.clock.take(device_ns, arrival_ns + slower);
        }
    }

    /// The controller is not connected any more. It gets no "off" until it is heard again.
    pub fn gone(&mut self, side: Side) {
        self.silent(side);
        self.hands[side as usize].here = false;
    }

    /// Nothing comes from the controller. Its clock, its delay and its search are dropped. It may
    /// still take reports, so a lit one still gets its "off" at the end, which needs no clock.
    pub fn silent(&mut self, side: Side) {
        let known = self.known(side);
        let hand = &mut self.hands[side as usize];
        (hand.known, hand.good) = (known, None);
        (hand.clock, hand.ticks, hand.delay) = (Clock::default(), None, None);
        (hand.flashes, hand.aside) = (false, false);
        hand.rest_until_ns = 0;
        if self.search.as_ref().is_some_and(|s| s.side == side) {
            self.search = None;
        }
    }

    /// The controller took the command with this number. A taken "off" makes it dark.
    pub fn taken(&mut self, side: Side, sequence: u8, at_ns: i64) {
        let hand = &mut self.hands[side as usize];
        if hand.sequence == sequence {
            hand.taken_ns = Some(at_ns);
            hand.lit &= hand.offs == 0;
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

    /// The delay `side` flashes at, or had last, in ms from the nearest exposure. It is below zero
    /// for a flash before that exposure: the number holds how long each device's fastest report
    /// takes, and two such devices are about even. The `light` notes and [`Timing::new`] count from
    /// the exposure before instead, 0 to one cycle.
    pub fn delay_ms(&self, side: Side) -> Option<f64> {
        self.known(side).map(|ns| around(ns) as f64 / MS as f64)
    }

    /// How the light of the controller in `side` goes. `None` while nothing comes from it.
    pub fn light(&self, side: Side) -> Option<HandLight> {
        let hand = &self.hands[side as usize];
        hand.ticks?;
        let clocks = [&hand.clock, &self.exposures.clock];
        // The burst's own way ends with the window it is in.
        let known = hand.clock.age() > HAND_WINDOW_NS + SLOT_NS && clocks[1].offset.is_some();
        Some(HandLight {
            delay_ns: self.known(side).map(around),
            found: hand.delay.is_some(),
            dark: hand.dark,
            lights: hand.all.lights,
            exposures: hand.all.exposures,
            steps_back: hand.steps_back,
            searches: hand.ended,
            way_ns: known.then(|| clocks[0].least() - clocks[1].least()),
        })
    }

    /// From now on [`Self::due`] gives only each controller's last command, "off".
    pub fn finish(&mut self) {
        for side in [Side::Left, Side::Right] {
            if let (Some(_), Some(ns)) = (self.hands[side as usize].delay, self.known(side)) {
                let ms = ns as f64 / MS as f64;
                (self.news).push(format!("light hand={side:?} delay_ms={ms:.2} at the end"));
            }
        }
        self.finishing = true;
        self.search = None;
    }

    /// After [`Self::finish`]: no "off" is still to go. Each controller is dark, is not connected,
    /// or got its last "off" a second ago.
    pub fn finished(&self, now_ns: i64) -> bool {
        [Side::Left, Side::Right].into_iter().all(|side| {
            let hand = &self.hands[side as usize];
            !hand.lit || !hand.here || hand.offs >= OFFS && self.may(side, now_ns)
        })
    }

    /// Whether the controller may still be lit: a flash went out, and it took no "off".
    pub fn lit(&self, side: Side) -> bool {
        self.hands[side as usize].lit
    }

    /// [`Self::finish`] was called: no flash may go out any more.
    pub fn finishing(&self) -> bool {
        self.finishing
    }

    /// The commands to send now. Call it often: the second between two is kept here.
    pub fn due(&mut self, now_ns: i64) -> Vec<(Side, LedBlink)> {
        const BOTH: [Side; 2] = [Side::Left, Side::Right];
        let mut due = Vec::new();
        if self.finishing {
            for side in BOTH {
                let hand = &self.hands[side as usize];
                if hand.lit && hand.here {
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
                hit_ns: None,
                seen: Vec::new(),
                story: String::new(),
            });
        }
        if let Some(search) = self.search.take() {
            due.extend(self.go_on(search, now_ns));
        }
        let searched = self.search.as_ref().map(|s| s.side);
        for side in BOTH.into_iter().filter(|&s| searched != Some(s)) {
            if let Some(delay) = self.hands[side as usize].delay {
                if !self.may(side, now_ns) {
                    continue;
                }
                let aside = searched.is_some();
                let delay = match aside {
                    true => delay + CYCLE_NS / 2,
                    false => delay + self.step_back(side, now_ns),
                };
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
            if s.hit_ns.is_some() {
                s.seen.push((tried, lights));
                // The hit was at the edge of what can be seen: one more try past the brighter one.
                if let [(hit, few), a, b] = s.seen[..] {
                    let (delay, most) = if b.1 > a.1 { b } else { a };
                    if most - s.least > (few - s.least) * 1.1 {
                        s.tries.push_back(delay + (delay - hit));
                    }
                }
            } else if lights >= s.least + CONTRAST {
                s.hit_ns = self.hands[side as usize].told_ns;
                s.seen.push((tried, lights));
                s.tries = [TRY_NS / 2, -TRY_NS / 2].map(|d| tried + d).into();
            }
        }
        if let Some(delay) = s.tries.pop_front() {
            (s.trying, s.count) = (Some(delay), Count::default());
            self.search = Some(s);
            return self.flash(side, delay, now_ns).map(|blink| (side, blink));
        }
        let late = self.late(side);
        let alone = self.hands[other(side) as usize].ticks.is_none();
        let hand = &mut self.hands[side as usize];
        let after = |ns: i64| (ns - hand.since_ns) as f64 * 1e-9;
        let (now, story) = (after(now_ns), s.story);
        let Some(hit_ns) = s.hit_ns else {
            hand.misses += 1;
            hand.ended += u32::from(hand.misses == 1);
            hand.rest_until_ns = if alone { now_ns } else { now_ns + REST_NS };
            let line = format!("light hand={side:?} not seen after={now:.1}s {story}");
            self.news.push(line);
            return None;
        };
        // The middle of what was seen, each delay with the weight of its lights.
        let hit = s.seen[0].0;
        let more = |n: f32| f64::from(n - s.least);
        let all: f64 = s.seen.iter().map(|&(_, n)| more(n)).sum();
        let off = |&(d, n): &(i64, f32)| (d - hit) as f64 * more(n);
        let delay = hit + (s.seen.iter().map(off).sum::<f64>() / all) as i64;
        let known = (delay - late).rem_euclid(CYCLE_NS);
        let (ms, first) = (known as f64 / MS as f64, after(hit_ns));
        (hand.delay, hand.known, hand.misses) = (Some(delay), Some(known), 0);
        (hand.dark, hand.good) = (s.least, None);
        hand.ended += 1;
        self.news.push(format!(
            "light hand={side:?} delay_ms={ms:.2} first={first:.1}s settled={now:.1}s {story}"
        ));
        None
    }

    /// How much later than it is a controller's clock is taken to be, against the headset's.
    fn late(&self, side: Side) -> i64 {
        let clock = &self.hands[side as usize].clock;
        let young = YOUNG_LATE_NS * (YOUNG_NS - clock.age()).max(0) / YOUNG_NS;
        clock.excess() + young - self.exposures.clock.excess()
    }

    /// The delay a controller has, or had last, by a clock that is not late.
    fn known(&self, side: Side) -> Option<i64> {
        let hand = &self.hands[side as usize];
        let now = hand
            .delay
            .map(|d| (d - self.late(side)).rem_euclid(CYCLE_NS));
        now.or(hand.known)
    }

    /// What to add to a controller's delay. When the flash moved and lights were lost with it, it
    /// goes back to where it was last seen. Lights that are lost without a move left the view, or
    /// are too close; then, and while nothing is seen, the delay stays.
    fn step_back(&mut self, side: Side, now_ns: i64) -> i64 {
        let hand = &mut self.hands[side as usize];
        let count = std::mem::take(&mut hand.lights);
        if hand.aside || count.exposures < ENOUGH {
            return 0;
        }
        let lights = count.mean();
        let seen = lights >= hand.dark + CONTRAST;
        if let Some((place, before, at_ns)) = hand.good {
            let back = around(place - hand.place);
            let lost = lights < before * 0.9 && (seen || hand.seen);
            if lost && back.abs() >= MOVED_NS && now_ns - at_ns < GOOD_NS {
                hand.delay = hand.delay.map(|d| d + back);
                hand.steps_back += 1;
                return back;
            }
        }
        hand.seen = seen;
        if seen {
            hand.good = Some((hand.place, lights, now_ns));
        }
        0
    }

    /// The delays to try, the nearest to the known one first. All of them when none is known, and
    /// when the known one missed. While that would take the other hand's light for long, it is
    /// three: the known one, and two more that move away with every miss.
    fn tries(&self, side: Side) -> VecDeque<i64> {
        let hand = &self.hands[side as usize];
        let beside = &self.hands[other(side) as usize];
        let known = hand.known.or_else(|| self.known(other(side)));
        let brief = known.is_some() && (hand.misses == 0 || beside.delay.is_some());
        let start = known.unwrap_or(0) + self.late(side);
        let further = 1 + hand.misses % (TRIES / 2);
        (0..=TRIES / 2)
            .filter(|&n| !brief || n == 0 || n == further)
            .flat_map(|n| [n, -n].into_iter().take(if n == 0 { 1 } else { 2 }))
            .map(|n| start + n * TRY_NS)
            .collect()
    }

    /// The command to flash `delay` after each exposure.
    fn flash(&mut self, side: Side, delay: i64, now_ns: i64) -> Option<LedBlink> {
        let exposed_ns = self.exposures.newest_ns?;
        let exposure_ns = exposed_ns + self.exposures.clock.offset?;
        let at_ns = exposure_ns + delay - self.hands[side as usize].clock.offset?;
        let blink = self.command(side, led_phase::PRESCAN, (at_ns * 3 / 1000) as u32, now_ns);
        if blink.is_some() {
            let hand = &mut self.hands[side as usize];
            (hand.aside, hand.place) = (false, at_ns - exposed_ns);
            hand.lights = Count::default();
        }
        blink
    }

    fn may(&self, side: Side, now_ns: i64) -> bool {
        let hand = &self.hands[side as usize];
        hand.told_ns.is_none_or(|t| now_ns - t >= COMMAND_NS)
    }

    /// The one place that makes a command. `None` within a second of the controller's last one.
    /// After the first "off" only "off" goes, [`OFFS`] of them.
    fn command(&mut self, side: Side, phase: u8, position: u32, now_ns: i64) -> Option<LedBlink> {
        let off = phase == led_phase::ALL_OFF;
        let hand = &self.hands[side as usize];
        if !self.may(side, now_ns) || hand.offs >= OFFS || hand.offs > 0 && !off {
            return None;
        }
        let hand = &mut self.hands[side as usize];
        (hand.told_ns, hand.taken_ns) = (Some(now_ns), None);
        hand.sequence = hand.sequence.wrapping_add(1);
        hand.offs += u32::from(off);
        hand.flashes = !off;
        hand.lit |= !off;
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

    /// Per controller of a real recording: for each report the time since the one before, and how
    /// much longer than the fastest one it took. `u32` count, then pairs of `u16`, in 2 us.
    const WAYS: &[u8] = include_bytes!("../tests/fixtures/sense-ways.bin");
    /// From that recording: where the middle of a flash was best seen, left and right, and how
    /// much slower than the Mac's the clocks of left, right and headset ran, in a millionth.
    const BEST_NS: [i64; 2] = [550_000, -150_000];
    const SLOWER: [f64; 3] = [1.3, 10.1, 8.5];
    /// All lights are seen this close to the best place, and none from the second one on.
    const FULL_NS: i64 = 500_000;
    const DARK_NS: i64 = 1_300_000;

    fn ways() -> [Vec<(i64, i64)>; 2] {
        let mut rest = WAYS;
        [0, 1].map(|_| {
            let (count, after) = rest.split_at(4);
            let count = u32::from_le_bytes(count.try_into().unwrap()) as usize;
            let (pairs, after) = after.split_at(count * 4);
            rest = after;
            let ns = |b: &[u8]| i64::from(u16::from_le_bytes([b[0], b[1]])) * 2_000;
            (pairs.chunks_exact(4).map(|p| (ns(&p[..2]), ns(&p[2..])))).collect()
        })
    }

    /// A headset and two controllers with clocks of their own. The controllers' reports take as
    /// long as the recorded ones, and a command is taken 5 to 15 ms after it was due.
    struct World {
        timing: Timing,
        now: i64,
        seed: u32,
        /// From one exposure to the next.
        period: i64,
        slower: [f64; 3],
        ways: [Vec<(i64, i64)>; 2],
        /// Per hand: the next report in `ways` and when it is sent, and what every report takes
        /// on top.
        next: [(usize, i64); 2],
        longer: [i64; 2],
        /// A controller switched on sends for its first 70 ms a report each ms, this much faster
        /// than any later one: 1 to 2.5 ms in all ten connections made while recording.
        burst: Option<i64>,
        burst_until: [i64; 2],
        /// Per hand: whether it is connected, the part of its lights that the cameras could see,
        /// the light command it follows, and when the last one was due.
        on: [bool; 2],
        view: [f64; 2],
        /// Lights of the room that the cameras count.
        room: f64,
        follows: [Option<LedBlink>; 2],
        told: [Option<i64>; 2],
        offs: [u32; 2],
        /// Per hand: it takes no command.
        deaf: [bool; 2],
        arriving: Vec<(i64, Arrival)>,
        exposures: i64,
        /// How far the flash was from its best place at most.
        worst: [i64; 2],
    }

    enum Arrival {
        Motion(u32),
        Light(usize, u32),
        Report(usize, u32),
        Taken(usize, LedBlink),
    }

    impl World {
        fn new(delays_ms: [Option<f64>; 2]) -> World {
            World::with(CYCLE_NS, delays_ms, 7)
        }

        fn with(period: i64, delays_ms: [Option<f64>; 2], seed: u32) -> World {
            let mut w = World {
                timing: Timing::new(delays_ms).unwrap(),
                now: 5_000 * MS,
                seed,
                period,
                slower: SLOWER,
                ways: ways(),
                next: [(0, 0); 2],
                longer: [0; 2],
                burst: None,
                burst_until: [0; 2],
                on: [false; 2],
                view: [1.0; 2],
                room: 3.0,
                follows: [None; 2],
                told: [None; 2],
                offs: [0; 2],
                deaf: [false; 2],
                arriving: Vec::new(),
                exposures: 0,
                worst: [0; 2],
            };
            for h in 0..2 {
                w.next[h] = (w.random(w.ways[h].len() as i64) as usize, w.now);
            }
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

        fn device(&self, which: usize, ns: i64) -> f64 {
            ns as f64 * (1.0 - self.slower[which] * 1e-6) / 1000.0
        }

        /// The left one's counter wraps during a long test.
        fn ticks(&self, hand: usize, ns: i64) -> i64 {
            (self.device(hand, ns) * 3.0) as i64 + [4_200_000_000, 77][hand]
        }

        fn vts(&self, ns: i64) -> u32 {
            self.device(2, ns) as i64 as u32
        }

        /// How far from its best place a hand's flash is for an exposure. `None` when it is off.
        fn off_by(&self, hand: usize, exposed: i64) -> Option<i64> {
            let b = self.follows[hand].filter(|b| b.phase == led_phase::PRESCAN)?;
            let best = self.ticks(hand, exposed + BEST_NS[hand]) as u32;
            let late = i64::from(b.cycle_position.wrapping_sub(best) as i32) * 1000 / 3;
            Some(around(late))
        }

        /// Runs for `ms`, asks for commands every half of one, and tells in how many of the
        /// exposures each hand could be seen. Every command must keep the rules.
        fn run(&mut self, ms: i64) -> [f64; 2] {
            let mut lit = [0; 2];
            let mut all = 0;
            for half in 0..ms * 2 {
                self.now += MS / 2;
                let now = self.now;
                if half % 4 == 0 {
                    let at = now + self.random(MS);
                    self.arriving.push((at, Arrival::Motion(self.vts(now))));
                }
                let exposed = self.exposures * self.period;
                if now >= exposed {
                    self.exposures = now / self.period + 1;
                    if exposed + self.period > now {
                        let mut lights = self.room;
                        for h in (0..2).filter(|&h| self.on[h]) {
                            let Some(off) = self.off_by(h, exposed) else {
                                continue;
                            };
                            let dark = (off.abs() - FULL_NS).max(0) as f64;
                            let part = 1.0 - dark / (DARK_NS - FULL_NS) as f64;
                            lights += 50.0 * self.view[h] * part.max(0.0);
                            lit[h] += usize::from(part > 0.2);
                            self.worst[h] = self.worst[h].max(off.abs());
                        }
                        all += 1;
                        // A report takes longer the more lights it holds.
                        let at = now + 6 * MS + lights as i64 * 11_000;
                        let seen = Arrival::Light(lights as usize, self.vts(exposed));
                        self.arriving.push((at, seen));
                    }
                }
                for h in 0..2 {
                    while now >= self.next[h].1 {
                        let (n, sent) = self.next[h];
                        let (_, way) = self.ways[h][n];
                        let burst = self.burst.filter(|_| sent < self.burst_until[h]);
                        let way = burst.map_or(way, |faster| -faster);
                        if self.on[h] {
                            let report = Arrival::Report(h, self.ticks(h, sent) as u32);
                            (self.arriving).push((sent + way + self.longer[h], report));
                        }
                        let n = (n + 1) % self.ways[h].len();
                        let gap = burst.map_or(self.ways[h][n].0.max(MS), |_| MS);
                        self.next[h] = (n, sent + gap);
                    }
                }
                for (side, blink) in self.timing.due(now) {
                    let h = side as usize;
                    let gap = self.told[h].replace(now).map_or(COMMAND_NS, |t| now - t);
                    assert!(gap >= COMMAND_NS, "{side:?} again after {gap} ns");
                    assert_eq!((blink.period_id, blink.cycle_length), (PULSE, CYCLE));
                    let off = blink.phase == led_phase::ALL_OFF;
                    assert!(self.offs[h] == 0 || off, "a flash after an off");
                    self.offs[h] += u32::from(off);
                    let at = now + 5 * MS + self.random(10 * MS);
                    if !self.deaf[h] {
                        self.arriving.push((at, Arrival::Taken(h, blink)));
                    }
                }
                self.arriving.sort_by_key(|a| a.0);
                while self.arriving.first().is_some_and(|a| a.0 <= now) {
                    let side = |h| [Side::Left, Side::Right][h];
                    match self.arriving.remove(0) {
                        (at, Arrival::Motion(us)) => self.timing.motion(us, at),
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
            if self.burst.is_some() {
                self.next[hand].1 = self.now;
                self.burst_until[hand] = self.now + 70 * MS;
            }
            let mut first = None;
            for ms in (0..30_000).step_by(20) {
                if self.run(20)[hand] > 0.0 {
                    first.get_or_insert(ms);
                }
                if self.timing.found([Side::Left, Side::Right][hand]) {
                    return (first.unwrap(), ms);
                }
            }
            panic!("not found: {:?}", self.timing.news());
        }

        /// Both hands found, and their flash for `ms` from then on.
        fn held(&mut self, ms: i64) -> [i64; 2] {
            self.switch_on(0);
            self.switch_on(1);
            self.run(1_100);
            self.worst = [0; 2];
            self.run(ms);
            self.worst
        }
    }

    const KNOWN: [Option<f64>; 2] = [Some(0.55), Some(16.53)];

    #[test]
    fn both_hands_are_found_and_stay_lit_for_six_minutes() {
        for (seed, slower) in [(7, SLOWER), (9, [-10.0, 10.0, 0.0])] {
            let mut w = World::with(CYCLE_NS, [None; 2], seed);
            w.slower = slower;
            let (_, left) = w.switch_on(0);
            assert!(left < 14_500, "every delay tried: {left} ms");
            let (_, right) = w.switch_on(1);
            assert!(right < 14_500, "{right} ms");
            w.run(1_100);
            for minute in 0..6 {
                w.worst = [0; 2];
                let lit = w.run(60_000);
                println!(
                    "seed {seed} minute {minute}: worst {:?} us",
                    w.worst.map(|ns| ns / 1000)
                );
                assert_eq!(lit, [1.0; 2], "seed {seed}, minute {minute}");
            }
        }
    }

    /// A light report takes longer the more lights it holds. That must not move the flash.
    #[test]
    fn the_flash_stays_where_the_light_is_full() {
        let mut all: Vec<i64> = Vec::new();
        for seed in 0..10 {
            let known = [KNOWN, [None; 2]][seed as usize % 2];
            all.extend(World::with(CYCLE_NS, known, seed * 7919).held(60_000));
        }
        all.sort_unstable();
        println!(
            "worst of a minute, us: median {}, most {}",
            all[10] / 1000,
            all[19] / 1000
        );
        // 0.1 ms past the full light costs an eighth of a controller's lights.
        assert!(all[10] < 300_000 && all[19] < FULL_NS + 100_000, "{all:?}");
    }

    #[test]
    fn a_known_delay_lights_a_cold_controller_within_a_second_and_a_half() {
        let (mut late, mut most) = (0, 0);
        for seed in 0..100 {
            let hand = seed as usize % 2;
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919);
            w.run(i64::from(seed) * 7);
            // Every other time the other hand is lit already.
            if seed % 4 > 1 {
                w.switch_on(1 - hand);
                w.run(i64::from(seed) * 13);
            }
            let (first, found) = w.switch_on(hand);
            most = most.max(first);
            late += usize::from(first > 1_500);
            assert!(found < 6_000, "{seed}: {found}");
        }
        println!("first light after {most} ms at most, {late} of 100 after 1.5 s");
        assert_eq!(late, 0, "{most}");
    }

    /// A connection's first reports are faster than all later ones. They move neither the first try
    /// nor, once they leave the window, the flash.
    #[test]
    fn a_connections_fast_first_reports_do_not_move_the_flash() {
        let (mut firsts, mut worst) = (Vec::new(), Vec::new());
        for seed in 0..20 {
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919);
            w.burst = Some(MS + i64::from(seed % 4) * MS / 2);
            // The burst starts at another place in the clock's quarter seconds each time.
            w.run(i64::from(seed) * 13);
            firsts.push(w.switch_on(0).0);
            w.run(1_100);
            w.worst = [0; 2];
            let mut ways = Vec::new();
            for _ in 0..40 {
                w.run(1_000);
                ways.extend(w.timing.light(Side::Left).unwrap().way_ns);
            }
            worst.push(w.worst[0] / 1000);
            let step = ways.windows(2).map(|w| (w[1] - w[0]).abs()).max();
            assert!(step.unwrap() < 200_000, "the burst's way: {ways:?}");
        }
        println!("first light, ms: {firsts:?}; worst in 40 s, us: {worst:?}");
        // At 2.5 ms, the most recorded, the second or third try sees it.
        let (most, rest): (Vec<_>, Vec<_>) =
            (firsts.iter().enumerate()).partition(|(n, _)| n % 4 == 3);
        assert!(rest.iter().all(|&(_, &ms)| ms <= 1_500), "{firsts:?}");
        assert!(most.iter().all(|&(_, &ms)| ms <= 2_500), "{firsts:?}");
        assert!(worst.iter().all(|&us| us < 800), "{worst:?}");
    }

    #[test]
    fn lights_that_fall_bring_the_flash_back_to_where_it_was_good() {
        let mut w = World::new(KNOWN);
        w.held(40_000);
        // From now on every report takes 0.9 ms more. The window forgets the fast ones 30 s later.
        w.longer = [900_000, 0];
        w.run(28_000);
        let mut dim = 0;
        for _ in 0..20 {
            w.worst = [0; 2];
            w.run(1_000);
            dim += usize::from(w.worst[0] > 800_000);
        }
        assert!((1..=3).contains(&dim), "{dim} of 20 s");
        assert!(w.worst[0] < 650_000, "{:?}", w.worst);
    }

    /// The headset is carried around the controllers, comes close, where a camera sees a part of
    /// them, and turns away until it sees none.
    #[test]
    fn a_headset_that_moves_does_not_move_the_flash() {
        let mut all = Vec::new();
        for seed in 0..4 {
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919);
            w.held(30_000);
            w.worst = [0; 2];
            for n in 0..500 {
                let away = n % 20 > 14;
                let part = |w: &mut World| w.random(100) as f64 / 100.0;
                w.view = [0, 1].map(|_| if away { 0.0 } else { 0.2 + 0.8 * part(&mut w) });
                w.room = 12.0 * part(&mut w);
                w.run(300);
            }
            all.extend(w.worst.map(|ns| ns / 1000));
        }
        all.sort_unstable();
        println!("moving for two and a half minutes, worst in us: {all:?}");
        assert!(all[7] < 600, "{all:?}");
    }

    #[test]
    fn a_light_report_from_an_earlier_reader_is_thrown_away() {
        let mut w = World::new(KNOWN);
        w.timing
            .exposure(200, w.vts(w.now).wrapping_sub(3_127_806_279), w.now);
        assert!(
            w.timing.exposures.period_ns(w.now).is_some(),
            "the gaps stay"
        );
        w.held(1_000);
    }

    #[test]
    fn a_hand_out_of_view_leaves_the_other_one_half_of_the_time() {
        let mut w = World::new([None; 2]);
        w.switch_on(0);
        w.on = [true; 2];
        w.view = [1.0, 0.0];
        let lit = w.run(60_000)[0];
        assert!((0.45..0.8).contains(&lit), "{lit}");
        assert!(!w.timing.found(Side::Right));
        w.view = [1.0; 2];
        w.run(13_000);
        assert!(w.timing.found(Side::Right));
    }

    #[test]
    fn a_hand_that_was_not_seen_keeps_neither_hand_from_its_light() {
        for delay_ms in [[None; 2], [Some(3.0); 2]] {
            let mut w = World::new(delay_ms);
            w.on = [true; 2];
            w.view = [0.0, 1.0];
            w.run(45_000);
            assert!(w.timing.found(Side::Right), "{:?}", w.timing.news());
            w.view = [1.0; 2];
            w.run(20_000);
            assert!(w.timing.found(Side::Left), "{:?}", w.timing.news());
            // Both unseen for a while, then both there.
            let mut w = World::new(delay_ms);
            w.on = [true; 2];
            w.view = [0.0; 2];
            w.run(60_000);
            w.view = [1.0; 2];
            w.run(60_000);
            let found = [Side::Left, Side::Right].map(|s| w.timing.found(s));
            assert_eq!(found, [true; 2], "{:?}", w.timing.news());
        }
    }

    #[test]
    fn a_controller_that_comes_back_is_found_by_its_own_delay() {
        let mut w = World::new([None; 2]);
        w.switch_on(0);
        w.on[0] = false;
        w.follows[0] = None;
        w.run(200);
        w.timing.gone(Side::Left);
        assert!(!w.timing.found(Side::Left));
        w.run(2_000);
        let (first, found) = w.switch_on(0);
        assert!(first < 1_500 && found < 5_000, "{first} {found}");
    }

    #[test]
    fn a_delay_outside_one_cycle_is_refused() {
        for ms in [f64::NAN, f64::INFINITY, -0.01, 17.0, 1e300] {
            assert!(Timing::new([None, Some(ms)]).is_none(), "{ms}");
        }
        assert!(Timing::new([Some(0.0), Some(16.99)]).is_some());
    }

    #[test]
    fn a_flash_before_the_exposure_reads_below_zero() {
        let mut w = World::new([None; 2]);
        // Against the headset's, the right one's reports take 0.6 ms less than the recorded ones.
        w.longer = [0, -600_000];
        w.held(10_000);
        let read = [Side::Left, Side::Right].map(|s| w.timing.delay_ms(s).unwrap());
        assert!((0.0..1.1).contains(&read[0]), "{read:?}");
        assert!((-1.3..-0.2).contains(&read[1]), "{read:?}");
    }

    /// Each report steps the clock as far as it can: about 12 minutes.
    #[test]
    fn a_controller_clock_that_counts_on_for_ever_starts_again() {
        let mut w = World::new(KNOWN);
        w.held(2_000);
        let mut ticks = 0u32;
        for _ in 0..4_400_000 {
            ticks = ticks.wrapping_add(i32::MAX as u32);
            w.timing.heard(Side::Left, ticks, w.now);
        }
        assert!(w.timing.hands[0].ticks.unwrap() <= FAR_TICKS + i64::from(i32::MAX));
        w.run(3_000);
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
            let mut w = World::new([None; 2]);
            w.switch_on(0);
            w.switch_on(1);
            w.run(after);
            w.timing.finish();
            // A second between two commands, then the controller takes the "off".
            w.run(1_020);
            assert!(w.timing.finished(w.now), "{after}");
            w.run(5_000);
            assert_eq!(w.offs, [1, 1]);
        }
        // One that never got a command gets none at the end.
        let mut w = World::new([None; 2]);
        w.on = [true; 2];
        w.run(100);
        w.timing.finish();
        assert!(w.timing.finished(w.now));
        w.run(3_000);
        assert_eq!(w.told, [None, None]);
    }

    #[test]
    fn an_off_that_was_not_taken_goes_again_three_times_at_most() {
        let mut w = World::new(KNOWN);
        w.held(2_000);
        w.deaf = [true, false];
        w.timing.finish();
        while w.offs[0] < 1 {
            w.run(10);
        }
        assert!(!w.timing.finished(w.now));
        // The second one is taken.
        w.deaf = [false; 2];
        w.run(5_000);
        assert_eq!(w.offs, [2, 1]);
        assert!(w.timing.finished(w.now) && !w.timing.lit(Side::Left));

        let mut w = World::new(KNOWN);
        w.held(2_000);
        w.deaf = [true, false];
        w.timing.finish();
        w.run(2_500);
        assert!(!w.timing.finished(w.now));
        w.run(5_000);
        assert_eq!(w.offs, [OFFS, 1]);
        assert!(w.timing.finished(w.now));
        let lit = [Side::Left, Side::Right].map(|s| w.timing.lit(s));
        assert_eq!(lit, [true, false]);
    }

    /// Losing the connection does not switch a controller's light off.
    #[test]
    fn a_controller_that_dropped_out_gets_its_off_if_it_is_back() {
        for back in [true, false] {
            let mut w = World::new(KNOWN);
            w.held(2_000);
            w.on[0] = false;
            w.run(100);
            w.timing.gone(Side::Left);
            w.on[0] = back;
            w.run(200);
            w.timing.finish();
            w.run(3_000);
            assert!(w.timing.finished(w.now));
            assert_eq!(w.offs, [u32::from(back), 1]);
            assert_eq!(w.timing.lit(Side::Left), !back);
        }
    }

    #[test]
    fn no_command_without_exposures_that_fit_the_cycle() {
        let mut w = World::new([None; 2]);
        w.on = [true; 2];
        // The light reports end: nobody hears the clock any more.
        assert!(w.timing.due(w.now + 600 * MS).is_empty());
        // 60 a second, not 59.94.
        let mut w = World::with(16_666_667, [None; 2], 7);
        w.on = [true; 2];
        w.run(5_000);
        assert_eq!(w.told, [None, None]);
        let news = w.timing.news();
        assert_eq!(
            news,
            ["light off: exposures come every 16666 us, a flash every 16683"]
        );
    }
}
