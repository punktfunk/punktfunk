//! **Reachable without logging in** on Linux: the box's host moves from the owner's session to a
//! system service, the door (`serve --door`), and back.
//!
//! This process is unprivileged either way. A root oneshot does the move
//! (`packaging/linux/door-helper`), and polkit lets members of `punktfunk-update` start it:
//! `punktfunk-door-on@<user>.service` from the owner's own host, `punktfunk-door-off@<user>.service`
//! from the door, which reads the owner from the helper's record. The request returns once systemd
//! has the job; the console polls `GET /host` for `door` and `door_switch_failed`, and reads
//! `door_unavailable` before it asks.

use crate::mgmt::shared::ApiError;
use crate::update::detect::InstallKind;
use axum::http::StatusCode;

/// A refusal: the status and its sentence for the operator.
pub(crate) type Refusal = (StatusCode, ApiError);

/// What a request to switch the door found.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only"))]
pub(crate) enum Outcome {
    /// The door was already as asked.
    Already,
    /// The switch is under way.
    Started,
}

#[cfg(not(target_os = "linux"))]
fn linux_only() -> ApiError {
    ApiError::coded(
        "door_linux_only",
        "Reachable without logging in is a Linux setting.",
    )
}

/// Turns the door on (`on`) or off. Blocking: it runs `id` and `systemctl`.
pub(crate) fn change(on: bool) -> Result<Outcome, Refusal> {
    #[cfg(target_os = "linux")]
    {
        linux::change(on)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = on;
        Err((StatusCode::CONFLICT, linux_only()))
    }
}

/// Why turning the door on would be refused right now, as the operator's next move. `None` when
/// it would start, and on the door itself. Blocking: it runs `id`.
pub(crate) fn unavailable() -> Option<ApiError> {
    #[cfg(target_os = "linux")]
    {
        linux::unavailable()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Some(linux_only())
    }
}

/// Whether the switch this host last started ran and failed: `door-helper` refused, or stopped
/// halfway and put the box back. A host that started none, as the owner's host that a failed off
/// brings back, reads the owner's last off from systemd. The helper's reason is in the host's
/// log. Blocking: it runs `systemctl`.
pub(crate) fn switch_failed() -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::switch_failed()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Whether an off didn't hand everything back: this is the owner's own host, the helper's
/// record still names its account, and the off's hold stands. The console shows the door on
/// and says so, and the next off retries.
/// Blocking: it runs `id`.
pub(crate) fn off_unfinished() -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::off_unfinished()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// What to do on an install whose door files are missing. Each channel gets them its own way.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only"))]
fn missing(kind: InstallKind) -> ApiError {
    let package = |command: &str| {
        ApiError::coded(
            "door_missing_package",
            format!("This install is missing the punktfunk-seats package. Install it: {command}"),
        )
        .param("command", command)
    };
    match kind {
        InstallKind::Apt => package("sudo apt install punktfunk-seats"),
        InstallKind::Dnf => package("sudo dnf install punktfunk-seats"),
        InstallKind::Zypper => package("sudo zypper install punktfunk-seats"),
        InstallKind::Pacman => package("sudo pacman -S punktfunk-seats"),
        InstallKind::RpmOstree => ApiError::coded(
            "door_missing_package_rpm_ostree",
            "This install is missing the punktfunk-seats package. Run sudo \
             /usr/share/punktfunk/update-punktfunk.sh, then restart the host computer.",
        ),
        InstallKind::Sysext => ApiError::coded(
            "door_missing_sysext",
            "This install doesn't support this setting yet. Update Punktfunk: sudo punktfunk-sysext update",
        ),
        InstallKind::Nix => ApiError::coded(
            "door_missing_nix",
            "Set services.punktfunk.seats.enable = true in your NixOS configuration, then \
             rebuild.",
        ),
        InstallKind::SteamosSource => ApiError::coded(
            "door_missing_steamos",
            "This setting isn't set up on this Deck yet. Run bash \
             ~/punktfunk/scripts/steamdeck/update.sh in Konsole and enter your password.",
        ),
        InstallKind::Source
        | InstallKind::Flatpak
        | InstallKind::WindowsInstaller
        | InstallKind::MacApp => ApiError::coded(
            "door_missing_build",
            "This install doesn't support this setting. Install Punktfunk from a package to use it.",
        ),
    }
}

