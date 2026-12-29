//! What `power.*` and `host.restart` do on this host (`design/host-actions.md`), and the
//! per-verb probe the discovery route reports.
//!
//! [`pf_power`] sleeps, reboots and shuts down the machine; this module words its refusals for
//! a host's operator and restarts the host process itself.
//!
//! On Linux `packaging/linux/49-punktfunk-power.rules` authorizes group `punktfunk`. A foreign
//! inhibitor or a second local user makes logind refuse, and that is a `409 blocked`. The door
//! has no session, so `49-punktfunk-door.rules` grants it the second-user variants. A Mac host
//! restarts through the login agent or by reopening the app. Other platforms have no executor;
//! the mgmt route answers `501`.
//!
//! [`probe`] and [`act`] block. Call them from `spawn_blocking`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerVerb {
    Sleep,
    Reboot,
    Shutdown,
    /// Restart the Punktfunk host process, not the machine.
    Restart,
}

/// Exit status that asks the supervisor for an immediate relaunch: the Windows service, or the
/// Mac login agent, which restarts on any failed exit. No other exit of the host uses it.
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "the Windows service and the Mac host read it")
)]
pub const RESTART_EXIT_CODE: u32 = 75;

/// The `punktfunk-host*.service` user unit a `/proc/self/cgroup` places this process in.
/// `None` outside one: a terminal, a system unit, or another app's scope.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn host_unit(cgroup: &str) -> Option<String> {
    cgroup.lines().find_map(|line| {
        let path = line.rsplit(':').next()?;
        let unit = path.rsplit('/').next()?;
        (path.contains("/user@")
            && unit.starts_with("punktfunk-host")
            && unit.ends_with(".service"))
        .then(|| unit.to_string())
    })
}

/// Whether a `/proc/self/cgroup` places this process in `punktfunk-door.service`, the unit
/// that starts a door again after any exit (`Restart=always`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn in_door_unit(cgroup: &str) -> bool {
    cgroup
        .lines()
        .any(|line| line.rsplit('/').next() == Some("punktfunk-door.service"))
}

/// The door's unit restarts it (`Restart=always`), and a seat's runner starts its host over
/// whenever it exits: both restart by stopping.
#[cfg(target_os = "linux")]
fn restarts_by_stopping() -> bool {
    let role = pf_paths::seat::role();
    role.is_door() || role.is_seat_host()
}

/// Yes only where something starts this host again. A door stops by exiting, so a door
/// outside its unit would stay down.
#[cfg(target_os = "linux")]
fn restart_probe() -> Availability {
    let role = pf_paths::seat::role();
    if role.is_seat_host() {
        return Availability::yes();
    }
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    if role.is_door() {
        return if in_door_unit(&cgroup) {
            Availability::yes()
        } else {
            Availability::refused("host_restart_no_service")
        };
    }
    match host_unit(&cgroup) {
        Some(_) => Availability::yes(),
        None => Availability::refused("host_restart_no_user_service"),
    }
}

