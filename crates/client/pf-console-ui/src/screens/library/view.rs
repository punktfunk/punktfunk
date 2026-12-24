//! What the games page looks like: its lines in one page that scrolls, over the band that names the
//! title in focus.
//!
//! [`Geom`] is every size, from the room the page has. The page goes only as far as a step takes and
//! runs on under the bars above and below it. The grid is a window per section, so a long library
//! holds the rows around what shows. The cards arrive outward from the title the page opens on.
//!
//! [`Under`] is the grid alone, in the page that Home scrolls with its hosts.

use super::bar::{Bar, BAR_H};
use super::card::{self, Card, DESK_H, DESK_W};
use super::games::{title_id, Band, Item, Line, Stack, Zone};
use super::shelf::{self, Shelf};
use super::{Arrival, Library, LibraryScreen, Msg, StateAction, Titles, Was};
use crate::anim::{Entrance, EntranceAt, ENTER_RISE, ENTER_SCALE};
use crate::art::Decoded;
use crate::collate::SortKey;
use crate::glyphs::GlyphStyle;
use crate::grid::{GridShape, GRID_GAP, GRID_H, GRID_W};
use crate::library::{LibraryPhase, Section};
use crate::model::HostRow;
use crate::render::{Look, Painted, Painter, Tree};
use crate::screens::Ctx;
use crate::theme::{corner, space, CardState, Fonts, Frame, Tone, Type};
use crate::view::kit::{self, Notice, Pill};
use crate::view::{prelude::*, Drawn};
use crate::widgets::cover::{paint_tile, TILE_CORNER, TILE_H, TILE_W};
use crate::widgets::heading::{self, Kind};
use crate::widgets::{notice, Foot, FOOT_TITLE_H};
use pf_client_core::menu_nav::MenuDir;
use pf_client_core::profiles::ProfilePick;
use skia_safe::{Canvas, Image, Rect};
use std::rc::Rc;

/// The node of the page that scrolls, and that of the room for the title band while that shows.
pub(crate) const PAGE: &str = "page";
const BAND: &str = "title band";

// Design units.
/// Air between grid rows: a card's text and the plate's outset.
const ROW_GAP: f64 = 24.0;
/// A heading over the grid: its line and the air to row 0.
const GRID_HEADING: f64 = 34.0;
/// Row 0's air under the hosts with no heading over it: the plate's outset and a breath.
const EMBED_AIR: f64 = 14.0;
/// How far down in its room the baseline of a heading over the grid stands.
const GRID_BASE: f64 = 0.56;
/// A grid row down counts as this many entrance steps, 120 ms at
/// [`crate::anim::entrances::GRID`], so rows follow one another instead of each rippling at once.
const ROW_STEPS: usize = 3;
/// Air under the sort/view row before the next line.
const BAR_AIR: f64 = 4.0;
/// A band is its heading, its row, then air.
const BAND_HEADING: f64 = 30.0;
const BAND_BASE: f64 = 0.62;
const BAND_AIR: f64 = 24.0;
/// What a band stands above its row where the field shows it whole: its heading and as much air.
pub(super) const BAND_HEAD: f64 = BAND_HEADING + BAND_AIR;
/// How far past the margins a line that scrolls sideways shows its items.
pub(super) const LINE_PAST: f64 = 32.0;
const CHIP_AIR: f64 = 4.0;
const CHIP_H: f64 = 38.0;
const CHIP_GAP: f64 = 10.0;
const DESK_CORNER: f64 = 14.0;
/// The state card's height among the tab's rows.
const STATE_H: f64 = 190.0;
/// Air a scroll keeps round the focused item.
pub(crate) const REVEAL_AIR: f64 = 20.0;
/// The least share of their size the covers under the hosts shrink to.
const EMBED_LEAST: f64 = 0.75;

/// What the sizes of a page depend on beside its room.
#[derive(Clone, Copy, PartialEq, Default)]
pub(crate) struct Form {
    /// Titles in the field, and those that lead it.
    pub(super) len: usize,
    pub(super) lead: usize,
    pub(super) shelf: bool,
    pub(super) embedded: bool,
    pub(super) sectioned: bool,
    /// The hint bar shows at the foot of the screen.
    pub(super) barred: bool,
}

