//! Pictures the drawing thread keeps where the CPU draws: a cover sampled afresh costs it many
//! times what a copy does, and most of a screen's covers are the same from frame to frame.
//!
//! Where the GPU draws, it keeps them itself, and [`upload`] has it take in a large one ahead of time.

use crate::theme::{art_sampling, shaded};
use skia_safe::{AlphaType, BlendMode, Canvas, IRect, Image, ImageInfo, Pixmap, Rect};
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

/// Pictures kept: more than one screen of the grid shows, so none is drawn twice while it
/// stays in view.
const KEPT: usize = 96;

struct Picture {
    key: u64,
    image: Image,
    /// Rows without a pixel that lets the field through.
    solid: Range<i32>,
}

thread_local! {
    /// The last [`KEPT`] pictures drawn, the newest at the end.
    static PICTURES: RefCell<Vec<Picture>> = const { RefCell::new(Vec::new()) };
    /// What the next [`upload`] takes.
    static FRESH: RefCell<Vec<Image>> = const { RefCell::new(Vec::new()) };
}

/// The next frame has the GPU take in `images`, which nothing has drawn yet.
pub(crate) fn upload_soon(images: impl Iterator<Item = Image>) {
    FRESH.with_borrow_mut(|fresh| fresh.extend(images));
}

/// Has the GPU take in the pictures that came since the last frame. Skia sends one there at its first
/// draw, which for a picture as large as the screen would be the frame in which its page opens. So each
/// is drawn in one pixel, and the console's own field, which is opaque, goes over that.
pub(crate) fn upload(canvas: &Canvas) {
    let fresh = FRESH.take();
    let Some(clip) = canvas.local_clip_bounds() else {
        return;
    };
    // A draw outside of the clip sends nothing. The bounds reach a pixel past it, their middle does not.
    let at = Rect::from_xywh(clip.center_x(), clip.center_y(), 1.0, 1.0);
    for image in fresh {
        canvas.draw_image_rect_with_sampling_options(image, None, at, art_sampling(), &shaded());
    }
}

/// Draws what `paint` draws inside `area`, from the picture kept under `key` where there is
/// one. `key` names everything the picture depends on besides its size, and `paint` draws at
/// full opacity. The picture lies on whole pixels. False, with nothing drawn, on a canvas the
/// GPU draws or one that is scaled: a card on the move is not worth keeping.
pub(crate) fn draw(
    canvas: &Canvas,
    key: impl Hash,
    area: Rect,
    alpha: f32,
    paint: impl FnOnce(&Canvas),
) -> bool {
    let m = canvas.local_to_device_as_3x3();
    if !m.is_translate() || canvas.peek_pixels().is_none() {
        return false;
    }
    let size = (area.width().round() as i32, area.height().round() as i32);
    let color = canvas.image_info().color_type();
    let mut hash = DefaultHasher::new();
    (key, size, color as i32).hash(&mut hash);
    let key = hash.finish();
    let (dx, dy) = (m.translate_x(), m.translate_y());
    let at = ((area.left + dx).round() - dx, (area.top + dy).round() - dy);
    PICTURES.with_borrow_mut(|pictures| {
        let picture = match pictures.iter().position(|p| p.key == key) {
            Some(kept) => pictures.remove(kept),
            None => {
                let info = ImageInfo::new(size, color, AlphaType::Premul, None);
                let Some(mut surface) = skia_safe::surfaces::raster(&info, None, None) else {
                    return false;
                };
                surface.canvas().translate((-area.left, -area.top));
                paint(surface.canvas());
                if pictures.len() >= KEPT {
                    pictures.remove(0);
                }
                let solid = surface.peek_pixels().map_or(0..0, |p| solid_rows(&p));
                let image = surface.image_snapshot();
                Picture { key, image, solid }
            }
        };
        lay(canvas, &picture, at, alpha);
        pictures.push(picture);
        true
    })
}

/// The first run of rows whose every pixel is opaque.
fn solid_rows(pixels: &Pixmap) -> Range<i32> {
    let solid = |y: &i32| {
        (pixels.extract_subset(IRect::from_xywh(0, *y, pixels.width(), 1)))
            .is_some_and(|row| row.compute_is_opaque())
    };
    let first = (0..pixels.height()).find(solid).unwrap_or(0);
    first
        ..(first..pixels.height())
            .find(|y| !solid(y))
            .unwrap_or(pixels.height())
}

/// Copies the picture's solid rows, at half of what blending costs the CPU, and blends the
/// others over what is there.
fn lay(canvas: &Canvas, picture: &Picture, at: (f32, f32), alpha: f32) {
    let Picture { image, solid, .. } = picture;
    let mut p = crate::theme::shaded();
    p.set_alpha_f(alpha);
    if alpha < 1.0 || solid.is_empty() {
        canvas.draw_image(image, at, Some(&p));
        return;
    }
    for (rows, blend) in [
        (0..solid.start, BlendMode::SrcOver),
        (solid.clone(), BlendMode::Src),
        (solid.end..image.height(), BlendMode::SrcOver),
    ] {
        let part = IRect::from_ltrb(0, rows.start, image.width(), rows.end);
        p.set_blend_mode(blend);
        // A clip and not a source rect, for which Skia samples the image.
        canvas.save();
        canvas.clip_rect(Rect::from_irect(part).with_offset(at), None, false);
        canvas.draw_image(image, at, Some(&p));
        canvas.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::fill;
    use skia_safe::{Color, Color4f, RRect};

    /// A kept picture is the one drawn afresh, faded too, on a canvas moved by part of a
    /// pixel as well. It is drawn once a key and size, and never on a scaled canvas.
    #[test]
    fn a_kept_picture_is_the_one_drawn_afresh() {
        let area = Rect::from_xywh(5.0, 3.0, 30.0, 40.0);
        let ink = Color4f::new(0.2, 0.7, 0.4, 1.0);
        let shot = |by: (f32, f32), draw: &dyn Fn(&Canvas)| {
            let mut surface = skia_safe::surfaces::raster_n32_premul((60, 60)).unwrap();
            surface.canvas().clear(Color::from_rgb(40, 20, 90));
            surface.canvas().translate(by);
            draw(surface.canvas());
            let pixels = surface.peek_pixels().unwrap();
            pixels.bytes().unwrap().to_vec()
        };
        let drawn = std::cell::Cell::new(0);
        let card = |canvas: &Canvas, alpha: f32| {
            let ink = Color4f { a: alpha, ..ink };
            canvas.draw_rrect(RRect::new_rect_xy(area, 6.0, 6.0), &fill(ink));
        };
        let kept = |canvas: &Canvas, key: u32, alpha: f32| {
            draw(canvas, key, area, alpha, |canvas| {
                drawn.set(drawn.get() + 1);
                card(canvas, 1.0);
            })
        };
        for alpha in [1.0, 0.5] {
            let fresh = shot((4.0, 2.0), &|c| card(c, alpha));
            for by in [(4.0, 2.0), (4.3, 1.8)] {
                let copy = shot(by, &|c| assert!(kept(c, 1, alpha)));
                let off = copy.iter().zip(&fresh).map(|(a, b)| a.abs_diff(*b)).max();
                assert!(off <= Some(1), "{off:?} at {alpha}, {by:?}");
            }
        }
        assert_eq!(drawn.get(), 1);
        shot((0.0, 0.0), &|c| assert!(kept(c, 2, 1.0)));
        assert_eq!(drawn.get(), 2);
        shot((0.0, 0.0), &|c| {
            c.scale((0.9, 0.9));
            assert!(!kept(c, 1, 1.0));
        });
        assert_eq!(drawn.get(), 2);
    }
}
