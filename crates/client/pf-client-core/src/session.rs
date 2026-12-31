//! Session controller: connect, then pump video + stats on a worker thread while a
//! dedicated audio thread pulls and decodes the audio plane. Audio never waits behind
//! a video decode. Both feed the UI / the audio device over channels.
//!
//! The UI keeps the `Arc<NativeClient>` from `Connected` and sends input on it
//! directly — `NativeClient` is `Sync`. Planes stay one-consumer-per-thread: video
//! here, audio on its own thread, rumble+hidout on the gamepad thread.
//!
//! Pin: [`start`] / [`SessionHandle`]. Evidence: this file; decode ladder in `video`;
//! audio plane in `audio` / `design/hi-res-audio.md`.

use crate::audio;
pub use crate::host_text::launch_refusal;
use crate::host_text::{launch_notice, start_line};
use crate::sides::stream::lean_stereo;
use crate::trust::{self, HostInvite};
use crate::video::{DecodedFrame, DecodedImage, Decoder};
use punktfunk_core::client::{ConnectParams, Decoded, Joined, NativeClient};
use punktfunk_core::config::{CompositorPref, GamepadPref, Mode};
use punktfunk_core::error::InviteError;
pub use punktfunk_core::reject::WAKE_SETTLE;
use punktfunk_core::session::Frame;
use punktfunk_core::PunktfunkError;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// `Clone` exists so a [`SessionEvent::CodecFallback`] retry can re-dial with one field
/// changed while sharing the presenter-owned `force_software` Arc.
#[derive(Clone)]
pub struct SessionParams {
    pub host: String,
    pub port: u16,
    pub mode: Mode,
    /// The size the picture is shown at when `mode` is larger ([`ConnectParams::view`]).
    pub view: Option<(u32, u32)>,
    /// The size the picture has on the glass, in millimetres ([`ConnectParams::display_mm`]).
    /// `None` is unknown. [`Self::from_plan`] leaves it so; the presenter fills it from the window.
    pub display_mm: Option<(u16, u16)>,
    /// The size of the whole monitor the picture is on ([`ConnectParams::monitor_mm`]), filled
    /// as `display_mm` is.
    pub monitor_mm: Option<(u16, u16)>,
    pub compositor: CompositorPref,
    pub gamepad: GamepadPref,
    pub bitrate_kbps: u32,
    /// PyroWave quality in hundredths of a bit per pixel; `0` leaves the host's own.
    pub pyrowave_bpp_x100: u16,
    /// Requested count (2/6/8); the host echoes the resolved value.
    pub audio_channels: u8,
    /// Requested [`AUDIO_FORMATS`] spelling (`"opus"` ordinarily). A request, never a
    /// fact: this box filters it, then the host may still answer Opus — read
    /// `NativeClient::audio_codec` / `_sample_rate_hz` / `_bits` for what landed.
    /// `String` so an unknown settings-file value resolves to Opus rather than refusing
    /// a connect. `PUNKTFUNK_AUDIO_HIRES` overrides it (`requested_audio_format`).
    pub audio_format: String,
    /// Soft codec wish, none for auto. The host honors it when it can; the resolved codec
    /// drives the decoder.
    pub preferred_codec: punktfunk_core::quic::CodecPreference,
    /// `quic::CODEC_*` bits to drop from advertised decode caps. `0` ordinarily; a
    /// [`SessionEvent::CodecFallback`] retry sets it. Codec is fixed at Welcome, so a
    /// fresh Hello is the only lever.
    pub exclude_codecs: u8,
    /// Advertised `quic::VIDEO_CAP_*` bits, built by `video::video_caps_for`. The host
    /// still gates the upgrade behind `PUNKTFUNK_10BIT`.
    pub video_caps: u8,
    /// Connect without HDR whatever `video_caps` holds: a split screen streams SDR while one
    /// of its sides has no HDR. A running stream turns through [`SessionHandle::ask_hdr`].
    pub sdr: bool,
    /// The stream's name in the system's mixer: a side of a split names its host and game.
    /// `None` keeps the one name every stream had before sides.
    pub audio_name: Option<String>,
    /// The Full chroma switch as set. `video_caps` holds 4:4:4 only when HEVC 4:4:4
    /// decodes here; a PyroWave session asks on this alone, as it decodes 4:4:4 on any GPU.
    pub want_444: bool,
    /// This panel's HDR volume, riding `Hello::display_hdr` into the host EDID so apps
    /// tone-map here. `None` = unknown/SDR. `PUNKTFUNK_CLIENT_PEAK_NITS` synthesizes a
    /// BT.2020 volume at that peak.
    pub display_hdr: Option<punktfunk_core::quic::HdrMeta>,
    pub mic_enabled: bool,
    /// Echo cancellation on the uplink. Ignored when `mic_enabled` is false;
    /// `PUNKTFUNK_NO_AEC=1` forces it off.
    pub echo_cancel: bool,
    /// DualSense voice-coil haptics (0xD1 kind 0). With `pad_speaker` it gates
    /// `CLIENT_CAP_PAD_AUDIO` and the pad-audio renderer thread.
    pub pad_haptics: bool,
    /// DualSense speaker stream (0xD1 kind 1): `"pad"` | `"mix"` | `"off"`. `"mix"`
    /// currently renders as off — see [`crate::pad_audio::speaker_active`].
    pub pad_speaker: String,
    /// Per-host clipboard share. The bridge also needs `HOST_CAP_CLIPBOARD`.
    pub clipboard: bool,
    /// Where the sound plays. Past `Client` the host keeps its own devices playing
    /// (`CLIENT_CAP_KEEP_HOST_AUDIO`, a request an older host ignores); `Host` also asks for
    /// Opus and starts this device muted.
    pub audio_output: crate::trust::AudioOutput,
    /// The role or monitor a preset asks for this connect only; `None` takes the host card's
    /// pick. The host may not grant it, and the first window says why.
    pub screen_wish: Option<punktfunk_core::quic::v2::hello::ScreenWish>,
    /// How the presenter fills the window; rides the Hello so a host framing the picture for
    /// another device reframes it for this one.
    pub video_fit: punktfunk_core::video_fit::VideoFit,
    /// Advertise `CLIENT_CAP_CURSOR`: this embedder draws the host cursor locally, so
    /// the host may stop compositing it. Only set when it actually draws — advertising
    /// without rendering streams with no visible cursor.
    pub cursor_forward: bool,
    /// Decoder preference; `PUNKTFUNK_DECODER` overrides — see `video::Decoder::new`.
    pub decoder: String,
    /// Library id for the host to launch (`"steam:570"`); `None` = desktop session.
    pub launch: Option<String>,
    /// The profile id the `ClientHello` names ([`crate::profiles::picker_decision`]).
    pub profile: Option<String>,
    /// Presenter's shared Vulkan device, when it can run Vulkan Video (decode lands as
    /// VkImages the presenter samples).
    pub vulkan: Option<crate::video::VulkanDecodeDevice>,
    /// Pinned host fingerprint; `None` = trust on first use (caller persists the observed one).
    pub pin: Option<[u8; 32]>,
    /// The ML-DSA-87 fingerprint in the host's advert, for a host with no record here
    /// ([`crate::trust::pq_trust`]).
    pub advert_pq: Option<[u8; 32]>,
    pub identity: (String, String),
    /// Handshake budget. The "request access" path must exceed the host's approval
    /// window — the host parks until Approve (`PENDING_APPROVAL_WAIT`).
    pub connect_timeout: Duration,
    /// Auto-wake is on. A host that just woke answers before it can stream, so a setup
    /// refusal before the first frame ends as [`SessionEvent::HostNotReady`].
    pub auto_wake: bool,
    /// When a not-ready host stops being dialed again. `None` on a first dial; the embedder
    /// sets it on the re-dial, and a pump that finds it set pauses at least
    /// [`WAKE_REDIAL_PAUSE`](punktfunk_core::reject::WAKE_REDIAL_PAUSE) before dialing.
    pub settle_until: Option<Instant>,
    /// How long the pump waits before it dials. A redial after [`SessionEvent::Lost`] waits
    /// out the stream's `punktfunk_core::client::Redial`; zero on any other dial.
    pub redial_wait: Duration,
    /// Presenter raises this when it can't display the decoder's hardware frames. The pump
    /// demotes the decoder off that rung and re-requests a keyframe. Decode still succeeds
    /// in that state, so without this the stream stays black.
    pub force_software: Arc<AtomicBool>,
    /// Settings preset these params were resolved with (`None` = globals). Display
    /// only — values are already baked in; it rides so the overlay can name the preset
    /// without re-reading a store.
    pub preset: Option<String>,
    /// That preset's stable id: the dial names it to the host, which shows it and hands it to
    /// hooks and plugins. `None` with `preset` from an older spec just names nothing.
    pub preset_id: Option<String>,
    /// The host set this game's stream; the stats line says so ([`Self::hud_preset`]).
    pub host_overrides: bool,
    /// Overlay tier this launch resolved to. Presentation-only: the controller never
    /// reads it. It rides so a browse-mode presenter (one window, many sessions) can
    /// adopt a per-launch choice; the in-stream cycle chord still wins for that stream.
    pub stats_verbosity: crate::trust::StatsVerbosity,
    /// Overlay vocabulary this launch resolved: Standard (`false`) or Advanced. Rides per
    /// launch like the tier, so a browse-mode presenter adopts a change made between streams.
    pub advanced_stats: bool,
    /// Stats panel corner and size multiplier, per launch like the tier.
    pub stats_corner: crate::trust::HudCorner,
    pub stats_scale: f32,
    /// The interface's size over the automatic one ([`punktfunk_core::hud::ui_scale`]), per
    /// launch like the tier, for a stream with no console to read it from.
    pub ui_scale: f32,
    /// Show how to leave when this stream starts.
    pub exit_hint: bool,
    /// Hold the screen awake for the whole stream; off, only while the player's input is recent
    /// ([`punktfunk_core::client::holds_screen_awake`]).
    pub keep_awake: bool,
    /// Quick-action ring blob this launch resolved; empty = the platform default. Per launch
    /// like the tier, so a browse-mode presenter shows a ring edited between streams.
    pub overlay_actions: String,
    /// Shortcuts blob of this launch; empty = the client's defaults. Per launch like the
    /// ring: a running stream keeps its bindings.
    pub shortcuts: String,
    /// The window's settings as this launch resolved them, presentation-only like the tier.
    /// A browse-mode presenter adopts them at each launch; the console outlives every stream.
    pub touch_mode: crate::trust::TouchMode,
    pub mouse_mode: crate::trust::MouseMode,
    pub invert_scroll: bool,
    pub inhibit_shortcuts: bool,
    pub present_priority: crate::trust::PresentPriority,
    pub vsync: bool,
    pub allow_vrr: bool,
    pub upscale: bool,
    /// Enter fullscreen as this stream starts. Never leaves it.
    pub fullscreen: bool,
    /// Stream mode follows the window.
    pub match_window: bool,
    pub render_scale: f64,
    /// This launch's codec ceiling for the render-scale clamp.
    pub render_scale_max_dim: u32,
    /// Every monitor the stream shows, the window's first; empty for one. Further screens'
    /// frames come through [`start_screen`].
    pub screens: Vec<punktfunk_core::quic::v2::msg::Screen>,
    /// The player wants a host screen per monitor ([`Settings::all_screens`](crate::trust::Settings::all_screens)):
    /// the stream asks for them and keeps asking as monitors come and go. Only an embedder that
    /// opens a window per screen reads it.
    pub shows_screens: bool,
    /// The spawning shell asks for a profile's password ([`ConnectParams::prompts_unlock`]).
    pub prompts_unlock: bool,
    /// The unlock the next dial sends, taken by it. Clones share the slot, so a re-dial sends
    /// none.
    pub unlock: Arc<std::sync::Mutex<Option<punktfunk_core::quic::v2::msg::ProfileUnlock>>>,
    /// The dial takes the profile over ([`ConnectParams::take_over`]). Cleared once a session
    /// connects; clones share it, so a redial of a lost stream takes nothing over.
    pub take_over: Arc<AtomicBool>,
    /// Set by [`SessionParams::join_through`]: every dial joins the host and names no address.
    pub join: Option<Join>,
}

/// The invite a session's dials join their host through.
#[derive(Clone)]
pub struct Join {
    /// Clones share it, so a re-dial knocks with the rejoin token of the dial before.
    invite: Arc<std::sync::Mutex<HostInvite>>,
    on_end: OnJoinEnd,
}

/// Told how each join of a [`Join`] ended. Its token replaces the stored one.
pub type OnJoinEnd = Arc<dyn Fn(Result<&Joined, InviteError>) + Send + Sync>;

impl Join {
    pub fn new(invite: HostInvite, on_end: OnJoinEnd) -> Join {
        Join {
            invite: Arc::new(std::sync::Mutex::new(invite)),
            on_end,
        }
    }

