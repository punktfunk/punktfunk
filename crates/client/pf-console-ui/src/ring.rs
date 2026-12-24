//! In-stream quick-action ring (`design/touch-client-overlay.md`).
//!
//! Six slots plus a centre "More" that opens the sheet. A twist (`RingInput::Turn`)
//! drives the opening; an `Action::Ring` shortcut (`RingInput::Toggle`) opens it at the
//! window centre. A slot shows its icon, a pad type its pad mark, a shortcut its keycap
//! chord; a slot with none of these shows a short text label.
//!
//! Contract: nothing is drawn while closed; every pointer event but a pan or long-press
//! offer is consumed while open (the scrim). Commands leave via [`Ring::take_command`];
//! host actions via [`Ring::take_cmds`].

use crate::anim::{approach, springs, Spring};
use crate::glyphs::keycap_text;
use crate::input::Key;
use crate::model::ConsoleCmd;
use crate::pointer::{Pointer, PointerKind};
use crate::theme::{
    fade, fill, glow_ring, rim_light, ring_scrim, soft_shadow, space, stroke, Fonts, W,
};
use crate::widgets::sheet::{self, Sheet};
use crate::widgets::{ListMsg, Look, MenuList, Pill, RowSpec, Size, ROW_H};
use pf_client_core::host_actions::ActionInfo;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use pf_client_core::overlay_actions::{
    chord_chip, key_vk, pad_type_label, OverlayConfig, RingPlatform, SlotId,
};
use pf_client_core::ring::{RingCommand, RingFacts, RingInput};
use pf_l10n::client as c;
use pf_l10n::console as con;
use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::PadMouseMode;
use skia_safe::{Canvas, Color4f, Point, Rect};
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

/// Design units at 100 %; `FrameCtx::scale` multiplies every metric.
const RADIUS: f32 = pf_client_core::ring::RING_RADIUS;
const SLOT_D: f32 = pf_client_core::ring::SLOT_DIAMETER;
/// The label's height: the stream's pill, a line of 14 at 1.3 em in 8 of air. The editor sizes
/// its stage by this so the label is not clipped.
pub(crate) const LABEL_H: f32 = 14.0 * 1.3 + 2.0 * 8.0;
const CENTRE_D: f32 = pf_client_core::ring::CENTRE_DIAMETER;
const IDLE_CLOSE: Duration = Duration::from_secs(8);
const HINT_LIFE: Duration = Duration::from_secs(2);
/// Air between the ring, or its label, and the window's edge, design units. The editor's
/// stage keeps as much round the ring.
const RING_AIR: f32 = 16.0;
/// The sheet's width, design units.
const SHEET_W: f64 = 520.0;
/// Slot k lags the previous one by this fraction of the twist so the ring unwinds visibly.
const SLOT_LAG: f32 = 0.06;
const RES_PRESETS: [(&str, u32, u32); 3] = [
    ("1440p", 2560, 1440),
    ("1080p", 1920, 1080),
    ("720p", 1280, 720),
];
const HZ_PRESETS: [u32; 2] = [120, 60];

struct Spec {
    id: String,
    label: String,
    short: String,
    enabled: bool,
    reason: String,
    /// Destructive: two presses.
    armed: bool,
    /// Leave the ring open so the new state is visible.
    toggle: bool,
    state: String,
    /// The microphone is muted: its icon is struck through.
    muted: bool,
    /// A device mark drawn in place of the slot's Lucide icon.
    glyph: Option<crate::icons::Icon>,
}

#[derive(Clone, PartialEq)]
enum SheetRow {
    Slot(SlotId),
    /// Split screen: opens the map. Only a stream started from the console has it.
    Split,
    Resolution,
    Refresh,
    ScrollInvert,
}

/// Editor: a press picks, Y lifts, A drops, a pointer carries. Centre is inert;
/// nothing fires or idle-closes.
#[derive(Default)]
struct Editing {
    /// Pad-lifted disc (Y), waiting for the slot A drops it on.
    lifted: Option<usize>,
    drag: Option<Drag>,
}

struct Drag {
    slot: usize,
    x0: f64,
    y0: f64,
    dx: f32,
    dy: f32,
}

impl Drag {
    /// A carry past this is a drag; under it the release is the pick.
    const SLOP: f32 = 10.0;

