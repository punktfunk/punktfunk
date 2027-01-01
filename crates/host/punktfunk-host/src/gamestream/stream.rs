//! GameStream video data plane.
//!
//! On RTSP PLAY the client pings [`VIDEO_PORT`]; we learn that UDP endpoint and run
//! capture → encode → [`VideoPacketizer`] → UDP. Source is a compositor virtual output
//! (`PUNKTFUNK_VIDEO_SOURCE=virtual`, the default), portal PipeWire (`portal`), or a
//! synthetic test pattern (any other value).
//!
//! Runs on its own native thread. Encode, FEC packetize, and paced send are
//! separate threads joined by depth-2 queues. Game lifetime:
//! `design/session-game-lifetime.md`.

use super::video::{FrameType, VideoPacketizer};
use super::{SessionKind, VIDEO_PORT};
use crate::capture::{self, Capturer, FastSyntheticCapturer};
use crate::encode::{self, Codec};
use crate::encode_recovery::{
    count_capture_loss, follow_source_mode, grab_frame, keyframe_coalesce_window, on_submit_error,
    rebuild_after_capture_loss, reset_stalled_encoder, run_parked_stage, CaptureLossRebuild,
    EncoderWatchdog, KeyframeGate, RebuildBudget, SourceAsks, SourceFollow,
};
use crate::session_launch::PadsAsk;
use crate::session_plan::{
    encoder_bps_for_budget, open_session_encoder, settled_within, WireFraming,
};
use crate::session_status::session_client_label;
use crate::vdisplay::{AppKind, OwnGamescope};
use anyhow::{Context, Result};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Negotiated video parameters from the RTSP ANNOUNCE.
#[derive(Clone)]
pub struct StreamConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub packet_size: usize,
    pub bitrate_kbps: u32,
    pub codec: Codec,
    /// 4:4:4 only for a PyroWave client that asked (`chromaSamplingType=1`); else 4:2:0.
    pub chroma: encode::ChromaFormat,
    /// Client's `x-nv-vqos[0].fec.minRequiredFecPackets` — parity floor per FEC block.
    pub min_fec: u8,
    /// Client asked for HDR (`dynamicRangeMode != 0`) and the host can deliver it.
    /// Encoder picks Main10 from the captured (P010) format. Always `false` on SDR hosts.
    pub hdr: bool,
    /// The depth of the stream while it is SDR: 10 only for a client that asked for HDR, off a
    /// source that has the bits or is widened to them. [`Self::bit_depth`] is the stream's.
    pub sdr_bit_depth: u8,
    /// Whether the kept display this stream goes back to is lit in HDR, while a game runs on it
    /// ([`crate::session_launch::kept_range`]).
    pub kept_hdr: Option<bool>,
    /// Client's `x-nv-video[0].videoEncoderSlicesPerFrame`, the session's slice count. Hardware
    /// TV decoders wedge on multi-slice AUs they did not request. Absent ⇒ 1.
    pub slices: u32,
    /// Client's `x-nv-video[0].maxNumReferenceFrames` is 1: its decoder cannot invalidate
    /// references, and Moonlight on Android rewrites the H.264 SPS to one reference.
    pub single_reference: bool,
    /// Client echoed `SS_ENC_VIDEO`; shards are AES-128-GCM-sealed under the `/launch` rikey.
    /// Only true when the host advertised the bit (`rtsp::gs_encryption_offer`).
    pub encrypt_video: bool,
    /// The range the client's `encoderCscMode` asked for, one bit for SDR and HDR alike.
    pub studio_asked: crate::session_plan::StudioAsk,
    /// The encode resolution ANNOUNCE negotiated against. Every capture and encoder open of the
    /// session uses it, so an Encoder-row change applies at the next session.
    pub encoder: Arc<encode::Resolved>,
    /// The device's screen is a host monitor. The stream thread sets it once from the paired
    /// certificate's pick; ANNOUNCE knows no device and leaves it `false`.
    pub mirrored: bool,
    /// The native session whose display this stream shares, set at PLAY. Its picture is fitted
    /// into this config's size.
    pub joined: Option<super::GsJoin>,
}

impl StreamConfig {
    /// Bits per sample. A stream that leaves HDR for its display drops to its SDR depth.
    pub(super) fn bit_depth(&self) -> u8 {
        if self.hdr {
            10
        } else {
            self.sdr_bit_depth
        }
    }

    /// Whether the stream's own display is lit in HDR: as a kept one is, else in the stream's
    /// range. An SDR stream can come off a display lit in HDR.
    pub(super) fn display_hdr(&self) -> bool {
        self.kept_hdr.unwrap_or(self.hdr)
    }
}

/// The negotiated values without the resolution's probe cells, for the log lines.
impl std::fmt::Debug for StreamConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamConfig")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("fps", &self.fps)
            .field("packet_size", &self.packet_size)
            .field("bitrate_kbps", &self.bitrate_kbps)
            .field("codec", &self.codec)
            .field("chroma", &self.chroma)
            .field("min_fec", &self.min_fec)
            .field("hdr", &self.hdr)
            .field("bit_depth", &self.bit_depth())
            .field("kept_hdr", &self.kept_hdr)
            .field("slices", &self.slices)
            .field("single_reference", &self.single_reference)
            .field("encrypt_video", &self.encrypt_video)
            .field("studio_asked", &self.studio_asked)
            .field("joined", &self.joined.as_ref().map(|(mode, _)| mode))
            .finish_non_exhaustive()
    }
}

/// Pooled capturer plus the four reuse keys: HDR-ness, metadata-cursor mode (both fixed at
/// PipeWire negotiation), full range, and the monitor the device streams (`None` = portal's
/// pick). A mismatch needs a fresh screencast session. The monitor is live — without it a
/// reconnect keeps the previous screen (`design/per-monitor-portal-capture.md`).
pub type PooledCapturer = (Box<dyn Capturer>, bool, bool, bool, Option<String>);

/// Slot for the persistent screen capturer, shared with the control plane and reused across
/// streams so a reconnect doesn't open a second (conflicting) screencast session.
pub type CapturerSlot = Arc<std::sync::Mutex<Option<PooledCapturer>>>;

/// A pending client reference-frame-invalidation range (lost `firstFrame..=lastFrame`), set by the
/// control plane and drained by the video thread (see [`GsState::rfi_range`](crate::gamestream::GsState::rfi_range)).
pub type RfiSlot = Arc<std::sync::Mutex<Option<(i64, i64)>>>;

/// Game-lifetime wiring spent by the stream thread (`design/session-game-lifetime.md`).
/// The control plane builds these from live `GsState` at RTSP PLAY; they only exist together.
pub struct GameLifetime {
    /// [`crate::gamestream::GsState::quit`]: a decision may end the game; a drop gets a reconnect window.
    pub quit: Arc<AtomicBool>,
    /// [`super::GsState::preempted`]: the stop flag admission raises on a steal.
    pub preempted: Arc<AtomicBool>,
    /// The launch's row in the display table ([`super::GsState::hold`]), which the stream
    /// registers with its display. `None` on a resume.
    pub hold: std::sync::Mutex<Option<crate::vdisplay::admission::Reservation>>,
    /// Paired client's cert fingerprint; only it can reclaim the launch. `None` if unread.
    pub fingerprint: Option<String>,
    /// The profile the session plays as ([`super::nvhttp::owner_profile`]).
    pub profile: Option<crate::events::ProfileRef>,
    /// The client may still play here ([`super::nvhttp::owner_access`]).
    pub access: crate::vdisplay::Access,
    /// Launching peer's source IP ([`super::LaunchSession::peer_ip`]). Bound when the video
    /// thread learns its UDP endpoint so an off-path LAN peer cannot win the race. `None` = open.
    pub owner_ip: Option<std::net::IpAddr>,
    /// Session A/V ping payload — the half of the endpoint guard a shared-address peer cannot forge.
    pub av_ping: [u8; super::AV_PING_LEN],
    /// What the session's pads are built as: an emulator's players are bound to them.
    pub(crate) pads: SessionKind,
    pub on_game_exit: super::OnSessionLost,
}

impl GameLifetime {
    /// Keep the pads `feed` saw for the device's next emulator launch
    /// ([`crate::emulators::remember_pads`]). Pads built as a game's controller say nothing of
    /// what the device brings.
    fn remember_pads(&self, feed: &crate::pad_feed::PadFeed) {
        if let Some(device) = self.fingerprint.as_deref().filter(|_| !self.pads.pinned) {
            crate::emulators::remember_pads(device, &feed.seen());
        }
    }
}

/// The handles this session's loop keeps current: what `GET /status` and the console's cards
/// read while it streams, and the source's poke for the control thread. Snapshotting them at
/// launch would freeze the bitrate at the client's ask and leave the capture card empty.
struct LiveTelemetry {
    bitrate_kbps: Arc<std::sync::atomic::AtomicU32>,
    capture_health: Arc<std::sync::Mutex<Option<pf_capture::CaptureHealth>>>,
    /// [`super::GsState::video_poke`], set from every source the loop runs.
    poke: crate::capture::PokeSlot,
}

/// Spawn the video stream thread (idempotent via `running`). Stops when `running` clears.
/// `force_idr` is set by the control stream on a client recovery request, and `video_poke`
/// ends the loop's wait for it; `video_cap` holds the persistent capturer the thread borrows
/// for the stream's duration. The thread is tracked on `media`, for `/resume` and the next
/// `/launch` to wait on.
#[allow(clippy::too_many_arguments)]
pub fn start(
    cfg: StreamConfig,
    app: Option<super::apps::AppEntry>,
    running: Arc<AtomicBool>,
    force_idr: Arc<AtomicBool>,
    rfi_range: RfiSlot,
    loss: Arc<super::GsLossStats>,
    video_hdr: super::VideoHdr,
    video_poke: crate::capture::PokeSlot,
    // Session rikey, only when `cfg.encrypt_video`. Not a `StreamConfig` field: that
    // struct is `Debug`-logged at stream start.
    gcm_key: Option<[u8; 16]>,
    video_cap: CapturerSlot,
    stats: Arc<crate::stats_recorder::StatsRecorder>,
    on_lost: super::OnSessionLost,
    media: &super::MediaThreads,
    // Input tallies the control loop bumps; this thread clears them and hands them to the
    // registry, which is what `session.ended` reports.
    counters: Arc<crate::session_status::SessionCounters>,
    life: GameLifetime,
) {
    let audio = media.new_session_audio();
    let threads = media.clone();
    match std::thread::Builder::new()
        .name("punktfunk-video".into())
        .spawn(move || {
            pf_frame::thread_qos::boost_thread_priority(true);
            // Hold even for video-only viewers — plane parity with native `LiveSessionGuard`.
            let _sleep = crate::sleep_inhibit::hold();
            tracing::info!(?cfg, "video stream starting");
            // Before `run`: `run` launches the app, and the title's wrapper keys on this marker.
            // RTSP carries no device name, so the console's label for the paired certificate
            // is the only name there is; empty for a device nobody has named.
            let client_label = life
                .fingerprint
                .as_deref()
                .and_then(|fp| crate::gamestream::load_client_labels().get(fp).cloned())
                .unwrap_or_default();
            let stream_marker = crate::stream_marker::announce(crate::stream_marker::StreamInfo {
                width: cfg.width,
                height: cfg.height,
                refresh_hz: cfg.fps,
                hdr: cfg.hdr,
                client: client_label.clone(),
                fingerprint: life.fingerprint.clone(),
                launch: app.as_ref().map(|a| a.title.clone()),
                plane: crate::events::Plane::Gamestream,
                preset: None,
                profile: life.profile.clone(),
            });
            let event_client = crate::events::ClientRef {
                name: client_label.clone(),
                fingerprint: life.fingerprint.clone(),
                plane: crate::events::Plane::Gamestream,
                preset: None,
                profile: life.profile.clone(),
            };
            crate::events::emit(crate::events::EventKind::ClientConnected {
                client: event_client.clone(),
            });
            // This plane's session in the registry the management API acts on: it is what
            // gives the console a session id, and with it a per-session stop and keyframe
            // instead of only the host-wide one. `stop` is read by the loop below.
            let lifecycle = crate::lifecycle::Lifecycle::with_quit(life.quit.clone());
            lifecycle.enter(crate::lifecycle::Phase::Streaming);
            // Only `/cancel` raises this plane's quit, on a person's word: it counts from here.
            lifecycle.first_frame();
            let stop = lifecycle.stop_flag().clone();
            let live = LiveTelemetry {
                bitrate_kbps: Arc::new(std::sync::atomic::AtomicU32::new(cfg.bitrate_kbps)),
                capture_health: Arc::new(std::sync::Mutex::new(None)),
                poke: video_poke,
            };
            // The control loop bumps these without a session handle, so they are cleared
            // here rather than made fresh: the summary must not carry the last session's input.
            counters.reset();
            // The control thread finds this row within a tick and takes its `grants` as the
            // mask its input filter reads, with the owner's record as `ceiling` and deadline.
            let controls = crate::session_status::SessionControls {
                fingerprint: life.fingerprint.clone(),
                profile: life.profile.clone(),
                muted: audio.muted.clone(),
                ..crate::session_status::SessionControls::open()
            };
            let live_session =
                crate::session_status::register(crate::session_status::Registration {
                    mode: Arc::new(std::sync::atomic::AtomicU64::new(
                        crate::session_status::pack_mode(cfg.width, cfg.height, cfg.fps),
                    )),
                    bitrate_kbps: live.bitrate_kbps.clone(),
                    codec: cfg.codec,
                    // Shares this plane's "the end was deliberate" flag, so an operator stop
                    // reads here exactly as `/cancel` does.
                    life: lifecycle.clone(),
                    force_idr: force_idr.clone(),
                    client: session_client_label(life.fingerprint.as_deref(), life.owner_ip),
                    client_name: (!client_label.is_empty()).then(|| client_label.clone()),
                    plane: crate::events::Plane::Gamestream,
                    hdr: cfg.hdr,
                    ttff_ms: Arc::new(std::sync::atomic::AtomicU32::new(0)),
                    last_resize_ms: Arc::new(std::sync::atomic::AtomicU32::new(0)),
                    // The title starts after this row is up, and is named on it then
                    // (`session_status::publish_gamestream_game`).
                    game: None,
                    capture_health: live.capture_health.clone(),
                    join: cfg.joined.is_some(),
                    controls: controls.clone(),
                    bit_depth: cfg.bit_depth(),
                    chroma: cfg.chroma,
                    counters: counters.clone(),
                    // The launch owner's address: what the console pairs with a native
                    // session sharing the same client.
                    peer: life.owner_ip,
                });
            // Released when the closure exits so idle clocks are not pinned between sessions.
            #[cfg(target_os = "linux")]
            let _clock_pin = crate::gpuclocks::session_pin();
            let result = run(
                cfg,
                app.as_ref(),
                &running,
                &stop,
                &force_idr,
                &rfi_range,
                &loss,
                &video_hdr,
                gcm_key,
                &video_cap,
                &stats,
                &on_lost,
                &live,
                &life,
                &lifecycle,
                &controls,
                &audio.sink,
                live_session.id,
                &threads,
            );
            // Clean return is a stop; error is `error`. Compat has no typed close code.
            let reason = match &result {
                Ok(()) => crate::events::DisconnectReason::Quit,
                Err(_) => crate::events::DisconnectReason::Error,
            };
            // Why `session.ended` says it ended. The first reason wins, so an operator stop
            // keeps its own.
            lifecycle.end(match &result {
                Ok(()) => crate::events::SessionEndReason::HostEnded,
                Err(_) => crate::events::SessionEndReason::HostError,
            });
            if let Err(e) = result {
                tracing::error!(error = %format!("{e:#}"), "video stream failed");
            }
            // `session.ended`, then the stream marker, then `client.disconnected`. Native emits
            // its disconnect from the connection task, so there it can come first.
            drop(live_session);
            running.store(false, Ordering::SeqCst);
            *video_hdr.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *live.poke.lock().unwrap_or_else(|e| e.into_inner()) = None;
            drop(stream_marker);
            crate::events::emit(crate::events::EventKind::ClientDisconnected {
                client: event_client,
                reason,
            });
            life.remember_pads(&controls.pads);
            tracing::info!("video stream stopped");
        }) {
        Ok(thread) => media.track(thread),
        Err(e) => tracing::warn!(error = %e, "video thread did not start"),
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    mut cfg: StreamConfig,
    app: Option<&super::apps::AppEntry>,
    running: &Arc<AtomicBool>,
    // Set by `DELETE /session/{id}`: this one session, not the whole host.
    stop: &AtomicBool,
    force_idr: &AtomicBool,
    rfi_range: &std::sync::Mutex<Option<(i64, i64)>>,
    loss: &super::GsLossStats,
    video_hdr: &std::sync::Mutex<Option<pf_frame::HdrMeta>>,
    gcm_key: Option<[u8; 16]>,
    video_cap: &std::sync::Mutex<Option<PooledCapturer>>,
    stats: &Arc<crate::stats_recorder::StatsRecorder>,
    on_lost: &super::OnSessionLost,
    live: &LiveTelemetry,
    life: &GameLifetime,
    lifecycle: &crate::lifecycle::Lifecycle,
    controls: &crate::session_status::SessionControls,
    // The audio thread names its sink here, for a session that joins this display.
    audio_sink: &Arc<std::sync::Mutex<Option<String>>>,
    // This session's row in the registry, which names the game.
    session: u64,
    // The send threads are tracked here, beside this thread.
    media: &super::MediaThreads,
) -> Result<()> {
    pf_frame::session_tuning::on_hot_thread();
    // Every source below resolves the compositor, which cancels a pending Game Mode hand-back.
    let _gamescope_hold = crate::compositor_route::GamescopeHold::new(lifecycle.clone());
    // Reject an out-of-range mode before allocating capture/encode buffers.
    encode::validate_dimensions(cfg.codec, cfg.width, cfg.height)
        .context("client-requested video mode")?;
    let sock = UdpSocket::bind(("0.0.0.0", VIDEO_PORT)).context("bind video UDP")?;
    // QoS is after `connect` — Windows qWAVE derives the flow from the connected 5-tuple.
    punktfunk_core::transport::grow_socket_buffers(&sock);
    tracing::info!(
        port = VIDEO_PORT,
        "video: awaiting client ping to learn endpoint"
    );
    let ending = || session_over(running, stop);
    let Some(client) = client_endpoint(&sock, life, &ending)? else {
        // `stop` ends this session alone. `on_lost` clears its launch and its audio too.
        if stop.load(Ordering::SeqCst) {
            on_lost();
        }
        return Ok(());
    };
    sock.connect(client)
        .context("connect client video endpoint")?;
    // Guard keeps the Windows qWAVE flow alive for this function's scope (the stream).
    let _qos_flow = punktfunk_core::transport::set_media_qos(
        &sock,
        punktfunk_core::transport::MediaClass::Video,
    );
    tracing::info!(%client, "video: client endpoint learned");
    let client_label = client.ip().to_string();
    // The Moonlight cert names the device whose screen this stream opens.
    let device = GsDevice::of(life);
    // Decided once: every plan of this stream, and the pooled capturer's key, read this pick.
    let screen = crate::vdisplay::resolve_screen(device.fp, None);
    cfg.mirrored = crate::vdisplay::mirrors(&screen.target);
    let monitor = (cfg.mirrored.then(|| screen.target.clone()))
        .and_then(crate::vdisplay::policy::DisplayTarget::into_monitor);
    // The monitor the stream mirrors now: a policy that names another one moves it.
    let monitor = std::cell::RefCell::new(monitor);

    // Not pooled: a reconnect at a different resolution needs a freshly-sized output.
    if pf_host_config::config().video_source.as_deref() == Some("virtual") {
        // `_held` outlives the source: prep is undone after the display is gone.
        let (launch, _held) =
            prepare_gs_launch(&cfg, app, &client_label, controls, life, lifecycle, running);
        // Kept for the rebuild, which re-opens the source after the launch has started.
        let command = launch.command().map(str::to_owned);
        // Re-runnable: the encode loop calls it again on a mid-stream capture loss.
        let GsSource {
            mut capturer,
            frame,
            encoder,
            compositor,
            route: gamescope_route,
            landed,
            #[cfg(target_os = "linux")]
            lease,
        } = open_gs_virtual_source(&cfg, app, command.as_deref(), life, true, &device, &ending)?;
        cfg.encoder = encoder;
        // GameStream holds a real display; without this, Windows `admit` budgets cannot see it.
        // The launch's row takes the display, or a resume adds an anonymous one. A joiner's row
        // is the owner's display at the owner's mode. Dropped at the end of `run`.
        let (row_mode, row_display) = match &cfg.joined {
            Some((mode, display)) => (*mode, display.clone()),
            None => (
                (cfg.width, cfg.height, cfg.fps),
                crate::vdisplay::admission::LiveDisplay {
                    compositor: Some(compositor),
                    route: gamescope_route.clone(),
                    isolation: None,
                    audio_sink: audio_sink.clone(),
                    hdr: cfg.display_hdr(),
                    format: crate::vdisplay::admission::shares_capture(Some(compositor))
                        .then(|| sample_format(&cfg)),
                    monitor: monitor.borrow().clone(),
                },
            ),
        };
        let label = "gamestream".to_string();
        let _admission_guard = match life.hold.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(hold) => hold.register(row_mode, label, row_display, None),
            None => crate::vdisplay::admission::register(
                None,
                row_mode,
                life.preempted.clone(),
                label,
                row_display,
                None,
            ),
        };
        tracing::info!(
            ?compositor,
            app = ?app.map(|a| &a.title),
            w = cfg.width,
            h = cfg.height,
            "video source: virtual display (native client resolution)"
        );
        let _game_life = start_gs_launch(launch, &landed, session);
        // The output the stream captures now, for a re-attach after a loss that leaves it up.
        #[cfg(target_os = "linux")]
        let attached = std::cell::RefCell::new((compositor, gamescope_route.clone(), lease));
        // A handed-back keepalive re-attaches to its output: on KWin every create is a new
        // virtual output, and a burst of them wedges the compositor. `None` re-detects the live
        // compositor so a Desktop↔Game switch is followed. WxH is locked at ANNOUNCE. A miss of
        // the first frame fails the pass, which the capture-loss budget retries.
        let rebuild = |keepalive: Option<Box<dyn Send>>| {
            if let Some(keepalive) = keepalive {
                #[cfg(target_os = "linux")]
                {
                    let (c, route, lease) = attached.borrow().clone();
                    let lease = lease.context("no output to re-attach to")?;
                    let output = lease.into_output(keepalive);
                    let painted = device.pointer_painted.get();
                    let opened = gs_capture_output(output, &cfg, c, route.as_ref(), painted);
                    return match opened.and_then(|mut capturer| {
                        let frame = capturer
                            .next_frame(pf_capture::FirstFrame::Default)
                            .context("first frame")?;
                        Ok((capturer, frame))
                    }) {
                        Ok((capturer, frame)) => {
                            tracing::info!(
                                "gamestream: capture loss — re-attached to the live output, no \
                                 new display"
                            );
                            let blend = gs_cursor_blend(c, route.as_ref(), &cfg, painted);
                            Ok((capturer, blend, frame))
                        }
                        Err(e) => {
                            tracing::warn!(error = %format!("{e:#}"),
                                "gamestream: re-attach to the live output failed — creating another");
                            Err(e)
                        }
                    };
                }
                #[cfg(not(target_os = "linux"))]
                {
                    drop(keepalive);
                    anyhow::bail!("no output to re-attach to");
                }
            }
            let s = open_gs_virtual_source(
                &cfg,
                app,
                command.as_deref(),
                life,
                false,
                &device,
                &ending,
            )?;
            // A native client joining this display next finds it where it moved.
            crate::vdisplay::admission::publish_display(
                &life.preempted,
                s.compositor,
                s.route.clone(),
                cfg.display_hdr(),
                sample_format(&cfg),
                monitor.borrow().clone(),
            );
            let painted = device.pointer_painted.get();
            let blend = gs_cursor_blend(s.compositor, s.route.as_ref(), &cfg, painted);
            #[cfg(target_os = "linux")]
            {
                *attached.borrow_mut() = (s.compositor, s.route, s.lease);
            }
            Ok((s.capturer, blend, s.frame))
        };
        // The new display comes up beside the one that streams, which goes once it is replaced.
        // A compositor that sends no pointer beside the picture has none to paint in.
        #[cfg(target_os = "linux")]
        let repaint = || {
            let sends_it = attached.borrow().0.pointer().carries_metadata();
            if !sends_it || device.pointer_painted.replace(true) {
                return Ok(None);
            }
            let old = device.shown.get();
            device.replaces.set(old);
            let source = rebuild(None);
            device.replaces.set(None);
            let retired = old.filter(|g| device.shown.get() != Some(*g));
            Ok(Some((source?, retired)))
        };
        #[cfg(target_os = "linux")]
        let repaint: Option<GsRepaint<'_>> = Some(&repaint);
        #[cfg(not(target_os = "linux"))]
        let repaint: Option<GsRepaint<'_>> = None;
        // What the mirror followed when the screen news was last read. A Moonlight device
        // chooses no screen itself, and joins no other device's monitor.
        let followed = std::cell::RefCell::new(None::<(u64, crate::vdisplay::Followed)>);
        let follow = || {
            let news = crate::vdisplay::screen_news();
            let mut followed = followed.borrow_mut();
            if followed.as_ref().is_some_and(|(seen, _)| *seen == news) {
                return Ok(None);
            }
            let now = crate::vdisplay::Followed::now(device.fp, false, &life.preempted);
            let Some((_, was)) = followed.replace((news, now.clone())) else {
                return Ok(None);
            };
            let Some(from) = monitor.borrow().clone() else {
                return Ok(None);
            };
            let Some(to) = was.moved(&now, false, &from) else {
                return Ok(None);
            };
            tracing::info!(%from, %to, "gamestream: the streamed monitor moved — opening it");
            let old = device.shown.get();
            device.replaces.set(old);
            device.moves.set(Some((from.clone(), to.clone())));
            *monitor.borrow_mut() = Some(to);
            let source = rebuild(None);
            device.replaces.set(None);
            device.moves.set(None);
            match source {
                Ok(source) => {
                    let retired = old.filter(|g| device.shown.get() != Some(*g));
                    Ok(Some((source, retired)))
                }
                Err(e) => {
                    #[cfg(target_os = "linux")]
                    let compositor = attached.borrow().0;
                    // The policy write or the open aimed absolute input at the other monitor.
                    crate::vdisplay::aim_input_at(compositor, &from);
                    *monitor.borrow_mut() = Some(from);
                    // The next news asks again.
                    *followed = Some((news, was));
                    Err(e)
                }
            }
        };
        return stream_body(
            &mut capturer,
            frame,
            Some(&rebuild),
            repaint,
            Some(&follow),
            gs_cursor_blend(compositor, gamescope_route.as_ref(), &cfg, false),
            &sock,
            cfg.clone(),
            running,
            stop,
            force_idr,
            rfi_range,
            loss,
            video_hdr,
            gcm_key,
            stats,
            &client_label,
            on_lost,
            live,
            media,
        );
    }

    // A stream of an existing monitor holds no row in the display table.
    drop(life.hold.lock().unwrap_or_else(|e| e.into_inner()).take());
    // Reuse gated on HDR + cursor mode + range + pin. Depth is a PipeWire-negotiation property;
    // mismatch needs a fresh session. The pointer follows the compositor that is up now.
    #[cfg(target_os = "linux")]
    let metadata_cursor =
        match crate::vdisplay::compositor_for_kind(crate::vdisplay::detect_active_session().kind) {
            Some(c) => host_composites_metadata_cursor(c, &cfg, false),
            None => blend_capable_metadata_cursor(&cfg),
        };
    #[cfg(not(target_os = "linux"))]
    let metadata_cursor = blend_capable_metadata_cursor(&cfg);
    // The device's monitor: without it, Moonlight gets whichever head the portal hands back.
    #[cfg(target_os = "linux")]
    let pinned = screen.target.into_monitor();
    #[cfg(not(target_os = "linux"))]
    let pinned: Option<String> = None;
    // The range the encoder signals, which a mirror's YUV converts must write.
    let full_range = {
        let plan = gs_session_plan(&cfg, metadata_cursor);
        plan.full_range(plan.hdr, plan.bit_depth)
    };
    let pooled = match video_cap.lock().unwrap_or_else(|e| e.into_inner()).take() {
        Some((c, was_hdr, was_meta, was_full, ref was_pin))
            if was_hdr == cfg.hdr
                && was_meta == metadata_cursor
                && was_full == full_range
                && *was_pin == pinned =>
        {
            Some(c)
        }
        Some((c, was_hdr, was_meta, was_full, was_pin)) => {
            tracing::info!(
                was_hdr,
                want_hdr = cfg.hdr,
                was_metadata_cursor = was_meta,
                want_metadata_cursor = metadata_cursor,
                was_full_range = was_full,
                want_full_range = full_range,
                was_monitor = was_pin.as_deref().unwrap_or("<portal's pick>"),
                want_monitor = pinned.as_deref().unwrap_or("<portal's pick>"),
                "video source: pooled capturer depth/cursor-mode/monitor mismatch — opening a \
                 fresh screencast session"
            );
            drop(c);
            None
        }
        None => None,
    };
    let portal = pf_host_config::config().video_source.as_deref() == Some("portal");
    let open = |metadata_cursor: bool| -> Result<Box<dyn Capturer>> {
        if !portal {
            tracing::info!("video source: synthetic test pattern");
            return Ok(Box::new(FastSyntheticCapturer::new(cfg.width, cfg.height)));
        }
        #[cfg(target_os = "linux")]
        if let Some(connector) = pinned.as_deref() {
            tracing::info!(
                hdr = cfg.hdr,
                metadata_cursor,
                monitor = connector,
                "video source: mirroring the pinned monitor (portal source, host pin)"
            );
            return open_gs_mirror_source(connector, &cfg, metadata_cursor)
                .with_context(|| format!("mirror the pinned monitor {connector:?}"));
        }
        tracing::info!(
            hdr = cfg.hdr,
            metadata_cursor,
            "video source: portal desktop capture"
        );
        capture::open_portal_monitor(cfg.hdr, metadata_cursor, full_range, &cfg.encoder)
            .context("open portal capturer")
    };
    let mut capturer: Box<dyn Capturer> = match pooled {
        Some(c) => {
            tracing::info!("video source: reusing capturer");
            c
        }
        None => open(metadata_cursor)?,
    };
    // Whether the capture that streams sends the pointer beside the picture, for the pool's key.
    let sends_pointer = std::cell::Cell::new(metadata_cursor);
    let asked = std::cell::Cell::new(false);
    let repaint = || {
        if asked.replace(true) {
            return Ok(None);
        }
        let mut painted = open(false)?;
        if let Some(feed) = painted.feed() {
            feed.set_active(true);
        }
        let frame = painted
            .next_frame(pf_capture::FirstFrame::Default)
            .context("first frame")?;
        sends_pointer.set(false);
        Ok(Some(((painted, false, frame), None)))
    };
    let repaint: Option<GsRepaint<'_>> = if portal { Some(&repaint) } else { None };
    if let Some(feed) = capturer.feed() {
        feed.set_active(true);
    }
    // Portal/synthetic: no virtual output to re-detect.
    let first = capturer.next_frame(pf_capture::FirstFrame::Default);
    let result = first.context("capture first frame").and_then(|frame| {
        stream_body(
            &mut capturer,
            frame,
            None,
            repaint,
            None,
            metadata_cursor,
            &sock,
            cfg.clone(),
            running,
            stop,
            force_idr,
            rfi_range,
            loss,
            video_hdr,
            gcm_key,
            stats,
            &client_label,
            on_lost,
            live,
            media,
        )
    });
    if let Some(feed) = capturer.feed() {
        feed.set_active(false);
    }
    // Portal terminal states are sticky and this path has no rebuild. Re-pooling a dead
    // capturer wedges the next connect; drop it and pay one fresh screencast session.
    if result.is_ok() && capturer.is_alive() {
        *video_cap.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((capturer, cfg.hdr, sends_pointer.get(), full_range, pinned));
    } else {
        tracing::info!(
            stream_failed = result.is_err(),
            capturer_alive = capturer.is_alive(),
            "video source: retiring the pooled capturer — the next stream opens a fresh screencast \
             session"
        );
    }
    result
}

