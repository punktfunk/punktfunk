//! A session's input and audio planes: the routes it injects and captures through, the side
//! threads it spawns on them, and the guards it holds while it streams. The scope holds the
//! planes and joins the threads.

use super::input::{self, input_thread, ClientInput};
#[cfg(target_os = "linux")]
use super::session_isolation;
use super::IsolationClaim;
use super::{audio::audio_thread, handshake, AudioCapSlot, Punktfunk1Source, SessionKnobs};
use super::{emit_connected, send_hdr_baseline, send_test_feedback};
use super::{Admitted, Agreed, SessionHost, SessionScope, Welcome, Wired};
use crate::inject::InputSender;
use anyhow::{Context, Result};
use std::sync::Arc;

/// This session's input and mic planes. An isolated gamescope session
/// (`compositor_route::session_is_isolated`) gets its own; everyone else shares the
/// host-lifetime ones. Dropping it closes the pinned EIS connection. The isolated sink and mic
/// stay while the registry keeps the display.
pub(super) struct SessionPlanes {
    /// Linux only. Its id is the profile's (`seat_id`), so keep-alive hands a kept spawn back
    /// to the same profile.
    pub(super) isolation: Option<crate::vdisplay::SessionIsolation>,
    /// Pointer and keyboard: the pinned injector, else the host-lifetime one. Swappable.
    pub(super) input_route: input::InputRoute,
    #[cfg(target_os = "linux")]
    pub(super) inj_session_tx: Option<InputSender>,
    /// The 0xCB uplink: the isolated `punktfunk-mic-{id}` pump, else the shared one.
    mic_tx: std::sync::mpsc::SyncSender<crate::audio::MicFrame>,
    /// Owner of the isolated sink and mic. `None` on the shared planes, and for a joiner.
    #[cfg(target_os = "linux")]
    isolated: Option<Arc<super::SessionAudio>>,
    /// The shared mic is the box's default source while this session lives. An isolated
    /// session's own mic is pinned by `PULSE_SOURCE` and claims nothing.
    #[cfg(target_os = "linux")]
    _mic_default: Option<crate::audio::DefaultMicClaim>,
    #[cfg(target_os = "linux")]
    _injector: Option<crate::inject::InjectorService>,
    /// This session's hold on its isolation id.
    #[cfg(target_os = "linux")]
    _claim: Option<IsolationClaim>,
}

impl SessionPlanes {
    /// The planes of the session `n` settled, after the handshake and before the input and audio
    /// threads. They take the isolation id the handshake claimed.
    pub(super) fn for_session(
        n: &handshake::Negotiated,
        inj_tx: &InputSender,
        mic_tx: std::sync::mpsc::SyncSender<crate::audio::MicFrame>,
    ) -> SessionPlanes {
        SessionPlanes::mint(
            n.terms.joined.as_ref(),
            n.isolation.lock().unwrap_or_else(|e| e.into_inner()).take(),
            handshake::AudioPlane::from_welcome(&n.welcome).capture_rate_hz(),
            &n.resolved,
            inj_tx,
            mic_tx,
        )
    }

