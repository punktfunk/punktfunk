//! The sheets that open from the bar: the hosts, with a menu beside the one whose options are asked
//! for, and the people of the host in use.

use super::Hit;
use crate::glyphs::{GlyphStyle, Hint, HintKey};
use crate::icons;
use crate::render::{Look, Painter};
use crate::theme::{panel, size, space, Fonts, Frame, PanelStroke, Tone};
use crate::view::kit::{Divider, End, Heading, Menu, Place, Row, Sheet, SheetRow};
use crate::view::prelude::*;
use crate::widgets::avatar::{draw_ask, draw_badge, draw_face, BADGE, BADGE_CORNER};
use crate::widgets::sheet::Shape;
use pf_client_core::host_status::Tile;
use pf_l10n::{client, common, console};
use skia_safe::{Canvas, Rect};

/// The sheet that is open.
#[derive(Clone, PartialEq)]
pub(crate) enum Opened {
    Hosts {
        rows: Vec<HostLine>,
        /// Beside the row whose top is this far down, design units.
        options: Option<(Vec<Verb>, f64)>,
    },
    People {
        host: String,
        rows: Vec<PersonLine>,
        /// Nobody is remembered: the host asks each time.
        asks: bool,
    },
}

/// A host in the sheet.
#[derive(Clone, PartialEq)]
pub(crate) struct HostLine {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) os: String,
    pub(crate) state: String,
    pub(crate) tile: Tile,
    /// The console is on it.
    pub(crate) used: bool,
    /// It was found on the network, and nobody has saved it.
    pub(crate) found: bool,
    /// OK pairs it first.
    pub(crate) pairs: bool,
    /// Its options stand beside it.
    pub(crate) chosen: bool,
}

/// A person in the sheet.
#[derive(Clone, PartialEq)]
pub(crate) struct PersonLine {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) accent: Option<String>,
    pub(crate) picture: Option<String>,
    pub(crate) plays: bool,
    /// Something has to be typed before they play.
    pub(crate) locked: bool,
}

/// What a host's options offer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Verb {
    Stream,
    ConnectWith,
    Wake,
    Details,
    /// The device forgets the host. The row asks once more before it says so.
    Remove,
}

impl Verb {
    fn label(self) -> &'static str {
        match self {
            Verb::Stream => client::lib_stream_desktop(),
            Verb::ConnectWith => console::console_card_connect_with(),
            Verb::Wake => client::hostcard_wake(),
            Verb::Details => client::hostcard_details(),
            Verb::Remove => common::common_remove(),
        }
    }

    fn end(self) -> End {
        match self {
            Verb::ConnectWith | Verb::Details => End::Opens,
            Verb::Stream | Verb::Wake | Verb::Remove => End::None,
        }
    }
}

/// What was done in a sheet.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Pick {
    /// OK on the host with this key, and its options.
    Host(String),
    Options(String),
    /// On the host whose options are open.
    Verb(Verb),
    AddHost,
    /// This person plays from now on, or whoever is asked for each time.
    Person(String),
    AlwaysAsk,
    /// The menu over the sheet closes, else the sheet.
    Close,
}

fn pick(pick: Pick) {
    send(Hit::Sheet(pick));
}

/// The id of a host's row.
pub(crate) fn host_row(key: &str) -> String {
    format!("host {key}")
}

