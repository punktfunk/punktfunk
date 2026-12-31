//! A page that says one thing: a sentence, a line under it, and what a person can do next.
//!
//! A screen writes `Statement { sentence, line, Button { first: true, large: true, … } Button {
//! large: true, … } }`. It stands at the left of its page, or `middle` with a mark over it, as for
//! a host that sleeps. While the page waits for something, `loading` puts a spinner before the line.

use crate::render::{Look, Painted, Painter};
use crate::theme::{pitch, size, space, spinner, Fonts, Frame, Styled, Tone, Type, W};
use crate::view::prelude::*;
use crate::widgets::framed::HAIR;
use skia_safe::{Canvas, Rect};

/// Between the mark, the sentence, the line and the buttons, design units.
const MARK_GAP: f64 = 26.0;
const LINE_GAP: f64 = 16.0;
const BUTTON_GAP: f64 = 38.0;
/// Between two buttons: the first action keeps more air than two quiet ones.
const BESIDE: f64 = 28.0;

#[component]
pub(crate) fn Statement(
    sentence: String,
    line: Option<String>,
    /// How large the sentence is: [`Type::DISPLAY`] on a page of its own, [`Type::HERO`] in the
    /// room other things leave, [`Type::NAME`] under a mark.
    #[props(default = Type::DISPLAY)]
    style: Type,
    #[props(default)] middle: bool,
    #[props(default)] loading: bool,
    /// What it is about, over the sentence, `mark_size` on every side.
    mark: Option<Painted>,
    #[props(default = size::SHEET_MARK)] mark_size: f64,
    /// The buttons stand under each other, where a narrow screen has no room for all in a row.
    #[props(default)]
    stacked: bool,
    /// The buttons, in a row.
    children: Element,
) -> Element {
    rsx! {
        column { fill: true, max_width: size::STATEMENT_W, center: middle,
            if let Some(painter) = mark {
                paint { width: mark_size, height: mark_size, painter }
                column { height: MARK_GAP }
            }
            Words { words: sentence, style, tone: Tone::FULL, pitch: pitch::HEADLINE, middle }
            if let Some(line) = line {
                column { height: LINE_GAP }
                if middle && loading {
                    // The spinner and its words are one thing in the middle.
                    row { least: 0.0, gap: space::CONTROL_GAP, center: true,
                        paint { width: size::SPINNER, painter: Painted::new(Waits) }
                        text { style: Type::LEAD, tone: Tone::SECOND, "{line}" }
                    }
                } else {
                    row { fill: true, gap: space::CONTROL_GAP,
                        if loading {
                            paint { width: size::SPINNER, painter: Painted::new(Waits) }
                        }
                        Words { words: line, style: Type::LEAD, middle }
                    }
                }
            }
            column { height: BUTTON_GAP }
            if stacked {
                column { fill: true, gap: space::CONTROL_GAP, center: middle, {children} }
            } else {
                // As wide as the statement, so that a button in it knows where to give way.
                row { fill: true,
                    if middle {
                        column { grow: true }
                    }
                    row { least: 0.0, gap: BESIDE, center: true, {children} }
                    if middle {
                        column { grow: true }
                    }
                }
            }
        }
    }
}

/// A paragraph in its room, from the left or in the middle of it.
#[component]
pub(crate) fn Words(
    words: String,
    /// What stands there instead where `words` do not fit on one line, the longest first.
    #[props(default)]
    shorter: Vec<String>,
    style: Type,
    #[props(default = Tone::SECOND)] tone: Tone,
    /// From one line to the next, a share of the style's size.
    #[props(default = pitch::BODY)]
    pitch: f64,
    #[props(default)] middle: bool,
    /// What they are called on every page that shows them, as a picture is.
    flies_as: Option<String>,
    /// Of words whose place another node keeps for the way: what they are called there.
    lands_with: Option<String>,
) -> Element {
    rsx! {
        paint {
            fill: true,
            grow: true,
            least: 0.0,
            flies_as,
            lands_with,
            painter: Painted::new(Fitting::new(words, shorter, |words| Paragraph {
                words,
                style,
                tone,
                pitch,
                middle,
            })),
        }
    }
}

/// The first of these words that its room holds in one line, or the last. Only a painter knows its room, so
/// each of them is there before.
#[derive(PartialEq)]
pub(super) struct Fitting<P>(Vec<P>);

