//! One of the console's backgrounds in small, with its name, to choose it by.

use super::cover::strength;
use crate::icons::{by_name, draw_icon};
use crate::palette::{palette, Palette, VIOLET_FIELD};
use crate::render::{Look, Painted, Painter};
use crate::theme::{corner, fill, shaded, size, Fonts, Frame, Type, HALF_CAP};
use crate::view::prelude::*;
use crate::widgets::framed::ramp;
use skia_safe::{gradient, Canvas, Color4f, Matrix, Point, RRect, Rect, TileMode};

/// The ink on a pale background and on a dark one, whichever the console itself has now.
const ON_PALE: Color4f = Color4f::new(0.086, 0.075, 0.122, 1.0);
const ON_DARK: Color4f = Color4f::new(1.0, 1.0, 1.0, 1.0);
/// The focus plate from its sides.
const OUTSET: f64 = 5.0;
/// The name's place, from the left and the foot.
const NAME: [f64; 2] = [10.0, 8.0];
/// The circle of the chosen one, its place from the corner, and the check in it.
const CHOSEN: f64 = 20.0;
const CHOSEN_IN: f64 = 8.0;
const CHECK_BOX: f64 = 12.0;
/// The two lights of a background: which stop, where the middle is, and how far each reaches, as
/// shares of its size.
const LIGHTS: [(usize, [f32; 2], [f32; 2]); 2] =
    [(3, [0.3, 0.3], [0.7, 0.8]), (4, [0.8, 0.8], [0.6, 0.7])];

/// The background `palette`, [`size::SWATCH_H`] high and as wide as the screen gives it. With `onpick`
/// it is a focus target, unless it is `off`. A finger's first press gives it focus and its second one
/// picks it, as focus alone shows what it does.
#[component]
pub(crate) fn Swatch(
    id: Option<String>,
    /// Its id, as the setting has it.
    palette: &'static str,
    name: String,
    /// What a screen reader says in place of the name.
    says: Option<String>,
    /// The one the console has now.
    #[props(default)]
    chosen: bool,
    /// Without it the swatch fills its place.
    width: Option<f64>,
    /// Focus is on it as the page opens.
    #[props(default)]
    on: bool,
    #[props(default)] off: bool,
    onpick: Option<EventHandler<()>>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let call = |to: Option<EventHandler<()>>| move |_| to.into_iter().for_each(|to| to.call(()));
    rsx! {
        paint {
            id,
            label: says.unwrap_or_else(|| name.clone()),
            width,
            grow: width.is_none(),
            least: 0.0,
            height: size::SWATCH_H,
            opacity: strength(off),
            focusable: onpick.filter(|_| !off).map(|_| corner::BLOCK),
            outset: OUTSET,
            autofocus: on,
            aims: true,
            painter: Painted::new(Small { palette, name, chosen }),
            onfocus: call(onfocus),
            onactivate: call(onpick),
        }
    }
}

#[derive(PartialEq)]
struct Small {
    palette: &'static str,
    name: String,
    chosen: bool,
}

/// The field of `p` in `rect`: two of its colours across the diagonal, and its two lights on them.
fn field(canvas: &Canvas, p: &Palette, rect: Rect, rr: RRect) {
    let stops = p.stops.unwrap_or(&VIOLET_FIELD);
    let of = |i: usize, a: f32| {
        let (r, g, b) = stops[i.min(stops.len() - 1)];
        let [r, g, b] = [r, g, b].map(|v| v as f32);
        Color4f { r, g, b, a }
    };
    let mut paint = shaded();
    let ends = (
        Point::new(rect.left, rect.top),
        Point::new(rect.right, rect.bottom),
    );
    paint.set_shader(ramp(ends, &[of(1, 1.0), of(2, 1.0)], None));
    canvas.draw_rrect(rr, &paint);
    for (stop, at, reach) in LIGHTS {
        paint.set_shader(light(rect, at, reach, of(stop, 1.0)));
        canvas.draw_rrect(rr, &paint);
    }
}

/// A round light of `color` in `rect`, its middle `at` and how far it reaches in shares of that.
pub(crate) fn light(
    rect: Rect,
    at: [f32; 2],
    reach: [f32; 2],
    color: Color4f,
) -> Option<skia_safe::Shader> {
    // Of radius 1, then as wide and as high as it reaches.
    let mut local = Matrix::scale((reach[0] * rect.width(), reach[1] * rect.height()));
    local.post_translate((
        rect.left + at[0] * rect.width(),
        rect.top + at[1] * rect.height(),
    ));
    gradient::shaders::radial_gradient(
        (Point::new(0.0, 0.0), 1.0),
        &gradient::Gradient::new(
            gradient::Colors::new_evenly_spaced(
                &[color, Color4f { a: 0.0, ..color }],
                TileMode::Clamp,
                None,
            ),
            gradient::Interpolation::default(),
        ),
        Some(&local),
    )
}

impl Painter for Small {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let p = palette(self.palette);
        let (ink, under) = if p.light {
            (ON_PALE, ON_DARK)
        } else {
            (ON_DARK, ON_PALE)
        };
        let round = (corner::BLOCK * k) as f32;
        field(canvas, p, rect, RRect::new_rect_xy(rect, round, round));
        let [left, foot] = NAME.map(|v| v * k);
        let style = fonts.at(Type::LEGEND, k);
        let (x, cy) = (
            f64::from(rect.left) + left,
            f64::from(rect.bottom) - foot - style.size() / 2.0,
        );
        let room = f64::from(rect.width()) - 2.0 * left;
        style.draw_clipped(
            canvas,
            &self.name,
            x,
            cy + style.size() * HALF_CAP,
            ink,
            room,
        );
        if self.chosen {
            let r = (CHOSEN / 2.0 * k) as f32;
            let off = (CHOSEN_IN * k) as f32 + r;
            let (cx, cy) = (rect.right - off, rect.top + off);
            canvas.draw_circle((cx, cy), r, &fill(ink));
            if let Some(check) = by_name("check") {
                draw_icon(
                    canvas,
                    check,
                    cx,
                    cy,
                    (CHECK_BOX * k) as f32,
                    k as f32,
                    under,
                );
            }
        }
    }
}
