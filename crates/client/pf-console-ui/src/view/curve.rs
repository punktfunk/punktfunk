//! The speed test's curve: a burst's throughput over time, at round rates and whole seconds.
//!
//! Samples land a few times a second. [`Eased`] is the curve between them, and the page steps it once
//! a frame.

use crate::anim::{ambient, approach};
use crate::model::SpeedStatus;
use crate::render::{Look, Painter};
use crate::theme::{fade, fill, space, Fonts, Frame, Tone, Type};
use skia_safe::{gradient, Canvas, PathBuilder, Point, Rect, TileMode};

/// The curve in the room it is given.
#[derive(Clone, PartialEq)]
pub(crate) struct Curve {
    pub(crate) trace: Vec<(f32, u32)>,
    /// The recommendation, once there is an answer.
    pub(crate) rec: Option<u32>,
    /// More samples are to come: the head of the line pulses, and before the first one a spinner
    /// turns.
    pub(crate) live: bool,
    pub(crate) eased: Eased,
}

/// From the sides of its room to the curve and its labels, and what the labels over and under it take.
const SIDE: f64 = 14.0;
const OVER: f64 = 26.0;
const UNDER: f64 = 32.0;
/// The widest rate at the left of a curve. The line starts beside the rates, so that it crosses none, and
/// its left end stays where it is while the scale eases.
const WIDEST: &str = "000 Mbit/s";

impl Painter for Curve {
    /// It takes the room it is given.
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn reads_clock(&self, _: bool) -> bool {
        self.live
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let px = |at: f64| (at * k) as f32;
        let r = Rect::from_ltrb(
            rect.left + px(SIDE),
            rect.top + px(OVER),
            rect.right - px(SIDE),
            rect.bottom - px(UNDER),
        );
        self.draw(canvas, ui, fonts, r, k, look.t);
    }
}

/// A rate as people read it: tenths under 10 Mbit/s, whole megabits above, gigabits past
/// 1000. A readout: the same figures in every language.
pub(crate) fn mbps(kbps: u32) -> String {
    match kbps {
        0..10_000 => format!("{:.1} Mbit/s", f64::from(kbps) / 1_000.0),
        10_000..1_000_000 => format!("{} Mbit/s", kbps / 1_000),
        _ => format!("{:.1} Gbit/s", f64::from(kbps) / 1_000_000.0),
    }
}

/// Past its last sample, a live line runs on at most this long: a late poll holds it, it does
/// not run away.
const RUN_ON_S: f64 = 0.4;

/// The curve as drawn this frame. Samples land a few times a second, so the line runs on to now, its
/// head glides onto each new sample, and the scales and the figure ease.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Eased {
    /// The test this curve follows; another starts it over.
    key: Option<String>,
    samples: usize,
    /// Seconds since measuring began that the line reaches.
    now: f64,
    /// The rate at the head of the line, and the figure in words beside it, kbps.
    head: f64,
    pub(crate) figure: f64,
    x_max: f64,
    y_max: f64,
    /// The round scale the gridlines are labelled with.
    y_round: u32,
}

impl Eased {
    /// Chases `sp` by `dt`; `done` is the measured rate, `rec` the recommendation.
    pub(crate) fn step(&mut self, sp: &SpeedStatus, done: Option<u32>, rec: Option<u32>, dt: f64) {
        if self.key.as_deref() != Some(sp.key.as_str()) || sp.trace.len() < self.samples {
            let (x, y) = chart_scale(&[], 0);
            *self = Eased {
                key: Some(sp.key.clone()),
                x_max: f64::from(x),
                y_max: f64::from(y),
                y_round: y,
                ..Eased::default()
            };
        }
        self.samples = sp.trace.len();
        let (last_s, last) = sp
            .trace
            .last()
            .map_or((0.0, 0), |&(s, v)| (f64::from(s), v));
        let to = match (done, sp.trace_start) {
            (None, Some(t0)) => t0.elapsed().as_secs_f64().clamp(last_s, last_s + RUN_ON_S),
            _ => last_s,
        };
        self.now = approach(self.now, to, dt, fade::STATE);
        self.head = approach(self.head, f64::from(last), dt, fade::APPEAR);
        self.figure = approach(
            self.figure,
            f64::from(done.unwrap_or(last)),
            dt,
            fade::APPEAR,
        );
        let peak = sp.trace.iter().map(|p| p.1).chain(rec).max().unwrap_or(0);
        let (_, y) = chart_scale(&sp.trace, peak);
        self.y_round = y;
        self.x_max = approach(self.x_max, self.now.max(2.0).ceil(), dt, fade::FIELD);
        self.y_max = approach(self.y_max, f64::from(y), dt, fade::FIELD);
    }

