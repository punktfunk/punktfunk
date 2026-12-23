//! The host's Automatic bitrate as one pure function: [`step`] takes the state and one new fact
//! and returns the new state with a decision.
//!
//! Every stage a frame passes takes a floor plus a growth with the frame's size, and only the
//! growth can limit the size. The link has one estimate, the cost of a byte. A late report says
//! nothing. Nothing in here reads a clock: a time is a caller's stamp in microseconds, a size is
//! bytes on the wire, a cost is microseconds per byte. The client's stamps and the host's need no
//! common zero. No fact makes it panic: one that cannot be true changes nothing.
//!
//! A session joins, sends an opening train as frame [`TRAIN_INDEX`], and holds its video while
//! [`Decision::hold_video`] says so.

use std::collections::VecDeque;

/// Part of `T` a full frame may spend on the link. The rest drains what a hiccup queued.
const LINK_SHARE: f64 = 0.7;
/// The recent past: this long and at least this many frames, so that a slow refresh has a median.
const WINDOW_US: f64 = 100e3;
const WINDOW_FRAMES: usize = 8;
/// One or two outliers in eight samples do not move this percentile, three do.
const COST_PERCENTILE: f64 = 0.75;
/// Pace over the known speed while opening, probing and holding. The excess proves more room.
const OPENING: f64 = 2.0;
const PROBING: f64 = 1.25;
const HOLDING: f64 = 1.0;
/// Longest hold: a probe that fails once a minute is not noticed.
const HOLD_MAX_US: f64 = 64e6;
/// Packets after the first read that make an arrival worth timing.
const TIMED_PACKETS: f64 = 2.0;
/// Loss in a frame's last quarter that means the pace overran a queue: packets, and part of them.
const BACK_LOSS_PACKETS: u32 = 4;
const BACK_LOSS_PART: f64 = 0.125;
/// Part of what arrived that a frame with back loss may ask of the next ones.
const BACK_LOSS_KEEP: f64 = 0.9;
/// Rise of the transit, in `T`, that means a queue grows.
const BEHIND: f64 = 0.5;
/// Windows in which a second rise of small frames' transit makes both a queue of the stream.
const NOTED_WINDOWS: f64 = 2.0;
/// Least factor of one cut.
const CUT_LEAST: f64 = 0.5;
/// Part of a wired port's speed a pace may take: the rest is headers and other traffic.
const PORT_PART: f64 = 0.9;
/// Pace of a fixed rate over that rate, so that a frame leaves within its interval.
const FIXED_PACE: f64 = 1.5;
/// Part of `T` a frame's size may add to its encode or decode time: what the link share leaves.
const GROWTH_SHARE: f64 = 0.3;
/// Part of `T` a stage may work in all.
const STAGE_SHARE: f64 = 0.8;
/// Size cut of a stage that falls behind and reports no time.
const STAGE_BLIND_CUT: f64 = 0.7;
/// Growth of a stage's limit per window of finished frames, before it has a line and with one.
const STAGE_OPENING: f64 = 2.0;
const STAGE_RAISE: f64 = 1.25;
/// Smallest frames kept as a stage's floor, and how much bigger the others have to be for a line.
const SMALL_FRAMES: usize = 30;
const LINE_SPREAD: f64 = 2.0;
/// Part of a line's floor that the times of frames in a row may fall to by chance.
const FLOOR_SPREAD: f64 = 0.9;
/// Budget away from the encoder's target before a new target is worth its cost.
const TARGET_BAND: f64 = 0.1;
/// Loss across the window that the visible line names.
const LOSS_SHOWN: f64 = 0.01;
/// Packets in the opening train, and the longest wait for its report.
pub const TRAIN_PACKETS: u32 = 32;
pub const TRAIN_WAIT_US: f64 = 250e3;
/// Sent frames kept for their reports and pictures: 17 seconds at 240 Hz.
const SENT_KEPT: usize = 4096;
/// How far back the use of a shared path counts.
const USE_US: f64 = 1e6;
/// Two sessions that fall behind together twice within this time share a path.
const TOGETHER_US: f64 = 60e6;

/// One packet on the wire, and the fewest of them a frame is made of.
pub const PACKET: f64 = 1200.0;
const LEAST_BUDGET: f64 = 3.0 * PACKET;
/// Frame index of the opening train. Video counts from 1.
pub const TRAIN_INDEX: u64 = 0;
/// Rates an encoder is asked for, bytes per microsecond: 0.5 Mbit/s to 8 Gbit/s.
const RATE_LEAST: f64 = 0.0625;
const RATE_MOST: f64 = 1000.0;
/// Interval of the fastest and the slowest refresh.
const INTERVALS_US: [f64; 2] = [1e3, 1e6];
/// More packets than any frame has.
const PACKETS_MOST: u32 = 1 << 20;

/// Whether a stamp, a size or a pace can be true: 1e15 microseconds are 30 years.
fn plausible(x: f64) -> bool {
    x.abs() < 1e15
}

/// What a session states once, when it joins.
#[derive(Clone, Debug)]
pub struct Config {
    /// Sessions with one address share a path.
    pub address: u32,
    pub interval_us: f64,
    /// The least and the most the mode can use, bytes per frame.
    pub least: f64,
    pub upper: f64,
    /// Bytes per frame of the opening rate, for a path the train cannot read.
    pub opening: f64,
    pub stamp_error_us: f64,
    /// Bytes per frame of a fixed rate. `None` is Automatic.
    pub fixed: Option<f64>,
    /// The slower known wired port on the way, bytes per microsecond.
    pub port: Option<f64>,
}

impl Config {
    /// The nearest configuration the rule can run. `f64::max` also takes the bound for a NaN.
    fn bounded(mut self) -> Self {
        let [least, most] = INTERVALS_US;
        self.interval_us = self.interval_us.max(least).min(most);
        self.upper = self.in_range(self.upper);
        self.least = self
            .least
            .max(LEAST_BUDGET)
            .min(self.upper.max(LEAST_BUDGET));
        self.opening = self.in_range(self.opening);
        self.fixed = self.fixed.map(|fixed| self.in_range(fixed));
        self.stamp_error_us = self.stamp_error_us.max(0.0);
        self.port = self.port.filter(|port| *port >= RATE_LEAST);
        self
    }

    /// Bytes per frame inside the rates an encoder is asked for.
    fn in_range(&self, bytes: f64) -> f64 {
        let t = self.interval_us;
        bytes.max(RATE_LEAST * t).min(RATE_MOST * t)
    }
}

/// Bytes handed to the socket without a pause.
#[derive(Clone, Copy, Debug)]
pub struct Run {
    pub start_us: f64,
    pub bytes: f64,
    /// Bytes per microsecond.
    pub pace: f64,
}

impl Run {
    fn end_us(&self) -> f64 {
        self.start_us + self.bytes / self.pace
    }
}

/// The host's facts about one frame that left.
#[derive(Clone, Debug)]
pub struct Sent {
    pub index: u64,
    pub runs: Vec<Run>,
    pub packets: u32,
    /// The frame was ready and waited behind an earlier one.
    pub queued: bool,
    /// `None` when nothing measured it, as for the time after it.
    pub encode_wait_us: Option<f64>,
    /// From the later of the frame's way into the encoder and the last frame's way out, to its own
    /// way out.
    pub encode_us: Option<f64>,
    /// The whole time inside, of a frame that went in while the one before it was still there.
    pub encode_stay_us: Option<f64>,
}

impl Sent {
    pub fn bytes(&self) -> f64 {
        self.runs.iter().map(|r| r.bytes).sum()
    }

    /// Bytes of one packet.
    fn packet(&self) -> f64 {
        self.bytes() / f64::from(self.packets)
    }

    fn start_us(&self) -> f64 {
        self.runs.first().map_or(0.0, |run| run.start_us)
    }

    fn end_us(&self) -> f64 {
        self.runs.last().map_or(0.0, Run::end_us)
    }

    /// Of the bytes from `offset` on: the time the socket was fed with them, and the time from the
    /// byte before them to the last, with the pauses between runs.
    fn hand_off(&self, mut offset: f64) -> (f64, f64) {
        let mut fed = 0.0;
        let mut from = None;
        for run in &self.runs {
            let skipped = offset.min(run.bytes);
            offset -= skipped;
            fed += (run.bytes - skipped) / run.pace;
            // Less than half a packet into a run is the mean packet size's rounding.
            if skipped > 0.5 * self.packet() || from.is_none() {
                from = Some(run.start_us + skipped / run.pace);
            }
        }
        (fed, from.map_or(0.0, |from| self.end_us() - from))
    }
}

