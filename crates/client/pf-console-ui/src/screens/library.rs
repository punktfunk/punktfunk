//! The Games page: the titles of the host in use as a grid or a line of large covers, under a search
//! field, filters and the pills that say how they stand.
//!
//! [`Library`] is the screen's state, and [`Library::step`] the one place it acts. [`cut`] is what of the
//! host's titles shows, [`says`] what stands in their place where there are none, and [`view`] what the
//! page looks like. A collection, and what is hidden for a profile, is the same page over the Games tab,
//! with the titles alone.
//!
//! Focus is called by its name in the tree, so a title keeps it while the list changes around it.
//! `host.pin` is load-bearing: a page opened for a pinned card launches with that preset.

use crate::art::{ArtBudget, Covers, Decoded, Pic};
use crate::collate::{GroupKey, SortKey};
use crate::glyphs::{Hint, HintKey};
use crate::library::{LastHost, LibraryGame, LibraryPhase, LibraryShared, LibraryView, DESKTOP_ID};
use crate::model::{ConsoleCmd, HiddenAnswer, HostRow};
use crate::screens::card_menu::CardMenu;
use crate::screens::pair::{Offer, Pair};
use crate::screens::title::{Ahead, Pictures, SharedArt, TitlePage};
use crate::screens::title_menu::{self, TitleMenu};
use crate::screens::{ConnectIntent, Ctx, Focus, Outbox, Screen, ScreenState};
use crate::view::kit::{Typed, Typing};
use crate::view::Hosted;
use crate::widgets::Entry;
use pf_client_core::library::AgeRating;
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::profiles::ListedProfile;
use pf_l10n::{client as c, common, console as m};
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

mod customize;
mod cut;
mod says;
mod view;
pub(crate) use customize::Customize;
use cut::{Cut, From};
use says::{Do, Says};

#[cfg(test)]
mod tests;

/// The search field, as the page of the kit has it.
const SEARCH: &str = "search";

/// A host's titles as the shell holds the screen.
pub(crate) type LibraryScreen = Hosted<Library>;

pub(crate) struct Library {
    /// The whole row, as it was when the page opened. `pin` is the one-off preset. Boxed, as it is large
    /// and every other screen would take as much room.
    host: Box<HostRow>,
    /// The same host as the console had it last.
    last_host: LastHost,
    place: Place,
    filter: Filter,
    /// What the titles are searched for.
    query: String,
    /// Set while the search field is open.
    typing: Option<Typing>,
    /// The strictest rating that shows, `None` for any.
    age: Option<AgeRating>,
    /// The sheet that is up.
    sheet: Option<Choice>,
    /// What has focus, once a person moved it.
    on: Option<String>,
    /// The title that had focus last: the line of covers stands at it.
    title: Option<String>,
    /// The title that a jump by letter went to: its letter shows large while it has focus.
    jumped: Option<String>,
    /// How many titles on a screenful leads, by what the last frame showed.
    screenful: usize,
    /// The list whose failure Retry was pressed on: it loads until another comes.
    retried: Option<u64>,
    /// Counts the covers that turned out not to load.
    failed: u64,
    /// The covers this screen draws, decodes and evicts. Boxed for the same reason as `host`.
    covers: Box<Covers>,
    /// The large pictures of the title whose page this one leads to.
    art: SharedArt,
    ahead: Ahead,
    /// The options of a title, over the page.
    pub(super) menu: title_menu::Open,
    cut: RefCell<Option<Rc<Cut>>>,
}

/// Which of the host's titles the page is about.
enum Place {
    All,
    /// One collated group, and what the title line calls it.
    Group(GroupKey, String),
    /// What a profile hides, in place of the host's list ([`LibraryScreen::hidden`]).
    Hidden(Box<Hidden>),
}

/// The titles hidden from a profile: whose, by id and by name, and the titles asked back whose answer is
/// still out.
struct Hidden {
    profile: String,
    name: String,
    asked: Vec<String>,
    phase: LibraryPhase,
    games: Arc<Vec<LibraryGame>>,
    /// Counts the lists it has had, as the host's list does.
    generation: u64,
}

/// What a pill narrows the page to.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Filter {
    #[default]
    All,
    Favorites,
    /// A tile for each collection in place of the titles.
    Collections,
    /// The titles of this store, by its name in every language.
    Store(String),
}

impl Filter {
    /// What its pill is called in the tree.
    fn name(&self) -> String {
        match self {
            Filter::All => "\0all".into(),
            Filter::Favorites => "\0favorites".into(),
            Filter::Collections => "\0collections".into(),
            Filter::Store(store) => format!("\0store {store}"),
        }
    }
}

/// A pill that opens a sheet, which holds the choices of that pill or of all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Sort,
    View,
    Age,
    /// The one button of a narrow screen.
    All,
}

