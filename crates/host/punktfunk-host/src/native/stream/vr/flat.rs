//! When the room screen shows: while a flat game runs and no VR game draws.
//!
//! Steam says that a game runs, not which kind it is. The driver names the process that draws in
//! VR. The game it belongs to is the one whose launch reaper it runs under: Steam's process above
//! the game, which lives as long as the game does. A game that drew once in a session is a VR game
//! until it ends, so its pauses and its exit show nothing. Any other game that runs is a flat one,
//! or a VR game that has not drawn yet and shows its launcher.
//!
//! A game that Steam started in VR has [`VR_START`] for its first frame, and no room screen shows
//! in that time. Some then run flat after all, so the screen shows afterwards. Until it draws, such
//! a game can also wait for a button: the controllers stay SteamVR's too ([`super::pad`]).

use super::steamvr::{ProcRef, Steamvr};
use super::VrHost;
use crate::gamelease::OutcomeTx;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long after a VR game's last frame the room screen shows a flat game again. A VR game that
/// loads draws nothing for seconds, and another Steam app beside it counts as a flat game then. A
/// VR game whose launch reaper no look found counts as one too, until it ends: up to 8 s after its
/// last frame.
const VR_GAME_GONE: Duration = Duration::from_secs(10);
/// How long after Steam started a game in VR no room screen shows while the game has not drawn.
const VR_START: Duration = Duration::from_secs(60);
/// How often the host looks for a game Steam runs.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// Whether the room screen shows: `flat_runs` in Steam, and `since_vr` is how long ago a VR game
/// last drew in this session, `None` for never.
fn shows(flat_runs: bool, since_vr: Option<Duration>) -> bool {
    flat_runs && since_vr.is_none_or(|ago| ago >= VR_GAME_GONE)
}

/// What a session's stream and its looks for games ([`watch`]) tell each other.
#[derive(Default)]
pub(super) struct Shared {
    /// The client asks for a room screen. [`watch`] looks for games only then.
    pub(super) wanted: AtomicBool,
    /// A game that has not drawn in VR ran at the last look.
    flat_runs: AtomicBool,
    /// A game that Steam started in VR had not drawn at the last look.
    pub(super) vr_awaited: AtomicBool,
    /// The process that draws in VR, as the last frame names it; 0 for none.
    pub(super) vr_pid: AtomicU32,
}

/// What a session knows of the games beside its headset. The stream's frames judge it: a SteamVR
/// that sends none moves nothing.
#[derive(Default)]
pub(super) struct FlatGame {
    pub(super) shared: Arc<Shared>,
    /// When a VR game last drew.
    vr_at: Option<Instant>,
    pub(super) shows: bool,
}

impl FlatGame {
    /// A frame came at `now`, and the process `vr_pid` drew its scene; 0 is none.
    pub(super) fn on_frame(&mut self, vr_pid: u32, now: Instant) {
        self.shared.vr_pid.store(vr_pid, Ordering::Relaxed);
        if vr_pid != 0 {
            self.vr_at = Some(now);
        }
        let since_vr = self.vr_at.map(|at| now.duration_since(at));
        let shows = shows(self.shared.flat_runs.load(Ordering::Relaxed), since_vr);
        if std::mem::replace(&mut self.shows, shows) != shows {
            tracing::info!(shows, "room screen for a flat game");
        }
    }
}

