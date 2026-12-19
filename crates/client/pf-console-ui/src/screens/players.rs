//! Controllers, the board: a card per controller in player-number order, each drawn as itself
//! with its number's tag, then "Add a controller" ([`super::add_controller`]), the keyboards
//! and mice the host sees folded into one card, and a last "Not showing?" card where the
//! device has rows for it ([`crate::screens::Device::pad_rows`]): Android's grants and tests,
//! Apple's Steam Controller switch ([`super::grants`]). The third tab.
//!
//! A card stands live, acting (the last one pressed: it glows in its number's colour),
//! resting (no number until a press), held (its number waits for it during a game) or under
//! Steam's order ([`Face`]). A platform whose host keeps no numbers numbers its controllers in
//! list order ([`number_in_list_order`]). [`Watch`] raises the notices a joining controller and
//! a low battery give.
//!
//! Cards are one focus row that glides to keep the focused card in view and takes a finger's
//! swipe. OK, or a hold, on a pad opens its menu ([`super::pad_menu`]). Only devices the OS
//! classifies as a gamepad are forwarded, so each card's foot line is the support answer.
//! Design: `controllers-and-players.md` §3.1.

use crate::el::{Axis, El, Group, Id, Tree};
use crate::glyphs::{button_name, device_icon, GlyphStyle, Hint, HintKey};
use crate::model::{BluetoothView, BtStep, ConsoleCmd, FoundPad, OtherDevice, PadTestState};
use crate::platform::Platform;
use crate::pointer::{Pointer, PointerKind};
use crate::screens::add_controller::{self as add, AddCard, Adding, Mode};
use crate::screens::map::{side_name, Plays, SideFacts};
use crate::screens::{Ctx, Outbox, Pairs, Screen, ScreenView};
use crate::theme::{
    corner, space, CardState, Fonts, Frame, PanelStroke, Styled, Tone, Type, ERROR,
};
use crate::widgets::pad::{art_for, draw_pad, Drawing};
use crate::widgets::{open_tag, tag, Tag, TAG_ON_CARD};
use pf_client_core::menu_nav::{pad_name, MenuEvent, MenuPulse, PadInfo, PadLink};
use punktfunk_core::config::GamepadPref;
use skia_safe::{Canvas, Color4f, Rect};

/// A card's side, design units: square, the host card's corner. In a short side it keeps its
/// width, so its name stays whole, and loses height down to `CARD_MIN`, where its tag, name and
/// line still stand: the drawing gives way.
const CARD: f64 = 300.0;
const CARD_MIN: f64 = 120.0;
const CARD_CORNER: f64 = corner::nest(corner::BLOCK, space::CARD_INSET);
/// The row's top, in from the screen's content.
const ROW_TOP: f64 = 24.0;
/// Key-device silhouette box, dp, on the no-pads card.
const MARK: f64 = 44.0;
/// A card's mark, the `+` or the `?`: ink, as its title is. The no-pads card's stays at its
/// title's rank.
const MARK_INK: Tone = Tone::TEXT;
/// The pad drawing's widest, dp; the room above the card's text clamps it by height.
const ART_W: f64 = 240.0;
/// A side's heading over its controllers on a split board, dp: its height, and the baseline of
/// its one line, the side's name and whom it plays as.
const HEAD_H: f64 = 34.0;
const HEAD_TITLE: f64 = 14.0;
/// The battery share at or under which a card, the chip's tag and one notice call it low.
pub(crate) const LOW_BATTERY: u8 = 20;

/// Host-only pad work: a permission dialog, a real device handle or the player rules. None of
/// them exists on this side of the bridge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PadAction {
    /// Diagnostic: is the focused pad's motor wired.
    Rumble,
    /// The controller takes another player number; whoever holds it takes this one's.
    Step,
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
    /// The Add card is open: search for controllers in pairing mode. Sent every 2 s.
    Scan,
    /// The Add card is closed: end the search.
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
            PadAction::Step => "step",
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

/// One row behind the "Not showing?" card.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PadRow {
    /// OK asks the host for this grant or test.
    Grant(PadAction),
    /// The Steam Controller switch: the stored `sc2_capture` value the settings row edits.
    Sc2Switch,
    /// Opens the Settings app. Offered on a handheld while the switch is on and Bluetooth
    /// access is refused.
    AppSettings,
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Target {
    Pad(usize),
    /// The inert card that stands in for no pads, so the row is never empty.
    NoPads,
    /// A controller the search found, by its place in [`BluetoothView::found`].
    Found(usize),
    /// "Add a controller": it pairs, or says where pairing is done.
    Add,
    /// Every keyboard, mouse or other device the host reports, in one card: never pads to
    /// the host, and not what this row is about.
    Others,
    /// "Not showing?": OK opens the device's rows for a controller that does not show.
    Grants,
}

/// The hosts that send a pad's readings for the input test.
pub(super) fn can_test(platform: Platform) -> bool {
    platform.facts().pad_test
}

/// The sides of a split screen in the board's order: this console's first, then the others as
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

/// A controller's group on a split board: its side's place in [`sides`], or past them for a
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

/// Each card's group in `cards`: a controller's side's place, `None` for every other card.
fn groups_of(ctx: &Ctx, cards: &[Target]) -> Vec<Option<usize>> {
    (cards.iter())
        .map(|t| match t {
            Target::Pad(i) => group(ctx, &ctx.pads[*i]),
            _ => None,
        })
        .collect()
}

/// The cards in row order: controllers by number, grouped by side on a split screen, those
/// with no number after them in list order, then the `found` ones, "Add a controller", the other devices and the grants.
pub(super) fn targets(ctx: &Ctx, others: &[OtherDevice], found: &[FoundPad]) -> Vec<Target> {
    let mut all: Vec<Target> = if ctx.pads.is_empty() {
        vec![Target::NoPads]
    } else {
        let mut order: Vec<usize> = (0..ctx.pads.len()).collect();
        order.sort_by_key(|&i| {
            (
                group(ctx, &ctx.pads[i]),
                ctx.pads[i].number.unwrap_or(u8::MAX),
            )
        });
        order.into_iter().map(Target::Pad).collect()
    };
    all.extend((0..found.len()).map(Target::Found));
    all.push(Target::Add);
    if !others.is_empty() {
        all.push(Target::Others);
    }
    if !ctx.device.pad_rows().is_empty() {
        all.push(Target::Grants);
    }
    all
}

/// The element id of a target. A pad's is its key and how many pads before it share that key:
/// focus follows a pad through a reorder, and two pads of one model stay two cards. A found
/// controller's is its token.
fn target_id(t: Target, pads: &[PadInfo], found: &[FoundPad]) -> Id {
    match t {
        Target::Pad(i) => {
            let key = &pads[i].key;
            Id::new(key, pads[..i].iter().filter(|p| &p.key == key).count())
        }
        Target::NoPads => Id::new("no-pads", 0),
        Target::Found(i) => Id::new(&found[i].id, 0),
        Target::Add => Id::new("add", 0),
        Target::Others => Id::new("other-devices", 0),
        Target::Grants => Id::new("grants", 0),
    }
}

/// Only a host with a device handle can pulse a motor.
pub(super) fn can_rumble(pad: &PadInfo, platform: Platform) -> bool {
    pad.rumble && platform.facts().pad_rumble
}

/// The card row's scroll.
fn strip() -> Id {
    Id::new("cards", 0)
}

pub(crate) struct PlayersScreen {
    tree: Tree,
    /// Set by the shell each frame from what the host reports.
    pub(crate) others: Vec<OtherDevice>,
    /// What the session's Bluetooth reported, set by the shell each frame.
    pub(crate) bluetooth: BluetoothView,
    /// The Add card is open and the search runs, until the tab is left.
    adding: Option<Adding>,
    /// The first frame seats the row on its focus; later frames glide.
    snap: bool,
    /// One parsed drawing per pad family on the row; the row redraws every frame.
    drawings: Vec<Drawing>,
}

impl PlayersScreen {
    pub(crate) fn new() -> PlayersScreen {
        PlayersScreen {
            tree: Tree::new(),
            others: Vec::new(),
            bluetooth: BluetoothView::default(),
            adding: None,
            snap: true,
            drawings: Vec::new(),
        }
    }

    /// The tab is left: the Add card closes and its search with it.
    pub(crate) fn close_add(&mut self) {
        self.adding = None;
    }

    /// The controllers the search found, while the Add card is open.
    fn found(&self) -> &[FoundPad] {
        match self.adding {
            Some(_) => &self.bluetooth.found,
            None => &[],
        }
    }

    /// The open Add card's mode; `None` while it is closed.
    fn mode(&self) -> Option<Mode> {
        self.adding.as_ref().map(|a| a.mode(self.bluetooth.adapter))
    }

    /// The Add card is open and its search is worth renewing: the shell sends [`PadAction::Scan`]
    /// every 2 s while this holds, and [`PadAction::ScanStop`] when it stops.
    pub(crate) fn scan_wanted(&self) -> bool {
        self.mode().is_some_and(|m| m != Mode::Ended)
    }

    /// The focused target: the tree's, or the first when focus left with its pad.
    fn focused(&self, ctx: &Ctx) -> Target {
        let all = targets(ctx, &self.others, self.found());
        self.tree
            .focus()
            .and_then(|id| {
                all.iter()
                    .copied()
                    .find(|t| target_id(*t, ctx.pads, self.found()) == id)
            })
            .unwrap_or(all[0])
    }

    /// OK on `t`: a pad's menu, unless nothing is offered on it here; the grants list for the
    /// last card. "Add a controller" opens its search, or says where to pair. A found controller
    /// pairs. Anything else is a thud.
    fn activate(&mut self, t: Target, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match t {
            Target::Pad(i) => {
                let p = &ctx.pads[i];
                let rows = super::pad_menu::rows_for(p, ctx);
                if rows.is_empty() {
                    return Some(MenuPulse::Boundary);
                }
                // The menu covers the board, so the search ends with it.
                self.adding = None;
                fx.push(Screen::PadMenu(super::pad_menu::PadMenuScreen::new(
                    p, rows,
                )));
                Some(MenuPulse::Confirm)
            }
            Target::Found(i) => {
                if add::busy(self.bluetooth.pair.as_ref()) {
                    return Some(MenuPulse::Boundary);
                }
                fx.cmds
                    .push(PadAction::Pair.command(&self.bluetooth.found[i].id));
                Some(MenuPulse::Confirm)
            }
            Target::Add => self.activate_add(ctx, fx),
            Target::NoPads | Target::Others => Some(MenuPulse::Boundary),
            Target::Grants => {
                fx.push(Screen::Grants(super::grants::GrantsScreen::new()));
                Some(MenuPulse::Confirm)
            }
        }
    }

