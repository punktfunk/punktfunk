//! The lines of the games page, and the way across them.
//!
//! Focus walks lines from top to bottom: the sort and view pills, the host pill and Customize, the
//! enabled sections in `library_sections` order, and the field where Games sits among them. The
//! host pill names the page's host and who plays there, and OK on it opens Host and profile. An
//! empty section hides. Desktops and launchers never sit in the field, their row on or off. A list
//! that failed, is empty or still loads keeps the chips and the Desktops row, with what it offers
//! where the field was. A collection's shelf has only the pills and its field.
//!
//! A [`Stack`] is the lines as they stand now. A step between two of them goes to what the last
//! frame showed nearest across ([`Focus::Nearest`]).

use super::bar::Choice;
use super::{store_sort, store_view, AgeFilter, Customize, Library, LibraryScreen, StateAction};
use super::{Titles, Was};
use crate::glyphs::{Hint, HintKey};
use crate::grid::{grid_col_hint, grid_step, step_cursor, GridDir, GridShape, StepResult, JUMP};
use crate::library::{LibraryGame, LibraryPhase, LibraryView, Section, DESKTOP_ID};
use crate::model::HostRow;
use crate::screens::card_menu::{CardMenu, Cover};
use crate::screens::profiles::{paired_hosts, ProfileBook, ProfilesScreen};
use crate::screens::search::Search;
use crate::screens::{ConnectIntent, Ctx, Focus, Outbox, Screen};
use crate::view::Hosted;
use pf_client_core::library::age_label;
use pf_client_core::menu_nav::{MenuDir, MenuPulse};
use pf_client_core::profiles::{ListedProfile, ProfilePick};
use std::ops::Range;
use std::rc::Rc;

/// The host pill and Customize. The hidden titles' chip follows them where it shows.
const CHIPS: usize = 2;
const HIDDEN_CHIP: usize = CHIPS;

/// Where focus is. In the field the state's own cursor says on which title.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Zone {
    /// The field: the grid or the shelf.
    Grid,
    /// Pill `i` of the sort/view row.
    Bar(usize),
    /// The host pill (0), Customize (1) or the hidden titles ([`HIDDEN_CHIP`]).
    Chip(usize),
    Band {
        band: usize,
        item: usize,
    },
    /// The action a failed or empty list offers.
    State,
}

#[derive(Clone, PartialEq)]
pub(crate) enum Item {
    Desktop(Box<HostRow>),
    /// An index into [`Titles::games`].
    Game(usize),
    /// An index into [`Titles::collections`].
    Collection(usize),
}

#[derive(Clone, PartialEq)]
pub(crate) struct Band {
    pub section: Section,
    pub items: Vec<Item>,
}

/// One row of focus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Line {
    Bar,
    Chips,
    Band(usize),
    Grid,
    State,
}

pub(super) fn line_of(z: Zone) -> Line {
    match z {
        Zone::Bar(_) => Line::Bar,
        Zone::Chip(_) => Line::Chips,
        Zone::Band { band, .. } => Line::Band(band),
        Zone::Grid => Line::Grid,
        Zone::State => Line::State,
    }
}

/// Where focus lands on arrival: the state's action, else the first band above the field,
/// else the field, else the first line there is.
pub(super) fn seat(lines: &[Line]) -> Zone {
    let above = || lines.iter().take_while(|l| **l != Line::Grid);
    let line = (lines.iter().find(|l| **l == Line::State))
        .or_else(|| above().find(|l| matches!(l, Line::Band(_))))
        .or_else(|| lines.iter().find(|l| **l == Line::Grid))
        .or_else(|| lines.first());
    match line {
        Some(Line::Band(band)) => Zone::Band {
            band: *band,
            item: 0,
        },
        Some(Line::Chips) => Zone::Chip(0),
        Some(Line::Bar) => Zone::Bar(0),
        Some(Line::State) => Zone::State,
        _ => Zone::Grid,
    }
}

/// What the node of title `i` of the field is called.
pub(super) fn title_id(i: usize) -> String {
    format!("title {i}")
}

/// The page's lines, top to bottom, and what of the list is on them.
#[derive(Clone, PartialEq)]
pub(crate) struct Stack {
    pub titles: Rc<Titles>,
    pub phase: LibraryPhase,
    /// The field is the coverflow.
    pub shelf: bool,
    pub bands: Rc<Vec<Band>>,
    pub lines: Vec<Line>,
    /// The lines that focus can stand on.
    pub stops: Vec<Line>,
    pub chips: usize,
    pub action: Option<StateAction>,
    pub zone: Zone,
}

