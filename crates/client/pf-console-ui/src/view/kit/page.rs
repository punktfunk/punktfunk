//! The shapes of a page. A screen picks one and hands it its parts. The shape sets where each part
//! stands and what goes, or goes elsewhere, on a smaller screen.
//!
//! - [`Root`]: the bar, a page, the legend.
//! - [`BrowsePage`]: covers under a row of filters.
//! - [`SectionsPage`], [`ListPage`]: rows, with or without the sections at their left.
//! - [`ColumnsPage`]: things of one kind, side by side.
//! - [`PicturePage`]: a title, with its picture as the room.
//! - [`TypingPage`]: rows, and the field that is typed into with its keys.
//! - [`StatementPage`]: one sentence. What stands over a page is a [`Sheet`](super::Sheet).
//!
//! A page fills the room between the bar and the legend, as wide as the screen, and keeps the margin at
//! its sides itself: [`EDGE_INSET`], or [`EDGE_INSET_NARROW`] on a narrow screen. It goes by its own
//! room, so it draws nothing until the first layout has told it that.

use super::statement::Words;
use super::{
    Cover, Explainer, ExplainerProps, Field, Heading, Keyboard, Letters, Room, Search, Sections,
    Title, Typed, Typing, HANG,
};
use crate::anim::springs;
use crate::art::pictures::Behind;
use crate::art::Pic;
use crate::glyphs::{GlyphStyle, HintKey};
use crate::render::{Look, Painted, Painter};
use crate::theme::{
    art_sampling, fill, is_short, pitch, shaded, size, space, Fonts, Frame, Tone, Type, Width,
    EDGE_INSET, EDGE_INSET_NARROW,
};
use crate::view::prelude::*;
use crate::widgets::framed::{Front, TALL};
use crate::widgets::TRAY_LEAD;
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
        match self.width() {
            Width::Narrow => EDGE_INSET_NARROW,
            Width::Wide | Width::Medium => EDGE_INSET,
        }
    }
}

/// Keeps the room that a node was given.
pub(super) fn take(area: &mut Signal<Area>, room: &Event<(f64, f64)>) {
    let (w, h) = *room.data();
    if *area.peek() != (Area { w, h }) {
        area.set(Area { w, h });
    }
}

/// How far what has focus stays from the ends of its page's scroll, design units.
const AIR: f32 = 24.0;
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
/// On a narrow screen, between the row of the search field and that of the filters.
const SEARCH_FOOT: f64 = 10.0;
/// Between two shelves, from the room for the words under the one to the heading of the next.
const SHELVES: f64 = 14.0;
/// Longer than any page is high: a scroll that keeps so much air under what has focus takes the top
/// of that to its own top.
const LEADS: f64 = 4000.0;

/// One of the rows of a page that `leads`: while focus is in it, it stands at the top of the page.
#[component]
pub(crate) fn Leading(children: Element) -> Element {
    rsx! {
        column { fill: true, whole: -LEADS, {children} }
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
}

/// The letters that lead through a page of titles, as [`Letters`] takes them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Index {
    pub(crate) letters: Rc<[String]>,
    pub(crate) at: Option<usize>,
    pub(crate) jumps: bool,
}

