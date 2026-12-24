//! What Customize looks like: a row with a handle for each section, under a line that says what the
//! list is for.

use super::{Customize, Msg};
use crate::screens::Ctx;
use crate::view::kit::{Blurb, List};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_client_core::menu_nav::MenuDir;

#[component]
pub(crate) fn View(rows: Vec<RowSpec>, held: bool) -> Element {
    rsx! {
        column {
            fill: true,
            grow: true,
            onmove: move |e: Event<MenuDir>| match *e.data() {
                MenuDir::Up if held => send(Msg::Carry(-1)),
                MenuDir::Down if held => send(Msg::Carry(1)),
                _ => {}
            },
            onback: move |_| {
                if held {
                    send(Msg::Hold);
                }
            },
            Blurb { words: pf_l10n::console::console_lib_sections_foot() }
            List {
                rows,
                onpick: |_| send(Msg::Hold),
                onpress: |i| send(Msg::Flip(i)),
                onadjust: |(i, by)| send(Msg::Set(i, by > 0)),
                onfocus: |i| send(Msg::On(i)),
            }
        }
    }
}

impl Drawn for Customize {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    /// A row is called by its section, so it keeps its focus as it goes up and down.
    fn props(&self, ctx: &Ctx) -> ViewProps {
        let rows = crate::library::sections(&ctx.settings.library_sections);
        let rows = rows.into_iter().map(|(s, on)| RowSpec {
            id: Some(s.id().into()),
            ..RowSpec::toggle(s.label(), on).with_handle(self.held && self.on == Some(s))
        });
        ViewProps {
            rows: rows.collect(),
            held: self.held,
        }
    }
}
