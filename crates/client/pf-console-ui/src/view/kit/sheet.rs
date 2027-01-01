//! A sheet: a card over a screen or over video, with an optional title, its content and an
//! optional row of keys at its foot. [`crate::widgets::sheet`] draws it. A [`Menu`] is a small one
//! that stands beside what it belongs to.
//!
//! It stands in the middle, hangs at the right under the bar, starts at a point, or stands at the
//! foot of a picture ([`Place`]). On a narrow screen one that hangs, starts at a point or has
//! [`tiles`](SheetProps::tiles) stands at the foot too. Rows go in [`Shape::Rows`] and tiles in
//! [`Shape::Tiles`], as wide as that leaves them. Without a `height` the card is as high as what it
//! holds. A list that is longer than its place scrolls behind the title and the hints, which then
//! stand on trays ([`crate::widgets::end_trays`]).
//!
//! It is the last thing its screen draws, for as long as it is asked for: it fades in as it comes and
//! out as it leaves, and at the foot of a picture it rises. One that is
//! [`at_once`](SheetProps::at_once) does neither. It is a
//! [`modal`](crate::render::Attr::Modal) node, and what it holds is drawn with light ink on every
//! palette, as its plate is dark on every one. A pointer has no buttons, so a sheet can take a press
//! on one of its hints for that hint's key ([`SheetProps::onhint`]).

use super::page::{take, Area};
use super::{List, Tile};
use crate::glyphs::{GlyphStyle, Hint, HintKey};
use crate::icons::Icon;
use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter};
use crate::theme::{is_short, size, space, surface, Fonts, Frame, Width, EDGE_INSET};
use crate::view::prelude::*;
use crate::widgets::picker::{self, PICKER_W};
use crate::widgets::sheet::{self, Shape, MODAL_SHARE, SCRIM_REACH};
use crate::widgets::sheet::{VIDEO_FOOT, VIDEO_RISE, VIDEO_SHARE, WIDTH_SHARE};
use crate::widgets::{RowSpec, Tag, HEADER_H, TRAY_LEAD};
use pf_client_core::overlay_actions::CatalogueGroup;
use skia_safe::{Canvas, Rect};
use std::cell::Cell;
use std::rc::Rc;

/// A card as wide as its title may come out of the layout's sums a hair narrower than that, px.
const HAIR: f64 = 0.5;

/// A sheet at the foot of a narrow screen: from the screen's sides and its foot, design units.
const LOW_AIR: f64 = 8.0;
/// The most that stays free over a sheet that hangs, on a short screen.
const SHORT_CLEAR: f64 = 24.0;

/// A [`Tile`] of a sheet that lays its tiles out itself.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TileSpec {
    pub(crate) id: Option<String>,
    pub(crate) icon: Icon,
    pub(crate) label: String,
    pub(crate) value: Option<String>,
    pub(crate) on: bool,
    pub(crate) ending: bool,
    pub(crate) opened: bool,
    pub(crate) off: bool,
    pub(crate) loading: bool,
}

impl TileSpec {
    pub(crate) fn new(icon: Icon, label: impl Into<String>) -> TileSpec {
        TileSpec {
            id: None,
            icon,
            label: label.into(),
            value: None,
            on: false,
            ending: false,
            opened: false,
            off: false,
            loading: false,
        }
    }
}

/// How many tiles stand in a row on a screen like this, and whether they are flat.
fn tiles_across(screen: Area) -> (usize, bool) {
    match (screen.width(), is_short(screen.h)) {
        (Width::Narrow, _) => (2, false),
        (_, true) => (3, true),
        (_, false) => (4, false),
    }
}

/// Where a sheet stands over its screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Place {
    /// In the middle.
    #[default]
    Middle,
    /// At the right margin, right under the band that [`SheetProps::clear`] keeps in sight.
    Hung,
    /// With its top left corner at this point of the screen, design units. Where it does not fit
    /// there it moves left, to the page's margin, or up.
    At(f64, f64),
    /// At the foot, where it covers little of a picture and rises into its place.
    Foot,
}

