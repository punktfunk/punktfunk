//! Encode headroom: what the rate costs the host encoder inside its frame interval.
//!
//! An access unit's service time is what its frame takes of the encode loop: the input
//! copy, then the encoder's time on that frame alone. A full frame, one at least three
//! quarters of its byte allowance, shows what the live rate costs. The floor is the best
//! any window of frames has shown, and the idle cost the best of light frames, those under
//! half their allowance. From those [`EncodeHeadroom::tick`] answers how far a climb may
//! go and whether the host steps the rate down itself, [`EncodeHeadroom::switch_waits`]
//! whether the retrieve switch waits for the rate, [`EncodeHeadroom::sync_misses`]
//! whether sync retrieve loses frames, and [`EncodeHeadroom::sync_fits`] whether the
//! switch may go back to sync.
//!
//! Climbs stop where the slow end of full frames reaches the line: the frame interval
//! less a margin of a tenth, and at most half an interval over the floor, where the
//! client's own encode driver would take the rate back. The host steps down when the
//! median full frame is half a margin past the interval less that margin, and only once
//! that has lasted: a GPU hitch is over before a step could answer it, and the slow end
//! of a busy GPU is not the rate's. Between the two nothing moves, so a climb that ends
//! on the line is not undone by the next busy second. An encoder that misses either with
//! nothing to do gets its idle cost plus half the margin, or it would be held where it
//! started. Only light frames show that cost: the floor of a session that opened past
//! its encoder's knee is not it. No clock of its own and no I/O: the host and the
//! simulator run the same code.

use super::budget::MIN_BITRATE_KBPS;
use std::time::{Duration, Instant};

/// Full frames kept, the newest at the live rate, and light frames kept.
const FULL: usize = 64;
/// Frames of any size kept: what sync retrieve would have to fit.
const ALL: usize = 128;
/// Full frames at the live rate before they say anything.
const EVIDENCE: usize = 16;
/// The margin is the interval over this. A GPU that something else uses for a few seconds
/// adds a quarter to a third of a millisecond to the median full frame: half a margin at
/// 175 and 200 Hz, where it was measured.
const MARGIN_DIV: u32 = 10;
/// An encoder's first frames after it opens are bring-up, not its cost.
const WARMUP: Duration = Duration::from_secs(2);
/// Full frames older than this say nothing of the GPU now. A client asks on a window the
/// stream filled, [`super::sample::WINDOW`] long.
const FRESH: Duration = Duration::from_secs(2);
/// A step down with no full frame after it for this long is left as it is.
const TRIAL: Duration = Duration::from_secs(2);
/// A step down is judged on the full frames of this long, and on no fewer than
/// [`EVIDENCE`]: the median of a few frames moves more by chance than a step buys.
const JUDGE_AFTER: Duration = Duration::from_millis(250);
/// The median full frame stays half a margin past the line this long before a step
/// down. A GPU hitch shorter than this is over before a step could answer it.
const OVER_FOR: Duration = Duration::from_millis(500);
/// A full frame this recent says the stream still fills its frames.
const RECENT: Duration = Duration::from_millis(250);
/// A climb under the live rate over this is refused.
const MIN_STEP_DIV: u32 = 32;
/// A step down that bought nothing bars the next for this long, doubling to [`BAR_MAX`]: a
/// GPU that is busy every few seconds does not cost a step each time.
const BAR_MIN: Duration = Duration::from_secs(30);
const BAR_MAX: Duration = Duration::from_secs(8 * 60);
/// A step down that stayed holds the rate this long: no climb is granted. A client that
/// asks for its old rate again takes two equal answers as a cap, and tries that cap after
/// [`super::cap::CAP_REPROBE_WINDOWS_MIN`] windows, 12 s: the hold is over by then.
const HOLD: Duration = Duration::from_secs(10);

/// The newest `N` service times, µs.
struct Ring<const N: usize> {
    us: [u32; N],
    len: usize,
    at: usize,
}

impl<const N: usize> Ring<N> {
    fn new() -> Self {
        Ring {
            us: [0; N],
            len: 0,
            at: 0,
        }
    }

    fn push(&mut self, us: u32) {
        self.us[self.at] = us;
        self.at = (self.at + 1) % N;
        self.len = (self.len + 1).min(N);
    }

    fn clear(&mut self) {
        (self.len, self.at) = (0, 0);
    }

    /// The median and the slow end, the 90th percentile. `None` when empty.
    fn pair(&self) -> Option<(u32, u32)> {
        let mut v = self.us;
        let s = &mut v[..self.len];
        s.sort_unstable();
        let last = s.len().checked_sub(1)?;
        Some((s[last / 2], s[last * 9 / 10]))
    }
}

/// A step down, waiting for the encoder's answer.
#[derive(Clone, Copy)]
struct Trial {
    from_kbps: u32,
    /// The median of full frames before the step.
    before_us: u32,
    /// How far that median has to fall for the step to stay.
    need_us: u32,
    at: Instant,
}

/// The steeper of two costs per unit of rate, each µs over kbit/s.
fn steeper(a: (u32, u32), b: Option<(u32, u32)>) -> (u32, u32) {
    match b {
        Some(b) if u64::from(b.0) * u64::from(a.1) > u64::from(a.0) * u64::from(b.1) => b,
        _ => a,
    }
}

