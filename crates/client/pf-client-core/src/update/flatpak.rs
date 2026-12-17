//! A Flatpak's update from inside its sandbox, through the Flatpak portal
//! (`org.freedesktop.portal.Flatpak`, flatpak 1.5 and later; flatpak's `portal/flatpak-portal.c`).
//!
//! `CreateUpdateMonitor`, then `Update`, installs this app's newest commit in the scope it is
//! installed in, and `Progress` signals report it. The desktop asks the person once and keeps the
//! answer: a Deny stays (`AccessDenied`). The portal refuses a version that adds permissions
//! (`NotSupported`). Every refusal shows the command. `Spawn` with [`SPAWN_LATEST`] starts the
//! newest installed commit.

use super::Outcome;
use std::collections::HashMap;
use std::io::Read;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{Fd, OwnedObjectPath, OwnedValue, Value};

const DEST: &str = "org.freedesktop.portal.Flatpak";
const PATH: &str = "/org/freedesktop/portal/Flatpak";
const PORTAL: &str = "org.freedesktop.portal.Flatpak";
const MONITOR: &str = "org.freedesktop.portal.Flatpak.UpdateMonitor";

/// `FLATPAK_SPAWN_FLAGS_LATEST_VERSION`: run the newest installed commit, not the running one.
const SPAWN_LATEST: u32 = 2;

/// `Progress` status values; 3 is a failure.
const RUNNING: u32 = 0;
const EMPTY: u32 = 1;
const DONE: u32 = 2;
const FAILED: u32 = 3;

/// The longest the portal may stay silent. It reports every step of a download, so a slow one
/// keeps the wait alive; the first report waits for the person to answer the prompt.
const SILENCE: Duration = Duration::from_secs(10 * 60);

/// The longest a spawned `cat` may take to answer.
const PROBE_WAIT: Duration = Duration::from_secs(20);

/// One `Progress` signal, or a failed call as [`FAILED`] with its D-Bus error name.
#[derive(Debug, Default, PartialEq)]
struct Progress {
    status: u32,
    op: u32,
    n_ops: u32,
    progress: u32,
    error: String,
    message: String,
}

/// Install this app's update. Blocking. `command` is what a refusal shows.
pub(super) fn update(command: &str, progress: &dyn Fn(u64, Option<u64>)) -> Outcome {
    let answer = run(command, progress).unwrap_or_else(|e| {
        let (error, message) = match &e {
            zbus::Error::MethodError(name, text, _) => {
                (name.to_string(), text.clone().unwrap_or_default())
            }
            other => (String::new(), other.to_string()),
        };
        let failed = Progress {
            status: FAILED,
            error,
            message,
            ..Progress::default()
        };
        outcome(&failed, command, || false)
    });
    answer.unwrap_or_else(|| Outcome::Failed {
        detail: "the portal ended the update without a result".into(),
        log: None,
    })
}

fn run(command: &str, progress: &dyn Fn(u64, Option<u64>)) -> zbus::Result<Option<Outcome>> {
    let conn = Connection::session()?;
    let handle: OwnedObjectPath = conn
        .call_method(
            Some(DEST),
            PATH,
            Some(PORTAL),
            "CreateUpdateMonitor",
            &(HashMap::<&str, Value>::new(),),
        )?
        .body()
        .deserialize()?;
    let monitor = Proxy::new(&conn, DEST, handle.into_inner(), MONITOR)?;
    // Subscribed before `Update`, whose first report can follow the call at once.
    let signals = monitor.receive_signal("Progress")?;
    monitor.call_method("Update", &("", HashMap::<&str, Value>::new()))?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for msg in signals {
            let report = parse(&msg);
            let last = report.status != RUNNING;
            if tx.send(report).is_err() || last {
                break;
            }
        }
    });
    let answer = loop {
        match rx.recv_timeout(SILENCE) {
            Ok(report) => {
                if report.n_ops > 0 {
                    let done = report.op * 100 + report.progress.min(100);
                    progress(u64::from(done), Some(u64::from(report.n_ops) * 100));
                }
                if let Some(o) = outcome(&report, command, || newer_on_disk(&conn)) {
                    break Some(o);
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                break Some(Outcome::Failed {
                    detail: format!(
                        "the portal reported nothing for {} minutes",
                        SILENCE.as_secs() / 60
                    ),
                    log: None,
                })
            }
            Err(RecvTimeoutError::Disconnected) => break None,
        }
    };
    // `Close` cancels an install still running. Closing the connection ends the reader thread.
    let _ = monitor.call_method("Close", &());
    let _ = conn.close();
    Ok(answer)
}

