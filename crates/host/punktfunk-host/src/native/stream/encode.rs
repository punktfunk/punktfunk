//! The per-tick data path: capture, submit, poll into the send thread, the encode-stall watch,
//! the encode-cadence adaptation, and the pacing sleep. The drain after the loop is here too.

use super::state::{Flow, StreamState, Tick};
use super::*;
use crate::encode::parameter_sets::slice_count;
use crate::encode_recovery::{
    grab_frame, on_submit_error, reset_stalled_encoder, run_parked_stage,
};
use crate::stats_recorder::DriverSample;

// A third of a second of net behind-ticks escalates, 20 ticks at the least: the same hitch
// at any refresh. Half of that refuses climbs. Warmup skips the first ~1 s of bring-up.
const ESCALATE_AFTER: std::time::Duration = std::time::Duration::from_millis(333);
const ESCALATE_BEHIND_MIN: u32 = 20;
const CADENCE_WARMUP_FRAMES: u64 = 60;
// 5 s on cadence that sync retrieve would have fitted earns one wind-back, a minute after
// the escalation at the earliest. Backoff 1 → 5 → 25 min; never a permanent latch.
const DEESCALATE_CLEAN: std::time::Duration = std::time::Duration::from_secs(5);
pub(super) const DEESCALATE_BACKOFF_START: std::time::Duration = std::time::Duration::from_secs(60);
const DEESCALATE_BACKOFF_MAX: std::time::Duration = std::time::Duration::from_secs(25 * 60);
// A frame queued behind another at every submit for this long is a standing queue. One slow
// frame fills the queue for about a second, and it drains again.
const QUEUED_RUN: std::time::Duration = std::time::Duration::from_secs(2);
// The length of one rate sample, a [`super::state::Run`]'s second. One frame in flight is
// measured over its first, after the warmup that drains the queue.
const RATE_WINDOW: std::time::Duration = std::time::Duration::from_secs(1);
// A standing queue stays only where it delivers this much more than one frame in flight.
// Where the encoder alone sets both rates, they differ by a few percent.
const KEEP_GAIN: f64 = 1.1;
// One frame in flight is judged against a queue only this soon after it. Later, the load may
// be another one.
const VERDICT_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);
// A verdict is about one load. A rate this many times above or below the one it was given at
// is another load, and the retrieve is judged again.
const LOAD_CHANGE: f64 = 1.5;
const CADENCE_LOG_MIN_GAP: std::time::Duration = std::time::Duration::from_secs(5);
// Climbs stay refused this long after the behind score last stood at the degrade line, or an
// ask would pass on the one clear tick of a score that hovers there. A client's climbs come
// 1.5 s apart at the least.
const VERDICT_HOLD: std::time::Duration = std::time::Duration::from_secs(2);
// Without `PUNKTFUNK_PERF` a stage histogram keeps at most this many samples; a trim keeps
// the newer half. 256 is ~4 s at 60 fps.
const STAGE_WINDOW: usize = 256;
// The cadence line's chain percentiles cover this many ticks: ~1 s at 60 fps.
const CHAIN_WINDOW: usize = 64;

/// The newest [`CHAIN_WINDOW`] submit+poll chains, µs, in a fixed ring.
pub(super) struct ChainWindow {
    us: [u32; CHAIN_WINDOW],
    len: usize,
    at: usize,
}

impl Default for ChainWindow {
    fn default() -> Self {
        Self {
            us: [0; CHAIN_WINDOW],
            len: 0,
            at: 0,
        }
    }
}

impl ChainWindow {
    fn push(&mut self, us: u32) {
        self.us[self.at] = us;
        self.at = (self.at + 1) % CHAIN_WINDOW;
        self.len = (self.len + 1).min(CHAIN_WINDOW);
    }

    /// Over a stack copy, so the ring keeps its order. `None` before the first tick.
    fn percentile(&self, q: f64) -> Option<u32> {
        let mut v = self.us;
        (self.len > 0).then(|| percentile(&mut v[..self.len], q))
    }
}

/// Append a stage sample. Under `PUNKTFUNK_PERF` the 2 s report clears the histogram;
/// without it the trim at [`STAGE_WINDOW`] bounds it.
fn push_stage(v: &mut Vec<u32>, us: u32, perf: bool) {
    if !perf && v.len() >= STAGE_WINDOW {
        v.drain(..STAGE_WINDOW / 2);
    }
    v.push(us);
}

/// The frames per second a source period implies, rounded.
fn source_fps(src_period_ns: Option<u64>) -> Option<u32> {
    src_period_ns
        .filter(|&p| p > 0)
        .map(|p| (1e9 / p as f64).round() as u32)
}

/// What the encoder reads, as the frame carries it: the payload and a dmabuf's modifier
/// (0 = LINEAR). Packed RGB in a dmabuf is converted on the encoder's GPU.
fn capture_path(frame: &crate::capture::CapturedFrame) -> (&'static str, Option<u64>) {
    match &frame.payload {
        pf_frame::FramePayload::Cpu(_) => ("cpu", None),
        pf_frame::FramePayload::Pixelless => ("pixelless", None),
        #[cfg(target_os = "linux")]
        pf_frame::FramePayload::Cuda(_) => ("cuda", None),
        #[cfg(target_os = "linux")]
        pf_frame::FramePayload::Dmabuf(d) => ("dmabuf", Some(d.modifier)),
        #[cfg(target_os = "windows")]
        pf_frame::FramePayload::D3d11(_) => ("d3d11", None),
        #[cfg(target_os = "macos")]
        pf_frame::FramePayload::PixelBuffer(_) => ("pixelbuffer", None),
    }
}

/// Tag a wave-boundary AU with [`USER_FLAG_RECOVERY_POINT`](punktfunk_core::packet::USER_FLAG_RECOVERY_POINT).
///
/// `ir_wave_pos` counts frames since the last IDR/wave start. An IDR re-phases it to 0 and is
/// itself a clean anchor, so it is never additionally marked. Every `period`-th non-IDR AU is a
/// boundary — the client lifts its post-loss freeze on the SECOND such mark.
fn mark_recovery_boundary(ir_wave_pos: &mut u32, is_keyframe: bool, period: u32) -> bool {
    if is_keyframe {
        *ir_wave_pos = 0;
        false
    } else {
        *ir_wave_pos += 1;
        if *ir_wave_pos >= period {
            *ir_wave_pos = 0;
            true
        } else {
            false
        }
    }
}

/// Escalated sessions flag on any net behind-frame; being escalated alone does not latch a cap.
fn encode_behind_cadence(escalated: bool, behind_score: u32, degrade_at: u32) -> bool {
    behind_score >= degrade_at || (escalated && behind_score > 0)
}

/// Observed source period, clamped to [interval, 4×]. No estimate yet keeps the interval.
fn cadence_budget(
    interval: std::time::Duration,
    src_period_ns: Option<u64>,
) -> std::time::Duration {
    match src_period_ns {
        Some(p) => std::time::Duration::from_nanos(p).clamp(interval, interval * 4),
        None => interval,
    }
}

/// The behind score at which pipelined retrieve escalates, for this frame interval.
fn escalate_at(interval: std::time::Duration) -> u32 {
    let ticks = ESCALATE_AFTER.as_nanos() / interval.as_nanos().max(1);
    (ticks.min(u128::from(u32::MAX)) as u32).max(ESCALATE_BEHIND_MIN)
}

/// Whether a tick's work, `tick` long from its grab, left the loop no room in `budget`, its
/// own period. The loop that sets its period fills it: a source the encoder throttles shows
/// the encoder's period, not its own. A loop that waits for its source, by a thirty-second
/// of the period or more, loses no frame, however near the frame interval its work came.
fn tick_fills(budget: std::time::Duration, tick: std::time::Duration) -> bool {
    tick + budget / 32 >= budget
}

/// Encode pressure from the host's submit+poll chain, not the consumed-frame clock: a chain at
/// the bottleneck still reads ≥80% of a budget it stretched. A tick that leaves room in the
/// loop's period is ready for the next frame however much of the budget the chain took, so
/// only a tick that `overran` ([`tick_fills`]) is pressure. Pipelined retrieve takes the wait
/// off the loop but blocks submit on the input copy, so its chain reads high while cadence
/// holds; there only a chain that fills the budget is pressure, or the escalation could
/// never unwind.
fn encode_chain_pressure(
    budget: std::time::Duration,
    chain_ns: u64,
    pipelined: bool,
    overran: bool,
) -> bool {
    let chain = u128::from(chain_ns);
    if pipelined {
        chain >= budget.as_nanos()
    } else {
        overran && chain.saturating_mul(5) >= budget.as_nanos().saturating_mul(4)
    }
}

impl super::state::Pipelining {
    /// Whether a behind score at the escalation line may escalate now. After a queue that
    /// bought no frames, none does while encode stays behind, nor for a backoff step after.
    fn may_escalate(&mut self, now: std::time::Instant) -> bool {
        if let Some((hold, behind)) = self.no_gain {
            if now.duration_since(behind) < hold {
                self.no_gain = Some((hold, now));
                return false;
            }
            self.no_gain = None;
        }
        true
    }
}

/// The wire flags of one access unit from what its encoder marked on it: picture, keyframe, the
/// recovery marks the client lifts its post-loss freeze on, and the shard-aligned layout, without
/// which a PyroWave client refuses the unit. Every screen of a session takes its flags here.
pub(super) fn unit_flags(
    keyframe: bool,
    recovery_point: bool,
    recovery_close: bool,
    recovery_anchor: bool,
    chunk_aligned: bool,
) -> u32 {
    use punktfunk_core::packet as wire;
    let marks = [
        (keyframe, u32::from(FLAG_SOF)),
        (recovery_point, wire::USER_FLAG_RECOVERY_POINT),
        (recovery_close, wire::USER_FLAG_RECOVERY_CLOSE),
        (recovery_anchor, wire::USER_FLAG_RECOVERY_ANCHOR),
        (chunk_aligned, wire::USER_FLAG_CHUNK_ALIGNED),
    ];
    let set = marks.iter().filter(|(on, _)| *on);
    set.fold(u32::from(FLAG_PIC), |flags, (_, bit)| flags | bit)
}

/// The first screen's [`unit_flags`], and its own recovery-wave state with them: the mark at each
/// boundary of the host's periodic refresh, and `wave_open`.
///
/// The single point where the encoder's answer to an RFI is visible, so the per-minute link
/// line is counted here: a clean anchor P, or the start of a wave (`recovery_point` without
/// `recovery_close`). The host's own periodic boundary marking is not a wave start. A wave's
/// close, or a keyframe in its place, ends `wave_open`.
#[allow(clippy::too_many_arguments)]
fn au_flags(
    caps: &crate::encode::EncoderCaps,
    ir_wave_pos: &mut u32,
    wave_open: &mut bool,
    keyframe: bool,
    recovery_point: bool,
    recovery_close: bool,
    recovery_anchor: bool,
    chunk_aligned: bool,
    acked: bool,
    link: &crate::link_health::LinkCounters,
) -> u32 {
    link.note_recovery_au(recovery_anchor, acked, recovery_point && !recovery_close);
    *wave_open = !keyframe && !recovery_close && (*wave_open || recovery_point);
    let boundary = caps.intra_refresh_recovery
        && caps.intra_refresh_period > 0
        && mark_recovery_boundary(ir_wave_pos, keyframe, caps.intra_refresh_period);
    unit_flags(
        keyframe,
        recovery_point || boundary,
        recovery_close,
        recovery_anchor,
        chunk_aligned,
    )
}

/// Source stamps on a display faster than the stream, moved onto the content's cadence
/// ([`pf_frame::pace::Restamp`]). Every ten seconds it logs how far each frame's gap moved
/// from the one before, on the producer's stamps and on the corrected ones.
#[cfg(target_os = "linux")]
pub(super) struct SourceStamps {
    restamp: pf_frame::pace::Restamp,
    change: pf_frame::pace::GapChange,
    tick_ns: u64,
    since: std::time::Instant,
}

#[cfg(target_os = "linux")]
impl SourceStamps {
    const REPORT_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

    pub(super) fn new(tick_ns: u64) -> Self {
        Self {
            restamp: pf_frame::pace::Restamp::new(tick_ns),
            change: pf_frame::pace::GapChange::default(),
            tick_ns,
            since: std::time::Instant::now(),
        }
    }

    fn apply(&mut self, pts_ns: u64) -> u64 {
        let out = self.restamp.apply(pts_ns);
        self.change.note(pts_ns, out);
        if self.since.elapsed() >= Self::REPORT_EVERY {
            let (raw, corrected) = self.change.take();
            tracing::info!(
                tick_us = self.tick_ns / 1000,
                raw_gap_change_us = raw / 1000,
                pts_gap_change_us = corrected / 1000,
                "source stamp cadence on a display faster than the stream"
            );
            self.since = std::time::Instant::now();
        }
        out
    }
}

impl StreamState {
    /// Grab the newest frame ([`grab_frame`]), run any recovery rung the capturer's ladder
    /// chose, and on a capture error rebuild ([`Self::on_capture_lost`]). `Ok(None)` ends the
    /// session cleanly.
    pub(super) fn capture_tick(&mut self) -> Result<Option<Tick>> {
        let measure = self.facts.perf || self.facts.stats.is_armed();
        let t_cap = std::time::Instant::now();
        let telemetry = self.live.enc.telemetry();
        if let Some(t) = &telemetry {
            self.shared
                .driver_dropped
                .store(t.dropped_total, Ordering::Relaxed);
        }
        let cap_result = grab_frame(&mut *self.live.capturer, &mut self.live.asks, telemetry);
        let cap_elapsed_us = t_cap.elapsed().as_micros() as u32;
        let cap_us = if measure { cap_elapsed_us } else { 0 };
        if self.stages_sampled() {
            push_stage(&mut self.diag.st_cap, cap_elapsed_us, self.facts.perf);
        }
        let mut was_reset = false;
        run_parked_stage(
            &mut *self.live.capturer,
            &mut self.live.asks,
            &mut *self.live.enc,
            &mut self.clock.watchdog,
            || was_reset = true,
        );
        if was_reset {
            self.clock.after_reset();
        }
        let mut repeat = false;
        match cap_result {
            Ok(Some(f)) => self.on_frame(f, t_cap),
            Ok(None) => {
                self.diag.diag_repeat += 1;
                repeat = true;
                // The source stalled past its own cadence: the estimate no longer describes it.
                self.src_period_ns = None;
            }
            Err(e) => {
                if !self.on_capture_lost(e)? {
                    return Ok(None);
                }
            }
        }
        Ok(Some(Tick {
            t_cap,
            cap_us,
            repeat,
            measure,
        }))
    }