impl Choice {
    fn name(self) -> &'static str {
        match self {
            Choice::Sort => "\0sort",
            Choice::View => "\0view",
            Choice::Age => "\0age",
            Choice::All => "\0more",
        }
    }

    /// What its pill says before the choice that applies.
    fn pill(self) -> &'static str {
        match self {
            Choice::Sort => c::lib_sort_chip(),
            _ => self.label(),
        }
    }

    /// What its choices stand under in a sheet.
    fn label(self) -> &'static str {
        match self {
            Choice::Sort => c::lib_sort(),
            Choice::View => c::lib_view(),
            Choice::All => m::console_hint_options(),
            Choice::Age => c::lib_age_rating(),
        }
    }
}

/// One choice of a sheet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Pick {
    Sort(SortKey),
    View(LibraryView),
    Age(Option<AgeRating>),
}

/// The pill of what is hidden for a profile.
const HIDDEN: &str = "\0hidden";

/// What the last frame drew.
pub(crate) struct Seen {
    k: f64,
    /// What the targets are called of which any part showed.
    shows: Vec<String>,
    /// Where the options of what has focus stand.
    spot: Option<title_menu::Spot>,
    screenful: usize,
    /// The size of the page, px.
    page: Option<(f32, f32)>,
}

pub(crate) enum Msg {
    /// Focus is on what is called so in the tree.
    Reached(String),
    /// Title `i` has it.
    At(usize),
    /// OK on the title or the collection that has focus.
    Open,
    /// The page of the title that has focus.
    Details,
    /// Its options.
    Options,
    Menu(title_menu::Msg),
    Do(Do),
    Narrow(Filter),
    /// OK on the pill of what is hidden for a profile.
    Hidden,
    /// OK on a pill that opens a sheet.
    Sheet(Choice),
    Pick(Pick),
    /// The sheet closes with nothing picked.
    Shut,
    /// The search field opens. OK on it while it is open ends the typing.
    Search,
    Typed(Typed),
    /// The page is about all titles again.
    Clear,
    /// Focus goes to the first title of this letter.
    Letter(usize),
    /// Focus goes to what is called so in the tree.
    Go(String),
    /// So many letters on, or screenfuls where no letters lead the titles. Back below 0.
    Jump(isize),
    /// So many covers along the line, back below 0.
    Step(isize),
    /// Focus comes down to the line of covers from what stands over it.
    Down,
    /// The page showed this before, and this had focus.
    Changed(Option<Rc<Cut>>, Option<String>),
    Frame(Seen),
}

/// What the page shows.
enum Page {
    Says(Says),
    Titles(Rc<Cut>),
}

/// Writes `library_sort` only: every screen reads it again at each frame.
fn store_sort(sort: SortKey, ctx: &mut Ctx) {
    ctx.write(|c| {
        c.settings.library_sort = sort.id().to_string();
        true
    });
}

/// Writes `library_view`. Settings and the page share the key, and the last write wins.
fn store_view(view: LibraryView, ctx: &mut Ctx) {
    ctx.write(|c| {
        c.settings.library_view = view.id().to_string();
        true
    });
}

/// The row of the profile `host`'s titles are listed for, when the host lets this device hide its titles
/// ([`pf_client_core::hide::offer`]) and the app answers the hide.
pub(crate) fn hides_for<'a>(ctx: &Ctx<'a>, host: &HostRow) -> Option<&'a ListedProfile> {
    let pick = host.remembered().map(|p| p.id.as_str());
    let listed = ctx.profiles.listed(&host.fp_hex);
    pf_client_core::hide::offer(listed, pick).filter(|_| ctx.device.hides)
}

impl Library {
    fn new(host: &HostRow, place: Place) -> Library {
        Library {
            host: Box::new(host.clone()),
            last_host: LastHost::default(),
            place,
            filter: Filter::All,
            query: String::new(),
            typing: None,
            age: None,
            sheet: None,
            on: None,
            title: None,
            jumped: None,
            screenful: 1,
            retried: None,
            failed: 0,
            covers: Box::default(),
            art: SharedArt::default(),
            ahead: Ahead::default(),
            menu: title_menu::Open::default(),
            cut: RefCell::default(),
        }
    }

    /// The page of the Games tab, and none that stands over it.
    fn rooted(&self) -> bool {
        matches!(self.place, Place::All)
    }

    fn hidden_of(&self) -> Option<&Hidden> {
        match &self.place {
            Place::Hidden(h) => Some(h),
            Place::All | Place::Group(..) => None,
        }
    }

    fn sort(ctx: &Ctx) -> SortKey {
        SortKey::parse(&ctx.settings.library_sort)
    }

    fn arrangement(ctx: &Ctx) -> LibraryView {
        LibraryView::parse(&ctx.settings.library_view)
    }

    /// The titles as they are now. They are cut anew only where that comes out as another cut.
    fn titles(&self, ctx: &Ctx) -> Rc<Cut> {
        let own = self.hidden_of().map(|h| h.generation);
        let from = From {
            list: own.unwrap_or_else(|| ctx.library.generation()),
            failed: self.failed,
            sort: Library::sort(ctx),
            favorites: crate::library::favorites(ctx.settings, &self.host.fp_hex),
            query: self.query.clone(),
            age: self.age,
            filter: self.filter.clone(),
        };
        cut::kept(&self.cut, from, &self.place, &self.covers, ctx)
    }

