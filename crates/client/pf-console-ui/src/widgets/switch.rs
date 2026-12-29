//! The switch: a capsule track and a round knob. On, the track is filled with ink and the knob is
//! what reads on that. Its caller keeps the knob's place and eases it; the switch draws that
//! place. A row and a pill's trail draw it, and the kit's own switch.

use crate::theme::{fill, size, surface, wash, Frame};
use skia_safe::{Canvas, Color4f, RRect, Rect};

/// The knob's inset from the track's edge, design units.
const KNOB_INSET: f64 = 3.0;
/// The share of its opacity a switch that cannot be used keeps.
const OFF_SHARE: f32 = 0.35;

/// A switch whose track ends at `right` and is centred on `cy`, px. `glide` is the knob's place,
/// 0 off to 1 on; the track's strength follows it, and the knob's colour. Only `enabled` lowers
/// the whole.
pub fn switch(
    canvas: &Canvas,
    ui: &Frame,
    (right, cy): (f64, f64),
    glide: f64,
    enabled: bool,
    k: f64,
) {
    let (tw, th) = (size::SWITCH_W * k, size::SWITCH_H * k);
    let track = Rect::from_xywh(
        (right - tw) as f32,
        (cy - th / 2.0) as f32,
        tw as f32,
        th as f32,
    );
    let share = if enabled { 1.0 } else { OFF_SHARE };
    // The spring runs past its ends, and no colour does.
    let g = (glide as f32).clamp(0.0, 1.0);
    let strength = wash::SWITCH_OFF + (1.0 - wash::SWITCH_OFF) * g;
    let half = th as f32 / 2.0;
    canvas.draw_rrect(
        RRect::new_rect_xy(track, half, half),
        &fill(ui.fg(strength * share)),
    );
    // Off, the knob is white on every palette.
    let on = surface::on_ink(ui);
    let mix = |to: f32| 1.0 + (to - 1.0) * g;
    let knob = Color4f {
        r: mix(on.r),
        g: mix(on.g),
        b: mix(on.b),
        a: on.a * share,
    };
    let kx = f64::from(track.left) + th / 2.0 + glide * (tw - th);
    canvas.draw_circle(
        (kx as f32, cy as f32),
        (th / 2.0 - KNOB_INSET * k) as f32,
        &fill(knob),
    );
}
