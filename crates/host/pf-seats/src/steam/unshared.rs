//! The owner's non-Steam shortcuts that a seat's start left out of the seat's Steam, with why,
//! and the Doctor rows read from that record.
//!
//! Each made seat's start writes its [`Record`] into [`RECORD_FILE`], keyed by seat id as
//! [`shortcuts::SEAT_FILE`] is. Doctor names each game left out once for the whole box, as the
//! newest start that looked at it found it. For each running seat it counts the listed games added
//! after the seat started, or says that the seat's Steam had nobody signed in.

use super::shortcuts;
use crate::ipc::{Diagnostic, PrefixGame};
use crate::model::SeatId;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

/// The box file of each made seat's [`Record`], keyed by seat id.
pub const RECORD_FILE: &str = "seat-shortcut-record.json";

/// The box file of the games the owner gave the seats though each runs in its own Proton prefix
/// ([`Unshared::OwnPrefix`]), by appid ([`PrefixGames`]). The host writes it into its config
/// folder, and each made seat's start reads it there.
pub const PREFIX_GAMES_FILE: &str = "seat-prefix-games.json";

/// What [`PREFIX_GAMES_FILE`] holds: `{"shared": [appid, …]}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrefixGames {
    #[serde(default)]
    pub shared: BTreeSet<u32>,
}

impl PrefixGames {
    /// The file's games. A file that doesn't parse gives none: the choice only widens what a
    /// seat gets.
    pub fn parse(bytes: &[u8]) -> Self {
        serde_json::from_slice(bytes).unwrap_or_default()
    }
}

/// Games named one row each in Doctor; the rest share one row.
const NAMED: usize = 10;

/// A game's name is the owner's text, so a longer one is cut.
const MAX_NAME_CHARS: usize = 80;

/// The code of a row about games seats don't get.
const LEFT_OUT: &str = "shortcut_left_out";

/// The code of a row about a game a seat's start got from the Proton prefix it runs in.
const PREFIX_SHARED: &str = "shortcut_prefix_shared";

/// Why a seat's Steam didn't get one of the owner's shortcuts. The first four are the owner's
/// to fix, so Doctor warns; the others are notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unshared {
    /// Its folder sits directly in the owner's home, as Downloads does, or is the home itself.
    InHome,
    /// Its folder's path has a character a unit file can't carry.
    PathCharacters,
    /// Its program isn't inside the folder it starts in.
    ProgramOutsideFolder,
    /// Windows: the seat's account can't open its program.
    AccountCantOpen,
    /// Linux: Steam runs it in the Proton prefix it was installed into, which stays the owner's.
    /// The owner may give it to the seats anyway.
    OwnPrefix,
    /// Linux: its launch options name the Proton prefix it runs in, which a seat can't open.
    PinnedPrefix,
    /// Its folder is inside a Steam library.
    SteamLibrary,
    /// Its folder is a system account's, as `/usr/bin` is for a Flatpak app.
    SystemFolder,
    /// Its folder is another person's.
    NotYours,
    /// The owner can't open its folder.
    Unreadable,
    /// Its folder or program is gone.
    Missing,
    /// It names no folder of its own: none, or one that holds a home or `/`. On Linux, also one
    /// that holds a Steam folder of the owner's or lies inside its sign-in.
    NoFolder,
    /// Its launch options name the owner's home.
    LaunchOptionsHome,
    /// The catalog lists it and the owner's Steam no longer has it. Doctor shows no row.
    NotInSteam,
}

impl Unshared {
    fn fixable(self) -> bool {
        matches!(
            self,
            Self::InHome
                | Self::PathCharacters
                | Self::ProgramOutsideFolder
                | Self::AccountCantOpen
        )
    }

