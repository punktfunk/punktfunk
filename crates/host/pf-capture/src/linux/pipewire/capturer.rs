//! The PipeWire capturer's front end: [`PortalCapturer`] for the xdg ScreenCast portal
//! (`ashpd`) and for a virtual output's node, plus its first-frame timeout verdicts.
//!
//! Two dedicated threads because both stacks are thread-tied:
//! - **portal** — async ashpd handshake on the shared multi-thread tokio runtime
//!   (control plane, never per-frame), then parks on a oneshot. Ashpd's `Session`
//!   has no `Drop`, so once the oneshot fires the thread ends the cast with
//!   `Session.Close`.
//! - **pipewire** — owns the `!Send` MainLoop/Stream and pumps frames.
//!
//! [`PortalCapturer`]'s `Drop` lets go of the stream; the last capturer to let go quits and
//! joins the pipewire thread ([`StreamCore`]'s drop). [`PortalSession`]'s `Drop` fires the
//! portal oneshot and waits bounded for that Close.

use super::config::StreamConfig;
use super::consume::FenceWaitStats;
use super::plan::{
    gpu_import, negotiation_plan, ImportOutcome, ImportPolicy, ImportState, NegotiationInputs,
};
use super::queue::{wait_ready, FrameQueue, Woke};
use super::share::{self, CloseOnExit, Seat, ShareKey, StreamCore};
use super::thread::{pipewire_thread, LoopEnds, PwCtl};
use super::CaptureOpts;
use crate::knobs::Knobs;
use crate::linux::portal::portal_thread;
use crate::linux::{
    drain_edges, health_identity, xfixes_cursor, CursorSlot, ImporterCell, Negotiation, Nudges,
    StreamShared, StreamStatus,
};
use crate::{CapturedFrame, Capturer, FramePayload, ZeroCopyPolicy};
use anyhow::{anyhow, Context, Result};
use pf_zerocopy::Ladder;
use std::os::fd::OwnedFd;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// Portal + PipeWire capturer, reused across streams. [`set_active`] pauses the stream
/// between reconnects; the screencast session stays up.
pub struct PortalCapturer {
    /// Arrivals awaiting their renders. The wait on a render runs on this side, never on
    /// the PipeWire thread: that one hands the producer's buffers back.
    queue: FrameQueue,
    /// Wakeup only — the queue holds the frames, so a coalesced edge loses
    /// nothing. Sender dies with the PipeWire thread (`Disconnected`).
    wake: Receiver<()>,
    /// Set by [`crate::Feed::arrival_poke`] and [`crate::Feed::au_wake`]; `wait_ready` takes
    /// one and returns with no frame.
    nudges: Arc<Nudges>,
    /// Arrival to take, per frame (`PUNKTFUNK_PERF`).
    fence_wait: FenceWaitStats,
    shared: StreamShared,
    cursor_slot: CursorSlot,
    importer: ImporterCell,
    /// `shared.resent` as of the last [`Capturer::events`].
    resent_acked: u64,
    /// First drop out of `Streaming` with no frame. Grace for a transient
    /// renegotiation; cleared on a frame or when `Streaming` again.
    stall_since: Option<std::time::Instant>,
    /// The stream was `Streaming` when `set_active(false)` paused it. [`Capturer::is_alive`]
    /// then takes the `Paused` that follows for this side's own pause.
    paused_streaming: bool,
    /// Raw-dmabuf passthrough offer, copied from the thread's
    /// [`NegotiationPlan`](super::plan::NegotiationPlan) — never re-derived.
    /// A failed offer latches this capture's [`pf_zerocopy::ZeroCopyHealth`].
    vaapi_dmabuf: bool,
    /// CUDA import choices for held frames ([`Self::import_held`]).
    import_policy: ImportPolicy,
    /// Held frames pass through as dmabufs: the NVENC encoder's worker converts them. A
    /// failed offer latches the same raw-dmabuf latch the VAAPI passthrough uses.
    raw_for_encoder: bool,
    /// This consumer's import memory (LINEAR NV12 latch, tiled failure streak).
    import_state: ImportState,
    /// One-shot: this capture's dmabuf offer negotiated; retry budget credited.
    negotiation_confirmed: bool,
    /// HDR offer. A failed negotiation latches SDR for [`Self::hdr_source`]
    /// only, not process-wide.
    hdr_offer: bool,
    /// Latch target for a failed [`hdr_offer`](Self::hdr_offer). See [`crate::HdrSource`].
    hdr_source: crate::HdrSource,
    node_id: u32,
    /// The stream's loop thread, which the last capturer's drop quits and joins: the
    /// importer/CUDA is gone before the next pipeline builds. `None` once this one let go.
    core: Option<Arc<StreamCore>>,
    /// This capturer's place among the stream's viewers.
    seat: Seat,
    /// The node already had a stream in another format when this one opened. No frame here
    /// is then [`crate::SharedCaptureTaken`], and convicts no offer.
    beside_shared: bool,
    /// Virtual output; its `Drop` releases the compositor output. `None` on
    /// the portal path (the portal thread closes its session), or once a
    /// capture-only rebuild took it back (`take_keepalive`).
    keepalive: Option<Box<dyn Send>>,
    /// Portal-thread teardown. `None` on the virtual-output path. Its `Drop`
    /// ends the compositor's screencast.
    _portal: Option<PortalSession>,
    /// [`crate::VirtualOutputOpts::render_request`], for the first frame.
    render_request: Option<Box<dyn Fn() + Send>>,
    /// When the last frame was taken. `None` before the first, once its silence is reported,
    /// and after a pause.
    last_frame: Option<std::time::Instant>,
    /// [`crate::VirtualOutputOpts::on_silence`].
    on_silence: Option<Box<dyn Fn() + Send>>,
}

/// How often the first-frame wait asks the compositor to render a silent output.
const RENDER_REQUEST_EVERY: Duration = Duration::from_millis(500);

/// No frame for this long is a silence worth a report ([`crate::VirtualOutputOpts::on_silence`]).
const SILENT_AFTER: Duration = Duration::from_secs(5);

/// Portal-thread teardown. Firing `quit` un-parks the thread, which closes
/// the portal session. Ashpd's `Session` has no `Drop` and the zbus connection
/// is process-global, so `Session.Close` is what ends the compositor's cast.
struct PortalSession {
    /// `Option` so `Drop` can take it. Dropping the sender without a send
    /// resolves the receiver with `Err`; the thread treats both the same.
    quit: Option<tokio::sync::oneshot::Sender<()>>,
    /// Fired after the session is closed, so `Drop` can bound its wait instead
    /// of `join()` behind a wedged D-Bus round-trip.
    done: Receiver<()>,
    join: Option<thread::JoinHandle<()>>,
}

impl Drop for PortalSession {
    fn drop(&mut self) {
        // Bounded wait: the thread may be in a D-Bus round-trip against a
        // wedged portal; an unbounded `join()` hangs the host. On timeout
        // detach — the thread finishes its Close on its own.
        drop(self.quit.take()); // send-or-drop: both resolve the receiver
        let joinable = match self.done.recv_timeout(Duration::from_millis(750)) {
            Ok(()) => true,
            Err(_) => {
                tracing::warn!(
                    "portal thread did not close its session within 750ms — detaching it (the \
                     compositor's cast lingers until the Close lands or the host exits)"
                );
                false
            }
        };
        if let Some(join) = self.join.take() {
            if joinable {
                let _ = join.join();
            }
        }
    }
}

