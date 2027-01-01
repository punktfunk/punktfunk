//! The line under a form: what the screen waits for, or why the last try was refused.
//!
//! Its room is there while it says nothing, so what stands under it does not move once it does. A
//! long one breaks and takes as many lines as it needs.

use crate::render::{Look, Painted, Painter};
use crate::theme::{pitch, spinner, surface, Fonts, Frame, Tone, Type, ERROR};
use crate::view::prelude::*;
use skia_safe::{Canvas, Rect};

/// The spinner's radius, and between it and the words.
const TURNS: f64 = 7.0;
const TURNS_GAP: f64 = 10.0;

#[component]
pub(crate) fn Status(
    /// What is yet to come, beside a spinner. The error is not shown with it.
    #[props(default)]
    waits: Option<&'static str>,
    error: Option<String>,
) -> Element {
    rsx! {
        paint { fill: true, painter: Painted::new(Line { waits, error }) }
    }
}

#[derive(PartialEq)]
struct Line {
    waits: Option<&'static str>,
    error: Option<String>,
}

impl Line {
    /// The words, and how far from the left they start, px.
    fn words(&self, k: f64) -> (&str, f64) {
        match self.waits {
            Some(waits) => (waits, (2.0 * TURNS + TURNS_GAP) * k),
            None => (self.error.as_deref().unwrap_or_default(), 0.0),
        }
    }
}

impl Painter for Line {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let Some(w) = width else {
            return (0.0, 0.0);
        };
        let (words, left) = self.words(k);
        let font = fonts.at(Type::BODY, k).pitch(pitch::BODY);
        // An empty line is as high as one with words.
        let words = if words.is_empty() { " " } else { words };
        let high = font.leading_height(words, ERROR, f64::from(w) * k - left) / k;
        (w, high as f32)
    }

    fn reads_clock(&self, _: bool) -> bool {
        self.waits.is_some()
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (words, left) = self.words(k);
        let (x, y) = (f64::from(rect.left), f64::from(rect.top));
        let mut ink = surface::danger(ui);
        if self.waits.is_some() {
            ink = ui.ink(Tone::SECOND);
            let middle = y + Type::BODY.size * pitch::BODY * k / 2.0;
            spinner(canvas, ui, x + TURNS * k, middle, TURNS * k, look.t);
        }
        let font = fonts.at(Type::BODY, k).pitch(pitch::BODY);
        font.leading(
            canvas,
            words,
            ink,
            x + left,
            y,
            f64::from(rect.width()) - left,
        );
    }
}
