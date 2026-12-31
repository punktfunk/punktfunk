//! What is drawn under or round content. Five surfaces carry the console: [`rest`], [`sheet`],
//! [`neutral`], [`on_picture`] and [`first_action`]. Each fills a rounded rectangle from its top
//! to its foot and draws the hairline that light from above leaves on its edge. [`toast`] and
//! [`tag`] are the two small floats, and [`veil`] dims what lies under a sheet.
//!
//! In the reduced interface a sheet and a neutral plate are opaque and cast no shadow, and
//! nothing blurs. Over a stream the picture does not blur either: the console's surface holds none of
//! it, only what the console has drawn there.
//!
//! Beside them: [`panel`] and its [`PanelStroke`], a card's state ([`card`]), the focus ring and
//! halo, the drop shadow, the spinner, and the recede matrix a neighbouring card is drawn
//! through. Holds no text and no icon. `recede_matrix_is_identity_at_the_focus` and its
//! neighbours pin the recede.

use super::frame::Frame;
use super::paint::{fill, shaded, shaded_stroke, soft_shadow, stroke};
use super::tokens::{Tone, HAIRLINE};
use crate::anim::ambient;
use crate::blur::{self, Band};
use skia_safe::{gradient, Canvas, Color4f, MaskFilter, PathEffect, Point, RRect, Rect, TileMode};

/// What a surface is made of, from its top to its foot: its fill and its hairline.
type Falls = [Color4f; 2];

/// The rest surface: its fill, white, and its hairline, the ink, on a dark and on a pale field.
const REST_FILL: [f32; 2] = [0.075, 0.035];
const REST_EDGE: [f32; 2] = [0.17, 0.04];
const REST_FILL_PALE: [f32; 2] = [0.66, 0.42];
const REST_EDGE_PALE: [f32; 2] = [0.13, 0.06];
/// A sheet: how light its dark is, how strong it covers, and its white hairline.
const SHEET_LUMA: [f32; 2] = [0.156, 0.077];
const SHEET_FILL: [f32; 2] = [0.84, 0.90];
const SHEET_EDGE: [f32; 2] = [0.28, 0.05];
const SHEET_BLUR: f64 = 30.0;
/// What dims the screen under a sheet: how light, and how strong.
const VEIL_LUMA: f32 = 0.029;
const VEIL: f32 = 0.60;
/// Over a stream: near black, that takes no colour from the palette.
const NEUTRAL: Color4f = Color4f::new(18.0 / 255.0, 16.0 / 255.0, 28.0 / 255.0, 0.80);
const NEUTRAL_EDGE: [f32; 2] = [0.26, 0.05];
/// On a picture: near black, over a blur of it.
const PICTURE: Color4f = Color4f::new(16.0 / 255.0, 14.0 / 255.0, 28.0 / 255.0, 1.0);
const PICTURE_FILL: [f32; 2] = [0.50, 0.62];
const PICTURE_EDGE: [f32; 2] = [0.10, 0.10];
const PICTURE_BLUR: f64 = 24.0;
/// A toast: the dark it is made of and its line; white on a pale field.
const TOAST_LUMA: f32 = 0.054;
const TOAST_FILL: f32 = 0.86;
const TOAST_BLUR: f64 = 20.0;
/// The line round a small float: a toast, a tag.
const FLOAT_EDGE: [f32; 2] = [0.14, 0.14];
/// The words on a fill of light ink.
const DARK_WORDS: Color4f = Color4f::new(22.0 / 255.0, 19.0 / 255.0, 31.0 / 255.0, 1.0);

/// How far the accent goes to the text's ink where it is an ink itself.
const ACCENT_LIFT: f32 = 0.45;
/// What ends or removes something, on a dark and on a pale field.
const DANGER: Color4f = Color4f::new(1.0, 0.616, 0.616, 1.0);
const DANGER_PALE: Color4f = Color4f::new(0.698, 0.110, 0.153, 1.0);

/// A shadow: how far it falls, how wide it spreads and how strong it is. Design units.
struct Shadow {
    down: f64,
    wide: f64,
    alpha: f32,
}
const SHEET_SHADOW: Shadow = Shadow {
    down: 30.0,
    wide: 80.0,
    alpha: 0.55,
};
/// How far past its card a sheet's shadow reaches, design units: its fall, and three times the
/// deviation of its blur.
pub(crate) const SHEET_REACH: f32 = (30.0 + 80.0 * 1.5) as f32;
const FIRST_SHADOW: Shadow = Shadow {
    down: 8.0,
    wide: 24.0,
    alpha: 0.30,
};
const TOAST_SHADOW: Shadow = Shadow {
    down: 14.0,
    wide: 40.0,
    alpha: 0.50,
};

