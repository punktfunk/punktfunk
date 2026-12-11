//! Host timestamps mapped into the decoder's clock, with a bounded presentation cushion.

use pf_client_core::trust::{PresentPriority, Settings};

use crate::core::media::VideoSinkCaps;

/// Correct clock offset and drift without replacing source cadence with arrival cadence.
/// Smoothness adds its periods on top of core's adaptive cushion; on a decoder that paces on its
/// audio plane it also snaps pictures to a [`SlotGrid`]. The latency intent keeps source cadence.
/// Neither queues compressed input in Rust.
pub struct Pacing {
    clock: punktfunk_core::phase::CadenceClock,
    /// Source period, and the ceiling core clamps its own adaptive cushion to.
    source_interval_ns: i64,
    /// Whole stream periods Smoothness adds over the adaptive cushion.
    smooth_frames: i64,
    /// Extra lead Smoothness adds over the adaptive cushion; `0` under the latency intent.
    smooth_cushion_ns: i64,
    /// Smoothness on a decoder that paces on its audio plane only.
    grid: Option<SlotGrid>,
    /// Latency intent on a decoder that holds each picture to its stamp: stamp on arrival.
    arrival: bool,
    /// Stamps never go backwards, across recovery too: a decoder that holds to its stamps can
    /// rewind and mute on a backward one.
    last_base_ns: u64,
    /// Repeated source stamps provide no cadence observation and must not train clock drift.
    last_host_pts_ns: Option<u64>,
    /// Session total for overlay; per-window figures live in [`CadenceTrace`].
    late_stamps: u64,
    /// Baseline window: source, mapped, assigned cadence.
    trace: CadenceTrace,
    /// Previous mapped value, for trace deltas. Separate from monotonic floor `last_base_ns`.
    last_due_ns: Option<i64>,
    last_assigned_ns: Option<u64>,
    /// Player clock when open picture was mapped; for span measurement in `note_submitted`.
    map_clock_ns: Option<u64>,
    /// Tightest deadline margin since last read, µs; taken (cleared) on read.
    min_slack_us: Option<i32>,
}

impl Pacing {
    /// Use source period, not panel period. The sink's caps pick the strategy: a slot grid where
    /// the decoder paces on its audio plane, arrival stamps under the latency intent where it
    /// holds each picture to its stamp.
    ///
    /// On a sink with its own present queue, core's adaptive cushion (clamped to one period) is
    /// the count's first frame, so a count of N holds N − 1 whole periods past it. On a
    /// plane-paced decoder a count of N is N periods and N grid slots: the grid needs one.
    pub fn new(source_interval_ns: u64, priority: PresentPriority, caps: VideoSinkCaps) -> Self {
        let interval = i64::try_from(source_interval_ns).unwrap_or(i64::MAX).max(1);
        // `fifo_capacity` is core's own reading of the enum: 0 means the latency intent, and
        // `PresentPriority::resolve` has already clamped the buffer to 1–3.
        let count = i64::from(priority.fifo_capacity());
        let frames = if caps.plane_paced {
            count
        } else {
            count.saturating_sub(1).max(0)
        };
        Self {
            // Default tuning assumes about half a refresh of latch slack; the first pacing record
            // on a console says whether that holds.
            clock: punktfunk_core::phase::CadenceClock::new(
                punktfunk_core::phase::CadenceTuning::snapping(),
            ),
            source_interval_ns: interval,
            smooth_frames: frames,
            smooth_cushion_ns: interval.saturating_mul(frames),
            grid: (caps.plane_paced && frames > 0).then(|| SlotGrid::new(interval, frames)),
            arrival: priority == PresentPriority::Latency && caps.holds_pts,
            last_base_ns: 0,
            last_host_pts_ns: None,
            late_stamps: 0,
            trace: CadenceTrace::default(),
            last_due_ns: None,
            last_assigned_ns: None,
            map_clock_ns: None,
            min_slack_us: None,
        }
    }

