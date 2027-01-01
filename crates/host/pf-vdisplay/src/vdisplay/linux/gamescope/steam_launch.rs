//! Steam launches: which ones contend for the box's single Steam instance, how a launch
//! command is shaped, and holding a non-Steam shortcut until the nested Steam is up.

use super::*;
use std::process::Stdio;
use std::sync::{Arc, Mutex, Weak};

/// Run `cmd` inside the live session (managed / SteamOS / attach — [`spawn()`]'s nesting does not
/// apply). The env is a gamescope child's ([`as_gamescope_child`]), read from a process already
/// inside; with no such process, host env (a `steam steam://…` still reaches the running Steam
/// over its pipe). A Steam launch closes the desktop's Steam first ([`make_way_for_steam`]). The
/// program starts unraised ([`pf_frame::thread_qos::unraised`]).
pub fn launch_into_session(cmd: &str, seat: Option<&str>) -> Result<std::process::Child> {
    let cmd = without_steam_restart(cmd);
    let steam_seat = match seat {
        Some(seat) if make_way_for_steam(cmd, seat)? => Some(seat),
        _ => None,
    };
    // Steam starts with this launch, so it starts as in a new spawn: its flags, no Wayland socket
    // of the desktop, and a shortcut's URI once it is up.
    let mut cmd = match steam_seat {
        Some(_) => shape_dedicated_command(cmd, steam_in_game_mode()),
        None => cmd.to_string(),
    };
    let deferred = steam_seat.and_then(|_| deferred_shortcut_uri(&cmd));
    if let Some(uri) = &deferred {
        cmd = without_uri(&cmd, uri);
    }
    let mut script = shape_flatpak_command(&cmd).unwrap_or_else(|| cmd.clone());
    if let Some(dir) = steam_seat.and_then(|seat| on_live_spawn(seat, LiveSpawn::late_steam_dir)) {
        script.insert_str(0, &steam_runtime_dir_script(&dir));
    }
    let mut c = Command::new("sh");
    c.arg("-c").arg(script);
    // Keeps AppImageLauncher's binfmt hook from replacing an .AppImage with its dialog.
    c.env("APPIMAGELAUNCHER_DISABLE", "1");
    // The host's Wayland socket, for the arm below that finds no session display.
    pf_host_config::session::export_to(&mut c);
    match discover_session_display_env(seat) {
        Some(env) => {
            tracing::info!(
                command = %cmd,
                x11_display = env.display.as_deref().unwrap_or("-"),
                gamescope = env.gamescope_wayland.as_deref().unwrap_or("-"),
                sink = env.pulse_sink.as_deref().unwrap_or("-"),
                "gamescope: launching into the live session"
            );
            as_gamescope_child(&mut c, env);
        }
        None => tracing::warn!(
            command = %cmd,
            "gamescope: could not discover the session's display env — spawning with the host env \
             (a `steam steam://…` launch still reaches the running Steam; other apps may not land \
             in the session)"
        ),
    }
    // As in `spawn()`, and with the device only: elsewhere this GLX fails on Mesa's Xwayland.
    if steam_seat.is_some() && pf_gpu::nvidia_present() {
        c.env("__GLX_VENDOR_LIBRARY_NAME", "nvidia");
    }
    let child = pf_frame::thread_qos::unraised(&mut c)
        .spawn()
        .context("spawn launch command into gamescope session")?;
    if let Some(seat) = steam_seat {
        on_live_spawn(seat, |spawn| spawn.starts_steam(child.id()));
        if let Some(uri) = deferred {
            hand_launch_to_steam_when_up(uri, child.id());
        }
    }
    Ok(child)
}

/// For a Steam launch into the spawned gamescope on `seat`: close the desktop's Steam, which would
/// take the launch and show it outside the stream. `true` when the launch then starts Steam on
/// `seat`, `false` when one that runs or starts takes it. An error when that gamescope ends
/// meanwhile. Under a Game Mode the box's own Steam stays.
fn make_way_for_steam(cmd: &str, seat: &str) -> Result<bool> {
    if !is_steam_launch(cmd) || on_live_spawn(seat, |spawn| spawn.has_steam()) != Some(false) {
        return Ok(false);
    }
    // The host does not recognise every desktop. When it finds none, only a gamescope it did not
    // spawn means Game Mode.
    let desktop = crate::session::is_desktop_kind(crate::detect_active_session().kind);
    if (desktop || !foreign_gamescope_running()) && free_desktop_steam(None)? {
        let away = DesktopSteamAway::begin();
        let kept = on_live_spawn(seat, |spawn| spawn.desktop_steam = Some(away.clone()));
        // The kept app can quit while Steam closes. Its gamescope is gone then, and `away` gives
        // the desktop's Steam back.
        if kept.is_none() {
            bail!("start Steam on the kept screen: its gamescope ended while Steam closed");
        }
        return Ok(true);
    }
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    Ok(home.is_none_or(|home| {
        home_steam_pid(&home).is_none() && steam_pipe_holders(&home).next().is_none()
    }))
}

/// The env gamescope gives its own children: its Xwayland, its socket's name, session type
/// `x11`, desktop `gamescope`, no `WAYLAND_DISPLAY`, plus [`GDK_X11`] and an isolated session's
/// sink and mic ([`pin_pulse`]).
///
/// The host's env names the desktop beside it. With that session type, or none, SDL3 opens
/// `wayland-0`, the desktop's socket: a window the stream never shows. Qt follows the type too.
fn as_gamescope_child(c: &mut Command, env: crate::proc::DisplayEnv) {
    pin_pulse(c, env.pulse_sink.as_deref(), env.pulse_source.as_deref());
    if let Some(d) = env.display {
        c.env("DISPLAY", d);
    }
    if let Some(gs) = env.gamescope_wayland {
        c.env("GAMESCOPE_WAYLAND_DISPLAY", gs);
    }
    c.env_remove("WAYLAND_DISPLAY")
        .env("XDG_SESSION_TYPE", "x11")
        .env("XDG_CURRENT_DESKTOP", "gamescope")
        .env(GDK_X11.0, GDK_X11.1);
}

/// Steam tears down a running game (Proton included) on the way out.
pub(super) const STEAM_SHUTDOWN_WAIT: Duration = Duration::from_secs(20);

/// Half of [`STEAM_SHUTDOWN_WAIT`]. `/usr/bin/steam` is `steam.sh`, not a thin IPC forwarder;
/// `status_within` killpg's the group, so a 5 s bound kills the request before it leaves.
const STEAM_SHUTDOWN_SEND_BUDGET: Duration = Duration::from_secs(STEAM_SHUTDOWN_WAIT.as_secs() / 2);

/// Clean-exit bound before the host SIGKILLs the unit or compositor a Steam runs in. An idle
/// Steam is gone in a few seconds; the shutdown restore has 20 s for this and the box's restart.
pub(super) const STEAM_STOP_WAIT: Duration = Duration::from_secs(8);