impl PortalCapturer {
    /// `anchored` drives ScreenCast off a RemoteDesktop session so it
    /// inherits that grant (no second dialog). `false` is a plain ScreenCast
    /// (wlroots has no RemoteDesktop portal). `want_metadata_cursor` asks
    /// for `SPA_META_Cursor` vs compositor-embedded pointer
    /// ([`pf_portal::negotiate_cursor_mode`]). Its YUV is at `full_range` or studio.
    pub fn open(
        anchored: bool,
        want_hdr: bool,
        want_metadata_cursor: bool,
        full_range: bool,
        policy: ZeroCopyPolicy,
        knobs: Knobs,
    ) -> Result<PortalCapturer> {
        let (setup_tx, setup_rx) = std::sync::mpsc::channel::<Result<(OwnedFd, u32), String>>();
        let (quit_tx, quit_rx) = tokio::sync::oneshot::channel::<()>();
        let (done_tx, done_rx) = sync_channel::<()>(1);
        let join = thread::Builder::new()
            .name("punktfunk-portal".into())
            .spawn(move || {
                portal_thread(setup_tx, quit_rx, want_metadata_cursor, anchored);
                // After the fn closed its portal session, so `Drop`'s
                // `recv_timeout` means the cast is gone. Covers early returns.
                let _ = done_tx.send(());
            })
            .context("spawn portal thread")?;
        let portal = PortalSession {
            quit: Some(quit_tx),
            done: done_rx,
            join: Some(join),
        };

        let (fd, node_id) = match setup_rx.recv_timeout(Duration::from_secs(20)) {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return Err(anyhow!("ScreenCast portal setup failed: {e}")),
            Err(_) => return Err(anyhow!("timed out waiting for the ScreenCast portal")),
        };
        tracing::info!(
            node_id,
            want_hdr,
            "ScreenCast portal session started; connecting PipeWire"
        );
        // Monitor capture is 4:2:0, so zero-copy is allowed. The `?` drops
        // `portal` on spawn failure and tears the screencast down.
        Ok(spawn_pipewire(
            Some(fd),
            node_id,
            None,
            CaptureOpts {
                allow_zerocopy: true,
                want_444: false,
                want_hdr,
                ten_bit_sdr: false,
                sdr10_native: false,
                full_range,
                expect_exact_dims: false,
                // Portal-monitor is Mutter's stale-meta id-0 contract. KWin
                // portal capture would rewrite per buffer; nothing routes
                // one here yet (`from_virtual_output` carries the real flag).
                cursor_id0_hides: false,
                producer_is_gamescope: false,
                pool_min: crate::POOL_MIN,
                pool_max: None,
                unpaced: false,
                // A monitor mirror paints on the panel's own vblank; nothing to drive.
                lazy: false,
                stream_hz: 0,
                knobs,
            },
            policy,
            false,
            false,
        )?
        .into_capturer(node_id, None, Some(portal), crate::HdrSource::PortalMonitor))
    }

    /// Capturer for an already-created virtual output's PipeWire node.
    /// `opts.producer` supplies the producer contracts a node id cannot reveal, and
    /// `opts.studio_range` the session's range. `keepalive` releases the output with the
    /// capturer. One that gives way fails as [`crate::CaptureTaken`] on a node already captured,
    /// and one that joins as [`crate::NotShared`] on a node whose stream takes nobody else.
    pub fn from_virtual_output(
        remote_fd: Option<OwnedFd>,
        node_id: u32,
        preferred_mode: Option<(u32, u32, u32)>,
        keepalive: Box<dyn Send>,
        opts: crate::VirtualOutputOpts,
        knobs: Knobs,
    ) -> Result<PortalCapturer> {
        if opts.gives_way && share::taken(node_id) {
            return Err(crate::CaptureTaken.into());
        }
        // A portal remote is one session's own; only the daemon's node can be shared.
        let shareable = opts.share && remote_fd.is_none();
        if opts.joins && shareable && share::unshared(node_id) {
            return Err(crate::NotShared.into());
        }
        let kwin = opts.producer == crate::Producer::Kwin;
        let capture = CaptureOpts {
            allow_zerocopy: opts.allow_zerocopy,
            want_444: opts.want_444,
            want_hdr: opts.want_hdr,
            ten_bit_sdr: opts.ten_bit_sdr,
            sdr10_native: opts.sdr10_native,
            full_range: !opts.studio_range,
            expect_exact_dims: opts.expect_exact_dims,
            cursor_id0_hides: kwin,
            producer_is_gamescope: opts.producer == crate::Producer::Gamescope,
            pool_min: if kwin {
                crate::KWIN_POOL_MIN
            } else {
                crate::POOL_MIN
            },
            pool_max: kwin.then_some(crate::KWIN_POOL_MAX),
            unpaced: kwin && !knobs.kwin_paced,
            lazy: knobs.lazy_capture,
            stream_hz: opts.stream_hz,
            knobs,
        };
        tracing::info!(
            node_id,
            allow_zerocopy = capture.allow_zerocopy,
            want_444 = capture.want_444,
            want_hdr = capture.want_hdr,
            full_range = capture.full_range,
            expect_exact_dims = capture.expect_exact_dims,
            producer = ?opts.producer,
            pool_min = capture.pool_min,
            pool_max = ?capture.pool_max,
            unpaced = capture.unpaced,
            "connecting PipeWire to virtual output"
        );
        // Virtual outputs are SDR-only except a gamescope node from our
        // `pipewire-hdr` build — the host checks before Welcome
        // (`capture::capturer_supports_hdr_for`).
        let mut capturer = spawn_pipewire(
            remote_fd,
            node_id,
            preferred_mode,
            capture,
            opts.policy,
            shareable,
            opts.gives_way,
        )?
        .into_capturer(
            node_id,
            Some(keepalive),
            None,
            crate::HdrSource::VirtualOutput,
        );
        capturer.render_request = opts.render_request;
        capturer.on_silence = opts.on_silence;
        // One reader per stream: a viewer that joined reads the pointer the first one placed.
        if let (Some(core), Some(cursor)) = (&capturer.core, opts.gamescope_cursor) {
            let mut reader = core.gs_cursor.lock().unwrap_or_else(|e| e.into_inner());
            if reader.is_none() {
                *reader = xfixes_cursor::XFixesCursorSource::spawn(
                    cursor,
                    capturer.cursor_slot.clone(),
                    Arc::clone(&capturer.shared.negotiation),
                );
            }
        }
        Ok(capturer)
    }
}

/// One capturer's ends of a stream: the one it spawned, or one it joined.
struct PwHandles {
    queue: FrameQueue,
    wake: Receiver<()>,
    core: Arc<StreamCore>,
    seat: Seat,
    beside_shared: bool,
}

impl PwHandles {
    /// `keepalive` owns the virtual output and drops after the PipeWire
    /// thread is joined. `portal` is teardown for [`PortalCapturer::open`].
    fn into_capturer(
        self,
        node_id: u32,
        keepalive: Option<Box<dyn Send>>,
        portal: Option<PortalSession>,
        hdr_source: crate::HdrSource,
    ) -> PortalCapturer {
        PortalCapturer {
            queue: self.queue,
            wake: self.wake,
            nudges: Arc::default(),
            fence_wait: Default::default(),
            shared: self.core.shared.clone(),
            cursor_slot: self.core.cursor_slot.clone(),
            importer: self.core.importer.clone(),
            resent_acked: 0,
            stall_since: None,
            paused_streaming: false,
            vaapi_dmabuf: self.core.vaapi_dmabuf,
            import_policy: self.core.import_policy,
            raw_for_encoder: self.core.raw_for_encoder,
            import_state: ImportState::default(),
            negotiation_confirmed: false,
            hdr_offer: self.core.hdr_offer,
            hdr_source,
            node_id,
            core: Some(self.core),
            seat: self.seat,
            beside_shared: self.beside_shared,
            keepalive,
            _portal: portal,
            render_request: None,
            last_frame: None,
            on_silence: None,
        }
    }
}

/// The open's options as SHM leaves them. `PUNKTFUNK_FORCE_SHM` carries 8 bits, so it drops
/// every 10-bit offer, HDR loudly.
pub(super) fn under_force_shm(opts: CaptureOpts) -> CaptureOpts {
    if !opts.knobs.force_shm {
        return opts;
    }
    if opts.want_hdr {
        tracing::warn!(
            "HDR capture requested but PUNKTFUNK_FORCE_SHM=1 — the SHM path is 8-bit only; \
             offering SDR"
        );
    }
    CaptureOpts {
        want_hdr: false,
        sdr10_native: false,
        ..opts
    }
}

/// What an open asks the negotiation for, from its options after [`under_force_shm`].
/// `nvenc_raw` is [`crate::linux::raw_lane_ok`], which asks the device.
pub(super) fn negotiation_inputs(
    opts: &CaptureOpts,
    policy: &ZeroCopyPolicy,
    zerocopy: bool,
    ladder: Ladder,
    nvenc_raw: bool,
) -> NegotiationInputs {
    NegotiationInputs {
        zerocopy,
        force_shm: opts.knobs.force_shm,
        want_hdr: opts.want_hdr,
        ten_bit_sdr: opts.ten_bit_sdr,
        sdr10_native: opts.sdr10_native,
        want_444: opts.want_444,
        backend_is_vaapi: policy.backend_is_vaapi,
        pyrowave_session: policy.pyrowave_session,
        native_nv12_session: policy.native_nv12_session,
        ladder,
        native_nv12_knob: opts.knobs.pipewire_nv12,
        hdr_cuda_ok: policy.hdr_cuda_ok,
        nv12_knob: pf_zerocopy::nv12_enabled(),
        nvenc_raw,
    }
}

