//! A library: its covers in rows, and the letters that lead through it.
//!
//! The grid stands in its screen's own scroll, under whatever that holds, and builds the rows in view.
//! A cover is called by its title's id, so another order or a filter sends each to its new place.

use super::{Cover, Title};
use crate::art::Shown;
use crate::pointer::PointerKind;
use crate::render::{Absent, Align, Enter, Look, Painted, Painter, Pin, Speed};
use crate::theme::{
    corner, drop_shadow, fade, fill, size, space, stroke, Fonts, Frame, Tone, Type, EDGE_INSET,
    EDGE_INSET_NARROW, HAIRLINE, NARROW_UNDER,
};
use crate::view::prelude::*;
use crate::widgets::framed::{Words, TALL};
use skia_safe::{Canvas, Color4f, RRect, Rect};
use std::rc::Rc;

/// What the square of [`Letters`] keeps free of covers at the right of a wide grid, design units.
const LETTER_ROOM: f64 = size::LETTER + space::GRID_GAP;
/// Covers across on the narrowest screen.
const LEAST: usize = 3;
/// A row down counts as this many steps of the covers' arrival, so that rows follow one another instead
/// of each rippling at once.
const ROW_STEPS: usize = 3;

/// The square of the letter, over covers of any light: near black, with the look of the console's own
/// background in it, and white in and round it.
const LETTER_FILL: Color4f = Color4f::new(0.086, 0.071, 0.227, 0.90);
const LETTER_INK: Color4f = Color4f::new(1.0, 1.0, 1.0, 1.0);
const LETTER_LINE: f32 = 0.20;
const LETTER_SHADOW: f32 = 0.50;

/// How a grid lays its covers out in a place of some width, design units.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    cols: usize,
    /// One cover. Together with the gaps they fill the width.
    cover: (f64, f64),
    gap: f64,
    /// Under each row, for the words.
    foot: f64,
}

impl Shape {
    /// In `width`, which keeps room for the letters where they stand beside the covers. A cover with its
    /// words is no higher than `high`, so more of them stand in a row on a low page.
    fn of(width: f64, letters: bool, high: f64) -> Shape {
        let wide = width >= NARROW_UNDER - 2.0 * EDGE_INSET_NARROW;
        let (least, gap, foot) = match wide {
            true => (size::GRID_COVER, space::GRID_GAP, size::COVER_FOOT),
            false => (
                size::GRID_COVER_NARROW,
                space::GRID_GAP_NARROW,
                size::COVER_FOOT_NARROW,
            ),
        };
        let room = width - if wide && letters { LETTER_ROOM } else { 0.0 };
        let most = (high - foot).max(least) * TALL;
        let fits = (((room + gap) / (least + gap)) as usize).max(LEAST);
        let cols = fits.max(((room + gap) / (most + gap)).ceil() as usize);
        let w = (room - gap * (cols - 1) as f64) / cols as f64;
        Shape {
            cols,
            cover: (w, w / TALL),
            gap,
            foot,
        }
    }
}

/// How cover `i` arrives in rows of `cols`: outward from the one at `from`.
pub(crate) fn arrives(i: usize, from: usize, cols: usize) -> Enter {
    let (down, across) = (
        (i / cols).abs_diff(from / cols),
        (i % cols).abs_diff(from % cols),
    );
    Enter::Cell(ROW_STEPS * down + across)
}