/// The sizes of a page, design units.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Geom {
    pub(super) shape: GridShape,
    /// A poster, and the card under it with its caption.
    pub(super) cover: (f64, f64),
    pub(super) card_h: f64,
    /// From one card to the next.
    pub(super) pitch: f64,
    /// The width a card's caption takes where it is wider than the card, else 0.
    pub(super) caption_w: f64,
    pub(super) heading_h: f64,
    pub(super) shelf: Option<shelf::Shape>,
    pub(super) avail: f64,
    /// Height above the title band's room, and that room.
    pub(super) usable: f64,
    tray: f64,
    /// A whole row of cards stands above the title band.
    pub(super) band_room: bool,
    /// The state card's block: its own height among the tab's rows, else the view.
    state_h: f64,
    /// The air a reveal keeps round the focused item.
    breath: f64,
    /// No room for the band: the focused row has the field to itself.
    pub(super) short: bool,
}

/// How many cards at `fit` of their size stand in a row `avail` wide.
fn columns(avail: f64, fit: f64) -> usize {
    // The last column has no trailing gap. As many as fit: the grid spans any width.
    let all = (avail + GRID_GAP * fit) / ((GRID_W + GRID_GAP) * fit);
    (all.floor() as usize).max(2)
}

/// How far the covers under the hosts shrink, 0–1, where `room` is left for a cover above the hint
/// bar. A cover that fits keeps its size. One a little short shrinks by what it misses, to
/// [`EMBED_LEAST`] at most; short by more, it keeps its size and the row runs on under the bar.
fn embed_fit(room: f64) -> f64 {
    let fit = room / GRID_H;
    match fit >= EMBED_LEAST {
        true => fit.min(1.0),
        false => 1.0,
    }
}

impl Geom {
    /// `avail` lies between the margins, `high` is all of the page's height, or what the hosts over
    /// it leave of that.
    pub(super) fn new((avail, high): (f64, f64), of: Form) -> Geom {
        let full = columns(avail, 1.0);
        // Under the hosts a heading (the launchers' band) takes the whole band too.
        let plain = GridShape::new(of.len, full, of.lead).split == 0;
        let heading_h = match of.embedded && plain {
            true => EMBED_AIR,
            false => GRID_HEADING,
        };
        // Two columns can be wider than a narrow page: the cells shrink, never the headings.
        let fit_w = |cols: usize| avail / (cols as f64 * (GRID_W + GRID_GAP) - GRID_GAP);
        // A row of cards under its heading, with the reveal's air above and below it.
        let row = |head: f64, fit: f64, air: f64| head + GRID_H * fit + card::text_h() + 2.0 * air;
        let whole_row = row(heading_h, fit_w(full).min(1.0), REVEAL_AIR);
        let band_room = whole_row <= high - FOOT_TITLE_H;
        // A shelf keeps the band's room so its covers hold their size as focus moves.
        let kept = !of.embedded && (band_room || of.shelf);
        let tray = if kept { FOOT_TITLE_H } else { 0.0 };
        let usable = (high - tray).max(0.0);
        // With no room for the band the focused row takes the whole field, with only the
        // plate's air round it: the rows beside it lie under the tabs and the hint bar. A
        // shelf's rows keep their cards whole.
        let short = !(of.embedded || band_room);
        let breath = if short { space::ROW_GAP } else { REVEAL_AIR };
        // The tallest row of the field, a band's heading over it on the tab, stands whole;
        // its cards shrink only by what that still misses.
        let head = match of.sectioned {
            true => heading_h.max(BAND_HEAD),
            false => heading_h,
        };
        // Under the hosts the covers clear the hint bar; a remote shows none.
        let fit_h = match (short && !of.shelf, of.embedded && of.barred) {
            (true, _) => ((usable - row(head, 0.0, breath)) / GRID_H).min(1.0),
            (false, true) => embed_fit(usable - head - card::text_h()),
            (false, false) => 1.0,
        };
        // Smaller cards fill the width with more columns. Under the hosts they keep the
        // whole cards' columns and captions, so the shrink cuts no caption.
        let kept = of.embedded && fit_h < 1.0;
        let cols = columns(avail, if kept { 1.0 } else { fit_h });
        let fit = fit_w(cols).min(fit_h).clamp(0.25, 1.0);
        let whole = fit_w(cols).min(1.0);
        let (pitch, caption_w) = match kept {
            true => ((GRID_W + GRID_GAP) * whole, GRID_W * whole),
            false => ((GRID_W + GRID_GAP) * fit, 0.0),
        };
        let headed = of.sectioned || (of.lead > 0 && of.lead < of.len);
        let over = BAR_H + BAR_AIR;
        Geom {
            shape: GridShape::new(of.len, cols, of.lead),
            cover: (GRID_W * fit, GRID_H * fit),
            card_h: GRID_H * fit + card::text_h(),
            pitch,
            caption_w,
            heading_h,
            shelf: (of.shelf).then(|| shelf::Shape::new(usable, avail, over, headed)),
            avail,
            usable,
            tray,
            band_room,
            state_h: if of.sectioned { STATE_H } else { usable },
            breath,
            short,
        }
    }

