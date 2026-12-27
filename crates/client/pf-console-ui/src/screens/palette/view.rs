//! What the background picker looks like: a grid of cards that scrolls.

use super::{PaletteScreen, Pick};
use crate::icons::{by_name, draw_icon};
use crate::palette::{Palette, PALETTES, VIOLET_FIELD};
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{corner, fill, space, stroke, Fonts, Frame, Type};
use crate::view::{prelude::*, Drawn};
use pf_l10n::console as m;
use skia_safe::{Canvas, ClipOp, Color4f, Point, RRect, Rect, TileMode};

/// The largest card, dp. A narrow console has smaller ones of the same shape.
const CARD_W: f64 = 236.0;
const CARD_H: f64 = 150.0;
/// Over the first row and under the last one, dp.
const AIR: f64 = 12.0;
/// A card's name and edge on a pale palette's field, and on a dark one: the card's own ink,
/// not the shell's.
const INK_ON_PALE: Color4f = Color4f::new(0.08, 0.07, 0.12, 1.0);
const INK_ON_DARK: Color4f = Color4f::new(1.0, 1.0, 1.0, 1.0);
/// The check on a chosen card's accent: dark over this luma, else white.
const CHECK_LUMA: f64 = 0.6;
const CHECK_DARK: Color4f = Color4f::new(0.05, 0.05, 0.08, 1.0);

/// A card's corner goes with its width.
fn card_corner(width: f64) -> f64 {
    corner::CARD * width / CARD_W
}

/// How many cards stand side by side in `room`, and how wide each is. There are two at least: a
/// phone has smaller cards, not one column of them.
fn across(room: f64) -> (usize, f64) {
    let gap = space::CARD_GAP;
    let cols = (((room + gap) / (CARD_W + gap)).floor() as usize).max(2);
    let width = (room - gap * (cols - 1) as f64) / cols as f64;
    (cols, width.min(CARD_W))
}

/// `current` is the id of the palette in force.
#[component]
pub(crate) fn View(current: String) -> Element {
    let mut room = use_signal(|| None);
    // The card with focus, for when the cards regroup. Nothing is drawn by it.
    let mut on = use_signal(|| PALETTES.iter().position(|p| p.id == current));
    let grid = room().map(across);
    rsx! {
        scroll {
            grow: true,
            edge: true,
            under: 0.0,
            follow: Follow::Centre,
            column { fill: true, height: AIR,
                onroom: move |e: Event<(f64, f64)>| room.set(Some(e.data().0)),
            }
            for (cols, width) in grid {
                column { key: "{cols}", fill: true, center: true, gap: space::CARD_GAP,
                    for (r, row) in PALETTES.chunks(cols).enumerate() {
                        row { width: cols as f64 * (width + space::CARD_GAP) - space::CARD_GAP, gap: space::CARD_GAP,
                            for (i, p) in row.iter().enumerate().map(|(c, p)| (r * cols + c, p)) {
                                paint {
                                    id: p.id,
                                    width,
                                    height: width * CARD_H / CARD_W,
                                    focusable: card_corner(width),
                                    aims: true,
                                    autofocus: *on.peek() == Some(i),
                                    label: spoken(p, p.id == current),
                                    painter: Painted::new(Card::new(i, p.id == current)),
                                    onfocus: move |_| on.set(Some(i)),
                                    onactivate: move |_| send(Pick(i)),
                                }
                            }
                        }
                    }
                }
            }
            column { height: AIR }
        }
    }
}

impl Drawn for PaletteScreen {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        ViewProps {
            current: ctx.settings.ui_palette.clone(),
        }
    }
}

fn spoken(p: &Palette, chosen: bool) -> String {
    let tone = match p.light {
        true => m::console_palette_tone_light(),
        false => m::console_palette_tone_dark(),
    };
    let chosen = chosen.then(m::console_palette_selected);
    let said: Vec<_> = [(p.name)(), tone].into_iter().chain(chosen).collect();
    said.join(", ")
}

/// A palette's field in miniature, its name in its own ink, and a check on the one in force.
#[derive(PartialEq)]
struct Card {
    palette: usize,
    /// The field's stops.
    field: Vec<Color4f>,
    chosen: bool,
}

impl Card {
    fn new(palette: usize, chosen: bool) -> Card {
        let stops = PALETTES[palette].stops.unwrap_or(&VIOLET_FIELD);
        Card {
            palette,
            field: stops.iter().map(|c| opaque(*c)).collect(),
            chosen,
        }
    }
}

/// A palette's colour as Skia's.
fn opaque((r, g, b): (f64, f64, f64)) -> Color4f {
    let [r, g, b] = [r, g, b].map(|v| v as f32);
    Color4f { r, g, b, a: 1.0 }
}

impl Painter for Card {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let p = &PALETTES[self.palette];
        let radius = (card_corner(f64::from(rect.width()) / k) * k) as f32;
        let rr = RRect::new_rect_xy(rect, radius, radius);
        canvas.save();
        canvas.clip_rrect(rr, ClipOp::Intersect, true);
        // The field's stops, evenly spaced along the card's diagonal: what the shader blends,
        // without the noise. Enough to tell the palettes apart at card size.
        let mut paint = fill(opaque(p.ground));
        paint.set_shader(skia_safe::gradient::shaders::linear_gradient(
            (
                Point::new(rect.left, rect.top),
                Point::new(rect.right, rect.bottom),
            ),
            &skia_safe::gradient::Gradient::new(
                skia_safe::gradient::Colors::new_evenly_spaced(&self.field, TileMode::Clamp, None),
                skia_safe::gradient::Interpolation::default(),
            ),
            None,
        ));
        canvas.draw_rect(rect, &paint);
        canvas.restore();
        // Ink is the card's, not the shell's: a pale card under a dark shell still reads.
        let ink = if p.light { INK_ON_PALE } else { INK_ON_DARK };
        let hair = (k.max(1.0)) as f32;
        canvas.draw_rrect(
            rr.with_inset((hair / 2.0, hair / 2.0)),
            &stroke(Color4f { a: 0.22, ..ink }, hair),
        );
        let pad = 16.0 * k;
        fonts.at(Type::TILE, k).draw_clipped(
            canvas,
            (p.name)(),
            f64::from(rect.left) + pad,
            f64::from(rect.bottom) - pad,
            ink,
            f64::from(rect.width()) - 2.0 * pad,
        );
        if self.chosen {
            let r = (13.0 * k) as f32;
            let (cx, cy) = (rect.right - pad as f32 - r, rect.top + pad as f32 + r);
            canvas.draw_circle((cx, cy), r, &fill(opaque(p.accent)));
            let on_accent = if crate::theme::luma(p.accent) > CHECK_LUMA {
                CHECK_DARK
            } else {
                INK_ON_DARK
            };
            if let Some(icon) = by_name("check") {
                draw_icon(canvas, icon, cx, cy, r * 1.3, k as f32, on_accent);
            }
        }
    }
}
