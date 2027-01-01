//! What Home looks like: the titles of the host in use in rows, each under its heading, or one
//! sentence in their place, or the hosts to choose from.
//!
//! The row with focus stands at the top of the page. Rows far from it keep their place and draw no
//! cover of their own.

use super::cut::{Cut, Item};
use super::layout::Layout;
use super::rows::{Holds, Key};
use super::state::{leads, names, Act, Head, Home, Lead, Msg, Page, Says, Seen, ADD};
use super::tile::{HostCard, MarkTile, HOST_CORNER, HOST_H, HOST_W};
use crate::art::pictures::{Behind, Wide};
use crate::art::Shown;
use crate::library::LibraryPhase;
use crate::render::{Enter, Painted, Tree};
use crate::screens::title::{flies_as, Pictures};
use crate::screens::{title_menu, Ctx, Titles};
use crate::theme::{size, space, Tone, Type, NARROW_UNDER};
use crate::view::kit::{
    self, cover_height, on_shelf, BrowsePage, CollectionTile, Facts, Leading, PicturePage,
    SaysPage, Shelf, Statement, StatementPage, Title,
};
use crate::view::{prelude::*, Drawn};
use crate::widgets::framed::Words;
use pf_client_core::library::ArtKind;
use skia_safe::Image;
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

/// The page, by its name in the tree.
const PAGE: &str = "home";

