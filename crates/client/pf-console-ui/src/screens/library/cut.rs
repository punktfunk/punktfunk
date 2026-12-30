//! What the Games page shows of its host's titles: those a filter, a search and an age limit leave, in
//! the sort's order.
//!
//! A [`Cut`] is made once and kept until something it is made from changes: a page asks several times a
//! frame, of thousands of titles. Things in it are called by their names in the tree: a title by its id,
//! all others by a name that starts with `\0`, which no id does.

use super::{Filter, Place};
use crate::art::{Covers, Pic, Shown};
use crate::collate::{collate, filtered, regroup, GroupBy, GroupKey, SortKey};
use crate::collections::Collection;
use crate::library::{store_label, LibraryGame, LibraryPhase, DESKTOP_ID};
use crate::screens::Ctx;
use crate::view::kit::Title;
use crate::widgets::cover::has_mark;
use crate::widgets::framed::Badge;
use pf_client_core::library::{AgeRating, TileBadge};
use pf_client_core::library_rows;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

const HOUR_MS: u64 = 3_600_000;
const MINUTE_MS: u64 = 60_000;

/// What a cut is made from. Another one of these is another cut.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct From {
    /// The list, by its generation.
    pub(super) list: u64,
    /// Counts the covers that turned out not to load.
    pub(super) failed: u64,
    pub(super) sort: SortKey,
    pub(super) favorites: Vec<String>,
    pub(super) query: String,
    /// The limit that was picked, offered by these titles or not.
    pub(super) age: Option<AgeRating>,
    pub(super) filter: Filter,
}

/// A filter that has something to show.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Pill {
    pub(super) filter: Filter,
    pub(super) label: String,
    /// How much of what the search and the age limit leave it shows.
    pub(super) count: usize,
}

/// A collection, by what its tile is called in the tree.
pub(super) struct Deck {
    pub(super) name: String,
    pub(super) of: Collection,
}

pub(crate) struct Cut {
    pub(super) from: From,
    pub(super) phase: LibraryPhase,
    /// In the host's order. What follows names a title by its place in here.
    pub(super) games: Arc<Vec<LibraryGame>>,
    pub(super) order: u64,
    /// The limits that these titles offer, and the one that applies: `None` is any rating.
    pub(super) limits: Vec<AgeRating>,
    pub(super) age: Option<AgeRating>,
    pub(super) pills: Vec<Pill>,
    /// The filter that applies: another one than was picked where that has nothing to show any more.
    pub(super) filter: Filter,
    /// The titles that show, and what their covers say. Empty while the collections show.
    pub(super) view: Vec<usize>,
    pub(super) titles: Rc<[Title]>,
    pub(super) decks: Vec<Deck>,
    /// How many titles a search goes through.
    pub(super) total: usize,
    /// The letters that titles begin with, in order, and the first title of each, by its place in `view`.
    /// Empty where the sort is not by name or one letter has them all.
    pub(super) letters: Rc<[String]>,
    pub(super) starts: Vec<usize>,
    /// Where in `view` a title is, by its id.
    at: HashMap<String, usize>,
    /// Which of the games wait for a cover rather than show their name.
    pictured: Vec<bool>,
    /// The covers know the order ([`Covers::place`]).
    placed: Cell<bool>,
}

