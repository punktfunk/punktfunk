//! Encode headroom: what the rate costs the host encoder inside its frame interval.
//!
//! An access unit's service time is what its frame takes of the encode loop: the input
//! copy, then the encoder's time on that frame alone. A full frame, one at least three
//! quarters of its byte allowance, shows what the live rate costs. The floor is the best
//! any window of frames has shown, and the idle cost the best of light frames, those under
//! half their allowance. From those [`EncodeHeadroom::tick`] answers how far a climb may
//! go, [`EncodeHeadroom::sync_misses`] whether sync retrieve loses frames, and
//! [`EncodeHeadroom::sync_fits`] whether the retrieve switch may go back to sync.
//!
//! Climbs stop where the slow end of full frames reaches the line: the frame interval
//! less a margin of a tenth, and at most half an interval over the floor, where the
//! client's own encode driver would take the rate back. The headroom never lowers a rate:
//! past the line it grants no climb, and a cut is the client's ask. An encoder that misses the line
//! with nothing to do gets its idle cost plus half the margin, or it would be held where
//! it started. Only light frames show that cost: the floor of a session that opened past
//! its encoder's knee is not it. No clock of its own and no I/O: the host and the
//! simulator run the same code.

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
/// A climb under the live rate over this is refused.
const MIN_CLIMB_DIV: u32 = 32;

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
    /// The median full frame is half a margin past the line.
    Over,
}

/// One tick's answer.
#[derive(Clone, Copy, Debug)]
pub struct Outcome {
    /// The most a climb may be granted. `u32::MAX` is no bound; the live rate is a refusal.
    pub limit_kbps: u32,
    pub held: Held,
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
    /// A rate before this one and the median of its full frames: the local slope.
    prev: Option<(u32, u32)>,
    /// Full frames have judged a rate, or a climb was granted: the first ask is spent.
    judged: bool,
    /// A frame that is not a keyframe has left an encoder of this session. Until one has,
    /// no frame can be a full one, and no climb is held for want of them.
    non_key: bool,
    /// The median and the slow end of all frames, as the last tick read them.
    last: Option<(u32, u32)>,
}

impl EncodeHeadroom {
    pub fn new(interval: Duration, now: Instant) -> Self {
        EncodeHeadroom {
            interval_us: interval.as_micros().min(u128::from(u32::MAX)) as u32,
            opened: now,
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
            prev: None,
            judged: false,
            non_key: false,
            last: None,
        }
    }

    /// Another encoder took over, in this mode or another: what the last one showed is
    /// gone. The rate stays, and so does the first ask once it is spent.
    pub fn reopen(&mut self, interval: Duration, now: Instant) {
        let next = EncodeHeadroom {
            live_kbps: self.live_kbps,
            allowance: self.allowance,
            judged: self.judged,
            non_key: self.non_key,
            first: false,
            roomy: self.roomy,
            ..Self::new(interval, now)
        };
        *self = next;
    }

    fn margin(&self) -> u32 {
        self.interval_us / MARGIN_DIV
    }

