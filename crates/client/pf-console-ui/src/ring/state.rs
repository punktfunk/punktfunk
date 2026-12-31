//! What the ring over a stream is doing, and what each input makes of it.
//!
//! [`State::step`] takes one [`Msg`] at a time. What the ring asks of its host gathers in the state
//! until the host takes it. Time is a message as well, so the ring closes and forgets by the clock of
//! the frames it is drawn in.

use super::spec::Slots;
use crate::icons::{self, Icon};
use crate::model::ConsoleCmd;
use crate::screens::settings::rows::bitrate_label;
use crate::view::kit::TileSpec;
use pf_client_core::host_actions::ActionInfo;
use pf_client_core::lucide;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use pf_client_core::overlay_actions::SlotId;
use pf_client_core::ring::{RingCommand, RingFacts, RingInput};
use pf_l10n::client as c;
use pf_l10n::common::common_hz;
use pf_l10n::console as con;
use punktfunk_core::input::PadMouseMode;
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

/// A tab of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tab {
    Stream,
    View,
    Input,
    Controller,
    Host,
    Keys,
}

impl Tab {
    /// In the order they stand in.
    pub(super) const ALL: [Tab; 6] = [
        Tab::Stream,
        Tab::View,
        Tab::Input,
        Tab::Controller,
        Tab::Host,
        Tab::Keys,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Tab::Stream => c::ring_group_session(),
            Tab::View => c::ring_group_view(),
            Tab::Input => c::ring_group_input(),
            Tab::Controller => c::controls_group_pad(),
            Tab::Host => c::ring_group_host(),
            Tab::Keys => c::ring_group_shortcuts(),
        }
    }
}

/// What a tile of the menu is for.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Item {
    Slot(SlotId),
    /// Split screen: opens the map. Only a stream started from the console has it.
    Split,
    /// Stops the file send that is running. Only there while one runs.
    StopSend,
    /// Both open their choices beside them.
    Resolution,
    Refresh,
    ScrollInvert,
}

impl Item {
    /// What finds the tile again where others come or go before it.
    pub(super) fn id(&self) -> String {
        match self {
            Item::Slot(slot) => slot.id(),
            Item::Split => "split".into(),
            Item::StopSend => "stop_send".into(),
            Item::Resolution => "resolution".into(),
            Item::Refresh => "refresh".into(),
            Item::ScrollInvert => "scroll_invert".into(),
        }
    }
}

/// A size and a rate of the stream: across, down, and pictures a second.
pub(super) type Mode = (u32, u32, u32);

/// One of the choices of an open tile.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Choice {
    pub(super) label: String,
    pub(super) mode: Mode,
    /// It is what the stream has now.
    pub(super) on: bool,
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
    /// A controller's verb on the discs. The menu's tiles take their own, and leave it Back.
    Menu(MenuEvent),
    /// The keyboard's step through every disc, the centre included.
    Next,
    /// A press on a disc, or beside all of them.
    Press(Option<usize>),
    /// OK on a tile of the menu.
    Pick(Item),
    /// OK on one of the choices of the tile that is open.
    Choose(Mode),
    /// A shoulder button: so many tabs on.
    Turn(isize),
    /// This tab, from the strip.
    Show(Tab),
    /// OK on the current tab: on to its tiles.
    Tiles,
    /// It is this time now.
    Time(Instant),
}

