//! App settings: the persisted [`Settings`] model, its typed views, and the preset
//! resolver every front-end and the session go through. `trust` re-exports `Settings`, the
//! touch, mouse, presentation and overlay enums, and the resolvers.

use crate::presets::{PresetsFile, Resolution, StreamPreset};
use crate::trust::{
    config_dir, load_json_or_default, read_json, write_atomic, KnownHosts, StoreLock,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Overlay tier and corner. Live in the core so every client formats with the same enums.
pub use punktfunk_core::hud::{HudCorner, StatsVerbosity};

/// An option's label in a `(stored value, label)` table, read when the menu is drawn.
pub type Label = fn() -> &'static str;

/// How a touchscreen drives the host (Android `TouchMode`, Apple `TouchInputMode`).
/// Stored stringly in [`Settings::touch_mode`]; parsed with [`TouchMode::from_name`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TouchMode {
    /// Relative cursor (touchpad): stays put on down, moves by delta, tap to click.
    /// Default — a cursor works on a screen the host is not sized for.
    Trackpad,
    /// Direct pointing: the cursor jumps to the finger and follows it (absolute).
    Pointer,
    /// Multi-touch passthrough: each finger is a host contact, no gesture interpretation.
    Touch,
    /// Fingers reach the host as nothing. Client gestures (ring twist, stats tap) still
    /// run, so a miss beside the on-screen pad cannot move the cursor.
    Off,
}

impl TouchMode {
    pub const ALL: [TouchMode; 4] = [
        TouchMode::Trackpad,
        TouchMode::Pointer,
        TouchMode::Touch,
        TouchMode::Off,
    ];

    /// Persisted name; unknown / unset → `Trackpad`.
    pub fn from_name(s: &str) -> TouchMode {
        match s {
            "pointer" => TouchMode::Pointer,
            "touch" => TouchMode::Touch,
            "off" => TouchMode::Off,
            _ => TouchMode::Trackpad,
        }
    }

    pub fn as_name(self) -> &'static str {
        match self {
            TouchMode::Trackpad => "trackpad",
            TouchMode::Pointer => "pointer",
            TouchMode::Touch => "touch",
            TouchMode::Off => "off",
        }
    }

    pub fn label(self) -> &'static str {
        use pf_l10n::client as m;
        match self {
            TouchMode::Trackpad => m::player_touch_mode_trackpad(),
            TouchMode::Pointer => m::player_touch_mode_pointer(),
            TouchMode::Touch => m::player_touch_mode_touch(),
            TouchMode::Off => m::player_touch_mode_off(),
        }
    }
}

/// Where the stream's sound plays: catalogue `audio_output`, stored stringly in
/// `Settings::audio_output` and read through [`Settings::audio_output()`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AudioOutput {
    /// This device alone. The host parks its playback on a silent endpoint.
    Client,
    /// This device and the host's own speakers or headphones.
    Both,
    /// The host's own speakers or headphones. This device starts the stream muted.
    Host,
}

impl AudioOutput {
    pub const ALL: [AudioOutput; 3] = [AudioOutput::Client, AudioOutput::Both, AudioOutput::Host];

    pub fn from_name(s: &str) -> Option<AudioOutput> {
        AudioOutput::ALL.into_iter().find(|o| o.as_name() == s)
    }

    pub fn as_name(self) -> &'static str {
        match self {
            AudioOutput::Client => "client",
            AudioOutput::Both => "both",
            AudioOutput::Host => "host",
        }
    }

    pub fn label(self) -> &'static str {
        use pf_l10n::client as m;
        match self {
            AudioOutput::Client => m::player_audio_output_client(),
            AudioOutput::Both => m::player_audio_output_both(),
            AudioOutput::Host => m::player_audio_output_host(),
        }
    }

    /// The host keeps its own devices playing: `CLIENT_CAP_KEEP_HOST_AUDIO`.
    pub fn host_plays(self) -> bool {
        self != AudioOutput::Client
    }

    /// What the `keep_host_audio` switch this choice replaced meant: on was both.
    pub fn from_keep_host_audio(on: bool) -> AudioOutput {
        if on {
            AudioOutput::Both
        } else {
            AudioOutput::Client
        }
    }
}

/// How a physical mouse drives the host (design/remote-desktop-sweep.md). Stored
/// stringly in [`Settings::mouse_mode`]; parsed with [`MouseMode::from_name`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseMode {
    /// Pointer lock (relative deltas, hidden cursor). Default: the only cursor is the host's.
    Capture,
    /// Uncaptured absolute pointer through the letterbox. While the host is in Game Mode the
    /// mouse stays captured all the same.
    Desktop,
}

impl MouseMode {
    pub const ALL: [MouseMode; 2] = [MouseMode::Capture, MouseMode::Desktop];

    /// Persisted name; unknown / unset → `Capture`.
    pub fn from_name(s: &str) -> MouseMode {
        match s {
            "desktop" => MouseMode::Desktop,
            _ => MouseMode::Capture,
        }
    }

    pub fn as_name(self) -> &'static str {
        match self {
            MouseMode::Capture => "capture",
            MouseMode::Desktop => "desktop",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            MouseMode::Capture => pf_l10n::client::player_mouse_mode_capture(),
            MouseMode::Desktop => pf_l10n::client::player_mouse_mode_desktop(),
        }
    }
}

/// Presentation intent (design/desktop-presentation-rebuild.md). Stored as
/// [`Settings::present_priority`] + [`Settings::smooth_buffer`]; resolved with
/// [`PresentPriority::resolve`]: anything but `"smooth"` is latency; a buffer
/// outside 1..=3 (including 0 = Automatic) becomes 2.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PresentPriority {
    /// Present the moment the display can take it. Default.
    Latency,
    /// Buffer 1–3 frames of jitter, at that many frames of added display latency.
    Smooth { buffer: u8 },
}

impl PresentPriority {
    /// Shared resolution rule — pure, so every embedder agrees on a foreign preset.
    pub fn resolve(name: &str, buffer: u8) -> PresentPriority {
        if name == "smooth" {
            PresentPriority::Smooth {
                buffer: if (1..=3).contains(&buffer) { buffer } else { 2 },
            }
        } else {
            PresentPriority::Latency
        }
    }

    /// Frames the smoothing store holds; `0` = newest-wins (the latency intent).
    pub fn fifo_capacity(self) -> u8 {
        match self {
            PresentPriority::Latency => 0,
            PresentPriority::Smooth { buffer } => buffer,
        }
    }
}

/// What a client's stream fills. [`Settings::stream_mode`] reads the player's size and rate by it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StreamSurface {
    /// A window on a desktop, fullscreen or not. Each axis of the size can be native alone, and
    /// a native rate under 30 Hz reads 30.
    Window,
    /// The device's whole output, as on a console. The size is the output's or the one picked,
    /// and a native rate is the output's own, 24 Hz included.
    Output,
}

