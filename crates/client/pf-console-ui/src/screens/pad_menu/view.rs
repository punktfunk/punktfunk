//! What a controller's menu looks like. The rows stand in one card on the left, the focused row's
//! note under it; on the right, where the side is wide enough, the controller drawn large over every
//! player's tag. On a narrow side these stand under the note, as far as there is room.

use super::{percent, Msg, PadMenuScreen, Row};
use crate::glyphs::GlyphStyle;
use crate::model::PadTestState;
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{corner, panel, space, CardState, Fonts, Frame, PanelStroke, Tone, Type};
use crate::view::kit::List;
use crate::view::{prelude::*, Drawn};
use crate::widgets::pad::{art_for, draw_pad, Drawing};
use crate::widgets::{tag, RowSpec, Tag, ROW_H, TAG_ON_CARD};
use punktfunk_core::config::GamepadPref;
use skia_safe::{colors, Canvas, Rect};
use std::rc::Rc;

/// The card's width, dp. The rows stand [`INSET`] in, so the focus plate keeps air to the card's
/// line.
const CARD_W: f64 = 520.0;
const INSET: f64 = space::LIST_INSET;
/// Between the card and the column beside it, and the least width that column needs to show, dp.
const COLUMN_GAP: f64 = 48.0;
const COLUMN_MIN: f64 = 240.0;

#[component]
pub(crate) fn View(
    rows: Vec<RowSpec>,
    note: String,
    style: GlyphStyle,
    pref: GamepadPref,
    players: Vec<Player>,
) -> Element {
    let art = use_hook(|| Rc::new(Drawing::new(art_for(Some(pref)))));
    let n = rows.len() as f64;
    let high = n * ROW_H + (n - 1.0) * space::LIST_ROW_GAP + 2.0 * INSET;
    let players = |beside: bool| {
        Painted::new(Players {
            art: art.clone(),
            all: players.clone(),
            beside,
        })
    };
    rsx! {
        column { fill: true, grow: true, least: 0.0, edge: true,
            column { height: space::CARD_GAP }
            column { fill: true, grow: true, least: 0.0,
                // As tall as its rows, or as what the note leaves, which has room for the longest of
                // all: so it stays as it is while focus moves.
                column {
                    fill: true,
                    max_width: CARD_W,
                    height: high,
                    least: ROW_H + 2.0 * INSET,
                    padding: INSET,
                    List {
                        rows,
                        card: true,
                        onpick: |i| send(Msg::Choose(i)),
                        onadjust: |(i, by)| send(Msg::Step(i, by)),
                        onseek: |(_, to)| send(Msg::Seek(to)),
                        onfocus: |i| send(Msg::On(i)),
                    }
                    // Over the rows: their soft edge would blur its line.
                    paint {
                        pin: Pin { x: Align::Fill, y: Align::Fill, air: 0.0 },
                        painter: Painted::new(Outline),
                    }
                }
                column { height: space::CONTROL_GAP }
                paint { fill: true, max_width: CARD_W, painter: Painted::new(Note { words: note, style }) }
                paint { fill: true, grow: true, painter: players(false) }
                paint {
                    pin: Pin { x: Align::Fill, y: Align::Fill, air: 0.0 },
                    painter: players(true),
                }
            }
        }
    }
}

impl Drawn for PadMenuScreen {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let mut players: Vec<_> = (ctx.pads.iter())
            .filter_map(|p| {
                Some(Player {
                    number: p.number?,
                    name: p.name.clone(),
                    held: p.held.is_some(),
                    this: p.id == self.id,
                })
            })
            .collect();
        players.sort_by_key(|p| p.number);
        let row = |row: &Row| RowSpec {
            id: Some(row.id()),
            ..self.row(*row, ctx)
        };
        ViewProps {
            rows: self.rows.iter().map(row).collect(),
            note: self.note(ctx),
            style: self.style,
            pref: self.pref,
            players,
        }
    }
}

