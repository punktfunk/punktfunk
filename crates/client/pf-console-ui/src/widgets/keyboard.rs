//! The controller keyboard, the face of a named key, and the text-entry rules every open field
//! shares. A tray rises from the screen's foot. Every tray has one plate and one key face: the
//! keyboard's keys share a row's width, a named key is as wide as its name.

use crate::theme::{corner, fill, stroke, Fonts, Frame, PanelStroke, Tone, Type, W};
use crate::theme::{ACCENT, TRAY_FILL};
use skia_safe::{Canvas, Color4f, Paint, PathBuilder, RRect, Rect};

/// A key's height, the gap between keys and the tray's padding round them, dp.
pub(crate) const KEY_H: f64 = 42.0;
pub(crate) const KEY_GAP: f64 = 7.0;
pub(crate) const TRAY_PAD: f64 = 14.0;
/// The least share of its height a key lowers to: a key half as tall still holds its glyph.
/// The gap and the padding never lower: the focus plate's outset fills the gap.
pub(crate) const FIT_FLOOR: f64 = 0.5;
/// The tray's width before the screen narrows it, dp, and its least air from each side.
pub(crate) const TRAY_W: f64 = 560.0;
pub(crate) const PAD_W: f64 = 344.0;
pub(crate) const TRAY_SIDE: f64 = 16.0;
/// A key face's strength, and Shift's while it is armed.
const FACE: f32 = 0.08;
const FACE_ARMED: f32 = 0.3;
/// A letter, digit or symbol on a key.
const GLYPH: Type = Type {
    size: 18.0,
    weight: W::Medium,
};

/// The tray of named keys: a key's height, the gap between keys, a letter key's width and the
/// air a longer name takes beside it, dp. Its width before the screen narrows it, dp.
pub(crate) const NAME_KEY_H: f64 = 38.0;
pub(crate) const NAME_GAP: f64 = 6.0;
const NAME_UNIT: f64 = 34.0;
const NAME_AIR: f64 = 16.0;
pub(crate) const NAMES_W: f64 = 640.0;
/// A chosen key's face and edge, and how far a press lightens the focused face toward white.
const CHOSEN: f32 = 0.35;
const CHOSEN_EDGE: f32 = 0.9;
const FLASH: f32 = 0.5;

/// What a field accepts (backspace always works).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Charset {
    Free,
    /// Hostnames: everything but whitespace.
    Hostname,
    Digits,
}

pub fn permits(charset: Charset, ch: char) -> bool {
    match charset {
        Charset::Free => true,
        Charset::Hostname => !ch.is_whitespace(),
        Charset::Digits => ch.is_ascii_digit(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Key {
    Char(char),
    /// Arms the next letter as a capital.
    Shift,
    /// Swaps the letters for the symbols, and back.
    Layer,
    Space,
    Backspace,
    Done,
}

/// Which keys the tray shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Layer {
    #[default]
    Letters,
    Symbols,
    /// A PIN's number pad: digits, delete and Done, nothing else.
    Pad,
}

/// The layer's keys, row by row. Letters and symbols lead with the digits and put the layer key
/// first in the bottom row, so a swap leaves the plate on it; together with Shift they type every
/// printable ASCII character, and the letters' last column is hostname punctuation. The pad is a
/// phone's: three rows of three digits, then delete, 0 and Done.
pub(crate) fn key_rows(layer: Layer) -> &'static [Vec<Key>] {
    use std::sync::OnceLock;
    static LETTERS: OnceLock<Vec<Vec<Key>>> = OnceLock::new();
    static SYMBOLS: OnceLock<Vec<Vec<Key>>> = OnceLock::new();
    static PAD: OnceLock<Vec<Vec<Key>>> = OnceLock::new();
    let chars = |s: &str| s.chars().map(Key::Char).collect::<Vec<_>>();
    match layer {
        Layer::Pad => PAD.get_or_init(|| {
            vec![
                chars("123"),
                chars("456"),
                chars("789"),
                vec![Key::Backspace, Key::Char('0'), Key::Done],
            ]
        }),
        Layer::Letters => LETTERS.get_or_init(|| {
            vec![
                chars("1234567890"),
                chars("qwertyuiop"),
                chars("asdfghjkl-"),
                chars("zxcvbnm._:"),
                vec![
                    Key::Layer,
                    Key::Shift,
                    Key::Space,
                    Key::Backspace,
                    Key::Done,
                ],
            ]
        }),
        Layer::Symbols => SYMBOLS.get_or_init(|| {
            vec![
                chars("1234567890"),
                chars("!@#$%^&*()"),
                chars("`~-_=+[]{}\\"),
                chars("|;:'\",.<>/?"),
                vec![Key::Layer, Key::Space, Key::Backspace, Key::Done],
            ]
        }),
    }
}

/// The key that a step up or down goes to from key `col` of a row of `from` keys to one of `to`:
/// as far along as that one, so Done goes up to the last letter, and to no key in the middle.
pub(crate) fn across(col: usize, from: usize, to: usize) -> usize {
    (col as f64 * (to - 1) as f64 / (from - 1).max(1) as f64).round() as usize
}

/// What input to an open text field asks of the screen that owns it. Typing and deleting
/// already landed in the field's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    /// Nothing more to do: a key typed, deleted, moved over or refused.
    Stay,
    /// Put the field away: Back, Return or Escape, or a press outside the tray.
    Close,
    /// The keyboard's Done key or Y; where the device's own keyboard types, OK. A field
    /// whose Done means something (search, save) does it; the rest close.
    Done,
}

