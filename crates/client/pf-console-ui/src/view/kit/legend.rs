//! The [`Legend`]: what the buttons do on the page in front, at the screen's foot. A pointer has no
//! buttons, so for one it is a row of them: a press on a hint is its key.
//!
//! A row that has no room for all of its hints leaves the last ones out, so a page names its first
//! action first. A hint whose key the device does not have ([`GlyphStyle`]) takes no room.

use super::page::{take, Area};
use super::rows::mark;
use crate::glyphs::{button_name, GlyphStyle, Hint, HintKey};
use crate::icons::{self, Icon};
use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter};
use crate::theme::{
    panel, save_layer_alpha, stroke, Fonts, Frame, PanelStroke, Tone, Type, Width, HAIRLINE,
};
use crate::view::prelude::*;
use pf_client_core::lucide;
use skia_safe::{Canvas, Color4f, RRect, Rect};

/// The capsule's height, and over it to the page, design units.
const HIGH: f64 = 48.0;
const AIR: f64 = 24.0;
/// Wide, and on a narrow screen: from the screen's side and its foot, from the capsule's ends to the
/// first key and the last word, and between two hints.
const LEFT: [f64; 2] = [28.0, 10.0];
const FOOT: [f64; 2] = [20.0, 14.0];
const PAD: [[f64; 2]; 2] = [[14.0, 18.0], [12.0, 14.0]];
const GAP: [f64; 2] = [20.0, 14.0];
/// A key: its side and height, its sides to its words, and its corner where it holds more than one
/// letter.
const KEY: f64 = 22.0;
const KEY_PAD: f64 = 5.0;
const KEY_CORNER: f64 = 6.0;
const KEY_LINE: f32 = 0.55;
/// An icon on a key.
const KEY_ICON: f64 = 14.0;
/// Between the two keys of a pair, and from a key to its words.
const PAIR_GAP: f64 = 4.0;
const WORDS_GAP: f64 = 8.0;
/// The glass: the dark of the field at night, and white on a pale one.
const GLASS: Color4f = Color4f::new(0.035, 0.024, 0.133, 0.62);
const GLASS_PALE: Color4f = Color4f::new(1.0, 1.0, 1.0, 0.72);

/// The shapes on a PlayStation pad, as icons.
const CROSS: Icon = Icon(lucide::X);
const CIRCLE: Icon = Icon("M12 4a8 8 0 1 0 0 16a8 8 0 1 0 0 -16z");
const SQUARE: Icon = Icon("M5 5h14v14h-14z");
const TRIANGLE: Icon = Icon("M12 3.5l9.5 16h-19z");
const LEFT_RIGHT: Icon = Icon("M9 7l-5 5l5 5M15 7l5 5l-5 5");

/// What stands on one key.
enum Cap {
    Word(&'static str),
    Icon(Icon),
}

impl Cap {
    fn wide(&self, fonts: &Fonts, k: f64) -> f64 {
        match self {
            Cap::Word(word) => {
                let own = f64::from(fonts.at(Type::BADGE, k).measure(word)) / k;
                (own + 2.0 * KEY_PAD).max(KEY)
            }
            Cap::Icon(_) => KEY,
        }
    }

