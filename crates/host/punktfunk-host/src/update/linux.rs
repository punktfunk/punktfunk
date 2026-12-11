//! Linux apply: start the `pf-update` root oneshot, read its result, and when the
//! on-disk binary changed, persist intent and restart. Boot reconciliation records
//! the outcome.
//!
//! This process is unprivileged. polkit authorizes `systemctl start
//! punktfunk-update.service` for the `punktfunk-update` group (packaged empty).
//! The request carries nothing: ExecStart is fixed and the helper reads
//! root-owned state. polkit judges the caller's own groups, which the user manager
//! fixes when it starts, so a fresh `usermod -aG` counts after a restart;
//! [`opted_in`] reads the same.

#![cfg(target_os = "linux")]

use super::jobs::{self, IntentRecord};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// Root helper outcome, in the update unit's `StateDirectory=`, which only root writes. Same
/// shape as `pf-update`'s `HelperResult`.
const HELPER_RESULT: &str = "/var/lib/punktfunk-update/update-result.json";

/// Unit the polkit rule scopes to. Presence means the helper is installed.
const UNIT_PATH: &str = "/usr/lib/systemd/system/punktfunk-update.service";

/// Pacman full-sysupgrade opt-in. Root-owned.
const PACMAN_OPTIN_CONF: &str = "/etc/punktfunk/update.conf";

/// Cap on one helper run. `pacman -Syu` on a stale box is slow; a stuck manager must still error.
const HELPER_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(serde::Deserialize)]
struct HelperResult {
    ok: bool,
    #[serde(default)]
    after_version: String,
    #[serde(default)]
    changed: bool,
    #[serde(default)]
    staged: bool,
    #[serde(default)]
    error: Option<String>,
    /// `hostupdate_<error_code>` in the host's messages; a helper from before it is absent.
    #[serde(default)]
    error_code: Option<String>,
    #[serde(default)]
    error_params: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    finished_unix: u64,
}

pub(super) fn helper_installed() -> bool {
    Path::new(UNIT_PATH).exists()
}

pub(super) fn pacman_opted_in() -> bool {
    std::fs::read_to_string(PACMAN_OPTIN_CONF)
        .map(|c| c.lines().any(|l| l.trim() == "PACMAN_FULL_SYSUPGRADE=1"))
        .unwrap_or(false)
}

/// This process's groups hold `punktfunk-update`, as polkit sees them. A `usermod` since the
/// host started is not among them. Cached; the status endpoint polls this.
pub(super) fn opted_in() -> bool {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<(Instant, bool)>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    {
        let cached = cache.lock().unwrap();
        if let Some((at, val)) = *cached {
            if at.elapsed() < Duration::from_secs(60) {
                return val;
            }
        }
    }
    let val = probe_group_membership().unwrap_or(false);
    *cache.lock().unwrap() = Some((Instant::now(), val));
    val
}

fn probe_group_membership() -> Option<bool> {
    let groups = capture(Command::new("id").arg("-nG"))?;
    Some(groups.split_whitespace().any(|g| g == "punktfunk-update"))
}

fn capture(cmd: &mut Command) -> Option<String> {
    let out = cmd.output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The Deck's build tree, or `None` where there is no on-device source build.
fn source_tree() -> Option<std::path::PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let dir = Path::new(&home).join(pf_update_check::detect::SOURCE_CHECKOUT);
    dir.join(".git").is_dir().then_some(dir)
}

/// git's own timeout: an unreachable forge must not wedge the refresh thread.
const GIT_LOW_SPEED: [&str; 4] = [
    "-c",
    "http.lowSpeedLimit=1000",
    "-c",
    "http.lowSpeedTime=30",
];

