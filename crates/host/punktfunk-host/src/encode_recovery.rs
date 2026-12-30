//! Encoder and capture recovery policy every encode loop shares: the silent-wedge watch with
//! its in-place reset budget, the submit-error and ladder-rung hooks around it, the gate
//! keyframe asks go through, and the time a capture loss may spend rebuilding.
//! [`rebuild_after_capture_loss`] and [`follow_source_mode`] spend those budgets for a loop that
//! lost or outgrew its source. [`build_with_retry`] is how a session's source build retries a
//! missed first frame.

use anyhow::{Context as _, Result};
use std::time::{Duration, Instant};

/// In-place encoder rebuilds and capture-loss rebuilds before a session ends.
pub(crate) const MAX_ENCODER_RESETS: u32 = 5;
pub(crate) const MAX_CAPTURE_REBUILDS: u32 = 5;

/// Non-blocking poll returning None forever while submits succeed. 2 s also sizes the backlog bound.
const ENCODE_STALL_WINDOW: Duration = Duration::from_secs(2);

/// Frames are owed and no AU came for the stall window, or more are owed than that window can
/// explain past the pipeline `depth`. The window stretches to eight intervals so a low frame
/// rate cannot false-trip.
fn encode_stalled(inflight: usize, since_au: Duration, depth: usize, interval: Duration) -> bool {
    let window = stall_window(interval);
    let backlog = depth + (window.as_secs_f64() / interval.as_secs_f64().max(1e-6)).ceil() as usize;
    inflight > 0 && (since_au >= window || inflight > backlog)
}

/// How long owed frames may go without an AU before the encoder is reset.
fn stall_window(interval: Duration) -> Duration {
    ENCODE_STALL_WINDOW.max(interval * 8)
}

/// One encode loop's stall watch and in-place reset budget. Poll returning `None` forever
/// never errors, so the last AU's time is the only signal.
pub(crate) struct EncoderWatchdog {
    resets: u32,
    last_au_at: Instant,
}

impl EncoderWatchdog {
    pub(crate) fn new() -> EncoderWatchdog {
        EncoderWatchdog {
            resets: 0,
            last_au_at: Instant::now(),
        }
    }

    /// An AU arrived, or a fresh encoder opened: restart the watch and refill the budget.
    pub(crate) fn on_au(&mut self) {
        self.resets = 0;
        self.last_au_at = Instant::now();
    }

    /// Restart the watch without refilling the budget: nothing is owed yet, or nothing polled
    /// for what is.
    pub(crate) fn restart(&mut self) {
        self.last_au_at = Instant::now();
    }

    /// A fixture: the last AU came `by` longer ago.
    #[cfg(test)]
    pub(crate) fn age(&mut self, by: Duration) {
        self.last_au_at = self.last_au_at.checked_sub(by).expect("the clock is older");
    }

    /// Why the loop should reset its encoder, or `None` while AUs keep coming: no AU for the
    /// stall window, or a backlog that window can't explain while AUs still come.
    pub(crate) fn stalled(
        &self,
        inflight: usize,
        depth: usize,
        interval: Duration,
    ) -> Option<String> {
        let since = self.last_au_at.elapsed();
        encode_stalled(inflight, since, depth, interval).then(|| {
            let arm = if since >= stall_window(interval) {
                format!("no AU for {} ms", since.as_millis())
            } else {
                format!(
                    "a backlog past the stall window, last AU {} ms ago,",
                    since.as_millis()
                )
            };
            format!("{arm} with {inflight} frame(s) in flight")
        })
    }

    /// Spend one reset. `None` once [`MAX_ENCODER_RESETS`] are spent, else the backoff:
    /// 100 ms doubling to 1.6 s, never under one frame. Instant retries would burn the whole
    /// budget inside one driver hiccup.
    pub(crate) fn spend(&mut self, interval: Duration) -> Option<Duration> {
        self.resets += 1;
        (self.resets <= MAX_ENCODER_RESETS)
            .then(|| interval.max(Duration::from_millis(100u64 << (self.resets - 1).min(4))))
    }

    /// [`Self::spend`], then `reset` the encoder in place. `None` when the budget is spent or
    /// the encoder has no in-place reset; on success the watch restarts.
    pub(crate) fn recover(
        &mut self,
        interval: Duration,
        reset: impl FnOnce() -> bool,
    ) -> Option<Duration> {
        let backoff = self.spend(interval).filter(|_| reset())?;
        self.restart();
        Some(backoff)
    }

    /// Resets spent since the last AU.
    pub(crate) fn resets(&self) -> u32 {
        self.resets
    }

    /// One tick's stall rule. `Ok(None)` while `poll_err` is `None` and [`Self::stalled`] holds
    /// off. Otherwise spend a reset and rebuild `encoder` in place, running `on_reset` before
    /// its keyframe ask, and return the backoff. `Err` once no reset is left or possible.
    pub(crate) fn on_stall(
        &mut self,
        inflight: usize,
        interval: Duration,
        poll_err: Option<anyhow::Error>,
        encoder: &mut dyn crate::encode::Encoder,
        on_reset: impl FnOnce(),
    ) -> anyhow::Result<Option<Duration>> {
        let why = match (&poll_err, self.stalled(inflight, 1, interval)) {
            (Some(e), _) => format!("poll failed: {e:#}"),
            (None, Some(why)) => why,
            (None, None) => return Ok(None),
        };
        let backoff = self
            .recover(interval, || reset_stalled_encoder(encoder, on_reset))
            .ok_or_else(|| poll_err.unwrap_or_else(|| anyhow::anyhow!("{why}")))
            .context("encoder stalled — in-place rebuild unavailable or exhausted")?;
        tracing::warn!(reset = self.resets, max = MAX_ENCODER_RESETS, %why,
            "encode stall detected — encoder rebuilt in place, forcing an IDR");
        Ok(Some(backoff))
    }
}

/// Rebuild the encoder in place, drop what it owed (`on_reset`) and ask for an IDR.
/// `false` = no in-place reset.
pub(crate) fn reset_stalled_encoder(
    enc: &mut dyn crate::encode::Encoder,
    on_reset: impl FnOnce(),
) -> bool {
    if !enc.reset() {
        return false;
    }
    on_reset();
    enc.request_keyframe();
    true
}

