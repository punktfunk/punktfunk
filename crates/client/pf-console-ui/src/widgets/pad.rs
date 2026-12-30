//! One controller drawn front-on from [`crate::pad_art`], at rest or live: the input test's
//! large pad, and the Controllers tab's pad cards. A [`PadTestState`] lights it; a default
//! state is a pad at rest.

use crate::model::PadTestState;
use crate::pad_art::{self, PadArt, Part};
use crate::theme::surface::on_ink;
use crate::theme::{fill, over, shaded, stroke, Fonts, Frame, Tone, W};
use punktfunk_core::config::GamepadPref;
use skia_safe::utils::parse_path;
use skia_safe::{
    canvas::SaveLayerRec, gradient, BlendMode, BlurStyle, Canvas, Color4f, MaskFilter, PaintCap,
    PaintJoin, Path, Point, Rect, TileMode,
};

impl PadTestState {
    pub(crate) fn axis(&self, name: &str) -> f32 {
        (self.axes.iter())
            .find(|(n, _)| n == name)
            .map_or(0.0, |(_, v)| *v)
    }

    fn held(&self, name: &str) -> bool {
        self.held.iter().any(|b| b == name)
    }

    /// Where a finger rests on trackpad `id` (axes `<id>X`, `<id>Y`), −1…1 each, +y down.
    /// `None` while nothing touches it: a client sends those axes only during a touch.
    fn finger(&self, id: &str) -> Option<(f32, f32)> {
        if id.is_empty() {
            return None;
        }
        let at = |axis: &str| {
            (self.axes.iter())
                .find(|(n, _)| n.strip_prefix(id) == Some(axis))
                .map(|(_, v)| v.clamp(-1.0, 1.0))
        };
        Some((at("X")?, at("Y")?))
    }

    /// How far trigger `id` is pulled, 0…1. One that only clicks has no axis: held is full.
    fn pull(&self, id: &str) -> f32 {
        match self.axis(id).clamp(0.0, 1.0) {
            0.0 if self.held(id) => 1.0,
            pull => pull,
        }
    }

    /// A stick's deflection, −1…1 each, +y down.
    fn tilt(&self, stick: &str) -> (f32, f32) {
        let (x, y) = if stick == "LS" {
            ("LX", "LY")
        } else {
            ("RX", "RY")
        };
        (self.axis(x).clamp(-1.0, 1.0), self.axis(y).clamp(-1.0, 1.0))
    }
}

/// What `art` engraves on the button `id`: its label's text, or `id` where it draws none.
pub(crate) fn engraved<'a>(art: &'static PadArt, id: &'a str) -> &'a str {
    (art.parts.iter())
        .find_map(|part| match part {
            Part::Label { on, text, .. } if *on == id => Some(*text),
            _ => None,
        })
        .unwrap_or(id)
}

/// The drawing for a pad family. Auto is the host's default build, the Xbox 360; an unknown
/// pad draws as the One.
pub(crate) fn art_for(pref: Option<GamepadPref>) -> &'static PadArt {
    let kind = match pref {
        None => "xboxone",
        Some(GamepadPref::Auto) => "xbox360",
        Some(p) => p.as_str(),
    };
    (pad_art::art(kind).or_else(|| pad_art::art("xbox360"))).expect("xbox360 has a master")
}

/// A [`PadArt`] with its path data parsed, one entry per part.
pub(crate) struct Drawing {
    pub(crate) art: &'static PadArt,
    paths: Vec<Option<Path>>,
}

impl Drawing {
    pub(crate) fn new(art: &'static PadArt) -> Drawing {
        let paths = (art.parts.iter())
            .map(|part| match part {
                Part::Body(d)
                | Part::Panel(d)
                | Part::Line(d)
                | Part::Button(_, d)
                | Part::Trigger(_, d)
                | Part::Glyph { d, .. }
                | Part::Mark { d, .. } => parse_path::from_svg(d),
                Part::Stick { .. } | Part::Label { .. } => None,
            })
            .collect();
        Drawing { art, paths }
    }
}

/// A cap's radius and its travel, as fractions of the well's.
const CAP: f32 = 0.72;
const TRAVEL: f32 = 0.42;
/// What is held: the glow around it, and the well of a trackpad that is pressed, shares of the
/// foreground.
const GLOW: f32 = 0.9;
const PRESSED: f32 = 0.4;

