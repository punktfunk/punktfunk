//! The host's Automatic bitrate as one pure function: [`step`] takes the state and one new fact
//! and returns the new state with a decision.
//!
//! The link limits a frame by its size, with one estimate, the cost of a byte. An encoder or a
//! decoder limits it only when frames back up in it. A late report says nothing. Nothing in here
//! reads a clock: a time is a caller's stamp in microseconds, a size is bytes on the wire, a cost
//! is microseconds per byte. The client's stamps and the host's need no common zero. No fact makes
//! it panic: one that cannot be true changes nothing.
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
/// Frames that waited this part of what a link of the known cost would make them wait came over
/// that link. The cost then rests within a twentieth of the real one.
const KNOWN: f64 = 0.75;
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
/// Part of a frame's time, or of `T` if that is longer, that a smaller frame has to save to be
/// faster, times the part of the size that is gone. Less is scatter.
const FASTER: f64 = 0.15;
/// Rise of a stage's delay over its least, in `T`, that means a frame waits for the one before it.
/// Healthy pipelines step up by less.
const BACKED_UP: f64 = 1.0;
/// Tenths of the last second it has to last in: a hitch is over sooner, and any size drains it.
const BACKED_UP_TENTHS: u32 = 5;
/// Growth of a stage's size in one step up after a cut.
const STAGE_RAISE: f64 = 1.25;
/// How far over the size a stage has carried its limit goes: one doubling shows two sizes.
const CARRIED_REACH: f64 = 2.0;
/// The carried size of the newest frames: an encoder that stays at half its target still has some
/// that are bigger.
const CARRIED_PERCENTILE: f64 = 0.9;
/// How long the first cut that did not help waits for the next one, so that their dip is rare.
const RETRY_US: f64 = 10e6;
/// Budget away from the encoder's target before a new target is worth its cost.
const TARGET_BAND: f64 = 0.1;
/// Loss across the window that the visible line names.
const LOSS_SHOWN: f64 = 0.01;
/// Packets in the opening train, and the longest wait for its report.
pub const TRAIN_PACKETS: u32 = 32;
pub const TRAIN_WAIT_US: f64 = 250e3;
/// Sent frames kept for their reports and pictures: 17 seconds at 240 Hz.
const SENT_KEPT: usize = 4096;
/// How far back the use of a shared path and a stage's times count.
const USE_US: f64 = 1e6;
/// Tenths of the last second a reason has to hold in before it is shown: one hiccup and what
/// follows from it take two.
const SHOWN_TENTHS: u32 = 3;
/// How long a shown reason stays after it last held: the time it takes to read.
const SHOWN_US: f64 = 1e6;
/// Two sessions that fall behind together twice within this time share a path.
const TOGETHER_US: f64 = 60e6;

/// One packet on the wire, and the fewest of them a frame is made of.
pub const PACKET: f64 = 1200.0;
pub const LEAST_BUDGET: f64 = 3.0 * PACKET;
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
    /// Bytes per microsecond the encoder ran at. It can be less than it was asked for.
    pub encoder_rate: Option<f64>,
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

    /// How long after the frame's hand-off its last byte is through a link of this `cost`. The link
    /// catches up in the pauses between runs.
    fn behind_us(&self, cost: f64) -> f64 {
        let through = |free_us: f64, run: &Run| free_us.max(run.start_us) + run.bytes * cost;
        self.runs.iter().fold(f64::MIN, through) - self.end_us()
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
                    && s.encoder_rate.is_none_or(|r| r >= 1e-6 && plausible(r))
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
    /// Of the same frames: whether each was read too slowly for a full frame at the known speed
    /// to fit into the interval. `None` for one with too few packets to time.
    slower: VecDeque<Option<bool>>,
    /// The level of the last cut or noted rise, the last frame sent before it, and later frames
    /// seen.
    cut: Option<(f64, u64, usize)>,
}

