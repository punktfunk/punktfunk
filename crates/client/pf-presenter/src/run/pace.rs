//! Video pacing: frame intake, the window's clock, each side's share of its glass stamps,
//! and the 1 Hz window.

use super::pace_step::{waits_for_gpu, PaceAction, PaceFacts, PaceState, SideFacts, SideStep};
use super::*;
use crate::present_pace::{pull_in, CadenceProbe, LatchClock, PresentGate};
use crate::slot_pick::SlotPick;
use crate::vk::PresentedSample;
use std::collections::VecDeque;

impl Shell {
    /// This pass's video over every side with a stream: HDR metadata, the glass fold, intake,
    /// the wait for the GPU where it comes before the pick, one pace step over the sides and
    /// its action, and the 1 Hz window. `true` when a frame reached the swapchain, carrying
    /// the overlay with it.
    pub(super) fn video_tick(&mut self, sides: &mut [Side]) -> Result<bool> {
        let mut streams: Vec<(SideId, &mut StreamState)> = (sides.iter_mut())
            .filter_map(|side| Some((side.id, side.stream.as_mut()?)))
            .collect();
        if streams.is_empty() {
            return Ok(false);
        }
        self.clock.note_sides(streams.len());
        // Mastering metadata (0xCE) → the presentation engine, ahead of the frame that needs
        // it. One side's metadata does not describe a window of several: each stream keeps
        // its newest, and sends it once it streams alone.
        let alone = streams.len() == 1;
        for (_, st) in streams.iter_mut() {
            if let Some(c) = &st.connector {
                while let Ok(m) = c.next_hdr_meta(Duration::ZERO) {
                    st.hdr_meta = Some(m);
                }
            }
            if let Some(m) = st.hdr_meta.take_if(|_| alone) {
                self.presenter.set_hdr_metadata(m);
            }
        }
        // Present-wait completions drive the latch clock, the glass gate, and the
        // host-facing grid — drained every pass (a 1 Hz batch would starve all three).
        // Without a glass clock too: the compositor queues a feedback answer per present.
        let samples = self.presenter.take_presented_samples();
        if !samples.is_empty() {
            let locked = self.presenter.vblank_locked();
            let estimated = self.presenter.glass_estimated();
            self.clock
                .fold_glass(&mut streams, &samples, locked, estimated);
        }
        for (_, st) in streams.iter_mut() {
            st.intake();
            st.win.ticks += 1;
        }
        // The frames stay in their stores through the wait, and the pick below sees what
        // landed in it. The present waiter stays off the swapchain until the present.
        let (fifo, now_ns) = (self.presenter.needs_glass_gate(), session::now_ns());
        let waits = |st: &StreamState| waits_for_gpu(fifo, &st.pacer, st.front_due_ns(), now_ns);
        let _turn = if streams.iter().any(|(_, st)| waits(st)) {
            let turn = self.presenter.wait_drawn();
            streams.iter_mut().for_each(|(_, st)| st.intake());
            turn
        } else {
            None
        };
        // A side's first SDR picture waits while another side still shows HDR, so the screen
        // turns once.
        let hdr_shown = (streams.iter()).any(|(_, st)| st.ready_announced && st.hdr);
        for (_, st) in streams.iter_mut() {
            st.waits_sdr = !st.ready_announced
                && hdr_shown
                && (st.store.front()).is_some_and(|p| !is_pq(&p.frame.image));
        }
        // gamescope's root window where there is one: its presentation feedback never sends
        // the zero. Elsewhere the compositor's feedback, while fullscreen only: Mutter 48 to
        // 51 sends the zero for a window too, with variable refresh merely switched on.
        #[cfg(target_os = "linux")]
        let compositor_vrr = match &self.overlay_focus {
            Some(of) => Some(of.vrr()),
            None => (self.presenter.compositor_variable()).map(|on| on && self.fullscreen),
        };
        #[cfg(not(target_os = "linux"))]
        let compositor_vrr = None;
        self.clock.note_refresh(&self.presenter, compositor_vrr);
        let now_ns = session::now_ns();
        let facts = (self.clock).facts(&self.presenter, self.pacing_active, now_ns, streams.len());
        let side_facts: Vec<SideFacts> = (streams.iter_mut())
            .map(|(_, st)| st.side_facts(&facts))
            .collect();
        // At a latch slot the newest due frame wins; everywhere else the store's own rule.
        let due = move |p: &Paced| p.due_ns <= now_ns as i64;
        let mut takes: Vec<_> = (streams.iter_mut().zip(&side_facts))
            .map(|((_, st), f)| {
                let newest = f.on_grid(facts.anchored) && !f.smoothing;
                move || match (st.waits_sdr, newest) {
                    (true, _) => None,
                    (false, true) => st.store.take_newest_due(due),
                    (false, false) => st.store.take(due),
                }
            })
            .collect();
        let mut steps: Vec<SideStep<'_, Paced>> = (takes.iter_mut().zip(side_facts))
            .map(|(take, facts)| SideStep {
                facts,
                take,
                frame: None,
            })
            .collect();
        let action = self.clock.step(&facts, &mut steps);
        let frames: Vec<Option<Paced>> = steps.into_iter().map(|step| step.frame).collect();
        drop(takes);
        let presented = match action {
            PaceAction::Vend { aim_ns } => {
                self.present_vended(&mut streams, frames, aim_ns, now_ns)?
            }
            PaceAction::Park => {
                for ((_, st), frame) in streams.iter_mut().zip(frames) {
                    if let Some(frame) = frame {
                        st.store.put_back(frame);
                    }
                }
                false
            }
            // The loop's sleep is `wake_timeout`: the same rule over the stores as they stand.
            PaceAction::Wait => false,
        };
        // Nothing taken in is waiting on this pass any more, unless the presenter was busy.
        if !self.clock.pace.is_busy() {
            for (_, st) in &streams {
                if let Some((turn, frame)) = &st.newest_turn {
                    turn.end(*frame);
                }
            }
        }
        // Close the overlay window once per second.
        if self.clock.second.elapsed() >= Duration::from_secs(1) {
            let mut window: Vec<&mut StreamState> = streams.into_iter().map(|(_, st)| st).collect();
            self.close_present_window(&mut window);
        }
        Ok(presented)
    }

    /// Present the frames the pace step vended at `aim_ns`, at most one per stream in
    /// `streams`, in one present of every side, then book them: each side's HUD window and
    /// ready line, and under a glass clock the window's booking, which hands each side its own
    /// frame's stamp. `true` when a frame reached the swapchain.
    fn present_vended(
        &mut self,
        streams: &mut [(SideId, &mut StreamState)],
        frames: Vec<Option<Paced>>,
        aim_ns: u64,
        now_ns: u64,
    ) -> Result<bool> {
        let lone = self.layout.count() == 1;
        // Each frame through its stream's lane: `(stream, lane, image for the window's present)`.
        let mut lanes: Vec<(usize, Laned, Option<DecodedImage>)> = Vec::with_capacity(1);
        for (i, paced) in frames.into_iter().enumerate() {
            let Some(paced) = paced else {
                continue;
            };
            let st = &mut *streams[i].1;
            let (pts_ns, decoded_ns) = (paced.frame.pts_ns, paced.frame.decoded_ns);
            tracing::trace!(
                pts_ns,
                // Present pass against the due time (0 = none); against arrival otherwise.
                slip_us = (now_ns as i64 - paced.due_ns) / 1000 * i64::from(paced.due_ns != 0),
                waited_us = now_ns.saturating_sub(decoded_ns) / 1000,
                "frame out"
            );
            // Resize end: a frame at the steered target size means the new-mode
            // picture is here.
            let (fw, fh) = paced.frame.image.dimensions();
            st.resize_overlay.decoded(fw, fh);
            st.last_video = Some((fw, fh));
            if let Some((laned, image)) = st.lane(&mut self.presenter, paced, lone)? {
                lanes.push((i, laned, image));
            }
        }
        // One present of every side for the frames no native lane showed; the presenter
        // borrows a CPU frame, which stays here.
        let mut cpu = Vec::new();
        let mut inputs = Vec::new();
        for (i, _, image) in lanes.iter_mut() {
            match image.take().map(owned_input) {
                Some(Ok(input)) => inputs.push((streams[*i].0, input)),
                Some(Err(c)) => cpu.push((streams[*i].0, c)),
                None => {}
            }
        }
        let mut went: Option<Result<Presented>> = None;
        // A busy present's frames, back for their stores.
        let mut back: Vec<(SideId, DecodedImage)> = Vec::new();
        if !inputs.is_empty() || !cpu.is_empty() {
            let (owned, borrowed) = (&mut inputs, &cpu);
            let presented = self.present_sides(move |side| {
                if let Some(k) = owned.iter().position(|(s, _)| *s == side) {
                    return owned.swap_remove(k).1;
                }
                match borrowed.iter().find(|(s, _)| *s == side) {
                    Some((_, c)) => FrameInput::Cpu(c),
                    None => FrameInput::Redraw,
                }
            });
            went = Some(match presented {
                Ok((presented, pics)) => {
                    if let Presented::Busy(_) = presented {
                        let pics = pics.into_iter();
                        back.extend(pics.filter_map(|p| Some((p.side, p.input.into_image()?))));
                        back.extend(cpu.drain(..).map(|(side, c)| (side, DecodedImage::Cpu(c))));
                    }
                    Ok(presented)
                }
                Err(e) => Err(e),
            });
        }
        // Import/CSC failure is survivable — a hardware streak means this box
        // cannot do the hw path. A lost device is not survivable and must not demote.
        if let Some(Err(e)) = went.take_if(|w| w.as_ref().is_err_and(device_lost)) {
            return Err(e).context("GPU device lost");
        }
        // What each frame's present did, settled on its stream.
        let mut shown = Vec::with_capacity(lanes.len());
        let mut busy = None;
        for (i, laned, _) in &lanes {
            let (side, st) = (streams[*i].0, &mut *streams[*i].1);
            let res = match (laned.native, &went) {
                (Some(true), _) => Ok(Shown::Yes),
                (Some(false), _) => Ok(Shown::Stale),
                (None, Some(Ok(Presented::Shown))) => Ok(Shown::Yes),
                (None, Some(Ok(Presented::Stale))) => Ok(Shown::Stale),
                (None, Some(Ok(Presented::Busy(on)))) => {
                    let image =
                        (back.iter().position(|(s, _)| *s == side)).map(|k| back.swap_remove(k).1);
                    busy = Some((*on, busy.is_some_and(|(_, r)| r) || image.is_some()));
                    Ok(Shown::Busy(image, *on))
                }
                (None, Some(Err(e))) if charged(side, e) => Err(e),
                (None, Some(Err(_))) => Ok(Shown::Stale),
                (None, None) => continue,
            };
            if st.settle(laned, res) {
                shown.push(*i);
            }
        }
        if let Some((on, returned)) = busy {
            self.clock.note_busy(on, returned);
        }
        let Some(&first) = shown.first() else {
            return Ok(false);
        };
        self.overlay_damage.video_presented(Instant::now());
        // The shell hears of the window's first picture, not of each side's.
        let mut window_ready = streams.iter().any(|(_, st)| st.ready_announced);
        for &i in &shown {
            let (side, st) = (streams[i].0, &mut *streams[i].1);
            st.win.push(&self.presenter, side);
            if !st.ready_announced {
                st.ready_announced = true;
                if self.opts.json_status && !std::mem::replace(&mut window_ready, true) {
                    emit(SessionLine::Ready);
                }
                if let Some(o) = self.overlay.as_mut() {
                    o.first_picture(side);
                }
            }
        }
        let stamps = |i: usize| {
            let laned = lanes.iter().find(|(k, ..)| *k == i).map(|(_, l, _)| l);
            laned.map_or((0, 0), |l| (l.stamps.0, l.stamps.1))
        };
        if self.presenter.present_timing_active() {
            // Hand the first frame's stamps to the present-wait waiter — e2e/display
            // samples arrive via `take_presented_samples` with a true on-glass stamp.
            let (pts_ns, decoded_ns) = stamps(first);
            self.presenter.note_presented(pts_ns, decoded_ns);
            let outstanding = self.presenter.presents_outstanding();
            let frames: Vec<(SideId, u64, u64)> = (shown.iter())
                .map(|&i| (streams[i].0, stamps(i).0, stamps(i).1))
                .collect();
            let latency = shown.iter().all(|&i| !streams[i].1.store.is_smoothing());
            let taken_over = self.clock.booked(&frames, aim_ns, now_ns, latency);
            let st = &mut *streams[first].1;
            st.win.out_max = st.win.out_max.max(outstanding);
            st.win.taken_over += u32::from(taken_over);
        } else {
            for &i in &shown {
                let (pts_ns, decoded_ns) = stamps(i);
                streams[i].1.note_submitted(pts_ns, decoded_ns);
            }
        }
        Ok(true)
    }

