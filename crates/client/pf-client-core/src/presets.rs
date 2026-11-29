//! Named setting-override bundles applied on top of global [`Settings`].
//!
//! An overlay is sparse `Option`s, not a snapshot. `Some(x)` is written on
//! touch and `None` on an explicit reset — never by diffing against the
//! current global. A `Some` equal to today's global is a pin: the preset
//! keeps `x` when the global later moves.
//!
//! The catalog is `client-presets.json` beside the settings file, not
//! inside it: settings writers load-modify-save the whole file with no
//! merge. Written temp+rename. Host→preset binding lives on
//! [`crate::trust::KnownHost`], not here.
//!
//! Design: `design/client-settings-profiles.md`.

use crate::trust::{
    config_dir, load_json, read_json, write_atomic, FileStamp, Settings, StatsVerbosity,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// Bumped only for a breaking shape change; additive fields ride `extra`.
pub const PRESETS_VERSION: u32 = 1;

/// Sparse overlay of presetable (tier-P) settings. `None` inherits the
/// live global. Host properties (tier H) and this device's hardware
/// (tier G) are absent.
///
/// `host_screen` is presetable with no global row: a host's default is the
/// pick on that host's card, so the global stays empty.
///
/// `extra` is the don't-clobber bag: a load→save on an older client must
/// not erase a newer client's unknown key.
#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsOverlay {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_hz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_window: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pyrowave_bpp: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub render_scale: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_fit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screens: Option<String>,
    /// The role or monitor a connect with this preset asks the host for: `only`, `main`,
    /// `second` or `monitor:<connector>`. `None` is the pick on the host's card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_screen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdr_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_444: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ten_bit_sdr: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compositor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_channels: Option<u8>,
    /// How the host is streamed, not this device's hardware — that is why
    /// it is presetable rather than tier-G. Shared key across clients.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_host_audio: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mic_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub echo_cancel: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub touch_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mouse_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invert_scroll: Option<bool>,
    /// Whole ring blob: inherit the default, or own the ring and shortcuts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlay_actions: Option<String>,
    /// Whole shortcuts blob, like the ring's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shortcuts: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inhibit_shortcuts: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gamepad: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gamepad_forwarding: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_buttons: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guide_gesture: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats_verbosity: Option<StatsVerbosity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fullscreen_on_stream: Option<bool>,
    /// First-class so a preset authored on any client applies here
    /// instead of riding `extra` unapplied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub present_priority: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smooth_buffer: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vsync: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_vrr: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl SettingsOverlay {
    pub fn apply(&self, base: &Settings) -> Settings {
        let mut s = base.clone();
        if let Some(v) = self.width {
            s.width = v;
        }
        if let Some(v) = self.height {
            s.height = v;
        }
        if let Some(v) = self.refresh_hz {
            s.refresh_hz = v;
        }
        if let Some(v) = self.match_window {
            s.match_window = v;
        }
        if let Some(v) = self.bitrate_kbps {
            s.bitrate_kbps = v;
        }
        if let Some(v) = self.pyrowave_bpp {
            s.pyrowave_bpp = v;
        }
        if let Some(v) = self.render_scale {
            s.render_scale = v;
        }
        if let Some(v) = &self.video_fit {
            s.video_fit = v.clone();
        }
        if let Some(v) = &self.screens {
            s.screens = v.clone();
        }
        if let Some(v) = &self.host_screen {
            s.host_screen = v.clone();
        }
        if let Some(v) = &self.codec {
            s.codec = v.clone();
        }
        if let Some(v) = self.hdr_enabled {
            s.hdr_enabled = v;
        }
        if let Some(v) = self.enable_444 {
            s.enable_444 = v;
        }
        if let Some(v) = self.ten_bit_sdr {
            s.ten_bit_sdr = v;
        }
        if let Some(v) = &self.compositor {
            s.compositor = v.clone();
        }
        if let Some(v) = self.audio_channels {
            s.audio_channels = v;
        }
        if let Some(v) = &self.audio_format {
            s.audio_format = v.clone();
        }
        if let Some(v) = self.keep_host_audio {
            s.keep_host_audio = v;
        }
        if let Some(v) = self.mic_enabled {
            s.mic_enabled = v;
        }
        if let Some(v) = self.echo_cancel {
            s.echo_cancel = v;
        }
        if let Some(v) = &self.touch_mode {
            s.touch_mode = v.clone();
        }
        if let Some(v) = &self.mouse_mode {
            s.mouse_mode = v.clone();
        }
        if let Some(v) = self.invert_scroll {
            s.invert_scroll = v;
        }
        if let Some(v) = &self.overlay_actions {
            s.overlay_actions = v.clone();
        }
        if let Some(v) = &self.shortcuts {
            s.shortcuts = v.clone();
        }
        if let Some(v) = self.inhibit_shortcuts {
            s.inhibit_shortcuts = v;
        }
        if let Some(v) = &self.gamepad {
            s.gamepad = v.clone();
        }
        if let Some(v) = self.gamepad_forwarding {
            s.gamepad_forwarding = v;
        }
        if let Some(v) = &self.system_buttons {
            s.system_buttons = v.clone();
        }
        if let Some(v) = &self.guide_gesture {
            s.guide_gesture = v.clone();
        }
        if let Some(v) = self.stats_verbosity {
            // Through the setter so the legacy `show_stats` bool stays coherent.
            s.set_stats_verbosity(v);
        }
        if let Some(v) = self.fullscreen_on_stream {
            s.fullscreen_on_stream = v;
        }
        if let Some(v) = &self.present_priority {
            s.present_priority = v.clone();
        }
        if let Some(v) = self.smooth_buffer {
            s.smooth_buffer = v;
        }
        if let Some(v) = self.vsync {
            s.vsync = v;
        }
        if let Some(v) = self.allow_vrr {
            s.allow_vrr = v;
        }
        s
    }

    /// Drop one override by serialised field name. `resolution` is the alias
    /// for the width/height/match-window tri-state one control drives.
    pub fn clear(&mut self, field: &str) -> bool {
        match field {
            "resolution" => {
                self.width = None;
                self.height = None;
                self.match_window = None;
            }
            "width" => self.width = None,
            "height" => self.height = None,
            "refresh_hz" => self.refresh_hz = None,
            "match_window" => self.match_window = None,
            "bitrate_kbps" => self.bitrate_kbps = None,
            "pyrowave_bpp" => self.pyrowave_bpp = None,
            "render_scale" => self.render_scale = None,
            "video_fit" => self.video_fit = None,
            "screens" => self.screens = None,
            "host_screen" => self.host_screen = None,
            "codec" => self.codec = None,
            "hdr_enabled" => self.hdr_enabled = None,
            "enable_444" => self.enable_444 = None,
            "ten_bit_sdr" => self.ten_bit_sdr = None,
            "compositor" => self.compositor = None,
            "audio_channels" => self.audio_channels = None,
            "audio_format" => self.audio_format = None,
            "keep_host_audio" => self.keep_host_audio = None,
            "mic_enabled" => self.mic_enabled = None,
            "echo_cancel" => self.echo_cancel = None,
            "touch_mode" => self.touch_mode = None,
            "mouse_mode" => self.mouse_mode = None,
            "invert_scroll" => self.invert_scroll = None,
            "overlay_actions" => self.overlay_actions = None,
            "shortcuts" => self.shortcuts = None,
            "inhibit_shortcuts" => self.inhibit_shortcuts = None,
            "gamepad" => self.gamepad = None,
            "gamepad_forwarding" => self.gamepad_forwarding = None,
            "system_buttons" => self.system_buttons = None,
            "guide_gesture" => self.guide_gesture = None,
            "stats_verbosity" => self.stats_verbosity = None,
            "fullscreen_on_stream" => self.fullscreen_on_stream = None,
            "present_priority" => self.present_priority = None,
            "smooth_buffer" => self.smooth_buffer = None,
            "vsync" => self.vsync = None,
            "allow_vrr" => self.allow_vrr = None,
            _ => return false,
        }
        true
    }

    /// Pin one field at `from`'s value, by the names [`Self::clear`] takes. `resolution` pins
    /// its three fields together. An empty `host_screen` clears it: empty is the host card's
    /// pick, which is what no pin means. False for a name the overlay does not carry.
    pub fn pin(&mut self, field: &str, from: &Settings) -> bool {
        let s = from;
        match field {
            "resolution" => {
                self.width = Some(s.width);
                self.height = Some(s.height);
                self.match_window = Some(s.match_window);
            }
            "width" => self.width = Some(s.width),
            "height" => self.height = Some(s.height),
            "refresh_hz" => self.refresh_hz = Some(s.refresh_hz),
            "match_window" => self.match_window = Some(s.match_window),
            "bitrate_kbps" => self.bitrate_kbps = Some(s.bitrate_kbps),
            "pyrowave_bpp" => self.pyrowave_bpp = Some(s.pyrowave_bpp),
            "render_scale" => self.render_scale = Some(s.render_scale),
            "video_fit" => self.video_fit = Some(s.video_fit.clone()),
            "screens" => self.screens = Some(s.screens.clone()),
            "host_screen" => {
                self.host_screen = Some(s.host_screen.clone()).filter(|v| !v.is_empty());
            }
            "codec" => self.codec = Some(s.codec.clone()),
            "hdr_enabled" => self.hdr_enabled = Some(s.hdr_enabled),
            "enable_444" => self.enable_444 = Some(s.enable_444),
            "ten_bit_sdr" => self.ten_bit_sdr = Some(s.ten_bit_sdr),
            "compositor" => self.compositor = Some(s.compositor.clone()),
            "audio_channels" => self.audio_channels = Some(s.audio_channels),
            "audio_format" => self.audio_format = Some(s.audio_format.clone()),
            "keep_host_audio" => self.keep_host_audio = Some(s.keep_host_audio),
            "mic_enabled" => self.mic_enabled = Some(s.mic_enabled),
            "echo_cancel" => self.echo_cancel = Some(s.echo_cancel),
            "touch_mode" => self.touch_mode = Some(s.touch_mode.clone()),
            "mouse_mode" => self.mouse_mode = Some(s.mouse_mode.clone()),
            "invert_scroll" => self.invert_scroll = Some(s.invert_scroll),
            "overlay_actions" => self.overlay_actions = Some(s.overlay_actions.clone()),
            "shortcuts" => self.shortcuts = Some(s.shortcuts.clone()),
            "inhibit_shortcuts" => self.inhibit_shortcuts = Some(s.inhibit_shortcuts),
            "gamepad" => self.gamepad = Some(s.gamepad.clone()),
            "gamepad_forwarding" => self.gamepad_forwarding = Some(s.gamepad_forwarding),
            "system_buttons" => self.system_buttons = Some(s.system_buttons.clone()),
            "guide_gesture" => self.guide_gesture = Some(s.guide_gesture.clone()),
            "stats_verbosity" => self.stats_verbosity = Some(s.stats_verbosity()),
            "fullscreen_on_stream" => self.fullscreen_on_stream = Some(s.fullscreen_on_stream),
            "present_priority" => self.present_priority = Some(s.present_priority.clone()),
            "smooth_buffer" => self.smooth_buffer = Some(s.smooth_buffer),
            "vsync" => self.vsync = Some(s.vsync),
            "allow_vrr" => self.allow_vrr = Some(s.allow_vrr),
            _ => return false,
        }
        true
    }

    /// Whether this overlay holds a value for `field`, by the names [`Self::clear`] takes.
    pub fn overrides(&self, field: &str) -> bool {
        match field {
            "resolution" => {
                self.width.is_some() || self.height.is_some() || self.match_window.is_some()
            }
            "width" => self.width.is_some(),
            "height" => self.height.is_some(),
            "refresh_hz" => self.refresh_hz.is_some(),
            "match_window" => self.match_window.is_some(),
            "bitrate_kbps" => self.bitrate_kbps.is_some(),
            "pyrowave_bpp" => self.pyrowave_bpp.is_some(),
            "render_scale" => self.render_scale.is_some(),
            "video_fit" => self.video_fit.is_some(),
            "screens" => self.screens.is_some(),
            "host_screen" => self.host_screen.is_some(),
            "codec" => self.codec.is_some(),
            "hdr_enabled" => self.hdr_enabled.is_some(),
            "enable_444" => self.enable_444.is_some(),
            "ten_bit_sdr" => self.ten_bit_sdr.is_some(),
            "compositor" => self.compositor.is_some(),
            "audio_channels" => self.audio_channels.is_some(),
            "audio_format" => self.audio_format.is_some(),
            "keep_host_audio" => self.keep_host_audio.is_some(),
            "mic_enabled" => self.mic_enabled.is_some(),
            "echo_cancel" => self.echo_cancel.is_some(),
            "touch_mode" => self.touch_mode.is_some(),
            "mouse_mode" => self.mouse_mode.is_some(),
            "invert_scroll" => self.invert_scroll.is_some(),
            "overlay_actions" => self.overlay_actions.is_some(),
            "shortcuts" => self.shortcuts.is_some(),
            "inhibit_shortcuts" => self.inhibit_shortcuts.is_some(),
            "gamepad" => self.gamepad.is_some(),
            "gamepad_forwarding" => self.gamepad_forwarding.is_some(),
            "system_buttons" => self.system_buttons.is_some(),
            "guide_gesture" => self.guide_gesture.is_some(),
            "stats_verbosity" => self.stats_verbosity.is_some(),
            "fullscreen_on_stream" => self.fullscreen_on_stream.is_some(),
            "present_priority" => self.present_priority.is_some(),
            "smooth_buffer" => self.smooth_buffer.is_some(),
            "vsync" => self.vsync.is_some(),
            "allow_vrr" => self.allow_vrr.is_some(),
            _ => false,
        }
    }

    /// True when nothing is overridden. Unknown-key carry-through counts:
    /// a preset that only holds a newer client's field is not empty.
    pub fn is_empty(&self) -> bool {
        *self == SettingsOverlay::default()
    }
}