    /// For a session no shell supervises: it keeps what each join leaves in the store itself.
    /// `None` for a host without an invite.
    pub fn saved(host: crate::connect::HostTarget) -> Option<Join> {
        let invite = HostInvite::clone(host.invite.as_ref()?);
        let on_end = move |end: Result<&Joined, InviteError>| crate::trust::end_join(&host, end);
        Some(Join::new(invite, Arc::new(on_end)))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HostInvite> {
        self.invite
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The host's ML-DSA-87 pin, the only one a join proves.
    pub fn pin(&self) -> [u8; 32] {
        self.lock().pq
    }

    /// `params` as a join to the host its invite pins, on this device's ML-DSA-87 identity. How
    /// it ended has been told when this returns. An invite whose host is up without it has ended
    /// ([`crate::trust::answers_without`]), although its server says only that no host is there.
    pub fn connect(&self, params: ConnectParams) -> Result<NativeClient, PunktfunkError> {
        let invite = self.lock().clone();
        let params = invite.dial(crate::trust::pq_identity()?, params);
        let look = || crate::discovery::discover_for(std::time::Duration::from_secs(2));
        let connected = NativeClient::connect(params).map_err(|e| match e {
            PunktfunkError::Invite(InviteError::Gone)
                if trust::answers_without(&trust::KnownHosts::read(), &invite, look) =>
            {
                PunktfunkError::Invite(InviteError::Ended)
            }
            e => e,
        });
        match &connected {
            Ok(c) => {
                if let Some(joined) = &c.joined {
                    self.lock().rejoin = Some(joined.rejoin);
                    (self.on_end)(Ok(joined));
                }
            }
            Err(PunktfunkError::Invite(e)) => (self.on_end)(Err(*e)),
            Err(_) => {}
        }
        connected
    }
}

/// Host, pin, launch, and budget for one dial.
///
/// The pin is the parsed form of the plan's `host.pin()`, or [`Join::pin`] for a join. Device handles stay
/// on [`Probes`]: a plan is serialised across the shell.
pub struct Dial {
    pub host: String,
    pub port: u16,
    pub pin: [u8; 32],
    /// The plan's `host.pq` ([`SessionParams::advert_pq`]).
    pub advert_pq: Option<[u8; 32]>,
    pub launch: Option<String>,
    /// The profile to play as; `None` names none and the host picks.
    pub profile: Option<String>,
    pub connect_timeout: Duration,
}

/// Device facts the plan does not own. The gamepad value is the Hello pref
/// the caller already resolved; opening the pad service stays in the session binary.
pub struct Probes {
    pub mode: Mode,
    pub vulkan: Option<crate::video::VulkanDecodeDevice>,
    pub display_hdr: Option<punktfunk_core::quic::HdrMeta>,
    /// This display can present HDR. Caps and the panel volume also require the
    /// HDR setting. A panel volume may still be absent.
    pub hdr_enabled: bool,
    pub identity: (String, String),
    pub gamepad: GamepadPref,
    pub force_software: Arc<AtomicBool>,
    pub stats_verbosity: crate::trust::StatsVerbosity,
    /// This device decodes HEVC 4:4:4. Caps AND this with the Full chroma switch.
    pub hevc_444_hardware: bool,
}

impl SessionParams {
    /// One fill for a resolved spec and a [`Dial`]. Probes stay off the plan.
    ///
    /// The mode is [`Settings::stream_mode`](crate::trust::Settings::stream_mode) over the
    /// probed one, then the host's game overrides [`fit`](punktfunk_core::game_overrides::fit)
    /// to that panel and the codec. The view is
    /// [`Settings::stream_view`](crate::trust::Settings::stream_view), kept only while the
    /// mode is still larger. Their HDR and pad are already in `settings`
    /// ([`ResolvedSpec::new`](crate::orchestrate::ResolvedSpec::new)).
    /// `exclude_codecs` stays 0. `want_444` is the switch; caps carry 4:4:4 only when
    /// `hevc_444_hardware` is set too. HDR caps need the setting, [`Probes::hdr_enabled`]
    /// and a hardware 10-bit path, and the panel volume rides only with them. `host_screen`
    /// becomes the screen wish; a spelling it can't read is none.
    pub fn from_plan(
        settings: &crate::trust::Settings,
        clipboard: bool,
        preset: Option<String>,
        preset_id: Option<String>,
        overrides: Option<&punktfunk_core::game_overrides::GameOverrides>,
        dial: Dial,
        probes: Probes,
    ) -> Self {
        let window = crate::settings::StreamSurface::Window;
        let (mode, view) = settings.stream_ask(probes.mode, window, overrides);
        let caps_444 = settings.enable_444 && probes.hevc_444_hardware;
        // The CPU rung is 8-bit: without a hardware 10-bit path the host would
        // build a stream this client tears down.
        let ten_bit = crate::video::ten_bit_decodable(
            probes.vulkan.as_ref(),
            &settings.decoder,
            settings.preferred_codec(),
        );
        if !ten_bit && (settings.hdr_enabled || settings.ten_bit_sdr) {
            tracing::info!("10-bit not advertised: no hardware decoder here has a 10-bit path");
        }
        let advertise_hdr = settings.hdr_enabled && probes.hdr_enabled && ten_bit;
        // The host writes the volume into its display's EDID, so it rides only with HDR on.
        let display_hdr = advertise_hdr.then_some(probes.display_hdr).flatten();
        Self {
            host: dial.host,
            port: dial.port,
            mode,
            view,
            display_mm: None,
            monitor_mm: None,
            compositor: CompositorPref::from_name(&settings.compositor)
                .unwrap_or(CompositorPref::Auto),
            gamepad: probes.gamepad,
            bitrate_kbps: settings.bitrate_kbps,
            pyrowave_bpp_x100: settings.pyrowave_bpp_x100(),
            audio_channels: settings.audio_channels,
            audio_format: settings.audio_format.clone(),
            preferred_codec: settings.preferred_codec(),
            exclude_codecs: 0,
            video_caps: crate::video::video_caps_for(
                advertise_hdr,
                settings.ten_bit_sdr && ten_bit,
                caps_444,
                crate::video::multi_slice_decodable(probes.vulkan.as_ref().map(|v| v.vendor_id)),
            ),
            sdr: false,
            audio_name: None,
            want_444: settings.enable_444,
            display_hdr,
            mic_enabled: settings.mic_enabled,
            echo_cancel: settings.echo_cancel,
            pad_haptics: settings.pad_haptics,
            pad_speaker: settings.pad_speaker.clone(),
            clipboard,
            audio_output: settings.audio_output(),
            screen_wish: punktfunk_core::quic::v2::hello::ScreenWish::parse(&settings.host_screen),
            video_fit: punktfunk_core::video_fit::VideoFit::from_name(&settings.video_fit),
            cursor_forward: settings.mouse_mode() == crate::trust::MouseMode::Desktop,
            decoder: settings.decoder.clone(),
            launch: dial.launch,
            profile: dial.profile,
            vulkan: probes.vulkan,
            pin: Some(dial.pin),
            advert_pq: dial.advert_pq,
            identity: probes.identity,
            connect_timeout: dial.connect_timeout,
            auto_wake: settings.auto_wake,
            settle_until: None,
            redial_wait: Duration::ZERO,
            force_software: probes.force_software,
            preset,
            preset_id,
            host_overrides: overrides.is_some_and(|o| !o.is_empty()),
            stats_verbosity: probes.stats_verbosity,
            advanced_stats: settings.advanced_stats,
            // The desktop overlay's own corner is top left.
            stats_corner: settings.hud_corner(crate::trust::HudCorner::TopLeft),
            stats_scale: punktfunk_core::hud::stats_scale(settings.stats_scale_pct),
            ui_scale: punktfunk_core::hud::ui_scale(settings.ui_scale_pct),
            exit_hint: settings.exit_hint,
            keep_awake: settings.keep_awake,
            overlay_actions: settings.overlay_actions.clone(),
            shortcuts: settings.shortcuts.clone(),
            touch_mode: settings.touch_mode(),
            mouse_mode: settings.mouse_mode(),
            invert_scroll: settings.invert_scroll,
            inhibit_shortcuts: settings.inhibit_shortcuts,
            present_priority: settings.present_priority(),
            vsync: settings.vsync,
            allow_vrr: settings.allow_vrr,
            upscale: settings.upscale,
            fullscreen: settings.fullscreen_on_stream || settings.fullscreen_always(),
            match_window: settings.match_window,
            render_scale: settings.render_scale,
            render_scale_max_dim: punktfunk_core::render_scale::max_dimension(&settings.codec),
            screens: Vec::new(),
            shows_screens: settings.all_screens(),
            prompts_unlock: false,
            unlock: Arc::default(),
            take_over: Arc::default(),
            join: None,
        }
    }

    /// Join the host through `join` on every dial. The address goes: it is the host's on a
    /// network this device may not be on.
    pub fn join_through(&mut self, join: Join) {
        self.host.clear();
        self.join = Some(join);
    }

    /// What the stats line names: the preset, then that the host set this game's stream.
    /// Display only; the dial names `preset` alone.
    pub fn hud_preset(&self) -> Option<String> {
        let host = self
            .host_overrides
            .then(pf_l10n::client::overlay_host_override);
        match (self.preset.as_deref(), host) {
            (Some(p), Some(h)) => Some(format!("{p} \u{b7} {h}")),
            (p, h) => p.or(h).map(str::to_string),
        }
    }

    /// `refused`, `frames` frames in, reads as a host still waking
    /// ([`punktfunk_core::reject::wake_redial_delay`]); the window ends at `settle_until`.
    pub fn not_ready(
        &self,
        refused: Option<punktfunk_core::reject::RejectReason>,
        frames: u64,
    ) -> bool {
        let left = |t: Instant| t.saturating_duration_since(Instant::now());
        let since_first = self
            .settle_until
            .map(|t| WAKE_SETTLE.saturating_sub(left(t)));
        punktfunk_core::reject::wake_redial_delay(self.auto_wake, refused, frames > 0, since_first)
            .is_some()
    }
}

/// Decode-side facts the overlay window cannot read off the connector, about once a
/// second. Levels, not a window: the presenter diffs `health` over its own window.
#[derive(Clone, Copy, Debug, Default)]
pub struct DecodeFacts {
    /// Path frames actually took (the `stats:` tag spelling). Empty until the first frame.
    pub decoder: &'static str,
    /// Session-cumulative integrity counters. `None` on a lane that cannot see damage.
    pub health: Option<crate::video::DecodeHealth>,
}

pub enum SessionEvent {
    /// A fatal `VK_ERROR_DEVICE_LOST` from Vulkan Video decode on the shared presenter device.
    /// The presenter tears down and rebuilds without Vulkan Video rather than demoting onto the
    /// dead device.
    DeviceLost(String),
    /// The host is asking its operator about this device; the dial waits for the answer. Its
    /// text is the code the operator sees beside the request.
    AwaitingApproval(String),
    Connected {
        connector: Arc<NativeClient>,
        mode: Mode,
        fingerprint: [u8; 32],
        /// Where the host was dialed: [`SessionParams::host`], or another address it is known by
        /// when that one was silent. Requests beside the stream and the next dial go there.
        at: (String, u16),
    },
    /// `trust_rejected` is set on a TLS trust failure (`Crypto`): for a pinned connect
    /// this is the fingerprint-changed signal, so the UI can offer re-pair rather than
    /// a dead-end error. `refused` is the host's typed refusal: it answered, so no wake.
    Failed {
        msg: String,
        trust_rejected: bool,
        refused: Option<punktfunk_core::reject::RejectReason>,
    },
    Ended(Option<String>),
    /// The invite led to no host. Terminal: no wake and no pairing gets past it.
    JoinFailed {
        msg: String,
        why: InviteError,
    },
    /// The link died mid-session (`PunktfunkEndClass::Lost`). Terminal like [`Self::Ended`],
    /// whose sentence it carries; the embedder redials on its `punktfunk_core::client::Redial`,
    /// and one that does not ends as for [`Self::Ended`].
    Lost(Option<String>),
    /// The host answered but couldn't start the stream, and [`SessionParams::not_ready`] held.
    /// Terminal; the embedder dials again on the same params with `settle_until` set
    /// [`WAKE_SETTLE`] after the first one. Carries the host's words.
    HostNotReady(String),
    /// Negotiated codec ran out of decode rungs; the client can finish only as a
    /// different codec. Terminal like [`Self::Ended`], with the retry already computed.
    /// An embedder that does not retry must still show `msg` and stop. A separate
    /// variant so the compiler asks every embedder once, rather than a flag on `Ended`.
    CodecFallback {
        /// [`SessionParams::exclude_codecs`] for the retry — derived from `retry_caps`, so
        /// applying it advertises exactly those caps.
        exclude_codecs: u8,
        /// Caps the retry will advertise — non-empty by construction.
        retry_caps: u8,
        msg: String,
    },
    /// The host can't turn the running stream's HDR as [`SessionHandle::ask_hdr`] asked: it
    /// is older, or it refused. Terminal like [`Self::Ended`]; the embedder dials again with
    /// [`SessionParams::sdr`] set to `!hdr`.
    HdrRestart {
        hdr: bool,
    },
    /// About once a second while the pump runs.
    DecodeFacts(DecodeFacts),
    /// Session access, once after [`Self::Connected`] from Welcome, then on every
    /// mid-session `AccessUpdate`. Latest wins. `notice` is the toast line for a change
    /// worth interrupting for; `None` on the initial snapshot. The host enforces the
    /// mask regardless. A default (full, permanent — every old host) must look as today.
    Access {
        access: crate::access::SessionAccess,
        notice: Option<String>,
    },
    /// A toast line the stream needs the user to read: what did not happen, then the
    /// next move. Once per condition per session; the stream keeps running.
    Notice(String),
}

/// Times this process has had a session codec exhaust the decode ladder.
/// Process-scoped: a box whose hardware decode is broken produces one per connect;
/// the rate across sessions is the signal. Read with [`codec_fallbacks`].
static CODEC_FALLBACKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// See [`CODEC_FALLBACKS`]. Surfaced on Detailed stats as `codec_fallbacks <N>`
/// once nonzero — last, never removed, never reordered.
pub fn codec_fallbacks() -> u64 {
    CODEC_FALLBACKS.load(Ordering::Relaxed)
}

/// In-stream microphone mute, shared by the embedder's toggle and the capture
/// callback. Two flags: `live` is raised only once the uplink is running, so the
/// indicator tracks a real mute surface. [`start`] seeds `muted` from the mute the
/// player last left ([`Settings::mic_muted`](crate::trust::Settings::mic_muted)); the embedder
/// saves each toggle there.
#[derive(Clone, Default)]
pub struct MicControl {
    muted: Arc<AtomicBool>,
    live: Arc<AtomicBool>,
}

impl MicControl {
    pub fn live(&self) -> bool {
        self.live.load(Ordering::Relaxed)
    }

    pub fn muted(&self) -> bool {
        self.live() && self.muted.load(Ordering::Relaxed)
    }

    /// Flip mute. `None` when this session has no uplink — the caller says so rather
    /// than pretending something happened.
    pub fn toggle(&self) -> Option<bool> {
        if !self.live() {
            return None;
        }
        let next = !self.muted.load(Ordering::Relaxed);
        self.muted.store(next, Ordering::Relaxed);
        Some(next)
    }

    /// The mute a session starts from: written before the uplink runs, read by it once it
    /// does. `muted` keeps reporting `false` until then, as the indicator should.
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    fn flag(&self) -> Arc<AtomicBool> {
        self.muted.clone()
    }

    fn set_live(&self, live: bool) {
        self.live.store(live, Ordering::Relaxed);
    }
}

pub struct SessionHandle {
    pub events: async_channel::Receiver<SessionEvent>,
    pub frames: async_channel::Receiver<DecodedFrame>,
    pub stop: Arc<AtomicBool>,
    /// In-stream mic mute. Inert (`live()` false) until the uplink is running, and for
    /// the whole session when the mic is off in Settings.
    pub mic: MicControl,
    /// Pump thread. A Vulkan-Video pump submits to the shared device's decode queue —
    /// join this before any `vkDeviceWaitIdle` / teardown (external-sync over every
    /// device queue).
    pub thread: Option<std::thread::JoinHandle<()>>,
    /// The HDR the embedder wants the stream in ([`Self::ask_hdr`]).
    hdr: Arc<AtomicBool>,
    /// The stream shares the clipboard now ([`Self::share_clipboard`]).
    clipboard_here: Arc<AtomicBool>,
    /// The f32 bits of the stream's lean ([`Self::lean`]).
    lean: Arc<AtomicU32>,
}

impl SessionHandle {
    /// Turn the running stream to SDR (`false`), or back to the HDR its connect asked for
    /// (`true`). A host that takes the ask changes the stream live, and a frame's
    /// `new_format` carries the new colour. Any other host ends the stream with
    /// [`SessionEvent::HdrRestart`].
    pub fn ask_hdr(&self, hdr: bool) {
        self.hdr.store(hdr, Ordering::Relaxed);
    }

    /// Construct a stopped handle with no pump thread, for shell unit tests exercising recovery
    /// after `end_session` sets `stop` and emits `SessionEvent::DeviceLost`.
    #[doc(hidden)]
    pub fn stopped_for_test() -> (SessionHandle, async_channel::Sender<SessionEvent>) {
        let (ev_tx, events) = async_channel::bounded(4);
        let (_fr_tx, frames) = async_channel::bounded(1);
        let handle = SessionHandle {
            events,
            frames,
            stop: Arc::new(AtomicBool::new(true)),
            mic: MicControl::default(),
            thread: None,
            hdr: Arc::new(AtomicBool::new(false)),
            clipboard_here: Arc::new(AtomicBool::new(false)),
            lean: Arc::new(AtomicU32::new(0)),
        };
        (handle, ev_tx)
    }

    /// The HDR asked last, or the connect's: a dial of this stream again connects with it.
    pub fn wants_hdr(&self) -> bool {
        self.hdr.load(Ordering::Relaxed)
    }

    /// Share the clipboard with this stream's host (`true`, as a stream starts), or hold it
    /// (`false`): no copy goes out and none comes in. A copy made while held goes out on the
    /// share's return.
    pub fn share_clipboard(&self, on: bool) {
        self.clipboard_here.store(on, Ordering::Relaxed);
    }

    /// Lean the stream's stereo sound toward its side of the window: `-1.0` is all left,
    /// `1.0` all right, `0.0` (as a stream starts) both channels whole. The far channel
    /// plays at `1 - |lean|`.
    pub fn lean(&self, lean: f32) {
        self.lean
            .store(lean.clamp(-1.0, 1.0).to_bits(), Ordering::Relaxed);
    }
}

pub fn start(params: SessionParams) -> SessionHandle {
    punktfunk_core::client::set_thread_boost(crate::audio_rt::boost_core_thread);
    crate::video::set_waiter_boost(|| crate::audio_rt::boost_and_log("pf-decode-done"));
    let (ev_tx, ev_rx) = async_channel::unbounded();
    // Tiny frame queue, newest wins: force_send displaces the oldest when the UI lags.
    let (frame_tx, frame_rx) = async_channel::bounded(2);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_w = stop.clone();
    let mic = MicControl::default();
    // Before the session thread exists, so no frame leaves ahead of the player's mute.
    mic.set_muted(crate::trust::Settings::load().mic_muted());
    let mic_w = mic.clone();
    let hdr = Arc::new(AtomicBool::new(!params.sdr));
    let hdr_w = hdr.clone();
    let clipboard_here = Arc::new(AtomicBool::new(true));
    let clip_w = clipboard_here.clone();
    let lean = Arc::new(AtomicU32::new(0f32.to_bits()));
    let lean_w = lean.clone();
    let thread = std::thread::Builder::new()
        .name("punktfunk-session".into())
        .spawn(move || {
            pump(
                params, ev_tx, frame_tx, stop_w, mic_w, hdr_w, clip_w, lean_w,
            )
        })
        .expect("spawn session thread");
    SessionHandle {
        events: ev_rx,
        frames: frame_rx,
        stop,
        mic,
        thread: Some(thread),
        hdr,
        clipboard_here,
        lean,
    }
}

/// The client's present and latency clock: the same wall-clock basis the host stamps `pts_ns` in.
pub use punktfunk_core::quic::wall_clock_ns as now_ns;

// Audio-format vocabulary lives in `audio_format` so the Skia console can read it on
// Android, where nothing else in this file compiles. Re-exported so desktop callers'
// `session::AUDIO_FORMATS` spelling stays valid.
pub use crate::audio_format::{
    audio_format_wire, AUDIO_FORMATS, AUDIO_FORMAT_LOSSLESS_48, AUDIO_FORMAT_LOSSLESS_96,
    AUDIO_FORMAT_OPUS,
};

/// Lossless format this client asks the host for — `Some((rate_hz, bits))` when on,
/// `None` for Opus. The environment wins: `PUNKTFUNK_AUDIO_HIRES` overrides `setting`.
///
/// Grammar: `1`/`true`/`on`/`yes` → 96 kHz/24-bit; `96000` → that rate at 24-bit;
/// `<rate>/<16|24>` → an explicit pair at any rate the plane carries (`48000/16` is the
/// cheapest lossless rung — see [`AUDIO_FORMAT_UNSPECIFIED`]). `0`/`off`/`false`/`no`
/// force Opus even when the setting asks for lossless.
///
/// Unset vs unparseable are not "off". Unset: the setting decides. A typo is warned
/// and ignored, so the setting still decides — treating garbage as off would silently
/// defeat a UI switch.
fn requested_audio_format(setting: &str) -> Option<(u32, u8)> {
    resolve_audio_format(
        std::env::var("PUNKTFUNK_AUDIO_HIRES").ok().as_deref(),
        setting,
    )
}

/// Precedence half of [`requested_audio_format`], split so the env-beats-setting
/// rule is testable without mutating the process environment.
fn resolve_audio_format(env: Option<&str>, setting: &str) -> Option<(u32, u8)> {
    let Some(raw) = env else {
        return audio_format_wire(setting);
    };
    match parse_audio_format(raw) {
        AudioRequest::Legacy => None,
        AudioRequest::Hires(rate, bits) => Some((rate, bits)),
        AudioRequest::Unsupported => {
            // The user set a lever and is not getting it. Fallback is the Settings
            // choice — name it rather than promising Opus.
            tracing::warn!(
                value = %raw,
                setting,
                "PUNKTFUNK_AUDIO_HIRES is not a format this client can ask for — use 1, \
                 96000, 0, or <rate>/<16|24>; ignoring it and using the audio-format \
                 setting instead"
            );
            audio_format_wire(setting)
        }
    }
}

/// Hello's "I did not ask" pair — keeps Hello byte-identical to pre-hi-res builds.
/// Not an explicit 48 000/16. Core keys `CLIENT_CAP_AUDIO_HIRES` on *a format was
/// specified*, and 48 kHz/16-bit is both the default and the cheapest lossless rung,
/// so a "differs from default" rule would make it unaskable. Passing 48 000/16 here
/// would advertise hi-res on every ordinary session.
const AUDIO_FORMAT_UNSPECIFIED: (u32, u8) = (0, 0);

#[derive(Debug, PartialEq, Eq)]
enum AudioRequest {
    /// Unset or deliberately off — Opus plane, no capability bit.
    Legacy,
    Hires(u32, u8),
    Unsupported,
}

/// Parse half of [`requested_audio_format`], testable without touching the process
/// environment.
fn parse_audio_format(raw: &str) -> AudioRequest {
    use punktfunk_core::audio::pcm::{self, BITS_24};
    let v = raw.trim().to_ascii_lowercase();
    match v.as_str() {
        "" | "0" | "off" | "false" | "no" => return AudioRequest::Legacy,
        // 24-bit is the rung the plane earns its bandwidth at: 16-bit PCM spends
        // 1.5 Mbps to sound like transparent 256 kbps Opus, so a bare "on" is not that.
        "1" | "on" | "true" | "yes" => return AudioRequest::Hires(96_000, BITS_24),
        _ => {}
    }
    // Both halves are checked against the plane's own tables. 48 000/16 is accepted —
    // cheapest lossless rung — which is why the caller sends unspecified `0`/`0` when
    // nobody asked, not an explicit 48 000/16.
    let (rate_s, bits_s) = v.split_once('/').unwrap_or((v.as_str(), "24"));
    match rate_s
        .trim()
        .parse::<u32>()
        .ok()
        .zip(bits_s.trim().parse::<u8>().ok())
        .filter(|&(r, b)| pcm::rate_is_supported(r) && pcm::depth_is_supported(b))
    {
        Some((r, b)) => AudioRequest::Hires(r, b),
        None => AudioRequest::Unsupported,
    }
}

struct ConnectPlan {
    preferred: punktfunk_core::quic::CodecPreference,
    pad_speaker_on: bool,
    pad_audio_on: bool,
    advertised_codecs: u8,
    bitrate_kbps: u32,
    video_caps: u8,
    client_caps: u8,
}

fn connect_plan(params: &SessionParams) -> ConnectPlan {
    // `PUNKTFUNK_PREFER_PYROWAVE=1`: the host only ever picks PyroWave when the
    // client names it as `preferred_codec`.
    #[allow(unused_mut)]
    let mut preferred = params.preferred_codec;
    #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
    if crate::env_on("PUNKTFUNK_PREFER_PYROWAVE") == Some(true) {
        if params.vulkan.as_ref().is_some_and(|v| v.pyrowave_decode) {
            preferred =
                punktfunk_core::quic::CodecPreference::Known(punktfunk_core::quic::Codec::PyroWave);
        } else {
            tracing::warn!(
                "PUNKTFUNK_PREFER_PYROWAVE=1 but the presenter device failed the pyrowave probe — keeping the normal codec preference"
            );
        }
    }
    // Advertise pad audio only when settings could render a stream. Per-pad
    // detection at slot open still decides which pads declare render caps.
    let pad_speaker_on = crate::pad_audio::speaker_active(&params.pad_speaker);
    let pad_audio_on = params.pad_haptics || pad_speaker_on;
    // What this session advertises it can decode, minus anything a previous attempt
    // proved it cannot finish. Held for the whole pump: the reconnect rule needs
    // what was on the table, not just what the host picked.
    let advertised_codecs = crate::video::decodable_codecs_for(
        params.vulkan.as_ref(),
        // A session pinned to software has no HEVC rung; advertising HEVC would
        // promise what this build cannot keep.
        &params.decoder,
    ) & !params.exclude_codecs;
    // Gated on the codec actually being advertised, so a failed probe or a retry that
    // dropped it falls back to the HEVC-gated caps.
    let pyrowave = preferred
        == punktfunk_core::quic::CodecPreference::Known(punktfunk_core::quic::Codec::PyroWave)
        && advertised_codecs & punktfunk_core::quic::CODEC_PYROWAVE != 0;
    let (video_caps, client_caps) = chroma_offer(
        params.video_caps,
        client_caps(params, pad_audio_on),
        pyrowave && params.want_444,
    );
    let video_caps = match params.sdr {
        true => video_caps & !punktfunk_core::quic::VIDEO_CAP_HDR,
        false => video_caps,
    };
    if params.exclude_codecs != 0 {
        tracing::info!(
            excluded = params.exclude_codecs,
            advertising = advertised_codecs,
            "retrying with reduced decode caps"
        );
    }
    ConnectPlan {
        preferred,
        pad_speaker_on,
        pad_audio_on,
        advertised_codecs,
        // Zero is Automatic, anything else Fixed. Under PyroWave the host ignores the number
        // and pins the player's quality; if it lands on another codec, core runs Automatic.
        bitrate_kbps: params.bitrate_kbps,
        video_caps,
        client_caps,
    }
}

/// A PyroWave 4:4:4 ask without hardware HEVC 4:4:4 is limited to PyroWave.
fn chroma_offer(video_caps: u8, client_caps: u8, pyro_444: bool) -> (u8, u8) {
    use punktfunk_core::quic::{CLIENT_CAP_PYROWAVE_ONLY_444, VIDEO_CAP_444};
    if pyro_444 && video_caps & VIDEO_CAP_444 == 0 {
        (
            video_caps | VIDEO_CAP_444,
            client_caps | CLIENT_CAP_PYROWAVE_ONLY_444,
        )
    } else {
        (video_caps, client_caps)
    }
}

/// Hello's client-capability bits. `CLIENT_CAP_AUDIO_HIRES` is not here: core derives
/// it from the audio format pair being specified, the one rule that keeps 48 kHz/16-bit
/// lossless askable.
fn client_caps(params: &SessionParams, pad_audio_on: bool) -> u8 {
    use punktfunk_core::quic::{
        CLIENT_CAP_CURSOR, CLIENT_CAP_KEEP_HOST_AUDIO, CLIENT_CAP_PAD_AUDIO,
    };
    let bit = |on: bool, cap: u8| if on { cap } else { 0 };
    bit(params.cursor_forward, CLIENT_CAP_CURSOR)
        | bit(pad_audio_on, CLIENT_CAP_PAD_AUDIO)
        | bit(params.audio_output.host_plays(), CLIENT_CAP_KEEP_HOST_AUDIO)
}

/// Dial the host at `at` until `cancel` is set. `Err` is the terminal event the pump sends instead of `Connected`; a host
/// that parks the dial for its operator raises [`SessionEvent::AwaitingApproval`] on `ev_tx`.
/// The params' unlock goes with this dial and no later one. Params with a [`Join`] join the
/// host, on this device's ML-DSA-87 identity alone.
fn dial(
    params: &SessionParams,
    at: &(String, u16),
    cancel: Arc<AtomicBool>,
    plan: &ConnectPlan,
    ev_tx: &async_channel::Sender<SessionEvent>,
) -> Result<Arc<NativeClient>, SessionEvent> {
    // Lossless opt-in, filtered by what this box can play: PCM it can't render, or a muted
    // `Host` session, spends megabits ABR can't reclaim. `Some` past here is "ask", which sets
    // the capability bit. Asked at every channel count: the host picks the frame or answers Opus.
    let hires = requested_audio_format(&params.audio_format)
        .filter(|&(rate, _)| audio::can_render_at(rate))
        .filter(|_| params.audio_output != crate::trust::AudioOutput::Host);
    if let Some((rate, bits)) = hires {
        tracing::info!(rate, bits, "asking the host for the lossless audio plane");
    }
    // This pair is the request: core derives the cap from it being specified, so
    // `None` must reach the wire as unspecified, not as an explicit 48 000/16.
    let (audio_rate_hz, audio_bits) = hires.unwrap_or(AUDIO_FORMAT_UNSPECIFIED);
    let name = params.pin;
    // A join brings the host's ML-DSA-87 pin itself.
    let held = name.filter(|_| params.join.is_none());
    let pq = held.map(|name| crate::trust::pq_trust(&name, params.advert_pq));
    pq.transpose()
        .and_then(|pq| {
            let p = ConnectParams {
                compositor: params.compositor,
                gamepad: params.gamepad,
                bitrate_kbps: plan.bitrate_kbps,
                pyrowave_bpp_x100: params.pyrowave_bpp_x100,
                video_caps: plan.video_caps,
                audio_channels: params.audio_channels,
                audio_rate_hz,
                audio_bits,
                // Legacy coupling: this client decodes either, and only NDL-class sinks need the
                // other.
                audio_layout: punktfunk_core::audio::AudioLayout::Legacy,
                video_fit: params.video_fit,
                // The audio thread reopens its plane on a packet in a new format.
                reopens_audio: true,
                video_codecs: plan.advertised_codecs,
                preferred_codec: plan.preferred,
                // Env hatch wins so an A/B run can pin an exact peak (`PUNKTFUNK_CLIENT_PEAK_NITS`).
                display_hdr: punktfunk_core::client::display_hdr_env_override()
                    .or(params.display_hdr),
                client_caps: plan.client_caps,
                // Slice-progressive delivery: off — every rung here is fed whole AUs.
                frame_parts: false,
                // `Pump::on_frame` rebuilds the decoder on a frame in a new format.
                rebuilds_decoder: true,
                // The run loop reads the host's caps again when `caps_seq` moves.
                follows_caps: true,
                launch: params.launch.clone(),
                profile: params.profile.clone(),
                // Host's trust-store label. `None` knocks as the placeholder "device abcd1234".
                name: Some(crate::trust::device_name()),
                pin: params.pin,
                identity: Some(params.identity.clone()),
                pq,
                preset: params.preset_id.as_deref().and_then(|id| {
                    punktfunk_core::quic::SessionPreset::new(
                        id,
                        params.preset.as_deref().unwrap_or(""),
                    )
                }),
                // Session stop flag, so cancel reaches a dial that has not landed. Without
                // it this parks the pump for the whole budget (`REQUEST_ACCESS_TIMEOUT` on a
                // request-access connect the host holds pending) and cancel waits for the return.
                cancel: Some(cancel),
                screen_wish: params.screen_wish.clone(),
                screens: params.screens.clone(),
                shows_screens: params.shows_screens,
                prompts_unlock: params.prompts_unlock,
                unlock: params
                    .unlock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take(),
                take_over: params.take_over.load(Ordering::SeqCst),
                on_pending: Some({
                    let ev_tx = ev_tx.clone();
                    Arc::new(move |code| {
                        let _ = ev_tx.try_send(SessionEvent::AwaitingApproval(code));
                    })
                }),
                view: params.view,
                display_mm: params.display_mm,
                monitor_mm: params.monitor_mm,
                on_pq_pin: name.map(crate::trust::pq_keep),
                ..ConnectParams::new(&at.0, at.1, params.mode, params.connect_timeout)
            };
            match &params.join {
                Some(join) => join.connect(p),
                None => NativeClient::connect(p),
            }
        })
        .inspect(|c| {
            if let (Some(name), Some(pin)) = (name, c.pq_pin) {
                crate::trust::keep_pq_pin(&name, pin);
            }
        })
        .map(Arc::new)
        .map_err(|e| {
            if let PunktfunkError::Invite(why) = e {
                tracing::warn!(error = %e, "join failed");
                let msg = crate::trust::invite_error_message(why).to_string();
                return SessionEvent::JoinFailed { msg, why };
            }
            let trust_rejected = matches!(e, PunktfunkError::Crypto);
            let refused = match e {
                PunktfunkError::Rejected(reason, _) => Some(reason),
                _ => None,
            };
            let not_ready = params.not_ready(refused, 0);
            let msg = dial_message(e);
            if not_ready {
                return SessionEvent::HostNotReady(msg);
            }
            SessionEvent::Failed {
                msg,
                trust_rejected,
                refused,
            }
        })
}

/// What a closed session says about its end, read from its
/// [`end_class`](NativeClient::end_class). `None` is a normal finish to every embedder; only
/// an ending that went wrong carries a sentence. A typed close names itself, in the host's
/// words when it sent some.
pub fn end_message(connector: &NativeClient) -> Option<String> {
    use punktfunk_core::client::PunktfunkEndClass as End;
    match connector.end_class() {
        End::AccessExpired | End::Rejected => Some(crate::trust::reject_message(
            connector.end_reject()?,
            connector.end_reject_words(),
        )),
        End::GameExited | End::Local | End::HostEnded => None,
        End::HostError => Some(pf_l10n::client::ended_host_error().to_string()),
        End::Lost => Some(pf_l10n::client::ended_lost().to_string()),
        End::Unknown => Some(pf_l10n::client::ended_closed().to_string()),
    }
}

/// A failed dial in one sentence for the person. A host that said why it turned the device
/// away is quoted: "denied on the host" and "timed out" call for different next steps.
pub fn dial_message(e: PunktfunkError) -> String {
    match e {
        PunktfunkError::Invite(why) => crate::trust::invite_error_message(why).to_string(),
        PunktfunkError::Crypto => pf_l10n::client::dial_identity_rejected().to_string(),
        PunktfunkError::Timeout => pf_l10n::client::dial_timed_out().to_string(),
        PunktfunkError::Rejected(reason, said) => crate::trust::reject_message(reason, Some(&said)),
        other => {
            tracing::warn!(error = %other, "connect failed");
            pf_l10n::client::dial_no_answer().to_string()
        }
    }
}

fn open_decoder(
    decoder: &str,
    vulkan: Option<&crate::video::VulkanDecodeDevice>,
    connector: &NativeClient,
) -> anyhow::Result<Decoder> {
    let format = connector.video_format();
    tracing::info!(
        codec = format.codec.label(),
        welcome_codec = format.codec.bit(),
        "negotiated video codec"
    );
    open_decoder_for(&format, connector.mode(), decoder, vulkan, connector)
}

/// Decoder for the host-resolved codec and picture shape (never assume HEVC). Native rungs
/// probe the device at construction, so a 4:4:4 or Main 10 this GPU cannot decode refuses
/// before the rung is chosen instead of error-streaking.
#[cfg_attr(
    not(all(any(target_os = "linux", windows), feature = "pyrowave")),
    allow(unused_variables)
)]
fn open_decoder_for(
    format: &punktfunk_core::quic::VideoFormat,
    mode: punktfunk_core::config::Mode,
    decoder: &str,
    vulkan: Option<&crate::video::VulkanDecodeDevice>,
    connector: &NativeClient,
) -> anyhow::Result<Decoder> {
    let stream_format = stream_format_of(format);
    // A negotiated PyroWave session decodes on the presenter's device. Only a preference
    // picks PyroWave (this client's `preferred_codec`, or the host's Encoder pin when that
    // is 0), so a failure here is a failed opt-in.
    #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
    let built = if format.codec == punktfunk_core::quic::Codec::PyroWave {
        // Wavelet bitstream has no VUI: the format's colour signalling is the stream's
        // colour contract, and the resolved chroma sizes the plane ring.
        let color = crate::video::ColorDesc {
            primaries: format.color.primaries,
            transfer: format.color.transfer,
            matrix: format.color.matrix,
            full_range: format.color.full_range != 0,
        };
        match vulkan {
            Some(vk) => Decoder::new_pyrowave(
                vk,
                mode.width,
                mode.height,
                connector.shard_payload as usize,
                format.chroma_format == punktfunk_core::quic::CHROMA_IDC_444,
                color,
                format.bit_depth >= 10,
            ),
            None => Err(anyhow::anyhow!(
                "pyrowave session without a presenter device"
            )),
        }
    } else {
        Decoder::new(format.codec, decoder, vulkan, stream_format)
    };
    #[cfg(not(all(any(target_os = "linux", windows), feature = "pyrowave")))]
    let built = Decoder::new(format.codec, decoder, vulkan, stream_format);
    built
}

