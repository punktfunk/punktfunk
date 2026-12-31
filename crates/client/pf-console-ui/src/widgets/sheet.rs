//! A sheet: a modal card over a screen or over video. It holds an optional title, its content
//! and an optional row of hints, and grows round the content by its own insets.
//!
//! Its [`Shape`] is one inset on every side, and the card's corner. The title stands at the card's top left, after a player's tag when the sheet
//! asks one player, and the hints stand bare at its foot left, both on the inset words keep.
//! A title is never cut: the card widens to it, up to the screen's margin, then it wraps.
//!
//! Over a screen ([`Look::Modal`]) the card is the sheet surface ([`surface::sheet`]) in the
//! middle of a dimmed canvas. Over video ([`Look::Video`]) it is the neutral one
//! ([`surface::neutral`]), dims nothing, stands at the picture's foot and rises into place. The
//! content paints clipped to the card, and its inset holds a focus plate's outset, so no plate is
//! cut. A list in a sheet scrolls under its own edge.
//!
//! Both surfaces are dark on every palette, so what stands on them has light ink.

use crate::glyphs::{hint_places, hint_row, hint_row_size, GlyphStyle, Hint, HintKey};
use crate::theme::{corner, space, surface, Fonts, Frame, Tone, Type, HALF_CAP};
use crate::widgets::{tag, Tag, TAG_ON_CARD};
use skia_safe::{Canvas, RRect, Rect};
#[cfg(test)]
use std::cell::RefCell;

/// A wrapped title's line step, in the title's size.
const TITLE_LEADING: f64 = 1.25;
/// From the top of a title's line to its capitals, dp, a whole number: `0.5 - HALF_CAP` of its size.
const CAPS_DROP: f64 = 3.0;
/// Air between the title and the content, and between the content and the hints, dp.
const AIR: f64 = space::CONTROL_GAP;
/// The most of the area's width a card takes.
pub(crate) const WIDTH_SHARE: f32 = 0.92;
/// The most of the area's height a card takes over a screen, and over video, where the ring
/// above it stays in sight.
pub(crate) const MODAL_SHARE: f32 = 0.9;
pub(crate) const VIDEO_SHARE: f32 = 0.6;
/// How far past the area the veil over a screen reaches, dp: the area is the content's
/// rectangle, and the canvas may be translated for insets or a transition.
pub(crate) const SCRIM_REACH: f32 = 2000.0;
/// Over video: the card's air over the picture's foot and how far it rises into place, dp.
pub(crate) const VIDEO_FOOT: f32 = 16.0;
pub(crate) const VIDEO_RISE: f32 = 28.0;

/// Where a sheet lies.
#[derive(Clone, Copy)]
pub enum Look {
    /// Over a console screen: scrimmed, centred.
    Modal,
    /// Over video, at the picture's foot. `rise`, 0 to 1, fades it in and lifts it into place.
    Video { rise: f32 },
}

/// How far in a sheet holds its content, one inset on every side, and how round it is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Shape {
    /// Rows, [`space::LIST_INSET`] in.
    Rows,
    /// The same, where each row starts with a large mark.
    Marks,
    /// Tiles, or a map's cells, [`space::SHEET_INSET`] in.
    Tiles,
    /// Anything else, a card's inset in ([`space::CARD_INSET`]).
    Card,
    /// The rows of a menu: as far in as [`Shape::Rows`], with a list card's corner.
    Menu,
}

impl Shape {
    /// The inset, dp.
    pub(crate) fn inset(self) -> f64 {
        match self {
            Shape::Rows | Shape::Marks | Shape::Menu => space::LIST_INSET,
            Shape::Tiles => space::SHEET_INSET,
            Shape::Card => space::CARD_INSET,
        }
    }

    /// The card's corner, dp.
    pub fn corner(self) -> f64 {
        match self {
            Shape::Rows | Shape::Marks | Shape::Tiles | Shape::Card => corner::SHEET,
            Shape::Menu => corner::CARD,
        }
    }

    /// The title's and the hints' inset from the card's edge, dp: where the words of its rows start, or
    /// their marks.
    fn words(self) -> f64 {
        match self {
            Shape::Rows | Shape::Menu => space::LIST_INSET + space::ROW_PAD,
            Shape::Marks | Shape::Tiles | Shape::Card => space::CARD_INSET,
        }
    }
}

/// What a sheet holds besides its content.
pub struct Sheet<'a> {
    /// A sheet's title: what it asks or names.
    pub title: Option<&'a str>,
    /// A player's tag before the title: the player the sheet asks.
    pub tag: Option<Tag>,
    /// The keys the sheet answers to, in a row at its foot.
    pub hints: &'a [Hint],
    /// The card's width, dp.
    pub width: f64,
    /// The content's height, dp.
    pub height: f64,
    pub look: Look,
    pub shape: Shape,
}