    /// A fresh frame from the capturer: provenance bookkeeping, the stamp correction on a
    /// display faster than the stream, the source-cadence estimate, and the park re-arm.
    fn on_frame(&mut self, f: crate::capture::CapturedFrame, t_cap: std::time::Instant) {
        // Only a real SOURCE frame is evidence of source progress: a cursor-only regeneration
        // re-encodes the previous desktop image at a new pointer position. It is sent like any
        // frame but never feeds the cadence estimate, new-frame diagnostics, or capture-rebuild
        // reset: regens over one stashed texture would make a dead path look healthy.
        let source = f.provenance.origin == pf_frame::FrameOrigin::Source;
        let last = std::mem::replace(&mut self.live.frame, f);
        // Under the driver's own stamp: a restamp moves the frame off the key its pose has.
        if source && let Some(vr) = self.vr.as_mut() {
            vr.on_frame(&self.live.frame, Some(last));
        }
        #[cfg(target_os = "linux")]
        if source && let Some(s) = self.live.restamp.as_mut() {
            self.live.frame.pts_ns = s.apply(self.live.frame.pts_ns);
        }
        if source {
            self.diag.diag_new += 1;
        } else {
            self.diag.diag_regen += 1;
        }
        // Source-cadence estimate: `t_cap` on the frame-driven path is taken right after
        // `wait_arrival` wakes, so real-frame deltas track the game's actual delivery spacing.
        // Deltas past 8×interval are a gap/hitch (mid-rebuild, alt-tab), not cadence — skipped.
        if source {
            if let Some(prev) = self.last_real_cap {
                let d = t_cap.duration_since(prev).as_nanos() as u64;
                if d <= self.live.geometry.interval().as_nanos() as u64 * 8 {
                    self.src_period_ns = Some(match self.src_period_ns {
                        Some(e) => (e as i64 + (d as i64 - e as i64) / 8) as u64,
                        None => d,
                    });
                }
            }
            self.last_real_cap = Some(t_cap);
        }
        // Re-arm the park schedule for a (re)built display: pin the seat pointer to the
        // streamed surface (see `park_seat_pointer`). Not on a pointer seat of its own
        // (gamescope): the nested seat owns the pointer, read from XFixes wherever it sits.
        #[cfg(target_os = "linux")]
        if !self.display.compositor.pointer().has_own_seat()
            && self.display.parked_display
                != Some((self.live.cur_node_id, self.live.cur_display_gen))
        {
            self.display.parked_display = Some((self.live.cur_node_id, self.live.cur_display_gen));
            self.display.park_attempts = 0;
            self.display.next_park_at = std::time::Instant::now();
            self.display.moves_at_arm = self.facts.counters.pointer_moves.load(Ordering::Relaxed);
        }
    }

    /// Every 2 s under `PUNKTFUNK_PERF`: the new/repeat/regen split and the stage percentiles.
    pub(super) fn log_diag(&mut self) {
        if !(self.facts.perf && self.diag.diag_at.elapsed() >= std::time::Duration::from_secs(2)) {
            return;
        }
        let secs = self.diag.diag_at.elapsed().as_secs_f64();
        tracing::info!(
            new_fps = format!("{:.0}", self.diag.diag_new as f64 / secs),
            repeat_fps = format!("{:.0}", self.diag.diag_repeat as f64 / secs),
            regen_fps = format!("{:.0}", self.diag.diag_regen as f64 / secs),
            "capture diag: NEW frames from the source vs REPEATS vs cursor REGENS (low new_fps \
             at high send rate ⇒ the source isn't producing frames, not an encode stall; \
             regens alone are a cursor over a frozen image)"
        );
        self.log_stage_perf();
        self.diag.diag_new = 0;
        self.diag.diag_repeat = 0;
        self.diag.diag_regen = 0;
        self.diag.diag_at = std::time::Instant::now();
    }

    /// The stage histograms take samples under `PUNKTFUNK_PERF`, and in an adaptive session
    /// until the first degraded verdict has logged them.
    fn stages_sampled(&self) -> bool {
        self.facts.perf || (self.diag.stages_owed && self.pipelining.adaptive)
    }

    /// The stage percentiles over the histograms' window, which then starts over. Under
    /// `PUNKTFUNK_PERF` the headroom's last answer follows them.
    fn log_stage_perf(&mut self) {
        let wait_max = self.diag.st_wait.iter().copied().max().unwrap_or(0);
        tracing::info!(
            queue_us_p50 = percentile(&mut self.diag.st_queue, 0.50),
            queue_us_p99 = percentile(&mut self.diag.st_queue, 0.99),
            cap_us_p50 = percentile(&mut self.diag.st_cap, 0.50),
            cap_us_p99 = percentile(&mut self.diag.st_cap, 0.99),
            submit_us_p50 = percentile(&mut self.diag.st_submit, 0.50),
            submit_us_p99 = percentile(&mut self.diag.st_submit, 0.99),
            wait_us_p50 = percentile(&mut self.diag.st_wait, 0.50),
            wait_us_p99 = percentile(&mut self.diag.st_wait, 0.99),
            wait_us_max = wait_max,
            "stage perf (µs/call): queue=delivery→submit cap=try_latest(ring+convert) submit=encode_picture wait=lock_bitstream(sched+ASIC)"
        );
        self.diag.st_cap.clear();
        self.diag.st_submit.clear();
        self.diag.st_wait.clear();
        self.diag.st_queue.clear();
        if let Some(room) = self.diag.room.filter(|_| self.facts.perf) {
            tracing::info!(
                zone = ?room.zone,
                live_kbps = self.live.bitrate_kbps,
                limit_kbps = room.limit_kbps,
                full_us_p50 = room.full_us.map(|f| f.0),
                full_us_p90 = room.full_us.map(|f| f.1),
                floor_us = room.floor_us,
                idle_us = room.idle_us,
                line_us = room.line_us,
                pipelined = self.pipelining.pipelined_active,
                behind_score = self.pipelining.behind_score,
                "encode headroom (µs): full=frames that used their allowance at this rate"
            );
        }
    }

    /// Submit this tick's frame (or wait on the driver's owed AUs), then poll every ready AU
    /// into the send thread. An encoder still full after a poll skips the tick. A new frame
    /// the skip left unsent is still new at the next submit, not a repeat. `Continue` = the
    /// submit failed and the tick is spent on the backoff; `Break` = the send thread is gone.
    pub(super) fn encode_and_send(&mut self, tick: Tick) -> Result<Flow> {
        self.encode_chain_ns = 0;
        self.pipelining.submission_blocked = false;
        if !self.live.enc.can_submit() {
            if let Some(stamps) = self.tick_stamps {
                match self.drain_ready(&stamps)? {
                    Flow::Next => {}
                    spent => return Ok(spent),
                }
            }
            if !self.live.enc.can_submit() {
                self.pipelining.queued = true;
                self.pipelining.submission_blocked = true;
                self.frame_unsent |= !tick.repeat;
                self.advance_encode_tick();
                return Ok(Flow::Next);
            }
        }
        let Tick {
            t_cap: _,
            cap_us,
            repeat,
            measure,
        } = tick;
        let repeat = repeat && !std::mem::take(&mut self.frame_unsent);
        let hdr_meta = self
            .live
            .capturer
            .colour()
            .hdr_meta
            .map(|m| self.facts.terms.client_hdr().unwrap_or(m));
        self.live.enc.set_hdr_meta(hdr_meta);
        if hdr_meta != self.last_hdr_meta {
            self.last_hdr_meta = hdr_meta;
            self.hdr_meta_owed = true;
        }
        let submit_ns = now_ns();
        // SyntheticCapturer counts from 0, not the epoch — fall back to "now".
        let age_ns = submit_ns.saturating_sub(self.live.frame.pts_ns);
        let plausible = self.live.frame.pts_ns > 0
            && self.live.frame.pts_ns <= submit_ns
            && age_ns < 10_000_000_000;
        let (capture_ns, queue_us) = if !repeat && plausible {
            (self.live.frame.pts_ns, (age_ns / 1000) as u32)
        } else {
            (submit_ns, 0)
        };
        let stages = self.stages_sampled();
        if stages && !repeat {
            push_stage(&mut self.diag.st_queue, queue_us, self.facts.perf);
        }
        let t_submit = std::time::Instant::now();
        let wire_index = self
            .clock
            .au_seq
            .wrapping_add(self.clock.inflight.len() as u32);
        // A pixel-less frame's encoder (the Windows driver) already holds `owed` access units —
        // waited for after a fresh frame, never on a repeat; every other backend takes this
        // tick's frame.
        let au_wait = if repeat {
            t_submit
        } else {
            t_submit + self.live.geometry.interval()
        };
        let owed = crate::send_pacing::owed_aus(&self.live.frame, &mut *self.live.enc, au_wait);
        // Every backend gets the floor and the confirmations, the pixel-less driver encoder
        // too: without the floor the driver's AMF/QSV/NVENC keep referencing frames the client
        // never confirmed, and without the confirmations a late loss report finds no anchor.
        let acked = self.shared.acked.load(Ordering::Relaxed);
        let floor = self.loss_mode.floor(
            self.shared.lossy_window.swap(false, Ordering::Relaxed),
            acked,
            wire_index,
            t_submit,
        );
        self.live
            .enc
            .note_confirmed(super::recovery::confirmed(acked));
        self.live.enc.set_reference_floor(floor);
        self.live
            .enc
            .set_wave_heals(!self.shared.no_wave.load(Ordering::Relaxed));
        let submitted = match owed {
            Some(_) => Ok(()),
            None => self.live.enc.submit_indexed(&self.live.frame, wire_index),
        };
        if let Err(e) = submitted {
            if self.leave_vr_range(&e)? {
                return Ok(Flow::Continue);
            }
            let mut was_reset = false;
            let backoff = on_submit_error(
                &mut self.clock.watchdog,
                e,
                self.live.geometry.interval(),
                || reset_stalled_encoder(&mut *self.live.enc, || was_reset = true),
            )?;
            if was_reset {
                self.clock.after_reset();
            }
            self.next = std::time::Instant::now() + backoff;
            std::thread::sleep(backoff);
            return Ok(Flow::Continue);
        }
        let submit_elapsed = t_submit.elapsed();
        // `inflight` does not hold this frame yet.
        self.pipelining.queued = self.clock.inflight.len() >= 2 || !self.live.enc.can_submit();
        let submit_us = if measure {
            submit_elapsed.as_micros() as u32
        } else {
            0
        };
        if stages {
            let us = submit_elapsed.as_micros() as u32;
            push_stage(&mut self.diag.st_submit, us, self.facts.perf);
        }
        self.advance_encode_tick();
        for _ in 0..owed.unwrap_or(1) {
            self.clock
                .inflight
                .push_back((capture_ns, submit_ns, repeat));
        }
        if let Some(vr) = self.vr.as_mut() {
            vr.submitted(self.live.frame.pts_ns);
        }
        let stamps = Stamps {
            queue_us,
            cap_us,
            submit_us,
            submit_elapsed,
            repeat,
            measure,
            owed: owed.is_some(),
        };
        self.tick_stamps = Some(stamps);
        self.drain_ready(&stamps)
    }

    /// Move `next` one interval on: from now on the frame-driven path, else along the grid.
    /// A tick a full encoder skipped moves it too.
    fn advance_encode_tick(&mut self) {
        self.next = if frame_driven_enabled() && self.live.capturer.feed().is_some() {
            std::time::Instant::now() + self.live.geometry.interval()
        } else {
            self.next + self.live.geometry.interval()
        };
    }

    /// Poll every ready AU into the send thread, then watch for a stall. `Continue` = the
    /// encoder is another one and the held frame not for it; `Break` = the send thread is gone.
    pub(super) fn drain_ready(&mut self, stamps: &Stamps) -> Result<Flow> {
        let mut send_gone = false;
        let mut poll_err: Option<anyhow::Error> = None;
        while !self.clock.inflight.is_empty() {
            if self.facts.streamed_wire && self.live.enc.supports_chunked_poll() {
                match self.poll_chunked(stamps) {
                    Polled::Au => continue,
                    Polled::Nothing => break,
                    Polled::SendGone => {
                        send_gone = true;
                        break;
                    }
                    Polled::Failed(e) => {
                        poll_err = Some(e);
                        break;
                    }
                }
            }
            match self.poll_whole(stamps) {
                Polled::Au => {}
                Polled::Nothing => break,
                Polled::SendGone => {
                    send_gone = true;
                    break;
                }
                Polled::Failed(e) => {
                    poll_err = Some(e);
                    break;
                }
            }
        }
        if send_gone {
            // The send thread ended, or stopped taking while the loop was leaving: the session
            // ending. Otherwise it died on an error it logged, which is not a clean end.
            if !self.leaving() {
                anyhow::bail!("video send thread stopped");
            }
            return Ok(Flow::Break);
        }
        self.check_encode_stall(poll_err)
    }

    /// One more AU is with the send thread. The first one is the session's first frame.
    fn count_sent(&mut self) {
        if self.sent == 0 {
            self.facts.life.first_frame();
        }
        self.sent += 1;
    }

    /// Logs what the session's first AU settles: a chroma other than the client was told
    /// ([`check_chroma`](super::pipeline::check_chroma)), and on a codec with slices how many it
    /// was `cut` into beside the count the client asked for. A no-op after that AU.
    fn log_first_au(&self, cut: u32) {
        if self.sent != 0 {
            return;
        }
        super::pipeline::check_chroma(&*self.live.enc, &self.plan);
        if cut > 0 {
            tracing::info!(
                asked = self.facts.terms.slices,
                cut,
                codec = self.plan.codec.label(),
                "slices per picture"
            );
        }
    }

    /// Fold the time this AU spent waiting on the encoder into the tick's longest submit+poll
    /// chain — the backend-neutral pressure input `adapt_to_cadence` reads. `waited` is the
    /// poll calls alone: on the chunked path the sends between them are the wire's cost, not
    /// the encoder's. Driver-owned AUs carry no host submit, so they never count.
    fn note_encode_chain(&mut self, st: &Stamps, waited: std::time::Duration) {
        if st.owed {
            return;
        }
        self.encode_chain_ns = self.encode_chain_ns.max(
            st.submit_elapsed
                .saturating_add(waited)
                .as_nanos()
                .min(u128::from(u64::MAX)) as u64,
        );
    }

