//! In-stream quick-action ring: the `overlay_actions` JSON blob (schema `v: 2`).
//! Six slots clockwise from 12 o'clock, key combinations (`shortcut:`), the
//! virtual pad preset, and the keyboard row ([`RowSlot`]). Design:
//! `design/touch-client-overlay.md`.
//!
//! [`OverlayConfig::parse`] never fails. Short rings pad empty, long ones
//! truncate; unknown ids and dangling `shortcut:` refs become empty slots, and
//! leave the row; absent fields take defaults; unparseable blobs take the
//! platform default. Presets sync across client versions, so a newer ring must
//! degrade quietly.
//!
//! Swift (`OverlayActions.swift`) and Kotlin (`OverlayActions.kt`) mirror this
//! file. All three replay `clients/shared/overlay-actions-vectors.json`; a new
//! slot id or parse rule lands there first.

use punktfunk_core::config::GamepadPref;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Clockwise from 12 o'clock.
pub const RING_SLOTS: usize = 6;

/// `Host` is a host-advertised id (`power.sleep`); `Shortcut` is an id in
/// [`OverlayConfig::shortcuts`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotId {
    EndStream,
    /// End the game this device launched, then the stream.
    EndGame,
    DisconnectLinger,
    TouchMode,
    Keyboard,
    Stats,
    Mic,
    Pad,
    SendText,
    /// The host's guide button (Xbox / PS / Steam), as a synthetic pad tap.
    Guide,
    /// The host's Quick Access: the Deck's `…` where the pad has it, Steam's chord elsewhere.
    Qam,
    /// Controller mouse: the pad drives the host pointer instead of its virtual pad.
    PadMouse,
    /// Step the controller type the host emulates, live ([`next_pad_type`]).
    PadType,
    /// Silence this client's speakers. Local: the host keeps playing for anyone joined to it.
    StreamMute,
    /// A dual-screen handheld's two screens trade the picture and the companion panel.
    SwapScreens,
    /// Release the captured mouse and keyboard, or capture them again.
    ReleaseInput,
    /// Switch the mouse between capture (relative) and desktop (absolute) mode.
    MouseMode,
    /// Toggle the window between fullscreen and windowed.
    Fullscreen,
    /// Minimize the window; the stream keeps running.
    Minimize,
    /// Start or stop sharing the clipboard with the host, mid-stream.
    Clipboard,
    Host(String),
    Shortcut(String),
}

impl SlotId {
    /// Inverse of [`SlotId::parse`].
    pub fn id(&self) -> String {
        match self {
            SlotId::EndStream => "end_stream".into(),
            SlotId::EndGame => "end_game".into(),
            SlotId::DisconnectLinger => "disconnect_linger".into(),
            SlotId::TouchMode => "touch_mode".into(),
            SlotId::Keyboard => "keyboard".into(),
            SlotId::Stats => "stats".into(),
            SlotId::Mic => "mic".into(),
            SlotId::Pad => "pad".into(),
            SlotId::SendText => "send_text".into(),
            SlotId::Guide => "guide".into(),
            SlotId::Qam => "qam".into(),
            SlotId::PadMouse => "pad_mouse".into(),
            SlotId::PadType => "pad_type".into(),
            SlotId::StreamMute => "stream_mute".into(),
            SlotId::SwapScreens => "swap_screens".into(),
            SlotId::ReleaseInput => "release_input".into(),
            SlotId::MouseMode => "mouse_mode".into(),
            SlotId::Fullscreen => "fullscreen".into(),
            SlotId::Minimize => "minimize".into(),
            SlotId::Clipboard => "clipboard".into(),
            SlotId::Host(id) => format!("host:{id}"),
            SlotId::Shortcut(id) => format!("shortcut:{id}"),
        }
    }

    /// `None` is an empty slot: unknown to this build.
    pub fn parse(s: &str) -> Option<SlotId> {
        Some(match s {
            "end_stream" => SlotId::EndStream,
            "end_game" => SlotId::EndGame,
            "disconnect_linger" => SlotId::DisconnectLinger,
            "touch_mode" => SlotId::TouchMode,
            "keyboard" => SlotId::Keyboard,
            "stats" => SlotId::Stats,
            "mic" => SlotId::Mic,
            "pad" => SlotId::Pad,
            "send_text" => SlotId::SendText,
            "guide" => SlotId::Guide,
            "qam" => SlotId::Qam,
            "pad_mouse" => SlotId::PadMouse,
            "pad_type" => SlotId::PadType,
            "stream_mute" => SlotId::StreamMute,
            "swap_screens" => SlotId::SwapScreens,
            "release_input" => SlotId::ReleaseInput,
            "mouse_mode" => SlotId::MouseMode,
            "fullscreen" => SlotId::Fullscreen,
            "minimize" => SlotId::Minimize,
            "clipboard" => SlotId::Clipboard,
            _ => {
                if let Some(id) = s.strip_prefix("host:").filter(|id| !id.is_empty()) {
                    SlotId::Host(id.into())
                } else if let Some(id) = s.strip_prefix("shortcut:").filter(|id| !id.is_empty()) {
                    SlotId::Shortcut(id.into())
                } else {
                    return None;
                }
            }
        })
    }
}

/// One button of the keyboard row, the strip over the on-screen keyboard of a
/// touch client, and over the one the console draws on a stream. `Key` is one key
/// by a [`key_vk`] name, kept as written; its id is `key:<name>`, which only the
/// row reads. This is the reference parser for the Kotlin and Swift ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowSlot {
    Key(String),
    Action(SlotId),
}

