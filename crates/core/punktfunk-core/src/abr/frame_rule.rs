//! The host's Automatic bitrate as one pure function: [`step`] takes the state and one new fact
//! and returns the new state with a decision.
//!
//! Every stage a frame passes takes a floor plus a growth with the frame's size, and only the
//! growth can limit the size. The link has one estimate, the cost of a byte. A late report says
//! nothing. Nothing in here reads a clock: a time is a caller's stamp in microseconds, a size is
//! bytes on the wire, a cost is microseconds per byte. The client's stamps and the host's need no
//! common zero.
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

/// What a session states once, when it joins.
#[derive(Clone, Debug)]
pub struct Config {
    /// Sessions with one address share a path.
    pub address: u32,
    pub interval_us: f64,
    /// The mode's upper bound, bytes per frame.
    pub upper: f64,
    /// Bytes per frame of the opening rate, for a path the train cannot read.
    pub opening: f64,
    pub stamp_error_us: f64,
    /// Bytes per frame of a fixed rate. `None` is Automatic.
    pub fixed: Option<f64>,
    /// The slower known wired port on the way, bytes per microsecond.
    pub port: Option<f64>,
    /// The client reports when a picture is out. Without that a hand-in ends the decoder's work.
    pub pictures: bool,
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
    /// The frame was ready and waited behind an earlier one.
    pub queued: bool,
    pub encode_wait_us: f64,
    pub encode_us: Option<f64>,
}

impl Sent {
    pub fn bytes(&self) -> f64 {
        self.runs.iter().map(|r| r.bytes).sum()
    }

    fn end_us(&self) -> f64 {
        self.runs.last().map_or(0.0, Run::end_us)
    }

    /// Of the bytes from `offset` on: the time the socket was fed with them, and the time from the
    /// first of them to the last with the pauses between runs.
    fn hand_off(&self, mut offset: f64) -> (f64, f64) {
        let mut fed = 0.0;
        let mut from = None;
        for run in &self.runs {
            let skipped = offset.min(run.bytes);
            offset -= skipped;
            if skipped < run.bytes {
                fed += (run.bytes - skipped) / run.pace;
                from.get_or_insert(run.start_us + skipped / run.pace);
            }
        }
        (fed, from.map_or(0.0, |from| self.end_us() - from))
    }
}

/// What the client says about one frame's arrival. The client's clock.
#[derive(Clone, Debug)]
pub struct Report {
    pub index: u64,
    /// `None` when no packet of the frame arrived.
    pub first_us: Option<f64>,
    pub last_us: f64,
    pub after_first: f64,
    /// The longest time between two reads of the frame.
    pub gap_us: f64,
    pub packets: u32,
    pub last_quarter: u32,
}

/// A complete frame goes into the decoder. The client's clock.
#[derive(Clone, Debug)]
pub struct HandIn {
    pub index: u64,
    pub complete_us: f64,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Link,
    Encoder,
    Decoder,
    Mode,
    /// A fixed rate that every stage carries.
    Fixed,
}

/// The fact the visible line shows.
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

#[derive(Clone, Debug)]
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
    /// The level that caused the last cut, the last frame sent before it, and later frames seen.
    cut: Option<(f64, u64, usize)>,
}

impl Behind {
    fn push(&mut self, half: usize, index: u64, delay_us: f64) {
        self.delays.push_back(delay_us);
        if self.delays.len() > 2 * half {
            self.delays.pop_front();
        }
        if let Some((_, before, seen)) = &mut self.cut {
            *seen += usize::from(index > *before);
            if *seen >= half {
                self.cut = None;
            }
        }
    }

    /// The level a rise is measured from: the last cut's until its effect shows.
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

/// An encoder or a decoder: the size it carries, from a line through small and big frames.
#[derive(Clone, Debug)]
struct Work {
    /// Size and time, smallest first.
    small: Vec<(f64, f64)>,
    /// Stamp, size and time of the finished frames.
    recent: VecDeque<(f64, f64, Option<f64>)>,
    waits: Behind,
    /// The size the last line allows.
    line: Option<f64>,
    limit: f64,
    /// Slower than the refresh at any size.
    slow: bool,
}

impl Work {
    fn new(opening: f64) -> Self {
        Self {
            small: Vec::new(),
            recent: VecDeque::new(),
            waits: Behind::default(),
            line: None,
            limit: opening,
            slow: false,
        }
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
        let big = self.recent.iter().filter(|f| f.1 >= 0.5 * budget);
        let big = median(big.filter_map(|f| Some((f.1, f.2?))).collect())?;
        if big.0 < LINE_SPREAD * small.0 {
            return None;
        }
        let slope = (big.1 - small.1) / (big.0 - small.0);
        Some((slope, small.1 - slope * small.0))
    }