/// Whether a Deck's system copy, by its version file, isn't the build this host runs. A console
/// update moves only this host, and the door would come up on the older copy. A checkout-less
/// build records an empty version, which proves nothing.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only"))]
fn copy_is_stale(recorded: Option<&str>, running: &str) -> bool {
    recorded
        .map(str::trim)
        .is_some_and(|v| !v.is_empty() && v != running)
}

/// `systemctl show -p Result -p InactiveExitTimestampMonotonic` of the off unit, then the on unit:
/// the off ran after the last on and didn't succeed. A unit's stamp is 0 before its first run.
/// The unprivileged door keeps no record of its own: systemd holds one until the next run.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only"))]
fn off_failed_last(shown: &str) -> bool {
    let mut units = shown.split("\n\n").map(|block| {
        let field = |key: &str| {
            block
                .lines()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
                .unwrap_or_default()
        };
        let began: u64 = field("InactiveExitTimestampMonotonic").parse().unwrap_or(0);
        (field("Result").to_string(), began)
    });
    let (Some((result, off)), Some((_, on))) = (units.next(), units.next()) else {
        return false;
    };
    off > on && !result.is_empty() && result != "success"
}

/// The unit that switches the door for `user`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only"))]
fn unit(on: bool, user: &str) -> String {
    format!(
        "punktfunk-door-{}@{user}.service",
        if on { "on" } else { "off" }
    )
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::path::Path;
    use std::process::Command;

    /// The templates the helper units are installed as: a package's, or an `/etc` copy (NixOS,
    /// the SteamOS on-device build).
    const TEMPLATES: [&str; 2] = [
        "/usr/lib/systemd/system/punktfunk-door-on@.service",
        "/etc/systemd/system/punktfunk-door-on@.service",
    ];

    /// An off from the owner's own host runs only after an off that didn't finish.
    pub(super) fn change(on: bool) -> Result<Outcome, Refusal> {
        if on == pf_paths::seat::role().is_door() && (on || !off_unfinished()) {
            return Ok(Outcome::Already);
        }
        let user = if on { own_user() } else { owner_account() }?;
        if let Some(refusal) = refusal(on, &user) {
            return Err(refusal);
        }
        let unit = unit(on, &user);
        let before = invocation(&unit).unwrap_or_default();
        start(&unit)?;
        *STARTED.lock().unwrap_or_else(|e| e.into_inner()) = Some((unit, before));
        Ok(Outcome::Started)
    }

    pub(super) fn off_unfinished() -> bool {
        // The hold tells an off that stopped halfway from an on under way: both leave the
        // record naming this account while its own host still runs.
        pf_paths::seat::role() == pf_paths::seat::HostRole::Plain
            && pf_seats::linux::off_held()
            && pf_seats::linux::recorded_owner()
                .is_some_and(|owner| own_user().is_ok_and(|me| me == owner))
    }

    /// The switch unit this host last started, and its invocation before then: a newer one is
    /// that start's run. An off stops the door that holds this, and the host it brings back has
    /// none.
    static STARTED: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

    pub(super) fn switch_failed() -> bool {
        let started = STARTED.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some((unit, before)) = started else {
            return owner_off_failed();
        };
        let Some(shown) = capture(Command::new("systemctl").args([
            "show",
            "-p",
            "InvocationID",
            "-p",
            "Result",
            &unit,
        ])) else {
            return false;
        };
        ran_and_failed(&shown, &before)
    }

    /// The owner's off unit ran after their last on and failed: `door-helper` left the door off
    /// and the owner's host back, and kept the box's files for the next off.
    fn owner_off_failed() -> bool {
        let Ok(owner) = owner_account() else {
            return false;
        };
        let (off, on) = (unit(false, &owner), unit(true, &owner));
        capture(Command::new("systemctl").args([
            "show",
            "-p",
            "Result",
            "-p",
            "InactiveExitTimestampMonotonic",
            &off,
            &on,
        ]))
        .is_some_and(|shown| off_failed_last(&shown))
    }

    /// `systemctl show -p InvocationID -p Result`'s `before`'s successor, ended without success.
    pub(super) fn ran_and_failed(shown: &str, before: &str) -> bool {
        let field = |key: &str| {
            shown
                .lines()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
                .unwrap_or_default()
        };
        let run = field("InvocationID");
        !run.is_empty() && run != before && field("Result") != "success"
    }

    /// `unit`'s current invocation id, empty before its first run.
    fn invocation(unit: &str) -> Option<String> {
        let shown = capture(Command::new("systemctl").args(["show", "-p", "InvocationID", unit]))?;
        Some(shown.trim().strip_prefix("InvocationID=")?.to_string())
    }

    pub(super) fn unavailable() -> Option<ApiError> {
        if pf_paths::seat::role().is_door() {
            return None;
        }
        match own_user() {
            Ok(user) => refusal(true, &user),
            Err(refusal) => Some(refusal),
        }
        .map(|(_, sentence)| sentence)
    }

    /// What stops switching the door for `user`, checked in the order the operator fixes it.
    fn refusal(on: bool, user: &str) -> Option<Refusal> {
        if !TEMPLATES.iter().any(|p| Path::new(p).exists()) {
            return Some((
                StatusCode::CONFLICT,
                missing(crate::update::detect::detect().0),
            ));
        }
        let copy =
            Path::new(pf_update_check::detect::STEAMOS_SYSTEM_COPY).with_file_name("version");
        let recorded = std::fs::read_to_string(copy).ok();
        if on && copy_is_stale(recorded.as_deref(), crate::version::get()) {
            return Some((
                StatusCode::CONFLICT,
                ApiError::coded(
                    "door_deck_stale",
                    "Seats on this Deck would use an older version of Punktfunk than the host \
                     runs. Run bash ~/punktfunk/scripts/steamdeck/update.sh in Konsole and enter \
                     your password, then turn this on.",
                ),
            ));
        }
        // The helper's own rule, so the console says so before it asks.
        if let Err(refused) = pf_seats::linux::check_owner(user, on) {
            return Some(match refused.code.as_str() {
                "door_on_for_other" => {
                    let owner = refused.params.get("owner").map_or("", String::as_str);
                    (
                        StatusCode::CONFLICT,
                        ApiError::coded(
                            "door_on_for_other",
                            format!(
                                "Reachable without logging in is on for {owner}. Turn it off from that account first."
                            ),
                        )
                        .param("owner", owner),
                    )
                }
                "account_invalid" => (
                    StatusCode::CONFLICT,
                    ApiError::coded(
                        "door_account_name",
                        "This setting needs an account with a lowercase Linux user name.",
                    ),
                ),
                "not_in_update_group" => (
                    StatusCode::FORBIDDEN,
                    ApiError::coded(
                        "door_not_in_update_group",
                        format!(
                            "Add {user} to the punktfunk-update group first: sudo usermod -aG punktfunk-update {user}"
                        ),
                    )
                    .param("user", user),
                ),
                _ => (
                    StatusCode::CONFLICT,
                    ApiError::coded(
                        "door_account_not_switchable",
                        "This setting can't be changed for this account.",
                    ),
                ),
            });
        }
        if on && !in_update_group(Command::new("id").arg("-nG")) {
            return Some((
                StatusCode::FORBIDDEN,
                ApiError::coded(
                    "door_update_group_restart",
                    format!(
                        "Restart the computer to finish adding {user} to the punktfunk-update group. The host started before it."
                    ),
                )
                .param("user", user),
            ));
        }
        None
    }

    /// The user this host runs as.
    fn own_user() -> Result<String, Refusal> {
        capture(Command::new("id").arg("-un"))
            .map(|s| s.trim().to_string())
            .ok_or_else(|| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ApiError::coded(
                        "door_own_user_unknown",
                        "Couldn't tell which account this host runs as.",
                    ),
                )
            })
    }

    /// The owner's account as `door-helper` recorded it, the one account it switches off for.
    /// Read from root's record, so a supervisor that isn't answering doesn't keep the door on.
    fn owner_account() -> Result<String, Refusal> {
        pf_seats::linux::recorded_owner().ok_or_else(|| {
            (
                StatusCode::CONFLICT,
                ApiError::coded(
                    "door_no_owner_account",
                    "This host has no record of its owner's account to switch back to.",
                ),
            )
        })
    }

    /// `punktfunk-update` among this process's groups. polkit judges the process, whose groups
    /// are fixed when the user manager starts, so a fresh `usermod` counts only after a restart.
    fn in_update_group(id: &mut Command) -> bool {
        capture(id).is_some_and(|groups| groups.split_whitespace().any(|g| g == "punktfunk-update"))
    }

    fn capture(cmd: &mut Command) -> Option<String> {
        let out = cmd.output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// `systemctl start --no-block`: polkit decides, and the job runs on after this returns.
    /// `--no-ask-password`: a refusal answers at once instead of a password prompt on the box's
    /// own desktop that nobody streaming sees.
    fn start(unit: &str) -> Result<(), Refusal> {
        let out = Command::new("systemctl")
            .args(["start", "--no-block", "--no-ask-password", unit])
            .output()
            .map_err(|e| {
                tracing::warn!(%unit, error = %e, "door switch did not launch");
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    ApiError::coded(
                        "door_switch_not_started",
                        "Couldn't change this setting. Check that systemd is running.",
                    ),
                )
            })?;
        if out.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        tracing::warn!(%unit, %stderr, "door switch refused");
        let said = stderr.to_ascii_lowercase();
        let denied = said.contains("access denied")
            || said.contains("interactive authentication")
            || said.contains("permission denied");
        Err(if denied {
            (
                StatusCode::FORBIDDEN,
                ApiError::coded(
                    "door_switch_not_allowed",
                    "This account isn't allowed to change this setting. Add it to the punktfunk-update group, then try again.",
                ),
            )
        } else {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                ApiError::coded(
                    "door_switch_failed",
                    "Couldn't change this setting. Check the host log.",
                ),
            )
        })
    }
}

