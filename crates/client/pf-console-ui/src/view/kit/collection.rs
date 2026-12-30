//! A collection of titles as a tile of their covers: up to [`FAN`](crate::widgets::cover::FAN) of them
//! one behind the other, and under them the collection's name and how many titles it has.
//!
//! A cover that is not here yet has its place as an even card, so that none moves when it comes.

use super::page::page_edge;
use crate::art::Pic;
use crate::render::{Enter, Look, Numbers, Painted, Painter, Speed};
use crate::theme::{corner, fade, size, space, surface, Fonts, Frame, Tone, Type, HALF_CAP};
use crate::view::prelude::*;
use crate::widgets::framed::{one_of_many, waits, Badge, LEADING, TALL};
use skia_safe::{Canvas, Rect};

/// A tile's width for its height: four of them fill a page 1280 wide.
pub(crate) const COLLECTION: f64 = 1.5;
/// Between the covers and the name.
const AIR: f64 = 10.0;
/// A cover from the one before it, to the right and up, as shares of its width and its height.
const BEHIND: [f64; 2] = [0.47, 0.055];

/// How many tiles as high as a shelf's stand side by side with a grid's gap between them, in a page
/// `width` wide whose margins they keep, and how wide each is, so that they fill the row.
pub(crate) fn tiles_across(width: f64) -> (usize, f64) {
    let (room, gap) = (width - 2.0 * page_edge(width), space::GRID_GAP);
    let least = size::COLLECTION_H * COLLECTION;
    let across = ((room + gap) / (least + gap)).floor().max(1.0);
    (across as usize, (room - gap * (across - 1.0)) / across)
}

/// It is a focus target with `id` as its name, `height` high. A first press brings focus, one on the
/// tile that has it picks.
#[component]
pub(crate) fn CollectionTile(
    id: String,
    name: String,
    /// The line under the name.
    line: String,
    /// What groups its titles, in the upper right corner.
    kind: String,
    /// One for each title that it shows, the first in front, with its cover where that is here.
    covers: Vec<Option<Pic>>,
    #[props(default = size::COLLECTION_H)] height: f64,
    /// Where that is not by its height.
    width: Option<f64>,
    /// How it arrives with its page.
    enter: Option<Enter>,
    #[props(default)] on: bool,
    onpick: Option<EventHandler<()>>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let here = covers.iter().map(|c| f64::from(u8::from(c.is_some())));
    let numbers = Numbers(here.collect(), Speed::Eased(fade::APPEAR));
    let kind = Badge {
        words: kind,
        icon: None,
        runs: false,
    };
    rsx! {
        paint {
            id,
            label: "{name}, {line}",
            enter,
            width: width.unwrap_or(height * COLLECTION),
            height,
            focusable: onpick.map(|_| corner::TILE),
            flush: true,
            autofocus: on,
            onfocus: move |_| onfocus.iter().for_each(|f| f.call(())),
            onpress: move |e: Event<()>| {
                if !on {
                    e.prevent_default();
                }
            },
            onactivate: move |_| onpick.iter().for_each(|f| f.call(())),
            numbers,
            painter: Painted::new(Face { name, line, kind, covers }),
        }
    }
}

#[derive(PartialEq)]
struct Face {
    name: String,
    line: String,
    kind: Badge,
    covers: Vec<Option<Pic>>,
}

impl Painter for Face {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn fades(&self) -> bool {
        true
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let faded = look.faded(ui);
        let ui = faded.as_ref().unwrap_or(ui);
        // The focus plate has a face and an edge of its own.
        let rest = ui.dim(1.0 - look.focus as f32);
        surface::rest(canvas, &rest, rect, corner::TILE, k);
        let pad = space::CARD_INSET * k;
        let (left, foot) = (f64::from(rect.left) + pad, f64::from(rect.bottom) - pad);
        let room = f64::from(rect.width()) - 2.0 * pad;

        let mut under = foot;
        for (style, words, tone) in [
            (Type::FINE, &self.line, Tone::THIRD),
            (Type::TILE, &self.name, Tone::FULL),
        ] {
            let (font, high) = (fonts.at(style, k), style.size * LEADING * k);
            let base = under - high / 2.0 + font.size() * HALF_CAP;
            font.draw_clipped(canvas, words, left, base, ui.ink(tone), room);
            under -= high + space::LINE_GAP * k;
        }
        let deck = Rect::new(
            rect.left + pad as f32,
            rect.top + pad as f32,
            rect.right - pad as f32,
            (under + (space::LINE_GAP - AIR) * k) as f32,
        );
        let come = |i: usize| look.numbers.get(i).map_or(1.0, |n| n.pos.clamp(0.0, 1.0));
        draw_deck(canvas, ui, &self.covers, come, deck, corner::COVER, k);
        let inner = rect.with_inset((pad as f32, pad as f32));
        self.kind.paint_in(canvas, ui, fonts, inner, true, k);
    }
}

/// `covers` in `room`, as high as three of them need it: the first in front at the lower left, and each
/// further one behind it, to the right and up. `come` says how far a picture is there. With none it is
/// an empty frame.
pub(super) fn draw_deck(
    canvas: &Canvas,
    ui: &Frame,
    covers: &[Option<Pic>],
    come: impl Fn(usize) -> f64,
    room: Rect,
    corner: f64,
    k: f64,
) {
    let most = crate::widgets::cover::FAN as f64 - 1.0;
    let high = f64::from(room.height()) / (1.0 + most * BEHIND[1]);
    let wide = high * TALL;
    let front = Rect::from_xywh(
        room.left,
        room.bottom - high as f32,
        wide as f32,
        high as f32,
    );
    if covers.is_empty() {
        waits(canvas, ui, front, k);
    }
    for (i, cover) in covers.iter().enumerate().rev() {
        let by = i as f64;
        let at = front.with_offset((
            (by * BEHIND[0] * wide) as f32,
            (-by * BEHIND[1] * high) as f32,
        ));
        one_of_many(canvas, ui, cover.as_ref(), come(i) as f32, at, corner, k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_fill_the_row_between_the_margins() {
        for (width, across) in [(390.0, 1), (800.0, 2), (1280.0, 4), (1920.0, 6)] {
            let (n, wide) = tiles_across(width);
            assert_eq!(n, across, "{width}");
            let row = wide * n as f64 + space::GRID_GAP * (n - 1) as f64;
            assert!(
                (row + 2.0 * page_edge(width) - width).abs() < 0.01,
                "{width}: {row}"
            );
        }
    }
}