/// The card's height above its content, dp: `title` lines, after a player's tag where the title is
/// `tagged`, and the air under them, or the content's inset.
pub(crate) fn top(shape: Shape, title: usize, tagged: bool) -> f64 {
    match title {
        0 => shape.inset(),
        n => middle(shape, tagged) + Type::NAME.size * (0.5 + (n - 1) as f64 * TITLE_LEADING) + AIR,
    }
}

/// The middle of the title's first line under the card's top, dp. What stands highest in that line, its
/// capitals or its tag, is as far from the top as from the card's side.
fn middle(shape: Shape, tagged: bool) -> f64 {
    let half = match tagged {
        true => TAG_ON_CARD / 2.0,
        false => Type::NAME.size / 2.0 - CAPS_DROP,
    };
    shape.words() + half
}

/// The card's height below its content, px: hints `hints_h` px high on the words' inset and the
/// air over them, or the content's inset.
pub(crate) fn foot(shape: Shape, hints_h: f64, k: f64) -> f64 {
    match hints_h > 0.0 {
        true => (AIR + shape.words()) * k + hints_h,
        false => shape.inset() * k,
    }
}

/// The card's width in `area`, px, and its title's lines. The card widens to a title wider
/// than its width, up to the screen's margin on both sides; past that the title wraps.
fn card_w(fonts: &Fonts, ui: &Frame, area: Rect, s: &Sheet, k: f64) -> (f64, Vec<String>) {
    let w = (s.width * k).min(f64::from(area.width() * WIDTH_SHARE));
    let Some(text) = s.title else {
        return (w, Vec::new());
    };
    let most = f64::from(area.width()) - 2.0 * ui.edge(k);
    let w = w.max(title_w(fonts, text, s.tag, s.shape, k).min(most));
    (w, title_lines(fonts, text, s.tag, s.shape, w, k))
}

/// How wide a card is that holds `title` in one line after its tag, px.
pub(crate) fn title_w(fonts: &Fonts, title: &str, tag: Option<Tag>, shape: Shape, k: f64) -> f64 {
    f64::from(fonts.at(Type::NAME, k).measure(title)) + beside(tag, shape, k)
}

/// `title` in the lines it takes on a card `w` px wide.
pub(crate) fn title_lines(
    fonts: &Fonts,
    title: &str,
    tag: Option<Tag>,
    shape: Shape,
    w: f64,
    k: f64,
) -> Vec<String> {
    let name = fonts.at(Type::NAME, k);
    let room = (w - beside(tag, shape, k)) as f32;
    crate::screens::licenses::wrap(title, room, |t| name.measure(t))
}

/// What a card's width gives its title no room in, px: the words' insets and the tag.
fn beside(tag: Option<Tag>, shape: Shape, k: f64) -> f64 {
    2.0 * shape.words() * k + tag.map_or(0.0, |_| tag_step(k))
}

/// The room a title's tag takes before the title, px.
fn tag_step(k: f64) -> f64 {
    (TAG_ON_CARD + space::MARK_GAP) * k
}

/// `hints` in rows no wider than the words' width on a card `w` px wide: a row breaks before
/// a hint that would run past it.
pub(crate) fn hint_rows<'h>(
    fonts: &Fonts,
    glyphs: GlyphStyle,
    hints: &'h [Hint],
    shape: Shape,
    w: f64,
    k: f64,
) -> Vec<&'h [Hint]> {
    let room = w - 2.0 * shape.words() * k;
    let mut rows = Vec::new();
    let mut start = 0;
    for end in 1..=hints.len() {
        let wide = hint_row_size(fonts, &hints[start..end], glyphs, k).0 > room;
        if wide && end - start > 1 {
            rows.push(&hints[start..end - 1]);
            start = end - 1;
        }
    }
    if start < hints.len() {
        rows.push(&hints[start..]);
    }
    rows
}

/// The height of the hints' rows, px, with the air between rows.
pub(crate) fn hints_h(fonts: &Fonts, glyphs: GlyphStyle, rows: &[&[Hint]], k: f64) -> f64 {
    let row_h = rows.iter().map(|r| hint_row_size(fonts, r, glyphs, k).1);
    let gaps = rows.len().saturating_sub(1) as f64 * space::MARK_GAP * k;
    row_h.sum::<f64>() + gaps
}

/// The most room `s` gives its content in `area`, px: its card's width less its insets, and the
/// card's tallest less its title, its hints and its insets. A content that takes more is cut.
pub fn room(fonts: &Fonts, ui: &Frame, area: Rect, s: &Sheet, k: f64) -> (f64, f64) {
    let (w, title) = card_w(fonts, ui, area, s, k);
    let rows = hint_rows(fonts, ui.glyphs, s.hints, s.shape, w, k);
    let top = top(s.shape, title.len(), s.tag.is_some()) * k;
    let foot = foot(s.shape, hints_h(fonts, ui.glyphs, &rows, k), k);
    let tall = f64::from(area.height() * share(s.look));
    (w - 2.0 * s.shape.inset() * k, (tall - top - foot).max(0.0))
}

