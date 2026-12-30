//! Lease on a launched game: when it started, when it exits, how to end it
//! (`design/session-game-lifetime.md`).
//!
//! Defined by how to recognize the game ([`crate::library::DetectSpec`]), not by a
//! pid. Store URIs hand off to a launcher that exits; a held [`LeaseKind::Child`]
//! falls back to recognition the moment that child is a shim. A process the host
//! did start is a second signal ([`LeaseRequest::spawned`] on Windows, a `Child`
//! on Linux).
//!
//! Ending a game costs unsaved progress. Three rules:
//!
//! 1. **Opt-in.** [`GameOnSessionEnd::Keep`] is the default
//!    ([`crate::session_settings`]).
//! 2. **Never a surprise on a network blip.** `Always` waits a reconnect grace
//!    window; a reconnecting client re-adopts.
//! 3. **Only this session's game.** Adopt only pids that started after this
//!    launch, and re-verify start time before signalling ([`crate::procscan`]).

use crate::library::DetectSpec;
pub use crate::library::GameRef;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

mod exit;
#[cfg(any(target_os = "linux", windows))]
mod launcher;
mod terminate;
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
use exit::{Presence, Sighting, Verdict};
#[cfg(any(target_os = "linux", windows))]
pub use launcher::LauncherWindows;
#[cfg(target_os = "linux")]
pub use terminate::others_a_launch_ends;
pub use terminate::{end_others_for_new_launch, end_previous_launch, terminate};

/// 300 s cold-start budget. A Steam boot plus first-run shader compile can take
/// that long. A miss leaves the session streaming the launcher, which is valid.
const START_GRACE: Duration = Duration::from_secs(300);
/// 1 s poll. Imperceptible against startup/shutdown; a `/proc` sweep stays a
/// fraction of one core.
const POLL: Duration = Duration::from_secs(1);
/// 3 s unseen before exit. A launcher re-exec or mid-game restart is shorter.
pub(crate) const EXIT_CONFIRM: Duration = Duration::from_secs(3);
/// 5 s successful child exit = launcher hand-off, never the game. Apollo's `auto_detach` uses
/// the same 5 s for any exit code.
pub(crate) const SHIM_WINDOW: Duration = Duration::from_secs(5);
/// 30 s of room in a test's wait for the synced writes a launch and an exit make. A busy disk
/// takes seconds for each, and such a wait ends as soon as its state arrives.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) const SLOW_DISK: Duration = Duration::from_secs(30);
/// 10 s after SIGTERM / WM_CLOSE before SIGKILL. Enough to save.
const TERM_GRACE: Duration = Duration::from_secs(10);
/// Cap on [`crate::procscan::running_hint`] holding off an exit after every
/// process is gone.
///
/// The hint covers a re-exec gap of seconds. Past 30 s the game is gone
/// whatever the hint says. Steam's Windows `Running` flag can stay set after
/// an unclean exit; an unbounded veto never ends the session. Ending a moment
/// early (reconnect; `finish` does not kill) is cheaper than ending never.
const VETO_LIMIT: Duration = Duration::from_secs(30);
/// 60 s between play-time flushes ([`crate::library::record_run_time`]). A
/// host crash loses at most this much of the current run.
const STATS_FLUSH: Duration = Duration::from_secs(60);

/// Spawned child, and whether a group signal is safe for it.
#[derive(Clone, Copy, Debug)]
pub struct OwnedChild {
    pub pid: u32,
    /// Group leader? `kill(-pid)` hits the group whose id is `pid`. A
    /// non-leader shares the host's group — signal that pid only.
    #[cfg_attr(windows, allow(dead_code, reason = "POSIX only"))]
    pub group_leader: bool,
}

#[derive(Clone, Debug)]
pub enum LeaseKind {
    /// Bare-spawn gamescope: node death is the exit; closing the display
    /// ends the game.
    Nested,
    /// Host-spawned child. Process group is the game until it proves a shim,
    /// then [`LeaseKind::Matched`].
    Child,
    /// Recognized by [`DetectSpec`]; a launcher owns the process.
    Matched,
    /// Launcher reports start/stop ([`crate::runstate`]); the host has no
    /// process of its own. Covers a title with nothing to scan (`playnite://`).
    Reported,
    /// The processes an earlier session of this launch was seen as
    /// ([`crate::launchreg::LiveProcs`]). A reconnect spawns nothing, so with no
    /// other signal those are all this lease has of the game.
    Adopted,
    /// No detect signals, no owned child, no provider, nothing adopted. Both
    /// lifetime behaviours stay inert; the host logs once rather than guessing.
    Untracked,
}

impl LeaseKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Nested => "nested",
            Self::Child => "child",
            Self::Matched => "matched",
            Self::Reported => "reported",
            Self::Adopted => "adopted",
            Self::Untracked => "untracked",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum GameState {
    Launching = 0,
    Running = 1,
    Exited = 2,
    /// [`LeaseKind::Untracked`]: never observes start or stop. Terminal.
    /// Distinct from [`Running`](Self::Running) — that would claim liveness
    /// the host cannot back up, and `session_on_game_exit` can never fire. A launcher the host
    /// can see opening is [`Launching`](Self::Launching) first, until its window is up.
    Untracked = 3,
    /// The game's own window is on screen. Follows
    /// [`Running`](Self::Running), often far later: the process is up while
    /// Proton builds a prefix or a splash sits on a black window.
    Window = 4,
}

impl GameState {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Running,
            2 => Self::Exited,
            3 => Self::Untracked,
            4 => Self::Window,
            _ => Self::Launching,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Launching => "launching",
            Self::Running => "running",
            Self::Exited => "exited",
            Self::Untracked => "untracked",
            Self::Window => "window",
        }
    }
}

/// Identity, live state, and enough to end the game. Outlives the session:
/// held in an `Arc` by the watcher and, after a disconnect, the grace registry.
pub struct LeaseShared {
    pub game: GameRef,
    pub client: String,
    /// Stable id of the device that launched it, for the game events' hook filter.
    pub fingerprint: Option<String>,
    /// The launching session's preset, on the game events.
    pub preset: Option<crate::events::PresetRef>,
    pub plane: crate::events::Plane,
    /// The launching session's profile: play time is credited to it, the game events name it.
    pub profile: Option<crate::events::ProfileRef>,
    kind: LeaseKind,
    state: AtomicU8,
    /// Set when the session drops its [`GameLease`]. The watcher goes on alone, to report the
    /// game's exit ([`Watcher::watch_exit`]).
    cancel: Arc<AtomicBool>,
    /// Recognition. Empty for [`LeaseKind::Untracked`] and a game with no detect signals.
    spec: DetectSpec,
    /// Process tree recognition may look in ([`LeaseRequest::scope_pid`]).
    scope_pid: Option<u32>,
    /// The compositor a nested game runs in ([`LeaseRequest::gamescope`]).
    #[cfg(target_os = "linux")]
    pub(in crate::game) gamescope: Option<crate::procscan::ProcRef>,
    /// Launch instant on the process-start timeline ([`launch_clock`]): adopt
    /// floor. `None` = no clock, so only detect signals are used.
    launch_stamp: Option<f64>,
    /// Host-spawned child ([`LeaseKind::Child`]). Cleared once reaped.
    child: Mutex<Option<OwnedChild>>,
    /// Spawned pid with no `Child` handle ([`LeaseRequest::spawned`]), pinned
    /// to start time. Never cleared: every read re-verifies via
    /// [`crate::procscan::Scanner::alive`], so a recycled pid reads as gone.
    spawned: Option<crate::procscan::ProcRef>,
    /// This launch's registry slot ([`crate::launchreg::LiveProcs`]): [`terminate()`]
    /// marks the record ending, then drops it. `None` if unrecorded.
    procs: Option<crate::launchreg::LiveProcs>,
    /// Being ended: another request is a no-op, and the watcher's exit is not the player
    /// quitting. Cleared when the game runs on.
    terminating: AtomicBool,
    /// Seen running at least once. Distinguishes "exited" from "never started".
    was_running: AtomicBool,
    /// Last seen running, unix ms. 0 = never.
    last_seen_ms: AtomicU64,
    /// Client to tell when this launch dies on the spot ([`LeaseRequest::outcome`]).
    outcome: Option<OutcomeTx>,
    /// The window stage is watching a compositor that lists windows, and has
    /// not found the game's yet. A launch hold waits on it past `running`.
    awaiting_window: AtomicBool,
    /// The emulator bindings this launch's prepare wrote, the only ones its exit reverts
    /// ([`LeaseRequest::bindings`]).
    bindings: Option<u64>,
}

impl LeaseShared {
    /// The profile play time is credited to.
    fn profile_id(&self) -> Option<String> {
        self.profile.as_ref().map(|p| p.id.clone())
    }

