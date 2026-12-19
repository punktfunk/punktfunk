//! A heading: the words over a band of cards or a group of rows, and an optional lead before
//! them, a face or a mark, its middle on the words' capitals. The kind sets the style and the
//! ink; the caller places the baseline.

use crate::theme::{space, Fonts, Frame, Tone, Type, HALF_CAP};
use skia_safe::{Canvas, Rect};

/// The lead's side, dp.
const LEAD: f64 = 22.0;

/// What a heading heads.
#[derive(Clone, Copy)]
pub enum Kind {
    /// A band of cards: a line that carries state, at the second rank.
    Band,
    /// A group of rows or cards: a caption, at the third rank.
    Group,
}

impl Kind {
    fn style(self) -> (Type, Tone) {
        match self {
            Kind::Band => (Type::STRONG, Tone::SECOND),
            Kind::Group => (Type::LEGEND, Tone::THIRD),
        }
    }
}

/// Paints the lead in its square, px.
pub type Lead<'a> = &'a dyn Fn(&Canvas, Rect);

/// Paints `text` from `x` on `baseline`, after `lead` when there is one. Returns where the
/// words end, px, for what follows on the line.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    kind: Kind,
    lead: Option<Lead>,
    text: &str,
    x: f64,
    baseline: f64,
    k: f64,
) -> f64 {
    draw_to(
        canvas,
        ui,
        fonts,
        kind,
        lead,
        text,
        (x, f64::INFINITY),
        baseline,
        k,
    )
}

/// How wide [`draw`] paints `text`, after a lead when `lead` is set, px.
pub fn width(fonts: &Fonts, kind: Kind, lead: bool, text: &str, k: f64) -> f64 {
    let words = fonts.at(kind.style().0, k);
    let lead = if lead {
        (LEAD + space::MARK_GAP) * k
    } else {
        0.0
    };
    lead + f64::from(words.measure(text))
}

/// [`draw`] between `left` and `right`, px: words that run past `right` end in an ellipsis.
#[allow(clippy::too_many_arguments)]
pub fn draw_to(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    kind: Kind,
    lead: Option<Lead>,
    text: &str,
    (left, right): (f64, f64),
    baseline: f64,
    k: f64,
) -> f64 {
    let (style, tone) = kind.style();
    let words = fonts.at(style, k);
    let mut x = left;
    if let Some(paint) = lead {
        let (side, cy) = (LEAD * k, baseline - words.size() * HALF_CAP);
        paint(
            canvas,
            Rect::from_xywh(x as f32, (cy - side / 2.0) as f32, side as f32, side as f32),
        );
        x += side + space::MARK_GAP * k;
    }
    let w = f64::from(words.measure(text));
    if x + w <= right {
        words.draw(canvas, text, x, baseline, ui.ink(tone));
    } else {
        words.draw_clipped(canvas, text, x, baseline, ui.ink(tone), right - x);
    }
    (x + w).min(right)
}