/// Spawn one PipeWire consumer with health keyed by source and encoder policy. Its
/// [`StreamConfig`] resolves here, once: every env and latch read the plan rests on.
/// `preferred` seeds negotiation and sizes a Mutter virtual monitor. `shareable` joins the
/// stream already on the node when its frames fit this open, and lets a later open join this.
/// `gives_way` is [`crate::VirtualOutputOpts::gives_way`].
fn spawn_pipewire(
    fd: Option<OwnedFd>,
    node_id: u32,
    preferred: Option<(u32, u32, u32)>,
    opts: CaptureOpts,
    // Encode-backend facts from the facade; never re-derived here.
    policy: ZeroCopyPolicy,
    shareable: bool,
    gives_way: bool,
) -> Result<PwHandles> {
    // A portal remote's node numbers are its own.
    let daemons_node = fd.is_none();
    let opts = under_force_shm(opts);
    // `expect_exact_dims` is forwarded to the thread inside `opts`, not read here.
    let CaptureOpts {
        allow_zerocopy,
        want_444,
        want_hdr,
        sdr10_native,
        ..
    } = opts;
    // Wakeup edges only; depth 1 is right — a coalesced edge loses nothing
    // because the queue holds the frames.
    let queue = FrameQueue::default();
    let (wake_tx, wake_rx) = sync_channel::<()>(1);
    let wake_tx = Arc::new(wake_tx);
    let poke_wake = Arc::downgrade(&wake_tx);
    // Portal-fd vs virtual-output with the same node number are different sources.
    let identity = u64::from(node_id) | (u64::from(fd.is_some()) << 32);
    let shared = StreamShared::new(pf_zerocopy::zero_copy_health(health_identity(
        identity, &policy,
    )));
    let (cursor_slot, importer) = (CursorSlot::default(), ImporterCell::default());
    let viewers = Arc::<share::Viewers>::default();
    let ends = LoopEnds {
        queue: queue.clone(),
        wake: wake_tx,
        viewers: viewers.clone(),
        shared: shared.clone(),
        cursor_slot: cursor_slot.clone(),
        importer: importer.clone(),
    };
    // Receiver attaches to the loop; sender fires in `Drop`.
    let (quit_tx, quit_rx) = ::pipewire::channel::channel::<PwCtl>();
    let zerocopy = allow_zerocopy && !policy.cpu_copy && pf_zerocopy::enabled();
    let plan = negotiation_plan(negotiation_inputs(
        &opts,
        &policy,
        zerocopy,
        shared.health.ladder(),
        crate::linux::raw_lane_ok(&policy),
    ));
    let vaapi_dmabuf = plan.vaapi_passthrough;
    let import_policy = plan.import_policy;
    let raw_for_encoder = plan.nvenc_raw;
    let key = ShareKey {
        plan,
        policy: policy.clone(),
        format: [
            want_444,
            want_hdr,
            opts.ten_bit_sdr,
            sdr10_native,
            opts.full_range,
        ],
    };
    let mut beside_shared = false;
    if shareable {
        match share::find(node_id, &key) {
            share::Live::Fits(core) => {
                if let Some((seat, queue, wake)) = core.join() {
                    tracing::info!(node_id, "sharing the capture stream already on this node");
                    return Ok(PwHandles {
                        queue,
                        wake,
                        core,
                        seat,
                        beside_shared: false,
                    });
                }
            }
            share::Live::Other => beside_shared = true,
            share::Live::Free => {}
        }
    }
    let cfg = StreamConfig {
        node_id,
        // `allow_zerocopy` is already in `plan`; FORCE_SHM has cleared the 10-bit offers.
        opts,
        preferred,
        policy,
        plan,
        gives_way,
    };
    let core = Arc::new(StreamCore {
        ctl: Some(quit_tx),
        poke_wake,
        join: Default::default(),
        viewers,
        shared,
        cursor_slot,
        importer,
        vaapi_dmabuf,
        hdr_offer: want_hdr,
        import_policy,
        raw_for_encoder,
        key: shareable.then_some(key),
        gives_way,
        gs_cursor: Default::default(),
    });
    if daemons_node {
        share::enter(node_id, &core)?;
    }
    let join = thread::Builder::new()
        .name("punktfunk-pipewire".into())
        .spawn({
            let closing = CloseOnExit(core.viewers.clone());
            move || {
                pf_frame::thread_qos::boost_thread_priority(true);
                let _closing = closing;
                if let Err(e) = pipewire_thread(cfg, fd, ends, quit_rx) {
                    tracing::error!(error = %format!("{e:#}"), "pipewire capture thread failed");
                }
            }
        })
        .context("spawn pipewire thread")?;
    *core.join.lock().unwrap_or_else(|e| e.into_inner()) = Some(join);
    Ok(PwHandles {
        queue,
        wake: wake_rx,
        core,
        seat: Seat::Opener,
        beside_shared,
    })
}

/// A full first-frame wait: long enough for a cold gamescope's first frame. A compositor that
/// never fixates a format sends no other signal, so only this expiry convicts an offer.
const FIRST_FRAME_BUDGET: Duration = Duration::from_secs(10);

impl Capturer for PortalCapturer {
    fn next_frame(&mut self, budget: crate::FirstFrame) -> Result<CapturedFrame> {
        use crate::FirstFrame;
        match budget {
            FirstFrame::Default => {
                self.frame_within(FIRST_FRAME_BUDGET, TimeoutVerdict::Conclusive)
            }
            FirstFrame::Within(b) => self.frame_within(b, TimeoutVerdict::Conclusive),
            // Truncated first attempt: expiry re-runs the schedule, does not convict an offer.
            FirstFrame::Provisional(b) => self.frame_within(b, TimeoutVerdict::Provisional),
        }
    }

    fn try_latest(&mut self) -> Result<Option<CapturedFrame>> {
        // Before `give_way`: a capture that ends this one's thread is on the node by then.
        let producer_gone = drain_edges(&self.wake);
        self.give_way()?;
        if self.shared.status() == StreamStatus::Broken {
            return Err(anyhow!(
                "zero-copy GPU import lost (node {}): the import worker died, or a tiled or \
                 planar offer failed — rebuilding capture",
                self.node_id
            )
            .context(crate::DisplayStillAlive));
        }
        // A dead thread's leftover frame is still served first.
        let latest = self.take_frame();
        if producer_gone && latest.is_none() {
            return Err(anyhow!("PipeWire capture thread ended"));
        }
        if latest.is_some() || self.shared.status().is_streaming() {
            self.stall_since = None;
            if self.last_frame.is_some_and(|t| t.elapsed() >= SILENT_AFTER) {
                self.last_frame = None;
                if let Some(report) = &self.on_silence {
                    report();
                }
            }
            return Ok(latest);
        }
        // Left `Streaming` with no frame. Grace a renegotiation blip before
        // declaring the source lost (else freeze on the last frame).
        const STALL_GRACE: Duration = Duration::from_millis(1500);
        let since = *self.stall_since.get_or_insert_with(std::time::Instant::now);
        if since.elapsed() >= STALL_GRACE {
            self.stall_since = None;
            return Err(anyhow!(
                "PipeWire source stalled (node {}): stream left Streaming for >{}ms with no frames \
                 — the compositor/virtual output went away (session switch?)",
                self.node_id,
                STALL_GRACE.as_millis()
            ));
        }
        Ok(latest)
    }

    /// `Streaming` on a running loop thread, no frame consumed. A thread that exited keeps
    /// its last status, so the join handle decides. A static desktop stays `Streaming` (no
    /// buffers) and is not reported dead, nor is the `Paused` of a stream this capturer's
    /// `set_active(false)` paused while it streamed.
    fn is_alive(&self) -> bool {
        let status = self.shared.status();
        (status.is_streaming() || (self.paused_streaming && status == StreamStatus::Paused))
            && self.core.as_ref().is_some_and(|c| c.running())
    }

    /// A re-sent buffer since the last call: the frame encoded from the earlier read may be
    /// torn, so the loop refreshes the reference with one IDR.
    fn events(&mut self) -> Vec<crate::SourceEvent> {
        let n = self.shared.resent.load(Ordering::Relaxed);
        let risk = n != self.resent_acked;
        self.resent_acked = n;
        if risk {
            vec![crate::SourceEvent::ReferenceRisk]
        } else {
            Vec::new()
        }
    }

    /// [`pf_frame::hdr::generic_hdr10`] once 10-bit PQ is fixated. Neither Linux producer
    /// exposes mastering through the screencast (Mutter has none; gamescope's
    /// `VK_EXT_hdr_metadata` stops at the compositor). The native loop prefers the client's
    /// volume when sent (`Hello::display_hdr`).
    fn colour(&self) -> crate::ColourFacts {
        let hdr = self.shared.negotiation().fixated.is_some_and(|f| f.hdr);
        crate::ColourFacts {
            hdr_meta: hdr.then(pf_frame::hdr::generic_hdr10),
            sdr_fp16: false,
        }
    }

    fn feed(&mut self) -> Option<&mut dyn crate::Feed> {
        Some(self)
    }

    fn cursor(&mut self) -> Option<&mut dyn crate::CursorSource> {
        Some(self)
    }
}