/// Named override bundle. `id` is stable across renames; bindings and
/// deep links point at it, never at the name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamPreset {
    pub id: String,
    /// User-facing; unique case-insensitively (menus are ambiguous otherwise).
    /// Editing UIs check [`PresetsFile::name_taken`].
    pub name: String,
    /// Optional `#RRGGBB` chip. The schema reserves it; a UI may ignore it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(default)]
    pub overrides: SettingsOverlay,
    /// Unknown keys a newer client wrote — preserved across a load→save round-trip.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl StreamPreset {
    /// Empty preset: inherits everything. Start from another via Duplicate.
    pub fn new(name: impl Into<String>) -> StreamPreset {
        StreamPreset {
            id: new_preset_id(),
            name: name.into(),
            accent: None,
            overrides: SettingsOverlay::default(),
            extra: BTreeMap::new(),
        }
    }

    /// The Second screen starter: the role pinned and nothing else, named after the role, or
    /// "Second screen 2" and on while `taken` says a name is in use. The caller adds and saves it.
    pub fn second_screen(taken: impl Fn(&str) -> bool) -> StreamPreset {
        let mut p = StreamPreset::new(free_name(pf_l10n::client::screen_role_second(), taken));
        p.overrides.host_screen = Some("second".into());
        p
    }
}

