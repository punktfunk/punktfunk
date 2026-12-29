//! A page's rows in small: what a list that orders them shows beside itself. Each row has its name
//! over its covers, and a cover without a picture is an even tile.

use super::card::Card;
use super::collection::draw_deck;
use crate::art::Pic;
use crate::render::{Look, Painted, Painter};
use crate::theme::{art_sampling, corner, fill, shaded, space, wash, Fonts, Frame, Tone, Type};
use crate::view::prelude::*;
use crate::widgets::cover::{crop, draw_mark};
use crate::widgets::framed::TALL;
use skia_safe::canvas::SrcRectConstraint;
use skia_safe::{Canvas, RRect, Rect};

/// How high a cover is, how wide the desktop and a collection are, and the one that is open.
const HIGH: f64 = 45.0;
const TILE_W: f64 = 64.0;
const OPEN_W: f64 = 80.0;
const COLLECTION_H: f64 = 30.0;
/// A collection's covers from its sides, and the corner of one.
const COLLECTION_PAD: f64 = 4.0;
const DECK_CORNER: f64 = 1.5;
/// The corner of all of them, and the space between two.
const CORNER: f64 = 3.0;
const GAP: f64 = 6.0;
/// Between two rows, and from the card's edge to them with what the card has itself.
const ROWS_GAP: f64 = 16.0;
const PAD: f64 = corner::CARD - space::LIST_INSET;

/// What stands in a row, in the order of its page.
#[derive(Clone, PartialEq)]
pub(crate) enum Thumb {
    /// What has no picture, as the desktop.
    Tile,
    /// A title, with its picture once that is here, else its mark.
    Cover(Option<Pic>, Option<String>),
    /// The one that is open.
    Open(Option<Pic>, Option<String>),
    /// The covers of its titles, each where it is here.
    Collection(Vec<Option<Pic>>),
}

#[derive(Clone, PartialEq)]
pub(crate) struct SmallRow {
    pub(crate) name: String,
    /// It is the one that a person is about to change.
    pub(crate) on: bool,
    pub(crate) thumbs: Vec<Thumb>,
}

/// The `rows` in one card. Nothing in it takes focus.
#[component]
pub(crate) fn SmallRows(rows: Vec<SmallRow>) -> Element {
    rsx! {
        Card {
            row { fill: true,
                column { width: PAD }
                column { grow: true, least: 0.0, gap: ROWS_GAP,
                    column { height: PAD - ROWS_GAP }
                    for (i, SmallRow { name, on, thumbs }) in rows.into_iter().enumerate() {
                        column { key: "{i}", fill: true, gap: GAP,
                            text {
                                style: Type::FINE,
                                tone: if on { Tone::FULL } else { Tone::THIRD },
                                "{name}"
                            }
                            paint {
                                fill: true,
                                height: thumbs.iter().map(|t| size(t).1).fold(0.0, f64::max),
                                painter: Painted::new(Covers(thumbs)),
                            }
                        }
                    }
                    column { height: PAD - ROWS_GAP }
                }
            }
        }
    }
}

fn size(thumb: &Thumb) -> (f64, f64) {
    match thumb {
        Thumb::Tile => (TILE_W, HIGH),
        Thumb::Cover(..) => (HIGH * TALL, HIGH),
        Thumb::Open(..) => (OPEN_W, HIGH),
        Thumb::Collection(_) => (TILE_W, COLLECTION_H),
    }
}

#[derive(PartialEq)]
struct Covers(Vec<Thumb>);

impl Painter for Covers {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        let mut left = rect.left;
        for thumb in &self.0 {
            let (w, h) = size(thumb);
            let at = Rect::from_xywh(left, rect.top, (w * k) as f32, (h * k) as f32);
            if at.right > rect.right {
                return;
            }
            let round = (CORNER * k) as f32;
            let at_round = RRect::new_rect_xy(at, round, round);
            match thumb {
                Thumb::Cover(Some(pic), _) | Thumb::Open(Some(pic), _) => {
                    canvas.save();
                    canvas.clip_rrect(at_round, None, true);
                    let part = crop(&pic.0, at);
                    canvas.draw_image_rect_with_sampling_options(
                        &pic.0,
                        Some((&part, SrcRectConstraint::Strict)),
                        at,
                        art_sampling(),
                        &shaded(),
                    );
                    canvas.restore();
                }
                _ => {
                    canvas.draw_rrect(at_round, &fill(ui.fg(wash::TAB)));
                    if let Thumb::Cover(_, Some(mark)) | Thumb::Open(_, Some(mark)) = thumb {
                        draw_mark(canvas, mark, at, k, ui.ink(Tone::TEXT));
                    }
                    if let Thumb::Collection(covers) = thumb {
                        let inner = (COLLECTION_PAD * k) as f32;
                        let room = at.with_inset((inner, inner));
                        draw_deck(canvas, ui, covers, |_| 1.0, room, DECK_CORNER, k);
                    }
                }
            }
            left = at.right + (GAP * k) as f32;
        }
    }
}
