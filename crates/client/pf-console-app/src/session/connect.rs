//! Bringing up a streaming session: capability negotiation and the handshake, then handing the
//! result to `pipeline`, which builds everything that decodes it.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use punktfunk_core::client::{NativeClient, PqPin};
use punktfunk_core::config::{CompositorPref, Mode};
use punktfunk_core::quic;
use punktfunk_core::quic::Codec;

use crate::core::caps::video_caps;
use crate::platform::VideoDecoders;
use crate::services::join::{join_with_timeout, SHUTDOWN_JOIN_TIMEOUT};
use crate::services::store::{CodecPref, GamepadType};
use crate::session::pipeline::{Media, MediaPipeline};
use crate::session::StreamStats;

#[derive(Default)]
pub struct ConnectAttempt {
    state: Arc<std::sync::Mutex<AttemptState>>,
    /// Ends the dial in core, which a wait for the host's operator needs.
    cancelled: Arc<AtomicBool>,
    /// The host said its operator is deciding, and nobody read it yet.
    pending: Arc<AtomicBool>,
}

#[derive(Default)]
struct AttemptState {
    media_started: bool,
    /// What the dial changed of the host's ML-DSA-87 pin: set before media setup, and by
    /// [`ConnectAttempt::keeps_pin`] when the dial fails.
    pq_pin: Option<PqPin>,
}

impl ConnectAttempt {
    /// Ends the dial and refuses media from here on. Returns whether media had already
    /// started, in which case the session's own teardown releases it.
    pub fn cancel(&self) -> bool {
        let state = self.state.lock().expect("connect attempt poisoned");
        self.cancelled.store(true, Ordering::SeqCst);
        state.media_started
    }

    /// `true` once: the host's operator is deciding about this console.
    pub fn take_pending(&self) -> bool {
        self.pending.swap(false, Ordering::Relaxed)
    }

    /// What the dial changed of the host's ML-DSA-87 pin, whether the connect landed or not:
    /// the host may hold it already.
    pub fn pq_pin(&self) -> Option<PqPin> {
        self.state.lock().expect("connect attempt poisoned").pq_pin
    }

    /// The hook that leaves a pin here when the dial that learned it failed.
    fn keeps_pin(&self) -> punktfunk_core::client::PqKeep {
        let state = self.state.clone();
        Arc::new(move |pin| state.lock().expect("connect attempt poisoned").pq_pin = Some(pin))
    }

    fn enter_media(&self) -> Result<()> {
        let mut state = self.state.lock().expect("connect attempt poisoned");
        anyhow::ensure!(
            !self.cancelled.load(Ordering::SeqCst),
            "connection cancelled"
        );
        state.media_started = true;
        Ok(())
    }
}

pub struct Connected {
    pub client: Arc<NativeClient>,
    pub stop: Arc<AtomicBool>,
    input_state: Arc<std::sync::Mutex<crate::core::input::HeldInputs>>,
    /// Live pump counters for stats overlay; see `StreamStats`.
    pub stats: Arc<StreamStats>,
    /// The decode pipeline and the threads that drive it. Kept alive so `shutdown()` can join
    /// them, and so the QUIC close frame goes out before exit.
    pipeline: MediaPipeline,
}

impl Connected {
    /// Stop and join threads, then drop `NativeClient`. Call `disconnect_quit()` first for a
    /// graceful end. Returns `false` if any step outlived `SHUTDOWN_JOIN_TIMEOUT`.
    pub fn shutdown(self) -> bool {
        self.stop.store(true, Ordering::Relaxed);
        let mut clean = self.pipeline.join();
        // `NativeClient::drop` joins its own QUIC-close worker; bound it the same way.
        let client = self.client;
        clean &= join_with_timeout(
            std::thread::spawn(move || drop(client)),
            SHUTDOWN_JOIN_TIMEOUT,
            "client-drop",
            || (),
        );
        clean
    }

    /// [`Self::shutdown`], logging a wedge.
    pub fn shutdown_and_quit(self) {
        if !self.shutdown() {
            tracing::warn!("session teardown timed out; a media thread is still running");
        }
    }
}

