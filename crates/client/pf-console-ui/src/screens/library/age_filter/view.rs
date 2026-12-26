//! What the age filter's choices look like: a row for each, the one that applies marked.

use super::{AgeFilter, Pick};
use crate::screens::Ctx;
use crate::view::kit::List;
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_client_core::library::age_label;

#[component]
pub(crate) fn View(rows: Vec<RowSpec>, at: Option<usize>) -> Element {
    rsx! {
        List { rows, at, onpick: |i| send(Pick(i)) }
    }
}

impl Drawn for AgeFilter {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    /// A limit that the titles no longer offer counts as any rating, so the first row is marked.
    fn props(&self, _: &Ctx) -> ViewProps {
        let limit = self.limit.get();
        let now = self.choices.iter().position(|c| *c == limit).unwrap_or(0);
        let current = pf_l10n::console::console_ring_picker_current();
        let row = |(i, choice): (usize, &Option<_>)| RowSpec {
            label: age_label(*choice),
            value: (i == now).then(|| current.into()),
            ..RowSpec::default()
        };
        ViewProps {
            rows: self.choices.iter().enumerate().map(row).collect(),
            at: Some(now),
        }
    }
}
