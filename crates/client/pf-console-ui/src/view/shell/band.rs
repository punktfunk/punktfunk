//! The band over a screen: the console's tabs over a root, a screen's title over any other, and the
//! chip of the controllers beside them.

use super::Hit;
use crate::icons::Icon;
use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter, ScopeKey};
use crate::shell::{Tab, TABS};
use crate::theme::{space, Fonts, Frame, Tone, Type, HALF_CAP, W};
use crate::view::kit::{self, Pill};
use crate::view::prelude::*;
use crate::widgets::{self, tag, text_tab, Size, Tag, TAG_ON_CARD};
use pf_client_core::menu_nav::PadBattery;
use skia_safe::{Canvas, Rect};

/// The tab strip's top and height, design units.
pub(crate) const STRIP_TOP: f64 = 32.0;
pub(crate) const STRIP_H: f64 = 36.0;
/// A tab takes a press this far over and under it too: 44 high, as every small target.
const TAB_REACH: f64 = 4.0;
/// A root tab's label: larger than a section tab's, as a place is to a part of one.
pub(crate) const ROOT_TAB: Type = Type {
    size: 20.0,
    weight: W::Bold,
};
/// A root tab's air on each side of its label, the gap to the next tab, and the corner of the
/// plate behind it, design units: a section tab's.
pub(crate) const TAB_PAD: f64 = 10.0;
pub(crate) const TAB_GAP: f64 = 4.0;
pub(crate) const TAB_CORNER: f64 = 10.0;
/// From the title's baseline to the baseline of the facts line under it, design units.
const TITLE_LINE_DROP: f64 = 22.0;
/// A title's top under the band's top, design units.
const TITLE_TOP: f64 = 18.0;

/// The console's tabs. The lengths are design units.
#[derive(Clone, PartialEq)]
pub(crate) struct Strip {
    /// The roots that they stand over.
    pub(crate) of: Vec<ScopeKey>,
    pub(crate) tab: Tab,
    /// Games has something to show.
    pub(crate) games: bool,
    /// The share of its air that the row keeps: 1, or less where it is short of room.
    pub(crate) air: f64,
    /// From the row's start to the first tab, and from the last one to its end.
    pub(crate) ends: (f64, f64),
    /// How far the row reaches into a cutout at its start.
    pub(crate) cutout: f64,
    /// What the row leaves free at its end, for the chip.
    pub(crate) clear: f64,
}

/// The tabs where a root's title would be, with the text of the first one on the title's margin. A row
/// that is wider than its room scrolls, to keep the current tab in view. Only that one takes focus: a
/// step along the strip is a step of the console's from tab to tab.
#[component]
pub(super) fn Tabs(strip: Strip) -> Element {
    let Strip {
        of,
        tab: on,
        games,
        air,
        ends,
        cutout,
        clear,
    } = strip;
    rsx! {
        column { pin: super::ALL, fades_as: FadesAs(of),
            column { height: STRIP_TOP - TAB_REACH }
            row {
                scroll {
                    grow: true,
                    sideways: true,
                    follow: Follow::Current,
                    bleed: cutout,
                    height: STRIP_H + 2.0 * TAB_REACH,
                    for (i, tab) in TABS.into_iter().enumerate() {
                        row { key: "{tab.id()}",
                            column { width: if i == 0 { cutout + ends.0 } else { TAB_GAP * air } }
                            column {
                                id: tab.id(),
                                onpointer: move |e: Event<Touched>| match e.data().kind {
                                    PointerKind::Press => send(Hit::Tab(tab)),
                                    _ => e.prevent_default(),
                                },
                                column { height: TAB_REACH }
                                paint {
                                    height: STRIP_H,
                                    focusable: (tab == on).then_some(TAB_CORNER),
                                    painter: Painted::new(Name {
                                        tab,
                                        on: tab == on,
                                        off: tab == Tab::Games && !games,
                                        pad: TAB_PAD * air,
                                    }),
                                }
                                column { height: TAB_REACH }
                            }
                        }
                    }
                    column { width: ends.1 }
                }
                column { width: clear }
            }
        }
    }
}

#[derive(PartialEq)]
struct Name {
    tab: Tab,
    on: bool,
    /// It has nothing to show.
    off: bool,
    pad: f64,
}

impl Painter for Name {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let words = f64::from(fonts.at(ROOT_TAB, k).measure(self.tab.name())) / k;
        ((words + 2.0 * self.pad) as f32, STRIP_H as f32)
    }

    /// A tab that either end of the row would cut is left out whole.
    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, _: Rect, k: f64, look: &Look) {
        let (at, pad) = (look.room, (self.pad * k) as f32);
        if at.left + pad < look.view.left - 0.5 || at.right - pad > look.view.right + 0.5 {
            return;
        }
        let ink = ui.ink(match (self.off, self.on) {
            (true, _) => Tone::OFF,
            (_, true) => Tone::FULL,
            _ => Tone::SECOND,
        });
        text_tab(canvas, fonts, self.tab.name(), at, ROOT_TAB.size * k, ink);
    }
}

/// One shape of the chip in the top right corner: the controller in use by its mark, its name and its
/// charge, or a tag for each player.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Chip {
    pub(crate) name: String,
    pub(crate) mark: Option<Icon>,
    pub(crate) battery: Option<PadBattery>,
    pub(crate) tags: Vec<Tag>,
}

impl Chip {
    /// Its width, px.
    pub(crate) fn wide(&self, fonts: &Fonts, k: f64) -> f64 {
        let pill = widgets::Pill::new(Size::Chip, widgets::Look::Float, &self.name);
        let lead = self.mark.map_or(widgets::Lead::None, |mark| {
            widgets::Lead::Mark(widgets::Mark::Pad(mark))
        });
        let trail = match self.battery {
            Some(charge) => widgets::Trail::Battery(charge),
            None if self.tags.is_empty() => widgets::Trail::None,
            None => widgets::Trail::Tags(&self.tags),
        };
        pill.lead(lead).trail(trail).measure(fonts, k)
    }
}