/// What the client says about one frame's arrival. The client's clock.
#[derive(Clone, Debug)]
pub struct Report {
    pub index: u64,
    /// `None` when no packet of the frame arrived, or none has a time.
    pub first_us: Option<f64>,
    pub last_us: f64,
    pub after_first: f64,
    /// The longest time between two reads of the frame.
    pub gap_us: f64,
    pub packets: u32,
    /// Of the packets in the frame's last quarter. `None` when the client cannot place them.
    pub last_quarter: Option<u32>,
}

/// A complete frame goes into the decoder. The client's clock.
#[derive(Clone, Debug)]
pub struct HandIn {
    pub index: u64,
    /// `None` when the client did not say.
    pub complete_us: Option<f64>,
    pub hand_in_us: f64,
}

/// A picture is out of the decoder. The client's clock.
#[derive(Clone, Debug)]
pub struct Picture {
    pub index: u64,
    pub out_us: f64,
}

#[derive(Clone, Copy, Debug)]
pub enum Fact<'a> {
    /// A frame is about to be encoded.
    Next,
    Sent(&'a Sent),
    Report(&'a Report),
    HandIn(&'a HandIn),
    Picture(&'a Picture),
}

impl Fact<'_> {
    fn is_plausible(&self) -> bool {
        let time = |t: Option<f64>| t.is_none_or(plausible);
        let span = |t: Option<f64>| t.is_none_or(|t| t >= 0.0 && plausible(t));
        match self {
            Fact::Next => true,
            Fact::Sent(s) => {
                let run = |r: &Run| {
                    let speed = r.pace >= 1e-6 && plausible(r.pace);
                    speed && plausible(r.start_us) && r.bytes >= 1.0 && plausible(r.bytes)
                };
                !s.runs.is_empty()
                    && s.runs.iter().all(run)
                    && (1..=PACKETS_MOST).contains(&s.packets)
                    && span(s.encode_wait_us)
                    && span(s.encode_us)
                    && span(s.encode_stay_us)
            }
            Fact::Report(r) => {
                time(r.first_us)
                    && plausible(r.last_us)
                    && span(Some(r.after_first))
                    && span(Some(r.gap_us))
                    && r.packets <= PACKETS_MOST
            }
            Fact::HandIn(h) => time(h.complete_us) && plausible(h.hand_in_us),
            Fact::Picture(p) => plausible(p.out_us),
        }
    }
}

/// A session's record names one by its place here: a new one goes to the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Link,
    Encoder,
    Decoder,
    Mode,
    /// A fixed rate that every stage carries.
    Fixed,
}

/// The fact the visible line shows. A session's record names one by its place here: a new one
/// goes to the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    NoReports,
    /// The link carries less than the smallest frames this mode needs.
    LinkTooSlow,
    HostLate,
    LinkBehind,
    LinkLoss,
    EncoderSlow,
    DecoderSlow,
    /// The binding stage says it all.
    Bound,
    PictureNeedsNoMore,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    /// Bytes per frame the smallest stage passes.
    pub budget: f64,
    /// Bytes per frame the encoder is told.
    pub target: f64,
    pub rate_bps: f64,
    /// Pace of the next frame, bytes per microsecond. `None` for the opening train: back to back.
    pub pace: Option<f64>,
    /// Pace over the known speed.
    pub factor: f64,
    pub cost: Option<f64>,
    pub stage: Stage,
    pub why: Why,
    /// The opening train's report is still awaited.
    pub hold_video: bool,
    /// The cost sample of the report in this step.
    pub sample: Option<f64>,
    /// This step met trouble on the link.
    pub trouble: bool,
    /// The part of the window's packets that did not arrive.
    pub loss: f64,
}

/// Nearest-rank percentile: of eight values, the 75th is the third largest.
fn percentile(values: impl Iterator<Item = f64>, p: f64) -> Option<f64> {
    let mut v: Vec<f64> = values.collect();
    v.sort_by(f64::total_cmp);
    let rank = (p * v.len() as f64).ceil() as usize;
    v.get(rank.max(1) - 1).copied()
}

/// Whether a delay rises: the newest frames against the ones just before them.
#[derive(Clone, Debug, Default)]
struct Behind {
    delays: VecDeque<f64>,
    /// The level of the last cut or noted rise, the last frame sent before it, and later frames
    /// seen.
    cut: Option<(f64, u64, usize)>,
}

impl Behind {
    fn push(&mut self, half: usize, index: u64, delay_us: f64) {
        self.delays.push_back(delay_us);
        while self.delays.len() > 2 * half {
            self.delays.pop_front();
        }
        if let Some((_, before, seen)) = &mut self.cut {
            *seen += usize::from(index > *before);
            if *seen >= half {
                self.cut = None;
            }
        }
    }

    /// The level a rise is measured from: the last cut's or noted rise's, until later frames show.
    fn reference(&self, half: usize) -> Option<f64> {
        self.cut
            .map(|c| c.0)
            .or_else(|| percentile(self.delays.iter().take(half).copied(), 0.5))
    }

    /// Level of the newest half and its rise, when the rise is more than the path's own jitter.
    fn rise(&self, c: &Clock) -> Option<(f64, f64)> {
        if self.delays.len() < 2 * c.half {
            return None;
        }
        let before = || self.delays.iter().take(c.half).copied();
        let spread = before().fold(f64::MIN, f64::max) - before().fold(f64::MAX, f64::min);
        let level = percentile(self.delays.iter().skip(c.half).copied(), 0.5)?;
        let rise = level - self.reference(c.half)?;
        (rise > spread.max(BEHIND * c.interval_us)).then_some((level, rise))
    }
}

/// A frame a stage finished.
#[derive(Clone, Debug)]
struct Done {
    at_us: f64,
    bytes: f64,
    time_us: Option<f64>,
    /// The stage was empty when the frame went in. Otherwise its time is an upper bound of the
    /// stage's work: it can't show the stage slow, and it is no point of its line.
    alone: bool,
}

/// An encoder or a decoder: the size it carries, from a line through small and big frames. One
/// that always holds the frame before has no line. It falls behind once frames stay in it longer
/// and longer, and after such a cut the size is tried again in steps.
#[derive(Clone, Debug)]
struct Work {
    /// Size and time of frames that were alone, smallest first.
    small: Vec<(f64, f64)>,
    recent: VecDeque<Done>,
    waits: Behind,
    /// When a stage that takes its whole share for every frame would be done with the last one.
    done_us: f64,
    /// How long the newest frames stayed inside, and how long each waits for its turn in such a
    /// stage.
    stays: VecDeque<(f64, f64)>,
    /// The lowest level of the stays since the last cut.
    low_us: f64,
    /// The size the last line allows, or the last cut of a stage without one.
    line: Option<f64>,
    limit: f64,
    /// Slower than the refresh at any size.
    slow: bool,
    /// Size, time and stay at the first of several cuts, until a cut made the stay fall.
    full: Option<(f64, f64, f64)>,
    /// The size before the last step up. A step that fails goes back to it.
    before: Option<f64>,
    /// Until here the size takes no step up, and how long that is.
    hold_end_us: f64,
    hold_us: f64,
}

impl Work {
    fn new(opening: f64) -> Self {
        Self {
            small: Vec::new(),
            recent: VecDeque::new(),
            waits: Behind::default(),
            done_us: f64::NEG_INFINITY,
            stays: VecDeque::new(),
            low_us: f64::INFINITY,
            line: None,
            limit: opening,
            slow: false,
            full: None,
            before: None,
            hold_end_us: f64::NEG_INFINITY,
            hold_us: 0.0,
        }
    }

    /// The refresh changed and every size with it, by `part`.
    fn refresh(&mut self, part: f64) {
        self.small.clear();
        self.stays.clear();
        self.low_us = f64::INFINITY;
        self.full = None;
        self.before = None;
        self.limit *= part;
        self.line = self.line.map(|line| part * line);
    }

