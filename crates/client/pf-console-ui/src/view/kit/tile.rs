//! A tile: one thing a sheet offers, large enough to press without reading a list. It has an icon
//! in a chip, a label, and what it is set to, or why it is off.
//!
//! A screen writes `Tile { icon, label, value, onpick }` in rows [`space::TILE_GAP`] apart. Each
//! takes an even share of its row, and every tile on a sheet has one size: tall, or `flat` where
//! the sheet is narrow. One that is `on` has a filled chip. One that is `ending` ends or removes
//! something and has a red one. One that is `opened` has its choices open beside it.
//!
//! [`space::TILE_GAP`]: crate::theme::space::TILE_GAP

use super::rows::{coming, faded, fitted, mark};
use crate::anim::springs;
use crate::icons::Icon;
use crate::render::{Look, Painted, Painter};
use crate::theme::{corner, fill, size, space, surface, wash, Fonts, Frame, Tone, Type};
use crate::view::prelude::*;
use skia_safe::{Canvas, Color4f, RRect, Rect};

/// A tile's sides to what it holds, design units.
const PAD: f64 = 14.0;
/// The icon in its chip.
const ICON: f64 = 20.0;
/// Two lines of a label, from one middle to the next, and from the label's last to the value's.
const LINE: f64 = 17.5;
/// How small a label gets for a long word, a share of its size.
const LEAST_LABEL: f64 = 0.75;
const VALUE: f64 = 20.0;
/// The lines of a tile, the label's and the value's: a tile of either size has room for no more.
const LINES: usize = 3;

#[component]
pub(crate) fn Tile(
    icon: Icon,
    label: String,
    value: Option<String>,
    #[props(default)] flat: bool,
    #[props(default)] on: bool,
    #[props(default)] ending: bool,
    #[props(default)] opened: bool,
    #[props(default)] off: bool,
    /// What it offers is yet to come: it stands there empty and takes no focus.
    #[props(default)]
    loading: bool,
    id: Option<String>,
    #[props(default)] autofocus: bool,
    enter: Option<Enter>,
    onpick: Option<EventHandler<()>>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let spoken = match &value {
        Some(value) => format!("{label}, {value}"),
        None => label.clone(),
    };
    rsx! {
        paint {
            id,
            grow: true,
            least: 0.0,
            focusable: (!off && !loading).then_some(corner::TILE),
            flush: true,
            autofocus,
            enter,
            crossfades: true,
            label: spoken,
            number: To(f64::from(u8::from(on)), springs::FOCUS.kc()),
            painter: Painted::new(Face { icon, label, value, flat, on, ending, opened, off, loading }),
            onactivate: move |_| onpick.iter().for_each(|f| f.call(())),
            onfocus: move |_| onfocus.iter().for_each(|f| f.call(())),
        }
    }
}

#[derive(PartialEq)]
struct Face {
    icon: Icon,
    label: String,
    value: Option<String>,
    flat: bool,
    on: bool,
    ending: bool,
    opened: bool,
    off: bool,
    loading: bool,
}

impl Painter for Face {
    /// It takes the width its row gives it.
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        let h = if self.flat {
            size::TILE_FLAT_H
        } else {
            size::TILE_H
        };
        (0.0, h as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        coming(canvas, rect, k, look, || {
            let c = (corner::TILE * k) as f32;
            let under = if self.opened {
                wash::OPENED
            } else {
                wash::TILE
            };
            canvas.draw_rrect(RRect::new_rect_xy(rect, c, c), &fill(ui.fg(under)));
            if self.loading {
                return;
            }
            let (left, side) = (f64::from(rect.left) + PAD * k, size::ICON_CHIP * k);
            let right = f64::from(rect.right) - PAD * k;
            let top = match self.flat {
                true => f64::from(rect.center_y()) - side / 2.0,
                false => f64::from(rect.top) + PAD * k,
            };
            let on = look.number.unwrap_or(f64::from(u8::from(self.on)));
            self.chip(canvas, ui, (left, top), on.clamp(0.0, 1.0), k);
            let x = match self.flat {
                true => left + side + space::CONTROL_GAP * k,
                false => left,
            };
            self.words(canvas, ui, fonts, rect, (x, right - x), k);
        });
    }
}

