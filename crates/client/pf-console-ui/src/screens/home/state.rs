//! What Home knows between two inputs, and the one place it acts.
//!
//! Focus is the tree's. Home keeps what the tree says of it: the tile the row goes by, whether a
//! verb or the games have focus instead, and the tile the row came to rest on. Where a step moves
//! focus to somewhere no direction leads, it leaves the [`Spot`] in [`Home::ask`].

use super::{on_ok, run_verb, slot_at, OnOk, Slot, Verb, ADD_KEY, SCAN_KEY, UPDATE_KEY};
use crate::model::{ConsoleCmd, HostRow};
use crate::screens::add_host::AddHostScreen;
use crate::screens::card_menu::CardMenu;
use crate::screens::pair::{Offer, PairScreen};
use crate::screens::{update, ConnectIntent, Ctx, Outbox, Screen};
use crate::shell::Tab;
use pf_client_core::menu_nav::MenuPulse;

/// The keys of the actions after the hosts. Only a version on offer has the last one.
pub(super) const ACTIONS: [&str; 3] = [ADD_KEY, SCAN_KEY, UPDATE_KEY];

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

#[derive(Default)]
pub(super) struct Home {
    /// The tile the row goes by. Hosts come and go around it, so its key says which it is.
    pub(super) key: Option<String>,
    /// Its place at the last input or frame, for once its key is gone.
    at: usize,
    pub(super) on: Spot,
    /// The tile the row came to rest on, while it is still the row's.
    rests: Option<String>,
    /// Browse games asked for the games; focus goes down once they have titles.
    pub(super) browse: bool,
    /// Where focus has to go.
    pub(super) ask: Option<Spot>,
}

pub(super) enum Msg {
    /// Focus is on the tile with this key, the `usize`th.
    Reached(String, usize),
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
}

impl Home {
    pub(super) fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::Reached(key, at) => {
                self.on = Spot::Tile;
                // The row's own tile again: a jump from a verb found no tile further on.
                if self.key.as_ref() == Some(&key) {
                    return Some(MenuPulse::Boundary);
                }
                (self.key, self.at) = (Some(key), at);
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
                self.go(to);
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
        }
    }

    /// Focus is to go `to`. The tree has it there before the next frame.
    pub(super) fn go(&mut self, to: Spot) {
        (self.on, self.ask) = (to, Some(to));
        self.browse &= to != Spot::Games;
    }

    fn open(&self, ctx: &Ctx, fx: &mut Outbox) {
        match on_ok(&self.slot(ctx.hosts)) {
            OnOk::Add => fx.push(Screen::AddHost(AddHostScreen::new())),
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

    /// The place of the row's tile among `hosts` and the actions after them. A tile whose key is
    /// gone has left its place to the next one.
    pub(super) fn at(&self, hosts: &[HostRow]) -> usize {
        let keys = hosts.iter().map(|h| h.key.as_str()).chain(ACTIONS);
        let key = self.key.as_deref();
        let place = keys.enumerate().find(|(_, k)| Some(*k) == key);
        place.map_or(self.at.min(hosts.len() + 1), |(i, _)| i)
    }

    /// Finds the row's tile again among `hosts`. Where it is gone, the row goes by the tile that
    /// took its place from here on, also if it comes back, and rests on it if it was at rest.
    pub(super) fn keep(&mut self, hosts: &[HostRow]) {
        self.at = self.at(hosts);
        let Some(key) = &self.key else {
            return;
        };
        let now = match hosts.get(self.at) {
            Some(h) => &h.key,
            None => ACTIONS[self.at - hosts.len()],
        };
        if key != now {
            let now = Some(now.to_owned());
            self.rests = now.clone().filter(|_| self.rests());
            self.key = now;
        }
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
}