#[cfg(target_os = "linux")]
fn restart_act() -> Result<(), String> {
    if restarts_by_stopping() {
        // Its own stop signal. A seat host gives the box back, then exits; a door exits at once.
        return crate::native::stop_self();
    }
    let unit = std::fs::read_to_string("/proc/self/cgroup")
        .ok()
        .as_deref()
        .and_then(host_unit)
        .ok_or("the host is not running as its user service")?;
    // `--no-block`: this process is the one systemd stops.
    let status =
        pf_host_config::session::export_to(std::process::Command::new("systemctl").args([
            "--user",
            "--no-block",
            "restart",
            &unit,
        ]))
        .status()
        .map_err(|e| format!("systemctl: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("systemctl restart {unit}: {status}"))
    }
}

/// Discovery publishes the reason as `unavailable_reason` when `available` is false, so the
/// client does not offer an action that would fail. `code` names the reason's host message
/// `apierr_<code>`; a reason without a code is the system's own words, in `reason`.
pub struct Availability {
    pub available: bool,
    pub reason: Option<String>,
    pub code: Option<&'static str>,
}

impl Availability {
    pub(crate) fn yes() -> Availability {
        Availability {
            available: true,
            reason: None,
            code: None,
        }
    }

    /// Unavailable for the system's own words.
    fn no(reason: impl Into<String>) -> Availability {
        Availability {
            available: false,
            reason: Some(reason.into()),
            code: None,
        }
    }

    /// Unavailable for the reason the host message `apierr_<code>` words.
    pub(crate) fn refused(code: &'static str) -> Availability {
        Availability {
            available: false,
            reason: None,
            code: Some(code),
        }
    }
}

/// What `verb` can do on this host. A seat host sleeps, reboots and shuts down nothing: that
/// would take every other seat down, so the box's own host is the one executor. It may restart
/// its own process.
pub fn probe(verb: PowerVerb) -> Availability {
    if pf_paths::seat::role().is_seat_host() && verb != PowerVerb::Restart {
        return Availability::refused("host_power_seat");
    }
    os_probe(verb)
}

/// The invoke route answers `501` when this is false.
pub fn supported() -> bool {
    cfg!(any(
        target_os = "linux",
        target_os = "windows",
        target_os = "macos"
    ))
}

/// The machine's own verb; `None` for the restart of this process.
fn machine(verb: PowerVerb) -> Option<pf_power::Verb> {
    match verb {
        PowerVerb::Sleep => Some(pf_power::Verb::Sleep),
        PowerVerb::Reboot => Some(pf_power::Verb::Reboot),
        PowerVerb::Shutdown => Some(pf_power::Verb::Shutdown),
        PowerVerb::Restart => None,
    }
}

fn os_probe(verb: PowerVerb) -> Availability {
    match machine(verb).map(pf_power::probe) {
        None => restart_probe(),
        Some(Ok(())) => Availability::yes(),
        Some(Err(cause)) => refusal(cause),
    }
}

/// What a host's operator reads for `cause`. Windows has one thing it may not support: sleep.
fn refusal(cause: pf_power::Cause) -> Availability {
    use pf_power::Cause;
    match cause {
        Cause::Challenge => Availability::refused("host_power_needs_authorization"),
        Cause::NotSupported if cfg!(target_os = "windows") => {
            Availability::refused("host_power_sleep_not_supported")
        }
        Cause::NotSupported if supported() => {
            Availability::refused("host_power_not_supported_here")
        }
        Cause::NotSupported => Availability::refused("host_power_unsupported"),
        Cause::NoLogind(_) | Cause::Other(_) => Availability::no(cause.to_string()),
    }
}

/// The caller must already have released this host's own sleep inhibitor: logind refuses while
/// any stands.
pub fn act(verb: PowerVerb) -> Result<(), String> {
    match machine(verb) {
        Some(verb) => pf_power::act(
            verb,
            "Requested from a Punktfunk client (host power action)",
        )
        .map_err(|cause| cause.to_string()),
        None => restart_act(),
    }
}

#[cfg(target_os = "windows")]
fn restart_probe() -> Availability {
    if std::env::var_os("PUNKTFUNK_SERVICE_CHILD").is_some() {
        Availability::yes()
    } else {
        Availability::refused("host_restart_no_service")
    }
}

/// The service supervisor relaunches on this code without a crash backoff.
#[cfg(target_os = "windows")]
fn restart_act() -> Result<(), String> {
    std::process::exit(RESTART_EXIT_CODE as i32)
}

/// How a Mac host comes back from `host.restart`.
#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq)]
enum MacRestart {
    /// The login agent starts it again after a [`RESTART_EXIT_CODE`] exit.
    Agent,
    /// A relauncher opens this app again once the process is gone.
    Reopen(std::path::PathBuf),
    /// Nothing would start it again.
    Refused,
}

#[cfg(target_os = "macos")]
fn mac_restart(agent: bool, bundle: Option<&std::path::Path>) -> MacRestart {
    match (agent, bundle) {
        (true, _) => MacRestart::Agent,
        (false, Some(app)) => MacRestart::Reopen(app.to_path_buf()),
        (false, None) => MacRestart::Refused,
    }
}

#[cfg(target_os = "macos")]
fn mac_restart_here() -> MacRestart {
    let exe = std::env::current_exe().unwrap_or_default();
    let bundle = crate::hostsys::app_loop::bundle_of(&exe).and_then(|b| b.canonicalize().ok());
    mac_restart(crate::hostsys::app_loop::login_agent(), bundle.as_deref())
}

/// `sh` waits for `pid` to exit, then runs `opener -n` on `app` with `env` forwarded, so the
/// app comes back on the same config folder and ports. Its own process group outlives ours.
#[cfg(target_os = "macos")]
fn reopener(
    pid: u32,
    app: &std::path::Path,
    env: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    opener: &str,
) -> std::process::Command {
    use std::os::unix::process::CommandExt;
    let mut sh = std::process::Command::new("/bin/sh");
    sh.arg("-c")
        .arg("pid=$1; shift; while kill -0 \"$pid\" 2>/dev/null; do sleep 0.2; done; exec \"$@\"")
        .args(["sh", &pid.to_string(), opener, "-n"]);
    for (key, value) in env {
        let mut pair = key;
        pair.push("=");
        pair.push(value);
        sh.arg("--env").arg(pair);
    }
    sh.arg(app)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0);
    sh
}

