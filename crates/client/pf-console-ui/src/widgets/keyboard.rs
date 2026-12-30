//! The controller keyboard, the face of a named key, and the text-entry rules every open field
//! shares. Every card of keys has one inset and one key face: the keyboard's keys share a row's
//! width, a named key is as wide as its name.

use crate::icons::{draw_icon, Icon};
use crate::theme::{corner, fill, size, space, stroke, surface, wash, Fonts, Frame, Tone, Type, W};
use skia_safe::{Canvas, Color4f, Paint, PathBuilder, RRect, Rect};

/// The gap between keys, and on the number pad, and the card's padding round them, dp.
const KEY_GAP: f64 = 6.0;
const PAD_GAP: f64 = 8.0;
pub(crate) const TRAY_PAD: f64 = space::LIST_INSET;
/// The least share of its height a key lowers to: a key half as tall still holds its glyph.
/// The gap and the padding never lower: the focus plate's outset fills the gap.
pub(crate) const FIT_FLOOR: f64 = 0.5;
/// The card's width before the screen narrows it, dp, and a tray's least air from each side.
const TRAY_W: f64 = 602.0;
const PAD_W: f64 = 344.0;
pub(crate) const TRAY_SIDE: f64 = 16.0;
/// A digit of the number pad.
const DIGIT: Type = Type {
    size: 20.0,
    weight: W::SemiBold,
};
/// Done's tick, and between it and the word, dp.
const TICK: f64 = 16.0;
const TICK_GAP: f64 = 6.0;
/// How many half keys a row is wide.
const HALVES: f64 = 20.0;

/// The tray of named keys: a key's height, the gap between keys, a letter key's width and the
/// air a longer name takes beside it, dp. Its width before the screen narrows it, dp.
pub(crate) const NAME_KEY_H: f64 = 40.0;
pub(crate) const NAME_GAP: f64 = 6.0;
const NAME_UNIT: f64 = 34.0;
const NAME_AIR: f64 = 16.0;
pub(crate) const NAMES_W: f64 = 640.0;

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

impl Layer {
    /// The width of its card, the height of a key and the gap between two, dp.
    pub(crate) fn lay(self) -> (f64, f64, f64) {
        match self {
            Layer::Letters | Layer::Symbols => (TRAY_W, size::KEY_H, KEY_GAP),
            Layer::Pad => (PAD_W, size::PIN_KEY_H, PAD_GAP),
        }
    }

    /// How wide `key` is in a card of whole width, dp. `None` for one that shares its row evenly.
    /// The words and signs of the last row stand on the half keys of the rows over it.
    pub(crate) fn key_w(self, key: Key) -> Option<f64> {
        let halves = match (self, key) {
            (Layer::Pad, _) | (_, Key::Char(_)) => return None,
            (Layer::Symbols, Key::Space) => 9.0,
            (Layer::Letters, Key::Space) => 6.0,
            (_, Key::Done) => 5.0,
            (_, Key::Layer | Key::Shift | Key::Backspace) => 3.0,
        };
        let half = (TRAY_W - 2.0 * TRAY_PAD + KEY_GAP) / HALVES;
        Some(halves * half - KEY_GAP)
    }

    /// A key's corner, dp.
    pub(crate) fn corner(self) -> f64 {
        match self {
            Layer::Letters | Layer::Symbols => corner::CONTROL,
            Layer::Pad => corner::BLOCK,
        }
    }

