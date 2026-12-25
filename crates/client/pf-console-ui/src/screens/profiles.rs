//! Who plays: one circle per profile on a host, its name under it (`profiles-and-seats.md`
//! §10.2). Three ways in, one screen:
//!
//! - A connect that needs a pick ([`pf_client_core::profiles::picker_decision`]): OK plays as
//!   the focused profile. Remember on this device, off until turned on, saves the pick.
//! - A host card's profile verb or its menu's Switch profile: OK remembers the focused
//!   profile; Ask every time forgets it, so every connect asks.
//! - The Games tab's host pill: the paired hosts over the circles, which follow the focused
//!   host. OK on a host shows its games; OK on a circle also remembers that profile.
//!
//! Back changes nothing. [`mod@view`] is what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::model::{ConsoleCmd, HostRow, ProfilesAnswer};
use crate::screens::{ConnectIntent, Ctx, Outbox, ProfileAsk, Screen, ScreenState, Seated};
use crate::view::Hosted;
use crate::widgets::avatar::picture_known;
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::profiles::{ListedProfile, ProfilePick};
use pf_client_core::sides::SideId;
use std::collections::{BTreeMap, BTreeSet};

mod view;

/// The hosts a Games tab can show: the own card of each saved host that lists its games.
pub(crate) fn paired_hosts(hosts: &[HostRow]) -> impl Iterator<Item = &HostRow> {
    hosts
        .iter()
        .filter(|h| h.answers() && h.saved && h.pin.is_none())
}

/// What each paired host listed of its profiles this run, by fingerprint, and the profile
/// each one last played as. The shell fills it from every answer; screens read it.
#[derive(Default)]
pub(crate) struct ProfileBook {
    listed: BTreeMap<String, Vec<ListedProfile>>,
    /// Hosts asked and not yet answered.
    asked: Vec<String>,
    /// The id this run last played as on each host: it leads the next picker there.
    last: BTreeMap<String, String>,
    /// Picture URLs asked since a host last listed its profiles. That list is what retries.
    pictures: BTreeSet<String>,
    /// The shell never asks ([`crate::shell::ConsoleOptions::profiles`]): nothing is listed
    /// and who plays is never a choice.
    silent: bool,
}

/// The book of a test context that has learned nothing.
#[cfg(test)]
pub(crate) static NO_PROFILES: ProfileBook = ProfileBook {
    listed: BTreeMap::new(),
    asked: Vec::new(),
    last: BTreeMap::new(),
    pictures: BTreeSet::new(),
    silent: false,
};

impl ProfileBook {
    pub(crate) fn new(asks: bool) -> ProfileBook {
        ProfileBook {
            silent: !asks,
            ..ProfileBook::default()
        }
    }

    /// The shell asks hosts for their profiles.
    pub(crate) fn asks(&self) -> bool {
        !self.silent
    }

    pub(crate) fn listed(&self, fp: &str) -> Option<&[ListedProfile]> {
        self.listed.get(fp).map(Vec::as_slice)
    }

    /// Who plays on `h` is a choice: the shell asks, and `h` listed two profiles or more or
    /// remembers one.
    pub(crate) fn choice(&self, h: &HostRow) -> bool {
        !self.silent
            && h.answers()
            && (h.remembered().is_some() || self.listed(&h.fp_hex).is_some_and(|l| l.len() > 1))
    }

    /// `fp` answered. A failed answer keeps what it listed before.
    pub(crate) fn learn(&mut self, fp: &str, answer: &ProfilesAnswer) {
        self.asked.retain(|f| f != fp);
        match answer {
            ProfilesAnswer::Listed(l) => {
                self.listed.insert(fp.into(), l.clone());
                self.pictures.clear();
            }
            ProfilesAnswer::NoProfiles => drop(self.listed.insert(fp.into(), Vec::new())),
            ProfilesAnswer::Failed(_) => {}
        }
    }

    /// Note an ask of `fp`. `false` when one is already out.
    pub(crate) fn ask(&mut self, fp: &str) -> bool {
        let fresh = !self.asked.iter().any(|f| f == fp);
        if fresh {
            self.asked.push(fp.into());
        }
        fresh
    }

    pub(crate) fn asked(&self) -> &[String] {
        &self.asked
    }

    /// The pictures `h` shows that nothing has asked for: its saved pick's and its rows'. Noted
    /// as asked, so the caller sends each once.
    pub(crate) fn pictures_to_ask(&mut self, h: &HostRow) -> Vec<String> {
        let saved = h.profile.iter().filter_map(|p| p.avatar.as_ref());
        let rows = self.listed.get(&h.fp_hex).into_iter().flatten();
        saved
            .chain(rows.filter_map(|p| p.avatar.as_ref()))
            .filter(|url| !picture_known(url) && self.pictures.insert((*url).clone()))
            .cloned()
            .collect()
    }

