//! Display + capture + encoder bring-up for one session: [`build_pipeline`] and its bounded
//! retry, the Welcome-time [`prepare_display`], and [`open_session_encoder`], which every
//! rebuild path (mode switch, capture loss, bitrate fallback) goes through.

use super::*;
#[cfg(target_os = "linux")]
use crate::capture::OutputLease;
use crate::native::bitrate::EncDerive;
use crate::native::geometry::{Geometry, Intent};

/// One built pipeline. `bitrate_kbps` is the rate the encoder actually opened at.
pub(in crate::native) struct Pipeline {
    pub(super) capturer: Box<dyn crate::capture::Capturer>,
    pub(super) enc: Box<dyn crate::encode::Encoder>,
    pub(super) frame: crate::capture::CapturedFrame,
    /// What the build delivers and its encoder takes of each captured picture.
    pub(super) geometry: Geometry,
    pub(super) node_id: u32,
    pub(super) display_gen: Option<u64>,
    pub(super) bitrate_kbps: u32,
    /// The output this capture attached to, for a capture-only rebuild. `None` where the
    /// capture cannot re-attach (a portal remote fd is spent on the first connect).
    #[cfg(target_os = "linux")]
    pub(super) lease: Option<OutputLease>,
}

/// Display + pipeline built on the prep thread while the Start round trip is in flight.
pub(in crate::native) struct PreparedDisplay {
    pub(super) vd: Box<dyn crate::vdisplay::VirtualDisplay>,
    pub(super) pipeline: Pipeline,
}

/// Prep thread: sender delivers [`SessionContext`]; drop un-received aborts into keep-alive.
pub(in crate::native) type PrepHandle = (
    std::sync::mpsc::SyncSender<SessionContext>,
    std::thread::JoinHandle<Result<()>>,
);

/// What every pipeline build of one session asks for. A rebuild moves a field or two: the
/// intent, the rate, the wire index its encoder continues at.
#[derive(Clone)]
pub(super) struct BuildRequest {
    /// What the handshake settled: the encode resolution capture and the encoder open on,
    /// whatever the Encoder row says now, the `PUNKTFUNK_PYROWAVE_MAX_MBPS` cap for a pin
    /// re-resolved at the delivered size, and the client's panel.
    pub(super) terms: Arc<super::super::handshake::SessionTerms>,
    /// The mode the display is asked for, and the picture its rate is priced at.
    pub(super) intent: Intent,
    /// The wire budget; the encoder opens at what `enc_of` derives from it.
    pub(super) bitrate_kbps: u32,
    /// This build holds a running rate inside a PyroWave pin's bounds. A further screen's is
    /// never Automatic, whatever the session's is.
    pub(super) bitrate_auto: bool,
    pub(super) bit_depth: u8,
    pub(super) enc_of: EncDerive,
    pub(super) plan: crate::session_plan::SessionPlan,
    /// The loop's `au_seq`: a driver encoder's wire index continues there.
    pub(super) wire_seq_base: u32,
    /// The session's screen this build shows, `0` the first ([`super::screens`]).
    pub(super) screen: u8,
    /// Whose screen the display is acquired for: the session's
    /// [`client_fp`](crate::vdisplay::SessionParams::client_fp).
    pub(super) who: Option<[u8; 32]>,
    /// The glass the client shows this screen on ([`crate::vdisplay::SessionParams::glass`]).
    pub(super) glass: crate::vdisplay::Glass,
}

/// The session a Welcome-time [`prepare_display`] builds for, as the handshake settled it.
pub(in crate::native) struct DisplayPrep {
    pub(in crate::native) terms: Arc<super::super::handshake::SessionTerms>,
    pub(in crate::native) client_identity: Option<[u8; 32]>,
    pub(in crate::native) enc_of: EncDerive,
}

/// A virtual-display session's plan on `compositor` as the handshake settled it: its codec,
/// depth, framing and tenure. Bring-up and the Welcome-time prep resolve here, so a prepared
/// pipeline is built from the plan its session runs.
pub(super) fn resolve_plan(
    terms: &super::super::handshake::SessionTerms,
    compositor: crate::vdisplay::Compositor,
    route: Option<&crate::vdisplay::GamescopeRoute>,
) -> crate::session_plan::SessionPlan {
    plan_for(
        terms,
        terms.codec,
        &terms.verdict,
        &terms.tenure,
        compositor,
        route,
    )
}

/// [`resolve_plan`] for a codec the session moved to, at the depth, HDR and chroma `v` settled
/// for it, on the display it holds as `tenure`: what the session runs now.
pub(super) fn plan_for(
    terms: &super::super::handshake::SessionTerms,
    codec: crate::encode::Codec,
    v: &super::super::handshake::Verdict,
    tenure: &crate::native::geometry::Tenure,
    compositor: crate::vdisplay::Compositor,
    route: Option<&crate::vdisplay::GamescopeRoute>,
) -> crate::session_plan::SessionPlan {
    let blend = crate::session_plan::cursor_blend_for(
        terms.cursor_forward,
        compositor,
        codec,
        v.bit_depth,
        v.hdr,
        route,
        &terms.encoder,
    );
    let mut plan = plan_off_display(terms, codec, v, tenure, blend);
    // After resolve: a self-painting gamescope node would otherwise get a second XFixes pointer.
    plan.gamescope_cursor =
        crate::session_plan::gamescope_cursor_for(compositor.pointer().has_own_seat(), route);
    plan.sdr10_native = crate::session_plan::sdr10_native_for(&plan, compositor, route);
    if tenure.join_live() {
        plan.sharing_live_display()
    } else {
        plan
    }
}

/// What [`plan_for`] settles before it asks the display: the encoder, the format, the slices and
/// the PyroWave terms, with `cursor_blend` as given. A VR session, which has no display, runs it.
pub(super) fn plan_off_display(
    terms: &super::super::handshake::SessionTerms,
    codec: crate::encode::Codec,
    v: &super::super::handshake::Verdict,
    tenure: &crate::native::geometry::Tenure,
    cursor_blend: bool,
) -> crate::session_plan::SessionPlan {
    let mut plan = crate::session_plan::SessionPlan::resolve(
        &terms.encoder,
        v.bit_depth,
        v.hdr,
        v.chroma,
        codec,
        cursor_blend,
        terms.cursor_forward,
        terms.slices,
    )
    .mirroring(tenure.mirrors());
    plan.studio_asked = terms.studio_asked;
    plan.pyrowave_bpp = terms.pyrowave_bpp;
    if codec == crate::encode::Codec::PyroWave {
        plan.wire_chunk = Some(terms.shard_payload);
    }
    plan
}

