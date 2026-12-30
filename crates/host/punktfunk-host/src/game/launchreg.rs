//! What this host launched, for whom, and when.
//!
//! A reconnecting client re-sends `Hello::launch` verbatim. The host
//! must notice: `gog:`/`custom:` would spawn a second copy, and a fresh
//! [`crate::gamelease::launch_clock`] would put the original process outside
//! [`crate::procscan::START_SLACK_SECS`], so the session never sees the exit.
//!
//! Identity is [`key_for`]. Liveness re-verifies adopted processes only
//! ([`Liveness`]), never a [`crate::library::DetectSpec`] scan — that would
//! adopt a copy the player started (procscan rule 1; on Windows the host
//! is SYSTEM). Separate from [`crate::gamelease::arm_grace`]: that is
//! policy and empty on default `Keep`; this is a record of every launch.
//!
//! See `design/session-game-lifetime.md`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Covers teardown-and-redial while the launcher is still starting the
/// game (codec fallback is seconds; crash-restart is tens). Once
/// [`Liveness`] has an opinion this window is unused; confirmed-gone
/// relaunches immediately. Too long: the player asked and did not get it.
/// [`crate::gamelease`] looks for a game whose session left for as long.
pub(crate) const IN_FLIGHT_WINDOW: Duration = Duration::from_secs(90);

/// Bound so the registry cannot grow across a long host uptime. Idle
/// this long, a still-running game is started again, except in a compositor of its own.
const MAX_RECORD_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Processes this launch's watcher adopted. Survives the session so the
/// record can still ask "is *our* launch up?". Re-verified through
/// [`crate::procscan::Scanner::alive`] (pid reuse is rule 2); never
/// re-scanned by spec (rule 1 — module docs).
pub type LiveProcs = Arc<Mutex<Vec<crate::procscan::ProcRef>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Liveness {
    /// An adopted process is still the same live process (not a recycled pid).
    Running,
    Gone,
    /// No adopted processes (game not up yet, or a launcher handed off to one
    /// nothing recognizes), or no matcher (macOS). A reconnect inside
    /// [`IN_FLIGHT_WINDOW`] then skips a second copy and also skips
    /// game-exit detection.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Spawn, and adopt against this session's freshly minted stamp.
    Spawn,
    /// Do not spawn. Adopt against the original launch's stamp so the
    /// lease can still see that game's exit.
    Adopt,
}

/// Who a launch belongs to. Both halves are required — see [`key_for`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    fingerprint: String,
    game_id: String,
}

/// Identity half of the match: (client, title). `None` = not recordable,
/// so the launch is started, not reclaimed.
///
/// Both sides required. No fingerprint (TOFU / `--open` / GameStream)
/// would let any anonymous client reclaim any other anonymous launch —
/// on Linux the second client gets an empty display. No library id
/// (`apps.json` command) would share one `None` and reclaim each other.
/// Same conservatism as [`crate::gamelease::readopt`].
pub fn key_for(fingerprint: Option<&str>, game_id: Option<&str>) -> Option<Key> {
    Some(Key {
        fingerprint: fingerprint?.to_string(),
        game_id: game_id?.to_string(),
    })
}

impl Key {
    /// Same 12-char prefix as `client_label`, so launch lines match session lines.
    fn short_client(&self) -> &str {
        self.fingerprint.get(..12).unwrap_or(&self.fingerprint)
    }
}

struct Record {
    key: Key,
    /// [`crate::gamelease::launch_clock`] taken immediately before spawn.
    /// `None` means this platform has no process-start clock, never "failed
    /// to inherit" — that path is [`Plan::Spawn`] with a fresh stamp.
    stamp: Option<f64>,
    procs: LiveProcs,
    /// Set only after spawn succeeded. An un-launched record is never matched.
    launched: bool,
    /// Live sessions holding this record. A count, not a flag: teardown and
    /// the next launch overlap, and the old release must not zero the new hold.
    holders: u32,
    /// When the last holder let go. `None` while held.
    released_at: Option<Instant>,
    /// Newest claim id on this record. An older session compares to learn
    /// its game now belongs to somebody else ([`Claim::superseded`]).
    claim: u64,
    /// The host is ending this launch's game ([`ending`]). Held until
    /// [`ended`] or a newer claim; meanwhile a claim spawns, never adopts.
    ending: bool,
    /// Workspace the streamed head gave this launch. Kept on the record, not
    /// on the session: a reconnect focuses the game's workspace rather than
    /// claiming a second one. `None` until a placed launch reports it.
    workspace: Option<i64>,
    /// Newest watcher of this launch's game ([`take_watch`]).
    watch: u64,
    /// How [`detached`] names this launch once no session holds it. Set by
    /// [`Claim::describe`]; the game id stands in until then.
    about: Option<(crate::gamelease::GameRef, crate::events::Plane)>,
    /// Id of the profile the launch plays as, for [`take_over`]. Set by [`Claim::describe`].
    profile: Option<String>,
    /// A session of this launch has seen its game up ([`up`]).
    up: bool,
    /// The emulator bindings this launch's prepare wrote ([`Claim::bind`]).
    bindings: Option<u64>,
    /// The compositor the session spawned for this launch ([`Claim::nested_in`]). The game
    /// goes down with it.
    compositor: Option<crate::procscan::ProcRef>,
    /// `compositor` was started around this launch and ends with it.
    ends_compositor: bool,
}

impl Record {
    fn new(key: Key, stamp: Option<f64>, claim: u64) -> Self {
        Self {
            key,
            stamp,
            // Fresh slot: the previous launch's dead procs must not be inherited,
            // and that lease may still be writing the old handle.
            procs: Arc::new(Mutex::new(Vec::new())),
            launched: false,
            holders: 1,
            released_at: None,
            claim,
            ending: false,
            workspace: None,
            watch: 0,
            about: None,
            profile: None,
            up: false,
            bindings: None,
            compositor: None,
            ends_compositor: false,
        }
    }
}

/// Pure: caller supplies liveness, clock, and window. Identity is the
/// record's key ([`key_for`]), not checked here. Liveness wins when it
/// has an opinion; [`Liveness::Unknown`] falls through to a live holder
/// (teardown overlapping redial) or [`IN_FLIGHT_WINDOW`]. A launch the
/// host is ending ([`ending`]) never covers: its process is on the way out.
fn covers(rec: &Record, live: Liveness, now: Instant, window: Duration) -> bool {
    // Never launched: nothing to reclaim, and inheriting the stamp would
    // filter out every process (none started after it).
    if !rec.launched || rec.ending {
        return false;
    }
    match live {
        Liveness::Running => true,
        Liveness::Gone => false,
        Liveness::Unknown => {
            rec.holders > 0
                || rec
                    .released_at
                    .is_some_and(|t| now.saturating_duration_since(t) <= window)
        }
    }
}

/// [`liveness`] as a claim reads it: a launch whose compositor is gone is [`Liveness::Gone`],
/// whatever its processes say, because a new gamescope runs the launch command itself. One with
/// no process to go by runs for as long as the compositor started around it. The end paths read
/// the compositor only as [`own_screen`].
fn claim_liveness(rec: &Record) -> Liveness {
    if compositor_gone(rec) {
        return Liveness::Gone;
    }
    match liveness(rec) {
        Liveness::Unknown if rec.ends_compositor => Liveness::Running,
        live => live,
    }
}

fn compositor_gone(rec: &Record) -> bool {
    (rec.compositor).is_some_and(|c| alive_count(&[c]) == Some(0))
}

