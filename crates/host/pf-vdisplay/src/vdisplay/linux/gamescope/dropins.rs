//! Files the host writes for the box's systemd user units: the SteamOS headless shim and
//! drop-in, the `gamescope-session-plus@` bind drop-in, and the idle drop-ins that park Game Mode,
//! or SteamOS's Game Mode Steam, during a takeover.

use super::*;

fn headless_shim_dir() -> std::path::PathBuf {
    let base = crate::session::runtime_dir();
    std::path::Path::new(&base).join("punktfunk-gsbin")
}

/// PATH shim: rewrite SteamOS's hardcoded panel args to headless at `PF_W`/`PF_H`/`PF_HZ`.
/// `PF_HZ` is [`game_hz`] on `-r` only — it must not change the negotiated resolution.
///
/// SteamOS 3.8's session reads gamescope's ready line (`-R`) for 3 s, and its unit fails at 5 s
/// without it. A headless start can take longer, so the shim takes the line on its own pipe for
/// up to [`HEADLESS_READY_SECS`] and does what the session would: hand the line on, write
/// `gamescope-environment`, notify systemd. It reads a second at a time and stops once gamescope
/// is gone, so a start that dies fails the unit at once.
///
/// The shim outlives the ready line as gamescope's parent. It renames its process, because
/// [`crate::detect_active_session`] takes the lowest pid named `gamescope` for the compositor.
///
/// Gamescope starts without [`PATCHED_EDID_ENV`], as in [`gamescope_bin_wrapper_script`]. The
/// environment the shim writes for the session keeps the variable.
fn headless_shim_body(bin: &str) -> String {
    // `$PF_HDR_ARGS` is unquoted for the same reason as in the GAMESCOPE_BIN wrapper: it is our
    // own flag list ([`hdr_args`]) and must word-split into separate argv entries. `bin` is
    // quoted: the path may hold a space. The ready line is read in one-second slices with the
    // liveness check between them; a slice that ends mid-line keeps its part (`read -t` saves
    // partial input), so the pieces are joined before they are split into display and seat.
    let bin = format!("env -u {PATCHED_EDID_ENV} {}", shell_word(bin));
    format!(
        r#"#!/bin/bash
W="${{PF_W:-1920}}"; H="${{PF_H:-1080}}"; HZ="${{PF_HZ:-60}}"
keep=(); ready=
while [ $# -gt 0 ]; do
  case "$1" in
    --generate-drm-mode|-w|-h|-W|-H|-O|--prefer-output) shift 2;;
    -R) ready="$2"; shift 2;;
    *) keep+=("$1"); shift;;
  esac
done
set -- --backend headless -W "$W" -H "$H" -w "$W" -h "$H" -r "$HZ" ${{PF_HDR_ARGS}} "${{keep[@]}}"
[ -n "$ready" ] || exec {bin} "$@"
printf pf-gs-shim > "/proc/$$/comm"
own="${{0%/*}}/ready.$$"
rm -f "$own"; mkfifo "$own"
{bin} "$@" -R "$own" &
gs=$!
exec 3<> "$own"
up=; line=
for ((i = 0; i < {secs}; i++)); do
  if read -r -t 1 part <&3; then line+="$part"; up=1; break; fi
  line+="$part"
  kill -0 "$gs" 2>/dev/null || break
done
exec 3<&-
if [ -n "$up" ]; then
  read -r x wl <<<"$line"
  printf '%s %s\n' "$x" "$wl" 1<> "$ready"
  export DISPLAY="$x" GAMESCOPE_WAYLAND_DISPLAY="$wl"
  env > "$XDG_RUNTIME_DIR/gamescope-environment"
  systemd-notify --ready
fi
rm -f "$own"
wait "$gs"
"#,
        secs = HEADLESS_READY_SECS,
    )
}

/// How long a headless gamescope may take to answer. The drop-in's start timeout sits above it.
const HEADLESS_READY_SECS: u32 = 40;