    /// The AU-level fields for the AU just taken, from its `inflight` stamps
    /// `(capture, submit, repeat)`. On the driver the host submits nothing: the stages are
    /// the driver's own, and its per-AU present time (`pts_ns`) beats the tick's clock, which
    /// would give every AU of a burst the same one.
    fn au_meta(
        &self,
        st: &Stamps,
        (cap_ns, sub_ns, repeat): (u64, u64, bool),
        pts_ns: u64,
        flags: u32,
        wait_us: u32,
    ) -> AuMeta {
        let d = if st.owed {
            driver_stages(&*self.live.enc)
        } else {
            AuStages::host((now_ns().saturating_sub(sub_ns) / 1000) as u32, st.queue_us)
        };
        AuMeta {
            capture_ns: if st.owed && pts_ns > 0 {
                pts_ns
            } else {
                cap_ns
            },
            epoch: self.live.epoch,
            stream: 0,
            flags,
            frame_index: self.clock.au_seq,
            encode_us: d.encode_us,
            queue_us: d.queue_us,
            cap_us: st.cap_us,
            submit_us: st.submit_us,
            wait_us,
            service_us: None,
            held: false,
            qp: None,
            repeat: d.repeat.unwrap_or(repeat),
            was_measured: st.measure,
            driver: d.driver,
        }
    }

    /// The live encoder answered with an access unit. The rebuild budget is whole again once the
    /// live capture has delivered too: a capture whose encoder stays silent is rebuilt a bounded
    /// number of times, and so is one that dies after the frame it was built on.
    fn on_au(&mut self) {
        self.clock.watchdog.on_au();
        if self.last_real_cap.is_some() {
            self.capture_rebuilds = 0;
        }
    }

    /// The access unit just polled goes out under the index its encoder pinned to it, from one
    /// that numbers its own. Such an encoder leaves the index of a frame it dropped unused, and
    /// the client reads that gap as the loss it is.
    fn follow_wire_index(&mut self) {
        if let Some(index) = self.live.enc.wire_index() {
            self.clock.au_seq = index;
        }
    }

    /// Stream one AU's chunks as they land; an AU in one chunk goes out whole. `Au` = a whole
    /// AU went out (the caller polls again while owed frames remain); `Nothing` = the encoder
    /// has no more output this tick.
    fn poll_chunked(&mut self, st: &Stamps) -> Polled {
        let t_wait = std::time::Instant::now();
        let mut waited = std::time::Duration::ZERO;
        let mut first_chunk_us = 0u32;
        let mut flags = 0u32;
        let (mut bytes, mut keyframe) = (0usize, false);
        let mut slices_cut = 0;
        loop {
            let t_poll = std::time::Instant::now();
            let polled = self.live.enc.poll_chunk();
            waited += t_poll.elapsed();
            self.note_encode_chain(st, waited);
            let c = match polled {
                Ok(Some(c)) => c,
                Ok(None) => return Polled::Nothing,
                Err(e) => return Polled::Failed(e),
            };
            self.on_au();
            // A FIRST while the previous AU's LAST never came (the driver dropped its
            // tail, or a reset abandoned it): close that frame on the wire first, or
            // this AU is spliced onto a truncated prefix under its own flags.
            if c.first && self.clock.wire_frame_open {
                if self.clock.inflight.len() > 1 {
                    self.clock.inflight.pop_front();
                }
                self.clock.au_seq = self.clock.au_seq.wrapping_add(1);
            }
            self.clock.wire_frame_open = !c.last;
            bytes += c.data.len();
            // A chunk ends on a NAL boundary: the chunks' counts add up to the AU's.
            if self.sent == 0 {
                slices_cut += slice_count(self.plan.codec, &c.data);
            }
            if c.first {
                self.follow_wire_index();
                keyframe = c.keyframe;
                first_chunk_us = t_wait.elapsed().as_micros() as u32;
                let caps = self.live.enc.caps();
                flags = au_flags(
                    &caps,
                    &mut self.ir_wave_pos,
                    &mut self.wave_open,
                    c.keyframe,
                    c.recovery_point,
                    c.recovery_close,
                    c.recovery_anchor,
                    c.chunk_aligned,
                    self.loss_mode.is_on(),
                    &self.facts.counters.link,
                );
                if c.keyframe {
                    self.clock.keyframe_out();
                }
                self.send_hdr_meta(c.keyframe);
                self.facts.bringup.mark("first_au");
            }
            let last = c.last;
            let inflight = *self.clock.inflight.front().expect("inflight non-empty");
            let wait_total_us = t_wait.elapsed().as_micros() as u32;
            let wait_us = if st.measure { wait_total_us } else { 0 };
            let mut meta = self.au_meta(st, inflight, c.pts_ns, flags, wait_us);
            if last {
                // The polls alone: the sends between the chunks are the wire's time.
                meta.service_us = self.note_service(st, waited, bytes, keyframe);
                meta.qp = self.count_qp(meta.repeat);
            }
            let encode_us = meta.encode_us;
            let msg = ChunkMsg {
                data: if last {
                    self.au_tail(c.data, c.pts_ns)
                } else {
                    c.data
                },
                first: c.first,
                last,
                meta,
            };
            if !self.send.send(msg.into_msg(), || self.leaving()) {
                return Polled::SendGone;
            }
            if last {
                self.log_first_au(slices_cut);
                self.clock.inflight.pop_front();
                self.clock.au_seq = self.clock.au_seq.wrapping_add(1);
                self.count_sent();
                self.au_done_ns = now_ns();
                if self.stages_sampled() {
                    push_stage(&mut self.diag.st_wait, wait_total_us, self.facts.perf);
                }
                if self.facts.perf && self.sent % 120 == 0 {
                    tracing::info!(
                        first_slice_us = first_chunk_us,
                        encode_us,
                        "streamed AU (sampled): first slice handed to send at \
                         first_slice_us; encode finished at encode_us"
                    );
                }
                return Polled::Au;
            }
        }
    }

    /// The average quantizer of the frame just polled, counted into the minute's window. `None`
    /// for a repeat of an unchanged picture, which the window leaves out.
    fn count_qp(&self, repeat: bool) -> Option<u8> {
        let qp = self.live.enc.last_avg_qp().filter(|_| !repeat)?;
        let counts = &self.facts.counters.encoder_qp;
        Some(counts.add(self.plan.codec.bit(), qp))
    }

    /// Poll one whole AU into the send thread. A frame the encoder dropped is no longer owed.
    fn poll_whole(&mut self, st: &Stamps) -> Polled {
        let t_wait = std::time::Instant::now();
        let polled = self.live.enc.poll();
        let wait_elapsed = t_wait.elapsed();
        self.note_encode_chain(st, wait_elapsed);
        let wait_us = if st.measure {
            wait_elapsed.as_micros() as u32
        } else {
            0
        };
        if self.stages_sampled() {
            let us = wait_elapsed.as_micros() as u32;
            push_stage(&mut self.diag.st_wait, us, self.facts.perf);
        }
        let au = match polled {
            Ok(Some(au)) => au,
            Ok(None) => return Polled::Nothing,
            Err(e) if e.is::<crate::encode::FrameDropped>() => {
                self.clock.inflight.pop_front();
                return Polled::Au;
            }
            Err(e) => return Polled::Failed(e),
        };
        self.on_au();
        self.follow_wire_index();
        let inflight = self.clock.inflight.pop_front().expect("inflight non-empty");
        // From this frame's submit returning, or from the frame before it leaving, to now.
        // Sync retrieve waited that long in `poll`; pipelined, the input copy is not in it.
        let done_ns = now_ns();
        let submitted_ns = inflight.1 + st.submit_elapsed.as_nanos() as u64;
        let began_ns = submitted_ns.max(std::mem::replace(&mut self.au_done_ns, done_ns));
        let encoding = std::time::Duration::from_nanos(done_ns.saturating_sub(began_ns));
        let service_us = self.note_service(st, encoding, au.data.len(), au.keyframe);
        let held = began_ns > submitted_ns;
        let caps = self.live.enc.caps();
        let flags = au_flags(
            &caps,
            &mut self.ir_wave_pos,
            &mut self.wave_open,
            au.keyframe,
            au.recovery_point,
            au.recovery_close,
            au.recovery_anchor,
            au.chunk_aligned,
            self.loss_mode.is_on(),
            &self.facts.counters.link,
        );
        if au.keyframe {
            self.clock.keyframe_out();
        }
        self.send_hdr_meta(au.keyframe);
        if self.sent == 0 {
            self.log_first_au(slice_count(self.plan.codec, &au.data));
        }
        let mut meta = AuMeta {
            service_us,
            held,
            ..self.au_meta(st, inflight, au.pts_ns, flags, wait_us)
        };
        meta.qp = self.count_qp(meta.repeat);
        let msg = FrameMsg {
            meta,
            data: self.au_tail(au.data, au.pts_ns),
        };
        self.facts.bringup.mark("first_au");
        if !self.send.send(SendMsg::Frame(msg), || self.leaving()) {
            return Polled::SendGone;
        }
        self.clock.au_seq = self.clock.au_seq.wrapping_add(1);
        self.count_sent();
        Polled::Au
    }

    /// One access unit's service time to the headroom, and back for the host's rule: the input
    /// copy and `encoding`, the encoder's time on that frame alone. Together they are what the
    /// frame takes of the loop in sync retrieve. Not the driver's access units, whose stages are
    /// its own. Not a repeat of the last picture, which costs less than any frame. Not a
    /// pipelined retrieve that rings no wake: its access units reach the loop a tick late.
    fn note_service(
        &mut self,
        st: &Stamps,
        encoding: std::time::Duration,
        bytes: usize,
        keyframe: bool,
    ) -> Option<u32> {
        if st.owed || st.repeat || (self.pipelining.pipelined_active && !self.au_rings) {
            return None;
        }
        let service = encoding.saturating_add(st.submit_elapsed);
        let us = service.as_micros().min(u128::from(u32::MAX)) as u32;
        let bytes = bytes.min(u32::MAX as usize) as u32;
        self.headroom
            .note_au(bytes, us, keyframe, std::time::Instant::now());
        Some(us)
    }

    /// The last bytes of an AU on stream 0, whose encoder echoed `pts_ns`: in a VR session they
    /// end in the frame's trailer ([`super::vr::VrSession::seal`]). Every AU of stream 0 that
    /// leaves, whole or as its last chunk, goes through here.
    fn au_tail(&mut self, mut data: Vec<u8>, pts_ns: u64) -> Vec<u8> {
        if let Some(vr) = self.vr.as_mut() {
            vr.seal(&mut data, pts_ns);
        }
        data
    }

    /// HDR metadata rides a datagram on every keyframe, and on the first AU after it changes.
    fn send_hdr_meta(&mut self, keyframe: bool) {
        let Some(m) = self.last_hdr_meta else {
            return;
        };
        if keyframe || self.hdr_meta_owed {
            let _ = self
                .facts
                .conn
                .send_datagram(punktfunk_core::quic::encode_hdr_meta_datagram(
                    &crate::encode::hdr_meta_to_wire(m),
                ));
            self.hdr_meta_owed = false;
        }
    }

    /// A stop or the link's close: the loop is leaving, so a hand-off waits for neither.
    pub(super) fn leaving(&self) -> bool {
        self.facts.life.stopping() || self.facts.conn.close_reason().is_some()
    }

    /// A poll failure, or owed frames with no AU for the stall window: reset the encoder in place
    /// and wait out the backoff. The clock drops what it owed after the reset has returned.
    /// `Continue` = a VR session went back to the range before instead
    /// ([`Self::leave_vr_range`]).
    fn check_encode_stall(&mut self, poll_err: Option<anyhow::Error>) -> Result<Flow> {
        let (owed, interval) = (self.clock.inflight.len(), self.live.geometry.interval());
        let watchdog = &self.clock.watchdog;
        let failed = match &poll_err {
            Some(e) => Some(anyhow::anyhow!("poll failed: {e:#}")),
            None => watchdog.stalled(owed, 1, interval).map(anyhow::Error::msg),
        };
        if let Some(e) = failed
            && self.leave_vr_range(&e)?
        {
            return Ok(Flow::Continue);
        }
        let mut was_reset = false;
        let stalled =
            self.clock
                .watchdog
                .on_stall(owed, interval, poll_err, &mut *self.live.enc, || {
                    was_reset = true
                })?;
        if was_reset {
            self.clock.after_reset();
        }
        if let Some(backoff) = stalled {
            // The reset's backoff, as a failed submit takes it: a poll that fails again at once
            // must not spend the whole budget in as many ticks.
            self.next = std::time::Instant::now() + backoff;
            std::thread::sleep(backoff);
        }
        Ok(Flow::Next)
    }

