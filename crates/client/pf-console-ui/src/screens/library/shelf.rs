//! The coverflow: every cover on one line, the focused one in the middle.
//!
//! One painter draws them all, from the cursor on its spring: a cover shrinks, fades and turns
//! about the edge that faces focus by how far it is from there. The nodes that take focus draw
//! nothing. Each one lies over the place of its cover and goes along on the same spring.

use super::card;
use super::games::{title_id, Zone};
use super::view::{Cards, Target};
use crate::anim::{ENTER_RISE, ENTER_SCALE, ENTER_TURN_DEG, SPRING_C, SPRING_K};
use crate::coverflow::{
    shelf_matrix, POSTER_H, RECEDE_FADE, RECEDE_SCALE, ROTATE_DEG, SHELF_CORNER, SHELF_COVER_MIN,
    SHELF_EYE, SHELF_SPACING,
};
use crate::render::{Look, Painted, Painter};
use crate::theme::{art_sampling, stroke, Fonts, Frame, Type};
use crate::view::prelude::*;
use crate::widgets::cover::{crop, draw_poster_placeholder};
use crate::widgets::heading::{self, Kind};
use crate::widgets::PLATE_AIR;
use skia_safe::{Canvas, RRect, Rect, M44};

/// The group's heading, and the air round the covers.
const HEAD: f64 = 26.0;
const AIR: f64 = 44.0;
/// A cover's hairline, a share of the foreground.
const EDGE: f32 = 0.12;

/// The shelf's covers and the height of its heading, design units.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Shape {
    pub(super) w: f64,
    pub(super) h: f64,
    pub(super) head: f64,
}

impl Shape {
    /// The largest covers that `usable` has room for beside `over`, what stands over the shelf.
    pub(super) fn new(usable: f64, avail: f64, over: f64, headed: bool) -> Shape {
        let head = if headed { HEAD } else { 0.0 };
        let h = (usable - over - AIR - head)
            .clamp(SHELF_COVER_MIN, POSTER_H)
            .min(avail * 0.9);
        Shape {
            w: h * 2.0 / 3.0,
            h,
            head,
        }
    }
}

/// The shelf, `avail` wide, on title `cursor`. `on`: that one has focus. The heading names the group
/// that the cursor is in; `centred`, it stands over the middle.
#[component]
pub(super) fn Shelf(
    cards: Cards,
    shape: Shape,
    avail: f64,
    cursor: usize,
    on: bool,
    centred: bool,
) -> Element {
    let Shape { w, h, head } = shape;
    let pitch = w + SHELF_SPACING;
    let lead = cards.titles.lead;
    let count = cards.titles.view.len();
    let label = match cursor >= lead || lead == count {
        true => pf_l10n::client::lib_section_games(),
        false if lead == 1 => pf_l10n::client::lib_heading_host(),
        false => pf_l10n::client::lib_section_launchers(),
    };
    let reach = reach(avail, pitch).ceil() as usize;
    let (from, to) = (
        cursor.saturating_sub(reach),
        (cursor + reach + 1).min(count),
    );
    let spring = (SPRING_K, SPRING_C);
    let start = (avail - w) / 2.0 + from as f64 * pitch - SHELF_SPACING;
    rsx! {
        if head > 0.0 {
            paint { height: head, painter: Painted::new(Heading { label, centred }) }
        }
        row {
            height: h + AIR,
            center: true,
            recoil: Recoil::Whole(Axis::Horizontal),
            paint {
                pin: Pin { x: Align::Fill, y: Align::Fill, air: 0.0 },
                number: To(cursor as f64, spring),
                painter: Painted::new(Strip { cards, size: (w, h), cursor }),
            }
            row {
                gap: SHELF_SPACING,
                shift_x: To(-(cursor as f64) * pitch, spring),
                column { width: start.max(0.0) }
                for i in from..to {
                    Target {
                        key: "{i}",
                        id: title_id(i),
                        zone: Zone::Grid,
                        i,
                        on: on && i == cursor,
                        size: (w, h),
                        corner: SHELF_CORNER,
                        scale: if i == cursor { 1.0 } else { 1.0 - RECEDE_SCALE },
                        painter: Painted::new(Place),
                    }
                }
            }
        }
    }
}

/// How many covers from the middle the farthest one stands that still shows.
fn reach(avail: f64, pitch: f64) -> f64 {
    (avail / 2.0 + PLATE_AIR) / pitch + 1.0
}

/// The place of a cover, which the strip draws.
#[derive(PartialEq)]
struct Place;

impl Painter for Place {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, _: &Look) {}
}

#[derive(PartialEq)]
struct Heading {
    label: &'static str,
    centred: bool,
}

impl Painter for Heading {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), HEAD as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let half = f64::from(fonts.at(Type::STRONG, k).measure(self.label)) / 2.0;
        let x = match self.centred {
            true => f64::from(look.room.center_x()) - half,
            false => f64::from(look.room.left),
        };
        let y = f64::from(rect.top) + HEAD * k * 0.7;
        heading::draw(canvas, ui, fonts, Kind::Band, None, self.label, x, y, k);
    }
}

/// All the covers in reach. The cursor on its spring is the node's number.
#[derive(PartialEq)]
struct Strip {
    cards: Cards,
    /// A cover in the middle, design units.
    size: (f64, f64),
    cursor: usize,
}