/// Ask the box's Steam at `pid` to quit over its pipe, or by signal when it is only Steam's
/// update window, then wait out `wait` from the call. `true` once it is gone.
///
/// A Steam that starts runs itself again as a child, after about a second or its own update. The
/// first process then stays, but closes the pipe, and a request it got is lost: the child that
/// takes over is asked too. A Steam that keeps the pipe open is asked once, however long it takes
/// to close a game.
pub(super) fn shut_steam_down(pid: u32, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    let update_window = is_update_window(pid);
    if update_window {
        // SAFETY: `kill` takes two integers and no pointer. `/proc/{pid}/cmdline` was just read,
        // so `pid` is one process's id: never 0 or negative, which would signal a group.
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut asked = None;
    loop {
        if !crate::proc::pid_alive(pid) {
            return true;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        // An update window that exits still has the pipe open, but no arguments to tell it by.
        let reads = |p| {
            let args = cmdline(p);
            !args.is_empty() && !names_update_window(&args)
        };
        let readers: Vec<u32> = steam_pipe_holders(&home)
            .filter(|&p| descends_from(p, pid) && reads(p))
            .collect();
        // With no reader, `steam -shutdown` starts a Steam of its own instead.
        if !update_window && !readers.is_empty() && asked.is_none_or(|p| !readers.contains(&p)) {
            asked = readers.first().copied();
            tracing::info!(pid = asked, "gamescope: sending Steam the request to quit");
            let mut cmd = Command::new("steam");
            cmd.arg("-shutdown")
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            pf_host_config::session::export_to(&mut cmd);
            // Reaped: dropping Child does not wait, and the loop polls the TARGET, not this
            // helper.
            let _ = crate::proc::status_within(&mut cmd, left.min(STEAM_SHUTDOWN_SEND_BUDGET));
        }
        // A connect waits on this exit, and a look at `pid` reads one `/proc` entry. Finding the
        // readers walks every process, so that runs once in ten looks.
        let again = Instant::now() + Duration::from_millis(250);
        while crate::proc::pid_alive(pid) && Instant::now() < again {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// Is `pid` the window Steam shows while it updates? It has `steam.pipe` open too, and can outlive
/// its Steam when the update fails. Launches and `-shutdown` then go into a pipe nobody reads.
pub(super) fn is_update_window(pid: u32) -> bool {
    names_update_window(&cmdline(pid))
}

fn names_update_window(args: &[u8]) -> bool {
    args.split(|b| *b == 0)
        .any(|arg| arg == b"-child-update-ui")
}

/// The arguments of `pid`, each with a NUL behind it. Empty once it exits, before its files close.
fn cmdline(pid: u32) -> Vec<u8> {
    std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default()
}

/// Close the desktop's Steam, or the update window it left behind: either one holds the single
/// instance, and stopping the autologin session does not reach it. One that is only starting is
/// stopped too ([`stop_starting_desktop_steam`]). The host's own Steam is exempt.
/// `true` when one was closed: the caller starts the desktop's Steam again later
/// ([`restart_swallowed_desktop_steam`]). `report` hears that Steam is closing. A timeout is a
/// [`SteamStillRunning`].
pub(super) fn free_desktop_steam(report: Option<&crate::StartReport>) -> Result<bool> {
    let Some(pid) = desktop_steam_pid() else {
        return Ok(spawned_steam_pid().is_none() && stop_starting_desktop_steam());
    };
    tracing::info!(
        pid,
        update_window = is_update_window(pid),
        "freeing Steam: a desktop-session Steam holds the single instance — asking it to quit"
    );
    say(report, StartStage::ClosingSteam);
    if shut_steam_down(pid, STEAM_SHUTDOWN_WAIT) {
        tracing::info!(pid, "desktop Steam exited — single instance free");
        return Ok(true);
    }
    Err(SteamStillRunning { pid }.into())
}

/// The desktop's Steam did not quit within [`STEAM_SHUTDOWN_WAIT`] of being asked.
#[derive(Debug)]
pub struct SteamStillRunning {
    pub pid: u32,
}

impl std::fmt::Display for SteamStillRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "stop the desktop session's Steam (pid {}): still running {}s after being asked to \
             quit — close Steam on the host, then launch again",
            self.pid,
            STEAM_SHUTDOWN_WAIT.as_secs()
        )
    }
}

impl std::error::Error for SteamStillRunning {}

impl SteamStillRunning {
    /// The sentence the client shows.
    pub fn user_message(&self) -> &'static str {
        "Steam on the host's desktop didn't close, so this stream can't start. Close Steam \
         there, then try again."
    }
}

/// The Steam client `home` runs, from its `.steam/steam.pid`. `None` once that pid is not Steam.
pub(crate) fn home_steam_pid(home: &std::path::Path) -> Option<u32> {
    let pid = std::fs::read_to_string(home.join(".steam/steam.pid"))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())?;
    is_steam(pid).then_some(pid)
}

/// Steam's own processes report comm `steam` (the client binary) or `steam.sh`. Anything else at
/// a pid Steam once had is a process that got the number after it.
fn is_steam(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .is_ok_and(|comm| matches!(comm.trim(), "steam" | "steam.sh"))
        && crate::proc::pid_alive(pid)
}

/// This account's Steam processes that have `home`'s `steam.pipe` open. Any of them keeps the
/// single instance taken, whatever `steam.pid` says. Matched by inode: `/home` may be a symlink.
fn steam_pipe_holders(home: &std::path::Path) -> impl Iterator<Item = u32> {
    use std::os::unix::fs::MetadataExt;
    let inode = |path: &std::path::Path| {
        let file = std::fs::metadata(path).ok()?;
        Some((file.dev(), file.ino()))
    };
    let pipe = inode(&home.join(".steam/steam.pipe"));
    let holds = move |dir: &std::path::Path| {
        let fds = std::fs::read_dir(dir.join("fd")).into_iter().flatten();
        pipe.is_some() && fds.flatten().any(|fd| inode(&fd.path()) == pipe)
    };
    crate::proc::own_pids()
        .filter(move |(pid, dir)| is_steam(*pid) && holds(dir))
        .map(|(pid, _)| pid)
}

/// The desktop's Steam autostart as systemd's XDG autostart generator names it. Bazzite's
/// `/etc/xdg/autostart/steam.desktop` and Steam's own login entry both become this unit.
const DESKTOP_STEAM_AUTOSTART: &str = "app-steam@autostart.service";

/// Stop the desktop's Steam while it starts. [`desktop_steam_pid`] does not find it yet: it has
/// written no `steam.pid` and opened no pipe, and it would take the single instance ahead of the
/// host's. `true` when there was one. A desktop without the unit runs none.
fn stop_starting_desktop_steam() -> bool {
    if !show_autostart().is_some_and(|show| starts_or_runs(&show)) {
        return false;
    }
    systemctl_user(&["stop", DESKTOP_STEAM_AUTOSTART]);
    tracing::info!(
        unit = DESKTOP_STEAM_AUTOSTART,
        "freeing Steam: stopped the desktop's Steam while it started"
    );
    true
}

/// The `systemctl show` body of [`DESKTOP_STEAM_AUTOSTART`], as far as this module reads it.
fn show_autostart() -> Option<String> {
    let mut show = Command::new("systemctl");
    show.args(["--user", "show", DESKTOP_STEAM_AUTOSTART]);
    for prop in [
        "LoadState",
        "ActiveState",
        "ExecMainStartTimestampMonotonic",
        "MainPID",
        "Job",
    ] {
        show.args(["-p", prop]);
    }
    let out = crate::proc::output_within(&mut show, UNIT_QUERY_BUDGET).ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The desktop's Steam made way for ours: [`free_desktop_steam`] asked it to quit, or it started
/// a few seconds into the desktop while ours held the single instance, handed its launch over
/// and exited. Call once ours, which was running, is gone; starts the autostart again when it
/// ran and no Steam runs. A desktop without the unit is left alone.
pub(super) fn restart_swallowed_desktop_steam() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    if home_steam_pid(std::path::Path::new(&home)).is_some() {
        return;
    }
    if !show_autostart().is_some_and(|show| ran_and_exited(&show)) {
        return;
    }
    systemctl_user(&["start", "--no-block", DESKTOP_STEAM_AUTOSTART]);
    tracing::info!(
        unit = DESKTOP_STEAM_AUTOSTART,
        "gamescope: started the desktop's Steam again — it had made way for ours"
    );
}

/// [`restart_swallowed_desktop_steam`] for a dedicated launch that freed it, while the box shows
/// a desktop: under a Game Mode the autostart would take the instance from the box's Steam.
pub(super) fn give_desktop_steam_back() {
    if crate::session::is_desktop_kind(crate::detect_active_session().kind) {
        restart_swallowed_desktop_steam();
    }
}

/// The desktop's Steam made way for a dedicated launch. The last holder to go starts it again
/// ([`give_desktop_steam_back`]). An acquire holds it while one gamescope ends and the next
/// starts: a desktop Steam started in between would race the new gamescope's Steam for the
/// single instance.
pub(super) struct DesktopSteamAway(());

static AWAY: Mutex<Weak<DesktopSteamAway>> = Mutex::new(Weak::new());

impl DesktopSteamAway {
    /// `None` while nobody holds the desktop's Steam away.
    pub(super) fn held() -> Option<Arc<Self>> {
        AWAY.lock().unwrap_or_else(|e| e.into_inner()).upgrade()
    }

    /// Call once [`free_desktop_steam`] closed one. Joins the holders there are.
    pub(super) fn begin() -> Arc<Self> {
        let mut away = AWAY.lock().unwrap_or_else(|e| e.into_inner());
        away.upgrade().unwrap_or_else(|| {
            let first = Arc::new(Self(()));
            *away = Arc::downgrade(&first);
            first
        })
    }
}

impl Drop for DesktopSteamAway {
    fn drop(&mut self) {
        // The managed session runs its own Steam, and its end starts the desktop's.
        if !session_unit_running() {
            give_desktop_steam_back();
        }
    }
}

/// A `systemctl show` body of a unit that is loaded, has run a main process, and runs none
/// now. `failed` counts: a Steam that hands its launch to the one holding the instance exits 1.
fn ran_and_exited(show: &str) -> bool {
    show_prop(show, "LoadState") == "loaded"
        && matches!(show_prop(show, "ActiveState"), "inactive" | "failed")
        && !matches!(show_prop(show, "ExecMainStartTimestampMonotonic"), "" | "0")
}

/// A `systemctl show` body of a unit whose main process runs or whose start is still queued.
/// `active` does not say so: an autostart unit stays active for as long as any program that its
/// Steam opened runs, and stopping it then closes that program.
fn starts_or_runs(show: &str) -> bool {
    ["MainPID", "Job"]
        .into_iter()
        .any(|key| !matches!(show_prop(show, key), "" | "0"))
}