    fn moved(&self) -> bool {
        self.dx.hypot(self.dy) > Self::SLOP
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditEvent {
    Pick(usize),
    Swap(usize, usize),
}

/// Editor preview of the three power actions as offered. Dim-as-unavailable would
/// describe a host this screen has not bound.
fn preview_host_label(id: &str) -> &str {
    match id {
        "power.sleep" => pf_l10n::host::host_power_sleep(),
        "power.reboot" => pf_l10n::host::host_power_reboot(),
        "power.shutdown" => pf_l10n::host::host_power_shutdown(),
        other => other,
    }
}

/// What an armed slot says until the second press. A host action this client has no words
/// for goes by the host's own `label`. Only End stream, End game and host actions with
/// `danger` arm.
fn confirm_text(slot: &SlotId, label: &str) -> String {
    match slot {
        SlotId::EndStream => c::ring_end_stream_confirm().into(),
        SlotId::EndGame => c::lib_end_game_armed().into(),
        SlotId::Host(id) if id == "power.sleep" => c::ring_host_sleep_confirm().into(),
        SlotId::Host(id) if id == "power.reboot" => c::ring_host_reboot_confirm().into(),
        SlotId::Host(id) if id == "power.shutdown" => c::ring_host_shutdown_confirm().into(),
        _ => c::ring_host_action_confirm(label),
    }
}

/// The in-stream quick-action dial. A host feeds it pad or key events and facts, draws it over the
/// stream once per frame, and drains its commands; it never touches the session itself.
pub struct Ring {
    progress: f32,
    committed: bool,
    clockwise: bool,
    centre: (f32, f32),
    /// Drawn opening: twist progress until commit, then a spring toward 1.
    shown: f32,
    sheet: bool,
    armed: Option<String>,
    hint: Option<String>,
    /// The toggle whose state `hint` names: `set_facts` rewrites the hint from the new facts.
    toggled: Option<SlotId>,
    /// The first tick after `hint` was said, and after the last input. `None` until that tick.
    hint_at: Option<Instant>,
    last_touch: Option<Instant>,
    /// Slot 0…5, or 6 for the centre. `None` until a pad or key moves it.
    highlight: Option<usize>,
    /// Stick past the deadzone owns the highlight: four-way moves are ignored until
    /// it lets go.
    stick: bool,
    /// Tick count hashed into `damage` while animating, so a spring the overlay
    /// would otherwise freeze on its first frame keeps redrawing.
    frame: u64,
    spring: Spring,
    /// Closed for input, still winding in.
    closing: bool,
    /// Reduce Motion as of the last draw: a close between draws reads it.
    reduced: bool,
    /// Per-slot highlight 0…1 (centre is 6), eased so the glow travels instead of snapping.
    hot: [f32; 7],
    sheet_rise: f64,
    /// Hit rects from last draw: slots 0…5, centre 6.
    geom: Vec<Rect>,
    sheet_rect: Rect,
    list: MenuList,
    facts: RingFacts,
    /// Counts changes of `facts`, so `damage` redraws on any fact the paint reads.
    facts_gen: u64,
    /// The stream plays on a side of the console's screen: the sheet offers Split screen.
    split: bool,
    /// Split screen was picked, for the host to open the map ([`Ring::take_map`]).
    map: bool,
    cfg: OverlayConfig,
    pending: VecDeque<RingCommand>,
    cmds: Vec<ConsoleCmd>,
    editing: Option<Editing>,
    edits: VecDeque<EditEvent>,
}

impl Default for Ring {
    fn default() -> Self {
        Self::new()
    }
}

impl Ring {
    pub fn new() -> Ring {
        Ring {
            progress: 0.0,
            committed: false,
            clockwise: true,
            centre: (0.0, 0.0),
            shown: 0.0,
            sheet: false,
            armed: None,
            hint: None,
            toggled: None,
            hint_at: None,
            last_touch: None,
            highlight: None,
            stick: false,
            frame: 0,
            spring: Spring::rest(0.0),
            closing: false,
            reduced: false,
            hot: [0.0; 7],
            sheet_rise: 0.0,
            geom: vec![Rect::new_empty(); 7],
            sheet_rect: Rect::new_empty(),
            list: MenuList::new(),
            facts: RingFacts::default(),
            facts_gen: 0,
            split: false,
            map: false,
            cfg: OverlayConfig::platform_default(RingPlatform::Desktop),
            pending: VecDeque::new(),
            cmds: Vec::new(),
            editing: None,
            edits: VecDeque::new(),
        }
    }

    pub fn open(&self) -> bool {
        self.committed || self.progress > 0.0
    }

    /// Open, or closed and still winding in — what `render` and `damage` go by. The run loop
    /// gathers the facts only then. Input uses [`Ring::open`]: a closing ring takes nothing.
    pub(crate) fn visible(&self) -> bool {
        self.open() || self.closing
    }

    pub(crate) fn stick_engaged(&self) -> bool {
        self.stick
    }

    /// Adopt stick-engaged when a screen hands focus back while the stick is still
    /// held, so four-way repeats step nothing until `Sector(None)`.
    pub(crate) fn adopt_stick(&mut self, engaged: bool) {
        self.stick = engaged;
    }

    /// Open as the editor at `(x, y)`: no idle-close, slot 0 highlighted so a pad has a start.
    pub(crate) fn edit_at(&mut self, x: f32, y: f32) {
        self.editing = Some(Editing::default());
        self.centre = (x, y);
        self.commit();
        self.highlight = Some(0);
    }

    pub(crate) fn recentre(&mut self, x: f32, y: f32) {
        self.centre = (x, y);
    }

    pub(crate) fn highlight(&self) -> Option<usize> {
        self.highlight
    }

    pub(crate) fn set_highlight(&mut self, k: usize) {
        self.highlight = Some(k.min(5));
    }

    /// True while a disc is lifted or carried — the screen must keep focus on the ring.
    pub(crate) fn carrying(&self) -> bool {
        self.editing
            .as_ref()
            .is_some_and(|e| e.lifted.is_some() || e.drag.is_some())
    }

    pub(crate) fn take_edit(&mut self) -> Option<EditEvent> {
        self.edits.pop_front()
    }

    /// Copied, counted for `damage` and read into a toggle's hint only when they changed;
    /// the overlay config is re-parsed only when its blob did.
    pub fn set_facts(&mut self, facts: &RingFacts) {
        if *facts == self.facts {
            return;
        }
        if facts.overlay_actions != self.facts.overlay_actions {
            self.cfg = OverlayConfig::parse(&facts.overlay_actions, RingPlatform::Desktop);
        }
        self.facts = facts.clone();
        self.facts_gen = self.facts_gen.wrapping_add(1);
        if let Some(slot) = self.toggled.clone().filter(|_| self.hint.is_some()) {
            self.hint = Some(self.toggle_hint(&slot));
        }
    }

    pub fn input(&mut self, input: RingInput) {
        match input {
            RingInput::Turn {
                progress,
                clockwise,
                x,
                y,
            } => {
                if self.committed {
                    return;
                }
                self.progress = progress;
                self.clockwise = clockwise;
                self.centre = (x, y);
            }
            RingInput::Commit => self.commit(),
            RingInput::Cancel => self.close(),
            RingInput::Toggle { x, y } => {
                if self.committed {
                    self.close();
                } else {
                    self.centre = (x, y);
                    self.commit();
                }
            }
        }
    }

    fn commit(&mut self) {
        self.committed = true;
        self.closing = false;
        self.progress = 1.0;
        // The centre is where Confirm already goes with nothing picked, so light it: an
        // opening ring that highlights nothing tells the player their first Enter has no
        // target, when in fact it opens the sheet. `edit_at` moves it to a disc after this.
        // Lit on arrival rather than eased in — it is the starting state, not a move.
        self.highlight = Some(6);
        self.hot[6] = 1.0;
        self.touch();
    }

    fn close(&mut self) {
        self.committed = false;
        self.progress = 0.0;
        // Not a snap: `render` winds `shown` down and clears `closing` on land.
        // Reduce motion closes at once.
        self.closing = self.shown > 0.0 && !self.reduced;
        if !self.closing {
            self.shown = 0.0;
        }
        self.sheet_rise = 0.0;
        self.sheet = false;
        self.armed = None;
        self.hint = None;
        self.highlight = None;
        self.stick = false;
    }

    fn touch(&mut self) {
        self.last_touch = None;
    }

    fn say(&mut self, text: String) {
        self.hint = Some(text);
        self.toggled = None;
        self.hint_at = None;
    }

    fn toggle_hint(&self, slot: &SlotId) -> String {
        let s = self.spec(slot);
        format!("{}: {}", s.label, s.state)
    }

    /// [`Self::tick_at`] the time it is.
    pub fn tick(&mut self) {
        self.tick_at(Instant::now());
    }

    /// Idle-close after `IDLE_CLOSE` unless the sheet or editor is up; drop arm/hint
    /// after `HINT_LIFE`. Once per frame, at its time, before `damage` is read.
    pub(crate) fn tick_at(&mut self, now: Instant) {
        self.frame = self.frame.wrapping_add(1);
        let since = |at: &mut Option<Instant>| {
            let at = *at.get_or_insert(now);
            now.saturating_duration_since(at)
        };
        let (idle, said) = (since(&mut self.last_touch), since(&mut self.hint_at));
        if self.committed && !self.sheet && self.editing.is_none() && idle > IDLE_CLOSE {
            self.close();
        }
        if (self.armed.is_some() || self.hint.is_some()) && said > HINT_LIFE {
            self.armed = None;
            self.hint = None;
        }
    }

    /// Whether the stream plays on a side of the console's screen, so the sheet offers Split
    /// screen. A stream started outside the console has no split.
    pub fn offer_split(&mut self, on: bool) {
        if self.split != on {
            self.split = on;
            self.facts_gen = self.facts_gen.wrapping_add(1);
        }
    }

    /// Split screen was picked: the host opens the map for the controller that opened the ring.
    pub fn take_map(&mut self) -> bool {
        std::mem::take(&mut self.map)
    }

    pub fn take_command(&mut self) -> Option<RingCommand> {
        self.pending.pop_front()
    }

    pub fn take_cmds(&mut self) -> Vec<ConsoleCmd> {
        std::mem::take(&mut self.cmds)
    }

    /// Overlay damage key: redraw only when this changes.
    pub fn damage(&self) -> u64 {
        if !self.visible() {
            return 0;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        ((self.shown * 200.0) as u32).hash(&mut h);
        self.committed.hash(&mut h);
        self.clockwise.hash(&mut h);
        ((self.centre.0 / 4.0) as i32, (self.centre.1 / 4.0) as i32).hash(&mut h);
        self.sheet.hash(&mut h);
        self.armed.hash(&mut h);
        self.hint.hash(&mut h);
        self.highlight.hash(&mut h);
        self.list.cursor.hash(&mut h);
        self.facts_gen.hash(&mut h);
        // Hash `frame` while animating so the overlay keeps drawing until springs land.
        if self.animating() {
            self.frame.hash(&mut h);
        }
        h.finish().max(1)
    }

    /// True while a spring, ease, or entrance is short of its target. Read before
    /// the next frame: this is the state the last render left.
    fn animating(&self) -> bool {
        if self.closing {
            return true;
        }
        if self.committed && (self.shown != 1.0 || self.spring.vel != 0.0) {
            return true;
        }
        if self.sheet && (self.sheet_rise < 1.0 || self.list.animating()) {
            return true;
        }
        (0..7).any(|k| self.hot[k] != self.hot_target(k))
    }

    fn hot_target(&self, k: usize) -> f32 {
        let lifted = self.editing.as_ref().and_then(|e| e.lifted);
        if self.highlight == Some(k) || lifted == Some(k) {
            1.0
        } else {
            0.0
        }
    }

    /// Desktop shell cache; empty on Android and on a GL host, where the editor previews via
    /// [`preview_host_label`]. Gated on `desktop`, not the OS: webOS is Linux too, and there
    /// the fetch that fills this cache does not exist.
    fn actions(&self) -> Vec<ActionInfo> {
        #[cfg(all(feature = "desktop", any(target_os = "linux", windows)))]
        {
            pf_client_core::host_actions::cached(&self.facts.fp_hex)
        }
        #[cfg(not(all(feature = "desktop", any(target_os = "linux", windows))))]
        {
            Vec::new()
        }
    }

    fn spec(&self, slot: &SlotId) -> Spec {
        let plain = |id: &str, label: &str, short: &str| Spec {
            id: id.into(),
            label: label.into(),
            short: short.into(),
            enabled: true,
            reason: String::new(),
            armed: false,
            toggle: false,
            state: String::new(),
            muted: false,
            glyph: None,
        };
        let f = &self.facts;
        match slot {
            SlotId::EndStream => Spec {
                armed: true,
                ..plain(
                    "end_stream",
                    c::ring_end_stream(),
                    c::ring_end_stream_short(),
                )
            },
            SlotId::EndGame => Spec {
                armed: true,
                enabled: f.streamed_game.is_some(),
                reason: c::ring_end_game_unavailable().into(),
                ..plain("end_game", c::ring_end_game(), c::ring_end_game_short())
            },
            SlotId::DisconnectLinger => plain(
                "disconnect_linger",
                c::ring_disconnect_linger(),
                c::ring_disconnect_linger_short(),
            ),
            SlotId::TouchMode => Spec {
                toggle: true,
                state: match f.touch_mode.as_str() {
                    "pointer" => c::player_touch_mode_pointer(),
                    "touch" => c::player_touch_mode_touch(),
                    "off" => c::player_touch_mode_off(),
                    _ => c::player_touch_mode_trackpad(),
                }
                .into(),
                ..plain(
                    "touch_mode",
                    c::ring_touch_mode(),
                    match f.touch_mode.as_str() {
                        "pointer" => con::console_ring_touch_short_pointer(),
                        "touch" => con::console_ring_touch_short_touch(),
                        "off" => con::console_ring_touch_short_off(),
                        _ => con::console_ring_touch_short_trackpad(),
                    },
                )
            },
            SlotId::Keyboard => plain("keyboard", c::ring_keyboard(), c::ring_keyboard_short()),
            SlotId::Stats => Spec {
                toggle: true,
                // The embedder's own words for the tier.
                state: f.stats_tier.clone(),
                ..plain("stats", c::ring_stats(), c::ring_stats_short())
            },
            SlotId::Mic => Spec {
                enabled: f.mic_available,
                reason: c::ring_mic_unavailable().into(),
                toggle: true,
                state: if f.mic_muted {
                    c::ring_mic_muted()
                } else {
                    c::ring_mic_on()
                }
                .into(),
                muted: f.mic_muted,
                ..plain(
                    "mic",
                    c::ring_mic(),
                    if f.mic_muted {
                        con::console_ring_mic_short_muted()
                    } else {
                        c::ring_mic_short()
                    },
                )
            },
            SlotId::Pad => Spec {
                enabled: false,
                reason: c::ring_pad_touch_only().into(),
                ..plain("pad", c::ring_pad(), c::ring_pad_short())
            },
            SlotId::SendText => Spec {
                enabled: false,
                reason: c::ring_send_text_unavailable().into(),
                ..plain("send_text", c::ring_send_text(), c::ring_send_text_short())
            },
            SlotId::SwapScreens => Spec {
                enabled: false,
                reason: c::ring_swap_screens_unavailable().into(),
                ..plain(
                    "swap_screens",
                    c::ring_swap_screens(),
                    c::ring_swap_screens_short(),
                )
            },
            SlotId::ReleaseInput => Spec {
                enabled: f.pointer_capture,
                reason: c::ring_no_pointer_capture().into(),
                ..plain(
                    "release_input",
                    c::ring_release_input(),
                    c::ring_release_input_short(),
                )
            },
            SlotId::MouseMode => Spec {
                enabled: f.pointer_capture,
                reason: c::ring_no_pointer_capture().into(),
                ..plain(
                    "mouse_mode",
                    c::ring_mouse_mode(),
                    c::ring_mouse_mode_short(),
                )
            },
            SlotId::Fullscreen => Spec {
                enabled: f.windowed,
                reason: c::ring_no_window().into(),
                ..plain(
                    "fullscreen",
                    c::ring_fullscreen(),
                    c::ring_fullscreen_short(),
                )
            },
            SlotId::Minimize => Spec {
                enabled: f.windowed,
                reason: c::ring_no_window().into(),
                ..plain("minimize", c::ring_minimize(), c::ring_minimize_short())
            },
            // Only the Apple client starts and stops clipboard sharing mid-stream.
            SlotId::Clipboard => Spec {
                enabled: false,
                reason: c::ring_clipboard_unavailable().into(),
                ..plain("clipboard", c::ring_clipboard(), c::ring_clipboard_short())
            },
            SlotId::Guide => plain("guide", c::ring_guide(), c::ring_guide_short()),
            SlotId::Qam => plain("qam", c::ring_qam(), c::ring_qam_short()),
            SlotId::PadMouse => Spec {
                enabled: f.pointer_granted && f.pad_mouse_target != 0,
                reason: if f.pointer_granted {
                    c::ring_no_controller()
                } else {
                    c::ring_controller_only()
                }
                .into(),
                toggle: true,
                state: match f.pad_mouse {
                    PadMouseMode::Off => c::ring_pad_mouse_off(),
                    PadMouseMode::Touchpad => c::ring_pad_mouse_touchpad(),
                    PadMouseMode::Full => c::ring_pad_mouse_full(),
                }
                .into(),
                ..plain(
                    "pad_mouse",
                    c::ring_pad_mouse(),
                    match f.pad_mouse {
                        PadMouseMode::Off => c::ring_pad_mouse_short(),
                        PadMouseMode::Touchpad => con::console_ring_pad_mouse_short_touchpad(),
                        PadMouseMode::Full => con::console_ring_pad_mouse_short_full(),
                    },
                )
            },
            SlotId::PadType => {
                let (name, short) = pad_type_label(f.pad_type);
                Spec {
                    enabled: f.pad_mouse_target != 0,
                    reason: c::ring_no_controller().into(),
                    toggle: true,
                    state: name.into(),
                    // Automatic keeps the plain gamepad; a picked type shows its silhouette.
                    glyph: (f.pad_type != GamepadPref::Auto)
                        .then(|| crate::glyphs::pad_icon(f.pad_type)),
                    ..plain("pad_type", c::ring_pad_type(), short)
                }
            }
            SlotId::StreamMute => Spec {
                toggle: true,
                // The state describes the mute: `Off` while audible, else the shared
                // sentence naming whose mute it is.
                state: punktfunk_core::audio::audio_mute_label(f.audio_mute)
                    .unwrap_or(c::ring_stream_mute_off())
                    .into(),
                ..plain(
                    "stream_mute",
                    c::ring_stream_mute(),
                    if f.audio_mute & punktfunk_core::audio::AUDIO_MUTE_LOCAL != 0 {
                        con::console_ring_stream_mute_short_muted()
                    } else {
                        c::ring_stream_mute_short()
                    },
                )
            },
            SlotId::Host(id) if self.editing.is_some() => Spec {
                armed: true,
                ..plain(
                    &format!("host:{id}"),
                    preview_host_label(id),
                    c::ring_host_short(),
                )
            },
            SlotId::Host(id) => {
                let act = self.actions().into_iter().find(|a| &a.id == id);
                Spec {
                    enabled: act.as_ref().is_some_and(|a| a.available),
                    reason: act
                        .as_ref()
                        .and_then(|a| a.unavailable_reason.clone())
                        .unwrap_or_else(|| c::ring_host_not_offered().into()),
                    armed: act.as_ref().is_none_or(|a| a.danger),
                    ..plain(
                        &format!("host:{id}"),
                        act.as_ref().map_or(id.as_str(), |a| a.label()),
                        c::ring_host_short(),
                    )
                }
            }
            SlotId::Shortcut(id) => {
                let s = self.cfg.shortcut(id);
                let keys: Vec<String> = s.map(|s| s.keys.clone()).unwrap_or_default();
                let chip = chord_chip(&keys);
                Spec {
                    enabled: !keys.is_empty() && keys.iter().all(|k| key_vk(k).is_some()),
                    reason: c::ring_chord_unknown().into(),
                    ..plain(
                        &format!("shortcut:{id}"),
                        s.filter(|s| !s.label.is_empty())
                            .map_or(chip.as_str(), |s| s.label.as_str()),
                        &chip,
                    )
                }
            }
        }
    }

    /// Dim: say why. Destructive: arm, fire on the second press. A toggle stays open so its
    /// new state shows; any other command closes, since it changes what sits under the ring.
    fn fire(&mut self, slot: &SlotId) {
        self.touch();
        let s = self.spec(slot);
        if !s.enabled {
            self.armed = None;
            self.say(s.reason);
            return;
        }
        if s.armed && self.armed.as_deref() != Some(&s.id) {
            self.armed = Some(s.id.clone());
            self.say(confirm_text(slot, &s.label));
            return;
        }
        self.armed = None;
        self.hint = None;
        if let Some(cmd) = RingCommand::for_slot(slot) {
            if !s.toggle {
                self.close();
            }
            self.pending.push_back(cmd);
        }
        match slot {
            SlotId::EndGame => {
                let Some((app_id, title)) = self.facts.streamed_game.clone() else {
                    return;
                };
                self.close();
                self.pending
                    .push_back(RingCommand::EndGame { app_id, title });
            }
            SlotId::Host(id) => {
                let f = &self.facts;
                self.cmds.push(ConsoleCmd::HostAction {
                    addr: f.addr.clone(),
                    mgmt: f.mgmt_port,
                    fp_hex: f.fp_hex.clone(),
                    host_name: f.host_name.clone(),
                    action_id: id.clone(),
                    label: s.label.clone(),
                });
                self.close();
            }
            SlotId::Shortcut(id) => {
                if let Some(sc) = self.cfg.shortcut(id) {
                    let keys = sc.keys.clone();
                    self.close();
                    self.pending.push_back(RingCommand::Shortcut(keys));
                }
            }
            // Core's plain command above, or a slot that is never enabled here.
            _ => {}
        }
        if s.toggle {
            // The state before the command, until the facts that follow it arrive.
            self.say(self.toggle_hint(slot));
            self.toggled = Some(slot.clone());
        }
    }

    fn sheet_rows(&self) -> Vec<SheetRow> {
        let mut rows = vec![SheetRow::Slot(SlotId::EndStream)];
        if self.facts.streamed_game.is_some() {
            rows.push(SheetRow::Slot(SlotId::EndGame));
        }
        if self.split {
            rows.push(SheetRow::Split);
        }
        rows.extend([
            SheetRow::Slot(SlotId::DisconnectLinger),
            SheetRow::Resolution,
            SheetRow::Refresh,
            SheetRow::Slot(SlotId::TouchMode),
            SheetRow::ScrollInvert,
            SheetRow::Slot(SlotId::Keyboard),
            SheetRow::Slot(SlotId::Guide),
            SheetRow::Slot(SlotId::Qam),
            SheetRow::Slot(SlotId::PadMouse),
            SheetRow::Slot(SlotId::PadType),
            SheetRow::Slot(SlotId::Stats),
            SheetRow::Slot(SlotId::Mic),
            SheetRow::Slot(SlotId::StreamMute),
        ]);
        if self.facts.pointer_capture {
            rows.push(SheetRow::Slot(SlotId::ReleaseInput));
            rows.push(SheetRow::Slot(SlotId::MouseMode));
        }
        if self.facts.windowed {
            rows.push(SheetRow::Slot(SlotId::Fullscreen));
            rows.push(SheetRow::Slot(SlotId::Minimize));
        }
        rows.extend(
            self.actions()
                .into_iter()
                .filter(ActionInfo::offerable)
                .map(|a| SheetRow::Slot(SlotId::Host(a.id))),
        );
        rows.extend(
            self.cfg
                .shortcuts
                .iter()
                .map(|s| SheetRow::Slot(SlotId::Shortcut(s.id.clone()))),
        );
        rows
    }

    fn res_label(&self) -> String {
        let (w, h, _) = self.facts.mode;
        let (nw, nh, _) = self.facts.native_mode;
        if (w, h) == (nw, nh) {
            c::ring_sheet_native(w, h)
        } else {
            RES_PRESETS
                .iter()
                .find(|p| (p.1, p.2) == (w, h))
                .map_or_else(|| format!("{w}×{h}"), |p| p.0.into())
        }
    }

    fn sheet_row_spec(&self, row: &SheetRow) -> RowSpec {
        match row {
            SheetRow::Split => RowSpec::field(con::console_map_title(), String::new(), ""),
            SheetRow::Resolution => {
                RowSpec::field(c::ring_sheet_resolution(), self.res_label(), "")
            }
            SheetRow::Refresh => RowSpec::field(
                c::ring_sheet_refresh(),
                pf_l10n::common::common_hz(self.facts.mode.2),
                "",
            ),
            SheetRow::ScrollInvert => {
                let value = if !self.facts.pointer_granted {
                    c::ring_pointer_not_allowed()
                } else if self.facts.invert_scroll {
                    c::ring_scroll_invert_on()
                } else {
                    c::ring_scroll_invert_off()
                };
                let mut row = RowSpec::field(c::ring_sheet_invert_scroll(), value.into(), "");
                row.enabled = self.facts.pointer_granted;
                row
            }
            SheetRow::Slot(slot) => {
                let s = self.spec(slot);
                let value = if !s.enabled {
                    s.reason.clone()
                } else if self.armed.as_deref() == Some(&s.id) {
                    c::ring_press_again().into()
                } else {
                    s.state.clone()
                };
                let mut r = RowSpec::field(s.label, value, "");
                r.enabled = s.enabled;
                r
            }
        }
    }

    /// Cycle resolution/refresh presets; native is first.
    fn adjust(&mut self, row: &SheetRow, dir: i32) {
        self.touch();
        let (w, h, hz) = self.facts.mode;
        let (nw, nh, nhz) = self.facts.native_mode;
        match row {
            SheetRow::Resolution => {
                let mut options: Vec<(u32, u32)> = vec![(nw, nh)];
                options.extend(RES_PRESETS.iter().map(|p| (p.1, p.2)));
                let i = options.iter().position(|o| *o == (w, h)).unwrap_or(0) as i32;
                let n = options.len() as i32;
                let (rw, rh) = options[((i + dir).rem_euclid(n)) as usize];
                self.pending.push_back(RingCommand::RequestMode {
                    width: rw,
                    height: rh,
                    refresh_hz: hz,
                });
            }
            SheetRow::Refresh => {
                let mut options = vec![nhz];
                options.extend(HZ_PRESETS);
                options.dedup();
                let i = options.iter().position(|o| *o == hz).unwrap_or(0) as i32;
                let n = options.len() as i32;
                let rhz = options[((i + dir).rem_euclid(n)) as usize];
                self.pending.push_back(RingCommand::RequestMode {
                    width: w,
                    height: h,
                    refresh_hz: rhz,
                });
            }
            SheetRow::ScrollInvert => {
                if self.facts.pointer_granted {
                    self.pending.push_back(RingCommand::ToggleScrollInvert);
                }
            }
            SheetRow::Slot(_) | SheetRow::Split => {}
        }
    }

    fn sheet_msg(&mut self, msg: ListMsg, rows: &[SheetRow]) {
        let Some(row) = rows.get(self.list.cursor).cloned() else {
            return;
        };
        match msg {
            ListMsg::None => {}
            ListMsg::Adjust(d) => self.adjust(&row, d),
            ListMsg::Activate => match &row {
                SheetRow::Slot(slot) => self.fire(slot),
                SheetRow::Split => {
                    self.close();
                    self.map = true;
                }
                SheetRow::Resolution | SheetRow::Refresh | SheetRow::ScrollInvert => {
                    self.adjust(&row, 1)
                }
            },
        }
    }

    /// Consumed while open (the scrim), bar the pan and long-press offers it declines.
    /// Editor: only hits on a disc or an in-flight carry, so widgets under the ring keep
    /// their pointer.
    pub(crate) fn pointer(&mut self, p: Pointer) -> bool {
        if !self.open() {
            return false;
        }
        if self.editing.is_some() {
            return self.edit_pointer(p);
        }
        match p.kind {
            // Not the ring's: a drag falls back to Scroll ticks, a slow tap stays a tap.
            PointerKind::PanStart { .. }
            | PointerKind::Pan { .. }
            | PointerKind::Fling { .. }
            | PointerKind::LongPress => return false,
            PointerKind::Back => {
                if self.sheet {
                    self.sheet = false;
                } else {
                    self.close();
                }
            }
            PointerKind::Press if self.sheet => {
                if p.hits(self.sheet_rect) {
                    self.touch();
                    let rows = self.sheet_rows();
                    let (msg, _) = self.list.pointer(p, rows.len());
                    self.sheet_msg(msg, &rows);
                } else {
                    self.sheet = false;
                }
            }
            PointerKind::Press => match p.pick(&self.geom) {
                Some(6) => {
                    self.touch();
                    self.sheet = true;
                    self.list = MenuList::new();
                }
                Some(k) => {
                    if let Some(slot) = self.cfg.ring[k].clone() {
                        self.fire(&slot);
                    }
                }
                None => self.close(),
            },
            PointerKind::Scroll { .. } if self.sheet => {
                let rows = self.sheet_rows();
                let (msg, _) = self.list.pointer(p, rows.len());
                self.sheet_msg(msg, &rows);
            }
            _ => {}
        }
        true
    }

    /// Press starts a carry; release under slop is pick, over another slot is swap.
    /// Off the discs: the screen's.
    fn edit_pointer(&mut self, p: Pointer) -> bool {
        let geom = self.geom.clone();
        let Some(ed) = self.editing.as_mut() else {
            return false;
        };
        match p.kind {
            PointerKind::Press => match p.pick(&geom) {
                Some(k) if k < 6 => {
                    ed.drag = Some(Drag {
                        slot: k,
                        x0: p.x,
                        y0: p.y,
                        dx: 0.0,
                        dy: 0.0,
                    });
                    ed.lifted = None;
                    self.highlight = Some(k);
                    self.touch();
                    true
                }
                _ => false,
            },
            PointerKind::Move => match ed.drag.as_mut() {
                Some(d) => {
                    d.dx = (p.x - d.x0) as f32;
                    d.dy = (p.y - d.y0) as f32;
                    true
                }
                None => false,
            },
            PointerKind::Release => {
                let Some(d) = ed.drag.take() else {
                    return false;
                };
                // Carried disc's rect has followed the pointer, so look past it.
                let target = (0..6).find(|&j| j != d.slot && p.hits(geom[j]));
                match target {
                    Some(j) if d.moved() => self.edits.push_back(EditEvent::Swap(d.slot, j)),
                    _ if !d.moved() => self.edits.push_back(EditEvent::Pick(d.slot)),
                    _ => {}
                }
                true
            }
            PointerKind::Cancel => {
                ed.drag = None;
                false
            }
            PointerKind::Scroll { .. }
            | PointerKind::Back
            | PointerKind::PanStart { .. }
            | PointerKind::Pan { .. }
            | PointerKind::Fling { .. }
            | PointerKind::LongPress => false,
        }
    }

    /// Pad vocabulary on keys. Always consumed while open, including unknown keys.
    ///
    /// Tab is the keyboard's own step, and the only one that visits every stop: the six
    /// discs then the centre. The arrows speak the pad's language, where the centre is a
    /// released stick rather than a direction.
    /// A held key's repeats step but never act: two repeats arm and fire End stream.
    pub fn key(&mut self, key: Key, repeat: bool) -> bool {
        if !self.open() {
            return false;
        }
        if repeat && matches!(key, Key::Escape | Key::Return | Key::Space | Key::Y) {
            return true;
        }
        if key == Key::Tab && !self.sheet && self.editing.is_none() {
            self.touch();
            self.highlight = Some((self.highlight.unwrap_or(6) + 1) % 7);
            return true;
        }
        let ev = match key {
            Key::Escape => MenuEvent::Back,
            Key::Return | Key::Space => MenuEvent::Confirm,
            Key::Up => MenuEvent::Move(MenuDir::Up),
            Key::Down => MenuEvent::Move(MenuDir::Down),
            Key::Left => MenuEvent::Move(MenuDir::Left),
            Key::Right => MenuEvent::Move(MenuDir::Right),
            // In the sheet it is the list's next row; the ring arm above took it otherwise.
            Key::Tab => MenuEvent::Move(MenuDir::Down),
            Key::Y => MenuEvent::Secondary,
            _ => return true,
        };
        self.menu(ev);
        true
    }

    /// Pad while open: Right/Left step the ring, Up is 12 o'clock, Down is 6, Y is
    /// centre. A fires (centre opens the sheet); B closes (sheet first). In the sheet
    /// the list takes moves; Left/Right adjust a resolution row.
    pub fn menu(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        if !self.open() {
            return None;
        }
        self.touch();
        if self.editing.is_some() {
            return self.edit_menu(ev);
        }
        if self.sheet {
            if ev == MenuEvent::Back {
                self.sheet = false;
                return Some(MenuPulse::Confirm);
            }
            let rows = self.sheet_rows();
            let (msg, pulse) = self.list.menu(ev, rows.len());
            self.sheet_msg(msg, &rows);
            return pulse;
        }
        let h = self.highlight.unwrap_or(6);
        match ev {
            // Stick angle is the slot; neutral is the centre.
            MenuEvent::Sector(sector) => {
                self.stick = sector.is_some();
                let next = sector.map_or(6, |k| usize::from(k) % 6);
                if self.highlight == Some(next) {
                    return None;
                }
                self.highlight = Some(next);
                Some(MenuPulse::Move)
            }
            MenuEvent::Move(_) if self.stick => None,
            MenuEvent::Move(MenuDir::Right) => {
                self.highlight = Some(if h >= 6 { 0 } else { (h + 1) % 6 });
                Some(MenuPulse::Move)
            }
            MenuEvent::Move(MenuDir::Left) => {
                self.highlight = Some(if h >= 6 { 5 } else { (h + 5) % 6 });
                Some(MenuPulse::Move)
            }
            // Up is 12 o'clock, down is 6 — and once there, on into the centre, which is
            // inside the ring.
            MenuEvent::Move(MenuDir::Up) => {
                self.highlight = Some(if h == 0 { 6 } else { 0 });
                Some(MenuPulse::Move)
            }
            MenuEvent::Move(MenuDir::Down) => {
                self.highlight = Some(if h == 3 { 6 } else { 3 });
                Some(MenuPulse::Move)
            }
            MenuEvent::Secondary => {
                self.highlight = Some(6);
                Some(MenuPulse::Move)
            }
            MenuEvent::Confirm => {
                if h >= 6 {
                    self.sheet = true;
                    self.list = MenuList::new();
                } else if let Some(slot) = self.cfg.ring[h].clone() {
                    self.fire(&slot);
                } else {
                    return Some(MenuPulse::Boundary);
                }
                Some(MenuPulse::Confirm)
            }
            MenuEvent::Back => {
                self.close();
                Some(MenuPulse::Confirm)
            }
            _ => None,
        }
    }

    /// Editor pad: Right/Left step, Up/Down jump to 12 and 6. A picks or drops a
    /// lift; Y lifts (again puts down). B with a lift puts it down; else B is the
    /// screen's. Centre is inert.
    fn edit_menu(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        let h = self.highlight.unwrap_or(0).min(5);
        let ed = self.editing.as_mut()?;
        match ev {
            // Neutral leaves the highlight: the centre is inert here.
            MenuEvent::Sector(sector) => {
                self.stick = sector.is_some();
                let next = usize::from(sector?) % 6;
                if self.highlight == Some(next) {
                    return None;
                }
                self.highlight = Some(next);
                Some(MenuPulse::Move)
            }
            MenuEvent::Move(_) if self.stick => None,
            MenuEvent::Move(MenuDir::Right) => {
                self.highlight = Some((h + 1) % 6);
                Some(MenuPulse::Move)
            }
            MenuEvent::Move(MenuDir::Left) => {
                self.highlight = Some((h + 5) % 6);
                Some(MenuPulse::Move)
            }
            MenuEvent::Move(MenuDir::Up) => {
                self.highlight = Some(0);
                Some(MenuPulse::Move)
            }
            MenuEvent::Move(MenuDir::Down) => {
                self.highlight = Some(3);
                Some(MenuPulse::Move)
            }
            MenuEvent::Secondary => {
                ed.lifted = if ed.lifted == Some(h) { None } else { Some(h) };
                Some(MenuPulse::Confirm)
            }
            MenuEvent::Confirm => {
                match ed.lifted.take() {
                    Some(j) if j != h => self.edits.push_back(EditEvent::Swap(j, h)),
                    Some(_) => {}
                    None => self.edits.push_back(EditEvent::Pick(h)),
                }
                Some(MenuPulse::Confirm)
            }
            MenuEvent::Back if ed.lifted.is_some() => {
                ed.lifted = None;
                Some(MenuPulse::Confirm)
            }
            _ => None,
        }
    }

    /// `scale` is the chrome scale.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        canvas: &Canvas,
        ui: &crate::theme::Frame,
        width: u32,
        height: u32,
        scale: f32,
        fonts: &Fonts,
        dt: f64,
    ) {
        if !self.visible() {
            return;
        }
        // Twist drives opening; after commit the spring overshoots then seats. Reduce
        // motion: fade in place, no spring/spiral. Closing winds `shown` down.
        let reduce = ui.reduce_motion;
        self.reduced = reduce;
        if self.closing {
            self.shown = approach(f64::from(self.shown), 0.0, dt, fade::STATE) as f32;
            self.spring = Spring::rest(f64::from(self.shown));
            if self.shown < 0.02 {
                self.shown = 0.0;
                self.closing = false;
                self.geom.iter_mut().for_each(|g| *g = Rect::new_empty());
                self.sheet_rect = Rect::new_empty();
                return;
            }
        } else if self.committed {
            if reduce {
                self.shown = 1.0;
                self.spring = Spring::rest(1.0);
            } else {
                self.spring.step_spec(1.0, springs::RING, dt);
                self.spring.settle(1.0, 0.002, 0.02);
                self.shown = self.spring.pos as f32;
            }
        } else {
            self.shown = self.progress;
            self.spring = Spring::rest(f64::from(self.progress));
        }
        for k in 0..7 {
            let target = self.hot_target(k);
            self.hot[k] = if reduce {
                target
            } else {
                approach(f64::from(self.hot[k]), f64::from(target), dt, fade::STATE) as f32
            };
            if (self.hot[k] - target).abs() < 0.001 {
                self.hot[k] = target;
            }
        }
        self.sheet_rise = if !self.sheet {
            0.0
        } else if reduce {
            1.0
        } else {
            let r = approach(self.sheet_rise, 1.0, dt, fade::APPEAR);
            if r > 0.995 {
                1.0
            } else {
                r
            }
        };
        let shown = self.shown;
        // Opacity never exceeds 1 — the spring's overshoot is travel and size, not alpha.
        let vis = shown.min(1.0);
        let radius = RADIUS * scale;
        let slot_d = SLOT_D * scale;
        let air = RING_AIR * scale;
        let margin = radius + slot_d / 2.0 + air;
        // The label hangs under the bottom slot, so the foot keeps room for it too.
        let below = radius + slot_d + LABEL_H * scale + air;
        let cx = self
            .centre
            .0
            .clamp(margin, (width as f32 - margin).max(margin));
        let cy = self
            .centre
            .1
            .clamp(margin, (height as f32 - below).max(margin));
        let white = |a: f32| Color4f::new(1.0, 1.0, 1.0, a);

        // Scrim while open so nothing reaches the stream. Editor: none — its screen
        // owns the backdrop and the widgets under the ring.
        let editing = self.editing.is_some();
        if !editing {
            canvas.draw_rect(
                Rect::from_wh(width as f32, height as f32),
                &ring_scrim(cx, cy, radius * 2.8, vis),
            );
        }
        let lifted = self.editing.as_ref().and_then(|e| e.lifted);
        let carried = self
            .editing
            .as_ref()
            .and_then(|e| e.drag.as_ref().map(|d| (d.slot, d.dx, d.dy)));

        let armed = self.armed.clone();
        // The slots, the centre and the label fade as the sheet rises over them.
        let behind = 1.0 - self.sheet_rise as f32;
        for k in 0..6 {
            let q_raw = (shown - k as f32 * SLOT_LAG) / (1.0 - 5.0 * SLOT_LAG);
            let q = q_raw.clamp(0.0, 1.0);
            if q <= 0.0 {
                self.geom[k] = Rect::new_empty();
                continue;
            }
            // Overshoot is only `shown - 1`. Do not lift `q_raw` past 1: the lag
            // divide puts early slots above 1 near rest, and they would park past
            // their seats. Reduce motion: sit in place, `q` drives alpha only.
            let over = (shown - 1.0).max(0.0);
            let travel = if reduce { 1.0 } else { (q + over).min(1.15) };
            let q = q * behind;
            let turn = if self.clockwise { -40.0 } else { 40.0 };
            let deg = pf_client_core::ring::slot_angle_deg(k) + (1.0 - travel.min(1.0)) * turn;
            let (s, c) = deg.to_radians().sin_cos();
            let (mut x, mut y) = (cx + radius * travel * c, cy + radius * travel * s);
            let hot = self.hot[k];
            let mut r = slot_d / 2.0 * (0.6 + 0.4 * travel) * (1.0 + 0.08 * hot);
            if let Some((_, dx, dy)) = carried.filter(|(slot, _, _)| *slot == k) {
                x += dx;
                y += dy;
                r *= 1.08;
            } else if lifted == Some(k) {
                r *= 1.12;
            }
            let spec = self.cfg.ring[k].as_ref().map(|slot| self.spec(slot));
            let is_armed = spec
                .as_ref()
                .is_some_and(|s| armed.as_deref() == Some(&s.id));
            canvas.draw_circle(
                Point::new(x, y + 3.0 * scale),
                r,
                &soft_shadow(0.5 * q, 7.0 * scale),
            );
            draw_disc(
                canvas,
                fonts,
                x,
                y,
                r,
                q,
                scale,
                spec.as_ref(),
                is_armed,
                white,
            );
            if spec.is_none() && editing {
                // Editor: empty slot shows a plus. In-stream: plain glass.
                crate::icons::draw_icon(
                    canvas,
                    crate::icons::PLUS,
                    x,
                    y,
                    r * 0.7,
                    scale,
                    white(0.35 * q),
                );
            }
            canvas.draw_circle(
                Point::new(x, y),
                r - 0.5 * scale,
                &rim_light(y - r, y, 0.32 * q, scale),
            );
            highlight_ring(canvas, x, y, r, hot * q, scale, white);
            self.geom[k] = Rect::from_xywh(x - r, y - r, 2.0 * r, 2.0 * r);
        }
        let cq_raw = (shown - 6.0 * SLOT_LAG) / (1.0 - 6.0 * SLOT_LAG);
        let cq = cq_raw.clamp(0.0, 1.0);
        if cq > 0.0 {
            // Overshoot is only `shown - 1`, same as the slots.
            let over = (shown - 1.0).max(0.0);
            let pop = if reduce { 1.0 } else { (cq + over).min(1.15) };
            let cq = cq * behind;
            let hot = self.hot[6];
            let r = CENTRE_D * scale / 2.0 * (0.6 + 0.4 * pop) * (1.0 + 0.06 * hot);
            // Editor: centre is not a slot, so dimmed and inert.
            let more = Spec {
                id: "more".into(),
                label: c::ring_more().into(),
                short: c::ring_more().into(),
                enabled: !editing,
                reason: String::new(),
                armed: false,
                toggle: false,
                state: String::new(),
                muted: false,
                glyph: None,
            };
            canvas.draw_circle(
                Point::new(cx, cy + 3.0 * scale),
                r,
                &soft_shadow(0.5 * cq, 7.0 * scale),
            );
            draw_disc(
                canvas,
                fonts,
                cx,
                cy,
                r,
                cq,
                scale,
                Some(&more),
                false,
                white,
            );
            canvas.draw_circle(
                Point::new(cx, cy),
                r - 0.5 * scale,
                &rim_light(cy - r, cy, 0.32 * cq, scale),
            );
            highlight_ring(canvas, cx, cy, r, hot * cq, scale, white);
            self.geom[6] = Rect::from_xywh(cx - r, cy - r, 2.0 * r, 2.0 * r);
        } else {
            self.geom[6] = Rect::new_empty();
        }
        // The confirm button as the frame's legend names it, as the editor's hint does.
        let confirm = crate::glyphs::button_name(crate::glyphs::HintKey::Confirm, ui.glyphs);
        let label = self.hint.clone().or_else(|| match self.highlight {
            _ if lifted.is_some() => Some(con::console_ring_edit_swap(confirm)),
            Some(6) => Some(c::ring_more().into()),
            Some(k) => Some(
                self.cfg.ring[k]
                    .as_ref()
                    .map(|s| self.spec(s).label)
                    .unwrap_or_else(|| {
                        if editing {
                            con::console_ring_slot_empty_edit(confirm)
                        } else {
                            c::ring_slot_empty().into()
                        }
                    }),
            ),
            None => None,
        });
        if let Some(hint) = &label {
            let k = f64::from(scale);
            let pill = Pill::new(Size::Chip, Look::Video, hint);
            let w = pill.measure(fonts, k) as f32;
            // Fade with the ring; 8 px rise as `vis` goes to 1.
            let y = cy + radius + slot_d + (1.0 - vis) * 8.0 * scale;
            let r = Rect::from_xywh(cx - w / 2.0, y, w, LABEL_H * scale);
            pill.paint(canvas, &ui.dim(vis * behind), fonts, r, k);
        }
        if self.sheet {
            self.render_sheet(canvas, ui, width, height, scale, fonts, dt);
        } else {
            self.sheet_rect = Rect::new_empty();
        }
    }

    /// The sheet over the video at the window's foot, rising into place as it opens; its rows
    /// fan in on the list's own entrance.
    #[allow(clippy::too_many_arguments)]
    fn render_sheet(
        &mut self,
        canvas: &Canvas,
        ui: &crate::theme::Frame,
        width: u32,
        height: u32,
        scale: f32,
        fonts: &Fonts,
        dt: f64,
    ) {
        let rows = self.sheet_rows();
        let specs: Vec<RowSpec> = rows.iter().map(|r| self.sheet_row_spec(r)).collect();
        let k = f64::from(scale);
        let s = Sheet {
            title: None,
            tag: None,
            hints: &[],
            width: SHEET_W,
            height: list_height(rows.len()),
            look: sheet::Look::Video {
                rise: self.sheet_rise as f32,
            },
            shape: sheet::Shape::Rows,
        };
        let area = Rect::from_wh(width as f32, height as f32);
        let list = &mut self.list;
        let (card, _) = sheet::draw(canvas, ui, fonts, area, &s, k, |ui, content| {
            list.render(canvas, ui, content, &specs, fonts, k, dt, true);
        });
        self.sheet_rect = card;
    }
}

/// The height of `n` menu rows, the gaps between them included, design units.
fn list_height(n: usize) -> f64 {
    let n = n as f64;
    n * ROW_H + (n - 1.0).max(0.0) * space::ROW_GAP
}

/// Shared slot icon (`overlay_actions::slot_icon` via [`crate::icons`]) so GTK/Windows
/// editors cannot disagree. Mic swaps to its struck form while muted. `None` for a
/// shortcut (the chord is the face) and any host action beyond the three powers.
fn slot_icon(id: &str, muted: bool) -> Option<crate::icons::Icon> {
    crate::icons::by_name(pf_client_core::overlay_actions::slot_icon(id, muted)?)
}

/// Glow past the edge and a crisp ring, both at `amount`. Caller eases so the mark
/// travels between discs.
fn highlight_ring(
    canvas: &Canvas,
    x: f32,
    y: f32,
    r: f32,
    amount: f32,
    scale: f32,
    white: impl Fn(f32) -> Color4f,
) {
    if amount <= 0.01 {
        return;
    }
    let rr = r + 3.0 * scale;
    canvas.draw_circle(
        Point::new(x, y),
        rr,
        &glow_ring(0.5 * amount, 3.0 * scale, 6.0 * scale),
    );
    canvas.draw_circle(
        Point::new(x, y),
        rr,
        &stroke(white(0.85 * amount), 2.0 * scale),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_disc(
    canvas: &Canvas,
    fonts: &Fonts,
    x: f32,
    y: f32,
    r: f32,
    alpha: f32,
    scale: f32,
    spec: Option<&Spec>,
    armed: bool,
    white: impl Fn(f32) -> Color4f,
) {
    let base = if armed { 0.75 } else { 0.55 };
    canvas.draw_circle(
        Point::new(x, y),
        r,
        &fill(Color4f::new(0.0, 0.0, 0.0, base * alpha)),
    );
    canvas.draw_circle(
        Point::new(x, y),
        r,
        &stroke(white((if armed { 0.6 } else { 0.18 }) * alpha), scale),
    );
    let Some(spec) = spec else { return };
    let color = if armed {
        Color4f::new(1.0, 0.35, 0.35, alpha)
    } else if spec.enabled {
        white(0.95 * alpha)
    } else {
        white(0.35 * alpha)
    };
    let size = f64::from(12.0 * scale * (r / (SLOT_D * scale / 2.0)).clamp(0.6, 1.2));
    // Shortcut: stacked keycap, since one line overruns the disc.
    if spec.id.starts_with("shortcut:") && spec.short.contains('+') {
        keycap_text(canvas, fonts, x, y, r, size, &spec.short, color);
        return;
    }
    if let Some(mark) = spec.glyph {
        let w = r * 1.05;
        crate::glyphs::pad_mark(
            canvas,
            mark,
            f64::from(x - w / 2.0),
            f64::from(y),
            f64::from(w),
            f64::from(scale),
            color,
        );
        return;
    }
    if let Some(icon) = slot_icon(&spec.id, spec.muted) {
        crate::icons::draw_icon(canvas, icon, x, y, r * 1.05, scale, color);
        return;
    }
    let tw = fonts.measure(&spec.short, W::SemiBold, size);
    fonts.draw(
        canvas,
        &spec.short,
        f64::from(x - tw / 2.0),
        f64::from(y + size as f32 * 0.35),
        W::SemiBold,
        size,
        color,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::overlay_actions::GroupId;
    use punktfunk_core::input::gamepad as wire;

    fn facts() -> RingFacts {
        RingFacts {
            mode: (1920, 1080, 60),
            native_mode: (1920, 1080, 60),
            mic_available: true,
            ..RingFacts::default()
        }
    }

    /// A stream started outside the console has no Split screen row. On a console's side the
    /// row opens the map: the ring closes and the host hears it once.
    #[test]
    fn split_screen_is_offered_only_on_a_consoles_side() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        assert!(!r.sheet_rows().contains(&SheetRow::Split), "no console");
        r.offer_split(true);
        let rows = r.sheet_rows();
        r.list.cursor = rows.iter().position(|row| *row == SheetRow::Split).unwrap();
        assert_eq!(r.sheet_row_spec(&SheetRow::Split).label, "Split screen");
        r.sheet_msg(ListMsg::Activate, &rows);
        assert!(!r.open(), "the map takes the ring's place");
        assert_eq!(r.take_command(), None);
        assert!(r.take_map());
        assert!(!r.take_map(), "heard once");
    }

    #[test]
    fn scroll_inversion_sheet_tracks_live_value_and_grants() {
        let mut r = Ring::new();
        let mut f = RingFacts {
            pointer_granted: true,
            ..facts()
        };
        r.set_facts(&f);
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        let rows = r.sheet_rows();
        r.list.cursor = rows
            .iter()
            .position(|row| *row == SheetRow::ScrollInvert)
            .unwrap();
        assert_eq!(
            r.sheet_row_spec(&SheetRow::ScrollInvert).value.as_deref(),
            Some("Off")
        );
        r.sheet_msg(ListMsg::Activate, &rows);
        assert_eq!(r.take_command(), Some(RingCommand::ToggleScrollInvert));
        let damage = r.damage();
        f.invert_scroll = true;
        r.set_facts(&f);
        assert_eq!(
            r.sheet_row_spec(&SheetRow::ScrollInvert).value.as_deref(),
            Some("On")
        );
        assert_ne!(r.damage(), damage);
        f.pointer_granted = false;
        r.set_facts(&f);
        assert!(!r.sheet_row_spec(&SheetRow::ScrollInvert).enabled);
        r.sheet_msg(ListMsg::Activate, &rows);
        r.sheet_msg(ListMsg::Adjust(1), &rows);
        assert_eq!(r.take_command(), None);
    }

    #[test]
    fn a_twist_opens_and_a_lift_short_of_commit_closes() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Turn {
            progress: 0.4,
            clockwise: true,
            x: 300.0,
            y: 300.0,
        });
        assert!(r.open());
        r.input(RingInput::Cancel);
        assert!(!r.open());
        r.input(RingInput::Turn {
            progress: 1.0,
            clockwise: true,
            x: 300.0,
            y: 300.0,
        });
        r.input(RingInput::Commit);
        r.input(RingInput::Cancel);
        assert!(!r.open());
    }

    /// A keyboard has no stick to release, so every stop has to be reachable from the keys,
    /// and the dial opens on the centre, where Enter already goes.
    #[test]
    fn a_keyboard_reaches_every_stop_on_the_dial() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        assert_eq!(r.highlight(), Some(6), "the dial opens on the centre");

        // Tab tours the six discs and comes back through the centre.
        for k in 0..6 {
            r.key(Key::Tab, false);
            assert_eq!(r.highlight(), Some(k));
        }
        r.key(Key::Tab, false);
        assert_eq!(r.highlight(), Some(6), "after the last disc, the centre");

        // Up is 12 o'clock, and from 12 o'clock it is the centre. Down the same at 6.
        r.key(Key::Up, false);
        assert_eq!(r.highlight(), Some(0));
        r.key(Key::Up, false);
        assert_eq!(r.highlight(), Some(6));
        r.key(Key::Down, false);
        assert_eq!(r.highlight(), Some(3));
        r.key(Key::Down, false);
        assert_eq!(r.highlight(), Some(6));

        // The arrows still step the ring itself, and never onto the centre.
        r.key(Key::Right, false);
        assert_eq!(r.highlight(), Some(0));
        r.key(Key::Left, false);
        assert_eq!(r.highlight(), Some(5));
    }

    /// A held Enter opens the sheet and goes no further: its repeats are not presses.
    #[test]
    fn a_held_enter_never_ends_the_stream() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        r.key(Key::Return, false);
        for _ in 0..20 {
            r.key(Key::Return, true);
        }
        assert_eq!(r.take_command(), None);
    }