/// Whether the field is pale, so that ink on it is dark.
fn pale(ui: &Frame) -> bool {
    ui.ink.scrim.r > 0.5
}

/// White at `alpha`, on a surface that is one colour on every palette.
fn white(ui: &Frame, alpha: f32) -> Color4f {
    tinted(ui, skia_safe::colors::WHITE, alpha)
}

/// The field's own dark at `alpha`: the palette's hue, as light as `luma` says.
fn field_dark(ui: &Frame, luma: f32, alpha: f32) -> Color4f {
    let c = ui.ink.accent;
    let own = 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    let by = luma / own.max(luma);
    Color4f {
        r: c.r * by,
        g: c.g * by,
        b: c.b * by,
        a: alpha * ui.opacity,
    }
}

/// The ink of words and marks on a fill of full ink: on the first action, on a chosen pill, on
/// the chip of a tile that is on.
pub(crate) fn on_ink(ui: &Frame) -> Color4f {
    match pale(ui) {
        true => white(ui, 1.0),
        false => Color4f {
            a: ui.opacity,
            ..DARK_WORDS
        },
    }
}

/// The accent as the ink of a small word or a letter: part of the way to the text's ink, so that it
/// reads on a dark sheet and on a pale page.
pub(crate) fn accent_ink(ui: &Frame) -> Color4f {
    let (a, b) = (ui.ink.accent, ui.ink.fg);
    let mix = |x: f32, y: f32| x + (y - x) * ACCENT_LIFT;
    Color4f {
        r: mix(a.r, b.r),
        g: mix(a.g, b.g),
        b: mix(a.b, b.b),
        a: ui.opacity,
    }
}

/// The ink of what ends or removes something.
pub(crate) fn danger(ui: &Frame) -> Color4f {
    tinted(ui, if pale(ui) { DANGER_PALE } else { DANGER }, 1.0)
}

/// A list's card, a quiet button, a pill, a text field: light glass that the field shows through.
pub(crate) fn rest(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f64, k: f64) {
    let (fill, edge) = match pale(ui) {
        true => (REST_FILL_PALE, REST_EDGE_PALE),
        false => (REST_FILL, REST_EDGE),
    };
    let edge = edge.map(|a| ui.fg(a));
    glass(canvas, rect, corner, fill.map(|a| white(ui, a)), edge, k);
}

/// A sheet over a screen, and a menu: the field's dark over a blur of what lies there, with a
/// shadow. It is dark on every palette, so what stands on it has light ink ([`Frame::on_dark`]).
/// `ui` is the frame of the screen, not that light one: the palette's hue is in it.
pub(crate) fn sheet(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f64, k: f64) {
    let fill = match ui.reduced_ui {
        true => SHEET_LUMA.map(|luma| field_dark(ui, luma, 1.0)),
        false => [0, 1].map(|i| field_dark(ui, SHEET_LUMA[i], SHEET_FILL[i])),
    };
    cast(canvas, ui, rect, corner, SHEET_SHADOW, k);
    frost(canvas, ui, rect, corner, SHEET_BLUR, k);
    let edge = SHEET_EDGE.map(|a| white(ui, a));
    glass(canvas, rect, corner, fill, edge, k);
}

/// What dims the screen under a [`sheet`].
pub(crate) fn veil(canvas: &Canvas, ui: &Frame, rect: Rect) {
    canvas.draw_rect(rect, &fill(field_dark(ui, VEIL_LUMA, VEIL)));
}

/// A sheet over a stream: near black, with a shadow. What stands on it has light ink. One that lies on
/// another blurs that one.
pub(crate) fn neutral(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f64, k: f64) {
    let alpha = if ui.reduced_ui { 1.0 } else { NEUTRAL.a };
    cast(canvas, ui, rect, corner, SHEET_SHADOW, k);
    frost(canvas, ui, rect, corner, SHEET_BLUR, k);
    let edge = NEUTRAL_EDGE.map(|a| white(ui, a));
    glass(
        canvas,
        rect,
        corner,
        [tinted(ui, NEUTRAL, alpha); 2],
        edge,
        k,
    );
}