    /// The width and height of an item of a band. A poster band stands as tall as the grid's card.
    pub(super) fn item(&self, section: Section) -> (f64, f64) {
        match section {
            Section::Desktops => (DESK_W, DESK_H),
            Section::Collections => (TILE_W, TILE_H),
            _ => (self.cover.0, self.card_h),
        }
    }
}

/// Decoded covers by title. They are the same ones as long as none came or went.
#[derive(Clone)]
pub(crate) struct Art(Rc<Decoded>);

impl PartialEq for Art {
    fn eq(&self, other: &Art) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Art {
    pub(super) fn get(&self, id: &str) -> Option<&Image> {
        self.0.get(id)
    }
}

/// One cover. It is another only where the picture is.
struct Pic(Image);

impl PartialEq for Pic {
    fn eq(&self, other: &Pic) -> bool {
        self.0.unique_id() == other.0.unique_id()
    }
}

/// Whether the field's cards show.
#[derive(Clone, Copy, PartialEq)]
enum Shows {
    NotYet,
    Arriving(Entrance),
    There,
}

/// What every card of the page is drawn from.
#[derive(Clone, PartialEq)]
pub(crate) struct Cards {
    pub(super) titles: Rc<Titles>,
    pub(super) art: Art,
    host: Rc<str>,
    /// Titles that are there to bring back and not to play.
    resting: bool,
    shows: Shows,
    /// The title that the cards arrive from.
    pub(super) anchor: usize,
}

impl Shows {
    /// How far a card has arrived at `t`, `steps` from the one they arrive from.
    fn at(self, steps: usize, t: f64) -> EntranceAt {
        match self {
            Shows::NotYet => EntranceAt {
                travel: 0.0,
                fade: 0.0,
            },
            Shows::Arriving(entrance) => entrance.at(steps, t),
            Shows::There => EntranceAt::SETTLED,
        }
    }
}

/// A card's ink: whole, or resting on a hidden shelf.
fn dim(resting: bool, focused: bool) -> f32 {
    match resting {
        false => CardState::Live.share(focused),
        true => CardState::Resting.share(focused),
    }
}

impl Cards {
    /// How far a card has arrived at `t`, `steps` from the one they arrive from.
    pub(super) fn arrived(&self, steps: usize, t: f64) -> EntranceAt {
        self.shows.at(steps, t)
    }

    /// They arrive or will.
    pub(super) fn arrive(&self) -> bool {
        self.shows != Shows::There
    }