/// A failed submit. A [`crate::encode::TerminalEncoderError`] ends the session at once: a
/// rebuild cannot fix a configuration. Anything else spends one in-place `reset` and returns
/// its backoff; `Err` once the budget is spent.
pub(crate) fn on_submit_error(
    watchdog: &mut EncoderWatchdog,
    e: anyhow::Error,
    interval: Duration,
    reset: impl FnOnce() -> bool,
) -> anyhow::Result<Duration> {
    if e.downcast_ref::<crate::encode::TerminalEncoderError>()
        .is_some()
    {
        tracing::error!(
            error = %format!("{e:#}"),
            "encoder failed with a deterministic configuration error — ending the video \
             session without rebuild attempts (see the error for the remedy)");
        return Err(e).context("encoder submit");
    }
    let Some(backoff) = watchdog.recover(interval, reset) else {
        tracing::error!(
            error = %format!("{e:#}"),
            resets = watchdog.resets(),
            "encoder did not recover after repeated in-place rebuilds — ending the video \
             session (see the error above for the cause)");
        return Err(e).context("encoder submit");
    };
    tracing::warn!(error = %format!("{e:#}"), reset = watchdog.resets(),
        max = MAX_ENCODER_RESETS,
        "encoder submit failed — encoder rebuilt in place, forcing an IDR");
    Ok(backoff)
}

/// At most one IDR per this window. Floor is 100 ms: `frame_interval * 2` is 16.7 ms at
/// 120 fps, while a client under loss re-asks after each loss — every request would pass and the
/// IDR storm would feed the loss that prompts the next request.
pub(crate) fn keyframe_coalesce_window(frame_interval: Duration) -> Duration {
    (frame_interval * 2).max(Duration::from_millis(100))
}

/// Keyframe requests, one IDR per [`keyframe_coalesce_window`]. A request inside the window
/// stays owed and fires once it passes. Moonlight asks again only after its next loss, so a
/// dropped re-ask for a lost IDR freezes the picture until the client's 120-frame drop limit. A
/// Punktfunk client asks again for a further screen after 200 ms.
pub(crate) struct KeyframeGate {
    window: Duration,
    pub(crate) last: Option<Instant>,
    pub(crate) owed: bool,
}

impl KeyframeGate {
    pub(crate) fn new(window: Duration) -> Self {
        KeyframeGate {
            window,
            last: None,
            owed: false,
        }
    }

    /// An IDR is needed but not asked for this tick (a dropped frame).
    #[cfg(any(test, feature = "gamestream"))]
    pub(crate) fn owe(&mut self) {
        self.owed = true;
    }

    /// Notes `asked`; true when an IDR is due now.
    pub(crate) fn due(&mut self, asked: bool, now: Instant) -> bool {
        self.owed |= asked;
        if !self.owed
            || self
                .last
                .is_some_and(|t| now.duration_since(t) < self.window)
        {
            return false;
        }
        self.emitted(now);
        true
    }

    /// An IDR was asked of the encoder, came with a rebuild or left for the client; it settles
    /// every request so far.
    pub(crate) fn emitted(&mut self, now: Instant) {
        self.last = Some(now);
        self.owed = false;
    }
}

/// What the capture source asked and the loop has not answered yet ([`Capturer::events`]).
/// Each tick phase takes its own part: the parked rung right after the grab, the IDR and the
/// gap with the recovery asks. A loop that replaces its source resets it: an unanswered ask
/// belongs to the source that raised it.
///
/// [`Capturer::events`]: crate::capture::Capturer::events
#[derive(Default)]
pub(crate) struct SourceAsks {
    pub(crate) stage: Option<pf_frame::recovery::Stage>,
    pub(crate) outage: Option<Duration>,
    pub(crate) idr: bool,
}

impl SourceAsks {
    /// Fold everything `capturer` raised since the last drain. A later ask of a kind replaces
    /// an earlier one.
    pub(crate) fn drain(&mut self, capturer: &mut dyn crate::capture::Capturer) {
        for event in capturer.events() {
            match event {
                pf_capture::SourceEvent::ReferenceRisk => self.idr = true,
                pf_capture::SourceEvent::RecoveredOutage(o) => self.outage = Some(o),
                pf_capture::SourceEvent::RunStage(s) => self.stage = Some(s),
            }
        }
    }
}

/// One grab, the same in both loops: the encoder's clocks go to the source's ladder, the
/// newest frame comes back, and what the source raised during it lands in `asks`.
pub(crate) fn grab_frame(
    capturer: &mut dyn crate::capture::Capturer,
    asks: &mut SourceAsks,
    telemetry: Option<pf_frame::health::EncoderTelemetry>,
) -> anyhow::Result<Option<crate::capture::CapturedFrame>> {
    if let Some(s) = capturer.supervised() {
        s.observe(telemetry);
    }
    let frame = capturer.try_latest();
    asks.drain(capturer);
    frame
}

/// Run the rung the capturer's ladder parked during this tick's [`grab_frame`] and hand its
/// outcome straight back. Call it right after the grab, before the submit: the rung owns the
/// encoder this tick would feed. `on_reset` drops what a reset forfeited.
pub(crate) fn run_parked_stage(
    capturer: &mut dyn crate::capture::Capturer,
    asks: &mut SourceAsks,
    enc: &mut dyn crate::encode::Encoder,
    watchdog: &mut EncoderWatchdog,
    on_reset: impl FnOnce(),
) {
    if let Some(stage) = asks.stage.take() {
        let outcome = run_loop_stage(stage, enc, on_reset);
        if let Some(s) = capturer.supervised() {
            s.stage_done(stage, outcome);
        }
        watchdog.restart();
    }
}

/// The ladder rungs whose actuator the loop owns because the encoder or the display manager
/// does. `EncoderReset` is [`reset_stalled_encoder`] plus a bounded wait for the first access
/// unit — the rung's whole cost, one IDR included. `DriverCycle` reaps the WUDFHost and reloads
/// the adapter (seconds, the display black for the cycle); the capturer then ends, and the
/// loop's capture-loss path rebuilds against the fresh host or ends the stream.
fn run_loop_stage(
    stage: pf_frame::recovery::Stage,
    enc: &mut dyn crate::encode::Encoder,
    on_reset: impl FnOnce(),
) -> pf_frame::recovery::StageOutcome {
    use pf_frame::recovery::{Stage, StageOutcome, ENCODER_RESET_FIRST_AU};
    match stage {
        Stage::EncoderReset => {
            let t0 = Instant::now();
            if !reset_stalled_encoder(enc, on_reset) {
                return StageOutcome::Failed;
            }
            let first_au = enc.ready_aus(t0 + ENCODER_RESET_FIRST_AU).map(|n| n > 0);
            tracing::warn!(
                cost_ms = t0.elapsed().as_millis() as u64,
                first_au,
                "recovery: encoder reset applied — one IDR plus the first-AU wait"
            );
            StageOutcome::Applied
        }
        #[cfg(target_os = "windows")]
        Stage::DriverCycle => {
            let t0 = Instant::now();
            match crate::vdisplay::driver::force_driver_cycle() {
                Ok(()) => {
                    tracing::warn!(
                        cost_ms = t0.elapsed().as_millis() as u64,
                        "recovery: driver cycle — adapter reloaded, display black for the cycle; \
                         the session rebuilds against the fresh WUDFHost"
                    );
                    StageOutcome::Applied
                }
                Err(e) => {
                    tracing::error!(error = %format!("{e:#}"), "recovery: driver cycle failed");
                    StageOutcome::Failed
                }
            }
        }
        _ => StageOutcome::Unsupported,
    }
}