    /// Map once at the first AU piece; all subsequent pieces reuse this timestamp.
    /// Late arrivals spend the cushion instead of moving the deadline to arrival + cushion.
    /// The offset absorbs the constant between host and player clocks; no shared epoch is needed.
    pub fn map(&mut self, host_pts_ns: u64, player_clock_ns: u64) -> u64 {
        let ready = i64::try_from(player_clock_ns).unwrap_or(i64::MAX);
        let repeated = self.last_host_pts_ns == Some(host_pts_ns);
        let due = if repeated {
            self.clock.note_off_cadence(ready, self.source_interval_ns)
        } else {
            let due = self
                .clock
                .due_ns(host_pts_ns, ready, self.source_interval_ns);
            self.on_grid(host_pts_ns, due)
        };
        // Keep the three series aligned: excluded frames can't be counted in one and not others.
        // Without this, src/due/assigned count different frames and their MADs don't compare.
        let usable =
            self.trace
                .note_source(self.last_host_pts_ns, host_pts_ns, self.source_interval_ns);
        self.last_host_pts_ns = Some(host_pts_ns);
        let due = due.saturating_add(self.smooth_cushion_ns);
        let base = if self.arrival {
            // At or behind the clock, 1 ms past the last: presents on arrival.
            (player_clock_ns / 1_000_000 * 1_000_000).max(self.last_base_ns + 1_000_000)
        } else {
            // Whole milliseconds, rounded up: a decoder clock in ms truncates, wasting cushion.
            u64::try_from(due)
                .unwrap_or(0)
                .max(self.last_base_ns)
                .div_ceil(1_000_000)
                * 1_000_000
        };
        self.last_base_ns = base;
        self.trace.mapped += 1;
        // An arrival stamp is at or behind the clock by design: no lateness to account.
        if !self.arrival {
            if base <= player_clock_ns {
                self.late_stamps += 1;
                self.trace.late_stamps += 1;
            }
            let stamp_slack_us = saturating_us(i64::try_from(base).unwrap_or(i64::MAX) - ready);
            self.trace.min_stamp_slack_us = Some(
                self.trace
                    .min_stamp_slack_us
                    .map_or(stamp_slack_us, |m| m.min(stamp_slack_us)),
            );
        }
        // Store previous values on every frame, excluded or not. Clearing on exclusion broke
        // the next frame's delta — skipped gap then normal frame gave src=100, due=0.
        if usable {
            if let Some(last) = self.last_due_ns {
                self.trace.due.note(due - last, self.source_interval_ns);
            }
            if let Some(last) = self.last_assigned_ns {
                self.trace.assigned.note(
                    i64::try_from(base - last).unwrap_or(0),
                    self.source_interval_ns,
                );
            }
        }
        self.last_due_ns = Some(due);
        self.last_assigned_ns = Some(base);
        self.map_clock_ns = Some(player_clock_ns);
        base
    }

    /// The clock folds the real PTS, so offset, skew and jitter see the true source; only the
    /// stamp moves.
    fn on_grid(&mut self, host_pts_ns: u64, due: i64) -> i64 {
        let Some(grid) = self.grid.as_mut() else {
            return due;
        };
        let (shift, clamped) = grid.slot(host_pts_ns, self.clock.health().reanchors);
        self.trace.grid_clamps += u64::from(clamped);
        due.saturating_add(shift)
    }

    /// Take the window's cadence figures, arming the next one — the take IS the re-arm, exactly
    /// like [`Self::take_min_slack_us`].
    pub fn take_trace(&mut self) -> CadenceTrace {
        std::mem::take(&mut self.trace)
    }

    /// Note AU submission; includes tail arrival and lock waits, not hardware timestamp.
    /// Compare in whole milliseconds, as stamps are handed over. Keeps tightest margin, not just
    /// miss count; estimator only sees first piece, never completion. This span shows what the
    /// margin hides.
    pub fn note_submitted(&mut self, pts_ns: u64, player_clock_ns: u64) {
        self.trace.submissions += 1;
        // Span for this picture (complete − map); window minima can't measure this (different
        // pictures).
        if let Some(mapped_at) = self.map_clock_ns.take() {
            let span_us = i64::try_from(player_clock_ns.saturating_sub(mapped_at))
                .unwrap_or(i64::MAX)
                / 1_000;
            let span_us = u32::try_from(span_us).unwrap_or(u32::MAX);
            self.trace.max_au_span_us = self.trace.max_au_span_us.max(span_us);
        }
        if self.arrival {
            return;
        }
        if pts_ns / 1_000_000 <= player_clock_ns / 1_000_000 {
            self.trace.late_submissions += 1;
        }
        let slack_us = saturating_us(
            i64::try_from(pts_ns).unwrap_or(i64::MAX)
                - i64::try_from(player_clock_ns).unwrap_or(i64::MAX),
        );
        self.min_slack_us = Some(self.min_slack_us.map_or(slack_us, |m| m.min(slack_us)));
    }