    /// `claim` is the isolation id the handshake claimed, for a session with planes of its own; a
    /// display it starts makes the sink at `rate_hz`, the capture rate the Welcome stated.
    fn mint(
        joined: Option<&crate::vdisplay::admission::LiveDisplay>,
        claim: Option<IsolationClaim>,
        rate_hz: u32,
        profile: &crate::profiles::Resolved,
        inj_tx: &InputSender,
        mic_tx: std::sync::mpsc::SyncSender<crate::audio::MicFrame>,
    ) -> SessionPlanes {
        #[cfg(target_os = "linux")]
        {
            let mut isolated = None;
            let isolation = match joined {
                // A joiner uses the owner's planes: its input relay and sink. A second mic source
                // of the same name would split the owner's, so its mic stays on the shared one.
                Some(d) => d
                    .isolation
                    .clone()
                    .map(|i| crate::vdisplay::SessionIsolation {
                        mic_source: None,
                        ..i
                    }),
                None => claim.as_ref().map(|claim| {
                    let (iso, audio) = session_isolation(&claim.0, rate_hz);
                    isolated = Some(audio);
                    tracing::info!(id = %claim.0, profile = %profile.id,
                            sink = iso.sink.as_deref().unwrap_or("-"),
                            "isolated gamescope session — per-session input/audio/mic planes");
                    iso
                }),
            };
            let injector = isolation
                .as_ref()
                .map(|i| crate::inject::InjectorService::start_at(i.ei_relay.clone()));
            let inj_session_tx = injector.as_ref().map(|s| s.sender());
            let input_route =
                input::InputRoute::new(inj_session_tx.clone().unwrap_or_else(|| inj_tx.clone()));
            let mic_tx = isolated.as_ref().map_or(mic_tx, |a| a.audio.mic_sender());
            let mic_default = isolated.is_none().then(crate::audio::claim_default_mic);
            SessionPlanes {
                isolation,
                input_route,
                inj_session_tx,
                mic_tx,
                isolated,
                _mic_default: mic_default,
                _injector: injector,
                _claim: claim,
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (joined, claim, rate_hz, profile);
            SessionPlanes {
                isolation: None,
                input_route: input::InputRoute::new(inj_tx.clone()),
                mic_tx,
            }
        }
    }

    /// The isolated sink and mic this session owns. `None` on the shared planes, and for a joiner.
    pub(super) fn isolated_audio(&self) -> Option<Arc<crate::audio::IsolatedAudio>> {
        #[cfg(target_os = "linux")]
        return self.isolated.as_ref().map(|a| a.audio.clone());
        #[cfg(not(target_os = "linux"))]
        None
    }
}

/// The input thread, and the datagram reader that feeds it client input, mic frames and the
/// client's feedback, and that writes a VR session's `poses` to the pose plane. Grants, pad slots
/// and the pad feed come from the session's `controls`; the pointer route, seat devices and mic
/// from the scope's planes; the rumble lease and the Steam pad fold from its `knobs`. The
/// touchpad and pen it builds are the ones in `sinks`. What a game plays on the VR controllers'
/// gamepad goes to `vr_feel`. The scope joins the thread.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_input_plane(
    scope: &mut SessionScope,
    welcome: &Welcome,
    controls: &crate::session_status::SessionControls,
    counters: &Arc<crate::session_status::SessionCounters>,
    frame_map: &input::FrameMap,
    (input_tx, input_rx): (
        std::sync::mpsc::SyncSender<ClientInput>,
        std::sync::mpsc::Receiver<ClientInput>,
    ),
    pad_id: crate::inject::pad_pool::PadIdentity,
    pad_tx: tokio::sync::mpsc::UnboundedSender<input::PadToClient>,
    pad_writes: bool,
    sinks: super::caps::SinkOffers,
    feedback_tx: tokio::sync::mpsc::Sender<punktfunk_core::quic::v2::dgram::Feedback>,
    knobs: SessionKnobs,
    record: Option<super::abr::Recorder>,
    poses: Option<super::stream::vr::VrPoses>,
    vr_feel: Option<super::stream::vr::VrPadFeel>,
) -> Result<()> {
    let conn = scope.conn().clone();
    let mic_tx = scope.planes().mic_tx.clone();
    {
        let conn = conn.clone();
        let stop = scope.life().stop_flag().clone();
        let gamepad = welcome.gamepad;
        // Read HOST_CAP_PAD_AUDIO back off Welcome so the input thread cannot disagree.
        let pad_audio_on = welcome.host_caps & punktfunk_core::quic::HOST_CAP_PAD_AUDIO != 0;
        let grants = controls.grants.clone();
        let pad_slots = controls.pad_slots.clone();
        let shared = controls.shared_pad_slot.clone();
        let frame_map = frame_map.clone();
        let pad_feed = controls.pads.clone();
        let counters = counters.clone();
        let input_route = scope.planes().input_route.clone();
        scope
            .thread("punktfunk1-input", move || {
                input_thread(
                    input_rx,
                    conn,
                    input_route,
                    gamepad,
                    pad_audio_on,
                    pad_id,
                    pad_slots,
                    shared,
                    Some(pad_tx),
                    pad_writes,
                    sinks,
                    grants,
                    frame_map,
                    pad_feed,
                    stop,
                    counters,
                    knobs,
                    vr_feel,
                )
            })
            .context("spawn input thread")?;
    }
    input::spawn_datagram_reader(
        conn,
        controls.grants.clone(),
        counters.clone(),
        mic_tx,
        input_tx,
        feedback_tx,
        record,
        poses,
    );
    Ok(())
}