    pub(super) fn dim(&self, focused: bool) -> f32 {
        dim(self.resting, focused)
    }
}

/// A chip after the pills: its words, and the face of who plays there where that is a choice.
type Chip = (String, Option<Option<ProfilePick>>);

/// `on` is where focus shows. `waits`: nothing can show yet. `state` is what a list that is not
/// ready says, and whether that is because it loads.
#[component]
pub(crate) fn View(
    stack: Rc<Stack>,
    cards: Cards,
    cursor: usize,
    on: Option<Zone>,
    sectioned: bool,
    barred: bool,
    waits: bool,
    applied: [usize; 2],
    chips: Vec<Chip>,
    state: (String, String, bool),
) -> Element {
    let mut wide = use_signal(|| 0.0);
    let mut high = use_signal(|| 0.0);
    if waits {
        let on = on == Some(Zone::Grid);
        return waiting(cursor, stack.stops.contains(&Line::Grid), on, None);
    }
    let form = Form {
        len: stack.titles.view.len(),
        lead: stack.titles.lead,
        shelf: stack.shelf,
        embedded: false,
        sectioned,
        barred,
    };
    let geom = Geom::new((wide(), high()), form);
    let cols = geom.shape.cols;
    let field = stack.zone == Zone::Grid;
    let page = match geom.short {
        true => Page::Fades(space::CARD_GAP as f32),
        false => Page::Whole,
    };
    // Where no whole row of cards stands above it, the band shows only for a shelf's cover, which has
    // no caption of its own: every other item names itself under its picture.
    let named = geom.band_room || (stack.shelf && field);
    let key = |line: Line| match line {
        Line::Bar => "bar",
        Line::Chips => "chips",
        Line::Band(at) => stack.bands[at].section.id(),
        Line::Grid if stack.shelf => "shelf",
        Line::Grid => "grid",
        Line::State => "state",
    };
    let lines = stack.lines.iter().map(|&line| match line {
        Line::Bar => rsx! {
            column { key: "{key(line)}", whole: 0.0, edge: true, height: BAR_H + BAR_AIR,
                Bar { applied, on: on.and_then(|z| match z { Zone::Bar(i) => Some(i), _ => None }) }
            }
        },
        Line::Chips => rsx! {
            column { key: "{key(line)}", whole: 0.0, edge: true, height: CHIP_AIR + CHIP_H + BAND_AIR,
                column { height: CHIP_AIR }
                Chips { chips: chips.clone(), on }
            }
        },
        Line::Band(at) => rsx! {
            Row {
                key: "{key(line)}",
                bands: stack.bands.clone(),
                at,
                cards: cards.clone(),
                geom,
                on: on.and_then(|z| match z { Zone::Band { band, item } if band == at => Some(item), _ => None }),
            }
        },
        Line::Grid => match geom.shelf {
            Some(shape) => rsx! {
                column { key: "{key(line)}", whole: 0.0, edge: true,
                    Shelf {
                        cards: cards.clone(),
                        shape,
                        avail: geom.avail,
                        cursor,
                        on: on == Some(Zone::Grid),
                        centred: !sectioned,
                    }
                }
            },
            None => rsx! {
                Grid {
                    key: "{key(line)}",
                    cards: cards.clone(),
                    geom,
                    cursor,
                    on: on == Some(Zone::Grid),
                    named: sectioned,
                }
            },
        },
        Line::State => rsx! {
            State {
                key: "{key(line)}",
                state: state.clone(),
                action: stack.action,
                high: geom.state_h,
                on: on == Some(Zone::State),
            }
        },
    });
    rsx! {
        column {
            grow: true,
            onroom: move |e: Event<(f64, f64)>| high.set(e.data().1),
            // Along a line that scrolls sideways the tree steps by itself.
            onmove: move |e: Event<MenuDir>| {
                if field || matches!(*e.data(), MenuDir::Up | MenuDir::Down) {
                    send(Msg::Go(*e.data(), cols));
                }
            },
            onjump: move |e: Event<isize>| send(Msg::Jump(*e.data(), cols)),
            onwheel: move |e: Event<isize>| send(Msg::Wheel(*e.data(), cols)),
            onsecondary: |_| send(Msg::Options),
            scroll {
                id: PAGE,
                grow: true,
                follow: Follow::Shown(geom.breath as f32),
                page,
                {lines}
                // The last row clears the band.
                column {
                    edge: true,
                    height: geom.heading_h,
                    onroom: move |e: Event<(f64, f64)>| wide.set(e.data().0),
                }
            }
            if geom.tray > 0.0 {
                column { id: named.then_some(BAND), height: geom.tray }
            }
        }
    }
}

/// The spinner alone, before any card can show, `high` or as tall as there is room. With a title to
/// play it takes focus for the one the page opens on: OK plays that before its card shows.
fn waiting(cursor: usize, plays: bool, on: bool, high: Option<f64>) -> Element {
    rsx! {
        paint {
            id: title_id(cursor),
            grow: high.is_none(),
            height: high,
            focusable: plays.then_some(0.0),
            bare: true,
            autofocus: on,
            painter: Painted::new(Loading),
            onmove: |e: Event<MenuDir>| send(Msg::Go(*e.data(), 0)),
            onactivate: |_| send(Msg::Open),
        }
    }
}

/// The games under the hosts on Home. `room` is what the hosts leave of the page while that stands
/// at its start: the covers fit in there, and keep that size wherever the page goes. The page is
/// Home's own, so a finger, a wheel and focus go from the hosts to the games in one scroll.
#[component]
pub(crate) fn Under(games: ViewProps, room: f64) -> Element {
    let mut wide = use_signal(|| 0.0);
    let ViewProps {
        stack,
        cards,
        cursor,
        on,
        barred,
        waits,
        state,
        ..
    } = games;
    let (on, field) = (on.is_some(), stack.stops.contains(&Line::Grid));
    if waits {
        return waiting(cursor, field || on, on, Some(room));
    }
    let form = Form {
        len: stack.titles.view.len(),
        lead: stack.titles.lead,
        embedded: true,
        barred,
        ..Form::default()
    };
    let geom = Geom::new((wide(), room), form);
    let cols = geom.shape.cols;
    rsx! {
        column {
            onmove: move |e: Event<MenuDir>| send(Msg::Go(*e.data(), cols)),
            onjump: move |e: Event<isize>| send(Msg::Jump(*e.data(), cols)),
            onwheel: move |e: Event<isize>| send(Msg::Wheel(*e.data(), cols)),
            onsecondary: |_| send(Msg::Options),
            if field {
                Grid { cards, geom, cursor, on, named: false }
            } else if stack.lines.contains(&Line::State) {
                State { state, action: stack.action, high: geom.state_h, on: false }
            }
            // A page with nothing to walk has nothing to scroll.
            column {
                edge: true,
                height: if field { geom.heading_h } else { 0.0 },
                onroom: move |e: Event<(f64, f64)>| wide.set(e.data().0),
            }
        }
    }
}

/// What a list that is not ready says, in the middle of what shows of its block, `high`: a phone's
/// first screenful still says it.
#[component]
fn State(
    state: (String, String, bool),
    action: Option<StateAction>,
    high: f64,
    on: bool,
) -> Element {
    let mut shows = use_signal(|| f64::INFINITY);
    let (title, line, loads) = state;
    rsx! {
        column {
            whole: 0.0,
            edge: true,
            height: high,
            onshows: move |e: Event<f64>| shows.set(*e.data()),
            column { height: shows().min(high),
                Notice {
                    lead: if loads { notice::Lead::Spinner } else { notice::Lead::None },
                    title,
                    line,
                    buttons: action.map(|a| a.label().to_owned()).into_iter().collect::<Vec<_>>(),
                    autofocus: on,
                    id: "state",
                    onpick: |_| send(Msg::Open),
                    onfocus: |_| send(Msg::Reached(Zone::State, 0)),
                }
            }
        }
    }
}

/// The host pill, then what else there is to choose for the page.
#[component]
fn Chips(chips: Vec<Chip>, on: Option<Zone>) -> Element {
    rsx! {
        scroll {
            sideways: true,
            follow: Follow::Current,
            beyond: LINE_PAST,
            height: CHIP_H,
            gap: CHIP_GAP,
            for (i, (label, face)) in chips.into_iter().enumerate() {
                Pill {
                    key: "{i}",
                    id: "chip {i}",
                    label,
                    lead: face.map(kit::Lead::Face),
                    trail: (i == 0).then_some(kit::Trail::Chevron),
                    autofocus: on == Some(Zone::Chip(i)),
                    aims: on == Some(Zone::Chip(i)),
                    onpress: |()| send(Msg::Open),
                    onfocus: move |()| send(Msg::Reached(Zone::Chip(i), 0)),
                }
            }
        }
    }
}

/// A section's row: its heading over items that scroll sideways. `on`: this one has focus.
#[component]
fn Row(bands: Rc<Vec<Band>>, at: usize, cards: Cards, geom: Geom, on: Option<usize>) -> Element {
    let Band { section, items } = &bands[at];
    let size = geom.item(*section);
    let corner = match section {
        Section::Desktops => DESK_CORNER,
        Section::Collections => TILE_CORNER,
        _ => corner::COVER,
    };
    let stat = (*section == Section::Recent).then_some(SortKey::Recent);
    let items = items.iter().enumerate().map(|(i, item)| {
        let painter = match item {
            Item::Desktop(h) => Painted::new(Desk(h.clone())),
            Item::Game(g) => Painted::new(Poster {
                stat,
                ..Poster::of(&cards, *g, &geom)
            }),
            Item::Collection(c) => Painted::new(Deck {
                titles: cards.titles.clone(),
                at: *c,
                art: cards.art.clone(),
            }),
        };
        rsx! {
            Target {
                key: "{i}",
                id: "{section.id()} {i}",
                zone: Zone::Band { band: at, item: i },
                on: on == Some(i),
                size,
                corner,
                painter,
            }
        }
    });
    rsx! {
        column { whole: 0.0, edge: true,
            {heading(Some(section.label()), BAND_HEADING * BAND_BASE, BAND_HEADING)}
            scroll {
                sideways: true,
                follow: Follow::Current,
                beyond: LINE_PAST,
                height: size.1,
                gap: GRID_GAP,
                {items}
            }
            column { height: BAND_AIR }
        }
    }
}

/// The titles as a grid, the ones that lead it in rows of their own. `on`: title `cursor` has focus.
#[component]
fn Grid(
    cards: Cards,
    geom: Geom,
    cursor: usize,
    on: bool,
    /// Among the tab's rows the grid is named like the rest.
    named: bool,
) -> Element {
    let shape = geom.shape;
    let split = (shape.split > 0).then(|| shape.split_row());
    let games = pf_l10n::client::lib_section_games();
    let first = match split {
        Some(_) => Some(pf_l10n::client::lib_section_launchers()),
        None => named.then_some(games),
    };
    let base = geom.heading_h * GRID_BASE;
    let (above, under) = (split.unwrap_or(shape.rows()), split);
    rsx! {
        column {
            edge: true,
            recoil: Recoil::Drawn,
            {heading(first, base, geom.heading_h)}
            Rows { cards: cards.clone(), geom, from: 0, to: above, cursor, on }
            if let Some(split) = under {
                {heading(Some(games), ROW_GAP + base, ROW_GAP + geom.heading_h)}
                Rows { cards, geom, from: split, to: shape.rows(), cursor, on }
            }
            column { height: ROW_GAP }
        }
    }
}

/// The rows `from..to` of the grid, held while they are near what shows.
#[component]
fn Rows(cards: Cards, geom: Geom, from: usize, to: usize, cursor: usize, on: bool) -> Element {
    let mut span = use_signal(Span::default);
    let (shape, count) = (geom.shape, to - from);
    let at = shape.cell_of(cursor).0.saturating_sub(from).min(count);
    let anchor = shape.cell_of(cards.anchor.min(shape.len.saturating_sub(1)));
    let sort = cards.titles.cut.sort;
    let cell = |row: usize, col: usize| {
        let i = shape.row_start(row) + col;
        let poster = Poster {
            stat: Some(sort),
            resting: cards.resting,
            shows: cards.shows,
            steps: ROW_STEPS * anchor.0.abs_diff(row) + anchor.1.abs_diff(col),
            ..Poster::of(&cards, cards.titles.view[i], &geom)
        };
        rsx! {
            Target {
                key: "{col}",
                id: title_id(i),
                zone: Zone::Grid,
                i,
                on: on && i == cursor,
                size: (geom.cover.0, geom.card_h),
                corner: corner::COVER,
                painter: Painted::new(poster),
                leaves: shape.cols,
            }
        }
    };
    rsx! {
        window {
            count,
            extent: geom.card_h,
            gap: ROW_GAP,
            onrange: move |e: Event<Span>| span.set(*e.data()),
            for r in span().with(at, count) {
                row {
                    key: "{r}",
                    at: r,
                    gap: geom.pitch - geom.cover.0,
                    // The first one shows with the heading over it.
                    whole: if from + r == 0 { geom.heading_h } else { 0.0 },
                    {(0..shape.row_len(from + r)).map(|col| cell(from + r, col))}
                }
            }
        }
    }
}

/// What focus can stand on beside a pill. A press on the one with focus is OK, and on another only
/// brings focus there: `on` is that before the press. `leaves` is how many columns the grid has
/// where the page wants to hear that focus left it.
#[component]
pub(super) fn Target(
    id: String,
    zone: Zone,
    /// The title, in the field.
    #[props(default)]
    i: usize,
    on: bool,
    size: (f64, f64),
    corner: f64,
    painter: Painted,
    leaves: Option<usize>,
) -> Element {
    rsx! {
        paint {
            id,
            width: size.0,
            height: size.1,
            focusable: corner,
            autofocus: on,
            aims: true,
            painter,
            onfocus: move |_| send(Msg::Reached(zone, i)),
            onblur: move |_| leaves.into_iter().for_each(|cols| send(Msg::Left(cols))),
            onpress: move |e: Event<()>| {
                if !on {
                    e.prevent_default();
                }
            },
            onactivate: |_| send(Msg::Open),
        }
    }
}

/// The heading of a band or of the grid, its baseline `base` down in a room `high`. Without words it
/// is that room.
fn heading(label: Option<&'static str>, base: f64, high: f64) -> Element {
    match label {
        Some(label) => rsx! {
            paint { height: high, painter: Painted::new(Heading { label, base }) }
        },
        None => rsx! {
            column { height: high }
        },
    }
}

#[derive(PartialEq)]
struct Heading {
    label: &'static str,
    base: f64,
}

impl Painter for Heading {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (x, y) = (f64::from(rect.left), f64::from(rect.top) + self.base * k);
        heading::draw(canvas, ui, fonts, Kind::Band, None, self.label, x, y, k);
    }
}