/// The picture shape a decoder for `format` is built for.
fn stream_format_of(format: &punktfunk_core::quic::VideoFormat) -> crate::video::StreamFormat {
    crate::video::StreamFormat {
        chroma_format_idc: format.chroma_format,
        bit_depth: format.bit_depth,
    }
}

/// [`crate::video::amd_vulkan_hdr_driver_notice`] for this session, AMD only. The driver
/// version is logged either way: without it a triage log cannot tell old drivers apart.
#[cfg(windows)]
fn amd_vulkan_hdr_notice(
    decoder: &Decoder,
    vulkan: Option<&crate::video::VulkanDecodeDevice>,
    connector: &NativeClient,
) -> Option<String> {
    const VENDOR_AMD: u32 = 0x1002;
    let vk = vulkan.filter(|v| v.vendor_id == VENDOR_AMD)?;
    let driver = crate::video_d3d11::adapter_driver_version(vk.adapter_luid?);
    tracing::info!(?driver, "AMD display driver");
    crate::video::amd_vulkan_hdr_driver_notice(
        driver,
        decoder.on_native_vulkan(),
        connector.color.transfer == punktfunk_core::quic::ColorInfo::TRC_PQ,
    )
}

struct PlaneThreads {
    audio_thread: Option<std::thread::JoinHandle<()>>,
    pad_audio_thread: Option<std::thread::JoinHandle<()>>,
    clipboard_thread: Option<std::thread::JoinHandle<()>>,
    mic_uplink: Option<audio::MicStreamer>,
}