impl RowSlot {
    /// Inverse of [`RowSlot::parse`].
    pub fn id(&self) -> String {
        match self {
            RowSlot::Key(name) => format!("key:{name}"),
            RowSlot::Action(slot) => slot.id(),
        }
    }

    /// `None` leaves the row: an id or a key name unknown to this build.
    pub fn parse(s: &str) -> Option<RowSlot> {
        match s.strip_prefix("key:") {
            Some(name) => key_vk(name).map(|_| RowSlot::Key(name.into())),
            None => SlotId::parse(s).map(RowSlot::Action),
        }
    }
}

/// Chord stored as keymap names (`ctrl`, `f4`, `a`), never VKs, so one
/// preset fires on every client.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortcut {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub keys: Vec<String>,
}

pub use punktfunk_core::input::key_vk;

pub fn chord_chip(keys: &[String]) -> String {
    keys.iter()
        .map(|k| key_legend(k))
        .collect::<Vec<_>>()
        .join("+")
}

/// Keycap word (`Ctrl`, `Esc`, `PgUp`); arrows as arrows. No ❖/⇧ — they read
/// as nothing to most people.
pub fn key_legend(k: &str) -> String {
    match k.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => "Ctrl".to_string(),
        "shift" => "Shift".into(),
        "alt" | "option" => "Alt".into(),
        "win" | "cmd" | "super" | "meta" => "Win".into(),
        "escape" | "esc" => "Esc".into(),
        "enter" | "return" => "Enter".into(),
        "backspace" => "Backspace".into(),
        "delete" | "del" => "Del".into(),
        "insert" => "Ins".into(),
        "pageup" => "PgUp".into(),
        "pagedown" => "PgDn".into(),
        "printscreen" => "PrtSc".into(),
        "capslock" => "Caps".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        other => {
            let mut c = other.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        }
    }
}

/// The shortcut editors' modifier toggles, in host send order.
pub const CHORD_MODIFIERS: [&str; 4] = ["ctrl", "alt", "shift", "win"];

/// The keys the editors offer besides the modifiers, row by row as a keyboard lays them out;
/// each is a name [`key_vk`] knows, which also takes aliases and `f13`-`f24`. The console, GTK
/// and WinUI shortcut editors all draw these rows.
pub const KEY_GRID: [&[&str]; 6] = [
    &[
        "escape", "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12",
    ],
    &[
        "1",
        "2",
        "3",
        "4",
        "5",
        "6",
        "7",
        "8",
        "9",
        "0",
        "backspace",
    ],
    &[
        "tab", "q", "w", "e", "r", "t", "y", "u", "i", "o", "p", "insert", "delete",
    ],
    &[
        "capslock", "a", "s", "d", "f", "g", "h", "j", "k", "l", "enter",
    ],
    &[
        "z", "x", "c", "v", "b", "n", "m", "home", "end", "pageup", "pagedown",
    ],
    &[
        "space",
        "left",
        "up",
        "down",
        "right",
        "printscreen",
        "pause",
    ],
];

/// A key combination as an editor holds it: one toggle per [`CHORD_MODIFIERS`] entry and at
/// most one [`KEY_GRID`] key. Modifiers alone are a combination: `win` opens the Start menu.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chord {
    pub mods: [bool; 4],
    pub key: Option<String>,
}

impl Chord {
    /// Read stored keys: modifier aliases (`control`, `option`, `cmd`, `super`, `meta`) fold
    /// onto their toggle, and the last grid key wins. No grid key leaves `key` empty.
    pub fn parse(keys: &[String]) -> Chord {
        let has = |names: &[&str]| keys.iter().any(|k| names.contains(&k.as_str()));
        Chord {
            mods: [
                has(&["ctrl", "control"]),
                has(&["alt", "option"]),
                has(&["shift"]),
                has(&["win", "cmd", "super", "meta"]),
            ],
            key: keys
                .iter()
                .rev()
                .find(|k| KEY_GRID.iter().any(|row| row.contains(&k.as_str())))
                .cloned(),
        }
    }

    /// Host send order: marked modifiers, then the key.
    pub fn keys(&self) -> Vec<String> {
        let mut v: Vec<String> = CHORD_MODIFIERS
            .iter()
            .zip(self.mods)
            .filter(|(_, on)| *on)
            .map(|(m, _)| m.to_string())
            .collect();
        v.extend(self.key.clone());
        v
    }
}

/// A key combination as the desktop editors hold it while it is edited. `id` is `None` for a
/// new one; [`OverlayConfig::upsert_shortcut`] saves it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShortcutDraft {
    pub id: Option<String>,
    pub label: String,
    pub chord: Chord,
}

impl ShortcutDraft {
    /// `sc` read back the way the editor wrote it.
    pub fn of(sc: &Shortcut) -> ShortcutDraft {
        ShortcutDraft {
            id: Some(sc.id.clone()),
            label: sc.label.clone(),
            chord: Chord::parse(&sc.keys),
        }
    }
}

/// Scale a blob may claim for one pad control; ports clamp to this range.
pub const PAD_TWEAK_SCALE_MIN: f32 = 0.5;
pub const PAD_TWEAK_SCALE_MAX: f32 = 2.0;

/// Per-control override. `x`/`y` are centre as fractions of the layer;
/// `hidden` drops it from the stream (the editor still ghosts it). Absent
/// fields keep the preset.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PadTweak {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

