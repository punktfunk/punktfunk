//! What the choice of hosts for a preset looks like: a row for each saved host, or a line that says
//! where to get one.

use super::{hosts, Msg, PinHosts};
use crate::screens::Ctx;
use crate::theme::{Tone, Type};
use crate::view::kit::{ListPage, Notice, RowCards};
use crate::view::{prelude::*, Drawn};
use crate::widgets::{notice::Stand, RowSpec};
use pf_l10n::{client, console};

#[component]
pub(crate) fn View(rows: Vec<RowSpec>) -> Element {
    if rows.is_empty() {
        return rsx! {
            Notice { line: console::console_preset_pin_empty(), stand: Stand::Screen }
        };
    }
    rsx! {
        ListPage {
            text { style: Type::BODY, tone: Tone::SECOND, {client::preset_pin_hint()} }
            RowCards {
                rows,
                onpick: |i| send(Msg::Flip(i)),
                onadjust: |(i, by)| send(Msg::Set(i, by > 0)),
            }
        }
    }
}

impl Drawn for PinHosts {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    /// Two saved hosts can share a name, and a host comes or goes while this is up: its key names
    /// its row.
    fn props(&self, ctx: &Ctx) -> ViewProps {
        let rows = hosts(ctx).into_iter().map(|h| {
            let pinned = self.pinned(ctx, h);
            let value = match pinned {
                true => console::console_preset_pin_on(),
                false => console::console_preset_pin_off(),
            };
            RowSpec {
                id: Some(h.host_key().to_owned()),
                value_dim: !pinned,
                ..RowSpec::choice(&h.name, value)
            }
        });
        let rows = rows.collect();
        ViewProps { rows }
    }
}
