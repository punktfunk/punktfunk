//! What Home knows between two inputs, and the one place it acts.
//!
//! Focus is the tree's. Home keeps what the tree says of it: the tile the row goes by, whether a
//! verb or the games have focus instead, and the tile the row came to rest on.

use super::{action_text, ActionTile};
use super::{
    default_key, host_status, is_default, offer, on_ok, playing_side, preset, run_verb, slot_at,
    status, verbs, OnOk, Slot, Verb, ADD_KEY, SCAN_KEY, UPDATE_KEY,
};
use crate::glyphs::{Hint, HintKey};
use crate::model::{ConsoleCmd, HostRow};
use crate::screens::add_host::AddHost;
use crate::screens::card_menu::CardMenu;
use crate::screens::library::LibraryScreen;
use crate::screens::pair::{Offer, PairScreen};
use crate::screens::{update, ConnectIntent, Ctx, Focus, Outbox, Screen, ScreenState, ScreenView};
use crate::shell::Tab;
use crate::view::Hosted;
use pf_client_core::menu_nav::MenuPulse;
use std::borrow::Cow;

/// The keys of the actions after the hosts. Only a version on offer has the last one.
const ACTIONS: [&str; 3] = [ADD_KEY, SCAN_KEY, UPDATE_KEY];

/// Where focus is on Home.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Spot {
    /// On the tile the row goes by.
    #[default]
    Tile,
    /// On that tile's verb `i`.
    Verb(usize),
    /// In the games under the row, which are no part of the tree.
    Games,
}

/// What a verb's node is called. Host keys start with no `\0`.
pub(super) fn verb_id(i: usize) -> String {
    format!("\0verb{i}")
}

/// The keys of the row's tiles: the hosts', then the actions'.
pub(super) fn keys<'c>(ctx: &'c Ctx) -> impl Iterator<Item = String> + 'c {
    let actions = &ACTIONS[..2 + usize::from(offer(ctx).is_some())];
    let actions = actions.iter().map(|k| k.to_string());
    ctx.hosts.iter().map(|h| h.key.clone()).chain(actions)
}

#[derive(Default)]
pub(super) struct Home {
    /// The tile the row goes by. Hosts come and go around it, so its key says which it is.
    pub(super) key: Option<String>,
    pub(super) on: Spot,
    /// The tile the row came to rest on, while it is still the row's.
    rests: Option<String>,
    /// Browse games asked for the games; focus goes down once they have titles.
    browse: bool,
    /// A finger drags the page up or down.
    pub(super) held: bool,
    /// The games of the host the row rested on last, a screen of their own.
    pub(super) shelf: Option<Box<LibraryScreen>>,
}

pub(super) enum Msg {
    /// Focus is on the tile with this key.
    Reached(String),
    ReachedVerb(usize),
    /// The row stands on the tile with this key.
    Rests(String),
    Go(Spot),
    /// OK on the row's tile.
    Open,
    Run(Verb),
    /// The menu of the row's host.
    Options,
    Settings,
    /// What Home shows is another thing now. The row's tile was the `at`th.
    Changed {
        at: usize,
    },
    /// A finger took the page or let go of it.
    Held(bool),
    /// The games of the host the row rests on.
    Shelf(Box<LibraryScreen>),
    /// Down to the games of the row's host, once they are here. Refused where there will be none:
    /// at a host that is offline or not paired.
    Browse,
}

