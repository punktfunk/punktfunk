//! The Games tab's Collections row: one tile per platform or store group.
//!
//! [`crate::collate`] groups the shelf's list. OK on a tile pushes a `LibraryScreen` with
//! the group as its filter rather than a filtered copy, so the art pump, fetch, and shared
//! model never learn a collection exists. A tile is as wide as the home's host tile.

use crate::collate::{regroup, GroupBy, GroupKey};
use crate::library::{initials, LibraryGame};
use crate::theme::{art_sampling, fill, stroke, Fonts, Frame, PanelStroke, W};
use skia_safe::{Canvas, Color4f, Image, Matrix, Point, RRect, Rect, TileMode};
use std::collections::HashMap;

// Same width as home.rs's host tile; the height and corner are this tile's own.
pub(crate) const TILE_W: f64 = 340.0;
pub(crate) const TILE_H: f64 = 224.0;
pub(crate) const TILE_CORNER: f64 = 26.0;
/// Deck depth. Three reads as a shelf; more and the back cards vanish at tile size.
const FAN: usize = 3;

// Reserved even with no covers, so the caption corner and the title rail stay clear.
const FAN_W: f64 = 120.0;
const FAN_H: f64 = 130.0;
// Front cover; the rest are this rect, smaller. 2:3, matching the shelf posters it opens.
const COVER_H: f64 = 118.0;
const COVER_W: f64 = COVER_H * 2.0 / 3.0;
const COVER_CORNER: f64 = 11.0;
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

/// One tile: the filter its drill-in applies and the titles its deck fans.
pub(crate) struct Collection {
    pub key: GroupKey,
    pub label: String,
    pub count: usize,
    /// Indices into the shelf's games, front card first.
    pub fan: Vec<usize>,
}

/// The row's tiles, each group in the order of `sorted`, the whole shelf as sorted
/// ([`regroup`]); none with fewer than two, as [`crate::collate::worth_browsing`] says.
/// Launchers keep their own row.
pub(crate) fn collections(games: &[LibraryGame], sorted: &[usize]) -> Vec<Collection> {
    let groups: Vec<_> = (regroup(games, sorted, GroupBy::Platform).into_iter())
        .filter(|g| g.key != GroupKey::Launchers)
        .collect();
    if groups.len() < 2 {
        return Vec::new();
    }
    groups
        .into_iter()
        .map(|g| Collection {
            count: g.games.len(),
            fan: g.games.iter().copied().take(FAN).collect(),
            key: g.key,
            label: g.label,
        })
        .collect()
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
        (COVER_CORNER * fk) as f32,
        (COVER_CORNER * fk) as f32,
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
    for n in (0..slots).rev() {
        canvas.save();
        canvas.concat(&fan_matrix(front, n, fk));
        match have.get(n) {
            Some(img) => {
                plate(canvas, ui, rr, fk);
                draw_cover(canvas, img, front, rr);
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
        23.0 * k,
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
        ui.fg(0.45),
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

/// Centre-crop to the card's 2:3 and fill the round-rect with one shader.
///
/// Not `clip_rrect` + `draw_image_rect`: a rotated round-rect clip is no longer
/// axis-aligned and falls back to a clip mask (three covers × five tiles = fifteen
/// masks a frame). If this goes back to a clip, `FAN_ROT_DEG` must go to zero with it.
fn draw_cover(canvas: &Canvas, img: &Image, front: Rect, rr: RRect) {
    let (iw, ih) = (img.width() as f32, img.height() as f32);
    let aspect = front.width() / front.height();
    let src = if iw / ih > aspect {
        let sw = ih * aspect;
        Rect::from_xywh((iw - sw) / 2.0, 0.0, sw, ih)
    } else {
        let sh = iw / aspect;
        Rect::from_xywh(0.0, (ih - sh) / 2.0, iw, sh)
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collate::{filtered, SortKey};
    use crate::theme::{contrast, over};

    fn game(id: &str, launcher: bool, platform: Option<&str>) -> LibraryGame {
        LibraryGame {
            id: id.into(),
            title: id.into(),
            store: "steam".into(),
            launcher,
            icon: String::new(),
            platform: platform.map(str::to_string),
            developer: None,
            year: None,
            genres: Vec::new(),
            stats: None,
            running: false,
            endable: false,
            install: None,
            overrides: None,
        }
    }

    /// Launchers have their own row, and a single group is the whole library again.
    #[test]
    fn the_row_leaves_launchers_out_and_needs_two_groups() {
        let one = [
            game("l", true, None),
            game("a", false, None),
            game("b", false, None),
        ];
        let sorted = |games: &[LibraryGame]| filtered(games, SortKey::HostOrder, None);
        assert!(
            collections(&one, &sorted(&one)).is_empty(),
            "a launcher and one store made a row"
        );
        let mut two = one.to_vec();
        two.push(game("p", false, Some("PS2")));
        let row = collections(&two, &sorted(&two));
        let labels: Vec<&str> = row.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["PS2", "Steam"]);
        assert_eq!(row[1].fan, [1, 2], "the deck fans the group's own titles");
    }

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
            // Bold 23 sits on `sub_base - 22`; a full em above the baseline bounds the title's ink.
            let title_top = f64::from(rect.bottom) - pad - 22.0 * k - 23.0 * k;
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
}
