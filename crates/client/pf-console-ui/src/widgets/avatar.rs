//! A face and a badge, the two small pictures that say who: a profile's face, round, and a
//! host's badge, a rounded square. A screen that shows either draws it from here.
//!
//! A profile's picture arrives as bytes and is decoded off the drawing thread, then kept by
//! URL. Until it is there, or when it will not decode, the face is the profile's initials.

use crate::art::ArtDecoder;
use crate::theme::{fill, stroke, Fonts, Frame, W};
use pf_client_core::host_status::Tile;
use pf_client_core::profiles::{initials, ProfilePick};
use skia_safe::{Canvas, Color4f, Image, Matrix, RRect, Rect, TileMode};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// Decoded at this scale whatever the window: up to 600 across (`ART_CACHE_W` × this), wider
/// than a face on a 4K screen.
const PICTURE_K: f64 = 2.0;

thread_local! {
    /// Pictures on the drawing thread, by URL. Every screen that draws a face reads this one.
    static PICTURES: RefCell<Pictures> = RefCell::new(Pictures::default());
}

#[derive(Default)]
struct Pictures {
    /// `None`: the bytes wouldn't decode, so the initials stay and nothing asks again.
    decoded: HashMap<String, Option<Image>>,
    decoder: ArtDecoder,
}

/// Decode a picture that arrived, off the thread that draws.
pub(crate) fn offer_picture(url: String, bytes: Arc<[u8]>) {
    PICTURES.with_borrow_mut(|p| p.decoder.want(url, bytes, PICTURE_K));
}

/// Pictures the decoder has finished since the last frame.
pub(crate) fn adopt_pictures() {
    PICTURES.with_borrow_mut(|p| p.decoded.extend(p.decoder.finished()));
}

pub(crate) fn picture_known(url: &str) -> bool {
    PICTURES.with_borrow(|p| p.decoded.contains_key(url))
}

/// Ask every time's circle: a question mark on the field.
pub(crate) fn draw_ask(canvas: &Canvas, ui: &Frame, fonts: &Fonts, cx: f32, cy: f32, r: f64) {
    canvas.draw_circle((cx, cy), r as f32, &fill(ui.fg(0.1)));
    let size = r * 0.78;
    let tw = f64::from(fonts.measure("?", W::Bold, size));
    let (x, y) = (f64::from(cx) - tw / 2.0, f64::from(cy) + size * 0.36);
    fonts.draw(canvas, "?", x, y, W::Bold, size, ui.fg(0.92));
}

/// The picture at `url` filling a circle, cropped about its centre. `false` while there is none.
fn draw_picture(canvas: &Canvas, url: &str, cx: f32, cy: f32, r: f32) -> bool {
    PICTURES.with_borrow(|p| {
        let Some(Some(img)) = p.decoded.get(url) else {
            return false;
        };
        let (iw, ih) = (img.width() as f32, img.height() as f32);
        let scale = 2.0 * r / iw.min(ih);
        let mut local = Matrix::scale((scale, scale));
        local.post_translate((cx - iw * scale / 2.0, cy - ih * scale / 2.0));
        let tile = (TileMode::Clamp, TileMode::Clamp);
        let Some(shader) = img.to_shader(tile, crate::theme::art_sampling(), Some(&local)) else {
            return false;
        };
        let mut paint = crate::theme::shaded();
        paint.set_anti_alias(true);
        paint.set_shader(shader);
        canvas.draw_circle((cx, cy), r, &paint);
        true
    })
}

/// A profile's face without its letters: its picture, or a circle in its accent and the ink that its
/// initials take on that.
pub(crate) fn draw_disc(
    canvas: &Canvas,
    ui: &Frame,
    accent: Option<&str>,
    picture: Option<&str>,
    cx: f32,
    cy: f32,
    r: f64,
) -> Option<Color4f> {
    if picture.is_some_and(|url| draw_picture(canvas, url, cx, cy, r as f32)) {
        return None;
    }
    let bg = (accent.and_then(crate::theme::hex_rgb)).unwrap_or_else(|| ui.accent(1.0));
    canvas.draw_circle((cx, cy), r as f32, &fill(bg));
    let luma = crate::theme::luma((f64::from(bg.r), f64::from(bg.g), f64::from(bg.b)));
    Some(if luma > 0.6 {
        Color4f::new(0.06, 0.06, 0.09, 1.0)
    } else {
        Color4f::new(1.0, 1.0, 1.0, 1.0)
    })
}

/// What stands on the face of a profile with this name.
pub(crate) fn letters(name: &str) -> String {
    match initials(name) {
        none if none.is_empty() => "?".into(),
        letters => letters,
    }
}