    pub fn state(&self) -> GameState {
        GameState::from_u8(self.state.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub fn kind(&self) -> &LeaseKind {
        &self.kind
    }

    pub fn is_terminating(&self) -> bool {
        self.terminating.load(Ordering::Relaxed)
    }

    /// A Gaming↔Desktop switch takes down the session the game runs in: the exit that follows
    /// is the host's, not the player quitting, and leaves nothing to end.
    pub fn end_with_session(&self) {
        self.terminating.store(true, Ordering::SeqCst);
    }

    pub fn is_trackable(&self) -> bool {
        !matches!(self.kind, LeaseKind::Untracked)
    }

    /// Everything this lease's signals match, inside its scope if it has one.
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    fn find_procs(&self, scanner: &crate::procscan::Scanner) -> Vec<crate::procscan::ProcRef> {
        let live = scanner.find(&self.spec, self.launch_stamp);
        match self.scope_pid {
            Some(root) => crate::procscan::under(&live, root),
            None => live,
        }
    }

    /// What the record holds of this launch, still alive. Empty for an unrecorded one.
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    fn recorded(&self) -> Vec<crate::procscan::ProcRef> {
        self.procs.as_ref().map_or_else(Vec::new, |slot| {
            crate::procscan::alive(&slot.lock().unwrap_or_else(|e| e.into_inner()))
        })
    }

    /// All an [`LeaseKind::Adopted`] lease can end: [`Self::recorded`] and what descends
    /// from it. Empty for every other kind, whose ladders find their own targets.
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    pub(super) fn adopted_tree(&self) -> Vec<crate::procscan::ProcRef> {
        if !matches!(self.kind, LeaseKind::Adopted) {
            return Vec::new();
        }
        crate::procscan::tree(&self.recorded())
    }

    /// Running, and this host will say `window` once the game's window is up.
    pub fn awaits_window(&self) -> bool {
        self.awaiting_window.load(Ordering::Relaxed) && self.state() == GameState::Running
    }

    /// An earlier session of this launch, or this one, has seen its game up.
    fn was_up(&self) -> bool {
        (self.procs.as_ref()).is_some_and(crate::launchreg::was_up)
    }

    /// No session of this launch has seen its game up.
    pub fn still_starting(&self) -> bool {
        (self.state() == GameState::Launching || self.awaits_window()) && !self.was_up()
    }

    fn set_state(&self, s: GameState) {
        self.state.store(s as u8, Ordering::Relaxed);
        self.note_up();
    }

    /// Put it on the launch record once the game is up: running, with no window to come.
    fn note_up(&self) {
        let up = matches!(self.state(), GameState::Running | GameState::Window);
        if let Some(procs) = self.procs.as_ref().filter(|_| up && !self.awaits_window()) {
            crate::launchreg::up(procs);
        }
    }

    fn owned_child(&self) -> Option<OwnedChild> {
        *self.child.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// After reap: never signal this pid; the kernel may reuse the number.
    fn forget_child(&self) {
        *self.child.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Session handle. Drop cancels the watcher; the *game* is the caller's
/// decision via [`crate::session_settings`] at teardown ([`on_session_end`]).
pub struct GameLease {
    shared: Arc<LeaseShared>,
    /// Dropped, not joined: after `cancel` the watcher ends by itself, with the game or once
    /// another session watches it.
    watcher: Option<std::thread::JoinHandle<()>>,
    /// Workspace this launch owns on the streamed head
    /// ([`crate::vdisplay::WorkspaceClaim`]). Released in `Drop`, so a game
    /// that crashed leaves the operator's workspace back where it was.
    #[cfg(target_os = "linux")]
    workspace: Option<crate::vdisplay::WorkspaceClaim>,
}

impl GameLease {
    pub fn shared(&self) -> Arc<LeaseShared> {
        self.shared.clone()
    }

    /// The watcher still runs. One that gave up on a game that never appeared leaves its state
    /// at `launching`.
    pub fn watching(&self) -> bool {
        self.watcher.as_ref().is_some_and(|w| !w.is_finished())
    }
}

/// Takes the session off the watch and gives the workspace back. Runs on every exit, panic
/// included: the session guard owns this handle.
impl Drop for GameLease {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Ordering::SeqCst);
        // Drop the JoinHandle; do not join. The watcher may run as long as the game.
        drop(self.watcher.take());
        #[cfg(target_os = "linux")]
        if let Some(ws) = self.workspace.take() {
            ws.release();
        }
    }
}

/// The process tree a lease may narrow its scan to ([`LeaseRequest::scope_pid`]).
///
/// Only where the game is guaranteed to descend from `gamescope`: the launch is that
/// compositor's own primary child, or it goes through the Steam running under it. Anything else
/// a keep-alive reuse starts is spawned by the host, beside gamescope rather than under it, and a
/// scoped scan would never find it: a Steam started that way included.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only"))]
pub fn scan_scope(nested_spawn: bool, steam_launch: bool, gamescope: Option<u32>) -> Option<u32> {
    (nested_spawn || steam_launch)
        .then_some(gamescope)
        .flatten()
}

/// Inputs for [`open`]. Only the launch site has all of them.
pub struct LeaseRequest {
    pub game: GameRef,
    pub client: String,
    /// Stable id of the device that launched it. `None` for an anonymous client.
    pub fingerprint: Option<String>,
    /// The launching session's preset; `None` for plain settings and on GameStream.
    pub preset: Option<crate::events::PresetRef>,
    pub plane: crate::events::Plane,
    /// The launching session's profile, credited in play stats.
    pub profile: Option<crate::events::ProfileRef>,
    pub spec: DetectSpec,
    /// `true` when a bare-spawn gamescope owns the game.
    pub nested: bool,
    /// That gamescope's pid, so recognition stays inside this seat's process tree
    /// ([`crate::procscan::under`]). `None` scans the whole uid, as every other lease does.
    /// [`scan_scope`] owns when it may be set.
    pub scope_pid: Option<u32>,
    /// The process of the gamescope a nested game runs in, whichever session started that one.
    /// Ending the game closes it.
    #[cfg(target_os = "linux")]
    pub gamescope: Option<u32>,
    /// Opens a launcher, not a game: always [`LeaseKind::Untracked`].
    ///
    /// A launcher has no exit to detect (Big Picture is a mode of Steam, not
    /// a process). Without the flag, "Steam was already running" vs not
    /// would pick `Child` vs shim-untracked for the same tile. With
    /// [`WindowSource::Launcher`] its row still says `launching` until its window is up.
    pub launcher: bool,
    /// Host-spawned child and whether it leads its process group
    /// ([`OwnedChild::group_leader`]).
    pub child: Option<(std::process::Child, bool)>,
    /// Pid with no `Child` handle (Windows `CreateProcessAsUserW`). Same
    /// role as [`Self::child`]: without it an empty [`DetectSpec`] is
    /// [`LeaseKind::Untracked`]. Pinned to start time at [`open`]
    /// ([`crate::procscan::Scanner::resolve`]).
    pub spawned: Option<u32>,
    /// When the host started the launch's process. The [`SHIM_WINDOW`] checks and the start
    /// deadline count from it, so a write between the start and [`open`] does not push them
    /// back. `None` when this request started nothing: the watcher counts from its own start.
    pub started_at: Option<Instant>,
    /// Process-start-timeline seconds from **before** spawn ([`launch_clock`]): adopt
    /// floor, so a copy already open is not this session. `None` disables
    /// the filter. A reconnect inherits it from [`crate::launchreg`].
    pub launch_stamp: Option<f64>,
    /// Adopted pids, published so the launch record outlives this watcher
    /// ([`crate::launchreg::LiveProcs`]). `None` if unrecorded. A reconnect's slot already
    /// holds the original launch's, and the lease watches them ([`LeaseKind::Adopted`]).
    pub procs: Option<crate::launchreg::LiveProcs>,
    /// Workspace the streamed head gave this launch, if any
    /// ([`crate::library::adopt_launch_workspace`]). Released with the lease.
    #[cfg(target_os = "linux")]
    pub workspace: Option<crate::vdisplay::WorkspaceClaim>,
    /// Where to look for this game's window. `None` where there is no source: the
    /// lease never reports `window`, and a launch hold ends at `running`.
    pub window: Option<WindowSource>,
    /// Where to say this launch died on the spot. `None` leaves the finding in
    /// the log only.
    pub outcome: Option<OutcomeTx>,
    /// The emulator bindings this launch's own prepare wrote
    /// ([`crate::launchreg::Claim::bindings`]): its exit reverts those, never another launch's
    /// of the same title. `None` reverts only bindings no launch owns.
    pub bindings: Option<u64>,
}

/// Where the window stage looks, and what it does with the first window it
/// recognizes as the game's.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
pub struct WindowStage {
    pub head: crate::session_status::StreamedHead,
    pub on_window: crate::library::OnWindow,
}

/// Where the watcher looks for the game's window.
pub enum WindowSource {
    /// The compositor's own window list ([`crate::vdisplay::list_all_toplevels`]). `stage`
    /// places the first window, where a head is known and the compositor allows it.
    #[cfg(target_os = "linux")]
    Toplevels {
        compositor: crate::vdisplay::Compositor,
        stage: Option<WindowStage>,
    },
    /// This seat's gamescope presenting Steam `appid`, per its focused-app control atom.
    #[cfg(target_os = "linux")]
    Gamescope { seat: Option<String>, appid: u32 },
    /// The interactive desktop's top-level windows. `raise` puts the first one in front.
    #[cfg(windows)]
    Desktop { raise: bool },
    /// The windows of a launcher ([`LeaseRequest::launcher`]), the only source its lease reads.
    #[cfg(any(target_os = "linux", windows))]
    Launcher(LauncherWindows),
}

/// Process-start-timeline seconds for adopt-against ([`crate::procscan::launch_stamp`]).
/// Call **before** spawn ([`LeaseRequest::launch_stamp`]).
pub fn launch_clock() -> Option<f64> {
    // No platform gate: `procscan::launch_stamp` is already `None` with no matcher.
    // A platform left without its floor runs `find(spec, None)`, which adopts a copy
    // the player already had open.
    crate::procscan::launch_stamp()
}

pub type OnExit = Box<dyn Fn() + Send + Sync>;

/// Where a launch outcome goes: the session's control task writes it to the
/// client. `None` for a lease with nobody streaming to tell.
pub type OutcomeTx = tokio::sync::mpsc::UnboundedSender<punktfunk_core::quic::LaunchOutcome>;

/// Did this launch die on the spot, or is it a hand-off to a game still coming up?
///
/// Only a *failing* exit inside [`SHIM_WINDOW`] with nothing left to recognize.
/// A launcher hands off cleanly, and a Proton prefix build never reaches here at
/// all: its shell exits with success and the scan waits out [`START_GRACE`].
fn died_on_the_spot(quick: bool, success: bool, fallback: &LeaseKind) -> bool {
    quick && !success && matches!(fallback, LeaseKind::Untracked)
}

/// What the player is told when a launch exits on the spot.
///
/// 127 and 126 are the shell's own "no such command" / "cannot execute"; named,
/// because a number is not a next move. Anything else gets how long it lasted.
fn early_exit_message(
    title: &str,
    code: Option<i32>,
    secs: f32,
) -> punktfunk_core::quic::LaunchOutcome {
    use punktfunk_core::quic::{LaunchOutcome, LaunchOutcomeKind};
    let failed = |text: String| LaunchOutcome::new(LaunchOutcomeKind::Failed, &text);
    match code {
        Some(127) => failed(format!(
            "Couldn't start {title} — the host can't find its launch command"
        ))
        .worded("launch_command_missing", &[("title", title)]),
        Some(126) => failed(format!(
            "Couldn't start {title} — the host can't run its launch command"
        ))
        .worded("launch_command_not_runnable", &[("title", title)]),
        _ => {
            let seconds = format!("{secs:.1}");
            failed(format!(
                "Couldn't start {title} — it closed again after {seconds} s"
            ))
            .worded(
                "launch_closed_at_once",
                &[("title", title), ("seconds", &seconds)],
            )
        }
    }
}

/// Open a lease and start watching. `on_exit` fires **at most once**: game
/// was seen running, then confirmed gone. Never for never-started, a shim,
/// or a host-requested end. The launch's clock is [`LeaseRequest::started_at`].
pub fn open(req: LeaseRequest, on_exit: OnExit) -> GameLease {
    let LeaseRequest {
        game,
        client,
        fingerprint,
        preset,
        plane,
        profile,
        spec,
        nested,
        scope_pid,
        #[cfg(target_os = "linux")]
        gamescope,
        launcher,
        child,
        spawned,
        started_at,
        launch_stamp,
        procs,
        #[cfg(target_os = "linux")]
        workspace,
        window,
        outcome,
        bindings,
    } = req;

    // Pin pid to start time before recycle. Unresolvable is dropped: a bare
    // number never proceeds (procscan rule 2).
    let spawned = spawned.and_then(crate::procscan::resolve);

    // A reconnect adopts the launch and spawns nothing: what the record holds is all
    // this lease has of it. A fresh launch's slot is new, so this is `false` there.
    let adopted = procs.as_ref().is_some_and(|slot| {
        !crate::procscan::alive(&slot.lock().unwrap_or_else(|e| e.into_inner())).is_empty()
    });

    // Launcher is Untracked before `child` is considered: a just-started
    // launcher leaves a live child that must not become a `Child` lease.
    let kind = if launcher {
        LeaseKind::Untracked
    } else if nested {
        LeaseKind::Nested
    } else if child.is_some() || spawned.is_some() {
        // Spawned pid is a Child for lifetime rules, shim reclass included.
        LeaseKind::Child
    } else if !spec.is_empty() {
        LeaseKind::Matched
    } else if crate::runstate::speaks_for(game.id.as_deref()) {
        // Provider reports liveness: tracked. Kind is asked once; flipping
        // mid-flight would couple both lifetime behaviours to plugin uptime.
        LeaseKind::Reported
    } else if adopted {
        LeaseKind::Adopted
    } else {
        LeaseKind::Untracked
    };

    let owned = child.as_ref().map(|(c, leader)| OwnedChild {
        pid: c.id(),
        group_leader: *leader,
    });
    let child = child.map(|(c, _)| c);
    let shared = Arc::new(LeaseShared {
        game,
        client,
        fingerprint,
        preset,
        plane,
        profile,
        kind: kind.clone(),
        state: AtomicU8::new(GameState::Launching as u8),
        cancel: Arc::new(AtomicBool::new(false)),
        spec,
        scope_pid,
        #[cfg(target_os = "linux")]
        gamescope: gamescope.and_then(crate::procscan::resolve),
        launch_stamp,
        child: Mutex::new(owned),
        spawned,
        procs: procs.clone(),
        terminating: AtomicBool::new(false),
        was_running: AtomicBool::new(false),
        last_seen_ms: AtomicU64::new(0),
        outcome,
        awaiting_window: AtomicBool::new(false),
        bindings,
    });

    if launcher {
        tracing::info!(
            title = %shared.game.title,
            app = shared.game.id.as_deref().unwrap_or("-"),
            "this entry opens a launcher, not a game — the session stays up until the client \
             leaves, and closing the launcher does not end it"
        );
    } else if matches!(kind, LeaseKind::Untracked) {
        tracing::info!(
            title = %shared.game.title,
            app = shared.game.id.as_deref().unwrap_or("-"),
            "this title exposes nothing the host can use to recognize its process — \
             game-exit detection and end-game-on-disconnect stay off for it"
        );
    } else {
        tracing::info!(
            title = %shared.game.title,
            app = shared.game.id.as_deref().unwrap_or("-"),
            kind = kind.as_str(),
            "watching the launched game"
        );
    }

    // Set before the watcher runs, so a window it finds on its first tick stays found.
    shared
        .awaiting_window
        .store(window.is_some() && !launcher, Ordering::Relaxed);
    let watcher = match window {
        #[cfg(any(target_os = "linux", windows))]
        Some(WindowSource::Launcher(windows)) if launcher => {
            reap_later(child, &shared);
            launcher::wait(shared.clone(), windows, started_at)
        }
        window => spawn_watcher(shared.clone(), child, procs, on_exit, window, started_at),
    };
    if watcher.is_none() {
        shared.awaiting_window.store(false, Ordering::Relaxed);
        // No watcher: Nested still reports Running (gamescope node-death
        // watches it). Everything else, including spawn failure and no
        // matcher, is Untracked — keyed on Nested so those land honest too.
        shared.set_state(if matches!(shared.kind, LeaseKind::Nested) {
            GameState::Running
        } else {
            GameState::Untracked
        });
    }
    GameLease {
        shared,
        watcher,
        #[cfg(target_os = "linux")]
        workspace,
    }
}

/// Watch thread, counting the launch from `started_at` ([`LeaseRequest::started_at`]). No
/// thread for Untracked, Nested-with-empty-spec, or a platform with no matcher.
fn spawn_watcher(
    shared: Arc<LeaseShared>,
    child: Option<std::process::Child>,
    procs: Option<crate::launchreg::LiveProcs>,
    on_exit: OnExit,
    window: Option<WindowSource>,
    started_at: Option<Instant>,
) -> Option<std::thread::JoinHandle<()>> {
    // Untracked: nothing to observe. Nested with a spec: watch the game;
    // node-death misses a Steam launch that nests the resident client.
    // Nested with empty spec: node-death is the backstop. Unwatched, a spawned
    // child is still ours to reap, or each launch leaves a zombie.
    if matches!(shared.kind, LeaseKind::Untracked)
        || (matches!(shared.kind, LeaseKind::Nested) && shared.spec.is_empty())
    {
        reap_later(child, &shared);
        return None;
    }
    // No matcher on this platform: status lease, no poll.
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (child, procs, on_exit, window, started_at);
        None
    }
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    {
        std::thread::Builder::new()
            .name("pf1-gamelease".into())
            .spawn(move || watch(shared, child, procs, on_exit, window, started_at))
            .ok()
    }
}

/// Looks for the game's own window each poll, until it finds one.
///
/// Shares phase 2's tick rather than a thread of its own. A compositor with a change token keeps
/// an idle desk from being re-read every second; every other source is read each time.
#[cfg(any(target_os = "linux", windows))]
struct WindowWatch {
    source: WindowSource,
    /// Last toplevels token seen. `None` re-reads.
    #[cfg_attr(windows, allow(dead_code, reason = "only Linux toplevels carry it"))]
    token: Option<u64>,
    /// Roots of the last read. New roots re-read an unchanged desk: a late report can name the
    /// owner of a window that is already up.
    #[cfg_attr(windows, allow(dead_code, reason = "only Linux toplevels carry it"))]
    roots: Vec<u32>,
}

#[cfg(any(target_os = "linux", windows))]
impl WindowWatch {
    fn new(source: WindowSource) -> Self {
        WindowWatch {
            source,
            token: None,
            roots: Vec::new(),
        }
    }

    /// One tick. `true` once the stage is spent: the window was found (placed once), or this
    /// source cannot list windows.
    fn poll(&mut self, shared: &Arc<LeaseShared>, live: &[crate::procscan::ProcRef]) -> bool {
        let roots = window_roots(
            &shared.spec,
            live,
            shared.owned_child().map(|c| c.pid),
            shared.spawned.map(|s| s.pid),
            reported_proc(shared).map(|p| p.pid),
        );
        let found: Option<(String, String)> = match &self.source {
            #[cfg(target_os = "linux")]
            WindowSource::Toplevels { compositor, stage } => {
                let now = crate::vdisplay::toplevels_token(*compositor);
                // A token that has not moved means no window opened, closed or was
                // retitled since the last read, so the answer cannot have changed.
                if now.is_some() && now == self.token && roots == self.roots {
                    return false;
                }
                self.token = now;
                self.roots.clone_from(&roots);
                let pids = crate::procscan::with_descendants(&roots);
                let Some(all) = crate::vdisplay::list_all_toplevels(*compositor, &[]) else {
                    // KWin without the grant, GNOME before the extension loads: waiting would hold
                    // the cover up to the client's cap on a game that is already playing.
                    shared.awaiting_window.store(false, Ordering::Relaxed);
                    shared.note_up();
                    tracing::debug!(
                        title = %shared.game.title,
                        compositor = compositor.id(),
                        "this compositor lists no windows yet — the launch hold ends at running"
                    );
                    return true;
                };
                let Some(win) = all.iter().find(|w| is_game_window(w, &pids, &shared.spec)) else {
                    return false;
                };
                on_screen(shared, &win.title, &win.app_id);
                if let Some(stage) = stage {
                    apply_on_window(stage, win);
                }
                return true;
            }
            #[cfg(target_os = "linux")]
            WindowSource::Gamescope { seat, appid } => {
                // Steam's own launch screen is its client's appid, so the game's shows only
                // once it is up.
                crate::vdisplay::gamescope_presenting(*appid, seat.as_deref())
                    .then(|| (shared.game.title.clone(), format!("steam_app_{appid}")))
            }
            #[cfg(windows)]
            WindowSource::Desktop { raise } => {
                let pids = crate::procscan::with_descendants(&roots);
                let front =
                    crate::game_term::visible_windows(&pids).and_then(|all| all.into_iter().next());
                front.map(|(hwnd, title)| {
                    if *raise && !crate::game_term::raise(hwnd) {
                        tracing::warn!(
                            window = %title,
                            "game window not raised — it stays behind the window in front"
                        );
                    }
                    (title, String::new())
                })
            }
            // Only a launcher's lease has it, and that one runs no window stage.
            WindowSource::Launcher(_) => return true,
        };
        let Some((title, class)) = found else {
            return false;
        };
        on_screen(shared, &title, &class);
        true
    }
}

/// Processes whose subtree may own the game's window.
///
/// The ones the lease matched and the one its provider reported, always: the entry's rule and
/// the provider each say those are the game. A `playnite://` hand-off has only the report. What
/// the host spawned counts only when the entry names nothing to match — a launcher command
/// (`steam steam://rungameid/…`) starts the launcher when it is not already up, and every
/// window the launcher draws would otherwise end the hold before the game drew anything.
#[cfg(any(target_os = "linux", windows))]
fn window_roots(
    spec: &crate::library::DetectSpec,
    live: &[crate::procscan::ProcRef],
    owned: Option<u32>,
    spawned: Option<u32>,
    reported: Option<u32>,
) -> Vec<u32> {
    let mut roots: Vec<u32> = live.iter().map(|r| r.pid).collect();
    roots.extend(reported.filter(|pid| !roots.contains(pid)));
    if spec.is_empty() {
        roots.extend(owned);
        roots.extend(spawned);
    }
    roots
}

/// The game's window is up: say so on `/status`, the event bus and the log.
#[cfg(any(target_os = "linux", windows))]
fn on_screen(shared: &LeaseShared, title: &str, class: &str) {
    shared.set_state(GameState::Window);
    shared.awaiting_window.store(false, Ordering::Relaxed);
    crate::events::emit(crate::events::EventKind::GameWindow {
        game: game_event_ref(shared),
        title: title.to_string(),
        app_id: class.to_string(),
    });
    tracing::info!(
        title = %shared.game.title,
        window = %title,
        app_id = %class,
        "the launched game is on screen"
    );
}

/// Is this toplevel the game's, rather than the launcher that opened it?
///
/// Pid first — that is the distinction the lease already makes, and Steam or
/// Faugus opening before the game is not in `pids`. Class is the fallback for
/// a game whose window belongs to a pid the scan never adopted.
#[cfg(target_os = "linux")]
fn is_game_window(
    win: &crate::vdisplay::Toplevel,
    pids: &[u32],
    spec: &crate::library::DetectSpec,
) -> bool {
    if win.pid.is_some_and(|p| pids.contains(&p)) {
        return true;
    }
    // Steam names an Xwayland game's class for its appid; a Wayland-native one
    // usually sets the same app_id.
    if let Some(app) = spec.steam_appid {
        if win.app_id.eq_ignore_ascii_case(&format!("steam_app_{app}")) {
            return true;
        }
    }
    // The operator-typed name, matched the way `procscan` matches it: the image
    // name, case-insensitively, with a Windows-style suffix tolerated.
    spec.process_name.as_deref().is_some_and(|want| {
        let want = want.strip_suffix(".exe").unwrap_or(want);
        !want.is_empty() && win.app_id.eq_ignore_ascii_case(want)
    })
}

/// Place the game's first window per the entry's `on_window`, on a compositor
/// the host can place windows on.
///
/// Best-effort and once: every step is a log line on refusal, and none of them
/// is worth failing a launch that is already on screen.
#[cfg(target_os = "linux")]
fn apply_on_window(stage: &WindowStage, win: &crate::vdisplay::Toplevel) {
    let head = &stage.head;
    let on = &stage.on_window;
    if !crate::vdisplay::places_windows(head.compositor) {
        return;
    }
    if on.wants_stream_output() && win.output != head.output {
        match crate::vdisplay::move_toplevel_to_output(head.compositor, &win.id, &head.output) {
            Ok(()) => tracing::info!(
                from = %win.output, to = %head.output,
                "carried the game's window onto the streamed head"
            ),
            Err(e) => tracing::warn!(
                from = %win.output, to = %head.output, error = %format!("{e:#}"),
                "game window not moved onto the streamed head — the player sees the desktop it \
                 opened on instead"
            ),
        }
    }
    for (want, verb) in [
        (on.wants_focus(), crate::vdisplay::WindowVerb::Focus),
        (
            on.wants_fullscreen(),
            crate::vdisplay::WindowVerb::Fullscreen,
        ),
    ] {
        if !want {
            continue;
        }
        if let Err(e) = crate::vdisplay::window_action(head.compositor, &head.output, verb, &win.id)
        {
            tracing::warn!(
                verb = verb.as_str(), error = %format!("{e:#}"),
                "on_window step not applied to the game's window"
            );
        }
    }
}

/// The launch exited on the spot: say so, and un-launch the registry record so
/// the next attempt starts the title instead of adopting a corpse.
///
/// Not [`finish`]: nothing ran, so there is no play time to credit and no game
/// exit to end the session on.
fn report_early_exit(shared: &LeaseShared, code: Option<i32>, ran: Duration) {
    let outcome = early_exit_message(&shared.game.title, code, ran.as_secs_f32());
    tracing::warn!(
        title = %shared.game.title,
        status = ?code,
        ran_s = ran.as_secs_f32(),
        "the launch command exited on the spot and nothing of this title is on the box — \
         reporting the launch as failed and un-launching its record"
    );
    shared.set_state(GameState::Exited);
    if let Some(p) = &shared.procs {
        crate::launchreg::unlaunched(p);
    }
    if let Some(tx) = &shared.outcome {
        let _ = tx.send(outcome);
    }
}

/// What the watcher does when the launch command leaves before the game was seen.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
#[derive(Debug, PartialEq, Eq)]
enum Handoff {
    /// Signals exist: the scan decides; this may have been a wrapper.
    Recognize,
    /// A launcher handed off and nothing identifies the game: stop tracking it.
    Untrack,
    /// It died on the spot ([`died_on_the_spot`]).
    Failed,
    /// It outlived the shim window and nothing else identifies it: that was the game.
    Exited,
}

/// `success` is the exit status, `true` for a spawned pid that vanished (no status);
/// `fallback` is the kind the lease falls back to without its launch command.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn handoff(quick: bool, success: bool, fallback: &LeaseKind) -> Handoff {
    if died_on_the_spot(quick, success, fallback) {
        Handoff::Failed
    } else if !matches!(fallback, LeaseKind::Untracked) {
        Handoff::Recognize
    } else if quick {
        Handoff::Untrack
    } else {
        Handoff::Exited
    }
}

/// One launch's watch: phase 1 waits for the game to appear, phase 2 for its window
/// and then for it to stay gone.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
struct Watcher {
    shared: Arc<LeaseShared>,
    child: Option<std::process::Child>,
    /// Spawned pid (no Child handle). Cleared when gone, so `is_some()` is "ours is
    /// up" — the same one-way transition as a reaped `child`.
    spawned: Option<crate::procscan::ProcRef>,
    kind: LeaseKind,
    /// When the launch's process started: [`SHIM_WINDOW`] and [`START_GRACE`] count from it.
    spawned_at: Instant,
    /// Play time credits a recorded launch's title. Unrecorded — no client key, no
    /// library id, a test lease — keeps none ([`crate::launchreg::Claim`]).
    credit: Option<String>,
    procs: Option<crate::launchreg::LiveProcs>,
    /// This watcher's turn on the record ([`crate::launchreg::take_watch`]).
    turn: Option<u64>,
    on_exit: OnExit,
    scanner: crate::procscan::Scanner,
}

/// Wait for the game to appear, then for its window, then for it to stay gone. An adopted
/// launch has appeared already ([`Watcher::resume`]). The launch's clock is `started_at`, or
/// this watcher's own start when the request started nothing.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn watch(
    shared: Arc<LeaseShared>,
    child: Option<std::process::Child>,
    procs: Option<crate::launchreg::LiveProcs>,
    on_exit: OnExit,
    window: Option<WindowSource>,
    started_at: Option<Instant>,
) {
    let mut w = Watcher {
        credit: procs.as_ref().and(shared.game.id.clone()),
        spawned: shared.spawned,
        kind: shared.kind.clone(),
        spawned_at: started_at.unwrap_or_else(Instant::now),
        scanner: crate::procscan::Scanner::system(),
        turn: procs.as_ref().and_then(crate::launchreg::take_watch),
        shared,
        child,
        procs,
        on_exit,
    };
    let known = match w.kind {
        LeaseKind::Adopted => Some(w.resume()),
        _ => w.wait_for_start(),
    };
    if let Some(known) = known {
        w.watch_exit(known, window);
    }
}

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
impl Watcher {
    fn cancelled(&self) -> bool {
        self.shared.cancel.load(Ordering::Relaxed)
    }