    /// Time per byte and floor. None while the big frames are not clearly bigger.
    fn fit(&self, budget: f64) -> Option<(f64, f64)> {
        let median = |v: Vec<(f64, f64)>| {
            Some((
                percentile(v.iter().map(|f| f.0), 0.5)?,
                percentile(v.iter().map(|f| f.1), 0.5)?,
            ))
        };
        let small = median(self.small.clone())?;
        let big = self.recent.iter().filter(|f| f.bytes >= 0.5 * budget);
        let big = big.filter(|f| f.alone);
        let big = median(big.filter_map(|f| Some((f.bytes, f.time_us?))).collect())?;
        if big.0 < LINE_SPREAD * small.0 {
            return None;
        }
        let slope = (big.1 - small.1) / (big.0 - small.0);
        let floor = small.1 - slope * small.0;
        // The frames after a gap were alone. A floor over what the others took at most is the time
        // a frame spends inside, not the stage's work on it.
        let held = self.recent.iter().filter(|f| !f.alone);
        let most = percentile(held.filter_map(|f| f.time_us), 0.5);
        (most.is_none_or(|most| most >= FLOOR_SPREAD * floor)).then_some((slope, floor))
    }

    /// A frame left the stage, which took at most `time_us` for it. `inside`: when it went in, and
    /// how long it stayed. Only finished frames let the limit grow, so a backlog stops it.
    fn finished(
        &mut self,
        c: &Clock,
        bytes: f64,
        time_us: Option<f64>,
        inside: Option<(f64, f64)>,
    ) {
        let alone = inside.map(|i| i.1) <= time_us;
        if let Some(time) = time_us.filter(|_| alone) {
            let at = self.small.partition_point(|f| f.0 <= bytes);
            self.small.insert(at, (bytes, time));
            self.small.truncate(SMALL_FRAMES);
        }
        self.recent.push_back(Done {
            at_us: c.now_us,
            bytes,
            time_us,
            alone,
        });
        c.trim(&mut self.recent, |f| f.at_us);

        if let Some((slope, floor)) = self.fit(c.budget) {
            let room = STAGE_SHARE * c.interval_us - floor;
            self.slow = room <= 0.0;
            self.line = Some(if self.slow || slope <= 0.0 {
                f64::INFINITY
            } else {
                room.min(GROWTH_SHARE * c.interval_us) / slope
            });
            self.before = None;
        } else if self.recent.iter().all(|f| !f.alone) {
            self.step_up(c);
        }
        if let Some((in_us, stay_us)) = inside {
            self.stayed(c, in_us, stay_us);
        }
        let growth = self.line.map_or(STAGE_OPENING, |_| STAGE_RAISE);
        let grown = self.limit * growth.powf(0.5 / c.half as f64);
        let limit = match self.line {
            _ if self.slow => f64::INFINITY,
            Some(line) => grown.min(line),
            None => grown,
        };
        self.limit = limit.max(LEAST_BUDGET);
    }

    /// A frame waited this long for the stage.
    fn waited(&mut self, c: &Clock, index: u64, bytes: f64, wait_us: f64) {
        self.waits.push(c.half, index, wait_us);
        let Some((level, _)) = self.waits.rise(c).filter(|_| !self.slow) else {
            return;
        };
        self.waits.cut = Some((level, c.last_sent, 0));
        let (size, _, part) = self.usual(c, bytes);
        if self.fills(c, size) {
            self.limit = self.limit.min(size * part).max(LEAST_BUDGET);
        }
    }

    /// Whether frames of `size` are at least half of what the stage is known to take: its limit, or
    /// the budget while the limit has no line and only grows. Smaller frames are no answer to a
    /// delay of frames under that.
    fn fills(&self, c: &Clock, size: f64) -> bool {
        let known = match self.line {
            Some(_) => self.limit,
            None => self.limit.min(c.budget),
        };
        size >= 0.5 * known
    }

    /// Size and time of the newest frames, and the part of the size that the stage's share takes.
    fn usual(&self, c: &Clock, bytes: f64) -> (f64, Option<f64>, f64) {
        let size = percentile(self.recent.iter().map(|f| f.bytes), 0.5).unwrap_or(bytes);
        let time = percentile(self.recent.iter().filter_map(|f| f.time_us), 0.5);
        let part = time.map_or(STAGE_BLIND_CUT, |time| STAGE_SHARE * c.interval_us / time);
        (size, time, part)
    }

    /// Cuts once frames stay inside half an interval longer than they did at the least. Frames that
    /// went in together wait in any stage, so that wait does not count.
    fn stayed(&mut self, c: &Clock, in_us: f64, stay_us: f64) {
        let turn_us = self.done_us.clamp(in_us, in_us + c.window_us());
        self.done_us = turn_us + STAGE_SHARE * c.interval_us;
        self.stays.push_back((stay_us, turn_us - in_us));
        while self.stays.len() > c.half {
            self.stays.pop_front();
        }
        let level = percentile(self.stays.iter().map(|s| s.0), 0.5);
        let Some(level) = level.filter(|_| self.stays.len() == c.half) else {
            return;
        };
        let waited_us = percentile(self.stays.iter().map(|s| s.1), 0.5).unwrap_or(0.0);
        self.low_us = self.low_us.min(level);
        let helped = |full: &(f64, f64, f64)| full.2 - level > BEHIND * c.interval_us;
        self.full = self.full.filter(|full| !helped(full));
        if level - self.low_us <= waited_us + BEHIND * c.interval_us {
            return;
        }
        self.low_us = level;
        let (size, time, part) = self.usual(c, 0.0);
        // Of a stage that is slow at any size, every further rise says that it still is.
        if !self.slow && (part >= 1.0 || !self.fills(c, size)) {
            return;
        }
        self.hold_us = (2.0 * self.hold_us).max(c.window_us()).min(HOLD_MAX_US);
        self.hold_end_us = c.now_us + self.hold_us;
        if self.slow {
            return;
        }
        // Full all the time, a stage shows its work, so two sizes give its floor.
        let first = (size, time.unwrap_or(0.0), level);
        let (full, longest, _) = *self.full.get_or_insert(first);
        if let Some(time) = time.filter(|_| full >= LINE_SPREAD * size) {
            let slope = (longest - time) / (full - size);
            if time - slope * size >= STAGE_SHARE * c.interval_us {
                self.slow = true;
                self.line = Some(f64::INFINITY);
                return;
            }
        }
        let before = self.before.take().filter(|before| *before < size);
        self.limit = self.limit.min(before.unwrap_or(size * part));
        self.line = Some(self.limit);
    }

    /// Without a line only a bigger frame shows whether the stage takes it. It is tried where the
    /// stage's limit is the budget and the frames fill it.
    fn step_up(&mut self, c: &Clock) {
        let fills = c.budget >= self.limit && self.fills(c, self.usual(c, 0.0).0);
        let Some(line) = self.line.filter(|_| fills || self.slow) else {
            return;
        };
        if c.now_us < self.hold_end_us {
            return;
        }
        // Two steps that hold in a row: what slowed the stage is over.
        if self.before.is_some() {
            self.hold_us = (self.hold_us / 2.0).max(c.window_us());
        }
        self.slow = false;
        self.full = None;
        self.before = Some(line);
        self.line = Some(STAGE_RAISE * line);
        self.hold_end_us = c.now_us + self.hold_us;
    }
}

/// What a session's parts need to know of it for one new fact.
struct Clock {
    now_us: f64,
    interval_us: f64,
    /// Half of the window, in frames.
    half: usize,
    budget: f64,
    last_sent: u64,
}

impl Clock {
    fn window_us(&self) -> f64 {
        2.0 * self.half as f64 * self.interval_us
    }

    /// What one cut leaves of the rate for a queue that grew by `rise_us` in half a window.
    fn cut_factor(&self, rise_us: f64) -> f64 {
        let half_us = self.window_us() / 2.0;
        (LINK_SHARE * half_us / (half_us + rise_us)).max(CUT_LEAST)
    }

    /// Drops what is older than the window, down to its least count.
    fn trim<T>(&self, items: &mut VecDeque<T>, stamp: fn(&T) -> f64) {
        while items.len() > WINDOW_FRAMES && self.now_us - stamp(&items[0]) > WINDOW_US {
            items.pop_front();
        }
    }
}

/// A frame that left, with what held at its hand-off.
#[derive(Clone, Debug)]
struct InFlight {
    sent: Sent,
    /// Time until the link has carried what the host sent before this frame.
    backlog_us: f64,
    cost: f64,
    at_least_half: bool,
    /// Its sample cannot lower the cost: the frame was too small, or a hold was on.
    raises_only: bool,
    reported: bool,
    hand_in_us: Option<f64>,
}

#[derive(Clone, Copy, Debug)]
struct Seen {
    at_us: f64,
    cost: f64,
    /// The frame's sample before the known cost or the cost's stop bounds it.
    measured: f64,
    packets: u32,
    lost: u32,
    back_loss: bool,
}