/// The cut in `slot`, made anew where it was made from something else.
pub(super) fn kept(
    slot: &RefCell<Option<Rc<Cut>>>,
    from: From,
    place: &Place,
    covers: &Covers,
    ctx: &Ctx,
) -> Rc<Cut> {
    if let Some(had) = slot.borrow().as_ref().filter(|c| c.from == from) {
        return had.clone();
    }
    let made = Rc::new(Cut::new(from, place, covers, ctx));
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
    fn new(from: From, place: &Place, covers: &Covers, ctx: &Ctx) -> Cut {
        let (phase, games, order) = match place {
            Place::Hidden(h) => (h.phase.clone(), h.games.clone(), h.generation),
            Place::All | Place::Group(..) => {
                let snap = ctx.library.snapshot();
                (snap.phase, snap.games, snap.order)
            }
        };
        let limits = AgeRating::limits(games.iter().flat_map(|g| g.age_ratings.iter().copied()));
        let age = from.age.filter(|a| limits.contains(a));
        let finds = library_rows::finder(&from.query);
        let aged = |g: &LibraryGame| age.is_none_or(|a| a.admits(&g.age_ratings) == Some(true));
        let group = match place {
            Place::Group(key, _) => Some(key),
            Place::All | Place::Hidden(_) => None,
        };
        let mut every = match group {
            None => filtered(&games[..], from.sort, None),
            // What its tile counts: a title that has a platform is in no collection of a store.
            Some(key) => (collate(&games[..], from.sort, Some(GroupBy::Platform)).into_iter())
                .filter(|g| g.key == *key)
                .flat_map(|g| g.games)
                .collect(),
        };
        // The host's desktop is a tile on Home and no title.
        every.retain(|&g| games[g].id != DESKTOP_ID);
        let all: Vec<usize> = every.iter().copied().filter(|&g| aged(&games[g])).collect();
        let found: Vec<usize> = match from.query.trim().is_empty() {
            true => all.clone(),
            false => (all.iter().copied())
                .filter(|&g| finds(&games[g].title))
                .collect(),
        };
        let mut decks = Vec::new();
        let mut pills = Vec::new();
        if let Place::All = place {
            decks = crate::collections::collections(&games, &all);
            pills = offers(&games, &every, &found, &from, decks.len());
        }
        let filter = match pills.iter().any(|p| p.filter == from.filter) {
            true => from.filter.clone(),
            false => Filter::All,
        };
        let view = match &filter {
            Filter::All => found,
            Filter::Favorites => {
                let marked: HashSet<&str> = from.favorites.iter().map(String::as_str).collect();
                let marked = |g: &usize| marked.contains(games[*g].id.as_str());
                found.into_iter().filter(marked).collect()
            }
            Filter::Store(store) => {
                let of = regroup(&games, &found, GroupBy::Store).into_iter();
                let of = of.filter(|g| g.key == GroupKey::Store(store.clone()));
                let kept: HashSet<usize> = found.iter().copied().collect();
                of.flat_map(|g| g.games)
                    .filter(|g| kept.contains(g))
                    .collect()
            }
            Filter::Collections => Vec::new(),
        };
        if filter != Filter::Collections {
            decks = Vec::new();
        }
        let titles = view.iter().map(|&g| title(&games[g], covers)).collect();
        let (letters, starts) = match from.sort {
            SortKey::Title => letters(&games, &view),
            _ => Default::default(),
        };
        Cut {
            at: (view.iter().enumerate())
                .map(|(i, &g)| (games[g].id.clone(), i))
                .collect(),
            decks: (decks.into_iter())
                .map(|of| Deck {
                    name: format!("\0deck {}", of.label),
                    of,
                })
                .collect(),
            total: all.len(),
            pictured: games.iter().map(|g| covers.pictured(g)).collect(),
            phase: match phase {
                // A host whose only entry is its desktop has no titles.
                LibraryPhase::Ready if every.is_empty() && group.is_none() => LibraryPhase::Empty,
                phase => phase,
            },
            placed: Cell::new(false),
            from,
            games,
            order,
            limits,
            age,
            pills,
            filter,
            view,
            titles,
            letters,
            starts,
        }
    }

    /// Where in the page the title called `name` is.
    pub(super) fn place(&self, name: &str) -> Option<usize> {
        self.at.get(name).copied()
    }

    pub(super) fn game(&self, i: usize) -> Option<&LibraryGame> {
        self.games.get(*self.view.get(i)?)
    }

    /// Title `g` waits for a cover rather than show its name.
    pub(super) fn pictured(&self, g: usize) -> bool {
        self.pictured[g]
    }

    pub(super) fn deck(&self, name: &str) -> Option<&Collection> {
        let deck = self.decks.iter().find(|d| d.name == name)?;
        Some(&deck.of)
    }

    /// The covers of collection `c`, each where it is here.
    pub(super) fn fan(&self, c: &Collection, shown: &Shown) -> Vec<Option<Pic>> {
        let ids = c.fan.iter().map(|&g| &self.games[g].id);
        ids.map(|id| shown.get(id)).collect()
    }

    /// The titles whose covers are drawn for what is called `name`.
    pub(super) fn covers_of(&self, name: &str) -> Vec<usize> {
        match (self.place(name), self.deck(name)) {
            (Some(i), _) => vec![self.view[i]],
            (None, Some(deck)) => deck.fan.clone(),
            (None, None) => Vec::new(),
        }
    }

    /// The letter that title `i` begins with, by its place in [`Self::letters`].
    pub(super) fn letter(&self, i: usize) -> Option<usize> {
        self.starts.iter().rposition(|&start| start <= i)
    }

    /// The title that a jump of `by` letters goes to from title `i`. Back goes to the start of its own
    /// letter first.
    pub(super) fn jump(&self, i: usize, by: isize) -> Option<usize> {
        let to = match (self.letter(i), by < 0) {
            (None, true) => return None,
            (None, false) => 0,
            (Some(at), true) if self.starts[at] < i => at,
            (Some(at), true) => at.checked_sub(1)?,
            (Some(at), false) => at + 1,
        };
        self.starts.get(to).copied()
    }

    /// Has `covers` take in those that are done and ask for the rest, first those of `shown`: what the
    /// last frame drew.
    pub(super) fn decode(&self, covers: &mut Covers, shown: Vec<usize>, host: &str, ctx: &Ctx) {
        if !self.placed.replace(true) {
            let fans = self.decks.iter().flat_map(|d| d.of.fan.iter());
            let view: Vec<usize> = self.view.iter().chain(fans).copied().collect();
            covers.place(&view, self.games.len());
        }
        covers.saw(&self.games, shown);
        covers.evict_art();
        covers.sync(ctx.library, host, &self.games, &self.view);
        covers.frame = covers.frame.wrapping_add(1);
    }
}

