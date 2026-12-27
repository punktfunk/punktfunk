//! What a managed session's Steam does between its launch and its first paint, read from Steam's
//! bootstrap log: starting, downloading an update, installing it. Steam's updater draws nothing,
//! so the log is the only sign. Its status lines are in Steam's language; the debug lines read
//! here and a download's two numbers are not.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use punktfunk_core::quic::{StartStage, StartStatus};

use crate::StartReport;

/// Steam's start to its first paint: about twice the slowest start seen (32 s, on a busy box).
const STEAM_START: Duration = Duration::from_secs(60);
/// An update whose log stays silent this long has stalled. Unpacking writes no line for minutes
/// (109 s seen).
const UPDATE_QUIET: Duration = Duration::from_secs(180);
/// Past this the watch ends whatever the log says.
const WATCH_MAX: Duration = Duration::from_secs(20 * 60);
const POLL: Duration = Duration::from_millis(250);

/// One managed launch's Steam, from just before the launch. Dropping the last `Arc` ends the
/// watch thread.
pub(super) struct SteamStart {
    state: Mutex<State>,
    report: Option<StartReport>,
}

#[derive(Clone, Copy)]
struct State {
    /// The last stage reported; `None` until Steam starts.
    said: Option<StartStatus>,
    /// When Steam last started: the launch, or the restart after an update.
    since: Instant,
    /// When the log last grew.
    heard: Instant,
    born: Instant,
}

impl SteamStart {
    /// Watch the bootstrap log from its current end, reporting each change to `report`.
    pub(super) fn watch(report: Option<StartReport>) -> Arc<Self> {
        let now = Instant::now();
        let me = Arc::new(SteamStart {
            state: Mutex::new(State {
                said: None,
                since: now,
                heard: now,
                born: now,
            }),
            report,
        });
        if let Some(path) = bootstrap_log() {
            let end = std::fs::metadata(&path).map_or(0, |m| m.len());
            let weak = Arc::downgrade(&me);
            let spawned = std::thread::Builder::new()
                .name("steam-start-watch".into())
                .spawn(move || read_log(&weak, &path, end));
            if let Err(e) = spawned {
                tracing::debug!(error = %e, "Steam's bootstrap log is not watched");
            }
        }
        me
    }

    /// The session's node is up: Steam is starting, unless the log already said more.
    pub(super) fn launched(&self) {
        let mut s = self.lock();
        s.since = Instant::now();
        if s.said.is_none() {
            self.say(
                &mut s,
                StartStatus {
                    stage: StartStage::StartingSteam,
                    percent: None,
                },
            );
        }
    }