/// App settings, persisted as JSON. Stringly-typed prefs so the file stays readable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Stream mode; `0` = native size/refresh of the window's monitor, resolved at connect.
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    /// Requested encoder bitrate (kbps); 0 = host default.
    pub bitrate_kbps: u32,
    /// PyroWave quality, bits per pixel in `[BPP_FLOOR, BPP_MAX]`
    /// ([`punktfunk_core::pyrowave`]). The most a PyroWave session sends; Automatic adapts
    /// under it.
    #[serde(default = "default_pyrowave_bpp")]
    pub pyrowave_bpp: f64,
    /// Host render/encode at `mode × render_scale`; presenter downscales. `> 1`
    /// supersamples; `< 1` under-renders; `1.0` = native. Clamped even, codec max.
    pub render_scale: f64,
    /// How a frame whose aspect differs from the window fills it: `"fit"` (default, bars),
    /// `"crop"` or `"stretch"`. Parsed with `punktfunk_core::video_fit::VideoFit::from_name`;
    /// unknown reads as fit.
    #[serde(default = "default_video_fit")]
    pub video_fit: String,
    /// `"this"` (default): the stream shows on the window's monitor. `"all"`: one host screen
    /// on each of this computer's monitors, asked for again as monitors come and go.
    #[serde(default = "default_screens")]
    pub screens: String,
    /// A preset's [`SettingsOverlay::host_screen`](crate::presets::SettingsOverlay::host_screen),
    /// asked of the host as the Hello's screen wish. Empty, as no settings row writes it, is
    /// the pick on the host's card.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host_screen: String,
    pub gamepad: String,
    /// Forward this device's controllers. Default on.
    ///
    /// Off: the client never opens the pad (SDL HIDAPI takes hidraw). Needed when a
    /// USB passthrough or a pad plugged into the host already owns it — otherwise the
    /// host sees two controllers. See [`crate::gamepad::GamepadService::set_forwarding`].
    #[serde(default = "default_true")]
    pub gamepad_forwarding: bool,
    /// Guide / QAM while streaming: `"auto"` (default), `"forward"`, or `"local"`.
    /// Auto forwards everywhere except Gaming Mode, where the local Steam UI also
    /// reacts — forwarding there opens both overlays. Resolved in
    /// [`Settings::system_buttons_forward`].
    #[serde(default = "default_auto")]
    pub system_buttons: String,
    /// Legacy `"auto"` / `"on"` / `"off"`: only decides whether the default shortcuts
    /// ([`crate::shortcuts::defaults`]) carry Hold Select → Guide. Nothing else reads it.
    #[serde(default = "default_auto")]
    pub guide_gesture: String,
    /// Host compositor backend to request (advisory; the host falls back if unavailable).
    pub compositor: String,
    /// [`TouchMode`] name: `"trackpad"` (default), `"pointer"`, `"touch"`, or `"off"`.
    /// `default` so older stores load as trackpad.
    #[serde(default = "default_touch_mode")]
    pub touch_mode: String,
    /// [`MouseMode`] name: `"capture"` (default) or `"desktop"`. `default` so older
    /// stores load as capture.
    #[serde(default = "default_mouse_mode")]
    pub mouse_mode: String,
    /// Send system chords (Alt+Tab, Super) to the host while input is captured.
    /// Off leaves them with the local shell. Applies in both mouse models.
    pub inhibit_shortcuts: bool,
    pub mic_enabled: bool,
    /// Platform echo cancellation (PipeWire echo-cancelled source; WASAPI Communications
    /// category). Default on — without it a laptop speaker looping host audio is heard
    /// by the mic. `PUNKTFUNK_NO_AEC=1` overrides off. Only while `mic_enabled`.
    #[serde(default = "default_true")]
    pub echo_cancel: bool,
    /// Requested channels: 2 (stereo), 6 (5.1), 8 (7.1). Host clamps; decoder follows.
    pub audio_channels: u8,
    /// Cross-client `audio_format`: Opus (default) or a lossless rate
    /// (`crate::audio_format::AUDIO_FORMATS`).
    ///
    /// Off by default: lossless takes 2.1–8.5 Mbps in stereo outside the ABR video
    /// budget, vs ~256 kbps Opus. A request, never a fact — the host may still answer
    /// Opus, and does for 7.1 above 96 kHz. A `String` so an unrecognized value
    /// resolves to Opus rather than ending a session.
    #[serde(default = "default_audio_format")]
    pub audio_format: String,
    /// Catalogue `audio_output`: `client`, `both` or `host`. Empty in a store written before
    /// the choice existed; [`Settings::audio_output()`] then reads `keep_host_audio`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audio_output: String,
    /// The switch `audio_output` replaced: on meant both. Read only while `audio_output` is
    /// empty, and kept so that store still reads the same.
    #[serde(default)]
    pub keep_host_audio: bool,
    /// Preferred video codec: `"auto"` (host decides), `"hevc"`, `"h264"`, `"av1"`, or
    /// `"pyrowave"`. Soft preference — the host honors it when it can, else falls back.
    #[serde(default = "default_codec")]
    pub codec: String,
    /// Decoder preference: `"auto"` (vendor-ordered native ladder), `"native-vulkan"`,
    /// `"native-vaapi"`, `"native-d3d11va"`, `"native-v4l2"`, or `"software"`.
    ///
    /// A stored value is not validated. Pre-native spellings `"vulkan"`/`"vaapi"`/`"d3d11va"`
    /// map in `video::migrate_decoder_pref` at warn; the store is not rewritten, so a
    /// downgrade still works. `PUNKTFUNK_DECODER` overrides (see `video::Decoder::new`).
    pub decoder: String,
    /// Decode/present GPU marketing name; empty = automatic. Maps to `PUNKTFUNK_VK_ADAPTER`.
    #[serde(default)]
    pub adapter: String,
    /// Ask for 4:4:4 (`quic::VIDEO_CAP_444`). Default off: bandwidth and encode
    /// headroom; per-preset because a desktop wants it and a game usually does not.
    #[serde(default)]
    pub enable_444: bool,
    /// Advertise 10-bit + HDR10. Off means never send HDR. Default true, so a store
    /// without the key advertises.
    #[serde(default = "default_true")]
    pub hdr_enabled: bool,
    /// Advertise 10-bit without HDR (`VIDEO_CAP_10BIT`): SDR desktop at Main10.
    /// Subsumed by `hdr_enabled`. `default` so older stores load off.
    ///
    /// Unlike `hdr_enabled` this asks nothing of the panel, so no client gates it on a display
    /// probe.
    #[serde(default)]
    pub ten_bit_sdr: bool,
    /// `"latency"` (default) or `"smooth"`. Unknown reads as latency so a future
    /// value degrades safely.
    #[serde(default = "default_present_priority")]
    pub present_priority: String,
    /// Smoothness buffer in frames: `0` = Automatic (resolves to 2), else 1–3.
    /// Only under `present_priority = "smooth"`. One frame ≈ one refresh of jitter
    /// and one refresh of display latency.
    #[serde(default)]
    pub smooth_buffer: u8,
    /// Tear-free presentation (default on = MAILBOX, FIFO fallback). Off asks
    /// IMMEDIATE. Shared `vsync` key; macOS defaults false — sync-off means
    /// something different per platform.
    #[serde(default = "default_true")]
    pub vsync: bool,
    /// Let a VRR display follow the stream cadence when fullscreen. Desktop puts the
    /// vblank-locked present modes ahead of MAILBOX without checking that the display is VRR
    /// (`pf_presenter` `present_mode_chain`). Default on.
    ///
    /// Desktop only, and deliberately absent on Android: that client pins a fixed display mode
    /// and declares its surface FIXED_SOURCE, because OEM refresh governors ignore the advisory
    /// hint. A setting there would have to fight that, not merely gate it.
    #[serde(default = "default_true")]
    pub allow_vrr: bool,
    /// Upscale a stream shown larger than it was sent: the GPU driver's video upscaler
    /// where it runs, FSR 1 elsewhere (`pf_presenter` `set_upscale`). Default off, since it
    /// costs GPU time on this device. Only the desktop clients draw the row, so a file
    /// saved with it off keeps no key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub upscale: bool,
    /// Sharpen the stream's picture as it is drawn, at its own size too. Default off, since
    /// it costs GPU time on this device. Only the Switch draws the row and has the pass, so
    /// a file saved with it off keeps no key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sharpen: bool,
    /// Legacy on/off for the stats overlay — kept in sync with `stats_verbosity`
    /// so pre-tier binaries reading the same file keep working. `alias`: older
    /// WinUI shells persisted this as `show_hud`.
    #[serde(alias = "show_hud")]
    pub show_stats: bool,
    /// Stats overlay tier. `None` = a pre-tier store; resolve through
    /// [`Settings::stats_verbosity`], which falls back to `show_stats`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats_verbosity: Option<StatsVerbosity>,
    /// Overlay vocabulary: off = the Standard figures Moonlight also shows, on = the Advanced
    /// capture→glass view. Device-wide; a preset never carries it.
    #[serde(default)]
    pub advanced_stats: bool,
    /// Stats overlay corner, a [`HudCorner`] name; `""` = this client's own corner. Device-wide.
    #[serde(default)]
    pub hud_placement: String,
    /// Stats overlay size in percent, on top of the display scale; resolve with
    /// [`punktfunk_core::hud::stats_scale`]. The stats panel only. A preset may override it.
    #[serde(default = "hundred_pct")]
    pub stats_scale_pct: u16,
    /// The whole interface's size in percent of the automatic size, the console and the stream
    /// overlay together; resolve with [`punktfunk_core::hud::ui_scale`]. `100` follows the
    /// system. Device-wide.
    #[serde(default = "hundred_pct")]
    pub ui_scale_pct: u16,
    /// Show how to leave for a few seconds when a stream starts. Device-wide.
    #[serde(default = "default_true")]
    pub exit_hint: bool,
    /// On, a stream holds this device's screen awake for as long as it runs. Off, only while
    /// the player's input is recent ([`punktfunk_core::client::holds_screen_awake`]), so the
    /// screen's own saver runs over a game left alone. Device-wide.
    #[serde(default = "default_true")]
    pub keep_awake: bool,
    /// Settings screens show their advanced rows. Device-wide; hiding a row keeps its value.
    #[serde(default)]
    pub show_advanced: bool,
    /// Enter fullscreen when a stream starts. `--fullscreen` (Gaming Mode) ignores this.
    pub fullscreen_on_stream: bool,
    /// Gamepad-UI backdrop palette (`"violet"` default). Presentation only — never
    /// part of a settings preset. Unknown name → default (a newer client may have
    /// shipped one this binary does not know).
    #[serde(default = "default_ui_palette")]
    pub ui_palette: String,
    /// The gamepad UI's sound font, by [`crate::menu_sound::Font::id`]. `"original"`, the
    /// default, ticks on a DualSense's speaker; the others play on this device's output.
    #[serde(default = "default_menu_sounds")]
    pub menu_sounds: String,
    /// Follow the desktop theme where the platform exposes one (Omarchy on Linux).
    /// While on, [`ui_palette`](Self::ui_palette) stays stored but does not draw.
    /// Default on: following the desk is the integration; the switch is the way out.
    #[serde(default = "default_true")]
    pub follow_os_theme: bool,
    /// Freeze decorative motion. Presentation only, like [`ui_palette`](Self::ui_palette).
    /// No portable OS "reduce motion" via SDL (3.4); also the OLED-friendly mode.
    #[serde(default)]
    pub reduce_motion: bool,
    /// Library order within a group: `""`/unknown = host order, `"title"`, `"platform"`,
    /// `"store"`, `"recent"` or `"playtime"` ([`crate::collate::SortKey`]). Presentation only;
    /// unknown → default shelf.
    #[serde(default)]
    pub library_sort: String,
    /// Library arrangement: `"grid"` (default, and unknown values) or `"shelf"`.
    #[serde(default)]
    pub library_view: String,
    /// The Games tab's sections, in order: ids comma-separated, a leading `-` on a section
    /// switched off (`desktops,recent,-favorites,launchers,collections,games`). `""` = every section, on,
    /// in that order. The Apple app's `librarySections` spelling.
    #[serde(default)]
    pub library_sections: String,
    /// Where a bare launch opens: `"hosts"` (default), `"library"`, or `"stream"`.
    /// `""`/unknown = hosts, the `library_view` convention. Resolve through
    /// [`crate::start::start_screen`] — no default host degrades every value to the list.
    #[serde(default)]
    pub start_in: String,
    /// The host a bare launch opens on, a [`KnownHost::id`](crate::trust::KnownHost::id).
    /// `None` = derive it: the sole paired record, else none. A dangling id falls through
    /// to that rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_host: Option<String>,
    /// Wake-on-LAN before connecting and wait for boot. Default on. Off for VPN
    /// hosts, where broadcast never reaches and the wait only adds delay.
    #[serde(default = "default_true")]
    pub auto_wake: bool,
    /// A stream keeps this device's Wi-Fi on the access point it is on from its start; without
    /// it, from the first scan that stalled it (`wifi_lock`). Only a Linux client under
    /// NetworkManager reads it, so the key is written only when on and every other device's
    /// file stays as it was. Device-wide.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wifi_lock: bool,
    /// Reverse wheel/trackpad scroll sent to the host. Default off = host matches this machine.
    #[serde(default)]
    pub invert_scroll: bool,
    /// In-stream quick-action ring JSON ([`crate::overlay_actions::OverlayConfig::parse`]).
    /// Empty = platform default. One opaque field: each typed cross-client setting is an edit in
    /// every client, the catalogue and the console.
    #[serde(default)]
    pub overlay_actions: String,
    /// In-stream shortcuts JSON ([`crate::shortcuts::Shortcuts::parse`]). Empty = this
    /// client's defaults ([`crate::shortcuts::resolve`]), which read `guide_gesture`.
    #[serde(default)]
    pub shortcuts: String,
    /// Playback endpoint (PipeWire `node.name` / WASAPI `IMMDevice` id); empty = OS default.
    /// Maps to `PUNKTFUNK_AUDIO_SINK`. A gone pick falls back to default.
    #[serde(default)]
    pub speaker_device: String,
    /// Capture endpoint; same semantics as `speaker_device` (`PUNKTFUNK_AUDIO_SOURCE`).
    #[serde(default)]
    pub mic_device: String,
    /// Off, the client plays no rumble on any pad, whatever the host sends, and the console
    /// plays no menu pulses. DualSense voice-coil haptics stay under `pad_haptics` where a client
    /// offers it, and follow this elsewhere.
    #[serde(default = "default_true")]
    pub pad_rumble: bool,
    /// DualSense voice-coil haptics (0xD1 kind 0) on the pad, over USB or Bluetooth.
    /// Gates `CLIENT_CAP_PAD_AUDIO`; wire rumble is suppressed while the stream is
    /// live (see `gamepad/feedback.rs`). Default on: no-op without a capable host and a DS5.
    #[serde(default = "default_true")]
    pub pad_haptics: bool,
    /// DualSense speaker stream (0xD1 kind 1): `"pad"` (default), `"mix"` (renders
    /// as `"off"` today; see `pad_audio::speaker_active`), or `"off"`.
    #[serde(default = "default_pad_speaker")]
    pub pad_speaker: String,
    /// Stream mode follows the session window.
    /// Overrides `width`/`height` while on; fullscreen asks for the display's size. Default off.
    pub match_window: bool,
    /// Last logical window size under `match_window`, so the next launch's first
    /// connect already matches. `0` = never stored → 1280×720.
    pub last_window_w: u32,
    pub last_window_h: u32,
    /// Per physical controller, by `PadInfo::key`: what one player set for the pad in their
    /// hands. Only pads off their defaults are stored.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pads: BTreeMap<String, PadPrefs>,
    /// Keys this build does not model, carried through load→save so an older writer
    /// does not drop a newer client's fields. Empty map serializes to nothing.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// One controller's own settings. Every field is `None` at its default, so a pad that never