    /// The row's message id and its English for `game`.
    fn worded(self, game: &str) -> Option<(&'static str, String)> {
        Some(match self {
            Self::InHome => (
                "seatcheck_shortcut_in_home",
                format!(
                    "Seats don't get {game} — its folder sits directly in your home folder. Move \
                     the game into a folder of its own, then stop and start the seats."
                ),
            ),
            Self::PathCharacters => (
                "seatcheck_shortcut_path_characters",
                format!(
                    "Seats don't get {game} — its folder's path has a character seats can't \
                     use, such as “:” or “$”. Rename the folder, then stop and start the \
                     seats."
                ),
            ),
            Self::ProgramOutsideFolder => (
                "seatcheck_shortcut_program_outside_folder",
                format!(
                    "Seats don't get {game} — its program isn't inside its start folder. In \
                     Steam, set its start folder to the folder of its program, then stop and \
                     start the seats."
                ),
            ),
            Self::AccountCantOpen => (
                "seatcheck_shortcut_account_cant_open",
                format!(
                    "Seats don't get {game} — their accounts can't open its program. Let the \
                     seats' accounts read the game's folder, then stop and start the seats."
                ),
            ),
            Self::OwnPrefix => (
                "seatcheck_shortcut_own_prefix",
                format!(
                    "Seats don't get {game} — it runs in the Proton prefix it was installed into, \
                     which stays yours."
                ),
            ),
            Self::PinnedPrefix => (
                "seatcheck_shortcut_pinned_prefix",
                format!(
                    "Seats don't get {game} — its launch options name the Proton prefix it runs \
                     in, which stays yours."
                ),
            ),
            Self::SteamLibrary => (
                "seatcheck_shortcut_steam_library",
                format!("Seats don't get {game} — its folder is inside a Steam library."),
            ),
            Self::SystemFolder => (
                "seatcheck_shortcut_system_folder",
                format!(
                    "Seats don't get {game} — it starts from a system folder. To play it on a \
                     seat, add it to that seat's Steam."
                ),
            ),
            Self::NotYours => (
                "seatcheck_shortcut_not_yours",
                format!("Seats don't get {game} — its folder belongs to another account."),
            ),
            Self::Unreadable => (
                "seatcheck_shortcut_unreadable",
                format!("Seats don't get {game} — you can't open its folder."),
            ),
            Self::Missing => (
                "seatcheck_shortcut_missing",
                format!("Seats don't get {game} — its files weren't found."),
            ),
            Self::NoFolder => (
                "seatcheck_shortcut_no_folder",
                format!(
                    "Seats don't get {game} — Steam doesn't start it from a folder of its own."
                ),
            ),
            Self::LaunchOptionsHome => (
                "seatcheck_shortcut_launch_options_home",
                format!("Seats don't get {game} — its launch options name your home folder."),
            ),
            Self::NotInSteam => return None,
        })
    }
}

/// One shortcut a seat's start left out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub appid: u32,
    /// Its name in Steam, without [`dropped`] characters and cut at [`MAX_NAME_CHARS`].
    pub name: String,
    pub reason: Unshared,
}

/// A character a game's name loses: a control character, or a mark that turns the direction of
/// the text, which would reorder the sentence around the name.
fn dropped(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

impl Skipped {
    pub fn new(appid: u32, name: Option<String>, reason: Unshared) -> Self {
        let name = name.unwrap_or_default();
        let name = (name.chars().filter(|&c| !dropped(c)))
            .take(MAX_NAME_CHARS)
            .collect::<String>();
        Self {
            appid,
            name: name.trim().to_owned(),
            reason,
        }
    }

    /// Its Doctor row: `handed` says a start gave it to a seat from the prefix it runs in, and
    /// `shared` that the owner gives it now. A game of its own prefix, or one the owner gives,
    /// carries that choice, so the owner can change it.
    fn row(&self, shared: bool, handed: bool) -> Option<Diagnostic> {
        let game = match self.name.as_str() {
            "" => self.appid.to_string(),
            name => name.to_owned(),
        };
        let own_prefix = self.reason == Unshared::OwnPrefix;
        let (id, english) = if own_prefix && shared {
            let english = format!(
                "You gave seats {game}, which runs in its own Proton prefix, so it may not start \
                 on a seat. A seat that's running gets it when you stop and start it."
            );
            ("seatcheck_shortcut_prefix_shared", english)
        } else if handed {
            let english = format!(
                "You took {game} back from seats. A seat that's running keeps it until you stop \
                 and start it."
            );
            ("seatcheck_shortcut_prefix_taken_back", english)
        } else {
            self.reason.worded(&game)?
        };
        let code = if handed { PREFIX_SHARED } else { LEFT_OUT };
        let row = if self.reason.fixable() {
            Diagnostic::warning(code, english)
        } else {
            Diagnostic::info(code, english)
        };
        let prefix_game = (own_prefix || shared).then_some(PrefixGame {
            appid: self.appid,
            shared,
        });
        Some(Diagnostic {
            prefix_game,
            ..row.worded(id).param("game", game)
        })
    }
}

/// What one made seat's last start handed its Steam of the owner's shortcuts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// When the start ran, in seconds since 1970.
    #[serde(default)]
    pub at: u64,
    /// The start handed nothing over, for a cause only the seat service's log names.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blocked: bool,
    /// The appids the catalog listed, which the start looked at.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub listed: BTreeSet<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped>,
    /// The seat's Steam had no account to put the shortcuts in: nobody had signed in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_account: bool,
    /// The games of [`Unshared::OwnPrefix`] the start handed over, as the owner chose.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prefix_shared: Vec<Skipped>,
}

