//! What Home looks like: the titles of the host in use in rows, each under its heading, or one
//! sentence in their place, or the hosts to choose from.
//!
//! The row with focus stands at the top of the page. Rows far from it keep their place and draw no
//! cover of their own.

use super::cut::{Cut, Item};
use super::rows::Key;
use super::state::{leads, names, Home, Lead, Msg, Page, Says, Seen, ADD};
use super::tile::{HostCard, Mark, MarkTile, HOST_CORNER, HOST_H, HOST_W, MARK_LARGE};
use crate::art::pictures::Wide;
use crate::art::Shown;
use crate::library::{LibraryGame, LibraryPhase};
use crate::render::{Painted, Tree};
use crate::screens::{Ctx, Titles};
use crate::theme::{size, space, Tone, Type};
use crate::view::kit::{
    cover_height, on_shelf, BrowsePage, Button, Leading, Shelf, Statement, StatementPage, Title,
};
use crate::view::{prelude::*, Drawn};
use skia_safe::{Image, Rect};
use std::rc::Rc;

/// Between two hosts, from the words over them, and to the words under them.
const CARDS_GAP: f64 = 22.0;
const CARDS_AIR: f64 = 20.0;
const CARDS_FOOT: f64 = 34.0;
/// The most a host's card takes of a narrow screen, so that the next one shows.
const CARD_SHARE: f64 = 0.86;

/// [`Page`], as the component has it.
#[derive(Clone, PartialEq)]
pub(crate) enum Shows {
    Asks(Vec<HostCard>),
    Says(Says),
    Rows(Rc<Cut>),
}

/// `on` is what has focus, by its name in the tree. From `leads` on all is for the rows alone.
#[component]
pub(crate) fn View(
    shows: Shows,
    on: Option<String>,
    leads: Vec<Lead>,
    covers: Shown,
    wide: Vec<(String, Wide)>,
    built: Vec<bool>,
    loads: bool,
) -> Element {
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            onsecondary: |_| send(Msg::Options),
            ontertiary: |_| send(Msg::Details),
            {match shows {
                Shows::Asks(cards) => rsx! { Asks { cards, on } },
                Shows::Says(says) => rsx! { OneSentence { says, on } },
                Shows::Rows(cut) => rsx! { Rows { cut, on, leads, covers, wide, built, loads } },
            }}
        }
    }
}

#[component]
fn Rows(
    cut: Rc<Cut>,
    on: Option<String>,
    leads: Vec<Lead>,
    covers: Shown,
    wide: Vec<(String, Wide)>,
    built: Vec<bool>,
    loads: bool,
) -> Element {
    let mut width = use_signal(|| 0.0);
    let on = on.and_then(|on| cut.find(&on, &names(&leads)));
    let high = cover_height(size::SHELF_OPEN_H, width());
    let shelves = cut.rows.iter().enumerate().map(|(r, row)| {
        let (id, first) = (row.key.id(), row.key == Key::Continue);
        let titles = cut.titles[r].clone();
        let named = {
            let (id, titles) = (id.clone(), titles.clone());
            move |i: usize| titles.get(i).map(|t: &Title| on_shelf(&id, &t.id))
        };
        let here = on.filter(|(row, _)| *row == r).map(|(_, item)| item);
        let tiles = first.then(|| rsx! { Leads { leads: leads.clone(), on: here, height: high } });
        let loading = (first && loads).then(|| pf_l10n::client::lib_loading().to_owned());
        rsx! {
            Leading { key: "{id}",
                Shelf {
                    id: id.clone(),
                    heading: row.name.clone(),
                    note: loading.or(row.note.clone()),
                    titles,
                    covers: covers.clone(),
                    on: match here {
                        Some(Item::Title(i)) => Some(i),
                        _ => None,
                    },
                    wide: if first { wide.clone() } else { Vec::new() },
                    height: if first { size::SHELF_OPEN_H } else { size::SHELF_H },
                    lead: tiles,
                    built: built.get(r).copied().unwrap_or(true),
                    onpick: |_| send(Msg::Open),
                    onfocus: move |i| named(i).into_iter().for_each(|on| send(Msg::Reached(on))),
                }
            }
        }
    });
    rsx! {
        column { fill: true, grow: true, least: 0.0,
            onroom: move |e: Event<(f64, f64)>| width.set(e.data().0),
            BrowsePage { leads: true, {shelves} }
        }
    }
}

/// The tiles before the titles of Continue.
#[component]
fn Leads(leads: Vec<Lead>, on: Option<Item>, height: f64) -> Element {
    let row = Key::Continue.id();
    rsx! {
        for (i, lead) in leads.into_iter().enumerate() {
            MarkTile {
                key: "{lead.id}",
                id: on_shelf(&row, &lead.id),
                icon: lead.icon,
                name: lead.name,
                line: lead.line,
                height,
                on_picture: false,
                on: on == Some(Item::Tile(i)),
                onpick: |()| send(Msg::Open),
                onfocus: {
                    let id = on_shelf(&row, &lead.id);
                    move |()| send(Msg::Reached(id.clone()))
                },
            }
        }
    }
}