/// `ch` appended to `text` when `admits(text, ch)`; whether it was.
fn type_into(text: &mut String, ch: char, admits: impl Fn(&str, char) -> bool) -> bool {
    let ok = admits(text, ch);
    if ok {
        text.push(ch);
    }
    ok
}

/// SDL text (a hardware keyboard, or Steam's under gamescope) into an open field, one
/// character at a time through `admits`. A full-width form the field refuses (`１` in a
/// PIN) is typed as its ASCII twin: a CJK input method writes those by default.
pub(crate) fn type_text(text: &mut String, typed: &str, admits: impl Fn(&str, char) -> bool) {
    for ch in typed.chars() {
        let ch = match ch {
            '\u{FF01}'..='\u{FF5E}' if !admits(text, ch) => {
                char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch)
            }
            _ => ch,
        };
        type_into(text, ch, &admits);
    }
}

/// One key's face and legend in `r`. Focus is the plate behind it. Armed, Shift's face is
/// lit and the letters show the capital they would type. The layer key names the other layer.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_key(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    key: Key,
    (shift, layer): (bool, Layer),
    r: Rect,
    corner: f32,
    k: f64,
) {
    let face = if shift && key == Key::Shift {
        FACE_ARMED
    } else {
        FACE
    };
    key_face(canvas, r, corner, ui.fg(face));
    let ink = ui.ink(Tone::FULL);
    let (cx, cy) = (f64::from(r.center_x()), f64::from(r.center_y()));
    let word = fonts.at(Type::CONTROL, k);
    match key {
        Key::Layer => {
            let label = match layer {
                Layer::Letters => "#+=",
                Layer::Symbols | Layer::Pad => "ABC",
            };
            word.mid_centered(canvas, label, cx, cy, ink);
        }
        Key::Char(ch) => {
            let s = if shift { ch.to_ascii_uppercase() } else { ch }.to_string();
            fonts.at(GLYPH, k).mid_centered(canvas, &s, cx, cy, ink);
        }
        Key::Shift => draw_shift_icon(canvas, cx, cy, k, ink),
        Key::Space => draw_space_icon(canvas, cx, cy, k, ink),
        Key::Backspace => draw_backspace_icon(canvas, cx, cy, k, ink),
        Key::Done => {
            let label = pf_l10n::common::common_done();
            let tw = f64::from(word.measure(label));
            let check_w = 14.0 * k;
            let total = check_w + 6.0 * k + tw;
            draw_check(canvas, cx - total / 2.0 + check_w / 2.0, cy, k, ink);
            word.mid(canvas, label, cx - total / 2.0 + check_w + 6.0 * k, cy, ink);
        }
    }
}

