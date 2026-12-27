//! What makes a controller show up, as a list: a row for each way, over the line of the foot.

use super::{grant_text, pad_rows, Grants, Msg};
use crate::screens::players::{PadAction, PadRow};
use crate::screens::settings::rows::{self, RowId};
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
            onadjust: |(i, by)| send(Msg::Step(i, by)),
            onfocus: |i| send(Msg::On(i)),
        }
        Foot {}
    }
}

impl Drawn for Grants {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let rows = pad_rows(ctx).into_iter().map(|r| spec(r, ctx)).collect();
        ViewProps { rows }
    }
}

fn spec(row: PadRow, ctx: &Ctx) -> RowSpec {
    match row {
        PadRow::Grant(action) => {
            let (label, verb) = grant_text(action);
            RowSpec {
                id: Some(action.id().into()),
                label: label().into(),
                value: Some(verb().into()),
                ..RowSpec::default()
            }
        }
        PadRow::Sc2Switch => rows::row_spec(RowId::Sc2Passthrough, ctx, &[]),
        PadRow::AppSettings => RowSpec {
            id: Some(PadAction::AppSettings.id().into()),
            ..RowSpec::action(pf_l10n::client::pad_bluetooth_open_settings(), true)
        },
    }
}