    /// The samples as drawn: the last one at the head's rate, the line run on to now.
    fn points(&self, trace: &[(f32, u32)]) -> Vec<(f32, u32)> {
        let mut out = trace.to_vec();
        let head = self.head.round() as u32;
        if let Some(last) = out.last_mut() {
            last.1 = head;
            if self.now > f64::from(last.0) {
                out.push((self.now as f32, head));
            }
        }
        out
    }
}

/// The chart's reach: whole seconds, at least two, and a round rate over the peak with room
/// above it, so the gridline labels read as round numbers.
fn chart_scale(trace: &[(f32, u32)], peak: u32) -> (f32, u32) {
    let x_max = trace.last().map_or(2.0, |p| p.0).max(2.0).ceil();
    let want = f64::from(peak.max(1_000)) * 1.05;
    let mag = 10f64.powf(want.log10().floor());
    let step = [1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0]
        .into_iter()
        .map(|m| m * mag)
        .find(|v| *v >= want)
        .unwrap_or(10.0 * mag);
    (x_max, step as u32)
}

/// Trace points in `r`, from the origin: measuring starts at nothing.
fn chart_points(trace: &[(f32, u32)], r: Rect, x_max: f32, y_max: f32) -> Vec<Point> {
    let at = |(s, kbps): (f32, u32)| {
        let y = r.bottom - r.height() * (kbps as f32 / y_max).min(1.0);
        Point::new(r.left + r.width() * (s / x_max).min(1.0), y)
    };
    std::iter::once((0.0, 0))
        .chain(trace.iter().copied())
        .map(at)
        .collect()
}

/// The foreground's strength in the gridlines, under the line from top to foot, in the line, its head
/// and the head's halo; the widths of the line and of the recommendation's rule, dp.
const GRID: f32 = 0.16;
const FILL: [f32; 2] = [0.30, 0.0];
const LINE: f32 = 0.95;
const HEAD: f32 = 1.0;
const HALO: f32 = 0.5;
const LINE_W: f32 = 2.5;
const RULE_W: f32 = 1.5;