/// Attach-only window after a capture loss. Session detection can still be stale, and a
/// rebuild acting on a stale "Gaming" answer restarts gamescope-session.target — on SteamOS
/// that steals the seat back from the session the user just switched to.
const PROBE_HOLDOFF: Duration = Duration::from_secs(4);
/// A Gaming↔Desktop switch can take 15 s+ to bring the new compositor up.
const REBUILD_BUDGET: Duration = Duration::from_secs(40);
/// A managed/attach gamescope (re)launch takes up to 45 s (the Steam Big Picture cold
/// start): room for two, so a flat 40 s does not expire inside the first attempt.
const GAMESCOPE_REBUILD_BUDGET: Duration = Duration::from_secs(100);

/// How long one capture loss may keep retrying its rebuild.
pub(crate) struct RebuildBudget {
    loss_at: Instant,
}

impl RebuildBudget {
    pub(crate) fn start() -> RebuildBudget {
        RebuildBudget {
            loss_at: Instant::now(),
        }
    }

    /// Hold across one build attempt: inside the holdoff it attaches to live outputs only,
    /// never stopping, relaunching or taking over a session.
    pub(crate) fn probe_scope(&self) -> Option<crate::vdisplay::RebuildProbeScope> {
        (self.loss_at.elapsed() < PROBE_HOLDOFF).then(crate::vdisplay::rebuild_probe_scope)
    }

    /// The budget for `compositor` has run out. Checked per attempt: re-detection can move it.
    /// A compositor the host starts itself gets the longer one.
    pub(crate) fn expired(&self, compositor: Option<crate::vdisplay::Compositor>) -> bool {
        let budget = if compositor.is_some_and(|c| c.session().is_nested()) {
            GAMESCOPE_REBUILD_BUDGET
        } else {
            REBUILD_BUDGET
        };
        self.loss_at.elapsed() >= budget
    }
}

/// How long a capture-loss rebuild waits after a failed attempt.
const LOSS_RETRY: std::time::Duration = std::time::Duration::from_millis(500);

/// Count a capture loss against [`MAX_CAPTURE_REBUILDS`]: `Err` once they are spent. `Ok`
/// carries the lost capturer's keepalive when the import side broke under a display that is
/// still up, for [`rebuild_after_capture_loss`] to re-attach with.
pub(crate) fn count_capture_loss(
    plane: crate::events::Plane,
    rebuilds: &mut u32,
    e: anyhow::Error,
    capturer: &mut dyn crate::capture::Capturer,
) -> Result<Option<Box<dyn Send>>> {
    *rebuilds += 1;
    if *rebuilds > MAX_CAPTURE_REBUILDS {
        return Err(e).context("capture lost — rebuild attempts exhausted");
    }
    tracing::warn!(error = %format!("{e:#}"), rebuild = *rebuilds, plane = plane.as_str(),
        "capture lost — rebuilding in place");
    Ok(e.downcast_ref::<pf_capture::DisplayStillAlive>()
        .and_then(|_| capturer.feed().and_then(|f| f.take_keepalive())))
}

/// One stream loop's side of [`rebuild_after_capture_loss`].
pub(crate) trait CaptureLossRebuild {
    /// What a rebuild hands the loop.
    type Built;
    fn plane(&self) -> crate::events::Plane;
    /// Capture again on the output the loss left up. `None` = it could not; the loop logs why.
    fn reattach(&mut self, keepalive: Box<dyn Send>) -> Option<Self::Built>;
    /// One attempt at a new source. `first` is the loss's first pass: only it may take a
    /// short first-frame wait, so a producer that needs longer can come up on a later one.
    fn build(&mut self, first: bool) -> Result<Self::Built>;
    /// The session is ending: stop retrying.
    fn ending(&self) -> bool;
    /// The compositor the budget is judged on ([`RebuildBudget::expired`]).
    fn budget_compositor(&self) -> Option<crate::vdisplay::Compositor>;
}

/// Rebuild after a counted capture loss: re-attach with `keepalive` first, then build every
/// [`LOSS_RETRY`] until a source comes up, the session ends or `budget` runs out.
pub(crate) fn rebuild_after_capture_loss<L: CaptureLossRebuild>(
    l: &mut L,
    keepalive: Option<Box<dyn Send>>,
    budget: &RebuildBudget,
) -> Result<L::Built> {
    if let Some(built) = keepalive.and_then(|k| l.reattach(k)) {
        return Ok(built);
    }
    let mut first = true;
    loop {
        let _probe = budget.probe_scope();
        match l.build(std::mem::take(&mut first)) {
            Ok(built) => return Ok(built),
            Err(e) => {
                if l.ending() || budget.expired(l.budget_compositor()) {
                    return Err(e)
                        .context("capture lost — no source came up within the rebuild budget");
                }
                tracing::warn!(error = %format!("{e:#}"), plane = l.plane().as_str(),
                    "capture lost — no source up yet, retrying");
                std::thread::sleep(LOSS_RETRY);
            }
        }
    }
}

/// A first attempt's first-frame budget, or the display's own
/// [`first_frame_wait`](crate::vdisplay::VirtualDisplay::first_frame_wait) when longer. Later
/// attempts wait the capturer's own default.
pub(crate) const FIRST_ATTEMPT_FRAME_BUDGET: Duration = Duration::from_millis(2500);

