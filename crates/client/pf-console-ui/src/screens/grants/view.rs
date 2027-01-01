//! What makes a controller show up, as a list: a row for each way, and beside it what the one in focus
//! is for.

use super::{detail, Grants, Msg};
use crate::screens::players::PASSTHROUGH;
use crate::screens::Ctx;
use crate::view::kit::{Card, ExplainerProps, ListPage, Row};
use crate::view::{prelude::*, Drawn};

#[component]
pub(crate) fn View(on: usize) -> Element {
    let explains = PASSTHROUGH.get(on).map(|(action, label, _)| {
        ExplainerProps::builder()
            .title(label())
            .words(detail(*action))
            .children(rsx! {})
            .build()
    });
    rsx! {
        ListPage { explains,
            Card {
                for (i, (action, label, verb)) in PASSTHROUGH.into_iter().enumerate() {
                    Row {
                        key: "{i}",
                        id: action.id(),
                        label: label(),
                        value: verb(),
                        onpick: move |()| send(Msg::Pick(i)),
                        onfocus: move |()| send(Msg::On(i)),
                    }
                }
            }
        }
    }
}

impl Drawn for Grants {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, _: &Ctx) -> ViewProps {
        ViewProps { on: self.on }
    }
}
