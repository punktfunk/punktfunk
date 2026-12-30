//! What pairing looks like: what to do and the ways to do it at the left, and the PIN with its keys at
//! the right. What the screen waits for, or why it failed, stands under the ways, where nothing moves
//! for it.

use super::{Asked, Field, Msg, Pair, Role};
use crate::screens::add_host::parts;
use crate::screens::Ctx;
use crate::theme::{space, Tone, Type};
use crate::view::kit::{Button, Card, End, Row, Status, Typing, TypingPage};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;

#[component]
pub(crate) fn View(
    intro: &'static str,
    /// One for each of [`Pair::roles`].
    rows: Vec<(Role, RowSpec)>,
    shown: Field,
    typing: Option<Typing>,
    asked: Option<Asked>,
    error: Option<String>,
) -> Element {
    let waits = asked.map(|asked| match asked {
        Asked::Access => pf_l10n::console::console_pair_status_requesting(),
        Asked::Pin => pf_l10n::console::console_pair_status_pairing(),
    });
    let open = typing.is_some();
    let field = rows.iter().find(|(role, _)| *role == Role::Field(shown));
    let field = field.map(|(_, row)| row.clone()).unwrap_or_default();
    let (text, hint) = parts(&field);
    let code = rows.first().and_then(|(_, row)| row.note.clone());
    // Its line has its room before the wait brings the code.
    let code = (code.clone().unwrap_or(" ".into()), code.is_some());
    let requests = rows.iter().any(|(role, _)| *role == Role::RequestAccess);
    let way = |i: usize, (role, row): (Role, RowSpec)| {
        let pick = move |()| send(Msg::Pick(i));
        let (value, hint) = parts(&row);
        match role {
            Role::Field(_) => rsx! {
                Card { key: "{i}",
                    Row {
                        id: row.id,
                        label: row.label,
                        value,
                        hint,
                        end: End::Opens,
                        low: true,
                        chosen: open && shown == Field::Device,
                        onpick: pick,
                    }
                }
            },
            Role::RequestAccess | Role::Pair => {
                rsx! {
                    row { key: "{i}",
                        Button {
                            id: row.id,
                            label: row.label,
                            // While the keys show, the way to go on is on them.
                            first: role == Role::Pair && row.enabled && !open,
                            large: true,
                            onpress: pick,
                        }
                    }
                }
            }
        }
    };
    let ways = rows.into_iter().enumerate();
    let ways = ways.filter(|(_, (role, _))| *role != Role::Field(Field::Pin));
    let ways = ways.map(|(i, row)| way(i, row));
    rsx! {
        column { fill: true, grow: true, least: 0.0, onback: |_| send(Msg::Back),
            TypingPage {
                heading: field.label,
                text: text.unwrap_or_default(),
                hint: hint.unwrap_or_default(),
                pin: shown == Field::Pin,
                typing,
                error: error.clone(),
                ontyped: |typed| send(Msg::Typed(typed)),
                onopen: |()| send(Msg::Open),
                first: !requests,
                waits: asked.is_some(),
                text { style: Type::GUIDE, tone: Tone::TEXT, "{intro}" }
                {ways}
                column { fill: true, gap: space::MARK_GAP,
                    Status { waits, error }
                    if requests {
                        text {
                            style: Type::BODY,
                            tone: Tone::SECOND,
                            shown: code.1 && asked == Some(Asked::Access),
                            "{code.0}"
                        }
                    }
                }
            }
        }
    }
}

impl Drawn for Pair {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        ViewProps {
            intro: match self.can_request() {
                true => pf_l10n::client::pair_intro(),
                false => pf_l10n::client::pair_intro_pin_only(),
            },
            rows: (self.roles().into_iter())
                .zip(rows(self, ctx.device.code.as_deref()))
                .collect(),
            shown: self.shown,
            typing: self.open,
            asked: self.asked,
            error: self.error.clone(),
        }
    }
}

/// `code` is this device's, for the operator to match while a request waits.
pub(super) fn rows(of: &Pair, code: Option<&str>) -> Vec<RowSpec> {
    let row = |role: Role| match role {
        Role::RequestAccess => RowSpec {
            note: code.map(pf_l10n::client::pair_device_code),
            ..RowSpec::action(pf_l10n::client::pair_request_access(), of.asked.is_none())
        },
        // The digits show: the host shows the PIN too, and dots would hide a typo.
        Role::Field(Field::Pin) => RowSpec::field(
            pf_l10n::client::pair_pin(),
            of.pin.clone(),
            pf_l10n::client::pair_pin_placeholder(),
        ),
        Role::Field(Field::Device) => RowSpec::field(
            pf_l10n::client::pair_device_name(),
            of.device.clone(),
            pf_l10n::client::pair_device_name_placeholder(),
        ),
        Role::Pair => RowSpec::action(pf_l10n::client::pair_action(), of.can_pair()),
    };
    let id = |role: Role| RowSpec {
        id: Some(role.id()),
        ..row(role)
    };
    of.roles().into_iter().map(id).collect()
}