/// Build a source on `vd` over `attempts`, retrying transient first-frame races. Permanent
/// errors short-circuit, except a driver with no render device, which gets one adapter reload
/// first ([`cycled_driver_for`]). A failed attempt drops what it built so the next create is
/// clean. `attempts` are the attempt numbers to run: `build` gets
/// [`FIRST_ATTEMPT_FRAME_BUDGET`] on attempt 1 and `None` (the capturer's default) on every
/// other. A try that fails while the display's app is still starting
/// ([`first_frame_wait`](crate::vdisplay::VirtualDisplay::first_frame_wait)) costs no attempt.
/// Every try after the first stops once `ending` says the session is over. An error that
/// ends the build for good passes through `for_good` before it is reported.
pub(crate) fn build_with_retry<T>(
    vd: &mut Box<dyn crate::vdisplay::VirtualDisplay>,
    ending: &dyn Fn() -> bool,
    attempts: std::ops::RangeInclusive<u32>,
    for_good: &dyn Fn(anyhow::Error) -> anyhow::Error,
    mut build: impl FnMut(&mut Box<dyn crate::vdisplay::VirtualDisplay>, Option<Duration>) -> Result<T>,
) -> Result<T> {
    let mut backoff = Duration::from_millis(500);
    let (first, last) = (*attempts.start(), *attempts.end());
    let mut attempt = first;
    for tries in 1u32.. {
        if (attempt > 1 || tries > 1) && ending() {
            anyhow::bail!(
                "session ended (client disconnected) during pipeline build — aborting retries \
                 after {} tries",
                first + tries - 2
            );
        }
        let first_frame_budget = (attempt == 1).then_some(FIRST_ATTEMPT_FRAME_BUDGET);
        match build(vd, first_frame_budget) {
            Ok(built) => {
                if tries > 1 {
                    tracing::info!(attempt, tries, "pipeline up after retry");
                }
                return Ok(built);
            }
            Err(e) => {
                let chain = format!("{e:#}");
                let permanent = steam_wont_quit(&e, attempt)
                    || is_permanent_build_error(&chain) && !cycled_driver_for(&e);
                // A display whose app still starts is blank for that reason, not for a fault.
                let starting = !permanent && vd.first_frame_wait().is_some();
                if permanent || (attempt == last && !starting) {
                    let why = if permanent {
                        "permanent"
                    } else {
                        "out of retries"
                    };
                    return Err(for_good(e)).with_context(|| {
                        format!("pipeline build failed ({why}) after {attempt} attempt(s)")
                    });
                }
                if starting {
                    tracing::info!(
                        attempt,
                        tries,
                        "no picture yet while the display's app starts — waiting again"
                    );
                } else {
                    tracing::warn!(
                        attempt,
                        max = last,
                        backoff_ms = backoff.as_millis() as u64,
                        error = %chain,
                        "pipeline build failed — retrying"
                    );
                    attempt += 1;
                }
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(2));
            }
        }
    }
    unreachable!("the final attempt returns inside the loop")
}

/// A lease on `vd`'s display that [`build_with_retry`]'s attempts share when the capture is
/// IDD push, held until the build ends. A failed attempt's capturer drop then leaves the
/// monitor active, and the next attempt joins it: without the lease the monitor lingers, and
/// the next acquire tears it down and adds it again. `None` for any other capture.
pub(crate) fn idd_retry_hold(
    vd: &mut Box<dyn crate::vdisplay::VirtualDisplay>,
    capture: crate::session_plan::CaptureBackend,
    mode: punktfunk_core::Mode,
    who: Option<[u8; 32]>,
    glass: crate::vdisplay::Glass,
    quit: impl Into<crate::vdisplay::QuitFlag>,
) -> Result<Option<crate::vdisplay::VirtualOutput>> {
    if capture != crate::session_plan::CaptureBackend::IddPush {
        return Ok(None);
    }
    crate::vdisplay::registry::acquire(vd, mode, who, glass, quit, None)
        .context("acquire virtual output for the session (retry-hold lease)")
        .map(Some)
}

/// `capturer`'s first frame on `vd`. `budget` is a provisional wait, at least the display's
/// own `first_frame_wait`; `None` waits the capturer's default. A miss on a display the
/// registry handed back (`reused`) marks it failed, so the next attempt creates one.
pub(crate) fn first_frame(
    vd: &dyn crate::vdisplay::VirtualDisplay,
    capturer: &mut dyn crate::capture::Capturer,
    budget: Option<Duration>,
    reused: Option<u64>,
) -> Result<crate::capture::CapturedFrame> {
    // A display still starting its app gets the rest of that start, still provisional.
    let first = capturer.next_frame(match budget {
        Some(b) => {
            pf_capture::FirstFrame::Provisional(vd.first_frame_wait().map_or(b, |w| w.max(b)))
        }
        None => pf_capture::FirstFrame::Default,
    });
    let frame = first.context("first frame");
    if let (Err(_), Some(g)) = (&frame, reused) {
        crate::vdisplay::registry::mark_failed(g);
    }
    frame
}

