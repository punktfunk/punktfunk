//! Ending a launched game: the polite-then-kill ladder per platform, and ending a game an
//! earlier launch left running.

use super::reported_proc;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::OwnedChild;
use super::{report_exit, LeaseKind, LeaseShared, TERM_GRACE};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Polite then kill, on a detached thread: callers are teardown/`Drop` and
/// must not block. Idempotent.
pub fn terminate(shared: Arc<LeaseShared>, why: &'static str) {
    if !shared.is_trackable() {
        tracing::debug!(
            title = %shared.game.title,
            "asked to end an untracked title — nothing to end"
        );
        return;
    }
    if shared.terminating.swap(true, Ordering::SeqCst) {
        return;
    }
    tracing::info!(title = %shared.game.title, reason = why, "ending the launched game");
    // Read here: the client may leave before the thread runs.
    let streamed = !shared.cancel.load(Ordering::SeqCst);
    let name = "pf1-gameterm".to_string();
    let _ = std::thread::Builder::new().name(name).spawn(move || {
        if !terminate_blocking(&shared, streamed, why) {
            tracing::info!(title = %shared.game.title, "game not ended: its display is still up");
            shared.terminating.store(false, Ordering::SeqCst);
            return;
        }
        // A live session's watcher reports the exit. Once the session has left, this does. It
        // reports nothing for a nested game that [`end_nested`] has reported already.
        if shared.cancel.load(Ordering::Relaxed) {
            report_exit(&shared);
        }
    });
}

