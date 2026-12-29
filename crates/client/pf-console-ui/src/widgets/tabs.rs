//! What a strip of section tabs measures, the tab's label, and the console's button: a control pill.

use super::{Look, Pill, Size};
use crate::theme::{corner, size, Fonts, Frame, Type};
use skia_safe::{Canvas, Rect};

/// Strip band height, including the 12 of air under the tabs before what they lead.
pub const TAB_STRIP_H: f64 = TAB_PILL_TOP + TAB_PILL_H + 12.0;

/// The row of tabs inside the band.
pub const TAB_PILL_TOP: f64 = 2.0;
pub const TAB_PILL_H: f64 = size::TAB_H;

/// A section tab's label.
pub(crate) const TAB: Type = Type::STRONG;
pub(crate) const PILL_PAD_X: f64 = 14.0;
pub(crate) const PILL_GAP: f64 = 4.0;
/// The corner of a tab, and of the focus plate behind it, dp.
pub(crate) const PILL_CORNER: f64 = corner::CONTROL;
/// The least share of the space between two labels that a strip which does not fit keeps: the gap
/// of a mark and its words.
pub(crate) const TAB_LEAST: f64 = crate::theme::space::MARK_GAP / (2.0 * PILL_PAD_X + PILL_GAP);

/// A button's height, design units: a control pill's.
pub(crate) const BUTTON_H: f64 = Size::Control.h();

/// The console's button: a control pill in the flow with its label. The plate behind it is focus.
pub(crate) fn button(canvas: &Canvas, ui: &Frame, fonts: &Fonts, label: &str, r: Rect, k: f64) {
    Pill::new(Size::Control, Look::Quiet, label).paint(canvas, ui, fonts, r, k);
}

/// A button's width for `label`, device px.
pub(crate) fn button_w(fonts: &Fonts, label: &str, k: f64) -> f64 {
    Pill::new(Size::Control, Look::Quiet, label).measure(fonts, k)
}

/// A root tab's label, Bold at `size` px, centred in `r`.
pub(crate) fn text_tab(
    canvas: &Canvas,
    fonts: &Fonts,
    label: &str,
    r: Rect,
    size: f64,
    ink: skia_safe::Color4f,
) {
    let (cx, cy) = (f64::from(r.center_x()), f64::from(r.center_y()));
    let bold = Type { size, ..Type::TAB };
    fonts.at(bold, 1.0).mid_centered(canvas, label, cx, cy, ink);
}
