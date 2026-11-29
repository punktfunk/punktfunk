//! The plugin runner off Windows: a `punktfunk-scripting` wrapper found by rung, driven as a
//! systemd USER unit on Linux. On macOS it is the app bundle's, which the serving host runs as
//! its child ([`crate::hostsys::companions`]). Other Unix hosts resolve the runner but cannot
//! run it.
//!
//! On a person's own account the unit is their seat's instance of `punktfunk-scripting-seat@`,
//! which reads the seat's config dir. The seat's host starts and stops it in their user manager
//! and never enables it; its roots drop-in is a runtime one. Their own `punktfunk-scripting` is
//! never named.

use super::*;

/// The runner this host drives, fixed for the process ([`unit_for`]).
#[cfg(target_os = "linux")]
fn unit() -> &'static str {
    static UNIT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    UNIT.get_or_init(|| {
        let seat = super::person_runner()
            .then(|| pf_paths::seat::seat_id().ok().flatten().unwrap_or_default());
        unit_for(seat.as_deref())
    })
}

/// The operator's own `punktfunk-scripting`, or the instance for seat `seat` on a person's own
/// account. A seat without an id names the bare template, which systemd refuses to run.
#[cfg(any(test, target_os = "linux"))]
fn unit_for(seat: Option<&str>) -> String {
    match seat {
        Some(id) => format!("punktfunk-scripting-seat@{id}"),
        None => "punktfunk-scripting".into(),
    }
}

/// On a person's own account, the file in the seat's config dir that keeps their seat's runner
/// on. Their manager runs it only while the seat's host has started it.
#[cfg(target_os = "linux")]
fn person_switch() -> Option<std::path::PathBuf> {
    super::person_runner().then(|| pf_paths::config_dir().join("plugin-runner-on"))
}

/// The two folders a person's seat runner binds, made before each start: its unit can't make
/// them itself.
#[cfg(target_os = "linux")]
fn person_dirs() -> Result<()> {
    for dir in [super::RUNNER_DATA_DIR, "plugin-state"] {
        let dir = pf_paths::config_dir().join(dir);
        pf_paths::create_private_dir(&dir).with_context(|| format!("create {}", dir.display()))?;
    }
    Ok(())
}

/// Wrapper name every non-Windows package installs (`/usr/bin`, `~/.local/bin`, `$out/bin`).
const RUNNER_BIN: &str = "punktfunk-scripting";

/// The bun the deb and pacman packages share between the console and the runner (`punktfunk-bun`).
const PACKAGED_BUN: &str = "/usr/lib/punktfunk-bun/bun";

/// No elevation bar off Windows: the runner is the operator's own user unit.
pub(super) fn require_elevation(_what: &str) -> Result<()> {
    Ok(())
}

pub(super) fn usage_note() {}

pub(super) fn runner_command() -> Result<(std::path::PathBuf, Vec<String>)> {
    let exe = std::env::current_exe().ok();
    let path_var = std::env::var("PATH").ok();
    let home = std::env::var("HOME").ok();
    #[cfg(target_os = "macos")]
    let bundle = crate::hostsys::companions::runner_payload();
    #[cfg(not(target_os = "macos"))]
    let bundle = None;
    resolve_runner_in(
        std::env::var("PUNKTFUNK_SCRIPTING").ok().as_deref(),
        exe.as_deref().and_then(std::path::Path::parent),
        bundle,
        path_var.as_deref(),
        home.as_deref().map(std::path::Path::new),
        &|p| p.is_file(),
    )
    .ok_or_else(|| {
        let missing = if cfg!(target_os = "macos") {
            RUNNER_MISSING_MACOS
        } else {
            RUNNER_MISSING
        };
        anyhow::anyhow!("{missing}")
    })
}

/// Shared with [`runtime_status`] so CLI and console say the same thing.
pub(super) const RUNNER_MISSING: &str =
    "the plugin runner isn't installed — install it first (Debian/Ubuntu: `sudo apt install \
     punktfunk-scripting`; SteamOS: re-run scripts/steamdeck/install.sh; NixOS: enable \
     `services.punktfunk.scripting`). If it is installed somewhere else, point PUNKTFUNK_SCRIPTING \
     at the punktfunk-scripting executable.";