    /// Take the window's tightest deadline margin, arming the next one. Called only where the
    /// figure is actually read — the take IS the re-arm, so a caller that drops the answer silently
    /// shortens the window — and a minimum rather than a mean, so one bad frame stays visible.
    pub fn take_min_slack_us(&mut self) -> Option<i32> {
        self.min_slack_us.take()
    }

    /// Follow a new source period on the same decoder. The monotonic floor stays and the clock
    /// re-anchors on the next frame, as after a loss.
    pub fn set_source_interval(&mut self, source_interval_ns: u64) {
        let interval = i64::try_from(source_interval_ns).unwrap_or(i64::MAX).max(1);
        self.source_interval_ns = interval;
        self.smooth_cushion_ns = interval.saturating_mul(self.smooth_frames);
        if let Some(grid) = &mut self.grid {
            *grid = SlotGrid::new(interval, self.smooth_frames);
        }
        self.reset();
    }

    /// Re-anchor after loss while keeping stamps monotonic: recovery does not flush the
    /// decoder, so its earlier stamps remain live.
    pub fn reset(&mut self) {
        // The clock re-anchors on the next frame, which restarts the grid too.
        self.clock.reset();
        self.last_host_pts_ns = None;
        // The timeline jumped, so the first delta after it is not a cadence observation.
        self.last_due_ns = None;
        self.last_assigned_ns = None;
        self.map_clock_ns = None;
    }

    /// Re-anchor on a new decoder: its clock counts from its own open and holds none of the
    /// old stamps, so the floor goes too.
    pub fn restart(&mut self) {
        self.reset();
        self.last_base_ns = 0;
    }

    pub fn health(&self) -> PacingHealth {
        let h = self.clock.health();
        PacingHealth {
            jitter_ns: h.jitter_ns,
            // Arrival stamps hold nothing, whatever the clock sizes.
            cushion_ns: if self.arrival {
                0
            } else {
                h.cushion_ns.saturating_add(self.smooth_cushion_ns)
            },
            late_stamps: self.late_stamps,
            reanchors: h.reanchors,
        }
    }
}

/// Frame-to-frame interval statistics over a window; windowed summary, not per-frame logs.
#[derive(Clone, Copy, Default)]
pub struct Deltas {
    /// Intervals observed. `0` means the series never advanced — report it, never divide by it.
    pub n: u32,
    /// Σ(delta − nominal): which way the series runs, and by how much in total.
    sum_err_ns: i64,
    /// Σ|delta − nominal|: spread, the figure a mean alone hides.
    sum_abs_err_ns: i64,
    pub min_ns: i64,
    pub max_ns: i64,
}

impl Deltas {
    fn note(&mut self, delta_ns: i64, nominal_ns: i64) {
        let err = delta_ns - nominal_ns;
        if self.n == 0 {
            self.min_ns = delta_ns;
            self.max_ns = delta_ns;
        } else {
            self.min_ns = self.min_ns.min(delta_ns);
            self.max_ns = self.max_ns.max(delta_ns);
        }
        self.n += 1;
        self.sum_err_ns = self.sum_err_ns.saturating_add(err);
        self.sum_abs_err_ns = self.sum_abs_err_ns.saturating_add(err.abs());
    }

    /// Signed mean departure from the nominal period, in ns. Drift shows here; jitter cancels out.
    pub fn mean_err_ns(&self) -> i64 {
        if self.n == 0 {
            0
        } else {
            self.sum_err_ns / i64::from(self.n)
        }
    }

