//! When the room screen shows: while a flat game runs and no VR game draws.
//!
//! Steam says that a game runs, not which kind it is. The driver names the process that draws in
//! VR. The game it belongs to is the one whose launch reaper it runs under: Steam's process above
//! the game, which lives as long as the game does. A game that drew once in a session is a VR game
//! until it ends, so its pauses and its exit show nothing. Any other game that runs is a flat one,
//! or a VR game that has not drawn yet and shows its launcher.

use super::steamvr::{ProcRef, Steamvr};
use super::VrHost;
use crate::gamelease::OutcomeTx;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long after a VR game's last frame the room screen shows a flat game again. A VR game that
/// loads draws nothing for seconds, while another Steam app may run beside it. One that no look
/// found under a launch reaper may still be a game Steam runs: the host has seen the end of one up
/// to 8 s after its last frame.
const VR_GAME_GONE: Duration = Duration::from_secs(10);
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
    /// The process that draws in VR, as the last frame names it; 0 for none.
    vr_pid: AtomicU32,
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

/// A game that drew in VR in this session: its launch reaper and the process that drew.
struct VrGame {
    reaper: ProcRef,
    pid: u32,
}

/// Whether one of `games`, the launch reapers of the games Steam runs, has not drawn in VR, and
/// the reaper of the game that joined `vr_games` in this call. That is the one `vr_pid` runs under
/// by `parents`, `(pid, parent)` rows; 0 draws nothing. A game leaves `vr_games` once its reaper is
/// not `alive`: one that `games` misses for a moment stays.
fn flat_game_runs(
    vr_games: &mut Vec<VrGame>,
    vr_pid: u32,
    games: &[ProcRef],
    alive: impl Fn(ProcRef) -> bool,
    parents: impl FnOnce() -> Vec<(u32, u32)>,
) -> (bool, Option<ProcRef>) {
    vr_games.retain(|g| alive(g.reaper));
    let mut joined = None;
    if vr_pid != 0 && vr_games.iter().all(|g| g.pid != vr_pid) {
        let parents = parents();
        let tree = |g: &ProcRef| crate::procscan::descend(&[g.pid], &parents);
        joined = games.iter().copied().find(|g| tree(g).contains(&vr_pid));
        vr_games.extend(joined.map(|reaper| VrGame {
            reaper,
            pid: vr_pid,
        }));
    }
    let flat = |game: &ProcRef| vr_games.iter().all(|g| g.reaper != *game);
    (games.iter().any(flat), joined)
}

/// One look: [`flat_game_runs`] now. It reads all of `/proc` once, and once more while a process
/// draws that is not among `vr_games`.
fn look(steamvr: &dyn Steamvr, shared: &Shared, vr_games: &mut Vec<VrGame>) -> bool {
    let vr_pid = shared.vr_pid.load(Ordering::Relaxed);
    let games = steamvr.games();
    let alive = |reaper: ProcRef| !steamvr.alive(&[reaper]).is_empty();
    let (flat_runs, joined) = flat_game_runs(vr_games, vr_pid, &games, alive, || steamvr.parents());
    if let Some(reaper) = joined {
        tracing::info!(vr_pid, reaper = reaper.pid, "steam game that draws in vr");
    }
    flat_runs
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
    /// reaper draws in VR, and a VR game from then on until that reaper has ended. A process
    /// under no reaper makes no game a VR game.
    #[test]
    fn a_game_that_drew_in_vr_is_no_flat_game_until_it_ends() {
        let p = |pid, start| ProcRef { pid, start };
        let (vr, flat, reused) = (p(10, 1), p(20, 1), p(10, 2));
        // Each game's process has a wrapper between itself and its reaper; 31 has no reaper.
        let rows = [(12, 11), (11, 10), (22, 21), (21, 20), (31, 1)];
        let mut vr_games = Vec::new();
        for (step, games, missed, vr_pid, want, kept) in [
            ("no game", vec![], None, 0, false, None),
            ("it starts", vec![vr], None, 0, true, None),
            ("no reaper above", vec![vr], None, 31, true, None),
            ("it draws", vec![vr], None, 12, false, Some(vr)),
            ("it pauses or exits", vec![vr], None, 0, false, Some(vr)),
            ("a look misses it", vec![], Some(vr), 0, false, Some(vr)),
            ("the look after", vec![vr], None, 0, false, Some(vr)),
            ("a flat game", vec![flat, vr], None, 0, true, Some(vr)),
            ("both", vec![flat, vr], None, 12, true, Some(vr)),
            ("the pids again", vec![reused], None, 0, true, None),
            ("it draws too", vec![reused], None, 12, false, Some(reused)),
            ("the flat one", vec![flat], None, 0, true, None),
        ] {
            let alive = |g| games.contains(&g) || missed == Some(g);
            let parents = || rows.to_vec();
            let (found, _) = flat_game_runs(&mut vr_games, vr_pid, &games, alive, parents);
            assert_eq!(found, want, "{step}");
            let reapers: Vec<_> = vr_games.iter().map(|g| g.reaper).collect();
            assert_eq!(reapers, Vec::from_iter(kept), "{step}");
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
