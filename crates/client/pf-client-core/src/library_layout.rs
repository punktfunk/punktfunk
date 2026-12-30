//! How a device lays out a host's library: the sections of the Games tab, the rows of the
//! console's Home and the order of both (`Settings::library_sections`), the titles it marked
//! favorite, and the captions a played title carries. The console and the desktop shell share one settings file on a box, so
//! both read these through one definition.

use crate::trust::Settings;

/// One band of the Games tab, by the id `Settings::library_sections` stores.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    /// The titles this device can resume. Not in [`Section::ALL`]: it leads whatever order is
    /// stored, and nothing switches it off.
    Running,
    Desktops,
    Recent,
    Favorites,
    Launchers,
    /// One tile per platform or store group.
    Collections,
    Games,
}

impl Section {
    pub const ALL: [Section; 6] = [
        Section::Desktops,
        Section::Recent,
        Section::Favorites,
        Section::Launchers,
        Section::Collections,
        Section::Games,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Section::Running => "running",
            Section::Desktops => "desktops",
            Section::Recent => "recent",
            Section::Favorites => "favorites",
            Section::Launchers => "launchers",
            Section::Collections => "collections",
            Section::Games => "games",
        }
    }

    pub fn label(self) -> &'static str {
        use pf_l10n::client as m;
        match self {
            Section::Running => m::lib_badge_running(),
            Section::Desktops => m::lib_section_desktops(),
            Section::Recent => m::lib_section_recent(),
            Section::Favorites => m::lib_section_favorites(),
            Section::Launchers => m::lib_section_launchers(),
            Section::Collections => m::lib_section_collections(),
            Section::Games => m::lib_section_games(),
        }
    }
}

/// `library_sections` as the Apple app parses it: ids in order, `-` before one switched
/// off, an unknown id dropped, a repeat keeping its first place, a known section the value
/// lacks appended switched on.
pub fn sections(stored: &str) -> Vec<(Section, bool)> {
    let mut out: Vec<(Section, bool)> = Vec::new();
    for token in stored.split(',').map(str::trim) {
        let (on, id) = match token.strip_prefix('-') {
            Some(id) => (false, id),
            None => (true, token),
        };
        let Some(s) = Section::ALL.into_iter().find(|s| s.id() == id) else {
            continue;
        };
        if !out.iter().any(|(seen, _)| *seen == s) {
            out.push((s, on));
        }
    }
    for s in Section::ALL {
        if !out.iter().any(|(seen, _)| *seen == s) {
            out.push((s, true));
        }
    }
    out
}

/// The stored form of `sections`.
pub fn stored_sections(sections: &[(Section, bool)]) -> String {
    sections
        .iter()
        .map(|(s, on)| format!("{}{}", if *on { "" } else { "-" }, s.id()))
        .collect::<Vec<_>>()
        .join(",")
}

/// A row of the console's Home under Continue, by the id `Settings::library_sections` stores
/// for it. One value holds these and the Games tab's sections: Favorites, Launchers and
/// Collections are in both. Each reader takes the ids it knows and drops the others.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum HomeRow {
    /// Titles for two or more at once.
    Together,
    RecentlyAdded,
    Favorites,
    NotPlayed,
    PlayAgain,
    Collections,
    Launchers,
    /// One row per genre.
    Genres,
}

impl HomeRow {
    pub const ALL: [HomeRow; 8] = [
        HomeRow::Together,
        HomeRow::RecentlyAdded,
        HomeRow::Favorites,
        HomeRow::NotPlayed,
        HomeRow::PlayAgain,
        HomeRow::Collections,
        HomeRow::Launchers,
        HomeRow::Genres,
    ];

    pub fn id(self) -> &'static str {
        match self {
            HomeRow::Together => "together",
            HomeRow::RecentlyAdded => "recently_added",
            HomeRow::Favorites => Section::Favorites.id(),
            HomeRow::NotPlayed => "not_played",
            HomeRow::PlayAgain => "play_again",
            HomeRow::Collections => Section::Collections.id(),
            HomeRow::Launchers => Section::Launchers.id(),
            HomeRow::Genres => "genres",
        }
    }

    fn of(id: &str) -> Option<HomeRow> {
        HomeRow::ALL.into_iter().find(|r| r.id() == id)
    }
}

