//! Sorting and grouping the library — policy only, no toolkit.
//!
//! Identical on every client: Apple and Android implement this file, and every Rust shell
//! calls it. Pin the groups with `clients/shared/library-collate-vectors.json`
//! (`vectors_match_the_shared_file`). Change a rule here, regenerate that file in the
//! same commit.
//!
//! Returns indices into the caller's slice; the caller's model is never reordered.

use crate::library::{store_key, store_key_label, GameEntry, DESKTOP_ID, UNKNOWN_STORE};

/// What collation reads. Each shell keeps its own model — the console's
/// `LibraryGame` carries art and running state, the desktop shells hold `GameEntry` — and
/// implements this so the policy stays one file rather than one copy per toolkit.
pub trait Collatable {
    fn id(&self) -> &str;
    fn title(&self) -> &str;
    fn store(&self) -> &str;
    /// Host free-form display string (`"PC"`, `"PS2"`, …); `None` buckets by store.
    fn platform(&self) -> Option<&str>;
    /// Opens the launcher itself, not a title.
    fn is_launcher(&self) -> bool;
    /// Unix ms of the host's last launch; 0 when it has none.
    fn last_played_ms(&self) -> u64 {
        0
    }
    /// Play time the host counted, ms; 0 when it has none.
    fn play_time_ms(&self) -> u64 {
        0
    }
}

/// Borrowed titles collate as the titles do, so a band can collate only the ones it holds.
impl<T: Collatable + ?Sized> Collatable for &T {
    fn id(&self) -> &str {
        T::id(self)
    }
    fn title(&self) -> &str {
        T::title(self)
    }
    fn store(&self) -> &str {
        T::store(self)
    }
    fn platform(&self) -> Option<&str> {
        T::platform(self)
    }
    fn is_launcher(&self) -> bool {
        T::is_launcher(self)
    }
    fn last_played_ms(&self) -> u64 {
        T::last_played_ms(self)
    }
    fn play_time_ms(&self) -> u64 {
        T::play_time_ms(self)
    }
}

impl Collatable for crate::library::GameEntry {
    fn id(&self) -> &str {
        &self.id
    }
    fn title(&self) -> &str {
        &self.title
    }
    fn store(&self) -> &str {
        &self.store
    }
    fn platform(&self) -> Option<&str> {
        self.platform.as_deref()
    }
    fn is_launcher(&self) -> bool {
        GameEntry::is_launcher(self)
    }
    fn last_played_ms(&self) -> u64 {
        self.stats.map_or(0, |s| s.last_played_unix_ms)
    }
    fn play_time_ms(&self) -> u64 {
        self.stats.map_or(0, |s| s.play_time_ms)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SortKey {
    /// Default. Must match the host's list so an unused sort is a no-op.
    #[default]
    HostOrder,
    /// A–Z after [`sort_title`].
    Title,
    Platform,
    Store,
    /// Newest launch first; titles never played keep host order after them.
    Recent,
    /// Most play time first; titles with none keep host order after them.
    PlayTime,
}

impl SortKey {
    /// Persisted `library_sort`. Unknown strings (a newer client's key) fall back to
    /// [`SortKey::HostOrder`], same as `ui_palette`.
    pub fn parse(s: &str) -> SortKey {
        match s {
            "title" => SortKey::Title,
            "platform" => SortKey::Platform,
            "store" => SortKey::Store,
            "recent" => SortKey::Recent,
            "playtime" => SortKey::PlayTime,
            _ => SortKey::HostOrder,
        }
    }

    /// Persisted id. Renaming one resets every stored sort on next launch.
    pub fn id(self) -> &'static str {
        match self {
            SortKey::HostOrder => "host",
            SortKey::Title => "title",
            SortKey::Platform => "platform",
            SortKey::Store => "store",
            SortKey::Recent => "recent",
            SortKey::PlayTime => "playtime",
        }
    }

    pub fn label(self) -> &'static str {
        use pf_l10n::client as m;
        match self {
            SortKey::HostOrder => m::lib_sort_host(),
            SortKey::Title => m::lib_sort_title(),
            SortKey::Platform => m::lib_sort_platform(),
            SortKey::Store => m::lib_sort_store(),
            SortKey::Recent => m::lib_sort_recent(),
            SortKey::PlayTime => m::lib_sort_playtime(),
        }
    }

