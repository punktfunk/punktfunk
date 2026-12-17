//! The Linux package leg: the packaged root helper, and the restart into a replaced binary.

use super::{apply_route, detect_install, opt_in_hint, opt_in_would_help, Applier, Caps, Outcome};
use pf_update_check::detect::{self, Product};
use serde::Serialize;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The unit the polkit rule scopes to. Its presence is the "helper is installed" probe.
const HELPER_UNIT: &str = "punktfunk-client-update.service";
const HELPER_UNIT_PATH: &str = "/usr/lib/systemd/system/punktfunk-client-update.service";

/// Outcome of `apply-client`, in the helper's own root-only directory. Separate from the
/// host's record so a dual-product box cannot read the other run.
const HELPER_RESULT: &str = "/var/lib/punktfunk-update/client-update-result.json";

/// Pacman full-sysupgrade hatch (root-owned). Shared with the host: one box, one answer.
const PACMAN_OPTIN_CONF: &str = "/etc/punktfunk/update.conf";

/// The longest a helper run may take, the admin prompt included. Decky bounds its own call
/// to the same 900 s.
const HELPER_WAIT: Duration = Duration::from_secs(15 * 60);

pub(super) fn helper_installed() -> bool {
    Path::new(HELPER_UNIT_PATH).exists()
}

pub(super) fn pacman_opted_in() -> bool {
    std::fs::read_to_string(PACMAN_OPTIN_CONF)
        .map(|c| c.lines().any(|l| l.trim() == "PACMAN_FULL_SYSUPGRADE=1"))
        .unwrap_or(false)
}

/// Group membership via NSS, matching polkit — not this process's (possibly stale) credentials,
/// so a fresh `usermod -aG` counts without re-login.
pub(super) fn opted_in() -> bool {
    let Some(user) = capture(Command::new("id").arg("-un")) else {
        return false;
    };
    let Some(groups) = capture(Command::new("id").args(["-nG", user.trim()])) else {
        return false;
    };
    groups.split_whitespace().any(|g| g == super::OPT_IN_GROUP)
}

fn capture(cmd: &mut Command) -> Option<String> {
    let out = cmd.output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplyOutcome {
    pub ok: bool,
    /// The package set actually changed on disk.
    pub changed: bool,
    /// Installed, but a reboot activates it (rpm-ostree).
    pub staged: bool,
    pub before: String,
    pub after: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ApplyOutcome {
    fn failed(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            changed: false,
            staged: false,
            before: String::new(),
            after: String::new(),
            error: Some(error.into()),
        }
    }
}

#[derive(Debug, Default, serde::Deserialize)]
struct HelperResult {
    ok: bool,
    #[serde(default)]
    before_version: String,
    #[serde(default)]
    after_version: String,
    #[serde(default)]
    changed: bool,
    #[serde(default)]
    staged: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    finished_unix: u64,
}

/// Why a helper run produced no result record.
#[derive(Debug, PartialEq)]
enum HelperError {
    /// Polkit said no: not in the group without a prompt, no agent to ask, or a dismissed prompt.
    Refused,
    Failed(String),
}

const NO_DETAIL: &str = "the update helper reported failure without detail";

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// systemctl's words for a polkit refusal, in the C locale: "Interactive authentication
/// required." with no agent or no prompt allowed, "Access denied" for a dismissed prompt.
fn refused(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("interactive authentication required")
        || s.contains("access denied")
        || s.contains("permission denied")
}

/// Start the helper unit, wait for it and read its record. `prompt` lets polkit ask the
/// desktop's agent for the admin password; without it only members of the group pass. Nothing
/// asks on a terminal: with stdin closed, systemctl starts no tty agent.
fn run_helper(prompt: bool) -> Result<HelperResult, HelperError> {
    let started = now_unix();
    let mut cmd = Command::new("systemctl");
    if !prompt {
        cmd.arg("--no-ask-password");
    }
    let mut child = cmd
        .args(["start", HELPER_UNIT])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| HelperError::Failed(format!("launch systemctl: {e}")))?;
    let deadline = Instant::now() + HELPER_WAIT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(250)),
            Ok(None) => {
                // The unit's job keeps running in systemd; only the wait for it ends.
                let _ = child.kill();
                let _ = child.wait();
                return Err(HelperError::Failed(format!(
                    "the update helper is still running after {} minutes — see `journalctl -u \
                     {HELPER_UNIT}`",
                    HELPER_WAIT.as_secs() / 60
                )));
            }
            Err(e) => return Err(HelperError::Failed(format!("wait for systemctl: {e}"))),
        }
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            let _ = pipe.read_to_string(&mut err);
        }
        if refused(&err) {
            return Err(HelperError::Refused);
        }
        return Err(HelperError::Failed(format!(
            "update helper failed ({status}) — see `journalctl -u {HELPER_UNIT}`. {}",
            err.trim()
        )));
    }

    // The unit succeeded; the record is ground truth. `finished_unix + 5 < started` means
    // the helper never wrote (5 s covers clock skew) — do not report a previous run.
    let result: HelperResult = std::fs::read(HELPER_RESULT)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(|| {
            HelperError::Failed(format!(
                "the update helper wrote no readable result at {HELPER_RESULT}"
            ))
        })?;
    if result.finished_unix + 5 < started {
        return Err(HelperError::Failed(format!(
            "the update helper's result record predates this run ({} < {started}) — it never \
             wrote one",
            result.finished_unix
        )));
    }
    Ok(result)
}