    /// The titles of the last frame, for who has no console's data at hand.
    fn last(&self) -> Option<Rc<Cut>> {
        self.cut.borrow().clone()
    }

    /// How far the list of `host` is. A failed one that is asked for again loads, and so does one that can
    /// still come.
    fn phase<'t>(&self, cut: &'t Cut, host: &HostRow) -> &'t LibraryPhase {
        let comes = self.hidden_of().is_none() && cut.phase.can_still_come(host.unasked);
        match comes || self.retried == Some(cut.from.list) {
            true => &LibraryPhase::Loading,
            false => &cut.phase,
        }
    }

    fn page(&self, ctx: &Ctx) -> Page {
        let host = self.live(ctx.hosts);
        let away = says::of_host(host).filter(|_| self.rooted());
        if let Some(says) = away {
            return Page::Says(says);
        }
        let cut = self.titles(ctx);
        match says::of_list(self, self.phase(&cut, host), ctx) {
            Some(says) => Page::Says(says),
            None => Page::Titles(cut),
        }
    }

    /// The page's host as the console has it now.
    fn live<'a>(&'a self, hosts: &'a [HostRow]) -> &'a HostRow {
        let row = hosts.iter().find(|h| h.key == self.host.key);
        row.unwrap_or(&self.host)
    }

    /// The page's host with what it has up and the screens it offers now. The rest is as it was when the
    /// page opened: a pin that Home dropped does not send this page's titles elsewhere.
    fn host_now(&self, hosts: &[HostRow]) -> HostRow {
        let mut host = HostRow::clone(&self.host);
        let row = self.live(hosts);
        host.running.clone_from(&row.running);
        host.screens.clone_from(&row.screens);
        host
    }

    /// The pills after the filters, in their order. A library without age ratings has none for them.
    fn options(&self, cut: &Cut) -> Vec<Choice> {
        let mut options = vec![Choice::Sort, Choice::View];
        if !cut.limits.is_empty() {
            options.push(Choice::Age);
        }
        options
    }

    /// Something of `cut` is called `name`.
    fn has(&self, cut: &Cut, name: &str, ctx: &Ctx) -> bool {
        let over = |name: &str| {
            name == SEARCH
                || name == Choice::All.name()
                || cut.pills.iter().any(|p| p.filter.name() == name)
                || self.options(cut).iter().any(|o| o.name() == name)
                || name == HIDDEN && hides_for(ctx, &self.host).is_some()
        };
        cut.place(name).is_some() || cut.deck(name).is_some() || self.rooted() && over(name)
    }

    /// What has focus, or gets it on arrival, by its name in the tree.
    fn at(&self, ctx: &Ctx) -> Option<String> {
        let on = self.on.as_ref();
        match self.page(ctx) {
            Page::Says(says) => {
                let on = says
                    .acts
                    .iter()
                    .find(|a| on.is_some_and(|on| a.act().id == on));
                Some(on.or(says.acts.first())?.act().id.to_owned())
            }
            Page::Titles(cut) => {
                let on = on.filter(|on| self.has(&cut, on, ctx));
                on.cloned().or_else(|| self.seat(&cut))
            }
        }
    }

    /// Where focus is on arrival: the title that had it last, else the first title or collection, else
    /// the filter that leaves none.
    fn seat(&self, cut: &Cut) -> Option<String> {
        let last = self.title.clone().filter(|t| cut.place(t).is_some());
        let first = || cut.titles.first().map(|t| t.id.clone());
        let deck = || cut.decks.first().map(|d| d.name.clone());
        let pill = || self.rooted().then(|| cut.filter.name());
        last.or_else(first).or_else(deck).or_else(pill)
    }

    /// The place of the title in focus, or of the one that had it last.
    fn stands(&self, cut: &Cut) -> usize {
        let of = |name: &Option<String>| cut.place(name.as_ref()?);
        of(&self.on).or_else(|| of(&self.title)).unwrap_or(0)
    }

    /// The title in focus.
    fn game<'a>(&self, cut: &'a Cut, ctx: &Ctx) -> Option<&'a LibraryGame> {
        cut.game(cut.place(&self.at(ctx)?)?)
    }

    fn go_to(&mut self, name: String, fx: &mut Outbox) -> Option<MenuPulse> {
        self.reach(name.clone());
        fx.focus = Some(Focus::On(name));
        Some(MenuPulse::Move)
    }

    fn reach(&mut self, name: String) {
        if self.jumped.as_ref() != Some(&name) {
            self.jumped = None;
        }
        self.on = Some(name);
    }

    fn open(&mut self, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let Page::Titles(cut) = self.page(ctx) else {
            return None;
        };
        if let Some(deck) = cut.deck(&self.at(ctx)?) {
            // This list filtered, so nothing is fetched, with the covers already decoded here.
            let place = Place::Group(deck.key.clone(), deck.label.clone());
            let mut page = Library::new(&self.host, place);
            page.covers.art = self.covers.art.clone();
            page.age = self.age;
            fx.push(Screen::Library(Hosted::of(page)));
            return Some(MenuPulse::Confirm);
        }
        let game = self.game(&cut, ctx)?;
        if self.hidden_of().is_some() {
            return self.show_again(game, fx);
        }
        fx.connect = Some(LibraryScreen::launch_on(&self.host_now(ctx.hosts), game));
        Some(MenuPulse::Confirm)
    }

    /// The options of the title in focus. Among those hidden for a profile Y does what OK does, as the
    /// legend says.
    fn raise_menu(&mut self, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let Page::Titles(cut) = self.page(ctx) else {
            return None;
        };
        let Some(game) = self.game(&cut, ctx) else {
            return Some(MenuPulse::Boundary);
        };
        if self.hidden_of().is_some() {
            return self.show_again(game, fx);
        }
        let page = Some(self.pictures(&game.id));
        let menu = TitleMenu::new(&self.host_now(ctx.hosts), game, page);
        self.menu.raise(menu);
        Some(MenuPulse::Open)
    }

    /// The title in focus, where it has a page. One hidden for a profile has none.
    fn opens<'a>(&self, cut: &'a Cut, ctx: &Ctx) -> Option<&'a LibraryGame> {
        self.game(cut, ctx).filter(|_| self.hidden_of().is_none())
    }

    /// The page of the title in focus.
    fn details(&mut self, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let Page::Titles(cut) = self.page(ctx) else {
            return None;
        };
        let Some(game) = self.opens(&cut, ctx) else {
            return Some(MenuPulse::Boundary);
        };
        let host = self.host_now(ctx.hosts);
        fx.push(TitlePage::screen(&host, game, self.pictures(&game.id)));
        Some(MenuPulse::Confirm)
    }

    /// What the page of title `id` shows at once.
    pub(crate) fn pictures(&self, id: &str) -> Pictures {
        Pictures {
            art: self.art.clone(),
            cover: self.covers.poster(id).cloned().map(Pic),
        }
    }

    /// Asks the host to show `game` to the profile again, once until it answers.
    fn show_again(&mut self, game: &LibraryGame, fx: &mut Outbox) -> Option<MenuPulse> {
        let Place::Hidden(h) = &mut self.place else {
            return None;
        };
        if h.asked.contains(&game.id) {
            return Some(MenuPulse::Boundary);
        }
        h.asked.push(game.id.clone());
        fx.cmds.push(ConsoleCmd::SetHidden {
            addr: self.host.addr.clone(),
            mgmt: self.host.mgmt_port,
            fp_hex: self.host.fp_hex.clone(),
            profile: h.profile.clone(),
            name: h.name.clone(),
            app_id: game.id.clone(),
            title: game.title.clone(),
            hidden: false,
        });
        Some(MenuPulse::Confirm)
    }

    fn act(&mut self, act: Do, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let host = self.live(ctx.hosts);
        match act {
            Do::Wake => {
                fx.cmds.push(ConsoleCmd::wake(&host.key, false));
                fx.toast = Some(c::dial_waking(&host.name));
            }
            Do::Connect | Do::Desktop => {
                let host = self.host_now(ctx.hosts);
                fx.connect = Some(ConnectIntent::to_host(&host, None));
            }
            Do::Retry => {
                let fetch = self.fetch_hidden();
                fx.cmds
                    .push(fetch.unwrap_or_else(|| ConsoleCmd::fetch_library(&self.host)));
                self.retried = Some(self.titles(ctx).from.list);
            }
            Do::PairAgain => {
                let pair = Pair::new(host, &ctx.device.name, Offer::Any);
                fx.push(Screen::Pair(Hosted::of(pair)));
            }
            Do::Details => {
                let details = CardMenu::host_details(host);
                fx.push(Screen::CardMenu(Hosted::of(details)));
            }
        }
        Some(MenuPulse::Confirm)
    }

    /// The search field opens over all titles, with what stood in it. While it is open this ends the
    /// typing. A key that finds from anywhere on the page sends the same.
    fn find(&mut self, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if self.typing.is_some() {
            return self.typed(Typed::Done, ctx, fx);
        }
        if !self.rooted() || matches!(self.page(ctx), Page::Says(_)) {
            return Some(MenuPulse::Boundary);
        }
        let typing = Typing::new(ctx.device);
        self.filter = Filter::All;
        self.reach(SEARCH.into());
        // The console's own keys take focus themselves.
        if !typing.drawn() {
            fx.focus = Some(Focus::On(SEARCH.into()));
        }
        self.typing = Some(typing);
        Some(MenuPulse::Confirm)
    }

    /// A query takes any printable character. Done and Return go on to the first title found, and Back
    /// to the field.
    fn typed(&mut self, typed: Typed, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let typing = self.typing?;
        let on = typed == Typed::Return;
        let admits = |_: &str, c: char| !c.is_control();
        let (entry, pulse) = typing.step(typed, &mut self.query, admits, fx);
        if entry == Entry::Stay {
            return pulse;
        }
        self.typing = None;
        let first = || Some(self.titles(ctx).titles.first()?.id.clone());
        let to = Some(()).filter(|()| entry == Entry::Done || on);
        let to = to.and_then(|()| first());
        self.go_to(to.unwrap_or_else(|| SEARCH.into()), fx);
        pulse
    }

    /// Focus goes `by` letters on, back below 0: first to the start of its own. Where no letters lead
    /// the titles it goes that many screenfuls.
    fn jump(&mut self, by: isize, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let Page::Titles(cut) = self.page(ctx) else {
            return None;
        };
        if self.typing.is_some() {
            return None;
        }
        if cut.letters.is_empty() {
            return self.step_by(by * self.screenful as isize, ctx, fx);
        }
        match cut.jump(self.stands(&cut), by) {
            Some(to) => self.jump_to(&cut, to, fx),
            None => Some(MenuPulse::Boundary),
        }
    }

    /// Focus goes to title `to`, whose letter then shows large.
    fn jump_to(&mut self, cut: &Cut, to: usize, fx: &mut Outbox) -> Option<MenuPulse> {
        let id = cut.titles.get(to)?.id.clone();
        self.jumped = Some(id.clone());
        self.go_to(id, fx)
    }

    /// Focus goes `by` titles on from the one that has it.
    fn step_by(&mut self, by: isize, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let cut = self.titles(ctx);
        let i = self.stands(&cut);
        let last = cut.titles.len().checked_sub(1)?;
        let to = i.saturating_add_signed(by).min(last);
        if to == i {
            return Some(MenuPulse::Boundary);
        }
        self.go_to(cut.titles[to].id.clone(), fx)
    }

    /// The page shows something else than `was`. What has focus keeps it, and where its title is gone
    /// from the same choice of titles the one in its place has it.
    fn changed(&mut self, was: Option<&Cut>, ctx: &Ctx) {
        let (Page::Titles(now), Some(was)) = (self.page(ctx), was) else {
            // A sheet and an open field go with the titles they are about.
            (self.on, self.sheet, self.typing) = (None, None, None);
            return;
        };
        let same =
            (&was.from.query, was.age, &was.filter) == (&now.from.query, now.age, &now.filter);
        let next = |name: &Option<String>| -> Option<String> {
            let name = name.as_ref()?;
            let gone = was.place(name).filter(|_| now.place(name).is_none());
            let last = now.titles.len().checked_sub(1);
            match (gone, last) {
                (Some(i), Some(last)) if same => Some(now.titles[i.min(last)].id.clone()),
                (Some(_), _) => None,
                (None, _) => Some(name.clone()),
            }
        };
        let on = next(&self.on).filter(|on| self.has(&now, on, ctx));
        (self.on, self.title) = (on, next(&self.title));
        // A badge or a download's progress keeps every title where it is.
        if was.order != now.order {
            self.covers.restamp();
        }
    }

    /// Takes in the covers that are done and asks for those that are wanted, by what the last frame
    /// showed.
    fn frame(&mut self, seen: Seen, ctx: &Ctx) {
        self.screenful = seen.screenful;
        let host = ctx.hosts.iter().find(|h| h.key == self.host.key);
        self.last_host.frame(host, ctx.library);
        let Page::Titles(cut) = self.page(ctx) else {
            return;
        };
        let covers = &mut self.covers;
        // The cache is sized for the scale its covers are drawn at, and a decode cannot redo that.
        (covers.art_k, covers.t, covers.art_budget) = (seen.k, ctx.t, ArtBudget::of(ctx.device));
        let shown: Vec<usize> = (seen.shows.iter()).flat_map(|n| cut.covers_of(n)).collect();
        let waits = |g: &usize| cut.pictured(*g) && !covers.pictured(&cut.games[*g]);
        let failed = shown.iter().any(waits);
        cut.decode(covers, shown, &self.host.fp_hex, ctx);
        self.failed += u64::from(failed);
        let budget = ArtBudget::of(ctx.device);
        let on = self.opens(&cut, ctx);
        (self.ahead).frame(&self.art, on, (seen.page, seen.k), ctx);
        self.art.borrow_mut().sync(ctx.library, budget, ctx.t);
    }

    /// The command that fills a page of hidden titles, or asks again.
    pub(crate) fn fetch_hidden(&self) -> Option<ConsoleCmd> {
        let h = self.hidden_of()?;
        Some(ConsoleCmd::FetchHidden {
            addr: self.host.addr.clone(),
            mgmt: self.host.mgmt_port,
            fp_hex: self.host.fp_hex.clone(),
            profile: h.profile.clone(),
        })
    }

    /// The profile a page of hidden titles lists for; `None` on any other.
    pub(crate) fn hidden_profile(&self) -> Option<&str> {
        self.hidden_of().map(|h| h.profile.as_str())
    }

    // Narrow host readers for `RefreshRunning`. A `&HostRow` also hands over pin and preset.
    pub(crate) fn host_addr(&self) -> &str {
        &self.host.addr
    }

    pub(crate) fn host_mgmt_port(&self) -> u16 {
        self.host.mgmt_port
    }

    pub(crate) fn host_fp_hex(&self) -> &str {
        &self.host.fp_hex
    }

    pub(crate) fn host_key(&self) -> &str {
        &self.host.key
    }

    /// The host's list is to be asked for, or once more ([`LastHost::missed`]). `host` is that host as it
    /// is now, and [`LibraryScreen::asked`] says that it was asked.
    pub(crate) fn wants(&self, host: &HostRow, list: &LibraryShared) -> bool {
        !host.away() && (list.req().host != host.fp_hex || self.last_host.missed(host, list))
    }

    /// Whether these are `host`'s titles: same row key, the same pin, if any, the same remembered
    /// profile, whose library it is, and the same answer to whether it is this device's own host, which
    /// decides what a press on a title does.
    pub(crate) fn shelf_of(&self, host: &HostRow) -> bool {
        fn pin(h: &HostRow) -> Option<&str> {
            h.pin.as_ref().map(|p| p.id.as_str())
        }
        fn plays(h: &HostRow) -> Option<&str> {
            h.remembered().map(|p| p.id.as_str())
        }
        self.host.key == host.key
            && pin(&self.host) == pin(host)
            && plays(&self.host) == plays(host)
            && self.host.local == host.local
    }

    /// What a screen reader says of a pill: what it is about, what it is set to or how much it shows, and
    /// whether it is the one that applies.
    fn pill_said(&self, cut: &Cut, name: &str, ctx: &Ctx) -> Option<String> {
        if let Some(pill) = cut.pills.iter().find(|p| p.filter.name() == name) {
            let mut said = format!("{}, {}", pill.label, pill.count);
            if pill.filter == cut.filter {
                said = format!("{said}, {}", m::console_lib_selected_a11y());
            }
            return Some(said);
        }
        let option = self.options(cut).into_iter().find(|o| o.name() == name)?;
        Some(format!(
            "{}, {}",
            option.pill(),
            self.set_to(cut, option, ctx)
        ))
    }

    /// What `option` is set to.
    fn set_to(&self, cut: &Cut, option: Choice, ctx: &Ctx) -> String {
        match option {
            Choice::Sort => Library::sort(ctx).label().to_owned(),
            Choice::View => Library::arrangement(ctx).label().to_owned(),
            Choice::Age => pf_client_core::library::age_label(cut.age),
            Choice::All => String::new(),
        }
    }
}

