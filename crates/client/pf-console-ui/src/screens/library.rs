//! One host's titles: the Games tab's rows over a grid or a coverflow shelf.
//!
//! [`Library`] is the screen's state, and [`Library::step`] the one place it acts. [`view`] is what it
//! looks like: every line in one page that scrolls, the sort and view pills ([`bar`]), the host pill,
//! the section rows, and the field, which is the grid or the shelf ([`shelf`]) by `library_view`.
//! [`games`] says which lines there are and takes the D-pad across them. A collection's shelf has
//! only the pills and its field. Home holds the same state for the games under its hosts, a plain
//! grid ([`Library::embedded`], [`Under`]).
//!
//! What the lists hold comes from the console's data at each frame ([`Library::titles`]). A cursor is
//! a place in the list as it is shown; where the list is another one the cursor goes along
//! ([`Library::moved`]).
//!
//! `host.pin` is load-bearing: a pinned card launches with that preset. Posters decode in
//! [`crate::art`], so every screen keeps one cache size. The cards arrive once one near the cursor
//! has its art, or after 400 ms.

use crate::anim::{entrances, Entrance};
use crate::art::{ArtBudget, Covers};
use crate::collate::{GroupKey, SortKey};
use crate::collections::Collection;
use crate::glyphs::{Hint, HintKey};
use crate::library::{
    store_label, LibraryGame, LibraryPhase, LibrarySnapshot, LibraryView, Section, Stale,
    DESKTOP_ID,
};
use crate::model::{ConsoleCmd, HiddenAnswer, HostRow};
use crate::screens::pair::{Offer, Pair};
use crate::screens::{ConnectIntent, Ctx, Focus, Outbox, Screen, ScreenState};
use crate::view::Hosted;
use pf_client_core::library::AgeRating;
use pf_client_core::library_rows;
use pf_client_core::menu_nav::{MenuDir, MenuPulse};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

mod age_filter;
pub(crate) mod bar;
pub(crate) mod card;
mod customize;
mod games;
mod shelf;
mod view;
pub(crate) use age_filter::{AgeFilter, AgeLimit};
pub(crate) use customize::Customize;
use games::{line_of, Line, Stack, Zone};
pub(crate) use view::{Under, ViewProps, PAGE, REVEAL_AIR};

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::Spot;

/// The cards arrive after this long in a list without art, seconds.
const ART_WAIT: f64 = 0.4;

/// The state card's button.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum StateAction {
    Retry,
    Pair,
    StreamDesktop,
}

impl StateAction {
    pub(super) fn label(self) -> &'static str {
        match self {
            StateAction::Retry => pf_l10n::common::common_retry(),
            StateAction::Pair => pf_l10n::console::console_card_pair_again(),
            StateAction::StreamDesktop => pf_l10n::client::lib_stream_desktop(),
        }
    }
}

/// Writes `library_sort` only: every screen reads it again at each frame.
pub(super) fn store_sort(sort: SortKey, ctx: &mut Ctx) {
    ctx.write(|c| {
        c.settings.library_sort = sort.id().to_string();
        true
    });
}

/// Writes `library_view`. Settings and the bar share the key, and the last write wins.
fn store_view(view: LibraryView, ctx: &mut Ctx) {
    ctx.write(|c| {
        c.settings.library_view = view.id().to_string();
        true
    });
}

/// A host's titles as the shell holds the screen.
pub(crate) type LibraryScreen = Hosted<Library>;