#[derive(Clone, Debug)]
struct Session {
    id: u32,
    cfg: Config,
    joined_us: f64,
    flight: VecDeque<InFlight>,
    cost: Option<f64>,
    seen: VecDeque<Seen>,
    lateness: Behind,
    /// When the transit of small frames last rose without a cut, and by how much.
    noted: Option<(f64, f64)>,
    /// When the link has carried everything sent so far, by the cost of a byte. Host clock.
    busy_until_us: f64,
    opening: bool,
    /// Until here the pace stays at the known speed and the cost does not fall.
    hold_end_us: f64,
    /// Length of the next hold.
    wait_us: f64,
    /// Since when `wait_us` is unchanged by quiet.
    quiet_us: f64,
    /// None before the first report.
    last_report_us: Option<f64>,
    /// Report arrival less the end of the hand-off, host clock.
    report_delays: VecDeque<f64>,
    /// Half windows of silence already judged.
    silences: u32,
    /// Last times of these facts, for the visible line.
    silent_us: f64,
    behind_us: f64,
    queued_us: f64,
    /// Stamp and bytes of the last second's frames.
    used: VecDeque<(f64, f64)>,
    encoder: Work,
    decoder: Work,
    /// The client reports when a picture is out.
    pictures: bool,
    /// Hand-ins before the first picture. Past a window of them no picture is to come, and a
    /// hand-in ends the decoder's work.
    handed: usize,
    last_out_us: f64,
    budget: f64,
    target: f64,
}

/// Two sessions on different addresses that fell behind at the same time.
#[derive(Clone, Debug)]
struct Together {
    ids: [u32; 2],
    last_us: f64,
    one_path: bool,
}

/// Every session of one host, with the speed of the host's own port.
#[derive(Clone, Debug)]
pub struct Host {
    port: Option<f64>,
    sessions: Vec<Session>,
    together: Vec<Together>,
}

impl Session {
    fn window_us(&self) -> f64 {
        WINDOW_US.max(WINDOW_FRAMES as f64 * self.cfg.interval_us)
    }

    fn clock(&self, now_us: f64) -> Clock {
        Clock {
            now_us,
            interval_us: self.cfg.interval_us,
            half: (self.window_us() / self.cfg.interval_us / 2.0).round() as usize,
            budget: self.budget,
            last_sent: self.flight.back().map_or(0, |f| f.sent.index),
        }
    }

    /// The cost at which the smallest frame fills the link share. No path is judged worse.
    fn most_cost(&self) -> f64 {
        LINK_SHARE * self.cfg.interval_us / self.cfg.least
    }

    /// `cost` between the largest rate's and [`Self::most_cost`].
    fn bounded(&self, cost: f64) -> f64 {
        cost.max(LINK_SHARE / RATE_MOST).min(self.most_cost())
    }

    fn factor(&self, now_us: f64) -> f64 {
        if self.opening {
            OPENING
        } else if now_us < self.hold_end_us {
            HOLDING
        } else {
            PROBING
        }
    }

    /// Quiet outside a hold makes the next hold shorter.
    fn pass_time(&mut self, now_us: f64) {
        if now_us - self.quiet_us.max(self.hold_end_us) >= self.wait_us {
            self.wait_us = (self.wait_us / 2.0).max(self.window_us());
            self.quiet_us = now_us;
        }
    }

    /// Starts a hold, or starts the present one again. Trouble soon after a hold means that probing
    /// hurts, so the next hold is longer.
    fn trouble(&mut self, now_us: f64) {
        let since_us = now_us - self.hold_end_us;
        if (0.0..=2.0 * self.window_us()).contains(&since_us) {
            self.wait_us = (2.0 * self.wait_us).min(HOLD_MAX_US);
        }
        self.hold_end_us = now_us + self.wait_us;
        self.quiet_us = now_us;
        self.opening = false;
    }

    /// Fills the window with one cost, so that the next change takes a window's evidence.
    fn start_at(&mut self, now_us: f64, cost: f64) {
        let cost = self.bounded(cost);
        self.cost = Some(cost);
        let seen = Seen {
            at_us: now_us,
            cost,
            measured: 0.0,
            packets: 0,
            lost: 0,
            back_loss: false,
        };
        self.seen = std::iter::repeat_n(seen, 2 * self.clock(now_us).half).collect();
    }

    /// Raises the cost for a queue that grew by `rise_us`. It starts from the cost the late frame
    /// left under, so frames that left before a cut do not cut again.
    fn cut(&mut self, now_us: f64, left_under: f64, level_us: f64, rise_us: f64) {
        let c = self.clock(now_us);
        let factor = c.cut_factor(rise_us);
        let cost = self.cost.unwrap_or(0.0).max(left_under / factor);
        let cost = self.bounded(cost);
        self.cost = Some(cost);
        for s in &mut self.seen {
            s.cost = cost;
        }
        self.lateness.cut = Some((level_us, c.last_sent, 0));
        self.behind_us = now_us;
        self.trouble(now_us);
    }

    /// Cuts once per half window in which no awaited report came. A frame older than a reported one
    /// is not awaited: its report is lost.
    fn check_silence(&mut self, now_us: f64) -> bool {
        let half = self.clock(now_us).half;
        let awaited = self.flight.iter().rev().take_while(|f| !f.reported);
        let (Some(oldest), Some(last_report_us)) = (awaited.clone().last(), self.last_report_us)
        else {
            return false;
        };
        let usual_us = percentile(self.report_delays.iter().copied(), 0.5).unwrap_or(0.0);
        let silence_us = now_us - last_report_us.max(oldest.sent.end_us()) - usual_us;
        let judged = (silence_us / (self.window_us() / 2.0)) as u32;
        if awaited.count() < half || judged <= self.silences {
            return false;
        }
        self.silences = judged;
        self.silent_us = now_us;
        // Judged from the last frame, so that each further half window cuts again.
        let left_under = self.flight.back().map_or(0.0, |f| f.cost);
        let rise_us = silence_us - self.cfg.interval_us;
        let level_us = self.lateness.reference(half).unwrap_or(0.0) + rise_us;
        self.cut(now_us, left_under, level_us, rise_us);
        true
    }

    /// Cost of a byte from one frame, and whether the link stretched its arrival.
    fn sample(&self, sent: &Sent, r: &Report) -> (f64, bool) {
        let bytes = sent.bytes();
        let recv_us = r.last_us - r.first_us.unwrap_or(r.last_us);
        if r.after_first < 1.0 {
            return (sent.hand_off(0.0).0 / bytes, false);
        }
        let first_read = f64::from(r.packets) * sent.packet() - r.after_first;
        let (fed_us, span_us) = sent.hand_off(first_read);
        let excess = recv_us - span_us;
        // An access point that releases packets in groups moves the last read by up to one gap, and
        // its groups cross the runs. A gap no longer than the host's own pauses is theirs, and then
        // only what left after the last pause waited: runs without a pause between them are one.
        let pause = |w: &[Run]| w[1].start_us - w[0].end_us();
        let longest = sent.runs.windows(2).map(pause).fold(0.0, f64::max);
        let grouped = r.gap_us > longest + self.cfg.stamp_error_us;
        let paused = |w: &[Run]| pause(w) > self.cfg.stamp_error_us;
        let (late, gap_us) = match sent.runs.windows(2).rposition(paused) {
            Some(at) if !grouped => {
                let bytes: f64 = sent.runs[at + 1..].iter().map(|run| run.bytes).sum();
                (bytes.min(r.after_first), 0.0)
            }
            _ => (r.after_first, r.gap_us),
        };
        let stretched = r.after_first >= TIMED_PACKETS * sent.packet()
            && excess > self.cfg.stamp_error_us.max(gap_us);
        let queued = if stretched { excess / late } else { 0.0 };
        (fed_us / r.after_first + queued, stretched)
    }

    fn in_flight(&self, index: u64) -> Option<usize> {
        self.flight
            .binary_search_by_key(&index, |f| f.sent.index)
            .ok()
    }