/// Everything [`connect`] needs from the chosen target and the user's settings.
///
/// A struct rather than a parameter list: every field comes from exactly those two places, and a
/// positional list of fifteen mostly-scalar arguments is one where a swapped pair still compiles.
pub struct ConnectParams {
    pub host: String,
    pub port: u16,
    /// Requested capture mode; the host clamps it and echoes the result in `client.mode()`.
    pub mode: Mode,
    /// The size the picture is shown at when `mode` is larger: the host scales to it before
    /// encoding ([`punktfunk_core::client::ConnectParams::view`]).
    pub view: Option<(u32, u32)>,
    pub bitrate_kbps: u32,
    /// Automatic bitrate's ceiling in Mbit/s, for a console that can't take more; `None` is
    /// core's own.
    pub abr_max_mbps: Option<u32>,
    /// Automatic bitrate's capacity probe target in kbit/s; `None` is core's own.
    pub abr_probe_kbps: Option<u32>,
    /// The `PyroWave` quality row, in hundredths of a bit per pixel. The host pins `PyroWave`
    /// from this, never from `bitrate_kbps`.
    pub pyrowave_bpp_x100: u16,
    pub hdr_enabled: bool,
    /// Main10 at BT.709 without HDR. Subsumed by `hdr_enabled`.
    pub ten_bit_sdr: bool,
    pub audio_channels: u8,
    /// This client's TLS identity, `(cert_pem, key_pem)`.
    pub identity: (String, String),
    /// What a host that does not know this console lists it as. Pairing sends the same name.
    pub device_name: String,
    /// Trusted host fingerprint from a prior pairing; `None` = trust-on-first-use.
    pub pin: Option<[u8; 32]>,
    /// What this console holds of the host's ML-DSA-87 pin.
    pub pq: Option<PqPin>,
    /// Whether the dial offers this console's ML-DSA-87 identity: only when a saved record names
    /// the host, so the pin the host answers with is kept.
    pub offer_pq: bool,
    /// Game/app handle for the host to launch once the session is up.
    pub launch: Option<String>,
    /// Handshake budget.
    pub timeout: Duration,
    /// Wait past `timeout` for a host whose operator is deciding about this console. Only for a
    /// dial the player can cancel.
    pub waits_for_approval: bool,
    pub codec: CodecPref,
    /// Advisory: the host falls back to its own default when this one is unavailable.
    pub compositor: CompositorPref,
    pub gamepad_type: GamepadType,
    pub cursor_capture: bool,
    /// Pad-audio render bits ([`super::haptics::caps`]); non-zero advertises
    /// `CLIENT_CAP_PAD_AUDIO`. The per-pad declaration rides the arrival, not the handshake.
    pub pad_audio_caps: u8,
    pub present_priority: pf_client_core::trust::PresentPriority,
    /// The host profile to play as; `None` lets the host choose.
    pub profile: Option<String>,
    /// The role or monitor the preset pins (`host_screen`); `None` takes the host card's pick.
    pub screen_wish: Option<quic::v2::hello::ScreenWish>,
}

/// What this client advertises on the wire, clamped to what the console decodes.
struct Negotiated {
    audio_channels: u8,
    /// `quic::VIDEO_CAP_*` bitfield.
    video_caps: u8,
    /// `quic::CODEC_*` bitfield: every codec this client can present.
    video_codecs: u8,
    /// The player's codec, or none for auto.
    preferred_codec: quic::CodecPreference,
    /// Slices per picture to ask for; `0` asks for none.
    slices: u8,
    /// The capture mode to ask for: the player's, at a rate the chosen decoder keeps up with.
    mode: Mode,
}

/// `mode` at 60 Hz where a `picture` of that size at its rate passes the decoder's `ceiling`. A
/// mode at 60 Hz or below, or under no ceiling, is kept.
fn decodable_mode(mode: Mode, picture: (u32, u32), ceiling: Option<u64>) -> Mode {
    let (width, height) = picture;
    let rate = u64::from(width) * u64::from(height) * u64::from(mode.refresh_hz);
    if ceiling.is_none_or(|max| rate <= max) || mode.refresh_hz <= 60 {
        return mode;
    }
    tracing::info!(
        "{width}x{height}@{} outruns this console's decoder — asking for 60 Hz",
        mode.refresh_hz,
    );
    Mode {
        refresh_hz: 60,
        ..mode
    }
}

/// Asks for 60 Hz where the live mode outruns the decoder just opened for `codec`: a host may
/// settle on a codec at the handshake or move to it later. Core logs a refusal.
pub(super) fn fit_mode(client: &NativeClient, decoders: &dyn VideoDecoders, codec: Codec) {
    let (mode, picture) = (client.mode(), client.picture_mode());
    let fit = decodable_mode(
        mode,
        (picture.width, picture.height),
        decoders.max_pixel_rate(codec),
    );
    if fit != mode {
        if let Err(e) = client.request_mode(fit) {
            tracing::warn!("request_mode: {e:#}");
        }
    }
}