/// Why a climb is held: the ack reason the host sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// Full frames at the live rate leave no room, or too few of them have come since the
    /// rate moved to say: an encoder limit.
    Tight,
    /// Nothing says a higher rate fits, and nothing says the rate is what is short: the
    /// stream has not used the rate it has, or the GPU is busy at any rate.
    Unproven,
}

/// Where the encoder stands. For the log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// Nothing measured yet, or an encoder never held.
    Open,
    NoEvidence,
    Room,
    Tight,
    Over,
    /// A step down is being judged.
    Trial,
    /// A step down bought nothing and went back.
    Restored,
    /// Over, and a step that went back showed the rate is not what is short: the GPU is
    /// busy. A climb back to the rate that step came from is granted.
    Busy,
}

/// One tick's answer.
#[derive(Clone, Copy, Debug)]
pub struct Outcome {
    /// The most a climb may be granted. `u32::MAX` is no bound; the live rate is a refusal.
    pub limit_kbps: u32,
    pub held: Held,
    /// A rate to move the encoder to now, then [`EncodeHeadroom::note_rate`] with `own`.
    pub step_kbps: Option<u32>,
    pub zone: Zone,
    /// Median and slow end of full frames at the live rate, µs, when they are evidence.
    pub full_us: Option<(u32, u32)>,
    /// The lowest slow end light frames have shown, µs.
    pub idle_us: Option<u32>,
    pub floor_us: Option<u32>,
    pub line_us: u32,
}

/// The headroom of one open encoder.
pub struct EncodeHeadroom {
    interval_us: u32,
    opened: Instant,
    /// The host may step this session's rate down: an Automatic rate, taken in place.
    cuts: bool,
    live_kbps: u32,
    /// Bytes the encoder's rate control gives one frame at the live rate.
    allowance: u32,
    full: Ring<FULL>,
    /// When the newest full frame left the encoder, at any rate.
    full_at: Option<Instant>,
    all: Ring<ALL>,
    all_at: Option<Instant>,
    light: Ring<FULL>,
    /// The lowest median and the lowest slow end of any window of frames: what a rate's
    /// cost is measured from.
    floor: Option<(u32, u32)>,
    /// The lowest slow end light frames have shown: the cost with nothing to do. `None`
    /// until half a ring of them, and for good on a stream that fills every frame.
    idle: Option<u32>,
    /// The session's first encoder. Its warm-up holds no climb: nothing is measured yet.
    first: bool,
    /// The slow end of all frames is under half the interval: no climb is held. It
    /// outlives a reopen until the next encoder has shown its own frames.
    roomy: bool,
    /// The rate a step that bought nothing went back to: no dearer than a lower one.
    flat_to: Option<u32>,
    /// A rate before this one and the median of its full frames: the local slope.
    prev: Option<(u32, u32)>,
    /// A granted climb whose rate has not filled a ring of full frames yet.
    in_flight: bool,
    /// Full frames have judged a rate, or a climb was granted: the first ask is spent.
    judged: bool,
    /// A frame that is not a keyframe has left an encoder of this session. Until one has,
    /// no frame can be a full one, and no climb is held for want of them.
    non_key: bool,
    trial: Option<Trial>,
    /// No step down before this, unless a granted climb landed over.
    barred: Option<Instant>,
    /// How long the next bar is.
    bar: Duration,
    /// When the last step down that stayed was judged.
    kept_at: Option<Instant>,
    /// The median and the slow end of all frames, as the last tick read them.
    last: Option<(u32, u32)>,
    /// Since when the median full frame has been half a margin past the line, full frames
    /// still coming.
    over_since: Option<Instant>,
}

impl EncodeHeadroom {
    pub fn new(interval: Duration, cuts: bool, now: Instant) -> Self {
        EncodeHeadroom {
            interval_us: interval.as_micros().min(u128::from(u32::MAX)) as u32,
            opened: now,
            cuts,
            live_kbps: 0,
            allowance: 0,
            full: Ring::new(),
            full_at: None,
            all: Ring::new(),
            all_at: None,
            light: Ring::new(),
            floor: None,
            idle: None,
            first: true,
            roomy: false,
            flat_to: None,
            prev: None,
            in_flight: false,
            judged: false,
            non_key: false,
            trial: None,
            barred: None,
            bar: BAR_MIN,
            kept_at: None,
            last: None,
            over_since: None,
        }
    }

    /// Another encoder took over, in this mode or another: what the last one showed is
    /// gone. The rate stays, and so does the first ask once it is spent.
    pub fn reopen(&mut self, interval: Duration, cuts: bool, now: Instant) {
        let next = EncodeHeadroom {
            live_kbps: self.live_kbps,
            allowance: self.allowance,
            judged: self.judged || self.in_flight,
            non_key: self.non_key,
            first: false,
            roomy: self.roomy,
            ..Self::new(interval, cuts, now)
        };
        *self = next;
    }

    /// The encoder takes no rate in place after all: the host steps nothing.
    pub fn no_cuts(&mut self) {
        (self.cuts, self.trial) = (false, None);
    }

    fn margin(&self) -> u32 {
        self.interval_us / MARGIN_DIV
    }

