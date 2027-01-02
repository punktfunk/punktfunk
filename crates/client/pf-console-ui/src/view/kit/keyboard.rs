//! The keyboard of an open text field: one card of keys. For a field in a list it is a tray at the
//! foot of the screen, and the field's row leaves its place in the list for the one over the tray.
//! On a page that is about typing it is a card in the page's own column, under its
//! [`Field`](super::Field).
//!
//! It is a [`modal`](crate::render::Attr::Modal) node: what lies over it has no input until it is gone.
//! Focus is on a key. The tree hands it back to the field's row once the keyboard closes.
//!
//! The key that had focus last, the layer and Shift are the keyboard's own. It keeps them for as long
//! as its screen stands, and the next field to open there finds them so. Over a stream it has the keys
//! of a PC too, and what it types goes to the stream's host. The keyboard row, a line of the person's
//! own buttons, stands over the digits there on every page.

use super::cards::drawing;
use super::rows::Line;
use super::typing::{Typed, Typing};
use crate::pointer::PointerKind;
use crate::render::{plate_on, Look, Painted, Painter};
use crate::screens::Focus;
use crate::theme::{corner, surface, Fonts, Frame};
use crate::view::prelude::*;
use crate::widgets::{capital, draw_key, draw_row_button, key_rows, row_button_w, Does, RowButton};
use crate::widgets::{Key, Layer, RowSpec, Shift, FIT_FLOOR, TRAY_PAD, TRAY_SIDE};
use pf_client_core::menu_nav::MenuDir;
use pf_client_core::overlay_actions::{SlotId, CHORD_MODIFIERS};
use skia_safe::{Canvas, Rect};

/// Between the list and the tray, and over and under a field's row there.
pub(super) const SLOT_GAP: f64 = 12.0;

/// What the keyboard over a stream has for the stream's host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyMsg {
    /// A character, as text.
    Type(char),
    /// These keys go down. An `Up` follows before the next ones do.
    Down(Chord),
    /// The keys of the last `Down` come up.
    Up,
}

/// Keys that are down together on a stream's host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// `None`: the modifiers alone.
    pub key: Option<ChordKey>,
}