/// Virtual controller (Android and Apple). `layout` is `full`, `sticks` or
/// `dpad`. `controls` / `controls_narrow` are keyed by id (`ls`, `rs`,
/// `dpad`, `face`, `lb`/`rb`, `lt`/`rt`, `select`, `guide`, `start`);
/// unknown ids ride through a rewrite, same as unknown ring slots.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PadConfig {
    pub layout: String,
    pub opacity: f32,
    pub scale: f32,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub controls: BTreeMap<String, PadTweak>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub controls_narrow: BTreeMap<String, PadTweak>,
}

impl Default for PadConfig {
    fn default() -> Self {
        PadConfig {
            layout: "full".into(),
            opacity: 0.45,
            scale: 1.0,
            controls: BTreeMap::new(),
            controls_narrow: BTreeMap::new(),
        }
    }
}

/// Touch rings include keyboard and pad; desktop rings include linger and
/// send-text. A console's ring is the desktop's with Keyboard where Send text
/// is: its own keyboard types over a stream, and it sends no text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingPlatform {
    Touch,
    Desktop,
    Console,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OverlayConfig {
    pub ring: [Option<SlotId>; RING_SLOTS],
    pub shortcuts: Vec<Shortcut>,
    pub pad: PadConfig,
    /// The keyboard row in order. `None` is a row the player never edited, which
    /// follows the client's default set; an empty list is no row.
    pub row: Option<Vec<RowSlot>>,
    /// The player switched the row off; `row` keeps its buttons.
    pub row_hidden: bool,
}

/// On-disk blob. Every field defaults so parse stays lenient.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Raw {
    v: u32,
    ring: Vec<Option<String>>,
    shortcuts: Vec<Shortcut>,
    pad: PadConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    row: Option<Vec<Option<String>>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    row_hidden: bool,
}

impl OverlayConfig {
    pub const SCHEMA_VERSION: u32 = 2;

    pub fn platform_default(platform: RingPlatform) -> Self {
        let ring = match platform {
            RingPlatform::Touch => [
                Some(SlotId::EndStream),
                Some(SlotId::Keyboard),
                Some(SlotId::TouchMode),
                Some(SlotId::Stats),
                Some(SlotId::Mic),
                Some(SlotId::Pad),
            ],
            RingPlatform::Desktop => [
                Some(SlotId::EndStream),
                Some(SlotId::DisconnectLinger),
                Some(SlotId::TouchMode),
                Some(SlotId::Stats),
                Some(SlotId::Mic),
                Some(SlotId::SendText),
            ],
            RingPlatform::Console => [
                Some(SlotId::EndStream),
                Some(SlotId::DisconnectLinger),
                Some(SlotId::TouchMode),
                Some(SlotId::Stats),
                Some(SlotId::Mic),
                Some(SlotId::Keyboard),
            ],
        };
        OverlayConfig {
            ring,
            shortcuts: Vec::new(),
            pad: PadConfig::default(),
            row: None,
            row_hidden: false,
        }
    }

    /// Empty or unparseable → platform default; else slot-by-slot (module docs).
    pub fn parse(json: &str, platform: RingPlatform) -> Self {
        if json.trim().is_empty() {
            return Self::platform_default(platform);
        }
        let raw: Raw = match serde_json::from_str(json) {
            Ok(r) => r,
            Err(_) => return Self::platform_default(platform),
        };
        let shortcuts: Vec<Shortcut> = raw
            .shortcuts
            .into_iter()
            .filter(|s| !s.id.is_empty())
            .collect();
        let known = |s: &SlotId| match s {
            SlotId::Shortcut(id) => shortcuts.iter().any(|sc| &sc.id == id),
            _ => true,
        };
        let mut ring: [Option<SlotId>; RING_SLOTS] = Default::default();
        for (slot, id) in ring.iter_mut().zip(raw.ring) {
            *slot = id.as_deref().and_then(SlotId::parse).filter(known);
        }
        let row = raw.row.map(|ids| {
            ids.iter()
                .flatten()
                .filter_map(|id| RowSlot::parse(id))
                .filter(|b| !matches!(b, RowSlot::Action(s) if !known(s)))
                .collect()
        });
        OverlayConfig {
            ring,
            shortcuts,
            pad: raw.pad,
            row,
            row_hidden: raw.row_hidden,
        }
    }

    pub fn to_json(&self) -> String {
        let raw = Raw {
            v: Self::SCHEMA_VERSION,
            ring: self
                .ring
                .iter()
                .map(|s| s.as_ref().map(SlotId::id))
                .collect(),
            shortcuts: self.shortcuts.clone(),
            pad: self.pad.clone(),
            row: self
                .row
                .as_ref()
                .map(|row| row.iter().map(|b| Some(b.id())).collect()),
            row_hidden: self.row_hidden,
        };
        serde_json::to_string(&raw).expect("plain data serializes")
    }

    pub fn shortcut(&self, id: &str) -> Option<&Shortcut> {
        self.shortcuts.iter().find(|s| s.id == id)
    }