impl Stack {
    /// What the node is called that has focus in `zone`; in the field that of title `i`.
    pub(super) fn id(&self, zone: Zone, i: usize) -> String {
        match zone {
            Zone::Grid => title_id(i),
            Zone::Bar(i) => format!("pill {i}"),
            Zone::Chip(i) => format!("chip {i}"),
            Zone::Band { band, item } => format!("{} {item}", self.bands[band].section.id()),
            Zone::State => "state".into(),
        }
    }

    /// The titles whose covers the node called `id` draws.
    pub(super) fn covers(&self, id: &str) -> Option<&[usize]> {
        let (line, at) = id.rsplit_once(' ')?;
        let at: usize = at.parse().ok()?;
        if line == "title" {
            return self.titles.view.get(at).map(std::slice::from_ref);
        }
        let band = self.bands.iter().find(|b| b.section.id() == line)?;
        match band.items.get(at)? {
            Item::Desktop(_) => None,
            Item::Game(g) => Some(std::slice::from_ref(g)),
            Item::Collection(c) => Some(&self.titles.collections[*c].fan),
        }
    }

    /// The same lines, each as long and of the same titles, wherever focus is.
    pub(super) fn stands_as(&self, was: &Stack) -> bool {
        let sizes = |s: &Stack| -> Vec<_> {
            let size = |b: &Band| (b.section, b.items.len());
            s.bands.iter().map(size).collect()
        };
        self.titles == was.titles
            && (&self.lines, &self.stops, self.chips) == (&was.lines, &was.stops, was.chips)
            && sizes(self) == sizes(was)
    }

    /// The item of a band that has focus.
    fn item(&self) -> Option<&Item> {
        match self.zone {
            Zone::Band { band, item } => self.bands.get(band)?.items.get(item),
            _ => None,
        }
    }

    /// The band item's title under focus, for the provenance line.
    pub(super) fn zone_game(&self) -> Option<&LibraryGame> {
        match self.item()? {
            Item::Game(i) => self.titles.games.get(*i),
            Item::Desktop(_) | Item::Collection(_) => None,
        }
    }

    /// How many targets `line` has.
    fn len(&self, line: Line) -> usize {
        match line {
            Line::Bar => Choice::all(&self.titles).len(),
            Line::Chips => self.chips,
            Line::Band(band) => self.bands[band].items.len(),
            Line::Grid => self.titles.view.len(),
            Line::State => 1,
        }
    }

    /// The grid in rows of `cols`. Before a frame says how many, every title is in the first.
    fn shape(&self, cols: usize) -> GridShape {
        let len = self.titles.view.len();
        let cols = if cols == 0 { len } else { cols };
        GridShape::new(len, cols, self.titles.lead)
    }

    /// `self.zone` where there still is one, since bands come and go with the data, or else where
    /// focus lands on arrival.
    fn clamped(&self, zone: Zone) -> Zone {
        let line = line_of(zone);
        if !self.stops.contains(&line) {
            return seat(&self.stops);
        }
        let last = self.len(line) - 1;
        match zone {
            Zone::Chip(i) => Zone::Chip(i.min(last)),
            Zone::Bar(i) => Zone::Bar(i.min(last)),
            Zone::Band { band, item } => Zone::Band {
                band,
                item: item.min(last),
            },
            Zone::Grid | Zone::State => zone,
        }
    }
}

/// The host pill's words, and its face: the remembered profile, `Some(None)` for Ask every time,
/// `None` where who plays is no choice.
type HostPill = (String, Option<Option<ProfilePick>>);

