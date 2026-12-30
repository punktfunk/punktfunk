//! A cover, and what stands in for one: a poster cropped to its cell, and the face of a title that has
//! no poster.

use crate::theme::{art_sampling, fill, Frame};
use skia_safe::{Canvas, Color4f, Image, Matrix, RRect, Rect, TileMode};

/// The covers that a collection's tile shows. More of them vanish behind the first at its size.
pub(crate) const FAN: usize = 3;

/// The centred part of `img` with `cell`'s aspect.
pub(crate) fn crop(img: &Image, cell: Rect) -> Rect {
    let (iw, ih) = (img.width() as f32, img.height() as f32);
    let aspect = cell.width() / cell.height();
    if iw / ih > aspect {
        let sw = ih * aspect;
        Rect::from_xywh((iw - sw) / 2.0, 0.0, sw, ih)
    } else {
        let sh = iw / aspect;
        Rect::from_xywh(0.0, (ih - sh) / 2.0, iw, sh)
    }
}

/// The cover cropped to the shape of `front` ([`crop`]), filling the round-rect with one shader, at
/// `alpha`.
///
/// Not `clip_rrect` + `draw_image_rect`: a turned round-rect clip falls back to a clip mask, one for
/// each cover in every frame.
pub(crate) fn draw_cover(canvas: &Canvas, img: &Image, front: Rect, rr: RRect, alpha: f32) {
    let src = crop(img, front);
    let (sx, sy) = (front.width() / src.width(), front.height() / src.height());
    let mut local = Matrix::scale((sx, sy));
    local.post_translate((front.left - src.left * sx, front.top - src.top * sy));
    let Some(shader) = img.to_shader(
        (TileMode::Clamp, TileMode::Clamp),
        art_sampling(),
        Some(&local),
    ) else {
        return;
    };
    // Opaque: Skia modulates a shader by the paint's alpha, so a transparent
    // placeholder here draws nothing.
    let mut p = crate::theme::shaded();
    p.set_shader(shader);
    p.set_alpha_f(alpha);
    canvas.draw_rrect(rr, &p);
}

/// Accent mixed into an opaque face ([`crate::theme::card_face`]). Launcher is louder.
const FACE_TINT: f32 = 0.20;
const LAUNCHER_FACE_TINT: f32 = 0.38;

/// Own function so the contrast test asserts this colour, not a re-derived one.
pub(super) fn placeholder_face(ui: &Frame, launcher: bool) -> Color4f {
    ui.card_face(if launcher {
        LAUNCHER_FACE_TINT
    } else {
        FACE_TINT
    })
}

/// A mark's share of the shorter side of the face it stands on: a launcher's own, and an icon.
const BRAND: f32 = 0.44;
const ICON: f32 = 0.34;

/// There is a mark for `token`, a title's [`icon`](crate::library::LibraryGame::icon).
pub(crate) fn has_mark(token: &str) -> bool {
    let any = Rect::from_wh(1.0, 1.0);
    let brand = || crate::launcher_icons::launcher_mark(token, any).is_some();
    !token.is_empty() && (brand() || crate::icons::by_name(token).is_some())
}

/// The mark for `token` in the middle of `face`: a launcher's own, else the icon of that name.
pub(crate) fn draw_mark(canvas: &Canvas, token: &str, face: Rect, k: f64, ink: Color4f) {
    let short = face.width().min(face.height());
    let (at, half) = (face.center(), short * BRAND / 2.0);
    let room = Rect::new(at.x - half, at.y - half, at.x + half, at.y + half);
    if let Some(path) = crate::launcher_icons::launcher_mark(token, room) {
        canvas.draw_path(&path, &fill(ink));
    } else if let Some(icon) = crate::icons::by_name(token) {
        crate::icons::draw_icon(canvas, icon, at.x, at.y, short * ICON, k as f32, ink);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{contrast, over};

    /// Coverless monogram vs face must contrast on every palette. Side cards overlap: alpha leaks.
    #[test]
    fn a_coverless_card_reads_on_every_palette() {
        for p in &crate::palette::PALETTES {
            let ui = &crate::theme::Frame::new(crate::theme::Ink::of(p), false, false, 0.0);
            for launcher in [false, true] {
                let face = placeholder_face(ui, launcher);
                assert_eq!(face.a, 1.0, "{} face is translucent", p.id);
                let c = contrast(over(ui.fg(0.85), face), face);
                assert!(c > 3.0, "the monogram is unreadable on {}: {c:.2}:1", p.id);
            }
        }
    }
}
