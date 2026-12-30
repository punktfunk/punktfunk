//! The shell's picture: what stands around a console's screens, and the one tree that holds both.
//!
//! [`ShellView`] is a component as a screen's is, rendered from [`Shows`]. Each screen stands in a
//! scope of its own ([`Mounted`]), in the room between the bands at the top and at the foot. What
//! stands there for a screen, as its title and its hints, fades as the screen does ([`FadesAs`]).
//!
//! From the ground up: the field, the screens, the trays with what a screen has standing over them,
//! the bar over the screen, the legend, a takeover, a toast.

mod field;
pub(crate) mod hold;
mod picture;
pub(crate) mod sheets;
mod toast;

#[cfg(any(
    test,
    all(any(target_os = "linux", windows), feature = "vulkan-overlay")
))]
pub(crate) use field::seam;
#[cfg(test)]
pub(crate) use field::{Field, Ground};
pub(crate) use field::{Scene, TrayBlur};
pub(crate) use picture::{Passage, Picture};
pub(crate) use toast::Toast;

use crate::glyphs::{GlyphStyle, Hint, HintKey};
use crate::render::{Look, Painted, Painter, ScopeKey};
use crate::screens::title::view::Face;
use crate::shell::{Tab, TABS, TOP_BAND};
use crate::theme::{Fonts, Frame};
use crate::view::kit::{legend_middle, Bar, Legend, Mark, Notice, OnHost, Pads, Person, TitleLine};
use crate::view::prelude::*;
use crate::widgets::notice::{self, Lead, Stand};
use crate::widgets::{self, Toward};
use skia_safe::{Canvas, Rect};
use std::cell::Cell;
use std::rc::Rc;

/// All of the node around it.
const ALL: Pin = Pin {
    x: Align::Fill,
    y: Align::Fill,
    air: 0.0,
};
/// As wide as the node around it, at its foot.
const FOOT: Pin = Pin {
    x: Align::Fill,
    y: Align::End,
    air: 0.0,
};

/// What a press on the shell was for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Hit {
    Key(HintKey),
    Tab(Tab),
    /// The chips: the controllers', the host's and the person's.
    Pads,
    Host,
    Person,
    /// In the sheet that is open.
    Sheet(sheets::Pick),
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
    /// The sheet that a chip opened.
    pub(crate) sheet: Option<sheets::Opened>,
    /// Nobody plays on this side of a split window.
    pub(crate) nobody: bool,
    pub(crate) card: Option<Card>,
    pub(crate) wait: Option<WaitCard>,
    /// What of a wait is drawn: also of one that is over and still leaves.
    pub(crate) held: Option<Holds>,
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
    /// The one in front has a title's picture behind it, and so has the one that the tabs belong to.
    pub(crate) on_picture: bool,
    pub(crate) in_pill: bool,
    pub(crate) pads: Option<Pads>,
    /// The controllers' chip opens the map.
    pub(crate) maps: bool,
    pub(crate) host: Option<OnHost>,
    pub(crate) person: Option<Person>,
}

/// What a pushed screen says in the place of the tabs ([`TitleLine`]).
#[derive(Clone, PartialEq)]
pub(crate) struct Title {
    pub(crate) mark: Option<Mark>,
    pub(crate) name: String,
    /// The line under the name, part by part.
    pub(crate) state: Vec<String>,
    /// Whether what it names answers, as a dot before that line. `None` draws no dot.
    pub(crate) online: Option<bool>,
}

/// A screen, and what the shell shows for it.
#[derive(Clone, PartialEq)]
pub(crate) struct Shown {
    pub(crate) key: ScopeKey,
    /// What the shell keeps of the height under the screen.
    pub(crate) bottom: f64,
    /// What the bar says of it in the place of the tabs. A root and a page that keeps the bar have none,
    /// as the tabs stand there, nor has a title's page, whose name is on its picture.
    pub(crate) title: Option<Title>,
    pub(crate) hints: Vec<Hint>,
    /// It has a title's picture behind it.
    pub(crate) on_picture: bool,
    pub(crate) foot: Option<Foot>,
    /// It is a sheet over the page before it, and over the bar.
    pub(crate) sheet: bool,
    /// It is the page under such a sheet. Its legend makes way for that of the sheet.
    pub(crate) under: bool,
}

/// The line that the shell writes over its tray for a screen ([`widgets::foot_line`]).
#[derive(Clone, PartialEq)]
pub(crate) struct Foot {
    pub(crate) high: f64,
    pub(crate) words: String,
}

/// A takeover's card: the whole screen, over all that the console shows.
#[derive(Clone, PartialEq)]
pub(crate) struct Card {
    /// How far it is up, 0–1.
    pub(crate) appear: f64,
    pub(crate) keys: Vec<Hint>,
    pub(crate) spinner: bool,
    pub(crate) title: String,
    pub(crate) body: String,
}