    pub(crate) fn note_pick(&mut self, fp: &str, id: &str) {
        self.last.insert(fp.into(), id.into());
    }

    pub(crate) fn last_pick(&self, fp: &str) -> Option<&str> {
        self.last.get(fp).map(String::as_str)
    }

    #[cfg(test)]
    pub(crate) fn with(fp: &str, listed: Vec<ListedProfile>) -> ProfileBook {
        let mut book = ProfileBook::default();
        book.learn(fp, &ProfilesAnswer::Listed(listed));
        book
    }
}

/// What the host has said so far.
enum State {
    Waiting,
    /// The shell never asks: no circles, no line.
    Unasked,
    Listed(Vec<ListedProfile>),
    NoProfiles,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// Before a connect: OK plays.
    Connect,
    /// One host's pick: OK remembers.
    Switch,
    /// The Games tab's host and pick.
    Games,
}

/// What has focus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum On {
    /// The host whose profiles show.
    Host,
    /// Circle `i`; the one past the last profile is Ask every time. Also where the circles are to
    /// come, while there are none.
    Face(usize),
    Remember,
    /// A failed answer's Retry.
    Retry,
}

pub(crate) struct ProfilesScreen {
    mode: Mode,
    /// The host whose profiles show.
    ask: ProfileAsk,
    /// That host's pin: the answer the shell feeds is keyed on it.
    fp_hex: String,
    state: State,
    /// The saved pick the host no longer lists.
    gone: Option<String>,
    /// The connect waiting on this pick.
    then: Option<Box<ConnectIntent>>,
    /// The id that leads the circles.
    lead: Option<String>,
    /// Connect only: save the pick on this device.
    remember: bool,
    on: On,
}

pub(crate) enum Msg {
    On(On),
    /// The tab of the host with this key has focus.
    Host(String),
    /// OK on it.
    Shelf(String),
    /// OK on circle `i`.
    Pick(usize),
    Remember,
    Retry,
    /// The host answered.
    Answer(ProfilesAnswer),
}

impl ProfilesScreen {
    /// Who plays on `host`, from its profile verb or menu. `None` for an unpaired card.
    pub(crate) fn switch(host: &HostRow, book: &ProfileBook) -> Option<ProfilesScreen> {
        let mut s = ProfilesScreen::with(Mode::Switch, ProfileAsk::of(host)?, &host.fp_hex);
        s.fill(book);
        Some(s)
    }

    /// The Games tab's host pill: the paired hosts, `host` shown and focused.
    pub(crate) fn games(host: &HostRow, hosts: &[HostRow], book: &ProfileBook) -> ProfilesScreen {
        let key = host.host_key();
        let row = paired_hosts(hosts).find(|h| h.key == key).unwrap_or(host);
        let ask = ProfileAsk::of(row).unwrap_or_else(|| ProfileAsk {
            key: key.into(),
            name: row.name.clone(),
            mgmt: row.mgmt_port,
            saved: None,
        });
        let mut s = ProfilesScreen::with(Mode::Games, ask, &row.fp_hex);
        if paired_hosts(hosts).any(|h| h.key == key) {
            s.on = On::Host;
        }
        s.fill(book);
        s
    }

    /// The picker a connect waits on: `listed` is what the box answered, `gone` the saved
    /// pick it no longer lists, `lead` the id to put first.
    pub(crate) fn before(
        intent: ConnectIntent,
        ask: ProfileAsk,
        listed: Vec<ListedProfile>,
        gone: Option<String>,
        lead: Option<String>,
    ) -> ProfilesScreen {
        let fp = intent.fp_hex.clone();
        let mut s = ProfilesScreen::with(Mode::Connect, ask, &fp);
        s.lead = lead;
        s.set_listed(listed);
        s.gone = gone;
        s.then = Some(Box::new(intent));
        s
    }

    fn with(mode: Mode, ask: ProfileAsk, fp_hex: &str) -> ProfilesScreen {
        let lead = (ask.saved.as_ref())
            .filter(|p| p.remember)
            .map(|p| p.id.clone());
        ProfilesScreen {
            mode,
            ask,
            fp_hex: fp_hex.into(),
            state: State::Waiting,
            gone: None,
            then: None,
            lead,
            remember: false,
            on: On::Face(0),
        }
    }

    /// The command that fills a waiting screen.
    pub(crate) fn fetch(host: &HostRow) -> ConsoleCmd {
        ConsoleCmd::FetchProfiles {
            addr: host.addr.clone(),
            mgmt: host.mgmt_port,
            fp_hex: host.fp_hex.clone(),
        }
    }

    /// This screen, asking `host` for its list when the book had none.
    pub(crate) fn opened(self, host: &HostRow, fx: &mut Outbox) -> Screen {
        if self.waiting() {
            fx.cmds.push(Self::fetch(host));
        }
        Screen::Profiles(Hosted::of(self))
    }