/// Whether a game runs that has not drawn in VR, and the reapers this call added to `vr_games`.
///
/// `games` holds the launch reapers of the games Steam runs, and `vr_games` those of the games that
/// drew in VR. `vr_pid` is the process that draws now; with 0 none does. Every one of `games` above
/// that process, by the `(pid, parent)` rows of `parents`, is added: launch options that wrap the
/// game's command put the wrapper into `games` too. A reaper leaves `vr_games` when it is no longer
/// `alive`, and not when `games` misses it for a moment.
fn flat_game_runs(
    vr_games: &mut Vec<ProcRef>,
    vr_pid: u32,
    games: &[ProcRef],
    alive: impl Fn(ProcRef) -> bool,
    parents: impl FnOnce() -> Vec<(u32, u32)>,
) -> (bool, Vec<ProcRef>) {
    vr_games.retain(|g| alive(*g));
    let mut flat = games.to_vec();
    flat.retain(|g| !vr_games.contains(g));
    if vr_pid == 0 || flat.is_empty() {
        return (!flat.is_empty(), Vec::new());
    }
    let parents = parents();
    let draws = |g: &ProcRef| crate::procscan::descend(&[g.pid], &parents).contains(&vr_pid);
    let (joined, flat): (Vec<_>, Vec<_>) = flat.into_iter().partition(draws);
    vr_games.extend(&joined);
    (!flat.is_empty(), joined)
}

/// One look: [`flat_game_runs`] now, and no game that Steam started in VR less than [`VR_START`]
/// ago has yet to draw. It reads all of `/proc` once, and once more while a process draws in VR
/// beside a game that is not among `vr_games`.
fn look(steamvr: &dyn Steamvr, shared: &Shared, vr_games: &mut Vec<ProcRef>) -> bool {
    let vr_pid = shared.vr_pid.load(Ordering::Relaxed);
    let games = steamvr.games();
    let alive = |reaper: ProcRef| !steamvr.alive(&[reaper]).is_empty();
    let (flat_runs, joined) = flat_game_runs(vr_games, vr_pid, &games, alive, || steamvr.parents());
    for reaper in joined {
        tracing::info!(vr_pid, reaper = reaper.pid, "steam game that draws in vr");
    }
    let awaited = games.iter().filter(|g| !vr_games.contains(g));
    let newest = awaited.filter_map(|g| steamvr.launched_in_vr(*g)).min();
    if shared.vr_awaited.swap(newest.is_some(), Ordering::Relaxed) != newest.is_some() {
        tracing::info!(awaited = newest.is_some(), "first vr frame of a steam game");
    }
    flat_runs && newest.is_none_or(|ago| ago >= VR_START)
}

/// Whether a game runs after a look that `found` one or not. `ran` is the answer before it, and
/// `missed` whether the last look found none. One look can miss a game whose process it could not
/// read, and a stop costs the client its picture: two in a row say that the game ended.
fn still_runs(ran: bool, found: bool, missed: &mut bool) -> bool {
    let missed_before = std::mem::replace(missed, !found);
    found || (ran && !missed_before)
}