/// The covers of `titles` in rows, with the words of the one in focus under it.
///
/// It fills the width it stands in. `on` is the title in focus, as the screen heard it from `onfocus`,
/// and its row is built wherever the scroll is. After a change of the order the screen gives the place
/// that the same title has now, and focus stays on it.
#[component]
pub(crate) fn Grid(
    titles: Rc<[Title]>,
    covers: Shown,
    on: Option<usize>,
    /// [`Letters`] stand at its right.
    #[props(default)]
    letters: bool,
    /// The height of its page, design units: one row shows whole there.
    #[props(default = f64::INFINITY)]
    high: f64,
    #[props(default)] words: Words,
    /// [`Cover`]'s, for the one in focus.
    flies_as: Option<String>,
    onpick: EventHandler<usize>,
    onfocus: EventHandler<usize>,
    onblur: Option<EventHandler<usize>>,
) -> Element {
    // The covers arrive from the one in focus.
    let first = use_hook(|| on.unwrap_or(0));
    // The width it has, and which rows of that are in view.
    let mut width = use_signal(|| 0.0);
    let mut span = use_signal(Span::default);
    let shape = Shape::of(width(), letters, high);
    let (cols, len) = (shape.cols, titles.len());
    let count = if width() > 0.0 { len.div_ceil(cols) } else { 0 };
    let cell = |i: usize| {
        let title = titles[i].clone();
        rsx! {
            Cover {
                key: "{title.id}",
                id: title.id.clone(),
                front: title.front(&covers),
                on: on == Some(i),
                title,
                width: shape.cover.0,
                height: shape.cover.1,
                words,
                enter: arrives(i, first, cols),
                flies_as: flies_as.clone().filter(|_| on == Some(i)),
                onpick: move |()| onpick.call(i),
                onfocus: move |()| onfocus.call(i),
                onblur: move |()| onblur.iter().for_each(|to| to.call(i)),
            }
        }
    };
    let at = on.map_or(0, |on| on / cols).min(count);
    rsx! {
        column {
            fill: true,
            onroom: move |e: Event<(f64, f64)>| {
                if width() != e.data().0 {
                    width.set(e.data().0);
                }
            },
            window {
                moves_children: true,
                count,
                extent: shape.cover.1 + shape.foot,
                gap: 0.0,
                onrange: move |e: Event<Span>| span.set(*e.data()),
                for r in span().with(at, count) {
                    row {
                        key: "{r}",
                        at: r,
                        height: shape.cover.1 + shape.foot,
                        gap: shape.gap,
                        whole: 0.0,
                        {(r * cols..len.min((r + 1) * cols)).map(cell)}
                    }
                }
            }
        }
    }
}

/// The letters down the right edge of a page of titles, and the one that a jump has come to in a large
/// square beside them. It stands over the page's scroll, in a column as wide as the screen and as high
/// as the letters may be.
#[component]
pub(crate) fn Letters(
    /// Those that a title begins with, in order.
    letters: Rc<[String]>,
    /// The one that the title in focus begins with.
    at: Option<usize>,
    /// Focus goes from letter to letter: the square shows. A narrow page has no room for it.
    #[props(default)]
    jumps: bool,
    /// The page is narrow.
    #[props(default)]
    narrow: bool,
    /// They stand in the margin. Without that a jump alone shows, over a page that runs through it.
    #[props(default = true)]
    rail: bool,
    /// A press on a letter.
    onpick: EventHandler<usize>,
) -> Element {
    let pin = |x, y, air| Pin { x, y, air };
    // The letters stand in the page's margin.
    let margin = if narrow {
        EDGE_INSET_NARROW
    } else {
        EDGE_INSET
    };
    let fades = Absent {
        speed: Speed::Eased(fade::APPEAR),
        ..Absent::FADED
    };
    let len = letters.len();
    let touched = move |e: Event<Touched>| {
        let t = e.data();
        if t.kind != PointerKind::Press || len == 0 {
            return e.prevent_default();
        }
        let to = (t.y / t.height.max(1.0) * len as f64) as usize;
        onpick.call(to.min(len - 1));
    };
    let now = at.filter(|_| jumps && !narrow);
    let now = now.and_then(|i| letters.get(i)).cloned();
    rsx! {
        if rail {
            column { pin: pin(Align::End, Align::Fill, 0.0), width: margin, onpointer: touched,
                for (i, letter) in letters.iter().cloned().enumerate() {
                    column {
                        key: "{i}",
                        fill: true,
                        grow: true,
                        least: 0.0,
                        center: true,
                        text {
                            style: Type::LETTERS,
                            tone: if at == Some(i) { Tone::FULL } else { Tone::LETTERS },
                            "{letter}"
                        }
                    }
                }
            }
        }
        if let Some(letter) = now {
            paint {
                pin: pin(Align::End, Align::Middle, margin as f32),
                width: size::LETTER,
                height: size::LETTER,
                enter: Enter::From(fades),
                painter: Painted::new(Large(letter)),
            }
        }
    }
}

/// The square with the letter.
#[derive(PartialEq)]
struct Large(String);

impl Painter for Large {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let round = (corner::SHEET * k) as f32;
        let rr = RRect::new_rect_xy(rect, round, round);
        if !ui.reduced_ui {
            let (corner, k) = (corner::SHEET as f32, k as f32);
            drop_shadow(canvas, ui, rect, corner, k, LETTER_SHADOW);
        }
        canvas.draw_rrect(rr, &fill(LETTER_FILL));
        let width = (HAIRLINE * k) as f32;
        let line = Color4f {
            a: LETTER_LINE,
            ..LETTER_INK
        };
        canvas.draw_rrect(
            rr.with_inset((width / 2.0, width / 2.0)),
            &stroke(line, width),
        );
        let (x, y) = (f64::from(rect.center_x()), f64::from(rect.center_y()));
        let letter = fonts.at(Type::LETTER, k);
        letter.mid_centered(canvas, &self.0, x, y, LETTER_INK);
    }
}
