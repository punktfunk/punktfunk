//! The Library's rows as plain values: each section the device keeps on, in its order
//! (`design/apple-touch-ui-overhaul.md` §2.5; its D6 and P6 are cited below). The Games grid
//! is cut into rows of `columns` posters, so one virtualized list scrolls a library of
//! thousands without building a widget per title.

use crate::collate::{self, Collatable, GroupBy, GroupKey, SortKey};
use crate::library::{badge_label, GameEntry, DESKTOP_ID};
use crate::library_layout::Section;
use pf_l10n::client;
use punktfunk_core::age_rating::AgeRating;
use std::borrow::Cow;
use std::collections::HashSet;

/// Recently played shows at most this many titles (design D6).
pub const RECENT_MAX: usize = 12;

/// One poster slot: a title from the catalog, or the host's desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tile {
    Game(usize),
    /// The host itself, streamed with no launch. Leads the Games grid when Desktops is off, so
    /// the Library is never a dead end.
    Desktop,
}

/// What a poster says under its title (design P6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Caption {
    None,
    LastPlayed,
    PlayTime,
}

impl Caption {
    /// The line under `g`'s title at `now_ms` (Unix): when it was last played, or for how
    /// long. Nothing for a title never played here.
    pub fn text(self, g: &GameEntry, now_ms: u64) -> Option<String> {
        let s = g.stats.as_ref()?;
        match self {
            Caption::LastPlayed if s.last_played_unix_ms > 0 => Some(crate::library_layout::ago(
                now_ms.saturating_sub(s.last_played_unix_ms),
            )),
            Caption::PlayTime if s.play_time_ms > 0 => Some(match s.play_time_ms / 3_600_000 {
                0 => client::lib_played_under_hour().into(),
                h => client::lib_played_hours_short(h),
            }),
            _ => None,
        }
    }

    /// The whole line under `g`'s title: where it is from, then [`Caption::text`].
    pub fn meta(self, g: &GameEntry, now_ms: u64) -> String {
        tile_meta(g, self.text(g, now_ms).as_deref()).into_owned()
    }
}

/// The line under a poster's title, for any front-end's model: "Launcher" or the badge's
/// word, then `stat` after a dot where the sort or the row has one for this title. Both
/// lines under a poster are always filled, so every tile stands the same height. Borrowed
/// unless there is a stat to join.
pub fn tile_meta<'a, T: Collatable>(g: &'a T, stat: Option<&str>) -> Cow<'a, str> {
    let origin = if g.is_launcher() {
        client::lib_launcher()
    } else {
        badge_label(g.store(), g.platform())
    };
    match stat {
        Some(stat) if !stat.is_empty() => Cow::Owned(format!("{origin} \u{b7} {stat}")),
        _ => Cow::Borrowed(origin),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Heading(String),
    /// One wide tile per paired host, each named by what it shows. A tile binds its host by
    /// index, so a changed host list must rebind the band.
    Desktops(Vec<String>),
    /// A horizontal band of posters.
    Band {
        tiles: Vec<Tile>,
        caption: Caption,
    },
    /// One row of the Games grid.
    Posters {
        tiles: Vec<Tile>,
        caption: Caption,
    },
}

pub struct Layout<'a> {
    pub games: &'a [GameEntry],
    pub sections: &'a [(Section, bool)],
    pub favorites: &'a [String],
    /// The ids this device can resume ([`crate::library::RunningGame::resumable`]): the row
    /// above every section.
    pub resumable: &'a [String],
    pub sort: SortKey,
    pub group: Option<GroupBy>,
    pub search: &'a str,
    /// The strictest rating shown; a title with none is then left out.
    pub age: Option<AgeRating>,
    pub columns: usize,
    /// What each paired host's Desktops tile shows, in order.
    pub desktops: Vec<String>,
    /// The shelf's host has a desktop to stream; this device's own host has none.
    pub own_desktop: bool,
}