/// [`RUNNER_MISSING`] on macOS, where the app carries the runner.
const RUNNER_MISSING_MACOS: &str =
    "the plugin runner isn't installed — it comes inside Punktfunk Host, so reinstall the app";

/// Rungs: `PUNKTFUNK_SCRIPTING` → beside the host → `bundle`, the macOS app's own pair →
/// `PATH` → `/usr` → `~/.local`. Injected so tests do not mutate process env (races `getenv`
/// in parallel).
///
/// `PATH` is the only rung a Nix install can land on: `punktfunk-scripting` is its
/// own derivation, neither beside the host nor under `/usr`.
fn resolve_runner_in(
    env: Option<&str>,
    exe_dir: Option<&std::path::Path>,
    bundle: Option<(std::path::PathBuf, std::path::PathBuf)>,
    path_var: Option<&str>,
    home: Option<&std::path::Path>,
    exists: &dyn Fn(&std::path::Path) -> bool,
) -> Option<(std::path::PathBuf, Vec<String>)> {
    use std::path::{Path, PathBuf};

    // Two-file layout (private bun + runner bundle). A rung only when both exist.
    let pair = |bun: PathBuf, runner: PathBuf| -> Option<(PathBuf, Vec<String>)> {
        (exists(&bun) && exists(&runner))
            .then(|| (bun, vec![runner.to_string_lossy().into_owned()]))
    };

    // Operator override: not existence-checked, so a typo fails naming that path
    // instead of silently using some other installed runner.
    if let Some(v) = env.map(str::trim).filter(|v| !v.is_empty()) {
        return Some((PathBuf::from(v), Vec::new()));
    }
    if let Some(p) = exe_dir.map(|d| d.join(RUNNER_BIN)).filter(|p| exists(p)) {
        return Some((p, Vec::new()));
    }
    if let Some(cmd) = bundle.and_then(|(bun, runner)| pair(bun, runner)) {
        return Some(cmd);
    }
    if let Some(p) = path_var
        .into_iter()
        .flat_map(|v| v.split(':'))
        .filter(|d| !d.is_empty())
        .map(|d| Path::new(d).join(RUNNER_BIN))
        .find(|p| exists(p))
    {
        return Some((p, Vec::new()));
    }
    // Packaged `/usr` after `PATH`: a systemd unit PATH may omit `/usr/bin`.
    let wrapper = Path::new("/usr/bin").join(RUNNER_BIN);
    if exists(&wrapper) {
        return Some((wrapper, Vec::new()));
    }
    if let Some(cmd) = pair(
        PathBuf::from(PACKAGED_BUN),
        Path::new("/usr/share")
            .join(RUNNER_BIN)
            .join("runner-cli.js"),
    ) {
        return Some(cmd);
    }
    // Immutable `/usr` (SteamOS): the same payload, user-scoped under `~/.local`.
    let home = home?;
    let wrapper = home.join(".local/bin").join(RUNNER_BIN);
    if exists(&wrapper) {
        return Some((wrapper, Vec::new()));
    }
    pair(
        home.join(".local/lib").join(RUNNER_BIN).join("bun"),
        home.join(".local/share")
            .join(RUNNER_BIN)
            .join("runner-cli.js"),
    )
}

/// Nothing to grant off Windows: the runner is a systemd USER unit, so it already runs as the
/// operator and reads exactly what they can. The bind, not an ACL, is the boundary there.
pub(super) fn grant(
    _plugin: Option<&str>,
    _dir: &std::path::Path,
    _write: bool,
    _files: bool,
) -> Result<()> {
    Ok(())
}

pub(super) fn revoke(_plugin: &str, _dir: &std::path::Path, _files: bool) -> Result<()> {
    Ok(())
}

pub(super) fn converge_runner_acls(_status: &RuntimeStatus) {}

/// Lifts a mask left by [`disable`] first; a no-op when there is none. A person's seat runner
/// is started, never enabled: its switch is [`person_switch`].
#[cfg(target_os = "linux")]
pub(super) fn enable() -> Result<()> {
    let unit = unit();
    if let Some(switch) = person_switch() {
        person_dirs()?;
        pf_paths::replace_file(&switch, b"")
            .with_context(|| format!("replace {}", switch.display()))?;
        run_systemctl(&["start", unit])?;
    } else {
        run_systemctl(&["unmask", unit])?;
        run_systemctl(&["enable", "--now", unit])?;
    }
    println!("Plugin runner enabled and started ({unit}).");
    Ok(())
}