    /// The sheet is the whole catalogue, so an action the ring can actually fire must be on
    /// it.
    #[test]
    fn the_sheet_offers_every_action_this_platform_can_fire() {
        let desktop = RingFacts {
            windowed: true,
            pointer_capture: true,
            ..facts()
        };
        for f in [facts(), desktop] {
            sheet_offers_every_fireable_action(&f);
        }
    }

    fn sheet_offers_every_fireable_action(f: &RingFacts) {
        let mut r = Ring::new();
        r.set_facts(f);
        let on_sheet: Vec<String> = r
            .sheet_rows()
            .iter()
            .filter_map(|row| match row {
                SheetRow::Slot(s) => Some(s.id()),
                _ => None,
            })
            .collect();
        for group in pf_client_core::overlay_actions::catalogue(&r.cfg, RingPlatform::Desktop) {
            // Host actions and shortcuts are appended from what this host offers, and the
            // empty slot is the editor's eraser — none of the three is a fixed row.
            if matches!(
                group.id,
                GroupId::Host | GroupId::Shortcuts | GroupId::Empty
            ) {
                continue;
            }
            for entry in group.entries {
                let Some(slot) = SlotId::parse(&entry.id) else {
                    continue;
                };
                // A platform that cannot serve it says so in the editor; the sheet may skip it.
                if !r.spec(&slot).enabled {
                    continue;
                }
                assert!(
                    on_sheet.contains(&entry.id),
                    "{} is fireable here and the sheet never lists it",
                    entry.id
                );
            }
        }
    }

