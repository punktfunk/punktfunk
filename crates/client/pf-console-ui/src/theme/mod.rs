//! Shared look for the console shell: palette ink, embedded Geist, glass
//! panels, and the paint constructors every fill in this crate goes through.
//!
//! One file per concern; each public path is re-exported here.
//! - `paint`: [`fill`], [`stroke`], [`shaded`], [`layer`], the layer helpers, gradient paints.
//! - `ink`: the status colours and [`Ink`], per-frame palette state.
//! - `frame`: [`Frame`], what the shell builds each frame and hands down.
//! - `surface`: what is drawn under content: [`panel`], focus ring and halo, shadows, spinner.
//! - `text`: [`Fonts`] and [`W`]: Geist, fallback faces, the paragraph cache.
//! - `tokens`: the constants two things must agree on.
//!
//! Skia's `Paint` defaults anti-alias off. [`fill`], [`stroke`], [`shaded`], and [`layer`] are
//! the only constructors; the shell test fails a stray `Paint::new` outside `paint.rs`.
//! Form screens share the aurora mesh at `calm = 1`. No static backdrop here.

mod frame;
mod ink;
mod paint;
mod surface;
mod text;
mod tokens;

pub use frame::Frame;
pub use ink::{Ink, ERROR, ONLINE_GREEN};
pub use paint::{
    art_sampling, fill, glow_ring, layer, layer_flags, rim_light, ring_scrim, save_layer_alpha,
    shaded, shaded_stroke, soft_shadow, stroke,
};
pub use surface::{
    drop_shadow, focus_halo, focus_ring, panel, recede_matrix, spinner, PanelStroke,
};
pub use text::{build_fonts, build_fonts_with, Fonts, W};
pub use tokens::{EDGE_INSET, GLYPH_STROKE, HAIRLINE};

pub(crate) use ink::{hex_rgb, luma, over, FAILURE_RED};
pub(crate) use tokens::{SHEET_FILL, TRAY_FILL};

#[cfg(test)]
pub(crate) use ink::contrast;
#[cfg(test)]
pub(crate) use text::{test_fonts, TEST_FALLBACK};