/// The sheet, last in its screen. `height` is its content's. Where the screen is too low for that,
/// the content gets less.
#[component]
pub(crate) fn Sheet(
    title: Option<String>,
    /// The player whom the sheet asks, before the title.
    tag: Option<Tag>,
    #[props(default)] hints: Vec<Hint>,
    /// How the hints draw their keys: the frame's own way ([`Frame::glyphs`]).
    #[props(default = GlyphStyle::Letters)]
    glyphs: GlyphStyle,
    /// How wide the card is, up to [`WIDTH_SHARE`] of the screen. A longer title widens it as far as
    /// the screen's margins.
    width: f64,
    height: Option<f64>,
    shape: Shape,
    #[props(default)] place: Place,
    /// It dims the screen. A menu over a sheet leaves that to the sheet.
    #[props(default = true)]
    dims: bool,
    /// It lies over a stream: it takes no colour from the palette and dims nothing.
    #[props(default)]
    video: bool,
    /// How far down a band reaches that stays in sight over the screen, as the shell's tabs. A card
    /// that would come into it, in the middle of the screen, stands in the middle under it.
    #[props(default)]
    clear: f64,
    /// A press outside of the card is no way out: Back alone closes it.
    #[props(default)]
    stays: bool,
    /// It stands in full from its first frame, and nothing of it is left after its last.
    #[props(default)]
    at_once: bool,
    /// How fast it comes and leaves, where that is not as every sheet does.
    #[props(default = Absent::FADED.speed)]
    speed: Speed,
    /// Back, or a press outside of the card.
    onclose: EventHandler<()>,
    /// A press on one of the hints, in place of its key.
    onhint: Option<EventHandler<HintKey>>,
    /// Under the children, as many in a row as the screen has room for.
    #[props(default)]
    tiles: Vec<TileSpec>,
    /// Which tiles these are, where others can take their place, as those of a tab: they arrive then.
    #[props(default)]
    list: usize,
    /// OK, a click or a tap on one of them.
    ontile: Option<EventHandler<usize>>,
    children: Element,
) -> Element {
    let inset = shape.inset();
    // Only a sheet that steps with its screen needs to know the screen's room. On a narrow screen it
    // stands at the foot.
    let mut screen_room = use_signal(Area::default);
    let steps = matches!(place, Place::Hung | Place::At(..)) || !tiles.is_empty();
    let room = screen_room();
    let low = steps && room.known() && room.width() == Width::Narrow;
    let clear = match place {
        Place::Hung if room.known() && is_short(room.h) => clear.min(SHORT_CLEAR),
        _ => clear,
    };
    let (across, flat) = tiles_across(room);
    let first = use_hook(|| Rc::new(Cell::new(Some(list))));
    first.set(first.get().filter(|first| *first == list));
    let anew = first.get().is_none();
    let tiles = rows_of(tiles, across, flat, (list, anew), ontile);
    let children = rsx! {
        {children}
        {tiles}
    };
    let over = |air| Pin {
        x: Align::Fill,
        y: Align::Fill,
        air,
    };
    let foot = place == Place::Foot || low;
    let share = if place == Place::Foot {
        VIDEO_SHARE
    } else {
        MODAL_SHARE
    };
    let y = if foot { f64::from(VIDEO_RISE) } else { 0.0 };
    let from = Absent {
        y,
        speed,
        ..Absent::FADED
    };
    let there = (!at_once).then_some(from);
    let head = Head { title, tag, shape };
    let back = move |_| onclose.call(());
    let pressable: Vec<HintKey> = hints.iter().map(|h| h.key).collect();
    let keys = Keys {
        hints,
        glyphs,
        shape,
    };
    // How high the screen, the card and the content are. With a `height` a card that is cut short still
    // says how high it wants to be: what is over and under its content does not change with that.
    let mut high = use_signal(|| [0.0; 3]);
    let mut hear = move |i: usize, e: Event<(f64, f64)>| {
        if clear > 0.0 {
            high.write()[i] = e.data().1;
        }
    };
    let [screen, whole, inner] = high();
    // Without one, a card as high as it may be under the band is cut there and wants more. Taken at that
    // height it would fit over the band again, and each frame would undo the last one's place.
    let below = (screen - clear) * f64::from(share);
    let cut = height.is_none() && (whole - below).abs() < 1.0;
    let wants = height.map_or(if cut { screen } else { whole }, |height| {
        whole - inner + height
    });
    let wants = wants.min(screen * f64::from(share));
    let middle = place == Place::Middle;
    let hung = place == Place::Hung && !low;
    let under = !low && screen > clear && ((screen - wants) / 2.0 < clear || hung);
    let left = if under { 1.0 - clear / screen } else { 1.0 };
    // At a point, what gives way is the space before the card, so that it stays on the screen.
    let (x, y, least) = match place {
        Place::At(x, y) if !low => (Some(x), Some(y), None),
        _ => (None, None, Some(0.0)),
    };
    let (width, most) = match low {
        true => (room.w - 2.0 * LOW_AIR, None),
        false => (width, Some(Most::Share(WIDTH_SHARE))),
    };
    let card = rsx! {
        // It takes the room of its shadow, which fades with it.
        paint { pin: over(-surface::SHEET_REACH), painter: Painted::new(Plate { shape, video }) }
        column {
            cut: shape.corner(),
            dark: true,
            grow: true,
            least: 0.0,
            onback: back,
            onroom: move |e| hear(1, e),
            column { width, most }
            paint { most: Most::Margins, painter: Painted::new(Words(head.clone())) }
            // Only this part gives way to a low screen, so the hints stay on the card.
            column { fill: true, least: 0.0,
                paint { fill: true, painter: Painted::new(head) }
                row { fill: true, height, least: 0.0, onroom: move |e| hear(2, e),
                    column { width: inset }
                    // Content of a given height has no say in the card's.
                    if height.is_some() {
                        column { grow: true,
                            column { pin: over(0.0), {children} }
                        }
                    } else {
                        // Words in it break: they are no reason for a wider card.
                        column { width: 0.0, grow: true, {children} }
                    }
                    column { width: inset }
                }
            }
            if let Some(onhint) = onhint {
                paint {
                    fill: true,
                    onpointer: move |e: Event<Touched>| {
                        let on = e.data().part.filter(|_| e.data().kind == PointerKind::Press);
                        if let Some(i) = on {
                            onhint.call(pressable[i]);
                        }
                    },
                    painter: Painted::new(keys),
                }
            } else {
                paint { fill: true, painter: Painted::new(keys) }
            }
        }
    };
    // In a row the card's width is settled before its height, and what lies pinned in it has no say
    // in either: only `width` and the title do.
    rsx! {
        column { pin: over(0.0), enter: there.map(Enter::From), exit: there,
            onroom: move |e| {
                if steps {
                    take(&mut screen_room, &e);
                }
                hear(0, e);
            },
            if !video && dims {
                paint { pin: over(-SCRIM_REACH), painter: Painted::new(Scrim) }
            }
            if under {
                column { height: clear }
            }
            if !hung {
                column { grow: middle || foot, height: y, least: 0.0 }
            }
            row { fill: true, edge: hung, max_high: left * f64::from(share),
                column { grow: x.is_none(), width: x, least: 0.0 }
                // A press outside is a Back that only the modal node itself hears.
                if stays {
                    column { modal: true, least, {card} }
                } else {
                    column { modal: true, least, onback: back, {card} }
                }
                if !hung {
                    column { grow: true }
                }
                if x.is_some() {
                    column { width: EDGE_INSET }
                }
            }
            if low {
                column { height: LOW_AIR }
            } else if foot {
                column { height: f64::from(VIDEO_FOOT) }
            } else {
                column { grow: true }
            }
        }
    }
}

