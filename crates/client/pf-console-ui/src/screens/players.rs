//! Controllers, the third tab: a column per controller in player-number order, each drawn as itself
//! with its number's tag and with what can be done with it at its foot ([`actions`]), then the column
//! that adds one ([`super::add_controller`]). That one also names the keyboards and mice the host sees,
//! and has the "Not showing?" row where access keeps a controller away ([`Missing`]).
//!
//! A controller stands live, acting (the last one pressed: it glows in its number's colour), resting
//! (no number until a press), held (its number waits for it during a game) or under Steam's order
//! ([`Face`]). A platform whose host keeps no numbers numbers its controllers in list order
//! ([`number_in_list_order`]). [`Watch`] raises the notices a joining controller and a low battery
//! give.
//!
//! [`PlayersScreen`] is what the page does, and [`view`] is what it looks like. Which columns there are
//! is read from the pad list and from what the host reports ([`Ctx::console`]). Design:
//! `controllers-and-players.md` §3.1.

use crate::glyphs::{Hint, HintKey};
use crate::model::{BluetoothView, BtAdapter, ConsoleCmd, OtherDevice};
use crate::platform::Platform;
use crate::screens::add_controller::{self as add, AddHead, Adding, Mode};
use crate::screens::map::SideFacts;
use crate::screens::{Ctx, Focus, Outbox, Pairs, Screen, ScreenState};
use crate::view::Hosted;
use pf_client_core::menu_nav::{pad_name, MenuDir, MenuPulse, PadInfo, PadLink};
use punktfunk_core::config::GamepadPref;

mod actions;
mod view;
use actions::step_volume;
pub(crate) use actions::{rows_for, Row};

/// The battery share at or under which a controller's line, the chip's tag and one notice call it low.
pub(crate) const LOW_BATTERY: u8 = 20;

/// Host-only pad work: a permission dialog, a real device handle or the player rules. None of
/// them exists on this side of the bridge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PadAction {
    /// Diagnostic: is the focused pad's motor wired.
    Rumble,
    /// Rumbles the controller and flashes its light.
    Identify,
    /// Takes the controller out of the remembered order, and drops its Bluetooth pairing where
    /// the console pairs ([`crate::screens::Pairs::Here`]).
    Forget,
    /// Change order: start it, finish it with the order as pressed, or keep the old order. It
    /// acts on every controller.
    OrderStart,
    OrderDone,
    OrderBack,
    /// Disconnects a Bluetooth controller; a press on it connects it again.
    TurnOff,
    /// The column that adds one is open: search for controllers in pairing mode. Sent every 2 s.
    Scan,
    /// It is closed: end the search.
    ScanStop,
    /// Pair the found controller named by its token.
    Pair,
    /// Switch the Bluetooth adapter on.
    PowerOn,
    /// Open the system's Bluetooth settings, where the console does not pair.
    BluetoothSettings,
    /// Always shown: without `BLUETOOTH_CONNECT` a BLE SC2 is absent, not idle —
    /// detection cannot run, so hiding the row behind it would hide the grant.
    Sc2Bluetooth,
    Sc2Usb,
    DsUsb,
    /// Ungated by session: a stream that is not sending haptics must not hide
    /// the pad-audio test that rules the pad out.
    DsHaptics,
    /// Open this app's page in the Settings app, where Bluetooth access is allowed.
    AppSettings,
}

impl PadAction {
    /// The command for an action that names no controller, or names one by `pad`.
    pub(crate) fn command(self, pad: &str) -> ConsoleCmd {
        ConsoleCmd::PadAction {
            action: self.id().into(),
            pad_key: String::new(),
            pad: pad.into(),
            to: None,
        }
    }