    /// The 1 Hz close of the window and of every side's numbers: each side's HUD window and
    /// presenter line, the running cache the ring's End game reads, and the window's gate
    /// counters and adaptive slot margin. The margin moves after the first side's HUD
    /// window and before any presenter line, which prints it.
    fn close_present_window(&mut self, sides: &mut [&mut StreamState]) {
        #[cfg(windows)]
        crate::win32::note_exclusive_ownership();
        let (gated, forced) = self.clock.gate.take_counters();
        let unshown = self.presenter.take_unshown();
        self.clock.last_forced = forced;
        // Drained once: the native lane's count where it showed anything, else the
        // compositor's word on the swapchain.
        #[cfg(target_os = "linux")]
        let native_zero_copy = self.presenter.take_native_zero_copy();
        #[cfg(not(target_os = "linux"))]
        let native_zero_copy = (0u32, 0u32);
        #[cfg(target_os = "linux")]
        let scanout = (native_zero_copy.1 > 0)
            .then_some(native_zero_copy)
            .or_else(|| self.presenter.take_scanout());
        #[cfg(not(target_os = "linux"))]
        let scanout = None;
        // Under MAILBOX a missed latch leaves no stamp: the successor replaces the frame and
        // the engine reports it unshown. Both feed the margin, for either intent on a grid.
        // A present given up on purpose is no miss. Misses count presents, not the frames a
        // present carried.
        let misses = std::mem::take(&mut self.clock.missed);
        let early = std::mem::take(&mut self.clock.early);
        let taken_over: u32 = sides.iter().map(|st| st.win.taken_over).sum();
        let unaimed = unshown.saturating_sub(taken_over);
        let on_grid = sides.iter().any(|st| {
            (st.store.is_smoothing() || st.pacer.paces_latency()) && !st.pacer.free_running()
        });
        // From a settled window only: a stream still ramping, or arrival jitter past an
        // eighth of a period, misses latches for reasons of its own and would widen the
        // margin to its cap in the first seconds of every session.
        let period = self.clock.latch.period_ns();
        let settled = sides.iter().all(|st| {
            let shown: u64 = st.win.steps.iter().map(|&n| u64::from(n)).sum();
            shown.saturating_mul(st.source_interval_ns.max(0) as u64) >= 800_000_000
                && st.pacer.health().jitter_ns < period as i64 / 8
        });
        for (i, st) in sides.iter_mut().enumerate() {
            if let Some(c) = &st.connector {
                // TTL-gated: this asks the host only when the last answer has expired.
                pf_client_core::library::refresh_running(
                    &st.params.host,
                    c.mgmt_port(),
                    st.params.port,
                    &st.fp_hex,
                );
            }
            let [import, submit, fence, acquire, queue_present] = st.win.take_timings();
            // Drained once per window and shared by the HUD and the log line — a
            // second `take_counters` would read zeros.
            let (replaced, q_drop) = st.store.take_counters();
            let cadence_err = hud::Summary::of(&mut st.win.cadence_err_us);
            st.win.cadence_err_us.clear();
            let grid_err = hud::Summary::of(&mut st.win.grid_err_us);
            st.win.grid_err_us.clear();
            let present = PresentCounters {
                mode: self.presenter.present_mode_name(),
                vrr: self.clock.cadence.verdict(),
                smoothing: st.store.is_smoothing(),
                q_drop,
                gated,
                forced,
                scanout,
            };
            let always = self.opts.control.is_some();
            let (pace_ms, latch_ms) = close_window(st, &self.presenter, &present, replaced, always);
            // Submit → our GPU done (latch) and GPU done → glass (floor), p50 and the
            // window's worst: a hold after the present call lands in one of the two.
            let ms = |us: u32| us as f32 / 1000.0;
            let (latch_max_ms, floor_ms, floor_max_ms) =
                st.last_snap.as_ref().map_or((0.0, 0.0, 0.0), |s| {
                    (
                        ms(s.latch.max_us),
                        ms(s.os_floor.p50_us),
                        ms(s.os_floor.max_us),
                    )
                });
            if i == 0 {
                let clock = &mut self.clock;
                clock.second = Instant::now();
                if on_grid && settled && clock.slots.note_window(misses + unaimed, early) {
                    tracing::info!(
                        margin_us = clock.slots.margin_ns() / 1000,
                        misses,
                        unshown,
                        "slot margin widened (missed or replaced latches)"
                    );
                }
            }
            // The 1 Hz presenter line at any HUD tier: the field bundle's only record of
            // where a frame went after decode and how evenly the glass stepped.
            if self.pacing_active {
                let cadence_health = st.pacer.health();
                let shown: u32 = st.win.steps.iter().sum();
                let mode_count = st.win.steps.iter().copied().max().unwrap_or(0);
                // Spacings off the most common step, per mille of the window's presents.
                let judder = if shown > 0 {
                    u64::from(shown - mode_count) * 1000 / u64::from(shown)
                } else {
                    0
                };
                tracing::info!(
                    smoothing = present.smoothing,
                    // The latency intent held for its due time or its slot: a measured panel.
                    paced = st.pacer.paces_latency(),
                    mode = present.mode,
                    // Where the display stamps came from; `none` means the glass fields
                    // below (steps, judder, misses, gated) measured nothing.
                    glass = self.presenter.glass_source(),
                    vrr = present.vrr.label(),
                    native_zero_copy = ?native_zero_copy,
                    scanout = ?present.scanout,
                    replaced,
                    q_drop,
                    repeats = st.win.repeats,
                    // Loop passes this second: far above the frame rate is a spin.
                    ticks = st.win.ticks,
                    // On-glass spacing error against the source's spacing, per shown frame.
                    cadence_err_us = cadence_err.p50_us,
                    cadence_err_p95_us = cadence_err.p95_us,
                    // Stamps the engine took itself, and how far the on-glass spacing sat
                    // from a whole number of refreshes: a fixed panel's is stamp noise.
                    exact = st.win.exact,
                    grid_err_us = grid_err.p50_us,
                    grid_err_p95_us = grid_err.p95_us,
                    // Presents the engine never showed: replaced before a refresh took them.
                    unshown,
                    gated,
                    forced,
                    misses = st.win.misses,
                    // Frames shown before the latch they were aimed at: the lead is long.
                    early = st.win.early,
                    // Presents that took the latch of the present before them.
                    taken_over = st.win.taken_over,
                    out_max = st.win.out_max,
                    steps = ?st.win.steps,
                    busy = ?st.win.busy,
                    judder,
                    pace_ms,
                    latch_ms,
                    latch_max_ms,
                    floor_ms,
                    floor_max_ms,
                    import_us = import.p50_us,
                    submit_us = submit.p50_us,
                    submit_max_us = submit.max_us,
                    fence_us = fence.p50_us,
                    fence_max_us = fence.max_us,
                    acquire_us = acquire.p50_us,
                    acquire_max_us = acquire.max_us,
                    present_us = queue_present.p50_us,
                    period_us = self.clock.latch.period_ns() / 1000,
                    // The output's own vblank spacing where a waiter measures it; 0 elsewhere.
                    refresh_us = self.presenter.measured_refresh_ns().unwrap_or(0) / 1000,
                    margin_us = self.clock.slots.margin_ns() / 1000,
                    // Submit lead ahead of the aimed latch (smoothing on a grid).
                    lead_us = self.clock.slots.lead_ns(self.clock.latch.period_ns()) / 1000,
                    // Cadence loop's current hold and the jitter it is sized from,
                    // plus frames whose due time had already passed when they arrived.
                    // Cumulative/instantaneous, not window sums like the counters above.
                    cushion_us = cadence_health.cushion_ns / 1000,
                    jitter_us = cadence_health.jitter_ns / 1000,
                    tail_us = cadence_health.tail_ns / 1000,
                    late = cadence_health.late,
                    "presenter window"
                );
            }
            st.win.reset_counts();
        }
    }
}