pub(crate) struct Library {
    /// The whole row: a collection's shelf is built from it. `pin` is the one-off preset. Boxed, as
    /// it is large and every other screen would take as much room.
    host: Box<HostRow>,
    /// One collated group, and what the title calls it. It is held and not derived: a store and a
    /// platform can read the same.
    filter: Option<GroupKey>,
    filter_label: Option<String>,
    /// A title search as typed ([`library_rows::finder`]).
    query: Option<String>,
    /// The age filter, which a collection's or a search's shelf shares with the one it opened from.
    pub(crate) age: AgeLimit,
    /// A collection's or a search's shelf: the pills and the field, no rows.
    drilled: bool,
    /// What a profile hides, in place of the host's list ([`LibraryScreen::hidden`]).
    hidden: Option<Box<Hidden>>,
    /// Under the hosts on Home: the plain grid, no pills.
    embedded: bool,
    /// Where the D-pad is. `None` until a person moved it or the list is ready: focus is then where
    /// it lands on arrival ([`games::seat`]).
    zone: Option<Zone>,
    /// The field's own place, wherever the D-pad is.
    cursor: usize,
    /// The column a step up or down in the grid left, in a grid of how many columns. `None` where it
    /// is the cursor's own.
    column: Option<(usize, usize)>,
    /// The list whose failure Retry was pressed on ([`Cut::generation`]): it loads until another
    /// comes.
    retried: Option<u64>,
    arrival: Arrival,
    /// The covers this screen draws, decodes and evicts. Boxed for the same reason as `host`.
    covers: Box<Covers>,
    /// The last list that was asked for, until what it is made of changes ([`Library::titles`]).
    list: RefCell<Option<Rc<Titles>>>,
}

/// The titles hidden from a profile, as their own shelf: whose, by id and by name, and the titles
/// asked back whose answer is still out.
struct Hidden {
    profile: String,
    name: String,
    asked: Vec<String>,
    phase: LibraryPhase,
    games: Arc<Vec<LibraryGame>>,
    /// Counts the lists it has had, as [`Cut::generation`].
    generation: u64,
}

/// How far the field's cards are with arriving.
#[derive(Clone, Copy)]
enum Arrival {
    /// None shows: they wait for a cover, since then.
    Waits(Option<f64>),
    /// They arrive outward from this title.
    Began(Entrance, usize),
}

/// What a list is cut by. Another one of these is another list.
#[derive(Clone, PartialEq)]
struct Cut {
    generation: u64,
    sort: SortKey,
    /// The limit that was picked, offered by these titles or not.
    age: Option<AgeRating>,
    sections: Vec<(Section, bool)>,
    favorites: Vec<String>,
}

/// The titles as this screen shows them.
pub(crate) struct Titles {
    cut: Cut,
    phase: LibraryPhase,
    /// In the host's order. What follows names a title by its place in here.
    games: Arc<Vec<LibraryGame>>,
    /// Titles of the disk cache, which is not an error: a sleeping host still has a library.
    stale: Stale,
    /// The host whose list it is, how often a title in it was hidden or shown in place, and how
    /// often its order was another.
    host: String,
    edits: u64,
    order: u64,
    /// The limits the age filter offers: none where no title has a rating.
    limits: Vec<AgeRating>,
    /// The limit that applies. `None` is any rating.
    age: Option<AgeRating>,
    /// The search and the age filter leave no title, in any section.
    nothing: bool,
    /// The field, in display order.
    view: Vec<usize>,
    /// How many of the field's titles lead it ([`LibraryGame::leads`]).
    lead: usize,
    collections: Vec<Collection>,
    /// What each row of titles holds, by its section.
    rows: Vec<(Section, Vec<usize>)>,
    /// The covers know the order ([`Covers::place`]).
    placed: Cell<bool>,
}

impl Titles {
    /// The field's title `i`.
    fn game(&self, i: usize) -> Option<&LibraryGame> {
        self.games.get(*self.view.get(i)?)
    }

    /// Where in the field title `id` is.
    fn find(&self, id: &str) -> Option<usize> {
        self.view.iter().position(|&g| self.games[g].id == id)
    }
}

impl PartialEq for Titles {
    /// One list is another only where it is the same cut of it.
    fn eq(&self, other: &Titles) -> bool {
        std::ptr::eq(self, other)
    }
}