    /// Once a tick, after its access units: the headroom's answer, then the retrieve switch.
    ///
    /// The headroom ([`punktfunk_core::abr::headroom`]) says how far a climb may go
    /// ([`Self::judge_headroom`]). Pipelined retrieve answers an encoder that loses frames:
    /// a behind score at the escalation line escalates, after the encoder's idle engine was
    /// tried once ([`crate::encode::Encoder::widen`]). So do frames that outlast
    /// the loop's period on an encoder that rings: its poll gives up before such a frame is
    /// done, the loop stays on cadence, and the score never rises. It is wound back after
    /// [`DEESCALATE_CLEAN`] on cadence that sync retrieve would have fitted, with a growing
    /// backoff. `t_cap` is this tick's grab: a tick that leaves room in the loop's period
    /// ([`tick_fills`]) is not behind, and one a full encoder skipped is.
    ///
    /// A pipelined retrieve whose submits stay `queued` for [`QUEUED_RUN`] is held to one frame
    /// in flight, as sync retrieve is, with no session change. The queue costs latency on
    /// every frame, and only one frame in flight shows what it bought ([`Self::judge_retrieve`]).
    ///
    /// While encode is behind cadence no climb is granted, whatever the cause, and for
    /// [`VERDICT_HOLD`] after; PyroWave's climbs go on ([`Self::behind_holds_climbs`]). The
    /// flips are logged ([`Self::log_cadence_flip`]). With `PUNKTFUNK_IDD_ADAPTIVE` off only
    /// the headroom runs. So it does while a VR range's new encoder has sent nothing: an
    /// escalation would outlast that encoder ([`Self::leave_vr_range`]).
    pub(super) fn adapt_to_cadence(&mut self, t_cap: std::time::Instant) {
        let now = std::time::Instant::now();
        let room = self.judge_headroom(now);
        let opening = self.vr.as_ref().is_some_and(|vr| vr.opening());
        let p = &mut self.pipelining;
        p.depth_frames += 1;
        if !p.adaptive || p.depth_frames <= CADENCE_WARMUP_FRAMES || opening {
            self.publish_encode_limit(&room, false);
            return;
        }
        self.diag
            .chain
            .push((self.encode_chain_ns / 1_000).min(u64::from(u32::MAX)) as u32);
        let interval = self.live.geometry.interval();
        let budget = cadence_budget(interval, self.src_period_ns);
        let escalate_at = escalate_at(interval);
        let schedule_behind = now >= self.next + (budget - interval);
        let encode_pressure = p.submission_blocked
            || encode_chain_pressure(
                budget,
                self.encode_chain_ns,
                p.pipelined_active && !p.held_to_one,
                tick_fills(budget, t_cap.elapsed()),
            );
        let behind = schedule_behind || encode_pressure;
        p.behind_score = if behind {
            (p.behind_score + 1).min(escalate_at * 3)
        } else {
            p.behind_score.saturating_sub(1)
        };
        if p.behind_score >= escalate_at / 2 {
            p.degraded_at = Some(now);
        }
        let escalated = p.pipelined_active || p.deescalating;
        let degraded =
            encode_behind_cadence(escalated && !p.held_to_one, p.behind_score, escalate_at / 2)
                || p.degraded_at
                    .is_some_and(|t| now.duration_since(t) < VERDICT_HOLD);
        self.publish_encode_limit(&room, degraded);
        if degraded != self.diag.was_degraded {
            self.log_cadence_flip(degraded, encode_pressure, budget);
            self.diag.was_degraded = degraded;
        }
        let p = &mut self.pipelining;
        let in_run = if p.pipelined_active && !p.held_to_one {
            p.queued
        } else {
            p.behind_score > 0
        };
        if in_run {
            let run = p.run.get_or_insert(super::state::Run {
                began: now,
                mark: (now, self.sent),
                best_fps: 0.0,
            });
            let secs = now.duration_since(run.mark.0).as_secs_f64();
            if secs >= RATE_WINDOW.as_secs_f64() {
                let fps = self.sent.saturating_sub(run.mark.1) as f64 / secs;
                run.best_fps = run.best_fps.max(fps);
                run.mark = (now, self.sent);
            }
        } else {
            p.run = None;
        }
        if p.deescalating {
            if !self.live.enc.set_pipelined(false) {
                p.deescalating = false;
                p.pipelined_active = false;
                p.pipeline_asked = false;
                p.held_to_one = false;
                (p.run, p.queued_fps, p.verdict_fps) = (None, None, None);
                tracing::info!(
                    "encoder pipelined retrieve de-escalated — sync retrieve (and \
                     sub-frame streaming, where armed) restored; re-monitoring cadence"
                );
                p.behind_score = 0;
                p.depth_frames = 0;
                p.clean_since = None;
            }
        } else if (p.behind_score >= escalate_at
            || (self.au_rings && self.headroom.sync_misses(now, budget)))
            && !p.pipeline_asked
            && p.may_escalate(now)
        {
            // An idle engine costs no latency, and the queue below ends sub-frame chunks too.
            let asked = std::mem::replace(&mut p.widen_asked, true);
            if !asked && self.live.enc.widen() == crate::encode::Widened::Yes {
                tracing::info!(
                    "encode can't hold cadence — the encoder's idle engine took part of each \
                     frame; re-monitoring cadence"
                );
                p.behind_score = 0;
                p.depth_frames = 0;
                return;
            }
            p.pipeline_asked = true;
            p.pipelined_active = self.live.enc.set_pipelined(true);
            p.run = None;
            // Pipelined, a clean run does not show that sync retrieve would hold, and a
            // wind-back that does not hold falls behind before it escalates again.
            p.deescalate_not_before = p
                .deescalate_not_before
                .max(Some(now + DEESCALATE_BACKOFF_START));
            if p.pipelined_active {
                tracing::info!(
                    "encoder pipelined retrieve escalated — encode can't hold cadence; \
                     the encode wait moves off the loop until cadence holds clean \
                     (latency trade for throughput)"
                );
            }
            p.behind_score = 0;
            p.clean_since = None;
        } else if escalated {
            // An encoder that rings no wake shows no service time while pipelined: there a
            // run on cadence is all there is to go by.
            let fits = !self.au_rings || self.headroom.sync_fits(now) == Some(true);
            p.clean_since = (!behind && fits).then(|| p.clean_since.unwrap_or(now));
            self.judge_retrieve(now, escalate_at);
            let p = &mut self.pipelining;
            if p.clean_since
                .is_some_and(|t| now.duration_since(t) >= DEESCALATE_CLEAN)
                && p.deescalate_not_before.is_none_or(|t| now >= t)
            {
                p.clean_since = None;
                p.deescalate_not_before = Some(now + p.deescalate_backoff);
                p.deescalate_backoff = (p.deescalate_backoff * 5).min(DEESCALATE_BACKOFF_MAX);
                tracing::info!(
                    "cadence held clean while escalated — winding the pipelined \
                     retrieve back (latency recovery)"
                );
                p.deescalating = true;
            }
        }
    }

    /// Read the headroom for this tick. A client's rate change reaches the headroom here, a
    /// tick's access units after the encoder took it. Pipelined on an encoder that rings no wake,
    /// the headroom is shown no frame ([`Self::note_service`]): it holds no climb for want
    /// of them there, and cadence alone refuses.
    fn judge_headroom(
        &mut self,
        now: std::time::Instant,
    ) -> punktfunk_core::abr::headroom::Outcome {
        use punktfunk_core::abr::headroom::Zone;
        self.note_headroom_rate();
        let mut out = self.headroom.tick(now);
        let unseen = self.pipelining.pipelined_active && !self.au_rings;
        if unseen && out.zone == Zone::NoEvidence {
            (out.limit_kbps, out.zone) = (u32::MAX, Zone::Open);
        }
        self.diag.room = Some(out);
        // One line per zone change, a second apart at the least: a rate at the line's edge
        // changes zone tick by tick.
        let logged = self.diag.zone;
        let due = logged.is_none_or(|(zone, at)| {
            zone != out.zone && now.duration_since(at) >= std::time::Duration::from_secs(1)
        });
        if due && (logged.is_some() || out.zone != Zone::Open) {
            self.diag.zone = Some((out.zone, now));
            tracing::info!(
                zone = ?out.zone,
                live_kbps = self.live.bitrate_kbps,
                limit_kbps = out.limit_kbps,
                full_us_p50 = out.full_us.map(|f| f.0),
                full_us_p90 = out.full_us.map(|f| f.1),
                floor_us = out.floor_us,
                idle_us = out.idle_us,
                line_us = out.line_us,
                "encode headroom: where full frames at this rate stand in the frame interval"
            );
        }
        out
    }

    /// Whether encode behind cadence refuses this session's climbs. PyroWave's encode time
    /// follows the GPU's load and hardly its rate, so a refused climb gives its encoder
    /// nothing back and costs the picture.
    fn behind_holds_climbs(&self) -> bool {
        self.facts.terms.codec != crate::encode::Codec::PyroWave
    }

    /// What a `SetBitrate` resolves against: the headroom's limit, or the live rate while
    /// encode is behind cadence and that holds climbs ([`Self::behind_holds_climbs`]).
    fn publish_encode_limit(&self, room: &punktfunk_core::abr::headroom::Outcome, behind: bool) {
        use punktfunk_core::abr::headroom::Held;
        let (limit, unproven) = if behind && self.behind_holds_climbs() {
            (self.live.bitrate_kbps, true)
        } else {
            (room.limit_kbps, room.held == Held::Unproven)
        };
        self.shared
            .encode_limit_kbps
            .store(limit, Ordering::Relaxed);
        self.shared
            .encode_unproven
            .store(unproven, Ordering::Relaxed);
    }

    /// Judge the escalated retrieve: whether its queue buys frames.
    ///
    /// A standing queue is held to one frame in flight, and one frame in flight is measured
    /// over its first second behind. The queue returns only where it delivered [`KEEP_GAIN`]
    /// more. The verdict holds until the rate moves [`LOAD_CHANGE`] from it. A queue rate
    /// older than [`VERDICT_WINDOW`] decides nothing, and the queue returns to be measured.
    fn judge_retrieve(&mut self, now: std::time::Instant, escalate_at: u32) {
        let p = &mut self.pipelining;
        if p.held_to_one && p.behind_score >= escalate_at {
            if let Some((_, behind)) = p.no_gain.as_mut() {
                *behind = now;
            }
        }
        let Some((age, rate)) = p
            .run
            .as_ref()
            .map(|run| (now.duration_since(run.began), run.best_fps))
        else {
            return;
        };
        // One frame in flight, being measured.
        if let Some((queued_fps, at)) = p.queued_fps.filter(|_| age >= RATE_WINDOW) {
            p.queued_fps = None;
            p.run = None;
            let fresh = now.duration_since(at) <= VERDICT_WINDOW;
            let returns = !fresh || rate * KEEP_GAIN <= queued_fps;
            tracing::info!(
                one_fps = rate,
                queued_fps,
                fresh,
                returns,
                "one frame in flight measured against the queue it replaced"
            );
            if returns {
                self.live.enc.hold_to_one(false);
                p.held_to_one = false;
                p.behind_score = 0;
                if fresh {
                    p.verdict_fps = Some(queued_fps);
                    p.no_gain = None;
                }
            } else {
                p.verdict_fps = Some(rate);
                p.no_gain = Some((p.deescalate_backoff, now));
                p.deescalate_backoff = (p.deescalate_backoff * 5).min(DEESCALATE_BACKOFF_MAX);
            }
            return;
        }
        if p.queued_fps.is_some() || age < QUEUED_RUN {
            return;
        }
        // Every [`QUEUED_RUN`], the rate against the verdict, or a standing queue to judge.
        p.run = None;
        match p.verdict_fps {
            Some(fps) if rate < fps * LOAD_CHANGE && rate * LOAD_CHANGE > fps => {}
            Some(verdict_fps) => {
                tracing::info!(
                    verdict_fps,
                    rate,
                    held = p.held_to_one,
                    "the load changed since the pipelined retrieve was judged — judging it again"
                );
                p.verdict_fps = None;
                if p.held_to_one {
                    self.live.enc.hold_to_one(false);
                    p.held_to_one = false;
                }
            }
            None if !p.held_to_one => {
                tracing::info!(
                    queued_fps = rate,
                    "pipelined retrieve holds a standing queue — holding it to one frame in \
                     flight to measure that"
                );
                self.live.enc.hold_to_one(true);
                p.held_to_one = true;
                p.queued_fps = Some((rate, now));
                p.behind_score = 0;
                p.depth_frames = 0;
            }
            None => {}
        }
    }

    /// A verdict flip, one line per [`CADENCE_LOG_MIN_GAP`] at most, with what it rests on:
    /// this tick's encode chain and the last [`CHAIN_WINDOW`] ticks', whether a full encoder
    /// skipped the tick, the source period, the path the encoder reads, and the producer
    /// pool's withheld peak since the last line. On the frame-driven path a chain near the
    /// source period means the loop sets that period. The first degraded line also logs the
    /// stage percentiles once without `PUNKTFUNK_PERF`.
    fn log_cadence_flip(
        &mut self,
        degraded: bool,
        encode_pressure: bool,
        budget: std::time::Duration,
    ) {
        let now = std::time::Instant::now();
        if self
            .diag
            .last_cadence_log
            .is_some_and(|t| now.duration_since(t) < CADENCE_LOG_MIN_GAP)
        {
            self.diag.cadence_flips_suppressed += 1;
            return;
        }
        let p = &self.pipelining;
        let (behind_score, pipelined, submission_blocked) =
            (p.behind_score, p.pipelined_active, p.submission_blocked);
        let escalated = p.pipelined_active || p.deescalating;
        let (capture, capture_modifier) = capture_path(&self.live.frame);
        let capture_format = self.live.frame.format;
        let pool = self.live.capturer.feed().and_then(|f| f.pool_use());
        let chain = &self.diag.chain;
        macro_rules! cadence_line {
            ($msg:literal) => {
                tracing::info!(
                    behind_score,
                    escalated,
                    pipelined,
                    encode_pressure,
                    submission_blocked,
                    chain_us = self.encode_chain_ns / 1_000,
                    chain_us_p50 = chain.percentile(0.50),
                    chain_us_p90 = chain.percentile(0.90),
                    budget_us = budget.as_micros() as u64,
                    interval_us = self.live.geometry.interval().as_micros() as u64,
                    src_period_us = self.src_period_ns.map(|p| p / 1_000),
                    src_fps = source_fps(self.src_period_ns),
                    capture,
                    capture_format = ?capture_format,
                    capture_modifier,
                    pool_depth = pool.map(|u| u.depth),
                    pool_withheld_peak = pool.map(|u| u.withheld_peak),
                    flips_suppressed = self.diag.cadence_flips_suppressed,
                    $msg
                )
            };
        }
        if degraded {
            if self.behind_holds_climbs() {
                cadence_line!("encode behind cadence — ABR climbs are refused until it recovers");
            } else {
                cadence_line!("encode behind cadence — PyroWave climbs go on");
            }
            // Name any other encoder on the engine; Windows pauses Instant Replay there.
            crate::encoder_sessions::on_behind_cadence();
        } else {
            cadence_line!("encode cadence recovered — ABR climbs go by the encoder's headroom");
        }
        self.diag.last_cadence_log = Some(now);
        self.diag.cadence_flips_suppressed = 0;
        if degraded && std::mem::take(&mut self.diag.stages_owed) && !self.facts.perf {
            self.log_stage_perf();
        }
    }