/// `base` while `taken` lets it through, else the first free "base N" from 2.
fn free_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    std::iter::once(base.to_string())
        .chain((2u32..).map(|n| format!("{base} {n}")))
        .find(|n| !taken(n))
        .unwrap_or_default()
}

/// Outcome of a `preset=` / `--preset` reference. Ambiguity refuses
/// rather than picking the first match (`design/client-deep-links.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Found,
    NotFound,
    /// More than one preset carries this name (case-insensitively).
    Ambiguous,
}

/// Client-wide catalog. Per-host binding lives on the host record, not here.
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub struct PresetsFile {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub presets: Vec<StreamPreset>,
}

/// The catalog's file.
const FILE: &str = "client-presets.json";
/// Its pre-rename file (`design/preset-rename.md`), kept as a mirror so a client older
/// than the rename still finds the presets.
const LEGACY_FILE: &str = "client-profiles.json";

/// [`LEGACY_FILE`] in its old shape.
#[derive(Serialize, Deserialize)]
struct LegacyFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    profiles: Vec<StreamPreset>,
    /// Set by this client's mirror. An older client drops unknown keys when it saves, so a
    /// file without it holds that client's edits.
    #[serde(default)]
    mirror: bool,
}

impl PresetsFile {
    /// Stored catalog, or empty. A missing or unreadable file is "no presets",
    /// never an error — streaming must not hinge on this file existing.
    pub fn load() -> PresetsFile {
        config_dir()
            .map(|dir| Self::load_from(&dir))
            .unwrap_or_default()
    }