    /// Insert or replace. New ids are `s<n>` into the first empty ring slot.
    /// One implementation for every editor so a shortcut lands the same everywhere.
    pub fn upsert_shortcut(&mut self, id: Option<&str>, label: &str, keys: Vec<String>) -> String {
        let label = label.trim().to_string();
        if let Some(sc) = id.and_then(|id| self.shortcuts.iter_mut().find(|s| s.id == id)) {
            sc.label = label;
            sc.keys = keys;
            return sc.id.clone();
        }
        let next = self
            .shortcuts
            .iter()
            .filter_map(|s| s.id.trim_start_matches('s').parse::<u32>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        let id = format!("s{next}");
        if let Some(slot) = self.ring.iter_mut().find(|s| s.is_none()) {
            *slot = Some(SlotId::Shortcut(id.clone()));
        }
        self.shortcuts.push(Shortcut {
            id: id.clone(),
            label,
            keys,
        });
        id
    }

    /// Drop the shortcut, empty the ring slot that pointed at it and take it out
    /// of the row (`parse` would on the next read; doing it here shows it at once).
    pub fn remove_shortcut(&mut self, id: &str) {
        self.shortcuts.retain(|s| s.id != id);
        for slot in self.ring.iter_mut() {
            if matches!(slot, Some(SlotId::Shortcut(s)) if s == id) {
                *slot = None;
            }
        }
        if let Some(row) = &mut self.row {
            row.retain(|b| !matches!(b, RowSlot::Action(SlotId::Shortcut(s)) if s == id));
        }
    }
}

/// One catalogue row. Empty `id` is the empty slot; empty `note` means
/// available on this platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogueEntry {
    pub id: String,
    pub label: String,
    pub note: String,
}

/// Which editor group: the identity, where [`CatalogueGroup::title`] is only its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupId {
    Session,
    Input,
    View,
    Audio,
    Host,
    Shortcuts,
    Empty,
}

/// Editor group, in display order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogueGroup {
    pub id: GroupId,
    pub title: &'static str,
    pub entries: Vec<CatalogueEntry>,
}

/// One table every editor renders, worded when it is built. Notes are the platform's:
/// desktop has no virtual pad, typed-text path or live clipboard switch; a phone has those
/// and no window to fullscreen or minimize. Empty last.
pub fn catalogue(cfg: &OverlayConfig, platform: RingPlatform) -> Vec<CatalogueGroup> {
    use pf_l10n::client as c;
    let e = |id: &str, label: &str, note: &str| CatalogueEntry {
        id: id.into(),
        label: label.into(),
        note: note.into(),
    };
    let group = |id, title, entries| CatalogueGroup { id, title, entries };
    let desktop = platform != RingPlatform::Touch;
    let host = c::ring_host_note();
    let windowed = if desktop { "" } else { c::ring_no_window() };
    let mut g = vec![
        group(
            GroupId::Session,
            c::ring_group_session(),
            vec![
                e("end_stream", c::ring_end_stream(), ""),
                e("end_game", c::ring_end_game(), c::ring_end_game_note()),
                e("disconnect_linger", c::ring_disconnect_linger(), ""),
            ],
        ),
        group(
            GroupId::Input,
            c::ring_group_input(),
            vec![
                e("touch_mode", c::ring_touch_mode(), ""),
                e("keyboard", c::ring_keyboard(), ""),
                e(
                    "pad",
                    c::ring_pad(),
                    if desktop {
                        c::ring_pad_note_touch_only()
                    } else {
                        ""
                    },
                ),
                e(
                    "send_text",
                    c::ring_send_text(),
                    if desktop {
                        c::ring_send_text_note()
                    } else {
                        ""
                    },
                ),
                e("guide", c::ring_guide(), ""),
                e("qam", c::ring_qam(), c::ring_qam_note()),
                e("pad_mouse", c::ring_pad_mouse(), ""),
                e("pad_type", c::ring_pad_type(), c::ring_pad_type_note()),
                e("release_input", c::ring_release_input(), ""),
                e("mouse_mode", c::ring_mouse_mode(), ""),
                e(
                    "clipboard",
                    c::ring_clipboard(),
                    if desktop {
                        c::ring_clipboard_unavailable()
                    } else {
                        ""
                    },
                ),
            ],
        ),
        group(
            GroupId::View,
            c::ring_group_view(),
            vec![
                e("stats", c::ring_stats(), ""),
                e(
                    "swap_screens",
                    c::ring_swap_screens(),
                    c::ring_swap_screens_note(),
                ),
                e("fullscreen", c::ring_fullscreen(), windowed),
                e("minimize", c::ring_minimize(), windowed),
            ],
        ),
        group(
            GroupId::Audio,
            c::ring_group_audio(),
            vec![
                e("mic", c::ring_mic(), ""),
                e(
                    "stream_mute",
                    c::ring_stream_mute(),
                    c::ring_stream_mute_note(),
                ),
            ],
        ),
        group(
            GroupId::Host,
            c::ring_group_host(),
            vec![
                e("host:power.sleep", pf_l10n::host::host_power_sleep(), host),
                e(
                    "host:power.reboot",
                    pf_l10n::host::host_power_reboot(),
                    host,
                ),
                e(
                    "host:power.shutdown",
                    pf_l10n::host::host_power_shutdown(),
                    host,
                ),
            ],
        ),
    ];
    if !cfg.shortcuts.is_empty() {
        g.push(CatalogueGroup {
            id: GroupId::Shortcuts,
            title: c::ring_group_shortcuts(),
            entries: cfg
                .shortcuts
                .iter()
                .map(|sc| {
                    let chip = chord_chip(&sc.keys);
                    if sc.label.is_empty() {
                        e(&format!("shortcut:{}", sc.id), &chip, "")
                    } else {
                        e(&format!("shortcut:{}", sc.id), &sc.label, &chip)
                    }
                })
                .collect(),
        });
    }
    g.push(CatalogueGroup {
        id: GroupId::Empty,
        title: pf_l10n::client::ring_group_empty(),
        entries: vec![e("", pf_l10n::client::ring_empty_slot(), "")],
    });
    g
}