/// The spinner of a list that loads, or whose cards wait for their covers. It turns under Reduce
/// Motion too: one that stands reads as hung.
#[derive(PartialEq)]
struct Loading;

impl Painter for Loading {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), 0.0)
    }

    fn reads_clock(&self, _: bool) -> bool {
        true
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (cx, cy) = (f64::from(rect.center_x()), f64::from(rect.center_y()));
        let (words, ink) = (pf_l10n::client::lib_loading(), ui.ink(Tone::THIRD));
        let wide = f64::from(rect.width()) * 0.8;
        (fonts.at(Type::BODY, k)).centered(canvas, words, ink, cx, cy + 26.0 * k, wide);
        crate::theme::spinner(canvas, ui, cx, cy - 26.0 * k, 22.0 * k, look.t);
    }
}

/// A title's card. Its title is in full ink while it has focus.
#[derive(PartialEq)]
struct Poster {
    titles: Rc<Titles>,
    game: usize,
    art: Option<Pic>,
    host: Rc<str>,
    /// The poster's height, and the caption's width where that is wider than the poster.
    high: f64,
    caption_w: f64,
    /// The sort whose figure its meta line ends with.
    stat: Option<SortKey>,
    resting: bool,
    shows: Shows,
    /// How many steps after the first card it arrives.
    steps: usize,
}