    /// [`load`](Self::load), or `None` while both catalog files are as `seen` recorded them.
    pub fn load_if_changed(seen: &mut FileStamp) -> Option<PresetsFile> {
        let dir = config_dir().ok()?;
        seen.moved(&[&dir.join(FILE), &dir.join(LEGACY_FILE)])
            .then(|| Self::load_from(&dir))
    }

    fn load_from(dir: &Path) -> PresetsFile {
        Self::pick(
            load_json(&dir.join(FILE)),
            load_json(&dir.join(LEGACY_FILE)),
        )
    }

    /// The newer of the catalog and its mirror; neither is no presets.
    fn pick(current: Option<PresetsFile>, legacy: Option<LegacyFile>) -> PresetsFile {
        match (current, legacy) {
            (Some(current), Some(old)) if old.mirror => current,
            (Some(current), None) => current,
            // No mirror mark: written before this client first saved, or by an older client
            // since, so it is the newest catalog. A marked one stands in for a lost new file.
            (_, Some(old)) => PresetsFile {
                version: old.version,
                presets: old.profiles,
            },
            (None, None) => PresetsFile::default(),
        }
    }

    /// Persist temp+rename so a crash or full disk mid-write leaves the previous catalog intact.
    pub fn save(&mut self) -> anyhow::Result<()> {
        self.save_to(&config_dir()?)
    }

    /// Load the catalog, apply `f`, save: a shell's edit, so another process's write in
    /// between survives. A catalog file that exists but can't be read refuses the edit, so no
    /// save replaces it.
    pub fn update<R>(f: impl FnOnce(&mut PresetsFile) -> R) -> anyhow::Result<R> {
        let dir = config_dir()?;
        let mut catalog = Self::pick(
            read_json(&dir.join(FILE))?,
            read_json(&dir.join(LEGACY_FILE))?,
        );
        let r = f(&mut catalog);
        catalog.save_to(&dir)?;
        Ok(r)
    }

    /// The mirror goes first. If it fails, the save fails before the new file changes, so no
    /// later load prefers a stale mirror over an edit that was reported saved.
    fn save_to(&mut self, dir: &Path) -> anyhow::Result<()> {
        self.version = PRESETS_VERSION;
        std::fs::create_dir_all(dir)?;
        let mirror = LegacyFile {
            version: self.version,
            profiles: self.presets.clone(),
            mirror: true,
        };
        write_atomic(&dir.join(LEGACY_FILE), &serde_json::to_vec_pretty(&mirror)?)?;
        write_atomic(&dir.join(FILE), &serde_json::to_vec_pretty(self)?)?;
        FileStamp::saved();
        Ok(())
    }

    pub fn find_by_id(&self, id: &str) -> Option<&StreamPreset> {
        self.presets.iter().find(|p| p.id == id)
    }

    /// Exact id first, then a unique case-insensitive name. Ambiguous names
    /// are [`Resolution::Ambiguous`], never the first match.
    pub fn resolve(&self, reference: &str) -> (Option<&StreamPreset>, Resolution) {
        if let Some(p) = self.find_by_id(reference) {
            return (Some(p), Resolution::Found);
        }
        let mut hits = self
            .presets
            .iter()
            .filter(|p| p.name.eq_ignore_ascii_case(reference));
        match (hits.next(), hits.next()) {
            (Some(p), None) => (Some(p), Resolution::Found),
            (Some(_), Some(_)) => (None, Resolution::Ambiguous),
            _ => (None, Resolution::NotFound),
        }
    }

    /// Copy a preset's overrides and accent under the first free "Name N" and return the
    /// copy's id; `None` when `id` names no preset. The caller saves.
    pub fn duplicate(&mut self, id: &str) -> Option<String> {
        let source = self.find_by_id(id)?.clone();
        let mut copy = StreamPreset::new(free_name(&source.name, |n| self.name_taken(n, None)));
        copy.overrides = source.overrides;
        copy.accent = source.accent;
        let copy_id = copy.id.clone();
        self.presets.push(copy);
        Some(copy_id)
    }

    /// True if another preset already uses this name (case-insensitive).
    /// `except` is the preset being renamed, so "Work" → "work" is allowed.
    pub fn name_taken(&self, name: &str, except: Option<&str>) -> bool {
        self.presets
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(name) && Some(p.id.as_str()) != except)
    }
}

/// 12 lowercase hex chars, the shape of the host's library and profile ids, from
/// `rand::random`.
pub fn new_preset_id() -> String {
    let b: [u8; 6] = rand::random();
    hex_lower(&b)
}