    /// With the session gone, this exit is still this watcher's to report
    /// ([`crate::launchreg::keeps_watch`]). A game the host was asked to end is watched to its
    /// end: the ladder reports only an exit that follows the session's.
    fn keeps_watch(&self) -> bool {
        let (Some(procs), Some(turn)) = (self.procs.as_ref(), self.turn) else {
            return true;
        };
        self.shared.is_terminating() || crate::launchreg::keeps_watch(procs, turn)
    }

    fn newest_claim(&self) -> u64 {
        crate::launchreg::newest_claim(self.shared.game.id.as_deref())
    }

    /// What the record remembers of this launch: the scan's hits, its own process
    /// ([`Self::own`]) and the pid its provider names. Concrete pids only, never the spec
    /// (rule 1: a later re-scan would adopt a copy the player started). An empty set is
    /// not written: the last one is how the record answers `Gone` instead of "no opinion".
    fn publish(&self, live: &[crate::procscan::ProcRef]) {
        let Some(slot) = self.procs.as_ref() else {
            return;
        };
        let mut set = live.to_vec();
        for p in self.own().into_iter().chain(reported_proc(&self.shared)) {
            if !set.iter().any(|q| q.pid == p.pid) {
                set.push(p);
            }
        }
        if !set.is_empty() {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = set;
        }
    }

    /// The process this launch started, once it outlived [`SHIM_WINDOW`]. Before that it
    /// may be a launcher handing off, and its exit would tell the record the game is gone.
    fn own(&self) -> Option<crate::procscan::ProcRef> {
        if self.spawned_at.elapsed() < SHIM_WINDOW {
            return None;
        }
        let child = || self.child.as_ref().map(std::process::Child::id);
        self.spawned
            .or_else(|| child().and_then(crate::procscan::resolve))
    }

    /// The game is up: record what it was seen as, then say so on `/status`, the event
    /// bus and the log.
    fn started(&self, live: &[crate::procscan::ProcRef]) {
        self.publish(live);
        self.shared.was_running.store(true, Ordering::Relaxed);
        self.mark_seen();
        self.shared.set_state(GameState::Running);
        crate::events::emit(crate::events::EventKind::GameRunning {
            game: game_event_ref(&self.shared),
        });
        tracing::info!(
            title = %self.shared.game.title,
            kind = self.kind.as_str(),
            procs = live.len(),
            // Names, not just a count ([`crate::procscan::names`]).
            names = ?crate::procscan::names(live),
            "the launched game is running"
        );
    }

    /// [`LeaseKind::Adopted`] has no phase 1: the session that started this launch saw it
    /// run. Phase 2 watches what the record holds, and an empty set there is the exit.
    fn resume(&self) -> Vec<crate::procscan::ProcRef> {
        let known = self.shared.recorded();
        self.started(&known);
        known
    }

    /// Re-verified each time: `alive` checks (pid, start), so a recycled pid is gone.
    fn spawned_up(&self) -> bool {
        self.spawned
            .is_some_and(|p| !self.scanner.alive(&[p]).is_empty())
    }

    /// Provider opinion ([`crate::runstate`]); `None` with no plugin. Re-read each
    /// poll — the value is that it changes while the lease is alive.
    fn reported(&self) -> Option<crate::runstate::Liveness> {
        self.shared
            .game
            .id
            .as_deref()
            .and_then(crate::runstate::opinion)
    }

    /// After a shim: spec, else provider report, else Untracked. The same ladder as
    /// [`open`], minus the child that just left.
    fn fallback_kind(&self) -> LeaseKind {
        if !self.shared.spec.is_empty() {
            LeaseKind::Matched
        } else if crate::runstate::speaks_for(self.shared.game.id.as_deref()) {
            LeaseKind::Reported
        } else {
            LeaseKind::Untracked
        }
    }

    fn mark_seen(&self) {
        self.shared
            .last_seen_ms
            .store(crate::clock::unix_ms(), Ordering::Relaxed);
    }

    /// The launch command left in phase 1 ([`handoff`]). `false` ends the watch.
    fn launcher_left(&mut self, success: bool, code: Option<i32>) -> bool {
        let quick = self.spawned_at.elapsed() < SHIM_WINDOW;
        self.kind = self.fallback_kind();
        // An emulator's command is the game itself, not a wrapper around it: once that has
        // failed, its detect signals have nothing left to find.
        let id = self.shared.game.id.as_deref();
        if quick && !success && id.is_some_and(crate::emulators::runs) {
            self.kind = LeaseKind::Untracked;
        }
        let title = &self.shared.game.title;
        match handoff(quick, success, &self.kind) {
            Handoff::Recognize => {
                if quick && success {
                    tracing::debug!(
                        title = %title,
                        kind = self.kind.as_str(),
                        "the launch command handed off and exited — recognizing the game \
                         another way"
                    );
                }
                true
            }
            Handoff::Untrack => {
                tracing::info!(
                    title = %title,
                    "the launch command exited immediately (a launcher handing off) and this \
                     title has no detect signals — stopping game tracking for it"
                );
                // Same Untracked `open` uses when it starts no watcher.
                self.shared.set_state(GameState::Untracked);
                false
            }
            Handoff::Failed => {
                report_early_exit(&self.shared, code, self.spawned_at.elapsed());
                false
            }
            Handoff::Exited => {
                self.shared.was_running.store(true, Ordering::Relaxed);
                let run = self
                    .credit
                    .clone()
                    .map(|id| RunClock::since(id, self.shared.profile_id(), self.spawned_at));
                finish(
                    &self.shared,
                    &self.on_exit,
                    "the launched process exited",
                    run,
                );
                false
            }
        }
    }

    /// Phase 1: wait for the game to appear. `None` ends the watch; `Some` is the
    /// processes it was first seen as.
    fn wait_for_start(&mut self) -> Option<Vec<crate::procscan::ProcRef>> {
        let start_deadline = self.spawned_at + START_GRACE;
        // The game as an earlier session saw it up. Empty on a first launch, whose record can
        // already name a launcher.
        let recorded = if self.shared.was_up() {
            self.shared.recorded()
        } else {
            Vec::new()
        };
        // Continuous scan sighting; scan-side twin of [`SHIM_WINDOW`].
        let mut seen_since: Option<Instant> = None;
        loop {
            if self.cancelled() {
                reap_later(self.child.take(), &self.shared);
                return self.record_late_start();
            }
            let child_kind = matches!(self.kind, LeaseKind::Child);
            // Spawned pid gone (no handle, no exit status). "Quick" alone means
            // hand-off: every launch on this path goes through a launcher/shell.
            if child_kind && self.child.is_none() && self.spawned.is_some() && !self.spawned_up() {
                self.spawned = None;
                if !self.launcher_left(true, None) {
                    return None;
                }
            }
            if child_kind {
                match self.child.as_mut().map(|c| c.try_wait()) {
                    Some(Ok(Some(status))) => {
                        self.child = None; // reaped
                        self.shared.forget_child();
                        if !self.launcher_left(status.success(), status.code()) {
                            return None;
                        }
                    }
                    Some(Err(e)) => {
                        tracing::debug!(error = %e, "launched child not pollable — falling back to scanning");
                        self.child = None;
                        self.kind = self.fallback_kind();
                        if matches!(self.kind, LeaseKind::Untracked) {
                            self.shared.set_state(GameState::Untracked);
                            return None;
                        }
                    }
                    _ => {}
                }
            }

            // Child-alive counts as running, but only after [`SHIM_WINDOW`]: a hand-off
            // looks like the game for a few seconds. With an empty `spec` that is the
            // hand-off shape, and the first poll would latch, then take its exit for the game.
            let child_alive = matches!(self.kind, LeaseKind::Child)
                && (self.child.is_some() || self.spawned.is_some())
                && self.spawned_at.elapsed() >= SHIM_WINDOW;
            let live = self.shared.find_procs(&self.scanner);
            // Same window for a scan hit: a pre-launch tree (Steam shader reaper) carries
            // the game's signals, and one poll would latch into phase 2. A window, not a
            // proof; sharp exclusions belong in [`crate::procscan`].
            let scan_settled = if live.is_empty() {
                seen_since = None;
                false
            } else {
                live.iter().any(|p| recorded.contains(p))
                    || seen_since.get_or_insert_with(Instant::now).elapsed() >= SHIM_WINDOW
            };
            // A provider report is the launcher's statement, not an inferred process: not
            // gated by the shim window. The only way Reported leaves this phase.
            let said_running = self.reported().is_some_and(|l| l.running);
            if scan_settled || child_alive || said_running {
                self.started(&live);
                return Some(live);
            }
            if Instant::now() >= start_deadline {
                tracing::info!(
                    title = %self.shared.game.title,
                    grace_s = START_GRACE.as_secs(),
                    "the launched game never appeared — leaving the session alone"
                );
                return None;
            }
            std::thread::sleep(POLL);
        }
    }

    /// The session left before its game appeared, and the launch may still bring it up. Record
    /// what it starts, so the game is listed as left running. The search runs its window out: the
    /// first process can be a starter that hands over, and a record naming only that one reads as
    /// gone, so a reconnect would start a second copy. It ends early once a game that comes up is
    /// not this launch's, or once the host ends the game. A nested game's end needs the processes
    /// recorded here, so its search goes on. The first find sends `game.running`, once. Returns
    /// what it was last seen as, for the exit watch.
    fn record_late_start(&self) -> Option<Vec<crate::procscan::ProcRef>> {
        let procs = (self.procs.as_ref()).filter(|_| !self.shared.spec.is_empty())?;
        let mut known = None;
        let left = Instant::now();
        let mut seen_since: Option<Instant> = None;
        let mut settled = false;
        let ending =
            || self.shared.is_terminating() && !matches!(self.shared.kind, LeaseKind::Nested);
        while left.elapsed() < crate::launchreg::IN_FLIGHT_WINDOW
            && !ending()
            && crate::launchreg::can_start(procs)
        {
            let live = self.shared.find_procs(&self.scanner);
            if live.is_empty() {
                seen_since = None;
            } else {
                let found = settled;
                settled |= seen_since.get_or_insert_with(Instant::now).elapsed() >= SHIM_WINDOW;
                if settled {
                    self.publish(&live);
                }
                if settled && !found {
                    crate::events::emit(crate::events::EventKind::GameRunning {
                        game: game_event_ref(&self.shared),
                    });
                }
                if settled {
                    known = Some(live);
                }
            }
            std::thread::sleep(POLL);
        }
        known
    }

    /// Reap what this launch started. `true` when it left this poll and no signal names
    /// anything else as the game: past start, that process going away is the game.
    fn own_left(&mut self) -> bool {
        if !matches!(self.kind, LeaseKind::Child) {
            return false;
        }
        let unnamed = self.shared.spec.is_empty();
        // `Err` is ECHILD: the End-game ladder reaped it first. Gone all the same.
        if let Some(Ok(Some(_)) | Err(_)) = self.child.as_mut().map(|c| c.try_wait()) {
            self.child = None;
            self.shared.forget_child();
            if unnamed {
                return true;
            }
        }
        if self.spawned.is_some() && !self.spawned_up() {
            self.spawned = None;
            return unnamed;
        }
        false
    }

