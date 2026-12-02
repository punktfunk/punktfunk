//! One title as the Games tab draws it, after the Apple library's card.
//!
//! The 2:3 poster carries state only: the Running badge top-right, or the title's files
//! badge when it isn't installed or is downloading. Under it run two lines, both always
//! filled: the title, cut at the end, and the meta line ([`meta`]). Every card stands the
//! same height under every sort. The focus plate is the lift, so the card never grows. The
//! host desk tile, the section heading and the focused-title band sit here too.

use super::art::draw_poster_placeholder;
use crate::library::{LibraryGame, DESKTOP_ID};
use crate::model::HostRow;
use crate::theme::{art_sampling, fill, Fonts, Frame, PanelStroke, W};
use skia_safe::{Canvas, Color4f, Image, Matrix, RRect, Rect, TileMode};
use std::borrow::Cow;

/// Poster corner, design units.
pub(super) const COVER_CORNER: f64 = 11.0;
const TEXT_GAP: f64 = 8.0;
const TITLE: f64 = 13.0;
const TITLE_LINE: f64 = 16.5;
const LINE_GAP: f64 = 2.0;
const META: f64 = 11.5;
const META_LINE: f64 = 15.0;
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
        paint_badges(canvas, fonts, self.game, cover, k, alpha);
        let ink = |a: f32| {
            let c = ui.fg(a);
            Color4f::new(c.r, c.g, c.b, c.a * alpha)
        };
        let (x, w) = (f64::from(r.left), f64::from(r.width()));
        let foot = f64::from(cover.bottom);
        let title = ink(if self.focused { 1.0 } else { 0.72 });
        let base = foot + TITLE_BASE * k;
        fonts.draw_clipped(canvas, self.title, x, base, W::Medium, TITLE * k, title, w);
        let base = foot + META_BASE * k;
        fonts.draw_clipped(
            canvas,
            self.meta,
            x,
            base,
            W::Regular,
            META * k,
            ink(0.6),
            w,
        );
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
    let corner = (COVER_CORNER * k) as f32;
    let rr = RRect::new_rect_xy(cell, corner, corner);
    let Some(img) = art else {
        canvas.save();
        canvas.clip_rrect(rr, None, true);
        draw_poster_placeholder(canvas, ui, fonts, Some(game), cell, k, alpha);
        canvas.restore();
        return;
    };
    let src = crop(img, cell);
    // Shader rrect, not clip+image: coverage AA, no clip-stack per card.
    let (sx, sy) = (cell.width() / src.width(), cell.height() / src.height());
    let mut local = Matrix::scale((sx, sy));
    local.post_translate((cell.left - src.left * sx, cell.top - src.top * sy));
    if let Some(shader) = img.to_shader(
        (TileMode::Clamp, TileMode::Clamp),
        art_sampling(),
        Some(&local),
    ) {
        // Opaque: Skia modulates the shader by paint alpha; 0 draws nothing.
        let mut p = crate::theme::shaded();
        p.set_shader(shader);
        p.set_alpha_f(alpha);
        canvas.draw_rrect(rr, &p);
    }
}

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

/// What `game`'s cover in `rect` says over its art: the running badge, else the files'
/// badge while the title downloads or is not installed. `alpha` is the cover's.
pub(super) fn paint_badges(
    canvas: &Canvas,
    fonts: &Fonts,
    game: &LibraryGame,
    rect: Rect,
    k: f64,
    alpha: f32,
) {
    if game.running {
        running_badge(canvas, fonts, rect, k, alpha);
    } else if let Some(b) = game.install.as_ref().and_then(|f| {
        pf_client_core::library::TileBadge::for_title(Some(&f.install), f.download.as_ref())
    }) {
        files_badge(canvas, fonts, rect, k, alpha, &b);
    }
}

/// The running badge in `rect`'s top-right. Fixed green on every palette; `alpha` is the
/// cover's.
pub(super) fn running_badge(canvas: &Canvas, fonts: &Fonts, rect: Rect, k: f64, alpha: f32) {
    let label = pf_l10n::client::lib_badge_running();
    let size = 11.0 * k;
    let tw = f64::from(fonts.measure(label, W::SemiBold, size));
    let (bw, bh) = (tw + 14.0 * k, 19.0 * k);
    let pad = 7.0 * k;
    let x = f64::from(rect.right) - pad - bw;
    let y = f64::from(rect.top) + pad;
    let r = Rect::from_xywh(x as f32, y as f32, bw as f32, bh as f32);
    canvas.draw_rrect(
        RRect::new_rect_xy(r, r.height() / 2.0, r.height() / 2.0),
        &fill(faded(crate::theme::ONLINE_GREEN, alpha)),
    );
    let ink = Color4f::new(0.04, 0.10, 0.05, alpha);
    fonts.draw(
        canvas,
        label,
        x + 7.0 * k,
        y + bh / 2.0 + size * 0.36,
        W::SemiBold,
        size,
        ink,
    );
}