/// How the shell and the other screens make this one and what they ask it. A change here is one that
/// no component sent, and the next input or frame shows it.
impl LibraryScreen {
    pub(crate) fn new(host: &HostRow) -> LibraryScreen {
        Hosted::of(Library::new(host, Place::All))
    }

    /// What profile `profile`, called `name`, hides on `host`: the titles alone, OK showing one again.
    /// Lists what [`Self::set_hidden_list`] hands it.
    pub(crate) fn hidden(host: &HostRow, profile: &str, name: &str) -> LibraryScreen {
        let hidden = Hidden {
            profile: profile.into(),
            name: name.into(),
            asked: Vec::new(),
            phase: LibraryPhase::Loading,
            games: Arc::default(),
            generation: 0,
        };
        Hosted::of(Library::new(host, Place::Hidden(Box::new(hidden))))
    }

    /// The host's answer for a page of hidden titles.
    pub(crate) fn set_hidden_list(&mut self, answer: HiddenAnswer) {
        let Place::Hidden(h) = &mut self.state_mut().place else {
            return;
        };
        h.phase = match answer {
            HiddenAnswer::Listed(games) if games.is_empty() => LibraryPhase::Empty,
            HiddenAnswer::Listed(games) => {
                h.games = Arc::new(games);
                LibraryPhase::Ready
            }
            HiddenAnswer::Failed(why) => LibraryPhase::Error {
                title: c::lib_load_failed().into(),
                body: why,
                can_retry: true,
                pair: false,
            },
        };
        h.generation += 1;
    }

