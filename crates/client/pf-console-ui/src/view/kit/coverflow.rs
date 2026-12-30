//! A library as one line of large covers, the current one in the middle and the others turned to it.
//!
//! It stands where a [`Grid`](super::Grid) can. One painter draws all the covers, from the place of the
//! current one on its spring: a cover shrinks, fades and turns about the edge that faces the middle by
//! how far it is from there. The nodes that take focus draw nothing. Each goes along on the same spring
//! and lies where its cover is drawn, so it is found there by a press and by the focus plate.

use super::statement::Words as Said;
use super::Title;
use crate::anim::{ENTER_RISE, ENTER_SCALE, ENTER_TURN_DEG, SPRING_C, SPRING_K};
use crate::art::Shown;
use crate::coverflow::{
    project, shelf_matrix, POSTER_H, RECEDE_FADE, RECEDE_SCALE, ROTATE_DEG, SHELF_CORNER,
    SHELF_COVER_MIN, SHELF_EYE, SHELF_SPACING,
};
use crate::render::{Enter, Look, Painted, Painter};
use crate::theme::{space, Fonts, Frame, Tone, Type};
use crate::view::prelude::*;
use crate::widgets::framed::{Framed, Over, Under, Words, TALL};
use crate::widgets::PLATE_AIR;
use skia_safe::{Canvas, Rect, M44};
use std::rc::Rc;

/// The room over and under the covers for the focus plate and the shadows, design units.
const AIR: f64 = 44.0;
/// The most a cover takes of the page's height, and of its width.
const SHARE: [f64; 2] = [0.6, 0.6];

/// The covers of `titles` on a page `room` high, with the words of the one in the middle under it.
///
/// It fills the width it stands in. The D-pad goes from cover to cover by itself. A notch of the wheel,
/// a finger's drag across it and a jump go to `onstep`, for the screen to take focus along.
#[component]
pub(crate) fn Coverflow(
    titles: Rc<[Title]>,
    covers: Shown,
    /// The title in the middle, and whether it has focus.
    at: usize,
    on: bool,
    /// The height of its page, design units.
    room: f64,
    onpick: EventHandler<usize>,
    onfocus: EventHandler<usize>,
    /// So many covers on, back below 0.
    onstep: EventHandler<isize>,
) -> Element {
    let mut width = use_signal(|| 0.0);
    let (avail, count) = (width(), titles.len());
    let h = (room * SHARE[0]).clamp(SHELF_COVER_MIN, POSTER_H);
    let h = h.min((avail * SHARE[1] / TALL).max(SHELF_COVER_MIN));
    let w = h * TALL;
    let pitch = w + SHELF_SPACING;
    let near = reach(avail, pitch).ceil() as usize;
    let (from, to) = (at.saturating_sub(near), (at + near + 1).min(count));
    let spring = (SPRING_K, SPRING_C);
    let start = (avail - w) / 2.0 + from as f64 * pitch - SHELF_SPACING;
    let current = titles.get(at).cloned().unwrap_or_default();
    let strip = Strip {
        titles: titles.clone(),
        covers,
        size: (w, h),
        at,
    };
    rsx! {
        column {
            fill: true,
            onroom: move |e: Event<(f64, f64)>| {
                if width() != e.data().0 {
                    width.set(e.data().0);
                }
            },
            onwheel: move |e: Event<isize>| onstep.call(*e.data()),
            if avail > 0.0 {
                row {
                    fill: true,
                    height: h + AIR,
                    center: true,
                    whole: 0.0,
                    recoil: Recoil::Whole(Axis::Horizontal),
                    carousel: true,
                    number: To(at as f64, spring),
                    enter: Enter::Cell(0),
                    paint {
                        pin: Pin { x: Align::Fill, y: Align::Fill, air: 0.0 },
                        painter: Painted::new(strip.clone()),
                    }
                    row {
                        gap: SHELF_SPACING,
                        shift_x: To(-(at as f64) * pitch, spring),
                        column { width: start.max(0.0) }
                        for i in from..to {
                            paint {
                                key: "{titles[i].id}",
                                id: titles[i].id.clone(),
                                label: titles[i].name.clone(),
                                width: w,
                                height: h,
                                focusable: SHELF_CORNER,
                                autofocus: on && i == at,
                                aims: true,
                                painter: Painted::new(Place { strip: strip.clone(), i }),
                                onfocus: move |_| onfocus.call(i),
                                onpress: move |e: Event<()>| {
                                    if !(on && i == at) {
                                        e.prevent_default();
                                    }
                                },
                                onactivate: move |_| onpick.call(i),
                            }
                        }
                    }
                }
                Said { words: current.name, style: Type::NAME, tone: Tone::FULL, middle: true }
                Said { words: current.facts.join(" \u{b7} "), style: Type::BODY, middle: true }
                column { height: space::CARD_GAP }
            }
        }
    }
}

/// How many covers from the middle the farthest one stands that still shows.
fn reach(avail: f64, pitch: f64) -> f64 {
    (avail / 2.0 + PLATE_AIR) / pitch + 1.0
}