/// `tiles` in rows of `across`, all of one width. They scroll where the sheet has no room for them,
/// and the one in focus rests clear of the trays. Those of another `list` that come `anew` arrive from
/// the first one on.
fn rows_of(
    tiles: Vec<TileSpec>,
    across: usize,
    flat: bool,
    (list, anew): (usize, bool),
    ontile: Option<EventHandler<usize>>,
) -> Option<Element> {
    if tiles.is_empty() {
        return None;
    }
    let row = |(r, tiles): (usize, &[TileSpec])| {
        let own = tiles.len();
        let tiles = tiles.iter().cloned().enumerate();
        rsx! {
            row { key: "{r}", fill: true, gap: space::TILE_GAP,
                for (i, tile) in tiles {
                    Tile {
                        key: "{i}",
                        id: tile.id,
                        icon: tile.icon,
                        label: tile.label,
                        value: tile.value,
                        flat,
                        on: tile.on,
                        ending: tile.ending,
                        opened: tile.opened,
                        off: tile.off,
                        loading: tile.loading,
                        enter: anew.then_some(Enter::Anew(r + i)),
                        onpick: move |()| ontile.iter().for_each(|f| f.call(r * across + i)),
                    }
                }
                // The last row keeps the places of those it lacks.
                for i in own..across {
                    column { key: "{i}", grow: true, least: 0.0 }
                }
            }
        }
    };
    Some(rsx! {
        for list in [list] {
            scroll {
                key: "{list}",
                least: 0.0,
                gap: space::TILE_GAP,
                follow: Follow::Shown(TRAY_LEAD as f32),
                {tiles.chunks(across).enumerate().map(row)}
            }
        }
    })
}