    /// The encoder runs `kbps` now, with `allowance` bytes a frame. `own` is a step
    /// [`Self::tick`] asked for; any other change ends a step being judged. Full frames at
    /// the old rate say nothing of this one, but their median gives the local slope. A
    /// climb the host granted is in flight until full frames judge it. The same rate with
    /// another allowance is the FEC share moving, and keeps its evidence.
    pub fn note_rate(&mut self, kbps: u32, allowance: u32, own: bool) {
        self.allowance = allowance;
        if kbps == self.live_kbps {
            return;
        }
        if own {
            self.in_flight = false;
        } else {
            self.trial = None;
            // A climb back to a rate shown to be no dearer is not one to judge.
            let back = self.flat_to.is_some_and(|flat| kbps <= flat);
            self.in_flight = self.live_kbps != 0 && kbps > self.live_kbps && !back;
            self.judged |= self.in_flight;
        }
        if let Some((p50, _)) = self.full.pair().filter(|_| self.full.len >= EVIDENCE) {
            self.prev = Some((self.live_kbps, p50));
        }
        self.live_kbps = kbps;
        self.full.clear();
    }

    /// One access unit left the encoder after `service_us` of its time. A repeat of the last
    /// picture is not passed in: it costs less than any frame. Bring-up frames and keyframes
    /// are neither what a rate costs nor the best the encoder does. An encoder that makes
    /// keyframes alone, as PyroWave does, so never shows a full frame.
    pub fn note_au(&mut self, bytes: u32, service_us: u32, keyframe: bool, now: Instant) {
        self.all.push(service_us);
        self.all_at = Some(now);
        self.non_key |= !keyframe;
        if keyframe || self.allowance == 0 || now.duration_since(self.opened) < WARMUP {
            return;
        }
        let (bytes, allowance) = (u64::from(bytes), u64::from(self.allowance));
        if bytes * 4 >= allowance * 3 {
            self.full.push(service_us);
            self.full_at = Some(now);
        } else if bytes * 2 < allowance {
            self.light.push(service_us);
        }
    }