/// The place of cover `i`, which the strip draws.
#[derive(PartialEq)]
struct Place {
    strip: Strip,
    i: usize,
}

impl Painter for Place {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    /// The rectangle around the turned cover. The current one's is that of the cover facing the screen,
    /// which only goes along with the row: the focus plate follows that to the pixel, and a turn not.
    fn lies(&self, rect: Rect, k: f64, look: &Look) -> Rect {
        if self.i == self.strip.at {
            return Rect::from_ltrb(look.room.left, rect.top, look.room.right, rect.bottom);
        }
        let at = (look.room.center_x().into(), rect.center_y().into());
        let c = self.strip.cover(self.i, at, k, look);
        let (w, h) = (self.strip.size.0 * k, self.strip.size.1 * k);
        let corners = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)].map(|(x, y)| project(&c.at, x, y));
        let side = |of: fn(&(f64, f64)) -> f64, most: fn(f64, f64) -> f64| {
            corners.iter().map(of).reduce(most).unwrap_or_default() as f32
        };
        Rect::from_ltrb(
            side(|c| c.0, f64::min),
            side(|c| c.1, f64::min),
            side(|c| c.0, f64::max),
            side(|c| c.1, f64::max),
        )
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, _: &Look) {}
}

/// All the covers in reach. The current one on its spring is the number of the row around it.
#[derive(Clone, PartialEq)]
struct Strip {
    titles: Rc<[Title]>,
    covers: Shown,
    /// A cover in the middle, design units.
    size: (f64, f64),
    at: usize,
}

/// One cover: its transform, and how much of it there is.
struct Turned {
    at: [f64; 16],
    fade: f64,
}

impl Painter for Strip {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    /// The farthest from the middle first, so that nearer covers draw over them.
    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, _: Rect, k: f64, look: &Look) {
        let pos = look.number.unwrap_or(self.at as f64);
        let pitch = self.size.0 + SHELF_SPACING;
        let reach = reach(f64::from(look.room.width()) / k, pitch);
        let middle = pos.round().max(0.0) as usize;
        for off in (0..=reach.ceil() as usize).rev() {
            let sides = [middle.checked_sub(off), middle.checked_add(off)];
            for i in sides.into_iter().take(1 + off.min(1)).flatten() {
                if i < self.titles.len() {
                    let x = f64::from(look.room.center_x()) + (i as f64 - pos) * pitch * k;
                    self.draw(canvas, ui, fonts, i, x, k, look);
                }
            }
        }
    }
}

impl Strip {
    /// Cover `i`, whose place has its middle at `x`, `y`, with the shelf at the look's number. One step
    /// off the middle a cover shrinks, fades and turns about the edge facing that; further ones hold
    /// that pose. While the shelf arrives all of them turn into it.
    fn cover(&self, i: usize, (x, y): (f64, f64), k: f64, look: &Look) -> Turned {
        let (w, h) = (self.size.0 * k, self.size.1 * k);
        let v = (i as f64 - look.number.unwrap_or(self.at as f64)).clamp(-1.0, 1.0);
        let (off, come) = (v.abs(), look.arrived);
        let away = 1.0 - come.travel;
        let side = if i < self.at { -1.0 } else { 1.0 };
        Turned {
            at: shelf_matrix(
                (x, y + away * ENTER_RISE * k),
                (w, h),
                (1.0 - off * RECEDE_SCALE) * (ENTER_SCALE + (1.0 - ENTER_SCALE) * come.travel),
                -v * ROTATE_DEG + away * ENTER_TURN_DEG * side,
                (1.0 - v) * w / 2.0,
                h / SHELF_EYE,
            ),
            fade: come.fade * (1.0 - RECEDE_FADE * off),
        }
    }

    /// Draws cover `i` through its transform, as a cover of a grid is drawn.
    #[allow(clippy::too_many_arguments)]
    fn draw(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        i: usize,
        x: f64,
        k: f64,
        look: &Look,
    ) {
        let title = &self.titles[i];
        let c = self.cover(i, (x, look.room.center_y().into()), k, look);
        let framed = Rc::new(Framed {
            name: title.name.clone(),
            facts: Vec::new(),
            front: title.front(&self.covers),
            mark: title.mark.clone(),
            wide: None,
            open: false,
            large: true,
            badge: title.badge.clone(),
            off: title.off,
            words: Words::Never,
        });
        let goals: Vec<_> = (framed.goals().into_iter())
            .map(crate::anim::Spring::rest)
            .collect();
        let look = Look {
            numbers: &goals,
            on: false,
            focus: 0.0,
            ..*look
        };
        let ui = &ui.dim(c.fade as f32);
        let cover = Rect::from_wh((self.size.0 * k) as f32, (self.size.1 * k) as f32);
        canvas.save();
        canvas.concat_44(&M44::row_major(&c.at.map(|x| x as f32)));
        Under(framed.clone()).paint(canvas, ui, fonts, cover, k, &look);
        (framed.picture()).paint(canvas, ui, fonts, cover, k, &look);
        Over(framed).paint(canvas, ui, fonts, cover, k, &look);
        canvas.restore();
    }
}
