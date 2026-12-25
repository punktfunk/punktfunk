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
//! Back changes nothing. The focus plate is the shell's.

use crate::anim::approach;
use crate::el::{Axis, El, Group, Id, Tree};
use crate::glyphs::{Hint, HintKey};
use crate::model::{ConsoleCmd, HostRow, ProfilesAnswer};
use crate::pointer::{Pointer, PointerKind};
use crate::screens::{ConnectIntent, Ctx, Outbox, ProfileAsk, Screen, ScreenView, Seated};
use crate::theme::{fade, fill, CardState, Fonts, Frame, Tone, Type, ACCENT, W};
use crate::widgets::avatar::{draw_ask, draw_face, picture_known};
use crate::widgets::notice::{self, Lead, Notice};
use crate::widgets::{Look, Pill, Size, Trail};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use pf_client_core::profiles::{ListedProfile, ProfilePick, UnlockNeed};
use pf_client_core::sides::SideId;
use skia_safe::{Canvas, RRect, Rect};
use std::collections::{BTreeMap, BTreeSet};

const GRID: &str = "profile-grid";
/// A circle's diameter and a cell's width, design units.
const FACE: f64 = 132.0;
const CELL_W: f64 = 196.0;
const CELL_GAP: f64 = 24.0;
/// The hosts line: a tab's height and label, and the air under it.
const HOST_H: f64 = 38.0;
const HOST_TEXT: Type = Type {
    size: 16.0,
    weight: W::Bold,
};
const HOST_PAD: f64 = 10.0;
const HOST_AIR: f64 = 20.0;
/// The line over the circles: a sentence, a size over [`Type::BODY`].
const LINE: Type = Type {
    size: 15.0,
    weight: W::Regular,
};
/// The ring round the current pick: the foreground at this strength.
const CHOSEN_RING: f32 = 0.9;
/// The Remember switch's pill.
const REMEMBER_H: f64 = 44.0;
fn card_id(i: usize) -> Id {
    Id::new("profile-card", i)
}

fn host_id(i: usize) -> Id {
    Id::new("profile-host", i)
}

fn hosts_id() -> Id {
    Id::new("profile-hosts", 0)
}

fn remember_id() -> Id {
    Id::new("profile-remember", 0)
}