    /// Title `id` is back among its profile's: it leaves this page, and focus takes the title that
    /// slides into its place. The title it was.
    pub(crate) fn drop_hidden(&mut self, id: &str) -> Option<LibraryGame> {
        let Place::Hidden(h) = &mut self.state_mut().place else {
            return None;
        };
        h.asked.retain(|a| a != id);
        let at = h.games.iter().position(|g| g.id == id)?;
        let gone = Arc::make_mut(&mut h.games).remove(at);
        if h.games.is_empty() {
            h.phase = LibraryPhase::Empty;
        }
        h.generation += 1;
        Some(gone)
    }

    /// A hidden title the host kept hidden: OK may ask again.
    pub(crate) fn keep_hidden(&mut self, id: &str) {
        if let Place::Hidden(h) = &mut self.state_mut().place {
            h.asked.retain(|a| a != id);
        }
    }

    /// One collated group. It is set before the first frame, so the whole library never flashes.
    pub(crate) fn set_filter(&mut self, key: GroupKey, label: String) {
        self.state_mut().place = Place::Group(key, label);
    }

    /// The shell has asked `host`, this page's, for its list.
    pub(crate) fn asked(&mut self, host: &HostRow) {
        self.state_mut().last_host.asked(host);
    }

    /// Takes the decoded covers of the screen that opened this one.
    pub(crate) fn adopt_art(&mut self, art: impl Into<Rc<Decoded>>) {
        self.state_mut().covers.art = art.into();
    }