    /// Read the frames so far. Once a tick, after its access units.
    ///
    /// A climb may spend the room between the slow end of full frames and the line, at the
    /// steeper of two costs per unit of rate: twice the average so far, which covers a
    /// curve that bends upward, and the slope between this rate and the one before. A
    /// median full frame half a margin past the line for [`OVER_FOR`] steps the rate down
    /// to the line, and at most by half; a climb the host granted is stepped back at
    /// once. The step stays if that median fell by half of what the step should buy. One
    /// more step then takes the rest of the way at the slope the first measured, and no
    /// climb is granted for [`HOLD`]. Otherwise the rate goes back and the next step is
    /// barred: the GPU is busy, and the rate is not the lever. A step that could not buy
    /// half a margin is not taken, and bars the next as well.
    ///
    /// A step is sized from the idle cost light frames showed. A stream that fills every
    /// frame shows none: its step is sized by the slope between this rate and the one
    /// before, and from nothing when no rate before this one was measured.
    pub fn tick(&mut self, now: Instant) -> Outcome {
        let (live, m) = (self.live_kbps, self.margin());
        let top = self.interval_us.saturating_sub(m);
        let mut out = Outcome {
            limit_kbps: u32::MAX,
            held: Held::Unproven,
            step_kbps: None,
            zone: Zone::Open,
            full_us: None,
            idle_us: self.idle,
            floor_us: self.floor.map(|f| f.0),
            line_us: top,
        };
        self.last = None;
        // Nothing judges the first ask of a session, any ask while its first encoder warms
        // up, or an encoder that makes keyframes alone. An encoder that needs under half
        // its interval is never held.
        let warming = self.first && now.duration_since(self.opened) < WARMUP;
        let pass = live == 0 || !self.judged || warming || !self.non_key;
        // A hold on a stream that filled a frame within `FRESH` is a limit: full frames
        // judge the rate within a window, and a client asks again after one. A stream that
        // filled none has not used its rate: unproven.
        let fresh = self.full_at.is_some_and(|t| now.duration_since(t) <= FRESH);
        let hold = |out: &mut Outcome| {
            out.held = if fresh { Held::Tight } else { Held::Unproven };
            (out.limit_kbps, out.zone) = (live, Zone::NoEvidence);
        };
        let since = self.over_since.take();
        let Some((a50, a90)) = self.all.pair() else {
            if !(pass || self.roomy) {
                hold(&mut out);
            }
            return out;
        };
        self.last = Some((a50, a90));
        if self.all.len >= EVIDENCE {
            self.roomy = u64::from(a90) * 2 <= u64::from(self.interval_us);
        }
        let free = pass || self.roomy;
        if self.all.len >= ALL / 2 {
            let (f50, f90) = self.floor.unwrap_or((a50, a90));
            self.floor = Some((f50.min(a50), f90.min(a90)));
        }
        if let Some((_, l90)) = self.light.pair().filter(|_| self.light.len >= FULL / 2) {
            self.idle = Some(self.idle.map_or(l90, |i| i.min(l90)));
        }
        let Some((floor50, _)) = self.floor else {
            if !free {
                hold(&mut out);
            }
            return out;
        };
        // With no light frame to say otherwise, the encoder is taken to fit its interval
        // when it has nothing to do: a step down is tried, and goes back if it is wrong.
        let idle_line = self.idle.map_or(0, |i| i + m / 2);
        let over_line = top.max(idle_line);
        let line = top.min(floor50 + self.interval_us / 2 - m).max(idle_line);
        (out.floor_us, out.idle_us, out.line_us) = (Some(floor50), self.idle, line);
        let full = self
            .full
            .pair()
            .filter(|_| fresh && self.full.len >= EVIDENCE);
        out.full_us = full;
        // A step that stayed and left full frames over is followed by one more at once.
        let mut again = false;
        if let Some(t) = self.trial {
            let age = now.duration_since(t.at);
            match full.filter(|_| age >= JUDGE_AFTER) {
                Some((p50, _)) => {
                    self.trial = None;
                    if t.before_us.saturating_sub(p50) < t.need_us {
                        self.barred = Some(now + self.bar);
                        self.bar = (self.bar * 2).min(BAR_MAX);
                        let flat = self.flat_to.map_or(t.from_kbps, |f| f.max(t.from_kbps));
                        self.flat_to = Some(flat);
                        out.limit_kbps = live;
                        (out.step_kbps, out.zone) = (Some(t.from_kbps), Zone::Restored);
                        return out;
                    }
                    (self.bar, self.barred, self.flat_to) = (BAR_MIN, None, None);
                    (self.kept_at, again) = (Some(now), true);
                }
                None if age >= TRIAL => self.trial = None,
                None => {
                    (out.limit_kbps, out.held, out.zone) = (live, Held::Tight, Zone::Trial);
                    return out;
                }
            }
        }
        let Some((p50, p90)) = full else {
            if !free {
                hold(&mut out);
            }
            return out;
        };
        let climbed = self.in_flight;
        self.judged = true;
        self.in_flight &= self.full.len < FULL;
        out.held = Held::Tight;
        let cost = p50.saturating_sub(floor50);
        let local = self.prev.and_then(|(kbps, us)| {
            let (dk, du) = if live > kbps {
                (live - kbps, p50.checked_sub(us)?)
            } else {
                (kbps - live, us.checked_sub(p50)?)
            };
            (dk > 0 && du > 0).then_some((du, dk))
        });
        // The median asks for a step, with half the margin spent. A busy GPU stretches the
        // slow end at any rate, and the loop makes a slow frame up while the median fits.
        // A step that stayed is followed down to the line itself.
        let coming = self
            .full_at
            .is_some_and(|t| now.duration_since(t) <= RECENT);
        let spent = if again { 0 } else { m / 2 };
        if p50 > over_line + spent && coming {
            (out.limit_kbps, out.zone) = (live, Zone::Over);
            let since = *self.over_since.insert(since.unwrap_or(now));
            let barred = self.barred.is_some_and(|t| now < t) && !climbed;
            if barred {
                (out.held, out.zone) = (Held::Unproven, Zone::Busy);
                out.limit_kbps = live.max(self.flat_to.unwrap_or(0));
            }
            let lasted = climbed || again || now.duration_since(since) >= OVER_FOR;
            if self.cuts && !barred && lasted && live > MIN_BITRATE_KBPS {
                // What the rate costs, µs over kbit/s. The average over the idle cost is the
                // shallower on a curve that bends upward: its step is large enough to judge.
                // A step that stayed measured the slope here itself.
                let (us, per) = match (again, self.idle, local) {
                    (true, _, Some(slope)) | (false, None, Some(slope)) => slope,
                    (_, Some(idle), _) => (p50.saturating_sub(idle).max(1), live),
                    _ => (p50, live),
                };
                let (us, per) = (u64::from(us), u64::from(per));
                let shed = u64::from(p50 - over_line);
                let drop = (shed * per / us).min(u64::from(live / 2));
                let buys = drop * us / per;
                let to = (live - drop as u32).max(MIN_BITRATE_KBPS);
                if again {
                    // The rate is the lever: the rest of the way is taken, not tried.
                    if drop >= u64::from(live / MIN_STEP_DIV) {
                        out.step_kbps = Some(to);
                    }
                } else if buys * 2 >= u64::from(m) {
                    self.trial = Some(Trial {
                        from_kbps: live,
                        before_us: p50,
                        need_us: (buys / 2) as u32,
                        at: now,
                    });
                    out.step_kbps = Some(to);
                } else if self.barred.is_none_or(|t| now >= t) {
                    // Half the rate buys under half a margin: the retrieve switch answers.
                    self.barred = Some(now + self.bar);
                    self.bar = (self.bar * 2).min(BAR_MAX);
                }
            }
            return out;
        }
        let room = u64::from(line.saturating_sub(p90));
        // Near the line a slope read off one rate, or off two close ones, is noise: there
        // doubling the rate is taken to cost a margin at the least.
        let least = if self.roomy { 0 } else { m };
        let (us, kbps) = steeper((cost.saturating_mul(2).max(least), live), local);
        let up = match us {
            0 => u64::MAX,
            _ => room * u64::from(kbps) / u64::from(us),
        };
        let held = self.kept_at.is_some_and(|at| now.duration_since(at) < HOLD);
        if held || up < u64::from(live / MIN_STEP_DIV) {
            (out.limit_kbps, out.zone) = (live, Zone::Tight);
        } else {
            out.limit_kbps = u64::from(live).saturating_add(up).min(u64::from(u32::MAX)) as u32;
            out.zone = Zone::Room;
        }
        out
    }

