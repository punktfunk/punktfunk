//! Shared look for the console shell: palette ink, embedded Geist, glass
//! panels, and the paint constructors every fill in this crate goes through.
//!
//! One file per concern; each public path is re-exported here.
//! - `paint`: [`fill`], [`stroke`], [`shaded`], [`layer`], the layer helpers, gradient paints.
//! - `ink`: the status colours and [`Ink`], per-frame palette state.
//! - `frame`: [`Frame`], what the shell builds each frame and hands down.
//! - `surface`: what is drawn under content: the five surfaces, [`panel`], [`card`], focus ring
//!   and halo, shadows, spinner.
//! - `text`: [`Fonts`], [`W`] and [`Styled`]: Geist, fallback faces, the paragraph cache.
//! - `tokens`: the look's names: type styles, tones, outlines, washes, corners, space, fade times.
//!
//! Skia's `Paint` defaults anti-alias off. [`fill`], [`stroke`], [`shaded`], and [`layer`] are
//! the only constructors; the shell test fails a stray `Paint::new` outside `paint.rs`.
//! Form screens share the aurora mesh at `calm = 1`. No static backdrop here.

mod frame;
mod ink;
mod paint;
pub(crate) mod surface;
mod text;
mod tokens;

pub use frame::Frame;
pub use ink::{Ink, ERROR, ONLINE_GREEN};
#[cfg(test)]
pub(crate) use paint::LAYERS;
pub use paint::{
    art_sampling, fill, glow_ring, layer, layer_flags, rim_light, ring_scrim, save_layer_alpha,
    save_layer_as, shaded, shaded_stroke, soft_shadow, stroke,
};
#[cfg(test)]
pub(crate) use surface::shapes;
pub use surface::{
    card, drop_shadow, focus_halo, focus_ring, panel, recede_matrix, spinner, CardState,
    PanelStroke,
};
pub use text::{build_fonts, build_fonts_with, Fonts, Styled, W};
pub use tokens::{
    corner, fade, is_short, pitch, scale_for, size, sized, space, wash, Tone, Type, Width, ACCENT,
    ACCENT_FILL, ACCENT_WASH, EDGE, EDGE_INSET, EDGE_INSET_NARROW, FLOAT_RAISED, FLOAT_REST,
    GLYPH_STROKE, HAIRLINE, HALF_CAP, LAYOUT_LEAST_H, NARROW_UNDER, SIDE_FLOOR, WIDE_FROM,
};

pub(crate) use frame::Finish;
pub(crate) use ink::{hex_rgb, luma, over, FAILURE_RED};

#[cfg(test)]
pub(crate) use ink::contrast;
#[cfg(test)]
pub(crate) use text::{test_fonts, TEST_FALLBACK};
