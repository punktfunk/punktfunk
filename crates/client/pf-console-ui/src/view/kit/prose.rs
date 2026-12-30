//! Text to read: passages one under the other, wrapped to the screen's margins. A step up or down
//! scrolls by lines and one to the side by what shows, and nothing in it takes focus.
//!
//! A host's licences run to 14 000 lines. So all of a text is one node, which wraps it once for a
//! width and draws only the lines that show.

use crate::render::{Look, Painted, Painter};
use crate::screens::licenses::wrap;
use crate::theme::{Fonts, Frame, Tone, Type};
use crate::view::prelude::*;
use crate::widgets::TRAY_LEAD;
use skia_safe::{Canvas, Rect};
use std::cell::{Ref, RefCell};

/// A line's height in sizes of its words, and how far down in it their baseline is.
const LEADING: f64 = 1.45;
const BASELINE: f64 = 0.72;

/// Words in one style. Their line breaks stay, and no words at all are an empty line.
#[derive(Clone, PartialEq)]
pub(crate) struct Passage {
    pub(crate) words: String,
    pub(crate) style: Type,
    pub(crate) tone: Tone,
}

/// The text, in all the room its screen leaves. It runs on under the shell's trays.
#[component]
pub(crate) fn Prose(passages: Vec<Passage>) -> Element {
    rsx! {
        scroll { grow: true, edge: true, under: TRAY_LEAD, lines: Type::BODY.size * LEADING,
            paint {
                fill: true,
                painter: Painted::new(Text { passages, laid: RefCell::default() }),
            }
        }
    }
}

struct Text {
    passages: Vec<Passage>,
    /// How `passages` were wrapped last: work that is not done again, and nothing of its own.
    laid: RefCell<Laid>,
}

impl PartialEq for Text {
    fn eq(&self, other: &Text) -> bool {
        self.passages == other.passages
    }
}

#[derive(Default)]
struct Laid {
    /// The width, the scale and how many faces the fonts had.
    to: (f64, f64, usize),
    lines: Vec<Line>,
    high: f64,
}

struct Line {
    words: String,
    /// The passage it is of.
    of: usize,
    top: f64,
}

impl Passage {
    fn line(&self, k: f64) -> f64 {
        self.style.size * LEADING * k
    }
}

impl Text {
    /// Its lines, `wide` px each at most.
    fn laid(&self, fonts: &Fonts, wide: f64, k: f64) -> Ref<'_, Laid> {
        let to = (wide, k, fonts.faces());
        let was = self.laid.borrow().to;
        if (was.0 - wide).abs() > 0.01 || (was.1, was.2) != (to.1, to.2) {
            let (mut lines, mut high) = (Vec::new(), 0.0);
            for (of, p) in self.passages.iter().enumerate() {
                let font = fonts.at(p.style, k);
                let empty = p.words.is_empty().then_some("");
                let whole = p.words.lines().map(str::trim_end).chain(empty);
                for words in whole.flat_map(|l| wrap(l, wide as f32, |s| font.measure(s))) {
                    lines.push(Line {
                        words,
                        of,
                        top: high,
                    });
                    high += p.line(k);
                }
            }
            *self.laid.borrow_mut() = Laid { to, lines, high };
        }
        self.laid.borrow()
    }
}

impl Painter for Text {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let Some(w) = width else {
            return (0.0, 0.0);
        };
        let high = self.laid(fonts, f64::from(w) * k, k).high;
        (w, (high / k) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let laid = self.laid(fonts, look.room.width().into(), k);
        let shows = canvas.local_clip_bounds().unwrap_or(rect);
        let top = |l: &Line| f64::from(rect.top) + l.top;
        let over = (laid.lines).partition_point(|l| top(l) < f64::from(shows.top));
        let on = laid.lines[over.saturating_sub(1)..].iter();
        for line in on.take_while(|l| top(l) < f64::from(shows.bottom)) {
            let p = &self.passages[line.of];
            let (x, y) = (look.room.left.into(), top(line) + BASELINE * p.line(k));
            (fonts.at(p.style, k)).draw(canvas, &line.words, x, y, ui.ink(p.tone));
        }
    }
}