/// The compositor to close to end `rec`, a launch with no process to go by: the one started
/// around it, while that is up and nothing else needs it. A session that streams it does, and so
/// does every other launch there not known to be gone, one the host is ending included.
fn own_screen(recs: &[Record], rec: &Record) -> Option<crate::procscan::ProcRef> {
    let own = (rec.compositor).filter(|_| rec.ends_compositor)?;
    if liveness(rec) != Liveness::Unknown || compositor_gone(rec) || streams(own.pid) {
        return None;
    }
    let other = |r: &&Record| r.launched && !Arc::ptr_eq(&r.procs, &rec.procs);
    let mut there = (recs.iter().filter(other)).filter(|r| r.compositor == Some(own));
    there
        .all(|r| claim_liveness(r) == Liveness::Gone)
        .then_some(own)
}

/// A session uses the display of the compositor process `pid`.
fn streams(pid: u32) -> bool {
    display_state(pid).is_some_and(|s| s == "active")
}

/// The pool still has the display of the compositor process `pid`, in use or kept.
#[cfg(target_os = "linux")]
pub fn pooled(pid: u32) -> bool {
    display_state(pid).is_some()
}

/// The state of the pooled display of the compositor process `pid`
/// ([`crate::vdisplay::registry::DisplayInfo::state`]). `None` once the pool has let it go.
fn display_state(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        use crate::vdisplay::registry::{compositor_pid_for, snapshot};
        (snapshot().displays.into_iter())
            .find(|d| compositor_pid_for(d.slot) == Some(pid))
            .map(|d| d.state)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

/// A game that comes up now is this launch's: nobody has ended or replaced the launch, the
/// compositor it runs in is there, and no other device has launched the title since.
pub fn can_start(procs: &LiveProcs) -> bool {
    let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = recs.iter().find(|r| Arc::ptr_eq(&r.procs, procs)) else {
        return false;
    };
    let later = |o: &Record| o.launched && o.claim > r.claim && o.key.game_id == r.key.game_id;
    r.launched && !r.ending && !compositor_gone(r) && !recs.iter().any(later)
}

/// The compositor the session spawned for this launch is gone, and the game with it.
pub fn lost_compositor(procs: &LiveProcs) -> bool {
    let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    (recs.iter()).any(|r| Arc::ptr_eq(&r.procs, procs) && compositor_gone(r))
}

/// Make the caller this launch's watcher, in place of an earlier session's. `None` with no
/// record: nobody can take that launch over.
pub fn take_watch(procs: &LiveProcs) -> Option<u64> {
    let mut recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    let r = recs.iter_mut().find(|r| Arc::ptr_eq(&r.procs, procs))?;
    r.watch += 1;
    Some(r.watch)
}

/// Watcher `watch` still speaks for this launch: no later session watches it, the title was not
/// started afresh, and the host is not ending the game, which reports that exit itself. A record
/// [`sweep`] dropped after [`MAX_RECORD_AGE`] has no watcher either.
pub fn keeps_watch(procs: &LiveProcs, watch: u64) -> bool {
    let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    recs.iter()
        .any(|r| Arc::ptr_eq(&r.procs, procs) && r.watch == watch && !r.ending)
}

/// Id of the newest claim any device has on this title, 0 with none. A launch claims its title
/// before `game.launching`, so a higher id than before means one has begun.
pub fn newest_claim(game_id: Option<&str>) -> u64 {
    let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    recs.iter()
        .filter(|r| Some(r.key.game_id.as_str()) == game_id)
        .map(|r| r.claim)
        .max()
        .unwrap_or(0)
}

/// Re-verify the processes this launch adopted. Never a fresh scan — see the module docs.
fn liveness(rec: &Record) -> Liveness {
    let procs = rec.procs.lock().unwrap_or_else(|e| e.into_inner());
    if procs.is_empty() {
        return Liveness::Unknown;
    }
    match alive_count(&procs) {
        Some(0) => Liveness::Gone,
        Some(_) => Liveness::Running,
        None => Liveness::Unknown,
    }
}

/// How many of `procs` are still the same live processes. `None` on a
/// platform with no matcher is "no opinion" — never "gone".
fn alive_count(procs: &[crate::procscan::ProcRef]) -> Option<usize> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    {
        Some(crate::procscan::Scanner::system().alive(procs).len())
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = procs;
        None
    }
}

/// Drop unheld never-launched records and unheld ones idle past
/// [`MAX_RECORD_AGE`], but not one still running in a compositor of its own: the display pool
/// closes that compositor once no record plays in it ([`plays_in`]). Runs under the registry lock
/// on the only path that touches it (a session deciding its launch).
fn sweep(recs: &mut Vec<Record>, now: Instant) {
    recs.retain(|r| {
        if r.holders > 0 {
            return true;
        }
        let idle = r
            .released_at
            .map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        let plays = || r.compositor.is_some() && claim_liveness(r) == Liveness::Running;
        r.launched && (idle < MAX_RECORD_AGE || plays())
    });
}

struct Reg {
    records: Mutex<Vec<Record>>,
    next_claim: AtomicU64,
}

fn reg() -> &'static Reg {
    static REG: OnceLock<Reg> = OnceLock::new();
    REG.get_or_init(|| Reg {
        records: Mutex::new(Vec::new()),
        // 0 is reserved for an unrecorded claim, which must never look current.
        next_claim: AtomicU64::new(1),
    })
}

/// One of this client's earlier launches that is still running — the input to
/// [`crate::session_settings::GameOnNewLaunch::End`].
pub struct StillRunning {
    pub game_id: String,
    /// Last published adopted processes. Caller re-verifies immediately
    /// before signalling so a recycled pid is never hit (rule 2).
    pub procs: Vec<crate::procscan::ProcRef>,
    /// The record's slot, which tells it from the other launches.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux nests"))]
    slot: LiveProcs,
}

/// Other titles this client has running from a host-performed launch.
///
/// Never: another client's game (keyed by cert fingerprint); a game the
/// player started themselves (only host launches are recorded — rule 1);
/// the title being launched now (`keep_game_id`, so relaunch is
/// [`Plan::Adopt`]); anything already gone. Only [`Liveness::Running`]
/// qualifies — `Unknown` does not authorize a signal (no verified pid).
pub fn others_still_running(
    fingerprint: Option<&str>,
    keep_game_id: Option<&str>,
) -> Vec<StillRunning> {
    let Some(fp) = fingerprint else {
        // Anonymous (TOFU / `--open` / GameStream) owns no records and
        // must not reach anyone else's.
        return Vec::new();
    };
    reg()
        .records
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|r| is_other_running(r, fp, keep_game_id, liveness(r)))
        .map(|r| StillRunning {
            game_id: r.key.game_id.clone(),
            procs: r
                .procs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .copied()
                .collect(),
            slot: r.procs.clone(),
        })
        .collect()
}

/// Filter behind [`others_still_running`]. Pure so the four exclusions
/// can be tested without a registry. Caller supplies liveness as in [`covers`].
fn is_other_running(rec: &Record, fp: &str, keep_game_id: Option<&str>, live: Liveness) -> bool {
    rec.key.fingerprint == fp
        && Some(rec.key.game_id.as_str()) != keep_game_id
        && rec.launched
        // `Unknown` is "no opinion" — it does not authorize a signal.
        && live == Liveness::Running
}

/// A launch of any client that a claim would adopt ([`covers`]) runs in the compositor process
/// `pid`, other than those in `ends`. `None` asks about launches into a session the host did not
/// spawn a compositor for.
#[cfg(target_os = "linux")]
pub fn runs_in(pid: Option<u32>, ends: &[StillRunning]) -> bool {
    let now = Instant::now();
    let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    recs.iter()
        .filter(|r| r.compositor.map(|c| c.pid) == pid)
        .filter(|r| !ends.iter().any(|e| Arc::ptr_eq(&e.slot, &r.procs)))
        .any(|r| covers(r, claim_liveness(r), now, IN_FLIGHT_WINDOW))
}

