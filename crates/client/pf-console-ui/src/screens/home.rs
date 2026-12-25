//! Console home: a row of host cards plus trailing Add Host and Rescan actions, and an
//! update tile while a newer version of this app is on offer; the focused card's verbs under
//! the row, and under those the focused host's games.
//!
//! Every card and verb is a focus target in one [`el::Tree`], so the plate travels from
//! card to verb. The row keeps the focused card on the shared margin until its end reaches
//! the screen's. OK connects, wakes, or pairs; Down reaches the verbs (Games, Connect
//! with…, who plays, Wake, Details…), then the games; Y (OK held on a remote) opens the
//! card's menu; X jumps to Settings; Up from the row, or B, is the tab strip's.
//!
//! The games are the Games tab's grid for that host ([`LibraryScreen::embedded`]). The
//! shell fetches them once the row settles on a paired, online host. With focus in them
//! the row and verbs slide up out of the way; Up from their top row returns to the verbs.
//!
//! Discovery churns the list; focus follows the tile key, not the index. A press on
//! another card only focuses it; a second press connects. Pin with the tests in this
//! module: key-follow, confirm routing, verbs, pinned-card preset, trailing Add Host.

use crate::anim::{entrances, Entrance, EntranceAt, Spring};
use crate::anim::{BUMP_C, BUMP_K, BUMP_V, ENTER_RISE, ENTER_SCALE, SPRING_C, SPRING_K};
use crate::el::{Axis, El, Group, Id, Tree};
use crate::glyphs::{Hint, HintKey};
use crate::grid::{step_cursor, StepResult};
use crate::model::{ConsoleCmd, HostRow};
use crate::pointer::{Pointer, PointerKind};
use crate::screens::card_menu::{Action, CardMenu};
use crate::screens::library::LibraryScreen;
use crate::screens::profiles::ProfilesScreen;
use crate::screens::{ConnectIntent, Ctx, Outbox, Screen, ScreenView};
use crate::theme::{
    card, corner, fill, space, stroke, CardState, Fonts, Frame, PanelStroke, Tone, Type, ACCENT,
    HALF_CAP, W,
};
use crate::widgets::avatar::{draw_badge, draw_pick, BADGE, BADGE_CORNER};
use crate::widgets::heading::{self, Kind};
use crate::widgets::{Look, Pill, Size};
use pf_client_core::host_status::{Status, Tile};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use skia_safe::{Canvas, Color4f, PathBuilder, RRect, Rect};
use std::borrow::Cow;

const TILE_W: f64 = 340.0;
/// A card's inset round its badge, the same on the badge's three free sides.
const PAD: f64 = space::CARD_INSET;
/// A card is its badge and the inset above and below it.
const TILE_H: f64 = BADGE + 2.0 * PAD;
/// The card's corners: the badge's nested at the inset, so the curves run parallel.
const TILE_CORNER: f64 = corner::nest(corner::BLOCK, PAD);
/// The name and the line under it, baselines from the card's centre. Both stand inside the
/// badge's height, so a taller text block never pushes the badge off its inset.
const NAME: Type = Type::NAME;
const LINE: Type = Type::STRONG;
const NAME_BASE: f64 = -3.0;
const LINE_BASE: f64 = 20.0;
/// The preset chip at the end of a card's line: its name, Bold on a pinned card, and its
/// height. A badge pill is 19 high with 11 SemiBold; the chip keeps its own numbers.
const CHIP_TEXT: Type = Type {
    size: 12.0,
    weight: W::SemiBold,
};
const CHIP_PINNED: Type = Type {
    weight: W::Bold,
    ..CHIP_TEXT
};
const CHIP_H: f64 = 20.0;
/// The chip's air, its dot as a share of its text, and the gap after the dot.
const CHIP_AIR: f64 = 7.0;
const CHIP_DOT: f64 = 0.55;
const CHIP_DOT_GAP: f64 = 5.0;
/// How much of the preset's colour washes under the chip, on a pinned card and on a binding.
const CHIP_WASH_PINNED: f32 = 0.24;
const CHIP_WASH: f32 = 0.12;
/// The room the sentence before the chip always keeps.
const SENTENCE_MIN: f64 = 48.0;
/// The default host's star after its name.
const STAR: f64 = 16.0;
/// How much the focused card grows over its neighbours.
const FOCUS_LIFT: f64 = 0.04;
/// Air above the row: the plate's outset and a breath.
const ROW_AIR: f64 = 16.0;
/// The air above the verbs.
const VERB_AIR: f64 = 16.0;
/// Air between the verbs and the games: a section break, wider than the air in the row.
const GAMES_AIR: f64 = space::CARD_GAP;

/// Air over the row for a group's caption, when the hosts are grouped.
const GROUP_AIR: f64 = 24.0;
/// A trailing action's badge: the strength of its face and of its outline.
const ACTION_FACE: f32 = 0.14;
const ACTION_EDGE: f32 = 0.35;

// The device's host order, shared with the desktop shell through one settings file.
pub(crate) use pf_client_core::host_order::arrange;
use pf_client_core::host_order::{group_of, grouping};
pub(crate) use pf_client_core::host_order::{
    HOST_GROUPINGS, HOST_GROUPING_KEY, HOST_SORTS, HOST_SORT_KEY,
};

/// A pinned card goes with the preset it connects with, the host's own card with its binding.
impl pf_client_core::host_order::Arrangeable for HostRow {
    fn name(&self) -> &str {
        &self.name
    }
    fn online(&self) -> bool {
        self.online
    }
    fn last_used(&self) -> Option<u64> {
        self.last_used
    }
    fn preset_name(&self) -> Option<&str> {
        self.pin
            .as_ref()
            .or(self.bound_preset.as_ref())
            .map(|p| p.name.as_str())
    }
}

/// Sentinel. Host keys are fingerprints or `addr:port`; neither starts with `\0`.
const ADD_KEY: &str = "\0add";
/// Sentinel for the trailing Rescan tile; same `\0` prefix as [`ADD_KEY`].
const SCAN_KEY: &str = "\0scan";
/// Sentinel for the update tile after Rescan.
const UPDATE_KEY: &str = "\0update";

/// Do not use `hosts.get(i)`: `None` is every trailing action.
enum Slot<'h> {
    Host(&'h HostRow),
    AddHost,
    /// Re-run discovery. A pad has no pull-to-refresh.
    Rescan,
    /// Opens the update screen. Only a row that holds the tile reaches past Rescan.
    Update,
}

fn slot_at(i: usize, hosts: &[HostRow]) -> Slot<'_> {
    match hosts.get(i) {
        Some(h) => Slot::Host(h),
        None if i == hosts.len() => Slot::AddHost,
        None if i == hosts.len() + 1 => Slot::Rescan,
        None => Slot::Update,
    }
}

/// The version the update tile offers: a check found it, Later did not set it aside, and no
/// stream runs.
fn offer<'c>(ctx: &'c Ctx) -> Option<&'c str> {
    let u = (ctx.device.update.as_ref()).filter(|u| u.notice && !ctx.streaming)?;
    u.offer.as_ref().map(|o| o.version.as_str())
}

/// What OK does on a tile. The press and the legend's word for it both read [`on_ok`].
enum OnOk<'h> {
    Add,
    Rescan,
    Update,
    Pair(&'h HostRow),
    /// This device's own host has nothing to stream: OK opens its games.
    Games,
    /// The host's invite ended, so nothing connects: its details remove it.
    Details(&'h HostRow),
    /// Wake first; the overlay connects once the host answers.
    WakeConnect(&'h HostRow),
    /// Dial even when the pips say offline: a routed or VPN host can miss mDNS and still
    /// answer.
    Connect(&'h HostRow),
}

fn on_ok<'h>(slot: &Slot<'h>) -> OnOk<'h> {
    match *slot {
        Slot::AddHost => OnOk::Add,
        Slot::Rescan => OnOk::Rescan,
        Slot::Update => OnOk::Update,
        Slot::Host(h) if !h.paired => OnOk::Pair(h),
        Slot::Host(h) if h.local => OnOk::Games,
        Slot::Host(h) if h.invite_ended == Some(true) => OnOk::Details(h),
        Slot::Host(h) if h.wakes_on_ok() => OnOk::WakeConnect(h),
        Slot::Host(h) => OnOk::Connect(h),
    }
}

/// What a card offers besides OK, each one press away under it, declared in the order the
/// buttons stand.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Verb {
    Pair,
    /// Save a found host.
    AddHost,
    Games,
    ConnectWith,
    /// Who plays: the remembered profile, or Who's playing? where each connect asks.
    Profile,
    Wake,
    Details,
}

impl Verb {
    fn label(self, h: &HostRow) -> String {
        match self {
            Verb::Pair => pf_l10n::console::console_card_pair().into(),
            Verb::AddHost => pf_l10n::console::console_card_add_host().into(),
            Verb::Games => pf_l10n::console::console_verb_games().into(),
            Verb::ConnectWith => pf_l10n::console::console_card_connect_with().into(),
            Verb::Profile => match h.remembered() {
                Some(p) => pf_l10n::client::hostcard_playing_as(&p.display_name),
                None => pf_l10n::console::console_verb_whos_playing().into(),
            },
            Verb::Wake => pf_l10n::console::console_verb_wake().into(),
            Verb::Details => pf_l10n::console::console_verb_details().into(),
        }
    }

    /// The button a row of the card's hold menu stands for. The hold's Browse games is
    /// Games here, which opens the Games tab, not the games under the row. The rest of the
    /// hold has no button.
    fn of(a: Action) -> Option<Verb> {
        Some(match a {
            Action::Pair => Verb::Pair,
            Action::AddHost => Verb::AddHost,
            Action::Browse => Verb::Games,
            Action::ConnectWith => Verb::ConnectWith,
            Action::SwitchProfile => Verb::Profile,
            Action::Wake => Verb::Wake,
            Action::Details => Verb::Details,
            _ => return None,
        })
    }
}

/// The verbs under a card: the rows of its hold menu that have a button. The action tiles
/// have none: OK is all they do. Home keeps apart from the hold where the filter below
/// says, and reads a pinned card as its host's own card.
fn verbs(slot: &Slot<'_>, ctx: &Ctx) -> Vec<Verb> {
    let Slot::Host(h) = slot else {
        return Vec::new();
    };
    let own = HostRow {
        pin: None,
        ..(*h).clone()
    };
    let hold = CardMenu::for_host(&own).actions(ctx.store, ctx.profiles, ctx.device);
    let mut v: Vec<Verb> = (hold.into_iter().filter_map(Verb::of))
        // A host that does not answer has no games or stream to offer here; one that is
        // not paired has no Wake.
        .filter(|v| match v {
            Verb::Games | Verb::ConnectWith | Verb::Profile => h.online,
            Verb::Wake => h.paired,
            Verb::Pair | Verb::AddHost | Verb::Details => true,
        })
        .collect();
    v.sort();
    v
}