impl Chord {
    /// Its modifiers, as `punktfunk_core::input::key_vk` knows them, in the order they go down.
    pub fn modifiers(self) -> impl DoubleEndedIterator<Item = &'static str> {
        let on = [self.ctrl, self.alt, self.shift, self.win];
        let all = CHORD_MODIFIERS.into_iter().zip(on);
        all.filter_map(|(name, on)| on.then_some(name))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordKey {
    /// One that `punktfunk_core::input::key_vk` knows by this name.
    Named(&'static str),
    /// The one that types this. Whether it is a capital is the chord's Shift.
    Char(char),
}

/// What Shift does, which modifiers wait for the next key, and which keys show.
#[derive(Clone, Copy, Default)]
pub struct Keyed {
    shift: Shift,
    /// Ctrl, Alt and Win alone.
    latched: Chord,
    layer: Layer,
}

impl Keyed {
    /// What pressing `key` does. `pc`: it is for the host of a stream, and what types no text goes out
    /// as a key of that one.
    ///
    /// An armed Shift and the latched modifiers go with the next key that types or does something. What
    /// only changes the keyboard leaves them as they are. Caps lock is no Shift: it has a letter typed as
    /// text be a capital, and changes no key that goes out as one.
    fn strike(&mut self, key: Key, pc: bool) -> Typed {
        match key {
            Key::Shift => {
                self.shift = match self.shift {
                    Shift::Off => Shift::Armed,
                    Shift::Armed => Shift::Locked,
                    Shift::Locked => Shift::Off,
                };
                Typed::Modifier
            }
            Key::Layer(to) => {
                self.layer = to;
                Typed::Modifier
            }
            Key::Accents => {
                self.layer = match self.layer {
                    Layer::Accents => Layer::Letters,
                    _ => Layer::Accents,
                };
                Typed::Modifier
            }
            Key::Ctrl => self.latch(|chord| &mut chord.ctrl),
            Key::Alt => self.latch(|chord| &mut chord.alt),
            Key::Win => self.latch(|chord| &mut chord.win),
            Key::Char(c) => self.types(c),
            Key::Space => self.types(' '),
            Key::Backspace if !pc => {
                self.take_shift();
                Typed::Delete
            }
            Key::Done => {
                self.take_shift();
                Typed::Done
            }
            Key::Backspace => self.chord(ChordKey::Named("backspace")),
            Key::Enter => self.chord(ChordKey::Named("enter")),
            Key::Named(name) => self.chord(ChordKey::Named(name)),
            Key::Flip => Typed::Flip,
        }
    }

    /// What pressing `button` of the keyboard row does. A key is the host's. A key combination is the next
    /// key to the modifiers that wait, and any other action leaves those as they are.
    fn press(&mut self, button: &RowButton) -> Typed {
        match &button.does {
            Does::Key(key) => self.strike(*key, true),
            Does::Action(slot) => {
                let with = match slot {
                    SlotId::Shortcut(_) if !button.off => self.spend(None),
                    _ => Chord::default(),
                };
                Typed::Action(slot.clone(), with)
            }
        }
    }

    /// Has the modifier that `of` finds wait for the next key. A second press is a tap of that one alone.
    fn latch(&mut self, of: fn(&mut Chord) -> &mut bool) -> Typed {
        let on = of(&mut self.latched);
        *on = !*on;
        if *on {
            return Typed::Modifier;
        }
        let mut own = Chord::default();
        *of(&mut own) = true;
        Typed::Chord(own)
    }

    /// `c` as text, or as a key under the latched modifiers. The accents show for one character.
    fn types(&mut self, c: char) -> Typed {
        if self.layer == Layer::Accents {
            self.layer = Layer::Letters;
        }
        if self.latched != Chord::default() {
            return self.chord(ChordKey::Char(c));
        }
        Typed::Key(match self.take_shift() {
            Shift::Off => c,
            Shift::Armed | Shift::Locked => capital(c),
        })
    }

    fn chord(&mut self, key: ChordKey) -> Typed {
        Typed::Chord(self.spend(Some(key)))
    }

    /// `key` with the modifiers that wait for it. They wait no longer.
    fn spend(&mut self, key: Option<ChordKey>) -> Chord {
        Chord {
            shift: self.take_shift() == Shift::Armed,
            key,
            ..std::mem::take(&mut self.latched)
        }
    }

    /// What Shift does to the key struck now. An armed one is off after it.
    fn take_shift(&mut self) -> Shift {
        let was = self.shift;
        if was == Shift::Armed {
            self.shift = Shift::Off;
        }
        was
    }

    /// Whether `key` shows that it is on.
    fn lights(&self, key: Key) -> bool {
        match key {
            Key::Shift => self.shift != Shift::Off,
            Key::Accents => self.layer == Layer::Accents,
            Key::Ctrl => self.latched.ctrl,
            Key::Alt => self.latched.alt,
            Key::Win => self.latched.win,
            _ => false,
        }
    }

    /// The same of a button of the keyboard row.
    fn lights_button(&self, button: &RowButton) -> bool {
        button.armed || matches!(button.does, Does::Key(key) if self.lights(key))
    }
}

/// How much further than its own height a tray goes to leave the screen, design units: past the legend
/// and a notch under its page, and until its shadow has left too.
const UNDER: f64 = 240.0;

/// How near a row and its keys come to each other, design units, before the list between them blurs. The
/// blur is whole where they stand.
const NEAR: f64 = 160.0;

/// The row that keys are for, lifted out of its list to stand over them, as wide as their tray. It goes
/// back there as they leave.
#[component]
pub(super) fn Lifted(row: RowSpec, width: f64, #[props(default)] dots: bool) -> Element {
    let there = Absent {
        opacity: 1.0,
        ..Absent::FADED
    };
    rsx! {
        column { height: SLOT_GAP }
        row { fill: true, gap: TRAY_SIDE,
            column {}
            column { grow: true, least: 0.0, center: true,
                paint {
                    id: "lifted",
                    fill: true,
                    max_width: width,
                    lifts: row.id.clone(),
                    painter: Painted::new(Aloft(drawing(row, dots))),
                    enter: Enter::From(there),
                    exit: there,
                }
            }
            column {}
        }
        column { height: SLOT_GAP }
    }
}

/// A row of a list on its way to the keys and over them: as it is in the list in focus, and on a blur
/// of what it passes. The blur runs on under the space to the keys and under their round corners.
#[derive(PartialEq)]
struct Aloft(Line);

impl Painter for Aloft {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        self.0.measure(fonts, k, width)
    }

    fn reads_clock(&self, reduced: bool) -> bool {
        self.0.reads_clock(reduced)
    }

    fn ground(&self, canvas: &Canvas, ui: &Frame, rect: Rect, k: f64, look: &Look) {
        if let Some(far) = look.to_sheet {
            let share = 1.0 - (f64::from(far) / k - SLOT_GAP) / NEAR;
            let [row, keys] = [corner::BLOCK, corner::CARD].map(|round| (round * k) as f32);
            let (top, foot) = (rect.bottom - row, rect.bottom + far + keys);
            let gap = Rect::new(rect.left, top, rect.right, foot);
            surface::under_row(canvas, ui, gap, 0.0, share.clamp(0.0, 1.0), k);
        }
        // The blur covers the words that lie there.
        #[cfg(test)]
        crate::textprobe::layer();
        surface::under_row(canvas, ui, rect, corner::BLOCK, 1.0, k);
        plate_on(canvas, ui, rect, corner::BLOCK, 1.0, k);
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        self.0.paint(canvas, ui, fonts, rect, k, look);
    }
}

/// How high the card of keys is where a key is `key` high, design units. `buttons`: it has the keyboard
/// row. What a page has over the keys is not in it.
pub(crate) fn keys_h(layer: Layer, pc: bool, buttons: bool, key: f64) -> f64 {
    let n = (key_rows(layer, pc).len() + usize::from(buttons)) as f64;
    n * key + (n - 1.0) * layer.lay().2 + 2.0 * TRAY_PAD
}

/// The keyboard and the field's row over it, last in the screen's column and under its list. It
/// draws nothing while no field is open or the device's own keyboard types. Where no row has the
/// caret, as over a stream, it is the keys alone.
#[component]
pub(crate) fn Keyboard(
    /// The rows of the screen's [`List`](super::List). The field's is the one with the caret, and it
    /// has an id.
    rows: Vec<RowSpec>,
    typing: Option<Typing>,
    /// It is a card of its page's column, as wide as its keys, and comes and goes with that.
    #[props(default)]
    card: bool,
    /// Over a stream: it stands at the head of the screen, where its column has it.
    #[props(default)]
    head: bool,
    /// The keyboard row, over a stream alone. With no button it takes no room.
    #[props(default)]
    buttons: Vec<RowButton>,
    ontyped: EventHandler<Typed>,
    /// How high the children are, design units. They stand on the tray over the keys.
    over: Option<f64>,
    children: Element,
) -> Element {
    let mut last = use_signal(|| None);
    let mut keyed = use_signal(Keyed::default);
    let dots = rows.iter().any(|row| row.dot);
    let row = rows.into_iter().find(|r| r.caret);
    let Some(typing) = typing.filter(|t| !t.system) else {
        return rsx! {};
    };
    let pc = typing.pc;
    let now = match typing.pad {
        true => Keyed {
            layer: Layer::Pad,
            ..Keyed::default()
        },
        false => keyed(),
    };
    let Keyed { shift, layer, .. } = now;
    let keys = key_rows(layer, pc);
    let (width, key_h, gap) = layer.lay();
    // On a letter, and not on a digit.
    let first = (usize::from(layer != Layer::Pad), 0);
    let place = match (card, row.is_some() || over.is_some()) {
        (true, _) => Where::Page,
        (false, true) => Where::Screen,
        (false, false) => Where::Stream,
    };
    // `peek`: a step from key to key runs no component.
    let on = last.peek().unwrap_or(first);
    let over = over.map_or(0.0, |high| high + gap);
    let buttons = if pc { buttons } else { Vec::new() };
    let in_line = buttons.len();
    let high = |key: f64| keys_h(layer, pc, in_line > 0, key) + over;
    rsx! {
        if let Some(row) = row {
            Lifted { row, width, dots }
        }
        Tray {
            height: high(key_h),
            least: high(key_h * FIT_FLOOR),
            width,
            gap,
            place,
            head,
            ondelete: move |_| {
                ontyped.call(match pc {
                    true => keyed.write().strike(Key::Backspace, pc),
                    false => Typed::Delete,
                });
            },
            ondone: move |_| ontyped.call(Typed::Done),
            onclose: move |_| {
                // A modifier waits for its key no longer than the keyboard is up.
                if now.latched != Chord::default() {
                    keyed.write().latched = Chord::default();
                }
                ontyped.call(Typed::Close);
            },
            {children}
            if in_line > 0 {
                // It scrolls only as far as focus needs: a button that was tapped is still under the
                // finger for a second tap.
                scroll { sideways: true, height: key_h, least: key_h * FIT_FLOOR, gap, follow: Follow::AsNeeded,
                    for (i, button) in buttons.into_iter().enumerate() {
                        paint {
                            key: "{i}",
                            id: button_id(i),
                            focusable: layer.corner(),
                            flush: true,
                            label: button.name.clone(),
                            painter: Painted::new(ButtonFace { lit: now.lights_button(&button), button: button.clone() }),
                            // A key of the host is held by a finger that stays, as the keys under it are.
                            onpointer: {
                                let holds = matches!({ now }.press(&button), Typed::Chord(_));
                                move |e: Event<Touched>| {
                                    if holds && e.data().kind == PointerKind::LongPress {
                                        e.prevent_default();
                                    }
                                }
                            },
                            onmove: move |e: Event<MenuDir>| {
                                if *e.data() == MenuDir::Down {
                                    ontyped.call(nearest(keys[0].len(), |c| key_id(0, c)));
                                }
                            },
                            onactivate: move |_| {
                                let mut next = now;
                                let asks = next.press(&button);
                                keyed.set(next);
                                ontyped.call(asks);
                            },
                        }
                    }
                }
            }
            for (r, row) in keys.iter().enumerate() {
                row { key: "{r}", height: key_h, least: key_h * FIT_FLOOR, gap, line: true,
                    for (c, key) in row.iter().copied().enumerate() {
                        paint {
                            key: "{c}",
                            id: key_id(r, c),
                            grow: layer.key_w(key, pc).is_none(),
                            width: layer.key_w(key, pc),
                            least: 0.0,
                            focusable: layer.corner(),
                            // The rim inside a filled key's edge would not show.
                            flush: !layer.fills(key),
                            autofocus: (r, c) == on,
                            label: key.says(shift),
                            painter: Painted::new(Face { key, shift, layer, lit: now.lights(key) }),
                            onfocus: move |_| last.set(Some((r, c))),
                            // A finger that stays holds a key of the host down. On any other key its
                            // lift is a tap.
                            onpointer: move |e: Event<Touched>| {
                                let held = e.data().kind == PointerKind::LongPress;
                                let mut next = now;
                                if held && matches!(next.strike(key, pc), Typed::Chord(_)) {
                                    e.prevent_default();
                                }
                            },
                            onactivate: move |_| {
                                let mut next = now;
                                let asks = next.strike(key, pc);
                                if !typing.pad {
                                    keyed.set(next);
                                }
                                // A row of the next layer may end before this key. The pulse is
                                // the last message's, and that is the key's.
                                let end = key_rows(next.layer, pc)[r].len() - 1;
                                if c > end {
                                    ontyped.call(Typed::Go(Focus::On(key_id(r, end))));
                                }
                                ontyped.call(asks);
                            },
                            onmove: move |e: Event<MenuDir>| {
                                let to = match *e.data() {
                                    MenuDir::Up if r > 0 => r - 1,
                                    MenuDir::Up if in_line > 0 => {
                                        return ontyped.call(nearest(in_line, button_id));
                                    }
                                    MenuDir::Down if r + 1 < keys.len() => r + 1,
                                    _ => return,
                                };
                                let c = layer.across(pc, &keys[r], c, &keys[to]);
                                ontyped.call(Typed::Go(Focus::On(key_id(to, c))));
                            },
                        }
                    }
                }
            }
        }
    }
}

/// What finds a key: its place, so the one under focus stays where it is as the layers swap.
fn key_id(row: usize, col: usize) -> String {
    format!("key {row} {col}")
}

/// What finds a button of the keyboard row.
fn button_id(i: usize) -> String {
    format!("button {i}")
}

/// A step between the keyboard row and the digits, whose widths differ: to the nearest of the `n`
/// targets there, which `id` names.
fn nearest(n: usize, id: impl Fn(usize) -> String) -> Typed {
    let of: Vec<String> = (0..n).map(id).collect();
    Typed::Go(Focus::Nearest {
        or: of[0].clone(),
        of,
    })
}

/// Where a card of keys stands, which says what it is made of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Where {
    /// It rises from the foot of a screen and covers what lies there.
    Screen,
    /// The same over a stream's picture.
    Stream,
    /// It has a place of its own on a page, as a list's card does.
    Page,
}