/// left the defaults has no entry.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PadPrefs {
    /// DualSense speaker volume, 0..=100 %; `None` = [`PAD_SPEAKER_VOLUME_DEFAULT`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speaker_volume: Option<u8>,
}

/// The speaker plays what the game sends until the player turns it down.
pub const PAD_SPEAKER_VOLUME_DEFAULT: u8 = 100;

impl PadPrefs {
    fn is_default(&self) -> bool {
        *self == PadPrefs::default()
    }
}

fn default_codec() -> String {
    "auto".into()
}

/// [`Settings::extra`] keys every client stores under these names. The console, Apple and
/// Android read them there too, so they stay out of the typed struct.
pub const FULLSCREEN_ALWAYS_KEY: &str = "fullscreen_always";
pub const GAMEPAD_UI_KEY: &str = "gamepad_ui_enabled";
pub const GAMEPAD_UI_MODE_KEY: &str = "gamepad_ui_mode";

/// [`Settings::extra`] records rather than settings, which [`Settings::reset_to_defaults`] keeps:
/// the GTK window's size, the library shelf it last showed, each host's favorites, and the mic
/// mute the player last left ([`Settings::mic_muted`]).
pub const SHELL_WINDOW_KEY: &str = "shell_window";
pub const LIBRARY_SHELF_KEY: &str = "library_shelf";
pub const FAVORITES_PREFIX: &str = "favorites.";
pub const MIC_MUTED_KEY: &str = "mic_muted";

/// [`Settings::extra`] keys of the one question about [`Settings::wifi_lock`]: a Wi-Fi scan
/// stalled a stream on this device, and an interface asked.
const WIFI_SCAN_STALLED_KEY: &str = "desktop.wifi_scan_stalled";
const WIFI_LOCK_ASKED_KEY: &str = "desktop.wifi_lock_asked";

/// The rate Fixed stores under PyroWave, kbps. The host pins the session at the quality, so
/// only "not zero" counts. If the host picks another codec the session is Automatic
/// ([`punktfunk_core::quic::session_bitrate_kbps`]).
pub const PYROWAVE_FIXED_KBPS: u32 = 20_000;

/// When the controller-optimized UI (the console) takes over the desktop layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GamepadUi {
    Off,
    /// While a controller is attached — the default.
    WithController,
    /// Pad or no pad.
    Always,
}

/// Opus plane — the one an older client's store must load as. Named from `audio_format`
/// so the default and the menu's first row cannot be two different strings.
fn default_audio_format() -> String {
    crate::audio_format::AUDIO_FORMAT_OPUS.into()
}

fn default_auto() -> String {
    "auto".into()
}

fn default_video_fit() -> String {
    "fit".into()
}

fn default_screens() -> String {
    "this".into()
}

fn default_touch_mode() -> String {
    "trackpad".into()
}

fn default_mouse_mode() -> String {
    "capture".into()
}

fn default_present_priority() -> String {
    "latency".into()
}

fn default_true() -> bool {
    true
}

fn default_ui_palette() -> String {
    "violet".into()
}

fn default_menu_sounds() -> String {
    crate::menu_sound::Font::default().id().into()
}

fn default_pad_speaker() -> String {
    "pad".into()
}

fn hundred_pct() -> u16 {
    100
}

fn default_pyrowave_bpp() -> f64 {
    punktfunk_core::pyrowave::BPP_DEFAULT
}

impl Settings {
    /// The mode a connect asks for on `surface`, where `0` means `native`'s size or refresh, at
    /// the render scale. A `0` refresh takes the display's exact rate, 59.94 Hz say; a picked one
    /// is whole hertz.
    pub fn stream_mode(
        &self,
        native: punktfunk_core::Mode,
        surface: StreamSurface,
    ) -> punktfunk_core::Mode {
        let (w, h) = self.stream_base(native, surface);
        let max = punktfunk_core::render_scale::max_dimension(&self.codec);
        let (width, height) = punktfunk_core::render_scale::apply(w, h, self.render_scale, max);
        let native_hz = match surface {
            StreamSurface::Window => native.refresh_hz.max(30),
            StreamSurface::Output => native.refresh_hz,
        };
        let whole = punktfunk_core::Mode {
            width,
            height,
            refresh_hz: pick(self.refresh_hz, native_hz),
            refresh_mhz: 0,
        };
        if self.refresh_hz == 0 {
            whole.stating(native.refresh_mhz)
        } else {
            whole
        }
    }

    /// Whether a [`StreamSurface::Output`] stream takes the output's size: an axis is `0`, or
    /// the size follows a window, which an output does not have.
    pub fn follows_output(&self) -> bool {
        self.match_window || self.width == 0 || self.height == 0
    }

    /// The size [`Self::stream_mode`] shows the picture at, when render scale makes the mode
    /// larger ([`punktfunk_core::render_scale::view`]).
    pub fn stream_view(
        &self,
        native: punktfunk_core::Mode,
        surface: StreamSurface,
    ) -> Option<(u32, u32)> {
        let (w, h) = self.stream_base(native, surface);
        punktfunk_core::render_scale::view(
            w,
            h,
            self.render_scale,
            punktfunk_core::render_scale::max_dimension(&self.codec),
        )
    }

    /// What a connect asks for: [`Self::stream_mode`] with a launched game's `overrides` fitted
    /// to `native`, and the [`Self::stream_view`] beside it while that mode is larger.
    pub fn stream_ask(
        &self,
        native: punktfunk_core::Mode,
        surface: StreamSurface,
        overrides: Option<&punktfunk_core::game_overrides::GameOverrides>,
    ) -> (punktfunk_core::Mode, Option<(u32, u32)>) {
        let mut mode = self.stream_mode(native, surface);
        if let Some(o) = overrides {
            let max = punktfunk_core::render_scale::max_dimension(&self.codec);
            mode = punktfunk_core::game_overrides::fit(mode, native, o, max);
        }
        let view = self.stream_view(native, surface).filter(|&(w, h)| {
            mode.width >= w && mode.height >= h && (mode.width, mode.height) != (w, h)
        });
        (mode, view)
    }

    /// The chosen size before render scale. A `0` axis takes `native`'s, and an output's size is
    /// `native`'s whole.
    fn stream_base(&self, native: punktfunk_core::Mode, surface: StreamSurface) -> (u32, u32) {
        if surface == StreamSurface::Output && self.follows_output() {
            return (native.width, native.height);
        }
        (
            pick(self.width, native.width),
            pick(self.height, native.height),
        )
    }

    /// [`Self::pyrowave_bpp`] in the hundredths the dial carries, held inside
    /// `[BPP_FLOOR, BPP_MAX]`.
    pub fn pyrowave_bpp_x100(&self) -> u16 {
        use punktfunk_core::pyrowave::{BPP_FLOOR, BPP_MAX};
        (self.pyrowave_bpp.clamp(BPP_FLOOR, BPP_MAX) * 100.0).round() as u16
    }

    /// The PyroWave quality row's caption, `3840×2160 at 120 Hz: 1.3 Gbit/s`, and the warning
    /// when `link` is short of that rate. It prices the picture the host encodes: the
    /// [`Self::stream_view`] a connect names, else [`Self::stream_mode`], over `native`. 4:4:4
    /// and 10 bits follow the switches that ask for them.
    pub fn pyrowave_quality_lines(
        &self,
        native: punktfunk_core::Mode,
        link: punktfunk_core::transport::LinkFacts,
    ) -> (String, Option<String>) {
        let mode = self.stream_mode(native, StreamSurface::Window);
        let (width, height) = self
            .stream_view(native, StreamSurface::Window)
            .unwrap_or((mode.width, mode.height));
        let picture = punktfunk_core::Mode {
            width,
            height,
            ..mode
        };
        let ten_bit = self.hdr_enabled || self.ten_bit_sdr;
        let kbps = punktfunk_core::pyrowave::kbps_for(
            &picture,
            self.enable_444,
            if ten_bit { 10 } else { 8 },
            f64::from(self.pyrowave_bpp_x100()) / 100.0,
        );
        let caption = pf_l10n::client::player_pyrowave_bpp_rate(
            width,
            height,
            picture.refresh_hz,
            rate_label(kbps),
        );
        (caption, link_warning(kbps, link))
    }
}

/// The rates the Refresh rate row offers, in Hz, as [`Settings::refresh_hz`] stores them. `0` is
/// Native: the display's own refresh, resolved at connect.
pub const REFRESH: &[u32] = &[0, 30, 60, 90, 120, 144, 165, 240];

