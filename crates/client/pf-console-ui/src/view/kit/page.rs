//! The shapes of a page. A screen picks one and hands it its parts. The shape sets where each part
//! stands and what goes, or goes elsewhere, on a smaller screen.
//!
//! - [`Root`]: the bar, a page, the legend.
//! - [`BrowsePage`]: covers under a row of filters, or beside the keys while the search field is open.
//! - [`SectionsPage`], [`ListPage`]: rows, with or without the sections at their left.
//! - [`ColumnsPage`]: things of one kind, side by side.
//! - [`PicturePage`]: a title, with its picture as the room.
//! - [`TypingPage`]: rows, and the field that is typed into with its keys.
//! - [`StatementPage`]: one sentence. What stands over a page is a [`Sheet`](super::Sheet).
//!
//! A page fills the room between the bar and the legend, as wide as the screen, and keeps the margin at
//! its sides itself: [`EDGE_INSET`], or [`EDGE_INSET_NARROW`] on a narrow screen. It goes by its own
//! room, so it draws nothing until the first layout has told it that.

use super::rows::{fitted, TEXT_EDGE};
use super::statement::Words;
use super::{
    Cover, Explainer, ExplainerProps, Field, Heading, Keyboard, Letters, Room, Search, Sections,
    Title, Typed, Typing, HANG,
};
use crate::anim::springs;
use crate::art::pictures::Behind;
use crate::art::Pic;
use crate::glyphs::{GlyphStyle, HintKey};
use crate::render::{Look, Page, Painted, Painter};
use crate::theme::{
    art_sampling, fill, is_short, pitch, shaded, size, space, surface, Fonts, Frame, Tone, Type,
    Width, EDGE_INSET, EDGE_INSET_NARROW, W,
};
use crate::view::prelude::*;
#[cfg(test)]
use crate::widgets::framed::LOGOS;
use crate::widgets::framed::{Front, Words as Under, TALL};
use crate::widgets::{NAMES_W, TRAY_LEAD, TRAY_SIDE};
use pf_client_core::library::ArtKind;
use pf_client_core::menu_nav::MenuDir;
use skia_safe::{Canvas, Rect};
use std::rc::Rc;

/// The room that a shape has, design units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Area {
    pub(super) w: f64,
    pub(super) h: f64,
}

impl Area {
    pub(super) fn known(self) -> bool {
        self.w > 0.0
    }

    pub(super) fn width(self) -> Width {
        Width::of(self.w)
    }

    /// Whether the screen of this page is short. The page is lower than that by the two bands.
    fn short(self) -> bool {
        is_short(self.h + size::BAR_BAND + size::LEGEND_BAND)
    }

    /// The margin at its sides.
    pub(super) fn edge(self) -> f64 {
        page_edge(self.w)
    }
}

/// The margin at each side of a page that is `w` wide, design units.
pub(crate) fn page_edge(w: f64) -> f64 {
    match Width::of(w) {
        Width::Narrow => EDGE_INSET_NARROW,
        Width::Wide | Width::Medium => EDGE_INSET,
    }
}

/// Keeps the room that a node was given.
pub(super) fn take(area: &mut Signal<Area>, room: &Event<(f64, f64)>) {
    let (w, h) = *room.data();
    if *area.peek() != (Area { w, h }) {
        area.set(Area { w, h });
    }
}

/// How far what has focus stays from the ends of its page's scroll, design units: clear of the trays,
/// which start so much before those.
const AIR: f32 = TRAY_LEAD as f32;
const KEEPS: Follow = Follow::Shown(AIR);
const LEADING: Follow = Follow::Shown(LEADS as f32);
const UNDER: Option<f64> = Some(TRAY_LEAD);

/// The screen: a page between the bar and the legend. Both stand over the page, whose lists run on under
/// them.
#[component]
pub(crate) fn Root(bar: Element, legend: Element, children: Element) -> Element {
    let top = Pin {
        x: Align::Fill,
        y: Align::Start,
        air: 0.0,
    };
    rsx! {
        column { fill: true, grow: true, least: 0.0,
            column { height: size::BAR_BAND }
            column { fill: true, grow: true, least: 0.0, {children} }
            column { fill: true, over: true, {legend} }
            column { pin: top, over: true, {bar} }
        }
    }
}

/// Between the filters and the covers, and the same on a narrow screen.
const FILTERS_FOOT: [f64; 2] = [32.0, 18.0];
/// Between two filters.
const FILTER_GAP: f64 = 8.0;
/// A row of filters that goes on past its end fades there, and none of it gives way.
const FADES: Tight = Tight {
    least: 1.0,
    hang: 0.0,
};
/// On a narrow screen, between the row of the search field and that of the filters.
const SEARCH_FOOT: f64 = 10.0;
/// Between two shelves, from the room for the words under the one to the heading of the next.
const SHELVES: f64 = 14.0;
/// The search field while it is open, and from it to how much it found.
const FIND_W: f64 = 298.0;
const FOUND_GAP: f64 = 14.0;
/// The keys beside what they find, the most of the page's width that they take, and the space between.
const FIND_KEYS_W: f64 = 542.0;
const FIND_KEYS_SHARE: f64 = 0.5;
const FIND_KEYS_GAP: f64 = 40.0;
/// Longer than any page is high: a scroll that keeps so much air under what has focus takes the top
/// of that to its own top.
const LEADS: f64 = 4000.0;

/// One of the rows of a page that `leads`: while focus is in it, it stands at the top of the page, with
/// its heading right under the tray.
#[component]
pub(crate) fn Leading(children: Element) -> Element {
    rsx! {
        column { fill: true, whole: TRAY_LEAD - LEADS, {children} }
    }
}