/// What the page showed before its lines or its list changed.
pub(crate) struct Was {
    titles: Rc<Titles>,
    /// The lines focus could stand on, and the section of each row.
    stops: Vec<Line>,
    sections: Vec<Section>,
    /// What the node was called that focus was on, if that was in the page.
    on: Option<String>,
}

/// Every step says how many columns the field's grid has where it was taken, 0 for none.
pub(crate) enum Msg {
    /// Focus landed on this. In the field it is title `.1`.
    Reached(Zone, usize),
    /// The D-pad across the lines, and any way in the field.
    Go(MenuDir, usize),
    /// A shoulder, back below 0.
    Jump(isize, usize),
    /// A wheel's notch, up below 0.
    Wheel(isize, usize),
    /// Focus left a title of the grid.
    Left(usize),
    /// OK on what has focus.
    Open,
    /// The menu of what has focus: Y on a pad, OK held on a remote.
    Options,
    Moved(Was),
    /// A frame at this scale comes, and the last one showed the nodes with these names.
    Frame(f64, Vec<String>),
}

impl Library {
    fn new(host: &HostRow) -> Library {
        Library {
            host: Box::new(host.clone()),
            filter: None,
            filter_label: None,
            query: None,
            age: AgeLimit::default(),
            drilled: false,
            hidden: None,
            embedded: false,
            zone: None,
            cursor: 0,
            column: None,
            retried: None,
            arrival: Arrival::Waits(None),
            covers: Box::default(),
            list: RefCell::default(),
        }
    }

    /// The list as it is now. It is cut anew only where that comes out as another one: the console
    /// asks several times a frame, of thousands of titles.
    pub(super) fn titles(&self, ctx: &Ctx) -> Rc<Titles> {
        let own = self.hidden.as_ref().map(|h| h.generation);
        let cut = Cut {
            generation: own.unwrap_or_else(|| ctx.library.generation()),
            sort: SortKey::parse(&ctx.settings.library_sort),
            age: self.age.get(),
            sections: crate::library::sections(&ctx.settings.library_sections),
            favorites: crate::library::favorites(ctx.settings, &self.host.fp_hex),
        };
        if let Some(had) = self.list.borrow().as_ref().filter(|t| t.cut == cut) {
            return had.clone();
        }
        let made = Rc::new(self.cut(cut, ctx));
        *self.list.borrow_mut() = Some(made.clone());
        made
    }

    /// The list that was shown last, for who has no console's data at hand.
    fn last(&self) -> Option<Rc<Titles>> {
        self.list.borrow().clone()
    }

