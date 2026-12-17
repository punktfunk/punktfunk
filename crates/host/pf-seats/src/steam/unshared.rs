//! The owner's non-Steam shortcuts that a seat's start left out of the seat's Steam, with why,
//! and the Doctor rows read from that record.
//!
//! Each made seat's start writes its [`Record`] into [`RECORD_FILE`], keyed by seat id as
//! [`shortcuts::SEAT_FILE`] is. Doctor names each game left out once for the whole box. For each
//! running seat it counts the games the catalog lists that the seat neither got nor left out:
//! those were added after the seat started, or its Steam had nobody signed in then.

use super::shortcuts;
use crate::ipc::Diagnostic;
use crate::model::SeatId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The box file of each made seat's [`Record`], beside the box's [`shortcuts::SEAT_FILE`].
pub const RECORD_FILE: &str = "seat-shortcut-record.json";

/// Games named one row each in Doctor; the rest share one row.
const NAMED: usize = 10;

/// A game's name is the owner's text, so a longer one is cut.
const MAX_NAME_CHARS: usize = 80;

/// Why a seat's Steam didn't get one of the owner's shortcuts. The first four are the owner's
/// to fix, so Doctor warns; the others are notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unshared {
    /// Its folder sits directly in the owner's home, as Downloads does.
    InHome,
    /// Its folder's path has a character a unit file can't carry.
    PathCharacters,
    /// Its program isn't inside the folder it starts in.
    ProgramOutsideFolder,
    /// Windows: the seat's account can't open its program.
    AccountCantOpen,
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
    /// It names no folder of its own: none, or one that holds a home or `/`.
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
                     use, such as : or $. Rename the folder, then stop and start the seats."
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
                    "Seats don't get {game} — their accounts can't open its program. Move the \
                     game out of your user folder, then stop and start the seats."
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
                format!("Seats don't get {game} — its files aren't there any more."),
            ),
            Self::NoFolder => (
                "seatcheck_shortcut_no_folder",
                format!("Seats don't get {game} — Steam starts it from no folder of its own."),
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
    /// Its name in Steam, without control characters and cut at [`MAX_NAME_CHARS`].
    pub name: String,
    pub reason: Unshared,
}

impl Skipped {
    pub fn new(appid: u32, name: Option<String>, reason: Unshared) -> Self {
        let name = name.unwrap_or_default();
        let name = (name.chars().filter(|c| !c.is_control()))
            .take(MAX_NAME_CHARS)
            .collect::<String>();
        Self {
            appid,
            name: name.trim().to_owned(),
            reason,
        }
    }

    fn row(&self) -> Option<Diagnostic> {
        let game = match self.name.as_str() {
            "" => self.appid.to_string(),
            name => name.to_owned(),
        };
        let (id, english) = self.reason.worded(&game)?;
        let row = if self.reason.fixable() {
            Diagnostic::warning("shared_shortcut", english)
        } else {
            Diagnostic::info("shared_shortcut", english)
        };
        Some(row.worded(id).param("game", game))
    }
}

/// What one made seat's last start handed its Steam of the owner's shortcuts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The start handed nothing over, for a cause only the seat service's log names.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blocked: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped>,
}

impl Record {
    pub fn blocked() -> Self {
        Self {
            blocked: true,
            skipped: Vec::new(),
        }
    }
}

/// What Doctor reads of one made seat.
struct SeatView {
    id: SeatId,
    running: bool,
    /// Its row in [`RECORD_FILE`]; `None` until a start writes one.
    record: Option<Record>,
    /// Its row in [`shortcuts::SEAT_FILE`]: the shortcuts its Steam got.
    shared: BTreeSet<u32>,
}

/// Doctor's rows ([`rows`]) for the made `seats`, each with whether it runs. `records` is the
/// box's [`RECORD_FILE`], `shared` reads what a seat got, and `listed` reads the appids the
/// catalog lists, only when a seat has a record.
pub fn doctor_rows(
    seats: &[(SeatId, bool)],
    records: &[u8],
    shared: impl Fn(&SeatId) -> BTreeSet<u32>,
    listed: impl FnOnce() -> BTreeSet<u32>,
) -> Vec<Diagnostic> {
    let views: Vec<SeatView> = (seats.iter())
        .map(|(id, running)| SeatView {
            id: id.clone(),
            running: *running,
            record: record_of(records, id.as_str()),
            shared: shared(id),
        })
        .collect();
    if views.iter().all(|view| view.record.is_none()) {
        return Vec::new();
    }
    rows(&views, &listed())
}

