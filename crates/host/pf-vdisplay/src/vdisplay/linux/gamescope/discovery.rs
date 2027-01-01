//! Read-side gamescope probes: PipeWire node, EIS socket, version, capability, game-exit, and a
//! session's display env from `/proc`.
//!
//! Nothing here spawns or stops a gamescope. The capture target is the log line
//! `stream available on node ID: N`; `pw-dump` is a last resort scoped to this
//! spawn, because `node.name=gamescope` exists on both the adapter and the stream.
//!
//! Capability answers come from the resolved binary's `+pfhdr<N>` banner
//! (`packaging/gamescope/README.md`) and the process-wide `FLAGS_LOST` latch.
//! Every helper that shells out is bounded; a miss is `None`/`false`, never a hang.

use super::*;
use crate::proc::DisplayEnv;
use std::process::Child;

/// Unbounded `pw-dump` is polled every 300–500 ms from 45 s loops on the session
/// stream thread; below [`MIN_GAMESCOPE`] a wedged link never returns.
const PW_DUMP_BUDGET: Duration = Duration::from_secs(2);

/// `--version` only loads the binary; hitting this bound means it cannot run.
const VERSION_PROBE_BUDGET: Duration = Duration::from_secs(2);

/// gamescope exits with its nested app. 1.5 s of absence is the confirmation vs a
/// PipeWire hiccup; another gamescope's node must not mask that.
pub(crate) fn game_session_exited(node_id: u32) -> bool {
    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        if gamescope_node_present(node_id) {
            return false;
        }
        if Instant::now() >= deadline {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SteamGameWatch {
    /// Seen running, then gone — emit APP_EXITED.
    Exited,
    /// Cancelled, or never started within the grace. Leave the session up.
    Cancelled,
}

/// `None` unless the first token is `steam` and a `steam://rungameid/<digits>` URI is present.
pub(crate) fn steam_appid_from_launch(cmd: &str) -> Option<u32> {
    gameid_from_launch(cmd)?.try_into().ok()
}

/// The `rungameid` value of a Steam launch: a store title's app id, or a shortcut's 64-bit id.
fn gameid_from_launch(cmd: &str) -> Option<u64> {
    if cmd.split_whitespace().next() != Some("steam") {
        return None;
    }
    const MARKER: &str = "steam://rungameid/";
    let tail = &cmd[cmd.find(MARKER)? + MARKER.len()..];
    let digits: String = tail
        .chars()
        .take_while(|c: &char| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// [`SteamGameWatch::Exited`] only after the game was seen on screen; a cold Steam boot is
/// [`SteamGameWatch::Cancelled`]. Both edges come from gamescope's own root atoms, never from
/// process shape: Steam wraps its pre-launch work (shader precompile, the install-script
/// evaluator) in the same `reaper SteamLaunch AppId=` the game gets, so a `/proc` match adopts a
/// tree that was never the game and reads its exit as the game exiting.
pub(crate) fn wait_for_steam_game_exit(
    appid: u32,
    seat: Option<&str>,
    cancel: &std::sync::atomic::AtomicBool,
) -> SteamGameWatch {
    use std::sync::atomic::Ordering;
    // Shader precompile can delay the game by minutes. A miss leaves the session up; node-death
    // still covers the Steam client itself dying.
    const START_GRACE: Duration = Duration::from_secs(300);
    const POLL: Duration = Duration::from_secs(1);
    // A few polls: a brief process swap must not fire [`SteamGameWatch::Exited`].
    const EXIT_CONFIRM: Duration = Duration::from_secs(3);

    let start_deadline = Instant::now() + START_GRACE;
    // Coming up is `GAMESCOPE_FOCUSED_APP`, which also picks the display: a seat runs its own
    // gamescope with its own Xwayland, and only the one actually running this appid focuses it.
    // (`seat` has already narrowed it; this stays correct if the key is ever unavailable.)
    let dpy = loop {
        if let Some(d) = display_presenting(appid, seat) {
            break d;
        }
        if cancel.load(Ordering::Relaxed) || Instant::now() >= start_deadline {
            return SteamGameWatch::Cancelled;
        }
        std::thread::sleep(POLL);
    };
    tracing::info!(appid, dpy = %dpy, "gamescope: the launched game is on screen");
    let mut gone_since: Option<Instant> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return SteamGameWatch::Cancelled;
        }
        // Going away is baselayer membership, not focus: opening the Steam overlay moves focus
        // to the client UI while the game is still running, and that must not read as an exit.
        // A vanished display (gamescope gone) also ends it — nothing left to present into.
        if baselayer_has(&dpy, appid) {
            gone_since = None;
        } else if gone_since.get_or_insert_with(Instant::now).elapsed() >= EXIT_CONFIRM {
            return SteamGameWatch::Exited;
        }
        std::thread::sleep(POLL);
    }
}

/// The gamescope Xwayland presenting `appid` on this seat, when one is.
pub(crate) fn display_presenting(appid: u32, seat: Option<&str>) -> Option<String> {
    xwayland_cursor_targets(seat)
        .into_iter()
        .map(|(d, _xauth)| d)
        .find(|d| focused_app(d) == Some(appid))
}

/// Connect to gamescope's Xwayland root. Never `setenv` XAUTHORITY to reach it: glibc rewrites
/// process-global `environ` and `getenv` takes no lock. Gamescope starts Xwayland with no
/// `-auth`, so an empty token connects — the same fallback `pf-capture`'s cursor source uses.
fn root_atoms(display: &str) -> Option<(x11rb::rust_connection::RustConnection, u32)> {
    use x11rb::connection::Connection;
    use x11rb::rust_connection::{DefaultStream, RustConnection};
    let parsed =
        x11rb::reexports::x11rb_protocol::parse_display::parse_display(Some(display)).ok()?;
    let screen = usize::from(parsed.screen);
    let stream = parsed
        .connect_instruction()
        .into_iter()
        .find_map(|addr| DefaultStream::connect(&addr).ok())
        .map(|(s, _peer)| s)?;
    let conn =
        RustConnection::connect_to_stream_with_auth_info(stream, screen, Vec::new(), Vec::new())
            .ok()?;
    let root = conn.setup().roots.get(screen)?.root;
    Some((conn, root))
}

/// One `CARDINAL` list from `display`'s root window, its first 96 values: room for the 32 windows
/// of [`focusable`]. `None` once the display is gone.
fn root_cardinals(display: &str, name: &[u8]) -> Option<Vec<u32>> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    let (conn, root) = root_atoms(display)?;
    let atom = conn.intern_atom(true, name).ok()?.reply().ok()?.atom;
    if atom == 0 {
        return None; // never interned: this gamescope does not publish it
    }
    let prop = conn
        .get_property(false, root, atom, AtomEnum::CARDINAL, 0, 96)
        .ok()?
        .reply()
        .ok()?;
    prop.value32().map(|v| v.collect())
}

/// The appid `display` is presenting, or `None` when it says nothing.
fn focused_app(display: &str) -> Option<u32> {
    root_cardinals(display, b"GAMESCOPE_FOCUSED_APP")?
        .first()
        .copied()
}

/// Is `appid` in `GAMESCOPECTRL_BASELAYER_APPID`? Steam adds it as the launch starts and removes
/// it within a second of the game process going. The list also carries ids no game is running,
/// so this only decides *going away* for an appid already seen focused.
fn baselayer_has(display: &str, appid: u32) -> bool {
    root_cardinals(display, SHOWN_APPS).is_some_and(|v| v.contains(&appid))
}

/// Steam owns the box's own session: it is gamescope, a root of it carries Steam's baselayer
/// atom, and this home's Steam runs. A gamescope a person started around an app has no such atom.
pub(crate) fn steam_owns_desk() -> bool {
    let home = std::env::var_os("HOME");
    owns_desk(
        crate::detect_active_session().kind,
        || {
            xwayland_cursor_targets(None)
                .iter()
                .any(|(display, _)| root_cardinals(display, SHOWN_APPS).is_some())
        },
        || home.is_some_and(|h| home_steam_pid(std::path::Path::new(&h)).is_some()),
    )
}

/// [`steam_owns_desk`] on its inputs, each read only once the ones before it hold.
fn owns_desk(
    kind: crate::ActiveKind,
    baselayer: impl FnOnce() -> bool,
    steam: impl FnOnce() -> bool,
) -> bool {
    kind == crate::ActiveKind::Gaming && baselayer() && steam()
}

/// The apps gamescope shows, first choice first. Steam writes it.
const SHOWN_APPS: &[u8] = b"GAMESCOPECTRL_BASELAYER_APPID";

/// Show the running game that `cmd` launches, on the seat's gamescope. Steam answers its launch
/// link with a page of its own while the game runs, so the host changes Steam's list of shown
/// apps. Steam writes the list again once the person picks something there. `false` without a
/// window of that game. Blocking: a `/proc` scan and X round trips.
pub(crate) fn show_running_game(cmd: &str, seat: Option<&str>) -> bool {
    let Some(app) = gameid_from_launch(cmd).map(shown_app_id) else {
        return false;
    };
    let mut displays = xwayland_cursor_targets(seat).into_iter();
    displays.any(|(display, _)| {
        let read = |name| root_cardinals(&display, name);
        let has_window = read(b"GAMESCOPE_FOCUSABLE_APPS").is_some_and(|a| a.contains(&app));
        let (true, Some(list)) = (has_window, read(SHOWN_APPS)) else {
            return false;
        };
        let shown = read(b"GAMESCOPE_FOCUSED_APP_GFX").and_then(|a| a.first().copied());
        shown == Some(app) || set_root_cardinals(&display, SHOWN_APPS, &ahead_of(&list, app, shown))
    })
}

/// The app id gamescope knows a `rungameid` value by. A shortcut's is the value's upper half.
fn shown_app_id(gameid: u64) -> u32 {
    u32::try_from(gameid).unwrap_or((gameid >> 32) as u32)
}

/// `list` with `app` right before `shown`, or first when `shown` is not in it.
fn ahead_of(list: &[u32], app: u32, shown: Option<u32>) -> Vec<u32> {
    let mut out: Vec<u32> = list.iter().copied().filter(|&id| id != app).collect();
    let at = out.iter().position(|&id| Some(id) == shown).unwrap_or(0);
    out.insert(at, app);
    out
}

/// The root property that names the window gamescope shows, before any app id. 0 names none.
const SHOWN_WINDOW: &[u8] = b"GAMESCOPECTRL_BASELAYER_WINDOW";

/// The windows gamescope can show, each as its id, its app id and its process. Only the first
/// Xwayland of a gamescope lists them, those of its other Xwaylands included.
fn focusable(display: &str) -> Option<Vec<u32>> {
    root_cardinals(display, b"GAMESCOPE_FOCUSABLE_WINDOWS")
}

/// The window of the process `pid` in a [`focusable`] list. gamescope sorts the list, so the
/// first is the one it would show itself.
fn window_of(pid: u32, focusable: &[u32]) -> Option<u32> {
    let mut windows = focusable.chunks_exact(3);
    windows.find(|w| w[2] == pid).map(|w| w[0])
}

/// A process's window held on the screen of the box's own Game Mode, over what Steam would show.
/// Dropping it gives the choice back to Steam.
pub struct HeldOnScreen {
    display: String,
    pid: u32,
    window: u32,
}

impl HeldOnScreen {
    /// Hold the window of the process `pid`. `None` while it has none in Game Mode.
    pub fn show(pid: u32) -> Option<HeldOnScreen> {
        if !steam_owns_desk() {
            return None;
        }
        let mut displays = xwayland_cursor_targets(None).into_iter();
        displays.find_map(|(display, _)| {
            let window = window_of(pid, &focusable(&display)?)?;
            set_shown_window(&display, window).then_some(HeldOnScreen {
                display,
                pid,
                window,
            })
        })
    }

    /// The window is there and nothing else took its place. X gives a closed window's id to a
    /// later game's window, so the process counts too.
    pub fn holds(&self) -> bool {
        let listed = focusable(&self.display).and_then(|list| window_of(self.pid, &list));
        listed == Some(self.window) && self.is_shown()
    }

    fn is_shown(&self) -> bool {
        root_cardinals(&self.display, SHOWN_WINDOW).is_some_and(|w| w.first() == Some(&self.window))
    }
}

impl Drop for HeldOnScreen {
    fn drop(&mut self) {
        if self.is_shown() {
            set_shown_window(&self.display, 0);
        }
    }
}

/// Let go of a window that a host which crashed left held. A later game's window can have the
/// same id, and would cover Steam's own pages.
pub(crate) fn release_left_on_screen() {
    for (display, _) in xwayland_cursor_targets(None) {
        let left = root_cardinals(&display, SHOWN_WINDOW).unwrap_or_default();
        if left.first().is_some_and(|window| *window != 0) {
            set_shown_window(&display, 0);
        }
    }
}

/// Have `display`'s gamescope show `window`. `false` when it was not told.
fn set_shown_window(display: &str, window: u32) -> bool {
    set_root_cardinals(display, SHOWN_WINDOW, &[window])
}

/// Write the `CARDINAL` list `name` to `display`'s root window. `false` when it was not written.
fn set_root_cardinals(display: &str, name: &[u8], values: &[u32]) -> bool {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::wrapper::ConnectionExt as _;
    let set = || {
        let (conn, root) = root_atoms(display)?;
        let atom = conn.intern_atom(false, name).ok()?.reply().ok()?.atom;
        let sent =
            conn.change_property32(PropMode::REPLACE, root, atom, AtomEnum::CARDINAL, values);
        sent.ok()?.check().ok()
    };
    set().is_some()
}

/// Whether the focused app presents an HDR surface on `display`, from gamescope's
/// `GAMESCOPE_COLOR_APP_WANTS_HDR_FEEDBACK`. Unset reads `false`: gamescope writes the atom
/// at the first HDR surface. `None` once the display is gone.
fn app_wants_hdr(display: &str) -> Option<bool> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    let (conn, root) = root_atoms(display)?;
    let name = b"GAMESCOPE_COLOR_APP_WANTS_HDR_FEEDBACK";
    let atom = conn.intern_atom(false, name).ok()?.reply().ok()?.atom;
    let prop = conn
        .get_property(false, root, atom, AtomEnum::CARDINAL, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    Some(prop.value32().and_then(|mut v| v.next()) == Some(1))
}

/// Focus leaves an HDR game for the Steam UI and comes back, and a swapchain rebuilt mid-game
/// shows no HDR surface for a moment. A stream that followed either would switch twice.
const HDR_HOLD: Duration = Duration::from_secs(3);

/// Whether a seat's gamescope shows HDR content, steadied: HDR at the first HDR surface, SDR
/// once the app that presented it is gone or left HDR itself, and [`HDR_HOLD`] has passed.
#[derive(Default)]
pub struct HdrContent {
    /// The Steam app last seen presenting HDR; `None` for one Steam does not name.
    app: Option<u32>,
    last_hdr: Option<Instant>,
}

impl HdrContent {
    /// One look at `seat`'s gamescope. `None` while it has no display up.
    pub fn poll(&mut self, seat: Option<&str>) -> Option<bool> {
        let displays: Vec<String> = xwayland_cursor_targets(seat)
            .into_iter()
            .map(|(d, _)| d)
            .collect();
        // gamescope writes its feedback on the first Xwayland's root only.
        let wants: Vec<bool> = displays.iter().filter_map(|d| app_wants_hdr(d)).collect();
        if wants.is_empty() {
            return None;
        }
        let focused = displays.iter().find_map(|d| focused_app(d));
        // An app with a window gamescope could focus. The baselayer list keeps ids of games
        // that are gone.
        let running = |app| {
            let apps = |d: &String| root_cardinals(d, b"GAMESCOPE_FOCUSABLE_APPS");
            displays.iter().filter_map(apps).any(|v| v.contains(&app))
        };
        Some(self.step(wants.contains(&true), focused, running, Instant::now()))
    }

    fn step(
        &mut self,
        wants: bool,
        focused: Option<u32>,
        running: impl Fn(u32) -> bool,
        now: Instant,
    ) -> bool {
        if wants {
            self.app = focused;
            self.last_hdr = Some(now);
            return true;
        }
        if self.app.is_some_and(|a| focused == Some(a) || !running(a)) {
            self.app = None;
        }
        self.app.is_some()
            || self
                .last_hdr
                .is_some_and(|t| now.duration_since(t) < HDR_HOLD)
    }
}

/// A managed unit's gamescope node, and when the gamescope that owns it started.
pub(super) struct ManagedNode {
    pub(super) id: u32,
    /// The owner's [`crate::proc::start_ticks`]. `None`: unowned, or already gone.
    pub(super) started: Option<u64>,
}

/// One look for `unit`'s gamescope node. Managed/SteamOS logs to journald, so the unit's cgroup is
/// the address; the caller owns the wait.
pub(super) fn poll_managed_node(unit: &str) -> Option<ManagedNode> {
    let nodes = pw_nodes()?;
    let id = best_node(&nodes, Scope::Unit(unit))?;
    let owner = nodes.iter().find(|n| n.id == id).and_then(|n| n.pid);
    Some(ManagedNode {
        id,
        started: owner.and_then(crate::proc::start_ticks),
    })
}

/// Log line first: `node.name=gamescope` sits on both the adapter and the stream.
/// `&mut Child` so a gamescope that dies before publishing (a `vkCreateDevice` failure) ends
/// the wait at once instead of polling the corpse for the full `timeout`.
pub(super) fn wait_for_node(
    timeout: Duration,
    log: &std::path::Path,
    child: &mut Child,
) -> Option<u32> {
    let child_pid = child.id();
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(id) = node_from_log(log) {
            return Some(id);
        }
        // Node first, then death: a publish-and-exit in the same tick still yields the id.
        // The keepalive `Child` owns what happens after that.
        match child.try_wait() {
            Ok(None) => {}
            // Last look: the node line may have landed between the two reads. Then stop.
            Ok(Some(status)) => {
                tracing::warn!(
                    pid = child_pid,
                    %status,
                    log = %log.display(),
                    "gamescope: the spawned process exited before publishing a PipeWire node — \
                     not waiting out the rest of the budget"
                );
                return node_from_log(log)
                    .or_else(|| find_gamescope_node(Scope::Spawned(child_pid)));
            }
            // ECHILD: the child was reaped elsewhere. Do not invent a death.
            Err(_) => {}
        }
        if Instant::now() >= deadline {
            return find_gamescope_node(Scope::Spawned(child_pid));
        }
        // The connect waits on this line, and a look is one read of a short log.
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// The [`PRIVATE_NODE`] id, else the public one. gamescope logs the private line first, so a
/// read that sees the public line sees both. Digits only: the lines are ANSI-colored. Read
/// lossily: the nested app's output shares the file.
fn node_from_log(log: &std::path::Path) -> Option<u32> {
    let log = String::from_utf8_lossy(&std::fs::read(log).ok()?).into_owned();
    [
        "private capture stream on node ID:",
        "stream available on node ID:",
    ]
    .iter()
    .find_map(|mark| {
        log.lines().rev().find_map(|line| {
            let tail = &line[line.find(mark)? + mark.len()..];
            let digits: String = tail.chars().filter(|c| c.is_ascii_digit()).collect();
            digits.parse().ok()
        })
    })
}

/// This instance's `GAMESCOPE_WAYLAND_DISPLAY` name, from `Running compositor on wayland
/// display 'gamescope-N'`. It is the seat key: [`xwayland_cursor_targets`] and
/// [`discover_session_display_env`] filter on it, because a concurrent seat's gamescope is
/// equally discoverable and taking the first match delivers one seat's launch (and cursor) to
/// another's screen.
pub(super) fn wayland_name_from_log(log: &std::path::Path) -> Option<String> {
    const MARK: &str = "Running compositor on wayland display ";
    let text = String::from_utf8_lossy(&std::fs::read(log).ok()?).into_owned();
    for line in text.lines().rev() {
        if let Some(pos) = line.find(MARK) {
            let tail = &line[pos + MARK.len()..];
            let name: String = tail
                .trim_start_matches(['\'', '"'])
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

/// A kept gamescope node vanishes when the nested game exits — missing id means recreate.
pub(super) fn gamescope_node_present(node_id: u32) -> bool {
    let Ok(out) = crate::proc::output_within(
        Command::new("pw-dump").arg(node_id.to_string()),
        PW_DUMP_BUDGET,
    ) else {
        // `pw-dump` unavailable: do not block reuse. `mark_failed` is the backstop.
        return true;
    };
    dump_has_node(out.status.success(), &out.stdout, node_id)
}

/// `pw-dump <id>` answers with the object, or with nothing at all (PipeWire 1.6) for an id that
/// is gone. Unparseable output counts as present.
fn dump_has_node(success: bool, stdout: &[u8], node_id: u32) -> bool {
    if success && stdout.trim_ascii().is_empty() {
        return false;
    }
    let Ok(dump) = serde_json::from_slice::<serde_json::Value>(stdout) else {
        return true;
    };
    dump.as_array()
        .map(|objs| {
            objs.iter().any(|o| {
                o.get("id").and_then(|i| i.as_u64()) == Some(node_id as u64)
                    && o.get("type").and_then(|t| t.as_str()) == Some("PipeWire:Interface:Node")
            })
        })
        .unwrap_or(true)
}

/// Which gamescope a lookup means. A seat's own spawn sits in this host's process tree, so only
/// [`Scope::Spawned`] can match it.
#[derive(Debug, Clone, Copy)]
pub(super) enum Scope<'a> {
    /// The gamescope this host spawned as `pid`, or a descendant of it.
    Spawned(u32),
    /// The gamescope inside this systemd user unit: a session the host launched.
    Unit(&'a str),
    /// The box's own session, attached to: outside this host's tree, a Game Mode unit first.
    Box,
}

impl Scope<'_> {
    /// Higher wins, `None` excludes. A node or socket without an owner pid ranks last.
    pub(super) fn rank(self, pid: Option<u32>) -> Option<u8> {
        let Some(pid) = pid else {
            return Some(0);
        };
        let cgroup = || std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
        match self {
            Scope::Spawned(root) => descends_from(pid, root).then_some(2),
            Scope::Unit(unit) => cgroup_names_unit(&cgroup(), unit).then_some(2),
            Scope::Box if descends_from(pid, std::process::id()) => None,
            Scope::Box => Some(if in_game_mode_unit(&cgroup()) { 2 } else { 1 }),
        }
    }
}

/// Game Mode's own units: ours, SteamOS's and gamescope-session-plus's.
fn in_game_mode_unit(cgroup: &str) -> bool {
    cgroup_names_unit(cgroup, SESSION_UNIT)
        || cgroup_names_unit(cgroup, STEAMOS_SESSION_UNIT)
        || cgroup
            .split(['/', '\n'])
            .any(|seg| seg.starts_with("gamescope-session-plus@") && seg.ends_with(".service"))
}

/// One PipeWire node from `pw-dump`, with the pid of the process that owns it.
#[derive(Debug, PartialEq, Eq)]
struct DumpNode {
    id: u32,
    name: String,
    class: String,
    pid: Option<u32>,
}

/// gamescope's nodes carry no pid of their own: it sits on the node's client (`client.id`),
/// where `pipewire.sec.pid` is the kernel's socket peer and wins over the self-reported one.
fn dump_nodes(objs: &[serde_json::Value]) -> Vec<DumpNode> {
    let props = |o: &serde_json::Value| o.get("info").and_then(|i| i.get("props")).cloned();
    let typed = |o: &serde_json::Value, t: &str| o.get("type").and_then(|v| v.as_str()) == Some(t);
    // PipeWire writes ids and pids as a string or an int, depending on version.
    let num = |p: &serde_json::Value, key: &str| -> Option<u32> {
        let v = p.get(key)?;
        let n = v.as_u64().or_else(|| v.as_str()?.parse().ok())?;
        u32::try_from(n).ok().filter(|n| *n > 0)
    };
    let text = |p: &serde_json::Value, key: &str| -> String {
        p.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let client_pid = |client: u32| -> Option<u32> {
        let o = objs.iter().find(|o| {
            typed(o, "PipeWire:Interface:Client")
                && o.get("id").and_then(|i| i.as_u64()) == Some(u64::from(client))
        })?;
        let p = props(o)?;
        num(&p, "pipewire.sec.pid").or_else(|| num(&p, "application.process.id"))
    };
    objs.iter()
        .filter(|o| typed(o, "PipeWire:Interface:Node"))
        .filter_map(|o| {
            let id = u32::try_from(o.get("id")?.as_u64()?).ok()?;
            let p = props(o).unwrap_or_default();
            let pid = num(&p, "application.process.id")
                .or_else(|| num(&p, "client.id").and_then(client_pid));
            Some(DumpNode {
                id,
                name: text(&p, "node.name"),
                class: text(&p, "media.class"),
                pid,
            })
        })
        .collect()
}

/// `node.name=gamescope` is on the adapter and the inner stream; only `Video/Source` is capturable.
/// Bare name match is the fallback for older gamescope that omits `media.class`.
pub(super) fn find_gamescope_node(scope: Scope<'_>) -> Option<u32> {
    best_node(&pw_nodes()?, scope)
}

/// Every node in `pw-dump`, with its owner's pid.
fn pw_nodes() -> Option<Vec<DumpNode>> {
    let out = crate::proc::output_within(&mut Command::new("pw-dump"), PW_DUMP_BUDGET).ok()?;
    let dump: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    Some(dump_nodes(dump.as_array()?))
}

/// The process that owns the PipeWire node `node_id`.
pub(super) fn node_pid(node_id: u32) -> Option<u32> {
    pw_nodes()?.into_iter().find(|n| n.id == node_id)?.pid
}

/// The node a `+pfhdr34` gamescope publishes for us. Steam's Game Recording reads the other one,
/// whose reliable frames would go to one link only.
const PRIVATE_NODE: &str = "gamescope-capture";

/// The capturable gamescope node `scope` ranks highest. A tie goes to [`PRIVATE_NODE`], then to
/// the first listed.
fn best_node(nodes: &[DumpNode], scope: Scope<'_>) -> Option<u32> {
    let best = |pick: &dyn Fn(&DumpNode) -> bool| -> Option<u32> {
        nodes
            .iter()
            .filter(|n| pick(n))
            .filter_map(|n| Some(((scope.rank(n.pid)?, n.name == PRIVATE_NODE), n.id)))
            .fold(None, |acc: Option<((u8, bool), u32)>, (r, id)| match acc {
                Some((best, _)) if best >= r => acc,
                _ => Some((r, id)),
            })
            .map(|(_, id)| id)
    };
    if let Some(id) = best(&|n| n.class == "Video/Source" && n.name.contains("gamescope")) {
        return Some(id);
    }
    let id = best(&|n| n.name == "gamescope")?;
    tracing::warn!(
        node_id = id,
        "gamescope node has no media.class=Video/Source tag — capturing it anyway"
    );
    Some(id)
}

/// Live EIS socket name under `XDG_RUNTIME_DIR` (`gamescope-<display>-ei`) of the gamescope in
/// `scope`. Stale sockets linger, so only a successful `connect()` counts; then the best
/// [`Scope::rank`] of the listener's pid, then the newest mtime.
/// Returns the bare name — the injector resolves it the same way libei resolves `LIBEI_SOCKET`.
pub(super) fn find_gamescope_eis_socket(scope: Scope<'_>) -> Option<String> {
    let runtime = pf_host_config::session::runtime_dir()?;
    let mut live: Vec<(u8, std::time::SystemTime, String)> = Vec::new();
    for entry in std::fs::read_dir(&runtime).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // The EIS socket itself, not its `.lock` sidecar or the bare Wayland socket.
        if !(name.starts_with("gamescope-") && name.ends_with("-ei")) {
            continue;
        }
        // Connectable == a live listener; a dead session's socket refuses.
        let Ok(stream) = std::os::unix::net::UnixStream::connect(entry.path()) else {
            continue;
        };
        let Some(rank) = scope.rank(crate::proc::listener_pid(&stream)) else {
            continue;
        };
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        live.push((rank, mtime, name));
    }
    live.into_iter()
        .max_by_key(|(rank, mtime, _)| (*rank, *mtime))
        .map(|(_, _, n)| n)
}

/// No version warning — that belongs on the create path.
pub(crate) fn is_available() -> bool {
    crate::proc::output_within(
        Command::new(gamescope_bin()).arg("--version"),
        VERSION_PROBE_BUDGET,
    )
    .map(|o| o.status.success())
    .unwrap_or(false)
}

/// Whether the gamescope this host starts is installed. Starts no process, unlike [`is_available`].
pub(crate) fn is_installed() -> bool {
    // An absolute `gamescope_bin` replaces each `PATH` entry it is joined to.
    which_in_path(gamescope_bin()).is_some()
}

/// An absolute path when one resolves, since the session-plus wrapper and the SteamOS PATH shim
/// run outside this `PATH`. Rungs: `PUNKTFUNK_GAMESCOPE_BIN` (taken as given) →
/// `punktfunk-gamescope` on `PATH`, then beside the host → stock `gamescope` on `PATH`, else the
/// bare name. A SteamOS seat's host finds the owner's build only beside itself.
pub(crate) fn gamescope_bin() -> &'static str {
    static BIN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BIN.get_or_init(|| {
        // Shared env lock: a concurrent session `set_var` must not race this read.
        let over = crate::with_env_lock(|| std::env::var("PUNKTFUNK_GAMESCOPE_BIN").ok())
            .filter(|s| !s.trim().is_empty());
        if let Some(path) = over {
            tracing::info!(bin = %path, "gamescope: PUNKTFUNK_GAMESCOPE_BIN override");
            return path;
        }
        let host_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.to_string_lossy().into_owned()));
        if let Some(path) = which_in_path("punktfunk-gamescope")
            .or_else(|| which_in(host_dir.as_deref()?, "punktfunk-gamescope"))
        {
            tracing::info!(
                bin = %path,
                "gamescope: using the punktfunk build (10-bit HDR capture available)"
            );
            return path;
        }
        which_in_path("gamescope").unwrap_or_else(|| "gamescope".to_string())
    })
    .as_str()
}

/// Where our packages put `gamescopereaper`, which gamescope `execvp`s for every child it starts.
/// The distro's gamescope owns `/usr/bin/gamescopereaper`, so ours stays out of `/usr/bin`.
pub(super) const REAPER_DIR: &str = "/usr/lib/punktfunk/gamescope";

/// `PATH` for a gamescope we start, [`REAPER_DIR`] first; `None` when no package installed it.
pub(super) fn reaper_path_env() -> Option<String> {
    if !std::path::Path::new(REAPER_DIR)
        .join("gamescopereaper")
        .is_file()
    {
        return None;
    }
    let path = crate::with_env_lock(|| std::env::var("PATH").ok()).unwrap_or_default();
    Some(prepend_path_dir(REAPER_DIR, &path))
}

fn prepend_path_dir(dir: &str, path: &str) -> String {
    if path.is_empty() {
        dir.to_owned()
    } else {
        format!("{dir}:{path}")
    }
}

/// `--mangoapp` makes gamescope exec this name from its `PATH`, which is ours plus [`REAPER_DIR`].
pub(super) fn mangoapp_installed() -> bool {
    which_in_path("mangoapp").is_some()
}

/// A bare name would look resolved and then fail at spawn.
fn which_in_path(name: &str) -> Option<String> {
    which_in(&crate::with_env_lock(|| std::env::var("PATH").ok())?, name)
}

/// The first executable `name` in a `:`-separated list of directories.
fn which_in(dirs: &str, name: &str) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    for dir in dirs.split(':').filter(|d| !d.is_empty()) {
        let cand = std::path::Path::new(dir).join(name);
        let Ok(md) = std::fs::metadata(&cand) else {
            continue;
        };
        if md.is_file() && md.permissions().mode() & 0o111 != 0 {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    None
}

/// A probe's answer, kept for the process once it answered. A probe that could not run
/// (its budget passed, no binary) returns `miss` and is asked again next time. A kept miss
/// would leave the host with no HDR, no in-node cursor and no custom refresh until a restart.
pub(super) fn remember_once<T: Copy>(
    cell: &std::sync::OnceLock<T>,
    probe: impl FnOnce() -> Option<T>,
    miss: T,
) -> T {
    if let Some(v) = cell.get() {
        return *v;
    }
    match probe() {
        Some(v) => *cell.get_or_init(|| v),
        None => miss,
    }
}

/// Process-cached `+pfhdr<N>` (`packaging/gamescope/README.md`). `0` is stock.
/// Bit depth and cursor compositing are locked before the display exists, so this
/// is asked once it answers ([`remember_once`]). Monotonic: each capability below names its
/// floor, and `packaging/gamescope/README.md` has the full level table.
fn gamescope_patch_level() -> u32 {
    static LEVEL: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    remember_once(
        &LEVEL,
        || {
            let out = crate::proc::output_within(
                Command::new(gamescope_bin()).arg("--version"),
                VERSION_PROBE_BUDGET,
            )
            .map_err(|e| {
                tracing::warn!(error = %e, bin = %gamescope_bin(),
                "gamescope --version did not answer — the patch level is unknown for this \
                 connect (SDR, host cursor) and is asked again on the next one");
            })
            .ok()?;
            // Banner is stderr on some builds, stdout on others (same split as the version gate).
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let level = parse_patch_level(&text);
            if level > 0 {
                tracing::info!(
                    bin = %gamescope_bin(),
                    level,
                    "gamescope carries the punktfunk patch set — HDR capture, and (level 2+) the \
                     cursor composited into the capture stream"
                );
            } else {
                // INFO, matching the capable branch: it says why `capture_supports_hdr` is false.
                tracing::info!(
                    bin = %gamescope_bin(),
                    "gamescope has no {PFHDR_MARKER} marker — sessions on this backend stay 8-bit SDR \
                     with a host-composited cursor (install punktfunk-gamescope for HDR)"
                );
            }
            Some(level)
        },
        0,
    )
}

/// 10-bit BT.2020/PQ on the PipeWire node (patch level ≥ 1).
pub(crate) fn gamescope_hdr_capable() -> bool {
    gamescope_patch_level() >= 1 && !flags_lost()
}

/// `--pipewire-composite-cursor`. Then the host skips XFixes blend, which is what
/// lets the encoder take the zero-CSC RGB-direct source (no blend stage).
pub(crate) fn gamescope_can_composite_cursor() -> bool {
    gamescope_patch_level() >= 2 && !flags_lost()
}

/// The seat publishes the `XKB_DEFAULT_*` keymap. Below this, `wlserver_keyboardfocus()`
/// re-binds a keymap-less stub, so every client keeps built-in `us`. Headless has no
/// libinput device to recover; injected keys are US-positional.
pub(crate) fn gamescope_honours_xkb_env() -> bool {
    gamescope_patch_level() >= 8 && !flags_lost()
}

/// `--custom-refresh-rates`. Below this, a headless connector returns empty
/// `GetModes()` / `GetValidDynamicRefreshRates()` and reports INTERNAL, so Steam
/// shows one rate (the `-r` / 60 Hz default) and no resolutions.
pub(crate) fn gamescope_can_offer_refresh_rates() -> bool {
    gamescope_patch_level() >= 3 && !flags_lost()
}

/// `--pipewire-composite-external-overlay`. No host-side substitute: mangoapp
/// lives in someone else's overlay window.
pub(crate) fn gamescope_can_composite_external_overlay() -> bool {
    gamescope_patch_level() >= 4 && !flags_lost()
}

/// Paint-on-commit with a persistent game-rate limit. Level 9 loses the CLI limit during
/// refresh updates; only level 10+ may receive the paired `adaptive_sync_args` flags.
pub(crate) fn gamescope_paints_on_commit() -> bool {
    gamescope_patch_level() >= 10 && !flags_lost()
}

/// The capture node lists tiled modifiers and fixates the one the consumer keeps. Below
/// this its single LINEAR choice fixates our default, so a tiled default fails the link.
pub(crate) fn gamescope_offers_tiled_capture() -> bool {
    gamescope_patch_level() >= 21 && !flags_lost()
}

/// A planar (NV12/P010) capture composites through device memory. Below this its RGB
/// intermediate sits in system RAM, and on a discrete GPU every frame crosses PCIe twice.
pub(crate) fn gamescope_planar_capture_in_vram() -> bool {
    gamescope_patch_level() >= 25 && !flags_lost()
}

/// A planar capture lists tiled modifiers too. Below this it lists LINEAR alone, which
/// fixates our default as [`gamescope_offers_tiled_capture`] says.
pub(crate) fn gamescope_offers_tiled_planar_capture() -> bool {
    gamescope_patch_level() >= 40 && !flags_lost()
}

/// The 10-bit capture formats are offered under BT.709 as well as PQ. Below this every 10-bit
/// negotiation is HDR, so a 10-bit SDR session captures 8-bit and the encoder widens it.
pub(crate) fn gamescope_captures_sdr10() -> bool {
    gamescope_patch_level() >= 26 && !flags_lost()
}

/// `-r` reads a decimal and the frame limiter paces off the exact refresh. Below this a
/// gamescope refuses a refresh with a fraction and does not start.
pub(crate) fn gamescope_runs_exact_rates() -> bool {
    gamescope_patch_level() >= 37 && !flags_lost()
}

/// `GAMESCOPE_SET_OUTPUT_MODE`. Below this a spawn serves the one mode it was started at, and
/// a client asking for another retires it.
pub(crate) fn gamescope_can_resize_output() -> bool {
    gamescope_patch_level() >= 19 && !flags_lost()
}

/// A Game Mode session takes `GAMESCOPE_SET_OUTPUT_MODE`: Steam's own Xwayland keeps the
/// output's size (level 45) and the frame limit follows its rate (level 47). Below this a
/// session asked for another mode is launched again.
pub(crate) fn gamescope_can_resize_game_mode() -> bool {
    gamescope_patch_level() >= 47 && !flags_lost()
}

/// A capture that attaches again gets a first frame of a window that stands still. A stream
/// stops its capture while its gamescope is resized, and below this a still game would leave
/// it without a picture.
pub(crate) fn gamescope_resizes_under_a_stream() -> bool {
    gamescope_patch_level() >= 57 && !flags_lost()
}

/// `--output-size-mm` and `GAMESCOPE_SET_OUTPUT_SIZE_MM`. Below this a gamescope refuses the
/// flag and does not start.
pub(crate) fn gamescope_takes_output_size() -> bool {
    gamescope_patch_level() >= 44 && !flags_lost()
}

/// The resize lands on the compositor's next pass, so this is tens of milliseconds. A connect
/// that gives up here costs a cold spawn, which is Steam's 13–30 s boot again.
const RESIZE_BUDGET: Duration = Duration::from_secs(2);

/// Move a running gamescope to `mode`, on `seat`'s own Xwayland, with no capture on it. `false`
/// leaves it at the mode it has: no seat key, no display of that seat, a compositor that never
/// interned the atom, or the budget spent.
///
/// `seat` is required. Every gamescope on the box answers this atom, and resizing the first one
/// found resizes another player's screen.
pub(crate) fn resize_kept_output(seat: Option<&str>, mode: crate::Mode) -> bool {
    let Some(seat) = seat else {
        return false;
    };
    // `-r` at spawn is `game_hz`, so the resize asks for the rate a fresh spawn would.
    let want = [mode.width, mode.height, super::game_mhz(mode)];
    xwayland_cursor_targets(Some(seat))
        .into_iter()
        .any(|(dpy, _xauth)| set_output_mode(&dpy, want))
}

/// The size the gamescope on `seat` runs at now, as it reports it. `None` for a gamescope below
/// [`gamescope_can_resize_output`]: it reports none, and its flags still name its size.
pub(super) fn live_output_size(seat: &str) -> Option<(u32, u32)> {
    xwayland_cursor_targets(Some(seat))
        .into_iter()
        .find_map(|(dpy, _xauth)| root_cardinals(&dpy, b"GAMESCOPE_OUTPUT_MODE_FEEDBACK"))
        .and_then(|mode| Some((*mode.first()?, *mode.get(1)?)))
}

/// Ask `display`'s gamescope for `want` (width, height, refresh in mHz) and wait for it to
/// report that mode in effect. The feedback atom is published from the pass that remade the
/// output and nudged the capture, so this is the resize landing, not the request being taken.
fn set_output_mode(display: &str, want: [u32; 3]) -> bool {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::wrapper::ConnectionExt as _;
    let Some((conn, root)) = root_atoms(display) else {
        return false;
    };
    let intern = |name: &[u8]| -> u32 {
        conn.intern_atom(true, name)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.atom)
            .unwrap_or(0)
    };
    // Never interned: this gamescope carries no runtime resize, whatever its banner said.
    let (ask, feedback) = (
        intern(b"GAMESCOPE_SET_OUTPUT_MODE"),
        intern(b"GAMESCOPE_OUTPUT_MODE_FEEDBACK"),
    );
    if ask == 0 || feedback == 0 {
        return false;
    }
    let send = |mode: &[u32]| {
        conn.change_property32(PropMode::REPLACE, root, ask, AtomEnum::CARDINAL, mode)
            .ok()
            .and_then(|c| c.check().ok())
            .is_some()
    };
    let applied = || -> Option<Vec<u32>> {
        conn.get_property(false, root, feedback, AtomEnum::CARDINAL, 0, 3)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|p| p.value32().map(|v| v.collect()))
    };
    let before = applied().filter(|mode| mode.len() == want.len());
    if !send(&want) {
        return false;
    }
    let deadline = Instant::now() + RESIZE_BUDGET;
    loop {
        if applied().as_deref() == Some(&want[..]) {
            return true;
        }
        if Instant::now() >= deadline {
            // gamescope reads the atom when it gets to it: a late pass keeps the mode it has.
            if let Some(before) = before {
                send(&before);
            }
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Tell the gamescope on `seat` the size its picture has on the screen now showing it, in
/// millimetres. Its display reports that size, and Steam scales its interface for it. `None`
/// is a screen that states no size.
///
/// `seat` is required, as in [`resize_kept_output`]. A gamescope that never interned the atom
/// keeps the size it was started with.
pub(crate) fn set_output_size(seat: Option<&str>, mm: Option<(u16, u16)>) {
    let Some(seat) = seat else {
        return;
    };
    let (w, h) = mm.unwrap_or_default();
    let told = xwayland_cursor_targets(Some(seat))
        .into_iter()
        .any(|(dpy, _xauth)| set_output_size_on(&dpy, [w.into(), h.into()]));
    tracing::debug!(
        seat,
        w_mm = w,
        h_mm = h,
        told,
        "gamescope: client screen size"
    );
}

/// Write `mm` to `display`'s root window. `false`: no such display, or its gamescope has no
/// such atom.
fn set_output_size_on(display: &str, mm: [u32; 2]) -> bool {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::wrapper::ConnectionExt as _;
    let Some((conn, root)) = root_atoms(display) else {
        return false;
    };
    let atom = conn
        .intern_atom(true, b"GAMESCOPE_SET_OUTPUT_SIZE_MM")
        .ok()
        .and_then(|c| c.reply().ok())
        .map_or(0, |r| r.atom);
    atom != 0
        && conn
            .change_property32(PropMode::REPLACE, root, atom, AtomEnum::CARDINAL, &mm)
            .ok()
            .and_then(|c| c.check().ok())
            .is_some()
}

/// The seat key of the gamescope in `scope`: its Wayland display's name, which its EIS socket
/// carries with `-ei` appended.
pub(super) fn seat_in(scope: Scope<'_>) -> Option<String> {
    find_gamescope_eis_socket(scope)?
        .strip_suffix("-ei")
        .map(str::to_string)
}

/// Latched when a spawn's gamescope did not receive our flags.
/// Indirect modes (`GAMESCOPE_BIN` / PATH shim) can exec the distro binary;
/// the retry then plans SDR host-composited instead of promising HDR it lacks.
fn flags_lost() -> bool {
    FLAGS_LOST.load(std::sync::atomic::Ordering::Relaxed)
}

/// Latch [`flags_lost`]. One-way: nothing we can observe proves the next session is better.
pub(crate) fn note_spawn_flags_lost() {
    FLAGS_LOST.store(true, std::sync::atomic::Ordering::Relaxed);
}

static FLAGS_LOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `+pfhdr` prefix in the `--version` banner (`packaging/gamescope/README.md`).
const PFHDR_MARKER: &str = "+pfhdr";

/// `+pfhdr<N>` in `banner`, or `0`. Too low drops HDR; too high promises a cursor nobody paints.
fn parse_patch_level(banner: &str) -> u32 {
    banner
        .find(PFHDR_MARKER)
        .map(|i| &banner[i + PFHDR_MARKER.len()..])
        .map(|tail| {
            tail.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .and_then(|digits| digits.parse().ok())
        .unwrap_or(0)
}

/// `X.Y.Z` of `bin`. Split from [`check_gamescope_version`] so the WSI check can compare
/// two binaries; `None` there means leave the layer alone, not assume old.
pub(super) fn gamescope_version_of(bin: &std::path::Path) -> Option<(u32, u32, u32)> {
    let out = crate::proc::output_within(Command::new(bin).arg("--version"), VERSION_PROBE_BUDGET)
        .ok()?;
    // Same stdout/stderr split as the version gate.
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    parse_version(&text)
}

/// Below 3.16.22, headless PipeWire capture deadlocks against PipeWire ≥ 1.6 and head-blocks the daemon.
const MIN_GAMESCOPE: (u32, u32, u32) = (3, 16, 22);

/// First version whose `paint_pipewire()` includes the Steam overlay (`ccd62074` + `f8b33d38`).
/// Below this the overlay never reaches the node. Cursor and mangoapp stay out on stock
/// gamescope; those are patch flags, not this floor.
const MIN_GAMESCOPE_OVERLAY: (u32, u32, u32) = (3, 16, 23);

/// Warn below [`MIN_GAMESCOPE`] / [`MIN_GAMESCOPE_OVERLAY`], once per host: the binary does
/// not change under a running host, and the exec would otherwise run on every bare-spawn connect.
pub(super) fn check_gamescope_version() -> Option<(u32, u32, u32)> {
    static CHECKED: std::sync::OnceLock<Option<(u32, u32, u32)>> = std::sync::OnceLock::new();
    *CHECKED.get_or_init(check_gamescope_version_now)
}

/// Parse failure is silent — diagnostic, not a gate.
fn check_gamescope_version_now() -> Option<(u32, u32, u32)> {
    let out = crate::proc::output_within(
        Command::new(gamescope_bin()).arg("--version"),
        VERSION_PROBE_BUDGET,
    )
    .ok()?;
    // Banner is stderr on some builds, stdout on others.
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let ver = parse_version(&text)?;
    if ver < MIN_GAMESCOPE {
        tracing::warn!(
            found = %format!("{}.{}.{}", ver.0, ver.1, ver.2),
            min = %format!("{}.{}.{}", MIN_GAMESCOPE.0, MIN_GAMESCOPE.1, MIN_GAMESCOPE.2),
            "gamescope is older than the minimum for reliable headless capture — expect a \
             capture deadlock against PipeWire ≥ 1.6 (a wedged link head-blocks the daemon); \
             upgrade gamescope or use PUNKTFUNK_COMPOSITOR=kwin|mutter"
        );
    } else if ver < MIN_GAMESCOPE_OVERLAY {
        tracing::warn!(
            found = %format!("{}.{}.{}", ver.0, ver.1, ver.2),
            min = %format!(
                "{}.{}.{}",
                MIN_GAMESCOPE_OVERLAY.0, MIN_GAMESCOPE_OVERLAY.1, MIN_GAMESCOPE_OVERLAY.2
            ),
            "gamescope is older than the first version that paints the Steam overlay (Shift+Tab / \
             Quick Access Menu) into its PipeWire node — the overlay will be absent from the \
             stream until you upgrade gamescope (the cursor is composited host-side regardless)"
        );
    }
    Some(ver)
}

fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    for token in text.split(|c: char| !(c.is_ascii_digit() || c == '.')) {
        let mut parts = token.split('.');
        let (a, b, c) = (parts.next()?, parts.next(), parts.next());
        let (Some(b), Some(c)) = (b, c) else { continue };
        if let (Ok(a), Ok(b), Ok(c)) = (a.parse(), b.parse(), c.parse()) {
            return Some((a, b, c));
        }
    }
    None
}

/// A gamescope we didn't spawn, for this uid. Our own bare-spawns are children of this process
/// (ppid walk), so one client's nested gamescope never makes the next client attach to it.
pub fn foreign_gamescope_running() -> bool {
    #[cfg(test)]
    if let Some(shown) = crate::fake::shown_kind() {
        return shown == crate::ActiveKind::Gaming;
    }
    let our_pid = std::process::id();
    crate::proc::own_pids().any(|(pid, path)| {
        // Resolved name: nixpkgs wraps gamescope, so the kernel reports `.gamescope-wrap`.
        crate::proc::match_name(&path)
            .is_some_and(|comm| matches!(comm.as_str(), "gamescope" | "gamescope-wl"))
            // A killed gamescope its parent has not reaped serves no node to attach to.
            && crate::proc::pid_alive(pid)
            && !descends_from(pid, our_pid)
    })
}

/// Walk the ppid chain. Hop cap so a racing/exiting process cannot loop us.
pub(super) fn descends_from(mut pid: u32, ancestor: u32) -> bool {
    for _ in 0..64 {
        if pid == ancestor {
            return true;
        }
        if pid <= 1 {
            return false;
        }
        let Some(ppid) = crate::proc::ppid(pid) else {
            return false;
        };
        pid = ppid;
    }
    false
}

/// Every nested Xwayland `(DISPLAY, XAUTHORITY)` ONE seat exposes. Gaming Mode uses two
/// (`--xwayland-count`); the pointer lives on whichever is focused, so the XFixes source connects
/// to all of that seat's. `seat` is the instance's `GAMESCOPE_WAYLAND_DISPLAY`; `None` keeps every
/// gamescope, which is only right when the caller has no seat to be wrong about.
///
/// Several threads poll this. A sweep lists `/proc` and reads each pid's start tick; `environ`
/// is read once per process ([`refresh_envs`]).
#[cfg(target_os = "linux")]
pub(crate) fn xwayland_cursor_targets(seat: Option<&str>) -> Vec<(String, Option<String>)> {
    static ENVS: std::sync::LazyLock<std::sync::Mutex<EnvCache>> =
        std::sync::LazyLock::new(Default::default);
    let live: Vec<(u32, u64)> = crate::proc::own_pids()
        .filter_map(|(pid, _)| Some((pid, crate::proc::start_ticks(pid)?)))
        .collect();
    let mut cache = ENVS.lock().unwrap_or_else(|e| e.into_inner());
    let envs = refresh_envs(&mut cache, &live, |pid| {
        crate::proc::display_env(std::path::Path::new(&format!("/proc/{pid}")))
    });
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    for env in envs {
        // A sandboxed client rewrites the seat name to a bind path (`/run/pressure-vessel/…`), so
        // it never matches. That is fine: the un-sandboxed members — the wrapper, `steam.sh`, the
        // splash — all carry the real name, and one is enough.
        let on_seat = env
            .gamescope_wayland
            .as_deref()
            .is_some_and(|v| seat.is_none_or(|want| v == want));
        let (true, Some(d)) = (on_seat, env.display.clone()) else {
            continue;
        };
        // Distinct DISPLAY only; prefer the first non-empty XAUTHORITY seen for it.
        match out.iter_mut().find(|(dd, _)| *dd == d) {
            Some((_, xa)) if xa.is_none() => *xa = env.xauthority.clone(),
            Some(_) => {}
            None => out.push((d, env.xauthority.clone())),
        }
    }
    out
}

/// `environ` by pid, with the start tick it was read at. `None`: unreadable, not asked again.
/// A process that `exec`s keeps its start tick, so one of the seat's several members is enough.
type EnvCache = std::collections::HashMap<u32, (u64, Option<DisplayEnv>)>;

/// Brings `cache` to `live` (`(pid, start ticks)`) and returns each readable env in `live` order.
/// `read` runs only for a pid that is new or has a different start tick; a pid not in `live`
/// leaves the cache.
fn refresh_envs<'a>(
    cache: &'a mut EnvCache,
    live: &[(u32, u64)],
    mut read: impl FnMut(u32) -> Option<DisplayEnv>,
) -> Vec<&'a DisplayEnv> {
    let now: std::collections::HashMap<u32, u64> = live.iter().copied().collect();
    cache.retain(|pid, (start, _)| now.get(pid) == Some(start));
    for &(pid, start) in live {
        cache.entry(pid).or_insert_with(|| (start, read(pid)));
    }
    let cache = &*cache;
    live.iter()
        .filter_map(|(pid, _)| cache[pid].1.as_ref())
        .collect()
}

/// The env of a same-uid process on `seat` — matched by its `GAMESCOPE_WAYLAND_DISPLAY`, the one
/// variable sure to be there. With `seat` `None` it
/// takes the first gamescope in `/proc`, which on a multi-seat host launches into somebody else's
/// session.
pub(super) fn discover_session_display_env(seat: Option<&str>) -> Option<crate::proc::DisplayEnv> {
    crate::proc::own_pids()
        .filter_map(|(_, path)| crate::proc::display_env(&path))
        .find(|env| {
            let on = env.gamescope_wayland.as_deref();
            on.is_some_and(|v| seat.is_none_or(|want| v == want))
        })
}

#[cfg(test)]
mod hdr_content {
    use super::*;

    const GAME: u32 = 1091500;
    const STEAM: u32 = 769;

    /// HDR at once; the Steam UI over a running HDR game keeps it; the game ending, or leaving
    /// HDR itself, drops it after the hold.
    #[test]
    fn hdr_holds_while_the_app_that_showed_it_runs() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut c = HdrContent::default();
        assert!(!c.step(false, Some(STEAM), |_| true, at(0)), "nothing HDR");
        assert!(c.step(true, Some(GAME), |_| true, at(1)));
        assert!(
            c.step(false, Some(STEAM), |_| true, at(60)),
            "Steam UI over it"
        );
        assert!(!c.step(false, Some(STEAM), |_| false, at(61)), "it ended");

        assert!(c.step(true, Some(GAME), |_| true, at(80)));
        assert!(
            c.step(false, Some(GAME), |_| true, at(81)),
            "swapchain rebuilt"
        );
        assert!(c.step(true, Some(GAME), |_| true, at(82)));
        assert!(c.step(false, Some(GAME), |_| true, at(83)));
        assert!(
            !c.step(false, Some(GAME), |_| true, at(86)),
            "the game left HDR"
        );
    }

    /// An app Steam does not name has only the hold.
    #[test]
    fn an_unnamed_app_has_only_the_hold() {
        let t0 = Instant::now();
        let mut c = HdrContent::default();
        assert!(c.step(true, None, |_| false, t0));
        assert!(c.step(false, None, |_| false, t0 + Duration::from_secs(2)));
        assert!(!c.step(false, None, |_| false, t0 + HDR_HOLD));
    }
}

#[cfg(test)]
mod live_probe {
    /// Reads the atoms off a real `--steam` gamescope. Ignored: needs one running.
    #[test]
    #[ignore]
    fn steam_atoms_are_readable() {
        let targets = super::xwayland_cursor_targets(None);
        assert!(!targets.is_empty(), "no gamescope Xwayland found");
        assert!(
            targets.iter().any(|(d, _)| super::focused_app(d).is_some()),
            "no display answered GAMESCOPE_FOCUSED_APP — the empty-token connect failed"
        );
    }

    /// Reads the HDR feedback off a real gamescope. Ignored: needs one running.
    #[test]
    #[ignore]
    fn hdr_content_is_readable() {
        let content = super::HdrContent::default().poll(None);
        assert!(content.is_some(), "no gamescope answered");
    }

    /// With two gamescopes up, the seat key must select exactly one. Ignored: needs both.
    #[test]
    #[ignore]
    fn seat_key_selects_one_gamescope() {
        let all = super::xwayland_cursor_targets(None);
        assert!(all.len() >= 2, "need two live gamescopes for this probe");
        for var in ["PF_SEAT_A", "PF_SEAT_B"] {
            let Ok(seat) = std::env::var(var) else {
                continue;
            };
            let scoped = super::xwayland_cursor_targets(Some(&seat));
            assert_eq!(scoped.len(), 1, "{seat} did not select exactly one display");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{node_from_log, wayland_name_from_log};

    /// A resumed game goes ahead of what is shown, be it another game or Steam's own page (769).
    /// What Steam keeps in front of its own choice (413091) stays there.
    #[test]
    fn a_resumed_game_goes_ahead_of_the_app_shown_now() {
        let ahead = |list: &[u32], shown| super::ahead_of(list, 1478500, shown);
        let game = ahead(&[413091, 1170570, 769], Some(1170570));
        assert_eq!(game, [413091, 1478500, 1170570, 769]);
        let page = ahead(&[413091, 769, 1170570, 1478500], Some(769));
        assert_eq!(page, [413091, 1478500, 769, 1170570]);
        assert_eq!(ahead(&[769], None), [1478500, 769]);
    }

    #[test]
    fn a_launch_names_the_app_gamescope_shows() {
        let app = |cmd| super::gameid_from_launch(cmd).map(super::shown_app_id);
        assert_eq!(app("steam steam://rungameid/1478500"), Some(1478500));
        let shortcut = "steam steam://rungameid/13835058055282163712";
        assert_eq!(app(shortcut), Some(3221225472));
        assert_eq!(super::steam_appid_from_launch(shortcut), None);
        assert_eq!(app("lutris lutris:rungameid/42"), None);
    }

    /// Steam owns the desk only in a gamescope session whose root carries its atom and with this
    /// home's Steam running; a desktop never reads the X root.
    #[test]
    fn steam_owns_the_desk_only_in_its_own_gamescope() {
        use crate::ActiveKind::{DesktopKde, Gaming, None as Nothing};
        let owns = |kind, atom: bool, steam: bool| super::owns_desk(kind, || atom, || steam);
        assert!(owns(Gaming, true, true));
        assert!(!owns(Gaming, false, true), "a gamescope a person started");
        assert!(!owns(Gaming, true, false), "Steam is not running");
        assert!(!owns(DesktopKde, true, true));
        assert!(!owns(Nothing, true, true));
        let read = |_: bool| -> bool { panic!("a desktop reads no gamescope atom") };
        assert!(!super::owns_desk(DesktopKde, || read(true), || read(true)));
    }

    /// `environ` is read once per `(pid, start ticks)`: a steady sweep reads nothing, a restarted
    /// pid reads again, a gone pid leaves the cache.
    #[test]
    fn the_env_cache_reads_a_process_once_per_start_tick() {
        use super::{refresh_envs, DisplayEnv, EnvCache};
        // Pid 9 is unreadable (another uid's, or gone mid-sweep).
        fn sweep(cache: &mut EnvCache, live: &[(u32, u64)]) -> (Vec<Option<String>>, Vec<u32>) {
            let mut reads = Vec::new();
            let envs = refresh_envs(cache, live, |pid| {
                reads.push(pid);
                (pid != 9).then(|| DisplayEnv {
                    display: Some(format!(":{pid}")),
                    ..Default::default()
                })
            });
            (envs.iter().map(|e| e.display.clone()).collect(), reads)
        }
        let shown = |ds: &[&str]| -> Vec<Option<String>> {
            ds.iter().map(|d| Some(d.to_string())).collect()
        };
        let mut cache = EnvCache::new();

        let (envs, reads) = sweep(&mut cache, &[(1, 10), (2, 20), (9, 90)]);
        assert_eq!((envs, reads), (shown(&[":1", ":2"]), vec![1, 2, 9]));

        // Steady state, the unreadable one included: no read at all.
        let (envs, reads) = sweep(&mut cache, &[(1, 10), (2, 20), (9, 90)]);
        assert_eq!((envs, reads), (shown(&[":1", ":2"]), vec![]));

        // Pid 2 restarted (an earlier tick counts too): read again, the rest stay cached.
        let (envs, reads) = sweep(&mut cache, &[(1, 10), (2, 5), (9, 90)]);
        assert_eq!((envs, reads), (shown(&[":1", ":2"]), vec![2]));

        // Pids 2 and 9 left: the cache forgets them, and a pid that returns is read afresh.
        let (_, reads) = sweep(&mut cache, &[(1, 10)]);
        assert!(reads.is_empty());
        assert_eq!(cache.len(), 1);
        let (_, reads) = sweep(&mut cache, &[(1, 10), (2, 5)]);
        assert_eq!(reads, vec![2]);
    }

    /// A probe that could not run is not an answer: the next connect asks again, and the
    /// first real answer is the one kept.
    #[test]
    fn a_probe_that_could_not_answer_is_asked_again() {
        let cell = std::sync::OnceLock::new();
        assert_eq!(super::remember_once(&cell, || None, 0), 0);
        assert_eq!(super::remember_once(&cell, || Some(3), 0), 3);
        assert_eq!(
            super::remember_once(&cell, || None, 0),
            3,
            "kept once answered"
        );
    }

    /// The spawn log carries the nested app's output. One byte that is not UTF-8 must not
    /// hide gamescope's own node and seat lines behind it.
    #[test]
    fn the_spawn_log_is_read_past_a_byte_that_is_not_utf8() {
        let dir = std::env::temp_dir().join(format!("pf-gs-log-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let log = dir.join("spawn.log");
        std::fs::write(
            &log,
            b"\xff\xfe fixme:\nRunning compositor on wayland display 'gamescope-3'\n\
              stream available on node ID: 42\n",
        )
        .unwrap();
        assert_eq!(node_from_log(&log), Some(42));
        assert_eq!(wayland_name_from_log(&log).as_deref(), Some("gamescope-3"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::{
        best_node, dump_nodes, in_game_mode_unit, parse_patch_level, parse_version,
        prepend_path_dir, steam_appid_from_launch, Scope, MIN_GAMESCOPE, MIN_GAMESCOPE_OVERLAY,
    };

    const SLICE: &str = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/";

    #[test]
    fn game_mode_units_are_ours_steamos_and_session_plus() {
        assert!(in_game_mode_unit(&format!(
            "{SLICE}punktfunk-gamescope.service"
        )));
        assert!(in_game_mode_unit(&format!(
            "{SLICE}gamescope-session.service"
        )));
        assert!(in_game_mode_unit(&format!(
            "{SLICE}gamescope-session-plus@steam.service"
        )));
        // A seat's gamescope runs in the host's own unit.
        assert!(!in_game_mode_unit(&format!(
            "{SLICE}punktfunk-host.service"
        )));
        assert!(!in_game_mode_unit(&format!(
            "{SLICE}app-gnome-gamescope-4242.scope"
        )));
    }

    #[test]
    fn the_box_scope_never_admits_this_hosts_own_tree() {
        let me = std::process::id();
        assert_eq!(Scope::Box.rank(Some(me)), None);
        assert_eq!(Scope::Spawned(me).rank(Some(me)), Some(2));
        assert_eq!(Scope::Unit("no-such-unit-here").rank(Some(me)), None);
        // An owner pid nobody reported ranks below every matched one.
        assert_eq!(Scope::Box.rank(None), Some(0));
        assert_eq!(Scope::Unit("no-such-unit-here").rank(None), Some(0));
    }

    /// A seat's node listed first, the box's second; only the clients carry pids.
    fn seat_then_box(seat_pid: u32, box_pid: u32) -> Vec<serde_json::Value> {
        let node = |id: u32, client: u32| {
            serde_json::json!({"id": id, "type": "PipeWire:Interface:Node", "info": {"props": {
                "node.name": "gamescope", "media.class": "Video/Source", "client.id": client}}})
        };
        let client = |id: u32, pid: u32| {
            serde_json::json!({"id": id, "type": "PipeWire:Interface:Client", "info": {"props": {
                "pipewire.sec.pid": pid, "application.process.id": "1"}}})
        };
        vec![
            node(78, 40),
            node(91, 41),
            client(40, seat_pid),
            client(41, box_pid),
        ]
    }

    #[test]
    fn a_node_takes_its_pid_from_its_client() {
        let nodes = dump_nodes(&seat_then_box(4242, 777));
        assert_eq!(nodes.len(), 2);
        assert_eq!((nodes[0].id, nodes[0].pid), (78, Some(4242)));
        assert_eq!((nodes[1].id, nodes[1].pid), (91, Some(777)));
    }

    #[test]
    fn game_mode_skips_a_seat_node_listed_first() {
        // pid 1 is outside this test's tree; the seat's gamescope is inside it.
        let nodes = dump_nodes(&seat_then_box(std::process::id(), 1));
        assert_eq!(best_node(&nodes, Scope::Box), Some(91));
        assert_eq!(
            best_node(&nodes, Scope::Spawned(std::process::id())),
            Some(78)
        );
    }

    /// The private node wins inside its gamescope and never across another's rank.
    #[test]
    fn the_private_node_wins_only_its_own_gamescope() {
        let me = std::process::id();
        let mut dump = seat_then_box(me, 1);
        dump.push(
            serde_json::json!({"id": 99, "type": "PipeWire:Interface:Node", "info": {
            "props": {"node.name": "gamescope-capture", "media.class": "Video/Source",
            "client.id": 40}}}),
        );
        let nodes = dump_nodes(&dump);
        assert_eq!(best_node(&nodes, Scope::Spawned(me)), Some(99));
        assert_eq!(best_node(&nodes, Scope::Box), Some(91));
    }

    #[test]
    fn the_spawn_log_names_the_private_node_first() {
        let dir = std::env::temp_dir().join(format!("pf-gs-private-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let log = dir.join("spawn.log");
        std::fs::write(&log, "stream available on node ID: 42\n").unwrap();
        assert_eq!(node_from_log(&log), Some(42));
        std::fs::write(
            &log,
            "private capture stream on node ID: 43\nstream available on node ID: 42\n",
        )
        .unwrap();
        assert_eq!(node_from_log(&log), Some(43));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_socket_names_the_pid_that_listens() {
        let dir = std::env::temp_dir().join(format!("pf-peercred-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gamescope-0-ei");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let stream = std::os::unix::net::UnixStream::connect(&path).unwrap();
        assert_eq!(crate::proc::listener_pid(&stream), Some(std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_level_parses_the_marker_and_nothing_else() {
        assert_eq!(
            parse_patch_level("gamescope version 3.16.25-1-g8c676c3+pfhdr2 (gcc 15.2.0)"),
            2
        );
        assert_eq!(
            parse_patch_level("gamescope version 3.16.25+pfhdr1 (clang 20)"),
            1
        );
        assert_eq!(
            parse_patch_level("gamescope version 3.16.25 (gcc 15.2.0)"),
            0
        );
        assert_eq!(parse_patch_level(""), 0);
        // Multi-digit revisions must not truncate to their first digit.
        assert_eq!(parse_patch_level("3.16.25+pfhdr10 (gcc)"), 10);
        // The runtime-resize floor: 18 keeps a kept spawn at one mode, 19 lets it move.
        assert_eq!(
            parse_patch_level("3.16.25-32-ga10c9f9e+pfhdr19 (gcc 14.2.0)"),
            19
        );
        // A marker with no number is not a capability claim.
        assert_eq!(parse_patch_level("3.16.25+pfhdr (gcc)"), 0);
        // The version triple must never be mistaken for the level.
        assert_eq!(parse_patch_level("gamescope version 3.16.25"), 0);
    }

    #[test]
    fn a_gone_node_is_an_empty_dump() {
        let node = br#"[{ "id": 150, "type": "PipeWire:Interface:Node" }]"#;
        assert!(super::dump_has_node(true, node, 150));
        assert!(!super::dump_has_node(true, node, 151));
        assert!(!super::dump_has_node(true, b"", 150));
        assert!(!super::dump_has_node(true, b"[]\n", 150));
        assert!(super::dump_has_node(false, b"", 150));
    }

    #[test]
    fn reaper_dir_goes_first_on_path() {
        assert_eq!(prepend_path_dir("/r", "/usr/bin:/bin"), "/r:/usr/bin:/bin");
        assert_eq!(prepend_path_dir("/r", ""), "/r");
    }

    /// The seat key comes off the spawn log gamescope already writes, ANSI colouring and all.
    #[test]
    fn reads_the_seat_key_from_the_spawn_log() {
        let dir = std::env::temp_dir().join(format!("pf-seat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("gs.log");
        std::fs::write(
            &log,
            "[gs] \u{1b}[0;34mInfo\u{1b}[0m wlserver: [wayland] unable to lock lockfile\n\
             [gs] Info  wlserver: Running compositor on wayland display 'gamescope-1'\n\
             [gs] Info  wlserver: Starting Xwayland on :3\n",
        )
        .unwrap();
        assert_eq!(
            super::wayland_name_from_log(&log).as_deref(),
            Some("gamescope-1")
        );
        std::fs::write(&log, "no such line here\n").unwrap();
        assert_eq!(super::wayland_name_from_log(&log), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_steam_appid_from_launch() {
        assert_eq!(
            steam_appid_from_launch("steam steam://rungameid/570"),
            Some(570)
        );
        assert_eq!(
            steam_appid_from_launch("steam -silent steam://rungameid/1091500"),
            Some(1091500)
        );
        assert_eq!(steam_appid_from_launch("lutris lutris:rungameid/42"), None);
        assert_eq!(steam_appid_from_launch("steam -gamepadui"), None);
        assert_eq!(steam_appid_from_launch("vkcube"), None);
        // A `steam://` URI whose first token is not `steam` is not a dedicated launch.
        assert_eq!(
            steam_appid_from_launch("firefox steam://rungameid/570"),
            None
        );
    }

    #[test]
    fn parses_version_banner() {
        assert_eq!(
            parse_version("gamescope version 3.16.22"),
            Some((3, 16, 22))
        );
        assert_eq!(
            parse_version("gamescope: version v3.15.9 (no PipeWire)"),
            Some((3, 15, 9))
        );
        assert_eq!(parse_version("3.16.20-1.fc41"), Some((3, 16, 20)));
        assert_eq!(parse_version("no version here"), None);
        assert_eq!(parse_version("only 3.16 here"), None); // needs a full triple
    }

    #[test]
    fn flags_known_bad_versions() {
        // 3.16.20 is the PipeWire 1.6 deadlock; 3.16.22 is the floor.
        assert!(parse_version("gamescope version 3.16.20").unwrap() < MIN_GAMESCOPE);
        assert!(parse_version("gamescope version 3.16.22").unwrap() >= MIN_GAMESCOPE);
        assert!(parse_version("gamescope version 3.17.0").unwrap() >= MIN_GAMESCOPE);
    }

    #[test]
    fn overlay_threshold_brackets_the_fix() {
        // 3.16.22 captures; 3.16.23 is the first overlay-in-node paint.
        assert!(parse_version("gamescope version 3.16.22").unwrap() >= MIN_GAMESCOPE);
        assert!(parse_version("gamescope version 3.16.22").unwrap() < MIN_GAMESCOPE_OVERLAY);
        assert!(parse_version("gamescope version 3.16.23").unwrap() >= MIN_GAMESCOPE_OVERLAY);
        assert!(parse_version("gamescope version 3.16.25").unwrap() >= MIN_GAMESCOPE_OVERLAY);
    }

    /// gamescope lists a window, its app and its process for each. The first window of the
    /// process counts, and a list cut short ends before the cut one.
    #[test]
    fn a_process_is_shown_by_its_first_window() {
        let list = [
            69206017, 2206320, 438083, 16777254, 250820, 435057, 16777221, 250820, 435057,
            35651657, 769, 348624,
        ];
        for (pid, len, want) in [
            (438083, 12, Some(69206017)),
            (435057, 12, Some(16777254)),
            (348624, 12, Some(35651657)),
            (348624, 11, None),
            (769, 12, None),
            (1, 12, None),
        ] {
            assert_eq!(super::window_of(pid, &list[..len]), want, "{pid} of {len}");
        }
    }
}