/// A title's files in `rect`'s top-right: a mark and `42 %`, `26 GB` or `Not installed`, on
/// a dark plate that reads over any poster.
fn files_badge(
    canvas: &Canvas,
    fonts: &Fonts,
    rect: Rect,
    k: f64,
    alpha: f32,
    badge: &pf_client_core::library::TileBadge,
) {
    let size = 11.0 * k;
    let mark = 12.0 * k;
    let tw = f64::from(fonts.measure(&badge.text, W::SemiBold, size));
    let (bw, bh) = (tw + mark + 18.0 * k, 19.0 * k);
    let pad = 7.0 * k;
    let x = f64::from(rect.right) - pad - bw;
    let y = f64::from(rect.top) + pad;
    let r = Rect::from_xywh(x as f32, y as f32, bw as f32, bh as f32);
    canvas.draw_rrect(
        RRect::new_rect_xy(r, r.height() / 2.0, r.height() / 2.0),
        &fill(Color4f::new(0.0, 0.0, 0.0, 0.72 * alpha)),
    );
    let ink = Color4f::new(1.0, 1.0, 1.0, 0.94 * alpha);
    let icon = match badge.icon {
        "alert" => "triangle-alert",
        name => name,
    };
    if let Some(icon) = crate::icons::by_name(icon) {
        let (cx, cy) = (x + 6.0 * k + mark / 2.0, y + bh / 2.0);
        crate::icons::draw_icon(
            canvas,
            icon,
            cx as f32,
            cy as f32,
            mark as f32,
            k as f32,
            ink,
        );
    }
    fonts.draw(
        canvas,
        &badge.text,
        x + mark + 11.0 * k,
        y + bh / 2.0 + size * 0.36,
        W::SemiBold,
        size,
        ink,
    );
}

/// `c` at `alpha` of its own opacity.
fn faded(c: Color4f, alpha: f32) -> Color4f {
    Color4f::new(c.r, c.g, c.b, c.a * alpha)
}

/// A host's desk in the Desktops row: OS mark and presence up top, name and what OK does
/// below — "Resume <title>" in green when the host has a game up.
pub(super) fn desk_tile(canvas: &Canvas, ui: &Frame, fonts: &Fonts, h: &HostRow, r: Rect, k: f64) {
    crate::theme::panel(
        canvas,
        ui,
        r,
        14.0,
        None,
        PanelStroke::Plain(0.10),
        k as f32,
    );
    let pad = 16.0 * k;
    let (l, t) = (f64::from(r.left) + pad, f64::from(r.top) + pad);
    let side = 26.0 * k;
    let mark = Rect::from_xywh(l as f32, t as f32, side as f32, side as f32);
    match crate::os_marks::os_mark(&h.os, mark) {
        Some(path) => {
            canvas.draw_path(&path, &fill(ui.fg(0.92)));
        }
        None => {
            if let Some(icon) = crate::icons::by_name(crate::library::DESKTOP_ICON) {
                let (cx, cy) = (mark.center_x(), mark.center_y());
                crate::icons::draw_icon(canvas, icon, cx, cy, side as f32, k as f32, ui.fg(0.92));
            }
        }
    }
    let dot = if h.online { ui.live() } else { ui.fg(0.28) };
    let rd = 4.0 * k;
    let at = (
        (f64::from(r.right) - pad - rd) as f32,
        (t + side / 2.0) as f32,
    );
    canvas.draw_circle(at, rd as f32, &fill(dot));
    let w = f64::from(r.width()) - 2.0 * pad;
    let status_base = f64::from(r.bottom) - pad - 2.0 * k;
    let (line, ink) = if h.running.is_empty() {
        (pf_l10n::client::lib_desktop().to_string(), ui.fg(0.62))
    } else {
        (pf_l10n::client::lib_resume_title(&h.running), ui.live())
    };
    fonts.draw_clipped(canvas, &line, l, status_base, W::Medium, 13.5 * k, ink, w);
    let name_base = status_base - 21.0 * k;
    fonts.draw_clipped(
        canvas,
        &h.name,
        l,
        name_base,
        W::Bold,
        17.0 * k,
        ui.fg(1.0),
        w,
    );
}

/// A section's name over its row: semibold, in the secondary ink.
pub(super) fn heading(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    label: &str,
    x: f64,
    baseline: f64,
    k: f64,
) {
    fonts.draw(
        canvas,
        label,
        x,
        baseline,
        W::SemiBold,
        14.0 * k,
        ui.fg(0.62),
    );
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
        let span = |w: W, size: f64, base: f64| {
            let (_, m) = fonts.font(w, size).metrics();
            (base + f64::from(m.ascent), base + f64::from(m.descent))
        };
        let title = span(W::Medium, TITLE, TITLE_BASE);
        let meta = span(W::Regular, META, META_BASE);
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

    /// The collection deck's crop as it was written in the deck, before it called [`crop`].
    fn deck_crop(img: &Image, front: Rect) -> Rect {
        let (iw, ih) = (img.width() as f32, img.height() as f32);
        let aspect = front.width() / front.height();
        if iw / ih > aspect {
            let sw = ih * aspect;
            Rect::from_xywh((iw - sw) / 2.0, 0.0, sw, ih)
        } else {
            let sh = iw / aspect;
            Rect::from_xywh(0.0, (ih - sh) / 2.0, iw, sh)
        }
    }

    /// [`crop`] gives the collection deck the very source its own crop gave, for covers of
    /// every shape at every deck scale.
    #[test]
    fn the_deck_crops_its_covers_as_before() {
        let sizes = [
            (300, 450),
            (600, 900),
            (460, 215),
            (920, 430),
            (64, 64),
            (1, 1),
            (342, 482),
            (231, 87),
            (299, 450),
            (301, 450),
            (621, 931),
        ];
        for fk in [0.5, 0.75, 1.0, 1.25, 1.35, 1.8, 2.7] {
            let front = Rect::from_xywh(
                13.5,
                7.25,
                (118.0 * 2.0 / 3.0 * fk) as f32,
                (118.0 * fk) as f32,
            );
            for (w, h) in sizes {
                let img = skia_safe::surfaces::raster_n32_premul((w, h))
                    .expect("a raster surface")
                    .image_snapshot();
                assert_eq!(crop(&img, front), deck_crop(&img, front), "{w}×{h} at {fk}");
            }
        }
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
            icon: String::new(),
            platform: platform.map(Into::into),
            developer: None,
            year: None,
            genres: Vec::new(),
            stats: None,
            running: false,
            endable: false,
            install: None,
            overrides: None,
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
