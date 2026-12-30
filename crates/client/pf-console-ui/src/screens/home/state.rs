//! What Home knows between two inputs, and the one place it acts.
//!
//! Home shows the host in use ([`in_use`]), whose titles stand in rows. Focus is called by its name
//! in the tree: a title keeps it while rows and titles come and go around it. Until a person moves
//! focus it stands where a person most likely wants it ([`Cut::seat`]), so it goes from the desktop
//! to the first title once those are here.

use super::cut::{kept, Cut, From, Item};
use super::layout::Layout;
use super::rows::Holds;
use super::tile::{host_says, HostCard};
use crate::art::pictures::{Behind, NameLine, Wide};
use crate::art::{ArtBudget, Covers, Pic};
use crate::glyphs::{Hint, HintKey};
use crate::library::{LastHost, LibraryGame, LibraryPhase, LibraryShared, DESKTOP_ID};
use crate::model::{ConsoleCmd, HostRow};
use crate::screens::add_host::AddHost;
use crate::screens::card_menu::CardMenu;
use crate::screens::library::LibraryScreen;
use crate::screens::pair::{Offer, Pair};
use crate::screens::title::{self, Ahead, Pictures, SharedArt, TitlePage};
use crate::screens::title_menu::{self, TitleMenu};
use crate::screens::{
    map, profiles, update, ConnectIntent, Ctx, Focus, Outbox, Screen, ScreenState,
};
use crate::shell::Tab;
use crate::view::kit::{on_shelf, opened_size};
use crate::view::Hosted;
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::trust::Settings;
use pf_l10n::{client as c, common, console as m};
use std::cell::RefCell;
use std::rc::Rc;

/// The card that adds a host, on the page that asks for one. A host's key starts with no `\0`.
pub(super) const ADD: &str = "\0add";
/// The tile of a newer version of this app.
const UPDATE: &str = "\0update";
/// Rows built on either side of one that shows or has focus.
const NEAR: usize = 2;

/// The host that the console is on: the one its side picked for itself, else the stored one
/// ([`pf_client_core::start::default_host`]), while it is paired, else the first that is.
pub(crate) fn in_use<'h>(
    hosts: &'h [HostRow],
    settings: &Settings,
    split: Option<&map::Split>,
) -> Option<&'h HostRow> {
    let paired = || profiles::paired_hosts(hosts);
    let own = split.and_then(|s| s.picks.as_ref()?.host.as_ref());
    let on = own.or(settings.default_host.as_ref());
    let on = on.filter(|id| !id.is_empty());
    let named = |h: &&HostRow| on.is_some() && h.id.as_ref() == on;
    paired().find(named).or_else(|| paired().next())
}

/// A button on a page that is one sentence, and what it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Wake,
    /// Connect though the host seems to be away: one behind a router can be there all the same.
    Connect,
    Retry,
    PairAgain,
    Desktop,
    Games,
    Details,
}

impl Act {
    /// What its button is called in the tree.
    pub(super) fn id(self) -> &'static str {
        match self {
            Act::Wake => "Wake",
            Act::Connect => "Connect",
            Act::Retry => "Retry",
            Act::PairAgain => "PairAgain",
            Act::Desktop => "Desktop",
            Act::Games => "Games",
            Act::Details => "Details",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Act::Wake => m::console_verb_wake(),
            Act::Connect => common::common_connect(),
            Act::Retry => common::common_retry(),
            Act::PairAgain => m::console_card_pair_again(),
            Act::Desktop => c::lib_stream_desktop(),
            Act::Games => m::console_verb_games(),
            Act::Details => m::console_verb_details(),
        }
    }

    pub(super) fn icon(self) -> Option<&'static str> {
        match self {
            Act::Wake => Some("power"),
            Act::Desktop => Some("monitor"),
            Act::Retry => Some("refresh-cw"),
            _ => None,
        }
    }
}

/// One sentence in place of the rows, a line under it, and what a person can do.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Says {
    /// The icon over it.
    pub(super) mark: &'static str,
    pub(super) sentence: String,
    pub(super) line: Option<String>,
    /// It is a wait, and `line` says for what.
    pub(super) waits: bool,
    /// The first one is the page's first action.
    pub(super) acts: Vec<Act>,
}

/// What Home shows.
pub(crate) enum Page<'c> {
    /// No host is paired: those to choose from.
    Asks(Vec<&'c HostRow>),
    Says(Says),
    Rows(Rc<Cut>),
}