impl PortalCapturer {
    /// Sets the nudge (`encoded`: an access unit, else a poke), then sends a wake edge to
    /// the opener and every joined viewer. `None` without a loop thread. Once the thread
    /// ended the weak sender is dead and the nudge sends nothing.
    fn nudge(&self, encoded: bool) -> Option<Arc<dyn Fn() + Send + Sync>> {
        let core = self.core.as_ref().filter(|c| c.ctl.is_some())?;
        let (nudges, wake) = (self.nudges.clone(), core.poke_wake.clone());
        let viewers = core.viewers.clone();
        Some(Arc::new(move || {
            nudges.flag(encoded).store(true, Ordering::Relaxed);
            // A full channel already holds an edge; the consumer wakes either way.
            if let Some(wake) = wake.upgrade() {
                let _ = wake.try_send(());
            }
            if viewers.fanned() {
                viewers.wake_joined();
            }
        }))
    }
}

impl crate::Feed for PortalCapturer {
    fn wait_arrival(&mut self, deadline: std::time::Instant) {
        self.wait_paced(std::time::Instant::now(), deadline);
    }

    /// A driven producer paints on its own requests (`pacer::Pacer`), so this wait never
    /// triggers a paint. It returns on a finished render, not on an arrival: the producer
    /// sends a buffer before it has painted it. A broken capture only sits out the gate.
    fn wait_paced(
        &mut self,
        not_before: std::time::Instant,
        deadline: std::time::Instant,
    ) -> crate::Paced {
        if self.shared.status() == StreamStatus::Broken {
            std::thread::sleep(not_before.saturating_duration_since(std::time::Instant::now()));
            return crate::Paced::Due;
        }
        match wait_ready(&self.queue, &self.wake, &self.nudges, not_before, deadline) {
            Woke::Nudged(nudge) => nudge,
            Woke::Ready | Woke::Gone => crate::Paced::Due,
        }
    }

    fn arrival_poke(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        self.nudge(false)
    }

    fn au_wake(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        self.nudge(true)
    }

    /// The stream pauses once every viewer of it is idle, and resumes with the first active
    /// one. A pause keeps the portal session, and the `Paused` it brings is not a loss.
    fn set_active(&mut self, active: bool) {
        // Read before the pause is asked for: the loop thread may report it at once.
        let streaming = self.shared.status().is_streaming();
        let flipped = match &self.core {
            Some(core) => {
                let flipped = (core.viewers).set_active(self.seat, active, &self.shared.active);
                if flipped {
                    core.follow_gate();
                }
                flipped
            }
            None => {
                self.shared.active.store(active, Ordering::Relaxed);
                false
            }
        };
        self.paused_streaming = !active && flipped && streaming;
        if !active {
            // Flush: a reused capturer would hand the next stream the previous
            // session's last frame (`pts_ns` from the old clock). Producer
            // stops publishing while inactive.
            if let Ok(mut queue) = self.queue.lock() {
                queue.clear();
            }
            // Else a leftover `Instant` expires `STALL_GRACE` on the first
            // `try_latest` of a stream that has been running for microseconds.
            self.stall_since = None;
            self.last_frame = None;
        }
    }

    /// Only the virtual-output path holds one; the portal thread owns its own session. The
    /// taker links a new stream to the output, so this one stops first: buffers an old link
    /// still holds when a second one joins stay lost to the producer (KWin: 120 → 30 fps).
    fn take_keepalive(&mut self) -> Option<Box<dyn Send>> {
        let keepalive = self.keepalive.take();
        if keepalive.is_some() {
            self.stop_stream();
        }
        keepalive
    }

    fn pool_use(&self) -> Option<crate::PoolUse> {
        let gauge = &self.shared.pool;
        Some(crate::PoolUse {
            depth: gauge.depth.load(Ordering::Relaxed),
            withheld_peak: gauge.withheld_peak.swap(0, Ordering::Relaxed),
        })
    }
}

impl crate::CursorSource for PortalCapturer {
    fn overlay(&mut self) -> Option<pf_frame::CursorOverlay> {
        // Includes cursor-only buffers. Gamescope fills this via XFixes.
        self.cursor_slot
            .live
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
    }

    fn set_forward(&mut self, _client_draws: bool) {
        // Either way the host places the pointer from `overlay()`: forwarded, or on the frame
        // for the encoder blend.
        self.cursor_slot
            .host_places
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Whether an expired first-frame budget may convict an offer. The retry
/// loop's truncated first attempt is `Provisional`: expiry means the
/// schedule moved on, not that the compositor refused. Only a full-length
/// wait may latch — a gamescope cold start needs that extra window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TimeoutVerdict {
    Conclusive,
    Provisional,
}

/// Offer a first-frame timeout implicates. Split out so the latch policy
/// is testable. A missing target or a negotiated format clears every offer,
/// unless frames arrived and none could be read;
/// forced `PUNKTFUNK_ZEROCOPY=1` keeps both dmabuf arms erroring (operator asked).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TimeoutOffer {
    /// The session manager found no node to link.
    NoTarget,
    /// Format negotiated; compositor produced no buffers.
    NoBuffers,
    Hdr,
    RawDmabuf,
    GpuDmabuf,
    /// Nothing negotiated — format/modifier mismatch.
    NoFormat,
    /// Frames arrived and none could be read; no offer is left to drop for it.
    Unread,
}

fn classify_first_frame_timeout(
    negotiation: Negotiation,
    hdr_offer: bool,
    vaapi_dmabuf: bool,
    zerocopy_forced: bool,
) -> TimeoutOffer {
    // An unread frame is the fault of the offer that brought it, as a refused offer is. A node
    // that leaves afterwards doesn't change that.
    let unread = negotiation.fixated.is_some() && negotiation.unread;
    if negotiation.no_target && !unread {
        TimeoutOffer::NoTarget
    } else if negotiation.fixated.is_some() && !unread {
        TimeoutOffer::NoBuffers
    } else if hdr_offer {
        TimeoutOffer::Hdr
    } else if vaapi_dmabuf && !zerocopy_forced {
        TimeoutOffer::RawDmabuf
    } else if negotiation.gpu_offer && !zerocopy_forced {
        TimeoutOffer::GpuDmabuf
    } else if unread {
        TimeoutOffer::Unread
    } else {
        TimeoutOffer::NoFormat
    }
}

fn timeout_convicts(offer: TimeoutOffer, verdict: TimeoutVerdict) -> bool {
    verdict == TimeoutVerdict::Conclusive
        && matches!(
            offer,
            TimeoutOffer::Hdr | TimeoutOffer::RawDmabuf | TimeoutOffer::GpuDmabuf
        )
}

/// The zero-copy lane an expiry costs a strike. HDR has its own latch, per `HdrSource`.
pub(super) fn convicted_lane(
    offer: TimeoutOffer,
    verdict: TimeoutVerdict,
) -> Option<pf_zerocopy::Lane> {
    let lane = match offer {
        TimeoutOffer::RawDmabuf => pf_zerocopy::Lane::Raw,
        TimeoutOffer::GpuDmabuf => pf_zerocopy::Lane::Gpu,
        _ => return None,
    };
    timeout_convicts(offer, verdict).then_some(lane)
}

impl PortalCapturer {
    /// An error once this capture gives way and another is on its node.
    fn give_way(&self) -> Result<()> {
        match &self.core {
            Some(core) if core.gives_way && share::taken(self.node_id) => {
                Err(crate::CaptureTaken.into())
            }
            _ => Ok(()),
        }
    }

    /// First frame can lag negotiation; later frames arrive at ~fps. Wait in
    /// 500 ms slices so a GPU-import poison or an errored stream fails within
    /// ~0.5 s instead of the full first-frame budget.
    fn frame_within(&mut self, budget: Duration, verdict: TimeoutVerdict) -> Result<CapturedFrame> {
        let started = std::time::Instant::now();
        let deadline = started + budget;
        let mut ask_at = started + RENDER_REQUEST_EVERY;
        loop {
            self.give_way()?;
            if self.shared.status() == StreamStatus::Broken {
                return Err(anyhow!(
                    "zero-copy GPU import lost (node {}): the import worker died, or a tiled or \
                     planar offer failed — rebuilding capture",
                    self.node_id
                ));
            }
            // Queue before wakeup: a coalesced edge (or a publish while we
            // were not waiting) is still visible.
            if let Some(f) = self.take_frame() {
                self.note_negotiation_confirmed();
                return Ok(f);
            }
            // Judged like an expired wait, over the time actually spent.
            if self.shared.status() == StreamStatus::Errored {
                let spent = started.elapsed();
                return self.next_frame_timed_out(RecvTimeoutError::Timeout, spent, verdict);
            }
            if let Some(ask) = self.render_request.as_ref() {
                if std::time::Instant::now() >= ask_at {
                    ask();
                    ask_at = std::time::Instant::now() + RENDER_REQUEST_EVERY;
                }
            }
            let slice = Duration::from_millis(500)
                .min(deadline.saturating_duration_since(std::time::Instant::now()));
            let until = std::time::Instant::now() + slice;
            let woke = wait_ready(&self.queue, &self.wake, &self.nudges, started, until);
            let end = if woke == Woke::Gone {
                RecvTimeoutError::Disconnected
            } else if std::time::Instant::now() >= deadline {
                RecvTimeoutError::Timeout
            } else {
                continue;
            };
            // A last frame can sit in the queue even as the producer exits.
            if let Some(f) = self.take_frame() {
                return Ok(f);
            }
            return self.next_frame_timed_out(end, budget, verdict);
        }
    }