    /// Its left side is at `x` and its middle at `cy`, px.
    fn draw(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, x: f64, cy: f64, k: f64) {
        let (w, h) = (self.wide(fonts, k) * k, KEY * k);
        let at = Rect::from_xywh(x as f32, (cy - h / 2.0) as f32, w as f32, h as f32);
        let round = match self {
            Cap::Word(word) if word.chars().count() > 1 => KEY_CORNER,
            Cap::Word(_) | Cap::Icon(_) => KEY / 2.0,
        };
        let (round, line) = ((round * k) as f32, (HAIRLINE * k) as f32);
        let inside = at.with_inset((line / 2.0, line / 2.0));
        let edge = RRect::new_rect_xy(inside, round, round);
        canvas.draw_rrect(edge, &stroke(ui.fg(KEY_LINE), line));
        let ink = ui.ink(Tone::TEXT);
        match self {
            Cap::Word(word) => {
                let style = fonts.at(Type::BADGE, k);
                style.mid_centered(canvas, word, x + w / 2.0, cy, ink);
            }
            Cap::Icon(icon) => {
                let inset = (KEY - KEY_ICON) / 2.0 * k;
                mark(canvas, *icon, x + inset, cy, KEY_ICON, k, ink);
            }
        }
    }
}

/// The keys that `key` is on a device of this `style`: none where it has no such key.
fn caps(key: HintKey, style: GlyphStyle) -> Vec<Cap> {
    use GlyphStyle::{Keyboard, Remote, Shapes};
    let icon = |icon| vec![Cap::Icon(icon)];
    match (key, style) {
        (HintKey::Secondary | HintKey::Tertiary | HintKey::Menu, Remote) => Vec::new(),
        (HintKey::Up, _) | (HintKey::Shoulders, Remote) => icon(icons::CHEVRON_UP),
        (HintKey::Down, _) => icon(icons::CHEVRON_DOWN),
        (HintKey::Adjust, _) => icon(LEFT_RIGHT),
        (HintKey::Menu, _) => icon(icons::MENU),
        (HintKey::Back, Remote) => icon(icons::CORNER_DOWN_LEFT),
        (HintKey::Confirm, Shapes) => icon(CROSS),
        (HintKey::Back, Shapes) => icon(CIRCLE),
        (HintKey::Tertiary, Shapes) => icon(SQUARE),
        (HintKey::Secondary, Shapes) => icon(TRIANGLE),
        (HintKey::Shoulders, style) if style != Keyboard => {
            vec![Cap::Word("L1"), Cap::Word("R1")]
        }
        _ => vec![Cap::Word(button_name(key, style))],
    }
}

/// The capsule with the hints, in the band under a page. Without one that shows it leaves the page's
/// margin there, and nothing is drawn.
#[component]
pub(crate) fn Legend(
    hints: Vec<Hint>,
    /// How the device in hand calls its buttons ([`Frame::glyphs`]).
    #[props(default = GlyphStyle::Letters)]
    glyphs: GlyphStyle,
    /// It stands where a toast does, and leaves for one ([`Frame::foot`]).
    #[props(default)]
    yields: bool,
    /// A press on a hint.
    onhint: Option<EventHandler<HintKey>>,
) -> Element {
    let mut area = use_signal(Area::default);
    let narrow = area().width() == Width::Narrow;
    let step = usize::from(narrow);
    let keys: Vec<HintKey> = hints.iter().map(|h| h.key).collect();
    let none = keys.iter().all(|key| caps(*key, glyphs).is_empty());
    let room = area().w - 2.0 * LEFT[step];
    let row = Row {
        hints,
        glyphs,
        narrow,
        room,
        yields,
    };
    rsx! {
        column { fill: true, onroom: move |e| take(&mut area, &e),
            if none {
                column { height: area().edge() }
            } else if area().known() {
                column { height: AIR }
                row {
                    column { width: LEFT[step] }
                    paint {
                        id: "legend",
                        painter: Painted::new(row),
                        onpointer: move |e: Event<Touched>| {
                            let on = e.data().part.filter(|_| e.data().kind == PointerKind::Press);
                            if let Some((i, f)) = on.zip(onhint) {
                                f.call(keys[i]);
                            }
                        },
                    }
                }
                column { height: FOOT[step] }
            }
        }
    }
}

#[derive(PartialEq)]
struct Row {
    hints: Vec<Hint>,
    glyphs: GlyphStyle,
    narrow: bool,
    /// The most the capsule takes, design units.
    room: f64,
    yields: bool,
}

/// One hint in its place: where its first key, its words and its end are, from the capsule's side,
/// design units.
struct Placed<'a> {
    hint: &'a Hint,
    i: usize,
    caps: Vec<Cap>,
    x: f64,
    words: f64,
    end: f64,
}