    fn cut(&self, cut: Cut, ctx: &Ctx) -> Titles {
        let mut snap = match &self.hidden {
            None => ctx.library.snapshot(),
            Some(h) => LibrarySnapshot {
                phase: h.phase.clone(),
                games: h.games.clone(),
                stale: Stale::No,
                generation: h.generation,
                order: h.generation,
                edits: 0,
                host: String::new(),
            },
        };
        // This device's own host has no desktop to stream.
        if self.host.local && self.hidden.is_none() {
            Arc::make_mut(&mut snap.games).retain(|g| g.id != DESKTOP_ID);
        }
        let games = snap.games;
        // A picked limit that these titles don't offer counts as any rating: its pill can be gone.
        let limits = AgeRating::limits(games.iter().flat_map(|g| g.age_ratings.iter().copied()));
        let age = cut.age.filter(|a| limits.contains(a));
        let finds = self.query.as_deref().map(library_rows::finder);
        let of_age = |g: &LibraryGame| age.is_none_or(|a| a.admits(&g.age_ratings) == Some(true));
        let found = |g: &LibraryGame| finds.as_ref().is_none_or(|f| f(&g.title));
        let kept: Vec<bool> = games.iter().map(|g| of_age(g) && found(g)).collect();
        let mut sorted = crate::collate::filtered(&games[..], cut.sort, self.filter.as_ref());
        sorted.retain(|&i| kept[i]);
        let shows = |s: Section| cut.sections.iter().any(|&(x, on)| x == s && on);
        // The desktop and the launchers stand only in their own rows: a row switched off hides them
        // and does not drop them into the grid. The grid under the hosts follows the Games tab.
        let banded = |g: &LibraryGame| match self.embedded {
            true => g.leads(),
            false => self.sectioned() && (!shows(Section::Games) || g.leads()),
        };
        let view: Vec<usize> = (sorted.iter().copied())
            .filter(|&i| !banded(&games[i]))
            .collect();
        // No collection's shelf has the row, so `sorted` holds every title the age filter keeps.
        let tiles = self.sectioned() && shows(Section::Collections);
        let collections = match tiles {
            true => crate::collections::collections(&games, &sorted),
            false => Vec::new(),
        };
        let that = |has: fn(&LibraryGame) -> bool| -> Vec<usize> {
            (0..games.len())
                .filter(|&i| kept[i] && has(&games[i]))
                .collect()
        };
        let rows = match self.sectioned() {
            true => vec![
                (Section::Running, that(|g| g.resumable)),
                (
                    Section::Recent,
                    library_rows::recent(&games[..], |i| kept[i]),
                ),
                (
                    Section::Favorites,
                    library_rows::favorites(&games[..], cut.sort, &cut.favorites, |i| kept[i]),
                ),
                (Section::Launchers, that(|g| g.launcher)),
            ],
            false => Vec::new(),
        };
        Titles {
            lead: view.iter().take_while(|&&g| games[g].leads()).count(),
            cut: Cut {
                generation: snap.generation,
                ..cut
            },
            phase: snap.phase,
            stale: snap.stale,
            host: snap.host,
            edits: snap.edits,
            order: snap.order,
            limits,
            age,
            nothing: sorted.is_empty(),
            view,
            collections,
            rows,
            games,
            placed: Cell::new(false),
        }
    }