    /// Stable id the host matches on (JNI inside [`ConsoleCmd::PadAction`]).
    pub(crate) fn id(self) -> &'static str {
        match self {
            PadAction::Rumble => "rumble",
            PadAction::Identify => "identify",
            PadAction::Forget => "forget",
            PadAction::OrderStart => "order_start",
            PadAction::OrderDone => "order_done",
            PadAction::OrderBack => "order_back",
            PadAction::TurnOff => "turn_off",
            PadAction::Scan => "scan",
            PadAction::ScanStop => "scan_stop",
            PadAction::Pair => "pair",
            PadAction::PowerOn => "power_on",
            PadAction::BluetoothSettings => "bluetooth_settings",
            PadAction::Sc2Bluetooth => "sc2_bluetooth",
            PadAction::Sc2Usb => "sc2_usb",
            PadAction::DsUsb => "ds_usb",
            PadAction::DsHaptics => "ds_haptics",
            PadAction::AppSettings => "app_settings",
        }
    }
}

/// What the "Not showing?" row is about on this device.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Missing {
    /// Android's grants and tests: OK opens their list ([`super::grants`]).
    Grants,
    /// This app may not use Bluetooth, the one way an iPhone, an iPad, an Apple TV or a Vision
    /// Pro finds a Steam Controller. OK opens the Settings app on iPhone and iPad; elsewhere the
    /// words over the row alone name it.
    Bluetooth,
}

/// The "Not showing?" row's subject, or `None` for no row. A Mac has none: its system lists a Steam
/// Controller whatever this app may use.
pub(super) fn missing(ctx: &Ctx) -> Option<Missing> {
    if ctx.device.platform.facts().pad_grants {
        return Some(Missing::Grants);
    }
    (ctx.bluetooth_off && !ctx.device.is_mac()).then_some(Missing::Bluetooth)
}

/// A row's label or verb.
pub(crate) type Text = fn() -> &'static str;

/// Grant/test rows, Android's alone: the desktop has no USB capture and no grants.
pub(crate) const PASSTHROUGH: [(PadAction, Text, Text); 4] = {
    use pf_l10n::{client as m, console as c};
    [
        (
            PadAction::Sc2Bluetooth,
            m::pad_sc2_bluetooth,
            c::console_pad_grant,
        ),
        (
            PadAction::Sc2Usb,
            c::console_pad_sc2_usb,
            c::console_pad_grant,
        ),
        (
            PadAction::DsUsb,
            c::console_pad_ds_usb,
            c::console_pad_grant,
        ),
        (
            PadAction::DsHaptics,
            c::console_pad_ds_haptics,
            c::console_pad_test,
        ),
    ]
};

/// What focus can stand on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Target {
    /// A row of the controller at this place in the pad list, or the name of one with no row.
    Pad(usize, Option<Row>),
    /// "Add a controller": it pairs, or says where pairing is done.
    Add,
    /// A controller the search found, by its place in [`BluetoothView::found`].
    Found(usize),
    /// "Not showing?".
    Missing(Missing),
}

/// The hosts that send a pad's readings for the input test.
pub(super) fn can_test(platform: Platform) -> bool {
    platform.facts().pad_test
}

/// The sides of a split screen in the page's order: this console's first, then the others as
/// the screen lays them out. Empty while the screen is not split.
fn sides<'a>(ctx: &Ctx<'a>) -> Vec<&'a SideFacts> {
    let Some(split) = ctx.split.filter(|s| s.split()) else {
        return Vec::new();
    };
    let this = split.sides.iter().filter(|f| f.side == split.this);
    this.chain(split.sides.iter().filter(|f| f.side != split.this))
        .collect()
}

/// Another side of the split window plays a stream.
fn others_play(ctx: &Ctx) -> bool {
    (ctx.split).is_some_and(|s| (s.sides.iter()).any(|f| f.side != s.this && f.plays.is_some()))
}

/// A controller's group on a split screen: its side's place in [`sides`], or past them for a
/// controller with no side yet. `None` while the screen is not split.
fn group(ctx: &Ctx, p: &PadInfo) -> Option<usize> {
    let sides = sides(ctx);
    if sides.is_empty() {
        return None;
    }
    let handle = p.id.parse::<u32>().ok();
    let on = |f: &&SideFacts| handle.is_some_and(|h| f.pads.contains(&h));
    Some(sides.iter().position(on).unwrap_or(sides.len()))
}

