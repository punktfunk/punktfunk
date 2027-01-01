//! The drawing of a controller, at any width.

use super::cover::strength;
use crate::model::PadTestState;
use crate::render::{Look, Painted, Painter};
use crate::theme::{Fonts, Frame};
use crate::view::prelude::*;
use crate::widgets::pad::{art_for, draw_pad, Drawing};
use punktfunk_core::config::GamepadPref;
use skia_safe::{Canvas, Rect};
use std::cell::RefCell;
use std::rc::Rc;

/// How wide a drawing that `grow`s is, a share of its room, and the most it is high, a share of that
/// width: so a narrow controller is drawn no larger than the wide ones beside it.
const IN_ROOM: f64 = 2.0 / 3.0;
const TALLEST: f64 = 0.77;

/// How wide it is in a room `wide` across, at `most`.
fn in_room(most: f64, wide: f64) -> f64 {
    most.min(wide * IN_ROOM)
}

/// The controller of the kind `pref`, `width` across, and as high as its drawing then is. The kind it is
/// not known by has the drawing of a plain controller.
#[component]
pub(crate) fn PadArt(
    pref: Option<GamepadPref>,
    width: f64,
    /// It takes the room that is left, and stands in the middle of that, two thirds as wide and at most
    /// `width`. Only the width of its room decides that: what has too little height gets more.
    #[props(default)]
    grow: bool,
    /// What it holds and how its sticks lean. At rest without.
    #[props(default)]
    state: PadTestState,
    #[props(default)] off: bool,
) -> Element {
    // Reading a drawing costs more than painting it, so the piece keeps the one it shows.
    let keeps = use_hook(|| Rc::new(RefCell::new(None::<Rc<Drawing>>)));
    let art = art_for(pref);
    let mut kept = keeps.borrow_mut();
    let drawing = match &*kept {
        Some(drawing) if std::ptr::eq(drawing.art, art) => drawing.clone(),
        _ => kept.insert(Rc::new(Drawing::new(art))).clone(),
    };
    rsx! {
        paint {
            width: (!grow).then_some(width),
            height: (!grow).then_some(width * f64::from(art.h) / f64::from(art.w)),
            grow,
            least: (!grow).then_some(0.0),
            fill: grow,
            opacity: strength(off),
            painter: Painted::new(Pad { drawing, state, most: grow.then_some(width) }),
        }
    }
}

struct Pad {
    drawing: Rc<Drawing>,
    state: PadTestState,
    /// Its room is larger than the drawing, which is this wide at most.
    most: Option<f64>,
}

impl PartialEq for Pad {
    fn eq(&self, other: &Pad) -> bool {
        Rc::ptr_eq(&self.drawing, &other.drawing)
            && (&self.state, self.most) == (&other.state, other.most)
    }
}

impl Painter for Pad {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        let Some(most) = self.most else {
            return (0.0, 0.0);
        };
        let wide = width.unwrap_or(0.0);
        (wide, (in_room(most, wide.into()) * TALLEST) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (w, h) = (f64::from(self.drawing.art.w), f64::from(self.drawing.art.h));
        let (wide, high) = (f64::from(rect.width()), f64::from(rect.height()));
        let scale = match self.most {
            Some(most) => {
                let own = in_room(most * k, wide);
                (own / w).min(own * TALLEST / h)
            }
            None => wide / w,
        };
        let (mut x, mut y) = (f64::from(rect.left), f64::from(rect.top));
        if self.most.is_some() {
            (x, y) = (x + (wide - w * scale) / 2.0, y + (high - h * scale) / 2.0);
        }
        let (drawing, state) = (&self.drawing, &self.state);
        draw_pad(canvas, ui, fonts, drawing, state, None, x, y, scale, k);
    }
}