impl Curve {
    /// A smoothed line in `room` over a fading fill, a faint grid at round rates that slides as the scale
    /// eases, and once measured the recommendation as a dashed green rule.
    fn draw(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, room: Rect, k: f64, t: f64) {
        let (view, trace, rec) = (&self.eased, &self.trace, self.rec);
        let kf = k as f32;
        let (x_max, y_max) = (view.x_max as f32, view.y_max as f32);
        let grid = crate::theme::stroke(ui.fg(GRID), kf);
        let (axis_label, axis_ink) = (fonts.at(Type::BADGE, k), ui.ink(Tone::THIRD));
        let rates = axis_label.measure(WIDEST) + (space::CONTROL_GAP * k) as f32;
        let r = Rect::from_ltrb(room.left + rates, room.top, room.right, room.bottom);
        for i in 0..=2u32 {
            let value = view.y_round / 2 * i;
            let y = r.bottom - r.height() * value as f32 / y_max;
            if y < r.top - 1.0 {
                continue;
            }
            canvas.draw_line((room.left, y), (r.right, y), &grid);
            if i > 0 {
                let base = f64::from(y) - 6.0 * k;
                axis_label.draw(canvas, &mbps(value), f64::from(room.left), base, axis_ink);
            }
        }
        let axis = f64::from(r.bottom) + 18.0 * k;
        axis_label.draw(canvas, "0 s", f64::from(r.left), axis, axis_ink);
        let end = format!("{:.0} s", view.x_max.round());
        let end_x = f64::from(r.right) - f64::from(axis_label.measure(&end));
        axis_label.draw(canvas, &end, end_x, axis, axis_ink);
        if trace.is_empty() {
            if self.live {
                crate::theme::spinner(
                    canvas,
                    ui,
                    f64::from(r.center_x()),
                    f64::from(r.center_y()),
                    18.0 * k,
                    t,
                );
            }
            return;
        }
        let pts = chart_points(&view.points(trace), r, x_max, y_max);
        // Through the midpoints, so the line bends where the samples turn and never overshoots.
        let curve = |path: &mut PathBuilder| {
            path.move_to(pts[0]);
            for pair in pts.windows(2).skip(1) {
                let mid = Point::new((pair[0].x + pair[1].x) / 2.0, (pair[0].y + pair[1].y) / 2.0);
                path.quad_to(pair[0], mid);
            }
            path.line_to(*pts.last().expect("the origin at least"));
        };
        let last = *pts.last().expect("the origin at least");
        let mut area = PathBuilder::new();
        curve(&mut area);
        area.line_to((last.x, r.bottom));
        area.line_to((pts[0].x, r.bottom));
        area.close();
        let mut fade = crate::theme::shaded();
        fade.set_shader(gradient::shaders::linear_gradient(
            (Point::new(0.0, r.top), Point::new(0.0, r.bottom)),
            &gradient::Gradient::new(
                gradient::Colors::new_evenly_spaced(&FILL.map(|a| ui.fg(a)), TileMode::Clamp, None),
                gradient::Interpolation::default(),
            ),
            None,
        ));
        canvas.draw_path(&area.detach(), &fade);
        let mut line = PathBuilder::new();
        curve(&mut line);
        let mut ink = crate::theme::stroke(ui.fg(LINE), LINE_W * kf);
        ink.set_stroke_cap(skia_safe::paint::Cap::Round);
        ink.set_stroke_join(skia_safe::paint::Join::Round);
        canvas.draw_path(&line.detach(), &ink);
        match rec {
            Some(rec) => {
                let y = r.bottom - r.height() * (rec as f32 / y_max).min(1.0);
                let mut rule = crate::theme::stroke(ui.online(), RULE_W * kf);
                rule.set_path_effect(skia_safe::PathEffect::dash(&[6.0 * kf, 4.0 * kf], 0.0));
                canvas.draw_line((r.left, y), (r.right, y), &rule);
                let label = pf_l10n::client::speedtest_chart_recommended(mbps(rec));
                let legend = fonts.at(Type::LEGEND, k);
                let lw = f64::from(legend.measure(&label));
                let (x, base) = (f64::from(r.right) - lw, f64::from(y) - 6.0 * k);
                legend.draw(canvas, &label, x, base, ui.online());
            }
            None if self.live => {
                // The newest sample breathes while more are coming.
                let pulse = (t * ambient::PULSE).fract() as f32;
                let halo = ui.fg(HALO * (1.0 - pulse));
                canvas.draw_circle(last, (4.0 + 10.0 * pulse) * kf, &fill(halo));
                canvas.draw_circle(last, 4.0 * kf, &fill(ui.fg(HEAD)));
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No label has a pixel of the line on it: the frame with the line and the one without differ nowhere
    /// in the room of a rate, on a wide card and on a phone.
    #[test]
    fn the_line_crosses_no_label() {
        let fonts = crate::theme::test_fonts(&[]);
        let mut sp = SpeedStatus::new("aa11".into(), "Box".into());
        sp.trace = vec![(0.1, 900_000), (0.5, 700_000), (1.5, 1_000)];
        let mut eased = Eased::default();
        (0..240).for_each(|_| eased.step(&sp, Some(900_000), None, 1.0 / 60.0));
        for wide in [350, 640] {
            let shot = |trace: &[(f32, u32)]| {
                let mut surface = skia_safe::surfaces::raster_n32_premul((wide, 360)).unwrap();
                let curve = Curve {
                    trace: trace.to_vec(),
                    rec: None,
                    live: false,
                    eased: eased.clone(),
                };
                let (ui, room) = (Frame::default(), Rect::from_wh(wide as f32, 330.0));
                let room = room.with_inset((14.0, 14.0));
                curve.draw(surface.canvas(), &ui, &fonts, room, 1.0, 0.0);
                surface
            };
            crate::textprobe::begin();
            let (mut with, mut without) = (shot(&sp.trace), shot(&[]));
            let labels = crate::textprobe::end();
            assert!(labels.iter().any(|l| l.text == "500 Mbit/s"), "{labels:?}");
            let pixels = |s: &mut skia_safe::Surface| {
                let shot = s.image_snapshot();
                let pixmap = shot.peek_pixels().unwrap();
                pixmap.pixels::<u32>().unwrap().to_vec()
            };
            let (with, without) = (pixels(&mut with), pixels(&mut without));
            for l in labels {
                let (x, y) = (l.x0 as i32..l.x1 as i32, l.y0 as i32..l.y1 as i32);
                let at = y.flat_map(|y| x.clone().map(move |x| (y * wide + x) as usize));
                assert!(at.clone().all(|i| with[i] == without[i]), "{}", l.text);
            }
        }
    }

    /// The words over the recommended rate read on a white card, as a pale background has them. They are
    /// drawn large, so that a letter has pixels in its whole ink.
    #[test]
    fn the_recommendation_reads_on_a_pale_card() {
        let white = skia_safe::colors::WHITE;
        let ui = Frame::new(
            crate::theme::Ink::of(crate::palette::palette("paper")),
            false,
            false,
            0.0,
        );
        let mut sp = SpeedStatus::new("aa11".into(), "Box".into());
        sp.trace = vec![(0.1, 1_000), (1.5, 1_000)];
        let mut eased = Eased::default();
        (0..240).for_each(|_| eased.step(&sp, Some(900_000), None, 1.0 / 60.0));
        let curve = Curve {
            trace: sp.trace.clone(),
            rec: Some(900_000),
            live: false,
            eased,
        };
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 720)).unwrap();
        surface.canvas().clear(white);
        let (fonts, room) = (crate::theme::test_fonts(&[]), Rect::from_wh(1280.0, 660.0));
        curve.draw(surface.canvas(), &ui, &fonts, room, 4.0, 0.0);
        let shot = surface.peek_pixels().unwrap();
        let all = (0..720).flat_map(|y| (0..1280).map(move |x| (x, y)));
        let inks = all.map(|at| skia_safe::Color4f::from(shot.get_color(at)));
        let green = inks.filter(|c| c.g > c.r + 0.2 && c.g > c.b + 0.2);
        let ratio = green.map(|c| crate::theme::contrast(c, white));
        let most = ratio.fold(0.0, f64::max);
        assert!(most > 4.5, "{most}");
    }

    /// A new sample glides the head up rather than jumping to it, the scale eases toward its
    /// round step, and once measured the view rests exactly on the samples.
    #[test]
    fn the_speed_chart_eases_onto_each_sample() {
        let mut sp = SpeedStatus::new("aa11".into(), "Box".into());
        sp.trace = vec![(0.25, 100_000)];
        let mut view = Eased::default();
        for _ in 0..60 {
            view.step(&sp, None, None, 1.0 / 60.0);
        }
        sp.trace.push((0.5, 400_000));
        view.step(&sp, None, None, 1.0 / 60.0);
        assert!(
            view.head > 100_000.0 && view.head < 400_000.0,
            "glides: {}",
            view.head
        );
        assert!(view.y_max < 450_000.0, "the scale eases: {}", view.y_max);
        let (done, rec) = (Some(400_000), Some(280_000));
        for _ in 0..240 {
            view.step(&sp, done, rec, 1.0 / 60.0);
        }
        assert!((view.head - 400_000.0).abs() < 1.0);
        assert!((view.figure - 400_000.0).abs() < 1.0);
        assert_eq!(
            view.points(&sp.trace),
            sp.trace,
            "measured, the line is the samples"
        );
    }

    /// Rates read as people say them, and the chart's scale lands on round numbers over the
    /// peak, starting from the origin.
    #[test]
    fn the_speed_chart_scales_to_round_numbers() {
        assert_eq!(mbps(8_500), "8.5 Mbit/s");
        assert_eq!(mbps(876_000), "876 Mbit/s");
        assert_eq!(mbps(1_250_000), "1.2 Gbit/s");
        let trace = [(0.5, 300_000), (1.0, 850_000), (2.4, 870_000)];
        let (x_max, y_max) = chart_scale(&trace, 870_000);
        assert_eq!((x_max, y_max), (3.0, 1_000_000));
        assert_eq!(chart_scale(&[], 0), (2.0, 1_500));
        let r = Rect::from_xywh(0.0, 0.0, 300.0, 100.0);
        let pts = chart_points(&trace, r, x_max, y_max as f32);
        assert_eq!(pts.len(), 4);
        assert_eq!(pts[0], Point::new(0.0, 100.0));
        assert!(
            (pts[2].y - 15.0).abs() < 0.01,
            "850 of 1000 Mbit/s: {}",
            pts[2].y
        );
    }
}