/// The controllers in column order, as places in the pad list: by side on a split screen, then by
/// number, and those with no number after them in list order.
fn in_order(ctx: &Ctx) -> Vec<usize> {
    let mut order: Vec<usize> = (0..ctx.pads.len()).collect();
    order.sort_by_key(|&i| {
        let p = &ctx.pads[i];
        (group(ctx, p), p.number.unwrap_or(u8::MAX))
    });
    order
}

/// Controllers in use: those with a number that are not held.
fn in_use(pads: &[PadInfo]) -> usize {
    (pads.iter())
        .filter(|p| p.number.is_some() && p.held.is_none())
        .count()
}

/// What "Add a controller" and "Not showing?" are called in the tree.
const ADD: &str = "add";
const MISSING: &str = "missing";

/// What a row of the controller `ident` is called in the tree. It has the controller's own name in it,
/// so that focus follows the controller through a reorder, and two of one model stay two.
fn row_id(ident: &str, row: Row) -> String {
    format!("{ident} {row:?}")
}

/// Only a host with a device handle can pulse a motor.
pub(super) fn can_rumble(pad: &PadInfo, platform: Platform) -> bool {
    pad.rumble && platform.facts().pad_rumble
}

#[derive(Default)]
pub(crate) struct PlayersScreen {
    /// What focus came to last, by its name in the tree.
    on: Option<String>,
    /// The column that adds one is open and the search runs, until the tab is left.
    adding: Option<Adding>,
    /// The controller ([`ident`]) whose Forget was pressed once and fires on the next press. Focus on
    /// anything else takes it back.
    armed: Option<String>,
}

pub(crate) enum Msg {
    /// Focus came to what has this name.
    On(String),
    /// OK on it.
    Pick(String),
    /// A click or a tap on a volume row.
    Tap(String),
    /// A step to the left (−1) or right (1) on a volume row.
    Step(String, i32),
    /// A direction that no row took.
    Go(MenuDir),
    /// To the first column, or to the last.
    Jump {
        last: bool,
    },
    CloseAdd,
    /// The host reports something else than it did. The adapter is in another state, and is or was
    /// `searching`. The search `found` its first controller, which has this name.
    Reported {
        searching: Option<bool>,
        found: Option<String>,
    },
}

/// The columns, each with what focus can stand on in it, from the top.
type Columns = Vec<Vec<(String, Target)>>;

/// The place in the column `to` beside the place `r` of the column `c`. Rows stand at the foot of their
/// columns, so it is as many over that. "Add a controller" stands in the middle, beside the first rows.
fn beside(all: &Columns, (c, r): (usize, usize), to: usize) -> (usize, usize) {
    let over = all[c].len() - r;
    match all[c][r].1 {
        Target::Add => (to, 0),
        _ => (to, all[to].len().saturating_sub(over)),
    }
}

/// Where the step `dir` leads from there, unless nothing is that way.
fn stepped(all: &Columns, at: (usize, usize), dir: MenuDir) -> Option<(usize, usize)> {
    let (c, r) = at;
    match dir {
        MenuDir::Up => Some((c, r.checked_sub(1)?)),
        MenuDir::Down => (r + 1 < all[c].len()).then_some((c, r + 1)),
        MenuDir::Left => Some(beside(all, at, c.checked_sub(1)?)),
        MenuDir::Right => (c + 1 < all.len()).then(|| beside(all, at, c + 1)),
    }
}

impl PlayersScreen {
    /// The tab is left: the column that adds one closes, and its search with it.
    pub(crate) fn close_add(&mut self) {
        self.adding = None;
    }

    /// What the host reports of its Bluetooth, with what the search found only while that is open.
    fn bluetooth(&self, ctx: &Ctx) -> BluetoothView {
        let mut all = ctx.console.bluetooth();
        if self.adding.is_none() {
            all.found.clear();
        }
        all
    }

    /// What the open column that adds one is doing; `None` while it is closed.
    fn mode(&self, adapter: BtAdapter, t: f64) -> Option<Mode> {
        self.adding.map(|a| a.mode(adapter, t))
    }