/// A small float over a stream, `strength` strong and without a shadow: a tag, a line of
/// statistics. What stands on it has light ink.
pub(crate) fn tag(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f64, strength: f32, k: f64) {
    let edge = FLOAT_EDGE.map(|a| white(ui, a));
    glass(
        canvas,
        rect,
        corner,
        [tinted(ui, NEUTRAL, strength); 2],
        edge,
        k,
    );
}

/// A control that stands on a cover or on the art of a game: near black over a blur of it. What
/// stands on it has light ink.
pub(crate) fn on_picture(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f64, k: f64) {
    frost(canvas, ui, rect, corner, PICTURE_BLUR, k);
    let fill = PICTURE_FILL.map(|a| tinted(ui, PICTURE, a));
    let edge = PICTURE_EDGE.map(|a| white(ui, a));
    glass(canvas, rect, corner, fill, edge, k);
}

/// The one filled thing on a page: full ink with a shadow. Its words take [`on_ink`].
pub(crate) fn first_action(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f64, k: f64) {
    cast(canvas, ui, rect, corner, FIRST_SHADOW, k);
    let ink = ui.ink(Tone::FULL);
    glass(canvas, rect, corner, [ink; 2], [ink; 2], k);
}

/// A message that comes and goes: the field's dark on a dark field, white on a pale one.
pub(crate) fn toast(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f64, k: f64) {
    let strength = if ui.reduced_ui { 1.0 } else { TOAST_FILL };
    let fill = match pale(ui) {
        true => white(ui, strength),
        false => field_dark(ui, TOAST_LUMA, strength),
    };
    cast(canvas, ui, rect, corner, TOAST_SHADOW, k);
    frost(canvas, ui, rect, corner, TOAST_BLUR, k);
    let edge = FLOAT_EDGE.map(|a| ui.fg(a));
    glass(canvas, rect, corner, [fill; 2], edge, k);
}

fn tinted(ui: &Frame, colour: Color4f, alpha: f32) -> Color4f {
    Color4f {
        a: alpha * ui.opacity,
        ..colour
    }
}

/// A rounded rectangle, `corner` in design units, with its hairline inside its edge.
fn glass(canvas: &Canvas, rect: Rect, corner: f64, fill: Falls, edge: Falls, k: f64) {
    let c = (corner * k) as f32;
    #[cfg(test)]
    shapes::drawn(canvas, rect, c);
    let falls = |colours: Falls| {
        gradient::shaders::linear_gradient(
            (Point::new(0.0, rect.top), Point::new(0.0, rect.bottom)),
            &gradient::Gradient::new(
                gradient::Colors::new_evenly_spaced(&colours, TileMode::Clamp, None),
                gradient::Interpolation::default(),
            ),
            None,
        )
    };
    let mut under = shaded();
    under.set_shader(falls(fill));
    canvas.draw_rrect(RRect::new_rect_xy(rect, c, c), &under);
    let w = ((HAIRLINE * k) as f32).max(1.0);
    let (inner, c) = (rect.with_inset((w / 2.0, w / 2.0)), c - w / 2.0);
    let mut line = shaded_stroke(w);
    line.set_shader(falls(edge));
    canvas.draw_rrect(RRect::new_rect_xy(inner, c, c), &line);
}

/// `shadow` of a rounded rectangle, only outside it: glass shows what lies under. The reduced
/// interface has none.
fn cast(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f64, shadow: Shadow, k: f64) {
    if ui.reduced_ui {
        return;
    }
    let c = (corner * k) as f32;
    let round = |r: Rect| RRect::new_rect_xy(r, c, c);
    canvas.save();
    canvas.clip_rrect(round(rect), skia_safe::ClipOp::Difference, true);
    let p = soft_shadow(shadow.alpha * ui.opacity, (shadow.wide / 2.0 * k) as f32);
    canvas.draw_rrect(round(rect.with_offset((0.0, (shadow.down * k) as f32))), &p);
    canvas.restore();
}

/// The blur under glass that also covers by its fill, which is all of it in the reduced interface.
fn frost(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f64, sigma: f64, k: f64) {
    if !ui.reduced_ui {
        blurred(canvas, ui, rect, corner, sigma, k);
    }
}