pub(super) struct State {
    pub(super) stage: Stage,
    pub(super) clockwise: bool,
    /// Where it was opened, px.
    pub(super) centre: (f32, f32),
    /// The menu is over the discs. While the ring closes this stays as it was, so the discs do not
    /// come back only to go.
    pub(super) sheet: bool,
    /// The menu's tab. [`Self::tab`] is the one that shows: this one may have nothing in it.
    on: Tab,
    /// The tile whose choices are open beside it.
    pub(super) opened: Option<Item>,
    /// The tile whose choice went to the host, the mode asked, and the host's refusals then.
    asked: Option<(Item, Mode, u32)>,
    /// The tile whose choice the host turned down. It says so until the next press.
    refused: Option<Item>,
    /// Focus goes to the tile with this id, once the menu shows it.
    pub(super) lands: Option<String>,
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
    /// The stream plays on a side of the console's screen: the menu offers Split screen.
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
            on: Tab::Stream,
            opened: None,
            asked: None,
            refused: None,
            lands: None,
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
            Msg::Press(Some(CENTRE)) => self.open_menu(),
            Msg::Press(Some(k)) => {
                if let Some(slot) = self.slots.cfg.ring[k].clone() {
                    self.fire(&slot);
                }
            }
            Msg::Press(None) => self.close(),
            Msg::Pick(item) => {
                self.refused = None;
                return self.pick(item);
            }
            Msg::Choose(mode) => {
                let item = self.opened.take();
                let (width, height, refresh_hz) = mode;
                let facts = self.slots.facts();
                // The host builds its picture anew for each request.
                if mode != facts.mode {
                    self.asked = item.map(|item| (item, mode, facts.mode_refusals));
                    self.pending.push_back(RingCommand::RequestMode {
                        width,
                        height,
                        refresh_hz,
                    });
                }
                return Some(MenuPulse::Confirm);
            }
            Msg::Turn(by) => {
                if !self.sheet || self.opened.is_some() {
                    return None;
                }
                let tabs = self.tabs();
                let at = tabs.iter().position(|(tab, _)| *tab == self.tab());
                let n = tabs.len() as isize;
                let to = (at.unwrap_or(0) as isize + by).rem_euclid(n);
                let pulse = self.step(Msg::Show(tabs[to as usize].0));
                self.land();
                return pulse;
            }
            Msg::Show(tab) => {
                self.on = tab;
                self.armed = None;
                return Some(MenuPulse::Tab);
            }
            Msg::Tiles => self.land(),
            Msg::Time(now) => self.tick(now),
        }
        None
    }

    pub(super) fn open(&self) -> bool {
        self.stage != Stage::Shut
    }

    /// Takes what the stream says of itself. A mode the host turned down shows on its tile.
    pub(super) fn hear(&mut self, facts: &RingFacts) {
        let news = self.slots.set(facts);
        if let Some((item, mode, before)) = self.asked.take() {
            if facts.mode_refusals != before {
                self.refused = Some(item);
            } else if facts.mode != mode {
                self.asked = Some((item, mode, before));
            }
        }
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

    /// The menu, on its first tile.
    fn open_menu(&mut self) {
        (self.sheet, self.on, self.opened) = (true, Tab::Stream, None);
        self.land();
    }

    /// Sends focus to the first tile of the tab that takes it, and to the tab where none does.
    fn land(&mut self) {
        let items = self.items();
        let first = items.iter().find(|item| self.enabled(item));
        self.lands = Some(first.map_or_else(|| super::view::TABS.into(), Item::id));
    }

    fn close(&mut self) {
        self.stage = Stage::Shut;
        self.opened = None;
        self.refused = None;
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

    /// Closes an idle ring after [`IDLE_CLOSE`], unless its menu is up, and takes back an armed slot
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
    /// centre. A fires (centre opens the menu); B closes: a tile's choices, then the menu, then the
    /// ring.
    fn verb(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        if self.sheet {
            let back = ev == MenuEvent::Back;
            if back && self.opened.take().is_none() {
                self.sheet = false;
            }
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
                    self.open_menu();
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

    /// Every tab with something in it, and its tiles. The host's own actions and the key
    /// combinations differ from stream to stream: with none of them their tab is not there.
    pub(super) fn tabs(&self) -> Vec<(Tab, Vec<Item>)> {
        let all = Tab::ALL.map(|tab| (tab, self.items_of(tab)));
        all.into_iter()
            .filter(|(_, items)| !items.is_empty())
            .collect()
    }

    /// The tab that shows.
    pub(super) fn tab(&self) -> Tab {
        match self.items_of(self.on).is_empty() {
            true => Tab::Stream,
            false => self.on,
        }
    }

    /// The tiles that show.
    pub(super) fn items(&self) -> Vec<Item> {
        self.items_of(self.tab())
    }

    fn items_of(&self, tab: Tab) -> Vec<Item> {
        let facts = self.slots.facts();
        let slots = |all: &[SlotId]| all.iter().cloned().map(Item::Slot).collect();
        match tab {
            Tab::Stream => {
                let game = facts.streamed_game.is_some();
                let items = [
                    Some(Item::Slot(SlotId::EndStream)),
                    game.then_some(Item::Slot(SlotId::EndGame)),
                    Some(Item::Slot(SlotId::DisconnectLinger)),
                    self.split.then_some(Item::Split),
                    Some(Item::Slot(SlotId::Mic)),
                    Some(Item::Slot(SlotId::StreamMute)),
                    facts.sending.then_some(Item::StopSend),
                ];
                items.into_iter().flatten().collect()
            }
            Tab::View => {
                let mut items = vec![Item::Resolution, Item::Refresh, Item::Slot(SlotId::Stats)];
                if facts.windowed {
                    items.push(Item::Slot(SlotId::Fullscreen));
                    items.push(Item::Slot(SlotId::Minimize));
                }
                items
            }
            Tab::Input => {
                let mut items = vec![
                    Item::Slot(SlotId::Keyboard),
                    Item::Slot(SlotId::TouchMode),
                    Item::ScrollInvert,
                ];
                if facts.pointer_capture {
                    items.push(Item::Slot(SlotId::MouseMode));
                    items.push(Item::Slot(SlotId::ReleaseInput));
                }
                items
            }
            Tab::Controller => slots(&[
                SlotId::Guide,
                SlotId::Qam,
                SlotId::PadMouse,
                SlotId::PadType,
            ]),
            Tab::Host => {
                let offered = self.slots.actions().into_iter();
                let offered = offered.filter(ActionInfo::offerable);
                offered.map(|a| Item::Slot(SlotId::Host(a.id))).collect()
            }
            Tab::Keys => {
                let own = self.slots.cfg.shortcuts.iter();
                own.map(|s| Item::Slot(SlotId::Shortcut(s.id.clone())))
                    .collect()
            }
        }
    }

    fn enabled(&self, item: &Item) -> bool {
        match item {
            Item::Slot(slot) => self.slots.spec(slot).enabled,
            Item::ScrollInvert => self.slots.facts().pointer_granted,
            Item::Split | Item::StopSend | Item::Resolution | Item::Refresh => true,
        }
    }

    /// How `item` looks. One that cannot be used says why in place of its value.
    pub(super) fn tile(&self, item: &Item) -> TileSpec {
        let facts = self.slots.facts();
        let known = facts.mode.0 > 0;
        let tile = match item {
            Item::Split => TileSpec::new(icons::SPLIT, con::console_map_title()),
            Item::StopSend => TileSpec::new(Icon(lucide::X), c::files_stop()),
            Item::Resolution => TileSpec {
                value: known.then(|| self.size_name(facts.mode)),
                ..TileSpec::new(Icon(lucide::MONITOR), c::ring_sheet_resolution())
            },
            Item::Refresh => TileSpec {
                value: known.then(|| common_hz(facts.mode.2)),
                ..TileSpec::new(Icon(lucide::REFRESH_CW), c::ring_sheet_refresh())
            },
            Item::ScrollInvert => {
                let value = match (facts.pointer_granted, facts.invert_scroll) {
                    (false, _) => con::console_ring_not_allowed(),
                    (true, true) => c::ring_scroll_invert_on(),
                    (true, false) => c::ring_scroll_invert_off(),
                };
                TileSpec {
                    value: Some(value.into()),
                    on: facts.pointer_granted && facts.invert_scroll,
                    ..TileSpec::new(Icon(lucide::ARROW_UP_DOWN), c::ring_sheet_invert_scroll())
                }
            }
            Item::Slot(slot) => self.slot_tile(slot),
        };
        let refused = self.refused.as_ref() == Some(item);
        TileSpec {
            id: Some(item.id()),
            off: !self.enabled(item),
            opened: self.opened.as_ref() == Some(item),
            value: match refused {
                true => Some(c::ring_mode_refused().into()),
                false => tile.value.clone(),
            },
            ..tile
        }
    }

    fn slot_tile(&self, slot: &SlotId) -> TileSpec {
        let (s, facts) = (self.slots.spec(slot), self.slots.facts());
        let icon = super::view::tile_icon(slot, &s);
        let on = s.enabled
            && match slot {
                SlotId::Mic => !facts.mic_muted,
                SlotId::StreamMute => facts.audio_mute != 0,
                SlotId::PadMouse => facts.pad_mouse != PadMouseMode::Off,
                _ => false,
            };
        // A key combination that has a name says its keys under it.
        let keys = matches!(slot, SlotId::Shortcut(_)) && s.short != s.label;
        let value = if !s.enabled {
            // A tile has two short lines for why, where the ring has room for a sentence.
            match slot {
                SlotId::Mic => con::console_ring_off_for_stream().into(),
                SlotId::PadMouse if !facts.pointer_granted => {
                    con::console_ring_not_allowed().into()
                }
                SlotId::Shortcut(_) => con::console_ring_key_not_sent().into(),
                _ => s.reason,
            }
        } else if self.armed.as_deref() == Some(&s.id) {
            c::ring_press_again().into()
        } else if keys {
            s.short
        } else {
            s.state
        };
        TileSpec {
            value: Some(value).filter(|v| !v.is_empty()),
            on,
            ending: s.armed,
            ..TileSpec::new(icon, s.label)
        }
    }

    /// Resolution and Refresh rate open what they can be. A tile that has only a few values steps to
    /// its next one where it stands.
    fn pick(&mut self, item: Item) -> Option<MenuPulse> {
        match item {
            Item::Slot(slot) => self.fire(&slot),
            Item::Split => {
                self.close();
                self.map = true;
            }
            Item::StopSend => {
                self.close();
                self.pending.push_back(RingCommand::StopSend);
            }
            Item::ScrollInvert => {
                if self.slots.facts().pointer_granted {
                    self.pending.push_back(RingCommand::ToggleScrollInvert);
                }
            }
            Item::Resolution | Item::Refresh => {
                self.armed = None;
                self.opened = Some(item);
                return Some(MenuPulse::Open);
            }
        }
        Some(MenuPulse::Confirm)
    }

    /// What the open tile can be set to, the screen's own first and none of them twice.
    pub(super) fn choices(&self) -> Vec<Choice> {
        let facts = self.slots.facts();
        let (now, own) = (facts.mode, facts.native_mode);
        let modes: Vec<Mode> = match self.opened {
            Some(Item::Resolution) => {
                let presets = RES_PRESETS.iter().map(|p| (p.1, p.2));
                let presets = presets.filter(|p| *p != (own.0, own.1));
                let all = std::iter::once((own.0, own.1)).chain(presets);
                all.map(|(w, h)| (w, h, now.2)).collect()
            }
            Some(Item::Refresh) => {
                let presets = HZ_PRESETS.into_iter().filter(|hz| *hz != own.2);
                let all = std::iter::once(own.2).chain(presets);
                all.map(|hz| (now.0, now.1, hz)).collect()
            }
            _ => Vec::new(),
        };
        let rates = self.opened == Some(Item::Refresh);
        let choice = |mode: Mode| Choice {
            label: match rates {
                true => common_hz(mode.2),
                false => self.size_name(mode),
            },
            mode,
            on: mode == now,
        };
        modes.into_iter().map(choice).collect()
    }

    fn size_name(&self, (w, h, _): Mode) -> String {
        let (nw, nh, _) = self.slots.facts().native_mode;
        if (w, h) == (nw, nh) {
            return c::ring_sheet_native(w, h);
        }
        preset(w, h).map_or_else(|| format!("{w}×{h}"), str::to_owned)
    }

    /// What the menu says of the stream beside what plays, as far as it is known: its size, rate
    /// and HDR, then what it takes of the network and how late it is.
    pub(super) fn picture(&self) -> Vec<String> {
        let (mode, now) = (self.slots.facts().mode, self.slots.facts().measured);
        let mut all = match mode {
            (0, ..) | (_, 0, _) => Vec::new(),
            (3840, 2160, hz) => vec!["4K".to_owned(), common_hz(hz)],
            (w, h, hz) => {
                let size = preset(w, h).map_or_else(|| format!("{w}×{h}"), str::to_owned);
                vec![size, common_hz(hz)]
            }
        };
        all.extend(now.hdr.then(|| "HDR".to_owned()));
        // A whole number from 10 Mbit/s on, which stands still for longer. Neither rounds to zero.
        all.extend(now.bitrate_kbps.map(|kbps| match kbps {
            10_000.. => bitrate_label((kbps + 500) / 1000 * 1000),
            _ => bitrate_label(kbps.max(100)),
        }));
        let ms = |us: u32| format!("{} ms", ((us + 500) / 1000).max(1));
        all.extend(now.latency_us.map(ms));
        all
    }
}

/// What a size is called for short.
fn preset(w: u32, h: u32) -> Option<&'static str> {
    let own = RES_PRESETS.iter().find(|p| (p.1, p.2) == (w, h));
    own.map(|p| p.0)
}
