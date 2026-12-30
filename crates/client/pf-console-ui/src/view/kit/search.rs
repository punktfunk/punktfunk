//! The search field in a row of filters: a pill with a magnifier, and the key that opens it at its
//! end. It is a button. While it is open a [`Field`](super::Field) that `finds` stands in its place.

use super::rows::{fitted, mark};
use crate::glyphs::{hint_row, hint_row_size, GlyphStyle, Hint, HintKey, WORDS_GAP};
use crate::icons::Icon;
use crate::render::{Look, Painted, Painter};
use crate::theme::{size, surface, Fonts, Frame, Tone, Type, W};
use crate::view::prelude::*;
use skia_safe::{Canvas, Rect};

/// The field's sides to what it holds, the magnifier and the air after it, design units.
pub(super) const PAD: f64 = 12.0;
pub(super) const LENS: f64 = 16.0;
pub(super) const LENS_AIR: f64 = 9.0;
/// How its words are set.
pub(super) const WORDS: Type = Type {
    size: Type::STRONG.size,
    weight: W::Medium,
};

#[component]
pub(crate) fn Search(
    /// What stands in it while nothing is searched for.
    hint: String,
    #[props(default)] text: String,
    /// The key that opens it, drawn as `glyphs` has it ([`Frame::glyphs`]).
    key_hint: Option<HintKey>,
    #[props(default = GlyphStyle::Letters)] glyphs: GlyphStyle,
    #[props(default = size::SEARCH_W)] width: f64,
    #[props(default)] off: bool,
    id: Option<String>,
    #[props(default)] autofocus: bool,
    onpress: EventHandler<()>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let spoken = if text.is_empty() { &hint } else { &text };
    rsx! {
        paint {
            id,
            width,
            autofocus,
            focusable: (!off).then_some(size::PILL_H / 2.0),
            outset: crate::theme::space::SEARCH_OUTSET,
            label: spoken.clone(),
            painter: Painted::new(Line { hint, text, key: key_hint, glyphs, off }),
            onactivate: move |_| onpress.call(()),
            onfocus: move |_| onfocus.iter().for_each(|f| f.call(())),
        }
    }
}

#[derive(PartialEq)]
struct Line {
    hint: String,
    text: String,
    key: Option<HintKey>,
    glyphs: GlyphStyle,
    off: bool,
}

impl Painter for Line {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), size::PILL_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let ink = |tone| ui.ink(if self.off { Tone::OFF } else { tone });
        surface::rest(canvas, ui, rect, size::PILL_H / 2.0, k);
        let cy = f64::from(rect.center_y());
        let x = f64::from(rect.left) + PAD * k;
        let lens = Icon(pf_client_core::lucide::SEARCH);
        mark(canvas, lens, x, cy, LENS, k, ink(Tone::SECOND));
        let mut end = f64::from(rect.right) - PAD * k;
        if let Some(key) = self.key.filter(|_| !self.off) {
            let key = [Hint::new(key, "")];
            let (w, h) = hint_row_size(fonts, &key, self.glyphs, k);
            // No words follow it, and so no air.
            let w = (w - WORDS_GAP * k).max(0.0);
            hint_row(
                canvas,
                ui,
                fonts,
                &key,
                self.glyphs,
                end - w,
                cy + h / 2.0,
                k,
            );
            end -= w + LENS_AIR * k;
        }
        let x = x + (LENS + LENS_AIR) * k;
        let (words, tone) = match self.text.is_empty() {
            true => (&self.hint, Tone::THIRD),
            false => (&self.text, Tone::TEXT),
        };
        fitted(
            canvas,
            &fonts.at(WORDS, k),
            words,
            x,
            cy,
            ink(tone),
            end - x,
        );
    }
}
