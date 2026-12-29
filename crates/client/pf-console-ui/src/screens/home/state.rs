//! What Home knows between two inputs, and the one place it acts.
//!
//! Focus is the tree's. Home keeps what the tree says of it: the tile the row goes by, whether a
//! verb or the games have focus instead, and the tile the row came to rest on. The games are a
//! state of their own that Home holds. Their messages come through Home, which takes the steps that
//! lead from the hosts to the games and back.

use super::{action_text, ActionTile};
use super::{
    default_key, host_status, is_default, offer, on_ok, playing_side, preset, run_verb, slot_at,
    status, verbs, OnOk, Slot, Verb, ADD_KEY, SCAN_KEY, UPDATE_KEY,
};
use crate::glyphs::{Hint, HintKey};
use crate::model::{ConsoleCmd, HostRow};
use crate::screens::add_host::AddHost;
use crate::screens::card_menu::CardMenu;
use crate::screens::library::{self, Library};
use crate::screens::pair::{Offer, Pair};
use crate::screens::{update, ConnectIntent, Ctx, Focus, Outbox, Screen, ScreenState};
use crate::shell::Tab;
use crate::view::Hosted;
use pf_client_core::menu_nav::{MenuDir, MenuPulse};
use std::borrow::Cow;

/// The keys of the actions after the hosts. Only a version on offer has the last one.
const ACTIONS: [&str; 3] = [ADD_KEY, SCAN_KEY, UPDATE_KEY];

/// Where focus is on Home.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Spot {
    /// On the tile the row goes by.
    #[default]
    Tile,
    /// On that tile's verb `i`.
    Verb(usize),
    /// In the games under the row. Which title that is, they know.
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
pub(crate) struct Home {
    /// The tile the row goes by: a host's key, or an action's sentinel. Hosts come and go around it,
    /// so its key says which it is.
    pub(crate) key: Option<String>,
    pub(super) on: Spot,
    /// The tile the row came to rest on, while it is still the row's.
    rests: Option<String>,
    /// Browse games asked for the games; focus goes down once they have titles.
    browse: bool,
    /// The games of the host the row rested on last. Boxed: every other screen is small.
    pub(super) games: Option<Box<Library>>,
}

pub(crate) enum Msg {
    /// Focus is on the tile with this key.
    Reached(String),
    ReachedVerb(usize),
    /// The row stands on the tile with this key.
    Rests(String),
    Go(Spot),
    /// Back from the verbs or the games, to the row.
    Back,
    /// OK on the row's tile.
    Open,
    Run(Verb),
    /// The menu of the row's host.
    Options,
    Settings,
    /// What Home shows is another thing now. The row's tile was the `at`th, and `games` is what the
    /// games are to follow.
    Changed {
        at: usize,
        games: Option<library::Msg>,
    },
    /// The games' own.
    Games(library::Msg),
    /// Fetch the games of the host the row rests on, if they are to stand under it and do not. The
    /// shell says so before each frame in which no connect is up.
    Fetch,
    /// Down to the games of the row's host, once they are here. Refused where there will be none:
    /// at a host that is offline or not paired.
    Browse,
}

