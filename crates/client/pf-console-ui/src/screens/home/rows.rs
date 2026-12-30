//! Home's rows as plain values: what the host in use has to play, and why each title is in its row.
//!
//! Continue leads whatever order is stored, and what runs leads in it. After Continue come the rows that
//! are switched on and have titles. A title can be in more than one of them. Nothing here draws or asks
//! a host.

use crate::collate::{filtered, Collatable, SortKey};
use crate::collections::{collections, Collection};
use crate::library::{LibraryGame, DESKTOP_ID};
use pf_client_core::library_layout::HomeRow;
use pf_client_core::library_rows;

/// Play again holds what nobody has started for this long, and Recently added what came within it: 30
/// days, from which on a span is told in months ([`pf_client_core::library_layout::ago`]).
const LONG_AGO_MS: u64 = 30 * 86_400_000;
/// As many controllers, and as many players, as playing together takes.
const TOGETHER: usize = 2;

/// Which row it is. A genre's is named by the genre in small letters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Key {
    Continue,
    Row(HomeRow),
    Genre(String),
}

impl Key {
    /// The row's name in the tree, and what the state calls it by. There is no space in it.
    pub(crate) fn id(&self) -> String {
        match self {
            Key::Continue => "continue".into(),
            Key::Row(row) => row.id().into(),
            Key::Genre(genre) => format!("genre:{}", genre.replace(' ', "_")),
        }
    }
}

/// A row's heading, as Home and the list of its rows both write it. A genre has its own name.
pub(crate) fn name(row: HomeRow) -> &'static str {
    use pf_l10n::{client as c, console as m};
    match row {
        HomeRow::Together => m::console_home_together(),
        HomeRow::RecentlyAdded => m::console_home_recently_added(),
        HomeRow::Favorites => c::lib_section_favorites(),
        HomeRow::NotPlayed => m::console_home_not_played(),
        HomeRow::PlayAgain => m::console_home_play_again(),
        HomeRow::Collections => c::lib_section_collections(),
        HomeRow::Launchers => c::lib_section_launchers(),
        HomeRow::Genres => m::console_home_genres(),
    }
}

#[derive(PartialEq)]
pub(crate) enum Holds {
    /// By their place in the host's list.
    Titles(Vec<usize>),
    Collections(Vec<Collection>),
}

#[derive(PartialEq)]
pub(crate) struct Row {
    pub(crate) key: Key,
    pub(crate) name: String,
    /// After the name, and quieter: why these titles, where the name leaves that open.
    pub(crate) note: Option<String>,
    pub(crate) holds: Holds,
}

/// What Home's rows are made of.
pub(crate) struct Of<'a> {
    pub(crate) games: &'a [LibraryGame],
    /// By their ids, as this device marked them on this host.
    pub(crate) favorites: &'a [String],
    pub(crate) order: &'a [(HomeRow, bool)],
    /// The host has a desktop to stream, so that Continue is there without a title too.
    pub(crate) desktop: bool,
    /// The controllers that are on.
    pub(crate) pads: usize,
    pub(crate) now_ms: u64,
}

