//! What the shortcuts page and one shortcut look like.

use super::{actions, grid_legend, keep, pad_names, pad_style, Field, Over, PAD_GRID};
use super::{PageMsg, RowMsg, ShortcutRowScreen, ShortcutsScreen};
use crate::glyphs::{chord_height, chord_width, draw_chord, GlyphStyle};
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{space, Fonts, Frame, Tone, Type};
use crate::view::kit::{named, AtFoot, KeyTray, ListPage, Named, Picker, RowCards, Sheet};
use crate::view::{prelude::*, Drawn};
use crate::widgets::sheet::Shape;
use crate::widgets::RowSpec;
use pf_client_core::overlay_actions::{key_legend, CatalogueGroup, KEY_GRID};
use pf_client_core::shortcuts::{Press, Trigger};
use pf_l10n::client;
use skia_safe::{Canvas, Rect};

/// What the page says over its rows, and goes up with them.
fn lead(words: &str) -> Element {
    rsx! {
        text { style: Type::BODY, tone: Tone::SECOND, "{words}" }
    }
}

// --- the page --------------------------------------------------------------------------------

/// Every binding, an Add for each device, and Reset.
fn page(rows: Vec<RowSpec>) -> Element {
    rsx! {
        ListPage {
            {lead(client::shortcuts_lead())}
            RowCards {
                rows,
                onpick: |i| send(PageMsg::Choose(i)),
                onfocus: |i| send(PageMsg::On(i)),
            }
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

// --- one shortcut ----------------------------------------------------------------------------

/// The recorder's sheet, dp: its width, and the air over the chord. That one's keys stand on the
/// sheet's own inset at the foot, and their place is kept while none is held.
const RECORDER_W: f64 = 560.0;
const CHORD_AIR: f64 = space::CONTROL_GAP;

/// The binding's rows or the question's answers, and what lies over them.
#[derive(Clone, PartialEq)]
pub(crate) struct RowShows {
    question: Option<String>,
    rows: Vec<RowSpec>,
    over: Option<Above>,
}

#[derive(Clone, PartialEq)]
enum Above {
    Actions {
        groups: Vec<CatalogueGroup>,
        current: String,
    },
    Tray {
        keys: Named,
        chosen: Vec<&'static str>,
        at: Option<String>,
    },
    /// The recorder, with the chord so far.
    Recorder(Option<Chord>),
}

fn row(shows: RowShows) -> Element {
    let RowShows {
        question,
        rows,
        over,
    } = shows;
    let asks = question.is_some();
    let press = Field::Press.id();
    let press = rows
        .iter()
        .find(|row| row.id.as_ref() == Some(&press))
        .cloned();
    let onclose = |()| send(RowMsg::Close);
    let types = matches!(over, Some(Above::Tray { .. }));
    let over = over.map(|over| match over {
        Above::Actions { groups, current } => rsx! {
            Picker { groups, current, onpick: |id| send(RowMsg::Action(id)), onclose }
        },
        Above::Tray { keys, chosen, at } => rsx! {
            KeyTray { keys, chosen, at, row: press, onpick: |key| send(RowMsg::Key(key)), onclose }
        },
        Above::Recorder(chord) => rsx! {
            // A press on the screen is no pad's button and no way out.
            Sheet {
                title: client::shortcuts_record_prompt().to_string(),
                width: RECORDER_W,
                height: CHORD_AIR + chord_height(1.0),
                shape: Shape::Card,
                stays: true,
                onclose,
                if let Some(chord) = chord {
                    paint { fill: true, grow: true, painter: Painted::new(chord) }
                }
            }
        },
    });
    // The keys stand under the rows, and what else there is over all of the page.
    let (keys, over) = match types {
        true => (over, None),
        false => (None, over),
    };
    rsx! {
        column { fill: true, grow: true, least: 0.0, onback: move |_| if asks { send(RowMsg::Close) },
            ListPage {
                keys: rsx! { {keys} },
                if let Some(words) = question {
                    {lead(&words)}
                }
                RowCards {
                    rows,
                    onpick: |i| send(RowMsg::Choose(i)),
                    onadjust: |(i, by)| send(RowMsg::Change(i, by)),
                    onfocus: |i| send(RowMsg::On(i)),
                }
            }
            AtFoot { {over} }
        }
    }
}

impl Drawn for ShortcutRowScreen {
    type Props = RowShows;
    const COMPONENT: fn(RowShows) -> Element = row;

    fn props(&self, ctx: &Ctx) -> RowShows {
        // The fields change with the trigger and with the question: each is its id.
        let row = |field: super::Field| RowSpec {
            id: Some(field.id()),
            ..self.spec(field, ctx)
        };
        RowShows {
            question: self.question(ctx),
            rows: self.fields(ctx).into_iter().map(row).collect(),
            over: self.over.as_ref().map(|over| self.above(over, ctx)),
        }
    }
}

impl ShortcutRowScreen {
    fn above(&self, over: &Over, ctx: &Ctx) -> Above {
        match over {
            Over::Actions => Above::Actions {
                groups: actions(&self.scope.settings(ctx), ctx.device.platform),
                current: self.draft.action.id(),
            },
            Over::Keys => {
                let key = match &self.draft.trigger {
                    Trigger::Key { key, .. } => key.as_str(),
                    Trigger::Pad { .. } => "",
                };
                let all = KEY_GRID.iter().flat_map(|row| row.iter().copied());
                Above::Tray {
                    keys: named(&KEY_GRID, key_legend),
                    chosen: all.filter(|name| *name == key).collect(),
                    at: Some(key.into()),
                }
            }
            Over::Buttons => Above::Tray {
                keys: named(&PAD_GRID, grid_legend(pad_names(ctx, self.client))),
                chosen: self.chosen_buttons(),
                at: None,
            },
            Over::Recorder(recorder) => {
                let buttons = Some(recorder.chord.clone()).filter(|b| !b.is_empty());
                Above::Recorder(buttons.map(|buttons| Chord::of(buttons, self.client, ctx)))
            }
        }
    }
}

/// The buttons held so far, as the pad in hand draws them.
#[derive(Clone, PartialEq)]
struct Chord {
    press: Press,
    style: GlyphStyle,
}

impl Chord {
    fn of(buttons: Vec<u32>, client: super::Client, ctx: &Ctx) -> Chord {
        let hold = false;
        let words = Trigger::Pad { buttons, hold }.chord(pad_names(ctx, client));
        Chord {
            press: Press::Keys(keep(&words)),
            // Nintendo letters are the pad's own already: its style would swap them again.
            style: match pad_style(ctx) {
                GlyphStyle::Nintendo | GlyphStyle::GameCube => GlyphStyle::Letters,
                style => style,
            },
        }
    }
}

impl Painter for Chord {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let Chord { press, style } = *self;
        let x = f64::from(rect.center_x()) - chord_width(fonts, press, style, k) / 2.0;
        let y = f64::from(rect.bottom) - chord_height(k) / 2.0;
        draw_chord(canvas, ui, fonts, press, style, x, y, k);
    }
}
