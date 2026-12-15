//! Constants two things must agree on: the glyph stroke, the hairline, the screen-edge inset
//! and the two modal plates. A number one function alone uses stays beside that function.

use skia_safe::Color4f;

/// A modal card's plate over its scrim: the ring editor's picker, the shortcut recorder.
pub(crate) const SHEET_FILL: Color4f = Color4f::new(0.06, 0.055, 0.1, 0.96);
/// A key tray's plate: the on-screen keyboard's and the key combination editor's.
pub(crate) const TRAY_FILL: Color4f = Color4f::new(0.05, 0.045, 0.09, 0.55);

/// Glyph stroke, dp: every Lucide mark and device silhouette, whatever its box, so a 44 dp
/// mark and a 20 dp chevron on one screen share a weight. `icons::draw_icon` and
/// `glyphs::pad_mark` apply it; nothing else picks a stroke for a glyph.
pub const GLYPH_STROKE: f64 = 1.5;
/// Hairline, dp: the edge of a badge, a keycap or a battery cell — a container, not a glyph.
/// Unscaled it reads thinner than every other edge on HiDPI.
pub const HAIRLINE: f64 = 1.2;

/// Content inset from the screen edge, design units: a ten-foot column, read from a sofa.
pub const EDGE_INSET: f64 = 40.0;
/// Least air between the safe area and content, design units. A notch or a rounded
/// corner is not a margin.
pub(super) const EDGE_AIR: f64 = 20.0;