    /// Launch `g` on `host`. The host gives this device its own running launch back, so the
    /// same launch resumes it. OK on a cover and Play in its menu both read this.
    pub(crate) fn launch_on(host: &HostRow, g: &LibraryGame) -> ConnectIntent {
        let game = (g.id.as_str(), g.title.as_str());
        ConnectIntent::to_host(host, (!Self::on_desk(host, g)).then_some(game))
    }

    /// `g` is up and not this device's to resume: a launch would start a second copy, so the
    /// host's desktop is streamed instead. This device's own host streams nothing, so there
    /// `g` is started.
    pub(crate) fn on_desk(host: &HostRow, g: &LibraryGame) -> bool {
        g.running && !g.resumable && !host.local
    }

    /// The word for what OK on `g` does ([`Self::launch_on`]).
    pub(crate) fn ok_word(host: &HostRow, g: &LibraryGame) -> &'static str {
        if g.id == DESKTOP_ID || Self::on_desk(host, g) {
            c::lib_desktop_action()
        } else if g.running {
            c::lib_resume()
        } else if g.launcher {
            common::common_open()
        } else {
            common::common_play()
        }
    }
}

impl ScreenState for Library {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::Reached(name) => {
                // The covers are built once their page is measured. Until then focus falls on what stands
                // over them, and the cover that is to have it takes it as it comes.
                if let (None, Some(seat)) = (&self.on, self.at(ctx).filter(|at| *at != name)) {
                    self.on = Some(seat);
                    return None;
                }
                self.leave_field(&name);
                self.reach(name);
                Some(MenuPulse::Move)
            }
            Msg::At(i) => {
                let id = self.titles(ctx).titles.get(i)?.id.clone();
                self.leave_field(&id);
                self.title = Some(id.clone());
                self.reach(id);
                Some(MenuPulse::Move)
            }
            Msg::Open => self.open(ctx, fx),
            Msg::Details => self.details(ctx, fx),
            Msg::Options => self.raise_menu(ctx, fx),
            Msg::Menu(msg) => self.menu.step(msg, ctx, fx),
            Msg::Do(act) => self.act(act, ctx, fx),
            Msg::Narrow(filter) => {
                if self.titles(ctx).filter == filter {
                    return Some(MenuPulse::Boundary);
                }
                // A tile stands for its whole collection.
                if filter == Filter::Collections {
                    self.query.clear();
                }
                self.filter = filter;
                Some(MenuPulse::Confirm)
            }
            Msg::Hidden => {
                let row = hides_for(ctx, &self.host)?;
                let hidden = LibraryScreen::hidden(&self.host, &row.id, &row.display_name);
                fx.cmds.extend(hidden.fetch_hidden());
                fx.push(Screen::Library(hidden));
                Some(MenuPulse::Confirm)
            }
            Msg::Sheet(choice) => {
                self.sheet = Some(choice);
                Some(MenuPulse::Confirm)
            }
            Msg::Pick(pick) => {
                match pick {
                    Pick::Sort(sort) => store_sort(sort, ctx),
                    Pick::View(view) => store_view(view, ctx),
                    Pick::Age(age) => self.age = age,
                }
                self.sheet = None;
                Some(MenuPulse::Confirm)
            }
            Msg::Shut => {
                self.sheet = None;
                Some(MenuPulse::Back)
            }
            Msg::Search => self.find(ctx, fx),
            Msg::Typed(typed) => self.typed(typed, ctx, fx),
            Msg::Clear => {
                self.query.clear();
                self.go_to(SEARCH.into(), fx);
                Some(MenuPulse::Back)
            }
            Msg::Letter(i) => {
                let cut = self.titles(ctx);
                self.jump_to(&cut, *cut.starts.get(i)?, fx)
            }
            Msg::Go(name) => self.go_to(name, fx),
            Msg::Jump(by) => self.jump(by, ctx, fx),
            Msg::Step(by) => self.step_by(by, ctx, fx),
            Msg::Down => {
                let cut = self.titles(ctx);
                let id = cut.titles.get(self.stands(&cut))?.id.clone();
                self.go_to(id, fx)
            }
            Msg::Changed(was, on) => {
                self.changed(was.as_deref(), ctx);
                // Focus stays in the open menu, and is on the page again once that closes.
                let at = self.at(ctx).filter(|_| !self.menu.is_up());
                fx.focus = at.filter(|at| on.as_ref() != Some(at)).map(Focus::On);
                None
            }
            Msg::Frame(mut seen) => {
                self.menu.stands(seen.spot.take());
                self.frame(seen, ctx);
                None
            }
        }
    }

    fn title(&self) -> String {
        match &self.place {
            Place::All => m::console_tab_games().into(),
            Place::Group(_, label) => label.clone(),
            Place::Hidden(h) => c::lib_hidden_for(&h.name),
        }
    }

    /// How many titles a page over the Games tab has.
    fn title_line(&self, ctx: &Ctx) -> Option<String> {
        let Page::Titles(cut) = self.page(ctx) else {
            return None;
        };
        (!self.rooted()).then(|| c::lib_collection_titles(cut.view.len() as u64))
    }

    /// That the titles are those of the last visit, while the host is asked or stays away.
    fn foot(&self, ctx: &Ctx) -> Option<Cow<'static, str>> {
        let own = matches!(self.page(ctx), Page::Titles(_)) && self.hidden_of().is_none();
        let stands = self.typing.is_none() && self.sheet.is_none();
        let note = ctx.library.snapshot().stale.note();
        note.filter(|_| own && stands).map(Cow::Borrowed)
    }

    /// A title with the line under it, a collection, or a pill. A row of the open menu says itself.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let Page::Titles(cut) = self.page(ctx) else {
            return None;
        };
        if self.sheet.is_some() || self.typing.is_some() || self.menu.is_up() {
            return None;
        }
        let at = self.at(ctx)?;
        if let Some(title) = cut.place(&at).map(|i| &cut.titles[i]) {
            return Some(format!("{}, {}", title.name, title.facts.join(", ")));
        }
        self.pill_said(&cut, &at, ctx)
    }

    /// Back shuts a sheet and clears a search.
    fn names_every_key(&self) -> bool {
        self.sheet.is_some() || !self.query.is_empty()
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some(hints) = self.menu.hints() {
            return hints;
        }
        if self.sheet.is_some() {
            return vec![
                Hint::new(HintKey::Confirm, common::common_select()),
                Hint::new(HintKey::Back, common::common_close()),
            ];
        }
        if let Some(typing) = &self.typing {
            return typing.hints(ctx.device, common::common_done());
        }
        let mut hints = Vec::new();
        let mut hint = |key, words: &str| hints.push(Hint::new(key, words.to_owned()));
        let at = self.at(ctx);
        match self.page(ctx) {
            Page::Says(says) => {
                let act = says.acts.iter().map(|a| a.act());
                if let Some(act) = act.into_iter().find(|a| at.as_deref() == Some(a.id)) {
                    hint(HintKey::Confirm, act.label);
                }
            }
            Page::Titles(cut) => {
                let at = at.unwrap_or_default();
                match (self.game(&cut, ctx), self.hidden_of()) {
                    (Some(_), Some(h)) => {
                        // Confirm and Secondary both bring a title back, so the legend lists each.
                        let show = c::lib_show_for(&h.name);
                        hint(HintKey::Confirm, &show);
                        hint(HintKey::Secondary, &show);
                    }
                    (Some(game), None) => {
                        hint(HintKey::Confirm, LibraryScreen::ok_word(&self.host, game));
                        hint(HintKey::Tertiary, m::console_hint_details());
                        hint(HintKey::Secondary, m::console_hint_options());
                    }
                    _ if cut.deck(&at).is_some() || at == HIDDEN => {
                        hint(HintKey::Confirm, common::common_open());
                    }
                    _ => hint(HintKey::Confirm, common::common_select()),
                }
                let pad = ctx.device.facts();
                if self.rooted() && pad.pad_view {
                    hint(HintKey::View, m::console_hint_search());
                }
                if !cut.titles.is_empty() && pad.pad_triggers {
                    let words = match cut.letters.is_empty() {
                        true => m::console_hint_page(),
                        false => m::console_hint_letter(),
                    };
                    hint(HintKey::Triggers, words);
                }
            }
        }
        match self.rooted() {
            true if !self.query.is_empty() => hint(HintKey::Back, m::console_lib_search_clear()),
            true => {}
            false => hint(HintKey::Back, common::common_back()),
        }
        hints
    }
}

impl Library {
    /// Where the device's own keyboard types, focus can leave the open field, and that closes it.
    fn leave_field(&mut self, to: &str) {
        if to != SEARCH && !to.starts_with("key ") {
            self.typing = None;
        }
    }
}

#[cfg(test)]
impl Library {
    /// The ids of the titles that show, in their order.
    pub(crate) fn shown(&self) -> Vec<String> {
        let cut = self.last().expect("a frame cut the titles");
        cut.titles.iter().map(|t| t.id.clone()).collect()
    }
}