/// A profile's face in a circle of radius `r` at `cx, cy`: its picture, else its initials on
/// its accent.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_face(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    name: &str,
    accent: Option<&str>,
    picture: Option<&str>,
    cx: f32,
    cy: f32,
    r: f64,
) {
    let Some(ink) = draw_disc(canvas, ui, accent, picture, cx, cy, r) else {
        return;
    };
    let letters = letters(name);
    let size = r * 0.78;
    let tw = f64::from(fonts.measure(&letters, W::Bold, size));
    fonts.draw(
        canvas,
        &letters,
        f64::from(cx) - tw / 2.0,
        f64::from(cy) + size * 0.36,
        W::Bold,
        size,
        ink,
    );
}

/// A remembered pick, small: its face on the palette's accent; `None` is Ask every time.
pub(crate) fn draw_pick(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    pick: Option<&ProfilePick>,
    cx: f32,
    cy: f32,
    r: f64,
) {
    match pick {
        Some(p) => draw_face(
            canvas,
            ui,
            fonts,
            &p.display_name,
            None,
            p.avatar.as_deref(),
            cx,
            cy,
            r,
        ),
        None => draw_ask(canvas, ui, fonts, cx, cy, r),
    }
}

/// The host badge's side and its corners, design units.
pub(crate) const BADGE: f64 = 52.0;
pub(crate) const BADGE_CORNER: f64 = 14.0;

/// The host's badge with its OS mark, else its initial, in `tile`'s state: lit is the accent
/// with the mark in on-accent ink, asleep a grey face with the mark in quieter ink, outline
/// an accent line round an accent wash. Decorative: the name beside it states the host.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_badge(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    name: &str,
    os: &str,
    tile: Tile,
    x: f64,
    y: f64,
    k: f64,
) {
    let side = BADGE * k;
    let badge = Rect::from_xywh(x as f32, y as f32, side as f32, side as f32);
    let corner = (BADGE_CORNER * k) as f32;
    let rr = RRect::new_rect_xy(badge, corner, corner);
    let (face, ink) = match tile {
        Tile::Lit => (ui.accent(1.0), ui.on_accent()),
        Tile::Asleep => (ui.fg(0.14), ui.fg(0.7)),
        Tile::Outline => (ui.accent(0.14), ui.accent(1.0)),
    };
    canvas.draw_rrect(rr, &fill(face));
    if tile == Tile::Outline {
        canvas.draw_rrect(rr, &stroke(ui.accent(0.45), k.max(1.0) as f32));
    }
    // ~54% of the badge so the mark sits on it, not cropped to it. `os_mark`
    // letterboxes a non-square master.
    let mark = 28.0 * k;
    let (cx, cy) = (x + side / 2.0, y + side / 2.0);
    let inner = Rect::from_xywh(
        (cx - mark / 2.0) as f32,
        (cy - mark / 2.0) as f32,
        mark as f32,
        mark as f32,
    );
    if let Some(path) = crate::os_marks::os_mark(os, inner) {
        canvas.draw_path(&path, &fill(ink));
        return;
    }
    let letter: String = name
        .trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "•".to_string());
    let size = 25.0 * k;
    let tw = fonts.measure(&letter, W::Bold, size) as f64;
    fonts.draw(
        canvas,
        &letter,
        cx - tw / 2.0,
        cy + size * 0.36,
        W::Bold,
        size,
        ink,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture fills the face's circle and nothing past it; bytes that won't decode leave none.
    #[test]
    fn a_picture_draws_once_it_decodes_and_fills_its_circle() {
        let mut art = skia_safe::surfaces::raster_n32_premul((40, 20)).unwrap();
        art.canvas().clear(skia_safe::Color::RED);
        let png = art
            .image_snapshot()
            .encode(None, skia_safe::EncodedImageFormat::PNG, 100)
            .unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((64, 64)).unwrap();
        assert!(!draw_picture(surface.canvas(), "/kid", 32.0, 32.0, 32.0));

        offer_picture("/kid".into(), png.as_bytes().into());
        offer_picture("/bad".into(), vec![1u8, 2, 3].into());
        adopt_pictures();
        assert!(picture_known("/bad"));
        assert!(!draw_picture(surface.canvas(), "/bad", 32.0, 32.0, 32.0));
        assert!(draw_picture(surface.canvas(), "/kid", 32.0, 32.0, 32.0));

        let pixmap = surface.peek_pixels().unwrap();
        assert_eq!(pixmap.get_color((32, 32)), skia_safe::Color::RED);
        assert_eq!(pixmap.get_color((1, 1)).a(), 0, "the corner is outside it");
    }
}
