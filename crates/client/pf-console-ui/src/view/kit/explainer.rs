//! What the row in focus does: its name, and a sentence or two about it, at the right of a page of
//! rows. The page changes `title` as focus moves, and the words of the one before fade out under
//! the new ones.
//!
//! What a page knows of the row beyond that stands under the words, as its children: a
//! [`Pairs`](super::Pairs) of facts.

use super::statement::Words;
use crate::theme::{Tone, Type};
use crate::view::prelude::*;

/// Between the title and the words, and between those and what follows, design units.
const TITLE_GAP: f64 = 14.0;
const MORE_GAP: f64 = 24.0;

#[component]
pub(crate) fn Explainer(
    title: String,
    words: String,
    /// Under the rows, where the page is too narrow for a column: the words alone, and smaller.
    #[props(default)]
    foot: bool,
    children: Element,
) -> Element {
    let style = if foot { Type::BODY } else { Type::GUIDE };
    rsx! {
        column { id: "explainer", fill: true,
            for title in [title] {
                column {
                    key: "{title}",
                    fill: true,
                    enter: Enter::From(Absent::FADED),
                    exit: Absent::FADED,
                    if !foot {
                        text { style: Type::NAME, tone: Tone::FULL, "{title}" }
                        column { height: TITLE_GAP }
                    }
                    Words { words: words.clone(), style }
                    if !foot {
                        column { height: MORE_GAP }
                        {children.clone()}
                    }
                }
            }
        }
    }
}