    /// Phase 2: each poll gathers a [`Sighting`] and carries out [`Presence::step`]'s verdict.
    /// The window watch shares this poll: a game that never shows one must still be
    /// exit-watched. `known` holds the last-seen pids: `alive` is one query each, and a full
    /// `find` runs only when they all vanish, which is also how a re-exec into a new pid is
    /// noticed.
    ///
    /// A game can outlive its session. The watch then goes on for `game.exited` alone, without
    /// the session's hook, window stage or play clock. It says nothing once the title has been
    /// launched again since the game was last seen: listeners key on the title, and would take
    /// that exit for the new launch's.
    fn watch_exit(
        mut self,
        mut known: Vec<crate::procscan::ProcRef>,
        window: Option<WindowSource>,
    ) {
        #[cfg(not(target_os = "macos"))]
        let mut stage = window.map(WindowWatch::new);
        // No window source on macOS: the lease ends its launch hold at `running`.
        #[cfg(target_os = "macos")]
        let _ = window;
        let mut run = self
            .credit
            .take()
            .filter(|_| !self.cancelled())
            .map(|id| RunClock::since(id, self.shared.profile_id(), Instant::now()));
        let mut presence = Presence::Up;
        let shared = self.shared.clone();
        // Once the session has left: the title's newest claim when the game was last seen.
        let mut left: Option<u64> = None;
        loop {
            if left.is_none() && self.cancelled() {
                left = Some(self.newest_claim());
                if let Some(mut run) = run.take() {
                    run.flush();
                }
                #[cfg(not(target_os = "macos"))]
                {
                    stage = None;
                }
                // The hook holds the session's connection.
                self.on_exit = Box::new(|| {});
            }
            if left.is_some() && !self.keeps_watch() {
                reap_later(self.child.take(), &self.shared);
                return;
            }
            let mut live = Vec::new();
            let seen = if self.own_left() {
                Sighting::OwnLeft
            } else {
                let child_alive = matches!(self.kind, LeaseKind::Child)
                    && (self.child.is_some() || self.spawned.is_some());
                live = match self.scanner.alive(&known) {
                    still if still.is_empty() => shared.find_procs(&self.scanner),
                    still => still,
                };
                #[cfg(not(target_os = "macos"))]
                if let Some(w) = stage.as_mut() {
                    if w.poll(&shared, &live) {
                        stage = None;
                    }
                }
                if !live.is_empty() || child_alive {
                    Sighting::Alive
                } else {
                    // A live report may hold a scan-invisible game; it dies at
                    // [`crate::runstate::REPORT_TTL`], then the scan path resumes.
                    Sighting::Unseen {
                        said_running: self.reported().map(|said| said.running),
                    }
                }
            };
            // Outside-scan veto only; never a reason to call it running.
            let flag = || crate::procscan::running_hint(&shared.spec) == Some(true);
            match presence.step(seen, Instant::now(), flag) {
                Verdict::Running => {
                    self.publish(&live);
                    known = live;
                    self.mark_seen();
                    left = left.map(|_| self.newest_claim());
                }
                Verdict::Held => {
                    // A provider may name the pid after its first report.
                    self.publish(&[]);
                    self.mark_seen();
                    left = left.map(|_| self.newest_claim());
                }
                Verdict::Waiting => {}
                Verdict::Vetoed => tracing::info!(
                    title = %shared.game.title,
                    veto_limit_s = VETO_LIMIT.as_secs(),
                    "no game processes found, but its launcher still reports it \
                     running — holding off on ending the session"
                ),
                Verdict::Exited { why, stale_for } => {
                    if let Some(gone_for) = stale_for {
                        tracing::warn!(
                            title = %shared.game.title,
                            gone_for_s = gone_for.as_secs(),
                            "its launcher still reports the game running, but nothing of \
                             it has been on the box for {}s — treating that as a stale \
                             flag and ending the session",
                            VETO_LIMIT.as_secs()
                        );
                    }
                    if let Some(seen) = left {
                        if self.newest_claim() > seen {
                            return;
                        }
                        // The game went down with its screen, which the host closed.
                        if (self.procs.as_ref()).is_some_and(crate::launchreg::lost_compositor) {
                            shared.end_with_session();
                        }
                    }
                    return finish(&shared, &self.on_exit, why, run);
                }
            }
            if let Some(run) = run.as_mut() {
                run.tick();
            }
            std::thread::sleep(POLL);
        }
    }
}

/// Play-time clock for one run, credited to a library id and the launching profile.
/// Flushes deltas, so a reconnect's second watcher adds to the same run instead of
/// restarting it.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
struct RunClock {
    id: String,
    profile: Option<String>,
    started: Instant,
    /// How much of `started.elapsed()` is already on disk.
    flushed: Duration,
    last_flush: Instant,
}

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
impl RunClock {
    fn since(id: String, profile: Option<String>, started: Instant) -> Self {
        Self {
            id,
            profile,
            started,
            flushed: Duration::ZERO,
            last_flush: Instant::now(),
        }
    }

    /// Once per [`STATS_FLUSH`]; call every poll.
    fn tick(&mut self) {
        if self.last_flush.elapsed() >= STATS_FLUSH {
            self.flush();
        }
    }

    fn flush(&mut self) {
        let total = self.started.elapsed();
        crate::library::record_run_time(
            &self.id,
            self.profile.as_deref(),
            total.saturating_sub(self.flushed),
        );
        self.flushed = total;
        self.last_flush = Instant::now();
    }
}

/// Record the exit: flush the run's play time, then the state. Skip `on_exit`
/// when the host itself ended the game.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn finish(shared: &Arc<LeaseShared>, on_exit: &OnExit, why: &str, run: Option<RunClock>) {
    if let Some(mut run) = run {
        run.flush();
    }
    report_exit(shared);
    let terminated = shared.is_terminating();
    if terminated {
        // Host-requested: the caller is already tearing down (or is not).
        tracing::info!(title = %shared.game.title, "the game the host asked to end is gone");
        return;
    }
    tracing::info!(title = %shared.game.title, reason = why, "the launched game exited");
    on_exit();
}

/// Mark the game exited and emit `game.exited`, once per lease: the watcher and the session's
/// own exit signals (gamescope's atoms, a nested capture going away) can both see one exit.
/// The emulator bindings this launch's `prepare` wrote go back too, unless a later launch has
/// replaced them. A seat's saves are exported first, so the owner's plugins read the new ones.
pub fn report_exit(shared: &LeaseShared) {
    if shared
        .state
        .swap(GameState::Exited as u8, Ordering::Relaxed)
        == GameState::Exited as u8
    {
        return;
    }
    let held = shared.bindings;
    std::thread::spawn(move || crate::emulators::revert_players(held));
    crate::emulators::exchange::after_exit(shared.game.id.as_deref());
    crate::events::emit(crate::events::EventKind::GameExited {
        game: game_event_ref(shared),
        reason: if shared.is_terminating() {
            crate::events::GameEndReason::Terminated
        } else {
            crate::events::GameEndReason::Exited
        },
    });
}

pub fn game_event_ref(shared: &LeaseShared) -> crate::events::GameRefPayload {
    crate::events::GameRefPayload {
        app: shared.game.id.clone(),
        title: shared.game.title.clone(),
        store: shared.game.store.clone(),
        client: shared.client.clone(),
        fingerprint: shared.fingerprint.clone(),
        plane: shared.plane,
        preset: shared.preset.clone(),
        profile: shared.profile.clone(),
    }
}

/// Provider pid, resolved and start-pinned at use, or `None`.
///
/// [`LeaseKind::Reported`] has nothing for the matcher; without this, End
/// has no target. Rule 1 applies: this pid arrives from a plugin, so a
/// start before [`LeaseShared::launch_stamp`] is never a target, and on
/// Windows neither is a process outside this host's session.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn reported_proc(shared: &LeaseShared) -> Option<crate::procscan::ProcRef> {
    let pid = shared
        .game
        .id
        .as_deref()
        .and_then(crate::runstate::opinion)
        .filter(|l| l.running)?
        .pid?;
    let proc = crate::procscan::resolve(pid)?;
    if let Some(min) = shared.launch_stamp {
        let started = start_secs(proc);
        if started + crate::procscan::START_SLACK_SECS < min {
            return None; // predates this launch (rule 1)
        }
    }
    // The report comes from a plugin (LocalService, or a seat's account); the kill runs as SYSTEM.
    #[cfg(windows)]
    if !crate::game_term::in_our_session(pid) {
        return None;
    }
    Some(proc)
}

/// `ProcRef::start` in seconds on the [`LeaseShared::launch_stamp`] scale.
/// Duplicated because the matcher never sees a reported pid; the
/// predates-launch test pins the conversion.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn start_secs(p: crate::procscan::ProcRef) -> f64 {
    #[cfg(target_os = "linux")]
    let per_sec = {
        // SAFETY: `sysconf` reads a static limit by name; no memory of ours.
        // A non-positive answer is the documented failure and is handled.
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        // Same fallback as the matcher: non-positive would poison the compare.
        if ticks > 0 {
            ticks as f64
        } else {
            100.0
        }
    };
    // 10_000_000 FILETIME ticks per second (100 ns).
    #[cfg(windows)]
    let per_sec = 10_000_000.0;
    // A macOS start is in microseconds.
    #[cfg(target_os = "macos")]
    let per_sec = 1_000_000.0;
    p.start as f64 / per_sec
}

/// The session left but the game runs on: wait for the child on a thread of
/// its own so it never lingers as a zombie under the host. One thread per
/// unwatched game, gone with it. The reap frees the pid, so the lease forgets it
/// right after ([`LeaseShared::forget_child`]) and the end-game ladder never signals it.
fn reap_later(child: Option<std::process::Child>, shared: &Arc<LeaseShared>) {
    let Some(mut c) = child else {
        return;
    };
    let shared = Arc::downgrade(shared);
    let _ = std::thread::Builder::new()
        .name("pf1-childwait".into())
        .spawn(move || {
            let _ = c.wait();
            if let Some(shared) = shared.upgrade() {
                shared.forget_child();
            }
        });
}

/// Reconnect window. Come back before the deadline: drop termination.
/// Miss it: the game ends.
///
/// The [`GameLease`] is already dropped (`on_exit` dead).
/// The new session re-adopts the *game* via [`crate::launchreg`], which
/// carries the original launch stamp.
pub struct Pending {
    pub shared: Arc<LeaseShared>,
    pub deadline: Instant,
    /// Client that may re-adopt (identity match on reconnect).
    pub fingerprint: Option<String>,
}

fn registry() -> &'static Mutex<Vec<Pending>> {
    static REG: OnceLock<Mutex<Vec<Pending>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Vec::new()))
}

/// Signalled after [`arm_grace`] adds to [`registry`]: the reaper waits on it.
static ARMED: std::sync::Condvar = std::sync::Condvar::new();

/// Game ends in `grace` unless the same client reconnects first.
pub fn arm_grace(shared: Arc<LeaseShared>, fingerprint: Option<String>, grace: Duration) {
    if !shared.is_trackable() {
        return;
    }
    tracing::info!(
        title = %shared.game.title,
        grace_s = grace.as_secs(),
        "the client is gone — the game ends when the reconnect window closes"
    );
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Pending {
            shared,
            deadline: Instant::now() + grace,
            fingerprint,
        });
    ARMED.notify_one();
    start_reaper();
}

/// Drop pending termination for `fingerprint` + `app`.
///
/// Returns the reprieved leases (**corpses**: no session holds them, see
/// [`Pending`]). The new session's launch stamp comes from
/// [`crate::launchreg`], not from here.
pub fn readopt(fingerprint: Option<&str>, app: Option<&str>) -> Vec<Arc<LeaseShared>> {
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let mut reprieved = Vec::new();
    reg.retain(|p| {
        let same_client = match (&p.fingerprint, fingerprint) {
            (Some(a), Some(b)) => a == b,
            // No fingerprint: keep pending. Any reconnect must not reprieve
            // any game.
            _ => false,
        };
        let same_app = p.shared.game.id.as_deref() == app;
        if same_client && same_app {
            tracing::info!(
                title = %p.shared.game.title,
                "the client reconnected inside the window — the game keeps running"
            );
            reprieved.push(p.shared.clone());
            false
        } else {
            true
        }
    });
    reprieved
}

/// The games waiting for their device to reconnect, with the seconds each has left. One the
/// host has ended waits for nobody. A game that ended by itself keeps its row: the exit watch
/// also reports that when a launcher takes longer than [`EXIT_CONFIRM`] to start the game.
pub fn pending_snapshot() -> Vec<(Arc<LeaseShared>, u64)> {
    let now = Instant::now();
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|p| !(p.shared.is_terminating() && p.shared.state() == GameState::Exited))
        .map(|p| {
            (
                p.shared.clone(),
                p.deadline.saturating_duration_since(now).as_secs(),
            )
        })
        .collect()
}

/// Whether a game in the gamescope `screen` still waits for its device to reconnect. One that is
/// over needs no screen.
#[cfg(target_os = "linux")]
fn awaited_in(screen: crate::procscan::ProcRef) -> bool {
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    (reg.iter().map(|p| &p.shared))
        .filter(|s| s.state() != GameState::Exited)
        .any(|s| s.gamescope == Some(screen))
}

/// End pending games now. `owner` keeps it to one device's launches and
/// `app` to one title; `None` reaches all. Returns count.
pub fn end_pending(owner: Option<&str>, app: Option<&str>) -> usize {
    let taken: Vec<Arc<LeaseShared>> = {
        let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        let (hit, keep): (Vec<Pending>, Vec<Pending>) =
            std::mem::take(&mut *reg).into_iter().partition(|p| {
                launched_by(p.fingerprint.as_deref(), owner)
                    && (app.is_none() || p.shared.game.id.as_deref() == app)
            });
        *reg = keep;
        hit.into_iter().map(|p| p.shared).collect()
    };
    let n = taken.len();
    for shared in taken {
        terminate(shared, "ended from the management API");
    }
    n
}

/// Whether a launch by `launcher` is in `owner`'s reach. `None` owner reaches
/// every launch; a device owns only launches it made, never an anonymous one.
pub fn launched_by(launcher: Option<&str>, owner: Option<&str>) -> bool {
    match owner {
        None => true,
        Some(fp) => launcher.is_some_and(|l| l.eq_ignore_ascii_case(fp)),
    }
}

/// End a launch no session holds ([`crate::launchreg::take_detached`]) on a
/// detached thread, then put its own emulator bindings back, free its record and report the
/// exit as `terminated`, a seat's saves exported first. A launch whose display a session took
/// meanwhile runs on and is listed again.
pub fn end_detached(d: crate::launchreg::Detached, why: &'static str) {
    let _ = std::thread::Builder::new()
        .name("pf1-gameterm".into())
        .spawn(move || end_detached_blocking(d, why));
}

/// [`end_detached`] on this thread, bounded by [`TERM_GRACE`] and the close of the launch's screen.
fn end_detached_blocking(d: crate::launchreg::Detached, why: &str) {
    let game = crate::events::GameRefPayload {
        app: d.game.id.clone(),
        title: d.game.title.clone(),
        store: d.game.store.clone(),
        client: d.client().to_string(),
        fingerprint: Some(d.fingerprint.clone()),
        plane: d.plane,
        preset: None,
        profile: None,
    };
    end_left(d, game, why);
}

/// [`end_detached_blocking`], with `game` as `game.exited` names it. The launch record can't name
/// the preset or the profile; the lease of the session that launched the game does.
fn end_left(d: crate::launchreg::Detached, game: crate::events::GameRefPayload, why: &str) {
    #[cfg(target_os = "linux")]
    if let Some(screen) = d.screen {
        // The pool keeps a display that a session took meanwhile.
        if !terminate::close_screen(screen) {
            tracing::info!(title = %d.game.title, "game not ended: its display is still up");
            crate::launchreg::not_ended(&d.procs);
            return;
        }
    }
    let procs: Vec<crate::procscan::ProcRef> =
        d.procs.lock().unwrap_or_else(|e| e.into_inner()).clone();
    end_previous_launch(&d.game.title, &procs, why);
    // Its own bindings go back here, unless a later launch has replaced them.
    crate::emulators::revert_players(d.bindings);
    crate::launchreg::ended(&d.procs);
    crate::emulators::exchange::after_exit(d.game.id.as_deref());
    crate::events::emit(crate::events::EventKind::GameExited {
        game,
        reason: crate::events::GameEndReason::Terminated,
    });
}

/// One process-lifetime thread, started on demand. It sleeps until the earliest deadline, and
/// with none pending until [`arm_grace`] adds one.
fn start_reaper() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("pf1-gamegrace".into())
            .spawn(|| loop {
                let now = Instant::now();
                let due: Vec<Arc<LeaseShared>> = {
                    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
                    let (due, keep): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut *reg)
                        .into_iter()
                        .partition(|p| now >= p.deadline);
                    *reg = keep;
                    if due.is_empty() {
                        let next = reg.iter().map(|p| p.deadline).min();
                        match next {
                            Some(at) => drop(ARMED.wait_timeout(reg, at - now)),
                            None => drop(ARMED.wait(reg)),
                        }
                        continue;
                    }
                    due.into_iter().map(|p| p.shared).collect()
                };
                for shared in due {
                    // Player may already have quit; terminate is then a no-op.
                    terminate(shared, "the reconnect window closed with no client");
                }
            });
    });
}

/// Session-end policy from [`crate::session_settings`], applied once so
/// both planes match. `launch` answers only: has a newer session claimed it?
pub fn on_session_end(
    lease: &GameLease,
    deliberate: bool,
    fingerprint: Option<&str>,
    launch: Option<&crate::launchreg::Claim>,
) {
    use crate::session_settings::GameOnSessionEnd;
    let settings = crate::session_settings::get();
    let shared = lease.shared();
    if !shared.is_trackable() || shared.state() == GameState::Exited {
        return; // untracked, or already exited
    }
    // Newer session already owns this launch. Concurrent with handshake:
    // if teardown wins, they adopt the released record; if handshake wins,
    // `superseded` is set here so `Always` cannot `arm_grace` a game
    // `readopt` already missed.
    if launch.is_some_and(|c| c.superseded()) {
        tracing::info!(
            title = %shared.game.title,
            "this client already came back for this game — leaving it to the session that has it now"
        );
        return;
    }
    let end_now = |shared: Arc<LeaseShared>| {
        // Nested: display teardown already ends gamescope. Asking again
        // races a still-live session, which the registry refuses anyway.
        if matches!(shared.kind, LeaseKind::Nested) {
            tracing::debug!(
                title = %shared.game.title,
                "the nested session's display teardown ends its game — nothing extra to do"
            );
            return;
        }
        terminate(shared, "the session was stopped deliberately");
    };
    match settings.game_on_session_end {
        GameOnSessionEnd::Keep => {}
        GameOnSessionEnd::OnQuit => {
            if deliberate {
                end_now(shared);
            }
        }
        GameOnSessionEnd::Always => {
            if deliberate {
                end_now(shared);
            } else {
                // A drop is not a quit. Nested: the display may outlive
                // this window under keep-alive; expiry releases it.
                arm_grace(
                    shared,
                    fingerprint.map(str::to_string),
                    Duration::from_secs(settings.disconnect_grace_seconds.into()),
                );
            }
        }
    }
}