    pub const ALL: [SortKey; 6] = [
        SortKey::HostOrder,
        SortKey::Title,
        SortKey::Platform,
        SortKey::Store,
        SortKey::Recent,
        SortKey::PlayTime,
    ];
}

/// Group identity as data, not a label, so a filter can match without re-parsing.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum GroupKey {
    Launchers,
    Platform(String),
    /// A store's name, the same in every language.
    Store(String),
    /// Neither a platform nor a store this build knows.
    Other,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub key: GroupKey,
    pub label: String,
    /// Indices into the slice passed to [`collate`], display order.
    pub games: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GroupBy {
    Platform,
    Store,
}

/// A title's A–Z key: the search fold (case, width, kana by sound whatever the script), Latin
/// accents relaxed, punctuation dropped, a leading article removed. Equal keys keep host order.
///
/// "The Witcher 3" belongs under W. English articles only: titles are store strings in no
/// known language. Kanji, hanzi and Hangul compare by code point. ー keeps its code point, so
/// スーパー follows the other ス titles.
pub fn sort_title(title: &str) -> String {
    let relaxed: String = punktfunk_core::search::fold(title)
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    let trimmed = relaxed.trim();
    for article in ["the ", "a ", "an "] {
        if let Some(rest) = trimmed.strip_prefix(article) {
            // Bare "The" must not fold to empty and float to the front.
            let rest = rest.trim();
            if !rest.is_empty() {
                return rest.to_string();
            }
        }
    }
    trimmed.to_string()
}

/// No platform does not mean "Unknown": a Steam library is all platform-less, so
/// store-front games bucket under the store and only a game with neither is "Other".
fn bucket<T: Collatable>(g: &T, by: GroupBy) -> GroupKey {
    match by {
        GroupBy::Platform => match g.platform().map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => GroupKey::Platform(p.to_string()),
            None => match store_key(g.store()) {
                UNKNOWN_STORE => GroupKey::Other,
                store => GroupKey::Store(store.to_string()),
            },
        },
        GroupBy::Store => GroupKey::Store(store_key(g.store()).to_string()),
    }
}

fn label_of(key: &GroupKey) -> String {
    match key {
        GroupKey::Launchers => pf_l10n::client::lib_section_launchers().to_string(),
        GroupKey::Other => pf_l10n::client::lib_group_other().to_string(),
        GroupKey::Platform(p) => p.clone(),
        GroupKey::Store(s) => store_key_label(s).to_string(),
    }
}

/// What the groups sort A–Z on: data, so the order is the same in every language.
fn sort_name(key: &GroupKey) -> &str {
    match key {
        GroupKey::Launchers => "",
        GroupKey::Other => "Other",
        GroupKey::Platform(p) | GroupKey::Store(p) => p,
    }
}

/// The launchers in host order, and every other title in its `group_by` bucket, the buckets in
/// first-seen order. Neither holds the desktop tile.
fn buckets<T: Collatable>(
    games: &[T],
    group_by: Option<GroupBy>,
) -> (Vec<usize>, Vec<(GroupKey, Vec<usize>)>) {
    let mut launchers: Vec<usize> = Vec::new();
    // Vec, not a map: first-seen order, so two runs over the same library agree.
    let mut buckets: Vec<(GroupKey, Vec<usize>)> = Vec::new();

    for (i, g) in games.iter().enumerate() {
        // The desktop tile is not a title: grouping it would put a "Desktop" platform in
        // Collections and make a one-store library look browsable. [`filtered`] puts it
        // back at the head of an unfiltered shelf, which is the only place it belongs.
        if g.id() == DESKTOP_ID {
            continue;
        }
        if g.is_launcher() {
            launchers.push(i);
            continue;
        }
        let Some(by) = group_by else {
            // Ungrouped: one bucket. The label is never drawn (no heading for a single group).
            match buckets.first_mut() {
                Some((_, v)) => v.push(i),
                None => buckets.push((GroupKey::Platform("All".to_string()), vec![i])),
            }
            continue;
        };
        let key = bucket(g, by);
        match buckets.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => v.push(i),
            None => buckets.push((key, vec![i])),
        }
    }
    (launchers, buckets)
}