impl PadMenuScreen {
    fn row(&self, row: Row, ctx: &Ctx) -> RowSpec {
        let label = match row {
            Row::Forget if self.armed => pf_l10n::console::console_pad_forget_armed(),
            _ => row.label(),
        };
        let value = match row {
            Row::Player => Some(self.number(ctx).map(|n| n.to_string()).unwrap_or_default()),
            Row::Test | Row::Rumble => Some(row.verb().into()),
            Row::SpeakerVolume => {
                let v = ctx.settings.pad_speaker_volume(&self.key);
                return RowSpec::slider(label, percent(v), f32::from(v) / 100.0);
            }
            Row::Identify | Row::ChangeOrder | Row::TurnOff | Row::Forget => None,
        };
        RowSpec {
            label: label.into(),
            value,
            adjustable: row == Row::Player,
            danger: row == Row::Forget,
            ..RowSpec::default()
        }
    }
}

#[derive(PartialEq)]
struct Outline;

impl Painter for Outline {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        let round = corner::nest(corner::SHEET_ROW, INSET) as f32;
        panel(canvas, ui, rect, round, None, PanelStroke::Edge, k as f32);
    }
}

/// What the focused row does, in the room of the longest note any row has.
#[derive(PartialEq)]
struct Note {
    words: String,
    style: GlyphStyle,
}

impl Painter for Note {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let width = f64::from(width.unwrap_or(CARD_W as f32));
        let font = fonts.at(Type::CAPTION, k);
        let tallest = (Row::ALL.iter())
            .flat_map(|r| [r.detail(self.style, false), r.detail(self.style, true)])
            .map(|note| font.leading_height(&note, colors::WHITE, width * k))
            .fold(0.0, f64::max);
        (width as f32, (tallest / k) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (x, y, w) = (rect.left.into(), rect.top.into(), rect.width().into());
        let ink = ui.ink(Tone::SECOND);
        fonts
            .at(Type::CAPTION, k)
            .leading(canvas, &self.words, ink, x, y, w);
    }
}

/// The drawing's widest, the least height worth drawing it at, and its air over the tags, dp.
const ART_W: f64 = 500.0;
const ART_MIN: f64 = 90.0;
const ART_AIR: f64 = 36.0;
/// This controller's tag, another player's, and the most between two tags' centres, dp.
const TAG_THIS: f64 = 2.0 * TAG_ON_CARD;
const TAG_OTHER: f64 = 34.0;
const TAG_PITCH: f64 = 150.0;

/// A player as the row of tags shows it.
#[derive(Clone, PartialEq)]
pub(crate) struct Player {
    number: u8,
    name: String,
    held: bool,
    /// Its menu this is.
    this: bool,
}

/// The controller drawn as large as there is room over every player's tag, the block centred in
/// it. A room too short for the drawing keeps the tags; one too short for the tags draws nothing.
/// "This controller" stands whole under its tag. The other players' names wrap to two lines under
/// theirs, and stand only when every one of them is whole.
struct Players {
    art: Rc<Drawing>,
    all: Vec<Player>,
    /// It has the page from the card's top on, and draws beside the card where the page is wide
    /// enough. The one with what is left under the note draws where it is not.
    beside: bool,
}

impl PartialEq for Players {
    fn eq(&self, other: &Players) -> bool {
        Rc::ptr_eq(&self.art, &other.art) && (&self.all, self.beside) == (&other.all, other.beside)
    }
}