fn retry_id() -> Id {
    Id::new("profile-retry", 0)
}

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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Focus {
    /// Host `i` of [`paired_hosts`].
    Host(usize),
    /// Circle `i`; the one past the last profile is Ask every time.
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
    then: Option<ConnectIntent>,
    /// The id that leads the circles.
    lead: Option<String>,
    /// Connect only: save the pick on this device.
    remember: bool,
    /// Remember's knob, 0 off to 1 on, gliding toward `remember`.
    knob: f64,
    focus: Focus,
    /// Boxed: the screen is a variant of one enum.
    tree: Box<Tree>,
    /// What could take focus last frame: [`Self::id_of`] names each one in `tree`.
    targets: Vec<Focus>,
    /// How deep the grid's top and foot fade last frame, px; 0 where nothing lies past an end.
    fades: (f32, f32),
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
        s.focus = paired_hosts(hosts)
            .position(|h| h.key == key)
            .map_or(Focus::Face(0), Focus::Host);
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
        s.then = Some(intent);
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
            knob: 0.0,
            focus: Focus::Face(0),
            tree: Box::default(),
            targets: Vec::new(),
            fades: (0.0, 0.0),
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
        Screen::Profiles(self)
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
    pub(crate) fn set_answer(&mut self, answer: ProfilesAnswer) {
        match answer {
            ProfilesAnswer::Listed(l) => self.set_listed(l),
            ProfilesAnswer::NoProfiles => self.state = State::NoProfiles,
            ProfilesAnswer::Failed(why) => {
                self.state = State::Failed(why);
                if let Focus::Face(_) = self.focus {
                    self.focus = Focus::Retry;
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
        if let Focus::Face(i) = self.focus {
            self.focus = Focus::Face(i.min(self.faces().len()));
        }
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
            focus: self.focus,
            tree: std::mem::take(&mut self.tree),
            ..ProfilesScreen::with(Mode::Games, ask, &h.fp_hex)
        };
        self.fill(book);
        if self.waiting() {
            fx.cmds.push(Self::fetch(h));
        }
    }

    fn act(&mut self, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let i = match self.focus {
            Focus::Remember => {
                self.remember = !self.remember;
                return Some(MenuPulse::Toggle(self.remember));
            }
            Focus::Host(i) => {
                fx.shelf = Some(paired_hosts(ctx.hosts).nth(i)?.clone());
                fx.pop();
                return Some(MenuPulse::Confirm);
            }
            Focus::Retry => {
                let h = ctx.hosts.iter().find(|h| h.host_key() == self.ask.key)?;
                fx.cmds.push(Self::fetch(h));
                self.state = State::Waiting;
                self.focus = Focus::Face(0);
                return Some(MenuPulse::Confirm);
            }
            Focus::Face(i) => i,
        };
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
                    ..intent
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

    /// Focus `to`; on the hosts line the circles follow it.
    fn focus_on(&mut self, to: Focus, ctx: &Ctx, fx: &mut Outbox) {
        self.focus = to;
        if let Focus::Host(i) = to {
            if let Some(h) = paired_hosts(ctx.hosts).nth(i) {
                self.show_host(h, ctx.profiles, fx);
            }
        }
    }

    fn step(&mut self, dir: MenuDir, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let to = self.tree.move_focus(dir)?;
        let to = self.target(to)?;
        self.focus_on(to, ctx, fx);
        Some(MenuPulse::Move)
    }

    /// The target `id` names in the tree.
    fn target(&self, id: Id) -> Option<Focus> {
        self.targets.iter().copied().find(|f| self.id_of(*f) == id)
    }

    fn id_of(&self, f: Focus) -> Id {
        match f {
            Focus::Host(i) => host_id(i),
            Focus::Face(i) => card_id(i),
            Focus::Remember => remember_id(),
            Focus::Retry => retry_id(),
        }
    }

    /// The line over the circles: the gone pick, else what stands in for them.
    fn line(&self) -> Option<String> {
        let name = &self.ask.name;
        match &self.state {
            State::Waiting => Some(pf_l10n::console::console_profile_loading().into()),
            State::Unasked => None,
            State::NoProfiles => Some(pf_l10n::client::profile_none().into()),
            State::Failed(why) => Some(pf_l10n::console::console_profile_load_failed_reason(why)),
            State::Listed(l) if self.faces().is_empty() => l.first().map(|p| {
                pf_l10n::console::console_profile_everyone_plays_as(name, &p.display_name)
            }),
            State::Listed(_) => (self.gone.as_ref()).map(pf_l10n::client::profile_gone),
        }
    }

    /// The hosts line, centred while it fits; it scrolls to keep the focused host in view.
    fn hosts_el<'a>(
        &self,
        ui: &'a Frame,
        hosts: &[&'a HostRow],
        fonts: &'a Fonts,
        width: f64,
        k: f64,
    ) -> El<'a> {
        let (text, size) = (fonts.at(HOST_TEXT, k), HOST_TEXT.size * k);
        let gap = 10.0 * k;
        let widths: Vec<f64> = (hosts.iter())
            .map(|h| f64::from(text.measure(&h.name)) + 2.0 * HOST_PAD * k)
            .collect();
        let run = widths.iter().sum::<f64>() + gap * widths.len().saturating_sub(1) as f64;
        let margin = ui.edge(k);
        let mut x = ((width - run) / 2.0).max(margin);
        let air = (32.0 * k) as f32;
        let h = HOST_H * k;
        let mut row = El::column();
        for (i, (&host, w)) in hosts.iter().zip(widths).enumerate() {
            let shown = host.key == self.ask.key;
            let ink = ui.ink(if shown { Tone::FULL } else { Tone::SECOND });
            let name = host.name.as_str();
            row = row.child(
                El::paint(move |canvas, r| {
                    crate::widgets::text_tab(canvas, fonts, name, r, size, ink)
                })
                .id(host_id(i))
                .focusable((h / 2.0) as f32)
                .place(Rect::from_xywh(air + x as f32, air, w as f32, h as f32)),
            );
            x += w + gap;
        }
        let span = (x - gap + margin).max(width) as f32 + 2.0 * air;
        El::scroll(hosts_id(), Axis::Horizontal)
            .child(row.size(span, h as f32 + 2.0 * air))
            .place(Rect::from_xywh(
                -air,
                -air,
                width as f32 + 2.0 * air,
                h as f32 + 2.0 * air,
            ))
    }
}

impl ScreenView for ProfilesScreen {
    fn title(&self) -> String {
        match self.mode {
            Mode::Games => pf_l10n::console::console_profile_title_games().into(),
            _ => pf_l10n::client::profile_title(&self.ask.name),
        }
    }

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match ev {
            MenuEvent::Move(dir) => self.step(dir, ctx, fx).or(Some(MenuPulse::Boundary)),
            MenuEvent::Confirm => self.act(ctx, fx).or(Some(MenuPulse::Boundary)),
            MenuEvent::Back => {
                fx.pop();
                None
            }
            _ => None,
        }
    }

    fn press(&mut self) {
        self.tree.press();
    }

    fn pan(&mut self, p: Pointer) -> bool {
        self.tree.drag(hosts_id(), p) || self.tree.drag(Id::new(GRID, 0), p)
    }

    /// Hover focuses; a press on what has focus acts. The switch acts on the first press.
    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let hit = (self.tree.hit(p.x as f32, p.y as f32)).and_then(|id| self.target(id));
        match p.kind {
            PointerKind::Scroll { up } => {
                self.tree
                    .pan(Id::new(GRID, 0), if up { -80.0 } else { 80.0 });
                self.tree.release(Id::new(GRID, 0), 0.0);
                true
            }
            PointerKind::Move => match hit {
                Some(f) if f != self.focus => {
                    self.focus_on(f, ctx, fx);
                    true
                }
                _ => false,
            },
            PointerKind::Press => match hit {
                Some(f) if f == self.focus || f == Focus::Remember => {
                    self.focus = f;
                    fx.cue = self.act(ctx, fx).or(Some(MenuPulse::Boundary));
                    true
                }
                Some(f) => {
                    self.focus_on(f, ctx, fx);
                    fx.cue = Some(MenuPulse::Move);
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let selected = |say: String, on: bool| match on {
            true => pf_l10n::console::console_profile_selected_a11y(say),
            false => say,
        };
        match self.focus {
            Focus::Remember => Some(match self.remember {
                true => pf_l10n::console::console_profile_remember_on_a11y().into(),
                false => pf_l10n::console::console_profile_remember_off_a11y().into(),
            }),
            Focus::Host(i) => paired_hosts(ctx.hosts).nth(i).map(|h| h.name.clone()),
            Focus::Retry => Some(pf_l10n::common::common_retry().into()),
            Focus::Face(i) => match self.faces().get(i) {
                Some(p) => {
                    let name = match p.unlock {
                        UnlockNeed::None => p.display_name.clone(),
                        _ => pf_l10n::console::console_profile_locked_a11y(&p.display_name),
                    };
                    let say = selected(name, self.current(i));
                    Some(match self.note(p, ctx) {
                        Some(note) => pf_l10n::console::console_profile_note_a11y(say, note),
                        None => say,
                    })
                }
                None if self.ask_tile() => Some(selected(
                    pf_l10n::console::console_profile_ask_every_time().into(),
                    self.current(i),
                )),
                None => None,
            },
        }
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        let ok = match self.focus {
            Focus::Remember => Some(pf_l10n::common::common_change()),
            Focus::Host(_) => Some(pf_l10n::common::common_open()),
            Focus::Retry => Some(pf_l10n::common::common_retry()),
            Focus::Face(i) if self.then.is_some() => {
                self.playable(i, ctx).then(pf_l10n::common::common_play)
            }
            Focus::Face(_) if !self.faces().is_empty() => Some(pf_l10n::common::common_select()),
            Focus::Face(_) => None,
        };
        let mut hints: Vec<Hint> = ok
            .map(|v| Hint::new(HintKey::Confirm, v))
            .into_iter()
            .collect();
        hints.push(Hint::new(HintKey::Back, pf_l10n::common::common_back()));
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
        let width = f64::from(rect.width());
        let hosts: Vec<&HostRow> = match self.mode {
            Mode::Games => paired_hosts(ctx.hosts).collect(),
            _ => Vec::new(),
        };
        let mut tree = std::mem::take(&mut self.tree);
        tree.tick(dt as f32);
        self.knob = glide(self.knob, self.remember, dt, ui.reduce_motion);
        let mut root = El::column();
        let mut top = 0.0;
        if !hosts.is_empty() {
            root = root.child(self.hosts_el(ui, &hosts, fonts, width, k));
            top += (HOST_H + HOST_AIR) * k;
        }
        let failed = matches!(self.state, State::Failed(_));
        // The line sits centred over the circles it speaks for; a failure's is a notice.
        if let Some(line) = self.line().filter(|_| !failed) {
            let (text, max_w) = (fonts.at(LINE, k), width - 2.0 * ui.edge(k));
            let tw = f64::from(text.measure(&line)).min(max_w);
            let x = f64::from(rect.center_x()) - tw / 2.0;
            let baseline = f64::from(rect.top) + top + 20.0 * k;
            text.draw_clipped(canvas, &line, x, baseline, ui.ink(Tone::SECOND), max_w);
            top += 32.0 * k;
        }
        if self.waiting() {
            let cy = f64::from(rect.top) + top + 60.0 * k;
            crate::theme::spinner(canvas, ui, f64::from(rect.center_x()), cy, 14.0 * k, ctx.t);
        }
        if let Some(line) = self.line().filter(|_| failed) {
            let n = Notice {
                lead: Lead::None,
                title: "",
                line: &line,
                buttons: &[pf_l10n::common::common_retry()],
            };
            let room = (width, (f64::from(rect.height()) - top).max(0.0));
            let below = El::column().style(move |s| {
                s.padding.top = taffy::LengthPercentage::length(top as f32);
            });
            let el = notice::el(ui, fonts, &n, room, k, ctx.t, &[retry_id()], |_, _| {});
            root = root.child(below.child(el));
        }
        let switch = self.mode == Mode::Connect && !self.faces().is_empty();
        let foot = if switch { (REMEMBER_H + 24.0) * k } else { 0.0 };
        let grid_h = (f64::from(rect.height()) - top - foot).max(0.0);
        let faces = self.faces();
        let cells = faces.len() + usize::from(self.ask_tile());
        let grid = Id::new(GRID, 0);
        // How much of the circles' room they fill: the switch sits right under them.
        let mut used = 0.0;
        let mut soft = (crate::widgets::SOFT_EDGE * k) as f32;
        let mut row_gap = CELL_GAP * k;
        if cells > 0 {
            let avail = width - 2.0 * ui.edge(k);
            let gap = CELL_GAP * k;
            let cols = (((avail + gap) / (CELL_W * k + gap)).floor() as usize).clamp(1, cells);
            let cw = ((avail - gap * (cols - 1) as f64) / cols as f64).min(CELL_W * k);
            let air = (24.0 * k) as f32;
            // Every row's name and note stand whole above the switch: the faces shrink, down to
            // half size, before the grid scrolls. Past that floor the grid ends in soft edges.
            let lines = cells.div_ceil(cols) as f64;
            let room = (grid_h - 2.0 * f64::from(air) - (lines - 1.0) * gap) / lines;
            let face = (FACE * k)
                .min(cw * 0.8)
                .min((room - (14.0 + 52.0) * k).max(FACE * k / 2.0));
            let grid_w = cw * cols as f64 + gap * (cols - 1) as f64;
            let left = (width - grid_w) / 2.0;
            let cell_h = face + (14.0 + 52.0) * k;
            // While rows lie hidden, the next row peeks half a soft edge past the whole ones,
            // at either end: the gap between rows takes up the rest. The edge is no deeper
            // than the room beside a centred cell, so a focused cell stands clear of it.
            let air_f = f64::from(air);
            if lines * cell_h + (lines - 1.0) * gap + 2.0 * air_f > grid_h {
                let whole = ((grid_h - air_f + gap) / (cell_h + gap)).floor().max(1.0);
                let peek = crate::widgets::SOFT_EDGE * k / 2.0;
                let rest = grid_h - air_f - whole * cell_h;
                row_gap = ((rest - peek) / whole).max(0.0);
                let below = rest - (whole - 1.0) * row_gap;
                let beside = (grid_h - cell_h) / 2.0;
                soft = (f64::from(soft)).min(below).min(beside).max(1.0) as f32;
            }
            used = (lines * cell_h + (lines - 1.0) * row_gap + 2.0 * air_f).min(grid_h);
            let current: Vec<bool> = (0..cells).map(|i| self.current(i)).collect();
            let current: &[bool] = &current;
            let notes: Vec<Option<String>> = faces.iter().map(|p| self.note(p, ctx)).collect();
            let notes: &[Option<String>] = &notes;
            // A face another side plays as is there and not to be had: it rests.
            let shares: Vec<f32> = (0..cells)
                .map(|i| match faces.get(i).is_some() && !self.playable(i, ctx) {
                    true => CardState::Resting.share(self.focus == Focus::Face(i)),
                    false => 1.0,
                })
                .collect();
            let shares: &[f32] = &shares;
            let cells_at: Vec<usize> = (0..cells).collect();
            let rows = cells_at.chunks(cols).map(move |chunk| {
                El::row()
                    .gap(gap as f32)
                    .children(chunk.iter().map(move |&i| {
                        let chosen = current[i];
                        let p = faces.get(i);
                        let note = notes.get(i).cloned().flatten();
                        let share = shares[i];
                        El::column()
                            .gap((14.0 * k) as f32)
                            .style(|s| s.align_items = taffy::AlignItems::CENTER)
                            .child(
                                El::paint(move |canvas, cell| {
                                    let (cx, cy) = (cell.center_x(), cell.center_y());
                                    let r = f64::from(cell.width()) / 2.0;
                                    let ui = &ui.dim(share);
                                    match p {
                                        Some(p) => draw_face(
                                            canvas,
                                            ui,
                                            fonts,
                                            &p.display_name,
                                            p.accent.as_deref(),
                                            p.avatar.as_deref(),
                                            cx,
                                            cy,
                                            r,
                                        ),
                                        None => draw_ask(canvas, ui, fonts, cx, cy, r),
                                    }
                                    if chosen {
                                        let ring = (3.0 * k) as f32;
                                        let ink = ui.fg(CHOSEN_RING);
                                        let mut paint = crate::theme::stroke(ink, ring);
                                        paint.set_anti_alias(true);
                                        canvas.draw_circle((cx, cy), r as f32 + ring * 2.0, &paint);
                                    }
                                    if p.is_some_and(|p| p.unlock != UnlockNeed::None) {
                                        draw_lock(canvas, ui, cx, cy, r as f32);
                                    }
                                })
                                .id(card_id(i))
                                .focusable((face / 2.0) as f32)
                                .size(face as f32, face as f32),
                            )
                            .child(
                                El::paint(move |canvas, cell| match p {
                                    Some(p) => {
                                        let (name, note) = (&p.display_name, note.as_deref());
                                        let named = (name.as_str(), &ui.dim(share));
                                        draw_caption(canvas, ui, fonts, named, note, cell, k)
                                    }
                                    None => draw_label(
                                        canvas,
                                        ui,
                                        fonts,
                                        pf_l10n::console::console_profile_ask_every_time(),
                                        cell,
                                        k,
                                    ),
                                })
                                .size(cw as f32, (52.0 * k) as f32),
                            )
                    }))
            });
            // Up and Down stay among the faces while a row lies ahead, hidden or not.
            root = root.child(
                El::scroll(grid, Axis::Vertical)
                    .group(Group::Column)
                    .gap(row_gap as f32)
                    .style(|s| {
                        s.align_items = taffy::AlignItems::START;
                        s.padding.left = taffy::LengthPercentage::length(left as f32);
                        s.padding.top = taffy::LengthPercentage::length(air);
                        s.padding.bottom = taffy::LengthPercentage::length(air);
                    })
                    .children(rows)
                    .place(Rect::from_xywh(
                        0.0,
                        top as f32,
                        width as f32,
                        grid_h as f32,
                    )),
            );
        }
        if switch {
            let pill = remember_pill(self.knob);
            let w = pill.measure(fonts, k);
            let r = Rect::from_xywh(
                ((width - w) / 2.0) as f32,
                (top + used + 8.0 * k) as f32,
                w as f32,
                (REMEMBER_H * k) as f32,
            );
            root = root.child(
                El::paint(move |canvas, r| pill.paint(canvas, ui, fonts, r, k))
                    .id(remember_id())
                    .focusable((REMEMBER_H * k / 2.0) as f32)
                    .place(r),
            );
        }
        let frame = tree.layout(root, rect);
        // The tree glides the grid to centre the focused cell, face and caption, and to its
        // end under Remember; a finger parks it.
        let caption = ((14.0 + 52.0) * k / 2.0) as f32;
        match (self.focus, frame.scroll(grid)) {
            (Focus::Face(i), Some((view, max))) => {
                if let Some(r) = frame.rect(card_id(i)) {
                    let to = r.center_y() + caption - view.center_y();
                    tree.follow(grid, to.clamp(0.0, max), ui.reduce_motion);
                }
            }
            (Focus::Remember, Some((_, max))) => tree.follow(grid, max, ui.reduce_motion),
            _ => {}
        }
        if let (Focus::Host(i), Some((view, max))) = (self.focus, frame.scroll(hosts_id())) {
            if let Some(r) = frame.rect(host_id(i)) {
                tree.follow(
                    hosts_id(),
                    (r.center_x() - view.center_x()).clamp(0.0, max),
                    ui.reduce_motion,
                );
            }
        }
        tree.set_focus(Some(self.id_of(self.focus)));
        let mut ends = (0.0, 0.0);
        match frame.scroll(grid) {
            Some((view, max)) => {
                let scrolled = (tree.offset(grid), max);
                let fades = |gone: f32| if gone > 0.5 { soft } else { 0.0 };
                ends = (fades(scrolled.0), fades(max - scrolled.0));
                crate::widgets::soft_inside(canvas, view, scrolled, soft, || {
                    tree.paint_focus(canvas, ui, frame, k as f32, dt);
                });
            }
            None => tree.paint_focus(canvas, ui, frame, k as f32, dt),
        }
        self.targets = (0..hosts.len())
            .map(Focus::Host)
            .chain((0..cells).map(Focus::Face))
            .chain(switch.then_some(Focus::Remember))
            .chain(failed.then_some(Focus::Retry))
            .collect();
        self.tree = tree;
        self.fades = ends;
    }
}

/// A circle's `name` in the circle's own frame, which rests where the profile is not to be had,
/// and its one line where it has one ([`ProfilesScreen::note`]), readable in `ui`.
fn draw_caption(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    (name, named): (&str, &Frame),
    note: Option<&str>,
    cell: Rect,
    k: f64,
) {
    draw_label(canvas, named, fonts, name, cell, k);
    if let Some(note) = note {
        let (w, body) = (f64::from(cell.width()), fonts.at(Type::BODY, k));
        let tw = f64::from(body.measure(note)).min(w);
        let x = f64::from(cell.center_x()) - tw / 2.0;
        let base = f64::from(cell.top) + 42.0 * k;
        body.draw_clipped(canvas, note, x, base, ui.ink(Tone::SECOND), w);
    }
}

/// A circle's name, bold and centred at the top of `cell`.
fn draw_label(canvas: &Canvas, ui: &Frame, fonts: &Fonts, text: &str, cell: Rect, k: f64) {
    let (w, tile) = (f64::from(cell.width()), fonts.at(Type::TILE, k));
    let tw = f64::from(tile.measure(text)).min(w);
    let x = f64::from(cell.center_x()) - tw / 2.0;
    let base = f64::from(cell.top) + 20.0 * k;
    tile.draw_clipped(canvas, text, x, base, ui.ink(Tone::FULL), w);
}

/// The badge of a locked profile: a padlock on an accent disc at the lower right of the circle
/// of radius `r` at `cx, cy`.
fn draw_lock(canvas: &Canvas, ui: &Frame, cx: f32, cy: f32, r: f32) {
    let rb = r * 0.27;
    let (bx, by) = (cx + r * 0.68, cy + r * 0.68);
    let mut disc = fill(ui.accent(ACCENT));
    disc.set_anti_alias(true);
    canvas.draw_circle((bx, by), rb, &disc);
    let ink = ui.on_accent();
    let (w, h) = (rb * 0.96, rb * 0.74);
    let body = Rect::from_xywh(bx - w / 2.0, by - h * 0.25, w, h);
    let mut paint = fill(ink);
    paint.set_anti_alias(true);
    canvas.draw_rrect(RRect::new_rect_xy(body, rb * 0.14, rb * 0.14), &paint);
    let (l, rt) = (bx - w * 0.3, bx + w * 0.3);
    let mut shackle = skia_safe::PathBuilder::new();
    shackle.move_to((l, body.top));
    shackle.line_to((l, by - rb * 0.32));
    shackle.cubic_to(
        (l, by - rb * 0.72),
        (rt, by - rb * 0.72),
        (rt, by - rb * 0.32),
    );
    shackle.line_to((rt, body.top));
    let mut line = crate::theme::stroke(ink, rb * 0.18);
    line.set_anti_alias(true);
    canvas.draw_path(&shackle.detach(), &line);
}

/// The Remember pill: its label, then its switch with the knob at `knob`.
fn remember_pill(knob: f64) -> Pill<'static> {
    let label = pf_l10n::client::profile_remember_device();
    Pill::new(Size::Own(REMEMBER_H), Look::Quiet, label).trail(Trail::Switch(knob))
}

/// One frame of a switch's knob toward `on`, as a row's switch glides: it lands once within
/// 0.005 of it, and jumps under Reduce Motion.
fn glide(knob: f64, on: bool, dt: f64, reduce: bool) -> f64 {
    let target = f64::from(u8::from(on));
    let knob = if reduce {
        target
    } else {
        approach(knob, target, dt, fade::STATE)
    };
    if (knob - target).abs() < 0.005 {
        target
    } else {
        knob
    }
}

#[cfg(test)]
mod tests;