impl Behind {
    fn push(&mut self, half: usize, index: u64, delay_us: f64, slower: Option<bool>) {
        self.delays.push_back(delay_us);
        self.slower.push_back(slower);
        while self.delays.len() > 2 * half {
            self.delays.pop_front();
            self.slower.pop_front();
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

    /// Whether at least half of the newest half's timed frames were read slower. A link that stood
    /// still hands over what waited at its old speed. `None` where no frame was timed.
    fn reads_slower(&self, half: usize) -> Option<bool> {
        let timed = || self.slower.iter().rev().take(half).flatten();
        let slow = timed().filter(|slow| **slow).count();
        (timed().count() > 0).then(|| 2 * slow >= timed().count())
    }

    /// Level of the newest half and its rise, when the rise is more than the path's own jitter.
    /// `None` for one that a stall left behind.
    fn rise(&self, c: &Clock) -> Option<(f64, f64)> {
        if self.delays.len() < 2 * c.half {
            return None;
        }
        // The queue a stall leaves gets shorter with every frame. One that other traffic fills
        // grows, though the frames in it are read at full speed.
        let newest = *self.delays.back()?;
        let grows = self
            .delays
            .iter()
            .skip(c.half)
            .all(|delay| *delay <= newest);
        if self.reads_slower(c.half) == Some(false) && !grows {
            return None;
        }
        let before = || self.delays.iter().take(c.half).copied();
        let spread = before().fold(f64::MIN, f64::max) - before().fold(f64::MAX, f64::min);
        let level = percentile(self.delays.iter().skip(c.half).copied(), 0.5)?;
        let rise = level - self.reference(c.half)?;
        (rise > spread.max(BEHIND * c.interval_us)).then_some((level, rise))
    }
}

/// A frame a stage finished: its size, and the time after the frame before it was out.
#[derive(Clone, Debug)]
struct Done {
    at_us: f64,
    bytes: f64,
    time_us: f64,
}

/// A smaller size on trial, with the usual frame before it and the sizes to go back to.
#[derive(Clone, Debug)]
struct Trial {
    bytes: f64,
    time_us: f64,
    cap: f64,
    carried: f64,
    /// The size before this one was no faster than twice itself.
    missed: bool,
    /// What waited a second before `end_us`.
    backlog_us: f64,
    end_us: f64,
}

/// An encoder or a decoder, and the size it carries. Whether it keeps up shows in the frames that
/// back up in it, and never in one frame's time: a healthy pipeline may take longer than an
/// interval for each. A stage that takes longer for bigger frames and still keeps up is not
/// limited. Its limit is a cap that a backlog lowers, and never more than twice the size that was
/// carried.
///
/// A cut for a backlog is a [`Trial`], and each trial after it halves the size again while frames
/// still wait. Where two sizes in a row are no faster, the size is not the cause: the stage is
/// slow, and gets its size back until the next try. A backlog that is gone after a trial that was
/// no faster passes at any size, and three of those in a row within [`RETRY_US`] mean a slow stage
/// as well.
#[derive(Clone, Debug)]
struct Work {
    /// The last second's frames.
    recent: VecDeque<Done>,
    /// Of the newest frames: the time from ready to out, and the part of it before the stage's own
    /// work. A pipeline's delay raises only the second, and slower work only the first.
    delays: VecDeque<[f64; 2]>,
    low: [f64; 2],
    /// When the next frame is due, if the ones before it came too early.
    due_us: f64,
    /// The least backlog since the last cut. A further cut takes a rise over it.
    mark_us: f64,
    /// The last second's tenths in which the backlog was that high.
    high: Tenths,
    /// Frames back up and a smaller size did not help.
    slow: bool,
    /// The biggest usual size that did not back up.
    carried: f64,
    /// The size that the last cut left, and the steps up after it.
    cap: f64,
    trial: Option<Trial>,
    /// Until here the cap takes no step up, and how long that is.
    hold_end_us: f64,
    hold_us: f64,
    /// How long the next try waits if this one does not help.
    retry_us: f64,
    /// When the last two trials in a row were no faster with their backlog gone, the older first.
    /// For a stage whose backlog comes and goes both are the end of its wait, and until then a
    /// frame in time does not say that the stage keeps up.
    passed_us: [f64; 2],
    /// When the client last dropped the frames that waited here.
    emptied_us: f64,
    limit: f64,
}

impl Work {
    fn new(opening: f64) -> Self {
        Self {
            recent: VecDeque::new(),
            delays: VecDeque::new(),
            low: [f64::INFINITY; 2],
            due_us: f64::NEG_INFINITY,
            mark_us: f64::INFINITY,
            high: Tenths::default(),
            slow: false,
            carried: 0.0,
            cap: f64::INFINITY,
            trial: None,
            hold_end_us: f64::NEG_INFINITY,
            hold_us: 0.0,
            retry_us: RETRY_US,
            passed_us: [f64::NEG_INFINITY; 2],
            emptied_us: f64::NEG_INFINITY,
            limit: opening,
        }
    }

    /// The refresh changed and every size with it, by `part`.
    fn refresh(&mut self, part: f64) {
        self.reformat();
        for size in [&mut self.carried, &mut self.cap, &mut self.limit] {
            *size *= part;
        }
    }

    /// Times seen before say nothing of the next frames. The sizes stay until newer times show.
    fn reformat(&mut self) {
        self.end_trial();
        self.recent.clear();
        self.delays.clear();
        self.low = [f64::INFINITY; 2];
        self.mark(f64::INFINITY);
    }

    /// A frame was ready at `ready_us` and out `delay_us` later.
    fn finished(&mut self, c: &Clock, done: Done, ready_us: f64, delay_us: f64) {
        let backlog_us = self.backlog(c, done.time_us, ready_us, delay_us);
        let keeps_up = backlog_us < BACKED_UP * c.interval_us;
        // A frame in time says that a slow stage keeps up again. Not so after the client dropped
        // the queue, which is empty at any speed until a backlog can show again, nor in the wait
        // of a queue that comes and goes.
        let counts = c.now_us >= self.passed_us[1] && c.now_us - self.emptied_us >= USE_US;
        self.slow &= !(keeps_up && counts);
        self.recent.push_back(done);
        while self.recent.len() > 2 * c.half && c.now_us - self.recent[0].at_us > USE_US {
            self.recent.pop_front();
        }
        if self.slow || keeps_up {
            let newest = self.recent.iter().rev().take(2 * c.half).map(|f| f.bytes);
            let size = percentile(newest, CARRIED_PERCENTILE).unwrap_or(0.0);
            // One doubling takes a window, so that a slow pipeline shows its backlog first.
            let step = CARRIED_REACH.powf(0.5 / c.half as f64);
            let most = step * self.carried.max(c.opening / CARRIED_REACH);
            self.carried = self.carried.max(size.min(most));
        }
        self.mark_us = self.mark_us.min(backlog_us);
        if self.slow && self.trial.is_none() && c.now_us >= self.hold_end_us {
            // What waits in a full stage rises no further, so any backlog starts the next try.
            self.mark_us = 0.0;
        }
        // What waits behind one long frame gets less with every frame, at any size.
        let all = self.delays.iter().map(|d| d[0]);
        let drains = self.delays.back().map(|d| d[0]) < percentile(all, 0.5);
        let high = backlog_us > self.mark_us + BACKED_UP * c.interval_us && !drains;
        let grows = self.high.step(c.now_us, high) >= BACKED_UP_TENTHS && high;
        if let Some(trial) = self.trial.clone() {
            self.judge(c, trial, backlog_us, grows);
        } else if grows {
            self.back_up(c, backlog_us);
        } else if keeps_up {
            self.step_up(c);
        }
        let reach = (CARRIED_REACH * self.carried).max(c.opening);
        self.limit = self.cap.min(reach).max(LEAST_BUDGET);
    }

    /// How much longer frames take than they did at the least. Both kinds of [`Self::delays`] have
    /// to show it. Frames that came too early together wait in any stage, so that wait is no part
    /// of it.
    fn backlog(&mut self, c: &Clock, time_us: f64, ready_us: f64, delay_us: f64) -> f64 {
        let waited_us = (delay_us - time_us).max(0.0);
        let early_us = (self.due_us - ready_us).clamp(0.0, waited_us);
        self.due_us = ready_us + early_us + c.interval_us;
        let mut delay = [delay_us, waited_us];
        for (us, low_us) in delay.iter_mut().zip(self.low) {
            *us = (*us - early_us).max(us.min(low_us));
        }
        self.delays.push_back(delay);
        while self.delays.len() > c.half {
            self.delays.pop_front();
        }
        if self.delays.len() < c.half {
            return 0.0;
        }
        let over = |kind: usize| {
            let level = percentile(self.delays.iter().map(|d| d[kind]), 0.5).unwrap_or(0.0);
            (level, level - self.low[kind].min(level))
        };
        let (all, waits) = (over(0), over(1));
        self.low = [self.low[0].min(all.0), self.low[1].min(waits.0)];
        all.1.min(waits.1)
    }

    /// A further cut takes a new rise over `backlog_us`, and one that lasts.
    fn mark(&mut self, backlog_us: f64) {
        self.mark_us = backlog_us;
        self.high = Tenths::default();
    }

    /// Only a bigger frame shows whether the stage carries more than the cap.
    fn step_up(&mut self, c: &Clock) {
        let bytes = median(self.recent.iter().rev().take(c.half), |f| f.bytes);
        let binds = self.cap <= self.limit && self.limit <= c.budget;
        if binds && STAGE_RAISE * bytes >= self.limit && c.now_us >= self.hold_end_us {
            self.cap *= STAGE_RAISE;
            self.hold(c, 1.0);
        }
    }

    /// Frames back up. While they are far under the limit no smaller size is tried, and without
    /// that try nothing says that the stage is slow. The first bigger ones start it.
    fn back_up(&mut self, c: &Clock, backlog_us: f64) {
        if c.now_us < self.hold_end_us && self.slow {
            return;
        }
        let newest = || self.recent.iter().rev().take(c.half);
        let bytes = median(newest(), |f| f.bytes);
        if bytes >= 0.5 * self.limit.min(c.applied) {
            self.mark(backlog_us);
            self.shrink(c, backlog_us, self.cap, self.carried, false);
        }
    }

    /// The newest frames' mean time. In a stage that works on several at once they come out in
    /// bunches, and only their sum says how fast it is.
    fn pace_us(&self, c: &Clock) -> f64 {
        let newest = self.recent.iter().rev().take(c.half);
        newest.map(|f| f.time_us).sum::<f64>() / c.half as f64
    }

    /// Tries half the size. `cap` and `carried` hold again if that does not help.
    fn shrink(&mut self, c: &Clock, backlog_us: f64, cap: f64, carried: f64, missed: bool) {
        let bytes = median(self.recent.iter().rev().take(c.half), |f| f.bytes);
        self.trial = Some(Trial {
            bytes,
            time_us: self.pace_us(c),
            cap,
            carried,
            missed,
            backlog_us,
            end_us: c.now_us + USE_US,
        });
        self.cap = CUT_LEAST * bytes;
        self.carried = self.carried.min(self.cap);
    }

    /// The client dropped the frames that waited. The queue is empty, but not from a smaller size,
    /// so a trial stays undecided. A stage that no size has helped waits as after a try that did
    /// not help.
    fn emptied(&mut self, now_us: f64) {
        if self.slow && self.trial.is_some() {
            self.hold_end_us = now_us + self.retry_us;
        }
        self.end_trial();
        self.emptied_us = now_us;
    }

    /// Takes the cut back.
    fn end_trial(&mut self) {
        if let Some(t) = self.trial.take() {
            (self.cap, self.carried) = (t.cap, t.carried);
        }
    }

    /// Compares the usual frame with the one before the trial, once it is smaller.
    fn judge(&mut self, c: &Clock, t: Trial, backlog_us: f64, grows: bool) {
        let over = c.now_us >= t.end_us;
        let newest = || self.recent.iter().rev().take(c.half);
        let biggest = newest().map(|f| f.bytes).fold(0.0, f64::max);
        if STAGE_RAISE * biggest > t.bytes && !over {
            return;
        }
        let drained = backlog_us < BACKED_UP * c.interval_us;
        if !(drained || grows || over) {
            return;
        }
        if over && !drained && t.backlog_us - backlog_us > BACKED_UP * c.interval_us {
            // What waits gets less, and needs longer to drain.
            self.trial = Some(Trial {
                backlog_us,
                end_us: c.now_us + USE_US,
                ..t
            });
            return;
        }
        let part = median(newest(), |f| f.bytes) / t.bytes;
        let saved_us = t.time_us - self.pace_us(c);
        let clear_us = FASTER * t.time_us.max(c.interval_us) * (1.0 - part);
        let faster = STAGE_RAISE * part <= 1.0 && saved_us > clear_us;
        // A queue reads as drained for a moment at any size. Frames that take as long did not gain.
        let nearer = t.time_us > c.interval_us && 2.0 * saved_us > t.time_us - c.interval_us;
        let helped = faster || drained && nearer;
        let stands = t.bytes / STAGE_RAISE;
        self.mark(backlog_us);
        if helped {
            self.passed_us = [f64::NEG_INFINITY; 2];
        }
        match (helped, drained) {
            (true, true) => {
                self.trial = None;
                self.cap = stands;
                self.retry_us = RETRY_US;
                self.hold(c, 2.0);
            }
            (true, false) => self.shrink(c, backlog_us, stands, self.carried, false),
            // One long frame made the others wait, and that passes at any size.
            (false, true) if c.now_us - self.passed_us[0] > RETRY_US => {
                self.passed_us = [self.passed_us[1], c.now_us];
                self.end_trial();
            }
            (false, false) if !t.missed => self.shrink(c, backlog_us, t.cap, t.carried, true),
            (false, _) => {
                self.end_trial();
                self.slow = true;
                self.hold_end_us = c.now_us + self.retry_us;
                self.retry_us = (2.0 * self.retry_us).min(HOLD_MAX_US);
                if drained {
                    // The backlog comes back at any size: the stage is slow until the next try.
                    self.passed_us = [self.hold_end_us; 2];
                }
            }
        }
    }

    /// The cap takes no step up for `times` as long as last time, and no less than a backlog takes
    /// to show.
    fn hold(&mut self, c: &Clock, times: f64) {
        self.hold_us = (times * self.hold_us).clamp(USE_US, HOLD_MAX_US);
        self.hold_end_us = c.now_us + self.hold_us;
    }
}

fn median<'a>(frames: impl Iterator<Item = &'a Done>, of: fn(&Done) -> f64) -> f64 {
    percentile(frames.map(of), 0.5).unwrap_or(0.0)
}

/// In which of the last second's tenths something held.
#[derive(Clone, Copy, Debug, Default)]
struct Tenths {
    newest: f64,
    /// A bit for each of the last ten.
    held: u16,
}

impl Tenths {
    fn step(&mut self, now_us: f64, holds: bool) -> u32 {
        let tenth = (now_us / 1e5).floor().max(self.newest);
        let passed = (tenth - self.newest).min(10.0) as u32;
        self.newest = tenth;
        self.held = (self.held << passed) & 0x3ff | u16::from(holds);
        self.held.count_ones()
    }
}

/// A reason of the visible line: whether it holds often enough to be shown.
#[derive(Clone, Copy, Debug, Default)]
struct Shown {
    tenths: Tenths,
    end_us: f64,
}

impl Shown {
    fn step(&mut self, now_us: f64, holds: bool) -> bool {
        let often = self.tenths.step(now_us, holds) >= SHOWN_TENTHS;
        if holds && (now_us < self.end_us || often) {
            self.end_us = now_us + SHOWN_US;
        }
        now_us < self.end_us
    }
}

/// What a session's parts need to know of it for one new fact.
struct Clock {
    now_us: f64,
    interval_us: f64,
    /// Half of the window, in frames.
    half: usize,
    budget: f64,
    /// The budget, or what the encoder applied of it where that is less.
    applied: f64,
    opening: f64,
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
    /// It left at the pace of a cut that was taken back, so a fast arrival shows only that pace.
    held_back: bool,
    reported: bool,
    /// When the frame was complete at the client, and when it went into the decoder.
    handed: Option<(f64, f64)>,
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
    /// How much longer than its hand-off the frame took, and would have on a link of the known
    /// cost.
    waits: (f64, f64),
}

/// What held before a silence cut the rate. The reports after it tell a link that stood still from
/// one that is slower.
#[derive(Clone, Copy, Debug)]
struct BeforeSilence {
    cost: f64,
    hold_end_us: f64,
    wait_us: f64,
    /// Reports since the silence last cut.
    reports: usize,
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
    before_silence: Option<BeforeSilence>,
    /// Last times of these facts, for the visible line.
    silent_us: f64,
    behind_us: f64,
    /// Stamp and bytes of the last second's frames, and whether each took half of
    /// [`Clock::applied`].
    used: VecDeque<(f64, f64, bool)>,
    /// In the order of the reasons.
    shown: [Shown; 8],
    encoder: Work,
    decoder: Work,
    /// The newest frame's [`Sent::encoder_rate`].
    encoder_rate: f64,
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
            applied: self.budget.min(self.encoder_rate * self.cfg.interval_us),
            opening: self.cfg.opening,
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
            waits: (0.0, 0.0),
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
        self.before_silence = None;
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
        let before = self.before_silence.unwrap_or(BeforeSilence {
            cost: self.cost.unwrap_or(left_under),
            hold_end_us: self.hold_end_us,
            wait_us: self.wait_us,
            reports: 0,
        });
        self.cut(now_us, left_under, level_us, rise_us);
        self.before_silence = Some(BeforeSilence {
            reports: 0,
            ..before
        });
        true
    }