impl Face {
    /// The chip with its corner at `(x, y)`, `on` of the way to filled.
    fn chip(&self, canvas: &Canvas, ui: &Frame, (x, y): (f64, f64), on: f64, k: f64) {
        let side = size::ICON_CHIP * k;
        let chip = Rect::from_xywh(x as f32, y as f32, side as f32, side as f32);
        let c = (corner::ICON_CHIP * k) as f32;
        let round = RRect::new_rect_xy(chip, c, c);
        let red = self.ending && !self.off;
        let danger = surface::danger(ui);
        let (under, ink) = match (red, self.off) {
            (true, _) => (faded(danger, f64::from(wash::DANGER)), danger),
            (_, true) => (ui.fg(wash::CHOSEN), ui.ink(Tone::OFF)),
            _ => (ui.fg(wash::CHOSEN), ui.ink(Tone::TEXT)),
        };
        let at = x + (size::ICON_CHIP - ICON) / 2.0 * k;
        let cy = y + side / 2.0;
        // The filled chip fades in over the empty one, and so does its icon.
        let layers: [(Color4f, Color4f, f64); 2] = [
            (under, ink, 1.0 - on),
            (ui.ink(Tone::FULL), surface::on_ink(ui), on),
        ];
        for (under, ink, share) in layers {
            if share > 0.01 {
                canvas.draw_rrect(round, &fill(faded(under, share)));
                mark(canvas, self.icon, at, cy, ICON, k, faded(ink, share));
            }
        }
    }

    /// The label over the value, at the foot of a tall tile or in the middle of a flat one, from
    /// `x` in `room` px.
    fn words(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        (x, room): (f64, f64),
        k: f64,
    ) {
        let ink = |tone| ui.ink(if self.off { Tone::OFF } else { tone });
        let (label, value) = (fonts.at(Type::STRONG, k), fonts.at(Type::NOTE, k));
        // A word that is wider than the tile makes its label smaller. Else it would break in the middle.
        let words = self.label.split_whitespace();
        let widest = words.map(|w| label.measure(w)).fold(0.0, f32::max);
        let share = match f64::from(widest) <= room {
            true => 1.0,
            // A size is not exactly a share of another's width.
            false => ((room - k) / f64::from(widest)).max(LEAST_LABEL),
        };
        let label = fonts.at(Type::STRONG, k * share);
        let most = LINES - usize::from(self.value.is_some());
        let lines = wrapped(&self.label, most, room as f32, |t| label.measure(t));
        let values = self.value.as_ref().map_or_else(Vec::new, |text| {
            let most = LINES - lines.len();
            wrapped(text, most, room as f32, |t| value.measure(t))
        });
        let under = match values.len() {
            0 => 0.0,
            n => (VALUE + (n - 1) as f64 * LINE) * k,
        };
        // The middle of the last line of the label.
        let last = match self.flat {
            true => {
                let high = (lines.len() - 1) as f64 * LINE * k + under;
                f64::from(rect.center_y()) - high / 2.0 + (lines.len() - 1) as f64 * LINE * k
            }
            false => f64::from(rect.bottom) - (PAD + LINE / 2.0) * k - under,
        };
        for (i, line) in lines.iter().rev().enumerate() {
            let cy = last - i as f64 * LINE * k;
            fitted(canvas, &label, line, x, cy, ink(Tone::FULL), room);
        }
        for (i, line) in values.iter().enumerate() {
            let cy = last + (VALUE + i as f64 * LINE) * k;
            fitted(canvas, &value, line, x, cy, ink(Tone::SECOND), room);
        }
    }
}

/// `text` in the lines it takes, `most` of them: what is left goes on in the last, which is cut.
fn wrapped(text: &str, most: usize, room: f32, measure: impl Fn(&str) -> f32) -> Vec<String> {
    let mut lines = crate::screens::licenses::wrap(text, room, measure);
    if lines.len() > most {
        let rest = lines.split_off(most - 1).join(" ");
        lines.push(rest);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A long word stays whole on a narrow tile, and a short one keeps its size.
    #[test]
    fn a_long_word_makes_its_label_smaller() {
        let fonts = crate::theme::test_fonts(&[]);
        let rect = Rect::from_wh(150.0, 118.0);
        let said = |label: &str| {
            let face = Face {
                icon: crate::icons::PLUS,
                label: label.to_owned(),
                value: None,
                flat: false,
                on: false,
                ending: false,
                opened: false,
                off: false,
                loading: false,
            };
            let canvas = skia_safe::utils::new_null_canvas();
            crate::textprobe::begin();
            let at = (PAD, 122.0);
            face.words(&canvas, &Frame::default(), &fonts, rect, at, 1.0);
            crate::textprobe::end()
        };
        let long = said("Schnellzugriffsmenü");
        let texts: Vec<_> = long.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["Schnellzugriffsmenü"]);
        assert!(long[0].x1 <= 136.0, "{:?}", long[0]);
        let high = |label| said(label).iter().map(|r| r.y1 - r.y0).fold(0.0, f32::max);
        assert!(high("Schnell") > high("Schnellzugriffsmenü"));
    }

    /// A long label takes two lines, and the second keeps every word that is left.
    #[test]
    fn a_label_takes_two_lines_at_most() {
        let lines = |t, room| wrapped(t, 2, room, |t| t.chars().count() as f32);
        assert_eq!(lines("Leave", 10.0), ["Leave"]);
        assert_eq!(lines("Any text here", 8.0), ["Any text", "here"]);
        let long = lines("one two three four five six", 9.0);
        assert_eq!(long.len(), 2);
        assert_eq!(long.join(" "), "one two three four five six");
    }
}