/// Build display + pipeline at Welcome time, with the plan and display request bring-up would
/// use. Windows-only by policy (`handshake.rs` never spawns it elsewhere), not by construction.
pub(in crate::native) fn prepare_display(
    prep: DisplayPrep,
    quit: &Arc<AtomicBool>,
    stop: &Arc<AtomicBool>,
    trace: &crate::bringup::Trace,
) -> Result<PreparedDisplay> {
    let DisplayPrep {
        terms,
        client_identity,
        enc_of,
    } = prep;
    let compositor = terms
        .compositor
        .expect("a display prep is spawned only for a resolved compositor");
    let plan = resolve_plan(&terms, compositor, None);
    let (_, metadata_composite) = super::cursor::composite_plan(
        &plan,
        terms.cursor_forward,
        !compositor.pointer().carries_metadata(),
    );
    let mut vd = crate::vdisplay::open_for(compositor, client_identity, terms.wanted.clone())?;
    let params = crate::vdisplay::SessionParams {
        screen: terms.wanted.clone(),
        topology: terms.topology,
        client_fp: client_identity,
        screen_of: None,
        client_hdr: terms.client_hdr(),
        display_mm: terms.display_mm,
        monitor_mm: terms.monitor_mm,
        hdr: terms.verdict.hdr,
        hw_cursor: terms.cursor_forward || metadata_composite,
        join_live: terms.tenure.join_live(),
        quit: quit.clone(),
        // Only Linux nests a launch in `create`, and Linux never preps.
        launch: None,
        route: None,
        isolation: None,
        start_report: None,
    };
    params.apply(&mut *vd);
    let mode = terms.intent.mode();
    let _idd_setup_guard = crate::windows::idd::setup_guard(
        plan.capture,
        client_identity,
        (mode.width, mode.height),
        stop,
    )?;
    let req = BuildRequest {
        intent: terms.intent,
        bitrate_kbps: terms.bitrate_kbps,
        // The build may re-resolve if the source delivers a different size.
        bitrate_auto: terms.bitrate_auto(),
        bit_depth: terms.verdict.bit_depth,
        enc_of,
        plan,
        wire_seq_base: 0,
        screen: 0,
        who: params.client_fp,
        glass: params.glass(),
        terms,
    };
    let pipeline = build_pipeline_with_retry(&mut vd, &req, quit, stop, None, 1..=8, Some(trace))?;
    Ok(PreparedDisplay { vd, pipeline })
}

/// Run [`prepare_display`] on the thread that becomes the stream thread once Start delivers its
/// [`SessionContext`]. A dropped sender (handshake abort, a data plane that failed to bind) drops what was built,
/// which hands the monitor to keep-alive like a normal session end. `scope_done` is the
/// session scope's [`prep_done`](crate::native::scope::SessionScope::prep_done): the thread
/// sends on it once the stream takes it over and holds it to its last statement, so the
/// session's teardown waits for a prep it never took over. `None` when the thread does not
/// spawn: bring-up then builds inline. Compiled on every host; only Windows calls it.
pub(in crate::native) fn spawn_display_prep(
    prep: DisplayPrep,
    quit: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    trace: Arc<crate::bringup::Trace>,
    scope_done: std::sync::mpsc::SyncSender<()>,
) -> Option<PrepHandle> {
    let (ctx_tx, ctx_rx) = std::sync::mpsc::sync_channel::<SessionContext>(1);
    std::thread::Builder::new()
        .name("punktfunk1-stream".into())
        .spawn(move || -> Result<()> {
            // Declared first, so it drops last: after the display this thread built.
            let scope_done = scope_done;
            let done = AtomicBool::new(false);
            std::thread::scope(|s| {
                // Start lands while the display builds: its plane serves the client's ramp
                // meanwhile. A failed spawn drops `ctx_rx`, and the caller builds inline.
                let (done, scope_done) = (&done, &scope_done);
                let ramp = std::thread::Builder::new()
                    .name("punktfunk-ramp".into())
                    .spawn_scoped(s, move || {
                        let mut ctx = ctx_rx.recv().ok()?;
                        let _ = scope_done.try_send(());
                        super::ramp::serve_while_prepping(&mut ctx.common, done);
                        Some(ctx)
                    })?;
                let prepared = prepare_display(prep, &quit, &stop, &trace);
                done.store(true, Ordering::SeqCst);
                let ctx = ramp
                    .join()
                    .map_err(|_| anyhow::anyhow!("the bring-up ramp thread panicked"))?;
                match ctx {
                    Some(ctx) => virtual_stream(ctx, Some(prepared?)),
                    None => Ok(()),
                }
            })
        })
        .map(|handle| (ctx_tx, handle))
        .map_err(|e| {
            tracing::warn!(error = %e,
                "display-prep thread spawn failed — falling back to inline bring-up")
        })
        .ok()
}

/// A first attempt's first-frame budget, or the display's own
/// [`first_frame_wait`](crate::vdisplay::VirtualDisplay::first_frame_wait) when longer. Later
/// attempts wait the capturer's own default.
const FIRST_ATTEMPT_FRAME_BUDGET: std::time::Duration = std::time::Duration::from_millis(2500);

