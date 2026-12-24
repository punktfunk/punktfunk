//! When a controller's LEDs flash, so that the headset's cameras see them.
//!
//! The cameras expose for an instant, 60 times a second, and a flash beside that instant is not
//! seen. The headset's clock comes from its motion packets: a light report arrives the later the
//! more lights it holds. The **delay** to add to an exposure is not known, as Bluetooth takes an
//! unknown time. A **search** tries one delay after the other until the headset counts more lights,
//! then half a step to each side, and keeps the middle. Each hand has its own delay. Once the
//! solver placed the hand by it, it is **proven**, and the first try of that hand's later searches.
//! From then on the flash stays beside the exposure where the hand was found, runs on with the two
//! devices' clocks, and looks around that place for a hand that is placed no more.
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
/// Two tries show the same hand if the darker one adds this part of what the brighter one adds. Two
/// 0.76 ms apart reach every place of a light, the darker one with 0.68 of it in the tests' model.
/// In 21 recorded searches the least was 0.63.
const SAME_LIGHT: f32 = 0.5;
/// Lights an exposure that a flash must add to count as seen. One camera that sees a controller
/// well counts six and more.
const CONTRAST: f32 = 3.0;
/// After a search that saw nothing, another controller gets its light, or its search, for this
/// long.
const REST_NS: i64 = 5_000 * MS;

/// The least time between two searches that ask whether an unproven delay is right. It doubles with
/// each in a row, up to `ASK_MOST_NS`, as the other hand has no light meanwhile.
const ASK_NS: i64 = 5_000 * MS;
const ASK_MOST_NS: i64 = 60_000 * MS;
/// This many exposures that placed the hand, all within `PLACES_WITHIN`, prove its delay. 30 is
/// chosen: half a second in view. The 40 s are for a hand in view for 0.1 s every 9.1 s, the
/// rarest of the simulated glimpses, 0.1 to 0.3 s every 3 to 9 s: it was proven in each of 200
/// runs, and with 30 s in none. Wrong places add up over no more than that.
const PLACES: u32 = 30;
const PLACES_WITHIN: u32 = 2_400;
/// After this many exposures without that, 2 s, the hand may be searched for again. It can be out
/// of view, or where one camera sees it: the solver needs two for its first place.
const UNPROVEN: u32 = 120;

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
/// A controller's clock and the headset's are compared this often, for the last 20 minutes, and
/// each value with those of the last six minutes. With less, the link's own changes count more.
/// With more, one step of the link bends the line for longer.
const LINE_EACH_NS: i64 = 15_000 * MS;
const LINE_VALUES: usize = 80;
/// A clock's rate changes slowly, as it warms. The one of the line is that of the middle of its
/// time.
const LINE_HALF_NS: i64 = LINE_VALUES as i64 * LINE_EACH_NS / 2;
const LINE_PAIR_NS: i64 = 360_000 * MS;
/// How fast they run apart counts half after this time, and nearly whole after 5 minutes. In two
/// sessions it was off by 4 millionths on average after 2 minutes, by 1.3 after 5, by 0.5 after 8.
const LINE_S: f64 = 60.0;
/// The same if a connection of this time or more told it before. It was within 2.4 millionths from
/// one connection of a controller to the next. One that is 5 off is no better than none.
const LINE_AGAIN_S: f64 = 200.0;
/// How fast a flash's place moves at most, in a millionth. The clocks of 12 connections ran 10
/// apart at most, and the place has to make up for the first minutes.
const PLACE_MOST: f64 = 25.0;
/// Commands in a row that do not place a hand before its flash looks elsewhere. A glance away keeps
/// the flash where it is.
const AWAY: u32 = 3;
/// After a pause a controller's own clock went on by no more than the pause, and this for a report
/// that was late before it. One that started anew reads anything.
const PAUSE_LATE_NS: i64 = 300 * MS;
/// A longer pause drops the delay: by then two clocks can have run 0.6 ms apart, and a flash has
/// little light 1.1 ms beside its best place.
const PAUSE_MOST_NS: i64 = 60_000 * MS;
/// A look counts as placed if it placed the hand in more than this part of its second's exposures.
/// With 0.5 to 0.7 hands get the same light. With less, one that the solver misses in dim light
/// ends up where it is dim.
const LOOK_PLACES: f32 = 0.6;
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

/// How a controller's clock runs away from the headset's: steadily, on a straight line. The
/// Bluetooth link puts the values beside that line, in steps too, so the slope is the median of the
/// slopes between pairs of them. Few of those pairs are across the same step, as none is longer
/// than [`LINE_PAIR_NS`].
#[derive(Default)]
struct Line {
    /// When the clocks were compared, and how far apart they were.
    at: VecDeque<(i64, i64)>,
    /// In a millionth.
    slope: f64,
    /// [`Self::rate`] of the connection before this one, if that was long enough to tell.
    before: Option<f64>,
}

impl Line {
    fn take(&mut self, now_ns: i64, apart_ns: i64) {
        if (self.at.back()).is_some_and(|last| now_ns < last.0 + LINE_EACH_NS) {
            return;
        }
        if self.at.len() == LINE_VALUES {
            self.at.pop_front();
        }
        self.at.push_back((now_ns, apart_ns));
        let mut slopes = Vec::new();
        for (n, b) in self.at.iter().enumerate() {
            let pairs = self.at.iter().take(n).map(|a| (b.0 - a.0, b.1 - a.1));
            let near = pairs.filter(|(ns, _)| *ns <= LINE_PAIR_NS);
            slopes.extend(near.map(|(ns, apart_ns)| apart_ns as f64 * 1e6 / ns as f64));
        }
        let half = slopes.len() / 2;
        if !slopes.is_empty() {
            self.slope = *slopes.select_nth_unstable_by(half, f64::total_cmp).1;
        }
    }

    /// The time it is known for, in seconds.
    fn span_s(&self) -> f64 {
        let span = self.at.back().zip(self.at.front()).map(|(b, a)| b.0 - a.0);
        span.map_or(0.0, |ns| ns as f64 / 1e9)
    }

    /// How fast they run apart, in a millionth, as far as that is known.
    fn rate(&self) -> f64 {
        let (before, half_s) = self.before.map_or((0.0, LINE_S), |r| (r, LINE_AGAIN_S));
        let known = 1.0 / (1.0 + (half_s / self.span_s().max(1.0)).powi(3));
        before + (self.slope - before) * known
    }