impl Library {
    /// The lines as they stand now.
    pub(super) fn stack(&self, ctx: &Ctx) -> Stack {
        let titles = self.titles(ctx);
        let phase = self.phase(&titles).clone();
        let ready = phase == LibraryPhase::Ready;
        let (bands, before) = self.bands(&titles, ready, ctx);
        let field = ready && !titles.view.is_empty();
        let mut lines = Vec::new();
        // A hidden shelf is the field alone: there is nothing to sort a handful by.
        let bar = !self.embedded && self.hidden.is_none();
        // The pills stay over a shelf that the age filter emptied, to lift it there.
        if (field || titles.age.is_some()) && bar && !self.waits(&phase) {
            lines.push(Line::Bar);
        }
        if self.sectioned() {
            lines.push(Line::Chips);
        }
        lines.extend((0..before).map(Line::Band));
        if field {
            lines.push(Line::Grid);
        }
        if !ready || self.finds_nothing(&titles) {
            lines.push(Line::State);
        }
        lines.extend((before..bands.len()).map(Line::Band));
        let action = self.state_action(&phase);
        let mut stops = lines.clone();
        stops.retain(|l| *l != Line::State || action.is_some());
        let mut stack = Stack {
            shelf: self.arrangement(ctx) == LibraryView::Shelf,
            zone: seat(&stops),
            titles,
            phase,
            bands: Rc::new(bands),
            lines,
            stops,
            chips: CHIPS + usize::from(hides_for(ctx, &self.host).is_some()),
            action,
        };
        if let Some(zone) = self.zone {
            stack.zone = stack.clamped(zone);
        }
        stack
    }

    /// The page lays out as the Games tab: not a collection or a search, not under the hosts.
    pub(super) fn sectioned(&self) -> bool {
        !self.drilled && !self.embedded
    }

    /// `h` is this shelf's host; a pinned card's shelf counts its primary row.
    fn own(&self, h: &HostRow) -> bool {
        h.key == self.host.host_key()
    }

    /// The bands with something in them, in order; `.1` of them sit above the field. Until
    /// the list is ready only Desktops, which needs no list, shows.
    fn bands(&self, titles: &Titles, ready: bool, ctx: &Ctx) -> (Vec<Band>, usize) {
        let mut out = Vec::new();
        let mut before = None;
        if !self.sectioned() {
            return (out, 0);
        }
        let stored = &titles.cut.sections;
        for &(section, on) in std::iter::once(&(Section::Running, true)).chain(stored) {
            if section == Section::Games {
                before = Some(out.len());
                continue;
            }
            if !on || (!ready && section != Section::Desktops) {
                continue;
            }
            let items: Vec<Item> = match section {
                Section::Desktops => self.desks(ctx.hosts),
                Section::Collections => (0..titles.collections.len())
                    .map(Item::Collection)
                    .collect(),
                _ => {
                    let row = titles.rows.iter().find(|r| r.0 == section);
                    let held = row.into_iter().flat_map(|r| &r.1);
                    held.map(|&g| Item::Game(g)).collect()
                }
            };
            if !items.is_empty() {
                out.push(Band { section, items });
            }
        }
        let before = before.unwrap_or(out.len());
        (out, before)
    }

    /// The paired hosts, this page's first.
    fn desks(&self, hosts: &[HostRow]) -> Vec<Item> {
        let mut hosts: Vec<&HostRow> = paired_hosts(hosts).collect();
        hosts.sort_by_key(|h| !self.own(h));
        if !hosts.iter().any(|h| self.own(h)) {
            hosts.insert(0, &self.host);
        }
        let desk = |h: &HostRow| Item::Desktop(Box::new(h.clone()));
        hosts.into_iter().map(desk).collect()
    }

    /// Focus on a band goes with that band where another one came or went before it. Once it is
    /// gone, focus goes to the line in its place: `true`.
    pub(super) fn follow_band(&mut self, was: &Was, now: &Stack, fx: &mut Outbox) -> bool {
        let Some(Zone::Band { band, item }) = self.zone else {
            return false;
        };
        let Some(&section) = was.sections.get(band) else {
            return false;
        };
        if let Some(band) = now.bands.iter().position(|b| b.section == section) {
            self.zone = Some(Zone::Band { band, item });
            return false;
        }
        let at = was.stops.iter().position(|l| *l == Line::Band(band));
        let line = now.stops.get(at.unwrap_or(0)).or(now.stops.last());
        if let Some(&line) = line {
            self.enter(line, true, item, now, 0, fx);
        }
        line.is_some()
    }

    /// The column that a step up or down keeps, in a grid of `cols`.
    pub(super) fn column_of(&self, s: &Stack, cols: usize) -> usize {
        let own = || s.shape(cols).cell_of(self.cursor).1;
        let kept = self.column.filter(|&(_, of)| of == cols);
        kept.map_or_else(own, |c| c.0)
    }