/// Retry transient first-frame races. Permanent errors short-circuit, except a driver with no
/// render device, which gets one adapter reload first ([`cycled_driver_for`]). Each failed
/// attempt drops its capturer so the next create is clean. `supersedes` is the lease this
/// build replaces (create-before-drop): without it the registry counts the old lease as a live
/// sibling and the new display extends the group instead of heading it. `attempts` are the
/// attempt numbers to run: attempt 1 takes [`FIRST_ATTEMPT_FRAME_BUDGET`], every other the
/// capturer's default. A try that fails while the display's app is still starting
/// ([`first_frame_wait`](crate::vdisplay::VirtualDisplay::first_frame_wait)) costs no attempt.
/// Every try after the first checks `stop` before it starts. On Linux a build that fails for
/// good on a GPU with no encoder says so, for the client to read.
pub(super) fn build_pipeline_with_retry(
    vd: &mut Box<dyn crate::vdisplay::VirtualDisplay>,
    req: &BuildRequest,
    quit: &Arc<AtomicBool>,
    stop: &Arc<AtomicBool>,
    supersedes: Option<u64>,
    attempts: std::ops::RangeInclusive<u32>,
    trace: Option<&crate::bringup::Trace>,
) -> Result<Pipeline> {
    // IDD-push: hold one lease across attempts so a failed capturer drop does not Lingering-preempt.
    let _retry_hold = if matches!(
        req.plan.capture,
        crate::session_plan::CaptureBackend::IddPush
    ) {
        Some(
            crate::vdisplay::registry::acquire(
                vd,
                display_mode_for(req.intent.mode(), vd.kind()),
                req.who,
                req.glass,
                quit.clone(),
                None,
            )
            .context("acquire virtual output for the session (retry-hold lease)")?,
        )
    } else {
        None
    };
    let mut backoff = std::time::Duration::from_millis(500);
    let (first, last) = (*attempts.start(), *attempts.end());
    let mut attempt = first;
    for tries in 1u32.. {
        if (attempt > 1 || tries > 1) && stop.load(Ordering::SeqCst) {
            anyhow::bail!(
                "session ended (client disconnected) during pipeline build — aborting retries \
                 after {} tries",
                first + tries - 2
            );
        }
        let first_frame_budget = (attempt == 1).then_some(FIRST_ATTEMPT_FRAME_BUDGET);
        match build_pipeline(vd, req, quit, supersedes, first_frame_budget, trace) {
            Ok(pipe) => {
                if tries > 1 {
                    tracing::info!(attempt, tries, "pipeline up after retry");
                }
                return Ok(pipe);
            }
            Err(e) => {
                let chain = format!("{e:#}");
                let permanent = is_permanent_build_error(&chain) && !cycled_driver_for(&e);
                // A display whose app still starts is blank for that reason, not for a fault.
                let starting = !permanent && vd.first_frame_wait().is_some();
                if permanent || (attempt == last && !starting) {
                    let why = if permanent {
                        "permanent"
                    } else {
                        "out of retries"
                    };
                    #[cfg(target_os = "linux")]
                    let e = crate::session_gpu::name_missing_encoder(
                        &req.terms.encoder,
                        req.plan.codec,
                        e,
                    );
                    return Err(e).with_context(|| {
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
                backoff = (backoff * 2).min(std::time::Duration::from_secs(2));
            }
        }
    }
    unreachable!("the final attempt returns inside the loop")
}

/// A driver that cannot create its render device fails every open until the adapter reloads
/// into a fresh WUDFHost, so that failure earns one reload and a retry. At most once a minute
/// host-wide: the rebuild loop calls this once per build.
#[cfg(target_os = "windows")]
fn cycled_driver_for(e: &anyhow::Error) -> bool {
    const COOLDOWN: std::time::Duration = std::time::Duration::from_secs(60);
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    if !is_driver_no_device(e) {
        return false;
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
        if last.is_some_and(|t| t.elapsed() < COOLDOWN) {
            return false;
        }
        *last = Some(std::time::Instant::now());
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
pub(super) fn is_permanent_build_error(chain: &str) -> bool {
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
        // The screen's one stream stays in the other session's format while that one lives.
        "shared capture is taken",
    ];
    let lower = chain.to_ascii_lowercase();
    PERMANENT.iter().any(|p| lower.contains(p))
}

/// Session mode with refresh × the display multiple ([`HostConfig::vdisplay_hz_mult_for`]) for
/// a display of `kind`. Wire rate is still [`stream_mhz`]. DWM composes on the display's own
/// fixed tick, which the automatic multiple is for; KWin's unpaced cast records each commit, so
/// it gets none. A display of its own that is the game's one output (gamescope) paints on the
/// game's commit, so a multiple would only raise its frame limit: none there, set or not. A
/// mirror of that head takes one.
///
/// [`HostConfig::vdisplay_hz_mult_for`]: pf_host_config::HostConfig::vdisplay_hz_mult_for
pub(super) fn display_mode_for(
    session: punktfunk_core::Mode,
    kind: pf_vdisplay::DisplayKind,
) -> punktfunk_core::Mode {
    let mult = if matches!(kind, pf_vdisplay::DisplayKind::Own(c) if c.output().is_the_game()) {
        1
    } else {
        pf_host_config::config().vdisplay_hz_mult_for(session.refresh_hz, cfg!(windows))
    };
    let fractional = kind.runs_fractional_rates();
    // A backend that takes the fraction runs the multiple of the exact rate, 119.88 Hz under
    // a 59.94 Hz session. The others keep whole hertz, so their modes compare as they did.
    let mhz = if fractional {
        session.millihz()
    } else {
        session.refresh_hz.saturating_mul(1000)
    };
    session.at_millihz(mhz.saturating_mul(mult).min(0xffff * 1000))
}

/// What a display runs, as its backend reports it: whole hertz, and the exact rate in
/// millihertz. With no read-back, a display at the whole rate it was `asked` for runs the
/// mode asked, fraction and all.
pub(super) fn display_rate(
    vout: &crate::vdisplay::VirtualOutput,
    asked: punktfunk_core::Mode,
) -> (u32, u32) {
    let hz = vout
        .preferred_mode
        .map(|(_, _, hz)| hz)
        .filter(|&hz| hz > 0)
        .unwrap_or(asked.refresh_hz);
    let mhz = match vout.refresh_mhz {
        Some(mhz) if mhz > 0 => mhz,
        _ if hz == asked.refresh_hz => asked.millihz(),
        _ => hz.saturating_mul(1000),
    };
    (hz, mhz)
}

/// The rate a session streams at over a display that runs `display_mhz`, in millihertz.
///
/// A display at the session's whole rate, or at a multiple of it, sets the cadence: the
/// stream runs at the display's own rate over that multiple, 59.94 Hz off a 119.88 Hz
/// display and 60 off a 120 Hz one whatever fraction the session asked. Any other display
/// is paced at the lower of the two rates. Overdrive is display-only.
pub(in crate::native) fn stream_mhz(session: punktfunk_core::Mode, display_mhz: u32) -> u32 {
    let nominal = session.refresh_hz.max(1).saturating_mul(1000);
    let k = (display_mhz.saturating_add(nominal / 2) / nominal).max(1);
    let per = display_mhz.saturating_add(k / 2) / k;
    if per.saturating_add(500) / 1000 == session.refresh_hz {
        per
    } else {
        display_mhz.min(session.millihz()).max(1000)
    }
}

/// Whole hertz of a rate in millihertz, for the encoder and the capture offer.
pub(in crate::native) fn whole_hz(mhz: u32) -> u32 {
    (mhz.saturating_add(500) / 1000).max(1)
}

/// One frame at `mhz`.
pub(in crate::native) fn frame_interval(mhz: u32) -> std::time::Duration {
    std::time::Duration::from_nanos(punktfunk_core::config::millihz_period_ns(mhz))
}

/// Log a display that runs below the rate the session asked. A mirrored head
/// ([`DisplayOwnership::External`]) was asked for none and runs at its own: that is a fact
/// about the head, not a compositor refusing a request.
fn report_achieved_hz(
    ownership: crate::vdisplay::DisplayOwnership,
    display_hz: u32,
    achieved_hz: u32,
    session_hz: u32,
) {
    if achieved_hz < session_hz {
        if ownership == crate::vdisplay::DisplayOwnership::External {
            tracing::info!(
                head = achieved_hz,
                session = session_hz,
                "the mirrored head runs below the session rate — encoding at the head's rate"
            );
        } else {
            tracing::warn!(
                requested = display_hz,
                achieved = achieved_hz,
                session = session_hz,
                "compositor did not honor the requested refresh — encoding at the achieved rate"
            );
        }
    } else if achieved_hz < display_hz {
        tracing::info!(
            requested = display_hz,
            achieved = achieved_hz,
            session = session_hz,
            "compositor did not honor the multiplied display refresh — the session rate is unaffected"
        );
    }
}

/// Open the session's encoder for `frame` on `encoder`, the session's resolution, framed as the
/// intent's `framing` says (`session_plan::open_encoder_fitted`), with the plan's chunking, slice
/// ceiling and the capturer's ring depth applied, and return the framing it encodes.
/// `bitrate_bps` prices each framing it opens; depth and HDR are what the source composes now
/// (`session_plan::live_depth`). A remote-encoder source gets the driver's or worker's encoder
/// instead, framed only for a view on the driver, its wire-index domain continuing at
/// `wire_seq_base` (the loop's `au_seq`). Both stream loops open here: GameStream's plan carries
/// the client's own slice count.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_session_encoder(
    encoder: &crate::encode::Resolved,
    plan: &crate::session_plan::SessionPlan,
    capturer: &dyn crate::capture::Capturer,
    frame: &crate::capture::CapturedFrame,
    framing: Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))>,
    hz: u32,
    bitrate_bps: impl Fn(&punktfunk_core::video_fit::Reframe) -> u64,
    bit_depth: u8,
    client_hdr: Option<pf_frame::HdrMeta>,
    wire_seq_base: u32,
) -> Result<(
    Box<dyn crate::encode::Encoder>,
    punktfunk_core::video_fit::Reframe,
)> {
    open_session_encoder_with(
        encoder,
        plan,
        capturer,
        frame,
        framing,
        hz,
        bitrate_bps,
        bit_depth,
        client_hdr,
        wire_seq_base,
        crate::encode::open_video,
    )
}

/// [`open_session_encoder`] through `open_video`, which a test replaces. The encoder runs where
/// `capturer` says ([`SessionPlan::captured_by`](crate::session_plan::SessionPlan::captured_by)),
/// whatever the plan predicted before the display opened.
#[allow(clippy::too_many_arguments)]
pub(super) fn open_session_encoder_with(
    encoder: &crate::encode::Resolved,
    plan: &crate::session_plan::SessionPlan,
    capturer: &dyn crate::capture::Capturer,
    frame: &crate::capture::CapturedFrame,
    framing: Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))>,
    hz: u32,
    bitrate_bps: impl Fn(&punktfunk_core::video_fit::Reframe) -> u64,
    bit_depth: u8,
    client_hdr: Option<pf_frame::HdrMeta>,
    wire_seq_base: u32,
    mut open_video: impl FnMut(
        &crate::encode::Resolved,
        crate::encode::OpenParams,
    ) -> Result<Box<dyn crate::encode::Encoder>>,
) -> Result<(
    Box<dyn crate::encode::Encoder>,
    punktfunk_core::video_fit::Reframe,
)> {
    let plan = &plan.captured_by(capturer);
    let captured = (frame.width, frame.height);
    if plan.capture.encodes_remotely() {
        // Only the display driver frames on the far side, and only a view: a mirrored head and a
        // capture worker's joiner encode at their own size.
        let driver = plan.capture == crate::session_plan::CaptureBackend::IddPush;
        return crate::session_plan::open_encoder_fitted(
            captured,
            framing.filter(|_| driver && !plan.mirrored),
            |framing| {
                crate::windows::idd::open_driver_encoder(
                    plan,
                    capturer,
                    framing,
                    hz,
                    bitrate_bps(&framing),
                    bit_depth,
                    client_hdr,
                    wire_seq_base,
                )
            },
        );
    }
    let (hdr, bit_depth) =
        crate::session_plan::live_depth(plan.hdr, capturer.colour().hdr_meta.is_some(), bit_depth);
    let (mut enc, framed) =
        crate::session_plan::open_encoder_fitted(captured, framing, |framing| {
            let (width, height) = framing.out;
            open_video(
                encoder,
                crate::encode::OpenParams {
                    codec: plan.codec,
                    format: frame.format,
                    width,
                    height,
                    fps: hz,
                    bitrate_bps: bitrate_bps(&framing),
                    cuda: frame.is_cuda(),
                    bit_depth,
                    hdr,
                    chroma: plan.chroma,
                    cursor_blend: plan.cursor_blend,
                    slices: plan.slices,
                    full_range: plan.full_range(hdr, bit_depth),
                },
            )
        })?;
    if let Some(c) = plan.wire_chunk {
        enc.set_wire_chunking(c);
    }
    // The host submits one frame in flight; an NVENC never told so pipelines two.
    enc.set_input_ring_depth(1);
    Ok((enc, framed))
}