/// Titles to look through: [`Shelf`](super::Shelf) after shelf or a [`Grid`](super::Grid), as its
/// children, under the row that says which of them show.
///
/// The filters scroll where they have no room. On a narrow screen they have a row of their own, and
/// `more` stands beside the search field in the place of the `options`. On a short screen the row goes
/// up with the covers. Focus finds the search field as `search`.
#[component]
pub(crate) fn BrowsePage(
    search: Option<Query>,
    /// Pills that narrow the choice, one after the other.
    filters: Option<Element>,
    /// Pills that say how the titles stand, at the right.
    options: Option<Element>,
    /// The one button that opens the `options` as a sheet.
    more: Option<Element>,
    /// Down the right side.
    letters: Option<Index>,
    onsearch: Option<EventHandler<()>>,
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
                {filters}
            }
        }
    });
    let some = search.is_some() || filters.is_some() || options.is_some();
    let field = |width: f64| {
        let Query {
            hint,
            text,
            key,
            glyphs,
        } = search.clone()?;
        let press = move |()| onsearch.iter().for_each(|f| f.call(()));
        Some(rsx! {
            Search { id: "search", hint, text, key_hint: key, glyphs, width, onpress: press }
        })
    };
    let head = match narrow {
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
                {options}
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
                            column { width: edge }
                        }
                    }
                    if let Some(Index { letters, at, jumps }) = letters {
                        Letters {
                            letters, at, jumps, narrow,
                            onpick: move |i| onletter.iter().for_each(|f| f.call(i)),
                        }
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
/// Between the strip of the sections and the rows on a narrow screen.
const STRIP_FOOT: f64 = 12.0;

/// The sections of one thing at the left, the rows of the current one, and what the row in focus does.
///
/// The children are a [`Card`](super::Card) of rows, or a `column` of a heading and its card for each
/// group. Without an explainer they have the whole width. A medium screen has the explainer's words over
/// the legend, and a narrow one has the sections in a strip over the rows too.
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
    let foot = over_legend(explains.clone(), area());
    rsx! {
        column { fill: true, grow: true, least: 0.0, onroom: move |e| take(&mut area, &e),
            if !area().known() {
            } else if let Some(step) = step {
                row { fill: true, grow: true, least: 0.0,
                    column { width: EDGE_INSET - HANG }
                    column { width: SECTIONS_W[step],
                        column { height: SECTIONS_DOWN }
                        {sections}
                    }
                    Rows {
                        room: area().w - EDGE_INSET + HANG - SECTIONS_W[step],
                        lead: SECTIONS_GAP[step],
                        edge: EDGE_INSET,
                        wide: step == 0,
                        explains,
                        {children}
                    }
                }
            } else {
                column { fill: true, over: true, {sections} }
                column { height: STRIP_FOOT }
                Rows { room: area().w, lead: EDGE_INSET_NARROW, edge: EDGE_INSET_NARROW, {children} }
            }
            {foot}
        }
    }
}

/// Rows under a title line, and beside them what the one in focus does, or anything else the page
/// shows of it.
///
/// Its children are those of a [`SectionsPage`]. Where the screen is not wide the explainer's words stand
/// over the legend, and an `aside` is left out.
#[component]
pub(crate) fn ListPage(
    explains: Option<ExplainerProps>,
    /// What stands there in place of an explainer.
    aside: Option<Element>,
    children: Element,
) -> Element {
    let mut area = use_signal(Area::default);
    let edge = area().edge();
    let wide = area().width() == Width::Wide;
    let foot = over_legend(explains.clone(), area());
    rsx! {
        column { fill: true, grow: true, least: 0.0, onroom: move |e| take(&mut area, &e),
            if area().known() {
                Rows { room: area().w, lead: edge, edge, wide, explains, aside, {children} }
                {foot}
            }
        }
    }
}