pub(super) fn write_headless_shim() -> Result<std::path::PathBuf> {
    let shim_body = headless_shim_body(gamescope_bin());
    let dir = headless_shim_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("mkdir {}", dir.display()))?;
    let shim = dir.join("gamescope");
    std::fs::write(&shim, &shim_body).with_context(|| format!("write shim {}", shim.display()))?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755))
        .with_context(|| format!("chmod shim {}", shim.display()))?;
    Ok(dir)
}

/// `zz-` sorts last, overriding any distro drop-in. Runtime dir, like the bind drop-in: a host that
/// dies mid-takeover must not leave the panel's Game Mode headless past a reboot.
pub(super) fn steamos_dropin_path() -> std::path::PathBuf {
    let base = crate::session::runtime_dir();
    std::path::Path::new(&base)
        .join("systemd/user/gamescope-session.service.d/zz-punktfunk-headless.conf")
}

/// `$HOME` copy an older host wrote. Nothing else removes it. Swept on sight.
fn legacy_steamos_dropin_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/deck".to_string());
    std::path::Path::new(&home)
        .join(".config/systemd/user/gamescope-session.service.d/zz-punktfunk-headless.conf")
}

/// SIGKILL for gamescope when the target stops: its SIGTERM leaks the NVIDIA GPU context (see
/// [`kill_unit`]). Steam stops first, cleanly, in its own `steam-launcher.service`.
const STEAMOS_KILL_LINE: &str = "KillSignal=SIGKILL\n";

pub(super) fn write_steamos_dropin(
    shim_dir: &std::path::Path,
    gpu: Option<&pf_gpu::session::SessionGpu>,
    mode: Mode,
    hdr: bool,
    mm: Option<(u16, u16)>,
) -> Result<()> {
    // Stale desktop DISPLAY/WAYLAND_DISPLAY in the manager env would make gamescope attach instead
    // of becoming the display server. The start timeout sits above the shim's ready wait.
    let body = format!(
        "[Service]\n\
         {STEAMOS_KILL_LINE}\
         TimeoutStartSec={timeout}\n\
         Environment=PATH={shim}:/usr/bin:/bin:/usr/local/bin\n\
         Environment=PF_W={w}\n\
         Environment=PF_H={h}\n\
         Environment=PF_HZ={hz}\n\
         Environment=\"PF_HDR_ARGS={hdr_args}\"\n\
         {xkb}\
         UnsetEnvironment=DISPLAY WAYLAND_DISPLAY\n",
        timeout = HEADLESS_READY_SECS + 20,
        shim = shim_dir.display(),
        xkb = xkb_unit_lines(),
        w = mode.width,
        h = mode.height,
        hz = game_hz(mode.refresh_hz),
        // Quoted: systemd `Environment=` with spaces otherwise keeps only the first flag.
        // SteamOS never reads `CUSTOM_REFRESH_RATES`; the shim only forwards `PF_HDR_ARGS`.
        hdr_args = managed_flags(gpu, hdr, game_hz(mode.refresh_hz), mm)
            .into_iter()
            // Advertised set vs `-r` = `PF_HZ` (frame-limited) — same split as `launch_session`.
            .chain(refresh_rate_args(mode.refresh_hz.max(1)))
            .collect::<Vec<_>>()
            .join(" "),
    );
    tracing::info!(game_cap = %game_cap(game_hz(mode.refresh_hz)), "gamescope: managed session's game cap");
    write_steamos_dropin_body(&body)
}

/// Hand-back: only the kill signal stays, so the restart that stops our headless gamescope uses it.
pub(super) fn write_steamos_handback_dropin() -> Result<()> {
    write_steamos_dropin_body(&format!("[Service]\n{STEAMOS_KILL_LINE}"))
}

fn write_steamos_dropin_body(body: &str) -> Result<()> {
    let path = steamos_dropin_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("mkdir {}", parent.display()))?;
    }
    std::fs::write(&path, body).with_context(|| format!("write drop-in {}", path.display()))
}

/// `true` when either copy existed.
pub(super) fn remove_steamos_dropin() -> bool {
    let runtime = std::fs::remove_file(steamos_dropin_path()).is_ok();
    std::fs::remove_file(legacy_steamos_dropin_path()).is_ok() || runtime
}