/// The Video codec row's options: `(stored value, label)`; a format's name is a literal. PyroWave
/// is a preference only: the ladder never picks it by itself, and asking for it where either
/// side can't do it falls back to HEVC.
pub const CODECS: &[(&str, Label)] = &[
    ("auto", pf_l10n::client::player_codec_auto),
    ("hevc", || "HEVC"),
    ("h264", || "H.264"),
    ("av1", || "AV1"),
    ("pyrowave", pf_l10n::client::player_codec_pyrowave),
];

/// The Native option of Refresh rate, named with the rate it asks for on `native`'s display:
/// `Native (59.94 Hz)`. The bare name where the display states no rate.
pub fn native_refresh_label(native: punktfunk_core::Mode) -> String {
    use pf_l10n::client as m;
    if native.refresh_hz == 0 {
        return m::player_refresh_hz_native().into();
    }
    let asked = Settings::default()
        .stream_mode(native, StreamSurface::Window)
        .millihz();
    m::player_refresh_hz_native_rate(punktfunk_core::config::hz_label(asked))
}

/// `set`, or `native` where it is `0`.
fn pick(set: u32, native: u32) -> u32 {
    if set == 0 {
        native
    } else {
        set
    }
}

/// `kbps` as a player reads it: `940 Mbit/s`, `1.3 Gbit/s`.
fn rate_label(kbps: u32) -> String {
    use punktfunk_core::pyrowave::Rate;
    match punktfunk_core::pyrowave::rate(kbps) {
        Rate::Mbit(n) => pf_l10n::common::common_mbits(n),
        Rate::Gbit(n) => pf_l10n::common::common_gbits(n),
    }
}

/// What to tell a player whose PyroWave quality needs `kbps` over `link`; `None` when it fits.
fn link_warning(kbps: u32, link: punktfunk_core::transport::LinkFacts) -> Option<String> {
    use pf_l10n::client as m;
    use punktfunk_core::pyrowave::LinkShortfall;
    Some(
        match punktfunk_core::pyrowave::link_shortfall(kbps, link)? {
            LinkShortfall::Wifi => m::player_pyrowave_bpp_wifi_warning().into(),
            LinkShortfall::Port(mbps) => m::player_pyrowave_bpp_port_warning(
                rate_label(kbps),
                rate_label(mbps.saturating_mul(1000)),
            ),
            LinkShortfall::Gbe => m::player_pyrowave_bpp_gbe_warning(rate_label(kbps)),
        },
    )
}

impl Settings {
    /// The host's HDR and pad for the launched game replace this device's, before the HDR
    /// gate and the pad probe read them. `lines` and `hz` wait for the panel
    /// ([`punktfunk_core::game_overrides::fit`]).
    pub fn apply_game_overrides(&mut self, o: &punktfunk_core::game_overrides::GameOverrides) {
        self.hdr_enabled = o.hdr.unwrap_or(self.hdr_enabled);
        if let Some(pad) = &o.gamepad {
            self.gamepad.clone_from(pad);
        }
    }

    /// Overlay tier, resolving pre-tier stores: `show_stats = false` → Off, else Normal.
    pub fn stats_verbosity(&self) -> StatsVerbosity {
        self.stats_verbosity.unwrap_or(if self.show_stats {
            StatsVerbosity::Normal
        } else {
            StatsVerbosity::Off
        })
    }

    /// The window opens fullscreen and every stream goes fullscreen, whatever a preset
    /// says. Device-only: no preset carries it.
    pub fn fullscreen_always(&self) -> bool {
        self.extra_bool(FULLSCREEN_ALWAYS_KEY, false)
    }

    pub fn set_fullscreen_always(&mut self, on: bool) {
        self.extra
            .insert(FULLSCREEN_ALWAYS_KEY.into(), serde_json::Value::Bool(on));
    }

    /// `gamepad_ui_enabled` (default on) with `gamepad_ui_mode` (`"always"`, else with a
    /// controller). Device-only, like [`fullscreen_always`](Self::fullscreen_always).
    pub fn gamepad_ui(&self) -> GamepadUi {
        if !self.extra_bool(GAMEPAD_UI_KEY, true) {
            GamepadUi::Off
        } else if self.gamepad_ui_always() {
            GamepadUi::Always
        } else {
            GamepadUi::WithController
        }
    }

    /// The stored mode, kept while the switch is off so turning it back on restores it.
    pub fn gamepad_ui_always(&self) -> bool {
        self.extra.get(GAMEPAD_UI_MODE_KEY).and_then(|v| v.as_str()) == Some("always")
    }

    /// The speaker volume for the pad with `key`, 0..=100 %.
    pub fn pad_speaker_volume(&self, key: &str) -> u8 {
        self.pads
            .get(key)
            .and_then(|p| p.speaker_volume)
            .unwrap_or(PAD_SPEAKER_VOLUME_DEFAULT)
            .min(100)
    }

    /// Store `percent` for the pad with `key`; the default drops the pad's entry.
    pub fn set_pad_speaker_volume(&mut self, key: &str, percent: u8) {
        let prefs = self.pads.entry(key.to_string()).or_default();
        prefs.speaker_volume = Some(percent.min(100)).filter(|&v| v != PAD_SPEAKER_VOLUME_DEFAULT);
        if prefs.is_default() {
            self.pads.remove(key);
        }
    }

    /// The in-stream mic mute as the player last left it on this device. Not a setting: the
    /// toggle saves it ([`set_mic_muted`](Self::set_mic_muted)) and a new session starts from it.
    /// With `mic_enabled` off the session has no mic, whatever this holds.
    pub fn mic_muted(&self) -> bool {
        self.extra_bool(MIC_MUTED_KEY, false)
    }

    pub fn set_mic_muted(&mut self, muted: bool) {
        self.extra
            .insert(MIC_MUTED_KEY.into(), serde_json::Value::Bool(muted));
    }

    /// Note that a Wi-Fi scan stalled a stream and the session couldn't stop further ones.
    /// `false`: it is noted already. The session writes it, because a stream started by Steam
    /// or a command line has no interface to tell.
    pub fn note_wifi_scan_stall(&mut self) -> bool {
        let new = !self.extra_bool(WIFI_SCAN_STALLED_KEY, false);
        self.extra.insert(WIFI_SCAN_STALLED_KEY.into(), true.into());
        new
    }

    /// An interface should offer [`wifi_lock`](Self::wifi_lock): a scan stalled a stream, the
    /// lock is off and none has asked. Whether the device can lock is the caller's check.
    pub fn wifi_lock_asks(&self) -> bool {
        !self.wifi_lock
            && self.extra_bool(WIFI_SCAN_STALLED_KEY, false)
            && !self.extra_bool(WIFI_LOCK_ASKED_KEY, false)
    }

    /// The player was asked and left the lock off.
    pub fn wifi_lock_declined(&self) -> bool {
        !self.wifi_lock && self.extra_bool(WIFI_LOCK_ASKED_KEY, false)
    }

    /// The player's answer. Any answer ends the asking, in every interface of this device; the
    /// settings row stays for a change of mind.
    pub fn answer_wifi_lock(&mut self, yes: bool) {
        self.extra.insert(WIFI_LOCK_ASKED_KEY.into(), true.into());
        self.wifi_lock |= yes;
    }

    pub fn set_gamepad_ui_enabled(&mut self, on: bool) {
        self.extra
            .insert(GAMEPAD_UI_KEY.into(), serde_json::Value::Bool(on));
    }

    pub fn set_gamepad_ui_always(&mut self, always: bool) {
        let mode = if always { "always" } else { "connected" };
        self.extra
            .insert(GAMEPAD_UI_MODE_KEY.into(), serde_json::Value::from(mode));
    }

    /// Every setting back to a fresh install's value, `extra` settings included. Keeps what is
    /// not a setting: the default host, the window sizes and the `extra` records. Pairing,
    /// trust and presets live in other files.
    pub fn reset_to_defaults(&mut self) {
        let record = |k: &str| {
            k.starts_with(FAVORITES_PREFIX)
                || [SHELL_WINDOW_KEY, LIBRARY_SHELF_KEY, MIC_MUTED_KEY].contains(&k)
        };
        let mut extra = std::mem::take(&mut self.extra);
        extra.retain(|k, _| record(k));
        *self = Settings {
            default_host: self.default_host.take(),
            last_window_w: self.last_window_w,
            last_window_h: self.last_window_h,
            extra,
            ..Settings::default()
        };
    }

    fn extra_bool(&self, key: &str, default: bool) -> bool {
        self.extra
            .get(key)
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    }

    /// Set the tier, keeping the legacy `show_stats` bool coherent for pre-tier readers.
    pub fn set_stats_verbosity(&mut self, v: StatsVerbosity) {
        self.stats_verbosity = Some(v);
        self.show_stats = v != StatsVerbosity::Off;
    }

    /// The stats corner: the stored one, else `own`, the corner this client draws in by default.
    pub fn hud_corner(&self, own: HudCorner) -> HudCorner {
        HudCorner::from_name(&self.hud_placement).unwrap_or(own)
    }

    pub fn touch_mode(&self) -> TouchMode {
        TouchMode::from_name(&self.touch_mode)
    }

    pub fn mouse_mode(&self) -> MouseMode {
        MouseMode::from_name(&self.mouse_mode)
    }

    /// The stored choice, else the legacy `keep_host_audio` switch.
    pub fn audio_output(&self) -> AudioOutput {
        AudioOutput::from_name(&self.audio_output)
            .unwrap_or(AudioOutput::from_keep_host_audio(self.keep_host_audio))
    }

    /// The stream asks for a screen per monitor; any other value is this monitor.
    pub fn all_screens(&self) -> bool {
        self.screens == "all"
    }

    pub fn present_priority(&self) -> PresentPriority {
        PresentPriority::resolve(&self.present_priority, self.smooth_buffer)
    }

    /// Whether raw system-button presses (guide + QAM) go to the host.
    /// `game_mode`: auto keeps them local under gamescope (Steam UI reacts too).
    pub fn system_buttons_forward(&self, game_mode: bool) -> bool {
        match self.system_buttons.as_str() {
            "forward" => true,
            "local" => false,
            _ => !game_mode,
        }
    }