impl Record {
    /// A start that looked at `listed` and left out `skipped`.
    pub fn new(listed: BTreeSet<u32>, skipped: Vec<Skipped>, no_account: bool) -> Self {
        Self {
            at: now(),
            blocked: false,
            listed,
            skipped,
            no_account,
            prefix_shared: Vec::new(),
        }
    }

    pub fn blocked() -> Self {
        Self {
            at: now(),
            blocked: true,
            ..Self::default()
        }
    }
}

fn now() -> u64 {
    (SystemTime::now().duration_since(UNIX_EPOCH)).map_or(0, |since| since.as_secs())
}

/// What Doctor reads of one made seat.
struct SeatView {
    id: SeatId,
    running: bool,
    /// Its row in [`RECORD_FILE`]; `None` until a start writes one.
    record: Option<Record>,
}

/// Doctor's rows ([`rows`]) for the made `seats`, each with whether it runs. `records` is the
/// box's [`RECORD_FILE`], `listed` reads the appids the catalog lists, only when a seat has a
/// record, and `prefix` holds the games the owner gives the seats anyway.
pub fn doctor_rows(
    seats: &[(SeatId, bool)],
    records: &[u8],
    listed: impl FnOnce() -> BTreeSet<u32>,
    prefix: &PrefixGames,
) -> Vec<Diagnostic> {
    let views: Vec<SeatView> = (seats.iter())
        .map(|(id, running)| SeatView {
            id: id.clone(),
            running: *running,
            record: record_of(records, id.as_str()),
        })
        .collect();
    if views.iter().all(|view| view.record.is_none()) {
        return Vec::new();
    }
    rows(&views, &listed(), prefix)
}

