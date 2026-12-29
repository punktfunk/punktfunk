//! Facts about one thing, as words. [`Facts`] sets them on one line with a dot between them,
//! [`Pairs`] under each other, each after what it is called.

use super::rows::fitted;
use crate::render::{Look, Painted, Painter};
use crate::theme::{fill, size, Fonts, Frame, Tone, Type, W};
use crate::view::prelude::*;
use skia_safe::{Canvas, Rect};

/// The dot between two facts, and the air on either side of it, design units.
const DOT: f64 = 3.0;
const DOT_AIR: f64 = 9.0;
/// A line of facts, and a pair, from one middle to the next.
const LINE_H: f64 = 20.0;
const PAIR_H: f64 = 18.0;
const PAIR_GAP: f64 = 9.0;
/// Between what a fact is called and the fact.
const LABEL_GAP: f64 = 16.0;
/// A fact that stands after what it is called.
const FACT: Type = Type {
    size: Type::BODY.size,
    weight: W::Medium,
};

/// One line of facts, as wide as they are. In less room the last ones go first, each as a whole.
#[component]
pub(crate) fn Facts(
    facts: Vec<String>,
    #[props(default = Type::VALUE)] style: Type,
    #[props(default = Tone::SECOND)] tone: Tone,
) -> Element {
    rsx! {
        paint { least: 0.0, painter: Painted::new(Line { facts, style, tone }) }
    }
}

#[derive(PartialEq)]
struct Line {
    facts: Vec<String>,
    style: Type,
    tone: Tone,
}

impl Painter for Line {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let words = fonts.at(self.style, k);
        let all: f64 = self
            .facts
            .iter()
            .map(|f| f64::from(words.measure(f)) / k)
            .sum();
        let dots = self.facts.len().saturating_sub(1) as f64 * (DOT + 2.0 * DOT_AIR);
        ((all + dots) as f32, LINE_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let words = fonts.at(self.style, k);
        let ink = ui.ink(self.tone);
        let (cy, end) = (f64::from(rect.center_y()), f64::from(look.room.right));
        let mut x = f64::from(look.room.left);
        for (i, fact) in self.facts.iter().enumerate() {
            let w = f64::from(words.measure(fact));
            if i > 0 {
                let from = x + (DOT + 2.0 * DOT_AIR) * k;
                if from + w > end + 0.5 {
                    return;
                }
                let dot = ((x + (DOT_AIR + DOT / 2.0) * k) as f32, cy as f32);
                canvas.draw_circle(dot, (DOT / 2.0 * k) as f32, &fill(ui.ink(Tone::THIRD)));
                x = from;
            }
            fitted(canvas, &words, fact, x, cy, ink, end - x);
            x += w;
        }
    }
}

/// Facts under each other: what each is called in a column of [`size::PAIR_LABEL_W`], then the fact.
#[component]
pub(crate) fn Pairs(pairs: Vec<(String, String)>) -> Element {
    rsx! {
        paint { fill: true, painter: Painted::new(Table { pairs }) }
    }
}

#[derive(PartialEq)]
struct Table {
    pairs: Vec<(String, String)>,
}

impl Painter for Table {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        let n = self.pairs.len() as f64;
        let h = (n * (PAIR_H + PAIR_GAP) - PAIR_GAP).max(0.0);
        (width.unwrap_or(0.0), h as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (label, fact) = (fonts.at(Type::BODY, k), fonts.at(FACT, k));
        let left = f64::from(rect.left);
        let x = left + (size::PAIR_LABEL_W + LABEL_GAP) * k;
        for (i, (name, value)) in self.pairs.iter().enumerate() {
            let at = i as f64 * (PAIR_H + PAIR_GAP) + PAIR_H / 2.0;
            let cy = f64::from(rect.top) + at * k;
            let wide = size::PAIR_LABEL_W * k;
            fitted(canvas, &label, name, left, cy, ui.ink(Tone::THIRD), wide);
            let room = f64::from(rect.right) - x;
            fitted(canvas, &fact, value, x, cy, ui.ink(Tone::TEXT), room);
        }
    }
}
