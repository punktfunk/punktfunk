//! A cover, and what stands in for one: a poster cropped to its cell, the face of a title that
//! has no poster, and a collection's tile, a deck of covers fanned over its name.

use crate::collate::GroupKey;
use crate::collections::Collection;
use crate::library::{initials, store_label, LibraryGame};
use crate::theme::{art_sampling, corner, fill, stroke, Fonts, Frame, PanelStroke, W};
use skia_safe::{
    Canvas, Color4f, IRect, Image, Matrix, Point, RRect, Rect, RoundOut as _, TileMode,
};
use std::collections::HashMap;

// Same width as home.rs's host tile; the height and corner are this tile's own.
pub(crate) const TILE_W: f64 = 340.0;
pub(crate) const TILE_H: f64 = 224.0;
pub(crate) const TILE_CORNER: f64 = 22.0;
/// Deck depth. Three reads as a shelf; more and the back cards vanish at tile size.
pub(crate) const FAN: usize = 3;

// Reserved even with no covers, so the caption corner and the title rail stay clear.
const FAN_W: f64 = 120.0;
const FAN_H: f64 = 130.0;
// Front cover; the rest are this rect, smaller. 2:3, matching the shelf posters it opens.
const COVER_H: f64 = 118.0;
const COVER_W: f64 = COVER_H * 2.0 / 3.0;
// Back cards: smaller, higher, further right, and turned. One cue alone is a smaller cover.
const FAN_SCALE_STEP: f64 = 0.07;
const FAN_DX: f64 = 18.0;
const FAN_DY: f64 = -7.0;
const FAN_ROT_DEG: f64 = 6.0;
// Hard round-rect, not a blur: three `MaskFilter`s per tile, fifteen on a live strip.
const PLATE_OUTSET: f64 = 3.0;
const PLATE_DX: f64 = 1.5;
const PLATE_DY: f64 = 2.0;
const PLATE_ALPHA: f32 = 0.38;
/// Full strength, for telling one ink from another.
const WHOLE: f32 = 1.0;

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

