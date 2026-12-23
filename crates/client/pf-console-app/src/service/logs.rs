//! Sends the session log to a paired host from the console's host menu. Blocking; the caller
//! runs it on a worker.
use crate::logger::MAX_LOG_BYTES;
use crate::services::budget;
use crate::services::library::{self, LibraryError};
use pf_client_core::library::agent_within;
use pf_l10n::{client, console};
use std::path::Path;

/// Host endpoint and credentials resolved before starting the worker.
/// Deliberately omits `Debug` because `identity` contains private key material.
pub struct HostTarget {
    pub name: String,
    pub addr: String,
    pub mgmt_port: u16,
    /// The identity and pin of the management call ([`crate::services::store::mgmt_certs`]).
    pub identity: (String, String),
    pub pin: [u8; 32],
}

/// Reads the newest `budget` bytes, dropping any partial leading line.
fn log_tail(path: &Path, budget: u64) -> Result<String, String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let unreadable = |e: std::io::Error| console::console_logs_read_failed(e);
    let mut f = std::fs::File::open(path).map_err(unreadable)?;
    let len = f.metadata().map_err(unreadable)?.len();
    let truncated = len > budget;
    if truncated {
        f.seek(SeekFrom::End(-(budget as i64)))
            .map_err(unreadable)?;
    }
    let mut raw = Vec::with_capacity(len.min(budget) as usize);
    f.read_to_end(&mut raw).map_err(unreadable)?;
    // The seek may land within a UTF-8 character, so conversion remains lossy.
    let from = if truncated {
        raw.iter().position(|&b| b == b'\n').map_or(0, |i| i + 1)
    } else {
        0
    };
    let text = String::from_utf8_lossy(&raw[from..]);
    if text.trim().is_empty() {
        return Err(console::console_logs_none().into());
    }
    Ok(if truncated {
        format!("… older log lines truncated …\n{text}")
    } else {
        text.into_owned()
    })
}

/// Posts the newest log tail to `target` as plain text on the paired mTLS identity, under a
/// first line naming `build`, the app and its build. Blocks, so call it from a worker. Either
/// side of the result is the status line to show.
pub fn upload_to_host(target: &HostTarget, build: &str) -> Result<String, String> {
    post_log(target, build)
        .inspect(|s| tracing::info!("send logs: {s}"))
        .inspect_err(|e| tracing::warn!("send logs failed: {e}"))
}

fn post_log(target: &HostTarget, build: &str) -> Result<String, String> {
    // The run that crashed is the one before this one — a tester relaunches before reporting,
    // which rotates it out of the active log. Both travel, so neither case needs the other file.
    let previous = crate::logger::previous_log_file();
    let budget = if previous.is_some() {
        MAX_LOG_BYTES / 2
    } else {
        MAX_LOG_BYTES
    };
    let path = crate::logger::latest_log_file().ok_or(console::console_logs_none())?;
    let log = log_tail(&path, budget)?;
    let previous = previous
        .filter(|p| *p != path)
        .and_then(|p| log_tail(&p, budget).ok())
        .map(|tail| format!("--- previous run ---\n{tail}\n--- this run ---\n"))
        .unwrap_or_default();
    let body = format!("{build} — client log bundle\n{previous}{log}");
    let limits = budget::limits(budget::REQUEST);
    let agent = agent_within(&target.identity, target.pin, limits)
        .map_err(|e| console::console_logs_send_failed(&target.name, library::sentence(&e)))?;
    let url = format!(
        "{}/api/v1/client-logs",
        library::base_url(&target.addr, target.mgmt_port)
    );
    match agent
        .post(url.as_str())
        .header("Content-Type", "text/plain; charset=utf-8")
        .send(body.as_bytes())
    {
        Ok(_) => Ok(client::hostcard_logs_sent_body(&target.name)),
        Err(e) => Err(match library::classify(e) {
            LibraryError::Http(413) => console::console_logs_too_large().into(),
            LibraryError::NotPaired => console::console_logs_refused(&target.name),
            other => console::console_logs_failed_why(&target.name, library::sentence(&other)),
        }),
    }
}

#[cfg(test)]
mod tests {
    /// A tail cut to the budget starts on a whole line and says the older lines went; an empty
    /// log is no log.
    #[test]
    fn a_log_tail_starts_on_a_whole_line() {
        let dir = std::env::temp_dir().join(format!("pf-log-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("client.log");
        std::fs::write(&path, "first line\nsecond line\nthird\n").unwrap();
        let tail = super::log_tail(&path, 12).unwrap();
        assert_eq!(tail, "… older log lines truncated …\nthird\n");
        assert_eq!(super::log_tail(&path, 1024).unwrap().lines().count(), 3);
        std::fs::write(&path, "\n").unwrap();
        let none: String = pf_l10n::console::console_logs_none().into();
        assert_eq!(super::log_tail(&path, 1024), Err(none));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