    /// Mean ABSOLUTE departure — irregularity, whichever way each frame went.
    pub fn mad_ns(&self) -> i64 {
        if self.n == 0 {
            0
        } else {
            self.sum_abs_err_ns / i64::from(self.n)
        }
    }
}

/// Source, mapped, assigned cadence over the same window; frame events counted separately.
/// Read all three together or not at all — neither has meaning across gaps, repeats, or re-anchors.
#[derive(Clone, Copy, Default)]
pub struct CadenceTrace {
    /// Host capture PTS deltas — the cadence the mapping was handed.
    pub source: Deltas,
    /// Mapped deadline deltas, before the monotonic clamp and the millisecond rounding.
    pub due: Deltas,
    /// Assigned stamp deltas, after the clamp and the rounding — the cadence the sink was ASKED
    /// for, recorded at mapping time.
    ///
    /// ⚠ **Not what the decoder accepted.** A picture the sink refuses (`NotReady` during a load,
    /// a play error) is stamped before it is fed, so its delta lands here either way — a startup
    /// that feeds nothing still shows a populated series. Recording it after a successful feed
    /// would be the wrong fix: the three series only compare because every one of them observes
    /// the same frames. If accepted-frame cadence is ever wanted, it needs its own series.
    pub assigned: Deltas,
    /// Frames repeating the previous host PTS: no cadence observation, and excluded from `source`.
    pub repeats: u64,
    /// Host PTS going backwards. Excluded from `source` — a negative delta is not a short frame.
    pub regressions: u64,
    /// Host PTS gaps past [`STALL_GAP_NS`] (or 1.5 nominal periods, if longer): a stall, not a
    /// frame time. Excluded from source.
    pub gaps: u64,
    /// Pictures mapped in this window, including excluded ones.
    pub mapped: u64,
    /// Pictures sharing their predecessor's slot: source ran ahead past the Smoothness budget.
    pub grid_clamps: u64,
    /// Mapped pictures already at or past the player clock.
    pub late_stamps: u64,
    /// Complete AUs timed in this window; separate denominator (timing is gated).
    pub submissions: u64,
    pub late_submissions: u64,
    /// Tightest headroom at mapping (stamp − clock), µs; answers "how deep the arrival tail".
    pub min_stamp_slack_us: Option<i32>,
    /// Longest single picture span (map to submit), µs; paired per-picture, not window minima.
    pub max_au_span_us: u32,
}

impl CadenceTrace {
    /// Classify one source interval. Returns true if it's a usable cadence observation.
    /// False for first frame and counted events (gap/repeat/regression); caller excludes them
    /// downstream.
    fn note_source(&mut self, last: Option<u64>, host_pts_ns: u64, nominal_ns: i64) -> bool {
        let Some(last) = last else {
            return false;
        };
        if host_pts_ns == last {
            self.repeats += 1;
            return false;
        }
        if host_pts_ns < last {
            self.regressions += 1;
            return false;
        }
        let delta = i64::try_from(host_pts_ns - last).unwrap_or(i64::MAX);
        // A variable-rate source (a 50 fps game on a 120 Hz stream) runs well past the nominal
        // period on every frame; those intervals are the cadence this trace exists to show.
        if delta > (nominal_ns.saturating_mul(3) / 2).max(STALL_GAP_NS) {
            self.gaps += 1;
            return false;
        }
        self.source.note(delta, nominal_ns);
        true
    }
}

/// Source interval past which the trace reads a stall instead of a frame time: 10 fps.
const STALL_GAP_NS: i64 = 100_000_000;

/// Smoothness grid: each picture takes the nominal slot nearest its capture, never its
/// predecessor's.
///
/// Capture jitter (`src` ~5/~12 ms min/max at 120 Hz) lets a 5 ms pair share a refresh and leave
/// the next empty: drop, then repeat, judder on pans. Real gaps still skip.
///
/// Slots count in HOST time so the clock's skew carries them; a PLAYER-time grid walks off the
/// clock. Shifts at most half a period earlier, inside the budget. Kept here, not in core's
/// `CadenceClock`, so it restarts by watching the clock's re-anchor count.
struct SlotGrid {
    interval_ns: i64,
    /// Slots past nominal before sharing one; bounds latency when the source runs ahead.
    max_ahead: i64,
    anchor_pts_ns: Option<i64>,
    last_slot: i64,
    /// The clock's re-anchor count this anchor belongs to.
    reanchors: u64,
}