/// Collection `c` in `rect`, its deck drawn from the posters `art` holds for `games`.
/// The focus plate is the tile's focus mark, so the tile draws no halo of its own.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_tile(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    c: &Collection,
    games: &[LibraryGame],
    art: &HashMap<String, Image>,
    rect: Rect,
    k: f64,
) {
    crate::theme::panel(
        canvas,
        ui,
        rect,
        TILE_CORNER as f32,
        Some(ui.accent(0.16)),
        PanelStroke::Edge,
        k as f32,
    );

    let pad = 20.0 * k;
    let (l, t) = (f64::from(rect.left) + pad, f64::from(rect.top) + pad);

    // Fixed-size deck, top-left; title runs the full inner width. Scale by the
    // tile, not `k` alone, or a squeezed tile lets the deck hit the title.
    let fk = (f64::from(rect.height()) / TILE_H).min(k);
    let front = Rect::from_xywh(
        l as f32,
        (t + (FAN_H - COVER_H) * fk) as f32,
        (COVER_W * fk) as f32,
        (COVER_H * fk) as f32,
    );
    let rr = RRect::new_rect_xy(
        front,
        (corner::COVER * fk) as f32,
        (corner::COVER * fk) as f32,
    );
    // Compact: a hole in the middle of the deck reads as a draw fault.
    let have: Vec<&Image> = (c.fan.iter())
        .filter_map(|&i| art.get(&games.get(i)?.id))
        .collect();
    // Never deeper than the group has titles. `have` is compact, so covers fill
    // from the front and ghosts trail.
    let slots = FAN.min(c.count.max(1));
    // Device-pixel floor, same as `theme::panel`: a sub-pixel hairline smears.
    let hair = fk.max(1.0) as f32;
    // Back to front so `fan[0]` (sort-first, the group's face) lands on top.
    let deck = |canvas: &Canvas| {
        for n in (0..slots).rev() {
            canvas.save();
            canvas.concat(&fan_matrix(front, n, fk));
            match have.get(n) {
                Some(img) => {
                    plate(canvas, ui, rr, fk);
                    draw_cover(canvas, img, front, rr, 1.0);
                    // Recede toward the ground (`shade` tracks the palette). A colour
                    // filter would cost a `save_layer` per cover — the deck must not.
                    if n > 0 {
                        canvas.draw_rrect(rr, &fill(ui.shade(0.14 * n as f32)));
                    }
                    // Plate under, ink hairline on top: an edge on both palettes.
                    // Stronger rim on back cards; they need the separation more.
                    canvas.draw_rrect(
                        rr.with_inset((hair / 2.0, hair / 2.0)),
                        &stroke(ui.fg(if n == 0 { 0.18 } else { 0.28 }), hair),
                    );
                }
                // Front slot with no art: finished monogram, not a gap. Art-less ROMs stay this.
                None if n == 0 => {
                    plate(canvas, ui, rr, fk);
                    draw_monogram(canvas, ui, fonts, &c.label, front, rr, hair);
                }
                // Empty silhouette, no plate (nothing to cast a shadow). Keeps deck depth
                // so the tile does not change shape as posters arrive.
                None => {
                    canvas.draw_rrect(rr, &fill(ui.shade(0.10)));
                    canvas.draw_rrect(
                        rr.with_inset((hair / 2.0, hair / 2.0)),
                        &stroke(ui.fg(0.12), hair),
                    );
                }
            }
            canvas.restore();
        }
    };
    let ids: Vec<u32> = have.iter().map(|img| img.unique_id()).collect();
    let ink = [ui.shade(WHOLE), ui.fg(WHOLE), ui.accent(WHOLE)].map(|c| c.to_bytes());
    let key = (
        ids,
        slots,
        &c.label,
        fk.to_bits(),
        ink,
        ui.shadow(WHOLE).to_bits(),
    );
    if !crate::kept::draw(canvas, key, fan_area(front, slots, fk), 1.0, deck) {
        deck(canvas);
    }

    // Bottom rail, full inner width — same place the host tile puts name and address.
    let max_w = f64::from(rect.width()) - 2.0 * pad;
    let sub_base = f64::from(rect.bottom) - pad;
    let count = pf_l10n::client::lib_collection_titles(c.count as u64);
    fonts.draw_clipped(
        canvas,
        &count,
        l,
        sub_base,
        W::Regular,
        13.0 * k,
        ui.fg(0.55),
        max_w,
    );
    fonts.draw_clipped(
        canvas,
        &c.label,
        l,
        sub_base - 22.0 * k,
        W::Bold,
        21.0 * k,
        ui.fg(1.0),
        max_w,
    );
    // Platform vs store, so two "Steam" buckets stay distinct. Top-right, the
    // corner the deck leaves clear.
    let kind = match &c.key {
        GroupKey::Store(_) => pf_l10n::client::lib_collection_kind_store(),
        GroupKey::Platform(_) | GroupKey::Other | GroupKey::Launchers => {
            pf_l10n::client::lib_collection_kind_platform()
        }
    };
    let kind_w = f64::from(fonts.measure(kind, W::SemiBold, 11.0 * k));
    // Never left of the deck's reserved corner: a narrow tile would otherwise
    // walk the caption back into the covers. Past the room right of it, it is cut.
    let corner = l + (FAN_W + 10.0) * fk;
    let kind_x = (f64::from(rect.right) - pad - kind_w).max(corner);
    let kind_y = t + 12.0 * k;
    fonts.draw_clipped(
        canvas,
        kind,
        kind_x,
        kind_y,
        W::SemiBold,
        11.0 * k,
        ui.fg(0.55),
        f64::from(rect.right) - pad - corner,
    );
}

/// Transform that places card `n` relative to the front card's rect.
///
/// Pure so the geometry can be asserted without a GPU. The trap is the deck
/// growing past the box it reserves and hitting the title under it.
fn fan_matrix(front: Rect, n: usize, k: f64) -> Matrix {
    let n = n as f64;
    let s = (1.0 - FAN_SCALE_STEP * n) as f32;
    let pivot = Point::new(front.center_x(), front.center_y());
    let mut m = Matrix::translate(((n * FAN_DX * k) as f32, (n * FAN_DY * k) as f32));
    m.pre_rotate((FAN_ROT_DEG * n) as f32, pivot);
    m.pre_scale((s, s), pivot);
    m
}

/// What `slots` cards and their plates cover, on whole pixels.
fn fan_area(front: Rect, slots: usize, k: f64) -> Rect {
    let mut area = front;
    for n in 1..slots {
        area.join(fan_matrix(front, n, k).map_rect(front).0);
    }
    let air = ((PLATE_OUTSET + PLATE_DY) * k) as f32;
    let whole: IRect = area.with_outset((air, air)).round_out();
    Rect::from_irect(whole)
}

