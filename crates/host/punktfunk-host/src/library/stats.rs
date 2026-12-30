//! Per-title play stats: last played, total play time, last run, launch count.
//!
//! A side table like `hidden.rs`: scanner and plugin titles are rebuilt on every
//! reconcile, so numbers written onto an entry would vanish. Keys are the stable
//! `<store>:<external_id>` ids. [`record_launch`] fires when this host spawns a
//! title; [`record_run_time`] adds what the lease watcher saw running
//! ([`crate::gamelease`]). A reconnect adopts the running game: neither a launch
//! nor a new run. Both credit only a recorded launch ([`crate::launchreg`]).
//! Each also credits the session's profile under `by_profile`; the totals count
//! every launch once, profile or not.
//!
//! A host writes its own file and no other. A box with seats answers with the seats' numbers
//! added to its own ([`game_stats`]), because a device reads its library from the box.
//!
//! Play time is time under a watcher: from the game seen running to its exit,
//! flushed once a minute so a crash loses under one. A game kept alive after its
//! session ends is not counted until a client comes back for it. Pin
//! `library-stats.json` in the tests below.

use super::*;
use crate::profiles::{Profile, Profiles};
use crate::seats::row_in;
use pf_paths::seat::{HostRole, PLAY_STATS, SEAT_STATS};
use std::sync::Mutex;
use std::time::Duration;

/// One title's numbers. On the wire as `GameEntry.stats`; absent until the first launch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct GameStats {
    /// Unix ms of the most recent launch. Stamped at launch, so a game just started sorts first.
    pub last_played_unix_ms: u64,
    /// Every run added up.
    pub play_time_ms: u64,
    /// The run that started at `last_played_unix_ms`. Still growing while it runs.
    pub last_run_ms: u64,
    pub launch_count: u32,
}

impl GameStats {
    fn launched(&mut self, now_ms: u64) {
        self.last_played_unix_ms = now_ms;
        self.last_run_ms = 0;
        self.launch_count = self.launch_count.saturating_add(1);
    }

    #[cfg_attr(target_os = "macos", allow(dead_code, reason = "no watcher on macOS"))]
    fn ran(&mut self, delta_ms: u64) {
        self.play_time_ms = self.play_time_ms.saturating_add(delta_ms);
        self.last_run_ms = self.last_run_ms.saturating_add(delta_ms);
    }

    /// Adds a seat's numbers of the same title. The last run is the later launch's.
    fn add(&mut self, theirs: GameStats) {
        if theirs.last_played_unix_ms >= self.last_played_unix_ms {
            self.last_played_unix_ms = theirs.last_played_unix_ms;
            self.last_run_ms = theirs.last_run_ms;
        }
        self.play_time_ms = self.play_time_ms.saturating_add(theirs.play_time_ms);
        self.launch_count = self.launch_count.saturating_add(theirs.launch_count);
    }
}

/// One title on `GET /library`: the host-wide numbers, plus `mine` for the profile the
/// request named (`?as=`) once that profile has launched the title.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EntryStats {
    #[serde(flatten)]
    pub totals: GameStats,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mine: Option<GameStats>,
}

/// One title in the file: the totals inline, then each profile's own numbers.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct TitleStats {
    #[serde(flatten)]
    pub totals: GameStats,
    /// Profile id → that profile's numbers. Absent until a profile launches the title.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_profile: BTreeMap<String, GameStats>,
}

impl TitleStats {
    /// The entry's `stats`, with `mine` filled for `profile`.
    pub(crate) fn entry(&self, profile: Option<&str>) -> EntryStats {
        EntryStats {
            totals: self.totals,
            mine: profile.and_then(|p| self.by_profile.get(p)).copied(),
        }
    }

    fn each(&mut self, profile: Option<&str>, f: impl Fn(&mut GameStats)) {
        f(&mut self.totals);
        if let Some(p) = profile {
            f(self.by_profile.entry(p.to_string()).or_default());
        }
    }

    /// Adds a seat's numbers of the same title: its totals, and those of each profile `plays`
    /// says plays on that seat.
    fn add(&mut self, theirs: TitleStats, plays: impl Fn(&str) -> bool) {
        self.totals.add(theirs.totals);
        for (profile, stats) in theirs.by_profile {
            if plays(&profile) {
                self.by_profile.entry(profile).or_default().add(stats);
            }
        }
    }
}

/// `library-stats.json`. A `BTreeMap` keeps the file diffable.
#[derive(Debug, Default, Serialize, Deserialize)]
struct StatsFile {
    #[serde(default)]
    games: BTreeMap<String, TitleStats>,
}

/// This host's own numbers, the one file it writes.
fn stats_path() -> PathBuf {
    pf_paths::config_dir().join(PLAY_STATS)
}

