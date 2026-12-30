//! What the shell paints over the whole surface, past the safe area: the field behind every screen,
//! the trays over what a screen scrolls to its top and its foot, the field again over a title band,
//! and a takeover's ground.
//!
//! The field moves by itself, and so do the trays' depths: their painters read both as they paint, so
//! that no frame edits the tree for them.

use crate::glyphs::GlyphStyle;
use crate::render::{Look, Painter};
use crate::shell::backdrop::{Backdrop, Detail};
use crate::shell::TOP_BAND;
use crate::theme::{self, space, Fonts, Frame};
use crate::view::kit::legend_top;
use crate::widgets::{tray, tray_under, Toward};
use skia_safe::{colors::BLACK, gradient, BlendMode, Canvas, Color4f, Point, Rect, TileMode};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The surface as its painters share it.
#[derive(Clone)]
pub(crate) struct Scene {
    pub(crate) backdrop: Rc<RefCell<Backdrop>>,
    pub(crate) detail: Detail,
    /// From each side of the surface to the safe area, px: left, top, right and bottom.
    pub(crate) insets: [f32; 4],
    /// The height of the band at the foot, design units.
    pub(crate) foot: f64,
    /// How far the trays reach past the bands at the top and at the foot, px: as deep as what the
    /// screens have standing over them.
    pub(crate) reach: Rc<Cell<(f32, f32)>>,
    pub(crate) blur: Rc<Cell<TrayBlur>>,
}

/// How the trays blur, by what the screens have under them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TrayBlur {
    /// How strong it is, 0–1. A sheet's frost takes its place: two blurs are as many as a screen
    /// stacks.
    pub(crate) strength: f32,
    /// How much of the screen stands on a title's picture, 0–1.
    pub(crate) picture: f32,
    /// How much is scrolled past the top, 0–1 of a run-up.
    pub(crate) scrolled: f32,
}

impl Default for TrayBlur {
    fn default() -> TrayBlur {
        TrayBlur {
            strength: 1.0,
            picture: 0.0,
            scrolled: 0.0,
        }
    }
}

impl PartialEq for Scene {
    fn eq(&self, other: &Scene) -> bool {
        Rc::ptr_eq(&self.backdrop, &other.backdrop)
            && Rc::ptr_eq(&self.reach, &other.reach)
            && Rc::ptr_eq(&self.blur, &other.blur)
            && (self.detail, self.insets, self.foot) == (other.detail, other.insets, other.foot)
    }
}

impl Scene {
    /// The safe area of the surface `all`.
    fn safe(&self, all: Rect) -> Rect {
        let [left, top, right, bottom] = self.insets;
        Rect::from_ltrb(
            all.left + left,
            all.top + top,
            all.right - right,
            all.bottom - bottom,
        )
    }

    fn draw(&self, canvas: &Canvas, all: Rect, t: f64) {
        let (field, (w, h)) = (self.backdrop.borrow(), (all.width(), all.height()));
        canvas.save();
        canvas.translate((all.left, all.top));
        field.draw(canvas, w.into(), h.into(), t, field.bg_mix, self.detail);
        canvas.restore();
    }
}

/// The field. Under Reduce Motion it stands still.
#[derive(PartialEq)]
pub(crate) struct Field(pub(crate) Scene);

impl Painter for Field {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn reads_clock(&self, reduced: bool) -> bool {
        !reduced
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, _: &Fonts, rect: Rect, _: f64, look: &Look) {
        #[cfg(test)]
        crate::textprobe::part("screens");
        self.0.draw(canvas, rect, look.t);
    }
}

/// A tray, out to the canvas's edges on its side of the screen: what is under it, blurred, and no
/// colour of its own. From the top edge of the legend on the blur is whole. The top of a title's picture
/// stays sharp until rows come up over it.
#[derive(PartialEq)]
pub(super) struct Tray(pub(super) Scene, pub(super) Toward);

impl Painter for Tray {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        #[cfg(test)]
        crate::textprobe::part("chrome");
        let Tray(scene, toward) = self;
        let (safe, reach) = (scene.safe(rect), scene.reach.get());
        let mut to = canvas.local_clip_bounds().unwrap_or(rect);
        match toward {
            Toward::Top => to.bottom = safe.top + (TOP_BAND * k) as f32 + reach.0,
            Toward::Bottom => to.top = safe.bottom - (scene.foot * k) as f32 - reach.1,
        }
        let TrayBlur {
            strength,
            picture,
            scrolled,
        } = scene.blur.get();
        // A remote has no legend: at its foot stands one line at the most, further from the glass.
        let legend = *toward == Toward::Bottom && ui.glyphs != GlyphStyle::Remote;
        if legend {
            let high = legend_top(f64::from(safe.width()) / k) * k;
            return tray_under(canvas, ui, to, safe.bottom - high as f32, k, strength);
        }
        let strength = match toward {
            Toward::Top => strength * (1.0 - picture * (1.0 - scrolled)),
            Toward::Bottom => strength,
        };
        tray(canvas, ui, to, *toward, k, strength);
    }
}