impl ScreenState for Home {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::Reached(key) => {
                self.up(Spot::Tile, ctx);
                // The row's own tile again: a jump from a verb found no tile further on.
                if self.key.as_ref() == Some(&key) {
                    return Some(MenuPulse::Boundary);
                }
                self.key = Some(key);
                (self.rests, self.browse) = (None, false);
                Some(MenuPulse::Move)
            }
            Msg::ReachedVerb(i) => {
                self.up(Spot::Verb(i), ctx);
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
            Msg::Back => {
                self.go(Spot::Tile, ctx, fx);
                Some(MenuPulse::Back)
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
            Msg::Changed { at, games } => {
                if let (Some(msg), Some(games)) = (games, self.games.as_mut()) {
                    games.step(msg, ctx, fx);
                }
                // The games send focus to their own title, which is where it is only while it is there.
                fx.focus = fx.focus.take().filter(|_| self.below());
                self.keep(at, ctx);
                if !self.has(self.on, ctx) {
                    self.go(Spot::Tile, ctx, fx);
                }
                self.browse_down(ctx, fx);
                None
            }
            Msg::Games(msg) => self.in_games(msg, ctx, fx),
            Msg::Fetch => {
                let host = self.wants_shelf(ctx.hosts, &ctx.library.req().host)?;
                self.games = Some(Box::new(Library::embedded(host)));
                fx.cmds.push(ConsoleCmd::fetch_library(host));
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
            let word = match ctx.console.device_actions().is_empty() {
                true => pf_l10n::console::console_hint_quit(),
                false => pf_l10n::client::hostcard_section_power(),
            };
            hints.push(Hint::new(HintKey::Back, word));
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
    /// Focus goes to `to`, or to the row's tile where there is no such thing.
    fn go(&mut self, to: Spot, ctx: &Ctx, fx: &mut Outbox) {
        let to = if self.has(to, ctx) { to } else { Spot::Tile };
        self.on = to;
        self.browse &= to != Spot::Games;
        fx.focus = match to {
            Spot::Tile => self.key.clone(),
            Spot::Verb(i) => Some(verb_id(i)),
            Spot::Games => self.games.as_ref().map(|g| g.on(ctx)),
        }
        .map(Focus::On);
    }

    /// Focus is on `on`, over the games.
    fn up(&mut self, on: Spot, ctx: &Ctx) {
        self.on = on;
        if let Some(games) = self.games.as_mut() {
            games.rise(ctx);
        }
    }

    /// Whether there is such a thing for focus to be on. Focus in the games stays while their titles
    /// are on the way.
    fn has(&self, spot: Spot, ctx: &Ctx) -> bool {
        match spot {
            Spot::Tile => true,
            Spot::Verb(i) => i < verbs(&self.slot(ctx.hosts), ctx).len(),
            Spot::Games => (self.live(ctx.hosts)).is_some_and(|g| g.has_titles() || g.loads()),
        }
    }

    /// A message of the games, which stand under the row's host. A step up out of their top row is
    /// Home's. A wheel's notch on them while focus is on the hosts counts from that row too, so that
    /// the page moves with it.
    fn in_games(&mut self, msg: library::Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        use library::Msg as Its;
        let titles = self.live(ctx.hosts)?.has_titles();
        if let (Its::Wheel(by, _), false) = (&msg, self.below()) {
            if *by <= 0 || !titles {
                return None;
            }
            self.go(Spot::Games, ctx, fx);
            let went = self.games.as_mut()?.step(msg, ctx, fx);
            if matches!(went, Some(MenuPulse::Boundary)) {
                // One row has no next: focus stays in it.
                self.go(Spot::Games, ctx, fx);
            }
            return Some(MenuPulse::Move);
        }
        let games = self.games.as_mut()?;
        let to = match msg {
            Its::Reached(..) => {
                (self.on, self.browse) = (Spot::Games, false);
                None
            }
            Its::Go(MenuDir::Up, cols) if games.on_top(cols, ctx) => Some(Spot::Verb(0)),
            Its::Wheel(by, cols) if by < 0 && games.on_top(cols, ctx) => Some(Spot::Tile),
            _ => None,
        };
        let Some(to) = to else {
            return games.step(msg, ctx, fx);
        };
        self.go(to, ctx, fx);
        Some(MenuPulse::Move)
    }

    /// The host whose games the row wants now: the one it rests on, when paired, saved and online,
    /// and when `library_host` (the host of the fetch the shared list answers) is not already
    /// its. A sleeping host is left alone: a fetch wakes it.
    pub(crate) fn wants_shelf<'h>(
        &self,
        hosts: &'h [HostRow],
        library_host: &str,
    ) -> Option<&'h HostRow> {
        let h = self.focused(hosts)?;
        let current = self.live(hosts).is_some() && library_host == h.fp_hex;
        (self.rests() && h.paired && h.saved && h.online && !current).then_some(h)
    }

    /// Down to the games, where that was asked for and they have titles by now.
    fn browse_down(&mut self, ctx: &Ctx, fx: &mut Outbox) {
        if self.browse && self.live(ctx.hosts).is_some_and(|g| g.has_titles()) {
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
                let pair = Pair::new(h, &ctx.device.name, Offer::Any);
                fx.push(Screen::Pair(Hosted::of(pair)));
            }
            OnOk::Games => fx.tab = Some(Tab::Games),
            OnOk::Details(h) => {
                fx.push(Screen::CardMenu(Hosted::of(CardMenu::host_details(h))));
            }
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

    pub(crate) fn focused<'h>(&self, hosts: &'h [HostRow]) -> Option<&'h HostRow> {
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
    pub(crate) fn shelf(&self) -> Option<&Library> {
        self.games.as_deref().filter(|_| self.below())
    }

    /// The games, wherever focus is, for what the shell hands them: covers.
    pub(crate) fn games_mut(&mut self) -> Option<&mut Library> {
        self.games.as_deref_mut()
    }

    /// The games, while they are the focused card's and stand under the row.
    pub(super) fn live(&self, hosts: &[HostRow]) -> Option<&Library> {
        let focused = self.focused(hosts)?;
        self.games.as_deref().filter(|g| g.shelf_of(focused))
    }
}