fn parse(msg: &zbus::Message) -> Progress {
    let Ok(info) = msg.body().deserialize::<HashMap<String, OwnedValue>>() else {
        return Progress {
            status: FAILED,
            message: "the portal sent an unreadable progress report".into(),
            ..Progress::default()
        };
    };
    let number = |key| {
        info.get(key)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0)
    };
    let text = |key| {
        info.get(key)
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or_default()
            .to_string()
    };
    Progress {
        status: number("status"),
        op: number("op"),
        n_ops: number("n_ops"),
        progress: number("progress"),
        error: text("error"),
        message: text("error_message"),
    }
}

/// What a portal answer means for the app, `None` while the update runs. An empty update is one
/// installed before when `newer_on_disk`, else one this app's remote does not carry yet.
fn outcome(
    report: &Progress,
    command: &str,
    newer_on_disk: impl FnOnce() -> bool,
) -> Option<Outcome> {
    Some(match report.status {
        RUNNING => return None,
        DONE => Outcome::Restart,
        EMPTY if newer_on_disk() => Outcome::AlreadyInstalled,
        EMPTY => Outcome::NotYetAvailable,
        _ => match report.error.as_str() {
            // A Deny, a version that asks for new permissions, a desktop without the Access
            // portal, or a flatpak older than the update monitor.
            "org.freedesktop.DBus.Error.AccessDenied"
            | "org.freedesktop.DBus.Error.NotSupported"
            | "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.UnknownMethod"
            | "org.freedesktop.DBus.Error.UnknownInterface"
            | "org.freedesktop.DBus.Error.UnknownObject" => Outcome::Command(command.to_string()),
            name => Outcome::Failed {
                detail: match report.message.as_str() {
                    "" => name.to_string(),
                    message => message.to_string(),
                },
                log: None,
            },
        },
    })
}

/// Whether the newest installed commit is not the running one: a spawned `cat` reads the newest
/// commit's `/.flatpak-info`. Any doubt answers no.
fn newer_on_disk(conn: &Connection) -> bool {
    let ours = std::fs::read_to_string("/.flatpak-info").unwrap_or_default();
    let Some(running) = app_commit(&ours) else {
        return false;
    };
    let Ok((mut reader, writer)) = UnixStream::pair() else {
        return false;
    };
    if spawn(conn, &["cat", "/.flatpak-info"], Some(&writer)).is_err() {
        return false;
    }
    // The child holds the only other end now, so its exit ends the read.
    drop(writer);
    let _ = reader.set_read_timeout(Some(PROBE_WAIT));
    let mut newest = Vec::new();
    let _ = reader.read_to_end(&mut newest);
    app_commit(&String::from_utf8_lossy(&newest)).is_some_and(|commit| commit != running)
}

/// The `[Instance]` commit in a `/.flatpak-info`.
fn app_commit(info: &str) -> Option<&str> {
    info.lines()
        .find_map(|line| line.strip_prefix("app-commit="))
        .map(str::trim)
        .filter(|commit| !commit.is_empty())
}

/// `Spawn` this app's newest installed commit running `argv`, `stdout` as its fd 1. An empty
/// `argv[0]` runs the app's own command.
fn spawn(conn: &Connection, argv: &[&str], stdout: Option<&UnixStream>) -> zbus::Result<()> {
    // Byte strings with a closing NUL; an empty working directory keeps flatpak's default.
    let cwd = vec![0u8];
    let argv: Vec<Vec<u8>> = argv
        .iter()
        .map(|a| [a.as_bytes(), b"\0"].concat())
        .collect();
    let fds: HashMap<u32, Fd> = stdout.map(|s| (1, Fd::from(s))).into_iter().collect();
    let envs = HashMap::<&str, &str>::new();
    let options = HashMap::<&str, Value>::new();
    conn.call_method(
        Some(DEST),
        PATH,
        Some(PORTAL),
        "Spawn",
        &(cwd, argv, fds, envs, SPAWN_LATEST, options),
    )?;
    Ok(())
}