/// The rows from the top down. Continue comes without the desktop, which stands before its titles.
pub(crate) fn rows(of: &Of) -> Vec<Row> {
    let games = of.games;
    let all = |_: usize| true;
    let titles = |keep: &dyn Fn(&LibraryGame) -> bool| -> Vec<usize> {
        let playable = |g: &LibraryGame| !g.launcher && g.id != DESKTOP_ID;
        let kept = |i: &usize| playable(&games[*i]) && keep(&games[*i]);
        (0..games.len()).filter(kept).collect()
    };
    let row = |key: Key, name: &str, titles: Vec<usize>| Row {
        key,
        name: name.to_owned(),
        note: None,
        holds: Holds::Titles(titles),
    };
    // What runs needs no play numbers: a host can run a title and have none of it.
    let mut going = titles(&|g| g.running);
    going.sort_by_key(|&i| std::cmp::Reverse(games[i].last_played_ms()));
    going.extend(library_rows::recent(games, |i| !games[i].running));
    let mut out = Vec::new();
    if of.desktop || !going.is_empty() {
        let name = pf_l10n::console::console_home_continue();
        out.push(row(Key::Continue, name, going));
    }
    for (kind, _) in of.order.iter().filter(|(_, on)| *on) {
        let own = |titles| row(Key::Row(*kind), name(*kind), titles);
        let made = match kind {
            HomeRow::Together => {
                let several = |g: &LibraryGame| g.players.is_some_and(|n| n as usize >= TOGETHER);
                let on = of.pads >= TOGETHER;
                Row {
                    note: Some(pf_l10n::console::console_home_together_note(of.pads as u64)),
                    ..own(if on { titles(&several) } else { Vec::new() })
                }
            }
            HomeRow::RecentlyAdded => {
                // A title with no time, or 0, can be years old.
                let since = of.now_ms.saturating_sub(LONG_AGO_MS).max(1);
                let seen = |g: &LibraryGame| g.first_seen_unix_ms.unwrap_or(0);
                let mut titles = titles(&|g| seen(g) >= since);
                titles.sort_by_key(|&i| std::cmp::Reverse(seen(&games[i])));
                own(titles)
            }
            HomeRow::Favorites => {
                let sort = SortKey::HostOrder;
                own(library_rows::favorites(games, sort, of.favorites, all))
            }
            HomeRow::NotPlayed => own(titles(&|g| g.last_played_ms() == 0 && !g.running)),
            HomeRow::PlayAgain => {
                let before = of.now_ms.saturating_sub(LONG_AGO_MS);
                let mut titles = titles(&|g| (1..=before).contains(&g.last_played_ms()));
                titles.sort_by_key(|&i| std::cmp::Reverse(games[i].play_time_ms()));
                Row {
                    note: Some(pf_l10n::console::console_home_play_again_note().into()),
                    ..own(titles)
                }
            }
            HomeRow::Launchers => own((0..games.len()).filter(|&i| games[i].launcher).collect()),
            HomeRow::Collections => Row {
                holds: Holds::Collections(collections(
                    games,
                    &filtered(games, SortKey::HostOrder, None),
                )),
                ..own(Vec::new())
            },
            HomeRow::Genres => {
                out.extend(genres(games));
                continue;
            }
        };
        let some = match &made.holds {
            Holds::Titles(titles) => !titles.is_empty(),
            Holds::Collections(all) => !all.is_empty(),
        };
        out.extend(some.then_some(made));
    }
    out
}

