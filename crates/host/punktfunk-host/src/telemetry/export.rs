//! The zip of `GET /diagnostics/export`: what this host knows about one finished session, or
//! about itself, in one file to attach to a bug report.
//!
//! Every text goes in first, a log cut to its newest [`TEXT_MAX`] bytes. The bitrate records
//! take the room left under [`ZIP_MAX`], the newest first. `about.txt` says what was cut and
//! what could not be read.
//!
//! A log names devices, addresses and games, and holds what hooks and plugins print. A pairing
//! PIN's line is left out ([`without_pin`]). No credential file goes in, and neither do the
//! hooks, whose commands can hold one.

use super::client_logs::ClientLogStore;
use super::stats_recorder::StatsRecorder;
use crate::events::SessionSummary;
use punktfunk_core::time::utc_rfc3339;
use std::io::{Cursor, Read, Result, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

/// improve unom and Discord take a file of 10 MB. A box with seats adds its own log, the devices'
/// and the seats' to the zip.
const ZIP_MAX: usize = 9_000_000;

/// Newest bytes of one log.
const TEXT_MAX: u64 = 4 << 20;

/// Most bytes of an unpacked `session.json`.
const SESSION_MAX: u64 = 1 << 20;

/// Log files and device logs, each, that go in.
const FILES_MAX: usize = 10;

/// Longest wait for one of the system's own log readers.
const READER_WAIT: Duration = Duration::from_secs(10);

/// Before a session's start and after its end, for its bring-up and its teardown.
const AROUND_S: i64 = 60;

const DAY_S: i64 = 86_400;

/// The session a report is about. `None` is the whole host.
pub(crate) type Of<'a> = Option<&'a SessionSummary>;

/// The unix seconds a report covers: the session and a minute around it, or the last day.
fn span(of: Of) -> (i64, i64) {
    match of {
        Some(s) => {
            let end = s.started_unix + s.duration_s as i64;
            (s.started_unix - AROUND_S, end + AROUND_S)
        }
        None => {
            let now = crate::clock::unix_secs();
            (now - DAY_S, now)
        }
    }
}

/// A zip in the making.
pub(crate) struct Export {
    zip: ZipWriter<Cursor<Vec<u8>>>,
    notes: Vec<String>,
}

impl Export {
    pub(crate) fn new() -> Export {
        Export {
            zip: ZipWriter::new(Cursor::default()),
            notes: Vec::new(),
        }
    }

    /// Goes on with a zip another host finished.
    pub(crate) fn reopen(zip: Vec<u8>) -> Result<Export> {
        Ok(Export {
            zip: ZipWriter::new_append(Cursor::new(zip))?,
            notes: Vec::new(),
        })
    }

    pub(crate) fn add(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        self.zip.start_file(name, SimpleFileOptions::default())?;
        self.zip.write_all(bytes)
    }

    /// What was `read`, or a note why it wasn't: one lost file never costs the rest.
    fn add_read<E: std::fmt::Display>(
        &mut self,
        name: &str,
        read: std::result::Result<Vec<u8>, E>,
    ) -> Result<()> {
        match read {
            Ok(bytes) => self.add(name, &bytes),
            Err(why) => {
                self.notes.push(format!("{name}: {why}"));
                Ok(())
            }
        }
    }

    /// What the devices sent: since the session began by its own device, else the newest.
    pub(crate) fn add_client_logs(&mut self, logs: &ClientLogStore, of: Of) -> Result<()> {
        let mut sent = logs.list();
        if let Some(s) = of {
            let since_ms = s.started_unix.max(0) as u64 * 1000;
            sent.retain(|b| {
                b.received_ms >= since_ms && b.fingerprint_prefix.starts_with(&s.client)
            });
        }
        for bundle in sent.iter().take(FILES_MAX) {
            let name = format!("device-logs/{}.log", bundle.id);
            self.add_read(&name, logs.load(&bundle.id))?;
        }
        Ok(())
    }

    /// The bitrate records, as many bytes of them as fit under [`ZIP_MAX`].
    fn add_records(mut self, files: &[PathBuf]) -> Result<Export> {
        let notes = std::mem::take(&mut self.notes);
        let zip = self.finish()?;
        // A record deflates to a third of its size or less.
        let mut room = ZIP_MAX.saturating_sub(zip.len()) * 5 / 2;
        let mut export = Export::reopen(zip)?;
        export.notes = notes;
        for (i, path) in files.iter().enumerate() {
            if room < 1 << 16 {
                let left = files.len() - i;
                export
                    .notes
                    .push(format!("bitrate: no room for {left} older files"));
                break;
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let name = format!("bitrate/{name}");
            let part = std::fs::read(path).map(|whole| {
                let part = punktfunk_core::abr::record::newest(&whole, room);
                if part.len() < whole.len() {
                    let (part, whole) = (part.len(), whole.len());
                    let note = format!("{name}: the newest {part} of {whole} bytes");
                    export.notes.push(note);
                }
                room = room.saturating_sub(part.len());
                part
            });
            export.add_read(&name, part)?;
        }
        Ok(export)
    }

    pub(crate) fn finish(self) -> Result<Vec<u8>> {
        Ok(self.zip.finish()?.into_inner())
    }
}

/// The session a finished export is about, from its own `session.json`. The zip can be from a
/// seat's host, which its player controls: no more than [`SESSION_MAX`] is unpacked.
pub(crate) fn session_of(zip: &[u8]) -> Option<SessionSummary> {
    let mut zip = ZipArchive::new(Cursor::new(zip)).ok()?;
    serde_json::from_reader(zip.by_name("session.json").ok()?.take(SESSION_MAX)).ok()
}

/// The newest whole lines of a log, up to `max` bytes, without a pairing PIN.
fn newest_lines(path: &Path, max: u64) -> Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    let from = file.metadata()?.len().saturating_sub(max);
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes)?;
    if from > 0 {
        let first = bytes.iter().position(|b| *b == b'\n');
        bytes.drain(..first.map_or(bytes.len(), |end| end + 1));
    }
    Ok(without_pin(&bytes))
}