/// Start `argv` from the newest installed commit of this app, then end this process so the new
/// one owns the app's bus name. Returns only on failure.
pub(super) fn restart(argv: &[String]) -> std::io::Error {
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    match Connection::session().and_then(|conn| spawn(&conn, &argv, None)) {
        Ok(()) => std::process::exit(0),
        Err(e) => std::io::Error::other(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(error: &str, message: &str) -> Progress {
        Progress {
            status: FAILED,
            error: error.into(),
            message: message.into(),
            ..Progress::default()
        }
    }

    /// Each final status and error name the portal sends, and what the app shows for it.
    #[test]
    fn each_portal_answer_has_its_outcome() {
        let cmd = "flatpak update --user io.unom.punktfunk";
        let at = |status| Progress {
            status,
            ..Progress::default()
        };
        assert_eq!(outcome(&at(RUNNING), cmd, || true), None);
        assert_eq!(outcome(&at(DONE), cmd, || false), Some(Outcome::Restart));
        assert_eq!(
            outcome(&at(EMPTY), cmd, || true),
            Some(Outcome::AlreadyInstalled)
        );
        assert_eq!(
            outcome(&at(EMPTY), cmd, || false),
            Some(Outcome::NotYetAvailable)
        );
        for refusal in [
            "org.freedesktop.DBus.Error.AccessDenied",
            "org.freedesktop.DBus.Error.NotSupported",
            "org.freedesktop.DBus.Error.ServiceUnknown",
            "org.freedesktop.DBus.Error.UnknownMethod",
        ] {
            assert_eq!(
                outcome(&failed(refusal, "no"), cmd, || false),
                Some(Outcome::Command(cmd.into())),
                "{refusal}"
            );
        }
        assert_eq!(
            outcome(
                &failed("org.freedesktop.DBus.Error.Failed", "Couldn't connect"),
                cmd,
                || false
            ),
            Some(Outcome::Failed {
                detail: "Couldn't connect".into(),
                log: None
            })
        );
        assert_eq!(
            outcome(
                &failed("org.freedesktop.Flatpak.Error.Aborted", ""),
                cmd,
                || false
            ),
            Some(Outcome::Failed {
                detail: "org.freedesktop.Flatpak.Error.Aborted".into(),
                log: None
            })
        );
    }

    /// A Progress signal as the portal builds it: an `a{sv}` of `u` and `s` values.
    #[test]
    fn a_progress_signal_parses() {
        let info: HashMap<&str, Value> = HashMap::from([
            ("status", Value::from(FAILED)),
            ("op", Value::from(1u32)),
            ("n_ops", Value::from(2u32)),
            ("progress", Value::from(40u32)),
            (
                "error",
                Value::from("org.freedesktop.DBus.Error.NotSupported"),
            ),
            ("error_message", Value::from("new permissions")),
        ]);
        let msg = zbus::Message::signal(
            "/org/freedesktop/portal/Flatpak/update_monitor/x",
            MONITOR,
            "Progress",
        )
        .unwrap()
        .build(&(info,))
        .unwrap();
        assert_eq!(
            parse(&msg),
            Progress {
                status: FAILED,
                op: 1,
                n_ops: 2,
                progress: 40,
                error: "org.freedesktop.DBus.Error.NotSupported".into(),
                message: "new permissions".into(),
            }
        );
    }

    #[test]
    fn the_running_commit_comes_from_the_instance_group() {
        let info = "[Application]\nname=io.unom.punktfunk\n\n[Instance]\napp-commit=abc123\n";
        assert_eq!(app_commit(info), Some("abc123"));
        assert_eq!(app_commit("[Instance]\napp-commit=\n"), None);
    }
}