    /// The cursor is in the top row of a grid of `cols` columns, from which Up leaves it.
    pub(crate) fn on_top(&self, cols: usize, ctx: &Ctx) -> bool {
        self.stack(ctx).shape(cols).cell_of(self.cursor).0 == 0
    }

    /// What the node is called that has focus once the page has it.
    pub(crate) fn on(&self, ctx: &Ctx) -> String {
        let s = self.stack(ctx);
        s.id(s.zone, self.cursor)
    }

    /// The D-pad across the lines and in the field, whose grid has `cols` columns.
    pub(super) fn go(
        &mut self,
        dir: MenuDir,
        cols: usize,
        ctx: &Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        let s = self.stack(ctx);
        let down = dir == MenuDir::Down;
        let shape = s.shape(cols);
        let row = shape.cell_of(self.cursor).0;
        let Some(at) = s.stops.iter().position(|l| *l == line_of(s.zone)) else {
            // Nothing to stand on: Up still reaches the tabs.
            let tabs = dir == MenuDir::Up && !self.embedded;
            return tabs.then_some(MenuPulse::Boundary);
        };
        // The shelf is one line. The grid hands a step on from its first and its last row.
        let leaves = match dir {
            MenuDir::Left | MenuDir::Right => false,
            MenuDir::Up => s.shelf || row == 0,
            MenuDir::Down => s.shelf || row + 1 >= shape.rows(),
        };
        if s.zone == Zone::Grid && !leaves {
            return self.step_field(dir, false, cols, &s, fx);
        }
        let next = match down {
            true => s.stops.get(at + 1),
            false => at.checked_sub(1).map(|i| &s.stops[i]),
        };
        let Some(&line) = next else {
            // The grid alone, under the hosts, recoils. Elsewhere the step only brings focus back into
            // view: Up goes on to the tabs.
            fx.focus = Some(match self.embedded {
                true => Focus::Refused(dir),
                false => Focus::On(s.id(s.zone, self.cursor)),
            });
            return Some(MenuPulse::Boundary);
        };
        let from = match s.zone {
            Zone::Chip(i) | Zone::Bar(i) | Zone::Band { item: i, .. } => i,
            Zone::Grid if !s.shelf => self.column_of(&s, cols),
            Zone::Grid | Zone::State => 0,
        };
        self.enter(line, down, from, &s, cols, fx);
        Some(MenuPulse::Move)
    }

    /// Focus goes to `line`, on what was drawn nearest across, or on its `from`th where nothing
    /// there was. It gets to the grid by its first or its last row, and the shelf keeps its place.
    fn enter(
        &mut self,
        line: Line,
        down: bool,
        from: usize,
        s: &Stack,
        cols: usize,
        fx: &mut Outbox,
    ) {
        let zone = |i: usize| match line {
            Line::Bar => Zone::Bar(i),
            Line::Chips => Zone::Chip(i),
            Line::Band(band) => Zone::Band { band, item: i },
            Line::Grid => Zone::Grid,
            Line::State => Zone::State,
        };
        let all: Range<usize> = match line {
            Line::Grid if s.shelf => self.cursor..self.cursor + 1,
            Line::Grid => {
                let shape = s.shape(cols);
                let row = if down { 0 } else { shape.rows() - 1 };
                let start = shape.row_start(row);
                start..start + shape.row_len(row)
            }
            line => 0..s.len(line),
        };
        let to = (all.start + from).min(all.end - 1);
        if line == Line::Grid {
            (self.cursor, self.column) = (to, None);
        }
        self.zone = Some(zone(to));
        fx.focus = Some(Focus::Nearest {
            of: all.map(|i| s.id(zone(i), i)).collect(),
            or: s.id(zone(to), to),
        });
    }

