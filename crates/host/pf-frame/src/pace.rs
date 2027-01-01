//! Pacing for a virtual display that ticks faster than its stream: the credit the encode thread
//! spends per frame, and the timestamp correction for the panel's tick. Plain arithmetic in any
//! clock's ticks: QPC in the Windows driver, nanoseconds in the Linux host.

/// A credit bucket at the stream rate. Each encoded frame spends one period; credit refills with
/// time up to two periods, or one after a stall. A frame that lands one panel tick early still
/// passes, and the long-run rate never exceeds the stream's.
///
/// A source at the stream rate can arrive just after each spend, so every frame waits for credit
/// and the wait is never earned back. After [`Self::PATIENCE`] such frames in a row the next one
/// is kept back past its credit until a newer frame replaces it: one frame lost, the rest on time.
#[derive(Clone, Debug)]
pub struct FrameCredit {
    period: u64,
    credit: u64,
    last: Option<u64>,
    /// When the last frame was spent; `None` before the first.
    spent: Option<u64>,
    /// Since when a queued frame has waited for credit.
    waiting: Option<u64>,
    /// Frames in a row that waited with no newer frame behind them and were then sent.
    waited: u32,
    /// The last [`Self::frames`] saw exactly one frame queued.
    alone: bool,
    /// The last [`Self::frames`] kept a covered frame back.
    kept_back: bool,
}

impl FrameCredit {
    const DEPTH: u64 = 2;
    /// Waits in a row before a frame is kept back. Fewer would delay the last frame of a short
    /// burst, which nothing replaces.
    const PATIENCE: u32 = 2;
    /// Periods a frame is kept back for its successor, which is due after one. A successor a
    /// panel tick late still replaces it; with none, the frame is sent when these run out.
    const KEEP: u64 = 2;

    /// A full bucket for frames `period` ticks apart.
    #[must_use]
    pub fn new(period: u64) -> Self {
        let period = period.max(1);
        Self {
            period,
            credit: period * Self::DEPTH,
            last: None,
            spent: None,
            waiting: None,
            waited: 0,
            alone: false,
            kept_back: false,
        }
    }

    /// Whole frames the credit covers at `now`, with `queued` frames waiting to be taken. Two and
    /// a half periods past the last spend the bucket holds one frame: a desktop waking up sends
    /// its first frames a period apart, not a panel tick, which a client on the stream's grid
    /// would queue for the rest of the motion. Zero while a lone frame is kept back.
    pub fn frames(&mut self, now: u64, queued: usize) -> usize {
        if let Some(last) = self.last {
            let stalled = self
                .spent
                .is_some_and(|t| now.saturating_sub(t) > self.period * 5 / 2);
            let depth = if stalled { 1 } else { Self::DEPTH };
            self.credit = self
                .credit
                .saturating_add(now.saturating_sub(last))
                .min(self.period * depth);
        }
        self.last = Some(now);
        if queued == 0 {
            self.waiting = None;
        }
        self.alone = queued == 1;
        let covered = (self.credit / self.period) as usize;
        self.kept_back = covered > 0
            && self.alone
            && self.waited >= Self::PATIENCE
            && (self.waiting).is_some_and(|since| now < since + self.period * Self::KEEP);
        if self.kept_back {
            0
        } else {
            covered
        }
    }

    /// One frame encoded, at the time of the last [`Self::frames`]. It counts as a wait when it
    /// sat alone in the queue for more than a quarter period: less is not worth a frame.
    pub fn spend(&mut self) {
        self.credit = self.credit.saturating_sub(self.period);
        self.spent = self.last;
        let waited = (self.waiting.take().zip(self.last))
            .is_some_and(|(since, now)| self.alone && now - since > self.period / 4);
        self.waited = if waited { self.waited + 1 } else { 0 };
    }

    /// The last [`Self::frames`] left a frame in the queue: it waits from then on.
    pub fn frame_waits(&mut self) {
        self.waiting = self.waiting.or(self.last);
    }

    /// Ticks until a queued frame can go, as of the last [`Self::frames`]: until a whole frame is
    /// covered, or until a frame kept back is sent after all.
    #[must_use]
    pub fn wait(&self) -> u64 {
        match (self.kept_back, self.waiting, self.last) {
            (true, Some(since), Some(now)) => {
                (since + self.period * Self::KEEP).saturating_sub(now)
            }
            _ => self.period.saturating_sub(self.credit),
        }
    }
}