    /// Joins a report with the host's facts of its frame. The first report of a frame wins.
    /// Returns the cost sample, whether there is trouble, and whether the cost was cut.
    fn on_report(&mut self, now_us: f64, r: &Report) -> Option<(f64, bool, bool)> {
        let at = self.in_flight(r.index)?;
        if std::mem::replace(&mut self.flight[at].reported, true) {
            return None;
        }
        let f = self.flight[at].clone();
        let c = self.clock(now_us);
        let (mut sample, stretched) = self.sample(&f.sent, r);
        self.last_report_us = Some(now_us);
        self.silences = 0;
        self.report_delays.push_back(now_us - f.sent.end_us());
        while self.report_delays.len() > 2 * c.half {
            self.report_delays.pop_front();
        }

        if r.index == TRAIN_INDEX {
            if self.cost.is_none() {
                let opening = LINK_SHARE * c.interval_us / self.cfg.opening;
                let cost = if stretched { sample } else { opening };
                self.start_at(now_us, cost);
            }
            return Some((sample, false, false));
        }

        let packets = f.sent.packets;
        let quarter = packets - packets * 3 / 4;
        let back = r.last_quarter.map_or(0, |got| quarter.saturating_sub(got));
        let back_loss =
            back >= BACK_LOSS_PACKETS && f64::from(back) >= BACK_LOSS_PART * f64::from(quarter);
        if back_loss {
            let arrived = f64::from(r.packets.max(1)) * f.sent.packet();
            sample = sample.max(LINK_SHARE * c.interval_us / (BACK_LOSS_KEEP * arrived));
        }
        let measured = sample;
        // Packets without a time are no evidence of speed.
        if f.raises_only || (r.first_us.is_none() && r.packets > 0) {
            sample = sample.max(self.cost.unwrap_or(sample));
        }
        self.seen.push_back(Seen {
            at_us: now_us,
            cost: self.bounded(sample),
            measured,
            packets,
            lost: packets - r.packets.min(packets),
            back_loss,
        });
        c.trim(&mut self.seen, |s| s.at_us);
        self.cost = percentile(self.seen.iter().map(|s| s.cost), COST_PERCENTILE)
            .map(|cost| self.bounded(cost));

        let overran = back_loss && self.seen.iter().filter(|s| s.back_loss).count() >= 2;
        if overran {
            self.trouble(now_us);
        } else if stretched && f.at_least_half {
            self.opening = false;
        }

        let mut late = None;
        if let Some(first_us) = r.first_us {
            let transit = first_us - f.sent.start_us();
            self.lateness.push(c.half, r.index, transit - f.backlog_us);
            late = self.lateness.rise(&c);
        }
        if let Some((level_us, rise_us)) = late {
            // Frames under half the budget: one rise may as well be a longer path, and a cut changes
            // nothing that is sent. A queue of the stream rises again, and then both rises count.
            let newest = self.flight.iter().rev().filter(|f| f.sent.index <= r.index);
            let small = newest.take(c.half).filter(|f| !f.at_least_half).count();
            let small = 2 * small > c.half;
            let recent_us = NOTED_WINDOWS * self.window_us();
            let recent = |at_us: f64| now_us - at_us <= recent_us;
            let noted = self.noted.take().filter(|n| small && recent(n.0));
            if small && noted.is_none() && !recent(self.behind_us) {
                self.noted = Some((now_us, rise_us));
                self.lateness.cut = Some((level_us, c.last_sent, 0));
                late = None;
            } else {
                let left_under = noted.map_or(f.cost, |n| f.cost / c.cut_factor(n.1));
                self.cut(now_us, left_under, level_us, rise_us);
            }
        }
        Some((sample, overran || late.is_some(), late.is_some()))
    }

    /// `busy_until_us` is when the link has carried what every session of the path sent before.
    /// Frames leave in the order of their indices: one told late or twice is dropped.
    fn on_sent(&mut self, now_us: f64, sent: &Sent, busy_until_us: f64) {
        let last = self.flight.back();
        if last.is_some_and(|f| f.sent.index >= sent.index) {
            return;
        }
        let bytes = sent.bytes();
        let start_us = sent.start_us();
        let cost = self.cost.unwrap_or(0.0);
        let at_least_half = bytes >= 0.5 * self.budget;
        if sent.index != TRAIN_INDEX {
            let c = self.clock(now_us);
            let stay_us = sent.encode_stay_us.or(sent.encode_us);
            let inside = stay_us.map(|stay_us| (sent.start_us() - stay_us, stay_us));
            self.encoder.finished(&c, bytes, sent.encode_us, inside);
            if let Some(wait_us) = sent.encode_wait_us {
                self.encoder.waited(&c, sent.index, bytes, wait_us);
            }
            self.used.push_back((now_us, bytes));
            if sent.queued {
                self.queued_us = now_us;
            }
        }
        self.busy_until_us = busy_until_us.max(start_us) + bytes * cost;
        self.flight.push_back(InFlight {
            sent: sent.clone(),
            backlog_us: (busy_until_us - start_us).max(0.0),
            cost,
            at_least_half,
            raises_only: !at_least_half || now_us < self.hold_end_us,
            reported: false,
            hand_in_us: None,
        });
        if self.flight.len() > SENT_KEPT {
            self.flight.pop_front();
        }
    }

    fn on_hand_in(&mut self, now_us: f64, h: &HandIn) {
        let Some(at) = self.in_flight(h.index) else {
            return;
        };
        let c = self.clock(now_us);
        self.flight[at].hand_in_us.get_or_insert(h.hand_in_us);
        let bytes = self.flight[at].sent.bytes();
        if let Some(complete_us) = h.complete_us {
            self.decoder
                .waited(&c, h.index, bytes, h.hand_in_us - complete_us);
        }
        self.handed += usize::from(!self.pictures);
        if !self.pictures && self.handed > 2 * c.half {
            self.decoder.finished(&c, bytes, None, None);
        }
    }

    fn on_picture(&mut self, now_us: f64, p: &Picture) {
        let free_us = std::mem::replace(&mut self.last_out_us, p.out_us);
        let Some(at) = self.in_flight(p.index) else {
            return;
        };
        self.pictures = true;
        let f = &self.flight[at];
        let since = |from: f64| (p.out_us - from).max(0.0);
        let time = f.hand_in_us.map(|h| since(h.max(free_us)));
        let inside = f.hand_in_us.map(|h| (h, since(h)));
        self.decoder
            .finished(&self.clock(now_us), f.sent.bytes(), time, inside);
    }

    /// Bytes per frame that `share` of the interval carries, and what the others leave of it.
    fn share(&self, others: &[(f64, f64)], cost: f64) -> f64 {
        let used: f64 = others
            .iter()
            .map(|(bytes, cost)| bytes * cost / USE_US)
            .sum();
        let even = LINK_SHARE / (others.len() + 1) as f64;
        even.max(LINK_SHARE - used) * self.cfg.interval_us / cost
    }

    /// The cost is at its stop and the newest frames ask for more.
    fn too_slow(&self, half: usize) -> bool {
        let newest = self.seen.iter().rev().take(half).map(|s| s.measured);
        let most = self.most_cost();
        self.cost.is_some_and(|cost| cost >= most) && percentile(newest, 0.5) > Some(most)
    }
}

impl Host {
    /// A host whose own port carries `port` bytes per microsecond, if that is known.
    pub fn new(port: Option<f64>) -> Self {
        Self {
            port: port.filter(|port| *port >= RATE_LEAST),
            sessions: Vec::new(),
            together: Vec::new(),
        }
    }

    /// A session starts. One that has the id already ends.
    pub fn join(self, id: u32, cfg: Config, now_us: f64) -> Self {
        if !plausible(now_us) {
            return self;
        }
        let mut host = self.leave(id);
        let cfg = cfg.bounded();
        let window_us = WINDOW_US.max(WINDOW_FRAMES as f64 * cfg.interval_us);
        let target = cfg.fixed.unwrap_or(cfg.opening);
        let opening = cfg.opening;
        host.sessions.push(Session {
            id,
            cfg,
            joined_us: now_us,
            flight: VecDeque::new(),
            cost: None,
            seen: VecDeque::new(),
            lateness: Behind::default(),
            noted: None,
            busy_until_us: f64::NEG_INFINITY,
            opening: true,
            hold_end_us: f64::NEG_INFINITY,
            wait_us: window_us,
            quiet_us: now_us,
            last_report_us: None,
            report_delays: VecDeque::new(),
            silences: 0,
            silent_us: f64::NEG_INFINITY,
            behind_us: f64::NEG_INFINITY,
            queued_us: f64::NEG_INFINITY,
            used: VecDeque::new(),
            encoder: Work::new(opening),
            decoder: Work::new(opening),
            pictures: false,
            handed: 0,
            last_out_us: f64::NEG_INFINITY,
            budget: target,
            target,
        });
        host
    }

