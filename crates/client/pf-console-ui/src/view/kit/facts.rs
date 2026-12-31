//! Facts about one thing, as words. [`Facts`] sets them on one line with a dot between them,
//! [`Pairs`] under each other, each after what it is called.

use super::rows::{broken, fitted};
use crate::render::{Look, Painted, Painter};
use crate::theme::{size, Fonts, Frame, Styled, Tone, Type, W};
use crate::view::prelude::*;
use crate::widgets::framed::{draw_facts, drawn_facts, facts_width, HAIR, LEADING};
use skia_safe::{Canvas, Rect};

/// A line of a pair, and the space to the next pair, design units.
const PAIR_H: f64 = 18.0;
const PAIR_GAP: f64 = 9.0;
/// Between what a fact is called and the fact.
const LABEL_GAP: f64 = 16.0;
/// The most lines that a pair takes.
const LINES: usize = 3;
/// A fact that stands after what it is called.
const FACT: Type = Type {
    size: Type::BODY.size,
    weight: W::Medium,
};

/// One line of facts, as wide as they are. In less room the last ones go first, each as a whole, and where
/// not even the first has room there is no line. One that flies to another page has all of its room, which
/// each page's own facts then have on the way.
#[component]
pub(crate) fn Facts(
    facts: Vec<String>,
    #[props(default = Type::VALUE)] style: Type,
    #[props(default = Tone::SECOND)] tone: Tone,
    /// What the line is called on every page that shows it, as a picture is.
    flies_as: Option<String>,
) -> Element {
    rsx! {
        paint {
            fill: flies_as.is_some(),
            least: 0.0,
            crossfades: true,
            flies_as,
            painter: Painted::new(Line { facts, style, tone }),
        }
    }
}

#[derive(PartialEq)]
pub(super) struct Line {
    pub(super) facts: Vec<String>,
    pub(super) style: Type,
    pub(super) tone: Tone,
}

impl Painter for Line {
    fn is_words(&self) -> bool {
        true
    }

    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let wide = facts_width(fonts, &self.facts, self.style, k) / k;
        let room = width.map_or(f64::INFINITY, |w| f64::from(w) * k);
        // One that is given no facts keeps the place of those that come.
        let none = drawn_facts(fonts, &self.facts, self.style, room, k).is_empty();
        let high = match none && !self.facts.is_empty() {
            true => 0.0,
            false => self.style.size * LEADING,
        };
        (wide as f32, high as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let at = (f64::from(look.room.left), f64::from(rect.center_y()));
        let (room, ink) = (f64::from(look.room.width()), ui.ink(self.tone));
        draw_facts(canvas, fonts, &self.facts, self.style, ink, at, room, k);
    }
}

/// Facts under each other: what each is called in a column, then the fact. The column is
/// [`size::PAIR_LABEL_W`] wide, and wider for a longer name as far as every fact still has its room.
/// Where both have none, the column has about half, as the longest word of either needs it, and the two
/// go on over more lines.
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

impl Table {
    /// The room of the names in `room` px, and each pair in its lines.
    fn laid(&self, fonts: &Fonts, room: f64, k: f64) -> (f64, Vec<[Vec<String>; 2]>) {
        let (label, fact) = (fonts.at(Type::BODY, k), fonts.at(FACT, k));
        let longest = |font: &Styled, of: fn(&(String, String)) -> &String| {
            let each = self.pairs.iter().map(|pair| font.measure(of(pair)));
            f64::from(each.fold(0.0, f32::max))
        };
        let all = room - HAIR - LABEL_GAP * k;
        let word = |font: &Styled, of: fn(&(String, String)) -> &String| {
            let each = self
                .pairs
                .iter()
                .flat_map(|pair| of(pair).split_inclusive([' ', '-']));
            f64::from(each.map(|w| font.measure(w.trim_end())).fold(0.0, f32::max))
        };
        let half = (all / 2.0).max(word(&label, |(name, _)| name));
        let half = half.min(all - word(&fact, |(_, value)| value));
        let free = (all - longest(&fact, |(_, value)| value)).max(half);
        let least = (size::PAIR_LABEL_W * k).min(half);
        let wide = longest(&label, |(name, _)| name).min(free).max(least);
        let lines = self.pairs.iter().map(|(name, value)| {
            let name = broken(&label, name, wide, LINES);
            [name, broken(&fact, value, all - wide, LINES)]
        });
        (wide, lines.collect())
    }
}

impl Painter for Table {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let wide = width.unwrap_or(0.0);
        let (_, pairs) = self.laid(fonts, f64::from(wide) * k, k);
        let lines: usize = pairs.iter().map(|[a, b]| a.len().max(b.len())).sum();
        let gaps = pairs.len().saturating_sub(1) as f64 * PAIR_GAP;
        (wide, (lines as f64 * PAIR_H + gaps) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (label, fact) = (fonts.at(Type::BODY, k), fonts.at(FACT, k));
        let (left, right) = (f64::from(rect.left), f64::from(rect.right));
        let (wide, pairs) = self.laid(fonts, right - left, k);
        let x = left + wide + LABEL_GAP * k;
        let mut top = f64::from(rect.top);
        for [name, value] in &pairs {
            let mid = |i: usize| top + (i as f64 + 0.5) * PAIR_H * k;
            for (i, line) in name.iter().enumerate() {
                let ink = ui.ink(Tone::THIRD);
                fitted(canvas, &label, line, left, mid(i), ink, wide + HAIR);
            }
            for (i, line) in value.iter().enumerate() {
                fitted(
                    canvas,
                    &fact,
                    line,
                    x,
                    mid(i),
                    ui.ink(Tone::TEXT),
                    right - x,
                );
            }
            top += (name.len().max(value.len()) as f64 * PAIR_H + PAIR_GAP) * k;
        }
    }
}