    fn activate_add(&mut self, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let pairs = ctx.device.pairs;
        let Some(mode) = self.mode() else {
            if pairs == Pairs::Here {
                self.adding = Some(Adding::default());
            } else if let Some(said) = add::where_text(pairs, ctx.device.platform) {
                fx.toast = Some(said.into());
                if pairs == Pairs::Elsewhere && ctx.device.platform.facts().pair_opens_settings {
                    fx.cmds.push(PadAction::BluetoothSettings.command(""));
                }
            }
            return Some(MenuPulse::Confirm);
        };
        match mode {
            Mode::TurnOn => fx.cmds.push(PadAction::PowerOn.command("")),
            // The renewals after a capped search change nothing until it is stopped.
            Mode::Ended => {
                fx.cmds.push(PadAction::ScanStop.command(""));
                self.adding = Some(Adding::default());
            }
            Mode::Searching | Mode::NoAdapter | Mode::Blocked => return Some(MenuPulse::Boundary),
        }
        Some(MenuPulse::Confirm)
    }

    /// The line under the row for `t`: a controller's identity and what it streams as, the
    /// number a found one takes, why the no-pads and grants cards exist.
    fn facts(&self, t: Target, ctx: &Ctx) -> Option<std::borrow::Cow<'static, str>> {
        match t {
            Target::Pad(i) => {
                let p = &ctx.pads[i];
                Some(format!("{} \u{b7} {}", p.name, pad_detail(p, told(p, ctx))).into())
            }
            Target::Found(_) => {
                let n = add::next_number(ctx.pads);
                Some(pf_l10n::console::console_pad_add_next(n).into())
            }
            Target::Add => add::add_foot(self.mode()).map(Into::into),
            t => detail(t, ctx.device, ctx.ui.glyphs),
        }
    }
}

impl ScreenView for PlayersScreen {
    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let at = self.focused(ctx);
        self.tree
            .set_focus(Some(target_id(at, ctx.pads, self.found())));
        match ev {
            // Back closes the Add card before it leaves the tab.
            MenuEvent::Back => {
                if self.adding.take().is_none() {
                    fx.pop();
                }
                None
            }
            // Up past the cards is the tab strip's: the shell reads the Boundary.
            MenuEvent::Move(dir) => match self.tree.move_focus(dir) {
                Some(_) => Some(MenuPulse::Move),
                None => Some(MenuPulse::Boundary),
            },
            // A hold (OK held, Y, a long press) opens the card's menu as OK does.
            MenuEvent::Confirm | MenuEvent::Secondary => self.activate(at, ctx, fx),
            _ => None,
        }
    }

    /// Hover focuses; a press acts on what it lands on.
    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let Some(id) = self.tree.hit(p.x as f32, p.y as f32) else {
            return false;
        };
        let Some(t) = targets(ctx, &self.others, self.found())
            .into_iter()
            .find(|t| target_id(*t, ctx.pads, self.found()) == id)
        else {
            return false;
        };
        self.tree.set_focus(Some(id));
        if p.kind == PointerKind::Press {
            self.activate(t, ctx, fx);
        }
        true
    }

    /// OK went down: the plate dips under the focused card.
    fn press(&mut self) {
        self.tree.press();
    }

    /// A finger swipe on the row.
    fn pan(&mut self, p: Pointer) -> bool {
        self.tree.drag(strip(), p)
    }

    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        Some(match self.focused(ctx) {
            Target::Pad(i) => {
                let p = &ctx.pads[i];
                let face = face(p, steam_in_front(ctx.pads));
                let mut said: Vec<String> = Vec::new();
                if let Some(n) = p.number {
                    said.push(pf_l10n::console::console_pad_player(n));
                }
                said.push(p.name.clone());
                said.extend(face_line(face));
                said.push(pad_detail(p, told(p, ctx)));
                said.join(", ")
            }
            Target::NoPads => pf_l10n::client::ring_no_controller().into(),
            Target::Found(i) => {
                let line =
                    add::found_line(&self.bluetooth.found[i].id, self.bluetooth.pair.as_ref());
                format!("{}, {line}", self.bluetooth.found[i].name)
            }
            Target::Add => {
                let card = add::add_card(self.mode(), ctx.device.pairs, others_play(ctx));
                let warn = card.warn.map(|w| format!(", {w}")).unwrap_or_default();
                format!("{}, {}{warn}", card.title, card.line)
            }
            Target::Others => others_lines(&self.others).0,
            Target::Grants => pf_l10n::console::console_pad_grants_card_a11y().into(),
        })
    }

    /// Y opens a controller's menu, as it opens a host's on Hosts. OK says itself on the plate.
    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        match self.focused(ctx) {
            Target::Pad(i) if !super::pad_menu::rows_for(&ctx.pads[i], ctx).is_empty() => {
                let options = pf_l10n::console::console_hint_options();
                vec![Hint::new(HintKey::Secondary, options)]
            }
            _ => Vec::new(),
        }
    }

    fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        let ui = ctx.ui;
        if let Some(adding) = &mut self.adding {
            adding.tick(self.bluetooth.adapter, dt);
        }
        // The fields alone, not [`Self::found`]: the tree below needs `self` mutably.
        let found: &[FoundPad] = match self.adding {
            Some(_) => &self.bluetooth.found,
            None => &[],
        };
        let all = targets(ctx, &self.others, found);
        // The first target takes focus once; a card that goes reseats it in the tree.
        if self.tree.focus().is_none() {
            self.tree
                .set_focus(Some(target_id(all[0], ctx.pads, found)));
        }
        let (device, pads) = (ctx.device, ctx.pads);
        let add = AddView {
            card: add::add_card(
                (self.adding.as_ref()).map(|a| a.mode(self.bluetooth.adapter)),
                ctx.device.pairs,
                others_play(ctx),
            ),
            found,
            pair: self.bluetooth.pair.as_ref(),
        };
        let board = Board {
            steam: steam_in_front(pads),
            setting: GamepadPref::from_name(&ctx.settings.gamepad),
        };
        let prefs = (pads.iter().map(|p| p.pref)).chain(found.iter().map(|f| f.pref));
        for art in prefs.map(|pref| art_for(Some(pref))) {
            if !self.drawings.iter().any(|d| std::ptr::eq(d.art, art)) {
                self.drawings.push(Drawing::new(art));
            }
        }
        let drawings = &self.drawings;
        let gap = space::CARD_GAP * k;
        let cards = &all;
        // On a split screen each side's controllers stand under its heading, a gap apart.
        let groups = groups_of(ctx, cards);
        let grouped = groups.iter().any(Option::is_some);
        let head = if grouped { HEAD_H * k } else { 0.0 };
        let w = f64::from(rect.width());
        // The focused card's line stands under the row, on the screen's margin. The row keeps
        // room for the tallest line the board can show ([`fixed_lines`]); in a short side the
        // cards give way to it.
        let (words, ink) = (fonts.at(Type::CAPTION, k), ui.ink(Tone::THIRD));
        let line_w = w - 2.0 * ui.edge(k);
        let lines: Vec<_> = (cards.iter()).map(|t| self.facts(*t, ctx)).collect();
        let fixed = fixed_lines(ctx.ui.glyphs).map(Some);
        let line_h = (lines.iter().cloned().chain(fixed).flatten())
            .map(|l| words.leading_height(&l, ink, line_w))
            .fold(0.0, f64::max);
        let under = if line_h > 0.0 { gap + line_h } else { 0.0 };
        let top = ROW_TOP * k;
        let room = f64::from(rect.height()) - top - head - under;
        let (cw, ch) = (CARD * k, room.clamp(CARD_MIN * k, CARD * k));
        let mut xs = Vec::with_capacity(cards.len());
        let mut x = 0.0;
        for (i, g) in groups.iter().enumerate() {
            if i > 0 && grouped && *g != groups[i - 1] {
                x += gap;
            }
            xs.push(x);
            x += cw + gap;
        }
        let row_w = x - gap;
        // The viewport reaches past the cards so the plate's lift is not clipped: its shadow
        // sits 10 down with a 12 blur, so the foot needs the plate's reach, not the air.
        let air = 28.0 * k;
        let reach = 64.0 * k;
        // On the margin. The row stays put while the focused card, with its group and heading
        // where they fit the column, stands whole; otherwise it glides to centre the focused
        // card. A swipe parks it until focus moves.
        let x0 = air + ui.edge(k);
        let strip = strip();
        let heads = group_heads(ctx, &groups);
        let max = (x0 * 2.0 + row_w - w).max(0.0);
        let rest = f64::from(self.tree.destination(strip)).clamp(0.0, max);
        let view = w - 2.0 * ui.edge(k);
        let focused =
            (cards.iter()).position(|t| Some(target_id(*t, pads, found)) == self.tree.focus());
        let want = focused.map_or(0.0, |i| {
            let span = focus_span(&heads, i, &xs, cw, view, fonts, k);
            if span.0 >= rest - 0.5 && span.1 <= rest + view + 0.5 {
                rest
            } else {
                (x0 + xs[i] + cw / 2.0 - w / 2.0).clamp(0.0, max)
            }
        });
        self.tree.follow(
            strip,
            want as f32,
            std::mem::take(&mut self.snap) || ui.reduce_motion,
        );
        self.tree.tick(dt as f32);
        // Where a heading may stand, in the row's own space (on the screen, x there stands at
        // x - shift): from the column's left to a control gap before the side's right edge.
        let shift = f64::from(self.tree.offset(strip)) - (f64::from(rect.left) - air);
        let edge = ui.edge(k);
        let bounds = (
            f64::from(rect.left) + edge + shift,
            f64::from(rect.right) - space::CONTROL_GAP * k + shift,
        );
        let starts: Vec<f64> = (heads.iter()).map(|h| x0 + xs[h.first]).collect();
        let heads = heads.into_iter().enumerate().filter_map(|(n, h)| {
            let group = (starts[n], x0 + xs[h.last] + cw);
            let at = place_head(fonts, &h, group, starts.get(n + 1).copied(), bounds, k)?;
            Some((h, at))
        });
        let row = El::scroll(strip, Axis::Horizontal)
            .group(Group::Row)
            .id(strip)
            .child(El::column().place(Rect::from_xywh(0.0, 0.0, (x0 * 2.0 + row_w) as f32, 1.0)))
            .children(heads.map(|(h, at)| {
                let r =
                    Rect::from_xywh(at.x as f32, air as f32, (at.end - at.x) as f32, head as f32);
                let id = head_id(h.first);
                El::paint(move |canvas, r| group_head(canvas, ui, fonts, &h, &at, r, k))
                    .id(id)
                    .place(r)
            }))
            .children(cards.iter().enumerate().map(|(i, t)| {
                let r = Rect::from_xywh(
                    (x0 + xs[i]) as f32,
                    (air + head) as f32,
                    cw as f32,
                    ch as f32,
                );
                let t = *t;
                let others = &self.others;
                El::paint(move |canvas, r| {
                    card(
                        canvas, ui, fonts, t, pads, others, add, drawings, device, board, r, k,
                    )
                })
                .id(target_id(t, pads, found))
                .focusable((CARD_CORNER * k) as f32)
                .place(r)
            }))
            .place(Rect::from_xywh(
                -air as f32,
                (top - air) as f32,
                (w + air) as f32,
                (head + ch + air + reach) as f32,
            ));
        let root = El::column().child(row);
        let frame = self.tree.layout(root, rect);
        self.tree.paint_focus(canvas, ui, frame, k as f32, dt);
        let focused =
            (cards.iter()).position(|t| Some(target_id(*t, pads, found)) == self.tree.focus());
        if let Some(line) = focused.and_then(|i| lines[i].as_deref()) {
            let y = f64::from(rect.top) + top + head + ch + gap;
            let x = f64::from(rect.left) + edge;
            words.leading(canvas, line, ink, x, y, line_w);
        }
    }

    fn title(&self) -> String {
        pf_l10n::client::pad_title().into()
    }
}