impl Negotiated {
    /// **The authoritative capability gate.** Codec, colour path and channel count are settled by
    /// the handshake, BEFORE any decoder opens, so a document carried over from another client
    /// must be clamped here and not merely hidden in the UI: HEVC negotiated onto an H.264-only
    /// decoder is a frozen black stream with no second chance once `Welcome` has resolved. The
    /// slices and the rate asked for are the decoder's own (`decoders`).
    fn clamp(params: &ConnectParams, decoders: &dyn VideoDecoders) -> Self {
        let caps = video_caps();
        let audio_channels = params.audio_channels.min(caps.max_channels);
        if audio_channels < params.audio_channels {
            tracing::info!(
                "audio: {} channel(s) requested, asking for {audio_channels} — this console plays no more",
                params.audio_channels,
            );
        }
        let codecs = caps.codec_prefs();
        let codec_pref = if codecs.contains(&params.codec) {
            params.codec
        } else {
            codecs.first().copied().unwrap_or_default()
        };
        // 10-bit rides HEVC or PyroWave, never H.264. HDR is BT.2020 PQ and needs 10-bit.
        let hdr = params.hdr_enabled && caps.hdr && caps.ten_bit && codec_pref != CodecPref::H264;
        let ten_bit = hdr
            || (params.ten_bit_sdr && caps.ten_bit && caps.hevc && codec_pref != CodecPref::H264);
        let slices = decoders.slices();
        Self {
            audio_channels,
            // The host slices a picture only toward this bit; `slices` names the count.
            video_caps: if slices > 0 {
                quic::VIDEO_CAP_MULTI_SLICE
            } else {
                0
            } | if ten_bit { quic::VIDEO_CAP_10BIT } else { 0 }
                | if hdr { quic::VIDEO_CAP_HDR } else { 0 },
            // Folded from the one codec list so the host's ladder never picks an undecodable lane.
            video_codecs: codecs
                .iter()
                .filter_map(|pref| pref.codec())
                .fold(0, |set, codec| set | codec.bit()),
            preferred_codec: codec_pref
                .codec()
                .map_or(quic::CodecPreference::None, quic::CodecPreference::Known),
            slices,
            mode: decodable_mode(
                params.mode,
                params
                    .view
                    .unwrap_or((params.mode.width, params.mode.height)),
                codec_pref.codec().and_then(|c| decoders.max_pixel_rate(c)),
            ),
        }
    }
}

/// Runs the handshake. Everything wire-facing has already been clamped by [`Negotiated::clamp`].
/// A dial to a saved host offers this console's ML-DSA-87 identity and dials the host's
/// ML-DSA-87 pin once one is held. An identity that can't be read under a confirmed pin is
/// `PairAgain` ([`pf_client_core::trust::pq_trust_of`]). A pin the dial learned before it
/// failed is left on `attempt`.
fn dial(
    params: &ConnectParams,
    negotiated: &Negotiated,
    attempt: &ConnectAttempt,
) -> Result<NativeClient> {
    let identity = params
        .offer_pq
        .then(crate::services::store::pq_identity_or_log)
        .flatten();
    let pq = pf_client_core::trust::pq_trust_of(identity, params.pq).context("connect")?;
    NativeClient::connect(core_params(params, negotiated, pq, attempt)).context("connect")
}

