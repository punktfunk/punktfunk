//! A sheet that asks: its title, a sentence or two where the title does not say it all, and a row for
//! each answer. The screen under it hears of an answer by its place.

use super::rows::{Row, ROW_PAD};
use super::sheet::Sheet;
use crate::icons;
use crate::theme::{size, space, Tone, Type};
use crate::view::prelude::*;
use crate::widgets::sheet::Shape;
use crate::widgets::RowSpec;

/// Between the words and the first row, design units.
const WORDS_FOOT: f64 = 14.0;

#[component]
pub(crate) fn Choices(
    title: String,
    #[props(default)] words: String,
    /// Of a row its label, its note, its icon, and whether it removes something or is off.
    rows: Vec<RowSpec>,
    onpick: EventHandler<usize>,
    onfocus: Option<EventHandler<usize>>,
    /// Back, or a press outside of the sheet.
    onclose: EventHandler<()>,
) -> Element {
    rsx! {
        // It is a screen of its own, which comes and leaves as a whole.
        Sheet { title, width: size::SHEET_W, shape: Shape::Rows, at_once: true, onclose,
            scroll { least: 0.0, gap: space::LIST_ROW_GAP,
                if !words.is_empty() {
                    row { fill: true,
                        column { width: ROW_PAD }
                        column { grow: true, least: 0.0,
                            text { style: Type::BODY, tone: Tone::SECOND, "{words}" }
                            column { height: WORDS_FOOT }
                        }
                        column { width: ROW_PAD }
                    }
                }
                for (i, row) in rows.into_iter().enumerate() {
                    Row {
                        key: "{i}",
                        id: row.id.unwrap_or_else(|| format!("#{i}")),
                        low: true,
                        in_sheet: true,
                        label: row.label,
                        note: row.note,
                        icon: row.icon.and_then(icons::by_name),
                        danger: row.danger,
                        off: !row.enabled,
                        onpick: move |()| onpick.call(i),
                        onfocus: move |()| onfocus.iter().for_each(|f| f.call(i)),
                    }
                }
            }
        }
    }
}