impl Layout<'_> {
    /// Which titles show, by index: every one the search finds ([`finder`]) within the age
    /// filter, never the desktop entry. One pass, so each title is folded once however many
    /// sections ask.
    fn listed(&self) -> Vec<bool> {
        let finds = finder(self.search);
        (self.games.iter())
            .map(|g| {
                let of_age = |a: AgeRating| a.admits(&g.age_ratings) == Some(true);
                g.id != DESKTOP_ID
                    && self.age.is_none_or(of_age)
                    && (self.search.is_empty() || finds(&g.title))
            })
            .collect()
    }

    fn sort_caption(&self) -> Caption {
        match self.sort {
            SortKey::Recent => Caption::LastPlayed,
            SortKey::PlayTime => Caption::PlayTime,
            _ => Caption::None,
        }
    }
}

/// The rows for one shelf, the Running row first. An empty section hides; Desktops ignores
/// the search. The grid leads with the shelf host's desktop when Desktops does not show and
/// the host has one to stream.
/// One sort serves every section when the grid is not grouped.
pub fn rows(l: &Layout) -> Vec<Row> {
    let mut out = Vec::new();
    let listed = l.listed();
    let shown = |i: usize| listed[i];
    let groups = collate::collate(l.games, l.sort, None);
    let desktops_on = l
        .sections
        .iter()
        .any(|(s, on)| *s == Section::Desktops && *on && !l.desktops.is_empty());
    for (section, on) in std::iter::once(&(Section::Running, true)).chain(l.sections) {
        if !on {
            continue;
        }
        let band = |tiles: Vec<Tile>, caption: Caption, title: &str, out: &mut Vec<Row>| {
            if !tiles.is_empty() {
                out.push(Row::Heading(title.into()));
                out.push(Row::Band { tiles, caption });
            }
        };
        match section {
            Section::Desktops if !l.desktops.is_empty() => {
                out.push(Row::Heading(client::lib_section_desktops().into()));
                out.push(Row::Desktops(l.desktops.clone()));
            }
            Section::Running => {
                let tiles = (0..l.games.len())
                    .filter(|&i| shown(i) && l.resumable.contains(&l.games[i].id))
                    .map(Tile::Game)
                    .collect();
                band(tiles, Caption::None, section.label(), &mut out);
            }
            Section::Recent => {
                let tiles = recent(l.games, shown).into_iter().map(Tile::Game).collect();
                band(
                    tiles,
                    Caption::LastPlayed,
                    client::lib_section_recent(),
                    &mut out,
                );
            }
            Section::Favorites => {
                let tiles = (favorites(l.games, l.sort, l.favorites, shown).into_iter())
                    .map(Tile::Game)
                    .collect();
                band(
                    tiles,
                    l.sort_caption(),
                    client::lib_section_favorites(),
                    &mut out,
                );
            }
            Section::Launchers => {
                let tiles = groups
                    .iter()
                    .filter(|g| g.key == GroupKey::Launchers)
                    .flat_map(|g| g.games.iter().copied())
                    .filter(|&i| shown(i))
                    .map(Tile::Game)
                    .collect();
                band(
                    tiles,
                    Caption::None,
                    client::lib_section_launchers(),
                    &mut out,
                );
            }
            Section::Games => {
                let lead_desktop = !desktops_on && l.own_desktop;
                games(l, &listed, &groups, lead_desktop, &mut out)
            }
            // The console's; the desktop shell groups the grid instead.
            Section::Collections | Section::Desktops => {}
        }
    }
    out
}

/// What a profile hides, under `heading`: one grid in the shelf's sort, launchers too, no
/// desktop.
pub fn hidden(
    games: &[GameEntry],
    sort: SortKey,
    search: &str,
    columns: usize,
    heading: String,
) -> Vec<Row> {
    let l = Layout {
        games,
        sections: &[],
        favorites: &[],
        resumable: &[],
        sort,
        group: None,
        search,
        age: None,
        columns,
        desktops: Vec::new(),
        own_desktop: false,
    };
    let listed = l.listed();
    let tiles: Vec<Tile> = collate::collate(games, sort, None)
        .into_iter()
        .flat_map(|g| g.games)
        .filter(|&i| listed[i])
        .map(Tile::Game)
        .collect();
    if tiles.is_empty() {
        return Vec::new();
    }
    let caption = l.sort_caption();
    let mut out = vec![Row::Heading(heading)];
    out.extend(tiles.chunks(columns.max(1)).map(|chunk| Row::Posters {
        tiles: chunk.to_vec(),
        caption,
    }));
    out
}