    /// Wait for the next tick ([`crate::send_pacing::wait_tick_or_au`]) on this session's
    /// measured source cadence. An access unit the encoder finishes first goes to the send
    /// thread at once, under this tick's stamps and with no submit, and a pointer move goes to
    /// the client; either way the wait goes on. A VR session's new frame waits for nothing, and
    /// its repeats are held ([`Self::holds_repeat`]). `Break` = the send thread is gone.
    pub(super) fn sleep_to_next(
        &mut self,
        t_cap: std::time::Instant,
        repeat: bool,
    ) -> Result<Flow> {
        use crate::send_pacing::Waited;
        self.pace.ungated = self.vr.is_some();
        let hold = self.holds_repeat();
        let mut waited = crate::send_pacing::wait_tick_or_au(
            &mut *self.live.capturer,
            &mut *self.live.enc,
            &self.live.frame,
            &mut self.pace,
            &mut self.next,
            (!repeat).then_some(t_cap),
            self.live.geometry.interval(),
            self.src_period_ns,
            hold,
        );
        loop {
            let gate = match waited {
                Waited::Tick => break,
                Waited::Pointer(gate) => {
                    self.forward_pointer();
                    gate
                }
                Waited::AuReady(gate) => {
                    self.au_rings = true;
                    if let Some(stamps) = self.tick_stamps {
                        if let Flow::Break = self.drain_ready(&stamps)? {
                            return Ok(Flow::Break);
                        }
                    }
                    gate
                }
            };
            let hold = self.holds_repeat();
            waited = gate.resume(
                &mut *self.live.capturer,
                &mut self.pace,
                &mut self.next,
                hold,
            );
        }
        Ok(Flow::Next)
    }

    /// Whether a repeat holds off ([`crate::send_pacing::wait_tick_or_au`]'s `hold`): while the
    /// encoder holds an access unit and rings the loop when it is done, and in a VR session.
    /// Its client turns the last picture to the newest head by itself, so a repeat of a late
    /// frame shows nothing new, and that frame waits behind it or is replaced.
    ///
    /// A VR session's repeat keeps the flat stream's pace while something waits on the next
    /// submit: a recovery wave's next stripe, a keyframe the cooldown held back, a frame a full
    /// encoder skipped, or an access unit of an encoder that does not ring.
    fn holds_repeat(&self) -> bool {
        if !self.clock.inflight.is_empty() {
            return self.au_rings;
        }
        self.vr.is_some()
            && !(self.wave_open || self.owed_idr || self.kf_gate.owes() || self.frame_unsent)
    }

    /// After the loop: poll what the encoder still owes into the send thread.
    /// A pipelined retrieve is held to one frame first — a probing `poll` would
    /// return `None` on the first in-flight AU and strand the tail.
    pub(super) fn drain(&mut self) {
        self.live.enc.hold_to_one(true);
        // A stopped session still ships what it encoded; only a sender that stopped taking
        // ends the drain early.
        let give_up_at = std::time::Instant::now() + super::send::SEND_JOIN_GRACE;
        while let Some((cap_ns, sub_ns, repeat)) = self.clock.inflight.pop_front() {
            let Ok(Some(au)) = self.live.enc.poll() else {
                break;
            };
            let qp = self.count_qp(repeat);
            self.follow_wire_index();
            let flags = unit_flags(
                au.keyframe,
                au.recovery_point,
                au.recovery_close,
                au.recovery_anchor,
                au.chunk_aligned,
            );
            let encode_us = (now_ns().saturating_sub(sub_ns) / 1000) as u32;
            let msg = FrameMsg {
                data: self.au_tail(au.data, au.pts_ns),
                meta: AuMeta {
                    capture_ns: cap_ns,
                    epoch: self.live.epoch,
                    stream: 0,
                    flags,
                    frame_index: self.clock.au_seq,
                    encode_us,
                    queue_us: 0,
                    cap_us: 0,
                    submit_us: 0,
                    wait_us: 0,
                    service_us: None,
                    held: false,
                    qp,
                    repeat,
                    was_measured: false,
                    driver: None,
                },
            };
            if !self.send.send(SendMsg::Frame(msg), || {
                std::time::Instant::now() >= give_up_at
            }) {
                break;
            }
            self.clock.au_seq = self.clock.au_seq.wrapping_add(1);
            self.count_sent();
        }
    }
}

/// What one AU's `queue_us`/`encode_us` mean on its message: the host's own stamps, or the
/// driver's ([`DriverSample::queue_encode_us`]), whose full sample rides along for the stats.
struct AuStages {
    queue_us: u32,
    encode_us: u32,
    driver: Option<DriverSample>,
    /// The driver's own word on whether this AU repeats the last source frame. `None` leaves
    /// it to the tick, which is right for an encoder the loop feeds.
    repeat: Option<bool>,
}

impl AuStages {
    fn host(encode_us: u32, queue_us: u32) -> AuStages {
        AuStages {
            queue_us,
            encode_us,
            driver: None,
            repeat: None,
        }
    }
}

/// The driver's stages for the AU just taken. Unmeasured before its first AU.
fn driver_stages(enc: &dyn crate::encode::Encoder) -> AuStages {
    let telemetry = enc.telemetry();
    let sample = DriverSample::from_telemetry(telemetry.as_ref());
    let (queue_us, encode_us) = sample.queue_encode_us();
    AuStages {
        queue_us,
        encode_us,
        driver: Some(sample),
        repeat: telemetry.map(|t| t.au_repeat),
    }
}

/// This tick's stage timings, stamped onto every AU it produces.
#[derive(Clone, Copy)]
pub(super) struct Stamps {
    queue_us: u32,
    cap_us: u32,
    submit_us: u32,
    /// Always captured (perf sampling aside): the submit half of the encode-pressure chain.
    submit_elapsed: std::time::Duration,
    repeat: bool,
    measure: bool,
    /// The driver already held the AUs: their own present time beats the tick's clock.
    owed: bool,
}

enum Polled {
    /// One AU went to the send thread.
    Au,
    /// No output ready.
    Nothing,
    SendGone,
    Failed(anyhow::Error),
}

#[cfg(test)]
pub(super) mod tests {
    /// An in-place reset closes a frame the wire had open and stamps the keyframe cooldown,
    /// as a swap does.
    #[test]
    fn an_in_place_reset_closes_the_open_frame() {
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(Resets);
        f.st.clock.wire_frame_open = true;
        let au_seq = f.st.clock.au_seq;
        f.st.check_encode_stall(Some(anyhow::anyhow!("poll failed")))
            .expect("one reset of the budget");
        assert_eq!(
            f.st.clock.au_seq,
            au_seq + 1,
            "the open frame was not closed"
        );
        assert!(!f.st.clock.wire_frame_open);
        assert!(f.st.clock.inflight.is_empty());
        assert!(
            f.st.clock.last_forced_idr.is_some(),
            "the reset's IDR is not on the clock"
        );
    }

    /// A rung the capture ladder parked resets the encoder in the tick's grab, and the clock
    /// closes the open frame and stamps the keyframe cooldown, as a stall's reset does.
    #[test]
    fn a_parked_encoder_reset_closes_the_open_frame() {
        use pf_capture::SourceEvent::RunStage;
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(Resets);
        f.st.live.capturer = Box::new(pf_capture::FakeCapturer {
            events: [vec![RunStage(pf_frame::recovery::Stage::EncoderReset)]].into(),
            supervised: Some(Default::default()),
            ..Default::default()
        });
        f.st.clock.wire_frame_open = true;
        let au_seq = f.st.clock.au_seq;
        assert!(f.st.capture_tick().unwrap().is_some());
        assert_eq!(
            f.st.clock.au_seq,
            au_seq + 1,
            "the open frame was not closed"
        );
        assert!(!f.st.clock.wire_frame_open);
        assert!(f.st.clock.inflight.is_empty());
        assert!(
            f.st.clock.last_forced_idr.is_some(),
            "the reset's IDR is not on the clock"
        );
    }

    /// A chain at 90% of the budget escalates only from ticks that filled the loop's period.
    /// The escalation then outlasts the clean run that would earn a later wind-back.
    #[test]
    fn an_escalation_needs_an_overrun_tick_then_holds() {
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(Pipelines);
        let p = &mut f.st.pipelining;
        (p.pipeline_asked, p.pipelined_active, p.deescalating) = (false, false, false);
        let interval = f.st.live.geometry.interval();
        // 700 ticks whose chain took 90% of the budget: past the warmup, the escalation score
        // and the clean run a wind-back needs.
        let ticks = |st: &mut super::StreamState, late: bool| {
            for _ in 0..700 {
                let now = std::time::Instant::now();
                st.next = now + interval;
                st.encode_chain_ns = interval.mul_f32(0.9).as_nanos() as u64;
                st.adapt_to_cadence(if late { now - interval } else { now });
            }
        };
        ticks(&mut f.st, false);
        assert!(
            !f.st.pipelining.pipeline_asked,
            "a tick with room in its period escalated"
        );
        ticks(&mut f.st, true);
        assert!(
            f.st.pipelining.pipelined_active,
            "wound back inside the hold"
        );
    }

    /// Pipelines when asked, after it put its one idle engine to work.
    struct Widens(std::sync::Arc<std::sync::atomic::AtomicBool>);

    impl crate::encode::Encoder for Widens {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn set_pipelined(&mut self, on: bool) -> bool {
            on
        }
        fn widen(&mut self) -> crate::encode::Widened {
            match self.0.swap(true, Ordering::Relaxed) {
                false => crate::encode::Widened::Yes,
                true => crate::encode::Widened::No,
            }
        }
    }

    /// Encode behind cadence takes the encoder's idle engine first and escalates nothing. Still
    /// behind after that, it escalates to pipelined retrieve as an encoder with no such engine
    /// does.
    #[test]
    fn an_idle_engine_is_taken_before_the_queue() {
        let mut f = super::super::swap::tests::fake();
        let widened = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        f.st.live.enc = Box::new(Widens(widened.clone()));
        let p = &mut f.st.pipelining;
        (p.pipeline_asked, p.pipelined_active, p.deescalating) = (false, false, false);
        let interval = f.st.live.geometry.interval();
        let late_tick = |st: &mut super::StreamState| {
            let now = std::time::Instant::now();
            st.next = now + interval;
            st.encode_chain_ns = interval.mul_f32(0.9).as_nanos() as u64;
            st.adapt_to_cadence(now - interval);
        };
        for _ in 0..700 {
            late_tick(&mut f.st);
            if widened.load(Ordering::Relaxed) {
                break;
            }
        }
        assert!(
            widened.load(Ordering::Relaxed),
            "the idle engine was not asked for"
        );
        let p = &f.st.pipelining;
        assert_eq!((p.pipeline_asked, p.behind_score), (false, 0));
        for _ in 0..700 {
            late_tick(&mut f.st);
        }
        assert!(
            f.st.pipelining.pipelined_active,
            "still behind, and no queue"
        );
    }

    /// `n` ticks on cadence, each after one frame the encoder took `share` of the interval
    /// over, `full` of its allowance or empty. The limit and the reason then published.
    fn fed_ticks(st: &mut super::StreamState, n: u32, full: bool, share: f32) -> (u32, bool) {
        let interval = st.live.geometry.interval();
        for _ in 0..n {
            let now = std::time::Instant::now();
            st.next = now + interval;
            let us = interval.mul_f32(share).as_micros() as u32;
            let bytes = if full { u32::MAX } else { 0 };
            st.headroom.note_au(bytes, us, false, now);
            st.adapt_to_cadence(now);
        }
        (
            st.shared.encode_limit_kbps.load(Ordering::Relaxed),
            st.shared.encode_unproven.load(Ordering::Relaxed),
        )
    }

    /// A headroom whose encoder opened long enough ago for its frames to count.
    fn warm_headroom(st: &mut super::StreamState) {
        let opened = std::time::Instant::now() - std::time::Duration::from_secs(3);
        st.headroom =
            punktfunk_core::abr::headroom::EncodeHeadroom::new(st.live.geometry.interval(), opened);
    }

    /// While encode is behind cadence no climb is granted, and for the verdict's hold after.
    /// Then the headroom's limit is published again. PyroWave behind cadence keeps the
    /// headroom's limit.
    #[test]
    fn encode_behind_cadence_refuses_climbs() {
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(Pipelines);
        let p = &mut f.st.pipelining;
        (p.pipeline_asked, p.pipelined_active, p.deescalating) = (false, false, false);
        let interval = f.st.live.geometry.interval();
        let live = f.st.live.bitrate_kbps;
        // `n` ticks on a chain at 90% of the budget: behind only where the tick was late.
        let ticks = |st: &mut super::StreamState, n: u32, late: bool| {
            for _ in 0..n {
                let now = std::time::Instant::now();
                st.next = now + interval;
                st.encode_chain_ns = interval.mul_f32(0.9).as_nanos() as u64;
                st.adapt_to_cadence(if late { now - interval } else { now });
            }
            (
                st.shared.encode_limit_kbps.load(Ordering::Relaxed),
                st.shared.encode_unproven.load(Ordering::Relaxed),
            )
        };
        assert_eq!(ticks(&mut f.st, 200, false).0, u32::MAX, "on cadence");
        let behind = super::escalate_at(interval) / 2 + 2;
        assert_eq!(ticks(&mut f.st, behind, true), (live, true), "behind");
        assert_eq!(ticks(&mut f.st, behind, false), (live, true), "the hold");
        assert!(!f.st.pipelining.pipeline_asked, "escalated under the line");
        let p = &mut f.st.pipelining;
        p.degraded_at = p.degraded_at.map(|t| t - super::VERDICT_HOLD);
        assert_eq!(ticks(&mut f.st, 1, false).0, u32::MAX, "a recovery stuck");
        std::sync::Arc::get_mut(&mut f.st.facts.terms)
            .expect("the fake holds the only terms")
            .codec = crate::encode::Codec::PyroWave;
        assert_eq!(ticks(&mut f.st, behind, true).0, u32::MAX, "PyroWave");
        assert!(f.st.diag.was_degraded, "PyroWave was behind");
    }

    /// The published limit is the headroom's. Full frames that leave the frame interval no
    /// room hold a climb at the live rate, as an encoder limit, and full frames with room
    /// grant one.
    #[test]
    fn full_frames_bound_the_published_limit() {
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(Pipelines);
        let p = &mut f.st.pipelining;
        (p.pipeline_asked, p.pipelined_active, p.deescalating) = (false, false, false);
        warm_headroom(&mut f.st);
        let live = f.st.live.bitrate_kbps;
        assert_eq!(fed_ticks(&mut f.st, 130, false, 0.6).0, u32::MAX);
        assert_eq!(fed_ticks(&mut f.st, 64, true, 0.94), (live, false));
        let (limit, _) = fed_ticks(&mut f.st, 64, true, 0.7);
        assert!(limit > live && limit < u32::MAX, "limit {limit}");
    }