/// A launch of any client is known to run in the compositor process `pid`. Unlike [`runs_in`],
/// one the host has not seen start does not count.
#[cfg(target_os = "linux")]
pub fn plays_in(pid: u32) -> bool {
    let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    (recs.iter())
        .filter(|r| r.launched && !r.ending && r.compositor.is_some_and(|c| c.pid == pid))
        .any(|r| matches!(claim_liveness(r), Liveness::Running))
}

/// The host is ending the game that the compositor process `pid` goes down with.
#[cfg(target_os = "linux")]
pub fn ends_in(pid: u32) -> bool {
    let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    (recs.iter())
        .any(|r| r.ending && r.ends_compositor && r.compositor.is_some_and(|c| c.pid == pid))
}

/// The host is ending this launch's game ([`ending`]).
#[cfg(target_os = "linux")]
pub fn is_ending(procs: &LiveProcs) -> bool {
    let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    (recs.iter()).any(|r| r.ending && Arc::ptr_eq(&r.procs, procs))
}

/// Whether a [`claim`] of the same title by this client would adopt its running copy.
#[cfg(target_os = "linux")]
pub fn adopts(fingerprint: Option<&str>, game_id: Option<&str>, launcher: bool) -> bool {
    let Some(key) = key_for(fingerprint, game_id.filter(|_| !launcher)) else {
        return false;
    };
    let now = Instant::now();
    let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    recs.iter()
        .any(|r| r.key == key && covers(r, claim_liveness(r), now, IN_FLIGHT_WINDOW))
}

/// Workspace of this client's newest launch that a claim would adopt ([`covers`]), for a connect
/// that names no title. `None` for an anonymous client, or with nothing of its up and placed.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux places it"))]
pub fn running_workspace(fingerprint: Option<&str>) -> Option<i64> {
    let fp = fingerprint?;
    let now = Instant::now();
    let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    newest_placed(&recs, fp, |r| {
        covers(r, claim_liveness(r), now, IN_FLIGHT_WINDOW)
    })
}

/// Pure half of [`running_workspace`]: `up` is [`covers`] with liveness supplied.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux places it"))]
fn newest_placed(recs: &[Record], fp: &str, up: impl Fn(&Record) -> bool) -> Option<i64> {
    recs.iter()
        .filter(|r| r.key.fingerprint == fp && up(r))
        .filter_map(|r| Some((r.claim, r.workspace?)))
        .max_by_key(|&(claim, _)| claim)
        .map(|(_, ws)| ws)
}

/// The host is ending this launch's game ([`crate::gamelease::terminate`]).
/// Until [`ended`], a claim on the record spawns instead of adopting a
/// process on its way out. The record is found by its proc slot, which a
/// newer claim replaces, so one already owned by a later session is untouched.
pub fn ending(procs: &LiveProcs) {
    let mut recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = recs.iter_mut().find(|r| Arc::ptr_eq(&r.procs, procs)) {
        r.ending = true;
    }
}

/// The host could not end this launch's game after [`take_detached`] or [`take_left`]: the game
/// runs on, and a claim adopts it again.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux nests"))]
pub fn not_ended(procs: &LiveProcs) {
    let mut recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = recs.iter_mut().find(|r| Arc::ptr_eq(&r.procs, procs)) {
        r.ending = false;
    }
}

/// A session sees this launch's game up. It holds for the launch: a later session can end
/// before it has looked.
pub fn up(procs: &LiveProcs) {
    let mut recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = recs.iter_mut().find(|r| Arc::ptr_eq(&r.procs, procs)) {
        r.up = true;
    }
}

/// Whether a session of this launch has seen its game [`up`].
pub fn was_up(procs: &LiveProcs) -> bool {
    let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    recs.iter().any(|r| r.up && Arc::ptr_eq(&r.procs, procs))
}

/// The launch died on the spot ([`crate::gamelease`]): un-launch the record so
/// the next claim starts the title instead of adopting a corpse. Not a removal
/// — an open [`Claim`] still has to find the record its [`Drop`] decrements.
#[cfg_attr(target_os = "macos", allow(dead_code, reason = "no watcher on macOS"))]
pub fn unlaunched(procs: &LiveProcs) {
    let mut recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = recs.iter_mut().find(|r| Arc::ptr_eq(&r.procs, procs)) {
        r.launched = false;
        r.ending = false;
    }
}

/// The ladder is through: drop the record so the next claim starts the
/// title. Same identity as [`ending`], so a record a newer session took
/// over meanwhile stays that session's. One a live session still holds is
/// un-launched instead, as [`unlaunched`] does: that [`Claim`]'s [`Drop`]
/// finds records by title, and would otherwise decrement a newer one's hold.
pub fn ended(procs: &LiveProcs) {
    let mut recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    recs.retain_mut(|r| {
        if !Arc::ptr_eq(&r.procs, procs) {
            return true;
        }
        if r.holders > 0 {
            r.launched = false;
            r.ending = false;
            return true;
        }
        false
    });
}

/// A host launch still running with no session holding it — what
/// `GameOnSessionEnd::Keep` leaves behind after a stream ends.
pub struct Detached {
    /// The device that launched it; only it may end it from a paired cert.
    pub fingerprint: String,
    pub game: crate::gamelease::GameRef,
    pub plane: crate::events::Plane,
    /// No session saw the game up.
    pub starting: bool,
    /// The record's slot, for [`ended`] once the game is gone.
    pub procs: LiveProcs,
    /// The emulator bindings this launch's prepare wrote, the only ones its end reverts.
    pub bindings: Option<u64>,
    /// The compositor to close, for a launch the host knows no process of.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux nests"))]
    pub screen: Option<crate::procscan::ProcRef>,
}

impl Detached {
    /// Same 12-char label a session row carries.
    pub fn client(&self) -> &str {
        self.fingerprint.get(..12).unwrap_or(&self.fingerprint)
    }
}

/// Launched, unheld, not already ending, and live. `Unknown` never qualifies: it verifies no pid.
fn is_detached(rec: &Record, live: Liveness) -> bool {
    rec.launched && !rec.ending && rec.holders == 0 && live == Liveness::Running
}

/// `owner` = `None` reaches every device's launches; `app` = `None` every title.
fn in_scope(rec: &Record, owner: Option<&str>, app: Option<&str>) -> bool {
    owner.is_none_or(|fp| rec.key.fingerprint.eq_ignore_ascii_case(fp))
        && app.is_none_or(|a| rec.key.game_id == a)
}

/// `rec` as a [`Detached`], where [`is_detached`]. A launch with a screen of its own
/// ([`own_screen`]) is live.
fn detached_view(recs: &[Record], rec: &Record) -> Option<Detached> {
    let screen = own_screen(recs, rec);
    let live = screen.map_or_else(|| liveness(rec), |_| Liveness::Running);
    if !is_detached(rec, live) {
        return None;
    }
    let (game, plane) = rec.about.clone().unwrap_or_else(|| {
        let game = crate::gamelease::GameRef {
            id: Some(rec.key.game_id.clone()),
            store: None,
            title: rec.key.game_id.clone(),
        };
        (game, crate::events::Plane::Native)
    });
    Some(Detached {
        fingerprint: rec.key.fingerprint.clone(),
        game,
        plane,
        starting: !rec.up,
        procs: rec.procs.clone(),
        bindings: rec.bindings,
        screen,
    })
}

/// Every launch [`is_detached`], for the status surface.
pub fn detached() -> Vec<Detached> {
    let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    recs.iter()
        .filter_map(|r| detached_view(&recs, r))
        .collect()
}