/// The grid, grouped when asked, chunked into rows of posters. `ungrouped` is the shelf's
/// [`collate::collate`] with no grouping, which an ungrouped grid reuses.
fn games(
    l: &Layout,
    listed: &[bool],
    ungrouped: &[collate::Group],
    lead_desktop: bool,
    out: &mut Vec<Row>,
) {
    let caption = l.sort_caption();
    let columns = l.columns.max(1);
    let mut first = true;
    let grouped;
    let groups = match l.group {
        None => ungrouped,
        Some(by) => {
            grouped = collate::collate(l.games, l.sort, Some(by));
            &grouped[..]
        }
    };
    for group in groups {
        if group.key == GroupKey::Launchers {
            continue;
        }
        let mut tiles: Vec<Tile> = (group.games.iter().copied())
            .filter(|&i| listed[i])
            .map(Tile::Game)
            .collect();
        if first && lead_desktop && l.search.is_empty() {
            tiles.insert(0, Tile::Desktop);
        }
        if tiles.is_empty() {
            continue;
        }
        let heading = match l.group {
            Some(_) => group.label.clone(),
            None => client::lib_section_games().into(),
        };
        out.push(Row::Heading(heading));
        for chunk in tiles.chunks(columns) {
            out.push(Row::Posters {
                tiles: chunk.to_vec(),
                caption,
            });
        }
        first = false;
    }
    if first && lead_desktop && l.search.is_empty() {
        // No titles at all: the desktop still has a place to be pressed.
        out.push(Row::Heading(client::lib_section_games().into()));
        out.push(Row::Posters {
            tiles: vec![Tile::Desktop],
            caption,
        });
    }
}

/// What a library search finds, on every front-end: a title whose fold contains the fold of
/// `query`, trimmed. [`punktfunk_core::search::fold`] folds case, width and kana, so ゼルダ,
/// ぜるだ and ｾﾞﾙﾀﾞ find one title. The query folds once.
pub fn finder(query: &str) -> impl Fn(&str) -> bool + use<> {
    let needle = punktfunk_core::search::fold(query.trim());
    move |title: &str| punktfunk_core::search::fold(title).contains(&needle)
}

/// Recently played, for any front-end's model: the titles `shown` keeps that were launched,
/// newest first, a tie in host order, at most [`RECENT_MAX`]. Games only: a launcher keeps
/// its own row.
pub fn recent<T: Collatable>(games: &[T], shown: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut played: Vec<(std::cmp::Reverse<u64>, usize)> = (games.iter().enumerate())
        .filter(|&(i, g)| shown(i) && !g.is_launcher() && g.id() != DESKTOP_ID)
        .map(|(i, g)| (std::cmp::Reverse(g.last_played_ms()), i))
        .filter(|&(at, _)| at.0 > 0)
        .collect();
    if played.len() > RECENT_MAX {
        played.select_nth_unstable(RECENT_MAX);
        played.truncate(RECENT_MAX);
    }
    played.sort_unstable();
    played.into_iter().map(|(_, i)| i).collect()
}