/// Blocking ladder, so a test can drive it synchronously. `streamed`: a session had the game
/// when its end was asked for. Returns `false` when the game runs on.
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
pub(super) fn terminate_blocking(shared: &LeaseShared, streamed: bool, why: &str) -> bool {
    match shared.kind {
        LeaseKind::Nested => {
            #[cfg(target_os = "linux")]
            return end_nested(shared, streamed, why);
        }
        LeaseKind::Child | LeaseKind::Matched | LeaseKind::Reported | LeaseKind::Adopted => {
            // A claim that lands while the ladder runs starts the title afresh; the
            // record goes once the ladder is through, so no claim adopts a corpse.
            if let Some(p) = &shared.procs {
                crate::launchreg::ending(p);
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            unix_term_ladder(shared);
            #[cfg(windows)]
            windows_term_ladder(shared);
            if let Some(p) = &shared.procs {
                crate::launchreg::ended(p);
            }
        }
        LeaseKind::Untracked => {}
    }
    true
}

/// A nested game goes down with its gamescope, so nothing ends while a session streams it. A
/// client asks and then leaves: the host waits [`TERM_GRACE`] for that and ends the game as one
/// left running ([`super::end_left`]). When the end was asked for after the session had left
/// (`streamed` is `false`), a game the host knows the processes of is asked to close, and any
/// other goes down with its gamescope at once.
#[cfg(target_os = "linux")]
fn end_nested(shared: &LeaseShared, streamed: bool, why: &str) -> bool {
    if !streamed {
        let known = (shared.procs.as_ref())
            .filter(|p| !p.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
        let left = known.and_then(crate::launchreg::take_left);
        // `None` with a record on its way out: another request already ends the game.
        if left.is_none() && !known.is_some_and(crate::launchreg::is_ending) {
            return (shared.gamescope).is_some_and(close_screen);
        }
        // Whoever ends the launch sends `game.exited`.
        shared.set_state(super::GameState::Exited);
        if let Some(left) = left {
            super::end_left(left, super::game_event_ref(shared), why);
        }
        return true;
    }
    let gone = |screen| crate::procscan::alive(&[screen]).is_empty();
    let mut left = None;
    let over = closed_within(TERM_GRACE, || {
        if !shared.cancel.load(Ordering::SeqCst) {
            return false;
        }
        left = (shared.procs.as_ref()).and_then(crate::launchreg::take_left);
        left.is_some() || shared.gamescope.is_some_and(gone)
    });
    if let Some(left) = left {
        // `Exited` first: `end_left` sends `game.exited`, so `report_exit` must not, and a
        // reconnect window of this game no longer keeps the gamescope open.
        shared.set_state(super::GameState::Exited);
        super::end_left(left, super::game_event_ref(shared), why);
    }
    over
}

/// Close the gamescope `screen` and say whether it is gone or going. It stays while a session uses
/// it, or while a game in it waits for its device to reconnect: the last window to run out closes
/// it. A lease's gamescope comes from the pool, so one the pool no longer has is being closed.
#[cfg(target_os = "linux")]
pub(super) fn close_screen(screen: crate::procscan::ProcRef) -> bool {
    let gone = || crate::procscan::alive(&[screen]).is_empty();
    if !gone() && !super::awaited_in(screen) {
        let why = "closed (the game in it was ended)";
        crate::vdisplay::registry::retire_kept_compositor(why, |pid| pid == screen.pid);
    }
    gone() || !crate::launchreg::pooled(screen.pid)
}

/// Whether the host-spawned child is gone, reaping it when it has exited.
/// `waitpid` answers for our own child only: already reaped elsewhere
/// ([`super::reap_later`], the watcher's `try_wait`), or never ours, is gone too.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn reap_child(owned: Option<OwnedChild>) -> bool {
    let Some(c) = owned else {
        return true;
    };
    let mut status = 0;
    // SAFETY: WNOHANG never blocks; the only write is the status word handed in.
    unsafe { libc::waitpid(c.pid as i32, &mut status, libc::WNOHANG) != 0 }
}

/// SIGTERM, wait, SIGKILL, reap. Targets are fixed at entry. Each matcher hit is
/// re-verified by start time before a signal ([`crate::procscan::Scanner::alive`]),
/// the child only while the lease still holds it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unix_term_ladder(shared: &LeaseShared) {
    let scanner = crate::procscan::Scanner::system();
    let owned = shared.owned_child();

    // Group-signal the child when it leads one: that reaches a shell
    // wrapper's grandchildren (the game). A per-pid sweep would miss them.
    // A non-leader's pid is free once the lease forgets it (reaped); a leader's
    // group id stays reserved while the group has members.
    let signal_child = |sig: i32| -> bool {
        let Some(c) = owned else { return false };
        if !c.group_leader && shared.owned_child().is_none() {
            return false;
        }
        let target = if c.group_leader {
            -(c.pid as i32)
        } else {
            c.pid as i32
        };
        // SAFETY: `kill` returns a status and touches no memory of ours. A
        // negative target is only a group this host created with the child
        // as leader (`OwnedChild::group_leader`) — never the host's group.
        unsafe { libc::kill(target, sig) == 0 }
    };
    // Matcher hits, `reported_proc` (the only member for Reported) and an adopted
    // launch's tree (all there is for Adopted: no child handle to group-signal). Taken
    // once: a process that starts after this point belongs to a session that
    // claimed the title while the ladder ran, and must outlive it.
    let targets = {
        let mut procs = shared.find_procs(&scanner);
        for p in reported_proc(shared)
            .into_iter()
            .chain(shared.adopted_tree())
        {
            if !procs.iter().any(|q| q.pid == p.pid) {
                procs.push(p);
            }
        }
        procs
    };
    let signal_matched = |sig: i32| -> usize {
        // Re-verify immediately; a recycle since last sweep is out.
        scanner
            .alive(&targets)
            .into_iter()
            // SAFETY: as above, for a single pid just re-verified as adopted.
            .filter(|p| unsafe { libc::kill(p.pid as i32, sig) == 0 })
            .count()
    };
    let signal_all = |sig: i32| -> usize { usize::from(signal_child(sig)) + signal_matched(sig) };
    // Reaped (or never ours), and the group it led, if any, empty too. A zombie
    // still answers signal 0; `waitpid` is what tells exited from present.
    let child_gone =
        || reap_child(owned) && !(owned.is_some_and(|c| c.group_leader) && signal_child(0));

    let asked = signal_all(libc::SIGTERM);
    tracing::debug!(
        title = %shared.game.title,
        signalled = asked,
        grace_s = TERM_GRACE.as_secs(),
        "asked the game to close"
    );
    if closed_within(TERM_GRACE, || {
        scanner.alive(&targets).is_empty() && child_gone()
    }) {
        tracing::info!(title = %shared.game.title, "the game closed when asked");
        return;
    }
    let killed = signal_all(libc::SIGKILL);
    tracing::warn!(
        title = %shared.game.title,
        killed,
        grace_s = TERM_GRACE.as_secs(),
        "the game did not close when asked — killed it"
    );
    // Kill lands within milliseconds. Unreaped, the child would sit as a zombie
    // the registry counted as running until the host exited.
    for _ in 0..20 {
        if child_gone() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// WM_CLOSE, wait, then terminate. No `Child` on Windows; fold in
/// [`LeaseShared::spawned`] and an adopted launch's tree, or an empty spec has nothing to end.
#[cfg(windows)]
fn windows_term_ladder(shared: &LeaseShared) {
    let scanner = crate::procscan::Scanner::system();
    let live = || {
        let mut procs = scanner.alive(&shared.find_procs(&scanner));
        // Re-verify and de-dupe. `spawned` and `reported_proc` join on the
        // same terms; Reported has only the latter.
        let mut fold = |p: crate::procscan::ProcRef| {
            if !scanner.alive(&[p]).is_empty() && !procs.iter().any(|q| q.pid == p.pid) {
                procs.push(p);
            }
        };
        if let Some(p) = shared.spawned {
            fold(p);
        }
        if let Some(p) = reported_proc(shared) {
            fold(p);
        }
        shared.adopted_tree().into_iter().for_each(&mut fold);
        procs
    };

    // Taken once: a process started after this belongs to a newer session (as on Unix).
    let targets = live();
    if targets.is_empty() {
        tracing::info!(title = %shared.game.title, "the game is already gone — nothing to end");
        return;
    }
    // WM_CLOSE is the window X; the game can save.
    let asked = signal(&targets, Force::Polite);
    tracing::debug!(
        title = %shared.game.title,
        windows_asked = asked,
        procs = targets.len(),
        grace_s = TERM_GRACE.as_secs(),
        "asked the game to close"
    );
    if closed_within(TERM_GRACE, || scanner.alive(&targets).is_empty()) {
        tracing::info!(title = %shared.game.title, "the game closed when asked");
        return;
    }
    // Fresh (pid, creation) before kill: Windows recycles pids quickly.
    let killed = signal(&scanner.alive(&targets), Force::Kill);
    tracing::warn!(
        title = %shared.game.title,
        killed,
        grace_s = TERM_GRACE.as_secs(),
        "the game did not close when asked — killed it"
    );
}

/// End pids a launch with no lease left adopted: the set it published to
/// [`crate::launchreg`] and what descends from it ([`crate::procscan::tree`]), nothing
/// else. A shell the host started is in the set; the game is its child. For
/// [`crate::session_settings::GameOnNewLaunch::End`] and [`super::end_detached`].
/// The caller reports the exit and puts the emulator bindings back.
///
/// Blocking, bounded by [`TERM_GRACE`].
pub fn end_previous_launch(title: &str, procs: &[crate::procscan::ProcRef], why: &str) -> usize {
    // Taken once, then re-verified before every signal (rule 2): remembered pids recycle.
    let first = crate::procscan::tree(procs);
    if first.is_empty() {
        return 0;
    }
    let live = || crate::procscan::alive(&first);
    tracing::info!(
        title,
        procs = first.len(),
        reason = why,
        "ending a game this host launched earlier"
    );
    signal(&first, Force::Polite);
    if closed_within(TERM_GRACE, || live().is_empty()) {
        tracing::info!(title, "the game closed when asked");
        return first.len();
    }
    let remaining = live();
    tracing::warn!(
        title,
        remaining = remaining.len(),
        grace_s = TERM_GRACE.as_secs(),
        "the game did not close when asked — killing it"
    );
    signal(&remaining, Force::Kill);
    first.len()
}

/// How often [`closed_within`] looks: a few process reads, and the next title waits on it.
const CLOSE_LOOK: Duration = Duration::from_millis(50);

/// Looks at `closed` every [`CLOSE_LOOK`] until it holds or `grace` runs out; whether it held.
/// The first look comes after one gap, so a game just asked to close is given time to start.
fn closed_within(grace: Duration, mut closed: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        std::thread::sleep(CLOSE_LOOK);
        if closed() {
            return true;
        }
    }
    false
}

/// How hard [`signal`] asks a game to go.
#[derive(Clone, Copy)]
enum Force {
    /// WM_CLOSE / SIGTERM, so the game can save.
    Polite,
    /// TerminateProcess / SIGKILL, for whatever ignored the polite ask.
    Kill,
}

/// Signal each of `procs`; returns how many it reached (windows asked, on Windows). Every pid is
/// matcher-adopted and re-verified by the caller just before: a group signal never comes here.
fn signal(procs: &[crate::procscan::ProcRef], force: Force) -> usize {
    #[cfg(windows)]
    {
        let pids: Vec<u32> = procs.iter().map(|p| p.pid).collect();
        match force {
            Force::Polite => crate::game_term::request_close(&pids),
            Force::Kill => crate::game_term::kill(&pids),
        }
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let sig = match force {
            Force::Polite => libc::SIGTERM,
            Force::Kill => libc::SIGKILL,
        };
        procs
            .iter()
            // SAFETY: `kill` returns a status and touches no memory of ours. Always a POSITIVE
            // pid — matcher-adopted, not a group we lead. A negative target would signal an
            // unrelated process group.
            .filter(|p| unsafe { libc::kill(p.pid as i32, sig) == 0 })
            .count()
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (procs, force);
        0
    }
}

/// The games [`end_others_for_new_launch`] ends when this client starts `game_id` now. None on
/// the default.
pub fn others_a_launch_ends(
    fingerprint: Option<&str>,
    game_id: Option<&str>,
) -> Vec<crate::launchreg::StillRunning> {
    match crate::session_settings::get().game_on_new_launch {
        crate::session_settings::GameOnNewLaunch::End => {
            crate::launchreg::others_still_running(fingerprint, game_id)
        }
        crate::session_settings::GameOnNewLaunch::Keep => Vec::new(),
    }
}

/// [`crate::session_settings::GameOnNewLaunch`] for a session about to launch
/// `game_id`.
///
/// Call **before** spawn. No-op on the default, or with no launch records.
/// Bare-spawn gamescope nests earlier, so the previous game closes *after*
/// the new one starts; it has its own display, so the contention is moot.
pub fn end_others_for_new_launch(fingerprint: Option<&str>, game_id: Option<&str>) {
    for other in others_a_launch_ends(fingerprint, game_id) {
        let why = "the player launched a different title";
        match crate::launchreg::take_detached(fingerprint, Some(&other.game_id)).pop() {
            Some(left) => super::end_detached_blocking(left, why),
            // A session still holds it, and its watcher reports the exit.
            None => {
                end_previous_launch(&other.game_id, &other.procs, why);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_close_inside_the_grace_stops_the_wait() {
        let mut looks = 0;
        assert!(closed_within(Duration::from_secs(60), || {
            looks += 1;
            looks == 2
        }));
        assert_eq!(looks, 2);
    }

    /// A game that closed at once is seen at the first look, inside the 1 s the exit watcher
    /// waits between its own.
    #[test]
    fn a_game_that_closed_at_once_is_seen_within_a_second() {
        let started = Instant::now();
        assert!(closed_within(Duration::from_secs(60), || true));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_game_still_open_at_the_deadline_reads_as_not_closed() {
        let mut looks = 0;
        assert!(!closed_within(Duration::from_millis(1), || {
            looks += 1;
            false
        }));
        assert_eq!(looks, 1);
    }
}
