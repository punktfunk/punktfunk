//! What the form of a host looks like: a line that says what it is for, its rows and the keyboard of
//! an open field, or the menu of one of its addresses.

use super::{AddHost, AddrAct, Field, Item, Msg};
use crate::model::HostRow;
use crate::screens::Ctx;
use crate::view::kit::{Blurb, Keyboard, List, Typing};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;

#[component]
pub(crate) fn View(
    rows: Vec<RowSpec>,
    typing: Option<Typing>,
    /// What the address's menu offers, while it is up.
    menu: Option<Vec<RowSpec>>,
) -> Element {
    rsx! {
        if let Some(rows) = menu {
            column { fill: true, grow: true, onback: |_| send(Msg::Shut),
                List { rows, at: 0, anew: true, onpick: |i| send(Msg::Act(i)), onadjust: |_| () }
            }
        } else {
            Blurb { words: pf_l10n::client::hosts_add_hint(), yields: true }
            List {
                rows: rows.clone(),
                typing,
                onpick: |i| send(Msg::Pick(i)),
                ontyped: |typed| send(Msg::Typed(typed)),
            }
        }
        // Beside the menu too: it keeps its last key for the next field.
        Keyboard { rows, typing, ontyped: |typed| send(Msg::Typed(typed)) }
    }
}

impl Drawn for AddHost {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        ViewProps {
            rows: rows(self, ctx.hosts),
            typing: self.open.map(|(_, typing)| typing),
            menu: self.menu_of(ctx.hosts).map(|(.., acts)| menu(&acts)),
        }
    }

    /// The address of the menu is gone: the form is what is left.
    fn on_change(&self, _: &ViewProps, now: &ViewProps) -> Option<Msg> {
        (self.picked.is_some() && now.menu.is_none()).then_some(Msg::Shut)
    }
}

pub(super) fn rows(of: &AddHost, hosts: &[HostRow]) -> Vec<RowSpec> {
    let addrs = of.addrs(hosts);
    let field = |f: Field| {
        let (label, value, placeholder) = match f {
            Field::Name => (
                pf_l10n::client::hosts_field_name(),
                &of.name,
                pf_l10n::client::hosts_field_name_placeholder(),
            ),
            Field::Address => (
                pf_l10n::client::hosts_field_address(),
                &of.address,
                pf_l10n::client::hosts_field_address_placeholder(),
            ),
            Field::Port => (pf_l10n::client::hosts_field_port(), &of.port, "9777"),
            Field::Add => (
                pf_l10n::client::hosts_address_add(),
                &of.add,
                pf_l10n::client::hosts_field_address_placeholder(),
            ),
        };
        RowSpec {
            caret: of.open.is_some_and(|(open, _)| open == f),
            ..RowSpec::field(label, value.clone(), placeholder)
        }
    };
    let commit = match of.edits {
        Some(_) => pf_l10n::common::common_save(),
        None => pf_l10n::client::hosts_add_confirm(),
    };
    (of.items(hosts).into_iter())
        .map(|item| {
            let row = match item {
                Item::Field(f) => field(f),
                // The address, and under what name the list holds it.
                Item::Addr(i) => RowSpec {
                    label: addrs[i].text(),
                    value: Some(addrs[i].label().into()),
                    header: (i == 0).then(pf_l10n::client::hosts_addresses_title),
                    ..RowSpec::default()
                },
                Item::Commit => RowSpec::action(commit, of.can_add(hosts)),
            };
            RowSpec {
                id: Some(item.id(addrs)),
                ..row
            }
        })
        .collect()
}

fn menu(acts: &[AddrAct]) -> Vec<RowSpec> {
    let row = |act: &AddrAct| {
        let (label, danger) = match act {
            AddrAct::Use => (pf_l10n::client::hosts_address_use(), false),
            AddrAct::Remove => (pf_l10n::client::hosts_address_remove(), true),
        };
        RowSpec {
            id: Some(format!("{act:?}")),
            danger,
            ..RowSpec::action(label, true)
        }
    };
    acts.iter().map(row).collect()
}