/// RAII: [`on_session_end`] on every stream-loop exit, including panic.
///
/// `quit` is read at **drop**: vanish gets a reconnect window, a
/// deliberate stop does not
/// ([`GameOnSessionEnd::Always`](crate::session_settings::GameOnSessionEnd::Always)).
/// Both planes.
pub struct SessionGuard {
    lease: GameLease,
    quit: crate::vdisplay::QuitFlag,
    /// Hex fingerprint: only this client may reclaim the game.
    fingerprint: Option<String>,
    /// Launch claim. Dropped **after** `Drop` reads it (field drop order),
    /// which is what opens the reconnect window.
    launch: Option<crate::launchreg::Claim>,
}

impl SessionGuard {
    /// Bind `lease` to this session. `quit` is read at drop.
    pub fn new(
        lease: GameLease,
        quit: crate::vdisplay::QuitFlag,
        fingerprint: Option<String>,
        launch: Option<crate::launchreg::Claim>,
    ) -> Self {
        Self {
            lease,
            quit,
            fingerprint,
            launch,
        }
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only"))]
    pub fn shared(&self) -> Arc<LeaseShared> {
        self.lease.shared()
    }

    /// Whether the session's end is a stop of its game. A game the session's claim adopted
    /// was left by an earlier session: this session took it over, and a quit that may be a
    /// failed connect leaves it as a drop does.
    fn stops_game(&self) -> bool {
        let took_over = (self.launch.as_ref()).is_some_and(|c| c.adopted().is_some());
        self.quit.stops(took_over)
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        on_session_end(
            &self.lease,
            self.stops_game(),
            self.fingerprint.as_deref(),
            self.launch.as_ref(),
        );
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Fixture. Unique `id`: the grace registry is process-wide and tests
    /// run in parallel.
    pub(crate) fn req(id: &str, spec: DetectSpec, nested: bool) -> LeaseRequest {
        LeaseRequest {
            game: GameRef {
                id: Some(id.to_string()),
                store: Some("steam".into()),
                title: format!("Test Title {id}"),
            },
            client: "Deck".into(),
            fingerprint: None,
            preset: None,
            plane: crate::events::Plane::Native,
            profile: None,
            spec,
            nested,
            scope_pid: None,
            #[cfg(target_os = "linux")]
            gamescope: None,
            launcher: false,
            child: None,
            spawned: None,
            started_at: None,
            // No floor: these leases never match real processes.
            launch_stamp: None,
            // Unrecorded; nothing here spawns.
            procs: None,
            #[cfg(target_os = "linux")]
            workspace: None,
            window: None,
            outcome: None,
            bindings: None,
        }
    }

    /// Scoping is safe only where the game must descend from that gamescope.
    #[test]
    fn only_a_nested_spawn_or_a_steam_launch_narrows_the_scan() {
        // gamescope's own primary child, and anything Steam starts inside it.
        assert_eq!(scan_scope(true, false, Some(42)), Some(42));
        assert_eq!(scan_scope(false, true, Some(42)), Some(42));
        // A kept session's Lutris/Heroic/custom launch is the host's child, beside gamescope.
        assert_eq!(scan_scope(false, false, Some(42)), None);
        // No compositor of ours: every other backend keeps the unscoped scan.
        assert_eq!(scan_scope(true, true, None), None);
    }

    /// A launcher entry is Untracked regardless of how it was started.
    ///
    /// Same tile, two hidden states: Steam not running → live child (`Child`,
    /// quit ends the session); already running → shim exit (untracked).
    /// Untracked is the one that always applies.
    #[test]
    fn a_launcher_entry_is_untracked_however_it_was_started() {
        let mut r = req("steam:big-picture", DetectSpec::default(), false);
        r.launcher = true;
        let lease = open(r, Box::new(|| {}));
        assert!(matches!(lease.shared().kind, LeaseKind::Untracked));
        assert!(!lease.shared().is_trackable());

        // Signals would be Matched; `launcher` outranks them.
        let mut r = req(
            "steam:big-picture-2",
            DetectSpec::exe("/usr/bin/steam"),
            false,
        );
        r.launcher = true;
        assert!(
            !r.spec.is_empty(),
            "the guard is only meaningful with signals"
        );
        let lease = open(r, Box::new(|| {}));
        assert!(matches!(lease.shared().kind, LeaseKind::Untracked));
        assert!(!lease.shared().is_trackable());

        // Control: without the flag, the same request is Matched.
        let plain = open(
            req("steam:570", DetectSpec::exe("/usr/bin/steam"), false),
            Box::new(|| {}),
        );
        assert!(matches!(plain.shared().kind, LeaseKind::Matched));
        assert!(plain.shared().is_trackable());
    }

    /// A launcher whose window the host can see is `launching` until a new one is up. The lease
    /// stays untracked throughout: nothing ends it, and its launcher's exit ends nothing.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_launcher_s_row_says_launching_until_its_window_is_up() {
        let open_now = Arc::new(Mutex::new(vec!["desktop client".to_string()]));
        let seen = open_now.clone();
        let windows = LauncherWindows::seen_by(Box::new(move || {
            let windows = seen.lock().unwrap().clone();
            launcher::Seen {
                runs: true,
                windows: Some(windows),
            }
        }));
        let mut r = req("steam:big-picture-3", DetectSpec::default(), false);
        r.launcher = true;
        r.window = windows.map(WindowSource::Launcher);
        let lease = open(r, Box::new(|| panic!("a launcher has no exit")));
        let shared = lease.shared();
        // Two looks at the windows that were there already.
        std::thread::sleep(POLL * 2);
        assert_eq!(shared.state(), GameState::Launching);
        assert!(!shared.is_trackable() && !shared.awaits_window());
        open_now.lock().unwrap().push("big picture".into());
        std::thread::sleep(POLL * 2);
        assert_eq!(shared.state(), GameState::Untracked);
    }

    fn is_pending(id: &str) -> bool {
        pending_snapshot()
            .iter()
            .any(|(s, _)| s.game.id.as_deref() == Some(id))
    }

    #[test]
    fn kind_follows_what_the_launch_gave_us() {
        // Nested wins: the display layer owns the lifetime.
        let l = open(
            req("steam:100", DetectSpec::steam(100), true),
            Box::new(|| {}),
        );
        assert!(matches!(l.shared().kind(), LeaseKind::Nested));
        let l = open(
            req("steam:101", DetectSpec::steam(101), false),
            Box::new(|| {}),
        );
        assert!(matches!(l.shared().kind(), LeaseKind::Matched));
        let l = open(
            req("steam:102", DetectSpec::default(), false),
            Box::new(|| {}),
        );
        assert!(matches!(l.shared().kind(), LeaseKind::Untracked));
        assert!(!l.shared().is_trackable());
    }

    /// Empty spec, but the provider reports: [`LeaseKind::Reported`].
    /// Covers a `playnite://` hand-off with nothing to scan.
    #[test]
    fn a_reported_title_is_tracked_where_it_used_to_be_untracked() {
        // Control: no provider → Untracked.
        let l = open(
            req("playnite:lease-test", DetectSpec::default(), false),
            Box::new(|| {}),
        );
        assert!(matches!(l.shared().kind(), LeaseKind::Untracked));
        assert!(!l.shared().is_trackable());
        drop(l);

        // Provider speaks, even "not running" (the launch-time report).
        // Kind follows *reporting*, not the current answer.
        crate::runstate::report(
            "playnite-lease-test",
            ["playnite:lease-test".to_string()].into_iter().collect(),
            std::collections::HashMap::new(),
        );
        let l = open(
            req("playnite:lease-test", DetectSpec::default(), false),
            Box::new(|| {}),
        );
        assert!(matches!(l.shared().kind(), LeaseKind::Reported));
        assert!(
            l.shared().is_trackable(),
            "so its exit is noticed and `POST /game/end` has a target"
        );
        drop(l);
        crate::runstate::forget("playnite-lease-test");

        // Provider gone → Untracked. A stale report must not pin a session.
        let l = open(
            req("playnite:lease-test", DetectSpec::default(), false),
            Box::new(|| {}),
        );
        assert!(matches!(l.shared().kind(), LeaseKind::Untracked));
    }

    /// A reported pid that started before this launch is never a terminate
    /// target. Same start-time floor as every other adopted process.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_reported_pid_that_predates_the_launch_is_never_a_target() {
        const ID: &str = "playnite:reported-pid";
        const PROVIDER: &str = "playnite-reported-pid";

        // Exists before either stamp: a pid this session never launched.
        let mut victim = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn the process a plugin would point at");
        crate::runstate::report(
            PROVIDER,
            [ID.to_string()].into_iter().collect(),
            [(ID.to_string(), Some(victim.id()))].into_iter().collect(),
        );

        let l = open(
            LeaseRequest {
                launch_stamp: launch_clock().map(|s| s + 60.0),
                ..req(ID, DetectSpec::default(), false)
            },
            Box::new(|| {}),
        );
        assert!(matches!(l.shared().kind(), LeaseKind::Reported));
        assert!(
            reported_proc(&l.shared()).is_none(),
            "a reported pid that predates the launch must not be signallable"
        );
        drop(l);

        // Same pid, stamp after it exists: pins START_SLACK_SECS (exact
        // compare would reject the real game).
        let l = open(
            LeaseRequest {
                launch_stamp: launch_clock(),
                ..req(ID, DetectSpec::default(), false)
            },
            Box::new(|| {}),
        );
        assert_eq!(
            reported_proc(&l.shared()).map(|p| p.pid),
            Some(victim.id()),
            "the pid a provider started for this launch is still what `End` aims at"
        );
        drop(l);

        crate::runstate::forget(PROVIDER);
        let _ = victim.kill();
        let _ = victim.wait();
    }

    /// The pid a provider names goes on the record, so a reconnect that finds the
    /// provider quiet still has the game to watch instead of opening untracked.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_reported_pid_is_recorded_for_the_session_that_comes_back() {
        const ID: &str = "playnite:recorded-pid";
        const PROVIDER: &str = "playnite-recorded-pid";

        let launch_stamp = launch_clock();
        let mut game = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn the game a plugin would point at");
        crate::runstate::report(
            PROVIDER,
            [ID.to_string()].into_iter().collect(),
            [(ID.to_string(), Some(game.id()))].into_iter().collect(),
        );
        let slot: crate::launchreg::LiveProcs = Arc::new(Mutex::new(Vec::new()));
        let recorded = || slot.lock().unwrap().iter().any(|p| p.pid == game.id());
        let open_again = || {
            open(
                LeaseRequest {
                    launch_stamp,
                    procs: Some(slot.clone()),
                    ..req(ID, DetectSpec::default(), false)
                },
                Box::new(|| {}),
            )
        };

        let first = open_again();
        assert!(matches!(first.shared().kind(), LeaseKind::Reported));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !recorded() {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(recorded(), "the record never learned the reported pid");
        drop(first);

        crate::runstate::forget(PROVIDER);
        let second = open_again();
        assert!(
            matches!(second.shared().kind(), LeaseKind::Adopted),
            "a quiet provider must not leave the running game untracked"
        );
        drop(second);
        let _ = game.kill();
        let _ = game.wait();
    }

    /// The one rule that separates a dead launch from a Proton
    /// prefix build: a *failing* exit inside the shim window with nothing left
    /// to recognize. A launcher hands off with success and keeps its grace; a
    /// title with detect signals keeps its grace whatever its wrapper did.
    #[test]
    fn only_a_failing_exit_with_nothing_left_to_watch_is_a_dead_launch() {
        assert!(died_on_the_spot(true, false, &LeaseKind::Untracked));

        // A launcher handing off. This is every Steam and Heroic launch.
        assert!(!died_on_the_spot(true, true, &LeaseKind::Untracked));
        // The game is recognizable another way — the scan gets START_GRACE.
        assert!(!died_on_the_spot(true, false, &LeaseKind::Matched));
        assert!(!died_on_the_spot(true, false, &LeaseKind::Reported));
        // Past the shim window it ran; that exit is the game's, not a failure
        // to start, and `finish` reports it with the play time.
        assert!(!died_on_the_spot(false, false, &LeaseKind::Untracked));
        assert!(!died_on_the_spot(false, true, &LeaseKind::Untracked));
    }

    /// A reaped exit status and a spawned pid that vanished (read as success) take the
    /// same ladder out of phase 1.
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    #[test]
    fn a_launch_command_that_leaves_takes_one_handoff_ladder() {
        use LeaseKind::{Matched, Reported, Untracked};
        assert_eq!(handoff(true, true, &Untracked), Handoff::Untrack);
        assert_eq!(handoff(true, true, &Matched), Handoff::Recognize);
        assert_eq!(handoff(true, false, &Untracked), Handoff::Failed);
        assert_eq!(handoff(true, false, &Reported), Handoff::Recognize);
        // Past the shim window it ran: with nothing else to watch, that exit was the game.
        assert_eq!(handoff(false, true, &Untracked), Handoff::Exited);
        assert_eq!(handoff(false, false, &Untracked), Handoff::Exited);
        assert_eq!(handoff(false, false, &Matched), Handoff::Recognize);
    }

    /// The shell's own two codes are named; anything else gets how long it lasted.
    #[test]
    fn a_dead_launch_says_what_the_player_can_act_on() {
        assert_eq!(
            early_exit_message("Quail", Some(127), 0.2).message,
            "Couldn't start Quail \u{2014} the host can't find its launch command"
        );
        assert_eq!(
            early_exit_message("Quail", Some(126), 0.2).message,
            "Couldn't start Quail \u{2014} the host can't run its launch command"
        );
        let closed = early_exit_message("Quail", Some(1), 0.24);
        assert_eq!(
            closed.message,
            "Couldn't start Quail \u{2014} it closed again after 0.2 s"
        );
        assert_eq!(closed.message_id, "launch_closed_at_once");
        assert_eq!(closed.message_params[1], ("seconds".into(), "0.2".into()));
        // Killed by a signal: no code, same shape.
        assert!(early_exit_message("Quail", None, 1.0)
            .message
            .starts_with("Couldn't start Quail"));
    }

    /// A dead launch: the client hears `failed`, and the
    /// record stops covering — so the retry that follows starts the title
    /// instead of adopting the launch that just died.
    #[test]
    fn a_dead_launch_is_reported_and_stops_covering_the_next_attempt() {
        let (fp, app) = (Some("fp-dead"), Some("custom:dead"));
        let first = crate::launchreg::claim(fp, app, false, Some(10.0));
        first.launched();
        let procs = first.procs().expect("recorded");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

        let lease = open(
            LeaseRequest {
                procs: Some(procs),
                outcome: Some(tx),
                ..req(app.unwrap(), DetectSpec::default(), false)
            },
            Box::new(|| {}),
        );
        let shared = lease.shared();
        report_early_exit(&shared, Some(127), Duration::from_millis(200));

        let said = rx.try_recv().expect("the client is told");
        assert_eq!(said.kind, punktfunk_core::quic::LaunchOutcomeKind::Failed);
        assert!(
            said.message.contains("can't find its launch command"),
            "{said:?}"
        );
        assert_eq!(shared.state(), GameState::Exited);

        let retry = crate::launchreg::claim(fp, app, false, Some(99.0));
        assert!(
            retry.must_spawn(),
            "the attempt after a dead launch must start the title, not adopt it"
        );
        retry.abandon();
        drop(first);
    }

    /// A session switch takes the game down with its session: that exit is the host's, so the
    /// hook that ends the stream on the player quitting does not run.
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    #[test]
    fn a_game_ended_with_its_session_does_not_end_the_stream() {
        let ran = Arc::new(AtomicBool::new(false));
        let hook = ran.clone();
        let on_exit: OnExit = Box::new(move || hook.store(true, Ordering::SeqCst));
        let l = open(
            req("steam:170", DetectSpec::steam(170), true),
            Box::new(|| {}),
        );
        let shared = l.shared();
        shared.end_with_session();
        finish(&shared, &on_exit, "test", None);
        assert!(!ran.load(Ordering::SeqCst), "the switch ended the stream");
    }

    #[test]
    fn an_untracked_lease_is_never_terminated() {
        let l = open(
            req("steam:110", DetectSpec::default(), false),
            Box::new(|| {}),
        );
        let shared = l.shared();
        terminate(shared.clone(), "test");
        assert!(!shared.is_terminating(), "untracked leases must stay inert");
    }