/// What a page of titles is searched for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Query {
    /// What stands in the field while nothing is.
    pub(crate) hint: String,
    pub(crate) text: String,
    /// The key that opens it, and how the device in hand calls its keys ([`Frame::glyphs`]).
    pub(crate) key: Option<HintKey>,
    pub(crate) glyphs: GlyphStyle,
    /// Set while it is open.
    pub(crate) typing: Option<Typing>,
    /// How much it finds, beside the open field.
    pub(crate) found: String,
}

/// How far down a [`BrowsePage`] `width` wide and `height` high has its filters over what it shows. A
/// sheet over it keeps [clear](super::SheetProps::clear) of them.
pub(crate) fn filters_high((w, h): (f64, f64)) -> f64 {
    let area = Area { w, h };
    match area.width() {
        _ if area.short() => 0.0,
        Width::Narrow => 2.0 * size::PILL_H + SEARCH_FOOT + FILTER_GAP,
        Width::Wide | Width::Medium => size::PILL_H + FILTER_GAP,
    }
}

/// The letters that lead through a page of titles, as [`Letters`] takes them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Index {
    pub(crate) letters: Rc<[String]>,
    pub(crate) at: Option<usize>,
    pub(crate) jumps: bool,
    /// All of them stand in the margin.
    pub(crate) rail: bool,
}

/// Titles to look through: [`Shelf`](super::Shelf) after shelf or a [`Grid`](super::Grid), as its
/// children, under the row that says which of them show.
///
/// The filters scroll where they have no room. On a screen that is not wide `more` stands in the place of
/// the `options`, and on a narrow one the filters have a row of their own under the search field. On a
/// short screen the row goes up with the covers. Focus finds the search field as `search`.
///
/// While that is open ([`Query::typing`]) it is longer and says how much it finds, and the filters, the
/// options and the letters are gone. The keys stand beside the children, and on a screen that is not
/// wide under them.
#[component]
pub(crate) fn BrowsePage(
    search: Option<Query>,
    /// Pills that narrow the choice, one after the other.
    filters: Option<Element>,
    /// Pills that say how the titles stand, at the right.
    options: Option<Element>,
    /// The one button that opens the `options` as a sheet, where the screen is not wide.
    more: Option<Element>,
    /// Down the right side.
    letters: Option<Index>,
    /// OK on the search field, open or not.
    onsearch: Option<EventHandler<()>>,
    /// Focus is on it.
    onsearchfocus: Option<EventHandler<()>>,
    /// What is typed into it.
    ontyped: Option<EventHandler<Typed>>,
    /// A press on a letter.
    onletter: Option<EventHandler<usize>>,
    /// Each child is a [`Leading`] row.
    #[props(default)]
    leads: bool,
    children: Element,
) -> Element {
    let mut area = use_signal(Area::default);
    let (edge, narrow) = (area().edge(), area().width() == Width::Narrow);
    let filters = filters.map(|filters| {
        rsx! {
            scroll {
                sideways: true,
                grow: true,
                least: 0.0,
                height: size::PILL_H,
                gap: FILTER_GAP,
                follow: Follow::Current,
                beyond: narrow.then_some(edge),
                tight: (!narrow).then_some(FADES),
                {filters}
            }
        }
    });
    let some = search.is_some() || filters.is_some() || options.is_some();
    let typing = search.as_ref().and_then(|q| q.typing);
    let press = move |()| onsearch.iter().for_each(|f| f.call(()));
    let onfocus = move |()| onsearchfocus.iter().for_each(|f| f.call(()));
    let ontyped = move |typed| {
        if let Some(f) = ontyped {
            f.call(typed);
        }
    };
    let field = |width: f64| {
        let Query {
            hint,
            text,
            key,
            glyphs,
            ..
        } = search.clone()?;
        Some(rsx! {
            Search {
                id: "search", hint, text, key_hint: key, glyphs, width, onpress: press, onfocus,
            }
        })
    };
    let open = search.clone().filter(|q| q.typing.is_some());
    let open = open.map(|Query { hint, text, typing, found, .. }| {
        rsx! {
            row { fill: true, gap: FOUND_GAP, line: true, center: true,
                column { width: FIND_W, least: 0.0,
                    Field {
                        id: "search", label: hint.clone(), hint, text, finds: true, typing, ontyped,
                        onpick: press, onfocus,
                    }
                }
                text { style: Type::BODY, tone: Tone::SECOND, "{found}" }
            }
        }
    });
    let head = match narrow {
        _ if open.is_some() => rsx! { {open} },
        true => rsx! {
            if search.is_some() || more.is_some() {
                row { fill: true, gap: FILTER_GAP,
                    {field(area().w - 2.0 * edge - FILTER_GAP - size::PILL_H)}
                    {more}
                }
                column { height: SEARCH_FOOT }
            }
            if let Some(filters) = filters {
                row { fill: true, {filters} }
            }
        },
        false => rsx! {
            row { fill: true, gap: FILTER_GAP,
                {field(size::SEARCH_W)}
                {filters.unwrap_or_else(|| rsx! { column { grow: true } })}
                {if area().width() == Width::Wide { options } else { more.or(options) }}
            }
        },
    };
    let head = some.then(|| {
        rsx! {
            column { fill: true, over: !area().short(),
                row { fill: true,
                    column { width: edge }
                    column { grow: true, least: 0.0, {head} }
                    column { width: edge }
                }
                column { height: FILTERS_FOOT[usize::from(narrow)] }
            }
        }
    });
    let (fixed, along) = match area().short() {
        true => (None, head),
        false => (head, None),
    };
    let letters = letters.filter(|_| typing.is_none());
    let drawn = typing.filter(Typing::drawn);
    let beside = area().width() == Width::Wide || area().short();
    let keys_w = match beside && drawn.is_some() {
        true => FIND_KEYS_W.min(area().w * FIND_KEYS_SHARE),
        false => 0.0,
    };
    let aside = if keys_w > 0.0 {
        keys_w + FIND_KEYS_GAP
    } else {
        0.0
    };
    let corner = Pin {
        x: Align::End,
        y: Align::Fill,
        air: 0.0,
    };
    rsx! {
        column { fill: true, grow: true, least: 0.0, onroom: move |e| take(&mut area, &e),
            if area().known() {
                {fixed}
                column { fill: true, grow: true, least: 0.0,
                    scroll { grow: true, follow: if leads { LEADING } else { KEEPS }, under: UNDER,
                        {along}
                        row { fill: true,
                            column { width: edge }
                            column { grow: true, least: 0.0, gap: SHELVES, {children} }
                            column { width: edge + aside }
                        }
                    }
                    if keys_w > 0.0 {
                        column { pin: corner, width: keys_w + edge,
                            row { grow: true, least: 0.0,
                                column { width: keys_w,
                                    Keyboard { rows: Vec::new(), typing, card: true, ontyped }
                                }
                                column { width: edge }
                            }
                        }
                    }
                    if let Some(Index { letters, at, jumps, rail }) = letters {
                        Letters {
                            letters, at, jumps, narrow, rail,
                            onpick: move |i| onletter.iter().for_each(|f| f.call(i)),
                        }
                    }
                }
                if drawn.is_some() && !beside {
                    row { fill: true,
                        column { width: edge }
                        column { grow: true, least: 0.0,
                            Keyboard { rows: Vec::new(), typing, card: true, ontyped }
                        }
                        column { width: edge }
                    }
                }
            }
        }
    }
}

