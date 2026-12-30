//! A card: the rest surface under a list's rows, or under anything else a page groups.
//!
//! A list is one card with rows: `Card { Row { … } Row { … } }`. The rows stand
//! [`space::LIST_INSET`] in and [`space::LIST_ROW_GAP`] apart, so a row's corner nests in the
//! card's. The card is as high as what it holds. A page that is longer than its screen puts the
//! card in its `scroll`. A step past the last row pushes the rows, and the card stays.
//!
//! The rows have a scroll of their own in the card. The focus plate is drawn where the innermost
//! scroll round its target begins, so it lies on the card's surface and not under it.
//!
//! A card whose rows are not known yet is an empty one at the height it will have.

use crate::render::{Look, Painted, Painter};
use crate::theme::{corner, space, surface, Fonts, Frame};
use crate::view::prelude::*;
use skia_safe::{Canvas, Rect};

/// Without a `width` it is as wide as what is around it, up to `max_width`.
#[component]
pub(crate) fn Card(
    width: Option<f64>,
    max_width: Option<f64>,
    height: Option<f64>,
    /// It takes the height that is left, as a column of its page.
    #[props(default)]
    grow: bool,
    /// Between two things in it.
    #[props(default = space::LIST_ROW_GAP)]
    gap: f64,
    id: Option<String>,
    children: Element,
) -> Element {
    rsx! {
        column {
            id,
            width,
            max_width,
            height,
            grow,
            fill: width.is_none(),
            padding: space::LIST_INSET,
            group: Group::Column,
            recoil: Recoil::Each(Axis::Vertical),
            // A row that comes or goes takes the card's edge along.
            moves_children: true,
            paint {
                pin: Pin { x: Align::Fill, y: Align::Fill, air: 0.0 },
                painter: Painted::new(Plate),
            }
            scroll { least: 0.0, gap, {children} }
        }
    }
}

/// The card itself, under what it holds.
#[derive(PartialEq)]
pub(super) struct Plate;

impl Painter for Plate {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        surface::rest(canvas, ui, rect, corner::CARD, k);
    }
}