    /// How far the list is. A failed one that is asked for again loads.
    fn phase<'t>(&self, titles: &'t Titles) -> &'t LibraryPhase {
        match self.retried == Some(titles.cut.generation) {
            true => &LibraryPhase::Loading,
            false => &titles.phase,
        }
    }

    /// The arrangement of the field.
    fn arrangement(&self, ctx: &Ctx) -> LibraryView {
        match self.embedded {
            true => LibraryView::Grid,
            false => LibraryView::parse(&ctx.settings.library_view),
        }
    }

    /// The shelf's host with what it has up and the screens it offers now. The rest is as it was when
    /// the shelf opened: a pin that Home dropped does not send this shelf elsewhere.
    fn host_now(&self, hosts: &[HostRow]) -> HostRow {
        let mut host = HostRow::clone(&self.host);
        if let Some(row) = hosts.iter().find(|h| h.key == host.key) {
            host.running.clone_from(&row.running);
            host.screens.clone_from(&row.screens);
        }
        host
    }

    /// The page shows other lines or another list: the cursor stays on its title, and focus on its
    /// row. Where the same node still has focus nothing scrolls.
    fn moved(&mut self, was: Was, ctx: &Ctx, fx: &mut Outbox) {
        let titles = self.titles(ctx);
        if was.titles.cut.generation != titles.cut.generation {
            self.relisted(&was.titles, &titles);
        }
        if was.titles.view != titles.view {
            let last = titles.view.len().saturating_sub(1);
            (self.cursor, self.column) = (self.cursor.min(last), None);
        }
        let now = self.stack(ctx);
        if self.follow_band(&was, &now, fx) {
            return;
        }
        let now = self.stack(ctx);
        let on = now.id(now.zone, self.cursor);
        let stood = was.stops.contains(&line_of(now.zone));
        if was.on.as_ref() != Some(&on) || !stood {
            fx.focus = Some(Focus::On(on));
        }
    }

    /// `now` came in place of `was`. A list from another host, or into an empty screen, is seen from
    /// its start, and its cards arrive. The same host's, cached and then live or refreshed, keeps the
    /// place on its title. A title that was hidden in place leaves the place to the next one.
    fn relisted(&mut self, was: &Titles, now: &Titles) {
        let edited = !was.games.is_empty() && was.edits != now.edits;
        let first = was.games.is_empty() || was.host != now.host;
        let fresh = self.hidden.is_none() && !edited && first;
        if fresh {
            self.cursor = 0;
            self.arrival = Arrival::Waits(None);
            // The first list finds the covers that another screen handed on.
            if !was.games.is_empty() {
                self.covers.clear();
            }
        } else if self.hidden.is_none() {
            let on = was.game(self.cursor).and_then(|g| now.find(&g.id));
            self.cursor = on.unwrap_or(self.cursor);
        }
        // A badge or a download's progress keeps every title where it is.
        if fresh || edited || was.order != now.order {
            self.covers.restamp();
        }
    }

    /// Takes in the covers that are done and asks for those that are wanted, by what the last frame
    /// `showed`. Once one near the cursor is there the cards arrive.
    fn frame(&mut self, k: f64, showed: &[String], ctx: &Ctx) {
        let titles = self.titles(ctx);
        // The cache is sized for the scale its covers are drawn at, and a decode cannot redo that.
        self.covers.art_k = k;
        self.covers.art_budget = ArtBudget::of(ctx.device);
        if !titles.placed.replace(true) {
            self.covers.place(&titles.view, titles.games.len());
        }
        let stack = self.stack(ctx);
        let seen = showed.iter().filter_map(|id| stack.covers(id));
        (self.covers).saw(&titles.games, seen.flatten().copied().collect());
        self.covers.evict_art();
        let fp = &self.host.fp_hex;
        (self.covers).sync(ctx.library, fp, &titles.games, &titles.view);
        self.covers.frame = self.covers.frame.wrapping_add(1);
        let Arrival::Waits(since) = &mut self.arrival else {
            return;
        };
        if stack.phase != LibraryPhase::Ready {
            return;
        }
        let waited = ctx.t - *since.get_or_insert(ctx.t);
        let near = self.cursor.saturating_sub(2)..(self.cursor + 3).min(titles.view.len());
        let mut near = near.filter_map(|i| titles.game(i));
        let some = near.any(|g| self.covers.art.contains_key(&g.id));
        if some || titles.view.is_empty() || waited >= ART_WAIT {
            let spec = match stack.shelf {
                true => entrances::CARDS,
                false => entrances::GRID,
            };
            let entrance = Entrance::new(spec, self.cursor, ctx.t, ctx.ui.reduce_motion);
            self.arrival = Arrival::Began(entrance, self.cursor);
        }
    }

    /// The page stands alone and its cards can't come yet: it says that it loads, and nothing else.
    fn waits(&self, phase: &LibraryPhase) -> bool {
        let art = matches!(self.arrival, Arrival::Waits(_)) && *phase == LibraryPhase::Ready;
        !self.sectioned() && (*phase == LibraryPhase::Loading || art)
    }

    /// The button the state card offers: Pair where the host has to be paired again, Retry after a
    /// failure that can retry, the desktop when the host has no titles and is not this device's own.
    fn state_action(&self, phase: &LibraryPhase) -> Option<StateAction> {
        match phase {
            _ if self.embedded => None,
            LibraryPhase::Error { pair: true, .. } => Some(StateAction::Pair),
            LibraryPhase::Error {
                can_retry: true, ..
            } => Some(StateAction::Retry),
            LibraryPhase::Empty if self.hidden.is_none() && !self.host.local => {
                Some(StateAction::StreamDesktop)
            }
            _ => None,
        }
    }

    /// OK on the state card's button.
    fn state_confirm(&mut self, s: &Stack, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match s.action? {
            StateAction::Retry => {
                let fetch = self.fetch_hidden();
                fx.cmds
                    .push(fetch.unwrap_or_else(|| ConsoleCmd::fetch_library(&self.host)));
                self.retried = Some(s.titles.cut.generation);
            }
            StateAction::Pair => {
                let pair = Pair::new(&self.host_now(ctx.hosts), &ctx.device.name, Offer::Any);
                fx.push(Screen::Pair(Hosted::of(pair)));
            }
            StateAction::StreamDesktop => {
                fx.connect = Some(ConnectIntent::to_host(&self.host_now(ctx.hosts), None));
            }
        }
        Some(MenuPulse::Confirm)
    }

    /// OK on a title of the field. The desktop tile streams the host and launches nothing: a host
    /// asked to launch what it already shows starts a second copy.
    fn title_confirm(&mut self, s: &Stack, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let field = s.stops.contains(&Line::Grid);
        let game = s.titles.game(self.cursor).filter(|_| field)?;
        if self.hidden.is_some() {
            return self.show_again(game, fx);
        }
        let host = self.host_now(ctx.hosts);
        fx.connect = Some(match game.id == DESKTOP_ID {
            true => ConnectIntent::to_host(&host, None),
            false => LibraryScreen::launch_on(&host, game),
        });
        Some(MenuPulse::Confirm)
    }

    /// Asks the host to show `game` to the profile again, once until it answers.
    fn show_again(&mut self, game: &LibraryGame, fx: &mut Outbox) -> Option<MenuPulse> {
        let h = self.hidden.as_mut()?;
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

    /// The command that fills a hidden shelf, or asks again.
    pub(crate) fn fetch_hidden(&self) -> Option<ConsoleCmd> {
        let h = self.hidden.as_ref()?;
        Some(ConsoleCmd::FetchHidden {
            addr: self.host.addr.clone(),
            mgmt: self.host.mgmt_port,
            fp_hex: self.host.fp_hex.clone(),
            profile: h.profile.clone(),
        })
    }

    /// The profile a hidden shelf lists for; `None` on any other.
    pub(crate) fn hidden_profile(&self) -> Option<&str> {
        self.hidden.as_ref().map(|h| h.profile.as_str())
    }

    /// The games of `host` as they stand under the hosts on Home.
    pub(crate) fn embedded(host: &HostRow) -> Library {
        Library {
            embedded: true,
            ..Library::new(host)
        }
    }

    /// Titles to walk: Down from the row has somewhere to land.
    pub(crate) fn has_titles(&self) -> bool {
        let ready = |t: &Titles| *self.phase(t) == LibraryPhase::Ready && !t.view.is_empty();
        self.last().is_some_and(|t| ready(&t))
    }

    /// Titles are on their way, so focus that waits for them can stay.
    pub(crate) fn loads(&self) -> bool {
        (self.last()).is_some_and(|t| *self.phase(&t) == LibraryPhase::Loading)
    }

    /// Focus is above the page: it comes back into the top row, in the column it left.
    pub(crate) fn rise(&mut self, ctx: &Ctx) {
        if let Some((column, _)) = self.column.take() {
            let last = self.titles(ctx).view.len().saturating_sub(1);
            self.cursor = column.min(last);
        }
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

    /// Whether this is `host`'s shelf: same row key, the same pin, if any, the same
    /// remembered profile, whose library the shelf is, and the same answer to whether it is
    /// this device's own host, which decides what a press on a title does.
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

    /// Title `id` as this shelf lists it: the launch hold draws its placeholder from it.
    pub(crate) fn listed(&self, id: &str) -> Option<LibraryGame> {
        self.last()?.games.iter().find(|g| g.id == id).cloned()
    }

    /// The launch hold over this shelf draws `id`'s cover ([`Covers::keep_cover`]).
    pub(crate) fn keep_cover(&mut self, id: &str) {
        if let Some(t) = self.last() {
            self.covers.keep_cover(id, &t.games);
        }
    }

    /// Whether a search or the age filter leaves nothing of `titles`: the shelf says so instead of
    /// standing empty.
    fn finds_nothing(&self, titles: &Titles) -> bool {
        let ready = *self.phase(titles) == LibraryPhase::Ready;
        (self.query.is_some() || titles.age.is_some()) && ready && titles.nothing
    }

    /// What the title band says for the focus: the title and where it comes from, `Store ·
    /// Platform` or `Store · Launcher`, drawn as the data and message read. A coverflow's
    /// covers carry no text, so the band is the one place that names the store there.
    fn title_band(&self, ctx: &Ctx) -> card::TitleBand<'static> {
        let s = self.stack(ctx);
        let game = match s.zone {
            Zone::Grid => s.titles.game(self.cursor),
            _ => s.zone_game(),
        };
        let subtitle = game.filter(|g| g.id != DESKTOP_ID).map(|g| {
            let store = store_label(&g.store);
            match (g.launcher, g.platform.as_deref().map(str::trim)) {
                (true, _) => format!("{store} \u{b7} {}", pf_l10n::client::lib_launcher()),
                (false, Some(p)) if !p.is_empty() => format!("{store} \u{b7} {p}"),
                _ => store.to_string(),
            }
        });
        card::TitleBand {
            title: (self.zone_title(&s, ctx)).or_else(|| game.map(|g| g.title.clone())),
            subtitle,
            note: s.titles.stale.note(),
        }
    }
}

