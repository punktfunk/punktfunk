//! What the screen looks like: a scroll of two grids of cards, each under its heading.

use super::{font_name, Card, Msg, Part, StyleScreen};
use crate::icons::{by_name, draw_icon};
use crate::palette::{Palette, PALETTES, VIOLET_FIELD};
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{
    corner, fill, panel, space, stroke, Fonts, Frame, PanelStroke, Tone, Type, ACCENT,
};
use crate::view::{prelude::*, Drawn};
use crate::widgets::heading::{self, Kind};
use crate::widgets::TRAY_LEAD;
use pf_client_core::menu_sound::Font;
use pf_l10n::{client, console as m};
use skia_safe::{Canvas, ClipOp, Color4f, Point, RRect, Rect, TileMode};

/// The largest card, dp. A narrow console has smaller ones of the same shape.
const CARD_W: f64 = 236.0;
const CARD_H: f64 = 150.0;
const SOUND_H: f64 = 92.0;
/// A heading's room, and its baseline over the cards under it, dp.
const HEADING_H: f64 = 22.0;
const HEADING_RISE: f64 = 2.0;
/// The bars of a font's picture: the highest one, and the share of its place each fills, dp.
const BARS_H: f64 = 30.0;
const BAR_FILL: f64 = 0.5;
/// From a card's edge to what it shows, and the radius of a chosen card's check, dp.
const PAD: f64 = 16.0;
const CHECK_R: f64 = 13.0;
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

/// A card's id, by which focus finds it again when the cards regroup.
fn id(card: Card) -> String {
    match card {
        Card::Sound(font) => format!("sound-{}", font.id()),
        Card::Palette(i) => PALETTES[i].id.into(),
    }
}