/// A driver that cannot create its render device fails every open until the adapter reloads
/// into a fresh WUDFHost, so that failure earns one reload and a retry. At most once a minute
/// host-wide: the rebuild loop calls this once per build.
#[cfg(target_os = "windows")]
fn cycled_driver_for(e: &anyhow::Error) -> bool {
    const COOLDOWN: Duration = Duration::from_secs(60);
    static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    if !is_driver_no_device(e) {
        return false;
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
        if last.is_some_and(|t| t.elapsed() < COOLDOWN) {
            return false;
        }
        *last = Some(Instant::now());
    }
    match crate::vdisplay::driver::force_driver_cycle_if_sole() {
        Ok(()) => {
            tracing::warn!("driver adapter reloaded for a missing render device — retrying");
            true
        }
        Err(e) => {
            tracing::warn!(
                error = %format!("{e:#}"),
                "driver cycle for a missing render device did not run"
            );
            false
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn cycled_driver_for(_: &anyhow::Error) -> bool {
    false
}

/// The desktop's Steam ignored a second request to quit. After the first it may still be
/// closing a game, so that one is retried.
#[cfg(target_os = "linux")]
fn steam_wont_quit(e: &anyhow::Error, attempt: u32) -> bool {
    attempt > 1 && e.is::<pf_vdisplay::SteamStillRunning>()
}

#[cfg(not(target_os = "linux"))]
fn steam_wont_quit(_: &anyhow::Error, _: u32) -> bool {
    false
}

/// `SET_ENCODE` answered `NO_DEVICE` for a render device that would not create. A missing
/// swap-chain is Windows' decision, which a reload does not change.
#[cfg(target_os = "windows")]
fn is_driver_no_device(e: &anyhow::Error) -> bool {
    e.downcast_ref::<pf_capture::DriverEncodeOpenError>()
        .is_some_and(|d| {
            d.status == pf_driver_proto::encode::SET_ENCODE_NO_DEVICE && !d.is_no_swap_chain()
        })
}

/// Permanent = retrying cannot help this session. Match our English prefix, not KWin's translated payload.
pub(crate) fn is_permanent_build_error(chain: &str) -> bool {
    const PERMANENT: &[&str] = &[
        "virtual displays require linux",
        "unknown punktfunk_compositor",
        "compositor not detected",
        "kwin virtual output failed",
        "must be a node id",
        "is it installed",
        "capture/encoder negotiation mismatch",
        "driver encoder open failed",
        // A backend compiled out cannot appear on a retry, and each one costs
        // the user's real monitor a disable/restore cycle.
        "this build left out",
        // A pinned monitor the host does not have. Retrying holds the client on a
        // black screen for the whole backoff before saying so.
        "no monitor named",
        // Stock niri stays without virtual outputs until its owner installs biri.
        "this niri has no virtual outputs",
        // An output with no PipeWire node has nothing to fall back to.
        "has no pipewire node",
        // An Umbriel without virtual outputs stays so until it is updated.
        "predates virtual outputs",
        // Every request to this Umbriel fails the same way until the host is updated.
        "parses neither request shape",
        // A mango older than 0.17.1 stays so until it is updated.
        "can't name a virtual output",
        // A nested mango makes windows, not screens, for as long as it runs nested.
        "its virtual outputs are windows",
        // An Aqueous older than 1.8.0 stays so until it is updated.
        "can't make a virtual output",
        // The screen's one stream stays in the other session's format while that one lives.
        "shared capture is taken",
        // Another session is on the picture this build would only look at.
        "another session captures this screen",
        // A box whose Vulkan loader finds no driver aborts every gamescope it spawns.
        "no vulkan driver loads",
        // A GPU that refuses devices after a driver fault does so until the box restarts.
        "refuses every new vulkan device",
    ];
    let lower = chain.to_ascii_lowercase();
    PERMANENT.iter().any(|p| lower.contains(p))
}

/// A source's pixel format and size.
pub(crate) type SourceMode = (pf_frame::PixelFormat, u32, u32);

/// What [`follow_source_mode`] did this tick.
pub(crate) enum SourceFollow<T> {
    /// The source still runs at the encoder's mode.
    Unchanged,
    /// The encoder reopened at the source's mode; the loop adopts what `reopen` built.
    Reopened(T),
    /// The reopen failed and the tick went on the backoff.
    BackedOff,
}

/// The source moved `from` the encoder's mode `to` another with nothing negotiating it:
/// `reopen` the encoder at it. A failed reopen spends the shared reset budget, moves the
/// loop's next tick past the backoff and sleeps through it; `Err` once the budget is spent.
/// `retry` lends the loop's watchdog and next-tick clock.
pub(crate) fn follow_source_mode<S, T>(
    s: &mut S,
    from: SourceMode,
    to: SourceMode,
    interval: std::time::Duration,
    reopen: impl FnOnce(&mut S) -> Result<T>,
    retry: impl FnOnce(&mut S) -> (&mut EncoderWatchdog, &mut std::time::Instant),
) -> Result<SourceFollow<T>> {
    if from == to {
        return Ok(SourceFollow::Unchanged);
    }
    let e = match reopen(s) {
        Ok(t) => return Ok(SourceFollow::Reopened(t)),
        Err(e) => e,
    };
    let (watchdog, next) = retry(s);
    // A first failed open is a settling driver.
    let Some(backoff) = watchdog.spend(interval) else {
        return Err(e).context("encoder reopen at the source's new mode");
    };
    tracing::warn!(error = %format!("{e:#}"), reset = watchdog.resets(),
        max = MAX_ENCODER_RESETS,
        "reopening the encoder at the source's new mode failed — retrying");
    *next = std::time::Instant::now() + backoff;
    std::thread::sleep(backoff);
    Ok(SourceFollow::BackedOff)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::events::Plane;
    use crate::vdisplay::Compositor;
    use std::collections::VecDeque;

    /// Everything `run` logs on this thread, one line per event.
    pub(crate) fn logged(run: impl FnOnce()) -> String {
        #[derive(Clone, Default)]
        struct Lines(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Lines {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let lines = Lines::default();
        let writer = lines.clone();
        let logs = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(logs, run);
        let bytes = lines.0.lock().unwrap().clone();
        String::from_utf8(bytes).expect("log lines are text")
    }

    /// Either arm trips: silence for the window, or a backlog the window cannot explain.
    #[test]
    fn an_encode_stall_trips_on_silence_or_backlog() {
        let ms = Duration::from_millis;
        // 64 fps: a 2 s window is 128 intervals, so depth 2 bounds the backlog at 130.
        let i = Duration::from_micros(15_625);
        assert!(
            !encode_stalled(0, ms(60_000), 2, i),
            "nothing owed never stalls"
        );
        assert!(!encode_stalled(3, ms(1_999), 2, i));
        assert!(encode_stalled(3, ms(2_000), 2, i));
        assert!(!encode_stalled(130, ms(10), 2, i));
        assert!(
            encode_stalled(131, ms(10), 2, i),
            "AUs trickle while the backlog grows"
        );
        // 2 fps: the window is eight intervals (4 s), not 2 s.
        assert!(!encode_stalled(1, ms(3_000), 1, ms(500)));
        assert!(encode_stalled(1, ms(4_000), 1, ms(500)));
    }

    /// A stall's reason names the arm that tripped: silence for the window, or a backlog while
    /// AUs still come.
    #[test]
    fn a_stall_names_what_tripped_it() {
        let ms = Duration::from_millis;
        let mut w = EncoderWatchdog::new();
        let backlog = w.stalled(200, 1, ms(16)).expect("a backlog trips");
        assert!(
            backlog.starts_with("a backlog past the stall window"),
            "{backlog}"
        );
        assert!(
            backlog.ends_with("with 200 frame(s) in flight"),
            "{backlog}"
        );
        w.last_au_at = Instant::now() - ms(2_500);
        let silence = w.stalled(3, 1, ms(16)).expect("silence trips");
        assert!(silence.starts_with("no AU for "), "{silence}");
        assert!(silence.ends_with("with 3 frame(s) in flight"), "{silence}");
    }

    /// Five resets back off 100 ms → 1.6 s (floored at one frame), the sixth ends the
    /// session, a failed in-place reset spends one, and an AU refills the budget.
    #[test]
    fn the_reset_budget_backs_off_and_refills_on_an_au() {
        let ms = Duration::from_millis;
        let mut w = EncoderWatchdog::new();
        let backoffs: Vec<_> = (0..5).map(|_| w.spend(ms(8))).collect();
        assert_eq!(backoffs, [100, 200, 400, 800, 1_600].map(|b| Some(ms(b))));
        assert_eq!(w.spend(ms(8)), None);
        w.on_au();
        assert_eq!(w.spend(ms(500)), Some(ms(500)), "never under one frame");
        assert_eq!(w.recover(ms(8), || false), None);
        assert_eq!(w.resets(), 2);
        assert_eq!(w.recover(ms(8), || true), Some(ms(400)));
        assert!(
            w.stalled(1, 2, ms(16)).is_none(),
            "a reset restarts the watch"
        );
    }

    /// An encoder that writes what it is asked into `log`.
    struct Noted(std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>);

    impl crate::encode::Encoder for Noted {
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
            self.0.lock().unwrap().push("reset");
            true
        }
        fn request_keyframe(&mut self) {
            self.0.lock().unwrap().push("keyframe");
        }
    }

    /// What a [`TwoSlots`] poll answers.
    #[derive(Clone, Copy, Debug)]
    pub(crate) enum Answer {
        Unit,
        Nothing,
        Dropped,
    }

    /// What a [`TwoSlots`] was asked.
    #[derive(Default)]
    pub(crate) struct SlotAsks {
        /// The wire index of each submit.
        pub(crate) submits: Vec<u32>,
        pub(crate) resets: u32,
        pub(crate) keyframes: u32,
    }

    /// An encoder with room for two frames, whose polls answer from `script` and nothing after
    /// it. A submit without room panics. The last answer sets `done`.
    pub(crate) struct TwoSlots {
        script: std::collections::VecDeque<Answer>,
        owed: usize,
        asks: std::sync::Arc<std::sync::Mutex<SlotAsks>>,
        done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl TwoSlots {
        pub(crate) fn new(
            script: &[Answer],
            done: std::sync::Arc<std::sync::atomic::AtomicBool>,
        ) -> (Self, std::sync::Arc<std::sync::Mutex<SlotAsks>>) {
            let asks = std::sync::Arc::<std::sync::Mutex<SlotAsks>>::default();
            let enc = TwoSlots {
                script: script.iter().copied().collect(),
                owed: 0,
                asks: asks.clone(),
                done,
            };
            (enc, asks)
        }
    }

    impl crate::encode::Encoder for TwoSlots {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            unreachable!("the loop numbers every submit")
        }
        fn submit_indexed(
            &mut self,
            _frame: &crate::capture::CapturedFrame,
            wire_index: u32,
        ) -> anyhow::Result<()> {
            assert!(self.can_submit(), "submitted to a full encoder");
            self.asks.lock().unwrap().submits.push(wire_index);
            self.owed += 1;
            Ok(())
        }
        fn can_submit(&self) -> bool {
            self.owed < 2
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            let answer = self.script.pop_front().unwrap_or(Answer::Nothing);
            if self.script.is_empty() {
                self.done.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            if matches!(answer, Answer::Nothing) {
                return Ok(None);
            }
            self.owed -= 1;
            if matches!(answer, Answer::Dropped) {
                return Err(anyhow::Error::new(crate::encode::FrameDropped).context("frame 0"));
            }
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
        fn reset(&mut self) -> bool {
            self.asks.lock().unwrap().resets += 1;
            true
        }
        fn request_keyframe(&mut self) {
            self.asks.lock().unwrap().keyframes += 1;
        }
    }

    /// Two frames in, a tick that finds no room, a tick whose poll drops the oldest, then two
    /// ticks whose first poll brings a unit. Each tick ends on a poll that brings nothing.
    pub(crate) const FULL_THEN_DROPPED: [Answer; 12] = {
        use Answer::{Dropped, Nothing, Unit};
        [
            Nothing, Nothing, Nothing, Dropped, Nothing, Nothing, Unit, Nothing, Nothing, Unit,
            Nothing, Nothing,
        ]
    };

    /// A quiet tick costs nothing. A stall rebuilds the encoder, runs the caller's hook between
    /// the rebuild and the keyframe ask, and hands back the backoff.
    #[test]
    fn a_stall_rebuilds_then_runs_the_hook_then_asks_for_a_keyframe() {
        let ms = Duration::from_millis;
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut enc = Noted(log.clone());
        let mut w = EncoderWatchdog::new();
        let quiet = w.on_stall(1, ms(16), None, &mut enc, || panic!("no stall"));
        assert_eq!(quiet.unwrap(), None);
        let hook = || log.lock().unwrap().push("hook");
        let backoff = w.on_stall(1, ms(16), Some(anyhow::anyhow!("boom")), &mut enc, hook);
        assert_eq!(backoff.unwrap(), Some(ms(100)));
        assert_eq!(*log.lock().unwrap(), ["reset", "hook", "keyframe"]);
        assert_eq!(w.resets(), 1);
    }

    /// A grab hands the ladder the encoder's clocks and folds what the source raised.
    #[test]
    fn a_grab_observes_then_folds_the_source_asks() {
        use pf_capture::SourceEvent::{ReferenceRisk, RunStage};
        use pf_frame::recovery::Stage;
        let mut cap = pf_capture::FakeCapturer {
            events: [vec![RunStage(Stage::EncoderReset), ReferenceRisk]].into(),
            supervised: Some(Default::default()),
            ..Default::default()
        };
        let mut asks = SourceAsks::default();
        assert!(grab_frame(&mut cap, &mut asks, None).unwrap().is_none());
        assert_eq!(cap.supervised.unwrap().observed, [None]);
        assert_eq!(
            (asks.stage, asks.outage, asks.idr),
            (Some(Stage::EncoderReset), None, true)
        );
    }

    /// Window is time, not frames: at 120 fps two intervals is 16.7 ms, under a ~30 ms re-ask.
    #[test]
    fn keyframe_coalesce_window_outlasts_a_clients_request_cadence() {
        let at_120 = keyframe_coalesce_window(Duration::from_secs_f64(1.0 / 120.0));
        assert!(
            at_120 >= Duration::from_millis(100),
            "120 fps window {at_120:?} does not outlast a ~30 ms request cadence"
        );
        // 60 fps is 33.3 ms — also under the floor.
        assert!(keyframe_coalesce_window(Duration::from_secs_f64(1.0 / 60.0)) >= at_120);
        // Slow stream keeps the frame-scaled window; the floor only raises.
        assert_eq!(
            keyframe_coalesce_window(Duration::from_millis(200)),
            Duration::from_millis(400)
        );
    }

    #[test]
    fn keyframe_gate_holds_a_request_until_the_window_passes() {
        let t0 = Instant::now();
        let w = Duration::from_millis(100);
        let mut g = KeyframeGate::new(w);
        assert!(g.due(true, t0), "first request emits");
        assert!(!g.due(true, t0 + w / 5), "inside the window: held");
        assert!(!g.due(false, t0 + w / 2));
        assert!(
            g.due(false, t0 + w),
            "the held request fires once the window passes"
        );
        assert!(!g.due(false, t0 + w * 3), "settled: nothing owed");
        g.owe();
        assert!(
            g.due(false, t0 + w * 3),
            "a dropped frame is owed an IDR too"
        );
        g.owe();
        g.emitted(t0 + w * 5);
        assert!(
            !g.due(false, t0 + w * 7),
            "a rebuild's IDR settles what was owed"
        );
    }

    /// A configuration error ends the session without spending a reset; any other submit
    /// error resets in place and backs off.
    #[test]
    fn a_terminal_submit_error_spends_no_reset() {
        let ms = Duration::from_millis;
        let mut w = EncoderWatchdog::new();
        let terminal = anyhow::Error::new(crate::encode::TerminalEncoderError).context("open");
        let ended = on_submit_error(&mut w, terminal, ms(8), || {
            panic!("reset on a terminal error")
        });
        assert!(ended.is_err());
        assert_eq!(w.resets(), 0);
        let busy = on_submit_error(&mut w, anyhow::anyhow!("busy"), ms(8), || true);
        assert_eq!(busy.unwrap(), ms(100));
        assert_eq!(w.resets(), 1);
    }

    /// A lost capturer whose feed holds `keepalive` until asked for it.
    fn lost_source(keepalive: Option<Box<dyn Send>>) -> pf_capture::FakeCapturer {
        pf_capture::FakeCapturer {
            feed: Some(pf_capture::FakeFeed {
                keepalive,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// One loop's arguments: the native loop judges the budget on the compositor it runs on,
    /// GameStream on the one live at the loss.
    struct Fake {
        plane: Plane,
        compositor: Option<Compositor>,
        reattaches: bool,
        builds: VecDeque<Result<&'static str>>,
        ending: bool,
        calls: Vec<&'static str>,
    }

    impl CaptureLossRebuild for Fake {
        type Built = &'static str;
        fn plane(&self) -> Plane {
            self.plane
        }
        fn reattach(&mut self, _keepalive: Box<dyn Send>) -> Option<&'static str> {
            self.calls.push("reattach");
            self.reattaches.then_some("reattached")
        }
        fn build(&mut self, first: bool) -> Result<&'static str> {
            self.calls.push(if first { "build first" } else { "build" });
            self.builds.pop_front().expect("a scripted build")
        }
        fn ending(&self) -> bool {
            self.ending
        }
        fn budget_compositor(&self) -> Option<Compositor> {
            self.compositor
        }
    }

    fn loops() -> [Fake; 2] {
        let fake = |plane, compositor| Fake {
            plane,
            compositor,
            reattaches: false,
            builds: VecDeque::new(),
            ending: false,
            calls: Vec::new(),
        };
        [
            fake(Plane::Native, Some(Compositor::Kwin)),
            fake(Plane::Gamestream, None),
        ]
    }

    #[test]
    fn a_capture_loss_spends_the_rebuild_count_then_fails() {
        for l in loops() {
            let mut rebuilds = 0;
            for _ in 0..MAX_CAPTURE_REBUILDS {
                let lost = anyhow::anyhow!("stream error");
                let kept = count_capture_loss(l.plane, &mut rebuilds, lost, &mut lost_source(None));
                assert!(kept.expect("within the count").is_none());
            }
            let lost = anyhow::anyhow!("stream error");
            let e = count_capture_loss(l.plane, &mut rebuilds, lost, &mut lost_source(None))
                .err()
                .expect("past the count");
            assert!(format!("{e:#}").contains("rebuild attempts exhausted"));
        }
    }

    #[test]
    fn only_a_display_still_alive_hands_back_the_keepalive() {
        for l in loops() {
            let mut rebuilds = 0;
            let alive = anyhow::anyhow!("import failed").context(pf_capture::DisplayStillAlive);
            let mut cap = lost_source(Some(Box::new(())));
            let kept = count_capture_loss(l.plane, &mut rebuilds, alive, &mut cap).unwrap();
            assert!(kept.is_some());
            let mut cap = lost_source(Some(Box::new(())));
            let gone = anyhow::anyhow!("compositor went away");
            let kept = count_capture_loss(l.plane, &mut rebuilds, gone, &mut cap).unwrap();
            assert!(kept.is_none());
            assert!(
                cap.feed.is_some_and(|f| f.keepalive.is_some()),
                "a dead display keeps its keepalive"
            );
        }
    }

    #[test]
    fn a_rebuild_reattaches_first_then_builds_until_one_comes_up() {
        let budget = RebuildBudget::start();
        for mut l in loops() {
            l.reattaches = true;
            let got = rebuild_after_capture_loss(&mut l, Some(Box::new(())), &budget).unwrap();
            assert_eq!((got, &l.calls[..]), ("reattached", &["reattach"][..]));
        }
        for mut l in loops() {
            l.builds = [Err(anyhow::anyhow!("not up yet")), Ok("built")].into();
            let got = rebuild_after_capture_loss(&mut l, Some(Box::new(())), &budget).unwrap();
            assert_eq!(got, "built");
            assert_eq!(l.calls, ["reattach", "build first", "build"]);
        }
        for mut l in loops() {
            l.builds = [Ok("built")].into();
            rebuild_after_capture_loss(&mut l, None, &budget).unwrap();
            assert_eq!(l.calls, ["build first"], "no keepalive, no re-attach");
        }
    }

    /// A loop's watchdog, next tick and how often it reopened.
    struct Ticks {
        watchdog: EncoderWatchdog,
        next: std::time::Instant,
        reopens: u32,
    }

    /// Native follows at the session's interval, GameStream at the client's frame interval;
    /// both reopen only on a moved source and back off on a failed reopen until the reset
    /// budget is spent.
    #[test]
    fn both_loops_follow_a_moved_source() {
        use pf_frame::PixelFormat;
        let small = (PixelFormat::Bgra, 1280, 720);
        let large = (PixelFormat::Bgra, 1920, 1080);
        let mut ticks = Ticks {
            watchdog: EncoderWatchdog::new(),
            next: std::time::Instant::now(),
            reopens: 0,
        };
        fn retry(t: &mut Ticks) -> (&mut EncoderWatchdog, &mut std::time::Instant) {
            (&mut t.watchdog, &mut t.next)
        }
        for interval in [1.0 / 120.0, 1.0 / 60.0].map(std::time::Duration::from_secs_f64) {
            let ok = |t: &mut Ticks| {
                t.reopens += 1;
                Ok(())
            };
            let same = follow_source_mode(&mut ticks, small, small, interval, ok, retry).unwrap();
            assert!(matches!(same, SourceFollow::Unchanged));
            assert_eq!(ticks.reopens, 0);
            let moved = follow_source_mode(&mut ticks, small, large, interval, ok, retry).unwrap();
            assert!(matches!(moved, SourceFollow::Reopened(())));
            assert_eq!(ticks.reopens, 1);
            ticks.reopens = 0;

            let before = std::time::Instant::now();
            let fail = |_: &mut Ticks| -> Result<()> { anyhow::bail!("driver settling") };
            let held = follow_source_mode(&mut ticks, small, large, interval, fail, retry).unwrap();
            assert!(matches!(held, SourceFollow::BackedOff));
            assert!(ticks.next >= before + std::time::Duration::from_millis(100));
            for _ in 1..MAX_ENCODER_RESETS {
                ticks.watchdog.spend(interval);
            }
            let e = follow_source_mode(&mut ticks, small, large, interval, fail, retry)
                .err()
                .expect("the reset budget is spent");
            assert!(format!("{e:#}").contains("source's new mode"));
            ticks.watchdog.on_au();
        }
    }

    #[test]
    fn an_ending_session_stops_retrying() {
        let budget = RebuildBudget::start();
        for mut l in loops() {
            l.ending = true;
            l.builds = [Err(anyhow::anyhow!("not up yet"))].into();
            let e = rebuild_after_capture_loss(&mut l, None, &budget)
                .expect_err("an ending session gives up");
            assert!(format!("{e:#}").contains("within the rebuild budget"));
            assert_eq!(l.calls, ["build first"]);
        }
    }

    #[test]
    fn permanent_errors_short_circuit_retry() {
        assert!(is_permanent_build_error(
            "create virtual output: KWin virtual output failed: Could not find output"
        ));
        assert!(is_permanent_build_error(
            "create virtual output: KWin virtual output failed: Não foi possível encontrar saída"
        ));
        assert!(is_permanent_build_error(
            "unknown PUNKTFUNK_COMPOSITOR 'foo' (kwin|wlroots|mutter|gamescope)"
        ));
        assert!(is_permanent_build_error(
            "spawn gamescope (is it installed? `apt install gamescope`)"
        ));
        assert!(is_permanent_build_error("virtual displays require Linux"));
        assert!(is_permanent_build_error(
            "first frame: shared capture is taken in another format: no PipeWire frame within 10s"
        ));
        let taken = format!("capture virtual output: {}", pf_capture::CaptureTaken);
        assert!(is_permanent_build_error(&taken));
        assert!(is_permanent_build_error(
            "open capture: direct capture refused and the backend has no PipeWire node: no \
             ext_image_copy_capture_manager_v1"
        ));
        assert!(is_permanent_build_error(
            "create virtual output: umbriel has no output-destroy: it predates virtual outputs \
             (2026-09-28); update it"
        ));
        assert!(is_permanent_build_error(
            "create virtual output: mango 0.16.2 can't name a virtual output; update it to 0.17.1 \
             or newer"
        ));
        assert!(is_permanent_build_error(
            "create virtual output: mango runs nested (WL-1): its virtual outputs are windows, not \
             screens"
        ));
        assert!(is_permanent_build_error(
            "create virtual output: this Aqueous can't make a virtual output; update it to 1.8.0 \
             or newer"
        ));
        assert!(!is_permanent_build_error(
            "create virtual output: KWin created the virtual output disabled and refused to \
             stream it (stream_virtual_output failed: Não foi possível encontrar saída); enabled \
             it over output management (head Virtual-punktfunk-a1b2) — the retry picks up the \
             configuration KWin just persisted"
        ));
        assert!(!is_permanent_build_error(
            "first frame: no PipeWire frame within 10s (node 42): format negotiation never completed"
        ));
        assert!(!is_permanent_build_error(
            "create virtual output: timed out creating the KWin virtual output"
        ));
        assert!(is_permanent_build_error(
            "open video encoder: hevc on NVIDIA needs the direct-SDK NVENC backend, which this \
             build left out — build with --features punktfunk-host/nvenc"
        ));
        assert!(is_permanent_build_error(
            "create virtual output: no monitor named \"HDMI-A-3\" — this host has: HDMI-A-1"
        ));
        assert!(is_permanent_build_error(
            "create virtual output: umbriel parses neither request shape this host sends: update \
             the host"
        ));
        assert!(!is_permanent_build_error("open NVENC: device busy"));
    }

    /// Stock niri does not grow virtual outputs between attempts. Reads the real error's chain.
    #[cfg(target_os = "linux")]
    #[test]
    fn stock_niri_is_permanent() {
        let chain = format!(
            "{:#}",
            anyhow::Error::new(pf_vdisplay::NoVirtualOutputs).context("create virtual output")
        );
        assert!(is_permanent_build_error(&chain), "{chain}");
    }

    /// A box gets no Vulkan driver and no GPU reset between attempts. Reads the real chains.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_gpu_gamescope_cannot_open_is_permanent() {
        for e in [
            anyhow::Error::new(pf_vdisplay::NoVulkanDriver),
            anyhow::Error::new(pf_vdisplay::GpuNeedsReset),
        ] {
            let chain = format!("{:#}", e.context("create virtual output"));
            assert!(is_permanent_build_error(&chain), "{chain}");
        }
    }

    /// A Steam that is slow to close its game gets a second request, one that ignores both ends
    /// the build. Reads the error under the contexts it travels in.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_steam_that_wont_quit_is_asked_twice() {
        let e = anyhow::Error::new(pf_vdisplay::SteamStillRunning { pid: 7 })
            .context("create virtual output");
        assert!(!is_permanent_build_error(&format!("{e:#}")));
        assert_eq!([1, 2].map(|n| steam_wont_quit(&e, n)), [false, true]);
        assert!(!steam_wont_quit(&anyhow::anyhow!("first frame"), 2));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn driver_no_device_is_found_through_the_context_chain() {
        use pf_driver_proto::encode::{SET_ENCODE_NO_BACKEND, SET_ENCODE_NO_DEVICE};
        let open = |status, name: &str| {
            anyhow::Error::new(pf_capture::DriverEncodeOpenError {
                backends: [1, 0, 0, 0],
                status,
                error: 0x8007_000Eu32 as i32,
                name: name.into(),
            })
            .context("open video encoder")
        };
        assert!(is_driver_no_device(&open(SET_ENCODE_NO_DEVICE, "d3d11")));
        assert!(!is_driver_no_device(&open(SET_ENCODE_NO_BACKEND, "d3d11")));
        // A dark console display: Windows never assigned a swap-chain. No reload.
        assert!(!is_driver_no_device(&open(SET_ENCODE_NO_DEVICE, "noswap")));
    }
}
