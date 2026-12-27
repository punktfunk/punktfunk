//! What a question looks like: what it asks, over a row for each answer.

use super::{Msg, Own, Question};
use crate::screens::Ctx;
use crate::view::kit::{Blurb, List};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;

#[component]
pub(crate) fn View(message: String, rows: Vec<RowSpec>) -> Element {
    rsx! {
        column { fill: true, grow: true, onback: |_| send(Msg::Answer(None)),
            Blurb { words: message }
            List {
                rows,
                onpick: |i| send(Msg::Answer(Some(i))),
                onfocus: |i| send(Msg::On(i)),
            }
        }
    }
}

impl Drawn for Question {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, _ctx: &Ctx) -> ViewProps {
        let reset = matches!(self.own, Some(Own::ResetSettings));
        let choices = self.prompt.choices.iter().enumerate();
        let rows = choices.map(|(i, label)| RowSpec {
            label: label.clone(),
            danger: reset && i == 1,
            ..RowSpec::default()
        });
        ViewProps {
            message: self.prompt.message.clone(),
            rows: rows.collect(),
        }
    }
}