/// `log` without the lines a host armed from the command line prints its PIN on: that PIN pairs
/// a device until the host stops.
fn without_pin(log: &[u8]) -> Vec<u8> {
    let mark = crate::native::PIN_MARK.as_bytes();
    log.split_inclusive(|b| *b == b'\n')
        .filter(|line| !line.windows(mark.len()).any(|w| w == mark))
        .flatten()
        .copied()
        .collect()
}

/// The host's log files, `<config>/logs/*.log` and their `.old`: the last written ones.
fn log_files(dir: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut files: Vec<_> = files
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .filter(|f| {
            let name = f.file_name().to_string_lossy().into_owned();
            name.ends_with(".log") || name.ends_with(".log.old")
        })
        .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
        .collect();
    files.sort();
    files
        .into_iter()
        .rev()
        .map(|f| f.1)
        .take(FILES_MAX)
        .collect()
}

/// Gamescope's own logs, and the two `gamescope-session-plus` writes, last written since `from`.
#[cfg(target_os = "linux")]
fn gamescope_logs(from: i64) -> Vec<PathBuf> {
    let mut logs = pf_vdisplay::gamescope_logs();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        logs.push(home.join(".gamescope-stdout.log"));
        logs.push(home.join(".gamescope-stderr.log"));
    }
    let from = std::time::UNIX_EPOCH + Duration::from_secs(from.max(0) as u64);
    logs.retain(|log| {
        let written = std::fs::metadata(log).and_then(|m| m.modified());
        written.is_ok_and(|at| at >= from)
    });
    logs
}

#[cfg(not(target_os = "linux"))]
fn gamescope_logs(_: i64) -> Vec<PathBuf> {
    Vec::new()
}

/// The system's logs a session leaves lines in, as `(file, program, arguments)`: the journal of
/// Punktfunk's units and of the desktop's that draw, capture and play sound, and the kernel's.
#[cfg(target_os = "linux")]
fn system_logs((from, to): (i64, i64)) -> Vec<(&'static str, String, Vec<String>)> {
    let read = |file, lines: u32, what: &[&str]| {
        let args = ["-q", "--no-pager", "-o", "short-iso-precise"].map(String::from);
        let span = [
            format!("--lines={lines}"),
            format!("--since=@{from}"),
            format!("--until=@{to}"),
        ];
        let what = what.iter().map(|a| a.to_string());
        let args = args.into_iter().chain(span).chain(what).collect();
        (file, "journalctl".to_string(), args)
    };
    let units = [
        "--unit=punktfunk-door*",
        "--unit=punktfunk-seat*",
        "--unit=punktfunk-web*",
        "--user-unit=punktfunk-*",
        "--user-unit=gamescope-session*",
        "--user-unit=plasma-kwin*",
        "--user-unit=org.gnome.Shell*",
        "--user-unit=wayland-wm@*",
        "--user-unit=xdg-desktop-portal*",
        "--user-unit=pipewire*",
        "--user-unit=wireplumber*",
    ];
    vec![
        read("journal.log", 20_000, &units),
        read("kernel.log", 5_000, &["_TRANSPORT=kernel"]),
    ]
}

/// Errors and warnings of the System event log, where a display driver's reset lands.
#[cfg(windows)]
fn system_logs((from, to): (i64, i64)) -> Vec<(&'static str, String, Vec<String>)> {
    let at = |unix: i64| utc_rfc3339(unix.max(0) as u64 * 1000, true);
    let query = format!(
        "/q:*[System[(Level=1 or Level=2 or Level=3) and \
         TimeCreated[@SystemTime>='{}' and @SystemTime<='{}']]]",
        at(from),
        at(to)
    );
    let args = ["qe", "System", "/f:text", "/rd:true", "/c:500", &query];
    let args = args.map(String::from).into();
    vec![(
        "system-events.log",
        crate::install::sys32("wevtutil.exe"),
        args,
    )]
}

#[cfg(target_os = "macos")]
fn system_logs(_: (i64, i64)) -> Vec<(&'static str, String, Vec<String>)> {
    Vec::new()
}