/// Each id of `library_sections` once, at its first place, and whether it is switched on.
fn tokens(stored: &str) -> Vec<(&str, bool)> {
    let mut out: Vec<(&str, bool)> = Vec::new();
    for token in stored.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let (id, on) = match token.strip_prefix('-') {
            Some(id) => (id, false),
            None => (token, true),
        };
        if !out.iter().any(|(seen, _)| *seen == id) {
            out.push((id, on));
        }
    }
    out
}

/// Home's rows as `stored` has them. One it lacks is on, and stands before the first of those
/// that [`HomeRow::ALL`] has after it: a value from a build that knew fewer rows, or from
/// another app, keeps its order and gains the rest where a new Home has them.
pub fn home_rows(stored: &str) -> Vec<(HomeRow, bool)> {
    let known = |(id, on)| Some((HomeRow::of(id)?, on));
    let mut out: Vec<_> = tokens(stored).into_iter().filter_map(known).collect();
    for (i, row) in HomeRow::ALL.into_iter().enumerate() {
        if out.iter().any(|(has, _)| *has == row) {
            continue;
        }
        let later = &HomeRow::ALL[i..];
        let at = out.iter().position(|(has, _)| later.contains(has));
        out.insert(at.unwrap_or(out.len()), (row, true));
    }
    out
}

/// `stored` with Home's rows as `rows` has them. Every other id in it stays, also one that
/// this build does not know. What led Home's rows still leads them and what came last still
/// does; an id that stood among them follows the row it followed.
pub fn stored_home_rows(stored: &str, rows: &[(HomeRow, bool)]) -> String {
    let mut all = tokens(stored);
    for s in Section::ALL {
        if !all.iter().any(|(id, _)| *id == s.id()) {
            all.push((s.id(), true));
        }
    }
    let home = |(id, _): &(&str, bool)| HomeRow::of(id).is_some();
    let first = all.iter().position(home).unwrap_or(all.len());
    let last = all.iter().rposition(home).map_or(first, |at| at + 1);
    let mut out = all[..first].to_vec();
    for &(row, on) in rows {
        out.push((row.id(), on));
        let mut after = all[first..last]
            .iter()
            .skip_while(|(id, _)| *id != row.id());
        after.next();
        out.extend(after.take_while(|t| !home(t)));
    }
    out.extend(&all[last..]);
    let token = |(id, on): &(&str, bool)| format!("{}{id}", if *on { "" } else { "-" });
    out.iter().map(token).collect::<Vec<_>>().join(",")
}

/// A span in the one unit a person names it in.
enum Span {
    Now,
    Minutes(u64),
    Hours(u64),
    Days(u64),
    Months(u64),
}

fn span(ms: u64) -> Span {
    let min = ms / 60_000;
    match min {
        0 => Span::Now,
        1..60 => Span::Minutes(min),
        60..1_440 => Span::Hours(min / 60),
        1_440..43_200 => Span::Days(min / 1_440),
        _ => Span::Months(min / 43_200),
    }
}

/// `ms` ago, as a person says it: `just now`, `12 min ago`, `2 h ago`, `3 d ago`, `5 mo ago`.
pub fn ago(ms: u64) -> String {
    use pf_l10n::client as m;
    match span(ms) {
        Span::Now => m::lib_ago_just_now().into(),
        Span::Minutes(n) => m::lib_ago_minutes(n),
        Span::Hours(n) => m::lib_ago_hours(n),
        Span::Days(n) => m::lib_ago_days(n),
        Span::Months(n) => m::lib_ago_months(n),
    }
}

/// When a title was last played and for how long in all, each as a fact of its own. Empty for a
/// title never played here.
pub fn played(s: &crate::library::GameStats, now_ms: u64) -> Vec<String> {
    use pf_l10n::client as m;
    if s.last_played_unix_ms == 0 {
        return Vec::new();
    }
    let mut parts = vec![match span(now_ms.saturating_sub(s.last_played_unix_ms)) {
        Span::Now => m::lib_last_played_just_now().into(),
        Span::Minutes(n) => m::lib_last_played_minutes(n),
        Span::Hours(n) => m::lib_last_played_hours(n),
        Span::Days(n) => m::lib_last_played_days(n),
        Span::Months(n) => m::lib_last_played_months(n),
    }];
    let hours = s.play_time_ms / 3_600_000;
    if hours > 0 {
        parts.push(m::lib_hours_total(hours));
    }
    parts
}