/// Whether a Moonlight session is over: `running` clears on `/cancel`, TEARDOWN, a steal and a
/// lost client, and `stop` rises when the session's own row is ended.
fn session_over(running: &AtomicBool, stop: &AtomicBool) -> bool {
    !running.load(Ordering::SeqCst) || stop.load(Ordering::SeqCst)
}

/// Wait on the video port for the client's first ping, which names where this session's video
/// goes. `None` when the session `ended` first: `run` then returns and the port is free.
fn client_endpoint(
    sock: &UdpSocket,
    life: &GameLifetime,
    ended: &dyn Fn() -> bool,
) -> Result<Option<std::net::SocketAddr>> {
    let ping = &life.av_ping;
    match super::learn_client_endpoint_until(sock, "video", life.owner_ip, ping, ended) {
        Ok(client) => Ok(Some(client)),
        Err(_) if ended() => Ok(None),
        Err(e) => Err(e),
    }
}

/// A Moonlight session's launch, before its source opens; blocking. What launches is the
/// `/launch` entry resolved against the host's library, with the entry's own `apps.json` prep,
/// then its library entry's when that entry is what launches: a hidden title's steps don't run.
/// RTSP carries no device name, so the peer IP labels it. Moonlight has no resume, so a relaunch
/// is what reprieves the leftover game. A wait for the title's download stops with the session,
/// however it ends ([`session_over`]), and nothing starts. An emulator is bound to the pads the
/// control thread puts on the session's feed. The title's audio rule stands until the second
/// value drops, which also undoes prep.
fn prepare_gs_launch(
    cfg: &StreamConfig,
    app: Option<&super::apps::AppEntry>,
    client_label: &str,
    controls: &crate::session_status::SessionControls,
    life: &GameLifetime,
    lifecycle: &crate::lifecycle::Lifecycle,
    running: &AtomicBool,
) -> (crate::session_launch::SessionLaunch, impl Sized + use<>) {
    let target = resolve_gs_app(app);
    let mut prep = app.map(|a| a.prep.clone()).unwrap_or_default();
    let launched = target.as_ref().and_then(|t| t.game.id.as_deref());
    let title = app
        .and_then(|a| a.library_id.as_deref())
        .filter(|id| launched == Some(*id));
    if let Some(lib_id) = title {
        prep.extend(crate::library::prep_for(lib_id));
    }
    // `PF_APP_TITLE` and the `PF_STREAM_*` names the native plane's prep env and the marker
    // file use.
    let mut prep_env = vec![(
        "PF_APP_TITLE".to_string(),
        app.map(|a| a.title.clone()).unwrap_or_default(),
    )];
    prep_env.extend(crate::hooks::prep_mode_env(
        cfg.width, cfg.height, cfg.fps, cfg.hdr,
    ));
    let command = target.as_ref().and_then(|t| t.command.as_deref());
    let nests = gs_nests(app.and_then(|a| a.compositor), command.map(AppKind::of));
    let ask = crate::session_launch::LaunchAsk {
        target,
        client: client_label.to_owned(),
        plane: crate::events::Plane::Gamestream,
        pads: match life.pads {
            SessionKind { kind, pinned: true } => PadsAsk::Fixed(kind),
            SessionKind { kind, .. } => PadsAsk::Declared(kind),
        },
        screen: hermir::Size {
            width: cfg.width,
            height: cfg.height,
        },
        nests,
        prep,
        prep_env,
    };
    let (launch, held, declined) = crate::session_launch::SessionLaunch::prepare(
        ask,
        controls,
        lifecycle,
        &|| session_over(running, lifecycle.stop_flag()),
        // Skip keep-alive linger so the next `/launch` starts clean.
        life.on_game_exit.clone(),
    );
    let titled = title.filter(|_| declined.is_none());
    // The title's files never arrived: Moonlight has no notice channel, so stream without it.
    if let Some(refusal) = declined {
        tracing::warn!(reason = %refusal.message, "streaming without the launched title");
    }
    // Named by its registry label, which the rule tells the launching session by.
    let rule = titled
        .and_then(crate::library::audio_sessions_for)
        .map(|policy| {
            let launcher = session_client_label(life.fingerprint.as_deref(), life.owner_ip);
            crate::session_status::apply_audio_policy(policy, &launcher)
        });
    (launch, (rule, held))
}

/// Once capture is live: [`crate::session_launch::SessionLaunch::start`], with no head of its
/// own and no control channel: Linux finds the game's window and leaves it where it opened, and
/// the lease's findings stay in the log. As on native, Windows raises that window, and a Steam
/// title in this session's own gamescope ends on gamescope's atoms where gamescope sets them.
/// Then the row of `session` names the game. The pair drops in order: the row first, so the
/// console never shows it beside the reconnect row.
fn start_gs_launch(
    launch: crate::session_launch::SessionLaunch,
    at: &crate::session_launch::Landed,
    session: u64,
) -> (
    Option<impl Sized + use<>>,
    Option<crate::gamelease::SessionGuard>,
) {
    let extras = crate::session_launch::LeaseExtras {
        window: true,
        steam_exit: true,
        ..Default::default()
    };
    let guard = launch.start(at, extras);
    let published = guard
        .as_ref()
        .map(|g| crate::session_status::publish_gamestream_game(session, g.shared()));
    (published, guard)
}

/// Capturer on the pinned physical monitor for the portal source
/// (`design/per-monitor-portal-capture.md`). Not [`open_gs_virtual_source`]: a mirror launches
/// nothing and creates no virtual output. A missing monitor fails the stream rather than
/// falling back to another screen. The capture takes the session plan at the client's rate,
/// unframed, with no pointer read from gamescope.
#[cfg(target_os = "linux")]
fn open_gs_mirror_source(
    connector: &str,
    cfg: &StreamConfig,
    metadata_cursor: bool,
) -> Result<Box<dyn Capturer>> {
    // Enumerate against the compositor that is up now — Desktop↔Game may have switched.
    // Mirror streams an existing head: no gamescope sub-mode, and no session to stand up.
    let (compositor, _) = crate::compositor_route::resolve_compositor(
        punktfunk_core::config::CompositorPref::Auto,
        OwnGamescope::Never,
        false,
        false,
    )?;
    let mut vd = crate::vdisplay::open_mirror(compositor, connector)?;
    vd.set_hw_cursor(metadata_cursor);
    // Panel runs at the owner's mode; the client scales. Pass the client's anyway.
    let mode = punktfunk_core::Mode {
        width: cfg.width,
        height: cfg.height,
        refresh_hz: cfg.fps,
        refresh_mhz: 0,
    };
    let vout = vd
        .create(&crate::vdisplay::Screen::without_client(vd.kind(), mode))
        .context("start mirroring the pinned monitor")?;
    let plan = gs_session_plan(cfg, metadata_cursor);
    // The capture takes the head as its compositor's own producer.
    let shown = compositor.into();
    let request = crate::capture::VirtualCaptureRequest::for_session(
        &plan,
        &cfg.encoder,
        shown,
        cfg.fps,
        0,
        None,
        crate::capture::reframes(gs_framing(cfg), &vout, shown),
    );
    crate::capture::capture_virtual_output(vout, request)
        .context("attach a capturer to the mirrored monitor")
}

/// Resolve a `/launch` catalog entry against the host's own library. The client sends only
/// an appid. `None` = nothing to launch (Desktop, or an unresolvable entry).
pub(super) fn resolve_gs_app(
    app: Option<&super::apps::AppEntry>,
) -> Option<crate::library::LaunchTarget> {
    let app = app?;
    if let Some(id) = app.library_id.as_deref() {
        match crate::library::resolve_launch(&crate::library::View::here(), id) {
            Some(t) => return Some(t),
            None => tracing::warn!(
                launch_id = id,
                "requested launch id not in this host's library (or no launch recipe) — ignoring"
            ),
        }
    }
    let cmd = app
        .cmd
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())?;
    Some(crate::library::LaunchTarget {
        launcher: false,
        game: crate::gamelease::GameRef {
            id: None,
            store: None,
            title: if app.title.trim().is_empty() {
                cmd.to_string()
            } else {
                app.title.clone()
            },
        },
        detect: crate::library::spec_from_command(cmd),
        command: Some(cmd.to_string()),
        // A bare `apps.json` command names no entry, so the host default decides.
        own_workspace: crate::library::OnWindow::default().own_workspace(),
        on_window: crate::library::OnWindow::default(),
    })
}

/// Cursor-as-metadata where the encoder draws the pointer and the compositor's capture carries
/// the pointer as metadata (gamescope's carries none). Shared by `set_hw_cursor` and the pooled
/// mirror. `painted` as in [`gs_cursor_blend`].
fn host_composites_metadata_cursor(
    compositor: crate::vdisplay::Compositor,
    cfg: &StreamConfig,
    painted: bool,
) -> bool {
    compositor.pointer().carries_metadata() && gs_cursor_blend(compositor, None, cfg, painted)
}

/// [`cursor_blend_for`](crate::session_plan::cursor_blend_for) at this plane's shape: no
/// cursor channel, the depth [`StreamConfig::bit_depth`]. `painted`
/// ([`GsDevice::pointer_painted`]) leaves the pointer to a compositor that would else send it
/// beside the picture.
fn gs_cursor_blend(
    compositor: crate::vdisplay::Compositor,
    route: Option<&crate::vdisplay::GamescopeRoute>,
    cfg: &StreamConfig,
    painted: bool,
) -> bool {
    !(painted && compositor.pointer().carries_metadata())
        && crate::session_plan::cursor_blend_for(
            false,
            compositor,
            cfg.codec,
            cfg.bit_depth(),
            cfg.hdr,
            route,
            &cfg.encoder,
        )
}

/// Cursor-as-metadata where this session's encode backend composites `frame.cursor`: the
/// answer when no compositor is known.
fn blend_capable_metadata_cursor(cfg: &StreamConfig) -> bool {
    crate::session_plan::encoder_blends_cursor(cfg.codec, cfg.bit_depth(), cfg.hdr, &cfg.encoder)
}

/// The paired device a stream opens its display for, and what its displays keep across opens.
#[derive(Default)]
struct GsDevice {
    /// SHA-256 of its certificate. `None` when the launch named no device.
    fp: Option<[u8; 32]>,
    /// [`GsDevice::topology`]'s answer at the first open. A rebuild keeps it, so a device that
    /// connected since does not change what the monitors do.
    topology: std::cell::OnceCell<Option<crate::vdisplay::policy::Topology>>,
    /// An encoder of this stream drew no pointer: every display after it paints the pointer into
    /// the picture, on a compositor that would else send it beside the picture.
    pointer_painted: std::cell::Cell<bool>,
    /// The registry's generation of the display opened last.
    shown: std::cell::Cell<Option<u64>>,
    /// The generation the next open replaces while it still streams.
    replaces: std::cell::Cell<Option<u64>>,
    /// The monitor the next open mirrors and the one the stream leaves for it. That open takes
    /// no other screen.
    moves: std::cell::Cell<Option<(String, String)>>,
}

impl GsDevice {
    fn of(life: &GameLifetime) -> GsDevice {
        let fp = life.fingerprint.as_deref();
        GsDevice {
            fp: fp.and_then(|h| <[u8; 32] as hex::FromHex>::from_hex(h).ok()),
            ..Default::default()
        }
    }

    /// What this device's own screen on `compositor` does with the host's monitors, as a native
    /// session settles it: the operator's setting for the device, then the first-session rule.
    /// `None` for a shared display and for a monitor, which leave the monitors alone.
    fn topology(
        &self,
        cfg: &StreamConfig,
        compositor: crate::vdisplay::Compositor,
    ) -> Option<crate::vdisplay::policy::Topology> {
        if cfg.joined.is_some() || cfg.mirrored {
            return None;
        }
        *self.topology.get_or_init(|| {
            let fp = crate::vdisplay::policy::fp_hex(self.fp);
            let wanted = crate::vdisplay::wanted_topology(fp.as_deref(), false);
            crate::vdisplay::session_topology(self.fp, wanted, compositor).0
        })
    }
}

/// An opened virtual source.
struct GsSource {
    capturer: Box<dyn Capturer>,
    /// The capture's first frame, which the encoder opens on.
    frame: capture::CapturedFrame,
    /// The resolution the capture opened against, which the stream's encoder opens with.
    encoder: Arc<encode::Resolved>,
    compositor: crate::vdisplay::Compositor,
    route: Option<crate::vdisplay::GamescopeRoute>,
    landed: crate::session_launch::Landed,
    /// The output, for a re-attach after a capture loss that leaves it up. `None` for a portal fd.
    #[cfg(target_os = "linux")]
    lease: Option<crate::capture::OutputLease>,
}

/// Whether a session's launch goes into a gamescope of its own, on the route it opens.
fn gs_nests(pin: Option<crate::vdisplay::Compositor>, launch: Option<AppKind>) -> bool {
    #[cfg(target_os = "linux")]
    return launch.is_some()
        && super::launch_route(pin, launch)
            .is_some_and(|(_, route)| route == Some(crate::vdisplay::GamescopeRoute::Spawn));
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (pin, launch);
        false
    }
}

/// The compositor and gamescope route of a session on its own display, as
/// [`crate::compositor_route::resolve_compositor`] picks them for both planes. It also sends
/// input there and keeps a pending Game Mode hand-back from ending the stream. An entry's `pin`
/// is a request like a native client's: one that is not available falls back to the live
/// session. Whether the launch is a dedicated one is host policy only, as a Moonlight cert is not
/// a console device, and a pinned entry takes no dedicated spawn.
fn gs_route(
    pin: Option<crate::vdisplay::Compositor>,
    launch: Option<AppKind>,
    revive: bool,
) -> Result<(
    crate::vdisplay::Compositor,
    Option<crate::vdisplay::GamescopeRoute>,
)> {
    use punktfunk_core::config::CompositorPref;
    let dedicated = pin.is_none()
        && crate::vdisplay::wants_dedicated_game_session(launch.is_some(), None, false);
    // No per-session injector on this plane: input always takes the shared backend.
    crate::compositor_route::resolve_compositor(
        pin.map_or(CompositorPref::Auto, |c| c.as_pref()),
        OwnGamescope::of(dedicated, launch),
        false,
        revive,
    )
}

/// Virtual-display source at the client's mode, or the monitor `device` streams. A joiner
/// shares the owner's display where the owner's row says it runs now, on its compositor and
/// route, at its mode. Else [`gs_route`] picks, on the app's own `compositor` and on what
/// `command` starts, so an unresolvable entry routes as a desktop. Only a connect (`revive`)
/// may revive a session, and only its display starts the launch: a rebuild never
/// starts the game again. A connect's encoder is its route's session GPU's, which [`GsSource`]
/// returns. Re-run on mid-stream capture loss to follow a Desktop↔Game switch. The display it
/// opens comes up in [`open_gs_source_on`], which stops retrying once `ending` says so.
fn open_gs_virtual_source(
    cfg: &StreamConfig,
    app: Option<&super::apps::AppEntry>,
    // Resolved once by the caller so a rebuild cannot re-resolve to something different.
    command: Option<&str>,
    life: &GameLifetime,
    revive: bool,
    device: &GsDevice,
    ending: &dyn Fn() -> bool,
) -> Result<GsSource> {
    // The owner moves on a Desktop↔Game switch; once it is gone, the display joined at launch.
    let joined = (cfg.joined.as_ref()).map(|at_launch| {
        crate::vdisplay::admission::join_target(&life.preempted)
            .unwrap_or_else(|| at_launch.clone())
    });
    let owner = (joined.as_ref()).and_then(|(_, d)| Some((d.compositor?, d.route.clone())));
    let (compositor, gamescope_route) = if let Some(owner) = owner {
        owner
    } else {
        gs_route(
            app.and_then(|a| a.compositor),
            command.map(AppKind::of),
            revive,
        )?
    };
    // A connect encodes on its route's session GPU when that GPU encodes the stream's codec and
    // depth. A rebuild keeps the stream's encoder; a producer on another GPU is then copied.
    #[cfg(target_os = "linux")]
    let on_route;
    #[cfg(target_os = "linux")]
    let cfg = match revive
        .then(|| crate::session_gpu::encoder_for(Some(compositor), gamescope_route.as_ref()))
        .filter(|e| {
            e.wire_caps() & cfg.codec.bit() != 0
                && (cfg.bit_depth() == 8 || e.can_encode_10bit(cfg.codec))
                && (cfg.hdr || cfg.sdr_bit_depth == 8 || e.carries_sdr10(cfg.codec))
        }) {
        Some(encoder) => {
            on_route = StreamConfig {
                encoder,
                ..cfg.clone()
            };
            &on_route
        }
        None => cfg,
    };
    let vd = match device.moves.take() {
        Some((from, to)) => crate::vdisplay::open_monitor(compositor, device.fp, &from, &to),
        None => crate::vdisplay::open_for(compositor, device.fp, None),
    }
    .context("open virtual display")?;
    let launch = command.filter(|_| revive);
    let game_kept = cfg.kept_hdr.is_some();
    // With a launch only this look counts. Since the ANNOUNCE another session can have let go of
    // its gamescope, or the game can have quit.
    #[cfg(target_os = "linux")]
    let game_kept = match launch {
        Some(_) => super::rtsp::kept_range(cfg, app, device.fp).is_some(),
        None => game_kept,
    };
    open_gs_source_on(
        vd,
        cfg,
        launch,
        game_kept,
        life,
        device,
        joined,
        compositor,
        gamescope_route,
        revive,
        ending,
    )
}

