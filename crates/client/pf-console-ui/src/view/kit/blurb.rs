//! What a screen says over its rows, in small print on the form column.
//!
//! It yields: in a room too low for the keyboard of an open field the air under the words goes
//! first, then the words fade out, and only then do the keys shrink.

use crate::theme::{Tone, Type};
use crate::view::prelude::*;
use crate::widgets::{BLURB_GAP, BLURB_TOP, ROW_MAX_W};

#[component]
pub(crate) fn Blurb(words: String) -> Element {
    rsx! {
        column { fill: true, edge: true, center: true, yields: true,
            column { height: BLURB_TOP }
            column { fill: true, max_width: ROW_MAX_W,
                text { style: Type::CAPTION, tone: Tone::THIRD, "{words}" }
            }
            column { height: BLURB_GAP, yields: true }
        }
    }
}
