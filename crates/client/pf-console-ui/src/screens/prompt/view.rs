//! What a question looks like: a sheet with what it asks and a row for each answer.

use super::{Msg, Own, Question};
use crate::screens::Ctx;
use crate::view::kit::Choices;
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;

#[component]
pub(crate) fn View(title: String, message: String, rows: Vec<RowSpec>) -> Element {
    rsx! {
        Choices {
            title,
            words: message,
            rows,
            onpick: |i| send(Msg::Answer(Some(i))),
            onfocus: |i| send(Msg::On(i)),
            onclose: |()| send(Msg::Answer(None)),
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
            danger: reset && i == 1,
            ..RowSpec::action(label.clone(), true)
        });
        ViewProps {
            title: self.prompt.title.clone(),
            message: self.prompt.message.clone(),
            rows: rows.collect(),
        }
    }
}