    /// A frame left the stage. Only finished frames let the limit grow, so a backlog stops it.
    fn finished(&mut self, c: &Clock, bytes: f64, time_us: Option<f64>) {
        if let Some(time) = time_us {
            let at = self.small.partition_point(|f| f.0 <= bytes);
            self.small.insert(at, (bytes, time));
            self.small.truncate(SMALL_FRAMES);
        }
        self.recent.push_back((c.now_us, bytes, time_us));
        c.trim(&mut self.recent, |f| f.0);

        if let Some((slope, floor)) = self.fit(c.budget) {
            let room = STAGE_SHARE * c.interval_us - floor;
            self.slow = room <= 0.0;
            self.line = Some(if self.slow || slope <= 0.0 {
                f64::INFINITY
            } else {
                room.min(GROWTH_SHARE * c.interval_us) / slope
            });
        }
        let growth = self.line.map_or(STAGE_OPENING, |_| STAGE_RAISE);
        let grown = self.limit * growth.powf(0.5 / c.half as f64);
        self.limit = match self.line {
            _ if self.slow => f64::INFINITY,
            Some(line) => grown.min(line),
            None => grown,
        };
    }

    /// A frame waited this long for the stage.
    fn waited(&mut self, c: &Clock, index: u64, bytes: f64, wait_us: f64) {
        self.waits.push(c.half, index, wait_us);
        let Some((level, _)) = self.waits.rise(c).filter(|_| !self.slow) else {
            return;
        };
        let size = percentile(self.recent.iter().map(|f| f.1), 0.5).unwrap_or(bytes);
        let time = percentile(self.recent.iter().filter_map(|f| f.2), 0.5);
        let part = time.map_or(STAGE_BLIND_CUT, |time| STAGE_SHARE * c.interval_us / time);
        self.limit = self.limit.min(size * part);
        self.waits.cut = Some((level, c.last_sent, 0));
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
        LINK_SHARE * self.cfg.interval_us / LEAST_BUDGET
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
        let half_us = c.half as f64 * c.interval_us;
        let factor = (LINK_SHARE * half_us / (half_us + rise_us)).max(CUT_LEAST);
        let cost = self.cost.unwrap_or(0.0).max(left_under / factor);
        let cost = cost.min(self.most_cost());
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
        if r.after_first <= 0.0 {
            return (sent.hand_off(0.0).0 / bytes, false);
        }
        let first_read = f64::from(r.packets) * PACKET - r.after_first;
        let (fed_us, span_us) = sent.hand_off(first_read);
        let excess = recv_us - span_us;
        // An access point that releases packets in groups moves the last read by up to one gap.
        let (last_run, gap_us) = match sent.runs.as_slice() {
            [_] => (r.after_first, r.gap_us),
            runs => (runs.last().map_or(bytes, |run| run.bytes), 0.0),
        };
        let stretched =
            r.after_first >= TIMED_PACKETS * PACKET && excess > self.cfg.stamp_error_us.max(gap_us);
        let queued = if stretched { excess / last_run } else { 0.0 };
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
        if self.report_delays.len() > 2 * c.half {
            self.report_delays.pop_front();
        }

        if r.index == TRAIN_INDEX {
            if self.cost.is_none() {
                let opening = LINK_SHARE * c.interval_us / self.cfg.opening;
                let cost = if stretched { sample } else { opening };
                self.start_at(now_us, cost.min(self.most_cost()));
            }
            return Some((sample, false, false));
        }

        let packets = (f.sent.bytes() / PACKET).ceil() as u32;
        let quarter = packets - packets * 3 / 4;
        let back = quarter.saturating_sub(r.last_quarter);
        let back_loss =
            back >= BACK_LOSS_PACKETS && f64::from(back) >= BACK_LOSS_PART * f64::from(quarter);
        if back_loss {
            let arrived = f64::from(r.packets) * PACKET;
            sample = sample.max(LINK_SHARE * c.interval_us / (BACK_LOSS_KEEP * arrived));
        }
        let measured = sample;
        if f.raises_only {
            sample = sample.max(self.cost.unwrap_or(sample));
        }
        self.seen.push_back(Seen {
            at_us: now_us,
            cost: sample.min(self.most_cost()),
            measured,
            packets,
            lost: packets - r.packets.min(packets),
            back_loss,
        });
        c.trim(&mut self.seen, |s| s.at_us);
        self.cost = percentile(self.seen.iter().map(|s| s.cost), COST_PERCENTILE);

        let overran = back_loss && self.seen.iter().filter(|s| s.back_loss).count() >= 2;
        if overran {
            self.trouble(now_us);
        } else if stretched && f.at_least_half {
            self.opening = false;
        }

        let mut late = None;
        if let Some(first_us) = r.first_us {
            let transit = first_us - f.sent.runs[0].start_us;
            self.lateness.push(c.half, r.index, transit - f.backlog_us);
            late = self.lateness.rise(&c);
        }
        if let Some((level_us, rise_us)) = late {
            self.cut(now_us, f.cost, level_us, rise_us);
        }
        Some((sample, overran || late.is_some(), late.is_some()))
    }