    /// Release input and Mouse mode need a captured pointer, Fullscreen and Minimize a window;
    /// each closes the ring and asks once. Clipboard sharing stays dimmed.
    #[test]
    fn the_window_and_capture_slots_follow_their_facts() {
        let slots = [
            (SlotId::ReleaseInput, RingCommand::ToggleCapture),
            (SlotId::MouseMode, RingCommand::ToggleMouseMode),
            (SlotId::Fullscreen, RingCommand::ToggleFullscreen),
            (SlotId::Minimize, RingCommand::Minimize),
        ];
        let mut r = Ring::new();
        r.set_facts(&facts());
        for (slot, _) in &slots {
            r.fire(slot);
            assert_eq!(r.take_command(), None, "{slot:?} is dimmed on a TV");
        }
        assert_eq!(r.hint.as_deref(), Some("This device has no window"));
        r.set_facts(&RingFacts {
            windowed: true,
            pointer_capture: true,
            ..facts()
        });
        for (slot, cmd) in slots {
            r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
            r.fire(&slot);
            assert_eq!(r.take_command(), Some(cmd));
            assert!(!r.open(), "{slot:?} closes the ring");
        }
        r.fire(&SlotId::Clipboard);
        assert_eq!(r.take_command(), None);
        assert_eq!(r.hint.as_deref(), Some("Not on this device yet"));
    }