/// Where a host in `role` finds the numbers of the box's seats: a folder per seat, named by its
/// id. The door reads the supervisor's copies beside the library. The box's host on Windows reads
/// each seat host's own config dir. No other host answers for a seat.
fn seats_dir(role: HostRole, windows: bool) -> Option<PathBuf> {
    match role {
        HostRole::Door => Some(pf_paths::seat::library_dir().join(SEAT_STATS)),
        HostRole::Plain if windows => Some(crate::seats::hosts_dir()),
        HostRole::Plain | HostRole::Seat(_) => None,
    }
}

/// Each seat's id and its folder in [`seats_dir`].
pub(super) fn seat_folders() -> Vec<(String, PathBuf)> {
    let Some(dir) = seats_dir(pf_paths::seat::role(), cfg!(windows)) else {
        return Vec::new();
    };
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let named = entries.filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())));
    named
        .filter(|(id, _)| pf_paths::seat::validate_seat_id(id).is_ok())
        .collect()
}

/// A stats file with thousands of titles stays under one megabyte.
const MAX_SEAT_BYTES: u64 = 8 * 1024 * 1024;

/// The numbers a seat's host left in `dir`: none from a link, a file over [`MAX_SEAT_BYTES`] or
/// one that does not parse. A file with a second name never gets here: the supervisor copies none
/// on Linux, and on Windows only SYSTEM and administrators write `dir`.
fn seat_file(dir: &Path) -> StatsFile {
    let path = dir.join(PLAY_STATS);
    let plain =
        std::fs::symlink_metadata(&path).is_ok_and(|md| md.is_file() && md.len() <= MAX_SEAT_BYTES);
    if plain {
        read_json_or_default(&path)
    } else {
        StatsFile::default()
    }
}

fn save_file(file: &StatsFile) -> Result<()> {
    save_json(&stats_path(), &serde_json::to_string_pretty(file)?)
}

/// Load-modify-save under one lock: a launch and another game's minute flush
/// run on different threads and must not lose each other's write. A file that does not parse
/// is left as it is.
fn update(id: &str, f: impl FnOnce(&mut TitleStats)) {
    static LOCK: Mutex<()> = Mutex::new(());
    let _serial = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut file: StatsFile = match read_json_for_write(&stats_path()) {
        Ok(file) => file,
        Err(e) => {
            tracing::warn!(error = %e, id, "library-stats.json not updated");
            return;
        }
    };
    f(file.games.entry(id.to_string()).or_default());
    if let Err(e) = save_file(&file) {
        tracing::warn!(error = %e, id, "library-stats.json not written");
    }
}

/// Every title's numbers as this host answers with them: its own, and on a box each seat's added.
/// The door plays nothing, so there the owner's, copied beside the library, stand for its own. A
/// seat speaks for the profile that plays on it alone: what its file says of another counts only
/// in the totals. A malformed or absent file adds nothing.
pub(crate) fn game_stats() -> BTreeMap<String, TitleStats> {
    let own = if pf_paths::seat::role().is_door() {
        pf_paths::seat::library_dir().join(PLAY_STATS)
    } else {
        stats_path()
    };
    let mut games = read_json_or_default::<StatsFile>(&own).games;
    let seats = seat_folders();
    if seats.is_empty() {
        return games;
    }
    let profiles = Profiles::load_with(None, None).list();
    for (seat, dir) in seats {
        let on_seat = |p: &Profile| row_in(&p.os_account, None, false) == Some(seat.as_str());
        let plays = |id: &str| profiles.iter().any(|p| p.id == id && on_seat(p));
        for (id, theirs) in seat_file(&dir).games {
            games.entry(id).or_default().add(theirs, plays);
        }
    }
    games
}

/// Fill `stats.mine` on `games` with `profile`'s numbers. The files are read once for the lot.
pub(crate) fn fill_mine<'a>(games: impl IntoIterator<Item = &'a mut GameEntry>, profile: &str) {
    let stats = game_stats();
    for g in games {
        if let Some(t) = stats.get(&g.id) {
            g.stats = Some(t.entry(Some(profile)));
        }
    }
}

/// This host spawned `id` just now, for `profile`'s session. Not for an adopted
/// launch (a reconnect).
pub fn record_launch(id: &str, profile: Option<&str>) {
    let now_ms = crate::clock::unix_ms();
    update(id, |s| s.each(profile, |g| g.launched(now_ms)));
}