/// Restart when something will start the host again.
#[cfg(target_os = "macos")]
fn restart_probe() -> Availability {
    match mac_restart_here() {
        MacRestart::Refused => Availability::refused("host_restart_no_user_service"),
        MacRestart::Agent | MacRestart::Reopen(_) => Availability::yes(),
    }
}

/// Stops as the stop signal does, then comes back.
#[cfg(target_os = "macos")]
fn restart_act() -> Result<(), String> {
    match mac_restart_here() {
        MacRestart::Agent => crate::native::stop_exiting(RESTART_EXIT_CODE as i32),
        MacRestart::Reopen(app) => {
            // What the operator set, not what `host.env` gave: the file is read again.
            let env = std::env::vars_os().filter(|(k, _)| {
                k.to_string_lossy().starts_with("PUNKTFUNK_")
                    && !crate::hostsys::app_loop::from_host_env(k)
            });
            reopener(std::process::id(), &app, env, "/usr/bin/open")
                .spawn()
                .map_err(|e| format!("start the relauncher: {e}"))?;
            crate::native::stop_self()
        }
        MacRestart::Refused => Err("nothing would start the host again".into()),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn restart_probe() -> Availability {
    Availability::refused("host_power_unsupported")
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn restart_act() -> Result<(), String> {
    Err("not supported on this host platform".into())
}

/// Host-wide power-close flag. One-shot per action; [`set_closing`] resets it
/// after sleep so the woken host types later closes as ordinary.
static POWER_CLOSING: std::sync::OnceLock<tokio::sync::watch::Sender<bool>> =
    std::sync::OnceLock::new();

fn power_closing() -> &'static tokio::sync::watch::Sender<bool> {
    POWER_CLOSING.get_or_init(|| tokio::sync::watch::channel(false).0)
}

/// One receiver per session lifecycle task; a true flag closes with
/// `RejectReason::HostPower`.
pub fn closing_rx() -> tokio::sync::watch::Receiver<bool> {
    power_closing().subscribe()
}

pub fn set_closing(closing: bool) {
    let _ = power_closing().send(closing);
}

#[cfg(test)]
mod tests {
    use super::{host_unit, in_door_unit};

    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_host_restarts_through_the_agent_or_the_app() {
        use super::{mac_restart, MacRestart};
        let app = std::path::Path::new("/Applications/Punktfunk Host.app");
        assert_eq!(mac_restart(true, Some(app)), MacRestart::Agent);
        assert_eq!(mac_restart(true, None), MacRestart::Agent);
        assert_eq!(
            mac_restart(false, Some(app)),
            MacRestart::Reopen(app.into())
        );
        assert_eq!(mac_restart(false, None), MacRestart::Refused);
    }

    /// The app opens only once the old host is gone, with the host's environment.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_relauncher_opens_the_app_after_the_host_exits() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (opener, marker) = (dir.path().join("open"), dir.path().join("opened"));
        let script = format!("#!/bin/sh\necho \"$@\" > '{}'\n", marker.display());
        std::fs::write(&opener, script).unwrap();
        std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut host = std::process::Command::new("sleep")
            .arg("1")
            .spawn()
            .unwrap();
        let env = [("PUNKTFUNK_CONFIG_DIR".into(), "/tmp/pf a".into())].into_iter();
        let app = std::path::Path::new("/Apps/X.app");
        let mut relauncher = super::reopener(host.id(), app, env, opener.to_str().unwrap())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(!marker.exists(), "opened while the host still ran");
        host.wait().unwrap();
        assert!(relauncher.wait().unwrap().success());
        assert_eq!(
            std::fs::read_to_string(&marker).unwrap(),
            "-n --env PUNKTFUNK_CONFIG_DIR=/tmp/pf a /Apps/X.app\n"
        );
    }

    #[test]
    fn restart_needs_the_host_user_unit() {
        let unit =
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/punktfunk-host.service\n";
        assert_eq!(host_unit(unit).as_deref(), Some("punktfunk-host.service"));
        // A terminal, a system unit, or a session unit that merely starts the host.
        for other in [
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-foot.scope",
            "0::/system.slice/punktfunk-host.service",
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/punktfunk-kde-session.service",
            "",
        ] {
            assert_eq!(host_unit(other), None, "{other}");
        }
    }

    #[test]
    fn a_door_restarts_only_from_its_unit() {
        assert!(in_door_unit("0::/system.slice/punktfunk-door.service\n"));
        // A terminal, a unit of another name, and the door's console.
        for other in [
            "0::/user.slice/user-1000.slice/session-3.scope",
            "0::/system.slice/my-door.service",
            "0::/system.slice/punktfunk-web-door.service",
            "",
        ] {
            assert!(!in_door_unit(other), "{other}");
        }
    }
}