/// One cover: its transform, how far it has receded (0 in the middle, 1 one step off or more), and
/// its strength.
struct Cover {
    at: [f64; 16],
    prox: f64,
    fade: f32,
}

impl Painter for Strip {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn reads_clock(&self, _: bool) -> bool {
        self.cards.arrive()
    }

    /// The farthest from the cursor first, so that nearer covers draw over them.
    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, _: Rect, k: f64, look: &Look) {
        let pos = look.number.unwrap_or(0.0);
        let reach = reach(
            f64::from(look.room.width()) / k,
            self.size.0 + SHELF_SPACING,
        );
        let count = self.cards.titles.view.len();
        let furthest = reach + (pos - self.cursor as f64).abs();
        for off in (0..=furthest.ceil() as usize).rev() {
            let sides = [self.cursor.checked_sub(off), self.cursor.checked_add(off)];
            for i in sides.into_iter().take(1 + off.min(1)).flatten() {
                if i < count && (i as f64 - pos).abs() <= reach {
                    self.cover(canvas, ui, fonts, i, pos, k, look);
                }
            }
        }
    }
}

impl Strip {
    /// Where cover `i` is with the cursor at `pos`. One step off focus a cover shrinks, fades and
    /// turns about the edge facing focus; further ones hold that pose and keep their spacing.
    fn place(&self, i: usize, pos: f64, k: f64, look: &Look) -> Cover {
        let (w, h) = (self.size.0 * k, self.size.1 * k);
        let (cx, cy) = (
            f64::from(look.room.center_x()),
            f64::from(look.room.center_y()),
        );
        let d = i as f64 - pos;
        let v = d.clamp(-1.0, 1.0);
        let prox = v.abs();
        let ent = self.cards.arrived(i.abs_diff(self.cards.anchor), look.t);
        let arrive = ENTER_SCALE + (1.0 - ENTER_SCALE) * ent.travel;
        let side = if i < self.cursor { -1.0 } else { 1.0 };
        let turn = (1.0 - ent.travel) * ENTER_TURN_DEG * side;
        let x = cx + d * (w + SHELF_SPACING * k);
        Cover {
            at: shelf_matrix(
                (x, cy + (1.0 - ent.travel) * ENTER_RISE * k),
                (w, h),
                (1.0 - prox * RECEDE_SCALE) * arrive,
                -v * ROTATE_DEG + turn,
                (1.0 - v) * w / 2.0,
                h / SHELF_EYE,
            ),
            prox,
            fade: (ent.fade * (1.0 - RECEDE_FADE * prox)) as f32 * self.cards.dim(i == self.cursor),
        }
    }

    /// Cover `i` and its badges through its transform.
    #[allow(clippy::too_many_arguments)]
    fn cover(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        i: usize,
        pos: f64,
        k: f64,
        look: &Look,
    ) {
        let Some(game) = self.cards.titles.game(i) else {
            return;
        };
        let c = self.place(i, pos, k, look);
        canvas.save();
        canvas.concat_44(&M44::row_major(&c.at.map(|x| x as f32)));
        let cover = Rect::from_wh((self.size.0 * k) as f32, (self.size.1 * k) as f32);
        let corner = (SHELF_CORNER * k) as f32;
        let rr = RRect::new_rect_xy(cover, corner, corner);
        canvas.clip_rrect(rr, None, true);
        // Fade and recede ride each piece's paint: a layer per cover is a framebuffer round
        // trip on a tiled GPU, every frame for every neighbour. A placeholder is flat pieces
        // that must recede as one, so it alone keeps a layer.
        let recede = (c.prox > 0.001).then(|| {
            let by = crate::theme::recede_matrix(ui, c.prox);
            skia_safe::color_filters::matrix_row_major(&by, None)
        });
        let art = self.cards.art.get(&game.id);
        let layered = art.is_none() && (c.fade < 0.999 || recede.is_some());
        if layered {
            let mut lp = crate::theme::layer();
            lp.set_alpha_f(c.fade);
            lp.set_color_filter(recede.clone());
            // After the clip so `None` bounds are the cover, not the screen.
            canvas.save_layer(
                &skia_safe::canvas::SaveLayerRec::default()
                    .paint(&lp)
                    .flags(crate::theme::layer_flags(canvas)),
            );
        }
        let alpha = if layered { 1.0 } else { c.fade };
        match art {
            Some(img) => {
                let src = crop(img, cover);
                let mut p = crate::theme::shaded();
                p.set_alpha_f(alpha);
                p.set_color_filter(recede);
                canvas.draw_image_rect_with_sampling_options(
                    img,
                    Some((&src, skia_safe::canvas::SrcRectConstraint::Fast)),
                    cover,
                    art_sampling(),
                    &p,
                );
            }
            None => draw_poster_placeholder(canvas, ui, fonts, Some(game), cover, k, 1.0),
        }
        // The grid card's badges, at the cover's alpha, so a neighbour's badge fades with it.
        card::paint_badges(canvas, ui, fonts, game, cover, k, alpha);
        let hair = (k as f32).max(1.0);
        canvas.draw_rrect(
            rr.with_inset((hair / 2.0, hair / 2.0)),
            &stroke(ui.fg(EDGE * alpha), hair),
        );
        if layered {
            canvas.restore();
        }
        canvas.restore();
    }
}