/// The rows for `seats`: each game left out that the catalog still lists, as the newest start
/// that looked at it found it, the first [`NAMED`] by name and the rest in one row. Then each
/// game whose row carries the owner's choice in `prefix`, named however many there are, and each
/// game a start gave the seats from its own prefix. Then, for each running seat, that its Steam
/// had nobody signed in, or how many listed games came after its start and aren't left out.
fn rows(seats: &[SeatView], listed: &BTreeSet<u32>, prefix: &PrefixGames) -> Vec<Diagnostic> {
    let mut records: Vec<&Record> = (seats.iter())
        .filter_map(|seat| seat.record.as_ref())
        .collect();
    records.sort_by_key(|record| Reverse(record.at));
    let mut decided = BTreeSet::new();
    let mut unshared = BTreeSet::new();
    let mut left_out: Vec<&Skipped> = Vec::new();
    let mut given: Vec<&Skipped> = Vec::new();
    for record in records {
        for skipped in &record.skipped {
            if listed.contains(&skipped.appid) && decided.insert(skipped.appid) {
                unshared.insert(skipped.appid);
                if skipped.reason != Unshared::NotInSteam {
                    left_out.push(skipped);
                }
            }
        }
        for shared in &record.prefix_shared {
            if listed.contains(&shared.appid) && decided.insert(shared.appid) {
                given.push(shared);
            }
        }
        decided.extend(&record.listed);
    }
    let shared = |game: &Skipped| prefix.shared.contains(&game.appid);
    let chooses = |game: &&Skipped| game.reason == Unshared::OwnPrefix || shared(game);
    let (mut choices, mut left_out): (Vec<_>, Vec<_>) = left_out.into_iter().partition(chooses);
    left_out.sort_by(|a, b| (a.reason, &a.name).cmp(&(b.reason, &b.name)));
    let row = |game: &&Skipped| game.row(shared(game), false);
    let mut out: Vec<Diagnostic> = left_out.iter().take(NAMED).filter_map(row).collect();
    let rest = left_out.get(NAMED..).unwrap_or_default();
    if !rest.is_empty() {
        let english = match rest.len() {
            1 => "Seats don't get 1 more non-Steam game.".to_owned(),
            n => format!("Seats don't get {n} more non-Steam games."),
        };
        let row = if rest.iter().any(|skipped| skipped.reason.fixable()) {
            Diagnostic::warning(LEFT_OUT, english)
        } else {
            Diagnostic::info(LEFT_OUT, english)
        };
        out.push((row.worded("seatcheck_shortcuts_more")).param("count", rest.len()));
    }
    choices.sort_by(|a, b| (a.reason, &a.name).cmp(&(b.reason, &b.name)));
    out.extend(choices.iter().filter_map(row));
    given.sort_by(|a, b| a.name.cmp(&b.name));
    out.extend(given.iter().filter_map(|game| game.row(shared(game), true)));
    for seat in seats.iter().filter(|seat| seat.running) {
        let Some(record) = seat.record.as_ref().filter(|record| !record.blocked) else {
            continue;
        };
        let row = if record.no_account {
            let english = "Nobody had signed in to Steam on this seat when it started, so it has \
                           none of your non-Steam games. Once someone has signed in, stop and \
                           start the seat.";
            Diagnostic::warning("shortcuts_no_account", english)
                .worded("seatcheck_shortcuts_no_account")
        } else {
            let count = (listed.iter())
                .filter(|id| !record.listed.contains(id) && !unshared.contains(id))
                .count();
            let english = match count {
                0 => continue,
                1 => "1 of your non-Steam games isn't on this seat yet. Stop and start the seat \
                      to update its games."
                    .to_owned(),
                n => format!(
                    "{n} of your non-Steam games aren't on this seat yet. Stop and start the seat \
                     to update its games."
                ),
            };
            Diagnostic::warning("shortcuts_pending", english)
                .worded("seatcheck_shortcuts_pending")
                .param("count", count)
        };
        out.push(Diagnostic {
            seat_id: Some(seat.id.clone()),
            ..row
        });
    }
    out
}