/// The field again over a title band, as dim as a sheet of the page has the rest of it: whole behind
/// the title's words and fading out above the content's top, so that what scrolls up under the band
/// fades before it reaches them. A title on two lines or with a facts line reaches past the whole part.
#[derive(PartialEq)]
pub(super) struct Cover(pub(super) Scene);

impl Painter for Cover {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn reads_clock(&self, reduced: bool) -> bool {
        !reduced
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, look: &Look) {
        let gap = (space::CARD_GAP * k) as f32;
        let clear = self.0.safe(rect).top + (TOP_BAND * k) as f32 - gap / 2.0;
        let edges = canvas.local_clip_bounds().unwrap_or(rect);
        let band = Rect::from_ltrb(edges.left, edges.top, edges.right, clear);
        canvas.save();
        canvas.clip_rect(band, None, false);
        theme::save_layer_alpha(canvas, band, 1.0);
        self.0.draw(canvas, rect, look.t);
        theme::surface::veil(canvas, &ui.dim(ui.dimmed.get()), band);
        let alpha = |a: f32| Color4f { a, ..BLACK };
        let mut p = theme::fill(alpha(1.0));
        p.set_blend_mode(BlendMode::DstIn);
        p.set_shader(gradient::shaders::linear_gradient(
            (Point::new(0.0, clear - gap), Point::new(0.0, clear)),
            &gradient::Gradient::new(
                gradient::Colors::new(&[alpha(1.0), alpha(0.0)], None, TileMode::Clamp, None),
                gradient::Interpolation::default(),
            ),
            None,
        ));
        canvas.draw_rect(band, &p);
        canvas.restore();
        canvas.restore();
    }
}

/// A takeover's ground: the home screens' field, so that this reads as the console taking over, with
/// a pool of shade under the middle so that text separates from a bright field.
///
/// It covers the whole surface, as the field does: one that ends at the safe area leaves a lighter
/// strip with a hard edge at a cutout. The pool centres on the safe area, where the text stands.
#[derive(PartialEq)]
pub(crate) struct Ground(pub(crate) Scene);

impl Painter for Ground {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn reads_clock(&self, reduced: bool) -> bool {
        !reduced
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, _: f64, look: &Look) {
        #[cfg(test)]
        crate::textprobe::part("over");
        let (w, h) = (rect.width(), rect.height());
        let safe = self.0.safe(Rect::from_wh(w, h));
        let centre = Point::new(safe.center_x(), safe.center_y());
        let pool = |canvas: &Canvas| {
            let mut shade = theme::shaded();
            let shades = [ui.shade(0.5), ui.shade(0.0)];
            shade.set_shader(gradient::shaders::radial_gradient(
                (centre, w.max(h) * 0.42),
                &gradient::Gradient::new(
                    gradient::Colors::new_evenly_spaced(&shades, TileMode::Clamp, None),
                    gradient::Interpolation::default(),
                ),
                None,
            ));
            canvas.draw_rect(Rect::from_wh(w, h), &shade);
        };
        canvas.save();
        canvas.translate((rect.left, rect.top));
        let (w, h) = (w.into(), h.into());
        let field = self.0.backdrop.borrow();
        field.draw_ground(canvas, w, h, look.t, self.0.detail, centre, pool);
        canvas.restore();
    }
}

/// A hairline at the edge strength inside `part`, which `canvas` starts at, along each of its edges
/// that is not the `window`'s: the seam that tells this side from its neighbour. A stream side draws
/// none, so a split of two streams keeps a still overlay.
#[cfg(any(
    test,
    all(any(target_os = "linux", windows), feature = "vulkan-overlay")
))]
pub(crate) fn seam(
    canvas: &Canvas,
    ui: &Frame,
    part: pf_client_core::sides::Rect,
    (ww, wh): (i32, i32),
    k: f64,
) {
    let line = (theme::HAIRLINE * k).round().max(1.0) as f32;
    let (w, h) = (part.w as f32, part.h as f32);
    let mut seam = skia_safe::PathBuilder::new();
    let (right, foot) = (part.x + part.w < ww as u32, part.y + part.h < wh as u32);
    let edges = [
        (part.x > 0, Rect::from_xywh(0.0, 0.0, line, h)),
        (part.y > 0, Rect::from_xywh(0.0, 0.0, w, line)),
        (right, Rect::from_xywh(w - line, 0.0, line, h)),
        (foot, Rect::from_xywh(0.0, h - line, w, line)),
    ];
    for (_, r) in edges.iter().filter(|(inner, _)| *inner) {
        seam.add_rect(r, None, None);
    }
    // One path: where two lines cross, the corner fills once.
    let ink = theme::fill(ui.fg(theme::EDGE));
    canvas.draw_path(&seam.detach(), &ink);
}