/// The card of a wait for a title ([`hold::Wait`]).
#[derive(Clone, PartialEq)]
pub(crate) struct WaitCard {
    /// How far a takeover's ground is up, 0–1, which a card before this one can have left there.
    pub(crate) ground: f64,
    /// How far the wait itself is, on a ground of its own.
    pub(crate) up: f64,
    /// The title's picture on every page that shows it.
    pub(crate) picture: String,
    pub(crate) face: Face,
    pub(crate) state: hold::State,
    pub(crate) keys: Vec<Hint>,
}

/// The scope of a wait for a title, and what the shell shows for it.
#[derive(Clone, PartialEq)]
pub(crate) struct Holds {
    pub(crate) scope: ScopeKey,
    /// Its legend stands on a picture.
    pub(crate) dark: bool,
    pub(crate) keys: Vec<Hint>,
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
        sheet,
        nobody,
        card,
        wait,
        held,
        toast,
        still,
    } = shows;
    let insets = scene.insets.map(|px| f64::from(px) / k);
    let (sheets, screens): (Vec<_>, Vec<_>) = screens.into_iter().partition(|s| s.sheet);
    let titles = screens
        .iter()
        .filter_map(|s| Some((s.key, s.title.clone()?)));
    let titles: Vec<_> = titles.collect();
    let titled: Vec<_> = titles.iter().map(|(key, _)| *key).collect();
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
                        paint { fill: true, height: foot.high, crossfades: true, painter: Painted::new(foot) }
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
                    Keys { hints: s.hints, style, yields: true, dark: s.on_picture, under: s.under }
                }
            }
            if nobody {
                paint { pin: ALL, painter: Painted::new(Nobody) }
            }
        })}
        for s in sheets {
            column { key: "{s.key:?}", pin: ALL,
                {safe(insets, rsx! {
                    column { pin: ALL,
                        column { height: TOP_BAND }
                        mount { scope: Mounted::Whole(s.key), grow: true }
                        column { height: s.bottom }
                    }
                    column { pin: ALL, fades_as: FadesAs(vec![s.key]),
                        Keys { hints: s.hints, style, yields: true }
                    }
                })}
            }
        }
        if let Some(opened) = sheet {
            {safe(insets, rsx! {
                column { pin: ALL,
                    sheets::OpenSheet { opened, glyphs: style, wide: room + 2.0 * edge, edge }
                }
            })}
        }
        if let Some(card) = card {
            column {
                pin: ALL,
                held: (card.appear < 0.999).then_some(card.appear),
                fades_whole: true,
                paint { pin: ALL, painter: Painted::new(field::Ground(scene.clone())) }
                {safe(insets, rsx! {
                    column { pin: ALL,
                        Notice {
                            lead: if card.spinner { Lead::Spinner } else { Lead::None },
                            title: card.title,
                            line: card.body,
                            stand: Stand::Screen,
                            fades: false,
                        }
                    }
                    Keys { hints: card.keys, style }
                })}
            }
        }
        if let Some(WaitCard { ground, up, .. }) = wait {
            if up < ground {
                column { pin: ALL, held: (ground < 0.999).then_some(ground),
                    paint { pin: ALL, painter: Painted::new(field::Ground(scene.clone())) }
                }
            }
        }
        if let Some(Holds { scope, dark, keys }) = held {
            column { pin: ALL,
                mount { scope: Mounted::Whole(scope), grow: true }
            }
            {safe(insets, rsx! {
                column { pin: ALL, dark, fades_as: FadesAs(vec![scope]),
                    Keys { hints: keys, style }
                }
            })}
        }
        if let Some(toast) = toast {
            {safe(insets, rsx! {
                toast::ToastLine { toast, room, middle: legend_middle(room + 2.0 * edge), still }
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
            on_picture: top.on_picture,
            in_pill: top.in_pill,
            pads: top.pads,
            host: top.host,
            person: top.person,
            ontab: top.at_root.then(|| EventHandler::new(|i: usize| send(Hit::Tab(TABS[i])))),
            onpads: top.maps.then(|| EventHandler::new(|()| send(Hit::Pads))),
            onhost: |()| send(Hit::Host),
            onperson: |()| send(Hit::Person),
            for (key, Title { mark, name, state, online }) in titles {
                column { key: "{key:?}", pin: ALL, fades_as: FadesAs(vec![key]),
                    TitleLine { mark, name, state, online }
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

/// The legend of a screen or a takeover. A press on a hint is its key. With `under`, that of a page: it
/// leaves while the page is under a sheet, comes back after it, and comes with the page itself.
#[component]
fn Keys(
    hints: Vec<Hint>,
    style: GlyphStyle,
    #[props(default)] yields: bool,
    #[props(default)] dark: bool,
    under: Option<bool>,
) -> Element {
    let left = use_hook(|| Rc::new(Cell::new(false)));
    let gone = under == Some(true);
    left.set(left.get() || gone);
    let goes = under.map(|_| Absent::FADED);
    let enter = goes.filter(|_| left.get()).map(Enter::From);
    rsx! {
        if !gone {
            column { pin: FOOT, dark, exit: goes, enter,
                Legend { hints, glyphs: style, yields, onhint: |key| send(Hit::Key(key)) }
            }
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
        widgets::foot_line(canvas, ui, fonts, rect, across, &self.words, k);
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
