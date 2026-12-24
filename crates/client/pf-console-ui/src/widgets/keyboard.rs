//! The controller keyboard, the tray of named keys, and the text-entry rules every open field
//! shares. Both trays rise from the screen's foot and draw one plate and one key face: the
//! keyboard's keys share a row's width, a named key is as wide as its name.

use crate::anim::{approach, Spring, TRAY_C, TRAY_K};
use crate::el::{El, Id, Tree};
use crate::pointer::Pointer;
use crate::theme::{corner, fade, fill, stroke, Fonts, Frame, PanelStroke, Tone, Type, W};
use crate::theme::{ACCENT, TRAY_FILL};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use pf_client_core::overlay_actions::{key_legend, KEY_GRID};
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

#[derive(Debug, PartialEq, Eq)]
pub enum KeyMsg {
    None,
    Type(char),
    Backspace,
    Done,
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

/// What pressing `key` asks for, on a keyboard with `shift` armed or not that shows `layer`. Shift
/// arms one capital; any typed key spends it. The layer key swaps the rows.
pub(crate) fn strike(key: Key, shift: &mut bool, layer: &mut Layer) -> (KeyMsg, Option<MenuPulse>) {
    let armed = std::mem::take(shift);
    match key {
        Key::Char(c) if armed => (KeyMsg::Type(c.to_ascii_uppercase()), None),
        Key::Char(c) => (KeyMsg::Type(c), None),
        Key::Shift => {
            *shift = !armed;
            (KeyMsg::None, Some(MenuPulse::Move))
        }
        Key::Layer => {
            *layer = match *layer {
                Layer::Letters => Layer::Symbols,
                Layer::Symbols => Layer::Letters,
                Layer::Pad => Layer::Pad,
            };
            (KeyMsg::None, Some(MenuPulse::Move))
        }
        Key::Space => (KeyMsg::Type(' '), None),
        Key::Backspace => (KeyMsg::Backspace, None),
        Key::Done => (KeyMsg::Done, Some(MenuPulse::Confirm)),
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

/// A hardware key while a field is open: Backspace deletes, Return and Escape close.
/// `None` leaves the key to the shell.
pub(crate) fn field_key(key: crate::input::Key, text: &mut String) -> Option<Entry> {
    use crate::input::Key as K;
    match key {
        K::Backspace => {
            text.pop();
            Some(Entry::Stay)
        }
        K::Return | K::Escape => Some(Entry::Close),
        _ => None,
    }
}

/// Controller keyboard: a letters and a symbols grid, or a PIN's number pad, in a bottom tray.
/// D-pad moves and stops at the edges, A types, X backspaces, B/Y/Done confirms. Edits apply
/// live; closing is done. Focus is the console's plate: it glides in from the field's row, key to
/// key, and back out on close.
pub struct Keyboard {
    row: usize,
    col: usize,
    layer: Layer,
    /// Shift is armed: the next letter types as a capital and disarms it.
    shift: bool,
    /// Tray slide-in, 0 hidden → 1 seated. Swift `.spring(0.32, 0.86)`.
    tray: Spring,
    /// Asked to show, and the frame's `dt`, both from [`Self::seat`].
    shown: bool,
    dt: f64,
    /// The keys as focus targets. Boxed: a keyboard sits inside screens that are variants
    /// of one enum.
    tree: Box<Tree>,
    /// Last-drawn tray. A press in its padding or between keys is still on the keyboard.
    tray_rect: Rect,
    /// Last-drawn key rects. The tray slides, so hit-test what was drawn, not a seated layout.
    keys: Vec<(Rect, Key)>,
    /// The share of its full height each key stands at ([`Self::fit`]).
    fit: f64,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Keyboard {
    pub fn new() -> Keyboard {
        Keyboard {
            row: 1, // letter row, not digits
            col: 0,
            layer: Layer::Letters,
            shift: false,
            tray: Spring::rest(0.0),
            shown: false,
            dt: 0.0,
            tree: Box::new(Tree::new()),
            tray_rect: Rect::new_empty(),
            keys: Vec::new(),
            fit: 1.0,
        }
    }

    /// The number pad of a PIN field, its plate on 1.
    #[cfg(test)]
    pub(crate) fn pad() -> Keyboard {
        Keyboard {
            row: 0,
            layer: Layer::Pad,
            ..Keyboard::new()
        }
    }

    /// Press types the key under it and moves the cursor there. A miss between
    /// keys is swallowed: the tray is modal and must not reach the list behind.
    pub fn pointer(&mut self, p: Pointer) -> (KeyMsg, Option<MenuPulse>) {
        if !p.press() {
            return (KeyMsg::None, None);
        }
        let Some(i) = p.pick(&self.keys.iter().map(|(r, _)| *r).collect::<Vec<_>>()) else {
            return (KeyMsg::None, None);
        };
        let key = self.keys[i].1;
        // Cursor from key identity, not draw index: `key_rows` is the layout authority.
        if let Some((r, c)) = key_rows(self.layer)
            .iter()
            .enumerate()
            .find_map(|(r, row)| row.iter().position(|k| *k == key).map(|c| (r, c)))
        {
            self.row = r;
            self.col = c;
        }
        self.tree.press();
        self.strike(key)
    }

    /// [`strike`]. Once the rows are swapped the cursor stays in the bottom row's first slot.
    fn strike(&mut self, key: Key) -> (KeyMsg, Option<MenuPulse>) {
        let asks = strike(key, &mut self.shift, &mut self.layer);
        let rows = key_rows(self.layer);
        self.row = self.row.min(rows.len() - 1);
        self.col = self.col.min(rows[self.row].len() - 1);
        asks
    }

    /// The plate on screen, before its outset; tests follow it in from the field's row.
    #[cfg(test)]
    pub(crate) fn plate(&self) -> Option<Rect> {
        self.tree.plate_rect().map(|(r, _)| r)
    }

    /// Whether `p` hits the tray, gaps and padding included. The screen asks first so only a
    /// press outside the raised keyboard dismisses it; a wobbly pointer between keys stays.
    pub fn covers(&self, p: Pointer) -> bool {
        p.hits(self.tray_rect)
    }

    /// [`Self::edit_menu`] applies `Type`/`Backspace` (charset included); a refusal
    /// comes back as Boundary from there.
    pub fn menu(&mut self, ev: MenuEvent) -> (KeyMsg, Option<MenuPulse>) {
        let rows = key_rows(self.layer);
        match ev {
            MenuEvent::Move(dir) => {
                let (mut row, mut col) = (self.row as i32, self.col as i32);
                match dir {
                    MenuDir::Left => col -= 1,
                    MenuDir::Right => col += 1,
                    MenuDir::Up | MenuDir::Down => {
                        let next = row + if dir == MenuDir::Down { 1 } else { -1 };
                        if next < 0 || next >= rows.len() as i32 {
                            return (KeyMsg::None, Some(MenuPulse::Boundary));
                        }
                        let (from, to) = (rows[row as usize].len(), rows[next as usize].len());
                        col = across(self.col, from, to) as i32;
                        row = next;
                    }
                }
                if row < 0
                    || row >= rows.len() as i32
                    || col < 0
                    || col >= rows[row as usize].len() as i32
                {
                    return (KeyMsg::None, Some(MenuPulse::Boundary));
                }
                self.row = row as usize;
                self.col = col as usize;
                (KeyMsg::None, Some(MenuPulse::Move))
            }
            MenuEvent::Confirm => {
                self.tree.press();
                self.strike(rows[self.row][self.col])
            }
            MenuEvent::Tertiary => (KeyMsg::Backspace, None),
            MenuEvent::Secondary | MenuEvent::Back => (KeyMsg::Done, Some(MenuPulse::Confirm)),
            _ => (KeyMsg::None, None),
        }
    }

    /// Steps the tray toward shown or hidden: [`rise`].
    pub fn seat(&mut self, shown: bool, reduce: bool, dt: f64) -> f64 {
        self.shown = shown;
        self.dt = dt;
        rise(&mut self.tray, shown, reduce, dt)
    }

    /// A pad or remote event for the open field over `text`. Typing lands through `admits`.
    /// Where the device's own keyboard types (`system`), the pad only confirms or closes.
    pub(crate) fn edit_menu(
        &mut self,
        ev: MenuEvent,
        system: bool,
        text: &mut String,
        admits: impl Fn(&str, char) -> bool,
    ) -> (Entry, Option<MenuPulse>) {
        if ev == MenuEvent::Back {
            return (Entry::Close, Some(MenuPulse::Confirm));
        }
        if system {
            return match ev {
                MenuEvent::Confirm => (Entry::Done, Some(MenuPulse::Confirm)),
                _ => (Entry::Stay, None),
            };
        }
        let moved = |ok: bool| {
            Some(if ok {
                MenuPulse::Move
            } else {
                MenuPulse::Boundary
            })
        };
        match self.menu(ev) {
            (KeyMsg::Type(c), _) => (Entry::Stay, moved(type_into(text, c, admits))),
            (KeyMsg::Backspace, _) => (Entry::Stay, moved(text.pop().is_some())),
            (KeyMsg::Done, _) => (Entry::Done, Some(MenuPulse::Confirm)),
            (KeyMsg::None, pulse) => (Entry::Stay, pulse),
        }
    }

    /// A pointer while the tray is up over `text`. The tray is modal: a press outside it
    /// closes the field rather than reaching the row underneath. `None` for a hover
    /// outside, which nothing takes.
    pub(crate) fn edit_pointer(
        &mut self,
        p: Pointer,
        text: &mut String,
        admits: impl Fn(&str, char) -> bool,
    ) -> Option<Entry> {
        if !self.covers(p) {
            return p.press().then_some(Entry::Close);
        }
        Some(match self.pointer(p).0 {
            KeyMsg::Type(c) => {
                type_into(text, c, admits);
                Entry::Stay
            }
            KeyMsg::Backspace => {
                text.pop();
                Entry::Stay
            }
            KeyMsg::Done => Entry::Done,
            KeyMsg::None => Entry::Stay,
        })
    }

    /// Tray height in design units (pre-`k`), for layout above it: its rows of keys with their
    /// gaps, inside the tray's padding.
    pub fn tray_height(&self) -> f64 {
        let rows = key_rows(self.layer).len() as f64;
        rows * KEY_H * self.fit + (rows - 1.0) * KEY_GAP + 2.0 * TRAY_PAD
    }

    /// Lowers the tray to stand in `room` dp where its full height does not: the keys shrink,
    /// never under [`FIT_FLOOR`] of their height, and the gaps and the padding hold.
    pub(crate) fn fit(&mut self, room: f64) {
        self.fit = 1.0;
        let rest = self.tray_height() - self.keys_height();
        self.fit = ((room - rest) / self.keys_height()).clamp(FIT_FLOOR, 1.0);
    }

    /// Whether the keys stand at their full height.
    pub(crate) fn is_full(&self) -> bool {
        self.fit >= 1.0
    }

    /// The keys' own height at full size, without the gaps and the padding, dp.
    fn keys_height(&self) -> f64 {
        key_rows(self.layer).len() as f64 * KEY_H
    }

    /// Tray width in design units, before the screen narrows it. The pad's keys are as wide as
    /// the letters' Done, so its label fits.
    fn tray_width(&self) -> f64 {
        match self.layer {
            Layer::Pad => PAD_W,
            Layer::Letters | Layer::Symbols => TRAY_W,
        }
    }

    /// Draw the tray with its bottom at `bottom`, centred, slid by `seat` (0..1).
    /// The caller clips nothing: the tray rises from below the screen. The keys lay out
    /// seated and the slide is a translate, so the plate rides the tray instead of chasing it.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        w: f64,
        bottom: f64,
        seat: f64,
        k: f64,
    ) {
        let rows = key_rows(self.layer);
        self.keys.clear();
        let tray_w = (self.tray_width() * k).min(w - 2.0 * TRAY_SIDE * k);
        let tray_h = self.tray_height() * k;
        let x0 = (w - tray_w) / 2.0;
        let seated = Rect::from_xywh(
            x0 as f32,
            (bottom - tray_h) as f32,
            tray_w as f32,
            tray_h as f32,
        );
        let slide = (tray_h * (1.0 - seat)) as f32;
        self.tray_rect = seated.with_offset((0.0, slide));

        let (pad, gap, key_h) = (TRAY_PAD * k, KEY_GAP * k, KEY_H * k * self.fit);
        let corner = (corner::KEY * k) as f32;
        let (shift, layer) = (self.shift, self.layer);
        let mut root = El::column();
        for (r, row) in rows.iter().enumerate() {
            let n = row.len() as f64;
            let key_w = (tray_w - 2.0 * pad - (n - 1.0) * gap) / n;
            let y = pad + r as f64 * (key_h + gap);
            for (c, &key) in row.iter().enumerate() {
                let x = pad + c as f64 * (key_w + gap);
                let kr = Rect::from_xywh(x as f32, y as f32, key_w as f32, key_h as f32);
                self.keys
                    .push((kr.with_offset((seated.left, seated.top + slide)), key));
                root = root.child(
                    El::paint(move |canvas, r| {
                        draw_key(canvas, ui, fonts, key, (shift, layer), r, corner, k)
                    })
                    .id(key_id(r, c))
                    .focusable(corner)
                    .place(kr),
                );
            }
        }
        canvas.save();
        canvas.translate((0.0, slide));
        plate(canvas, ui, seated, k);
        let frame = self.tree.layout(root, seated);
        // Closing hands the plate back to the field's row.
        self.tree
            .set_focus(self.shown.then(|| key_id(self.row, self.col)));
        self.tree.paint_focus(canvas, ui, frame, k as f32, self.dt);
        canvas.restore();
    }
}

fn key_id(row: usize, col: usize) -> Id {
    Id::new("keyboard", row * 16 + col)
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

/// Steps a tray's spring toward shown or hidden. Returns 0 hidden to 1 seated, up to 1.2 while
/// the spring overshoots; exactly 0 once hidden so the caller can skip the draw. Under
/// `reduce` the tray is where it is going at once.
fn rise(tray: &mut Spring, shown: bool, reduce: bool, dt: f64) -> f64 {
    let target = if shown { 1.0 } else { 0.0 };
    if reduce {
        *tray = Spring::rest(target);
        return target;
    }
    tray.step(target, TRAY_K, TRAY_C, dt);
    tray.settle(target, 0.001, 0.01);
    tray.pos.clamp(0.0, 1.2)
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

/// What a press on the tray of named keys asks of its screen.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TrayMsg {
    None,
    Pick(&'static str),
    Close,
}

/// A tray of named keys rising from the bottom: a keyboard's keys by name, or a pad's buttons.
/// Each key is a stored name and the legend it shows. Focus is the key's face in the accent; a
/// chosen key is washed in it.
pub(crate) struct KeyTray {
    grid: Vec<Vec<(&'static str, String)>>,
    row: usize,
    col: usize,
    /// 0 hidden → 1 seated; the keyboard's spring.
    tray: Spring,
    flash: f64,
    /// Last drawn key rects — hit-testing and the column walk follow the sliding tray.
    keys: Vec<Vec<Rect>>,
}

impl KeyTray {
    pub(crate) fn new(grid: &[&[&'static str]], legend: impl Fn(&str) -> String) -> KeyTray {
        let grid: Vec<Vec<_>> = (grid.iter())
            .map(|row| row.iter().map(|n| (*n, legend(n))).collect())
            .collect();
        KeyTray {
            keys: grid
                .iter()
                .map(|r| vec![Rect::new_empty(); r.len()])
                .collect(),
            grid,
            row: 0,
            col: 0,
            tray: Spring::rest(0.0),
            flash: 0.0,
        }
    }

    /// Rewrites every key's legend; the focus stays where it is.
    pub(crate) fn relabel(&mut self, legend: impl Fn(&str) -> String) {
        for (name, shown) in self.grid.iter_mut().flatten() {
            *shown = legend(name);
        }
    }

    /// The keys of `KEY_GRID`: a keyboard's, modifiers apart.
    pub(crate) fn keys() -> KeyTray {
        KeyTray::new(&KEY_GRID, key_legend)
    }

    /// Focus `key` if it is on the grid; otherwise the first key.
    pub(crate) fn seat_on(&mut self, key: Option<&str>) {
        let at = key.and_then(|name| {
            (self.grid.iter().enumerate())
                .find_map(|(r, row)| row.iter().position(|(k, _)| *k == name).map(|c| (r, c)))
        });
        (self.row, self.col) = at.unwrap_or((0, 0));
    }

    /// The key with focus: its name, and where it was drawn.
    #[cfg(test)]
    pub(crate) fn on(&self) -> (&'static str, Rect) {
        (
            self.grid[self.row][self.col].0,
            self.keys[self.row][self.col],
        )
    }

    /// Design units, the padding included.
    pub(crate) fn height(&self) -> f64 {
        let rows = self.grid.len() as f64;
        rows * NAME_KEY_H + (rows - 1.0) * NAME_GAP + 2.0 * TRAY_PAD
    }

    /// Steps the tray toward shown or hidden: [`rise`]. A press's flash fades on the way.
    pub(crate) fn seat(&mut self, shown: bool, reduce: bool, dt: f64) -> f64 {
        let seat = rise(&mut self.tray, shown, reduce, dt);
        self.flash = approach(self.flash, 0.0, dt, fade::APPEAR);
        seat
    }

    pub(crate) fn covers(&self, p: Pointer) -> bool {
        self.keys.iter().flatten().any(|r| p.hits(*r))
    }

    /// A press on a key picks it. Misses are swallowed — the tray is modal.
    pub(crate) fn pointer(&mut self, p: Pointer) -> (TrayMsg, Option<MenuPulse>) {
        if !p.press() {
            return (TrayMsg::None, None);
        }
        let hit = self
            .keys
            .iter()
            .enumerate()
            .find_map(|(r, row)| p.pick(row).map(|c| (r, c)));
        let Some((r, c)) = hit else {
            return (TrayMsg::None, None);
        };
        (self.row, self.col) = (r, c);
        self.flash = 1.0;
        (TrayMsg::Pick(self.grid[r][c].0), Some(MenuPulse::Confirm))
    }

    pub(crate) fn menu(&mut self, ev: MenuEvent) -> (TrayMsg, Option<MenuPulse>) {
        match ev {
            MenuEvent::Move(dir) => {
                let (r, c) = (self.row, self.col);
                let x = self.keys[r][c].center_x();
                let next = match dir {
                    MenuDir::Left if c > 0 => (r, c - 1),
                    MenuDir::Right if c + 1 < self.grid[r].len() => (r, c + 1),
                    MenuDir::Up if r > 0 => (r - 1, nearest_col(&self.keys[r - 1], x)),
                    MenuDir::Down if r + 1 < self.grid.len() => {
                        (r + 1, nearest_col(&self.keys[r + 1], x))
                    }
                    _ => return (TrayMsg::None, Some(MenuPulse::Boundary)),
                };
                (self.row, self.col) = next;
                (TrayMsg::None, Some(MenuPulse::Move))
            }
            MenuEvent::Confirm => {
                self.flash = 1.0;
                (
                    TrayMsg::Pick(self.grid[self.row][self.col].0),
                    Some(MenuPulse::Confirm),
                )
            }
            MenuEvent::Back | MenuEvent::Secondary => (TrayMsg::Close, Some(MenuPulse::Confirm)),
            _ => (TrayMsg::None, None),
        }
    }

    /// The tray with its bottom at `bottom`, centred in `w`, risen by `seat`; `chosen` keys are
    /// lit.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        w: f64,
        bottom: f64,
        seat: f64,
        k: f64,
        chosen: &[&str],
    ) {
        let tray_w = (NAMES_W * k).min(w - 2.0 * TRAY_SIDE * k);
        let tray_h = self.height() * k;
        let x0 = (w - tray_w) / 2.0;
        let y0 = bottom - tray_h * seat;
        let rect = Rect::from_xywh(x0 as f32, y0 as f32, tray_w as f32, tray_h as f32);
        plate(canvas, ui, rect, k);
        let (gap, key_h) = (NAME_GAP * k, NAME_KEY_H * k);
        let width = |l: &str| name_w(fonts, l, k) * k;
        let run = |row: &[(&str, String)]| {
            row.iter().map(|(_, l)| width(l)).sum::<f64>() + gap * (row.len() as f64 - 1.0)
        };
        // A row wider than the tray narrows the whole tray: keys, gaps and names alike.
        let widest = self.grid.iter().map(|row| run(row)).fold(0.0, f64::max);
        let fit = ((tray_w - 2.0 * TRAY_PAD * k) / widest).min(1.0);
        for (r, row) in self.grid.iter().enumerate() {
            let widths: Vec<f64> = row.iter().map(|(_, l)| width(l) * fit).collect();
            let total: f64 = widths.iter().sum::<f64>() + gap * fit * (row.len() as f64 - 1.0);
            let y = y0 + TRAY_PAD * k + r as f64 * (key_h + gap);
            let mut x = x0 + (tray_w - total) / 2.0;
            for (c, ((key, legend), kw)) in row.iter().zip(&widths).enumerate() {
                let kr = Rect::from_xywh(x as f32, y as f32, *kw as f32, key_h as f32);
                self.keys[r][c] = kr;
                let focused = r == self.row && c == self.col;
                let is_chosen = chosen.contains(key);
                let pressed = focused.then_some(self.flash);
                let wide = f64::from(kr.width());
                draw_name(canvas, ui, fonts, legend, pressed, is_chosen, kr, wide, k);
                x += kw + gap * fit;
            }
        }
    }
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

/// Nearest key centre to `x` — Up/Down keep a keyboard column on staggered rows.
fn nearest_col(row: &[Rect], x: f32) -> usize {
    row.iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            (a.center_x() - x)
                .abs()
                .total_cmp(&(b.center_x() - x).abs())
        })
        .map_or(0, |(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pointer::PointerKind;

    /// Back closes an open field and Y is Done; where the device's keyboard types, OK is
    /// Done and the D-pad types nothing. OK types the focused key through the field's rule.
    #[test]
    fn an_open_field_routes_back_done_and_the_system_keyboard() {
        use MenuPulse::{Boundary, Confirm, Move};
        let (mut kb, mut text) = (Keyboard::new(), String::new());
        let any = |_: &str, _: char| true;
        let none = |_: &str, _: char| false;
        let mut ev = |ev, system, admits: fn(&str, char) -> bool| {
            kb.edit_menu(ev, system, &mut text, admits)
        };
        assert!(matches!(
            ev(MenuEvent::Back, false, any),
            (Entry::Close, Some(Confirm))
        ));
        assert!(matches!(
            ev(MenuEvent::Back, true, any),
            (Entry::Close, Some(Confirm))
        ));
        assert!(matches!(
            ev(MenuEvent::Secondary, false, any),
            (Entry::Done, Some(Confirm))
        ));
        assert!(matches!(
            ev(MenuEvent::Confirm, true, any),
            (Entry::Done, Some(Confirm))
        ));
        let left = MenuEvent::Move(MenuDir::Left);
        assert!(matches!(ev(left, true, any), (Entry::Stay, None)));
        assert!(matches!(
            ev(MenuEvent::Confirm, false, none),
            (Entry::Stay, Some(Boundary))
        ));
        assert!(matches!(
            ev(MenuEvent::Confirm, false, any),
            (Entry::Stay, Some(Move))
        ));
        assert!(matches!(
            ev(MenuEvent::Tertiary, false, any),
            (Entry::Stay, Some(Move))
        ));
        assert!(matches!(
            ev(MenuEvent::Tertiary, false, any),
            (Entry::Stay, Some(Boundary))
        ));
        let mut text = String::from("ab");
        assert_eq!(
            field_key(crate::input::Key::Backspace, &mut text),
            Some(Entry::Stay)
        );
        assert_eq!(text, "a");
        assert_eq!(
            field_key(crate::input::Key::Return, &mut text),
            Some(Entry::Close)
        );
        assert_eq!(field_key(crate::input::Key::Left, &mut text), None);
    }

    fn kb() -> Keyboard {
        Keyboard::new()
    }

    #[test]
    fn keyboard_opens_on_q_and_types() {
        let mut k = kb();
        let (msg, _) = k.menu(MenuEvent::Confirm);
        assert_eq!(msg, KeyMsg::Type('q'));
    }

    #[test]
    fn keyboard_proportional_column_mapping() {
        let mut k = kb();
        // Far-right of digits ("0"), then down: col must land on Done, not a middle key.
        for _ in 0..9 {
            k.menu(MenuEvent::Move(MenuDir::Right));
        }
        k.menu(MenuEvent::Move(MenuDir::Up)); // digits row
        assert_eq!((k.row, k.col), (0, 9));
        for _ in 0..4 {
            k.menu(MenuEvent::Move(MenuDir::Down));
        }
        assert_eq!(k.row, 4);
        assert_eq!(k.col, 4, "rightmost column maps onto Done");
        let (msg, _) = k.menu(MenuEvent::Confirm);
        assert_eq!(msg, KeyMsg::Done);
    }

    /// Shift is the bottom row's second key: it arms one capital, which the next letter
    /// spends, and a second press disarms it. Digits type as they are.
    #[test]
    fn keyboard_shift_types_one_capital() {
        let mut k = kb();
        for _ in 0..3 {
            k.menu(MenuEvent::Move(MenuDir::Down));
        }
        k.menu(MenuEvent::Move(MenuDir::Right));
        assert_eq!((k.row, k.col), (4, 1));
        assert!(matches!(
            k.menu(MenuEvent::Confirm),
            (KeyMsg::None, Some(MenuPulse::Move))
        ));
        k.menu(MenuEvent::Move(MenuDir::Left));
        for _ in 0..3 {
            k.menu(MenuEvent::Move(MenuDir::Up));
        }
        assert_eq!(k.menu(MenuEvent::Confirm).0, KeyMsg::Type('Q'));
        assert_eq!(k.menu(MenuEvent::Confirm).0, KeyMsg::Type('q'), "one-shot");

        k.shift = true;
        k.strike(Key::Shift);
        assert!(!k.shift, "a second press disarms");
        k.shift = true;
        assert_eq!(k.strike(Key::Char('7')).0, KeyMsg::Type('7'));
    }

    /// A press between two keys is still on the keyboard: it types nothing and must not
    /// read as outside, which is what closes the field.
    #[test]
    fn keyboard_covers_its_gaps() {
        let ui = &crate::theme::Frame::default();
        let mut k = kb();
        let mut surface = skia_safe::surfaces::raster_n32_premul((800, 600)).unwrap();
        let fonts = crate::theme::build_fonts().unwrap();
        k.render(surface.canvas(), ui, &fonts, 800.0, 600.0, 1.0, 1.0);
        let (a, b) = (k.keys[10].0, k.keys[11].0);
        let at = |x: f32, y: f32| Pointer {
            x: f64::from(x),
            y: f64::from(y),
            kind: PointerKind::Press,
        };
        let gap = at((a.right + b.left) / 2.0, a.center_y());
        assert!(!gap.hits(a) && !gap.hits(b), "the press lands in no key");
        assert!(k.covers(gap), "between keys is on the tray");
        assert_eq!(k.pointer(gap).0, KeyMsg::None, "and types nothing");
        assert!(
            !k.covers(at(a.center_x(), k.tray_rect.top - 4.0)),
            "above it is not"
        );
    }

    /// A lowered tray shortens its keys only: the gaps between keys keep their width, so a
    /// focused key's plate never lies on a neighbour.
    #[test]
    fn a_lowered_tray_keeps_the_gaps_between_keys() {
        let ui = &crate::theme::Frame::default();
        let mut k = kb();
        let full = k.tray_height();
        k.fit(full - 60.0);
        assert!(k.tray_height() <= full - 60.0 + 1e-9);
        let mut surface = skia_safe::surfaces::raster_n32_premul((800, 600)).unwrap();
        let fonts = crate::theme::build_fonts().unwrap();
        k.render(surface.canvas(), ui, &fonts, 800.0, 600.0, 1.0, 1.0);
        let gap = KEY_GAP as f32 - 0.01;
        for (a, _) in &k.keys {
            for (b, _) in &k.keys {
                let beside = a.top == b.top && b.left > a.right;
                let under = b.top > a.bottom && b.left < a.right && b.right > a.left;
                assert!(
                    !beside || b.left - a.right >= gap,
                    "keys {a:?} {b:?} closer than a gap"
                );
                assert!(
                    !under || b.top - a.bottom >= gap,
                    "rows {a:?} {b:?} closer than a gap"
                );
            }
        }
    }

    /// Focus on the keyboard is the plate: it rests on the focused key, travels to the next,
    /// and fades out with the tray.
    #[test]
    fn keyboard_focus_is_the_plate() {
        let ui = &crate::theme::Frame::default();
        let mut k = kb();
        let mut surface = skia_safe::surfaces::raster_n32_premul((800, 600)).unwrap();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut frames = |k: &mut Keyboard, shown: bool| {
            for _ in 0..90 {
                let seat = k.seat(shown, false, 1.0 / 60.0);
                k.render(surface.canvas(), ui, &fonts, 800.0, 600.0, seat, 1.0);
            }
        };
        let on = |k: &Keyboard, i: usize| {
            let (plate, _) = k.tree.plate_rect().expect("the plate is up");
            let key = k.keys[i].0;
            (plate.center_x() - key.center_x()).abs() < 1.0
                && (plate.center_y() - key.center_y()).abs() < 1.0
        };
        frames(&mut k, true);
        assert!(on(&k, 10), "on q");
        k.menu(MenuEvent::Move(MenuDir::Right));
        frames(&mut k, true);
        assert!(on(&k, 11), "on w");
        frames(&mut k, false);
        assert!(k.tree.plate_rect().is_none(), "gone with the tray");
    }

    /// Under Reduce Motion the tray stands seated on the frame it opens and is gone on the
    /// frame it closes.
    #[test]
    fn under_reduce_motion_the_tray_appears_in_place() {
        let ui = &crate::theme::Frame::new(crate::theme::Frame::default().ink, true, false, 0.0);
        let mut k = kb();
        let mut surface = skia_safe::surfaces::raster_n32_premul((800, 600)).unwrap();
        let fonts = crate::theme::build_fonts().unwrap();
        let seat = k.seat(true, true, 1.0 / 60.0);
        k.render(surface.canvas(), ui, &fonts, 800.0, 600.0, seat, 1.0);
        assert_eq!(k.tray_rect.bottom, 600.0, "seated on its first frame");
        let gone = k.seat(false, true, 1.0 / 60.0);
        assert_eq!(gone, 0.0, "gone on the frame it closes");

        let mut t = KeyTray::keys();
        assert_eq!(t.seat(true, true, 1.0 / 60.0), 1.0);
        assert_eq!(t.seat(false, true, 1.0 / 60.0), 0.0);
    }

    /// On a narrow screen the tray of named keys narrows its keys until every row fits.
    #[test]
    fn the_key_tray_fits_a_narrow_screen() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((780, 1688)).unwrap();
        let mut t = KeyTray::keys();
        t.render(surface.canvas(), ui, &fonts, 780.0, 1688.0, 1.0, 2.0, &[]);
        let plate = (32.0 + 2.0 * TRAY_PAD) as f32;
        for key in t.keys.iter().flatten() {
            assert!(
                key.left >= plate - 0.5 && key.right <= 780.0 - plate + 0.5,
                "{key:?}"
            );
        }
    }

    /// The key that types `ch`: its layer, row and column, and whether Shift goes first.
    fn locate(ch: char) -> (Layer, usize, usize, bool) {
        for layer in [Layer::Letters, Layer::Symbols] {
            for (r, row) in key_rows(layer).iter().enumerate() {
                for (c, key) in row.iter().enumerate() {
                    match *key {
                        Key::Char(x) if x == ch => return (layer, r, c, false),
                        Key::Char(x) if x.is_ascii_lowercase() && x.to_ascii_uppercase() == ch => {
                            return (layer, r, c, true)
                        }
                        Key::Space if ch == ' ' => return (layer, r, c, false),
                        _ => {}
                    }
                }
            }
        }
        panic!("no key types {ch:?}");
    }

    /// The pad alone types every printable ASCII character, through the field's own path:
    /// the layer key swaps in place, Shift capitals one letter, and OK types what it says.
    #[test]
    fn the_pad_types_every_printable_ascii_character() {
        let all: String = (0x20u8..=0x7e).map(char::from).collect();
        let (mut k, mut text) = (kb(), String::new());
        let go = |k: &mut Keyboard, row: usize, col: usize| {
            while k.row != row {
                let dir = if k.row < row {
                    MenuDir::Down
                } else {
                    MenuDir::Up
                };
                k.menu(MenuEvent::Move(dir));
            }
            while k.col != col {
                let dir = if k.col < col {
                    MenuDir::Right
                } else {
                    MenuDir::Left
                };
                k.menu(MenuEvent::Move(dir));
            }
        };
        let any = |_: &str, _: char| true;
        for ch in all.chars() {
            let (layer, row, col, shift) = locate(ch);
            if k.layer != layer {
                go(&mut k, 4, 0);
                k.edit_menu(MenuEvent::Confirm, false, &mut text, any);
                assert_eq!(
                    (k.layer, k.row, k.col),
                    (layer, 4, 0),
                    "the plate stays put"
                );
            }
            if shift {
                go(&mut k, 4, 1);
                k.edit_menu(MenuEvent::Confirm, false, &mut text, any);
            }
            go(&mut k, row, col);
            k.edit_menu(MenuEvent::Confirm, false, &mut text, any);
        }
        assert_eq!(text, all);
        assert_eq!(all.len(), 95);
    }

    /// The pad holds each digit once, delete and Done, and no key that does nothing. It opens
    /// on 1, a column keeps its place up and down, and an edge stops the plate as the letters'
    /// does. Its tray is a row shorter than the letters'.
    #[test]
    fn the_pad_types_a_pin_and_nothing_else() {
        let rows = key_rows(Layer::Pad);
        let keys: Vec<Key> = rows.iter().flatten().copied().collect();
        let digits: String = keys
            .iter()
            .filter_map(|k| match k {
                Key::Char(c) => Some(*c),
                _ => None,
            })
            .collect();
        assert_eq!(digits, "1234567890");
        assert!(keys.contains(&Key::Backspace) && keys.contains(&Key::Done));
        assert_eq!(keys.len(), 12, "nothing else");
        assert!(rows.iter().all(|r| r.len() == 3), "a 3×4 grid");

        let mut k = Keyboard::pad();
        assert_eq!(k.menu(MenuEvent::Confirm).0, KeyMsg::Type('1'));
        for _ in 0..3 {
            k.menu(MenuEvent::Move(MenuDir::Down));
        }
        assert_eq!(k.menu(MenuEvent::Confirm).0, KeyMsg::Backspace, "under 7");
        k.menu(MenuEvent::Move(MenuDir::Right));
        assert_eq!(k.menu(MenuEvent::Confirm).0, KeyMsg::Type('0'));
        k.menu(MenuEvent::Move(MenuDir::Right));
        assert_eq!(k.menu(MenuEvent::Confirm).0, KeyMsg::Done);
        for dir in [MenuDir::Down, MenuDir::Right] {
            let pulse = k.menu(MenuEvent::Move(dir)).1;
            assert!(matches!(pulse, Some(MenuPulse::Boundary)), "{dir:?}");
        }
        assert_eq!((k.row, k.col), (3, 2));
        let k = Keyboard::pad();
        assert_eq!(k.tray_height(), 4.0 * 42.0 + 3.0 * 7.0 + 2.0 * 14.0);
        assert!(k.tray_height() < Keyboard::new().tray_height());
    }

    #[test]
    fn keyboard_edges_refuse() {
        let mut k = kb();
        let (_, pulse) = k.menu(MenuEvent::Move(MenuDir::Left));
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));
        // X backspaces; B/Y are done, from anywhere.
        assert_eq!(k.menu(MenuEvent::Tertiary).0, KeyMsg::Backspace);
        assert_eq!(k.menu(MenuEvent::Secondary).0, KeyMsg::Done);
        assert_eq!(k.menu(MenuEvent::Back).0, KeyMsg::Done);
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
    fn the_key_tray_walks_like_a_keyboard() {
        let mut t = KeyTray::keys();
        t.seat_on(Some("a"));
        assert_eq!((t.row, t.col), (3, 1));
        assert_eq!(t.menu(MenuEvent::Move(MenuDir::Right)).0, TrayMsg::None);
        assert_eq!(t.menu(MenuEvent::Confirm).0, TrayMsg::Pick("s"));
        // Undrawn rects are empty, so Up lands on column 0.
        assert_eq!(t.menu(MenuEvent::Move(MenuDir::Up)).0, TrayMsg::None);
        assert_eq!((t.row, t.col), (2, 0));
        t.seat_on(Some("not a key"));
        assert_eq!((t.row, t.col), (0, 0), "unknown: Esc");
        assert!(matches!(
            t.menu(MenuEvent::Move(MenuDir::Left)),
            (TrayMsg::None, Some(MenuPulse::Boundary))
        ));
        assert_eq!(t.menu(MenuEvent::Back).0, TrayMsg::Close);
    }

    #[test]
    fn the_grid_cursor_keeps_its_column_across_staggered_rows() {
        let row: Vec<Rect> = (0..5)
            .map(|i| Rect::from_xywh(i as f32 * 40.0 + 20.0, 0.0, 34.0, 30.0))
            .collect();
        assert_eq!(nearest_col(&row, 0.0), 0);
        assert_eq!(nearest_col(&row, 118.0), 2);
        assert_eq!(nearest_col(&row, 999.0), 4);
        assert_eq!(nearest_col(&[], 10.0), 0);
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