    /// Whether lost frames wait before the retrieve switch. Only where the host may step
    /// the rate down, and not at the lowest rate. There they wait while the encoder warms
    /// up, and while the rate may answer them: full frames keep coming, and a step down is
    /// being judged, or is due, or the frames are still adding up to evidence. Lost frames
    /// that are not full ones are not the rate's.
    pub fn switch_waits(&self, now: Instant) -> bool {
        if !self.cuts || self.live_kbps <= MIN_BITRATE_KBPS {
            return false;
        }
        if now.duration_since(self.opened) < WARMUP {
            return true;
        }
        let coming = self
            .full_at
            .is_some_and(|t| now.duration_since(t) <= RECENT);
        let barred = self.barred.is_some_and(|t| now < t) && !self.in_flight;
        let due = self.over_since.is_some() || self.full.len < EVIDENCE;
        coming && (self.trial.is_some() || (due && !barred))
    }

    /// Whether sync retrieve fits: the slow end of all frames is a margin under the
    /// interval. `None` without a full window of frames measured in the last second.
    pub fn sync_fits(&self, now: Instant) -> Option<bool> {
        self.window(now)
            .map(|(_, a90)| a90 + self.margin() <= self.interval_us)
    }

    /// Whether sync retrieve loses most frames: the median of all frames is over `period`,
    /// the time from one frame of the source to the next, so the encoder is still on a
    /// frame when the next comes. `false` without a full window of frames measured in the
    /// last second.
    pub fn sync_misses(&self, now: Instant, period: Duration) -> bool {
        self.window(now)
            .is_some_and(|(a50, _)| u128::from(a50) > period.as_micros())
    }