/// What the handshake asks for: the console's request with its wire-facing half as `negotiated`
/// clamped it, and `pq` for the ML-DSA-87 half of the trust.
fn core_params(
    params: &ConnectParams,
    negotiated: &Negotiated,
    pq: Option<punktfunk_core::client::PqTrust>,
    attempt: &ConnectAttempt,
) -> punktfunk_core::client::ConnectParams {
    punktfunk_core::client::ConnectParams {
        compositor: params.compositor,
        // Session-default pad kind; this client drives one pad (index 0), so it equals a
        // per-pad arrival and also reaches hosts without `HOST_CAP_GAMEPAD_STATE`.
        gamepad: params.gamepad_type.to_core(),
        bitrate_kbps: params.bitrate_kbps,
        abr_max_mbps: params.abr_max_mbps,
        abr_probe_kbps: params.abr_probe_kbps,
        pyrowave_bpp_x100: params.pyrowave_bpp_x100,
        slices: negotiated.slices,
        video_caps: negotiated.video_caps,
        // Requested only: `AudioPlayer::new` is built from the RESOLVED `client.audio_channels`.
        audio_channels: negotiated.audio_channels,
        // libopus here decodes either coupling.
        audio_layout: punktfunk_core::audio::AudioLayout::Standard,
        view: params.view,
        video_codecs: negotiated.video_codecs,
        preferred_codec: negotiated.preferred_codec,
        display_hdr: None,
        // See `store::Settings::cursor_capture` for the on/off split.
        client_caps: (if params.cursor_capture {
            0
        } else {
            quic::CLIENT_CAP_CURSOR
        }) | if params.pad_audio_caps != 0 {
            quic::CLIENT_CAP_PAD_AUDIO
        } else {
            0
        },
        // Both lanes take complete AUs, so `frame_parts` stays off.
        // The video thread reopens its decoder on a frame in a new format.
        rebuilds_decoder: true,
        launch: params.launch.clone(),
        pin: params.pin,
        identity: Some(params.identity.clone()),
        name: Some(params.device_name.clone()),
        pq,
        profile: params.profile.clone(),
        screen_wish: params.screen_wish.clone(),
        cancel: Some(attempt.cancelled.clone()),
        on_pq_pin: Some(attempt.keeps_pin()),
        on_pending: params.waits_for_approval.then(|| {
            let pending = attempt.pending.clone();
            let hook: Arc<dyn Fn(String) + Send + Sync> =
                Arc::new(move |_| pending.store(true, Ordering::Relaxed));
            hook
        }),
        ..punktfunk_core::client::ConnectParams::new(
            &params.host,
            params.port,
            negotiated.mode,
            params.timeout,
        )
    }
}

/// The one line that says what the handshake actually settled on.
fn log_handshake(client: &NativeClient, negotiated: &Negotiated) {
    let fp_hex = client
        .host_fingerprint
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
    tracing::info!(
        "connected: codec={} (offered=0x{:02x} preferred=0x{:02x}) \
         compositor={:?} audio_ch={} audio_layout={} color={:?} wire_budget_kbps={} \
         decode_latency={} caps=0x{:02x} fp={fp_hex}",
        client.codec.bit(),
        negotiated.video_codecs,
        negotiated.preferred_codec.bits(),
        client.resolved_compositor(),
        client.audio_channels,
        client.audio_layout,
        client.color,
        client.resolved_bitrate_kbps,
        client.wants_decode_latency(),
        negotiated.video_caps,
    );
}

/// Connects to a punktfunk host and starts the media pipeline. Blocks until the handshake
/// completes, `params.timeout` elapses or `attempt` is cancelled. What the dial changed of the host's ML-DSA-87 pin is
/// left on `attempt` ([`ConnectAttempt::pq_pin`]) before media setup can fail.
pub fn connect(
    params: &ConnectParams,
    media: &Media,
    attempt: &ConnectAttempt,
) -> Result<Connected> {
    let negotiated = Negotiated::clamp(params, media.video.as_ref());
    let client = Arc::new(dial(params, &negotiated, attempt)?);
    attempt
        .state
        .lock()
        .expect("connect attempt poisoned")
        .pq_pin = client.pq_pin;
    log_handshake(&client, &negotiated);
    // Before any pad arrives: core adds the renderer to each pad's arrival.
    for pad in 0..crate::platform::PAD_SLOTS as u8 {
        client.set_pad_audio_caps(pad, params.pad_audio_caps);
    }

    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(StreamStats::default());
    let media = attempt
        .enter_media()
        .and_then(|()| MediaPipeline::build(params, media, &client, &stop, &stats));
    let pipeline = match media {
        Ok(built) => built,
        Err(e) => {
            // Past the handshake the host holds a session for us: end it deliberately.
            client.disconnect_quit();
            return Err(e);
        }
    };

    Ok(Connected {
        client,
        stop,
        input_state: Arc::default(),
        stats,
        pipeline,
    })
}

/// The input path, cloned for the input thread. Button edges go through the held-input ledger
/// so every press has exactly one release.
#[derive(Clone)]
pub struct InputSender {
    client: Arc<NativeClient>,
    held: Arc<std::sync::Mutex<crate::core::input::HeldInputs>>,
}

impl InputSender {
    pub fn send(&self, ev: &punktfunk_core::input::InputEvent) {
        if crate::core::input::HeldInputs::is_edge(ev) {
            self.held
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .send(0, ev, |ev| {
                    let _ = self.client.send_input(ev);
                });
        } else {
            let _ = self.client.send_input(ev);
        }
    }