/// A tray's plate at `rect`, px, with a card's corner: the keyboard's and the key tray's.
pub(crate) fn plate(canvas: &Canvas, ui: &Frame, rect: Rect, k: f64) {
    // The plate covers the screen's text under it.
    #[cfg(test)]
    crate::textprobe::layer();
    let (fill, edge) = (Some(TRAY_FILL), PanelStroke::FLOAT);
    crate::theme::panel(canvas, ui, rect, corner::CARD as f32, fill, edge, k as f32);
}

/// A key's face in `r` with its `corner`, px: the keyboard's and the key tray's.
fn key_face(canvas: &Canvas, r: Rect, corner: f32, color: Color4f) -> RRect {
    let rr = RRect::new_rect_xy(r, corner, corner);
    canvas.draw_rrect(rr, &fill(color));
    rr
}

fn stroke_paint(ink: skia_safe::Color4f, width: f32) -> Paint {
    let mut p = stroke(ink, width);
    p.set_stroke_cap(skia_safe::PaintCap::Round);
    p.set_stroke_join(skia_safe::PaintJoin::Round);
    p
}

fn draw_shift_icon(canvas: &Canvas, cx: f64, cy: f64, k: f64, ink: skia_safe::Color4f) {
    // Shift: an up arrow, head over stem.
    let (w, h) = (14.0 * k, 16.0 * k);
    let p = stroke_paint(ink, (1.6 * k) as f32);
    let (l, r, t, b) = (cx - w / 2.0, cx + w / 2.0, cy - h / 2.0, cy + h / 2.0);
    let mut path = PathBuilder::new();
    path.move_to((l as f32, cy as f32));
    path.line_to((cx as f32, t as f32));
    path.line_to((r as f32, cy as f32));
    path.move_to((cx as f32, t as f32));
    path.line_to((cx as f32, b as f32));
    canvas.draw_path(&path.detach(), &p);
}

fn draw_space_icon(canvas: &Canvas, cx: f64, cy: f64, k: f64, ink: skia_safe::Color4f) {
    // Space: underline bracket.
    let (w, h) = (16.0 * k, 5.0 * k);
    let p = stroke_paint(ink, (1.6 * k) as f32);
    let mut path = PathBuilder::new();
    path.move_to(((cx - w / 2.0) as f32, (cy - h / 2.0) as f32));
    path.line_to(((cx - w / 2.0) as f32, (cy + h / 2.0) as f32));
    path.line_to(((cx + w / 2.0) as f32, (cy + h / 2.0) as f32));
    path.line_to(((cx + w / 2.0) as f32, (cy - h / 2.0) as f32));
    canvas.draw_path(&path.detach(), &p);
}

fn draw_backspace_icon(canvas: &Canvas, cx: f64, cy: f64, k: f64, ink: skia_safe::Color4f) {
    // Backspace: left-pointing cap with an × inside.
    let (w, h) = (18.0 * k, 12.0 * k);
    let nose = 6.0 * k;
    let p = stroke_paint(ink, (1.6 * k) as f32);
    let (l, r, t, b) = (cx - w / 2.0, cx + w / 2.0, cy - h / 2.0, cy + h / 2.0);
    let mut path = PathBuilder::new();
    path.move_to(((l + nose) as f32, t as f32));
    path.line_to((r as f32, t as f32));
    path.line_to((r as f32, b as f32));
    path.line_to(((l + nose) as f32, b as f32));
    path.line_to((l as f32, cy as f32));
    path.close();
    canvas.draw_path(&path.detach(), &p);
    let (xc, xr) = (cx + nose / 2.0, 2.6 * k);
    canvas.draw_line(
        ((xc - xr) as f32, (cy - xr) as f32),
        ((xc + xr) as f32, (cy + xr) as f32),
        &p,
    );
    canvas.draw_line(
        ((xc - xr) as f32, (cy + xr) as f32),
        ((xc + xr) as f32, (cy - xr) as f32),
        &p,
    );
}

