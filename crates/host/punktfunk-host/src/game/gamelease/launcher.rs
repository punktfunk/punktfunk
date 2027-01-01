//! The wait for a launcher's window.
//!
//! A launcher entry (Steam Big Picture, Heroic) is not followed: the launcher outlives the
//! session, and its exit ends nothing. A client still holds its cover over the stream until the
//! launcher is up, so the entry's row says `launching` until the launcher shows a window it did
//! not have before the launch. It then says `untracked`, which is all the host ever knows of it.
//!
//! An entry with nothing to recognize the launcher by, or a compositor that lists no windows, has
//! no wait: its row says `untracked` from the start, and the client holds for a moment of its own.

use super::{GameState, LeaseShared, POLL, SHIM_WINDOW};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a launcher that runs may show no window. A client's cover gives up at 120 s and says
/// that the launcher did not open; the host ends the wait before that.
const WINDOW_WAIT: Duration = Duration::from_secs(60);

/// One look at a launcher.
pub(super) struct Seen {
    /// A process of its runs.
    pub(super) runs: bool,
    /// Its windows, each by the id its window list gives it. `None` where the list can't be read.
    pub(super) windows: Option<Vec<String>>,
}

type Look = Box<dyn Fn() -> Seen + Send>;

/// How to see a launcher's windows, and which of them it had before the launch.
pub struct LauncherWindows {
    look: Look,
    before: Vec<String>,
}

impl LauncherWindows {
    /// Call it before the launch starts: a window up by then is not the launch's. `None` where
    /// `spec` names nothing, or the windows can't be listed.
    pub fn before_launch(
        #[cfg(target_os = "linux")] compositor: crate::vdisplay::Compositor,
        spec: &crate::library::DetectSpec,
    ) -> Option<Self> {
        if spec.is_empty() {
            return None;
        }
        let spec = spec.clone();
        Self::seen_by(Box::new(move || {
            // No start floor: Big Picture is a window of the Steam that already runs.
            let live = crate::procscan::Scanner::system().find(&spec, None);
            let roots: Vec<u32> = live.iter().map(|p| p.pid).collect();
            let pids = crate::procscan::with_descendants(&roots);
            #[cfg(target_os = "linux")]
            let windows = crate::vdisplay::list_all_toplevels(compositor, &[]).map(|all| {
                all.into_iter()
                    .filter(|w| super::is_game_window(w, &pids, &spec))
                    .map(|w| w.id)
                    .collect()
            });
            #[cfg(windows)]
            let windows = crate::game_term::visible_windows(&pids).map(|all| {
                all.into_iter()
                    .map(|(hwnd, _)| format!("{:p}", hwnd.0))
                    .collect()
            });
            Seen {
                runs: !roots.is_empty(),
                windows,
            }
        }))
    }

    pub(super) fn seen_by(look: Look) -> Option<Self> {
        let before = look().windows?;
        Some(LauncherWindows { look, before })
    }

    /// Those of a launcher that runs and never shows one.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn never() -> Option<Self> {
        Self::seen_by(Box::new(|| Seen {
            runs: true,
            windows: Some(Vec::new()),
        }))
    }

    /// Why the wait is over `waited` after the launch started, `None` while it goes on. A list
    /// that can't be read shows no window, and the next look may read it.
    fn over(&self, waited: Duration) -> Option<&'static str> {
        let now = (self.look)();
        let windows = now.windows.unwrap_or_default();
        if windows.iter().any(|w| !self.before.contains(w)) {
            return Some("its window is up");
        }
        let (limit, why) = match (windows.is_empty(), now.runs) {
            // A second start of an open launcher hands off and raises the window it has.
            (false, _) => (SHIM_WINDOW, "it was already open"),
            // A launcher is a process within seconds: the hint names something else.
            (true, false) => (SHIM_WINDOW, "nothing its detect hint names runs"),
            (true, true) => (WINDOW_WAIT, "it never showed a window"),
        };
        (waited >= limit).then_some(why)
    }
}

/// Watches for the launcher's window on a thread of its own, for as long as the session holds the
/// lease. The launch counts from `started_at`, or from now. `None` with no thread.
pub(super) fn wait(
    shared: Arc<LeaseShared>,
    windows: LauncherWindows,
    started_at: Option<Instant>,
) -> Option<std::thread::JoinHandle<()>> {
    let started_at = started_at.unwrap_or_else(Instant::now);
    std::thread::Builder::new()
        .name("pf1-launcherwait".into())
        .spawn(move || {
            while !shared.cancel.load(Ordering::Relaxed) {
                if let Some(why) = windows.over(started_at.elapsed()) {
                    tracing::info!(title = %shared.game.title, why, "the wait for the launcher is over");
                    shared.set_state(GameState::Untracked);
                    return;
                }
                std::thread::sleep(POLL);
            }
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows(before: &[&str], runs: bool, now: Option<&[&str]>) -> LauncherWindows {
        let ids = |w: &[&str]| w.iter().map(ToString::to_string).collect::<Vec<_>>();
        let now = now.map(ids);
        LauncherWindows {
            look: Box::new(move || Seen {
                runs,
                windows: now.clone(),
            }),
            before: ids(before),
        }
    }

    /// Only a window the launcher did not have before the launch says it is up.
    #[test]
    fn a_launcher_is_up_once_it_has_a_new_window() {
        let soon = Duration::from_secs(1);
        // Big Picture beside the Steam window that was open.
        let up = windows(&["steam"], true, Some(&["steam", "bp"])).over(soon);
        assert_eq!(up, Some("its window is up"));
        // Big Picture in place of it.
        assert!(windows(&["steam"], true, Some(&["bp"]))
            .over(soon)
            .is_some());
        // Started cold.
        assert!(windows(&[], true, Some(&["heroic"])).over(soon).is_some());
        for (before, runs, now) in [
            (&["steam"][..], true, Some(&["steam"][..])),
            (&["steam"], true, Some(&[])),
            (&[], true, Some(&[])),
            (&[], false, Some(&[])),
            // A list that can't be read once is read again.
            (&[], true, None),
        ] {
            assert_eq!(windows(before, runs, now).over(soon), None, "{now:?}");
        }
    }

    /// Each wait that brings no window ends: one with nothing more to come at the hand-off, and a
    /// cold start, or a list that can't be read, before a client's cover gives up at 120 s.
    #[test]
    fn a_wait_with_no_new_window_ends() {
        let just = Duration::from_millis(1);
        for (runs, now, limit) in [
            (true, Some(&["heroic"][..]), SHIM_WINDOW),
            (false, Some(&[]), SHIM_WINDOW),
            (false, None, SHIM_WINDOW),
            (true, Some(&[]), WINDOW_WAIT),
            (true, None, WINDOW_WAIT),
        ] {
            let w = windows(&["heroic"], runs, now);
            assert_eq!(w.over(limit - just), None, "{limit:?}");
            assert!(w.over(limit).is_some(), "{limit:?}");
        }
        assert!(WINDOW_WAIT < Duration::from_secs(120));
    }
}