/// Autologin-unit bind drop-in. Must live in `$XDG_RUNTIME_DIR`, not `$HOME`: it applies to the
/// whole `gamescope-session-plus@` template, and every source it binds is tmpfs. A `$HOME` copy
/// survives a reboot that deletes its sources, and a missing bind source fails Game Mode outright.
pub(super) fn session_plus_dropin_path() -> std::path::PathBuf {
    let base = crate::session::runtime_dir();
    std::path::Path::new(&base)
        .join("systemd/user/gamescope-session-plus@.service.d/zz-punktfunk-bind.conf")
}

/// `$HOME` copy of the bind drop-in: outlives the tmpfs paths it names. Swept on sight.
fn legacy_session_plus_dropin_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/deck".to_string());
    std::path::Path::new(&home)
        .join(".config/systemd/user/gamescope-session-plus@.service.d/zz-punktfunk-bind.conf")
}

/// Idle drop-in replaces Game Mode `ExecStart`. Runtime-dir so a dead host cannot leave Game Mode
/// as a sleep; [`restore_takeover_on_startup`] still sweeps it.
pub(super) fn idle_dropin_path() -> std::path::PathBuf {
    let base = crate::session::runtime_dir();
    std::path::Path::new(&base)
        .join("systemd/user/gamescope-session-plus@.service.d/zz-punktfunk-idle.conf")
}

/// [`idle_dropin_path`] for SteamOS, where only [`STEAMOS_STEAM_UNIT`] idles.
fn steamos_idle_dropin_path() -> std::path::PathBuf {
    let base = crate::session::runtime_dir();
    std::path::Path::new(&base).join(format!(
        "systemd/user/{STEAMOS_STEAM_UNIT}.d/zz-punktfunk-idle.conf"
    ))
}

/// Idle `ExecStart` must actually execute: a unit that dies on start is the relogin storm.
fn sleep_binary() -> &'static str {
    ["/usr/bin/sleep", "/bin/sleep"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
        .unwrap_or("/usr/bin/sleep")
}

/// Idle autologin for the stream: replace `ExecStart` with sleep on the template. Steam is freed,
/// the autologin still succeeds (so the DM does not storm), and a user session-switch can still
/// be serviced — a stopped DM cannot.
pub(super) fn install_idle_dropin() -> Result<()> {
    write_idle_dropin(&idle_dropin_path(), &idle_dropin_body(sleep_binary()))
}

/// [`install_idle_dropin`] for SteamOS's Steam unit: Game Mode's compositor keeps the panel.
pub(super) fn install_steamos_idle_dropin() -> Result<()> {
    write_idle_dropin(
        &steamos_idle_dropin_path(),
        &steamos_idle_dropin_body(sleep_binary()),
    )
}