    /// Releases every key and button the host still holds from this client.
    pub fn release(&self) {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .release(0, |ev| {
                let _ = self.client.send_input(ev);
            });
    }

    pub fn client(&self) -> &Arc<NativeClient> {
        &self.client
    }
}

/// What the loops need from a live session.
impl Connected {
    pub fn input(&self) -> InputSender {
        InputSender {
            client: self.client.clone(),
            held: self.input_state.clone(),
        }
    }

    pub fn is_session_ended(&self) -> bool {
        self.client.is_session_ended()
    }

    /// Why it ended; `Lost` is the one reason worth dialling again.
    pub fn end_reason(&self) -> punktfunk_core::client::PunktfunkEndReason {
        self.client.end_reason()
    }

    /// The sentence for the menu's notice when the session ended on its own.
    pub fn end_message(&self) -> String {
        use pf_l10n::{client, console};
        use punktfunk_core::client::PunktfunkEndReason as R;
        match self.end_reason() {
            R::GameExited => console::console_ended_game_exited(),
            R::HostEnded => console::console_ended_host_ended(),
            R::HostError => client::ended_host_error(),
            R::Lost => client::ended_lost(),
            R::None | R::Local => client::ended_closed(),
        }
        .to_string()
    }

    pub fn disconnect_quit(&self) {
        self.client.disconnect_quit();
    }

    /// The overlay's window of figures, naming the lane that decoded them.
    pub fn hud_snapshot(&self, decoder: &str) -> punktfunk_core::hud::StatsSnapshot {
        let mut snap = self.client.hud_snapshot();
        snap.decoder = decoder.to_string();
        snap
    }

    /// Sample for the overlay only while it shows.
    pub fn set_hud_enabled(&self, on: bool) {
        self.client.set_hud_enabled(on);
    }

    pub fn client(&self) -> &Arc<NativeClient> {
        &self.client
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::caps::VideoCaps;
    use crate::core::media::VideoSink;
    use crate::platform::fake::FakeVideo;
    use crate::platform::StreamSpec;

    const fn mode(width: u32, height: u32, refresh_hz: u32) -> Mode {
        Mode {
            width,
            height,
            refresh_hz,
            refresh_mhz: 0,
        }
    }

    /// 4K60: the ceiling the tests' slicing decoder names for H.264.
    const UHD_60: u64 = 3840 * 2160 * 60;

    /// A decoder that decodes a picture's slices on several cores and keeps up with H.264 only
    /// to 4K60, as PS5's does.
    struct Sliced;

    impl VideoDecoders for Sliced {
        fn caps(&self) -> VideoCaps {
            VideoCaps::PS5
        }

        fn open(&self, _spec: &StreamSpec) -> Result<Box<dyn VideoSink>> {
            anyhow::bail!("the test opens no decoder")
        }

        fn lane_name(&self, _codec: Codec) -> &'static str {
            "sliced"
        }

        fn slices(&self) -> u8 {
            8
        }

        fn max_pixel_rate(&self, codec: Codec) -> Option<u64> {
            (codec == Codec::H264).then_some(UHD_60)
        }
    }

    fn params(codec: CodecPref, mode: Mode) -> ConnectParams {
        ConnectParams {
            host: "192.0.2.1".into(),
            port: 47_990,
            mode,
            view: None,
            bitrate_kbps: 0,
            abr_max_mbps: None,
            abr_probe_kbps: None,
            pyrowave_bpp_x100: 0,
            hdr_enabled: false,
            ten_bit_sdr: false,
            audio_channels: 2,
            identity: (String::new(), String::new()),
            device_name: "PlayStation 5".into(),
            pin: None,
            pq: None,
            offer_pq: false,
            launch: None,
            timeout: Duration::from_secs(1),
            waits_for_approval: false,
            codec,
            compositor: CompositorPref::default(),
            gamepad_type: GamepadType::default(),
            cursor_capture: false,
            pad_audio_caps: 0,
            present_priority: pf_client_core::trust::PresentPriority::Latency,
            profile: None,
            screen_wish: None,
        }
    }

    /// The console's automatic-bitrate limits reach the handshake as parameters, never through
    /// the environment.
    #[test]
    fn the_ceiling_and_the_probe_reach_the_handshake() {
        let asked = ConnectParams {
            abr_max_mbps: Some(650),
            abr_probe_kbps: Some(320_000),
            ..params(CodecPref::Hevc, mode(1920, 1080, 60))
        };
        let core = core_params(
            &asked,
            &Negotiated::clamp(&asked, &Sliced),
            None,
            &ConnectAttempt::default(),
        );
        assert_eq!(
            (core.abr_max_mbps, core.abr_probe_kbps),
            (Some(650), Some(320_000))
        );
        let core = core_params(
            &params(CodecPref::Hevc, mode(1920, 1080, 60)),
            &Negotiated::clamp(&asked, &Sliced),
            None,
            &ConnectAttempt::default(),
        );
        assert_eq!((core.abr_max_mbps, core.abr_probe_kbps), (None, None));
    }