/// `on` is what has focus, by its name in the tree. From `leads` on all is for the rows alone. With a
/// `head` they are those of [`Layout::Picture`].
#[component]
pub(crate) fn View(
    shows: Shows,
    on: Option<String>,
    leads: Vec<Lead>,
    covers: Shown,
    wide: Vec<(String, Wide)>,
    built: Vec<bool>,
    loads: bool,
    head: Option<Head>,
    menu: Option<title_menu::ViewProps>,
) -> Element {
    use_messages(Msg::Menu);
    rsx! {
        column {
            id: PAGE,
            fill: true,
            grow: true,
            least: 0.0,
            onsecondary: |_| send(Msg::Options),
            ontertiary: |_| send(Msg::Details),
            {match shows {
                Shows::Asks(cards) => rsx! { Asks { cards, on } },
                Shows::Says(says) => rsx! { OneSentence { says, on } },
                Shows::Rows(cut) => rsx! { Rows { cut, on, leads, covers, wide, built, loads, head } },
            }}
            if let Some(menu) = menu {
                title_menu::View { ..menu }
            }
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
    head: Option<Head>,
) -> Element {
    let mut width = use_signal(|| 0.0);
    let on = on.and_then(|on| cut.find(&on, &names(&leads)));
    let first_h = match head {
        Some(_) => size::SHELF_LOW_H,
        None => size::SHELF_OPEN_H,
    };
    let high = cover_height(first_h, width());
    let dark = head.as_ref().is_some_and(|h| h.behind != Behind::Nothing);
    let picture = head.is_some();
    // A tall page has the cover of the title in focus as its room, which is what flies then.
    let in_room = |h: &Head| matches!(h.behind, Behind::Picture(_, _, ArtKind::Cover));
    let in_room = head.as_ref().is_some_and(in_room);
    let mut shelves = cut.rows.iter().enumerate().map(|(r, row)| {
        let (id, first) = (row.key.id(), row.key == Key::Continue);
        let decks = matches!(row.holds, Holds::Collections(_));
        let titles = match decks {
            true => Rc::default(),
            false => cut.titles[r].clone(),
        };
        let named = {
            let (id, titles) = (id.clone(), titles.clone());
            move |i: usize| titles.get(i).map(|t: &Title| on_shelf(&id, &t.id))
        };
        let here = on.filter(|(row, _)| *row == r).map(|(_, item)| item);
        // The page's own words stand over this one, and say what they say of the thing in focus.
        let low = r == 0 && picture;
        let words = if low { Words::Never } else { Words::default() };
        let tiles = match (first, decks) {
            (true, _) => Some(rsx! {
                Leads {
                    leads: leads.clone(),
                    on: here,
                    height: high,
                    on_picture: dark,
                    low,
                    narrow: width() < NARROW_UNDER,
                }
            }),
            (_, true) => Some(rsx! {
                Decks {
                    cut: cut.clone(),
                    row: r,
                    covers: covers.clone(),
                    on: here,
                    height: cover_height(size::COLLECTION_H, width()),
                }
            }),
            _ => None,
        };
        let flies = match here {
            Some(Item::Title(i)) if !(low && in_room) => titles.get(i).map(|t| flies_as(&t.id)),
            _ => None,
        };
        let loading = (first && loads).then(|| pf_l10n::client::lib_loading().to_owned());
        rsx! {
            Leading { key: "{id}",
                Shelf {
                    id: id.clone(),
                    heading: (!low).then(|| row.name.clone()),
                    note: loading.or(row.note.clone()),
                    titles,
                    covers: covers.clone(),
                    on: match here {
                        Some(Item::Title(i)) => Some(i),
                        _ => None,
                    },
                    wide: if first { wide.clone() } else { Vec::new() },
                    height: match (low, first) {
                        (true, _) => size::SHELF_LOW_H,
                        (_, true) => size::SHELF_OPEN_H,
                        _ if decks => size::COLLECTION_H,
                        _ => size::SHELF_H,
                    },
                    gap: if low { space::GRID_GAP } else { space::SHELF_GAP },
                    words,
                    flies_as: flies,
                    lead: tiles,
                    before: if first { leads.len() } else { 0 },
                    built: decks || built.get(r).copied().unwrap_or(true),
                    onpick: |_| send(Msg::Open),
                    onfocus: move |i| named(i).into_iter().for_each(|on| send(Msg::Reached(on))),
                }
            }
        }
    });
    let page = match head {
        None => rsx! { BrowsePage { leads: true, {shelves} } },
        Some(Head {
            behind,
            flies_as,
            past,
            name,
            logo,
            has_logo,
            mut facts,
            below,
        }) => {
            facts.extend(loads.then(|| pf_l10n::client::lib_loading().to_owned()));
            let first = shelves.next();
            let line = flies_as.as_ref().map(|key| format!("{key}, line"));
            rsx! {
                PicturePage {
                    behind,
                    flies_as,
                    past,
                    name,
                    logo,
                    has_logo,
                    facts: rsx! { Facts { facts, tone: Tone::FULL, flies_as: line } },
                    rows: rsx! { {shelves} },
                    below,
                    {first}
                }
            }
        }
    };
    rsx! {
        column { fill: true, grow: true, least: 0.0,
            onroom: move |e: Event<(f64, f64)>| width.set(e.data().0),
            {page}
        }
    }
}

/// The tiles before the titles of Continue. In the `low` row, over which the page says the name and the
/// line of what has focus, a tile is its icon alone. It has its name too where another one has the same
/// icon, but not on a `narrow` page.
#[component]
fn Leads(
    leads: Vec<Lead>,
    on: Option<Item>,
    height: f64,
    on_picture: bool,
    low: bool,
    narrow: bool,
) -> Element {
    let row = Key::Continue.id();
    let icons: Vec<_> = leads.iter().map(|lead| lead.icon).collect();
    let alike = |icon| icons.iter().filter(|i| **i == icon).count() > 1;
    rsx! {
        for (i, lead) in leads.into_iter().enumerate() {
            MarkTile {
                key: "{lead.id}",
                id: on_shelf(&row, &lead.id),
                icon: lead.icon,
                name: lead.name,
                named: !low || (!narrow && alike(lead.icon)),
                facts: if low { Vec::new() } else { lead.facts },
                height,
                on_picture,
                at: i,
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

/// The collections of row `row`, which stand where another row has its covers.
#[component]
fn Decks(cut: Rc<Cut>, row: usize, covers: Shown, on: Option<Item>, height: f64) -> Element {
    let Holds::Collections(all) = &cut.rows[row].holds else {
        return rsx! {};
    };
    let tiles = all.iter().zip(cut.titles[row].iter()).enumerate();
    rsx! {
        for (i, (c, title)) in tiles {
            CollectionTile {
                key: "{title.id}",
                id: on_shelf(&cut.rows[row].key.id(), &title.id),
                name: title.name.clone(),
                line: title.facts.concat(),
                kind: c.kind(),
                covers: cut.deck(c, &covers),
                height,
                enter: Enter::Cover(i),
                on: on == Some(Item::Title(i)),
                onpick: |()| send(Msg::Open),
                onfocus: {
                    let id = on_shelf(&cut.rows[row].key.id(), &title.id);
                    move |()| send(Msg::Reached(id.clone()))
                },
            }
        }
    }
}

#[component]
fn OneSentence(says: Says, on: Option<String>) -> Element {
    let acts = says.acts.iter().map(|a| kit::Act {
        id: a.id(),
        label: a.label(),
        icon: a.icon(),
    });
    let on = (says.acts.iter()).position(|a| on.as_deref() == Some(a.id()));
    let does: Rc<[Act]> = says.acts.clone().into();
    let reached = does.clone();
    rsx! {
        SaysPage {
            icon: says.mark,
            quiet: says.mark == "moon",
            sentence: says.sentence,
            line: says.line,
            waits: says.waits,
            acts: acts.collect::<Vec<_>>(),
            on,
            onpress: move |i: usize| send(Msg::Do(does[i])),
            onfocus: move |i: usize| send(Msg::Reached(reached[i].id().to_owned())),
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
            head: None,
            menu: self.menu.props(ctx),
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
                let picture = Layout::of(ctx.settings) == Layout::Picture;
                props.head = picture.then(|| self.head(&cut, ctx));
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
        let page = tree.room_size();
        Some(Msg::Frame(Seen {
            k,
            cover,
            shows,
            page,
            spot: self.menu.spot(PAGE, k, tree),
        }))
    }
}

/// What the shell asks of the titles. They are there while [`Home::shelf`] says so.
impl Titles for Home {
    fn host(&self) -> Option<(&str, u16, &str)> {
        let h = self.host.row()?;
        Some((&h.addr, h.mgmt_port, &h.fp_hex))
    }

    fn pictures(&self, id: &str) -> Pictures {
        self.pictures(id)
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
