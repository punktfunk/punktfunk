//! What the search looks like: the field and the row that searches, under a line that says what is
//! searched, and the keyboard of the field while it is open.

use super::{Msg, Search, QUERY, SEARCH};
use crate::screens::Ctx;
use crate::view::kit::{Blurb, Keyboard, List, Typing};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_l10n::client;

#[component]
pub(crate) fn View(rows: Vec<RowSpec>, open: Option<Typing>) -> Element {
    rsx! {
        Blurb { words: client::lib_search_blurb(), yields: true }
        List {
            rows: rows.clone(),
            typing: open,
            onpick: |i| send(if i == 0 { Msg::Open } else { Msg::Search }),
            ontyped: |typed| send(Msg::Typed(typed)),
        }
        Keyboard { rows, typing: open, ontyped: |typed| send(Msg::Typed(typed)) }
    }
}

impl Drawn for Search {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, _: &Ctx) -> ViewProps {
        let (label, hint) = (client::lib_search_field(), client::lib_search_field_hint());
        let field = RowSpec {
            id: Some(QUERY.into()),
            caret: self.open.is_some(),
            ..RowSpec::field(label, self.query.clone(), hint)
        };
        let search = RowSpec {
            id: Some(SEARCH.into()),
            ..RowSpec::action(client::lib_search(), !self.query.trim().is_empty())
        };
        ViewProps {
            rows: vec![field, search],
            open: self.open,
        }
    }
}