    /// The book's list, else wait for one where the shell asks.
    fn fill(&mut self, book: &ProfileBook) {
        match book.listed(&self.fp_hex) {
            Some([]) => self.state = State::NoProfiles,
            Some(l) => self.set_listed(l.to_vec()),
            None if book.silent => self.state = State::Unasked,
            None => self.state = State::Waiting,
        }
    }

    pub(crate) fn fp_hex(&self) -> &str {
        &self.fp_hex
    }

    pub(crate) fn waiting(&self) -> bool {
        matches!(self.state, State::Waiting)
    }

    /// The host answered. A failure offers Retry and takes the focus the circles would have.
    fn set_answer(&mut self, answer: ProfilesAnswer) {
        match answer {
            ProfilesAnswer::Listed(l) => self.set_listed(l),
            ProfilesAnswer::NoProfiles => self.state = State::NoProfiles,
            ProfilesAnswer::Failed(why) => {
                self.state = State::Failed(why);
                if let On::Face(_) = self.on {
                    self.on = On::Retry;
                }
            }
        }
    }

    /// The lead first (§10.2), the rest in the host's order.
    fn set_listed(&mut self, mut listed: Vec<ListedProfile>) {
        if listed.is_empty() {
            self.state = State::NoProfiles;
            return;
        }
        if let Some(i) = (self.lead.as_ref()).and_then(|id| listed.iter().position(|p| &p.id == id))
        {
            let p = listed.remove(i);
            listed.insert(0, p);
        }
        self.state = State::Listed(listed);
    }

    fn listed(&self) -> &[ListedProfile] {
        match &self.state {
            State::Listed(l) => l,
            _ => &[],
        }
    }

    /// The circles: every profile before a connect, else only where there is a choice.
    fn faces(&self) -> &[ListedProfile] {
        let l = self.listed();
        match self.mode {
            Mode::Connect => l,
            _ if l.len() > 1 => l,
            _ => &[],
        }
    }

    /// Ask every time follows the circles, outside a connect.
    fn ask_tile(&self) -> bool {
        self.mode != Mode::Connect && !self.faces().is_empty()
    }

    fn remembered(&self) -> Option<&str> {
        (self.ask.saved.as_ref())
            .filter(|p| p.remember)
            .map(|p| p.id.as_str())
    }

    /// Circle `i` is what this host does now: its remembered profile, or Ask every time.
    fn current(&self, i: usize) -> bool {
        if self.mode == Mode::Connect {
            return false;
        }
        let faces = self.faces();
        match faces.get(i) {
            Some(p) => self.remembered() == Some(p.id.as_str()),
            None => !faces
                .iter()
                .any(|p| self.remembered() == Some(p.id.as_str())),
        }
    }

    /// The side of the split screen that plays as `p` on this host, if another one does.
    fn elsewhere(&self, p: &ListedProfile, ctx: &Ctx) -> Option<SideId> {
        let mut on = ctx
            .split
            .into_iter()
            .flat_map(|s| s.others_on(&self.fp_hex));
        on.find_map(|(side, id)| (id == Some(p.id.as_str())).then_some(side))
    }

    /// The one line under `p`'s circle: the side that plays as it, else its seat's own.
    fn note(&self, p: &ListedProfile, ctx: &Ctx) -> Option<String> {
        let Some(side) = self.elsewhere(p, ctx) else {
            return p.note();
        };
        let part = ctx.split?.sides.iter().find(|f| f.side == side)?.part;
        Some(super::map::side_name(part).unwrap_or_default().into())
    }

    /// OK before a connect plays as circle `i`: not a profile another side plays as here.
    fn playable(&self, i: usize, ctx: &Ctx) -> bool {
        (self.faces().get(i)).is_some_and(|p| self.elsewhere(p, ctx).is_none())
    }

    /// Show `h`'s profiles under the hosts line.
    fn show_host(&mut self, h: &HostRow, book: &ProfileBook, fx: &mut Outbox) {
        let Some(ask) = ProfileAsk::of(h) else {
            return;
        };
        if ask.key == self.ask.key {
            return;
        }
        *self = ProfilesScreen {
            on: self.on,
            ..ProfilesScreen::with(Mode::Games, ask, &h.fp_hex)
        };
        self.fill(book);
        if self.waiting() {
            fx.cmds.push(Self::fetch(h));
        }
    }

