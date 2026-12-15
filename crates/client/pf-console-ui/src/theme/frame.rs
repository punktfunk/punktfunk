//! [`Frame`]: what one frame draws with, built by the shell once a frame and handed down.
//! Holds the ink, the reduced-motion and reduced-interface flags, the safe area's inset and
//! the element layer's ledger. Holds no drawing: what paints under content is in `surface.rs`.

use super::ink::{Ink, DARK_INK};
use super::tokens::{Tone, EDGE_AIR, EDGE_INSET};
use skia_safe::{Color4f, Rect};
use std::cell::Cell;

/// What one frame draws with: the palette's ink, whether motion and the interface are reduced,
/// the safe area's left inset, the legend, the element layer's focus ledger, and the text an
/// input method is composing. The shell builds one a frame with [`Frame::next`] and hands it
/// down in [`crate::screens::Ctx`]; whatever draws takes it as `ui`. A host drawing the kit on
/// its own makes one with [`Frame::new`].
pub struct Frame {
    pub ink: Ink,
    /// The legend of the device in hand: what the hint bar draws and what a sentence calls a
    /// button ([`crate::glyphs::button_name`]). [`Frame::new`] starts at Xbox letters.
    pub glyphs: crate::glyphs::GlyphStyle,
    /// Travel suppressed this frame. Callers keep the state change and drop the glide.
    /// Never used to skip a haptic: the pulse replaces the motion.
    pub reduce_motion: bool,
    /// The reduced interface: a TV-class GPU, as the setting resolves for this frame
    /// (`reduce_ui_res`). What draws cheaper there reads this, never the setting.
    pub reduced_ui: bool,
    /// The safe area's left inset, px ([`Frame::edge`]).
    pub side_inset: f64,
    /// The shell is painting a screen into a transition layer. A copy of the surface cannot
    /// see that layer, so a band drawn inside it would blur the field behind.
    pub(crate) in_layer: Cell<bool>,
    pub el: crate::el::Ledger,
    /// An input method's text in progress. The field being typed into draws it at its caret,
    /// underlined; it is not in the field's value until the input method commits it.
    pub(crate) preedit: String,
    /// The field being typed into as this frame drew it, device px, and its caret's offset
    /// from the field's left. The input method's candidate window opens there.
    pub(crate) caret: Cell<Option<(Rect, f32)>>,
}

impl Default for Frame {
    /// The dark look, at full motion, with no inset.
    fn default() -> Frame {
        Frame::new(DARK_INK, false, false, 0.0)
    }
}

impl Frame {
    pub fn new(ink: Ink, reduce_motion: bool, reduced_ui: bool, side_inset: f64) -> Frame {
        Frame {
            ink,
            glyphs: crate::glyphs::GlyphStyle::Letters,
            reduce_motion,
            reduced_ui,
            side_inset,
            in_layer: Cell::new(false),
            el: crate::el::Ledger::default(),
            preedit: String::new(),
            caret: Cell::new(None),
        }
    }

    /// The frame after this one. Only the focus a plate gave up here carries over.
    pub fn next(&self, ink: Ink, reduce_motion: bool, reduced_ui: bool, side_inset: f64) -> Frame {
        Frame {
            el: self.el.next(),
            ..Frame::new(ink, reduce_motion, reduced_ui, side_inset)
        }
    }

    /// The foreground at `alpha`. Text takes [`Frame::ink`]; a fill or an outline names its
    /// strength with its surface.
    pub fn fg(&self, alpha: f32) -> Color4f {
        let c = self.ink.fg;
        Color4f::new(c.r, c.g, c.b, alpha)
    }

    /// Text ink at `tone`'s rank.
    pub fn ink(&self, tone: Tone) -> Color4f {
        self.fg(tone.0)
    }

    pub fn accent(&self, alpha: f32) -> Color4f {
        let c = self.ink.accent;
        Color4f::new(c.r, c.g, c.b, alpha)
    }

    /// Text wash. `alpha` is dark-field strength; multiplied by [`Ink::scrim`].a so a
    /// pale field does not bleach.
    pub fn shade(&self, alpha: f32) -> Color4f {
        let s = self.ink.scrim;
        Color4f::new(s.r, s.g, s.b, alpha * s.a)
    }

    /// Opaque coverless-card face, `tint` of the way along the ink's face ramp. Coverflow
    /// sides overlap, so glass would show the neighbour. Face and [`Frame::fg`] move opposite
    /// ways with the palette; a fixed near-black face under pale `fg` fails contrast.
    pub fn card_face(&self, tint: f32) -> Color4f {
        let [a, b] = self.ink.face;
        let mix = |x: f32, y: f32| x + (y - x) * tint;
        Color4f::new(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), 1.0)
    }

    /// A drop shadow's alpha: `alpha` is dark-field strength, softened on brighter fields.
    pub fn shadow(&self, alpha: f32) -> f32 {
        alpha * self.ink.shadow
    }

    /// Black or white, whichever reads on `under`: black over a Rec. 709 luminance of 0.55,
    /// judged on the colour alone, as an accent is picked against the glass and not the field.
    pub fn on(&self, under: Color4f) -> Color4f {
        let luma = 0.2126 * under.r + 0.7152 * under.g + 0.0722 * under.b;
        let v = if luma > 0.55 { 0.0 } else { 1.0 };
        Color4f::new(v, v, v, 1.0)
    }

    /// [`Frame::on`] the accent.
    pub fn on_accent(&self) -> Color4f {
        self.on(self.ink.accent)
    }

    /// Green text for what is live (online, playing) on glass: pastel under white ink, deep
    /// under dark ink.
    pub fn live(&self) -> Color4f {
        if self.ink.scrim.r > 0.5 {
            Color4f::new(0.06, 0.50, 0.18, 1.0)
        } else {
            Color4f::new(0.64, 0.95, 0.60, 1.0)
        }
    }

    /// The margin every screen shares, px from the layout's edge: [`EDGE_INSET`] from the
    /// screen's edge, of which a safe-area inset gives its share, and never under
    /// [`EDGE_AIR`] past the safe area.
    pub fn edge(&self, k: f64) -> f64 {
        (EDGE_INSET * k - self.side_inset).max(EDGE_AIR * k)
    }
}