/// The card's height in `area`, px: its title, content and hints, at most the look's share of
/// the area.
pub fn height(fonts: &Fonts, ui: &Frame, area: Rect, s: &Sheet, k: f64) -> f32 {
    let (w, title) = card_w(fonts, ui, area, s, k);
    let rows = hint_rows(fonts, ui.glyphs, s.hints, s.shape, w, k);
    let top = top(s.shape, title.len(), s.tag.is_some()) * k;
    let foot = foot(s.shape, hints_h(fonts, ui.glyphs, &rows, k), k);
    ((top + s.height * k + foot) as f32).min(area.height() * share(s.look))
}

/// The most of the area's height a card in `look` takes.
fn share(look: Look) -> f32 {
    match look {
        Look::Modal => MODAL_SHARE,
        Look::Video { .. } => VIDEO_SHARE,
    }
}

#[cfg(test)]
thread_local! {
    /// The last drawn title's lines and their boxes, px.
    pub(crate) static TITLE: RefCell<Vec<(String, Rect)>> = const { RefCell::new(Vec::new()) };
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
    let (light, field) = (ui.on_dark(), ui);
    let ui = light.as_ref().unwrap_or(ui);
    let kf = k as f32;
    let (w, title) = card_w(fonts, ui, area, s, k);
    let rows = hint_rows(fonts, ui.glyphs, s.hints, s.shape, w, k);
    let top = top(s.shape, title.len(), s.tag.is_some()) * k;
    let foot = foot(s.shape, hints_h(fonts, ui.glyphs, &rows, k), k);
    let w = w as f32;
    let h = height(fonts, ui, area, s, k);
    let card = match s.look {
        Look::Modal => {
            let all = area.with_outset((SCRIM_REACH * kf, SCRIM_REACH * kf));
            surface::veil(canvas, field, all);
            let card = Rect::from_xywh(area.center_x() - w / 2.0, area.center_y() - h / 2.0, w, h);
            surface::sheet(canvas, field, card, s.shape.corner(), k);
            card
        }
        Look::Video { rise } => {
            let x = area.left + (area.width() - w) / 2.0;
            let y = area.bottom - h - VIDEO_FOOT * kf + (1.0 - rise) * VIDEO_RISE * kf;
            let card = Rect::from_xywh(x, y, w, h);
            surface::neutral(canvas, &ui.dim(rise), card, s.shape.corner(), k);
            card
        }
    };
    let inset = (s.shape.inset() * k) as f32;
    let content = Rect::from_ltrb(
        card.left + inset,
        card.top + top as f32,
        card.right - inset,
        card.bottom - foot as f32,
    );
    let r = (s.shape.corner() * k) as f32;
    canvas.save();
    canvas.clip_rrect(RRect::new_rect_xy(card, r, r), None, true);
    body(ui, content);
    canvas.restore();
    let at = ((card.left, card.top), f64::from(w));
    draw_title(canvas, ui, fonts, &title, s.tag, s.shape, at, k);
    let hints = draw_hints(canvas, ui, fonts, ui.glyphs, &rows, s.shape, card, k);
    (card, hints)
}

/// The title's `lines` after its tag, on a card `w` px wide with its corner at `(left, top)`. A width
/// read back from the card's sides may be a hair short of a title that just fits, and cut it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_title(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    lines: &[String],
    player: Option<Tag>,
    shape: Shape,
    ((left, top), w): ((f32, f32), f64),
    k: f64,
) {
    #[cfg(test)]
    TITLE.with_borrow_mut(Vec::clear);
    if lines.is_empty() {
        return;
    }
    let (words, name) = (shape.words() * k, fonts.at(Type::NAME, k));
    let mid = f64::from(top) + middle(shape, player.is_some()) * k;
    let mut x = f64::from(left) + words;
    let max_w = w - beside(player, shape, k);
    if let Some(t) = player {
        let side = TAG_ON_CARD * k;
        let (at, size) = ((x as f32, (mid - side / 2.0) as f32), side as f32);
        tag(
            canvas,
            ui,
            fonts,
            t,
            Rect::from_xywh(at.0, at.1, size, size),
        );
        x += tag_step(k);
    }
    for (i, line) in lines.iter().enumerate() {
        let base = mid + name.size() * (HALF_CAP + i as f64 * TITLE_LEADING);
        name.draw_clipped(canvas, line, x, base, ui.ink(Tone::FULL), max_w);
        #[cfg(test)]
        TITLE.with_borrow_mut(|drawn| {
            let top = base - name.size() * (0.5 + HALF_CAP);
            let at = Rect::from_xywh(x as f32, top as f32, name.measure(line), name.size() as f32);
            drawn.push((line.clone(), at));
        });
    }
}