    /// `busy_until_us` is when the link has carried what every session of the path sent before.
    fn on_sent(&mut self, now_us: f64, sent: &Sent, busy_until_us: f64) {
        let bytes = sent.bytes();
        let start_us = sent.runs[0].start_us;
        let cost = self.cost.unwrap_or(0.0);
        let at_least_half = bytes >= 0.5 * self.budget;
        if sent.index != TRAIN_INDEX {
            let c = self.clock(now_us);
            self.encoder.finished(&c, bytes, sent.encode_us);
            self.encoder
                .waited(&c, sent.index, bytes, sent.encode_wait_us);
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
        self.decoder
            .waited(&c, h.index, bytes, h.hand_in_us - h.complete_us);
        if !self.cfg.pictures {
            self.decoder.finished(&c, bytes, None);
        }
    }

    fn on_picture(&mut self, now_us: f64, p: &Picture) {
        let free_us = std::mem::replace(&mut self.last_out_us, p.out_us);
        let Some(at) = self.in_flight(p.index) else {
            return;
        };
        let f = &self.flight[at];
        let time = f.hand_in_us.map(|h| p.out_us - h.max(free_us));
        self.decoder
            .finished(&self.clock(now_us), f.sent.bytes(), time);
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
            port,
            sessions: Vec::new(),
            together: Vec::new(),
        }
    }

    pub fn join(mut self, id: u32, cfg: Config, now_us: f64) -> Self {
        let window_us = WINDOW_US.max(WINDOW_FRAMES as f64 * cfg.interval_us);
        let target = cfg.fixed.unwrap_or(cfg.opening);
        let opening = cfg.opening;
        self.sessions.push(Session {
            id,
            cfg,
            joined_us: now_us,
            flight: VecDeque::new(),
            cost: None,
            seen: VecDeque::new(),
            lateness: Behind::default(),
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
            last_out_us: f64::NEG_INFINITY,
            budget: target,
            target,
        });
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
        budget = budget.max(LEAST_BUDGET);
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

        let lost: u32 = s.seen.iter().map(|x| x.lost).sum();
        let packets: u32 = s.seen.iter().map(|x| x.packets).sum();
        let window_us = s.window_us();
        let recent = |at_us: f64| now_us - at_us < window_us;
        let why = [
            (recent(s.silent_us), Why::NoReports),
            (s.too_slow(s.clock(now_us).half), Why::LinkTooSlow),
            (recent(s.queued_us), Why::HostLate),
            (recent(s.behind_us), Why::LinkBehind),
            (
                f64::from(lost) > LOSS_SHOWN * f64::from(packets),
                Why::LinkLoss,
            ),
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
        }
    }
}

/// One session's new fact in, the host's new state and that session's decision out. A caller
/// steps when a frame leaves, when a report arrives, and before it asks the encoder for a frame.
pub fn step(mut host: Host, id: u32, now_us: f64, fact: Fact<'_>) -> (Host, Option<Decision>) {
    let Some(at) = host.sessions.iter().position(|s| s.id == id) else {
        return (host, None);
    };
    let path = host.sessions.iter().filter(|s| host.one_path(s.id, id));
    let busy_until_us = path.map(|s| s.busy_until_us).fold(f64::MIN, f64::max);
    let s = &mut host.sessions[at];
    s.pass_time(now_us);
    let mut joined = None;
    match fact {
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
    let trouble = cut || joined.is_some_and(|j| j.1);
    let mut decision = host.decide(at, now_us, trouble, cut);
    decision.sample = joined.map(|j| j.0);
    (host, Some(decision))
}