    /// The median and the slow end of a full window of frames, the newest of them measured
    /// in the last second.
    fn window(&self, now: Instant) -> Option<(u32, u32)> {
        let recent = self
            .all_at
            .is_some_and(|t| now.duration_since(t) <= Duration::from_secs(1));
        self.last.filter(|_| recent && self.all.len == ALL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 175 Hz, as the encoder this was measured on: 5714 µs.
    const HZ175: u32 = 175;

    /// An encoder model: `floor_us` with nothing to do, flat to `knee_kbps` of frame size,
    /// then `us_per_mbps` for every Mbit/s of frame size past it, plus `load_us` of GPU load
    /// on every frame and `tail_us` on one in six.
    struct Enc {
        fps: u32,
        floor_us: u32,
        knee_kbps: u32,
        us_per_mbps: u32,
        load_us: u32,
        tail_us: u32,
        h: EncodeHeadroom,
        now: Instant,
        kbps: u32,
        n: u32,
        /// Steps the headroom took itself.
        steps: u32,
    }

    impl Enc {
        fn new(fps: u32, floor_us: u32, knee_kbps: u32, us_per_mbps: u32, cuts: bool) -> Self {
            let now = Instant::now();
            let interval = Duration::from_micros(1_000_000 / u64::from(fps));
            let mut b = Enc {
                fps,
                floor_us,
                knee_kbps,
                us_per_mbps,
                load_us: 0,
                tail_us: 0,
                h: EncodeHeadroom::new(interval, cuts, now),
                now: now + WARMUP,
                kbps: 0,
                n: 0,
                steps: 0,
            };
            b.rate(20_000, false);
            b
        }

        fn rate(&mut self, kbps: u32, own: bool) {
            self.kbps = kbps;
            self.h.note_rate(kbps, kbps * 125 / self.fps, own);
        }

        /// `frames` at `fill_pct` of the allowance. The spread is ±100 µs, in a fixed order.
        fn run(&mut self, frames: u32, fill_pct: u32) -> Outcome {
            let mut out = self.h.tick(self.now);
            for _ in 0..frames {
                let size_kbps = self.kbps / 100 * fill_pct;
                let over_mbps = size_kbps.saturating_sub(self.knee_kbps) / 1_000;
                let cost = over_mbps * self.us_per_mbps / 1_000;
                let tail = if self.n % 6 == 0 { self.tail_us } else { 0 };
                let us = self.floor_us + self.load_us + tail + cost + (self.n * 37) % 200 - 100;
                self.n += 1;
                self.now += Duration::from_micros(1_000_000 / u64::from(self.fps));
                let bytes = size_kbps * 125 / self.fps;
                self.h.note_au(bytes, us, false, self.now);
                out = self.h.tick(self.now);
                if let Some(to) = out.step_kbps {
                    self.steps += 1;
                    self.rate(to, true);
                }
            }
            out
        }

        /// A client that asks for half as much again, as often as it is granted, on frames
        /// that fill the rate. The rate it ends at.
        fn climb(&mut self) -> u32 {
            for _ in 0..40 {
                let out = self.run(64, 90);
                let ask = self.kbps + self.kbps / 2;
                let to = ask.min(out.limit_kbps);
                if to <= self.kbps {
                    break;
                }
                self.rate(to, false);
            }
            self.kbps
        }
    }

    /// The measured encoder: 4.37 ms idle, flat to 250 Mbit/s, then 2.6 µs per Mbit/s.
    fn tight(cuts: bool) -> Enc {
        let mut b = Enc::new(HZ175, 4_370, 250_000, 2_600, cuts);
        b.run(200, 10);
        b
    }

    /// PyroWave makes keyframes alone. 3 ms of a 240 Hz interval is not roomy, and no frame
    /// of that session is ever a full one.
    #[test]
    fn an_encoder_of_keyframes_alone_is_never_held() {
        let (interval, opened) = (Duration::from_micros(4_167), Instant::now());
        let mut h = EncodeHeadroom::new(interval, false, opened);
        let mut now = opened + WARMUP;
        for kbps in [800_000, 1_200_000, 1_600_000] {
            h.note_rate(kbps, kbps / 2, false);
            for _ in 0..ALL {
                now += interval;
                h.note_au(kbps / 2, 3_000, true, now);
            }
            assert_eq!(h.tick(now).limit_kbps, u32::MAX, "at {kbps} kbit/s");
        }
    }

    #[test]
    fn a_roomy_encoder_is_never_held() {
        // 2 ms of a 5.7 ms interval, and a rate that costs it nothing.
        let mut b = Enc::new(HZ175, 2_000, u32::MAX, 0, true);
        assert_eq!(b.run(200, 10).limit_kbps, u32::MAX, "light frames only");
        b.rate(900_000, false);
        assert_eq!(
            b.run(8, 10).limit_kbps,
            u32::MAX,
            "a climb nothing has judged"
        );
        // Full frames that cost a microsecond leave a limit far past any rate.
        assert!(b.run(200, 90).limit_kbps > 100_000_000, "full frames");
        assert_eq!(b.steps, 0);
    }

    #[test]
    fn a_tight_encoder_climbs_to_its_line_and_no_further() {
        let mut b = tight(true);
        // Frames at 90 % of the allowance reach the line at 573 Mbit/s on this encoder.
        let end = b.climb();
        assert!((490_000..625_000).contains(&end), "settled at {end}");
        let out = b.run(200, 90);
        let (_, p90) = out.full_us.unwrap();
        assert!(
            p90 <= out.line_us + b.h.margin() / 2,
            "slow end {p90} past the line"
        );
        assert_eq!((b.steps, out.limit_kbps, out.held), (0, end, Held::Tight));
    }

    #[test]
    fn the_first_ask_is_free_and_the_next_needs_full_frames() {
        let mut b = tight(true);
        assert_eq!(b.run(1, 10).limit_kbps, u32::MAX, "the first ask is free");
        b.rate(243_000, false);
        let out = b.run(100, 10);
        assert_eq!((out.limit_kbps, out.held), (243_000, Held::Unproven));
        // Fifteen full frames, one short of evidence: a limit, and a client asks again.
        let out = b.run(EVIDENCE as u32 - 1, 90);
        assert_eq!((out.limit_kbps, out.held), (243_000, Held::Tight));
        assert!(b.run(17, 90).limit_kbps > 243_000, "full frames judge it");
        // Another encoder in another mode: the first ask stays spent.
        b.h.reopen(Duration::from_micros(8_333), true, b.now);
        assert_eq!(b.h.tick(b.now).limit_kbps, 243_000);
    }

    #[test]
    fn old_full_frames_grant_nothing() {
        let mut b = tight(true);
        b.rate(243_000, false);
        assert!(b.run(64, 90).limit_kbps > 243_000);
        // Four seconds of a quiet scene.
        let out = b.run(700, 10);
        assert_eq!((out.limit_kbps, out.zone), (243_000, Zone::NoEvidence));
    }

    #[test]
    fn a_rate_over_the_interval_steps_down_once_and_is_not_climbed_back_over() {
        let mut b = tight(true);
        b.rate(900_000, false);
        b.run(400, 90);
        assert!(
            (380_000..520_000).contains(&b.kbps),
            "stepped to {}",
            b.kbps
        );
        assert_eq!((b.steps, b.h.barred), (1, None), "the rate was the lever");
        // The client asks for its old rate at once, and is held.
        let stepped = b.kbps;
        assert_eq!(b.climb(), stepped, "climbed inside the hold");
        // After the hold it asks its way back: the slope the step showed sizes every grant.
        b.now += HOLD;
        let end = b.climb();
        let out = b.run(200, 90);
        assert!(end > stepped && end < 625_000, "climbed back to {end}");
        assert!(out.full_us.unwrap().1 <= out.line_us + b.h.margin());
        assert_eq!(b.steps, 1, "no second step");
    }

    #[test]
    fn a_stream_with_no_light_frame_still_steps_down_to_where_it_fits() {
        // 120 Hz: 6 ms idle, 40 µs per Mbit/s past 60 Mbit/s, and every frame full from
        // the first. Nothing shows the 6 ms.
        let mut b = Enc::new(120, 6_000, 60_000, 40_000, true);
        b.rate(170_000, false);
        b.rate(210_000, false);
        let out = b.run(600, 90);
        assert_eq!(out.idle_us, None);
        assert!(b.steps >= 1 && b.kbps < 140_000, "kept {}", b.kbps);
        let (_, p90) = out.full_us.unwrap();
        assert!(p90 <= 8_333, "full frames still take {p90} µs");
        // Climbs from there are small, and stop under the interval.
        b.now += HOLD;
        b.climb();
        let (_, p90) = b.run(200, 90).full_us.unwrap();
        assert!(p90 <= 8_333, "climbed back to {p90} µs");
    }

    #[test]
    fn a_stream_that_fills_every_frame_is_stepped_by_the_slope_it_climbed() {
        // 200 Hz: 4.1 ms idle and 1.2 µs per Mbit/s from the first one, as a GPU that a
        // game shares. No light frame shows the 4.1 ms: sized from nothing, a step would be
        // a tenth of the rate, buy a fifth of what it should, and go back.
        let mut b = Enc::new(200, 4_100, 0, 1_200, true);
        b.rate(300_000, false);
        b.run(200, 100);
        assert_eq!(b.steps, 0, "4.46 ms is under the line");
        b.rate(975_000, false);
        let out = b.run(600, 100);
        assert_eq!(out.idle_us, None);
        assert!((300_000..360_000).contains(&b.kbps), "kept {}", b.kbps);
        let (p50, _) = out.full_us.unwrap();
        assert!(p50 <= 4_520, "the median full frame still takes {p50} µs");
        assert!(b.steps <= 2, "{} steps", b.steps);
    }

    #[test]
    fn a_step_that_cannot_buy_half_a_margin_is_not_taken() {
        // 200 Hz: 4.3 ms idle, 0.1 µs per Mbit/s from the first one, and 0.4 ms of GPU
        // load throughout. The second rate lands half a margin past the line, and half of
        // it would buy a tenth of the way back.
        let mut b = Enc::new(200, 4_300, 0, 100, true);
        b.load_us = 400;
        b.rate(300_000, false);
        b.run(200, 100);
        b.rate(600_000, false);
        let out = b.run(400, 100);
        assert_eq!((b.steps, b.kbps, b.h.bar), (0, 600_000, BAR_MIN * 2));
        assert_eq!((out.held, out.zone), (Held::Unproven, Zone::Busy));
        assert!(!b.h.switch_waits(b.now), "the retrieve switch answers");
    }

    #[test]
    fn a_slow_end_past_the_interval_is_not_stepped_while_the_median_has_a_margin() {
        // A GPU something else uses: one full frame in six runs 1.2 ms long, at any rate.
        let mut b = tight(true);
        b.rate(500_000, false);
        b.run(200, 90);
        b.tail_us = 1_200;
        let out = b.run(600, 90);
        let (p50, p90) = out.full_us.unwrap();
        assert!(
            p50 < out.line_us && p90 > 5_714,
            "median {p50}, slow end {p90}"
        );
        assert_eq!((b.steps, b.kbps, out.limit_kbps), (0, 500_000, 500_000));
    }

    #[test]
    fn a_climb_near_the_line_is_small_until_two_rates_show_the_slope() {
        // 200 Hz: 4.33 ms flat to 222 Mbit/s of frame size, then 1.5 µs per Mbit/s. The
        // first rate shows no cost and 90 µs of room: twice the rate would land the median
        // a tenth of a millisecond over the line.
        let mut b = Enc::new(200, 4_330, 222_000, 1_500, true);
        b.rate(222_000, false);
        let out = b.run(200, 100);
        assert!(
            (240_000..290_000).contains(&out.limit_kbps),
            "granted {}",
            out.limit_kbps
        );
        let end = b.climb();
        let (p50, _) = b.run(200, 90).full_us.unwrap();
        assert!(end < 340_000 && p50 < 4_500, "ended at {end}, median {p50}");
        assert_eq!(b.steps, 0);
    }

    #[test]
    fn a_fixed_rate_is_never_stepped() {
        let mut b = tight(false);
        b.rate(900_000, false);
        let out = b.run(400, 90);
        assert_eq!((b.kbps, out.zone), (900_000, Zone::Over));
        assert!(!b.h.switch_waits(b.now));
    }

    /// The retrieve switch waits for the rate only where a step down can answer.
    #[test]
    fn the_switch_waits_only_where_the_rate_can_answer() {
        // While the encoder warms up, an Automatic rate waits and a fixed one does not.
        let (interval, now) = (Duration::from_micros(5_714), Instant::now());
        for cuts in [true, false] {
            let mut h = EncodeHeadroom::new(interval, cuts, now);
            h.note_rate(20_000, 14_285, false);
            assert_eq!(h.switch_waits(now), cuts);
        }
        // At the lowest rate no step is left: full frames past the line wait for none.
        let mut b = tight(true);
        b.rate(MIN_BITRATE_KBPS, false);
        b.load_us = 1_400;
        let out = b.run(200, 90);
        assert_eq!((b.steps, out.zone), (0, Zone::Over));
        assert!(!b.h.switch_waits(b.now));
    }

    #[test]
    fn a_busy_gpu_gives_the_rate_back_and_bars_the_next_step() {
        let mut b = tight(true);
        b.rate(200_000, false);
        b.run(200, 90);
        // Under the knee the rate costs nothing. The GPU load arrives: +1.4 ms.
        b.load_us = 1_400;
        // 230 ms of it is a hitch: the median full frame misses the interval, and no
        // step answers.
        b.run(40, 90);
        b.load_us = 0;
        b.run(200, 90);
        assert_eq!(b.steps, 0, "a hitch stepped the rate");
        // Then it comes to stay.
        b.load_us = 1_400;
        let (mut due, mut judged) = (false, false);
        for _ in 0..40 {
            let out = b.run(8, 90);
            due |= out.zone == Zone::Over && b.steps == 0 && b.h.switch_waits(b.now);
            judged |= out.zone == Zone::Trial && b.h.switch_waits(b.now);
        }
        assert!(due, "the retrieve switch waits while a step is due");
        assert!(judged, "and while one is judged");
        assert_eq!((b.steps, b.kbps), (2, 200_000), "down, and back");
        assert!(
            !b.h.switch_waits(b.now),
            "the retrieve switch no longer waits"
        );
        let out = b.run(400, 90);
        assert_eq!(b.steps, 2, "no step inside the bar");
        assert_eq!(
            (out.limit_kbps, out.held, out.zone),
            (200_000, Held::Unproven, Zone::Busy),
            "a busy GPU is not an encoder limit"
        );
        // The client takes a notch of its own, finds it bought nothing too, and asks back.
        b.rate(175_000, false);
        assert_eq!(b.run(64, 90).limit_kbps, 200_000, "the way back is refused");
        b.rate(200_000, false);
        b.run(64, 90);
        assert_eq!(b.steps, 2, "the way back was stepped as a climb");
        // The GPU is still busy after the bar: one more try, and twice the bar.
        b.now += BAR_MIN;
        b.run(400, 90);
        assert_eq!((b.steps, b.kbps, b.h.bar), (4, 200_000, BAR_MIN * 4));
    }

    #[test]
    fn a_granted_climb_that_lands_over_is_stepped_inside_the_bar() {
        let mut b = tight(true);
        b.rate(200_000, false);
        b.run(200, 90);
        b.load_us = 1_400;
        b.run(400, 90);
        assert!(b.h.barred.is_some());
        // The load eases, a climb is granted, and it lands past the knee and the interval.
        b.load_us = 700;
        b.run(200, 90);
        let before = b.steps;
        b.rate(600_000, false);
        b.run(400, 90);
        assert!(b.steps > before && b.kbps < 600_000, "kept {}", b.kbps);
        // The step is followed down until another is not worth taking: inside the interval.
        let (_, p90) = b.run(64, 90).full_us.unwrap();
        assert!(p90 <= 5_714, "left at {p90} µs");
    }

    #[test]
    fn an_encoder_over_its_interval_at_idle_still_climbs_half_a_margin() {
        // 5.9 ms idle on a 5.7 ms interval, and bits that cost it 1 µs per Mbit/s.
        let mut b = Enc::new(HZ175, 5_900, 0, 1_000, true);
        b.run(200, 10);
        let end = b.climb();
        assert!(end > 100_000, "held at its start: {end}");
        assert!(end < 400_000, "spent more than half a margin: {end}");
        assert_eq!(
            b.h.sync_fits(b.now),
            Some(false),
            "and sync retrieve never fits it"
        );
    }

    #[test]
    fn climbs_stop_half_an_interval_over_the_floor_and_steps_wait_for_the_last_tenth() {
        // 60 Hz: 3 ms idle, 20 µs per Mbit/s. The client's encode driver fires at 11.3 ms.
        let mut b = Enc::new(60, 3_000, 0, 20_000, true);
        b.run(200, 10);
        b.climb();
        let out = b.run(200, 90);
        assert!(
            (9_640..9_770).contains(&out.line_us),
            "line {}",
            out.line_us
        );
        assert!(out.full_us.unwrap().1 <= out.line_us + 420);
        // 13.8 ms is past the line and leaves a tenth of the interval: held, not stepped.
        b.rate(600_000, false);
        let out = b.run(200, 90);
        assert_eq!((b.steps, b.kbps, out.limit_kbps), (0, 600_000, 600_000));
    }

    #[test]
    fn sync_fits_while_the_slow_end_is_a_margin_under_the_interval() {
        let mut b = tight(true);
        assert_eq!(b.h.sync_fits(b.now), Some(true));
        b.load_us = 1_500;
        b.run(200, 10);
        assert_eq!(b.h.sync_fits(b.now), Some(false));
        assert_eq!(b.h.sync_fits(b.now + Duration::from_secs(2)), None);
    }

    /// Frames that outlast the source's period lose frames in sync retrieve, whatever fills
    /// them. A source half as fast leaves the same frames time to end.
    #[test]
    fn sync_misses_once_most_frames_outlast_the_period() {
        let mut b = tight(false);
        let interval = Duration::from_micros(1_000_000 / u64::from(HZ175));
        assert!(!b.h.sync_misses(b.now, interval));
        b.load_us = 2_500;
        b.run(200, 10);
        assert!(b.h.sync_misses(b.now, interval));
        assert!(!b.h.sync_misses(b.now, interval * 2), "a slower source");
        let later = b.now + Duration::from_secs(2);
        assert!(!b.h.sync_misses(later, interval), "old frames");
    }
}