    fn pick(&mut self, i: usize, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if self.then.is_some() && !self.playable(i, ctx) {
            return None;
        }
        let key = self.ask.key.clone();
        match (self.faces().get(i).cloned(), self.then.take()) {
            (Some(row), Some(intent)) => {
                let pick = row.pick();
                let keep = self.remember.then(|| ProfilePick {
                    remember: true,
                    ..pick.clone()
                });
                if keep.is_some() || self.ask.saved.is_some() {
                    fx.cmds.push(ConsoleCmd::SetProfile { key, profile: keep });
                }
                fx.connect = Some(ConnectIntent {
                    profile: Some(pick.id),
                    ask: None,
                    seat: Some(Seated {
                        row,
                        mgmt: self.ask.mgmt,
                    }),
                    ..*intent
                });
            }
            (Some(row), None) => {
                let pick = ProfilePick {
                    remember: true,
                    ..row.pick()
                };
                fx.toast = Some(pf_l10n::console::console_profile_playing_as(
                    &pick.display_name,
                    &self.ask.name,
                ));
                fx.cmds.push(ConsoleCmd::SetProfile {
                    key,
                    profile: Some(pick),
                });
            }
            (None, None) if self.ask_tile() && i == self.faces().len() => {
                if self.ask.saved.is_some() {
                    fx.cmds.push(ConsoleCmd::SetProfile { key, profile: None });
                }
                fx.toast = Some(pf_l10n::console::console_profile_asks_each_time(
                    &self.ask.name,
                ));
            }
            (_, then) => {
                self.then = then;
                return None;
            }
        }
        if self.mode == Mode::Games {
            fx.shelf = paired_hosts(ctx.hosts)
                .find(|h| h.key == self.ask.key)
                .cloned();
        }
        fx.pop();
        Some(MenuPulse::Confirm)
    }

    /// The line over the circles: the gone pick, else what stands in for them. A failure has a
    /// notice of its own.
    fn line(&self) -> Option<String> {
        let name = &self.ask.name;
        match &self.state {
            State::Waiting => Some(pf_l10n::console::console_profile_loading().into()),
            State::Unasked => None,
            State::NoProfiles => Some(pf_l10n::client::profile_none().into()),
            State::Failed(_) => None,
            State::Listed(l) if self.faces().is_empty() => l.first().map(|p| {
                pf_l10n::console::console_profile_everyone_plays_as(name, &p.display_name)
            }),
            State::Listed(_) => (self.gone.as_ref()).map(pf_l10n::client::profile_gone),
        }
    }
}

impl ScreenState for ProfilesScreen {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let host = |key: &str| paired_hosts(ctx.hosts).find(|h| h.key == key);
        match msg {
            Msg::On(on) => {
                self.on = on;
                Some(MenuPulse::Move)
            }
            Msg::Host(key) => {
                self.on = On::Host;
                if let Some(h) = host(&key) {
                    self.show_host(h, ctx.profiles, fx);
                }
                Some(MenuPulse::Move)
            }
            Msg::Shelf(key) => {
                fx.shelf = Some(host(&key)?.clone());
                fx.pop();
                Some(MenuPulse::Confirm)
            }
            Msg::Pick(i) => self.pick(i, ctx, fx).or(Some(MenuPulse::Boundary)),
            Msg::Remember => {
                self.remember = !self.remember;
                Some(MenuPulse::Toggle(self.remember))
            }
            Msg::Retry => {
                let Some(h) = ctx.hosts.iter().find(|h| h.host_key() == self.ask.key) else {
                    return Some(MenuPulse::Boundary);
                };
                fx.cmds.push(Self::fetch(h));
                (self.state, self.on) = (State::Waiting, On::Face(0));
                Some(MenuPulse::Confirm)
            }
            Msg::Answer(answer) => {
                self.set_answer(answer);
                None
            }
        }
    }

    fn title(&self) -> String {
        match self.mode {
            Mode::Games => pf_l10n::console::console_profile_title_games().into(),
            _ => pf_l10n::client::profile_title(&self.ask.name),
        }
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        let ok = match self.on {
            On::Remember => Some(pf_l10n::common::common_change()),
            On::Host => Some(pf_l10n::common::common_open()),
            On::Retry => Some(pf_l10n::common::common_retry()),
            On::Face(i) if self.then.is_some() => {
                self.playable(i, ctx).then(pf_l10n::common::common_play)
            }
            On::Face(_) if !self.faces().is_empty() => Some(pf_l10n::common::common_select()),
            On::Face(_) => None,
        };
        let ok = ok.map(|v| Hint::new(HintKey::Confirm, v));
        let back = Hint::new(HintKey::Back, pf_l10n::common::common_back());
        ok.into_iter().chain([back]).collect()
    }

    /// The switch says which way it is, and its label does not.
    fn announcement(&self, _: &Ctx) -> Option<String> {
        let says = match self.remember {
            true => pf_l10n::console::console_profile_remember_on_a11y(),
            false => pf_l10n::console::console_profile_remember_off_a11y(),
        };
        (self.on == On::Remember).then(|| says.into())
    }
}

#[cfg(test)]
mod tests;