/// The sheet over a screen `wide` design units wide, and the menu over that.
#[component]
pub(super) fn OpenSheet(opened: Opened, glyphs: GlyphStyle, wide: f64, edge: f64) -> Element {
    let select = Hint::new(HintKey::Confirm, common::common_select());
    let close = Hint::new(HintKey::Back, common::common_close());
    let onhint = |key| send(Hit::Key(key));
    match opened {
        Opened::Hosts { rows, options } => {
            // The options themselves have none.
            let more = options
                .is_none()
                .then(|| Hint::new(HintKey::Secondary, console::console_hint_options()));
            let hints = [Some(select), more, Some(close)];
            let hints = hints.into_iter().flatten().collect::<Vec<_>>();
            let (found, saved): (Vec<_>, Vec<_>) = rows.into_iter().partition(|h| h.found);
            let used = saved.iter().any(|h| h.used);
            let line = |h: HostLine| {
                let [ok, held] = [h.key.clone(), h.key.clone()];
                rsx! {
                    SheetRow {
                        key: "{h.key}",
                        id: host_row(&h.key),
                        mark: Badge::Host { name: h.name.clone(), os: h.os, tile: h.tile },
                        name: h.name,
                        state: h.state,
                        word: h.used.then(|| console::console_preset_bind_in_use().to_owned()),
                        end: match h.used {
                            true => End::Check,
                            false if h.pairs => End::Opens,
                            false => End::None,
                        },
                        resting: h.tile == Tile::Asleep,
                        chosen: h.chosen,
                        autofocus: h.used,
                        onpick: move |()| pick(Pick::Host(ok.clone())),
                        onmenu: move |()| pick(Pick::Options(held.clone())),
                    }
                }
            };
            rsx! {
                Sheet {
                    title: client::hosts_tab(),
                    hints, glyphs, onhint,
                    width: size::SHEET_W, shape: Shape::Marks, place: Place::Hung, clear: size::SHEET_HANG,
                    onclose: |()| pick(Pick::Close),
                    scroll { least: 0.0, gap: space::LIST_ROW_GAP,
                        {saved.into_iter().map(line)}
                        if !found.is_empty() {
                            Heading { words: client::hosts_section_discovered(), inside: true, marks: true }
                        }
                        {found.into_iter().map(line)}
                        Divider {}
                        SheetRow {
                            id: "add",
                            mark: Badge::Add,
                            name: client::hosts_add(),
                            state: client::hosts_add_tile_hint().to_owned(),
                            end: End::Opens,
                            autofocus: !used,
                            onpick: |()| pick(Pick::AddHost),
                        }
                    }
                }
                if let Some((verbs, top)) = options {
                    Options {
                        verbs,
                        x: (wide - edge - size::SHEET_W - space::CONTROL_GAP - size::MENU_W).max(edge),
                        y: top,
                    }
                }
            }
        }
        Opened::People { host, rows, asks } => rsx! {
            Sheet {
                title: client::profile_title(&host),
                hints: vec![select, close],
                glyphs, onhint,
                width: size::SHEET_W, shape: Shape::Marks, place: Place::Hung, clear: size::SHEET_HANG,
                onclose: |()| pick(Pick::Close),
                scroll { least: 0.0, gap: space::LIST_ROW_GAP,
                    for p in rows {
                        SheetRow {
                            key: "{p.id}",
                            id: "who {p.id}",
                            mark: Badge::Person {
                                name: p.name.clone(),
                                accent: p.accent,
                                picture: p.picture,
                            },
                            name: p.name,
                            word: p.plays.then(|| console::console_profile_playing().to_owned()),
                            end: match (p.plays, p.locked) {
                                (true, _) => End::Check,
                                (false, true) => End::Locked,
                                (false, false) => End::None,
                            },
                            autofocus: p.plays,
                            onpick: move |()| pick(Pick::Person(p.id.clone())),
                        }
                    }
                    Divider {}
                    SheetRow {
                        id: "ask",
                        mark: Badge::Ask,
                        name: console::console_profile_ask_every_time(),
                        end: if asks { End::Check } else { End::None },
                        autofocus: asks,
                        onpick: |()| pick(Pick::AlwaysAsk),
                    }
                }
            }
        },
    }
}

/// A host's options, at `x` and `y` over its sheet. [`Verb::Remove`] takes two presses, and focus on
/// another row takes the first one back.
#[component]
fn Options(verbs: Vec<Verb>, x: f64, y: f64) -> Element {
    let mut armed = use_signal(|| false);
    rsx! {
        Menu {
            place: Place::At(x, y),
            dims: false,
            onclose: |()| pick(Pick::Close),
            for verb in verbs {
                Row {
                    key: "{verb:?}",
                    id: "{verb:?}",
                    low: true,
                    danger: verb == Verb::Remove,
                    label: match verb == Verb::Remove && armed() {
                        true => console::console_card_remove_armed(),
                        false => verb.label(),
                    },
                    end: verb.end(),
                    onpick: move |()| match verb == Verb::Remove && !armed() {
                        true => armed.set(true),
                        false => pick(Pick::Verb(verb)),
                    },
                    onfocus: move |()| if verb != Verb::Remove { armed.set(false) },
                }
            }
        }
    }
}

/// What stands before a row's words.
#[derive(Clone, PartialEq)]
enum Badge {
    /// A host's system on its tile, else its letter.
    Host {
        name: String,
        os: String,
        tile: Tile,
    },
    /// A place for one more.
    Add,
    Person {
        name: String,
        accent: Option<String>,
        picture: Option<String>,
    },
    /// Nobody yet.
    Ask,
}

impl Painter for Badge {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (size::SHEET_MARK as f32, size::SHEET_MARK as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (cx, cy) = (rect.center_x(), rect.center_y());
        let half = f64::from(rect.width()) / 2.0;
        let by = 2.0 * half / BADGE;
        match self {
            Badge::Host { name, os, tile } => {
                let (x, y) = (rect.left.into(), rect.top.into());
                draw_badge(canvas, ui, fonts, name, os, *tile, x, y, by);
            }
            Badge::Add => {
                let (corner, line) = ((BADGE_CORNER * by / k) as f32, PanelStroke::EdgeDashed);
                panel(canvas, ui, rect, corner, None, line, k as f32);
                let ink = ui.ink(Tone::SECOND);
                icons::draw_icon(canvas, icons::PLUS, cx, cy, half as f32, k as f32, ink);
            }
            Badge::Person {
                name,
                accent,
                picture,
            } => {
                let (accent, picture) = (accent.as_deref(), picture.as_deref());
                draw_face(canvas, ui, fonts, name, accent, picture, cx, cy, half);
            }
            Badge::Ask => draw_ask(canvas, ui, fonts, cx, cy, half),
        }
    }
}