impl StreamState {
    /// Fold the glass stamps of this stream's own frames into its numbers: the e2e the
    /// audio plane chases, the HUD's display split, latch misses, steps and spacing error.
    /// `w` is the window whose presents carried them, as it stood before their batch.
    fn fold_glass<'a>(&mut self, glass: impl Iterator<Item = &'a SideGlass>, w: &WindowClock) {
        let clock_offset_ns = self.clock_offset_ns();
        let period = w.latch.period_ns();
        for g in glass {
            let (s, target_ns) = (&g.sample, g.target_ns);
            self.win.exact += u32::from(s.exact);
            if self.last_displayed_ns != 0 && s.displayed_ns > self.last_displayed_ns {
                let off = off_grid_ns(s.displayed_ns - self.last_displayed_ns, w.mode_period_ns);
                self.win
                    .grid_err_us
                    .push((off / 1000).min(u64::from(u32::MAX)) as u32);
            }
            // Hand the audio plane the figure it has to hit: the on-glass branch.
            self.publish_e2e(clock_offset_ns, s.displayed_ns, s.pts_ns);
            if let Some(c) = &self.connector {
                c.hud().note_displayed_split(
                    s.pts_ns,
                    s.decoded_ns,
                    s.submitted_ns,
                    s.gpu_done_ns,
                    s.displayed_ns,
                );
            }
            if let Some((missed, early)) = g.latch(self.store.is_smoothing(), w) {
                self.win.misses += u32::from(missed);
                self.win.early += u32::from(early);
            }
            tracing::trace!(
                pts_ns = s.pts_ns,
                displayed_ns = s.displayed_ns,
                target_ns,
                submitted_ns = s.submitted_ns,
                gpu_done_ns = s.gpu_done_ns,
                "frame glass"
            );
            if self.last_displayed_ns != 0 && period > 0 {
                let steps =
                    (s.displayed_ns.saturating_sub(self.last_displayed_ns) + period / 2) / period;
                self.win.steps[(steps as usize).min(5)] += 1;
            }
            // On-glass spacing against the source's own: valid on a fixed panel and a
            // variable one alike, where whole-period steps mean nothing.
            if self.last_displayed_ns != 0 && s.pts_ns > self.last_shown_pts_ns {
                let glass = s.displayed_ns.saturating_sub(self.last_displayed_ns);
                let source = s.pts_ns - self.last_shown_pts_ns;
                let err_us = glass.abs_diff(source) / 1000;
                self.win
                    .cadence_err_us
                    .push(err_us.min(u64::from(u32::MAX)) as u32);
            }
            self.last_shown_pts_ns = s.pts_ns;
            self.last_displayed_ns = s.displayed_ns;
        }
    }

    /// Intake into the intent store, taking up the newest wavelet frame's present turn.
    /// PyroWave collapses smoothness to latency: its plane-ring retirement assumes the
    /// newest-wins hand-off, and all-intra frames make buffering moot.
    pub(super) fn intake(&mut self) {
        while let Some(f) = self.frames.try_recv() {
            let repeat = f.repeat;
            self.win.repeats += u32::from(repeat);
            #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
            if let DecodedImage::PyroWave(p) = &f.image {
                self.newest_turn = Some((p.present.clone(), p.turn));
            }
            #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
            if self.store.is_smoothing() && matches!(f.image, DecodedImage::PyroWave(_)) {
                self.store.force_latency();
                if !self.pyro_latency_forced {
                    self.pyro_latency_forced = true;
                    tracing::info!(
                        "PyroWave stream — smoothness buffering does not apply \
                         (latency pacing)"
                    );
                }
            }
            // Intent after any PyroWave collapse above, so a wavelet stream folds
            // nothing into a loop it will never consult.
            let smoothing = self.store.is_smoothing();
            // A repeat is shown on arrival and stays out of the cadence clock: it is the
            // picture already on glass, and its near-free encode would read as an early
            // arrival. Shown, it keeps a VRR panel off its own refresh filler.
            let due_ns = if repeat {
                0
            } else {
                self.pacer
                    .due_ns(smoothing, f.pts_ns, f.decoded_ns, self.source_interval_ns)
                    .unwrap_or(0)
            };
            tracing::trace!(
                pts_ns = f.pts_ns,
                repeat,
                // Hold the pacer asks for; negative means the frame arrived past its due time.
                hold_us = (due_ns - f.decoded_ns as i64) / 1000 * i64::from(due_ns != 0),
                "frame in"
            );
            let (now_ns, interval_ns) = (session::now_ns() as i64, self.source_interval_ns.max(0));
            self.store.submit_paced(Paced { frame: f, due_ns }, |p| {
                pull_in(&mut p.due_ns, now_ns, interval_ns)
            });
        }
        if let Some((turn, frame)) = &self.newest_turn {
            turn.begin(*frame);
        }
    }

    /// This stream's facts for this pass's pace step. The pacer follows the window's
    /// verdict first, so the step reads this pass's intents. An estimated stamp never builds
    /// the latch grid: on a VRR panel the vblanks it reads follow our own presents.
    fn side_facts(&mut self, w: &PaceFacts) -> SideFacts {
        let smoothing = self.store.is_smoothing();
        self.pacer
            .follow(w.verdict, w.glass && !w.estimated, smoothing);
        self.store.set_paced(self.pacer.paces_latency());
        SideFacts {
            front_due_ns: self.front_due_ns(),
            source_period_ns: self.source_interval_ns.max(0) as u64,
            smoothing,
            paces_latency: self.pacer.paces_latency(),
            free_running: self.pacer.free_running(),
        }
    }

    /// When the store's front frame is due; a negative due time is due now.
    fn front_due_ns(&self) -> Option<u64> {
        self.store.front().map(|p| p.due_ns.max(0) as u64)
    }

    /// One paced frame into its lane, ahead of the window's present: the stream's HDR flags
    /// follow it, and while the window shows this side alone (`lone`) a native lane presents
    /// it itself. Answers the lane and the frame left for the window's present; `None` when
    /// the lane is drained or demoted and the frame drops.
    fn lane(
        &mut self,
        presenter: &mut Presenter,
        paced: Paced,
        lone: bool,
    ) -> Result<Option<(Laned, Option<DecodedImage>)>> {
        let Paced {
            frame:
                DecodedFrame {
                    pts_ns,
                    decoded_ns,
                    returned_ns,
                    repeat: _,
                    image,
                },
            due_ns,
        } = paced;
        let started_ns = session::now_ns();
        let laned = |rung| Laned {
            rung,
            native: None,
            stamps: (pts_ns, decoded_ns, returned_ns),
            due_ns,
            started_ns,
        };
        let (laned, image) = match image {
            // PyroWave: already on the presenter's device and fence-complete — a
            // present failure has no demote rung; only device loss ends the session.
            #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
            DecodedImage::PyroWave(f) => {
                // Wavelet stream carries negotiated ColorInfo (no VUI): a PQ
                // session presents through the HDR10 path like the H.26x codecs.
                self.hdr = f.color.is_pq();
                self.hdr_untonemapped = false;
                let laned = laned(Rung::PyroWave);
                // The native lane first: the planes copied into the window's buffer.
                use crate::vk::NativeVkOutcome as Native;
                let went = match lone {
                    true => presenter.present_native_pyro(f, pts_ns, decoded_ns),
                    false => Native::Declined(f),
                };
                match went {
                    Native::Shown => (native(laned, true), None),
                    Native::Dropped => (native(laned, false), None),
                    Native::Declined(f) => (laned, Some(DecodedImage::PyroWave(f))),
                }
            }
            DecodedImage::Cpu(c) => {
                self.hdr = c.color.is_pq();
                // Software lane uploads planes into the same planar CSC pass as
                // hardware, so PQ is tone-mapped there too.
                self.hdr_untonemapped = false;
                (laned(Rung::Software), Some(DecodedImage::Cpu(c)))
            }
            // VAAPI output: dmabuf fds plus a plane layout. Import and failure-
            // streak demotion are the same contract as the other hardware arms.
            #[cfg(target_os = "linux")]
            DecodedImage::NativeDmabuf(d)
                if presenter.supports_dmabuf() && !self.health.demoted(Lane::Import) =>
            {
                self.hdr = d.color.is_pq();
                self.hdr_untonemapped = false;
                let laned = laned(Rung::Hardware(Lane::Import));
                // The native lane first: the compositor takes the dma-buf itself.
                use crate::wl_native::Outcome as Native;
                let went = match lone {
                    true => presenter.present_native(d, pts_ns, decoded_ns),
                    false => Native::Declined(d),
                };
                match went {
                    Native::Shown => (native(laned, true), None),
                    Native::Dropped => (native(laned, false), None),
                    Native::Declined(d) => (laned, Some(DecodedImage::NativeDmabuf(d))),
                    Native::DeviceLost(e) => return Err(e).context("GPU device lost"),
                }
            }
            #[cfg(target_os = "linux")]
            DecodedImage::NativeDmabuf(_) => {
                // No import extensions (or already demoted) — the pump demotes the decoder.
                if self.health.demote(Lane::Import) {
                    tracing::warn!(
                        "no dmabuf import support on this device — demoting the decoder"
                    );
                    self.force_software.store(true, Ordering::Relaxed);
                }
                return Ok(None);
            }
            // D3D11VA: shared-texture import, same gate + failure-streak demotion
            // as dmabuf.
            #[cfg(windows)]
            DecodedImage::D3d11(d)
                if presenter.supports_d3d11() && !self.health.demoted(Lane::Import) =>
            {
                self.hdr = d.color().is_pq();
                self.hdr_untonemapped = false;
                (
                    laned(Rung::Hardware(Lane::Import)),
                    Some(DecodedImage::D3d11(d)),
                )
            }
            #[cfg(windows)]
            DecodedImage::D3d11(_) => {
                // No import extensions (or already demoted) — the pump demotes the decoder.
                if self.health.demote(Lane::Import) {
                    tracing::warn!(
                        "no win32 external-memory import on this device — demoting the decoder"
                    );
                    self.force_software.store(true, Ordering::Relaxed);
                }
                return Ok(None);
            }
            // Native Vulkan Video: decoded on the presenter's own device —
            // present is views + CSC, no import step. Same failure-streak demotion.
            // A drained/demoted frame drops through the arm below — its guard
            // still returns the decoder's slot.
            DecodedImage::NativeVk(v) if !self.health.demoted(Lane::Vulkan) => {
                self.hdr = v.color.is_pq();
                self.hdr_untonemapped = false;
                let laned = laned(Rung::Hardware(Lane::Vulkan));
                // The native lane first: a copy of the picture as the window's buffer.
                use crate::vk::NativeVkOutcome as Native;
                let went = match lone {
                    true => presenter.present_native_vk(v, pts_ns, decoded_ns),
                    false => Native::Declined(v),
                };
                match went {
                    Native::Shown => (native(laned, true), None),
                    Native::Dropped => (native(laned, false), None),
                    Native::Declined(v) => (laned, Some(DecodedImage::NativeVk(v))),
                }
            }
            DecodedImage::NativeVk(_) => return Ok(None), // demoted — drain until rebuild
        };
        Ok(Some((laned, image)))
    }

    /// What became of this stream's frame through `l`'s lane. `Ok(true)`: it reached the
    /// swapchain, and lane entry → now is Moonlight's rendering time. A busy present holds
    /// the frame for a retry; a failure runs the lane's [`Rung`] policy.
    fn settle(&mut self, l: &Laned, res: Result<Shown, &anyhow::Error>) -> bool {
        match res {
            Ok(Shown::Busy(image, on)) => {
                self.hold_busy(on, image, l.stamps, l.due_ns);
                false
            }
            Ok(shown) => {
                let shown = matches!(shown, Shown::Yes);
                self.health.presented(l.rung, shown);
                if let Some(c) = self.connector.as_ref().filter(|_| shown) {
                    let hud = c.hud();
                    hud.note_moonlight_render(l.stamps.2, l.started_ns, session::now_ns());
                }
                shown
            }
            Err(e) => {
                if self.health.failed(l.rung, e) {
                    tracing::warn!("demoting the decoder");
                    self.force_software.store(true, Ordering::Relaxed);
                }
                false
            }
        }
    }

    /// No glass stamps: the submit instant stands in for the display time — for the
    /// audio plane's e2e and the HUD. The latch clock keeps its seed: a submit
    /// instant is not a latch, and the drain runs free without stamps.
    fn note_submitted(&mut self, pts_ns: u64, decoded_ns: u64) {
        let displayed_ns = session::now_ns();
        // Same hand-off as the glass-stamped branch. Anchored on submit, so it
        // understates the video leg by up to a refresh: inside the audio deadband.
        self.publish_e2e(self.clock_offset_ns(), displayed_ns, pts_ns);
        if let Some(c) = &self.connector {
            c.hud().note_displayed(pts_ns, decoded_ns, 0, displayed_ns);
        }
    }

    /// Host↔client clock offset, `0` until Connected. Loaded per use so a mid-stream
    /// re-sync keeps e2e honest after an NTP step.
    fn clock_offset_ns(&self) -> i64 {
        self.clock_offset
            .as_ref()
            .map_or(0, |o| o.load(Ordering::Relaxed))
    }

    /// Hand the audio plane the video leg's e2e for one displayed frame.
    fn publish_e2e(&self, clock_offset_ns: i64, displayed_ns: u64, pts_ns: u64) {
        if let (Some(e2e), Some(c)) = (
            e2e_ns(clock_offset_ns, displayed_ns, pts_ns),
            &self.video_e2e,
        ) {
            c.store(e2e, Ordering::Relaxed);
        }
    }
}