    /// The `codec` setting as the client's codec wish: the codec its name or another name
    /// spells, none (auto) for any other text.
    #[cfg(not(target_family = "wasm"))]
    pub fn preferred_codec(&self) -> punktfunk_core::quic::CodecPreference {
        use punktfunk_core::quic::{Codec, CodecPreference};
        Codec::from_name(&self.codec).map_or(CodecPreference::None, CodecPreference::Known)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            width: 0,
            height: 0,
            refresh_hz: 0,
            bitrate_kbps: 0,
            pyrowave_bpp: default_pyrowave_bpp(),
            render_scale: 1.0,
            video_fit: default_video_fit(),
            screens: default_screens(),
            host_screen: String::new(),
            gamepad: "auto".into(),
            gamepad_forwarding: true,
            system_buttons: "auto".into(),
            guide_gesture: "auto".into(),
            compositor: "auto".into(),
            touch_mode: "trackpad".into(),
            mouse_mode: "capture".into(),
            inhibit_shortcuts: true,
            mic_enabled: false,
            echo_cancel: true,
            audio_channels: 2,
            audio_format: default_audio_format(),
            audio_output: String::new(),
            keep_host_audio: false,
            codec: "auto".into(),
            decoder: "auto".into(),
            adapter: String::new(),
            enable_444: false,
            hdr_enabled: true,
            ten_bit_sdr: false,
            present_priority: "latency".into(),
            smooth_buffer: 0,
            vsync: true,
            allow_vrr: true,
            upscale: false,
            sharpen: false,
            show_stats: true,
            stats_verbosity: None,
            advanced_stats: false,
            hud_placement: String::new(),
            stats_scale_pct: hundred_pct(),
            ui_scale_pct: hundred_pct(),
            exit_hint: true,
            keep_awake: true,
            show_advanced: false,
            fullscreen_on_stream: true,
            ui_palette: default_ui_palette(),
            menu_sounds: default_menu_sounds(),
            follow_os_theme: true,
            reduce_motion: false,
            library_sort: String::new(),
            library_view: String::new(),
            library_sections: String::new(),
            start_in: String::new(),
            default_host: None,
            auto_wake: true,
            wifi_lock: false,
            invert_scroll: false,
            overlay_actions: String::new(),
            shortcuts: String::new(),
            speaker_device: String::new(),
            mic_device: String::new(),
            pad_rumble: true,
            pad_haptics: true,
            pad_speaker: "pad".into(),
            match_window: false,
            last_window_w: 0,
            last_window_h: 0,
            pads: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// The key of the retired "Use controller" row, a controller's `PadInfo::key`. [`Settings`] has
/// no field for it: a stored value rides in [`Settings::extra`] through every save until the
/// player rules place that controller first and clear it.
pub const RETIRED_PIN: &str = "forward_pad";

impl Settings {
    /// The controller key the retired pin still names. Empty was Automatic.
    pub fn retired_pin(&self) -> Option<&str> {
        self.extra
            .get(RETIRED_PIN)?
            .as_str()
            .filter(|key| !key.is_empty())
    }

    /// Takes the retired pin out of the file, under its lock.
    pub fn clear_retired_pin() {
        Self::update(Self::drop_retired_pin);
    }

    fn drop_retired_pin(&mut self) -> bool {
        self.extra.remove(RETIRED_PIN).is_some()
    }

    fn path() -> Result<PathBuf> {
        // GTK settings file on Linux, WinUI on Windows. Desktop shells and the session
        // console write it; a plain `--connect` stream only reads, bar the mic mute it saves.
        #[cfg(windows)]
        return Ok(config_dir()?.join("client-windows-settings.json"));
        #[cfg(not(windows))]
        Ok(config_dir()?.join("client-gtk-settings.json"))
    }

    pub fn load() -> Settings {
        Self::path()
            .map(|p| load_json_or_default(&p))
            .unwrap_or_default()
    }

    /// [`load`](Self::load), or `None` while the file is as `seen` recorded it.
    pub fn load_if_changed(seen: &mut crate::trust::FileStamp) -> Option<Settings> {
        let path = Self::path().ok()?;
        seen.moved(&[&path]).then(Self::load)
    }

    /// Re-read the file, apply `f`, and save when it returns `true`, all under the file's
    /// [`StoreLock`]: an edit that keeps what another process wrote. Returns the settings as
    /// edited. Fire-and-forget like [`save`](Self::save). A file that exists but can't be read
    /// is left alone: the edit applies to defaults in memory only.
    pub fn update(f: impl FnOnce(&mut Settings) -> bool) -> Settings {
        match Self::path() {
            Ok(p) => Self::update_at(&p, f),
            Err(_) => {
                let mut s = Settings::default();
                f(&mut s);
                s
            }
        }
    }

    fn update_at(path: &Path, f: impl FnOnce(&mut Settings) -> bool) -> Settings {
        let _lock = StoreLock::take(path);
        let (mut s, saves) = match read_json(path) {
            Ok(s) => (s.unwrap_or_default(), true),
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "settings edit not saved");
                (Settings::default(), false)
            }
        };
        if f(&mut s) && saves {
            s.save_at(path);
        }
        s
    }

    /// Write this snapshot whole, under the file's lock. A snapshot read earlier drops what
    /// another process saved since: an edit goes through [`update`](Self::update). A file
    /// that exists but can't be read is left alone, as [`update`](Self::update) leaves it.
    pub fn save(&self) {
        let Ok(p) = Self::path() else { return };
        Self::update_at(&p, |s| {
            s.clone_from(self);
            true
        });
    }

    /// Fire-and-forget (a failed write must never take a stream down), but temp+rename: a
    /// torn file loads as `Default`, a silent reset.
    fn save_at(&self, p: &Path) {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = write_atomic(p, s.as_bytes());
        }
    }
}

/// Settings resolver every front-end and the session go through
/// (design/client-settings-profiles.md):
///
/// ```text
/// effective = overlay(preset).apply(global)
/// preset   = one-off override  ??  title binding  ??  host binding  ??  none
/// ```
///
/// `one_off` is Connect-with / `--preset` / `preset=`; `Some("")` forces globals
/// on a bound host and never rebinds. Unknown one-off → defaults (not a binding).
/// `launch` is the library title id, `None` for the desktop. The host is the record
/// [`KnownHosts::resolve`] names for the pin being dialled, as for the per-host clipboard:
/// a dual-boot box's address also names the other OS, with its own binding.
pub fn effective_settings(
    fp_hex: Option<&str>,
    addr: &str,
    port: u16,
    one_off: Option<&str>,
    launch: Option<&str>,
) -> (Settings, Option<StreamPreset>) {
    let base = Settings::load();
    let catalog = PresetsFile::load();
    let known = KnownHosts::load();
    let host = known.resolve(fp_hex, addr, port);
    let bound = host.and_then(|h| h.preset_id.clone());
    let per_game = launch
        .and_then(|game| host.and_then(|h| h.preset_for_game(game)))
        .map(str::to_string);

    match resolve_preset(&catalog, bound.as_deref(), per_game.as_deref(), one_off) {
        Some(p) => (p.overrides.apply(&base), Some(p)),
        None => (base, None),
    }
}

/// Where a speed test's measured bitrate goes: the layer the tested host reads bitrate from,
/// so the result never re-tunes every other host.
#[derive(Clone, Debug, PartialEq)]
pub enum BitrateLayer {
    /// No preset applies: the default bitrate.
    Global,
    /// The preset overrides bitrate, so that override is what the host reads.
    Preset(StreamPreset),
    /// The preset inherits bitrate: either layer is defensible, so both are offered.
    Ask(StreamPreset),
}

/// The [`BitrateLayer`] of `req`'s host. Its preset is `req`'s one-off, else the host's
/// binding, each found by id or name; `Some("")` and a reference no preset answers are the
/// default.
pub fn bitrate_layer(
    req: &crate::connect::ConnectRequest,
    known: &KnownHosts,
    catalog: &PresetsFile,
) -> BitrateLayer {
    let bound = known
        .resolve(req.host.asked(), &req.host.addr, req.host.port)
        .and_then(|h| h.preset_id.clone());
    let reference = match req.preset.as_deref() {
        Some("") => return BitrateLayer::Global,
        Some(id) => Some(id.to_string()),
        None => bound,
    };
    let Some(reference) = reference else {
        return BitrateLayer::Global;
    };
    match catalog.resolve(&reference).0 {
        Some(p) if p.overrides.bitrate_kbps.is_some() => BitrateLayer::Preset(p.clone()),
        Some(p) => BitrateLayer::Ask(p.clone()),
        None => BitrateLayer::Global,
    }
}