fn verb_id(i: usize) -> Id {
    Id::new("verb", i)
}

fn run_verb(verb: Verb, h: &HostRow, ctx: &mut Ctx, fx: &mut Outbox) {
    match verb {
        Verb::Pair => fx.push(Screen::Pair(super::pair::PairScreen::new(
            h,
            &ctx.device.name,
            super::pair::Offer::Any,
        ))),
        Verb::AddHost => super::card_menu::save_host(h, fx),
        Verb::Games => fx.tab = Some(crate::shell::Tab::Games),
        Verb::ConnectWith => fx.push(Screen::CardMenu(CardMenu::connect_with(h))),
        Verb::Profile => {
            if let Some(s) = ProfilesScreen::switch(h, ctx.profiles) {
                let screen = s.opened(h, fx);
                fx.push(screen);
            }
        }
        // The button stays on screen, so it says the host is waking; the hold's Wake closes.
        Verb::Wake => {
            fx.cmds.push(ConsoleCmd::wake(&h.key, false));
            fx.toast = Some(pf_l10n::client::dial_waking(&h.name));
        }
        Verb::Details => fx.push(Screen::CardMenu(CardMenu::host_details(h))),
    }
}

pub(crate) struct HomeScreen {
    cursor: i32,
    anim: Spring,
    bump: Spring,
    /// Last-seen tile keys. Discovery churns the list; focus follows the key.
    keys: Vec<String>,
    /// Tiles at their drawn size, lift and entrance included, culled ones too: a direction
    /// reaches past the edge, and a pointer hits the card as drawn, not its neighbour's.
    tree: Tree,
    /// Mount entrance. `None` until the first frame (no clock in the constructor)
    /// and again once finished. [`Self::entrance_armed`] stops it re-arming.
    entrance: Option<Entrance>,
    entrance_armed: bool,
    /// The focused host's games; the shell sets it ([`Self::wants_shelf`]).
    shelf: Option<Box<LibraryScreen>>,
    /// Focus is in the games, not the row.
    below: bool,
    /// Browse games asked for the games; focus goes down once they have titles.
    browse: bool,
    /// Where the games were last drawn, for the pointer.
    shelf_rect: Rect,
    /// Focus is on the focused card's verb `i`, not the card.
    verb: Option<usize>,
    /// How far the row and verbs have slid up for the games, px.
    page: Spring,
    /// A scroll handed focus back to the row: a pointer resting on the games leaves it
    /// there until it moves off them.
    scrolled_up: bool,
}

impl HomeScreen {
    pub(crate) fn new() -> HomeScreen {
        HomeScreen {
            cursor: 0,
            anim: Spring::rest(0.0),
            bump: Spring::rest(0.0),
            keys: Vec::new(),
            tree: Tree::new(),
            entrance: None,
            entrance_armed: false,
            shelf: None,
            below: false,
            browse: false,
            shelf_rect: Rect::new_empty(),
            verb: None,
            page: Spring::rest(0.0),
            scrolled_up: false,
        }
    }

    /// The host whose games the row wants now: the focused one once the carousel rests
    /// on it, when paired, saved and online, and when `library_host` (the host of the fetch
    /// the shared list answers) is not already its. A sleeping host is left alone: a fetch
    /// wakes it.
    pub(crate) fn wants_shelf<'h>(
        &self,
        hosts: &'h [HostRow],
        library_host: &str,
    ) -> Option<&'h HostRow> {
        let h = self.focused(hosts)?;
        let settled = (self.anim.pos - f64::from(self.cursor)).abs() < 0.05;
        let current =
            self.shelf.as_ref().is_some_and(|s| s.shelf_of(h)) && library_host == h.fp_hex;
        (settled && h.paired && h.saved && h.online && !current).then_some(h)
    }

    pub(crate) fn set_shelf(&mut self, shelf: LibraryScreen) {
        self.shelf = Some(Box::new(shelf));
        self.below = false;
    }

    /// The embedded games, focused or not: the warm-up fills them.
    pub(crate) fn shelf_mut(&mut self) -> Option<&mut LibraryScreen> {
        self.shelf.as_deref_mut()
    }

    /// The games the focus is in, for the launch hold and the running refresh.
    pub(crate) fn shelf(&self) -> Option<&LibraryScreen> {
        self.shelf.as_deref().filter(|_| self.below)
    }

    /// Browse games from the card's menu. `false` when there will be no games here to
    /// browse: an offline or unpaired card.
    pub(crate) fn browse(&mut self, hosts: &[HostRow]) -> bool {
        self.browse = self.focused(hosts).is_some_and(|h| h.paired && h.online);
        self.browse
    }

    /// The games drawn under the row: the focused card's.
    fn shelf_live(&self, hosts: &[HostRow]) -> bool {
        let focused = self.focused(hosts);
        (self.shelf.as_ref()).is_some_and(|s| focused.is_some_and(|h| s.shelf_of(h)))
    }

    /// Hand focus down to the games, if they have titles.
    fn go_below(&mut self, hosts: &[HostRow]) -> Option<MenuPulse> {
        if !self.shelf_live(hosts) {
            return Some(MenuPulse::Boundary);
        }
        let shelf = self.shelf.as_mut()?;
        if !shelf.has_titles() {
            return Some(MenuPulse::Boundary);
        }
        shelf.set_quiet(false);
        self.below = true;
        self.browse = false;
        self.verb = None;
        Some(MenuPulse::Move)
    }

    /// Out of the games: to the first verb, where Down came from, or to the card.
    fn go_up(&mut self, to_verbs: bool) {
        self.below = false;
        self.verb = to_verbs.then_some(0);
        if let Some(shelf) = self.shelf.as_mut() {
            shelf.set_quiet(true);
        }
    }

    /// Focus follows the tile key, not the index. `update` holds the update tile.
    fn reconcile(&mut self, hosts: &[HostRow], update: bool) {
        let keys: Vec<String> = hosts
            .iter()
            .map(|h| h.key.clone())
            .chain([ADD_KEY.to_string(), SCAN_KEY.to_string()])
            .chain(update.then(|| UPDATE_KEY.to_string()))
            .collect();
        if keys != self.keys {
            let followed = self
                .keys
                .get(self.cursor as usize)
                .and_then(|old| keys.iter().position(|k| k == old));
            self.cursor = followed.unwrap_or(self.cursor as usize).min(keys.len() - 1) as i32;
            // Leave the spring; render chases the new cursor so the strip animates.
            self.keys = keys;
        }
    }

    fn focused<'h>(&self, hosts: &'h [HostRow]) -> Option<&'h HostRow> {
        hosts.get(self.cursor as usize)
    }

    /// The focused tile's key: a host's, or an action tile's sentinel.
    pub(crate) fn focused_key(&self) -> Option<&str> {
        self.keys
            .get(self.cursor.max(0) as usize)
            .map(String::as_str)
    }

    #[cfg(test)]
    pub(crate) fn on_add_tile_for_test(&self) -> bool {
        self.focused_key() == Some(ADD_KEY)
    }

    fn slot<'h>(&self, hosts: &'h [HostRow]) -> Slot<'h> {
        slot_at(self.cursor.max(0) as usize, hosts)
    }

    fn tile_id(key: &str) -> Id {
        Id::new(key, 0)
    }

    fn index_of(&self, id: Id) -> Option<usize> {
        self.keys.iter().position(|k| Self::tile_id(k) == id)
    }

    /// Left or Right through the tree. With no rects yet, or at an end, the index step
    /// moves or bumps.
    fn travel(&mut self, dir: MenuDir, len: usize) -> Option<MenuPulse> {
        self.browse = false;
        self.verb = None;
        let focused = self
            .keys
            .get(self.cursor.max(0) as usize)
            .map(|k| Self::tile_id(k));
        self.tree.set_focus(focused);
        match self.tree.move_focus(dir).and_then(|id| self.index_of(id)) {
            Some(i) => {
                self.cursor = i as i32;
                Some(MenuPulse::Move)
            }
            None => self.step(if dir == MenuDir::Left { -1 } else { 1 }, len, false),
        }
    }

    /// The painted card under `p`, by key: discovery can reorder the row between draw and
    /// press.
    fn pick(&self, p: Pointer, len: usize) -> Option<usize> {
        let i = self.index_of(self.tree.hit(p.x as f32, p.y as f32)?)?;
        (i < len).then_some(i)
    }

    fn step(&mut self, delta: i32, len: usize, clamp: bool) -> Option<MenuPulse> {
        self.verb = None;
        match step_cursor(self.cursor, len, delta, clamp) {
            StepResult::Moved(to) => {
                self.cursor = to;
                Some(MenuPulse::Move)
            }
            StepResult::Boundary => {
                self.bump = Spring {
                    pos: self.bump.pos,
                    vel: -BUMP_V * f64::from(delta.signum()),
                };
                Some(MenuPulse::Boundary)
            }
        }
    }
}

impl ScreenView for HomeScreen {
    /// OK went down: the plate dips under the focused card, verb, or poster.
    fn press(&mut self) {
        match self.shelf.as_mut().filter(|_| self.below) {
            Some(shelf) => shelf.press(),
            None => self.tree.press(),
        }
    }