/// A menu beside the thing it belongs to: a sheet of [`Row`](super::Row)s that are `low`. `place` is
/// mostly a [`Place::At`] by that thing. One that is too long for its screen scrolls.
#[component]
pub(crate) fn Menu(
    #[props(default)] place: Place,
    /// It dims the screen. One that belongs to a row of a sheet does not.
    #[props(default = true)]
    dims: bool,
    /// It lies over a stream.
    #[props(default)]
    video: bool,
    #[props(default = size::MENU_W)] width: f64,
    onclose: EventHandler<()>,
    children: Element,
) -> Element {
    rsx! {
        Sheet { width, shape: Shape::Menu, place, dims, video, onclose,
            scroll { least: 0.0, gap: space::LIST_ROW_GAP, {children} }
        }
    }
}

/// The action catalogue on a sheet: a ring slot's pick and a shortcut's action. `current` is marked
/// and has focus first.
#[component]
pub(crate) fn Picker(
    groups: Vec<CatalogueGroup>,
    current: String,
    /// The id of the entry that was picked.
    onpick: EventHandler<String>,
    onclose: EventHandler<()>,
) -> Element {
    let rows = picker::rows(groups, &current);
    let at = rows.iter().position(|(id, _)| *id == current);
    let (ids, rows): (Vec<String>, Vec<RowSpec>) = rows.into_iter().unzip();
    let heads = rows.iter().filter(|r| r.header.is_some()).count();
    let height = rows.len() as f64 * (size::ROW_H + space::LIST_ROW_GAP) + heads as f64 * HEADER_H;
    rsx! {
        Sheet { width: PICKER_W, height, shape: Shape::Rows, onclose,
            List {
                rows,
                at,
                card: true,
                onpick: move |i: usize| onpick.call(ids[i].clone()),
            }
        }
    }
}

/// What dims the screen under a sheet.
#[derive(PartialEq)]
struct Scrim;

impl Painter for Scrim {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, _: f64, _: &Look) {
        surface::veil(canvas, ui, rect);
    }
}