impl Poster {
    /// Title `game` of `cards`, there already.
    fn of(cards: &Cards, game: usize, geom: &Geom) -> Poster {
        Poster {
            art: (cards.art.get(&cards.titles.games[game].id)).map(|i| Pic(i.clone())),
            titles: cards.titles.clone(),
            game,
            host: cards.host.clone(),
            high: geom.cover.1,
            caption_w: geom.caption_w,
            stat: None,
            resting: false,
            shows: Shows::There,
            steps: 0,
        }
    }

    /// The figure of the sort for the meta line, if the title has one.
    fn figure(&self) -> Option<String> {
        let s = self.titles.games[self.game].stats.as_ref()?;
        match self.stat? {
            SortKey::Recent if s.last_played_unix_ms > 0 => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                let since = now.saturating_sub(s.last_played_unix_ms);
                Some(crate::library::ago(since))
            }
            SortKey::PlayTime if s.play_time_ms >= 60_000 => {
                let min = s.play_time_ms / 60_000;
                Some(match min {
                    0..60 => pf_l10n::client::lib_played_minutes(min),
                    _ => pf_l10n::client::lib_played_hours(min / 60),
                })
            }
            _ => None,
        }
    }
}

impl Painter for Poster {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn reads_clock(&self, _: bool) -> bool {
        self.shows != Shows::There
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let game = &self.titles.games[self.game];
        let ent = self.shows.at(self.steps, look.t);
        let scale = (ENTER_SCALE + (1.0 - ENTER_SCALE) * ent.travel) as f32;
        let rise = ((1.0 - ent.travel) * ENTER_RISE * k) as f32;
        let (cx, cy) = (rect.center_x(), rect.center_y());
        canvas.save();
        canvas.translate((cx, cy + rise));
        canvas.scale((scale, scale));
        canvas.translate((-cx, -cy));
        let figure = self.figure();
        let card = Card {
            game,
            art: self.art.as_ref().map(|p| &p.0),
            title: &game.title,
            meta: &card::meta(game, &self.host, figure.as_deref()),
            focused: look.on,
            caption_w: self.caption_w * k,
        };
        let ink = dim(self.resting, look.on);
        card.paint(
            canvas,
            ui,
            fonts,
            rect,
            self.high * k,
            k,
            ent.fade as f32 * ink,
        );
        canvas.restore();
    }
}