/// The packages enable the unit in GLOBAL scope (`/etc/systemd/user`), which a user-scope
/// disable cannot undo: `is-enabled` keeps answering `enabled`. Mask is the per-user opt-out
/// there. The SteamOS install writes the unit into `~/.config/systemd/user`, where mask is
/// refused, so mask only when disable left it enabled. A person's seat runner loses its switch
/// and stops.
#[cfg(target_os = "linux")]
pub(super) fn disable() -> Result<()> {
    let unit = unit();
    if let Some(switch) = person_switch() {
        match std::fs::remove_file(&switch) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e).with_context(|| format!("remove {}", switch.display()));
            }
            _ => run_systemctl(&["stop", unit])?,
        }
    } else {
        run_systemctl(&["disable", "--now", unit])?;
        if systemctl_output(&["is-enabled", unit]).as_deref() == Some("enabled") {
            run_systemctl(&["mask", unit])?;
        }
    }
    println!("Plugin runner stopped and disabled ({unit}).");
    Ok(())
}

/// Shown while a runner that dies at start is restarted, and once it has stopped for good on a
/// box with no sandbox. "Switched off" would send the operator to a switch that is on.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const RUNNER_FAILING: &str =
    "The plugin runner isn't running. Troubleshooting → Plugins shows why.";

/// A person's seat runner is installed when its template is, and on when its switch is.
#[cfg(target_os = "linux")]
pub(super) fn runtime_status() -> RuntimeStatus {
    let unit = unit();
    let active = systemctl_output(&["is-active", unit]).unwrap_or_default();
    let (installed, enabled) = match person_switch() {
        Some(switch) => {
            let load = systemctl_output(&["show", unit, "-p", "LoadState", "--value"]);
            (load.as_deref() == Some("loaded"), switch.exists())
        }
        None => {
            // `is-enabled` is `not-found` when the unit file is missing; the runner payload
            // is the other half of "can we install plugins".
            let enabled_raw = systemctl_output(&["is-enabled", unit]);
            let unit_known = enabled_raw.as_deref().is_some_and(|s| s != "not-found");
            (
                unit_known || runner_command().is_ok(),
                enabled_raw.as_deref() == Some("enabled"),
            )
        }
    };
    let failing = active == "failed"
        || systemctl_output(&["show", unit, "-p", "SubState", "--value"]).as_deref()
            == Some("auto-restart");
    RuntimeStatus {
        installed,
        enabled,
        running: active == "active",
        unit,
        principal: None,
        detail: if !installed {
            RUNNER_MISSING.into()
        } else if failing {
            RUNNER_FAILING.into()
        } else {
            String::new()
        },
    }
}

/// The bundle's runner as the serving host supervises it: installed when the app carries it,
/// enabled until switched off, running while the host's child is.
#[cfg(target_os = "macos")]
pub(super) fn runtime_status() -> RuntimeStatus {
    use crate::hostsys::companions;
    let installed = companions::runner_installed();
    let enabled = companions::runner_enabled();
    let running = companions::runner_running();
    RuntimeStatus {
        installed,
        enabled,
        running,
        unit: "punktfunk-scripting",
        principal: None,
        detail: if !installed {
            RUNNER_MISSING_MACOS.into()
        } else if enabled && !running {
            RUNNER_FAILING.into()
        } else {
            String::new()
        },
    }
}