/// How the shell and the other screens make this one and what they ask it. A change here is one that
/// no component sent, and the next input or frame shows it.
impl LibraryScreen {
    pub(crate) fn new(host: &HostRow) -> LibraryScreen {
        Hosted::of(Library::new(host))
    }

    /// What profile `profile`, called `name`, hides on `host`: the field alone, its cards
    /// dimmed, OK showing one again. Lists what [`Self::set_hidden_list`] hands it.
    pub(crate) fn hidden(host: &HostRow, profile: &str, name: &str) -> LibraryScreen {
        Hosted::of(Library {
            drilled: true,
            filter_label: Some(pf_l10n::client::lib_hidden_for(name)),
            hidden: Some(Box::new(Hidden {
                profile: profile.into(),
                name: name.into(),
                asked: Vec::new(),
                phase: LibraryPhase::Loading,
                games: Arc::default(),
                generation: 0,
            })),
            ..Library::new(host)
        })
    }

    /// The host's answer for a hidden shelf.
    pub(crate) fn set_hidden_list(&mut self, answer: HiddenAnswer) {
        let s = self.state_mut();
        let Some(h) = s.hidden.as_mut() else {
            return;
        };
        h.phase = match answer {
            HiddenAnswer::Listed(games) if games.is_empty() => LibraryPhase::Empty,
            HiddenAnswer::Listed(games) => {
                h.games = Arc::new(games);
                LibraryPhase::Ready
            }
            HiddenAnswer::Failed(why) => LibraryPhase::Error {
                title: pf_l10n::client::lib_load_failed().into(),
                body: why,
                can_retry: true,
                pair: false,
            },
        };
        h.generation += 1;
        (s.cursor, s.arrival) = (0, Arrival::Waits(None));
    }