/// The audio thread, except for the two frame-arithmetic sources: their clients want nothing
/// else on the wire, and the rig's budget carries the audio reservation without a capture
/// behind it. A joiner (`joined`) taps the owner's sink; `published` is where this session's
/// thread names the sink it captures. `pcm_parts` is the session's `FEATURE_PCM_PARTS`.
/// Best-effort: a failed spawn is logged and the session streams without audio, because the
/// other threads are already up.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_audio_plane(
    scope: &mut SessionScope,
    source: Punktfunk1Source,
    audio_cap: &AudioCapSlot,
    welcome: &Welcome,
    joined: Option<&crate::vdisplay::admission::LiveDisplay>,
    published: &Arc<std::sync::Mutex<Option<String>>>,
    controls: &crate::session_status::SessionControls,
    counters: &Arc<crate::session_status::SessionCounters>,
    audio_epochs: Option<
        tokio::sync::mpsc::UnboundedSender<punktfunk_core::quic::v2::msg::AudioConfig>,
    >,
    pcm_parts: bool,
    keeps_host: bool,
) {
    if matches!(
        source,
        Punktfunk1Source::Synthetic | Punktfunk1Source::SyntheticAbr(..)
    ) {
        return;
    }
    let conn = scope.conn().clone();
    let stop = scope.life().stop_flag().clone();
    let cap = audio_cap.clone();
    let channels = welcome.audio_channels;
    // Format from Welcome bytes, not a second evaluation of the gate (config + live property).
    let audio_plane = handshake::AudioPlane::from_welcome(welcome);
    // Read the granted bit back off Welcome, then re-derive the same budget rung from it.
    let budget = handshake::audio_budget(
        welcome.host_caps & punktfunk_core::quic::HOST_CAP_AUDIO_RED != 0,
        welcome.bitrate_kbps,
        channels,
        audio_plane.layout,
    );
    // An isolated session captures its own sink; `None` is the shared path. A joiner taps the
    // sink the owner published: the owner may capture the box's output, not its isolated sink.
    let isolated = scope.planes().isolated_audio();
    let join_live = joined.is_some();
    let tap_from = joined.map(|d| d.audio_sink.clone());
    let published = published.clone();
    let muted = controls.muted.clone();
    let counters = counters.clone();
    let spawned = scope.thread("punktfunk1-audio", move || {
        audio_thread(super::audio::PlaneArgs {
            conn,
            stop,
            audio_cap: cap,
            channels,
            budget,
            plane: audio_plane,
            isolated,
            keeps_host,
            tap: join_live,
            published,
            tap_from,
            muted,
            counters,
            audio_epochs,
            pcm_parts,
        })
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "audio thread spawn failed — session continues without audio");
    }
}

/// What the planes take of the session's lanes.
pub(super) struct PlaneEnds {
    pub(super) input: (
        std::sync::mpsc::SyncSender<ClientInput>,
        std::sync::mpsc::Receiver<ClientInput>,
    ),
    pub(super) pad_id: crate::inject::pad_pool::PadIdentity,
    pub(super) pad_tx: tokio::sync::mpsc::UnboundedSender<input::PadToClient>,
    pub(super) pad_writes: bool,
    pub(super) feedback_tx: tokio::sync::mpsc::Sender<punktfunk_core::quic::v2::dgram::Feedback>,
    pub(super) audio_epochs:
        Option<tokio::sync::mpsc::UnboundedSender<punktfunk_core::quic::v2::msg::AudioConfig>>,
}