fn draw_check(canvas: &Canvas, cx: f64, cy: f64, k: f64, ink: skia_safe::Color4f) {
    let p = stroke_paint(ink, (1.8 * k) as f32);
    let r = 5.0 * k;
    let mut path = PathBuilder::new();
    path.move_to(((cx - r) as f32, cy as f32));
    path.line_to(((cx - r * 0.25) as f32, (cy + r * 0.7) as f32));
    path.line_to(((cx + r) as f32, (cy - r * 0.7) as f32));
    canvas.draw_path(&path.detach(), &p);
}

/// How wide the key named `legend` is, dp.
pub(crate) fn name_w(fonts: &Fonts, legend: &str, k: f64) -> f64 {
    (f64::from(fonts.at(Type::NOTE, k).measure(legend)) / k + NAME_AIR).max(NAME_UNIT)
}

/// The key named `legend` in `r`: `pressed` is how much is left of a press on it, for the one with
/// focus. The name has `wide` px, `r`'s width before its sides went to whole pixels. Where that is
/// less than [`name_w`] it is as much smaller.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_name(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    legend: &str,
    pressed: Option<f64>,
    chosen: bool,
    r: Rect,
    wide: f64,
    k: f64,
) {
    let face = match pressed {
        Some(f) => {
            let (b, by) = (ui.accent(ACCENT), FLASH * f as f32);
            Color4f {
                r: b.r + (1.0 - b.r) * by,
                g: b.g + (1.0 - b.g) * by,
                ..b
            }
        }
        None if chosen => ui.accent(CHOSEN),
        None => ui.fg(FACE),
    };
    let rr = key_face(canvas, r, (corner::KEY * k) as f32, face);
    if chosen && pressed.is_none() {
        canvas.draw_rrect(rr, &stroke(ui.accent(CHOSEN_EDGE), k as f32));
    }
    // Accent fill: legend ink is `on_accent`, not field `fg`.
    let ink = match pressed {
        Some(_) => ui.on_accent(),
        None => ui.ink(Tone::FULL),
    };
    let fit = (wide / (name_w(fonts, legend, k) * k)).min(1.0);
    let (cx, cy) = (f64::from(r.center_x()), f64::from(r.center_y()));
    let name = fonts.at(Type::NOTE, k * fit);
    name.mid_centered(canvas, legend, cx, cy, ink);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pad holds each digit once, Delete and Done, and no key that does nothing.
    #[test]
    fn the_pad_has_the_keys_of_a_pin() {
        let rows = key_rows(Layer::Pad);
        let keys: Vec<Key> = rows.iter().flatten().copied().collect();
        let digit = |k: &Key| match k {
            Key::Char(c) => Some(*c),
            _ => None,
        };
        assert_eq!(
            keys.iter().filter_map(digit).collect::<String>(),
            "1234567890"
        );
        assert!(keys.contains(&Key::Backspace) && keys.contains(&Key::Done));
        assert_eq!(keys.len(), 12, "nothing else");
        assert!(rows.iter().all(|r| r.len() == 3), "a 3×4 grid");
    }

    #[test]
    fn charsets() {
        assert!(permits(Charset::Digits, '7'));
        assert!(!permits(Charset::Digits, 'a'));
        assert!(permits(Charset::Hostname, '-'));
        assert!(!permits(Charset::Hostname, ' '));
        assert!(permits(Charset::Free, ' '));
    }

    #[test]
    fn full_width_digits_reach_a_digit_field_as_ascii() {
        let mut pin = String::new();
        type_text(&mut pin, "１２a３", |_, c| permits(Charset::Digits, c));
        assert_eq!(pin, "123");
        // A field that takes the full-width form keeps it as typed.
        let mut name = String::new();
        type_text(&mut name, "ＰＣ１", |_, c| permits(Charset::Free, c));
        assert_eq!(name, "ＰＣ１");
    }
}