    /// The column that adds one is open and its search is worth renewing at the time `t`: the shell
    /// sends [`PadAction::Scan`] every 2 s while this holds, and [`PadAction::ScanStop`] when it stops.
    pub(crate) fn scan_wanted(&self, adapter: BtAdapter, t: f64) -> bool {
        self.mode(adapter, t).is_some_and(|m| m != Mode::Ended)
    }

    fn columns(&self, ctx: &Ctx) -> Columns {
        let of = |i: usize| {
            let ident = ident(ctx.pads, i);
            let rows = rows_for(&ctx.pads[i], ctx);
            if rows.is_empty() {
                return vec![(ident, Target::Pad(i, None))];
            }
            let named = |row| (row_id(&ident, row), Target::Pad(i, Some(row)));
            rows.into_iter().map(named).collect()
        };
        let mut all: Columns = in_order(ctx).into_iter().map(of).collect();
        let mut last = vec![(ADD.to_owned(), Target::Add)];
        let found = self.bluetooth(ctx).found.into_iter().enumerate();
        last.extend(found.map(|(i, f)| (f.id, Target::Found(i))));
        last.extend(missing(ctx).map(|m| (MISSING.to_owned(), Target::Missing(m))));
        all.push(last);
        all
    }

    /// Where focus is: the first place until it has come to one, and once that one is gone.
    fn at(&self, all: &Columns) -> (usize, usize) {
        let on = all.iter().enumerate().find_map(|(c, column)| {
            let r = column
                .iter()
                .position(|(id, _)| Some(id) == self.on.as_ref());
            r.map(|r| (c, r))
        });
        on.unwrap_or_default()
    }

    fn focused(&self, ctx: &Ctx) -> Target {
        let all = self.columns(ctx);
        let (c, r) = self.at(&all);
        all[c][r].1
    }

    fn target(&self, id: &str, ctx: &Ctx) -> Option<Target> {
        let mut all = self.columns(ctx).into_iter().flatten();
        all.find(|(own, _)| own == id).map(|(_, t)| t)
    }

    /// The volume row called `id` goes `by` steps on, as [`step_volume`] says.
    fn volume(&self, id: &str, by: i32, round: bool, ctx: &mut Ctx) -> Option<MenuPulse> {
        let Target::Pad(i, _) = self.target(id, ctx)? else {
            return None;
        };
        let pads = ctx.pads;
        Some(step_volume(&pads[i], by, round, ctx))
    }

    /// OK does nothing on `t`: a controller that nothing can be done with, a search that runs or can't,
    /// a found controller while one pairs, and "Not showing?" where no page of the system's opens.
    fn idle(&self, t: Target, ctx: &Ctx) -> bool {
        let bluetooth = ctx.console.bluetooth();
        match t {
            Target::Pad(_, row) => row.is_none(),
            Target::Found(_) => add::busy(bluetooth.pair.as_ref()),
            Target::Add => matches!(
                self.mode(bluetooth.adapter, ctx.t),
                Some(Mode::Searching | Mode::NoAdapter | Mode::Blocked)
            ),
            Target::Missing(Missing::Bluetooth) => ctx.device.screen.is_none(),
            Target::Missing(Missing::Grants) => false,
        }
    }

    /// OK on `t`. "Add a controller" opens its search, or says where to pair. A found controller pairs.
    /// "Not showing?" leads where [`Missing`] says. What is [`Self::idle`] thuds.
    fn activate(&mut self, t: Target, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if self.idle(t, ctx) {
            return Some(MenuPulse::Boundary);
        }
        match t {
            Target::Pad(_, None) => {}
            Target::Pad(i, Some(row)) => {
                let ident = ident(ctx.pads, i);
                return Some(self.choose(row, &ctx.pads[i], ident, ctx, fx));
            }
            Target::Found(i) => {
                let found = &ctx.console.bluetooth().found[i];
                fx.cmds.push(PadAction::Pair.command(&found.id));
            }
            Target::Add => return self.activate_add(ctx, fx),
            Target::Missing(Missing::Grants) => {
                fx.push(Screen::Grants(Hosted::of(super::grants::Grants::default())));
            }
            Target::Missing(Missing::Bluetooth) => {
                fx.cmds.push(PadAction::AppSettings.command(""));
            }
        }
        Some(MenuPulse::Confirm)
    }

