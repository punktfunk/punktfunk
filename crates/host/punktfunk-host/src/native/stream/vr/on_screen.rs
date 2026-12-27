//! The VR game on the host's own screen, for a host whose setting asks for it.
//!
//! While SteamVR runs, Steam keeps its own page before a VR game on the screen, and no controller
//! reaches that page. The game's window lies behind it. The host puts it in front for as long as
//! the session streams the game. A flat game on the room screen takes precedence: that screen is
//! a capture of the same Game Mode, which must show the flat game then.

use super::flat;
use crate::gamelease::OutcomeTx;
use pf_vdisplay::GamescopeHeldOnScreen;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// How often the host looks at the setting, the game that draws and its window.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// The game to hold on the screen. `drawing` is the process that draws in VR, 0 for none, and
/// `held` the one on the screen now: a game that loads draws nothing for a while and stays.
fn wanted(on: bool, flat_shows: bool, drawing: u32, held: Option<u32>) -> Option<u32> {
    let drawing = (drawing != 0).then_some(drawing);
    drawing.or(held).filter(|_| on && !flat_shows)
}

/// One look: `held` becomes what [`wanted`] says. A window that went, or lost the screen, is let
/// go, and the next look takes it again. The old hold ends before the new one starts, because
/// two games' windows can have the same id.
fn look<W>(
    held: &mut Option<(u32, W)>,
    want: Option<u32>,
    holds: impl Fn(&W) -> bool,
    show: impl Fn(u32) -> Option<W>,
) {
    if let Some((pid, window)) = held.as_ref()
        && want == Some(*pid)
    {
        if !holds(window) {
            *held = None;
        }
        return;
    }
    *held = None;
    *held = want.and_then(|pid| Some((pid, show(pid)?)));
}

/// Look each second until the session's control stream ends, whose sender is `told`. `room` says
/// whether the room screen shows.
pub(super) async fn watch(shared: Arc<flat::Shared>, room: Arc<AtomicBool>, told: OutcomeTx) {
    let mut held = None;
    loop {
        let on = pf_host_config::row_bool("PUNKTFUNK_VR_GAME_ON_SCREEN");
        let drawing = shared.vr_pid.load(Ordering::Relaxed);
        let before = held.as_ref().map(|(pid, _)| *pid);
        let want = wanted(on, room.load(Ordering::Relaxed), drawing, before);
        if want.is_some() || held.is_some() {
            let looked = tokio::task::spawn_blocking(move || {
                let (holds, show) = (GamescopeHeldOnScreen::holds, GamescopeHeldOnScreen::show);
                look(&mut held, want, holds, show);
                held
            });
            let Ok(now) = looked.await else { return };
            held = now;
            let shown = held.as_ref().map(|(pid, _)| *pid);
            if shown != before {
                tracing::info!(pid = shown, "vr game on the host's screen");
            }
        }
        tokio::select! {
            biased;
            () = told.closed() => break,
            () = tokio::time::sleep(LOOK_EVERY) => {}
        }
    }
    // Letting go talks to the X server.
    let _ = tokio::task::spawn_blocking(move || drop(held)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// The setting, the room screen and a game's pause decide what the screen should show.
    #[test]
    fn the_screen_shows_the_game_that_draws_until_something_else_counts_more() {
        for (on, flat, drawing, held, want) in [
            (false, false, 7, None, None),
            (true, false, 0, None, None),
            (true, false, 7, None, Some(7)),
            (true, false, 0, Some(7), Some(7)),
            (true, false, 8, Some(7), Some(8)),
            (true, true, 7, Some(7), None),
            (false, false, 7, Some(7), None),
        ] {
            let got = wanted(on, flat, drawing, held);
            assert_eq!(got, want, "{on} {flat} {drawing} {held:?}");
        }
    }

    /// A window that logs when it takes the screen and when it lets go.
    struct Window<'a>(u32, &'a RefCell<Vec<String>>);

    impl Drop for Window<'_> {
        fn drop(&mut self) {
            self.1.borrow_mut().push(format!("-{}", self.0));
        }
    }

    /// The last window lets go before the next one takes the screen, a lost window is taken again
    /// at the look after, and a game with no window yet is asked for until it has one.
    #[test]
    fn a_window_lets_go_before_the_next_one_takes_the_screen() {
        let log = RefCell::new(Vec::new());
        let show = |pid| {
            log.borrow_mut().push(format!("+{pid}"));
            Some(Window(pid, &log))
        };
        let mut held = None;
        look(&mut held, Some(7), |_| true, |_| None);
        assert!(held.is_none(), "no window yet");
        look(&mut held, Some(7), |_| true, show);
        look(&mut held, Some(7), |_| true, show);
        look(&mut held, Some(7), |_| false, show);
        look(&mut held, Some(7), |_| true, show);
        look(&mut held, Some(8), |_| true, show);
        look(&mut held, None, |_| true, show);
        assert!(held.is_none());
        assert_eq!(*log.borrow(), ["+7", "-7", "+7", "-7", "+8", "-8"]);
    }
}