/// Contact shadow under one card. Drawn, not sampled from the cover.
fn plate(canvas: &Canvas, ui: &Frame, rr: RRect, k: f64) {
    // Black is weight on a dark field and dirt on a pale one.
    let alpha = ui.shadow(PLATE_ALPHA);
    canvas.draw_rrect(
        rr.with_outset(((PLATE_OUTSET * k) as f32, (PLATE_OUTSET * k) as f32))
            .with_offset(((PLATE_DX * k) as f32, (PLATE_DY * k) as f32)),
        &fill(Color4f::new(0.0, 0.0, 0.0, alpha)),
    );
}

/// The cover cropped to the shape of `front` ([`crop`]), filling the round-rect with one shader, at
/// `alpha`.
///
/// Not `clip_rrect` + `draw_image_rect`: a rotated round-rect clip is no longer
/// axis-aligned and falls back to a clip mask (three covers × five tiles = fifteen
/// masks a frame). If this goes back to a clip, `FAN_ROT_DEG` must go to zero with it.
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

/// Front card when the group has no art: initials on an accent-tinted face.
fn draw_monogram(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    label: &str,
    front: Rect,
    rr: RRect,
    hair: f32,
) {
    // Accent-tinted face, not a fixed near-black: the foreground is itself near-black on
    // pale palettes, so a dark face and a dark glyph vanish into each other.
    canvas.draw_rrect(rr, &fill(ui.accent(0.20)));
    canvas.draw_rrect(
        rr.with_inset((hair / 2.0, hair / 2.0)),
        &stroke(ui.accent(0.5), hair),
    );
    let mono = initials(label);
    // Sized off the card, not `k`: deck cards are smaller than a shelf poster.
    let size = f64::from(front.height()) * 0.30;
    let tw = fonts.measure(&mono, W::Bold, size);
    fonts.draw(
        canvas,
        &mono,
        f64::from(front.center_x() - tw / 2.0),
        f64::from(front.center_y()) + size * 0.36,
        W::Bold,
        size,
        ui.fg(0.85),
    );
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

/// There is a mark for `token`, a title's [`LibraryGame::icon`].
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

/// Coverless cell. Brand mark, else UI mark, else a monogram (launcher: its name). `None`: stale index.
/// `alpha` fades each piece on its own, so an entrance needs no layer per card: on a tiled GPU
/// each layer stores and reloads the whole framebuffer.
pub(crate) fn draw_poster_placeholder(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    game: Option<&LibraryGame>,
    rect: Rect,
    k: f64,
    alpha: f32,
) {
    let ink = |a: f32| {
        let c = ui.fg(a);
        Color4f::new(c.r, c.g, c.b, c.a * alpha)
    };
    // Side cards overlap; glass shows the neighbour. `card_face` tints without alpha.
    let launcher = matches!(game, Some(g) if g.launcher);
    let face = placeholder_face(ui, launcher);
    canvas.draw_rect(
        rect,
        &fill(Color4f::new(face.r, face.g, face.b, face.a * alpha)),
    );
    let Some(game) = game else { return };
    if has_mark(&game.icon) {
        draw_mark(canvas, &game.icon, rect, k, ink(0.85));
        return;
    }
    // Size off the card, not `k`: grid cells are two-thirds the shelf.
    let (glyph, size) = if game.launcher {
        (
            store_label(&game.store).to_string(),
            f64::from(rect.height()) * 0.067,
        )
    } else {
        (initials(&game.title), f64::from(rect.height()) * 0.115)
    };
    let px = size.max(9.0 * k);
    let tw = fonts.measure(&glyph, W::Bold, px);
    fonts.draw(
        canvas,
        &glyph,
        f64::from(rect.left + (rect.width() - tw) / 2.0),
        f64::from(rect.center_y()) + size * 0.36,
        W::Bold,
        px,
        ink(0.85),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{contrast, over};

    /// Tile at `k`, as the Collections row lays it out.
    fn tile(k: f64) -> Rect {
        Rect::from_xywh(100.0, 60.0, (TILE_W * k) as f32, (TILE_H * k) as f32)
    }

    /// Front card of the deck — [`paint_tile`]'s arithmetic.
    fn front_card(rect: Rect, k: f64) -> Rect {
        let pad = 20.0 * k;
        Rect::from_xywh(
            (f64::from(rect.left) + pad) as f32,
            (f64::from(rect.top) + pad + (FAN_H - COVER_H) * k) as f32,
            (COVER_W * k) as f32,
            (COVER_H * k) as f32,
        )
    }

    fn deck_bounds(rect: Rect, k: f64) -> Rect {
        let front = front_card(rect, k);
        let mut b = Rect::new_empty();
        for n in 0..FAN {
            b.join(fan_matrix(front, n, k).map_rect(front).0);
        }
        b
    }

    /// The deck turns and lifts, so its footprint is not the front card. However far
    /// it splays it must stay inside the reserved box and off the title underneath.
    #[test]
    fn the_deck_stays_clear_of_the_tiles_own_text() {
        for k in [0.75, 1.0, 1.5, 2.0, 3.0] {
            let rect = tile(k);
            let (pad, deck) = (20.0 * k, deck_bounds(rect, k));
            let (l, t) = (f64::from(rect.left) + pad, f64::from(rect.top) + pad);
            let slack = 0.05;
            assert!(f64::from(deck.left) >= l - slack, "k={k}: {deck:?}");
            assert!(f64::from(deck.top) >= t - slack, "k={k}: {deck:?}");
            assert!(
                f64::from(deck.right) <= l + FAN_W * k + slack,
                "the deck splays past the corner it leaves for the caption at k={k}: {deck:?}"
            );
            assert!(
                f64::from(deck.bottom) <= t + FAN_H * k + slack,
                "k={k}: {deck:?}"
            );
            // Bold 21 sits on `sub_base - 22`; a full em above the baseline bounds the title's ink.
            let title_top = f64::from(rect.bottom) - pad - 22.0 * k - 21.0 * k;
            assert!(
                f64::from(deck.bottom) < title_top,
                "the deck reaches the title at k={k}: {} vs {title_top}",
                deck.bottom
            );
        }
    }

    /// Every back card is smaller, higher, and further right. One cue alone is a
    /// smaller cover.
    ///
    /// Measured on the card's own top edge, not `map_rect`'s bounds. Rotation
    /// makes the axis-aligned box *wider* than the card, so a shrinking deck
    /// reads as a growing one against the bounds.
    #[test]
    fn the_deck_recedes_in_every_cue_at_once() {
        let front = front_card(tile(1.0), 1.0);
        // Top-left and top-right, mapped: their distance is the card's real width.
        let edge = |n: usize| {
            let m = fan_matrix(front, n, 1.0);
            let src = [
                Point::new(front.left, front.top),
                Point::new(front.right, front.top),
            ];
            let mut dst = [Point::new(0.0, 0.0); 2];
            m.map_points(&mut dst, &src);
            let (dx, dy) = (dst[1].x - dst[0].x, dst[1].y - dst[0].y);
            (f64::from(dx).hypot(f64::from(dy)), m.map_rect(front).0)
        };
        let (mut prev_w, mut prev_box) = edge(0);
        for n in 1..FAN {
            let (w, bounds) = edge(n);
            assert!(w < prev_w, "slot {n} did not shrink: {w} vs {prev_w}");
            // The centre is the pivot, so the bounding box is a fair witness for lift/right.
            assert!(
                bounds.center_y() < prev_box.center_y(),
                "slot {n} did not lift"
            );
            assert!(
                bounds.center_x() > prev_box.center_x(),
                "slot {n} did not step right"
            );
            prev_w = w;
            prev_box = bounds;
        }
    }

    /// Initials of a group with no art must read on every palette, not just the dark one.
    ///
    /// A hardcoded near-black face under the foreground vanishes on pale palettes, where
    /// the foreground is itself near-black.
    #[test]
    fn the_monogram_reads_on_every_palette() {
        for p in &crate::palette::PALETTES {
            let ui = &Frame::new(crate::theme::Ink::of(p), false, false, 0.0);
            let ground = Color4f::new(p.ground.0 as f32, p.ground.1 as f32, p.ground.2 as f32, 1.0);
            // Tile accent over the field, then the badge face, then the glyph. Glass
            // between the first two is omitted: it pushes the backdrop away from the
            // ink at both poles, so this is the harder case.
            let panel = over(ui.accent(0.16), ground);
            let face = over(ui.accent(0.20), panel);
            let glyph = over(ui.fg(0.85), face);
            let c = contrast(glyph, face);
            assert!(c > 3.0, "the monogram is unreadable on {}: {c:.2}:1", p.id);
        }
    }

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