/// One stream's second of presents, closed into its HUD and its presenter line when the
/// window's second closes.
pub(super) struct PresentWindow {
    /// Per present: D3D11 import lookup (0 off that lane) and `vkQueueSubmit` wall time,
    /// for the presenter window line.
    import_us: Vec<u32>,
    submit_us: Vec<u32>,
    /// Per present: the in-flight fence wait, `vkAcquireNextImageKHR`, `vkQueuePresentKHR`.
    fence_us: Vec<u32>,
    acquire_us: Vec<u32>,
    present_us: Vec<u32>,
    /// This window's latch misses of this stream's frames, as `fold_glass` counts them.
    /// Adaptive margin's error signal.
    misses: u32,
    /// This window's frames shown before the latch they were aimed at.
    early: u32,
    /// This window's presents aimed at the latch of the present before them.
    taken_over: u32,
    out_max: usize,
    /// Consecutive on-glass spacings this window, in whole panel periods: `[0, 1, 2, 3, 4, 5+]`.
    /// The mode is the expected step; everything else is judder.
    steps: [u32; 6],
    /// Non-blocking presents that came back busy this window: [fence, acquire].
    busy: [u32; 2],
    /// Host repeats taken in: shown, and kept out of the cadence clock.
    repeats: u32,
    /// Run-loop passes.
    ticks: u32,
    /// Per shown frame: |on-glass spacing − source spacing| to the frame before it, µs.
    cadence_err_us: Vec<u32>,
    /// Samples whose stamp the engine took itself.
    exact: u32,
    /// Per shown frame: how far its on-glass spacing sat from a whole number of
    /// refreshes, µs.
    grid_err_us: Vec<u32>,
}

impl PresentWindow {
    pub(super) fn new() -> PresentWindow {
        PresentWindow {
            import_us: Vec::with_capacity(256),
            submit_us: Vec::with_capacity(256),
            fence_us: Vec::with_capacity(256),
            acquire_us: Vec::with_capacity(256),
            present_us: Vec::with_capacity(256),
            misses: 0,
            early: 0,
            taken_over: 0,
            out_max: 0,
            steps: [0; 6],
            busy: [0; 2],
            repeats: 0,
            ticks: 0,
            cadence_err_us: Vec::with_capacity(256),
            exact: 0,
            grid_err_us: Vec::with_capacity(256),
        }
    }

    /// The last present's wall times for `side`, from the presenter.
    fn push(&mut self, presenter: &Presenter, side: SideId) {
        let (import_us, submit_us) = presenter.last_timings(side);
        self.import_us.push(import_us);
        self.submit_us.push(submit_us);
        let (fence_us, acquire_us, present_us) = presenter.last_waits();
        self.fence_us.push(fence_us);
        self.acquire_us.push(acquire_us);
        self.present_us.push(present_us);
    }

    /// `[import, submit, fence, acquire, present]` over the window, cleared for the next.
    fn take_timings(&mut self) -> [hud::Summary; 5] {
        [
            &mut self.import_us,
            &mut self.submit_us,
            &mut self.fence_us,
            &mut self.acquire_us,
            &mut self.present_us,
        ]
        .map(|v| {
            let s = hud::Summary::of(v);
            v.clear();
            s
        })
    }

    fn reset_counts(&mut self) {
        self.misses = 0;
        self.early = 0;
        self.taken_over = 0;
        self.out_max = 0;
        self.steps = [0; 6];
        self.busy = [0; 2];
        self.repeats = 0;
        self.ticks = 0;
        self.exact = 0;
    }
}

/// Variable refresh as the engine or the compositor states it; `None` where neither speaks.
/// The compositor's word counts off the FIFO family only. Under FIFO the stamps are evidence,
/// and a variable verdict there turns the glass gate off while gamescope's frame limiter
/// still queues FIFO presents.
fn stated_vrr(engine: Option<bool>, compositor: Option<bool>, vblank_locked: bool) -> Option<bool> {
    match (engine, compositor) {
        (None, None) => None,
        (e, c) => Some(e == Some(true) || (c == Some(true) && !vblank_locked)),
    }
}

/// Display time against the frame's host capture stamp, in the host clock. `None` for a
/// non-positive or implausible (10 s or more) figure, which the audio plane must not chase.
fn e2e_ns(clock_offset_ns: i64, displayed_ns: u64, pts_ns: u64) -> Option<u64> {
    let e2e = (displayed_ns as i128 + clock_offset_ns as i128 - pts_ns as i128).max(0) as u64;
    (e2e > 0 && e2e < 10_000_000_000).then_some(e2e)
}

/// Which failure policy a lane's present runs under.
#[derive(Clone, Copy)]
enum Rung {
    /// A hardware lane. A failure streak demotes the decoder.
    Hardware(Lane),
    /// The last rungs: nothing left to demote to.
    #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
    PyroWave,
    Software,
}

/// Where a hardware lane's pictures come from. Each lane demotes the decoder once.
#[derive(Clone, Copy, PartialEq)]
enum Lane {
    /// Imported from the decoder's API: a VAAPI or V4L2 dma-buf, a D3D11 texture.
    Import,
    /// Decoded on the presenter's own device by Vulkan Video.
    Vulkan,
}

impl Lane {
    fn name(self) -> &'static str {
        match self {
            Lane::Import => "hardware",
            Lane::Vulkan => "native vulkan",
        }
    }
}

/// What a present did with its frame, whatever the lane.
enum Shown {
    Yes,
    /// Dropped: the swapchain was out of date and recreated, or another side's frame failed
    /// the present.
    Stale,
    /// No swapchain image yet: the frame comes back for a retry.
    Busy(Option<DecodedImage>, crate::vk::BusyOn),
}

/// A failed present counts against `side`'s lane when the error names that side or no side.
fn charged(side: SideId, e: &anyhow::Error) -> bool {
    crate::vk::PresentError::side(e).is_none_or(|s| s == side)
}

/// One frame through its lane, until its present settles.
struct Laned {
    rung: Rung,
    /// A native lane presented it: `true` shown, `false` dropped. `None`: the window's
    /// present takes it.
    native: Option<bool>,
    /// `(pts, decoded, returned)`.
    stamps: (u64, u64, u64),
    due_ns: i64,
    /// Lane entry: Moonlight's rendering time runs from here.
    started_ns: u64,
}

/// `l` after its native lane presented the frame: `shown`, or dropped.
fn native(l: Laned, shown: bool) -> Laned {
    Laned {
        native: Some(shown),
        ..l
    }
}

/// A decoded image as a present's input. A CPU frame comes back: the present borrows it.
fn owned_input(
    image: DecodedImage,
) -> std::result::Result<FrameInput<'static>, pf_client_core::video::CpuPlanarFrame> {
    Ok(match image {
        DecodedImage::Cpu(c) => return Err(c),
        #[cfg(target_os = "linux")]
        DecodedImage::NativeDmabuf(d) => FrameInput::Dmabuf(d),
        #[cfg(windows)]
        DecodedImage::D3d11(d) => FrameInput::D3d11(d),
        #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
        DecodedImage::PyroWave(f) => FrameInput::PyroWave(f),
        DecodedImage::NativeVk(v) => FrameInput::NativeVk(v),
    })
}

/// Present-failure streaks. A hardware streak of three demotes the decoder, once per lane
/// per session; the last rungs warn on the first failure of a streak and stay quiet until a
/// present succeeds.
#[derive(Default)]
pub(super) struct PresentHealth {
    hw_fails: u32,
    /// Lanes the decoder was told to leave (a failure streak, or no import support). Such a
    /// lane drains until the pump rebuilds; the lane it demotes onto still presents.
    demoted: Vec<Lane>,
    #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
    pyro_warned: bool,
    cpu_warned: bool,
}

impl PresentHealth {
    /// A present that did not fail. `shown` false is a stale swapchain: the frame dropped.
    fn presented(&mut self, rung: Rung, shown: bool) {
        match rung {
            Rung::Hardware(_) if shown => self.hw_fails = 0,
            #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
            Rung::PyroWave if shown => self.pyro_warned = false,
            Rung::Software if shown => self.cpu_warned = false,
            _ => {}
        }
    }

