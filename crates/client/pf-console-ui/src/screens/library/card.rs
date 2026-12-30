//! One title as the Games tab draws it, after the Apple library's card.
//!
//! The 2:3 poster carries state only: the Running badge top-right, or the title's files
//! badge when it isn't installed or is downloading. Under it run two lines, both always
//! filled: the title, cut at the end, and the meta line ([`meta`]). Every card stands the
//! same height under every sort. The focus plate is the lift, so the card never grows. The
//! host desk tile and the focused-title band sit here too.

use crate::library::{LibraryGame, DESKTOP_ID};
use crate::model::HostRow;
use crate::theme::{
    art_sampling, card, corner, fill, CardState, Fonts, Frame, PanelStroke, Tone, Type,
    ONLINE_GREEN,
};
use crate::widgets::cover::{crop, draw_poster_placeholder};
use crate::widgets::{Lead, Look, Pill, Size};
use skia_safe::{
    Canvas, Color4f, FilterMode, Image, Matrix, MipmapMode, RRect, Rect, SamplingOptions, TileMode,
};
use std::borrow::Cow;

const TEXT_GAP: f64 = 8.0;
const TITLE_LINE: f64 = 16.5;
const LINE_GAP: f64 = 2.0;
const META_LINE: f64 = 15.0;
/// The title's ink when the card is not focused, and the meta line's.
const TITLE_REST: f32 = 0.72;
const META_INK: f32 = 0.6;
/// A badge stands this far in from the cover's top-right corner, design units.
const BADGE_INSET: f64 = 7.0;
/// The running badge's dark green word on its fixed green, on every palette.
const RUNNING_INK: Color4f = Color4f::new(0.04, 0.10, 0.05, 1.0);
/// The files badge's dark plate, which reads over any poster, and its white.
const FILES_PLATE: Color4f = Color4f::new(0.0, 0.0, 0.0, 0.72);
const FILES_INK: Color4f = Color4f::new(1.0, 1.0, 1.0, 0.94);
/// The offline dot's strength on a desk tile.
const OFFLINE_DOT: f32 = 0.28;
/// The two baselines under the poster, design units from its foot.
const TITLE_BASE: f64 = TEXT_GAP + TITLE_LINE * 0.78;
const META_BASE: f64 = TEXT_GAP + TITLE_LINE + LINE_GAP + META_LINE * 0.76;
/// The host desk tile, design units.
pub(super) const DESK_W: f64 = 224.0;
pub(super) const DESK_H: f64 = 124.0;
/// Height under the poster, design units: the title line and the meta line.
pub(super) const fn text_h() -> f64 {
    TEXT_GAP + TITLE_LINE + LINE_GAP + META_LINE
}

/// The meta line under `g`'s title, as every front-end writes it
/// ([`pf_client_core::library_rows::tile_meta`]). The desktop tile's is its `host`'s name.
pub(super) fn meta<'a>(g: &'a LibraryGame, host: &'a str, stat: Option<&str>) -> Cow<'a, str> {
    match g.id == DESKTOP_ID {
        true => Cow::Borrowed(host),
        false => pf_client_core::library_rows::tile_meta(g, stat),
    }
}

/// What one card shows besides its poster.
pub(super) struct Card<'a> {
    pub game: &'a LibraryGame,
    pub art: Option<&'a Image>,
    pub title: &'a str,
    /// The line under the title ([`meta`]).
    pub meta: &'a str,
    pub focused: bool,
    /// The captions' width where it is wider than the card, px; else 0.
    pub caption_w: f64,
}

impl Card<'_> {
    /// The card in `r`: the poster `ch` px tall, the title and the meta line under it.
    /// `alpha` is the entrance fade, carried by every piece's paint.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        r: Rect,
        ch: f64,
        k: f64,
        alpha: f32,
    ) {
        let cover = Rect::from_xywh(r.left, r.top, r.width(), ch as f32);
        paint_cover(canvas, ui, fonts, self.game, self.art, cover, k, alpha);
        paint_badges(canvas, ui, fonts, self.game, cover, k, alpha);
        let ui = ui.dim(alpha);
        let (x, w) = (f64::from(r.left), f64::from(r.width()).max(self.caption_w));
        let foot = f64::from(cover.bottom);
        let title = match self.focused {
            true => ui.ink(Tone::FULL),
            false => ui.fg(TITLE_REST),
        };
        let base = foot + TITLE_BASE * k;
        fonts
            .at(Type::NOTE, k)
            .draw_clipped(canvas, self.title, x, base, title, w);
        let base = foot + META_BASE * k;
        fonts
            .at(Type::FINE, k)
            .draw_clipped(canvas, self.meta, x, base, ui.fg(META_INK), w);
    }
}