/// The widest a card of rows is.
const ROWS_W: f64 = 640.0;
/// The widest an explainer is, how far its first line stands under the top of the rows, and the space
/// before it.
const EXPLAINS_W: f64 = 386.0;
const BESIDE_DOWN: f64 = 14.0;
const EXPLAINS_GAP: f64 = 60.0;
/// The same of what else a list has beside it.
const ASIDE_W: f64 = 602.0;
const ASIDE_GAP: f64 = 100.0;
/// The list of sections, and from it to the rows: wide, and on a medium screen.
const SECTIONS_W: [f64; 2] = [220.0, 190.0];
const SECTIONS_GAP: [f64; 2] = [50.0, 24.0];
const SECTIONS_DOWN: f64 = 2.0;
/// Where the sections stand: at the top left of the page.
const BESIDE: Pin = Pin {
    x: Align::Start,
    y: Align::Start,
    air: 0.0,
};
/// Between the strip of the sections and the rows on a narrow screen.
const STRIP_FOOT: f64 = 12.0;

/// The sections of one thing at the left, the rows of the current one, and what the row in focus does.
///
/// The children are a [`Card`](super::Card) of rows, or a `column` of a heading and its card for each
/// group. Without an explainer they are no wider than next to one, unless the section is `whole`. A
/// medium screen has the explainer's words over the legend, which glide to their place as another row
/// has more of them, and a narrow one has the sections in a strip over the rows too.
#[component]
pub(crate) fn SectionsPage(
    /// What [`Sections`] takes, from here to `onfocus`.
    id: Option<String>,
    labels: Vec<String>,
    at: usize,
    ontab: EventHandler<usize>,
    onpick: EventHandler<()>,
    onfocus: Option<EventHandler<()>>,
    /// What the row in focus does.
    explains: Option<ExplainerProps>,
    /// This section holds pictures or facts, which take all the width there is.
    #[props(default)]
    whole: bool,
    /// The keys that type into one of the rows, at the page's foot ([`AtFoot`]).
    keys: Option<Element>,
    children: Element,
) -> Element {
    let mut area = use_signal(Area::default);
    let step = match area().width() {
        Width::Wide => Some(0),
        Width::Medium => Some(1),
        Width::Narrow => None,
    };
    let across = step.is_none();
    let sections = rsx! { Sections { id, labels, at, across, ontab, onpick, onfocus } };
    let lead = match step {
        Some(step) => EDGE_INSET - HANG + SECTIONS_W[step] + SECTIONS_GAP[step],
        None => EDGE_INSET_NARROW,
    };
    let beside = explains.is_some().then_some((EXPLAINS_GAP, EXPLAINS_W));
    let columns = Columns::of(area(), lead, whole, beside);
    let foot = over_legend(explains.clone(), area());
    rsx! {
        column { fill: true, grow: true, least: 0.0, onroom: move |e| take(&mut area, &e),
            if !area().known() {
            } else if let Some(step) = step {
                // They stand still while the rows go up beside them, so they stand on the title's tray.
                // On a short screen the explainer's words take the foot from the last of them.
                column { pin: BESIDE, over: step == 0 || !area().short(), ground: true,
                    width: EDGE_INSET - HANG + SECTIONS_W[step],
                    column { height: SECTIONS_DOWN }
                    row { fill: true,
                        column { width: EDGE_INSET - HANG }
                        column { width: SECTIONS_W[step], {sections} }
                    }
                }
                // The rows' scroll starts at the page's side, under the sections: what cuts its rows
                // would cut the focus plate on its way from a section to a row.
                Rows { columns, explains, {children} }
            } else {
                column { fill: true, over: true, {sections} }
                column { height: STRIP_FOOT }
                Rows { columns, {children} }
            }
            {foot}
            if let Some(keys) = keys.filter(|_| area().known()) {
                AtFoot { off: columns.off(area().w), {keys} }
            }
        }
    }
}