    /// A present failed short of device loss. `true` when the decoder demotes now. A
    /// window-system error, or one on a lane already demoted, says nothing about the
    /// decoder: it never counts toward the streak.
    fn failed(&mut self, rung: Rung, e: &anyhow::Error) -> bool {
        match rung {
            Rung::Hardware(lane) => {
                let counts = !crate::vk::PresentError::is_window(e) && !self.demoted(lane);
                if counts {
                    self.hw_fails += 1;
                }
                tracing::warn!(error = %format!("{e:#}"), fails = self.hw_fails,
                    "{} present failed", lane.name());
                counts && self.hw_fails >= 3 && self.demote(lane)
            }
            #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
            Rung::PyroWave => {
                if !std::mem::replace(&mut self.pyro_warned, true) {
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        "pyrowave present failed — suppressing repeats until it recovers"
                    );
                }
                false
            }
            Rung::Software => {
                if !std::mem::replace(&mut self.cpu_warned, true) {
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        "software present failed — suppressing repeats until it recovers"
                    );
                }
                false
            }
        }
    }

    /// `lane`'s pictures drain until the pump rebuilds the decoder.
    fn demoted(&self, lane: Lane) -> bool {
        self.demoted.contains(&lane)
    }

    /// Demote `lane` once per session: `true` on the call that does. The next lane's
    /// streak starts over.
    fn demote(&mut self, lane: Lane) -> bool {
        if self.demoted(lane) {
            return false;
        }
        self.demoted.push(lane);
        self.hw_fails = 0;
        true
    }
}

impl StreamState {
    /// The presenter found `on` busy for `image`: it goes back, with its `(pts, decoded,
    /// returned)` stamps, for the next pass; the window's pace step holds the loop's wake
    /// ([`WindowClock::note_busy`]). Newest-wins drops it if a fresher frame lands meanwhile.
    fn hold_busy(
        &mut self,
        on: crate::vk::BusyOn,
        image: Option<DecodedImage>,
        (pts_ns, decoded_ns, returned_ns): (u64, u64, u64),
        due_ns: i64,
    ) {
        if let Some(image) = image {
            self.store.put_back(Paced {
                frame: DecodedFrame {
                    pts_ns,
                    decoded_ns,
                    returned_ns,
                    // Counted at intake; nothing reads the flag past it.
                    repeat: false,
                    image,
                },
                due_ns,
            });
        }
        self.win.busy[on as usize] += 1;
    }
}

/// The window's pacing, whichever streams it shows: the panel's latch grid, the glass gate,
/// the refresh probe, the display mode's period, the slot pick, the pace step's memory and
/// the 1 Hz window. Each stream keeps its frames, its source pacer and its numbers.
///
/// Each present books which side's frame it carried. Its glass stamp comes back once, keyed
/// by the first frame's source stamp; the window folds it into the grid and the probe once,
/// and hands each side its own frame's share. With several sides the probe reads the first
/// frame of each present, and a variable panel is paced as a fixed one.
pub(super) struct WindowClock {
    /// Panel latch grid (present-wait glass stamps; submit-anchored fallback). Smoothness
    /// slot clock.
    latch: LatchClock,
    /// FIFO glass budget (one undisplayed present in flight). Inert off FIFO modes or
    /// without present timing.
    gate: PresentGate,
    /// Variable refresh actually live? Measured from on-glass stamps (no portable query).
    cadence: CadenceProbe,
    /// Display mode's refresh period — the vblank grid presents quantize to when VRR is
    /// off. Not the learned period (see the probe's call site).
    mode_period_ns: u64,
    /// Smoothing: one present per latch slot, aimed a measured margin ahead.
    slots: SlotPick,
    /// The frames of presents awaiting their glass stamp, in present order.
    carried: VecDeque<Carried>,
    /// The pace step's memory: the slot mark and what holds the present.
    pace: PaceState,
    /// Glass-gate force-opens in the last window. The VRR probe trusts only healthy windows.
    last_forced: u32,
    /// When this second of presents began; every side's numbers close with it.
    second: Instant,
    /// How many sides played the last pass. The refresh probe starts over when it changes.
    sides: usize,
    /// This second's presents that missed their latch, and that showed a slot early. A
    /// present counts once, whatever number of sides it carried.
    missed: u32,
    early: u32,
}

/// Bookings kept per side before the oldest goes: a present's stamp comes back within a
/// few presents, or never.
const CARRIED_PER_SIDE: usize = 16;

/// A frame a present carried, awaiting that present's glass stamp.
struct Carried {
    /// The frame opens its present's booking: the presenter was told its stamps.
    first: bool,
    side: SideId,
    pts_ns: u64,
    decoded_ns: u64,
    /// The latch the present was aimed at; 0 = not slot-aimed.
    aim_ns: u64,
    /// When the present was sent.
    sent_ns: u64,
}

/// One side's share of a present's glass stamp: its own frame's stamps with the present's
/// times, and the latch the present was aimed at (0: none, or never booked).
pub(super) struct SideGlass {
    side: SideId,
    sample: PresentedSample,
    target_ns: u64,
    sent_ns: u64,
}

impl SideGlass {
    /// Whether the present missed its latch, and whether it showed a slot early, on `w` as
    /// it stood before this batch. `None`: nothing judges it, with no aim and `smoothing` off.
    ///
    /// A miss lands past the slot it was aimed at (half a period of stamp slack); smoothing
    /// without an aim, past one period plus the margin from submit. Store evictions happen
    /// whenever a stream out-runs the panel and say nothing about the latch. Shown a slot
    /// before its aim on at least a step less than the lead: the lead is long. A frame that had
    /// the whole lead says nothing against it.
    fn latch(&self, smoothing: bool, w: &WindowClock) -> Option<(bool, bool)> {
        let (s, target_ns) = (&self.sample, self.target_ns);
        if target_ns == 0 && !smoothing {
            return None;
        }
        let period = w.latch.period_ns();
        let missed = if target_ns > 0 {
            s.displayed_ns > target_ns + period / 2
        } else {
            s.displayed_ns.saturating_sub(s.submitted_ns) > period + w.slots.margin_ns()
        };
        let took = s.displayed_ns.saturating_sub(self.sent_ns) + crate::slot_pick::MARGIN_STEP_NS;
        let spare = took <= w.slots.lead_ns(period);
        let early = spare && target_ns > 0 && s.displayed_ns + period / 2 < target_ns;
        Some((missed, early))
    }
}

impl WindowClock {
    /// A clock seeded from the display mode's `refresh_hz`; 0 seeds 60.
    pub(super) fn new(refresh_hz: u32) -> WindowClock {
        let latch = LatchClock::new(refresh_hz);
        WindowClock {
            mode_period_ns: latch.period_ns(),
            latch,
            gate: PresentGate::default(),
            cadence: CadenceProbe::new(),
            slots: SlotPick::default(),
            carried: VecDeque::with_capacity(CARRIED_PER_SIDE),
            pace: PaceState::default(),
            last_forced: 0,
            second: Instant::now(),
            sides: 1,
            missed: 0,
            early: 0,
        }
    }

    /// `n` sides play this pass. The refresh probe follows one side's source stamps, so it
    /// starts over when the number changes.
    pub(super) fn note_sides(&mut self, n: usize) {
        if std::mem::replace(&mut self.sides, n) != n {
            self.cadence.reset();
        }
    }

    /// The refresh verdict pacing follows with `sides` sides playing. With more than one a
    /// variable panel is paced as a fixed one; the probe keeps measuring.
    fn verdict(&self, sides: usize) -> Cadence {
        match self.cadence.verdict() {
            Cadence::Variable if sides > 1 => Cadence::Fixed,
            v => v,
        }
    }

    /// This pass's window facts for the pace step over `sides` sides.
    pub(super) fn facts(
        &self,
        presenter: &Presenter,
        pacing: bool,
        now_ns: u64,
        sides: usize,
    ) -> PaceFacts {
        PaceFacts {
            now_ns,
            period_ns: self.latch.period_ns(),
            outstanding: presenter.presents_outstanding(),
            pacing,
            fifo: presenter.needs_glass_gate(),
            glass: presenter.present_timing_active(),
            estimated: presenter.glass_estimated(),
            anchored: self.latch.anchored(),
            verdict: self.verdict(sides),
        }
    }