    /// A dedicated Steam session sees the exit on gamescope's atoms and the watcher sees it on
    /// the process scan; hooks hear it once.
    #[test]
    fn two_exit_reporters_emit_one_game_exited() {
        let mut rx = crate::events::bus().subscribe_live();
        let l = open(
            req("steam:160", DetectSpec::steam(160), true),
            Box::new(|| {}),
        );
        let shared = l.shared();
        report_exit(&shared);
        report_exit(&shared);
        assert_eq!(shared.state(), GameState::Exited);
        let mut exited = 0;
        while let Ok(ev) = rx.try_recv() {
            if let crate::events::EventKind::GameExited { game, .. } = ev.kind {
                exited += usize::from(game.title == shared.game.title);
            }
        }
        assert_eq!(exited, 1);
    }

    /// A game left running still says when it is gone, once, whichever session's watcher is the
    /// last. A launch of the title since then keeps the old exit quiet: a listener would take it
    /// for the new game's.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_game_left_running_reports_its_exit() {
        use tokio::sync::broadcast::error::TryRecvError;
        for (id, reconnects, relaunched, want) in [
            ("custom:left-running", false, false, 1),
            ("custom:left-twice", true, false, 1),
            ("custom:left-relaunched", false, true, 0),
        ] {
            let mut events = crate::events::bus().subscribe_live();
            let mut game = std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .expect("spawn the fake game");
            let up = crate::procscan::resolve(game.id()).expect("the fake game is up");
            let hooked = Arc::new(AtomicBool::new(false));
            // One session of the launch: it sees the game up, then leaves it running.
            let session = || {
                let claim = crate::launchreg::claim(Some("fp-left"), Some(id), false, None);
                claim.launched();
                let procs = claim.procs().expect("a recordable launch");
                *procs.lock().unwrap() = vec![up];
                let mut r = req(id, DetectSpec::default(), false);
                r.procs = Some(procs);
                let hook = hooked.clone();
                let lease = open(r, Box::new(move || hook.store(true, Ordering::SeqCst)));
                let opened = Instant::now();
                while lease.shared().state() != GameState::Running {
                    assert!(opened.elapsed() < SLOW_DISK, "never seen running");
                    std::thread::sleep(Duration::from_millis(20));
                }
                drop(lease);
                drop(claim);
            };
            session();
            if reconnects {
                session();
            }
            std::thread::sleep(POLL * 2);
            game.kill().expect("end the fake game");
            game.wait().expect("reap the fake game");
            let later = relaunched
                .then(|| crate::launchreg::claim(Some("fp-other"), Some(id), false, None));

            // Past the confirmation and a few polls, so a second report would be heard too.
            let (gone, mut heard) = (Instant::now(), 0);
            while gone.elapsed() < EXIT_CONFIRM + POLL * 4 {
                match events.try_recv() {
                    Ok(ev) => {
                        if let crate::events::EventKind::GameExited { game, reason } = ev.kind {
                            if game.app.as_deref() == Some(id) {
                                assert_eq!(reason, crate::events::GameEndReason::Exited);
                                heard += 1;
                            }
                        }
                    }
                    Err(TryRecvError::Lagged(_)) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
            assert_eq!(heard, want, "{id}");
            assert!(!hooked.load(Ordering::SeqCst), "the session is gone");
            // Process-global registry; leave it as we found it.
            if let Some(later) = later {
                later.abandon();
            }
            crate::launchreg::claim(Some("fp-left"), Some(id), false, None).abandon();
        }
    }

    #[test]
    fn terminate_is_idempotent() {
        // Nested: ladder is a display release, not a signal to a process.
        let l = open(
            req("steam:120", DetectSpec::steam(120), true),
            Box::new(|| {}),
        );
        let shared = l.shared();
        terminate(shared.clone(), "first");
        assert!(shared.is_terminating());
        // Second call must not re-run the ladder.
        terminate(shared.clone(), "second");
        assert!(shared.is_terminating());
    }

    #[test]
    fn grace_readoption_matches_client_and_title() {
        let id = "steam:130";
        let l = open(req(id, DetectSpec::steam(130), false), Box::new(|| {}));
        arm_grace(
            l.shared(),
            Some("fp-130".into()),
            Duration::from_secs(3_600),
        );
        assert!(readopt(Some("fp-other"), Some(id)).is_empty());
        assert!(readopt(Some("fp-130"), Some("steam:9999")).is_empty());
        // Missing fingerprint must not reprieve: any reconnect would.
        assert!(readopt(None, Some(id)).is_empty());
        assert!(is_pending(id), "none of those should have reprieved it");
        let saved = readopt(Some("fp-130"), Some(id));
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].game.id.as_deref(), Some(id));
        assert!(!is_pending(id));
    }

    #[test]
    fn pending_snapshot_reports_the_window_left() {
        let id = "steam:140";
        let l = open(req(id, DetectSpec::steam(140), false), Box::new(|| {}));
        arm_grace(l.shared(), Some("fp-140".into()), Duration::from_secs(300));
        let mine = pending_snapshot()
            .into_iter()
            .find(|(s, _)| s.game.id.as_deref() == Some(id))
            .expect("armed lease is pending");
        assert!(mine.1 > 290 && mine.1 <= 300, "remaining was {}", mine.1);
        // Clear this entry so a sibling test cannot see it.
        assert_eq!(readopt(Some("fp-140"), Some(id)).len(), 1);
    }

    /// A player who leaves before the game is up still gets it listed as left running, once it is.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_game_that_starts_after_its_session_left_is_listed() {
        let (fp, id) = ("fp-late-start", "steam:148");
        // Read at every poll: the bus is every test's, and a receiver left unread lags
        // and loses events.
        let mut events = crate::events::bus().subscribe_live();
        let mut running = 0;
        let mut hear = || {
            use tokio::sync::broadcast::error::TryRecvError;
            loop {
                match events.try_recv() {
                    Ok(ev) => {
                        if let crate::events::EventKind::GameRunning { game } = ev.kind {
                            running += usize::from(game.app.as_deref() == Some(id));
                        }
                    }
                    Err(TryRecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        };
        let listed = || {
            let mut all = crate::launchreg::detached().into_iter();
            all.any(|d| d.game.id.as_deref() == Some(id))
        };
        let claim = crate::launchreg::claim(Some(fp), Some(id), false, launch_clock());
        claim.launched();
        // This process stands in for the game. Nothing here tells the host to end it.
        let spec = DetectSpec {
            exe: Some(std::env::current_exe().expect("the test's own path")),
            ..Default::default()
        };
        let procs = claim.procs().expect("a recordable launch");
        let mut r = req(id, spec, false);
        r.procs = Some(procs.clone());
        let opened = Instant::now();
        drop(open(r, Box::new(|| {})));
        drop(claim);
        assert!(!listed(), "nobody has seen it run yet");
        while !listed() && opened.elapsed() < SHIM_WINDOW * 4 {
            hear();
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(listed());
        // A starter hands over to the game: what was recorded first is gone.
        procs.lock().unwrap().clear();
        let cleared = Instant::now();
        while !listed() && cleared.elapsed() < SHIM_WINDOW {
            hear();
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(listed(), "the search goes on after its first find");
        hear();
        assert_eq!(running, 1, "hooks hear it once, not at each find");
        // The host ends the launch: two polls later nothing has been recorded again.
        crate::launchreg::ending(&procs);
        std::thread::sleep(POLL);
        procs.lock().unwrap().clear();
        std::thread::sleep(POLL * 2);
        assert!(procs.lock().unwrap().is_empty(), "the search is over");
        // Process-global registry; leave it as we found it.
        crate::launchreg::claim(Some(fp), Some(id), false, launch_clock()).abandon();
    }

    /// A display of the real pool, as a session holds it. A `sleep` stands in for its gamescope
    /// and ends when the pool lets the display go.
    #[cfg(target_os = "linux")]
    fn shows(width: u32) -> crate::vdisplay::VirtualOutput {
        use crate::vdisplay::{Compositor, DisplayKind, DisplayOwnership, VirtualOutput};
        struct Screen(std::process::Child);
        impl Drop for Screen {
            fn drop(&mut self) {
                let _ = (self.0.kill(), self.0.wait());
            }
        }
        struct Spawn;
        impl crate::vdisplay::VirtualDisplay for Spawn {
            fn kind(&self) -> DisplayKind {
                DisplayKind::Own(Compositor::Gamescope)
            }
            fn ownership(&self) -> DisplayOwnership {
                DisplayOwnership::Spawned
            }
            fn create(
                &mut self,
                screen: &crate::vdisplay::Screen,
            ) -> anyhow::Result<VirtualOutput> {
                let mode = screen.mode();
                let at = Some((mode.width, mode.height, mode.refresh_hz));
                let app = std::process::Command::new("sleep").arg("60").spawn()?;
                let pid = app.id();
                let mut out = VirtualOutput::owned(1, at, Box::new(Screen(app)));
                (out.ownership, out.pid) = (DisplayOwnership::Spawned, Some(pid));
                Ok(out)
            }
        }
        let mode = punktfunk_core::Mode {
            width,
            height: 720,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let mut vd: Box<dyn crate::vdisplay::VirtualDisplay> = Box::new(Spawn);
        let quit = Arc::<AtomicBool>::default();
        crate::vdisplay::registry::acquire(&mut vd, mode, None, Default::default(), quit, None)
            .unwrap()
    }

    /// A game left in its own gamescope, with no process the host knows, is on `/status` and ends
    /// with that gamescope. Another device's stays, and so does one a session streams again.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_left_game_with_no_known_process_ends_with_its_own_display() {
        use crate::session_launch::launch_rows;
        use crate::vdisplay::{registry, VirtualOutput};
        const TEST: &str = "a_left_game_with_no_known_process_ends_with_its_own_display";
        let kept = [("PUNKTFUNK_MONITOR_LINGER_MS", "60000")];
        if !launch_rows::in_scratch_child_with(module_path!(), TEST, &kept) {
            return;
        }
        const APP: &str = "desktop:left.desktop";
        let plays = |fp: &str, out: &VirtualOutput| {
            let claim = crate::launchreg::claim(Some(fp), Some(APP), false, None);
            let screen = out
                .pid
                .and_then(crate::procscan::resolve)
                .expect("it is up");
            claim.nested_in(screen, true);
            claim.launched();
            let mut r = req(APP, DetectSpec::default(), true);
            r.procs = claim.procs();
            drop(open(r, Box::new(|| {})));
            screen
        };
        let listed = |fp: &str| {
            let mut rows = crate::session_status::games().into_iter();
            rows.find(|g| g.launched_by.as_deref() == Some(fp))
                .map(|g| (g.state, g.awaiting_window))
        };
        let up = |screen| !crate::procscan::alive(&[screen]).is_empty();
        let take = |fp| crate::launchreg::take_detached(Some(fp), Some(APP));
        let (mine, theirs) = (shows(1280), shows(1920));
        let (my_screen, their_screen) = (plays("fp-mine", &mine), plays("fp-theirs", &theirs));
        assert!(take("fp-mine").is_empty(), "a session uses the display");
        drop((mine, theirs));
        assert_eq!(listed("fp-mine"), Some(("detached", false)));

        let left = take("fp-mine").pop().expect("it can be ended");
        let again = shows(1280);
        assert_eq!(again.pid, Some(my_screen.pid), "the kept display");
        end_detached_blocking(left, "test asked");
        assert!(up(my_screen), "a session took it first");
        assert_eq!(listed("fp-mine"), None, "it is on that stream");
        assert_eq!(listed("fp-theirs"), Some(("detached", false)), "not on it");
        drop(again);

        let mut events = crate::events::bus().subscribe_live();
        let left = take("fp-mine").pop().expect("it can be ended later");
        end_detached_blocking(left, "test asked");
        assert!(!up(my_screen));
        assert_eq!(listed("fp-mine"), None);
        let mut exits = std::iter::from_fn(|| events.try_recv().ok());
        assert!(exits.any(|e| matches!(
            e.kind,
            crate::events::EventKind::GameExited {
                reason: crate::events::GameEndReason::Terminated,
                ..
            }
        )));
        assert!(up(their_screen), "another device's");
        assert_eq!(listed("fp-theirs"), Some(("detached", false)));
        assert_eq!(registry::release(None), 1);
    }

    /// A nested game whose reconnect window is over goes down with its own gamescope and no other.
    /// One that a session streams is ended once that session has left, as a game left running.
    #[cfg(target_os = "linux")]
    #[test]
    fn ending_a_nested_game_leaves_every_other_display() {
        use crate::launchreg::{claim, detached, not_ended, take_left};
        use crate::session_launch::launch_rows;
        const TEST: &str = "ending_a_nested_game_leaves_every_other_display";
        let kept = [("PUNKTFUNK_MONITOR_LINGER_MS", "60000")];
        if !launch_rows::in_scratch_child_with(module_path!(), TEST, &kept) {
            return;
        }
        const FP: Option<&str> = Some("fp-nested");
        const APP: &str = "custom:nested";
        let up = |p| !crate::procscan::alive(&[p]).is_empty();
        let nested = |screen: crate::procscan::ProcRef, procs| {
            let mut r = req(APP, DetectSpec::default(), true);
            (r.gamescope, r.procs) = (Some(screen.pid), procs);
            r.profile = Some(crate::events::ProfileRef {
                id: "player".into(),
                display_name: "Player".into(),
            });
            open(r, Box::new(|| {}))
        };
        let plays = || {
            let out = shows(1280);
            let screen = out.pid.and_then(crate::procscan::resolve).expect("up");
            let claim = claim(FP, Some(APP), false, None);
            claim.nested_in(screen, true);
            claim.launched();
            let lease = nested(screen, claim.procs());
            (lease.shared(), (lease, claim), out, screen)
        };
        let until = |what: &str, done: &dyn Fn() -> bool| {
            let end = Instant::now() + TERM_GRACE + Duration::from_secs(5);
            while !done() {
                assert!(Instant::now() < end, "{what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let a_moment = || std::thread::sleep(Duration::from_millis(300));
        let left = || detached().iter().any(|d| d.fingerprint == "fp-nested");
        let mut events = crate::events::bus().subscribe_live();
        let mut exits = || {
            let mut heard = 0;
            while let Ok(e) = events.try_recv() {
                if let crate::events::EventKind::GameExited { game, .. } = e.kind {
                    let profile = game.profile.map(|p| p.id);
                    assert_eq!(profile.as_deref(), Some("player"), "a hook can name it");
                    heard += 1;
                }
            }
            heard
        };
        let mut one_exit = || {
            let end = Instant::now() + TERM_GRACE;
            let mut heard = 0;
            while heard == 0 {
                assert!(Instant::now() < end, "its exit is reported");
                std::thread::sleep(Duration::from_millis(20));
                heard += exits();
            }
            a_moment();
            assert_eq!(heard + exits(), 1, "one exit");
        };
        let theirs = shows(1920);
        let other = theirs.pid.and_then(crate::procscan::resolve).expect("up");
        drop(theirs);

        // The reconnect window is over.
        let (game, session, out, screen) = plays();
        drop((session, out));
        let again = shows(1280);
        assert!(
            !terminate::terminate_blocking(&game, false, "test asked"),
            "a session took it"
        );
        drop(again);
        let mut r = req("custom:in", DetectSpec::default(), true);
        r.gamescope = Some(screen.pid);
        let beside = open(r, Box::new(|| {}));
        let fp = Some("fp-beside".to_string());
        arm_grace(beside.shared(), fp, Duration::from_secs(3_600));
        assert!(
            !terminate::terminate_blocking(&game, false, "test asked"),
            "a game there waits for its device"
        );
        assert!(up(screen) && left(), "it runs on");
        beside.shared().set_state(GameState::Exited);
        let taken = take_left(game.procs.as_ref().unwrap()).expect("it can be ended");
        assert!(!left(), "on its way out");
        assert!(crate::launchreg::ends_in(screen.pid), "a new session waits");
        not_ended(&taken.procs);
        assert!(!crate::launchreg::ends_in(screen.pid));
        let past = claim(Some("fp-past"), Some("custom:in"), false, None);
        past.nested_in(screen, true);
        past.launched();
        assert!(
            terminate::terminate_blocking(&game, false, "test asked"),
            "no other game there waits"
        );
        past.abandon();
        assert!(is_pending("custom:in"), "the host did not end that one");
        assert_eq!(readopt(Some("fp-beside"), Some("custom:in")).len(), 1);
        assert!(!up(screen) && up(other), "its own display, no other");

        // With a process known, the game is asked first and its screen is the pool's to close.
        let mut app = std::process::Command::new("sleep").arg("60").spawn();
        let app = app.as_mut().expect("spawn the game");
        let known = crate::procscan::resolve(app.id()).expect("it runs");
        let (game, session, out, screen) = plays();
        let procs = session.1.procs().expect("a record");
        procs.lock().unwrap().push(known);
        drop((session, out));
        let ended = std::thread::scope(|s| {
            let end = s.spawn(|| terminate::terminate_blocking(&game, false, "test asked"));
            app.wait().unwrap();
            end.join().unwrap()
        });
        assert!(ended && up(screen), "the game was asked, its screen left");
        one_exit();
        let why = "closed for the next part";
        crate::vdisplay::registry::retire_kept_compositor(why, |pid| pid == screen.pid);

        // The same through the reaper, for a device with no launch record.
        let out = shows(1280);
        let screen = out.pid.and_then(crate::procscan::resolve).expect("up");
        let lease = nested(screen, None);
        let game = lease.shared();
        drop((lease, out));
        arm_grace(game, None, Duration::from_millis(50));
        until("closed when its window ran out", &|| !up(screen));
        one_exit();

        // During the stream, with no process known.
        let (game, session, out, screen) = plays();
        terminate(game.clone(), "test asked");
        a_moment();
        assert!(up(screen), "the session has not left");
        // Its connection drops: the game's own window must not keep its screen up.
        let fp = FP.map(str::to_string);
        arm_grace(game.clone(), fp, Duration::from_secs(3_600));
        drop((session, out));
        until("ended once the session left", &|| !up(screen));
        assert!(up(other), "no other");
        one_exit();
        assert!(!is_pending(APP), "no row waits for its device");
        assert_eq!(readopt(FP, Some(APP)).len(), 1);

        // With one: the pool has the display first, so the game has time to close.
        let mut app = std::process::Command::new("sleep").arg("60").spawn();
        let app = app.as_mut().expect("spawn the game");
        let known = crate::procscan::resolve(app.id()).expect("it runs");
        let (game, session, out, screen) = plays();
        session
            .1
            .procs()
            .expect("a record")
            .lock()
            .unwrap()
            .push(known);
        terminate(game.clone(), "test asked");
        drop(session);
        a_moment();
        assert!(app.try_wait().unwrap().is_none(), "its display is in use");
        drop(out);
        app.wait().unwrap();
        assert!(up(screen), "the pool's to close");
        one_exit();

        // The session stays.
        let (game, session, out, screen) = plays();
        terminate(game.clone(), "test asked");
        until("nobody left", &|| !game.is_terminating());
        assert_eq!(game.state(), GameState::Running);
        assert!(up(screen));
        // Its stop closes the display: nothing is left to end.
        terminate(game.clone(), "test asked");
        drop(out);
        assert_eq!(crate::vdisplay::registry::release(None), 2);
        a_moment();
        drop(session);
        let ended = |game: &LeaseShared| game.state() == GameState::Exited;
        until("it went with the display", &|| ended(&game));
        one_exit();

        // The pool has let the display go, and its gamescope is still closing.
        let mut closing = std::process::Command::new("sleep").arg("60").spawn();
        let closing = closing.as_mut().expect("spawn the gamescope");
        let screen = crate::procscan::resolve(closing.id()).expect("it runs");
        let lease = nested(screen, None);
        let game = lease.shared();
        drop(lease);
        terminate(game, "its window ran out");
        one_exit();
        assert!(up(screen), "reported while it closes");
        let claim = claim(FP, Some(APP), false, None);
        claim.nested_in(screen, true);
        claim.launched();
        let lease = nested(screen, claim.procs());
        let game = lease.shared();
        terminate(game.clone(), "test asked");
        drop((lease, claim));
        a_moment();
        assert!(!ended(&game), "not before the gamescope is gone");
        closing.kill().unwrap();
        closing.wait().unwrap();
        until("it went with the gamescope", &|| ended(&game));
        one_exit();
    }

    /// End game while Steam still starts the title: the game is ended once it comes up.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_nested_game_that_starts_after_its_end_was_asked_is_ended() {
        const ID: &str = "steam:149";
        let td = tempfile::tempdir().unwrap();
        // Named `sleep`: coreutils built as one program picks the tool by its own name.
        let exe = td.path().join("sleep");
        std::fs::copy("/bin/sleep", &exe).unwrap();
        let claim = crate::launchreg::claim(Some("fp-late-end"), Some(ID), false, launch_clock());
        claim.launched();
        let mut r = req(ID, DetectSpec::dir(td.path()), true);
        r.procs = claim.procs();
        let lease = open(r, Box::new(|| {}));
        terminate(lease.shared(), "test asked");
        drop((lease, claim));
        let mut game = std::process::Command::new(&exe).arg("60").spawn().unwrap();
        let end = Instant::now() + TERM_GRACE + SHIM_WINDOW;
        let status = loop {
            if let Some(status) = game.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > end {
                game.kill().unwrap();
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(libc::SIGTERM), "asked to close");
    }

    /// The reaper ends a game when its window closes, well inside a second.
    #[test]
    fn a_closed_window_ends_the_game_at_its_deadline() {
        let id = "steam:145";
        let l = open(req(id, DetectSpec::steam(145), false), Box::new(|| {}));
        arm_grace(l.shared(), Some("fp-145".into()), Duration::from_millis(50));
        let until = Instant::now() + Duration::from_millis(900);
        while !l.shared().is_terminating() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(l.shared().is_terminating(), "ended by the reaper");
        assert!(!is_pending(id));
    }

    #[test]
    fn end_pending_only_takes_the_named_title() {
        let (a, b) = ("steam:150", "steam:151");
        let la = open(req(a, DetectSpec::steam(150), true), Box::new(|| {}));
        let lb = open(req(b, DetectSpec::steam(151), true), Box::new(|| {}));
        arm_grace(
            la.shared(),
            Some("fp-150".into()),
            Duration::from_secs(3_600),
        );
        arm_grace(
            lb.shared(),
            Some("fp-151".into()),
            Duration::from_secs(3_600),
        );
        assert_eq!(
            end_pending(Some("fp-151"), Some(a)),
            0,
            "another device's game"
        );
        assert_eq!(end_pending(Some("FP-150"), Some(a)), 1);
        assert!(!is_pending(a));
        assert!(is_pending(b));
        assert!(la.shared().is_terminating());
        assert!(!lb.shared().is_terminating());
        assert_eq!(end_pending(None, Some("steam:99999")), 0);
        assert_eq!(readopt(Some("fp-151"), Some(b)).len(), 1);
    }

    /// Two devices launch one emulator title, and the first lease opens only after the second
    /// launch's prepare. Each launch still ends holding its own prepare's bindings, so the
    /// first one's end leaves the second's; a reconnect keeps the launch's own.
    #[test]
    fn a_launch_ends_with_its_own_bindings_not_its_titles_latest() {
        const APP: &str = "emu:two-devices";
        let mut first = crate::launchreg::claim(Some("fp-bind-first"), Some(APP), false, None);
        first.bind(Some(1));
        let mut second = crate::launchreg::claim(Some("fp-bind-second"), Some(APP), false, None);
        second.bind(Some(2));
        let lease = open(
            LeaseRequest {
                bindings: first.bindings(),
                ..req(APP, DetectSpec::default(), false)
            },
            Box::new(|| {}),
        );
        assert_eq!(lease.shared().bindings, Some(1));
        first.launched();
        drop(first);
        let back = crate::launchreg::claim(Some("fp-bind-first"), Some(APP), false, None);
        assert!(!back.must_spawn(), "the reconnect adopts the first launch");
        assert_eq!(back.bindings(), Some(1));
        back.abandon();
        second.abandon();
    }

    /// No owner reaches every launch; a device reaches its own, never an anonymous one.
    #[test]
    fn launched_by_is_the_launching_device() {
        assert!(launched_by(None, None));
        assert!(launched_by(Some("fp"), None));
        assert!(launched_by(Some("ab12"), Some("AB12")));
        assert!(!launched_by(Some("ab12"), Some("cd34")));
        assert!(!launched_by(None, Some("ab12")));
    }

    /// Quick successful child exit is a hand-off, not the game exiting.
    /// Spec matches nothing so the game never appears.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_launcher_that_hands_off_and_exits_is_not_the_game_exiting() {
        use std::sync::atomic::AtomicUsize;

        static EXITS: AtomicUsize = AtomicUsize::new(0);
        EXITS.store(0, Ordering::SeqCst);
        // PATH, not `/bin/true`: NixOS has only `/bin/sh` in `/bin`.
        let child = std::process::Command::new("true")
            .spawn()
            .expect("spawn the fake launcher");
        let lease = open(
            LeaseRequest {
                game: GameRef {
                    id: Some("steam:999001".into()),
                    store: Some("steam".into()),
                    title: "Handoff".into(),
                },
                client: "test".into(),
                fingerprint: None,
                preset: None,
                plane: crate::events::Plane::Native,
                profile: None,
                // Real signal nothing will match: the game never shows up.
                spec: DetectSpec::steam(999_001),
                nested: false,
                scope_pid: None,
                #[cfg(target_os = "linux")]
                gamescope: None,
                launcher: false,
                child: Some((child, false)),
                spawned: None,
                started_at: None,
                launch_stamp: None,
                procs: None,
                #[cfg(target_os = "linux")]
                workspace: None,
                window: None,
                outcome: None,
                bindings: None,
            },
            Box::new(|| {
                EXITS.fetch_add(1, Ordering::SeqCst);
            }),
        );
        // Past SHIM_WINDOW + EXIT_CONFIRM: longer than a false exit took.
        std::thread::sleep(SHIM_WINDOW + EXIT_CONFIRM + Duration::from_secs(2));
        assert_eq!(
            EXITS.load(Ordering::SeqCst),
            0,
            "a launcher handing off must not end the session"
        );
        assert_ne!(
            lease.shared().state(),
            GameState::Exited,
            "the game never ran, so it cannot have exited"
        );
    }

    /// Pid, no `Child`, empty spec: still [`LeaseKind::Child`].
    /// Windows `CreateProcessAsUserW` shape, driven on Linux.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_pid_only_launch_is_tracked_like_a_child() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn the fake game");
        let pid = child.id();
        let lease = open(
            LeaseRequest {
                spawned: Some(pid),
                // Empty spec: nothing to recognize the game by.
                spec: DetectSpec::default(),
                launch_stamp: launch_clock(),
                ..req("custom:pid-only", DetectSpec::default(), false)
            },
            Box::new(|| {}),
        );
        assert!(
            matches!(lease.shared().kind(), LeaseKind::Child),
            "a pid we spawned is our own child, whatever the spec says"
        );
        assert!(
            lease.shared().is_trackable(),
            "and therefore endable — `POST /game/end` had no pid to signal before this"
        );
        drop(lease);
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Pid-only launch: process death is the game exiting.
    ///
    /// Fixture must outlive [`SHIM_WINDOW`]; shorter is a hand-off. Ignored:
    /// shim window plus [`EXIT_CONFIRM`], ~12 s.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "drives a real process for ~12s (shim window + exit confirmation)"]
    fn a_pid_only_launch_reports_its_exit() {
        use std::sync::atomic::AtomicUsize;

        // Reap on another thread: a zombie keeps `/proc/<pid>` and looks alive.
        let mut child = std::process::Command::new("sleep")
            .arg("8")
            .spawn()
            .expect("spawn the fake game");
        let pid = child.id();
        std::thread::spawn(move || {
            let _ = child.wait();
        });

        static PID_EXITS: AtomicUsize = AtomicUsize::new(0);
        PID_EXITS.store(0, Ordering::SeqCst);
        let lease = open(
            LeaseRequest {
                spawned: Some(pid),
                spec: DetectSpec::default(),
                launch_stamp: launch_clock(),
                ..req("custom:pid-only-exit", DetectSpec::default(), false)
            },
            Box::new(|| {
                PID_EXITS.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let shared = lease.shared();

        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline && shared.state() != GameState::Exited {
            std::thread::sleep(Duration::from_millis(250));
        }
        assert_eq!(shared.state(), GameState::Exited, "the game should be gone");
        assert_eq!(
            PID_EXITS.load(Ordering::SeqCst),
            1,
            "the player quitting must end the session exactly once"
        );
    }

    /// A process that outlives [`SHIM_WINDOW`] is the game, counted from when the host started
    /// it. The launch's synced write sits between that start and [`open`] and takes seconds on
    /// a busy disk: a lease opened 4 s after its start reads running 1 s later, one with no
    /// start instant after the whole window.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_launchs_shim_window_counts_from_its_start_not_from_its_lease() {
        let started = Instant::now()
            .checked_sub(Duration::from_secs(4))
            .expect("a clock more than 4 s old");
        let mut games: Vec<_> = (0..2)
            .map(|_| {
                std::process::Command::new("sleep")
                    .arg("30")
                    .spawn()
                    .expect("spawn the fake game")
            })
            .collect();
        let lease_of = |game: &std::process::Child, id: &str, started_at| {
            open(
                LeaseRequest {
                    spawned: Some(game.id()),
                    started_at,
                    launch_stamp: launch_clock(),
                    ..req(id, DetectSpec::default(), false)
                },
                Box::new(|| {}),
            )
        };
        let counted = lease_of(&games[0], "custom:clock-from-start", Some(started));
        let own = lease_of(&games[1], "custom:clock-from-lease", None);
        let runs_within = |lease: &GameLease, within: Duration| {
            let deadline = Instant::now() + within;
            while Instant::now() < deadline && lease.shared().state() != GameState::Running {
                std::thread::sleep(Duration::from_millis(100));
            }
            lease.shared().state() == GameState::Running
        };

        assert!(
            runs_within(&counted, Duration::from_secs(3)),
            "4 s of the window is behind a lease whose process started 4 s ago"
        );
        assert_ne!(
            own.shared().state(),
            GameState::Running,
            "a lease with no start instant counts from its own open"
        );
        assert!(
            runs_within(&own, SHIM_WINDOW + Duration::from_secs(3)),
            "a process that outlives the shim window is the game"
        );
        drop((counted, own));
        for game in &mut games {
            let _ = game.kill();
            let _ = game.wait();
        }
    }

    /// A reconnect to a game an earlier session saw up reads running at once. A launch nobody has
    /// seen up waits the shim window out, though its record names the process already.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_recorded_game_is_running_without_the_shim_window() {
        // This process stands in for the game. Neither lease is ever told to end it.
        let exe = std::env::current_exe().expect("the test's own path");
        let me = crate::procscan::resolve(std::process::id()).expect("this process is up");
        let opened = Instant::now();
        let lease_of = |id: &str, seen_up: bool| {
            let claim = crate::launchreg::claim(Some("fp-recorded"), Some(id), false, None);
            let procs = claim.procs().expect("a recordable launch");
            *procs.lock().unwrap() = vec![me];
            if seen_up {
                crate::launchreg::up(&procs);
            }
            let spec = DetectSpec {
                exe: Some(exe.clone()),
                ..Default::default()
            };
            let mut r = req("", spec, false);
            r.game.id = None; // No title, so no play time is written.
            r.procs = Some(procs);
            (open(r, Box::new(|| {})), claim)
        };
        let (resumed, resumed_claim) = lease_of("steam:152", true);
        let (fresh, fresh_claim) = lease_of("steam:153", false);
        assert!(matches!(resumed.shared().kind(), LeaseKind::Matched));
        while resumed.shared().state() != GameState::Running && opened.elapsed() < SHIM_WINDOW {
            std::thread::sleep(Duration::from_millis(50));
        }
        let (up, other) = (resumed.shared().state(), fresh.shared().state());
        let took = opened.elapsed();
        assert_eq!(up, GameState::Running, "an earlier session saw it run");
        assert!(took < SHIM_WINDOW, "took {took:?}");
        assert_eq!(other, GameState::Launching, "nobody saw this one run yet");
        // Process-global registry; leave it as we found it.
        resumed_claim.abandon();
        fresh_claim.abandon();
    }

    /// A game left behind says on its row whether a session has seen it up, whichever row stands
    /// for it. A later session that ends before it has looked doesn't take that back; a new
    /// launch does.
    #[test]
    fn a_game_left_behind_says_whether_it_was_still_starting() {
        let (fp, id) = ("fp-left-starting", "steam:147");
        let row = |state: &str| {
            let mut all = crate::session_status::games().into_iter();
            all.find(|g| g.app_id.as_deref() == Some(id) && g.state == state)
                .map(|g| g.awaiting_window)
        };
        let me = crate::procscan::resolve(std::process::id()).expect("this process is up");
        for (state, starting, relaunch) in [
            (GameState::Launching, true, false),
            (GameState::Window, false, false),
            (GameState::Launching, false, false),
            (GameState::Launching, true, true),
        ] {
            if relaunch {
                // A launch the host is ending is never adopted: the next claim starts over.
                let old = crate::launchreg::claim(Some(fp), Some(id), false, launch_clock());
                crate::launchreg::ending(&old.procs().expect("a recordable launch"));
            }
            let claim = crate::launchreg::claim(Some(fp), Some(id), false, launch_clock());
            claim.launched();
            let procs = claim.procs().expect("a recordable launch");
            *procs.lock().unwrap() = vec![me];
            let lease = open(
                LeaseRequest {
                    procs: Some(procs),
                    ..req(id, DetectSpec::steam(147), false)
                },
                Box::new(|| {}),
            );
            lease.shared().set_state(state);
            arm_grace(lease.shared(), Some(fp.into()), Duration::from_secs(300));
            assert_eq!(row("grace"), Some(starting), "{state:?}");
            assert_eq!(readopt(Some(fp), Some(id)).len(), 1);
            let quit = Arc::new(AtomicBool::new(false));
            drop(SessionGuard::new(
                lease,
                quit.into(),
                Some(fp.into()),
                Some(claim),
            ));
            // A box set to end left games has just armed a grace of its own.
            readopt(Some(fp), Some(id));
            assert_eq!(row("detached"), Some(starting), "{state:?}");
        }
        // Process-global registry; leave it as we found it.
        crate::launchreg::claim(Some(fp), Some(id), false, launch_clock()).abandon();
    }

    /// A client closes a failed connect with the quit code. That quit stops the game its
    /// session launched and leaves one the session's claim adopted. A quit that is sure stops
    /// an adopted game too.
    #[test]
    fn a_quit_that_is_not_sure_leaves_an_adopted_game() {
        let (fp, id) = ("fp-unsure-quit", "steam:157");
        let me = crate::procscan::resolve(std::process::id()).expect("this process is up");
        let flag = |on| Arc::new(AtomicBool::new(on));
        for (adopts, sure, stops) in [
            (false, false, true),
            (true, false, false),
            (true, true, true),
        ] {
            let claim = crate::launchreg::claim(Some(fp), Some(id), false, launch_clock());
            assert_eq!(claim.adopted().is_some(), adopts, "{adopts} {sure}");
            claim.launched();
            let procs = claim.procs().expect("a recordable launch");
            *procs.lock().unwrap() = vec![me];
            let lease = open(
                LeaseRequest {
                    procs: Some(procs),
                    ..req(id, DetectSpec::steam(157), false)
                },
                Box::new(|| {}),
            );
            let quit = flag(true);
            let flags = crate::vdisplay::QuitFlag::new(quit.clone(), flag(sure));
            let guard = SessionGuard::new(lease, flags, Some(fp.into()), Some(claim));
            assert_eq!(guard.stops_game(), stops, "{adopts} {sure}");
            // The game is this test's process: the guard drops as a lost link.
            quit.store(false, Ordering::SeqCst);
            drop(guard);
            // A box set to end left games has just armed a grace of its own.
            readopt(Some(fp), Some(id));
        }
        // Process-global registry; leave it as we found it.
        crate::launchreg::claim(Some(fp), Some(id), false, launch_clock()).abandon();
    }

    /// A running game whose window is still to come is not up yet. Its window makes it up.
    #[test]
    fn a_game_waiting_for_its_window_is_not_up() {
        let id = "steam:149";
        let claim = crate::launchreg::claim(Some("fp-window-wait"), Some(id), false, None);
        let lease = open(
            LeaseRequest {
                procs: claim.procs(),
                ..req(id, DetectSpec::steam(149), false)
            },
            Box::new(|| {}),
        );
        let shared = lease.shared();
        shared.awaiting_window.store(true, Ordering::Relaxed);
        shared.set_state(GameState::Running);
        assert!(!shared.was_up(), "running, its window still to come");
        assert!(shared.still_starting());
        shared.set_state(GameState::Window);
        assert!(shared.was_up(), "its window is up");
        // Process-global registry; leave it as we found it.
        claim.abandon();
    }

    /// Pid-only hand-off with empty spec must not end the session.
    ///
    /// Forwarder dies inside [`SHIM_WINDOW`]; that is not the game. Ignored:
    /// must outlive shim + [`EXIT_CONFIRM`].
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "drives a real process for ~10s (shim window + exit confirmation)"]
    fn a_pid_only_handoff_with_no_signals_never_ends_the_session() {
        use std::sync::atomic::AtomicUsize;

        // Reap on another thread: a zombie looks alive.
        let mut child = std::process::Command::new("sleep")
            .arg("1")
            .spawn()
            .expect("spawn the fake forwarder");
        let pid = child.id();
        std::thread::spawn(move || {
            let _ = child.wait();
        });

        static HANDOFF_EXITS: AtomicUsize = AtomicUsize::new(0);
        HANDOFF_EXITS.store(0, Ordering::SeqCst);
        let lease = open(
            LeaseRequest {
                spawned: Some(pid),
                spec: DetectSpec::default(),
                launch_stamp: launch_clock(),
                ..req("playnite:handoff", DetectSpec::default(), false)
            },
            Box::new(|| {
                HANDOFF_EXITS.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let shared = lease.shared();

        std::thread::sleep(SHIM_WINDOW + EXIT_CONFIRM + Duration::from_secs(2));
        assert_eq!(
            HANDOFF_EXITS.load(Ordering::SeqCst),
            0,
            "a launch command handing off must not end the session — this is the field report"
        );
        // Untracked, not Launching or Running: nothing is watching.
        assert_eq!(
            shared.state(),
            GameState::Untracked,
            "nothing is watching this title any more, and the row has to say so"
        );
    }

    /// A matched tree that dies inside [`SHIM_WINDOW`] must not arm the
    /// exit watch. Covers pre-launch jobs that share the game's signals.
    /// Ignored: shim + [`EXIT_CONFIRM`], ~11 s.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "drives a real process for ~11s (shim window + exit confirmation)"]
    fn a_pre_launch_tree_that_exits_never_ends_the_session() {
        use std::sync::atomic::AtomicUsize;

        // Must be named `sleep`: coreutils dispatches on argv[0]; any other
        // name exits instantly (same trap as [`crate::procscan`]).
        let td = tempfile::tempdir().expect("tempdir");
        let stand_in = td.path().join("sleep");
        std::fs::copy("/bin/sleep", &stand_in).expect("copy a stand-in pre-launch binary");
        let launch_stamp = launch_clock();

        // Shorter than SHIM_WINDOW: a pre-launch job.
        let mut child = std::process::Command::new(&stand_in)
            .arg("3")
            .spawn()
            .expect("spawn the fake pre-launch tree");
        // Reap on another thread: a zombie looks alive.
        std::thread::spawn(move || {
            let _ = child.wait();
        });

        static PRE_EXITS: AtomicUsize = AtomicUsize::new(0);
        PRE_EXITS.store(0, Ordering::SeqCst);
        let lease = open(
            LeaseRequest {
                launch_stamp,
                // Scan is the only signal: child already handed off and left.
                ..req("steam:pre-launch", DetectSpec::dir(td.path()), false)
            },
            Box::new(|| {
                PRE_EXITS.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let shared = lease.shared();
        assert!(matches!(shared.kind(), LeaseKind::Matched));

        std::thread::sleep(SHIM_WINDOW + EXIT_CONFIRM + Duration::from_secs(3));
        assert_eq!(
            PRE_EXITS.load(Ordering::SeqCst),
            0,
            "a tree that ran before the game must not end the session when it exits — this is the \
             field report"
        );
        assert_ne!(
            shared.state(),
            GameState::Exited,
            "the game never started, so nothing of it can have exited"
        );
    }

    /// Child lease: running, then one exit. Ignored: outlives [`SHIM_WINDOW`]
    /// plus [`EXIT_CONFIRM`], ~12 s.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "drives a real process for ~12s (shim window + exit confirmation)"]
    fn a_real_child_is_tracked_from_running_to_exited() {
        use std::os::unix::process::CommandExt;
        use std::sync::atomic::AtomicUsize;

        let td = tempfile::tempdir().expect("tempdir");
        let script = td.path().join("game.sh");
        std::fs::write(&script, "#!/bin/sh\nexec sleep 30\n").unwrap();
        let launch_stamp = launch_clock();
        let child = std::process::Command::new("/bin/sh")
            .arg(&script)
            .process_group(0)
            .spawn()
            .expect("spawn the fake game");

        static EXITS: AtomicUsize = AtomicUsize::new(0);
        EXITS.store(0, Ordering::SeqCst);
        let lease = open(
            LeaseRequest {
                game: GameRef {
                    id: Some("custom:live".into()),
                    store: Some("custom".into()),
                    title: "Live Child".into(),
                },
                client: "test".into(),
                fingerprint: None,
                preset: None,
                plane: crate::events::Plane::Native,
                profile: None,
                spec: DetectSpec::dir(td.path()),
                nested: false,
                scope_pid: None,
                #[cfg(target_os = "linux")]
                gamescope: None,
                launcher: false,
                child: Some((child, true)),
                spawned: None,
                started_at: None,
                launch_stamp,
                procs: None,
                #[cfg(target_os = "linux")]
                workspace: None,
                window: None,
                outcome: None,
                bindings: None,
            },
            Box::new(|| {
                EXITS.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let shared = lease.shared();
        assert!(matches!(shared.kind(), LeaseKind::Child));

        // `exec` leaves the install dir, so the child is the only signal;
        // the shim window therefore gates it. Waiting it out is the point.
        std::thread::sleep(SHIM_WINDOW + Duration::from_millis(1_500));
        assert_eq!(
            shared.state(),
            GameState::Running,
            "a child that outlives the shim window IS the game"
        );
        assert_eq!(EXITS.load(Ordering::SeqCst), 0, "nothing has exited yet");

        terminate(shared.clone(), "test asked");

        // `sleep` dies on SIGTERM; watcher then confirms gone.
        let deadline = Instant::now() + TERM_GRACE + EXIT_CONFIRM + Duration::from_secs(4);
        while Instant::now() < deadline && shared.state() != GameState::Exited {
            std::thread::sleep(Duration::from_millis(250));
        }
        assert_eq!(shared.state(), GameState::Exited, "the game should be gone");
        // Host-requested end must not fire the session-ending action.
        assert_eq!(
            EXITS.load(Ordering::SeqCst),
            0,
            "a host-requested end must not fire the session-ending action"
        );
    }

    /// Matcher platforms must have a launch stamp. `None` silently disables
    /// the floor ([`crate::procscan::Scanner::find`]).
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    #[test]
    fn a_launch_always_gets_a_reference_instant_to_adopt_against() {
        assert!(
            launch_clock().is_some(),
            "no launch reference on a platform that matches processes — every pre-existing \
             instance of a title would be adoptable, and endable"
        );
    }

    #[test]
    fn state_strings_are_stable() {
        // Wire strings; renaming one is a protocol change.
        assert_eq!(GameState::Launching.as_str(), "launching");
        assert_eq!(GameState::Running.as_str(), "running");
        assert_eq!(GameState::Exited.as_str(), "exited");
        assert_eq!(GameState::Untracked.as_str(), "untracked");
        assert_eq!(GameState::from_u8(1), GameState::Running);
        assert_eq!(GameState::Window.as_str(), "window");
        assert_eq!(GameState::from_u8(3), GameState::Untracked);
        assert_eq!(GameState::from_u8(4), GameState::Window);
        assert_eq!(GameState::from_u8(99), GameState::Launching);
    }

    /// A toplevel fixture; only the fields the matcher reads matter.
    #[cfg(target_os = "linux")]
    fn win(pid: Option<u32>, app_id: &str) -> crate::vdisplay::Toplevel {
        crate::vdisplay::Toplevel {
            id: "0x1".into(),
            title: "t".into(),
            app_id: app_id.into(),
            pid,
            focused: false,
            fullscreen: false,
            workspace: "1".into(),
            output: "PF-1".into(),
        }
    }

    /// The launcher that opens before the game is not the game's window: its
    /// pid is not in the lease's, and its class is Steam's, not the appid's.
    /// This is the whole point of the stage — landing on Steam's own window
    /// would fire `game.window` while the game is still building a prefix.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_launchers_window_is_never_mistaken_for_the_games() {
        let live = [4242];
        let spec = crate::library::DetectSpec::steam(570);
        // The game: its pid was adopted by the scan.
        assert!(is_game_window(
            &win(Some(4242), "steam_app_570"),
            &live,
            &spec
        ));
        // Steam itself: live pid, but not one of ours.
        assert!(!is_game_window(&win(Some(99), "steam"), &live, &spec));
        // The game, on a pid the scan never adopted: the appid class carries it.
        assert!(is_game_window(
            &win(Some(77), "steam_app_570"),
            &live,
            &spec
        ));
        // A different game's window, same launcher.
        assert!(!is_game_window(
            &win(Some(78), "steam_app_1234"),
            &live,
            &spec
        ));
        // A window with no pid and no class we know is nobody's.
        assert!(!is_game_window(&win(None, ""), &live, &spec));
    }

    /// The operator-typed name matches the way `procscan` matches it, and an
    /// empty `process_name` must never match every window on the desk.
    #[test]
    #[cfg(target_os = "linux")]
    fn the_typed_process_name_matches_a_class_without_matching_everything() {
        let spec = crate::library::DetectSpec {
            process_name: Some("Celeste.exe".into()),
            ..Default::default()
        };
        assert!(is_game_window(&win(Some(5), "celeste"), &[], &spec));
        assert!(!is_game_window(&win(Some(5), "steam"), &[], &spec));
        let blank = crate::library::DetectSpec {
            process_name: Some(String::new()),
            ..Default::default()
        };
        assert!(!is_game_window(&win(Some(5), ""), &[], &blank));
    }

    /// Empty spec must report Untracked, never Running.
    #[test]
    fn a_lease_with_nothing_to_watch_says_so_instead_of_claiming_to_run() {
        let lease = open(
            req("custom:no-signals", DetectSpec::default(), false),
            Box::new(|| {}),
        );
        assert!(!lease.shared().is_trackable());
        assert_eq!(
            lease.shared().state(),
            GameState::Untracked,
            "an unwatchable lease must not report `running`"
        );
    }

    /// Nested with empty spec still reports Running: gamescope node-death
    /// watches it. Must not collapse into Untracked.
    #[test]
    fn a_nested_lease_still_reports_running_because_something_else_watches_it() {
        let lease = open(
            req("steam:nested-no-signals", DetectSpec::default(), true),
            Box::new(|| {}),
        );
        assert_eq!(lease.shared().state(), GameState::Running);
    }

    /// The ladder reaps the child it ended. Unreaped, a zombie answers signal 0, so the
    /// ladder would wait out the whole grace.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_term_ladder_reaps_the_child() {
        let child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        let pid = child.id();
        let mut r = req("custom:reap", DetectSpec::default(), false);
        r.child = Some((child, false));
        let lease = open(r, Box::new(|| {}));
        let shared = lease.shared();
        drop(lease); // the session left; the watcher hands the child to a waiter
        let started = Instant::now();
        terminate::terminate_blocking(&shared, false, "test asked");
        assert!(
            started.elapsed() < TERM_GRACE,
            "sleep dies on SIGTERM; no grace to wait out"
        );
        let mut status = 0;
        // SAFETY: probing our own dead child with WNOHANG; ECHILD (reaped) is the pass.
        let r = unsafe { libc::waitpid(pid as i32, &mut status, libc::WNOHANG) };
        assert_eq!(r, -1, "the child must have been reaped");
    }

    /// The waiter that reaps a child after the session left also clears the lease's copy: the
    /// pid is free from then on, and the end-game ladder would signal whoever got it next.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_reaped_after_the_session_left_is_forgotten() {
        let child = std::process::Command::new("sleep")
            .arg("1")
            .spawn()
            .expect("spawn sleep");
        let lease = open(
            req("custom:forget", DetectSpec::default(), false),
            Box::new(|| {}),
        );
        let shared = lease.shared();
        *shared.child.lock().unwrap() = Some(OwnedChild {
            pid: child.id(),
            group_leader: false,
        });
        reap_later(Some(child), &shared);
        assert!(shared.owned_child().is_some(), "still running, still ours");
        let deadline = Instant::now() + Duration::from_secs(5);
        while shared.owned_child().is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            shared.owned_child().is_none(),
            "a reaped pid must not stay on the lease"
        );
    }

    /// A Steam title is launched with `steam steam://rungameid/…`, and with Steam not already
    /// up that process becomes the Steam client. Sweeping its subtree would make every Steam
    /// window the game's, ending the hold on the library window rather than on the game.
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn the_launcher_the_host_started_is_not_the_game_when_the_entry_names_one() {
        let live = [crate::procscan::ProcRef {
            pid: 4242,
            start: 0,
        }];
        let named = window_roots(&DetectSpec::steam(570), &live, Some(88), Some(99), None);
        assert_eq!(
            named,
            vec![4242],
            "the entry says which process is the game; the launcher's is not it"
        );
        // Nothing to match on: the command the host ran is the only handle there is.
        let bare = window_roots(&DetectSpec::default(), &live, Some(88), Some(99), None);
        assert_eq!(bare, vec![4242, 88, 99]);
    }

    /// A `playnite://` title with no detect hint: the matcher finds nothing and the hand-off's
    /// pid is not tracked, so the provider's pid is the only way to its window.
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn the_reported_pid_roots_the_window_search() {
        let handoff = window_roots(&DetectSpec::default(), &[], None, None, Some(21056));
        assert_eq!(handoff, vec![21056]);
        let live = [crate::procscan::ProcRef {
            pid: 4242,
            start: 0,
        }];
        let both = window_roots(&DetectSpec::steam(570), &live, None, None, Some(4242));
        assert_eq!(
            both,
            vec![4242],
            "a pid both matched and reported is one root"
        );
    }
}