/// The value of `key` in a `systemctl show` body. Empty when it is not there.
fn show_prop<'a>(show: &'a str, key: &str) -> &'a str {
    show.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or("")
}

/// The box home's Steam, when it runs inside `unit` (a Game Mode session or [`SESSION_UNIT`]).
pub(super) fn steam_pid_in_unit(unit: &str) -> Option<u32> {
    let home = std::env::var_os("HOME")?;
    let pid = home_steam_pid(std::path::Path::new(&home))?;
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    cgroup_names_unit(&cgroup, unit).then_some(pid)
}

/// Does a `/proc/<pid>/cgroup` body place the process inside `unit`? A bare name is a service.
pub(super) fn cgroup_names_unit(cgroup: &str, unit: &str) -> bool {
    let name = if unit.contains('.') {
        unit.to_string()
    } else {
        format!("{unit}.service")
    };
    cgroup.split(['/', '\n']).any(|seg| seg == name)
}

/// The box home's Steam, when it runs inside a gamescope this host spawned for a game. The box's
/// own Steam must not start beside it: it would exit at once, and SteamOS resets a Steam that
/// keeps doing so. Found like [`desktop_steam_pid`], by the open `steam.pipe` too.
pub(super) fn spawned_steam_pid() -> Option<u32> {
    let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
    (home_steam_pid(&home).into_iter())
        .chain(steam_pipe_holders(&home))
        .find(|&pid| descends_from(pid, std::process::id()))
}

/// End the kept gamescope that holds [`spawned_steam_pid`], with the game a device left in it.
/// One that still streams stays.
pub(super) fn end_kept_steam() {
    if let Some(spawn) = spawned_steam_pid().and_then(live_spawn_of) {
        let why = "retired (the session about to start needs its Steam)";
        crate::registry::retire_kept_compositor(why, |pid| pid == spawn);
    }
}

/// Free [`spawned_steam_pid`] for a Game Mode start ([`end_kept_steam`]). A game that still
/// streams refuses the start.
pub(super) fn free_spawned_steam() -> Result<()> {
    end_kept_steam();
    if let Some(pid) = spawned_steam_pid() {
        bail!("start Game Mode: a game this host still streams holds Steam (pid {pid})");
    }
    Ok(())
}

/// Desktop Steam via `~/.steam/steam.pid`, or via the open `steam.pipe` when that pid is stale.
/// `None` when the only Steam is the host's own.
fn desktop_steam_pid() -> Option<u32> {
    let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
    match home_steam_pid(&home) {
        Some(pid) => (!is_our_steam(pid)).then_some(pid),
        None => steam_pipe_holders(&home).find(|&pid| !is_our_steam(pid)),
    }
}

/// Is `pid` a dedicated spawn's Steam, or in the host service's tree or the managed session unit?
fn is_our_steam(pid: u32) -> bool {
    descends_from(pid, std::process::id())
        || std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
            .is_ok_and(|cgroup| cgroup_is_punktfunk_owned(&cgroup))
}

fn cgroup_is_punktfunk_owned(cgroup: &str) -> bool {
    cgroup.contains("punktfunk-host.service") || cgroup.contains(&format!("{SESSION_UNIT}.service"))
}

/// First token, not a `steam://` URI: a bare `steam -gamepadui` needs the instance free more, not
/// less. [`BAZZITE_BIG_PICTURE`] starts Steam too.
pub(crate) fn is_steam_launch(cmd: &str) -> bool {
    without_steam_restart(cmd).split_whitespace().next() == Some("steam")
}

/// What Bazzite's "Steam Big Picture Mode" desktop entry runs: a script that quits the account's
/// Steam, waits up to 30 s for it, then starts one in Big Picture.
const BAZZITE_BIG_PICTURE: &str = "/usr/bin/bazzite-steam-bpm";

/// `cmd`, or for [`BAZZITE_BIG_PICTURE`] the command of the library's own Big Picture tile: in a
/// gamescope the host itself frees Steam. One started around Steam ends when that Steam quits, and
/// the script starts the next one on its dead display.
pub(super) fn without_steam_restart(cmd: &str) -> &str {
    if cmd.trim() == BAZZITE_BIG_PICTURE {
        "steam -gamepadui steam://open/bigpicture"
    } else {
        cmd
    }
}

/// Pins Pulse apps to an isolated session's sink and mic. A pinned stream ignores the default
/// sink, as long as its own sink is never the default. An app on PipeWire's own API is not
/// pinned and follows the default.
pub(super) fn pin_pulse(c: &mut Command, sink: Option<&str>, mic_source: Option<&str>) {
    if let Some(sink) = sink {
        c.env("PULSE_SINK", sink);
    }
    if let Some(mic) = mic_source {
        c.env("PULSE_SOURCE", mic);
    }
}

/// Pins GTK to gamescope's Xwayland. GTK tries Wayland first. With `WAYLAND_DISPLAY` unset it
/// opens `wayland-0`, the desktop's socket on a desktop box; on gamescope's own socket its
/// window never reaches the composite. Either way the stream keeps the splash.
pub(super) const GDK_X11: (&str, &str) = ("GDK_BACKEND", "x11");

/// Pins Qt to gamescope's Xwayland. A Qt flatpak takes the Wayland socket it is given, and its
/// window there never reaches the composite.
const QT_X11: (&str, &str) = ("QT_QPA_PLATFORM", "xcb");

/// Points a flatpak at gamescope's socket under a `wayland-` name. Flatpak reads an unset
/// `WAYLAND_DISPLAY` as `wayland-0`, the desktop's; from 1.19 it reads any other name that way too.
pub(super) const FLATPAK_WAYLAND: &str = "ln -sfn \"$GAMESCOPE_WAYLAND_DISPLAY\" \
    \"$XDG_RUNTIME_DIR/wayland-$GAMESCOPE_WAYLAND_DISPLAY\" 2>/dev/null; \
    export WAYLAND_DISPLAY=\"wayland-$GAMESCOPE_WAYLAND_DISPLAY\"; ";

/// `cmd` with gamescope's Wayland socket ([`FLATPAK_WAYLAND`]), `--socket=x11`, [`GDK_X11`] and
/// [`QT_X11`] on its `flatpak run`; `None` when it runs no flatpak. Flatpak withholds X11 from a
/// `fallback-x11` app once any Wayland socket is there, and drops `GDK_BACKEND` from the caller's
/// env, so the pins ride `--env`.
///
/// Every other launch keeps `WAYLAND_DISPLAY` unset, as gamescope does: pressure-vessel rewrites
/// any value to `wayland-0`, which Proton's Wayland switch and the WSI layer both act on.
pub(super) fn shape_flatpak_command(cmd: &str) -> Option<String> {
    let at = flatpak_run_end(cmd)?;
    Some(format!(
        "{FLATPAK_WAYLAND}{} --socket=x11 --env={}={} --env={}={}{}",
        &cmd[..at],
        GDK_X11.0,
        GDK_X11.1,
        QT_X11.0,
        QT_X11.1,
        &cmd[at..]
    ))
}

/// `cmd` with `args`, each word led by a space, right after the `run` of its `flatpak run`;
/// `None` when it runs no flatpak.
pub(crate) fn flatpak_with_args(cmd: &str, args: &str) -> Option<String> {
    let at = flatpak_run_end(cmd)?;
    Some(format!("{}{args}{}", &cmd[..at], &cmd[at..]))
}

/// Where the `run` of `cmd`'s `flatpak run` ends, a char boundary of `cmd`; `None` when `cmd`
/// runs no flatpak. It is the first word named `flatpak` whose next word but options is `run`:
/// a working folder named `flatpak` comes first in some commands. Exec templates single-quote
/// every element; desktop entries name `/usr/bin/flatpak` and may put a global option first.
fn flatpak_run_end(cmd: &str) -> Option<usize> {
    let word = |t: &str| t.trim_matches('\'').to_string();
    let words: Vec<&str> = cmd.split_whitespace().collect();
    let flatpak = |at: &usize| word(words[*at]).rsplit('/').next() == Some("flatpak");
    let run = (0..words.len()).filter(flatpak).find_map(|at| {
        let next = words[at + 1..].iter().find(|t| !word(t).starts_with('-'));
        next.filter(|t| word(t) == "run")
    })?;
    Some(run.as_ptr() as usize - cmd.as_ptr() as usize + run.len())
}

/// The box session is DRM master, so Exclusive needs it gone. A Steam launch, which stops it
/// outright for the box's one Steam instance, is not asked a second time.
pub(super) fn free_box_session_for_exclusive(steam: bool, exclusive: bool) -> bool {
    !steam && exclusive
}

/// Whether a Steam that starts here runs as in Game Mode: a box with a Game Mode session, or a
/// seat in Game Mode.
pub(super) fn steam_in_game_mode() -> bool {
    managed_session_available() || crate::registry::seat_game_mode()
}