/// The planes: the input and mic routes, the input thread and its datagram reader, the
/// admission entry, the audio thread, and the guards held while the session streams.
pub(super) fn spawn_planes(
    scope: &mut SessionScope,
    host: &SessionHost,
    who: &Admitted,
    agreed: &Agreed,
    wired: &Wired,
    ends: PlaneEnds,
) -> Result<()> {
    let (conn, n) = (scope.conn().clone(), &agreed.n);
    let (hello, welcome) = (&n.terms.hello, &n.welcome);
    let joined = n.terms.joined.as_ref();
    // Claiming the default mic is a PipeWire round trip under a 5 s timeout, and this runtime
    // has two workers: off them, as the launch prep.
    scope.set_planes(tokio::task::block_in_place(|| {
        SessionPlanes::for_session(n, &host.inj_tx, host.mic_tx.clone())
    }));
    let PlaneEnds {
        input,
        pad_id,
        pad_tx,
        pad_writes,
        feedback_tx,
        audio_epochs,
    } = ends;
    let (controls, counters) = (&wired.controls, &who.counters);
    let mut poses = n.vr.as_ref().map(super::stream::vr::VrSession::poses);
    if let Some(poses) = &poses {
        poses.send_output(conn.clone(), controls.grants.clone());
    }
    let vr_feel = poses.as_mut().map(|poses| poses.gamepad(hello.gamepad));
    spawn_input_plane(
        scope,
        welcome,
        controls,
        counters,
        &wired.frame_map,
        input,
        pad_id,
        pad_tx,
        pad_writes,
        wired.shared.sinks.clone(),
        feedback_tx,
        who.knobs,
        wired.shared.record.clone(),
        poses,
        vr_feel,
    )?;
    if let Some(vr) = &n.vr {
        vr.tell_of_games(wired.launch_outcome_tx.clone());
        vr.show_on_host(wired.launch_outcome_tx.clone());
        let shows_one = punktfunk_core::quic::v2::registry::FEATURE_SCREENS;
        if n.features.has(shows_one) {
            vr.look_for_flat_games(wired.launch_outcome_tx.clone());
        }
    }
    // Handshake complete: CONNECTED. A client rejected earlier never emits either.
    emit_connected(
        scope,
        crate::events::ClientRef {
            name: wired.client_name.clone().unwrap_or_default(),
            fingerprint: who.fp_hex.clone(),
            plane: conn.plane(),
            preset: n.preset.clone(),
            profile: Some(who.profile_ref.clone()),
        },
    );
    // The audio thread publishes the sink it captures here, for a joiner to tap.
    let audio_sink: Arc<std::sync::Mutex<Option<String>>> = Default::default();
    let live = register_live(scope, n, &audio_sink);
    scope.hold(live);
    // `CLIENT_CAP_KEEP_HOST_AUDIO`: taken before the audio thread spawns, which opens
    // capture straight away and reads this to pick its topology. An isolated session's
    // playthrough reads `keeps_host`; the count only keeps the box's default.
    let keeps_host = hello.client_caps & punktfunk_core::quic::CLIENT_CAP_KEEP_HOST_AUDIO != 0;
    scope.hold(keeps_host.then(crate::audio::capture_policy::keep_host_audio_guard));
    let source = host.opts.source;
    spawn_audio_plane(
        scope,
        source,
        &host.audio_cap,
        welcome,
        joined,
        &audio_sink,
        controls,
        counters,
        audio_epochs,
        n.features
            .has(punktfunk_core::quic::v2::registry::FEATURE_PCM_PARTS),
        keeps_host,
    );
    // Also for a stream that starts SDR on a display lit in HDR: a decoder rebuilt when its
    // content turns HDR is configured before the capture's own metadata arrives. A joiner's
    // stream never turns, nor does one to a client that takes no HDR.
    let turns_hdr = n.terms.verdict.display_hdr
        && hello.video_caps & punktfunk_core::quic::VIDEO_CAP_HDR != 0
        && !n.terms.tenure.join_live();
    if n.terms.verdict.hdr || turns_hdr {
        send_hdr_baseline(&conn, hello.display_hdr);
    }
    if source == Punktfunk1Source::Synthetic && who.knobs.test_feedback {
        send_test_feedback(&conn);
    }
    // `$XDG_RUNTIME_DIR/punktfunk/stream` while this session streams. Retracts on every exit.
    scope.hold(crate::stream_marker::announce(
        crate::stream_marker::StreamInfo {
            width: hello.mode.width,
            height: hello.mode.height,
            refresh_hz: hello.mode.refresh_hz,
            hdr: n.terms.verdict.display_hdr,
            client: wired.client_name.clone().unwrap_or_default(),
            fingerprint: who.fp_hex.clone(),
            launch: hello.launch.clone(),
            plane: conn.plane(),
            preset: n.preset.clone(),
            profile: Some(who.profile_ref.clone()),
        },
    ));
    // Linux `PUNKTFUNK_PIN_CLOCKS`: refcounted vendor clock floor while any session streams.
    #[cfg(target_os = "linux")]
    scope.hold(crate::gpuclocks::session_pin());
    Ok(())
}

/// Mode-conflict admission: the handshake's reservation goes live at the Welcome's mode. Later
/// clients see this identity, mode and stop (and may `steal`), and a joiner finds the display,
/// its route, what it is lit in, the range its capture streams, the planes and the sink
/// `audio_sink` names.
fn register_live(
    scope: &SessionScope,
    n: &super::handshake::Negotiated,
    audio_sink: &Arc<std::sync::Mutex<Option<String>>>,
) -> Option<crate::vdisplay::admission::LiveGuard> {
    let conn = scope.conn();
    let label = conn
        .peer_fingerprint()
        .map(|fp| hex::encode(&fp[..4]))
        .unwrap_or_else(|| "client".to_string());
    let mode = n.welcome.mode;
    let reservation = n
        .reservation
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()?;
    Some(reservation.register(
        (mode.width, mode.height, mode.refresh_hz),
        label,
        crate::vdisplay::admission::LiveDisplay {
            compositor: n.terms.compositor,
            // A joiner reads off it what the capture it shares can do.
            route: crate::vdisplay::GamescopeRoute::captured(
                n.terms.gamescope_route.as_ref(),
                n.terms.tenure.mirrors(),
            ),
            isolation: scope.planes().isolation.clone(),
            audio_sink: audio_sink.clone(),
            hdr: n.terms.verdict.display_hdr,
            format: crate::vdisplay::admission::shares_capture(n.terms.compositor).then_some(
                crate::vdisplay::admission::SampleFormat {
                    bit_depth: n.welcome.bit_depth,
                    chroma_444: n.welcome.chroma_format == punktfunk_core::quic::CHROMA_IDC_444,
                    full_range: n.welcome.color.full_range != 0,
                    hdr: n.welcome.color.is_hdr(),
                },
            ),
            monitor: n.terms.mirrored().map(str::to_owned),
        },
        Some(conn.v2_session().session_id),
    ))
}
