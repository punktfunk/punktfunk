//! The controller keyboard, the face of a named key, and the text-entry rules every open field
//! shares. Every card of keys has one inset and one key face: the keyboard's keys share a row's
//! width, a named key is as wide as its name.

use crate::icons::{draw_icon, Icon};
use crate::theme::{corner, fill, size, space, stroke, surface, wash};
use crate::theme::{Fonts, Frame, Tone, Type, HALF_CAP, W};
use pf_client_core::overlay_actions::{key_vk, SlotId, KEY_GRID};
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
/// The sign on a key that has an icon for a word, and the least air beside a word, dp.
const SIGN: f64 = 18.0;
const WORD_AIR: f64 = 3.0;
/// How many half keys a row is wide, and how wide one of them is with its share of the gap, dp.
const HALVES: f64 = 20.0;
const HALF: f64 = (TRAY_W - 2.0 * TRAY_PAD + KEY_GAP) / HALVES;
/// How wide a button of the keyboard row is at least, as a letter key, and at most, as three, dp.
const BUTTON_LEAST: f64 = 2.0 * HALF - KEY_GAP;
const BUTTON_MOST: f64 = 6.0 * HALF - KEY_GAP;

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
    Shift,
    /// Goes to the layer it names.
    Layer(Layer),
    /// Goes to the accented letters, and from there back to the plain ones.
    Accents,
    Space,
    Backspace,
    Done,
    // The keys of a PC, for the host of a stream.
    Ctrl,
    Alt,
    Win,
    Enter,
    /// A key that `punktfunk_core::input::key_vk` knows by this name.
    Named(&'static str),
    /// Has the keyboard stand at the other edge of the screen.
    Flip,
}

/// The keys that `punktfunk_core::input::key_vk` knows besides the modifiers and those of [`KEY_GRID`].
const HIGH_KEYS: [&str; 12] = [
    "f13", "f14", "f15", "f16", "f17", "f18", "f19", "f20", "f21", "f22", "f23", "f24",
];

/// A button of the keyboard row, the line that a person fills with keys and quick actions.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RowButton {
    pub(crate) does: Does,
    /// What it is called. It is on the button where that has no `sign`.
    pub(crate) name: String,
    pub(crate) sign: Option<Icon>,
    /// It can't run now: a press says why.
    pub(crate) off: bool,
    /// It waits for a second press.
    pub(crate) armed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Does {
    Key(Key),
    Action(SlotId),
}

/// What Shift does to the next letter.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Shift {
    #[default]
    Off,
    /// The next letter alone is a capital.
    Armed,
    /// Caps lock: every letter is one.
    Locked,
}

/// Which keys the tray shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Layer {
    #[default]
    Letters,
    Symbols,
    /// The Latin letters that other languages add, and the signs that go with them.
    Accents,
    /// The keys of a PC that type nothing. Over a stream alone.
    Keys,
    /// A PIN's number pad: digits, delete and Done, nothing else.
    Pad,
}

impl Layer {
    /// The width of its card, the height of a key and the gap between two, dp.
    pub(crate) fn lay(self) -> (f64, f64, f64) {
        match self {
            Layer::Pad => (PAD_W, size::PIN_KEY_H, PAD_GAP),
            _ => (TRAY_W, size::KEY_H, KEY_GAP),
        }
    }

    /// How many half keys `key` is wide. `None` for one that shares its row evenly. The words and signs
    /// of the last row stand on the half keys of the rows over it. `pc`: it has the keys of a PC.
    fn halves(self, key: Key, pc: bool) -> Option<f64> {
        match key {
            _ if self == Layer::Pad => None,
            Key::Char(_) | Key::Named(_) | Key::Flip => None,
            Key::Space if self == Layer::Symbols && !pc => Some(7.0),
            Key::Space | Key::Done => Some(4.0),
            _ => Some(if pc { 2.0 } else { 3.0 }),
        }
    }

    /// How wide `key` is in a card of whole width, dp. `None` for one that shares its row evenly.
    pub(crate) fn key_w(self, key: Key, pc: bool) -> Option<f64> {
        Some(self.halves(key, pc)? * HALF - KEY_GAP)
    }

