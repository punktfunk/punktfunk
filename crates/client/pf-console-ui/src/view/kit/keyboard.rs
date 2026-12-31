//! The keyboard of an open text field: one card of keys. For a field in a list it is a tray at the
//! foot of the screen, and the field's row leaves its place in the list for the one over the tray.
//! On a page that is about typing it is a card in the page's own column, under its
//! [`Field`](super::Field).
//!
//! It is a [`modal`](crate::render::Attr::Modal) node: what lies over it has no input until it is gone.
//! Focus is on a key. The tree hands it back to the field's row once the keyboard closes.
//!
//! The key that had focus last, the layer and Shift are the keyboard's own. It keeps them for as long
//! as its screen stands, and the next field to open there finds them so.

use super::cards::drawing;
use super::rows::Line;
use super::typing::{Typed, Typing};
use crate::pointer::PointerKind;
use crate::render::{plate_on, Look, Painted, Painter};
use crate::theme::{corner, surface, Fonts, Frame};
use crate::view::prelude::*;
use crate::widgets::{across, draw_key, key_rows};
use crate::widgets::{Key, Layer, RowSpec, FIT_FLOOR, TRAY_PAD, TRAY_SIDE};
use pf_client_core::menu_nav::MenuDir;
use skia_safe::{Canvas, Rect};

/// Between the list and the tray, and over and under a field's row there.
pub(super) const SLOT_GAP: f64 = 12.0;

/// What a key of the keyboard asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum KeyMsg {
    /// Shift, or the key that swaps the layers.
    None,
    Type(char),
    Backspace,
    Done,
}

/// Whether Shift is armed, and which keys show.
#[derive(Clone, Copy, Default)]
pub struct Keyed {
    shift: bool,
    layer: Layer,
}

impl Keyed {
    /// What pressing `key` asks for. Shift arms one capital, and any typed key spends it. The layer key
    /// swaps the rows.
    fn strike(&mut self, key: Key) -> KeyMsg {
        let armed = std::mem::take(&mut self.shift);
        match key {
            Key::Char(c) if armed => return KeyMsg::Type(c.to_ascii_uppercase()),
            Key::Char(c) => return KeyMsg::Type(c),
            Key::Space => return KeyMsg::Type(' '),
            Key::Backspace => return KeyMsg::Backspace,
            Key::Done => return KeyMsg::Done,
            Key::Shift => self.shift = !armed,
            Key::Layer => {
                self.layer = match self.layer {
                    Layer::Letters => Layer::Symbols,
                    Layer::Symbols => Layer::Letters,
                    Layer::Pad => Layer::Pad,
                }
            }
        }
        KeyMsg::None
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
    let now = match typing.pad {
        true => Keyed {
            shift: false,
            layer: Layer::Pad,
        },
        false => keyed(),
    };
    let Keyed { shift, layer } = now;
    let keys = key_rows(layer);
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
    let head = over.map_or(0.0, |high| high + gap);
    let high = |key: f64| {
        let n = keys.len() as f64;
        n * key + (n - 1.0) * gap + 2.0 * TRAY_PAD + head
    };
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
            ondelete: move |_| ontyped.call(Typed::Delete),
            ondone: move |_| ontyped.call(Typed::Done),
            onclose: move |_| ontyped.call(Typed::Close),
            {children}
            for (r, row) in keys.iter().enumerate() {
                row { key: "{r}", height: key_h, least: key_h * FIT_FLOOR, gap, line: true,
                    for (c, key) in row.iter().copied().enumerate() {
                        paint {
                            key: "{c}",
                            id: key_id(r, c),
                            grow: layer.key_w(key).is_none(),
                            width: layer.key_w(key),
                            least: 0.0,
                            focusable: layer.corner(),
                            // The rim inside a filled key's edge would not show.
                            flush: !layer.fills(key),
                            autofocus: (r, c) == on,
                            label: key.says(shift, layer),
                            painter: Painted::new(Face { key, shift, layer }),
                            onfocus: move |_| last.set(Some((r, c))),
                            onactivate: move |_| {
                                let mut next = now;
                                let asks = next.strike(key);
                                if !typing.pad {
                                    keyed.set(next);
                                }
                                ontyped.call(match asks {
                                    KeyMsg::Type(c) => Typed::Key(c),
                                    KeyMsg::Backspace => Typed::Delete,
                                    KeyMsg::Done => Typed::Done,
                                    KeyMsg::None => Typed::Modifier,
                                });
                            },
                            onmove: move |e: Event<MenuDir>| {
                                let to = match *e.data() {
                                    MenuDir::Up => r.checked_sub(1),
                                    MenuDir::Down => Some(r + 1),
                                    _ => None,
                                };
                                let to = to.and_then(|to| Some((to, keys.get(to)?.len())));
                                if let Some((to, len)) = to {
                                    let c = across(c, keys[r].len(), len);
                                    ontyped.call(Typed::Go(key_id(to, c)));
                                }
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

/// A tray at the foot of its screen, which rises from under it and goes back there. It is `height`
/// high, and where that is too much down to `least`. The keys stand in rows on it, `gap` apart.
#[component]
pub(super) fn Tray(
    height: f64,
    least: f64,
    width: f64,
    gap: f64,
    place: Where,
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
            y: height + UNDER,
            opacity: 1.0,
            ..Absent::FADED
        },
    };
    rsx! {
        row { fill: true, height, least, gap: if page { 0.0 } else { TRAY_SIDE },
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

/// A key of the keyboard: what it types, as Shift and the layer have it now.
#[derive(PartialEq)]
struct Face {
    key: Key,
    shift: bool,
    layer: Layer,
}

impl Painter for Face {
    /// It fills what its row gives it.
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (keys, corner) = ((self.shift, self.layer), (self.layer.corner() * k) as f32);
        draw_key(canvas, ui, fonts, self.key, keys, rect, corner, k);
    }
}
