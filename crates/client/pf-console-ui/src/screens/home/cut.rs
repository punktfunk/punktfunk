//! What Home shows of the host in use: its rows, and each title as a cover takes it.
//!
//! A [`Cut`] is made once for a list and kept until something it is made from changes. Things in it
//! are called by their names in the tree: the row's, a space, and the title's or the tile's own.

use super::rows::{rows, Holds, Key, Of, Row};
use crate::art::{ArtBudget, Covers, Pic, Shown};
use crate::collections::Collection;
use crate::library::{favorites, store_label, LibraryGame, LibraryPhase};
use crate::model::HostRow;
use crate::screens::Ctx;
use crate::view::kit::{on_shelf, Title};
use crate::widgets::cover::has_mark;
use crate::widgets::framed::Badge;
use pf_client_core::library::TileBadge;
use pf_client_core::library_layout::{home_rows, played};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Titles of each row whose covers come before any other of the list: as many as a screen shows.
const FIRST: usize = 12;
/// Genres named under a cover that has opened.
const GENRES: usize = 3;

/// What a cut is made from. Another one of these is another cut.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct From {
    /// The host, and whether it is this device's own, which has no desktop to stream.
    host: String,
    local: bool,
    /// [`HostRow::unasked`].
    unasked: bool,
    /// The list, or `None` where the shared one is another host's.
    pub(super) list: Option<u64>,
    /// [`Home::failed`](super::state::Home).
    failed: u64,
    order: String,
    favorites: Vec<String>,
    /// The controllers that are on.
    pads: usize,
}

impl From {
    pub(super) fn of(host: &HostRow, failed: u64, ctx: &Ctx) -> From {
        let own = ctx.library.req().host == host.fp_hex;
        From {
            host: host.fp_hex.clone(),
            local: host.local,
            unasked: host.unasked,
            list: own.then(|| ctx.library.generation()),
            failed,
            order: ctx.settings.library_sections.clone(),
            favorites: favorites(ctx.settings, &host.fp_hex),
            pads: ctx.pads.iter().filter(|p| p.held.is_none()).count(),
        }
    }
}

/// Something with focus in a row, by its place there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    /// One of the tiles before the titles of Continue.
    Tile(usize),
    Title(usize),
}

pub(crate) struct Cut {
    pub(super) from: From,
    /// The minute since 1970 that these rows and words are right for.
    minute: Cell<u64>,
    pub(super) phase: LibraryPhase,
    /// In the host's order. What follows names a title by its place in here.
    pub(super) games: Arc<Vec<LibraryGame>>,
    pub(super) order: u64,
    pub(super) rows: Vec<Row>,
    /// What the covers of each row show.
    pub(super) titles: Vec<Rc<[Title]>>,
    at: HashMap<String, usize>,
    pictured: Vec<bool>,
    /// The titles in the order in which their covers are decoded.
    pub(super) view: Vec<usize>,
}

/// The cut in `slot`, made anew where it was made from something else than `from`: a page asks several
/// times a frame, of thousands of titles. In a new minute it is held against one for that minute, and
/// stays where that one shows the same.
pub(super) fn kept(
    slot: &RefCell<Option<Rc<Cut>>>,
    from: From,
    ctx: &Ctx,
    covers: &Covers,
) -> Rc<Cut> {
    let minute = ctx.now_ms / 60_000;
    let had = slot.borrow().clone().filter(|c| c.from == from);
    if let Some(had) = had.as_ref().filter(|c| c.minute.get() == minute) {
        return had.clone();
    }
    let made = Rc::new(Cut::new(from, minute, ctx, covers));
    if let Some(had) = had.filter(|had| had.shows_as(&made)) {
        had.minute.set(minute);
        return had;
    }
    *slot.borrow_mut() = Some(made.clone());
    made
}