    /// A finger drag on the games scrolls them. Lifted with them pulled down past their
    /// top, it hands focus back to the row.
    fn pan(&mut self, p: Pointer) -> bool {
        let Some(shelf) = self.shelf.as_mut().filter(|_| self.below) else {
            return false;
        };
        let taken = shelf.pan(p);
        if taken && matches!(p.kind, PointerKind::Fling { .. }) && shelf.pulled_past_top() {
            self.go_up(false);
            self.scrolled_up = true;
        }
        taken
    }

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        self.reconcile(ctx.hosts, offer(ctx).is_some());
        if self.below && !self.shelf_live(ctx.hosts) {
            self.go_up(false);
        }
        if self.below {
            let shelf = self.shelf.as_mut()?;
            let up = ev == MenuEvent::Move(MenuDir::Up) && shelf.at_top();
            if up || ev == MenuEvent::Back {
                self.go_up(up);
                return Some(if up { MenuPulse::Move } else { MenuPulse::Back });
            }
            return shelf.menu(ev, ctx, fx);
        }
        let len = self.keys.len();
        let slot = self.slot(ctx.hosts);
        let on = verbs(&slot, ctx);
        if let Some(i) = self.verb {
            match ev {
                MenuEvent::Move(MenuDir::Left) if i > 0 => {
                    self.verb = Some(i - 1);
                    return Some(MenuPulse::Move);
                }
                MenuEvent::Move(MenuDir::Right) if i + 1 < on.len() => {
                    self.verb = Some(i + 1);
                    return Some(MenuPulse::Move);
                }
                MenuEvent::Move(MenuDir::Left | MenuDir::Right) => {
                    return Some(MenuPulse::Boundary)
                }
                MenuEvent::Move(MenuDir::Up) => {
                    self.verb = None;
                    return Some(MenuPulse::Move);
                }
                MenuEvent::Back => {
                    self.verb = None;
                    return Some(MenuPulse::Back);
                }
                MenuEvent::Move(MenuDir::Down) => return self.go_below(ctx.hosts),
                MenuEvent::Confirm => {
                    if let (Some(&v), Slot::Host(h)) = (on.get(i), slot) {
                        run_verb(v, h, ctx, fx);
                    }
                    return Some(MenuPulse::Confirm);
                }
                // The pad shortcuts act on the card, as they do from it.
                _ => {}
            }
        }
        match ev {
            MenuEvent::Move(dir @ (MenuDir::Left | MenuDir::Right)) => self.travel(dir, len),
            MenuEvent::JumpBack => self.step(-5, len, true),
            MenuEvent::JumpForward => self.step(5, len, true),
            MenuEvent::Confirm => {
                match on_ok(&self.slot(ctx.hosts)) {
                    OnOk::Add => fx.push(Screen::AddHost(super::add_host::AddHostScreen::new())),
                    OnOk::Rescan => {
                        fx.cmds.push(ConsoleCmd::Probe);
                        fx.toast = Some(pf_l10n::client::hosts_scanning().into());
                    }
                    OnOk::Update => {
                        let update = ctx.device.update.as_ref();
                        if let Some(screen) = update.and_then(super::update::open) {
                            fx.push(screen);
                        }
                    }
                    OnOk::Pair(h) => fx.push(Screen::Pair(super::pair::PairScreen::new(
                        h,
                        &ctx.device.name,
                        super::pair::Offer::Any,
                    ))),
                    OnOk::Games => fx.tab = Some(crate::shell::Tab::Games),
                    OnOk::Details(h) => fx.push(Screen::CardMenu(CardMenu::host_details(h))),
                    OnOk::WakeConnect(h) => fx.cmds.push(ConsoleCmd::wake(&h.key, true)),
                    OnOk::Connect(h) => {
                        fx.connect = Some(ConnectIntent::to_host(h, None));
                    }
                }
                Some(MenuPulse::Confirm)
            }
            // The card's menu: Y on a pad, OK held on a remote.
            MenuEvent::Secondary => match self.focused(ctx.hosts) {
                Some(h) => {
                    fx.options(super::card_menu::CardMenu::for_host(h));
                    Some(MenuPulse::Confirm)
                }
                None => Some(MenuPulse::Boundary),
            },
            // Sector is the ring; this carousel steps on `Move`.
            MenuEvent::Sector(_) | MenuEvent::Menu => None,
            MenuEvent::Tertiary => {
                fx.tab = Some(crate::shell::Tab::Settings);
                Some(MenuPulse::Confirm)
            }
            MenuEvent::Back => {
                fx.pop(); // a root's pop focuses its tab (shell rule)
                None
            }
            // Up is the tab strip's.
            MenuEvent::Move(MenuDir::Up) => Some(MenuPulse::Boundary),
            MenuEvent::Move(MenuDir::Down) if on.is_empty() => self.go_below(ctx.hosts),
            MenuEvent::Move(MenuDir::Down) => {
                self.verb = Some(0);
                Some(MenuPulse::Move)
            }
        }
    }

    /// Only the focused card activates. A press that also connected would start a session
    /// for a host that was merely aimed at. A verb acts on the first press.
    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        self.reconcile(ctx.hosts, offer(ctx).is_some());
        if self.shelf_live(ctx.hosts) && p.hits(self.shelf_rect) {
            let Some(shelf) = self.shelf.as_mut() else {
                return false;
            };
            // A step up from the games' top row is the row's, as Up is on the pad.
            if p.kind == (PointerKind::Scroll { up: true }) && shelf.at_top() {
                if self.below {
                    self.go_up(false);
                    self.scrolled_up = true;
                }
                return true;
            }
            if !self.below && shelf.has_titles() {
                // Once a scroll gave the row focus back, only a press or a scroll takes it.
                if self.scrolled_up
                    && !matches!(p.kind, PointerKind::Press | PointerKind::Scroll { .. })
                {
                    return false;
                }
                self.scrolled_up = false;
                shelf.set_quiet(false);
                self.below = true;
                // A quiet shelf shows no focus, so a tap that wakes it only takes focus, as on
                // any card not yet focused. A mouse wakes it on hover first.
                if p.kind == PointerKind::Press {
                    let take_focus = Pointer {
                        kind: PointerKind::Move,
                        ..p
                    };
                    shelf.pointer(take_focus, ctx, fx);
                    fx.cue = Some(MenuPulse::Move);
                    return true;
                }
            }
            return shelf.pointer(p, ctx, fx);
        }
        if self.below && matches!(p.kind, PointerKind::Move | PointerKind::Press) {
            self.go_up(false);
        }
        if p.kind == PointerKind::Move {
            self.scrolled_up = false;
        }
        let hit = self.tree.hit(p.x as f32, p.y as f32);
        let verb = (0..verbs(&self.slot(ctx.hosts), ctx).len()).find(|&i| hit == Some(verb_id(i)));
        if let Some(i) = verb {
            let moved = self.verb != Some(i);
            self.verb = Some(i);
            return match p.kind {
                PointerKind::Press => {
                    fx.cue = self.menu(MenuEvent::Confirm, ctx, fx);
                    true
                }
                PointerKind::Move => moved,
                _ => false,
            };
        }
        let len = self.keys.len();
        match p.kind {
            PointerKind::Scroll { up } => {
                fx.cue = self.step(if up { -1 } else { 1 }, len, false);
                true
            }
            // Hover focuses, so the press that follows is the one that OPENS the card rather
            // than the one that reaches it. The move-then-press fallback below stays for a
            // pointer that cannot hover: a touchscreen sends Press with no Move before it.
            PointerKind::Move => match self.pick(p, len) {
                Some(i) if i != self.cursor as usize || self.verb.is_some() => {
                    self.cursor = i as i32;
                    self.verb = None;
                    true
                }
                _ => false,
            },
            PointerKind::Press => match self.pick(p, len) {
                Some(i) if i == self.cursor as usize => {
                    self.verb = None;
                    fx.cue = self.menu(MenuEvent::Confirm, ctx, fx);
                    true
                }
                Some(i) => {
                    self.cursor = i as i32;
                    self.verb = None;
                    fx.cue = Some(MenuPulse::Move);
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    /// The focused tile as a screen reader speaks it: the name, then what the card draws
    /// round it — the line, the preset, the star and who plays.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        if let Some(shelf) = self.shelf() {
            return shelf.announcement(ctx);
        }
        let hosts = ctx.hosts;
        let verb = self
            .verb
            .and_then(|i| verbs(&self.slot(hosts), ctx).get(i).copied());
        if let (Some(v), Slot::Host(h)) = (verb, self.slot(hosts)) {
            return Some(v.label(h).trim_end_matches('\u{2026}').to_string());
        }
        let say = |(title, sub): (&str, Cow<str>)| format!("{title}, {sub}");
        Some(match self.slot(hosts) {
            Slot::Host(h) => {
                let s = host_status(h);
                let line = status(ctx.ui, h, &s, playing_side(ctx, h)).0;
                let mut say = format!("{}, {line}", h.name);
                if let Some((p, _)) = preset(h, &s) {
                    say += &format!(", {}", p.name);
                }
                if is_default(h, default_key(hosts, ctx.settings)) {
                    say += &format!(", {}", pf_l10n::client::hostcard_default_host());
                }
                if let Some(p) = h.remembered() {
                    let who = pf_l10n::client::hostcard_playing_as(&p.display_name);
                    say += &format!(", {who}");
                }
                say
            }
            Slot::AddHost => say(action_text(ActionTile::AddHost)),
            Slot::Rescan => say(action_text(ActionTile::Rescan)),
            Slot::Update => say(action_text(ActionTile::Update(
                offer(ctx).unwrap_or_default(),
            ))),
        })
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some(shelf) = self.shelf() {
            return shelf.hints(ctx);
        }
        let word = match on_ok(&self.slot(ctx.hosts)) {
            OnOk::Add => pf_l10n::client::hosts_add(),
            OnOk::Rescan => pf_l10n::client::hosts_rescan(),
            OnOk::Update => pf_l10n::client::appupdate_show(),
            OnOk::Pair(_) => pf_l10n::console::console_card_pair(),
            OnOk::Games => pf_l10n::console::console_verb_games(),
            OnOk::Details(_) => pf_l10n::console::console_verb_details(),
            OnOk::WakeConnect(_) => pf_l10n::console::console_hint_wake_connect(),
            OnOk::Connect(_) => pf_l10n::common::common_connect(),
        };
        let mut hints = vec![Hint::new(HintKey::Confirm, word)];
        if self.focused(ctx.hosts).is_some() {
            hints.push(Hint::new(
                HintKey::Secondary,
                pf_l10n::console::console_hint_options(),
            ));
        }
        hints.push(Hint::new(
            HintKey::Tertiary,
            pf_l10n::client::hosts_open_settings(),
        ));
        if ctx.device.can_quit() {
            hints.push(Hint::new(
                HintKey::Back,
                pf_l10n::console::console_hint_quit(),
            ));
        }
        hints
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
        self.reconcile(ctx.hosts, offer(ctx).is_some());
        self.anim
            .step(f64::from(self.cursor), SPRING_K, SPRING_C, dt);
        self.anim.settle(f64::from(self.cursor), 0.001, 0.01);
        self.bump.step(0.0, BUMP_K, BUMP_C, dt);
        self.bump.settle(0.0, 0.3, 4.0);
        // Reduced motion drops bump travel, not the chase. Freezing the cursor
        // spring would jump the row; the refusal is already a Boundary haptic.
        if ui.reduce_motion {
            self.bump = Spring::rest(0.0);
        }
        // Origin is the cursor, not 0: a restored selection must assemble in place.
        if !self.entrance_armed {
            self.entrance_armed = true;
            self.entrance = Some(Entrance::new(
                entrances::CARDS,
                self.cursor.max(0) as usize,
                ctx.t,
                ctx.ui.reduce_motion,
            ));
        }
        if self.entrance.is_some_and(|e| e.done(ctx.t)) {
            self.entrance = None;
        }
        if self.below && !self.shelf_live(ctx.hosts) {
            self.go_up(false);
        }

        let w = f64::from(rect.width());
        let margin = ui.edge(k);
        let tile_w = (TILE_W * k).min((w - 2.0 * margin) * 0.8);
        let tile_h = TILE_H * k;
        let pitch = tile_w + space::CARD_GAP * k;
        let len = self.keys.len();
        let slot = self.slot(ctx.hosts);
        let verbs = verbs(&slot, ctx);
        if self.verb.is_some_and(|i| i >= verbs.len()) {
            self.verb = None;
        }

        // With focus in the games, the row, its captions and its verbs slide up out of their
        // way. The games stand under all three.
        let grouping = grouping(ctx.settings);
        let captions = grouping != "none";
        let row_air = (ROW_AIR + if captions { GROUP_AIR } else { 0.0 }) * k;
        let verbs_h = if verbs.is_empty() {
            0.0
        } else {
            (VERB_AIR + Size::Control.h()) * k
        };
        let block = row_air + tile_h + verbs_h;
        let page_to = if self.below { block } else { 0.0 };
        if ui.reduce_motion {
            self.page = Spring::rest(page_to);
        } else {
            self.page
                .step_spec(page_to, crate::anim::springs::FOCUS, dt);
            self.page.settle(page_to, 0.25, 4.0);
        }
        let top = f64::from(rect.top) - self.page.pos;
        // The verbs' words, and their ink, which fades as they slide up.
        let labels: Vec<String> = match &slot {
            Slot::Host(h) => verbs.iter().map(|v| v.label(h)).collect(),
            _ => Vec::new(),
        };
        let fade = (1.0 - self.page.pos / block.max(1.0)).clamp(0.0, 1.0) as f32;
        let leaving = ui.dim(fade);
        let row_y = top + row_air;

        // The focused card rests on the margin until the row's end reaches the screen's.
        let span = (len as f64 - 1.0) * pitch + tile_w;
        let most = ((span - (w - 2.0 * margin)) / pitch).max(0.0);
        let s = self.anim.pos.clamp(0.0, most);
        let bump = self.bump.pos * k;
        let x_of = |i: f64| f64::from(rect.left) + margin + (i - s) * pitch + bump;

        // A scroll the row's spring drives, so the plate rides the row and springs only
        // between cards. The viewport spans three widths: a scaled screen in a push must
        // not show its clip.
        let slack = 2.0 * pitch;
        let offset = (slack + s * pitch - bump) as f32;
        let strip = Id::new("hosts", 0);
        // The verbs' follow glides; the row's offset then overrides whatever the tick moved.
        self.tree.tick(dt as f32);
        self.tree.set_offset(strip, offset);
        let content_w = 2.0 * slack + 3.0 * w + len.saturating_sub(1) as f64 * pitch;
        let viewport = Rect::from_xywh(-w as f32, 0.0, 3.0 * w as f32, rect.height());
        let origin = (rect.left + viewport.left - offset, rect.top);
        let mut row = El::scroll(strip, Axis::Horizontal)
            .group(Group::Row)
            .child(El::column().place(Rect::from_xywh(0.0, 0.0, content_w as f32, 1.0)));
        let default = default_key(ctx.hosts, ctx.settings);
        let offered = offer(ctx).unwrap_or_default();
        for i in 0..len {
            let f = 1.0 - (i as f64 - self.anim.pos).abs().min(1.0);
            let ent = self
                .entrance
                .map_or(EntranceAt::SETTLED, |e| e.at(i, ctx.t));
            let arrive = ENTER_SCALE + (1.0 - ENTER_SCALE) * ent.travel;
            let scale = (1.0 + FOCUS_LIFT * f) * arrive;
            let x = x_of(i as f64);
            let cx = x + tile_w / 2.0;
            let cy = row_y + tile_h / 2.0 + (1.0 - ent.travel) * ENTER_RISE * k;
            let tile = Rect::from_xywh(
                x as f32,
                (cy - tile_h / 2.0) as f32,
                tile_w as f32,
                tile_h as f32,
            );
            // The node is the drawn card, entrance and lift included.
            let drawn = Rect::from_xywh(
                (cx - tile_w * scale / 2.0) as f32,
                (cy - tile_h * scale / 2.0) as f32,
                (tile_w * scale) as f32,
                (tile_h * scale) as f32,
            );
            let off =
                x + tile_w < f64::from(rect.left) - pitch || x > f64::from(rect.right) + pitch;
            let node = if off {
                El::column()
            } else {
                let slot = slot_at(i, ctx.hosts);
                let look = TileLook {
                    tile,
                    center: (cx, cy),
                    scale,
                    fade: ent.fade,
                    k,
                    starred: matches!(slot, Slot::Host(h) if is_default(h, default)),
                    side: match &slot {
                        Slot::Host(h) => playing_side(ctx, h),
                        _ => None,
                    },
                };
                // The first card of each band carries its name above it, fading in with it.
                let caption = match (&slot, i.checked_sub(1).map(|j| slot_at(j, ctx.hosts))) {
                    (Slot::Host(h), prev) if captions => {
                        let here = group_of(h, grouping);
                        let before = match prev {
                            Some(Slot::Host(p)) => group_of(p, grouping),
                            _ => None,
                        };
                        (here != before).then_some(here).flatten()
                    }
                    _ => None,
                };
                El::paint(move |canvas, _| {
                    if let Some(text) = &caption {
                        let (x, y) = (f64::from(tile.left), f64::from(tile.top) - 10.0 * k);
                        let ui = &ui.dim(look.fade as f32);
                        heading::draw(canvas, ui, fonts, Kind::Group, None, text, x, y, k);
                    }
                    look.paint(canvas, ui, fonts, &slot, offered)
                })
            };
            row = row.child(
                node.id(Self::tile_id(&self.keys[i]))
                    .focusable((TILE_CORNER * k * scale) as f32)
                    .place(drawn.with_offset((-origin.0, -origin.1))),
            );
        }

        // The verbs sit under the focused card and follow it along the row: a row of pills
        // in a sideways scroll, which clips them at the band as they slide up.
        let (vx, vy) = (x_of(f64::from(self.cursor)), row_y + tile_h + VERB_AIR * k);
        // The clip reaches left past the margin for the plate's outset.
        let air = (32.0 * k) as f32;
        let corner = (Size::Control.h() * k / 2.0) as f32;
        let pills = labels.iter().enumerate().map(|(i, label)| {
            let pill = Pill::new(Size::Control, Look::Quiet, label);
            pill.el(&leaving, fonts, k).id(verb_id(i)).focusable(corner)
        });
        let (pad_left, pad_top) = (
            (vx - f64::from(rect.left)) as f32 + air,
            vy - f64::from(rect.top),
        );
        let verbs_row = Id::new("verbs", 0);
        let under = El::scroll(verbs_row, Axis::Horizontal)
            .group(Group::Row)
            .gap((space::CONTROL_GAP * k) as f32)
            .style(|s| {
                s.padding.left = taffy::LengthPercentage::length(pad_left);
                s.padding.top = taffy::LengthPercentage::length(pad_top as f32);
            })
            .children(pills)
            .place(Rect::from_xywh(
                -air,
                0.0,
                rect.width() + air,
                rect.height(),
            ));
        let root = El::column().child(row.place(viewport)).child(under);
        let frame = self.tree.layout(root, rect);
        let focused = match self.verb {
            _ if self.below => None,
            Some(i) => Some(verb_id(i)),
            None => (self.keys.get(self.cursor.max(0) as usize)).map(|k| Self::tile_id(k)),
        };
        self.tree.set_focus(focused);
        // A focused verb brings the row along until it stands in the window; with focus off
        // the verbs, the row goes back to its start.
        match self.verb.filter(|_| !self.below) {
            Some(i) => {
                let snap = ui.reduce_motion;
                self.tree
                    .centre_sideways(&frame, verbs_row, verb_id(i), snap);
            }
            None => self.tree.follow(verbs_row, 0.0, ui.reduce_motion),
        }
        // The plate is the focus mark: it lifts the card, so the card draws no halo.
        self.tree.paint_focus(canvas, ui, frame, k as f32, dt);

        self.shelf_rect = Rect::new_empty();
        let games_top = top + block + GAMES_AIR * k;
        if self.shelf_live(ctx.hosts) {
            // To the content's foot, not the screen's: the grid runs on under the band by
            // its own clip, and measures its last row against this edge.
            let games = Rect::from_ltrb(rect.left, games_top as f32, rect.right, rect.bottom);
            if let Some(shelf) = self.shelf.as_mut() {
                shelf.draw(canvas, games, k, dt, fonts, ctx);
            }
            self.shelf_rect = games;
            if self.browse && self.shelf.as_ref().is_some_and(|s| s.has_titles()) {
                self.go_below(ctx.hosts);
            }
        } else {
            let line = if ctx.hosts.is_empty() {
                Some(pf_l10n::client::hosts_empty_body().to_string())
            } else {
                no_games(&slot)
            };
            // The line stands on the margin at the games' top, not centred as a notice.
            if let Some(line) = line {
                fonts.at(Type::VALUE, k).draw_clipped(
                    canvas,
                    &line,
                    f64::from(rect.left) + margin,
                    games_top + 30.0 * k,
                    ui.ink(Tone::SECOND),
                    w - 2.0 * margin,
                );
            }
        }
    }

    fn title(&self) -> String {
        pf_l10n::console::console_home_title().into()
    }
}