struct PlaneSettings {
    pad_audio_on: bool,
    pad_speaker_on: bool,
    pad_haptics: bool,
    clipboard: bool,
    mic_enabled: bool,
    echo_cancel: bool,
    audio_name: Option<String>,
    clipboard_here: Arc<AtomicBool>,
    lean: Arc<AtomicU32>,
}

fn spawn_plane_threads(
    connector: &Arc<NativeClient>,
    stop: &Arc<AtomicBool>,
    access: crate::access::SessionAccess,
    mic: &MicControl,
    settings: PlaneSettings,
) -> PlaneThreads {
    // Audio is best-effort: a session without it still streams. Gamepads are the
    // app-lifetime service. Audio runs on its own thread (one puller per plane).
    let audio_thread = spawn_audio(
        connector.clone(),
        stop.clone(),
        settings.audio_name,
        settings.lean,
    );
    // Own drain thread. The output device opens lazily once frames arrive — a
    // session without a DualSense costs one idle 10 ms poll loop.
    let pad_audio_thread = settings
        .pad_audio_on
        .then(|| {
            crate::pad_audio::spawn(
                connector.clone(),
                stop.clone(),
                settings.pad_haptics,
                settings.pad_speaker_on,
            )
        })
        .flatten();
    // Own thread: `next_clip` blocks and OS clipboard calls can wait on other apps.
    // Host without clipboard capability returns immediately. Also gated by the
    // session's CLIPBOARD grant — without it the host coordinator never starts.
    let clipboard_thread = (settings.clipboard
        && access.allows(punktfunk_core::quic::GRANT_CLIPBOARD))
    .then(|| {
        let c = connector.clone();
        let s = stop.clone();
        let here = settings.clipboard_here;
        std::thread::Builder::new()
            .name("pf-clipboard".into())
            .spawn(move || crate::clipboard::run(c, s, here))
            .ok()
    })
    .flatten();
    // Without the MIC grant the host would drop uplink datagrams.
    let mic_uplink = (settings.mic_enabled && access.allows(punktfunk_core::quic::GRANT_MIC))
        .then(|| {
            audio::MicStreamer::spawn(Arc::downgrade(connector), mic.flag(), settings.echo_cancel)
                .map_err(|e| tracing::warn!(error = %e, "mic uplink disabled"))
                .ok()
        })
        .flatten();
    PlaneThreads {
        audio_thread,
        pad_audio_thread,
        clipboard_thread,
        mic_uplink,
    }
}

/// How the pump learns that a hardware decode is complete.
enum HwDone {
    /// Vulkan Video: the picture's timeline semaphore reaches `value`.
    Timeline(u64, u64),
    /// VAAPI: the surface's write fence, exported as a sync_file.
    #[cfg(target_os = "linux")]
    SyncFile(std::os::fd::OwnedFd),
    /// The decoder returned with the pixels done.
    Cpu,
}

/// A hardware decode submitted and not yet handed on: the picture (`None` when the freeze
/// gate withholds it), its fence, and the stamps the hand-off needs. One at a time: the
/// next AU's submit is what overlaps it, so the pump holds two pictures at most.
struct InFlight {
    hw: HwDone,
    /// The frame whose picture this is, for the frame report; `None` when the decoder gave
    /// back an earlier unit's.
    index: Option<u32>,
    received_ns: u64,
    /// The decoder call returned, its pixels maybe still on the GPU.
    returned_ns: u64,
    pts_ns: u64,
    /// The host re-encoded the picture already sent (`USER_FLAG_REPEAT`).
    repeat: bool,
    image: Option<DecodedImage>,
}

/// Whether `hw` is complete right now, without waiting.
fn hw_done_now(decoder: &mut crate::video::Decoder, hw: &HwDone) -> bool {
    match hw {
        HwDone::Timeline(sem, value) => decoder.hw_decoded_now(*sem, *value),
        #[cfg(target_os = "linux")]
        HwDone::SyncFile(fd) => {
            use std::os::fd::AsFd as _;
            !matches!(
                pf_dmabuf::fence::wait_sync_file(fd.as_fd(), 0),
                Ok(pf_dmabuf::fence::WaitOutcome::TimedOut)
            )
        }
        HwDone::Cpu => true,
    }
}

/// Wait `hw` out. 50 ms bounds a wedged pipeline; the presenter waits the GPU too.
fn wait_hw_done(decoder: &mut crate::video::Decoder, hw: &HwDone) {
    match hw {
        HwDone::Timeline(sem, value) => {
            decoder.wait_hw_decoded(*sem, *value, 50_000_000);
        }
        #[cfg(target_os = "linux")]
        HwDone::SyncFile(fd) => {
            use std::os::fd::AsFd as _;
            let _ = pf_dmabuf::fence::wait_sync_file(fd.as_fd(), 50);
        }
        HwDone::Cpu => {}
    }
}

/// Hand one decoded picture on, its pixels done: stamp `decoded`, report that as picture
/// out, send the picture (newest wins), report received → pixels done to the HUD and the
/// ABR, and received → decoder returned as Moonlight's decoding time.
fn hand_on(
    p: InFlight,
    frame_tx: &async_channel::Sender<DecodedFrame>,
    connector: &NativeClient,
    wants_decode: bool,
) {
    // Travels with the frame so the presenter can measure `display`.
    let decoded_ns = now_ns();
    connector.hud().note_decoded(p.pts_ns, decoded_ns);
    if let Some(index) = p.index {
        connector.report_picture_out(index, decoded_ns);
    }
    let span_ns = decoded_ns.saturating_sub(p.received_ns);
    match p.image {
        Some(image) => {
            let sent = frame_tx.force_send(DecodedFrame {
                pts_ns: p.pts_ns,
                decoded_ns,
                returned_ns: p.returned_ns,
                repeat: p.repeat,
                image,
            });
            // A displaced frame decoded and was never shown: newest wins.
            if let Ok(Some(_)) = sent {
                connector.hud().note_skipped(1, 0);
            }
        }
        // Withheld: the presenter redraws the last good picture.
        None => tracing::trace!("holding last frame — awaiting post-loss re-anchor"),
    }
    let us = span_ns / 1000;
    connector.hud().note_decode_us(us, false);
    connector
        .hud()
        .note_moonlight_decode_us(p.returned_ns.saturating_sub(p.received_ns) / 1000);
    if wants_decode {
        connector.report_decode_us(us.min(u32::MAX as u64) as u32);
    }
}

/// How `image`'s decode signals that its pixels are done.
fn hw_done_of(image: &DecodedImage) -> HwDone {
    match image {
        // Native rung: decode signals `semaphore_value` when pixels
        // are ready (presenter write-back is `+ 1`).
        DecodedImage::NativeVk(f) => HwDone::Timeline(f.semaphore, f.semaphore_value),
        // VAAPI ships the decode's write fence as a sync_file; a dup outlives the frame's move
        // to the presenter.
        #[cfg(target_os = "linux")]
        DecodedImage::NativeDmabuf(d) => d
            .sync_fds
            .first()
            .and_then(|fd| fd.try_clone().ok())
            .map_or(HwDone::Cpu, HwDone::SyncFile),
        _ => HwDone::Cpu,
    }
}

/// A further screen's decode ([`start_screen`]): its pictures, newest wins, and the thread to
/// join before the presenter's device goes, as for [`SessionHandle::thread`].
pub struct ScreenDecode {
    pub frames: async_channel::Receiver<DecodedFrame>,
    /// Set when Vulkan Video decode hit `VK_ERROR_DEVICE_LOST` on this screen's device.
    pub device_lost: Arc<AtomicBool>,
    pub stop: Arc<AtomicBool>,
    pub thread: Option<std::thread::JoinHandle<()>>,
}

impl ScreenDecode {
    /// Stop the decode and wait it out.
    pub fn close(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for ScreenDecode {
    fn drop(&mut self) {
        self.close();
    }
}

/// Decode screen `screen` (1 or more) of `connector`'s session on a thread of its own, on the
/// device of the window that shows it. It ends with the session, when the host drops the
/// screen, or at [`ScreenDecode::close`]. The first screen's pump keeps the HUD and the ABR.
pub fn start_screen(
    connector: Arc<NativeClient>,
    screen: u8,
    decoder: String,
    vulkan: Option<crate::video::VulkanDecodeDevice>,
) -> ScreenDecode {
    let (frame_tx, frame_rx) = async_channel::bounded(2);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_w = stop.clone();
    let device_lost = Arc::new(AtomicBool::new(false));
    let device_lost_w = device_lost.clone();
    let thread = std::thread::Builder::new()
        .name(format!("pf-screen-{screen}"))
        .spawn(move || {
            screen_pump(
                &connector,
                screen,
                &decoder,
                vulkan.as_ref(),
                &frame_tx,
                &stop_w,
                &device_lost_w,
            )
        })
        .map_err(|e| tracing::warn!(error = %e, screen, "screen decode thread did not start"))
        .ok();
    ScreenDecode {
        frames: frame_rx,
        device_lost,
        stop,
        thread,
    }
}

/// Pull, decode and hand on one further screen's frames, on a boosted thread like the
/// primary pump's. A decoder opens at the first frame and at each new format; a lost
/// picture asks the host for a keyframe on that screen alone.
fn screen_pump(
    connector: &NativeClient,
    screen: u8,
    pref: &str,
    vulkan: Option<&crate::video::VulkanDecodeDevice>,
    frame_tx: &async_channel::Sender<DecodedFrame>,
    stop: &AtomicBool,
    device_lost: &AtomicBool,
) {
    crate::audio_rt::boost_and_log("screen-decode");
    let mut decoder: Option<Decoder> = None;
    let mut current = None;
    // The index after the newest frame seen: a frame past it follows a loss.
    let mut expected: Option<u32> = None;
    // A window opened mid-stream starts at a keyframe that names the format.
    connector.request_screen_keyframe(screen);
    while !stop.load(Ordering::SeqCst) {
        let frame = match connector.next_screen_frame(screen, Duration::from_millis(20)) {
            Ok(frame) => frame,
            Err(PunktfunkError::NoFrame) => continue,
            Err(_) => return,
        };
        let changed = frame
            .new_format
            .filter(|f| decoder.is_none() || current != Some(*f));
        if let Some(format) = changed {
            let kept = format.codec != punktfunk_core::quic::Codec::PyroWave
                && decoder
                    .as_mut()
                    .is_some_and(|d| d.reformat(format.codec, stream_format_of(&format)).is_ok());
            if !kept {
                let mode = connector
                    .screen_layout()
                    .1
                    .iter()
                    .find(|s| s.index == screen)
                    .map_or_else(|| connector.mode(), |s| s.mode);
                decoder = match open_decoder_for(&format, mode, pref, vulkan, connector) {
                    Ok(dec) => Some(dec),
                    Err(e) if crate::video::is_vulkan_device_lost(&e) => {
                        tracing::warn!(
                            error = %format!("{e:#}"),
                            screen,
                            "screen Vulkan Video decode device lost"
                        );
                        device_lost.store(true, Ordering::Release);
                        return;
                    }
                    Err(e) => {
                        tracing::warn!(error = %format!("{e:#}"), screen, "screen decoder did not open");
                        None
                    }
                };
            }
            current = decoder.as_ref().map(|_| format);
        }
        let Some(dec) = decoder.as_mut() else {
            continue;
        };
        let ahead = expected.map_or(0, |e| frame.frame_index.wrapping_sub(e));
        if ahead < u32::MAX / 2 {
            if ahead > 0 {
                dec.lost_before();
            }
            expected = Some(frame.frame_index.wrapping_add(1));
        }
        match dec.decode_au(frame.data, frame.flags, frame.complete) {
            Ok(Some(image)) => {
                let returned_ns = now_ns();
                wait_hw_done(dec, &hw_done_of(&image));
                let _ = frame_tx.force_send(DecodedFrame {
                    pts_ns: frame.pts_ns,
                    decoded_ns: now_ns(),
                    returned_ns,
                    repeat: false,
                    image,
                });
            }
            Ok(None) => {}
            Err(e) if crate::video::is_vulkan_device_lost(&e) => {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    screen,
                    "screen Vulkan Video decode device lost"
                );
                device_lost.store(true, Ordering::Release);
                return;
            }
            Err(e) => {
                tracing::debug!(error = %e, screen, "screen decode error (asking for a keyframe)");
                connector.request_screen_keyframe(screen);
            }
        }
        if dec.take_keyframe_request() {
            connector.request_screen_keyframe(screen);
        }
    }
}

/// The session thread: dial, open the decoder and the plane threads, run [`Pump`] until
/// the session ends, then send exactly one terminal event. A stop raised during the redial
/// pause ends the session without dialing.
#[allow(clippy::too_many_arguments)] // `start` and one test call it
fn pump(
    params: SessionParams,
    ev_tx: async_channel::Sender<SessionEvent>,
    frame_tx: async_channel::Sender<DecodedFrame>,
    stop: Arc<AtomicBool>,
    mic: MicControl,
    hdr_wish: Arc<AtomicBool>,
    clipboard_here: Arc<AtomicBool>,
    lean: Arc<AtomicU32>,
) {
    crate::audio_rt::boost_and_log("decode");
    #[cfg(target_os = "linux")]
    crate::wifi_lock::for_stream(&params.host, params.port);
    let plan = connect_plan(&params);
    let ConnectPlan {
        pad_speaker_on,
        pad_audio_on,
        advertised_codecs,
        ..
    } = plan;
    let pause = match params.settle_until {
        Some(_) => punktfunk_core::reject::WAKE_REDIAL_PAUSE.max(params.redial_wait),
        None => params.redial_wait,
    };
    let until = Instant::now() + pause;
    while Instant::now() < until && !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(20));
    }
    if stop.load(Ordering::SeqCst) {
        end_session(&stop, &mic, None, &ev_tx, SessionEvent::Ended(None));
        return;
    }
    let silent = |e: &SessionEvent| {
        matches!(
            e,
            SessionEvent::Failed {
                trust_rejected: false,
                refused: None,
                ..
            }
        )
    };
    // A join finds its host by the invite, whatever address the card shows.
    let (dialed, at) = crate::trust::dial_where_it_answers(
        params.pin.filter(|_| params.join.is_none()),
        (params.host.clone(), params.port),
        &stop,
        silent,
        |at, cancel| dial(&params, at, cancel, &plan, &ev_tx),
    );
    let connector = match dialed {
        Ok(c) => c,
        Err(failed) => {
            let _ = ev_tx.send_blocking(failed);
            return;
        }
    };
    params.take_over.store(false, Ordering::SeqCst);
    let _ = ev_tx.send_blocking(SessionEvent::Connected {
        connector: connector.clone(),
        mode: connector.mode(),
        fingerprint: connector.host_fingerprint,
        at,
    });
    // Welcome's access advert, straight after Connected so the embedder can gate
    // capture before it engages. Old hosts decode to full-control/permanent.
    let access = crate::access::SessionAccess::from_connector(&connector);
    let _ = ev_tx.send_blocking(SessionEvent::Access {
        access,
        notice: None,
    });

    let decoder = match open_decoder(&params.decoder, params.vulkan.as_ref(), &connector) {
        Ok(d) => d,
        Err(e) => {
            // No rung for this codec at all (no hardware HEVC, or pinned software on
            // an HEVC session). Same answer as the mid-stream case in `Pump::on_frame`.
            let last = decode_end(&e, connector.codec, advertised_codecs);
            drop(connector);
            end_session(&stop, &mic, None, &ev_tx, last);
            return;
        }
    };
    // An old AMD driver can paint Vulkan-decoded HDR green: say so once, switch nothing.
    #[cfg(windows)]
    if let Some(msg) = amd_vulkan_hdr_notice(&decoder, params.vulkan.as_ref(), &connector) {
        let _ = ev_tx.send_blocking(SessionEvent::Notice(msg));
    }
    // `Host` starts this device muted; the stream's mute toggle can unmute it.
    if params.audio_output == crate::trust::AudioOutput::Host {
        connector.set_audio_muted(true);
    }
    let planes = spawn_plane_threads(
        &connector,
        &stop,
        access,
        &mic,
        PlaneSettings {
            pad_audio_on,
            pad_speaker_on,
            pad_haptics: params.pad_haptics,
            clipboard: params.clipboard,
            mic_enabled: params.mic_enabled,
            echo_cancel: params.echo_cancel,
            audio_name: params.audio_name.clone(),
            clipboard_here,
            lean,
        },
    );

    // `PUNKTFUNK_DEBUG_RECONFIGURE=WxH@HZ:SECS` — request one mid-stream mode
    // switch N seconds in, so a headless session can exercise the resize path.
    let pump_start = Instant::now();
    let debug_reconfig = std::env::var("PUNKTFUNK_DEBUG_RECONFIGURE")
        .ok()
        .and_then(|s| {
            let parsed = parse_debug_reconfigure(&s);
            if parsed.is_none() {
                tracing::warn!(value = %s, "PUNKTFUNK_DEBUG_RECONFIGURE not understood (want WxH@HZ:SECS) — ignored");
            }
            parsed
        });
    let mut p = Pump {
        in_flight: None,
        // This is what the host sent. `PUNKTFUNK_AU_FAULT` injects one level down, so
        // a faulted run's fixture is the clean bitstream and will not replay the damage.
        au_dump: crate::au_dump::AuDump::from_env(connector.codec),
        notices: WindowNotices {
            start_unsaid: start_line(
                connector.screen() == Some(&punktfunk_core::quic::v2::hello::ScreenEcho::Shared),
                params.screen_wish.as_ref(),
                connector.role(),
            ),
            ..Default::default()
        },
        #[cfg(target_os = "linux")]
        scan_answered: false,
        window_start: Instant::now(),
        total_frames: 0,
        picture: None,
        dec_path: "",
        codec_fallback: None,
        codec_ask: None,
        asked_off: 0,
        hdr: HdrAsk::Settled(!params.sdr),
        hdr_wish,
        hdr_restart: None,
        not_ready: false,
        debug_reconfig,
        pump_start,
        pq_pin_unkept: connector.pq_pin,
        access,
        planes,
        decoder,
        av1: av1_intake(connector.video_format().codec),
        #[cfg(target_os = "linux")]
        fd_wake: None,
        lent_au_memory: None,
        wants_decode: connector.wants_decode_latency(),
        marks_repeats: connector.host_caps2() & punktfunk_core::quic::HOST_CAP2_REPEAT_MARK != 0,
        advertised_codecs,
        connector,
        mic,
        stop,
        frame_tx,
        ev_tx,
        params,
    };
    p.lend_au_memory();
    let end = p.run();
    p.finish(end);
}

