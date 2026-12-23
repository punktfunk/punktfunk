//! The thread that writes session records. A slow disk holds up this thread and no other: its
//! queue fills, and the one that hands it entries counts what no longer fits.

use super::files::{RecordFile, Store};
use punktfunk_core::abr::record::Entry;
use std::collections::HashMap;
use std::io::Result;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How often the open files are put on disk. A host that dies loses at most this much of a record.
const FLUSH_EVERY: Duration = Duration::from_secs(1);

/// Nearly every one is an entry, so a box would cost an allocation each and save nothing.
#[allow(clippy::large_enum_variant)]
pub(super) enum ToFile {
    Opens {
        session: u64,
        device: String,
        started_unix_ms: u64,
    },
    /// [`Entry::End`] closes the session's file.
    Entry {
        session: u64,
        at_us: u64,
        entry: Entry,
    },
}

pub(super) struct Writer {
    store: Store,
    sessions: HashMap<u64, Written>,
}

/// One session's open file, with what the next file has to begin with.
struct Written {
    file: RecordFile,
    config: Option<Entry>,
    rate: Option<Entry>,
}

impl Writer {
    pub(super) fn new(store: Store) -> Writer {
        Writer {
            store,
            sessions: HashMap::new(),
        }
    }

    /// Writes until the other end of `entries` is gone.
    pub(super) fn run(mut self, entries: &Receiver<ToFile>) {
        let mut flushed = Instant::now();
        loop {
            let next = if self.sessions.is_empty() {
                entries.recv().map_err(RecvTimeoutError::from)
            } else {
                entries.recv_timeout(FLUSH_EVERY.saturating_sub(flushed.elapsed()))
            };
            match next {
                Ok(next) => self.take(next),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if flushed.elapsed() >= FLUSH_EVERY {
                self.sessions
                    .retain(|_, written| kept(written.file.flush()));
                flushed = Instant::now();
            }
        }
    }

    fn take(&mut self, next: ToFile) {
        match next {
            ToFile::Opens {
                session,
                device,
                started_unix_ms,
            } => match self.store.open(&device, started_unix_ms, 0) {
                Ok(file) => {
                    let written = Written {
                        file,
                        config: None,
                        rate: None,
                    };
                    self.sessions.insert(session, written);
                }
                Err(error) => tracing::warn!(%error, "session record not opened"),
            },
            ToFile::Entry {
                session,
                at_us,
                entry,
            } => {
                let Some(written) = self.sessions.get_mut(&session) else {
                    return;
                };
                let ends = entry == Entry::End;
                if !kept(written.note(at_us, entry, &self.store)) || ends {
                    self.sessions.remove(&session);
                }
            }
        }
    }
}

/// Whether a session's file goes on: after an error the session leaves no more of a record.
fn kept(written: Result<()>) -> bool {
    written
        .inspect_err(|error| tracing::warn!(%error, "session record write"))
        .is_ok()
}

impl Written {
    /// Appends `entry`. A full file ends here, and the next one starts with what the session runs,
    /// so each can be read alone.
    fn note(&mut self, at_us: u64, entry: Entry, store: &Store) -> Result<()> {
        self.file.write(at_us, &entry)?;
        match entry {
            Entry::End => return self.file.flush(),
            Entry::Config(_) => self.config = Some(entry),
            Entry::Rate { .. } => self.rate = Some(entry),
            _ => {}
        }
        if self.file.len() < store.file_limit() {
            return Ok(());
        }
        self.file = self.file.next(store)?;
        for entry in [&self.config, &self.rate].into_iter().flatten() {
            self.file.write(at_us, entry)?;
        }
        Ok(())
    }
}