/// A poster cropped to fill `cell`, or the placeholder. `alpha` is the poster's own.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_cover(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    game: &LibraryGame,
    art: Option<&Image>,
    cell: Rect,
    k: f64,
    alpha: f32,
) {
    let corner = (crate::theme::corner::COVER * k) as f32;
    let rr = RRect::new_rect_xy(cell, corner, corner);
    let Some(img) = art else {
        canvas.save();
        canvas.clip_rrect(rr, None, true);
        draw_poster_placeholder(canvas, ui, fonts, Some(game), cell, k, alpha);
        canvas.restore();
        return;
    };
    let key = (img.unique_id(), corner.to_bits());
    // One mip level and not the blend of two, at a third of the time: a row's covers are cut in
    // one frame.
    let near = SamplingOptions::new(FilterMode::Linear, MipmapMode::Nearest);
    let cut = |canvas: &Canvas| fill_cover(canvas, img, rr, 1.0, near);
    if crate::kept::draw(canvas, key, cell, alpha, cut) {
        return;
    }
    fill_cover(canvas, img, rr, alpha, art_sampling());
}

/// `img` cropped to fill `rr`, sampled afresh as `how` says.
fn fill_cover(canvas: &Canvas, img: &Image, rr: RRect, alpha: f32, how: SamplingOptions) {
    let cell = *rr.rect();
    let src = crop(img, cell);
    // Shader rrect, not clip+image: coverage AA, no clip-stack per card.
    let (sx, sy) = (cell.width() / src.width(), cell.height() / src.height());
    let mut local = Matrix::scale((sx, sy));
    local.post_translate((cell.left - src.left * sx, cell.top - src.top * sy));
    if let Some(shader) = img.to_shader((TileMode::Clamp, TileMode::Clamp), how, Some(&local)) {
        // Opaque: Skia modulates the shader by paint alpha; 0 draws nothing.
        let mut p = crate::theme::shaded();
        p.set_shader(shader);
        p.set_alpha_f(alpha);
        canvas.draw_rrect(rr, &p);
    }
}

/// What `game`'s cover in `rect` says over its art: the running badge, else the files'
/// badge while the title downloads or is not installed. `alpha` is the cover's.
pub(super) fn paint_badges(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    game: &LibraryGame,
    rect: Rect,
    k: f64,
    alpha: f32,
) {
    if game.running {
        let green = Look::Fill(faded(ONLINE_GREEN, alpha));
        let label = pf_l10n::client::lib_badge_running();
        let badge = Pill::new(Size::Badge, green, label).ink(faded(RUNNING_INK, alpha));
        corner_badge(canvas, ui, fonts, badge, rect, k);
    } else if let Some(b) = game.install.as_ref().and_then(|f| {
        pf_client_core::library::TileBadge::for_title(Some(&f.install), f.download.as_ref())
    }) {
        files_badge(canvas, ui, fonts, rect, k, alpha, &b);
    }
}

/// A title's files in `rect`'s top-right: a mark and `42 %`, `26 GB` or `Not installed`, on
/// a dark plate that reads over any poster.
fn files_badge(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    rect: Rect,
    k: f64,
    alpha: f32,
    badge: &pf_client_core::library::TileBadge,
) {
    let plate = Look::Fill(faded(FILES_PLATE, alpha));
    let mut pill = Pill::new(Size::Badge, plate, &badge.text).ink(faded(FILES_INK, alpha));
    let icon = match badge.icon {
        "alert" => "triangle-alert",
        name => name,
    };
    if let Some(icon) = crate::icons::by_name(icon) {
        pill = pill.lead(Lead::Icon(icon));
    }
    corner_badge(canvas, ui, fonts, pill, rect, k);
}

/// `badge` in `rect`'s top-right, [`BADGE_INSET`] in.
fn corner_badge(canvas: &Canvas, ui: &Frame, fonts: &Fonts, badge: Pill, rect: Rect, k: f64) {
    let (bw, bh) = (badge.measure(fonts, k), badge.height(k));
    let pad = BADGE_INSET * k;
    let x = f64::from(rect.right) - pad - bw;
    let y = f64::from(rect.top) + pad;
    let r = Rect::from_xywh(x as f32, y as f32, bw as f32, bh as f32);
    badge.paint(canvas, ui, fonts, r, k);
}

/// `c` at `alpha` of its own opacity.
fn faded(c: Color4f, alpha: f32) -> Color4f {
    Color4f {
        a: c.a * alpha,
        ..c
    }
}