/// The source on `vd`, opened for `device` on `compositor` and `gamescope_route`, or on the
/// display `joined` shares. `vd` takes the session's display request before the registry
/// acquires it. Does not launch the app — a rebuild must not re-spawn it — but hands `command`
/// to a display that starts the launch with itself, and says where a launch lands. Each attempt
/// acquires an output and waits for its first frame ([`build_with_retry`]), with an IDD-push
/// capture's lease held across them ([`idd_retry_hold`]). A `connect` gets a native bring-up's
/// attempts, and so does an open that replaces a display that still streams. The capturer owns
/// the output keepalive; the factory is dropped here.
///
/// [`build_with_retry`]: crate::encode_recovery::build_with_retry
/// [`idd_retry_hold`]: crate::encode_recovery::idd_retry_hold
#[allow(clippy::too_many_arguments)]
fn open_gs_source_on(
    mut vd: Box<dyn crate::vdisplay::VirtualDisplay>,
    cfg: &StreamConfig,
    command: Option<&str>,
    game_kept: bool,
    life: &GameLifetime,
    device: &GsDevice,
    joined: Option<super::GsJoin>,
    compositor: crate::vdisplay::Compositor,
    gamescope_route: Option<crate::vdisplay::GamescopeRoute>,
    connect: bool,
    ending: &dyn Fn() -> bool,
) -> Result<GsSource> {
    // Moonlight names no glass, no HDR volume and no screen wish, and takes no start report.
    let params = crate::vdisplay::SessionParams {
        screen: None,
        topology: device.topology(cfg, compositor),
        client_fp: device.fp,
        screen_of: None,
        client_hdr: None,
        display_mm: None,
        monitor_mm: None,
        // gamescope takes its HDR flags and display-reuse key from this. An HDR plan captures
        // PQ only, so without it an SDR gamescope streams SDR inside a PQ container. A joiner
        // asks for the display as its owner lit it, which may stream SDR.
        hdr: (joined.as_ref()).map_or_else(|| cfg.display_hdr(), |(_, d)| d.hdr),
        hw_cursor: host_composites_metadata_cursor(compositor, cfg, device.pointer_painted.get()),
        join_live: cfg.joined.is_some(),
        // Quit App / management stop / game exit skip linger; only a real drop lingers.
        quit: crate::vdisplay::QuitFlag::from(life.quit.clone()).with_access(life.access.clone()),
        launch: command.map(str::to_owned),
        game_kept,
        route: gamescope_route.clone(),
        isolation: None,
        start_report: None,
    };
    params.apply(&mut *vd);
    // Register an unread stop flag so a later session can preempt (3 s grace, then force).
    // Only another connect on this device's slot preempts it.
    let capture = gs_session_plan(cfg, false).capture;
    let _idd_setup_guard = crate::windows::idd::setup_guard(
        capture,
        device.fp,
        (cfg.width, cfg.height),
        &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )?;
    let (width, height, refresh_hz) = joined
        .as_ref()
        .map_or((cfg.width, cfg.height, cfg.fps), |(m, _)| *m);
    let mode = punktfunk_core::Mode {
        width,
        height,
        refresh_hz,
        refresh_mhz: 0,
    };
    let (who, glass, quit) = (params.client_fp, params.glass(), params.quit.clone());
    let _retry_hold =
        crate::encode_recovery::idd_retry_hold(&mut vd, capture, mode, who, glass, quit)?;
    // A rebuild after a loss tries once at the capturer's full wait: its budget retries it.
    let replaces = device.replaces.get();
    let attempts = if connect || replaces.is_some() {
        1..=8
    } else {
        2..=2
    };
    crate::encode_recovery::build_with_retry(&mut vd, ending, attempts, &|e| e, |vd, budget| {
        let vout = crate::vdisplay::registry::acquire(
            vd,
            mode,
            params.client_fp,
            params.glass(),
            params.quit.clone(),
            replaces,
        )
        .context("create virtual output at client resolution")?;
        let generation = vout.pool_gen;
        let landed = crate::session_launch::Landed::of(
            &**vd,
            compositor,
            gamescope_route.as_ref(),
            vout.pool_gen,
            cfg.joined.is_some(),
        );
        #[cfg(target_os = "linux")]
        let (lease, reused) = (crate::capture::OutputLease::of(&vout), vout.reused_gen);
        #[cfg(not(target_os = "linux"))]
        let reused = None;
        let painted = device.pointer_painted.get();
        let mut capturer =
            gs_capture_output(vout, cfg, compositor, gamescope_route.as_ref(), painted)?;
        let frame = crate::encode_recovery::first_frame(&**vd, &mut *capturer, budget, reused)?;
        device.shown.set(generation);
        Ok(GsSource {
            capturer,
            frame,
            encoder: cfg.encoder.clone(),
            compositor,
            route: gamescope_route.clone(),
            landed,
            #[cfg(target_os = "linux")]
            lease,
        })
    })
}

/// An active capturer on `vout` at this session's plan, at the client's rate, unframed. On
/// gamescope the plan reads the pointer from the nested Xwayland and blends it when the node
/// carries none. `painted` as in [`gs_cursor_blend`].
fn gs_capture_output(
    vout: crate::vdisplay::VirtualOutput,
    cfg: &StreamConfig,
    compositor: crate::vdisplay::Compositor,
    route: Option<&crate::vdisplay::GamescopeRoute>,
    painted: bool,
) -> Result<Box<dyn Capturer>> {
    let captured = crate::vdisplay::GamescopeRoute::captured(route, cfg.mirrored);
    let route = captured.as_ref();
    let mut plan = gs_session_plan(cfg, gs_cursor_blend(compositor, route, cfg, painted));
    plan.gamescope_cursor =
        crate::session_plan::gamescope_cursor_for(compositor.pointer().has_own_seat(), route);
    plan.sdr10_native = crate::session_plan::sdr10_native_for(&plan, compositor, route);
    let shown = compositor.into();
    let request = capture::VirtualCaptureRequest::for_session(
        &plan,
        &cfg.encoder,
        shown,
        cfg.fps,
        0,
        None,
        capture::reframes(gs_framing(cfg), &vout, shown),
    );
    #[cfg(target_os = "linux")]
    let request = request.joining(cfg.joined.is_some());
    let mut capturer =
        capture::capture_virtual_output(vout, request).context("capture virtual output")?;
    if let Some(feed) = capturer.feed() {
        feed.set_active(true);
    }
    Ok(capturer)
}

/// The samples `cfg` streams: what a capture it shares must deliver, and what its own hands
/// a joiner.
pub(super) fn sample_format(cfg: &StreamConfig) -> crate::vdisplay::admission::SampleFormat {
    let format = (cfg.bit_depth(), cfg.hdr, cfg.chroma);
    crate::session_plan::sample_format(&cfg.encoder, cfg.studio_asked, cfg.codec, format)
}

/// Shared [`SessionPlan`](crate::session_plan::SessionPlan) at this plane's shape: 4:2:0 unless
/// PyroWave negotiated 4:4:4 (stock Moonlight cannot decode it), no cursor-forward (GameStream
/// has no client cursor channel), exactly the slices the client asked for (a TV decoder wedges on
/// more), and the device's screen ([`StreamConfig::mirrored`]). A joined display is fitted into
/// the client's size: Moonlight cannot be told another mode.
fn gs_session_plan(cfg: &StreamConfig, cursor_blend: bool) -> crate::session_plan::SessionPlan {
    let mut plan = crate::session_plan::SessionPlan::resolve(
        &cfg.encoder,
        cfg.bit_depth(),
        cfg.hdr,
        cfg.chroma,
        cfg.codec,
        cursor_blend,
        false,
        cfg.slices,
    )
    .mirroring(cfg.mirrored);
    plan.studio_asked = cfg.studio_asked;
    plan.single_reference = cfg.single_reference;
    if cfg.joined.is_none() {
        return plan;
    }
    plan.sharing_live_display()
}

/// What a GameStream encoder frames for: a joined display or a mirrored head fits into the
/// client's size.
fn gs_framing(cfg: &StreamConfig) -> Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))> {
    let fit = punktfunk_core::video_fit::VideoFit::Fit;
    (cfg.joined.is_some() || cfg.mirrored).then_some((fit, (cfg.width, cfg.height)))
}

/// [`open_session_encoder`] for `frame`, framed as [`gs_framing`] says, at the client's rate
/// and depth, on the session's resolution. An IDD-push source gets the driver's encoder, which
/// then owes access units through `ready_aus`; its wire domain continues at `wire_seq_base`
/// (the loop's `au_seq`).
fn gs_open_encoder(
    plan: &crate::session_plan::SessionPlan,
    capturer: &dyn Capturer,
    frame: &crate::capture::CapturedFrame,
    cfg: &StreamConfig,
    enc_bps: u64,
    wire_seq_base: u32,
) -> Result<Box<dyn encode::Encoder>> {
    let (enc, _) = open_session_encoder(
        &cfg.encoder,
        plan,
        capturer,
        frame,
        gs_framing(cfg),
        cfg.fps,
        |_| enc_bps,
        gs_open_depth(plan, frame.format),
        None,
        wire_seq_base,
    )?;
    Ok(enc)
}

/// The depth an encoder opens at for frames of `format`: the frame's own ([`gs_bit_depth`]), save
/// in a 10-bit SDR stream, whose encoder widens an 8-bit frame.
fn gs_open_depth(
    plan: &crate::session_plan::SessionPlan,
    format: crate::capture::PixelFormat,
) -> u8 {
    if plan.bit_depth == 10 && !plan.hdr {
        return 10;
    }
    gs_bit_depth(format)
}

/// Encoder `bit_depth` from the captured format. Backends key the real profile off `format`;
/// this keeps the argument honest (a hard-coded `8` mislabels a P010 stream).
fn gs_bit_depth(format: crate::capture::PixelFormat) -> u8 {
    use crate::capture::PixelFormat;
    match format {
        PixelFormat::P010
        | PixelFormat::P410
        | PixelFormat::Rgb10a2
        | PixelFormat::X2Rgb10
        | PixelFormat::X2Bgr10 => 10,
        _ => 8,
    }
}

type PacketBatch = Vec<Vec<u8>>;

/// One tick's access units: bitstream, frame type, wire frameIndex and the instant its
/// host-processing clock starts ([`GsLoop::poll_aus`]).
type AuBatch = Vec<(Vec<u8>, FrameType, u32, Instant)>;

/// What a [`sendmmsg_all`] call fills on the send thread, kept so a pacer group allocates
/// nothing: the message headers on Linux, the USO coalescing buffer on Windows.
#[cfg(target_os = "linux")]
type SendScratch = (Vec<libc::iovec>, Vec<libc::mmsghdr>);
#[cfg(not(target_os = "linux"))]
type SendScratch = Vec<u8>;

/// Send `pkts` with as few syscalls as possible (`sendmmsg`, up to 64 per call). The socket is
/// connected, so no per-message address. The headers are built in `scratch`; stale pointers in
/// it are cleared before each chunk. Returns how many packets the socket took, or an error on
/// the first send failure.
#[cfg(target_os = "linux")]
fn sendmmsg_all(
    sock: &UdpSocket,
    pkts: &[Vec<u8>],
    (iovs, hdrs): &mut SendScratch,
) -> std::io::Result<usize> {
    use std::os::fd::AsRawFd;
    const CHUNK: usize = 64;
    let fd = sock.as_raw_fd();
    for chunk in pkts.chunks(CHUNK) {
        iovs.clear();
        iovs.extend(chunk.iter().map(|p| libc::iovec {
            iov_base: p.as_ptr() as *mut libc::c_void,
            iov_len: p.len(),
        }));
        hdrs.clear();
        hdrs.extend(iovs.iter_mut().map(|iov| {
            // SAFETY: `libc::mmsghdr` is a plain `#[repr(C)]` struct of integers and raw
            // pointers, for which an all-zero bit pattern is valid (null pointers / zero
            // lengths); the fields we rely on (`msg_iov`, `msg_iovlen`) are overwritten on the
            // next two lines before the struct is handed to the kernel.
            let mut h: libc::mmsghdr = unsafe { std::mem::zeroed() };
            h.msg_hdr.msg_iov = iov;
            h.msg_hdr.msg_iovlen = 1;
            h
        }));
        let mut off = 0usize;
        while off < hdrs.len() {
            // SAFETY: `fd` is `sock`'s live raw fd (`sock` outlives the call). `hdrs[off..]
            // .as_mut_ptr()` is a live slice of `(hdrs.len() - off)` `mmsghdr`s — exactly the count
            // passed — into which the kernel writes each `msg_len`. Each header's `msg_iov` points
            // into `iovs`, filled for this chunk and untouched until the call returns
            // (`msg_iovlen == 1`, its one entry); each `iovec.iov_base` points into a packet of
            // `pkts`, alive for the call and only read. Flags 0; the return is error-/progress-
            // checked before advancing `off`.
            let n = unsafe {
                libc::sendmmsg(fd, hdrs[off..].as_mut_ptr(), (hdrs.len() - off) as u32, 0)
            };
            if n < 0 {
                return Err(std::io::Error::last_os_error());
            }
            off += n as usize;
        }
    }
    Ok(pkts.len())
}

/// Windows USO: equal-size packets of a paced burst go in one `WSASendMsg`, coalesced in
/// `scratch`. Remainder (USO off, mixed sizes, or what a full buffer cut off) is a per-packet
/// `send`. A packet the full buffer refuses is lost, and the session goes on. Returns how many
/// packets the socket took.
#[cfg(target_os = "windows")]
fn sendmmsg_all(
    sock: &UdpSocket,
    pkts: &[Vec<u8>],
    scratch: &mut SendScratch,
) -> std::io::Result<usize> {
    let mut taken = super::uso::send_uso_all(sock, pkts, scratch)?;
    for p in &pkts[taken..] {
        match sock.send(p) {
            Ok(_) => taken += 1,
            Err(e) if super::is_buffer_full(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(taken)
}

/// One syscall per packet (non-Linux, non-Windows; GameStream hosting does not ship there).
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn sendmmsg_all(sock: &UdpSocket, pkts: &[Vec<u8>], _: &mut SendScratch) -> std::io::Result<usize> {
    for p in pkts {
        sock.send(p)?;
    }
    Ok(pkts.len())
}

/// One encoded frame handed to the packetizer: AUs plus the 90 kHz RTP timestamp.
/// FEC runs on that thread so it never serializes behind encode.
struct RawFrame {
    /// Each unit with its wire frameIndex: the encoder's own where it numbers its units, else
    /// the stream loop's count ([`GsWire::au_seq`]).
    aus: AuBatch,
    ts: u32,
}

/// Packetize AUs into data + Reed–Solomon shards, then hand the batch to the paced sender and
/// each AU's buffer back to `au_pool`. The send hand-off blocks so backpressure fills the encode
/// queue and the encode loop drops the newest frame rather than stalling. Exits when either
/// neighbor's channel closes.
fn spawn_packetizer(
    rx: std::sync::mpsc::Receiver<RawFrame>,
    tx: std::sync::mpsc::SyncSender<PacketBatch>,
    // Recycled batches. `try_recv` only — an empty return channel means allocate fresh.
    pool_rx: std::sync::mpsc::Receiver<PacketBatch>,
    mut pk: VideoPacketizer,
    // Applied between frames, never mid-AU (block geometry + wire percent stay in step).
    fec_pct_live: Arc<std::sync::atomic::AtomicU8>,
    goodput: Arc<std::sync::atomic::AtomicU64>,
    media: &super::MediaThreads,
) -> Result<()> {
    let thread = std::thread::Builder::new()
        .name("punktfunk-pkt".into())
        .spawn(move || {
            pf_frame::thread_qos::boost_thread_priority(false);
            let mut shells: Vec<PacketBatch> = Vec::new();
            let mut cur_pct = fec_pct_live.load(std::sync::atomic::Ordering::Relaxed);
            while let Ok(frame) = rx.recv() {
                let pct = fec_pct_live.load(std::sync::atomic::Ordering::Relaxed);
                if pct != cur_pct {
                    pk.set_fec_percent(pct);
                    cur_pct = pct;
                }
                while let Ok(mut spent) = pool_rx.try_recv() {
                    pk.recycle(&mut spent);
                    shells.push(spent);
                }
                let mut batch = shells.pop().unwrap_or_default();
                for (au, ft, idx, from) in frame.aus {
                    // Moonlight's "Host processing latency": 1/10 ms, saturating.
                    let processing_100us =
                        u16::try_from(from.elapsed().as_micros() / 100).unwrap_or(u16::MAX);
                    pk.packetize_into(&mut batch, &au, ft, frame.ts, Some(idx), processing_100us);
                    pf_encode::au_pool::give(au);
                }
                if batch.is_empty() {
                    continue;
                }
                let bytes: u64 = batch.iter().map(|p| p.len() as u64).sum();
                if tx.send(batch).is_err() {
                    break;
                }
                goodput.fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
            }
        })
        .context("spawn packetizer thread")?;
    media.track(thread);
    Ok(())
}

/// Paced send thread: every frame on one [`Pacer`](crate::send_pacing::Pacer) at the link
/// rate, bounded to ~2 frame intervals. Moonlight says nothing about its link, so `L` is
/// this host's port, else [`FLOOR_KBPS`](crate::send_pacing::FLOOR_KBPS), and
/// `PUNKTFUNK_DELIVERY` the only other way to shape it. One [`SendScratch`] serves every
/// group. Send failure ends the whole session via `on_lost` — audio would otherwise keep
/// streaming at the dead endpoint.
#[allow(clippy::too_many_arguments)]
fn spawn_sender(
    sock: UdpSocket,
    rx: std::sync::mpsc::Receiver<PacketBatch>,
    frame_interval: Duration,
    // The derived encoder rate, live.
    stream_bps: Arc<std::sync::atomic::AtomicU64>,
    pool_tx: std::sync::mpsc::SyncSender<PacketBatch>,
    spread_us: Arc<std::sync::Mutex<Vec<u32>>>,
    running: Arc<AtomicBool>,
    on_lost: super::OnSessionLost,
    media: &super::MediaThreads,
) -> Result<()> {
    let thread = std::thread::Builder::new()
        .name("punktfunk-send".into())
        .spawn(move || {
            crate::send_pacing::raise_send_thread(frame_interval);
            let mut sent: u64 = 0;
            let mut dropped: u64 = 0;
            use crate::send_pacing as sp;
            let host = crate::telemetry::net_health::host_link(
                sock.local_addr().ok().map(|a| a.ip()),
                Some(&sock),
            );
            let ports = sp::Ports::of((host.iface_kind, host.link_mbps), (0, 0));
            let mut pacer = sp::Pacer::new(ports, sp::forced());
            let link = pacer.link();
            tracing::info!(link_kbps = link.kbps, source = ?link.source, "video: pacing at the link rate");
            let mut scratch = SendScratch::default();
            while let Ok(mut batch) = rx.recv() {
                dropped += sp::inject_video_drop(&mut batch);
                if batch.is_empty() {
                    continue;
                }
                let wire_bytes: usize = batch.iter().map(|p| p.len()).sum();
                let stream_kbps = (stream_bps.load(Ordering::Relaxed) / 1_000) as u32;
                pacer.update(stream_kbps, 0, None, sp::Shape::Auto, frame_interval * 2);
                pacer.begin(wire_bytes);
                let r = pacer.send(&batch, |chunk| {
                    let taken = sendmmsg_all(&sock, chunk, &mut scratch)?;
                    sent += taken as u64;
                    Ok::<_, std::io::Error>(taken)
                });
                let (stat, _) = pacer.finish();
                match r {
                    Ok(()) => {
                        // A stalled reader must not grow this unbounded.
                        let mut v = spread_us.lock().unwrap_or_else(|p| p.into_inner());
                        if v.len() < 1024 {
                            v.push(stat.spread_us);
                        }
                    }
                    Err(e) => {
                        tracing::info!(error = %e, sent, "video: client unreachable — ending session");
                        // The reason first: a loop that sees `running` drop ends as `host_ended`.
                        on_lost();
                        running.store(false, Ordering::SeqCst);
                        return;
                    }
                }
                let _ = pool_tx.try_send(batch);
            }
            tracing::debug!(sent, dropped, "video sender exiting");
        })
        .context("spawn send thread")?;
    media.track(thread);
    Ok(())
}

/// The instant an epoch-nanosecond stamp names. `None` for no stamp, a stamp ahead of now,
/// or one before `Instant`'s range.
fn instant_of(pts_ns: u64) -> Option<Instant> {
    if pts_ns == 0 {
        return None;
    }
    let age = punktfunk_core::quic::wall_clock_ns().checked_sub(pts_ns)?;
    Instant::now().checked_sub(Duration::from_nanos(age))
}

/// Frames an encoder may have under way when a repair is asked of it: the Windows driver holds
/// two and has units the host has not read. The repair goes out at most this many frames later.
const REPAIR_LAG: i64 = 4;

/// The last frame that repairs a loss: an IDR, or the anchor of a reference invalidation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Repair {
    /// The first lost frame it repairs: 0 for an IDR, which repairs every loss before it.
    from: i64,
    /// Its wire frameIndex. Until it goes out, the latest index it can take.
    at: i64,
    idr: bool,
}

/// The access units' side of the Moonlight wire: frame numbering, units in flight, the IDR
/// gate and the last repair. Apart from the encoder, so a reset hook can borrow it while the
/// encoder is borrowed.
struct GsWire {
    /// Wire frameIndex after the last unit's, which the next one takes unless its encoder
    /// numbers its own and skipped some. Kept across encoder rebuilds, so RFI stays 1:1 with
    /// Moonlight.
    au_seq: u32,
    /// Submitted, not yet polled; the next submit is numbered `au_seq + inflight`.
    inflight: u32,
    /// Without RFI each request is a full IDR. One IDR resolves pending loss; a reference
    /// invalidate is never rate-limited.
    keyframes: KeyframeGate,
    /// `None` before the opening IDR.
    repair: Option<Repair>,
    /// HEVC with a narrow picture count goes out recoded.
    count: super::wide_count::WideCount,
}

impl GsWire {
    /// The encoder restarted: what it had in flight is gone, and its IDR settles the gate.
    fn after_reset(&mut self) {
        self.inflight = 0;
        self.keyframes.emitted(Instant::now());
        self.asked_repair(0, true);
    }

    /// The encoder was asked for the repair of every loss from `from` on.
    fn asked_repair(&mut self, from: i64, idr: bool) {
        let next = self.au_seq.wrapping_add(self.inflight);
        let at = i64::from(next) + REPAIR_LAG;
        self.repair = Some(Repair { from, at, idr });
    }

    /// An IDR or an anchor went out as `index`. An anchor sent while an IDR is the last repair
    /// asked for changes nothing.
    fn sent_repair(&mut self, index: u32, idr: bool) {
        let at = i64::from(index);
        if idr {
            self.repair = Some(Repair { from: 0, at, idr });
        } else if let Some(anchor) = self.repair.as_mut().filter(|r| !r.idr) {
            anchor.at = at;
        }
    }

    /// Whether the last repair, sent or still to come, covers the lost `first..=last`. Moonlight
    /// names its first lost frame again with each frame it gets until the repair arrives.
    fn repairs(&self, first: i64, last: i64) -> bool {
        self.repair.is_some_and(|r| r.from <= first && last < r.at)
    }

    /// Whether the last IDR is among the lost `first..=last`. It flushed every older picture, so
    /// nothing is left to anchor on.
    fn lost_idr(&self, first: i64, last: i64) -> bool {
        self.repair
            .is_some_and(|r| r.idr && (first..=last).contains(&r.at))
    }
}

/// The session's encoder and the loop state that follows it across reopens.
struct GsEncoder {
    enc: Box<dyn encode::Encoder>,
    /// Format and size it runs at. The source can change under the loop with nothing
    /// negotiating it.
    src: (capture::PixelFormat, u32, u32),
    wire: GsWire,
    /// Submit/poll failure, a stall or a ladder rung rebuilds in place.
    watchdog: EncoderWatchdog,
}

impl GsEncoder {
    /// [`gs_open_encoder`] for `frame`. Numbering starts at 1: Moonlight rejects frame 0, so
    /// an opening IDR numbered 0 never decodes.
    fn open(
        plan: &crate::session_plan::SessionPlan,
        capturer: &dyn Capturer,
        frame: &capture::CapturedFrame,
        cfg: &StreamConfig,
        enc_bps: u64,
        keyframes: KeyframeGate,
    ) -> Result<Self> {
        let au_seq = 1;
        let enc = gs_open_encoder(plan, capturer, frame, cfg, enc_bps, au_seq)?;
        Ok(GsEncoder {
            src: (frame.format, frame.width, frame.height),
            enc,
            wire: GsWire {
                au_seq,
                inflight: 0,
                keyframes,
                repair: None,
                count: Default::default(),
            },
            watchdog: EncoderWatchdog::new(),
        })
    }

    /// Replace the encoder at `frame`'s mode, numbered on from `au_seq`. The new one opens on
    /// an IDR; the old one's access units in flight died with it.
    fn reopen(
        &mut self,
        plan: &crate::session_plan::SessionPlan,
        capturer: &dyn Capturer,
        frame: &capture::CapturedFrame,
        cfg: &StreamConfig,
        enc_bps: u64,
    ) -> Result<()> {
        self.enc = gs_open_encoder(plan, capturer, frame, cfg, enc_bps, self.wire.au_seq)?;
        self.src = (frame.format, frame.width, frame.height);
        self.enc.request_keyframe();
        self.wire.after_reset();
        self.watchdog.on_au();
        Ok(())
    }
}

/// What a capture-loss rebuild hands the loop: the new capturer, its `cursor_blend` and its
/// first frame.
type GsRebuilt = (Box<dyn Capturer>, bool, capture::CapturedFrame);

/// Re-opens the virtual source on capture loss. With the old capturer's keepalive it only
/// re-attaches to the output the loss left up.
type GsRebuild<'a> = &'a dyn Fn(Option<Box<dyn Send>>) -> Result<GsRebuilt>;

/// Opens the source again with the pointer painted into the picture, and names the display to
/// retire once the old capturer is gone. `None` where that was asked before, or where the
/// compositor has no pointer to paint.
type GsRepaint<'a> = &'a dyn Fn() -> Result<Option<(GsRebuilt, Option<u64>)>>;

/// Opens the source on the monitor policy names for the device since the last look, and names
/// the display to retire once the old capturer is gone. `None` while the stream mirrors the
/// monitor it follows. `Err` leaves the stream where it is, and the next screen news asks again.
type GsFollow<'a> = &'a dyn Fn() -> Result<Option<(GsRebuilt, Option<u64>)>>;

/// GameStream's side of [`rebuild_after_capture_loss`]: the loop's re-open closure, judged on
/// the compositor live at the loss.
struct GsLossRebuild<'a> {
    rebuild: GsRebuild<'a>,
    running: &'a AtomicBool,
    live: Option<crate::vdisplay::Compositor>,
}

impl CaptureLossRebuild for GsLossRebuild<'_> {
    type Built = GsRebuilt;

    fn plane(&self) -> crate::events::Plane {
        crate::events::Plane::Gamestream
    }

    fn reattach(&mut self, keepalive: Box<dyn Send>) -> Option<Self::Built> {
        (self.rebuild)(Some(keepalive)).ok()
    }

    fn build(&mut self, _first: bool) -> Result<Self::Built> {
        (self.rebuild)(None)
    }

    fn ending(&self) -> bool {
        !self.running.load(Ordering::SeqCst)
    }

    fn budget_compositor(&self) -> Option<crate::vdisplay::Compositor> {
        self.live
    }
}