/// A host's desktop.
#[derive(PartialEq)]
struct Desk(Box<HostRow>);

impl Painter for Desk {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        card::desk_tile(canvas, ui, fonts, &self.0, rect, k);
    }
}

/// A collection, with a deck of its covers.
#[derive(PartialEq)]
struct Deck {
    titles: Rc<Titles>,
    at: usize,
    art: Art,
}

impl Painter for Deck {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (t, art) = (&self.titles, &self.art.0);
        paint_tile(
            canvas,
            ui,
            fonts,
            &t.collections[self.at],
            &t.games,
            art,
            rect,
            k,
        );
    }
}

impl Library {
    /// Where `tree` drew title `id` of the field, for a launch hold to grow out of. Empty where it did
    /// not.
    pub(crate) fn tile_rect(&self, id: &str, tree: &Tree) -> Rect {
        let at = self.last().and_then(|t| t.find(id));
        let drawn = at.and_then(|i| tree.drawn(&title_id(i)));
        drawn.unwrap_or_else(Rect::new_empty)
    }

    /// The decoded poster of title `id`, for the launch hold over this page.
    pub(crate) fn poster(&self, id: &str) -> Option<&Image> {
        self.covers.poster(id)
    }

    /// Warm-up only: `art` for the titles, bare leading tiles and every third title, so the
    /// warm-up draws each placeholder beside covers. The entrance runs as on a first visit;
    /// both are programs the GPU would otherwise compile then.
    pub(crate) fn warm(&mut self, art: &Image) {
        let Some(titles) = self.last() else {
            return;
        };
        let covers = Rc::make_mut(&mut self.covers.art);
        for (i, g) in titles.games.iter().enumerate() {
            if !g.leads() && i % 3 != 2 {
                covers.insert(g.id.clone(), art.clone());
            }
        }
    }