/// Rows under a title line, and beside them what the one in focus does, or anything else the page
/// shows of it.
///
/// Its children are those of a [`SectionsPage`]. Where the screen is not wide the explainer's words stand
/// over the legend as they do there, and an `aside` is left out.
#[component]
pub(crate) fn ListPage(
    explains: Option<ExplainerProps>,
    /// What stands there in place of an explainer.
    aside: Option<Element>,
    /// What a [`SectionsPage`] takes.
    keys: Option<Element>,
    children: Element,
) -> Element {
    let mut area = use_signal(Area::default);
    let beside = match (&explains, &aside) {
        (Some(_), _) => Some((EXPLAINS_GAP, EXPLAINS_W)),
        (None, Some(_)) => Some((ASIDE_GAP, ASIDE_W)),
        (None, None) => None,
    };
    let columns = Columns::of(area(), area().edge(), false, beside);
    let foot = over_legend(explains.clone(), area());
    rsx! {
        column { fill: true, grow: true, least: 0.0, onroom: move |e| take(&mut area, &e),
            if area().known() {
                Rows { columns, explains, aside, {children} }
                {foot}
                if let Some(keys) = keys {
                    AtFoot { off: columns.off(area().w), {keys} }
                }
            }
        }
    }
}

/// The columns of a page of rows, design units: from its left to the rows, how wide those are, the space
/// after them, and how wide what stands beside them is.
#[derive(Clone, Copy, PartialEq)]
struct Columns {
    lead: f64,
    rows: f64,
    trail: f64,
    side: Option<f64>,
}

impl Columns {
    /// Those in `area`, with something `beside` the rows on a wide screen: the space before it and its
    /// widest. Without that the rows are no wider than next to it, unless they are to have the `whole`
    /// room.
    fn of(area: Area, lead: f64, whole: bool, beside: Option<(f64, f64)>) -> Columns {
        let (edge, wide) = (area.edge(), area.width() == Width::Wide);
        let free = area.w - lead - edge;
        // The two share what is there as they do at their widest.
        let (rows, trail, side) = match beside.filter(|_| wide) {
            Some((gap, most)) => {
                let by = ((free - gap) / (ROWS_W + most)).min(1.0);
                (ROWS_W * by, gap, Some(most * by))
            }
            None if wide && !whole => (free.min(ROWS_W), edge, None),
            None => (free, edge, None),
        };
        Columns {
            lead,
            rows,
            trail,
            side,
        }
    }

    /// How far right of the middle of a page `room` wide that of its rows is, as far as the widest tray
    /// of keys can go there and stay on the screen.
    fn off(self, room: f64) -> f64 {
        let most = ((room - NAMES_W) / 2.0 - TRAY_SIDE).max(0.0);
        (self.lead + (self.rows - room) / 2.0).clamp(-most, most)
    }
}

/// A scroll with rows, and what stands beside them.
/// The scroll reaches over the space at both sides, so that it does not cut the focus plate there.
#[component]
fn Rows(
    columns: Columns,
    explains: Option<ExplainerProps>,
    aside: Option<Element>,
    children: Element,
) -> Element {
    let Columns {
        lead,
        rows,
        trail,
        side,
    } = columns;
    rsx! {
        row { fill: true, grow: true, least: 0.0,
                scroll { width: lead + rows + trail, follow: KEEPS, under: UNDER,
                    row { fill: true,
                        column { width: lead }
                        column { width: rows, gap: space::CARD_GAP, moves_children: true, {children} }
                    }
                }
                if let Some(side) = side {
                    // On the title's tray, under which the rows go up.
                    column { width: side, over: true,
                        column { height: BESIDE_DOWN }
                        if let Some(explains) = explains {
                            Explainer { ..ExplainerProps { foot: false, ..explains } }
                        } else {
                            {aside}
                        }
                    }
                }
        }
    }
}

/// Under the explainer's words on a short screen, whose scale rounds the last line's end down into the
/// legend's band.
const EXPLAINS_FOOT: f64 = 4.0;

/// The explainer's words between the rows and the legend, on a screen that is too narrow for more. They
/// glide by themselves: a page that moved its children would also slide the mark of the section on show
/// from one section to the next.
fn over_legend(explains: Option<ExplainerProps>, area: Area) -> Option<Element> {
    let explains = explains.filter(|_| area.width() != Width::Wide)?;
    Some(rsx! {
        column { fill: true, over: true, glides: true,
            column { height: space::CONTROL_GAP }
            row { fill: true,
                column { width: area.edge() }
                column { grow: true, least: 0.0,
                    Explainer { ..ExplainerProps { foot: true, ..explains } }
                }
                column { width: area.edge() }
            }
            if area.short() {
                column { height: EXPLAINS_FOOT }
            }
        }
    })
}

/// Between two columns: wide, and on a narrow screen.
const COLUMN_GAP: [f64; 2] = [16.0, 12.0];
/// The height a column keeps on a short screen: the one it has on a screen of 800.
const COLUMN_H: f64 = 604.0;
/// What a heading over some of the columns takes from the height of all of them, its air included.
const COLUMN_HEAD: f64 = 56.0;

/// The least width of a column on a page that has all of them on the screen that way.
const COLUMN_LEAST: f64 = 280.0;

/// How wide each of `n` columns is that share `room`, `gap` apart.
fn column_width(room: f64, n: usize, gap: f64) -> f64 {
    let n = n.max(1) as f64;
    let share = (room - gap * (n - 1.0)) / n;
    match share >= COLUMN_LEAST {
        true => share.min(size::COLUMN_MAX),
        false => size::COLUMN,
    }
}