/// A tray at the foot of its screen, which rises from under it and goes back there, or at the `head`,
/// where it comes from over it. Over a stream it glides from the one to the other. It is `height` high,
/// and where that is too much down to `least`. The keys stand in rows on it, `gap` apart.
#[component]
pub(super) fn Tray(
    height: f64,
    least: f64,
    width: f64,
    gap: f64,
    place: Where,
    #[props(default)] head: bool,
    /// The pad's Delete, Done and Back. A press outside of the tray is a Back too.
    ondelete: Option<EventHandler<()>>,
    ondone: EventHandler<()>,
    onclose: EventHandler<()>,
    /// A press on the tray that is on no key. Without it such a press does nothing.
    onbeside: Option<EventHandler<()>>,
    children: Element,
) -> Element {
    let page = place == Where::Page;
    let under = match page {
        true => Absent::FADED,
        false => Absent {
            y: (height + UNDER) * if head { -1.0 } else { 1.0 },
            opacity: 1.0,
            ..Absent::FADED
        },
    };
    rsx! {
        row {
            fill: true,
            height,
            least,
            gap: if page { 0.0 } else { TRAY_SIDE },
            glides: place == Where::Stream,
            column {}
            column { grow: true, least: 0.0, center: !page,
                column {
                    modal: true,
                    fill: true,
                    grow: true,
                    max_width: width,
                    padding: TRAY_PAD,
                    enter: Enter::From(under),
                    exit: under,
                    onsecondary: move |_| ondone.call(()),
                    ontertiary: move |_| ondelete.iter().for_each(|f| f.call(())),
                    onback: move |_| onclose.call(()),
                    paint {
                        pin: Pin { x: Align::Fill, y: Align::Fill, air: 0.0 },
                        painter: Painted::new(Plate(place)),
                        // The keys lie over it: it hears of none of theirs.
                        onpointer: move |e: Event<Touched>| {
                            let press = e.data().kind == PointerKind::Press;
                            onbeside.iter().filter(|_| press).for_each(|f| f.call(()));
                        },
                    }
                    // The focus plate shows over the tray's own.
                    column { grow: true, least: 0.0, dark: !page,
                        scroll { grow: true, still: true, gap, {children} }
                    }
                }
            }
            column {}
        }
    }
}