/// The URI that shows Steam's desktop window.
const DESKTOP_WINDOW: &str = "steam://open/main";

/// Whether the first shell command of `app` opens Steam's desktop window: a `steam` that opens
/// [`DESKTOP_WINDOW`], with no `-gamepadui`.
fn opens_desktop_window(app: &str) -> bool {
    let mut words = app.split_whitespace();
    if words.next() != Some("steam") {
        return false;
    }
    let rest = first_command_words(words);
    !rest.contains(&"-gamepadui") && rest.contains(&DESKTOP_WINDOW)
}

/// [`AppKind::of`]. With `--steam` gamescope shows only the apps on
/// `GAMESCOPECTRL_BASELAYER_APPID`, and only Steam's Big Picture adds a game to that list: one
/// started from the desktop window, or by anything but Steam, would play unseen.
pub(crate) fn app_kind(app: &str) -> AppKind {
    if !is_steam_launch(app) {
        AppKind::Other
    } else if opens_desktop_window(app) {
        AppKind::SteamWindow
    } else {
        AppKind::SteamMode
    }
}

/// Whether gamescope runs `app` with `--steam`.
pub(super) fn wants_steam_mode(app: &str) -> bool {
    app_kind(app) == AppKind::SteamMode
}

/// A Steam launch gets the words its first shell command's kind needs, each missing one right
/// after `steam`. The rest stays as written, a typed `-steamos3` included.
/// - The desktop window ([`opens_desktop_window`]): `-silent`, because inside gamescope a Steam
///   that takes the box for a Steam Deck starts Big Picture unasked. `-steamos3` with
///   `game_mode`: without it Steam would leave the channel that Game Mode's Steam is on.
/// - Big Picture, any other first command with `-gamepadui` or a Steam URI: `-gamepadui` always,
///   `-steamos3` only with `game_mode`.
///
/// Any other command is unchanged. Idempotent.
///
/// `-steamos3` tells Steam that SteamOS manages the machine. It gives the Quick Access Menu its
/// performance section (frame cap, VRR, overlay levels) and moves Steam to the Deck update
/// channel. Where Game Mode runs, Steam is on that channel already. On a desktop the move makes
/// Steam reinstall itself, and games with a Linux and a Windows build download again.
pub(super) fn shape_dedicated_command(app: &str, game_mode: bool) -> String {
    let mut words = app.split_whitespace();
    if words.next() != Some("steam") {
        return app.to_string();
    }
    let rest = first_command_words(words);
    let kind = if opens_desktop_window(app) {
        "-silent"
    } else if rest
        .iter()
        .any(|w| w.starts_with("steam://") || *w == "-gamepadui")
    {
        "-gamepadui"
    } else {
        return app.to_string();
    };
    let missing: Vec<&str> = [Some(kind), game_mode.then_some("-steamos3")]
        .into_iter()
        .flatten()
        .filter(|w| !rest.contains(w))
        .collect();
    if missing.is_empty() {
        return app.to_string();
    }
    // Everything after `steam`, from the whitespace that follows it.
    let after = &app.trim_start()["steam".len()..];
    format!("steam {}{after}", missing.join(" "))
}

/// The words up to the first shell operator: a flag after `;`, `&&`, `||`, `|` or `&` belongs
/// to another command.
fn first_command_words<'a>(words: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut first = Vec::new();
    for word in words {
        if matches!(word, ";" | "&&" | "||" | "|" | "&") {
            break;
        }
        if let Some(last) = word.strip_suffix(';') {
            first.push(last);
            break;
        }
        first.push(word);
    }
    first
}

const RUNGAMEID: &str = "steam://rungameid/";

/// The `rungameid` URI in `app`, when it names a non-Steam shortcut.
///
/// A shortcut's id is 64-bit; a Steam game's is its 32-bit appid. Steam runs a URI off its own
/// command line the moment it finishes starting, and the UI that answers the launch resolves the
/// id against an app list it has not filled yet. Anything wider than an appid throws there, and
/// the launch waits forever for an answer nobody sends — Big Picture and desktop UI alike. Steam
/// takes the same URI once it is up, which is how Steam's own Game Mode starts a game.
pub(super) fn deferred_shortcut_uri(app: &str) -> Option<String> {
    if !is_steam_launch(app) {
        return None;
    }
    let uri = app.split_whitespace().find(|t| t.starts_with(RUNGAMEID))?;
    let id: u64 = uri[RUNGAMEID.len()..].parse().ok()?;
    (id > u64::from(u32::MAX)).then(|| uri.to_string())
}

/// `app` without `uri`, leaving the command that boots Steam with nothing to run.
pub(super) fn without_uri(app: &str, uri: &str) -> String {
    app.split_whitespace()
        .filter(|t| *t != uri)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Steam writes this line when its client is up; the UI fills its app list right after.
const STEAM_UP_MARKER: &str = "System startup time";

/// Covers a cold Steam that updates itself first. A miss sends the launch anyway.
const STEAM_UP_WAIT: Duration = Duration::from_secs(90);

/// The app list lands just behind the marker, so the launch waits out this much more.
const STEAM_UP_MARGIN: Duration = Duration::from_secs(2);

/// `steam <uri>` hands off over Steam's pipe and exits; a hung forwarder is not worth waiting on.
const STEAM_URI_BUDGET: Duration = Duration::from_secs(20);

/// The box's Steam console log, under the `.steam/steam` link a native install keeps.
fn steam_console_log() -> Option<std::path::PathBuf> {
    let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
    Some(home.join(".steam/steam/logs/console_log.txt"))
}

/// Has Steam logged [`STEAM_UP_MARKER`] past `from`? `from` resets on a log Steam truncated.
fn steam_up_since(path: &std::path::Path, from: &mut u64) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    if f.metadata().map_or(0, |m| m.len()) < *from {
        *from = 0;
    }
    if f.seek(SeekFrom::Start(*from)).is_err() {
        return false;
    }
    let mut tail = Vec::new();
    // Bounded read: a cold Steam writes a few hundred KiB before it is up. Bytes, not a
    // string: Steam's log is not UTF-8 throughout, and one bad byte would hide the marker.
    let _ = f.take(4 << 20).read_to_end(&mut tail);
    String::from_utf8_lossy(&tail).contains(STEAM_UP_MARKER)
}