/// The AV1 receiver rule for a session decoding `codec`.
fn av1_intake(codec: punktfunk_core::quic::Codec) -> Option<crate::video::av1_intake::Av1Intake> {
    (codec == punktfunk_core::quic::Codec::Av1).then(Default::default)
}

/// How long a session looks for the app's record of the host to save the host's ML-DSA-87
/// pin on. An app saves a host first reached by a session as the first frame shows.
const PQ_PIN_KEEP_WAIT: Duration = Duration::from_secs(30);

/// How long a codec or HDR ask may go unanswered before the session redials without it. A
/// rebuild at the host is a pipeline swap: hundreds of milliseconds.
const CODEC_ASK_WAIT: Duration = Duration::from_secs(3);

/// Where the stream's HDR stands between the embedder's wish and the host.
#[derive(Clone, Copy, Debug, PartialEq)]
enum HdrAsk {
    /// The stream runs in HDR (`true`) or SDR, as the connect or the last ask the host took
    /// left it.
    Settled(bool),
    /// The host was asked for `hdr` at `at` and has not answered.
    Asked { hdr: bool, at: Instant },
}

/// What the pump does about the HDR wish this pass.
#[derive(Debug, PartialEq)]
enum HdrMove {
    Wait,
    /// Ask the host to turn the stream.
    Ask(bool),
    /// End the stream, to dial again in that HDR.
    Restart(bool),
}

/// What one pump pass knows of the HDR wish.
struct HdrFacts {
    /// What the embedder wants ([`SessionHandle::ask_hdr`]).
    wish: bool,
    /// The host takes HDR asks, and the connect asked for HDR, which an ask can take back.
    asks: bool,
    /// The host's answer to the ask out ([`NativeClient::hdr_answer`]).
    answer: Option<bool>,
    now: Instant,
}

/// The next HDR state and move. A wish the stream does not run is asked of a host that takes
/// asks, else the stream restarts in it. A refusal, or no answer within [`CODEC_ASK_WAIT`],
/// restarts it too. A wish that moves while an ask is out waits for the answer.
fn hdr_step(state: HdrAsk, f: &HdrFacts) -> (HdrAsk, HdrMove) {
    match state {
        HdrAsk::Settled(runs) if runs == f.wish => (state, HdrMove::Wait),
        HdrAsk::Settled(_) if f.asks => (
            HdrAsk::Asked {
                hdr: f.wish,
                at: f.now,
            },
            HdrMove::Ask(f.wish),
        ),
        HdrAsk::Settled(_) => (state, HdrMove::Restart(f.wish)),
        HdrAsk::Asked { hdr, .. } if f.answer == Some(true) => {
            (HdrAsk::Settled(hdr), HdrMove::Wait)
        }
        HdrAsk::Asked { hdr, at }
            if f.answer == Some(false) || f.now.duration_since(at) >= CODEC_ASK_WAIT =>
        {
            (state, HdrMove::Restart(hdr))
        }
        HdrAsk::Asked { .. } => (state, HdrMove::Wait),
    }
}

/// What the pump does after one AU.
enum Pass {
    /// Run the end-of-pass drains, then pull the next frame.
    Drain,
    /// The AU was dropped before decode: pull the next frame at once.
    Skip,
    /// The session is over. `Some` is the reason the user reads.
    End(Option<String>),
}

/// The pump's state between passes. Fields drop in declaration order: the frame in
/// flight before its decoder, the uplink and the decoder before the connector.
struct Pump {
    /// The hardware decode submitted last, handed on when its pixels are done.
    in_flight: Option<InFlight>,
    /// Fixture capture of every AU as it reaches `decode_frame` (`au_dump.rs`).
    au_dump: Option<crate::au_dump::AuDump>,
    notices: WindowNotices,
    /// This session answered a Wi-Fi scan ([`Pump::lock_after_scan`]).
    #[cfg(target_os = "linux")]
    scan_answered: bool,
    window_start: Instant,
    total_frames: u64,
    /// The last picture's size: the host may encode smaller than its mode.
    picture: Option<(u32, u32)>,
    /// What actually decoded the last frame — VAAPI can demote mid-session.
    dec_path: &'static str,
    /// Set when the ladder ran out of rungs. `Some` is the only way the pump ends
    /// with a retry attached.
    codec_fallback: Option<SessionEvent>,
    /// The host was asked for another codec instead: the redial that follows if it refuses or
    /// sends nothing new within [`CODEC_ASK_WAIT`], and when it was asked.
    codec_ask: Option<(SessionEvent, Instant)>,
    /// Every codec this session asked the host off, so a redial never asks for one again.
    asked_off: u8,
    /// Where the stream's HDR stands, the embedder's wish for it, and the HDR a restart dials
    /// in when the host can't turn the stream.
    hdr: HdrAsk,
    hdr_wish: Arc<AtomicBool>,
    hdr_restart: Option<bool>,
    /// Set when the host refused setup before any frame while it may still be waking.
    not_ready: bool,
    /// The `PUNKTFUNK_DEBUG_RECONFIGURE` switch still to send, and when.
    debug_reconfig: Option<(Mode, Duration)>,
    pump_start: Instant,
    /// The host's ML-DSA-87 pin until a record here holds it. The app writes a host first
    /// reached by this session when the session is ready, and the device's P-256 certificate
    /// may already be retired then.
    pq_pin_unkept: Option<punktfunk_core::client::PqPin>,
    access: crate::access::SessionAccess,
    planes: PlaneThreads,
    decoder: Decoder,
    /// The AV1 receiver rule; `None` on other codecs.
    av1: Option<crate::video::av1_intake::Av1Intake>,
    /// The sync_file waiter's inbox (`run`); a VAAPI decode's fence goes there at submit.
    #[cfg(target_os = "linux")]
    fd_wake: Option<std::sync::mpsc::Sender<std::os::fd::OwnedFd>>,
    /// The decoder's in-place AU memory as lent to the connector; a resize can bring a new one.
    lent_au_memory: Option<Arc<dyn punktfunk_core::au::AuMemory>>,
    /// Report decode stage to ABR only when armed. Constant for the session.
    wants_decode: bool,
    /// Host marks a re-encoded hold (`USER_FLAG_REPEAT`); an older host never sets the bit.
    marks_repeats: bool,
    advertised_codecs: u8,
    connector: Arc<NativeClient>,
    mic: MicControl,
    stop: Arc<AtomicBool>,
    frame_tx: async_channel::Sender<DecodedFrame>,
    ev_tx: async_channel::Sender<SessionEvent>,
    params: SessionParams,
}

impl Pump {
    /// Pull, decode and hand on frames until the session ends. `Some` is the reason the
    /// user reads. Each pass tells the connector whether a wave heals the decoder, and ends
    /// with the host-timing drain and the 1-second window, unless its AU was dropped before
    /// decode. Loss recovery ticks in core's own pump.
    fn run(&mut self) -> Option<String> {
        let wake = self.connector.clone();
        self.decoder
            .set_decode_wake(Arc::new(move || wake.kick_frame_wait()));
        #[cfg(target_os = "linux")]
        {
            // VAAPI's decode fence is a sync_file: one thread polls each in turn and kicks.
            let (tx, rx) = std::sync::mpsc::channel::<std::os::fd::OwnedFd>();
            let wake = self.connector.clone();
            let spawned = std::thread::Builder::new()
                .name("pf-decode-done".into())
                .spawn(move || {
                    crate::audio_rt::boost_and_log("pf-decode-done");
                    use std::os::fd::AsFd as _;
                    while let Ok(fd) = rx.recv() {
                        let _ = pf_dmabuf::fence::wait_sync_file(fd.as_fd(), 50);
                        wake.kick_frame_wait();
                    }
                });
            if spawned.is_ok() {
                self.fd_wake = Some(tx);
            }
        }
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return None;
            }
            self.debug_reconfigure();
            self.on_access_update();
            // The mute chord is real once capture runs. The mic opens on its own thread.
            let uplink = self.planes.mic_uplink.as_ref();
            self.mic
                .set_live(uplink.is_some_and(audio::MicStreamer::running));
            if self.codec_ask_settled() || self.hdr_ask_settled() {
                return None;
            }
            // Each pass, for the decoder in use: a demotion or a new format can change it.
            self.connector.set_wave_heals(self.decoder.wave_heals());
            // A decode still on the GPU is handed on the moment its pixels are done: its
            // waiter kicks `next_frame`, so no poll runs here. 50 ms bounds a wedged one.
            let decoder = &mut self.decoder;
            let done = self.in_flight.take_if(|p| {
                hw_done_now(decoder, &p.hw) || now_ns().saturating_sub(p.received_ns) > 50_000_000
            });
            if let Some(p) = done {
                hand_on(p, &self.frame_tx, &self.connector, self.wants_decode);
            }
            // 20 ms: audio has its own thread, so this only bounds stop-flag responsiveness.
            match self.connector.next_frame(Duration::from_millis(20)) {
                Ok(frame) => match self.on_frame(frame) {
                    Pass::Drain => {}
                    Pass::Skip => continue,
                    Pass::End(end) => return end,
                },
                Err(PunktfunkError::NoFrame) => {}
                Err(PunktfunkError::Closed) => return self.on_closed(),
                Err(e) => {
                    tracing::warn!(error = %e, "session pump failed");
                    return Some(pf_l10n::client::ended_unexpected().to_string());
                }
            }

            // Drain per-AU 0xCF timings; the connector matches each to its frame for the overlay.
            while self.connector.next_host_timing(Duration::ZERO).is_ok() {}