/// A side's heading over its controllers on a split board: the first and last card of its
/// group, the side's name, and whom the side plays as.
struct Head {
    first: usize,
    last: usize,
    title: &'static str,
    plays: Option<Plays>,
}

/// The element id of the heading over the group that starts at card `first`.
fn head_id(first: usize) -> Id {
    Id::new("side-heading", first)
}

/// Each side's heading, `groups` as the row orders the cards: the side's name, then on the same
/// line whom it plays as on which host, the profile's face leading.
fn group_heads(ctx: &Ctx, groups: &[Option<usize>]) -> Vec<Head> {
    let sides = sides(ctx);
    let mut heads = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        let Some(g) = *g else { continue };
        if i > 0 && groups[i - 1] == Some(g) {
            continue;
        }
        let last = (i..groups.len())
            .take_while(|j| groups[*j] == Some(g))
            .last()
            .unwrap_or(i);
        let facts = sides.get(g);
        let title = match facts {
            Some(f) if f.side == ctx.split.map_or(f.side, |s| s.this) && g == 0 => {
                pf_l10n::console::console_board_this_side()
            }
            Some(f) => side_name(f.part).unwrap_or_default(),
            None => pf_l10n::console::console_board_no_side(),
        };
        let plays = facts.and_then(|f| f.plays.clone());
        heads.push(Head {
            first: i,
            last,
            title,
            plays,
        });
    }
    heads
}

/// Whom a side plays as on which host, and whether the profile's face leads it.
fn plays_line(p: &Plays) -> (bool, String) {
    match &p.profile {
        Some(name) => (
            true,
            pf_l10n::console::console_board_plays_as(name, &p.host),
        ),
        None => (false, pf_l10n::console::console_board_plays_on(&p.host)),
    }
}

/// Where a heading stands, px in the row: the name from `x` to `name_end`, then the note as
/// `note` shows it, to `end`.
struct HeadAt {
    x: f64,
    name_end: f64,
    note: Note,
    end: f64,
}

/// How much of a heading's note shows.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Note {
    Off,
    /// The profile's dot alone.
    Dot,
    /// Cut with an ellipsis: at least half of it fits.
    Cut,
    Whole,
}

/// How wide a heading is with its note whole, and the note alone, px.
fn head_width(fonts: &Fonts, h: &Head, k: f64) -> (f64, f64) {
    use crate::widgets::heading::{width, Kind};
    let name = width(fonts, Kind::Band, false, h.title, k);
    let note = h.plays.as_ref().map_or(0.0, |p| {
        let (lead, line) = plays_line(p);
        width(fonts, Kind::Group, lead, &line, k)
    });
    let gap = if note > 0.0 {
        space::CONTROL_GAP * k
    } else {
        0.0
    };
    (name + gap + note, note)
}

/// The width of the profile's dot alone, px.
fn dot_width(fonts: &Fonts, k: f64) -> f64 {
    use crate::widgets::heading::{width, Kind};
    width(fonts, Kind::Group, true, "", k) - space::MARK_GAP * k
}

/// The part of the row, px from the first card, that must stand in the column for focus on card
/// `i` to need no scroll: its group's cards and heading, else the group's cards, else the card,
/// the first of these that fits a column `view` wide.
fn focus_span(
    heads: &[Head],
    i: usize,
    xs: &[f64],
    cw: f64,
    view: f64,
    fonts: &Fonts,
    k: f64,
) -> (f64, f64) {
    let card = (xs[i], xs[i] + cw);
    let Some(h) = heads.iter().find(|h| (h.first..=h.last).contains(&i)) else {
        return card;
    };
    let cards = (xs[h.first], xs[h.last] + cw);
    let whole = (cards.0, cards.1.max(cards.0 + head_width(fonts, h, k).0));
    [whole, cards]
        .into_iter()
        .find(|s| s.1 - s.0 <= view)
        .unwrap_or(card)
}

/// Lays heading `h` out over its `group` (left, right). Its room starts at the greater of the
/// group's left and `bounds`' left, and ends `CONTROL_GAP` before the `next` heading, or with
/// none at `bounds`' right, never past it. The side's name stands whole or the heading is not
/// drawn. The note shows with an ellipsis while at least half of it fits; under that the
/// profile's dot stands alone where it fits, else the name alone. A group out of view has none.
fn place_head(
    fonts: &Fonts,
    h: &Head,
    (left, right): (f64, f64),
    next: Option<f64>,
    bounds: (f64, f64),
    k: f64,
) -> Option<HeadAt> {
    use crate::widgets::heading::{width, Kind};
    let gap = space::CONTROL_GAP * k;
    let x = left.max(bounds.0);
    let room = next.map_or(bounds.1, |n| (n - gap).min(bounds.1));
    let name_end = x + width(fonts, Kind::Band, false, h.title, k);
    if right <= bounds.0 || name_end > room {
        return None;
    }
    let from = name_end + gap;
    let (_, full) = head_width(fonts, h, k);
    let profile = h.plays.as_ref().is_some_and(|p| p.profile.is_some());
    let dot = dot_width(fonts, k);
    let (note, end) = if full == 0.0 {
        (Note::Off, name_end)
    } else if from + full <= room {
        (Note::Whole, from + full)
    } else if from + full / 2.0 <= room {
        (Note::Cut, room)
    } else if profile && from + dot <= room {
        (Note::Dot, from + dot)
    } else {
        (Note::Off, name_end)
    };
    Some(HeadAt {
        x,
        name_end,
        note,
        end,
    })
}

/// Heading `h` in `r`, where [`place_head`] put it (`at`): the name, then the note cut to `r`.
fn group_head(canvas: &Canvas, ui: &Frame, fonts: &Fonts, h: &Head, at: &HeadAt, r: Rect, k: f64) {
    use crate::widgets::heading::{draw_to, Kind};
    let (x, right) = (f64::from(r.left), f64::from(r.right));
    let base = f64::from(r.top) + HEAD_TITLE * k;
    draw_to(
        canvas,
        ui,
        fonts,
        Kind::Band,
        None,
        h.title,
        (x, f64::INFINITY),
        base,
        k,
    );
    let Some(p) = h.plays.as_ref().filter(|_| at.note != Note::Off) else {
        return;
    };
    let (lead, line) = plays_line(p);
    let line = if at.note == Note::Dot {
        String::new()
    } else {
        line
    };
    let face = |canvas: &Canvas, f: Rect| {
        let (cx, cy, r) = (f.center_x(), f.center_y(), f64::from(f.width()) / 2.0);
        let name = p.profile.as_deref().unwrap_or_default();
        crate::widgets::avatar::draw_face(canvas, ui, fonts, name, None, None, cx, cy, r);
    };
    let lead = lead.then_some(&face as crate::widgets::heading::Lead);
    let from = x + at.name_end - at.x + space::CONTROL_GAP * k;
    // Only a cut note ends at the rect: a whole one is not cut by the rect's rounding to f32.
    let right = if at.note == Note::Cut {
        right
    } else {
        f64::INFINITY
    };
    draw_to(
        canvas,
        ui,
        fonts,
        Kind::Group,
        lead,
        &line,
        (from, right),
        base,
        k,
    );
}

/// What the whole board shares: Steam's order, and the controller type the settings ask for.
#[derive(Clone, Copy)]
struct Board {
    steam: bool,
    setting: Option<GamepadPref>,
}

/// How a controller's card stands.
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

/// What the board tells a person who is not looking at it: a notice when a second or later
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

/// What the Add card and the found controllers show this frame.
#[derive(Clone, Copy)]
struct AddView<'a> {
    card: AddCard,
    found: &'a [FoundPad],
    pair: Option<&'a (String, BtStep)>,
}