impl<P: Painter> Fitting<P> {
    pub(super) fn new(words: String, shorter: Vec<String>, of: impl Fn(String) -> P) -> Self {
        Fitting(std::iter::once(words).chain(shorter).map(of).collect())
    }

    /// The one for `room`, design units.
    fn first(&self, fonts: &Fonts, k: f64, room: Option<f32>) -> &P {
        let (last, longer) = self.0.split_last().expect("words");
        let most = f64::from(room.unwrap_or(f32::INFINITY)) + HAIR / k;
        let fits = |p: &&P| f64::from(p.measure(fonts, k, None).0) <= most;
        longer.iter().find(fits).unwrap_or(last)
    }
}

impl<P: Painter> Painter for Fitting<P> {
    fn is_words(&self) -> bool {
        true
    }

    fn says(&self, high: f64) -> Option<(String, Option<W>)> {
        match &self.0[..] {
            [one] => one.says(high),
            _ => None,
        }
    }

    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        self.first(fonts, k, width).measure(fonts, k, width)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let words = self.first(fonts, k, Some(look.room.width() / k as f32));
        words.paint(canvas, ui, fonts, rect, k, look);
    }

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
        let words = self.first(fonts, k, Some(own.0 / k as f32));
        words.paint_aloft(canvas, ui, fonts, rect, own, k, look);
    }
}

#[derive(PartialEq)]
struct Paragraph {
    words: String,
    style: Type,
    tone: Tone,
    pitch: f64,
    middle: bool,
}

impl Painter for Paragraph {
    fn is_words(&self) -> bool {
        true
    }

    fn says(&self, high: f64) -> Option<(String, Option<W>)> {
        let one = high < 1.5 * self.style.size * self.pitch;
        one.then(|| (self.words.clone(), Some(self.style.weight)))
    }

    fn paint_aloft(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        (wide, high): (f32, f32),
        k: f64,
        look: &Look,
    ) {
        let by = rect.height() / high.max(1.0);
        let (font, room) = (fonts.at(self.style, k), f64::from(rect.width() / by));
        canvas.save();
        canvas.translate((rect.left, rect.top));
        canvas.scale((by, by));
        // One line shows as much as has room by now. More of them keep the breaks that they have on the page.
        let one = self.says(f64::from(high) / k).is_some();
        if one && f64::from(font.measure(&self.words)) > room {
            let ink = ui.ink(self.tone);
            (font.pitch(self.pitch)).one_line(canvas, &self.words, ink, room);
        } else {
            let own = Rect::from_wh(wide, high);
            let look = Look { room: own, ..*look };
            self.paint(canvas, ui, fonts, own, k, &look);
        }
        canvas.restore();
    }

    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let ink = Frame::default().ink(self.tone);
        let font: Styled = fonts.at(self.style, k).pitch(self.pitch);
        match width {
            Some(w) => {
                let high = font.leading_height(&self.words, ink, f64::from(w) * k);
                (w, (high / k) as f32)
            }
            None => ((f64::from(font.measure(&self.words)) / k) as f32, 0.0),
        }
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (font, ink) = (fonts.at(self.style, k).pitch(self.pitch), ui.ink(self.tone));
        let (room, y) = (look.room, f64::from(rect.top));
        let wide = f64::from(room.width());
        match self.middle {
            true => font.centered(canvas, &self.words, ink, room.center_x().into(), y, wide),
            false => {
                font.leading(canvas, &self.words, ink, room.left.into(), y, wide);
            }
        }
    }
}

/// The spinner before a line that waits, in the middle of the line's height.
#[derive(PartialEq)]
struct Waits;

impl Painter for Waits {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let ink = Frame::default().ink(Tone::SECOND);
        let line =
            fonts
                .at(Type::LEAD, k)
                .pitch(pitch::BODY)
                .leading_height("A", ink, f64::INFINITY);
        (size::SPINNER as f32, (line / k) as f32)
    }

    fn reads_clock(&self, _: bool) -> bool {
        true
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, look: &Look) {
        let r = size::SPINNER / 2.0 * k;
        let (cx, cy) = (rect.center_x().into(), rect.center_y().into());
        spinner(canvas, ui, cx, cy, r, look.t);
    }
}