    /// The key of the row `to` that stands under or over the middle of key `col` of the row `from`.
    pub(crate) fn across(self, pc: bool, from: &[Key], col: usize, to: &[Key]) -> usize {
        let wide = |row: &[Key], key: Key| {
            let even = HALVES / row.len() as f64;
            self.halves(key, pc).unwrap_or(even)
        };
        let before: f64 = from[..col].iter().map(|key| wide(from, *key)).sum();
        let middle = before + wide(from, from[col]) / 2.0;
        let mut edge = 0.0;
        let over = to.iter().position(|key| {
            edge += wide(to, *key);
            middle < edge
        });
        over.unwrap_or(to.len() - 1)
    }

    /// A key's corner, dp.
    pub(crate) fn corner(self) -> f64 {
        match self {
            Layer::Pad => corner::BLOCK,
            _ => corner::CONTROL,
        }
    }

    /// Whether `key` is filled with ink: Done, but on the number pad, where a PIN goes on its own.
    pub(crate) fn fills(self, key: Key) -> bool {
        key == Key::Done && self != Layer::Pad
    }

    /// What is on the key that goes to it.
    fn legend(self) -> &'static str {
        match self {
            Layer::Letters | Layer::Pad => "ABC",
            Layer::Symbols => "#+=",
            Layer::Accents => "àéü",
            Layer::Keys => "Fn",
        }
    }
}

/// The layer's keys, row by row. `pc`: for the host of a stream, with the keys of a PC.
///
/// Every layer but the pad has five rows, so the tray stands still as they swap, and leads with the
/// digits. The key to the next layer and the one to the accents are first in every bottom row, so a
/// swap leaves the plate on them. Letters, symbols and Shift type every printable ASCII character, and
/// the letters' last column is hostname punctuation. The pad is a phone's: three rows of three digits,
/// then delete, 0 and Done.
pub(crate) fn key_rows(layer: Layer, pc: bool) -> &'static [Vec<Key>] {
    use std::sync::OnceLock;
    static ROWS: [OnceLock<Vec<Vec<Key>>>; 10] = [const { OnceLock::new() }; 10];
    ROWS[2 * layer as usize + usize::from(pc)].get_or_init(|| {
        let chars = |s: &str| s.chars().map(Key::Char).collect::<Vec<_>>();
        let named = |names: &[&'static str]| {
            let keys = names.iter().copied().map(Key::Named);
            keys.collect::<Vec<_>>()
        };
        let [a, b, c] = match layer {
            Layer::Letters => ["qwertyuiop", "asdfghjkl-", "zxcvbnm._:"].map(chars),
            Layer::Symbols => ["!@#$%^&*()", "`~-_=+[]{}\\", "|;:'\",.<>/?"].map(chars),
            Layer::Accents => ["àáâãäåæçèéê", "ëìíîïñòóôõö", "øœßùúûü¿¡€£"].map(chars),
            Layer::Keys => [
                named(&[
                    "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12",
                ]),
                [
                    named(&[
                        "escape", "tab", "insert", "delete", "home", "end", "pageup", "pagedown",
                    ]),
                    vec![Key::Flip],
                ]
                .concat(),
                named(&["left", "up", "down", "right"]),
            ],
            Layer::Pad => {
                let foot = vec![Key::Backspace, Key::Char('0'), Key::Done];
                return vec![chars("123"), chars("456"), chars("789"), foot];
            }
        };
        vec![chars("1234567890"), a, b, c, foot(layer, pc)]
    })
}

/// The last row of every layer but the pad.
fn foot(layer: Layer, pc: bool) -> Vec<Key> {
    let next = Key::Layer(match layer {
        Layer::Letters | Layer::Accents => Layer::Symbols,
        Layer::Symbols if pc => Layer::Keys,
        _ => Layer::Letters,
    });
    let mut keys = vec![next, Key::Accents];
    keys.extend_from_slice(match layer {
        _ if pc => &[
            Key::Shift,
            Key::Ctrl,
            Key::Alt,
            Key::Win,
            Key::Space,
            Key::Backspace,
            Key::Enter,
        ],
        // Shift changes none of them.
        Layer::Symbols => &[Key::Space, Key::Backspace, Key::Done],
        _ => &[Key::Shift, Key::Space, Key::Backspace, Key::Done],
    });
    keys
}