impl PartialEq for Cut {
    /// One cut is another only where it was made anew.
    fn eq(&self, other: &Cut) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Cut {
    fn new(from: From, minute: u64, ctx: &Ctx, covers: &Covers) -> Cut {
        let snap = ctx.library.snapshot();
        let (phase, games) = match from.list {
            // The list may have failed before the host had a chance to answer.
            Some(_) if from.unasked && matches!(snap.phase, LibraryPhase::Error { .. }) => {
                (LibraryPhase::Loading, snap.games)
            }
            Some(_) => (snap.phase, snap.games),
            None => (LibraryPhase::Loading, Arc::default()),
        };
        let now_ms = minute * 60_000;
        let rows = rows(&Of {
            games: &games,
            favorites: &from.favorites,
            order: &home_rows(&from.order),
            desktop: !from.local,
            pads: from.pads,
            now_ms,
        });
        let cover = |g: &LibraryGame, key: &Key| Title {
            id: g.id.clone(),
            name: g.title.clone(),
            facts: facts(g, key, now_ms),
            pictured: covers.pictured(g),
            mark: has_mark(&g.icon).then(|| g.icon.clone()),
            badge: badge(g),
            off: false,
        };
        let titles = rows.iter().map(|row| match &row.holds {
            Holds::Titles(of) => of.iter().map(|&g| cover(&games[g], &row.key)).collect(),
            Holds::Collections(of) => (of.iter())
                .map(|c| Title {
                    id: c.label.clone(),
                    name: c.label.clone(),
                    facts: vec![pf_l10n::client::lib_collection_titles(c.count as u64)],
                    ..Title::default()
                })
                .collect(),
        });
        let titles = titles.collect();
        let of = |row: &Row| match &row.holds {
            Holds::Titles(of) => of.clone(),
            Holds::Collections(of) => of.iter().flat_map(|c| c.fan.clone()).collect(),
        };
        let all: Vec<Vec<usize>> = rows.iter().map(of).collect();
        let part =
            |from: usize, to: usize| all.iter().flat_map(move |r| r.iter().take(to).skip(from));
        let view = part(0, FIRST).chain(part(FIRST, usize::MAX)).copied();
        Cut {
            view: view.collect(),
            at: (games.iter().enumerate())
                .map(|(i, g)| (g.id.clone(), i))
                .collect(),
            pictured: games.iter().map(|g| covers.pictured(g)).collect(),
            phase,
            order: snap.order,
            games,
            rows,
            titles,
            minute: Cell::new(minute),
            from,
        }
    }

    /// Whether one that was made from the same things for another minute shows the same.
    fn shows_as(&self, other: &Cut) -> bool {
        self.rows == other.rows && self.titles == other.titles && self.pictured == other.pictured
    }

    /// Whether the titles of both are those of one host.
    pub(super) fn of_one_host(&self, other: &Cut) -> bool {
        self.from.host == other.from.host
    }

    pub(super) fn host(&self) -> &str {
        &self.from.host
    }

    /// The host has a desktop to stream.
    pub(super) fn desktop(&self) -> bool {
        !self.from.local
    }

    /// Has `covers` take in those that are done and ask for the rest, first those of `shown`: what the
    /// last frame drew, at `k` px a design unit.
    pub(super) fn decode(&self, covers: &mut Covers, shown: &[usize], k: f64, ctx: &Ctx) {
        (covers.art_k, covers.t, covers.art_budget) = (k, ctx.t, ArtBudget::of(ctx.device));
        covers.place(&self.view, self.games.len());
        covers.saw(&self.games, shown.to_vec());
        covers.evict_art();
        covers.sync(ctx.library, self.host(), &self.games, &self.view);
        covers.frame = covers.frame.wrapping_add(1);
    }

    /// Continue is the first row. This device's own host has none until something was played.
    pub(super) fn leads(&self) -> bool {
        self.rows.first().is_some_and(|r| r.key == Key::Continue)
    }

    /// Title `g` waits for a cover rather than show its name.
    pub(super) fn pictured(&self, g: usize) -> bool {
        self.pictured[g]
    }

    /// The row called `id`.
    pub(super) fn row(&self, id: &str) -> Option<usize> {
        self.rows.iter().position(|r| r.key.id() == id)
    }

    /// What is called `name` in the tree. `tiles` are what those of Continue are called.
    pub(super) fn find(&self, name: &str, tiles: &[String]) -> Option<(usize, Item)> {
        let (row, id) = name.split_once(' ')?;
        let row = self.row(row)?;
        let tile = tiles.iter().position(|t| t == id);
        let tile = tile.filter(|_| self.rows[row].key == Key::Continue);
        let title = || self.titles[row].iter().position(|t| t.id == id);
        Some((
            row,
            (tile.map(Item::Tile)).or_else(|| title().map(Item::Title))?,
        ))
    }

    /// What `item` of a row is called in the tree.
    pub(super) fn name(&self, (row, item): (usize, Item), tiles: &[String]) -> String {
        let id = match item {
            Item::Tile(i) => tiles[i].as_str(),
            Item::Title(i) => self.titles[row][i].id.as_str(),
        };
        on_shelf(&self.rows[row].key.id(), id)
    }

    /// The title that is item `i` of a row, by its place in the host's list.
    pub(super) fn game(&self, row: usize, i: usize) -> Option<usize> {
        match &self.rows.get(row)?.holds {
            Holds::Titles(of) => of.get(i).copied(),
            Holds::Collections(_) => None,
        }
    }

    /// The titles whose covers item `i` of a row shows, by their place in the host's list: its own, or
    /// those of a collection.
    pub(super) fn covers(&self, row: usize, i: usize) -> &[usize] {
        let of = self.rows.get(row).and_then(|row| match &row.holds {
            Holds::Titles(of) => of.get(i..=i),
            Holds::Collections(of) => of.get(i).map(|c| &c.fan[..]),
        });
        of.unwrap_or_default()
    }

    /// The covers of collection `c`, each where it is here.
    pub(super) fn deck(&self, c: &Collection, shown: &Shown) -> Vec<Option<Pic>> {
        let ids = c.fan.iter().map(|&g| &self.games[g].id);
        ids.map(|id| shown.get(id)).collect()
    }

    /// [`Self::covers`] for what is called `name` in the tree.
    pub(super) fn covers_of(&self, name: &str) -> Vec<usize> {
        if let Some(own) = self.drawn(name) {
            return vec![own];
        }
        match self.find(name, &[]) {
            Some((row, Item::Title(i))) => self.covers(row, i).to_vec(),
            _ => Vec::new(),
        }
    }

    /// The title whose cover is called `name` in the tree.
    pub(super) fn drawn(&self, name: &str) -> Option<usize> {
        self.at.get(name.split_once(' ')?.1).copied()
    }

    /// Title `id` of the list.
    pub(super) fn listed(&self, id: &str) -> Option<&LibraryGame> {
        self.games.get(*self.at.get(id)?)
    }

    /// Where focus is on arrival: the first title of Continue, else its first tile, else the first
    /// title there is.
    pub(super) fn seat(&self, tiles: &[String]) -> Option<String> {
        let first =
            |row: usize| Some((row, Item::Title(0))).filter(|_| !self.titles[row].is_empty());
        let tile = Some((0, Item::Tile(0))).filter(|_| !tiles.is_empty());
        let at = match self.leads() {
            true => first(0).or(tile),
            false => None,
        };
        let at = at.or_else(|| (0..self.rows.len()).find_map(first))?;
        Some(self.name(at, tiles))
    }
}

/// The line under a cover: when the title was played and for how long, else where it comes from, and
/// what kind of game it is. A cover that never opens has room for less. For playing together it is how
/// many can.
fn facts(g: &LibraryGame, key: &Key, now_ms: u64) -> Vec<String> {
    use pf_client_core::library_layout::HomeRow;
    let store = || store_label(&g.store).to_string();
    let opens = *key == Key::Continue;
    if let (Key::Row(HomeRow::Together), Some(n)) = (key, g.players) {
        return vec![pf_l10n::client::lib_players_up_to(n.into()), store()];
    }
    let mut facts = g
        .stats
        .as_ref()
        .map_or_else(Vec::new, |s| played(s, now_ms));
    if !opens && !facts.is_empty() {
        facts.truncate(1);
        return facts;
    }
    if facts.is_empty() {
        facts.push(store());
    }
    let genres = g.genres.iter().take(if opens { GENRES } else { 1 });
    let genres: Vec<&str> = genres.map(String::as_str).collect();
    facts.extend((!genres.is_empty()).then(|| genres.join(", ")));
    facts
}

/// What a cover says over its picture: that the title runs, else how its files are.
fn badge(g: &LibraryGame) -> Option<Badge> {
    if g.running {
        return Some(Badge {
            words: pf_l10n::client::lib_badge_running().into(),
            icon: None,
            runs: true,
        });
    }
    let files = g.install.as_ref()?;
    let of = TileBadge::for_title(Some(&files.install), files.download.as_ref())?;
    let icon = match of.icon {
        "alert" => "triangle-alert",
        name => name,
    };
    Some(Badge {
        words: of.text.to_string(),
        icon: crate::icons::by_name(icon),
        runs: false,
    })
}
