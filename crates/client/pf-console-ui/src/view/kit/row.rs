//! The painters of a list: its rows and the headings between them. Each draws one node, from its
//! own data and from its look.

use crate::anim::EntranceAt;
use crate::render::{Look, Painter};
use crate::theme::{Fonts, Frame};
use crate::widgets::heading::{self, Kind};
use crate::widgets::{Control, RowLook, RowSpec, Slip, HEADER_H, HEADER_RISE, ROW_H, ROW_RISE};
use skia_safe::{Canvas, Rect};

/// A row. A switch's knob stands where the look's number has it, and without one at rest.
#[derive(PartialEq)]
pub(super) struct Row {
    pub(super) spec: RowSpec,
    /// The room every row of the list leaves for a dot at its end, design units.
    pub(super) dots: f64,
    /// It stands in a card, so it has no outline of its own.
    pub(super) card: bool,
}

impl Painter for Row {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), ROW_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let on = matches!(self.spec.control, Control::Toggle(true));
        let look = RowLook {
            focus: look.focus,
            knob: look.number.unwrap_or(f64::from(u8::from(on))),
            arrived: look.arrived,
            recoil: look.recoil,
            slip: look.swap.map(|s| Slip::of(s.was, s.way, s.left, s.from)),
            in_card: self.card,
        };
        look.draw(canvas, ui, fonts, &self.spec, rect, k, self.dots * k);
    }
}

/// The words over a group of rows. They move as the row under them does.
#[derive(PartialEq)]
pub(super) struct Heading {
    pub(super) words: &'static str,
    /// Between two rows of the list, design units.
    pub(super) gap: f64,
}

impl Painter for Heading {
    /// With the gap under it, it takes the room a list has over a group.
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), (HEADER_H - self.gap) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let EntranceAt { travel, .. } = look.arrived;
        let base = f64::from(rect.bottom)
            + look.recoil
            + ((1.0 - travel) * ROW_RISE - (HEADER_RISE - self.gap)) * k;
        let x = f64::from(rect.left) + 16.0 * k;
        heading::draw(canvas, ui, fonts, Kind::Group, None, self.words, x, base, k);
    }
}
