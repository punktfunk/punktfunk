//! `client-update.json` in the client config dir: the version set aside with Later, the Check
//! for updates switch, and the install in progress. The replay floor keeps its own file.

use super::{check_disabled, log_path, write_file, Outcome, FILES};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct State {
    /// The version whose banner Later hid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    later: Option<String>,
    /// The Check for updates switch, on until the user turns it off.
    #[serde(default = "switch_on")]
    check: bool,
    /// An install that started, kept until a start reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<Pending>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            later: None,
            check: true,
            pending: None,
        }
    }
}

fn switch_on() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Pending {
    /// The version that ran when the install started.
    from: String,
    /// The version the install was for.
    to: String,
    /// The new version waits for the computer to restart (rpm-ostree).
    #[serde(default)]
    reboot: bool,
}

/// What the app says at start about its last in-app update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// The app now runs this version.
    Updated(String),
    /// The update to this version did not finish. `log` explains it, when one exists.
    Unfinished {
        version: String,
        log: Option<PathBuf>,
    },
}

fn path() -> io::Result<PathBuf> {
    crate::trust::config_dir()
        .map(|d| d.join("client-update.json"))
        .map_err(io::Error::other)
}

/// A missing or unreadable-as-JSON file is the defaults. Any other read error is `Err`, so an
/// edit never writes over settings it could not see.
fn read(path: &Path) -> io::Result<State> {
    match std::fs::read(path) {
        Ok(b) => Ok(serde_json::from_slice(&b).unwrap_or_default()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State::default()),
        Err(e) => Err(e),
    }
}

fn load() -> State {
    path().and_then(|p| read(&p)).unwrap_or_default()
}

/// Read, change and write back under this process's file lock. Writes only a change.
fn edit<T>(change: impl FnOnce(&mut State) -> T) -> io::Result<T> {
    let _files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
    let path = path()?;
    let mut state = read(&path)?;
    let before = state.clone();
    let out = change(&mut state);
    if state != before {
        write_file(&path, &serde_json::to_vec_pretty(&state)?)?;
    }
    Ok(out)
}

/// Whether the app checks for updates by itself: the Check for updates switch.
/// `PUNKTFUNK_UPDATE_CHECK=0` turns checks off whatever the switch says.
pub fn auto_check() -> bool {
    !check_disabled() && load().check
}

pub fn set_auto_check(on: bool) -> io::Result<()> {
    edit(|s| s.check = on)
}

/// Hide the banner for `version`. About keeps offering it.
pub fn set_later(version: &str) -> io::Result<()> {
    edit(|s| s.later = Some(version.to_string()))
}

pub(super) fn later() -> Option<String> {
    load().later
}

/// Record an install before it starts: the process may not live to see its end.
pub(super) fn begin(from: &str, to: &str) {
    let pending = Pending {
        from: from.to_string(),
        to: to.to_string(),
        reboot: false,
    };
    if let Err(e) = edit(|s| s.pending = Some(pending)) {
        tracing::warn!(error = %e, "update in progress not recorded");
    }
}

pub(super) fn settle(outcome: &Outcome) {
    if let Err(e) = edit(|s| settle_pending(s, outcome)) {
        tracing::warn!(error = %e, "update outcome not recorded");
    }
}

/// Only an install the next start has to report keeps its record. The app that asked for one
/// that changed nothing, or failed, has already said so. An app the installer closed never gets
/// here, so a failure after that is reported at the next start.
fn settle_pending(s: &mut State, outcome: &Outcome) {
    match outcome {
        Outcome::NotYetAvailable | Outcome::Command(_) | Outcome::Failed { .. } => s.pending = None,
        Outcome::RestartComputer => {
            if let Some(p) = &mut s.pending {
                p.reboot = true;
            }
        }
        Outcome::Restart | Outcome::AlreadyInstalled => {}
    }
}

/// Call once at app start, with the running version. Says how the last in-app install ended,
/// once: the record goes as it is read.
pub fn startup_notice(current: &str) -> Option<Notice> {
    load().pending.as_ref()?;
    edit(|s| take_notice(s, current)).ok().flatten()
}

/// A running version other than the one the install started from is the update, whatever
/// spelling its package gives it. A staged one stays quiet until the computer restarts.
fn take_notice(s: &mut State, current: &str) -> Option<Notice> {
    let pending = s.pending.take()?;
    if current != pending.from {
        return Some(Notice::Updated(current.to_string()));
    }
    if pending.reboot {
        s.pending = Some(pending);
        return None;
    }
    Some(Notice::Unfinished {
        log: log_path(&pending.to),
        version: pending.to,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(reboot: bool) -> State {
        State {
            pending: Some(Pending {
                from: "1.0.0".into(),
                to: "1.1.0".into(),
                reboot,
            }),
            ..State::default()
        }
    }

    /// A file that never stored the switch keeps checks on.
    #[test]
    fn the_switch_is_on_by_default() {
        let s: State = serde_json::from_str(r#"{"later":"1.1.0"}"#).unwrap();
        assert!(s.check);
        assert!(State::default().check);
    }

    #[test]
    fn a_start_reports_the_install_once() {
        let mut s = pending(false);
        assert_eq!(
            take_notice(&mut s, "1.1.0"),
            Some(Notice::Updated("1.1.0".into()))
        );
        assert_eq!(take_notice(&mut s, "1.1.0"), None);

        let mut s = pending(false);
        assert_eq!(
            take_notice(&mut s, "1.0.0"),
            Some(Notice::Unfinished {
                version: "1.1.0".into(),
                log: None
            })
        );
        assert_eq!(s.pending, None);
    }

    /// A canary package spells its build its own way, so the start compares with `from`.
    #[test]
    fn any_other_running_version_is_the_update() {
        let mut s = pending(false);
        assert_eq!(
            take_notice(&mut s, "1.1.0~ci553.g0123abcd"),
            Some(Notice::Updated("1.1.0~ci553.g0123abcd".into()))
        );
    }

    #[test]
    fn a_staged_update_waits_for_the_restart() {
        let mut s = pending(true);
        assert_eq!(take_notice(&mut s, "1.0.0"), None);
        assert!(s.pending.is_some(), "kept for the start after the restart");
        assert_eq!(
            take_notice(&mut s, "1.1.0"),
            Some(Notice::Updated("1.1.0".into()))
        );
    }

    /// The next start speaks of an install, not of an answer the app has already shown.
    #[test]
    fn only_an_install_keeps_its_record() {
        for (outcome, kept) in [
            (Outcome::Restart, true),
            (Outcome::AlreadyInstalled, true),
            (Outcome::RestartComputer, true),
            (
                Outcome::Failed {
                    detail: "hash mismatch".into(),
                    log: None,
                },
                false,
            ),
            (Outcome::NotYetAvailable, false),
            (Outcome::Command("flatpak update".into()), false),
        ] {
            let mut s = pending(false);
            settle_pending(&mut s, &outcome);
            assert_eq!(s.pending.is_some(), kept, "{outcome:?}");
            let reboot = s.pending.as_ref().is_some_and(|p| p.reboot);
            assert_eq!(reboot, outcome == Outcome::RestartComputer, "{outcome:?}");
        }
    }

    /// Later and the switch leave a recorded install alone.
    #[test]
    fn the_fields_travel_together() {
        let mut s = pending(false);
        s.later = Some("1.1.0".into());
        s.check = false;
        let back: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}