/// A tile before the titles of Continue.
#[derive(Clone, PartialEq)]
pub(crate) struct Lead {
    pub(super) id: String,
    pub(super) icon: &'static str,
    pub(super) name: String,
    /// The line under the name, part by part.
    pub(super) facts: Vec<String>,
    /// What a screen reader says after the name.
    pub(super) spoken: String,
}

/// What the last frame drew.
pub(crate) struct Seen {
    pub(super) k: f64,
    /// What the targets are called of which any part showed.
    pub(super) shows: Vec<String>,
    /// How high those of Continue were, px.
    pub(super) cover: Option<f32>,
    /// The size of the page, px.
    pub(super) page: Option<(f32, f32)>,
    /// Where the options of what has focus stand.
    pub(super) spot: Option<title_menu::Spot>,
}

/// What the page says over the low row of [`Layout::Picture`], and what is behind it.
#[derive(Clone, PartialEq)]
pub(crate) struct Head {
    pub(super) behind: Behind,
    /// The name of that picture on every page that shows it.
    pub(super) flies_as: Option<String>,
    /// How far the screen goes on past the page.
    pub(super) past: [f64; 4],
    pub(super) name: String,
    pub(super) logo: Option<Pic>,
    pub(super) has_logo: bool,
    pub(super) facts: Vec<String>,
    /// Focus is in a row under that one.
    pub(super) below: bool,
}

#[derive(Default)]
pub(crate) struct Home {
    /// The host in use. The shell asks for it without the console's data.
    pub(super) host: LastHost,
    /// What has focus, once a person moved it.
    pub(super) on: Option<String>,
    /// The cover that had focus before that one: its picture fades out.
    left: Option<String>,
    /// The list whose failure Retry was pressed on: it loads until another comes.
    retried: Option<u64>,
    /// Whose list the shared one is to be: the host, and who plays there.
    asked: Option<(String, Option<String>)>,
    pub(super) covers: Box<Covers>,
    art: SharedArt,
    ahead: Ahead,
    /// The options of a title, over the page.
    pub(in crate::screens) menu: title_menu::Open,
    /// The covers in focus and next to it that have opened, or can.
    pub(super) wide: Vec<(String, Wide)>,
    /// What had focus last in the first row: the page is about that in [`Layout::Picture`].
    big: Option<String>,
    /// The picture behind the page, which stays while the next one is on its way.
    pub(super) room: Behind,
    /// The title that the page is about, by its id, and the line of its name.
    line: (String, NameLine),
    /// Counts the covers that turned out not to load.
    failed: u64,
    /// The rows that the last frame showed.
    pub(super) shown: Vec<String>,
    cut: RefCell<Option<Rc<Cut>>>,
}

pub(crate) enum Msg {
    /// Focus is on what is called so in the tree.
    Reached(String),
    /// OK on what has focus.
    Open,
    /// The details of what has focus.
    Details,
    /// The menu of what has focus.
    Options,
    Menu(title_menu::Msg),
    Do(Act),
    /// Home showed these rows before, and this had focus.
    Changed(Option<Rc<Cut>>, Option<String>),
    Frame(Seen),
    /// Fetch the titles of the host in use, if they are not here. The shell says so before each
    /// frame in which no connect is up.
    Fetch,
}