    /// Whether `key` is filled with ink: Done, but on the number pad, where a PIN goes on its own.
    pub(crate) fn fills(self, key: Key) -> bool {
        key == Key::Done && self != Layer::Pad
    }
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

impl Key {
    /// What it types or does, for a screen reader, with `shift` armed and `layer` on the keys.
    pub(crate) fn says(self, shift: bool, layer: Layer) -> String {
        use pf_l10n::{common, console as m};
        match self {
            Key::Char(c) if shift => c.to_ascii_uppercase().into(),
            Key::Char(c) => c.into(),
            Key::Shift => m::console_key_shift_a11y().into(),
            Key::Layer if layer == Layer::Letters => m::console_key_symbols_a11y().into(),
            Key::Layer => m::console_key_letters_a11y().into(),
            Key::Space => m::console_key_space_a11y().into(),
            Key::Backspace => common::common_delete().into(),
            Key::Done => common::common_done().into(),
        }
    }
}

/// One key's face and legend in `r`. Focus is the plate behind it. Armed, Shift's face is
/// lit and the letters show the capital they would type. The layer key names the other layer.
/// Done is filled with ink ([`Layer::fills`]).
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
    let (face, ink) = match key {
        _ if layer.fills(key) => (ui.ink(Tone::FULL), surface::on_ink(ui)),
        Key::Shift if shift => (ui.fg(wash::SWITCH_OFF), ui.ink(Tone::FULL)),
        _ => (ui.fg(wash::KEY), ui.ink(Tone::FULL)),
    };
    key_face(canvas, r, corner, face);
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
            let style = if layer == Layer::Pad {
                DIGIT
            } else {
                Type::KEY
            };
            fonts.at(style, k).mid_centered(canvas, &s, cx, cy, ink);
        }
        Key::Shift => draw_shift_icon(canvas, cx, cy, k, ink),
        Key::Space => draw_space_icon(canvas, cx, cy, k, ink),
        Key::Backspace => draw_backspace_icon(canvas, cx, cy, k, ink),
        Key::Done => {
            let label = pf_l10n::common::common_done();
            let tw = f64::from(word.measure(label));
            let (tick, gap) = (TICK * k, TICK_GAP * k);
            // On a narrow screen a long word has the key to itself.
            if tick + tw + 3.0 * gap > f64::from(r.width()) {
                return word.mid_centered(canvas, label, cx, cy, ink);
            }
            let x = cx - (tick + gap + tw) / 2.0;
            let mid = ((x + tick / 2.0) as f32, cy as f32);
            let check = Icon(pf_client_core::lucide::CHECK);
            draw_icon(canvas, check, mid.0, mid.1, tick as f32, k as f32, ink);
            word.mid(canvas, label, x + tick + gap, cy, ink);
        }
    }
}

/// A key's face in `r` with its `corner`, px: the keyboard's and the key tray's.
fn key_face(canvas: &Canvas, r: Rect, corner: f32, color: Color4f) {
    canvas.draw_rrect(RRect::new_rect_xy(r, corner, corner), &fill(color));
}

fn stroke_paint(ink: skia_safe::Color4f, width: f32) -> Paint {
    let mut p = stroke(ink, width);
    p.set_stroke_cap(skia_safe::PaintCap::Round);
    p.set_stroke_join(skia_safe::PaintJoin::Round);
    p
}

fn draw_shift_icon(canvas: &Canvas, cx: f64, cy: f64, k: f64, ink: skia_safe::Color4f) {
    // Shift: the outline of an arrow up, from the left end of its head round.
    const ARROW: [(f64, f64); 7] = [
        (-7.0, 0.5),
        (0.0, -7.0),
        (7.0, 0.5),
        (3.0, 0.5),
        (3.0, 7.0),
        (-3.0, 7.0),
        (-3.0, 0.5),
    ];
    let at = |(x, y): (f64, f64)| ((cx + x * k) as f32, (cy + y * k) as f32);
    let mut path = PathBuilder::new();
    path.move_to(at(ARROW[0]));
    for p in &ARROW[1..] {
        path.line_to(at(*p));
    }
    path.close();
    canvas.draw_path(&path.detach(), &stroke_paint(ink, (1.6 * k) as f32));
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

/// How wide the key named `legend` is, dp.
pub(crate) fn name_w(fonts: &Fonts, legend: &str, k: f64) -> f64 {
    (f64::from(fonts.at(Type::NOTE, k).measure(legend)) / k + NAME_AIR).max(NAME_UNIT)
}

/// The key named `legend` in `r`, filled with ink where it is `chosen`. The name has `wide` px, `r`'s
/// width before its sides went to whole pixels. Where that is less than [`name_w`] it is as much
/// smaller.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_name(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    legend: &str,
    chosen: bool,
    r: Rect,
    wide: f64,
    k: f64,
) {
    let (face, ink) = match chosen {
        true => (ui.ink(Tone::FULL), surface::on_ink(ui)),
        false => (ui.fg(wash::KEY), ui.ink(Tone::FULL)),
    };
    key_face(canvas, r, (corner::CONTROL * k) as f32, face);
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
