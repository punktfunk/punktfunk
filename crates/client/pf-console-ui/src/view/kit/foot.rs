//! The line under a list that explains the row with focus, or the whole screen.
//!
//! It is as high as its words need, so the list over it ends higher where they take a second line. It
//! goes up with the keyboard of an open field, and stands under the list there too.

use crate::render::{Look, Painted, Painter};
use crate::theme::{Fonts, Frame};
use crate::view::prelude::*;
use crate::widgets::{self, FOOT_DETAIL_H, ROW_MAX_W, TRAY_LEAD};
use skia_safe::{Canvas, Rect};

/// How far in from the rows' left side the line starts, as their labels do.
const INSET: f64 = 16.0;

/// Last in the screen's column but for a keyboard.
#[component]
pub(crate) fn Foot(
    /// What it says, over the shell's tray. Without it this is the room of the line that the shell
    /// draws from [`ScreenState::foot`](crate::screens::ScreenState::foot).
    words: Option<String>,
    /// The icon of the row it explains, before the words.
    mark: Option<&'static str>,
    /// The rows run on under the tray, which starts before the words. The list rests clear of it.
    #[props(default)]
    under: bool,
) -> Element {
    let Some(words) = words else {
        return rsx! { column { height: FOOT_DETAIL_H } };
    };
    rsx! {
        if under {
            column { height: TRAY_LEAD }
        }
        // It glides with the keyboard. Other words are another line, which is in its place at once.
        for words in [words] {
            column { key: "{words}", fill: true, edge: true, center: true, over: true, glides: true,
                paint { fill: true, max_width: ROW_MAX_W, painter: Painted::new(Line { words, mark }) }
            }
        }
    }
}

#[derive(PartialEq)]
struct Line {
    words: String,
    mark: Option<&'static str>,
}

impl Line {
    fn foot(&self) -> widgets::Foot<'_> {
        widgets::Foot {
            detail: Some(&self.words),
            mark: self.mark,
            ..widgets::Foot::default()
        }
    }
}

impl Painter for Line {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let width = width.unwrap_or(ROW_MAX_W as f32);
        let span = (INSET * k, f64::from(width) * k);
        // Of a frame it takes the ink, which measures nothing.
        let high = (self.foot()).detail_band(&Frame::default(), fonts, span, k);
        (width, (high / k) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (left, right) = (f64::from(look.room.left), f64::from(look.room.right));
        (self.foot()).paint(canvas, ui, fonts, rect, (left + INSET * k, right), k);
    }
}
