//! A launch on a seat waits for a title that isn't installed. A seat runs none of the box's
//! plugins, so its host says `downloads.changed` with `wanted` ([`crate::library::downloads`]).
//! The box asks the plugin that lists the title, which runs here on Windows and in the owner's
//! host on Linux, and repeats that plugin's reports to the seat until the download ends.
//!
//! The seat names a library id and nothing else. The box looks the title up in its own library,
//! so a seat can only ask for what the box lists, as a device that may launch can.

use super::hosts::{Answer, Forwarded};
use crate::library::downloads::{self, Refusal, SILENCE};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often the box looks at the plugin's last report. A plugin reports at most once a second.
const LOOK: Duration = Duration::from_secs(1);

/// Titles followed at once, each on a thread. Past them a seat's launch gives up after
/// [`SILENCE`].
const FOLLOWED: usize = 8;

/// The seat and the title of every download followed now.
static FOLLOWING: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());

/// Downloads `app` for a launch that waits on `seat`, on a thread of its own. Nothing to do
/// while the same seat's last ask for it is followed.
pub(super) fn follow(seat: pf_seats::Seat, app: String) {
    let key = (seat.id.as_str().to_string(), app.clone());
    {
        let mut following = following();
        if following.len() >= FOLLOWED || !following.insert(key.clone()) {
            tracing::debug!(seat = %seat.name, app = %app, "seat's download not followed");
            return;
        }
    }
    let done = key.clone();
    let spawned = std::thread::Builder::new()
        .name("seat-install".into())
        .spawn(move || {
            download(&seat, &app);
            following().remove(&done);
        });
    if spawned.is_err() {
        following().remove(&key);
    }
}

fn following() -> std::sync::MutexGuard<'static, BTreeSet<(String, String)>> {
    FOLLOWING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Asks for `app` and repeats its row to `seat` until it ends.
fn download(seat: &pf_seats::Seat, app: &str) {
    let Some(entry) = crate::library::entry_for_library_id(app) else {
        return;
    };
    let (Some(provider), Some(external)) = (entry.provider.as_deref(), &entry.external_id) else {
        return;
    };
    let tell = |row: &Value| {
        if row["state"] == "done" && cfg!(target_os = "linux") {
            // The seat reads the box's copy of the library, which now has the title installed.
            super::events::sync_library();
        }
        let call = Forwarded {
            method: "PUT".into(),
            content_type: Some("application/json".into()),
            body: report(external, row).to_string().into_bytes(),
            ..Forwarded::get(format!("library/provider/{provider}/downloads"))
        };
        matches!(super::forward(seat, call), Some(Answer::Reply(200, ..)))
    };
    tracing::info!(seat = %seat.name, app = %app, "downloading a title for a launch on a seat");
    match ask(&entry, app) {
        Ok(()) => repeat(LOOK, SILENCE, || row(app), tell),
        Err(ended) => {
            tell(&ended);
        }
    }
}

/// Repeats each change of `row` through `tell` until the download ends or pauses. A row that
/// doesn't change is a silent plugin: it isn't repeated, so the seat's own [`SILENCE`] runs out
/// as it would on the box, and after `silence` this ends too. A `tell` that fails is tried again.
fn repeat(
    look: Duration,
    silence: Duration,
    row: impl Fn() -> Option<Value>,
    tell: impl Fn(&Value) -> bool,
) {
    let (mut told, mut at) = (None, Instant::now());
    while at.elapsed() < silence {
        if let Some(row) = row().filter(|r| told.as_ref() != Some(&r["updated_at"])) {
            let live = matches!(
                row["state"].as_str(),
                Some("queued" | "downloading" | "installing")
            );
            if tell(&row) {
                if !live {
                    return;
                }
                (told, at) = (Some(row["updated_at"].clone()), Instant::now());
            }
        }
        std::thread::sleep(look);
    }
}

/// `row` as the plugin's own report of the title it calls `external`.
fn report(external: &str, row: &Value) -> Value {
    json!({"downloads": [{
        "external_id": external,
        "state": row["state"],
        "done_bytes": row["done_bytes"].as_u64().unwrap_or(0),
        "total_bytes": row["total_bytes"],
        "phase": row["phase"],
        "error": row["error"],
    }]})
}

/// Asks the plugin that lists `entry` for its files. `Err` is the row a seat hears when nothing
/// downloads: `done` where they are there already, else `failed` with the plugin's reason.
fn ask(entry: &crate::library::CustomEntry, app: &str) -> Result<(), Value> {
    let failed = |why: Option<String>| json!({"state": "failed", "error": why});
    if cfg!(windows) {
        let missing = entry.install.as_ref().is_some_and(|i| i.missing());
        if !missing && !downloads::pending(app) {
            return Err(json!({"state": "done"}));
        }
        let provider = entry.provider.as_deref().unwrap_or_default();
        let external = entry.external_id.as_deref().unwrap_or_default();
        return downloads::start(provider, app, external, &entry.title, None).map_err(|r| {
            tracing::warn!(app = %app, refusal = ?r, "a seat's download did not start");
            failed(match r {
                Refusal::Said(why) => Some(why),
                _ => None,
            })
        });
    }
    let call = Forwarded {
        method: "POST".into(),
        ..Forwarded::get(format!("library/install/{}", segment(app)))
    };
    match owner(call) {
        Some(Answer::Reply(202, ..)) => Ok(()),
        Some(Answer::Reply(status, _, body)) => {
            tracing::warn!(app = %app, status, "a seat's download did not start");
            Err(refused(&body))
        }
        _ => Err(failed(None)),
    }
}