/// Mark the detached launches in scope as ending and hand them over to be
/// ended ([`crate::gamelease::end_detached`]). Marked under the lock, so a
/// claim that races the signal spawns instead of adopting a dying process.
pub fn take_detached(owner: Option<&str>, app: Option<&str>) -> Vec<Detached> {
    let mut recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    let mut taken = Vec::new();
    for i in 0..recs.len() {
        if !in_scope(&recs[i], owner, app) {
            continue;
        }
        if let Some(d) = detached_view(&recs, &recs[i]) {
            recs[i].ending = true;
            taken.push(d);
        }
    }
    taken
}

/// [`take_detached`] for the one launch of `procs`, once its session has left and the pool keeps
/// its display. `None` while the pool is closing that display: the game goes with it.
#[cfg(target_os = "linux")]
pub fn take_left(procs: &LiveProcs) -> Option<Detached> {
    let mut recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    let i = recs.iter().position(|r| Arc::ptr_eq(&r.procs, procs))?;
    let kept = |pid| display_state(pid).is_some_and(|s| s != "active");
    if recs[i].compositor.is_some_and(|c| !kept(c.pid)) {
        return None;
    }
    let left = detached_view(&recs, &recs[i])?;
    recs[i].ending = true;
    Some(left)
}

/// Whether a screen left on plane `a` goes to a session of the same profile on `b`. Moonlight's
/// screens are its own, and the desk leaves none.
fn shares_kept_screens(a: crate::events::Plane, b: crate::events::Plane) -> bool {
    use crate::events::Plane::{Gamestream, Native, Web};
    matches!(
        (a, b),
        (Native | Web, Native | Web) | (Gamestream, Gamestream)
    )
}

/// Make the launch another device left running this device's own, so its [`claim`] adopts it.
/// A kept gamescope goes to the next session of its profile, whichever device that is, and Steam
/// refuses to start a game that still runs there. A launch with no gamescope of its own runs in
/// the box's session, the desktop or Game Mode, which any device streams unless its session
/// `nests` in a gamescope of its own. `None` when this device has a launch of the title
/// itself, or when no such launch is both up and unheld. Otherwise the device that started it,
/// whose pending end ([`crate::gamelease::readopt`]) the caller has to call off. The caller has
/// checked that no other session has the profile's screen.
pub fn take_over(
    fingerprint: Option<&str>,
    game_id: Option<&str>,
    profile: &str,
    plane: crate::events::Plane,
    nests: bool,
) -> Option<String> {
    let key = key_for(fingerprint, game_id)?;
    let now = Instant::now();
    let mut recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
    let up = |r: &Record| covers(r, claim_liveness(r), now, IN_FLIGHT_WINDOW);
    if (recs.iter()).any(|r| r.key == key && (r.holders > 0 || up(r))) {
        return None;
    }
    let left = (recs.iter())
        .filter(|r| r.key.game_id == key.game_id && r.holders == 0)
        .filter(|r| r.compositor.is_some() || !nests)
        .filter(|r| r.profile.as_deref() == Some(profile))
        .filter(|r| (r.about.as_ref()).is_some_and(|(_, p)| shares_kept_screens(*p, plane)))
        .filter(|r| up(r))
        .max_by_key(|r| r.claim)
        .map(|r| r.procs.clone())?;
    // This device's own launch of the title is over. One record per key.
    recs.retain(|r| r.key != key);
    let rec = recs.iter_mut().find(|r| Arc::ptr_eq(&r.procs, &left))?;
    let from = std::mem::replace(&mut rec.key, key).fingerprint;
    tracing::info!(
        app = %rec.key.game_id,
        from = from.get(..12).unwrap_or(&from),
        client = %rec.key.short_client(),
        "another device of this profile left this title running — it goes to this one"
    );
    Some(from)
}

/// Decide this session's launch plan and claim the record.
///
/// `fresh_stamp` is this session's [`crate::gamelease::launch_clock`],
/// taken before spawn; used for [`Plan::Spawn`], discarded for
/// [`Plan::Adopt`]. Hold the returned [`Claim`] for the session
/// ([`crate::gamelease::SessionGuard`]); drop starts the reconnect window.
///
/// A `launcher` tile is never recorded, so it always spawns: its lease is
/// untracked, and re-opening a single-instance launcher UI is harmless.
pub fn claim(
    fingerprint: Option<&str>,
    game_id: Option<&str>,
    launcher: bool,
    fresh_stamp: Option<f64>,
) -> Claim {
    let Some(key) = key_for(fingerprint, game_id.filter(|_| !launcher)) else {
        return Claim {
            key: None,
            id: 0,
            plan: Plan::Spawn,
            stamp: fresh_stamp,
            procs: None,
            adopted: None,
            bindings: None,
        };
    };
    let reg = reg();
    let now = Instant::now();
    let mut recs = reg.records.lock().unwrap_or_else(|e| e.into_inner());
    // Id allocated under the lock so ids and writes agree on order. An
    // id taken before the lock could land after a higher one, and then
    // neither session would see itself superseded.
    let id = reg.next_claim.fetch_add(1, Ordering::Relaxed);
    sweep(&mut recs, now);

    let procs = if let Some(i) = recs.iter().position(|r| r.key == key) {
        let live = claim_liveness(&recs[i]);
        let rec = &mut recs[i];
        if covers(rec, live, now, IN_FLIGHT_WINDOW) {
            rec.holders += 1;
            rec.released_at = None;
            rec.claim = id;
            let (stamp, procs, bindings) = (rec.stamp, rec.procs.clone(), rec.bindings);
            drop(recs);
            tracing::info!(
                app = %key.game_id,
                client = %key.short_client(),
                ?live,
                "this client's own launch of this title is still this host's — adopting it instead \
                 of starting a second copy"
            );
            return Claim {
                key: Some(key),
                id,
                plan: Plan::Adopt,
                stamp,
                procs: Some(procs),
                adopted: Some(live),
                bindings,
            };
        }
        // Reset in place so `holders` survives: an older session may
        // still hold this record. Fresh stamp and proc slot so dead
        // processes are never inherited.
        rec.stamp = fresh_stamp;
        rec.procs = Arc::new(Mutex::new(Vec::new()));
        rec.launched = false;
        rec.ending = false;
        rec.up = false;
        // New launch, new placement, bindings and compositor: the old ones are the dead copy's.
        rec.workspace = None;
        rec.bindings = None;
        rec.compositor = None;
        rec.ends_compositor = false;
        rec.holders += 1;
        rec.released_at = None;
        rec.claim = id;
        rec.procs.clone()
    } else {
        let rec = Record::new(key.clone(), fresh_stamp, id);
        let procs = rec.procs.clone();
        recs.push(rec);
        procs
    };
    drop(recs);
    tracing::debug!(
        app = %key.game_id,
        client = %key.short_client(),
        "recording this host's launch of the title"
    );
    Claim {
        key: Some(key),
        id,
        plan: Plan::Spawn,
        stamp: fresh_stamp,
        procs: Some(procs),
        adopted: None,
        bindings: None,
    }
}

/// A session's hold on its launch record. Its drop starts the reconnect window.
pub struct Claim {
    /// `None` for an unrecordable launch ([`key_for`]) — every method is then inert.
    key: Option<Key>,
    id: u64,
    plan: Plan,
    stamp: Option<f64>,
    procs: Option<LiveProcs>,
    /// What liveness said when this claim chose [`Plan::Adopt`]. `None` for a
    /// spawn — the session is about to find out for itself.
    adopted: Option<Liveness>,
    /// [`Claim::bindings`].
    bindings: Option<u64>,
}

impl Claim {
    pub fn must_spawn(&self) -> bool {
        matches!(self.plan, Plan::Spawn)
    }