    /// The refresh or the mode's bounds changed. The rate stays, so every size in bytes per
    /// frame follows the interval; the cost of a byte is the path's and stays too.
    pub fn refresh(mut self, id: u32, interval_us: f64, least: f64, upper: f64) -> Self {
        let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) else {
            return self;
        };
        let before_us = s.cfg.interval_us;
        let mut cfg = s.cfg.clone();
        cfg.interval_us = interval_us;
        let part = cfg.bounded().interval_us / before_us;
        s.cfg = Config {
            interval_us: part * before_us,
            least,
            upper,
            opening: part * s.cfg.opening,
            fixed: s.cfg.fixed.map(|fixed| part * fixed),
            ..s.cfg.clone()
        }
        .bounded();
        s.budget *= part;
        s.target *= part;
        for work in [&mut s.encoder, &mut s.decoder] {
            work.refresh(part);
        }
        s.cost = s.cost.map(|cost| s.bounded(cost));
        s.wait_us = s.wait_us.max(s.window_us());
        self
    }

    /// The mode or the codec changed, so sizes seen before say nothing of the smallest frames now.
    /// The stages keep their lines until newer ones replace them, and the rate stays. A new codec
    /// is another encoder and another decoder: both start as at the session's start.
    pub fn reformat(mut self, id: u32, new_codec: bool) -> Self {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
            for work in [&mut s.encoder, &mut s.decoder] {
                match new_codec {
                    true => *work = Work::new(s.cfg.opening),
                    false => work.small.clear(),
                }
            }
        }
        self
    }

    /// The user fixed the rate at these bytes per frame, or chose Automatic with `None`. What was
    /// measured stays.
    pub fn fix(mut self, id: u32, fixed: Option<f64>) -> Self {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
            s.cfg.fixed = fixed.map(|fixed| s.cfg.in_range(fixed));
        }
        self
    }

    pub fn leave(mut self, id: u32) -> Self {
        self.sessions.retain(|s| s.id != id);
        self.together.retain(|t| !t.ids.contains(&id));
        self
    }

    /// Whether two sessions share a path. The host hands their frames over one after another.
    pub fn one_path(&self, a: u32, b: u32) -> bool {
        let address = |id| self.sessions.iter().find(|s| s.id == id);
        let known = self.together.iter().filter(|t| t.one_path);
        address(a).zip(address(b)).is_some_and(|(x, y)| {
            x.cfg.address == y.cfg.address
                || known
                    .clone()
                    .any(|t| t.ids.contains(&a) && t.ids.contains(&b))
        })
    }

    /// Notes which other sessions fell behind just before this one did.
    fn note_together(&mut self, at: usize, now_us: f64) {
        let (id, window_us) = (self.sessions[at].id, self.sessions[at].window_us());
        let recent = |s: &&Session| s.id != id && now_us - s.behind_us <= window_us;
        let others: Vec<u32> = self.sessions.iter().filter(recent).map(|s| s.id).collect();
        for other in others {
            if self.one_path(id, other) {
                continue;
            }
            let pair = |t: &&mut Together| t.ids.contains(&id) && t.ids.contains(&other);
            match self.together.iter_mut().find(pair) {
                Some(t) if now_us - t.last_us <= window_us => {}
                Some(t) => {
                    t.one_path = now_us - t.last_us <= TOGETHER_US;
                    t.last_us = now_us;
                }
                None => self.together.push(Together {
                    ids: [id, other],
                    last_us: now_us,
                    one_path: false,
                }),
            }
        }
    }

    /// The client has read frame `index` of a session, so its path has carried all that left before
    /// that frame's end and may still carry only what left after. Without this bound a cost above
    /// the true one adds up to a queue that is not there.
    fn read(&mut self, at: usize, now_us: f64, index: u64) {
        let me = &self.sessions[at];
        let Some(end_us) = me.in_flight(index).map(|f| me.flight[f].sent.end_us()) else {
            return;
        };
        let path: Vec<usize> = (0..self.sessions.len())
            .filter(|s| self.one_path(self.sessions[*s].id, me.id))
            .collect();
        let after = path.iter().flat_map(|s| {
            let sent = self.sessions[*s].flight.iter().rev();
            sent.take_while(|f| f.sent.end_us() > end_us)
        });
        let (from_us, busy_us) = after.fold((now_us, 0.0), |(from_us, busy_us), f| {
            let start_us = f.sent.start_us();
            (start_us.max(from_us), busy_us + f.sent.bytes() * f.cost)
        });
        for s in path {
            let s = &mut self.sessions[s];
            s.busy_until_us = s.busy_until_us.min(from_us + busy_us);
        }
    }

    /// The budget of a session's link: its share of the client's path and of the host's port.
    fn link_budget(&self, at: usize, cost: f64) -> f64 {
        let me = &self.sessions[at];
        let others = |cost: &dyn Fn(&Session) -> Option<f64>| -> Vec<(f64, f64)> {
            let others = self.sessions.iter().filter(|s| s.id != me.id);
            let used = |s: &Session| s.used.iter().map(|u| u.1).sum();
            others.filter_map(|s| Some((used(s), cost(s)?))).collect()
        };
        let path = others(&|s| s.cost.filter(|_| self.one_path(s.id, me.id)));
        let port = self.port.map_or(f64::INFINITY, |port| {
            me.share(&others(&|_| Some(1.0 / port)), 1.0 / port)
        });
        me.share(&path, cost).min(port)
    }

    fn decide(&mut self, at: usize, now_us: f64, trouble: bool, cut: bool) -> Decision {
        for s in &mut self.sessions {
            while s.used.front().is_some_and(|u| now_us - u.0 > USE_US) {
                s.used.pop_front();
            }
        }
        let hold_video = {
            let s = &mut self.sessions[at];
            let waited = now_us - s.joined_us >= TRAIN_WAIT_US;
            if s.cost.is_none() && waited {
                s.start_at(now_us, LINK_SHARE * s.cfg.interval_us / s.cfg.opening);
            }
            s.cost.is_none()
        };
        let link = self.sessions[at]
            .cost
            .map_or(f64::INFINITY, |cost| self.link_budget(at, cost));

        let s = &mut self.sessions[at];
        let (mut stage, mut budget) = (Stage::Link, link);
        for (other, bytes) in [
            (Stage::Encoder, s.encoder.limit),
            (Stage::Decoder, s.decoder.limit),
            (Stage::Mode, s.cfg.upper),
        ] {
            if bytes < budget {
                (stage, budget) = (other, bytes);
            }
        }
        budget = s.cfg.in_range(budget.max(s.cfg.least));
        if let Some(fixed) = s.cfg.fixed {
            if budget >= fixed {
                stage = Stage::Fixed;
            }
            budget = fixed;
        }
        s.budget = budget;
        let away = (budget / s.target - 1.0).abs();
        if away > TARGET_BAND || cut || s.cfg.fixed.is_some() {
            s.target = budget;
        }

        let least_pace = s
            .cfg
            .fixed
            .map_or(0.0, |f| FIXED_PACE * f / s.cfg.interval_us);
        let most_pace = s.cfg.port.map_or(f64::INFINITY, |port| PORT_PART * port);
        let factor = s.factor(now_us);
        let pace = s.cost.map(|c| (factor / c).max(least_pace).min(most_pace));

        let lost: f64 = s.seen.iter().map(|x| f64::from(x.lost)).sum();
        let packets: f64 = s.seen.iter().map(|x| f64::from(x.packets)).sum();
        let window_us = s.window_us();
        let recent = |at_us: f64| now_us - at_us < window_us;
        let why = [
            (recent(s.silent_us), Why::NoReports),
            (s.too_slow(s.clock(now_us).half), Why::LinkTooSlow),
            (recent(s.queued_us), Why::HostLate),
            (recent(s.behind_us), Why::LinkBehind),
            (lost > LOSS_SHOWN * packets, Why::LinkLoss),
            (s.encoder.slow, Why::EncoderSlow),
            (s.decoder.slow, Why::DecoderSlow),
            (
                s.flight.back().is_some_and(|f| !f.at_least_half),
                Why::PictureNeedsNoMore,
            ),
        ];
        Decision {
            budget,
            target: s.target,
            rate_bps: budget * 8e6 / s.cfg.interval_us,
            pace,
            factor,
            cost: s.cost,
            stage,
            why: why.iter().find(|w| w.0).map_or(Why::Bound, |w| w.1),
            hold_video,
            sample: None,
            trouble,
            loss: lost / packets.max(1.0),
        }
    }
}