    /// A climb waits for full frames at the live rate. Pipelined on an encoder that rings no
    /// wake, none can reach the headroom, and the climb is not held for want of them.
    #[test]
    fn an_encoder_that_shows_no_frames_holds_no_climb_for_want_of_them() {
        use std::time::{Duration, Instant};
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(Pipelines);
        let st = &mut f.st;
        let p = &mut st.pipelining;
        (p.pipeline_asked, p.pipelined_active, p.deescalating) = (false, false, false);
        let (interval, live) = (st.live.geometry.interval(), st.live.bitrate_kbps);
        st.headroom = punktfunk_core::abr::headroom::EncodeHeadroom::new(
            interval,
            Instant::now() - Duration::from_secs(10),
        );
        st.note_headroom_rate();
        // Full frames judged the rate three seconds ago: none is fresh now.
        let then = Instant::now() - Duration::from_secs(3);
        for _ in 0..64 {
            let us = interval.mul_f32(0.7).as_micros() as u32;
            st.headroom.note_au(u32::MAX, us, false, then);
        }
        st.headroom.tick(then);
        assert_eq!(fed_ticks(st, 1, false, 0.7), (live, true), "sync retrieve");
        (st.pipelining.pipeline_asked, st.pipelining.pipelined_active) = (true, true);
        assert_eq!(fed_ticks(st, 1, false, 0.7).0, u32::MAX, "no frame shown");
        st.au_rings = true;
        assert_eq!(fed_ticks(st, 1, false, 0.7), (live, true), "frames shown");
    }

    /// An encoder whose poll gives up before a slow frame is done leaves the loop on cadence.
    /// Frames that outlast the loop's period escalate there by the time they took, once the
    /// encoder has rung for one. A source slow enough for them to end escalates nothing.
    #[test]
    fn frames_that_outlast_the_period_escalate_on_cadence() {
        for (rings, share, source, escalates) in [
            (true, 1.3, 1, true),
            (false, 1.3, 1, false),
            (true, 0.95, 1, false),
            (true, 1.3, 2, false),
        ] {
            let mut f = super::super::swap::tests::fake();
            f.st.live.enc = Box::new(Pipelines);
            let st = &mut f.st;
            let p = &mut st.pipelining;
            (p.pipeline_asked, p.pipelined_active, p.deescalating) = (false, false, false);
            st.au_rings = rings;
            st.src_period_ns = Some(st.live.geometry.interval().as_nanos() as u64 * source);
            warm_headroom(st);
            // Past the warmup, and a whole window of frames.
            fed_ticks(st, 60 + 130, false, share);
            assert_eq!(
                st.pipelining.pipeline_asked, escalates,
                "rings {rings}, frames at {share} of the interval, source period x{source}"
            );
        }
    }

    /// An escalated session winds back after [`super::DEESCALATE_CLEAN`] on cadence in which
    /// the slow end of the encoder's frames stayed a margin under the interval.
    #[test]
    fn a_wind_back_needs_frames_that_fit_sync_retrieve() {
        for (share, winds_back) in [(0.97, false), (0.5, true)] {
            let mut f = super::super::swap::tests::fake();
            f.st.live.enc = Box::new(Pipelines);
            let st = &mut f.st;
            let p = &mut st.pipelining;
            (p.pipeline_asked, p.pipelined_active, p.deescalating) = (true, true, false);
            p.deescalate_not_before = None;
            st.au_rings = true;
            warm_headroom(st);
            // Past the warmup, and a whole window of frames.
            fed_ticks(st, 60 + 130, false, share);
            let p = &mut st.pipelining;
            p.clean_since = p.clean_since.map(|t| t - super::DEESCALATE_CLEAN);
            fed_ticks(st, 2, false, share);
            assert_eq!(
                st.pipelining.pipelined_active, !winds_back,
                "frames at {share} of the interval"
            );
        }
    }

    /// A pipelined retrieve with a standing queue is held to one frame in flight. The queue
    /// returns only where it delivered 10% more frames. Either verdict ends with its load.
    #[test]
    fn a_standing_queue_must_beat_one_frame_in_flight() {
        // The queue delivers 52 frames a second: one frame in flight at 50 holds that, at 40
        // not.
        for (one_fps, returns) in [(50, false), (40, true)] {
            let mut f = super::super::swap::tests::fake();
            f.st.live.enc = Box::new(Pipelines);
            let st = &mut f.st;
            let p = &mut st.pipelining;
            (p.pipeline_asked, p.pipelined_active, p.deescalating) = (false, false, false);
            st.sent = 10_000;
            let interval = st.live.geometry.interval();
            // `n` ticks on a chain at 90% of the budget, or at half of it. The first is behind
            // for one frame in flight alone.
            let ticks = |st: &mut super::StreamState, n: u32, chain: f32| {
                for _ in 0..n {
                    let now = std::time::Instant::now();
                    st.next = now + interval;
                    st.encode_chain_ns = interval.mul_f32(chain).as_nanos() as u64;
                    st.adapt_to_cadence(now - interval);
                }
            };
            // The run in progress began 2 s ago, and its second in progress is over at `fps`.
            let run = |st: &mut super::StreamState, fps: u64| {
                let run = st.pipelining.run.as_mut().expect("no run in progress");
                let now = std::time::Instant::now();
                run.began = now - super::QUEUED_RUN;
                run.mark = (now - super::RATE_WINDOW, st.sent - fps);
            };

            // A standing queue at `queued` frames a second, then one frame in flight at `one`.
            let judge = |st: &mut super::StreamState, queued: u64, one: u64| {
                ticks(st, 1, 0.9);
                run(st, queued);
                ticks(st, 1, 0.9);
                assert!(st.pipelining.held_to_one, "a standing queue stayed");
                ticks(st, 60 + 1, 0.9);
                run(st, one);
                ticks(st, 700, 0.9);
            };

            // The warmup, then the escalation line.
            ticks(st, 60 + super::escalate_at(interval), 0.9);
            assert!(st.pipelining.pipelined_active, "did not escalate");
            st.pipelining.queued = true;
            judge(st, 52, one_fps);
            assert_eq!(st.pipelining.held_to_one, !returns, "at {one_fps} fps");
            assert!(st.pipelining.pipelined_active, "a verdict wound it back");

            // The verdict holds near its own rate. At another, the queue is judged again.
            let held = st.pipelining.held_to_one;
            run(st, if held { one_fps } else { 52 });
            ticks(st, 2, 0.9);
            assert_eq!(st.pipelining.held_to_one, held, "judged twice at one load");
            run(st, 100);
            ticks(st, 1, 0.9);
            assert!(!st.pipelining.held_to_one, "a verdict outlived its load");
            judge(st, 100, 100);
            assert!(
                st.pipelining.held_to_one,
                "a queue that buys nothing stayed"
            );

            // Clean, the wind-back runs its course. Behind again, no escalation follows until
            // the backoff step is over.
            st.pipelining.deescalate_not_before = None;
            ticks(st, 2, 0.5);
            let p = &mut st.pipelining;
            p.clean_since = p.clean_since.map(|t| t - super::DEESCALATE_CLEAN);
            ticks(st, 2, 0.5);
            assert!(
                !st.pipelining.pipelined_active,
                "a clean run was not wound back"
            );
            ticks(st, 700, 0.9);
            assert!(!st.pipelining.pipelined_active, "escalated within the step");
            let (hold, behind) = st.pipelining.no_gain.expect("no verdict on record");
            st.pipelining.no_gain = Some((hold, behind - hold));
            ticks(st, 1, 0.9);
            assert!(st.pipelining.pipelined_active, "refused past the step");
        }
    }

    /// Pipelines when asked.
    struct Pipelines;

    impl crate::encode::Encoder for Pipelines {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn set_pipelined(&mut self, on: bool) -> bool {
            on
        }
    }

    /// A full encoder that a poll leaves full skips the tick: no AU owed, the clock moves on,
    /// and the tick is behind. A poll that makes room ends the skip, and the frame the skip
    /// left unsent goes out as new, though the capture since had nothing newer.
    #[test]
    fn a_full_encoder_skips_the_next_capture_without_owing_an_au() {
        let mut f = super::super::swap::tests::fake();
        let _sent = sink(&mut f.st);
        f.st.clock.inflight.clear();
        let enc = Slots::default();
        let done = enc.done.clone();
        f.st.live.enc = Box::new(enc);
        let p = &mut f.st.pipelining;
        (p.pipelined_active, p.deescalating) = (false, false);
        p.depth_frames = super::CADENCE_WARMUP_FRAMES;
        f.st.next = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let tick = |repeat| super::Tick {
            t_cap: std::time::Instant::now(),
            cap_us: 0,
            repeat,
            measure: false,
        };
        let next_ok = |st: &mut super::StreamState, repeat| {
            assert!(matches!(
                st.encode_and_send(tick(repeat)).unwrap(),
                super::Flow::Next
            ));
        };
        next_ok(&mut f.st, false);
        assert_eq!(f.st.clock.inflight.len(), 1);
        assert!(!f.st.pipelining.submission_blocked);

        let next = f.st.next;
        next_ok(&mut f.st, false);
        assert_eq!(f.st.clock.inflight.len(), 1);
        assert!(f.st.pipelining.submission_blocked);
        assert!(f.st.next > next);
        f.st.adapt_to_cadence(std::time::Instant::now());
        assert_eq!(
            f.st.pipelining.behind_score, 1,
            "a skipped tick was on time"
        );

        done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        next_ok(&mut f.st, true);
        assert!(!f.st.pipelining.submission_blocked, "the poll made no room");
        assert_eq!(f.st.clock.inflight.len(), 1);
        let stamps = f.st.tick_stamps.expect("a submit");
        assert!(!stamps.repeat, "the skipped frame went out as a repeat");
    }

