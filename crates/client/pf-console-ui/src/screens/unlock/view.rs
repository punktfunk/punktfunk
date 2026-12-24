//! What the prompt for a password or a PIN looks like: the field, the switch and Sign In, under a line
//! that says whose they are, and over the sentence of a refusal.

use super::{Msg, Unlock, FIELD};
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{Fonts, Frame, Type, ERROR};
use crate::view::kit::{Blurb, Keyboard, List, Typing};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_l10n::client;
use skia_safe::{Canvas, Rect};

/// The room of the sentence between the rows and the keyboard, and the air over it.
const REFUSAL_H: f64 = 34.0;
const REFUSAL_AIR: f64 = 6.0;

#[component]
pub(crate) fn View(
    intro: String,
    rows: Vec<RowSpec>,
    open: Option<Typing>,
    error: Option<String>,
) -> Element {
    rsx! {
        Blurb { words: intro, yields: true }
        List {
            rows: rows.clone(),
            typing: open,
            onpick: |i| send(Msg::Pick(i)),
            onfocus: |i| send(Msg::On(i)),
            ontyped: |typed| send(Msg::Typed(typed)),
        }
        column { fill: true, height: REFUSAL_H, yields: true, glides: true,
            paint { fill: true, height: REFUSAL_H, painter: Painted::new(Refusal(error)) }
        }
        Keyboard { rows, typing: open, ontyped: |typed| send(Msg::Typed(typed)) }
    }
}

/// Why the last try was refused, in the middle of its room.
#[derive(PartialEq)]
struct Refusal(Option<String>);

impl Painter for Refusal {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let Some(words) = &self.0 else {
            return;
        };
        let (x, y) = (
            rect.center_x().into(),
            f64::from(rect.top) + REFUSAL_AIR * k,
        );
        let wide = f64::from(rect.width()) * 0.8;
        (fonts.at(Type::CAPTION, k)).centered(canvas, words, ERROR, x, y, wide);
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
            open: self.open,
            error: self.error.clone(),
        }
    }
}