/// One card as the row draws it this frame.
#[derive(Clone, Copy)]
struct TileLook {
    tile: Rect,
    center: (f64, f64),
    scale: f64,
    /// Entrance fade.
    fade: f64,
    k: f64,
    /// The default host's card: a star after its name.
    starred: bool,
    /// The other side that plays on the host, by name ([`playing_side`]).
    side: Option<&'static str>,
}

impl TileLook {
    /// `offer` is the version the update tile names.
    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, slot: &Slot<'_>, offer: &str) {
        let TileLook {
            tile,
            center: (cx, cy),
            scale,
            fade,
            k,
            starred,
            side,
        } = *self;
        canvas.save();
        canvas.translate((cx as f32, cy as f32));
        canvas.scale((scale as f32, scale as f32));
        canvas.translate((-cx as f32, -cy as f32));
        // Only the entrance fades a card; a settled one draws straight onto the field.
        let layered = fade < 0.999;
        if layered {
            let bounds = tile.with_outset(((24.0 * k) as f32, (24.0 * k) as f32));
            crate::theme::save_layer_alpha(canvas, bounds, fade as f32);
        }
        match slot {
            Slot::Host(h) => draw_host_tile(canvas, ui, fonts, h, starred, side, tile, k),
            Slot::AddHost => draw_action_tile(canvas, ui, fonts, tile, k, ActionTile::AddHost),
            Slot::Rescan => draw_action_tile(canvas, ui, fonts, tile, k, ActionTile::Rescan),
            Slot::Update => draw_action_tile(canvas, ui, fonts, tile, k, ActionTile::Update(offer)),
        }
        if layered {
            canvas.restore();
        }
        canvas.restore();
    }
}