fn write_idle_dropin(path: &std::path::Path, body: &str) -> Result<()> {
    let dir = path
        .parent()
        .context("the idle drop-in path has no parent directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    std::fs::write(path, body).with_context(|| format!("write {}", path.display()))?;
    systemctl_user(&["daemon-reload"]);
    takeover().idle_dropin_armed = true;
    Ok(())
}

/// Empty `ExecStart=` first: the directive is list-valued, so an add-only drop-in would run the
/// real session *and* the sleep. SIGKILL is the stop signal of the restart that idles the unit
/// ([`super::idle_unit`]), as in [`super::kill_unit`].
fn idle_dropin_body(sleep_bin: &str) -> String {
    format!("[Service]\nKillSignal=SIGKILL\nExecStart=\nExecStart={sleep_bin} infinity\n")
}

/// [`idle_dropin_body`] without the unit's start and stop hooks: they are SteamOS's
/// `steam-short-session-tracker`, which counts every Steam exit under 60 s and moves `~/.steam`
/// aside at three. Steam quitting for the stream is not Steam failing.
fn steamos_idle_dropin_body(sleep_bin: &str) -> String {
    format!(
        "{}ExecStartPre=\nExecStopPost=\n",
        idle_dropin_body(sleep_bin)
    )
}

/// Not gated on the armed flag: a drop-in that outlived a dead host still has to be swept.
pub(super) fn remove_idle_dropin() -> bool {
    // Both paths every time: a host that died idling one layout leaves its file behind.
    let mut removed = false;
    for path in [idle_dropin_path(), steamos_idle_dropin_path()] {
        removed |= std::fs::remove_file(path).is_ok();
    }
    takeover().idle_dropin_armed = false;
    if removed {
        systemctl_user(&["daemon-reload"]);
    }
    removed
}

/// [`remove_idle_dropin`] for SteamOS's Steam unit alone, for a caller that holds the takeover
/// and reloads systemd itself.
pub(super) fn remove_steamos_idle_dropin() -> bool {
    std::fs::remove_file(steamos_idle_dropin_path()).is_ok()
}

/// Box-session drop-in: bind + WSI opt-out. No bind to arm → remove any drop-in (`Ok(false)`);
/// keeping a bind the host decided against is the crash-loop the backstop exists to prevent.
pub(super) fn write_session_plus_dropin(
    wrapper: &std::path::Path,
    mode: Mode,
    hdr: bool,
    mm: Option<(u16, u16)>,
    wsi: WsiPlan,
) -> Result<bool> {
    let Some(bind) = arm_session_bind(wrapper) else {
        remove_session_plus_dropin();
        return Ok(false);
    };
    let path = session_plus_dropin_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("mkdir {}", parent.display()))?;
    }
    let body = format!(
        "[Service]\n\
         {binds}\
         Environment=PF_HZ={hz}\n\
         Environment=\"PF_HDR_ARGS={hdr_args}\"\n\
         {xkb}\
         {wsi}",
        binds = bind.unit_lines(),
        xkb = xkb_unit_lines(),
        hz = game_hz(mode.refresh_hz),
        hdr_args = our_flags(hdr, game_hz(mode.refresh_hz), mm).join(" "),
        wsi = wsi.unit_lines(hdr),
    );
    tracing::info!(game_cap = %game_cap(game_hz(mode.refresh_hz)), "gamescope: managed session's game cap");
    std::fs::write(&path, body).with_context(|| format!("write drop-in {}", path.display()))?;
    Ok(true)
}

/// Both homes: runtime and [`legacy_session_plus_dropin_path`]. Caller owes `daemon-reload` if
/// anything was removed — a removal that isn't reloaded still applies at next boot.
pub(super) fn remove_session_plus_dropin() -> bool {
    // Both paths every time; short-circuit would leave the `$HOME` copy that outlives a reboot.
    let mut removed = false;
    for path in [
        session_plus_dropin_path(),
        legacy_session_plus_dropin_path(),
    ] {
        removed |= std::fs::remove_file(&path).is_ok();
    }
    removed
}

