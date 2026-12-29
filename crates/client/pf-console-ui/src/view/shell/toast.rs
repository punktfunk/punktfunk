//! A toast: a line in the band at the foot of the screen that says what just happened, and goes by
//! itself. It takes the hint bar's place there.

use crate::anim::springs;
use crate::glyphs::hint_bar_mid;
use crate::render::{Look, Painted, Painter};
use crate::shell::{ToastKind, ToastMark, HINT_FOOT};
use crate::theme::{fill, size, Fonts, Frame, Type};
use crate::view::prelude::*;
use crate::widgets::{Lead, Look as Surface, Mark, Pill, Size, Tag};
use skia_safe::{Canvas, Color4f, PathBuilder, RRect, Rect};

/// Its height on one line, design units, and how far under its place it comes from.
const TOAST_H: f64 = size::TOAST_H;
const RISE: f64 = 12.0;
/// How its words are set, as [`Surface::Raised`] has them.
const WORDS: Type = Type::STRONG;

#[derive(Clone, PartialEq)]
pub(crate) struct Toast {
    pub(crate) text: String,
    pub(crate) kind: ToastKind,
    /// A player's number leads it in place of the kind's mark.
    pub(crate) tag: Option<u8>,
    /// When it was raised, which tells it from the one before it.
    pub(crate) at: f64,
    /// How much of it shows, 0–1: the bar has to leave before it, and it before the bar is back.
    pub(crate) shown: f64,
}

/// The toast, no wider than `room`, design units. Under Reduce Motion it stands in its place at once.
#[component]
pub(super) fn ToastLine(toast: Toast, room: f64, still: bool) -> Element {
    // The band is as far over the bar's middle as under it.
    let band = -2.0 * hint_bar_mid(-HINT_FOOT, 1.0);
    let foot = Pin {
        x: Align::Fill,
        y: Align::End,
        air: 0.0,
    };
    let comes = (!still).then_some(Enter::From(Absent {
        y: RISE,
        speed: {
            let (k, c) = springs::MODAL.kc();
            Speed::Spring(k, c)
        },
        ..Absent::FADED
    }));
    let Toast {
        text,
        kind,
        tag,
        at,
        shown,
    } = toast;
    rsx! {
        for at in [at] {
            column { key: "{at}", pin: foot, height: band, center: true, held: shown,
                column { grow: true }
                paint {
                    id: "toast",
                    enter: comes,
                    painter: Painted::new(Words { text: text.clone(), kind, tag, room }),
                }
                column { grow: true }
            }
        }
    }
}

#[derive(PartialEq)]
struct Words {
    text: String,
    kind: ToastKind,
    tag: Option<u8>,
    room: f64,
}

impl Words {
    fn pill<'a>(&'a self, paint: &'a dyn Fn(&Canvas, f64, f64)) -> Pill<'a> {
        let lead = match self.tag {
            Some(n) => Lead::Tag(Tag::player(n)),
            None => Lead::Mark(Mark::Paint(paint)),
        };
        Pill::new(Size::Own(TOAST_H), Surface::Raised, &self.text).lead(lead)
    }

    /// Its size, px, and where its second line starts, a byte index, in a text too wide for one.
    fn lay(&self, fonts: &Fonts, k: f64) -> ((f64, f64), Option<usize>) {
        let pill = self.pill(&|_, _, _| {});
        let (most, full) = (self.room * k, pill.measure(fonts, k));
        if full <= most {
            return ((full, pill.height(k)), None);
        }
        let words = |s: &str| f64::from(fonts.at(WORDS, k).measure(s));
        let chrome = full - words(&self.text);
        let at = toast_break(&self.text, most - chrome, words);
        let (one, two) = self.halves(at);
        let wide = (chrome + words(one).max(words(two))).min(most);
        ((wide, pill.height(k) + pitch(fonts, k)), Some(at))
    }

    fn halves(&self, at: usize) -> (&str, &str) {
        (&self.text[..at], self.text[at..].trim_start())
    }
}