impl SlotGrid {
    fn new(interval_ns: i64, max_ahead: i64) -> Self {
        Self {
            interval_ns,
            max_ahead,
            anchor_pts_ns: None,
            last_slot: 0,
            reanchors: 0,
        }
    }

    /// Shift from capture to slot (ns), and whether it shares the previous slot.
    fn slot(&mut self, host_pts_ns: u64, reanchors: u64) -> (i64, bool) {
        let pts = i64::try_from(host_pts_ns).unwrap_or(i64::MAX);
        let anchor = match self.anchor_pts_ns {
            Some(anchor) if pts >= anchor && reanchors == self.reanchors => anchor,
            _ => {
                self.anchor_pts_ns = Some(pts);
                self.reanchors = reanchors;
                self.last_slot = 0;
                return (0, false);
            }
        };
        let nominal = (pts - anchor + self.interval_ns / 2) / self.interval_ns;
        let slot = punktfunk_core::phase::pace_slot(nominal, Some(self.last_slot), self.max_ahead);
        let clamped = slot <= self.last_slot;
        self.last_slot = self.last_slot.max(slot);
        (anchor + slot * self.interval_ns - pts, clamped)
    }
}

#[derive(Clone, Copy, Default)]
pub struct PacingHealth {
    /// Measured clock residual (mean absolute deviation), independent of the chosen cushion.
    pub jitter_ns: i64,
    /// Effective cushion: the adaptive figure, plus the selected frame budget in Smoothness.
    pub cushion_ns: i64,
    /// First-piece mapping already late, counted AFTER the monotonic clamp and the millisecond
    /// round-up — the stamp the decoder was handed, not the mapped deadline.
    pub late_stamps: u64,
    /// Times the clock established a new source-to-player offset.
    pub reanchors: u64,
}

/// A plane-paced decoder's static Smoothness budget (ms), the only cushion part its audio plane
/// may safely match.
pub fn smooth_cushion_ms(stream_hz: u32, priority: PresentPriority) -> i64 {
    i64::from(priority.fifo_capacity()) * 1_000 / i64::from(stream_hz.max(1))
}

/// The Smoothness setting as a sink with its own present queue reads it: Automatic is one frame,
/// which presents as many pictures as two a refresh sooner. A picked count stands. A plane-paced
/// decoder reads core's rule (`Settings::present_priority`), whose Automatic is two.
pub fn queued_present_priority(settings: &Settings) -> PresentPriority {
    match settings.present_priority() {
        // Core's rule replaces a buffer it reads as Automatic.
        PresentPriority::Smooth { buffer } if buffer != settings.smooth_buffer => {
            PresentPriority::Smooth { buffer: 1 }
        }
        picked => picked,
    }
}

/// Convert ns to µs, saturating toward the sign. Clamping huge miss to MAX would flip worst to
/// roomiest.
fn saturating_us(ns: i64) -> i32 {
    let us = ns / 1_000;
    i32::try_from(us).unwrap_or(if us.is_negative() { i32::MIN } else { i32::MAX })
}