/// Seat `seat`'s row in a [`RECORD_FILE`].
pub fn record_of(file: &[u8], seat: &str) -> Option<Record> {
    shortcuts::row_of(file, seat)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::DiagnosticLevel;

    fn seat(id: &str, running: bool, record: Option<Record>) -> SeatView {
        SeatView {
            id: SeatId::parse(id).unwrap(),
            running,
            record,
        }
    }

    /// A start at `at` that looked at `listed` and left out `skipped`.
    fn start(at: u64, listed: &[u32], skipped: &[(u32, &str, Unshared)]) -> Record {
        Record {
            at,
            listed: listed.iter().copied().collect(),
            skipped: (skipped.iter())
                .map(|&(id, name, why)| Skipped::new(id, Some(name.into()), why))
                .collect(),
            ..Record::default()
        }
    }

    fn ids(rows: &[Diagnostic]) -> Vec<&str> {
        rows.iter().map(|r| r.id.as_deref().unwrap()).collect()
    }

    const A: &str = "0123456789abcdef0123456789abcdef";
    const B: &str = "fedcba9876543210fedcba9876543210";

    #[test]
    fn a_game_left_out_is_named_once_for_the_box() {
        let skipped = [
            (1, "Hades", Unshared::InHome),
            (2, "Chrome", Unshared::SystemFolder),
            (3, "Gone", Unshared::NotInSteam),
            (4, "Removed since", Unshared::InHome),
        ];
        let seats = [
            seat(A, false, Some(start(1, &[1, 2, 3, 4], &skipped))),
            seat(B, false, Some(start(2, &[1, 2, 3, 4], &skipped))),
        ];
        let rows = rows(
            &seats,
            &BTreeSet::from([1, 2, 3, 5]),
            &PrefixGames::default(),
        );
        let expected = [
            "seatcheck_shortcut_in_home",
            "seatcheck_shortcut_system_folder",
        ];
        assert_eq!(ids(&rows), expected);
        assert_eq!(rows[0].level, DiagnosticLevel::Warning);
        assert_eq!(rows[1].level, DiagnosticLevel::Info);
        assert_eq!(rows[0].params["game"], "Hades");
        assert!(rows[0].message.starts_with("Seats don't get Hades — "));
        assert!(rows.iter().all(|r| r.seat_id.is_none()));
    }

    #[test]
    fn a_game_of_its_own_prefix_carries_the_owner_s_choice() {
        let mut skipped = vec![
            (1, "Launcher", Unshared::OwnPrefix),
            (2, "Other", Unshared::OwnPrefix),
            (5, "Moved", Unshared::LaunchOptionsHome),
            (6, "Pinned", Unshared::PinnedPrefix),
        ];
        let fixable: Vec<_> = (100..100 + NAMED as u32).collect();
        skipped.extend(
            fixable
                .iter()
                .map(|&id| (id, "Downloads", Unshared::InHome)),
        );
        let mut record = start(1, &[1, 2, 3, 4, 5, 6], &skipped);
        let handed = |id, name: &str| Skipped::new(id, Some(name.into()), Unshared::OwnPrefix);
        record.prefix_shared = vec![handed(3, "Gift"), handed(4, "Returned")];
        let prefix = PrefixGames {
            shared: BTreeSet::from([2, 3, 5]),
        };
        let listed: BTreeSet<u32> = [1, 2, 3, 4, 5, 6].into_iter().chain(fixable).collect();
        let rows = rows(&[seat(A, false, Some(record))], &listed, &prefix);
        let rows = rows.get(NAMED..).unwrap();
        let expected = [
            "seatcheck_shortcuts_more",
            "seatcheck_shortcut_own_prefix",
            "seatcheck_shortcut_prefix_shared",
            "seatcheck_shortcut_launch_options_home",
            "seatcheck_shortcut_prefix_shared",
            "seatcheck_shortcut_prefix_taken_back",
        ];
        assert_eq!(ids(rows), expected);
        assert_eq!(
            rows[0].params["count"], "1",
            "the pinned game alone is counted"
        );
        let choices: Vec<_> = (rows.iter())
            .map(|r| r.prefix_game.map(|g| (g.appid, g.shared)))
            .collect();
        let expected = [
            None,
            Some((1, false)),
            Some((2, true)),
            Some((5, true)),
            Some((3, true)),
            Some((4, false)),
        ];
        assert_eq!(choices, expected);
        let codes: Vec<_> = rows.iter().map(|r| r.code.as_str()).collect();
        assert_eq!(codes[4..], [PREFIX_SHARED, PREFIX_SHARED]);
        assert!(rows[4].message.starts_with("You gave seats Gift, "));
    }

    #[test]
    fn the_newest_start_that_looked_at_a_game_speaks_for_it() {
        let fixed = [
            seat(
                A,
                false,
                Some(start(1, &[1], &[(1, "Hades", Unshared::InHome)])),
            ),
            seat(B, false, Some(start(2, &[1], &[]))),
        ];
        assert!(rows(&fixed, &BTreeSet::from([1]), &PrefixGames::default()).is_empty());
        let moved = [
            seat(
                A,
                false,
                Some(start(2, &[1], &[(1, "Hades", Unshared::InHome)])),
            ),
            seat(B, false, Some(start(1, &[1], &[]))),
        ];
        assert_eq!(
            ids(&rows(&moved, &BTreeSet::from([1]), &PrefixGames::default())),
            ["seatcheck_shortcut_in_home"]
        );
    }

    #[test]
    fn past_the_named_rows_the_rest_share_one() {
        let many = |why| -> Record {
            let names: Vec<String> = (0..13u32).map(|id| format!("Game {id:02}")).collect();
            let skipped: Vec<_> = (0..13u32)
                .map(|id| (id, names[id as usize].as_str(), why))
                .collect();
            start(1, &[], &skipped)
        };
        let seats = [seat(A, false, Some(many(Unshared::LaunchOptionsHome)))];
        let rows = rows(&seats, &(0..13).collect(), &PrefixGames::default());
        assert_eq!(rows.len(), NAMED + 1);
        let more = rows.last().unwrap();
        assert_eq!(more.id.as_deref(), Some("seatcheck_shortcuts_more"));
        assert_eq!(more.params["count"], "3");
        assert_eq!(more.message, "Seats don't get 3 more non-Steam games.");
        assert_eq!(more.level, DiagnosticLevel::Info);
        let fixable = [seat(A, false, Some(many(Unshared::InHome)))];
        let more = super::rows(&fixable, &(0..13).collect(), &PrefixGames::default())
            .pop()
            .unwrap();
        assert_eq!(more.level, DiagnosticLevel::Warning);
    }

    #[test]
    fn a_running_seat_counts_the_games_added_after_its_start() {
        let listed = BTreeSet::from([1, 2, 3, 4]);
        let seats = [
            seat(
                A,
                true,
                Some(start(1, &[1, 2], &[(2, "Chrome", Unshared::SystemFolder)])),
            ),
            seat(
                B,
                false,
                Some(start(2, &[1, 2, 4], &[(4, "Hades", Unshared::InHome)])),
            ),
        ];
        let pending: Vec<_> = rows(&seats, &listed, &PrefixGames::default())
            .into_iter()
            .filter(|r| r.code == "shortcuts_pending")
            .collect();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].seat_id.as_ref().unwrap().as_str(), A);
        assert_eq!(pending[0].params["count"], "1");
        assert_eq!(pending[0].level, DiagnosticLevel::Warning);
    }

    #[test]
    fn a_seat_whose_steam_had_nobody_signed_in_says_so() {
        let record = Record {
            no_account: true,
            ..start(1, &[1], &[])
        };
        let rows = rows(
            &[seat(A, true, Some(record))],
            &BTreeSet::from([1, 2]),
            &PrefixGames::default(),
        );
        assert_eq!(ids(&rows), ["seatcheck_shortcuts_no_account"]);
        assert_eq!(rows[0].seat_id.as_ref().unwrap().as_str(), A);
    }

    #[test]
    fn a_blocked_start_or_none_yet_counts_nothing() {
        let listed = BTreeSet::from([1, 2]);
        let seats = [seat(A, true, Some(Record::blocked())), seat(B, true, None)];
        assert!(rows(&seats, &listed, &PrefixGames::default()).is_empty());
    }

    #[test]
    fn doctor_reads_each_seat_s_row_of_the_file() {
        let a = start(1, &[7], &[(7, "Cel\u{202e}este\u{7}", Unshared::Missing)]);
        let one = shortcuts::with_seat(None, A, &a);
        let both = shortcuts::with_seat(Some(&one), B, &Record::blocked());
        assert_eq!(record_of(&both, A), Some(a));
        assert!(record_of(&both, B).unwrap().blocked);
        assert_eq!(record_of(&both, "cc"), None);
        let seats = [
            (SeatId::parse(A).unwrap(), true),
            (SeatId::parse(B).unwrap(), true),
        ];
        let rows = doctor_rows(
            &seats,
            &both,
            || BTreeSet::from([7, 8]),
            &PrefixGames::default(),
        );
        let expected = ["seatcheck_shortcut_missing", "seatcheck_shortcuts_pending"];
        assert_eq!(ids(&rows), expected);
        assert_eq!(rows[0].params["game"], "Celeste");
        assert!(doctor_rows(&seats, b"{}", || unreachable!(), &PrefixGames::default()).is_empty());
    }
}