    /// Title `id` is back on its profile's shelf: it leaves this hidden one, and focus takes
    /// the title that slides into its place. The title it was.
    pub(crate) fn drop_hidden(&mut self, id: &str) -> Option<LibraryGame> {
        let h = self.state_mut().hidden.as_mut()?;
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
        if let Some(h) = self.state_mut().hidden.as_mut() {
            h.asked.retain(|a| a != id);
        }
    }

    /// Focus the host pill, as a shelf swapped in from Host and profile does.
    pub(crate) fn focus_pill(&mut self) {
        self.state_mut().zone = Some(Zone::Chip(0));
    }

    /// One collated group. It is set before the first frame, so the whole library never flashes.
    pub(crate) fn set_filter(&mut self, key: GroupKey, label: String) {
        let s = self.state_mut();
        (s.filter, s.filter_label, s.drilled) = (Some(key), Some(label), true);
    }

    /// The titles whose name contains `query`, any case. Set before the first frame, as
    /// [`Self::set_filter`] is.
    pub(crate) fn set_query(&mut self, query: &str) {
        let s = self.state_mut();
        s.query = Some(query.into());
        s.filter_label = Some(pf_l10n::client::lib_query_quoted(query));
        s.drilled = true;
    }

    /// Launch `g` on `host`. The host gives this device its own running launch back, so the
    /// same launch resumes it. OK on a poster and Play in its menu both read this.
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
            pf_l10n::client::lib_desktop_action()
        } else if g.running {
            pf_l10n::client::lib_resume()
        } else if g.launcher {
            pf_l10n::common::common_open()
        } else {
            pf_l10n::common::common_play()
        }
    }
}

