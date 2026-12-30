//! What the Games page looks like: the search field, the filters and the options over a grid of covers, a
//! line of large ones or the tiles of the collections, or one sentence in their place.

use super::cut::{Cut, Pill as Shelved};
use super::says::Says;
use super::{Choice, Library, Msg, Page, Pick, Place, Seen, HIDDEN, SEARCH};
use crate::art::Shown;
use crate::collate::SortKey;
use crate::glyphs::HintKey;
use crate::icons::by_name;
use crate::library::LibraryView;
use crate::render::Tree;
use crate::screens::{title_menu, Ctx};
use crate::theme::{size, space, Width};
use crate::view::kit::{
    filters_high, tiles_across, BrowsePage, CollectionTile, Coverflow, End, Grid, Heading, Index,
    Lead, Pill, Query, Row, SaysPage, Sheet, Statement, Trail,
};
use crate::view::{prelude::*, Drawn};
use crate::widgets::framed::Words;
use crate::widgets::sheet::Shape;
use crate::widgets::Size;
use pf_client_core::library::age_label;
use pf_client_core::menu_nav::MenuDir;
use pf_l10n::{client as c, console as m};
use skia_safe::Image;
use std::rc::Rc;

/// The page, by its name in the tree.
const PAGE: &str = "games";

/// [`Page`], as the component has it.
#[derive(Clone, PartialEq)]
pub(crate) enum Shows {
    Says(Says),
    Titles(Rc<Cut>),
}

/// A pill that opens a sheet: what it is set to stands in it.
#[derive(Clone, PartialEq)]
pub(crate) struct Set {
    of: Choice,
    to: Option<String>,
}

/// The rows of a sheet under their heading: what each picks, its words, and whether it is what applies.
#[derive(Clone, PartialEq)]
pub(crate) struct Group {
    of: Choice,
    rows: Vec<(Pick, String, bool)>,
}

/// `on` is what has focus, by its name in the tree, and `at` the place of the title that the line of
/// covers stands at.
#[component]
pub(crate) fn View(
    shows: Shows,
    on: Option<String>,
    at: usize,
    covers: Shown,
    /// The titles stand in one line.
    line: bool,
    /// What the page of the tab has over its titles, and one over that has not.
    find: Option<Query>,
    options: Vec<Set>,
    /// The pill of what is hidden for a profile.
    hides: Option<String>,
    index: Option<Index>,
    /// Back clears the search.
    clears: bool,
    sheet: Option<Vec<Group>>,
    menu: Option<title_menu::ViewProps>,
) -> Element {
    use_messages(Msg::Menu);
    let mut room = use_signal(|| (0.0, 0.0));
    // The line goes by the cover it stands at, which is nowhere near a filter on a narrow page: Down from
    // the row over it goes to that cover, and Up to the filter that applies.
    let narrow = Width::of(room().0) == Width::Narrow;
    let row = |on: &String| on.starts_with('\0') || on == SEARCH && !narrow;
    let (comes, leaves) = match (&shows, &find, &on) {
        (Shows::Titles(cut), Some(q), Some(on)) if line && q.typing.is_none() => (
            row(on) && !cut.titles.is_empty(),
            (narrow && cut.place(on).is_some()).then(|| cut.filter.name()),
        ),
        _ => (false, None),
    };
    rsx! {
        column {
            id: PAGE,
            fill: true,
            grow: true,
            least: 0.0,
            onroom: move |e: Event<(f64, f64)>| {
                if *room.peek() != *e.data() {
                    room.set(*e.data());
                }
            },
            onsecondary: |_| send(Msg::Options),
            ontertiary: |_| send(Msg::Details),
            onview: |_| send(Msg::Search),
            onpage: |e: Event<isize>| send(Msg::Jump(*e.data())),
            onback: move |_| if clears { send(Msg::Clear) },
            onmove: move |e: Event<MenuDir>| match (*e.data(), &leaves) {
                (MenuDir::Down, _) if comes => send(Msg::Down),
                (MenuDir::Up, Some(filter)) => send(Msg::Go(filter.clone())),
                _ => {}
            },
            {match shows {
                Shows::Says(says) => rsx! { NoTitles { says, on } },
                Shows::Titles(cut) => rsx! {
                    Titles { cut, on, at, covers, line, find, options, hides, index, room: room() }
                },
            }}
            if let Some(groups) = sheet {
                Choices { groups, clear: filters_high(room()) }
            }
            if let Some(menu) = menu {
                title_menu::View { ..menu }
            }
        }
    }
}