/// A card on the row: a controller drawn at rest under its number's tag, with its name and its
/// line, or for any other card an icon, a title and a line.
#[allow(clippy::too_many_arguments)]
fn card(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    t: Target,
    pads: &[PadInfo],
    others: &[OtherDevice],
    add: AddView,
    drawings: &[Drawing],
    device: &crate::screens::Device,
    board: Board,
    r: Rect,
    k: f64,
) {
    let radius = CARD_CORNER as f32;
    let face = match t {
        Target::Pad(i) => Some(face(&pads[i], board.steam)),
        _ => None,
    };
    let state = match (t, face) {
        (Target::Pad(i), Some(face)) => card_state(&pads[i], face, in_use(pads)),
        (Target::Found(_) | Target::Add, _) => CardState::Offered,
        _ => CardState::Live,
    };
    // "Not showing?" is a way to help, not a thing on the row: the quiet edge.
    let edge = match t {
        Target::Grants => PanelStroke::QUIET,
        _ => PanelStroke::Edge,
    };
    let ui = &crate::theme::card(canvas, ui, r, radius, edge, state, k as f32);
    let pad = space::CARD_INSET * k;
    let (l, t0) = (f64::from(r.left) + pad, f64::from(r.top) + pad);
    let max_w = f64::from(r.width()) - 2.0 * pad;
    let base = f64::from(r.bottom) - pad;
    let title_y = base - 22.0 * k;
    let mark_cy = t0 + 16.0 * k;
    let (name, line) = (fonts.at(Type::NAME, k), fonts.at(Type::CAPTION, k));
    // An icon, a title and a line: a card that is not a pad.
    let plain = |icon: &str, title: &str, said: &str, ink| {
        if let Some(icon) = crate::icons::by_name(icon) {
            let box_px = (MARK * 0.62 * k) as f32;
            let x = (l + f64::from(box_px) / 2.0) as f32;
            crate::icons::draw_icon(canvas, icon, x, mark_cy as f32, box_px, k as f32, ink);
        }
        name.draw_clipped(canvas, title, l, title_y, ui.ink(Tone::FULL), max_w);
        line.draw_clipped(canvas, said, l, base, ui.ink(Tone::THIRD), max_w);
    };
    match t {
        Target::Others => {
            let icon = match others.first().map(|d| d.kind.as_str()) {
                Some("mouse") => "mouse",
                Some("remote") => "tv",
                Some("keyboard") => "keyboard",
                _ => "pointer",
            };
            let (title, said) = others_lines(others);
            return plain(icon, &title, &said, ui.ink(MARK_INK));
        }
        Target::Add => {
            let AddCard {
                icon, title, line, ..
            } = add.card;
            // Under the icon, above the title: the warning before OK, or while it searches what
            // each family's pair button is called. A search line that would reach the title is
            // left out. The warning always stands: in a short card it rises toward the top, and
            // where it reaches the icon's place the icon gives way.
            let (body, ink) = (fonts.at(Type::CAPTION, k), ui.ink(Tone::SECOND));
            let (top, floor) = (t0 + 52.0 * k, title_y - 28.0 * k);
            let warn =
                (add.card.warn).map(|w| (w, (floor - body.leading_height(w, ink, max_w)).min(top)));
            let under_icon = mark_cy + (MARK * 0.62 / 2.0 + space::MARK_GAP) * k;
            let icon = match warn {
                Some((_, y)) if y < under_icon => "",
                _ => icon,
            };
            plain(icon, title, line, ui.ink(MARK_INK));
            if let Some((warn, y)) = warn {
                body.leading(canvas, warn, ink, l, y.max(t0), max_w);
            } else if add.card.howto {
                let mut y = top;
                for said in &add::howto() {
                    if y + body.leading_height(said, ink, max_w) > floor {
                        break;
                    }
                    y += body.leading(canvas, said, ink, l, y, max_w) + 6.0 * k;
                }
            }
            return;
        }
        Target::Found(i) => {
            let f = &add.found[i];
            draw_art(canvas, ui, fonts, drawings, f.pref, r, k);
            let side = TAG_ON_CARD * k;
            open_tag(
                canvas,
                ui,
                Rect::from_xywh(l as f32, t0 as f32, side as f32, side as f32),
                k,
            );
            let (tile, line) = (fonts.at(Type::TILE, k), add::found_line(&f.id, add.pair));
            tile.draw_clipped(canvas, &f.name, l, title_y, ui.ink(Tone::FULL), max_w);
            fonts.at(Type::CAPTION, k).draw_clipped(
                canvas,
                line,
                l,
                base,
                ui.ink(Tone::SECOND),
                max_w,
            );
            return;
        }
        Target::Grants => {
            return plain(
                "circle-help",
                pf_l10n::console::console_pad_grants_card_title(),
                pf_l10n::console::console_pad_grants_card_line(),
                ui.ink(MARK_INK),
            );
        }
        _ => {}
    }
    let (Target::Pad(i), Some(face)) = (t, face) else {
        // No pad: the key device that drives instead, and where to look when one is missing.
        let mark = device_icon(None, device.platform);
        crate::glyphs::pad_mark(canvas, mark, l, mark_cy, MARK * k, k, ui.ink(Tone::SECOND));
        let title = pf_l10n::console::console_pad_none_title();
        name.draw_clipped(canvas, title, l, title_y, ui.ink(Tone::SECOND), max_w);
        let said = match device.pad_rows() {
            [] => pf_l10n::console::console_pad_none_line(),
            _ => pf_l10n::console::console_pad_none_line_see_card(),
        };
        line.draw_clipped(canvas, said, l, base, ui.ink(Tone::THIRD), max_w);
        return;
    };
    let p = &pads[i];
    draw_art(canvas, ui, fonts, drawings, p.pref, r, k);
    // The number's tag, or the dashed place a number takes; the battery on the tag's centre line.
    let side = TAG_ON_CARD * k;
    let square = Rect::from_xywh(l as f32, t0 as f32, side as f32, side as f32);
    match p.number {
        Some(n) => tag(canvas, ui, fonts, Tag::player(n), square),
        None if face == Face::Resting => open_tag(canvas, ui, square, k),
        None => {}
    }
    if let Some(b) = p.battery {
        let x = f64::from(r.right) - pad - 22.0 * k;
        crate::glyphs::battery_pip(canvas, ui, x, t0 + side / 2.0, 22.0 * k, k, b);
    }
    let tile = fonts.at(Type::TILE, k);
    tile.draw_clipped(canvas, &p.name, l, title_y, ui.ink(Tone::FULL), max_w);
    let parts = card_line(p, face, told_by(p, board.setting));
    let parts: Vec<(&str, Color4f)> = (parts.iter())
        .map(|(text, warn)| {
            (
                text.as_str(),
                if *warn { ERROR } else { ui.ink(Tone::SECOND) },
            )
        })
        .collect();
    draw_parts(canvas, line, &parts, (l, base), ui.ink(Tone::SECOND), max_w);
}

/// A controller of kind `pref` drawn at rest in card `r`: it fills the room above the text
/// block, centred.
fn draw_art(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    drawings: &[Drawing],
    pref: GamepadPref,
    r: Rect,
    k: f64,
) {
    let art = art_for(Some(pref));
    let Some(d) = drawings.iter().find(|d| std::ptr::eq(d.art, art)) else {
        return;
    };
    let pad = space::CARD_INSET * k;
    let (t0, base) = (f64::from(r.top) + pad, f64::from(r.bottom) - pad);
    let room_h = base - 44.0 * k - t0;
    let scale = (ART_W * k / f64::from(art.w)).min(room_h / f64::from(art.h));
    let (w, h) = (f64::from(art.w) * scale, f64::from(art.h) * scale);
    let x = f64::from(r.center_x()) - w / 2.0;
    let y = t0 + (room_h - h) / 2.0;
    draw_pad(
        canvas,
        ui,
        fonts,
        d,
        &PadTestState::default(),
        None,
        x,
        y,
        scale,
        k,
    );
}

/// A controller card's state: dimmed resting or held, glowing in its colour when it acted last
/// and `players` controllers are in use. One player alone has nothing to tell apart.
fn card_state(p: &PadInfo, face: Face, players: usize) -> CardState {
    match (face, p.number.filter(|_| p.acting && players >= 2)) {
        (Face::Resting, _) => CardState::Resting,
        (Face::Held(_), _) => CardState::Held,
        (_, Some(n)) => CardState::Acting(Tag::player(n).colour),
        (_, None) => CardState::Live,
    }
}

/// Controllers in use: those with a number that are not held.
fn in_use(pads: &[PadInfo]) -> usize {
    (pads.iter())
        .filter(|p| p.number.is_some() && p.held.is_none())
        .count()
}

/// A controller card's line, as parts joined by a dot; `true` marks a warning. Live: how it is
/// connected, what it streams as when the host builds another type, and a low battery. A line
/// with nothing to say says what it streams as.
pub(super) fn card_line(p: &PadInfo, face: Face, told: GamepadPref) -> Vec<(String, bool)> {
    use pf_l10n::console as c;
    if !p.forwarded {
        return vec![(c::console_pad_not_forwarded().into(), false)];
    }
    if let Some(said) = face_line(face) {
        return vec![(said, false)];
    }
    let mut parts: Vec<(String, bool)> = Vec::new();
    let link = match p.link {
        PadLink::Usb => Some(c::console_pad_link_usb()),
        PadLink::Bluetooth => Some(c::console_pad_link_bluetooth()),
        PadLink::Wireless => Some(c::console_pad_link_wireless()),
        PadLink::Unknown => None,
    };
    parts.extend(link.map(|l| (l.to_string(), false)));
    if told != p.pref || parts.is_empty() {
        parts.push((c::console_pad_streams_as(streams_as(told)), false));
    }
    if battery_low(p) {
        parts.push((c::console_pad_battery_low().into(), true));
    }
    parts
}

/// `parts` on one line from `x` at `base`, a dot in `dot` between them, cut at `max_w`.
fn draw_parts(
    canvas: &Canvas,
    text: Styled,
    parts: &[(&str, Color4f)],
    (x, base): (f64, f64),
    dot: Color4f,
    max_w: f64,
) {
    const SEPARATOR: &str = " \u{b7} ";
    let mut at = x;
    for (i, (said, ink)) in parts.iter().enumerate() {
        if i > 0 {
            text.draw_clipped(canvas, SEPARATOR, at, base, dot, x + max_w - at);
            at += f64::from(text.measure(SEPARATOR));
        }
        if at >= x + max_w {
            return;
        }
        text.draw_clipped(canvas, said, at, base, *ink, x + max_w - at);
        at += f64::from(text.measure(said));
    }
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

/// The folded card's title and line: one device by its name, more by their count; the line
/// names the kinds the host could tell, once each, and stays empty when it could not.
fn others_lines(others: &[OtherDevice]) -> (String, String) {
    let mut kinds: Vec<&str> = Vec::new();
    for d in others.iter().filter(|d| kind_word(&d.kind).is_some()) {
        if !kinds.contains(&d.kind.as_str()) {
            kinds.push(&d.kind);
        }
    }
    let words: Vec<&str> = kinds.into_iter().filter_map(kind_word).collect();
    let line = words.join(" \u{b7} ");
    match others {
        [one] => (one.name.clone(), line),
        _ => (
            pf_l10n::console::console_pad_other_devices(others.len() as u64),
            line,
        ),
    }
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
        | GamepadPref::Switch2GameCube) => pad_name(kind),
    }
}

/// `t`'s line under the cards; a button in it is named in `style`, the device in hand's. The
/// "Not showing?" card says what its rows are for.
fn detail(
    t: Target,
    device: &crate::screens::Device,
    style: GlyphStyle,
) -> Option<std::borrow::Cow<'static, str>> {
    use pf_l10n::console as c;
    match t {
        Target::Pad(_) | Target::Found(_) | Target::Add | Target::Others => None,
        Target::NoPads => Some(c::console_pad_none_detail().into()),
        Target::Grants if device.pad_rows().contains(&PadRow::Sc2Switch) => {
            Some(c::console_pad_switch_detail().into())
        }
        Target::Grants => Some(grants_detail(style).into()),
    }
}

/// The "Not showing?" card's line where its rows are Android's grants; a button in it is
/// named in `style`.
fn grants_detail(style: GlyphStyle) -> String {
    use pf_l10n::console as c;
    let ok = button_name(HintKey::Confirm, style);
    format!(
        "{} {}",
        c::console_pad_grants_detail(),
        c::console_pad_grants_detail_open(ok)
    )
}

/// Every line under the row that is not a controller's own, whichever cards stand now. The row
/// keeps room for the tallest of these and of the controllers' lines, so on one device at one
/// size it keeps one height whatever is focused or connected.
fn fixed_lines(style: GlyphStyle) -> [std::borrow::Cow<'static, str>; 5] {
    use pf_l10n::console as c;
    [
        c::console_pad_none_detail().into(),
        c::console_pad_switch_detail().into(),
        grants_detail(style).into(),
        c::console_pad_add_blocked_detail().into(),
        c::console_pad_add_next(u8::MAX).into(),
    ]
}

/// What a controller is and does, for its foot line and a screen reader: its ids, why it is
/// not forwarded, what it streams as and its battery.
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
mod tests {
    use super::*;
    use crate::model::BtAdapter;
    use pf_client_core::menu_nav::MenuDir;
    use pf_client_core::trust::Settings;
    use punktfunk_core::config::GamepadPref;

    fn pad(name: &str, rumble: bool) -> PadInfo {
        PadInfo {
            name: name.into(),
            key: format!("054c:0ce6:{name}"),
            pref: GamepadPref::DualSense,
            detail: "054C:0CE6 · gamepad".into(),
            forwarded: true,
            rumble,
            ..Default::default()
        }
    }