/// A slot's full name and its [`catalogue`] note on `platform`. A slot the catalogue does not
/// list reads as its id, with no note.
pub fn describe(cfg: &OverlayConfig, platform: RingPlatform, slot: &SlotId) -> (String, String) {
    let id = slot.id();
    catalogue(cfg, platform)
        .into_iter()
        .flat_map(|g| g.entries)
        .find(|e| e.id == id)
        .map(|e| (e.label, e.note))
        .unwrap_or((id, String::new()))
}

/// The word a disc carries in the desktop editors: the slot's short label, which the console's
/// ring draws too, or a shortcut's chord. A shortcut the blob does not hold reads empty.
pub fn short_label(cfg: &OverlayConfig, slot: &SlotId) -> String {
    use pf_l10n::client as c;
    match slot {
        SlotId::EndStream => c::ring_end_stream_short().into(),
        SlotId::EndGame => c::ring_end_game_short().into(),
        SlotId::DisconnectLinger => c::ring_disconnect_linger_short().into(),
        SlotId::TouchMode => c::ring_touch_mode_short().into(),
        SlotId::Keyboard => c::ring_keyboard_short().into(),
        SlotId::Stats => c::ring_stats_short().into(),
        SlotId::Mic => c::ring_mic_short().into(),
        SlotId::Pad => c::ring_pad_short().into(),
        SlotId::SendText => c::ring_send_text_short().into(),
        SlotId::Guide => c::ring_guide_short().into(),
        SlotId::Qam => c::ring_qam_short().into(),
        SlotId::PadMouse => c::ring_pad_mouse_short().into(),
        SlotId::PadType => c::ring_pad_type_short().into(),
        SlotId::StreamMute => c::ring_stream_mute_short().into(),
        SlotId::SwapScreens => c::ring_swap_screens_short().into(),
        SlotId::ReleaseInput => c::ring_release_input_short().into(),
        SlotId::MouseMode => c::ring_mouse_mode_short().into(),
        SlotId::Fullscreen => c::ring_fullscreen_short().into(),
        SlotId::Minimize => c::ring_minimize_short().into(),
        SlotId::Clipboard => c::ring_clipboard_short().into(),
        SlotId::Host(_) => c::ring_host_short().into(),
        SlotId::Shortcut(id) => cfg
            .shortcut(id)
            .map(|s| chord_chip(&s.keys))
            .unwrap_or_default(),
    }
}

/// Lucide name for a wire id. `mic` swaps to `mic-off` while `muted`; `more` is
/// the ring centre. `None` for a shortcut (the chord is the face) and any host
/// action beyond the three powers. One table so stream and editor cannot
/// disagree; Rust shells key [`crate::lucide`], Windows keys a baked PNG.
pub fn slot_icon(id: &str, muted: bool) -> Option<&'static str> {
    Some(match id {
        "end_stream" => "square",
        "end_game" => "x",
        "disconnect_linger" => "log-out",
        "touch_mode" => "pointer",
        "keyboard" => "keyboard",
        "stats" => "chart-column",
        "mic" if muted => "mic-off",
        "mic" => "mic",
        "pad" => "gamepad-2",
        "send_text" => "send",
        "guide" => "house",
        "qam" => "panel-right",
        "pad_mouse" => "mouse",
        "pad_type" => "gamepad-2",
        "stream_mute" => "volume-2",
        "swap_screens" => "arrow-up-down",
        "release_input" => "lock",
        "mouse_mode" => "mouse",
        "fullscreen" => "maximize",
        "minimize" => "chevron-down",
        "clipboard" => "copy",
        "more" => "ellipsis",
        "host:power.sleep" => "moon",
        "host:power.reboot" => "rotate-cw",
        "host:power.shutdown" => "power",
        _ => return None,
    })
}

/// What the Controller type slot steps through: Automatic, then five pads both host OSes build.
pub const PAD_TYPE_CYCLE: [GamepadPref; 6] = [
    GamepadPref::Auto,
    GamepadPref::Xbox360,
    GamepadPref::XboxOne,
    GamepadPref::DualSense,
    GamepadPref::DualShock4,
    GamepadPref::SteamDeck,
];

/// The type after `current` in [`PAD_TYPE_CYCLE`]. A type outside it, picked in Settings,
/// steps back to Automatic.
pub fn next_pad_type(current: GamepadPref) -> GamepadPref {
    let at = PAD_TYPE_CYCLE.iter().position(|&p| p == current);
    at.map_or(GamepadPref::Auto, |i| {
        PAD_TYPE_CYCLE[(i + 1) % PAD_TYPE_CYCLE.len()]
    })
}