/// Give the session's Steam `uri` once it is up ([`deferred_shortcut_uri`]).
///
/// The forwarder reaches the nested client over the home's `steam.pipe` and needs none of the
/// session's env. `runs_in` is the pid that Steam runs under, its gamescope or its own launch: with
/// that gone there is nothing left to launch into, and the URI would land in a desktop Steam instead.
pub(super) fn hand_launch_to_steam_when_up(uri: String, runs_in: u32) {
    let spawned = std::thread::Builder::new()
        .name("pf1-steamuri".into())
        .spawn(move || {
            let log = steam_console_log();
            let mut from = log
                .as_ref()
                .and_then(|p| std::fs::metadata(p).ok())
                .map_or(0, |m| m.len());
            let deadline = Instant::now() + STEAM_UP_WAIT;
            let mut up = false;
            while Instant::now() < deadline {
                if !crate::proc::pid_alive(runs_in) {
                    tracing::info!(
                        %uri,
                        "gamescope: the session ended before its Steam was up — launch not sent"
                    );
                    return;
                }
                if log.as_ref().is_some_and(|p| steam_up_since(p, &mut from)) {
                    up = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            if up {
                std::thread::sleep(STEAM_UP_MARGIN);
            } else {
                tracing::warn!(
                    %uri,
                    secs = STEAM_UP_WAIT.as_secs(),
                    "gamescope: the nested Steam never logged that it was up — handing it the \
                     launch anyway. A Steam that is still starting drops it, and Big Picture is \
                     then all this session shows"
                );
            }
            tracing::info!(%uri, steam_up = up, "gamescope: handing the launch to the nested Steam");
            let mut forward = Command::new("steam");
            forward.arg(&uri).stdout(Stdio::null()).stderr(Stdio::null());
            if let Err(e) = crate::proc::status_within(&mut forward, STEAM_URI_BUDGET) {
                tracing::warn!(%uri, error = %format!("{e:#}"), "gamescope: launch not handed to Steam");
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "gamescope: deferred Steam launch thread not started");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamescope::tests::steam_pipe;
    use punktfunk_core::quic::StartStatus;

    /// Only an autostart that ran and is gone is started again, however it exited: one still
    /// running is the desktop's Steam, one that never ran is the desktop's to start, a missing
    /// one was disabled.
    #[test]
    fn only_an_autostart_that_ran_and_exited_is_started_again() {
        let show = |load: &str, active: &str, started: &str| {
            format!(
                "LoadState={load}\nActiveState={active}\nExecMainStartTimestampMonotonic={started}\n"
            )
        };
        assert!(ran_and_exited(&show("loaded", "inactive", "1234567")));
        assert!(!ran_and_exited(&show("loaded", "active", "1234567")));
        assert!(!ran_and_exited(&show("loaded", "inactive", "0")));
        assert!(!ran_and_exited(&show("not-found", "inactive", "0")));
        assert!(ran_and_exited(&show("loaded", "failed", "1234567")));
        assert!(!ran_and_exited(&show("loaded", "failed", "0")));
        assert!(!ran_and_exited(""));
    }

    /// The restart reaches systemd only for an autostart that ran and exited, and never while a
    /// Steam holds the box's home or the managed session runs. `systemctl` is a fake on the child's
    /// PATH.
    #[test]
    fn a_swallowed_desktop_steam_is_started_again() {
        let name = "a_swallowed_desktop_steam_is_started_again";
        let (fake, path) = crate::gamescope::tests::fake_systemctl(name);
        crate::fake::in_child(module_path!(), name, &[("PATH", &path)], || {
            let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"));
            let started = || {
                std::fs::read_to_string(home.join("systemctl-calls"))
                    .unwrap_or_default()
                    .lines()
                    .any(|l| l == format!("--user start --no-block {DESKTOP_STEAM_AUTOSTART}"))
            };
            let show = |active: &str| {
                let body = format!(
                    "LoadState=loaded\nActiveState={active}\nExecMainStartTimestampMonotonic=99\n"
                );
                std::fs::write(home.join("systemctl-show"), body).unwrap();
            };
            std::fs::write(home.join("systemctl-exit"), "0").unwrap();
            show("active");
            restart_swallowed_desktop_steam();
            assert!(!started(), "the desktop's own Steam is still running");
            show("inactive");
            crate::fake::show_kind(crate::ActiveKind::DesktopKde);
            std::fs::write(home.join("systemctl-is-active"), "active").unwrap();
            drop(DesktopSteamAway::begin());
            assert!(!started(), "the managed session has the instance");
            restart_swallowed_desktop_steam();
            assert!(started(), "the swallowed autostart was not started again");
        });
        let _ = std::fs::remove_dir_all(&fake);
    }

    /// A desktop Steam that starts is stopped before it takes the single instance. One that exited
    /// but left a program running, one that never ran and a missing unit are left alone. So is one
    /// that starts beside the host's own Steam: it hands over to that one.
    #[test]
    fn a_desktop_steam_that_starts_is_stopped() {
        let name = "a_desktop_steam_that_starts_is_stopped";
        let (fake, _) = crate::fake::fake_tool(name, "steam", "read -r _\n");
        let (units, path) = crate::gamescope::tests::fake_systemctl(name);
        let path = format!("{}:{path}", fake.display());
        crate::fake::in_child(module_path!(), name, &[("PATH", &path)], || {
            let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"));
            std::fs::create_dir(home.join(".steam")).unwrap();
            std::fs::write(home.join("systemctl-exit"), "0").unwrap();
            let stops = || {
                let calls = crate::fake::home_lines("systemctl-calls");
                let stop = format!("--user stop {DESKTOP_STEAM_AUTOSTART}");
                calls.iter().filter(|c| **c == stop).count()
            };
            let show = |body: &str| std::fs::write(home.join("systemctl-show"), body).unwrap();
            for left_alone in [
                "",
                "LoadState=not-found\nActiveState=inactive\nMainPID=0\n",
                "LoadState=loaded\nActiveState=inactive\nMainPID=0\n",
                "LoadState=loaded\nActiveState=active\nMainPID=0\n",
            ] {
                show(left_alone);
                assert!(!free_desktop_steam(None).unwrap(), "{left_alone}");
            }
            assert_eq!(stops(), 0);
            let queued = "LoadState=loaded\nActiveState=inactive\nMainPID=0\nJob=812\n";
            let running = "LoadState=loaded\nActiveState=active\nMainPID=4711\n";
            for (n, starting) in [queued, running].into_iter().enumerate() {
                show(starting);
                assert!(free_desktop_steam(None).unwrap(), "{starting}");
                assert_eq!(stops(), n + 1, "{starting}");
            }

            let mut own = Command::new("steam").stdin(Stdio::piped()).spawn().unwrap();
            std::fs::write(home.join(".steam/steam.pid"), own.id().to_string()).unwrap();
            let until = Instant::now() + Duration::from_secs(5);
            while spawned_steam_pid().is_none() {
                assert!(Instant::now() < until, "no Steam at {}", own.id());
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!free_desktop_steam(None).unwrap(), "the host's own runs");
            assert_eq!(stops(), 2);
            drop(own.stdin.take());
            own.wait().unwrap();
        });
        for dir in [fake, units] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A dead pid in `steam.pid` hides neither a running Steam nor the update window a Steam left
    /// behind. The window is closed by signal, the Steam by `-shutdown`, and the host's own Steam
    /// stays. `steam` is a fake on the child's PATH.
    #[test]
    fn a_steam_behind_a_stale_pid_file_is_closed() {
        let name = "a_steam_behind_a_stale_pid_file_is_closed";
        let script = r#"
[ "$1" = -shutdown ] || { read -r _; exit; }
echo "$1" >>"$HOME/steam-calls"
kill "$(cat "$HOME/desktop-steam")"
"#;
        let (fake, path) = crate::fake::fake_tool(name, "steam", script);
        crate::fake::in_child(module_path!(), name, &[("PATH", &path)], || {
            let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"));
            let pipe = steam_pipe(&home);
            let mut gone = Command::new("true").spawn().unwrap();
            gone.wait().unwrap();
            std::fs::write(home.join(".steam/steam.pid"), format!("{}\n", gone.id())).unwrap();
            // Every fake Steam reads until this write end closes, so none outlives a failed test.
            let mut open = std::fs::OpenOptions::new();
            let _writer = open.read(true).write(true).open(&pipe).unwrap();
            let seen = |pid: u32| {
                let until = Instant::now() + Duration::from_secs(5);
                while !steam_pipe_holders(&home).any(|p| p == pid) {
                    assert!(Instant::now() < until, "no Steam seen at the pipe");
                    std::thread::sleep(Duration::from_millis(10));
                }
            };

            let reader = std::fs::File::open(&pipe).unwrap();
            let mut own = Command::new("steam").stdin(reader).spawn().unwrap();
            seen(own.id());
            assert_eq!(desktop_steam_pid(), None, "the host's own Steam is exempt");
            assert_eq!(spawned_steam_pid(), Some(own.id()));

            for (arg, asked) in [("-child-update-ui", false), ("-silent", true)] {
                // The shell exits at once, so its child is nobody's descendant here.
                let out = Command::new("sh")
                    .args(["-c", "steam \"$0\" <\"$1\" >/dev/null 2>&1 & echo $!", arg])
                    .arg(&pipe)
                    .output()
                    .unwrap();
                let pid: u32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
                std::fs::write(home.join("desktop-steam"), pid.to_string()).unwrap();
                seen(pid);
                assert_eq!(desktop_steam_pid(), Some(pid), "{arg}");
                let (tx, said) = std::sync::mpsc::channel();
                let report: crate::StartReport =
                    std::sync::Arc::new(move |s: StartStatus| tx.send(s.stage).unwrap());
                assert!(free_desktop_steam(Some(&report)).unwrap(), "{arg}");
                assert_eq!(said.try_recv(), Ok(StartStage::ClosingSteam), "{arg}");
                assert!(!crate::proc::pid_alive(pid), "{arg}");
                let calls = crate::fake::home_lines("steam-calls");
                assert_eq!(!calls.is_empty(), asked, "{arg}");
            }
            assert!(
                crate::proc::pid_alive(own.id()),
                "the host's own Steam was closed"
            );
            own.kill().unwrap();
            own.wait().unwrap();
        });
        let _ = std::fs::remove_dir_all(&fake);
    }

    /// A Steam launch into a kept gamescope that runs another app closes the desktop's Steam and
    /// starts one there, beside that app. A shortcut follows once that Steam is up. The next launch
    /// goes to the same Steam. When the display ends, its Steam is asked to quit and the desktop's
    /// starts again. Any other launch, a Game Mode and another seat leave the desktop's Steam alone.
    /// It is closed beside a desktop the host does not recognise too.
    #[test]
    fn a_kept_gamescope_takes_a_steam_launch_from_the_desktops_steam() {
        let name = "a_kept_gamescope_takes_a_steam_launch_from_the_desktops_steam";
        let steam = r#"
echo "${GAMESCOPE_WAYLAND_DISPLAY:-desktop}: $*" >>"$HOME/steam-calls"
echo "$XDG_RUNTIME_DIR" >>"$HOME/steam-dirs"
pid=$(cat "$HOME/.steam/steam.pid" 2>/dev/null)
[ "$1" = -shutdown ] && {
    kill $(cat "$HOME/ends-meanwhile" 2>/dev/null) "$pid"; rm "$HOME/.steam/steam.pid"; exit; }
[ "$pid" ] && kill -0 "$pid" 2>/dev/null && exit
exec 3<>"$HOME/.steam/steam.pipe"
echo $$ >"$HOME/.steam/steam.pid"
sleep 30 >/dev/null 2>&1 3>&-
"#;
        let systemctl = r#"
echo "$*" >>"$HOME/systemctl-calls"
printf '%s\n' LoadState=loaded ActiveState=inactive ExecMainStartTimestampMonotonic=9
"#;
        let (fake, path) = crate::fake::fake_tool(name, "steam", steam);
        let (units, _) = crate::fake::fake_tool(name, "systemctl", systemctl);
        let path = format!("{}:{path}", units.display());
        crate::fake::in_child(module_path!(), name, &[("PATH", &path)], || {
            let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"));
            steam_pipe(&home);
            std::fs::create_dir_all(home.join(".steam/steam/logs")).unwrap();
            let steam_after = |old: Option<u32>| {
                let until = Instant::now() + Duration::from_secs(5);
                loop {
                    match home_steam_pid(&home) {
                        Some(pid) if Some(pid) != old => return pid,
                        _ => assert!(
                            Instant::now() < until,
                            "no Steam started: {:?}",
                            crate::fake::home_lines("steam-calls")
                        ),
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            };
            // The shell exits at once, so its child is nobody's descendant here.
            let start = ["-c", "steam -silent >/dev/null 2>&1 &"];
            assert!(Command::new("sh").args(start).status().unwrap().success());
            let desktop = steam_after(None);

            let seat = "pf-test-kept-seat";
            let spawn = |secs: &str| {
                let game = Command::new("sleep")
                    .arg(secs)
                    .env("GAMESCOPE_WAYLAND_DISPLAY", seat)
                    .spawn();
                let spawn = GamescopeProc {
                    child: game.unwrap(),
                    desktop_steam: None,
                    log: home.join("log"),
                    relay: home.join("relay"),
                    steam_home: None,
                    steam_dir: None,
                    started: Instant::now(),
                };
                spawn.list(Some(seat.into()));
                spawn
            };
            // Its gamescope exited, and the next one took the socket name.
            let mut gone = spawn("0");
            gone.child.wait().unwrap();
            let kept = spawn("60");
            let launch = |cmd: &str, seat: &str| {
                let mut child = launch_into_session(cmd, Some(seat)).unwrap();
                std::thread::spawn(move || child.wait());
            };
            let shortcut = "steam steam://rungameid/13835058055282163712";

            crate::fake::show_kind(crate::ActiveKind::DesktopKde);
            launch("true", seat);
            launch(shortcut, "pf-test-other-seat");
            crate::fake::show_kind(crate::ActiveKind::Gaming);
            launch(shortcut, seat);
            let calls = || crate::fake::home_lines("steam-calls");
            let until = Instant::now() + Duration::from_secs(5);
            // Both forwarders ran: a late one would find no Steam and become it.
            while calls().iter().filter(|c| c.contains("rungameid")).count() < 2 {
                assert!(
                    Instant::now() < until,
                    "a launch did not run: {:?}",
                    calls()
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(home_steam_pid(&home), Some(desktop), "Steam was closed");
            assert!(!calls().iter().any(|c| c.contains("-shutdown")));

            assert!(!crate::steam_runs_beside(seat));
            // A desktop the host does not recognise.
            crate::fake::show_kind(crate::ActiveKind::None);
            launch(shortcut, seat);
            crate::fake::show_kind(crate::ActiveKind::DesktopKde);
            assert!(crate::steam_runs_beside(seat));
            assert!(!crate::proc::pid_alive(desktop), "it would take the launch");
            let inside = steam_after(Some(desktop));
            assert_eq!(live_spawn_of(inside), Some(kept.child.id()));
            let steamos = if steam_in_game_mode() {
                " -steamos3"
            } else {
                ""
            };
            let cold = format!("{seat}: -gamepadui{steamos}");
            assert!(calls().contains(&cold), "{:?}", calls());
            let dirs = crate::fake::home_lines("steam-dirs");
            let own = dirs.iter().find(|d| d.contains("punktfunk-steam-"));
            let own = std::path::PathBuf::from(own.expect("it sees the desktop's sockets"));
            let sent = "desktop: steam://rungameid/13835058055282163712".to_string();
            let before = calls().iter().filter(|c| **c == sent).count();
            let until = Instant::now() + Duration::from_secs(20);
            while calls().iter().filter(|c| **c == sent).count() == before {
                assert!(Instant::now() < until, "the shortcut was not sent");
                crate::fake::note_home(".steam/steam/logs/console_log.txt", STEAM_UP_MARKER);
                std::thread::sleep(Duration::from_millis(100));
            }

            launch("steam steam://rungameid/570", seat);
            let forwarded = format!("{seat}: steam://rungameid/570");
            while !calls().contains(&forwarded) {
                assert!(Instant::now() < until, "the second launch did not run");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(home_steam_pid(&home), Some(inside), "one Steam serves both");
            assert!(crate::proc::pid_alive(kept.child.id()), "the game stays");
            let started = || {
                let calls = crate::fake::home_lines("systemctl-calls");
                calls.iter().any(|c| c.contains(" start "))
            };
            drop(gone);
            assert!(crate::proc::pid_alive(inside), "Steam is not on that one");
            assert!(!started(), "the display still runs");
            // An acquire that replaces the display holds the desktop's Steam away until its create.
            let replaces = DesktopSteamAway::held();
            assert!(replaces.is_some());
            drop(kept);
            assert!(!started(), "between two gamescopes");
            drop(replaces);
            assert!(
                !crate::proc::pid_alive(inside),
                "Steam outlived its display"
            );
            assert_eq!(calls().last().unwrap(), "desktop: -shutdown");
            assert!(started(), "the desktop's Steam did not come back");
            assert!(!own.exists(), "its runtime dir stayed");

            // A gamescope that ends while the desktop's Steam closes starts no Steam.
            assert!(Command::new("sh").args(start).status().unwrap().success());
            steam_after(Some(inside));
            let ending = spawn("60");
            std::fs::write(home.join("ends-meanwhile"), ending.child.id().to_string()).unwrap();
            let (steams, units) = (
                calls().len(),
                crate::fake::home_lines("systemctl-calls").len(),
            );
            assert!(launch_into_session(shortcut, Some(seat)).is_err());
            assert_eq!(calls().split_off(steams), ["desktop: -shutdown"]);
            let units = crate::fake::home_lines("systemctl-calls").split_off(units);
            assert!(units.iter().any(|c| c.contains(" start ")), "{units:?}");
            drop(ending);

            // With no Steam to close, the launch starts one on the display all the same.
            let kept = spawn("60");
            launch("steam -gamepadui", seat);
            let inside = steam_after(None);
            assert!(crate::steam_runs_beside(seat));
            drop(kept);
            assert!(
                !crate::proc::pid_alive(inside),
                "Steam outlived its display"
            );
        });
        for dir in [fake, units] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Bazzite's Big Picture shortcut asks the Steam of the session it is launched into, and quits
    /// none. `steam` is a fake on the child's PATH.
    #[test]
    fn bazzites_big_picture_keeps_the_sessions_steam() {
        let name = "bazzites_big_picture_keeps_the_sessions_steam";
        let script = r#"
[ $# = 0 ] && { read -r _; exit; }
echo "$*" >>"$HOME/steam-calls"
"#;
        let (fake, path) = crate::fake::fake_tool(name, "steam", script);
        crate::fake::in_child(module_path!(), name, &[("PATH", &path)], || {
            let seat = "pf-test-bazzite-seat";
            let mut own = Command::new("steam")
                .env("DISPLAY", ":77")
                .env("GAMESCOPE_WAYLAND_DISPLAY", seat)
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            let mut launch = launch_into_session(BAZZITE_BIG_PICTURE, Some(seat)).unwrap();
            launch.wait().unwrap();
            let calls = crate::fake::home_lines("steam-calls");
            assert_eq!(calls, ["-gamepadui steam://open/bigpicture"]);
            assert!(crate::proc::pid_alive(own.id()), "Steam was quit");
            own.kill().unwrap();
            own.wait().unwrap();
        });
        let _ = std::fs::remove_dir_all(&fake);
    }

    /// A Steam that starts hands over to a child and loses the request it got. The child is asked
    /// when it reads the pipe, and only once although it takes a second to quit. In between only
    /// the update window has the pipe open, and nothing is asked. `steam` is a fake on the PATH.
    #[test]
    fn a_steam_that_is_still_starting_is_closed() {
        let name = "a_steam_that_is_still_starting_is_closed";
        let script = r#"
pipe="$HOME/.steam/steam.pipe"
case "$1" in
-shutdown)
    [ -e "$HOME/reads" ] && echo asked >>"$HOME/steam-calls" || echo unread >>"$HOME/steam-calls"
    echo quit >"$pipe" ;;
-child)
    echo $$ >"$HOME/.steam/steam.pid"
    read -r _
    sleep 1 ;;
-child-update-ui)
    exec <"$pipe"
    sleep 1 ;;
*)
    touch "$HOME/reads"
    read -r _
    exec </dev/null
    rm "$HOME/reads"
    touch "$HOME/hands-over"
    steam -child-update-ui </dev/null
    touch "$HOME/reads"
    # Without the subshell, dash opens the pipe in this process too.
    (exec steam -child <"$pipe") ;;
esac
"#;
        let (fake, path) = crate::fake::fake_tool(name, "steam", script);
        crate::fake::in_child(module_path!(), name, &[("PATH", &path)], || {
            let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"));
            let pipe = steam_pipe(&home);
            // Every fake Steam reads until this write end closes, so none outlives a failed test.
            let mut open = std::fs::OpenOptions::new();
            let mut writer = open.read(true).write(true).open(&pipe).unwrap();
            for (handing_over, calls) in [(false, &["asked", "asked"][..]), (true, &["asked"])] {
                let _ = std::fs::remove_file(home.join("steam-calls"));
                let _ = std::fs::remove_file(home.join("reads"));
                let _ = std::fs::remove_file(home.join("hands-over"));
                // The shell exits at once, so its child is nobody's descendant here.
                let out = Command::new("sh")
                    .args(["-c", "steam -silent <\"$0\" >/dev/null 2>&1 & echo $!"])
                    .arg(&pipe)
                    .output()
                    .unwrap();
                std::fs::write(home.join(".steam/steam.pid"), &out.stdout).unwrap();
                let until = Instant::now() + Duration::from_secs(5);
                let wait_for = |file: &str| {
                    while !home.join(file).exists() {
                        assert!(Instant::now() < until, "the fake Steam did not start");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                };
                wait_for("reads");
                if handing_over {
                    std::io::Write::write_all(&mut writer, b"go\n").unwrap();
                    wait_for("hands-over");
                }
                assert!(free_desktop_steam(None).unwrap());
                assert_eq!(desktop_steam_pid(), None);
                assert_eq!(crate::fake::home_lines("steam-calls"), calls);
            }
        });
        let _ = std::fs::remove_dir_all(&fake);
    }

    /// Steam's console log is not UTF-8 throughout. One such byte before the marker must not
    /// hold a shortcut launch for the whole wait.
    #[test]
    fn steam_is_seen_up_past_a_byte_that_is_not_utf8() {
        let dir = std::env::temp_dir().join(format!("pf-steam-log-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let log = dir.join("console-linux.txt");
        let mut bytes = b"\xff boot\n".to_vec();
        bytes.extend_from_slice(STEAM_UP_MARKER.as_bytes());
        bytes.push(b'\n');
        std::fs::write(&log, bytes).unwrap();
        assert!(steam_up_since(&log, &mut 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_steam_is_matched_to_its_own_unit_only() {
        let game_mode = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/\
                         gamescope-session-plus@steam.service\n";
        assert!(cgroup_names_unit(
            game_mode,
            "gamescope-session-plus@steam.service"
        ));
        assert!(!cgroup_names_unit(game_mode, SESSION_UNIT));
        let ours = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/\
                    punktfunk-gamescope.service/sub\n";
        assert!(cgroup_names_unit(ours, SESSION_UNIT));
        // A prefix of another unit's name is not that unit.
        assert!(!cgroup_names_unit(ours, "punktfunk"));
    }

    #[test]
    fn exclusive_frees_the_box_session_for_a_non_steam_launch_too() {
        // Non-Steam Exclusive: the box session is DRM master of the TV.
        assert!(free_box_session_for_exclusive(false, true));
        // A Steam launch is already handled by the arm above this one — and that arm is the
        // failing one (the single instance is not optional), so this gate must not also fire and
        // free the session a second time.
        assert!(!free_box_session_for_exclusive(true, true));
        // Not exclusive: the operator did not ask for their screens to go dark, so a non-Steam
        // launch must keep leaving the box's session strictly alone. This is what makes `extend`
        // and the `SharedDesktop` preset ("never blank the real monitors") mean what they say.
        assert!(!free_box_session_for_exclusive(false, false));
        assert!(!free_box_session_for_exclusive(true, false));
    }

    #[test]
    fn steam_launch_detection() {
        assert!(is_steam_launch("steam steam://rungameid/570"));
        assert!(is_steam_launch("steam -silent steam://rungameid/570"));
        assert!(!is_steam_launch("vkcube"));
        assert!(!is_steam_launch("lutris lutris:rungameid/42"));
        // A launch without a URI, such as Big Picture itself, must still count: it needs the
        // single instance freed.
        assert!(is_steam_launch("steam -gamepadui"));
        assert!(is_steam_launch("steam"));
        // Everything that asks sees the script as what it ends in, not only the launch.
        assert!(is_steam_launch(BAZZITE_BIG_PICTURE));
        assert!(!is_steam_launch("/usr/bin/bazzite-steam-bpm --x"));
        // A command that merely mentions steam elsewhere is not a Steam client launch.
        assert!(!is_steam_launch("mygame --steam-overlay"));
    }

    /// A launch into a gamescope beside a live desktop: the host's env names the desktop.
    #[test]
    fn a_launch_into_the_session_sees_gamescope_not_the_desktop() {
        let mut c = Command::new("true");
        c.env("WAYLAND_DISPLAY", "wayland-0")
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_CURRENT_DESKTOP", "KDE");
        let inside = crate::proc::DisplayEnv {
            display: Some(":1".into()),
            gamescope_wayland: Some("gamescope-0".into()),
            pulse_sink: Some("speaker".into()),
            pulse_source: Some("mic".into()),
            ..Default::default()
        };
        as_gamescope_child(&mut c, inside);
        let env = c
            .get_envs()
            .map(|(k, v)| {
                let s = |o: &std::ffi::OsStr| o.to_string_lossy().into_owned();
                (s(k), v.map(s))
            })
            .collect::<std::collections::HashMap<_, _>>();
        let get = |name: &str| env[name].as_deref();
        assert_eq!(get("WAYLAND_DISPLAY"), None);
        assert_eq!(get("XDG_SESSION_TYPE"), Some("x11"));
        assert_eq!(get("XDG_CURRENT_DESKTOP"), Some("gamescope"));
        assert_eq!(get("DISPLAY"), Some(":1"));
        assert_eq!(get("GAMESCOPE_WAYLAND_DISPLAY"), Some("gamescope-0"));
        assert_eq!(get("GDK_BACKEND"), Some("x11"));
        assert_eq!(get("PULSE_SINK"), Some("speaker"));
        assert!(!env.contains_key("PIPEWIRE_NODE"));
        assert_eq!(get("PULSE_SOURCE"), Some("mic"));
    }

    #[test]
    fn only_flatpak_gets_gamescopes_wayland_socket() {
        let shaped = |cmd| shape_flatpak_command(cmd);
        let socket = FLATPAK_WAYLAND;
        let pins = "--env=GDK_BACKEND=x11 --env=QT_QPA_PLATFORM=xcb";
        assert_eq!(shaped("steam -gamepadui steam://rungameid/1145350"), None);
        assert_eq!(shaped("lutris lutris:rungameid/42"), None);
        assert_eq!(shaped("flatpak-spawn --host mygame"), None);
        assert_eq!(shaped("flatpak update -y"), None);
        assert_eq!(
            shaped("flatpak run com.heroicgameslauncher.hgl"),
            Some(format!(
                "{socket}flatpak run --socket=x11 {pins} com.heroicgameslauncher.hgl"
            ))
        );
        // The export reaches the whole compound command, not only its first word.
        assert_eq!(
            shaped("cd '/mnt/games' && 'flatpak' 'run' 'net.rpcs3.RPCS3' '--no-gui'"),
            Some(format!(
                "{socket}cd '/mnt/games' && 'flatpak' 'run' --socket=x11 {pins} \
                 'net.rpcs3.RPCS3' '--no-gui'"
            ))
        );
        // A flatpak desktop entry's `Exec=`, field codes stripped, behind a global option.
        assert_eq!(
            shaped("/usr/bin/flatpak --user run --branch=stable org.xonotic.Xonotic"),
            Some(format!(
                "{socket}/usr/bin/flatpak --user run --socket=x11 {pins} \
                 --branch=stable org.xonotic.Xonotic"
            ))
        );
    }

    /// Words go right after `run`, quoted or not, and gamescope's shaping still lands there
    /// after them. A command that runs no flatpak is left alone.
    #[test]
    fn words_after_flatpak_run_stack_with_gamescopes() {
        let flag = " --no-documents-portal";
        assert_eq!(flatpak_with_args("flatpak-spawn --host mygame", flag), None);
        assert_eq!(flatpak_with_args("flatpak update -y", flag), None);
        let exec = "'flatpak' 'run' '--filesystem=/roms' 'io.mgba.mGBA' '-f' '/roms/a b.zip'";
        let seat = flatpak_with_args(exec, flag).unwrap();
        assert_eq!(
            seat,
            "'flatpak' 'run' --no-documents-portal '--filesystem=/roms' 'io.mgba.mGBA' '-f' \
             '/roms/a b.zip'"
        );
        let shaped = shape_flatpak_command(&seat).unwrap();
        let pins = "--env=GDK_BACKEND=x11 --env=QT_QPA_PLATFORM=xcb";
        let tail = format!("'run' --socket=x11 {pins} --no-documents-portal '--filesystem=/roms'");
        assert!(shaped.contains(&tail), "{shaped}");
        assert_eq!(
            flatpak_with_args("gamemoderun /usr/bin/flatpak --user run org.x.X", flag).as_deref(),
            Some("gamemoderun /usr/bin/flatpak --user run --no-documents-portal org.x.X")
        );
        assert_eq!(
            flatpak_with_args("cd '/g/flatpak' && 'flatpak' 'run' 'org.x.X'", flag).as_deref(),
            Some("cd '/g/flatpak' && 'flatpak' 'run' --no-documents-portal 'org.x.X'")
        );
    }

    /// Flatpak 1.19 honours only a `wayland-*` name: the prefix must leave one that reaches
    /// gamescope's socket.
    #[test]
    fn the_flatpak_prefix_links_a_wayland_name_to_gamescope() {
        let dir = std::env::temp_dir().join(format!("pf-gs-wl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = Command::new("sh")
            .arg("-c")
            .arg(format!("{FLATPAK_WAYLAND}printf %s \"$WAYLAND_DISPLAY\""))
            .env("GAMESCOPE_WAYLAND_DISPLAY", "gamescope-7")
            .env("XDG_RUNTIME_DIR", &dir)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "wayland-gamescope-7");
        let link = std::fs::read_link(dir.join("wayland-gamescope-7")).unwrap();
        assert_eq!(link, std::path::Path::new("gamescope-7"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dedicated_command_shaping() {
        // (typed, on a desktop box, where Game Mode runs)
        let table = [
            (
                "steam steam://rungameid/570",
                "steam -gamepadui steam://rungameid/570",
                "steam -gamepadui -steamos3 steam://rungameid/570",
            ),
            // The library's Big Picture entry, then the GameStream "Steam" app.
            (
                "steam -gamepadui steam://open/bigpicture",
                "steam -gamepadui steam://open/bigpicture",
                "steam -steamos3 -gamepadui steam://open/bigpicture",
            ),
            (
                "steam -gamepadui",
                "steam -gamepadui",
                "steam -steamos3 -gamepadui",
            ),
            // A typed `-steamos3` stays on every box. A seat's Game Mode launch names both flags.
            (
                "steam -silent -steamos3 steam://rungameid/570",
                "steam -gamepadui -silent -steamos3 steam://rungameid/570",
                "steam -gamepadui -silent -steamos3 steam://rungameid/570",
            ),
            (
                "steam -gamepadui -steamos3 steam://open/bigpicture",
                "steam -gamepadui -steamos3 steam://open/bigpicture",
                "steam -gamepadui -steamos3 steam://open/bigpicture",
            ),
            // Only the leading `steam` gains flags; the rest, quotes and later commands, stays.
            (
                "steam -gamepadui steam://open/bigpicture || steam -gamepadui",
                "steam -gamepadui steam://open/bigpicture || steam -gamepadui",
                "steam -steamos3 -gamepadui steam://open/bigpicture || steam -gamepadui",
            ),
            (
                "steam steam://rungameid/570 & echo \"a  b\"",
                "steam -gamepadui steam://rungameid/570 & echo \"a  b\"",
                "steam -gamepadui -steamos3 steam://rungameid/570 & echo \"a  b\"",
            ),
            // A flag in a later command does not count for the first one.
            (
                "steam steam://rungameid/570 || steam -gamepadui -steamos3",
                "steam -gamepadui steam://rungameid/570 || steam -gamepadui -steamos3",
                "steam -gamepadui -steamos3 steam://rungameid/570 || steam -gamepadui -steamos3",
            ),
            (
                "steam steam://rungameid/570; steam -gamepadui",
                "steam -gamepadui steam://rungameid/570; steam -gamepadui",
                "steam -gamepadui -steamos3 steam://rungameid/570; steam -gamepadui",
            ),
            // -gamepadui makes it Big Picture, whatever URI it opens.
            (
                "steam -gamepadui steam://open/main",
                "steam -gamepadui steam://open/main",
                "steam -steamos3 -gamepadui steam://open/main",
            ),
            // The library's desktop window entry, then the same with a flag in a later command.
            (
                "steam steam://open/main",
                "steam -silent steam://open/main",
                "steam -silent -steamos3 steam://open/main",
            ),
            (
                "  steam steam://open/main && echo -gamepadui",
                "steam -silent steam://open/main && echo -gamepadui",
                "steam -silent -steamos3 steam://open/main && echo -gamepadui",
            ),
        ];
        for (typed, desktop, game_mode) in table {
            for (on, want) in [(false, desktop), (true, game_mode)] {
                assert_eq!(shape_dedicated_command(typed, on), want, "{typed}");
                assert_eq!(shape_dedicated_command(want, on), want, "idempotent");
            }
        }
        // Neither a Steam URI nor `-gamepadui`, or no Steam at all: as typed on every box.
        for same in [
            "vkcube",
            "lutris lutris:rungameid/42",
            "steam -bigpicture",
            "steam",
        ] {
            assert_eq!(shape_dedicated_command(same, false), same);
            assert_eq!(shape_dedicated_command(same, true), same);
        }
    }

    /// Big Picture and Steam games need `--steam`. The desktop window must not have it: gamescope
    /// would hide each game started there.
    #[test]
    fn the_desktop_window_runs_without_gamescopes_steam_mode() {
        let steam_mode = |app: &str| {
            [false, true]
                .map(|game_mode| wants_steam_mode(&shape_dedicated_command(app, game_mode)))
        };
        assert_eq!(steam_mode("steam steam://open/main"), [false; 2]);
        for big_picture in [
            "steam -gamepadui",
            "steam -gamepadui steam://open/bigpicture",
            "steam steam://rungameid/570",
            "steam -gamepadui steam://open/main",
            "steam",
        ] {
            assert_eq!(steam_mode(big_picture), [true; 2], "{big_picture}");
        }
        assert_eq!(steam_mode("lutris lutris:rungameid/42"), [false; 2]);
    }

    #[test]
    fn only_a_shortcut_launch_is_held_back_from_steams_command_line() {
        // 64-bit `rungameid` (appid << 32 | the shortcut marker) — the id Steam's UI cannot
        // resolve while it is still starting.
        let shortcut = "steam -gamepadui steam://rungameid/15155503380618543104";
        assert_eq!(
            deferred_shortcut_uri(shortcut).as_deref(),
            Some("steam://rungameid/15155503380618543104")
        );
        assert_eq!(
            without_uri(shortcut, "steam://rungameid/15155503380618543104"),
            "steam -gamepadui"
        );
        // A Steam game's id IS its appid: it survives that lookup, so it keeps riding the spawn.
        assert_eq!(
            deferred_shortcut_uri("steam -gamepadui steam://rungameid/570"),
            None
        );
        // Highest appid that still fits, and the first that does not.
        assert_eq!(
            deferred_shortcut_uri("steam steam://rungameid/4294967295"),
            None
        );
        assert!(deferred_shortcut_uri("steam steam://rungameid/4294967296").is_some());
        // Other launchers and a Steam client with nothing to run carry no launch to hold.
        assert_eq!(deferred_shortcut_uri("steam -gamepadui"), None);
        assert_eq!(deferred_shortcut_uri("lutris lutris:rungameid/2"), None);
        assert_eq!(
            deferred_shortcut_uri("heroic --no-gui steam://rungameid/15155503380618543104"),
            None
        );
    }

    #[test]
    fn desktop_steam_cgroup_ownership() {
        // A desktop-launched Steam (the instance-conflict case).
        assert!(!cgroup_is_punktfunk_owned(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-steam-48605.scope"
        ));
        // KDE spawns app scopes too; still foreign.
        assert!(!cgroup_is_punktfunk_owned(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-steam@0f3a.service"
        ));
        // Our own dedicated spawn tree (Steam nested under the host service).
        assert!(cgroup_is_punktfunk_owned(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/punktfunk-host.service"
        ));
        // The host-managed gamescope session unit (SESSION_UNIT).
        assert!(cgroup_is_punktfunk_owned(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/punktfunk-gamescope.service"
        ));
        assert!(!cgroup_is_punktfunk_owned(""));
    }
}