    /// An encoder that finishes nine frames in ten ticks, two at most in flight, keeps a frame
    /// waiting behind another on every tick, and skips only one tick in ten. That standing
    /// queue is held to one frame after [`super::QUEUED_RUN`].
    #[test]
    fn a_capped_standing_queue_is_held_to_one_frame() {
        let mut f = super::super::swap::tests::fake();
        let _sent = sink(&mut f.st);
        f.st.clock.inflight.clear();
        let enc = Slots {
            pipelined: true,
            ..Slots::default()
        };
        let done = enc.done.clone();
        f.st.live.enc = Box::new(enc);
        let p = &mut f.st.pipelining;
        (p.pipeline_asked, p.pipelined_active, p.deescalating) = (true, true, false);
        p.depth_frames = super::CADENCE_WARMUP_FRAMES;
        f.st.next = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let tick = |st: &mut super::StreamState, i: u32| {
            if i % 10 != 9 {
                done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            let tick = super::Tick {
                t_cap: std::time::Instant::now(),
                cap_us: 0,
                repeat: false,
                measure: false,
            };
            assert!(matches!(
                st.encode_and_send(tick).unwrap(),
                super::Flow::Next
            ));
            st.adapt_to_cadence(std::time::Instant::now());
        };
        let began = |st: &super::StreamState| st.pipelining.run.as_ref().map(|r| r.began);
        for i in 0..20 {
            tick(&mut f.st, i);
        }
        let first = began(&f.st).expect("no standing queue");
        for i in 20..40 {
            tick(&mut f.st, i);
        }
        assert_eq!(
            began(&f.st),
            Some(first),
            "the run restarted while the queue stood"
        );
        f.st.pipelining.run.as_mut().unwrap().began -= super::QUEUED_RUN;
        tick(&mut f.st, 40);
        assert!(f.st.pipelining.held_to_one, "a standing queue stayed");
    }

    /// The loop's AUs go to a channel the test holds, so a poll that takes one goes on.
    pub(in crate::native::stream) fn sink(
        st: &mut super::StreamState,
    ) -> std::sync::mpsc::Receiver<super::super::send::SendMsg> {
        let (tx, rx) = std::sync::mpsc::sync_channel(256);
        st.send =
            super::super::send::SendThread::new(std::sync::Arc::new(tx), std::thread::spawn(|| {}));
        rx
    }

    /// Two frames in flight while pipelined and not held to one, else one, as VideoToolbox
    /// takes them. Each count in `done` finishes the oldest frame.
    #[derive(Default)]
    struct Slots {
        pending: usize,
        pipelined: bool,
        held: bool,
        done: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl crate::encode::Encoder for Slots {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            assert!(self.can_submit(), "submitted to a full encoder");
            self.pending += 1;
            Ok(())
        }
        fn can_submit(&self) -> bool {
            self.pending < if self.pipelined && !self.held { 2 } else { 1 }
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            use std::sync::atomic::Ordering::Relaxed;
            if self.pending == 0
                || self
                    .done
                    .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
                    .is_err()
            {
                return Ok(None);
            }
            self.pending -= 1;
            Ok(Some(crate::encode::EncodedFrame {
                data: vec![0; 8],
                pts_ns: 0,
                keyframe: false,
                recovery_anchor: false,
                recovery_point: false,
                recovery_close: false,
                chunk_aligned: false,
            }))
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn set_pipelined(&mut self, on: bool) -> bool {
            self.pipelined = on;
            on
        }
        fn hold_to_one(&mut self, on: bool) {
            self.held = on;
        }
    }

    /// A keyframe the encoder made unasked starts the keyframe cooldown.
    #[test]
    fn an_unasked_keyframe_starts_the_cooldown() {
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(Keys(true));
        f.st.clock.last_forced_idr = None;
        let stamps = super::Stamps {
            queue_us: 0,
            cap_us: 0,
            submit_us: 0,
            submit_elapsed: std::time::Duration::ZERO,
            repeat: false,
            measure: false,
            owed: false,
        };
        // The fake has no send thread: each poll ends at the send, past the clock.
        let _ = f.st.poll_whole(&stamps);
        assert!(f.st.clock.last_forced_idr.is_none(), "a P-frame");
        let _ = f.st.poll_whole(&stamps);
        assert!(f.st.clock.last_forced_idr.is_some(), "the keyframe");
    }

    /// A frame the encoder dropped is forgotten: the poll goes on, and nothing is rebuilt.
    #[test]
    fn a_dropped_frame_is_no_longer_owed() {
        use crate::encode_recovery::tests::{Answer, TwoSlots};
        let mut f = super::super::swap::tests::fake();
        let _sent = sink(&mut f.st);
        let (mut enc, asks) = TwoSlots::new(
            &[Answer::Dropped, Answer::Unit, Answer::Nothing],
            Default::default(),
        );
        for index in 0..2 {
            crate::encode::Encoder::submit_indexed(&mut enc, &f.st.live.frame, index).unwrap();
        }
        f.st.live.enc = Box::new(enc);
        f.st.clock.inflight = [(1, 1, false), (2, 2, false)].into();
        let au_seq = f.st.clock.au_seq;
        let stamps = super::Stamps {
            queue_us: 0,
            cap_us: 0,
            submit_us: 0,
            submit_elapsed: std::time::Duration::ZERO,
            repeat: false,
            measure: false,
            owed: false,
        };
        assert!(matches!(
            f.st.drain_ready(&stamps).unwrap(),
            super::Flow::Next
        ));
        assert!(f.st.clock.inflight.is_empty());
        assert_eq!(f.st.clock.au_seq, au_seq + 1, "one unit went out");
        let asks = asks.lock().unwrap();
        assert_eq!((asks.resets, asks.keyframes), (0, 0));
    }

    /// A source frame and an access unit together refill the capture's rebuild budget. A source
    /// that runs beside a silent encoder does not, nor does an encoder that repeats the frame a
    /// new pipeline was built on.
    #[test]
    fn a_frame_that_was_encoded_refills_the_rebuild_budget() {
        use super::super::swap::tests::{fake, frame, SMALL};
        let stamps = super::Stamps {
            queue_us: 0,
            cap_us: 0,
            submit_us: 0,
            submit_elapsed: std::time::Duration::ZERO,
            repeat: false,
            measure: false,
            owed: false,
        };
        for (delivered, encoded, rebuilds) in [(true, false, 3), (false, true, 3), (true, true, 0)]
        {
            let mut f = fake();
            let _sent = sink(&mut f.st);
            f.st.live.enc = Box::new(Keys(true));
            f.st.capture_rebuilds = 3;
            if delivered {
                f.st.on_frame(frame(SMALL), std::time::Instant::now());
            }
            if encoded {
                assert!(matches!(f.st.poll_whole(&stamps), super::Polled::Au));
            }
            assert_eq!(
                f.st.capture_rebuilds, rebuilds,
                "delivered: {delivered}, encoded: {encoded}"
            );
        }
    }

    /// The driver numbers its own access units and leaves the index of one it dropped unused.
    /// On both routes each unit goes out under the driver's index, not the loop's count, still
    /// paired with the oldest frame the loop owes.
    #[test]
    fn the_wire_keeps_an_index_the_driver_skipped() {
        let stamps = super::Stamps {
            queue_us: 0,
            cap_us: 0,
            submit_us: 0,
            submit_elapsed: std::time::Duration::ZERO,
            repeat: false,
            measure: false,
            owed: false,
        };
        for chunked in [false, true] {
            let mut f = super::super::swap::tests::fake();
            let sent = sink(&mut f.st);
            f.st.live.enc = Box::new(Numbered([41, 44].into(), 0));
            f.st.clock.inflight = [(1, 1, false), (2, 2, false)].into();
            assert_eq!(f.st.clock.au_seq, 40, "the loop's own count");
            for _ in 0..2 {
                let polled = if chunked {
                    f.st.poll_chunked(&stamps)
                } else {
                    f.st.poll_whole(&stamps)
                };
                assert!(matches!(polled, super::Polled::Au));
            }
            let sent: Vec<_> = (sent.try_iter())
                .filter_map(|m| match m {
                    super::super::send::SendMsg::Frame(f) => {
                        Some((f.meta.frame_index, f.meta.capture_ns))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(sent, [(41, 1), (44, 2)], "chunked: {chunked}");
            assert_eq!(f.st.clock.au_seq, 45, "the next one");
            assert_eq!(f.st.clock.last_key_idx, Some(44), "chunked: {chunked}");
        }
    }

    /// An encoder that numbers its own access units, keyframes all: the indexes to come, then
    /// the last one it handed out.
    struct Numbered(std::collections::VecDeque<u32>, u32);

    impl crate::encode::Encoder for Numbered {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            self.1 = self.0.pop_front().expect("a unit left");
            Keys(false).poll()
        }
        fn wire_index(&self) -> Option<u32> {
            Some(self.1)
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
    }

    /// The first access unit says which chroma the encoder runs. One that dropped to 4:2:0 on a
    /// 4:4:4 session is logged then, and once.
    #[test]
    fn a_chroma_the_first_unit_settles_is_checked_with_it() {
        use crate::encode::ChromaFormat;
        for (chroma, lines) in [(ChromaFormat::Yuv444, 1), (ChromaFormat::Yuv420, 0)] {
            let mut f = super::super::swap::tests::fake();
            let _sent = sink(&mut f.st);
            f.st.plan.chroma = chroma;
            f.st.live.enc = Box::new(Keys(false));
            let stamps = super::Stamps {
                queue_us: 0,
                cap_us: 0,
                submit_us: 0,
                submit_elapsed: std::time::Duration::ZERO,
                repeat: false,
                measure: false,
                owed: false,
            };
            let log = crate::encode_recovery::tests::logged(|| {
                for _ in 0..2 {
                    assert!(matches!(f.st.poll_whole(&stamps), super::Polled::Au));
                }
            });
            assert_eq!(log.matches("encoder chroma disagrees").count(), lines);
        }
    }

    /// The units polled after the loop keep the marks and the index their encoder gave them, as
    /// those before them do.
    #[test]
    fn the_tail_of_a_session_keeps_its_units_marks() {
        struct Marks;
        impl crate::encode::Encoder for Marks {
            fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
                Ok(())
            }
            fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
                Ok(Some(crate::encode::EncodedFrame {
                    data: vec![0; 8],
                    pts_ns: 0,
                    keyframe: true,
                    recovery_anchor: true,
                    recovery_point: true,
                    recovery_close: true,
                    chunk_aligned: true,
                }))
            }
            fn wire_index(&self) -> Option<u32> {
                Some(44)
            }
            fn flush(&mut self) -> anyhow::Result<()> {
                Ok(())
            }
        }
        let mut f = super::super::swap::tests::fake();
        let sent = sink(&mut f.st);
        f.st.live.enc = Box::new(Marks);
        f.st.clock.inflight = [(1, 1, false)].into();
        f.st.drain();
        let Ok(super::super::send::SendMsg::Frame(unit)) = sent.try_recv() else {
            panic!("no unit left");
        };
        use punktfunk_core::packet as wire;
        let marks = wire::USER_FLAG_RECOVERY_POINT
            | wire::USER_FLAG_RECOVERY_CLOSE
            | wire::USER_FLAG_RECOVERY_ANCHOR
            | wire::USER_FLAG_CHUNK_ALIGNED;
        assert_eq!(unit.meta.flags, u32::from(FLAG_PIC | FLAG_SOF) | marks);
        assert_eq!(unit.meta.frame_index, 44);
    }

    /// An encoder that puts out a P-frame, then keyframes nobody asked for.
    struct Keys(bool);

    impl crate::encode::Encoder for Keys {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            Ok(Some(crate::encode::EncodedFrame {
                data: vec![0; 8],
                pts_ns: 0,
                keyframe: !std::mem::take(&mut self.0),
                recovery_anchor: false,
                recovery_point: false,
                recovery_close: false,
                chunk_aligned: false,
            }))
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
    }

    /// An encoder whose in-place reset always works.
    struct Resets;

    impl crate::encode::Encoder for Resets {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn reset(&mut self) -> bool {
            true
        }
    }

    /// An encoder whose submit fails and whose in-place reset works.
    struct SubmitFails;

    impl crate::encode::Encoder for SubmitFails {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            anyhow::bail!("busy")
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn reset(&mut self) -> bool {
            true
        }
    }

    /// A submit failure the encoder survives in place closes the open frame, as a stall's
    /// reset does.
    #[test]
    fn a_failed_submit_closes_the_open_frame() {
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(SubmitFails);
        f.st.clock.wire_frame_open = true;
        let au_seq = f.st.clock.au_seq;
        let tick = super::Tick {
            t_cap: std::time::Instant::now(),
            cap_us: 0,
            repeat: false,
            measure: false,
        };
        let flow = f.st.encode_and_send(tick).expect("one reset of the budget");
        assert!(matches!(flow, super::Flow::Continue), "the tick is spent");
        assert_eq!(
            f.st.clock.au_seq,
            au_seq + 1,
            "the open frame was not closed"
        );
        assert!(f.st.clock.inflight.is_empty());
        assert!(
            f.st.clock.last_forced_idr.is_some(),
            "the reset's IDR is not on the clock"
        );
    }

    /// A poll failure the encoder survives in place costs the reset's backoff, as a submit
    /// failure does: back-to-back failures must not spend every reset in as many ticks.
    #[test]
    fn a_failed_poll_waits_out_the_reset_backoff() {
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(Resets);
        let t0 = std::time::Instant::now();
        f.st.check_encode_stall(Some(anyhow::anyhow!("poll failed")))
            .expect("one reset of the budget");
        assert!(
            f.st.next >= t0 + std::time::Duration::from_millis(100),
            "the next tick did not wait out the backoff"
        );
    }

    /// A reset stall is logged with the reset it spent and what tripped it.
    #[test]
    fn a_reset_stall_logs_what_tripped_it() {
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(Resets);
        let log = crate::encode_recovery::tests::logged(|| {
            f.st.check_encode_stall(Some(anyhow::anyhow!("boom")))
                .expect("one reset of the budget");
        });
        assert!(
            log.contains("encode stall detected — encoder rebuilt in place, forcing an IDR")
                && log.contains("reset=2 max=5 why=poll failed: boom"),
            "{log}"
        );
    }

    /// Frames owed past what the stall window explains reset the encoder with no poll error,
    /// and the log names the backlog.
    #[test]
    fn a_backlog_past_the_window_resets_the_encoder() {
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(Resets);
        f.st.clock.inflight = (0..1_000).map(|i| (i, i, false)).collect();
        let log = crate::encode_recovery::tests::logged(|| {
            f.st.check_encode_stall(None)
                .expect("one reset of the budget");
        });
        assert!(f.st.clock.inflight.is_empty(), "what it owed is gone");
        assert!(f.st.clock.last_forced_idr.is_some());
        assert!(log.contains("with 1000 frame(s) in flight"), "{log}");
    }

    /// With the reset budget spent the next stall ends the stream with the stall error over
    /// its cause, and the clock keeps what it owed.
    #[test]
    fn a_spent_reset_budget_ends_the_stream() {
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(Resets);
        while f.st.clock.watchdog.resets() < crate::encode_recovery::MAX_ENCODER_RESETS {
            f.st.clock
                .watchdog
                .spend(std::time::Duration::from_millis(16));
        }
        let owed = f.st.clock.inflight.len();
        let err =
            f.st.check_encode_stall(Some(anyhow::anyhow!("boom")))
                .unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "encoder stalled — in-place rebuild unavailable or exhausted: boom"
        );
        assert_eq!(f.st.clock.inflight.len(), owed);
        assert!(f.st.clock.last_forced_idr.is_none(), "no reset ran");
    }

    /// An encoder with no in-place reset ends the stream the same way.
    #[test]
    fn an_encoder_with_no_in_place_reset_ends_the_stream() {
        let mut f = super::super::swap::tests::fake();
        f.st.live.enc = Box::new(Keys(false));
        let owed = f.st.clock.inflight.len();
        let err =
            f.st.check_encode_stall(Some(anyhow::anyhow!("boom")))
                .unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "encoder stalled — in-place rebuild unavailable or exhausted: boom"
        );
        assert_eq!(f.st.clock.inflight.len(), owed);
        assert!(f.st.clock.last_forced_idr.is_none());
    }
    use super::*;

    /// The first degraded line spends the stage one-shot; a flip inside the gap only counts.
    #[test]
    fn the_first_degrade_logs_the_stages_once() {
        let mut f = super::super::swap::tests::fake();
        assert!(
            f.st.stages_sampled(),
            "an adaptive session samples before PUNKTFUNK_PERF"
        );
        f.st.diag.st_submit.push(9_000);
        let budget = std::time::Duration::from_millis(20);
        f.st.log_cadence_flip(true, true, budget);
        assert!(
            f.st.diag.st_submit.is_empty(),
            "the one-shot reads and clears the window"
        );
        assert!(!f.st.stages_sampled());
        f.st.log_cadence_flip(false, false, budget);
        assert_eq!(f.st.diag.cadence_flips_suppressed, 1);
    }

    /// The ring answers over its newest entries only, and nothing before the first tick.
    #[test]
    fn the_chain_window_reads_its_newest_ticks() {
        let mut w = ChainWindow::default();
        assert_eq!(w.percentile(0.5), None);
        w.push(7);
        assert_eq!(w.percentile(0.9), Some(7));
        for us in 0..CHAIN_WINDOW as u32 {
            w.push(1_000 + us);
        }
        assert_eq!(w.percentile(0.0), Some(1_000), "the 7 rolled out");
        assert_eq!(w.percentile(1.0), Some(1_000 + CHAIN_WINDOW as u32 - 1));
        w.push(5);
        assert_eq!(w.percentile(0.0), Some(5));
        assert_eq!(
            w.percentile(1.5 / CHAIN_WINDOW as f64),
            Some(1_001),
            "the oldest entry went: reading left the ring's order alone"
        );
    }

    /// Without `PUNKTFUNK_PERF` a histogram keeps the newest samples within the window.
    #[test]
    fn an_unreported_stage_histogram_stays_bounded() {
        let mut v = Vec::new();
        for us in 0..1_000 {
            push_stage(&mut v, us, false);
        }
        assert!(v.len() <= STAGE_WINDOW && v.len() >= STAGE_WINDOW / 2);
        assert_eq!(v.last(), Some(&999));
        assert!(
            v.windows(2).all(|w| w[0] + 1 == w[1]),
            "the newest run, in order"
        );
        let mut perf = Vec::new();
        for us in 0..1_000 {
            push_stage(&mut perf, us, true);
        }
        assert_eq!(
            perf.len(),
            1_000,
            "the 2 s report clears it under PUNKTFUNK_PERF"
        );
    }

    #[test]
    fn a_source_period_reads_as_whole_frames_per_second() {
        let rows = [
            (Some(20_394_000), Some(49)),
            (Some(16_666_667), Some(60)),
            (Some(0), None),
            (None, None),
        ];
        for (period_ns, fps) in rows {
            assert_eq!(source_fps(period_ns), fps, "{period_ns:?}");
        }
    }

    #[test]
    fn a_cpu_frame_names_its_path_without_a_modifier() {
        let frame = crate::capture::CapturedFrame {
            width: 2,
            height: 2,
            pts_ns: 0,
            format: pf_frame::PixelFormat::Bgrx,
            payload: pf_frame::FramePayload::Cpu(vec![0; 16]),
            cursor: None,
            provenance: Default::default(),
        };
        assert_eq!(capture_path(&frame), ("cpu", None));
    }

    #[test]
    fn an_escalated_but_caught_up_encoder_stops_refusing_climbs() {
        const DEGRADE: u32 = 10;
        assert!(!encode_behind_cadence(false, 0, DEGRADE));
        assert!(!encode_behind_cadence(false, 9, DEGRADE));
        assert!(encode_behind_cadence(false, 10, DEGRADE));
        assert!(encode_behind_cadence(true, 1, DEGRADE));
        assert!(!encode_behind_cadence(true, 0, DEGRADE));
    }

    /// In a tick that overran, 80% of budget spent in the submit+poll chain is pressure —
    /// boundary inclusive — and a chain that stretched the budget to itself cannot hide
    /// behind it. A tick that did not overrun is no pressure at any share of the budget.
    #[test]
    fn encode_chain_pressure_fires_at_eighty_percent_of_budget() {
        let ms = std::time::Duration::from_millis;
        assert!(!encode_chain_pressure(ms(10), 3_000_000, false, true));
        assert!(encode_chain_pressure(ms(10), 8_000_000, false, true));
        assert!(encode_chain_pressure(ms(10), 13_000_000, false, true));
        assert!(!encode_chain_pressure(
            ms(16) + std::time::Duration::from_micros(667),
            13_000_000,
            false,
            true
        ));
        assert!(encode_chain_pressure(ms(13), 13_000_000, false, true));
        assert!(!encode_chain_pressure(ms(10), 9_900_000, false, false));
    }

    /// A game at 166 fps in a 175 Hz mode: work that ends past the frame interval still
    /// waits for the game's next frame, and loses none. Work that fills the game's period
    /// does.
    #[test]
    fn a_tick_is_late_against_the_loops_period_not_the_frame_interval() {
        let us = std::time::Duration::from_micros;
        let (interval, period) = (us(5_714), us(6_030));
        assert!(!tick_fills(period, us(5_800)));
        assert!(tick_fills(period, us(5_900)));
        assert!(tick_fills(interval, us(5_600)));
        assert!(!tick_fills(interval, us(5_400)));
    }

    /// A third of a second behind escalates at any refresh, and 20 ticks at the least.
    #[test]
    fn the_escalation_line_is_a_time_not_a_tick_count() {
        let hz = |hz: u64| std::time::Duration::from_nanos(1_000_000_000 / hz);
        assert_eq!(escalate_at(hz(30)), 20);
        assert_eq!(escalate_at(hz(60)), 20);
        assert_eq!(escalate_at(hz(120)), 39);
        assert_eq!(escalate_at(hz(175)), 58);
    }

    /// Pipelined, a blocking 7 ms copy at 120 Hz holds cadence; only a full budget is behind.
    #[test]
    fn a_pipelined_chain_is_pressure_only_at_the_full_budget() {
        let budget = std::time::Duration::from_micros(8333);
        assert!(encode_chain_pressure(budget, 7_000_000, false, true));
        assert!(!encode_chain_pressure(budget, 7_000_000, true, true));
        assert!(!encode_chain_pressure(budget, 8_332_000, true, true));
        assert!(encode_chain_pressure(budget, 8_333_000, true, false));
        assert!(encode_chain_pressure(budget, 12_000_000, true, true));
    }

    #[test]
    fn the_behind_budget_tracks_the_source_not_the_negotiated_refresh() {
        let interval = std::time::Duration::from_micros(8333);
        let us = |d: std::time::Duration| d.as_micros() as u64;

        assert_eq!(cadence_budget(interval, None), interval);
        assert_eq!(
            us(cadence_budget(interval, Some(16_600_000))),
            16_600,
            "a 60 fps source's frames have 16.6 ms of real budget"
        );
        assert_eq!(us(cadence_budget(interval, Some(8_333_000))), 8_333);
        assert_eq!(cadence_budget(interval, Some(4_000_000)), interval);
        assert_eq!(cadence_budget(interval, Some(500_000_000)), interval * 4);
    }

    #[test]
    fn recovery_marks_land_every_period_and_rephase_at_idr() {
        let period = 4;
        let mut pos = 0u32;
        let marks: Vec<bool> = (0..10)
            .map(|_| mark_recovery_boundary(&mut pos, false, period))
            .collect();
        assert_eq!(
            marks,
            vec![false, false, false, true, false, false, false, true, false, false]
        );

        let mut pos = 0u32;
        assert!(!mark_recovery_boundary(&mut pos, false, period));
        assert!(!mark_recovery_boundary(&mut pos, false, period));
        assert!(!mark_recovery_boundary(&mut pos, true, period));
        assert!(!mark_recovery_boundary(&mut pos, false, period));
        assert!(!mark_recovery_boundary(&mut pos, false, period));
        assert!(!mark_recovery_boundary(&mut pos, false, period));
        assert!(mark_recovery_boundary(&mut pos, false, period));
    }

    /// A recovery wave is open from its start to its close, or to a keyframe in its place. A
    /// wave queued behind one that closes unmarked keeps it open.
    #[test]
    fn a_wave_is_open_from_its_start_to_its_close() {
        let caps = crate::encode::EncoderCaps::default();
        let (mut pos, mut open) = (0, false);
        let mut au = |keyframe, point, close| {
            super::au_flags(
                &caps,
                &mut pos,
                &mut open,
                keyframe,
                point,
                close,
                false,
                false,
                false,
                &Default::default(),
            );
            open
        };
        assert!(!au(false, false, false), "no wave");
        assert!(au(false, true, false), "its start");
        assert!(au(false, false, false), "inside it");
        assert!(au(false, true, false), "the one behind it starts");
        assert!(!au(false, true, true), "its close");
        assert!(au(false, true, false));
        assert!(!au(true, false, false), "a keyframe");
        assert!(!au(false, false, false));
    }

    /// A VR session holds its repeats, and takes the flat stream's pace while something waits
    /// on the next submit. A flat stream holds one only behind an access unit that will ring.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_vr_session_repeats_early_only_for_what_waits_on_a_submit() {
        let dir = tempfile::tempdir().expect("a runtime dir");
        let mut f = super::super::swap::tests::fake();
        f.st.clock.inflight.clear();
        assert!(!f.st.holds_repeat(), "a flat stream");
        f.st.vr = Some(super::super::vr::vr_session(dir.path()));
        assert!(f.st.holds_repeat(), "a late frame");
        f.st.wave_open = true;
        assert!(!f.st.holds_repeat(), "a recovery wave's next stripe");
        f.st.wave_open = false;
        f.st.owed_idr = true;
        assert!(!f.st.holds_repeat(), "the host's own keyframe");
        f.st.owed_idr = false;
        f.st.frame_unsent = true;
        assert!(!f.st.holds_repeat(), "a frame a full encoder skipped");
        f.st.frame_unsent = false;
        f.st.clock.inflight.push_back((1, 1, false));
        assert!(
            !f.st.holds_repeat(),
            "an access unit of an encoder that rings nothing"
        );
        f.st.au_rings = true;
        assert!(f.st.holds_repeat(), "one that rings");
        f.st.clock.inflight.clear();
        let (now, cooldown) = (std::time::Instant::now(), std::time::Duration::from_secs(2));
        let ask = super::super::recovery::Ask {
            after_idr: true,
            ..Default::default()
        };
        f.st.kf_gate.decide(now, cooldown, Some(now), None, ask);
        assert!(
            !f.st.holds_repeat(),
            "a client's keyframe the cooldown held back"
        );
    }

