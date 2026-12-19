//! A sheet: a modal card over a screen or over video. It holds an optional title, its content
//! and an optional row of hints, and grows round the content by its own insets.
//!
//! Over a screen ([`Look::Modal`]) it scrims the whole canvas and centres a dark plate with the
//! card edge. Over video ([`Look::Video`]) it draws no scrim: a black plate with a white edge
//! and a shadow stands at the picture's foot and rises into place. The content paints clipped
//! to the card, and its inset holds a focus plate's outset, so no plate is cut. A list in a
//! sheet scrolls under its own edge.
//!
//! The plate is dark on every ground, so the sheet's ink is light on every ground: on a pale
//! one its edge, title, hints and content paint with the dark look's ink.

use crate::glyphs::{hint_bar, hint_bar_size, Hint, HintKey};
use crate::theme::{
    corner, fill, panel, soft_shadow, stroke, Fonts, Frame, PanelStroke, Tone, Type, SHEET_FILL,
};
use skia_safe::{Canvas, Color4f, RRect, Rect};
use std::cell::Cell;

/// The content's inset from the card's sides, dp: rows of the block corner, so the card's
/// corner nests theirs. More than a focus plate's outset, so the plate lies inside the card.
const SIDE: f64 = 8.0;
/// The content's inset from the card's top and foot, dp.
const END: f64 = 12.0;
/// The title's band over the content, dp, and its baseline in it.
const TITLE_BAND: f64 = 50.0;
const TITLE_BASE: f64 = 38.0;
/// The title's least inset from the card's sides, dp.
const TITLE_SIDE: f64 = 16.0;
/// Air between the content and the row of hints, dp.
const HINT_AIR: f64 = 8.0;
/// The most of the area's width a card takes.
const WIDTH_SHARE: f32 = 0.92;
/// The most of the area's height a card takes over a screen, and over video, where the ring
/// above it stays in sight.
const MODAL_SHARE: f32 = 0.9;
const VIDEO_SHARE: f32 = 0.6;
/// The scrim over a screen, and how far past the area it reaches, dp: the area is the
/// content's rectangle, and the canvas may be translated for insets or a transition.
const SCRIM: Color4f = Color4f::new(0.0, 0.0, 0.0, 0.45);
const SCRIM_REACH: f32 = 2000.0;
/// Over video: the plate, the edge, the card's air over the picture's foot and how far it
/// rises into place, dp; its shadow's drop, blur and strength.
const VIDEO_FILL: Color4f = Color4f::new(0.0, 0.0, 0.0, 0.78);
const VIDEO_EDGE: Color4f = Color4f::new(1.0, 1.0, 1.0, 0.22);
const VIDEO_FOOT: f32 = 16.0;
const VIDEO_RISE: f32 = 28.0;
const SHADOW_DROP: f32 = 4.0;
const SHADOW_BLUR: f32 = 12.0;
const SHADOW: f32 = 0.4;

/// Where a sheet lies.
#[derive(Clone, Copy)]
pub enum Look {
    /// Over a console screen: scrimmed, centred.
    Modal,
    /// Over video, at the picture's foot. `rise`, 0 to 1, fades it in and lifts it into place.
    Video { rise: f32 },
}

/// What a sheet holds besides its content.
pub struct Sheet<'a> {
    /// A sheet's title: what it asks or names.
    pub title: Option<&'a str>,
    /// The keys the sheet answers to, in a row at its foot.
    pub hints: &'a [Hint],
    /// The card's width, dp.
    pub width: f64,
    /// The content's height, dp.
    pub height: f64,
    pub look: Look,
}

/// The frame a sheet paints with on `ui`'s ground: `None` where `ui`'s ink is light already,
/// else `ui` with the dark look's ink. Its element ledger starts empty.
fn ink(ui: &Frame) -> Option<Frame> {
    let pale = ui.ink.scrim.r > 0.5;
    pale.then(|| Frame {
        glyphs: ui.glyphs,
        opacity: ui.opacity,
        in_layer: Cell::new(ui.in_layer.get()),
        ..Frame::new(
            Frame::default().ink,
            ui.reduce_motion,
            ui.reduced_ui,
            ui.side_inset,
        )
    })
}

/// The most room `s` gives its content in `area`, px: its card's width less its insets, and the
/// card's tallest less its title, its hints and its insets. A content that takes more is cut.
pub fn room(fonts: &Fonts, ui: &Frame, area: Rect, s: &Sheet, k: f64) -> (f64, f64) {
    let (_, hints_h) = hint_bar_size(fonts, s.hints, ui.glyphs, k);
    let air = if hints_h > 0.0 { HINT_AIR * k } else { 0.0 };
    let title = if s.title.is_some() { TITLE_BAND } else { 0.0 };
    let w = (s.width * k).min(f64::from(area.width() * WIDTH_SHARE));
    let share = match s.look {
        Look::Modal => MODAL_SHARE,
        Look::Video { .. } => VIDEO_SHARE,
    };
    let tall = f64::from(area.height() * share);
    let h = tall - (2.0 * END + title) * k - hints_h - air;
    (w - 2.0 * SIDE * k, h.max(0.0))
}