    /// What this claim adopted against, for the outcome the client is told
    /// ([`punktfunk_core::quic::LaunchOutcome`]). `None` on a spawn.
    /// [`Liveness::Unknown`] is the case the player is owed a word about: the
    /// host reused a launch it cannot see.
    pub fn adopted(&self) -> Option<Liveness> {
        self.adopted
    }

    /// Stamp the lease must adopt ([`crate::gamelease::LeaseRequest::launch_stamp`]).
    /// Fresh for [`Plan::Spawn`], inherited for [`Plan::Adopt`]. `None`
    /// is "no process-start clock", never "inheritance failed".
    pub fn stamp(&self) -> Option<f64> {
        self.stamp
    }

    /// Slot the lease publishes into ([`crate::gamelease::LeaseRequest::procs`]).
    /// [`Plan::Adopt`] uses the original launch's slot so tracking
    /// survives the handover.
    pub fn procs(&self) -> Option<LiveProcs> {
        self.procs.clone()
    }

    /// The title a spawn on this claim is credited to
    /// ([`crate::library::record_launch`]). `None` for an unrecordable launch
    /// or an adoption: a reconnect is not a launch.
    pub fn credits(&self) -> Option<&str> {
        self.must_spawn()
            .then(|| self.key.as_ref().map(|k| k.game_id.as_str()))
            .flatten()
    }

    /// Mark the launch as having happened. No-op if a newer session has
    /// already re-stamped the record — that session confirms its own.
    pub fn launched(&self) {
        self.with_record(|r| {
            if r.claim == self.id {
                r.launched = true;
            }
        });
    }

    /// The emulator bindings this launch's prepare wrote, the only ones its exit reverts
    /// ([`crate::emulators::revert_players`]). An adoption has the original launch's.
    pub fn bindings(&self) -> Option<u64> {
        self.bindings
    }

    /// Record what this launch's prepare wrote ([`crate::emulators::prepare_launch`]). Same
    /// claim check as [`Claim::launched`].
    pub fn bind(&mut self, held: Option<u64>) {
        self.bindings = held;
        self.with_record(|r| {
            if r.claim == self.id {
                r.bindings = held;
            }
        });
    }

    /// Name the launch for [`detached`], and the profile it plays as for [`take_over`]. Same
    /// claim check as [`Claim::launched`].
    pub fn describe(
        &self,
        game: &crate::gamelease::GameRef,
        plane: crate::events::Plane,
        profile: Option<&str>,
    ) {
        self.with_record(|r| {
            if r.claim == self.id {
                r.about = Some((game.clone(), plane));
                r.profile = profile.map(str::to_owned);
            }
        });
    }

    /// Workspace an earlier session gave this launch, for [`Plan::Adopt`] to
    /// focus again. `None` when nothing was placed, or the backend cannot.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux places it"))]
    pub fn workspace(&self) -> Option<i64> {
        let mut found = None;
        self.with_record(|r| found = r.workspace);
        found
    }

    /// Record the workspace this launch was placed on. Same claim check as
    /// [`Claim::launched`]: a newer session's placement is not ours to
    /// overwrite.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux places it"))]
    pub fn placed(&self, workspace: i64) {
        self.with_record(|r| {
            if r.claim == self.id {
                r.workspace = Some(workspace);
            }
        });
    }

    /// Record the compositor this launch runs in, and whether that one was started around the
    /// launch and `ends` with it. Same claim check as [`Claim::launched`].
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux nests"))]
    pub fn nested_in(&self, compositor: crate::procscan::ProcRef, ends: bool) {
        self.with_record(|r| {
            if r.claim == self.id {
                // The processes found so far went down with the compositor they ran in.
                if compositor_gone(r) {
                    r.procs.lock().unwrap_or_else(|e| e.into_inner()).clear();
                }
                (r.compositor, r.ends_compositor) = (Some(compositor), ends);
            }
        });
    }

    /// Spawn failed or this platform has no launch path. Drop the record
    /// so a retry starts the title rather than inheriting a never-launch.
    pub fn abandon(&self) {
        let Some(key) = self.key.as_ref() else {
            return;
        };
        let mut recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
        recs.retain(|r| &r.key != key || r.claim != self.id);
    }

    /// Has a newer session claimed this launch? `false` if there is no
    /// record, so only a positive signal changes a caller's behavior.
    pub fn superseded(&self) -> bool {
        let Some(key) = self.key.as_ref() else {
            return false;
        };
        let recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
        recs.iter().any(|r| &r.key == key && r.claim > self.id)
    }

    /// Run `f` on this claim's record if it still exists. Not claim-checked:
    /// [`Drop`] must decrement the count it incremented even after a newer
    /// session re-stamped. Callers that need "still mine" check `claim`
    /// themselves ([`Claim::launched`]).
    fn with_record(&self, f: impl FnOnce(&mut Record)) {
        let Some(key) = self.key.as_ref() else {
            return;
        };
        let mut recs = reg().records.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = recs.iter_mut().find(|r| &r.key == key) {
            f(r);
        }
    }
}