    /// The pace step over `sides` on this window's latch grid.
    pub(super) fn step<T>(&mut self, f: &PaceFacts, sides: &mut [SideStep<'_, T>]) -> PaceAction {
        let latch = &self.latch;
        let slot_after = |t: u64| latch.next_slot_after(t);
        self.pace
            .step(&mut self.slots, &mut self.gate, f, sides, slot_after)
    }

    /// A present went out at `now_ns`, aimed at `aim_ns`, carrying `frames` as `(side, pts,
    /// decoded)`; the presenter was told the first frame's stamps. `latency`: no side carried
    /// smooths. `true` when the present takes the latch of the present before it, which is
    /// then given up.
    pub(super) fn booked(
        &mut self,
        frames: &[(SideId, u64, u64)],
        aim_ns: u64,
        now_ns: u64,
        latency: bool,
    ) -> bool {
        self.gate.note_present(now_ns);
        let half = self.latch.period_ns() / 2;
        let same_latch = |c: &Carried| c.aim_ns.abs_diff(aim_ns) < half;
        let taken_over = latency && aim_ns > 0 && self.carried.back().is_some_and(same_latch);
        for (i, &(side, pts_ns, decoded_ns)) in frames.iter().enumerate() {
            self.carried.push_back(Carried {
                first: i == 0,
                side,
                pts_ns,
                decoded_ns,
                aim_ns,
                sent_ns: now_ns,
            });
        }
        while self.carried.len() > CARRIED_PER_SIDE * frames.len().max(1) {
            self.carried.pop_front();
        }
        taken_over
    }

    /// Each side's share of the stamp `s`: the frames its present booked, else the whole
    /// stamp, unaimed, for `lone`, the only side playing. A stamp finds no booking when the
    /// present booked none or its booking was dropped.
    fn claim(&mut self, s: &PresentedSample, lone: Option<SideId>, out: &mut Vec<SideGlass>) {
        let share = |side, pts_ns, decoded_ns, target_ns, sent_ns| SideGlass {
            side,
            sample: PresentedSample {
                present_id: s.present_id,
                pts_ns,
                decoded_ns,
                submitted_ns: s.submitted_ns,
                gpu_done_ns: s.gpu_done_ns,
                displayed_ns: s.displayed_ns,
                exact: s.exact,
            },
            target_ns,
            sent_ns,
        };
        let Some(i) = self
            .carried
            .iter()
            .position(|c| c.first && c.pts_ns == s.pts_ns)
        else {
            out.extend(lone.map(|side| share(side, s.pts_ns, s.decoded_ns, 0, 0)));
            return;
        };
        let n = 1 + self
            .carried
            .iter()
            .skip(i + 1)
            .take_while(|c| !c.first)
            .count();
        let present = self.carried.drain(i..i + n);
        out.extend(present.map(|c| share(c.side, c.pts_ns, c.decoded_ns, c.aim_ns, c.sent_ns)));
    }

    /// Fold present-wait completions into the latch clock, the VRR probe and the latch misses
    /// once per present, and each frame's share into its side's numbers. The probe reads the
    /// source stamps of the first side only: two streams' stamps would mix two cadences.
    /// `vblank_locked`: the present mode waits for vblank, which the VRR probe needs.
    /// `estimated`: the stamps are the vblank waiter's estimate, which never trains the latch
    /// clock — on a variable panel those vblanks follow our own presents.
    pub(super) fn fold_glass(
        &mut self,
        sides: &mut [(SideId, &mut StreamState)],
        samples: &[PresentedSample],
        vblank_locked: bool,
        estimated: bool,
    ) {
        let lone = match sides {
            [(side, _)] => Some(*side),
            _ => None,
        };
        let mut shares = Vec::with_capacity(samples.len());
        let mut stamps = Vec::with_capacity(samples.len());
        let mut glass = Vec::with_capacity(samples.len());
        let probed = sides.first().map(|(side, _)| *side);
        let smooths = |side| (sides.iter()).any(|(id, st)| *id == side && st.store.is_smoothing());
        for s in samples {
            let first = shares.len();
            self.claim(s, lone, &mut shares);
            let present = &shares[first..];
            if let Some(g) = present.iter().find(|g| Some(g.side) == probed) {
                self.cadence.note_source(g.sample.pts_ns);
            }
            self.judge(present, smooths);
            let target_ns = shares.get(first).map_or(0, |g| g.target_ns);
            self.cadence
                .note_aimed(s.displayed_ns, target_ns, s.exact, self.mode_period_ns);
            stamps.push(s.displayed_ns);
            // An exact stamp (the engine's or the compositor's) is a display time in any
            // mode; a wake time is one only where the wait ends on a vblank.
            if s.exact || vblank_locked {
                glass.push((s.displayed_ns, s.pts_ns));
            }
        }
        for (side, st) in sides.iter_mut() {
            st.fold_glass(shares.iter().filter(|g| g.side == *side), self);
        }
        if !estimated {
            // Several sides present on the window's grid once it is anchored.
            let own_cadence = match sides {
                [(_, st)] => st.pacer.own_cadence(st.store.is_smoothing()),
                _ => self.latch.anchored(),
            };
            self.latch.note_batch(&stamps, own_cadence);
        }
        // VRR probe: healthy-window stamps only, against the display mode's period (the
        // learned one adopts a slow stream's cadence as "the grid").
        let healthy = self.last_forced == 0;
        self.cadence.note(&glass, self.mode_period_ns, healthy);
    }

    /// One present's latch, judged once whatever number of sides' frames it carried.
    /// `smooths`: a side smooths.
    fn judge(&mut self, present: &[SideGlass], smooths: impl Fn(SideId) -> bool) {
        let judged = present.iter().find_map(|g| g.latch(smooths(g.side), self));
        if let Some((missed, early)) = judged {
            self.missed += u32::from(missed);
            self.early += u32::from(early);
        }
    }

    /// The presenter found `on` busy for the present. `returned`: a frame went back to its
    /// store.
    fn note_busy(&mut self, on: crate::vk::BusyOn, returned: bool) {
        self.pace.note_busy(&mut self.slots, on, returned);
    }

    /// The run loop's sleep: the pace step's wait over the stores of `sides` as they stand.
    pub(super) fn wake_timeout(&self, sides: &[&StreamState]) -> Duration {
        let paced = |st: &&&StreamState| st.store.is_smoothing() || st.pacer.paces_latency();
        let front = sides
            .iter()
            .filter(paced)
            .filter_map(|st| st.front_due_ns())
            .min();
        let any_paced = sides.iter().any(|st| paced(&st));
        self.pace.wait(session::now_ns(), front, any_paced)
    }

    /// The presenter's word on the panel: the vblank spacing a waiter measured, which the
    /// probe trusts only where presents wait for vblank, and the engine's own refresh. Its
    /// cycle is the grid presents quantize to, where the display mode's rate is a rounded
    /// claim, and an unbounded interval is variable refresh by the engine's word.
    /// `compositor_vrr`: the compositor's own word on variable refresh, where it gives one.
    fn note_refresh(&mut self, presenter: &Presenter, compositor_vrr: Option<bool>) {
        if let Some(refresh_ns) = presenter.measured_refresh_ns() {
            if presenter.vblank_locked() {
                self.cadence.note_refresh(refresh_ns, self.mode_period_ns);
            }
        }
        let engine = presenter.engine_refresh();
        if let Some((cycle_ns, _)) = engine {
            // 1 to 100 ms: 1000 Hz down to 10 Hz.
            if (1_000_000..=100_000_000).contains(&cycle_ns) {
                self.mode_period_ns = cycle_ns;
            }
        }
        let engine_vrr = engine.map(|(_, interval_ns)| interval_ns == u64::MAX);
        if let Some(on) = stated_vrr(engine_vrr, compositor_vrr, presenter.vblank_locked()) {
            self.cadence.note_engine_variable(on);
        }
    }

    /// Re-seed the latch grid and VRR verdict from the window's current display mode, and
    /// say so. Each stream re-anchors its own pacer ([`StreamState::relearn_pacer`]).
    pub(super) fn relearn_grid(&mut self, window: &sdl3::video::Window) {
        let hz = window
            .get_display()
            .and_then(|d| d.get_mode())
            .map(|m| m.refresh_rate.round().max(0.0) as u32)
            .unwrap_or(0);
        if hz > 0 {
            self.latch = LatchClock::new(hz);
            self.mode_period_ns = 1_000_000_000 / u64::from(hz);
        }
        self.cadence.reset();
        self.slots.reset_margin();
        self.missed = 0;
        tracing::info!(
            refresh_hz = hz,
            "display changed — relearning the latch grid"
        );
    }

    /// Focus or fullscreen changed under the window: the compositor may have switched
    /// variable refresh on or off. The panel grid stands; the verdict is re-measured.
    pub(super) fn forget_refresh_verdict(&mut self) {
        self.cadence.reset();
    }
}

impl StreamState {
    /// The display changed under the window: the pacer re-anchors on the next frame, which
    /// costs one frame. Measured jitter survives, because that describes the link.
    pub(super) fn relearn_pacer(&mut self) {
        self.pacer.reset();
        self.win.misses = 0;
    }
}

/// One frame at `refresh_mhz` millihertz, in ns — the source's nominal interval, and the
/// cadence cushion's ceiling.
///
/// The negotiated stream mode's refresh is the only source-rate signal a client has.
/// Measured fps sags when the transport is struggling, which is when a ceiling
/// derived from it would license a bigger hold.
///
/// `0` = "native", which the host resolves to this client's reported display rate.
/// Neither known falls back to 60 Hz, the same last resort [`native_mode`]'s caller takes.
pub(super) fn frame_interval_ns(refresh_mhz: u32, fallback_mhz: u32) -> i64 {
    let mhz = match (refresh_mhz, fallback_mhz) {
        (0, 0) => 60_000,
        (0, f) => f,
        (r, _) => r,
    };
    punktfunk_core::config::millihz_period_ns(mhz) as i64
}

/// The frame carries PQ (HDR10) colour.
fn is_pq(image: &DecodedImage) -> bool {
    match image {
        DecodedImage::Cpu(c) => c.color.is_pq(),
        #[cfg(target_os = "linux")]
        DecodedImage::NativeDmabuf(d) => d.color.is_pq(),
        #[cfg(windows)]
        DecodedImage::D3d11(d) => d.color().is_pq(),
        #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
        DecodedImage::PyroWave(f) => f.color.is_pq(),
        DecodedImage::NativeVk(v) => v.color.is_pq(),
    }
}

/// Whether a present error is `VK_ERROR_DEVICE_LOST` in its chain. A lost device is dead —
/// demote-to-software would rebuild the decoder against that same dead device — so the shell
/// either rebuilds the presenter without Vulkan Video or ends the session.
pub(super) fn device_lost(e: &anyhow::Error) -> bool {
    e.chain()
        .any(|c| c.downcast_ref::<ash::vk::Result>() == Some(&ash::vk::Result::ERROR_DEVICE_LOST))
}

/// Overlay changes no present has carried to the glass yet. A still host desktop sends
/// no frames, so an opened ring or a new OSD line would stay invisible while the ring
/// holds the pad, and the menu would read as frozen.
#[derive(Default)]
pub(super) struct OverlayDamage {
    image: Option<ash::vk::Image>,
    dirty: bool,
    video_at: Option<Instant>,
}

impl OverlayDamage {
    /// Video quiet this long hands the overlay its own presents: longer than a live
    /// stream's frame gap, short enough that the ring opens without a visible lag.
    const VIDEO_QUIET: Duration = Duration::from_millis(100);

    /// Once per pass, after `Overlay::frame`. A re-render lands in the other ring slot.
    pub(super) fn rendered(&mut self, image: Option<ash::vk::Image>) {
        self.dirty |= image != self.image;
        self.image = image;
    }

    /// A video present composited the current overlay.
    pub(super) fn video_presented(&mut self, now: Instant) {
        self.dirty = false;
        self.video_at = Some(now);
    }

