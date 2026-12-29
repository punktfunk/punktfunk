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

/// The controller of the kind `pref`, `width` across, and as high as its drawing then is. The kind it is
/// not known by has the drawing of a plain controller.
#[component]
pub(crate) fn PadArt(
    pref: Option<GamepadPref>,
    width: f64,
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
            width,
            height: width * f64::from(art.h) / f64::from(art.w),
            opacity: strength(off),
            painter: Painted::new(Drawn { drawing, state }),
        }
    }
}

struct Drawn {
    drawing: Rc<Drawing>,
    state: PadTestState,
}

impl PartialEq for Drawn {
    fn eq(&self, other: &Drawn) -> bool {
        Rc::ptr_eq(&self.drawing, &other.drawing) && self.state == other.state
    }
}

impl Painter for Drawn {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let scale = f64::from(rect.width()) / f64::from(self.drawing.art.w);
        let (x, y) = (f64::from(rect.left), f64::from(rect.top));
        let (drawing, state) = (&self.drawing, &self.state);
        draw_pad(canvas, ui, fonts, drawing, state, None, x, y, scale, k);
    }
}
