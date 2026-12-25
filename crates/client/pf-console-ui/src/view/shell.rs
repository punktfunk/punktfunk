//! The shell's picture: what stands around a console's screens, and the one tree that holds both.
//!
//! [`ShellView`] is a component as a screen's is, rendered from [`Shows`]. Each screen stands in a
//! scope of its own ([`Mounted`]), in the room between the bands at the top and at the foot. What
//! stands there for a screen, as its title and its hints, fades as the screen does ([`FadesAs`]).
//!
//! From the ground up: the field, the screens, the trays with what a screen has standing over them,
//! the band over the screen, the hint bar, the chip of the controllers, a takeover, a toast.

mod band;
mod field;
pub(crate) mod hold;
mod legend;
mod picture;
pub(crate) mod speed;
mod toast;

pub(crate) use band::{title_shape, Chip, Strip, Title, ROOT_TAB, TAB_GAP, TAB_PAD};
#[cfg(any(
    test,
    all(any(target_os = "linux", windows), feature = "vulkan-overlay")
))]
pub(crate) use field::seam;
pub(crate) use field::Scene;
#[cfg(test)]
pub(crate) use field::{Field, Ground};
pub(crate) use picture::{Passage, Picture};
pub(crate) use toast::Toast;

use crate::glyphs::{GlyphStyle, Hint, HintKey, HINT_PAD};
use crate::render::{Look, Painted, Painter, ScopeKey};
use crate::shell::{Tab, HINT_FOOT};
use crate::theme::{Fonts, Frame};
use crate::view::kit::Notice;
use crate::view::prelude::*;
use crate::widgets::notice::{self, Lead, Stand};
use crate::widgets::{self, Toward};
use skia_safe::{Canvas, Rect};

/// All of the node around it.
const ALL: Pin = Pin {
    x: Align::Fill,
    y: Align::Fill,
    air: 0.0,
};
/// A takeover's legend stands higher than a screen's: nothing is under it. Design units.
const TAKEOVER_FOOT: f64 = 34.0;

/// What a press on the shell was for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Hit {
    Key(HintKey),
    Tab(Tab),
    Chip,
}

/// What the shell shows. Lengths are design units.
#[derive(Clone, PartialEq)]
pub(crate) struct Shows {
    pub(crate) scene: Scene,
    pub(crate) k: f64,
    /// The margin at a screen's sides ([`Frame::edge`]), and the width between the two.
    pub(crate) edge: f64,
    pub(crate) room: f64,
    pub(crate) style: GlyphStyle,
    /// The screens that are drawn, the lowest first.
    pub(crate) screens: Vec<Shown>,
    pub(crate) strip: Option<Strip>,
    /// Each shape of the chip with the screens that have it beside them.
    pub(crate) chips: Vec<(usize, Chip, Vec<ScopeKey>)>,
    /// Nobody plays on this side of a split window.
    pub(crate) nobody: bool,
    pub(crate) card: Option<Card>,
    pub(crate) hold: Option<HoldCard>,
    pub(crate) toast: Option<Toast>,
    /// Reduce Motion.
    pub(crate) still: bool,
}

impl Shows {
    /// The screen `of` has the shape `at` of the chip beside it.
    pub(crate) fn beside(&mut self, at: usize, shapes: &[Chip], of: ScopeKey) {
        match self.chips.iter_mut().find(|chip| chip.0 == at) {
            Some((_, _, screens)) => screens.push(of),
            None => {
                let shape = shapes.get(at).cloned();
                self.chips.extend(shape.map(|chip| (at, chip, vec![of])));
            }
        }
    }
}

/// A screen, and what the shell shows for it.
#[derive(Clone, PartialEq)]
pub(crate) struct Shown {
    pub(crate) key: ScopeKey,
    /// What the shell keeps of the height over the screen and under it.
    pub(crate) top: f64,
    pub(crate) bottom: f64,
    /// Without one it is a root, under the tabs.
    pub(crate) title: Option<Title>,
    pub(crate) hints: Vec<Hint>,
    pub(crate) foot: Option<Foot>,
}

/// What the shell writes over its tray for a screen ([`widgets::Foot`]).
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Foot {
    pub(crate) high: f64,
    pub(crate) title: Option<String>,
    pub(crate) subtitle: Option<String>,
    pub(crate) note: Option<String>,
    pub(crate) detail: Option<String>,
}

/// A takeover's card: the whole screen, over all that the console shows.
#[derive(Clone, PartialEq)]
pub(crate) struct Card {
    /// How far it is up, 0–1.
    pub(crate) appear: f64,
    pub(crate) keys: Vec<Hint>,
    pub(crate) page: Page,
}

#[derive(Clone, PartialEq)]
pub(crate) enum Page {
    Words {
        spinner: bool,
        title: String,
        body: String,
    },
    Speed(speed::SpeedPage),
}

/// The launch hold's card. Its ground can be up before its words are, from the card before it.
#[derive(Clone, PartialEq)]
pub(crate) struct HoldCard {
    pub(crate) ground: f64,
    pub(crate) keys: Vec<Hint>,
    pub(crate) hold: hold::Hold,
}