    /// A step in the field, or a jump: some covers along the shelf, or a page of the grid's rows.
    fn step_field(
        &mut self,
        dir: MenuDir,
        jumps: bool,
        cols: usize,
        s: &Stack,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        let (at, shape) = (self.cursor as i32, s.shape(cols));
        let ahead = matches!(dir, MenuDir::Right | MenuDir::Down);
        let way = match (dir, jumps) {
            (MenuDir::Left, _) => GridDir::Left,
            (MenuDir::Right, _) => GridDir::Right,
            (MenuDir::Up, false) => GridDir::Up,
            (MenuDir::Down, false) => GridDir::Down,
            (MenuDir::Up, true) => GridDir::PageBack,
            (MenuDir::Down, true) => GridDir::PageForward,
        };
        let column = self.column_of(s, cols);
        let by = if jumps { JUMP } else { 1 };
        let to = match s.shelf {
            true => step_cursor(at, shape.len, if ahead { by } else { -by }, jumps),
            false => grid_step(at, shape, column, way),
        };
        let StepResult::Moved(to) = to else {
            fx.focus = Some(Focus::Refused(dir));
            return Some(MenuPulse::Boundary);
        };
        self.cursor = to as usize;
        self.column = Some((grid_col_hint(shape, column, way, to), cols));
        fx.focus = Some(Focus::On(title_id(self.cursor)));
        Some(MenuPulse::Move)
    }

    /// A shoulder, back below 0. Off the field it does nothing.
    pub(super) fn jump(
        &mut self,
        by: isize,
        cols: usize,
        ctx: &Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        let s = self.stack(ctx);
        if s.zone != Zone::Grid || !s.stops.contains(&Line::Grid) {
            return None;
        }
        let dir = match (s.shelf, by < 0) {
            (true, true) => MenuDir::Left,
            (true, false) => MenuDir::Right,
            (false, true) => MenuDir::Up,
            (false, false) => MenuDir::Down,
        };
        self.step_field(dir, true, cols, &s, fx)
    }

    /// A wheel's notch, up below 0: one cover on a focused shelf, and elsewhere Up or Down.
    pub(super) fn wheel(
        &mut self,
        by: isize,
        cols: usize,
        ctx: &Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        let s = self.stack(ctx);
        let up = by < 0;
        if s.shelf && s.zone == Zone::Grid {
            let dir = if up { MenuDir::Left } else { MenuDir::Right };
            return self.step_field(dir, false, cols, &s, fx);
        }
        self.go(if up { MenuDir::Up } else { MenuDir::Down }, cols, ctx, fx)
    }

    /// OK on what has focus.
    pub(super) fn open(&mut self, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let s = self.stack(ctx);
        match s.zone {
            Zone::Grid => return self.title_confirm(&s, ctx, fx),
            Zone::State => return self.state_confirm(&s, ctx, fx),
            Zone::Bar(i) => return self.apply_pill(i, ctx, fx),
            Zone::Chip(i) => return self.chip_confirm(i, ctx, fx),
            Zone::Band { .. } => {}
        }
        let host = self.host_now(ctx.hosts);
        fx.connect = Some(match s.item()? {
            Item::Desktop(h) if self.own(h) => ConnectIntent::to_host(&host, None),
            Item::Desktop(h) => ConnectIntent::to_host(h, None),
            Item::Game(i) => LibraryScreen::launch_on(&host, &s.titles.games[*i]),
            Item::Collection(c) => {
                // This list filtered, so nothing is fetched, with the covers already decoded here.
                let c = &s.titles.collections[*c];
                let mut shelf = LibraryScreen::new(&self.host);
                shelf.set_filter(c.key.clone(), c.label.clone());
                shelf.adopt_art(self.covers.art.clone());
                shelf.state_mut().age = self.age.clone();
                fx.push(Screen::Library(shelf));
                return Some(MenuPulse::Confirm);
            }
        });
        Some(MenuPulse::Confirm)
    }

    /// The menu of what has focus. A hidden shelf's Y does what OK does, as the legend says.
    pub(super) fn options(&mut self, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let s = self.stack(ctx);
        let game = match (s.zone, s.item()) {
            (Zone::Grid, _) if !s.stops.contains(&Line::Grid) => return None,
            (Zone::Grid, _) => s.titles.game(self.cursor)?,
            (_, Some(Item::Game(i))) => &s.titles.games[*i],
            (_, Some(Item::Desktop(h))) => {
                fx.options(CardMenu::for_host(h));
                return Some(MenuPulse::Confirm);
            }
            (Zone::Chip(0), _) => {
                fx.options(CardMenu::for_host(self.live_host(ctx.hosts)));
                return Some(MenuPulse::Confirm);
            }
            _ => return Some(MenuPulse::Boundary),
        };
        if self.hidden.is_some() {
            return self.show_again(game, fx);
        }
        let host = self.host_now(ctx.hosts);
        // The desktop tile is the host, so its menu is the host's.
        let cover = self.covers.art.get(&game.id).cloned().map(Cover);
        fx.options(match game.id == DESKTOP_ID {
            true => CardMenu::for_host(&host),
            false => CardMenu::for_game(&host, game, cover),
        });
        Some(MenuPulse::Confirm)
    }