impl ScreenState for Home {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::Reached(name) => {
                let had = self.at(ctx);
                if had.as_ref() != Some(&name) {
                    self.left = had;
                    self.on = Some(name);
                }
                Some(MenuPulse::Move)
            }
            Msg::Open => self.open(ctx, fx),
            Msg::Details => self.details(ctx, fx),
            Msg::Options => self.options(ctx, fx),
            Msg::Menu(msg) => self.menu.step(msg, ctx, fx),
            Msg::Do(act) => self.act(act, ctx, fx),
            Msg::Changed(was, on) => {
                self.changed(was.as_deref(), ctx);
                // Focus stays in the open menu, and is on the page again once that closes.
                let at = self.at(ctx).filter(|_| !self.menu.is_up());
                fx.focus = at.filter(|at| on.as_ref() != Some(at)).map(Focus::On);
                None
            }
            Msg::Frame(mut seen) => {
                self.menu.stands(seen.spot.take());
                self.frame(&seen, ctx);
                None
            }
            Msg::Fetch => {
                let host = self.wants(ctx.hosts, ctx.settings, ctx.split, ctx.library)?;
                self.asked = Some(who(host));
                self.host.asked(host);
                fx.cmds.push(ConsoleCmd::fetch_library(host));
                None
            }
        }
    }

    fn title(&self) -> String {
        m::console_tab_home().into()
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some(hints) = self.menu.hints() {
            return hints;
        }
        let mut hints = Vec::new();
        let mut hint = |key, words: &str| hints.push(Hint::new(key, words.to_owned()));
        match self.page(ctx) {
            Page::Asks(hosts) => {
                let on = self.at(ctx);
                let host = hosts.iter().find(|h| on.as_ref() == Some(&h.key));
                hint(
                    HintKey::Confirm,
                    host.map_or(c::hosts_add(), |h| Asked::of(h).word()),
                );
                hint(HintKey::Tertiary, c::hosts_rescan());
                if host.is_some() {
                    hint(HintKey::Secondary, c::hosts_add());
                }
            }
            Page::Says(says) => {
                let on = self.at(ctx);
                let act = says.acts.iter().find(|a| on.as_deref() == Some(a.id()));
                if let Some(act) = act {
                    hint(HintKey::Confirm, act.label());
                }
            }
            Page::Rows(cut) => match self.item(&cut, ctx) {
                Some(On::Title(host, game)) => {
                    hint(HintKey::Confirm, LibraryScreen::ok_word(host, game));
                    hint(HintKey::Tertiary, m::console_hint_details());
                    hint(HintKey::Secondary, m::console_hint_options());
                }
                Some(On::Desktop(_)) => {
                    hint(HintKey::Confirm, c::lib_desktop_action());
                    hint(HintKey::Tertiary, m::console_hint_details());
                    hint(HintKey::Secondary, m::console_hint_options());
                }
                Some(On::Update) => hint(HintKey::Confirm, c::appupdate_show()),
                Some(On::Collection(..)) => hint(HintKey::Confirm, common::common_open()),
                None => {}
            },
        }
        if ctx.device.can_quit() {
            let word = match ctx.console.device_actions().is_empty() {
                true => m::console_hint_quit(),
                false => pf_l10n::client::hostcard_section_power(),
            };
            hint(HintKey::Back, word);
        }
        hints
    }

    /// What has focus, with the line under it. A row of the open menu says itself.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        if self.menu.is_up() {
            return None;
        }
        let say = |name: &str, line: &str| format!("{name}, {line}");
        match self.page(ctx) {
            Page::Asks(hosts) => {
                let on = self.at(ctx);
                let card = (hosts.iter().find(|h| on.as_ref() == Some(&h.key)))
                    .map_or_else(|| HostCard::add(ADD), |h| HostCard::of(h));
                Some(say(&card.name, &card.line))
            }
            // The button's own words.
            Page::Says(_) => None,
            Page::Rows(cut) => {
                let (row, item) = cut.find(&self.at(ctx)?, &names(&leads(ctx)))?;
                Some(match item {
                    Item::Tile(i) => {
                        let lead = &leads(ctx)[i];
                        say(&lead.name, &lead.spoken)
                    }
                    Item::Title(i) => {
                        let title = &cut.titles[row][i];
                        say(&title.name, &title.facts.join(", "))
                    }
                })
            }
        }
    }
}

/// What OK does for a host on the page that asks for one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    Pair,
    /// Its invite ended, so nothing connects: its details remove it.
    Details,
    /// It has an invite, which lets this device join and see no games.
    Connect,
}

impl Asked {
    fn of(h: &HostRow) -> Asked {
        match h.invite_ended {
            _ if !h.paired => Asked::Pair,
            Some(true) => Asked::Details,
            _ => Asked::Connect,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Asked::Pair => m::console_card_pair(),
            Asked::Details => m::console_verb_details(),
            Asked::Connect => common::common_connect(),
        }
    }
}

/// What has focus in the rows.
enum On<'a> {
    Title(&'a HostRow, &'a LibraryGame),
    /// The desktop of this host, which can be a preset's card.
    Desktop(&'a HostRow),
    Update,
    /// Row and place.
    Collection(usize, usize),
}

/// The host, and who plays there: a list of titles is theirs.
fn who(h: &HostRow) -> (String, Option<String>) {
    (h.fp_hex.clone(), h.remembered().map(|p| p.id.clone()))
}