/// The chip in the shape that the screens `of` have beside their tabs or their title, `edge` from the
/// side, with its middle on the tabs'.
#[component]
pub(super) fn PadChip(of: Vec<ScopeKey>, chip: Chip, edge: f64) -> Element {
    let trail = match chip.battery {
        Some(charge) => Some(kit::Trail::Battery(charge)),
        None => (!chip.tags.is_empty()).then_some(kit::Trail::Tags(chip.tags)),
    };
    let at = Pin {
        x: Align::End,
        y: Align::Start,
        air: 0.0,
    };
    rsx! {
        column { pin: at, fades_as: FadesAs(of),
            column { height: STRIP_TOP + (STRIP_H - Size::Chip.h()) / 2.0 }
            row {
                column {
                    id: "chip",
                    onpointer: |e: Event<Touched>| {
                        if e.data().kind == PointerKind::Press {
                            send(Hit::Chip);
                        }
                    },
                    Pill {
                        size: Size::Chip,
                        look: widgets::Look::Float,
                        label: chip.name,
                        lead: chip.mark.map(kit::Lead::Pad),
                        trail,
                    }
                }
                column { width: edge }
            }
        }
    }
}

/// How a title lies in the band, px: where its words start and how wide they may run, its
/// type, its lines, and how far its last line lies under its first.
pub(crate) struct TitleShape {
    pub(crate) x: f64,
    pub(crate) max_w: f64,
    pub(crate) style: Type,
    pub(crate) lines: usize,
    pub(crate) below: f64,
    /// The first baseline, under the band's top.
    pub(crate) baseline: f64,
    /// Where its last ink ends, the facts line's included, under the band's top.
    pub(crate) foot: f64,
}

/// `title`'s shape `max_w` wide beside the chip, after a player's tag where it has one
/// (`tagged`), with a facts line under it where it has one (`line`). It takes the title size
/// where it fits on one line, else the section size, wrapping where even that is too long.
pub(crate) fn title_shape(
    ui: &Frame,
    fonts: &Fonts,
    title: &str,
    tagged: bool,
    line: bool,
    max_w: f64,
    k: f64,
) -> TitleShape {
    let (mut x, mut max_w) = (ui.edge(k), max_w);
    if tagged {
        let step = (TAG_ON_CARD + space::CONTROL_GAP) * k;
        (x, max_w) = (x + step, max_w - step);
    }
    let fits = |t: Type| f64::from(fonts.at(t, k).measure(title)) <= max_w;
    let style = if fits(Type::TITLE) {
        Type::TITLE
    } else {
        Type::SECTION
    };
    let (weight, size, ink) = (style.weight, style.size * k, ui.ink(Tone::FULL));
    let one = fonts.title_height(title, weight, size, ink, f64::INFINITY);
    let h = match fits(style) {
        true => one,
        false => fonts.title_height(title, weight, size, ink, max_w),
    };
    let top = TITLE_TOP * k;
    let baseline = top - f64::from(fonts.font(weight, size).metrics().1.ascent);
    let below = h - one;
    let facts = || {
        let (w, size) = (Type::CAPTION.weight, Type::CAPTION.size * k);
        let descent = f64::from(fonts.font(w, size).metrics().1.descent);
        baseline + below + TITLE_LINE_DROP * k + descent
    };
    TitleShape {
        x,
        max_w,
        style,
        lines: (h / one).round() as usize,
        below,
        baseline,
        foot: if line { facts().max(top + h) } else { top + h },
    }
}

/// A screen's title in the band's top left, laid as [`title_shape`] lays it: a title is never cut. Its
/// player's `tag` stands before it where it has one, and a facts `line` under its last line.
#[derive(Clone, PartialEq)]
pub(crate) struct Title {
    pub(crate) words: String,
    pub(crate) tag: Option<Tag>,
    pub(crate) line: Option<String>,
    /// How wide it may run, design units.
    pub(crate) room: f64,
}

impl Painter for Title {
    /// It takes the room it is given.
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (words, line) = (self.words.as_str(), self.line.as_deref());
        let tagged = self.tag.is_some();
        let shape = title_shape(ui, fonts, words, tagged, line.is_some(), self.room * k, k);
        let (left, band) = (f64::from(rect.left), f64::from(rect.top));
        let TitleShape { max_w, style, .. } = shape;
        let (x, top) = (left + shape.x, band + TITLE_TOP * k);
        let (weight, size, ink) = (style.weight, style.size * k, ui.ink(Tone::FULL));
        // The tag's middle on the title's capitals.
        if let Some(t) = self.tag {
            let side = TAG_ON_CARD * k;
            let mid = band + shape.baseline - size * HALF_CAP;
            let (at, side) = ((left + ui.edge(k), mid - side / 2.0), side as f32);
            tag(
                canvas,
                ui,
                fonts,
                t,
                Rect::from_xywh(at.0 as f32, at.1 as f32, side, side),
            );
        }
        match shape.lines {
            1 => fonts.heading(canvas, words, weight, size, ink, x, top, max_w),
            _ => _ = fonts.title(canvas, words, weight, size, ink, x, top, max_w),
        }
        if let Some(line) = line {
            let base = band + shape.baseline + shape.below + TITLE_LINE_DROP * k;
            let facts = fonts.at(Type::CAPTION, k);
            facts.draw_clipped(canvas, line, x, base, ui.ink(Tone::SECOND), max_w);
        }
    }
}