/// A card: the badge in its state ([`Status::tile`]) with the remembered profile's face on
/// its corner, then the name, the default host's star after it when `starred`, over one line
/// ([`draw_line`]) that names the side OK `joins` first. A found host's card is offered. A host that
/// doesn't answer steps back: its name takes the second rank, and the card keeps the rest of
/// its ink.
#[allow(clippy::too_many_arguments)]
fn draw_host_tile(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    h: &HostRow,
    starred: bool,
    joins: Option<&str>,
    rect: Rect,
    k: f64,
) {
    let state = match h.saved {
        true => CardState::Live,
        false => CardState::Offered,
    };
    let edge = PanelStroke::QUIET;
    let ui = &card(canvas, ui, rect, TILE_CORNER as f32, edge, state, k as f32);
    let status = host_status(h);
    let tile = tile_of(h, &status);
    let cy = f64::from(rect.center_y());
    let (l, top, side) = (
        f64::from(rect.left) + PAD * k,
        cy - BADGE * k / 2.0,
        BADGE * k,
    );
    draw_badge(canvas, ui, fonts, &h.name, &h.os, tile, l, top, k);
    if let Some(pick) = h.remembered() {
        // Over the badge's top-right corner, ringed off it.
        let (r, at) = (side * 0.19, side * 0.13);
        let (fx, fy) = ((l + side - at) as f32, (top + at) as f32);
        canvas.draw_circle((fx, fy), (r + 2.0 * k) as f32, &fill(ui.on_accent()));
        draw_pick(canvas, ui, fonts, Some(pick), fx, fy, r);
    }
    let tx = l + side + 16.0 * k;
    let w = f64::from(rect.right) - PAD * k - tx;
    let ink = match tile {
        Tile::Asleep => ui.ink(Tone::SECOND),
        Tile::Lit | Tile::Outline => ui.ink(Tone::FULL),
    };
    let (name, base) = (fonts.at(NAME, k), cy + NAME_BASE * k);
    let star = if starred { (STAR + 6.0) * k } else { 0.0 };
    name.draw_clipped(canvas, &h.name, tx, base, ink, w - star);
    if starred {
        let end = f64::from(name.measure(&h.name)).min(w - star);
        let sx = tx + end + star - STAR * k / 2.0;
        let mark = crate::icons::Icon(pf_client_core::lucide::STAR);
        let sy = base - name.size() * HALF_CAP;
        let (sx, sy, box_px) = (sx as f32, sy as f32, (STAR * k) as f32);
        crate::icons::draw_icon(canvas, mark, sx, sy, box_px, k as f32, ui.accent(ACCENT));
    }
    draw_line(
        canvas,
        ui,
        fonts,
        h,
        &status,
        joins,
        tx,
        cy + LINE_BASE * k,
        w,
        k,
    );
}

/// A card's line at baseline `base`, `w` wide from `x`: a lock first while OK would pair, the
/// other `side` that plays on the host in the accent after the split screen mark
/// ([`crate::icons::SPLIT`]), the words ([`status`] of `s`), and the preset chip whole at the
/// end. The words shorten first.
#[allow(clippy::too_many_arguments)]
fn draw_line(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    h: &HostRow,
    s: &Status,
    side: Option<&str>,
    x: f64,
    base: f64,
    w: f64,
    k: f64,
) {
    let mut from = x;
    if !h.paired {
        draw_lock(canvas, ui, x, base - 13.0 * k, k);
        from += 17.0 * k;
    }
    let mut end = x + w;
    if let Some((p, prominent)) = preset(h, s) {
        let most = end - from - SENTENCE_MIN * k;
        end -= draw_chip(canvas, ui, fonts, p, prominent, (end, base), most, k) + 8.0 * k;
    }
    let line = fonts.at(LINE, k);
    let (words, ink) = status(ui, h, s, None);
    let words = match side {
        Some(side) if end - from >= line.size() => {
            let (mark, accent) = (line.size(), ui.accent(ACCENT));
            let (cx, cy) = (from + mark / 2.0, base - line.size() * HALF_CAP);
            crate::icons::draw_icon(
                canvas,
                crate::icons::SPLIT,
                cx as f32,
                cy as f32,
                mark as f32,
                k as f32,
                accent,
            );
            from += mark + space::MARK_GAP * k;
            line.draw_clipped(canvas, side, from, base, accent, (end - from).max(0.0));
            from += f64::from(line.measure(side));
            format!(" \u{b7} {words}")
        }
        _ => words,
    };
    if end - from >= line.size() {
        line.draw_clipped(canvas, &words, from, base, ink, end - from);
    }
}

/// The preset chip ending at `right` on the line at `base`: a dot and the name in the
/// preset's colour on a wash of it, stronger on a pinned card. At most `most` wide, where
/// its name is cut. Its width.
#[allow(clippy::too_many_arguments)]
fn draw_chip(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    p: &crate::model::PresetChip,
    prominent: bool,
    (right, base): (f64, f64),
    most: f64,
    k: f64,
) -> f64 {
    // A malformed accent falls back to the card's ink.
    let tint = (p.accent.as_deref())
        .and_then(crate::theme::hex_rgb)
        .unwrap_or_else(|| ui.ink(Tone::TEXT));
    let (text, wash) = match prominent {
        true => (fonts.at(CHIP_PINNED, k), CHIP_WASH_PINNED),
        false => (fonts.at(CHIP_TEXT, k), CHIP_WASH),
    };
    let (pad, dot) = (CHIP_AIR * k, text.size() * CHIP_DOT);
    let lead = pad + dot + CHIP_DOT_GAP * k;
    let tw = f64::from(text.measure(&p.name)).min(most - lead - pad);
    let cw = lead + tw.max(0.0) + pad;
    let (h, cy, left) = (CHIP_H * k, base - LINE.size * k * HALF_CAP, right - cw);
    let r = Rect::from_xywh(left as f32, (cy - h / 2.0) as f32, cw as f32, h as f32);
    let wash = Color4f { a: wash, ..tint };
    canvas.draw_rrect(
        RRect::new_rect_xy(r, r.height() / 2.0, r.height() / 2.0),
        &fill(wash),
    );
    let at = ((left + pad + dot / 2.0) as f32, cy as f32);
    canvas.draw_circle(at, (dot / 2.0) as f32, &fill(tint));
    if tw > 0.0 {
        let tb = cy + text.size() * HALF_CAP;
        text.draw_clipped(canvas, &p.name, left + lead, tb, tint, tw);
    }
    cw
}

/// The preset a card's chip names, and whether it is the card's own (a pinned card) rather
/// than the host's binding. This device's own host streams nothing, so binds none.
fn preset<'a>(h: &'a HostRow, s: &Status) -> Option<(&'a crate::model::PresetChip, bool)> {
    match (&h.pin, &h.bound_preset) {
        (Some(p), _) => Some((p, true)),
        (None, Some(b)) if *s != Status::Here => Some((b, false)),
        _ => None,
    }
}

/// The other side that plays on `h`, by name; the first when several do. This device's own
/// host dials nothing.
fn playing_side(ctx: &Ctx, h: &HostRow) -> Option<&'static str> {
    let split = ctx.split.filter(|_| !h.local && !h.fp_hex.is_empty())?;
    let (side, _) = split.others_on(&h.fp_hex).next()?;
    let facts = split.sides.iter().find(|f| f.side == side)?;
    super::map::side_name(facts.part)
}

/// The shared status for a saved card ([`Status::from_parts`]), from what the row carries.
/// Home never draws over a stream, so there is no session phase. The row's `paired` stands
/// for the pin: the console has no first-use trust, so a card that is not paired pairs on OK.
fn host_status(h: &HostRow) -> Status {
    if let Some(ended) = h.invite_ended {
        return Status::of_invite(ended);
    }
    Status::from_parts(h.online, h.paired, h.wakes_on_ok(), &h.running, h.local)
}

/// A card's badge state: a found host's is an outline, a saved one's its status's.
fn tile_of(h: &HostRow, s: &Status) -> Tile {
    match h.saved {
        true => s.tile(h.paired),
        false => Tile::Outline,
    }
}

/// The key of the card a bare launch opens on: the stored default where it names a paired
/// host's own card, else the only such card ([`pf_client_core::start::default_host`]).
fn default_key<'a>(hosts: &'a [HostRow], s: &pf_client_core::trust::Settings) -> Option<&'a str> {
    let usable = || super::profiles::paired_hosts(hosts).filter(|h| !h.fp_hex.is_empty());
    let want = s.default_host.as_deref().filter(|w| !w.is_empty());
    if let Some(h) = want.and_then(|w| usable().find(|h| h.id.as_deref() == Some(w))) {
        return Some(&h.key);
    }
    let mut usable = usable();
    match (usable.next(), usable.next()) {
        (Some(h), None) => Some(&h.key),
        _ => None,
    }
}

/// `h` is the default host's own card, as [`default_key`] named it.
fn is_default(h: &HostRow, default: Option<&str>) -> bool {
    h.pin.is_none() && default == Some(h.key.as_str())
}

/// What stands where the games would when the focused card has none to show.
fn no_games(slot: &Slot<'_>) -> Option<String> {
    Some(match slot {
        Slot::Host(h) if h.invite_ended.is_some() => return None,
        Slot::Host(h) if !h.paired => pf_l10n::console::console_home_pair_for_games_body(&h.name),
        Slot::Host(h) if !h.online && h.can_wake => {
            pf_l10n::console::console_home_asleep_body(&h.name)
        }
        Slot::Host(h) if !h.online => pf_l10n::console::console_home_offline_body(&h.name),
        _ => return None,
    })
}

