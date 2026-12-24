//! What pairing looks like: a line that says what to do, the rows, and under them what the screen
//! waits for or why it failed, which stays over the keyboard of an open field.

use super::{Asked, Field, Msg, Pair, Role};
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{spinner, Fonts, Frame, Tone, Type, ERROR};
use crate::view::kit::{Blurb, Keyboard, List, Typing};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use skia_safe::{Canvas, Rect};

/// The height of the line under the rows, and the air over its words.
const STATUS_H: f64 = 34.0;
const STATUS_AIR: f64 = 6.0;

#[component]
pub(crate) fn View(
    intro: &'static str,
    rows: Vec<RowSpec>,
    typing: Option<Typing>,
    asked: Option<Asked>,
    error: Option<String>,
) -> Element {
    rsx! {
        column { fill: true, grow: true, least: 0.0, onback: |_| send(Msg::Back),
            Blurb { words: intro, yields: true }
            List {
                rows: rows.clone(),
                typing,
                hides_focus: asked.is_some(),
                onpick: |i| send(Msg::Pick(i)),
                ontyped: |typed| send(Msg::Typed(typed)),
            }
            paint {
                fill: true,
                height: STATUS_H,
                glides: true,
                painter: Painted::new(Status { asked, error }),
            }
            Keyboard { rows, typing, ontyped: |typed| send(Msg::Typed(typed)) }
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
            rows: rows(self, ctx.device.code.as_deref()),
            typing: self.open.map(|(_, typing)| typing),
            asked: self.asked,
            error: self.error.clone(),
        }
    }
}

/// `code` is this device's, noted under the request row while it waits.
pub(super) fn rows(of: &Pair, code: Option<&str>) -> Vec<RowSpec> {
    let caret = |f: Field| of.open.is_some_and(|(open, _)| open == f);
    let row = |role: Role| match role {
        Role::RequestAccess => {
            let waits = of.asked == Some(Asked::Access);
            let label = match waits {
                true => pf_l10n::client::pair_waiting_for_approval(),
                false => pf_l10n::client::pair_request_access(),
            };
            RowSpec {
                header: Some(pf_l10n::console::console_pair_no_pin_needed()),
                note: code
                    .filter(|_| waits)
                    .map(pf_l10n::client::pair_device_code),
                ..RowSpec::action(label, of.asked.is_none())
            }
        }
        Role::Field(Field::Pin) => {
            // Spaced digits, not ●: the host already shows the PIN, and ● hides typos.
            let digits: Vec<_> = of.pin.chars().map(String::from).collect();
            let (label, empty) = (
                pf_l10n::client::pair_pin(),
                pf_l10n::client::pair_pin_placeholder(),
            );
            RowSpec {
                caret: caret(Field::Pin),
                // Under Request access, so that the two read as alternatives.
                header: of.can_request().then(pf_l10n::console::console_pair_or_pin),
                ..RowSpec::field(label, digits.join(" "), empty)
            }
        }
        Role::Field(Field::Device) => {
            let (label, empty) = (
                pf_l10n::client::pair_device_name(),
                pf_l10n::client::pair_device_name_placeholder(),
            );
            RowSpec {
                caret: caret(Field::Device),
                ..RowSpec::field(label, of.device.clone(), empty)
            }
        }
        Role::Pair => {
            let label = match of.asked {
                Some(Asked::Pin) => pf_l10n::client::pair_pairing(),
                _ => pf_l10n::client::pair_action(),
            };
            RowSpec::action(label, of.can_pair())
        }
    };
    let id = |role: Role| RowSpec {
        id: Some(role.id()),
        ..row(role)
    };
    of.roles().into_iter().map(id).collect()
}

/// A spinner with what the host has yet to answer, or why the last pairing failed.
#[derive(PartialEq)]
struct Status {
    asked: Option<Asked>,
    error: Option<String>,
}

impl Painter for Status {
    /// It fills what the screen gives it.
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn reads_clock(&self, _: bool) -> bool {
        self.asked.is_some()
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (cx, w) = (f64::from(rect.center_x()), f64::from(rect.width()));
        let top = f64::from(rect.top) + STATUS_AIR * k;
        let words = fonts.at(Type::CAPTION, k);
        let Some(asked) = self.asked else {
            if let Some(why) = &self.error {
                words.centered(canvas, why, ERROR, cx, top, w * 0.8);
            }
            return;
        };
        let waits = match asked {
            Asked::Access => pf_l10n::console::console_pair_status_requesting(),
            Asked::Pin => pf_l10n::console::console_pair_status_pairing(),
        };
        // Spinner, gap and words centred as one line.
        let (r, gap) = (7.0 * k, 10.0 * k);
        let own = f64::from(words.measure(waits));
        let left = cx - (2.0 * r + gap + own) / 2.0;
        spinner(canvas, ui, left + r, top + 8.0 * k, r, look.t);
        let middle = left + 2.0 * r + gap + own / 2.0;
        words.centered(canvas, waits, ui.ink(Tone::THIRD), middle, top, w * 0.6);
    }
}