/// `c` as Shift types it: itself where its capital is no single character, as that of `ß`.
pub fn capital(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(one), None) => one,
        _ => c,
    }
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
    /// The key that `punktfunk_core::input::key_vk` knows by `name`, which may be an alias.
    pub(crate) fn of(name: &str) -> Option<Key> {
        let vk = key_vk(name)?;
        let is = |name: &str| key_vk(name) == Some(vk);
        let modifiers = [
            ("ctrl", Key::Ctrl),
            ("alt", Key::Alt),
            ("shift", Key::Shift),
            ("win", Key::Win),
        ];
        if let Some((_, key)) = modifiers.into_iter().find(|(name, _)| is(name)) {
            return Some(key);
        }
        let names = KEY_GRID.into_iter().flatten().chain(&HIGH_KEYS);
        names.copied().find(|name| is(name)).map(Key::Named)
    }

    /// What it types or does, for a screen reader, with Shift as `shift` has it.
    pub(crate) fn says(self, shift: Shift) -> String {
        use pf_client_core::overlay_actions::key_legend;
        use pf_l10n::{common, console as m};
        match self {
            Key::Char(c) if shift != Shift::Off => capital(c).into(),
            Key::Char(c) => c.into(),
            Key::Shift if shift == Shift::Locked => m::console_key_caps_lock_a11y().into(),
            Key::Shift => m::console_key_shift_a11y().into(),
            Key::Layer(Layer::Symbols) => m::console_key_symbols_a11y().into(),
            Key::Layer(Layer::Keys) => m::console_key_function_a11y().into(),
            Key::Layer(Layer::Accents) | Key::Accents => m::console_key_accents_a11y().into(),
            Key::Layer(Layer::Letters | Layer::Pad) => m::console_key_letters_a11y().into(),
            Key::Space => m::console_key_space_a11y().into(),
            Key::Backspace => common::common_delete().into(),
            Key::Done => common::common_done().into(),
            Key::Ctrl => key_legend("ctrl"),
            Key::Alt => key_legend("alt"),
            Key::Win => key_legend("win"),
            Key::Enter => key_legend("enter"),
            Key::Named(name) => key_legend(name),
            Key::Flip => m::console_key_flip_a11y().into(),
        }
    }
}