/// Timestamps for a panel that ticks every `tick` while frames come slower. The compositor stamps
/// a frame for the tick after it was ready, so its content time lies within one tick of the stamp.
/// Each stamp is moved inside `[stamp - tick, stamp]`, onto the cadence of the frames before it:
/// a capped game comes out evenly spaced, a variable one at its own spacing, and no frame moves by
/// more than a tick.
///
/// The phase moves only when a stamp's window forces it, so window noise never reaches the output.
/// The period learns from those moves and, slowly, from the window centres, which is what keeps a
/// game a hair off the stream rate from drifting across the window and jumping a tick.
#[derive(Clone, Debug)]
pub struct Restamp {
    tick: u64,
    last_raw: u64,
    last_out: u64,
    period: Option<f64>,
    warm_sum: u64,
    warm_n: u32,
}

impl Restamp {
    /// Gaps averaged into the first period estimate.
    const WARM: u32 = 4;
    /// How much of a window-forced move goes into the period.
    const FORCED_GAIN: f64 = 1.0 / 20.0;
    /// How much of the window centre's offset goes into the period each frame.
    const CENTRE_GAIN: f64 = 1.0 / 2048.0;

    #[must_use]
    pub fn new(tick: u64) -> Self {
        Self {
            tick,
            last_raw: 0,
            last_out: 0,
            period: None,
            warm_sum: 0,
            warm_n: 0,
        }
    }

    /// The corrected stamp for a frame stamped `raw`. Zero, no stamp at all, passes through.
    pub fn apply(&mut self, raw: u64) -> u64 {
        if raw == 0 {
            return 0;
        }
        if raw <= self.last_raw || self.last_raw == 0 {
            return self.restart(raw);
        }
        let gap = raw - self.last_raw;
        let Some(period) = self.period else {
            self.warm_sum += gap;
            self.warm_n += 1;
            if self.warm_n == Self::WARM {
                self.period = Some(self.warm_sum as f64 / f64::from(Self::WARM));
            }
            return self.centre(raw);
        };
        // Two and a half frames of nothing is a stall, not tick error.
        if gap as f64 > period * 2.5 {
            return self.restart(raw);
        }
        let (lo, hi) = (raw.saturating_sub(self.tick), raw);
        let predicted = self.last_out as f64 + period;
        let out = (predicted.clamp(lo as f64, hi as f64) as u64).max(self.last_out + 1);
        let centre = (lo + hi) as f64 / 2.0;
        self.period = Some(
            period
                + Self::FORCED_GAIN * (out as f64 - predicted)
                + Self::CENTRE_GAIN * (centre - predicted),
        );
        self.last_raw = raw;
        self.last_out = out;
        out
    }

    fn restart(&mut self, raw: u64) -> u64 {
        self.period = None;
        self.warm_sum = 0;
        self.warm_n = 0;
        self.centre(raw)
    }

    /// The middle of the window: the best guess before there is a cadence.
    fn centre(&mut self, raw: u64) -> u64 {
        let out = raw.saturating_sub(self.tick / 2).max(self.last_out + 1);
        self.last_raw = raw;
        self.last_out = out;
        out
    }
}

/// How far each frame's gap moved from the one before it, on two stamps of the same frames: the
/// producer's (`raw`) and the corrected one (`out`). Near zero is an even cadence; a panel tick
/// is jitter the stamps pass on.
#[derive(Clone, Debug, Default)]
pub struct GapChange {
    last: Option<(u64, u64)>,
    gaps: Option<(u64, u64)>,
    n: u64,
    raw: u64,
    out: u64,
}

impl GapChange {
    /// One frame's two stamps.
    pub fn note(&mut self, raw: u64, out: u64) {
        let gaps = match self.last.replace((raw, out)) {
            Some((r, o)) if raw > r && out > o => Some((raw - r, out - o)),
            _ => None,
        };
        if let (Some((rg, og)), Some((last_rg, last_og))) = (gaps, self.gaps) {
            self.n += 1;
            self.raw += rg.abs_diff(last_rg);
            self.out += og.abs_diff(last_og);
        }
        self.gaps = gaps;
    }