#[allow(non_snake_case)]
fn ShellView(shows: Shows) -> Element {
    let Shows {
        scene,
        k,
        edge,
        room,
        style,
        screens,
        strip,
        chips,
        nobody,
        card,
        hold,
        toast,
        still,
    } = shows;
    let insets = scene.insets.map(|px| f64::from(px) / k);
    let titled = screens.iter().filter(|s| s.title.is_some());
    let titled: Vec<_> = titled.map(|s| s.key).collect();
    let corner = Pin {
        x: Align::Start,
        y: Align::End,
        air: 0.0,
    };
    rsx! {
        paint { pin: ALL, painter: Painted::new(field::Field(scene.clone())) }
        {safe(insets, rsx! {
            for s in screens.iter() {
                column { key: "{s.key:?}", pin: ALL,
                    column { height: s.top }
                    mount { scope: Mounted::Whole(s.key), grow: true }
                    column { height: s.bottom }
                }
            }
        })}
        paint { pin: ALL, painter: Painted::new(field::Tray(scene.clone(), Toward::Top)) }
        paint { pin: ALL, painter: Painted::new(field::Tray(scene.clone(), Toward::Bottom)) }
        {safe(insets, rsx! {
            for s in screens.iter() {
                column { key: "{s.key:?}", pin: ALL, fades_as: FadesAs(vec![s.key]),
                    column { grow: true }
                    if let Some(foot) = s.foot.clone() {
                        paint { fill: true, height: foot.high, painter: Painted::new(foot) }
                    }
                    column { height: s.bottom }
                }
            }
            for s in screens.iter() {
                mount { key: "{s.key:?}", scope: Mounted::Over(s.key) }
            }
        })}
        if !titled.is_empty() {
            column { pin: ALL, fades_as: FadesAs(titled),
                paint { pin: ALL, painter: Painted::new(field::Cover(scene.clone())) }
            }
        }
        {safe(insets, rsx! {
            if let Some(strip) = strip {
                band::Tabs { strip }
            }
            for s in screens {
                column { key: "{s.key:?}", pin: ALL, fades_as: FadesAs(vec![s.key]),
                    if let Some(title) = s.title {
                        paint { pin: ALL, painter: Painted::new(title) }
                    }
                    column { pin: corner,
                        row {
                            column { width: edge - HINT_PAD }
                            legend::Legend { hints: s.hints, style, room, yields: true }
                        }
                        column { height: HINT_FOOT }
                    }
                }
            }
            for (at, chip, of) in chips {
                band::PadChip { key: "{at}", of, chip, edge }
            }
            if nobody {
                paint { pin: ALL, painter: Painted::new(Nobody) }
            }
        })}
        if let Some(card) = card {
            column {
                pin: ALL,
                held: (card.appear < 0.999).then_some(card.appear),
                fades_whole: true,
                paint { pin: ALL, painter: Painted::new(field::Ground(scene.clone())) }
                {safe(insets, rsx! {
                    match card.page {
                        Page::Speed(page) => rsx! {
                            paint { pin: ALL, painter: Painted::new(page) }
                        },
                        Page::Words { spinner, title, body } => rsx! {
                            column { pin: ALL,
                                Notice {
                                    lead: if spinner { Lead::Spinner } else { Lead::None },
                                    title,
                                    line: body,
                                    stand: Stand::Screen,
                                    fades: false,
                                }
                            }
                        },
                    }
                    Keys { hints: card.keys, style, room }
                })}
            }
        }
        if let Some(HoldCard { ground, keys, hold }) = hold {
            column { pin: ALL, held: (ground < 0.999).then_some(ground),
                paint { pin: ALL, painter: Painted::new(field::Ground(scene.clone())) }
            }
            {safe(insets, rsx! {
                paint { pin: ALL, painter: Painted::new(hold) }
                Keys { hints: keys, style, room }
            })}
        }
        if let Some(toast) = toast {
            {safe(insets, rsx! {
                toast::ToastLine { toast, room, still }
            })}
        }
    }
}

/// `held` in the part of the surface that no cutout reaches into. No component: what one holds never
/// compares as the same, so it would run with each run of the one around it.
fn safe(insets: [f64; 4], held: Element) -> Element {
    let [left, top, right, bottom] = insets;
    rsx! {
        column { pin: ALL,
            column { height: top }
            row { grow: true,
                column { width: left }
                column { grow: true, {held} }
                column { width: right }
            }
            column { height: bottom }
        }
    }
}

/// A takeover's legend, in the middle.
#[component]
fn Keys(hints: Vec<Hint>, style: GlyphStyle, room: f64) -> Element {
    let foot = Pin {
        x: Align::Middle,
        y: Align::End,
        air: 0.0,
    };
    rsx! {
        column { pin: foot,
            legend::Legend { hints, style, room }
            column { height: TAKEOVER_FOOT }
        }
    }
}

impl Painter for Foot {
    /// It takes the room it is given.
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let edge = ui.edge(k);
        let across = (
            f64::from(look.room.left) + edge,
            f64::from(look.room.right) - edge,
        );
        let foot = widgets::Foot {
            title: self.title.as_deref(),
            subtitle: self.subtitle.as_deref(),
            note: self.note.as_deref(),
            detail: self.detail.as_deref(),
            ..widgets::Foot::default()
        };
        foot.paint(canvas, ui, fonts, rect, across, k);
    }
}

/// The card over a side of a split window that has no controller and not the keyboard.
#[derive(PartialEq)]
struct Nobody;

impl Painter for Nobody {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let n = notice::Notice {
            lead: Lead::None,
            title: pf_l10n::console::console_side_nobody_title(),
            line: pf_l10n::console::console_side_no_controller_body(),
            buttons: &[],
        };
        notice::draw_card(canvas, ui, fonts, &n, rect, k);
    }
}