#[component]
fn OneSentence(says: Says, on: Option<String>) -> Element {
    let mark = Mark {
        icon: says.mark,
        lit: says.mark != "moon",
    };
    rsx! {
        StatementPage { middle: true,
            Statement {
                sentence: says.sentence,
                line: says.line,
                style: Type::NAME,
                middle: true,
                loading: says.waits,
                mark: Painted::new(mark),
                mark_size: MARK_LARGE,
                for (i, act) in says.acts.into_iter().enumerate() {
                    Button {
                        key: "{act.id()}",
                        id: act.id(),
                        label: act.label(),
                        icon: act.icon().and_then(crate::icons::by_name),
                        first: i == 0,
                        large: true,
                        autofocus: on == Some(act.id()),
                        onpress: move |()| send(Msg::Do(act)),
                        onfocus: move |()| send(Msg::Reached(act.id())),
                    }
                }
            }
        }
    }
}

/// No host is paired: those that are there, and a card that adds one.
#[component]
fn Asks(cards: Vec<HostCard>, on: Option<String>) -> Element {
    rsx! {
        StatementPage {
            Statement {
                sentence: pf_l10n::console::console_home_title(),
                line: pf_l10n::console::console_home_first_body(),
            }
            column { height: CARDS_AIR }
            scroll {
                sideways: true,
                height: HOST_H,
                gap: CARDS_GAP,
                follow: Follow::Current,
                beyond: crate::theme::EDGE_INSET,
                for card in cards {
                    column { key: "{card.key}", width: HOST_W, max_share: CARD_SHARE,
                        paint {
                            id: card.key.clone(),
                            label: card.name.clone(),
                            fill: true,
                            height: HOST_H,
                            focusable: HOST_CORNER,
                            autofocus: on.as_ref() == Some(&card.key),
                            onactivate: |_| send(Msg::Open),
                            onfocus: {
                                let key = card.key.clone();
                                move |_| send(Msg::Reached(key.clone()))
                            },
                            painter: Painted::new(card),
                        }
                    }
                }
            }
            column { height: CARDS_FOOT }
            column { fill: true, max_width: size::STATEMENT_W,
                text { style: Type::BODY, tone: Tone::THIRD,
                    "{pf_l10n::console::console_home_first_hint()}"
                }
            }
            column { height: space::CARD_GAP }
        }
    }
}

impl Drawn for Home {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let on = self.at(ctx);
        let mut props = ViewProps {
            shows: Shows::Asks(Vec::new()),
            leads: Vec::new(),
            covers: Shown::default(),
            wide: Vec::new(),
            built: Vec::new(),
            loads: false,
            on,
        };
        props.shows = match self.page(ctx) {
            Page::Asks(hosts) => {
                let cards = hosts.into_iter().map(HostCard::of);
                Shows::Asks(cards.chain([HostCard::add(ADD)]).collect())
            }
            Page::Says(says) => Shows::Says(says),
            Page::Rows(cut) => {
                props.leads = leads(ctx);
                props.covers = self.shown();
                props.wide = self.wide.clone();
                props.built = self.built(&cut, props.on.as_deref());
                props.loads = *self.phase(&cut) == LibraryPhase::Loading;
                Shows::Rows(cut)
            }
        };
        props
    }

    fn on_change(&self, was: &ViewProps, now: &ViewProps) -> Option<Msg> {
        let tiles = |props: &ViewProps| names(&props.leads);
        (was.shows != now.shows || tiles(was) != tiles(now)).then(|| {
            let rows = match &was.shows {
                Shows::Rows(cut) => Some(cut.clone()),
                _ => None,
            };
            Msg::Changed(rows, was.on.clone())
        })
    }

    fn on_frame(&self, k: f64, tree: &Tree) -> Option<Msg> {
        let shows: Vec<String> = tree.shows().map(str::to_owned).collect();
        let first = Key::Continue.id();
        let mut covers = shows
            .iter()
            .filter(|n| n.split_once(' ').is_some_and(|n| n.0 == first));
        let cover = covers.find_map(|n| tree.drawn(n)).map(|rect| rect.height());
        Some(Msg::Frame(Seen { k, cover, shows }))
    }
}

/// What the shell asks of the titles. They are there while [`Home::shelf`] says so.
impl Titles for Home {
    fn host(&self) -> Option<(&str, u16, &str)> {
        let h = self.host.as_ref()?;
        Some((&h.addr, h.mgmt_port, &h.fp_hex))
    }

    fn listed(&self, id: &str) -> Option<LibraryGame> {
        self.last()?.listed(id).cloned()
    }

    fn poster(&self, id: &str) -> Option<&Image> {
        self.covers.poster(id)
    }

    /// In the row with focus, else in the first one that shows it.
    fn tile_rect(&self, id: &str, tree: &Tree) -> Rect {
        let on = self.on.iter().filter_map(|on| Some(on.split_once(' ')?.0));
        let rows = on.chain(self.shown.iter().map(String::as_str));
        let drawn = rows
            .map(|row| on_shelf(row, id))
            .find_map(|name| tree.drawn(&name));
        drawn.unwrap_or_else(Rect::new_empty)
    }

    fn keep_cover(&mut self, id: &str) {
        if let Some(cut) = self.last() {
            self.covers.keep_cover(id, &cut.games);
        }
    }

    fn warm(&mut self, art: &Image) {
        let Some(cut) = self.last() else {
            return;
        };
        let covers = Rc::make_mut(&mut self.covers.art);
        covers.extend(cut.games.iter().map(|g| (g.id.clone(), art.clone())));
    }
}