/// The tiles before the titles of Continue: the desktop, one for each preset that is pinned to the
/// host, and a newer version of this app.
pub(super) fn leads(ctx: &Ctx) -> Vec<Lead> {
    let Some(host) = in_use(ctx.hosts, ctx.settings, ctx.split) else {
        return Vec::new();
    };
    let desktop = || c::lib_desktop().to_owned();
    let mut leads = Vec::new();
    if !host.local {
        let says = Some(host_says(host).0).filter(|s| !s.is_empty());
        let [side, screen] = desktop_facts(ctx, host);
        let spoken = [side.clone(), says, screen.clone()].into_iter().flatten();
        leads.push(Lead {
            id: DESKTOP_ID.into(),
            icon: "monitor",
            name: desktop(),
            spoken: spoken.collect::<Vec<_>>().join(" \u{b7} "),
            facts: [side, screen].into_iter().flatten().collect(),
        });
        let pinned = ctx.hosts.iter().filter(|h| h.fp_hex == host.fp_hex);
        leads.extend(pinned.filter_map(|h| {
            Some(Lead {
                id: h.key.clone(),
                icon: "monitor",
                name: h.pin.as_ref()?.name.clone(),
                facts: desktop_facts(ctx, h).into_iter().flatten().collect(),
                spoken: desktop(),
            })
        }));
    }
    if let Some(version) = offer(ctx) {
        leads.push(Lead {
            id: UPDATE.into(),
            icon: "download",
            name: c::appupdate_show().into(),
            facts: vec![version.into()],
            spoken: version.into(),
        });
    }
    leads
}

/// The other side that plays on `h`, and the screen it streams to this device unless that is the default
/// one. The bar says how the host is, and a title that runs there has its badge.
fn desktop_facts(ctx: &Ctx, h: &HostRow) -> [Option<String>; 2] {
    let screen = (h.screens.as_ref()).and_then(|t| t.card_line_under(h.screen_preset()));
    [playing_side(ctx, h).map(str::to_owned), screen]
}

/// The other side of a split window that plays on `h`, by name; the first when several do.
fn playing_side(ctx: &Ctx, h: &HostRow) -> Option<&'static str> {
    let split = ctx.split.filter(|_| !h.fp_hex.is_empty())?;
    let (side, _) = split.others_on(&h.fp_hex).next()?;
    let facts = split.sides.iter().find(|f| f.side == side)?;
    map::side_name(facts.part)
}

pub(super) fn names(leads: &[Lead]) -> Vec<String> {
    leads.iter().map(|l| l.id.clone()).collect()
}

/// The version on offer: a check found it, Later did not set it aside, and no stream runs.
fn offer<'c>(ctx: &'c Ctx) -> Option<&'c str> {
    let u = (ctx.device.update.as_ref()).filter(|u| u.notice && !ctx.streaming)?;
    u.offer.as_ref().map(|o| o.version.as_str())
}