/// One key's face and legend in `r`. Focus is the plate behind it. The face of a key that is on is
/// `lit`, and with Shift on the letters show the capitals they type. Done is filled with ink
/// ([`Layer::fills`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_key(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    key: Key,
    (shift, layer, lit): (Shift, Layer, bool),
    r: Rect,
    corner: f32,
    k: f64,
) {
    let (face, ink) = match key {
        _ if layer.fills(key) => (ui.ink(Tone::FULL), surface::on_ink(ui)),
        _ if lit => (ui.fg(wash::SWITCH_OFF), ui.ink(Tone::FULL)),
        _ => (ui.fg(wash::KEY), ui.ink(Tone::FULL)),
    };
    key_face(canvas, r, corner, face);
    let (cx, cy) = (f64::from(r.center_x()), f64::from(r.center_y()));
    let word = fonts.at(Type::CONTROL, k);
    // On a narrow screen a word is as much smaller as its key is.
    let fitted = |label: &str| {
        let room = f64::from(r.width()) - 2.0 * WORD_AIR * k;
        let fit = (room / f64::from(word.measure(label))).min(1.0);
        let word = fonts.at(Type::CONTROL, k * fit);
        word.mid_centered(canvas, label, cx, cy, ink);
    };
    match key {
        Key::Layer(to) => fitted(to.legend()),
        Key::Accents => fitted(Layer::Accents.legend()),
        Key::Ctrl | Key::Alt | Key::Win | Key::Named(_) => fitted(&key.says(shift)),
        Key::Char(_) => {
            let style = if layer == Layer::Pad {
                DIGIT
            } else {
                Type::KEY
            };
            (fonts.at(style, k)).mid_centered(canvas, &key.says(shift), cx, cy, ink);
        }
        Key::Shift => draw_shift_icon(canvas, cx, cy, k, ink, shift == Shift::Locked),
        Key::Space => draw_space_icon(canvas, cx, cy, k, ink),
        Key::Backspace => draw_backspace_icon(canvas, cx, cy, k, ink),
        Key::Enter | Key::Flip => {
            let sign = Icon(match key {
                Key::Enter => pf_client_core::lucide::CORNER_DOWN_LEFT,
                _ => pf_client_core::lucide::ARROW_UP_DOWN,
            });
            let (at, side) = ((cx as f32, cy as f32), (SIGN * k) as f32);
            draw_icon(canvas, sign, at.0, at.1, side, k as f32, ink);
        }
        Key::Done => {
            let label = pf_l10n::common::common_done();
            let tw = f64::from(word.measure(label));
            let (tick, gap) = (TICK * k, TICK_GAP * k);
            // On a narrow screen a long word has the key to itself.
            if tick + tw + 3.0 * gap > f64::from(r.width()) {
                return fitted(label);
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

/// How wide `button` is, dp: what its name needs, from a letter key's width up to that of three.
pub(crate) fn row_button_w(fonts: &Fonts, button: &RowButton, k: f64) -> f64 {
    let name = match button.sign {
        Some(_) => 0.0,
        None => f64::from(fonts.at(Type::CONTROL, k).measure(&button.name)) / k,
    };
    (name + NAME_AIR).clamp(BUTTON_LEAST, BUTTON_MOST)
}

/// `button` in `r`, with the face of a key. Its name ends in an ellipsis where it has no room.
pub(crate) fn draw_row_button(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    button: &RowButton,
    lit: bool,
    r: Rect,
    k: f64,
) {
    let face = if lit { wash::SWITCH_OFF } else { wash::KEY };
    key_face(canvas, r, (corner::CONTROL * k) as f32, ui.fg(face));
    let ink = ui.ink(if button.off { Tone::OFF } else { Tone::FULL });
    let (cx, cy) = (r.center_x(), r.center_y());
    if let Some(sign) = button.sign {
        return draw_icon(canvas, sign, cx, cy, (SIGN * k) as f32, k as f32, ink);
    }
    let name = fonts.at(Type::CONTROL, k);
    let room = f64::from(r.width()) - 2.0 * WORD_AIR * k;
    let wide = f64::from(name.measure(&button.name)).min(room);
    let (x, foot) = (f64::from(cx) - wide / 2.0, name.size() * HALF_CAP);
    name.draw_clipped(canvas, &button.name, x, f64::from(cy) + foot, ink, room);
}

fn stroke_paint(ink: skia_safe::Color4f, width: f32) -> Paint {
    let mut p = stroke(ink, width);
    p.set_stroke_cap(skia_safe::PaintCap::Round);
    p.set_stroke_join(skia_safe::PaintJoin::Round);
    p
}

fn draw_shift_icon(canvas: &Canvas, cx: f64, cy: f64, k: f64, ink: Color4f, locked: bool) {
    // Shift: the outline of an arrow up, from the left end of its head round. Caps lock has a bar
    // under it.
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
    let pen = stroke_paint(ink, (1.6 * k) as f32);
    canvas.draw_path(&path.detach(), &pen);
    if locked {
        canvas.draw_line(at((-3.0, 10.5)), at((3.0, 10.5)), &pen);
    }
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
        let rows = key_rows(Layer::Pad, false);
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

    /// Every layer that the keyboard of a field, or that of a stream, can show.
    fn pages(pc: bool) -> Vec<Layer> {
        let mut pages = vec![Layer::Letters, Layer::Symbols, Layer::Accents];
        pages.extend(pc.then_some(Layer::Keys));
        pages
    }

    fn chars(layers: &[Layer]) -> String {
        let keys = layers.iter().flat_map(|l| key_rows(*l, false).iter());
        let chars = keys.flatten().filter_map(|key| match key {
            Key::Char(c) => Some(*c),
            _ => None,
        });
        chars.collect()
    }

    #[test]
    fn letters_symbols_and_shift_type_every_printable_ascii_character() {
        let keys = chars(&[Layer::Letters, Layer::Symbols]);
        for c in '!'..='~' {
            assert!(
                keys.contains(c) || keys.chars().any(|k| capital(k) == c),
                "{c}"
            );
        }
    }

    #[test]
    fn the_accents_hold_each_letter_once() {
        let keys = chars(&[Layer::Accents]);
        let (digits, accents) = keys.split_at(10);
        assert_eq!(digits, "1234567890");
        assert_eq!(accents, "àáâãäåæçèéêëìíîïñòóôõöøœßùúûü¿¡€£");
        let mut once: Vec<char> = accents.chars().collect();
        once.sort_unstable();
        once.dedup();
        assert_eq!(once.len(), accents.chars().count());
        assert_eq!(['é', 'œ', 'ß', '€'].map(capital), ['É', 'Œ', 'ß', '€']);
    }

    /// The tray keeps its height and focus its key as the layers swap.
    #[test]
    fn every_page_has_five_rows_and_a_whole_bottom_row() {
        for pc in [false, true] {
            for layer in pages(pc) {
                let rows = key_rows(layer, pc);
                assert_eq!(rows.len(), 5, "{layer:?}");
                assert_eq!(rows[0], key_rows(Layer::Letters, pc)[0], "{layer:?}");
                let foot = &rows[4];
                let halves = foot.iter().map(|key| layer.halves(*key, pc).unwrap());
                assert_eq!(halves.sum::<f64>(), HALVES, "{layer:?}");
                assert!(matches!(foot[..2], [Key::Layer(_), Key::Accents]));
                let first = &key_rows(Layer::Letters, pc)[4];
                if pc {
                    assert_eq!(foot[1..], first[1..], "{layer:?}");
                    assert_eq!(foot.len(), 9);
                }
            }
        }
    }

    /// The key of the layers leads round all of them, and in a field to no key of a PC.
    #[test]
    fn a_field_never_shows_a_key_of_a_pc() {
        let of_pc = |key: &Key| match key {
            Key::Ctrl | Key::Alt | Key::Win | Key::Enter | Key::Named(_) | Key::Flip => true,
            Key::Layer(to) => *to == Layer::Keys,
            _ => false,
        };
        for layer in pages(false) {
            assert!(
                !key_rows(layer, false).iter().flatten().any(of_pc),
                "{layer:?}"
            );
        }
        let round = |pc: bool| {
            let next = |layer: &Layer| match key_rows(*layer, pc)[4][0] {
                Key::Layer(to) => Some(to),
                _ => None,
            };
            let all = std::iter::successors(Some(Layer::Accents), next);
            all.take(5).collect::<Vec<_>>()
        };
        use Layer::{Accents, Keys, Letters, Symbols};
        assert_eq!(round(false), [Accents, Symbols, Letters, Symbols, Letters]);
        assert_eq!(round(true), [Accents, Symbols, Keys, Letters, Symbols]);
    }

    /// Each named key is one that the host's keyboard has, and every key has a name for a screen reader.
    #[test]
    fn every_key_of_a_pc_is_one_the_host_has() {
        let all = pages(true).into_iter().flat_map(|l| key_rows(l, true));
        for key in all.flatten() {
            if let Key::Named(name) = key {
                assert!(punktfunk_core::input::key_vk(name).is_some(), "{name}");
            }
            assert!(!key.says(Shift::Off).is_empty(), "{key:?}");
        }
        assert_ne!(Key::Shift.says(Shift::Locked), Key::Shift.says(Shift::Off));
    }

    /// The settings hold a key by name, as a person or another app wrote it.
    #[test]
    fn a_button_of_the_row_is_a_key_by_any_of_its_names() {
        for (name, key) in [
            ("ctrl", Key::Ctrl),
            ("Control", Key::Ctrl),
            ("option", Key::Alt),
            ("cmd", Key::Win),
            ("shift", Key::Shift),
            (" ESC ", Key::Named("escape")),
            ("return", Key::Named("enter")),
            ("F05", Key::Named("f5")),
            ("a", Key::Named("a")),
        ] {
            assert_eq!(Key::of(name), Some(key), "{name}");
        }
        assert_eq!(Key::of("hyper"), None);
        let high = (1..=24).map(|n| format!("f{n}"));
        let grid = KEY_GRID.into_iter().flatten().map(|name| name.to_string());
        for name in high.chain(grid) {
            let Some(Key::Named(key)) = Key::of(&name) else {
                panic!("{name}");
            };
            assert_eq!(key, name);
        }
    }

    #[test]
    fn a_button_of_the_row_is_as_wide_as_its_name_up_to_three_keys() {
        let fonts = crate::theme::test_fonts(&[]);
        let wide = |name: &str, sign: Option<Icon>| {
            let button = RowButton {
                does: Does::Action(SlotId::Stats),
                name: name.into(),
                sign,
                off: false,
                armed: false,
            };
            row_button_w(&fonts, &button, 1.0)
        };
        let letter = Layer::Letters.key_w(Key::Backspace, true).expect("one key");
        let long = "A key combination with a long name";
        assert_eq!(wide("F5", None), letter);
        assert_eq!(wide(long, Some(crate::icons::MENU)), letter);
        assert_eq!(wide(long, None), 3.0 * letter + 2.0 * KEY_GAP);
        let some = wide("Ctrl+Alt+Del", None);
        assert!(some > letter && some < wide(long, None), "{some}");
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
