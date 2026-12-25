//! Where session records live: `<config>/logs/abr/<device>/`, a folder per paired device.
//!
//! A session writes one file until it is full, then the next. Before a file opens the oldest
//! ones go, until the device and the whole folder are under their limits. Only files with the
//! record's extension, one level down, are ever counted or deleted.

use punktfunk_core::abr::record::{header, read, Entry, HEADER_LEN};
use std::fs::File;
use std::io::{BufWriter, Read, Result, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const EXTENSION: &str = "pfar";

const MB: u64 = 1_000_000;

/// Bytes a file holds before the next begins, and what one device's files and all of them take.
#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub(super) file: u64,
    pub(super) device: u64,
    pub(super) all: u64,
}

#[derive(Clone)]
pub(super) struct Store {
    pub(super) root: PathBuf,
    pub(super) limits: Limits,
}

/// The folder of this host's records.
pub(super) fn dir() -> PathBuf {
    pf_paths::config_dir().join("logs").join("abr")
}

impl Store {
    pub(super) fn host() -> Store {
        Store {
            root: dir(),
            limits: Limits {
                file: 32 * MB,
                device: 200 * MB,
                all: 1_000 * MB,
            },
        }
    }

    pub(super) fn file_limit(&self) -> u64 {
        self.limits.file
    }

    /// File number `part` of a session of `device`, after the oldest files went.
    pub(super) fn open(&self, device: &str, started_unix_ms: u64, part: u16) -> Result<RecordFile> {
        static OPENED: AtomicU32 = AtomicU32::new(0);
        pf_paths::create_private_dir(&self.root)?;
        let folder = self.root.join(device);
        std::fs::create_dir_all(&folder)?;
        self.prune(&folder)?;
        // The names sort by age, across every device's folder.
        let name = format!(
            "{:013}-{:06}.{EXTENSION}",
            crate::clock::unix_ms(),
            OPENED.fetch_add(1, Ordering::Relaxed)
        );
        let mut out = BufWriter::new(File::create_new(folder.join(name))?);
        out.write_all(&header(started_unix_ms, part))?;
        Ok(RecordFile {
            out,
            device: device.to_owned(),
            started_unix_ms,
            part,
            len: HEADER_LEN as u64,
            entry: Vec::new(),
        })
    }

    /// Files of the session of `client` that began nearest to `started_unix_ms`, at most a minute
    /// away, or of every session without one. Newest first.
    pub(super) fn find(&self, session: Option<(&str, u64)>) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = match session {
            Some((client, started_unix_ms)) => {
                let own = self.root.join(client);
                // A client with no certificate has its address for a label and no folder.
                let folder = if own.is_dir() {
                    own
                } else {
                    self.root.join("unpaired")
                };
                let of = records(&folder).into_iter();
                let of: Vec<_> = of.filter_map(|f| Some((began(&f.0)?, f.0))).collect();
                let nearest = of.iter().map(|f| f.0);
                let nearest = nearest.min_by_key(|began| began.abs_diff(started_unix_ms));
                let nearest = nearest.filter(|began| began.abs_diff(started_unix_ms) <= 60_000);
                let of = of.into_iter().filter(|f| Some(f.0) == nearest);
                of.map(|f| f.1).collect()
            }
            None => {
                let folders = std::fs::read_dir(&self.root)
                    .into_iter()
                    .flatten()
                    .flatten();
                let of = folders.flat_map(|folder| records(&folder.path()));
                of.map(|f| f.0).collect()
            }
        };
        files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
        files
    }

    /// Deletes the oldest records of `device` until they are under its limit, then the oldest of
    /// all. One that cannot go, such as a file Windows holds open, is passed over.
    fn prune(&self, device: &Path) -> Result<()> {
        let mut files = Vec::new();
        for folder in std::fs::read_dir(&self.root)?.flatten() {
            // `file_type` does not follow a link.
            if folder.file_type().is_ok_and(|t| t.is_dir()) {
                files.extend(records(&folder.path()));
            }
        }
        files.sort_by(|a, b| a.0.file_name().cmp(&b.0.file_name()));
        for (limit, within) in [
            (self.limits.device, device),
            (self.limits.all, self.root.as_path()),
        ] {
            let of = |f: &(PathBuf, u64)| f.0.starts_with(within);
            let mut total: u64 = files.iter().filter(|f| of(f)).map(|f| f.1).sum();
            files.retain(|f| {
                let goes = total >= limit && of(f) && std::fs::remove_file(&f.0).is_ok();
                if goes {
                    total -= f.1;
                }
                !goes
            });
        }
        Ok(())
    }
}

/// The records in `folder`, each with its size. What cannot be read is left out.
fn records(folder: &Path) -> Vec<(PathBuf, u64)> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    files
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .filter(|f| f.path().extension().is_some_and(|e| e == EXTENSION))
        .filter_map(|f| Some((f.path(), f.metadata().ok()?.len())))
        .collect()
}

/// When the session of the record at `path` began, in unix milliseconds.
fn began(path: &Path) -> Option<u64> {
    let mut head = [0; HEADER_LEN];
    File::open(path).ok()?.read_exact(&mut head).ok()?;
    read(&head).ok().map(|record| record.started_unix_ms)
}

/// A session's open file.
pub(super) struct RecordFile {
    out: BufWriter<File>,
    device: String,
    started_unix_ms: u64,
    part: u16,
    len: u64,
    /// One entry's bytes, kept for the next.
    entry: Vec<u8>,
}

impl RecordFile {
    pub(super) fn len(&self) -> u64 {
        self.len
    }

    pub(super) fn write(&mut self, at_us: u64, entry: &Entry) -> Result<()> {
        self.entry.clear();
        entry.encode(at_us, &mut self.entry);
        self.out.write_all(&self.entry)?;
        self.len += self.entry.len() as u64;
        Ok(())
    }

    pub(super) fn flush(&mut self) -> Result<()> {
        self.out.flush()
    }

    /// The session's next file, once this one is on disk.
    pub(super) fn next(&mut self, store: &Store) -> Result<RecordFile> {
        self.flush()?;
        store.open(
            &self.device,
            self.started_unix_ms,
            self.part.saturating_add(1),
        )
    }
}