impl Home {
    /// The host in use whose titles are to be fetched. A sleeping host is left alone: a fetch wakes
    /// it. One that nobody has asked yet is not woken, and the titles this device kept of it show
    /// meanwhile. The shared list is this one's too while the same person plays there.
    pub(crate) fn wants<'h>(
        &self,
        hosts: &'h [HostRow],
        settings: &Settings,
        split: Option<&map::Split>,
        list: &LibraryShared,
    ) -> Option<&'h HostRow> {
        let h = in_use(hosts, settings, split)?;
        let mine = |a: &(String, Option<String>)| a.0 != h.fp_hex || *a == who(h);
        let here = list.req().host == h.fp_hex && self.asked.as_ref().is_none_or(mine);
        (!h.away() && (!here || self.host.missed(h, list))).then_some(h)
    }

    pub(super) fn page<'c>(&self, ctx: &'c Ctx) -> Page<'c> {
        let Some(host) = in_use(ctx.hosts, ctx.settings, ctx.split) else {
            return Page::Asks(ctx.hosts.iter().filter(|h| h.pin.is_none()).collect());
        };
        if host.away() {
            return Page::Says(match host.can_wake {
                true => Says {
                    mark: "moon",
                    sentence: m::console_home_asleep_body(&host.name),
                    line: None,
                    waits: false,
                    acts: match host.auto_wake_off {
                        true => vec![Act::Wake, Act::Connect, Act::Details],
                        false => vec![Act::Wake, Act::Details],
                    },
                },
                false => Says {
                    mark: "monitor",
                    sentence: m::console_home_offline_body(&host.name),
                    line: None,
                    waits: false,
                    acts: vec![Act::Connect, Act::Details],
                },
            });
        }
        let cut = self.cut(host, ctx);
        let desktop = (!host.local).then_some(Act::Desktop);
        let says = |sentence: String, line: Option<String>, act: Option<Act>| {
            let acts = [act, desktop, Some(Act::Details)];
            Page::Says(Says {
                mark: "gamepad-2",
                sentence,
                line,
                waits: false,
                acts: acts.into_iter().flatten().collect(),
            })
        };
        match self.phase(&cut) {
            LibraryPhase::Error {
                title,
                body,
                can_retry,
                pair,
            } => {
                let act = match (pair, can_retry) {
                    (true, _) => Some(Act::PairAgain),
                    (false, true) => Some(Act::Retry),
                    (false, false) => None,
                };
                says(title.clone(), Some(body.clone()), act)
            }
            // This device's own host has no desktop to stream, so its rows can all be missing.
            _ if !cut.rows.is_empty() => Page::Rows(cut),
            LibraryPhase::Loading => Page::Says(Says {
                mark: "gamepad-2",
                sentence: host.name.clone(),
                line: Some(c::lib_loading().into()),
                waits: true,
                acts: vec![Act::Details],
            }),
            LibraryPhase::Empty => says(c::lib_empty().into(), None, None),
            LibraryPhase::Ready => says(host.name.clone(), None, Some(Act::Games)),
        }
    }

    /// How far the list is. A failed one that is asked for again loads.
    pub(super) fn phase<'t>(&self, cut: &'t Cut) -> &'t LibraryPhase {
        match self.retried.is_some() && self.retried == cut.from.list {
            true => &LibraryPhase::Loading,
            false => &cut.phase,
        }
    }

    /// The rows as they are now.
    fn cut(&self, host: &HostRow, ctx: &Ctx) -> Rc<Cut> {
        let from = From::of(host, self.failed, ctx);
        kept(&self.cut, from, ctx, &self.covers)
    }

    /// The rows of the last frame, for who has no console's data at hand.
    pub(super) fn last(&self) -> Option<Rc<Cut>> {
        self.cut.borrow().clone()
    }

    /// What has focus, or gets it on arrival, by its name in the tree.
    pub(super) fn at(&self, ctx: &Ctx) -> Option<String> {
        let on = self.on.as_ref();
        match self.page(ctx) {
            Page::Asks(hosts) => {
                let mut keys = hosts.iter().map(|h| h.key.as_str()).chain([ADD]);
                let first = hosts.first().map_or(ADD, |h| h.key.as_str());
                let on = keys.find(|k| on.is_some_and(|on| on == k));
                Some(on.unwrap_or(first).to_owned())
            }
            Page::Says(says) => {
                let on = says.acts.iter().find(|a| on.is_some_and(|on| on == a.id()));
                Some(on.or(says.acts.first())?.id().to_owned())
            }
            Page::Rows(cut) => {
                let leads = names(&leads(ctx));
                let on = on.filter(|on| cut.find(on, &leads).is_some());
                on.cloned().or_else(|| cut.seat(&leads))
            }
        }
    }

    /// What has focus in the rows of `cut`.
    fn item<'a>(&self, cut: &'a Cut, ctx: &'a Ctx) -> Option<On<'a>> {
        let host = in_use(ctx.hosts, ctx.settings, ctx.split)?;
        let leads = names(&leads(ctx));
        let (row, item) = cut.find(&self.at(ctx)?, &leads)?;
        Some(match item {
            Item::Tile(i) if leads[i] == DESKTOP_ID => On::Desktop(host),
            Item::Tile(i) if leads[i] == UPDATE => On::Update,
            Item::Tile(i) => On::Desktop(ctx.hosts.iter().find(|h| h.key == leads[i])?),
            Item::Title(i) => match cut.game(row, i) {
                Some(g) => On::Title(host, &cut.games[g]),
                None => On::Collection(row, i),
            },
        })
    }

    fn open(&mut self, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match self.page(ctx) {
            Page::Says(_) => return None,
            Page::Asks(hosts) => {
                let on = self.at(ctx)?;
                let host = hosts.into_iter().find(|h| h.key == on);
                let Some(h) = host else {
                    fx.push(Screen::AddHost(Hosted::of(AddHost::new())));
                    return Some(MenuPulse::Confirm);
                };
                match Asked::of(h) {
                    Asked::Pair => self.pair(h, ctx, fx),
                    Asked::Details => host_details(h, fx),
                    Asked::Connect => fx.connect = Some(ConnectIntent::to_host(h, None)),
                }
            }
            Page::Rows(cut) => match self.item(&cut, ctx)? {
                On::Title(host, game) => fx.connect = Some(LibraryScreen::launch_on(host, game)),
                On::Desktop(host) => fx.connect = Some(ConnectIntent::to_host(host, None)),
                On::Update => {
                    let screen = ctx.device.update.as_ref().and_then(update::open)?;
                    fx.push(screen);
                }
                On::Collection(row, i) => {
                    let Holds::Collections(of) = &cut.rows[row].holds else {
                        return None;
                    };
                    let of = of.get(i)?;
                    let mut shelf = LibraryScreen::new(in_use(ctx.hosts, ctx.settings, ctx.split)?);
                    shelf.set_filter(of.key.clone(), of.label.clone());
                    shelf.adopt_art(self.covers.art.clone());
                    fx.push(Screen::Library(shelf));
                }
            },
        }
        Some(MenuPulse::Confirm)
    }

    /// X: on the page that asks for a host it looks for them again.
    fn details(&mut self, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let cut = match self.page(ctx) {
            Page::Asks(_) => {
                fx.cmds.push(ConsoleCmd::Probe);
                fx.toast = Some(c::hosts_scanning().into());
                return Some(MenuPulse::Confirm);
            }
            Page::Says(_) => return None,
            Page::Rows(cut) => cut,
        };
        match self.item(&cut, ctx)? {
            On::Title(host, game) => {
                fx.push(TitlePage::screen(host, game, self.pictures(&game.id)));
            }
            On::Desktop(host) => host_details(host, fx),
            On::Update | On::Collection(..) => return Some(MenuPulse::Boundary),
        }
        Some(MenuPulse::Confirm)
    }

    /// Y: on the page that asks for a host it adds one.
    fn options(&mut self, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let cut = match self.page(ctx) {
            Page::Asks(_) => {
                fx.push(Screen::AddHost(Hosted::of(AddHost::new())));
                return Some(MenuPulse::Confirm);
            }
            Page::Says(_) => return None,
            Page::Rows(cut) => cut,
        };
        match self.item(&cut, ctx)? {
            On::Title(host, game) => {
                let page = self.pictures(&game.id);
                self.menu
                    .raise(TitleMenu::new(host, game, Some(page)).on_home());
                return Some(MenuPulse::Open);
            }
            On::Desktop(host) => fx.host_menu(CardMenu::for_host(host).on_home()),
            On::Update | On::Collection(..) => return Some(MenuPulse::Boundary),
        }
        Some(MenuPulse::Confirm)
    }

    fn act(&mut self, act: Act, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let host = in_use(ctx.hosts, ctx.settings, ctx.split)?;
        match act {
            Act::Wake => {
                fx.cmds.push(ConsoleCmd::wake(&host.key, false));
                fx.toast = Some(c::dial_waking(&host.name));
            }
            Act::Connect | Act::Desktop => fx.connect = Some(ConnectIntent::to_host(host, None)),
            Act::Retry => {
                self.retried = self.last().and_then(|cut| cut.from.list);
                fx.cmds.push(ConsoleCmd::fetch_library(host));
            }
            Act::PairAgain => self.pair(host, ctx, fx),
            Act::Games => fx.tab = Some(Tab::Games),
            Act::Details => host_details(host, fx),
        }
        Some(MenuPulse::Confirm)
    }

    fn pair(&self, h: &HostRow, ctx: &Ctx, fx: &mut Outbox) {
        let pair = Pair::new(h, &ctx.device.name, Offer::Any);
        fx.push(Screen::Pair(Hosted::of(pair)));
    }

    /// What the page of title `id` shows at once.
    pub(crate) fn pictures(&self, id: &str) -> Pictures {
        Pictures {
            art: self.art.clone(),
            cover: self.covers.poster(id).cloned().map(Pic),
        }
    }

    /// Home shows something else than `was`. A title that has focus keeps it. One that was played
    /// takes it along to Continue. Where one is gone from its row the next in its place has it. On a
    /// page that is one sentence the first action has it.
    fn changed(&mut self, was: Option<&Cut>, ctx: &Ctx) {
        match (was, self.page(ctx)) {
            (Some(was), Page::Rows(now)) => {
                if was.of_one_host(&now) {
                    let leads = names(&leads(ctx));
                    let on = self.on.take();
                    self.on = on.and_then(|on| follow(&on, was, &now, &leads));
                } else {
                    (self.on, self.left) = (None, None);
                    self.covers.clear();
                }
                if was.order != now.order {
                    self.covers.restamp();
                }
            }
            (_, Page::Says(_)) => self.on = None,
            (None, Page::Rows(_)) | (_, Page::Asks(_)) => {}
        }
    }

    /// Takes in the pictures that are done and asks for those that are wanted, by what the last frame
    /// showed.
    fn frame(&mut self, seen: &Seen, ctx: &Ctx) {
        let host = in_use(ctx.hosts, ctx.settings, ctx.split);
        self.host.frame(host, ctx.library);
        // A list that another page had fetched is Home's too.
        let (list, who) = (ctx.library.req().host, host.map(who));
        if who.as_ref().is_some_and(|w| w.0 == list) {
            let asked = self.asked.take().filter(|a| a.0 == list);
            self.asked = asked.or(who);
        }
        let Page::Rows(cut) = self.page(ctx) else {
            self.wide.clear();
            self.room = Behind::Nothing;
            return;
        };
        let shown: Vec<usize> = seen.shows.iter().flat_map(|n| cut.covers_of(n)).collect();
        cut.decode(&mut self.covers, &shown, seen.k, ctx);
        let covers = &self.covers;
        if shown
            .iter()
            .any(|g| cut.pictured(*g) && !covers.pictured(&cut.games[*g]))
        {
            self.failed += 1;
        }
        let on = self
            .at(ctx)
            .and_then(|on| cut.find(&on, &names(&leads(ctx))));
        let on = on.and_then(|(row, item)| match item {
            Item::Title(i) => cut.game(row, i),
            Item::Tile(_) => None,
        });
        let on = on.map(|g| &cut.games[g]);
        (self.ahead).frame(&self.art, on, (seen.page, seen.k), ctx);
        match Layout::of(ctx.settings) {
            Layout::Rows => {
                self.room = Behind::Nothing;
                self.open_covers(&cut, seen, ctx);
            }
            Layout::Picture => {
                self.wide.clear();
                self.fill_room(&cut, seen, ctx);
            }
        }
        let budget = ArtBudget::of(ctx.device);
        self.art.borrow_mut().sync(ctx.library, budget, ctx.t);
        self.shown = seen
            .shows
            .iter()
            .filter_map(|n| Some(n.split_once(' ')?.0.into()))
            .collect();
        self.shown.dedup();
    }

    /// Asks for the wide pictures of the cover in focus and of those beside it, and says which can
    /// open. Only the covers of Continue do.
    fn open_covers(&mut self, cut: &Cut, seen: &Seen, ctx: &Ctx) {
        let opens = |on: Option<&String>| match cut.find(on?, &[])? {
            (0, Item::Title(i)) if cut.leads() => Some(i),
            _ => None,
        };
        let near = opens(self.at(ctx).as_ref())
            .map_or([None; 3], |i| [Some(i), i.checked_add(1), i.checked_sub(1)]);
        let near = near.into_iter().chain([opens(self.left.as_ref())]);
        let mut games: Vec<usize> = near.flatten().filter_map(|i| cut.game(0, i)).collect();
        let mut had = Vec::new();
        games.retain(|g| {
            !had.contains(g) && {
                had.push(*g);
                true
            }
        });
        if let Some(high) = seen.cover {
            let [size, logo] = opened_size(f64::from(high) / seen.k, seen.k);
            for g in &games {
                self.art
                    .borrow_mut()
                    .want_opened(&cut.games[*g], size, logo);
            }
        }
        let art = self.art.borrow();
        let opened = |g: &usize| Some((cut.games[*g].id.clone(), art.opened(&cut.games[*g])?));
        self.wide = games.iter().filter_map(opened).collect();
    }

    /// Asks for the picture and the logo of the title that the page is about, and takes them once they
    /// are here. A tile has the console's own background.
    fn fill_room(&mut self, cut: &Cut, seen: &Seen, ctx: &Ctx) {
        let leads = names(&leads(ctx));
        let on = self
            .at(ctx)
            .filter(|on| matches!(cut.find(on, &leads), Some((0, _))));
        let was = self.big.take().filter(|on| cut.find(on, &leads).is_some());
        self.big = on.or(was);
        let title = match self.big.as_ref().and_then(|on| cut.find(on, &leads)) {
            Some((row, Item::Title(i))) => cut.game(row, i),
            _ => None,
        };
        let (Some(g), Some(page)) = (title, seen.page) else {
            (self.room, self.line) = Default::default();
            return;
        };
        let screen = (title::whole(page, seen.k, ctx), seen.k);
        let mut art = self.art.borrow_mut();
        let (behind, logo) = title::pictures_of(&mut art, &cut.games[g], Some(screen));
        if behind != Behind::Waits {
            self.room = behind;
        }
        let id = &cut.games[g].id;
        if self.line.0 != *id {
            self.line = (id.clone(), NameLine::new(logo.clone()));
        }
        self.line.1.follow(logo, ctx.t);
    }

    /// What the page says of the title or the tile that it is about.
    pub(super) fn head(&self, cut: &Cut, ctx: &Ctx) -> Head {
        let tiles = leads(ctx);
        let named = names(&tiles);
        let on = |name: &Option<String>| cut.find(name.as_ref()?, &named);
        let at = on(&self.at(ctx));
        let about = at.filter(|at| at.0 == 0).or_else(|| on(&self.big));
        let host = || in_use(ctx.hosts, ctx.settings, ctx.split).map(|h| h.name.clone());
        let mut flies_as = None;
        let (name, facts) = match about {
            Some((row, Item::Title(i))) => {
                let title = &cut.titles[row][i];
                flies_as = Some(title::flies_as(&title.id));
                (title.name.clone(), title.facts.clone())
            }
            Some((_, Item::Tile(i))) => {
                let tile = &tiles[i];
                let host = host().filter(|_| tile.id != UPDATE);
                let facts = host.into_iter().chain(tile.facts.iter().cloned());
                (tile.name.clone(), facts.collect())
            }
            None => (host().unwrap_or_default(), Vec::new()),
        };
        let line = &self.line.1;
        Head {
            behind: self.room.clone(),
            flies_as,
            past: ctx.ui.past.get(),
            name: line.name(&name),
            logo: line.logo(),
            has_logo: line.high(),
            facts,
            below: at.is_some_and(|at| at.0 > 0),
        }
    }

    /// A title's picture is behind the page, so what lies over it is dark glass.
    pub(crate) fn on_picture(&self) -> bool {
        self.room != Behind::Nothing
    }

    /// Which rows are built: those that show, the one with what is `on`, and [`NEAR`] on either side.
    pub(super) fn built(&self, cut: &Cut, on: Option<&str>) -> Vec<bool> {
        let mut built = vec![false; cut.rows.len()];
        let on = on.and_then(|on| on.split_once(' ')).map(|(row, _)| row);
        let rows = self.shown.iter().map(String::as_str).chain(on);
        for row in rows.filter_map(|id| cut.row(id)) {
            let to = (row + NEAR + 1).min(built.len());
            built[row.saturating_sub(NEAR)..to].fill(true);
        }
        built
    }

    pub(super) fn shown(&self) -> crate::art::Shown {
        self.covers.shown()
    }
}