/// The list under a row that is out of its place, blurred as under a sheet: the row's words stand on
/// that, and what it passes does not show through. `share`: how much of that blur, 0–1.
pub(crate) fn under_row(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f64, share: f64, k: f64) {
    blurred(canvas, ui, rect, corner, SHEET_BLUR * share, k);
}

/// Blurs what the canvas holds under a rounded rectangle, everywhere alike. The band's ramp is
/// laid so far past the foot that all of the rectangle is on its full part.
fn blurred(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f64, sigma: f64, k: f64) {
    let c = (corner * k) as f32;
    canvas.save();
    canvas.clip_rrect(RRect::new_rect_xy(rect, c, c), None, true);
    let band = Band {
        edge: rect.bottom,
        clear: rect.top - 2.0 * rect.height(),
        sigma: (sigma * k) as f32,
        over: 0.0,
    };
    blur::backdrop(canvas, ui, rect, band);
    canvas.restore();
}

pub enum PanelStroke {
    /// Hairline at this alpha (rows, pills).
    Plain(f32),
    /// Hairline at [`super::tokens::EDGE`]: the edge every card shares.
    Edge,
    /// [`Self::Edge`] dashed `[6, 5]` design units.
    EdgeDashed,
    /// Accent hairline (the field being edited).
    Brand(f32),
}

/// A panel: a wash where the caller asks for one, and a hairline round it. The console's
/// material is the field showing through a line; nothing fills a card. `corner`, the dash
/// pattern and the line are design units; the caller's `k` scales them. The line keeps a
/// one-pixel floor.
pub fn panel(
    canvas: &Canvas,
    ui: &Frame,
    rect: Rect,
    corner: f32,
    tint: Option<Color4f>,
    stroke: PanelStroke,
    k: f32,
) {
    let rr = RRect::new_rect_xy(rect, corner * k, corner * k);
    #[cfg(test)]
    shapes::drawn(canvas, rect, corner * k);
    if let Some(tint) = tint {
        canvas.draw_rrect(rr, &fill(tint));
    }
    // Opaque: Plain/Brand overwrite colour; the Edge is the one line every card shares.
    let mut sp = shaded_stroke(k.max(1.0));
    match stroke {
        PanelStroke::Plain(alpha) => {
            sp.set_color4f(ui.fg(alpha), None);
        }
        PanelStroke::Brand(alpha) => {
            sp.set_color4f(ui.accent(alpha), None);
        }
        PanelStroke::Edge | PanelStroke::EdgeDashed => {
            sp.set_color4f(ui.fg(super::tokens::EDGE), None);
            if matches!(stroke, PanelStroke::EdgeDashed) {
                sp.set_path_effect(PathEffect::dash(&[6.0 * k, 5.0 * k], 0.0));
            }
        }
    }
    canvas.draw_rrect(rr, &sp);
}

/// How a card stands. A state is the card's ink, `ui` dimmed, and its edge; never a layer.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CardState {
    /// In use.
    Live,
    /// In use, and the last one a person pressed: its edge and a glow in this colour.
    Acting(Color4f),
    /// Kept for someone who is away.
    Held,
    /// There, and not in use.
    Resting,
    /// Offered, not yet taken: its edge is dashed.
    Offered,
}

/// The share of its ink a held or resting card keeps, and keeps while it is focused.
const QUIET: f32 = 0.45;
const QUIET_FOCUSED: f32 = 0.8;
/// The acting card's glow: its strength and blur, and its edge's width, design units.
const ACTING_GLOW: f32 = 0.5;
const ACTING_BLUR: f32 = 10.0;
const ACTING_LINE: f32 = 1.6;

impl CardState {
    /// The share of its ink a card in this state keeps: all of it unless the card is held or
    /// resting, more while it is focused.
    pub fn share(self, focused: bool) -> f32 {
        match (self, focused) {
            (CardState::Live | CardState::Acting(_) | CardState::Offered, _) => 1.0,
            (_, false) => QUIET,
            (_, true) => QUIET_FOCUSED,
        }
    }
}