/// The plate the keys stand on.
#[derive(PartialEq)]
struct Plate(Where);

impl Painter for Plate {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        // Over a screen it covers that one's text.
        #[cfg(test)]
        if self.0 != Where::Page {
            crate::textprobe::layer();
        }
        let surface = match self.0 {
            Where::Screen => surface::sheet,
            Where::Stream => surface::neutral,
            Where::Page => surface::rest,
        };
        surface(canvas, ui, rect, corner::CARD, k);
    }
}

/// A key of the keyboard: what it types, as Shift and the layer have it now, and whether it is on.
#[derive(PartialEq)]
struct Face {
    key: Key,
    shift: Shift,
    layer: Layer,
    lit: bool,
}

impl Painter for Face {
    /// It fills what its row gives it.
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let keys = (self.shift, self.layer, self.lit);
        let corner = (self.layer.corner() * k) as f32;
        draw_key(canvas, ui, fonts, self.key, keys, rect, corner, k);
    }
}

/// A button of the keyboard row, and whether it is on.
#[derive(PartialEq)]
struct ButtonFace {
    button: RowButton,
    lit: bool,
}

impl Painter for ButtonFace {
    /// As wide as its name needs. It takes the height of its line.
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        (row_button_w(fonts, &self.button, k) as f32, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        draw_row_button(canvas, ui, fonts, &self.button, self.lit, rect, k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: Chord = Chord {
        ctrl: true,
        alt: false,
        shift: false,
        win: false,
        key: None,
    };

    fn named(name: &'static str) -> Option<ChordKey> {
        Some(ChordKey::Named(name))
    }

    /// What each of `keys` does, for the host of a stream.
    fn strikes(keyed: &mut Keyed, keys: &[Key]) -> Vec<Typed> {
        keys.iter().map(|key| keyed.strike(*key, true)).collect()
    }

    #[test]
    fn shift_arms_then_locks_then_goes_off() {
        let (mut keyed, a) = (Keyed::default(), Key::Char('a'));
        assert_eq!(keyed.strike(Key::Shift, false), Typed::Modifier);
        assert_eq!(keyed.shift, Shift::Armed);
        let typed = [a, a].map(|key| keyed.strike(key, false));
        assert_eq!(typed, ['A', 'a'].map(Typed::Key), "one capital");

        for _ in 0..2 {
            keyed.strike(Key::Shift, false);
        }
        let all = [a, Key::Char('ß'), Key::Char('1'), a];
        let typed = all.map(|key| keyed.strike(key, false));
        assert_eq!(typed, ['A', 'ß', '1', 'A'].map(Typed::Key), "caps lock");
        keyed.strike(Key::Shift, false);
        assert_eq!(keyed.strike(a, false), Typed::Key('a'));
    }

    /// Only an armed Shift is a key that is down on the host: under caps lock Tab stays Tab.
    #[test]
    fn caps_lock_is_no_shift_for_a_key() {
        let chord = |chord: Chord, shift, key| {
            Typed::Chord(Chord {
                shift,
                key,
                ..chord
            })
        };
        let (plain, c) = (Chord::default(), Some(ChordKey::Char('c')));
        let mut keyed = Keyed::default();
        let typed = strikes(&mut keyed, &[Key::Shift, Key::Named("tab")]);
        assert_eq!(typed[1], chord(plain, true, named("tab")), "Shift and Tab");
        assert_eq!(keyed.shift, Shift::Off);

        strikes(&mut keyed, &[Key::Shift, Key::Shift]);
        let keys = [Key::Named("tab"), Key::Enter, Key::Backspace];
        let want = ["tab", "enter", "backspace"].map(|n| chord(plain, false, named(n)));
        assert_eq!(strikes(&mut keyed, &keys), want);
        let typed = strikes(
            &mut keyed,
            &[Key::Ctrl, Key::Char('c'), Key::Ctrl, Key::Ctrl],
        );
        assert_eq!(typed[1], chord(CTRL, false, c));
        assert_eq!(typed[3], chord(CTRL, false, None), "the tap of Ctrl");
        assert_eq!(keyed.strike(Key::Char('c'), true), Typed::Key('C'));
        assert_eq!(keyed.shift, Shift::Locked, "it stays on");
    }

    #[test]
    fn a_swap_of_the_layers_keeps_an_armed_shift_and_a_latched_modifier() {
        let mut keyed = Keyed::default();
        let swaps = [Key::Shift, Key::Ctrl, Key::Layer(Layer::Keys), Key::Accents];
        let quiet = strikes(&mut keyed, &swaps);
        assert!(quiet.iter().all(|t| *t == Typed::Modifier));
        let left = Chord {
            shift: true,
            key: named("left"),
            ..CTRL
        };
        let struck = strikes(&mut keyed, &[Key::Named("left"), Key::Named("left")]);
        let plain = Chord {
            key: named("left"),
            ..Chord::default()
        };
        assert_eq!(struck, [left, plain].map(Typed::Chord), "both are spent");
    }

    /// The accents show for one character, and from any layer.
    #[test]
    fn the_accents_give_way_after_one_character() {
        for from in [Layer::Letters, Layer::Symbols, Layer::Keys] {
            let mut keyed = Keyed {
                layer: from,
                ..Keyed::default()
            };
            keyed.strike(Key::Accents, true);
            assert!(keyed.layer == Layer::Accents && keyed.lights(Key::Accents));
            assert_eq!(keyed.strike(Key::Char('é'), true), Typed::Key('é'));
            assert_eq!(keyed.layer, Layer::Letters);
        }
        let mut keyed = Keyed::default();
        for (key, layer) in [
            (Key::Accents, Layer::Accents),
            (Key::Shift, Layer::Accents),
            (Key::Backspace, Layer::Accents),
            (Key::Accents, Layer::Letters),
        ] {
            keyed.strike(key, true);
            assert_eq!(keyed.layer, layer, "{key:?}");
        }
    }

    #[test]
    fn a_latched_modifier_goes_with_the_next_key() {
        let mut keyed = Keyed::default();
        assert_eq!(strikes(&mut keyed, &[Key::Ctrl]), [Typed::Modifier]);
        assert!(keyed.lights(Key::Ctrl) && !keyed.lights(Key::Alt));
        let c = Chord {
            key: Some(ChordKey::Char('c')),
            ..CTRL
        };
        let typed = strikes(&mut keyed, &[Key::Char('c'), Key::Char('c')]);
        assert_eq!(typed, [Typed::Chord(c), Typed::Key('c')]);

        let space = Chord {
            alt: true,
            key: Some(ChordKey::Char(' ')),
            ..CTRL
        };
        let typed = strikes(&mut keyed, &[Key::Ctrl, Key::Alt, Key::Space, Key::Space]);
        let quiet = [Typed::Modifier, Typed::Modifier];
        assert_eq!(typed[..2], quiet);
        assert_eq!(typed[2..], [Typed::Chord(space), Typed::Key(' ')]);
    }

    #[test]
    fn a_latched_modifier_pressed_again_is_its_own_tap() {
        let mut keyed = Keyed::default();
        let win = Chord {
            ctrl: false,
            win: true,
            ..CTRL
        };
        let typed = strikes(&mut keyed, &[Key::Win, Key::Win]);
        assert_eq!(typed, [Typed::Modifier, Typed::Chord(win)]);
        let typed = strikes(&mut keyed, &[Key::Ctrl, Key::Win, Key::Win]);
        assert_eq!(typed[2], Typed::Chord(win));
        assert!(keyed.lights(Key::Ctrl), "another one still waits");
    }

    /// The keyboard row and the keys have one Shift and one Ctrl. A key combination spends what waits, and
    /// no other quick action does.
    #[test]
    fn the_keyboard_row_shares_the_modifiers() {
        let button = |does| RowButton {
            does,
            name: String::new(),
            sign: None,
            off: false,
            armed: false,
        };
        let [ctrl, f5] = [Key::Ctrl, Key::Named("f5")].map(|key| button(Does::Key(key)));
        let combo = SlotId::Shortcut("s1".into());
        let [stats, lock] = [&SlotId::Stats, &combo].map(|slot| button(Does::Action(slot.clone())));
        let mut keyed = Keyed::default();
        assert_eq!(keyed.press(&ctrl), Typed::Modifier);
        assert!(keyed.lights(Key::Ctrl) && keyed.lights_button(&ctrl));
        assert!(!keyed.lights_button(&f5));
        let typed = Typed::Action(SlotId::Stats, Chord::default());
        assert_eq!(keyed.press(&stats), typed);
        assert!(keyed.lights_button(&ctrl), "it waits for a key");
        let chord = Chord {
            key: named("f5"),
            ..CTRL
        };
        assert_eq!(keyed.press(&f5), Typed::Chord(chord));

        keyed.strike(Key::Ctrl, true);
        let off = RowButton {
            off: true,
            ..lock.clone()
        };
        let typed = Typed::Action(combo.clone(), Chord::default());
        assert_eq!(keyed.press(&off), typed);
        assert_eq!(keyed.press(&lock), Typed::Action(combo.clone(), CTRL));
        assert!(!keyed.lights_button(&ctrl));
        let armed = RowButton {
            armed: true,
            ..stats
        };
        assert!(keyed.lights_button(&armed));
    }

    /// In a field they are what they were: no key of them goes anywhere but into the text.
    #[test]
    fn delete_and_done_are_keys_of_the_host_over_a_stream_alone() {
        let mut keyed = Keyed::default();
        assert_eq!(keyed.strike(Key::Backspace, false), Typed::Delete);
        assert_eq!(keyed.strike(Key::Done, false), Typed::Done);
        let keys = [(Key::Backspace, "backspace"), (Key::Enter, "enter")];
        for (key, name) in keys {
            let chord = Chord {
                key: named(name),
                ..Chord::default()
            };
            assert_eq!(keyed.strike(key, true), Typed::Chord(chord));
        }
    }
}