    fn activate_add(&mut self, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let (pairs, adapter) = (ctx.device.pairs, ctx.console.bluetooth().adapter);
        let search = Some(Adding::open(adapter, ctx.t));
        match self.mode(adapter, ctx.t) {
            None if pairs == Pairs::Here => {
                self.adding = search;
                return Some(MenuPulse::Open);
            }
            None => {
                fx.toast = add::where_text(pairs, ctx.device.platform).map(Into::into);
                if pairs == Pairs::Elsewhere && ctx.device.platform.facts().pair_opens_settings {
                    fx.cmds.push(PadAction::BluetoothSettings.command(""));
                }
            }
            Some(Mode::TurnOn) => fx.cmds.push(PadAction::PowerOn.command("")),
            // The renewals after a capped search change nothing until it is stopped.
            Some(Mode::Ended) => {
                fx.cmds.push(PadAction::ScanStop.command(""));
                self.adding = search;
            }
            Some(Mode::Searching | Mode::NoAdapter | Mode::Blocked) => {}
        }
        Some(MenuPulse::Confirm)
    }

    fn add_head(&self, ctx: &Ctx) -> AddHead {
        let mode = self.mode(ctx.console.bluetooth().adapter, ctx.t);
        add::add_head(mode, ctx.device.pairs, others_play(ctx))
    }

    /// The small print of the column that adds one: a warning, then what keeps a controller from being
    /// seen, then the devices that are none. While a search runs only the last thing it says stands: the
    /// number that a found controller takes.
    fn notes(&self, ctx: &Ctx) -> Vec<String> {
        use pf_l10n::console as c;
        let mode = self.mode(ctx.console.bluetooth().adapter, ctx.t);
        if mode.is_some() {
            let next = || c::console_pad_add_next(add::next_number(ctx.pads));
            let next = (!self.bluetooth(ctx).found.is_empty()).then(next);
            return (add::add_foot(mode).map(Into::into).into_iter())
                .chain(next)
                .collect();
        }
        let away = match missing(ctx) {
            None => c::console_pad_none_detail().into(),
            Some(Missing::Grants) => format!(
                "{} {}",
                c::console_pad_grants_detail(),
                c::console_pad_grants_detail_open()
            ),
            Some(Missing::Bluetooth) => pf_l10n::client::pad_sc2_bluetooth_off().into(),
        };
        let others = ctx.console.other_devices();
        let others = (!others.is_empty()).then(|| others_line(&others));
        (self.add_head(ctx).warn.map(Into::into).into_iter())
            .chain([away])
            .chain(others)
            .collect()
    }
}

