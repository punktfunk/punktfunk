//! Facts about one thing, as words. [`Facts`] sets them on one line with a dot between them,
//! [`Pairs`] under each other, each after what it is called.

use super::rows::fitted;
use crate::render::{Look, Painted, Painter};
use crate::theme::{size, Fonts, Frame, Styled, Tone, Type, W};
use crate::view::prelude::*;
use crate::widgets::framed::{draw_facts, facts_width, LEADING};
use skia_safe::{Canvas, Rect};

/// The layout may give a line a hair less than it asked for, px.
const HAIR: f64 = 0.5;
/// A pair, and the space to the next one, design units.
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

impl Line {
    /// The facts that have room as a whole, and the first one in any case.
    fn shown(&self, fonts: &Fonts, room: f64, k: f64) -> &[String] {
        let fits = |n: &usize| facts_width(fonts, &self.facts[..*n], self.style, k) <= room;
        let n = (2..=self.facts.len()).rev().find(fits).unwrap_or(1);
        &self.facts[..n.min(self.facts.len())]
    }
}

impl Painter for Line {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let wide = facts_width(fonts, &self.facts, self.style, k) / k;
        (wide as f32, (self.style.size * LEADING) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let at = (f64::from(look.room.left), f64::from(rect.center_y()));
        let room = f64::from(look.room.width()) + HAIR;
        let (facts, ink) = (self.shown(fonts, room, k), ui.ink(self.tone));
        draw_facts(canvas, fonts, facts, self.style, ink, at, room, k);
    }
}

/// Facts under each other: what each is called in a column, then the fact. The column is
/// [`size::PAIR_LABEL_W`] wide, and wider for a longer name as far as every fact still has its room.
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
        let longest = |font: &Styled, of: fn(&(String, String)) -> &String| {
            let each = self.pairs.iter().map(|pair| font.measure(of(pair)));
            f64::from(each.fold(0.0, f32::max))
        };
        let (gap, least) = (LABEL_GAP * k, size::PAIR_LABEL_W * k);
        let free = f64::from(rect.width()) - HAIR - gap - longest(&fact, |(_, value)| value);
        let wide = longest(&label, |(name, _)| name).min(free).max(least);
        let x = left + wide + gap;
        for (i, (name, value)) in self.pairs.iter().enumerate() {
            let at = i as f64 * (PAIR_H + PAIR_GAP) + PAIR_H / 2.0;
            let cy = f64::from(rect.top) + at * k;
            fitted(canvas, &label, name, left, cy, ui.ink(Tone::THIRD), wide);
            let room = f64::from(rect.right) - x;
            fitted(canvas, &fact, value, x, cy, ui.ink(Tone::TEXT), room);
        }
    }
}
