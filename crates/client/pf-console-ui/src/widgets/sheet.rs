//! A sheet: a modal card over a screen or over video. It holds an optional title, its content
//! and an optional row of hints, and grows round the content by its own insets.
//!
//! Its [`Shape`] is one inset on every side, and the card's corner nests the block corner at
//! that inset. The title stands at the card's top left, after a player's tag when the sheet
//! asks one player, and the hints stand bare at its foot left, both on the inset words keep.
//! A title is never cut: the card widens to it, up to the screen's margin, then it wraps.
//!
//! The card's plate is opaque, so a sheet hides what it covers. Over a screen ([`Look::Modal`])
//! it scrims the whole canvas and centres the card with the card edge. Over video
//! ([`Look::Video`]) it draws no scrim: the card with a white edge and a shadow stands at the
//! picture's foot and rises into place. The content paints clipped
//! to the card, and its inset holds a focus plate's outset, so no plate is cut. A list in a
//! sheet scrolls under its own edge.
//!
//! The plate is dark on every ground, so the sheet's ink is light on every ground: on a pale
//! one its edge, title, hints and content paint with the dark look's ink.

use crate::el::PLATE_OUTSET;
use crate::glyphs::{hint_row, hint_row_size, Hint, HintKey};
use crate::theme::{
    corner, fill, panel, soft_shadow, space, stroke, Fonts, Frame, PanelStroke, Tone, Type,
    HALF_CAP, SHEET_FILL,
};
use crate::widgets::{tag, Tag, TAG_ON_CARD};
use skia_safe::{Canvas, Color4f, RRect, Rect};
use std::cell::Cell;
#[cfg(test)]
use std::cell::RefCell;

/// The content's inset in [`Shape::Rows`], dp. More than a focus plate's outset, so the plate
/// of a row lies inside the card.
const ROWS_INSET: f64 = 8.0;
/// The least inset of the title and the hints from the card's edge, dp: words stand further in
/// than rows do.
const WORDS_INSET: f64 = 16.0;
/// A wrapped title's line step, in the title's size.
const TITLE_LEADING: f64 = 1.25;
/// Air between the title and the content, and between the content and the hints, dp.
const AIR: f64 = space::CONTROL_GAP;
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
/// Over video: the edge, the card's air over the picture's foot and how far it rises into
/// place, dp; its shadow's drop, blur and strength.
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

/// How far in a sheet holds its content: one inset on every side.
#[derive(Clone, Copy, Debug)]
pub enum Shape {
    /// Rows of the block corner, 8 in: the card's corner is [`corner::CARD`].
    Rows,
    /// Anything else, a card's inset in ([`space::CARD_INSET`]), as a host card holds its badge.
    Card,
}

impl Shape {
    fn inset(self) -> f64 {
        match self {
            Shape::Rows => ROWS_INSET,
            Shape::Card => space::CARD_INSET,
        }
    }

    /// The card's corner, dp: the block corner nested at the inset.
    pub fn corner(self) -> f64 {
        corner::nest(corner::BLOCK, self.inset())
    }

    /// The title's and the hints' inset from the card's edge, dp.
    fn words(self) -> f64 {
        self.inset().max(WORDS_INSET)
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

/// The card's height above the content and below it, px: the title and the hints on the words'
/// inset, each with the air between it and the content. An open end holds a focus plate's
/// outset and the rows' inset past it, so a plate there keeps the air it keeps at the sides.
/// `title` is the title's lines and `hints_h` the hints' rows' height, px.
fn ends(s: &Sheet, title: usize, hints_h: f64, k: f64) -> (f64, f64) {
    let words = s.shape.words();
    let open = s.shape.inset().max(ROWS_INSET + f64::from(PLATE_OUTSET));
    let top = match title {
        0 => open,
        n => words + Type::NAME.size * (1.0 + (n - 1) as f64 * TITLE_LEADING) + AIR,
    };
    let foot = match hints_h > 0.0 {
        true => (AIR + words) * k + hints_h,
        false => open * k,
    };
    (top * k, foot)
}

/// The card's width in `area`, px, and its title's lines. The card widens to a title wider
/// than its width, up to the screen's margin on both sides; past that the title wraps.
fn card_w(fonts: &Fonts, ui: &Frame, area: Rect, s: &Sheet, k: f64) -> (f64, Vec<String>) {
    let w = (s.width * k).min(f64::from(area.width() * WIDTH_SHARE));
    let Some(text) = s.title else {
        return (w, Vec::new());
    };
    let name = fonts.at(Type::NAME, k);
    let beside = 2.0 * s.shape.words() * k + s.tag.map_or(0.0, |_| tag_step(k));
    let most = f64::from(area.width()) - 2.0 * ui.edge(k);
    let w = w.max((name.measure(text) as f64 + beside).min(most));
    let lines = crate::screens::licenses::wrap(text, (w - beside) as f32, |t| name.measure(t));
    (w, lines)
}

/// The room a title's tag takes before the title, px.
fn tag_step(k: f64) -> f64 {
    (TAG_ON_CARD + space::MARK_GAP) * k
}

/// The hints in rows no wider than the words' width on a card `w` px wide: a row breaks before
/// a hint that would run past it.
fn hint_rows<'h>(fonts: &Fonts, ui: &Frame, s: &Sheet<'h>, w: f64, k: f64) -> Vec<&'h [Hint]> {
    let room = w - 2.0 * s.shape.words() * k;
    let mut rows = Vec::new();
    let mut start = 0;
    for end in 1..=s.hints.len() {
        let wide = hint_row_size(fonts, &s.hints[start..end], ui.glyphs, k).0 > room;
        if wide && end - start > 1 {
            rows.push(&s.hints[start..end - 1]);
            start = end - 1;
        }
    }
    if start < s.hints.len() {
        rows.push(&s.hints[start..]);
    }
    rows
}