    /// Takes a silence's cuts and holds back unless the first half window of reports after it shows
    /// loss or a lower speed. Frames with too few packets to time show none. The frames that waited
    /// left before the cut, at the old pace.
    fn end_silence(&mut self, half: usize) {
        let Some(before) = &mut self.before_silence else {
            return;
        };
        before.reports += 1;
        if before.reports < half {
            return;
        }
        let before = *before;
        self.before_silence = None;
        let mut newest = self.seen.iter().rev().take(half);
        if newest.any(|s| s.lost > 0) || self.lateness.reads_slower(half) == Some(true) {
            return;
        }
        self.cost = Some(before.cost);
        for s in &mut self.seen {
            s.cost = before.cost;
        }
        for f in self.flight.iter_mut().filter(|f| f.cost > before.cost) {
            (f.cost, f.held_back) = (before.cost, true);
        }
        (self.hold_end_us, self.wait_us) = (before.hold_end_us, before.wait_us);
    }

    /// Cost of a byte from one frame, whether the link stretched its arrival, and by how much. The
    /// last is none where the arrival's own gaps hide it.
    fn sample(&self, sent: &Sent, r: &Report) -> (f64, bool, Option<f64>) {
        let bytes = sent.bytes();
        let recv_us = r.last_us - r.first_us.unwrap_or(r.last_us);
        if r.after_first < 1.0 {
            return (sent.hand_off(0.0).0 / bytes, false, None);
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
        let told = gap_us <= self.cfg.stamp_error_us;
        (
            fed_us / r.after_first + queued,
            stretched,
            told.then_some(excess),
        )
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
        // After a silence the known speed is the one from before it.
        let known = self.before_silence.map_or(f.cost, |b| b.cost.min(f.cost));
        let (mut sample, stretched, excess) = self.sample(&f.sent, r);
        let waits = excess.map_or((0.0, 0.0), |us| (us, f.sent.behind_us(known)));
        let newest = self.seen.iter().rev().take(c.half - 1).map(|s| s.waits);
        let (waited, would) = newest.fold(waits, |sum, w| (sum.0 + w.0, sum.1 + w.1));
        // The stretch of one frame can be within the stamps' error. That of half a window's frames
        // together is not.
        if excess.is_some() && !stretched && waited > KNOWN * would - self.cfg.stamp_error_us {
            sample = sample.max(known);
        }
        let timed = r.after_first >= TIMED_PACKETS * f.sent.packet();
        let slower = timed.then_some(sample > known / LINK_SHARE);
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
        if f.held_back && !stretched && !back_loss {
            sample = sample.min(f.cost);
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
            waits,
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
            let delay_us = transit - f.backlog_us;
            self.lateness.push(c.half, r.index, delay_us, slower);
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
        self.end_silence(c.half);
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
            self.encoder_rate = sent.encoder_rate.unwrap_or(f64::INFINITY);
            let c = self.clock(now_us);
            // A repeated frame has no time, and says nothing of the encoder.
            if let Some(time_us) = sent.encode_us {
                let stay_us = sent.encode_stay_us.unwrap_or(time_us);
                let delay_us = stay_us + sent.encode_wait_us.unwrap_or(0.0);
                let done = Done {
                    at_us: now_us,
                    bytes,
                    time_us,
                };
                let ready_us = sent.start_us() - delay_us;
                self.encoder.finished(&c, done, ready_us, delay_us);
            }
            self.used
                .push_back((now_us, bytes, bytes >= 0.5 * c.applied));
        }
        self.busy_until_us = busy_until_us.max(start_us) + bytes * cost;
        self.flight.push_back(InFlight {
            sent: sent.clone(),
            backlog_us: (busy_until_us - start_us).max(0.0),
            cost,
            at_least_half,
            raises_only: !at_least_half || now_us < self.hold_end_us,
            held_back: false,
            reported: false,
            handed: None,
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
        let complete_us = h.complete_us.unwrap_or(h.hand_in_us).min(h.hand_in_us);
        let wait_us = h.hand_in_us - complete_us;
        let skips = at > 0 && self.flight[at - 1].handed.is_none();
        let before = self.flight.range(..at).rev().find_map(|f| f.handed);
        let waited = before.is_some_and(|(complete_us, hand_in_us)| {
            hand_in_us - complete_us >= BACKED_UP * c.interval_us
        });
        if skips && waited && wait_us < c.interval_us {
            // Frames stood in the queue, and it is empty with some that never went in.
            self.decoder.emptied(now_us);
        }
        self.flight[at]
            .handed
            .get_or_insert((complete_us, h.hand_in_us));
        let bytes = self.flight[at].sent.bytes();
        self.handed += usize::from(!self.pictures);
        if !self.pictures && self.handed > 2 * c.half {
            // A frame that waited goes in when the decoder has taken the one before it.
            let free_us = std::mem::replace(&mut self.last_out_us, h.hand_in_us);
            let done = Done {
                at_us: now_us,
                bytes,
                time_us: (h.hand_in_us - complete_us.max(free_us)).max(0.0),
            };
            self.decoder.finished(&c, done, complete_us, wait_us);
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
        let Some((complete_us, hand_in_us)) = f.handed else {
            return;
        };
        let done = Done {
            at_us: now_us,
            bytes: f.sent.bytes(),
            time_us: since(hand_in_us.max(free_us)),
        };
        let c = self.clock(now_us);
        self.decoder
            .finished(&c, done, complete_us, since(complete_us));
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
            before_silence: None,
            silent_us: f64::NEG_INFINITY,
            behind_us: f64::NEG_INFINITY,
            used: VecDeque::new(),
            shown: Default::default(),
            encoder: Work::new(opening),
            decoder: Work::new(opening),
            encoder_rate: f64::INFINITY,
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
    /// The stages keep their sizes until newer ones replace them, and the rate stays. A new codec
    /// is another encoder and another decoder: both start as at the session's start.
    pub fn reformat(mut self, id: u32, new_codec: bool) -> Self {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
            for work in [&mut s.encoder, &mut s.decoder] {
                match new_codec {
                    true => *work = Work::new(s.cfg.opening),
                    false => work.reformat(),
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
        let small = s.used.iter().filter(|u| !u.2).count();
        // A frame that came early waits for the one before it. The host is late where most do.
        let half = s.clock(now_us).half;
        let newest = s.flight.iter().rev().take(half);
        let queued = newest.filter(|f| f.sent.queued).count();
        let why = [
            (s.silent_us == now_us, Why::NoReports),
            (s.too_slow(half), Why::LinkTooSlow),
            (2 * queued > half, Why::HostLate),
            (s.behind_us == now_us, Why::LinkBehind),
            (lost > LOSS_SHOWN * packets, Why::LinkLoss),
            (s.encoder.slow, Why::EncoderSlow),
            (s.decoder.slow, Why::DecoderSlow),
            (2 * small > s.used.len(), Why::PictureNeedsNoMore),
        ];
        // Every reason steps. The first one that is shown is the line's.
        let mut shown_why = Why::Bound;
        for (shown, (holds, why)) in s.shown.iter_mut().zip(why).rev() {
            if shown.step(now_us, holds) {
                shown_why = why;
            }
        }
        Decision {
            budget,
            target: s.target,
            rate_bps: budget * 8e6 / s.cfg.interval_us,
            pace,
            factor,
            cost: s.cost,
            stage,
            why: shown_why,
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
            encoder_rate: None,
        };
        for off in [-9.0, 0.0, 9.0] {
            let (_, span_us) = sent.hand_off(10.0 * PACKET + off);
            assert!(near(span_us, 1e3), "{span_us}");
        }
        let (_, span_us) = sent.hand_off(11.0 * PACKET);
        assert!(near(span_us, 9.0), "{span_us}");
    }

    /// The cap, and whether the stage is slow, once frames of `part` of its limit backed up.
    fn after_a_backlog(part: f64) -> (f64, bool) {
        let mut work = Work::new(40.0 * T);
        for index in 0..60 {
            let c = Clock {
                now_us: 1.1 * f64::from(index) * T,
                interval_us: T,
                half: 4,
                budget: work.limit,
                applied: work.limit,
                opening: 40.0 * T,
                last_sent: 0,
            };
            let stay_us = (1.5 + 0.1 * f64::from(index)) * T;
            let bytes = part * work.limit.min(40.0 * T);
            let done = Done {
                at_us: c.now_us,
                bytes,
                time_us: bytes / 40.0,
            };
            work.finished(&c, done, c.now_us - stay_us, stay_us);
        }
        (work.cap, work.slow)
    }

    /// The cost after 60 frames of these runs, each its bytes and the pause before it. They leave at
    /// 1.25 of the known speed, and the last byte comes `late_us` later than their way out says.
    fn cost_after(runs: &[(f64, f64)], late_us: fn(u64) -> f64) -> f64 {
        let cfg = Config {
            interval_us: 1e6 / 240.0,
            upper: 1e6,
            opening: 1e6,
            stamp_error_us: 380.0,
            ..config()
        };
        let mut host = Host::new(None).join(ID, cfg, 0.0);
        host.sessions[0].start_at(0.0, KNOWN_COST);
        let pace = PROBING / KNOWN_COST;
        for index in 1..=60 {
            let mut at_us = index as f64 * 1e6 / 240.0;
            let first_us = at_us + PACKET / pace;
            let runs = runs.iter().map(|&(bytes, pause_us)| {
                let start_us = at_us + pause_us;
                at_us = start_us + bytes / pace;
                Run {
                    start_us,
                    bytes,
                    pace,
                }
            });
            let mut sent = settled(0.004).0.sessions[0].flight[0].sent.clone();
            (sent.index, sent.runs) = (index, runs.collect());
            sent.packets = (sent.bytes() / PACKET) as u32;
            let report = Report {
                index,
                first_us: Some(first_us),
                last_us: at_us + late_us(index),
                after_first: sent.bytes() - PACKET,
                gap_us: 0.0,
                packets: sent.packets,
                last_quarter: None,
            };
            host = step(host, ID, at_us, Fact::Sent(&sent)).0;
            host = step(host, ID, at_us + 1e3, Fact::Report(&report)).0;
        }
        host.sessions[0].cost.unwrap()
    }

    const KNOWN_COST: f64 = 0.0028;

    /// The link stretches 720 KB by 400 us, about as much as the stamps err. Half of such frames
    /// read as stretched, and the others are no sign of a faster link.
    #[test]
    fn a_stretch_within_the_stamps_error_is_the_known_link() {
        let whole = [(720e3, 0.0)];
        let of_two = |index| if index % 2 == 0 { 360.0 } else { 400.0 };
        assert!(near(cost_after(&whole, of_two), KNOWN_COST));
        assert!(cost_after(&whole, |_| 50.0) < 0.9 * KNOWN_COST);
        // The link catches up in the pause, and too little comes after it to tell.
        let tail = [(720e3, 0.0), (6e3, 1e3)];
        assert_eq!(cost_after(&tail, |_| 0.0), KNOWN_COST);
    }

    #[test]
    fn the_host_is_late_where_most_frames_wait() {
        for (one_in, late) in [(1, true), (2, false), (8, false)] {
            let mut host = settled(0.004).0;
            let mut why = Why::Bound;
            for index in 240..360 {
                let now_us = index as f64 * T;
                let mut sent = host.sessions[0].flight.back().unwrap().sent.clone();
                (sent.index, sent.queued) = (index, index % one_in == 0);
                sent.runs[0].start_us = now_us;
                let (next, decision) = step(host, ID, now_us, Fact::Sent(&sent));
                (host, why) = (next, decision.unwrap().why);
                host.sessions[0].flight.back_mut().unwrap().reported = true;
            }
            assert_eq!(why == Why::HostLate, late, "one in {one_in}: {why:?}");
        }
    }

    #[test]
    fn a_backlog_of_tiny_frames_leaves_the_limit() {
        assert!(after_a_backlog(1.0).0 < 40.0 * T, "full frames are cut");
        assert_eq!(after_a_backlog(0.05), (f64::INFINITY, false), "tiny frames");
    }

    /// A stage that takes a little over an interval at every size. Three intervals of work wait in
    /// it at most, and then the host skips a tick now and then.
    #[test]
    fn a_full_stage_is_tried_again() {
        let mut work = Work::new(40.0 * T);
        let (mut ready_us, mut out_us) = (0.0, 0.0);
        let (mut tries, mut before) = (vec![], false);
        for _ in 0..60 * 90 {
            ready_us += T;
            let skips = out_us - ready_us > 3.0 * T;
            ready_us += if skips { T } else { 0.0 };
            out_us = 1.05 * T + ready_us.max(out_us);
            let c = Clock {
                now_us: out_us,
                interval_us: T,
                half: 4,
                budget: work.limit,
                applied: work.limit,
                opening: 40.0 * T,
                last_sent: 0,
            };
            let done = Done {
                at_us: out_us,
                bytes: work.limit.min(40.0 * T),
                time_us: 1.05 * T,
            };
            work.finished(&c, done, ready_us, out_us - ready_us);
            // A try is two sizes, one trial after the other.
            let on_trial = work.trial.is_some();
            if on_trial && !before {
                tries.push(out_us);
            }
            before = on_trial;
            let restored = work.slow && work.cap == f64::INFINITY;
            assert!(tries.is_empty() || on_trial || restored);
        }
        let waits: Vec<f64> = tries.windows(2).map(|t| (t[1] - t[0]) / RETRY_US).collect();
        assert_eq!(waits.len(), 3, "{waits:?}");
        let doubles = waits.iter().zip([1.0, 2.0, 4.0]);
        assert!(
            doubles.into_iter().all(|(w, n)| (n..n + 0.5).contains(w)),
            "{waits:?}"
        );
    }

    /// A stage that takes 1.4 intervals at every size. Frames come every interval for 0.6 s and
    /// every second interval for as long, so frames wait in the first part and none in the second.
    #[test]
    fn a_backlog_that_comes_and_goes_is_tried_rarely() {
        let mut work = Work::new(40.0 * T);
        let (mut ready_us, mut out_us) = (0.0, 0.0);
        let (mut tries, mut before) = (vec![], false);
        while ready_us < 90e6 {
            let apart = if ready_us % 1.2e6 < 0.6e6 { 1.0 } else { 2.0 };
            ready_us += apart * T;
            let skips = out_us - ready_us > 3.0 * T;
            ready_us += if skips { T } else { 0.0 };
            out_us = 1.4 * T + ready_us.max(out_us);
            let c = Clock {
                now_us: out_us,
                interval_us: T,
                half: 4,
                budget: work.limit,
                applied: work.limit,
                opening: 40.0 * T,
                last_sent: 0,
            };
            let done = Done {
                at_us: out_us,
                bytes: work.limit.min(40.0 * T),
                time_us: 1.4 * T,
            };
            work.finished(&c, done, ready_us, out_us - ready_us);
            let on_trial = work.trial.is_some();
            if on_trial && !before {
                tries.push((out_us / 1e6).round());
            }
            before = on_trial;
        }
        // Three tries say that the size is not the cause. The next wait 10, 20 and 40 s.
        assert_eq!(tries.len(), 6, "{tries:?}");
        assert_eq!((work.cap, work.slow), (f64::INFINITY, true));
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
                encoder_rate: None,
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

    /// A session settled on 100 Mbit/s, or at the mode's top.
    fn settled(cost: f64) -> (Host, Decision) {
        let host = Host::new(None).join(ID, config(), 0.0);
        now(drive(host, 1..240, cost, 0))
    }

    /// A session whose decoder has a cap that takes no step up.
    fn capped() -> (Host, Decision) {
        let (mut host, _) = settled(0.004);
        let work = &mut host.sessions[0].decoder;
        (work.cap, work.hold_end_us) = (10.0 * T, f64::INFINITY);
        now(drive(host, 240..241, 0.004, 0))
    }

    /// The cost after a silence over the one before it. Frames of four packets waited it out, and
    /// come with `first` of them in the first read and the others at `cost` a byte.
    fn after_a_silence(first: f64, cost: f64) -> f64 {
        let (mut host, before) = settled(0.08);
        let known = before.cost.unwrap();
        let mut sent = host.sessions[0].flight.back().unwrap().sent.clone();
        let mut at_us = sent.end_us();
        for index in 240..247 {
            at_us += T;
            let run = Run {
                start_us: at_us,
                bytes: 4.0 * PACKET,
                pace: 1.0 / known,
            };
            (sent.index, sent.packets, sent.runs) = (index, 4, vec![run]);
            host = step(host, ID, sent.end_us(), Fact::Sent(&sent)).0;
        }
        let cut = host.sessions[0].cost.unwrap();
        assert!(cut > 1.5 * known, "{cut} after the silence");
        at_us = sent.end_us();
        for index in 240..244 {
            let after_first = (4.0 - first) * PACKET;
            let report = Report {
                index,
                first_us: Some(at_us),
                last_us: at_us + after_first * cost,
                after_first,
                gap_us: 0.0,
                packets: 4,
                last_quarter: Some(1),
            };
            at_us = report.last_us;
            host = step(host, ID, at_us, Fact::Report(&report)).0;
        }
        host.sessions[0].cost.unwrap() / known
    }

    #[test]
    fn a_silences_cut_stays_only_when_frames_read_slower() {
        let in_one_read = after_a_silence(4.0, 0.0);
        assert!(near(in_one_read, 1.0), "{in_one_read}");
        let slower = after_a_silence(1.0, 0.24);
        assert!(slower > 1.5, "{slower}");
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
        let (host, before) = capped();
        assert_eq!(before.stage, Stage::Decoder);
        assert!(before.budget > 2.0 * config().opening, "{before:?}");
        let (host, after) = now(host.reformat(ID, true));
        assert_eq!(after.budget, config().opening);
        assert!(near(after.cost.unwrap(), before.cost.unwrap()));
        let work = &host.sessions[0].decoder;
        assert!(work.cap.is_infinite() && work.recent.is_empty());
        let (_, again) = now(drive(host, 241..480, 0.004, 0));
        assert!(again.budget > before.budget, "{before:?} {again:?}");
    }

    #[test]
    fn a_new_mode_keeps_the_stages_sizes() {
        let (host, before) = capped();
        assert_eq!(before.stage, Stage::Decoder);
        let (mut host, after) = now(host.reformat(ID, false));
        assert_eq!((after.stage, after.budget), (before.stage, before.budget));
        let work = &host.sessions[0].decoder;
        assert!(work.cap.is_finite() && work.recent.is_empty());
        for from in 241..300 {
            let (next, later) = now(drive(host, from..from + 1, 0.004, 0));
            host = next;
            assert!(near(later.budget, before.budget), "{before:?} {later:?}");
        }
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

    /// Without picture times each hand-in finishes a frame, and one that did not wait says no time.
    /// The first picture turns the decoder's own times on.
    #[test]
    fn picture_times_begin_with_the_first_picture() {
        let host = Host::new(None).join(ID, config(), 0.0);
        let (host, without) = now(drive(host, 1..240, 0.004, u64::MAX));
        assert!(!host.sessions[0].pictures);
        assert_eq!(without.stage, Stage::Mode);
        let (host, with) = now(drive(host, 240..480, 0.004, 300));
        assert!(host.sessions[0].pictures);
        assert_eq!(with.budget, without.budget);
        let times = &host.sessions[0].decoder.recent;
        assert!(times.iter().any(|f| f.time_us > 0.0));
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
                            encoder_rate: maybe(rng, 0.0).map(|_| number(rng, 100.0)),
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