/// The groups as shown: launchers first, the rest A–Z by name.
fn groups(launchers: Vec<usize>, buckets: Vec<(GroupKey, Vec<usize>)>) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::with_capacity(buckets.len() + 1);
    if !launchers.is_empty() {
        // Launchers stay in host order: two or three of them, and title-sort breaks muscle memory.
        out.push(Group {
            key: GroupKey::Launchers,
            label: label_of(&GroupKey::Launchers),
            games: launchers,
        });
    }
    for (key, idx) in buckets {
        out.push(Group {
            label: label_of(&key),
            key,
            games: idx,
        });
    }
    // A–Z by name; launchers stay first via the lead key (`sort_by` is stable).
    out.sort_by(|a, b| {
        let lead = |g: &Group| u8::from(g.key != GroupKey::Launchers);
        lead(a)
            .cmp(&lead(b))
            .then_with(|| sort_name(&a.key).cmp(sort_name(&b.key)))
    });
    out
}

/// Launchers lead by construction; sort applies inside a group, never across.
pub fn collate<T: Collatable>(games: &[T], sort: SortKey, group_by: Option<GroupBy>) -> Vec<Group> {
    let (launchers, mut buckets) = buckets(games, group_by);

    // One folded title per game, not two per comparison: folding allocates.
    let titles: Vec<String> = match sort {
        SortKey::Title | SortKey::Platform | SortKey::Store => {
            games.iter().map(|g| sort_title(g.title())).collect()
        }
        SortKey::HostOrder | SortKey::Recent | SortKey::PlayTime => Vec::new(),
    };
    let order = |a: usize, b: usize| -> std::cmp::Ordering {
        let (ga, gb) = (&games[a], &games[b]);
        match sort {
            SortKey::HostOrder => a.cmp(&b),
            SortKey::Title => titles[a].cmp(&titles[b]).then(a.cmp(&b)),
            SortKey::Platform => ga
                .platform()
                .unwrap_or("")
                .cmp(gb.platform().unwrap_or(""))
                .then_with(|| titles[a].cmp(&titles[b]))
                .then(a.cmp(&b)),
            SortKey::Store => store_key(ga.store())
                .cmp(store_key(gb.store()))
                .then_with(|| titles[a].cmp(&titles[b]))
                .then(a.cmp(&b)),
            SortKey::Recent => gb
                .last_played_ms()
                .cmp(&ga.last_played_ms())
                .then(a.cmp(&b)),
            SortKey::PlayTime => gb.play_time_ms().cmp(&ga.play_time_ms()).then(a.cmp(&b)),
        }
    };

    for (_, idx) in &mut buckets {
        // Stable sort plus index fallback: equal keys keep host order.
        idx.sort_by(|&a, &b| order(a, b));
    }
    groups(launchers, buckets)
}

/// [`collate`] grouped by `by`, without sorting again: each group keeps the order `sorted`
/// gives its titles. `sorted` is an ungrouped [`collate`] or [`filtered`] of the same games in
/// the sort wanted; the sort is a total order, so each group comes out as [`collate`] makes it.
/// A title `sorted` lacks goes last in its group.
pub fn regroup<T: Collatable>(games: &[T], sorted: &[usize], by: GroupBy) -> Vec<Group> {
    let (launchers, mut buckets) = buckets(games, Some(by));
    let mut rank = vec![usize::MAX; games.len()];
    for (r, &i) in sorted.iter().enumerate() {
        rank[i] = r;
    }
    for (_, idx) in &mut buckets {
        idx.sort_by_key(|&i| rank[i]);
    }
    groups(launchers, buckets)
}

/// Indices for a group filter. `None` is the whole library, collated order.
pub fn filtered<T: Collatable>(
    games: &[T],
    sort: SortKey,
    filter: Option<&GroupKey>,
) -> Vec<usize> {
    let by = match filter {
        Some(GroupKey::Platform(_) | GroupKey::Other) => Some(GroupBy::Platform),
        Some(GroupKey::Store(_)) => Some(GroupBy::Store),
        Some(GroupKey::Launchers) | None => None,
    };
    let groups = collate(games, sort, by);
    match filter {
        // Ahead of the launchers, and ahead of every sort: it is the host itself.
        None => games
            .iter()
            .position(|g| g.id() == DESKTOP_ID)
            .into_iter()
            .chain(groups.into_iter().flat_map(|g| g.games))
            .collect(),
        Some(want) => groups
            .into_iter()
            .find(|g| &g.key == want)
            .map(|g| g.games)
            .unwrap_or_default(),
    }
}

