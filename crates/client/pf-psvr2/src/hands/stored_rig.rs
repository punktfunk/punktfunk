//! [`RigFile`]: the file that keeps what was learned of one headset's cameras for the next start.
//!
//! One file a headset, in a directory the caller gives. Its name is a hash of the factory's lens
//! numbers, and the numbers themselves are in it and are compared when it is read. [`Content`]
//! names every field. The file is written beside its place and moved there, so a reader finds a
//! whole one or none. Nothing here is a secret, but the factory's numbers name the one headset.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::calibration::{bytes_of, close, Calibration};
use super::of_headset::{KEPT_FROM, TURN_LIMIT, TURN_STEP};
use super::{sys, MS};

/// The only format and version read. The version goes up when a field changes its meaning, and
/// when the lens the lights are moved onto or the controllers' light table changes: a stored lens
/// size and place count for those only.
const FORMAT: &str = "punktfunk-psvr2-rig";
const VERSION: u32 = 1;
/// A new value of the turn is written this long after the last write at the
/// earliest: it grows for minutes.
const TURN_EVERY_NS: i64 = 60_000 * MS;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Content {
    format: String,
    version: u32,
    /// The factory's matrix (9) and distortion (20) numbers of each camera.
    factory: [[f64; 29]; 4],
    /// The learned cameras in camera 0's frame, which of them are learned, whether a camera has
    /// moved since (`stale`), and the numbers of the fit.
    pub rig: sys::Learned,
    /// Radians: the turn taken back from camera 0, as last above 1 degree. The headset's own
    /// (word 88), or an earlier session's until the headset's own reaches it.
    pub turn: Option<f64>,
    /// When it was written, in seconds since 1970, UTC.
    written: u64,
}

pub(super) struct RigFile {
    path: PathBuf,
    factory: [[f64; 29]; 4],
    /// What the file holds, once this session read or wrote it.
    content: Option<Content>,
    written_ns: i64,
}

impl RigFile {
    /// The file in `dir` of the headset that `factory` was made from.
    pub(super) fn new(dir: &Path, factory: &Calibration) -> RigFile {
        let factory = factory.cameras.each_ref().map(|c| c.factory);
        let bytes: Vec<u8> = (factory.iter().flatten())
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let key = crate::sense::crc32(&[], &bytes);
        RigFile {
            path: dir.join(format!("{key:08x}.json")),
            factory,
            content: None,
            written_ns: i64::MIN,
        }
    }

    /// For a log line: a person may pass the log on, and the directory can hold their name.
    pub(super) fn name(&self) -> std::borrow::Cow<'_, str> {
        (self.path.file_name().unwrap_or_default()).to_string_lossy()
    }

    /// What is stored for this headset, `None` without a file, or why it is not to be used.
    pub(super) fn read(&self) -> Result<Option<Content>, String> {
        let bytes = match bytes_of(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            read => read.map_err(|e| e.to_string())?.ok_or("over 1 MiB")?,
        };
        let content: Content = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        if content.format != FORMAT || content.version != VERSION {
            return Err(format!("not format {FORMAT} version {VERSION}"));
        }
        let numbers = content.factory.iter().zip(&self.factory);
        if !numbers
            .flat_map(|(a, b)| a.iter().zip(b))
            .all(|(a, b)| close(*a, *b))
        {
            return Err("made for another headset".into());
        }
        if content.rig.stale != 0 {
            return Err("a camera moved since".into());
        }
        if !(content.turn).is_none_or(|t| (KEPT_FROM..=TURN_LIMIT).contains(&t.abs())) {
            return Err("headset turn out of range".into());
        }
        Ok(Some(content))
    }

    /// The content read is in use: later writes start from it.
    pub(super) fn keep(&mut self, content: Content) {
        self.content = Some(content);
    }

    /// Writes a rig that passed its checks at `t_ns`.
    pub(super) fn save(&mut self, rig: &sys::Learned, turn: Option<f64>, t_ns: i64) {
        self.content = Some(Content {
            format: FORMAT.into(),
            version: VERSION,
            factory: self.factory,
            rig: *rig,
            turn,
            written: 0,
        });
        self.write(t_ns);
    }

    /// Marks the file as old, for the next start.
    pub(super) fn mark_stale(&mut self, t_ns: i64) {
        if let Some(c) = &mut self.content {
            c.rig.stale = 1;
            self.write(t_ns);
        }
    }

    /// Takes the turn now taken back from camera 0, and writes it now and then: into what the file
    /// holds by then. Another instance of the app may have marked it as old, or stored a newer rig.
    pub(super) fn turned(&mut self, turn: Option<f64>, t_ns: i64) {
        let (Some(c), Some(turn)) = (&self.content, turn) else {
            return;
        };
        let moved = c.turn.is_none_or(|t| (t - turn).abs() >= TURN_STEP);
        if !moved || t_ns.abs_diff(self.written_ns) < TURN_EVERY_NS as u64 {
            return;
        }
        self.written_ns = t_ns;
        match self.read() {
            Ok(None) => {}
            Ok(now) => self.content = now,
            Err(_) => return,
        }
        self.content.iter_mut().for_each(|c| c.turn = Some(turn));
        self.write(t_ns);
    }

    fn write(&mut self, t_ns: i64) {
        let Some(c) = &mut self.content else {
            return;
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        c.written = now.map_or(0, |d| d.as_secs());
        self.written_ns = t_ns;
        let put = || {
            std::fs::create_dir_all(self.path.parent().unwrap_or(Path::new("")))?;
            // Two instances of the app may write at once.
            let beside = (self.path).with_extension(format!("{}.new", std::process::id()));
            std::fs::write(&beside, serde_json::to_vec_pretty(c)?)?;
            std::fs::rename(&beside, &self.path)
        };
        if let Err(cause) = put() {
            tracing::warn!(%cause, file = %self.name(), "vr camera rig not stored");
        }
    }
}
