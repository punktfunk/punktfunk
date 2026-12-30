//! What the prompt for a password or a PIN looks like: whose it is, the switch and Sign In at the left,
//! over the sentence of a refusal, and the field with its keys at the right.

use super::{Msg, Unlock, FIELD, PASSWORD, SIGN_IN, STAY};
use crate::screens::add_host::parts;
use crate::screens::Ctx;
use crate::theme::{Tone, Type};
use crate::view::kit::{Button, Card, End, Row, Status, Typing, TypingPage};
use crate::view::{prelude::*, Drawn};
use crate::widgets::{Control, RowSpec};
use pf_l10n::client;

#[component]
pub(crate) fn View(
    intro: String,
    /// The field, the switch and Sign In.
    rows: Vec<RowSpec>,
    pin: bool,
    open: Option<Typing>,
    error: Option<String>,
) -> Element {
    let row = |i: usize| rows.get(i).cloned().unwrap_or_default();
    let (field, stay, sign_in) = (row(PASSWORD), row(STAY), row(SIGN_IN));
    let (text, hint) = parts(&field);
    rsx! {
        TypingPage {
            heading: field.label,
            text: text.unwrap_or_default(),
            hint: hint.unwrap_or_default(),
            pin,
            typing: open,
            error: error.clone(),
            first: true,
            ontyped: |typed| send(Msg::Typed(typed)),
            onopen: |()| send(Msg::Pick(PASSWORD)),
            onfocus: |()| send(Msg::On(PASSWORD)),
            text { style: Type::GUIDE, tone: Tone::TEXT, "{intro}" }
            Card {
                Row {
                    id: stay.id,
                    label: stay.label,
                    value: stay.value,
                    end: End::Switch(stay.control == Control::Toggle(true)),
                    low: true,
                    onpick: |()| send(Msg::Pick(STAY)),
                    onfocus: |()| send(Msg::On(STAY)),
                }
            }
            row {
                Button {
                    id: sign_in.id,
                    label: sign_in.label,
                    // While the keys show, the way to go on is on them.
                    first: sign_in.enabled && open.is_none(),
                    large: true,
                    onpress: |()| send(Msg::Pick(SIGN_IN)),
                    onfocus: |()| send(Msg::On(SIGN_IN)),
                }
            }
            Status { error }
        }
    }
}

impl Drawn for Unlock {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    /// The view learns how many characters are typed and none of them.
    fn props(&self, _: &Ctx) -> ViewProps {
        let (label, hint) = match self.pin {
            true => (client::unlock_pin(), client::unlock_pin_placeholder()),
            false => (
                client::unlock_password(),
                client::unlock_password_placeholder(),
            ),
        };
        let dots = "\u{2022}".repeat(self.password.chars().count());
        let rows = [
            RowSpec {
                caret: self.open.is_some(),
                ..RowSpec::field(label, dots, hint)
            },
            RowSpec::toggle(client::unlock_stay_signed_in(), self.stay),
            RowSpec::action(client::unlock_sign_in(), !self.password.is_empty()),
        ];
        let named = rows.into_iter().zip([FIELD, "stay", "sign in"]);
        ViewProps {
            intro: match self.pin {
                true => client::unlock_pin_intro(&self.host),
                false => client::unlock_intro(&self.host),
            },
            rows: named
                .map(|(row, id)| RowSpec {
                    id: Some(id.into()),
                    ..row
                })
                .collect(),
            pin: self.pin,
            open: self.open,
            error: self.error.clone(),
        }
    }
}
