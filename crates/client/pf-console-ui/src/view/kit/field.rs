//! A text field on a page that is about typing: one large line, over the keys.
//!
//! A screen holds a [`Typing`] while the field is open and gives it to the field and to its
//! [`Keyboard`](super::Keyboard), whose keys stand in a card on such a page. A field in a list is a
//! row of that list instead ([`List`](super::List)).

use super::rows::{broken, fitted, mark};
use super::search::{LENS, LENS_AIR, PAD as FIND_PAD, WORDS};
use super::typing::{Typed, Typing};
use crate::icons::Icon;
use crate::input::Key;
use crate::render::{Look, Painted, Painter};
use crate::theme::{corner, fill, size, surface, Fonts, Frame, Tone, Type};
use crate::view::prelude::*;
use crate::widgets::RowSpec;
use skia_safe::{Canvas, Rect};

/// The field's sides to its text, design units.
const PAD: f64 = 22.0;
/// The caret: its width, its height in a field, in that of a PIN and in one that finds, and its air.
const CARET_W: f64 = 2.0;
const CARET_H: f64 = 30.0;
const PIN_CARET_H: f64 = 40.0;
const FIND_CARET_H: f64 = 17.0;
const CARET_AIR: f64 = 3.0;
/// Between two digits of a PIN.
const DIGIT_GAP: f64 = 22.0;
/// The size of the hint where it has no room at the size of the text. Then it goes on over two lines.
const HINT: Type = Type::BODY;
/// From one of the two to the next, design units.
const HINT_LINE: f64 = 18.0;
/// A line under text that an input method is still composing: under the baseline, and its height.
const COMPOSED: [f64; 2] = [4.0, 1.5];

#[component]
pub(crate) fn Field(
    /// What a screen reader and the platform's keyboard call it.
    label: String,
    /// What it holds. A password is the caller's to mask.
    text: String,
    /// What stands in it while it is empty.
    #[props(default)]
    hint: String,
    /// It holds a PIN: digits apart from each other, in the middle.
    #[props(default)]
    pin: bool,
    /// It is the search field of a row of filters while that is open: as low as a pill, with the
    /// magnifier before its text.
    #[props(default)]
    finds: bool,
    /// Set while it is open: it has the caret, and what a keyboard of the platform types goes to
    /// `ontyped`.
    #[props(default)]
    typing: Option<Typing>,
    ontyped: Option<EventHandler<Typed>>,
    id: Option<String>,
    #[props(default)] autofocus: bool,
    /// It stands on the tray of its keys, which have focus.
    #[props(default)]
    on_tray: bool,
    /// OK, a click or a tap, which opens it.
    onpick: Option<EventHandler<()>>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let input = typing.map(|t| t.input(&RowSpec::field(label.clone(), text.clone(), "")));
    // Without an open field the listeners send nothing, and the event goes on up.
    let typed = ontyped.filter(|_| input.is_some());
    let system = typed.filter(|_| input.as_ref().is_some_and(|i| i.system));
    let tell = |what: fn() -> Typed| move |_: Event<()>| system.iter().for_each(|f| f.call(what()));
    let spoken = if text.is_empty() { &hint } else { &text };
    rsx! {
        paint {
            id,
            fill: true,
            focusable: (!on_tray).then_some(if finds { size::PILL_H / 2.0 } else { corner::CARD }),
            autofocus,
            label: format!("{label}, {spoken}"),
            painter: Painted::new(Line { text, hint, pin, finds, open: input.is_some() }),
            input,
            ontext: move |e: Event<Zeroizing<String>>| {
                typed.iter().for_each(|f| f.call(Typed::Text((*e.data()).clone())));
            },
            onkey: move |e: Event<Key>| {
                if let Some((f, key)) = typed.zip(Typed::of(*e.data())) {
                    f.call(key);
                }
            },
            onsecondary: tell(|| Typed::Done),
            onback: tell(|| Typed::Close),
            onactivate: move |_| onpick.iter().for_each(|f| f.call(())),
            onfocus: move |_| onfocus.iter().for_each(|f| f.call(())),
        }
    }
}

#[derive(PartialEq)]
struct Line {
    text: String,
    hint: String,
    pin: bool,
    finds: bool,
    open: bool,
}