/// The card itself, under all that it holds. Its node reaches as far as its shadow does.
#[derive(PartialEq)]
struct Plate {
    shape: Shape,
    video: bool,
}

impl Painter for Plate {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        // It covers the text of what it stands over.
        #[cfg(test)]
        crate::textprobe::layer();
        let (reach, corner) = (surface::SHEET_REACH * k as f32, self.shape.corner());
        let card = rect.with_inset((reach, reach));
        match self.video {
            true => surface::neutral(canvas, ui, card, corner, k),
            false => surface::sheet(canvas, ui, card, corner, k),
        }
    }
}

/// How wide the title wants the card to be.
#[derive(PartialEq)]
struct Words(Head);

impl Painter for Words {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let Head { title, tag, shape } = &self.0;
        let whole = |t: &String| sheet::title_w(fonts, t, *tag, *shape, k) / k;
        (title.as_ref().map_or(0.0, whole) as f32, 0.0)
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, _: &Look) {}
}

/// The card from its top to its content: the title, or air.
#[derive(Clone, PartialEq)]
struct Head {
    title: Option<String>,
    tag: Option<Tag>,
    shape: Shape,
}

impl Head {
    /// The title's lines on a card `w` px wide.
    fn lines(&self, fonts: &Fonts, w: f64, k: f64) -> Vec<String> {
        let title = self.title.as_ref();
        title.map_or_else(Vec::new, |t| {
            sheet::title_lines(fonts, t, self.tag, self.shape, w + HAIR, k)
        })
    }
}

impl Painter for Head {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let wide = width.map_or(f64::INFINITY, f64::from);
        let lines = self.lines(fonts, wide * k, k);
        (
            0.0,
            sheet::top(self.shape, lines.len(), self.tag.is_some()) as f32,
        )
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let wide = f64::from(look.room.width());
        let lines = self.lines(fonts, wide, k);
        let at = ((rect.left, rect.top), wide + HAIR);
        sheet::draw_title(canvas, ui, fonts, &lines, self.tag, self.shape, at, k);
    }
}

/// The card from its content to its foot: the hints in as many rows as they need, or air.
#[derive(PartialEq)]
struct Keys {
    hints: Vec<Hint>,
    glyphs: GlyphStyle,
    shape: Shape,
}

impl Keys {
    /// The hints in rows on a card `wide` px wide.
    fn rows(&self, fonts: &Fonts, wide: f64, k: f64) -> Vec<&[Hint]> {
        sheet::hint_rows(fonts, self.glyphs, &self.hints, self.shape, wide + HAIR, k)
    }
}

impl Painter for Keys {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let wide = width.map_or(f64::INFINITY, |w| f64::from(w) * k);
        let hints = sheet::hints_h(fonts, self.glyphs, &self.rows(fonts, wide, k), k);
        (0.0, (sheet::foot(self.shape, hints, k) / k) as f32)
    }

    /// One for each hint, empty for one that these glyphs do not show.
    fn parts(&self, fonts: &Fonts, k: f64, (width, height): (f64, f64), _: &Look) -> Vec<Rect> {
        let rows = self.rows(fonts, width * k, k);
        let at = Rect::from_wh((width * k) as f32, (height * k) as f32);
        let boxes = sheet::hint_boxes(fonts, self.glyphs, &rows, self.shape, at, k);
        let part = |h: &Hint| {
            let shown = boxes.iter().find(|(key, _)| *key == h.key);
            let [l, t, r, b] = shown.map_or([0.0; 4], |(_, px)| {
                [px.left, px.top, px.right, px.bottom].map(|v| v / k as f32)
            });
            Rect::from_ltrb(l, t, r, b)
        };
        self.hints.iter().map(part).collect()
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let rows = self.rows(fonts, f64::from(look.room.width()), k);
        sheet::draw_hints(canvas, ui, fonts, self.glyphs, &rows, self.shape, rect, k);
    }
}
