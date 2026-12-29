//! The words over a card, or over a group of rows in a sheet. They stand on the text edge of the
//! rows under them.

use super::rows::{SHEET_PAD, TEXT_EDGE};
use crate::theme::{space, Tone, Type};
use crate::view::prelude::*;

/// Over and under the words of a group in a sheet, design units.
const GROUP_AIR: [f64; 2] = [20.0, 8.0];

#[component]
pub(crate) fn Heading(
    words: String,
    /// It stands between the rows of a sheet, on the edge of their marks, and not over a card.
    #[props(default)]
    inside: bool,
) -> Element {
    let (over, under, edge, style) = match inside {
        true => (GROUP_AIR[0], GROUP_AIR[1], SHEET_PAD, Type::NOTE),
        false => (0.0, space::CONTROL_GAP, TEXT_EDGE, Type::HEAD),
    };
    rsx! {
        column { fill: true,
            column { height: over }
            row { fill: true,
                column { width: edge }
                text { style, tone: Tone::THIRD, grow: true, "{words}" }
            }
            column { height: under }
        }
    }
}