    /// What the state card says, and whether the list still loads.
    fn says(&self, stack: &Stack) -> (String, String, bool) {
        let (title, line) = match &stack.phase {
            LibraryPhase::Error { title, body, .. } => (title.clone(), body.clone()),
            LibraryPhase::Empty => match &self.hidden {
                Some(h) => (
                    pf_l10n::client::lib_hidden_for(&h.name),
                    pf_l10n::client::lib_hidden_none(&h.name),
                ),
                None => (
                    pf_l10n::client::lib_empty_title().into(),
                    pf_l10n::client::lib_empty_body().into(),
                ),
            },
            LibraryPhase::Ready if self.finds_nothing(&stack.titles) => (
                pf_l10n::client::lib_no_matches().into(),
                pf_l10n::client::lib_no_match_body(self.query.as_deref().unwrap_or_default()),
            ),
            _ => {
                let loads = pf_l10n::client::lib_loading();
                return (String::new(), loads.into(), true);
            }
        };
        (title, line, false)
    }
}

impl Drawn for Library {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let stack = self.stack(ctx);
        let (shows, anchor) = match self.arrival {
            Arrival::Waits(_) => (Shows::NotYet, 0),
            Arrival::Began(entrance, anchor) if entrance.done(ctx.t) => (Shows::There, anchor),
            Arrival::Began(entrance, anchor) => (Shows::Arriving(entrance), anchor),
        };
        let others = (1..stack.chips).filter_map(|i| Some((self.chip_label(i, ctx)?, None)));
        let chips = std::iter::once(self.host_pill(ctx.hosts, ctx.profiles)).chain(others);
        ViewProps {
            cards: Cards {
                titles: stack.titles.clone(),
                art: Art(self.covers.art.clone()),
                host: self.host.name.as_str().into(),
                resting: self.hidden.is_some(),
                shows,
                anchor,
            },
            cursor: self.cursor,
            on: Some(stack.zone),
            sectioned: self.sectioned(),
            barred: ctx.ui.glyphs != GlyphStyle::Remote,
            waits: self.waits(&stack.phase),
            applied: self.applied(ctx),
            chips: if self.sectioned() {
                chips.collect()
            } else {
                Vec::new()
            },
            state: self.says(&stack),
            stack: Rc::new(stack),
        }
    }

    fn on_change(&self, was: &ViewProps, now: &ViewProps) -> Option<Msg> {
        (!now.stack.stands_as(&was.stack)).then(|| {
            Msg::Moved(Was {
                titles: was.stack.titles.clone(),
                stops: was.stack.stops.clone(),
                sections: was.stack.bands.iter().map(|b| b.section).collect(),
                on: was.on.map(|zone| was.stack.id(zone, was.cursor)),
            })
        })
    }

    fn on_frame(&self, k: f64, tree: &Tree) -> Option<Msg> {
        Some(Msg::Frame(k, tree.shows().map(str::to_owned).collect()))
    }
}

/// Where the last frame had things, and the covers, for the shell and for who opened the page.
impl LibraryScreen {
    /// The title band reaches this far into the shell's tray, over the foot of the lines.
    pub(crate) fn pinned(&self, k: f64) -> (f32, f32) {
        let band = self.peek().room_from(BAND);
        (0.0, band.map_or(0.0, |_| (FOOT_TITLE_H * k) as f32))
    }

    /// The title in focus on the shell's tray. It is drawn after the trays, over the lines.
    pub(crate) fn render_pinned(
        &self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        fonts: &Fonts,
        ctx: &Ctx,
    ) {
        let (_, high) = self.pinned(k);
        if high == 0.0 {
            return;
        }
        let band = self.title_band(ctx);
        Foot {
            title: band.title.as_deref(),
            subtitle: band.subtitle.as_deref(),
            note: band.note,
            deep: false,
            ..Default::default()
        }
        .paint(
            canvas,
            ctx.ui,
            fonts,
            Rect::from_ltrb(rect.left, rect.bottom - high, rect.right, rect.bottom),
            (0.0, 0.0),
            k,
        );
    }

    /// Takes the decoded covers of the screen that opened this one.
    pub(crate) fn adopt_art(&mut self, art: impl Into<Rc<Decoded>>) {
        self.state_mut().covers.art = art.into();
    }
}