/// Things of one kind side by side, each in a column as high as the page. They share its width evenly.
///
/// Those that have no room run on past the screen's edge. The row stands still while the one in focus is
/// whole between the margins, and else scrolls to it. A narrow screen keeps that one in its middle. On a
/// short screen a column keeps its height, and all of them are as high as the fullest one needs: the page
/// then scrolls down. With `heads` every column starts that much lower, also one that has none over it. A
/// page that takes the place of another one's columns says how many of those it has no more, so that its
/// own are as wide.
#[component]
pub(crate) fn ColumnsPage(
    /// Each with what tells it from the others, for as long as it stands.
    columns: Vec<(String, Element)>,
    /// Headings, from the first column on, each with how many columns it stands over. It is as wide as
    /// those together.
    #[props(default)]
    heads: Vec<(usize, Element)>,
) -> Element {
    let mut area = use_signal(Area::default);
    let (Area { w, h }, edge) = (area(), area().edge());
    let narrow = area().width() == Width::Narrow;
    let gap = COLUMN_GAP[usize::from(narrow)];
    let width = match narrow {
        true => size::COLUMN,
        false => column_width(w - 2.0 * edge, columns.len(), gap),
    };
    let height = if area().short() { COLUMN_H } else { h };
    let headed = !heads.is_empty();
    // A heading stands in the first of its columns and reaches over the others.
    let mut over = vec![None; columns.len()];
    let mut at = 0;
    for (n, head) in heads {
        if let Some(first) = over.get_mut(at) {
            *first = Some(((width + gap) * n as f64 - gap, head));
        }
        at += n;
    }
    let columns = columns.into_iter().zip(over);
    rsx! {
        column { fill: true, grow: true, least: 0.0, onroom: move |e| take(&mut area, &e),
            if area().known() {
                // A page, so that a push shows what runs past the screen's edge.
                scroll { grow: true, follow: KEEPS, under: UNDER, page: Page::Whole,
                    row { fill: true,
                        // The least height of what stands beside it.
                        column { height }
                        scroll { grow: true, least: 0.0, sideways: true, gap, moves_children: true, edge: !narrow,
                            follow: if narrow { Follow::Current } else { Follow::AsNeeded },
                            if narrow {
                                column { width: edge - gap }
                            }
                            for ((id, column), head) in columns {
                                column { key: "{id}", id: "column {id}", width,
                                    if headed {
                                        column { height: COLUMN_HEAD,
                                            if let Some((width, head)) = head {
                                                column { width, {head} }
                                            }
                                        }
                                    }
                                    {column}
                                }
                            }
                            if narrow {
                                column { width: edge - gap }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The most room a title's logo has, across and down: wide, and on a narrow screen.
const LOGO: [(f64, f64); 2] = [(380.0, 142.0), (288.0, 108.0)];
/// From the logo or the name to the facts, and the same on a narrow screen.
const NAME_FOOT: [f64; 2] = [18.0, 12.0];
/// The first of those where the page has no actions: the logo is on the bright part of the picture,
/// the facts on the dark one.
const NAME_FOOT_HIGH: f64 = 135.0;
/// How high such a page is without that space, its logo as high as one gets. A low screen leaves less for
/// the space.
const LOW_ALL: f64 = 390.0;
/// From the facts to the actions, and from what stands over the children to them.
const FACTS_FOOT: f64 = 20.0;
const HEAD_FOOT: f64 = 64.0;
const HEAD_FOOT_LOW: f64 = 18.0;
/// From the last words to the legend's band, and from a shelf, which on a narrow screen stands right
/// over that.
const WORDS_FOOT: f64 = 38.0;
const SHELF_FOOT: [f64; 2] = [4.0, 0.0];
/// What a narrow page leaves of its height to the rows that wait under it: the heading of the first,
/// clear of the legend's tray. On a wider screen they start under the screen's foot.
const PEEK: f64 = 66.0;
/// Between two actions.
const ACTION_GAP: f64 = 12.0;
/// The cover of a title that has no wide picture, at its widest, and the space after it.
const COVER_W: f64 = 232.0;
const COVER_GAP: f64 = 40.0;
/// What dims the picture under rows that came up over it, a share of black.
const DIMMED: f32 = 0.62;

/// The room of a title's logo on a page `width` wide, px: what a screen asks
/// [`TitleArt::want`](crate::art::pictures::TitleArt::want) for.
pub(crate) fn logo_size(width: f64, k: f64) -> (i32, i32) {
    let (w, h) = LOGO[usize::from(Width::of(width) == Width::Narrow)];
    ((w * k).ceil() as i32, (h * k).ceil() as i32)
}

/// A title: its picture is the room, and all that the page says stands at its foot.
///
/// From the top: the logo or else the name, the facts, the actions, and the children: [`Blocks`], or
/// without actions a [`Shelf`](super::Shelf). A title without a wide picture has its `cover` before those. A
/// narrow screen has that as its room already ([`TitleArt::behind`]), so it leaves it out.
///
/// [`TitleArt::behind`]: crate::art::pictures::TitleArt::behind
#[component]
pub(crate) fn PicturePage(
    /// [`Room`]'s, with `past`.
    behind: Behind,
    past: [f64; 4],
    /// What the title's cover is called on every page that shows it. Its wide picture and its name are called
    /// after it: they fly too.
    flies_as: Option<String>,
    /// Nothing while the logo is on its way.
    name: String,
    logo: Option<Pic>,
    /// The title has a logo: the line of its name is as high as one gets, whatever stands there.
    #[props(default)]
    has_logo: bool,
    cover: Option<Front>,
    /// The mark on that while it has no picture.
    mark: Option<String>,
    /// A line of [`Facts`](super::Facts), or a state and its spinner.
    facts: Option<Element>,
    /// The buttons, the first action before the others.
    actions: Option<Element>,
    children: Option<Element>,
    /// [`Leading`] rows that wait under the page, where the first heading shows on a narrow screen. Focus
    /// brings them up over the picture, which dims while it is `below`, in one of them.
    rows: Option<Element>,
    #[props(default)] below: bool,
    /// The words come one after another as the page opens: the name, the facts, the actions, the children.
    #[props(default)]
    in_turn: bool,
) -> Element {
    let turn = |i| in_turn.then_some(Enter::Part(i));
    let mut area = use_signal(Area::default);
    let mut gone = use_signal(|| 0.0);
    // Whether the facts take any room: a line of them that does not fit takes none.
    let mut lined = use_signal(|| true);
    let (edge, narrow) = (area().edge(), area().width() == Width::Narrow);
    let step = usize::from(narrow);
    let dark = behind != Behind::Nothing;
    // How far under the page the rows start.
    let under = if narrow { -PEEK } else { past[3] };
    let cover = cover.filter(|_| !narrow);
    // A tall page can have the cover as its room and once more on it. The room is the one that flies.
    let sharp = matches!(behind, Behind::Picture(_, _, ArtKind::Cover));
    let on_cover = flies_as.clone().filter(|_| !sharp);
    let named = flies_as.as_ref().map(|key| format!("{key}, name"));
    let low = actions.is_none() && children.is_some();
    let empty = logo.is_none() && name.is_empty();
    let (head_foot, foot) = match low {
        true => (HEAD_FOOT_LOW, SHELF_FOOT[step]),
        false => (HEAD_FOOT, WORDS_FOOT),
    };
    let name_foot = match low && !narrow {
        true => (area().h - LOW_ALL).clamp(NAME_FOOT[0], NAME_FOOT_HIGH),
        false => NAME_FOOT[step],
    };
    let actions = actions.map(|actions| {
        rsx! {
            column { height: FACTS_FOOT }
            scroll {
                enter: turn(2),
                keeps_clear: true,
                sideways: true,
                height: size::BUTTON_LARGE_H,
                gap: ACTION_GAP,
                follow: Follow::Current,
                beyond: edge,
                {actions}
            }
        }
    });
    let head = rsx! {
        row { fill: true,
            if let Some(front) = cover {
                Cover {
                    id: "cover",
                    title: Title { name: name.clone(), mark, ..Title::default() },
                    front,
                    // On a low screen it ends over the legend, as the words do.
                    height: (COVER_W / TALL).min(area().h - foot),
                    large: true,
                    words: Under::Never,
                    flies_as: on_cover,
                }
                column { width: COVER_GAP }
            }
            column { grow: true, least: 0.0,
                // The words end where the cover does.
                column { grow: true }
                row { fill: true,
                    column { height: has_logo.then_some(LOGO[step].1) }
                    column { grow: true, least: 0.0,
                        column { grow: true }
                        // In a row a logo has its own width.
                        row {
                            id: "name",
                            enter: turn(0),
                            fill: true,
                            opacity: To(f64::from(u8::from(!empty)), springs::ARRIVE.kc()),
                            if let Some(logo) = logo {
                                paint {
                                    label: name,
                                    flies_as: named,
                                    painter: Painted::new(Logo(logo, LOGO[step])),
                                }
                            } else if !empty {
                                Words {
                                    words: name,
                                    style: if narrow { Type::HERO } else { Type::DISPLAY },
                                    tone: Tone::FULL,
                                    pitch: pitch::HEADLINE,
                                    flies_as: named,
                                }
                            }
                        }
                    }
                }
                if let Some(facts) = facts {
                    column { height: if lined() { name_foot } else { 0.0 } }
                    column {
                        id: "line",
                        enter: turn(1),
                        fill: true,
                        onroom: move |e: Event<(f64, f64)>| {
                            let high = e.data().1 > 0.0;
                            if *lined.peek() != high {
                                lined.set(high);
                            }
                        },
                        {facts}
                    }
                }
                {actions}
            }
        }
        if let Some(children) = children {
            column { height: head_foot }
            column { enter: turn(3), fill: true, {children} }
        }
        column { height: foot }
    };
    let all = Pin {
        x: Align::Fill,
        y: Align::Fill,
        air: 0.0,
    };
    rsx! {
        column { fill: true, grow: true, least: 0.0, dark, onroom: move |e| take(&mut area, &e),
            Room { behind, past, flies_as }
            if rows.is_some() && dark {
                paint {
                    pin: all,
                    opacity: To(f64::from(u8::from(below)), springs::NAV.kc()),
                    painter: Painted::new(Dim),
                }
            }
            if !area().known() {
            } else if let Some(rows) = rows {
                scroll { grow: true, follow: LEADING,
                    // What stands at the foot of the picture ends where the tray would start. So that
                    // comes as the page goes up.
                    under: gone(),
                    onscrolled: move |e: Event<f64>| {
                        let by = e.data().clamp(0.0, TRAY_LEAD);
                        if gone() != by {
                            gone.set(by);
                        }
                    },
                    row { fill: true,
                        column { width: edge }
                        column { grow: true, least: 0.0, gap: SHELVES,
                            column { fill: true, height: area().h + under, whole: -LEADS,
                                column { grow: true, least: 0.0 }
                                {head}
                                column { height: under.max(0.0) }
                            }
                            {rows}
                        }
                        column { width: edge }
                    }
                }
            } else {
                column { grow: true, least: 0.0 }
                scroll { least: 0.0, follow: KEEPS, under: UNDER,
                    row { fill: true,
                        column { width: edge }
                        column { grow: true, least: 0.0, {head} }
                        column { width: edge }
                    }
                }
            }
        }
    }
}

/// Dims all of the screen, past the page too.
#[derive(PartialEq)]
struct Dim;

impl Painter for Dim {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, _: f64, _: &Look) {
        let all = canvas.local_clip_bounds().unwrap_or(rect);
        canvas.draw_rect(all, &fill(ui.shade(DIMMED)));
    }
}

/// A title's logo, as large as it fits the room.
#[derive(PartialEq)]
pub(super) struct Logo(pub(super) Pic, pub(super) (f64, f64));

impl Painter for Logo {
    fn is_words(&self) -> bool {
        true
    }

    fn says(&self, _: f64) -> Option<(String, Option<W>)> {
        Some((format!("logo {}", self.0 .0.unique_id()), None))
    }

    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        let (w, h) = (f64::from(self.0 .0.width()), f64::from(self.0 .0.height()));
        let by = (self.1 .0 / w).min(self.1 .1 / h);
        ((w * by) as f32, (h * by) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, _: f64, _: &Look) {
        let mut paint = shaded();
        paint.set_alpha_f(ui.opacity);
        let sampling = art_sampling();
        canvas.draw_image_rect_with_sampling_options(&self.0 .0, None, rect, sampling, &paint);
        #[cfg(test)]
        {
            let on = canvas.local_to_device_as_3x3().map_rect(rect).0;
            LOGOS.with_borrow_mut(|all| all.push((String::new(), on, ui.opacity)));
        }
    }
}

/// The least a block is wide, and the space between two, side by side and under each other.
const BLOCK_W: f64 = 260.0;
const BLOCK_GAP: f64 = 60.0;
const BLOCK_FOOT: f64 = 28.0;

/// Facts about one thing in groups, each under its heading: side by side, as many as have room, and
/// under each other on a narrow screen.
#[component]
pub(crate) fn Blocks(
    /// Each with its heading.
    blocks: Vec<(String, Element)>,
) -> Element {
    let mut area = use_signal(Area::default);
    let across = ((area().w + BLOCK_GAP) / (BLOCK_W + BLOCK_GAP)) as usize;
    let across = across.clamp(1, blocks.len().max(1));
    let width = (area().w + BLOCK_GAP) / across as f64 - BLOCK_GAP;
    let rows: Vec<Vec<_>> = blocks.chunks(across).map(<[_]>::to_vec).collect();
    rsx! {
        column { fill: true, gap: BLOCK_FOOT, onroom: move |e| take(&mut area, &e),
            if area().known() {
                for (r, blocks) in rows.into_iter().enumerate() {
                    row { key: "{r}", gap: BLOCK_GAP,
                        for (heading, block) in blocks {
                            column { key: "{heading}", width,
                                text { style: Type::HEAD, tone: Tone::THIRD, "{heading}" }
                                column { height: space::CONTROL_GAP }
                                {block}
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The rows at the left, the field with its keys at the right, and the space between the two at least.
const TYPED_W: f64 = 500.0;
const KEYS_W: f64 = 602.0;
const PIN_W: f64 = 344.0;
const KEYS_GAP: f64 = 40.0;
/// How far both stand under the top of the page, and how much further where a PIN is typed: its field and
/// its keys are lower than the others.
const TYPED_DOWN: f64 = 46.0;
const KEYS_DOWN: f64 = 22.0;
const PIN_DOWN: f64 = 50.0;
/// How high the field of a PIN is with its line and its keys.
const PIN_ALL: f64 = 394.0;
/// All of the page.
const OVER: Pin = Pin {
    x: Align::Fill,
    y: Align::Fill,
    air: 0.0,
};
/// The line over a field on a tray.
const SAID_H: f64 = 24.0;
/// Between the field and its keys.
const FIELD_FOOT: f64 = 16.0;

/// Rows at the left, and at the right the one that is typed into as a large [`Field`] with its keys.
///
/// The children are the rows and what they lead to. The field has its `typing` while it is open, and its
/// keys show for that long. Where the screen is not wide, or short, the field stands under the rows. Its
/// keys are a tray over the foot of the page then, with the field on it, and over that what is typed or
/// why it was refused. Focus finds the field as `field`.
#[component]
pub(crate) fn TypingPage(
    /// What is typed, over the field.
    heading: String,
    /// What [`Field`] takes, from here to `ontyped`.
    text: String,
    #[props(default)] hint: String,
    #[props(default)] pin: bool,
    #[props(default)] typing: Option<Typing>,
    /// Why what was typed is refused. The rows say it too.
    error: Option<String>,
    ontyped: EventHandler<Typed>,
    /// OK on the field, which opens it.
    onopen: Option<EventHandler<()>>,
    /// Focus came to the field.
    onfocus: Option<EventHandler<()>>,
    /// The page starts in the field, and not on the first of its rows.
    #[props(default)]
    first: bool,
    /// The page waits for an answer: nothing on it shows or says that it has focus.
    #[props(default)]
    waits: bool,
    children: Element,
) -> Element {
    let mut area = use_signal(Area::default);
    let edge = area().edge();
    // The device's own keyboard has the pad for as long as it types.
    let step = move |e: Event<MenuDir>| {
        if typing.is_some_and(|t| !t.drawn()) {
            e.prevent_default();
        }
    };
    let free = area().w - 2.0 * edge;
    // A page that comes with a PIN keeps its place while another field takes that one's.
    // On a low one it goes up as far as its last keys need.
    let down = match use_hook(|| pin) {
        true => PIN_DOWN.min(area().h - PIN_ALL - KEYS_DOWN),
        false => 0.0,
    };
    // A short screen has no room for the large digits over their keys.
    let pin = pin && !area().short();
    let keys = if pin { PIN_W } else { KEYS_W };
    let beside = area().width() == Width::Wide && !area().short();
    let covered = !beside && typing.is_some_and(|t| t.drawn());
    let tray = covered.then(|| {
        rsx! {
            column { fill: true,
                paint {
                    fill: true,
                    height: SAID_H,
                    painter: Painted::new(Said { heading: heading.clone(), error }),
                }
                Field {
                    label: heading.clone(),
                    text: text.clone(),
                    hint: hint.clone(),
                    pin,
                    typing,
                    ontyped,
                    on_tray: true,
                }
            }
        }
    });
    let high = if pin {
        size::PIN_FIELD_H
    } else {
        size::FIELD_H
    };
    // A field for a PIN and one for words are two things: the one goes as the other comes. Both have
    // the room of the wider one, so the one that goes stays where it is.
    let field = rsx! {
        for pin in [pin] {
            column {
                key: "{pin}",
                width: KEYS_W.min(free),
                center: beside,
                enter: Enter::From(Absent::FADED),
                exit: Absent::FADED,
                column { width: keys.min(free),
                    Heading { words: heading.clone() }
                    Field {
                        id: "field",
                        label: heading.clone(),
                        text: text.clone(),
                        hint: hint.clone(),
                        pin,
                        typing: typing.filter(|_| !covered),
                        autofocus: first,
                        ontyped,
                        onpick: onopen,
                        onfocus,
                    }
                    if beside {
                        column { height: FIELD_FOOT }
                        Keyboard { rows: Vec::new(), typing, card: true, ontyped }
                    }
                }
            }
        }
    };
    let rows = rsx! {
        column { fill: true, gap: space::CARD_GAP, {children} }
    };
    rsx! {
        column { fill: true, grow: true, least: 0.0, onmove: step, onroom: move |e| take(&mut area, &e),
            if !area().known() {
            } else if beside {
                scroll { grow: true, follow: KEEPS, under: UNDER, hides_focus: waits,
                    row { fill: true,
                        column { width: edge }
                        column { width: TYPED_W.min(free - KEYS_W - KEYS_GAP),
                            column { height: TYPED_DOWN + down }
                            {rows}
                        }
                        column { grow: true }
                        column { width: KEYS_W,
                            column { height: KEYS_DOWN + down }
                            {field}
                        }
                        column { width: edge }
                    }
                }
            } else {
                scroll { grow: true, follow: KEEPS, under: UNDER, hides_focus: waits,
                    row { fill: true,
                        column { width: edge }
                        column { grow: true, least: 0.0, gap: space::CARD_GAP,
                            {rows}
                            {field}
                        }
                        column { width: edge }
                    }
                }
                // Over the page, which keeps its size: nothing cuts the focus plate on its way to a key.
                AtFoot {
                    Keyboard { rows: Vec::new(), typing, ontyped, over: SAID_H + high, {tray} }
                }
            }
        }
    }
}

/// What is typed on a tray that covers its page, or why that was refused.
#[derive(PartialEq)]
struct Said {
    heading: String,
    error: Option<String>,
}

impl Painter for Said {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (said, ink) = match &self.error {
            Some(error) => (error, surface::danger(ui)),
            None => (&self.heading, ui.ink(Tone::THIRD)),
        };
        let edge = TEXT_EDGE * k;
        let (x, cy) = (f64::from(rect.left) + edge, rect.center_y().into());
        let room = f64::from(rect.width()) - 2.0 * edge;
        fitted(canvas, &fonts.at(Type::HEAD, k), said, x, cy, ink, room);
    }
}

/// What stands at the foot of a page for a while, as a keyboard. It lies over the page, which keeps its
/// size: so nothing on it moves aside, and nothing cuts the focus plate on its way to it or back. It is
/// drawn after what of the page stands over the shell's trays, so the sections and the explainer lie
/// under it too.
#[component]
pub(crate) fn AtFoot(
    /// How far right of the page's middle it has its own, design units.
    #[props(default)]
    off: f64,
    children: Element,
) -> Element {
    // Space at one side moves the middle of the rest by half of it.
    let [left, right] = [off, -off].map(|off| (2.0 * off).max(0.0));
    rsx! {
        column { pin: OVER, over: true,
            row { fill: true, grow: true, least: 0.0,
                column { width: left }
                column { grow: true, least: 0.0,
                    column { grow: true }
                    {children}
                }
                column { width: right }
            }
        }
    }
}

/// A page that says one thing: a [`Statement`](super::Statement), or that and what a person picks from
/// under it. It stands above the middle of the page, at the left or in the `middle` of its width. Where
/// nothing on it takes focus, a step up or down reads on.
#[component]
pub(crate) fn StatementPage(
    #[props(default)] middle: bool,
    /// The width and height it has, where another page stood in the same place: it is there from its
    /// first frame then. Else it comes once it has measured them.
    #[props(default)]
    room: (f64, f64),
    children: Element,
) -> Element {
    let mut area = use_signal(|| Area {
        w: room.0,
        h: room.1,
    });
    let edge = area().edge();
    rsx! {
        column { fill: true, grow: true, least: 0.0, onroom: move |e| take(&mut area, &e),
            if area().known() {
                // A third of the free height is over it, and the rest under it.
                column { grow: true, least: 0.0 }
                scroll { least: 0.0, follow: KEEPS, under: UNDER, lines: Type::BODY.size * pitch::BODY,
                    row { fill: true,
                        column { width: edge }
                        column { grow: true, least: 0.0, center: middle, {children} }
                        column { width: edge }
                    }
                }
                column { grow: true, least: 0.0 }
                column { grow: true, least: 0.0 }
            }
        }
    }
}