    /// A key combination may be a modifier alone: the Windows key opens the Start menu.
    #[test]
    fn a_modifier_alone_is_a_key_combination_the_ring_sends() {
        let mut r = Ring::new();
        r.set_facts(&RingFacts {
            overlay_actions:
                r#"{"v":2,"ring":["shortcut:s1"],"shortcuts":[{"id":"s1","keys":["win"]}]}"#.into(),
            ..facts()
        });
        let slot = SlotId::Shortcut("s1".into());
        let s = r.spec(&slot);
        assert!(s.enabled);
        assert_eq!((s.label.as_str(), s.short.as_str()), ("Win", "Win"));
        r.fire(&slot);
        assert_eq!(
            r.take_command(),
            Some(RingCommand::Shortcut(vec!["win".into()]))
        );
    }

    /// The sheet lists End game only while a game this device launched is on the stream;
    /// firing it arms first, then asks for exactly that title.
    #[test]
    fn end_game_follows_the_streamed_game_and_arms_first() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        let listed = |r: &Ring| {
            r.sheet_rows()
                .iter()
                .any(|row| matches!(row, SheetRow::Slot(SlotId::EndGame)))
        };
        assert!(!listed(&r), "a desktop stream has no game to end");
        r.fire(&SlotId::EndGame);
        assert_eq!(r.take_command(), None, "nothing to end: it says why");
        r.set_facts(&RingFacts {
            streamed_game: Some(("steam:570".into(), "Dota 2".into())),
            ..facts()
        });
        assert!(listed(&r));
        r.fire(&SlotId::EndGame);
        assert_eq!(r.take_command(), None, "the first press only arms");
        r.fire(&SlotId::EndGame);
        assert_eq!(
            r.take_command(),
            Some(RingCommand::EndGame {
                app_id: "steam:570".into(),
                title: "Dota 2".into(),
            })
        );
    }

    #[test]
    fn end_stream_needs_two_presses_and_a_toggle_keeps_the_ring_open() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.fire(&SlotId::EndStream);
        assert_eq!(r.take_command(), None, "the first press only arms");
        assert_eq!(r.armed.as_deref(), Some("end_stream"));
        assert_eq!(r.hint.as_deref(), Some("End stream — press again"));
        r.fire(&SlotId::EndStream);
        assert_eq!(r.take_command(), Some(RingCommand::EndStream));
        assert!(!r.open());

        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        r.fire(&SlotId::Stats);
        assert_eq!(r.take_command(), Some(RingCommand::CycleStats));
        assert!(r.open(), "a toggle leaves the ring open (D6)");
        r.fire(&SlotId::Keyboard);
        assert_eq!(r.take_command(), Some(RingCommand::Keyboard));
        assert!(!r.open(), "a command closes it");
    }

    #[test]
    fn the_system_buttons_tap_the_host_pad_and_close_the_ring() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        r.fire(&SlotId::Guide);
        assert_eq!(
            r.take_command(),
            Some(RingCommand::TapButton(wire::BTN_GUIDE))
        );
        assert!(!r.open(), "the host's overlay is taking the screen");
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        r.fire(&SlotId::Qam);
        assert_eq!(
            r.take_command(),
            Some(RingCommand::TapButton(wire::BTN_MISC1))
        );
    }

    /// The player's own toggle and the operator's mute are separate facts: firing the slot
    /// always asks for the local flip, and the slot never says "On" while the host is muting.
    #[test]
    fn the_mute_slot_names_whose_mute_it_is() {
        use punktfunk_core::audio::{AUDIO_MUTE_HOST, AUDIO_MUTE_LOCAL};

        let mut r = Ring::new();
        r.set_facts(&RingFacts { ..facts() });
        assert_eq!(r.spec(&SlotId::StreamMute).state, "Off");

        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        r.fire(&SlotId::StreamMute);
        assert_eq!(r.take_command(), Some(RingCommand::ToggleStreamMute));
        assert!(r.open(), "a toggle leaves the ring open");

        r.set_facts(&RingFacts {
            audio_mute: AUDIO_MUTE_LOCAL,
            ..facts()
        });
        assert_eq!(r.spec(&SlotId::StreamMute).state, "Muted on this device");
        assert_eq!(r.spec(&SlotId::StreamMute).short, "Mute ✕");

        r.set_facts(&RingFacts {
            audio_mute: AUDIO_MUTE_HOST,
            ..facts()
        });
        assert_eq!(r.spec(&SlotId::StreamMute).state, "Muted by the host");
        assert_eq!(
            r.spec(&SlotId::StreamMute).short,
            "Mute",
            "the face follows the player's own toggle; the badge carries the host's"
        );

        r.set_facts(&RingFacts {
            audio_mute: AUDIO_MUTE_HOST | AUDIO_MUTE_LOCAL,
            ..facts()
        });
        assert_eq!(
            r.spec(&SlotId::StreamMute).state,
            "Muted by the host and on this device"
        );
    }

    #[test]
    fn controller_mouse_cycles_in_place_and_needs_a_pad_and_the_pointer_grant() {
        let mut r = Ring::new();
        r.set_facts(&RingFacts {
            pad_mouse_target: 0b1,
            pointer_granted: true,
            ..facts()
        });
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        r.fire(&SlotId::PadMouse);
        assert_eq!(r.take_command(), Some(RingCommand::CyclePadMouse));
        assert!(r.open(), "a toggle leaves the ring open");
        for (mode, state) in [
            (PadMouseMode::Off, "Off"),
            (PadMouseMode::Touchpad, "Touchpad"),
            (PadMouseMode::Full, "Full"),
        ] {
            r.set_facts(&RingFacts {
                pad_mouse_target: 0b1,
                pointer_granted: true,
                pad_mouse: mode,
                ..facts()
            });
            assert_eq!(r.spec(&SlotId::PadMouse).state, state);
        }

        let mut r = Ring::new();
        r.set_facts(&RingFacts {
            pad_mouse_target: 0b1,
            ..facts()
        });
        r.fire(&SlotId::PadMouse);
        assert_eq!(r.take_command(), None);
        assert!(r
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("controller input")));

        let mut r = Ring::new();
        r.set_facts(&RingFacts {
            pointer_granted: true,
            ..facts()
        });
        r.fire(&SlotId::PadMouse);
        assert_eq!(r.take_command(), None);
        assert!(r
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("No controller")));
    }

    #[test]
    fn controller_type_cycles_in_place_and_needs_a_pad() {
        let mut r = Ring::new();
        r.set_facts(&RingFacts {
            pad_mouse_target: 0b1,
            pad_type: GamepadPref::DualSense,
            ..facts()
        });
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        assert_eq!(r.spec(&SlotId::PadType).state, "DualSense");
        assert!(
            r.spec(&SlotId::PadType).glyph.is_some(),
            "a picked type shows its mark"
        );
        r.fire(&SlotId::PadType);
        assert_eq!(r.take_command(), Some(RingCommand::CyclePadType));
        assert!(r.open(), "a toggle leaves the ring open");

        let mut r = Ring::new();
        r.set_facts(&facts());
        assert!(
            r.spec(&SlotId::PadType).glyph.is_none(),
            "Automatic keeps the gamepad icon"
        );
        r.fire(&SlotId::PadType);
        assert_eq!(r.take_command(), None);
        assert!(r
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("No controller")));
    }

    #[test]
    fn a_dimmed_slot_says_why_and_sends_nothing() {
        let mut r = Ring::new();
        r.set_facts(&RingFacts {
            mic_available: false,
            ..facts()
        });
        r.fire(&SlotId::Mic);
        assert_eq!(r.take_command(), None);
        assert!(r.hint.as_deref().is_some_and(|h| h.contains("microphone")));
    }

    #[test]
    fn the_resolution_row_cycles_presets_from_native() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.adjust(&SheetRow::Resolution, 1);
        assert_eq!(
            r.take_command(),
            Some(RingCommand::RequestMode {
                width: 2560,
                height: 1440,
                refresh_hz: 60
            })
        );
        r.adjust(&SheetRow::Resolution, -1);
        assert_eq!(
            r.take_command(),
            Some(RingCommand::RequestMode {
                width: 1280,
                height: 720,
                refresh_hz: 60
            }),
            "wraps the other way"
        );
    }

    #[test]
    fn the_pad_steps_the_highlight_and_confirms_it() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        assert_eq!(r.highlight, Some(6), "the centre, lit, until moved");
        r.menu(MenuEvent::Move(MenuDir::Right));
        assert_eq!(
            r.highlight,
            Some(0),
            "from the centre, Right lands on 12 o'clock"
        );
        r.menu(MenuEvent::Move(MenuDir::Left));
        assert_eq!(r.highlight, Some(5), "anticlockwise wraps");
        r.menu(MenuEvent::Move(MenuDir::Down));
        assert_eq!(r.highlight, Some(3));
        r.menu(MenuEvent::Secondary);
        assert_eq!(r.highlight, Some(6));
        r.menu(MenuEvent::Confirm);
        assert!(r.sheet, "A on the centre opens the sheet");
        r.menu(MenuEvent::Back);
        assert!(!r.sheet && r.open(), "B leaves the sheet, keeps the ring");
        r.menu(MenuEvent::Move(MenuDir::Up));
        r.menu(MenuEvent::Confirm); // desktop default slot 0 is End stream: arms
        assert_eq!(r.armed.as_deref(), Some("end_stream"));
        r.menu(MenuEvent::Back);
        assert!(!r.open(), "B closes the ring");
    }

    #[test]
    fn the_damage_key_keeps_changing_until_the_ring_has_settled() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 300.0, y: 300.0 });
        assert!(r.animating(), "the arrival is on the move");
        r.tick();
        let a = r.damage();
        r.tick();
        assert_ne!(a, r.damage(), "a tick is a new key while animating");
        // No canvas: land the spring the way `render` would.
        r.spring = Spring::rest(1.0);
        r.shown = 1.0;
        assert!(!r.animating(), "landed");
        r.tick();
        let b = r.damage();
        r.tick();
        assert_eq!(b, r.damage(), "settled: a tick changes nothing");
        r.menu(MenuEvent::Move(MenuDir::Right));
        assert!(r.animating(), "the highlight's glow is on the move");
        r.input(RingInput::Toggle { x: 0.0, y: 0.0 });
        assert!(!r.open(), "closed for input at once");
        assert!(
            r.visible() && r.animating() && r.damage() != 0,
            "still drawn while it winds in"
        );
    }

    /// A settled ring redraws when the game it can end shows up.
    #[test]
    fn a_settled_ring_redraws_when_end_game_becomes_available() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 300.0, y: 300.0 });
        r.spring = Spring::rest(1.0);
        r.shown = 1.0;
        assert!(!r.animating(), "settled");
        let before = r.damage();
        r.set_facts(&RingFacts {
            streamed_game: Some(("steam:570".into(), "Dota 2".into())),
            ..facts()
        });
        assert_ne!(r.damage(), before);
    }

    /// The Controller type slot draws the picked pad's silhouette.
    #[test]
    fn a_settled_ring_redraws_when_the_controller_type_changes() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 300.0, y: 300.0 });
        r.spring = Spring::rest(1.0);
        r.shown = 1.0;
        assert!(!r.animating(), "settled");
        let before = r.damage();
        r.set_facts(&RingFacts {
            pad_type: GamepadPref::DualSense,
            ..facts()
        });
        assert_ne!(r.damage(), before);
    }

    #[test]
    fn a_toggles_hint_names_the_state_the_facts_report_after_it() {
        let mut r = Ring::new();
        let mut f = facts();
        r.set_facts(&f);
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        r.fire(&SlotId::Mic);
        assert_eq!(r.take_command(), Some(RingCommand::ToggleMic));
        f.mic_muted = true;
        r.set_facts(&f);
        let muted = format!("{}: {}", c::ring_mic(), c::ring_mic_muted());
        assert_eq!(r.hint.as_deref(), Some(muted.as_str()));
        r.fire(&SlotId::Keyboard);
        f.mic_muted = false;
        r.set_facts(&f);
        assert_eq!(r.hint, None, "another command's hint is not the toggle's");
    }

    #[test]
    fn the_stick_points_at_a_slot_and_the_dpad_steps_only_when_it_lets_go() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        assert!(matches!(
            r.menu(MenuEvent::Sector(Some(4))),
            Some(MenuPulse::Move)
        ));
        assert_eq!(r.highlight, Some(4));
        assert!(
            r.menu(MenuEvent::Move(MenuDir::Right)).is_none(),
            "the stick's own move"
        );
        assert_eq!(r.highlight, Some(4));
        assert!(
            r.menu(MenuEvent::Sector(Some(4))).is_none(),
            "same sector: nothing to say"
        );
        r.menu(MenuEvent::Sector(None));
        assert_eq!(r.highlight, Some(6), "neutral is the centre");
        r.menu(MenuEvent::Move(MenuDir::Right));
        assert_eq!(r.highlight, Some(0), "the D-pad steps again");
        r.menu(MenuEvent::Back);
        assert!(!r.stick);

        let mut e = Ring::new();
        e.set_facts(&facts());
        e.edit_at(300.0, 300.0);
        e.menu(MenuEvent::Sector(Some(2)));
        assert_eq!(e.highlight, Some(2));
        e.menu(MenuEvent::Move(MenuDir::Left));
        assert_eq!(e.highlight, Some(2), "held: the move is the stick's");
        e.menu(MenuEvent::Sector(None));
        assert_eq!(
            e.highlight,
            Some(2),
            "the centre is inert here, so the slot stays"
        );
        e.menu(MenuEvent::Move(MenuDir::Left));
        assert_eq!(e.highlight, Some(1));
    }

    /// On a tall window at 100 % the sheet holds every row: its list does not scroll.
    #[test]
    fn a_sheet_with_room_holds_every_row() {
        let fonts = crate::theme::build_fonts().unwrap();
        let (w, h) = (1280, 2400);
        let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 640.0, y: 600.0 });
        r.menu(MenuEvent::Confirm);
        let ui = crate::theme::Frame::default();
        for _ in 0..120 {
            r.render(
                surface.canvas(),
                &ui,
                w as u32,
                h as u32,
                1.0,
                &fonts,
                1.0 / 60.0,
            );
        }
        let last = r.sheet_rows().len() - 1;
        let row = r.list.row_rect(last).expect("the sheet laid out its rows");
        // The sheet holds its rows 8 in on every side.
        let foot = r.sheet_rect.bottom - 8.0;
        assert!(
            row.bottom <= foot + 0.5,
            "row {last} ends at {} past {foot}",
            row.bottom
        );
    }

    /// A ring opened at the window's foot rises until the label under it is in the window.
    #[test]
    fn the_label_stays_in_the_window_at_its_foot() {
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 640.0, y: 800.0 });
        let ui = crate::theme::Frame::default();
        r.render(surface.canvas(), &ui, 1280, 800, 1.0, &fonts, 1.0);
        let cy = r.geom[6].center_y();
        let label_foot = cy + RADIUS + SLOT_D + LABEL_H;
        assert!(label_foot <= 800.0, "the label ends at {label_foot}");
    }

    /// Opened where the run loop opens it, at a side's centre, the ring stands there at a
    /// side's sizes, and its slots and its sheet lie inside the side.
    #[test]
    fn the_ring_stands_on_a_sides_centre() {
        let fonts = crate::theme::build_fonts().unwrap();
        let ui = crate::theme::Frame::default();
        for (w, h, scale) in [(710u32, 800u32, 1.0f32), (1066, 600, 1.0), (960, 540, 0.9)] {
            let mut surface = skia_safe::surfaces::raster_n32_premul((w as i32, h as i32)).unwrap();
            let mut r = Ring::new();
            r.set_facts(&facts());
            let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
            r.input(RingInput::Toggle { x: cx, y: cy });
            let part = Rect::from_wh(w as f32, h as f32);
            let inside = |q: Rect| {
                q.left >= part.left
                    && q.top >= part.top
                    && q.right <= part.right
                    && q.bottom <= part.bottom
            };
            for sheet in [false, true] {
                if sheet {
                    r.menu(MenuEvent::Confirm);
                }
                for _ in 0..120 {
                    r.render(surface.canvas(), &ui, w, h, scale, &fonts, 1.0 / 60.0);
                }
                let centre = r.geom[6];
                let at = (centre.center_x(), centre.center_y());
                assert!(
                    (at.0 - cx).abs() < 0.5 && (at.1 - cy).abs() < 0.5,
                    "{w}×{h}: {at:?}"
                );
                assert!(r.geom.iter().all(|g| inside(*g)), "{w}×{h}: {:?}", r.geom);
                assert_eq!(!r.sheet_rect.is_empty(), sheet);
                assert!(inside(r.sheet_rect), "{w}×{h}: {:?}", r.sheet_rect);
            }
        }
    }

    /// The band the editor keeps for the label is the stream pill's height.
    #[test]
    fn the_label_band_is_the_pills_height() {
        let pill = Pill::new(Size::Chip, Look::Video, "");
        assert!((f64::from(LABEL_H) - pill.height(1.0)).abs() < 1e-5);
    }

    #[test]
    fn every_built_in_slot_has_an_icon() {
        for id in [
            "end_stream",
            "disconnect_linger",
            "touch_mode",
            "keyboard",
            "stats",
            "mic",
            "pad",
            "send_text",
            "guide",
            "qam",
            "more",
            "host:power.sleep",
            "host:power.reboot",
            "host:power.shutdown",
        ] {
            assert!(slot_icon(id, false).is_some(), "{id} has no icon");
        }
        assert!(slot_icon("mic", true).is_some());
        assert!(slot_icon("host:custom.eject", false).is_none());
        assert!(slot_icon("shortcut:s1", false).is_none());
    }

    #[test]
    fn the_editor_picks_lifts_and_swaps_without_ever_firing() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.edit_at(300.0, 300.0);
        assert_eq!(r.highlight(), Some(0), "a pad has somewhere to start");
        r.menu(MenuEvent::Confirm);
        assert_eq!(r.take_edit(), Some(EditEvent::Pick(0)));
        assert_eq!(r.take_command(), None, "End stream did not arm or fire");
        assert_eq!(r.armed, None);
        r.menu(MenuEvent::Secondary);
        assert!(r.carrying());
        r.menu(MenuEvent::Move(MenuDir::Right));
        r.menu(MenuEvent::Move(MenuDir::Right));
        r.menu(MenuEvent::Confirm);
        assert_eq!(r.take_edit(), Some(EditEvent::Swap(0, 2)));
        assert!(!r.carrying());
        r.menu(MenuEvent::Secondary);
        assert!(
            matches!(r.menu(MenuEvent::Back), Some(MenuPulse::Confirm)),
            "B puts it down"
        );
        assert!(!r.carrying());
        assert!(
            r.menu(MenuEvent::Back).is_none(),
            "with nothing lifted B is the screen's"
        );
        assert!(r.open(), "and the ring stayed open");
    }

    #[test]
    fn the_editor_takes_a_click_as_a_pick_and_a_carry_as_a_swap() {
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.edit_at(300.0, 300.0);
        // Stand-in slot rects at 12 and 2 o'clock; the ring is fully shown.
        r.geom[0] = Rect::from_xywh(272.0, 152.0, 56.0, 56.0);
        r.geom[1] = Rect::from_xywh(376.0, 212.0, 56.0, 56.0);
        let at = |x: f64, y: f64, kind: PointerKind| Pointer { x, y, kind };
        assert!(
            !r.pointer(at(300.0, 300.0, PointerKind::Press)),
            "between the discs"
        );
        assert!(r.pointer(at(300.0, 180.0, PointerKind::Press)));
        assert!(r.pointer(at(302.0, 181.0, PointerKind::Release)));
        assert_eq!(r.take_edit(), Some(EditEvent::Pick(0)));
        assert!(r.pointer(at(300.0, 180.0, PointerKind::Press)));
        assert!(r.pointer(at(360.0, 220.0, PointerKind::Move)));
        assert!(r.carrying());
        assert!(r.pointer(at(404.0, 240.0, PointerKind::Release)));
        assert_eq!(r.take_edit(), Some(EditEvent::Swap(0, 1)));
        assert!(!r.carrying());
    }

    /// The sheet open and drawn, so its rows have real rects to press; row 0 is End stream.
    fn rendered_sheet() -> (Ring, Rect) {
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 640.0, y: 300.0 });
        r.menu(MenuEvent::Confirm); // the lit centre opens the sheet
        for _ in 0..120 {
            let ui = crate::theme::Frame::default();
            r.render(surface.canvas(), &ui, 1280, 800, 1.0, &fonts, 1.0 / 60.0);
        }
        let row = r.list.row_rect(0).expect("the sheet drew its rows");
        (r, row)
    }

    /// The largest colour channel in `r` of an opaque N32 surface, 0-255.
    fn brightest(surface: &mut skia_safe::Surface, r: skia_safe::IRect) -> u8 {
        let (w, h) = (surface.width(), surface.height());
        let info = skia_safe::ImageInfo::new_n32_premul((w, h), None);
        let mut px = vec![0u8; (w * h * 4) as usize];
        assert!(surface.read_pixels(&info, &mut px, (w * 4) as usize, (0, 0)));
        let r = skia_safe::IRect::intersect(&r, &skia_safe::IRect::from_wh(w, h)).unwrap();
        let at = |x: i32, y: i32| ((y * w + x) * 4) as usize;
        (r.top..r.bottom)
            .flat_map(|y| (r.left..r.right).map(move |x| (x, y)))
            .flat_map(|(x, y)| px[at(x, y)..at(x, y) + 3].to_vec())
            .max()
            .unwrap_or(0)
    }

    /// On a pale palette the sheet's rows read light on its dark plate, as on a dark one.
    #[test]
    fn the_sheets_rows_read_light_on_a_pale_palette() {
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let paper = crate::palette::palette("paper");
        let ui = crate::theme::Frame::new(crate::theme::Ink::of(paper), false, false, 0.0);
        let mut r = Ring::new();
        r.set_facts(&facts());
        r.input(RingInput::Toggle { x: 640.0, y: 300.0 });
        r.menu(MenuEvent::Confirm);
        for _ in 0..120 {
            surface.canvas().clear(Color4f::new(0.0, 0.0, 0.0, 1.0));
            r.render(surface.canvas(), &ui, 1280, 800, 1.0, &fonts, 1.0 / 60.0);
        }
        // An unfocused row's label, Resolution: its half of the row.
        let row = r.list.row_rect(2).expect("the sheet drew its rows");
        let label = skia_safe::IRect::from_ltrb(
            row.left as i32,
            row.top as i32,
            row.center_x() as i32,
            row.bottom as i32,
        );
        let ink = brightest(&mut surface, label);
        assert!(ink > 160, "the label's brightest channel is {ink}");
    }

    /// A finger swipe on the sheet steps its rows and fires none. The same contact
    /// lifted in place is the tap, fired on the lift at the anchor.
    #[test]
    fn a_touch_swipe_scrolls_the_sheet_without_firing_a_row() {
        use crate::pointer::Touch;
        use pf_client_core::console::{PointerButton, PointerInput};
        let (mut r, row) = rendered_sheet();
        let (cx, cy) = (row.center_x(), row.center_y());
        let mut touch = Touch::default();
        let mut feed = |r: &mut Ring, input| touch.feed(input, 1.0, 0.0, |p| r.pointer(p));
        let down = PointerInput::Down {
            x: cx,
            y: cy,
            button: PointerButton::Primary,
            touch: true,
        };

        feed(&mut r, down);
        for i in 1..=6 {
            feed(
                &mut r,
                PointerInput::Move {
                    x: cx,
                    y: cy - (i as f32) * 40.0,
                },
            );
        }
        feed(
            &mut r,
            PointerInput::Up {
                x: cx,
                y: cy - 240.0,
                button: PointerButton::Primary,
            },
        );
        assert!(r.list.cursor > 0, "the swipe stepped the rows");
        assert!(r.sheet, "the sheet stayed up");
        assert_eq!(r.armed, None, "a swipe across a row fires nothing");
        assert_eq!(r.take_command(), None);

        feed(&mut r, down);
        assert_eq!(r.armed, None, "a finger must not act on contact");
        feed(
            &mut r,
            PointerInput::Up {
                x: cx,
                y: cy,
                button: PointerButton::Primary,
            },
        );
        assert_eq!(
            r.armed.as_deref(),
            Some("end_stream"),
            "the tap lands on the lift, at the anchor"
        );
    }

    #[test]
    fn closed_means_no_damage_and_no_pointer_consumption() {
        let mut r = Ring::new();
        assert_eq!(r.damage(), 0);
        assert!(!r.pointer(Pointer {
            x: 1.0,
            y: 1.0,
            kind: PointerKind::Press
        }));
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        assert_ne!(r.damage(), 0);
        assert!(r.pointer(Pointer {
            x: 1.0,
            y: 1.0,
            kind: PointerKind::Move
        }));
    }
}
