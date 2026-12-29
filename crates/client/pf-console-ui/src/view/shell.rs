//! The shell's picture: what stands around a console's screens, and the one tree that holds both.
//!
//! [`ShellView`] is a component as a screen's is, rendered from [`Shows`]. Each screen stands in a
//! scope of its own ([`Mounted`]), in the room between the bands at the top and at the foot. What
//! stands there for a screen, as its title and its hints, fades as the screen does ([`FadesAs`]).
//!
//! From the ground up: the field, the screens, the trays with what a screen has standing over them,
//! the bar over the screen, the hint bar, a takeover, a toast.

mod field;
pub(crate) mod hold;
mod legend;
mod picture;
pub(crate) mod speed;
mod toast;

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
use crate::shell::{Tab, HINT_FOOT, TABS, TOP_BAND};
use crate::theme::{Fonts, Frame};
use crate::view::kit::{Bar, Mark, Notice, OnHost, Pads, Person, TitleLine};
use crate::view::prelude::*;
use crate::widgets::notice::{self, Lead, Stand};
use crate::widgets::{self, Tag, Toward};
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
    /// The chip of the controllers.
    Pads,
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
    pub(crate) top: Top,
    /// Nobody plays on this side of a split window.
    pub(crate) nobody: bool,
    pub(crate) card: Option<Card>,
    pub(crate) hold: Option<HoldCard>,
    pub(crate) toast: Option<Toast>,
    /// Reduce Motion.
    pub(crate) still: bool,
}

/// The bar over every screen ([`Bar`]).
#[derive(Clone, PartialEq)]
pub(crate) struct Top {
    /// The screens under the tabs that are drawn, and the current tab.
    pub(crate) roots: Vec<ScopeKey>,
    pub(crate) tab: Tab,
    /// One of them is in front, and no screen that was pushed.
    pub(crate) at_root: bool,
    pub(crate) pads: Option<Pads>,
    /// The controllers' chip opens the map.
    pub(crate) maps: bool,
    pub(crate) host: Option<OnHost>,
    pub(crate) person: Option<Person>,
}

/// What a pushed screen says in the place of the tabs ([`TitleLine`]).
#[derive(Clone, PartialEq)]
pub(crate) struct Title {
    pub(crate) name: String,
    pub(crate) tag: Option<Tag>,
    pub(crate) state: Option<String>,
}

/// A screen, and what the shell shows for it.
#[derive(Clone, PartialEq)]
pub(crate) struct Shown {
    pub(crate) key: ScopeKey,
    /// What the shell keeps of the height under the screen.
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
        top,
        nobody,
        card,
        hold,
        toast,
        still,
    } = shows;
    let insets = scene.insets.map(|px| f64::from(px) / k);
    let titles = screens
        .iter()
        .filter_map(|s| Some((s.key, s.title.clone()?)));
    let titles: Vec<_> = titles.collect();
    let titled: Vec<_> = titles.iter().map(|(key, _)| *key).collect();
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
                    column { height: TOP_BAND }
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
            column { pin: ALL, Over { top, titles } }
            for s in screens {
                column { key: "{s.key:?}", pin: ALL, fades_as: FadesAs(vec![s.key]),
                    column { pin: corner,
                        row {
                            column { width: edge - HINT_PAD }
                            legend::Legend { hints: s.hints, style, room, yields: true }
                        }
                        column { height: HINT_FOOT }
                    }
                }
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

/// The bar, with the title of each pushed screen that is drawn. The chips stay while one page takes the
/// place of another.
#[component]
fn Over(top: Top, titles: Vec<(ScopeKey, Title)>) -> Element {
    let tabs = match top.roots.is_empty() {
        true => Vec::new(),
        false => TABS.map(|tab| tab.name().to_owned()).to_vec(),
    };
    rsx! {
        Bar {
            tabs,
            at: top.tab.index(),
            tabs_as: FadesAs(top.roots),
            pads: top.pads,
            host: top.host,
            person: top.person,
            ontab: top.at_root.then(|| EventHandler::new(|i: usize| send(Hit::Tab(TABS[i])))),
            onpads: top.maps.then(|| EventHandler::new(|()| send(Hit::Pads))),
            for (key, Title { name, tag, state }) in titles {
                column { key: "{key:?}", pin: ALL, fades_as: FadesAs(vec![key]),
                    TitleLine { mark: tag.map(Mark::Player), name, state: Vec::from_iter(state) }
                }
            }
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