impl Claim {
    /// The bindings a launch that never happened leaves in the player's emulator: its display
    /// or its start failed, or it died on the spot, so no exit reverts them. `None` for a launch
    /// that happened, one a newer session took over, and one with no record to tell.
    fn unused_bindings(&self) -> Option<u64> {
        let held = self.bindings.filter(|_| self.must_spawn())?;
        self.key.as_ref()?;
        let mut happened = false;
        self.with_record(|r| happened = r.claim != self.id || r.launched);
        (!happened).then_some(held)
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Some(held) = self.unused_bindings() {
            std::thread::spawn(move || crate::emulators::revert_players(Some(held)));
        }
        self.with_record(|r| {
            r.holders = r.holders.saturating_sub(1);
            if r.holders == 0 {
                r.released_at = Some(Instant::now());
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixture for the pure-rule table. Never touches the global registry.
    fn rec(launched: bool, holders: u32, released_at: Option<Instant>) -> Record {
        Record {
            key: Key {
                fingerprint: "fp".into(),
                game_id: "steam:1".into(),
            },
            stamp: Some(1.0),
            procs: Arc::new(Mutex::new(Vec::new())),
            launched,
            holders,
            released_at,
            claim: 1,
            ending: false,
            workspace: None,
            watch: 0,
            about: None,
            profile: None,
            up: false,
            bindings: None,
            compositor: None,
            ends_compositor: false,
        }
    }

    /// Bindings go back for a launch that never happened, and stay for a game that may run.
    #[test]
    fn only_a_launch_that_never_happened_gives_its_bindings_back() {
        let id = Some("custom:unused-bindings");
        let mut failed = claim(Some("fp-unused"), id, false, None);
        assert_eq!(failed.unused_bindings(), None, "it wrote none");
        failed.bindings = Some(7);
        assert_eq!(failed.unused_bindings(), Some(7));
        failed.abandon();
        assert_eq!(failed.unused_bindings(), Some(7), "its start failed");
        failed.bindings = None;

        let mut ran = claim(Some("fp-unused"), id, false, None);
        ran.bindings = Some(8);
        ran.launched();
        assert_eq!(ran.unused_bindings(), None);
        ran.bindings = None;
        ran.abandon();
        let mut unkeyed = claim(None, id, false, None);
        unkeyed.bindings = Some(9);
        assert_eq!(unkeyed.unused_bindings(), None);
    }

    /// Only an unheld, launched, still-live record is left running for the player
    /// to end. Held means a session streams it; `Unknown` verifies no pid.
    #[test]
    fn a_detached_launch_is_unheld_launched_and_verified_live() {
        assert!(is_detached(&rec(true, 0, None), Liveness::Running));
        assert!(!is_detached(&rec(true, 1, None), Liveness::Running));
        assert!(!is_detached(&rec(false, 0, None), Liveness::Running));
        assert!(!is_detached(&rec(true, 0, None), Liveness::Unknown));
        assert!(!is_detached(&rec(true, 0, None), Liveness::Gone));
        let mut ending = rec(true, 0, None);
        ending.ending = true;
        assert!(
            !is_detached(&ending, Liveness::Running),
            "already on its way out"
        );
    }

    /// A device reaches only its own launches; no owner reaches every device's.
    #[test]
    fn detached_scope_is_the_launching_device_and_title() {
        let r = rec(true, 0, None);
        assert!(in_scope(&r, None, None));
        assert!(in_scope(&r, Some("FP"), Some("steam:1")));
        assert!(!in_scope(&r, Some("other-fp"), None));
        assert!(!in_scope(&r, Some("fp"), Some("steam:2")));
    }

    /// A record nobody described still names itself: the game id, never an empty title.
    #[test]
    fn an_undescribed_launch_is_named_by_its_game_id() {
        let mut r = rec(true, 0, None);
        r.compositor = crate::procscan::resolve(std::process::id());
        r.ends_compositor = true;
        let d = detached_view(&[], &r).expect("its compositor is up");
        assert_eq!(d.game.title, "steam:1");
        assert_eq!(d.game.id.as_deref(), Some("steam:1"));
        assert_eq!(d.client(), "fp");
    }

    /// The four exclusions for `GameOnNewLaunch::End`, asserted one by
    /// one: a composite case would hide which game a miss would close.
    #[test]
    fn ending_on_a_new_launch_only_ever_reaches_this_clients_other_live_games() {
        let mut r = rec(true, 0, None);
        r.key.game_id = "steam:1".into();

        assert!(is_other_running(
            &r,
            "fp",
            Some("steam:2"),
            Liveness::Running
        ));

        assert!(!is_other_running(
            &r,
            "other-fp",
            Some("steam:2"),
            Liveness::Running
        ));

        // Relaunch of the same title is Adopt, not close-and-restart.
        assert!(!is_other_running(
            &r,
            "fp",
            Some("steam:1"),
            Liveness::Running
        ));

        let never = rec(false, 0, None);
        assert!(!is_other_running(
            &never,
            "fp",
            Some("steam:2"),
            Liveness::Running
        ));

        // Gone, and Unknown: no verified pid set to signal.
        assert!(!is_other_running(&r, "fp", Some("steam:2"), Liveness::Gone));
        assert!(!is_other_running(
            &r,
            "fp",
            Some("steam:2"),
            Liveness::Unknown
        ));
    }

    /// A connect that names no title opens on this client's newest live, placed launch.
    #[test]
    fn a_bare_connect_finds_only_this_clients_live_placed_launch() {
        let placed = |claim, ws| {
            let mut r = rec(true, 0, None);
            (r.claim, r.workspace) = (claim, ws);
            r
        };
        let now = Instant::now();
        // Claim 3's game is gone; every other one is up.
        let up = |r: &Record| {
            let live = if r.claim == 3 {
                Liveness::Gone
            } else {
                Liveness::Running
            };
            covers(r, live, now, IN_FLIGHT_WINDOW)
        };
        assert_eq!(newest_placed(&[placed(1, Some(4))], "fp", up), Some(4));
        assert_eq!(newest_placed(&[placed(1, Some(4))], "other-fp", up), None);
        assert_eq!(newest_placed(&[placed(3, Some(4))], "fp", up), None);
        assert_eq!(newest_placed(&[placed(1, None)], "fp", up), None);
        let all = [placed(2, Some(6)), placed(1, Some(4)), placed(3, Some(8))];
        assert_eq!(newest_placed(&all, "fp", up), Some(6), "newest live claim");
        assert_eq!(running_workspace(None), None);
    }

    #[test]
    fn an_anonymous_client_can_never_end_another_clients_game() {
        assert!(others_still_running(None, Some("steam:2")).is_empty());
    }

    #[test]
    fn a_launch_is_keyed_by_both_the_client_and_the_title() {
        assert!(key_for(Some("fp"), Some("steam:570")).is_some());
        assert!(key_for(None, Some("steam:570")).is_none());
        assert!(key_for(Some("fp"), None).is_none());
        assert!(key_for(None, None).is_none());
        assert_ne!(
            key_for(Some("a"), Some("steam:570")),
            key_for(Some("b"), Some("steam:570"))
        );
        assert_ne!(
            key_for(Some("a"), Some("steam:570")),
            key_for(Some("a"), Some("gog:1"))
        );
    }

    #[test]
    fn the_match_rule_puts_liveness_ahead_of_the_window() {
        let t0 = Instant::now();
        let window = Duration::from_secs(90);
        let inside = t0 + Duration::from_secs(30);
        let outside = t0 + Duration::from_secs(600);

        // Never-launched is not reclaimed even if something looks alive.
        let never = rec(false, 1, None);
        assert!(!covers(&never, Liveness::Running, inside, window));

        let old = rec(true, 0, Some(t0));
        assert!(covers(&old, Liveness::Running, outside, window));

        // Gone beats a live holder and a fresh release (crash/quit relaunches now).
        let held = rec(true, 1, None);
        assert!(!covers(&held, Liveness::Gone, inside, window));
        assert!(!covers(&old, Liveness::Gone, inside, window));

        // Unknown: a live holder or a prompt return is the same launch.
        assert!(covers(&held, Liveness::Unknown, inside, window));
        assert!(covers(&old, Liveness::Unknown, inside, window));
        // Unknown past the window, never seen running: new launch.
        assert!(!covers(&old, Liveness::Unknown, outside, window));
    }

    /// Past [`IN_FLIGHT_WINDOW`], only a launch that adopted a live
    /// process stays adoptable. Empty adopted set is `Unknown` and
    /// falls through to spawn. Carrying `LeaseRequest::spawned` is what
    /// moves a no-detect-signals title out of that column.
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn only_a_launch_that_adopted_something_stays_adoptable_past_the_window() {
        let t0 = Instant::now();
        let window = Duration::from_secs(90);
        let outside = t0 + Duration::from_secs(600);

        let blind = rec(true, 0, Some(t0));
        assert_eq!(liveness(&blind), Liveness::Unknown);
        assert!(!covers(&blind, liveness(&blind), outside, window));

        // This test binary is a live process, so the record stays Running.
        let seeing = rec(true, 0, Some(t0));
        let self_ref = crate::procscan::resolve(std::process::id())
            .expect("this process must be resolvable by the scanner");
        seeing.procs.lock().unwrap().push(self_ref);
        assert_eq!(liveness(&seeing), Liveness::Running);
        assert!(
            covers(&seeing, liveness(&seeing), outside, window),
            "a launch whose game is still up must resume, not start a second copy"
        );
    }

    /// A launch with nothing adopted lives as long as its compositor: kept for a reconnect it
    /// is adopted, gone it starts again with the full prepare, inside the window too.
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    #[test]
    fn a_nested_launch_whose_compositor_is_gone_starts_again() {
        let me = crate::procscan::resolve(std::process::id())
            .expect("this process must be resolvable by the scanner");
        // Same pid, another start: a compositor that exited.
        let gone = crate::procscan::ProcRef {
            start: me.start + 1,
            ..me
        };
        let fp = Some("fp-nested");
        for (app, compositor, spawns) in [
            (Some("custom:nested-kept"), me, false),
            (Some("custom:nested-gone"), gone, true),
        ] {
            let first = claim(fp, app, false, Some(100.0));
            first.nested_in(compositor, false);
            first.launched();
            drop(first);
            let back = claim(fp, app, false, Some(900.0));
            assert_eq!(back.must_spawn(), spawns, "{app:?}");
            back.abandon();
        }
    }

    /// The desktop and the host's Game Mode session record no compositor, so a title left there
    /// goes to the profile's next device unless that one's session has a gamescope of its own.
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    #[test]
    fn a_title_left_in_the_box_session_goes_to_the_device_that_streams_it() {
        let me = crate::procscan::resolve(std::process::id())
            .expect("this process must be resolvable by the scanner");
        let (id, plane) = ("custom:left-box-session", crate::events::Plane::Native);
        let game = crate::gamelease::GameRef {
            id: Some(id.into()),
            ..Default::default()
        };
        let first = claim(Some("fp-gm-1"), Some(id), false, Some(100.0));
        first.describe(&game, plane, Some("ann"));
        first.launched();
        first.procs().expect("a record").lock().unwrap().push(me);
        drop(first);
        let take = |nests| take_over(Some("fp-gm-2"), Some(id), "ann", plane, nests);
        assert_eq!(take(true), None);
        assert_eq!(take(false).as_deref(), Some("fp-gm-1"));
        let next = claim(Some("fp-gm-2"), Some(id), false, Some(900.0));
        assert!(!next.must_spawn(), "it adopts the copy that runs");
        next.abandon();
    }

    /// A process found after its session left belongs to the launch only while that launch can
    /// still start one.
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    #[test]
    fn a_launch_that_cannot_start_its_game_claims_none() {
        let me = crate::procscan::resolve(std::process::id())
            .expect("this process must be resolvable by the scanner");
        let gone = crate::procscan::ProcRef {
            start: me.start + 1,
            ..me
        };
        let app = Some("custom:can-start");
        let launch = |fp| {
            let c = claim(Some(fp), app, false, Some(100.0));
            c.launched();
            let procs = c.procs().expect("a recordable launch");
            (c, procs)
        };
        let (first, procs) = launch("fp-can-start");
        first.nested_in(me, false);
        assert!(can_start(&procs));
        first.nested_in(gone, false);
        assert!(!can_start(&procs), "its compositor exited");
        first.nested_in(me, false);
        let (other, others) = launch("fp-can-start-other");
        assert!(
            !can_start(&procs),
            "another device launched the title since"
        );
        assert!(can_start(&others));
        other.abandon();
        ending(&procs);
        assert!(!can_start(&procs), "the host is ending it");
        first.abandon();
        assert!(!can_start(&procs), "the record is gone");
    }

    /// A launch keeps the compositor it runs in, once its session left too, until the host ends
    /// it. A process that took the compositor's pid holds none.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_launch_runs_in_its_compositor() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("a process of its own");
        let host = crate::procscan::resolve(child.id()).expect("the child is resolvable");
        let pid = Some(host.pid);
        assert!(!runs_in(pid, &[]), "nothing launched there");
        let c = claim(Some("fp-runs-in"), Some("custom:runs-in"), false, None);
        c.nested_in(host, false);
        assert!(!runs_in(pid, &[]), "not launched yet");
        c.launched();
        assert!(runs_in(pid, &[]));
        let procs = c.procs().expect("a recordable launch");
        drop(c);
        assert!(runs_in(pid, &[]), "its session left");
        assert!(
            !runs_in(Some(std::process::id()), &[]),
            "another compositor"
        );
        ending(&procs);
        assert!(!runs_in(pid, &[]), "the host is ending it");
        let c = claim(Some("fp-runs-in"), Some("custom:runs-in"), false, None);
        c.launched();
        c.nested_in(
            crate::procscan::ProcRef {
                start: host.start + 1,
                ..host
            },
            true,
        );
        assert!(!runs_in(pid, &[]), "the pid is another process's now");
        assert!(!plays_in(host.pid), "the pid is another process's now");
        c.abandon();
        let _ = child.kill();
        let _ = child.wait();
    }

    /// A launch plays in its compositor while its processes run. With none found it plays there
    /// only as the app the compositor was started around, and a relaunch then adopts it however
    /// late it comes.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_launch_plays_where_the_host_can_follow_it() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("a process of its own");
        let host = crate::procscan::resolve(child.id()).expect("the child is resolvable");
        let me = crate::procscan::resolve(std::process::id()).expect("so is this process");
        let gone = crate::procscan::ProcRef {
            start: me.start + 1,
            ..me
        };
        let late = Instant::now() + IN_FLIGHT_WINDOW * 2;
        for (ends, found, plays, kept) in [
            (false, None, false, false),
            (true, None, true, true),
            (false, Some(me), true, true),
            (true, Some(me), true, true),
            (true, Some(gone), false, false),
        ] {
            let c = claim(Some("fp-plays"), Some("custom:plays"), false, None);
            c.nested_in(host, ends);
            assert!(!plays_in(host.pid), "not launched yet");
            c.launched();
            c.procs().expect("a record").lock().unwrap().extend(found);
            assert_eq!(plays_in(host.pid), plays, "{ends} {found:?}");
            assert!(!plays_in(me.pid), "another compositor");
            let mut r = rec(true, 0, Some(Instant::now()));
            (r.compositor, r.ends_compositor) = (Some(host), ends);
            r.procs.lock().unwrap().extend(found);
            let adopts = covers(&r, claim_liveness(&r), late, IN_FLIGHT_WINDOW);
            assert_eq!(adopts, kept, "{ends} {found:?}");
            c.abandon();
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    /// With no process found, a launch is left running for as long as the compositor started
    /// around it. Closing that ends whatever runs in it, so another launch there hides this one.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_launch_with_no_known_process_is_detached_by_its_compositor() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("a process of its own");
        let host = crate::procscan::resolve(child.id()).expect("the child is resolvable");
        let me = crate::procscan::resolve(std::process::id()).expect("so is this process");
        let fp = Some("fp-own-screen");
        let launch = |app, compositor, ends| {
            let c = claim(fp, app, false, None);
            c.nested_in(compositor, ends);
            c.launched();
            c
        };
        let screen = |app: Option<&str>| {
            let mut all = detached().into_iter();
            all.find(|d| d.fingerprint == "fp-own-screen" && d.game.id.as_deref() == app)
                .map(|d| d.screen)
        };
        let (app, other) = (Some("custom:own-screen"), Some("custom:in-it"));
        drop(launch(other, host, false));
        assert_eq!(screen(other), None, "its compositor outlives it");
        claim(fp, other, false, None).abandon();
        let c = launch(app, host, true);
        assert_eq!(screen(app), None, "its session holds it");
        let own = c.procs().expect("a record");
        drop(c);
        assert_eq!(screen(app), Some(Some(host)));
        assert!(
            others_still_running(fp, None).is_empty(),
            "no pid to signal"
        );

        let c = launch(other, host, false);
        unlaunched(&c.procs().expect("a record"));
        drop(c);
        assert_eq!(screen(app), Some(Some(host)), "the other one never came up");
        claim(fp, other, false, None).abandon();

        let c = launch(other, host, false);
        assert_eq!(screen(app), None, "another launch runs there");
        let procs = c.procs().expect("a record");
        drop(c);
        reg().records.lock().unwrap().iter_mut().for_each(|r| {
            if Arc::ptr_eq(&r.procs, &procs) {
                r.released_at = Instant::now().checked_sub(IN_FLIGHT_WINDOW * 2);
            }
        });
        assert_eq!(screen(app), None, "nothing says that it is gone");
        assert_eq!(screen(other), None, "it is not the one to close");
        procs.lock().unwrap().push(me);
        assert_eq!(take_detached(fp, None).len(), 1, "only the other one");
        assert_eq!(screen(app), None, "the other one is still closing");
        ended(&procs);

        assert_eq!(take_detached(fp, app).len(), 1);
        assert_eq!(screen(app), None, "on its way out");
        not_ended(&own);
        assert_eq!(screen(app), Some(Some(host)), "it runs on");
        own.lock().unwrap().push(me);
        assert_eq!(screen(app), Some(None), "a known process is asked to quit");
        own.lock().unwrap().clear();
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(screen(app), None, "its compositor is gone");
        claim(fp, app, false, None).abandon();
    }

    #[test]
    fn the_sweep_keeps_only_reclaimable_records() {
        let t0 = Instant::now();
        let mut recs = vec![
            rec(false, 0, Some(t0)), // never launched, unheld
            rec(true, 0, Some(t0)),  // launched, recently released
            rec(false, 1, None),     // never launched but held
        ];
        sweep(&mut recs, t0 + Duration::from_secs(1));
        assert_eq!(recs.len(), 2);
        let mut recs = vec![rec(true, 0, Some(t0))];
        sweep(&mut recs, t0 + MAX_RECORD_AGE + Duration::from_secs(1));
        assert!(recs.is_empty());
        #[cfg(target_os = "linux")]
        for (ends, kept) in [(true, 1), (false, 0)] {
            let mut left = rec(true, 0, Some(t0));
            left.compositor = crate::procscan::resolve(std::process::id());
            left.ends_compositor = ends;
            let mut recs = vec![left];
            sweep(&mut recs, t0 + MAX_RECORD_AGE + Duration::from_secs(1));
            assert_eq!(recs.len(), kept, "it still runs there: {ends}");
        }
    }

    /// A reconnect inside the window adopts the running launch: no second
    /// spawn, original stamp, same proc slot. A recorded stamp must never
    /// become `None` (that disables the start-time filter).
    #[test]
    fn a_reconnect_adopts_the_original_launch() {
        let (fp, app) = (Some("fp-reconnect"), Some("steam:reconnect"));
        let first = claim(fp, app, false, Some(100.0));
        assert!(first.must_spawn(), "the first session starts the title");
        assert_eq!(first.stamp(), Some(100.0));
        first.launched();
        drop(first); // opens the reconnect window

        let second = claim(fp, app, false, Some(900.0));
        assert!(
            !second.must_spawn(),
            "a reconnect inside the window must adopt the running launch, not start a second copy"
        );
        assert_eq!(
            second.stamp(),
            Some(100.0),
            "the reconnect must adopt against the original launch, not against its own start"
        );
        assert!(second.procs().is_some());
        second.abandon(); // process-global registry; leave it as we found it

        // Unrecordable still carries this session's own stamp.
        let anon = claim(None, app, false, Some(7.0));
        assert!(anon.must_spawn());
        assert_eq!(anon.stamp(), Some(7.0));
        assert!(anon.procs().is_none());
    }

    /// A launcher lease is untracked (`Unknown` forever), so a record would
    /// swallow every reopen inside the window: the player gets no launcher.
    #[test]
    fn a_launcher_opens_again_on_every_session() {
        let (fp, app) = (Some("fp-launcher"), Some("steam:big-picture"));
        let first = claim(fp, app, true, Some(100.0));
        assert!(first.must_spawn());
        first.launched();
        drop(first);

        let second = claim(fp, app, true, Some(900.0));
        assert!(second.must_spawn(), "a launcher must reopen, not adopt");
        assert_eq!(second.stamp(), Some(900.0));
        assert!(!second.superseded());
    }

    #[test]
    fn an_abandoned_launch_is_never_reclaimed() {
        let (fp, app) = (Some("fp-fail"), Some("custom:fail"));
        let first = claim(fp, app, false, Some(100.0));
        assert!(first.must_spawn());
        first.abandon(); // the spawn failed
        drop(first);

        let second = claim(fp, app, false, Some(900.0));
        assert!(second.must_spawn(), "a failed launch must be retried");
        assert_eq!(second.stamp(), Some(900.0));
        second.abandon();
    }

    #[test]
    fn an_overlapping_session_adopts_a_still_held_launch() {
        let (fp, app) = (Some("fp-overlap"), Some("steam:overlap"));
        let old = claim(fp, app, false, Some(100.0));
        old.launched();
        // The old session has not torn down yet.
        let new = claim(fp, app, false, Some(900.0));
        assert!(!new.must_spawn(), "a held launch is still ours");
        assert_eq!(new.stamp(), Some(100.0));
        // Old session sees superseded, so teardown policy leaves the game.
        assert!(old.superseded());
        assert!(!new.superseded());
        drop(old);
        assert!(
            !new.superseded(),
            "the older session releasing must not look like a newer claim"
        );
        new.abandon();
    }

    #[test]
    fn an_unrecordable_launch_never_supersedes_anything() {
        let anon = claim(None, None, false, None);
        assert!(anon.must_spawn());
        assert!(!anon.superseded());
        anon.launched(); // no-op
        anon.abandon(); // no-op
    }

    /// A launch the host is ending never covers, whatever liveness says.
    #[test]
    fn a_launch_being_ended_never_covers() {
        let now = Instant::now();
        let mut r = rec(true, 1, None);
        assert!(covers(&r, Liveness::Running, now, IN_FLIGHT_WINDOW));
        r.ending = true;
        for live in [Liveness::Running, Liveness::Unknown, Liveness::Gone] {
            assert!(!covers(&r, live, now, IN_FLIGHT_WINDOW));
        }
    }

    /// Ending a launch: a claim during the term ladder starts the title afresh, and once
    /// the ladder is through the record is gone. A record a newer session took over in the
    /// meantime is that session's, and its own reconnect still adopts.
    #[test]
    fn ending_a_launch_hands_the_title_to_the_next_claim() {
        let (fp, app) = (Some("fp-ending"), Some("custom:ending"));
        let first = claim(fp, app, false, Some(100.0));
        first.launched();
        let procs = first.procs().expect("recorded");
        ending(&procs);
        let second = claim(fp, app, false, Some(900.0));
        assert!(
            second.must_spawn(),
            "a title being ended must start afresh, not adopt"
        );
        second.launched();
        // The ladder finishing must not take the second session's record with it.
        ended(&procs);
        drop(second);
        let third = claim(fp, app, false, Some(950.0));
        assert!(
            !third.must_spawn(),
            "the second session's launch is the one to adopt"
        );
        third.abandon();
        drop(first);

        // Nobody in between: the record goes, and the next claim spawns.
        let app = Some("custom:ending-alone");
        let only = claim(fp, app, false, Some(100.0));
        only.launched();
        let procs = only.procs().expect("recorded");
        ending(&procs);
        ended(&procs);
        drop(only);
        let next = claim(fp, app, false, Some(900.0));
        assert!(next.must_spawn());
        next.abandon();
    }

    /// A launch that died on the spot must not be adopted by the retry that
    /// follows it seconds later — that is the whole in-flight window.
    #[test]
    fn a_launch_that_died_on_the_spot_is_started_again_not_adopted() {
        let (fp, app) = (Some("fp-early"), Some("custom:early"));
        let first = claim(fp, app, false, Some(100.0));
        assert!(first.must_spawn());
        first.launched();
        let procs = first.procs().expect("recorded");

        // Control: inside the window this launch still covers.
        let adopting = claim(fp, app, false, Some(200.0));
        assert!(!adopting.must_spawn());
        drop(adopting);

        unlaunched(&procs);
        let retry = claim(fp, app, false, Some(900.0));
        assert!(
            retry.must_spawn(),
            "the next attempt must start the title, not adopt the launch that died"
        );
        assert_eq!(retry.stamp(), Some(900.0));
        // The record survived, so the first session's hold still has one to release.
        retry.abandon();
        drop(first);
    }
}