    /// The line of the same two devices with a new connection, or a new clock. Another controller
    /// for that hand can run at another rate, and has less light until its own is known.
    fn again(&self) -> Self {
        let long = self.span_s() >= LINE_AGAIN_S;
        Self {
            before: if long { Some(self.rate()) } else { self.before },
            ..Self::default()
        }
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
    /// Whether the headset's clock goes on. If it does not, no earlier time means anything.
    fn motion(&mut self, time_us: u32, arrival_ns: i64) -> bool {
        let on = |(us, ns)| (ns, i64::from(time_us.wrapping_sub(us) as i32) * 1000);
        let (mut last_ns, mut step_ns) = self.motion.map_or((0, 0), on);
        let goes_on = step_ns.abs() <= 1_000 * MS;
        if !goes_on {
            *self = Exposures::default();
            (last_ns, step_ns) = (0, 0);
        }
        let ns = last_ns + step_ns;
        self.motion = Some((time_us, ns));
        self.clock.take(ns, arrival_ns);
        goes_on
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
    /// That clock against the headset's, since the later one of the two started.
    line: Line,
    /// The controller is connected: it was heard, and not said to be gone since. Only one that is
    /// can take an "off".
    here: bool,
    /// The controller's clock in thirds of a microsecond, without its wraps. `None` while silent,
    /// but for a pause that a proven delay outlasts.
    ticks: Option<i64>,
    since_ns: i64,
    burst: Burst,
    /// Its reports pause, and its delay is proven. It may flash on.
    paused: bool,
    /// The delay it flashes at, by its own [`Clock`]. `None` until a search found it.
    delay: Option<i64>,
    /// What the solver said of that delay. `None` once it is proven: then no search asks about it,
    /// and [`Timing::hold`] keeps it, however long the hand is out of view.
    proof: Option<Proof>,
    /// The unproven delay it had before this one. It comes back if this one is not proven either.
    old: Option<i64>,
    /// Searches since its last proven delay, the one that found the delay among them.
    asked: u32,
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
    /// Exposures solved since the last flash command of a proven delay, but for a pause, and those
    /// that placed the hand.
    solved: u32,
    placed: u32,
    /// Where a flash was beside the exposure as its delay was proven, or moved.
    held: Option<i64>,
    /// How far the two devices' clocks had run on from then to a moment, and that moment: the one
    /// their rate is measured round.
    ran: (i64, i64),
    /// How far the flash's place is from `held` now, a look aside.
    run: i64,
    /// Commands in a row that did not place the hand. Once a look placed it twice: those since.
    lost: u32,
    /// Where its delay alone puts the flash beside the exposure, at the last command.
    linked: Option<i64>,
    /// How far from its place the last command looked for it.
    look: i64,
    /// A look placed it: the place before the look, and the one of the look. The next commands tell
    /// in which one it has its light. Whether the look's one placed it twice.
    found: Option<(i64, i64, bool)>,
    /// For the log, never set back: the lights at its delay, [`HandLight::steps_back`],
    /// [`HandLight::looks`] and [`HandLight::searches`].
    all: Count,
    steps_back: u32,
    looks: [u32; 2],
    ended: u32,
    /// The delay it had last, by a clock that is not late. This and all below outlive a connection.
    known: Option<i64>,
    misses: i64,
    rest_until_ns: i64,
    told_ns: Option<i64>,
    /// When the controller took the last command.
    taken_ns: Option<i64>,
    sequence: u8,
    /// The search that found its delay saw it in one try only: it came or left meanwhile, or that
    /// was a lamp. The delay can be at the edge of its light, where the flash soon leaves it. From
    /// this time on the search can go on.
    seen_once: Option<i64>,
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

/// What the solver made of a new delay. Lights of the room that come up during a try look like the
/// hand's, but do not place it.
#[derive(Default)]
struct Proof {
    /// Exposures solved while the controller moved, or while another delay waits in `old`.
    exposures: u32,
    /// Those that placed the hand, moved or not, and all exposures since the first of them.
    places: u32,
    within: u32,
    /// The last one did.
    placed: bool,
}

impl Hand {
    /// The next command flashes at `delay`, unproven. The lights so far are of another place.
    fn go_to(&mut self, delay: i64, places: u32) {
        self.delay = Some(delay);
        self.proof = Some(Proof {
            places,
            ..Proof::default()
        });
        (self.good, self.seen, self.lights) = (None, false, Count::default());
        (self.held, self.run, self.lost) = (None, 0, 0);
        (self.linked, self.look, self.found) = (None, 0, None);
    }

    /// One of the two devices' clocks is a new one, so no place by them means anything.
    fn new_clock(&mut self) {
        (self.good, self.held, self.run) = (None, None, 0);
        self.line = self.line.again();
        (self.linked, self.look, self.found) = (None, 0, None);
        self.ignore_flash();
    }

    /// What the cameras see until the next command tells nothing of the delay. The last command
    /// does not count as taken, nor when it is later: by then the number is another. A hand without
    /// a delay gets no command before its next search needs that one.
    fn ignore_flash(&mut self) {
        if self.delay.is_some() && self.flashes {
            (self.solved, self.placed, self.taken_ns) = (0, 0, None);
            self.sequence = self.sequence.wrapping_add(1);
        }
    }

    fn proven(&self) -> bool {
        self.delay.is_some() && self.proof.is_none()
    }

    /// Whether a report after a pause is of the clock that ran before it.
    fn clock_goes_on(&self, device_ticks: u32, arrival_ns: i64) -> bool {
        let (Some(ticks), Some((_, heard_ns))) = (self.ticks, self.clock.heard_ns) else {
            return false;
        };
        let on_ns = i64::from(device_ticks.wrapping_sub(ticks as u32) as i32) * 1000 / 3;
        let pause_ns = arrival_ns - heard_ns;
        pause_ns <= PAUSE_MOST_NS && (0..=pause_ns + PAUSE_LATE_NS).contains(&on_ns)
    }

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
    /// The lights of all cameras in the exposures it flashed for at its delay, and how many those
    /// were. The other controller's lights and the room's are among them.
    pub lights: usize,
    pub exposures: u32,
    /// How often the flash went back to where it was last seen, or was put where a lost hand was
    /// found.
    pub steps_back: u32,
    /// Commands that looked for the hand beside its place, and those of them that placed it in one
    /// exposure or more.
    pub looks: [u32; 2],
    /// The flash's place now less the one where the hand was found: how far it ran on with the two
    /// clocks, and a look. `None` before its delay is proven, and while the other hand is searched
    /// for.
    pub moved_ns: Option<i64>,
    /// Where its delay alone would put the flash, less that same place: what the clocks and the
    /// Bluetooth link did since the find. Less [`Self::moved_ns`] it is the link alone.
    pub link_ns: Option<i64>,
    /// How fast its clock runs away from the headset's, in a millionth, as far as that is known.
    pub clock_ppm: f64,
    /// Counts what changed its delay, for a line in the log: a search that found one, the first
    /// search in a row that did not, and an unproven delay that gave way to the one before it.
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
    /// Exposures that placed the hand: before the first try, then in this one and in those before
    /// it that were seen.
    places: u32,
    /// When the command of the first delay that was seen went out.
    hit_ns: Option<i64>,
    /// That delay and the two or three beside it, with their lights.
    seen: Vec<(i64, f32)>,
    /// It goes on from the one try that showed the hand in the search before.
    goes_on: bool,
    /// The first try and its lights, if the controller may have flashed there already before it:
    /// then the count before the first try holds its light too.
    first: Option<(i64, f32)>,
    story: String,
}

impl Search {
    /// Two of the tries show the hand, about as bright.
    fn shows_twice(&self) -> bool {
        let more = |&(_, n): &(i64, f32)| n - self.least;
        let most = self.seen.iter().map(more).fold(0.0, f32::max);
        let same = self
            .seen
            .iter()
            .map(more)
            .filter(|n| *n >= most * SAME_LIGHT);
        same.count() > 1
    }
}

#[derive(Default)]
pub struct Timing {
    exposures: Exposures,
    hands: [Hand; 2],
    search: Option<Search>,
    /// There is a solver: [`Self::solved`] was called.
    solves: bool,
    finishing: bool,
    misfit: bool,
    news: Vec<String>,
}

/// So much further than the look that placed a hand is where its flash moves. The looks go outward
/// by half steps, and the one before had too little light, so the best place is further out.
const BEYOND_NS: i64 = TRY_NS * 3 / 8;

/// Where to look for a hand that `lost` commands in a row did not place, in half steps of a search
/// from its place. Every other command is for that place: a hand can be hard to place in its best
/// light too. A solver that needs most of a hand's light places it only at the nearest half step,
/// so none is left out. The far ones have one round in four, until the whole cycle had its turn.
fn beside(lost: u32) -> i64 {
    let Some(n) = lost.checked_sub(AWAY + 1) else {
        return 0;
    };
    let round = n / 8;
    let far = match round % 4 {
        0 | 2 => 2,
        1 => 3,
        _ => 4 + i64::from(round / 4 % 8),
    };
    [1, 0, -1, 0, far, 0, -far, 0][n as usize % 8]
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
        if !self.exposures.motion(time_us, arrival_ns) {
            self.hands.iter_mut().for_each(Hand::new_clock);
        }
    }

    /// Takes a light report: how many lights all cameras saw, and the headset's time.
    pub fn exposure(&mut self, lights: usize, time_us: u32, arrival_ns: i64) {
        self.exposures.take(time_us, arrival_ns);
        let Some(search) = &mut self.search else {
            for hand in &mut self.hands {
                let own = hand.delay.is_some() && !hand.aside && hand.look == 0;
                if own && hand.settled(arrival_ns) {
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

    /// An exposure that arrived at `arrival_ns` was solved: which hands it placed, and which
    /// controllers moved. One that lies on a table is not worth the other hand's light: no search
    /// asks about its delay. Without a solver a delay that was found stays.
    pub fn solved(&mut self, placed: [bool; 2], moves: [bool; 2], arrival_ns: i64) {
        self.solves = true;
        for side in [Side::Left, Side::Right] {
            let hand = &mut self.hands[side as usize];
            let placed = u32::from(placed[side as usize]);
            if hand.aside || !hand.settled(arrival_ns) {
                continue;
            }
            // During the other hand's search the solver can put this one on the other's ring.
            if let Some(search) = &mut self.search {
                if search.side == side {
                    search.places += placed;
                }
            } else if let Some(proof) = hand.proof.as_mut().filter(|_| hand.delay.is_some()) {
                proof.exposures += u32::from(moves[side as usize] || hand.old.is_some());
                proof.places += placed;
                proof.placed = placed > 0;
                proof.within += u32::from(proof.places > 0);
                if proof.within > PLACES_WITHIN {
                    (proof.places, proof.within) = (0, 0);
                }
                self.prove(side);
            } else if hand.proven() && !hand.paused {
                hand.solved += 1;
                hand.placed += placed;
            }
        }
    }

    /// Keeps the delay for good if enough exposures placed the hand. One that was seen once only is
    /// the hand's then, but not for good: its search has to go on.
    fn prove(&mut self, side: Side) {
        let known = self.known(side);
        let hand = &mut self.hands[side as usize];
        if hand.proof.as_ref().is_some_and(|p| p.places >= PLACES) {
            hand.old = None;
            if hand.seen_once.is_none() {
                (hand.known, hand.misses) = (known, 0);
                (hand.proof, hand.asked) = (None, 0);
            }
        }
    }

    /// Whether to search for a hand that has a delay: nothing proved it for a while. The search
    /// starts from the lights at that delay, and the hand keeps it if no try is seen.
    fn doubted(&self, side: Side, now_ns: i64) -> bool {
        let hand = &self.hands[side as usize];
        let Some(proof) = hand.proof.as_ref().filter(|_| hand.delay.is_some()) else {
            return false;
        };
        let unproven = proof.exposures >= UNPROVEN && now_ns >= hand.rest_until_ns;
        // It is in view again, so the search that saw it once can go on.
        let goes_on = proof.placed && hand.seen_once.is_some_and(|from| now_ns >= from);
        // One that waits in `old` comes back first. So does the flash after a dropped search: a
        // hand that is searched for gets no command before its first try.
        hand.old.is_none() && hand.settled(now_ns) && (unproven || goes_on)
    }

    /// A delay that took another's place and is not proven either gives way to it.
    fn give_back(&mut self, side: Side, now_ns: i64) {
        // Only together with the next command: until then it flashes at the other place.
        let may = self.may(side, now_ns);
        let hand = &mut self.hands[side as usize];
        if !may || hand.proof.as_ref().is_none_or(|p| p.exposures < UNPROVEN) {
            return;
        }
        if let Some(old) = hand.old.take() {
            hand.go_to(old, 0);
            hand.seen_once = None;
            hand.ended += 1;
            self.news
                .push(format!("light hand={side:?} back to the delay before"));
        }
    }

    /// Takes an input report's `device_ticks`.
    pub fn heard(&mut self, side: Side, device_ticks: u32, arrival_ns: i64) {
        let hand = &mut self.hands[side as usize];
        if std::mem::take(&mut hand.paused) && !hand.clock_goes_on(device_ticks, arrival_ns) {
            self.forget(side);
        }
        let hand = &mut self.hands[side as usize];
        if hand.ticks.is_some_and(|t| t.abs() > FAR_TICKS) {
            (hand.ticks, hand.clock) = (None, Clock::default());
            hand.new_clock();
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
        self.forget(side);
        self.hands[side as usize].here = false;
    }

    /// Nothing comes from the controller. It may still take reports, so a lit one still gets its
    /// "off" at the end. It may flash on as well, and a search would take that for the room's
    /// light: a proven delay stays until the next report tells whether the controller's clock went
    /// on.
    pub fn silent(&mut self, side: Side) {
        let hand = &mut self.hands[side as usize];
        hand.paused = hand.proven();
        if !hand.paused {
            self.forget(side);
        }
    }

    /// Drops the controller's clock, its delay and its search.
    fn forget(&mut self, side: Side) {
        let late = self.late(side);
        let hand = &mut self.hands[side as usize];
        let known = (hand.old.or(hand.delay)).map(|d| (d - late).rem_euclid(CYCLE_NS));
        // Without a solver nothing proves a delay, and the newest is the best.
        if known.is_some() && (hand.proof.is_none() || !self.solves) {
            (hand.known, hand.misses) = (known, 0);
        }
        // One that nothing proved is better than none, but no better than one that was proven.
        hand.known = hand.known.or(known);
        (hand.proof, hand.old, hand.asked) = (None, None, 0);
        (hand.good, hand.paused, hand.line) = (None, false, hand.line.again());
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

    /// Whether the solver proved the delay `side` flashes at.
    #[cfg(all(test, feature = "hands"))]
    pub(crate) fn proven(&self, side: Side) -> bool {
        self.hands[side as usize].proven()
    }

    /// Whether more than the first search looked for `side` since its last proven delay.
    #[cfg(all(test, feature = "hands"))]
    pub(crate) fn asked(&self, side: Side) -> bool {
        self.hands[side as usize].asked > 1
    }

    /// The delay `side` flashes at, or had last, in ms from the nearest exposure. It is below zero
    /// for a flash before that exposure: the number holds how long each device's fastest report
    /// takes, and two such devices are about even. The `light` notes and [`Timing::new`] count from
    /// the exposure before instead, 0 to one cycle.
    pub fn delay_ms(&self, side: Side) -> Option<f64> {
        self.known(side).map(|ns| around(ns) as f64 / MS as f64)
    }

    /// How the light of the controller in `side` goes. `None` while nothing comes from it, but for
    /// a pause that its delay outlasts.
    pub fn light(&self, side: Side) -> Option<HandLight> {
        let hand = &self.hands[side as usize];
        hand.ticks?;
        let clocks = [&hand.clock, &self.exposures.clock];
        // The burst's own way ends with the window it is in.
        let known = hand.clock.age() > HAND_WINDOW_NS + SLOT_NS && clocks[1].offset.is_some();
        let held = hand.held.filter(|_| hand.proven() && !hand.aside);
        Some(HandLight {
            delay_ns: self.known(side).map(around),
            found: hand.delay.is_some(),
            dark: hand.dark,
            lights: hand.all.lights,
            exposures: hand.all.exposures,
            steps_back: hand.steps_back,
            looks: hand.looks,
            moved_ns: held.map(|held| hand.place - held),
            clock_ppm: hand.line.rate(),
            link_ns: held.and_then(|held| Some(hand.linked? - held)),
            searches: hand.ended,
            way_ns: known.then(|| clocks[0].least() - clocks[1].least()),
        })
    }

    /// Whether the lights that arrive now were taken while the hand's flash looked beside its place.
    /// `None` while a search runs, before a delay is found, and until the last command shows.
    pub fn at_look(&self, side: Side, arrival_ns: i64) -> Option<bool> {
        let hand = &self.hands[side as usize];
        let flashes = self.search.is_none() && hand.delay.is_some() && !hand.aside;
        (flashes && hand.settled(arrival_ns)).then_some(hand.look != 0)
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
            if let Some(search) = self.search.take() {
                // The last try's flash says nothing of the delay the hand has.
                self.hands[search.side as usize].ignore_flash();
            }
            return due;
        }
        if self.search.is_none() {
            BOTH.into_iter()
                .for_each(|side| self.give_back(side, now_ns));
            let lost = |&s: &Side| {
                let h = &self.hands[s as usize];
                h.ticks.is_some() && h.delay.is_none() && now_ns >= h.rest_until_ns
            };
            let next = (BOTH.into_iter().find(lost))
                .or_else(|| BOTH.into_iter().find(|&s| self.doubted(s, now_ns)));
            self.search = next.map(|side| Search {
                side,
                tries: VecDeque::new(),
                trying: None,
                dark: Count::default(),
                least: f32::MAX,
                count: Count::default(),
                places: 0,
                hit_ns: None,
                seen: Vec::new(),
                goes_on: false,
                first: None,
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
                // It may take none of them while its reports pause, or all at once after it.
                if self.hands[side as usize].paused && self.hands[side as usize].aside == aside {
                    continue;
                }
                let delay = match aside {
                    true => delay + CYCLE_NS / 2,
                    false => self.hold(side, delay, now_ns),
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
            s.first = (hand.delay.is_none() && hand.lit)
                .then_some(hand.known)
                .flatten()
                .map(|_| (s.tries[0], 0.0));
            s.least = s.dark.mean();
            s.story = format!("dark:{:.1}", s.least);
            // A hand that was seen in one try only is in that try's light again if it adds to the
            // lights the room had, or, in a room that got darker, if it is placed. That try then
            // counts as seen, and the two beside it follow, the one that came last before first.
            let lit = s.least >= hand.dark + CONTRAST || s.places * 2 > s.dark.exposures;
            let once = hand.delay.filter(|_| hand.seen_once.is_some() && lit);
            (s.hit_ns, s.seen, s.goes_on) = (None, Vec::new(), once.is_some());
            if let Some(delay) = once {
                (s.hit_ns, s.seen) = (hand.told_ns, vec![(delay, s.least)]);
                s.tries = [-TRY_NS / 2, TRY_NS / 2].map(|d| delay + d).into();
                s.least = hand.dark.min(s.least - CONTRAST);
            }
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
                // One that goes on takes no more of the other hand's light than it needs.
                if s.goes_on && s.shows_twice() {
                    s.tries.clear();
                }
            } else if lights >= s.least + CONTRAST {
                s.hit_ns = self.hands[side as usize].told_ns;
                s.seen.push((tried, lights));
                s.tries = [TRY_NS / 2, -TRY_NS / 2].map(|d| tried + d).into();
            } else {
                s.places = 0;
                match &mut s.first {
                    Some((delay, first)) if *delay == tried => *first = lights,
                    // This one is darker than the first, so that one showed the hand.
                    Some((delay, first)) if *first >= s.least + CONTRAST => {
                        s.hit_ns = self.hands[side as usize].told_ns;
                        s.tries = [TRY_NS / 2, -TRY_NS / 2].map(|d| *delay + d).into();
                        s.seen.push((*delay, *first));
                    }
                    _ => {}
                }
            }
        }
        if let Some(delay) = s.tries.pop_front() {
            if s.trying.is_none() {
                s.places = 0;
            }
            (s.trying, s.count) = (Some(delay), Count::default());
            self.search = Some(s);
            return self.flash(side, delay, now_ns).map(|blink| (side, blink));
        }
        let late = self.late(side);
        let alone = self.hands[other(side) as usize].ticks.is_none();
        let hand = &mut self.hands[side as usize];
        let after = |ns: i64| (ns - hand.since_ns) as f64 * 1e-9;
        let (now, story) = (after(now_ns), std::mem::take(&mut s.story));
        let Some(hit_ns) = s.hit_ns else {
            hand.misses += 1;
            hand.ended += u32::from(hand.misses == 1);
            hand.rest_until_ns = if alone { now_ns } else { now_ns + REST_NS };
            let line = format!("light hand={side:?} not seen after={now:.1}s {story}");
            self.news.push(line);
            if hand.delay.is_some() {
                self.ask_later(side, 0, now_ns);
                let hand = &mut self.hands[side as usize];
                hand.seen_once = hand.seen_once.map(|_| hand.rest_until_ns);
            }
            return None;
        };
        // It goes on once: a hand that is in view for moments takes no more of the other's light.
        hand.seen_once = (!s.goes_on && !s.shows_twice()).then_some(now_ns);
        // The middle of what was seen, each delay with the weight of its lights.
        let hit = s.seen[0].0;
        let more = |n: f32| f64::from(n - s.least);
        let all: f64 = s.seen.iter().map(|&(_, n)| more(n)).sum();
        let off = |&(d, n): &(i64, f32)| (d - hit) as f64 * more(n);
        let delay = hit + (s.seen.iter().map(off).sum::<f64>() / all) as i64;
        let known = (delay - late).rem_euclid(CYCLE_NS);
        let (ms, first) = (known as f64 / MS as f64, after(hit_ns));
        hand.old = hand.delay.replace(delay).filter(|_| !s.goes_on);
        hand.dark = s.least;
        hand.ended += 1;
        self.news.push(format!(
            "light hand={side:?} delay_ms={ms:.2} first={first:.1}s settled={now:.1}s {story}"
        ));
        self.ask_later(side, s.places, now_ns);
        None
    }

    /// A search left the hand a delay, and `places` exposures of it placed the hand. What is not
    /// proven by them is asked again, later each time.
    fn ask_later(&mut self, side: Side, places: u32, now_ns: i64) {
        let hand = &mut self.hands[side as usize];
        if let Some(delay) = hand.delay {
            hand.go_to(delay, places);
        }
        hand.rest_until_ns = now_ns + (ASK_NS << hand.asked.min(4)).min(ASK_MOST_NS);
        hand.asked += 1;
        self.prove(side);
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

    /// The delay for the next flash of a hand that has `delay`. A proven one goes by what the
    /// solver made of this hand alone: the flash stays beside the exposure where the hand was
    /// found, and runs on from there with the two devices' clocks. What the reports' fastest way
    /// moves it more is the Bluetooth link.
    ///
    /// Nothing tells a hand out of view from one that lost its light. So the flash of one that is
    /// placed no more looks [`beside`] that place, which costs the other hand nothing. A look that
    /// places the hand does not prove that it lost its light: it may be back in view, or be put on
    /// the other hand's lights. So the look is repeated, and then the old place and the new one
    /// have a command each. The delay moves if the new one placed the hand each time and the old
    /// one did not. After the second time a few misses do not end that, as a view can be shorter.
    fn hold(&mut self, side: Side, mut delay: i64, now_ns: i64) -> i64 {
        let ours = self.exposures.clock.offset;
        let hand = &mut self.hands[side as usize];
        let clocks = ours.zip(hand.clock.offset);
        if let Some((ours, theirs)) = clocks {
            hand.line.take(now_ns, ours - theirs);
        }
        if !hand.proven() {
            return delay + self.step_back(side, now_ns);
        }
        let (Some((ours, theirs)), Some(told_ns)) = (clocks, hand.told_ns) else {
            return delay;
        };
        // Where a flash at `delay` is beside the exposure, as in `Self::flash`.
        let linked = ours + delay - theirs;
        hand.linked = Some(linked);
        let from = *hand.held.get_or_insert_with(|| {
            hand.ran = (0, now_ns);
            linked
        });
        let share = hand.placed as f32 / hand.solved.max(1) as f32;
        let placed = hand.placed >= ENOUGH && (hand.look == 0 || share > LOOK_PLACES);
        let missed = !placed && hand.solved >= ENOUGH;
        let look = (hand.look, hand.found);
        if hand.look != 0 && hand.solved > 0 {
            hand.looks[0] += 1;
            hand.looks[1] += u32::from(hand.placed > 0);
        }
        match hand.found {
            None if placed && hand.look != 0 => {
                hand.found = Some((hand.place - hand.look, hand.place, false));
            }
            Some((old, new, _)) if missed && hand.look == 0 => hand.look = new - old,
            Some((old, new, false)) if placed && hand.look != 0 => {
                hand.found = Some((old, new, true));
                (hand.look, hand.lost) = (0, 0);
            }
            // It lost its light, and has it here.
            Some((old, new, true)) if placed && hand.look != 0 => {
                let new = new + (new - old).signum() * BEYOND_NS;
                delay += new - linked;
                (hand.delay, hand.linked) = (Some(delay), Some(new));
                (hand.held, hand.look, hand.found) = (Some(new), 0, None);
                (hand.ran, hand.run, hand.lost) = ((0, told_ns), 0, 0);
                hand.steps_back += 1;
                return delay;
            }
            // As a rule it left the view for a moment.
            Some(_) if missed && hand.lost < AWAY => {
                hand.lost += 1;
                hand.look = 0;
            }
            Some(_) if placed || missed => hand.found = None,
            _ => {}
        }
        if look != (0, None) && hand.placed > 0 {
            let step = match look {
                (_, None) => "look",
                (0, _) => "old",
                _ => "again",
            };
            self.news.push(format!(
                "light hand={side:?} step={step} look_us={} placed={} of={} moved={}",
                look.0 / 1000,
                hand.placed,
                hand.solved,
                u8::from(look.0 != 0 && look.1.is_some_and(|f| f.2) && placed)
            ));
        }
        if let Some((old, ..)) = hand.found {
            return delay + old + hand.look - linked;
        }
        if placed {
            hand.lost = 0;
        } else if missed {
            hand.lost += 1;
        }
        let ran = |rate: f64, ns: i64| (rate * ns as f64 / 1e6) as i64;
        let (rate, (run, at_ns)) = (hand.line.rate(), hand.ran);
        // The rate of now says nothing of what is longer ago.
        let sure_ns = at_ns.max(now_ns - LINE_HALF_NS);
        hand.ran = (run + ran(rate, sure_ns - at_ns), sure_ns);
        let most = ran(PLACE_MOST, now_ns - told_ns);
        let run = hand.ran.0 + ran(rate, now_ns - sure_ns);
        hand.run += (run - hand.run).clamp(-most, most);
        hand.look = beside(hand.lost) * TRY_NS / 2;
        delay + from + hand.run + hand.look - linked
    }

    /// What to add to a delay that is not proven. When the flash moved and lights were lost with
    /// it, it goes back to where it was last seen. Lights that are lost without a move left the
    /// view, or are too close; then, and while nothing is seen, the delay stays.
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
    /// three: the known one, and two more that move away with every miss. The same for a hand that
    /// has a delay: it may come into view meanwhile. That one does not start from the other hand's
    /// unproven delay, or two false ones would keep each other.
    fn tries(&self, side: Side) -> VecDeque<i64> {
        let hand = &self.hands[side as usize];
        let beside = &self.hands[other(side) as usize];
        let theirs = match hand.delay.is_some() && beside.proof.is_some() {
            true => beside.known,
            false => self.known(other(side)),
        };
        let known = hand.known.or(theirs);
        let brief =
            hand.delay.is_some() || known.is_some() && (hand.misses == 0 || beside.delay.is_some());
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
            (hand.solved, hand.placed) = (0, 0);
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
        /// From this moment on the two controllers' rates change by so many millionths, evenly over
        /// half an hour.
        warms: (i64, f64),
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
        /// Per hand: only one camera sees it, a fifth of its lights and too little to place it.
        one_camera: [bool; 2],
        /// Per hand: the solver puts it on the other one's ring whenever that one is lit.
        on_other: [bool; 2],
        /// Per hand: its reports pause while its lights flash on.
        quiet: [bool; 2],
        /// Lights of the room that the cameras count.
        room: f64,
        /// Per hand: it does not lie still.
        moves: [bool; 2],
        /// No light report comes.
        mute: bool,
        /// Something places the hands and tells the timing: at once, or with the next light report.
        solver: bool,
        second_solve: bool,
        placed: [bool; 2],
        follows: [Option<LedBlink>; 2],
        told: [Option<i64>; 2],
        offs: [u32; 2],
        /// The solver misses a hand the more the less light it has: at 0.68 of its light it is
        /// placed in 0.6 of the exposures to this power. 0: in each one, down to 0.2 of its light.
        dim: i32,
        /// While the solver takes one hand's lights for the other's, it does not place the first.
        takes: bool,
        /// Per hand: it takes no command.
        deaf: [bool; 2],
        arriving: Vec<(i64, Arrival)>,
        exposures: i64,
        /// How far the flash was from its best place at most.
        worst: [i64; 2],
        /// The part of its full light that a hand in view had in the last run.
        light: [f64; 2],
    }

    enum Arrival {
        Motion(u32),
        /// The lights, the headset's time, and which hands the solver placed.
        Light(usize, u32, [bool; 2]),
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
                warms: (0, 0.0),
                ways: ways(),
                next: [(0, 0); 2],
                longer: [0; 2],
                burst: None,
                burst_until: [0; 2],
                on: [false; 2],
                view: [1.0; 2],
                one_camera: [false; 2],
                on_other: [false; 2],
                quiet: [false; 2],
                room: 3.0,
                moves: [true; 2],
                mute: false,
                solver: true,
                second_solve: false,
                dim: 0,
                takes: false,
                placed: [false; 2],
                follows: [None; 2],
                told: [None; 2],
                offs: [0; 2],
                deaf: [false; 2],
                arriving: Vec::new(),
                exposures: 0,
                worst: [0; 2],
                light: [0.0; 2],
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
            let (from, ppm) = self.warms;
            let s = (ns - from).max(0) as f64 / 1e9;
            // How long the whole change would have taken for the same.
            let whole_s = s.min(1_800.0).powi(2) / 3_600.0 + (s - 1_800.0).max(0.0);
            let more = if which < 2 { ppm * whole_s * 1e3 } else { 0.0 };
            (ns as f64 * (1.0 - self.slower[which] * 1e-6) - more) / 1000.0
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

        /// Runs for `ms`, asks for commands every other one, and tells in how many of the
        /// exposures each hand could be seen. Every command must keep the rules.
        fn run(&mut self, ms: i64) -> [f64; 2] {
            let mut lit = [0; 2];
            let mut full = [0.0; 2];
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
                        let mut placed = [false; 2];
                        let often = [0, 1].map(|_| match self.dim {
                            0 => 0.0,
                            _ => self.random(1_000_000) as f64 / 1e6,
                        });
                        for h in (0..2).filter(|&h| self.on[h]) {
                            let Some(off) = self.off_by(h, exposed) else {
                                continue;
                            };
                            let dark = (off.abs() - FULL_NS).max(0) as f64;
                            let part = 1.0 - dark / (DARK_NS - FULL_NS) as f64;
                            let seen = if self.one_camera[h] { 10.0 } else { 50.0 };
                            lights += seen * self.view[h] * part.max(0.0);
                            lit[h] += usize::from(part > 0.2);
                            full[h] += part.max(0.0);
                            placed[h] =
                                part * self.view[h] > 0.2 && !self.one_camera[h] && !self.quiet[h];
                            placed[h] &= often[h] <= ((part - 0.2) / 0.8).max(0.0).powi(self.dim);
                            self.worst[h] = self.worst[h].max(off.abs());
                        }
                        all += 1;
                        // A report takes longer the more lights it holds.
                        let at = now + 6 * MS + lights as i64 * 11_000;
                        let ring = [0, 1].map(|h| self.on_other[h] && placed[1 - h]);
                        let now_placed =
                            [0, 1].map(|h| ring[h] || placed[h] && !(self.takes && ring[1 - h]));
                        let before = std::mem::replace(&mut self.placed, now_placed);
                        let placed = if self.second_solve {
                            before
                        } else {
                            now_placed
                        };
                        let seen = Arrival::Light(lights as usize, self.vts(exposed), placed);
                        if !self.mute {
                            self.arriving.push((at, seen));
                        }
                    }
                }
                for h in 0..2 {
                    while now >= self.next[h].1 {
                        let (n, sent) = self.next[h];
                        let (_, way) = self.ways[h][n];
                        let burst = self.burst.filter(|_| sent < self.burst_until[h]);
                        let way = burst.map_or(way, |faster| -faster);
                        if self.on[h] && !self.quiet[h] {
                            let report = Arrival::Report(h, self.ticks(h, sent) as u32);
                            (self.arriving).push((sent + way + self.longer[h], report));
                        }
                        let n = (n + 1) % self.ways[h].len();
                        let gap = burst.map_or(self.ways[h][n].0.max(MS), |_| MS);
                        self.next[h] = (n, sent + gap);
                    }
                }
                // Asking takes most of a test's time.
                let due = (half % 4 == 0).then(|| self.timing.due(now));
                for (side, blink) in due.into_iter().flatten() {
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
                        (at, Arrival::Light(n, us, placed)) => {
                            self.timing.exposure(n, us, at);
                            if self.solver {
                                self.timing.solved(placed, self.moves, at);
                            }
                        }
                        (at, Arrival::Report(h, t)) => self.timing.heard(side(h), t, at),
                        (at, Arrival::Taken(h, blink)) => {
                            self.follows[h] = Some(blink);
                            self.timing.taken(side(h), blink.sequence, at);
                        }
                    }
                }
            }
            self.light = full.map(|f| f / f64::from(all.max(1)));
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
        assert!(all[19] < FULL_NS, "{all:?}");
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

    /// Without a solver the lights of all cameras bring the flash back. With one a link that takes
    /// longer does not move the flash.
    #[test]
    fn lights_that_fall_bring_the_flash_back_to_where_it_was_good() {
        for (solver, dims) in [(false, 1..=3), (true, 0..=0)] {
            let mut w = World::new(KNOWN);
            w.solver = solver;
            w.held(40_000);
            // From now on every report takes 0.9 ms more. The window forgets the fast ones 30 s
            // later.
            w.longer = [900_000, 0];
            w.run(28_000);
            let mut dim = 0;
            for _ in 0..20 {
                w.worst = [0; 2];
                w.run(1_000);
                dim += usize::from(w.worst[0] > 800_000);
            }
            assert!(dims.contains(&dim), "solver {solver}: {dim} of 20 s");
            assert!(w.worst[0] < 650_000, "{:?}", w.worst);
        }
    }

    /// In view, a link that takes more or less time for good after ten minutes. The solver places
    /// the hand down to a fifth of its light, so nothing would look for a better place.
    #[test]
    fn a_link_that_changes_for_good_does_not_take_the_light_of_a_hand_in_view() {
        for us in [-1_000, 1_500] {
            let mut w = World::new(KNOWN);
            w.longer[0] = 1_500_000;
            w.held(600_000);
            w.longer[0] += us * 1_000;
            let light: Vec<f64> = (0..15).map(|_| (w.run(60_000), w.light[0]).1).collect();
            println!("link {us} us: light per minute {light:.2?}");
            assert!(light.iter().all(|&l| l > 0.95), "{light:?}");
            // The log tells how far the link is from the flash's place.
            let light = w.timing.light(Side::Left).unwrap();
            let off = light.link_ns.unwrap() - light.moved_ns.unwrap();
            assert!((off + us * 1_000).abs() < 500_000, "{us}: {off}");
        }
    }

    /// The same on top of what a real link does. That bends the clocks' line towards the step, so a
    /// part of the step stays for good.
    #[test]
    fn a_link_that_changes_for_good_costs_little_light_on_a_real_link() {
        let light = std::thread::scope(|scope| {
            let one = |line: usize| {
                let mut w = World::with(CYCLE_NS, KNOWN, 2 * 7919 + 9);
                w.slower = [-10.0, -10.0, 0.0];
                let mut lit = 0.0;
                for second in 0..1_800 {
                    let (s, step) = (second + 314, second / 600 * MS);
                    let at = |m: i64| link_at(line, m, 2);
                    let way = at(s / 60) + (at(s / 60 + 1) - at(s / 60)) * (s % 60) / 60;
                    w.longer[0] = 2_000_000 + way + step.min(MS);
                    if second == 0 {
                        w.held(8_000);
                    }
                    w.run(1_000);
                    lit += if second < 600 {
                        0.0
                    } else {
                        w.light[0] / 1_200.0
                    };
                }
                println!("line {line}: light {lit:.2} in the 20 minutes after the step");
                lit
            };
            let all: Vec<_> = (0..4).map(|line| scope.spawn(move || one(line))).collect();
            all.into_iter()
                .map(|l| l.join().unwrap() / 4.0)
                .sum::<f64>()
        });
        assert!(light > 0.8, "{light}");
    }

    /// A controller connects anew after ten minutes, and its hand comes and goes from the first
    /// minute on. Its link is one of a real session, which tells a wrong rate for minutes.
    #[test]
    fn a_new_connection_goes_on_with_the_clocks_rate() {
        let mut light = 0.0;
        for seed in 16..24 {
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919 + 3);
            let (line, start) = (seed as usize % 2 * 2, i64::from(seed / 2));
            let ppm = [10.0, -10.0][seed as usize / 2 % 2];
            w.slower = [ppm, ppm, 0.0];
            w.longer[0] = 2_000_000;
            w.held(600_000);
            w.quiet[0] = true;
            w.timing.gone(Side::Left);
            w.run(2_000);
            w.quiet[0] = false;
            w.run(10_000);
            assert!(w.timing.found(Side::Left));
            let rate = w.timing.light(Side::Left).unwrap().clock_ppm;
            assert!((rate + ppm).abs() < 0.5 && w.timing.hands[0].line.at.len() < 2);
            let mut one = 0.0;
            for n in 0..30 {
                w.longer[0] = 2_000_000 + link_at(line, start + n / 7, seed);
                w.view[0] = 0.0;
                w.run(4_000);
                w.view[0] = 1.0;
                w.run(4_000);
                one += w.light[0] / 30.0;
            }
            println!("second connection {seed}: light {one:.2}");
            light += one / 8.0;
        }
        println!("light in the first minutes of a second connection: {light:.3}");
        assert!(light > 0.88, "{light}");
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

    /// The lights of the room come and go, as for a head that turns, for `s` seconds and more.
    fn among_lamps(w: &mut World, s: i64, mut each: impl FnMut(&World)) {
        let end = w.now + s * 1_000 * MS;
        while w.now < end {
            w.room = w.random(20) as f64;
            let ms = 1_000 + w.random(4_000);
            w.run(ms);
            each(w);
        }
        w.room = 3.0;
    }

    /// As in the app: no delay is known at the start.
    fn world(seed: u32) -> World {
        World::with(CYCLE_NS, [None; 2], seed * 7919 + 3)
    }

    /// The left hand found where one camera sees it, so that nothing proves its delay.
    fn unproven(seed: u32) -> World {
        let mut w = world(seed);
        w.one_camera = [true, false];
        w.switch_on(0);
        assert!(w.timing.hands[0].proof.is_some());
        w
    }

    /// The same, 4 ms beside the light.
    fn false_one(seed: u32) -> World {
        let mut w = unproven(seed);
        let delay = w.timing.hands[0].delay.unwrap() + 4 * MS;
        let told = w.told[0];
        while w.told[0] == told {
            w.timing.hands[0].go_to(delay, 0);
            w.run(1);
        }
        w.timing.hands[0].go_to(delay, 0);
        w.one_camera = [false; 2];
        w.run(100);
        assert_eq!(w.run(100)[0], 0.0);
        w
    }

    /// The same with a proven right hand. The left controller lay out of view until then.
    fn false_beside_a_proven(seed: u32) -> World {
        let mut w = false_one(seed);
        (w.view[0], w.moves[0]) = (0.0, false);
        w.timing.hands[1].known = Some(16_530_000);
        w.switch_on(1);
        w.run(1_500);
        (w.view[0], w.moves[0]) = (1.0, true);
        assert!(w.timing.hands[0].proof.is_some() && w.timing.hands[1].proof.is_none());
        assert_eq!(w.run(100), [0.0, 1.0]);
        w
    }

    /// Runs until the search, or that there is none, is as asked.
    fn until(w: &mut World, search: impl Fn(Option<&Search>) -> bool) {
        let end = w.now + 100_000 * MS;
        while !search(w.timing.search.as_ref()) {
            assert!(w.now < end, "it never comes: {:?}", w.timing.news());
            w.run(10);
        }
    }

    /// Until a search made the command that will light the left hand. The controller takes it
    /// `late` ms later than it would.
    fn until_a_right_try_waits(w: &mut World, late: i64) {
        for _ in 0..100_000 {
            w.run(1);
            let waits = w.arriving.iter().position(|(_, a)| match a {
                Arrival::Taken(0, _) => w.timing.search.is_some(),
                _ => false,
            });
            let Some(n) = waits else { continue };
            let Arrival::Taken(_, blink) = w.arriving[n].1 else {
                unreachable!()
            };
            let now = w.follows[0].replace(blink);
            let off = w.off_by(0, w.exposures * w.period).unwrap();
            w.follows[0] = now;
            if off.abs() < FULL_NS {
                w.arriving[n].0 += late * MS;
                return;
            }
        }
        panic!("no right try");
    }

    /// No light report comes for `ms`: the search that runs is dropped.
    fn gap_of(w: &mut World, ms: i64) {
        w.mute = true;
        w.run(ms);
        w.mute = false;
        assert!(w.timing.search.is_none());
    }

    /// The seconds until the left hand is lit.
    fn until_lit(w: &mut World, most: i64) -> Option<f64> {
        let lit = (0..most * 10).find(|_| w.run(100)[0] > 0.9);
        lit.map(|tenths| tenths as f64 / 10.0)
    }

    /// Lights that come up during a try look like the hand's. The hand is searched for again
    /// until something places it.
    #[test]
    fn a_delay_that_lamps_gave_does_not_stay() {
        let (mut fooled, mut waits) = (0, Vec::new());
        for seed in 0..16 {
            let mut w = world(seed);
            w.on = [true; 2];
            w.view = [0.0; 2];
            let mut found = false;
            among_lamps(&mut w, 60, |w| found |= w.timing.found(Side::Left));
            fooled += u32::from(found);
            w.view = [1.0; 2];
            waits.push(until_lit(&mut w, 400).expect("dark for good"));
        }
        waits.sort_by(f64::total_cmp);
        println!("{fooled} of 16 found by lamps; seconds to the light: {waits:?}");
        assert!(fooled > 12 && waits[8] < 20.0 && waits[14] < 70.0);
        // In view all along, and in and out of it.
        for (seed, away) in [(0, 0), (1, 0), (2, 2_000), (3, 2_000), (4, 4_000)] {
            let mut w = false_beside_a_proven(seed);
            let proven = (0..200).position(|_| {
                w.view = [0.0; 2];
                let out = w.random(away + 1);
                w.run(out);
                w.view = [1.0; 2];
                w.run(1_000);
                w.timing.hands[0].proof.is_none()
            });
            assert!(proven.unwrap() < 60, "{proven:?}");
            w.run(2_000);
            assert_eq!(w.run(1_000), [1.0; 2]);
        }
    }

    /// Found, but out of view before anything placed it, and back at any time. If its controller
    /// lay on a table meanwhile, nothing asked: its light is there. If it moved, that holds unless
    /// a search runs, or a delay that lamps gave is on trial. Those end within seconds.
    #[test]
    fn a_right_delay_that_nothing_proved_is_not_lost() {
        for (lamps, moves) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut waits = Vec::new();
            for seed in 0..8 {
                let mut w = unproven(seed);
                w.one_camera = [false; 2];
                w.view = [0.0; 2];
                w.moves = [moves; 2];
                let away = 1 + w.random(200);
                match lamps {
                    true => among_lamps(&mut w, away, |_| ()),
                    false => {
                        w.run(away * 1_000);
                    }
                }
                let hand = &w.timing.hands[0];
                let rests = w.timing.search.is_none() && hand.old.is_none();
                w.moves = [true; 2];
                w.view = [1.0; 2];
                let lit = until_lit(&mut w, 60).unwrap_or(999.0);
                assert!(rests || moves, "{seed}: asked while it lay");
                assert!(lit < 0.2 || !rests, "{seed}: {lit} s in a rest");
                waits.push(lit);
                w.run(6_000);
                assert!(w.timing.hands[0].proof.is_none(), "{seed}: not proven");
            }
            waits.sort_by(f64::total_cmp);
            println!(
                "lamps {lamps}, moves {moves}: seconds to the light: {:?}",
                &waits[4..]
            );
            assert!(waits[7] < 8.0, "{waits:?}");
        }
    }

    /// Ten minutes where one camera sees the left hand. It keeps its light. Nothing is asked while
    /// its controller lies on a table. In a hand that moves it is, less and less often, and the
    /// right one, proven, loses little of its own light to that.
    #[test]
    fn a_hand_that_one_camera_sees_takes_little_of_the_others_light() {
        for moves in [false, true] {
            let mut w = unproven(1);
            w.switch_on(1);
            w.moves[0] = moves;
            let (mut lit, mut asks, mut searching) = ([0.0; 2], Vec::new(), false);
            for tenth in 0..6_000 {
                let now = w.run(100);
                lit = [0, 1].map(|h| lit[h] + now[h] / 6_000.0);
                if !searching && w.timing.search.is_some() {
                    asks.push(tenth / 10);
                }
                searching = w.timing.search.is_some();
            }
            println!("moves {moves}: lit in ten minutes {lit:?}, asked at {asks:?}");
            assert!(w.timing.hands[0].proof.is_some() && w.timing.hands[1].proof.is_none());
            if moves {
                assert!(lit[0] > 0.95 && lit[1] > 0.91, "{lit:?}");
                // A search takes up to 5 s, and the rest after it is a minute at most.
                let gaps: Vec<_> = asks.windows(2).map(|a| a[1] - a[0]).collect();
                assert!(
                    gaps.is_sorted() && (60..=66).contains(gaps.last().unwrap()),
                    "{gaps:?}"
                );
            } else {
                assert!(asks.is_empty() && lit[1] > 0.999, "{asks:?} {lit:?}");
            }
        }
    }

    /// Both hands have a false delay. A search that started from the other one's would find that
    /// again and again.
    #[test]
    fn an_ask_does_not_start_from_the_others_unproven_delay() {
        let mut w = false_one(1);
        w.timing.hands[1].delay = Some(0);
        let start = |w: &World| {
            let t = &w.timing;
            t.tries(Side::Right)[0] - t.late(Side::Right)
        };
        assert_eq!(start(&w), 0);
        // As it has a delay, its search is a short one.
        assert_eq!(w.timing.tries(Side::Right).len(), 3);
        w.timing.hands[0].known = Some(MS);
        assert_eq!(start(&w), MS);
        // One without a delay takes what there is: most often it is right.
        w.timing.hands[1].delay = None;
        let theirs = w.timing.known(Side::Left).unwrap();
        assert_ne!(theirs, MS);
        assert_eq!(start(&w), theirs);
    }

    /// How far the left hand's flash is from its best place.
    fn beside(w: &World) -> i64 {
        w.off_by(0, w.exposures * w.period).unwrap().abs()
    }

    /// A search whose first try is `off` ns beside the best place of the left hand. The right one
    /// is proven.
    fn searched_beside(seed: u32, off: i64) -> World {
        let mut w = world(seed);
        w.switch_on(1);
        // Until the clock of the left one is good.
        w.on[0] = true;
        w.timing.hands[0].rest_until_ns = i64::MAX;
        w.run(35_000);
        w.timing.hands[0].known = Some(BEST_NS[0] + off);
        w.timing.hands[0].rest_until_ns = 0;
        w
    }

    /// The first try is at the edge of the left hand's light, and the hand leaves the view before
    /// the try that would show more of it. That delay is not proven, however often it places the
    /// hand: once the hand is back the search goes on, and ends in full light.
    #[test]
    fn a_hand_that_leaves_during_its_search_is_not_kept_at_the_edge_of_its_light() {
        for seed in 0..8 {
            let mut w = searched_beside(seed, 800_000 + 30_000 * i64::from(seed));
            // Before the second try, or before the third.
            let tries = 1 + seed as usize % 2;
            until(&mut w, |s| s.is_some_and(|s| s.seen.len() == tries));
            assert!(w.timing.search.as_ref().unwrap().places >= PLACES);
            w.view[0] = 0.0;
            until(&mut w, |s| s.is_none());
            w.run(3_000);
            let edge = beside(&w);
            assert!(edge > FULL_NS && edge < DARK_NS, "{seed}: {edge} ns");
            assert!(w.timing.hands[0].proof.is_some(), "{seed}: proven there");
            assert_eq!(w.run(1_000)[1], 1.0, "{seed}: asked while it is away");
            w.view[0] = 1.0;
            w.run(6_000);
            assert!(beside(&w) < FULL_NS, "{seed}: {} ns", beside(&w));
            assert!(w.timing.hands[0].proof.is_none(), "{seed}: not proven");
            assert_eq!(w.run(5_000), [1.0, 1.0], "{seed}");
        }
    }

    /// It is judged anew until the first try goes out whether the hand is in its light still.
    #[test]
    fn a_search_that_loses_the_hand_before_its_first_try_starts_over() {
        let mut w = searched_beside(1, 600_000);
        until(&mut w, |s| s.is_some_and(|s| s.seen.len() == 1));
        w.view[0] = 0.0;
        until(&mut w, |s| s.is_none());
        w.view[0] = 1.0;
        until(&mut w, |s| s.is_some_and(|s| !s.seen.is_empty()));
        let search = w.timing.search.as_mut().unwrap();
        assert!(search.trying.is_none());
        // The solver placed it at first.
        (search.dark.lights, search.places) = (0, 1);
        w.run(1);
        let search = w.timing.search.as_ref().unwrap();
        assert!(search.seen.is_empty() && search.hit_ns.is_none());
    }

    /// A hand with few lights is seen in one try. In the first row the room has got darker when it
    /// is back, and shows fewer lights with the hand than it did without: the search goes on as the
    /// solver places the hand, for one try. In the second one that try shows only the room's many
    /// lights, and another follows.
    #[test]
    fn a_search_goes_on_in_a_darker_room_or_a_bright_one() {
        for (off, before, now, tries) in [(600_000, 15.0, 3.0, 1), (-600_000, 20.0, 20.0, 2)] {
            let mut w = searched_beside(1, off);
            (w.room, w.view[0]) = (before, 0.3);
            until(&mut w, |s| s.is_some_and(|s| s.seen.len() == 1));
            w.view[0] = 0.0;
            until(&mut w, |s| s.is_none());
            let hand = &w.timing.hands[0];
            assert!(hand.seen_once.is_some() && hand.dark >= before as f32);
            (w.room, w.view[0]) = (now, 0.3);
            until(&mut w, |s| s.is_some());
            w.run(2_500 + tries * 1_000);
            assert!(w.timing.hands[0].proof.is_none(), "{:?}", w.timing.news());
            let beside = beside(&w);
            assert!(beside < 300_000, "{before} {now}: {beside} ns");
            assert_eq!(w.run(5_000), [1.0, 1.0]);
        }
    }

    /// A search asks about a delay, and its first try is that delay by chance. It is no search that
    /// goes on: when it sees the hand twice, it has one more try to make, and `old` is kept.
    #[test]
    fn a_search_that_starts_at_the_hands_own_delay_does_not_go_on() {
        let mut w = unproven(1);
        w.view = [0.0; 2];
        until(&mut w, |s| s.is_some());
        let delay = w.timing.hands[0].delay.unwrap();
        let late = w.timing.late(Side::Left);
        w.timing.hands[0].known = Some((delay - late).rem_euclid(CYCLE_NS));
        // What is placed before the first try is not of that try.
        w.timing.solved([true, false], [true; 2], w.now);
        assert_eq!(w.timing.search.as_ref().unwrap().places, 1);
        until(&mut w, |s| s.is_some_and(|s| s.trying.is_some()));
        let search = w.timing.search.as_ref().unwrap();
        assert_eq!((search.trying, search.places), (Some(delay), 0));
        w.view = [1.0; 2];
        until(&mut w, |s| s.is_none_or(|s| s.seen.len() == 2));
        assert!(w.timing.search.is_some());
        until(&mut w, |s| s.is_none());
        assert_eq!(w.timing.hands[0].old, Some(delay));
    }

    /// The hand is there for a moment while the search rests, and away when it could go on: that
    /// would find nothing.
    #[test]
    fn a_search_goes_on_only_while_the_hand_is_in_view() {
        let mut w = searched_beside(1, 600_000);
        until(&mut w, |s| s.is_some_and(|s| s.seen.len() == 1));
        w.view[0] = 0.0;
        w.moves[0] = false;
        until(&mut w, |s| s.is_none());
        w.timing.hands[0].seen_once = Some(w.now + 5_000 * MS);
        w.view[0] = 1.0;
        w.run(1_500);
        w.view[0] = 0.0;
        w.run(10_000);
        assert_eq!(w.timing.hands[0].ended, 1);
        w.view[0] = 1.0;
        w.run(4_000);
        assert!(w.timing.hands[0].proof.is_none() && beside(&w) < FULL_NS);
    }

    /// A search that goes on is over as soon as a second try shows the hand. What it found stays
    /// when the hand leaves right after, before anything placed it there.
    #[test]
    fn a_search_that_goes_on_is_over_at_the_second_light() {
        for one_camera in [true, false] {
            let mut w = searched_beside(1, 600_000);
            until(&mut w, |s| s.is_some_and(|s| s.seen.len() == 1));
            w.view[0] = 0.0;
            until(&mut w, |s| s.is_none());
            w.view[0] = 1.0;
            until(&mut w, |s| s.is_some());
            w.one_camera[0] = one_camera;
            until(&mut w, |s| s.is_none_or(|s| s.trying.is_some()));
            let from = w.now;
            until(&mut w, |s| s.is_none());
            assert!(w.now - from < 1_100 * MS, "one try: {} ns", w.now - from);
            w.view[0] = 0.0;
            let delay = w.timing.hands[0].delay;
            w.run(4_000);
            assert_eq!(w.timing.hands[0].delay, delay);
            assert!(beside(&w) < FULL_NS);
        }
    }

    /// The hand is seen in one try only of a search that asks about a false delay. Places enough to
    /// prove a delay end the wait for the false one.
    #[test]
    fn a_hand_seen_once_does_not_get_its_false_delay_back() {
        let mut w = false_beside_a_proven(1);
        until(&mut w, |s| s.is_some_and(|s| s.seen.len() == 1));
        assert!(w.timing.search.as_ref().unwrap().places >= PLACES);
        w.view[0] = 0.0;
        until(&mut w, |s| s.is_none());
        let delay = w.timing.hands[0].delay;
        assert!(w.timing.hands[0].seen_once.is_some());
        w.run(4_000);
        assert_eq!(w.timing.hands[0].delay, delay);
        w.view[0] = 1.0;
        w.run(6_000);
        assert_eq!(w.run(5_000), [1.0, 1.0]);
    }

    /// The hand leaves again when the search goes on. It does so once. If the hand left before the
    /// first try, it does later, after a rest: not each time the hand comes.
    #[test]
    fn a_search_goes_on_once() {
        for (tried, times) in [(true, 1..=1), (false, 2..=3)] {
            let mut w = searched_beside(1, 600_000);
            until(&mut w, |s| s.is_some_and(|s| s.seen.len() == 1));
            let mut searches = 0;
            for _ in 0..12 {
                w.view[0] = 0.0;
                until(&mut w, |s| s.is_none());
                w.run(1_000);
                w.view[0] = 1.0;
                let from = w.now;
                while w.now < from + 1_000 * MS && w.timing.search.is_none() {
                    w.run(10);
                }
                searches += usize::from(w.timing.search.is_some());
                until(&mut w, |s| !tried || s.is_none_or(|s| s.trying.is_some()));
            }
            assert!(times.contains(&searches), "{tried}: {searches}");
        }
    }

    /// The light reports stop while a search flashes a hand with a false delay at the right place.
    /// What that flash places does not prove the false delay. The search is gone, a new one finds
    /// the hand, and the other one has its light again.
    #[test]
    fn a_gap_in_the_light_reports_ends_an_ask_and_proves_nothing() {
        for (seed, gap) in [(0, 600), (1, 1_100), (2, 3_000), (3, 10_000), (4, 1_100)] {
            for two in [false, true] {
                let mut w = match two {
                    true => false_beside_a_proven(seed),
                    false => false_one(seed),
                };
                until(&mut w, |s| s.is_some_and(|s| s.trying.is_some()));
                assert!(until_lit(&mut w, 10).is_some());
                assert!(w.timing.search.is_some());
                gap_of(&mut w, gap);
                w.run(1_300);
                assert!(w.timing.hands[0].proof.is_some(), "{seed}: proven");
                w.run(25_000);
                assert!(w.timing.hands[0].proof.is_none(), "{seed}: not found");
                assert_eq!(w.run(5_000), [1.0, f64::from(u8::from(two))], "{seed}");
            }
        }
    }

    /// The gap starts between the command for the right place and the controller taking it, which
    /// comes after the search is gone. That flash too proves nothing.
    #[test]
    fn a_command_of_a_dropped_search_that_is_taken_late_proves_nothing() {
        for (seed, two) in (0..4).flat_map(|seed| [(seed, false), (seed, true)]) {
            let mut w = match two {
                true => false_beside_a_proven(seed),
                false => false_one(seed),
            };
            until_a_right_try_waits(&mut w, 700);
            gap_of(&mut w, 1_100);
            assert!(
                w.run(100)[0] > 0.9,
                "{seed} {two}: no light to be placed by"
            );
            while w.timing.search.is_none() {
                w.run(10);
                let hand = &w.timing.hands[0];
                assert!(hand.proof.is_some(), "{seed} {two}: proven");
            }
            w.run(25_000);
            assert!(w.timing.hands[0].proof.is_none(), "{seed} {two}: not found");
            assert_eq!(w.run(5_000), [1.0, f64::from(u8::from(two))], "{seed}");
        }
    }

    /// The same while a hand is searched for the first time, at any moment of that.
    #[test]
    fn a_gap_in_the_light_reports_does_not_end_the_searching() {
        for (seed, gap) in [(0, 600), (1, 1_100), (2, 3_000), (3, 10_000), (4, 1_100)] {
            for two in [false, true] {
                let mut w = world(seed);
                if two {
                    w.switch_on(1);
                    w.run(1_500);
                }
                w.on[0] = true;
                until(&mut w, |s| s.is_some_and(|s| s.side == Side::Left));
                w.run(i64::from(seed) * 700);
                assert!(w.timing.search.is_some());
                gap_of(&mut w, gap);
                w.run(20_000);
                assert!(w.timing.hands[0].proof.is_none(), "{seed}: not found");
                assert_eq!(w.run(5_000), [1.0, f64::from(u8::from(two))], "{seed}");
            }
        }
    }

    /// The hand comes into view as a search starts, and every try is as bright as its own delay:
    /// none is seen. Then lamps are. The places of the tries before are not theirs.
    #[test]
    fn places_of_a_try_that_was_not_seen_do_not_prove_the_next() {
        let mut w = unproven(1);
        w.one_camera = [false; 2];
        w.view = [0.0; 2];
        // The tries beside the first are 6 ms from it.
        w.timing.hands[0].misses = 3;
        until(&mut w, |s| s.is_some());
        w.view = [1.0; 2];
        until(&mut w, |s| s.is_none_or(|s| s.places >= PLACES));
        let right = w.timing.hands[0].delay;
        until(&mut w, |s| s.is_none_or(|s| s.tries.len() < 2));
        w.room = 90.0;
        until(&mut w, |s| s.is_none());
        w.room = 3.0;
        let hand = &w.timing.hands[0];
        assert!(hand.old == right && hand.delay != right && hand.proof.is_some());
        assert!(until_lit(&mut w, 8).is_some());
    }

    /// The hand goes down as soon as its delay is found: the places during the search count, also
    /// when they come from a second solve, a report later.
    #[test]
    fn a_hand_placed_during_its_search_is_not_searched_for_again() {
        for second_solve in [false, true] {
            let mut w = World::new(KNOWN);
            w.second_solve = second_solve;
            w.switch_on(0);
            w.timing.news();
            w.view = [0.0; 2];
            w.run(60_000);
            assert_eq!(w.timing.news(), Vec::<String>::new());
        }
    }

    /// The solver can take the other hand's ring for this one's.
    #[test]
    fn a_place_on_the_other_ring_does_not_prove_a_delay() {
        let mut w = false_one(1);
        w.view = [0.0, 1.0];
        w.moves[0] = false;
        w.on_other = [true, false];
        w.switch_on(1);
        // The search is over, and the left one's flash is still aside.
        while w.timing.hands[0].aside {
            w.run(10);
        }
        // Both flash at their own delays, and now and then a few places are wrong.
        for _ in 0..5 {
            w.on_other = [true, false];
            w.run(200);
            w.on_other = [false; 2];
            assert!(w.timing.hands[0].proof.as_ref().unwrap().places > 6);
            w.run(30_000);
        }
        w.moves[0] = true;
        w.view = [1.0; 2];
        assert!(until_lit(&mut w, 20).is_some());
        w.run(6_000);
        assert!(w.timing.hands[0].proof.is_none());
    }

    /// A hand that comes into view for 0.1 s every 9.1 s is proven too.
    #[test]
    fn short_glimpses_prove_a_delay() {
        let mut w = unproven(1);
        w.one_camera = [false; 2];
        w.switch_on(1);
        for _ in 0..12 {
            w.view[0] = 0.0;
            w.run(9_000);
            w.view[0] = 1.0;
            w.run(100);
        }
        assert!(w.timing.hands[0].proof.is_none());
    }

    /// A flash that the controller did not take yet is still at another place.
    #[test]
    fn a_place_counts_only_for_a_command_that_was_taken() {
        let mut w = false_one(1);
        w.timing.hands[0].taken_ns = None;
        for _ in 0..PLACES {
            w.timing.solved([true; 2], [true; 2], w.now);
        }
        assert!(w.timing.hands[0].proof.is_some());
    }

    /// Of two hands the one without a delay is searched for first. What is placed of the other
    /// one meanwhile is not of that search.
    #[test]
    fn a_hand_without_a_delay_goes_before_one_that_is_asked_about() {
        let mut w = unproven(1);
        w.view = [0.0; 2];
        w.on[1] = true;
        w.timing.hands[1].rest_until_ns = i64::MAX;
        w.run(1_000);
        while !w.timing.hands[0].settled(w.now) {
            w.run(1);
        }
        w.timing.hands[0].proof.as_mut().unwrap().exposures = UNPROVEN;
        (0..2).for_each(|h| w.timing.hands[h].rest_until_ns = 0);
        w.run(1);
        assert_eq!(w.timing.search.as_ref().map(|s| s.side), Some(Side::Right));
        until(&mut w, |s| s.is_none_or(|s| s.trying.is_some()));
        w.timing.hands[0].flashes = false;
        w.timing.hands[0].aside = false;
        w.timing.solved([true, false], [true; 2], w.now);
        assert_eq!(w.timing.search.as_ref().unwrap().places, 0);
    }

    /// A delay on trial is given back before anything is asked, also when the next command has to
    /// wait: a search then would lose the one before it. Lying still does not keep it either.
    #[test]
    fn no_search_asks_while_a_delay_waits() {
        for (exposures, moves) in [(UNPROVEN, true), (0, false)] {
            let mut w = unproven(1);
            w.moves[0] = moves;
            let hand = &mut w.timing.hands[0];
            let right = hand.delay.unwrap();
            hand.go_to(right + 4 * MS, 0);
            hand.old = Some(right);
            hand.proof.as_mut().unwrap().exposures = exposures;
            (hand.rest_until_ns, hand.told_ns) = (0, Some(w.now));
            w.run(5_000);
            assert_eq!(w.timing.hands[0].delay, Some(right));
        }
    }

    /// A controller that goes takes no unproven delay with it, but for want of a better one. It
    /// starts over with the asking.
    #[test]
    fn an_unproven_delay_is_not_the_first_try_of_the_next_connection() {
        let mut w = false_one(1);
        let hand = &mut w.timing.hands[0];
        (hand.known, hand.misses, hand.asked) = (Some(550_000), 2, 4);
        w.on[0] = false;
        w.timing.gone(Side::Left);
        w.follows[0] = None;
        let hand = &w.timing.hands[0];
        assert_eq!((hand.known, hand.misses, hand.asked), (Some(550_000), 2, 0));
        w.run(2_000);
        let (first, _) = w.switch_on(0);
        assert!(first < 1_500, "{first}");

        // Lamps gave it, and the other hand's search ran since: nothing was solved for it yet.
        let mut w = world(1);
        w.on[0] = true;
        w.run(1_000);
        w.timing.hands[0].go_to(9 * MS, 0);
        (w.timing.hands[0].known, w.timing.hands[0].asked) = (Some(550_000), 1);
        w.timing.gone(Side::Left);
        assert_eq!(w.timing.hands[0].known, Some(550_000));

        // The one before is better than the one on trial.
        let mut w = unproven(1);
        let right = w.timing.known(Side::Left).unwrap();
        let delay = w.timing.hands[0].delay.unwrap();
        w.timing.hands[0].go_to(delay + 4 * MS, 0);
        w.timing.hands[0].old = Some(delay);
        w.timing.gone(Side::Left);
        assert_eq!(w.timing.hands[0].known, Some(right));
    }

    /// The solver places the hand by its delay: the next search tries that one first, and alone
    /// with the two beside it, whatever was missed before.
    #[test]
    fn a_proof_ends_the_misses() {
        let mut w = unproven(1);
        w.timing.hands[0].misses = 3;
        w.one_camera = [false; 2];
        w.run(1_000);
        let hand = &w.timing.hands[0];
        assert!(hand.proof.is_none() && hand.known.is_some());
        assert_eq!((hand.misses, hand.asked), (0, 0));
    }

    /// Both hands were placed once. Then they come and go for 15 minutes, out of view for up to
    /// four, among lights that change: neither is searched for again.
    #[test]
    fn a_hand_that_was_placed_keeps_its_delay_out_of_view() {
        let mut w = World::new(KNOWN);
        w.held(5_000);
        w.timing.news();
        let (end, mut n) = (w.now + 15 * 60_000 * MS, 0);
        while w.now < end {
            let away = 20 + w.random(220);
            w.view = [[0.0, 0.0], [0.0, 1.0], [1.0, 0.0]][n % 3];
            among_lamps(&mut w, away, |w| {
                assert!(w.timing.found(Side::Left) && w.timing.found(Side::Right));
                assert!(w.timing.search.is_none());
            });
            w.view = [1.0; 2];
            w.run(2_000);
            let lit = w.run(1_000);
            assert!(lit.iter().all(|&l| l > 0.9), "{n}: {lit:?}");
            n += 1;
        }
        // Some looks see it as it comes back. None of them moves it, and nothing searches.
        let news = w.timing.news();
        assert!(news.iter().all(|n| n.ends_with(" moved=0")), "{news:?}");
    }

    /// The left controller's reports pause for `ms`, and the timing is told as in the app.
    fn pause_of(w: &mut World, ms: i64) {
        w.quiet[0] = true;
        w.run(500);
        w.timing.silent(Side::Left);
        w.run(ms - 500);
        w.quiet[0] = false;
    }

    /// The Bluetooth link of the left controller gets slower or faster while that hand is out of
    /// view. The cameras go on seeing the right one, so the lights of all cameras tell nothing.
    #[test]
    fn a_hand_whose_link_changed_out_of_view_gets_its_light_back() {
        let mut waits = Vec::new();
        for (seed, us) in (0..).zip([-1_500, -1_000, -800, 800, 1_000, 1_500]) {
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919 + 3);
            w.held(32_000);
            w.view[0] = 0.0;
            w.longer[0] = us * 1_000;
            let right = w.run(60_000)[1];
            w.view[0] = 1.0;
            let lit = until_lit(&mut w, 120).unwrap_or(999.0);
            println!("link {us} us: right lit {right:.3}, left after {lit} s");
            assert!(w.timing.found(Side::Left));
            assert_eq!([right, w.run(5_000)[1]], [1.0; 2], "{us}");
            waits.push(lit);
        }
        assert!(waits.iter().all(|&s| s < 6.0), "{waits:?}");
    }

    /// Four steps of the link to one side and four back, twice, after five minutes: as far as it
    /// goes in a session. In a connection's first minutes it looks like a clock that runs away.
    #[test]
    fn small_changes_of_the_link_do_not_add_up() {
        for step in [-250_000, 250_000] {
            let mut w = World::new(KNOWN);
            w.longer[0] = 1_500_000;
            w.held(300_000);
            let mut light = [0.0; 2];
            for n in 0..16 {
                w.longer[0] += if n / 4 % 2 == 0 { step } else { -step };
                w.run(35_000);
                light = [0, 1].map(|h| light[h] + w.light[h] / 16.0);
            }
            println!("steps of {step} ns: light {light:.3?}");
            assert!(light[0] > 0.85 && light[1] > 0.99, "{light:?}");
        }
    }

    /// Ten minutes of play like those of a session's log: the right hand in view, the left one in
    /// and out of it, and each link's fastest way another one, up to 2.5 ms longer, every 20 to
    /// 60 s.
    #[test]
    fn a_hand_that_comes_and_goes_is_lit_when_it_is_in_view() {
        let (mut away, mut longest) = ([0.0, 0.0], 0.0f64);
        for seed in 0..4 {
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919 + 1);
            w.slower = [0.5, -1.5, 8.5];
            w.held(32_000);
            let (mut link, mut turn, mut dark) = ([w.now; 2], w.now, 0.0f64);
            for minute in 0..10 {
                let (mut lit, mut of) = ([0.0; 2], 0.0);
                for _ in 0..240 {
                    for (h, at) in link.iter_mut().enumerate() {
                        if w.now >= *at {
                            w.longer[h] = w.random(2_500_000);
                            *at = w.now + (20_000 + w.random(40_000)) * MS;
                        }
                    }
                    if w.now >= turn {
                        w.view[0] = 1.0 - w.view[0];
                        turn = w.now + (5_000 + w.random(35_000)) * MS;
                        dark = 0.0;
                    }
                    let now = w.run(250);
                    let seen = w.view[0];
                    lit = [lit[0] + now[0] * seen, lit[1] + now[1]];
                    of += seen;
                    dark = if now[0] < 0.1 { dark + seen / 4.0 } else { 0.0 };
                    longest = longest.max(dark);
                }
                let light = w.timing.light(Side::Left).unwrap();
                println!(
                    "seed {seed} minute {minute}: left lit {:.0} of {:.0} s in view, right {:.0} \
                     of 60, delay {} us, steps back {}, way {} us",
                    lit[0] / 4.0,
                    of / 4.0,
                    lit[1] / 4.0,
                    light.delay_ns.unwrap() / 1000,
                    light.steps_back,
                    light.way_ns.unwrap() / 1000,
                );
                assert!(w.timing.found(Side::Left) && w.timing.search.is_none());
                away = [away[0] + of - lit[0], away[1] + 240.0 - lit[1]];
            }
        }
        println!(
            "dark in view: {:?} s of 40 min, {longest} s at once",
            away.map(|a| a / 4.0)
        );
        assert!(longest < 6.0 && away[0] < 200.0 && away[1] < 240.0);
    }

    /// The reports of the left controller pause, and its lights flash on in plain view. They are
    /// not the room's, and the right hand loses none of its own.
    #[test]
    fn a_pause_in_the_reports_costs_neither_hand_its_light() {
        let mut all = Vec::new();
        for (seed, ms) in (0..).zip([500, 3_000, 3_800, 20_000, 21_000]) {
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919);
            w.held(10_000);
            pause_of(&mut w, ms);
            let lit = w.run(15_000);
            println!("pause {ms} ms: lit {lit:?} in the 15 s after it");
            assert_eq!(w.timing.hands[0].steps_back, 0, "{ms}");
            all.extend(lit);
        }
        assert!(all.iter().all(|&l| l > 0.99), "{all:?}");
    }

    /// The same with a connection that is lost and made anew: the controller flashes on without
    /// one, and the search that follows does not take its lights for the room's.
    #[test]
    fn a_new_connection_finds_the_lights_that_still_flash() {
        let mut waits = Vec::new();
        for seed in 0..24 {
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919);
            w.held(10_000 + i64::from(seed) * 7);
            w.quiet[0] = true;
            w.run(1_000);
            w.timing.gone(Side::Left);
            w.run(1_000);
            w.quiet[0] = false;
            let from = w.now;
            while !w.timing.found(Side::Left) && w.now < from + 60_000 * MS {
                w.run(100);
            }
            waits.push((w.now - from) / MS);
        }
        waits.sort_unstable();
        println!("found after, ms: {waits:?}");
        assert!(waits[23] < 7_000, "{waits:?}");
    }

    /// A hand is out of view for minutes, and now and then the solver puts it on the other one's
    /// lights: often, or after so long that its flash looks far away. That does not move it there.
    #[test]
    fn false_places_do_not_move_the_flash_of_a_hand_out_of_view() {
        let mut all = Vec::new();
        for (ms, least, most) in [
            (200, 1_000, 5_000),
            (400, 1_000, 5_000),
            (800, 1_000, 5_000),
            (3_000, 1_000, 20_000),
            (5_000, 28_000, 40_000),
        ] {
            let mut waits = Vec::new();
            for seed in 0..4 {
                let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919 + 5);
                w.held(32_000);
                w.view[0] = 0.0;
                let until = w.now + 300_000 * MS;
                while w.now < until {
                    w.on_other[0] = true;
                    w.run(ms);
                    w.on_other[0] = false;
                    let rest = least + w.random(most);
                    w.run(rest);
                }
                w.view[0] = 1.0;
                w.run(10_000);
                w.run(1_000);
                waits.push((w.light[0], w.timing.light(Side::Left).unwrap().steps_back));
            }
            println!("false for {ms} ms: light 10 s after the return and moves {waits:.2?}");
            all.extend(waits);
        }
        let moved = all.iter().filter(|a| a.0 < 0.95 || a.1 > 0).count();
        assert!(moved == 0, "{all:?}");
    }

    /// The left hand comes into view and goes for `secs`: `[least, more]` seconds each time.
    /// Returns the part of its full light it had in view, the seconds it was dark there, and of how
    /// many.
    fn views(w: &mut World, away: [i64; 2], seen: [i64; 2], secs: i64) -> (f64, f64, f64) {
        let (end, mut light, mut dark, mut of) = (w.now + secs * 1_000 * MS, 0.0, 0.0, 0.0);
        while w.now < end {
            w.view[0] = 1.0;
            for _ in 0..4 * (seen[0] + w.random(seen[1] + 1)) {
                let lit = w.run(250)[0];
                (light, of) = (light + w.light[0], of + 1.0);
                dark += f64::from(u8::from(lit < 0.1));
            }
            w.view[0] = 0.0;
            let gone = away[0] * 1_000 + w.random(away[1] * 1_000);
            w.run(gone);
        }
        w.view[0] = 1.0;
        (light / of, dark / 4.0, of / 4.0)
    }

    /// A hand that is really 2.4 ms off, as its link changed out of view, is found though it is in
    /// view for some seconds only.
    #[test]
    fn a_hand_that_lost_its_light_is_found_in_short_views() {
        let mut all = [0.0; 2];
        for seed in 0..8 {
            let us = if seed % 2 == 0 { 1_700 } else { -1_700 };
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919 + 3);
            w.held(32_000);
            w.dim = 2;
            w.view[0] = 0.0;
            w.run(20_000);
            w.longer[0] = us * 1_000;
            w.run(60_000);
            let (light, dark, of) = views(&mut w, [2, 2], [4, 4], 300);
            println!("really off by {us} us: light {light:.2}, dark {dark} of {of} s");
            all = [all[0] + light / 8.0, all[1] + dark / 8.0];
        }
        assert!(all[0] > 0.85 && all[1] < 5.0, "{all:?}");
    }

    /// The link changed once and came back. From then on a glance away does not move the flash of a
    /// hand that has its light.
    #[test]
    fn a_glance_away_does_not_move_a_flash_that_is_right() {
        for seed in 0..4 {
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919 + 3);
            w.held(32_000);
            w.longer[0] = 1_500_000;
            w.run(45_000);
            w.longer[0] = 0;
            w.run(30_000);
            let before = w.timing.light(Side::Left).unwrap().steps_back;
            let (light, dark, _) = views(&mut w, [1, 2], [5, 15], 300);
            let moves = w.timing.light(Side::Left).unwrap().steps_back - before;
            println!("glances of 1 to 3 s: light {light:.2}, dark {dark} s, moves {moves}");
            assert!(light > 0.95 && moves == 0, "{light} {moves}");
        }
    }

