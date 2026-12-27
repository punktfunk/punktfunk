//! What the ring over a stream is doing, and what each input makes of it.
//!
//! [`State::step`] takes one [`Msg`] at a time. What the ring asks of its host gathers in the state
//! until the host takes it. Time is a message as well, so the ring closes and forgets by the clock of
//! the frames it is drawn in.

use super::spec::Slots;
use crate::model::ConsoleCmd;
use crate::widgets::RowSpec;
use pf_client_core::host_actions::ActionInfo;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use pf_client_core::overlay_actions::SlotId;
use pf_client_core::ring::{RingCommand, RingFacts, RingInput};
use pf_l10n::client as c;
use pf_l10n::console as con;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const IDLE_CLOSE: Duration = Duration::from_secs(8);
const HINT_LIFE: Duration = Duration::from_secs(2);
/// The place of the centre after the six slots.
pub(super) const CENTRE: usize = 6;

const RES_PRESETS: [(&str, u32, u32); 3] = [
    ("1440p", 2560, 1440),
    ("1080p", 1920, 1080),
    ("720p", 1280, 720),
];
const HZ_PRESETS: [u32; 2] = [120, 60];

/// A row of the sheet.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum SheetRow {
    Slot(SlotId),
    /// Split screen: opens the map. Only a stream started from the console has it.
    Split,
    /// Stops the file send that is running. Only there while one runs.
    StopSend,
    Resolution,
    Refresh,
    ScrollInvert,
}

impl SheetRow {
    /// What finds the row again where others come or go over it.
    fn id(&self) -> String {
        match self {
            SheetRow::Slot(slot) => slot.id(),
            SheetRow::Split => "split".into(),
            SheetRow::StopSend => "stop_send".into(),
            SheetRow::Resolution => "resolution".into(),
            SheetRow::Refresh => "refresh".into(),
            SheetRow::ScrollInvert => "scroll_invert".into(),
        }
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

/// How far the ring is open.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Stage {
    Shut,
    /// Fingers twist it open, and have it this far, over 0 and up to 1.
    Turning(f32),
    Open,
}

pub(super) enum Msg {
    /// A twist, or a shortcut for the ring.
    Input(RingInput),
    /// A controller's verb on the discs. The sheet's list takes its own, and leaves it Back.
    Menu(MenuEvent),
    /// The keyboard's step through every disc, the centre included.
    Next,
    /// A press on a disc, or beside all of them.
    Press(Option<usize>),
    /// OK on a row of the sheet.
    Pick(SheetRow),
    /// A step to the left (−1) or the right (1) on a row of the sheet.
    Adjust(SheetRow, i32),
    /// It is this time now.
    Time(Instant),
}

pub(super) struct State {
    pub(super) stage: Stage,
    pub(super) clockwise: bool,
    /// Where it was opened, px.
    pub(super) centre: (f32, f32),
    /// The sheet is over the discs. While the ring closes this stays as it was, so the discs do not
    /// come back only to go.
    pub(super) sheet: bool,
    /// The slot whose next press acts.
    pub(super) armed: Option<String>,
    pub(super) hint: Option<String>,
    /// The toggle whose state `hint` names: [`Self::hear`] says it anew from the new facts.
    toggled: Option<SlotId>,
    /// The disc under the highlight.
    pub(super) highlight: Option<usize>,
    /// The stick is past its deadzone and has the highlight: four-way moves count for nothing until
    /// it lets go.
    pub(super) stick: bool,
    pub(super) slots: Slots,
    /// The stream plays on a side of the console's screen: the sheet offers Split screen.
    pub(super) split: bool,
    /// When the ring closes by itself, and when `armed` and `hint` go. `None` until the first
    /// [`Msg::Time`] after what they count from.
    closes: Option<Instant>,
    forgets: Option<Instant>,
    /// Split screen was picked.
    pub(super) map: bool,
    pub(super) pending: VecDeque<RingCommand>,
    pub(super) cmds: Vec<ConsoleCmd>,
}

impl State {
    pub(super) fn new() -> State {
        State {
            stage: Stage::Shut,
            clockwise: true,
            centre: (0.0, 0.0),
            sheet: false,
            armed: None,
            hint: None,
            toggled: None,
            highlight: None,
            stick: false,
            slots: Slots::new(),
            split: false,
            closes: None,
            forgets: None,
            map: false,
            pending: VecDeque::new(),
            cmds: Vec::new(),
        }
    }