    /// The next frame whose render finished; a frame it passes over goes back to the producer.
    fn take_frame(&mut self) -> Option<CapturedFrame> {
        let now = std::time::Instant::now();
        let taken = self.queue.lock().ok()?.take_ready(now)?;
        self.last_frame = Some(now);
        self.fence_wait.took(&taken);
        let frame = taken.frame;
        if self.vaapi_dmabuf
            || self.raw_for_encoder
            || !matches!(frame.payload, FramePayload::Dmabuf(_))
        {
            return Some(frame);
        }
        self.import_held(frame)
    }

    /// CUDA-import a held dmabuf at the consumer's tick. The hold, and with it
    /// the producer's buffer, returns when `frame` drops here, import or not. A
    /// LINEAR failure retires the importer: later arrivals take the CPU path.
    fn import_held(&mut self, frame: CapturedFrame) -> Option<CapturedFrame> {
        let CapturedFrame {
            width,
            height,
            pts_ns,
            format,
            payload,
            cursor,
            provenance,
        } = frame;
        let FramePayload::Dmabuf(held) = payload else {
            return None;
        };
        let cell = self.importer.slot.clone();
        let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
        let importer = guard.as_mut()?;
        let plane = pf_zerocopy::DmabufPlane {
            fd: std::os::fd::AsRawFd::as_raw_fd(&held.fd),
            offset: held.offset,
            stride: held.stride,
        };
        match gpu_import(
            importer,
            self.import_policy,
            &mut self.import_state,
            &self.shared,
            format,
            width,
            height,
            plane,
            held.modifier,
        ) {
            ImportOutcome::Frame(buf, format) => Some(CapturedFrame {
                width,
                height,
                pts_ns,
                format,
                payload: FramePayload::Cuda(buf),
                cursor,
                provenance,
            }),
            ImportOutcome::Dropped => None,
            ImportOutcome::ImporterLost => {
                *guard = None;
                self.importer.present.store(false, Ordering::Relaxed);
                None
            }
        }
    }

    /// Credit the dmabuf negotiation retry budget. Once per capture: the
    /// budget counts consecutive failed builds, not frames.
    fn note_negotiation_confirmed(&mut self) {
        if (self.vaapi_dmabuf || self.raw_for_encoder) && !self.negotiation_confirmed {
            self.negotiation_confirmed = true;
            let taken = pf_zerocopy::Evidence::OfferTaken(pf_zerocopy::Lane::Raw);
            self.shared.health.note(&[taken]);
        }
    }

    /// Budget expired or the thread ended. A lane takes a strike only when the
    /// expiry convicts its offer ([`convicted_lane`]). A capture that gives way and
    /// lost its node to another says so: neither the offer nor the thread is at fault.
    fn next_frame_timed_out(
        &self,
        err: RecvTimeoutError,
        budget: Duration,
        verdict: TimeoutVerdict,
    ) -> Result<CapturedFrame> {
        self.give_way()?;
        let within = budget.as_secs_f32();
        match err {
            // A truncated first attempt proves nothing of a producer that feeds every link.
            RecvTimeoutError::Timeout
                if self.beside_shared && matches!(verdict, TimeoutVerdict::Conclusive) =>
            {
                Err(
                    anyhow!("no PipeWire frame within {within}s (node {})", self.node_id)
                        .context(crate::SharedCaptureTaken),
                )
            }
            RecvTimeoutError::Timeout => {
                let negotiation = self.shared.negotiation();
                let refused = if negotiation.unread {
                    "the host could not read the frames of"
                } else {
                    "the compositor never accepted"
                };
                let offer = classify_first_frame_timeout(
                    negotiation,
                    self.hdr_offer,
                    self.vaapi_dmabuf,
                    pf_zerocopy::zerocopy_forced(),
                );
                let convicted = timeout_convicts(offer, verdict);
                if let Some(lane) = convicted_lane(offer, verdict) {
                    self.shared.health.note_offer_timed_out(lane);
                }
                // Provisional names the suspect but does not latch; the
                // full-length retry's timeout does.
                let sentence = if convicted {
                    "" // each arm below states its own downgrade
                } else {
                    " (short first-attempt window — nothing is latched; the full-length retry \
                     decides)"
                };
                match offer {
                    TimeoutOffer::NoTarget => Err(anyhow!(
                        "PipeWire found no capture target (node {}): the compositor most likely \
                         exited or removed its output",
                        self.node_id
                    )),
                    TimeoutOffer::NoBuffers => Err(anyhow!(
                        "no PipeWire frame within {within}s (node {}): format negotiated but no \
                         buffers arrived — the compositor produced no frames (virtual output \
                         idle/unmapped, capture never started, or a stream bound during a \
                         compositor (re)start that will never deliver — a reconnect fixes that)",
                        self.node_id
                    )),
                    TimeoutOffer::Hdr => {
                        // Latch SDR for this `HdrSource` only, so one Linux HDR
                        // source's failure never disables the other.
                        if convicted {
                            crate::note_hdr_capture_failed(self.hdr_source);
                        }
                        Err(anyhow!(
                            "no PipeWire frame within {within}s (node {}): {refused} the HDR \
                             (10-bit PQ/BT.2020 dmabuf) offer — is the mirrored monitor in HDR \
                             mode on GNOME 50+?{}",
                            self.node_id,
                            if convicted {
                                " Downgrading this host to SDR capture; reconnect to stream SDR"
                            } else {
                                sentence
                            }
                        ))
                    }
                    TimeoutOffer::RawDmabuf => Err(anyhow!(
                        "no PipeWire frame within {within}s (node {}): {refused} the \
                         dmabuf-only offer (raw-dmabuf passthrough){}",
                        self.node_id,
                        if convicted {
                            " — downgrading this path to CPU capture for the rest of the \
                             process; the pipeline rebuild will renegotiate without dmabuf"
                        } else {
                            sentence
                        }
                    )),
                    TimeoutOffer::GpuDmabuf => Err(anyhow!(
                        "no PipeWire frame within {within}s (node {}): {refused} the \
                         dmabuf-only offer (EGL→CUDA GPU import){}",
                        self.node_id,
                        if convicted {
                            " — downgrading this offer to the CPU path for the rest of the \
                             process; the pipeline rebuild will renegotiate without dmabuf"
                        } else {
                            sentence
                        }
                    )),
                    TimeoutOffer::NoFormat => Err(anyhow!(
                        "no PipeWire frame within {within}s (node {}): format negotiation never \
                         completed — the compositor offered no format this consumer accepts \
                         (pixel-format/modifier mismatch) or the node never emitted a Format param",
                        self.node_id
                    )),
                    TimeoutOffer::Unread => Err(anyhow!(
                        "no PipeWire frame within {within}s (node {}): frames arrived and the \
                         host could not read them — the \"frames dropped\" warning names why",
                        self.node_id
                    )),
                }
            }
            RecvTimeoutError::Disconnected => Err(anyhow!(
                "PipeWire capture thread ended before a frame (node {})",
                self.node_id
            )),
        }
    }
}

impl PortalCapturer {
    /// Let go of the stream. A leave that leaves no viewer active pauses the stream for the
    /// others. The last capturer to leave quits the PipeWire thread and joins it here
    /// ([`StreamCore`]'s drop): the stream disconnects and EGL/CUDA are released.
    fn stop_stream(&mut self) {
        if let Some(core) = self.core.take() {
            if core.viewers.leave(self.seat, &self.shared.active) {
                core.follow_gate();
            }
        }
    }
}

impl Drop for PortalCapturer {
    fn drop(&mut self) {
        // Before keepalive drops: the stream lets go of the output before the output goes.
        self.stop_stream();
    }
}

#[cfg(test)]
mod first_frame_timeout_tests {
    use super::{classify_first_frame_timeout, timeout_convicts, TimeoutOffer, TimeoutVerdict};
    use crate::linux::{Fixated, Negotiation};

    #[test]
    fn a_provisional_expiry_convicts_no_offer_whatever_was_on_the_table() {
        // Truncated first attempt must not latch. A gamescope HDR cold start
        // needs longer than that window; a latch would pin SDR + CPU for
        // the process lifetime.
        for offer in [
            TimeoutOffer::NoTarget,
            TimeoutOffer::NoBuffers,
            TimeoutOffer::Hdr,
            TimeoutOffer::RawDmabuf,
            TimeoutOffer::GpuDmabuf,
            TimeoutOffer::NoFormat,
            TimeoutOffer::Unread,
        ] {
            assert!(
                !timeout_convicts(offer, TimeoutVerdict::Provisional),
                "provisional expiry must not latch {offer:?}"
            );
        }
    }