/// Look for a flat game that Steam runs, each second while the client asks for a room screen, and
/// keep the answer in `shared` ([`still_runs`]). Ends with the session's control stream, whose
/// sender is `told`.
pub(super) async fn watch(host: Arc<VrHost>, shared: Arc<Shared>, told: OutcomeTx) {
    let mut missed = false;
    let mut vr_games = Vec::new();
    loop {
        let runs = if shared.wanted.load(Ordering::Relaxed) {
            let (host, seen) = (host.clone(), shared.clone());
            let mut games = std::mem::take(&mut vr_games);
            let looked = tokio::task::spawn_blocking(move || {
                let found = look(host.steamvr(), &seen, &mut games);
                (found, games)
            });
            let Ok((found, games)) = looked.await else {
                return;
            };
            vr_games = games;
            let ran = shared.flat_runs.load(Ordering::Relaxed);
            still_runs(ran, found, &mut missed)
        } else {
            false
        };
        if shared.flat_runs.swap(runs, Ordering::Relaxed) != runs {
            tracing::info!(runs, "flat game that steam runs beside the vr stream");
        }
        tokio::select! {
            biased;
            () = told.closed() => return,
            () = tokio::time::sleep(LOOK_EVERY) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::steamvr::fake::{Fake, Setup};
    use super::*;

    /// The room screen shows while a flat game runs and no VR game has drawn for ten seconds.
    #[test]
    fn the_room_screen_shows_a_game_that_draws_in_no_headset() {
        let ago = |ms| Some(Duration::from_millis(ms));
        for (flat_runs, since_vr, want) in [
            (false, None, false),
            (true, None, true),
            (true, ago(0), false),
            (true, ago(3_000), false),
            (true, ago(9_999), false),
            (true, ago(10_000), true),
            (false, ago(10_000), false),
        ] {
            assert_eq!(shows(flat_runs, since_vr), want, "{flat_runs} {since_vr:?}");
        }
    }

    /// Looks in a row at the games Steam runs. A game is flat until a process below its launch
    /// reaper draws in VR, and a VR game from then on until that reaper has ended, whatever else
    /// draws. A process under no reaper makes no game a VR game.
    #[test]
    fn a_game_that_drew_in_vr_is_no_flat_game_until_it_ends() {
        let p = |pid, start| ProcRef { pid, start };
        // The games A and B, a flat one, and a game with A's pids that starts later.
        let (a, b, flat, a2) = (p(10, 1), p(40, 1), p(20, 1), p(10, 2));
        // A launch option's wrapper, and the reaper below it.
        let (w, r) = (p(50, 1), p(51, 1));
        // A script runs between each reaper and its game's process. 31 has no reaper.
        let a_rows = [(12, 11), (11, 10), (22, 21), (21, 20), (31, 1)];
        let b_rows = [(42, 41), (41, 40), (53, 52), (52, 51), (51, 50)];
        let mut vr_games = Vec::new();
        for (step, games, missed, vr_pid, want, kept) in [
            ("no game", vec![], None, 0, false, vec![]),
            ("A starts", vec![a], None, 0, true, vec![]),
            ("no reaper above", vec![a], None, 31, true, vec![]),
            ("A draws", vec![a], None, 12, false, vec![a]),
            ("A pauses or exits", vec![a], None, 0, false, vec![a]),
            ("a look misses A", vec![], Some(a), 0, false, vec![a]),
            ("the look after", vec![a], None, 0, false, vec![a]),
            ("a flat game", vec![flat, a], None, 0, true, vec![a]),
            ("A beside it", vec![flat, a], None, 12, true, vec![a]),
            ("A's pids again", vec![a2], None, 0, true, vec![]),
            ("that one draws", vec![a2], None, 12, false, vec![a2]),
            ("the flat one", vec![flat], None, 0, true, vec![]),
            ("A, B is flat", vec![a, b], None, 12, true, vec![a]),
            ("B draws too", vec![a, b], None, 42, false, vec![a, b]),
            ("both pause", vec![a, b], None, 0, false, vec![a, b]),
            ("a wrapped game", vec![w, r], None, 0, true, vec![]),
            ("it draws", vec![w, r], None, 53, false, vec![w, r]),
            ("it pauses", vec![w, r], None, 0, false, vec![w, r]),
            ("it ends", vec![], None, 0, false, vec![]),
            ("wrapper missed", vec![r], None, 53, false, vec![r]),
            ("wrapper seen", vec![w, r], None, 53, false, vec![r, w]),
        ] {
            let alive = |g| games.contains(&g) || missed == Some(g);
            let parents = || [a_rows, b_rows].concat();
            let (found, _) = flat_game_runs(&mut vr_games, vr_pid, &games, alive, parents);
            assert_eq!(found, want, "{step}");
            assert_eq!(vr_games, kept, "{step}");
        }
    }

    /// One look that finds no game changes nothing, two in a row end it, and one look finds the
    /// next.
    #[test]
    fn a_game_ends_after_two_looks_that_find_none() {
        let (mut ran, mut missed) = (false, false);
        let looks = [false, true, false, true, false, false, false, true, false];
        let runs = looks.map(|found| {
            ran = still_runs(ran, found, &mut missed);
            ran
        });
        let want = [false, true, true, true, true, false, false, true, true];
        assert_eq!(runs, want);
    }

    /// Two VR games, one after the other, in seconds from the first one's launch, with a look and
    /// then a frame each second. Each shows its launcher until it draws, and its exit shows
    /// nothing: Steam still runs the first 8 s after its last frame, and the second 3 s after.
    #[test]
    fn the_exit_of_a_vr_game_never_shows_the_screen() {
        let steamvr = Fake::new(Setup::default());
        let (mut flat, mut vr_games, mut missed) = (FlatGame::default(), Vec::new(), false);
        let start = Instant::now();
        for s in 0..1_160 {
            let game = |pid| ProcRef { pid, start: 1 };
            let (runs, vr_pid, want) = match s {
                0..25 => (Some(game(500)), 0, true),
                25..=530 => (Some(game(500)), 501, false),
                531..539 => (Some(game(500)), 0, false),
                551..573 => (Some(game(600)), 0, true),
                573..=1_144 => (Some(game(600)), 601, false),
                1_145..1_148 => (Some(game(600)), 0, false),
                _ => (None, 0, false),
            };
            *steamvr.games.lock().unwrap() = Vec::from_iter(runs);
            let found = look(&*steamvr, &flat.shared, &mut vr_games);
            let ran = flat.shared.flat_runs.load(Ordering::Relaxed);
            let runs = still_runs(ran, found, &mut missed);
            flat.shared.flat_runs.store(runs, Ordering::Relaxed);
            flat.on_frame(vr_pid, start + Duration::from_secs(s));
            assert_eq!(flat.shows, want, "at {s} s");
        }
    }

    /// A game that Steam started in VR shows no screen in its first minute, not even that of a flat
    /// game beside it. It is awaited until it draws or ends, and shows as a flat one after the
    /// minute.
    #[test]
    fn a_game_started_in_vr_shows_no_screen_before_it_draws() {
        let steamvr = Fake::new(Setup::default());
        let (shared, mut vr_games) = (Shared::default(), Vec::new());
        let [vr, flat] = [500, 600].map(|pid| ProcRef { pid, start: 1 });
        for (step, games, ago, vr_pid, want, awaited) in [
            ("it starts", vec![vr], 0, 0, false, true),
            ("it loads", vec![vr], 59, 0, false, true),
            ("it runs flat", vec![vr], 60, 0, true, true),
            ("it draws late", vec![vr], 70, 501, false, false),
            ("it pauses", vec![vr], 80, 0, false, false),
            ("it ended", vec![], 0, 0, false, false),
            ("a flat game", vec![flat], 0, 0, true, false),
            ("it starts beside that", vec![flat, vr], 0, 0, false, true),
            ("it draws beside that", vec![flat, vr], 9, 501, true, false),
        ] {
            *steamvr.games.lock().unwrap() = games;
            *steamvr.vr_launch.lock().unwrap() = Some((vr, Duration::from_secs(ago)));
            shared.vr_pid.store(vr_pid, Ordering::Relaxed);
            assert_eq!(look(&*steamvr, &shared, &mut vr_games), want, "{step}");
            assert_eq!(shared.vr_awaited.load(Ordering::Relaxed), awaited, "{step}");
        }
    }

    /// One frame of a VR game hides the screen at once. A pause in its drawing shorter than ten
    /// seconds shows nothing, and each of its frames starts the ten seconds anew.
    #[test]
    fn a_vr_games_frame_hides_the_screen_until_ten_seconds_after_its_last() {
        let mut flat = FlatGame::default();
        let start = Instant::now();
        let mut at = |ms, vr_pid| {
            flat.on_frame(vr_pid, start + Duration::from_millis(ms));
            flat.shows
        };
        assert!(!at(0, 0), "no game was found yet");
        flat.shared.flat_runs.store(true, Ordering::Relaxed);
        let mut at = |ms, vr_pid| {
            flat.on_frame(vr_pid, start + Duration::from_millis(ms));
            flat.shows
        };
        assert!(at(10, 0));
        assert!(!at(20, 501));
        assert!(!at(2_000, 0));
        assert!(!at(2_010, 501), "it draws again");
        assert!(!at(12_000, 0), "10 s after its first frames, not its last");
        assert!(at(12_010, 0));
    }
}
