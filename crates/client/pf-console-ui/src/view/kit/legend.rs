//! The [`Legend`]: what the buttons do on the page in front, at the screen's foot. A pointer has no
//! buttons, so for one it is a row of them: a press on a hint is its key.
//!
//! A row that has no room for all of its hints leaves some out: the map first, then the tabs, which show
//! at the top anyway, then the page's own from its last one. What the thing in focus takes, which a page
//! names first, and the way back always stand there, with the longer of the two cut at the worst. A hint
//! whose key the device does not have ([`GlyphStyle`]) takes no room.

use super::page::Area;
use super::rows::fitted;
use crate::glyphs::{caps, Cap, GlyphStyle, Hint, HintKey, PAIR_GAP, WORDS_GAP};
use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter};
use crate::theme::{panel, save_layer_alpha, Fonts, Frame, PanelStroke, Tone, Type, Width};
use crate::view::prelude::*;
use skia_safe::{Canvas, Color4f, Rect};

/// The capsule's height, and over it to the page, design units.
const HIGH: f64 = 48.0;
const AIR: f64 = 24.0;
/// Wide, and on a narrow screen: from the screen's side and its foot, from the capsule's ends to the
/// first key and the last word, and between two hints.
const LEFT: [f64; 2] = [28.0, 10.0];
const FOOT: [f64; 2] = [20.0, 14.0];
const PAD: [[f64; 2]; 2] = [[14.0, 18.0], [12.0, 14.0]];
const GAP: [f64; 2] = [20.0, 14.0];
/// The glass: the dark of the field at night, and white on a pale one. A page's words run on under it with
/// no blur between: at 0.80 a name there can still be read through the hints.
const GLASS: Color4f = Color4f::new(0.035, 0.024, 0.133, 0.88);
const GLASS_PALE: Color4f = Color4f::new(1.0, 1.0, 1.0, 0.88);

/// How far the top edge of the capsule is from the foot of a screen `width` design units wide.
pub(crate) fn legend_top(width: f64) -> f64 {
    let step = usize::from(Width::of(width) == Width::Narrow);
    FOOT[step] + HIGH
}

/// How far the middle of the capsule is from there.
pub(crate) fn legend_middle(width: f64) -> f64 {
    legend_top(width) - HIGH / 2.0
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
        column {
            fill: true,
            // Its height comes of its width, and is not a reason to run once more.
            onroom: move |e: Event<(f64, f64)>| {
                let w = e.data().0;
                if area.peek().w != w {
                    area.set(Area { w, h: 0.0 });
                }
            },
            if none {
                column { height: area().edge() }
            } else if area().known() {
                column { height: AIR }
                row {
                    column { width: LEFT[step] }
                    paint {
                        id: "legend",
                        crossfades: true,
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
            let keys: f64 = caps.iter().map(|c| c.wide(fonts, k)).sum();
            let words = keys + PAIR_GAP * (caps.len() - 1) as f64 + WORDS_GAP;
            let own = f64::from(fonts.at(Type::STRONG, k).measure(&hint.label)) / k;
            all.push(Placed {
                hint,
                i,
                caps,
                x: 0.0,
                words,
                end: words + own,
            });
        }
        let past = |all: &[Placed]| {
            let gaps = all.len().saturating_sub(1) as f64 * gap;
            left + all.iter().map(|p| p.end).sum::<f64>() + gaps + right - self.room
        };
        while past(&all) > 0.0 {
            let rest = all.iter().enumerate().skip(1);
            let rest = rest.filter(|(_, p)| p.hint.key != HintKey::Back);
            let order = |key| match key {
                HintKey::Menu => 2,
                HintKey::Shoulders => 1,
                _ => 0,
            };
            match rest.max_by_key(|(at, p)| (order(p.hint.key), *at)) {
                Some((at, _)) => drop(all.remove(at)),
                None => break,
            }
        }
        let over = past(&all).max(0.0);
        let longest = all.iter_mut().max_by(|a, b| a.end.total_cmp(&b.end));
        longest.into_iter().for_each(|p| p.end -= over);
        let mut x = left;
        for p in &mut all {
            (p.x, p.words, p.end) = (x, x + p.words, x + p.end);
            x = p.end + gap;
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
            let room = (placed.end - placed.words) * k;
            fitted(canvas, &words, label, at, cy, ui.ink(Tone::TEXT), room);
        }
        if shown < 1.0 {
            canvas.restore();
        }
    }
}