/// `id` was seen running for another `delta` since the last call.
#[cfg_attr(target_os = "macos", allow(dead_code, reason = "no watcher on macOS"))]
pub fn record_run_time(id: &str, profile: Option<&str>, delta: Duration) {
    if delta.is_zero() {
        return;
    }
    let ms = delta.as_millis() as u64;
    update(id, |s| s.each(profile, |g| g.ran(ms)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A launch stamps and counts; runs add to both totals; the next launch
    /// resets only the last run.
    #[test]
    fn runs_add_up_and_a_new_launch_resets_the_last_run() {
        let mut s = GameStats::default();
        s.launched(100);
        s.ran(5);
        s.ran(7);
        assert_eq!(
            s,
            GameStats {
                last_played_unix_ms: 100,
                play_time_ms: 12,
                last_run_ms: 12,
                launch_count: 1,
            }
        );
        s.launched(200);
        assert_eq!(s.last_played_unix_ms, 200);
        assert_eq!(s.play_time_ms, 12, "the total survives a launch");
        assert_eq!(s.last_run_ms, 0, "the new run starts empty");
        assert_eq!(s.launch_count, 2);
    }

    /// A seat's account can write any number: the sum stops at the largest one.
    #[test]
    fn a_seat_s_numbers_never_overflow_the_sum() {
        let most = GameStats {
            last_played_unix_ms: u64::MAX,
            play_time_ms: u64::MAX,
            last_run_ms: u64::MAX,
            launch_count: u32::MAX,
        };
        let mut sum = GameStats::default();
        sum.launched(100);
        sum.ran(5);
        sum.add(most);
        assert_eq!(sum, most);
    }

    /// Only a box finds seats: the door beside its library, the box's host on Windows in the
    /// seat hosts' config dirs. Any other host answers with its own file.
    #[test]
    fn only_a_box_reads_the_seats_numbers() {
        use pf_paths::seat::SeatRole;
        let beside = pf_paths::seat::library_dir().join("seat-stats");
        assert_eq!(seats_dir(HostRole::Door, false), Some(beside));
        let hosts = pf_seats::persistence::default_root().join("hosts");
        assert_eq!(seats_dir(HostRole::Plain, true), Some(hosts));
        assert_eq!(seats_dir(HostRole::Plain, false), None);
        for role in [SeatRole::Contract, SeatRole::Owner] {
            for windows in [true, false] {
                assert_eq!(seats_dir(HostRole::Seat(role), windows), None);
            }
        }
    }

    #[test]
    fn malformed_file_keeps_no_stats() {
        let f: StatsFile = serde_json::from_str("{ not json").unwrap_or_default();
        assert!(f.games.is_empty());
        let f: StatsFile = serde_json::from_str("{}").expect("an empty object is valid");
        assert!(f.games.is_empty(), "absent key means no stats");
    }

    /// The persisted shape is the contract an operator may hand-edit — pin it.
    #[test]
    fn file_roundtrips_the_documented_shape() {
        let raw = r#"{"games":{"steam:70":{"last_played_unix_ms":1757160000000,"play_time_ms":5400000,"last_run_ms":2700000,"launch_count":12}}}"#;
        let f: StatsFile = serde_json::from_str(raw).expect("parses");
        assert_eq!(f.games["steam:70"].totals.launch_count, 12);
        assert_eq!(serde_json::to_string(&f).expect("serializes"), raw);

        let raw = r#"{"games":{"steam:70":{"last_played_unix_ms":9,"play_time_ms":5,"last_run_ms":5,"launch_count":2,"by_profile":{"4f1c3a9b0e27":{"last_played_unix_ms":9,"play_time_ms":5,"last_run_ms":5,"launch_count":1}}}}}"#;
        let f: StatsFile = serde_json::from_str(raw).expect("parses");
        assert_eq!(
            f.games["steam:70"].by_profile["4f1c3a9b0e27"].launch_count,
            1
        );
        assert_eq!(serde_json::to_string(&f).expect("serializes"), raw);
    }

    /// Totals count every launch; a profile counts only its own.
    #[test]
    fn a_profile_counts_its_own_and_the_totals_count_all() {
        let mut t = TitleStats::default();
        t.each(Some("kid"), |g| g.launched(100));
        t.each(Some("kid"), |g| g.ran(30));
        t.each(None, |g| g.launched(200));
        t.each(Some("enrico"), |g| g.launched(300));
        t.each(Some("enrico"), |g| g.ran(10));
        assert_eq!(t.totals.launch_count, 3);
        assert_eq!(t.totals.play_time_ms, 40);
        assert_eq!(t.totals.last_played_unix_ms, 300);
        assert_eq!(t.by_profile["kid"].play_time_ms, 30);
        assert_eq!(t.by_profile["enrico"].launch_count, 1);
        assert_eq!(t.entry(Some("kid")).mine.unwrap().last_played_unix_ms, 100);
        assert_eq!(t.entry(Some("gone")).mine, None);
        assert_eq!(t.entry(None).totals, t.totals);
    }

    /// `mine` sits inside `stats`, beside the totals a client already reads.
    #[test]
    fn mine_rides_beside_the_totals_on_the_wire() {
        let mut t = TitleStats::default();
        t.each(Some("kid"), |g| g.launched(100));
        let wire = serde_json::to_value(t.entry(Some("kid"))).unwrap();
        assert_eq!(wire["launch_count"], 1);
        assert_eq!(wire["mine"]["launch_count"], 1);
        assert!(serde_json::to_value(t.entry(None))
            .unwrap()
            .get("mine")
            .is_none());
    }
}