/// The Details card's play line: `Last played 2 h ago · 14 h total · 12 launches`. `None`
/// for a title never played here.
pub fn stats_line(s: &crate::library::GameStats, now_ms: u64) -> Option<String> {
    use pf_l10n::client as m;
    let mut parts = played(s, now_ms);
    if parts.is_empty() {
        return None;
    }
    if s.launch_count > 0 {
        parts.push(m::lib_launches(u64::from(s.launch_count)));
    }
    Some(parts.join(" \u{b7} "))
}

/// The key a shelf is kept under ([`crate::settings::LIBRARY_SHELF_KEY`]): the host's record
/// id, else its card key, then `/` and the preset of a pinned shelf.
pub fn shelf_key(host: &crate::connect::HostTarget, preset: Option<&str>) -> String {
    let card = || crate::connect::CardKey::of_target(host).as_str().into();
    let record = host.id.clone().unwrap_or_else(card);
    match preset.filter(|p| !p.is_empty()) {
        Some(preset) => format!("{record}/{preset}"),
        None => record,
    }
}

/// Where a host's favorites live in the settings document's `extra` map.
fn favorites_key(fp_hex: &str) -> String {
    format!("{}{fp_hex}", crate::settings::FAVORITES_PREFIX)
}

/// The titles marked favorite on host `fp_hex` from this device, in marking order.
pub fn favorites(settings: &Settings, fp_hex: &str) -> Vec<String> {
    settings
        .extra
        .get(&favorites_key(fp_hex))
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Mark or unmark `id` on host `fp_hex`; `true` when it is now a favorite.
pub fn toggle_favorite(settings: &mut Settings, fp_hex: &str, id: &str) -> bool {
    let mut list = favorites(settings, fp_hex);
    let on = match list.iter().position(|f| f == id) {
        Some(i) => {
            list.remove(i);
            false
        }
        None => {
            list.push(id.to_string());
            true
        }
    };
    let key = favorites_key(fp_hex);
    if list.is_empty() {
        settings.extra.remove(&key);
    } else {
        settings.extra.insert(key, list.into());
    }
    on
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_parse_as_the_apple_app_does() {
        use Section::*;
        assert_eq!(
            sections(""),
            Section::ALL.map(|s| (s, true)).to_vec(),
            "empty is every section, on"
        );
        assert_eq!(
            sections("games,-recent,bogus,games,desktops"),
            vec![
                (Games, true),
                (Recent, false),
                (Desktops, true),
                (Favorites, true),
                (Launchers, true),
                (Collections, true),
            ]
        );
        let s = sections("desktops,recent,-favorites,launchers,-collections,games");
        assert_eq!(
            stored_sections(&s),
            "desktops,recent,-favorites,launchers,-collections,games"
        );
    }

    /// The Games tab, the desktop shell and the Apple app read the ids they know and drop Home's
    /// own, so a value with those lists the same sections in the same order.
    #[test]
    fn homes_rows_pass_by_a_reader_that_does_not_know_them() {
        for stored in [
            "",
            "desktops,-recent,games",
            "games,favorites,recent,-launchers",
        ] {
            let home = home_rows(stored);
            let kept = stored_home_rows(stored, &home);
            assert_eq!(home_rows(&kept), home, "{stored}");
            for row in HomeRow::ALL {
                assert!(kept
                    .split(',')
                    .any(|t| t.trim_start_matches('-') == row.id()));
            }
            // Between them only Home's own order can differ: Collections before Launchers.
            let bare = |s: &str| {
                let mut all = sections(s);
                all.retain(|(s, _)| HomeRow::of(s.id()).is_none());
                all
            };
            assert_eq!(bare(&kept), bare(stored), "{stored}");
            let switched = |s: &str| sections(s).into_iter().filter(|(_, on)| !on).count();
            assert_eq!(switched(&kept), switched(stored), "{stored}");
        }
        assert_eq!(
            stored_home_rows("", &home_rows("")),
            "desktops,recent,together,recently_added,favorites,not_played,play_again,collections,\
             launchers,genres,games"
        );
    }

    /// A value from before Home had rows of its own keeps what a person chose, and each new row
    /// stands where a new Home has it.
    #[test]
    fn a_value_from_before_home_had_rows_reads_as_home() {
        use HomeRow::*;
        assert_eq!(home_rows(""), HomeRow::ALL.map(|r| (r, true)));
        assert_eq!(
            home_rows("desktops,recent,-favorites,launchers,-collections,games"),
            [
                (Together, true),
                (RecentlyAdded, true),
                (Favorites, false),
                (NotPlayed, true),
                (PlayAgain, true),
                (Launchers, true),
                (Collections, false),
                (Genres, true),
            ]
        );
        assert_eq!(
            home_rows("bogus, launchers ,-launchers,favorites").first(),
            Some(&(Together, true))
        );
    }

    /// A write moves Home's rows and nothing else: an id of a newer build stays, on or off, and
    /// what stood after a row goes with it.
    #[test]
    fn a_write_of_homes_rows_keeps_every_other_id() {
        use HomeRow::*;
        let stored = "games,favorites,-recent,launchers,-newer,desktops,collections";
        let mut rows = home_rows(stored);
        let at = rows.iter().position(|(r, _)| *r == Launchers).unwrap();
        let launchers = rows.remove(at);
        rows.insert(0, (launchers.0, false));
        assert_eq!(
            stored_home_rows(stored, &rows),
            "games,-launchers,-newer,desktops,together,recently_added,favorites,-recent,not_played,\
             play_again,collections,genres"
        );
    }

    #[test]
    fn the_play_line_reads_like_a_person_says_it() {
        let s = crate::library::GameStats {
            last_played_unix_ms: 1_000,
            play_time_ms: 14 * 3_600_000,
            last_run_ms: 0,
            launch_count: 12,
        };
        assert_eq!(
            stats_line(&s, 1_000 + 2 * 3_600_000).as_deref(),
            Some("Last played 2 h ago \u{b7} 14 h total \u{b7} 12 launches")
        );
        assert_eq!(ago(30_000), "just now");
        assert_eq!(ago(3 * 86_400_000), "3 d ago");
        let never = crate::library::GameStats {
            last_played_unix_ms: 0,
            ..s
        };
        assert_eq!(stats_line(&never, 5), None);
    }

    /// A settings file written before keeps selecting its shelf: the record id, else the pin,
    /// else `addr:port`, then `/preset` for a pinned shelf.
    #[test]
    fn a_stored_shelf_key_still_selects_its_shelf() {
        // A saved host as the hosts file holds it: `fp_hex` empty for none, `id` optional.
        let host = |fp_hex: &str, id: Option<&str>| {
            let record = serde_json::json!({
                "name": "Desk", "addr": "10.0.0.5", "port": 47984,
                "fp_hex": fp_hex, "paired": true, "id": id,
            });
            let record: crate::trust::KnownHost = serde_json::from_value(record).unwrap();
            crate::connect::HostTarget::from(&record)
        };
        let file = r#"{"auto_wake":true,"library_shelf":"3f2a-desk/9c1e-work"}"#;
        let stored: Settings = serde_json::from_str(file).unwrap();
        let kept = stored.extra[crate::settings::LIBRARY_SHELF_KEY].as_str();
        let desk = host("ab12", Some("3f2a-desk"));
        assert_eq!(kept, Some(shelf_key(&desk, Some("9c1e-work")).as_str()));
        assert_eq!(shelf_key(&desk, None), "3f2a-desk");
        assert_eq!(shelf_key(&desk, Some("")), "3f2a-desk");
        assert_eq!(shelf_key(&host("ab12", None), None), "ab12");
        assert_eq!(shelf_key(&host("", None), Some("w")), "10.0.0.5:47984/w");
    }

    #[test]
    fn favorites_toggle_per_host_and_drop_an_empty_list() {
        let mut settings = Settings::default();
        assert!(toggle_favorite(&mut settings, "aa", "steam:1"));
        assert!(toggle_favorite(&mut settings, "aa", "steam:2"));
        assert!(favorites(&settings, "bb").is_empty(), "per host");
        assert_eq!(favorites(&settings, "aa"), ["steam:1", "steam:2"]);
        assert!(!toggle_favorite(&mut settings, "aa", "steam:1"));
        assert!(!toggle_favorite(&mut settings, "aa", "steam:2"));
        assert!(settings.extra.is_empty(), "no empty list left behind");
    }
}