    /// How much longer Steam may paint nothing: the rest of [`STEAM_START`], or as long as an
    /// update's log keeps moving.
    pub(super) fn first_frame_wait(&self) -> Option<Duration> {
        let s = *self.lock();
        match s.said.map(|said| said.stage) {
            Some(StartStage::UpdatingSteam | StartStage::InstallingSteamUpdate) => {
                (s.heard.elapsed() < UPDATE_QUIET).then_some(STEAM_START)
            }
            _ => STEAM_START.checked_sub(s.since.elapsed()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn take(&self, line: &str) {
        let mut s = self.lock();
        s.heard = Instant::now();
        let Some(status) = status_of(line) else {
            return;
        };
        if status.stage == StartStage::StartingSteam {
            s.since = Instant::now();
        }
        self.say(&mut s, status);
    }

    fn say(&self, s: &mut State, status: StartStatus) {
        if s.said == Some(status) {
            return;
        }
        s.said = Some(status);
        if let Some(report) = &self.report {
            report(status);
        }
    }

    /// Nothing more to say: Steam has had its start, or an update went quiet.
    fn done(&self) -> bool {
        let s = *self.lock();
        let updating = matches!(
            s.said.map(|said| said.stage),
            Some(StartStage::UpdatingSteam | StartStage::InstallingSteamUpdate)
        );
        s.born.elapsed() > WATCH_MAX
            || if updating {
                s.heard.elapsed() > UPDATE_QUIET
            } else {
                s.said.is_some() && s.since.elapsed() > STEAM_START
            }
    }
}

/// Steam's bootstrap log for the user the host runs as.
fn bootstrap_log() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    [".steam/root", ".local/share/Steam"]
        .iter()
        .map(|root| home.join(root).join("logs/bootstrap_log.txt"))
        .find(|p| p.exists())
}

/// Feed each line Steam appends after `offset` to `watch` until it is dropped or done.
fn read_log(watch: &Weak<SteamStart>, path: &std::path::Path, mut offset: u64) {
    let mut partial = Vec::new();
    loop {
        std::thread::sleep(POLL);
        let Some(me) = watch.upgrade() else {
            return;
        };
        if me.done() {
            return;
        }
        let Ok(mut file) = std::fs::File::open(path) else {
            continue;
        };
        let len = file.metadata().map_or(0, |m| m.len());
        if len < offset {
            // Steam started a new log.
            (offset, partial) = (0, Vec::new());
        }
        if len == offset || file.seek(SeekFrom::Start(offset)).is_err() {
            continue;
        }
        let Ok(n) = file.take(len - offset).read_to_end(&mut partial) else {
            continue;
        };
        offset += n as u64;
        while let Some(end) = partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = partial.drain(..=end).collect();
            me.take(&String::from_utf8_lossy(&line));
        }
    }
}

/// What one line of the bootstrap log says about Steam's start, if anything.
fn status_of(line: &str) -> Option<StartStatus> {
    let msg = line.split_once("] ").map_or(line, |(_, m)| m).trim();
    let at = |stage, percent| Some(StartStatus { stage, percent });
    if msg.starts_with("Startup - updater built") {
        return at(StartStage::StartingSteam, None);
    }
    if msg.starts_with("uninstalled manifest found") || msg.starts_with("Found pending update") {
        return at(StartStage::InstallingSteamUpdate, None);
    }
    if msg.starts_with("BVerifyInstalledFiles:") || msg.starts_with("Add pending download") {
        return at(StartStage::UpdatingSteam, None);
    }
    download_percent(msg).and_then(|p| at(StartStage::UpdatingSteam, Some(p)))
}

/// A download line's progress: the last parenthesis holds two numbers, done and whole, in
/// Steam's language (`(433,154 von 482,696 KB)`).
fn download_percent(msg: &str) -> Option<u8> {
    let inner = msg.rsplit_once('(')?.1.split_once(')')?.0;
    // Digits and the separators a thousands group takes; anything else ends a number.
    let in_number =
        |c: char| c.is_ascii_digit() || matches!(c, ',' | '.' | ' ' | '\'' | '\u{a0}' | '\u{202f}');
    let numbers: Vec<u64> = inner
        .split(|c| !in_number(c))
        .filter_map(|run| {
            let digits: String = run.chars().filter(char::is_ascii_digit).collect();
            (!digits.is_empty() && digits.len() <= 15).then(|| digits.parse().ok())?
        })
        .collect();
    let [done, whole] = numbers[..] else {
        return None;
    };
    (whole > 0 && done <= whole).then(|| (done * 100 / whole) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(line: &str) -> Option<(StartStage, Option<u8>)> {
        status_of(line).map(|s| (s.stage, s.percent))
    }

    /// Lines from real updates on a German Steam.
    #[test]
    fn an_update_reads_as_updating_then_installing_then_starting() {
        use StartStage::*;
        let lines = [
            ("[2026-11-14 00:37:52] Startup - updater built Oct 21 2026 21:09:45", Some((StartingSteam, None))),
            ("[2026-11-14 00:37:53] Installation wird überprüft …", None),
            ("[2026-11-14 00:37:53] BVerifyInstalledFiles: linux64/steamclient.so is 47709360 bytes, expected 51069264", Some((UpdatingSteam, None))),
            ("[2026-11-14 00:35:27] Update wird heruntergeladen (433,154 von 482,696 KB) …", Some((UpdatingSteam, Some(89)))),
            ("[2026-11-14 00:35:48] Download ist abgeschlossen.", None),
            ("[2026-11-14 00:35:48] uninstalled manifest found in /home/u/.local/share/Steam/package/steam_client_steamdeck_stable_ubuntu12 (1).", Some((InstallingSteamUpdate, None))),
            ("[2026-11-14 00:35:48] Found pending update", Some((InstallingSteamUpdate, None))),
            ("[2026-11-14 00:37:43] Shutdown", None),
            ("[2026-11-14 00:37:53] Downloaded new manifest: /steam_client_steamdeck_stable_steamrt64 version 1794536281, installed version 1794536281, existing pending version 0", None),
        ];
        for (line, want) in lines {
            assert_eq!(stage(line), want, "{line}");
        }
    }

    #[test]
    fn a_download_line_reads_in_any_language() {
        assert_eq!(
            download_percent("Downloading update (100 of 400 KB)..."),
            Some(25)
        );
        assert_eq!(
            download_percent("Téléchargement (241\u{202f}348 sur 482\u{202f}696 Ko)…"),
            Some(50)
        );
        assert_eq!(
            download_percent("Update wird heruntergeladen (482,696 von 482,696 KB) …"),
            Some(100)
        );
        // One number, or a done past the whole, is no progress.
        assert_eq!(
            download_percent("manifest found in /package/steam_client (1)."),
            None
        );
        assert_eq!(download_percent("(9 of 3 KB)"), None);
    }

    #[test]
    fn an_update_keeps_the_wait_open_and_a_start_lets_it_run_out() {
        let start = SteamStart::watch(None);
        assert_eq!(
            start.first_frame_wait().map(|w| w <= STEAM_START),
            Some(true)
        );
        start.take("[x] Add pending download: bins_steamrt64.zip");
        assert_eq!(start.first_frame_wait(), Some(STEAM_START));
        start.lock().since = Instant::now() - 2 * STEAM_START;
        start.take("[x] Found pending update");
        assert_eq!(start.first_frame_wait(), Some(STEAM_START));
        start.lock().heard = Instant::now() - 2 * UPDATE_QUIET;
        assert_eq!(start.first_frame_wait(), None);
        start.take("[x] Startup - updater built Nov 13 2026 02:01:47");
        assert!(start
            .first_frame_wait()
            .is_some_and(|w| w > STEAM_START - Duration::from_secs(1)));
    }
}