/// What each of [`system_logs`] printed, or why it printed nothing.
pub(crate) async fn read_system_logs(of: Of<'_>) -> Vec<(&'static str, Printed)> {
    let mut read = Vec::new();
    for (file, program, args) in system_logs(span(of)) {
        read.push((file, print(&program, &args).await));
    }
    read
}

type Printed = std::result::Result<Vec<u8>, String>;

async fn print(program: &str, args: &[String]) -> Printed {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let ran = tokio::time::timeout(READER_WAIT, command.output()).await;
    match ran {
        Err(_) => Err(format!("no end after {} s", READER_WAIT.as_secs())),
        Ok(Err(error)) => Err(error.to_string()),
        Ok(Ok(out)) if out.stdout.is_empty() => {
            let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(if why.is_empty() {
                "no lines".into()
            } else {
                why
            })
        }
        Ok(Ok(out)) => Ok(without_pin(&out.stdout)),
    }
}

/// The zip. `host` is what the management API answers about this host right now.
pub(crate) fn build(
    of: Of,
    host: &serde_json::Value,
    system: Vec<(&'static str, Printed)>,
    stats: &StatsRecorder,
    client_logs: &ClientLogStore,
) -> Result<Vec<u8>> {
    let mut export = Export::new();
    export.add("host.json", &serde_json::to_vec_pretty(host)?)?;
    let sessions = crate::session_status::recent();
    export.add("sessions.json", &serde_json::to_vec_pretty(&sessions)?)?;
    if let Some(s) = of {
        export.add("session.json", &serde_json::to_vec_pretty(s)?)?;
    }
    let ring = crate::log_capture::ring().text();
    export.add("host-debug.log", ring.as_bytes())?;
    let logs = pf_paths::config_dir().join("logs");
    for (folder, files) in [
        ("logs", log_files(&logs)),
        ("gamescope", gamescope_logs(span(of).0)),
    ] {
        for path in files {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let name = format!("{folder}/{}", name.trim_start_matches('.'));
            export.add_read(&name, newest_lines(&path, TEXT_MAX))?;
        }
    }
    for (file, printed) in system {
        export.add_read(file, printed)?;
    }
    export.add_client_logs(client_logs, of)?;
    for id in recordings(stats, of) {
        let capture = stats.load(&id).and_then(|c| Ok(serde_json::to_vec(&c)?));
        export.add_read(&format!("performance/{id}.json"), capture)?;
    }
    let session = of.map(|s| (s.client.as_str(), s.started_unix.max(0) as u64 * 1000));
    let mut export = export.add_records(&crate::native::abr::record_files(session))?;
    let about = about(of, &export.notes);
    export.add("about.txt", about.as_bytes())?;
    export.finish()
}

/// The performance recordings the session's device left during it, or the newest one.
fn recordings(stats: &StatsRecorder, of: Of) -> Vec<String> {
    let mut all = stats.list();
    match of {
        Some(s) => {
            let (from, to) = span(of);
            all.retain(|r| {
                let at = (r.started_unix_ms / 1000) as i64;
                r.client == s.client && (from..=to).contains(&at)
            });
        }
        None => all.truncate(1),
    }
    all.into_iter().map(|r| r.id).collect()
}

fn about(of: Of, notes: &[String]) -> String {
    let now = utc_rfc3339(crate::clock::unix_ms(), false);
    let version = env!("CARGO_PKG_VERSION");
    let what = match of {
        Some(s) => format!(
            "Session {} of {} ({}), from {} for {} s",
            s.id,
            s.client_name.as_deref().unwrap_or("a device with no name"),
            s.client,
            utc_rfc3339(s.started_unix.max(0) as u64 * 1000, false),
            s.duration_s
        ),
        None => "The host, no session picked: the last day of the system's logs".into(),
    };
    let mut out = format!(
        "Punktfunk {version} diagnostics, {now}\n{what}\n\n\
         bitrate/ holds each frame's facts: `punktfunk-host abr-record <file>` prints one.\n\
         device-logs/ holds what the device sent, on its own clock. No folder: it sent none.\n\
         seats/ holds the log of each seat that ran, in an export about the whole host.\n"
    );
    if !notes.is_empty() {
        out.push_str("\nNot here, or not whole:\n");
    }
    out.extend(notes.iter().map(|note| format!("- {note}\n")));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_goes_in_as_whole_lines_without_the_pin() {
        let path = std::env::temp_dir().join(format!("pf-export-{}.log", std::process::id()));
        let mark = crate::native::PIN_MARK;
        std::fs::write(
            &path,
            format!("first\nhost[7]: {mark} 4821  (enter)\nlast\n"),
        )
        .unwrap();
        assert_eq!(newest_lines(&path, 1 << 20).unwrap(), b"first\nlast\n");
        // The cut falls into the PIN's own line.
        assert_eq!(newest_lines(&path, 20).unwrap(), b"last\n");
        std::fs::remove_file(&path).unwrap();
    }
}