fn host_details(host: &HostRow, fx: &mut Outbox) {
    let details = CardMenu::host_details(host);
    fx.push(Screen::CardMenu(Hosted::of(details)));
}

/// Where focus goes that was on `on` in `was`, now that Home shows `now`.
fn follow(on: &str, was: &Cut, now: &Cut, leads: &[String]) -> Option<String> {
    let (row, item) = was.find(on, leads)?;
    if let (Item::Title(i), Some(g)) = (item, now.drawn(on)) {
        let id = &now.games[g].id;
        let played = |cut: &Cut| cut.leads() && cut.titles[0].iter().any(|t| t.id == *id);
        if row > 0 && played(now) && !played(was) {
            return Some(on_shelf(&now.rows[0].key.id(), &was.titles[row][i].id));
        }
    }
    if now.find(on, leads).is_some() {
        return Some(on.to_owned());
    }
    let Item::Title(i) = item else {
        return None;
    };
    let row = now.row(&was.rows[row].key.id())?;
    let last = now.titles[row].len().checked_sub(1)?;
    Some(now.name((row, Item::Title(i.min(last))), leads))
}

/// What the shell asks of Home.
impl Home {
    /// The titles, while they show.
    pub(crate) fn shelf(&self) -> Option<&Home> {
        let there = self.host.row().is_some_and(|h| !h.away());
        let list = self.last().is_some_and(|cut| cut.from.list.is_some());
        (there && list).then_some(self)
    }
}