/// The rows for `seats`: each game they left out that the catalog still lists, once,
/// the first [`NAMED`] by name and the rest in one row; then, for each running seat, how many
/// listed games it has neither got nor left out.
fn rows(seats: &[SeatView], listed: &BTreeSet<u32>) -> Vec<Diagnostic> {
    let mut left_out: BTreeMap<u32, &Skipped> = BTreeMap::new();
    let records = seats.iter().filter_map(|seat| seat.record.as_ref());
    for skipped in records.flat_map(|record| &record.skipped) {
        if listed.contains(&skipped.appid) && skipped.reason != Unshared::NotInSteam {
            left_out.entry(skipped.appid).or_insert(skipped);
        }
    }
    let mut left_out: Vec<&Skipped> = left_out.into_values().collect();
    left_out.sort_by(|a, b| (a.reason, &a.name).cmp(&(b.reason, &b.name)));
    let mut out: Vec<Diagnostic> = (left_out.iter().take(NAMED))
        .filter_map(|skipped| skipped.row())
        .collect();
    let more = left_out.len().saturating_sub(NAMED);
    if more > 0 {
        let english = match more {
            1 => "Seats don't get 1 more non-Steam game.".to_owned(),
            n => format!("Seats don't get {n} more non-Steam games."),
        };
        let row = Diagnostic::info("shared_shortcut", english);
        out.push(row.worded("seatcheck_shortcuts_more").param("count", more));
    }
    for seat in seats.iter().filter(|seat| seat.running) {
        let Some(record) = seat.record.as_ref().filter(|record| !record.blocked) else {
            continue;
        };
        let reasoned: BTreeSet<u32> = record.skipped.iter().map(|s| s.appid).collect();
        let count = (listed.iter())
            .filter(|id| !seat.shared.contains(id) && !reasoned.contains(id))
            .count();
        if count == 0 {
            continue;
        }
        let english = match count {
            1 => "1 of your non-Steam games isn't on this seat yet. Stop and start the seat to \
                  update its games."
                .to_owned(),
            n => format!(
                "{n} of your non-Steam games aren't on this seat yet. Stop and start the seat to \
                 update its games."
            ),
        };
        out.push(Diagnostic {
            seat_id: Some(seat.id.clone()),
            ..Diagnostic::warning("shortcuts_pending", english)
                .worded("seatcheck_shortcuts_pending")
                .param("count", count)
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

    fn seat(id: &str, running: bool, record: Option<Record>, shared: &[u32]) -> SeatView {
        SeatView {
            id: SeatId::parse(id).unwrap(),
            running,
            record,
            shared: shared.iter().copied().collect(),
        }
    }

    fn left_out(skipped: &[(u32, &str, Unshared)]) -> Record {
        Record {
            blocked: false,
            skipped: (skipped.iter())
                .map(|&(id, name, why)| Skipped::new(id, Some(name.into()), why))
                .collect(),
        }
    }

    const A: &str = "0123456789abcdef0123456789abcdef";
    const B: &str = "fedcba9876543210fedcba9876543210";

    #[test]
    fn a_game_left_out_is_named_once_for_the_box() {
        let record = left_out(&[
            (1, "Hades", Unshared::InHome),
            (2, "Chrome", Unshared::SystemFolder),
            (3, "Gone", Unshared::NotInSteam),
            (4, "Removed since", Unshared::InHome),
        ]);
        let seats = [
            seat(A, false, Some(record.clone()), &[]),
            seat(B, false, Some(record), &[]),
        ];
        let rows = rows(&seats, &BTreeSet::from([1, 2, 3, 5]));
        let ids: Vec<_> = rows.iter().map(|r| r.id.as_deref().unwrap()).collect();
        assert_eq!(
            ids,
            [
                "seatcheck_shortcut_in_home",
                "seatcheck_shortcut_system_folder"
            ]
        );
        assert_eq!(rows[0].level, DiagnosticLevel::Warning);
        assert_eq!(rows[1].level, DiagnosticLevel::Info);
        assert_eq!(rows[0].params["game"], "Hades");
        assert!(rows[0].message.starts_with("Seats don't get Hades — "));
        assert!(rows.iter().all(|r| r.seat_id.is_none()));
    }

    #[test]
    fn past_the_named_rows_the_rest_share_one() {
        let many: Vec<_> = (0..13u32)
            .map(|id| (id, format!("Game {id:02}"), Unshared::LaunchOptionsHome))
            .collect();
        let named: Vec<_> = many.iter().map(|(i, n, w)| (*i, n.as_str(), *w)).collect();
        let seats = [seat(A, false, Some(left_out(&named)), &[])];
        let rows = rows(&seats, &(0..13).collect());
        assert_eq!(rows.len(), NAMED + 1);
        let more = rows.last().unwrap();
        assert_eq!(more.id.as_deref(), Some("seatcheck_shortcuts_more"));
        assert_eq!(more.params["count"], "3");
        assert_eq!(more.message, "Seats don't get 3 more non-Steam games.");
    }

    #[test]
    fn a_running_seat_counts_what_it_neither_got_nor_left_out() {
        let record = left_out(&[(2, "Chrome", Unshared::SystemFolder)]);
        let listed = BTreeSet::from([1, 2, 3, 4]);
        let seats = [
            seat(A, true, Some(record.clone()), &[1]),
            seat(B, false, Some(record), &[1]),
        ];
        let pending: Vec<_> = rows(&seats, &listed)
            .into_iter()
            .filter(|r| r.code == "shortcuts_pending")
            .collect();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].seat_id.as_ref().unwrap().as_str(), A);
        assert_eq!(pending[0].params["count"], "2");
        assert_eq!(pending[0].level, DiagnosticLevel::Warning);
    }

    #[test]
    fn a_blocked_start_or_none_yet_counts_nothing() {
        let listed = BTreeSet::from([1, 2]);
        let seats = [
            seat(A, true, Some(Record::blocked()), &[]),
            seat(B, true, None, &[]),
        ];
        assert!(rows(&seats, &listed).is_empty());
    }

    #[test]
    fn a_record_sits_beside_another_seat_s_row() {
        let record = left_out(&[(7, "Celeste\u{7}", Unshared::Missing)]);
        let one = shortcuts::with_seat(None, A, &record);
        let both = shortcuts::with_seat(Some(&one), B, &Record::blocked());
        assert_eq!(record_of(&both, A), Some(record.clone()));
        assert_eq!(record_of(&both, A).unwrap().skipped[0].name, "Celeste");
        assert_eq!(record_of(&both, B), Some(Record::blocked()));
        assert_eq!(record_of(&both, "cc"), None);
    }
}