/// Preset half of [`effective_settings`], split so the precedence rules are testable
/// without touching the config directory: one-off ?? title ?? host ?? none.
///
/// A title binding beats the host's default because it is the more specific answer to
/// the same question — the host default is what a title with no opinion inherits. Public
/// for the clients that keep their own document (webOS) and must launch with this order.
pub fn resolve_preset(
    catalog: &PresetsFile,
    bound: Option<&str>,
    per_game: Option<&str>,
    one_off: Option<&str>,
) -> Option<StreamPreset> {
    match one_off {
        // `--preset ""` forces defaults on a bound host.
        Some("") => None,
        Some(reference) => match catalog.resolve(reference) {
            (Some(p), _) => Some(p.clone()),
            (_, res) => {
                tracing::warn!(
                    preset = %reference,
                    ambiguous = res == Resolution::Ambiguous,
                    "no such settings preset — streaming with the default settings"
                );
                None
            }
        },
        // Bindings are ids, never names — a rename must not hijack one. A dangling id
        // falls through to the next-most-general answer, the way a dangling pin just
        // disappears: the title's deleted preset leaves the host's default standing.
        None => {
            let find = |id: &str| catalog.find_by_id(id).cloned();
            per_game.and_then(find).or_else(|| bound.and_then(find))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two edits of the file never interleave: the second waits for the first, reads its
    /// write, and keeps it. `false` leaves the file alone.
    #[test]
    fn a_second_settings_edit_waits_for_the_first_and_keeps_its_write() {
        let _guard = crate::trust::store_health_lock();
        let path = crate::presets::tests::scratch_dir("settings-lock").join("settings.json");
        let (entered, first_is_in) = std::sync::mpsc::channel();
        let first = std::thread::spawn({
            let path = path.clone();
            move || {
                Settings::update_at(&path, |s| {
                    entered.send(()).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(150));
                    s.last_window_w = 1280;
                    true
                });
            }
        });
        first_is_in.recv().unwrap();
        let seen = Settings::update_at(&path, |s| {
            s.last_window_h = 720;
            true
        });
        first.join().unwrap();
        assert_eq!(
            seen.last_window_w, 1280,
            "the second edit read the first one's write"
        );
        let untouched = Settings::update_at(&path, |s| {
            s.last_window_w = 1;
            false
        });
        assert_eq!(untouched.last_window_w, 1);
        let stored: Settings = load_json_or_default(&path);
        assert_eq!((stored.last_window_w, stored.last_window_h), (1280, 720));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// An update over a settings file that does not parse keeps that file as `.bad`.
    #[test]
    fn an_update_keeps_an_unparsable_settings_file_beside_the_new_one() {
        let _guard = crate::trust::store_health_lock();
        let path = crate::presets::tests::scratch_dir("settings-unparsable").join("settings.json");
        std::fs::write(&path, br#"{"width":1280,"#).unwrap();
        let s = Settings::update_at(&path, |s| {
            s.last_window_w = 1280;
            true
        });
        assert_eq!(s.last_window_w, 1280);
        let kept = std::fs::read(path.with_extension("json.bad")).unwrap();
        assert_eq!(kept, br#"{"width":1280,"#);
        let stored: Settings = load_json_or_default(&path);
        assert_eq!(stored.last_window_w, 1280);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A settings file this user can't read is not replaced by the edit, which applies in
    /// memory only. Root reads it anyway, so there the check has nothing to prove.
    #[cfg(unix)]
    #[test]
    fn an_update_leaves_an_unreadable_settings_file_alone() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = crate::trust::store_health_lock();
        let path = crate::presets::tests::scratch_dir("settings-unreadable").join("settings.json");
        std::fs::write(&path, br#"{"width":1280}"#).unwrap();
        let mode = |m| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(m));
        mode(0o000).unwrap();
        if std::fs::read(&path).is_err() {
            let s = Settings::update_at(&path, |s| {
                s.last_window_w = 640;
                true
            });
            assert_eq!(s.last_window_w, 640);
            mode(0o600).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), br#"{"width":1280}"#);
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A pre-touch-mode store loads as `trackpad`; names round-trip through the enum.
    #[test]
    fn settings_touch_mode_defaults_trackpad() {
        let old = r#"{"width":1280,"height":720,"gamepad":"auto","compositor":"auto"}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(s.touch_mode, "trackpad");
        assert_eq!(s.touch_mode(), TouchMode::Trackpad);
        // Unknown name falls back to trackpad.
        assert_eq!(TouchMode::from_name("pointer"), TouchMode::Pointer);
        assert_eq!(TouchMode::from_name("touch"), TouchMode::Touch);
        assert_eq!(TouchMode::from_name("off"), TouchMode::Off);
        assert_eq!(TouchMode::from_name("bogus"), TouchMode::Trackpad);
        for m in TouchMode::ALL {
            assert_eq!(TouchMode::from_name(m.as_name()), m);
        }
    }

    /// A pre-presentation store loads latency / Automatic / tear-free / VRR.
    /// Anything but `"smooth"` is latency; a buffer outside 1..=3 becomes 2.
    #[test]
    fn settings_presentation_defaults_and_resolution() {
        let old = r#"{"width":1280,"height":720,"gamepad":"auto","compositor":"auto"}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(s.present_priority, "latency");
        assert_eq!(s.smooth_buffer, 0);
        assert!(s.vsync);
        assert!(s.allow_vrr);
        assert!(!s.upscale);
        assert!(!s.sharpen);
        assert_eq!(s.present_priority(), PresentPriority::Latency);

        assert_eq!(
            PresentPriority::resolve("smooth", 0),
            PresentPriority::Smooth { buffer: 2 },
            "Automatic resolves to 2"
        );
        assert_eq!(
            PresentPriority::resolve("smooth", 3),
            PresentPriority::Smooth { buffer: 3 }
        );
        assert_eq!(
            PresentPriority::resolve("smooth", 9),
            PresentPriority::Smooth { buffer: 2 },
            "out-of-range pins to the Automatic resolution"
        );
        assert_eq!(
            PresentPriority::resolve("balanced-from-the-future", 2),
            PresentPriority::Latency,
            "unknown intents degrade to latency"
        );
        assert_eq!(PresentPriority::Latency.fifo_capacity(), 0);
        assert_eq!(PresentPriority::Smooth { buffer: 3 }.fifo_capacity(), 3);
    }

    /// A stored pin has no field: it rides a save in `extra`, and clearing it leaves nothing.
    /// Automatic (empty) names no controller.
    #[test]
    fn a_stored_pin_rides_a_save_until_it_is_cleared() {
        let _guard = crate::trust::store_health_lock();
        let path = crate::presets::tests::scratch_dir("settings-pin").join("settings.json");
        std::fs::write(
            &path,
            br#"{"width":1280,"forward_pad":"054c:0ce6:DualSense"}"#,
        )
        .unwrap();
        let kept = Settings::update_at(&path, |s| {
            s.last_window_w = 1;
            true
        });
        assert_eq!(kept.retired_pin(), Some("054c:0ce6:DualSense"));
        let stored: Settings = load_json_or_default(&path);
        assert_eq!(
            stored.retired_pin(),
            Some("054c:0ce6:DualSense"),
            "a save keeps it"
        );
        let cleared = Settings::update_at(&path, Settings::drop_retired_pin);
        assert_eq!(cleared.retired_pin(), None);
        let stored: Settings = load_json_or_default(&path);
        assert_eq!(stored.retired_pin(), None);
        assert!(!std::fs::read_to_string(&path)
            .unwrap()
            .contains(RETIRED_PIN));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        let auto: Settings = serde_json::from_str(r#"{"forward_pad":""}"#).unwrap();
        assert_eq!(auto.retired_pin(), None);
        assert_eq!(Settings::default().retired_pin(), None);
    }

    /// Older WinUI shell files still load: `show_hud` aliases onto `show_stats`,
    /// dropped `engine` is ignored, missing fields default.
    #[test]
    fn settings_reads_winui_shell_shape() {
        let shell = r#"{
            "width": 2560, "height": 1440, "refresh_hz": 120, "bitrate_kbps": 20000,
            "gamepad": "dualsense", "compositor": "auto",
            "inhibit_shortcuts": true, "mic_enabled": true, "audio_channels": 6,
            "hdr_enabled": true, "decoder": "hardware", "codec": "av1",
            "adapter": "NVIDIA GeForce RTX 4080", "show_hud": false, "engine": "builtin"
        }"#;
        let s: Settings = serde_json::from_str(shell).unwrap();
        assert_eq!((s.width, s.height, s.refresh_hz), (2560, 1440, 120));
        assert_eq!(s.bitrate_kbps, 20000);
        assert_eq!(s.audio_channels, 6);
        assert!(s.mic_enabled);
        assert_eq!(s.decoder, "hardware");
        use punktfunk_core::quic::{Codec, CodecPreference};
        assert_eq!(s.preferred_codec(), CodecPreference::Known(Codec::Av1));
        let mut pw = s.clone();
        pw.codec = "pyrowave".into();
        assert_eq!(
            pw.preferred_codec(),
            CodecPreference::Known(Codec::PyroWave)
        );
        assert_eq!(s.adapter, "NVIDIA GeForce RTX 4080");
        assert!(s.hdr_enabled);
        assert!(!s.show_stats);
        assert!(s.fullscreen_on_stream);
        // Echo cancellation and rumble post-date every stored file: they must load on.
        assert!(s.echo_cancel);
        assert!(s.pad_rumble);
    }

    /// The mode a desktop client asks for. `pf-console-app` holds the same rows for a console, in
    /// `a_console_asks_for_its_output_or_the_picked_size`.
    #[test]
    fn a_window_asks_for_each_axis_then_scales() {
        use punktfunk_core::Mode;
        const TV: Mode = Mode::exact(3840, 2160, 119_880);
        const NTSC: Mode = Mode::exact(1920, 1080, 59_940);
        const FILM: Mode = Mode::exact(1920, 1080, 24_000);
        // The row, the stored size and rate, match_window, render scale, codec, the display, the
        // mode asked for.
        #[rustfmt::skip]
        let rows = [
            ("both axes native", (0, 0, 0), false, 1.0, "auto", TV, (3840, 2160, 119_880)),
            ("width native", (0, 1080, 0), false, 1.0, "auto", TV, (3840, 1080, 119_880)),
            ("height native", (1920, 0, 0), false, 1.0, "auto", TV, (1920, 2160, 119_880)),
            ("match window", (0, 0, 0), true, 1.0, "auto", TV, (3840, 2160, 119_880)),
            ("match window over a size", (1920, 1080, 0), true, 1.0, "auto", TV, (1920, 1080, 119_880)),
            ("a size", (1920, 1080, 0), false, 1.0, "auto", TV, (1920, 1080, 119_880)),
            ("half scale", (0, 0, 0), false, 0.5, "auto", TV, (1920, 1080, 119_880)),
            ("scale under the codec limit", (1920, 1080, 0), false, 1.5, "h264", TV, (2880, 1620, 119_880)),
            ("scale at the codec limit", (2560, 1440, 0), false, 2.0, "h264", TV, (4096, 2304, 119_880)),
            ("size past the codec limit", (5120, 2880, 0), false, 1.0, "h264", TV, (4096, 2304, 119_880)),
            ("odd size", (1367, 769, 0), false, 1.0, "auto", TV, (1366, 768, 119_880)),
            ("native 59.94 Hz", (0, 0, 0), false, 1.0, "auto", NTSC, (1920, 1080, 59_940)),
            ("native 24 Hz", (0, 0, 0), false, 1.0, "auto", FILM, (1920, 1080, 30_000)),
            ("picked rate", (0, 0, 60), false, 1.0, "auto", TV, (3840, 2160, 60_000)),
        ];
        for (name, (width, height, refresh_hz), match_window, render_scale, codec, native, want) in
            rows
        {
            let settings = Settings {
                width,
                height,
                refresh_hz,
                match_window,
                render_scale,
                codec: codec.into(),
                ..Settings::default()
            };
            let asked = settings.stream_mode(native, StreamSurface::Window);
            assert_eq!(asked, Mode::exact(want.0, want.1, want.2), "{name}");
        }
    }

    /// Native asks for the display's exact rate; a picked rate is whole hertz as picked.
    #[test]
    fn native_refresh_is_the_displays_exact_rate() {
        let native = punktfunk_core::Mode::exact(1920, 1080, 59_940);
        let auto = Settings::default();
        assert_eq!(
            auto.stream_mode(native, StreamSurface::Window).millihz(),
            59_940
        );
        let picked = Settings {
            refresh_hz: 60,
            ..Settings::default()
        };
        assert_eq!(
            picked.stream_mode(native, StreamSurface::Window).millihz(),
            60_000
        );
        // A display under 30 Hz reads 30, and its fraction goes with it.
        let film = punktfunk_core::Mode::exact(1920, 1080, 23_976);
        assert_eq!(
            auto.stream_mode(film, StreamSurface::Window).millihz(),
            30_000
        );

        assert_eq!(native_refresh_label(native), "Native (59.94 Hz)");
        let whole = punktfunk_core::Mode::exact(2560, 1440, 144_000);
        assert_eq!(native_refresh_label(whole), "Native (144 Hz)");
        assert_eq!(native_refresh_label(film), "Native (30 Hz)");
        let unknown = punktfunk_core::Mode::default();
        assert_eq!(native_refresh_label(unknown), "Native");
    }

    /// The shared device keys read from `extra` with the other clients' defaults, and
    /// write back under the same names.
    #[test]
    fn shared_device_keys_live_in_extra() {
        let mut s = Settings::default();
        assert!(!s.fullscreen_always());
        assert_eq!(s.gamepad_ui(), GamepadUi::WithController);

        let stored: Settings = serde_json::from_str(
            r#"{"fullscreen_always":true,"gamepad_ui_enabled":true,"gamepad_ui_mode":"always"}"#,
        )
        .unwrap();
        assert!(stored.fullscreen_always());
        assert_eq!(stored.gamepad_ui(), GamepadUi::Always);

        s.set_gamepad_ui_always(true);
        s.set_gamepad_ui_enabled(false);
        assert_eq!(s.gamepad_ui(), GamepadUi::Off);
        assert!(s.gamepad_ui_always(), "off keeps the mode");
        s.set_fullscreen_always(true);
        let text = serde_json::to_string(&s).unwrap();
        for key in [FULLSCREEN_ALWAYS_KEY, GAMEPAD_UI_KEY, GAMEPAD_UI_MODE_KEY] {
            assert!(text.contains(&format!("\"{key}\"")), "{key} is written");
        }
        // A mode this build does not know reads as with a controller.
        s.set_gamepad_ui_enabled(true);
        s.extra.insert(GAMEPAD_UI_MODE_KEY.into(), "later".into());
        assert_eq!(s.gamepad_ui(), GamepadUi::WithController);
    }

    /// The Wi-Fi question comes once, after a scan stalled a stream, and never with the lock on.
    #[test]
    fn the_wifi_lock_is_offered_once_after_a_stall() {
        let mut s = Settings::default();
        assert!(!s.wifi_lock_asks(), "no scan stalled a stream");
        assert!(s.note_wifi_scan_stall());
        assert!(!s.note_wifi_scan_stall(), "noted already");
        assert!(s.wifi_lock_asks() && !s.wifi_lock_declined());

        let mut on = s.clone();
        on.wifi_lock = true;
        assert!(!on.wifi_lock_asks(), "the lock is on");
        on.answer_wifi_lock(false);
        assert!(on.wifi_lock, "a no turns nothing off");
        assert!(!on.wifi_lock_declined(), "the lock is on");

        s.answer_wifi_lock(false);
        assert!(!s.wifi_lock && !s.wifi_lock_asks(), "asked before");
        assert!(s.wifi_lock_declined());
    }

    /// A reset reads back as a fresh install, `extra` settings included, and keeps the default
    /// host, the window sizes and the per-host records. Pairing lives in another file.
    #[test]
    fn a_reset_restores_defaults_and_keeps_host_records() {
        let _guard = crate::trust::store_health_lock();
        let path = crate::presets::tests::scratch_dir("settings-reset").join("settings.json");
        let mut changed = Settings {
            width: 2560,
            height: 1440,
            codec: "av1".into(),
            hdr_enabled: false,
            show_advanced: true,
            default_host: Some("desk".into()),
            last_window_w: 1600,
            last_window_h: 900,
            ..Settings::default()
        };
        changed.set_fullscreen_always(true);
        changed.set_gamepad_ui_enabled(false);
        changed.set_gamepad_ui_always(true);
        changed.set_mic_muted(true);
        for (key, value) in [
            ("host_sort", "name".into()),
            ("frob_mode", "fancy".into()),
            ("favorites.ab12", serde_json::json!(["game-1"])),
            (SHELL_WINDOW_KEY, serde_json::json!([1200, 800, 0])),
            (LIBRARY_SHELF_KEY, "ab12".into()),
        ] {
            changed.extra.insert(key.into(), value);
        }
        changed.save_at(&path);

        let reset = Settings::update_at(&path, |s| {
            s.reset_to_defaults();
            true
        });
        let kept = |k: &str| reset.extra.get(k).cloned();
        assert_eq!(kept("favorites.ab12"), Some(serde_json::json!(["game-1"])));
        assert_eq!(
            kept(SHELL_WINDOW_KEY),
            Some(serde_json::json!([1200, 800, 0]))
        );
        assert_eq!(kept(LIBRARY_SHELF_KEY), Some("ab12".into()));
        assert!(
            reset.mic_muted(),
            "the last mute is a record, not a setting"
        );
        let fresh = Settings {
            default_host: Some("desk".into()),
            last_window_w: 1600,
            last_window_h: 900,
            extra: reset.extra.clone(),
            ..Settings::default()
        };
        assert_eq!(reset, fresh, "every setting is back to its default");
        assert_eq!(reset.extra.len(), 4, "the extra settings are gone");
        assert!(!reset.fullscreen_always());
        assert_eq!(reset.gamepad_ui(), GamepadUi::WithController);
        assert_eq!(load_json_or_default::<Settings>(&path), reset, "and saved");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// The mic mute a session starts from is the one the last toggle saved: unmuted on a store
    /// that never held one, and read back through the file.
    #[test]
    fn the_saved_mic_mute_reads_back() {
        let _guard = crate::trust::store_health_lock();
        let path = crate::presets::tests::scratch_dir("settings-mic-muted").join("settings.json");
        assert!(!Settings::default().mic_muted(), "a fresh store is live");
        Settings::update_at(&path, |s| {
            s.set_mic_muted(true);
            true
        });
        assert!(load_json_or_default::<Settings>(&path).mic_muted());
        Settings::update_at(&path, |s| {
            s.set_mic_muted(false);
            true
        });
        assert!(!load_json_or_default::<Settings>(&path).mic_muted());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Unknown keys survive load→save. An empty flatten map adds nothing, so files
    /// without extras do not churn.
    #[test]
    fn settings_unknown_keys_survive_round_trip() {
        let newer = r#"{"width":1920,"height":1080,"frob_mode":"fancy","frob_level":3}"#;
        let s: Settings = serde_json::from_str(newer).unwrap();
        assert_eq!((s.width, s.height), (1920, 1080));
        assert_eq!(
            s.extra.get("frob_mode").and_then(|v| v.as_str()),
            Some("fancy")
        );
        let out = serde_json::to_string(&s).unwrap();
        assert!(out.contains(r#""frob_mode":"fancy""#), "{out}");
        assert!(out.contains(r#""frob_level":3"#), "{out}");
        // No unknown keys → no artifact of the passthrough field.
        let plain = serde_json::to_string(&Settings::default()).unwrap();
        assert!(!plain.contains("extra"), "{plain}");
        assert!(!plain.contains("frob"), "{plain}");
    }

    /// A pad nobody touched plays at full; a set volume reads back, and setting full again
    /// leaves no entry behind.
    #[test]
    fn pad_speaker_volume_defaults_sets_and_drops_at_full() {
        let key = "054c:0ce6:DualSense Wireless Controller";
        let mut s = Settings::default();
        assert_eq!(s.pad_speaker_volume(key), 100);
        s.set_pad_speaker_volume(key, 60);
        assert_eq!(s.pad_speaker_volume(key), 60);
        assert_eq!(s.pad_speaker_volume("other"), 100, "per pad");
        s.set_pad_speaker_volume(key, 100);
        assert_eq!(s.pad_speaker_volume(key), 100);
        assert!(s.pads.is_empty(), "{:?}", s.pads);
    }

    /// The per-pad map survives load, save and load, beside a key this build does not model.
    #[test]
    fn pad_prefs_round_trip_with_unknown_keys() {
        let key = "054c:0ce6:DualSense Wireless Controller";
        let mut s: Settings = serde_json::from_str(r#"{"frob_mode":"fancy"}"#).unwrap();
        s.set_pad_speaker_volume(key, 40);
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.pad_speaker_volume(key), 40);
        assert_eq!(
            back.extra.get("frob_mode").and_then(|v| v.as_str()),
            Some("fancy")
        );
        assert_eq!(back, s);
    }

    /// A reset puts every controller back to its defaults.
    #[test]
    fn a_reset_clears_the_per_pad_settings() {
        let mut s = Settings::default();
        s.set_pad_speaker_volume("054c:0ce6:pad", 30);
        s.reset_to_defaults();
        assert!(s.pads.is_empty(), "{:?}", s.pads);
        assert_eq!(s.pad_speaker_volume("054c:0ce6:pad"), 100);
    }

    /// A retired key (`library_enabled`) must not fail the load, and must survive the
    /// next whole-file write so a downgrade still reads it.
    #[test]
    fn settings_retired_library_key_loads_and_survives() {
        let stored = r#"{"width":1920,"height":1080,"library_enabled":false}"#;
        let s: Settings = serde_json::from_str(stored).unwrap();
        assert_eq!((s.width, s.height), (1920, 1080));
        assert_eq!(
            s.extra.get("library_enabled").and_then(|v| v.as_bool()),
            Some(false)
        );
        let out = serde_json::to_string(&s).unwrap();
        assert!(out.contains(r#""library_enabled":false"#), "{out}");
    }

    /// An older store loads the overlay and settings-screen keys at their defaults, and a corner
    /// the console or Apple already wrote lands in the field, not in `extra`.
    #[test]
    fn overlay_keys_default_and_read_the_stored_corner() {
        let old: Settings = serde_json::from_str(r#"{"width":1920,"height":1080}"#).unwrap();
        assert_eq!(old.hud_placement, "");
        assert_eq!(old.hud_corner(HudCorner::TopLeft), HudCorner::TopLeft);
        assert_eq!(old.stats_scale_pct, 100);
        assert_eq!(old.ui_scale_pct, 100);
        assert!(old.exit_hint);
        assert!(
            old.keep_awake,
            "a store from before the switch keeps the screen awake"
        );
        assert!(!old.show_advanced);

        let placed: Settings =
            serde_json::from_str(r#"{"hud_placement":"bottomTrailing"}"#).unwrap();
        assert_eq!(
            placed.hud_corner(HudCorner::TopLeft),
            HudCorner::BottomRight
        );
        assert!(placed.extra.is_empty(), "{:?}", placed.extra);
    }

    /// Pre-tier store falls back to `show_stats`; setting a tier keeps the legacy bool in sync.
    #[test]
    fn stats_verbosity_migrates_and_round_trips() {
        let mut s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.stats_verbosity(), StatsVerbosity::Normal);
        let off: Settings = serde_json::from_str(r#"{"show_stats":false}"#).unwrap();
        assert_eq!(off.stats_verbosity(), StatsVerbosity::Off);

        s.set_stats_verbosity(StatsVerbosity::Compact);
        assert!(s.show_stats);
        s.set_stats_verbosity(StatsVerbosity::Off);
        assert!(!s.show_stats);

        s.set_stats_verbosity(StatsVerbosity::Detailed);
        let round: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(round.stats_verbosity(), StatsVerbosity::Detailed);
        // Lowercase so the file stays readable.
        assert!(serde_json::to_string(&s).unwrap().contains("\"detailed\""));
    }

    /// A store from before the choice reads the switch it had; a stored choice wins over it.
    #[test]
    fn audio_output_reads_the_legacy_switch() {
        let fresh: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(fresh.audio_output(), AudioOutput::Client);
        let on: Settings = serde_json::from_str(r#"{"keep_host_audio":true}"#).unwrap();
        assert_eq!(on.audio_output(), AudioOutput::Both);
        let picked: Settings =
            serde_json::from_str(r#"{"keep_host_audio":true,"audio_output":"host"}"#).unwrap();
        assert_eq!(picked.audio_output(), AudioOutput::Host);
        let round: Settings = serde_json::from_str(&serde_json::to_string(&on).unwrap()).unwrap();
        assert_eq!(round.audio_output(), AudioOutput::Both);
        assert!(AudioOutput::Host.host_plays() && !AudioOutput::Client.host_plays());
    }

    /// An older store reads the default quality, the dial carries it in hundredths held inside
    /// the bounds, and the caption prices the picture a connect would have the host encode.
    #[test]
    fn pyrowave_quality_reads_as_the_rate_it_needs() {
        use punktfunk_core::transport::{LinkFacts, IFACE_KIND_ETHERNET};
        let old: Settings = serde_json::from_str(r#"{"width":1920,"height":1080}"#).unwrap();
        assert_eq!(old.pyrowave_bpp, 1.6);
        assert_eq!(old.pyrowave_bpp_x100(), 160);
        let past = Settings {
            pyrowave_bpp: 9.0,
            ..Settings::default()
        };
        assert_eq!(past.pyrowave_bpp_x100(), 200);
        let native = punktfunk_core::Mode {
            width: 3840,
            height: 2160,
            refresh_hz: 120,
            refresh_mhz: 0,
        };
        let sdr = Settings {
            hdr_enabled: false,
            ..Settings::default()
        };
        let wire = LinkFacts {
            kind: IFACE_KIND_ETHERNET,
            mbps: 2500,
        };
        assert_eq!(
            sdr.pyrowave_quality_lines(native, wire),
            ("3840\u{d7}2160 at 120 Hz: 1.6 Gbit/s".into(), None)
        );
        // A fixed mode and render scale price what the host would build.
        let half = Settings {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            render_scale: 0.5,
            ..sdr.clone()
        };
        assert_eq!(
            half.pyrowave_quality_lines(native, wire).0,
            "960\u{d7}540 at 60 Hz: 50 Mbit/s"
        );
        // Above 1x a host that scales encodes the view, not the 3840×2160 mode.
        let double = Settings {
            render_scale: 2.0,
            ..half.clone()
        };
        assert_eq!(
            double.pyrowave_quality_lines(native, wire).0,
            "1920\u{d7}1080 at 60 Hz: 199 Mbit/s"
        );
        let (_, warning) = sdr.pyrowave_quality_lines(native, LinkFacts::default());
        assert_eq!(
            warning.as_deref(),
            Some("Needs 1.6 Gbit/s, more than gigabit Ethernet carries.")
        );
    }

    /// One-off beats binding; `""` forces defaults; unknown one-off falls back to
    /// defaults, not the host's preset.
    #[test]
    fn preset_resolution_precedence() {
        use crate::presets::{PresetsFile, StreamPreset};
        let catalog = PresetsFile {
            version: 1,
            presets: vec![
                StreamPreset {
                    id: "aaaaaaaaaaaa".into(),
                    name: "Game".into(),
                    ..StreamPreset::new("")
                },
                StreamPreset {
                    id: "bbbbbbbbbbbb".into(),
                    name: "Work".into(),
                    ..StreamPreset::new("")
                },
                StreamPreset {
                    id: "cccccccccccc".into(),
                    name: "work".into(),
                    ..StreamPreset::new("")
                },
            ],
        };
        let name_of = |p: Option<StreamPreset>| p.map(|p| p.name);

        assert_eq!(resolve_preset(&catalog, None, None, None), None);
        assert_eq!(
            name_of(resolve_preset(&catalog, Some("aaaaaaaaaaaa"), None, None)),
            Some("Game".into())
        );
        assert_eq!(
            name_of(resolve_preset(
                &catalog,
                Some("aaaaaaaaaaaa"),
                None,
                Some("bbbbbbbbbbbb")
            )),
            Some("Work".into())
        );
        assert_eq!(
            name_of(resolve_preset(&catalog, None, None, Some("GAME"))),
            Some("Game".into())
        );
        assert_eq!(
            resolve_preset(&catalog, Some("aaaaaaaaaaaa"), None, Some("")),
            None
        );
        assert_eq!(
            resolve_preset(&catalog, Some("deleted00000"), None, None),
            None
        );
        assert_eq!(
            resolve_preset(&catalog, Some("aaaaaaaaaaaa"), None, Some("nope")),
            None
        );
        assert_eq!(
            resolve_preset(&catalog, Some("aaaaaaaaaaaa"), None, Some("work")),
            None
        );
        // Binding is by id only — a preset named like the bound id must not hijack it.
        assert_eq!(resolve_preset(&catalog, Some("Game"), None, None), None);
    }

    /// A measured bitrate goes where the tested host reads bitrate: the default with no preset,
    /// the preset that overrides it, a choice of both for one that inherits it. A one-off
    /// beats the binding, `""` forces the default, and a dangling reference is no preset.
    #[test]
    fn a_speed_test_writes_the_layer_its_host_reads() {
        use crate::connect::{ConnectRequest, HostTarget};
        use crate::presets::{PresetsFile, StreamPreset};
        use crate::trust::KnownHost;
        let mut fast = StreamPreset {
            id: "aaaaaaaaaaaa".into(),
            name: "Fast".into(),
            ..StreamPreset::new("")
        };
        fast.overrides.bitrate_kbps = Some(80_000);
        let plain = StreamPreset {
            id: "bbbbbbbbbbbb".into(),
            name: "Plain".into(),
            ..StreamPreset::new("")
        };
        let catalog = PresetsFile {
            version: 1,
            presets: vec![fast.clone(), plain.clone()],
        };
        let layer = |bound: Option<&str>, one_off: Option<&str>| {
            let host = KnownHost {
                name: "Den".into(),
                addr: "10.0.0.2".into(),
                fp_hex: "f00d".into(),
                preset_id: bound.map(str::to_string),
                ..Default::default()
            };
            let req = ConnectRequest {
                host: HostTarget::from(&host),
                preset: one_off.map(str::to_string),
                ..Default::default()
            };
            bitrate_layer(&req, &KnownHosts { hosts: vec![host] }, &catalog)
        };
        assert_eq!(layer(None, None), BitrateLayer::Global);
        let (fast_id, plain_id) = (Some("aaaaaaaaaaaa"), Some("bbbbbbbbbbbb"));
        assert_eq!(layer(fast_id, None), BitrateLayer::Preset(fast));
        assert_eq!(layer(plain_id, None), BitrateLayer::Ask(plain.clone()));
        assert_eq!(layer(fast_id, Some("plain")), BitrateLayer::Ask(plain));
        assert_eq!(layer(fast_id, Some("")), BitrateLayer::Global);
        assert_eq!(layer(Some("deleted00000"), None), BitrateLayer::Global);
    }

    /// A title's binding sits between the one-off and the host's default: more specific
    /// than the host, still overridable for a single launch. A dangling one falls through
    /// to the host rather than to the defaults.
    #[test]
    fn a_title_binding_outranks_the_host_and_yields_to_a_one_off() {
        use crate::presets::{PresetsFile, StreamPreset};
        let catalog = PresetsFile {
            version: 1,
            presets: vec![
                StreamPreset {
                    id: "aaaaaaaaaaaa".into(),
                    name: "Game".into(),
                    ..StreamPreset::new("")
                },
                StreamPreset {
                    id: "bbbbbbbbbbbb".into(),
                    name: "Work".into(),
                    ..StreamPreset::new("")
                },
            ],
        };
        let name_of = |p: Option<StreamPreset>| p.map(|p| p.name);
        let (host, game) = (Some("aaaaaaaaaaaa"), Some("bbbbbbbbbbbb"));

        assert_eq!(
            name_of(resolve_preset(&catalog, host, game, None)),
            Some("Work".into())
        );
        // No binding on the title: the host's default is what it inherits.
        assert_eq!(
            name_of(resolve_preset(&catalog, host, None, None)),
            Some("Game".into())
        );
        // A pinned card's one-off still wins over both.
        assert_eq!(
            name_of(resolve_preset(&catalog, host, game, Some("Game"))),
            Some("Game".into())
        );
        // `--preset ""` forces the globals past a title binding too.
        assert_eq!(resolve_preset(&catalog, host, game, Some("")), None);
        // Deleted title preset: the host's default stands, not the defaults.
        assert_eq!(
            name_of(resolve_preset(&catalog, host, Some("deleted00000"), None)),
            Some("Game".into())
        );
        assert_eq!(
            resolve_preset(&catalog, None, Some("deleted00000"), None),
            None
        );
    }

    /// A field the host set replaces the device's; one it left unset keeps it.
    #[test]
    fn game_overrides_replace_hdr_and_the_pad_only_where_set() {
        use punktfunk_core::game_overrides::GameOverrides;
        let mut s = Settings {
            hdr_enabled: true,
            gamepad: "xboxone".into(),
            ..Default::default()
        };
        s.apply_game_overrides(&GameOverrides {
            hdr: Some(false),
            ..Default::default()
        });
        assert!(!s.hdr_enabled);
        assert_eq!(s.gamepad, "xboxone", "no pad set, the device's stays");
        s.apply_game_overrides(&GameOverrides {
            gamepad: Some("dualsense".into()),
            ..Default::default()
        });
        assert!(!s.hdr_enabled, "no HDR set, the last value stays");
        assert_eq!(s.gamepad, "dualsense");
    }
}
