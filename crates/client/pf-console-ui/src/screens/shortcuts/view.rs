//! What the shortcuts page looks like.

use super::{PageMsg, ShortcutsScreen};
use crate::screens::Ctx;
use crate::view::kit::{Blurb, List};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_l10n::client;

/// Every binding, an Add for each device, and Reset.
fn page(rows: Vec<RowSpec>) -> Element {
    rsx! {
        Blurb { words: client::shortcuts_lead() }
        List {
            rows,
            onpick: |i| send(PageMsg::Choose(i)),
            onfocus: |i| send(PageMsg::On(i)),
        }
    }
}

impl Drawn for ShortcutsScreen {
    type Props = Vec<RowSpec>;
    const COMPONENT: fn(Vec<RowSpec>) -> Element = page;

    fn props(&self, ctx: &Ctx) -> Vec<RowSpec> {
        // A keyboard's group arrives above the rest with the keyboard: each line is its id.
        let named = |(line, row)| RowSpec {
            id: Some(format!("{line:?}")),
            ..row
        };
        self.lines(ctx).into_iter().map(named).collect()
    }
}
