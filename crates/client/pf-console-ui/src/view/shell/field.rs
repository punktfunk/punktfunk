//! What the shell paints over the whole surface, past the safe area: the field behind every screen,
//! the trays over what a screen scrolls to its top and its foot, the field again over a title band,
//! and a takeover's ground.
//!
//! The field moves by itself, and so do the trays' depths: their painters read both as they paint, so
//! that no frame edits the tree for them.

use crate::render::{Look, Painter};
use crate::shell::backdrop::{Backdrop, Detail};
use crate::shell::TOP_BAND;
use crate::theme::{self, space, Fonts, Frame};
use crate::view::kit::SHADE_INK;
use crate::widgets::{tray, tray_ground, Toward, TRAY_GROUND_FULL};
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
    pub(crate) fill: Rc<Cell<Fill>>,
}

/// What the trays are made of, from what the screens have under them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fill {
    /// How much there is to scroll past the top and past the foot, 0–1 of a run-up.
    pub(crate) past: [f32; 2],
    /// How high the words are that stand over the rows at the foot, px.
    pub(crate) words: f32,
    /// How strong the blur is, 0–1. A sheet's frost takes its place: two blurs are as many as a
    /// screen stacks.
    pub(crate) blur: f32,
    /// How much of the screen stands on a title's picture, 0–1. That is dark at its foot on every
    /// palette.
    pub(crate) picture: f32,
}

impl Default for Fill {
    fn default() -> Fill {
        Fill {
            past: [0.0; 2],
            words: 0.0,
            blur: 1.0,
            picture: 0.0,
        }
    }
}

impl PartialEq for Scene {
    fn eq(&self, other: &Scene) -> bool {
        Rc::ptr_eq(&self.backdrop, &other.backdrop)
            && Rc::ptr_eq(&self.reach, &other.reach)
            && Rc::ptr_eq(&self.fill, &other.fill)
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

/// A tray, out to the canvas's edges on its side of the screen. It takes the background's ground
/// colour on a pale one, and where words stand over the rows at the foot. That goes with the last of
/// the rows under it, as the run-up does. On a title's picture it is as on a dark background, and what
/// stands behind words is the picture's own dark. The top of the picture stays sharp until rows come up
/// over it.
#[derive(PartialEq)]
pub(crate) struct Tray(pub(crate) Scene, pub(crate) Toward);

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
        let band = match toward {
            Toward::Top => (TOP_BAND * k) as f32,
            Toward::Bottom => (scene.foot * k) as f32,
        };
        match toward {
            Toward::Top => to.bottom = safe.top + band + reach.0,
            Toward::Bottom => to.top = safe.bottom - band - reach.1,
        }
        let Fill {
            past,
            words,
            blur,
            picture,
        } = scene.fill.get();
        let blur = match toward {
            Toward::Top => blur * (1.0 - picture * (1.0 - past[0])),
            Toward::Bottom => blur,
        };
        tray(canvas, ui, to, *toward, k, blur);
        let pale = ui.ink.scrim.r > 0.5;
        // Where no words say so it is full where the bar and the legend start.
        let (past, full) = match toward {
            Toward::Top if pale => (
                past[0] * (1.0 - picture),
                safe.top + band * TRAY_GROUND_FULL,
            ),
            Toward::Bottom if words > 0.0 => (past[1], safe.bottom - band - words),
            Toward::Bottom if pale => (
                past[1] * (1.0 - picture),
                safe.bottom - band * TRAY_GROUND_FULL,
            ),
            _ => return,
        };
        let own = scene.backdrop.borrow().ground();
        let dark = [SHADE_INK.r, SHADE_INK.g, SHADE_INK.b];
        let ground = [0, 1, 2].map(|i| own[i] + (dark[i] - own[i]) * picture);
        tray_ground(canvas, to, *toward, full, k, ground, past);
    }
}

/// The field again over a title band: whole behind the title's words and fading out above the
/// content's top, so that what scrolls up under the band fades before it reaches them. A title on two
/// lines or with a facts line reaches past the whole part.
#[derive(PartialEq)]
pub(super) struct Cover(pub(super) Scene);

impl Painter for Cover {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn reads_clock(&self, reduced: bool) -> bool {
        !reduced
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, _: &Fonts, rect: Rect, k: f64, look: &Look) {
        let gap = (space::CARD_GAP * k) as f32;
        let clear = self.0.safe(rect).top + (TOP_BAND * k) as f32 - gap / 2.0;
        let edges = canvas.local_clip_bounds().unwrap_or(rect);
        let band = Rect::from_ltrb(edges.left, edges.top, edges.right, clear);
        canvas.save();
        canvas.clip_rect(band, None, false);
        theme::save_layer_alpha(canvas, band, 1.0);
        self.0.draw(canvas, rect, look.t);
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