    #[test]
    fn a_conclusive_expiry_convicts_exactly_the_offer_bearing_diagnoses() {
        assert!(timeout_convicts(
            TimeoutOffer::Hdr,
            TimeoutVerdict::Conclusive
        ));
        assert!(timeout_convicts(
            TimeoutOffer::RawDmabuf,
            TimeoutVerdict::Conclusive
        ));
        assert!(timeout_convicts(
            TimeoutOffer::GpuDmabuf,
            TimeoutVerdict::Conclusive
        ));
        // A missing target, negotiated-but-idle and format mismatch implicate no offer.
        assert!(!timeout_convicts(
            TimeoutOffer::NoTarget,
            TimeoutVerdict::Conclusive
        ));
        assert!(!timeout_convicts(
            TimeoutOffer::NoBuffers,
            TimeoutVerdict::Conclusive
        ));
        assert!(!timeout_convicts(
            TimeoutOffer::NoFormat,
            TimeoutVerdict::Conclusive
        ));
    }

    /// Each verdict outranks every one after it: with its own cause and every later cause
    /// present, it is the one named. HDR outranks the dmabuf arms — it is the offer that failed.
    #[test]
    fn classification_mirrors_the_negotiation_state_precedence() {
        use TimeoutOffer::*;
        let order = [NoTarget, NoBuffers, Hdr, RawDmabuf, GpuDmabuf, NoFormat];
        let fixated = Fixated {
            hdr: false,
            size: (1, 1),
        };
        for (rank, &want) in order.iter().enumerate() {
            let cause = |offer| order[rank..].contains(&offer);
            let negotiation = Negotiation {
                gpu_offer: cause(GpuDmabuf),
                fixated: cause(NoBuffers).then_some(fixated),
                unread: false,
                no_target: cause(NoTarget),
            };
            let got =
                classify_first_frame_timeout(negotiation, cause(Hdr), cause(RawDmabuf), false);
            assert_eq!(got, want);
        }
    }

    /// Frames that arrive but can't be read convict their offer, so the next open steps down.
    #[test]
    fn unread_frames_count_against_the_offer_that_brought_them() {
        use TimeoutOffer::*;
        let unread = |gpu_offer| Negotiation {
            gpu_offer,
            fixated: Some(Fixated {
                hdr: false,
                size: (1, 1),
            }),
            unread: true,
            no_target: false,
        };
        let judge = classify_first_frame_timeout;
        let left = Negotiation {
            no_target: true,
            ..unread(true)
        };
        assert_eq!(judge(left, false, true, false), RawDmabuf);
        assert_eq!(judge(unread(true), true, true, false), Hdr);
        assert_eq!(judge(unread(true), false, true, false), RawDmabuf);
        assert_eq!(judge(unread(true), false, false, false), GpuDmabuf);
        assert_eq!(judge(unread(false), false, false, false), Unread);
        assert!(!timeout_convicts(Unread, TimeoutVerdict::Conclusive));
    }

    #[test]
    fn a_forced_zerocopy_keeps_both_dmabuf_arms_erroring_loudly_instead_of_implicated() {
        // `PUNKTFUNK_ZEROCOPY=1` is the operator insisting on the path —
        // timeout falls through to the generic diagnosis and never latches.
        let offered = Negotiation {
            gpu_offer: true,
            ..Default::default()
        };
        assert_eq!(
            classify_first_frame_timeout(offered, false, true, true),
            TimeoutOffer::NoFormat
        );
    }
}

/// What each consumer-side reader answers in each state the loop thread's writes reach.
#[cfg(test)]
mod status_reader_tests {
    use super::{share, CloseOnExit, PortalCapturer, PwCtl, Seat, StreamCore, TimeoutVerdict};
    use crate::linux::{StreamShared, StreamStatus};
    use crate::{CapturedFrame, Capturer, Feed, FramePayload, PixelFormat};
    use anyhow::Result;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::mpsc::{channel, sync_channel, RecvTimeoutError, Sender, SyncSender};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// A state the loop thread leaves the stream in.
    #[derive(Clone, Copy, Debug)]
    enum At {
        Fresh,
        Fixated,
        Streaming,
        Driving,
        /// Left `Streaming` after the format, as a renegotiation does.
        Paused,
        /// `Error` before any format, as "no more input formats" is.
        ErroredUnfixated,
        Errored,
        /// GPU import lost while streaming.
        Broken,
        BrokenErrored,
        /// `Streaming` over a Format pod that did not parse.
        StreamingUnfixated,
    }

    /// Leave `s` as the loop thread's writes leave it at `at`.
    fn settle(s: &StreamShared, at: At, hdr: bool) {
        use At::*;
        let idle = StreamStatus::Streaming { driving: false };
        if !matches!(at, Fresh | ErroredUnfixated | StreamingUnfixated) {
            s.fixate(crate::linux::Fixated { hdr, size: (1, 1) });
        }
        let reports: &[StreamStatus] = match at {
            Fresh | Fixated => &[],
            Streaming | Broken | StreamingUnfixated => &[idle],
            Driving => &[StreamStatus::Streaming { driving: true }],
            Paused => &[idle, StreamStatus::Paused],
            ErroredUnfixated | Errored | BrokenErrored => &[StreamStatus::Errored],
        };
        for &r in reports {
            s.report(r);
        }
        if matches!(at, Broken | BrokenErrored) {
            s.mark_broken();
        }
    }

    /// A capturer at `at` with an empty queue. Fields drop in order: the parked loop thread
    /// ends before the capturer's `Drop` joins it.
    struct Rig {
        parked: Option<Sender<()>>,
        edge: Option<SyncSender<()>>,
        cap: PortalCapturer,
    }

    fn rig(at: At, hdr: bool) -> Rig {
        static IDENTITY: AtomicU64 = AtomicU64::new(0x5747_0000_0000);
        let (edge, wake) = sync_channel(1);
        let (parked, park) = channel::<()>();
        let join = std::thread::spawn(move || {
            let _ = park.recv();
        });
        let health = pf_zerocopy::zero_copy_health(IDENTITY.fetch_add(1, Relaxed));
        let shared = StreamShared::new(health);
        settle(&shared, at, hdr);
        let cap = PortalCapturer {
            queue: Default::default(),
            wake,
            nudges: Default::default(),
            fence_wait: Default::default(),
            shared: shared.clone(),
            cursor_slot: Default::default(),
            importer: Default::default(),
            resent_acked: 0,
            stall_since: None,
            paused_streaming: false,
            vaapi_dmabuf: false,
            import_policy: Default::default(),
            raw_for_encoder: false,
            import_state: Default::default(),
            negotiation_confirmed: false,
            hdr_offer: false,
            hdr_source: crate::HdrSource::VirtualOutput,
            node_id: 7,
            core: Some(Arc::new(StreamCore {
                ctl: None,
                poke_wake: std::sync::Weak::new(),
                join: std::sync::Mutex::new(Some(join)),
                viewers: Default::default(),
                shared: shared.clone(),
                cursor_slot: Default::default(),
                importer: Default::default(),
                vaapi_dmabuf: false,
                hdr_offer: false,
                import_policy: Default::default(),
                raw_for_encoder: false,
                key: None,
                gives_way: false,
                gs_cursor: Default::default(),
            })),
            seat: Seat::Opener,
            beside_shared: false,
            keepalive: None,
            _portal: None,
            render_request: None,
            last_frame: None,
            on_silence: None,
        };
        Rig {
            parked: Some(parked),
            edge: Some(edge),
            cap,
        }
    }

    impl Rig {
        /// The loop thread's end: its wakeup sender goes with it.
        fn gone(mut self) -> Rig {
            self.edge = None;
            self
        }

        fn queue_frame(&self) {
            let frame = CapturedFrame {
                provenance: Default::default(),
                width: 1,
                height: 1,
                pts_ns: 1,
                format: PixelFormat::Bgrx,
                payload: FramePayload::Cpu(vec![0; 4]),
                cursor: None,
            };
            let mut q = self.cap.queue.lock().unwrap();
            q.push(frame, None, Instant::now());
        }
    }

    #[derive(Debug, PartialEq)]
    enum Latest {
        Frame,
        Idle,
        /// No frame, and the stall grace runs.
        Stalling,
        Stalled,
        /// Lost with the display still up.
        Lost,
        Ended,
    }