/// Encode loop over a borrowed capturer. Send is a dedicated thread so a send spike cannot
/// stall capture/encode.
#[allow(clippy::too_many_arguments)]
fn stream_body(
    // `&mut Box` so a capture-loss rebuild can swap the capturer in place.
    capturer: &mut Box<dyn Capturer>,
    // The capturer's first frame: the encoder opens on it.
    frame: capture::CapturedFrame,
    // Virtual-display: re-open on capture loss. `None` for portal/synthetic — propagate.
    rebuild: Option<GsRebuild<'_>>,
    // `None` for a source whose pointer nobody can paint in.
    repaint: Option<GsRepaint<'_>>,
    // `None` for a source that mirrors no monitor policy can move.
    follow: Option<GsFollow<'_>>,
    // Encoder composites cursor bitmaps. `false` = pointer is embedded (or absent).
    cursor_blend: bool,
    sock: &UdpSocket,
    cfg: StreamConfig,
    running: &Arc<AtomicBool>,
    // Set by `DELETE /session/{id}`: this one session, not the whole host.
    stop: &AtomicBool,
    force_idr: &AtomicBool,
    rfi_range: &std::sync::Mutex<Option<(i64, i64)>>,
    // Client 0x0201 loss counters — 1 Hz adaptation reads deltas.
    loss: &super::GsLossStats,
    // What this loop encodes, for the control thread's HDR-mode cue.
    video_hdr: &std::sync::Mutex<Option<pf_frame::HdrMeta>>,
    gcm_key: Option<[u8; 16]>,
    stats: &Arc<crate::stats_recorder::StatsRecorder>,
    client_label: &str,
    on_lost: &super::OnSessionLost,
    live: &LiveTelemetry,
    // The send threads are tracked here: they outlive this loop by what is queued.
    media: &super::MediaThreads,
) -> Result<()> {
    // A mirror and a joined display are sized by `open_encoder_fitted`. A virtual display was
    // created at the negotiated size, so a mismatch is a backend fault — not fatal, the encoder
    // opens at the captured size.
    if !cfg.mirrored
        && cfg.joined.is_none()
        && (frame.width != cfg.width || frame.height != cfg.height)
    {
        tracing::warn!(
            captured = ?(frame.width, frame.height),
            negotiated = ?(cfg.width, cfg.height),
            "captured size != negotiated size — the client decodes a stream that disagrees with \
             what it negotiated (a virtual-display backend fault — see the vdisplay lines above)"
        );
    }
    // Sunshine default 20. `PUNKTFUNK_FEC_PCT=0` is data-only. Read before the encoder opens:
    // encoder rate is derived under this parity.
    let fec_pct: u8 = std::env::var("PUNKTFUNK_FEC_PCT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    let enc_bps = gs_encoder_bps(&cfg, cfg.bitrate_kbps, fec_pct);
    // Compositors emit on damage; re-encode the last frame or a static desktop starves the client.
    let target_fps = cfg.fps.clamp(1, 240);
    let frame_interval = Duration::from_secs_f64(1.0 / target_fps as f64);
    let plan = gs_session_plan(&cfg, cursor_blend);
    let video = GsEncoder::open(
        &plan,
        &**capturer,
        &frame,
        &cfg,
        enc_bps,
        KeyframeGate::new(keyframe_coalesce_window(frame_interval)),
    )
    .context("open video encoder for stream")?;
    let mut pk = VideoPacketizer::new(cfg.packet_size, fec_pct, cfg.min_fec);
    if cfg.encrypt_video {
        match gcm_key {
            Some(key) => pk.set_encryption_key(key),
            // Streaming plaintext to a client expecting ciphertext is a black screen.
            None => anyhow::bail!("SS_ENC_VIDEO negotiated but the session key is gone"),
        }
    }
    let stream_start = Instant::now();

    // Depth-2 queues: a slow stage buffers two frames; beyond that the newest drops (FEC/RFI).
    let goodput = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (batch_tx, batch_rx) = std::sync::mpsc::sync_channel::<PacketBatch>(2);
    // Depth 4: two batches queued, one sending, one blocked on the hand-off, so a returned batch
    // always finds a slot.
    let (pool_tx, pool_rx) = std::sync::mpsc::sync_channel::<PacketBatch>(4);
    let spread_us = Arc::new(std::sync::Mutex::new(Vec::<u32>::new()));
    let stream_bps = Arc::new(std::sync::atomic::AtomicU64::new(enc_bps));
    let fec_pct_live = Arc::new(std::sync::atomic::AtomicU8::new(fec_pct));
    spawn_sender(
        sock.try_clone().context("clone video socket")?,
        batch_rx,
        frame_interval,
        stream_bps.clone(),
        pool_tx,
        spread_us.clone(),
        running.clone(),
        on_lost.clone(),
        media,
    )?;
    let (raw_tx, raw_rx) = std::sync::mpsc::sync_channel::<RawFrame>(2);
    spawn_packetizer(
        raw_rx,
        batch_tx,
        pool_rx,
        pk,
        fec_pct_live.clone(),
        goodput.clone(),
        media,
    )?;

    let now = Instant::now();
    let adapt = GsAdapt::new(fec_pct, cfg.bitrate_kbps);
    GsLoop {
        capturer,
        rebuild,
        repaint,
        follow,
        cfg,
        running,
        stop,
        force_idr,
        rfi_range,
        loss,
        video_hdr,
        stats,
        client_label,
        on_lost,
        live,
        frame,
        plan,
        video,
        frame_interval,
        next_frame: now,
        cap_credit: crate::send_pacing::CaptureCredit::new(now),
        rebuilds: 0,
        delivered: false,
        published_hdr: None,
        asks: SourceAsks::default(),
        health_published_at: now,
        stream_start,
        raw_tx,
        sent_batches: 0,
        dropped_batches: 0,
        fec_pct,
        enc_bps,
        adapt,
        losses: LossWindows::new(loss),
        adapt_supported: true,
        fec_pct_live,
        parity_waits: None,
        stream_bps,
        goodput,
        spread_us,
        perf: pf_host_config::config().perf,
        fps_t: stream_start,
        win: GsWindow::default(),
        sid: None,
        driver: Default::default(),
        last_driver_dropped: 0,
        last_dropped_batches: 0,
    }
    .run()
}

/// One tick's capture, for the phases after it.
struct GsTick {
    /// The driver's AU wait and every stage timing count from here.
    start: Instant,
    /// A new frame arrived; `false` re-encodes the last one.
    fresh: bool,
    t_cap: Duration,
    measure: bool,
}

/// After the encode phase: `Next` runs the rest of the tick, `Retry` skips it after a backoff,
/// `End` stops the stream.
enum GsFlow {
    Next,
    Retry,
    End,
}

/// One session's encode loop: what [`stream_body`] lends it, the encoder, and the tallies of
/// the once-a-second window.
struct GsLoop<'a> {
    capturer: &'a mut Box<dyn Capturer>,
    rebuild: Option<GsRebuild<'a>>,
    repaint: Option<GsRepaint<'a>>,
    follow: Option<GsFollow<'a>>,
    cfg: StreamConfig,
    running: &'a Arc<AtomicBool>,
    stop: &'a AtomicBool,
    force_idr: &'a AtomicBool,
    rfi_range: &'a std::sync::Mutex<Option<(i64, i64)>>,
    loss: &'a super::GsLossStats,
    video_hdr: &'a std::sync::Mutex<Option<pf_frame::HdrMeta>>,
    stats: &'a Arc<crate::stats_recorder::StatsRecorder>,
    client_label: &'a str,
    on_lost: &'a super::OnSessionLost,
    live: &'a LiveTelemetry,

    frame: capture::CapturedFrame,
    /// Rebuilt with the live cursor blend whenever the source is.
    plan: crate::session_plan::SessionPlan,
    video: GsEncoder,
    frame_interval: Duration,
    next_frame: Instant,
    /// Loop-local so a mid-stream rebuild cannot reopen the overshoot.
    cap_credit: crate::send_pacing::CaptureCredit,
    /// Capture losses since a source frame was last delivered and encoded. A source that stays
    /// dead, or whose encoder stays silent, ends the stream after the cap.
    rebuilds: u32,
    /// The live source has delivered a frame past the one its pipeline was built on.
    delivered: bool,
    published_hdr: Option<pf_frame::HdrMeta>,
    /// What the source raised: the parked rung after the grab, the torn reference at the
    /// keyframe fold.
    asks: SourceAsks,
    /// Same 500 ms cadence the native loop publishes on.
    health_published_at: Instant,
    /// The 90 kHz RTP clock counts from here.
    stream_start: Instant,
    raw_tx: std::sync::mpsc::SyncSender<RawFrame>,
    sent_batches: u64,
    dropped_batches: u64,

    /// The configured parity; a refused retarget resets adaptation to it.
    fec_pct: u8,
    /// Client bitrate is a wire budget: parity + framing fit inside it. Adaptation re-derives
    /// it; mid-stream rebuilds reopen at the live rate.
    enc_bps: u64,
    adapt: GsAdapt,
    losses: LossWindows,
    /// Software paths refuse in-place retarget; raising FEC then overshoots the budget.
    adapt_supported: bool,
    fec_pct_live: Arc<std::sync::atomic::AtomicU8>,
    /// The rate asked of an encoder that takes it late; `adapt`'s parity waits for it.
    parity_waits: Option<u64>,
    stream_bps: Arc<std::sync::atomic::AtomicU64>,

    goodput: Arc<std::sync::atomic::AtomicU64>,
    spread_us: Arc<std::sync::Mutex<Vec<u32>>>,
    perf: bool,
    fps_t: Instant,
    win: GsWindow,
    sid: Option<(u64, u32)>,
    /// Windows driver: its own stages per tick, and the pool's drops.
    driver: crate::stats_recorder::DriverStages,
    last_driver_dropped: u64,
    last_dropped_batches: u64,
}

/// One stats window's tallies: ticks, fresh frames among them, and each stage's µs as a
/// maximum for the perf line and samples for the recorder.
#[derive(Default)]
struct GsWindow {
    fps_count: u32,
    uniq: u32,
    mx_cap: u128,
    mx_enc: u128,
    mx_pkt: u128,
    mx_send: u128,
    v_cap: Vec<u32>,
    v_enc: Vec<u32>,
    v_pkt: Vec<u32>,
    v_send: Vec<u32>,
}

impl GsWindow {
    /// One tick's stage boundaries, each measured from the tick's start.
    fn note(&mut self, t_cap: Duration, t_enc: Duration, t_pkt: Duration, t_send: Duration) {
        let cap_us = t_cap.as_micros();
        let enc_us = (t_enc - t_cap).as_micros();
        // Both should be small; if not, a full queue is stalling encode.
        let poll_us = (t_pkt - t_enc).as_micros();
        let enqueue_us = (t_send - t_pkt).as_micros();
        self.mx_cap = self.mx_cap.max(cap_us);
        self.mx_enc = self.mx_enc.max(enc_us);
        self.mx_pkt = self.mx_pkt.max(poll_us);
        self.mx_send = self.mx_send.max(enqueue_us);
        self.v_cap.push(cap_us as u32);
        self.v_enc.push(enc_us as u32);
        self.v_pkt.push(poll_us as u32);
        self.v_send.push(enqueue_us as u32);
    }

    /// The recorder's stages. On the driver, `capture` is host bookkeeping and `encode` the
    /// wait for the driver's next AU: its own stages (`driver`) replace both.
    fn stages(
        &mut self,
        driver: Option<Vec<crate::stats_recorder::StageTiming>>,
        spread: &mut [u32],
    ) -> Vec<crate::stats_recorder::StageTiming> {
        use crate::stats_recorder::stage;
        match driver {
            Some(mut s) => {
                s.extend([
                    stage("copy", &mut self.v_pkt),
                    stage("send", &mut self.v_send),
                    stage("send_spread", spread),
                ]);
                s
            }
            None => vec![
                stage("capture", &mut self.v_cap),
                stage("encode", &mut self.v_enc),
                stage("packetize", &mut self.v_pkt),
                stage("send", &mut self.v_send),
                stage("send_spread", spread),
            ],
        }
    }
}

impl GsLoop<'_> {
    /// The tick loop. Every phase is a method; the order is the contract.
    fn run(mut self) -> Result<()> {
        capture::publish_poke(&mut **self.capturer, &self.live.poke);
        while self.running.load(Ordering::SeqCst) {
            self.publish_health();
            // An end from outside the loop (a stop, a quit, a steal) has set its reason. `on_lost`
            // clears the launch and the audio plane too, so nothing claims the host is busy.
            if self.stop.load(Ordering::SeqCst) {
                tracing::info!("gamestream: this session was ended — stopping");
                (self.on_lost)();
                break;
            }
            self.on_undrawn_pointer();
            self.on_screen_news();
            let Some(tick) = self.capture_tick()? else {
                continue;
            };
            if !self.follow_source_mode()? {
                continue;
            }
            match self.encode_and_send(&tick)? {
                GsFlow::Next => {}
                GsFlow::Retry => continue,
                GsFlow::End => break,
            }
            self.settle_parity();
            self.win.fps_count += 1;
            if self.fps_t.elapsed() >= Duration::from_secs(1) {
                self.stats_window();
            }
            // One interval past the last wake: the grid's next tick and the keep-alive's anchor.
            self.next_frame += self.frame_interval;
            crate::send_pacing::wait_next_tick(
                &mut **self.capturer,
                &mut *self.video.enc,
                &self.frame,
                &mut self.cap_credit,
                &mut self.next_frame,
                tick.fresh.then_some(tick.start),
                self.frame_interval,
                None,
            );
        }
        Ok(())
    }

    /// The capturer's health for the console's card, every 500 ms.
    fn publish_health(&mut self) {
        if self.health_published_at.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.health_published_at = Instant::now();
        *self
            .live
            .capture_health
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = self.capturer.supervised().map(|s| s.health());
    }

    /// Grab the newest frame ([`grab_frame`]) and run the rung the capturer's ladder parked. A
    /// lost capture rebuilds the source ([`Self::rebuild_source`]); `None` then skips the rest
    /// of the tick.
    fn capture_tick(&mut self) -> Result<Option<GsTick>> {
        let start = Instant::now();
        let measure = self.perf || self.stats.is_armed();
        let cap_result = grab_frame(
            &mut **self.capturer,
            &mut self.asks,
            self.video.enc.telemetry(),
        );
        run_parked_stage(
            &mut **self.capturer,
            &mut self.asks,
            &mut *self.video.enc,
            &mut self.video.watchdog,
            || self.video.wire.after_reset(),
        );
        let fresh = match cap_result {
            Ok(Some(f)) => {
                self.delivered |= f.provenance.origin == pf_frame::FrameOrigin::Source;
                self.frame = f;
                self.win.uniq += 1;
                true
            }
            Ok(None) => false,
            Err(e) => {
                self.rebuild_source(e)?;
                return Ok(None);
            }
        };
        let t_cap = start.elapsed();
        // Blend the live pointer, not the one this frame was captured with: a still desktop
        // repeats its frame while pointer-only buffers (Mutter) or XFixes move it.
        #[cfg(target_os = "linux")]
        if self.plan.cursor_blend {
            self.frame.cursor = self.capturer.cursor().and_then(|c| {
                c.set_forward(false);
                c.overlay()
            });
        }
        if self.frame.cursor.as_ref().is_some_and(|c| !c.visible) {
            self.frame.cursor = None;
        }
        Ok(Some(GsTick {
            start,
            fresh,
            t_cap,
            measure,
        }))
    }

    /// Rebuild a lost source in place ([`rebuild_after_capture_loss`]) — send, packetizer,
    /// socket and RTP survive — publish its poke, and reopen the encoder on its first frame.
    /// A source counts as up once that frame arrives. `Err` with no rebuild to run, once
    /// [`count_capture_loss`] has spent the rebuilds, or when no source comes up within the
    /// budget.
    fn rebuild_source(&mut self, e: anyhow::Error) -> Result<()> {
        let Some(rebuild) = self.rebuild else {
            return Err(e).context("capture frame");
        };
        let keepalive = count_capture_loss(
            crate::events::Plane::Gamestream,
            &mut self.rebuilds,
            e,
            &mut **self.capturer,
        )?;
        // The budget follows the session live at the loss; `detect_active_session`
        // answers `none` off Linux, where gamescope does not exist.
        let budget = RebuildBudget::start();
        let mut loss = GsLossRebuild {
            rebuild,
            running: self.running,
            live: crate::vdisplay::compositor_for_kind(
                crate::vdisplay::detect_active_session().kind,
            ),
        };
        let source = rebuild_after_capture_loss(&mut loss, keepalive, &budget)?;
        self.adopt_source(source);
        self.reopen_encoder()
            .context("reopen encoder after rebuild")?;
        self.next_frame = Instant::now();
        tracing::info!("gamestream: source rebuilt — stream continues");
        Ok(())
    }

    /// Stream `source` from its first frame on, in place of the one that ran. The caller reopens
    /// the encoder.
    fn adopt_source(&mut self, (capturer, blend, frame): GsRebuilt) {
        self.plan = gs_session_plan(&self.cfg, blend);
        *self.capturer = capturer;
        self.delivered = false;
        self.asks = SourceAsks::default();
        if let Some(feed) = self.capturer.feed() {
            feed.set_active(true);
        }
        capture::publish_poke(&mut **self.capturer, &self.live.poke);
        self.frame = frame;
    }

    /// Have the source paint the pointer into the picture ([`GsRepaint`]) once the encoder that
    /// was to draw it says it draws none. Read every tick: an encoder can lose its blend with its
    /// first frame or later. A source that does not come up leaves the stream on the one it runs.
    fn on_undrawn_pointer(&mut self) {
        if !self.plan.cursor_blend || self.video.enc.caps().blends_cursor {
            return;
        }
        let Some(repaint) = self.repaint else {
            return;
        };
        let (source, retired) = match repaint() {
            Ok(Some(painted)) => painted,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    "gamestream: the pointer stays out of the picture — the source that paints it \
                     did not come up"
                );
                return;
            }
        };
        self.replace_source(source, retired);
        tracing::info!("gamestream: the compositor paints the pointer into the picture");
    }

    /// Follow the monitor the device is set to ([`GsFollow`]). Read every tick: the look is one
    /// counter until the screen news moves. The client keeps the mode it negotiated.
    fn on_screen_news(&mut self) {
        let Some(follow) = self.follow else {
            return;
        };
        let (source, retired) = match follow() {
            Ok(Some(moved)) => moved,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    "gamestream: the stream stays on its monitor — the other one did not open"
                );
                return;
            }
        };
        self.replace_source(source, retired);
        tracing::info!("gamestream: streamed monitor switched");
    }

    /// Stream `source`, which came up beside the one that ran, and retire the display it
    /// replaced.
    fn replace_source(&mut self, source: GsRebuilt, retired: Option<u64>) {
        self.adopt_source(source);
        // The running encoder takes the new source's frames too: `follow_source_mode` reopens it
        // where their format moved.
        if let Err(e) = self.reopen_encoder() {
            tracing::warn!(
                error = %format!("{e:#}"),
                "gamestream: the encoder did not reopen on the new source — keeping the running one"
            );
        }
        // Dropped above, the old display would else linger as after a disconnect.
        if let Some(generation) = retired {
            crate::vdisplay::registry::retire(generation);
        }
        self.next_frame = Instant::now();
    }

    /// [`GsEncoder::reopen`] at the current frame, plan and rate.
    fn reopen_encoder(&mut self) -> Result<()> {
        self.video.reopen(
            &self.plan,
            &**self.capturer,
            &self.frame,
            &self.cfg,
            self.enc_bps,
        )
    }

    /// [`follow_source_mode`]: the encoder cannot follow a resolution change in place, so it
    /// reopens at the delivered size. GameStream has no mid-stream mode message, so the client
    /// is not told. `false` when a failed reopen spent this tick backing off.
    fn follow_source_mode(&mut self) -> Result<bool> {
        let from = self.video.src;
        let to = (self.frame.format, self.frame.width, self.frame.height);
        let followed = follow_source_mode(
            self,
            from,
            to,
            self.frame_interval,
            Self::reopen_encoder,
            |lp| (&mut lp.video.watchdog, &mut lp.next_frame),
        )?;
        match followed {
            SourceFollow::Unchanged => Ok(true),
            SourceFollow::BackedOff => Ok(false),
            SourceFollow::Reopened(()) => {
                tracing::info!(
                    from = %format!("{}x{} {:?}", from.1, from.2, from.0),
                    to = %format!("{}x{} {:?}", to.1, to.2, to.0),
                    negotiated = ?(self.cfg.width, self.cfg.height),
                    "gamestream: the capture source changed mode mid-stream — reopened the \
                     encoder at the delivered size (the client is not told, and a strict \
                     decoder may not follow)"
                );
                Ok(true)
            }
        }
    }

    /// Hold the next tick `backoff` out and sleep through it.
    fn back_off(&mut self, backoff: Duration) {
        self.next_frame = Instant::now() + backoff;
        std::thread::sleep(backoff);
    }

    /// Submit this tick's frame, hand the ready access units to the packetizer and rebuild a
    /// stalled encoder in place. A full encoder is polled first; one still full gets no frame.
    fn encode_and_send(&mut self, tick: &GsTick) -> Result<GsFlow> {
        self.request_keyframes();
        self.apply_hdr_meta();
        if !self.video.enc.can_submit() {
            let (polled, _) = self.poll_and_recover(tick.start, false)?;
            if !matches!(polled, GsFlow::Next) || !self.video.enc.can_submit() {
                return Ok(polled);
            }
        }
        // A pixel-less frame's encoder (the Windows driver) already holds the access units it
        // owes — waited for after a fresh frame, never on a repeat; every other backend takes
        // this tick's frame.
        let au_wait = if tick.fresh {
            tick.start + self.frame_interval
        } else {
            tick.start
        };
        let owed = crate::send_pacing::owed_aus(&self.frame, &mut *self.video.enc, au_wait);
        let submitted = match owed {
            Some(_) => Ok(()),
            None => {
                let index = self
                    .video
                    .wire
                    .au_seq
                    .wrapping_add(self.video.wire.inflight);
                self.video.enc.submit_indexed(&self.frame, index)
            }
        };
        if let Err(e) = submitted {
            // Owed AUs died with the discarded state. IDR bypasses coalesce: the client must resync.
            let backoff =
                on_submit_error(&mut self.video.watchdog, e, self.frame_interval, || {
                    reset_stalled_encoder(&mut *self.video.enc, || self.video.wire.after_reset())
                })?;
            self.back_off(backoff);
            return Ok(GsFlow::Retry);
        }
        self.video.wire.inflight = self
            .video
            .wire
            .inflight
            .wrapping_add(owed.map_or(1, |n| n as u32));
        let t_enc = tick.start.elapsed();
        let (polled, t_pkt) = self.poll_and_recover(tick.start, owed.is_some())?;
        if matches!(polled, GsFlow::Next) && tick.measure {
            self.note_stages(tick, t_enc, t_pkt, owed.is_some());
        }
        Ok(polled)
    }

    /// Hand every ready access unit to the packetizer, then run the stall rule. With the flow
    /// comes the time from the tick's start to the end of the poll.
    fn poll_and_recover(
        &mut self,
        tick_start: Instant,
        driver: bool,
    ) -> Result<(GsFlow, Duration)> {
        // 90 kHz RTP from wall-clock so a variable capture rate stays correct.
        let ts = (self.stream_start.elapsed().as_secs_f64() * 90_000.0) as u32;
        let (aus, poll_err) = self.poll_aus(tick_start, driver);
        let t_pkt = tick_start.elapsed();
        let flow = if !self.enqueue(aus, ts) {
            GsFlow::End
        } else if self.recover_stall(poll_err)? {
            GsFlow::Retry
        } else {
            GsFlow::Next
        };
        Ok((flow, t_pkt))
    }

    /// One tick's stage timings into the window, and the driver's own stages when it encodes.
    fn note_stages(&mut self, tick: &GsTick, t_enc: Duration, t_pkt: Duration, driver: bool) {
        self.win
            .note(tick.t_cap, t_enc, t_pkt, tick.start.elapsed());
        if driver {
            self.driver
                .note(crate::stats_recorder::DriverSample::from_telemetry(
                    self.video.enc.telemetry().as_ref(),
                ));
        }
    }

    /// Answer the client's lost range with an anchor, and fold this tick's keyframe asks — a range
    /// no anchor covers, a forced IDR, a torn reference — through the gate. A range the last
    /// repair covers asks for nothing: a second answer would cost a second keyframe. Whether the
    /// encoder takes a range is asked at each loss: NVENC on Linux knows it only once its first
    /// frame has opened the session.
    fn request_keyframes(&mut self) {
        let mut want_keyframe = false;
        if let Some((first, last)) = self
            .rfi_range
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            // Wider than RFI_MAX_RANGE is a phantom range — keyframe, never a force-reference.
            let width = (last as u32).wrapping_sub(first as u32);
            // The client gets no mark for the end of a refresh wave, so no wave ends its freeze:
            // a loss with no anchor is a keyframe. Said at each loss, because a reset encoder
            // starts waves again.
            self.video.enc.set_wave_heals(false);
            if self.video.wire.repairs(first, last) {
                tracing::debug!(first, last, "video: lost range already repaired");
            } else if width <= punktfunk_core::packet::RFI_MAX_RANGE
                && !self.video.wire.lost_idr(first, last)
                && self.video.enc.caps().supports_rfi
                && self.video.enc.invalidate_ref_frames(first, last)
            {
                self.video.wire.asked_repair(first, false);
                tracing::debug!(first, last, "video: lost range answered with an anchor");
            } else {
                want_keyframe = true;
            }
        }
        if self.force_idr.swap(false, Ordering::SeqCst) {
            want_keyframe = true;
        }
        // A re-held PipeWire buffer may have torn the reference the encoder last read.
        if std::mem::take(&mut self.asks.idr) {
            want_keyframe = true;
        }
        if self.video.wire.keyframes.due(want_keyframe, Instant::now()) {
            self.video.enc.request_keyframe();
            self.video.wire.asked_repair(0, true);
        } else if want_keyframe {
            tracing::debug!("video: keyframe request held (IDR still in flight)");
        }
    }

    /// Stock Moonlight tone-maps from in-band mastering/CLL SEI on keyframes. `None` is a
    /// no-op. A change goes to the control thread's HDR-mode cue, which an SDR stream leaves off
    /// at 10 bits too.
    fn apply_hdr_meta(&mut self) {
        let hdr_meta = self
            .capturer
            .colour()
            .hdr_meta
            .filter(|_| self.cfg.hdr && gs_bit_depth(self.frame.format) == 10);
        self.video.enc.set_hdr_meta(hdr_meta);
        if hdr_meta != self.published_hdr {
            self.published_hdr = hdr_meta;
            *self.video_hdr.lock().unwrap_or_else(|e| e.into_inner()) = hdr_meta;
        }
    }

    /// Drain every access unit the encoder has ready. A unit goes out under the index its
    /// encoder pinned to it, or numbered on from `au_seq` where the encoder numbers none. A poll
    /// error comes back beside the units drained before it, for the stall recovery. A frame the
    /// encoder dropped is no longer owed. A unit's processing clock starts at `tick_start`, or
    /// at its OS present when the `driver` encoded it, since that encode ran before the tick
    /// began.
    fn poll_aus(&mut self, tick_start: Instant, driver: bool) -> (AuBatch, Option<anyhow::Error>) {
        let mut aus = Vec::new();
        loop {
            let au = match self.video.enc.poll() {
                Ok(Some(au)) => au,
                Ok(None) => return (aus, None),
                Err(e) if e.is::<encode::FrameDropped>() => {
                    self.video.wire.inflight = self.video.wire.inflight.saturating_sub(1);
                    continue;
                }
                Err(e) => return (aus, Some(e)),
            };
            let counted = self.video.wire.au_seq.wrapping_add(aus.len() as u32);
            let idx = self.video.enc.wire_index().unwrap_or(counted);
            let ft = match (au.keyframe, au.recovery_anchor) {
                (true, _) => FrameType::Idr,
                (false, true) => FrameType::Recovery,
                (false, false) => FrameType::P,
            };
            let from = match driver.then(|| instant_of(au.pts_ns)).flatten() {
                Some(present) => present.min(tick_start),
                None => tick_start,
            };
            let mut data = au.data;
            if self.cfg.codec == Codec::H265 && self.video.wire.count.apply(&mut data, au.keyframe)
            {
                self.video.wire.keyframes.owe();
            }
            aus.push((data, ft, idx, from));
            self.video.wire.inflight = self.video.wire.inflight.saturating_sub(1);
            self.video.watchdog.on_au();
            if self.delivered {
                self.rebuilds = 0;
            }
        }
    }

    /// Hand one tick's access units to the packetizer. Never blocks: a full queue drops the
    /// batch and owes an IDR, so encode is never capped. An IDR that goes out starts the
    /// keyframe window, asked for or made by the encoder itself. It or an anchor is the last
    /// repair ([`GsWire::repairs`]). `false` once the packetizer is gone.
    fn enqueue(&mut self, aus: AuBatch, ts: u32) -> bool {
        let Some(&(_, _, last, _)) = aus.last() else {
            return true;
        };
        let next = last.wrapping_add(1);
        let repairs: Vec<(FrameType, u32)> = aus
            .iter()
            .filter(|(_, ft, ..)| *ft != FrameType::P)
            .map(|&(_, ft, index, _)| (ft, index))
            .collect();
        match self.raw_tx.try_send(RawFrame { aus, ts }) {
            Ok(()) => {
                self.sent_batches += 1;
                for (ft, index) in repairs {
                    let idr = ft == FrameType::Idr;
                    if idr {
                        self.video.wire.keyframes.emitted(Instant::now());
                    }
                    self.video.wire.sent_repair(index, idr);
                    tracing::debug!(index, ?ft, "video: repair frame queued");
                }
                self.video.wire.au_seq = next;
            }
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                self.dropped_batches += 1;
                self.video.wire.keyframes.owe();
                // Spend the indexes: the encoder numbered these frames, and the gap is how
                // Moonlight learns they are lost instead of decoding past a missing reference.
                self.video.wire.au_seq = next;
                if self.dropped_batches.is_power_of_two() {
                    tracing::warn!(
                        dropped_batches = self.dropped_batches,
                        "video: pipeline queue full — frame dropped"
                    );
                }
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return false,
        }
        true
    }

    /// A poll error, or the shared stall rule, rebuilds the encoder in place and backs off:
    /// `true` then skips the rest of the tick.
    fn recover_stall(&mut self, poll_err: Option<anyhow::Error>) -> Result<bool> {
        let stalled = self.video.watchdog.on_stall(
            self.video.wire.inflight as usize,
            self.frame_interval,
            poll_err,
            &mut *self.video.enc,
            || self.video.wire.after_reset(),
        )?;
        Ok(stalled.inspect(|&backoff| self.back_off(backoff)).is_some())
    }

    /// The once-a-second window: the streaming line, the recorder's sample, loss adaptation,
    /// then a fresh window.
    fn stats_window(&mut self) {
        let secs = self.fps_t.elapsed().as_secs_f64();
        let win_bytes = self.goodput.swap(0, Ordering::Relaxed);
        // Drain every window so the sender's bounded push buffer stays fresh.
        let mut v_spread =
            std::mem::take(&mut *self.spread_us.lock().unwrap_or_else(|p| p.into_inner()));
        let w = &self.win;
        if self.perf {
            tracing::info!(
                fps = w.fps_count,
                uniq = w.uniq,
                enc_us = w.mx_enc,
                pkt_us = w.mx_pkt,
                send_us = w.mx_send,
                cap_us = w.mx_cap,
                "video: streaming (perf)"
            );
        } else {
            tracing::debug!(
                fps = w.fps_count,
                sent_batches = self.sent_batches,
                dropped_batches = self.dropped_batches,
                "video: streaming"
            );
        }
        let driver_dropped = self
            .video
            .enc
            .telemetry()
            .map_or(self.last_driver_dropped, |t| t.dropped_total);
        if self.stats.is_armed() {
            self.push_sample(secs, win_bytes, &mut v_spread, driver_dropped);
        }
        self.last_driver_dropped = driver_dropped;
        self.driver.reset();
        self.adapt_to_loss();
        self.win = GsWindow::default();
        self.last_dropped_batches = self.dropped_batches;
        self.fps_t = Instant::now();
    }

    /// The window's sample for the stats recorder. The host sees no receiver loss, FEC
    /// recovery or EAGAIN here: those stay absent.
    fn push_sample(
        &mut self,
        secs: f64,
        win_bytes: u64,
        v_spread: &mut [u32],
        driver_dropped: u64,
    ) {
        let session_id = self.stats.session_id(&mut self.sid, || {
            self.stats.register_session(
                "gamestream",
                self.cfg.width,
                self.cfg.height,
                self.cfg.fps,
                self.cfg.codec.as_str(),
                self.client_label,
            )
        });
        let stages = self.win.stages(self.driver.stages(), v_spread);
        let queue_drops = self
            .dropped_batches
            .saturating_sub(self.last_dropped_batches);
        let pool_drops = driver_dropped.saturating_sub(self.last_driver_dropped);
        self.live
            .bitrate_kbps
            .store(self.adapt.budget_kbps, Ordering::Relaxed);
        let sample = crate::stats_recorder::StatsSample {
            t_ms: 0,
            session_id,
            stages,
            fps: (self.win.uniq as f64 / secs) as f32,
            repeat_fps: (self.win.fps_count.saturating_sub(self.win.uniq) as f64 / secs) as f32,
            mbps: (win_bytes as f64 * 8.0 / secs / 1_000_000.0) as f32,
            // Live wire budget, not the client's ask.
            bitrate_kbps: self.adapt.budget_kbps,
            frames_dropped: Some((queue_drops + pool_drops) as u32),
            packets_dropped: None,
            send_dropped: None,
            fec_recovered: None,
            host_p50_us: None,
            host_p99_us: None,
            rtt_us: None,
            fec_us: None,
            seal_us: None,
            sock_us: None,
        };
        self.stats.push_sample(session_id, sample);
    }

    /// Step [`GsAdapt`] on the window's client-reported loss. The wire never exceeds the live
    /// budget, so a refused in-place retarget turns adaptation off for the session: raising
    /// FEC with a frozen encoder rate would overshoot. An encoder that takes the rate late makes
    /// parity wait for it ([`Self::settle_parity`]).
    fn adapt_to_loss(&mut self) {
        if !(self.adapt_supported && gs_adapt_enabled()) {
            return;
        }
        let lost_delta = self.losses.close(self.loss);
        if !self.adapt.step(lost_delta) {
            return;
        }
        let new_enc = gs_encoder_bps(&self.cfg, self.adapt.budget_kbps, self.adapt.fec_pct);
        if !self.video.enc.reconfigure_bitrate(new_enc) {
            self.adapt = GsAdapt::new(self.fec_pct, self.cfg.bitrate_kbps);
            self.adapt_supported = false;
            self.parity_waits = None;
            tracing::info!(
                "gamestream: encoder can't retarget in place — loss adaptation off \
                 for this session (FEC/bitrate stay at the configured values)"
            );
            return;
        }
        self.enc_bps = new_enc;
        if self.video.enc.bitrate_retarget_is_synchronous() {
            self.publish_adapted();
        } else {
            self.parity_waits = Some(new_enc);
        }
    }

    /// The step an encoder took late, once it runs the new rate ([`settled_within`]). One that
    /// stayed above it leaves parity as it is, and the next lossy window asks again from there.
    fn settle_parity(&mut self) {
        let Some(want_bps) = self.parity_waits else {
            return;
        };
        let Some(fits) = settled_within(&*self.video.enc, self.cfg.codec, want_bps) else {
            return;
        };
        if fits {
            self.publish_adapted();
        } else {
            self.parity_waits = None;
            let applied = self.fec_pct_live.load(Ordering::Relaxed);
            tracing::debug!(
                requested_fec_pct = self.adapt.fec_pct,
                applied_fec_pct = applied,
                "gamestream: FEC held — encoder did not take the matching bitrate"
            );
            self.adapt.fec_pct = applied;
        }
    }

    /// The encoder runs at the adapted rate: parity and the pacer follow it.
    fn publish_adapted(&mut self) {
        self.parity_waits = None;
        self.fec_pct_live
            .store(self.adapt.fec_pct, Ordering::Relaxed);
        self.stream_bps.store(self.enc_bps, Ordering::Relaxed);
        tracing::info!(
            lost = self.losses.lost,
            fec_pct = self.adapt.fec_pct,
            budget_kbps = self.adapt.budget_kbps,
            enc_bps = self.enc_bps,
            "gamestream: adapted FEC/bitrate to client-reported loss"
        );
    }
}