/// A card in `rect`: its `edge`, dashed when it is offered, a glow and a coloured edge when it
/// acted last. Returns the frame its content paints with, `ui` dimmed to the state's share
/// ([`CardState::share`], unfocused); place focus with `ui`. `corner` is design units, as for
/// [`panel`].
pub fn card(
    canvas: &Canvas,
    ui: &Frame,
    rect: Rect,
    corner: f32,
    edge: PanelStroke,
    state: CardState,
    k: f32,
) -> Frame {
    let edge = match state {
        CardState::Offered => PanelStroke::EdgeDashed,
        _ => edge,
    };
    match state {
        CardState::Acting(c) => acting(canvas, ui, rect, corner, c, k),
        _ => panel(canvas, ui, rect, corner, None, edge, k),
    }
    ui.dim(state.share(false))
}

/// The glow and the edge of the card that acted, in `colour`. The glow is drawn only outside
/// the card, as [`focus_halo`] is.
fn acting(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f32, colour: Color4f, k: f32) {
    let rr = RRect::new_rect_xy(rect, corner * k, corner * k);
    let tint = |a: f32| Color4f {
        a: a * ui.opacity,
        ..colour
    };
    let mut glow = fill(tint(ACTING_GLOW));
    glow.set_mask_filter(MaskFilter::blur(
        skia_safe::BlurStyle::Outer,
        ACTING_BLUR * k,
        None,
    ));
    canvas.save();
    canvas.clip_rrect(rr, skia_safe::ClipOp::Difference, true);
    canvas.draw_rrect(rr, &glow);
    canvas.restore();
    canvas.draw_rrect(rr, &stroke(tint(1.0), (ACTING_LINE * k).max(1.0)));
}

/// 4×5 row-major colour matrix: neighbours lose saturation and brightness with
/// `d` (0 = focused, 1 = fully receded). Rec. 709 sat mix, then lerp toward the
/// ground: `out = (1 − b)·sat_mix(c) + ground·b`.
pub fn recede_matrix(ui: &Frame, d: f64) -> [f32; 20] {
    let d = d.clamp(0.0, 1.0);
    let sat = (1.0 - RECEDE_SATURATION * d) as f32;
    // Toward the ground, not darker. A darkened tile on a pale field gains contrast.
    let toward_light = ui.ink.scrim.r > 0.5;
    // Fraction of the way to the ground, not a level offset. An additive
    // darken clips a dark placeholder to #000; a lerp cannot clip at either pole.
    let b = (RECEDE_BRIGHTNESS * d) as f32;
    let ground = if toward_light { 1.0f32 } else { 0.0 };
    let keep = 1.0 - b;
    let offset = ground * b;
    const LR: f32 = 0.2126;
    const LG: f32 = 0.7152;
    const LB: f32 = 0.0722;
    let (ir, ig, ib) = (LR * (1.0 - sat), LG * (1.0 - sat), LB * (1.0 - sat));
    [
        keep * (ir + sat),
        keep * ig,
        keep * ib,
        0.0,
        offset,
        keep * ir,
        keep * (ig + sat),
        keep * ib,
        0.0,
        offset,
        keep * ir,
        keep * ig,
        keep * (ib + sat),
        0.0,
        offset,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
    ]
}

/// Saturation drain at full recede. Floor is 0.125 while brightness is 0.20:
/// channel spread must drop 30 %, and spread scales as `(1 − b)·sat`.
const RECEDE_SATURATION: f64 = 0.34;
/// Fraction of the way to the ground. An additive term clips; a dark card clips to nothing.
const RECEDE_BRIGHTNESS: f64 = 0.20;

/// The accent hairline round a focused card, with no glass: a poster under it keeps its
/// brightness. `corner` and the line are design units, the line one pixel at least.
pub fn focus_ring(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f32, k: f32) {
    let rr = RRect::new_rect_xy(rect, corner * k, corner * k);
    canvas.draw_rrect(rr, &stroke(ui.accent(0.9), k.max(1.0)));
}

/// [`focus_halo`] growth past the card, design units. Applied to both rect and corner radius.
const HALO_OUTSET: f32 = 4.0;