    /// The link changes by more than a look's half step while the hand is out of view for minutes.
    #[test]
    fn a_link_that_jumps_after_minutes_out_of_view_costs_no_light() {
        for seed in 0..3 {
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919 + 3);
            w.held(32_000);
            w.view[0] = 0.0;
            w.run(180_000);
            w.longer[0] = 2_400_000;
            w.run(45_000);
            w.view[0] = 1.0;
            let wait = until_lit(&mut w, 200).unwrap_or(999.0);
            println!("a jump after three minutes: lit after {wait} s");
            assert!(wait < 5.0, "{wait}");
        }
    }

    /// How far the Bluetooth links of two sessions were from a straight line, a value a minute in
    /// microseconds: left and right of the first, then of the second.
    const LINKS: [&[i64]; 4] = [
        &[242, -80, -856, 338, -140, 294, 218, 663, -335, -33, -311],
        &[-203, 117, -299, 194, 725, -326, 5, -309, -406, 1012, -509],
        &[
            156, -88, 104, -400, -61, 208, 11, -248, 564, 108, -237, -244, 127,
        ],
        &[
            470, 457, -181, -59, -150, 80, -618, -71, 4, -554, -1052, 120, 1553,
        ],
    ];

    /// One of [`LINKS`] in that minute, in ns. Past its end it goes on with five minutes at a time
    /// from both sessions of that hand, in an order that `seed` draws. A series that starts again,
    /// or goes back, would tell the clocks' rate nearly exactly.
    fn link_at(line: usize, minute: i64, seed: u32) -> i64 {
        let own = LINKS[line];
        let more = match minute - own.len() as i64 {
            n if n < 0 => return own[minute as usize] * 1_000,
            n => n as usize,
        };
        let block = more / 5 * 31 + seed as usize * 17 + line * 7 + 1;
        let drawn = (block * 2_654_435_761) >> 7;
        let from = LINKS[(line + drawn % 2 * 2) % 4];
        from[drawn / 2 % (from.len() - 4) + more % 5] * 1_000
    }

    /// A session: both hands are in view for `age` seconds, then the left one goes and comes back.
    /// In odd ones the clocks run apart the other way. In two of four the right hand goes with the
    /// left one, if nothing takes it for that.
    #[derive(Clone, Copy, Debug)]
    struct Session {
        age: i64,
        /// Seconds away, seconds in view after it, and how often.
        gone: (i64, i64, i64),
        /// What the links do: `still`, a `jump` of 2.4 ms or `slow` steps while the hand is away,
        /// or what [`link_at`] says, in a line or in `steps` from minute to minute, or with a
        /// `shift` by 1 ms for good on top.
        link: &'static str,
        ppm: f64,
        /// How long the solver takes the other hand's lights for this one's, 1 to 6 s apart. From
        /// 3001 on that hand is not placed meanwhile.
        wrong_ms: i64,
        dim: i32,
        seed: u32,
    }

    /// What came of it. Light is the part of the full light that a hand in view had.
    #[derive(Default, Debug)]
    struct Outcome {
        /// Of the left hand's returns: the longest wait for any light in seconds, how many had
        /// none, and the light 10 s after the longer ones.
        wait: f64,
        never: u32,
        later: f64,
        /// Per hand: its light, its seconds without any, and its light before the first absence.
        light: [f64; 2],
        dark: [f64; 2],
        before: [f64; 2],
        moves: u32,
    }

    impl Session {
        /// How much longer a report of `h` takes. `part`: which quarter of the absences it is.
        fn link(&self, w: &World, from: i64, part: i64, gone_ms: i64, h: usize) -> i64 {
            let to = if part % 2 == 0 { 2_700_000 } else { 300_000 };
            let (now, ms) = (w.longer[h], (w.now - from) / MS);
            match self.link {
                "still" => 1_500_000,
                "jump" if gone_ms >= self.gone.0 * 500 => to,
                "slow" if gone_ms > 0 && ms % 10_000 == 0 => {
                    now + (to - now).clamp(-200_000, 200_000)
                }
                "jump" | "slow" => now,
                _ => {
                    let second = match self.link {
                        "real1" => false,
                        "shift" => self.seed / 2 % 2 == 1,
                        _ => true,
                    };
                    let s = ms / 1_000 + i64::from(self.seed) * 157;
                    let at = |m: i64| link_at(usize::from(second) * 2 + h, m, self.seed);
                    let part = if self.link == "steps" { 0 } else { s % 60 };
                    let shift = match self.link {
                        "shift" if ms > self.age * 500 => [1, -1][(self.seed as usize + h) % 2],
                        _ => 0,
                    };
                    let way = at(s / 60) + (at(s / 60 + 1) - at(s / 60)) * part / 60;
                    2_000_000 + way + shift * MS
                }
            }
        }

        fn play(&self) -> Outcome {
            let mut w = World::with(CYCLE_NS, KNOWN, self.seed * 7919 + 9);
            let ppm = if self.seed % 2 == 0 {
                self.ppm
            } else {
                -self.ppm
            };
            w.slower = [ppm, ppm, 0.0];
            let from = w.now;
            w.longer = [300_000; 2];
            w.longer = [0, 1].map(|h| self.link(&w, from, 0, 0, h));
            w.held(8_000);
            (w.dim, w.takes) = (self.dim, self.wrong_ms == 3_001);
            let (mut out, mut half) = (Outcome::default(), 0.0);
            while w.now < from + self.age * 1_000 * MS {
                w.longer = [0, 1].map(|h| self.link(&w, from, 0, 0, h));
                w.run(1_000);
                if w.now - from > self.age * 500 * MS {
                    out.before = [0, 1].map(|h| out.before[h] + w.light[h]);
                    half += 1.0;
                }
            }
            let moves = |w: &World| w.timing.light(Side::Left).map_or(0, |l| l.steps_back);
            let (first, mut next, mut seen, mut late) = (moves(&w), w.now, [0.0; 2], 0.0);
            let (away, view, times) = self.gone;
            for n in 0..times {
                let mut wait = None;
                for tenth in -away * 10..view * 10 {
                    let both = self.seed % 4 > 1 && self.wrong_ms == 0;
                    w.view = [tenth >= 0, tenth >= 0 || !both].map(|v| f64::from(u8::from(v)));
                    if tenth % 10 == 0 {
                        let gone_ms = if tenth < 0 {
                            (away * 10 + tenth) * 100
                        } else {
                            0
                        };
                        w.longer = [0, 1].map(|h| self.link(&w, from, n * 4 / times, gone_ms, h));
                    }
                    if self.wrong_ms > 0 && w.now >= next {
                        w.on_other[0] ^= true;
                        let rest = 1_000 + w.random(5_000);
                        next = w.now + if w.on_other[0] { self.wrong_ms } else { rest } * MS;
                    }
                    w.on_other[0] &= tenth < 0;
                    let lit = w.run(100);
                    for h in (0..2).filter(|&h| w.view[h] > 0.0) {
                        out.dark[h] += (1.0 - lit[h]) / 10.0;
                        out.light[h] += w.light[h];
                        seen[h] += 1.0;
                    }
                    if (100..110).contains(&tenth) {
                        out.later += w.light[0];
                        late += 1.0;
                    }
                    if tenth >= 0 && lit[0] > 0.9 {
                        wait = wait.or(Some(tenth as f64 / 10.0));
                    }
                }
                out.never += u32::from(wait.is_none());
                out.wait = out.wait.max(wait.unwrap_or(view as f64));
            }
            out.later /= f64::max(late, 1.0);
            out.light = [0, 1].map(|h| out.light[h] / seen[h]);
            out.before = out.before.map(|l| l / half);
            out.moves = moves(&w) - first;
            out
        }
    }

    /// 90 minutes: the right hand in view all the time, the left one for 20 to 120 s and then away
    /// for 1 to 9 s, each eighth time for 40 s. The clocks' rates change by `warms` millionths from
    /// the start on, in every other pair of seeds from half an hour on. Returns the light of each
    /// ten minutes, per hand.
    fn long(s: Session, warms: f64) -> [Vec<f64>; 2] {
        let mut w = World::with(CYCLE_NS, KNOWN, s.seed * 7919 + 9);
        let ppm = if s.seed % 2 == 0 { s.ppm } else { -s.ppm };
        w.slower = [ppm, ppm, 0.0];
        let from = w.now;
        w.warms = (from + i64::from(s.seed / 2 % 2) * 1_800_000 * MS, warms);
        w.longer = [0, 1].map(|h| s.link(&w, from, 0, 0, h));
        w.held(8_000);
        w.dim = s.dim;
        let (mut turn, mut turns, mut wrong) = (w.now, 0, w.now);
        let mut all = [Vec::new(), Vec::new()];
        while w.now < from + 5_400_000 * MS {
            let (mut light, mut of) = ([0.0; 2], [0.0; 2]);
            let until = from + (all[0].len() as i64 + 1) * 600_000 * MS;
            while w.now < until {
                w.longer = [0, 1].map(|h| s.link(&w, from, 0, 0, h));
                if w.now >= turn {
                    turns += 1;
                    w.view[0] = f64::from(u8::from(turns % 2 == 1));
                    let secs = match turns % 16 {
                        0 => 40,
                        n if n % 2 == 0 => 1 + w.random(9),
                        _ => 20 + w.random(101),
                    };
                    turn = w.now + secs * 1_000 * MS;
                }
                if s.wrong_ms > 0 && w.now >= wrong {
                    w.on_other[0] ^= true;
                    let rest = 1_000 + w.random(5_000);
                    wrong = w.now + if w.on_other[0] { s.wrong_ms } else { rest } * MS;
                }
                w.on_other[0] &= w.view[0] == 0.0;
                w.run(500);
                for h in (0..2).filter(|&h| w.view[h] > 0.0) {
                    light[h] += w.light[h];
                    of[h] += 1.0;
                }
            }
            for h in 0..2 {
                all[h].push(light[h] / of[h]);
            }
        }
        all
    }

    /// Every session is played, on three threads.
    fn play(sessions: &[Session]) -> Vec<(Session, Outcome)> {
        let play = |part: &[Session]| part.iter().map(|s| (*s, s.play())).collect::<Vec<_>>();
        std::thread::scope(|scope| {
            let parts: Vec<_> = (sessions.chunks(sessions.len().div_ceil(3)))
                .map(|part| scope.spawn(move || play(part)))
                .collect();
            parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
        })
    }

    /// Every combination of these.
    fn sessions(
        (ages, all_gone): (&[i64], &[(i64, i64, i64)]),
        (links, ppms): (&[&'static str], &[f64]),
        (wrong, dims, seeds): (&[i64], &[i32], u32),
    ) -> Vec<Session> {
        let mut all = Vec::new();
        for (&age, &gone) in ages
            .iter()
            .flat_map(|a| all_gone.iter().map(move |b| (a, b)))
        {
            for (&link, &ppm) in links.iter().flat_map(|a| ppms.iter().map(move |b| (a, b))) {
                for (&wrong_ms, &dim) in wrong.iter().flat_map(|a| dims.iter().map(move |b| (a, b)))
                {
                    all.extend((0..seeds).map(|seed| Session {
                        age,
                        gone,
                        link,
                        ppm,
                        wrong_ms,
                        dim,
                        seed,
                    }));
                }
            }
        }
        all
    }

    /// A change of the rules in [`Timing::hold`] is judged on all of these, against the rules
    /// before it. `cargo test -p pf-psvr2 grid -- --ignored --nocapture` prints a line for each.
    #[test]
    #[ignore = "16128 sessions, 14 minutes; prints them"]
    fn grid() {
        let gone = [(4, 4, 30), (10, 30, 4), (40, 30, 4), (160, 30, 4)];
        let links = ["still", "shift", "jump", "slow", "real1", "real2", "steps"];
        let ppms = [0.0, 7.0, 10.0, 15.0];
        let wrong = [0, 200, 400, 800, 3_000, 3_001];
        let all = sessions(
            (&[30, 600], &gone),
            (&links, &ppms),
            (&wrong, &[0, 1, 3], 4),
        );
        for (s, out) in play(&all) {
            println!("{s:?} {out:.3?}");
        }
    }

    /// Long sessions, as [`grid`] for shorter ones.
    #[test]
    #[ignore = "160 sessions of 90 minutes, 2 minutes; prints them"]
    fn long_grid() {
        let links = ["real1", "real2", "steps", "shift"];
        let mut all = Vec::new();
        for (wrong, dim) in [(0, 0), (800, 2)] {
            let one = sessions(
                (&[5_400], &[(0, 0, 0)]),
                (&links, &[10.0]),
                (&[wrong], &[dim], 4),
            );
            let warms = [0.0, 1.0, -1.0, 2.0, -2.0];
            all.extend(one.iter().flat_map(|&s| warms.map(|w| (s, w))));
        }
        std::thread::scope(|scope| {
            for part in all.chunks(all.len().div_ceil(3)) {
                scope.spawn(move || {
                    for &(s, warms) in part {
                        let [left, right] = long(s, warms);
                        println!(
                            "Long {} warms {warms} dim {} seed {}: L {left:.3?} R {right:.3?}",
                            s.link, s.dim, s.seed
                        );
                    }
                });
            }
        });
    }

    /// Links and clocks as in two sessions, a solver that errs and one that misses dim hands.
    #[test]
    fn hands_have_their_light_in_sessions_like_the_real_ones() {
        let gone = [(4, 4, 30), (160, 30, 4)];
        let all = sessions(
            (&[30, 300], &gone),
            (&["real1", "real2"], &[10.0]),
            (&[800, 3_001], &[2], 2),
        );
        let (mut light, mut never) = ([0.0; 2], 0);
        for (s, out) in play(&all) {
            assert!(out.light.iter().all(|&l| l > 0.3), "{s:?} {out:.2?}");
            light = [0, 1].map(|h| light[h] + out.light[h] / all.len() as f64);
            never += out.never;
        }
        println!("light {light:.3?}, {never} returns without any");
        assert!(
            light[0] > 0.88 && light[1] > 0.94 && never < 5,
            "{light:?} {never}"
        );
    }

    /// The two devices' clocks do not run apart at the same rate for 90 minutes: a controller warms
    /// in the hand. Both hands keep their light in each ten minutes of it.
    #[test]
    fn a_clock_whose_rate_changes_keeps_its_hands_light_in_a_long_session() {
        let (gone, ppm, wrong_ms, dim) = ((0, 0, 0), 10.0, 0, 0);
        std::thread::scope(|scope| {
            for (link, warms) in [("real1", 2.0), ("real2", -2.0)] {
                scope.spawn(move || {
                    let session = Session {
                        age: 5_400,
                        gone,
                        link,
                        ppm,
                        wrong_ms,
                        dim,
                        seed: 1,
                    };
                    let light = long(session, warms);
                    println!("{link} warms {warms}: {light:.2?}");
                    let mut late = light.iter().flat_map(|l| &l[1..]);
                    assert!(late.all(|&l| l > 0.7), "{link} {warms}: {light:.2?}");
                });
            }
        });
    }

    /// The link jumps in a connection's first minutes, while the hand is out of view. For a while
    /// that looks like a clock that runs away, and the flash has not gone far when it does no more.
    #[test]
    fn a_jump_in_the_first_minutes_does_not_carry_the_flash_away() {
        for (gone, seed) in [((160, 30, 4), 0), ((4, 4, 30), 2)] {
            let session = Session {
                age: 30,
                gone,
                link: "jump",
                ppm: 10.0,
                wrong_ms: 0,
                dim: 0,
                seed,
            };
            let out = session.play();
            println!("{gone:?}: {out:.2?}");
            assert!(out.light[0] > 0.9, "{out:.2?}");
        }
    }

    /// A hand is back while its flash looks half a step beside its place, and a solver that misses
    /// dim hands places it there now and then. That is no reason to stay.
    #[test]
    fn a_hand_that_a_look_places_now_and_then_gets_its_place_back() {
        for (seed, dim) in (0..16).flat_map(|seed| [(seed, 2), (seed, 3)]) {
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919);
            w.held(32_000);
            w.dim = dim;
            w.view[0] = 0.0;
            w.run(8_000 + i64::from(seed) * 230);
            w.view[0] = 1.0;
            w.run(3_000);
            w.run(5_000);
            assert!(w.light[0] > 0.95, "{seed} {dim}: {}", w.light[0]);
        }
    }

    /// The link of two sessions, on clocks that run apart by a rate that is known here.
    #[test]
    fn the_rate_of_two_clocks_is_found_through_the_links_changes() {
        for (line, ppm) in (0..4).flat_map(|l| [-10.0, 0.0, 7.0].map(|p| (l, p))) {
            for start in 0..LINKS[line].len() as i64 {
                let mut clocks = Line::default();
                for s in 0..3_600 {
                    let link = link_at(line, start + s / 60, start as u32);
                    let apart = (ppm * 1_000.0 * s as f64) as i64 + link;
                    clocks.take(s * 1_000 * MS, apart);
                    let most = match s {
                        900.. => 1.5,
                        600.. => 2.0,
                        300.. => 7.5,
                        _ => 20.0 + ppm.abs(),
                    };
                    let rate = clocks.rate();
                    assert!((rate - ppm).abs() < most, "{ppm} {start} {s}: {rate}");
                }
                assert!((clocks.rate() - ppm).abs() < 1.0 && clocks.at.len() == LINE_VALUES);
                // The same controller, with a new connection.
                let again = clocks.again();
                assert!((again.rate() - ppm).abs() < 1.0 && again.at.is_empty());
                assert_eq!(again.again().before, again.before);
            }
        }
    }

    /// Runs for some seconds. Every two of them the link of the left hand jumps by 2 ms, forth and
    /// back. Returns the share of each second that had light, and where the hand was looked for.
    fn shaken(w: &mut World, seconds: i64) -> (Vec<f64>, Vec<i64>) {
        let mut all = (Vec::new(), Vec::new());
        for second in 0..seconds {
            let hand = &mut w.timing.hands[0];
            let jump = [1, 0, -2, 0, 2][usize::from(second > 0) * (1 + second as usize % 4)];
            hand.delay = hand.delay.map(|d| d + jump * MS);
            all.0.push(w.run(1_000)[0]);
            all.1.push(w.timing.hands[0].look * 2 / TRY_NS);
        }
        all
    }

    /// A proven delay is some steps beside the light. The hand is found in the end, and has its
    /// light from then on, whatever its link does while the new place is not sure.
    #[test]
    fn a_hand_far_from_its_last_place_is_found_and_stays_lit() {
        for (seed, steps) in (0..).zip([3, -3, 5, -5]) {
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919);
            w.held(32_000);
            let hand = &mut w.timing.hands[0];
            let delay = hand.delay.unwrap() + steps * TRY_NS / 2;
            hand.go_to(delay, PLACES);
            hand.proof = None;
            hand.ignore_flash();
            w.run(1_100);
            assert!(w.run(100)[0] < 0.1);
            let wait = until_lit(&mut w, 120).unwrap_or(999.0);
            let (lit, looks) = shaken(&mut w, 30);
            println!("{steps} half steps away: lit after {wait} s, then {lit:.1?} {looks:?}");
            assert!(wait < 75.0, "{steps}: {wait}");
            assert!(lit[4..].iter().all(|&l| l > 0.99), "{steps}: {lit:?}");
        }
    }

    /// The best place is seldom where a look is. The flash does not stay at the edge of the light
    /// that a look found, be the solver one that places a dim hand or one that misses it.
    #[test]
    fn a_flash_that_moves_gets_nearly_its_whole_light() {
        for dim in [0, 3] {
            for us in [1_350, -1_350, 1_600, -1_600, 1_800, -1_800, 2_900, -2_900] {
                let mut w = World::new(KNOWN);
                w.held(32_000);
                w.dim = dim;
                let hand = &mut w.timing.hands[0];
                let delay = hand.delay.unwrap() + us * 1_000;
                hand.go_to(delay, PLACES);
                hand.proof = None;
                hand.ignore_flash();
                w.run(1_100);
                w.run(55_000);
                w.run(10_000);
                println!("{us} us away, dim {dim}: {:.2} of the light", w.light[0]);
                assert!(w.light[0] > 0.8, "{us} {dim}: {:?}", w.light);
                // The next connection starts from there.
                let left = w.timing.hands[0].delay.unwrap() - (delay - us * 1_000);
                assert!(left.abs() < MS, "{us} {dim}: {left}");
            }
        }
    }

    /// Two looks have placed a lost hand, and it leaves the view for two seconds. The two places are
    /// still compared when it is back, and its flash moves.
    #[test]
    fn a_glance_away_does_not_end_the_comparison_of_two_places() {
        let mut w = World::new(KNOWN);
        w.held(32_000);
        let hand = &mut w.timing.hands[0];
        let delay = hand.delay.unwrap() + 1_600_000;
        hand.go_to(delay, PLACES);
        hand.proof = None;
        hand.ignore_flash();
        let moves = |w: &World| w.timing.light(Side::Left).unwrap().steps_back;
        let before = moves(&w);
        for _ in 0..60 {
            if !w.timing.hands[0].found.is_some_and(|f| f.2) {
                w.run(500);
            }
        }
        w.view[0] = 0.0;
        w.run(2_000);
        assert!(w.timing.hands[0].found.is_some() && moves(&w) == before);
        w.view[0] = 1.0;
        w.run(5_000);
        assert_eq!(moves(&w), before + 1);
    }

    /// The link's jumps do not make a hand out of view be looked for on one side only.
    #[test]
    fn a_hand_out_of_view_is_looked_for_on_both_sides() {
        for seed in 0..8 {
            let mut w = World::with(CYCLE_NS, KNOWN, seed * 7919);
            w.held(32_000);
            w.view[0] = 0.0;
            w.run(1_000 + i64::from(seed) * 230);
            let (_, looks) = shaken(&mut w, 24);
            println!("looks {looks:?}");
            let first = looks.iter().position(|&n| n != 0).unwrap();
            assert_eq!(looks[first..first + 8], [1, 0, -1, 0, 2, 0, -2, 0]);
        }
    }

    /// A hand that is out of view for less than three seconds comes back to its flash.
    #[test]
    fn a_glance_away_is_no_reason_to_look_elsewhere() {
        let mut w = World::new(KNOWN);
        w.held(32_000);
        for _ in 0..40 {
            w.view[0] = 0.0;
            for _ in 0..5 {
                w.run(500);
                assert_eq!(w.timing.hands[0].look, 0);
            }
            w.view[0] = 1.0;
            assert_eq!(w.run(3_000)[0], 1.0);
        }
    }

    /// The exposures in which a hand's flash looks for it beside its place are not its lit ones.
    #[test]
    fn a_look_beside_the_place_does_not_count_as_lit() {
        let mut w = World::new(KNOWN);
        w.held(32_000);
        w.view[0] = 0.0;
        let lit = |w: &World| w.timing.hands.each_ref().map(|h| h.all.exposures);
        let looks = |w: &World| [Side::Left, Side::Right].map(|s| w.timing.light(s).unwrap().looks);
        let before = lit(&w);
        w.run(60_000);
        let lit = [0, 1].map(|h| lit(&w)[h] - before[h]);
        println!(
            "out of view for a minute: lit {lit:?}, looks {:?}",
            looks(&w)
        );
        assert!(
            (1_500..2_200).contains(&lit[0]) && lit[1] > 3_300,
            "{lit:?}"
        );
        // Every other command is a look, once three did not place it. None finds anything.
        let [[ran, 0], [0, 0]] = looks(&w) else {
            panic!("{:?}", looks(&w));
        };
        assert!((25..30).contains(&ran), "{ran}");
        // The hand is back, half a step from its flash's place: the looks to one side have it.
        let hand = &mut w.timing.hands[0];
        hand.held = hand.held.map(|held| held + TRY_NS);
        w.view[0] = 1.0;
        w.run(12_000);
        let [_, found] = looks(&w)[0];
        assert!((2..=3).contains(&found), "{:?}", looks(&w));
    }

    /// Lights count for the place a flash has or for a look, never for both, and for neither while
    /// a hand's delay is searched for or a new command is not yet seen.
    #[test]
    fn the_log_knows_whether_a_flash_is_at_a_look() {
        let mut w = World::new(KNOWN);
        let at = |w: &World| [Side::Left, Side::Right].map(|s| w.timing.at_look(s, w.now));
        assert_eq!(at(&w), [None; 2]);
        w.held(32_000);
        w.view[0] = 0.0;
        let mut count = [[0; 3]; 2];
        for _ in 0..3_000 {
            w.run(20);
            for (count, at) in count.iter_mut().zip(at(&w)) {
                count[at.map_or(2, usize::from)] += 1;
            }
        }
        println!("at its place, at a look, neither: {count:?}");
        let [[place, look, unsure], [own, 0, _]] = count else {
            panic!("{count:?}");
        };
        assert!(place > 1_400 && look > 1_200 && own > 2_700, "{count:?}");
        // About 70 ms of each second: the command's way and the lights'.
        assert!((150..300).contains(&unsure), "{count:?}");
        // The other hand is searched for, and this one's flash is beside the exposures.
        w.timing.hands[1].delay = None;
        w.run(500);
        assert_eq!(at(&w), [None; 2]);
        // It stays there after the search, until its next command.
        while w.timing.search.is_some() {
            w.run(1);
        }
        let hand = &w.timing.hands[0];
        assert!(hand.aside && hand.settled(w.now));
        assert_eq!(at(&w)[0], None);
    }

    /// What a report after a pause tells of the controller's clock: its time less the one it had if
    /// it took no longer than the last one before the pause.
    #[test]
    fn a_pause_keeps_the_delay_only_of_a_clock_that_went_on() {
        for (what, pause, ms, keeps) in [
            ("on time", 1_000, 0, true),
            ("the last one before the pause was late", 1_000, 200, true),
            ("held up during the pause", 3_000, -2_900, true),
            ("a new clock, ahead", 1_000, 30_000, false),
            ("a new clock, behind", 1_000, -2_000, false),
            ("a new clock, a little ahead", 1_000, 450, false),
            ("a pause of 50 s", 50_000, 0, true),
            ("a pause of 70 s", 70_000, 0, false),
        ] {
            let mut w = World::new(KNOWN);
            w.held(10_000);
            pause_of(&mut w, pause);
            let ticks = w.ticks(0, w.now) + ms * 3_000;
            w.timing.heard(Side::Left, ticks as u32, w.now + 2 * MS);
            assert_eq!(w.timing.found(Side::Left), keeps, "{what}");
            if ms == 0 && keeps {
                w.run(15_000);
                assert!(w.light[0] > 0.9, "{what}: {}", w.light[0]);
            }
        }
    }

    /// A controller that leaves after its reports paused has no delay when it is back.
    #[test]
    fn a_controller_that_left_during_a_pause_is_searched_for() {
        let mut w = World::new(KNOWN);
        w.held(10_000);
        pause_of(&mut w, 1_000);
        w.timing.gone(Side::Left);
        assert!(!w.timing.found(Side::Left) && !w.timing.hands[0].here);
        w.run(100);
        assert!(!w.timing.found(Side::Left));
    }

    /// The controller may take no command while its reports pause, and all of them at once later.
    /// The one that makes room for a search of the other hand still goes.
    #[test]
    fn a_controller_whose_reports_pause_gets_no_commands() {
        let mut w = World::new(KNOWN);
        w.held(10_000);
        w.quiet[0] = true;
        w.run(500);
        w.timing.silent(Side::Left);
        let last = w.told[0];
        let count = |w: &World| [w.timing.hands[0].solved, w.timing.hands[0].placed];
        let counted = count(&w);
        w.run(20_000);
        assert_eq!((w.told[0], count(&w)), (last, counted));
        w.on[1] = false;
        w.run(100);
        w.timing.gone(Side::Right);
        w.run(2_000);
        assert_eq!(w.told[0], last);
        w.switch_on(1);
        w.run(3_000);
        let after = w.told[0];
        assert!(after > last && !w.timing.hands[0].aside);
        w.run(5_000);
        assert_eq!(w.told[0], after);
        w.quiet[0] = false;
        assert_eq!(w.run(3_000), [1.0; 2]);
    }

    /// The headset's clock starts anew. What was learnt by the one before says nothing.
    #[test]
    fn a_new_headset_clock_keeps_no_place() {
        let mut w = World::new(KNOWN);
        w.held(40_000);
        assert!(w.timing.light(Side::Left).unwrap().moved_ns.is_some());
        let us = w.vts(w.now).wrapping_add(500_000_000);
        w.timing.motion(us, w.now);
        assert!(w
            .timing
            .hands
            .iter()
            .all(|h| h.held.is_none() && h.solved == 0 && h.line.at.is_empty()));
    }

    /// Where a lost hand is looked for: at its last place each other time, near it first, and in
    /// the end in the whole cycle.
    #[test]
    fn a_lost_hand_is_looked_for_near_first_and_then_everywhere() {
        assert!((0..=AWAY).all(|lost| super::beside(lost) == 0));
        let all: Vec<i64> = (0..256).map(|n| super::beside(AWAY + 1 + n)).collect();
        assert_eq!(all[..8], [1, 0, -1, 0, 2, 0, -2, 0]);
        assert_eq!(all[8..16], [1, 0, -1, 0, 3, 0, -3, 0]);
        assert!(all.iter().skip(1).step_by(2).all(|&n| n == 0), "{all:?}");
        for place in -TRIES..=TRIES {
            assert!(all.contains(&place), "{place}: {all:?}");
        }
    }

    /// Without a solver, as in the recorder, nothing tells: the delay stays, for the next
    /// connection too.
    #[test]
    fn without_a_solver_a_delay_stays() {
        let mut w = World::new([None; 2]);
        w.solver = false;
        w.timing.solves = false;
        w.held(1_000);
        w.timing.news();
        w.view = [0.0; 2];
        w.run(60_000);
        assert_eq!(w.timing.news(), Vec::<String>::new());
        let known = w.timing.known(Side::Left);
        w.timing.hands[0].known = Some(0);
        w.timing.gone(Side::Left);
        assert_eq!(w.timing.hands[0].known, known);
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