impl Row {
    /// The hints that have room, in their places.
    fn placed(&self, fonts: &Fonts, k: f64) -> Vec<Placed<'_>> {
        let step = usize::from(self.narrow);
        let ([left, right], gap) = (PAD[step], GAP[step]);
        let mut all: Vec<Placed> = Vec::new();
        for (i, hint) in self.hints.iter().enumerate() {
            let caps = caps(hint.key, self.glyphs);
            if caps.is_empty() {
                continue;
            }
            let x = all.last().map_or(left, |before| before.end + gap);
            let keys: f64 = caps.iter().map(|c| c.wide(fonts, k)).sum();
            let words = x + keys + PAIR_GAP * (caps.len() - 1) as f64 + WORDS_GAP;
            let own = f64::from(fonts.at(Type::STRONG, k).measure(&hint.label)) / k;
            let end = words + own;
            if !all.is_empty() && end + right > self.room {
                break;
            }
            let placed = Placed {
                hint,
                i,
                caps,
                x,
                words,
                end,
            };
            all.push(placed);
        }
        all
    }
}

impl Painter for Row {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let end = self.placed(fonts, k).last().map_or(0.0, |last| last.end);
        let right = PAD[usize::from(self.narrow)][1];
        ((end + right) as f32, HIGH as f32)
    }

    /// One for each hint, empty for one that is not drawn. Each reaches half the way to the next.
    fn parts(&self, fonts: &Fonts, k: f64, _: (f64, f64), _: &Look) -> Vec<Rect> {
        let by = GAP[usize::from(self.narrow)] / 2.0;
        let mut parts = vec![Rect::new_empty(); self.hints.len()];
        for Placed { i, x, end, .. } in self.placed(fonts, k) {
            let (left, right) = ((x - by) as f32, (end + by) as f32);
            parts[i] = Rect::from_ltrb(left, 0.0, right, HIGH as f32);
        }
        parts
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let shown = if self.yields { ui.foot } else { 1.0 };
        if shown < 0.001 {
            return;
        }
        if shown < 1.0 {
            save_layer_alpha(canvas, None, shown);
        }
        let glass = match ui.ink.scrim.r > 0.5 {
            true => GLASS_PALE,
            false => GLASS,
        };
        let glass = Color4f {
            a: glass.a * ui.opacity,
            ..glass
        };
        let round = (HIGH / 2.0) as f32;
        let line = PanelStroke::FLOAT;
        panel(canvas, ui, rect, round, Some(glass), line, k as f32);
        let (left, cy) = (f64::from(look.room.left), f64::from(rect.center_y()));
        let words = fonts.at(Type::STRONG, k);
        for placed in self.placed(fonts, k) {
            let mut x = left + placed.x * k;
            for cap in &placed.caps {
                cap.draw(canvas, ui, fonts, x, cy, k);
                x += (cap.wide(fonts, k) + PAIR_GAP) * k;
            }
            let (label, at) = (&placed.hint.label, left + placed.words * k);
            words.mid(canvas, label, at, cy, ui.ink(Tone::TEXT));
        }
        if shown < 1.0 {
            canvas.restore();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyphs::hint_row_size;

    /// A key has something on it exactly where today's row of hints has a glyph for it.
    #[test]
    fn every_device_has_the_keys_that_it_has() {
        let fonts = crate::theme::test_fonts(&[]);
        let keys = [
            HintKey::Confirm,
            HintKey::Back,
            HintKey::Secondary,
            HintKey::Tertiary,
            HintKey::Shoulders,
            HintKey::Adjust,
            HintKey::Up,
            HintKey::Down,
            HintKey::Menu,
            HintKey::Key("Tab"),
        ];
        for style in [
            GlyphStyle::Letters,
            GlyphStyle::Shapes,
            GlyphStyle::Nintendo,
            GlyphStyle::Keyboard,
            GlyphStyle::Remote,
        ] {
            for key in keys {
                let all = caps(key, style);
                let there = hint_row_size(&fonts, &[Hint::new(key, "")], style, 1.0).0 > 0.0;
                assert_eq!(!all.is_empty(), there, "{key:?} on {style:?}");
                let empty = |c: &Cap| matches!(c, Cap::Word(""));
                assert!(!all.iter().any(empty), "{key:?} on {style:?}");
            }
        }
    }
}