/// From one line of a toast to the next, px.
fn pitch(fonts: &Fonts, k: f64) -> f64 {
    let size = fonts.at(WORDS, k).size();
    f64::from(fonts.font(WORDS.weight, size).metrics().0)
}

impl Painter for Words {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let ((w, h), _) = self.lay(fonts, k);
        ((w / k) as f32, (h / k) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        #[cfg(test)]
        crate::textprobe::part("over");
        let (tint, mark) = self.kind.look(ui);
        let paint = |c: &Canvas, cx: f64, cy: f64| draw_mark(c, mark, cx, cy, k, tint);
        let (pill, at) = (self.pill(&paint), look.room);
        pill.capsule(canvas, ui, rect, k);
        let Some(cut) = self.lay(fonts, k).1 else {
            return pill.content(canvas, ui, fonts, at, k);
        };
        let (one, two) = self.halves(cut);
        let row = |by: f64| {
            let (high, mid) = (TOAST_H * k, f64::from(at.center_y()) + by);
            let top = (mid - high / 2.0) as f32;
            Rect::from_xywh(at.left, top, at.width(), high as f32)
        };
        let half = pitch(fonts, k) / 2.0;
        Pill { label: one, ..pill }.content(canvas, ui, fonts, row(-half), k);
        // A lead that paints nothing starts the second line under the first.
        let none = |_: &Canvas, _: f64, _: f64| {};
        let second = Pill::new(Size::Own(TOAST_H), Surface::Raised, two);
        let second = second.lead(Lead::Mark(Mark::Paint(&none)));
        second.content(canvas, ui, fonts, row(half), k);
    }
}

/// Where a toast's first line ends, a byte index into `text`: after the last word that fits in
/// `room`, px, or inside a first word too wide to fit alone. `measure` is the text's width, px.
fn toast_break(text: &str, room: f64, measure: impl Fn(&str) -> f64) -> usize {
    let spaces = (text.char_indices()).filter(|&(i, c)| i > 0 && c.is_whitespace());
    let fits = |&i: &usize| measure(&text[..i]) <= room;
    if let Some(at) = spaces.map(|(i, _)| i).take_while(fits).last() {
        return at;
    }
    let ends = text.char_indices().map(|(i, c)| i + c.len_utf8());
    let first = text.chars().next().map_or(0, char::len_utf8);
    ends.take_while(fits).last().unwrap_or(first)
}

/// A kind's mark in a box of 18 design units.
fn draw_mark(canvas: &Canvas, mark: ToastMark, cx: f64, cy: f64, k: f64, ink: Color4f) {
    let mut p = fill(ink);
    match mark {
        ToastMark::Dot => {
            canvas.draw_circle((cx as f32, cy as f32), (4.0 * k) as f32, &p);
        }
        ToastMark::Check => {
            p.set_style(skia_safe::PaintStyle::Stroke);
            p.set_stroke_width((1.9 * k) as f32);
            p.set_stroke_cap(skia_safe::PaintCap::Round);
            p.set_stroke_join(skia_safe::PaintJoin::Round);
            let r = 6.0 * k;
            let mut path = PathBuilder::new();
            path.move_to(((cx - r) as f32, cy as f32));
            path.line_to(((cx - r * 0.25) as f32, (cy + r * 0.7) as f32));
            path.line_to(((cx + r) as f32, (cy - r * 0.7) as f32));
            canvas.draw_path(&path.detach(), &p);
        }
        ToastMark::Bang => {
            // Stem and dot, not a text "!": at 0.75× k a font's is two pixels and vanishes.
            let (r, w) = (6.4 * k, 2.2 * k);
            let (left, top) = ((cx - w / 2.0) as f32, (cy - r) as f32);
            let stem = Rect::from_xywh(left, top, w as f32, (r * 1.35) as f32);
            let round = (w / 2.0) as f32;
            canvas.draw_rrect(RRect::new_rect_xy(stem, round, round), &p);
            canvas.draw_circle((cx as f32, (cy + r * 0.72) as f32), (w * 0.62) as f32, &p);
        }
    }
}