/// The font and the palette in force, each `None` where the screen has no such cards.
#[component]
pub(crate) fn View(font: Option<Font>, palette: Option<String>, part: Part) -> Element {
    let mut room = use_signal(|| None);
    let place = palette.map(|id| PALETTES.iter().position(|p| p.id == id));
    // The card with focus, for when the cards regroup. Nothing is drawn by it.
    let mut on = use_signal(|| match (part, font, place) {
        (Part::Sounds, Some(font), _) | (_, Some(font), None) => Card::Sound(font),
        (_, _, place) => Card::Palette(place.flatten().unwrap_or(0)),
    });
    let sounds = font.map(|now| {
        let cards = Font::ALL.map(|f| {
            let chosen = f == now;
            let name = font_name(f);
            let painter = Painted::new(SoundCard {
                font: f,
                name,
                chosen,
            });
            (Card::Sound(f), said(name, None, chosen), painter)
        });
        (client::player_menu_sounds(), SOUND_H, cards.to_vec())
    });
    let palettes = place.map(|now| {
        let cards = PALETTES.iter().enumerate().map(|(i, p)| {
            let chosen = now == Some(i);
            let painter = Painted::new(PaletteCard::new(i, chosen));
            (Card::Palette(i), spoken(p, chosen), painter)
        });
        (client::player_ui_palette(), CARD_H, cards.collect())
    });
    let parts: Vec<(_, _, Vec<_>)> = sounds.into_iter().chain(palettes).collect();
    let grid = room().map(across);
    rsx! {
        scroll {
            grow: true,
            edge: true,
            under: TRAY_LEAD,
            follow: Follow::Centre,
            column { fill: true, height: AIR,
                onroom: move |e: Event<(f64, f64)>| room.set(Some(e.data().0)),
            }
            for (cols, width) in grid {
                column { key: "{cols}", fill: true, center: true, gap: space::CARD_GAP,
                    for (words, high, cards) in &parts {
                        paint {
                            key: "{words}",
                            width: cols as f64 * (width + space::CARD_GAP) - space::CARD_GAP,
                            height: HEADING_H,
                            painter: Painted::new(Heading(words)),
                        }
                        for row in cards.chunks(cols) {
                            row { width: cols as f64 * (width + space::CARD_GAP) - space::CARD_GAP, gap: space::CARD_GAP,
                                for (card, label, painter) in row.iter().cloned() {
                                    paint {
                                        id: id(card),
                                        width,
                                        height: width * high / CARD_W,
                                        focusable: card_corner(width),
                                        aims: true,
                                        autofocus: *on.peek() == card,
                                        label,
                                        painter,
                                        onfocus: move |_| {
                                            on.set(card);
                                            send(Msg::On(card));
                                        },
                                        onactivate: move |_| send(Msg::Pick(card)),
                                    }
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

impl Drawn for StyleScreen {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    /// While the console follows the desktop's theme, a palette does nothing.
    fn props(&self, ctx: &Ctx) -> ViewProps {
        let s = &ctx.settings;
        let themed = s.follow_os_theme && crate::os_theme::available();
        ViewProps {
            font: ctx.device.menu_sounds.then(|| Font::of(&s.menu_sounds)),
            palette: (!themed).then(|| s.ui_palette.clone()),
            part: self.part,
        }
    }
}

fn spoken(p: &Palette, chosen: bool) -> String {
    let tone = match p.light {
        true => m::console_palette_tone_light(),
        false => m::console_palette_tone_dark(),
    };
    said((p.name)(), Some(tone), chosen)
}

fn said(name: &str, tone: Option<&str>, chosen: bool) -> String {
    let chosen = chosen.then(m::console_palette_selected);
    let said: Vec<_> = [name].into_iter().chain(tone).chain(chosen).collect();
    said.join(", ")
}

/// The words over a part's cards, on their left edge.
#[derive(PartialEq)]
struct Heading(&'static str);

impl Painter for Heading {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let base = f64::from(rect.bottom) - HEADING_RISE * k;
        let x = f64::from(rect.left);
        heading::draw(canvas, ui, fonts, Kind::Band, None, self.0, x, base, k);
    }
}

/// The check in a chosen card's top right corner.
fn draw_check(canvas: &Canvas, rect: Rect, k: f64, accent: Color4f, luma: f64) {
    let (pad, r) = ((PAD * k) as f32, (CHECK_R * k) as f32);
    let (cx, cy) = (rect.right - pad - r, rect.top + pad + r);
    canvas.draw_circle((cx, cy), r, &fill(accent));
    let ink = if luma > CHECK_LUMA {
        CHECK_DARK
    } else {
        INK_ON_DARK
    };
    if let Some(icon) = by_name("check") {
        draw_icon(canvas, icon, cx, cy, r * 1.3, k as f32, ink);
    }
}

/// A font: its name under the loudness of its launch cue, drawn as bars.
#[derive(PartialEq)]
struct SoundCard {
    font: Font,
    name: &'static str,
    chosen: bool,
}

impl Painter for SoundCard {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let round = card_corner(f64::from(rect.width()) / k) as f32;
        panel(canvas, ui, rect, round, None, PanelStroke::Edge, k as f32);
        let (pad, left) = (PAD * k, f64::from(rect.left) + PAD * k);
        let base = f64::from(rect.bottom) - pad;
        let room = f64::from(rect.width()) - 2.0 * pad;
        let ink = ui.ink(Tone::TEXT);
        (fonts.at(Type::TILE, k)).draw_clipped(canvas, self.name, left, base, ink, room);
        // The bars take what the name leaves, clear of the check.
        let (top, foot) = (f64::from(rect.top) + pad, base - Type::TILE.size * k);
        let high = (foot - top).min(BARS_H * k);
        let bars = self.font.shape();
        let step = (room - (2.0 * CHECK_R + space::CONTROL_GAP) * k) / bars.len() as f64;
        let paint = fill(match self.chosen {
            true => ui.accent(ACCENT),
            false => ui.ink(Tone::THIRD),
        });
        for (i, percent) in bars.iter().enumerate() {
            let wide = step * BAR_FILL;
            let tall = (high * f64::from(*percent) / 100.0).max(wide);
            let (x, y) = (left + step * i as f64, (top + foot - tall) / 2.0);
            let bar = Rect::from_xywh(x as f32, y as f32, wide as f32, tall as f32);
            canvas.draw_round_rect(bar, wide as f32 / 2.0, wide as f32 / 2.0, &paint);
        }
        if self.chosen {
            let accent = ui.accent(ACCENT);
            let c = [accent.r, accent.g, accent.b].map(f64::from);
            draw_check(
                canvas,
                rect,
                k,
                accent,
                crate::theme::luma((c[0], c[1], c[2])),
            );
        }
    }
}

/// A palette's field in miniature, its name in its own ink, and a check on the one in force.
#[derive(PartialEq)]
struct PaletteCard {
    palette: usize,
    /// The field's stops.
    field: Vec<Color4f>,
    chosen: bool,
}

impl PaletteCard {
    fn new(palette: usize, chosen: bool) -> PaletteCard {
        let stops = PALETTES[palette].stops.unwrap_or(&VIOLET_FIELD);
        PaletteCard {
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

impl Painter for PaletteCard {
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
        let pad = PAD * k;
        fonts.at(Type::TILE, k).draw_clipped(
            canvas,
            (p.name)(),
            f64::from(rect.left) + pad,
            f64::from(rect.bottom) - pad,
            ink,
            f64::from(rect.width()) - 2.0 * pad,
        );
        if self.chosen {
            draw_check(
                canvas,
                rect,
                k,
                opaque(p.accent),
                crate::theme::luma(p.accent),
            );
        }
    }
}