/// Accent glow under the focused card. Draw it before [`drop_shadow`] so the shadow lies over it.
pub fn focus_halo(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f32, k: f32, f: f32) {
    if f <= 0.01 {
        return;
    }
    // Pale accents are dark, so a blurred accent on a pale field is a smudge.
    // Mix halfway to the scrim (white) to keep the hue; 0.24 vs 0.20 so the
    // lightened mark still registers.
    let (a, s) = (ui.ink.accent, ui.ink.scrim);
    let (c, alpha) = if s.r > 0.5 {
        let mix = |x: f32, y: f32| x + (y - x) * 0.5;
        (
            Color4f::new(mix(a.r, s.r), mix(a.g, s.g), mix(a.b, s.b), 1.0),
            0.24 * f,
        )
    } else {
        (a, 0.20 * f)
    };
    let mut p = fill(Color4f::new(c.r, c.g, c.b, alpha));
    // Outer, not Normal: Normal keeps the interior, so the halo fills the card
    // at full accent and shows through a translucent card.
    p.set_mask_filter(MaskFilter::blur(
        skia_safe::BlurStyle::Outer,
        10.0 * k,
        None,
    ));
    // Outset, not offset: a halo spills every side; the shadow falls one way.
    // Reach is outset + 3σ and must stay inside the neighbour gap.
    let spread = rect.with_outset((HALO_OUTSET * k, HALO_OUTSET * k));
    // Radius grows by the same `d` as the rect or the arcs do not share a centre
    // and the halo reads squarer than the card at the corners.
    let r = (corner + HALO_OUTSET) * k;
    // The blur's nine-patch can seam across the card's middle; glass would show it.
    canvas.save();
    let card = RRect::new_rect_xy(rect, corner * k, corner * k);
    canvas.clip_rrect(card, skia_safe::ClipOp::Difference, true);
    canvas.draw_rrect(RRect::new_rect_xy(spread, r, r), &p);
    canvas.restore();
}

/// A soft shadow falling below `rect`, drawn only outside it: glass shows what lies under.
pub fn drop_shadow(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f32, k: f32, alpha: f32) {
    let mut p = fill(Color4f::new(0.0, 0.0, 0.0, ui.shadow(alpha)));
    p.set_mask_filter(MaskFilter::blur(
        skia_safe::BlurStyle::Normal,
        10.0 * k,
        None,
    ));
    let shifted = rect.with_offset((0.0, 10.0 * k));
    canvas.save();
    let card = RRect::new_rect_xy(rect, corner * k, corner * k);
    canvas.clip_rrect(card, skia_safe::ClipOp::Difference, true);
    canvas.draw_rrect(RRect::new_rect_xy(shifted, corner * k, corner * k), &p);
    canvas.restore();
}

/// A spinner's line, a share of its radius, and the strength of the ring its arc runs round on.
const SPINNER_LINE: f64 = 2.0 / 9.0;
const SPINNER_RING: f32 = 0.25;

/// Loading spinner: a quarter of a ring, on its way round the rest of it. `t` is the shell clock.
pub fn spinner(canvas: &Canvas, ui: &Frame, cx: f64, cy: f64, r: f64, t: f64) {
    spinner_in(canvas, ui.ink(Tone::FULL), (cx, cy), r, t);
}