/// A scroll with rows in `room`, `lead` from its left, and what stands beside them on a `wide` screen.
/// Without anything there the rows are no wider than next to it.
/// The scroll reaches over the space at both sides, so that it does not cut the focus plate there.
#[component]
fn Rows(
    room: f64,
    lead: f64,
    edge: f64,
    #[props(default)] wide: bool,
    explains: Option<ExplainerProps>,
    aside: Option<Element>,
    children: Element,
) -> Element {
    let free = room - lead - edge;
    let beside = match (wide, &explains, &aside) {
        (false, ..) | (true, None, None) => None,
        (true, Some(_), _) => Some((EXPLAINS_GAP, EXPLAINS_W)),
        (true, None, Some(_)) => Some((ASIDE_GAP, ASIDE_W)),
    };
    // The two share what is there as they do at their widest.
    let (rows, side) = match beside {
        Some((gap, most)) => {
            let by = ((free - gap) / (ROWS_W + most)).min(1.0);
            (ROWS_W * by, most * by)
        }
        None if wide => (free.min(ROWS_W), 0.0),
        None => (free, 0.0),
    };
    let trail = beside.map_or(edge, |(gap, _)| gap);
    rsx! {
        row { fill: true, grow: true, least: 0.0,
                scroll { width: lead + rows + trail, follow: KEEPS, under: UNDER,
                    row { fill: true,
                        column { width: lead }
                        column { width: rows, gap: space::CARD_GAP, {children} }
                    }
                }
                if beside.is_some() {
                    column { width: side,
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

/// The explainer's words between the rows and the legend, on a screen that is too narrow for more.
fn over_legend(explains: Option<ExplainerProps>, area: Area) -> Option<Element> {
    let explains = explains.filter(|_| area.width() != Width::Wide)?;
    Some(rsx! {
        column { fill: true, over: true,
            column { height: space::CONTROL_GAP }
            row { fill: true,
                column { width: area.edge() }
                column { grow: true, least: 0.0,
                    Explainer { ..ExplainerProps { foot: true, ..explains } }
                }
                column { width: area.edge() }
            }
        }
    })
}

/// Between two columns: wide, and on a narrow screen.
const COLUMN_GAP: [f64; 2] = [16.0, 12.0];
/// The height a column keeps on a short screen: the one it has on a screen of 800.
const COLUMN_H: f64 = 604.0;

/// How wide each of `n` columns is that share `room`, `gap` apart.
fn column_width(room: f64, n: usize, gap: f64) -> f64 {
    let n = n.max(1) as f64;
    ((room - gap * (n - 1.0)) / n).clamp(size::COLUMN, size::COLUMN_MAX)
}

/// Things of one kind side by side, each in a column as high as the page. They share its width evenly.
///
/// Those that have no room run on past the screen's edge, and the row scrolls to the one in focus. On a
/// short screen a column keeps its height, and the page scrolls down.
#[component]
pub(crate) fn ColumnsPage(
    /// Each with what tells it from the others, for as long as it stands.
    columns: Vec<(String, Element)>,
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
    rsx! {
        column { fill: true, grow: true, least: 0.0, onroom: move |e| take(&mut area, &e),
            if area().known() {
                scroll { grow: true, follow: KEEPS, under: UNDER,
                    scroll { sideways: true, height, gap, follow: Follow::Current, moves_children: true,
                        column { width: edge - gap }
                        for (id, column) in columns {
                            column { key: "{id}", id: "column {id}", width, height, {column} }
                        }
                        column { width: edge - gap }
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
/// From the facts to the actions, and from what stands over the children to them.
const FACTS_FOOT: f64 = 20.0;
const HEAD_FOOT: f64 = 64.0;
const HEAD_FOOT_LOW: f64 = 18.0;
/// From the last words to the legend's band, and from a shelf, which on a narrow screen stands right
/// over that.
const WORDS_FOOT: f64 = 38.0;
const SHELF_FOOT: [f64; 2] = [4.0, 0.0];
/// Between two actions.
const ACTION_GAP: f64 = 12.0;
/// The cover of a title that has no wide picture, and the space after it.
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
    /// [`Room`]'s, with `past` and `flies_as`.
    behind: Behind,
    past: [f64; 4],
    flies_as: Option<String>,
    name: String,
    logo: Option<Pic>,
    cover: Option<Front>,
    /// A line of [`Facts`](super::Facts), or a state and its spinner.
    facts: Option<Element>,
    /// The buttons, the first action before the others.
    actions: Option<Element>,
    children: Option<Element>,
    /// [`Leading`] rows that wait under the page. Focus brings them up over the picture, which dims
    /// while it is `below`, in one of them.
    rows: Option<Element>,
    #[props(default)] below: bool,
) -> Element {
    let mut area = use_signal(Area::default);
    let (edge, narrow) = (area().edge(), area().width() == Width::Narrow);
    let step = usize::from(narrow);
    let dark = behind != Behind::Nothing;
    let cover = cover.filter(|_| !narrow);
    let (on_cover, in_room) = match &cover {
        Some(_) => (flies_as, None),
        None => (None, flies_as),
    };
    let low = actions.is_none() && children.is_some();
    let (head_foot, foot) = match low {
        true => (HEAD_FOOT_LOW, SHELF_FOOT[step]),
        false => (HEAD_FOOT, WORDS_FOOT),
    };
    let name_foot = match low && !narrow && !area().short() {
        true => NAME_FOOT_HIGH,
        false => NAME_FOOT[step],
    };
    let actions = actions.map(|actions| {
        rsx! {
            column { height: FACTS_FOOT }
            scroll {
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
                    title: Title { name: name.clone(), ..Title::default() },
                    front,
                    height: COVER_W / TALL,
                    large: true,
                    flies_as: on_cover,
                }
                column { width: COVER_GAP }
            }
            column { grow: true, least: 0.0,
                // The words end where the cover does.
                column { grow: true }
                if let Some(logo) = logo {
                    // In a row it has its own width.
                    row { id: "name",
                        paint { label: name, painter: Painted::new(Logo(logo, LOGO[step])) }
                    }
                } else {
                    row { id: "name", fill: true,
                        Words {
                            words: name,
                            style: if narrow { Type::HERO } else { Type::DISPLAY },
                            tone: Tone::FULL,
                            pitch: pitch::HEADLINE,
                        }
                    }
                }
                if let Some(facts) = facts {
                    column { height: name_foot }
                    {facts}
                }
                {actions}
            }
        }
        if let Some(children) = children {
            column { height: head_foot }
            {children}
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
            Room { behind, past, flies_as: in_room }
            if rows.is_some() && dark {
                paint {
                    pin: all,
                    opacity: To(f64::from(u8::from(below)), springs::NAV.kc()),
                    painter: Painted::new(Dim),
                }
            }
            if !area().known() {
            } else if let Some(rows) = rows {
                scroll { grow: true, follow: LEADING, under: UNDER,
                    row { fill: true,
                        column { width: edge }
                        column { grow: true, least: 0.0, gap: SHELVES,
                            // As high as the page and the screen's foot, so that the rows start
                            // under all of it.
                            column { fill: true, height: area().h + past[3], whole: -LEADS,
                                column { grow: true, least: 0.0 }
                                {head}
                                column { height: past[3] }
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
struct Logo(Pic, (f64, f64));

impl Painter for Logo {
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
/// Between the field and its keys.
const FIELD_FOOT: f64 = 16.0;

/// Rows at the left, and at the right the one that is typed into as a large [`Field`] with its keys.
///
/// The children are the rows and what they lead to. The field has its `typing` while it is open, and its
/// keys show for that long. Where the screen is not wide the field and its keys stand under the rows.
/// Focus finds the field as `field`.
#[component]
pub(crate) fn TypingPage(
    /// What is typed, over the field.
    heading: String,
    /// What [`Field`] takes, from here to `ontyped`.
    text: String,
    #[props(default)] hint: String,
    #[props(default)] pin: bool,
    #[props(default)] typing: Option<Typing>,
    ontyped: EventHandler<Typed>,
    /// OK on the field, which opens it.
    onopen: Option<EventHandler<()>>,
    children: Element,
) -> Element {
    let mut area = use_signal(Area::default);
    let edge = area().edge();
    let free = area().w - 2.0 * edge;
    let (keys, down) = match pin {
        true => (PIN_W, PIN_DOWN),
        false => (KEYS_W, 0.0),
    };
    let field = rsx! {
        column { width: keys.min(free),
            Heading { words: heading.clone() }
            Field { id: "field", label: heading, text, hint, pin, typing, ontyped, onpick: onopen }
            column { height: FIELD_FOOT }
            Keyboard { rows: Vec::new(), typing, card: true, ontyped }
        }
    };
    let rows = rsx! {
        column { fill: true, gap: space::CARD_GAP, {children} }
    };
    rsx! {
        column { fill: true, grow: true, least: 0.0, onroom: move |e| take(&mut area, &e),
            if !area().known() {
            } else if area().width() == Width::Wide {
                scroll { grow: true, follow: KEEPS, under: UNDER,
                    row { fill: true,
                        column { width: edge }
                        column { width: TYPED_W.min(free - KEYS_W - KEYS_GAP),
                            column { height: TYPED_DOWN + down }
                            {rows}
                        }
                        column { grow: true }
                        column { width: KEYS_W, center: true,
                            column { height: KEYS_DOWN + down }
                            {field}
                        }
                        column { width: edge }
                    }
                }
            } else {
                scroll { grow: true, follow: KEEPS, under: UNDER,
                    row { fill: true,
                        column { width: edge }
                        column { grow: true, least: 0.0, gap: space::CARD_GAP,
                            {rows}
                            {field}
                        }
                        column { width: edge }
                    }
                }
            }
        }
    }
}

/// A page that says one thing: a [`Statement`](super::Statement), or that and what a person picks from
/// under it. It stands above the middle of the page, at the left or in the `middle` of its width.
#[component]
pub(crate) fn StatementPage(#[props(default)] middle: bool, children: Element) -> Element {
    let mut area = use_signal(Area::default);
    let edge = area().edge();
    rsx! {
        column { fill: true, grow: true, least: 0.0, onroom: move |e| take(&mut area, &e),
            if area().known() {
                // A third of the free height is over it, and the rest under it.
                column { grow: true, least: 0.0 }
                scroll { least: 0.0, follow: KEEPS, under: UNDER,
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