/// The key the door's console also accepts a console handoff under: the owner's host's token,
/// which the owner's own `ctl console-url` signs with. Never a contract seat's, whose user can
/// read their own. Kept level with the owner's row for the door's lifetime; absent without one.
#[cfg(target_os = "linux")]
pub(crate) const OWNER_KEY_FILE: &str = "owner-handoff-key";

/// Keeps [`OWNER_KEY_FILE`] in the door's directory level with the owner's row's token. A tick
/// the supervisor doesn't answer leaves the key as it is.
#[cfg(target_os = "linux")]
pub(crate) fn publish_owner_key() {
    let spawned = std::thread::Builder::new()
        .name("door-owner-key".into())
        .spawn(|| {
            let path = pf_paths::config_dir().join(OWNER_KEY_FILE);
            let mut last: Option<String> = None;
            loop {
                let ledger = crate::seats::ledger();
                let token = match ledger.owner() {
                    Ok(owner) => owner.and_then(crate::seats::token_of),
                    Err(_) => last.clone(),
                };
                if token != last {
                    let written = match &token {
                        Some(token) => pf_paths::replace_secret_file(&path, token.as_bytes()),
                        None => std::fs::remove_file(&path).or_else(|e| {
                            if e.kind() == std::io::ErrorKind::NotFound {
                                Ok(())
                            } else {
                                Err(e)
                            }
                        }),
                    };
                    match written {
                        Ok(()) => last = token,
                        Err(error) => tracing::warn!(%error, "owner's handoff key not written"),
                    }
                }
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "owner's handoff key not kept");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unit_names_the_user_and_the_direction() {
        assert_eq!(unit(true, "enrico"), "punktfunk-door-on@enrico.service");
        assert_eq!(unit(false, "j_doe"), "punktfunk-door-off@j_doe.service");
        assert_eq!(
            unit(true, "jdoe@corp.example.com"),
            "punktfunk-door-on@jdoe@corp.example.com.service"
        );
    }

    /// A missing door names the fix for the channel the box came from, never "update" where an
    /// update would not bring it.
    #[test]
    fn a_missing_door_names_the_fix_for_its_channel() {
        for (kind, fix) in [
            (InstallKind::Apt, "sudo apt install punktfunk-seats"),
            (InstallKind::Dnf, "sudo dnf install punktfunk-seats"),
            (InstallKind::Zypper, "sudo zypper install punktfunk-seats"),
            (InstallKind::Pacman, "sudo pacman -S punktfunk-seats"),
            (InstallKind::RpmOstree, "update-punktfunk.sh"),
            (InstallKind::Sysext, "sudo punktfunk-sysext update"),
            (InstallKind::Nix, "services.punktfunk.seats.enable = true"),
            (InstallKind::SteamosSource, "scripts/steamdeck/update.sh"),
            (InstallKind::Source, "from a package"),
        ] {
            let sentence = missing(kind).error;
            assert!(sentence.contains(fix), "{kind:?}: {sentence}");
            assert!(!sentence.contains("  "), "{kind:?}: {sentence}");
        }
    }

    /// The copy turning the door on would run: behind or ahead of this host is stale, and no
    /// file or an empty one, from a build outside a checkout, proves nothing.
    #[test]
    fn only_a_copy_of_another_build_is_stale() {
        let host = "0.46.0+g8d15756b1";
        assert!(copy_is_stale(Some("0.46.0+gc06e61a0b\n"), host));
        assert!(!copy_is_stale(Some("0.46.0+g8d15756b1\n"), host));
        assert!(!copy_is_stale(Some("\n"), "0.45.0"));
        assert!(!copy_is_stale(None, host));
    }

    /// A run after the start that ended badly is a failure; the run before it, or one still
    /// going, is not.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_later_run_that_ended_badly_is_a_failed_switch() {
        use super::linux::ran_and_failed;
        let shown = |id: &str, result: &str| format!("InvocationID={id}\nResult={result}\n");
        assert!(ran_and_failed(&shown("b2", "exit-code"), "a1"));
        assert!(
            !ran_and_failed(&shown("a1", "exit-code"), "a1"),
            "the old run"
        );
        assert!(!ran_and_failed(&shown("b2", "success"), "a1"));
        assert!(!ran_and_failed(&shown("", "success"), ""), "not run yet");
        assert!(ran_and_failed(&shown("b2", "exit-code"), ""), "a first run");
    }

    /// The host a failed off brings back reads that off's run: failed after the owner's last on is
    /// a failed switch; one before that on, a success, or no run at all is not.
    #[test]
    fn an_off_that_failed_after_the_last_on_is_a_failed_switch() {
        let shown = |off: (&str, u64), on: (&str, u64)| {
            format!(
                "Result={}\nInactiveExitTimestampMonotonic={}\n\nResult={}\nInactiveExitTimestampMonotonic={}\n",
                off.0, off.1, on.0, on.1
            )
        };
        assert!(off_failed_last(&shown(
            ("exit-code", 900),
            ("success", 500)
        )));
        assert!(off_failed_last(&shown(("timeout", 900), ("success", 0))));
        assert!(
            !off_failed_last(&shown(("exit-code", 500), ("success", 900))),
            "an on since"
        );
        assert!(!off_failed_last(&shown(("success", 900), ("success", 500))));
        assert!(
            !off_failed_last(&shown(("success", 0), ("success", 0))),
            "never ran"
        );
        assert!(!off_failed_last("Result=exit-code\n"), "one unit only");
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn off_linux_the_switch_is_a_plain_conflict() {
        let (status, _) = change(true).unwrap_err();
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(unavailable(), Some(linux_only()));
    }
}