impl ScreenState for PlayersScreen {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::On(id) => {
                let stays = |of: &String| row_id(of, Row::Forget) == id;
                self.armed = self.armed.take().filter(stays);
                self.on = Some(id);
                Some(MenuPulse::Move)
            }
            Msg::Pick(id) => self.activate(self.target(&id, ctx)?, ctx, fx),
            Msg::Tap(id) => self.volume(&id, -1, true, ctx),
            Msg::Step(id, by) => self.volume(&id, by, false, ctx),
            Msg::Go(dir) => {
                let all = self.columns(ctx);
                let Some((c, r)) = stepped(&all, self.at(&all), dir) else {
                    fx.focus = Some(Focus::Refused(dir));
                    return Some(MenuPulse::Boundary);
                };
                fx.focus = Some(Focus::On(all[c][r].0.clone()));
                Some(MenuPulse::Move)
            }
            Msg::Jump { last } => {
                let all = self.columns(ctx);
                let (at, to) = (self.at(&all), if last { all.len() - 1 } else { 0 });
                if to == at.0 {
                    return Some(MenuPulse::Boundary);
                }
                let (c, r) = beside(&all, at, to);
                fx.focus = Some(Focus::On(all[c][r].0.clone()));
                Some(MenuPulse::Move)
            }
            Msg::CloseAdd => {
                // What the search found goes with it.
                if let Target::Found(_) = self.focused(ctx) {
                    fx.focus = Some(Focus::On(ADD.into()));
                }
                self.close_add();
                Some(MenuPulse::Back)
            }
            Msg::Reported { searching, found } => {
                if let (Some(searching), Some(adding)) = (searching, &mut self.adding) {
                    adding.reported(searching, ctx.t);
                }
                fx.focus = found.map(Focus::On);
                None
            }
        }
    }

    fn title(&self) -> String {
        pf_l10n::client::pad_title().into()
    }

    /// Back closes a search before it leaves the page.
    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        use pf_l10n::common as c;
        let ok = match self.focused(ctx) {
            on if self.idle(on, ctx) => None,
            Target::Pad(_, Some(Row::SpeakerVolume)) => {
                Some(Hint::new(HintKey::Adjust, c::common_change()))
            }
            _ => Some(Hint::new(HintKey::Confirm, c::common_select())),
        };
        let back = (self.adding.is_some()).then(|| Hint::new(HintKey::Back, c::common_close()));
        ok.into_iter().chain(back).collect()
    }

    fn names_every_key(&self) -> bool {
        self.adding.is_some()
    }

    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let mut said: Vec<String> = Vec::new();
        match self.focused(ctx) {
            Target::Pad(i, row) => {
                let p = &ctx.pads[i];
                if let Some(row) = row {
                    let armed = self.armed.as_ref() == Some(&ident(ctx.pads, i));
                    said.push(row.spoken(armed).into());
                    said.extend(row.value(p, ctx));
                }
                said.extend(p.number.map(pf_l10n::console::console_pad_player));
                said.push(p.name.clone());
                said.extend(face_line(face(p, steam_in_front(ctx.pads))));
                said.push(pad_detail(p, told(p, ctx)));
            }
            Target::Found(i) => {
                let bluetooth = ctx.console.bluetooth();
                let line = add::found_line(&bluetooth.found[i].id, bluetooth.pair.as_ref());
                said.push(bluetooth.found[i].name.clone());
                said.push(line.into());
                said.extend(self.notes(ctx));
            }
            Target::Add => {
                let none = ctx
                    .pads
                    .is_empty()
                    .then(pf_l10n::client::ring_no_controller);
                let head = self.add_head(ctx);
                said.extend(none.map(Into::into));
                said.extend([head.title, head.line].map(Into::into));
                said.extend(self.notes(ctx));
            }
            Target::Missing(Missing::Grants) => {
                said.push(pf_l10n::console::console_pad_grants_card_a11y().into());
            }
            Target::Missing(Missing::Bluetooth) => {
                said.push(pf_l10n::client::pad_sc2_bluetooth_off().into());
            }
        }
        Some(said.join(", "))
    }
}

/// How a controller stands.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Face {
    /// In use, or not forwarded at all.
    Live,
    /// Connected, unpressed for a while: no number until a press.
    Resting,
    /// Gone from a running game; its number waits this many seconds.
    Held(u32),
    /// Every controller is Steam's virtual one: Steam numbers them.
    Steam,
    /// In use in a game that has a pad for every number already: not in it.
    LeftOut,
}

pub(super) fn face(p: &PadInfo, steam: bool) -> Face {
    match p.held {
        Some(left) => Face::Held(left),
        None if steam => Face::Steam,
        None if p.left_out => Face::LeftOut,
        None if p.forwarded && p.number.is_none() => Face::Resting,
        None => Face::Live,
    }
}

/// The line a face says in place of the link, where it says one.
fn face_line(face: Face) -> Option<String> {
    use pf_l10n::console as c;
    match face {
        Face::Live => None,
        Face::Resting => Some(c::console_pad_resting().into()),
        Face::Steam => Some(c::console_pad_steam_order().into()),
        Face::Held(left) => Some(pf_client_core::players::held_line(left)),
        Face::LeftOut => Some(c::console_pad_left_out().into()),
    }
}