impl Painter for Players {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, page: Rect, k: f64, _: &Look) {
        let to_column = CARD_W + COLUMN_GAP;
        if self.beside != (f64::from(page.width()) >= (to_column + COLUMN_MIN) * k) {
            return;
        }
        let (left, top) = match self.beside {
            true => (to_column, 0.0),
            false => (0.0, space::CARD_GAP),
        };
        let (left, top) = (page.left + (left * k) as f32, page.top + (top * k) as f32);
        let room = Rect { left, top, ..page };
        let players = &self.all;
        let (strong, caption) = (fonts.at(Type::STRONG, k), fonts.at(Type::CAPTION, k));
        let (w, h) = (f64::from(room.width()), f64::from(room.height()));
        let gap = space::MARK_GAP * k;
        let this_name = pf_l10n::console::console_pad_this_controller();
        let this_w = f64::from(strong.measure(this_name));
        let other = ui.dim(CardState::Resting.share(false));
        let other_ink = other.ink(Tone::TEXT);
        let others: Vec<&str> = (players.iter())
            .filter(|p| !p.this)
            .map(|p| p.name.as_str())
            .collect();
        // One line each where the room allows, else two.
        let widest = (others.iter())
            .map(|n| caption.measure(n))
            .fold(0.0, f32::max);
        let pitch = (TAG_PITCH * k)
            .max(f64::from(widest).max(this_w) + gap)
            .min(w / players.len().max(1) as f64);
        let name_w = pitch - gap;
        let line = caption.leading_height("0", other_ink, name_w);
        let names = this_w <= name_w
            && others
                .iter()
                .all(|n| whole(caption, n, other_ink, name_w, 2.0 * line));
        let names_h = (others.iter())
            .filter(|_| names)
            .map(|n| caption.leading_height(n, other_ink, name_w))
            .fold(
                strong.leading_height(this_name, ui.ink(Tone::FULL), this_w + 1.0),
                f64::max,
            );
        let tags_h = TAG_THIS * k + gap + names_h;
        if h < tags_h {
            return;
        }
        let art = self.art.art;
        let fit = ((ART_W * k).min(w) / f64::from(art.w))
            .min((h - tags_h - ART_AIR * k) / f64::from(art.h));
        let art_h = f64::from(art.h) * fit;
        let drawn = art_h >= ART_MIN * k;
        let block = if drawn { art_h + ART_AIR * k } else { 0.0 } + tags_h;
        let top = f64::from(room.top) + (h - block).max(0.0) / 2.0;
        let cx = f64::from(room.center_x());
        if drawn {
            let x = cx - f64::from(art.w) * fit / 2.0;
            let rest = PadTestState::default();
            draw_pad(canvas, ui, fonts, &self.art, &rest, None, x, top, fit, k);
        }
        // Every player's tag on one line, this one large; the others keep a resting card's share.
        let cy = top + block - tags_h + TAG_THIS * k / 2.0;
        let words_top = cy + TAG_THIS * k / 2.0 + gap;
        for (i, p) in players.iter().enumerate() {
            let mid = cx + pitch * (i as f64 + 0.5 - players.len() as f64 / 2.0);
            let side = if p.this { TAG_THIS } else { TAG_OTHER } * k;
            let square = Rect::from_xywh(
                (mid - side / 2.0) as f32,
                (cy - side / 2.0) as f32,
                side as f32,
                side as f32,
            );
            let tag_ui = if p.this { ui } else { &other };
            tag(
                canvas,
                tag_ui,
                fonts,
                Tag {
                    held: p.held,
                    ..Tag::player(p.number)
                },
                square,
            );
            if p.this {
                // Whole and inside the room, though it reaches past its pitch.
                let half = this_w / 2.0;
                let at = mid.clamp(f64::from(room.left) + half, f64::from(room.right) - half);
                let ink = ui.ink(Tone::FULL);
                strong.centered(canvas, this_name, ink, at, words_top, this_w + 1.0);
            } else if names {
                caption.centered(canvas, &p.name, other_ink, mid, words_top, name_w);
            }
        }
    }
}

/// `text` wraps at `max_w` into no more than `most` high, with no word broken.
fn whole(
    font: crate::theme::Styled,
    text: &str,
    ink: skia_safe::Color4f,
    max_w: f64,
    most: f64,
) -> bool {
    let words = text
        .split_whitespace()
        .all(|w| f64::from(font.measure(w)) <= max_w);
    words && font.leading_height(text, ink, max_w) <= most + 0.5
}