/// Commits the build this host runs is behind its branch.
///
/// A source build carries no published artifact, so the signed manifest cannot answer
/// "is anything newer" for it — only the remote can. `None` is "git could not answer"
/// (no checkout, a detached tag, an unreachable forge), which keeps the last count
/// rather than reporting a Deck up to date on one bad network moment.
pub(super) fn source_behind() -> Option<u64> {
    let exe = std::env::current_exe().ok()?;
    if exe.starts_with(pf_update_check::detect::STEAMOS_SYSTEM_COPY) {
        return system_copy_behind();
    }
    let dir = source_tree()?;
    // GIT_TERMINAL_PROMPT stops a credential prompt waiting on a tty the host does not have.
    let fetched = Command::new("git")
        .arg("-C")
        .arg(&dir)
        .args(GIT_LOW_SPEED)
        .args(["fetch", "--quiet", "--no-tags"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .status()
        .ok()?
        .success();
    if !fetched {
        return None;
    }
    capture(Command::new("git").arg("-C").arg(&dir).args([
        "rev-list",
        "--count",
        "HEAD..@{upstream}",
    ]))?
    .trim()
    .parse()
    .ok()
}

/// [`source_behind`] for the copy a Deck's door and seats run. The door can't read the checkout,
/// and the checkout can move without the copy, so the commit the copy recorded meets the remote.
fn system_copy_behind() -> Option<u64> {
    use pf_update_check::detect::{copy_behind, SOURCE_REMOTE, STEAMOS_SYSTEM_COPY};
    let copy = Path::new(STEAMOS_SYSTEM_COPY);
    let head = std::fs::read_to_string(copy.join("source-head")).ok()?;
    let built = std::fs::read_to_string(copy.join("source-commit")).ok()?;
    let branch = head.trim().strip_prefix("ref: ")?;
    let tip = capture(
        Command::new("git")
            .args(GIT_LOW_SPEED)
            .args(["ls-remote", SOURCE_REMOTE, branch])
            .env("GIT_TERMINAL_PROMPT", "0"),
    )?;
    copy_behind(&built, &tip)
}

/// Deck source rebuild in a transient user unit, so the script's host restart cannot kill it.
/// The wrapper writes the script's exit status beside the log. Status 0 means the script queued
/// our restart: the intent stays and boot reconcile records the outcome. Anything else fails.
pub(super) fn run_apply_steamos(
    target_version: &str,
    serial: u64,
    stage: &dyn Fn(&'static str),
) -> Result<(), jobs::ApplyFailed> {
    let home = std::env::var("HOME").map_err(|_| ("applying", "no $HOME".to_string()))?;
    let script = std::path::Path::new(&home).join("punktfunk/scripts/steamdeck/update.sh");
    if !script.exists() {
        return Err((
            "applying",
            format!(
                "{} not found — is this the Deck on-device install?",
                script.display()
            ),
        )
            .into());
    }
    let log = pf_paths::config_dir()
        .join("logs")
        .join("update-steamos.log");
    if let Some(dir) = log.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let status = log.with_extension("status");
    let _ = std::fs::remove_file(&status);

    jobs::write_json_atomic(
        &jobs::intent_path(),
        &IntentRecord {
            from: crate::version::get().into(),
            to: target_version.into(),
            serial,
            started_unix: crate::clock::unix_secs_u64(),
            installer_sha256: String::new(),
            log_path: log.display().to_string(),
            source_build: true,
        },
    )
    .map_err(|e| ("applying", format!("write intent record: {e}")))?;

    const UNIT: &str = "pf-source-update";
    // `--collect` reaps the transient unit even on failure, so a retry can reuse the name.
    let launched = pf_host_config::session::export_to(
        Command::new("systemd-run")
            .args(["--user", "--collect", "--unit", UNIT, "bash", "-c"])
            .arg(format!(
                "exec >> '{}' 2>&1; bash '{}' --pull; s=$?; echo $s > '{}'; exit $s",
                log.display(),
                script.display(),
                status.display()
            )),
    )
    .status();
    match launched {
        Ok(s) if s.success() => {}
        Ok(s) => {
            let _ = std::fs::remove_file(jobs::intent_path());
            return Err(("applying", format!("systemd-run exited {s}")).into());
        }
        Err(e) => {
            let _ = std::fs::remove_file(jobs::intent_path());
            return Err(("applying", format!("launch systemd-run: {e}")).into());
        }
    }
    stage("applying");

    // The script's last step queues our restart, so the unit ends before this process does.
    let deadline = Instant::now() + Duration::from_secs(jobs::REBUILD_SECS);
    loop {
        std::thread::sleep(Duration::from_secs(5));
        let state = capture(pf_host_config::session::export_to(
            Command::new("systemctl").args(["--user", "is-active", UNIT]),
        ))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "failed".into());
        match state.as_str() {
            "active" | "activating" | "deactivating" | "reloading" => {
                if Instant::now() > deadline {
                    // Leave the build running. The intent stays for reconcile if it finishes.
                    return Err((
                        "applying",
                        format!(
                            "the source rebuild is still running after 90 min — following it \
                             ends here; see {}",
                            log.display()
                        ),
                    )
                        .into());
                }
            }
            _ if std::fs::read_to_string(&status).is_ok_and(|s| s.trim() == "0") => {
                stage("restarting");
                return Ok(());
            }
            // Non-zero, unreadable or missing status: the build failed or the unit was killed.
            _ => {
                let _ = std::fs::remove_file(jobs::intent_path());
                return Err(jobs::ApplyFailed {
                    code: Some("rebuild_failed".into()),
                    log_path: Some(log.display().to_string()),
                    ..(
                        "applying",
                        format!("the source rebuild failed — see {}", log.display()),
                    )
                        .into()
                });
            }
        }
    }
}

/// Blocking; run on a blocking thread. An in-place binary change writes intent
/// and restarts us.
pub(super) fn run_apply(
    target_version: &str,
    serial: u64,
    stage: &dyn Fn(&'static str),
) -> Result<(), jobs::ApplyFailed> {
    let started_unix = crate::clock::unix_secs_u64();

    // No password prompt on the box's own desktop: a refusal answers at once.
    let mut child = Command::new("systemctl")
        .args(["start", "--no-ask-password", "punktfunk-update.service"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| ("applying", format!("launch systemctl: {e}")))?;

    let deadline = Instant::now() + HELPER_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                return Err((
                    "applying",
                    format!(
                        "the update helper is still running after {} min — see \
                         `journalctl -u punktfunk-update.service`",
                        HELPER_TIMEOUT.as_secs() / 60
                    ),
                )
                    .into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(500)),
            Err(e) => return Err(("applying", format!("wait for systemctl: {e}")).into()),
        }
    };

    // The helper writes its result, then exits non-zero on a failure. A leftover record from an
    // older run does not count.
    let fresh: Option<HelperResult> = std::fs::read(HELPER_RESULT)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(|r: &HelperResult| r.finished_unix + 5 >= started_unix);

    if !status.success() {
        let mut err = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            use std::io::Read as _;
            let _ = stderr.read_to_string(&mut err);
        }
        let said = err.to_ascii_lowercase();
        let denial = said.contains("interactive authentication")
            || said.contains("access denied")
            || said.contains("permission denied");
        if denial {
            return Err(jobs::ApplyFailed {
                code: Some("helper_not_authorized".into()),
                ..jobs::ApplyFailed::from((
                    "applying",
                    format!(
                        "Not authorized to start the update helper — enable web-triggered \
                         updates first: {}",
                        super::OPT_IN_HINT
                    ),
                ))
            });
        }
        if fresh.as_ref().is_none_or(|r| r.ok) {
            return Err((
                "applying",
                format!(
                    "update helper failed ({status}) — see \
                     `journalctl -u punktfunk-update.service`. {err}"
                ),
            )
                .into());
        }
    }

    // Unit exit 0 is not enough: the helper must have written a result for this run.
    let result = fresh.ok_or((
        "applying",
        format!("the update helper wrote no result for this run at {HELPER_RESULT}"),
    ))?;
    if !result.ok {
        return Err(jobs::ApplyFailed {
            stage: "applying",
            error: result
                .error
                .unwrap_or_else(|| "the update helper reported failure without detail".into()),
            code: result.error_code,
            params: result.error_params,
            log_path: None,
        });
    }

    let current = crate::version::get();
    // The build on disk, which the helper proved runs. It can be newer than this process even
    // when this run changed nothing, after an earlier restart that never came.
    let on_disk = result.after_version.split_whitespace().last();
    if result.staged {
        // rpm-ostree: new deployment activates on reboot. Durable now; do not restart.
        let _ = jobs::write_json_atomic(
            &jobs::result_path(),
            &jobs::ResultRecord {
                ok: true,
                from: current.into(),
                to: target_version.into(),
                finished_unix: crate::clock::unix_secs_u64(),
                stage: None,
                error: None,
                log_path: None,
                staged: true,
                ..Default::default()
            },
        );
        return Ok(());
    }
    if !result.changed && on_disk.is_none_or(|v| v == current) {
        // Nothing newer on the channel (announce leads the mirrors). Not an error.
        let _ = jobs::write_json_atomic(
            &jobs::result_path(),
            &jobs::ResultRecord {
                ok: true,
                from: current.into(),
                to: current.into(),
                finished_unix: crate::clock::unix_secs_u64(),
                stage: None,
                error: None,
                log_path: None,
                staged: false,
                ..Default::default()
            },
        );
        return Ok(());
    }

    // The intent crosses the restart.
    let to = on_disk.unwrap_or(target_version).to_string();
    jobs::write_json_atomic(
        &jobs::intent_path(),
        &IntentRecord {
            from: current.into(),
            to,
            serial,
            started_unix: crate::clock::unix_secs_u64(),
            installer_sha256: String::new(),
            log_path: "journalctl -u punktfunk-update.service".into(),
            source_build: false,
        },
    )
    .map_err(|e| ("restarting", format!("write intent record: {e}")))?;

    stage("restarting");
    // Web console and plugin runner first (own units), then us. `--no-block`: this process is
    // the one restarting. `try-restart` leaves a console or runner the operator turned off off.
    for args in [
        ["try-restart", "punktfunk-web.service"],
        ["try-restart", "punktfunk-scripting.service"],
        ["restart", "punktfunk-host.service"],
    ] {
        let mut systemctl = Command::new("systemctl");
        systemctl.args(["--user", "--no-block"]).args(args);
        let _ = pf_host_config::session::export_to(&mut systemctl).status();
    }
    Ok(())
}