/// Favorites, for any front-end's model: the titles `shown` keeps that `favorites` names, in
/// `sort` with the launchers leading, as [`collate::collate`] orders the shelf. Never the
/// desktop.
pub fn favorites<T: Collatable>(
    games: &[T],
    sort: SortKey,
    favorites: &[String],
    shown: impl Fn(usize) -> bool,
) -> Vec<usize> {
    if favorites.is_empty() {
        return Vec::new();
    }
    let ids: HashSet<&str> = favorites.iter().map(String::as_str).collect();
    let marked: Vec<usize> = (0..games.len())
        .filter(|&i| shown(i) && ids.contains(games[i].id()))
        .collect();
    // Each sort is a total order, a tie in host order, so the marked titles alone come out
    // in the order the whole shelf gives them.
    let picked: Vec<&T> = marked.iter().map(|&i| &games[i]).collect();
    (collate::collate(&picked, sort, None).into_iter())
        .flat_map(|g| g.games)
        .map(|j| marked[j])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::GameStats;
    use crate::library_layout::{sections, stored_sections};

    fn game(id: &str, title: &str, played: u64) -> GameEntry {
        GameEntry {
            install: None,
            overrides: None,
            id: id.into(),
            store: "steam".into(),
            title: title.into(),
            art: Default::default(),
            platform: None,
            developer: None,
            release_year: None,
            genres: Vec::new(),
            description: None,
            players: None,
            age_ratings: Vec::new(),
            role: None,
            icon: None,
            stats: (played > 0).then_some(GameStats {
                last_played_unix_ms: played,
                play_time_ms: 0,
                last_run_ms: 0,
                launch_count: 1,
            }),
            first_seen_unix_ms: None,
        }
    }

    fn launcher(id: &str) -> GameEntry {
        GameEntry {
            install: None,
            overrides: None,
            role: Some("launcher".into()),
            ..game(id, id, 0)
        }
    }

    fn layout<'a>(
        games: &'a [GameEntry],
        sections: &'a [(Section, bool)],
        favorites: &'a [String],
        search: &'a str,
    ) -> Layout<'a> {
        Layout {
            games,
            sections,
            favorites,
            resumable: &[],
            sort: SortKey::HostOrder,
            group: None,
            search,
            age: None,
            columns: 2,
            desktops: vec!["desk".into()],
            own_desktop: true,
        }
    }

    fn headings(rows: &[Row]) -> Vec<&str> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Heading(h) => Some(h.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn sections_follow_the_stored_order_and_empty_ones_hide() {
        let games = [
            game("a", "Alpha", 5),
            game("b", "Beta", 0),
            game("c", "Gamma", 9),
        ];
        let order = sections("games,desktops,-favorites");
        let rows = rows(&layout(&games, &order, &[], ""));
        // Favorites is off, Launchers has nothing, Recent follows the stored ones.
        assert_eq!(headings(&rows), ["Games", "Desktops", "Recently played"]);
        let recent = rows
            .iter()
            .find_map(|r| match r {
                Row::Band { tiles, .. } => Some(tiles.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(recent, [Tile::Game(2), Tile::Game(0)], "newest first");
    }

    /// The age filter leaves out what is rated above it, a title with no rating and a launcher.
    #[test]
    fn the_age_filter_keeps_what_is_rated_up_to_it() {
        let rated = |id: &str, rating: &str| GameEntry {
            age_ratings: AgeRating::parse(rating).into_iter().collect(),
            ..game(id, id, 0)
        };
        let games = [
            rated("a", "PEGI 12"),
            rated("b", "PEGI 16"),
            game("c", "Gamma", 0),
            launcher("d"),
        ];
        let limits = crate::library::age_limits(&games);
        assert_eq!(limits.len(), 4, "one board's, without its strictest");
        let order = sections("games,launchers,-desktops");
        let shown = rows(&Layout {
            age: AgeRating::parse("PEGI 12"),
            own_desktop: false,
            ..layout(&games, &order, &[], "")
        });
        let tiles = vec![Tile::Game(0)];
        let caption = Caption::None;
        assert_eq!(shown[1..], [Row::Posters { tiles, caption }]);
    }

    /// What this device can resume leads whatever order is stored, and only while there is
    /// something to resume. The title keeps its place in the grid.
    #[test]
    fn the_running_row_leads_every_stored_order() {
        let games = [game("a", "Alpha", 0), game("b", "Beta", 0)];
        let order = sections("games,desktops");
        let up = ["b".to_string()];
        let of = |resumable, search| {
            rows(&Layout {
                resumable,
                ..layout(&games, &order, &[], search)
            })
        };
        let shown = of(&up, "");
        assert_eq!(headings(&shown), ["Running", "Games", "Desktops"]);
        assert_eq!(
            shown[1],
            Row::Band {
                tiles: vec![Tile::Game(1)],
                caption: Caption::None,
            }
        );
        assert!(shown.contains(&Row::Posters {
            tiles: vec![Tile::Game(0), Tile::Game(1)],
            caption: Caption::None,
        }));
        assert_eq!(headings(&of(&[], "")), ["Games", "Desktops"]);
        assert_eq!(headings(&of(&up, "alpha")), ["Games", "Desktops"]);
        assert!(!stored_sections(&order).contains("running"));
    }

    #[test]
    fn the_grid_is_rows_of_posters_without_launchers() {
        let games = [
            launcher("steam"),
            game("a", "A", 0),
            game("b", "B", 0),
            game("c", "C", 0),
        ];
        let order = sections("games");
        let rows = rows(&layout(&games, &order, &[], ""));
        let posters: Vec<Vec<Tile>> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Posters { tiles, .. } => Some(tiles.clone()),
                _ => None,
            })
            .collect();
        // Desktops is on, so the grid does not lead with the desktop tile.
        assert_eq!(
            posters,
            [vec![Tile::Game(1), Tile::Game(2)], vec![Tile::Game(3)]]
        );
    }

    /// With Desktops off the grid leads with the host's desktop, unless the host has none to
    /// stream (this device's own).
    #[test]
    fn with_desktops_off_the_grid_leads_with_the_desktop() {
        let games = [game("a", "A", 0)];
        let order = sections("-desktops");
        let rows_of = |own_desktop| {
            rows(&Layout {
                own_desktop,
                ..layout(&games, &order, &[], "")
            })
        };
        assert!(rows_of(true).contains(&Row::Posters {
            tiles: vec![Tile::Desktop, Tile::Game(0)],
            caption: Caption::None,
        }));
        assert!(rows_of(false).contains(&Row::Posters {
            tiles: vec![Tile::Game(0)],
            caption: Caption::None,
        }));
    }

    #[test]
    fn search_filters_every_shelf_bound_section_but_not_desktops() {
        let games = [game("a", "Hades", 3), game("b", "Celeste", 4)];
        let favorites = vec!["a".to_string(), "b".to_string()];
        let order = sections("");
        let rows = rows(&layout(&games, &order, &favorites, "hAd"));
        assert!(rows.iter().any(|r| matches!(r, Row::Desktops(_))));
        for r in &rows {
            if let Row::Band { tiles, .. } | Row::Posters { tiles, .. } = r {
                assert_eq!(tiles, &[Tile::Game(0)]);
            }
        }
    }

    #[test]
    fn hidden_titles_are_one_grid_with_launchers() {
        let games = [
            launcher("steam"),
            game("a", "Alpha", 0),
            game("b", "Beta", 0),
        ];
        let rows = hidden(&games, SortKey::HostOrder, "", 2, "Hidden for Kid".into());
        assert_eq!(headings(&rows), ["Hidden for Kid"]);
        let tiles: Vec<Tile> = rows
            .iter()
            .flat_map(|r| match r {
                Row::Posters { tiles, .. } => tiles.clone(),
                _ => Vec::new(),
            })
            .collect();
        assert_eq!(tiles.len(), 3, "every hidden title, no desktop: {tiles:?}");
        assert!(!tiles.contains(&Tile::Desktop));
        assert!(hidden(&games, SortKey::HostOrder, "zzz", 2, "h".into()).is_empty());
    }

    #[test]
    fn a_caption_says_when_or_how_long() {
        let mut g = game("a", "A", 1_000);
        g.stats.as_mut().unwrap().play_time_ms = 5 * 3_600_000;
        let now = 1_000 + 2 * 3_600_000;
        assert_eq!(
            Caption::LastPlayed.text(&g, now).as_deref(),
            Some("2 h ago")
        );
        assert_eq!(Caption::PlayTime.text(&g, now).as_deref(), Some("5 h"));
        assert_eq!(Caption::None.text(&g, now), None);
        g.stats.as_mut().unwrap().play_time_ms = 60_000;
        assert_eq!(
            Caption::PlayTime.text(&g, now).as_deref(),
            Some("Under an hour")
        );
        assert_eq!(Caption::LastPlayed.text(&game("b", "B", 0), now), None);
    }

    /// One band, or the grid under a search.
    #[derive(Clone, Copy, Debug)]
    enum Ask {
        Band(Section),
        Search(&'static str),
    }

    /// Recently played, Favorites and a search on one shelf, by title: a launcher played
    /// last, one never played, favourites among games and launchers, a title in katakana.
    /// The console's library keeps the same table.
    #[test]
    fn each_band_holds_what_the_table_says() {
        let shelf = [
            GameEntry {
                role: Some("launcher".into()),
                ..game("steam", "Steam", 50)
            },
            launcher("Heroic"),
            game("zed", "Zed", 0),
            game("zelda", "ゼルダの伝説", 20),
            game("mid", "Mid", 40),
            game("alpha", "Alpha", 30),
        ];
        let favorites = ["steam", "Heroic", "zed", "alpha"].map(String::from);
        // The sort, the Games row on, what is asked, the titles it holds.
        let table: [(SortKey, bool, Ask, &[&str]); 7] = [
            (
                SortKey::HostOrder,
                true,
                Ask::Band(Section::Recent),
                &["Mid", "Alpha", "ゼルダの伝説"],
            ),
            (
                SortKey::Title,
                true,
                Ask::Band(Section::Favorites),
                &["Steam", "Heroic", "Alpha", "Zed"],
            ),
            (
                SortKey::Title,
                false,
                Ask::Band(Section::Favorites),
                &["Steam", "Heroic", "Alpha", "Zed"],
            ),
            (
                SortKey::HostOrder,
                true,
                Ask::Band(Section::Favorites),
                &["Steam", "Heroic", "Zed", "Alpha"],
            ),
            (
                SortKey::HostOrder,
                true,
                Ask::Search("ぜるだ"),
                &["ゼルダの伝説"],
            ),
            (SortKey::HostOrder, true, Ask::Search("ｚｅｄ"), &["Zed"]),
            (SortKey::HostOrder, true, Ask::Search("ZED"), &["Zed"]),
        ];
        for (sort, games_on, ask, want) in table {
            let (sections, search) = match ask {
                Ask::Band(s) => (vec![(s, true), (Section::Games, games_on)], ""),
                Ask::Search(q) => (vec![(Section::Games, true)], q),
            };
            let rows = rows(&Layout {
                sort,
                desktops: Vec::new(),
                own_desktop: false,
                ..layout(&shelf, &sections, &favorites, search)
            });
            let got: Vec<&str> = (rows.iter())
                .flat_map(|r| match (r, ask) {
                    (Row::Band { tiles, .. }, Ask::Band(_))
                    | (Row::Posters { tiles, .. }, Ask::Search(_)) => tiles.clone(),
                    _ => Vec::new(),
                })
                .map(|t| match t {
                    Tile::Game(i) => shelf[i].title.as_str(),
                    Tile::Desktop => "desktop",
                })
                .collect();
            assert_eq!(got, want, "{sort:?}, Games row {games_on}, {ask:?}");
        }
    }

    /// Favorites collates only the marked titles, and each sort orders them as it orders the
    /// whole shelf.
    #[test]
    fn favorites_keep_the_shelfs_order_in_every_sort() {
        let spec = [
            ("a", "The Zed", "steam", Some("PC"), 5, 9),
            ("b", "aaa", "custom", Some("PS2"), 0, 0),
            ("c", "Mmm", "epic", None, 7, 9),
            ("d", "Aaa", "custom", Some("PS2"), 7, 1),
            ("e", "Beta", "steam", None, 2, 3),
        ];
        let mut shelf: Vec<GameEntry> = (spec.iter())
            .map(|&(id, title, store, platform, played, hours)| {
                let mut g = game(id, title, played);
                g.store = store.into();
                g.platform = platform.map(Into::into);
                if let Some(s) = g.stats.as_mut() {
                    s.play_time_ms = hours * 3_600_000;
                }
                g
            })
            .collect();
        shelf.insert(2, launcher("Heroic"));
        shelf.insert(0, launcher("Steam"));
        let marked = ["Steam", "Heroic", "a", "b", "c", "d"].map(String::from);
        for sort in SortKey::ALL {
            let whole: Vec<usize> = (collate::collate(&shelf, sort, None).into_iter())
                .flat_map(|g| g.games)
                .filter(|&i| marked.contains(&shelf[i].id))
                .collect();
            assert_eq!(
                favorites(&shelf, sort, &marked, |_| true),
                whole,
                "{sort:?}"
            );
        }
    }

    #[test]
    fn recently_played_keeps_twelve() {
        let games: Vec<GameEntry> = (1..=20)
            .map(|i| game(&format!("g{i}"), &format!("G{i}"), i))
            .collect();
        let order = sections("recent");
        let rows = rows(&layout(&games, &order, &[], ""));
        let Some(Row::Band { tiles, caption }) = rows.get(1) else {
            panic!("a band follows its heading");
        };
        assert_eq!(tiles.len(), RECENT_MAX);
        assert_eq!(tiles[0], Tile::Game(19));
        assert_eq!(*caption, Caption::LastPlayed);
    }
}