/// One session's new fact in, the host's new state and that session's decision out. A caller
/// steps when a frame leaves, when a report arrives, and before it asks the encoder for a frame.
/// A fact that cannot be true counts as [`Fact::Next`], and a stamp that cannot be is not stepped.
pub fn step(mut host: Host, id: u32, now_us: f64, fact: Fact<'_>) -> (Host, Option<Decision>) {
    let Some(at) = host.sessions.iter().position(|s| s.id == id) else {
        return (host, None);
    };
    if !plausible(now_us) {
        return (host, None);
    }
    let path = host.sessions.iter().filter(|s| host.one_path(s.id, id));
    let busy_until_us = path.map(|s| s.busy_until_us).fold(f64::MIN, f64::max);
    let s = &mut host.sessions[at];
    s.pass_time(now_us);
    let mut joined = None;
    match fact {
        fact if !fact.is_plausible() => {}
        Fact::Next => {}
        Fact::Sent(sent) => s.on_sent(now_us, sent, busy_until_us),
        Fact::Report(r) => joined = s.on_report(now_us, r),
        Fact::HandIn(h) => s.on_hand_in(now_us, h),
        Fact::Picture(p) => s.on_picture(now_us, p),
    }
    let cut = s.check_silence(now_us) || joined.is_some_and(|j| j.2);
    if cut {
        host.note_together(at, now_us);
    }
    if let (Fact::Report(r), Some(_)) = (fact, joined) {
        if r.packets > 0 {
            host.read(at, now_us, r.index);
        }
    }
    let trouble = cut || joined.is_some_and(|j| j.1);
    let mut decision = host.decide(at, now_us, trouble, cut);
    decision.sample = joined.map(|j| j.0);
    (host, Some(decision))
}

#[cfg(test)]
mod tests {
    use super::super::frame_rule_sim::{run_with, t10, Rng, Row, Steps, P2160};
    use super::*;

    const T: f64 = 1e6 / 60.0;
    const ID: u32 = 7;

    fn config() -> Config {
        Config {
            address: 1,
            interval_us: T,
            least: 0.0,
            upper: 40.0 * T,
            opening: 2.5 * T,
            stamp_error_us: 50.0,
            fixed: None,
            port: None,
        }
    }

    /// The client counts bytes in packets of the mean size, so a slice's end is not exact.
    #[test]
    fn a_first_read_that_ends_with_a_slice_leaves_the_pause_after_it() {
        let run = |start_us| Run {
            start_us,
            bytes: 10.0 * PACKET,
            pace: PACKET,
        };
        let sent = Sent {
            index: 1,
            runs: vec![run(0.0), run(1e3)],
            packets: 20,
            queued: false,
            encode_wait_us: None,
            encode_us: None,
            encode_stay_us: None,
        };
        for off in [-9.0, 0.0, 9.0] {
            let (_, span_us) = sent.hand_off(10.0 * PACKET + off);
            assert!(near(span_us, 1e3), "{span_us}");
        }
        let (_, span_us) = sent.hand_off(11.0 * PACKET);
        assert!(near(span_us, 9.0), "{span_us}");
    }

    /// The hold once frames of `part` of the stage's limit stayed in it longer and longer.
    fn hold_after_a_rise(part: f64, time_us: f64) -> f64 {
        let mut work = Work::new(40.0 * T);
        for index in 0..60 {
            let c = Clock {
                now_us: f64::from(index) * T,
                interval_us: T,
                half: 4,
                budget: work.limit,
                last_sent: 0,
            };
            let stay_us = (1.5 + 0.1 * f64::from(index)) * T;
            let inside = Some((c.now_us - stay_us, stay_us));
            work.finished(&c, part * work.limit, Some(time_us), inside);
        }
        work.hold_us
    }

    #[test]
    fn a_rise_that_cuts_nothing_leaves_the_hold() {
        assert!(hold_after_a_rise(1.0, T) > 0.0, "full frames are cut");
        assert_eq!(hold_after_a_rise(0.05, T), 0.0, "tiny frames");
        assert_eq!(hold_after_a_rise(1.0, 0.5 * T), 0.0, "times with room");
    }

    /// Frames `from..to`, big and small in turn, over a link that takes `cost` per byte, through a
    /// decoder that takes 3 ms and 0.02 us a byte. The client says when a picture is out from
    /// frame `pictures` on.
    fn drive(mut host: Host, frames: std::ops::Range<u64>, cost: f64, pictures: u64) -> Host {
        for index in frames {
            let interval_us = host.sessions[0].cfg.interval_us;
            let now_us = host.sessions[0].quiet_us.max(index as f64 * T) + interval_us;
            let size = host.sessions[0].target * if index % 4 == 0 { 0.4 } else { 1.0 };
            let packets = (size / PACKET).ceil();
            let bytes = packets * PACKET;
            let run = Run {
                start_us: now_us,
                bytes,
                pace: 2.0 / cost,
            };
            let sent = Sent {
                index,
                runs: vec![run],
                packets: packets as u32,
                queued: false,
                encode_wait_us: Some(0.0),
                encode_us: Some(2e3),
                encode_stay_us: None,
            };
            let last_us = now_us + 5e3 + bytes * cost;
            let report = Report {
                index,
                first_us: Some(now_us + 5e3),
                last_us,
                after_first: bytes - PACKET,
                gap_us: 0.0,
                packets: packets as u32,
                last_quarter: Some(packets as u32),
            };
            let hand_in = HandIn {
                index,
                complete_us: Some(last_us),
                hand_in_us: last_us,
            };
            let out_us = last_us + 3e3 + 0.02 * bytes;
            let picture = Picture { index, out_us };
            host = step(host, ID, now_us, Fact::Sent(&sent)).0;
            host = step(host, ID, last_us, Fact::Report(&report)).0;
            host = step(host, ID, last_us, Fact::HandIn(&hand_in)).0;
            if index >= pictures {
                host = step(host, ID, out_us, Fact::Picture(&picture)).0;
            }
        }
        host
    }

    fn now(host: Host) -> (Host, Decision) {
        let at_us = host.sessions[0].flight.back().unwrap().sent.end_us();
        let (host, decision) = step(host, ID, at_us, Fact::Next);
        (host, decision.unwrap())
    }

    fn near(a: f64, b: f64) -> bool {
        (a / b - 1.0).abs() < 0.02
    }

    /// A session settled on 100 Mbit/s, or where the decoder's line lies.
    fn settled(cost: f64) -> (Host, Decision) {
        let host = Host::new(None).join(ID, config(), 0.0);
        now(drive(host, 1..240, cost, 0))
    }

    #[test]
    fn a_refresh_change_keeps_the_rate() {
        for cost in [0.08, 0.004] {
            let (host, before) = settled(cost);
            let (host, after) = now(host.refresh(ID, T / 2.0, 0.0, 20.0 * T));
            assert!(
                near(after.rate_bps, before.rate_bps),
                "{before:?} {after:?}"
            );
            assert!(near(after.budget, before.budget / 2.0));
            assert!(near(after.target, before.target / 2.0));
            assert_eq!(after.cost, before.cost);
            // Its own bound holds a rate the new mode cannot use.
            let (_, bound) = now(host.refresh(ID, T, 0.0, 1.0 * T));
            assert_eq!((bound.stage, bound.budget), (Stage::Mode, 1.0 * T));
        }
    }

    #[test]
    fn a_new_codec_starts_the_stages_anew() {
        let (host, before) = settled(0.004);
        assert_eq!(before.stage, Stage::Decoder);
        assert!(before.budget > 2.0 * config().opening, "{before:?}");
        let (host, after) = now(host.reformat(ID, true));
        assert_eq!(after.budget, config().opening);
        assert!(near(after.cost.unwrap(), before.cost.unwrap()));
        let work = &host.sessions[0].decoder;
        assert!(work.line.is_none() && work.small.is_empty());
        let (_, again) = now(drive(host, 240..480, 0.004, 0));
        assert!(near(again.budget, before.budget), "{before:?} {again:?}");
    }

    /// The rate never dips, though the small frames of the new mode are still to come.
    #[test]
    fn a_new_mode_keeps_the_stages_lines() {
        let (host, before) = settled(0.004);
        assert_eq!(before.stage, Stage::Decoder);
        let (mut host, after) = now(host.reformat(ID, false));
        assert_eq!((after.stage, after.budget), (before.stage, before.budget));
        let work = &host.sessions[0].decoder;
        assert!(work.line.is_some() && work.small.is_empty());
        for from in 240..300 {
            let (next, later) = now(drive(host, from..from + 1, 0.004, 0));
            host = next;
            assert!(near(later.budget, before.budget), "{before:?} {later:?}");
        }
        assert_eq!(host.sessions[0].decoder.small.len(), SMALL_FRAMES);
    }