/// The words of a card's line and their ink. A saved card's: the name of the other `side`
/// that plays on the host when there is one, the status sentence `s`, then the screen it streams
/// unless that is the default, the bound preset's when it decides
/// ([`pf_client_core::display_targets::Targets::card_line_under`]); "This device" streams
/// nothing. A found card's: its address, after "Pairing required" while OK pairs first.
/// Green is for a game up and nothing else.
fn status(ui: &Frame, h: &HostRow, s: &Status, side: Option<&str>) -> (String, Color4f) {
    let quiet = ui.ink(Tone::SECOND);
    if !h.saved {
        let line = match h.paired {
            true => format!("{}:{}", h.addr, h.port),
            false => format!(
                "{} \u{b7} {}:{}",
                pf_l10n::client::hostcard_status_pairing_required(),
                h.addr,
                h.port
            ),
        };
        return (line, quiet);
    }
    let mut line = side.map_or_else(String::new, |side| format!("{side} \u{b7} "));
    line.push_str(&s.sentence());
    let screen = (h.screens.as_ref())
        .filter(|_| *s != Status::Here)
        .and_then(|t| t.card_line_under(h.screen_preset()));
    if let Some(screen) = screen {
        line.push_str(" \u{b7} ");
        line.push_str(&screen);
    }
    let ink = match s {
        Status::Playing(_) => ui.live(),
        _ => quiet,
    };
    (line, ink)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActionTile<'a> {
    AddHost,
    Rescan,
    /// The version on offer.
    Update(&'a str),
}

/// The tile's title and the line over it. Drawn and spoken from the same pair.
fn action_text(kind: ActionTile) -> (&'static str, Cow<'static, str>) {
    match kind {
        ActionTile::AddHost => (
            pf_l10n::client::hosts_add(),
            pf_l10n::client::hosts_add_tile_hint().into(),
        ),
        ActionTile::Rescan => (
            pf_l10n::client::hosts_rescan(),
            pf_l10n::client::hosts_rescan_hint().into(),
        ),
        ActionTile::Update(version) => (
            pf_l10n::client::appupdate_show(),
            pf_l10n::client::appupdate_available(version).into(),
        ),
    }
}

/// A trailing action in a host card's shape: an offered card, a quiet badge with its mark,
/// and its title over the line that says what it does.
fn draw_action_tile(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    rect: Rect,
    k: f64,
    kind: ActionTile,
) {
    let (edge, offered) = (PanelStroke::QUIET, CardState::Offered);
    let ui = &card(
        canvas,
        ui,
        rect,
        TILE_CORNER as f32,
        edge,
        offered,
        k as f32,
    );
    let pad = PAD * k;
    let cy = f64::from(rect.center_y());
    let l = f64::from(rect.left) + pad;
    let side = BADGE * k;
    let badge = Rect::from_xywh(l as f32, (cy - side / 2.0) as f32, side as f32, side as f32);
    let corner = (BADGE_CORNER * k) as f32;
    let rr = RRect::new_rect_xy(badge, corner, corner);
    canvas.draw_rrect(rr, &fill(ui.fg(ACTION_FACE)));
    canvas.draw_rrect(rr, &stroke(ui.fg(ACTION_EDGE), k.max(1.0) as f32));
    let (bcx, bcy) = (l + side / 2.0, cy);
    let ink = ui.ink(Tone::TEXT);
    let mut p = stroke(ink, (3.0 * k) as f32);
    p.set_stroke_cap(skia_safe::PaintCap::Round);
    let r = 9.0 * k;
    match kind {
        ActionTile::AddHost => {
            canvas.draw_line(
                ((bcx - r) as f32, bcy as f32),
                ((bcx + r) as f32, bcy as f32),
                &p,
            );
            canvas.draw_line(
                (bcx as f32, (bcy - r) as f32),
                (bcx as f32, (bcy + r) as f32),
                &p,
            );
        }
        ActionTile::Update(_) => {
            let (x, y) = (bcx as f32, bcy as f32);
            if let Some(mark) = crate::icons::by_name("download") {
                crate::icons::draw_icon(canvas, mark, x, y, (2.0 * r) as f32, k as f32, ink);
            }
        }
        // Static refresh mark. A spinning tile would claim a sweep that is not running.
        ActionTile::Rescan => {
            let mut arc = PathBuilder::new();
            arc.add_arc(
                Rect::from_xywh(
                    (bcx - r) as f32,
                    (bcy - r) as f32,
                    (2.0 * r) as f32,
                    (2.0 * r) as f32,
                ),
                -45.0,
                280.0,
            );
            canvas.draw_path(&arc.detach(), &p);
            let head = 4.6 * k;
            let (hx, hy) = (bcx + r * 0.72, bcy - r * 0.72);
            let mut tip = PathBuilder::new();
            tip.move_to(((hx - head) as f32, (hy - head * 0.2) as f32));
            tip.line_to(((hx + head * 0.5) as f32, (hy - head * 1.1) as f32));
            tip.line_to(((hx + head * 0.2) as f32, (hy + head * 0.7) as f32));
            tip.close();
            canvas.draw_path(&tip.detach(), &fill(ink));
        }
    }

    let (title, sub) = action_text(kind);
    let sub = &*sub;
    let tx = l + side + 16.0 * k;
    let max_w = f64::from(rect.right) - pad - tx;
    let (name, line) = (cy + NAME_BASE * k, cy + LINE_BASE * k);
    let ink = ui.ink(Tone::FULL);
    fonts
        .at(NAME, k)
        .draw_clipped(canvas, title, tx, name, ink, max_w);
    let ink = ui.ink(Tone::SECOND);
    fonts
        .at(LINE, k)
        .draw_clipped(canvas, sub, tx, line, ink, max_w);
}

/// A lock at the third rank, its top-left at `x, y`.
fn draw_lock(canvas: &Canvas, ui: &Frame, x: f64, y: f64, k: f64) {
    let ink = ui.ink(Tone::THIRD);
    let body_w = 11.0 * k;
    let body_h = 8.0 * k;
    let body_top = y + 5.0 * k;
    canvas.draw_rrect(
        RRect::new_rect_xy(
            Rect::from_xywh(x as f32, body_top as f32, body_w as f32, body_h as f32),
            (2.0 * k) as f32,
            (2.0 * k) as f32,
        ),
        &fill(ink),
    );
    let p = stroke(ink, (1.6 * k) as f32);
    let mut shackle = PathBuilder::new();
    let (cx, r) = (x + body_w / 2.0, 3.2 * k);
    shackle.move_to(((cx - r) as f32, body_top as f32));
    shackle.arc_to(
        Rect::from_xywh(
            (cx - r) as f32,
            (body_top - r) as f32,
            (2.0 * r) as f32,
            (2.0 * r) as f32,
        ),
        180.0,
        180.0,
        false,
    );
    canvas.draw_path(&shackle.detach(), &p);
}

#[cfg(test)]
mod tests {
    use super::*;

    mod offers;

    fn host(key: &str, paired: bool, online: bool, can_wake: bool) -> HostRow {
        HostRow {
            fp_hex: if paired { "ab".into() } else { String::new() },
            paired,
            online,
            can_wake,
            ..HostRow::fixture(key, key)
        }
    }

    fn ctx_settings() -> pf_client_core::trust::Settings {
        pf_client_core::trust::Settings::default()
    }

    fn line(h: &HostRow) -> String {
        status(&Frame::default(), h, &host_status(h), None).0
    }

    /// The card names a monitor this device streams, or its role when that is not the only
    /// screen; the default adds nothing, as a host without the route adds nothing.
    #[test]
    fn a_card_says_which_screen_it_streams() {
        use pf_client_core::display_targets::{DisplayTarget, Role, RoleInfo, Target, Targets};
        let plain = host("a", true, true, false);
        assert_eq!(line(&plain), "Online");
        let tv = Target {
            id: "HDMI-A-1".into(),
            label: "LG TV".into(),
            ..Target::default()
        };
        let mut screened = HostRow {
            screens: Some(Targets {
                yours: Some(DisplayTarget::Monitor("HDMI-A-1".into())),
                targets: vec![tv],
                ..Targets::default()
            }),
            ..plain
        };
        assert_eq!(line(&screened), "Online \u{b7} Streams LG TV");
        screened.screens.as_mut().unwrap().yours = None;
        assert_eq!(line(&screened), "Online");
        let role = |yours| RoleInfo {
            yours,
            host_default: Role::Only,
            offered: Role::ALL.to_vec(),
        };
        screened.screens.as_mut().unwrap().role = Some(role(Some(Role::Second)));
        assert_eq!(line(&screened), "Online \u{b7} Second screen");
        screened.screens.as_mut().unwrap().role = Some(role(None));
        assert_eq!(line(&screened), "Online");
    }

    /// The badge carries the state: lit while a paired host answers, asleep while it doesn't,
    /// an outline until it is paired or while it is only found. Only a game up reads green.
    #[test]
    fn the_badge_says_whether_the_host_answers() {
        let tile = |h: &HostRow| tile_of(h, &host_status(h));
        assert_eq!(tile(&host("a", true, true, false)), Tile::Lit);
        assert_eq!(tile(&host("a", true, false, true)), Tile::Asleep);
        assert_eq!(tile(&host("a", false, true, false)), Tile::Outline);
        let found = HostRow {
            saved: false,
            ..host("a", true, true, false)
        };
        assert_eq!(tile(&found), Tile::Outline);
        assert_eq!(
            line(&host("a", true, false, true)),
            "Offline \u{b7} wakes on connect"
        );
        let ui = Frame::default();
        let playing = HostRow {
            running: "Hades".into(),
            ..host("a", true, true, false)
        };
        let ink = |h: &HostRow| status(&ui, h, &host_status(h), None).1;
        assert_eq!(line(&playing), "Playing Hades");
        assert_eq!(ink(&playing), ui.live());
        assert_ne!(ink(&host("a", true, true, false)), ui.live());
    }

    /// A found card's line is its address, after "Pairing required" while OK pairs first;
    /// a preset sits apart from the sentence, the card's own on a pinned card.
    #[test]
    fn a_found_card_shows_its_address_and_a_preset_stands_apart() {
        let found = HostRow {
            saved: false,
            ..host("a", false, true, false)
        };
        assert_eq!(line(&found), "Pairing required \u{b7} 10.0.0.9:9777");
        let paired = HostRow {
            paired: true,
            ..found
        };
        assert_eq!(line(&paired), "10.0.0.9:9777");
        let chip = |name: &str| crate::model::PresetChip {
            id: name.into(),
            name: name.into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        };
        let bound = HostRow {
            bound_preset: Some(chip("Couch")),
            ..host("a", true, true, false)
        };
        assert_eq!(line(&bound), "Online");
        let s = host_status(&bound);
        assert_eq!(
            preset(&bound, &s).map(|(p, own)| (&*p.name, own)),
            Some(("Couch", false))
        );
        let pinned = HostRow {
            pin: Some(chip("4K")),
            ..bound
        };
        assert_eq!(line(&pinned), "Online");
        assert_eq!(
            preset(&pinned, &s).map(|(p, own)| (&*p.name, own)),
            Some(("4K", true))
        );
    }

    /// The star goes to the stored default where it names a paired host's own card, else to
    /// the only paired card, and to no pinned card.
    #[test]
    fn the_default_hosts_card_carries_the_star() {
        let mut settings = ctx_settings();
        let with_id = |key: &str| HostRow {
            id: Some(format!("id-{key}")),
            ..host(key, true, true, false)
        };
        let one = [with_id("a"), host("b", false, true, false)];
        assert_eq!(
            default_key(&one, &settings),
            Some("a"),
            "the only paired host"
        );
        let two = [with_id("a"), with_id("b")];
        assert_eq!(default_key(&two, &settings), None, "two and no choice");
        settings.default_host = Some("id-b".into());
        assert_eq!(default_key(&two, &settings), Some("b"));
        let pinned = HostRow {
            pin: Some(crate::model::PresetChip {
                id: "p".into(),
                name: "4K".into(),
                accent: None,
                bitrate_kbps: None,
                host_screen: None,
            }),
            ..with_id("b")
        };
        assert!(is_default(&two[1], Some("b")));
        assert!(!is_default(&pinned, Some("b")));
    }

    /// The badge sits at the same inset on its three free sides, the card's corners run
    /// with its own, and the name, the line and the chip stand inside the badge's height.
    #[test]
    fn a_card_keeps_its_text_inside_the_badge() {
        assert_eq!(2.0 * PAD + BADGE, TILE_H);
        assert_eq!(
            TILE_CORNER,
            BADGE_CORNER + PAD,
            "the badge's corner is the block's"
        );
        assert_eq!(TILE_CORNER, 34.0);
        let fonts = crate::theme::build_fonts().unwrap();
        let span = |t: Type, base: f64| {
            let (_, m) = fonts.font(t.weight, t.size).metrics();
            (base + f64::from(m.ascent), base + f64::from(m.descent))
        };
        let half = BADGE / 2.0;
        let name = span(NAME, NAME_BASE);
        let words = span(LINE, LINE_BASE);
        let chip_mid = LINE_BASE - LINE.size * HALF_CAP;
        let chip = (chip_mid - CHIP_H / 2.0, chip_mid + CHIP_H / 2.0);
        assert!(name.0 >= -half, "the name stands in the badge: {name:?}");
        assert!(
            words.1 <= half && chip.1 <= half,
            "the line stands in it: {words:?} {chip:?}"
        );
        assert!(
            name.1 <= words.0 && name.1 <= chip.0,
            "{name:?} {words:?} {chip:?}"
        );
    }

    #[test]
    fn cursor_follows_the_key_through_churn() {
        let mut s = HomeScreen::new();
        let a = host("a", true, true, false);
        let b = host("b", true, true, false);
        s.reconcile(&[a.clone(), b.clone()], false);
        s.cursor = 1;
        s.keys = vec!["a".into(), "b".into(), ADD_KEY.into()];
        // A new host inserted in front; focus must stay on "b".
        let c = host("c", false, true, false);
        s.reconcile(&[c, a, b], false);
        assert_eq!(s.cursor, 2);
    }

    #[test]
    fn confirm_routes_by_host_state() {
        let mut settings = ctx_settings();
        let hosts = [
            host("paired-online", true, true, false),
            host("unpaired", false, true, false),
            host("asleep", true, false, true),
        ];

        let mut s = HomeScreen::new();
        let mut fx = Outbox::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(fx.connect.is_some());

        let mut fx = Outbox::default();
        s.cursor = 1;
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(matches!(fx.nav, Some(crate::screens::Nav::Push(_))));
        assert!(fx.connect.is_none());

        let mut fx = Outbox::default();
        s.cursor = 2;
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(matches!(
            fx.cmds.first(),
            Some(ConsoleCmd::Wake {
                then_connect: true,
                ..
            })
        ));
    }

    /// A version on offer adds a tile after Rescan, whose OK opens the update screen. Later
    /// and a running stream take the tile away; the hosts never move for it.
    #[test]
    fn an_update_on_offer_is_the_last_tile() {
        use crate::model::{AppUpdate, UpdateHow, UpdateOffer};
        let mut settings = ctx_settings();
        let hosts = [host("desk", true, true, false)];
        let library = crate::library::LibraryShared::default();
        let update = AppUpdate {
            offer: Some(UpdateOffer {
                version: "1.2.0".into(),
                notes: Vec::new(),
                how: UpdateHow::Install,
                restarts_host: false,
            }),
            notice: true,
            ..AppUpdate::default()
        };
        let device = crate::screens::Device {
            update: Some(update.clone()),
            ..crate::screens::Device::test()
        };
        let mut ctx = Ctx {
            hosts: &hosts,
            device: &device,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = HomeScreen::new();
        let mut fx = Outbox::default();
        for _ in 0..3 {
            s.menu(MenuEvent::Move(MenuDir::Right), &mut ctx, &mut fx);
        }
        assert_eq!(s.focused_key(), Some(UPDATE_KEY));
        assert_eq!(s.keys[0], "desk");
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(matches!(fx.nav, Some(crate::screens::Nav::Push(ref b))
            if matches!(**b, Screen::Update(_))));

        let later = crate::screens::Device {
            update: Some(AppUpdate {
                notice: false,
                ..update
            }),
            ..crate::screens::Device::test()
        };
        for (device, streaming) in [(&later, false), (&device, true)] {
            let mut settings = ctx_settings();
            let ctx = Ctx {
                hosts: &hosts,
                device,
                streaming,
                ..Ctx::test(&mut settings, &library)
            };
            assert_eq!(offer(&ctx), None);
        }
    }

    /// Up from the row is the tab strip's. Down reaches the card's verbs, which run on OK;
    /// the last is Details. The hold (Secondary), which a remote reaches by holding OK, opens
    /// the card's whole menu instead.
    #[test]
    fn down_reaches_the_verbs_and_every_verb_is_one_press_away() {
        let mut settings = ctx_settings();
        let hosts = [host("paired", true, true, false)];
        let library = crate::library::LibraryShared::default();
        let device = crate::screens::Device {
            platform: crate::platform::Platform::Android,
            fallback_ui: true,
            ..crate::screens::Device::test()
        };
        let mut ctx = Ctx {
            hosts: &hosts,
            device: &device,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = HomeScreen::new();
        let mut go = |s: &mut HomeScreen, ev: MenuEvent| {
            let mut fx = Outbox::default();
            (s.menu(ev, &mut ctx, &mut fx), fx)
        };
        let (pulse, fx) = go(&mut s, MenuEvent::Move(MenuDir::Up));
        assert!(matches!(pulse, Some(MenuPulse::Boundary)) && fx.nav.is_none());
        let (pulse, _) = go(&mut s, MenuEvent::Move(MenuDir::Down));
        assert!(matches!(pulse, Some(MenuPulse::Move)) && s.verb == Some(0));
        let (_, fx) = go(&mut s, MenuEvent::Confirm);
        assert_eq!(
            fx.tab,
            Some(crate::shell::Tab::Games),
            "Games opens its tab"
        );
        // Games, Connect with…, Details…, and no further.
        for _ in 0..2 {
            go(&mut s, MenuEvent::Move(MenuDir::Right));
        }
        let (pulse, _) = go(&mut s, MenuEvent::Move(MenuDir::Right));
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));
        let (_, fx) = go(&mut s, MenuEvent::Confirm);
        assert!(
            matches!(fx.nav, Some(crate::screens::Nav::Push(ref sc)) if matches!(**sc, Screen::CardMenu(_))),
            "Details… is the host's details"
        );
        // No games here yet: Down past the verbs refuses, Up returns to the card.
        let (pulse, _) = go(&mut s, MenuEvent::Move(MenuDir::Down));
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));
        go(&mut s, MenuEvent::Move(MenuDir::Up));
        assert_eq!(s.verb, None);
        let (_, fx) = go(&mut s, MenuEvent::Secondary);
        assert!(
            matches!(fx.nav, Some(crate::screens::Nav::Push(ref sc)) if matches!(**sc, Screen::CardMenu(_))),
            "the hold opens the host options menu"
        );
    }

    /// The row asks for the games of the host it rests on, once, and again only when the
    /// shared list became another host's. A card in flight, a sleeping host and an
    /// unpaired one ask for nothing.
    #[test]
    fn the_row_asks_for_the_games_of_the_host_it_rests_on() {
        let mut desk = host("desk", true, true, false);
        desk.fp_hex = "d1".into();
        let asleep = host("asleep", true, false, true);
        let hosts = [desk.clone(), asleep];
        let mut s = HomeScreen::new();
        s.reconcile(&hosts, false);
        assert_eq!(
            s.wants_shelf(&hosts, "").map(|h| h.key.as_str()),
            Some("desk")
        );
        s.set_shelf(LibraryScreen::embedded(&desk));
        assert!(s.wants_shelf(&hosts, "d1").is_none(), "asked once");
        assert!(
            s.wants_shelf(&hosts, "other").is_some(),
            "the list became another host's"
        );
        s.cursor = 1;
        assert!(
            s.wants_shelf(&hosts, "").is_none(),
            "the carousel is still moving"
        );
        s.anim = Spring::rest(1.0);
        assert!(s.wants_shelf(&hosts, "").is_none(), "a fetch would wake it");
    }

    /// A pin's Confirm connects with that preset (one-off); the overlay title
    /// names the host and the preset.
    #[test]
    fn pinned_card_connects_with_its_preset() {
        let mut settings = ctx_settings();
        let mut pinned = host("ab\0p1", true, true, false);
        pinned.name = "Tower".into();
        pinned.pin = Some(crate::model::PresetChip {
            id: "p1".into(),
            name: "Work".into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        });
        let hosts = [pinned];
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = HomeScreen::new();
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        let intent = fx.connect.expect("a pinned card connects");
        assert_eq!(intent.preset.as_deref(), Some("p1"));
        assert_eq!(intent.title, "Tower · Work");
    }

    /// Connect on a host with a game up opens the desktop, and the takeover names the host.
    #[test]
    fn a_running_hosts_connect_names_the_host() {
        let mut settings = ctx_settings();
        let hosts = [HostRow {
            running: "Elden Ring".into(),
            ..host("busy", true, true, false)
        }];
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = HomeScreen::new();
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        let intent = fx.connect.expect("a connect");
        assert_eq!(intent.title, "busy");
        assert_eq!(intent.launch, None, "Connect launches nothing");
    }

    #[test]
    fn add_tile_is_always_last() {
        let mut settings = ctx_settings();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        let mut s = HomeScreen::new();
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(
            matches!(fx.nav, Some(crate::screens::Nav::Push(b)) if matches!(*b, Screen::AddHost(_)))
        );
    }

    /// With Auto-wake off a sleeping card reads Offline and promises no wake. Its Wake verb,
    /// the explicit one, stays.
    #[test]
    fn a_sleeping_card_promises_no_wake_with_auto_wake_off() {
        let asleep = HostRow {
            online: false,
            can_wake: true,
            ..HostRow::fixture("aa", "Tower")
        };
        assert_eq!(host_status(&asleep), Status::OfflineWakes);
        let off = HostRow {
            auto_wake_off: true,
            ..asleep
        };
        assert_eq!(host_status(&off), Status::Offline);
        let mut settings = ctx_settings();
        let library = crate::library::LibraryShared::default();
        let ctx = Ctx::test(&mut settings, &library);
        assert!(verbs(&Slot::Host(&off), &ctx).contains(&Verb::Wake));
    }

    /// What a saved card reads for each set of flags its row carries. A card that is not
    /// paired reads Not paired whatever its pin: the console has no first-use trust, so OK on
    /// it pairs.
    #[test]
    fn a_saved_cards_status_follows_its_row() {
        let online = HostRow::fixture("aa", "Tower");
        let asleep = HostRow {
            online: false,
            ..online.clone()
        };
        let wakes = HostRow {
            can_wake: true,
            ..asleep.clone()
        };
        let unpaired = HostRow {
            paired: false,
            ..online.clone()
        };
        let up = |h: &HostRow| HostRow {
            running: "Hades".into(),
            ..h.clone()
        };
        let here = |h: &HostRow| HostRow {
            local: true,
            ..h.clone()
        };
        let unpinned = |h: &HostRow| HostRow {
            fp_hex: String::new(),
            ..h.clone()
        };
        let hades = || Status::Playing("Hades".into());
        let rows = [
            ("asleep", asleep.clone(), Status::Offline),
            ("asleep with a MAC", wakes.clone(), Status::OfflineWakes),
            (
                "asleep, Auto-wake off",
                HostRow {
                    auto_wake_off: true,
                    ..wakes.clone()
                },
                Status::Offline,
            ),
            ("asleep, this device's own", here(&wakes), Status::Offline),
            (
                "asleep beats not paired",
                HostRow {
                    paired: false,
                    ..unpinned(&up(&wakes))
                },
                Status::OfflineWakes,
            ),
            ("not paired", unpinned(&unpaired), Status::NotPaired),
            (
                "not paired, with a pin",
                here(&up(&unpaired)),
                Status::NotPaired,
            ),
            ("paired, without a pin", unpinned(&online), Status::Online),
            ("a game up", up(&online), hades()),
            (
                "a game up on this device's own",
                here(&up(&online)),
                hades(),
            ),
            ("this device's own", here(&online), Status::Here),
            (
                "online with a MAC",
                HostRow {
                    can_wake: true,
                    ..online.clone()
                },
                Status::Online,
            ),
        ];
        for (why, h, want) in rows {
            assert_eq!(host_status(&h), want, "{why}");
        }
    }

    /// Back offers Quit only where the app can close itself.
    #[test]
    fn quit_is_hinted_only_where_the_app_can_quit() {
        let mut settings = ctx_settings();
        let library = crate::library::LibraryShared::default();
        for (platform, tv, quits) in [
            (crate::platform::Platform::Android, false, true),
            (crate::platform::Platform::Apple, false, true),
            (crate::platform::Platform::Apple, true, false),
        ] {
            let device = crate::screens::Device {
                platform,
                tv,
                ..crate::screens::Device::test()
            };
            let ctx = Ctx {
                device: &device,
                ..Ctx::test(&mut settings, &library)
            };
            let hints = HomeScreen::new().hints(&ctx);
            assert_eq!(
                hints.iter().any(|h| h.key == HintKey::Back),
                quits,
                "{platform:?} tv={tv}"
            );
        }
    }

    /// Right goes through the tree, three presses between frames included (the culled
    /// tiles are still targets), and the plate lands on the tile focus reached.
    #[test]
    fn the_row_moves_through_the_tree_and_the_plate_lands() {
        let mut settings = ctx_settings();
        let hosts = [
            host("a", true, true, false),
            host("b", true, true, false),
            host("c", true, true, false),
            host("d", true, true, false),
        ];
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        let mut s = HomeScreen::new();
        let frame = |s: &mut HomeScreen, ctx: &mut Ctx, surface: &mut skia_safe::Surface| {
            ctx.t += 1.0 / 60.0;
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, ctx);
        };
        for _ in 0..60 {
            frame(&mut s, &mut ctx, &mut surface);
        }
        let mut fx = Outbox::default();
        for _ in 0..3 {
            s.menu(MenuEvent::Move(MenuDir::Right), &mut ctx, &mut fx);
        }
        assert_eq!(
            s.cursor, 3,
            "three presses in one frame reach the fourth tile"
        );
        let mut landed = false;
        for _ in 0..120 {
            frame(&mut s, &mut ctx, &mut surface);
            landed |= !s.tree.plate_busy();
        }
        let (plate, _) = s.tree.plate_rect().unwrap();
        let tile = s.tree.rect(HomeScreen::tile_id("d")).unwrap();
        assert!(
            (plate.center_x() - tile.center_x()).abs() < 0.5,
            "{plate:?} vs {tile:?}"
        );
        assert!(
            landed,
            "the plate lands and its sweep ends within two seconds"
        );
    }

    /// Settings that group the hosts by status, and a ui whose focus plate does not draw.
    fn grouped() -> (pf_client_core::trust::Settings, &'static Frame) {
        let mut settings = ctx_settings();
        settings
            .extra
            .insert(HOST_GROUPING_KEY.into(), "status".into());
        let ui: &'static Frame = Box::leak(Box::default());
        ui.el.set_dormant(true);
        (settings, ui)
    }

    /// With the hosts grouped, the caption's room over the row moves the games down too: they
    /// keep their air under the verbs.
    #[test]
    fn grouped_hosts_keep_the_air_over_the_games() {
        let desk = host("desk", true, true, false);
        let hosts = [desk.clone()];
        let (mut settings, ui) = grouped();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ui,
            ..Ctx::test(&mut settings, &library)
        };
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        let mut s = HomeScreen::new();
        s.set_shelf(LibraryScreen::embedded(&desk));
        for _ in 0..3 {
            ctx.t += 1.0 / 60.0;
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        }
        let verb = s.tree.rect(verb_id(0)).expect("the first verb");
        let air = s.shelf_rect.top - verb.bottom;
        assert!(
            (air - GAMES_AIR as f32).abs() < 0.01,
            "{air} over the games"
        );
    }

    /// A group's caption arrives with its card: on the entrance's first frame neither shows,
    /// and once the card has landed the caption stands over it.
    #[test]
    fn a_group_caption_fades_in_with_its_card() {
        let hosts = [host("desk", true, true, false)];
        let (mut settings, ui) = grouped();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ui,
            ..Ctx::test(&mut settings, &library)
        };
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        let mut s = HomeScreen::new();
        // Lit pixels between the screen's top and the card's: the caption alone stands there.
        let mut caption = |s: &mut HomeScreen, ctx: &mut Ctx| {
            surface.canvas().clear(skia_safe::Color::BLACK);
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, ctx);
            let card = s.tree.rect(HomeScreen::tile_id("desk")).unwrap();
            let px = surface.peek_pixels().unwrap();
            let (top, bottom) = (rect.top as i32, card.top as i32 - 2);
            (top..bottom)
                .flat_map(|y| (0..1280).map(move |x| (x, y)))
                .filter(|&p| px.get_color(p).r() > 40)
                .count()
        };
        assert_eq!(
            caption(&mut s, &mut ctx),
            0,
            "the caption came before its card"
        );
        for _ in 0..60 {
            ctx.t += 1.0 / 60.0;
            caption(&mut s, &mut ctx);
        }
        assert!(
            caption(&mut s, &mut ctx) > 0,
            "the caption stands over its card"
        );
    }

    /// The verbs' scroll spans the screen over the row; a card under it still takes the
    /// pointer. Hover focuses a card, and a press on the focused card connects.
    #[test]
    fn a_mouse_focuses_a_card_and_connects_on_it() {
        let mut settings = ctx_settings();
        let hosts = [host("a", true, true, false), host("b", true, true, false)];
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        let mut s = HomeScreen::new();
        for _ in 0..60 {
            ctx.t += 1.0 / 60.0;
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        }
        let b = s.tree.rect(HomeScreen::tile_id("b")).unwrap();
        let at = |kind| Pointer {
            x: f64::from(b.center_x()),
            y: f64::from(b.center_y()),
            kind,
        };
        let mut fx = Outbox::default();
        assert!(s.pointer(at(PointerKind::Move), &mut ctx, &mut fx));
        assert_eq!(s.cursor, 1, "hover focuses the card");
        s.pointer(at(PointerKind::Press), &mut ctx, &mut fx);
        assert!(fx.connect.is_some(), "a press on the focused card connects");
    }

    /// The row follows Settings: a sort inside bands, Online before Offline, presets by name
    /// with "No preset" last, and a host never connected to last under Last connected. Ties
    /// keep the order the host sent.
    #[test]
    fn the_row_follows_the_order_settings() {
        let chip = |name: &str| crate::model::PresetChip {
            id: name.into(),
            name: name.into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        };
        let row = || {
            let mut c = host("charlie", true, false, false);
            c.last_used = Some(30);
            c.bound_preset = Some(chip("Travel"));
            let mut a = host("alpha", true, true, false);
            a.last_used = Some(10);
            let b = host("Bravo", true, true, false);
            vec![c, a, b]
        };
        let order = |sort: &str, grouping: &str| -> Vec<String> {
            let mut s = pf_client_core::trust::Settings::default();
            s.extra.insert(HOST_SORT_KEY.into(), sort.into());
            s.extra.insert(HOST_GROUPING_KEY.into(), grouping.into());
            let mut hosts = row();
            arrange(&mut hosts, &s);
            hosts.into_iter().map(|h| h.key).collect()
        };
        assert_eq!(order("added", "none"), ["charlie", "alpha", "Bravo"]);
        assert_eq!(order("name", "none"), ["alpha", "Bravo", "charlie"]);
        assert_eq!(
            order("lastConnected", "none"),
            ["charlie", "alpha", "Bravo"]
        );
        assert_eq!(order("name", "status"), ["alpha", "Bravo", "charlie"]);
        assert_eq!(order("added", "status"), ["alpha", "Bravo", "charlie"]);
        assert_eq!(order("name", "preset"), ["charlie", "alpha", "Bravo"]);
        // Apple's older spelling of the preset grouping still groups.
        assert_eq!(order("name", "profile"), ["charlie", "alpha", "Bravo"]);
        let travel = row().remove(0);
        assert_eq!(group_of(&travel, "preset").as_deref(), Some("Travel"));
        assert_eq!(group_of(&travel, "status").as_deref(), Some("Offline"));
        assert_eq!(group_of(&travel, "none"), None);
    }
}