/// [`encoder_bps_for_budget`] under the client's wire budget, `packetSize + 16 − 32` payload
/// bytes a packet. No audio reservation: Moonlight's bitrate is video-only. PyroWave codes
/// every frame to rate ÷ fps, so its rate stops where a frame would outgrow the wire.
fn gs_encoder_bps(cfg: &StreamConfig, bitrate_kbps: u32, fec_pct: u8) -> u64 {
    let bps = encoder_bps_for_budget(
        bitrate_kbps,
        0,
        fec_pct,
        (cfg.packet_size + 16).saturating_sub(32),
        WireFraming::Moonlight,
    );
    if cfg.codec != Codec::PyroWave {
        return bps;
    }
    let frame_cap = super::video::max_frame_bytes(cfg.packet_size) as u64;
    bps.min(frame_cap * 8 * u64::from(cfg.fps.max(1)))
}

/// `PUNKTFUNK_GAMESTREAM_ADAPT` off pins the GameStream plane's loss adaptation off — FEC
/// percent and wire budget stay at their configured values for the whole session (the A/B
/// lever). A restart-class row, so the first read holds.
fn gs_adapt_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| pf_host_config::row_bool("PUNKTFUNK_GAMESTREAM_ADAPT"))
}

/// The client-reported loss of one session, cut into the once-a-second windows. The counters it
/// reads run on for the host's lifetime, so a window counts from the total the last one left.
struct LossWindows {
    seen: u64,
    /// The latest window's loss, in data packets.
    lost: u64,
}

impl LossWindows {
    fn new(loss: &super::GsLossStats) -> LossWindows {
        LossWindows {
            seen: loss.lost.load(Ordering::Relaxed),
            lost: 0,
        }
    }

    /// Close the window: the data packets lost past FEC in it.
    fn close(&mut self, loss: &super::GsLossStats) -> u64 {
        let total = loss.lost.load(Ordering::Relaxed);
        self.lost = total.saturating_sub(std::mem::replace(&mut self.seen, total));
        self.lost
    }
}

/// Loss-driven FEC percent and wire budget, stepped ~1 s from client `0x0201` reports.
/// FEC climbs `+max(5, pct/2)` per lossy window (cap [`Self::FEC_MAX`]) and decays −5 per
/// 8 clean (floor `base_pct`). Budget de-rates ×0.85 from the 2nd consecutive lossy window
/// (floor min(cap, max(¼ cap, 5 Mbps))) and climbs max(cap/20, 500 kbps) per 4 clean. Apply
/// site re-derives the encoder rate under (budget, percent) so the wire never exceeds the live
/// budget.
#[derive(Clone, Copy, Debug)]
struct GsAdapt {
    /// Decay floor.
    base_pct: u8,
    /// Recovery ceiling (client negotiated kbps).
    cap_kbps: u32,
    fec_pct: u8,
    budget_kbps: u32,
    clean: u32,
    lossy: u32,
}

impl GsAdapt {
    const FEC_MAX: u8 = 50;

    fn new(base_pct: u8, cap_kbps: u32) -> GsAdapt {
        GsAdapt {
            base_pct,
            cap_kbps,
            fec_pct: base_pct,
            budget_kbps: cap_kbps,
            clean: 0,
            lossy: 0,
        }
    }

