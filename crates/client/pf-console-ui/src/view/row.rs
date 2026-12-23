//! A list's row as a painter: today's row drawing, from its [`RowSpec`] and its look.
//!
//! It draws one row on its own. A switch's knob stands where the look's number has it, and
//! without one at rest. Room for a header is the list's to leave.

use crate::render::{Look, Painter};
use crate::theme::{Fonts, Frame};
use crate::widgets::{dot_gutter, Control, RowLook, RowSpec, Slip, ROW_H};
use skia_safe::{Canvas, Rect};

impl Painter for RowSpec {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), ROW_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let on = matches!(self.control, Control::Toggle(true));
        let look = RowLook {
            focus: look.focus,
            knob: look.number.unwrap_or(f64::from(u8::from(on))),
            arrived: look.arrived,
            recoil: look.recoil,
            slip: look.swap.map(|s| Slip::of(s.was, s.way, s.left, s.from)),
            in_card: false,
        };
        let gutter = dot_gutter(std::slice::from_ref(self), k);
        look.draw(canvas, ui, fonts, self, rect, k, gutter);
    }
}