/// What a seat hears for the owner's host's refusal `body`. A refusal with a code is the host's
/// own; one without is the plugin's sentence.
fn refused(body: &[u8]) -> Value {
    let said: Value = serde_json::from_slice(body).unwrap_or_default();
    match said["code"].as_str() {
        Some("title_already_installed") => json!({"state": "done"}),
        Some(_) => json!({"state": "failed"}),
        None => json!({"state": "failed", "error": said["error"]}),
    }
}

/// `app`'s download on the host with the plugins, as `GET /downloads` lists it.
fn row(app: &str) -> Option<Value> {
    if cfg!(windows) {
        return serde_json::to_value(downloads::get(app)?).ok();
    }
    let body = owner(Forwarded::get("downloads".into()))?.ok_body()?;
    let rows: Vec<Value> = serde_json::from_slice(&body).ok()?;
    rows.into_iter().find(|r| r["app_id"] == app)
}

/// `call` on the owner's host while it runs.
fn owner(call: Forwarded) -> Option<Answer> {
    let ledger = super::ledger();
    let owner = ledger.owner().ok()??;
    let running = owner.runtime.state == pf_seats::RuntimeState::Running;
    running.then(|| super::forward(owner, call)).flatten()
}

/// `id` as one path segment.
fn segment(id: &str) -> String {
    let encoded: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
    encoded.replace('+', "%20")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// The seat hears each report once and the end, and a plugin that falls silent is not kept
    /// alive by repeats of its last word.
    #[test]
    fn a_seat_hears_every_report_until_the_download_ends() {
        let at = |n: u64, state: &str| json!({"updated_at": n, "state": state, "done_bytes": n});
        let play = |script: Vec<Value>, answers: Vec<bool>| {
            let (script, answers) = (RefCell::new(script), RefCell::new(answers));
            let told = RefCell::new(Vec::new());
            let next = || {
                let mut script = script.borrow_mut();
                match script.len() {
                    1 => script.first().cloned(),
                    _ => Some(script.remove(0)),
                }
            };
            let tell = |row: &Value| {
                told.borrow_mut().push(row["done_bytes"].as_u64().unwrap());
                answers.borrow_mut().pop().unwrap_or(true)
            };
            let look = Duration::from_millis(1);
            repeat(look, Duration::from_millis(100), next, tell);
            told.into_inner()
        };
        let loading = at(2, "downloading");
        let run = vec![at(1, "queued"), loading.clone(), loading, at(3, "done")];
        assert_eq!(play(run, vec![]), [1, 2, 3]);
        assert_eq!(play(vec![at(1, "paused")], vec![]), [1]);
        assert_eq!(play(vec![at(1, "downloading")], vec![]), [1], "silent");
        assert_eq!(play(vec![at(1, "done")], vec![false]), [1, 1], "again");
    }

    /// The seat's host reads what the box sends as a plugin's report.
    #[test]
    fn a_repeated_row_reads_as_the_plugin_s_report() {
        let row = json!({"app_id": "epic:quail", "state": "failed", "done_bytes": 7,
            "total_bytes": 9, "error": "No room."});
        let body = report("quail", &row);
        let read: downloads::DownloadReport =
            serde_json::from_value(body["downloads"][0].clone()).unwrap();
        assert_eq!(read.external_id, "quail");
        assert_eq!(read.state, downloads::DownloadState::Failed);
        assert_eq!((read.done_bytes, read.total_bytes), (7, Some(9)));
        assert_eq!(read.error.as_deref(), Some("No room."));
        let ended = report(
            "quail",
            &refused(br#"{"error":"x","code":"title_already_installed"}"#),
        );
        let read: downloads::DownloadReport =
            serde_json::from_value(ended["downloads"][0].clone()).unwrap();
        assert_eq!(read.state, downloads::DownloadState::Done);
        assert_eq!(refused(br#"{"error":"No room."}"#)["error"], "No room.");
        let coded = refused(br#"{"error":"A plugin can't.","code":"plugin_cannot_install"}"#);
        assert_eq!(coded["error"], Value::Null);
    }

    #[test]
    fn a_library_id_stays_one_path_segment() {
        assert_eq!(segment("steam:570"), "steam%3A570");
        assert_eq!(segment("a/../b c?d"), "a%2F..%2Fb%20c%3Fd");
    }
}