    /// One frame `dt` long at 1280 × 800, then `evs`; the outboxes, in order.
    fn step(
        screen: &mut PlayersScreen,
        platform: Platform,
        pads: &[PadInfo],
        fonts: &Fonts,
        dt: f64,
        evs: &[MenuEvent],
    ) -> Vec<(Outbox, Option<MenuPulse>)> {
        let device = crate::screens::Device {
            platform,
            ..crate::screens::Device::test()
        };
        frame(screen, &device, pads, fonts, dt, evs)
    }

    /// [`step`] on `device`.
    fn frame(
        screen: &mut PlayersScreen,
        device: &crate::screens::Device,
        pads: &[PadInfo],
        fonts: &Fonts,
        dt: f64,
        evs: &[MenuEvent],
    ) -> Vec<(Outbox, Option<MenuPulse>)> {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            pads,
            device,
            ..Ctx::test(&mut settings, &library)
        };
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        screen.render(surface.canvas(), rect, 1.0, dt, fonts, &mut ctx);
        evs.iter()
            .map(|ev| {
                let mut fx = Outbox::default();
                let pulse = screen.menu(*ev, &mut ctx, &mut fx);
                (fx, pulse)
            })
            .collect()
    }

    /// Render once so the tree has rects, then send `evs`; the outboxes, in order.
    fn drive(
        screen: &mut PlayersScreen,
        platform: Platform,
        pads: &[PadInfo],
        evs: &[MenuEvent],
    ) -> Vec<(Outbox, Option<MenuPulse>)> {
        let fonts = crate::theme::build_fonts().unwrap();
        step(screen, platform, pads, &fonts, 1.0 / 60.0, evs)
    }

    /// Focus moves at once; the row glides after it rather than jumping, and lands.
    #[test]
    fn the_row_glides_to_keep_the_focused_card_in_view() {
        let pads: Vec<PadInfo> = (0..6).map(|i| pad(&format!("Pad {i}"), true)).collect();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut s = PlayersScreen::new();
        let right = [MenuEvent::Move(MenuDir::Right); 5];
        step(&mut s, Platform::Apple, &pads, &fonts, 1.0 / 60.0, &right);
        assert_eq!(s.tree.offset(strip()), 0.0, "the first frame seats the row");
        step(&mut s, Platform::Apple, &pads, &fonts, 1.0 / 60.0, &[]);
        let early = s.tree.offset(strip());
        assert!(early > 0.0, "one frame in it has moved: {early}");
        assert!(s.tree.following(strip()));
        for _ in 0..180 {
            step(&mut s, Platform::Apple, &pads, &fonts, 1.0 / 60.0, &[]);
        }
        let landed = s.tree.offset(strip());
        assert!(landed > early, "and keeps going: {early} → {landed}");
        assert!(!s.tree.following(strip()), "then rests");
    }

    /// OK going down on a remote dips the plate under the focused card before the release
    /// opens it, as on every other screen.
    #[test]
    fn ok_down_dips_the_focused_card() {
        let pads = [pad("DualSense", true)];
        let fonts = crate::theme::build_fonts().unwrap();
        let mut s = PlayersScreen::new();
        for _ in 0..90 {
            step(&mut s, Platform::Apple, &pads, &fonts, 1.0 / 60.0, &[]);
        }
        let (rest, _) = s.tree.plate_rect().expect("a plate under the card");
        s.press();
        let (dipped, _) = s.tree.plate_rect().expect("still under it");
        assert!(dipped.width() < rest.width(), "{rest:?} → {dipped:?}");
    }

    fn other(name: &str, kind: &str) -> OtherDevice {
        OtherDevice {
            name: name.into(),
            kind: kind.into(),
            detail: String::new(),
        }
    }

    fn opens(fx: &Outbox, menu: bool) -> bool {
        matches!(fx.nav, Some(crate::screens::Nav::Push(ref b))
            if matches!(**b, Screen::PadMenu(_)) == menu)
    }

    /// Two pads of one model share a key, and each is a card of its own: Right reaches the
    /// second, and OK opens the second's menu where the first has none.
    #[test]
    fn two_pads_of_one_key_are_two_cards() {
        let speaker = PadInfo {
            audio: true,
            ..pad("DualSense", false)
        };
        let pads = [pad("DualSense", false), speaker];
        assert_eq!(pads[0].key, pads[1].key);
        let ids = [Target::Pad(0), Target::Pad(1)].map(|t| target_id(t, &pads, &[]));
        assert_ne!(ids[0], ids[1], "two ids");
        let mut settings = Settings {
            pad_speaker: "pad".into(),
            ..Settings::default()
        };
        let library = crate::library::LibraryShared::default();
        let device = crate::screens::Device {
            platform: Platform::Web,
            ..crate::screens::Device::test()
        };
        let mut ctx = Ctx {
            pads: &pads,
            device: &device,
            ..Ctx::test(&mut settings, &library)
        };
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        let mut s = PlayersScreen::new();
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        let mut fx = Outbox::default();
        let first = s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(
            matches!(first, Some(MenuPulse::Boundary)),
            "the first has no menu here"
        );
        s.menu(MenuEvent::Move(MenuDir::Right), &mut ctx, &mut fx);
        assert!(
            matches!(s.focused(&ctx), Target::Pad(1)),
            "Right reaches the second"
        );
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(opens(&fx, true), "its speaker's menu");
    }

    /// OK, or a hold, on a pad the host can test or pulse opens its menu; Right reaches the
    /// next pad. The browser has neither, so OK thuds there.
    #[test]
    fn ok_or_a_hold_on_a_pad_opens_its_menu() {
        let pads = [pad("DualSense", true), pad("Edge", true)];
        let mut s = PlayersScreen::new();
        let out = drive(
            &mut s,
            Platform::Apple,
            &pads,
            &[
                MenuEvent::Confirm,
                MenuEvent::Move(MenuDir::Right),
                MenuEvent::Secondary,
            ],
        );
        assert!(opens(&out[0].0, true));
        assert!(opens(&out[2].0, true), "right reaches the next card");
        let mut s = PlayersScreen::new();
        let out = drive(
            &mut s,
            Platform::Android,
            &[pad("Adapter", false)],
            &[MenuEvent::Confirm],
        );
        assert!(
            opens(&out[0].0, true),
            "Android tests a pad it cannot pulse"
        );
        let mut s = PlayersScreen::new();
        let out = drive(
            &mut s,
            Platform::Web,
            &[pad("DualSense", true)],
            &[MenuEvent::Confirm],
        );
        assert!(out[0].0.nav.is_none() && out[0].0.cmds.is_empty());
        assert!(matches!(out[0].1, Some(MenuPulse::Boundary)));
    }

    /// Y offers Options on a card with a menu, and nothing where OK thuds.
    #[test]
    fn y_offers_options_where_a_card_has_a_menu() {
        let hints = |platform| {
            let mut s = PlayersScreen::new();
            drive(&mut s, platform, &[pad("DualSense", true)], &[]);
            let mut settings = Settings::default();
            let library = crate::library::LibraryShared::default();
            let device = crate::screens::Device {
                platform,
                ..crate::screens::Device::test()
            };
            let pads = [pad("DualSense", true)];
            let ctx = Ctx {
                pads: &pads,
                device: &device,
                ..Ctx::test(&mut settings, &library)
            };
            (s.hints(&ctx).into_iter())
                .map(|h| (h.key, h.label))
                .collect::<Vec<_>>()
        };
        let options = pf_l10n::console::console_hint_options().to_string();
        assert_eq!(hints(Platform::Apple), [(HintKey::Secondary, options)]);
        assert!(hints(Platform::Web).is_empty());
    }

    /// A pad this client plays audio on opens its menu on a desktop too, for the volume.
    #[test]
    fn a_pad_with_audio_opens_its_menu_on_a_desktop() {
        let mut dualsense = pad("DualSense", false);
        dualsense.audio = true;
        let mut s = PlayersScreen::new();
        let out = drive(
            &mut s,
            Platform::Desktop,
            &[dualsense],
            &[MenuEvent::Confirm],
        );
        assert!(opens(&out[0].0, true));
        assert!(matches!(out[0].1, Some(MenuPulse::Confirm)));
    }

    /// Right past the last pad lands on "Add a controller", then on the one card for every
    /// other device, which OK leaves alone; on Android the "Not showing?" card follows and opens
    /// the grants list. On a Mac, the others' card ends the row.
    #[test]
    fn right_from_the_cards_reaches_the_others_then_the_grants_card() {
        let pads = [pad("DualSense", true)];
        let mut s = PlayersScreen::new();
        s.others = vec![other("Keyboard", "keyboard"), other("Mouse", "mouse")];
        let right = MenuEvent::Move(MenuDir::Right);
        let out = drive(
            &mut s,
            Platform::Android,
            &pads,
            &[
                MenuEvent::Move(MenuDir::Up),
                right,
                right,
                MenuEvent::Confirm,
                right,
                MenuEvent::Confirm,
            ],
        );
        assert!(matches!(out[0].1, Some(MenuPulse::Boundary)));
        assert!(matches!(out[1].1, Some(MenuPulse::Move)), "onto Add");
        assert!(matches!(out[3].1, Some(MenuPulse::Boundary)), "others thud");
        assert!(out[5].0.cmds.is_empty());
        assert!(
            matches!(out[5].0.nav, Some(crate::screens::Nav::Push(ref b))
            if matches!(**b, Screen::Grants(_)))
        );
        let mut s = PlayersScreen::new();
        s.others = vec![other("Keyboard", "keyboard"), other("Mouse", "mouse")];
        let out = drive(&mut s, Platform::Apple, &pads, &[right, right, right]);
        assert!(matches!(out[1].1, Some(MenuPulse::Move)), "onto the others");
        assert!(
            matches!(out[2].1, Some(MenuPulse::Boundary)),
            "no card on a Mac"
        );
    }

    /// An iPad's row ends in "Not showing?" too: its foot names the switch, and OK opens the
    /// switch's screen. A Mac has no card.
    #[test]
    fn an_ipad_ends_its_row_in_the_switch_card() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let ipad = crate::screens::Device {
            platform: Platform::Apple,
            screen: Some(crate::shell::DeviceScreen {
                full: (2732, 2048),
                safe: (2732, 2048),
            }),
            ..crate::screens::Device::test()
        };
        let ctx = Ctx {
            device: &ipad,
            ..Ctx::test(&mut settings, &library)
        };
        assert_eq!(
            targets(&ctx, &[], &[]),
            vec![Target::NoPads, Target::Add, Target::Grants]
        );
        let foot = detail(Target::Grants, ctx.device, GlyphStyle::Remote).unwrap();
        assert!(foot.contains("Steam Controller 2 passthrough"), "{foot}");
        let mac = crate::screens::Device {
            screen: None,
            ..ipad.clone()
        };
        assert!(mac.pad_rows().is_empty());
        let mut fx = Outbox::default();
        assert!(matches!(
            PlayersScreen::new().activate(Target::Grants, &ctx, &mut fx),
            Some(MenuPulse::Confirm)
        ));
        assert!(matches!(fx.nav, Some(crate::screens::Nav::Push(ref b))
            if matches!(**b, Screen::Grants(_))));
    }

    /// Several other devices fold into one card named by count; one keeps its name.
    #[test]
    fn other_devices_fold_into_one_card() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let ctx = Ctx::test(&mut settings, &library);
        let mut s = PlayersScreen::new();
        s.others = vec![other("Keyboard", "keyboard"), other("Mouse", "mouse")];
        assert_eq!(
            targets(&ctx, &s.others, &[]),
            vec![Target::NoPads, Target::Add, Target::Others]
        );
        assert_eq!(
            s.announcement(&ctx).as_deref(),
            Some("No controller is connected")
        );
        assert!(
            s.facts(s.focused(&ctx), &ctx).is_some(),
            "the no-pads card explains itself under the row"
        );
        assert_eq!(
            others_lines(&s.others),
            (
                "2 other devices".to_string(),
                "Keyboard \u{b7} Mouse".to_string()
            )
        );
        s.others.pop();
        assert_eq!(
            others_lines(&s.others),
            ("Keyboard".to_string(), "Keyboard".to_string())
        );
        s.others[0].kind = "other".into();
        assert_eq!(
            others_lines(&s.others).1,
            "",
            "an unknown kind says nothing"
        );
    }

    #[test]
    fn with_no_pads_an_inert_card_stands_in() {
        let mut s = PlayersScreen::new();
        let out = drive(&mut s, Platform::Android, &[], &[MenuEvent::Confirm]);
        assert!(out[0].0.cmds.is_empty(), "the empty card does nothing");
        assert!(matches!(out[0].1, Some(MenuPulse::Boundary)));
    }

    /// A numbered controller on a link, `n` its player number.
    fn player(name: &str, n: Option<u8>, link: PadLink) -> PadInfo {
        PadInfo {
            id: format!("id-{name}"),
            number: n,
            link,
            ..pad(name, true)
        }
    }

    /// The text one frame of the board draws at 1280 × 800 on `platform`, with the card rects
    /// in row order.
    fn board(pads: &[PadInfo], platform: Platform) -> (Vec<crate::textprobe::Run>, Vec<Rect>) {
        let fonts = crate::theme::build_fonts().unwrap();
        let mut s = PlayersScreen::new();
        step(&mut s, platform, pads, &fonts, 1.0 / 60.0, &[]);
        crate::textprobe::begin();
        step(&mut s, platform, pads, &fonts, 1.0 / 60.0, &[]);
        let runs = crate::textprobe::end();
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let ctx = Ctx {
            pads,
            ..Ctx::test(&mut settings, &library)
        };
        let rects = (targets(&ctx, &s.others, &[]).iter())
            .filter_map(|t| s.tree.rect(target_id(*t, pads, &[])))
            .collect();
        (runs, rects)
    }

    /// `text` is drawn whole, inside the card `r`.
    fn on_card(runs: &[crate::textprobe::Run], text: &str, r: Rect) {
        let run = (runs.iter().find(|run| run.text == text))
            .unwrap_or_else(|| panic!("{text:?} is not drawn: {runs:?}"));
        assert!(
            run.x0 >= r.left && run.x1 <= r.right && run.y0 >= r.top && run.y1 <= r.bottom,
            "{run:?} leaves its card {r:?}"
        );
    }

    /// A live card: its number's tag, its name, and its link on the line under it. The host is
    /// told its own type, so the line does not say what it streams as.
    #[test]
    fn a_live_card_shows_its_number_and_link() {
        let pads = [player("DualSense", Some(1), PadLink::Bluetooth)];
        let (runs, rects) = board(&pads, Platform::Desktop);
        on_card(&runs, "1", rects[0]);
        on_card(&runs, "DualSense", rects[0]);
        on_card(&runs, "Bluetooth", rects[0]);
        assert!(!runs.iter().any(|r| r.text.starts_with("Streams as")));
        assert_eq!(card_state(&pads[0], Face::Live, 2), CardState::Live);
    }

    /// The card that acted last glows in its number's colour; the others stay live.
    #[test]
    fn the_acting_card_glows_in_its_colour() {
        let mut two = [
            player("DualSense", Some(1), PadLink::Usb),
            player("Xbox", Some(2), PadLink::Usb),
        ];
        two[1].acting = true;
        let blue = Tag::player(2).colour;
        assert_eq!(card_state(&two[1], Face::Live, 2), CardState::Acting(blue));
        assert_eq!(card_state(&two[0], Face::Live, 2), CardState::Live);
        assert_eq!(
            card_state(&two[1], Face::Live, 1),
            CardState::Live,
            "one player alone does not glow"
        );
        let (runs, rects) = board(&two, Platform::Desktop);
        on_card(&runs, "2", rects[1]);
    }

    /// A resting card has no number, its drawing dimmed, and says how to use it again. It
    /// follows every numbered card, whatever the list order.
    #[test]
    fn a_resting_card_follows_and_says_press_a_button() {
        let pads = [
            player("Steam Controller", None, PadLink::Usb),
            player("Xbox", Some(2), PadLink::Usb),
            player("DualSense", Some(1), PadLink::Usb),
        ];
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let ctx = Ctx {
            pads: &pads,
            ..Ctx::test(&mut settings, &library)
        };
        let order = targets(&ctx, &[], &[]);
        assert_eq!(
            order,
            [Target::Pad(2), Target::Pad(1), Target::Pad(0), Target::Add]
        );
        assert_eq!(face(&pads[0], false), Face::Resting);
        assert_eq!(card_state(&pads[0], Face::Resting, 2), CardState::Resting);
        let (runs, rects) = board(&pads, Platform::Desktop);
        on_card(&runs, "Press a button to use it", rects[2]);
        on_card(&runs, "Steam Controller", rects[2]);
    }

    /// A held card keeps its number and says how long the place waits, dimmed.
    #[test]
    fn a_held_card_counts_down_its_place() {
        let pads = [
            player("DualSense", Some(1), PadLink::Usb),
            PadInfo {
                held: Some(272),
                ..player("Xbox", Some(2), PadLink::Bluetooth)
            },
        ];
        assert_eq!(face(&pads[1], false), Face::Held(272));
        assert_eq!(card_state(&pads[1], Face::Held(272), 2), CardState::Held);
        let (runs, rects) = board(&pads, Platform::Desktop);
        on_card(&runs, "2", rects[1]);
        on_card(&runs, "Reconnecting \u{b7} place held 4:32", rects[1]);
    }

    /// A controller in use past the last wire pad says it is not in the game, with no tag. On
    /// the console the rules leave the mark off, and it rests.
    #[test]
    fn a_controller_past_the_last_wire_pad_says_it_is_not_in_the_game() {
        let mut pads = [
            player("DualSense", Some(16), PadLink::Usb),
            PadInfo {
                left_out: true,
                ..player("Xbox", None, PadLink::Bluetooth)
            },
        ];
        assert_eq!(face(&pads[1], false), Face::LeftOut);
        let (runs, rects) = board(&pads, Platform::Desktop);
        on_card(&runs, "Not in this game", rects[1]);
        pads[1].left_out = false;
        assert_eq!(face(&pads[1], false), Face::Resting);
        let (runs, _) = board(&pads, Platform::Desktop);
        assert!(!runs.iter().any(|r| r.text == "Not in this game"));
    }

    /// With every controller Steam's virtual one, each card keeps its number and says Steam
    /// sets the order.
    #[test]
    fn under_steam_every_card_says_steam_sets_the_order() {
        let steam = |name, n| PadInfo {
            steam_virtual: true,
            ..player(name, Some(n), PadLink::Unknown)
        };
        let pads = [steam("Steam Virtual Gamepad", 1), steam("Steam Pad 2", 2)];
        assert!(steam_in_front(&pads));
        assert!(!steam_in_front(&[]));
        let (runs, rects) = board(&pads, Platform::Desktop);
        for (i, r) in rects.iter().take(2).enumerate() {
            let number = (i + 1).to_string();
            on_card(&runs, &number, *r);
        }
        let said = runs.iter().filter(|r| r.text == "Steam sets the order");
        assert_eq!(said.count(), 2);
    }

    /// A low battery is a red part of the line; a type the settings force is said there too.
    #[test]
    fn a_card_line_says_a_low_battery_and_a_forced_type() {
        let mut p = player("Pro Controller", Some(3), PadLink::Bluetooth);
        p.pref = GamepadPref::SwitchPro;
        p.battery = Some(pf_client_core::menu_nav::PadBattery {
            percent: 12,
            charging: false,
        });
        let line = card_line(&p, Face::Live, p.pref);
        assert_eq!(
            line,
            [
                ("Bluetooth".to_string(), false),
                ("Battery low".to_string(), true)
            ]
        );
        let forced = card_line(&p, Face::Live, told_by(&p, Some(GamepadPref::DualSense)));
        assert_eq!(forced[1], ("Streams as DualSense".to_string(), false));
        p.battery = p.battery.map(|b| pf_client_core::menu_nav::PadBattery {
            charging: true,
            ..b
        });
        assert!(!battery_low(&p), "a charging controller is not low");
        p.link = PadLink::Unknown;
        let quiet = card_line(&p, Face::Live, p.pref);
        assert_eq!(quiet, [("Streams as Switch Pro".to_string(), false)]);
    }

    /// Where the host keeps no numbers, forwarded controllers are numbered in list order; a
    /// number the host sent stays, and one not forwarded gets none.
    #[test]
    fn without_rules_numbers_follow_the_list() {
        let mut pads = [
            pad("A", true),
            PadInfo {
                forwarded: false,
                ..pad("Joystick", true)
            },
            pad("B", true),
        ];
        number_in_list_order(&mut pads);
        let numbers: Vec<_> = pads.iter().map(|p| p.number).collect();
        assert_eq!(numbers, [Some(1), None, Some(2)]);
        let mut slots = [
            PadInfo {
                number: Some(2),
                ..pad("Slot 2", true)
            },
            pad("New", true),
        ];
        number_in_list_order(&mut slots);
        assert_eq!(slots.map(|p| p.number), [Some(2), Some(1)]);
        let rules = [Platform::Desktop, Platform::Android, Platform::Apple];
        for p in Platform::ALL {
            assert_eq!(p.facts().player_rules, rules.contains(&p), "{p:?}");
        }
    }

    /// The first controller alone says nothing; the second to come into use is named with its
    /// number, once. A battery that falls to the line says so once, and again only after it
    /// climbed back over it.
    #[test]
    fn a_notice_names_the_second_controller_and_a_low_battery() {
        let mut w = Watch::default();
        let one = [player("DualSense", Some(1), PadLink::Usb)];
        assert_eq!(w.step(&[], |_| true), None);
        assert_eq!(w.step(&one, |_| true), None, "one controller alone");
        let two = [one[0].clone(), player("Xbox", Some(2), PadLink::Usb)];
        let said = w.step(&two, |_| true);
        assert_eq!(said, Some(("Xbox is Player 2".to_string(), Some(2))));
        assert_eq!(w.step(&two, |_| true), None, "once");
        let mut low = two.clone();
        low[0].battery = Some(pf_client_core::menu_nav::PadBattery {
            percent: 20,
            charging: false,
        });
        let said = w.step(&low, |_| true);
        assert_eq!(
            said,
            Some(("DualSense's battery is low".to_string(), Some(1)))
        );
        assert_eq!(w.step(&low, |_| true), None, "once per fall");
        assert_eq!(w.step(&two, |_| true), None);
        assert!(
            w.step(&low, |_| true).is_some(),
            "a second fall says it again"
        );
        let mut primed = Watch::default();
        assert_eq!(
            primed.step(&two, |_| true),
            None,
            "already in use when the console opened"
        );
    }

    /// A device on `platform` whose session pairs as `pairs` says.
    fn device(platform: Platform, pairs: Pairs) -> crate::screens::Device {
        crate::screens::Device {
            platform,
            pairs,
            ..crate::screens::Device::test()
        }
    }

    fn found(id: &str, name: &str) -> FoundPad {
        FoundPad {
            id: id.into(),
            name: name.into(),
            pref: GamepadPref::SwitchPro,
        }
    }

    /// What [`board_on`] sees: the text drawn, the card rects in row order, and the outboxes.
    type Seen = (
        Vec<crate::textprobe::Run>,
        Vec<Rect>,
        Vec<(Outbox, Option<MenuPulse>)>,
    );

    /// The text of one frame on `device`, and the rect of each card in row order.
    fn board_on(
        s: &mut PlayersScreen,
        device: &crate::screens::Device,
        pads: &[PadInfo],
        evs: &[MenuEvent],
    ) -> Seen {
        let fonts = crate::theme::build_fonts().unwrap();
        frame(s, device, pads, &fonts, 1.0 / 60.0, &[]);
        let out = frame(s, device, pads, &fonts, 1.0 / 60.0, evs);
        crate::textprobe::begin();
        frame(s, device, pads, &fonts, 1.0 / 60.0, &[]);
        let runs = crate::textprobe::end();
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let ctx = Ctx {
            pads,
            device,
            ..Ctx::test(&mut settings, &library)
        };
        let rects = (targets(&ctx, &s.others, s.found()).iter())
            .filter_map(|t| s.tree.rect(target_id(*t, pads, s.found())))
            .collect();
        (runs, rects, out)
    }

    const OK: MenuEvent = MenuEvent::Confirm;
    const RIGHT: MenuEvent = MenuEvent::Move(MenuDir::Right);

    /// Every platform draws the Add card at the row's end, with the line its session earns:
    /// pairing here, or where to pair. The card says nothing of Bluetooth that it cannot do.
    #[test]
    fn every_platform_lays_out_its_add_card() {
        use pf_l10n::console as c;
        let cases = [
            (Pairs::Here, c::console_pad_add_line()),
            (Pairs::Elsewhere, c::console_pad_add_line_where()),
            (Pairs::Steam, c::console_pad_add_line_where()),
        ];
        for platform in Platform::ALL {
            for (pairs, line) in cases {
                let mut s = PlayersScreen::new();
                let (runs, rects, _) = board_on(&mut s, &device(platform, pairs), &[], &[]);
                let add = rects[1];
                on_card(&runs, c::console_pad_add_title(), add);
                on_card(&runs, line, add);
            }
        }
    }

    /// On a split board, at the Deck's quarter, the least quarter and 1080p, in en, de and fr,
    /// at every focus: the groups stand one gap apart, a heading stays between the column's left
    /// and a control gap before the side's right edge, and a heading that shows holds its side's
    /// name whole.
    #[test]
    fn side_headings_keep_to_their_room() {
        use crate::screens::map::{Plays, Split};
        use crate::widgets::heading::{width, Kind};
        use pf_client_core::sides::{Sides, Who};
        let fonts = crate::theme::build_fonts().unwrap();
        let device = device(Platform::Desktop, Pairs::Here);
        let mut sides = Sides::new(4);
        for pad in 1..=4 {
            sides.came_into_use(pad);
        }
        let ids: Vec<_> = std::iter::once(sides.keyboard())
            .chain([2, 3, 4].map(|p| sides.open(Who::Pad(p)).unwrap()))
            .collect();
        let plays = |host: &str, who: &str| Plays {
            host: host.into(),
            profile: Some(who.into()),
            ..Plays::default()
        };
        let pads: Vec<PadInfo> = (1..=4)
            .map(|n| PadInfo {
                id: n.to_string(),
                number: Some(n as u8),
                ..pad(&format!("Pad {n}"), true)
            })
            .collect();
        for lang in ["en", "de", "fr"] {
            pf_l10n::with_language(lang, || {
                let split = Split::of(&sides, ids[3], |s| {
                    (s == ids[0])
                        .then(|| plays("Battlestation", "Anna"))
                        .or_else(|| (s == ids[1]).then(|| plays("Living Room", "Ben")))
                });
                for (w, h, k) in [
                    (640.0, 400.0, 0.9),
                    (534.0, 450.0, 0.9),
                    (1920.0, 1080.0, 1.35),
                ] {
                    let mut settings = Settings::default();
                    let library = crate::library::LibraryShared::default();
                    let mut ctx = Ctx {
                        pads: &pads,
                        device: &device,
                        split: Some(&split),
                        ..Ctx::test(&mut settings, &library)
                    };
                    let (edge, at) = (ctx.ui.edge(k), format!("{lang} {w}x{h}"));
                    let rect = Rect::from_xywh(0.0, 88.0 * k as f32, w, h - 174.0 * k as f32);
                    let gap = (space::CONTROL_GAP * k) as f32;
                    let column = (edge as f32, w - gap);
                    let mut s = PlayersScreen::new();
                    let mut surface =
                        skia_safe::surfaces::raster_n32_premul((w as i32, h as i32)).unwrap();
                    let cards = targets(&ctx, &[], &[]);
                    let heads = group_heads(&ctx, &groups_of(&ctx, &cards));
                    assert_eq!(heads.len(), 4, "{at}");
                    let (mut drawn, mut scrolled) = (0, false);
                    let dot = dot_width(&fonts, k) as f32;
                    let mut rects: Vec<Rect> = Vec::new();
                    for step in 0..cards.len() * 8 {
                        if step % 8 == 7 {
                            // Focus on a card whose group and heading stand whole moves nothing.
                            let next = step / 8 + 1;
                            let whole = (heads.iter())
                                .find(|h| (h.first..=h.last).contains(&next))
                                .is_some_and(|h| {
                                    let (l, r) = (rects[h.first].left, rects[h.last].right);
                                    let full = l + head_width(&fonts, h, k).0 as f32;
                                    l >= edge as f32 && r.max(full) <= w - edge as f32
                                });
                            let before = s.tree.destination(strip());
                            s.menu(RIGHT, &mut ctx, &mut Outbox::default());
                            s.render(surface.canvas(), rect, k, 1.0 / 60.0, &fonts, &mut ctx);
                            if whole {
                                assert_eq!(s.tree.destination(strip()), before, "{at}: {next}");
                            }
                        }
                        s.render(surface.canvas(), rect, k, 1.0 / 60.0, &fonts, &mut ctx);
                        scrolled |= s.tree.offset(strip()) > 0.0;
                        rects = (cards.iter())
                            .map(|t| s.tree.rect(target_id(*t, &pads, &[])).unwrap())
                            .collect();
                        let gaps: Vec<f32> = (heads.iter().skip(1))
                            .map(|h| rects[h.first].left - rects[h.first - 1].right)
                            .collect();
                        assert!(
                            gaps.windows(2).all(|g| (g[0] - g[1]).abs() < 0.01),
                            "{at}: {gaps:?}"
                        );
                        for h in &heads {
                            let Some(r) = s.tree.rect(head_id(h.first)) else {
                                continue;
                            };
                            drawn += 1;
                            assert!(
                                r.left >= column.0 - 0.01 && r.right <= column.1 + 0.01,
                                "{at}: {r:?}"
                            );
                            let name = width(&fonts, Kind::Band, false, h.title, k) as f32;
                            assert!(r.width() >= name - 0.01, "{at}: {} in {r:?}", h.title);
                            // A note shows at least half of itself, or the dot alone, or nothing.
                            let note = r.width() - name - gap;
                            let full = head_width(&fonts, h, k).1 as f32;
                            assert!(
                                note <= dot + 0.01 || note >= full / 2.0 - 0.01,
                                "{at}: {} note {note} of {full}",
                                h.title
                            );
                        }
                    }
                    assert!(drawn >= cards.len() * 8, "{at}: {drawn} headings");
                    // The quarters are narrower than the row: the walk scrolls the board.
                    assert!(scrolled || w > 1000.0, "{at}: never scrolled");
                }
            });
        }
    }

    /// In a short side the cards give way to the line under the row, and every board on one
    /// device keeps one height: the line the device's "Not showing?" card would show is room
    /// the row keeps whether that card stands, and whatever is focused.
    #[test]
    fn a_short_board_keeps_one_row_height() {
        let fonts = crate::theme::build_fonts().unwrap();
        let height = |platform, pads: &[PadInfo], right: usize| {
            let device = device(platform, Pairs::Here);
            let mut settings = Settings::default();
            let library = crate::library::LibraryShared::default();
            let mut ctx = Ctx {
                pads,
                device: &device,
                ..Ctx::test(&mut settings, &library)
            };
            let mut s = PlayersScreen::new();
            let mut surface = skia_safe::surfaces::raster_n32_premul((711, 444)).unwrap();
            let rect = Rect::from_xywh(0.0, 88.0, 711.0, 270.0);
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
            for _ in 0..right {
                s.menu(RIGHT, &mut ctx, &mut Outbox::default());
            }
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
            let add = s.tree.rect(target_id(Target::Add, pads, &[])).unwrap();
            add.height()
        };
        let two = [pad("DualSense", true), pad("Edge", true)];
        let first = height(Platform::Desktop, &two, 0);
        assert!(first < CARD as f32, "the card gives way: {first}");
        assert_eq!(height(Platform::Desktop, &two, 2), first, "focus on Add");
        assert_eq!(
            height(Platform::Android, &two, 3),
            first,
            "the grants card focused"
        );
        assert_eq!(height(Platform::Desktop, &[], 0), first, "no controller");
    }

    /// Before OK, the Add card says a search can slow the other game while another side plays,
    /// inside the card. A side that shows the console says nothing, nor does one side alone.
    #[test]
    fn the_add_card_warns_while_another_side_plays() {
        use crate::screens::map::{Plays, Split};
        use pf_client_core::sides::{Sides, Who};
        let warn = pf_l10n::console::console_pad_add_slows_others();
        let mut sides = Sides::new(4);
        let left = sides.keyboard();
        let right = sides.open(Who::Pad(2)).unwrap();
        let alone = Sides::new(4);
        let fonts = crate::theme::build_fonts().unwrap();
        let device = device(Platform::Desktop, Pairs::Here);
        let drawn = |sides: &Sides, this, plays: bool| {
            let split = Split::of(sides, this, |s| (plays && s != this).then(Plays::default));
            let mut settings = Settings::default();
            let library = crate::library::LibraryShared::default();
            let mut ctx = Ctx {
                device: &device,
                split: Some(&split),
                ..Ctx::test(&mut settings, &library)
            };
            let mut s = PlayersScreen::new();
            let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
            let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
            crate::textprobe::begin();
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
            let runs = crate::textprobe::end();
            let add = s
                .tree
                .rect(target_id(Target::Add, &[], &[]))
                .expect("the Add card");
            (runs, add)
        };
        let (runs, add) = drawn(&sides, right, true);
        on_card(&runs, warn, add);
        for (sides, this, plays) in [(&sides, right, false), (&alone, left, true)] {
            let (runs, _) = drawn(sides, this, plays);
            assert!(!runs.iter().any(|r| r.text == warn), "{this:?} {plays}");
        }
    }

    /// OK on the card where the console does not pair says where, in the platform's words, and
    /// on Android opens the system's Bluetooth settings too; where the console pairs, the card
    /// opens and Back closes it before it leaves.
    #[test]
    fn ok_on_add_says_where_or_opens_the_search() {
        use pf_l10n::console as c;
        let go = [RIGHT, OK];
        let said = |platform, pairs| {
            let mut s = PlayersScreen::new();
            let (_, _, out) = board_on(&mut s, &device(platform, pairs), &[], &go);
            assert!(!s.scan_wanted());
            let cmds: Vec<String> = (out[1].0.cmds.iter())
                .map(|c| match c {
                    ConsoleCmd::PadAction { action, .. } => action.clone(),
                    other => format!("{other:?}"),
                })
                .collect();
            (out[1].0.toast.clone(), cmds)
        };
        let (settings, controllers) = (
            c::console_pad_add_where_settings(),
            c::console_pad_add_where_controllers(),
        );
        let consoles = [Platform::Ps5, Platform::Switch];
        for platform in Platform::ALL {
            let want = if consoles.contains(&platform) {
                controllers
            } else {
                settings
            };
            let opens = (platform == Platform::Android).then(|| "bluetooth_settings".to_owned());
            assert_eq!(
                said(platform, Pairs::Elsewhere),
                (Some(want.into()), opens.into_iter().collect())
            );
        }
        let steam = said(Platform::Desktop, Pairs::Steam);
        assert_eq!(steam.0.as_deref(), Some(c::console_pad_add_where_steam()));

        let mut s = PlayersScreen::new();
        let dev = device(Platform::Desktop, Pairs::Here);
        let (_, _, out) = board_on(&mut s, &dev, &[], &go);
        assert!(out[1].0.toast.is_none() && out[1].0.cmds.is_empty());
        assert!(s.scan_wanted(), "the card opened and searches");
        let fonts = crate::theme::build_fonts().unwrap();
        let back = frame(&mut s, &dev, &[], &fonts, 0.0, &[MenuEvent::Back]);
        assert!(
            back[0].0.nav.is_none() && !s.scan_wanted(),
            "Back closes the card first"
        );
        let back = frame(&mut s, &dev, &[], &fonts, 0.0, &[MenuEvent::Back]);
        assert!(matches!(back[0].0.nav, Some(crate::screens::Nav::Pop)));
    }

    /// The open card with nothing found, one found and several: the searching card lists how to
    /// pair each family, and each found controller is a card of its own with its name.
    #[test]
    fn the_add_card_lists_what_the_search_finds() {
        use pf_l10n::console as c;
        let dev = device(Platform::Desktop, Pairs::Here);
        let pads = [player("DualSense", Some(1), PadLink::Usb)];
        let open = [RIGHT, OK];
        for names in [
            &[][..],
            &["Pro Controller"],
            &["Pro Controller", "Xbox Wireless", "8BitDo"],
        ] {
            let mut s = PlayersScreen::new();
            s.bluetooth.adapter = BtAdapter::Searching;
            s.bluetooth.found = (names.iter().enumerate())
                .map(|(i, n)| found(&format!("{i:016x}"), n))
                .collect();
            let (_, _, _) = board_on(&mut s, &dev, &pads, &open);
            let (runs, rects, _) = board_on(&mut s, &dev, &pads, &[]);
            assert_eq!(rects.len(), 1 + names.len() + 1, "pads, found, Add");
            for (i, name) in names.iter().enumerate() {
                on_card(&runs, name, rects[1 + i]);
                let n = names.len();
                assert!(
                    n == 0
                        || runs
                            .iter()
                            .any(|r| r.text == c::console_pad_add_found_line())
                );
            }
            let add = rects[1 + names.len()];
            on_card(&runs, c::console_pad_add_searching(), add);
            on_card(&runs, c::console_pad_add_searching_line(), add);
            for line in add::howto() {
                assert!(runs
                    .iter()
                    .any(|r| line.starts_with(&r.text) || r.text == line));
            }
        }
    }

    /// OK on a found controller asks the session to pair it by its token, shows how far the pair
    /// got, takes no second pair while one runs and lets a failed one be asked again. The
    /// foot says the number it will take.
    #[test]
    fn pairing_a_found_controller_follows_its_steps() {
        use pf_l10n::console as c;
        let dev = device(Platform::Desktop, Pairs::Here);
        let pads = [player("DualSense", Some(1), PadLink::Usb)];
        let mut s = PlayersScreen::new();
        s.bluetooth.adapter = BtAdapter::Searching;
        s.bluetooth.found = vec![found("00000000000000aa", "Pro Controller")];
        board_on(&mut s, &dev, &pads, &[RIGHT, OK]);
        // Left of Add is the found card.
        let (_, _, out) = board_on(&mut s, &dev, &pads, &[MenuEvent::Move(MenuDir::Left)]);
        assert!(matches!(out[0].1, Some(MenuPulse::Move)));
        let fonts = crate::theme::build_fonts().unwrap();
        let mut ctx_settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let ctx = Ctx {
            pads: &pads,
            device: &dev,
            ..Ctx::test(&mut ctx_settings, &library)
        };
        assert_eq!(
            s.facts(s.focused(&ctx), &ctx).as_deref(),
            Some(c::console_pad_add_next(2).as_str())
        );
        let ask = frame(&mut s, &dev, &pads, &fonts, 0.0, &[OK]);
        assert_eq!(
            ask[0].0.cmds,
            vec![PadAction::Pair.command("00000000000000aa")]
        );
        for (step, said) in [
            (BtStep::Pairing, c::console_pad_add_pairing()),
            (BtStep::Connecting, c::console_pad_add_connecting()),
            (BtStep::Done, c::console_pad_add_paired()),
        ] {
            s.bluetooth.pair = Some(("00000000000000aa".into(), step));
            let (runs, rects, out) = board_on(&mut s, &dev, &pads, &[OK]);
            on_card(&runs, said, rects[1]);
            let busy = matches!(step, BtStep::Pairing | BtStep::Connecting);
            assert_eq!(out[0].0.cmds.is_empty(), busy, "{step:?}");
        }
        s.bluetooth.pair = Some(("00000000000000aa".into(), BtStep::Failed));
        let (runs, rects, out) = board_on(&mut s, &dev, &pads, &[OK]);
        on_card(&runs, c::console_pad_add_found_line(), rects[1]);
        assert_eq!(out[0].0.cmds.len(), 1, "a failed pair can be asked again");
    }

    /// Each state the adapter can be in says so on the card, and OK does what the card offers:
    /// switch it on, search again after the search ran out, nothing otherwise.
    #[test]
    fn the_add_card_says_what_the_adapter_is_doing() {
        use pf_l10n::console as c;
        let dev = device(Platform::Desktop, Pairs::Here);
        let fonts = crate::theme::build_fonts().unwrap();
        let cases = [
            (
                BtAdapter::Off,
                c::console_pad_add_off(),
                c::console_pad_add_off_line(),
            ),
            (
                BtAdapter::NoAdapter,
                c::console_pad_add_no_adapter(),
                c::console_pad_add_no_adapter_line(),
            ),
            (
                BtAdapter::Blocked,
                c::console_pad_add_blocked(),
                c::console_pad_add_blocked_line(),
            ),
        ];
        for (adapter, title, line) in cases {
            let mut s = PlayersScreen::new();
            s.bluetooth.adapter = adapter;
            let (_, _, _) = board_on(&mut s, &dev, &[], &[RIGHT, OK]);
            let (runs, rects, out) = board_on(&mut s, &dev, &[], &[OK]);
            on_card(&runs, title, rects[1]);
            on_card(&runs, line, rects[1]);
            let cmds = &out[0].0.cmds;
            match adapter {
                BtAdapter::Off => assert_eq!(cmds, &vec![PadAction::PowerOn.command("")]),
                _ => assert!(cmds.is_empty(), "{adapter:?}"),
            }
        }
        // A search that ran and stopped: the card says so, and OK stops it and starts over.
        let mut s = PlayersScreen::new();
        s.bluetooth.adapter = BtAdapter::Searching;
        board_on(&mut s, &dev, &[], &[RIGHT, OK]);
        s.bluetooth.adapter = BtAdapter::On;
        let (runs, rects, _) = board_on(&mut s, &dev, &[], &[]);
        on_card(&runs, c::console_pad_add_ended(), rects[1]);
        on_card(&runs, c::console_pad_add_ended_line(), rects[1]);
        assert!(!s.scan_wanted(), "an ended search is not renewed");
        let out = frame(&mut s, &dev, &[], &fonts, 0.0, &[OK]);
        assert_eq!(out[0].0.cmds, vec![PadAction::ScanStop.command("")]);
        assert!(s.scan_wanted());
        let mut ctx_settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let ctx = Ctx {
            device: &dev,
            ..Ctx::test(&mut ctx_settings, &library)
        };
        s.bluetooth.adapter = BtAdapter::Blocked;
        assert_eq!(
            s.facts(s.focused(&ctx), &ctx).as_deref(),
            Some(c::console_pad_add_blocked_detail())
        );
    }

    /// The search and pair commands are pad actions, so they cross every bridge in the shape
    /// the vectors already pin; each id is its own, and a pair names its controller by `pad`.
    #[test]
    fn the_search_commands_keep_the_pad_action_shape() {
        let all = [
            PadAction::Rumble,
            PadAction::Step,
            PadAction::Identify,
            PadAction::Forget,
            PadAction::TurnOff,
            PadAction::Scan,
            PadAction::ScanStop,
            PadAction::Pair,
            PadAction::PowerOn,
            PadAction::Sc2Bluetooth,
            PadAction::Sc2Usb,
            PadAction::DsUsb,
            PadAction::DsHaptics,
        ];
        let mut ids: Vec<&str> = all.iter().map(|a| a.id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len(), "one id each");
        let cmd = PadAction::Pair.command("00000000000000aa");
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(
            json,
            r#"{"PadAction":{"action":"pair","pad_key":"","pad":"00000000000000aa","to":null}}"#
        );
        assert_eq!(serde_json::from_str::<ConsoleCmd>(&json).unwrap(), cmd);
    }
}