/// Draws `s` in `area` and its content through `body`, which takes the frame to paint with
/// and the content's rectangle, px, and paints clipped to the card. The title paints over the
/// content. Returns the card's rectangle and each hint's box, px.
pub fn draw(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    area: Rect,
    s: &Sheet,
    k: f64,
    body: impl FnOnce(&Frame, Rect),
) -> (Rect, Vec<(HintKey, Rect)>) {
    let light = ink(ui);
    let ui = light.as_ref().unwrap_or(ui);
    let kf = k as f32;
    let (hints_w, hints_h) = hint_bar_size(fonts, s.hints, ui.glyphs, k);
    let title = if s.title.is_some() { TITLE_BAND } else { 0.0 };
    let air = if hints_h > 0.0 { HINT_AIR * k } else { 0.0 };
    let w = (s.width as f32 * kf).min(area.width() * WIDTH_SHARE);
    let tall = ((END + title + s.height + END) as f32 * kf) + (hints_h + air) as f32;
    let card = match s.look {
        Look::Modal => {
            canvas.draw_rect(
                area.with_outset((SCRIM_REACH * kf, SCRIM_REACH * kf)),
                &fill(SCRIM),
            );
            let h = tall.min(area.height() * MODAL_SHARE);
            let card = Rect::from_xywh(area.center_x() - w / 2.0, area.center_y() - h / 2.0, w, h);
            let edge = PanelStroke::Edge;
            panel(
                canvas,
                ui,
                card,
                corner::CARD as f32,
                Some(SHEET_FILL),
                edge,
                kf,
            );
            card
        }
        Look::Video { rise } => {
            let h = tall.min(area.height() * VIDEO_SHARE);
            let x = area.left + (area.width() - w) / 2.0;
            let y = area.bottom - h - VIDEO_FOOT * kf + (1.0 - rise) * VIDEO_RISE * kf;
            let card = Rect::from_xywh(x, y, w, h);
            let r = corner::CARD as f32 * kf;
            let shadow = soft_shadow(SHADOW * rise, SHADOW_BLUR * kf);
            let drop = card.with_offset((0.0, SHADOW_DROP * kf));
            canvas.draw_rrect(RRect::new_rect_xy(drop, r, r), &shadow);
            let plate = Color4f {
                a: VIDEO_FILL.a * rise,
                ..VIDEO_FILL
            };
            canvas.draw_rrect(RRect::new_rect_xy(card, r, r), &fill(plate));
            let edge = Color4f {
                a: VIDEO_EDGE.a * rise,
                ..VIDEO_EDGE
            };
            canvas.draw_rrect(RRect::new_rect_xy(card, r, r), &stroke(edge, kf.max(1.0)));
            card
        }
    };
    let content = Rect::from_ltrb(
        card.left + SIDE as f32 * kf,
        card.top + (END + title) as f32 * kf,
        card.right - SIDE as f32 * kf,
        card.bottom - END as f32 * kf - (hints_h + air) as f32,
    );
    let r = corner::CARD as f32 * kf;
    canvas.save();
    canvas.clip_rrect(RRect::new_rect_xy(card, r, r), None, true);
    body(ui, content);
    canvas.restore();
    if let Some(text) = s.title {
        let name = fonts.at(Type::NAME, k);
        let tw = f64::from(name.measure(text));
        let (cx, left) = (f64::from(card.center_x()), f64::from(card.left));
        let x = (cx - tw / 2.0).max(left + TITLE_SIDE * k);
        let base = f64::from(card.top) + (END + TITLE_BASE) * k;
        let max_w = f64::from(w) - 2.0 * TITLE_SIDE * k;
        name.draw_clipped(canvas, text, x, base, ui.ink(Tone::FULL), max_w);
    }
    let mut hints = Vec::new();
    if hints_h > 0.0 {
        let x = f64::from(card.center_x()) - hints_w / 2.0;
        let foot = f64::from(card.bottom) - END * k;
        hints = hint_bar(canvas, ui, fonts, s.hints, ui.glyphs, x, foot, k).rects;
    }
    (card, hints)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::el::{El, Id, Tree};

    /// A sheet whose content is one focus target flush with the content's edges, at two scales:
    /// the target's plate lies whole inside the card.
    #[test]
    fn a_sheet_never_cuts_the_plate_of_its_content() {
        let fonts = crate::theme::test_fonts(&[]);
        let ui = Frame::default();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 700)).unwrap();
        let c = surface.canvas();
        let area = Rect::from_wh(900.0, 700.0);
        let hints = [Hint::new(HintKey::Back, "Back")];
        let id = Id::new("only", 0);
        for k in [0.75, 1.35] {
            let s = Sheet {
                title: Some("Title"),
                hints: &hints,
                width: 400.0,
                height: 120.0,
                look: Look::Modal,
            };
            let mut tree = Tree::new();
            tree.set_focus(Some(id));
            for _ in 0..30 {
                crate::el::frame_begins();
                draw(c, &ui, &fonts, area, &s, k, |ui, content| {
                    let whole = Rect::from_wh(content.width(), content.height());
                    let corner = (corner::BLOCK * k) as f32;
                    let target = El::paint(|_, _| {}).id(id).focusable(corner);
                    let frame = tree.layout(El::column().child(target.place(whole)), content);
                    tree.paint_focus(c, ui, frame, k as f32, 1.0 / 60.0);
                });
            }
            let drawn = crate::el::drawn();
            assert_eq!(drawn.len(), 1, "at {k}: one plate");
            assert!(!drawn[0].cut(), "at {k}: {:?}", drawn[0]);
        }
    }
}