/// `drawing` at `scale` px per millimetre, top-left at `(x, y)`, lit from `state` (a default
/// state is a pad at rest), on `face`: the opaque colour under it, or `None` on a glass card,
/// where the tones keep their alpha and let the field through. A part's fill replaces the
/// parts under it, so a bumper hides the trigger behind it on either face. What is held is full
/// ink, which stands out on a page in the accent's own hue. The web console's `PadDiagram.tsx`
/// draws the same parts, with the same tones at rest.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_pad(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    drawing: &Drawing,
    state: &PadTestState,
    face: Option<Color4f>,
    x: f64,
    y: f64,
    scale: f64,
    k: f64,
) {
    let s = scale as f32;
    // One screen pixel, in millimetres.
    let px = k as f32 / s;
    let on_face = |c: Color4f| face.map_or(c, |f| over(c, f));
    let tone = |share: f32| on_face(ui.fg(share));
    let black = |share: f32| {
        let a = share * face.map_or(ui.opacity, |_| 1.0);
        on_face(Color4f::new(0.0, 0.0, 0.0, a))
    };
    // A part's fill: inside the drawing's own layer, so it replaces only the parts under it.
    let cover = |c: Color4f| {
        let mut p = fill(c);
        p.set_blend_mode(BlendMode::Src);
        p
    };
    let rim = |color: Color4f, width: f32| {
        let mut p = stroke(color, width * px);
        p.set_stroke_join(PaintJoin::Round);
        p
    };
    let lit = ui.ink(Tone::FULL);
    let ink = |on: bool| if on { on_ink(ui) } else { tone(0.75) };
    let glow = || {
        let mut p = fill(ui.fg(GLOW));
        p.set_mask_filter(MaskFilter::blur(BlurStyle::Normal, 1.5 * px, None));
        p
    };

    let (w, h) = (drawing.art.w * s, drawing.art.h * s);
    let bounds =
        Rect::from_xywh(x as f32, y as f32, w, h).with_outset((4.0 * k as f32, 4.0 * k as f32));
    let rec = SaveLayerRec::default().bounds(&bounds);
    canvas.save_layer(&rec.flags(crate::theme::layer_flags(canvas)));
    canvas.translate((x as f32, y as f32));
    canvas.scale((s, s));
    for (part, path) in drawing.art.parts.iter().zip(&drawing.paths) {
        match (part, path) {
            (Part::Body(_), Some(path)) => {
                // The shell catches the light from above.
                let b = path.bounds();
                let mut shell = shaded();
                shell.set_shader(gradient::shaders::linear_gradient(
                    (Point::new(0.0, b.top), Point::new(0.0, b.bottom)),
                    &gradient::Gradient::new(
                        gradient::Colors::new_evenly_spaced(
                            &[tone(0.11), tone(0.04)],
                            TileMode::Clamp,
                            None,
                        ),
                        gradient::Interpolation::default(),
                    ),
                    None,
                ));
                canvas.draw_path(path, &shell);
                canvas.draw_path(path, &rim(tone(0.32), 1.5));
            }
            (Part::Panel(_), Some(path)) => {
                canvas.draw_path(path, &cover(black(0.25)));
            }
            (Part::Line(_), Some(path)) => {
                canvas.draw_path(path, &rim(tone(0.22), 1.0));
            }
            (Part::Button(id, _), Some(path)) => {
                let on = state.held(id);
                if on {
                    canvas.draw_path(path, &glow());
                }
                canvas.draw_path(path, &cover(if on { lit } else { tone(0.14) }));
                canvas.draw_path(path, &rim(if on { lit } else { tone(0.3) }, 1.0));
                // The box ignores a pad's tilt (the SC2's ~10°); the clip keeps the dot inside.
                if let Some((fx, fy)) = state.finger(id) {
                    let b = path.bounds();
                    let r = b.width().min(b.height()) * 0.12;
                    let at = Point::new(
                        b.center_x() + fx * (b.width() / 2.0 - r),
                        b.center_y() + fy * (b.height() / 2.0 - r),
                    );
                    canvas.save();
                    canvas.clip_path(path, None, true);
                    canvas.draw_circle(at, r, &fill(if on { on_ink(ui) } else { lit }));
                    canvas.restore();
                }
            }
            (Part::Trigger(id, _), Some(path)) => {
                let pull = state.pull(id);
                canvas.draw_path(path, &cover(tone(0.14)));
                if pull > 0.0 {
                    // Fills from the tip as it is pulled.
                    let b = path.bounds();
                    canvas.save();
                    canvas.clip_path(path, None, true);
                    let far = Rect::from_ltrb(b.left, b.top, b.right, b.top + b.height() * pull);
                    canvas.draw_rect(far, &fill(lit));
                    canvas.restore();
                }
                let edge = if pull > 0.0 { lit } else { tone(0.3) };
                canvas.draw_path(path, &rim(edge, 1.0));
            }
            (&Part::Stick { id, cx, cy, r, pad }, _) => {
                let on = state.held(id);
                let (dx, dy) = state.tilt(id);
                let travel = r * if pad { 0.8 } else { TRAVEL };
                let well = if on && pad {
                    on_face(ui.fg(PRESSED))
                } else {
                    black(0.32)
                };
                canvas.draw_circle((cx, cy), r, &cover(well));
                canvas.draw_circle((cx, cy), r, &rim(tone(0.18), 1.0));
                let cap = Point::new(cx + dx * travel, cy + dy * travel);
                if pad {
                    if dx != 0.0 || dy != 0.0 {
                        canvas.draw_circle(cap, r * 0.16, &fill(lit));
                    }
                    continue;
                }
                if on {
                    canvas.draw_circle(cap, r * CAP, &glow());
                }
                let top = if on { lit } else { tone(0.24) };
                canvas.draw_circle(cap, r * CAP, &cover(top));
                let edge = if on { lit } else { tone(0.45) };
                canvas.draw_circle(cap, r * CAP, &rim(edge, 1.0));
                // The cap's dish.
                let dish = if on { on_ink(ui) } else { tone(0.12) };
                canvas.draw_circle(cap, r * CAP * 0.58, &rim(dish, 1.0));
            }
            (Part::Glyph { on, w, .. }, Some(path)) => {
                let mut p = stroke(ink(state.held(on)), *w);
                p.set_stroke_cap(PaintCap::Round);
                p.set_stroke_join(PaintJoin::Round);
                canvas.draw_path(path, &p);
            }
            (Part::Mark { on, .. }, Some(path)) => {
                canvas.draw_path(path, &fill(ink(state.held(on))));
            }
            (
                &Part::Label {
                    on,
                    x,
                    y,
                    size,
                    text,
                },
                _,
            ) => {
                let size = f64::from(size);
                let w = f64::from(fonts.measure(text, W::SemiBold, size));
                let (lx, ly) = (f64::from(x) - w / 2.0, f64::from(y) + size * 0.36);
                fonts.draw(canvas, text, lx, ly, W::SemiBold, size, ink(state.held(on)));
            }
            // A path that does not parse draws nothing; the master tests keep that out.
            (_, None) => {}
        }
    }
    canvas.restore();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(held: &[&str], axes: &[(&str, f32)]) -> PadTestState {
        PadTestState {
            held: held.iter().map(|b| (*b).to_string()).collect(),
            axes: axes.iter().map(|(n, v)| ((*n).to_string(), *v)).collect(),
            ..PadTestState::default()
        }
    }

    /// A trackpad's dot needs both of its axes; the sticks' axes never place one.
    #[test]
    fn a_finger_needs_both_axes() {
        let s = state(&[], &[("LX", 0.5), ("LPadX", -2.0), ("LPadY", 0.25)]);
        assert_eq!(s.finger("LPad"), Some((-1.0, 0.25)));
        assert_eq!(s.finger("Touchpad"), None);
        assert_eq!(s.finger("L"), None, "LX is a stick, not a pad named L");
        assert_eq!(s.finger(""), None);
        let half = state(&[], &[("TouchpadX", 0.3)]);
        assert_eq!(half.finger("Touchpad"), None);
    }

    /// A trigger reads as held from half its travel, and still fills only as far as it is pulled.
    #[test]
    fn a_trigger_fills_as_far_as_it_is_pulled() {
        assert_eq!(state(&["LT"], &[("LT", 0.6)]).pull("LT"), 0.6);
        assert_eq!(state(&["LT"], &[("LT", 0.0)]).pull("LT"), 1.0, "a click");
        assert_eq!(state(&["RT"], &[("LT", 0.0)]).pull("LT"), 0.0);
    }

    /// A held button is white on a dark page and dark on a pale one, whatever the accent is.
    #[test]
    fn what_is_held_is_full_ink() {
        let fonts = crate::theme::build_fonts().unwrap();
        let d = Drawing::new(art_for(Some(GamepadPref::XboxOne)));
        let parts = d.art.parts.iter().zip(&d.paths);
        let mut a = parts.filter(|(p, _)| matches!(p, Part::Button("A", _)));
        let a = a.next().unwrap().1.as_ref().unwrap().bounds();
        // Over its letter.
        let at = (4.0 * a.center_x(), 4.0 * (a.top + 0.15 * a.height()));
        let at = (at.0 as i32, at.1 as i32);
        for palette in &crate::palette::PALETTES {
            let ui = Frame::new(crate::theme::Ink::of(palette), false, false, 0.0);
            let mut surface = skia_safe::surfaces::raster_n32_premul((700, 500)).unwrap();
            let (canvas, held) = (surface.canvas(), state(&["A"], &[]));
            draw_pad(canvas, &ui, &fonts, &d, &held, None, 0.0, 0.0, 4.0, 1.0);
            let c = surface.peek_pixels().unwrap().get_color(at);
            let full = ui.ink(Tone::FULL).to_color();
            let off = [(c.r(), full.r()), (c.g(), full.g()), (c.b(), full.b())];
            let same = off.iter().all(|(is, ink)| is.abs_diff(*ink) <= 1);
            assert!(same, "{}: {c:?}, not {full:?}", palette.id);
        }
    }

    /// Every pad kind has its own drawing; only Auto borrows one.
    #[test]
    fn every_pad_kind_has_a_drawing() {
        for &pref in &GamepadPref::ALL[1..] {
            assert!(
                pad_art::art(pref.as_str()).is_some(),
                "{pref:?} has no master"
            );
        }
    }

    /// Every part parses and stays in its box, and every pad can light what a test asks for.
    #[test]
    fn every_master_parses_and_carries_the_core_controls() {
        for &pref in &GamepadPref::ALL[1..] {
            let art = art_for(Some(pref));
            let d = Drawing::new(art);
            let inside = |r: Rect| {
                r.left >= -0.01
                    && r.top >= -0.01
                    && r.right <= art.w + 0.01
                    && r.bottom <= art.h + 0.01
            };
            let mut ids = Vec::new();
            for (part, path) in art.parts.iter().zip(&d.paths) {
                match part {
                    &Part::Stick { id, cx, cy, r, .. } => {
                        ids.push(id);
                        let cap = r * (CAP + TRAVEL);
                        assert!(
                            inside(Rect::from_ltrb(cx - cap, cy - cap, cx + cap, cy + cap)),
                            "{pref:?} {id}"
                        );
                    }
                    Part::Label { .. } => {}
                    Part::Button(id, _) | Part::Trigger(id, _) => {
                        ids.push(id);
                        let p = path
                            .as_ref()
                            .unwrap_or_else(|| panic!("{pref:?} {id} parses"));
                        assert!(
                            inside(p.compute_tight_bounds()),
                            "{pref:?} {id} leaves the box"
                        );
                    }
                    _ => {
                        let p = path
                            .as_ref()
                            .unwrap_or_else(|| panic!("{pref:?} part parses"));
                        assert!(inside(p.compute_tight_bounds()), "{pref:?} leaves the box");
                    }
                }
            }
            for id in [
                "A", "B", "X", "Y", "LB", "RB", "LT", "RT", "LS", "RS", "Up", "Down", "Left",
                "Right", "Start", "Guide",
            ] {
                assert!(ids.contains(&id), "{pref:?} has no {id}");
            }
        }
    }

    /// `PF_CONSOLE_DUMP=dir cargo test -p pf-console-ui --lib dump_pad_test -- --ignored`
    /// writes each pad mid-test for a look. The picture fills `PF_DUMP_SIZE`'s width (640 when
    /// unset) and its own height follows; `PF_DUMP_SCALE` sets the stroke floor (1 when unset).
    #[test]
    #[ignore]
    fn dump_pad_test() {
        let ui = &crate::theme::Frame::default();
        let dump = crate::dump::Dump::from_env((640, 0));
        let fonts = crate::theme::build_fonts().unwrap();
        let s = state(
            &["A", "RB", "Up", "Start", "LS", "R4", "Touchpad"],
            &[
                ("LX", -0.7),
                ("LY", 0.5),
                ("RX", 0.9),
                ("LT", 0.4),
                ("RT", 1.0),
                ("LPadX", -0.5),
                ("LPadY", 0.6),
                ("TouchpadX", 0.4),
                ("TouchpadY", -0.3),
            ],
        );
        for &pref in &GamepadPref::ALL[1..] {
            let d = Drawing::new(art_for(Some(pref)));
            let scale = f64::from(dump.w - 40) / f64::from(d.art.w);
            let h = (f64::from(d.art.h) * scale) as i32 + 40;
            let mut surface = skia_safe::surfaces::raster_n32_premul((dump.w, h)).unwrap();
            surface
                .canvas()
                .clear(skia_safe::Color::from_rgb(18, 20, 28));
            let k = dump.scale.unwrap_or(1.0);
            let face = Some(ui.card_face(0.12));
            draw_pad(
                surface.canvas(),
                ui,
                &fonts,
                &d,
                &s,
                face,
                20.0,
                20.0,
                scale,
                k,
            );
            dump.save(&mut surface, &format!("pad-{}", pref.as_str()));
        }
    }
}