#[component]
fn NoTitles(says: Says, on: Option<String>) -> Element {
    let acts: Vec<_> = says.acts.iter().map(|a| a.act()).collect();
    let on = acts.iter().position(|a| on.as_deref() == Some(a.id));
    let ids: Rc<[&'static str]> = acts.iter().map(|a| a.id).collect();
    let does = says.acts;
    rsx! {
        SaysPage {
            icon: says.icon,
            quiet: says.icon == "moon",
            sentence: says.sentence,
            line: says.line,
            waits: says.waits,
            acts,
            on,
            onpress: move |i: usize| send(Msg::Do(does[i])),
            onfocus: move |i: usize| send(Msg::Reached(ids[i].to_owned())),
        }
    }
}

#[component]
fn Titles(
    cut: Rc<Cut>,
    on: Option<String>,
    at: usize,
    covers: Shown,
    line: bool,
    find: Option<Query>,
    options: Vec<Set>,
    hides: Option<String>,
    index: Option<Index>,
    room: (f64, f64),
) -> Element {
    let finds = find.is_some();
    let typing = find.as_ref().is_some_and(|f| f.typing.is_some());
    let titled = on.as_ref().is_some_and(|on| cut.place(on).is_some());
    let past = beside(&cut, &options, hides.is_some(), Width::of(room.0)).filter(|_| finds);
    let from = on.clone();
    let onmove = move |e: Event<MenuDir>| {
        let past = past.as_ref().map(|[first, last]| match *e.data() {
            MenuDir::Left => Some(first),
            MenuDir::Right => Some(last),
            MenuDir::Up | MenuDir::Down => None,
        });
        if let Some((_, to)) = past.flatten().filter(|(end, _)| *end == from) {
            send(Msg::Go((*to).to_owned()));
        }
    };
    let filters = finds.then(|| {
        rsx! { Filters { cut: cut.clone(), on: on.clone(), hides } }
    });
    let more = finds.then(|| {
        rsx! {
            Opens { of: Choice::All, label: String::new(), to: None, on: on.clone() }
        }
    });
    let options = finds.then(|| {
        rsx! {
            for set in options {
                Opens { key: "{set.of.name()}", of: set.of, label: set.of.label(), to: set.to, on: on.clone() }
            }
        }
    });
    let lettered = index.is_some();
    let none = cut.titles.is_empty() && cut.decks.is_empty();
    rsx! {
        column { fill: true, grow: true, least: 0.0, onmove,
            BrowsePage {
                search: find,
                filters,
                options,
                more,
                letters: index,
                onsearch: |()| send(Msg::Search),
                onsearchfocus: |()| send(Msg::Reached(SEARCH.into())),
                ontyped: |typed| send(Msg::Typed(typed)),
                onletter: |i| send(Msg::Letter(i)),
                if room.1 <= 0.0 {
                    // Its covers go by its height.
                } else if none {
                    Nothing { cut }
                } else if !cut.decks.is_empty() {
                    Decks { cut, covers, on, width: room.0 }
                } else if line && !typing {
                    Coverflow {
                        titles: cut.titles.clone(), covers, at, on: titled, room: room.1,
                        onpick: |_| send(Msg::Open),
                        onfocus: |i| send(Msg::At(i)),
                        onstep: |by| send(Msg::Step(by)),
                    }
                } else {
                    Grid {
                        titles: cut.titles.clone(),
                        covers,
                        on: titled.then_some(at),
                        letters: lettered,
                        high: room.1,
                        words: if typing { Words::Always } else { Words::Focus },
                        onpick: |_| send(Msg::Open),
                        onfocus: |i| send(Msg::At(i)),
                    }
                }
            }
        }
    }
}

/// The first and the last filter, and what stands beside each of them: the search field and the first
/// option. The filters scroll, and a step past their end goes nowhere by itself. On a narrow page they
/// have a row of their own.
fn beside(
    cut: &Cut,
    options: &[Set],
    hides: bool,
    width: Width,
) -> Option<[(Option<String>, &'static str); 2]> {
    let name = |pill: Option<&Shelved>| pill.map(|p| p.filter.name());
    let last = match hides {
        true => Some(HIDDEN.to_owned()),
        false => name(cut.pills.last()),
    };
    let next = match width {
        Width::Wide => options.first()?.of,
        Width::Medium => Choice::All,
        Width::Narrow => return None,
    };
    Some([(name(cut.pills.first()), SEARCH), (last, next.name())])
}

/// The pills that narrow the page, and the one that leads to what is hidden for a profile.
#[component]
fn Filters(cut: Rc<Cut>, on: Option<String>, hides: Option<String>) -> Element {
    let has = move |name: &str| on.as_deref() == Some(name);
    rsx! {
        for pill in cut.pills.iter().cloned() {
            Pill {
                key: "{pill.filter.name()}",
                id: pill.filter.name(),
                size: Size::Filter,
                label: pill.label,
                trail: Trail::Count(pill.count.to_string()),
                chosen: pill.filter == cut.filter,
                autofocus: has(&pill.filter.name()),
                onpress: { let to = pill.filter.clone(); move |()| send(Msg::Narrow(to.clone())) },
                onfocus: move |()| send(Msg::Reached(pill.filter.name())),
            }
        }
        if let Some(label) = hides {
            Pill {
                key: "{HIDDEN}",
                id: HIDDEN,
                size: Size::Filter,
                label,
                autofocus: has(HIDDEN),
                onpress: |()| send(Msg::Hidden),
                onfocus: |()| send(Msg::Reached(HIDDEN.into())),
            }
        }
    }
}

/// A pill that opens a sheet. The one for all choices is round and says nothing.
#[component]
fn Opens(of: Choice, label: String, to: Option<String>, on: Option<String>) -> Element {
    let icon = by_name("sliders-horizontal").filter(|_| of == Choice::All);
    rsx! {
        Pill {
            id: of.name(),
            size: Size::Filter,
            label,
            lead: icon.map(Lead::Icon),
            trail: to.map(Trail::Count),
            autofocus: on.as_deref() == Some(of.name()),
            onpress: move |()| send(Msg::Sheet(of)),
            onfocus: move |()| send(Msg::Reached(of.name().into())),
        }
    }
}

/// The search or the age limit leaves nothing. The filters over it stay, so there is a way back.
#[component]
fn Nothing(cut: Rc<Cut>) -> Element {
    let query = cut.from.query.trim();
    let line = match (query.is_empty(), cut.age) {
        (false, _) => Some(c::lib_no_match_body(query)),
        (true, Some(age)) => Some(c::lib_age_no_match_body(age.name())),
        (true, None) => None,
    };
    rsx! {
        Statement { sentence: c::lib_no_matches(), line, style: crate::theme::Type::NAME }
    }
}

/// The collections, as many tiles across as the page has room for.
#[component]
fn Decks(cut: Rc<Cut>, covers: Shown, on: Option<String>, width: f64) -> Element {
    let (cols, wide) = tiles_across(width);
    let rows = cut.decks.chunks(cols).map(|row| {
        rsx! {
            row { key: "{row[0].name}", gap: space::GRID_GAP,
                for deck in row {
                    CollectionTile {
                        key: "{deck.name}",
                        id: deck.name.clone(),
                        name: deck.of.label.clone(),
                        line: c::lib_collection_titles(deck.of.count as u64),
                        kind: deck.of.kind(),
                        width: wide,
                        covers: cut.fan(&deck.of, &covers),
                        on: on.as_ref() == Some(&deck.name),
                        onpick: |()| send(Msg::Open),
                        onfocus: {
                            let name = deck.name.clone();
                            move |()| send(Msg::Reached(name.clone()))
                        },
                    }
                }
            }
        }
    });
    rsx! {
        column { fill: true, gap: space::GRID_GAP, {rows} }
    }
}

/// The sheet of a pill: its choices, the one that applies marked and first in focus. The sheet of all of
/// them has each group under its heading.
#[component]
fn Choices(groups: Vec<Group>, clear: f64) -> Element {
    let title = match &groups[..] {
        [one] => one.of.label(),
        _ => Choice::All.label(),
    };
    let several = groups.len() > 1;
    rsx! {
        Sheet {
            title,
            width: size::SHEET_W,
            shape: Shape::Rows,
            clear,
            onclose: |()| send(Msg::Shut),
            scroll { least: 0.0, gap: space::LIST_ROW_GAP,
                for (g, group) in groups.into_iter().enumerate() {
                    if several {
                        Heading { key: "{group.of.name()}", words: group.of.label(), inside: true }
                    }
                    for (i, (pick, label, applies)) in group.rows.into_iter().enumerate() {
                        Row {
                            key: "{group.of.name()} {i}",
                            id: "{group.of.name()} {i}",
                            label,
                            end: if applies { End::Check } else { End::None },
                            chosen: applies,
                            autofocus: g == 0 && applies,
                            onpick: move |()| send(Msg::Pick(pick)),
                        }
                    }
                }
            }
        }
    }
}

impl Library {
    /// The rows of the sheet that is up.
    fn groups(&self, cut: &Cut, ctx: &Ctx) -> Option<Vec<Group>> {
        let sheet = self.sheet?;
        let of = match sheet {
            Choice::All => self.options(cut),
            one => vec![one],
        };
        let sort = Library::sort(ctx);
        let view = Library::arrangement(ctx);
        let rows = |of: Choice| match of {
            Choice::Sort => (SortKey::ALL.into_iter())
                .map(|s| (Pick::Sort(s), s.label().to_owned(), s == sort))
                .collect(),
            Choice::View => [LibraryView::Grid, LibraryView::Shelf]
                .map(|v| (Pick::View(v), v.label().to_owned(), v == view))
                .into(),
            Choice::Age => std::iter::once(None)
                .chain(cut.limits.iter().copied().map(Some))
                .map(|a| (Pick::Age(a), age_label(a), a == cut.age))
                .collect(),
            Choice::All => Vec::new(),
        };
        Some(
            of.into_iter()
                .map(|of| Group { of, rows: rows(of) })
                .collect(),
        )
    }
}

impl Drawn for Library {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let mut props = ViewProps {
            shows: Shows::Titles(self.titles(ctx)),
            on: self.at(ctx),
            at: 0,
            covers: self.covers.shown(),
            line: Library::arrangement(ctx) == LibraryView::Shelf,
            find: None,
            options: Vec::new(),
            hides: None,
            index: None,
            clears: self.rooted() && !self.query.is_empty() && self.typing.is_none(),
            sheet: None,
            menu: self.menu.props(ctx),
        };
        let cut = match self.page(ctx) {
            Page::Says(says) => {
                props.shows = Shows::Says(says);
                return props;
            }
            Page::Titles(cut) => cut,
        };
        props.at = self.stands(&cut);
        if let Place::All = self.place {
            props.find = Some(Query {
                hint: c::lib_search_titles().into(),
                text: self.query.clone(),
                key: (ctx.device.platform.facts().pad_view).then_some(HintKey::View),
                glyphs: ctx.ui.glyphs,
                typing: self.typing,
                found: m::console_lib_search_found(cut.view.len(), cut.total),
            });
            // Any rating is no limit, and the pill says no more than its name.
            let limits = |of| of != Choice::Age || cut.age.is_some();
            let set = |of| Set {
                of,
                to: limits(of).then(|| self.set_to(&cut, of, ctx)),
            };
            props.options = self.options(&cut).into_iter().map(set).collect();
            let hides = super::hides_for(ctx, &self.host);
            props.hides = hides.map(|p| c::lib_hidden_for(&p.display_name));
        }
        let jumps = self.jumped.is_some() && self.jumped == self.on;
        let shown = !cut.letters.is_empty();
        props.index = shown.then(|| Index {
            letters: cut.letters.clone(),
            at: cut.letter(props.at),
            jumps,
            // The row of large covers runs through the margin.
            rail: !props.line,
        });
        props.sheet = self.groups(&cut, ctx);
        props.shows = Shows::Titles(cut);
        props
    }

    fn on_change(&self, was: &ViewProps, now: &ViewProps) -> Option<Msg> {
        let tiles = |p: &ViewProps| p.hides.is_some();
        (was.shows != now.shows || tiles(was) != tiles(now)).then(|| {
            let cut = match &was.shows {
                Shows::Titles(cut) => Some(cut.clone()),
                Shows::Says(_) => None,
            };
            Msg::Changed(cut, was.on.clone())
        })
    }

    fn on_frame(&self, k: f64, tree: &Tree) -> Option<Msg> {
        let shows = tree.shows().map(str::to_owned).collect();
        let spot = self.menu.spot(PAGE, k, tree);
        let screenful = self.screenful(tree);
        Some(Msg::Frame(Seen {
            k,
            shows,
            spot,
            screenful,
        }))
    }
}

impl Library {
    /// How many titles on a screenful leads: the rows that show but one, so that no title is passed
    /// over unseen. The line of covers is one row.
    fn screenful(&self, tree: &Tree) -> usize {
        let Some(cut) = self.last().filter(|cut| cut.letters.is_empty()) else {
            return 1;
        };
        let mut shown: Vec<usize> = tree.shows().filter_map(|name| cut.place(name)).collect();
        shown.sort_unstable();
        // A row ends where the next cover stands no further to the right.
        let left = |i: usize| tree.drawn(&cut.titles[i].id).map(|at| at.left);
        let goes_on = |two: &&[usize]| left(two[0]) < left(two[1]);
        let across = 1 + shown.windows(2).take_while(goes_on).count();
        let rows = shown.len().div_ceil(across);
        across * rows.saturating_sub(1).max(1)
    }

    /// The launch hold over this page draws `id`'s cover ([`Covers::keep_cover`]).
    pub(crate) fn keep_cover(&mut self, id: &str) {
        if let Some(cut) = self.last() {
            self.covers.keep_cover(id, &cut.games);
        }
    }

    /// Warm-up only: every title shows `art`.
    pub(crate) fn warm(&mut self, art: &Image) {
        if let Some(cut) = self.last() {
            let covers = Rc::make_mut(&mut self.covers.art);
            covers.extend(cut.games.iter().map(|g| (g.id.clone(), art.clone())));
        }
    }
}