/// Every listed controller is Steam Input's virtual one, so Steam decides who is which player.
pub(crate) fn steam_in_front(pads: &[PadInfo]) -> bool {
    !pads.is_empty() && pads.iter().all(|p| p.steam_virtual)
}

/// Its charge is at or under [`LOW_BATTERY`] and not on its way up.
pub(crate) fn battery_low(p: &PadInfo) -> bool {
    p.battery
        .is_some_and(|b| !b.charging && b.percent <= LOW_BATTERY)
}

/// For a platform whose host keeps no player numbers: each forwarded controller without one
/// takes the lowest free number, in list order. A number the host sent stays.
pub(crate) fn number_in_list_order(pads: &mut [PadInfo]) {
    for i in 0..pads.len() {
        if pads[i].number.is_some() || !pads[i].forwarded {
            continue;
        }
        pads[i].number = (1..=u8::MAX).find(|n| pads.iter().all(|p| p.number != Some(*n)));
    }
}

/// What the console tells a person who is not looking at it: a notice when a second or later
/// controller comes into use, and one when a controller's battery falls to [`LOW_BATTERY`],
/// once per fall. Fed the pad list every frame.
#[derive(Default)]
pub(crate) struct Watch {
    /// The first list only sets what is already in use: that is not news.
    primed: bool,
    in_use: Vec<String>,
    low: Vec<String>,
}

impl Watch {
    /// The notice this list gives, if any, and the number its tag shows. Only a controller
    /// that is `here` speaks; every controller still counts.
    pub(crate) fn step(
        &mut self,
        pads: &[PadInfo],
        here: impl Fn(&PadInfo) -> bool,
    ) -> Option<(String, Option<u8>)> {
        let ids: Vec<String> = (0..pads.len()).map(|i| ident(pads, i)).collect();
        let in_use: Vec<usize> = (0..pads.len())
            .filter(|&i| pads[i].number.is_some() && pads[i].held.is_none())
            .collect();
        let mut said = None;
        if self.primed && in_use.len() >= 2 {
            let new =
                (in_use.iter()).filter(|&&i| !self.in_use.contains(&ids[i]) && here(&pads[i]));
            for &i in new {
                let (p, n) = (&pads[i], pads[i].number.unwrap_or_default());
                said = Some((pf_l10n::console::console_pad_joined(&p.name, n), Some(n)));
            }
        }
        self.in_use = in_use.iter().map(|&i| ids[i].clone()).collect();
        self.primed = true;
        let lows: Vec<usize> = (0..pads.len()).filter(|&i| battery_low(&pads[i])).collect();
        self.low.retain(|id| lows.iter().any(|&i| &ids[i] == id));
        for &i in &lows {
            if !self.low.contains(&ids[i]) {
                if here(&pads[i]) {
                    let line = pf_l10n::console::console_pad_battery_low_notice(&pads[i].name);
                    said = Some((line, pads[i].number));
                }
                self.low.push(ids[i].clone());
            }
        }
        said
    }
}

/// A controller's name for this run: its id, or with none its key and how many before it share
/// that key.
fn ident(pads: &[PadInfo], i: usize) -> String {
    match pads[i].id.as_str() {
        "" => {
            let key = &pads[i].key;
            let twins = pads[..i].iter().filter(|p| &p.key == key).count();
            format!("{key}#{twins}")
        }
        id => id.to_string(),
    }
}

/// The type the host builds for `p`: the one the settings ask for, else its own.
pub(super) fn told(p: &PadInfo, ctx: &Ctx) -> GamepadPref {
    told_by(p, GamepadPref::from_name(&ctx.settings.gamepad))
}

fn told_by(p: &PadInfo, setting: Option<GamepadPref>) -> GamepadPref {
    match setting {
        Some(GamepadPref::Auto) | None => p.pref,
        Some(asked) => asked,
    }
}