    /// The mean change per frame, `(raw, out)` in ticks, since the last take; the stamps carry on.
    pub fn take(&mut self) -> (u64, u64) {
        let n = core::mem::take(&mut self.n).max(1);
        let raw = core::mem::take(&mut self.raw);
        let out = core::mem::take(&mut self.out);
        (raw / n, out / n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream period and half of it as the panel tick, in microseconds.
    const PERIOD: u64 = 16_667;
    const TICK: u64 = 8_333;

    /// Deterministic jitter in `[-spread, spread]`.
    fn jitter(seed: &mut u64, spread: i64) -> i64 {
        *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        ((*seed >> 33) as i64 % (2 * spread + 1)) - spread
    }

    /// The display stamp for content ready at `t`: the tick after it, plus one tick.
    fn stamp(t: u64) -> u64 {
        t.div_ceil(TICK) * TICK + TICK
    }

    #[test]
    fn credit_passes_the_stream_rate_untouched() {
        let mut c = FrameCredit::new(PERIOD);
        for k in 0..200 {
            assert!(c.frames(1_000_000 + k * PERIOD, 1) >= 1, "frame {k}");
            c.spend();
        }
    }

    #[test]
    fn credit_halves_a_double_rate_source() {
        let mut c = FrameCredit::new(PERIOD);
        let mut taken = 0;
        for k in 0..200 {
            if c.frames(1_000_000 + k * TICK, 1) >= 1 {
                c.spend();
                taken += 1;
            }
        }
        // The full bucket's head start, then one frame per period.
        assert!((100..=103).contains(&taken), "taken {taken}");
    }

    #[test]
    fn credit_passes_a_frame_one_tick_early() {
        let mut c = FrameCredit::new(PERIOD);
        let arrivals = [
            0,
            PERIOD,
            PERIOD + TICK,
            3 * PERIOD,
            4 * PERIOD,
            4 * PERIOD + TICK,
        ];
        for (i, t) in arrivals.iter().enumerate() {
            assert!(c.frames(1_000_000 + t, 1) >= 1, "arrival {i}");
            c.spend();
        }
    }

    #[test]
    fn credit_wakes_from_a_stall_without_a_head_start() {
        let mut c = FrameCredit::new(PERIOD);
        let mut t = 1_000_000;
        for _ in 0..10 {
            t += PERIOD;
            assert!(c.frames(t, 1) >= 1);
            c.spend();
        }
        // Half a second of nothing, then the panel composes every half period.
        t += 500_000;
        let tick = PERIOD.div_ceil(2);
        let taken: Vec<u64> = (0..6)
            .map(|k| t + k * tick)
            .filter(|&now| {
                let covered = c.frames(now, 1) >= 1;
                if covered {
                    c.spend();
                }
                covered
            })
            .collect();
        assert_eq!(taken, [t, t + 2 * tick, t + 4 * tick]);
    }

    #[test]
    fn credit_wait_counts_down_to_the_next_frame() {
        let mut c = FrameCredit::new(PERIOD);
        c.frames(1_000_000, 1);
        c.spend();
        c.spend();
        assert_eq!(c.frames(1_000_000 + 1_000, 1), 0);
        assert_eq!(c.wait(), PERIOD - 1_000);
    }

    /// `arrivals` through `c` as the encode loop takes frames: the newest queued one goes once
    /// the credit covers it, older ones are shed. `(arrival, wait)` for every frame sent.
    fn sent(c: &mut FrameCredit, arrivals: &[u64]) -> Vec<(u64, u64)> {
        let mut queue = Vec::new();
        let mut out = Vec::new();
        let (mut next, mut now) = (0, arrivals[0]);
        loop {
            while arrivals.get(next).is_some_and(|&a| a <= now) {
                queue.push(arrivals[next]);
                next += 1;
            }
            if c.frames(now, queue.len()) > 0
                && let Some(newest) = queue.pop()
            {
                queue.clear();
                c.spend();
                out.push((newest, now - newest));
                continue;
            }
            let timer = (!queue.is_empty()).then(|| {
                c.frame_waits();
                now + c.wait().max(1)
            });
            now = match (arrivals.get(next), timer) {
                (Some(&a), Some(t)) => a.min(t),
                (Some(&a), None) => a,
                (None, Some(t)) => t,
                (None, None) => return out,
            };
        }
    }

    /// Ten frames on the stream's grid, a stall of `stall`, one frame, then `n` frames a period
    /// apart starting `TICK` after it: a frame limiter that kept its own grid through the stall.
    fn off_grid_after_a_stall(stall: u64, n: u64) -> Vec<u64> {
        let mut at: Vec<u64> = (1..=10).map(|k| 1_000_000 + k * PERIOD).collect();
        let woke = at[9] + stall;
        at.push(woke);
        at.extend((0..n).map(|k| woke + TICK + k * PERIOD));
        at
    }

    #[test]
    fn credit_gives_up_one_frame_when_every_frame_waits() {
        let arrivals = off_grid_after_a_stall(100_000, 40);
        let sent = sent(&mut FrameCredit::new(PERIOD), &arrivals);
        assert_eq!(sent.len(), arrivals.len() - 1, "one frame is given up");
        let waited = sent.iter().filter(|s| s.1 > 0).count();
        assert_eq!(waited as u32, FrameCredit::PATIENCE, "{sent:?}");
        let last_wait = sent.iter().rposition(|s| s.1 > 0).expect("two waits");
        assert!(sent.len() - last_wait > 30, "the rest go as they arrive");
    }

    #[test]
    fn credit_sends_a_frame_no_newer_one_replaces() {
        // The source stops on the frame that is kept back.
        let arrivals = off_grid_after_a_stall(100_000, u64::from(FrameCredit::PATIENCE) + 1);
        let sent = sent(&mut FrameCredit::new(PERIOD), &arrivals);
        assert_eq!(sent.len(), arrivals.len(), "the last picture is sent");
        let &(at, wait) = sent.last().expect("frames");
        assert_eq!(at, *arrivals.last().expect("frames"));
        assert_eq!(wait, FrameCredit::KEEP * PERIOD);
    }

    #[test]
    fn credit_keeps_no_frame_of_a_double_rate_source_back() {
        // A desktop that wakes twice. Only the last frame of each run waits, and only for credit.
        let mut at: Vec<u64> = (0..60).map(|k| 1_000_000 + k * TICK).collect();
        at.extend((0..60).map(|k| 2_000_000 + k * TICK));
        let sent = sent(&mut FrameCredit::new(PERIOD), &at);
        let mut gaps = sent
            .windows(2)
            .skip(2)
            .map(|w| w[1].0 + w[1].1 - w[0].0 - w[0].1);
        assert!(
            gaps.all(|g| g >= PERIOD - 1),
            "two frames closer than a period"
        );
        assert!(sent.iter().all(|s| s.1 < PERIOD), "{sent:?}");
    }

    /// Mean spacing error against the jitter-free cadence, raw stamps and corrected ones, for
    /// content every `gap` us with `spread` us of jitter. Every corrected stamp stays in its window.
    fn spacing_error(gap: u64, spread: i64) -> (u64, u64) {
        let mut r = Restamp::new(TICK);
        let mut seed = 7;
        let (mut raw_err, mut out_err) = (0, 0);
        let (mut prev_raw, mut prev_out) = (0, 0);
        for k in 0..2_000u64 {
            // 40 us past a tick, so jitter flips frames across it.
            let ready = (1_000_040 + k * gap).wrapping_add_signed(jitter(&mut seed, spread));
            let raw = stamp(ready);
            let out = r.apply(raw);
            assert!(out <= raw && out + TICK >= raw, "frame {k} left its window");
            if k > 120 {
                raw_err += (raw - prev_raw).abs_diff(gap);
                out_err += (out - prev_out).abs_diff(gap);
            }
            (prev_raw, prev_out) = (raw, out);
        }
        (raw_err / 1_879, out_err / 1_879)
    }

    #[test]
    fn restamp_evens_out_a_capped_game() {
        let (raw, out) = spacing_error(PERIOD, 900);
        assert!(
            raw > 400 && out * 5 < raw,
            "raw {raw} us, corrected {out} us"
        );
    }

    #[test]
    fn restamp_follows_a_game_a_hair_off_the_stream_rate() {
        let (raw, out) = spacing_error(16_683, 900);
        assert!(out * 3 < raw, "raw {raw} us, corrected {out} us");
    }

    #[test]
    fn restamp_keeps_a_variable_rate_at_its_own_spacing() {
        for gap in [14_925, 20_000] {
            let (raw, out) = spacing_error(gap, 300);
            assert!(out * 10 < raw, "{gap}: raw {raw} us, corrected {out} us");
        }
    }

    #[test]
    fn gap_change_reads_zero_for_even_and_a_tick_for_flipped() {
        let mut g = GapChange::default();
        for k in 0..10 {
            // Even corrected stamps, raw ones alternating 1 and 3 ticks apart.
            let raw = k * 2 * TICK + if k % 2 == 1 { TICK } else { 0 };
            g.note(1_000_000 + raw, 1_000_000 + k * 2 * TICK);
        }
        assert_eq!(g.take(), (2 * TICK, 0));
        assert_eq!(g.take(), (0, 0), "a take starts the means over");
    }

    #[test]
    fn restamp_restarts_after_a_stall_and_passes_zero() {
        let mut r = Restamp::new(TICK);
        let mut t = 1_000_000;
        for _ in 0..10 {
            t += 2 * TICK;
            r.apply(t);
        }
        t += 200_000;
        assert_eq!(
            r.apply(t),
            t - TICK / 2,
            "a stall starts over at the window centre"
        );
        assert_eq!(r.apply(0), 0);
        assert!(r.apply(t - 5) > t - TICK / 2, "stamps never go backwards");
    }
}