/// The height of the hints' rows, px, with the air between rows.
fn hints_h(fonts: &Fonts, ui: &Frame, rows: &[&[Hint]], k: f64) -> f64 {
    let row_h = rows.iter().map(|r| hint_row_size(fonts, r, ui.glyphs, k).1);
    let gaps = rows.len().saturating_sub(1) as f64 * space::MARK_GAP * k;
    row_h.sum::<f64>() + gaps
}

/// The most room `s` gives its content in `area`, px: its card's width less its insets, and the
/// card's tallest less its title, its hints and its insets. A content that takes more is cut.
pub fn room(fonts: &Fonts, ui: &Frame, area: Rect, s: &Sheet, k: f64) -> (f64, f64) {
    let (w, title) = card_w(fonts, ui, area, s, k);
    let rows = hint_rows(fonts, ui, s, w, k);
    let (top, foot) = ends(s, title.len(), hints_h(fonts, ui, &rows, k), k);
    let tall = f64::from(area.height() * share(s.look));
    (w - 2.0 * s.shape.inset() * k, (tall - top - foot).max(0.0))
}

/// The card's height in `area`, px: its title, content and hints, at most the look's share of
/// the area.
pub fn height(fonts: &Fonts, ui: &Frame, area: Rect, s: &Sheet, k: f64) -> f32 {
    let (w, title) = card_w(fonts, ui, area, s, k);
    let rows = hint_rows(fonts, ui, s, w, k);
    let (top, foot) = ends(s, title.len(), hints_h(fonts, ui, &rows, k), k);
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
    let light = ink(ui);
    let ui = light.as_ref().unwrap_or(ui);
    let kf = k as f32;
    let (w, title) = card_w(fonts, ui, area, s, k);
    let rows = hint_rows(fonts, ui, s, w, k);
    let (top, foot) = ends(s, title.len(), hints_h(fonts, ui, &rows, k), k);
    let w = w as f32;
    let h = height(fonts, ui, area, s, k);
    let corner = s.shape.corner() as f32;
    let card = match s.look {
        Look::Modal => {
            canvas.draw_rect(
                area.with_outset((SCRIM_REACH * kf, SCRIM_REACH * kf)),
                &fill(SCRIM),
            );
            let card = Rect::from_xywh(area.center_x() - w / 2.0, area.center_y() - h / 2.0, w, h);
            let edge = PanelStroke::Edge;
            panel(canvas, ui, card, corner, Some(SHEET_FILL), edge, kf);
            card
        }
        Look::Video { rise } => {
            let x = area.left + (area.width() - w) / 2.0;
            let y = area.bottom - h - VIDEO_FOOT * kf + (1.0 - rise) * VIDEO_RISE * kf;
            let card = Rect::from_xywh(x, y, w, h);
            let r = corner * kf;
            let shadow = soft_shadow(SHADOW * rise, SHADOW_BLUR * kf);
            let drop = card.with_offset((0.0, SHADOW_DROP * kf));
            canvas.draw_rrect(RRect::new_rect_xy(drop, r, r), &shadow);
            let plate = Color4f {
                a: SHEET_FILL.a * rise,
                ..SHEET_FILL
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
    let inset = (s.shape.inset() * k) as f32;
    let content = Rect::from_ltrb(
        card.left + inset,
        card.top + top as f32,
        card.right - inset,
        card.bottom - foot as f32,
    );
    let r = corner * kf;
    canvas.save();
    canvas.clip_rrect(RRect::new_rect_xy(card, r, r), None, true);
    body(ui, content);
    canvas.restore();
    let words = s.shape.words() * k;
    let x = f64::from(card.left) + words;
    #[cfg(test)]
    TITLE.with_borrow_mut(Vec::clear);
    if !title.is_empty() {
        let name = fonts.at(Type::NAME, k);
        let mid = f64::from(card.top) + words + name.size() / 2.0;
        let (mut x, mut max_w) = (x, f64::from(w) - 2.0 * words);
        if let Some(t) = s.tag {
            let side = TAG_ON_CARD * k;
            let at = Rect::from_xywh(
                x as f32,
                (mid - side / 2.0) as f32,
                side as f32,
                side as f32,
            );
            tag(canvas, ui, fonts, t, at);
            (x, max_w) = (x + tag_step(k), max_w - tag_step(k));
        }
        for (i, line) in title.iter().enumerate() {
            let base = mid + name.size() * (HALF_CAP + i as f64 * TITLE_LEADING);
            name.draw_clipped(canvas, line, x, base, ui.ink(Tone::FULL), max_w);
            #[cfg(test)]
            TITLE.with_borrow_mut(|drawn| {
                let top = base - name.size() * (0.5 + HALF_CAP);
                let at =
                    Rect::from_xywh(x as f32, top as f32, name.measure(line), name.size() as f32);
                drawn.push((line.clone(), at));
            });
        }
    }
    let mut foot = f64::from(card.bottom) - words;
    let mut hints = Vec::with_capacity(s.hints.len());
    for row in rows.iter().rev() {
        hints.extend(hint_row(canvas, ui, fonts, row, ui.glyphs, x, foot, k));
        foot -= hint_row_size(fonts, row, ui.glyphs, k).1 + space::MARK_GAP * k;
    }
    (card, hints)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::el::{El, Id, Tree};

    /// A sheet whose content is one focus target flush with the content's edges, in each shape
    /// at two scales, with a title and hints and with neither: the target's plate lies whole
    /// inside the card, and an untitled card keeps the rows' inset above and below it. Then the
    /// content splits in two targets, top and foot, and the plate's hop between them, its
    /// landing's bulge included, stays whole in every frame.
    #[test]
    fn a_sheet_never_cuts_the_plate_of_its_content() {
        let fonts = crate::theme::test_fonts(&[]);
        let ui = Frame::default();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 700)).unwrap();
        let c = surface.canvas();
        let area = Rect::from_wh(900.0, 700.0);
        let hints = [Hint::new(HintKey::Back, "Back")];
        let (whole, top, foot) = (Id::new("whole", 0), Id::new("top", 0), Id::new("foot", 0));
        let ends: [(Option<&str>, &[Hint]); 2] = [(Some("Title"), &hints), (None, &[])];
        for ((shape, k), (title, hints)) in [Shape::Rows, Shape::Card]
            .map(|s| [(s, 0.75), (s, 1.35)])
            .concat()
            .into_iter()
            .flat_map(|sk| ends.map(|e| (sk, e)))
        {
            let s = Sheet {
                title,
                tag: None,
                hints,
                width: 400.0,
                height: 120.0,
                look: Look::Modal,
                shape,
            };
            let mut tree = Tree::new();
            let frame = |tree: &mut Tree, split: bool| {
                crate::el::frame_begins();
                let (card, _) = draw(c, &ui, &fonts, area, &s, k, |ui, content| {
                    let (w, h) = (content.width(), content.height());
                    let corner = (corner::BLOCK * k) as f32;
                    let target = |id, r| El::paint(|_, _| {}).id(id).focusable(corner).place(r);
                    let root = match split {
                        false => El::column().child(target(whole, Rect::from_wh(w, h))),
                        true => El::column()
                            .child(target(top, Rect::from_wh(w, h / 3.0)))
                            .child(target(
                                foot,
                                Rect::from_xywh(0.0, h * 2.0 / 3.0, w, h / 3.0),
                            )),
                    };
                    let laid = tree.layout(root, content);
                    tree.paint_focus(c, ui, laid, k as f32, 1.0 / 60.0);
                });
                (crate::el::drawn(), card)
            };
            tree.set_focus(Some(whole));
            let (mut drawn, mut card) = (Vec::new(), Rect::new_empty());
            for _ in 0..30 {
                (drawn, card) = frame(&mut tree, false);
            }
            assert_eq!(drawn.len(), 1, "{shape:?} at {k}: one plate");
            assert!(!drawn[0].cut(), "{shape:?} at {k}: {:?}", drawn[0]);
            // The drawn plate holds half its rim: a dp of slack.
            let air = ((ROWS_INSET - 1.0) * k) as f32;
            let p = drawn[0].plate;
            if title.is_none() {
                let (above, below) = (p.top - card.top, card.bottom - p.bottom);
                assert!(
                    above >= air && below >= air,
                    "{shape:?} at {k}: {p:?} in {card:?}"
                );
            }
            tree.set_focus(Some(top));
            for _ in 0..30 {
                frame(&mut tree, true);
            }
            tree.set_focus(Some(foot));
            for i in 0..40 {
                let cut = frame(&mut tree, true).0.into_iter().find(|d| d.cut());
                assert!(cut.is_none(), "{shape:?} at {k}, frame {i}: {cut:?}");
            }
        }
    }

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
