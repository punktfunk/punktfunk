//! The name and the line of facts of a title in focus, on their way to its page and back.
//!
//! A cover draws its words itself, as they change places while it opens. Here each has a node of its own
//! that stands where the words do and draws nothing there ([`Silent`]). From page to page it is what
//! flies, and the cover leaves out what is in the air ([`Lends`]).

use super::cover::wide_key;
use super::facts::Line;
use super::page::Logo;
use super::statement::Fitting;
use crate::art::pictures::Named;
use crate::render::{Align, Lends, Look, Painted, Painter, Pin};
use crate::theme::{pitch, space, Fonts, Frame, Tone, Type, HALF_CAP, W};
use crate::view::prelude::*;
use crate::widgets::framed::{logo_room, Framed, Words, LEADING};
use skia_safe::{Canvas, Rect};
use std::rc::Rc;

/// [`Lends`] by the key of the title's cover.
pub(super) fn lends(cover: &str) -> Lends {
    let [name, line] = ["name", "line"].map(|of| format!("{cover}, {of}"));
    Lends([name, line, wide_key(cover)])
}

/// How high a line of a cover's words is, design units.
fn high(style: Type) -> f64 {
    style.size * LEADING
}

/// How high [`Name`] is: a share of its size that the page of a title has too. On the way its height says
/// how large its type is.
fn name_high(style: Type) -> f64 {
    style.size * pitch::HEADLINE
}

/// The words of a cover `height` high, which stand as [`Framed`] draws them once nothing of it moves.
#[component]
pub(super) fn OnCover(framed: Rc<Framed>, height: f64, keys: Lends) -> Element {
    let says = framed.words != Words::Never;
    let (inset, under) = (space::CARD_INSET, height + space::COVER_WORDS);
    let text = |style, dark| {
        let words = framed.name.clone();
        Painted::new(Silent(Name { words, style, dark }))
    };
    // Each with its foot, how far it is from the cover's sides, and whether it has all of the width.
    let wide = framed.wide.as_ref().filter(|_| framed.open);
    let name = match wide.map(|w| &w.name) {
        Some(Named::Logo(Some(logo))) => {
            let logo = Logo(logo.clone(), logo_room(height));
            Some((Painted::new(Silent(logo)), height - inset, inset, false))
        }
        Some(Named::Set) => {
            let style = Type::SECTION;
            let foot = height - inset + name_high(style) / 2.0 - style.size * HALF_CAP;
            Some((text(style, true), foot, inset, true))
        }
        Some(Named::Logo(None) | Named::Drawn) => None,
        None => says.then(|| {
            let style = Type::STRONG;
            let foot = under + (high(style) + name_high(style)) / 2.0;
            (text(style, false), foot, 0.0, true)
        }),
    };
    let (style, down) = match framed.open {
        true => (Type::BODY, 0.0),
        false => (Type::FINE, high(Type::STRONG) + space::LINE_GAP),
    };
    let line = (says && !framed.facts.is_empty()).then(|| {
        let (facts, tone) = (framed.facts.clone(), Tone::SECOND);
        let line = Silent(Line { facts, style, tone });
        (Painted::new(line), under + down + high(style), 0.0, true)
    });
    let pin = Pin {
        x: Align::Fill,
        y: Align::Start,
        air: 0.0,
    };
    let each = keys.0.into_iter().zip([name, line]);
    rsx! {
        for (key, (painter, foot, inset, fills)) in each.filter_map(|(key, w)| Some((key, w?))) {
            column { key: "{key}", pin,
                row { fill: true,
                    column { width: inset }
                    column { grow: true, least: 0.0, height: foot,
                        column { grow: true }
                        row { fill: true,
                            paint { grow: fills, least: 0.0, flies_as: key, painter }
                        }
                    }
                    column { width: inset }
                }
            }
        }
    }
}

/// `words`, or the first of the `shorter` ones with room, in the first line of a paragraph in the middle of
/// a page, where that shows them.
#[component]
pub(super) fn InMiddle(
    words: String,
    shorter: Vec<String>,
    style: Type,
    flies_as: String,
) -> Element {
    let pin = Pin {
        x: Align::Middle,
        y: Align::Start,
        air: 0.0,
    };
    rsx! {
        column { pin,
            column { height: (style.size * pitch::BODY - name_high(style)) / 2.0 }
            paint {
                flies_as,
                painter: Painted::new(Silent(Fitting::new(words, shorter, |words| Name {
                    words,
                    style,
                    dark: false,
                }))),
            }
        }
    }
}

/// `P` in the air. In its page it only has its place.
#[derive(PartialEq)]
struct Silent<P>(P);

impl<P: Painter> Painter for Silent<P> {
    /// It draws nothing there, so it needs no layer while its cover arrives.
    fn fades(&self) -> bool {
        true
    }

    fn is_words(&self) -> bool {
        self.0.is_words()
    }

    fn says(&self, high: f64) -> Option<(String, Option<W>)> {
        self.0.says(high)
    }

    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        self.0.measure(fonts, k, width)
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, _: &Look) {}

    fn paint_aloft(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        own: (f32, f32),
        k: f64,
        look: &Look,
    ) {
        self.0.paint_aloft(canvas, ui, fonts, rect, own, k, look);
    }
}

/// A title's name in one line, on what is `dark` on every palette or on the page.
#[derive(PartialEq)]
struct Name {
    words: String,
    style: Type,
    dark: bool,
}

impl Painter for Name {
    fn is_words(&self) -> bool {
        true
    }

    fn says(&self, _: f64) -> Option<(String, Option<W>)> {
        Some((self.words.clone(), Some(self.style.weight)))
    }

    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let wide = f64::from(fonts.at(self.style, k).measure(&self.words)) / k;
        (wide as f32, name_high(self.style) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let own = (rect.width(), rect.height());
        self.paint_aloft(canvas, ui, fonts, rect, own, k, look);
    }

    fn paint_aloft(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        (_, high): (f32, f32),
        k: f64,
        _: &Look,
    ) {
        let light = ui.on_dark().filter(|_| self.dark);
        let ink = light.as_ref().unwrap_or(ui).ink(Tone::FULL);
        let by = rect.height() / high.max(1.0);
        let font = fonts.at(self.style, k);
        let base = f64::from(high) / 2.0 + font.size() * HALF_CAP;
        canvas.save();
        canvas.translate((rect.left, rect.top));
        canvas.scale((by, by));
        // The layout may give it a hair less than it measured.
        let room = f64::from(rect.width() / by) + 0.5;
        font.draw_clipped(canvas, &self.words, 0.0, base, ink, room);
        canvas.restore();
    }
}
