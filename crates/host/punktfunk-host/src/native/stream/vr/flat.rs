//! When the room screen shows: while a flat game runs and no VR game draws.
//!
//! Steam says that a game runs, not which kind it is. The driver says whether a VR game draws. A
//! game that runs while none draws in VR is a flat one, or a VR game that is still starting.

use super::VrHost;
use crate::gamelease::OutcomeTx;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long after a VR game's last frame the room screen shows again: a game that lets go of its
/// textures between two levels does not flash the desk.
const VR_GAME_GONE: Duration = Duration::from_secs(3);
/// How often the host looks for a game Steam runs.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// Whether the room screen shows: `game_runs` in Steam, and `since_vr` is how long ago a VR game
/// last drew in this session, `None` for never.
fn shows(game_runs: bool, since_vr: Option<Duration>) -> bool {
    game_runs && since_vr.is_none_or(|ago| ago >= VR_GAME_GONE)
}

/// What a session knows of the games beside its headset. The stream's frames judge it: a SteamVR
/// that sends none moves nothing.
#[derive(Default)]
pub(super) struct FlatGame {
    /// The client asks for a room screen. [`watch`] looks for games only then.
    pub(super) wanted: Arc<AtomicBool>,
    /// A game ran at the last look.
    pub(super) runs: Arc<AtomicBool>,
    /// When a VR game last drew.
    vr_at: Option<Instant>,
    pub(super) shows: bool,
}

impl FlatGame {
    /// A frame came at `now`, while a VR game drew (`vr_game`) or not.
    pub(super) fn on_frame(&mut self, vr_game: bool, now: Instant) {
        if vr_game {
            self.vr_at = Some(now);
        }
        let since_vr = self.vr_at.map(|at| now.duration_since(at));
        let shows = shows(self.runs.load(Ordering::Relaxed), since_vr);
        if std::mem::replace(&mut self.shows, shows) != shows {
            tracing::info!(shows, "room screen for a flat game");
        }
    }
}

/// Whether a game runs after a look that `found` one or not. `ran` is the answer before it, and
/// `missed` whether the last look found none. One look can miss a game whose process it could not
/// read, and a stop costs the client its picture: two in a row say that the game ended.
fn still_runs(ran: bool, found: bool, missed: &mut bool) -> bool {
    let missed_before = std::mem::replace(missed, !found);
    found || (ran && !missed_before)
}

/// Look for a game Steam runs, each second while the client asks for a room screen, and keep the
/// answer in `runs` ([`still_runs`]). Ends with the session's control stream, whose sender is
/// `told`.
pub(super) async fn watch(
    host: Arc<VrHost>,
    wanted: Arc<AtomicBool>,
    runs: Arc<AtomicBool>,
    told: OutcomeTx,
) {
    let mut missed = false;
    loop {
        let run = if wanted.load(Ordering::Relaxed) {
            let look = host.clone();
            match tokio::task::spawn_blocking(move || look.game_runs()).await {
                Ok(found) => still_runs(runs.load(Ordering::Relaxed), found, &mut missed),
                Err(_) => return,
            }
        } else {
            false
        };
        if runs.swap(run, Ordering::Relaxed) != run {
            tracing::info!(runs = run, "game that steam runs beside the vr stream");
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
    use super::*;

    /// The room screen shows while a game runs and no VR game has drawn for three seconds.
    #[test]
    fn the_room_screen_shows_a_game_that_draws_in_no_headset() {
        let ago = |ms| Some(Duration::from_millis(ms));
        for (game_runs, since_vr, want) in [
            (false, None, false),
            (true, None, true),
            (true, ago(0), false),
            (true, ago(2_999), false),
            (true, ago(3_000), true),
            (false, ago(3_000), false),
        ] {
            assert_eq!(shows(game_runs, since_vr), want, "{game_runs} {since_vr:?}");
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

    /// One frame of a VR game hides the screen at once. A pause in its drawing shorter than three
    /// seconds shows nothing, and each of its frames starts the three seconds anew.
    #[test]
    fn a_vr_games_frame_hides_the_screen_until_three_seconds_after_its_last() {
        let mut flat = FlatGame::default();
        let start = Instant::now();
        let mut at = |ms, vr_game| {
            flat.on_frame(vr_game, start + Duration::from_millis(ms));
            flat.shows
        };
        assert!(!at(0, false), "no game was found yet");
        flat.runs.store(true, Ordering::Relaxed);
        let mut at = |ms, vr_game| {
            flat.on_frame(vr_game, start + Duration::from_millis(ms));
            flat.shows
        };
        assert!(at(10, false));
        assert!(!at(20, true));
        assert!(!at(2_000, false));
        assert!(!at(2_010, true), "it draws again");
        assert!(
            !at(5_000, false),
            "3 s after its first frames, not its last"
        );
        assert!(at(5_010, false));
    }
}