/// Remove, settle the owed step, `daemon-reload`: the takeover and the template cannot disagree.
pub(super) fn disarm_session_plus_dropin() {
    let removed = remove_session_plus_dropin();
    takeover().settle(|s| matches!(s, TakeoverStep::RemoveSessionDropin));
    if removed {
        systemctl_user(&["daemon-reload"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_dropin_replaces_exec_start_rather_than_appending() {
        let body = idle_dropin_body("/usr/bin/sleep");
        assert_eq!(
            body, "[Service]\nKillSignal=SIGKILL\nExecStart=\nExecStart=/usr/bin/sleep infinity\n",
            "{body}"
        );
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines[2], "ExecStart=", "the reset must come first: {body}");
        // The path is resolved per box ([`sleep_binary`]) and must reach the unit verbatim — a
        // bare `sleep` would depend on the unit's PATH, and an ExecStart that fails to execute is
        // the failing unit the display manager relogin-loops against.
        assert!(idle_dropin_body("/bin/sleep").contains("ExecStart=/bin/sleep infinity"));
    }

    #[test]
    fn steamos_idle_dropin_clears_the_short_session_hooks() {
        let body = steamos_idle_dropin_body("/usr/bin/sleep");
        assert!(
            body.starts_with(&idle_dropin_body("/usr/bin/sleep")),
            "{body}"
        );
        let lines: Vec<&str> = body.lines().collect();
        assert!(lines.contains(&"ExecStartPre="), "{body}");
        assert!(lines.contains(&"ExecStopPost="), "{body}");
        assert!(
            steamos_idle_dropin_path()
                .ends_with("systemd/user/steam-launcher.service.d/zz-punktfunk-idle.conf"),
            "{}",
            steamos_idle_dropin_path().display()
        );
    }

    /// Runs the shim over a stand-in gamescope at `<tmp>/<sub>/gamescope`, with a session `-R`
    /// fifo when `ready`. Returns its exit status, how long it ran, and the scratch directory.
    /// `bash` reads the shim, so no `execve` meets a file just written.
    fn run_shim(
        tag: &str,
        sub: &str,
        fake_body: &str,
        ready: bool,
    ) -> (std::process::ExitStatus, Duration, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("pf-shim-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (bin, fake_dir) = (dir.join("bin"), dir.join(sub));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&fake_dir).unwrap();
        let script = |path: &std::path::Path, body: &str| {
            std::fs::write(path, body).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let fake = fake_dir.join("gamescope");
        script(&fake, fake_body);
        script(
            &bin.join("systemd-notify"),
            "#!/bin/sh\necho \"$1\" > \"$PF_T/notified\"\n",
        );
        let shim = dir.join("gamescope");
        script(&shim, &headless_shim_body(fake.to_str().unwrap()));
        let mut cmd = Command::new("bash");
        cmd.arg(&shim);
        if ready {
            let session_socket = dir.join("startup.socket");
            assert!(Command::new("mkfifo")
                .arg(&session_socket)
                .status()
                .unwrap()
                .success());
            cmd.arg("-R").arg(&session_socket);
        }
        let started = Instant::now();
        let status = cmd
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("XDG_RUNTIME_DIR", &dir)
            .env("PF_T", &dir)
            .env(PATCHED_EDID_ENV, "/last/screen.bin")
            .status()
            .unwrap();
        (status, started.elapsed(), dir)
    }

    /// The shim's gamescope is headless, so it never sees the last screen's EDID file.
    #[test]
    fn headless_shim_hides_the_edid_file_from_gamescope() {
        let fake =
            format!("#!/bin/sh\nprintf %s \"${{{PATCHED_EDID_ENV}-unset}}\" > \"$PF_T/edid\"\n");
        let (status, _, dir) = run_shim("edid", "gs", &fake, false);
        let seen = std::fs::read_to_string(dir.join("edid")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(status.success());
        assert_eq!(seen, "unset");
    }

    /// A gamescope that dies before its ready line ends the wait with its exit status, not 40 s
    /// later: the unit would sit `activating` for that long.
    #[test]
    fn headless_shim_ends_with_a_gamescope_that_died() {
        let (status, took, dir) = run_shim("died", "bin2", "#!/bin/bash\nexit 3\n", true);
        assert_eq!(status.code(), Some(3));
        assert!(took < Duration::from_secs(10), "waited {took:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `PUNKTFUNK_GAMESCOPE_BIN` with a space stays one word on both launch lines.
    #[test]
    fn headless_shim_runs_a_binary_whose_path_has_a_space() {
        let (status, _, dir) = run_shim(
            "plain",
            "my gamescope",
            "#!/bin/sh\necho ran > \"$PF_T/ran\"\n",
            false,
        );
        assert!(status.success());
        assert!(dir.join("ran").exists(), "the no-ready-line launch");
        let _ = std::fs::remove_dir_all(&dir);

        let ready =
            "#!/bin/bash\nwhile [ $# -gt 0 ]; do [ \"$1\" = -R ] && r=\"$2\"; shift; done\n\
                     echo ':7 gamescope-7' > \"$r\"\n";
        let (status, _, dir) = run_shim("ready", "my gamescope", ready, true);
        assert!(status.success());
        assert!(dir.join("notified").exists(), "the supervised launch");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The shim answers for a gamescope slower than the session's 3 s ready wait.
    /// gamescope writes its ready line in pieces under load. A `read -t 1` that times out
    /// mid-line keeps the partial input, and the next read must continue that line, not start
    /// a new one, which would give `DISPLAY=7` instead of `:7`.
    #[test]
    fn headless_shim_keeps_a_ready_line_split_across_a_timeout() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("pf-shim-split-{}", std::process::id()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = |path: &std::path::Path, body: &str| {
            std::fs::write(path, body).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let fake = dir.join("fake-gamescope");
        script(
            &fake,
            "#!/bin/bash\nwhile [ $# -gt 0 ]; do [ \"$1\" = -R ] && r=\"$2\"; shift; done\n\
             printf ':' > \"$r\"; sleep 1.5; printf '7 gamescope-7\\n' > \"$r\"\n",
        );
        script(&bin.join("systemd-notify"), "#!/bin/sh\nexit 0\n");
        let shim = dir.join("gamescope");
        script(&shim, &headless_shim_body(fake.to_str().unwrap()));
        let session_socket = dir.join("startup.socket");
        assert!(Command::new("mkfifo")
            .arg(&session_socket)
            .status()
            .unwrap()
            .success());
        let status = Command::new(&shim)
            .args(["-R"])
            .arg(&session_socket)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("XDG_RUNTIME_DIR", &dir)
            .status()
            .unwrap();
        assert!(status.success());
        let env = std::fs::read_to_string(dir.join("gamescope-environment")).unwrap();
        assert!(env.lines().any(|l| l == "DISPLAY=:7"), "{env}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn headless_shim_relays_a_late_ready_line() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("pf-shim-{}", std::process::id()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = |path: &std::path::Path, body: &str| {
            std::fs::write(path, body).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        // The line lands inside the shim's second one-second read, and the fake outlives it as
        // gamescope does. A fake that exits with its line can be gone before the shim looks.
        let fake = dir.join("fake-gamescope");
        script(
            &fake,
            "#!/bin/bash\nprintf '%s\\n' \"$@\" > \"$PF_T/argv\"\n\
             cp \"/proc/$PPID/comm\" \"$PF_T/parent\"\n\
             while [ $# -gt 0 ]; do [ \"$1\" = -R ] && r=\"$2\"; shift; done\n\
             sleep 1.5; echo ':7 gamescope-7' > \"$r\"; sleep 0.5\n",
        );
        script(
            &bin.join("systemd-notify"),
            "#!/bin/sh\necho \"$1\" > \"$PF_T/notified\"\n",
        );
        let shim = dir.join("gamescope");
        script(&shim, &headless_shim_body(fake.to_str().unwrap()));
        let session_socket = dir.join("startup.socket");
        let status = Command::new("mkfifo")
            .arg(&session_socket)
            .status()
            .unwrap();
        assert!(status.success());

        let status = Command::new(&shim)
            .args(["--generate-drm-mode", "fixed", "-e", "-R"])
            .arg(&session_socket)
            .args(["-T", "/dev/null", "-O", "*,eDP-1"])
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("XDG_RUNTIME_DIR", &dir)
            .env("PF_T", &dir)
            .env("PF_W", "1280")
            .env("PF_H", "720")
            .status()
            .unwrap();
        assert!(status.success());

        let argv = std::fs::read_to_string(dir.join("argv")).unwrap();
        let argv: Vec<&str> = argv.lines().collect();
        assert_eq!(&argv[..4], ["--backend", "headless", "-W", "1280"]);
        let parent = std::fs::read_to_string(dir.join("parent")).unwrap();
        assert_eq!(
            crate::session::kind_for_comm(parent.trim()),
            None,
            "the shim's process passes for a compositor: {parent}"
        );
        assert!(
            !argv.contains(&"-O"),
            "panel args must not reach gamescope: {argv:?}"
        );
        let ready = argv[argv.iter().position(|a| *a == "-R").unwrap() + 1];
        assert_ne!(
            ready,
            session_socket.to_str().unwrap(),
            "the shim answers on its own pipe"
        );
        let env = std::fs::read_to_string(dir.join("gamescope-environment")).unwrap();
        assert!(env.lines().any(|l| l == "DISPLAY=:7"), "{env}");
        assert!(env
            .lines()
            .any(|l| l == "GAMESCOPE_WAYLAND_DISPLAY=gamescope-7"));
        let notified = std::fs::read_to_string(dir.join("notified")).unwrap();
        assert_eq!(notified.trim(), "--ready");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
