//! The line under a form: what the screen waits for, or why the last try was refused.
//!
//! Its room is there while it says nothing, so no row moves once it does. It stands on the keyboard
//! of an open field, and rises and goes down with that.

use crate::render::{Look, Painted, Painter};
use crate::theme::{spinner, Fonts, Frame, Tone, Type, ERROR};
use crate::view::prelude::*;
use skia_safe::{Canvas, Rect};

/// Its room, and the air over the words.
const HEIGHT: f64 = 34.0;
const AIR: f64 = 6.0;

#[component]
pub(crate) fn Status(
    /// What is yet to come, beside a spinner. The error is not shown with it.
    #[props(default)]
    waits: Option<&'static str>,
    error: Option<String>,
    /// It fades out where the screen has too little room for it.
    #[props(default)]
    yields: bool,
) -> Element {
    rsx! {
        column { fill: true, height: HEIGHT, yields, glides: true,
            paint { fill: true, height: HEIGHT, painter: Painted::new(Line { waits, error }) }
        }
    }
}

#[derive(PartialEq)]
struct Line {
    waits: Option<&'static str>,
    error: Option<String>,
}

impl Painter for Line {
    /// It fills its room.
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn reads_clock(&self, _: bool) -> bool {
        self.waits.is_some()
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (cx, w) = (f64::from(rect.center_x()), f64::from(rect.width()));
        let top = f64::from(rect.top) + AIR * k;
        let words = fonts.at(Type::CAPTION, k);
        let Some(waits) = self.waits else {
            if let Some(why) = &self.error {
                words.centered(canvas, why, ERROR, cx, top, w * 0.8);
            }
            return;
        };
        // Spinner, gap and words centred as one line.
        let (r, gap) = (7.0 * k, 10.0 * k);
        let own = f64::from(words.measure(waits));
        let left = cx - (2.0 * r + gap + own) / 2.0;
        spinner(canvas, ui, left + r, top + 8.0 * k, r, look.t);
        let middle = left + 2.0 * r + gap + own / 2.0;
        words.centered(canvas, waits, ui.ink(Tone::THIRD), middle, top, w * 0.6);
    }
}