            if self.window_start.elapsed() >= Duration::from_secs(1) {
                self.tick_window();
            }
        }
    }

    /// Send the `PUNKTFUNK_DEBUG_RECONFIGURE` mode switch once its delay has passed.
    fn debug_reconfigure(&mut self) {
        if let Some((mode, delay)) = self.debug_reconfig {
            if self.pump_start.elapsed() >= delay {
                tracing::info!(
                    ?mode,
                    "PUNKTFUNK_DEBUG_RECONFIGURE: requesting mid-stream mode switch"
                );
                if let Err(e) = self.connector.request_mode(mode) {
                    tracing::warn!(error = ?e, "debug mode switch request failed");
                }
                self.debug_reconfig = None;
            }
        }
    }

    /// Mid-session access updates. Drain and re-read once — latest wins; the connector
    /// already folded every update. The mic uplink follows its grant live.
    fn on_access_update(&mut self) {
        let mut updated = false;
        while self.connector.next_access_update(Duration::ZERO).is_ok() {
            updated = true;
        }
        if !updated {
            return;
        }
        let prev = self.access;
        self.access = crate::access::SessionAccess::from_connector(&self.connector);
        let notice = crate::access::update_notice(prev.grants, &self.access, Instant::now());
        let mic_on = self.params.mic_enabled && self.access.allows(punktfunk_core::quic::GRANT_MIC);
        let uplink = &mut self.planes.mic_uplink;
        if !mic_on && uplink.is_some() {
            tracing::info!("MIC grant removed mid-session — stopping the mic uplink");
            *uplink = None;
        } else if mic_on && uplink.is_none() {
            *uplink = audio::MicStreamer::spawn(
                Arc::downgrade(&self.connector),
                self.mic.flag(),
                self.params.echo_cancel,
            )
            .map_err(|e| tracing::warn!(error = %e, "mic uplink disabled"))
            .ok();
        }
        let _ = self.ev_tx.send_blocking(SessionEvent::Access {
            access: self.access,
            notice,
        });
    }

    /// One AU off the wire: move the decoder to a new format, order the AU, decode it, then
    /// demote or ask for a keyframe as the decoder says.
    fn on_frame(&mut self, frame: Frame) -> Pass {
        if let Some(format) = frame.new_format {
            self.codec_ask = None;
            self.av1 = av1_intake(format.codec);
            // The ladder has no PyroWave rung, and a PyroWave decoder keeps the colour it
            // opened with: an HDR switch opens a new one.
            let moved = if format.codec == punktfunk_core::quic::Codec::PyroWave {
                let (mode, vulkan) = (self.connector.mode(), self.params.vulkan.as_ref());
                open_decoder_for(&format, mode, &self.params.decoder, vulkan, &self.connector).map(
                    |mut decoder| {
                        let wake = self.connector.clone();
                        decoder.set_decode_wake(Arc::new(move || wake.kick_frame_wait()));
                        self.decoder = decoder;
                    },
                )
            } else {
                self.decoder
                    .reformat(format.codec, stream_format_of(&format))
            };
            if let Err(e) = moved {
                return self.fall_back(decode_end(&e, format.codec, self.advertised_codecs));
            }
        } else if self.codec_ask.is_some() {
            // The decoder ran out for this codec; its frames wait out the host's answer.
            return Pass::Skip;
        }
        // Reassembly completion, stamped by the core session as the AU crossed
        // `poll_frame`. Stamping here at the pull would fold pre-decode queue
        // wait into `host+network` (client backlog looking like network).
        // 0 = not stamped; fall back to the pull instant.
        let received_ns = if frame.received_ns > 0 {
            frame.received_ns
        } else {
            now_ns()
        };
        // A straggler a reference codec rewinds on, or a partial a newer frame beat, is
        // dropped before decode; a gap arms the freeze and core asks for the range.
        let arrival = self.connector.recovery_on_au(
            frame.frame_index,
            frame.complete,
            self.decoder.decode_order(),
        );
        if !arrival.admit {
            return Pass::Skip;
        }
        if arrival.gap > 0 {
            self.decoder.lost_before();
        }
        if let Some(d) = self.au_dump.as_mut() {
            if !d.write(&frame.data, frame.flags, frame.complete) {
                self.au_dump = None;
            }
        }
        let mut frame = frame;
        let mut data = std::mem::take(&mut frame.data);
        if let Some(av1) = self.av1.as_mut() {
            use crate::video::av1_intake::Intake;
            match av1.note(frame.frame_index, arrival.gap, frame.flags, &data) {
                Intake::Feed => {}
                Intake::Rewritten(out) => data = out.into(),
                Intake::Withhold(ask) => {
                    if ask {
                        let _ = self.connector.request_keyframe();
                    }
                    return Pass::Skip;
                }
            }
        }
        let decoded = self.decoder.decode_au(data, frame.flags, frame.complete);
        self.lend_au_memory();
        match decoded {
            Ok(Some(image)) => self.on_decoded(image, &frame, received_ns),
            // No output under one-in/one-out LOW_DELAY means wedged on missing
            // references with no reassembler drop. Three in a row ask for an IDR.
            Ok(None) => self.connector.recovery_on_no_output(),
            Err(e) => {
                if crate::video::is_vulkan_device_lost(&e) {
                    return self.fall_back(SessionEvent::DeviceLost(format!("{e:#}")));
                }
                // Last rung gone for this codec. Feeding more AUs would freeze the
                // screen forever. End; the terminal event carries the retry.
                let codec = self.connector.video_format().codec;
                if let Some(ev) = exhausted(&e, codec, self.advertised_codecs) {
                    return self.fall_back(ev);
                }
                // Survivable (loss until the next IDR/RFI) — keep feeding.
                tracing::debug!(error = %e, "decode error (recovering)");
                self.connector.recovery_on_no_output();
            }
        }
        self.after_decode()
    }

    /// The ladder ran out for this codec. Ask the host for another and keep the session, so a
    /// decoder fallback costs a rebuild, not a reconnect; without format epochs, or with an
    /// ask already out, end with the redial `ev` carries.
    fn fall_back(&mut self, mut ev: SessionEvent) -> Pass {
        if let SessionEvent::CodecFallback {
            exclude_codecs,
            retry_caps,
            ..
        } = &mut ev
        {
            *exclude_codecs |= self.asked_off;
            *retry_caps &= !self.asked_off;
            if self.codec_ask.is_none()
                && self.connector.request_codec_change(*exclude_codecs).is_ok()
            {
                tracing::warn!(
                    excluded = *exclude_codecs,
                    "decode ladder exhausted — asking the host for another codec"
                );
                self.asked_off |= *exclude_codecs;
                self.codec_ask = Some((ev, Instant::now()));
                return Pass::Skip;
            }
        }
        self.codec_fallback = Some(ev);
        Pass::End(None)
    }

    /// An ask the host refused, or left unanswered past [`CODEC_ASK_WAIT`], ends the session
    /// with its redial. `true` = end now.
    fn codec_ask_settled(&mut self) -> bool {
        let Some((_, asked)) = &self.codec_ask else {
            return false;
        };
        if self.connector.codec_refused() == 0 && asked.elapsed() < CODEC_ASK_WAIT {
            return false;
        }
        tracing::warn!("the host did not move to another codec — reconnecting without it");
        self.codec_fallback = self.codec_ask.take().map(|(ev, _)| ev);
        true
    }

    /// The HDR wish against the stream ([`hdr_step`]): ask the host, or end the stream to dial
    /// again in that HDR. `true` = end now.
    fn hdr_ask_settled(&mut self) -> bool {
        let facts = HdrFacts {
            wish: self.hdr_wish.load(Ordering::Relaxed),
            asks: self.connector.takes_hdr_asks() && !self.params.sdr,
            answer: self.connector.hdr_answer(),
            now: Instant::now(),
        };
        let (next, mv) = hdr_step(self.hdr, &facts);
        self.hdr = next;
        let restart = match mv {
            HdrMove::Wait => return false,
            HdrMove::Ask(hdr) => match self.connector.request_hdr(hdr) {
                Ok(()) => {
                    tracing::info!(hdr, "asking the host to turn the stream's HDR");
                    return false;
                }
                Err(e) => {
                    tracing::warn!(error = %e, hdr, "HDR ask not sent");
                    hdr
                }
            },
            HdrMove::Restart(hdr) => hdr,
        };
        tracing::warn!(
            hdr = restart,
            "the host did not turn the stream's HDR — reconnecting in it"
        );
        self.hdr_restart = Some(restart);
        true
    }

    /// Lend the decoder's in-place AU memory to the connector when it is new: at open, and
    /// after a resize outgrew the last ring. The reassembler then writes AUs where the
    /// decoder reads them.
    fn lend_au_memory(&mut self) {
        let Some(memory) = self.decoder.au_memory() else {
            return;
        };
        if self
            .lent_au_memory
            .as_ref()
            .is_some_and(|lent| Arc::ptr_eq(lent, &memory))
        {
            return;
        }
        self.connector.set_au_memory(memory.clone());
        self.lent_au_memory = Some(memory);
    }

    /// After a decode that keeps the session: the demotion the presenter asked for, then
    /// the keyframe the decoder asked for.
    fn after_decode(&mut self) -> Pass {
        // The presenter can't show this rung's pictures. Demote here, on the decoder's thread.
        if self.params.force_software.swap(false, Ordering::Relaxed) {
            if let Err(e) = self.decoder.demote_for_presenter() {
                // Nothing below for this codec (HEVC, PyroWave): another codec, as the
                // decode arm asks, or the next Hello asks for this one again.
                let codec = self.connector.video_format().codec;
                return self.fall_back(decode_end(&e, codec, self.advertised_codecs));
            }
        }
        // Infinite GOP has no periodic keyframe, so a rebuilt or erroring decoder
        // stays gray until we ask.
        if self.decoder.take_keyframe_request() {
            let _ = self.connector.request_keyframe();
        }
        Pass::Drain
    }

    /// A decoded picture, stamped as the decoder returned it: settle the freeze gate, note its
    /// size, then hand the previous frame in flight on before this one is handed on or queued.
    fn on_decoded(&mut self, image: DecodedImage, frame: &Frame, received_ns: u64) {
        let returned_ns = now_ns();
        let evidence = image.anchor_evidence();
        if evidence == punktfunk_core::reanchor::AnchorEvidence::ReferencesDamaged
            && frame.flags & punktfunk_core::packet::USER_FLAG_RECOVERY_ANCHOR != 0
        {
            tracing::debug!(
                "refused a host recovery anchor: this AU predicts from a picture this decoder \
                 had to conceal — holding for a real IDR"
            );
        }
        let shown = self.connector.recovery_on_decoded(Decoded {
            flags: frame.flags,
            keyframe: image.is_keyframe(),
            evidence,
            local: image.local_recovery(),
            decode_order: image.decode_order(),
        });
        // A heal by intra refresh: the planner's damaged-chain marks are stale from
        // here, or every later host anchor is refused until an IDR.
        if shown.forgive_chain {
            self.decoder.forgive_unclean();
            tracing::debug!(
                "re-anchored on the stream's own recovery marks — forgetting the damaged chain"
            );
        }
        let present = !shown.hold;
        self.total_frames += 1;
        self.dec_path = image.path_label();
        let (width, height) = image.dimensions();
        if self.total_frames == 1 {
            tracing::info!(width, height, path = self.dec_path, "first frame decoded");
        }
        self.picture = Some((width, height));
        // Hardware rungs return at submission. A picture is handed on when its
        // own fence completes, so the presenter never waits on a decode; the
        // next AU is submitted meanwhile, so the decoder always has a picture
        // queued behind the one it is working on.
        let hw_fence = hw_done_of(&image);
        // One more dup of a VAAPI fence goes to the waiter that kicks the pump.
        #[cfg(target_os = "linux")]
        if let (HwDone::SyncFile(fd), Some(tx)) = (&hw_fence, &self.fd_wake) {
            if let Ok(dup) = fd.try_clone() {
                let _ = tx.send(dup);
            }
        }
        let next = InFlight {
            hw: hw_fence,
            index: (!self.decoder.picture_is_late()).then_some(frame.frame_index),
            received_ns,
            returned_ns,
            pts_ns: frame.pts_ns,
            repeat: self.marks_repeats
                && frame.flags & punktfunk_core::packet::USER_FLAG_REPEAT != 0,
            image: present.then_some(image),
        };
        // This AU is submitted; the one before it goes on first, in order.
        if let Some(prev) = self.in_flight.take() {
            wait_hw_done(&mut self.decoder, &prev.hw);
            hand_on(prev, &self.frame_tx, &self.connector, self.wants_decode);
        }
        // A CPU decode is done already. Intel on i915 waits at once: that
        // wait is the media clock boost, and its GEM wait covers the ring.
        if matches!(next.hw, HwDone::Cpu) || self.decoder.hw_wait_boosted() {
            wait_hw_done(&mut self.decoder, &next.hw);
            hand_on(next, &self.frame_tx, &self.connector, self.wants_decode);
        } else {
            self.in_flight = Some(next);
        }
    }

    /// The connector closed: its [`end_message`], and whether the host was not ready, which a
    /// typed close before the first frame can mean.
    fn on_closed(&mut self) -> Option<String> {
        use punktfunk_core::client::PunktfunkEndClass as End;
        let typed = matches!(
            self.connector.end_class(),
            End::AccessExpired | End::Rejected
        );
        if let Some(reason) = self.connector.end_reject().filter(|_| typed) {
            self.not_ready = self.params.not_ready(Some(reason), self.total_frames);
        }
        end_message(&self.connector)
    }

    /// Once the first scan that stalled the stream is over, keep the Wi-Fi on its access point
    /// so that no further one follows. Once per session: a reconnect that fails costs seconds.
    #[cfg(target_os = "linux")]
    fn lock_after_scan(&mut self) {
        let fresh = crate::wifi_lock::SCAN_FRESH;
        if self.scan_answered || !self.connector.wifi_scan_just_over(fresh) {
            return;
        }
        self.scan_answered = true;
        let client = Arc::downgrade(&self.connector);
        let (host, port) = (self.params.host.clone(), self.params.port);
        let spawned = std::thread::Builder::new()
            .name("pf-wifi-lock".into())
            .spawn(move || {
                if crate::wifi_lock::after_scan(&host, port) {
                    if let Some(client) = client.upgrade() {
                        client.wifi_scans_stopped();
                    }
                }
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "wifi lock did not start");
        }
    }

    /// Close the 1-second window: the notices it owes, then the decode facts. A notice names
    /// the size this device decodes, not the host's mode.
    fn tick_window(&mut self) {
        let c = &self.connector;
        let m = c.mode();
        let decoded = self
            .picture
            .map_or(m, |(width, height)| Mode { width, height, ..m });
        let scan_stalled = c.wifi_scan_stalled();
        for notice in self.notices.tick(
            c.frames_behind(),
            self.total_frames,
            c.unsustainable_pin_kbps(),
            decoded,
            c.launch_outcome(),
            scan_stalled,
        ) {
            let _ = self.ev_tx.try_send(SessionEvent::Notice(notice));
        }
        let _ = self.ev_tx.try_send(SessionEvent::DecodeFacts(DecodeFacts {
            decoder: self.dec_path,
            health: self.decoder.decode_health(),
        }));
        #[cfg(target_os = "linux")]
        self.lock_after_scan();
        if self.pump_start.elapsed() < PQ_PIN_KEEP_WAIT {
            self.keep_pq_pin();
        }
        self.window_start = Instant::now();
    }

    /// Save the host's ML-DSA-87 pin on its record here, once one exists.
    fn keep_pq_pin(&mut self) {
        let name = &self.connector.host_fingerprint;
        if let Some(pin) = self.pq_pin_unkept
            && crate::trust::keep_pq_pin(name, pin)
        {
            self.pq_pin_unkept = None;
        }
    }

    /// Pick the terminal event, log the reason it carries, then [`end_session`]. The
    /// pump's fields, the connector among them, drop after the event went out.
    fn finish(mut self, end: Option<String>) {
        // Back to heap memory: the next decoder lends its own ring, and this one can go.
        if self.lent_au_memory.take().is_some() {
            self.connector
                .set_au_memory(Arc::new(punktfunk_core::au::HeapPool::default()));
        }
        self.keep_pq_pin();
        let lost = self.connector.end_class() == punktfunk_core::client::PunktfunkEndClass::Lost;
        let restart = self.hdr_restart.map(|hdr| SessionEvent::HdrRestart { hdr });
        let last = match self.codec_fallback.take().or(restart) {
            Some(ev) => ev,
            None if self.not_ready => SessionEvent::HostNotReady(end.unwrap_or_default()),
            None if lost => SessionEvent::Lost(end),
            None => SessionEvent::Ended(end),
        };
        // A decode failure ends with `end` empty: its words ride the event.
        let reason = match &last {
            SessionEvent::CodecFallback { msg, .. }
            | SessionEvent::HostNotReady(msg)
            | SessionEvent::DeviceLost(msg) => Some(msg),
            SessionEvent::Ended(r) | SessionEvent::Lost(r) => r.as_ref(),
            _ => None,
        };
        tracing::info!(
            total_frames = self.total_frames,
            reason = reason.map_or("user", String::as_str),
            "session ended"
        );
        end_session(
            &self.stop,
            &self.mic,
            Some(&mut self.planes),
            &self.ev_tx,
            last,
        );
    }
}

/// Raise `stop`, join the plane threads, then send exactly one terminal event: a reconnect
/// on it never finds two sessions' threads on one connector. Before the planes exist (the
/// decoder refused to open) there is nothing to join.
fn end_session(
    stop: &AtomicBool,
    mic: &MicControl,
    planes: Option<&mut PlaneThreads>,
    ev_tx: &async_channel::Sender<SessionEvent>,
    last: SessionEvent,
) {
    stop.store(true, Ordering::SeqCst);
    // About to drop the uplink — stop claiming a mute surface, so an embedder still
    // holding the handle cannot draw a muted mic that no longer exists.
    mic.set_live(false);
    // Each checks `stop` between pulls.
    if let Some(p) = planes {
        for t in [
            p.audio_thread.take(),
            p.pad_audio_thread.take(),
            p.clipboard_thread.take(),
        ]
        .into_iter()
        .flatten()
        {
            let _ = t.join();
        }
    }
    let _ = ev_tx.send_blocking(last);
}

/// The once-per-condition notices the pump checks each second. Pure: the pump reads the
/// connector and sends what [`Self::tick`] returns.
#[derive(Default)]
struct WindowNotices {
    /// The pin-unsustainable notice went out; it is said once per session.
    pin_noticed: bool,
    /// Skips and decodes at the last window close.
    behind_seen: u64,
    decoded_seen: u64,
    /// The run of windows in which a tenth of the stream was skipped.
    overrun_secs: u32,
    overrun_noticed: bool,
    /// The last launch verdict turned into a notice: each verdict is said once.
    launch_told: Option<punktfunk_core::quic::LaunchOutcome>,
    /// What the first window owes about the screen ([`start_line`]), until it says it.
    start_unsaid: Option<String>,
    /// The Wi-Fi scan the last scan notice named ([`NativeClient::wifi_scan_stalled`]).
    scan_told: u32,
}

impl WindowNotices {
    /// Close one window and return the toast lines it owes, in order. `behind` and
    /// `decoded` are the session's running totals of skipped and decoded frames;
    /// `pin_kbps` is the pinned bitrate this device could not keep up with, 0 for none.
    /// `scan_stalled` is [`NativeClient::wifi_scan_stalled`]: each scan that stalled the
    /// stream is named once.
    fn tick(
        &mut self,
        behind: u64,
        decoded: u64,
        pin_kbps: u32,
        mode: Mode,
        launch: Option<punktfunk_core::quic::LaunchOutcome>,
        scan_stalled: u32,
    ) -> Vec<String> {
        let mut notices = Vec::new();
        notices.extend(self.start_unsaid.take());
        if pin_kbps != 0 && !self.pin_noticed {
            self.pin_noticed = true;
            notices.push(pf_l10n::client::notice_pin_unsustainable(pin_kbps / 1000));
        }
        let (behind, decoded) = (behind - self.behind_seen, decoded - self.decoded_seen);
        self.behind_seen += behind;
        self.decoded_seen += decoded;
        if scan_stalled > self.scan_told {
            self.scan_told = scan_stalled;
            notices.push(pf_l10n::client::notice_wifi_scan().to_string());
        }
        self.overrun_secs = if behind * 10 >= behind + decoded && behind > 0 {
            self.overrun_secs + 1
        } else {
            0
        };
        // Five seconds running is the device, not a hitch. Said once.
        if self.overrun_secs == 5 && !self.overrun_noticed {
            self.overrun_noticed = true;
            notices.push(pf_l10n::client::notice_falling_behind(
                mode.width,
                mode.height,
            ));
        }
        if let Some(outcome) = launch {
            if self.launch_told.as_ref() != Some(&outcome) {
                notices.extend(launch_notice(&outcome));
                self.launch_told = Some(outcome);
            }
        }
        notices
    }
}

/// The terminal event when `e` says the negotiated codec ran out of decode rungs;
/// `None` for any other error. Every refusal site goes through here, so all produce
/// the same retry.
fn exhausted(
    e: &anyhow::Error,
    negotiated: punktfunk_core::quic::Codec,
    advertised: u8,
) -> Option<SessionEvent> {
    let nr = e.downcast_ref::<crate::video::NoSoftwareRung>()?;
    Some(codec_fallback_event(
        negotiated,
        advertised,
        nr.loss(),
        &e.to_string(),
    ))
}

/// The terminal event for a decoder that can't go on: [`exhausted`]'s retry, else a plain
/// end that names the decode failure, with the cause in the log.
fn decode_end(
    e: &anyhow::Error,
    negotiated: punktfunk_core::quic::Codec,
    advertised: u8,
) -> SessionEvent {
    if crate::video::is_vulkan_device_lost(e) {
        return SessionEvent::DeviceLost(format!("{e:#}"));
    }
    exhausted(e, negotiated, advertised).unwrap_or_else(|| {
        let codec = negotiated.label();
        tracing::error!(codec, error = %format!("{e:#}"), "video decoder did not start");
        SessionEvent::Ended(Some(pf_l10n::client::ended_decode_failed(codec)))
    })
}

/// Terminal event for a codec that exhausted the decode ladder, and bump telemetry.
fn codec_fallback_event(
    negotiated: punktfunk_core::quic::Codec,
    advertised: u8,
    loss: crate::video::RungLoss,
    detail: &str,
) -> SessionEvent {
    use crate::video::{last_rung_verdict, LastRungVerdict};
    CODEC_FALLBACKS.fetch_add(1, Ordering::Relaxed);
    let codec = negotiated.label();
    match last_rung_verdict(negotiated, advertised, loss) {
        LastRungVerdict::Retry { caps } => {
            tracing::warn!(
                codec,
                retry_caps = caps,
                detail,
                "video decode ran out of rungs — reconnecting without this codec"
            );
            SessionEvent::CodecFallback {
                // Derived from the verdict, never from the failed codec alone: the
                // retry then advertises exactly `caps`, so the wire and the rule
                // cannot disagree.
                exclude_codecs: advertised & !caps,
                retry_caps: caps,
                msg: pf_l10n::client::notice_codec_fallback(codec),
            }
        }
        // Nothing left to advertise: reconnecting would negotiate the same dead end.
        LastRungVerdict::Dead => {
            tracing::error!(codec, detail, "video decode ran out of rungs and of codecs");
            SessionEvent::Ended(Some(pf_l10n::client::ended_no_codec(codec)))
        }
    }
}

/// Dedicated audio thread: owns decoder, scratch, and the audio player, and blocks
/// on `next_audio` (the plane's single consumer). Decoded chunks are Vecs recycled
/// from the player's pool — steady state allocates nothing. A muted stream still
/// decodes and still queues, in silence: the device never closes, so a toggle costs
/// neither a click nor a resync. A format the host moves to mid-stream reopens decoder and
/// player at its first packet ([`play_audio`]). Best-effort: setup failure logs and the
/// session streams video-only. Exits on stop or a closed plane. A pad session that plays the
/// host's sound runs it too ([`crate::pad_session::HostSound`]).
pub(crate) fn spawn_audio(
    connector: Arc<NativeClient>,
    stop: Arc<AtomicBool>,
    name: Option<String>,
    lean: Arc<AtomicU32>,
) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("punktfunk-audio-rx".into())
        .spawn(move || {
            // Best-effort priority for the decode leg. Lateness is absorbed by the
            // ring, but a thread descheduled past ring depth is a drought. Refusal
            // leaves the thread as it was (`audio_rt`).
            crate::audio_rt::boost_and_log("punktfunk-audio-rx");
            let mut fmt = connector.audio_format();
            let mut first = None;
            let name = name.as_deref();
            while let Some(next) = play_audio(&connector, &stop, fmt, first.take(), name, &lean) {
                fmt = next
                    .new_format
                    .expect("a plane ends only on a marked packet");
                first = Some(next);
            }
            tracing::debug!("audio pull thread exited");
        })
        .map_err(|e| tracing::warn!(error = %e, "audio thread start failed — audio disabled"))
        .ok()
}

