//! [`Frame`]: what one frame draws with, built by the shell once a frame and handed down.
//! Holds the ink, the reduced-motion and reduced-interface flags and the safe area's inset.
//! Holds no drawing: what paints under content is in `surface.rs`.

use super::ink::{Ink, DARK_INK, ONLINE_GREEN};
use super::tokens::{Tone, EDGE_AIR, EDGE_INSET};
use skia_safe::{Color4f, Rect};
use std::cell::Cell;

/// What one frame draws with: the palette's ink and the opacity its colours keep, whether
/// motion and the interface are reduced, the safe area's left inset, the legend, and the text
/// an input method is composing. The shell builds one a frame and hands it down in
/// [`crate::screens::Ctx`]; whatever draws takes it as `ui`.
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
    /// The share of its own opacity each colour this frame gives keeps: 1, or less in a frame
    /// from [`Frame::dim`]. A colour from elsewhere on that card, a poster or a badge's fixed
    /// green, takes it too.
    pub(crate) opacity: f32,
    /// The shell is painting a screen into a transition layer. A copy of the surface cannot
    /// see that layer, so a band drawn inside it would blur the field behind.
    pub(crate) in_layer: Cell<bool>,
    /// How strong a blur is here, 0–1. No point carries more than two, so what lies under a sheet gives
    /// way to the blurs of that ([`crate::blur`]).
    pub(crate) blurs: Cell<f32>,
    /// An input method's text in progress. The field being typed into draws it at its caret,
    /// underlined; it is not in the field's value until the input method commits it.
    pub(crate) preedit: String,
    /// The field being typed into as this frame drew it, device px, and its caret's offset
    /// from the field's left. The input method's candidate window opens there.
    pub(crate) caret: Cell<Option<(Rect, f32)>>,
    /// How far the screen goes on past the left, the top, the right and the foot of the page that is
    /// laid out now, design units: under the bar, the legend and a notch. A picture behind the page
    /// fills that too ([`Room`](crate::view::kit::Room)).
    pub(crate) past: Cell<[f64; 4]>,
    /// How far down that page the tray at the top of the screen has to reach, and how far up the one at
    /// its foot, for their blur to be whole under all that the shell writes there, design units. What has
    /// focus stays clear of the legend by as much where no tray stands at the foot.
    pub(crate) trays: Cell<[f64; 2]>,
    /// How much of what stands at the foot of the screen shows, 0–1: the hint bar, or on a remote
    /// the line at the screen's foot ([`foot_line`](crate::widgets::foot_line)). It leaves for a toast.
    pub(crate) foot: f32,
    /// The part of the surface this console draws in, device px, as the host clipped the
    /// canvas. A band's copy of the surface stays inside it. `None` is the whole surface.
    pub(crate) part: Option<skia_safe::IRect>,
}