/// The filters that have something to show of `every` title, whatever the search leaves of it: the most
/// titles first, after the ones that are no store.
fn offers(
    games: &[LibraryGame],
    every: &[usize],
    found: &[usize],
    from: &From,
    decks: usize,
) -> Vec<Pill> {
    use pf_l10n::{client as c, console as m};
    let found: HashSet<usize> = found.iter().copied().collect();
    let shows = |of: &[usize]| of.iter().filter(|g| found.contains(g)).count();
    let pill = |filter, label: &str, count| Pill {
        filter,
        label: label.to_owned(),
        count,
    };
    let mut pills = vec![pill(Filter::All, m::console_lib_filter_all(), found.len())];
    let marked: HashSet<&str> = from.favorites.iter().map(String::as_str).collect();
    let marked: Vec<usize> = (every.iter().copied())
        .filter(|&g| marked.contains(games[g].id.as_str()))
        .collect();
    if !marked.is_empty() {
        let label = c::lib_section_favorites();
        pills.push(pill(Filter::Favorites, label, shows(&marked)));
    }
    if decks > 0 {
        pills.push(pill(
            Filter::Collections,
            c::lib_section_collections(),
            decks,
        ));
    }
    let listed: HashSet<usize> = every.iter().copied().collect();
    let mut stores: Vec<_> = (regroup(games, every, GroupBy::Store).into_iter())
        .filter_map(|mut g| match g.key {
            GroupKey::Store(store) => {
                g.games.retain(|g| listed.contains(g));
                Some((store, g.label, g.games)).filter(|s| !s.2.is_empty())
            }
            GroupKey::Platform(_) | GroupKey::Other | GroupKey::Launchers => None,
        })
        .collect();
    stores.sort_by_key(|(_, _, games)| std::cmp::Reverse(games.len()));
    if stores.len() > 1 {
        let of = |(store, label, games): &(String, String, Vec<usize>)| {
            pill(Filter::Store(store.clone()), label, shows(games))
        };
        pills.extend(stores.iter().map(of));
    }
    pills
}

/// The letters that the titles of `view` begin with, in its order, and the first title of each. Those
/// that open a launcher come before all others and count for none.
fn letters(games: &[LibraryGame], view: &[usize]) -> (Rc<[String]>, Vec<usize>) {
    let (mut letters, mut starts) = (Vec::new(), Vec::new());
    for (i, &g) in view.iter().enumerate() {
        if games[g].leads() {
            continue;
        }
        let letter = letter_of(&games[g].title);
        if letters.last() != Some(&letter) {
            letters.push(letter);
            starts.push(i);
        }
    }
    match letters.len() {
        0 | 1 => Default::default(),
        _ => (letters.into(), starts),
    }
}

/// The letter a sort by name has `title` under: `#` for a digit or a sign before A, and one mark for all
/// that comes after Z.
fn letter_of(title: &str) -> String {
    let first = pf_client_core::collate::sort_title(title).chars().next();
    match first {
        Some(c @ 'a'..='z') => c.to_ascii_uppercase().to_string(),
        Some(c) if c > 'z' => "…".into(),
        _ => "#".into(),
    }
}

/// `g` as a cover takes it. Its line is the store, then how long it was played, else its platform.
fn title(g: &LibraryGame, covers: &Covers) -> Title {
    use pf_l10n::client as c;
    let played = g.stats.as_ref().map_or(0, |s| s.play_time_ms);
    let platform = g.platform.as_deref().map(str::trim);
    let second = match played {
        _ if g.launcher => Some(c::lib_launcher().to_owned()),
        HOUR_MS.. => Some(c::lib_played_hours(played / HOUR_MS)),
        MINUTE_MS.. => Some(c::lib_played_minutes(played / MINUTE_MS)),
        _ => platform.filter(|p| !p.is_empty()).map(str::to_owned),
    };
    let store = store_label(&g.store).to_string();
    let second = second.filter(|s| *s != store);
    Title {
        id: g.id.clone(),
        name: g.title.clone(),
        facts: [Some(store), second].into_iter().flatten().collect(),
        pictured: covers.pictured(g),
        mark: has_mark(&g.icon).then(|| g.icon.clone()),
        badge: badge(g),
        off: false,
    }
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
