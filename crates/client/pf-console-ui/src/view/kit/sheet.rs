//! A sheet: a card over a screen or over video, with an optional title, its content and an
//! optional row of keys at its foot. [`crate::widgets::sheet`] draws it. A [`Menu`] is a small one
//! that stands beside what it belongs to.
//!
//! It stands in the middle, hangs at the right under the bar, starts at a point, or stands at the
//! foot of a picture ([`Place`]). Rows go in [`Shape::Rows`] and tiles in [`Shape::Tiles`], as wide as
//! that leaves them. Without a `height` the card is as high as what it holds.
//!
//! It is the last thing its screen draws, for as long as it is asked for: it fades in as it comes and
//! out as it leaves, and at the foot of a picture it rises. One that is
//! [`at_once`](SheetProps::at_once) does neither. It is a
//! [`modal`](crate::render::Attr::Modal) node, and what it holds is drawn with light ink on every
//! palette, as its plate is dark on every one. A pointer has no buttons, so a sheet can take a press
//! on one of its hints for that hint's key ([`SheetProps::onhint`]).

use super::List;
use crate::glyphs::{GlyphStyle, Hint, HintKey};
use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter};
use crate::theme::{size, space, surface, Fonts, Frame};
use crate::view::prelude::*;
use crate::widgets::picker::{self, PICKER_W};
use crate::widgets::sheet::{self, Shape, MODAL_SHARE, SCRIM_REACH};
use crate::widgets::sheet::{VIDEO_FOOT, VIDEO_RISE, VIDEO_SHARE, WIDTH_SHARE};
use crate::widgets::{RowSpec, Tag, HEADER_H};
use pf_client_core::overlay_actions::CatalogueGroup;
use skia_safe::{Canvas, Rect};

/// A card as wide as its title may come out of the layout's sums a hair narrower than that, px.
const HAIR: f64 = 0.5;

/// Where a sheet stands over its screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Place {
    /// In the middle.
    #[default]
    Middle,
    /// At the right margin, right under the band that [`SheetProps::clear`] keeps in sight.
    #[allow(dead_code)] // No screen hangs one yet, nor puts one at a point.
    Hung,
    /// With its top left corner at this point of the screen, design units. Where it does not fit
    /// there it moves left, or up.
    #[allow(dead_code)]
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
    children: Element,
) -> Element {
    let inset = shape.inset();
    let over = |air| Pin {
        x: Align::Fill,
        y: Align::Fill,
        air,
    };
    let foot = place == Place::Foot;
    let (share, y) = match foot {
        true => (VIDEO_SHARE, f64::from(VIDEO_RISE)),
        false => (MODAL_SHARE, 0.0),
    };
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
    // How high the screen, the card and the content are. A card that is cut short still says how high
    // it wants to be: what is over and under its content does not change with that.
    let mut high = use_signal(|| [0.0; 3]);
    let mut hear = move |i: usize, e: Event<(f64, f64)>| {
        if clear > 0.0 {
            high.write()[i] = e.data().1;
        }
    };
    let [screen, whole, inner] = high();
    let wants = height.map_or(whole, |height| whole - inner + height);
    let wants = wants.min(screen * f64::from(share));
    let middle = place == Place::Middle;
    let under = screen > clear && ((screen - wants) / 2.0 < clear || place == Place::Hung);
    let left = if under { 1.0 - clear / screen } else { 1.0 };
    // At a point, what gives way is the space before the card, so that it stays on the screen.
    let (x, y, least) = match place {
        Place::At(x, y) => (Some(x), Some(y), None),
        Place::Middle | Place::Hung | Place::Foot => (None, None, Some(0.0)),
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
            column { width, most: Most::Share(WIDTH_SHARE) }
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
                        column { grow: true, least: 0.0, {children} }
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
            onroom: move |e| hear(0, e),
            if !video && dims {
                paint { pin: over(-SCRIM_REACH), painter: Painted::new(Scrim) }
            }
            if under {
                column { height: clear }
            }
            if place != Place::Hung {
                column { grow: middle || foot, height: y, least: 0.0 }
            }
            row { fill: true, edge: place == Place::Hung, max_high: left * f64::from(share),
                column { grow: x.is_none(), width: x, least: 0.0 }
                // A press outside is a Back that only the modal node itself hears.
                if stays {
                    column { modal: true, least, {card} }
                } else {
                    column { modal: true, least, onback: back, {card} }
                }
                if place != Place::Hung {
                    column { grow: true }
                }
            }
            if foot {
                column { height: f64::from(VIDEO_FOOT) }
            } else {
                column { grow: true }
            }
        }
    }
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
        (0.0, sheet::top(self.shape, lines.len()) as f32)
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