    /// Any input but the time sets the idle clock back.
    pub(super) fn step(&mut self, msg: Msg) -> Option<MenuPulse> {
        if !matches!(msg, Msg::Time(_)) {
            self.closes = None;
        }
        match msg {
            Msg::Input(input) => self.input(input),
            Msg::Menu(ev) => return self.verb(ev),
            Msg::Next => self.highlight = Some((self.highlight.unwrap_or(CENTRE) + 1) % 7),
            Msg::Press(Some(CENTRE)) => self.sheet = true,
            Msg::Press(Some(k)) => {
                if let Some(slot) = self.slots.cfg.ring[k].clone() {
                    self.fire(&slot);
                }
            }
            Msg::Press(None) => self.close(),
            Msg::Pick(row) => {
                match &row {
                    SheetRow::Slot(slot) => self.fire(slot),
                    SheetRow::Split => {
                        self.close();
                        self.map = true;
                    }
                    SheetRow::StopSend => {
                        self.close();
                        self.pending.push_back(RingCommand::StopSend);
                    }
                    _ => self.adjust(&row, 1),
                }
                return Some(MenuPulse::Confirm);
            }
            Msg::Adjust(row, dir) => self.adjust(&row, dir),
            Msg::Time(now) => self.tick(now),
        }
        None
    }

    pub(super) fn open(&self) -> bool {
        self.stage != Stage::Shut
    }

    /// Takes what the stream says of itself.
    pub(super) fn hear(&mut self, facts: &RingFacts) {
        let news = self.slots.set(facts);
        if let Some(slot) = self.toggled.clone().filter(|_| news && self.hint.is_some()) {
            self.hint = Some(self.toggle_hint(&slot));
        }
    }

    fn input(&mut self, input: RingInput) {
        let open = self.stage == Stage::Open;
        if !self.open() {
            self.sheet = false;
        }
        match input {
            RingInput::Turn {
                progress,
                clockwise,
                x,
                y,
            } if !open => {
                self.stage = match progress > 0.0 {
                    true => Stage::Turning(progress),
                    false => Stage::Shut,
                };
                (self.clockwise, self.centre) = (clockwise, (x, y));
            }
            RingInput::Turn { .. } => {}
            RingInput::Commit => self.commit(),
            RingInput::Toggle { x, y } if !open => {
                self.centre = (x, y);
                self.commit();
            }
            RingInput::Cancel | RingInput::Toggle { .. } => self.close(),
        }
    }

    /// The centre is where Confirm goes with nothing picked, so it has the highlight from the start: a
    /// player's first Enter opens the sheet.
    fn commit(&mut self) {
        self.stage = Stage::Open;
        self.highlight = Some(CENTRE);
    }

    fn close(&mut self) {
        self.stage = Stage::Shut;
        self.armed = None;
        self.hint = None;
        self.highlight = None;
        self.stick = false;
    }

    fn say(&mut self, text: String) {
        self.hint = Some(text);
        self.toggled = None;
        self.forgets = None;
    }

    fn toggle_hint(&self, slot: &SlotId) -> String {
        let s = self.slots.spec(slot);
        format!("{}: {}", s.label, s.state)
    }

    /// Closes an idle ring after [`IDLE_CLOSE`], unless its sheet is up, and takes back an armed slot
    /// and a hint after [`HINT_LIFE`].
    fn tick(&mut self, now: Instant) {
        let closes = *self.closes.get_or_insert(now + IDLE_CLOSE);
        let forgets = *self.forgets.get_or_insert(now + HINT_LIFE);
        if self.stage == Stage::Open && !self.sheet && now > closes {
            self.close();
        }
        if now > forgets {
            self.armed = None;
            self.hint = None;
        }
    }

