//! The row of hints at a screen's foot. A pointer has no face buttons, so for one this is the button
//! bar: a press on a hint is its button.

use super::Hit;
use crate::glyphs::{hint_bar, hint_bar_size, hint_boxes, GlyphStyle, Hint};
use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter};
use crate::theme::{save_layer_alpha, Fonts, Frame};
use crate::view::prelude::*;
use skia_safe::{Canvas, Rect};

/// The bar. Hints that are wider than the room wrap onto more rows.
#[component]
pub(super) fn Legend(
    hints: Vec<Hint>,
    style: GlyphStyle,
    /// Design units.
    room: f64,
    /// It stands where a toast does, and leaves for one ([`Frame::foot`]).
    #[props(default)]
    yields: bool,
) -> Element {
    if hints.is_empty() {
        return rsx! {};
    }
    let keys: Vec<_> = hints.iter().map(|h| h.key).collect();
    let bar = Bar {
        hints,
        style,
        room,
        yields,
    };
    rsx! {
        paint {
            id: "legend",
            painter: Painted::new(bar),
            onpointer: move |e: Event<Touched>| {
                let touched = e.data();
                let on = touched.part.filter(|_| touched.kind == PointerKind::Press);
                if let Some(at) = on {
                    send(Hit::Key(keys[at]));
                }
            },
        }
    }
}

#[derive(PartialEq)]
struct Bar {
    hints: Vec<Hint>,
    style: GlyphStyle,
    room: f64,
    yields: bool,
}

impl Painter for Bar {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let (w, h) = hint_bar_size(fonts, &self.hints, self.style, self.room * k, k);
        ((w / k) as f32, (h / k) as f32)
    }

    fn parts(&self, fonts: &Fonts, k: f64, _: (f64, f64), _: &Look) -> Vec<Rect> {
        let all = hint_boxes(fonts, &self.hints, self.style, self.room * k, k);
        let by = 1.0 / k as f32;
        (all.into_iter())
            .map(|r| Rect::from_ltrb(r.left * by, r.top * by, r.right * by, r.bottom * by))
            .collect()
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let shown = if self.yields { ui.foot } else { 1.0 };
        if shown < 0.001 {
            return;
        }
        if shown < 1.0 {
            save_layer_alpha(canvas, None, shown);
        }
        let (x, foot, room) = (look.room.left, rect.bottom, self.room * k);
        let (hints, style) = (&self.hints, self.style);
        hint_bar(
            canvas,
            ui,
            fonts,
            hints,
            style,
            x.into(),
            foot.into(),
            room,
            k,
        );
        if shown < 1.0 {
            canvas.restore();
        }
    }
}