/// What of a [`Frame`] shows in a picture at rest: its colours, how much of its own strength each
/// keeps, the legend, and whether motion and the interface are reduced. Something that does not
/// change looks the same in two frames that agree in this.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Finish {
    ink: Ink,
    opacity: f32,
    glyphs: crate::glyphs::GlyphStyle,
    reduce_motion: bool,
    reduced_ui: bool,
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
            opacity: 1.0,
            in_layer: Cell::new(false),
            blurs: Cell::new(1.0),
            preedit: String::new(),
            caret: Cell::new(None),
            past: Cell::default(),
            trays: Cell::default(),
            foot: 1.0,
            part: None,
        }
    }

    pub(crate) fn finish(&self) -> Finish {
        Finish {
            ink: self.ink,
            opacity: self.opacity,
            glyphs: self.glyphs,
            reduce_motion: self.reduce_motion,
            reduced_ui: self.reduced_ui,
        }
    }

    /// The frame after this one, for a host that draws the kit on its own. Nothing carries over.
    pub fn next(&self, ink: Ink, reduce_motion: bool, reduced_ui: bool, side_inset: f64) -> Frame {
        Frame::new(ink, reduce_motion, reduced_ui, side_inset)
    }

    /// The foreground at `alpha`. Text takes [`Frame::ink`]; a fill or an outline names its
    /// strength with its surface.
    pub fn fg(&self, alpha: f32) -> Color4f {
        let c = self.ink.fg;
        Color4f::new(c.r, c.g, c.b, alpha * self.opacity)
    }

    /// Text ink at `tone`'s rank.
    pub fn ink(&self, tone: Tone) -> Color4f {
        self.fg(tone.0)
    }

    /// The accent at `alpha`: [`ACCENT`](super::ACCENT) and its strengths name it.
    pub fn accent(&self, alpha: f32) -> Color4f {
        let c = self.ink.accent;
        Color4f::new(c.r, c.g, c.b, alpha * self.opacity)
    }

    /// Text wash. `alpha` is dark-field strength; multiplied by [`Ink::scrim`].a so a
    /// pale field does not bleach.
    pub fn shade(&self, alpha: f32) -> Color4f {
        let s = self.ink.scrim;
        Color4f::new(s.r, s.g, s.b, alpha * s.a * self.opacity)
    }

    /// Opaque coverless-card face, `tint` of the way along the ink's face ramp. Coverflow
    /// sides overlap, so glass would show the neighbour. Face and [`Frame::fg`] move opposite
    /// ways with the palette; a fixed near-black face under pale `fg` fails contrast.
    pub fn card_face(&self, tint: f32) -> Color4f {
        let [a, b] = self.ink.face;
        let mix = |x: f32, y: f32| x + (y - x) * tint;
        Color4f::new(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), self.opacity)
    }

    /// A drop shadow's alpha: `alpha` is dark-field strength, softened on brighter fields.
    pub fn shadow(&self, alpha: f32) -> f32 {
        alpha * self.ink.shadow * self.opacity
    }

    /// Black or white, whichever reads on `under`: black over a Rec. 709 luminance of 0.55,
    /// judged on the colour alone, as an accent is picked against the glass and not the field.
    pub fn on(&self, under: Color4f) -> Color4f {
        let luma = 0.2126 * under.r + 0.7152 * under.g + 0.0722 * under.b;
        let v = if luma > 0.55 { 0.0 } else { 1.0 };
        Color4f::new(v, v, v, self.opacity)
    }

    /// [`Frame::on`] the accent.
    pub fn on_accent(&self) -> Color4f {
        self.on(self.ink.accent)
    }

    /// Green text for what is live (online, playing) on glass: pastel under white ink, deep
    /// under dark ink.
    pub fn live(&self) -> Color4f {
        if self.ink.scrim.r > 0.5 {
            Color4f::new(0.06, 0.50, 0.18, self.opacity)
        } else {
            Color4f::new(0.64, 0.95, 0.60, self.opacity)
        }
    }

    /// The green of a mark, as the dot of a host that answers: bright under white ink, deep under dark
    /// ink, where the bright one is as pale as the background.
    pub(crate) fn online(&self) -> Color4f {
        if self.ink.scrim.r > 0.5 {
            self.live()
        } else {
            let a = self.opacity;
            Color4f { a, ..ONLINE_GREEN }
        }
    }

    /// This frame for a card at rest or held: each colour it gives keeps `by` of its opacity.
    /// A state is the ink dimmed, never a layer.
    pub fn dim(&self, by: f32) -> Frame {
        Frame {
            glyphs: self.glyphs,
            opacity: self.opacity * by,
            in_layer: Cell::new(self.in_layer.get()),
            blurs: self.blurs.clone(),
            foot: self.foot,
            ..Frame::new(
                self.ink,
                self.reduce_motion,
                self.reduced_ui,
                self.side_inset,
            )
        }
    }

    /// This frame for what stands on a plate that is dark on every palette: it has the dark look's
    /// ink. `None` where the ink is light already.
    pub(crate) fn on_dark(&self) -> Option<Frame> {
        let pale = self.ink.scrim.r > 0.5;
        pale.then(|| Frame {
            ink: DARK_INK,
            preedit: self.preedit.clone(),
            part: self.part,
            ..self.dim(1.0)
        })
    }

    /// The margin every screen shares, px from the layout's edge: [`EDGE_INSET`] from the
    /// screen's edge, of which a safe-area inset gives its share, and never under
    /// [`EDGE_AIR`] past the safe area.
    pub fn edge(&self, k: f64) -> f64 {
        (EDGE_INSET * k - self.side_inset).max(EDGE_AIR * k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dimmed frame's colours keep the share asked for, a dim of a dim compounds, and the
    /// frame it came from keeps its own.
    #[test]
    fn a_dimmed_frame_inks_at_its_share() {
        let ui = Frame::default();
        let half = ui.dim(0.5);
        assert_eq!(half.ink(Tone::SECOND).a, 0.7 * 0.5);
        assert_eq!(half.dim(0.5).fg(1.0).a, 0.25);
        let white = Color4f::new(1.0, 1.0, 1.0, 1.0);
        let on = half.on(white);
        assert_eq!((on.r, on.a), (0.0, 0.5), "black on white, dimmed");
        assert_eq!(ui.ink(Tone::SECOND).a, 0.7);
        let navy = Color4f::new(0.1, 0.1, 0.4, 1.0);
        assert_eq!(ui.on(navy).r, 1.0, "white on navy");
    }
}