/// The spinner in an ink of its caller's.
pub(crate) fn spinner_in(canvas: &Canvas, ink: Color4f, (cx, cy): (f64, f64), r: f64, t: f64) {
    let start = (t * ambient::SPINNER).fract() * 360.0;
    let line = r * SPINNER_LINE;
    let on = (r - line / 2.0) as f32;
    let (cx, cy) = (cx as f32, cy as f32);
    let ring = Color4f {
        a: ink.a * SPINNER_RING,
        ..ink
    };
    canvas.draw_circle((cx, cy), on, &stroke(ring, line as f32));
    let mut arc = stroke(ink, line as f32);
    arc.set_stroke_cap(skia_safe::PaintCap::Round);
    let round = Rect::from_ltrb(cx - on, cy - on, cx + on, cy + on);
    canvas.draw_arc(round, start as f32, 90.0, false, &arc);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Ink;

    /// Skia's 4×5 row-major apply, without the clamp, so a channel below zero is visible.
    fn apply(m: &[f32; 20], c: [f32; 4]) -> [f32; 4] {
        core::array::from_fn(|row| {
            let o = row * 5;
            m[o] * c[0] + m[o + 1] * c[1] + m[o + 2] * c[2] + m[o + 3] * c[3] + m[o + 4]
        })
    }

    /// Focused card is identity, so every card can share one code path. A half-percent
    /// tint at d=0 is invisible on glass and wrong in every screenshot.
    #[test]
    fn recede_matrix_is_identity_at_the_focus() {
        let m = recede_matrix(&Frame::default(), 0.0);
        for c in [
            [1.0, 0.2, 0.4, 1.0],
            [0.0, 0.0, 0.0, 1.0],
            [0.3, 0.9, 0.1, 0.5],
        ] {
            let out = apply(&m, c);
            for i in 0..4 {
                assert!((out[i] - c[i]).abs() < 1e-5, "{c:?} became {out:?}");
            }
        }
    }

    #[test]
    fn recede_matrix_drains_colour_and_light_but_never_alpha() {
        let m = recede_matrix(&Frame::default(), 1.0);
        let c = [0.9f32, 0.2, 0.15, 1.0]; // high chroma: spread drain is the assertion
        let out = apply(&m, c);
        let spread = |v: [f32; 4]| v[0].max(v[1]).max(v[2]) - v[0].min(v[1]).min(v[2]);
        assert!(
            spread(out) < spread(c) * 0.7,
            "colour did not drain: {out:?}"
        );
        let lum = |v: [f32; 4]| 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
        assert!(lum(out) < lum(c), "it did not darken: {out:?}");
        // Alpha is untouched: coverflow sides overlap, so a recede that reached alpha
        // would show neighbours through each other.
        assert_eq!(out[3], 1.0);
    }

    /// Recede moves toward the ground, the opposite direction on a pale palette.
    /// Dark-palette screenshots miss this: a darkened neighbour gains contrast.
    #[test]
    fn recede_moves_toward_the_ground_on_a_pale_palette() {
        let lum = |v: [f32; 4]| 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
        let card = [0.55f32, 0.55, 0.6, 1.0];

        let ui = |id| Frame::new(Ink::of(crate::palette::palette(id)), false, false, 0.0);
        let violet = ui("violet");
        assert!(violet.ink.scrim.r < 0.5, "violet is a dark field");
        let dark_side = apply(&recede_matrix(&violet, 1.0), card);

        let sky = ui("sky");
        assert!(sky.ink.scrim.r > 0.5, "mint is a pale field");
        let pale_side = apply(&recede_matrix(&sky, 1.0), card);

        assert!(
            lum(dark_side) < lum(card),
            "on a dark field a receded card sinks"
        );
        assert!(
            lum(pale_side) > lum(card),
            "on a pale field it must LIFT, not sink: {pale_side:?}"
        );
        // Saturation has no handedness: both poles drain colour.
        let spread = |v: [f32; 4]| v[0].max(v[1]).max(v[2]) - v[0].min(v[1]).min(v[2]);
        assert!(spread(dark_side) < spread(card));
        assert!(spread(pale_side) < spread(card));
    }

    /// Recede must not clamp. The other tests are relative and never feed a dark
    /// input. `apply` omits Skia's clamp, so a channel below zero is the clip.
    #[test]
    fn a_dark_card_face_survives_a_full_recede() {
        // Coverless card at the quieter placeholder tint: the darkest face the shelf has.
        for p in crate::palette::PALETTES.iter().filter(|p| !p.light) {
            let ui = Frame::new(Ink::of(p), false, false, 0.0);
            let f = ui.card_face(0.20);
            let out = apply(&recede_matrix(&ui, 1.0), [f.r, f.g, f.b, 1.0]);
            for c in &out[..3] {
                assert!(
                    *c > 0.05,
                    "the recede crushed {}'s card face to black: {out:?}",
                    p.id
                );
            }
        }
    }

    /// A held or resting card keeps a share of its ink, more while focused; a live or offered
    /// one keeps it all.
    #[test]
    fn a_card_state_is_its_ink() {
        assert_eq!(CardState::Live.share(false), 1.0);
        assert_eq!(CardState::Offered.share(true), 1.0);
        assert_eq!(CardState::Resting.share(false), QUIET);
        assert_eq!(CardState::Held.share(true), QUIET_FOCUSED);
    }

    /// The surfaces on a flat field of `ground`, and the pixel in the middle of each.
    fn middle(ground: Color4f, draw: impl Fn(&Canvas, Rect)) -> [u8; 3] {
        let mut surface = skia_safe::surfaces::raster_n32_premul((300, 200)).unwrap();
        surface.canvas().clear(ground);
        draw(surface.canvas(), Rect::from_xywh(50.0, 50.0, 200.0, 100.0));
        let c = surface.peek_pixels().unwrap().get_color((150, 100));
        [c.r(), c.g(), c.b()]
    }

    /// The reduced interface's sheet and neutral plate cover what lies under them, and cast no
    /// shadow. In the full interface a little of it shows.
    #[test]
    fn a_reduced_sheet_is_opaque() {
        use skia_safe::colors::{BLACK, WHITE};
        for plate in [sheet, neutral] {
            for (reduced, covers) in [(true, true), (false, false)] {
                let ui = Frame::new(
                    Ink::of(crate::palette::palette("violet")),
                    false,
                    reduced,
                    0.0,
                );
                let on = |ground| middle(ground, |c, r| plate(c, &ui, r, 28.0, 1.0));
                assert_eq!(on(BLACK) == on(WHITE), covers, "reduced: {reduced}");
            }
        }
    }

    /// Words on a fill of full ink read on every palette.
    #[test]
    fn words_read_on_a_fill_of_ink() {
        for p in &crate::palette::PALETTES {
            let ui = Frame::new(Ink::of(p), false, false, 0.0);
            let ratio = crate::theme::contrast(on_ink(&ui), ui.ink(Tone::FULL));
            assert!(ratio > 7.0, "{}: {ratio}", p.id);
        }
    }

    /// Light words read on a sheet of every palette, over a white screen too.
    #[test]
    fn light_words_read_on_every_sheet() {
        let white = skia_safe::colors::WHITE;
        for p in &crate::palette::PALETTES {
            let ui = Frame::new(Ink::of(p), false, false, 0.0);
            let under = crate::theme::over(field_dark(&ui, VEIL_LUMA, VEIL), white);
            for i in 0..2 {
                let plate = field_dark(&ui, SHEET_LUMA[i], SHEET_FILL[i]);
                let plate = crate::theme::over(plate, under);
                let ratio = crate::theme::contrast(white, plate);
                assert!(ratio > 7.0, "{}: {ratio}", p.id);
                let dark = ui.on_dark().unwrap_or(ui.dim(1.0));
                let ratio = crate::theme::contrast(accent_ink(&dark), plate);
                assert!(ratio > 4.5, "the accent on {}: {ratio}", p.id);
            }
        }
    }

    /// A panel is a hairline round a bare field: nothing fills it, the edge draws.
    #[test]
    fn a_panel_is_a_line_round_the_field() {
        let mut surface = skia_safe::surfaces::raster_n32_premul((300, 200)).unwrap();
        let rect = Rect::from_xywh(20.0, 20.0, 260.0, 160.0);
        surface.canvas().clear(skia_safe::Color::BLACK);
        let ui = Frame::default();
        panel(
            surface.canvas(),
            &ui,
            rect,
            22.0,
            None,
            PanelStroke::Edge,
            1.5,
        );
        let px = surface.peek_pixels().unwrap();
        assert_eq!(
            px.get_color((150, 100)),
            skia_safe::Color::BLACK,
            "the field shows through"
        );
        assert_ne!(
            px.get_color((150, 20)),
            skia_safe::Color::BLACK,
            "the edge draws"
        );
    }
}

/// Under test, the rounded rectangles drawn on this thread between [`shapes::begin`] and
/// [`shapes::end`], device px with their corner: what [`panel`] and a player's tag draw.
#[cfg(test)]
pub(crate) mod shapes {
    use skia_safe::{Canvas, Rect};
    use std::cell::RefCell;

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) struct Shape {
        pub rect: Rect,
        pub corner: f32,
    }

    thread_local! {
        static DRAWN: RefCell<Option<Vec<Shape>>> = const { RefCell::new(None) };
    }

    pub(crate) fn begin() {
        DRAWN.with_borrow_mut(|d| *d = Some(Vec::new()));
    }

    pub(crate) fn end() -> Vec<Shape> {
        DRAWN.with_borrow_mut(Option::take).unwrap_or_default()
    }

    /// `rect` with `corner`, local px, as `canvas` draws it now.
    pub(crate) fn drawn(canvas: &Canvas, rect: Rect, corner: f32) {
        DRAWN.with_borrow_mut(|d| {
            if let Some(d) = d.as_mut() {
                let m = canvas.local_to_device_as_3x3();
                let rect = m.map_rect(rect).0;
                d.push(Shape {
                    rect,
                    corner: corner * m.scale_x(),
                });
            }
        });
    }
}