    /// Browsing: the overlay changed since the last present.
    pub(super) fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// The overlay changed over a picture that has gone still: present it once.
    pub(super) fn take_due(&mut self, now: Instant) -> bool {
        let still = self
            .video_at
            .is_some_and(|t| now.duration_since(t) >= Self::VIDEO_QUIET);
        let due = self.dirty && still;
        self.dirty &= !due;
        due
    }
}

/// Advance the stats-overlay tier and re-render the OSD immediately from the last
/// window (waiting for the next Stats event would lag the trigger by up to 1 s).
pub(super) fn bump_stats_tier(stream: &mut Option<StreamState>) {
    if let Some(st) = stream {
        st.chosen.stats = st.chosen.stats.next();
        render_osd(st, st.chosen.stats);
    }
}

/// The presenter's own counters for one window: what the `present:` line reports.
pub(super) struct PresentCounters {
    pub(super) mode: &'static str,
    pub(super) vrr: Cadence,
    pub(super) smoothing: bool,
    pub(super) q_drop: u32,
    pub(super) gated: u32,
    pub(super) forced: u32,
    /// (flipped without a copy, shown) this window, by the compositor's own word; `None`
    /// where it never says (KWin before 6.8 once the native lane retires, Windows, macOS).
    pub(super) scanout: Option<(u32, u32)>,
}

/// Close the overlay window: the connector's snapshot plus what only the presenter knows,
/// then the OSD and the `stats` line, which `always` writes at tier Off too. Returns the
/// display split's p50s (ms) for the log.
pub(super) fn close_window(
    st: &mut StreamState,
    presenter: &Presenter,
    present: &PresentCounters,
    replaced: u32,
    always: bool,
) -> (f32, f32) {
    let tier = st.chosen.stats;
    let Some(c) = st.connector.clone() else {
        return (0.0, 0.0);
    };
    // Replaced before display or dropped from a full smoothing queue: decoded, never shown.
    // The pump counts what its own channel displaced.
    c.hud()
        .note_skipped(replaced.saturating_add(present.q_drop), 0);
    let mut snap = c.hud_snapshot();
    snap.picture = st.last_video;
    snap.decoder = st.facts.decoder.to_string();
    snap.hdr = hdr_shown(st.hdr, presenter.hdr_active(), st.hdr_untonemapped);
    snap.preset = st.preset.clone();
    snap.on_glass = presenter.present_timing_active();
    let prev = std::mem::replace(&mut st.health_seen, st.facts.health);
    // Core's own come first: the link line, and the warning at the quality floor.
    let own = desktop_extras(present, st.facts.health, prev, session::codec_fallbacks());
    snap.extras.extend(own);
    // The field bundle's per-second record, whatever the HUD tier: a report with no
    // stats line cannot say where its frames went.
    let text = hud::join(&hud::format(&snap, StatsVerbosity::Detailed, true), " | ");
    tracing::info!(target: "stats", "{text}");
    if always || tier != StatsVerbosity::Off {
        emit(SessionLine::Stats(&snap));
    }
    let split = (
        snap.pace.p50_us as f32 / 1000.0,
        snap.latch.p50_us as f32 / 1000.0,
    );
    st.last_snap = Some(snap);
    render_osd(st, tier);
    split
}

/// Lay the OSD out at `tier` from the last closed window and the minute up to it.
pub(super) fn render_osd(st: &mut StreamState, tier: StatsVerbosity) {
    let window = st.last_snap.as_ref().zip(st.connector.as_ref());
    st.osd = window.and_then(|(snap, c)| {
        let advanced = st.params.advanced_stats;
        hud::panel(snap, &c.hud().history(), tier, advanced)
    });
}

/// How the stream reaches the screen. No present arm sets `untonemapped`; the tag stays
/// so a lane that bypasses CSC can say so rather than claim a tone-map.
pub(super) fn hdr_shown(stream_hdr: bool, display_hdr: bool, untonemapped: bool) -> hud::Hdr {
    match (stream_hdr, display_hdr, untonemapped) {
        (false, ..) => hud::Hdr::Sdr,
        (true, true, _) => hud::Hdr::Hdr,
        (true, false, true) => hud::Hdr::Untonemapped,
        (true, false, false) => hud::Hdr::ToneMapped,
    }
}

/// Lines only the desktop measures: the live present path, decode integrity over this window
/// (`health` against `prev`), and this process's codec fallbacks.
pub(super) fn desktop_extras(
    p: &PresentCounters,
    health: Option<DecodeHealth>,
    prev: Option<DecodeHealth>,
    codec_fallbacks: u64,
) -> Vec<hud::Extra> {
    let mut out = Vec::new();
    if !p.mode.is_empty() {
        use pf_l10n::desktop as d;
        let mut t = d::desktop_overlay_present(p.mode);
        // Only once measured: an unproven "vrr no" would be a claim, not a reading.
        match p.vrr {
            Cadence::Unknown => {}
            Cadence::Fixed => t.push_str(&format!(" · {}", d::desktop_overlay_vrr_no())),
            Cadence::Variable => t.push_str(&format!(" · {}", d::desktop_overlay_vrr_yes())),
        }
        if p.smoothing {
            t.push_str(&format!(" · {}", d::desktop_overlay_smoothing()));
        }
        // The compositor's word, only where it gives one.
        let path: Option<String> = match p.scanout {
            Some((zc, shown)) if shown > 0 && zc == shown => {
                Some(d::desktop_overlay_scanout().into())
            }
            Some((0, shown)) if shown > 0 => Some(d::desktop_overlay_composited().into()),
            Some((zc, shown)) if shown > 0 => Some(d::desktop_overlay_scanout_share(format!(
                "{}%",
                zc * 100 / shown
            ))),
            _ => None,
        };
        if let Some(path) = path {
            t.push_str(&format!(" · {path}"));
        }
        for (name, n) in [
            ("qdrop", p.q_drop),
            ("gated", p.gated),
            ("forced", p.forced),
        ] {
            if n > 0 {
                t.push_str(&format!(" · {name} {n}"));
            }
        }
        out.push(hud::Extra {
            text: t,
            tier: StatsVerbosity::Detailed,
            advanced_only: false,
            role: hud::Role::Muted,
        });
    }
    // A lane that cannot see damage says nothing; one that looked and saw none also says
    // nothing; one with half its detectors says so every window.
    if let Some(h) = health {
        let base = prev.unwrap_or_default();
        let damaged = h.damaged.saturating_sub(base.damaged);
        let refused = h.refused.saturating_sub(base.refused);
        let failed = h.failed.saturating_sub(base.failed);
        let mut parts = Vec::new();
        if damaged > 0 {
            parts.push(format!("damaged {damaged}"));
        }
        if refused > 0 {
            parts.push(format!("refused {refused}"));
        }
        if failed > 0 {
            parts.push(format!("driver-failed {failed}"));
        }
        if h.run > 0 {
            parts.push(format!("run {}", h.run));
        }
        // Session-cumulative: a 1 Hz sample of `run` misses the worst moment.
        if h.worst_run > h.run {
            parts.push(format!("worst run {}", h.worst_run));
        }
        if !h.status_queries {
            parts.push("no driver status".into());
        }
        if !parts.is_empty() {
            let hurt = damaged + refused + failed > 0 || h.run > 0;
            out.push(hud::Extra {
                text: format!("integrity: {}", parts.join(" · ")),
                tier: StatsVerbosity::Detailed,
                advanced_only: true,
                role: if hurt {
                    hud::Role::Warn
                } else {
                    hud::Role::Muted
                },
            });
        }
    }
    if codec_fallbacks > 0 {
        out.push(hud::Extra::detail(format!(
            "codec_fallbacks {codec_fallbacks}"
        )));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three hardware failures in a row demote the decoder, once per lane; a shown frame
    /// ends the streak. The lane it demotes onto still presents, on a streak of its own.
    #[test]
    fn a_hardware_failure_streak_demotes_each_lane_once() {
        let e = anyhow::anyhow!("import");
        let hw = Rung::Hardware(Lane::Import);
        let mut h = PresentHealth::default();
        assert!(!h.failed(hw, &e) && !h.failed(hw, &e));
        h.presented(hw, true);
        assert!(!h.failed(hw, &e) && !h.failed(hw, &e));
        assert!(h.failed(hw, &e), "the third in a row demotes");
        assert!(h.demoted(Lane::Import));
        assert!(!h.failed(hw, &e), "a demoted lane is told once");
        assert!(!h.demote(Lane::Import));

        let vk = Rung::Hardware(Lane::Vulkan);
        assert!(!h.demoted(Lane::Vulkan), "the lane below still presents");
        assert!(
            !h.failed(vk, &e) && !h.failed(vk, &e),
            "its streak starts over"
        );
        assert!(h.failed(vk, &e));
        assert!(!h.demote(Lane::Vulkan));
    }

    /// A stale swapchain drops the frame: it is not the recovery that re-arms a last
    /// rung's warning.
    #[test]
    fn a_stale_present_keeps_a_last_rung_quiet() {
        let e = anyhow::anyhow!("upload");
        let mut h = PresentHealth::default();
        assert!(!h.failed(Rung::Software, &e));
        h.presented(Rung::Software, false);
        assert!(h.cpu_warned, "stale is not a recovery");
        h.presented(Rung::Software, true);
        assert!(!h.cpu_warned);
    }

    /// A failure that names its side counts on that side alone; one that names none counts
    /// on every side, which with one side is every failure.
    #[test]
    fn a_failed_present_counts_on_the_side_it_names() {
        use crate::vk::PresentError;
        let a = SideId::FIRST;
        let mut layout = pf_client_core::sides::Sides::new(2);
        let b = layout
            .open(pf_client_core::sides::Who::Keyboard)
            .expect("a second side");
        let of = |side| anyhow::anyhow!("import").context(PresentError::Side(side));
        let window = anyhow::anyhow!("acquire").context(PresentError::Window);
        let rows = [
            ("a's import, on a", of(a), a, true),
            ("a's import, on b", of(a), b, false),
            (
                "b's import, on b",
                of(b).context("hardware present"),
                b,
                true,
            ),
            ("an unnamed error, on a", anyhow::anyhow!("submit"), a, true),
            ("an unnamed error, on b", anyhow::anyhow!("submit"), b, true),
            ("the window's, on b", window, b, true),
        ];
        for (name, e, side, counts) in rows {
            assert_eq!(charged(side, &e), counts, "{name}");
        }
    }

    /// The audio plane chases only a plausible video leg.
    #[test]
    fn e2e_is_published_only_inside_ten_seconds() {
        assert_eq!(e2e_ns(0, 150, 100), Some(50));
        // The host clock runs ahead: the offset brings display time into it.
        assert_eq!(e2e_ns(1_000, 150, 1_100), Some(50));
        assert_eq!(e2e_ns(0, 100, 150), None, "negative clamps to nothing");
        assert_eq!(e2e_ns(0, 100, 100), None);
        assert_eq!(e2e_ns(0, 10_000_000_100, 100), None);
    }

    #[test]
    fn overlay_damage_presents_a_changed_overlay_only_over_a_still_picture() {
        use ash::vk::Handle as _;
        let (a, b) = (ash::vk::Image::from_raw(1), ash::vk::Image::from_raw(2));
        let quiet = OverlayDamage::VIDEO_QUIET;
        let t0 = Instant::now();
        let mut d = OverlayDamage::default();
        // No video yet: nothing to present over.
        d.rendered(Some(a));
        assert!(!d.take_due(t0 + quiet));
        // Live video carries the change.
        d.video_presented(t0);
        d.rendered(Some(b));
        assert!(!d.take_due(t0 + quiet / 2));
        // The picture went still: the change presents once.
        assert!(d.take_due(t0 + quiet));
        assert!(!d.take_due(t0 + quiet * 2));
        // An unchanged overlay does not; closing it does.
        d.rendered(Some(b));
        assert!(!d.take_due(t0 + quiet * 2));
        d.rendered(None);
        assert!(d.take_due(t0 + quiet * 2));
    }

    /// Browsing presents each overlay change once; an idle console hands back the same image.
    #[test]
    fn overlay_damage_browse_presents_only_a_changed_overlay() {
        use ash::vk::Handle as _;
        let (a, b) = (ash::vk::Image::from_raw(1), ash::vk::Image::from_raw(2));
        let mut d = OverlayDamage::default();
        d.rendered(Some(a));
        assert!(d.take_dirty());
        d.rendered(Some(a));
        assert!(!d.take_dirty());
        d.rendered(Some(b));
        assert!(d.take_dirty());
    }

    /// Cadence cushion is bounded by the source's frame interval, not the panel's.
    #[test]
    fn the_cadence_interval_comes_from_the_stream_mode_not_the_panel() {
        assert_eq!(frame_interval_ns(120_000, 60_000), 8_333_333);
        assert_eq!(frame_interval_ns(60_000, 165_000), 16_666_667);
        // A stream at the panel's exact rate: 59.94 Hz frames are 16.68 ms apart.
        assert_eq!(frame_interval_ns(59_940, 60_000), 16_683_350);
        // A `0 = native` request is resolved by the host to the display this client
        // reported, so that display's rate is what it will produce.
        assert_eq!(frame_interval_ns(0, 165_000), 6_060_606);
        // Neither known: 60 Hz, never an unbounded ceiling.
        assert_eq!(frame_interval_ns(0, 0), 16_666_667);
    }

    fn counters() -> PresentCounters {
        PresentCounters {
            mode: "fifo",
            vrr: Cadence::Unknown,
            smoothing: false,
            q_drop: 0,
            gated: 0,
            forced: 0,
            scanout: None,
        }
    }

    /// The present line names the live mode; counters show only when non-zero, and VRR only
    /// once measured.
    #[test]
    fn the_present_line_says_only_what_moved() {
        let quiet = desktop_extras(&counters(), None, None, 0);
        assert_eq!(quiet.len(), 1);
        assert_eq!(quiet[0].text, "present: fifo");
        // The compositor's word on scanout: whole, none, or a share; silence where it
        // never speaks or showed nothing.
        for (scanout, want) in [
            (Some((60, 60)), "present: fifo · scanout"),
            (Some((0, 60)), "present: fifo · composited"),
            (Some((30, 60)), "present: fifo · scanout 50%"),
            (Some((0, 0)), "present: fifo"),
        ] {
            let p = PresentCounters {
                scanout,
                ..counters()
            };
            assert_eq!(desktop_extras(&p, None, None, 0)[0].text, want);
        }
        assert!(
            !quiet[0].advanced_only,
            "Standard Detailed shows the present path too"
        );
        let busy = PresentCounters {
            vrr: Cadence::Variable,
            smoothing: true,
            q_drop: 2,
            gated: 7,
            forced: 1,
            ..counters()
        };
        assert_eq!(
            desktop_extras(&busy, None, None, 0)[0].text,
            "present: fifo · vrr yes · smoothing · qdrop 2 · gated 7 · forced 1"
        );
        let no_mode = PresentCounters {
            mode: "",
            ..counters()
        };
        assert!(desktop_extras(&no_mode, None, None, 0).is_empty());
        assert_eq!(
            desktop_extras(&no_mode, None, None, 2)[0].text,
            "codec_fallbacks 2"
        );
    }

    /// Integrity tells three quiet states apart: a lane that cannot see damage, one that
    /// looked and saw none, and one with only half its detectors.
    #[test]
    fn the_integrity_line_distinguishes_clean_from_unmeasurable() {
        let no_mode = PresentCounters {
            mode: "",
            ..counters()
        };
        let line = |now: DecodeHealth, prev: Option<DecodeHealth>| {
            desktop_extras(&no_mode, Some(now), prev, 0)
                .into_iter()
                .map(|e| e.text)
                .next()
        };
        assert!(desktop_extras(&no_mode, None, None, 0).is_empty());
        let clean = DecodeHealth {
            status_queries: true,
            ..DecodeHealth::default()
        };
        assert_eq!(line(clean, None), None);
        let radv = DecodeHealth {
            status_queries: false,
            ..clean
        };
        assert_eq!(
            line(radv, None).as_deref(),
            Some("integrity: no driver status")
        );
        let damaged = DecodeHealth {
            damaged: 4,
            failed: 2,
            run: 3,
            worst_run: 3,
            ..clean
        };
        assert_eq!(
            line(damaged, None).as_deref(),
            Some("integrity: damaged 4 · driver-failed 2 · run 3")
        );
        let recovered_hard = DecodeHealth {
            damaged: 4,
            worst_run: 40,
            ..clean
        };
        assert_eq!(
            line(recovered_hard, None).as_deref(),
            Some("integrity: damaged 4 · worst run 40")
        );
        let refusing = DecodeHealth {
            refused: 60,
            run: 60,
            worst_run: 60,
            ..clean
        };
        assert_eq!(
            line(refusing, None).as_deref(),
            Some("integrity: refused 60 · run 60")
        );
        // Windowed against the last window's cumulative counters.
        let later = DecodeHealth {
            damaged: 6,
            ..clean
        };
        let before = DecodeHealth {
            damaged: 4,
            ..clean
        };
        assert_eq!(
            line(later, Some(before)).as_deref(),
            Some("integrity: damaged 2")
        );
        let e = desktop_extras(&no_mode, Some(damaged), None, 0);
        assert!(e[0].advanced_only && e[0].role == hud::Role::Warn);
    }

    #[test]
    fn hdr_tag_follows_the_swapchain() {
        assert_eq!(hdr_shown(false, true, false), hud::Hdr::Sdr);
        assert_eq!(hdr_shown(true, true, false), hud::Hdr::Hdr);
        assert_eq!(hdr_shown(true, false, false), hud::Hdr::ToneMapped);
        assert_eq!(hdr_shown(true, false, true), hud::Hdr::Untonemapped);
    }

    fn stamp(pts_ns: u64, decoded_ns: u64, displayed_ns: u64) -> PresentedSample {
        PresentedSample {
            present_id: 0,
            pts_ns,
            decoded_ns,
            submitted_ns: displayed_ns - 7,
            gpu_done_ns: displayed_ns - 5,
            displayed_ns,
            exact: true,
        }
    }

    /// `(side, pts, decoded, displayed, aim, sent)` of each share `s` hands out.
    fn claim(w: &mut WindowClock, s: PresentedSample, lone: Option<SideId>) -> Vec<Share> {
        let mut out = Vec::new();
        w.claim(&s, lone, &mut out);
        let share = |g: SideGlass| {
            let s = g.sample;
            (
                g.side,
                s.pts_ns,
                s.decoded_ns,
                s.displayed_ns,
                g.target_ns,
                g.sent_ns,
            )
        };
        out.into_iter().map(share).collect()
    }

    type Share = (SideId, u64, u64, u64, u64, u64);

    /// A present that carried two sides' frames past its latch is one miss, not two; an
    /// unaimed present is judged only for a side that smooths.
    #[test]
    fn a_missed_present_counts_once_whatever_it_carried() {
        use pf_client_core::sides::{Sides, Who};
        let left = SideId::FIRST;
        let right = Sides::new(2).open(Who::Keyboard).expect("a second side");
        let mut w = WindowClock::new(60);
        let late = |side, target_ns| SideGlass {
            side,
            sample: PresentedSample {
                submitted_ns: 0,
                ..stamp(10, 11, 100_000_000)
            },
            target_ns,
            sent_ns: 0,
        };
        w.judge(&[late(left, 50_000_000), late(right, 50_000_000)], |_| {
            false
        });
        assert_eq!((w.missed, w.early), (1, 0));
        w.judge(&[late(left, 0), late(right, 0)], |_| false);
        assert_eq!(w.missed, 1, "nothing judges an unaimed latency present");
        w.judge(&[late(left, 0), late(right, 0)], |side| side == right);
        assert_eq!(w.missed, 2);
    }

    /// A present's stamp reaches every side whose frame it carried, with that frame's own
    /// stamps and the present's aim. The same picture booked twice is two presents. A stamp
    /// with no booking is the lone side's, unaimed, and no side's beside another.
    #[test]
    fn a_present_stamp_reaches_every_side_it_carried() {
        use pf_client_core::sides::{Sides, Who};
        let left = SideId::FIRST;
        let right = Sides::new(2).open(Who::Keyboard).expect("a second side");
        let mut w = WindowClock::new(60);
        assert!(!w.booked(&[(left, 10, 11), (right, 500, 501)], 1_000, 900, false));
        assert!(!w.booked(&[(left, 20, 21)], 2_000, 1_900, false));
        assert!(!w.booked(&[(left, 20, 22)], 3_000, 2_900, false));
        assert!(
            w.booked(&[(left, 40, 41)], 3_100, 2_950, true),
            "latency aimed at the latch before it takes it over"
        );
        assert_eq!(
            claim(&mut w, stamp(10, 11, 1_005), None),
            [
                (left, 10, 11, 1_005, 1_000, 900),
                (right, 500, 501, 1_005, 1_000, 900)
            ]
        );
        assert_eq!(
            claim(&mut w, stamp(20, 21, 2_005), None),
            [(left, 20, 21, 2_005, 2_000, 1_900)]
        );
        assert_eq!(
            claim(&mut w, stamp(20, 22, 3_005), None),
            [(left, 20, 22, 3_005, 3_000, 2_900)]
        );
        assert_eq!(
            claim(&mut w, stamp(30, 31, 4_005), Some(left)),
            [(left, 30, 31, 4_005, 0, 0)]
        );
        assert!(claim(&mut w, stamp(30, 31, 4_005), None).is_empty());
    }

    /// Either word turns variable refresh on, and the compositor's is dropped under FIFO.
    /// An engine between swapchains says nothing, which leaves the last word standing.
    #[test]
    fn the_engine_or_the_compositor_states_variable_refresh() {
        let (yes, no) = (Some(true), Some(false));
        // (engine, compositor, vblank locked) → stated
        for (engine, compositor, locked, want) in [
            (None, None, false, None),
            (None, yes, false, yes),
            (None, no, false, no),
            (None, yes, true, no),
            (yes, None, true, yes),
            (yes, no, false, yes),
            (no, yes, false, yes),
            (no, yes, true, no),
        ] {
            assert_eq!(
                stated_vrr(engine, compositor, locked),
                want,
                "engine {engine:?}, compositor {compositor:?}, locked {locked}"
            );
        }
    }

    /// With more than one side a variable panel is paced as a fixed one; the probe still
    /// says what it measured.
    #[test]
    fn several_sides_pace_a_variable_panel_as_a_fixed_one() {
        let mut w = WindowClock::new(60);
        w.cadence.note_engine_variable(true);
        assert_eq!(w.verdict(1), Cadence::Variable);
        assert_eq!(w.verdict(2), Cadence::Fixed);
        assert_eq!(w.cadence.verdict(), Cadence::Variable);
    }
}
