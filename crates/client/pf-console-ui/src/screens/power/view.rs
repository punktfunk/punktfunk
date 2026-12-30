//! What the power menu looks like: a sheet with a row for each thing that it can do.

use super::{Msg, PowerMenu, Row};
use crate::model::DeviceVerb;
use crate::screens::Ctx;
use crate::view::kit::Choices;
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;

#[component]
pub(crate) fn View(rows: Vec<RowSpec>) -> Element {
    rsx! {
        Choices {
            title: pf_l10n::client::hostcard_section_power(),
            rows,
            onpick: |i| send(Msg::Choose(i)),
            onfocus: |i| send(Msg::On(i)),
            onclose: |()| send(Msg::Close),
        }
    }
}

impl Drawn for PowerMenu {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, _: &Ctx) -> ViewProps {
        let rows = self.rows.iter().map(|row| self.row(row)).collect();
        ViewProps { rows }
    }
}

impl PowerMenu {
    /// A row in the marks and the words of a host's power rows. Its id outlives the label, which
    /// changes as the row arms.
    pub(super) fn row(&self, row: &Row) -> RowSpec {
        use pf_l10n::{client, console};
        let (id, icon, label, refused) = match row {
            Row::Device(a) => {
                let icon = match a.verb {
                    DeviceVerb::Sleep => "moon",
                    DeviceVerb::Restart => "rotate-cw",
                    DeviceVerb::ShutDown => "power",
                };
                let label = match self.armed == Some(a.verb) {
                    true => client::ring_host_action_confirm(a.verb.label()),
                    false => a.verb.label().into(),
                };
                (format!("{:?}", a.verb), icon, label, a.refused.clone())
            }
            Row::SleepBoth(host) => (
                "SleepBoth".into(),
                "moon",
                console::console_power_sleep_both(&host.name),
                None,
            ),
            Row::Exit => (
                "Exit".into(),
                "log-out",
                console::console_power_exit().into(),
                None,
            ),
        };
        RowSpec {
            id: Some(id),
            note: refused.clone(),
            ..RowSpec::action(label, refused.is_none()).with_icon(icon)
        }
    }
}