    fn latest(cap: &mut PortalCapturer) -> Latest {
        match cap.try_latest() {
            Ok(Some(_)) => Latest::Frame,
            Ok(None) if cap.stall_since.is_some() => Latest::Stalling,
            Ok(None) => Latest::Idle,
            Err(e) if e.downcast_ref::<crate::DisplayStillAlive>().is_some() => Latest::Lost,
            Err(e) if format!("{e}").contains("stalled") => Latest::Stalled,
            Err(e) if format!("{e}").contains("thread ended") => Latest::Ended,
            Err(e) => panic!("{e:#}"),
        }
    }

    /// A capture on `node`. The loop thread of one that gives way ends on its quit, after it
    /// noted in `order` whether the capture that ended it was still to link; or it ends never.
    fn on_node(node: u32, gives_way: bool, order: Option<Sender<bool>>) -> Rig {
        let mut r = rig(At::Streaming, false);
        r.cap.node_id = node;
        let core = r.cap.core.as_mut().expect("the stream");
        let own = Arc::get_mut(core).expect("its one viewer");
        let (ctl, quit) = ::pipewire::channel::channel();
        (own.gives_way, own.ctl) = (gives_way, Some(ctl));
        if let Some(order) = order {
            let closing = CloseOnExit(own.viewers.clone());
            let ends = move || {
                let _closing = closing;
                crate::pwinit::ensure_init();
                let main = ::pipewire::main_loop::MainLoopRc::new(None).expect("a loop");
                let stop = main.clone();
                let _quit = quit.attach(main.loop_(), move |ctl| {
                    if matches!(ctl, PwCtl::Quit) {
                        stop.quit();
                    }
                });
                main.run();
                let _ = order.send(share::still_to_link(node));
            };
            own.join = std::sync::Mutex::new(Some(std::thread::spawn(ends)));
        }
        r
    }

    fn enter(r: &Rig) -> Result<(), crate::CaptureTaken> {
        share::enter(r.cap.node_id, r.cap.core.as_ref().expect("the stream"))
    }

    fn opens(node: u32, gives_way: bool) -> Result<PortalCapturer> {
        let opts = crate::VirtualOutputOpts {
            gives_way,
            ..Default::default()
        };
        let knobs = crate::knobs::Knobs::default();
        PortalCapturer::from_virtual_output(None, node, None, Box::new(()), opts, knobs)
    }

    /// A capture that gives way opens on no node that another capture is on, and a running one
    /// ends as taken. It does not end for one that gives way too. A stream of another node keeps
    /// on.
    #[test]
    fn a_capture_that_gives_way_ends_for_another_on_its_node() {
        // No PipeWire node of any test in this process has these numbers.
        const NODE: u32 = 0xF1A7;
        let (ended, order) = channel();
        let mut room = on_node(NODE, true, Some(ended.clone()));
        let beside = on_node(NODE, true, Some(ended.clone()));
        let elsewhere = on_node(NODE + 1, true, Some(ended));
        for r in [&room, &beside, &elsewhere] {
            assert!(enter(r).is_ok());
        }
        assert_eq!(latest(&mut room.cap), Latest::Idle);

        let taken = |e: anyhow::Error| e.downcast_ref::<crate::CaptureTaken>().is_some();
        let other = opens(NODE, false).expect("an ordinary capture");
        let linked: Vec<bool> = order.try_iter().collect();
        assert_eq!(linked, [true; 2], "each ended before the other linked");
        assert!(room.cap.try_latest().is_err_and(taken));
        let first = room.cap.next_frame(crate::FirstFrame::Default);
        assert!(first.is_err_and(taken));
        let (ended, verdict) = (RecvTimeoutError::Disconnected, TimeoutVerdict::Provisional);
        let waited = (room.cap).next_frame_timed_out(ended, Duration::ZERO, verdict);
        assert!(waited.is_err_and(taken), "its thread ended in the wait");
        assert!(opens(NODE, true).is_err_and(taken));
        assert!(enter(&beside).is_err(), "not past the first look either");
        assert!(elsewhere.cap.core.as_ref().is_some_and(|c| c.running()));

        drop(other);
        assert!(!share::taken(NODE));
    }

    /// A session that joins opens no second link beside a stream that takes nobody else. A node
    /// with no stream, a shared one, or one that is about to be rebuilt refuses nobody.
    #[test]
    fn a_joiner_is_refused_beside_a_stream_that_is_not_shared() {
        // No PipeWire node of any test in this process has these numbers.
        const NODE: u32 = 0xF1B7;
        let owner = on_node(NODE, false, None);
        assert!(!share::unshared(NODE), "nothing streams it");
        assert!(enter(&owner).is_ok());
        let opts = crate::VirtualOutputOpts {
            share: true,
            joins: true,
            ..Default::default()
        };
        let knobs = crate::knobs::Knobs::default();
        let joiner =
            PortalCapturer::from_virtual_output(None, NODE, None, Box::new(()), opts, knobs);
        assert!(joiner.is_err_and(|e| e.is::<crate::NotShared>()));

        assert!(!share::unshared(NODE + 1));
        settle(&owner.cap.shared, At::Broken, false);
        assert!(!share::unshared(NODE), "its owner opens a new one");

        let mut shared = on_node(NODE + 1, false, None);
        let core = Arc::get_mut(shared.cap.core.as_mut().expect("the stream"));
        core.expect("its one viewer").key = Some(Default::default());
        assert!(enter(&shared).is_ok());
        assert!(!share::unshared(NODE + 1));
    }

    /// An ordinary open waits a bounded time for a stream that gives way and does not end, then
    /// goes on. It waits for the thread, whose capturer may be gone already.
    #[test]
    fn an_open_waits_a_bounded_time_for_a_capture_that_gives_way() {
        const NODE: u32 = 0xF1A9;
        let room = on_node(NODE, true, None);
        assert!(enter(&room).is_ok());
        let from = Instant::now();
        let mut other = on_node(NODE, false, None);
        assert!(enter(&other).is_ok());
        let waited = from.elapsed();
        assert!(
            waited >= share::MAKE_WAY && waited < share::MAKE_WAY * 3,
            "{waited:?}"
        );
        assert!(share::taken(NODE));
        assert_eq!(latest(&mut other.cap), Latest::Idle, "it gives way to none");

        drop(room);
        let from = Instant::now();
        assert!(enter(&on_node(NODE, false, None)).is_ok());
        assert!(from.elapsed() >= share::MAKE_WAY, "its thread runs on");

        let from = Instant::now();
        assert!(enter(&on_node(NODE + 1, false, None)).is_ok());
        assert!(from.elapsed() < share::MAKE_WAY / 2, "nothing to wait for");
    }

    /// `try_latest` once the stall grace has run out.
    fn latest_after_grace(cap: &mut PortalCapturer) -> Latest {
        cap.stall_since = Some(Instant::now() - Duration::from_secs(2));
        latest(cap)
    }

    #[derive(Debug, PartialEq)]
    enum First {
        Frame,
        Lost,
        NoBuffers,
        NoFormat,
        Ended,
    }

    const BUDGET: Duration = Duration::from_millis(300);

    /// The first-frame answer, and whether it waited out the budget.
    fn first(cap: &mut PortalCapturer) -> (First, bool) {
        let t0 = Instant::now();
        let first = match cap.frame_within(BUDGET, TimeoutVerdict::Conclusive) {
            Ok(_) => First::Frame,
            Err(e) => {
                let e = format!("{e}");
                if e.contains("zero-copy GPU import lost") {
                    First::Lost
                } else if e.contains("format negotiated but no buffers") {
                    First::NoBuffers
                } else if e.contains("format negotiation never completed") {
                    First::NoFormat
                } else if e.contains("thread ended before a frame") {
                    First::Ended
                } else {
                    panic!("{e}")
                }
            }
        };
        (first, t0.elapsed() >= BUDGET)
    }

    /// A stream opened beside a shared one that got no frame names that, once the full wait
    /// ran out; a truncated first attempt stays the ordinary, retried answer.
    #[test]
    fn no_frame_beside_a_shared_stream_is_the_taken_capture() {
        let mut rig = rig(At::Streaming, false);
        rig.cap.beside_shared = true;
        let taken = |verdict, cap: &mut PortalCapturer| {
            let e = cap.frame_within(BUDGET, verdict).err().expect("no frame");
            e.downcast_ref::<crate::SharedCaptureTaken>().is_some()
        };
        assert!(!taken(TimeoutVerdict::Provisional, &mut rig.cap));
        assert!(taken(TimeoutVerdict::Conclusive, &mut rig.cap));
    }

    /// Whether `wait_arrival` waits out a deadline with nothing queued.
    fn waits(cap: &mut PortalCapturer) -> bool {
        let t0 = Instant::now();
        cap.wait_arrival(t0 + Duration::from_millis(50));
        t0.elapsed() >= Duration::from_millis(50)
    }