/// The hints' `rows` at the bottom left of `card`. Returns each hint's box, px.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_hints(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    glyphs: GlyphStyle,
    rows: &[&[Hint]],
    shape: Shape,
    card: Rect,
    k: f64,
) -> Vec<(HintKey, Rect)> {
    let at = hint_feet(fonts, glyphs, rows, shape, card, k);
    at.flat_map(|(row, x, foot)| hint_row(canvas, ui, fonts, row, glyphs, x, foot, k))
        .collect()
}

/// Each hint's box as [`draw_hints`] answers with them, px.
pub(crate) fn hint_boxes(
    fonts: &Fonts,
    glyphs: GlyphStyle,
    rows: &[&[Hint]],
    shape: Shape,
    card: Rect,
    k: f64,
) -> Vec<(HintKey, Rect)> {
    hint_feet(fonts, glyphs, rows, shape, card, k)
        .flat_map(|(row, x, foot)| hint_places(fonts, row, glyphs, x, foot, k))
        .map(|(hint, _, _, rect)| (hint.key, rect))
        .collect()
}

/// The hints' `rows` on `card` from the last one up, each with its bottom left, px.
fn hint_feet<'r, 'h>(
    fonts: &'r Fonts,
    glyphs: GlyphStyle,
    rows: &'r [&'h [Hint]],
    shape: Shape,
    card: Rect,
    k: f64,
) -> impl Iterator<Item = (&'h [Hint], f64, f64)> + 'r {
    let words = shape.words() * k;
    let (x, mut foot) = (f64::from(card.left) + words, f64::from(card.bottom) - words);
    rows.iter().rev().map(move |row| {
        let at = foot;
        foot -= hint_row_size(fonts, row, glyphs, k).1 + space::MARK_GAP * k;
        (*row, x, at)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hints wider than a narrow card break onto a second row: every hint stays inside the
    /// card, and the content still stands above them.
    #[test]
    fn hints_too_wide_for_the_card_wrap() {
        let fonts = crate::theme::test_fonts(&[]);
        let ui = Frame::default();
        let mut surface = skia_safe::surfaces::raster_n32_premul((400, 500)).unwrap();
        let area = Rect::from_wh(400.0, 500.0);
        let long = "Press again to end a game with a long name";
        let hints = [
            Hint::new(HintKey::Confirm, long),
            Hint::new(HintKey::Back, "Back"),
        ];
        let s = Sheet {
            title: Some("Title"),
            tag: None,
            hints: &hints,
            width: 400.0,
            height: 80.0,
            look: Look::Modal,
            shape: Shape::Card,
        };
        let mut content = Rect::new_empty();
        let (card, rects) = draw(surface.canvas(), &ui, &fonts, area, &s, 1.0, |_, c| {
            content = c;
        });
        assert_eq!(rects.len(), 2);
        for (key, r) in &rects {
            assert!(
                r.right <= card.right && r.left >= card.left,
                "{key:?}: {r:?}"
            );
            // A hint's box reaches past its badge by half a gap.
            assert!(
                r.center_y() > content.bottom,
                "{key:?}: {r:?} under {content:?}"
            );
        }
        assert!(rects[0].1.top != rects[1].1.top, "two rows");
    }

    /// A title wider than the screen's margins wraps: every line lies in the card, the lines
    /// read the whole title, and the content starts under the last line.
    #[test]
    fn a_title_too_wide_for_the_screen_wraps() {
        let fonts = crate::theme::test_fonts(&[]);
        let ui = Frame::default();
        let mut surface = skia_safe::surfaces::raster_n32_premul((400, 500)).unwrap();
        let area = Rect::from_wh(400.0, 500.0);
        let title = "A title far wider than any card this narrow screen could give it";
        let s = Sheet {
            title: Some(title),
            tag: Some(Tag::player(3)),
            hints: &[],
            width: 200.0,
            height: 80.0,
            look: Look::Modal,
            shape: Shape::Card,
        };
        let mut content = Rect::new_empty();
        let (card, _) = draw(surface.canvas(), &ui, &fonts, area, &s, 1.0, |_, c| {
            content = c;
        });
        let drawn = TITLE.with_borrow(Clone::clone);
        assert!(drawn.len() > 1, "{drawn:?}");
        let lines: Vec<&str> = drawn.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(lines.join(" "), title);
        for (line, r) in &drawn {
            assert!(
                r.left >= card.left && r.right <= card.right,
                "{line:?} {r:?} {card:?}"
            );
            assert!(r.bottom <= content.top, "{line:?} {r:?} over {content:?}");
        }
    }
}