    #[test]
    fn a_fixed_rate_comes_and_goes() {
        let (host, before) = settled(0.08);
        let (host, fixed) = now(host.fix(ID, Some(3.0 * T)));
        assert_eq!((fixed.stage, fixed.budget), (Stage::Fixed, 3.0 * T));
        assert_eq!(fixed.target, 3.0 * T);
        let (host, higher) = now(host.fix(ID, Some(30.0 * T)));
        // The link does not carry it. It is named and the rate stays the user's.
        assert_eq!((higher.stage, higher.budget), (Stage::Link, 30.0 * T));
        let (_, after) = now(host.fix(ID, None));
        assert_eq!(after.budget, before.budget);
        assert_eq!(after.stage, before.stage);
    }

    /// Without picture times each hand-in finishes a frame, so the decoder's limit rises with no
    /// line. The first picture turns the times on, and they bind.
    #[test]
    fn picture_times_begin_with_the_first_picture() {
        let host = Host::new(None).join(ID, config(), 0.0);
        let (host, without) = now(drive(host, 1..240, 0.004, u64::MAX));
        assert!(!host.sessions[0].pictures);
        assert_eq!(without.stage, Stage::Mode);
        let (host, with) = now(drive(host, 240..480, 0.004, 300));
        assert!(host.sessions[0].pictures);
        assert_eq!(with.stage, Stage::Decoder);
        assert!(near(with.budget, 0.3 * T / 0.02), "{with:?}");
    }

    /// The rule, with a session known to report its pictures before the first one comes.
    struct Told(Host);

    impl Steps for Told {
        fn join(&mut self, id: u32, cfg: Config, now_us: f64) {
            Steps::join(&mut self.0, id, cfg, now_us);
            self.0.sessions.last_mut().unwrap().pictures = true;
        }

        fn step(&mut self, id: u32, now_us: f64, fact: Fact<'_>) -> Option<Decision> {
            Steps::step(&mut self.0, id, now_us, fact)
        }

        fn leave(&mut self, id: u32) {
            Steps::leave(&mut self.0, id);
        }

        fn one_path(&self, a: u32, b: u32) -> bool {
            Host::one_path(&self.0, a, b)
        }
    }

    /// The hand-ins before a decoder's first picture move no decision.
    #[test]
    fn pictures_from_the_first_frame_need_no_telling() {
        let sc = t10("told", 60.0, P2160);
        let found = run_with(&sc, &mut Host::new(None)).remove(0);
        let told = run_with(&sc, &mut Told(Host::new(None))).remove(0);
        assert!(found.len() > 1_000);
        let same = |(a, b): (&Row, &Row)| a.decision == b.decision;
        assert!(found.iter().zip(&told).all(same));
    }

    /// Values a caller could pass by mistake among ones that could be true.
    fn number(rng: &mut Rng, usual: f64) -> f64 {
        const ODD: [f64; 12] = [
            0.0,
            -1.0,
            1e-300,
            1.0,
            1e9,
            9e14,
            1e15,
            1e300,
            f64::MAX,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ];
        match (rng.unit() * 60.0) as usize {
            odd if odd < ODD.len() => ODD[odd],
            _ => usual * (0.5 + rng.unit()),
        }
    }

    fn count(rng: &mut Rng, usual: u32) -> u32 {
        match (rng.unit() * 20.0) as u32 {
            0 => 0,
            1 => 1,
            2 => u32::MAX,
            _ => (f64::from(usual) * rng.unit()) as u32,
        }
    }

    fn maybe<T>(rng: &mut Rng, value: T) -> Option<T> {
        (rng.unit() > 0.1).then_some(value)
    }

    fn check(d: &Decision, interval_us: f64) {
        let rates = 0.499_999e6..=8.000_001e9;
        for bytes in [d.budget, d.target] {
            let rate = bytes * 8e6 / interval_us;
            assert!(rates.contains(&rate), "{d:?}");
        }
        assert!(rates.contains(&d.rate_bps), "{d:?}");
        assert!(d.pace.is_none_or(|p| p > 0.0 && p.is_finite()), "{d:?}");
        assert!(d.cost.is_none_or(|c| c > 0.0 && c.is_finite()), "{d:?}");
        assert!(d.sample.is_none_or(f64::is_finite), "{d:?}");
        assert!(d.factor.is_finite());
    }

    /// Facts in any order, with gaps, repeats and values that cannot be, for sessions that joined
    /// and one that never did.
    #[test]
    fn no_fact_panics_and_every_decision_is_in_range() {
        for seed in 0..60 {
            let rng = &mut Rng(seed);
            let mut host = Host::new(maybe(rng, 0.0).map(|_| number(rng, 125.0)));
            let (mut now_us, mut newest) = (0.0, 0u64);
            for _ in 0..4_000 {
                let id = (rng.unit() * 4.0) as u32;
                now_us += 4e3 * rng.unit();
                let index = match (rng.unit() * 40.0) as u32 {
                    0 => 0,
                    1 => u64::MAX,
                    2 => newest + 100,
                    n => newest.saturating_sub(u64::from(n % 8)),
                };
                let at_us = match (rng.unit() * 50.0) as u32 {
                    0 => number(rng, now_us),
                    _ => now_us,
                };
                let choice = (rng.unit() * 100.0) as u32;
                let fact = match choice {
                    0 if id < 3 => {
                        let cfg = Config {
                            address: count(rng, 3),
                            interval_us: number(rng, T),
                            least: number(rng, 5.0 * T),
                            upper: number(rng, 40.0 * T),
                            opening: number(rng, 2.5 * T),
                            stamp_error_us: number(rng, 100.0),
                            fixed: (rng.unit() < 0.3).then(|| number(rng, 5.0 * T)),
                            port: maybe(rng, 0.0).map(|_| number(rng, 125.0)),
                        };
                        host = host.join(id, cfg, at_us);
                        continue;
                    }
                    1 => {
                        host = match (rng.unit() * 8.0) as u32 {
                            0 => host.leave(id),
                            1 | 2 => host.reformat(id, rng.unit() < 0.5),
                            3 | 4 => host.fix(id, maybe(rng, 5.0 * T)),
                            5 => host.fix(id, Some(number(rng, 5.0 * T))),
                            _ => {
                                let (least, upper) = (number(rng, 5.0 * T), number(rng, 40.0 * T));
                                host.refresh(id, number(rng, T), least, upper)
                            }
                        };
                        continue;
                    }
                    2..=9 => None,
                    n => Some(n % 5),
                };
                let first_us = number(rng, now_us);
                let (sent, report, hand_in, picture);
                let fact = match fact {
                    None => Fact::Next,
                    Some(0 | 1) => {
                        newest += 1;
                        let runs = (rng.unit() * 4.0) as u32;
                        let run = |rng: &mut Rng| Run {
                            start_us: number(rng, now_us),
                            bytes: number(rng, 40e3),
                            pace: number(rng, 200.0),
                        };
                        sent = Sent {
                            index: if rng.unit() < 0.9 { newest } else { index },
                            runs: (0..runs).map(|_| run(rng)).collect(),
                            packets: count(rng, 100),
                            queued: rng.unit() < 0.1,
                            encode_wait_us: maybe(rng, 0.0).map(|_| number(rng, 100.0)),
                            encode_us: maybe(rng, 0.0).map(|_| number(rng, 4e3)),
                            encode_stay_us: maybe(rng, 0.0).map(|_| number(rng, 30e3)),
                        };
                        Fact::Sent(&sent)
                    }
                    Some(2) => {
                        let last_quarter = count(rng, 25);
                        report = Report {
                            index,
                            first_us: maybe(rng, first_us),
                            last_us: first_us + number(rng, 4e3),
                            after_first: number(rng, 40e3),
                            gap_us: number(rng, 100.0),
                            packets: count(rng, 100),
                            last_quarter: maybe(rng, last_quarter),
                        };
                        Fact::Report(&report)
                    }
                    Some(3) => {
                        hand_in = HandIn {
                            index,
                            complete_us: maybe(rng, first_us),
                            hand_in_us: number(rng, now_us),
                        };
                        Fact::HandIn(&hand_in)
                    }
                    Some(_) => {
                        let out_us = number(rng, now_us);
                        picture = Picture { index, out_us };
                        Fact::Picture(&picture)
                    }
                };
                let (next, decision) = step(host, id, at_us, fact);
                host = next;
                if let Some(decision) = decision {
                    let session = host.sessions.iter().find(|s| s.id == id);
                    check(&decision, session.unwrap().cfg.interval_us);
                }
            }
        }
    }
}