    /// Fold one window's client-reported loss in. Returns whether either lever moved.
    fn step(&mut self, lost_delta: u64) -> bool {
        let before = (self.fec_pct, self.budget_kbps);
        if lost_delta > 0 {
            self.clean = 0;
            self.lossy += 1;
            self.fec_pct = self
                .fec_pct
                .saturating_add((self.fec_pct / 2).max(5))
                .min(Self::FEC_MAX);
            if self.lossy >= 2 {
                let floor = (self.cap_kbps / 4).max(5_000).min(self.cap_kbps);
                self.budget_kbps = ((self.budget_kbps as u64 * 85 / 100) as u32).max(floor);
            }
        } else {
            self.lossy = 0;
            self.clean += 1;
            if self.clean % 8 == 0 && self.fec_pct > self.base_pct {
                self.fec_pct = self.fec_pct.saturating_sub(5).max(self.base_pct);
            }
            if self.clean % 4 == 0 && self.budget_kbps < self.cap_kbps {
                self.budget_kbps = self
                    .budget_kbps
                    .saturating_add((self.cap_kbps / 20).max(500))
                    .min(self.cap_kbps);
            }
        }
        (self.fec_pct, self.budget_kbps) != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(title: &str, cmd: Option<&str>) -> super::super::apps::AppEntry {
        super::super::apps::AppEntry {
            id: 1,
            title: title.to_string(),
            compositor: None,
            cmd: cmd.map(str::to_string),
            library_id: None,
            icon: None,
            prep: Vec::new(),
        }
    }

    /// Desktop / no command must take no lease — a plain desktop stream stays inert.
    #[test]
    fn only_an_entry_that_launches_something_gets_tracked() {
        assert!(resolve_gs_app(None).is_none());
        assert!(resolve_gs_app(Some(&entry("Desktop", None))).is_none());
        assert!(resolve_gs_app(Some(&entry("Blank", Some("   ")))).is_none());

        // Operator-typed command: title is the whole identity; no store id for box art.
        let t = resolve_gs_app(Some(&entry(
            "Steam Big Picture",
            Some("  steam -gamepadui  "),
        )))
        .expect("a command entry is tracked");
        assert_eq!(t.command.as_deref(), Some("steam -gamepadui"));
        assert_eq!(t.game.id, None);
        assert_eq!(t.game.store, None);
        assert_eq!(t.game.title, "Steam Big Picture");
        // PATH lookup, not an absolute executable — the host's child tracks it.
        assert!(t.detect.is_empty());

        let t = resolve_gs_app(Some(&entry("", Some("/opt/game/run")))).expect("tracked");
        assert_eq!(t.game.title, "/opt/game/run");
    }

    /// A driver present 5 ms back starts the processing clock 5 ms back.
    #[test]
    fn instant_of_maps_a_present_stamp_onto_the_monotonic_clock() {
        let now_ns = punktfunk_core::quic::wall_clock_ns();
        let age = instant_of(now_ns - 5_000_000).unwrap().elapsed();
        assert!(
            age >= Duration::from_millis(5) && age < Duration::from_millis(50),
            "{age:?}"
        );
        assert!(instant_of(0).is_none());
        assert!(instant_of(now_ns + 1_000_000_000).is_none());
    }

    /// End-to-end check of the send thread: batches pushed on the channel arrive, complete and
    /// byte-identical, at a peer socket via the paced sendmmsg path.
    #[test]
    fn sender_delivers_batches() {
        let rx_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        // Saturated CI can starve this thread for seconds between recv() wakeups.
        rx_sock
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let tx_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        tx_sock.connect(rx_sock.local_addr().unwrap()).unwrap();

        let running = Arc::new(AtomicBool::new(true));
        let (tx, rx) = std::sync::mpsc::sync_channel::<PacketBatch>(2);
        let (pool_tx, pool_rx) = std::sync::mpsc::sync_channel::<PacketBatch>(4);
        let spread = Arc::new(std::sync::Mutex::new(Vec::new()));
        spawn_sender(
            tx_sock,
            rx,
            Duration::from_millis(8),
            Arc::new(std::sync::atomic::AtomicU64::new(3 * 20_000_000)),
            pool_tx,
            spread.clone(),
            running.clone(),
            Arc::new(|| {}),
            &Default::default(),
        )
        .unwrap();

        // Default rmem (~212 KB) holds ~80 × 1200 B datagrams (~2.5 KB truesize).
        // A bigger burst is silently dropped if this thread never drains concurrently.
        const PER_FRAME: usize = 20;
        let mut sent = Vec::new();
        for f in 0..3u8 {
            let batch: PacketBatch = (0..PER_FRAME as u8)
                .map(|i| {
                    let mut p = vec![0u8; 1200];
                    p[0] = f;
                    p[1] = i;
                    p
                })
                .collect();
            sent.extend(batch.iter().cloned());
            tx.send(batch).unwrap();
        }
        drop(tx);

        let mut got = 0usize;
        let mut buf = [0u8; 2048];
        while got < sent.len() {
            let n = rx_sock.recv(&mut buf).expect("packet within timeout");
            assert_eq!(n, 1200);
            let (f, i) = (buf[0] as usize, buf[1] as usize);
            assert_eq!(&buf[..n], &sent[f * PER_FRAME + i][..], "payload intact");
            got += 1;
        }
        assert_eq!(got, 3 * PER_FRAME);
        assert!(running.load(Ordering::SeqCst), "no spurious client-gone");
        // The sender records spread and recycles after its last send returns, so the final
        // datagram can land first. Recycling follows the spread push in the same iteration.
        for _ in 0..3 {
            pool_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("sender must return spent batches to the pool");
        }
        assert_eq!(spread.lock().unwrap().len(), 3, "per-frame spread recorded");
    }

    /// Both threads that send for a session count as its media threads until they are gone, so a
    /// resume waits for the video port the send thread still holds.
    #[tokio::test]
    async fn a_resume_waits_for_the_threads_that_send() {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = sock.local_addr().unwrap();
        let media = crate::gamestream::MediaThreads::default();
        let (batch_tx, batch_rx) = std::sync::mpsc::sync_channel::<PacketBatch>(2);
        let (pool_tx, pool_rx) = std::sync::mpsc::sync_channel::<PacketBatch>(4);
        spawn_sender(
            sock,
            batch_rx,
            Duration::from_millis(16),
            Arc::new(std::sync::atomic::AtomicU64::new(20_000_000)),
            pool_tx,
            Arc::default(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(|| {}),
            &media,
        )
        .unwrap();
        let (raw_tx, raw_rx) = std::sync::mpsc::sync_channel::<RawFrame>(2);
        spawn_packetizer(
            raw_rx,
            batch_tx,
            pool_rx,
            VideoPacketizer::new(1392, 20, 0),
            Arc::new(std::sync::atomic::AtomicU8::new(20)),
            Arc::default(),
            &media,
        )
        .unwrap();
        assert_eq!(media.wait_idle(Duration::ZERO).await, 2, "both still run");
        assert!(UdpSocket::bind(port).is_err(), "the port is held");
        drop(raw_tx);
        assert_eq!(media.wait_idle(Duration::from_secs(10)).await, 0);
        assert!(UdpSocket::bind(port).is_ok());
    }

    /// The send thread asks for its class at the stream's own rate before it takes a frame, by
    /// the call the native send thread makes.
    #[test]
    fn the_send_thread_is_raised_as_it_starts() {
        // An interval no other test sends at.
        let frame = Duration::from_micros(7_654);
        let (tx, rx) = std::sync::mpsc::sync_channel::<PacketBatch>(1);
        let (pool_tx, pool_rx) = std::sync::mpsc::sync_channel::<PacketBatch>(1);
        spawn_sender(
            UdpSocket::bind("127.0.0.1:0").unwrap(),
            rx,
            frame,
            Arc::new(std::sync::atomic::AtomicU64::new(20_000_000)),
            pool_tx,
            Arc::default(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(|| {}),
            &Default::default(),
        )
        .unwrap();
        drop(tx);
        // The thread drops its end of the pool as it leaves.
        assert!(pool_rx.recv_timeout(Duration::from_secs(10)).is_err());
        let raised = crate::send_pacing::RAISED.lock().unwrap();
        assert!(raised.contains(&frame), "raised at: {raised:?}");
    }

    fn cfg(slices: u32, hdr: bool) -> StreamConfig {
        StreamConfig {
            width: 1920,
            height: 1080,
            fps: 60,
            packet_size: 1392,
            bitrate_kbps: 20_000,
            codec: Codec::H265,
            chroma: encode::ChromaFormat::Yuv420,
            min_fec: 0,
            hdr,
            sdr_bit_depth: 8,
            kept_hdr: None,
            slices,
            single_reference: false,
            encrypt_video: false,
            studio_asked: crate::session_plan::StudioAsk::default(),
            encoder: crate::encode::resolve(),
            mirrored: false,
            joined: None,
        }
    }

    /// A joined display streams at the owner's size, so the encoder fits it into the client's.
    #[test]
    fn a_joined_stream_fits_the_shared_picture_into_the_clients_size() {
        assert_eq!(gs_framing(&cfg(1, false)), None);
        let joined = StreamConfig {
            joined: Some(((3840, 2160, 120), Default::default())),
            ..cfg(1, false)
        };
        assert_eq!(
            gs_framing(&joined),
            Some((punktfunk_core::video_fit::VideoFit::Fit, (1920, 1080)))
        );
    }

    /// A 10-bit SDR stream plans 10 bits without HDR, and its encoder opens at 10 whatever the
    /// frame carries. The encoder of an HDR stream follows the frame.
    #[test]
    fn a_ten_bit_sdr_stream_encodes_ten_bits() {
        use crate::capture::PixelFormat::Bgrx;
        let sdr10 = StreamConfig {
            sdr_bit_depth: 10,
            ..cfg(1, false)
        };
        let plan = gs_session_plan(&sdr10, false);
        assert_eq!((plan.bit_depth, plan.hdr), (10, false));
        assert!(plan.output_format(&sdr10.encoder, false).ten_bit_sdr);
        assert_eq!(gs_open_depth(&plan, Bgrx), 10);
        assert_eq!(
            gs_open_depth(&gs_session_plan(&cfg(1, true), false), Bgrx),
            8
        );
        assert_eq!(
            gs_open_depth(&gs_session_plan(&cfg(1, false), false), Bgrx),
            8
        );
    }

    /// The plan the shared encoder open reads: 4:2:0 at the client's own slice count.
    #[test]
    fn the_plan_keeps_the_clients_slice_count() {
        for slices in [1, 2, 4] {
            let plan = gs_session_plan(&cfg(slices, false), false);
            assert_eq!(plan.slices, slices);
            assert_eq!(plan.chroma, encode::ChromaFormat::Yuv420);
            assert_eq!(plan.bit_depth, 8);
        }
        assert_eq!(gs_session_plan(&cfg(1, true), false).bit_depth, 10);
    }

    /// A client that keeps one reference picture gets an encoder that does.
    #[test]
    fn the_plan_keeps_the_clients_reference_limit() {
        for single_reference in [false, true] {
            let cfg = StreamConfig {
                single_reference,
                ..cfg(1, false)
            };
            let plan = gs_session_plan(&cfg, false);
            assert_eq!(plan.single_reference, single_reference);
        }
    }

    /// Framing (32 B per 1376 B payload) and FEC parity fit inside the configured wire budget.
    #[test]
    fn encoder_rate_fits_inside_the_wire_budget() {
        // 20 Mbps, 20 % FEC, packetSize 1392: enc = 20e6 × 1376/1408 × 100/120.
        let hevc = cfg(1, false);
        let enc = gs_encoder_bps(&hevc, 20_000, 20);
        assert_eq!(enc, 16_287_878);
        let wire = enc * 1408 / 1376 * 120 / 100;
        assert!(wire <= 20_000_000, "wire {wire} exceeds the 20 Mbps budget");
        assert!(
            wire >= 19_800_000,
            "wire {wire} leaves more than 1 % of the budget unused"
        );
        assert_eq!(gs_encoder_bps(&hevc, 20_000, 0), 20_000_000 * 1376 / 1408);
        assert_eq!(gs_encoder_bps(&hevc, 0, 20), 500_000);
    }

    /// PyroWave's frame is rate ÷ fps, so its rate stops at the largest frame the wire carries
    /// (1 Gbps at 60 fps would drop every frame); H.26x keeps the whole budget.
    #[test]
    fn pyrowave_rate_stops_at_the_wire_frame_ceiling() {
        let hevc = cfg(1, false);
        let pyro = StreamConfig {
            codec: Codec::PyroWave,
            ..hevc.clone()
        };
        let cap = super::super::video::max_frame_bytes(1392) as u64 * 8 * 60;
        assert_eq!(gs_encoder_bps(&pyro, 1_000_000, 20), cap);
        assert!(gs_encoder_bps(&hevc, 1_000_000, 20) > cap);
        assert_eq!(
            gs_encoder_bps(&pyro, 20_000, 20),
            gs_encoder_bps(&hevc, 20_000, 20)
        );
    }

    /// FEC climbs fast and decays slow; budget de-rates only under sustained loss.
    #[test]
    fn loss_adaptation_steps_and_bounds() {
        let mut a = GsAdapt::new(20, 20_000);
        for _ in 0..100 {
            assert!(!a.step(0), "clean windows must not change anything at rest");
        }
        assert_eq!((a.fec_pct, a.budget_kbps), (20, 20_000));

        // First lossy: FEC +10, budget holds (one window is a blip).
        assert!(a.step(7));
        assert_eq!((a.fec_pct, a.budget_kbps), (30, 20_000));
        // Second consecutive: budget de-rates ×0.85.
        assert!(a.step(3));
        assert_eq!((a.fec_pct, a.budget_kbps), (45, 17_000));
        for _ in 0..30 {
            a.step(1);
        }
        assert_eq!(a.fec_pct, GsAdapt::FEC_MAX);
        assert_eq!(a.budget_kbps, 5_000, "floor = max(cap/4, 5 Mbps)");

        let mut changes = 0;
        for _ in 0..400 {
            if a.step(0) {
                changes += 1;
            }
            assert!(a.fec_pct >= 20 && a.fec_pct <= GsAdapt::FEC_MAX);
            assert!(a.budget_kbps >= 5_000 && a.budget_kbps <= 20_000);
        }
        assert_eq!((a.fec_pct, a.budget_kbps), (20, 20_000));
        assert!(changes > 0, "recovery must actually step");
        // Relapse resets the clean streak: one lossy window climbs FEC, does not de-rate.
        let budget_before_relapse = a.budget_kbps;
        a.step(2);
        assert_eq!(a.budget_kbps, budget_before_relapse);
        assert!(a.fec_pct > 20);
    }

    /// A session's first window holds its own loss, not what an earlier session's client reported.
    #[test]
    fn a_session_counts_loss_from_its_own_start() {
        let loss = crate::gamestream::GsLossStats::default();
        loss.lost.fetch_add(40, Ordering::Relaxed);
        let mut windows = LossWindows::new(&loss);
        assert_eq!(windows.close(&loss), 0, "the last session's loss");
        loss.lost.fetch_add(3, Ordering::Relaxed);
        assert_eq!(windows.close(&loss), 3);
        assert_eq!(windows.close(&loss), 0);
    }

    /// Budget floor cannot exceed the cap; a session below 5 Mbps never de-rates.
    #[test]
    fn loss_adaptation_tiny_session_never_derates_below_itself() {
        let mut a = GsAdapt::new(20, 4_000);
        for _ in 0..10 {
            a.step(9);
        }
        assert_eq!(a.budget_kbps, 4_000, "floor clamps to the cap");
        assert_eq!(a.fec_pct, GsAdapt::FEC_MAX);
    }

    /// The stall arm of the encode loop, over a loop with nothing behind it: a source that
    /// delivers nothing, an encoder that counts what it is asked, and frames owed on the wire.
    mod stall {
        use super::*;
        use crate::encode_recovery::tests::logged;
        use std::sync::Mutex;

        const STALL_ERROR: &str = "encoder stalled — in-place rebuild unavailable or exhausted";

        /// What the loop asked of the encoder.
        #[derive(Default)]
        struct Asked {
            resets: u32,
            keyframes: u32,
        }

        struct Probe {
            in_place: bool,
            asked: Arc<Mutex<Asked>>,
        }

        impl encode::Encoder for Probe {
            fn submit(&mut self, _frame: &capture::CapturedFrame) -> Result<()> {
                Ok(())
            }
            fn poll(&mut self) -> Result<Option<encode::EncodedFrame>> {
                Ok(None)
            }
            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
            fn reset(&mut self) -> bool {
                self.asked.lock().unwrap().resets += 1;
                self.in_place
            }
            fn request_keyframe(&mut self) {
                self.asked.lock().unwrap().keyframes += 1;
            }
        }

        /// What a loop borrows from its session.
        struct Rig {
            capturer: Box<dyn Capturer>,
            running: Arc<AtomicBool>,
            stop: AtomicBool,
            force_idr: AtomicBool,
            rfi_range: Mutex<Option<(i64, i64)>>,
            loss: crate::gamestream::GsLossStats,
            video_hdr: Mutex<Option<pf_frame::HdrMeta>>,
            stats: Arc<crate::stats_recorder::StatsRecorder>,
            on_lost: crate::gamestream::OnSessionLost,
            live: LiveTelemetry,
            asked: Arc<Mutex<Asked>>,
        }

        impl Rig {
            fn new() -> Rig {
                Rig {
                    capturer: Box::new(pf_capture::FakeCapturer::default()),
                    running: Arc::new(AtomicBool::new(true)),
                    stop: AtomicBool::new(false),
                    force_idr: AtomicBool::new(false),
                    rfi_range: Mutex::new(None),
                    loss: Default::default(),
                    video_hdr: Mutex::new(None),
                    stats: crate::stats_recorder::StatsRecorder::new(
                        std::env::temp_dir().join(format!("pf-gs-stall-{}", std::process::id())),
                    ),
                    on_lost: Arc::new(|| {}),
                    live: LiveTelemetry {
                        bitrate_kbps: Arc::new(std::sync::atomic::AtomicU32::new(0)),
                        capture_health: Arc::new(Mutex::new(None)),
                        poke: Default::default(),
                    },
                    asked: Arc::default(),
                }
            }

            /// A loop at 60 fps whose encoder resets in place or not, with `owed` frames on the
            /// wire.
            fn gs_loop(&mut self, in_place: bool, owed: u32) -> GsLoop<'_> {
                let cfg = cfg(1, false);
                let now = Instant::now();
                let frame = capture::CapturedFrame {
                    width: 4,
                    height: 4,
                    pts_ns: 0,
                    format: capture::PixelFormat::Bgrx,
                    payload: pf_frame::FramePayload::Cpu(vec![0; 64]),
                    cursor: None,
                    provenance: Default::default(),
                };
                let mut keyframes = KeyframeGate::new(Duration::from_millis(100));
                keyframes.owe();
                let (raw_tx, _raw_rx) = std::sync::mpsc::sync_channel(1);
                GsLoop {
                    capturer: &mut self.capturer,
                    rebuild: None,
                    repaint: None,
                    follow: None,
                    plan: gs_session_plan(&cfg, false),
                    cfg,
                    running: &self.running,
                    stop: &self.stop,
                    force_idr: &self.force_idr,
                    rfi_range: &self.rfi_range,
                    loss: &self.loss,
                    video_hdr: &self.video_hdr,
                    stats: &self.stats,
                    client_label: "test",
                    on_lost: &self.on_lost,
                    live: &self.live,
                    frame,
                    video: GsEncoder {
                        enc: Box::new(Probe {
                            in_place,
                            asked: self.asked.clone(),
                        }),
                        src: (capture::PixelFormat::Bgrx, 4, 4),
                        wire: GsWire {
                            au_seq: 1,
                            inflight: owed,
                            keyframes,
                            repair: None,
                            count: Default::default(),
                        },
                        watchdog: EncoderWatchdog::new(),
                    },
                    frame_interval: Duration::from_secs_f64(1.0 / 60.0),
                    next_frame: now,
                    cap_credit: crate::send_pacing::CaptureCredit::new(now),
                    rebuilds: 0,
                    delivered: false,
                    published_hdr: None,
                    asks: SourceAsks::default(),
                    health_published_at: now,
                    stream_start: now,
                    raw_tx,
                    sent_batches: 0,
                    dropped_batches: 0,
                    fec_pct: 20,
                    enc_bps: 20_000_000,
                    adapt: GsAdapt::new(20, 20_000),
                    losses: LossWindows::new(&self.loss),
                    adapt_supported: true,
                    fec_pct_live: Arc::new(std::sync::atomic::AtomicU8::new(20)),
                    parity_waits: None,
                    stream_bps: Arc::new(std::sync::atomic::AtomicU64::new(20_000_000)),
                    goodput: Arc::default(),
                    spread_us: Arc::default(),
                    perf: false,
                    fps_t: now,
                    win: GsWindow::default(),
                    sid: None,
                    driver: Default::default(),
                    last_driver_dropped: 0,
                    last_dropped_batches: 0,
                }
            }
        }

        /// An encoder that draws the pointer while the flag says so.
        struct Draws(Arc<AtomicBool>);

        impl encode::Encoder for Draws {
            fn submit(&mut self, _frame: &capture::CapturedFrame) -> Result<()> {
                Ok(())
            }
            fn poll(&mut self) -> Result<Option<encode::EncodedFrame>> {
                Ok(None)
            }
            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
            fn caps(&self) -> encode::EncoderCaps {
                encode::EncoderCaps {
                    blends_cursor: self.0.load(Ordering::SeqCst),
                    ..Default::default()
                }
            }
        }

        /// A source that paints the pointer in: an 8x8 picture and no blend.
        fn painting() -> GsRebuilt {
            let frame = capture::CapturedFrame {
                width: 8,
                height: 8,
                pts_ns: 0,
                format: capture::PixelFormat::Bgrx,
                payload: pf_frame::FramePayload::Cpu(vec![0; 256]),
                cursor: None,
                provenance: Default::default(),
            };
            (Box::new(pf_capture::FakeCapturer::default()), false, frame)
        }

        /// The encoder was to draw the pointer. Once it says it draws none, at its open or later,
        /// the source is opened again with the pointer in the picture, and nothing asks twice.
        #[test]
        fn a_pointer_the_encoder_cannot_draw_opens_the_source_again() {
            let (draws, asks) = (Arc::new(AtomicBool::new(true)), std::cell::Cell::new(0));
            let repaint = || {
                asks.set(asks.get() + 1);
                Ok(Some((painting(), None)))
            };
            let mut rig = Rig::new();
            let mut lp = rig.gs_loop(true, 0);
            lp.repaint = Some(&repaint);
            lp.video.enc = Box::new(Draws(draws.clone()));
            lp.plan = gs_session_plan(&lp.cfg, true);
            lp.delivered = true;

            lp.on_undrawn_pointer();
            assert_eq!((asks.get(), lp.frame.width), (0, 4), "the encoder draws it");
            draws.store(false, Ordering::SeqCst);
            lp.on_undrawn_pointer();
            assert_eq!((asks.get(), lp.frame.width), (1, 8), "its first frame runs");
            assert!(!lp.plan.cursor_blend && !lp.delivered);
            lp.on_undrawn_pointer();
            assert_eq!(asks.get(), 1);
        }

        /// A source that does not come up leaves the stream on the one it runs.
        #[test]
        fn a_source_that_cannot_paint_the_pointer_leaves_the_stream_as_it_runs() {
            let repaint = || anyhow::bail!("no display");
            let mut rig = Rig::new();
            let mut lp = rig.gs_loop(true, 0);
            lp.repaint = Some(&repaint);
            lp.video.enc = Box::new(Draws(Default::default()));
            lp.plan = gs_session_plan(&lp.cfg, true);
            lp.delivered = true;
            lp.on_undrawn_pointer();
            assert_eq!(lp.frame.width, 4);
            assert!(lp.plan.cursor_blend && lp.delivered);
        }

        /// The loop asks on its own, before it takes a frame.
        #[test]
        fn the_loop_has_an_undrawn_pointer_painted() {
            let asks = std::cell::Cell::new(0);
            let running = std::cell::OnceCell::<Arc<AtomicBool>>::new();
            let repaint = || {
                asks.set(asks.get() + 1);
                running.get().unwrap().store(false, Ordering::SeqCst);
                Ok(None)
            };
            let mut rig = Rig::new();
            running.set(rig.running.clone()).unwrap();
            let mut lp = rig.gs_loop(true, 0);
            lp.repaint = Some(&repaint);
            lp.video.enc = Box::new(Draws(Default::default()));
            lp.plan = gs_session_plan(&lp.cfg, true);
            lp.run().expect("the stream ends as asked");
            assert_eq!(asks.get(), 1);
        }

        /// An encoder that takes a rate after it was asked: the rate it runs at once settled.
        struct Late {
            settled: Arc<AtomicBool>,
            applied_bps: Option<u64>,
        }

        impl encode::Encoder for Late {
            fn submit(&mut self, _frame: &capture::CapturedFrame) -> Result<()> {
                Ok(())
            }
            fn poll(&mut self) -> Result<Option<encode::EncodedFrame>> {
                Ok(None)
            }
            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
            fn reconfigure_bitrate(&mut self, _bps: u64) -> bool {
                true
            }
            fn bitrate_retarget_is_synchronous(&self) -> bool {
                false
            }
            fn retarget_settled(&self) -> bool {
                self.settled.load(Ordering::SeqCst)
            }
            fn applied_bitrate_bps(&self) -> Option<u64> {
                self.applied_bps
            }
        }

        /// Parity a lossy window raised goes out once the encoder runs the lower rate that makes
        /// room for it. An encoder that stayed above that rate leaves parity where it was, unless
        /// it is PyroWave at its smallest frame.
        #[test]
        fn parity_waits_for_an_encoder_that_lowers_its_rate_late() {
            use encode::Codec::{PyroWave, H265};
            for (codec, applied_bps, parity) in [
                (H265, None, 30),
                (H265, Some(20_000_000), 20),
                (PyroWave, Some(31_457_000), 30),
            ] {
                let mut rig = Rig::new();
                let mut lp = rig.gs_loop(true, 0);
                lp.cfg.codec = codec;
                let settled = Arc::new(AtomicBool::new(false));
                lp.video.enc = Box::new(Late {
                    settled: settled.clone(),
                    applied_bps,
                });
                let wire = lp.fec_pct_live.clone();
                lp.loss.lost.fetch_add(3, Ordering::Relaxed);
                lp.adapt_to_loss();
                lp.settle_parity();
                assert_eq!(wire.load(Ordering::Relaxed), 20, "before it settled");
                settled.store(true, Ordering::SeqCst);
                lp.settle_parity();
                assert_eq!(
                    wire.load(Ordering::Relaxed),
                    parity,
                    "{codec:?} {applied_bps:?}"
                );
                assert_eq!(lp.adapt.fec_pct, parity, "the next step starts there");
            }
        }

        /// Moonlight switches its screen to HDR on the cue alone, so a 10-bit SDR stream never
        /// raises it, whatever its source says.
        #[test]
        fn a_ten_bit_sdr_stream_leaves_the_hdr_cue_off() {
            for (hdr, cue) in [(false, None), (true, Some(Default::default()))] {
                let mut rig = Rig::new();
                let mut capturer = pf_capture::FakeCapturer::default();
                capturer.colour.hdr_meta = Some(Default::default());
                rig.capturer = Box::new(capturer);
                let mut lp = rig.gs_loop(true, 0);
                (lp.cfg.hdr, lp.cfg.sdr_bit_depth) = (hdr, 10);
                lp.frame.format = capture::PixelFormat::P010;
                lp.apply_hdr_meta();
                drop(lp);
                assert_eq!(*rig.video_hdr.lock().unwrap(), cue, "hdr {hdr}");
            }
        }

        /// A failed poll rebuilds the encoder in place, drops what it owed, asks it for a
        /// keyframe, settles the loop's own keyframe ask, waits out the first backoff and skips
        /// the rest of the tick.
        #[test]
        fn a_poll_error_resets_the_encoder_and_skips_the_tick() {
            let mut rig = Rig::new();
            let mut lp = rig.gs_loop(true, 40);
            let t0 = Instant::now();
            let mut skip = None;
            let log = logged(|| skip = Some(lp.recover_stall(Some(anyhow::anyhow!("boom")))));
            assert!(skip.unwrap().unwrap(), "the rest of the tick is skipped");
            assert!(t0.elapsed() >= Duration::from_millis(100), "the backoff");
            assert!(lp.next_frame >= t0 + Duration::from_millis(100));
            assert_eq!(lp.video.wire.inflight, 0, "what the encoder owed is gone");
            assert!(lp.video.wire.keyframes.last.is_some_and(|t| t >= t0));
            assert!(
                !lp.video.wire.keyframes.owed,
                "the reset's IDR settles the ask"
            );
            assert_eq!(lp.video.watchdog.resets(), 1);
            drop(lp);
            let asked = rig.asked.lock().unwrap();
            assert_eq!((asked.resets, asked.keyframes), (1, 1));
            assert!(
                log.contains("encode stall detected — encoder rebuilt in place, forcing an IDR")
                    && log.contains("reset=1 max=5 why=poll failed: boom"),
                "{log}"
            );
        }

        /// An encoder that makes one keyframe nobody asked for.
        struct Unasked {
            made: bool,
            asked: Arc<Mutex<Asked>>,
        }

        impl encode::Encoder for Unasked {
            fn submit(&mut self, _frame: &capture::CapturedFrame) -> Result<()> {
                Ok(())
            }
            fn poll(&mut self) -> Result<Option<encode::EncodedFrame>> {
                let first = !std::mem::replace(&mut self.made, true);
                Ok(first.then(|| encode::EncodedFrame {
                    data: vec![0; 4],
                    pts_ns: 0,
                    keyframe: true,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                }))
            }
            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
            fn request_keyframe(&mut self) {
                self.asked.lock().unwrap().keyframes += 1;
            }
        }

        /// A keyframe the encoder made itself holds the client's next ask for the window, as an
        /// asked one does. One that a full queue dropped holds nothing.
        #[test]
        fn a_keyframe_nobody_asked_for_holds_the_next_ask() {
            for (queue_full, forced) in [(false, 0), (true, 1)] {
                let mut rig = Rig::new();
                let asked = rig.asked.clone();
                let mut lp = rig.gs_loop(true, 0);
                // A window no test run outlasts.
                lp.video.wire.keyframes = KeyframeGate::new(Duration::from_secs(600));
                lp.video.enc = Box::new(Unasked {
                    made: false,
                    asked: asked.clone(),
                });
                let (raw_tx, _raw_rx) = std::sync::mpsc::sync_channel(1);
                if queue_full {
                    let aus = Vec::new();
                    assert!(raw_tx.try_send(RawFrame { aus, ts: 0 }).is_ok());
                }
                lp.raw_tx = raw_tx;
                let tick = GsTick {
                    start: Instant::now(),
                    fresh: true,
                    t_cap: Duration::ZERO,
                    measure: false,
                };
                assert!(matches!(lp.encode_and_send(&tick), Ok(GsFlow::Next)));
                lp.force_idr.store(true, Ordering::SeqCst);
                lp.request_keyframes();
                let keyframes = asked.lock().unwrap().keyframes;
                assert_eq!(keyframes, forced, "queue full: {queue_full}");
                assert_eq!(lp.video.wire.keyframes.owed, !queue_full, "held, not lost");
            }
        }

        /// An encoder that learns with its first frame whether it can invalidate references, as
        /// NVENC on Linux does. It logs each range it is given.
        struct LearnsRfi {
            can: Option<bool>,
            supports_rfi: bool,
            ranges: Arc<Mutex<Vec<(i64, i64)>>>,
            asked: Arc<Mutex<Asked>>,
        }

        impl encode::Encoder for LearnsRfi {
            fn submit(&mut self, _frame: &capture::CapturedFrame) -> Result<()> {
                self.can = Some(self.supports_rfi);
                Ok(())
            }
            fn caps(&self) -> encode::EncoderCaps {
                encode::EncoderCaps {
                    supports_rfi: self.can == Some(true),
                    ..Default::default()
                }
            }
            fn invalidate_ref_frames(&mut self, first: i64, last: i64) -> bool {
                self.ranges.lock().unwrap().push((first, last));
                true
            }
            fn poll(&mut self) -> Result<Option<encode::EncodedFrame>> {
                Ok(None)
            }
            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
            fn request_keyframe(&mut self) {
                self.asked.lock().unwrap().keyframes += 1;
            }
        }

        /// A lost range goes to an encoder that found out it takes one after it was opened. One
        /// that takes none is asked for a keyframe.
        #[test]
        fn a_lost_range_goes_by_what_the_encoder_can_do_now() {
            for (supports_rfi, taken, keyframes) in
                [(true, vec![(5, 6)], 0), (false, Vec::new(), 1)]
            {
                let mut rig = Rig::new();
                let asked = rig.asked.clone();
                let ranges = Arc::<Mutex<Vec<_>>>::default();
                let mut lp = rig.gs_loop(true, 0);
                lp.video.wire.keyframes = KeyframeGate::new(Duration::from_millis(100));
                lp.video.enc = Box::new(LearnsRfi {
                    can: None,
                    supports_rfi,
                    ranges: ranges.clone(),
                    asked: asked.clone(),
                });
                let tick = GsTick {
                    start: Instant::now(),
                    fresh: true,
                    t_cap: Duration::ZERO,
                    measure: false,
                };
                assert!(matches!(lp.encode_and_send(&tick), Ok(GsFlow::Next)));
                *lp.rfi_range.lock().unwrap() = Some((5, 6));
                lp.request_keyframes();
                assert_eq!(*ranges.lock().unwrap(), taken, "supports: {supports_rfi}");
                assert_eq!(asked.lock().unwrap().keyframes, keyframes);
            }
        }

        /// An encoder with no anchor for any loss. It answers with a refresh wave until it is
        /// told that none heals, and again after a reset, as the Windows driver's encoder does.
        struct Waves(bool, Arc<Mutex<Asked>>);

        impl encode::Encoder for Waves {
            fn submit(&mut self, _frame: &capture::CapturedFrame) -> Result<()> {
                Ok(())
            }
            fn caps(&self) -> encode::EncoderCaps {
                encode::EncoderCaps {
                    supports_rfi: true,
                    ..Default::default()
                }
            }
            fn set_wave_heals(&mut self, heals: bool) {
                self.0 = heals;
            }
            fn invalidate_ref_frames(&mut self, _first: i64, _last: i64) -> bool {
                self.0
            }
            fn poll(&mut self) -> Result<Option<encode::EncodedFrame>> {
                Ok(None)
            }
            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
            fn reset(&mut self) -> bool {
                self.0 = true;
                true
            }
            fn request_keyframe(&mut self) {
                self.1.lock().unwrap().keyframes += 1;
            }
        }

        /// A Moonlight client gets a keyframe for a loss no anchor covers, never a wave it can't
        /// see the end of, on an encoder just opened and on one just reset.
        #[test]
        fn a_loss_with_no_anchor_is_a_keyframe() {
            let mut rig = Rig::new();
            let asked = rig.asked.clone();
            let mut lp = rig.gs_loop(true, 0);
            lp.video.enc = Box::new(Waves(true, asked.clone()));
            for keyframes in 1..=2 {
                lp.video.wire.keyframes = KeyframeGate::new(Duration::from_millis(100));
                *lp.rfi_range.lock().unwrap() = Some((5, 6));
                lp.request_keyframes();
                assert_eq!(asked.lock().unwrap().keyframes, keyframes);
                assert!(lp.video.enc.reset());
            }
        }

        /// An encoder that answers a loss with an anchor, or with none. It holds `lag` units
        /// back, and logs each range it is given.
        struct Repairs {
            anchors: bool,
            lag: usize,
            keyframe: bool,
            anchor: bool,
            out: std::collections::VecDeque<encode::EncodedFrame>,
            ranges: Arc<Mutex<Vec<(i64, i64)>>>,
            asked: Arc<Mutex<Asked>>,
        }

        impl encode::Encoder for Repairs {
            fn submit(&mut self, _frame: &capture::CapturedFrame) -> Result<()> {
                self.out.push_back(encode::EncodedFrame {
                    data: vec![0; 4],
                    pts_ns: 0,
                    keyframe: std::mem::take(&mut self.keyframe),
                    recovery_anchor: std::mem::take(&mut self.anchor),
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                });
                Ok(())
            }
            fn caps(&self) -> encode::EncoderCaps {
                encode::EncoderCaps {
                    supports_rfi: true,
                    ..Default::default()
                }
            }
            fn invalidate_ref_frames(&mut self, first: i64, last: i64) -> bool {
                self.ranges.lock().unwrap().push((first, last));
                self.anchor = self.anchors;
                self.anchors
            }
            fn poll(&mut self) -> Result<Option<encode::EncodedFrame>> {
                Ok((self.out.len() > self.lag)
                    .then(|| self.out.pop_front())
                    .flatten())
            }
            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
            fn request_keyframe(&mut self) {
                self.keyframe = true;
                self.asked.lock().unwrap().keyframes += 1;
            }
        }

        /// A stream on [`Repairs`] whose first frame, index 0, is an IDR. Each entry of `script`
        /// is a tick with what the client reported before it, [`IDR`] for an IDR request. The
        /// keyframe window has passed at each tick in `past_window`. Returns each frame's type
        /// in wire order, the ranges the encoder got and the keyframes it was asked for.
        fn repaired(
            (anchors, lag): (bool, usize),
            script: &[Option<(i64, i64)>],
            past_window: &[usize],
        ) -> (Vec<FrameType>, Vec<(i64, i64)>, u32) {
            let mut rig = Rig::new();
            let (asked, ranges) = (rig.asked.clone(), Arc::<Mutex<Vec<_>>>::default());
            let mut lp = rig.gs_loop(true, 0);
            // A window no test run outlasts.
            lp.video.wire.keyframes = KeyframeGate::new(Duration::from_secs(600));
            lp.video.wire.au_seq = 0;
            lp.video.enc = Box::new(Repairs {
                anchors,
                lag,
                keyframe: true,
                anchor: false,
                out: Default::default(),
                ranges: ranges.clone(),
                asked: asked.clone(),
            });
            let (raw_tx, raw_rx) = std::sync::mpsc::sync_channel(64);
            lp.raw_tx = raw_tx;
            for (tick, lost) in script.iter().enumerate() {
                if past_window.contains(&tick) {
                    lp.video.wire.keyframes.last = None;
                }
                if *lost == IDR {
                    lp.force_idr.store(true, Ordering::SeqCst);
                } else {
                    *lp.rfi_range.lock().unwrap() = *lost;
                }
                let tick = GsTick {
                    start: Instant::now(),
                    fresh: true,
                    t_cap: Duration::ZERO,
                    measure: false,
                };
                assert!(matches!(lp.encode_and_send(&tick), Ok(GsFlow::Next)));
            }
            let sent = (raw_rx.try_iter())
                .flat_map(|raw| raw.aus.into_iter().map(|(_, ft, ..)| ft))
                .collect();
            let ranges = ranges.lock().unwrap().clone();
            let keyframes = asked.lock().unwrap().keyframes;
            (sent, ranges, keyframes)
        }

        /// An IDR request in a [`repaired`] script.
        const IDR: Option<(i64, i64)> = Some((-1, -1));

        /// Frame 1 is lost and the client names it again with each frame until the anchor comes.
        /// The encoder is asked once, the anchor goes out marked, and no keyframe follows.
        #[test]
        fn a_lost_range_the_client_repeats_gets_one_anchor() {
            use FrameType::{Idr, Recovery, P};
            let script = [None, None, None, Some((1, 2)), None, None, None];
            let (sent, ranges, keyframes) = repaired((true, 0), &script, &[]);
            assert_eq!(sent, [Idr, P, P, Recovery, P, P, P]);
            assert_eq!((ranges, keyframes), (vec![(1, 2)], 0));

            // Two frames were under way when the loss was reported, so the anchor is frame 5.
            let mut script = [None; 10];
            for (tick, last) in [(5, 2), (6, 3), (7, 4), (8, 4)] {
                script[tick] = Some((1, last));
            }
            let (sent, ranges, keyframes) = repaired((true, 2), &script, &[5, 6, 7, 8]);
            assert_eq!(sent, [Idr, P, P, P, P, Recovery, P, P]);
            assert_eq!((ranges, keyframes), (vec![(1, 2)], 0));
        }

        /// The anchor is lost too: the range that names it gets a new one.
        #[test]
        fn a_lost_anchor_is_repaired_again() {
            use FrameType::{Idr, Recovery, P};
            let script = [None, None, Some((1, 1)), None, Some((1, 3)), None];
            let (sent, ranges, keyframes) = repaired((true, 0), &script, &[]);
            assert_eq!(sent, [Idr, P, Recovery, P, Recovery, P]);
            assert_eq!((ranges, keyframes), (vec![(1, 1), (1, 3)], 0));
        }

        /// A loss the encoder has no anchor for gets one keyframe, however often the client names
        /// the range, inside the keyframe window and after it.
        #[test]
        fn a_range_no_anchor_covers_gets_one_keyframe() {
            use FrameType::{Idr, P};
            let mut script = [None; 10];
            for (tick, last) in [(5, 2), (6, 3), (7, 4), (8, 4)] {
                script[tick] = Some((1, last));
            }
            for past_window in [&[5][..], &[5, 6, 7, 8]] {
                let (sent, ranges, keyframes) = repaired((false, 2), &script, past_window);
                assert_eq!(sent, [Idr, P, P, P, P, Idr, P, P]);
                assert_eq!((ranges, keyframes), (vec![(1, 2)], 1));
            }
        }

        /// The IDR itself is lost. Nothing is left to anchor on, so the encoder is asked for a
        /// keyframe and never for an anchor.
        #[test]
        fn a_lost_idr_is_repaired_by_a_keyframe() {
            use FrameType::{Idr, P};
            let script = [None, None, Some((0, 1)), None];
            let (sent, ranges, keyframes) = repaired((true, 0), &script, &[2]);
            assert_eq!(sent, [Idr, P, Idr, P]);
            assert_eq!((ranges, keyframes), (vec![], 1));
        }

        /// A client that asks for IDRs gets one per window and never sees a recovery frame.
        #[test]
        fn a_client_that_asks_for_idrs_gets_no_recovery_frame() {
            use FrameType::{Idr, P};
            let script = [None, None, IDR, IDR, None, IDR];
            let (sent, ranges, keyframes) = repaired((true, 0), &script, &[2, 5]);
            assert_eq!(sent, [Idr, P, Idr, P, P, Idr]);
            assert_eq!((ranges, keyframes), (vec![], 2));
        }

        /// An IDR the encoder also calls an anchor is an IDR on the wire.
        #[test]
        fn an_idr_that_is_an_anchor_stays_an_idr() {
            use FrameType::{Idr, P};
            let mut rig = Rig::new();
            let mut lp = rig.gs_loop(true, 0);
            let unit = |keyframe, recovery_anchor| encode::EncodedFrame {
                data: vec![0; 4],
                pts_ns: 0,
                keyframe,
                recovery_anchor,
                recovery_point: false,
                recovery_close: false,
                chunk_aligned: false,
            };
            lp.video.enc = Box::new(Repairs {
                anchors: true,
                lag: 0,
                keyframe: false,
                anchor: false,
                out: [unit(true, true), unit(false, true), unit(false, false)].into(),
                ranges: Default::default(),
                asked: Default::default(),
            });
            let (aus, _) = lp.poll_aus(Instant::now(), false);
            let types: Vec<_> = aus.iter().map(|(_, ft, ..)| *ft).collect();
            assert_eq!(types, [Idr, FrameType::Recovery, P]);
        }

        /// A full encoder is polled before it gets a frame and gets none while it stays full. A
        /// frame it dropped is forgotten, with no reset and no keyframe.
        #[test]
        fn a_full_encoder_is_polled_before_it_gets_a_frame() {
            use crate::encode_recovery::tests::{TwoSlots, FULL_THEN_DROPPED};
            let mut rig = Rig::new();
            let mut lp = rig.gs_loop(true, 0);
            lp.video.wire = GsWire {
                au_seq: 0,
                inflight: 0,
                keyframes: KeyframeGate::new(Duration::from_millis(100)),
                repair: None,
                count: Default::default(),
            };
            let (enc, asks) = TwoSlots::new(&FULL_THEN_DROPPED, Default::default());
            lp.video.enc = Box::new(enc);
            let (raw_tx, raw_rx) = std::sync::mpsc::sync_channel(2);
            lp.raw_tx = raw_tx;
            let mut owed = Vec::new();
            for _ in 0..6 {
                let tick = GsTick {
                    start: Instant::now(),
                    fresh: true,
                    t_cap: Duration::ZERO,
                    measure: false,
                };
                assert!(matches!(lp.encode_and_send(&tick), Ok(GsFlow::Next)));
                owed.push(lp.video.wire.inflight);
            }
            assert_eq!(owed, [1, 2, 2, 2, 2, 2]);
            assert_eq!(raw_rx.try_iter().count(), 2, "units sent");
            let asks = asks.lock().unwrap();
            assert_eq!(asks.submits, [0, 1, 1, 2, 3]);
            assert_eq!((asks.resets, asks.keyframes), (0, 0));
        }

        /// An encoder that numbers its own units left out the indexes of frames it dropped. Its
        /// units are queued under its indexes, and a full queue spends them the same way, so
        /// Moonlight sees every gap.
        #[test]
        fn a_unit_keeps_the_index_its_encoder_gave_it() {
            let mut rig = Rig::new();
            let mut lp = rig.gs_loop(true, 3);
            lp.video.enc = Box::new(Numbered([3, 6].into(), 0));
            let (raw_tx, raw_rx) = std::sync::mpsc::sync_channel(1);
            lp.raw_tx = raw_tx;
            let (aus, err) = lp.poll_aus(Instant::now(), true);
            assert!(err.is_none());
            assert!(lp.enqueue(aus, 0));
            assert_eq!(lp.video.wire.au_seq, 7, "one past the last");

            lp.video.enc = Box::new(Numbered([9].into(), 0));
            let (aus, _) = lp.poll_aus(Instant::now(), true);
            assert!(lp.enqueue(aus, 0));
            assert_eq!(lp.dropped_batches, 1, "the queue was full");
            assert_eq!(lp.video.wire.au_seq, 10, "a dropped batch spends its own");

            let queued: Vec<u32> = (raw_rx.try_iter())
                .flat_map(|raw| raw.aus.into_iter().map(|(_, _, idx, _)| idx))
                .collect();
            assert_eq!(queued, [3, 6]);
        }

        /// A delivered frame and an access unit together refill the rebuild budget; either one
        /// alone does not.
        #[test]
        fn a_frame_that_was_encoded_refills_the_rebuild_budget() {
            for (delivered, encoded, rebuilds) in
                [(true, false, 3), (false, true, 3), (true, true, 0)]
            {
                let mut rig = Rig::new();
                let mut lp = rig.gs_loop(true, 1);
                if delivered {
                    let frame = Rig::new().gs_loop(true, 0).frame;
                    *lp.capturer = Box::new(pf_capture::FakeCapturer {
                        frames: [Ok(Some(frame))].into(),
                        ..Default::default()
                    });
                }
                lp.rebuilds = 3;
                assert!(lp.capture_tick().unwrap().is_some());
                let units = if encoded { [1].into() } else { [].into() };
                lp.video.enc = Box::new(Numbered(units, 0));
                lp.poll_aus(Instant::now(), false);
                assert_eq!(
                    lp.rebuilds, rebuilds,
                    "delivered: {delivered}, encoded: {encoded}"
                );
            }
        }

        /// HEVC with a 4-bit picture count goes out recoded to 16 bits. A session of any other
        /// codec sends the same bytes as they came.
        #[test]
        fn a_narrow_picture_count_is_recoded_for_hevc_alone() {
            use pf_bitstream::h265::poc_widen::poc_lsb_bits;
            use pf_bitstream::testing::{split_h265_aus, H265_POC4};
            let came: Vec<&[u8]> = split_h265_aus(H265_POC4)[..3].to_vec();
            for (codec, bits) in [(Codec::H265, 16), (Codec::H264, 4)] {
                let mut rig = Rig::new();
                let mut lp = rig.gs_loop(true, 3);
                lp.cfg.codec = codec;
                lp.video.enc = Box::new(Coded(came.iter().map(|au| au.to_vec()).collect()));
                let (aus, err) = lp.poll_aus(Instant::now(), false);
                assert!(err.is_none());
                assert_eq!(poc_lsb_bits(&aus[0].0), Some(bits));
                let same = aus.iter().zip(&came).all(|((sent, ..), came)| sent == came);
                assert_eq!(same, codec == Codec::H264);
                assert_eq!(rig.asked.lock().unwrap().keyframes, 0);
            }
        }

        /// An encoder that hands out these units, the first one a keyframe.
        struct Coded(std::collections::VecDeque<Vec<u8>>);

        impl encode::Encoder for Coded {
            fn submit(&mut self, _frame: &capture::CapturedFrame) -> anyhow::Result<()> {
                Ok(())
            }
            fn poll(&mut self) -> anyhow::Result<Option<encode::EncodedFrame>> {
                let keyframe = self.0.len() == 3;
                Ok(self.0.pop_front().map(|data| encode::EncodedFrame {
                    data,
                    pts_ns: 0,
                    keyframe,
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

        /// An encoder that numbers its own units: the indexes to come, then the last one it
        /// handed out.
        struct Numbered(std::collections::VecDeque<u32>, u32);

        impl encode::Encoder for Numbered {
            fn submit(&mut self, _frame: &capture::CapturedFrame) -> anyhow::Result<()> {
                Ok(())
            }
            fn poll(&mut self) -> anyhow::Result<Option<encode::EncodedFrame>> {
                let Some(index) = self.0.pop_front() else {
                    return Ok(None);
                };
                self.1 = index;
                Ok(Some(encode::EncodedFrame {
                    data: vec![0; 8],
                    pts_ns: 0,
                    keyframe: false,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                }))
            }
            fn wire_index(&self) -> Option<u32> {
                Some(self.1)
            }
            fn flush(&mut self) -> anyhow::Result<()> {
                Ok(())
            }
        }

        /// A rung the capture ladder parked resets the encoder in the tick's grab, and the wire
        /// drops what the reset forfeited.
        #[test]
        fn a_parked_encoder_reset_clears_the_wire() {
            use pf_capture::SourceEvent::RunStage;
            let mut rig = Rig::new();
            rig.capturer = Box::new(pf_capture::FakeCapturer {
                events: [vec![RunStage(pf_frame::recovery::Stage::EncoderReset)]].into(),
                supervised: Some(Default::default()),
                ..Default::default()
            });
            let mut lp = rig.gs_loop(true, 40);
            assert!(lp.capture_tick().unwrap().is_some());
            assert_eq!(lp.video.wire.inflight, 0, "what the encoder owed is gone");
            assert!(
                !lp.video.wire.keyframes.owed,
                "the reset's IDR settles the ask"
            );
            drop(lp);
            let asked = rig.asked.lock().unwrap();
            assert_eq!((asked.resets, asked.keyframes), (1, 1));
        }

        /// A frame backlog the stall window cannot explain resets the encoder with no poll
        /// error, and the log names what tripped it.
        #[test]
        fn a_backlog_past_the_window_resets_the_encoder() {
            let mut rig = Rig::new();
            let mut lp = rig.gs_loop(true, 200);
            let mut skip = None;
            let log = logged(|| skip = Some(lp.recover_stall(None)));
            assert!(skip.unwrap().unwrap());
            assert_eq!(lp.video.wire.inflight, 0);
            assert!(log.contains("with 200 frame(s) in flight"), "{log}");
            drop(lp);
            assert_eq!(rig.asked.lock().unwrap().resets, 1);
        }

        /// A healthy tick resets nothing and waits for nothing.
        #[test]
        fn a_healthy_tick_is_left_alone() {
            let mut rig = Rig::new();
            let mut lp = rig.gs_loop(true, 3);
            let before = lp.next_frame;
            assert!(!lp.recover_stall(None).unwrap());
            assert_eq!(lp.next_frame, before);
            assert_eq!(lp.video.wire.inflight, 3);
            drop(lp);
            let asked = rig.asked.lock().unwrap();
            assert_eq!((asked.resets, asked.keyframes), (0, 0));
        }

        /// Once the reset budget is spent the next stall ends the stream with the stall error
        /// over its cause, and neither the encoder nor the wire is touched.
        #[test]
        fn a_spent_reset_budget_ends_the_stream() {
            let mut rig = Rig::new();
            let mut lp = rig.gs_loop(true, 200);
            for _ in 0..crate::encode_recovery::MAX_ENCODER_RESETS {
                lp.video.watchdog.spend(lp.frame_interval);
            }
            let err = lp.recover_stall(Some(anyhow::anyhow!("boom"))).unwrap_err();
            assert_eq!(format!("{err:#}"), format!("{STALL_ERROR}: boom"));
            let err = lp.recover_stall(None).unwrap_err();
            let err = format!("{err:#}");
            assert!(
                err.starts_with(&format!("{STALL_ERROR}: a backlog past the stall window")),
                "{err}"
            );
            assert!(err.ends_with("with 200 frame(s) in flight"), "{err}");
            assert_eq!(lp.video.wire.inflight, 200, "the wire keeps what it owed");
            assert!(lp.video.wire.keyframes.owed);
            drop(lp);
            let asked = rig.asked.lock().unwrap();
            assert_eq!((asked.resets, asked.keyframes), (0, 0));
        }

        /// An encoder with no in-place reset ends the stream the same way. The wire keeps what
        /// it owed, and no keyframe is asked.
        #[test]
        fn an_encoder_with_no_in_place_reset_ends_the_stream() {
            let mut rig = Rig::new();
            let mut lp = rig.gs_loop(false, 40);
            let err = lp.recover_stall(Some(anyhow::anyhow!("boom"))).unwrap_err();
            assert_eq!(format!("{err:#}"), format!("{STALL_ERROR}: boom"));
            assert_eq!(lp.video.wire.inflight, 40);
            drop(lp);
            let asked = rig.asked.lock().unwrap();
            assert_eq!((asked.resets, asked.keyframes), (1, 0));
        }
    }

    /// How GameStream starts a game, through the functions `run` calls, row by row from the
    /// launch table ([`crate::session_launch::launch_rows`]). Each test runs in a child with a
    /// scratch config dir.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    mod launch {
        use super::*;
        use crate::events::SessionEndReason;
        use crate::gamestream::apps::AppEntry;
        use crate::session_launch::launch_rows::{self, Setup, Title};
        use crate::session_launch::seen::{self, Step};
        use punktfunk_core::config::GamepadPref;
        use std::sync::atomic::AtomicUsize;

        /// The paired certificate a Moonlight session names.
        const FP: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

        /// One Moonlight session's game-lifetime wiring and controls, as `start` builds them,
        /// and how often it asked the plane to quit at a game's exit.
        struct Session {
            life: GameLifetime,
            running: AtomicBool,
            lifecycle: crate::lifecycle::Lifecycle,
            /// The session's row, listed before its game starts.
            row: crate::session_status::LiveSessionGuard,
            controls: crate::session_status::SessionControls,
            quits: Arc<AtomicUsize>,
        }

        /// The box owner's profile, as `/launch` finds it.
        fn profile() -> crate::events::ProfileRef {
            crate::events::ProfileRef {
                id: launch_rows::PROFILE.into(),
                display_name: "Owner".into(),
            }
        }

        fn session() -> Session {
            let quit = Arc::new(AtomicBool::new(false));
            let quits = Arc::new(AtomicUsize::new(0));
            let counted = quits.clone();
            Session {
                running: AtomicBool::new(true),
                lifecycle: crate::lifecycle::Lifecycle::with_quit(quit.clone()),
                life: GameLifetime {
                    quit,
                    preempted: Arc::new(AtomicBool::new(false)),
                    hold: Default::default(),
                    fingerprint: Some(FP.into()),
                    profile: Some(profile()),
                    access: Default::default(),
                    owner_ip: launch_rows::PEER.parse().ok(),
                    av_ping: [0; crate::gamestream::AV_PING_LEN],
                    pads: SessionKind::of_game(GamepadPref::Auto),
                    on_game_exit: Arc::new(move || {
                        counted.fetch_add(1, Ordering::SeqCst);
                    }),
                },
                controls: crate::session_status::SessionControls {
                    fingerprint: Some(FP.into()),
                    profile: Some(profile()),
                    ..crate::session_status::SessionControls::open()
                },
                row: crate::session_status::tests::fake_compat().0,
                quits,
            }
        }

        /// The catalog entry a `/launch` names: `name`, a library title of its own.
        fn app(setup: &Setup, name: &str, prep: Vec<crate::hooks::PrepCmd>) -> Option<AppEntry> {
            let missing = match setup.title {
                Title::None => return None,
                Title::Runs => false,
                Title::FilesNeverCome => true,
            };
            let id = launch_rows::add_title(name, missing, &launch_rows::command(), &[]);
            Some(AppEntry {
                library_id: Some(id),
                prep,
                ..entry(name, None)
            })
        }

        /// The ANNOUNCE a row's client sent, at the table's screen.
        fn config(setup: &Setup) -> StreamConfig {
            let (width, height) = launch_rows::SCREEN;
            StreamConfig {
                width,
                height,
                mirrored: setup.mirrored,
                joined: setup
                    .joined
                    .then(|| ((width, height, 60), Default::default())),
                ..cfg(1, false)
            }
        }

        /// [`start_gs_launch`] on the source `setup` describes. The display is not pooled, so it
        /// hands over no seat and no compositor process, as native's registry read finds none.
        fn start(
            setup: &Setup,
            cfg: &StreamConfig,
            launch: crate::session_launch::SessionLaunch,
            session: u64,
        ) -> (
            Option<impl Sized + use<>>,
            Option<crate::gamelease::SessionGuard>,
        ) {
            #[cfg(target_os = "linux")]
            let (compositor, route, spawned_here) = match setup.gamescope {
                None => (crate::vdisplay::Compositor::Kwin, None, false),
                Some(here) => (
                    crate::vdisplay::Compositor::Gamescope,
                    Some(crate::vdisplay::GamescopeRoute::Spawn),
                    here,
                ),
            };
            #[cfg(not(target_os = "linux"))]
            let (compositor, route, spawned_here) = {
                let _ = setup;
                (crate::vdisplay::Compositor::Kwin, None, false)
            };
            let landed = crate::session_launch::Landed::of(
                &Shown(spawned_here),
                compositor,
                route.as_ref(),
                None,
                cfg.joined.is_some(),
            );
            start_gs_launch(launch, &landed, session)
        }

        /// A display that says only whether its acquire spawned gamescope with the launch.
        struct Shown(bool);

        impl crate::vdisplay::VirtualDisplay for Shown {
            fn kind(&self) -> crate::vdisplay::DisplayKind {
                crate::vdisplay::DisplayKind::Own(crate::vdisplay::Compositor::Kwin)
            }
            fn create(
                &mut self,
                _screen: &crate::vdisplay::Screen,
            ) -> anyhow::Result<crate::vdisplay::VirtualOutput> {
                anyhow::bail!("never shown")
            }
            fn nested_launch_started(&self) -> bool {
                self.0
            }
        }

        /// One `/launch` of `app` as `run` makes it, and the steps it took. The launch's prep
        /// and waiting row drop with it.
        fn launch(
            s: &Session,
            setup: &Setup,
            app: Option<&AppEntry>,
        ) -> (
            (
                Option<impl Sized + use<>>,
                Option<crate::gamelease::SessionGuard>,
            ),
            Vec<Step>,
        ) {
            let cfg = config(setup);
            seen::take();
            let (launch, _held) = prepare(s, &cfg, app);
            let pair = start(setup, &cfg, launch, s.row.id);
            (pair, seen::take())
        }

        /// [`prepare_gs_launch`] for `s`, as `run` calls it.
        fn prepare(
            s: &Session,
            cfg: &StreamConfig,
            app: Option<&AppEntry>,
        ) -> (crate::session_launch::SessionLaunch, impl Sized + use<>) {
            let peer = launch_rows::PEER;
            let (life, running) = (&s.life, &s.running);
            prepare_gs_launch(cfg, app, peer, &s.controls, life, &s.lifecycle, running)
        }

        /// The stamp the launch's lease adopts against.
        fn lease_stamp(steps: &[Step]) -> Option<f64> {
            steps.iter().find_map(|s| match s {
                Step::Lease { stamp, .. } => Some(*stamp),
                _ => None,
            })?
        }

        /// Every row of the launch table, through the functions `run` starts a game with.
        #[test]
        fn every_launch_row_runs_through_moonlights_launch() {
            const TEST: &str = "every_launch_row_runs_through_moonlights_launch";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            launch_rows::settings(true);
            for case in launch_rows::cases(FP, FP) {
                let want = case.gamestream;
                let name = format!("{:?}", case.row);
                let app = app(&case.setup, &name, Vec::new());
                let id = app.as_ref().and_then(|a| a.library_id.clone());
                if case.setup.running_already {
                    launch_rows::launched_before(FP, id.as_deref());
                }
                let s = session();
                let ((published, guard), steps) = launch(&s, &case.setup, app.as_ref());
                drop(published);
                let guard = guard.is_some_and(|guard| {
                    drop(guard);
                    launch_rows::reclaimable(FP, id.as_deref())
                });
                let got = launch_rows::answer(steps, guard, Vec::new());
                assert_eq!(got, want, "row {:?}", case.row);
            }
        }

        /// Where the game names the controller, its players are the session's pads or one pad of
        /// that kind, never the pads the device brought last time.
        #[test]
        fn a_games_controller_names_an_emulators_players() {
            const TEST: &str = "a_games_controller_names_an_emulators_players";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            let mut s = session();
            s.life.pads = SessionKind::of_game(GamepadPref::SwitchPro);
            seen::take();
            prepare(&s, &config(&launch_rows::plain()), None);
            let steps = seen::take();
            let Some(Step::Prepare { owner, .. }) = steps.first() else {
                panic!("the launch began with {steps:?}");
            };
            assert_eq!(owner.pad_kind, Some(s.life.pads.kind));
            assert!(owner.roster, "the session's own pads come first");
            assert_eq!(owner.pad_device, None);
        }

        /// A session leaves the pads its device brought for that device's next launch, unless a
        /// game's controller is what they were built as.
        #[test]
        fn a_moonlight_session_leaves_its_devices_pads_for_the_next_launch() {
            const TEST: &str = "a_moonlight_session_leaves_its_devices_pads_for_the_next_launch";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            let kept = || {
                let file = pf_paths::config_dir().join("pad-kinds.json");
                std::fs::read_to_string(file).unwrap_or_default()
            };
            let mut s = session();
            let feed = &s.controls.pads;
            feed.note_pad(0, Some((GamepadPref::SwitchPro, Some(0))));
            s.life.pads = SessionKind::of_game(GamepadPref::SwitchPro);
            s.life.remember_pads(feed);
            assert_eq!(kept(), "", "the game's choice, not the device's");
            s.life.pads = SessionKind::of_game(GamepadPref::Auto);
            s.life.remember_pads(feed);
            let want = serde_json::json!([{ "device": FP, "kinds": ["switchpro"] }]);
            assert_eq!(kept(), want.to_string());
        }

        /// The launch's download wait ends however the session does: a client that is gone, a
        /// steal, TEARDOWN, `/cancel` or an operator's stop.
        #[test]
        fn a_moonlight_launch_stops_waiting_however_its_session_ends() {
            const TEST: &str = "a_moonlight_launch_stops_waiting_however_its_session_ends";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            let gone = |end: &dyn Fn(&Session)| {
                let s = session();
                end(&s);
                seen::take();
                prepare(&s, &config(&launch_rows::plain()), None);
                match seen::take().first() {
                    Some(Step::Prepare { gone, .. }) => *gone,
                    other => panic!("the launch began with {other:?}"),
                }
            };
            assert!(!gone(&|_| {}), "a live session waits");
            assert!(gone(&|s| s.lifecycle.end(SessionEndReason::Lost)), "lost");
            assert!(
                gone(&|s| s.lifecycle.end(SessionEndReason::Stolen)),
                "stolen"
            );
            assert!(
                gone(&|s| s.lifecycle.end(SessionEndReason::StoppedByOperator)),
                "stopped"
            );
            assert!(
                gone(&|s| s.running.store(false, Ordering::SeqCst)),
                "TEARDOWN"
            );
        }

        /// A Moonlight game's exit ends its session as `GameExited` and has the plane quit it,
        /// unless the host keeps the stream up at a game's exit, or the game went down with a
        /// switch of the box's session.
        #[test]
        fn a_moonlight_game_exit_ends_the_session_unless_the_host_keeps_it() {
            const TEST: &str = "a_moonlight_game_exit_ends_the_session_unless_the_host_keeps_it";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            let ends = |name: &str, on_exit: bool, switched: bool| {
                launch_rows::settings(on_exit);
                seen::switch_sessions(switched);
                let setup = launch_rows::plain();
                let app = app(&setup, name, Vec::new());
                let s = session();
                let (_pair, _) = launch(&s, &setup, app.as_ref());
                seen::fire_exit();
                seen::switch_sessions(false);
                (s.lifecycle.reason(), s.quits.load(Ordering::SeqCst))
            };
            assert_eq!(
                ends("Exits", true, false),
                (Some(SessionEndReason::GameExited), 1)
            );
            assert_eq!(ends("Kept", false, false), (None, 0), "the host keeps it");
            #[cfg(target_os = "linux")]
            assert_eq!(ends("Switched", true, true), (None, 0), "a session switch");
        }

        /// A Steam title in a gamescope of its own ends its Moonlight session on gamescope's
        /// atoms. Steam prepares a title in processes that look like the game, so an exit the
        /// lease sees only reports.
        #[cfg(target_os = "linux")]
        #[test]
        fn a_moonlight_steam_title_outlives_steams_preparation() {
            const TEST: &str = "a_moonlight_steam_title_outlives_steams_preparation";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            launch_rows::settings(true);
            let setup = Setup {
                gamescope: Some(true),
                ..launch_rows::plain()
            };
            let command = "steam steam://rungameid/4000";
            let app = AppEntry {
                library_id: Some(launch_rows::add_title("Steam", false, command, &[])),
                ..entry("Steam", None)
            };
            let s = session();
            let _game = launch(&s, &setup, Some(&app));
            seen::fire_exit();
            let ended = (s.lifecycle.reason(), s.quits.load(Ordering::SeqCst));
            // Ends the watch on gamescope's atoms.
            s.lifecycle.end(SessionEndReason::Lost);
            assert_eq!(ended, (None, 0));
        }

        /// The console's row of a Moonlight game names the session that streams it, until the
        /// game's guard drops.
        #[test]
        fn a_moonlight_game_row_names_its_session() {
            const TEST: &str = "a_moonlight_game_row_names_its_session";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            launch_rows::settings(true);
            let setup = launch_rows::plain();
            let app = app(&setup, "Named", Vec::new());
            let s = session();
            let rows = || {
                let games = crate::session_status::games().into_iter();
                games
                    .filter(|g| g.title == "Named")
                    .map(|g| g.session_id)
                    .collect::<Vec<_>>()
            };
            let ((published, _guard), _) = launch(&s, &setup, app.as_ref());
            assert_eq!(rows(), [Some(s.row.id)]);
            drop(published);
            assert_eq!(rows(), []);
        }

        /// A Moonlight session that drops leaves its game a reconnect window, and the next
        /// `/launch` of the title from the same certificate takes it back instead of starting a
        /// second copy. A quit opens no window.
        #[test]
        fn a_dropped_moonlight_session_leaves_its_game_to_the_next_launch() {
            const TEST: &str = "a_dropped_moonlight_session_leaves_its_game_to_the_next_launch";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            launch_rows::settings(true);
            let setup = launch_rows::plain();
            let app = app(&setup, "Reconnect", Vec::new());
            let (first, steps) = launch(&session(), &setup, app.as_ref());
            let first_stamp = lease_stamp(&steps);
            assert!(first_stamp.is_some(), "the first launch's lease is stamped");
            drop(first);
            let pending = crate::gamelease::pending_snapshot();
            assert!(
                pending.iter().any(|(g, _)| g.game.title == "Reconnect"),
                "the drop opened the reconnect window"
            );

            let (second, steps) = launch(&session(), &setup, app.as_ref());
            let spawned = steps.iter().find_map(|s| match s {
                Step::Spawn { now, .. } => Some(*now),
                _ => None,
            });
            assert_eq!(
                spawned,
                Some(false),
                "the next launch starts no second copy"
            );
            assert_eq!(
                lease_stamp(&steps),
                first_stamp,
                "it adopts the first launch"
            );
            drop(second);

            let quit_app = super::launch::app(&setup, "Quit", Vec::new());
            let id = quit_app.as_ref().and_then(|a| a.library_id.clone());
            let s = session();
            let (pair, _) = launch(&s, &setup, quit_app.as_ref());
            s.life.quit.store(true, Ordering::SeqCst);
            drop(pair);
            assert!(
                !launch_rows::reclaimable(FP, id.as_deref()),
                "a quit opens no window"
            );
        }

        /// A Moonlight launch of a title with an audio rule applies it to every live session, its
        /// own row found by the label the registry files it under, and lifts it with what the
        /// launch holds.
        #[test]
        fn a_moonlight_launch_applies_its_titles_audio_rule() {
            const TEST: &str = "a_moonlight_launch_applies_its_titles_audio_rule";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            launch_rows::settings(true);
            let _registry = crate::session_status::tests::registry_lock();
            let row = |client: &str, join| {
                let controls = crate::session_status::SessionControls::open();
                let guard = crate::session_status::register(crate::session_status::Registration {
                    controls: controls.clone(),
                    plane: crate::events::Plane::Gamestream,
                    join,
                    ..crate::session_status::Registration::fake(client)
                });
                (guard, controls.muted)
            };
            let (_own, own) = row(&FP[..12], false);
            let (_joiner, joiner) = row("aabbccddeeff", true);
            let muted = || [&own, &joiner].map(|m| m.load(Ordering::SeqCst));
            let title = serde_json::json!({
                "title": "Ruled", "audio": {"sessions": "launcher"},
                "launch": {"kind": "command", "value": launch_rows::command()},
            });
            let title = crate::library::add_custom(serde_json::from_value(title).unwrap(), false);
            let app = AppEntry {
                library_id: Some(crate::library::GameEntry::from(title.unwrap()).id),
                ..entry("Ruled", None)
            };
            let held = prepare(&session(), &config(&launch_rows::plain()), Some(&app));
            assert_eq!(muted(), [false, true]);
            drop(held);
            assert_eq!(muted(), [false; 2]);
        }

        /// Prep runs before the source opens. At the end the published row drops first, then
        /// the guard, then the source, and prep is undone last, in reverse. `run` holds these as
        /// locals in that order, and so does this test.
        #[test]
        fn moonlight_prep_is_undone_last_in_reverse() {
            const TEST: &str = "moonlight_prep_is_undone_last_in_reverse";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            launch_rows::settings(true);
            let log = pf_paths::config_dir().join("prep.log");
            let setup = launch_rows::plain();
            let app = app(&setup, "Prep", launch_rows::prep_steps(&log));
            let s = session();
            let cfg = config(&setup);
            let at_source_drop = std::sync::Mutex::new(None);
            {
                let (launch, _held) = prepare(&s, &cfg, app.as_ref());
                assert_eq!(launch_rows::log_lines(&log, 2), ["a", "b"]);
                let _source = launch_rows::OnDrop(|| {
                    let seen = (
                        launch_rows::only_grace_row("Prep"),
                        launch_rows::log_lines(&log, 0),
                    );
                    *at_source_drop.lock().unwrap() = Some(seen);
                });
                let _game_life = start(&setup, &cfg, launch, s.row.id);
            }
            let (grace_only, lines) = at_source_drop.lock().unwrap().take().unwrap();
            assert!(
                grace_only,
                "the published row and the guard drop before the source"
            );
            assert_eq!(lines, ["a", "b"], "prep holds while the source drops");
            assert_eq!(
                launch_rows::log_lines(&log, 4),
                ["a", "b", "undo-b", "undo-a"]
            );
        }
    }

    /// What GameStream hands its display and asks of the capture, through the functions `run`
    /// opens its source with. The display records what it holds and never comes up; the
    /// capture keeps its request ([`crate::capture::asked`]).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    mod source {
        use super::*;
        use crate::capture::asked::{self, Asked};
        use crate::session_plan::CaptureBackend;
        use crate::vdisplay::{Compositor, DisplayKind, GamescopeRoute};
        use std::sync::Mutex;

        /// The certificate hash of the paired device a session names.
        const DEVICE: [u8; 32] = [0x5e; 32];

        /// The title a launch hands its display.
        const GAME: &str = "steam steam://rungameid/1";

        /// What a display holds when the registry asks it for a screen.
        #[derive(Debug, Default, PartialEq)]
        struct Handed {
            /// The screen `create` was asked for, as `Debug` prints it.
            screen: Option<String>,
            hdr: bool,
            hw_cursor: bool,
            join_live: bool,
            launch: Option<String>,
            game_kept: bool,
            route: Option<GamescopeRoute>,
            client_fp: Option<[u8; 32]>,
            topology: Option<crate::vdisplay::policy::Topology>,
            client_hdr: Option<pf_frame::HdrMeta>,
            isolation: Option<crate::vdisplay::SessionIsolation>,
            start_report: bool,
        }

        /// What a display was handed, and the quit flag it was handed.
        type Held = Arc<Mutex<(Handed, Option<crate::vdisplay::QuitFlag>)>>;

        /// A display that holds what it is handed and never comes up. Its backend name is its
        /// own, so the registry keeps nothing of it for another test.
        struct Recorder(DisplayKind, Held);

        impl crate::vdisplay::VirtualDisplay for Recorder {
            fn kind(&self) -> DisplayKind {
                self.0
            }
            fn name(&self) -> &'static str {
                "gamestream-recorder"
            }
            fn create(
                &mut self,
                screen: &crate::vdisplay::Screen,
            ) -> anyhow::Result<crate::vdisplay::VirtualOutput> {
                self.1.lock().unwrap().0.screen = Some(format!("{screen:?}"));
                anyhow::bail!("the recorder never comes up")
            }
            fn set_launch_command(&mut self, cmd: Option<String>) {
                self.1.lock().unwrap().0.launch = cmd;
            }
            fn set_game_kept(&mut self, on: bool) {
                self.1.lock().unwrap().0.game_kept = on;
            }
            fn set_gamescope_route(&mut self, route: Option<GamescopeRoute>) {
                self.1.lock().unwrap().0.route = route;
            }
            fn set_session_isolation(&mut self, iso: Option<crate::vdisplay::SessionIsolation>) {
                self.1.lock().unwrap().0.isolation = iso;
            }
            fn set_start_report(&mut self, report: Option<crate::vdisplay::StartReport>) {
                self.1.lock().unwrap().0.start_report = report.is_some();
            }
            fn set_client_identity(&mut self, fingerprint: Option<[u8; 32]>) {
                self.1.lock().unwrap().0.client_fp = fingerprint;
            }
            fn set_topology(&mut self, topology: Option<crate::vdisplay::policy::Topology>) {
                self.1.lock().unwrap().0.topology = topology;
            }
            fn set_join_live(&mut self, on: bool) {
                self.1.lock().unwrap().0.join_live = on;
            }
            fn set_quit_flag(&mut self, quit: crate::vdisplay::QuitFlag) {
                self.1.lock().unwrap().1 = Some(quit);
            }
            fn set_client_hdr(&mut self, hdr: Option<pf_frame::HdrMeta>) {
                self.1.lock().unwrap().0.client_hdr = hdr;
            }
            fn set_hdr(&mut self, on: bool) {
                self.1.lock().unwrap().0.hdr = on;
            }
            fn set_hw_cursor(&mut self, on: bool) {
                self.1.lock().unwrap().0.hw_cursor = on;
            }
        }

        /// A Moonlight session's game-lifetime wiring.
        fn lifetime() -> GameLifetime {
            GameLifetime {
                quit: Arc::new(AtomicBool::new(false)),
                preempted: Arc::new(AtomicBool::new(false)),
                hold: Default::default(),
                fingerprint: Some(hex::encode(DEVICE)),
                profile: None,
                access: Default::default(),
                owner_ip: None,
                av_ping: [0; crate::gamestream::AV_PING_LEN],
                pads: SessionKind::of_game(Default::default()),
                on_game_exit: Arc::new(|| {}),
            }
        }

        /// A session that ends while its video thread waits for the client's first ping frees the
        /// video port inside the 2 s `/resume` gives the thread, and that end is no error.
        #[tokio::test]
        async fn an_ended_session_frees_the_video_port_it_waits_on() {
            let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
            let port = sock.local_addr().unwrap();
            let running = Arc::new(AtomicBool::new(true));
            let flag = running.clone();
            let media = crate::gamestream::MediaThreads::default();
            let (tell, told) = std::sync::mpsc::channel();
            media.track(std::thread::spawn(move || {
                let ended = || !flag.load(Ordering::SeqCst);
                let _ = tell.send(client_endpoint(&sock, &lifetime(), &ended));
            }));
            running.store(false, Ordering::SeqCst);
            let still_running = media.wait_idle(Duration::from_secs(2)).await;
            assert_eq!(still_running, 0, "the ended session's thread still waits");
            assert!(UdpSocket::bind(port).is_ok());
            assert!(told.recv().unwrap().expect("an end is no error").is_none());
        }

        /// What a `compositor` display holds when [`open_gs_source_on`] asks it for a screen,
        /// and whether the only quit flag it was handed is the session's. The registry hands
        /// it the flag off Linux; Linux's registry keeps the flag itself.
        fn opened(
            compositor: Compositor,
            cfg: &StreamConfig,
            command: Option<&str>,
            route: Option<GamescopeRoute>,
        ) -> (Handed, bool) {
            opened_for(GsDevice::of(&lifetime()), compositor, cfg, command, route)
        }

        /// [`opened`] for `device`.
        fn opened_for(
            device: GsDevice,
            compositor: Compositor,
            cfg: &StreamConfig,
            command: Option<&str>,
            route: Option<GamescopeRoute>,
        ) -> (Handed, bool) {
            let held = Held::default();
            let life = lifetime();
            let vd = Box::new(Recorder(DisplayKind::Own(compositor), held.clone()));
            let joined = cfg.joined.clone();
            let connect = false;
            let opened = open_gs_source_on(
                vd,
                cfg,
                command,
                cfg.kept_hdr.is_some(),
                &life,
                &device,
                joined,
                compositor,
                route,
                connect,
                &|| false,
            );
            assert!(opened.is_err(), "the recorder never comes up");
            let (handed, quit) = std::mem::take(&mut *held.lock().unwrap());
            // The handed flag follows the session's, for a display the session took over too.
            life.quit.store(true, Ordering::SeqCst);
            (
                handed,
                quit.map_or(cfg!(target_os = "linux"), |q| q.stops(true)),
            )
        }

        /// The screen [`DEVICE`]'s display of `compositor` is asked for at `(width, height, hz)`.
        fn screen(compositor: Compositor, (width, height, refresh_hz): (u32, u32, u32)) -> String {
            let mode = punktfunk_core::Mode {
                width,
                height,
                refresh_hz,
                refresh_mhz: 0,
            };
            let kind = DisplayKind::Own(compositor);
            let glass = crate::vdisplay::Glass::default();
            let screen = crate::vdisplay::Screen::resolve(kind, mode, Some(DEVICE), glass);
            format!("{screen:?}")
        }

        /// GameStream's own display opens at the client's size and rate, not a multiple, for the
        /// paired device and no glass. It holds the session's HDR, the launch command and the
        /// route, no join, and no client HDR, isolation or start report. No topology is carried
        /// on a host with no saved display settings.
        /// gamescope's capture carries no pointer metadata, so the hardware cursor stays off.
        #[test]
        fn a_moonlight_display_opens_at_the_clients_mode() {
            const TEST: &str = "a_moonlight_display_opens_at_the_clients_mode";
            if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            let cfg = StreamConfig {
                width: 2560,
                height: 1440,
                fps: 120,
                kept_hdr: Some(true),
                ..cfg(1, true)
            };
            let route = Some(GamescopeRoute::Spawn);
            let (handed, quit) = opened(Compositor::Gamescope, &cfg, Some(GAME), route.clone());
            assert!(quit, "the session's quit flag");
            assert_eq!(
                handed,
                Handed {
                    screen: Some(screen(Compositor::Gamescope, (2560, 1440, 120))),
                    hdr: true,
                    hw_cursor: false,
                    join_live: false,
                    launch: Some(GAME.into()),
                    game_kept: true,
                    route,
                    client_fp: Some(DEVICE),
                    topology: None,
                    client_hdr: None,
                    isolation: None,
                    start_report: false,
                }
            );
        }

        /// A joiner opens the owner's display at the owner's mode, lit as the owner lit it,
        /// with join on.
        #[test]
        fn a_moonlight_joiner_opens_the_owners_display() {
            let owner = crate::vdisplay::admission::LiveDisplay {
                compositor: Some(Compositor::Kwin),
                hdr: true,
                ..Default::default()
            };
            let cfg = StreamConfig {
                joined: Some(((3840, 2160, 120), owner)),
                ..cfg(1, false)
            };
            let (handed, quit) = opened(Compositor::Kwin, &cfg, None, None);
            assert!(quit, "the session's quit flag");
            assert_eq!(
                handed,
                Handed {
                    screen: Some(screen(Compositor::Kwin, (3840, 2160, 120))),
                    hdr: true,
                    hw_cursor: false,
                    join_live: true,
                    launch: None,
                    game_kept: false,
                    route: None,
                    client_fp: Some(DEVICE),
                    topology: None,
                    client_hdr: None,
                    isolation: None,
                    start_report: false,
                }
            );
        }

        /// The operator's display setting for a Moonlight device reaches its display, and one
        /// the device made itself does not. A rebuild keeps what the first open settled. A shared
        /// display and a monitor carry none.
        #[test]
        fn a_moonlight_device_opens_under_its_own_display_settings() {
            use crate::session_launch::launch_rows;
            use crate::vdisplay::policy::{prefs, SetBy, Topology};
            const TEST: &str = "a_moonlight_device_opens_under_its_own_display_settings";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            let set = |topology, set_by| {
                let edited = prefs().update(|p| {
                    p.topology = Topology::Primary;
                    let row = p.clients.entry(hex::encode(DEVICE)).or_default();
                    (row.topology, row.set_by) = (Some(topology), set_by);
                    true
                });
                assert!(edited.unwrap());
            };
            let cfg = cfg(1, false);
            let opens = |cfg: &StreamConfig| opened(Compositor::Kwin, cfg, None, None).0;
            set(Topology::Extend, None);
            assert_eq!(opens(&cfg).topology, Some(Topology::Extend));
            set(Topology::Extend, Some(SetBy::Device));
            assert_eq!(opens(&cfg).topology, Some(Topology::Primary));

            let device = GsDevice::of(&lifetime());
            assert_eq!(
                device.topology(&cfg, Compositor::Kwin),
                Some(Topology::Primary)
            );
            set(Topology::Extend, None);
            assert_eq!(
                device.topology(&cfg, Compositor::Kwin),
                Some(Topology::Primary)
            );

            let mirrored = StreamConfig {
                mirrored: true,
                ..cfg.clone()
            };
            assert_eq!(opens(&mirrored).topology, None);
            let joined = StreamConfig {
                joined: Some(((1920, 1080, 60), Default::default())),
                ..cfg
            };
            assert_eq!(opens(&joined).topology, None);
        }

        /// An entry pinned to gamescope sends the session's input to gamescope, not to the
        /// desktop the last session streamed.
        #[cfg(target_os = "linux")]
        #[test]
        fn an_entry_pinned_to_gamescope_takes_the_input_there() {
            use crate::inject::{default_backend, set_backend_id, Backend};
            use crate::session_launch::launch_rows;
            const TEST: &str = "an_entry_pinned_to_gamescope_takes_the_input_there";
            // Answers `--version` with success, which is all a pin asks of a gamescope.
            let installed = [("PUNKTFUNK_GAMESCOPE_BIN", "/bin/true")];
            if !launch_rows::in_scratch_child_with(module_path!(), TEST, &installed) {
                return;
            }
            set_backend_id("kwin");
            let steam = Some(AppKind::SteamMode);
            let (compositor, _) = gs_route(Some(Compositor::Gamescope), steam, false).unwrap();
            assert_eq!(compositor, Compositor::Gamescope);
            assert_eq!(default_backend(), Backend::GamescopeEi);
        }

        /// A display that fails its first create for a moment and every later one for good.
        struct Flaky(Arc<std::sync::atomic::AtomicUsize>);

        impl crate::vdisplay::VirtualDisplay for Flaky {
            fn kind(&self) -> DisplayKind {
                DisplayKind::Own(Compositor::Kwin)
            }
            fn name(&self) -> &'static str {
                "gamestream-flaky"
            }
            fn create(
                &mut self,
                _: &crate::vdisplay::Screen,
            ) -> anyhow::Result<crate::vdisplay::VirtualOutput> {
                match self.0.fetch_add(1, Ordering::SeqCst) {
                    0 => anyhow::bail!("no picture yet"),
                    _ => anyhow::bail!("virtual displays require Linux"),
                }
            }
        }

        /// A Moonlight connect whose display misses an attempt tries it again, as a native
        /// session's bring-up does, until an error that a retry cannot help. So does a display
        /// that replaces one that streams. A rebuild after a loss tries once.
        #[test]
        fn a_moonlight_connect_tries_its_display_again() {
            for (connect, replaces, tries) in
                [(true, None, 2), (false, Some(7), 2), (false, None, 1)]
            {
                let creates = Arc::default();
                let vd = Box::new(Flaky(Arc::clone(&creates)));
                let device = GsDevice::default();
                device.replaces.set(replaces);
                let opened = open_gs_source_on(
                    vd,
                    &cfg(1, false),
                    None,
                    false,
                    &lifetime(),
                    &device,
                    None,
                    Compositor::Kwin,
                    None,
                    connect,
                    &|| false,
                );
                assert!(opened.is_err());
                let tried = creates.load(Ordering::SeqCst);
                assert_eq!(tried, tries, "connect {connect}, replaces {replaces:?}");
            }
        }

        /// Once an encoder drew no pointer, Mutter's display is asked to paint it in and nothing
        /// plans a blend. gamescope's own rule stands: it sends none beside the picture.
        #[cfg(target_os = "linux")]
        #[test]
        fn a_painted_pointer_is_asked_of_the_display_and_the_capture() {
            // PyroWave blends a pointer on every box.
            let cfg = StreamConfig {
                codec: Codec::PyroWave,
                ..cfg(1, false)
            };
            for painted in [false, true] {
                let device = GsDevice::of(&lifetime());
                device.pointer_painted.set(painted);
                let (handed, _) = opened_for(device, Compositor::Mutter, &cfg, None, None);
                assert_eq!(handed.hw_cursor, !painted, "painted: {painted}");
                let blend = gs_cursor_blend(Compositor::Mutter, None, &cfg, painted);
                assert_eq!(blend, !painted, "painted: {painted}");
            }
            let route = GamescopeRoute::Spawn;
            let game = |p| gs_cursor_blend(Compositor::Gamescope, Some(&route), &cfg, p);
            assert_eq!(game(true), game(false));
        }

        /// What [`gs_capture_output`] asks of the capture on a `compositor` output.
        fn capture_asked(
            cfg: &StreamConfig,
            compositor: Compositor,
            route: Option<&GamescopeRoute>,
        ) -> Asked {
            let mode = Some((cfg.width, cfg.height, cfg.fps));
            let vout = crate::vdisplay::VirtualOutput::owned(7, mode, Box::new(()));
            asked::keep();
            let opened = gs_capture_output(vout, cfg, compositor, route, false);
            assert!(opened.is_err(), "the capture keeps its request");
            asked::take().expect("the capture was asked")
        }

        /// GameStream's own display asks the capture for the session plan's format, codec and
        /// capture, the session's encoder, its compositor's producer, the client's rate, the
        /// first screen, a display of its own and no framing. On gamescope the pointer is read
        /// from the nested Xwayland where gamescope paints none.
        #[test]
        fn a_moonlight_display_asks_the_capture_for_its_plan() {
            let cfg = cfg(1, false);
            let encoder = Arc::as_ptr(&cfg.encoder) as usize;
            let output = |blend| {
                format!(
                    "{:?}",
                    gs_session_plan(&cfg, blend).output_format(&cfg.encoder, false)
                )
            };
            assert_eq!(
                capture_asked(&cfg, Compositor::Kwin, None),
                Asked {
                    output: output(false),
                    codec: Some(Codec::H265),
                    encoder,
                    capture: CaptureBackend::Portal,
                    #[cfg(target_os = "linux")]
                    producer: pf_capture::Producer::Kwin,
                    stream_hz: 60,
                    screen: 0,
                    gamescope_cursor: false,
                    mirrored: false,
                    #[cfg(target_os = "macos")]
                    framing: None,
                }
            );
            let route = GamescopeRoute::Spawn;
            let blend = gs_cursor_blend(Compositor::Gamescope, Some(&route), &cfg, false);
            assert_eq!(
                capture_asked(&cfg, Compositor::Gamescope, Some(&route)),
                Asked {
                    output: output(blend),
                    codec: Some(Codec::H265),
                    encoder,
                    capture: CaptureBackend::Portal,
                    #[cfg(target_os = "linux")]
                    producer: pf_capture::Producer::Gamescope,
                    stream_hz: 60,
                    screen: 0,
                    gamescope_cursor: crate::session_plan::gamescope_cursor_for(true, Some(&route)),
                    mirrored: false,
                    #[cfg(target_os = "macos")]
                    framing: None,
                }
            );
        }
    }
}