impl Painter for Line {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        let h = match (self.pin, self.finds) {
            (true, _) => size::PIN_FIELD_H,
            (_, true) => size::PILL_H,
            _ => size::FIELD_H,
        };
        (width.unwrap_or(0.0), h as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let round = if self.finds {
            size::PILL_H / 2.0
        } else {
            corner::CARD
        };
        surface::rest(canvas, ui, rect, round, k);
        let cy = f64::from(rect.center_y());
        if self.finds {
            let lens = Icon(pf_client_core::lucide::SEARCH);
            let x = f64::from(rect.left) + FIND_PAD * k;
            mark(canvas, lens, x, cy, LENS, k, ui.ink(Tone::SECOND));
        }
        let caret = match self.pin {
            true => self.digits(canvas, ui, fonts, rect, k),
            false => self.words(canvas, ui, fonts, rect, k),
        };
        if !self.open {
            return;
        }
        let h = match (self.pin, self.finds) {
            (true, _) => PIN_CARET_H,
            (_, true) => FIND_CARET_H,
            _ => CARET_H,
        } * k;
        let bar = Rect::from_xywh(
            caret as f32,
            (cy - h / 2.0) as f32,
            (CARET_W * k) as f32,
            h as f32,
        );
        canvas.draw_rect(bar, &fill(ui.ink(Tone::FULL)));
        let device = canvas.local_to_device_as_3x3();
        let (field, _) = device.map_rect(rect);
        let x = device.map_point((bar.left, rect.top)).x;
        ui.caret.set(Some((field, x - field.left)));
    }
}

impl Line {
    /// The text from the left, its start cut off where it is longer than the field, and where the
    /// caret stands, px.
    fn words(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64) -> f64 {
        let (font, start, pad) = match self.finds {
            true => (WORDS, FIND_PAD + LENS + LENS_AIR, FIND_PAD),
            false => (Type::FIELD, PAD, PAD),
        };
        let font = fonts.at(font, k);
        let (left, cy) = (f64::from(rect.left) + start * k, f64::from(rect.center_y()));
        let right = f64::from(rect.right) - pad * k;
        let composed = if self.open { ui.preedit.as_str() } else { "" };
        if self.text.is_empty() && composed.is_empty() {
            let (room, ink) = (right - left, ui.ink(Tone::THIRD));
            if self.finds || f64::from(font.measure(&self.hint)) <= room {
                fitted(canvas, &font, &self.hint, left, cy, ink, room);
            } else {
                let font = fonts.at(HINT, k);
                let lines = broken(&font, &self.hint, room, 2);
                let mut mid = cy - (lines.len() - 1) as f64 / 2.0 * HINT_LINE * k;
                for line in &lines {
                    fitted(canvas, &font, line, left, mid, ink, room);
                    mid += HINT_LINE * k;
                }
            }
            return if self.finds {
                left
            } else {
                left - CARET_AIR * k
            };
        }
        let whole = format!("{}{composed}", self.text);
        let w = f64::from(font.measure(&whole));
        let x = left.min(right - w);
        canvas.save();
        let room = Rect::from_ltrb(left as f32, rect.top, right as f32, rect.bottom);
        canvas.clip_rect(room, None, true);
        font.mid(canvas, &whole, x, cy, ui.ink(Tone::FULL));
        if !composed.is_empty() {
            let own = f64::from(font.measure(composed));
            let line = Rect::from_xywh(
                (x + w - own) as f32,
                (cy + (font.size() / 2.0) + COMPOSED[0] * k) as f32,
                own as f32,
                (COMPOSED[1] * k) as f32,
            );
            canvas.draw_rect(line, &fill(ui.ink(Tone::SECOND)));
        }
        canvas.restore();
        x + w + CARET_AIR * k
    }

    /// The digits in the middle, and where the caret stands, px.
    fn digits(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64) -> f64 {
        let font = fonts.at(Type::PIN, k);
        let (gap, cy) = (DIGIT_GAP * k, f64::from(rect.center_y()));
        let digits: Vec<String> = self.text.chars().map(String::from).collect();
        let wide = |d: &String| f64::from(font.measure(d)) + gap;
        let caret = if self.open { CARET_W * k } else { -gap };
        let all: f64 = digits.iter().map(wide).sum::<f64>() + caret;
        let mut x = f64::from(rect.center_x()) - all / 2.0;
        for d in &digits {
            font.mid(canvas, d, x, cy, ui.ink(Tone::FULL));
            x += wide(d);
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What stands in an empty field is there to be read: it has a placeholder's ink, and not that of
    /// something that is off.
    #[test]
    fn a_hint_can_be_read() {
        let fonts = crate::theme::test_fonts(&[]);
        let mut surface = skia_safe::surfaces::raster_n32_premul((400, 60)).unwrap();
        let line = Line {
            text: String::new(),
            hint: "Living Room".into(),
            pin: false,
            finds: false,
            open: false,
        };
        let rect = Rect::from_wh(400.0, 60.0);
        line.words(surface.canvas(), &Frame::default(), &fonts, rect, 1.0);
        let pixels = surface.peek_pixels().unwrap();
        let all = (0..60).flat_map(|y| (0..400).map(move |x| (x, y)));
        let most = all.map(|at| pixels.get_color(at).a()).max().unwrap();
        let ink = f32::from(most) / 255.0;
        assert!((ink - Tone::THIRD.share()).abs() < 0.02, "{ink}");
    }
}