/// Acquire a display at `req`'s mode and attach capture and an encoder to it. On Linux the
/// capture's fused-convert probe starts beside the acquire (`prewarm_fused_convert`).
pub(super) fn build_pipeline(
    vd: &mut Box<dyn crate::vdisplay::VirtualDisplay>,
    req: &BuildRequest,
    quit: &Arc<AtomicBool>,
    supersedes: Option<u64>,
    first_frame_budget: Option<std::time::Duration>,
    trace: Option<&crate::bringup::Trace>,
) -> Result<Pipeline> {
    let display_mode = display_mode_for(req.intent.mode(), vd.kind());
    #[cfg(target_os = "linux")]
    crate::capture::prewarm_fused_convert(&req.terms.encoder);
    let vout = crate::vdisplay::registry::acquire(
        vd,
        display_mode,
        req.who,
        req.glass,
        quit.clone(),
        supersedes,
    )
    .context("create virtual output")?;
    if let Some(t) = trace {
        t.mark("display_acquired");
    }
    attach_pipeline(vd, vout, req, display_mode, first_frame_budget, trace)
}

/// A capture-only rebuild: the output the session already holds, a new capture and encoder
/// on it. `keepalive` is what the old capturer handed back; it moves into the new one, or
/// drops with the error and releases the output like any failed build.
#[cfg(target_os = "linux")]
pub(super) fn reattach_pipeline(
    vd: &mut Box<dyn crate::vdisplay::VirtualDisplay>,
    lease: OutputLease,
    keepalive: Box<dyn Send>,
    req: &BuildRequest,
) -> Result<Pipeline> {
    let display_mode = display_mode_for(req.intent.mode(), vd.kind());
    attach_pipeline(
        vd,
        lease.into_output(keepalive),
        req,
        display_mode,
        Some(FIRST_ATTEMPT_FRAME_BUDGET),
        None,
    )
}