/// Nanoseconds as milliseconds, for log lines.
pub(super) fn ms(ns: u64) -> f64 {
    ns as f64 / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sink whose own present queue holds the Smoothness frames.
    const QUEUED: VideoSinkCaps = VideoSinkCaps::FEED_ONLY;
    /// A sink that paces its pictures on its audio plane.
    const ON_PLANE: VideoSinkCaps = VideoSinkCaps {
        plane_paced: true,
        ..VideoSinkCaps::FEED_ONLY
    };

    /// Three series must cover the same frames or MADs don't compare: excluding an event's
    /// successor would break the next frame's delta (a gap, then a regular frame: src=100, due=0).
    #[test]
    fn every_cadence_series_counts_the_same_intervals() {
        const I: u64 = 16_666_666;
        let mut p = Pacing::new(I, PresentPriority::Latency, QUEUED);
        let mut pts = 0u64;
        let mut now = 0u64;
        let feed = |p: &mut Pacing, pts: u64, now: u64| {
            p.map(pts, now);
        };

        // Startup, a gap, a repeat, and a run of regular frames on either side of each.
        for _ in 0..5 {
            pts += I;
            now += I;
            feed(&mut p, pts, now);
        }
        pts += 10 * I; // gap
        now += 10 * I;
        feed(&mut p, pts, now);
        for _ in 0..3 {
            pts += I;
            now += I;
            feed(&mut p, pts, now);
        }
        now += I; // repeat: same source stamp, later arrival
        feed(&mut p, pts, now);
        for _ in 0..3 {
            pts += I;
            now += I;
            feed(&mut p, pts, now);
        }

        let t = p.take_trace();
        assert_eq!(t.gaps, 1);
        assert_eq!(t.repeats, 1);
        assert_eq!(t.regressions, 0);
        assert_eq!(
            (t.source.n, t.due.n, t.assigned.n),
            (t.source.n, t.source.n, t.source.n),
            "series disagree: src={} due={} assigned={}",
            t.source.n,
            t.due.n,
            t.assigned.n,
        );
        // 13 mapped pictures: the first has no predecessor, the gap and the repeat are excluded.
        assert_eq!(t.mapped, 13);
        assert_eq!(t.source.n, 10);
    }

    #[test]
    fn a_gap_does_not_suppress_the_next_intervals_mapped_delta() {
        const I: u64 = 8_333_333;
        let mut p = Pacing::new(I, PresentPriority::Latency, QUEUED);
        let (mut pts, mut now) = (0u64, 0u64);
        for i in 0..100 {
            let step = if i % 2 == 0 { 15 * I } else { I };
            pts += step;
            now += step;
            p.map(pts, now);
        }
        let t = p.take_trace();
        assert_eq!(t.source.n, t.due.n);
        assert_eq!(t.source.n, t.assigned.n);
        assert!(t.source.n > 0, "every regular interval was excluded");
    }

    /// A refresh change re-paces in place: the grid and cushion follow the new period, and no
    /// stamp goes back, since the decoder still holds the old ones.
    #[test]
    fn a_new_source_rate_repaces_without_rewinding() {
        const SIXTY: u64 = 16_666_667;
        const ONE_TWENTY: u64 = 8_333_333;
        let mut p = Pacing::new(SIXTY, PresentPriority::Smooth { buffer: 2 }, ON_PLANE);
        let mut last = 0;
        for i in 0..10 {
            last = p.map(i * SIXTY, i * SIXTY);
        }
        p.set_source_interval(ONE_TWENTY);
        assert_eq!(p.source_interval_ns, ONE_TWENTY as i64);
        assert_eq!(p.smooth_cushion_ns, 2 * ONE_TWENTY as i64);
        assert_eq!(
            p.grid.as_ref().map(|g| g.interval_ns),
            Some(ONE_TWENTY as i64)
        );
        let base = 10 * SIXTY;
        for i in 0..10 {
            let stamp = p.map(base + i * ONE_TWENTY, base + i * ONE_TWENTY);
            assert!(stamp >= last, "stamp {i} went back after the retime");
            last = stamp;
        }
    }

    /// A burst of pictures shares slots only where the decoder paces on its audio plane: a
    /// sink with its own present queue keeps the source's stamps.
    #[test]
    fn only_a_plane_paced_sink_snaps_smoothness_to_the_slot_grid() {
        const I: u64 = 8_333_333;
        const MS: u64 = 1_000_000;
        let clamps = |caps, priority| {
            let mut p = Pacing::new(I, priority, caps);
            for ms in [0, 5, 17, 25, 50, 51, 52] {
                p.map(ms * MS, ms * MS);
            }
            (p.grid.is_some(), p.take_trace().grid_clamps)
        };
        for buffer in 1..=3 {
            let smooth = PresentPriority::Smooth { buffer };
            assert_eq!(
                clamps(QUEUED, smooth),
                (false, 0),
                "{buffer} frame(s), queued"
            );
            assert!(
                clamps(ON_PLANE, smooth).0,
                "{buffer} frame(s), on the plane"
            );
        }
        assert_eq!(
            clamps(ON_PLANE, PresentPriority::Smooth { buffer: 1 }),
            (true, 1)
        );
        assert_eq!(clamps(ON_PLANE, PresentPriority::Latency), (false, 0));
    }

    /// A decoder that holds each picture to its stamp is stamped on arrival under the latency
    /// intent, and holds nothing; Smoothness keeps the mapped stamp on it.
    #[test]
    fn a_held_stamp_is_an_arrival_stamp_only_under_the_latency_intent() {
        const I: u64 = 16_666_667;
        for plane_paced in [false, true] {
            let caps = VideoSinkCaps {
                holds_pts: true,
                plane_paced,
                ..VideoSinkCaps::FEED_ONLY
            };
            let latency = Pacing::new(I, PresentPriority::Latency, caps);
            assert!(latency.arrival);
            assert_eq!(latency.health().cushion_ns, 0);
            for buffer in 1..=3 {
                let smooth = Pacing::new(I, PresentPriority::Smooth { buffer }, caps);
                assert!(!smooth.arrival, "{buffer} frame(s), plane {plane_paced}");
            }
        }
    }

    /// On a sink with its own present queue core's adaptive cushion is the first frame: a count
    /// of N holds N − 1 whole periods past it, and Automatic is one frame.
    #[test]
    fn a_queued_count_of_n_holds_n_minus_one_periods_past_the_cushion() {
        const I: u64 = 16_666_667;
        let past_cushion = |priority| {
            let lead = |p: PresentPriority| Pacing::new(I, p, QUEUED).health().cushion_ns;
            (lead(priority) - lead(PresentPriority::Latency)) / I as i64
        };
        let mut settings = crate::core::settings::default_document();
        settings.present_priority = "smooth".into();
        for (smooth_buffer, periods) in [(0, 0), (1, 0), (2, 1), (3, 2), (4, 0)] {
            settings.smooth_buffer = smooth_buffer;
            assert_eq!(
                past_cushion(queued_present_priority(&settings)),
                periods,
                "smooth_buffer {smooth_buffer}"
            );
        }
        settings.present_priority = "latency".into();
        assert_eq!(queued_present_priority(&settings), PresentPriority::Latency);
    }

    /// A decoder that paces on its audio plane keeps its own reading: a count of N is N whole
    /// periods past the cushion and N grid slots, and Automatic is two.
    #[test]
    fn a_plane_paced_count_of_n_holds_n_periods_on_n_slots() {
        const I: u64 = 16_666_667;
        let mut settings = crate::core::settings::default_document();
        settings.present_priority = "smooth".into();
        for (smooth_buffer, periods) in [(0, 2), (1, 1), (2, 2), (3, 3)] {
            settings.smooth_buffer = smooth_buffer;
            let p = Pacing::new(I, settings.present_priority(), ON_PLANE);
            let latency = Pacing::new(I, PresentPriority::Latency, ON_PLANE);
            assert_eq!(
                (p.health().cushion_ns - latency.health().cushion_ns) / I as i64,
                periods,
                "smooth_buffer {smooth_buffer}"
            );
            assert_eq!(p.grid.as_ref().map(|g| g.max_ahead), Some(periods));
        }
    }

    /// Jitter: own slots. Gap: skips. Burst past budget: shares.
    #[test]
    fn the_grid_gives_each_picture_one_slot() {
        const I: i64 = 8_333_333;
        const MS: u64 = 1_000_000;
        let mut g = SlotGrid::new(I, 1);
        let pts = [0, 5, 17, 25, 50, 51, 52].map(|ms: u64| ms * MS);
        let slots: Vec<(i64, bool)> = pts.iter().map(|&p| g.slot(p, 0)).collect();
        let index: Vec<i64> = pts
            .iter()
            .zip(&slots)
            .map(|(&p, &(s, _))| (p as i64 + s) / I)
            .collect();
        assert_eq!(index, [0, 1, 2, 3, 6, 7, 7]);
        let clamped: Vec<bool> = slots.iter().map(|&(_, c)| c).collect();
        assert_eq!(clamped, [false, false, false, false, false, false, true]);
    }
}