/// `(name, short)` for the Controller type slot: the sheet's value and the dial's face. A
/// pad's name is a brand; a type outside the cycle reads "Other".
pub fn pad_type_label(pref: GamepadPref) -> (&'static str, &'static str) {
    use pf_l10n::client as c;
    match pref {
        GamepadPref::Auto => (c::ring_pad_type_automatic(), c::ring_pad_type_short()),
        GamepadPref::Xbox360 => ("Xbox 360", "Xbox 360"),
        GamepadPref::XboxOne => ("Xbox One", "Xbox One"),
        GamepadPref::DualSense => ("DualSense", "DualSense"),
        GamepadPref::DualShock4 => ("DualShock 4", "DS4"),
        GamepadPref::SteamDeck => ("Steam Deck", "Deck"),
        _ => (c::ring_pad_type_other(), c::ring_pad_type_other()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A console's default ring is a desktop's with Keyboard where Send text is, and its catalogue has a
    /// desktop's notes.
    #[test]
    fn a_console_starts_with_the_keyboard_on_its_ring() {
        let [desktop, console] = [RingPlatform::Desktop, RingPlatform::Console];
        let (mut was, now) = (
            OverlayConfig::platform_default(desktop),
            OverlayConfig::parse("", console),
        );
        assert_eq!(was.ring[5], Some(SlotId::SendText));
        assert_eq!(now.ring[5], Some(SlotId::Keyboard));
        was.ring[5] = Some(SlotId::Keyboard);
        assert_eq!(was, now);
        assert_eq!(catalogue(&now, console), catalogue(&now, desktop));
    }
    #[test]
    fn the_catalogue_is_grouped_noted_per_platform_and_ends_with_empty() {
        let blob = r#"{"v":2,"ring":[],"shortcuts":[{"id":"s1","label":"Task Manager","keys":["ctrl","shift","escape"]},{"id":"s2","keys":["alt","f4"]}]}"#;
        let cfg = OverlayConfig::parse(blob, RingPlatform::Desktop);
        let groups = catalogue(&cfg, RingPlatform::Desktop);
        let ids: Vec<GroupId> = groups.iter().map(|g| g.id).collect();
        assert_eq!(
            ids,
            [
                GroupId::Session,
                GroupId::Input,
                GroupId::View,
                GroupId::Audio,
                GroupId::Host,
                GroupId::Shortcuts,
                GroupId::Empty
            ]
        );
        assert_eq!((groups[0].title, groups[6].title), ("Stream", "Empty"));
        let pad = &groups[1].entries[2];
        assert_eq!(
            (pad.id.as_str(), pad.note.as_str()),
            ("pad", "Phones and tablets only")
        );
        let phone = catalogue(&cfg, RingPlatform::Touch);
        assert_eq!(phone[1].entries[2].note, "", "a phone has the pad");
        let s = &groups[5].entries;
        assert_eq!(
            (s[0].id.as_str(), s[0].label.as_str(), s[0].note.as_str()),
            ("shortcut:s1", "Task Manager", "Ctrl+Shift+Esc")
        );
        assert_eq!(
            (s[1].id.as_str(), s[1].label.as_str(), s[1].note.as_str()),
            ("shortcut:s2", "Alt+F4", "")
        );
        assert_eq!(groups[6].entries[0].id, "");
        let none = catalogue(
            &OverlayConfig::parse("", RingPlatform::Desktop),
            RingPlatform::Desktop,
        );
        assert!(none.iter().all(|g| g.id != GroupId::Shortcuts));
    }

    /// A slot reads as its catalogue name and its platform's note; a host action the
    /// catalogue does not list reads as its id.
    #[test]
    fn a_slot_is_described_by_the_catalogue() {
        let cfg = OverlayConfig::platform_default(RingPlatform::Desktop);
        let (label, note) = describe(&cfg, RingPlatform::Desktop, &SlotId::Pad);
        assert_eq!(
            (label.as_str(), note.as_str()),
            ("Virtual controller", "Phones and tablets only")
        );
        assert_eq!(describe(&cfg, RingPlatform::Touch, &SlotId::Pad).1, "");
        let odd = SlotId::Host("lights.off".into());
        let unlisted = describe(&cfg, RingPlatform::Desktop, &odd);
        assert_eq!(unlisted, ("host:lights.off".to_string(), String::new()));
    }

    /// A draft reads a shortcut back the way the editor wrote it.
    #[test]
    fn a_draft_reads_a_shortcut_back() {
        let sc = Shortcut {
            id: "s1".into(),
            label: "Tasks".into(),
            keys: vec!["ctrl".into(), "shift".into(), "escape".into()],
        };
        let d = ShortcutDraft::of(&sc);
        assert_eq!((d.id.as_deref(), d.label.as_str()), (Some("s1"), "Tasks"));
        assert_eq!(d.chord.mods, [true, false, true, false]);
        assert_eq!(d.chord.key.as_deref(), Some("escape"));
        assert_eq!(d.chord.keys(), sc.keys);
    }

    /// A disc carries the slot's short word, a shortcut its chord, and a shortcut the blob
    /// lost nothing.
    #[test]
    fn a_disc_carries_its_short_word_or_its_chord() {
        let blob = r#"{"v":2,"ring":[],"shortcuts":[{"id":"s1","label":"Tasks","keys":["ctrl","shift","escape"]}]}"#;
        let cfg = OverlayConfig::parse(blob, RingPlatform::Desktop);
        assert_eq!(short_label(&cfg, &SlotId::EndStream), "End");
        assert_eq!(
            short_label(&cfg, &SlotId::Host("power.sleep".into())),
            "Power"
        );
        let chord = short_label(&cfg, &SlotId::Shortcut("s1".into()));
        assert_eq!(chord, "Ctrl+Shift+Esc");
        assert_eq!(short_label(&cfg, &SlotId::Shortcut("gone".into())), "");
    }

    #[test]
    fn a_shortcut_is_upserted_by_id_and_takes_the_first_empty_slot() {
        let mut cfg = OverlayConfig::parse(
            r#"{"v":2,"ring":["end_stream",null,null,null,null,null]}"#,
            RingPlatform::Desktop,
        );
        let id = cfg.upsert_shortcut(
            None,
            " Task Manager ",
            vec!["ctrl".into(), "shift".into(), "escape".into()],
        );
        assert_eq!(id, "s1");
        assert_eq!(cfg.ring[1], Some(SlotId::Shortcut("s1".into())));
        assert_eq!(cfg.shortcuts[0].label, "Task Manager");
        let again = cfg.upsert_shortcut(Some("s1"), "Tasks", vec!["ctrl".into(), "escape".into()]);
        assert_eq!(again, "s1");
        assert_eq!(cfg.shortcuts.len(), 1);
        assert_eq!(cfg.shortcuts[0].keys, vec!["ctrl", "escape"]);
        let second = cfg.upsert_shortcut(None, "", vec!["alt".into(), "f4".into()]);
        assert_eq!(second, "s2");
        assert_eq!(cfg.ring[2], Some(SlotId::Shortcut("s2".into())));
        let combo = |id: &str| RowSlot::Action(SlotId::Shortcut(id.into()));
        cfg.row = Some(vec![combo("s1"), RowSlot::Key("tab".into()), combo("s2")]);
        cfg.remove_shortcut("s1");
        assert_eq!(cfg.shortcuts.len(), 1);
        assert_eq!(cfg.ring[1], None);
        assert_eq!(cfg.ring[2], Some(SlotId::Shortcut("s2".into())));
        assert_eq!(cfg.row, Some(vec![RowSlot::Key("tab".into()), combo("s2")]));
    }

    /// `clients/shared/overlay-actions-vectors.json`, which the Swift and Kotlin twins replay.
    fn vectors() -> serde_json::Value {
        let raw = include_str!("../../../../clients/shared/overlay-actions-vectors.json");
        serde_json::from_str(raw).expect("vector file parses")
    }

    /// JSON equality with every number compared as f32: the blob stores f32s, and each
    /// client prints them its own way.
    fn same_json(a: &serde_json::Value, b: &serde_json::Value) -> bool {
        use serde_json::Value::{Array, Number, Object};
        match (a, b) {
            (Number(x), Number(y)) => x.as_f64().map(|v| v as f32) == y.as_f64().map(|v| v as f32),
            (Array(x), Array(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_json(x, y))
            }
            (Object(x), Object(y)) => {
                x.len() == y.len()
                    && x.iter()
                        .all(|(k, v)| y.get(k).is_some_and(|w| same_json(v, w)))
            }
            _ => a == b,
        }
    }

    #[test]
    fn shared_vectors_parse_and_round_trip() {
        let file = vectors();
        for id in file["slot_ids"].as_array().expect("slot_ids") {
            let id = id.as_str().unwrap();
            assert_eq!(SlotId::parse(id).map(|s| s.id()).as_deref(), Some(id));
        }
        let default_row = file["default_row"].as_array().expect("default_row");
        assert_eq!(default_row.len(), 27);
        for id in default_row {
            let id = id.as_str().unwrap();
            assert_eq!(RowSlot::parse(id).map(|b| b.id()).as_deref(), Some(id));
        }
        let cases = file["cases"].as_array().expect("cases");
        assert!(cases.len() >= 10, "the vector file is the contract");
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let platform = match case["platform"].as_str().unwrap() {
                "touch" => RingPlatform::Touch,
                "desktop" => RingPlatform::Desktop,
                other => panic!("{name}: platform {other}"),
            };
            let cfg = OverlayConfig::parse(case["blob"].as_str().unwrap(), platform);
            let ring: Vec<Option<String>> = cfg
                .ring
                .iter()
                .map(|s| s.as_ref().map(SlotId::id))
                .collect();
            let want: Vec<Option<String>> = serde_json::from_value(case["ring"].clone()).unwrap();
            assert_eq!(ring, want, "{name}: ring");
            // A case with no `row` expects a row the player never edited.
            let row: Option<Vec<String>> = cfg
                .row
                .as_ref()
                .map(|r| r.iter().map(RowSlot::id).collect());
            let want_row: Option<Vec<String>> =
                serde_json::from_value(case["row"].clone()).unwrap();
            assert_eq!(row, want_row, "{name}: row");
            let stored: serde_json::Value = serde_json::from_str(&cfg.to_json()).unwrap();
            assert!(
                same_json(&stored, &case["round_trip"]),
                "{name}: stored {stored}"
            );
            assert_eq!(
                OverlayConfig::parse(&cfg.to_json(), platform),
                cfg,
                "{name}: reparse"
            );
        }
    }

    #[test]
    fn shared_pad_type_cycle() {
        let file = vectors();
        let pref = |v: &serde_json::Value| GamepadPref::from_name(v.as_str().unwrap()).unwrap();
        let cycle: Vec<GamepadPref> = file["pad_type_cycle"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                let p = pref(&row["name"]);
                assert_eq!(pad_type_label(p).0, row["label"].as_str().unwrap());
                p
            })
            .collect();
        assert_eq!(cycle, PAD_TYPE_CYCLE);
        for (i, &p) in cycle.iter().enumerate() {
            assert_eq!(next_pad_type(p), cycle[(i + 1) % cycle.len()]);
        }
        for name in file["pad_type_outside_cycle"].as_array().unwrap() {
            assert_eq!(next_pad_type(pref(name)), GamepadPref::Auto, "{name}");
        }
        assert_eq!(pad_type_label(GamepadPref::DualShock4).1, "DS4");
        assert_eq!(
            pad_type_label(GamepadPref::SteamController),
            ("Other", "Other")
        );
    }

    #[test]
    fn key_names_map_to_windows_vks() {
        assert_eq!(key_vk("ctrl"), Some(0x11));
        assert_eq!(key_vk("Shift"), Some(0x10));
        assert_eq!(key_vk("escape"), Some(0x1B));
        assert_eq!(key_vk("tab"), Some(0x09));
        assert_eq!(key_vk("a"), Some(0x41));
        assert_eq!(key_vk("z"), Some(0x5A));
        assert_eq!(key_vk("0"), Some(0x30));
        assert_eq!(key_vk("f1"), Some(0x70));
        assert_eq!(key_vk("f12"), Some(0x7B));
        assert_eq!(key_vk("f25"), None);
        assert_eq!(key_vk("hyper"), None);
        assert_eq!(key_vk(""), None);
        let keys: Vec<String> = ["ctrl", "shift", "escape"].map(String::from).into();
        assert_eq!(chord_chip(&keys), "Ctrl+Shift+Esc");
        assert_eq!(key_legend("win"), "Win");
        assert_eq!(key_legend("pageup"), "PgUp");
        assert_eq!(key_legend("f4"), "F4");
        assert_eq!(key_legend("left"), "←");
    }

    #[test]
    fn the_key_grid_holds_every_key_once_and_no_modifier() {
        let mut seen: Vec<&str> = Vec::new();
        for name in KEY_GRID.iter().flat_map(|row| row.iter()) {
            assert!(key_vk(name).is_some(), "{name} is unknown to the wire");
            assert!(!CHORD_MODIFIERS.contains(name), "{name} is a modifier");
            assert!(!seen.contains(name), "{name} twice");
            seen.push(name);
        }
        assert_eq!(seen.len(), 66);
        for m in CHORD_MODIFIERS {
            assert!(key_vk(m).is_some(), "{m} is unknown to the wire");
        }
    }

    #[test]
    fn a_chord_folds_aliases_and_sends_modifiers_first() {
        let keys = |k: &[&str]| k.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let c = Chord::parse(&keys(&["escape", "control", "meta", "a"]));
        assert_eq!(c.mods, [true, false, false, true]);
        assert_eq!(c.key.as_deref(), Some("a"), "the last grid key wins");
        assert_eq!(c.keys(), keys(&["ctrl", "win", "a"]));
        assert_eq!(Chord::parse(&keys(&["option", "hyper"])).key, None);
        let win = Chord::parse(&keys(&["super"]));
        assert_eq!(
            (win.mods, win.key.as_deref()),
            ([false, false, false, true], None)
        );
        assert_eq!(
            win.keys(),
            keys(&["win"]),
            "a modifier alone is a combination"
        );
        assert_eq!(chord_chip(&win.keys()), "Win");
        let two = Chord::parse(&keys(&["shift", "ctrl"]));
        assert_eq!(two.keys(), keys(&["ctrl", "shift"]));
        assert_eq!(chord_chip(&two.keys()), "Ctrl+Shift");
    }

    #[test]
    fn the_window_and_capture_actions_are_noted_per_platform() {
        let cfg = OverlayConfig::platform_default(RingPlatform::Desktop);
        let note = |platform, id: &str| {
            catalogue(&cfg, platform)
                .into_iter()
                .flat_map(|g| g.entries.into_iter().map(move |e| (g.id, e)))
                .find(|(_, e)| e.id == id)
                .map(|(g, e)| (g, e.note))
                .unwrap_or_else(|| panic!("{id} is not in the catalogue"))
        };
        let (desk, touch) = (RingPlatform::Desktop, RingPlatform::Touch);
        for id in ["release_input", "mouse_mode"] {
            assert_eq!(note(desk, id), (GroupId::Input, String::new()));
            assert_eq!(note(touch, id), (GroupId::Input, String::new()));
        }
        for id in ["fullscreen", "minimize"] {
            assert_eq!(note(desk, id), (GroupId::View, String::new()));
            assert_eq!(note(touch, id).1, "This device has no window");
        }
        assert_eq!(note(desk, "clipboard").1, "Not on this device yet");
        assert_eq!(note(touch, "clipboard"), (GroupId::Input, String::new()));
    }

    #[test]
    fn every_built_in_slot_names_an_icon_that_ships() {
        let cfg = OverlayConfig::platform_default(RingPlatform::Desktop);
        for group in catalogue(&cfg, RingPlatform::Desktop) {
            for entry in group.entries {
                if entry.id.is_empty() {
                    continue; // empty slot draws a plus, not a slot icon
                }
                let name = slot_icon(&entry.id, false)
                    .unwrap_or_else(|| panic!("{} has no icon", entry.id));
                assert!(
                    crate::lucide::path(name).is_some(),
                    "{}: the set does not ship '{name}'",
                    entry.id
                );
            }
        }
        assert_eq!(
            slot_icon("more", false),
            Some("ellipsis"),
            "the ring's centre"
        );
        assert_eq!(slot_icon("mic", true), Some("mic-off"));
        assert_eq!(slot_icon("host:custom.eject", false), None);
        assert_eq!(
            slot_icon("shortcut:s1", false),
            None,
            "a chord IS its own face"
        );
    }
}