impl ScreenState for Home {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::Reached(key) => {
                self.on = Spot::Tile;
                // The row's own tile again: a jump from a verb found no tile further on.
                if self.key.as_ref() == Some(&key) {
                    return Some(MenuPulse::Boundary);
                }
                self.key = Some(key);
                (self.rests, self.browse) = (None, false);
                Some(MenuPulse::Move)
            }
            Msg::ReachedVerb(i) => {
                self.on = Spot::Verb(i);
                Some(MenuPulse::Move)
            }
            Msg::Rests(key) => {
                self.rests = Some(key);
                None
            }
            Msg::Go(to) => {
                self.go(to, ctx, fx);
                Some(MenuPulse::Move)
            }
            Msg::Open => {
                self.open(ctx, fx);
                Some(MenuPulse::Confirm)
            }
            Msg::Run(verb) => {
                if let Slot::Host(h) = self.slot(ctx.hosts) {
                    run_verb(verb, h, ctx, fx);
                }
                Some(MenuPulse::Confirm)
            }
            Msg::Options => match self.focused(ctx.hosts) {
                Some(h) => {
                    fx.options(CardMenu::for_host(h));
                    Some(MenuPulse::Confirm)
                }
                None => Some(MenuPulse::Boundary),
            },
            Msg::Settings => {
                fx.tab = Some(Tab::Settings);
                Some(MenuPulse::Confirm)
            }
            Msg::Changed { at } => {
                self.keep(at, ctx);
                if !self.has(self.on, ctx) {
                    self.go(Spot::Tile, ctx, fx);
                }
                self.browse_down(ctx, fx);
                None
            }
            Msg::Held(on) => {
                self.held = on;
                None
            }
            Msg::Shelf(shelf) => {
                self.shelf = Some(shelf);
                if self.below() {
                    self.go(Spot::Tile, ctx, fx);
                }
                None
            }
            Msg::Browse => {
                let focused = self.focused(ctx.hosts);
                self.browse = focused.is_some_and(|h| h.paired && h.online);
                let taken = self.browse.then_some(MenuPulse::Move);
                self.browse_down(ctx, fx);
                taken
            }
        }
    }

    fn title(&self) -> String {
        pf_l10n::console::console_home_title().into()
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

    /// The focused tile as a screen reader speaks it: the name, then what the card draws
    /// round it — the line, the preset, the star and who plays.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        if let Some(shelf) = self.shelf() {
            return shelf.announcement(ctx);
        }
        let hosts = ctx.hosts;
        let slot = self.slot(hosts);
        if let (Spot::Verb(i), Slot::Host(h)) = (self.on, &slot) {
            if let Some(verb) = verbs(&slot, ctx).get(i) {
                return Some(verb.label(h).trim_end_matches('\u{2026}').to_string());
            }
        }
        let say = |(title, sub): (&str, Cow<str>)| format!("{title}, {sub}");
        Some(match slot {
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
}

impl Home {
    /// Focus goes to `to`, or to the row's tile where there is no such thing. The games show their
    /// own focus only while they have it.
    fn go(&mut self, to: Spot, ctx: &Ctx, fx: &mut Outbox) {
        let to = if self.has(to, ctx) { to } else { Spot::Tile };
        let below = to == Spot::Games;
        let turns = self.below() != below;
        self.on = to;
        self.browse &= !below;
        if let Some(shelf) = self.shelf.as_mut().filter(|_| turns) {
            shelf.set_quiet(!below);
        }
        fx.focus = match to {
            Spot::Tile => self.key.clone().map(Focus::On),
            Spot::Verb(i) => Some(Focus::On(verb_id(i))),
            Spot::Games => Some(Focus::Away),
        };
    }

    /// Whether there is such a thing for focus to be on.
    fn has(&self, spot: Spot, ctx: &Ctx) -> bool {
        match spot {
            Spot::Tile => true,
            Spot::Verb(i) => i < verbs(&self.slot(ctx.hosts), ctx).len(),
            Spot::Games => self.shelf_live(ctx.hosts),
        }
    }

    /// Down to the games, where that was asked for and they have titles by now.
    fn browse_down(&mut self, ctx: &Ctx, fx: &mut Outbox) {
        if self.browse && self.games(ctx.hosts) {
            self.go(Spot::Games, ctx, fx);
        }
    }

    fn open(&self, ctx: &Ctx, fx: &mut Outbox) {
        match on_ok(&self.slot(ctx.hosts)) {
            OnOk::Add => fx.push(Screen::AddHost(Hosted::of(AddHost::new()))),
            OnOk::Rescan => {
                fx.cmds.push(ConsoleCmd::Probe);
                fx.toast = Some(pf_l10n::client::hosts_scanning().into());
            }
            OnOk::Update => {
                if let Some(screen) = ctx.device.update.as_ref().and_then(update::open) {
                    fx.push(screen);
                }
            }
            OnOk::Pair(h) => {
                let pair = PairScreen::new(h, &ctx.device.name, Offer::Any);
                fx.push(Screen::Pair(pair));
            }
            OnOk::Games => fx.tab = Some(Tab::Games),
            OnOk::WakeConnect(h) => fx.cmds.push(ConsoleCmd::wake(&h.key, true)),
            OnOk::Connect(h) => fx.connect = Some(ConnectIntent::to_host(h, None)),
        }
    }

    /// Where the row's tile is gone, the row goes by the one that took its place, the `at`th, from
    /// here on, also if it comes back. It rests on that if it was at rest. The update tile is
    /// nobody's heir.
    fn keep(&mut self, at: usize, ctx: &Ctx) {
        if self.key.is_none() || keys(ctx).any(|k| self.key.as_ref() == Some(&k)) {
            return;
        }
        let heir = keys(ctx).nth(at.min(ctx.hosts.len() + 1));
        self.rests = heir.clone().filter(|_| self.rests());
        self.key = heir;
    }

    /// The place of the row's tile among `hosts` and the actions after them. It is the first until
    /// focus reaches one. A tile that is gone counts as Add, which is always there, until
    /// [`Self::keep`] has its heir.
    pub(super) fn at(&self, hosts: &[HostRow]) -> usize {
        let Some(key) = self.key.as_deref() else {
            return 0;
        };
        let mut keys = hosts.iter().map(|h| h.key.as_str()).chain(ACTIONS);
        keys.position(|k| k == key).unwrap_or(hosts.len())
    }

    pub(super) fn focused<'h>(&self, hosts: &'h [HostRow]) -> Option<&'h HostRow> {
        hosts.get(self.at(hosts))
    }

    pub(super) fn slot<'h>(&self, hosts: &'h [HostRow]) -> Slot<'h> {
        slot_at(self.at(hosts), hosts)
    }

    /// Whether the row stands on its tile, and is not on the way there. It stands on the first
    /// until focus reaches one.
    pub(super) fn rests(&self) -> bool {
        self.rests == self.key
    }

    /// Focus is in the games, not the row.
    pub(super) fn below(&self) -> bool {
        self.on == Spot::Games
    }

    /// The games that focus is in.
    pub(super) fn shelf(&self) -> Option<&LibraryScreen> {
        self.shelf.as_deref().filter(|_| self.below())
    }

    /// The games are the focused card's, and stand under the row.
    pub(super) fn shelf_live(&self, hosts: &[HostRow]) -> bool {
        let focused = self.focused(hosts);
        (self.shelf.as_ref()).is_some_and(|s| focused.is_some_and(|h| s.shelf_of(h)))
    }

    /// The games have titles to walk, so focus can go down to them.
    pub(super) fn games(&self, hosts: &[HostRow]) -> bool {
        self.shelf_live(hosts) && self.shelf.as_ref().is_some_and(|s| s.has_titles())
    }
}