/// One audio format's decoder, player and pull loop, from the host-resolved `fmt`, never the
/// request. `first` is the packet that opened this format, played before anything is pulled.
/// `name` is the player's name in the mixer ([`SessionParams::audio_name`]); `lean` the
/// stereo lean ([`SessionHandle::lean`]).
/// `Some` = a packet in another format arrived: the next plane opens with it. `None` = the
/// session ended, or this format cannot play.
fn play_audio(
    connector: &NativeClient,
    stop: &AtomicBool,
    fmt: punktfunk_core::audio::plane::PlaneFormat,
    first: Option<punktfunk_core::client::AudioPacket>,
    name: Option<&str>,
    lean: &AtomicU32,
) -> Option<punktfunk_core::client::AudioPacket> {
    let mut first = first.map(|pkt| punktfunk_core::client::AudioPacket {
        new_format: None,
        ..pkt
    });
    // Opening the device from the request is the failure a clamping host would trigger.
    // A codec this client does not speak is refused out loud. `ServerHello`
    // takes `audio_codec` verbatim — folding an unknown id onto Opus would
    // Opus-decode a `0xD3` payload (noise) or wait forever for `0xC9` (silence).
    if !matches!(
        fmt.codec,
        punktfunk_core::quic::AUDIO_CODEC_OPUS | punktfunk_core::quic::AUDIO_CODEC_PCM
    ) {
        tracing::warn!(
            codec = fmt.codec,
            "the host resolved an audio plane this client cannot decode — streaming video-only"
        );
        return None;
    }
    // Depth is the unpack stride and anything but 16 unpacks as 24. Warn rather than refuse.
    if fmt.is_pcm() && !punktfunk_core::audio::pcm::depth_is_supported(fmt.bits) {
        tracing::warn!(
            bits = fmt.bits,
            "the host resolved a lossless depth this plane does not define — unpacking \
             as 24-bit, which will be wrong if it meant anything else"
        );
    }
    // An unknown Opus coupling is refused too: a wrong pairing plays the wrong speakers.
    let mut dec = punktfunk_core::audio::plane::PlaneDecoder::new(&fmt)
        .map_err(|e| tracing::warn!(error = %e, "audio decoder unavailable — streaming video-only"))
        .ok()?;
    let (channels, rate_hz, frame_us) = (fmt.channels, fmt.rate_hz, fmt.frame_us);
    tracing::info!(
        codec = if fmt.is_pcm() { "pcm" } else { "opus" },
        channels,
        rate_hz,
        bits = fmt.bits,
        frame_us,
        "negotiated audio format"
    );
    let playout = punktfunk_core::audio::AudioPlayout {
        tuning: audio::TUNING,
        format: fmt,
    };
    let player = audio::AudioPlayer::spawn(
        audio::PlaybackFormat {
            channels: channels as u32,
            rate_hz,
            frame_us,
        },
        playout.jitter(),
        name,
    )
    .map_err(|e| tracing::warn!(error = %e, "audio disabled"))
    .ok()?;
    // A/V sync. This thread holds the packet's host capture `pts_ns`, the ring
    // depth, and the video e2e figure. `PUNKTFUNK_NO_AV_SYNC` is the escape hatch.
    let av_sync_enabled = crate::env_on("PUNKTFUNK_NO_AV_SYNC") != Some(true);
    let sync_cell = player.sync_cell();
    // Device-callback counters. Logged from this thread, on wall clock — the
    // PipeWire callback runs on the graph's realtime loop and formats nothing.
    let vitals = player.vitals();
    let video_e2e = connector.video_e2e_shared();
    let av_offset_out = connector.audio_av_offset_shared();
    let buffer_ms_out = connector.audio_buffer_ms_shared();
    // Decode scratch: the largest frame the plane can carry. The decoder never grows it.
    let scratch = fmt.max_frame_samples();
    let ch = channels as usize;
    // Pull-loop tick, one protocol frame. Rounded up so a sub-millisecond rung can
    // never round to a zero-length timeout and spin.
    let frame_ms = (frame_us as u64).div_ceil(1000).max(1);
    let mut pcm = vec![0f32; scratch];
    // Every frame reaches the device through here. A muted stream queues silence of
    // the same length, so the ring keeps its cadence and unmute lands in step — the
    // frame still decoded, so there is no decoder state to rebuild.
    let queue = |player: &audio::AudioPlayer, pcm: &[f32]| {
        let mut buf = player.take_buffer();
        if connector.audio_muted() {
            buf.resize(pcm.len(), 0.0);
        } else {
            buf.extend_from_slice(pcm);
            lean_stereo(&mut buf, ch, f32::from_bits(lean.load(Ordering::Relaxed)));
        }
        player.push(buf);
    };
    let mut gaps = playout.gaps();
    // Last decoded frame per channel: the PLC unit, 0 until something decodes.
    let mut frame_samples = 0usize;
    let mut av = playout.sync();
    if !av_sync_enabled {
        tracing::info!("A/V sync disabled by PUNKTFUNK_NO_AV_SYNC");
    }
    // Drought concealment. A seq gap is concealed when a later packet
    // arrives; when the wire goes quiet nothing arrives to reveal it.
    let mut drought = playout.drought();
    let mut last_packet = std::time::Instant::now();
    // Playback vitals ~every 10 s on wall clock, plus a one-shot quantum
    // line the first time the callback has published one.
    let mut last_vitals = std::time::Instant::now();
    let mut quantum_logged = false;
    while !stop.load(Ordering::SeqCst) {
        if !quantum_logged && vitals.quantum_known() {
            quantum_logged = true;
            let v = vitals.snapshot();
            tracing::info!(
                requested_frames = v.requested_frames,
                capacity_frames = v.capacity_frames,
                write_frames = v.write_frames,
                // From the session's rate, not from 48: a 96 kHz quantum
                // divided by 48 reads as twice the latency it is.
                write_ms = v.write_frames / (rate_hz / 1000).max(1),
                rate_hz,
                "audio playback quantum"
            );
        }
        if last_vitals.elapsed() >= Duration::from_secs(10) {
            last_vitals = std::time::Instant::now();
            let v = vitals.snapshot();
            tracing::debug!(
                buffer_ms = v.buffer_ms,
                target_ms = v.target_ms,
                underruns = v.underruns,
                drift_sheds = v.sheds,
                // Sync-driven deepening, one duplicated crossfaded frame each.
                drift_inserts = v.inserts,
                callbacks = v.callbacks,
                // Concealment next to the underruns it prevented: a healthy
                // `underruns` bought with climbing `plc_ms` is a link in trouble.
                plc_ms = sync_cell.plc_ms(),
                "audio playback"
            );
        }
        // Wait at most one frame while there is a stream to protect. Before
        // anything has decoded, a session whose host never sends audio keeps
        // the long timeout rather than waking 200 times a second to do nothing.
        let wait_ms = if frame_samples > 0 { frame_ms } else { 100 };
        let pulled = match first.take() {
            Some(pkt) => Ok(pkt),
            None => connector.next_audio(Duration::from_millis(wait_ms)),
        };
        match pulled {
            // The host moved the format: this plane ends and the next opens with it.
            Ok(pkt) if pkt.new_format.is_some() => return Some(pkt),
            Ok(pkt) => {
                // Place this frame against the picture before it is queued:
                // `buffered_ahead` is everything that must still play first.
                let depth = sync_cell.depth();
                // Published even with sync off — ring depth is what makes a
                // "too much latency" report triageable.
                buffer_ms_out.store(fmt.samples_ms(depth), Ordering::Relaxed);
                if av_sync_enabled {
                    let ve2e = video_e2e.load(Ordering::Relaxed);
                    let o = punktfunk_core::audio::AvSyncObservation {
                        pts_ns: pkt.pts_ns,
                        now_local_ns: punktfunk_core::client::now_realtime_ns(),
                        clock_offset_ns: connector.clock_offset_now_ns(),
                        buffered_ahead: depth,
                        output_latency_ns: sync_cell.output_latency_ns(),
                        // 0 = nothing on the glass yet; no reference, no correction.
                        video_e2e_ns: (ve2e > 0).then_some(ve2e),
                    };
                    av.observe(o);
                    sync_cell.set_target(av.desired_depth(depth));
                    av_offset_out.store(av.offset_ms() as i64, Ordering::Relaxed);
                }
                last_packet = std::time::Instant::now();
                // Anything the drought path already covered is audio the stream
                // now has; concealing it again would insert samples it never
                // carried and push everything after them later.
                let already = drought.packet();
                // Conceal a seq gap before decoding the arrival. Opus interpolates
                // from decoder state; PCM repeats-and-fades — lossless has nothing
                // to interpolate from. Gap arithmetic is codec-independent.
                for _ in 0..gaps.missing_before(pkt.seq).saturating_sub(already) {
                    match dec.conceal(frame_samples, &mut pcm) {
                        Ok(n) if n > 0 => queue(&player, &pcm[..n * ch]),
                        _ => break,
                    }
                }
                match dec.decode(&pkt.data, &mut pcm) {
                    // Empty payload: the last frame stays the concealment unit.
                    Ok(0) => {}
                    Ok(n) => {
                        frame_samples = n;
                        queue(&player, &pcm[..n * ch]);
                    }
                    // Opus: corrupt packet. PCM: not a whole number of samples
                    // at the negotiated depth. Either way the frame is lost.
                    Err(e) => tracing::debug!(
                        error = %e,
                        bytes = pkt.data.len(),
                        "audio decode failed"
                    ),
                }
            }
            Err(PunktfunkError::NoFrame) => {
                // Nothing on the wire. If the ring is draining, conceal at one
                // frame per tick — this arm fires every frame time, the rate
                // the callback drains at. `frame_samples` is 0 until first decode.
                let depth_ms = fmt.samples_ms(sync_cell.depth());
                if frame_samples > 0 && drought.conceal(last_packet.elapsed(), depth_ms) {
                    if let Ok(n @ 1..) = dec.conceal(frame_samples, &mut pcm) {
                        queue(&player, &pcm[..n * ch]);
                    }
                    sync_cell.publish_plc_ms(drought.total_ms());
                }
            }
            Err(_) => return None,
        }
    }
    None
}