    /// Dim: say why. Destructive: arm, fire on the second press. A toggle stays open so its
    /// new state shows; any other command closes, since it changes what sits under the ring.
    pub(super) fn fire(&mut self, slot: &SlotId) {
        let s = self.slots.spec(slot);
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
                let Some((app_id, title)) = self.slots.facts().streamed_game.clone() else {
                    return;
                };
                self.close();
                self.pending
                    .push_back(RingCommand::EndGame { app_id, title });
            }
            SlotId::Host(id) => {
                let f = self.slots.facts();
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
                if let Some(sc) = self.slots.cfg.shortcut(id) {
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

    /// Pad while open: Right/Left step the ring, Up is 12 o'clock, Down is 6, Y is
    /// centre. A fires (centre opens the sheet); B closes, the sheet first.
    fn verb(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        if self.sheet {
            let back = ev == MenuEvent::Back;
            self.sheet = !back;
            return back.then_some(MenuPulse::Back);
        }
        let h = self.highlight.unwrap_or(CENTRE);
        let to = match ev {
            // Stick angle is the slot; neutral is the centre.
            MenuEvent::Sector(sector) => {
                self.stick = sector.is_some();
                let next = sector.map_or(CENTRE, |k| usize::from(k) % 6);
                if self.highlight == Some(next) {
                    return None;
                }
                next
            }
            MenuEvent::Move(_) if self.stick => return None,
            MenuEvent::Move(MenuDir::Right) if h == CENTRE => 0,
            MenuEvent::Move(MenuDir::Right) => (h + 1) % 6,
            MenuEvent::Move(MenuDir::Left) if h == CENTRE => 5,
            MenuEvent::Move(MenuDir::Left) => (h + 5) % 6,
            // Up is 12 o'clock, down is 6, and once there on into the centre, which is
            // inside the ring.
            MenuEvent::Move(MenuDir::Up) if h == 0 => CENTRE,
            MenuEvent::Move(MenuDir::Up) => 0,
            MenuEvent::Move(MenuDir::Down) if h == 3 => CENTRE,
            MenuEvent::Move(MenuDir::Down) => 3,
            MenuEvent::Secondary => CENTRE,
            MenuEvent::Confirm => {
                if h == CENTRE {
                    self.sheet = true;
                    return Some(MenuPulse::Open);
                } else if let Some(slot) = self.slots.cfg.ring[h].clone() {
                    self.fire(&slot);
                } else {
                    return Some(MenuPulse::Boundary);
                }
                return Some(MenuPulse::Confirm);
            }
            MenuEvent::Back => {
                self.close();
                return Some(MenuPulse::Back);
            }
            _ => return None,
        };
        self.highlight = Some(to);
        Some(MenuPulse::Move)
    }

    /// What stands under the ring: the hint, or what the highlighted disc is.
    pub(super) fn label(&self) -> Option<String> {
        let of = |k: usize| match self.slots.cfg.ring.get(k) {
            None => c::ring_more().into(),
            Some(None) => c::ring_slot_empty().into(),
            Some(Some(slot)) => self.slots.spec(slot).label,
        };
        self.hint.clone().or_else(|| self.highlight.map(of))
    }

    pub(super) fn sheet_rows(&self) -> Vec<SheetRow> {
        let facts = self.slots.facts();
        let mut rows = vec![SheetRow::Slot(SlotId::EndStream)];
        if facts.streamed_game.is_some() {
            rows.push(SheetRow::Slot(SlotId::EndGame));
        }
        if self.split {
            rows.push(SheetRow::Split);
        }
        if facts.sending {
            rows.push(SheetRow::StopSend);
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
        if facts.pointer_capture {
            rows.push(SheetRow::Slot(SlotId::ReleaseInput));
            rows.push(SheetRow::Slot(SlotId::MouseMode));
        }
        if facts.windowed {
            rows.push(SheetRow::Slot(SlotId::Fullscreen));
            rows.push(SheetRow::Slot(SlotId::Minimize));
        }
        rows.extend(
            self.slots
                .actions()
                .into_iter()
                .filter(ActionInfo::offerable)
                .map(|a| SheetRow::Slot(SlotId::Host(a.id))),
        );
        rows.extend(
            self.slots
                .cfg
                .shortcuts
                .iter()
                .map(|s| SheetRow::Slot(SlotId::Shortcut(s.id.clone()))),
        );
        rows
    }

    fn res_label(&self) -> String {
        let facts = self.slots.facts();
        let (w, h, _) = facts.mode;
        let (nw, nh, _) = facts.native_mode;
        if (w, h) == (nw, nh) {
            c::ring_sheet_native(w, h)
        } else {
            RES_PRESETS
                .iter()
                .find(|p| (p.1, p.2) == (w, h))
                .map_or_else(|| format!("{w}×{h}"), |p| p.0.into())
        }
    }

    pub(super) fn sheet_row_spec(&self, row: &SheetRow) -> RowSpec {
        let facts = self.slots.facts();
        let (label, value, enabled) = match row {
            SheetRow::Split => (con::console_map_title().into(), String::new(), true),
            SheetRow::StopSend => (c::files_stop().into(), String::new(), true),
            SheetRow::Resolution => (c::ring_sheet_resolution().into(), self.res_label(), true),
            SheetRow::Refresh => {
                let hz = pf_l10n::common::common_hz(facts.mode.2);
                (c::ring_sheet_refresh().into(), hz, true)
            }
            SheetRow::ScrollInvert => {
                let value = if !facts.pointer_granted {
                    c::ring_pointer_not_allowed()
                } else if facts.invert_scroll {
                    c::ring_scroll_invert_on()
                } else {
                    c::ring_scroll_invert_off()
                };
                let label = c::ring_sheet_invert_scroll();
                (label.into(), value.into(), facts.pointer_granted)
            }
            SheetRow::Slot(slot) => {
                let s = self.slots.spec(slot);
                let value = if !s.enabled {
                    s.reason
                } else if self.armed.as_deref() == Some(&s.id) {
                    c::ring_press_again().into()
                } else {
                    s.state
                };
                (s.label, value, s.enabled)
            }
        };
        RowSpec {
            id: Some(row.id()),
            enabled,
            ..RowSpec::field(label, value, "")
        }
    }

    /// Cycle resolution/refresh presets; native is first.
    pub(super) fn adjust(&mut self, row: &SheetRow, dir: i32) {
        let facts = self.slots.facts();
        let (w, h, hz) = facts.mode;
        let (nw, nh, nhz) = facts.native_mode;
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
                if facts.pointer_granted {
                    self.pending.push_back(RingCommand::ToggleScrollInvert);
                }
            }
            SheetRow::Slot(_) | SheetRow::Split | SheetRow::StopSend => {}
        }
    }
}
