//! What makes a controller show up, as a list: a row for each way, over the line of the foot.

use super::{Grants, Msg};
use crate::screens::players::PASSTHROUGH;
use crate::screens::Ctx;
use crate::view::kit::{Foot, List};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;

#[component]
pub(crate) fn View(rows: Vec<RowSpec>) -> Element {
    rsx! {
        List {
            rows,
            onpick: |i| send(Msg::Pick(i)),
            onfocus: |i| send(Msg::On(i)),
        }
        Foot {}
    }
}

impl Drawn for Grants {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, _: &Ctx) -> ViewProps {
        let rows = PASSTHROUGH.map(|(action, label, verb)| RowSpec {
            id: Some(action.id().into()),
            label: label().into(),
            value: Some(verb().into()),
            ..RowSpec::default()
        });
        ViewProps { rows: rows.into() }
    }
}
