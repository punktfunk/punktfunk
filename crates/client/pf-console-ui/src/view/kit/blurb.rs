//! What a screen says over its rows, in small print on the form column.
//!
//! In a room too low for the keyboard of an open field the air under the words goes first, then the
//! words where they yield, and only then do the keys shrink.

use crate::theme::{Tone, Type};
use crate::view::prelude::*;
use crate::widgets::{BLURB_GAP, BLURB_TOP, ROW_MAX_W};

#[component]
pub(crate) fn Blurb(
    words: String,
    /// The words fade out where the screen has too little room for them.
    #[props(default)]
    yields: bool,
) -> Element {
    rsx! {
        column { fill: true, edge: true, center: true, yields,
            column { height: BLURB_TOP }
            column { fill: true, max_width: ROW_MAX_W,
                text { style: Type::CAPTION, tone: Tone::THIRD, "{words}" }
            }
            column { height: BLURB_GAP, yields: true }
        }
    }
}