    /// `try_latest`, past the grace, with the loop thread gone, `is_alive`, `wait_arrival`:
    /// a broken capture is lost before anything else, and with no pause of its own only
    /// `Streaming` is alive.
    #[test]
    fn the_tick_readers_answer_by_the_stream_state() {
        use At::*;
        use Latest::*;
        #[rustfmt::skip]
        let rows = [
            (Fresh,              Stalling, Stalled, Ended, false, true),
            (Fixated,            Stalling, Stalled, Ended, false, true),
            (Streaming,          Idle,     Idle,    Ended, true,  true),
            (Driving,            Idle,     Idle,    Ended, true,  true),
            (Paused,             Stalling, Stalled, Ended, false, true),
            (ErroredUnfixated,   Stalling, Stalled, Ended, false, true),
            (Errored,            Stalling, Stalled, Ended, false, true),
            (Broken,             Lost,     Lost,    Lost,  false, false),
            (BrokenErrored,      Lost,     Lost,    Lost,  false, false),
            (StreamingUnfixated, Idle,     Idle,    Ended, true,  true),
        ];
        for (at, now, after_grace, gone, alive, wait) in rows {
            let mut r = rig(at, false);
            assert_eq!(latest(&mut r.cap), now, "{at:?}");
            assert_eq!(latest_after_grace(&mut r.cap), after_grace, "{at:?}");
            assert_eq!(r.cap.is_alive(), alive, "{at:?}");
            assert_eq!(waits(&mut r.cap), wait, "{at:?}");
            assert_eq!(latest(&mut r.gone().cap), gone, "{at:?}");
        }
    }

    /// The `Paused` of a stream this capturer paused while it streamed is alive. A stream
    /// already out of `Streaming` when it paused is not, and a resume ends the excuse.
    #[test]
    fn only_its_own_pause_keeps_a_paused_stream_alive() {
        let mut r = rig(At::Streaming, false);
        r.cap.set_active(true);
        r.cap.set_active(false);
        r.cap.shared.report(StreamStatus::Paused);
        assert!(r.cap.is_alive(), "paused by its own set_active(false)");
        r.cap.set_active(true);
        assert!(!r.cap.is_alive(), "resumed and still Paused");

        let mut r = rig(At::Paused, false);
        r.cap.set_active(true);
        r.cap.set_active(false);
        assert!(!r.cap.is_alive(), "Paused before its own pause");
    }

    /// A queued frame is served unless the capture is broken, and ends the stall grace.
    #[test]
    fn a_queued_frame_outranks_all_but_a_broken_capture() {
        for (at, want) in [
            (At::Paused, Latest::Frame),
            (At::Errored, Latest::Frame),
            (At::Broken, Latest::Lost),
        ] {
            let mut r = rig(at, false);
            r.queue_frame();
            assert_eq!(latest(&mut r.cap), want, "{at:?}");
            assert_eq!(r.cap.stall_since, None, "{at:?}");
        }
    }

    /// A capturer whose loop thread finished is not alive, whatever the stream said last.
    #[test]
    fn a_finished_loop_thread_is_not_alive() {
        let mut r = rig(At::Streaming, false);
        r.parked = None;
        while r.cap.core.as_ref().unwrap().running() {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!r.cap.is_alive());
    }

    /// The first-frame wait: broken ends it at once, then a queued frame, then an errored
    /// stream at once, then the budget or the loop thread's end. The verdict follows the
    /// format, not the stream state.
    #[test]
    fn the_first_frame_wait_answers_by_the_stream_state() {
        use At::*;
        use First::*;
        #[rustfmt::skip]
        let rows = [
            (Fresh,              (NoFormat, true),   (Ended, false)),
            (Fixated,            (NoBuffers, true),  (Ended, false)),
            (Streaming,          (NoBuffers, true),  (Ended, false)),
            (Driving,            (NoBuffers, true),  (Ended, false)),
            (Paused,             (NoBuffers, true),  (Ended, false)),
            (ErroredUnfixated,   (NoFormat, false),  (NoFormat, false)),
            (Errored,            (NoBuffers, false), (NoBuffers, false)),
            (Broken,             (Lost, false),      (Lost, false)),
            (BrokenErrored,      (Lost, false),      (Lost, false)),
            (StreamingUnfixated, (NoFormat, true),   (Ended, false)),
        ];
        for (at, live, gone) in rows {
            assert_eq!(first(&mut rig(at, false).cap), live, "{at:?}");
            assert_eq!(first(&mut rig(at, false).gone().cap), gone, "{at:?}");
        }
        for (at, want) in [(Errored, Frame), (Broken, Lost), (Streaming, Frame)] {
            let mut r = rig(at, false);
            r.queue_frame();
            assert_eq!(
                first(&mut r.cap),
                (want, false),
                "{at:?} with a frame queued"
            );
        }
    }

    /// A first error that names a missing target costs the GPU offer nothing. Any other first
    /// error on an offer the compositor never took turns it off, whatever error follows.
    #[test]
    fn only_a_judged_offer_turns_the_gpu_lane_off() {
        const GONE: &str = "defined target not found";
        const GONE_0_4: &str = "target not found";
        const REFUSED: &str = "no more input formats";
        let rows: [(&[&str], &str, bool); 4] = [
            (&[GONE], "found no capture target", false),
            (&[GONE_0_4], "found no capture target", false),
            (&[REFUSED], "never accepted the dmabuf-only", true),
            (&[REFUSED, GONE], "never accepted the dmabuf-only", true),
        ];
        for (errors, want, off) in rows {
            let mut r = rig(At::Fresh, false);
            r.cap.shared.offer_gpu(true);
            for error in errors {
                r.cap.shared.report_error(error);
            }
            let answer = r.cap.frame_within(BUDGET, TimeoutVerdict::Conclusive);
            let answer = format!("{}", answer.err().expect("no frame"));
            assert!(answer.contains(want), "{errors:?}: {answer}");
            let ladder = r.cap.shared.health.ladder();
            assert_eq!(ladder.off(pf_zerocopy::Lane::Gpu), off, "{errors:?}");
        }
    }

    /// A silent node's first-frame wait asks the compositor to render every half second; a
    /// frame already queued is served without asking.
    #[test]
    fn a_silent_first_frame_asks_the_compositor_to_render() {
        let asked = Arc::new(AtomicU64::new(0));
        let counting = || {
            let asked = Arc::clone(&asked);
            Some(Box::new(move || {
                asked.fetch_add(1, Relaxed);
            }) as Box<dyn Fn() + Send>)
        };
        let budget = Duration::from_millis(1300);
        let mut r = rig(At::Streaming, false);
        r.cap.render_request = counting();
        assert!(r
            .cap
            .frame_within(budget, TimeoutVerdict::Provisional)
            .is_err());
        assert_eq!(asked.load(Relaxed), 2);
        let mut r = rig(At::Streaming, false);
        r.cap.render_request = counting();
        r.queue_frame();
        assert!(r
            .cap
            .frame_within(budget, TimeoutVerdict::Provisional)
            .is_ok());
        assert_eq!(asked.load(Relaxed), 2);
    }

    /// A stream that stops sending is reported once, and again only after a frame between.
    /// Neither a wait for the first frame nor a pause is a silence.
    #[test]
    fn a_silence_is_reported_once_per_frame_that_ends_it() {
        let reports = Arc::new(AtomicU64::new(0));
        let mut r = rig(At::Streaming, false);
        let count = Arc::clone(&reports);
        r.cap.on_silence = Some(Box::new(move || {
            count.fetch_add(1, Relaxed);
        }));
        assert_eq!(latest(&mut r.cap), Latest::Idle);
        assert_eq!(reports.load(Relaxed), 0, "no frame yet");
        for silences in 1..=2 {
            r.queue_frame();
            assert_eq!(latest(&mut r.cap), Latest::Frame);
            assert_eq!(latest(&mut r.cap), Latest::Idle);
            assert_eq!(reports.load(Relaxed), silences - 1, "a frame just came");
            r.cap.last_frame = Some(Instant::now() - super::SILENT_AFTER);
            assert_eq!(latest(&mut r.cap), Latest::Idle);
            assert_eq!(latest(&mut r.cap), Latest::Idle);
            assert_eq!(reports.load(Relaxed), silences);
        }
        r.cap.last_frame = Some(Instant::now() - super::SILENT_AFTER);
        r.cap.set_active(false);
        r.cap.set_active(true);
        settle(&r.cap.shared, At::Streaming, false);
        assert_eq!(latest(&mut r.cap), Latest::Idle);
        assert_eq!(reports.load(Relaxed), 2, "a pause is no silence");
    }

    /// HDR metadata follows the fixated transfer function.
    #[test]
    fn colour_follows_the_fixated_format() {
        let hdr = |at, hdr| rig(at, hdr).cap.colour().hdr_meta.is_some();
        assert!(hdr(At::Streaming, true));
        assert!(hdr(At::Paused, true));
        assert!(!hdr(At::Streaming, false));
        assert!(!hdr(At::Fresh, true));
    }
}
