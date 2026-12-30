//! What the form of a host looks like: its rows at the left, the field of the current one with its keys
//! at the right, and the menu of one of its addresses as a sheet over both.

use super::{AddHost, AddrAct, Field, Item, Msg};
use crate::icons;
use crate::model::HostRow;
use crate::screens::Ctx;
use crate::theme::size;
use crate::view::kit::{Button, Card, End, Heading, Row, Sheet, Typing, TypingPage};
use crate::view::{prelude::*, Drawn};
use crate::widgets::sheet::Shape;
use crate::widgets::RowSpec;

/// The address whose menu is up, and what that offers.
#[derive(Clone, PartialEq)]
pub(crate) struct Menu {
    address: String,
    rows: Vec<RowSpec>,
}

#[component]
pub(crate) fn View(
    /// The last one is the button that adds or saves.
    rows: Vec<RowSpec>,
    /// The row whose field is at the right.
    at: usize,
    typing: Option<Typing>,
    /// It adds a host that this device does not have.
    adds: bool,
    menu: Option<Menu>,
) -> Element {
    let field = rows[at].clone();
    let (text, hint) = parts(&field);
    let last = rows.len() - 1;
    let mut groups: Vec<Vec<(usize, RowSpec)>> = vec![Vec::new()];
    for (i, row) in rows[..last].iter().cloned().enumerate() {
        if row.header.is_some() {
            groups.push(Vec::new());
        }
        groups.last_mut().unwrap().push((i, row));
    }
    let commit = rows[last].clone();
    let open = typing.is_some();
    rsx! {
        TypingPage {
            heading: field.label,
            text: text.unwrap_or_default(),
            hint: hint.unwrap_or_default(),
            typing,
            ontyped: |typed| send(Msg::Typed(typed)),
            onopen: |()| send(Msg::Open),
            for group in groups {
                column { key: "{group[0].0}", fill: true,
                    if let Some(words) = group[0].1.header {
                        Heading { words }
                    }
                    Card {
                        for (i, row) in group {
                            Line {
                                key: "{row.id:?}",
                                row,
                                chosen: open && i == at,
                                onpick: move |()| send(Msg::Pick(i)),
                                onfocus: move |()| send(Msg::On(i)),
                            }
                        }
                    }
                }
            }
            row {
                Button {
                    id: commit.id,
                    label: commit.label,
                    icon: if adds { Some(icons::PLUS) } else { icons::by_name("check") },
                    // While the keys show, theirs is the filled one.
                    first: commit.enabled && !open,
                    large: true,
                    onpress: move |()| send(Msg::Pick(last)),
                    onfocus: move |()| send(Msg::On(last)),
                }
            }
        }
        if let Some(Menu { address, rows }) = menu {
            // A page's sheet dims that page alone, which would show as an edge under the bar.
            Sheet {
                title: address,
                width: size::MENU_W,
                shape: Shape::Rows,
                dims: false,
                onclose: |()| send(Msg::Shut),
                for (i, row) in rows.into_iter().enumerate() {
                    Line { key: "{i}", row, onpick: move |()| send(Msg::Act(i)) }
                }
            }
        }
    }
}

/// What a row is set to, or what stands there while it is empty.
pub(in crate::screens) fn parts(row: &RowSpec) -> (Option<String>, Option<String>) {
    match row.value_dim {
        true => (None, row.value.clone()),
        false => (row.value.clone(), None),
    }
}

#[component]
fn Line(
    row: RowSpec,
    #[props(default)] chosen: bool,
    onpick: EventHandler<()>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let (value, hint) = parts(&row);
    rsx! {
        Row {
            id: row.id,
            label: row.label,
            value,
            hint,
            danger: row.danger,
            end: End::None,
            low: true,
            chosen,
            onpick,
            onfocus,
        }
    }
}

impl Drawn for AddHost {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let items = self.items(ctx.hosts);
        let shown = |item: &Item| *item == Item::Field(self.shown);
        ViewProps {
            rows: rows(self, ctx.hosts),
            // A list of addresses can come while the port is at the right.
            at: items.iter().position(shown).unwrap_or(0),
            typing: self.open,
            adds: self.edits.is_none(),
            menu: self.menu_of(ctx.hosts).map(|(_, addr, acts)| Menu {
                address: addr.text(),
                rows: menu(&acts),
            }),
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
        RowSpec::field(label, value.clone(), placeholder)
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