#[cfg(target_os = "macos")]
pub(super) fn enable() -> Result<()> {
    crate::hostsys::companions::set_runner_enabled(true)?;
    println!("Plugin runner enabled. Punktfunk Host runs it.");
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn disable() -> Result<()> {
    crate::hostsys::companions::set_runner_enabled(false)?;
    println!("Plugin runner disabled. Punktfunk Host stops it.");
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn restart_runtime() -> Result<()> {
    crate::hostsys::companions::restart_runner()
}

/// The runner reads `PUNKTFUNK_PLUGIN_SANDBOX` from the environment its host gave it.
#[cfg(target_os = "macos")]
pub(super) fn runner_sandbox_off() -> bool {
    crate::hostsys::companions::sandbox_off()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn runtime_status() -> RuntimeStatus {
    RuntimeStatus {
        installed: false,
        enabled: false,
        running: false,
        unit: "punktfunk-scripting",
        principal: None,
        detail: "the plugin runner is only available on Linux and Windows hosts".into(),
    }
}

/// `systemctl --user <args>` in the stored session. It reaches the manager on its private socket
/// in `XDG_RUNTIME_DIR`. A person's seat host sits on a D-Bus of its own, where their manager
/// isn't, so its fallback is their own user bus.
#[cfg(target_os = "linux")]
fn systemctl(args: &[&str]) -> Command {
    let mut cmd = Command::new("systemctl");
    cmd.arg("--user").args(args);
    if super::person_runner() {
        cmd.env_remove("DBUS_SESSION_BUS_ADDRESS");
    }
    pf_host_config::session::export_to(&mut cmd);
    cmd
}

#[cfg(target_os = "linux")]
fn run_systemctl(args: &[&str]) -> Result<()> {
    let status = systemctl(args)
        .status()
        .context("run systemctl (is systemd available in this session?)")?;
    if !status.success() {
        bail!(
            "systemctl --user {} failed — is the punktfunk-scripting package installed?",
            args.join(" ")
        );
    }
    Ok(())
}

/// Trimmed `systemctl --user` stdout, or `None` if it could not run. Queries exit
/// non-zero for a normal "inactive"/"disabled", so the text is the answer.
#[cfg(target_os = "linux")]
fn systemctl_output(args: &[&str]) -> Option<String> {
    let out = systemctl(args).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Is `PUNKTFUNK_PLUGIN_SANDBOX` off in the runner unit's own environment? The host's
/// environment says nothing about it: the runner reads only what its unit sets.
#[cfg(target_os = "linux")]
pub(super) fn runner_sandbox_off() -> bool {
    systemctl_output(&["show", unit(), "-p", "Environment", "--value"]).is_some_and(|env| {
        env.split_whitespace().any(|kv| {
            kv.strip_prefix("PUNKTFUNK_PLUGIN_SANDBOX=")
                .is_some_and(|v| matches!(v.trim_matches('"'), "0" | "off" | "false"))
        })
    })
}

#[cfg(target_os = "linux")]
pub(super) fn restart_runtime() -> Result<()> {
    if person_switch().is_some() {
        person_dirs()?;
    }
    run_systemctl(&["restart", unit()])
}

/// The runner unit's drop-in naming every root a sandbox binds; its tmpfs home hides the rest.
#[cfg(target_os = "linux")]
const ROOTS_DROPIN: &str = "50-plugin-roots.conf";

/// Install the roots drop-in, then reload and restart the runner when it changed. A person's
/// seat runner takes it in their runtime dir, which their manager reads and their login clears,
/// and also has the seats' state hidden.
#[cfg(target_os = "linux")]
pub(super) fn converge_runner_roots(
    roots: &[access::RunnerRoot],
    home: &std::path::Path,
    _manifests: &std::collections::BTreeMap<String, manifest::PluginManifest>,
) -> Result<bool> {
    let unit = unit();
    let hidden = unit_hidden(home);
    let units = if person_switch().is_some() {
        let runtime = pf_host_config::session::runtime_dir()
            .context("find the runtime dir of the person's user manager")?;
        std::path::PathBuf::from(runtime).join("systemd/user")
    } else {
        // `home` is `$HOME`, the fallback `xdg_home` reads.
        pf_paths::xdg_home("XDG_CONFIG_HOME", ".config").join("systemd/user")
    };
    let path = units.join(format!("{unit}.service.d")).join(ROOTS_DROPIN);
    let body = render_roots(roots, &hidden);
    if std::fs::read_to_string(&path).is_ok_and(|old| old == body) {
        return Ok(false);
    }
    pf_paths::replace_file(&path, body.as_bytes())
        .with_context(|| format!("replace {}", path.display()))?;
    run_systemctl(&["daemon-reload"])?;
    run_systemctl(&["--no-block", "try-restart", unit])?;
    Ok(true)
}

/// Restarts the runner when a root its drop-in self-binds exists now but is missing from the
/// runner's own view: systemd skips a `-` bind whose folder is missing at the unit's start.
/// Returns the root it restarted for. A runner that isn't up, or a view this host can't read,
/// restarts nothing. Each late root asks once: one still missing after its restart is a bind
/// systemd refuses, and asking again would restart the runner every minute.
#[cfg(target_os = "linux")]
pub(super) fn restart_for_late_roots(
    roots: &[access::RunnerRoot],
    home: &std::path::Path,
) -> Result<Option<std::path::PathBuf>> {
    let pid = systemctl_output(&["show", unit(), "-p", "MainPID", "--value"])
        .and_then(|pid| pid.parse::<u32>().ok())
        .filter(|pid| *pid != 0);
    let Some(pid) = pid else {
        return Ok(None);
    };
    let view = std::path::PathBuf::from(format!("/proc/{pid}/root"));
    let in_view = |p: &std::path::Path| view.join(p.strip_prefix("/").unwrap_or(p)).exists();
    // The unit always binds its data dir: without it here, this host can't read the view.
    if !in_view(&pf_paths::config_dir().join(super::RUNNER_DATA_DIR)) {
        return Ok(None);
    }
    static ASKED: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());
    let late = late_roots(roots, &unit_hidden(home), |p| p.exists(), in_view);
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    asked.retain(|p| late.iter().any(|r| &r.path == p));
    let Some(fresh) = late.iter().find(|r| !asked.contains(&r.path)) else {
        return Ok(None);
    };
    run_systemctl(&["--no-block", "try-restart", unit()])?;
    asked.push(fresh.path.clone());
    Ok(Some(fresh.path.clone()))
}

/// Each root in `roots` the drop-in self-binds that is `on_disk` but not `in_view`.
#[cfg(any(test, target_os = "linux"))]
fn late_roots<'a>(
    roots: &'a [access::RunnerRoot],
    hidden: &[std::path::PathBuf],
    on_disk: impl Fn(&std::path::Path) -> bool,
    in_view: impl Fn(&std::path::Path) -> bool,
) -> Vec<&'a access::RunnerRoot> {
    roots
        .iter()
        .filter(|r| self_bound(r, hidden) && on_disk(&r.path) && !in_view(&r.path))
        .collect()
}

/// What the runner's unit hides beyond its binds: [`hidden_roots`], and the seats' state for a
/// person's seat runner.
#[cfg(target_os = "linux")]
fn unit_hidden(home: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut hidden = hidden_roots(home);
    if person_switch().is_some() {
        hidden.push(pf_seats::linux::STATE_DIR.into());
    }
    hidden
}

/// What `ProtectHome` hides: `/home` and `/root` (not just this `home`), each also as it
/// resolves. Roots are canonical, and on Fedora Atomic `/home` is a link to `/var/home`.
#[cfg(any(test, target_os = "linux"))]
fn hidden_roots(home: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for p in [
        home,
        std::path::Path::new("/home"),
        std::path::Path::new("/root"),
    ] {
        out.push(p.to_path_buf());
        if let Ok(real) = p.canonicalize() {
            out.push(real);
        }
    }
    out
}

/// One self-bind per root the unit would otherwise hide or keep read-only; a read anywhere
/// outside `hidden` is visible already. A `src:dst` pair fails the unit's `+` ExecStartPre.
/// systemd drops a bind whose path holds a quote, and a control character would end the line:
/// left out.
#[cfg(any(test, target_os = "linux"))]
fn render_roots(roots: &[access::RunnerRoot], hidden: &[std::path::PathBuf]) -> String {
    let mut out = String::from(
        "# Written by punktfunk-host from plugin manifests and folder grants. Edits are replaced.\n[Service]\n",
    );
    for r in roots {
        let Some(path) = r.path.to_str() else {
            continue;
        };
        if !quotable(path) {
            tracing::warn!(
                path,
                cause = "a quote or control character in the name",
                "plugin root left out of the runner unit"
            );
            continue;
        }
        let key = match (hides(hidden, &r.path), r.write) {
            (true, true) => "BindPaths",
            (true, false) => "BindReadOnlyPaths",
            (false, true) => "ReadWritePaths",
            (false, false) => continue,
        };
        let quoted = path.replace('\\', "\\\\").replace('%', "%%");
        out.push_str(&format!("{key}=\"-{quoted}\"\n"));
    }
    out
}

/// Whether [`render_roots`] can write `path` into the drop-in: no quote, no control character.
#[cfg(any(test, target_os = "linux"))]
fn quotable(path: &str) -> bool {
    !path
        .chars()
        .any(|c| c.is_control() || c == '"' || c == '\'')
}

/// Whether the unit hides `path` unless the drop-in binds it.
#[cfg(any(test, target_os = "linux"))]
fn hides(hidden: &[std::path::PathBuf], path: &std::path::Path) -> bool {
    hidden.iter().any(|h| path.starts_with(h))
}

/// Whether [`render_roots`] gives `r` a `-` self-bind, which systemd skips while `r` is missing.
#[cfg(any(test, target_os = "linux"))]
fn self_bound(r: &access::RunnerRoot, hidden: &[std::path::PathBuf]) -> bool {
    r.path.to_str().is_some_and(quotable) && hides(hidden, &r.path)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn converge_runner_roots(
    _roots: &[access::RunnerRoot],
    _home: &std::path::Path,
    _manifests: &std::collections::BTreeMap<String, manifest::PluginManifest>,
) -> Result<bool> {
    Ok(false)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn enable() -> Result<()> {
    bail!("the plugin runner is only available on Linux and Windows hosts")
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn disable() -> Result<()> {
    bail!("the plugin runner is only available on Linux and Windows hosts")
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn restart_runtime() -> Result<()> {
    bail!("the plugin runner is only available on Linux and Windows hosts")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn present(ps: Vec<PathBuf>) -> impl Fn(&Path) -> bool {
        move |p: &Path| ps.iter().any(|q| q == p)
    }

    /// Layouts the resolver must serve. Nix lands on `PATH` and nowhere else.
    #[test]
    fn runner_resolution_table() {
        let beside = Path::new("/opt/punktfunk/bin");
        let nix = Path::new("/run/current-system/sw/bin");
        let home = Path::new("/home/deck");

        let exists = present(vec![nix.join(RUNNER_BIN)]);
        assert_eq!(
            resolve_runner_in(
                None,
                Some(beside),
                None,
                Some(nix.to_str().unwrap()),
                None,
                &exists
            ),
            Some((nix.join(RUNNER_BIN), Vec::new()))
        );

        let exists = present(vec![beside.join(RUNNER_BIN)]);
        assert_eq!(
            resolve_runner_in(
                Some("/nix/store/abc/bin/punktfunk-scripting"),
                Some(beside),
                None,
                Some("/usr/bin"),
                Some(home),
                &exists
            ),
            Some(("/nix/store/abc/bin/punktfunk-scripting".into(), Vec::new()))
        );
        // Override is not existence-checked: a typo fails naming that path.
        assert_eq!(
            resolve_runner_in(Some("/nope/pf"), Some(beside), None, None, None, &exists),
            Some(("/nope/pf".into(), Vec::new()))
        );
        // Empty/whitespace is unset, not a path.
        assert_eq!(
            resolve_runner_in(Some("  "), Some(beside), None, None, None, &exists),
            Some((beside.join(RUNNER_BIN), Vec::new()))
        );
        let exists = present(vec![beside.join(RUNNER_BIN), nix.join(RUNNER_BIN)]);
        assert_eq!(
            resolve_runner_in(
                None,
                Some(beside),
                None,
                Some(nix.to_str().unwrap()),
                None,
                &exists
            ),
            Some((beside.join(RUNNER_BIN), Vec::new()))
        );
        // PATH is walked entry by entry; empty entries skipped.
        let exists = present(vec![nix.join(RUNNER_BIN)]);
        assert_eq!(
            resolve_runner_in(
                None,
                Some(Path::new("/nowhere")),
                None,
                Some(":/nope:/run/current-system/sw/bin"),
                None,
                &exists
            ),
            Some((nix.join(RUNNER_BIN), Vec::new()))
        );

        // Packaged wrapper even when the unit PATH omits `/usr/bin`.
        let exists = present(vec![PathBuf::from("/usr/bin").join(RUNNER_BIN)]);
        assert_eq!(
            resolve_runner_in(
                None,
                Some(Path::new("/nowhere")),
                None,
                Some("/nope"),
                None,
                &exists
            ),
            Some((PathBuf::from("/usr/bin").join(RUNNER_BIN), Vec::new()))
        );
        // Private two-file layout when the wrapper is absent.
        let bun = PathBuf::from(PACKAGED_BUN);
        let cli = PathBuf::from("/usr/share")
            .join(RUNNER_BIN)
            .join("runner-cli.js");
        let exists = present(vec![bun.clone(), cli.clone()]);
        assert_eq!(
            resolve_runner_in(None, None, None, None, None, &exists),
            Some((bun, vec![cli.to_string_lossy().into_owned()]))
        );
        // Half of that layout is not a rung — do not spawn bun with no script.
        let exists = present(vec![PathBuf::from(PACKAGED_BUN)]);
        assert_eq!(
            resolve_runner_in(None, None, None, None, None, &exists),
            None
        );

        // SteamOS payload is user-scoped; reached only via HOME.
        let exists = present(vec![home.join(".local/bin").join(RUNNER_BIN)]);
        assert_eq!(
            resolve_runner_in(None, None, None, None, Some(home), &exists),
            Some((home.join(".local/bin").join(RUNNER_BIN), Vec::new()))
        );
        assert_eq!(
            resolve_runner_in(None, None, None, None, None, &exists),
            None
        );
        let bun = home.join(".local/lib").join(RUNNER_BIN).join("bun");
        let cli = home
            .join(".local/share")
            .join(RUNNER_BIN)
            .join("runner-cli.js");
        let exists = present(vec![bun.clone(), cli.clone()]);
        assert_eq!(
            resolve_runner_in(None, None, None, None, Some(home), &exists),
            Some((bun, vec![cli.to_string_lossy().into_owned()]))
        );

        let exists = present(vec![]);
        assert_eq!(
            resolve_runner_in(None, Some(beside), None, Some("/nope"), Some(home), &exists),
            None
        );

        // The macOS app's pair comes before PATH, and only whole.
        let app = Path::new("/Applications/Punktfunk Host.app/Contents");
        let pair = || Some((app.join("Helpers/bun"), app.join("Resources/runner-cli.js")));
        let (bun, cli) = pair().unwrap();
        let exists = present(vec![bun.clone(), cli.clone(), nix.join(RUNNER_BIN)]);
        let path = Some(nix.to_str().unwrap());
        assert_eq!(
            resolve_runner_in(None, Some(beside), pair(), path, None, &exists),
            Some((bun.clone(), vec![cli.to_string_lossy().into_owned()]))
        );
        let exists = present(vec![bun, nix.join(RUNNER_BIN)]);
        assert_eq!(
            resolve_runner_in(None, Some(beside), pair(), path, None, &exists),
            Some((nix.join(RUNNER_BIN), Vec::new()))
        );
    }

    /// Miss text must name every install path, including NixOS (not only `apt`).
    #[test]
    fn the_missing_runner_error_names_every_platform_it_can_be_installed_on() {
        for hint in [
            "apt install",
            "steamdeck/install.sh",
            "NixOS",
            "PUNKTFUNK_SCRIPTING",
        ] {
            assert!(RUNNER_MISSING.contains(hint), "missing hint: {hint}");
        }
    }

    /// A person's seat runner is that seat's instance of the packaged template, which reads the
    /// seat's config dir alone, runs only their plugins and is never enabled. Every other host
    /// drives the operator's own unit.
    #[test]
    fn a_person_s_seat_runs_its_own_instance_of_the_template() {
        const TEMPLATE: &str =
            include_str!("../../../../../../scripts/punktfunk-scripting-seat@.service");
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(unit_for(None), "punktfunk-scripting");
        assert_eq!(unit_for(Some(id)), format!("punktfunk-scripting-seat@{id}"));
        assert_eq!(unit_for(Some("")), "punktfunk-scripting-seat@");
        for line in [
            "Environment=PUNKTFUNK_CONFIG_DIR=/var/lib/punktfunk-seats/seats/%i/config",
            "Environment=PUNKTFUNK_PERSON_PLUGINS=1",
            "TemporaryFileSystem=/var/lib/punktfunk-seats:ro",
            "InaccessiblePaths=-%h/.config/punktfunk",
            "ProtectHome=tmpfs",
        ] {
            assert!(TEMPLATE.lines().any(|l| l == line), "{line}");
        }
        assert!(
            !TEMPLATE.contains("[Install]"),
            "a person's runner is never enabled"
        );
        let desk = TEMPLATE
            .lines()
            .filter(|l| !l.starts_with('#'))
            .any(|l| l.contains(".config/punktfunk/") || l.contains("punktfunk-scripting.service"));
        assert!(!desk, "the template names the person's own desk runner");
    }

    fn root(path: &str, write: bool) -> access::RunnerRoot {
        access::RunnerRoot {
            path: path.into(),
            write,
            files: false,
            link: false,
        }
    }

    /// Only a self-bound root that is on disk but missing from the runner's view asks for a
    /// restart: not one still missing, one already in view, one outside the hidden home, or one
    /// the drop-in leaves out.
    #[test]
    fn a_self_bound_root_made_after_the_runner_started_is_late() {
        let roots = [
            root("/h/missing", false),
            root("/h/seen", false),
            root("/mnt/elsewhere", false),
            root("/h/quo\"ted", false),
            root("/h/made-later", false),
        ];
        let hidden = hidden_roots(Path::new("/h"));
        let on_disk = |p: &Path| !p.ends_with("missing");
        let in_view = |p: &Path| p.ends_with("seen");
        let late = late_roots(&roots, &hidden, on_disk, in_view);
        let late: Vec<&Path> = late.iter().map(|r| r.path.as_path()).collect();
        assert_eq!(late, [Path::new("/h/made-later")]);
        assert!(late_roots(&roots[..4], &hidden, on_disk, in_view).is_empty());
    }

    /// systemd reads `"-path"`, `:`, `%%` and `\\` back as the paths written here.
    #[test]
    fn roots_render_as_the_unit_grammar() {
        let body = render_roots(
            &[
                root("/h/Emu", false),
                root("/h/My 100% Games:x\\y", false),
                root("/h/saves", true),
                root("/mnt/games", false),
                root("/mnt/out", true),
                root("/home/other/Games", false),
            ],
            &hidden_roots(Path::new("/h")),
        );
        let lines: Vec<&str> = body.lines().skip(2).collect();
        assert_eq!(
            lines,
            [
                r#"BindReadOnlyPaths="-/h/Emu""#,
                r#"BindReadOnlyPaths="-/h/My 100%% Games:x\\y""#,
                r#"BindPaths="-/h/saves""#,
                r#"ReadWritePaths="-/mnt/out""#,
                // ProtectHome hides every home, not only the operator's.
                r#"BindReadOnlyPaths="-/home/other/Games""#,
            ]
        );
        assert!(body.starts_with("# Written by punktfunk-host"));
        assert_eq!(body.lines().nth(1), Some("[Service]"));
    }

    #[test]
    fn a_root_that_could_break_the_unit_is_left_out() {
        let body = render_roots(
            &[
                root("/h/it's", false),
                root("/h/a\"b", false),
                root("/h/x\nExecStartPre=+/bin/sh", false),
            ],
            &hidden_roots(Path::new("/h")),
        );
        assert_eq!(body.lines().count(), 2, "{body}");
    }

    /// Fedora Atomic: `$HOME` is spelled under `/home`, a link to `/var/home`, and every root
    /// arrives canonical. Such a root is hidden all the same, so it gets its bind.
    #[test]
    fn a_home_behind_a_link_still_gets_its_binds() {
        let tmp = std::env::temp_dir().join(format!("pf-roots-link-{}", std::process::id()));
        let real_home = tmp.join("var/home/u");
        std::fs::create_dir_all(real_home.join(".local/share/Steam")).unwrap();
        std::os::unix::fs::symlink(tmp.join("var/home"), tmp.join("home")).unwrap();
        let steam = real_home.canonicalize().unwrap().join(".local/share/Steam");
        let body = render_roots(
            &[root(steam.to_str().unwrap(), false)],
            &hidden_roots(&tmp.join("home/u")),
        );
        std::fs::remove_dir_all(&tmp).unwrap();
        assert_eq!(
            body.lines().nth(2),
            Some(format!("BindReadOnlyPaths=\"-{}\"", steam.display()).as_str()),
            "{body}"
        );
    }
}