    /// A launch hears the host's `Pending` once. A redial, which nobody can cancel, never waits
    /// for an operator. Both dials name the console, and both end when the attempt is cancelled.
    #[test]
    fn only_a_launch_waits_for_the_operator() {
        for waits_for_approval in [true, false] {
            let asked = ConnectParams {
                waits_for_approval,
                ..params(CodecPref::Hevc, mode(1920, 1080, 60))
            };
            let attempt = ConnectAttempt::default();
            let core = core_params(&asked, &Negotiated::clamp(&asked, &Sliced), None, &attempt);
            assert_eq!(core.on_pending.is_some(), waits_for_approval);
            assert_eq!(core.name.as_deref(), Some("PlayStation 5"));
            assert!(!attempt.take_pending());
            if let Some(hook) = &core.on_pending {
                hook(String::new());
                assert!(attempt.take_pending());
                assert!(!attempt.take_pending(), "the card is told once");
            }
            assert!(!attempt.cancel());
            let cancel = core.cancel.expect("the dial can be cancelled");
            assert!(cancel.load(Ordering::SeqCst));
            assert!(attempt.enter_media().is_err());
        }
    }

    #[test]
    fn a_mode_past_the_decoders_ceiling_asks_for_60_hz() {
        assert_eq!(
            decodable_mode(mode(3840, 2160, 120), (3840, 2160), Some(UHD_60)),
            mode(3840, 2160, 60)
        );
    }

    #[test]
    fn a_mode_within_the_decoders_ceiling_is_kept() {
        for m in [
            mode(3840, 2160, 60),
            mode(2560, 1440, 120),
            mode(1920, 1080, 120),
        ] {
            assert_eq!(decodable_mode(m, (m.width, m.height), Some(UHD_60)), m);
        }
    }

    /// The host scales a larger mode to the view, so the view is what the decoder has to keep up
    /// with, and it reaches the handshake beside the mode.
    #[test]
    fn a_viewed_mode_is_priced_at_the_view() {
        let asked = ConnectParams {
            view: Some((1920, 1080)),
            ..params(CodecPref::H264, mode(3840, 2160, 120))
        };
        let negotiated = Negotiated::clamp(&asked, &Sliced);
        assert_eq!(negotiated.mode, mode(3840, 2160, 120));
        let core = core_params(&asked, &negotiated, None, &ConnectAttempt::default());
        assert_eq!(
            (core.mode, core.view),
            (mode(3840, 2160, 120), Some((1920, 1080)))
        );
    }

    #[test]
    fn a_decoder_with_no_ceiling_keeps_4k120() {
        assert_eq!(
            decodable_mode(mode(3840, 2160, 120), (3840, 2160), None),
            mode(3840, 2160, 120)
        );
    }

    #[test]
    fn a_decoder_that_wants_slices_is_asked_for_them() {
        let asked = Negotiated::clamp(&params(CodecPref::Hevc, mode(3840, 2160, 120)), &Sliced);
        assert_ne!(asked.video_caps & quic::VIDEO_CAP_MULTI_SLICE, 0);
        assert_eq!(asked.slices, 8);
        assert_eq!(
            asked.mode,
            mode(3840, 2160, 120),
            "HEVC has no ceiling here"
        );
    }

    #[test]
    fn a_decoder_of_whole_pictures_asks_for_no_slices() {
        let asked = Negotiated::clamp(
            &params(CodecPref::H264, mode(3840, 2160, 120)),
            &FakeVideo::default(),
        );
        assert_eq!(asked.video_caps & quic::VIDEO_CAP_MULTI_SLICE, 0);
        assert_eq!(asked.slices, 0);
        assert_eq!(asked.mode, mode(3840, 2160, 120));
    }

    #[test]
    fn h264_past_the_decoders_ceiling_is_asked_for_at_60_hz() {
        let asked = Negotiated::clamp(&params(CodecPref::H264, mode(3840, 2160, 120)), &Sliced);
        assert_eq!(asked.mode, mode(3840, 2160, 60));
    }
}
