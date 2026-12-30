//! A tag over the stream: a few words on a dark plate, that name a side, a key or what the ring
//! would do. It stands on the picture, so it is dark on every palette and its words are light.

use super::rows::fitted;
use crate::render::{Look, Painted, Painter};
use crate::theme::{corner, size, surface, Fonts, Frame, Tone, Type};
use crate::view::prelude::*;
use crate::widgets::{self, TAG_ON_STREAM};
use skia_safe::{Canvas, Rect};

/// A tag's sides to its words, to the players at its end, and between those, design units.
const AIR: f64 = 11.0;
const PLAYERS_AIR: f64 = 8.0;
const GAP: f64 = 6.0;
/// How strong its plate covers the picture.
const STRENGTH: f32 = 0.66;

/// `players` stand at its end, a number each.
#[component]
pub(crate) fn Tag(words: String, #[props(default)] players: Vec<widgets::Tag>) -> Element {
    rsx! {
        paint { least: 0.0, painter: Painted::new(Plate { words, players }) }
    }
}

#[derive(PartialEq)]
struct Plate {
    words: String,
    players: Vec<widgets::Tag>,
}

impl Painter for Plate {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let words = f64::from(fonts.at(Type::LEGEND, k).measure(&self.words)) / k;
        let players = self.players.len() as f64 * (GAP + TAG_ON_STREAM);
        let end = if self.players.is_empty() {
            AIR
        } else {
            PLAYERS_AIR
        };
        ((AIR + words + players + end) as f32, size::TAG_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let light = ui.on_dark();
        let ui = light.as_ref().unwrap_or(ui);
        surface::tag(canvas, ui, rect, corner::CONTROL, STRENGTH, k);
        let (cy, side) = (f64::from(rect.center_y()), TAG_ON_STREAM * k);
        let mut end = f64::from(look.room.right) - AIR * k;
        if !self.players.is_empty() {
            end = f64::from(look.room.right) - PLAYERS_AIR * k;
        }
        for player in self.players.iter().rev() {
            let at = Rect::from_xywh(
                (end - side) as f32,
                (cy - side / 2.0) as f32,
                side as f32,
                side as f32,
            );
            widgets::tag(canvas, ui, fonts, *player, at);
            end -= side + GAP * k;
        }
        let x = f64::from(look.room.left) + AIR * k;
        let words = fonts.at(Type::LEGEND, k);
        fitted(
            canvas,
            &words,
            &self.words,
            x,
            cy,
            ui.ink(Tone::TEXT),
            end - x,
        );
    }
}