/// Random UUID-v4 in 8-4-4-4-12 form — host-record identity, matching
/// Apple's `StoredHost.id` so a deep-link host-ref is one format everywhere.
pub fn new_record_uuid() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40; // version 4
    b[8] = (b[8] & 0x3f) | 0x80; // RFC 4122 variant
    let h = hex_lower(&b);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Every name `clear` takes, `pin` and `overrides` take too, and pin and clear undo each
    /// other.
    #[test]
    fn pin_and_clear_take_the_same_names() {
        let names = [
            "resolution",
            "width",
            "height",
            "refresh_hz",
            "match_window",
            "bitrate_kbps",
            "pyrowave_bpp",
            "render_scale",
            "video_fit",
            "screens",
            "host_screen",
            "codec",
            "hdr_enabled",
            "enable_444",
            "ten_bit_sdr",
            "compositor",
            "audio_channels",
            "audio_format",
            "keep_host_audio",
            "mic_enabled",
            "echo_cancel",
            "touch_mode",
            "mouse_mode",
            "invert_scroll",
            "overlay_actions",
            "shortcuts",
            "inhibit_shortcuts",
            "gamepad",
            "gamepad_forwarding",
            "system_buttons",
            "guide_gesture",
            "stats_verbosity",
            "fullscreen_on_stream",
            "present_priority",
            "smooth_buffer",
            "vsync",
            "allow_vrr",
        ];
        // The global host screen is always empty; a preset editor steps its value in.
        let from = Settings {
            host_screen: "second".into(),
            ..Settings::default()
        };
        for name in names {
            let mut o = SettingsOverlay::default();
            assert!(!o.overrides(name), "{name}");
            assert!(o.pin(name, &from), "{name}");
            assert!(o.overrides(name) && !o.is_empty(), "{name}");
            assert!(o.clear(name), "{name}");
            assert!(o.is_empty(), "{name}");
        }
        let mut o = SettingsOverlay::default();
        assert!(!o.pin("start_in", &from), "a device key is never pinned");
        // A pin at the global's own value is still a pin.
        o.pin("codec", &from);
        assert_eq!(o.apply(&from).codec, from.codec);
        assert!(o.overrides("codec"));
    }

    #[test]
    fn a_duplicate_takes_the_first_free_name_and_the_overrides() {
        let mut work = StreamPreset::new("Work");
        work.overrides.bitrate_kbps = Some(8000);
        work.accent = Some("#ff0000".into());
        let mut catalog = PresetsFile {
            version: 0,
            presets: vec![work.clone(), StreamPreset::new("work 2")],
        };
        let id = catalog.duplicate(&work.id).expect("a copy");
        let copy = catalog.find_by_id(&id).expect("stored");
        assert_eq!(copy.name, "Work 3");
        assert_eq!(copy.overrides, work.overrides);
        assert_eq!(copy.accent, work.accent);
        assert_eq!(catalog.duplicate("gone"), None);
    }

    /// A preset's host screen applies over the always-empty global, and pinning it empty is
    /// no pin: the host card's pick.
    #[test]
    fn host_screen_is_a_preset_field_with_no_global_value() {
        let base = Settings::default();
        assert_eq!(base.host_screen, "");
        let json = serde_json::to_value(&base).unwrap();
        assert!(
            json.get("host_screen").is_none(),
            "the global file never holds it"
        );

        let o: SettingsOverlay =
            serde_json::from_str(r#"{"host_screen":"monitor:HDMI-A-1"}"#).unwrap();
        assert!(o.extra.is_empty());
        assert_eq!(o.apply(&base).host_screen, "monitor:HDMI-A-1");

        let mut o = o;
        assert!(o.pin("host_screen", &base));
        assert_eq!(o.host_screen, None, "empty is the host card's pick");
        assert!(o.is_empty());
    }

    /// The starter pins the second screen and nothing else, under the role's name or the first
    /// free "Second screen N".
    #[test]
    fn the_second_screen_starter_takes_a_free_name() {
        let p = StreamPreset::second_screen(|_| false);
        assert_eq!(p.name, "Second screen");
        let want = SettingsOverlay {
            host_screen: Some("second".into()),
            ..Default::default()
        };
        assert_eq!(p.overrides, want);
        let catalog = PresetsFile {
            version: 1,
            presets: vec![
                StreamPreset::new("second SCREEN"),
                StreamPreset::new("Second screen 2"),
            ],
        };
        let p = StreamPreset::second_screen(|n| catalog.name_taken(n, None));
        assert_eq!(p.name, "Second screen 3");

        let raw = include_str!("../../../../clients/shared/screen-rows-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).unwrap();
        for case in file["starter_cases"].as_array().unwrap() {
            let taken: Vec<&str> = (case["taken"].as_array().unwrap().iter())
                .map(|n| n.as_str().unwrap())
                .collect();
            let p =
                StreamPreset::second_screen(|n| taken.iter().any(|t| t.eq_ignore_ascii_case(n)));
            assert_eq!(p.name, case["name"], "{case}");
            assert_eq!(
                serde_json::to_value(&p.overrides).unwrap(),
                case["overrides"]
            );
        }
    }

    #[test]
    fn overlay_applies_only_what_it_overrides() {
        let base = Settings {
            width: 1920,
            height: 1080,
            bitrate_kbps: 20000,
            codec: "hevc".into(),
            ..Default::default()
        };

        let empty = SettingsOverlay::default();
        let out = empty.apply(&base);
        assert_eq!((out.width, out.height), (1920, 1080));
        assert_eq!(out.bitrate_kbps, 20000);
        assert_eq!(out.pyrowave_bpp, punktfunk_core::pyrowave::BPP_DEFAULT);
        assert_eq!(out.codec, "hevc");
        assert!(
            out.gamepad_forwarding,
            "default on, and an empty overlay leaves it alone"
        );
        assert!(empty.is_empty());

        let overlay = SettingsOverlay {
            width: Some(3840),
            height: Some(2160),
            refresh_hz: Some(120),
            bitrate_kbps: Some(80000),
            pyrowave_bpp: Some(1.0),
            render_scale: Some(1.5),
            codec: Some("av1".into()),
            hdr_enabled: Some(false),
            compositor: Some("gamescope".into()),
            audio_channels: Some(6),
            mic_enabled: Some(true),
            echo_cancel: Some(false),
            touch_mode: Some("pointer".into()),
            mouse_mode: Some("desktop".into()),
            invert_scroll: Some(true),
            inhibit_shortcuts: Some(false),
            gamepad: Some("dualsense".into()),
            gamepad_forwarding: Some(false),
            system_buttons: Some("local".into()),
            guide_gesture: Some("on".into()),
            match_window: Some(true),
            fullscreen_on_stream: Some(false),
            stats_verbosity: Some(StatsVerbosity::Detailed),
            present_priority: Some("smooth".into()),
            smooth_buffer: Some(3),
            vsync: Some(false),
            allow_vrr: Some(false),
            ..Default::default()
        };
        assert!(!overlay.is_empty());
        let out = overlay.apply(&base);
        assert_eq!((out.width, out.height, out.refresh_hz), (3840, 2160, 120));
        assert_eq!(out.bitrate_kbps, 80000);
        assert_eq!(out.pyrowave_bpp, 1.0);
        assert_eq!(out.render_scale, 1.5);
        assert_eq!(out.codec, "av1");
        assert!(!out.hdr_enabled);
        assert_eq!(out.compositor, "gamescope");
        assert_eq!(out.audio_channels, 6);
        assert!(out.mic_enabled);
        assert!(!out.echo_cancel);
        assert_eq!(out.touch_mode, "pointer");
        assert_eq!(out.mouse_mode, "desktop");
        assert!(out.invert_scroll);
        assert!(!out.inhibit_shortcuts);
        assert_eq!(out.gamepad, "dualsense");
        assert!(!out.gamepad_forwarding);
        assert_eq!(out.system_buttons, "local");
        assert_eq!(out.guide_gesture, "on");
        assert!(out.match_window);
        assert!(!out.fullscreen_on_stream);
        assert_eq!(out.stats_verbosity(), StatsVerbosity::Detailed);
        assert_eq!(out.present_priority, "smooth");
        assert_eq!(out.smooth_buffer, 3);
        assert!(!out.vsync);
        assert!(!out.allow_vrr);
        // Through the setter, so the legacy `show_stats` bool stays coherent.
        assert!(out.show_stats);
        // Tier-G/H fields are not in the overlay — decoder, endpoints, clipboard survive.
        assert_eq!(out.decoder, base.decoder);
        assert_eq!(out.speaker_device, base.speaker_device);

        // Equal to the base is still an override: a later global change must not move it.
        let pin = SettingsOverlay {
            bitrate_kbps: Some(20000),
            ..Default::default()
        };
        assert!(!pin.is_empty());
        let mut moved = base.clone();
        moved.bitrate_kbps = 50000;
        assert_eq!(pin.apply(&moved).bitrate_kbps, 20000);
    }

    #[test]
    fn echo_cancel_is_a_first_class_override() {
        let base = Settings::default();
        assert!(base.echo_cancel, "the setting ships on");

        let mut o = SettingsOverlay::default();
        let mut after = base.clone();
        after.echo_cancel = false;
        o.pin("echo_cancel", &after);
        assert_eq!(o.echo_cancel, Some(false));
        assert!(!o.apply(&base).echo_cancel);
        assert!(
            o.extra.is_empty(),
            "modelled fields must never land in the passthrough"
        );

        let text = serde_json::to_string(&o).unwrap();
        assert!(text.contains("\"echo_cancel\":false"), "{text}");
        let from_apple: SettingsOverlay =
            serde_json::from_str(r#"{"mic_enabled":true,"echo_cancel":false}"#).unwrap();
        assert_eq!(from_apple.echo_cancel, Some(false));
        assert!(from_apple.extra.is_empty());

        assert!(o.clear("echo_cancel"));
        assert_eq!(o.echo_cancel, None);
        assert!(o.is_empty());
    }

    #[test]
    fn overlay_actions_is_a_first_class_override() {
        let base = Settings::default();
        assert!(
            base.overlay_actions.is_empty(),
            "empty = the platform default ring"
        );
        let blob = r#"{"v":2,"ring":["mic"]}"#;

        let mut o = SettingsOverlay::default();
        let mut after = base.clone();
        after.overlay_actions = blob.into();
        o.pin("overlay_actions", &after);
        assert_eq!(o.overlay_actions.as_deref(), Some(blob));
        assert_eq!(o.apply(&base).overlay_actions, blob);
        assert!(o.extra.is_empty());

        let text = serde_json::to_string(&o).unwrap();
        assert!(text.contains("\"overlay_actions\":"), "{text}");
        let from_apple: SettingsOverlay =
            serde_json::from_str(r#"{"overlay_actions":"{\"v\":2}"}"#).unwrap();
        assert_eq!(from_apple.overlay_actions.as_deref(), Some("{\"v\":2}"));
        assert!(from_apple.extra.is_empty());

        assert!(o.clear("overlay_actions"));
        assert!(o.is_empty());
    }

    /// Unmodelled keys survive load→save in `extra` without applying. This
    /// field must be first-class or a lossless preset would stream Opus.
    #[test]
    fn audio_format_is_a_first_class_override() {
        let base = Settings::default();
        assert_eq!(
            base.audio_format,
            crate::audio_format::AUDIO_FORMAT_OPUS,
            "the setting ships off"
        );

        let mut o = SettingsOverlay::default();
        let mut after = base.clone();
        after.audio_format = crate::audio_format::AUDIO_FORMAT_LOSSLESS_96.into();
        o.pin("audio_format", &after);
        assert_eq!(o.audio_format.as_deref(), Some("lossless96"));
        assert_eq!(o.apply(&base).audio_format, "lossless96");
        assert!(
            o.extra.is_empty(),
            "modelled fields must never land in the passthrough"
        );

        let text = serde_json::to_string(&o).unwrap();
        assert!(text.contains("\"audio_format\":\"lossless96\""), "{text}");
        let from_android: SettingsOverlay =
            serde_json::from_str(r#"{"audio_channels":2,"audio_format":"lossless48"}"#).unwrap();
        assert_eq!(from_android.audio_format.as_deref(), Some("lossless48"));
        assert!(from_android.extra.is_empty());
        assert_eq!(from_android.apply(&base).audio_format, "lossless48");

        assert!(o.clear("audio_format"));
        assert_eq!(o.audio_format, None);
        assert!(o.is_empty());
        // Inherit the global — not a remembered "lossless96".
        assert_eq!(
            o.apply(&base).audio_format,
            crate::audio_format::AUDIO_FORMAT_OPUS
        );
    }

    #[test]
    fn video_fit_is_a_first_class_override() {
        let base = Settings::default();
        assert_eq!(base.video_fit, "fit", "bars by default");
        let old_store: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old_store.video_fit, "fit");

        let mut o = SettingsOverlay::default();
        let mut after = base.clone();
        after.video_fit = "crop".into();
        o.pin("video_fit", &after);
        assert_eq!(o.video_fit.as_deref(), Some("crop"));
        assert_eq!(o.apply(&base).video_fit, "crop");
        assert!(o.extra.is_empty());
        let text = serde_json::to_string(&o).unwrap();
        assert!(text.contains("\"video_fit\":\"crop\""), "{text}");

        assert!(o.clear("video_fit"));
        assert!(o.is_empty());
        assert_eq!(o.apply(&base).video_fit, "fit");
    }

    #[test]
    fn presentation_cluster_is_first_class() {
        let base = Settings::default();
        let mut o = SettingsOverlay::default();
        let mut after = base.clone();
        after.present_priority = "smooth".into();
        after.smooth_buffer = 1;
        o.pin("present_priority", &after);
        o.pin("smooth_buffer", &after);
        assert_eq!(o.present_priority.as_deref(), Some("smooth"));
        assert_eq!(o.smooth_buffer, Some(1));
        assert!(
            o.extra.is_empty(),
            "modelled fields must never land in the passthrough"
        );
        let out = o.apply(&base);
        assert_eq!(
            out.present_priority(),
            crate::trust::PresentPriority::Smooth { buffer: 1 }
        );

        let text = serde_json::to_string(&o).unwrap();
        assert!(text.contains("\"present_priority\":\"smooth\""), "{text}");
        assert!(text.contains("\"smooth_buffer\":1"), "{text}");
        let from_apple: SettingsOverlay = serde_json::from_str(
            r#"{"present_priority":"latency","smooth_buffer":2,"vsync":true,"allow_vrr":false}"#,
        )
        .unwrap();
        assert_eq!(from_apple.present_priority.as_deref(), Some("latency"));
        assert_eq!(from_apple.smooth_buffer, Some(2));
        assert_eq!(from_apple.vsync, Some(true));
        assert_eq!(from_apple.allow_vrr, Some(false));
        assert!(from_apple.extra.is_empty());

        assert!(o.clear("present_priority"));
        assert!(o.clear("smooth_buffer"));
        assert_eq!(o.present_priority, None);
        assert!(o.is_empty());
        let mut vrr = from_apple;
        assert!(vrr.clear("vsync"));
        assert!(vrr.clear("allow_vrr"));
        assert_eq!((vrr.vsync, vrr.allow_vrr), (None, None));
    }

    #[test]
    fn clear_drops_one_override() {
        let mut o = SettingsOverlay {
            width: Some(3840),
            height: Some(2160),
            match_window: Some(false),
            codec: Some("av1".into()),
            ..Default::default()
        };
        assert!(o.clear("codec"));
        assert_eq!(o.codec, None);
        assert!(o.clear("resolution"));
        assert_eq!((o.width, o.height, o.match_window), (None, None, None));
        assert!(o.is_empty());
        assert!(!o.clear("no_such_field"));
    }

    /// `false` is the interesting override (default is on). Dropping it in
    /// `apply` would silently forward a pad the preset refused.
    #[test]
    fn gamepad_forwarding_overrides_off_and_resets_back() {
        let base = Settings::default();
        assert!(base.gamepad_forwarding, "the shipped default");

        let mut o = SettingsOverlay::default();
        let mut after = base.clone();
        after.gamepad_forwarding = false;
        o.pin("gamepad_forwarding", &after);
        assert_eq!(o.gamepad_forwarding, Some(false));
        assert!(!o.apply(&base).gamepad_forwarding);

        assert!(o.clear("gamepad_forwarding"));
        assert_eq!(o.gamepad_forwarding, None);
        assert!(o.is_empty());
        // Inherit the live global, not a remembered false.
        assert!(o.apply(&base).gamepad_forwarding);
    }

    /// Off is a legitimate override. The setter keeps `show_stats` in sync.
    #[test]
    fn overlay_can_turn_the_stats_overlay_off() {
        let mut base = Settings::default();
        base.set_stats_verbosity(StatsVerbosity::Detailed);
        let overlay = SettingsOverlay {
            stats_verbosity: Some(StatsVerbosity::Off),
            ..Default::default()
        };
        let out = overlay.apply(&base);
        assert_eq!(out.stats_verbosity(), StatsVerbosity::Off);
        assert!(!out.show_stats);
    }

    /// Unknown codec strings stay as written; unknown overlay keys survive
    /// load→save rather than being erased.
    #[test]
    fn catalog_round_trips_and_preserves_what_it_cannot_represent() {
        // `r##` — the accent value below contains a `"#` pair that would close an `r#` literal.
        let stored = r##"{
            "version": 1,
            "presets": [
                {
                    "id": "a1b2c3d4e5f6",
                    "name": "Game",
                    "accent": "#ff8800",
                    "overrides": {
                        "width": 3840, "height": 2160, "refresh_hz": 120,
                        "codec": "vvc-from-the-future",
                        "some_new_axis": {"nested": true},
                        "stats_verbosity": "compact"
                    },
                    "future_preset_key": 7
                },
                { "id": "0f0f0f0f0f0f", "name": "Work" }
            ]
        }"##;
        let file: PresetsFile = serde_json::from_str(stored).unwrap();
        assert_eq!(file.presets.len(), 2);
        let game = file.find_by_id("a1b2c3d4e5f6").unwrap();
        assert_eq!(game.accent.as_deref(), Some("#ff8800"));
        assert_eq!(game.overrides.codec.as_deref(), Some("vvc-from-the-future"));
        assert_eq!(
            game.overrides.stats_verbosity,
            Some(StatsVerbosity::Compact)
        );
        // Missing `overrides` key = inherit everything.
        assert!(file
            .find_by_id("0f0f0f0f0f0f")
            .unwrap()
            .overrides
            .is_empty());

        let text = serde_json::to_string(&file).unwrap();
        assert!(text.contains("vvc-from-the-future"));
        assert!(text.contains("some_new_axis"));
        assert!(text.contains("future_preset_key"));
        // Absent overrides omit rather than serialize as null.
        assert!(!text.contains("null"));
        let round: PresetsFile = serde_json::from_str(&text).unwrap();
        let game = round.find_by_id("a1b2c3d4e5f6").unwrap();
        assert_eq!(game.overrides.width, Some(3840));
        assert_eq!(game.overrides.extra.len(), 1);
        assert_eq!(game.extra.len(), 1);

        // Unknown codec still applies: the host, not this overlay, decides what it can encode.
        let applied = game.overrides.apply(&Settings::default());
        assert_eq!(applied.codec, "vvc-from-the-future");
    }

    pub(crate) fn scratch_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pf-client-core-{tag}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(file: &PresetsFile) -> Vec<&str> {
        file.presets.iter().map(|p| p.name.as_str()).collect()
    }

    /// A catalog from before the rename loads. The first save writes the new file, plus a
    /// mirror in the old shape that a client older than the rename reads.
    #[test]
    fn a_pre_rename_catalog_loads_and_saves_under_both_names() {
        let _guard = crate::trust::store_health_lock();
        let dir = scratch_dir("presets-migrate");
        std::fs::write(
            dir.join(LEGACY_FILE),
            r#"{"version": 1, "profiles": [{"id": "a1b2c3d4e5f6", "name": "Game"}]}"#,
        )
        .unwrap();
        let mut file = PresetsFile::load_from(&dir);
        assert_eq!(names(&file), ["Game"]);

        file.save_to(&dir).unwrap();
        let read = |name: &str| -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(dir.join(name)).unwrap()).unwrap()
        };
        let current = read(FILE);
        assert_eq!(current["presets"][0]["name"], "Game");
        assert!(current.get("profiles").is_none());
        let mirror = read(LEGACY_FILE);
        assert_eq!(mirror["profiles"][0]["name"], "Game");
        assert_eq!(mirror["mirror"], true);
        assert_eq!(names(&PresetsFile::load_from(&dir)), ["Game"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An older client rewrites the old file without the mirror mark, so its edit is the
    /// newest. A marked mirror defers to the new file, and stands in when that file is gone.
    #[test]
    fn the_legacy_file_wins_only_when_an_older_client_wrote_it() {
        let _guard = crate::trust::store_health_lock();
        let dir = scratch_dir("presets-downgrade");
        let mut file = PresetsFile {
            version: 1,
            presets: vec![StreamPreset::new("New")],
        };
        file.save_to(&dir).unwrap();
        assert_eq!(names(&PresetsFile::load_from(&dir)), ["New"]);

        std::fs::write(
            dir.join(LEGACY_FILE),
            r#"{"version": 1, "profiles": [{"id": "0f0f0f0f0f0f", "name": "Edited"}]}"#,
        )
        .unwrap();
        assert_eq!(names(&PresetsFile::load_from(&dir)), ["Edited"]);

        file.save_to(&dir).unwrap();
        std::fs::remove_file(dir.join(FILE)).unwrap();
        assert_eq!(names(&PresetsFile::load_from(&dir)), ["New"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_prefers_ids_and_refuses_ambiguity() {
        let file = PresetsFile {
            version: 1,
            presets: vec![
                StreamPreset {
                    id: "111111111111".into(),
                    name: "Work".into(),
                    ..StreamPreset::new("")
                },
                StreamPreset {
                    id: "222222222222".into(),
                    name: "work".into(),
                    ..StreamPreset::new("")
                },
                StreamPreset {
                    id: "333333333333".into(),
                    name: "Game".into(),
                    ..StreamPreset::new("")
                },
            ],
        };
        assert_eq!(file.resolve("111111111111").1, Resolution::Found);
        assert_eq!(file.resolve("Work").1, Resolution::Ambiguous);
        assert_eq!(file.resolve("game").1, Resolution::Found);
        assert_eq!(file.resolve("GAME").0.unwrap().id, "333333333333");
        assert_eq!(file.resolve("nope").1, Resolution::NotFound);
        assert_eq!(file.resolve("").1, Resolution::NotFound);

        assert!(file.name_taken("GAME", None));
        assert!(!file.name_taken("GAME", Some("333333333333")));
        assert!(file.name_taken("GAME", Some("111111111111")));
        assert!(!file.name_taken("Travel", None));
    }

    #[test]
    fn minted_ids_are_well_formed() {
        let a = new_preset_id();
        assert_eq!(a.len(), 12);
        assert!(a
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_uppercase()));
        assert_ne!(a, new_preset_id());

        let u = new_record_uuid();
        assert_eq!(u.len(), 36);
        let parts: Vec<&str> = u.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            vec![8, 4, 4, 4, 12]
        );
        assert!(u.chars().all(|c| c == '-' || c.is_ascii_hexdigit()));
        assert_eq!(parts[2].as_bytes()[0], b'4'); // version nibble
        assert!(matches!(parts[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b'));
        assert_ne!(u, new_record_uuid());
    }
}