/// `PUNKTFUNK_DEBUG_RECONFIGURE`: `WxH@HZ:SECS` → request that mode SECS seconds in.
fn parse_debug_reconfigure(s: &str) -> Option<(Mode, Duration)> {
    let (mode_s, secs_s) = s.split_once(':')?;
    let (res, hz) = mode_s.split_once('@')?;
    let (w, h) = res.split_once('x')?;
    let mode = Mode {
        width: w.trim().parse().ok()?,
        height: h.trim().parse().ok()?,
        refresh_hz: hz.trim().parse().ok()?,
        refresh_mhz: 0,
    };
    Some((mode, Duration::from_secs(secs_s.trim().parse().ok()?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_chroma_offer_names_pyrowave_only_when_needed() {
        use punktfunk_core::quic::{
            CLIENT_CAP_CURSOR, CLIENT_CAP_PYROWAVE_ONLY_444, VIDEO_CAP_444, VIDEO_CAP_HDR,
        };
        for (hevc, pyro, expected_video, expected_client) in [
            (false, false, 0, 0),
            (true, false, VIDEO_CAP_444, 0),
            (true, true, VIDEO_CAP_444, 0),
            (false, true, VIDEO_CAP_444, CLIENT_CAP_PYROWAVE_ONLY_444),
        ] {
            let video = VIDEO_CAP_HDR | if hevc { VIDEO_CAP_444 } else { 0 };
            assert_eq!(
                chroma_offer(video, CLIENT_CAP_CURSOR, pyro),
                (
                    VIDEO_CAP_HDR | expected_video,
                    CLIENT_CAP_CURSOR | expected_client,
                )
            );
        }
    }

    fn hdr_facts(wish: bool, asks: bool, answer: Option<bool>, now: Instant) -> HdrFacts {
        HdrFacts {
            wish,
            asks,
            answer,
            now,
        }
    }

    /// A host without HDR asks, or a stream whose connect had no HDR to take back, gets a
    /// restart in the HDR wished for.
    #[test]
    fn an_older_host_gets_a_restart() {
        let now = Instant::now();
        for (runs, wish) in [(true, false), (false, true)] {
            let (state, mv) = hdr_step(HdrAsk::Settled(runs), &hdr_facts(wish, false, None, now));
            assert_eq!(state, HdrAsk::Settled(runs));
            assert_eq!(mv, HdrMove::Restart(wish), "runs {runs}");
        }
    }

    /// A host that takes asks is asked once. A yes settles the stream in the HDR asked, a no or
    /// no answer within the wait restarts it, and a wish the stream runs moves nothing.
    #[test]
    fn the_hdr_wish_asks_a_host_that_takes_asks() {
        let at = Instant::now();
        let wait = at + CODEC_ASK_WAIT - Duration::from_millis(1);
        let late = at + CODEC_ASK_WAIT;
        let asked = HdrAsk::Asked { hdr: false, at };
        let rows = [
            (
                "the wish runs",
                HdrAsk::Settled(true),
                hdr_facts(true, true, None, at),
                (HdrAsk::Settled(true), HdrMove::Wait),
            ),
            (
                "SDR wished: asked",
                HdrAsk::Settled(true),
                hdr_facts(false, true, None, at),
                (asked, HdrMove::Ask(false)),
            ),
            (
                "HDR wished back: asked",
                HdrAsk::Settled(false),
                hdr_facts(true, true, None, at),
                (HdrAsk::Asked { hdr: true, at }, HdrMove::Ask(true)),
            ),
            (
                "no answer yet",
                asked,
                hdr_facts(false, true, None, wait),
                (asked, HdrMove::Wait),
            ),
            (
                "the wish moved while asked: the answer first",
                asked,
                hdr_facts(true, true, None, wait),
                (asked, HdrMove::Wait),
            ),
            (
                "taken",
                asked,
                hdr_facts(false, true, Some(true), wait),
                (HdrAsk::Settled(false), HdrMove::Wait),
            ),
            (
                "refused",
                asked,
                hdr_facts(false, true, Some(false), wait),
                (asked, HdrMove::Restart(false)),
            ),
            (
                "no answer within the wait",
                asked,
                hdr_facts(false, true, None, late),
                (asked, HdrMove::Restart(false)),
            ),
        ];
        for (name, state, facts, want) in rows {
            assert_eq!(hdr_step(state, &facts), want, "{name}");
        }
    }

    /// Every spelling the env-var doc promises has to land on the right side of
    /// `CLIENT_CAP_AUDIO_HIRES`.
    #[test]
    fn the_hires_opt_in_parses_the_spellings_it_documents() {
        use punktfunk_core::audio::pcm::{BITS_16, BITS_24};
        for off in ["", "0", "off", "false", "no", "  Off  "] {
            assert_eq!(parse_audio_format(off), AudioRequest::Legacy, "{off:?}");
        }
        // On → the flagship rung. 24-bit, because 16-bit PCM spends 1.5 Mbps to
        // sound like transparent Opus.
        for on in ["1", "on", "true", "YES"] {
            assert_eq!(
                parse_audio_format(on),
                AudioRequest::Hires(96_000, BITS_24),
                "{on:?}"
            );
        }
        assert_eq!(
            parse_audio_format("96000"),
            AudioRequest::Hires(96_000, BITS_24)
        );
        assert_eq!(
            parse_audio_format("48000/24"),
            AudioRequest::Hires(48_000, BITS_24)
        );
        assert_eq!(
            parse_audio_format("96000/16"),
            AudioRequest::Hires(96_000, BITS_16)
        );
        // 48 kHz/16-bit is a request, not "off" — cheapest lossless rung. Connect
        // turns this into explicit `48000`/`16` and `Legacy` into unspecified `0`/`0`.
        assert_eq!(
            parse_audio_format("48000/16"),
            AudioRequest::Hires(48_000, BITS_16)
        );
        assert_ne!(parse_audio_format("48000/16"), AudioRequest::Legacy);
        // The 44.1 kHz family is on the plane too.
        assert_eq!(
            parse_audio_format("44100"),
            AudioRequest::Hires(44_100, BITS_24)
        );
        assert_eq!(
            parse_audio_format("176400/16"),
            AudioRequest::Hires(176_400, BITS_16)
        );
        // "Not asking" must never reach the wire as a format, or every ordinary
        // session would advertise hi-res.
        assert_eq!(AUDIO_FORMAT_UNSPECIFIED, (0, 0));
    }

    /// Refuse rungs the plane cannot carry here, where the user can be told.
    #[test]
    fn the_hires_opt_in_refuses_what_the_plane_cannot_carry() {
        for bad in [
            "22050",
            "192000/24",
            "48000/32",
            "96000/8",
            "96000/",
            "/24",
            "96 kHz",
            "yes please",
            "-96000/24",
        ] {
            assert_eq!(
                parse_audio_format(bad),
                AudioRequest::Unsupported,
                "{bad:?} should not parse"
            );
        }
    }

    /// Stored values and the pair each asks for. Spellings are shared with Apple
    /// `AudioFormatChoice` and Android `AUDIO_FORMAT_*`, so a typo here is ignored
    /// on this client while the preset keeps working on the others.
    #[test]
    fn the_audio_format_setting_speaks_the_cross_client_spellings() {
        use punktfunk_core::audio::pcm::BITS_24;
        assert_eq!(
            AUDIO_FORMATS.iter().map(|(v, _)| *v).collect::<Vec<_>>(),
            [
                "opus",
                "lossless441",
                "lossless48",
                "lossless882",
                "lossless96",
                "lossless1764"
            ]
        );

        assert_eq!(audio_format_wire(AUDIO_FORMAT_OPUS), None);
        // Every lossless row is 24-bit: 16-bit PCM would spend 1.5 Mbps to sound
        // like the 256 kbps Opus it replaces, which is why no row offers it.
        for (setting, rate_hz) in [
            ("lossless441", 44_100),
            ("lossless48", 48_000),
            ("lossless882", 88_200),
            ("lossless96", 96_000),
            ("lossless1764", 176_400),
        ] {
            assert_eq!(audio_format_wire(setting), Some((rate_hz, BITS_24)));
        }
        // A newer client's row, and a corrupted store: Opus, never a refused connect.
        assert_eq!(audio_format_wire("lossless192"), None);
        assert_eq!(audio_format_wire(""), None);
    }

    /// `PUNKTFUNK_AUDIO_HIRES` overrides the setting in both directions. Unset leaves
    /// the setting alone. A typo is ignored rather than read as "off" — that would
    /// silently defeat a UI choice.
    #[test]
    fn the_env_override_beats_the_setting_in_both_directions() {
        use punktfunk_core::audio::pcm::{BITS_16, BITS_24};

        assert_eq!(resolve_audio_format(None, AUDIO_FORMAT_OPUS), None);
        assert_eq!(
            resolve_audio_format(None, AUDIO_FORMAT_LOSSLESS_96),
            Some((96_000, BITS_24))
        );

        // Set: it wins, including turning a lossless setting off.
        assert_eq!(
            resolve_audio_format(Some("1"), AUDIO_FORMAT_OPUS),
            Some((96_000, BITS_24))
        );
        assert_eq!(
            resolve_audio_format(Some("48000/16"), AUDIO_FORMAT_LOSSLESS_96),
            Some((48_000, BITS_16)),
            "the env rung the menu does not offer is still reachable"
        );
        for off in ["0", "off", "false"] {
            assert_eq!(
                resolve_audio_format(Some(off), AUDIO_FORMAT_LOSSLESS_96),
                None,
                "{off:?} must force Opus over a lossless setting"
            );
        }

        assert_eq!(
            resolve_audio_format(Some("96 kHz"), AUDIO_FORMAT_LOSSLESS_48),
            Some((48_000, BITS_24))
        );
        assert_eq!(
            resolve_audio_format(Some("192000"), AUDIO_FORMAT_OPUS),
            None
        );
    }

    #[test]
    fn debug_reconfigure_parses_the_documented_shape() {
        let (mode, delay) = parse_debug_reconfigure("1280x720@60:5").unwrap();
        assert_eq!((mode.width, mode.height, mode.refresh_hz), (1280, 720, 60));
        assert_eq!(delay, Duration::from_secs(5));
    }

    #[test]
    fn debug_reconfigure_rejects_garbage() {
        for bad in [
            "",
            "1280x720",
            "1280x720@60",
            "x@:",
            "ax b@c:d",
            "1280x720@60:x",
        ] {
            assert!(parse_debug_reconfigure(bad).is_none(), "{bad:?} parsed");
        }
    }

    /// Mute is inert until the pump reports a live uplink.
    #[test]
    fn mic_mute_is_a_no_op_without_an_uplink() {
        let mic = MicControl::default();
        assert!(!mic.live());
        assert_eq!(mic.toggle(), None, "no uplink, nothing to toggle");
        assert!(!mic.muted(), "and nothing to show");

        mic.set_live(true);
        assert_eq!(mic.toggle(), Some(true));
        assert!(mic.muted());
        // Capture side reads the same flag the toggle writes.
        assert!(mic.flag().load(Ordering::Relaxed));
        assert_eq!(mic.toggle(), Some(false));
        assert!(!mic.muted());

        // A mute that outlives its uplink stops being shown (session end clears `live`).
        assert_eq!(mic.toggle(), Some(true));
        mic.set_live(false);
        assert!(!mic.muted());
        assert_eq!(mic.toggle(), None);
    }

    /// A session starts from the player's saved mute before its uplink runs; the uplink reads it.
    #[test]
    fn a_saved_mute_waits_for_the_uplink() {
        let mic = MicControl::default();
        mic.set_muted(true);
        assert!(!mic.muted(), "nothing live, nothing to show");
        assert!(
            mic.flag().load(Ordering::Relaxed),
            "but the uplink will read it"
        );
        mic.set_live(true);
        assert!(mic.muted());
        assert_eq!(mic.toggle(), Some(false), "the player can still unmute");
    }

    fn mode_1080p() -> Mode {
        Mode {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            refresh_mhz: 0,
        }
    }

    /// The pin notice names the pin in Mbit/s and goes out once per session.
    #[test]
    fn the_pin_notice_is_said_once() {
        let mut w = WindowNotices::default();
        assert!(w.tick(0, 60, 0, mode_1080p(), None, 0).is_empty());
        let said = w.tick(0, 120, 50_000, mode_1080p(), None, 0);
        assert_eq!(said.len(), 1);
        assert!(said[0].contains("50 Mbit/s"), "{}", said[0]);
        assert!(w.tick(0, 180, 50_000, mode_1080p(), None, 0).is_empty());
    }

    /// Five windows in a row with a tenth of the stream skipped is the device, not a
    /// hitch. A clean window restarts the run; the notice goes out once.
    #[test]
    fn five_overrun_windows_in_a_row_name_the_resolution_once() {
        let mut w = WindowNotices::default();
        let (mut behind, mut decoded) = (0u64, 0u64);
        let mut close = |w: &mut WindowNotices, skipped: u64| {
            behind += skipped;
            decoded += 10 - skipped;
            w.tick(behind, decoded, 0, mode_1080p(), None, 0)
        };
        for skipped in [1, 1, 1, 1, 0, 1, 1, 1, 1] {
            assert!(close(&mut w, skipped).is_empty());
        }
        let said = close(&mut w, 1);
        assert_eq!(said.len(), 1, "the fifth overrun window in a row");
        assert!(said[0].contains("1920×1080"), "{}", said[0]);
        for _ in 0..10 {
            assert!(close(&mut w, 5).is_empty(), "said once per session");
        }
    }

    /// Each Wi-Fi scan that stalled the stream is named once, however long it runs.
    #[test]
    fn a_wifi_scan_that_stalled_the_stream_is_named_once() {
        let mut w = WindowNotices::default();
        let close = |w: &mut WindowNotices, scan: u32| w.tick(0, 90, 0, mode_1080p(), None, scan);
        assert!(close(&mut w, 0).is_empty());
        let said = close(&mut w, 1);
        assert_eq!(said, [pf_l10n::client::notice_wifi_scan().to_string()]);
        assert!(said[0].contains("Wi-Fi is scanning"), "{}", said[0]);
        assert!(close(&mut w, 1).is_empty());
        assert!(close(&mut w, 0).is_empty(), "the scans were stopped");
        assert_eq!(close(&mut w, 2).len(), 1, "the next scan is its own notice");
    }

    /// A session on another device's screen says so in its first window, once.
    #[test]
    fn a_shared_screen_is_said_once_at_start() {
        let mut w = WindowNotices {
            start_unsaid: start_line(true, None, None),
            ..Default::default()
        };
        assert_eq!(
            w.tick(0, 60, 0, mode_1080p(), None, 0),
            ["You're sharing this screen. Its size was set by the first device to connect."]
        );
        assert!(w.tick(0, 120, 0, mode_1080p(), None, 0).is_empty());
    }

    /// The preset's `host_screen` is the dial's wish; a spelling the wire can't carry is none.
    #[test]
    fn the_host_screen_setting_is_the_dials_wish() {
        use punktfunk_core::quic::v2::hello::ScreenWish;
        let params = |host_screen: &str| {
            let settings = crate::trust::Settings {
                host_screen: host_screen.into(),
                ..Default::default()
            };
            let dial = Dial {
                host: "10.0.0.9".into(),
                port: 9777,
                pin: [9; 32],
                advert_pq: None,
                launch: None,
                profile: None,
                connect_timeout: Duration::from_secs(5),
            };
            let probes = Probes {
                mode: mode_1080p(),
                vulkan: None,
                display_hdr: None,
                hdr_enabled: false,
                identity: ("cert".into(), "key".into()),
                gamepad: GamepadPref::Auto,
                force_software: Arc::default(),
                stats_verbosity: crate::trust::StatsVerbosity::Off,
                hevc_444_hardware: false,
            };
            SessionParams::from_plan(&settings, false, None, None, None, dial, probes).screen_wish
        };
        assert_eq!(params("second"), Some(ScreenWish::Second));
        assert_eq!(
            params("monitor:HDMI-A-1"),
            Some(ScreenWish::Monitor("HDMI-A-1".into()))
        );
        assert_eq!(params(""), None);
        assert_eq!(params("tablet"), None);
    }

    /// A stop raised before the dial ends the session as ended, without a connection
    /// attempt that would come back as a timeout.
    #[test]
    fn a_stop_before_the_dial_ends_without_dialing() {
        let dial = Dial {
            host: "127.0.0.1".into(),
            port: 9,
            pin: [9; 32],
            advert_pq: None,
            launch: None,
            profile: None,
            connect_timeout: Duration::from_secs(5),
        };
        let probes = Probes {
            mode: mode_1080p(),
            vulkan: None,
            display_hdr: None,
            hdr_enabled: false,
            identity: ("cert".into(), "key".into()),
            gamepad: GamepadPref::Auto,
            force_software: Arc::default(),
            stats_verbosity: crate::trust::StatsVerbosity::Off,
            hevc_444_hardware: false,
        };
        let params = SessionParams::from_plan(
            &crate::trust::Settings::default(),
            false,
            None,
            None,
            None,
            dial,
            probes,
        );
        let (ev_tx, ev_rx) = async_channel::unbounded();
        let (frame_tx, _frames) = async_channel::bounded(2);
        let stop = Arc::new(AtomicBool::new(true));
        let hdr = Arc::new(AtomicBool::new(true));
        let here = Arc::new(AtomicBool::new(true));
        pump(
            params,
            ev_tx,
            frame_tx,
            stop,
            MicControl::default(),
            hdr,
            here,
            Arc::new(AtomicU32::new(0)),
        );
        assert!(matches!(ev_rx.try_recv(), Ok(SessionEvent::Ended(None))));
        assert!(
            ev_rx.try_recv().is_err(),
            "and nothing after the one terminal event"
        );
    }

    /// Each launch verdict is said once; one that needs no words says nothing.
    #[test]
    fn each_launch_verdict_is_said_once() {
        use punktfunk_core::quic::{LaunchOutcome, LaunchOutcomeKind};
        let mut w = WindowNotices::default();
        let spawned = LaunchOutcome::new(LaunchOutcomeKind::Spawned, "Started.");
        assert!(w.tick(0, 0, 0, mode_1080p(), Some(spawned), 0).is_empty());
        let failed = LaunchOutcome::new(LaunchOutcomeKind::Failed, "The game closed at once.");
        assert_eq!(
            w.tick(0, 0, 0, mode_1080p(), Some(failed.clone()), 0),
            ["The game closed at once."]
        );
        assert!(w.tick(0, 0, 0, mode_1080p(), Some(failed), 0).is_empty());
        let refused = LaunchOutcome::new(LaunchOutcomeKind::Refused, "Nothing to run.");
        assert_eq!(
            w.tick(0, 0, 0, mode_1080p(), Some(refused), 0),
            ["Nothing to run."]
        );
    }

    /// HEVC reconnect as the terminal event both refusal sites produce. Pins that
    /// the retry never re-offers the failed codec, the message is user-facing, and
    /// the counter moves once per occurrence.
    ///
    /// `CODEC_FALLBACKS` is process-global, so tests that bump it take this lock.
    static FALLBACK_COUNTER: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn an_exhausted_codec_produces_a_retry_event_and_moves_the_counter() {
        use crate::video::RungLoss;
        use punktfunk_core::quic::{Codec, CODEC_AV1, CODEC_H264, CODEC_HEVC};
        let _guard = FALLBACK_COUNTER.lock().unwrap_or_else(|e| e.into_inner());
        let before = codec_fallbacks();

        let ev = codec_fallback_event(
            Codec::H265,
            CODEC_H264 | CODEC_HEVC,
            RungLoss::Codec,
            "no software HEVC",
        );
        match ev {
            SessionEvent::CodecFallback {
                exclude_codecs,
                retry_caps,
                ref msg,
            } => {
                assert_eq!(exclude_codecs, CODEC_HEVC, "the retry must drop HEVC");
                assert_eq!(retry_caps, CODEC_H264);
                // Toast for a person: names the codec and says what happens next.
                assert!(msg.contains("HEVC"), "{msg}");
                assert!(msg.contains("Reconnecting"), "{msg}");
            }
            _ => panic!("expected a CodecFallback"),
        }
        assert_eq!(codec_fallbacks(), before + 1, "counted exactly once");

        match codec_fallback_event(
            Codec::H265,
            CODEC_H264 | CODEC_HEVC | CODEC_AV1,
            RungLoss::Codec,
            "x",
        ) {
            SessionEvent::CodecFallback { retry_caps, .. } => {
                assert_eq!(retry_caps, CODEC_H264 | CODEC_AV1);
            }
            _ => panic!("expected a CodecFallback"),
        }

        // Nothing left to offer: end honestly instead of a reconnect loop. Still
        // counted — the failure happened.
        let before = codec_fallbacks();
        match codec_fallback_event(Codec::H265, CODEC_HEVC, RungLoss::Codec, "x") {
            SessionEvent::Ended(Some(msg)) => {
                assert!(msg.contains("HEVC"), "{msg}");
                assert!(msg.contains("no other codec"), "{msg}");
            }
            _ => panic!("expected a plain Ended"),
        }
        assert_eq!(codec_fallbacks(), before + 1);
    }

    /// `exclude_codecs` and `retry_caps` describe the same retry. The wire follows
    /// `exclude_codecs`, so a mismatch means the tested rule is not the shipped one.
    /// Re-intersecting `advertised & !exclude` must land on `retry_caps`.
    #[test]
    fn the_retrys_exclusion_resolves_to_exactly_its_advertised_caps() {
        use crate::video::RungLoss;
        use punktfunk_core::quic::{Codec, CODEC_AV1, CODEC_H264, CODEC_HEVC};
        let _guard = FALLBACK_COUNTER.lock().unwrap_or_else(|e| e.into_inner());
        for advertised in 0u8..16 {
            for &negotiated in Codec::ALL {
                for loss in [RungLoss::Codec, RungLoss::Shape] {
                    let SessionEvent::CodecFallback {
                        exclude_codecs,
                        retry_caps,
                        ..
                    } = codec_fallback_event(negotiated, advertised, loss, "x")
                    else {
                        continue; // Dead — nothing is advertised at all
                    };
                    assert_eq!(
                        advertised & !exclude_codecs,
                        retry_caps,
                        "advertised {advertised:#x} negotiated {negotiated:?} {loss:?}"
                    );
                    assert_eq!(
                        retry_caps & negotiated.bit(),
                        0,
                        "the failed codec came back"
                    );
                }
            }
        }
        // Excluding twice is idempotent — a second fallback ORs into the existing value.
        let full = CODEC_H264 | CODEC_HEVC | CODEC_AV1;
        assert_eq!((full & !CODEC_HEVC) & !CODEC_HEVC, CODEC_H264 | CODEC_AV1);
    }

    /// Only a last-rung refusal ends the session with a retry; any other decode error
    /// leaves the counter alone.
    #[test]
    fn only_a_last_rung_refusal_is_exhausted() {
        use crate::video::NoSoftwareRung;
        use punktfunk_core::quic::{Codec, CODEC_H264, CODEC_HEVC};
        let _guard = FALLBACK_COUNTER.lock().unwrap_or_else(|e| e.into_inner());
        let advertised = CODEC_H264 | CODEC_HEVC;
        let before = codec_fallbacks();
        let survivable = anyhow::anyhow!("decode error");
        assert!(exhausted(&survivable, Codec::H265, advertised).is_none());
        assert_eq!(codec_fallbacks(), before);

        let last_rung = anyhow::Error::from(NoSoftwareRung {
            codec: Codec::H265,
            shape: None,
        });
        assert!(matches!(
            exhausted(&last_rung, Codec::H265, advertised),
            Some(SessionEvent::CodecFallback {
                retry_caps: CODEC_H264,
                ..
            })
        ));
        assert_eq!(codec_fallbacks(), before + 1);
    }

    /// A decoder that can't start for any other reason ends the session in the player's
    /// words: the codec, never the cause.
    #[test]
    fn a_decoder_that_cannot_start_ends_with_a_plain_message() {
        use punktfunk_core::quic::{Codec, CODEC_H264, CODEC_HEVC};
        let e = anyhow::anyhow!("openh264 init");
        match decode_end(&e, Codec::H264, CODEC_H264 | CODEC_HEVC) {
            SessionEvent::Ended(Some(msg)) => {
                assert!(msg.contains("H.264"), "{msg}");
                assert!(!msg.contains("openh264"), "{msg}");
            }
            _ => panic!("expected a plain Ended"),
        }
    }
}