    /// Pill `i`'s sort or arrangement, written to the setting that the page goes by. Search and the
    /// age filter open their own screens, Search with the covers this one already decoded.
    fn apply_pill(&mut self, i: usize, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if self.applied(ctx).contains(&i) {
            return Some(MenuPulse::Boundary);
        }
        let titles = self.titles(ctx);
        match Choice::all(&titles)[i] {
            Choice::Search => {
                let mut search = Search::new(&self.host, &self.covers.art, ctx.device);
                search.age = self.age.clone();
                fx.push(Screen::Search(Hosted::of(search)));
            }
            Choice::Age(_) => {
                let filter = AgeFilter::new(&titles.limits, self.age.clone());
                fx.push(Screen::AgeFilter(Hosted::of(filter)));
            }
            Choice::Sort(s) => store_sort(s, ctx),
            Choice::View(v) => store_view(v, ctx),
        }
        Some(MenuPulse::Confirm)
    }

    /// The sort's pill and the arrangement's, in row order.
    pub(super) fn applied(&self, ctx: &Ctx) -> [usize; 2] {
        let all = Choice::all(&self.titles(ctx));
        let at = |p: Choice| all.iter().position(|&x| x == p).unwrap_or(0);
        let sort = crate::collate::SortKey::parse(&ctx.settings.library_sort);
        [
            at(Choice::Sort(sort)),
            at(Choice::View(self.arrangement(ctx))),
        ]
    }

    /// Pill `i` as a screen reader says it: its group, its label, and whether it is applied.
    pub(super) fn pill_said(&self, i: usize, ctx: &Ctx) -> String {
        let pill = Choice::all(&self.titles(ctx))[i];
        let group = match pill {
            Choice::Sort(_) => pf_l10n::client::lib_sort(),
            Choice::View(_) => pf_l10n::client::lib_view(),
            Choice::Search => return pf_l10n::client::lib_search_titles().into(),
            Choice::Age(limit) => {
                let filter = pf_l10n::client::lib_age_rating();
                return format!("{filter}, {}", age_label(limit));
            }
        };
        let mut said = format!("{group} {}", pill.label());
        if self.applied(ctx).contains(&i) {
            said = format!("{said}, {}", pf_l10n::console::console_lib_selected_a11y());
        }
        said
    }

    /// The host pill opens Host and profile, where the shell swaps this shelf for the host
    /// picked there ([`Outbox::shelf`]); Customize opens its screen, and the hidden chip the
    /// titles this shelf's profile hides, asked of the host as it opens.
    fn chip_confirm(&mut self, i: usize, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match i {
            0 => {
                let host = self.live_host(ctx.hosts);
                let screen = ProfilesScreen::games(host, ctx.hosts, ctx.profiles);
                let screen = screen.opened(host, fx);
                fx.push(screen);
            }
            HIDDEN_CHIP => {
                let row = hides_for(ctx, &self.host)?;
                let hidden = LibraryScreen::hidden(&self.host, &row.id, &row.display_name);
                fx.cmds.extend(hidden.fetch_hidden());
                fx.push(Screen::Library(hidden));
            }
            _ => fx.push(Screen::Customize(Hosted::of(Customize::default()))),
        }
        Some(MenuPulse::Confirm)
    }

    /// The shelf's host as the carousel has it now: a pick made since the shelf opened.
    fn live_host<'a>(&'a self, hosts: &'a [HostRow]) -> &'a HostRow {
        let key = self.host.host_key();
        hosts.iter().find(|h| h.key == key).unwrap_or(&self.host)
    }

    pub(super) fn host_pill(&self, hosts: &[HostRow], book: &ProfileBook) -> HostPill {
        let host = self.live_host(hosts);
        let face = book.choice(host).then(|| host.remembered().cloned());
        let label = match face.as_ref().and_then(Option::as_ref) {
            Some(p) => format!("{} \u{b7} {}", host.name, p.display_name),
            None => host.name.clone(),
        };
        (label, face)
    }