/// Drive the packaged root helper when that is this install's applier. Blocking.
///
/// For `--apply-update` and Decky, which have no desktop for an admin prompt: the user must be
/// in the group. Refuses every other kind; callers read [`super::Status::applier`] first.
pub fn apply(current: &str) -> ApplyOutcome {
    let (kind, _) = detect_install(current);
    let caps = Caps::probe();
    let (_, applier) = apply_route(kind, caps);
    match applier {
        Applier::Helper => {}
        Applier::Flatpak => {
            return ApplyOutcome::failed(
                "`--apply-update` does not update a flatpak — run `flatpak update --user \
                 io.unom.punktfunk`, or Update in the app",
            )
        }
        Applier::None => {
            let hint = opt_in_would_help(kind, caps)
                .then(opt_in_hint)
                .unwrap_or_else(|| detect::update_command(kind, Product::Client));
            return ApplyOutcome::failed(format!(
                "no one-tap update for a `{}` install — {hint}",
                kind.as_str()
            ));
        }
    }
    match run_helper(false) {
        Ok(r) if !r.ok => ApplyOutcome::failed(r.error.unwrap_or_else(|| NO_DETAIL.into())),
        Ok(r) => ApplyOutcome {
            ok: true,
            changed: r.changed,
            staged: r.staged,
            before: r.before_version,
            after: r.after_version,
            error: None,
        },
        Err(HelperError::Refused) => ApplyOutcome::failed(format!(
            "not authorized to start the update helper — enable one-tap updates first: {}",
            opt_in_hint()
        )),
        Err(HelperError::Failed(e)) => ApplyOutcome::failed(e),
    }
}

/// The app's package update: polkit may ask for the admin password. Blocking.
pub(super) fn install_package(current: &str, command: &str) -> Outcome {
    package_outcome(run_helper(true), current, command)
}

/// What a helper run means for the app. An unchanged package set is an update installed
/// before when the binary on disk is not the running one, else one the repository lacks.
fn package_outcome(
    run: Result<HelperResult, HelperError>,
    current: &str,
    command: &str,
) -> Outcome {
    match run {
        Ok(r) if !r.ok => Outcome::Failed {
            detail: r.error.unwrap_or_else(|| NO_DETAIL.into()),
            log: None,
        },
        Ok(r) if r.staged => Outcome::RestartComputer,
        Ok(r) if r.changed => Outcome::Restart,
        // The record holds `punktfunk-client --version`: the name, then the version.
        Ok(r) => match r.after_version.split_whitespace().last() {
            Some(on_disk) if on_disk != current => Outcome::AlreadyInstalled,
            _ => Outcome::NotYetAvailable,
        },
        Err(HelperError::Refused) => Outcome::Command(command.into()),
        Err(HelperError::Failed(detail)) => Outcome::Failed { detail, log: None },
    }
}