/// A host's desk in the Desktops row: OS mark and presence up top, name and what OK does
/// below — "Resume <title>" in green when the host has a game up.
pub(super) fn desk_tile(canvas: &Canvas, ui: &Frame, fonts: &Fonts, h: &HostRow, r: Rect, k: f64) {
    let corner = corner::BLOCK as f32;
    let ui = &card(
        canvas,
        ui,
        r,
        corner,
        PanelStroke::QUIET,
        CardState::Live,
        k as f32,
    );
    let pad = 16.0 * k;
    let (l, t) = (f64::from(r.left) + pad, f64::from(r.top) + pad);
    let side = 26.0 * k;
    let mark = Rect::from_xywh(l as f32, t as f32, side as f32, side as f32);
    match crate::os_marks::os_mark(&h.os, mark) {
        Some(path) => {
            canvas.draw_path(&path, &fill(ui.ink(Tone::TEXT)));
        }
        None => {
            if let Some(icon) = crate::icons::by_name(crate::library::DESKTOP_ICON) {
                let (cx, cy) = (mark.center_x(), mark.center_y());
                let ink = ui.ink(Tone::TEXT);
                crate::icons::draw_icon(canvas, icon, cx, cy, side as f32, k as f32, ink);
            }
        }
    }
    let dot = if h.online {
        ui.live()
    } else {
        ui.fg(OFFLINE_DOT)
    };
    let rd = 4.0 * k;
    let at = (
        (f64::from(r.right) - pad - rd) as f32,
        (t + side / 2.0) as f32,
    );
    if !h.unasked {
        canvas.draw_circle(at, rd as f32, &fill(dot));
    }
    let w = f64::from(r.width()) - 2.0 * pad;
    let status_base = f64::from(r.bottom) - pad - 2.0 * k;
    let (line, ink) = (pf_l10n::client::lib_desktop(), ui.ink(Tone::SECOND));
    let status = fonts.at(Type::NOTE, k);
    status.draw_clipped(canvas, line, l, status_base, ink, w);
    let name_base = status_base - 21.0 * k;
    let name = fonts.at(Type::TILE, k);
    name.draw_clipped(canvas, &h.name, l, name_base, ui.ink(Tone::FULL), w);
}

/// What the focused-title band says: the title, the provenance line under it, and the
/// cache note that leads that line.
pub(super) struct TitleBand<'a> {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub note: Option<&'a str>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The title and the meta line stand inside the text height, one under the other:
    /// neither touches the poster, the other line or the card's foot.
    #[test]
    fn the_two_lines_fit_the_text_height() {
        let fonts = crate::theme::build_fonts().unwrap();
        let span = |style: Type, base: f64| {
            let (_, m) = fonts.font(style.weight, style.size).metrics();
            (base + f64::from(m.ascent), base + f64::from(m.descent))
        };
        let title = span(Type::NOTE, TITLE_BASE);
        let meta = span(Type::FINE, META_BASE);
        assert!(
            title.0 >= 0.0,
            "the title stands under the poster: {title:?}"
        );
        assert!(
            title.1 <= meta.0,
            "the lines keep apart: {title:?} {meta:?}"
        );
        assert!(
            meta.1 <= text_h(),
            "the meta line ends in the card: {meta:?}"
        );
        assert_eq!(text_h(), 41.5);
    }

    /// The meta line reads as the shared rule's cases (`tile_meta` in
    /// `clients/shared/library-collate-vectors.json`), and the desktop tile names its host.
    #[test]
    fn the_meta_line_reads_as_the_shared_vectors() {
        let raw = include_str!("../../../../../../clients/shared/library-collate-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).unwrap();
        let game = |id: &str, store: &str, platform: Option<&str>, launcher: bool| LibraryGame {
            id: id.into(),
            title: "Title".into(),
            store: store.into(),
            launcher,
            platform: platform.map(Into::into),
            ..Default::default()
        };
        let cases = file["tile_meta"].as_array().unwrap();
        assert!(!cases.is_empty());
        for c in cases {
            let g = game(
                "steam:1",
                c["store"].as_str().unwrap(),
                c["platform"].as_str(),
                c["launcher"].as_bool().unwrap(),
            );
            assert_eq!(
                meta(&g, "Desk", c["stat"].as_str()),
                c["out"].as_str().unwrap(),
                "{c}"
            );
        }
        let desk = game(DESKTOP_ID, "", None, false);
        assert_eq!(meta(&desk, "Living Room PC", None), "Living Room PC");
    }
}
