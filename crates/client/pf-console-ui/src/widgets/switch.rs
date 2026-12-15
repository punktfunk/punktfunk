//! The switch: a capsule track and a round knob. Its caller keeps the knob's place and eases
//! it; the switch draws that place. A settings row and a pill's trail draw it.

use crate::theme::{fill, Frame, ACCENT};
use skia_safe::{Canvas, Color4f, RRect, Rect};

/// The track's width and height, design units.
pub const SWITCH_W: f64 = 36.0;
pub const SWITCH_H: f64 = 20.0;
/// The knob's inset from the track's edge, design units.
const KNOB_INSET: f64 = 3.0;
/// The foreground's strength in the track while off.
const TRACK_OFF: f32 = 0.25;
/// The share of its opacity a switch that cannot be used keeps.
const OFF_SHARE: f32 = 0.35;

/// A switch whose track ends at `right` and is centred on `cy`, px. `glide` is the knob's place,
/// 0 off to 1 on; the track's colour and strength follow it from the foreground to the accent.
/// It keeps full strength in a dimmed frame: only `enabled` lowers it.
pub fn switch(
    canvas: &Canvas,
    ui: &Frame,
    (right, cy): (f64, f64),
    glide: f64,
    enabled: bool,
    k: f64,
) {
    let (tw, th) = (SWITCH_W * k, SWITCH_H * k);
    let track = Rect::from_xywh(
        (right - tw) as f32,
        (cy - th / 2.0) as f32,
        tw as f32,
        th as f32,
    );
    let share = if enabled { 1.0 } else { OFF_SHARE };
    let (on, off, g) = (ui.accent(ACCENT), ui.fg(TRACK_OFF), glide as f32);
    let mix = |a: f32, b: f32| a * g + b * (1.0 - g);
    let track_ink = Color4f::new(
        mix(on.r, off.r),
        mix(on.g, off.g),
        mix(on.b, off.b),
        (TRACK_OFF + (1.0 - TRACK_OFF) * g) * share,
    );
    let half = th as f32 / 2.0;
    canvas.draw_rrect(RRect::new_rect_xy(track, half, half), &fill(track_ink));
    let kx = f64::from(track.left) + th / 2.0 + glide * (tw - th);
    canvas.draw_circle(
        (kx as f32, cy as f32),
        (th / 2.0 - KNOB_INSET * k) as f32,
        &fill(Color4f::new(1.0, 1.0, 1.0, share)),
    );
}