    /// The encoder runs `kbps` now, with `allowance` bytes a frame. Full frames at the old
    /// rate say nothing of this one, but their median gives the local slope. The same rate
    /// with another allowance is the FEC share moving, and keeps its evidence.
    pub fn note_rate(&mut self, kbps: u32, allowance: u32) {
        self.allowance = allowance;
        if kbps == self.live_kbps {
            return;
        }
        self.judged |= self.live_kbps != 0 && kbps > self.live_kbps;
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
    /// curve that bends upward, and the slope between this rate and the one before.
    pub fn tick(&mut self, now: Instant) -> Outcome {
        let (live, m) = (self.live_kbps, self.margin());
        let top = self.interval_us.saturating_sub(m);
        let mut out = Outcome {
            limit_kbps: u32::MAX,
            held: Held::Unproven,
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
        // when it has nothing to do.
        let idle_line = self.idle.map_or(0, |i| i + m / 2);
        let over_line = top.max(idle_line);
        let line = top.min(floor50 + self.interval_us / 2 - m).max(idle_line);
        (out.floor_us, out.idle_us, out.line_us) = (Some(floor50), self.idle, line);
        let full = self
            .full
            .pair()
            .filter(|_| fresh && self.full.len >= EVIDENCE);
        out.full_us = full;
        let Some((p50, p90)) = full else {
            if !free {
                hold(&mut out);
            }
            return out;
        };
        self.judged = true;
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
        if p50 > over_line + m / 2 {
            (out.limit_kbps, out.zone) = (live, Zone::Over);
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
        if up < u64::from(live / MIN_CLIMB_DIV) {
            (out.limit_kbps, out.zone) = (live, Zone::Tight);
        } else {
            out.limit_kbps = u64::from(live).saturating_add(up).min(u64::from(u32::MAX)) as u32;
            out.zone = Zone::Room;
        }
        out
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
    }

    impl Enc {
        fn new(fps: u32, floor_us: u32, knee_kbps: u32, us_per_mbps: u32) -> Self {
            let now = Instant::now();
            let interval = Duration::from_micros(1_000_000 / u64::from(fps));
            let mut b = Enc {
                fps,
                floor_us,
                knee_kbps,
                us_per_mbps,
                load_us: 0,
                tail_us: 0,
                h: EncodeHeadroom::new(interval, now),
                now: now + WARMUP,
                kbps: 0,
                n: 0,
            };
            b.rate(20_000);
            b
        }

        fn rate(&mut self, kbps: u32) {
            self.kbps = kbps;
            self.h.note_rate(kbps, kbps * 125 / self.fps);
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
                self.rate(to);
            }
            self.kbps
        }
    }

    /// The measured encoder: 4.37 ms idle, flat to 250 Mbit/s, then 2.6 µs per Mbit/s.
    fn tight() -> Enc {
        let mut b = Enc::new(HZ175, 4_370, 250_000, 2_600);
        b.run(200, 10);
        b
    }

    /// PyroWave makes keyframes alone. 3 ms of a 240 Hz interval is not roomy, and no frame
    /// of that session is ever a full one.
    #[test]
    fn an_encoder_of_keyframes_alone_is_never_held() {
        let (interval, opened) = (Duration::from_micros(4_167), Instant::now());
        let mut h = EncodeHeadroom::new(interval, opened);
        let mut now = opened + WARMUP;
        for kbps in [800_000, 1_200_000, 1_600_000] {
            h.note_rate(kbps, kbps / 2);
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
        let mut b = Enc::new(HZ175, 2_000, u32::MAX, 0);
        assert_eq!(b.run(200, 10).limit_kbps, u32::MAX, "light frames only");
        b.rate(900_000);
        assert_eq!(
            b.run(8, 10).limit_kbps,
            u32::MAX,
            "a climb nothing has judged"
        );
        // Full frames that cost a microsecond leave a limit far past any rate.
        assert!(b.run(200, 90).limit_kbps > 100_000_000, "full frames");
    }

    #[test]
    fn a_tight_encoder_climbs_to_its_line_and_no_further() {
        let mut b = tight();
        // Frames at 90 % of the allowance reach the line at 573 Mbit/s on this encoder.
        let end = b.climb();
        assert!((490_000..625_000).contains(&end), "settled at {end}");
        let out = b.run(200, 90);
        let (_, p90) = out.full_us.unwrap();
        assert!(
            p90 <= out.line_us + b.h.margin() / 2,
            "slow end {p90} past the line"
        );
        assert_eq!((out.limit_kbps, out.held), (end, Held::Tight));
    }

    #[test]
    fn the_first_ask_is_free_and_the_next_needs_full_frames() {
        let mut b = tight();
        assert_eq!(b.run(1, 10).limit_kbps, u32::MAX, "the first ask is free");
        b.rate(243_000);
        let out = b.run(100, 10);
        assert_eq!((out.limit_kbps, out.held), (243_000, Held::Unproven));
        // Fifteen full frames, one short of evidence: a limit, and a client asks again.
        let out = b.run(EVIDENCE as u32 - 1, 90);
        assert_eq!((out.limit_kbps, out.held), (243_000, Held::Tight));
        assert!(b.run(17, 90).limit_kbps > 243_000, "full frames judge it");
        // Another encoder in another mode: the first ask stays spent.
        b.h.reopen(Duration::from_micros(8_333), b.now);
        assert_eq!(b.h.tick(b.now).limit_kbps, 243_000);
    }

    #[test]
    fn old_full_frames_grant_nothing() {
        let mut b = tight();
        b.rate(243_000);
        assert!(b.run(64, 90).limit_kbps > 243_000);
        // Four seconds of a quiet scene.
        let out = b.run(700, 10);
        assert_eq!((out.limit_kbps, out.zone), (243_000, Zone::NoEvidence));
    }

    #[test]
    fn a_slow_end_past_the_interval_grants_no_climb() {
        // A GPU something else uses: one full frame in six runs 1.2 ms long, at any rate.
        let mut b = tight();
        b.rate(500_000);
        b.run(200, 90);
        b.tail_us = 1_200;
        let out = b.run(600, 90);
        let (p50, p90) = out.full_us.unwrap();
        assert!(
            p50 < out.line_us && p90 > 5_714,
            "median {p50}, slow end {p90}"
        );
        assert_eq!((out.limit_kbps, out.zone), (500_000, Zone::Tight));
    }

    #[test]
    fn a_climb_near_the_line_is_small_until_two_rates_show_the_slope() {
        // 200 Hz: 4.33 ms flat to 222 Mbit/s of frame size, then 1.5 µs per Mbit/s. The
        // first rate shows no cost and 90 µs of room: twice the rate would land the median
        // a tenth of a millisecond over the line.
        let mut b = Enc::new(200, 4_330, 222_000, 1_500);
        b.rate(222_000);
        let out = b.run(200, 100);
        assert!(
            (240_000..290_000).contains(&out.limit_kbps),
            "granted {}",
            out.limit_kbps
        );
        let end = b.climb();
        let (p50, _) = b.run(200, 90).full_us.unwrap();
        assert!(end < 340_000 && p50 < 4_500, "ended at {end}, median {p50}");
    }

    #[test]
    fn a_rate_over_the_interval_grants_no_climb() {
        let mut b = tight();
        b.rate(900_000);
        let out = b.run(400, 90);
        assert_eq!((out.limit_kbps, out.zone), (900_000, Zone::Over));
    }

    #[test]
    fn an_encoder_over_its_interval_at_idle_still_climbs_half_a_margin() {
        // 5.9 ms idle on a 5.7 ms interval, and bits that cost it 1 µs per Mbit/s.
        let mut b = Enc::new(HZ175, 5_900, 0, 1_000);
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
    fn climbs_stop_half_an_interval_over_the_floor() {
        // 60 Hz: 3 ms idle, 20 µs per Mbit/s. The client's encode driver fires at 11.3 ms.
        let mut b = Enc::new(60, 3_000, 0, 20_000);
        b.run(200, 10);
        b.climb();
        let out = b.run(200, 90);
        assert!(
            (9_640..9_770).contains(&out.line_us),
            "line {}",
            out.line_us
        );
        assert!(out.full_us.unwrap().1 <= out.line_us + 420);
        // 13.8 ms is past the line and leaves a tenth of the interval: held, not over.
        b.rate(600_000);
        let out = b.run(200, 90);
        assert_eq!((out.limit_kbps, out.zone), (600_000, Zone::Tight));
    }

    #[test]
    fn sync_fits_while_the_slow_end_is_a_margin_under_the_interval() {
        let mut b = tight();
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
        let mut b = tight();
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