/// Start the newest installed copy of this app in this process's place. Returns only on
/// failure. The desktop app starts plain: the arguments this run began with (a connect, a deep
/// link) are not replayed. The console starts with its own, so it comes back as the console.
pub fn restart() -> std::io::Error {
    let exe = match std::env::current_exe() {
        Ok(exe) => live_path(&exe),
        Err(e) => return e,
    };
    let args = std::env::args_os().skip(1);
    let args = console_args(&exe, args.map(|a| a.to_string_lossy().into_owned()));
    if Path::new("/.flatpak-info").exists() {
        // The portal starts the app's own command for an empty first word.
        let argv = match args {
            Some(args) => [vec![exe.to_string_lossy().into_owned()], args].concat(),
            None => vec![String::new()],
        };
        return super::flatpak::restart(&argv);
    }
    Command::new(exe).args(args.unwrap_or_default()).exec()
}

/// The arguments a restart of `exe` passes on: the console's (`punktfunk-session --browse`)
/// all of them, the desktop app's none.
fn console_args(exe: &Path, args: impl Iterator<Item = String>) -> Option<Vec<String>> {
    (exe.file_name()? == std::ffi::OsStr::new("punktfunk-session")).then(|| args.collect())
}

/// A package update replaces the binary, and the kernel then names the running one
/// `<path> (deleted)`. The new binary is at `<path>`.
fn live_path(exe: &Path) -> PathBuf {
    let bytes = exe.as_os_str().as_bytes();
    let live = bytes.strip_suffix(b" (deleted)").unwrap_or(bytes);
    PathBuf::from(std::ffi::OsStr::from_bytes(live))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_binary_restarts_from_its_path() {
        assert_eq!(
            live_path(Path::new("/usr/bin/punktfunk-client (deleted)")),
            Path::new("/usr/bin/punktfunk-client")
        );
        assert_eq!(
            live_path(Path::new("/usr/bin/punktfunk-client")),
            Path::new("/usr/bin/punktfunk-client")
        );
    }

    #[test]
    fn only_the_console_restarts_with_its_arguments() {
        let args = || ["--browse".to_string(), "--fullscreen".to_string()].into_iter();
        assert_eq!(
            console_args(Path::new("/usr/bin/punktfunk-session"), args()),
            Some(vec!["--browse".to_string(), "--fullscreen".to_string()])
        );
        assert_eq!(
            console_args(Path::new("/app/bin/punktfunk-client"), args()),
            None
        );
    }

    /// The tail of systemctl's line for each way polkit says no.
    #[test]
    fn a_polkit_no_is_a_refusal() {
        for line in [
            "punktfunk-client-update.service: Interactive authentication required.",
            "punktfunk-client-update.service: Access denied",
        ] {
            assert!(refused(line), "{line}");
        }
        assert!(!refused(
            "Job for punktfunk-client-update.service failed because the control process exited \
             with error code."
        ));
    }

    #[test]
    fn each_helper_answer_has_its_outcome() {
        let cmd = "sudo apt update";
        let ran = |r: HelperResult| package_outcome(Ok(r), "0.49.0", cmd);
        assert_eq!(
            package_outcome(Err(HelperError::Refused), "0.49.0", cmd),
            Outcome::Command(cmd.into())
        );
        assert_eq!(
            ran(HelperResult {
                ok: true,
                changed: true,
                staged: true,
                ..Default::default()
            }),
            Outcome::RestartComputer
        );
        assert_eq!(
            ran(HelperResult {
                ok: true,
                changed: true,
                after_version: "punktfunk-client 1.0.0".into(),
                ..Default::default()
            }),
            Outcome::Restart
        );
        let unchanged = |after: &str| HelperResult {
            ok: true,
            after_version: after.into(),
            ..Default::default()
        };
        assert_eq!(
            ran(unchanged("punktfunk-client 1.0.0")),
            Outcome::AlreadyInstalled
        );
        assert_eq!(
            ran(unchanged("punktfunk-client 0.49.0")),
            Outcome::NotYetAvailable
        );
        assert_eq!(ran(unchanged("")), Outcome::NotYetAvailable);
        assert_eq!(
            ran(HelperResult {
                ok: false,
                error: Some("apt-get: lock held".into()),
                ..Default::default()
            }),
            Outcome::Failed {
                detail: "apt-get: lock held".into(),
                log: None
            }
        );
    }
}
