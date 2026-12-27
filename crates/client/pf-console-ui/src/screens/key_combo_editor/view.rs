//! What the editor of a key combination looks like: what to do, the keycap the ring will draw, the
//! form, and one of two trays over its foot.
//!
//! On a screen too low for the tray of keys and two rows beside it, what stands over the form gives
//! way.

use super::{Field, KeyComboEditorScreen, Msg, FIELDS};
use crate::glyphs::draw_keycap_disc;
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{Fonts, Frame, Tone, Type, W};
use crate::view::kit::{named, KeyTray, Keyboard, List, Typing};
use crate::view::{prelude::*, Drawn};
use crate::widgets::{RowSpec, BLURB_TOP, LIST_FLOOR, ROW_MAX_W};
use pf_client_core::overlay_actions::{chord_chip, key_legend, CHORD_MODIFIERS, KEY_GRID};
use pf_l10n::{client as c, common, console as con};
use skia_safe::{Canvas, Rect};

/// The least height of the line that says what to do, and the air under the preview, dp.
const LINE_H: f64 = 40.0;
const PREVIEW_AIR: f64 = 22.0;

#[component]
pub(crate) fn View(
    rows: Vec<RowSpec>,
    chord: String,
    typing: Option<Typing>,
    /// The key to seat the tray of keys on, while it is up.
    keys: Option<Vec<&'static str>>,
) -> Element {
    let at = chord.is_empty().then_some(1);
    rsx! {
        column { fill: true, grow: true, least: 0.0,
            // Under the keyboard, where the name's own row stands, all of it stays.
            column { fill: true, edge: true, center: true, yields: typing.is_none(),
                column { fill: true, max_width: ROW_MAX_W,
                    column { least: LINE_H,
                        column { height: BLURB_TOP }
                        text { style: Type::CAPTION, tone: Tone::THIRD,
                            {c::ring_shortcut_modifiers_hint()}
                        }
                    }
                    paint { fill: true, painter: Painted::new(Preview { chord }) }
                    column { height: PREVIEW_AIR }
                }
            }
            List {
                rows: rows.clone(),
                at,
                least: LIST_FLOOR,
                typing,
                onpick: |i: usize| send(Msg::Choose(FIELDS[i])),
                onadjust: |(i, by): (usize, i32)| send(Msg::Turn(FIELDS[i], by > 0)),
                onfocus: |i: usize| send(Msg::On(FIELDS[i])),
                ontyped: |typed| send(Msg::Typed(typed)),
            }
        }
        if let Some(chosen) = keys {
            KeyTray {
                keys: named(&KEY_GRID, key_legend),
                at: chosen.first().map(|key| key.to_string()),
                chosen,
                onpick: |key| send(Msg::Key(key)),
                onclose: |()| send(Msg::Close),
            }
        }
        Keyboard { rows, typing, ontyped: |typed| send(Msg::Typed(typed)) }
    }
}

impl Drawn for KeyComboEditorScreen {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, _: &Ctx) -> ViewProps {
        let key = self.draft.chord.key.as_deref();
        let all = KEY_GRID.iter().flat_map(|row| row.iter().copied());
        let row = |field: &Field| RowSpec {
            id: Some(field.id()),
            ..self.row(*field)
        };
        ViewProps {
            rows: self.fields().iter().map(row).collect(),
            chord: chord_chip(&self.draft.chord.keys()),
            typing: self.typing,
            keys: (self.picking).then(|| all.filter(|name| Some(*name) == key).collect()),
        }
    }
}

impl KeyComboEditorScreen {
    pub(super) fn row(&self, field: Field) -> RowSpec {
        let d = &self.draft;
        match field {
            Field::Name => {
                let (label, empty) = (c::ring_shortcut_name(), c::ring_shortcut_name_placeholder());
                RowSpec {
                    header: Some(con::console_shortcut_section()),
                    caret: self.typing.is_some(),
                    ..RowSpec::field(label, d.label.clone(), empty)
                }
            }
            Field::Key => {
                let key = d.chord.key.as_deref().map(key_legend).unwrap_or_default();
                let empty = con::console_shortcut_key_choose();
                RowSpec {
                    caret: self.picking,
                    ..RowSpec::field(c::ring_shortcut_key(), key, empty)
                }
            }
            Field::Modifier(i) => {
                let on = match d.chord.mods[i] {
                    true => con::console_shortcut_modifier_on(),
                    false => con::console_shortcut_modifier_off(),
                };
                RowSpec {
                    header: (i == 0).then(c::ring_shortcut_modifiers),
                    adjustable: true,
                    ..RowSpec::field(key_legend(CHORD_MODIFIERS[i]), on.into(), "")
                }
            }
            Field::Save => {
                let label = match d.id {
                    Some(_) => common::common_save(),
                    None => common::common_add(),
                };
                RowSpec::action(label, !self.is_empty())
            }
            Field::Remove => RowSpec::action(c::ring_shortcut_remove(), true),
        }
    }
}

/// The combination as the ring draws it, and in words beside the disc. The disc's radius and the
/// air beside it, dp.
const DISC_R: f64 = 30.0;
const DISC_AIR: f64 = 18.0;
/// Larger than a row's label, as the disc is larger than a key.
const CHORD: Type = Type {
    size: 18.0,
    weight: W::SemiBold,
};

#[derive(PartialEq)]
struct Preview {
    chord: String,
}

impl Painter for Preview {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 2.0 * DISC_R as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let r = (DISC_R * k) as f32;
        let (x, y) = (rect.left + r, rect.top + r);
        draw_keycap_disc(canvas, fonts, x, y, r, k as f32, &self.chord);
        let (x, y) = (f64::from(x + r) + DISC_AIR * k, f64::from(rect.top));
        let (chord, tone) = match self.chord.as_str() {
            "" => (c::ring_shortcut_no_key(), Tone::THIRD),
            chord => (chord, Tone::TEXT),
        };
        let words = [
            (CHORD, chord, 26.0, tone),
            (Type::FINE, c::ring_shortcut_preview(), 46.0, Tone::THIRD),
        ];
        for (style, words, down, tone) in words {
            let ink = ui.ink(tone);
            fonts.at(style, k).draw(canvas, words, x, y + down * k, ink);
        }
    }
}