/// The line under a controller's name, as parts joined by a dot; `true` marks a warning. In use: how it
/// is connected, a low battery, and what it streams as. That comes last, so a narrow column cuts it.
pub(super) fn pad_line(p: &PadInfo, face: Face, told: GamepadPref) -> Vec<(String, bool)> {
    use pf_l10n::console as c;
    if !p.forwarded {
        return vec![(c::console_pad_not_forwarded().into(), false)];
    }
    if let Some(said) = face_line(face) {
        return vec![(said, false)];
    }
    let link = match p.link {
        PadLink::Usb => Some(c::console_pad_link_usb()),
        PadLink::Bluetooth => Some(c::console_pad_link_bluetooth()),
        PadLink::Wireless => Some(c::console_pad_link_wireless()),
        PadLink::Unknown => None,
    };
    let low = battery_low(p).then(c::console_pad_battery_low);
    (link.map(|l| (l.into(), false)).into_iter())
        .chain(low.map(|l| (l.into(), true)))
        .chain([(c::console_pad_streams_as(streams_as(told)), false)])
        .collect()
}

/// A device's kind as a word, where the host could tell.
fn kind_word(kind: &str) -> Option<&'static str> {
    use pf_l10n::console as c;
    match kind {
        "keyboard" => Some(c::console_pad_kind_keyboard()),
        "mouse" => Some(c::console_pad_kind_mouse()),
        "remote" => Some(c::console_pad_kind_remote()),
        _ => None,
    }
}

/// The keyboards, mice and other devices the host reports, which are never pads to it: one by its name,
/// more by their count, then the kinds the host could tell, once each.
fn others_line(others: &[OtherDevice]) -> String {
    let named = match others {
        [one] => one.name.clone(),
        _ => pf_l10n::console::console_pad_other_devices(others.len() as u64),
    };
    let mut said = vec![named];
    for kind in others.iter().filter_map(|d| kind_word(&d.kind)) {
        if !said.iter().any(|s| s == kind) {
            said.push(kind.into());
        }
    }
    said.join(" \u{b7} ")
}

/// What a pad streams as: its kind, or the Xbox 360 pad a plain one becomes.
pub(super) fn streams_as(told: GamepadPref) -> &'static str {
    match told {
        GamepadPref::Auto | GamepadPref::Xbox360 => "Xbox 360",
        kind @ (GamepadPref::DualSense
        | GamepadPref::XboxOne
        | GamepadPref::DualShock4
        | GamepadPref::SteamController
        | GamepadPref::SteamDeck
        | GamepadPref::DualSenseEdge
        | GamepadPref::SwitchPro
        | GamepadPref::SteamController2
        | GamepadPref::SteamController2Puck
        | GamepadPref::XboxElite
        | GamepadPref::EightBitDoUltimate2
        | GamepadPref::EightBitDoPro2
        | GamepadPref::EightBitDoPro3
        | GamepadPref::HoripadSteam
        | GamepadPref::JoyConPair
        | GamepadPref::Switch2Pro
        | GamepadPref::Switch2GameCube
        | GamepadPref::RazerKishiV2
        | GamepadPref::RazerKishiV3
        | GamepadPref::RazerKishiV3Pro
        | GamepadPref::RazerKishiUltra) => pad_name(kind),
    }
}

/// What a controller is and does, for a screen reader: its ids, why it is not forwarded, what it streams
/// as and its battery.
fn pad_detail(pad: &PadInfo, told: GamepadPref) -> String {
    use pf_l10n::console as c;
    let mut parts: Vec<String> = Vec::new();
    if !pad.detail.is_empty() {
        parts.push(pad.detail.clone());
    }
    if !pad.forwarded {
        parts.push(c::console_pad_not_forwarded_reason_a11y().into());
    }
    parts.push(c::console_pad_streams_as(streams_as(told)));
    if let Some(b) = pad.battery {
        parts.push(if b.charging {
            c::console_pad_battery_charging_a11y(b.percent)
        } else {
            c::console_pad_battery_a11y(b.percent)
        });
    }
    parts.join(" \u{b7} ")
}

#[cfg(test)]
mod tests;