/// A row for each genre, the one with most titles first and two as large by their names. Sources
/// spell a genre in more ways than one, so letters of either case are one genre.
fn genres(games: &[LibraryGame]) -> Vec<Row> {
    let mut all: Vec<(String, String, Vec<usize>)> = Vec::new();
    for (i, g) in games.iter().enumerate() {
        if g.leads() {
            continue;
        }
        for name in g.genres.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            let key = name.to_lowercase();
            match all.iter_mut().find(|(has, ..)| *has == key) {
                Some((.., titles)) if titles.last() == Some(&i) => {}
                Some((.., titles)) => titles.push(i),
                None => all.push((key, name.to_owned(), vec![i])),
            }
        }
    }
    all.sort_by(|a, b| (b.2.len().cmp(&a.2.len())).then_with(|| a.0.cmp(&b.0)));
    let row = |(key, name, titles)| Row {
        key: Key::Genre(key),
        name,
        note: None,
        holds: Holds::Titles(titles),
    };
    all.into_iter().map(row).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::library::GameStats;
    use pf_client_core::library_layout::home_rows;

    const DAY: u64 = 86_400_000;
    const NOW: u64 = 1_000 * DAY;

    fn game(id: &str) -> LibraryGame {
        LibraryGame {
            id: id.into(),
            title: id.into(),
            store: "steam".into(),
            ..Default::default()
        }
    }

    /// `id`, last started so many days ago and played for so many hours.
    fn played(id: &str, days: u64, hours: u64) -> LibraryGame {
        LibraryGame {
            stats: Some(GameStats {
                last_played_unix_ms: NOW - days * DAY,
                play_time_ms: hours * 3_600_000,
                ..Default::default()
            }),
            ..game(id)
        }
    }

    struct Given {
        games: Vec<LibraryGame>,
        favorites: Vec<String>,
        stored: &'static str,
        desktop: bool,
        pads: usize,
    }

    impl Given {
        fn new(games: impl IntoIterator<Item = LibraryGame>) -> Given {
            Given {
                games: games.into_iter().collect(),
                favorites: Vec::new(),
                stored: "",
                desktop: true,
                pads: 1,
            }
        }

        fn rows(&self) -> Vec<Row> {
            rows(&Of {
                games: &self.games,
                favorites: &self.favorites,
                order: &home_rows(self.stored),
                desktop: self.desktop,
                pads: self.pads,
                now_ms: NOW,
            })
        }

        /// Each row by its id, with the titles it holds or the names of its collections.
        fn read(&self) -> Vec<(String, Vec<String>)> {
            let held = |holds: Holds| match holds {
                Holds::Titles(all) => all.iter().map(|&i| self.games[i].id.clone()).collect(),
                Holds::Collections(all) => all.into_iter().map(|c| c.label).collect(),
            };
            let rows = self.rows().into_iter();
            rows.map(|r| (r.key.id(), held(r.holds))).collect()
        }

        fn row(&self, id: &str) -> Option<Vec<String>> {
            let mut rows = self.read().into_iter();
            rows.find(|(has, _)| has == id).map(|(_, held)| held)
        }
    }

    #[test]
    fn continue_leads_with_what_was_played_last() {
        let desk = LibraryGame {
            launcher: true,
            ..game(DESKTOP_ID)
        };
        let games = [desk, played("a", 9, 1), game("b"), played("c", 1, 1)];
        let mut given = Given::new(games);
        given.stored = "launchers,favorites,desktops,-recent";
        given.favorites = vec!["b".into()];
        assert_eq!(
            given.read()[0],
            ("continue".into(), vec!["c".into(), "a".into()]),
            "over every stored row, and no switch of the Games tab hides it"
        );
        assert_eq!(given.row("favorites").unwrap(), ["b"]);
    }

    /// Whether it has play numbers or not, and with no desktop too. Of two the one played last is first.
    #[test]
    fn a_title_that_runs_leads_continue() {
        let up = |g: LibraryGame| LibraryGame { running: true, ..g };
        let games = [
            played("today", 0, 1),
            up(game("never")),
            up(played("old", 90, 1)),
        ];
        let mut given = Given::new(games);
        assert_eq!(given.row("continue").unwrap(), ["old", "never", "today"]);
        assert_eq!(given.row("not_played"), None, "it is played now");
        given.desktop = false;
        given.games = vec![up(game("never"))];
        assert_eq!(given.row("continue").unwrap(), ["never"]);
    }

    /// The desktop alone is a Home. A host with neither a desktop nor a title has no row at all.
    #[test]
    fn a_host_without_titles_has_its_desktop() {
        let mut given = Given::new([]);
        assert_eq!(given.read(), [("continue".to_string(), vec![])]);
        given.desktop = false;
        assert!(given.read().is_empty());
        given.games = vec![game("a")];
        assert_eq!(given.read()[0].0, "not_played");
    }

    #[test]
    fn a_title_is_played_again_after_a_month_by_the_time_it_had() {
        let games = [
            game("never"),
            played("yesterday", 1, 90),
            played("month", 30, 2),
            played("year", 365, 41),
            played("almost", 29, 5),
        ];
        let given = Given::new(games);
        assert_eq!(given.row("play_again").unwrap(), ["year", "month"]);
        assert_eq!(given.row("not_played").unwrap(), ["never"]);
    }

    /// Newest first. A title that was there before its host kept the time has 0 or no time at all, and
    /// none of those is new.
    #[test]
    fn a_title_is_new_for_a_month_after_its_host_first_had_it() {
        let seen = |id: &str, at| LibraryGame {
            first_seen_unix_ms: at,
            ..game(id)
        };
        let launcher = LibraryGame {
            launcher: true,
            ..seen("launcher", Some(NOW))
        };
        let old = [
            seen("before", Some(0)),
            seen("untold", None),
            seen("last month", Some(NOW - 31 * DAY)),
            launcher,
        ];
        let mut given = Given::new(old.clone());
        assert_eq!(given.row("recently_added"), None, "nothing is new");
        given.games.extend([
            seen("month", Some(NOW - 30 * DAY)),
            seen("today", Some(NOW)),
            seen("week", Some(NOW - 7 * DAY)),
        ]);
        let new = given.row("recently_added").unwrap();
        assert_eq!(new, ["today", "week", "month"]);
        assert_eq!(given.read()[1].0, "recently_added", "right under Continue");
        given.stored = "-recently_added";
        assert_eq!(given.row("recently_added"), None, "switched off");
    }

    #[test]
    fn playing_together_takes_two_controllers_and_a_title_for_two() {
        let of = |id: &str, players| LibraryGame {
            players,
            ..game(id)
        };
        let games = [of("one", Some(1)), of("four", Some(4)), of("unknown", None)];
        let mut given = Given::new(games);
        assert_eq!(given.row("together"), None, "one controller");
        given.pads = 2;
        assert_eq!(given.row("together").unwrap(), ["four"]);
        assert_eq!(given.read()[1].0, "together", "right under Continue");
        let note = given.rows().swap_remove(1).note;
        assert_eq!(note.as_deref(), Some("2 controllers are on"));
        given.games.remove(1);
        assert_eq!(given.row("together"), None, "no title for two");
    }

    #[test]
    fn a_genre_is_one_row_however_it_is_spelled() {
        let of = |id: &str, genres: &[&str]| LibraryGame {
            genres: genres.iter().map(|g| g.to_string()).collect(),
            ..game(id)
        };
        let launcher = LibraryGame {
            launcher: true,
            ..of("l", &["Racing"])
        };
        let games = [
            launcher,
            of("a", &["Puzzle", "Racing"]),
            of("b", &["racing ", "Racing", ""]),
            of("c", &["Action"]),
        ];
        let given = Given::new(games);
        let rows: Vec<_> = given.read().split_off(3);
        let genre = |id: &str, held: &[&str]| {
            let held = held.iter().map(|h| h.to_string()).collect();
            (id.to_string(), held)
        };
        assert_eq!(
            rows,
            [
                genre("genre:racing", &["a", "b"]),
                genre("genre:action", &["c"]),
                genre("genre:puzzle", &["a"]),
            ]
        );
        assert_eq!(given.rows()[3].name, "Racing", "as the first one wrote it");
    }

    #[test]
    fn launchers_and_collections_are_rows_of_their_own() {
        let launcher = LibraryGame {
            launcher: true,
            ..game("l")
        };
        let ps2 = LibraryGame {
            platform: Some("PS2".into()),
            ..game("p")
        };
        let mut given = Given::new([launcher, ps2, game("s")]);
        assert_eq!(given.row("launchers").unwrap(), ["l"]);
        assert_eq!(given.row("collections").unwrap(), ["PS2", "Steam"]);
        assert_eq!(given.row("not_played").unwrap(), ["p", "s"]);
        given.games.remove(1);
        assert_eq!(given.row("collections"), None, "one group is every title");
    }

    /// The stored order is Home's, a row that is switched off stays away, and a value from before
    /// Home had rows of its own still reads.
    #[test]
    fn the_stored_order_is_homes() {
        let launcher = LibraryGame {
            launcher: true,
            ..game("l")
        };
        let racing = LibraryGame {
            genres: vec!["Racing".into()],
            ..game("r")
        };
        let mut given = Given::new([launcher, racing, played("a", 90, 1)]);
        given.favorites = vec!["a".into()];
        let ids = |given: &Given| -> Vec<String> {
            given.read().into_iter().skip(1).map(|(id, _)| id).collect()
        };
        assert_eq!(
            ids(&given),
            [
                "favorites",
                "not_played",
                "play_again",
                "launchers",
                "genre:racing"
            ]
        );
        given.stored = "genres,launchers,-not_played,play_again,favorites";
        assert_eq!(
            ids(&given),
            ["genre:racing", "launchers", "play_again", "favorites"]
        );
        given.stored = "desktops,recent,-favorites,launchers,-collections,games";
        assert_eq!(
            ids(&given),
            ["not_played", "play_again", "launchers", "genre:racing"]
        );
    }
}