/// Hide the browse entry when grouping would yield a single tile.
pub fn worth_browsing<T: Collatable>(games: &[T]) -> bool {
    collate(games, SortKey::HostOrder, Some(GroupBy::Platform))
        .iter()
        .filter(|g| g.key != GroupKey::Launchers)
        .count()
        >= 2
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{badge_label, store_label};

    const EVERY_SORT: [SortKey; 6] = SortKey::ALL;

    fn game(
        id: &str,
        title: &str,
        store: &str,
        platform: Option<&str>,
        launcher: bool,
    ) -> GameEntry {
        GameEntry {
            install: None,
            overrides: None,
            id: id.into(),
            store: store.into(),
            title: title.into(),
            art: Default::default(),
            platform: platform.map(str::to_string),
            developer: None,
            release_year: None,
            genres: Vec::new(),
            description: None,
            players: None,
            age_ratings: Vec::new(),
            role: launcher.then(|| "launcher".to_string()),
            icon: None,
            stats: None,
            first_seen_unix_ms: None,
        }
    }

    #[test]
    fn article_fold_files_titles_where_a_reader_looks_for_them() {
        assert_eq!(sort_title("The Witcher 3"), "witcher 3");
        assert_eq!(sort_title("A Way Out"), "way out");
        assert_eq!(sort_title("An Untitled Story"), "untitled story");
        assert_eq!(sort_title("Theme Hospital"), "theme hospital");
        assert_eq!(sort_title("Anno 1800"), "anno 1800");
        assert_eq!(sort_title("Pokémon: Red!"), "pokemon red");
        assert_eq!(sort_title("The"), "the");
    }

    #[test]
    fn platform_less_store_games_bucket_under_their_store_not_unknown() {
        let games = [
            game("a", "Dota 2", "steam", None, false),
            game("b", "Half-Life", "steam", None, false),
            game("c", "Shadow of the Colossus", "custom", Some("PS2"), false),
            game("d", "Mystery", "wat", None, false),
        ];
        let groups = collate(&games, SortKey::HostOrder, Some(GroupBy::Platform));
        let labels: Vec<&str> = groups.iter().map(|g| g.label.as_str()).collect();
        assert!(labels.contains(&"Steam"), "{labels:?}");
        assert!(labels.contains(&"PS2"), "{labels:?}");
        assert!(labels.contains(&"Other"), "{labels:?}");
        assert!(
            !labels.contains(&"Unknown"),
            "a platform-less Steam library must not become one heap: {labels:?}"
        );
        let steam = groups.iter().find(|g| g.label == "Steam").unwrap();
        assert_eq!(steam.games, vec![0, 1]);
    }

    /// Grouping a sorted shelf gives what grouping and sorting together gives.
    #[test]
    fn regroup_matches_collate_for_every_sort() {
        let games = [
            game("l", "Steam", "steam", None, true),
            game("a", "The Zed", "steam", Some("PC"), false),
            game("b", "Aaa", "custom", Some("PS2"), false),
            game("c", "Mmm", "steam", Some("PC"), false),
            game("d", "aaa", "custom", Some("PS2"), false),
            game("e", "Nope", "wat", None, false),
            game("f", "Beta", "epic", None, false),
        ];
        for sort in EVERY_SORT {
            for by in [GroupBy::Platform, GroupBy::Store] {
                let sorted = filtered(&games, sort, None);
                let regrouped = regroup(&games, &sorted, by);
                let collated = collate(&games, sort, Some(by));
                let keys = |g: &[Group]| -> Vec<(GroupKey, Vec<usize>)> {
                    g.iter().map(|g| (g.key.clone(), g.games.clone())).collect()
                };
                assert_eq!(keys(&regrouped), keys(&collated), "{sort:?} {by:?}");
            }
        }
    }

    #[test]
    fn launchers_always_lead_whatever_the_sort() {
        let games = [
            game("z", "Zed", "steam", Some("PC"), false),
            game("l", "Steam", "steam", None, true),
            game("a", "Aaa", "steam", Some("PC"), false),
        ];
        for sort in EVERY_SORT {
            let groups = collate(&games, sort, Some(GroupBy::Platform));
            assert_eq!(groups[0].key, GroupKey::Launchers, "{sort:?}");
            assert_eq!(groups[0].games, vec![1], "{sort:?}");
        }
    }

    #[test]
    fn host_order_is_byte_identical_to_no_sorting_at_all() {
        let games = [
            game("c", "Zed", "steam", Some("PC"), false),
            game("a", "Aaa", "steam", Some("PC"), false),
            game("b", "Mmm", "steam", Some("PC"), false),
        ];
        assert_eq!(filtered(&games, SortKey::HostOrder, None), vec![0, 1, 2]);
        assert_eq!(filtered(&games, SortKey::Title, None), vec![1, 2, 0]);
    }

    #[test]
    fn equal_keys_keep_the_hosts_order() {
        let games = [
            game("a", "Same", "steam", Some("PC"), false),
            game("b", "Same", "steam", Some("PC"), false),
            game("c", "Same", "steam", Some("PC"), false),
        ];
        assert_eq!(filtered(&games, SortKey::Title, None), vec![0, 1, 2]);
    }

    #[test]
    fn filtering_returns_only_that_groups_games() {
        let games = [
            game("a", "Ico", "custom", Some("PS2"), false),
            game("b", "Dota", "steam", None, false),
            game("c", "SotC", "custom", Some("PS2"), false),
        ];
        let want = GroupKey::Platform("PS2".into());
        assert_eq!(
            filtered(&games, SortKey::HostOrder, Some(&want)),
            vec![0, 2]
        );
        // A stale filter yields empty, not the whole shelf.
        let gone = GroupKey::Platform("PS3".into());
        assert!(filtered(&games, SortKey::HostOrder, Some(&gone)).is_empty());
    }

    #[test]
    fn empty_and_single_group_libraries_are_not_worth_browsing() {
        assert!(!worth_browsing::<GameEntry>(&[]));
        assert!(!worth_browsing(&[game("l", "Steam", "steam", None, true)]));
        let one = [
            game("a", "Dota", "steam", None, false),
            game("b", "HL", "steam", None, false),
        ];
        assert!(!worth_browsing(&one));
        let two = [
            game("a", "Dota", "steam", None, false),
            game("b", "Ico", "custom", Some("PS2"), false),
        ];
        assert!(worth_browsing(&two));
        // Launchers never count: every library has them, and "Launchers" alone is one tile.
        let launcher_plus_one = [
            game("l", "Steam", "steam", None, true),
            game("a", "Dota", "steam", None, false),
        ];
        assert!(!worth_browsing(&launcher_plus_one));
    }

    #[test]
    fn sort_keys_parse_from_their_stored_names_and_unknown_falls_back() {
        assert_eq!(SortKey::parse("title"), SortKey::Title);
        assert_eq!(SortKey::parse("platform"), SortKey::Platform);
        assert_eq!(SortKey::parse("store"), SortKey::Store);
        for k in EVERY_SORT {
            assert_eq!(SortKey::parse(k.id()), k, "{} round-trips", k.label());
        }
        assert_eq!(SortKey::parse("something-newer"), SortKey::HostOrder);
        assert_eq!(SortKey::parse(""), SortKey::HostOrder);
        assert_eq!(SortKey::default(), SortKey::HostOrder);
    }

    #[test]
    fn vectors_match_the_shared_file() {
        let raw = include_str!("../../../../clients/shared/library-collate-vectors.json");
        let file: serde_json::Value =
            serde_json::from_str(raw).expect("library-collate-vectors.json must parse");
        assert_eq!(
            file["version"], 3,
            "bump the reader when the file's version moves"
        );

        let games: Vec<GameEntry> = file["library"]
            .as_array()
            .expect("library")
            .iter()
            .map(|e| GameEntry {
                install: None,
                overrides: None,
                id: e["id"].as_str().expect("id").to_string(),
                store: e["store"].as_str().expect("store").to_string(),
                title: e["title"].as_str().expect("title").to_string(),
                art: Default::default(),
                platform: e["platform"].as_str().map(str::to_string),
                developer: None,
                release_year: None,
                genres: Vec::new(),
                description: None,
                players: None,
                age_ratings: Vec::new(),
                role: e["role"].as_str().map(str::to_string),
                icon: e["icon"].as_str().map(str::to_string),
                stats: serde_json::from_value(e["stats"].clone()).expect("stats"),
                first_seen_unix_ms: None,
            })
            .collect();
        let ids =
            |idx: &[usize]| -> Vec<&str> { idx.iter().map(|&i| games[i].id.as_str()).collect() };
        let str_list = |v: &serde_json::Value| -> Vec<String> {
            v.as_array()
                .expect("array")
                .iter()
                .map(|s| s.as_str().expect("string").to_string())
                .collect()
        };
        let key_of = |v: &serde_json::Value| -> GroupKey {
            let name = || v["name"].as_str().expect("name").to_string();
            match v["kind"].as_str().expect("kind") {
                "launchers" => GroupKey::Launchers,
                "platform" if v["name"] == "Other" => GroupKey::Other,
                "platform" => GroupKey::Platform(name()),
                "store" => GroupKey::Store(name()),
                other => panic!("unknown group kind {other}"),
            }
        };
        let group_by = |v: &serde_json::Value| -> Option<GroupBy> {
            match v.as_str() {
                None => None,
                Some("platform") => Some(GroupBy::Platform),
                Some("store") => Some(GroupBy::Store),
                Some(other) => panic!("unknown group_by {other}"),
            }
        };

        for case in file["sort_title"].as_array().expect("sort_title") {
            let input = case["in"].as_str().expect("in");
            assert_eq!(
                sort_title(input),
                case["out"].as_str().expect("out"),
                "sort_title({input:?})"
            );
        }
        for case in file["title_order"].as_array().expect("title_order") {
            let name = case["name"].as_str().expect("name");
            let shelf: Vec<GameEntry> = str_list(&case["titles"])
                .iter()
                .map(|t| game(t, t, "custom", None, false))
                .collect();
            let got: Vec<&str> = filtered(&shelf, SortKey::Title, None)
                .into_iter()
                .map(|i| shelf[i].title.as_str())
                .collect();
            assert_eq!(got, str_list(&case["expect"]), "{name}");
        }
        for (store, label) in file["store_labels"].as_object().expect("store_labels") {
            assert_eq!(
                store_label(store),
                label.as_str().expect("label"),
                "store_label({store:?})"
            );
        }
        for case in file["badge_labels"].as_array().expect("badge_labels") {
            let (store, platform) = (
                case["store"].as_str().expect("store"),
                case["platform"].as_str(),
            );
            assert_eq!(
                badge_label(store, platform),
                case["out"].as_str().expect("out"),
                "badge_label({store:?}, {platform:?})"
            );
        }
        for case in file["tile_meta"].as_array().expect("tile_meta") {
            let g = game(
                "x",
                "X",
                case["store"].as_str().expect("store"),
                case["platform"].as_str(),
                case["launcher"].as_bool().expect("launcher"),
            );
            assert_eq!(
                crate::library_rows::tile_meta(&g, case["stat"].as_str()),
                case["out"].as_str().expect("out"),
                "tile_meta({case})"
            );
        }
        for case in file["sort_keys"].as_array().expect("sort_keys") {
            let stored = case["stored"].as_str().expect("stored");
            assert_eq!(
                SortKey::parse(stored).id(),
                case["key"].as_str().expect("key"),
                "SortKey::parse({stored:?})"
            );
        }

        for case in file["cases"].as_array().expect("cases") {
            let name = case["name"].as_str().expect("name");
            let sort = SortKey::parse(case["sort"].as_str().expect("sort"));
            let got = collate(&games, sort, group_by(&case["group_by"]));
            let want = case["expect"].as_array().expect("expect");
            assert_eq!(got.len(), want.len(), "{name}: group count");
            for (g, w) in got.iter().zip(want) {
                assert_eq!(g.key, key_of(w), "{name}: group key");
                assert_eq!(
                    g.label,
                    w["label"].as_str().expect("label"),
                    "{name}: label"
                );
                assert_eq!(
                    ids(&g.games),
                    str_list(&w["ids"]),
                    "{name}: {} ids",
                    g.label
                );
            }
        }

        for case in file["filtered"].as_array().expect("filtered") {
            let name = case["name"].as_str().expect("name");
            let sort = SortKey::parse(case["sort"].as_str().expect("sort"));
            let filter = (!case["filter"].is_null()).then(|| key_of(&case["filter"]));
            assert_eq!(
                ids(&filtered(&games, sort, filter.as_ref())),
                str_list(&case["expect"]),
                "{name}"
            );
        }

        for case in file["worth_browsing"].as_array().expect("worth_browsing") {
            let name = case["name"].as_str().expect("name");
            let subset: Vec<GameEntry> = match case["ids"].as_array() {
                None => games.clone(),
                Some(want) => want
                    .iter()
                    .map(|id| {
                        let id = id.as_str().expect("id");
                        games
                            .iter()
                            .find(|g| g.id == id)
                            .unwrap_or_else(|| panic!("{name}: unknown id {id}"))
                            .clone()
                    })
                    .collect(),
            };
            assert_eq!(
                worth_browsing(&subset),
                case["expect"].as_bool().expect("expect"),
                "{name}"
            );
        }
    }
}