/// Capture + encoder on an acquired output. Consumes `vout`: the capturer owns its keepalive.
/// The capture asks what `req`'s plan names, on `vd`'s kind of display, at the display's rate.
/// `first_frame_budget` is a provisional wait, at least the display's own `first_frame_wait`;
/// `None` waits the capturer's default.
fn attach_pipeline(
    vd: &mut Box<dyn crate::vdisplay::VirtualDisplay>,
    vout: crate::vdisplay::VirtualOutput,
    req: &BuildRequest,
    display_mode: punktfunk_core::Mode,
    first_frame_budget: Option<std::time::Duration>,
    trace: Option<&crate::bringup::Trace>,
) -> Result<Pipeline> {
    let BuildRequest {
        ref terms,
        intent,
        bitrate_kbps,
        bitrate_auto,
        bit_depth,
        enc_of,
        plan,
        wire_seq_base,
        screen,
        who: _,
        glass: _,
    } = *req;
    let (encoder, pyrowave_max_kbps, client_hdr) =
        (&terms.encoder, terms.pyrowave_max_kbps, terms.client_hdr());
    let mode = intent.mode();
    #[cfg(target_os = "linux")]
    let reused_gen = vout.reused_gen;
    #[cfg(target_os = "linux")]
    let lease = OutputLease::of(&vout);
    let pool_gen = vout.pool_gen;
    let node_id = vout.node_id;
    let rate = display_rate(&vout, display_mode);
    report_achieved_hz(
        vout.ownership,
        display_mode.refresh_hz,
        rate.0,
        mode.refresh_hz,
    );
    let built = Geometry::built(intent, rate);
    let stream = built.delivered();
    if stream.millihz() % 1000 != 0 || mode.millihz() % 1000 != 0 {
        tracing::info!(
            session_mhz = mode.millihz(),
            display_mhz = rate.1,
            stream_mhz = stream.millihz(),
            "session rate with a fraction"
        );
    }
    let request = crate::capture::VirtualCaptureRequest::for_session(
        &plan,
        encoder,
        vd.kind(),
        built.hz(),
        screen,
        intent.framing(),
    );
    let mut capturer =
        crate::capture::capture_virtual_output(vout, request).context("capture virtual output")?;
    if let Some(t) = trace {
        t.mark("capture_attached");
    }
    if let Some(feed) = capturer.feed() {
        feed.set_active(true);
    }
    // A display still starting its app gets the rest of that start, still provisional.
    let first = capturer.next_frame(match first_frame_budget {
        Some(b) => {
            pf_capture::FirstFrame::Provisional(vd.first_frame_wait().map_or(b, |w| w.max(b)))
        }
        None => pf_capture::FirstFrame::Default,
    });
    let frame = match first.context("first frame") {
        Ok(f) => f,
        Err(e) => {
            #[cfg(target_os = "linux")]
            if let Some(g) = reused_gen {
                crate::vdisplay::registry::mark_failed(g);
            }
            return Err(e);
        }
    };
    if let Some(t) = trace {
        t.mark("first_frame");
    }
    let price = |g: &Geometry| g.rate_kbps(bitrate_kbps, bitrate_auto, &plan, pyrowave_max_kbps);
    let (enc, reframe) = open_session_encoder(
        encoder,
        &plan,
        &*capturer,
        &frame,
        intent.framing(),
        built.hz(),
        |f| enc_of.enc_kbps(price(&built.reframed(intent, *f))) as u64 * 1000,
        bit_depth,
        client_hdr,
        wire_seq_base,
    )
    .context("open video encoder")?;
    let geometry = built.reframed(intent, reframe);
    let re = price(&geometry);
    if re != bitrate_kbps {
        let (priced, encoded) = (intent.picture().mode(), geometry.encoded());
        tracing::info!(
            priced = %format!("{}x{}", priced.width, priced.height),
            encoded = %format!("{}x{}", encoded.0, encoded.1),
            from_kbps = bitrate_kbps,
            to_kbps = re,
            "PyroWave rate re-pinned for the size the encoder opened at"
        );
    }
    let bitrate_kbps = re;
    if let Some(t) = trace {
        t.mark("encoder_open");
    }
    let opened_444 = enc.caps().chroma_444;
    if opened_444 != plan.chroma.is_444() {
        tracing::warn!(
            negotiated_444 = plan.chroma.is_444(),
            opened_444,
            "encoder chroma disagrees with the negotiated Welcome — the client was told the other value"
        );
    }
    Ok(Pipeline {
        capturer,
        enc,
        frame,
        geometry,
        node_id,
        display_gen: pool_gen,
        bitrate_kbps,
        #[cfg(target_os = "linux")]
        lease,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Capturer;
    use crate::native::bitrate::pyrowave_mode_kbps;
    use pf_vdisplay::{Compositor, DisplayKind};

    /// The stream runs at the display's own cadence where the display runs the session's
    /// whole rate or a multiple, and is told so: a display that stayed at 60 Hz under a
    /// 59.94 Hz ask delivers 60, and a head at 59.951 Hz delivers that to a 60 Hz ask.
    #[test]
    fn the_stream_takes_the_displays_exact_rate() {
        let mode = |mhz| punktfunk_core::Mode::exact(1920, 1080, mhz);
        for (session, display, stream) in [
            (59_940, 59_940, 59_940),
            (59_940, 60_000, 60_000),
            (60_000, 59_951, 59_951),
            (59_940, 119_880, 59_940),
            (59_940, 120_000, 60_000),
            (60_000, 120_000, 60_000),
            (57_500, 57_500, 57_500),
            (143_856, 143_856, 143_856),
            (30_000, 59_940, 29_970),
            // No whole multiple: the lower of the two.
            (60_000, 143_856, 60_000),
            (120_000, 60_000, 60_000),
            (120_000, 59_940, 59_940),
            (60_000, 90_000, 60_000),
            (60_000, 0, 1_000),
        ] {
            assert_eq!(
                stream_mhz(mode(session), display),
                stream,
                "{session} over {display}"
            );
        }
    }

    /// A backend's read-back is the display's rate; without one the display runs the mode
    /// asked when it reports that mode's whole hertz.
    #[test]
    fn a_display_without_a_read_back_runs_the_mode_asked() {
        let asked = punktfunk_core::Mode::exact(1920, 1080, 59_940);
        let mut out =
            crate::vdisplay::VirtualOutput::owned(0, Some((1920, 1080, 60)), Box::new(()));
        assert_eq!(display_rate(&out, asked), (60, 59_940));
        out.refresh_mhz = Some(60_000);
        assert_eq!(display_rate(&out, asked), (60, 60_000));
        out.refresh_mhz = None;
        out.preferred_mode = Some((1920, 1080, 30));
        assert_eq!(display_rate(&out, asked), (30, 30_000));
        out.preferred_mode = None;
        assert_eq!(display_rate(&out, asked), (60, 59_940));
    }

    /// Encodes nothing.
    struct NullEnc;

    impl crate::encode::Encoder for NullEnc {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn plan(
        chroma: crate::encode::ChromaFormat,
        hdr: bool,
        slices: u32,
    ) -> crate::session_plan::SessionPlan {
        crate::session_plan::SessionPlan {
            capture: crate::session_plan::CaptureBackend::Portal,
            topology: crate::session_plan::SessionTopology::SingleProcess,
            encoder: crate::session_plan::EncoderBackend::Software,
            bit_depth: if hdr { 10 } else { 8 },
            hdr,
            chroma,
            codec: crate::encode::Codec::H265,
            wire_chunk: None,
            pyrowave_bpp: 0.0,
            cursor_blend: true,
            cursor_forward: false,
            gamescope_cursor: false,
            sdr10_native: false,
            slices,
            mirrored: false,
            rgb_full_range: crate::encode::RgbFullRange::BOTH,
            studio_asked: crate::session_plan::StudioAsk::default(),
        }
    }

    /// Native opens a 4:4:4 HDR session at its own depth and a rate per encoded size;
    /// GameStream a 4:2:0 one at the client's slice count, the frame's depth and one rate.
    /// Over a source gone SDR the HDR session opens 8-bit SDR.
    #[test]
    fn both_loops_open_the_encoder_their_plan_names() {
        let frame = crate::capture::SyntheticCapturer::new(64, 32, 60)
            .next_frame(pf_capture::FirstFrame::Default)
            .expect("a synthetic frame");
        // A source lit HDR.
        let cap = pf_capture::FakeCapturer {
            colour: pf_capture::ColourFacts {
                hdr_meta: Some(pf_frame::hdr::generic_hdr10()),
                sdr_fp16: false,
            },
            ..Default::default()
        };
        let want = |plan: &crate::session_plan::SessionPlan, hz, bitrate_bps, bit_depth| {
            crate::encode::OpenParams {
                codec: plan.codec,
                format: frame.format,
                width: 64,
                height: 32,
                fps: hz,
                bitrate_bps,
                cuda: false,
                bit_depth,
                hdr: plan.hdr,
                chroma: plan.chroma,
                cursor_blend: true,
                slices: plan.slices,
                full_range: plan.full_range(plan.hdr, bit_depth),
            }
        };
        let encoder = crate::encode::resolve();
        let open = |plan: &crate::session_plan::SessionPlan,
                    hz,
                    bitrate_bps: fn(&punktfunk_core::video_fit::Reframe) -> u64,
                    bit_depth| {
            let mut asked = Vec::new();
            let (_, reframe) = open_session_encoder_with(
                &encoder,
                plan,
                &cap,
                &frame,
                None,
                hz,
                bitrate_bps,
                bit_depth,
                None,
                1,
                |_, v| {
                    asked.push(v);
                    Ok(Box::new(NullEnc))
                },
            )
            .expect("an encoder");
            assert!(reframe.is_full());
            asked
        };
        let native = plan(
            crate::encode::ChromaFormat::Yuv444,
            true,
            crate::session_plan::DEFAULT_SLICES,
        );
        let asked = open(&native, 120, |f| u64::from(f.out.0 * f.out.1), 10);
        assert_eq!(asked, [want(&native, 120, 64 * 32, 10)]);
        let gamestream = plan(crate::encode::ChromaFormat::Yuv420, false, 4);
        let asked = open(&gamestream, 60, |_| 16_287_878, 8);
        assert_eq!(asked, [want(&gamestream, 60, 16_287_878, 8)]);

        let sdr = crate::capture::SyntheticCapturer::new(64, 32, 60);
        let (_, _) = open_session_encoder_with(
            &encoder,
            &native,
            &sdr,
            &frame,
            None,
            120,
            |f| u64::from(f.out.0 * f.out.1),
            10,
            None,
            1,
            |_, v| {
                assert_eq!((v.hdr, v.bit_depth), (false, 8), "an SDR source");
                Ok(Box::new(NullEnc))
            },
        )
        .expect("an encoder");
    }

    /// An HEVC session at 1080p60 on this host's encode resolution.
    fn terms() -> crate::native::handshake::SessionTerms {
        use crate::native::handshake::tests::{hello_at, terms_for};
        terms_for(hello_at(mode(1920, 1080, 60)), crate::encode::resolve())
    }

    /// A session framed for its view captures its own display; only a joiner shares the
    /// owner's capture.
    #[test]
    fn a_viewed_session_is_framed_and_is_no_joiner() {
        use crate::native::geometry::Tenure;
        use crate::session_plan::CaptureBackend;
        let view = Some((punktfunk_core::video_fit::VideoFit::Fit, (1366, 768)));
        let terms = terms();
        let plan = |tenure: Tenure| {
            plan_for(
                &terms,
                terms.codec,
                &terms.verdict,
                &tenure,
                crate::vdisplay::Compositor::Kwin,
                None,
            )
        };
        let own = plan(Tenure::of(None, false));
        assert_eq!(own.capture, CaptureBackend::resolve(false));
        if cfg!(target_os = "windows") {
            let joiner = Tenure::of(view, false);
            assert_eq!(plan(joiner).capture, CaptureBackend::Wgc);
        }
    }

    /// A capture whose encoder runs at its site. It delivers no frame and opens no encoder.
    struct RemoteAt(pf_capture::EncoderSite);

    impl Capturer for RemoteAt {
        fn next_frame(
            &mut self,
            _: pf_capture::FirstFrame,
        ) -> Result<crate::capture::CapturedFrame> {
            anyhow::bail!("no frames")
        }
        fn remote_encoder(&self) -> Option<&dyn pf_capture::RemoteEncoder> {
            Some(self)
        }
    }

    impl pf_capture::RemoteEncoder for RemoteAt {
        fn site(&self) -> pf_capture::EncoderSite {
            self.0
        }
        fn open(
            &self,
            _: &pf_capture::DriverEncodeParams,
        ) -> Result<Box<dyn crate::encode::Encoder>> {
            anyhow::bail!("no encoder")
        }
    }

    /// A joiner whose display open found nothing to join captures a display of its own: its
    /// plan follows the capture that opened, not the join it was admitted to.
    #[test]
    fn a_joiner_plan_follows_the_capture_that_opened() {
        use crate::session_plan::{CaptureBackend, SessionTopology};
        use pf_capture::EncoderSite;
        let terms = terms();
        let joined = Some((Default::default(), (1920, 1080)));
        let joiner = plan_for(
            &terms,
            terms.codec,
            &terms.verdict,
            &crate::native::geometry::Tenure::of(joined, false),
            crate::vdisplay::Compositor::Kwin,
            None,
        );
        let missed = joiner.captured_by(&RemoteAt(EncoderSite::Driver));
        assert_eq!(missed.capture, CaptureBackend::IddPush);
        assert_eq!(missed.topology, SessionTopology::SingleProcess);
        let joined = missed.captured_by(&RemoteAt(EncoderSite::Worker));
        assert_eq!(joined.capture, CaptureBackend::Wgc);
        assert_eq!(joined.topology, SessionTopology::CaptureWorker);
        let local = crate::capture::SyntheticCapturer::new(64, 32, 60);
        assert_eq!(joiner.captured_by(&local).capture, joiner.capture);
    }

    /// A view the backend could not frame encodes the mode: PyroWave re-pins for those pixels,
    /// and an H.265 rate the ABR moved stands.
    #[test]
    fn a_rate_follows_the_pixels_only_for_pyrowave() {
        let mode = punktfunk_core::Mode {
            width: 2048,
            height: 1152,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        use crate::native::geometry::{tests::whole, Picture};
        let mut p = plan(crate::encode::ChromaFormat::Yuv420, false, 1);
        let intent = crate::native::geometry::tests::asked(mode, Some((1366, 768)));
        let fell_back = whole(intent, (mode.width, mode.height));
        assert_eq!(fell_back.rate_kbps(37_000, true, &p, None), 37_000);
        p.codec = crate::encode::Codec::PyroWave;
        p.pyrowave_bpp = 4.0;
        let at_view = pyrowave_mode_kbps(None, &intent.picture(), &p, None);
        let framed = fell_back.reframed(
            intent,
            punktfunk_core::video_fit::Reframe::plan(Default::default(), (2048, 1152), (1366, 768)),
        );
        assert_eq!(framed.encoded(), (1366, 768));
        assert_eq!(framed.rate_kbps(at_view, false, &p, None), at_view);
        let at_mode = fell_back.rate_kbps(at_view, false, &p, None);
        assert_eq!(
            at_mode,
            pyrowave_mode_kbps(None, &Picture::of(mode), &p, None)
        );
        assert!(at_mode > at_view);
    }

    #[test]
    fn pacing_never_exceeds_the_session_rate_or_the_display() {
        let whole = |session: u32, display: u32| {
            let mode = punktfunk_core::Mode::exact(1920, 1080, session * 1000);
            whole_hz(stream_mhz(mode, display * 1000))
        };
        assert_eq!(whole(120, 120), 120);
        assert_eq!(whole(120, 60), 60);
        assert_eq!(whole(60, 120), 60);
        assert_eq!(whole(120, 240), 120);
        assert_eq!(whole(60, 90), 60);
        assert_eq!(whole(60, 0), 1);
    }

    #[test]
    fn display_mode_multiplier_scales_only_the_refresh() {
        let session = punktfunk_core::Mode {
            width: 2560,
            height: 1440,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let cfg = pf_host_config::config();
        let display = display_mode_for(session, DisplayKind::Own(Compositor::Kwin));
        assert_eq!((display.width, display.height), (2560, 1440));
        assert_eq!(
            display.refresh_hz,
            60 * cfg.vdisplay_hz_mult_for(60, cfg!(windows))
        );
        assert_eq!(
            display_mode_for(session, DisplayKind::Own(Compositor::Windows)).refresh_hz,
            60 * cfg.vdisplay_hz_mult_for(60, cfg!(windows))
        );
        assert_eq!(
            display_mode_for(session, DisplayKind::Own(Compositor::Gamescope)).refresh_hz,
            60,
            "gamescope paints on commit: no multiplier"
        );
    }

    /// A 59.94 Hz session gets a 59.94 Hz display where the compositor runs one, and the whole
    /// rate elsewhere: a mode with a fraction is another mode to a backend that compares them.
    #[test]
    fn only_a_backend_that_runs_fractions_gets_one() {
        let session = punktfunk_core::Mode::exact(2560, 1440, 59_940);
        let mult = |c| pf_host_config::config().vdisplay_hz_mult_for(60, cfg!(windows)) * c;
        use Compositor::*;
        for c in [Wlroots, Hyprland, Mutter, Kwin, Niri, Umbriel, Mango] {
            assert_eq!(
                display_mode_for(session, DisplayKind::Own(c)).millihz(),
                mult(59_940),
                "{c:?}"
            );
        }
        // A mirrored head is asked for no rate: it runs its own. A gamescope head too.
        let display = display_mode_for(session, DisplayKind::Mirror(Gamescope));
        assert_eq!((display.millihz(), display.refresh_mhz), (mult(60_000), 0));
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

    use crate::native::handshake::tests::mode;

    /// How a first build's encoder is framed.
    #[derive(Clone, Copy, Debug)]
    enum Framed {
        /// A view of its own at Fit.
        Own((u32, u32)),
        /// A joiner's view at Crop.
        Joiner((u32, u32)),
        /// A mirrored head fitted to the negotiated mode.
        Mirror,
    }

    /// A first build's encoder on a `captured` source for the negotiated `mode`, framed as
    /// `framed`, whose framed open `fails`: the size it encodes and the PyroWave Fixed rate it
    /// runs, priced at 1.6 bits per pixel at the picture the build asked.
    fn first_encoder(
        mode: punktfunk_core::Mode,
        captured: (u32, u32),
        framed: Framed,
        fails: bool,
    ) -> ((u32, u32), u32) {
        use crate::native::geometry::{Intent, Tenure};
        use punktfunk_core::video_fit::VideoFit;
        let mut p = plan(crate::encode::ChromaFormat::Yuv420, false, 1);
        (p.codec, p.pyrowave_bpp) = (crate::encode::Codec::PyroWave, 1.6);
        let intent = match framed {
            Framed::Own(view) => Intent::of(mode, Some((VideoFit::Fit, view))),
            Framed::Joiner(view) => Intent::of(mode, Some((VideoFit::Crop, view))),
            Framed::Mirror => {
                p.mirrored = true;
                Intent::at_hello(mode, None, &Tenure::of(None, true), p.codec)
            }
        };
        let cap = crate::capture::SyntheticCapturer::new(captured.0, captured.1, 60);
        let frame = super::super::swap::tests::frame(captured);
        let (_, reframe) = open_session_encoder_with(
            &crate::encode::resolve(),
            &p,
            &cap,
            &frame,
            intent.framing(),
            mode.refresh_hz,
            |_| 0,
            8,
            None,
            0,
            |_, v| {
                if fails && (v.width, v.height) != captured {
                    anyhow::bail!("no scale pass")
                }
                Ok(Box::new(crate::session_plan::tests::Frames(
                    true,
                    Default::default(),
                )))
            },
        )
        .expect("an encoder");
        let pin = pyrowave_mode_kbps(None, &intent.picture(), &p, None);
        let built = crate::native::geometry::tests::whole(intent, captured);
        let rate = built
            .reframed(intent, reframe)
            .rate_kbps(pin, false, &p, None);
        (reframe.out, rate)
    }

    /// One first build: the negotiated mode, the source it captures, how it is framed.
    struct FirstRow {
        name: &'static str,
        mode: punktfunk_core::Mode,
        captured: (u32, u32),
        framed: Framed,
        fails: bool,
        encoded: ((u32, u32), u32),
        verdict: crate::native::tests::Verdict,
    }

    #[rustfmt::skip]
    fn first_rows() -> Vec<FirstRow> {
        use crate::native::tests::Verdict::Wanted;
        let (hd, uhd) = (mode(1920, 1080, 60), mode(3840, 2160, 60));
        let row = |name, mode, captured, framed, fails, encoded, verdict| FirstRow {
            name, mode, captured, framed, fails, encoded, verdict,
        };
        vec![
            row("a view framed on ingest: priced at it", uhd, (3840, 2160),
                Framed::Own((1920, 1080)), false, ((1920, 1080), 199_065), Wanted),
            row("a view whose framed open fails: the capture, re-priced at it", uhd,
                (3840, 2160), Framed::Own((1920, 1080)), true, ((3840, 2160), 796_262), Wanted),
            row("a joiner's view at Crop: the centred part, scaled to it", hd, (1920, 1200),
                Framed::Joiner((1280, 720)), false, ((1280, 720), 88_473), Wanted),
            row("a joiner's view past the shared display: never scaled up, re-priced", hd,
                (1920, 1080), Framed::Joiner((3840, 2160)), false, ((1920, 1080), 199_065),
                Wanted),
            row("a mirrored head larger than the mode: fitted inside it, re-priced",
                mode(1920, 1200, 60), (3840, 2160), Framed::Mirror, false,
                ((1920, 1080), 199_065), Wanted),
            row("a mirrored head smaller than the mode: its own size, re-priced", hd,
                (1280, 720), Framed::Mirror, false, ((1280, 720), 88_473), Wanted),
        ]
    }

    /// A first build's encoder: the size it encodes for each framing, and the PyroWave rate
    /// that follows those pixels.
    #[test]
    fn geometry_rows() {
        for r in first_rows() {
            let got = first_encoder(r.mode, r.captured, r.framed, r.fails);
            assert_eq!(
                got, r.encoded,
                "{} ({:?}, {:?})",
                r.name, r.framed, r.verdict
            );
        }
    }

    /// A display that only says what it is.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    struct Shown(DisplayKind);

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    impl crate::vdisplay::VirtualDisplay for Shown {
        fn kind(&self) -> DisplayKind {
            self.0
        }
        fn create(
            &mut self,
            _screen: &crate::vdisplay::Screen,
        ) -> Result<crate::vdisplay::VirtualOutput> {
            anyhow::bail!("this test never creates a display")
        }
    }

    /// Native asks the capture for the plan's format, codec, capture and pointer source, the
    /// session's encoder, the producer its display is captured as, the display's rate, the
    /// build's screen, whether it mirrors, and the intent's framing. A further screen asks the
    /// same; a mirrored gamescope head is captured as another producer.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_native_build_asks_the_capture_for_its_plan_on_its_display() {
        use crate::capture::asked::{self, Asked};
        use crate::native::geometry::Tenure;
        use crate::session_plan::CaptureBackend;
        use crate::vdisplay::GamescopeRoute;
        let terms = Arc::new(terms());
        let ask = |shown: DisplayKind, route: Option<GamescopeRoute>, screen: u8| {
            let tenure = Tenure::of(None, matches!(shown, DisplayKind::Mirror(_)));
            let compositor = shown.compositor();
            let plan = plan_for(
                &terms,
                terms.codec,
                &terms.verdict,
                &tenure,
                compositor,
                route.as_ref(),
            );
            let intent = Intent::at_hello(terms.intent.mode(), None, &tenure, terms.codec);
            let req = BuildRequest {
                terms: terms.clone(),
                intent,
                bitrate_kbps: terms.bitrate_kbps,
                bitrate_auto: false,
                bit_depth: plan.bit_depth,
                enc_of: EncDerive::new(&terms, 60, 0, crate::native::bitrate::SHARE_ALL),
                plan,
                wire_seq_base: 0,
                screen,
                who: None,
                glass: Default::default(),
            };
            let mut vd: Box<dyn crate::vdisplay::VirtualDisplay> = Box::new(Shown(shown));
            let vout =
                crate::vdisplay::VirtualOutput::owned(9, Some((1920, 1080, 60)), Box::new(()));
            asked::keep();
            let built = attach_pipeline(&mut vd, vout, &req, intent.mode(), None, None);
            assert!(built.is_err(), "the capture keeps its request");
            let output = format!("{:?}", plan.output_format(&terms.encoder));
            (asked::take().expect("the capture was asked"), output)
        };
        let encoder = Arc::as_ptr(&terms.encoder) as usize;
        let (kwin, output) = ask(DisplayKind::Own(Compositor::Kwin), None, 1);
        assert_eq!(
            kwin,
            Asked {
                output,
                codec: Some(crate::encode::Codec::H265),
                encoder,
                capture: CaptureBackend::Portal,
                #[cfg(target_os = "linux")]
                producer: pf_capture::Producer::Kwin,
                stream_hz: 60,
                screen: 1,
                gamescope_cursor: false,
                mirrored: false,
                #[cfg(target_os = "macos")]
                framing: None,
            }
        );
        let spawn = Some(GamescopeRoute::Spawn);
        let reads = crate::session_plan::gamescope_cursor_for(true, spawn.as_ref());
        let (own, output) = ask(DisplayKind::Own(Compositor::Gamescope), spawn.clone(), 0);
        assert_eq!(
            own,
            Asked {
                output,
                codec: Some(crate::encode::Codec::H265),
                encoder,
                capture: CaptureBackend::Portal,
                #[cfg(target_os = "linux")]
                producer: pf_capture::Producer::Gamescope,
                stream_hz: 60,
                screen: 0,
                gamescope_cursor: reads,
                mirrored: false,
                #[cfg(target_os = "macos")]
                framing: None,
            }
        );
        let (mirror, output) = ask(DisplayKind::Mirror(Compositor::Gamescope), spawn, 0);
        assert_eq!(
            mirror,
            Asked {
                output,
                codec: Some(crate::encode::Codec::H265),
                encoder,
                capture: CaptureBackend::Portal,
                #[cfg(target_os = "linux")]
                producer: pf_capture::Producer::Other,
                stream_hz: 60,
                screen: 0,
                gamescope_cursor: reads,
                mirrored: true,
                #[cfg(target_os = "macos")]
                framing: Some((punktfunk_core::video_fit::VideoFit::Fit, (1920, 1080))),
            }
        );
    }
}