    /// What chip `i` after the host pill says.
    pub(super) fn chip_label(&self, i: usize, ctx: &Ctx) -> Option<String> {
        match i {
            HIDDEN_CHIP => {
                hides_for(ctx, &self.host).map(|p| pf_l10n::client::lib_hidden_for(&p.display_name))
            }
            _ => Some(pf_l10n::client::lib_customize().into()),
        }
    }

    /// What the focused line item is called, for the title band; `None` on the field and
    /// the pills.
    pub(super) fn zone_title(&self, s: &Stack, ctx: &Ctx) -> Option<String> {
        match s.zone {
            Zone::Grid | Zone::Bar(_) | Zone::State => None,
            Zone::Chip(0) => Some(self.host_pill(ctx.hosts, ctx.profiles).0),
            Zone::Chip(i) => self.chip_label(i, ctx),
            Zone::Band { .. } => Some(match s.item()? {
                Item::Desktop(h) => {
                    format!("{} \u{b7} {}", h.name, pf_l10n::client::lib_desktop())
                }
                Item::Game(i) => s.titles.games[*i].title.clone(),
                Item::Collection(c) => s.titles.collections[*c].label.clone(),
            }),
        }
    }

    /// The legend off the field; `None` on it.
    pub(super) fn zone_hints(&self, s: &Stack) -> Option<Vec<Hint>> {
        use pf_l10n::{client as m, common as c};
        let ok = match (s.zone, s.item()) {
            (Zone::Grid, _) => return None,
            (Zone::Bar(_), _) => c::common_select(),
            (Zone::State, _) => s.action?.label(),
            (Zone::Chip(0), _) => c::common_change(),
            (Zone::Chip(HIDDEN_CHIP), _) => c::common_open(),
            (Zone::Chip(_), _) => m::lib_customize(),
            (_, Some(Item::Desktop(_))) => m::lib_desktop_action(),
            (_, Some(Item::Game(i))) => LibraryScreen::ok_word(&self.host, &s.titles.games[*i]),
            (_, _) => c::common_open(),
        };
        let mut hints = vec![Hint::new(HintKey::Confirm, ok)];
        let menu = matches!(s.item(), Some(Item::Desktop(_) | Item::Game(_)));
        if menu || s.zone == Zone::Chip(0) {
            let options = pf_l10n::console::console_lib_options();
            hints.push(Hint::new(HintKey::Secondary, options));
        }
        hints.push(Hint::new(HintKey::Back, c::common_back()));
        Some(hints)
    }
}

/// The row of the profile `host`'s shelf plays as, when the box lets this device hide its
/// titles ([`pf_client_core::hide::offer`]) and the host answers the hide.
pub(crate) fn hides_for<'a>(ctx: &Ctx<'a>, host: &HostRow) -> Option<&'a ListedProfile> {
    let pick = host.remembered().map(|p| p.id.as_str());
    let listed = ctx.profiles.listed(&host.fp_hex);
    pf_client_core::hide::offer(listed, pick).filter(|_| ctx.device.hides)
}

#[cfg(test)]
mod tests {
    use super::super::customize::Msg;
    use super::*;

    /// Sort, view, and Customize rebase before they save: a value another writer stored
    /// after the console's last load survives each of them.
    #[test]
    fn library_writes_keep_another_writers_save() {
        let library = crate::library::LibraryShared::default();
        let store = crate::store::file_store();
        let mut settings = pf_client_core::trust::Settings::default();
        let mut ctx = Ctx {
            store,
            ..Ctx::test(&mut settings, &library)
        };
        let writes: [fn(&mut Ctx); 3] = [
            |c| store_sort(crate::collate::SortKey::Title, c),
            |c| store_view(LibraryView::Shelf, c),
            |c| {
                let mut s = Hosted::of(Customize::default());
                s.tell(Msg::Set(0, false), c, &mut Outbox::default());
            },
        ];
        for (i, write) in writes.into_iter().enumerate() {
            let mut other = store.load();
            other.bitrate_kbps = 7_000 + i as u32;
            store.save(&other);
            write(&mut ctx);
            assert_eq!(store.load().bitrate_kbps, 7_000 + i as u32, "write {i}");
        }
        let saved = store.load();
        assert_eq!(saved.library_sort, "title");
        assert_eq!(saved.library_view, "shelf");
        assert!(saved.library_sections.contains("-desktops"));
    }
}