    /// The stream loop records each fresh frame's quantizer across whole-AU poll (including
    /// depth-2 pipelining), multi-chunk poll (once on the final chunk), and teardown drain, while
    /// skipping repeats of an unchanged picture.
    #[test]
    fn stream_records_fresh_qps_and_skips_repeats() {
        struct QpEnc {
            chunked: bool,
            /// Whole-AU QPs returned by `poll`, or `(chunks_per_au, qp)` for `poll_chunk`.
            qps: std::collections::VecDeque<u32>,
            chunk_idx: usize,
            last_qp: Option<u32>,
            hold_polls: bool,
        }
        impl crate::encode::Encoder for QpEnc {
            fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
                Ok(())
            }
            fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
                if self.hold_polls {
                    return Ok(None);
                }
                let Some(qp) = self.qps.pop_front() else {
                    self.last_qp = None;
                    return Ok(None);
                };
                self.last_qp = Some(qp);
                Ok(Some(crate::encode::EncodedFrame {
                    data: vec![0; 4],
                    pts_ns: 0,
                    keyframe: false,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                }))
            }
            fn supports_chunked_poll(&self) -> bool {
                self.chunked
            }
            fn poll_chunk(&mut self) -> anyhow::Result<Option<crate::encode::AuChunk>> {
                if !self.chunked {
                    return Ok(self.poll()?.map(crate::encode::AuChunk::whole));
                }
                let Some(&qp) = self.qps.front() else {
                    self.last_qp = None;
                    return Ok(None);
                };
                let first = self.chunk_idx == 0;
                let last = self.chunk_idx == 1;
                if last {
                    self.qps.pop_front();
                    self.chunk_idx = 0;
                    self.last_qp = Some(qp);
                } else {
                    self.chunk_idx += 1;
                    self.last_qp = None;
                }
                Ok(Some(crate::encode::AuChunk {
                    data: vec![0; 4],
                    pts_ns: 0,
                    keyframe: false,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                    first,
                    last,
                }))
            }
            fn last_avg_qp(&self) -> Option<u32> {
                self.last_qp
            }
            fn flush(&mut self) -> anyhow::Result<()> {
                Ok(())
            }
        }
        let tick = |repeat| super::Tick {
            t_cap: std::time::Instant::now(),
            cap_us: 0,
            repeat,
            measure: false,
        };
        let summary = |frames, mean, p90, max| crate::telemetry::encoder_qp::QpSummary {
            frames,
            mean,
            p90,
            max,
        };

        // 1. Whole-AU path: fresh (24), repeat (48 -> skipped), fresh (36).
        let mut f = super::super::swap::tests::fake();
        let sent = sink(&mut f.st);
        // Each message's repeat flag and quantizer, a chunk's like a whole frame's.
        let marks = || -> Vec<(bool, Option<u8>)> {
            sent.try_iter()
                .filter_map(|m| match m {
                    super::super::send::SendMsg::Frame(f) => Some(f.meta),
                    super::super::send::SendMsg::Chunk(c) => Some(c.meta),
                    _ => None,
                })
                .map(|meta| (meta.repeat, meta.qp))
                .collect()
        };
        f.st.clock.inflight.clear();
        f.st.live.enc = Box::new(QpEnc {
            chunked: false,
            qps: [24, 48, 36].into(),
            chunk_idx: 0,
            last_qp: None,
            hold_polls: false,
        });
        for repeat in [false, true, false] {
            assert!(matches!(
                f.st.encode_and_send(tick(repeat)).unwrap(),
                super::Flow::Next
            ));
        }
        assert_eq!(
            f.st.facts.counters.encoder_qp.take(),
            Some((f.st.plan.codec.bit(), summary(2, 30, 36, 36))),
            "whole-AU poll records fresh frames and skips repeats"
        );
        let want = [(false, Some(24)), (true, None), (false, Some(36))];
        assert_eq!(marks(), want);

        // 2. Depth-2 pipelined order: submit fresh (22) and hold, then submit repeat (50) and
        // poll both. Repeatness follows the retired AU, not the current tick.
        f.st.live.enc = Box::new(QpEnc {
            chunked: false,
            qps: [22, 50].into(),
            chunk_idx: 0,
            last_qp: None,
            hold_polls: true,
        });
        assert!(matches!(
            f.st.encode_and_send(tick(false)).unwrap(),
            super::Flow::Next
        ));
        assert_eq!(f.st.clock.inflight.len(), 1);
        f.st.live.enc = Box::new(QpEnc {
            chunked: false,
            qps: [22, 50].into(),
            chunk_idx: 0,
            last_qp: None,
            hold_polls: false,
        });
        assert!(matches!(
            f.st.encode_and_send(tick(true)).unwrap(),
            super::Flow::Next
        ));
        assert_eq!(
            f.st.facts.counters.encoder_qp.take(),
            Some((f.st.plan.codec.bit(), summary(1, 22, 22, 22))),
            "pipelined poll pairs each AU's QP with its own submit-time repeat flag"
        );
        let want = [(false, Some(22)), (true, None)];
        assert_eq!(marks(), want, "the client hears the same");

        // 3. Chunked path: 2-chunk fresh AU (28 -> recorded once on last), 2-chunk repeat (49).
        f.st.facts.streamed_wire = true;
        f.st.live.enc = Box::new(QpEnc {
            chunked: true,
            qps: [28, 49].into(),
            chunk_idx: 0,
            last_qp: None,
            hold_polls: false,
        });
        for repeat in [false, true] {
            assert!(matches!(
                f.st.encode_and_send(tick(repeat)).unwrap(),
                super::Flow::Next
            ));
        }
        assert_eq!(
            f.st.facts.counters.encoder_qp.take(),
            Some((f.st.plan.codec.bit(), summary(1, 28, 28, 28))),
            "chunked poll records once on the final chunk and skips repeats"
        );
        let want = [(false, None), (false, Some(28)), (true, None), (true, None)];
        assert_eq!(marks(), want, "the last chunk alone carries it");

        // 4. Teardown drain: fresh (31) recorded, repeat (47) skipped.
        f.st.live.enc = Box::new(QpEnc {
            chunked: false,
            qps: [31, 47].into(),
            chunk_idx: 0,
            last_qp: None,
            hold_polls: false,
        });
        f.st.clock.inflight = [(1, 1, false), (2, 2, true)].into();
        f.st.drain();
        assert_eq!(marks(), [(false, Some(31)), (true, None)]);
        assert_eq!(
            f.st.facts.counters.encoder_qp.take(),
            Some((f.st.plan.codec.bit(), summary(1, 31, 31, 31))),
            "drain records fresh in-flight frames and skips repeats"
        );
    }
}

#[cfg(test)]
#[path = "au_wake_tests.rs"]
mod au_wake_tests;