impl ScreenState for Library {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::Reached(zone, i) => {
                let s = self.stack(ctx);
                if zone == Zone::Grid && i != self.cursor {
                    (self.cursor, self.column) = (i, None);
                }
                // Until the list is ready focus is only where it arrived.
                let arrives = self.zone.is_none() && s.phase != LibraryPhase::Ready;
                if !(arrives && zone == s.zone) {
                    self.zone = Some(zone);
                }
                Some(MenuPulse::Move)
            }
            Msg::Go(dir, cols) => self.go(dir, cols, ctx, fx),
            Msg::Jump(by, cols) => self.jump(by, cols, ctx, fx),
            Msg::Wheel(by, cols) => self.wheel(by, cols, ctx, fx),
            Msg::Left(cols) => {
                self.column = Some((self.column_of(&self.stack(ctx), cols), cols));
                None
            }
            Msg::Open => self.open(ctx, fx),
            Msg::Options => self.options(ctx, fx),
            Msg::Moved(was) => {
                self.moved(was, ctx, fx);
                None
            }
            Msg::Frame(k, showed) => {
                self.frame(k, &showed, ctx);
                None
            }
        }
    }

    fn title(&self) -> String {
        let mut t = match &self.host.pin {
            Some(p) => format!("{} \u{b7} {}", self.host.name, p.name),
            None => self.host.name.clone(),
        };
        if let Some(label) = &self.filter_label {
            t.push_str(" \u{b7} ");
            t.push_str(label);
        }
        t
    }

    /// What a screen reader speaks: a pill and whether it is applied, the state's button,
    /// or the title the band shows. Nothing while a plain shelf is still loading.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let s = self.stack(ctx);
        match s.zone {
            Zone::Bar(i) => return Some(self.pill_said(i, ctx)),
            Zone::State => return s.action.map(|a| a.label().to_string()),
            _ => {}
        }
        let game = || {
            let game = s.titles.game(self.cursor)?;
            (s.phase == LibraryPhase::Ready).then(|| game.title.clone())
        };
        self.zone_title(&s, ctx).or_else(game)
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        let s = self.stack(ctx);
        if let Some(hints) = self.zone_hints(&s) {
            return hints;
        }
        let back = Hint::new(HintKey::Back, pf_l10n::common::common_back());
        let focused = s.titles.game(self.cursor);
        let Some(game) = focused.filter(|_| s.phase == LibraryPhase::Ready) else {
            return vec![back];
        };
        // Confirm and Secondary both bring a title back, so the legend lists each.
        if let Some(h) = &self.hidden {
            let show = pf_l10n::client::lib_show_for(&h.name);
            let keys = [HintKey::Confirm, HintKey::Secondary];
            let mut hints = keys.map(|key| Hint::new(key, show.clone())).to_vec();
            hints.push(back);
            return hints;
        }
        let ok = LibraryScreen::ok_word(&self.host, game);
        let options = pf_l10n::console::console_lib_options();
        vec![
            Hint::new(HintKey::Confirm, ok),
            Hint::new(HintKey::Secondary, options),
            back,
        ]
    }
}
