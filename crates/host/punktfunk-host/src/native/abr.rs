//! The facts of every session's frames, in one place, and each session's record of them.
//!
//! A session's threads push what they learn through its [`Recorder`] into one queue and never
//! wait on it. One thread for the whole host, started with the first session, takes the facts in
//! order: [`Host::take`] is one fact for one session, with the state of every session at hand,
//! and appends it to that session's file ([`files`]). Once a second it also ends the sessions
//! whose end the full queue lost ([`Host::sweep`]). Nothing here decides anything yet.
//!
//! A client's report costs at most one entry of each kind for each frame the host sent
//! ([`SentFrames`]), so a client cannot fill the disk.

mod files;

use crate::send_pacing::HandOff;
use crate::stats_recorder::DriverSample;
use files::{RecordFile, Store};
use punktfunk_core::abr::record::{self, AskedBy, Config, Entry, Sent};
use punktfunk_core::quic::v2::report;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Facts the queue holds: a second of four sessions at 240 Hz, about 1 MB.
const QUEUE: usize = 4096;

/// Newest frames whose reports are still taken. Divides 2^32, so an index that wraps keeps its
/// place in the table.
const SENT_KEPT: usize = 4096;

/// How often the thread looks for sessions that ended and puts the open files on disk. A host
/// that dies loses at most this much of a record.
const SWEEP_EVERY: Duration = Duration::from_secs(1);

/// One thing a session learned, `at_us` microseconds after its start.
struct Fact {
    session: u64,
    at_us: u64,
    what: What,
}

enum What {
    Begins(Box<Begins>),
    Config(Config),
    Rate {
        kbps: u32,
        by: AskedBy,
    },
    Sent(Sent),
    /// One datagram of the client's.
    Report(Vec<report::Entry>),
    Ends,
}

struct Begins {
    device: String,
    started_unix_ms: u64,
    config: Config,
    shared: Arc<Shared>,
}

/// What a session's recorder tells the thread beside the queue.
#[derive(Default)]
struct Shared {
    /// Facts the queue took after the session's begin.
    pushed: AtomicU64,
    /// Facts the full queue did not take.
    missed: AtomicU32,
    /// When the session ended, microseconds after its start. Set after its last push.
    ended: OnceLock<u64>,
}

/// A session's end of the queue. The last clone's drop ends the session's record.
#[derive(Clone)]
pub(crate) struct Recorder(Arc<Inner>);

struct Inner {
    queue: SyncSender<Fact>,
    session: u64,
    start: Instant,
    /// What the session began with. The mode, the codec and the encoder change after.
    config: Config,
    shared: Arc<Shared>,
}

impl Recorder {
    /// Begins the record of a session of `device`, which opens at a rate `by` asked. `None` with
    /// `PUNKTFUNK_ABR_RECORD=0`, and in a unit test.
    pub(crate) fn begin(device: &str, config: Config, opening: (u32, AskedBy)) -> Option<Recorder> {
        static HOST: OnceLock<Option<SyncSender<Fact>>> = OnceLock::new();
        let queue = HOST.get_or_init(|| {
            let on = super::HostKnobs::get().abr_record && !cfg!(test);
            on.then(start_host).flatten()
        });
        Recorder::on(queue.clone()?, device, config, opening)
    }

    fn on(
        queue: SyncSender<Fact>,
        device: &str,
        config: Config,
        (kbps, by): (u32, AskedBy),
    ) -> Option<Recorder> {
        static SESSIONS: AtomicU64 = AtomicU64::new(0);
        let shared = Arc::new(Shared::default());
        let session = SESSIONS.fetch_add(1, Ordering::Relaxed);
        let begins = What::Begins(Box::new(Begins {
            device: device.to_owned(),
            started_unix_ms: crate::clock::unix_ms(),
            config: config.clone(),
            shared: shared.clone(),
        }));
        let begun = queue.try_send(Fact {
            session,
            at_us: 0,
            what: begins,
        });
        if begun.is_err() {
            tracing::warn!("session record not begun: the record queue is full");
            return None;
        }
        let recorder = Recorder(Arc::new(Inner {
            queue,
            session,
            start: Instant::now(),
            config,
            shared,
        }));
        recorder.rate(kbps, by);
        Some(recorder)
    }

    fn push(&self, at: Instant, what: What) {
        let fact = Fact {
            session: self.0.session,
            at_us: at.saturating_duration_since(self.0.start).as_micros() as u64,
            what,
        };
        let shared = &self.0.shared;
        match self.0.queue.try_send(fact) {
            Ok(()) => shared.pushed.fetch_add(1, Ordering::Relaxed),
            Err(_) => shared.missed.fetch_add(1, Ordering::Relaxed).into(),
        };
    }

    /// The session now streams `mode` in `codec` out of `encoder`.
    pub(crate) fn streams(&self, mode: punktfunk_core::Mode, codec: &str, encoder: &str) {
        self.push(
            Instant::now(),
            What::Config(Config {
                width: mode.width as u16,
                height: mode.height as u16,
                refresh_mhz: mode.millihz(),
                codec: codec.to_owned(),
                encoder: encoder.to_owned(),
                ..self.0.config.clone()
            }),
        );
    }

    /// The session was given a rate. One it already runs at leaves no entry.
    pub(crate) fn rate(&self, kbps: u32, by: AskedBy) {
        self.push(Instant::now(), What::Rate { kbps, by });
    }

    /// A frame left as `hand_off`, which fills in `sent`'s packets and runs. Timed by the end of
    /// its last send call.
    pub(crate) fn sent(&self, hand_off: &HandOff, sent: Sent) {
        let us = Duration::from_micros(hand_off.runs.end_us().into());
        let left = hand_off
            .started
            .map_or_else(Instant::now, |start| start + us);
        self.push(
            left,
            What::Sent(Sent {
                packets: hand_off.packets,
                refused: hand_off.refused,
                runs: hand_off.runs,
                ..sent
            }),
        );
    }

    /// What one datagram of the client's says of the frames it got.
    pub(crate) fn report(&self, entries: Vec<report::Entry>) {
        self.push(Instant::now(), What::Report(entries));
    }
}

impl Drop for Inner {
    /// Never waits: it may run on an async worker while the disk stalls. An end the full queue
    /// does not take is found by the next [`Host::sweep`].
    fn drop(&mut self) {
        let at_us = self.start.elapsed().as_micros() as u64;
        let _ = self.shared.ended.set(at_us);
        let _ = self.queue.try_send(Fact {
            session: self.session,
            at_us,
            what: What::Ends,
        });
    }
}

/// `(encode, wait before it)` of a frame, microseconds. `None` where nothing measured it: a
/// driver without the split reports one span for both, and a repeated picture was not captured.
pub(crate) fn encode_times(
    (encode_us, queue_us, repeat): (u32, u32, bool),
    driver: Option<DriverSample>,
) -> (Option<u32>, Option<u32>) {
    match driver {
        Some(DriverSample::Split { pool, encode, .. }) => (Some(encode), pool),
        Some(DriverSample::Lump(_)) => (None, None),
        None => (Some(encode_us), (!repeat).then_some(queue_us)),
    }
}

/// Starts the host's one thread for facts; the queue lives as long as the host.
fn start_host() -> Option<SyncSender<Fact>> {
    let (queue, facts) = sync_channel(QUEUE);
    let store = Store::host();
    let spawned = std::thread::Builder::new()
        .name("punktfunk-abr".into())
        .spawn(move || Host::new(store).run(&facts));
    match spawned {
        Ok(_) => Some(queue),
        Err(error) => {
            tracing::warn!(%error, "session record thread did not start");
            None
        }
    }
}

/// `abr-record [--csv] <file>`: a session's record as a timeline, or one row per frame.
pub(crate) fn print_record(args: &[String]) -> anyhow::Result<()> {
    use anyhow::Context;
    let (options, files): (Vec<_>, Vec<_>) = args.iter().partition(|a| a.starts_with("--"));
    let csv = options.iter().any(|a| *a == "--csv");
    let ([file], true) = (&files[..], options.len() == usize::from(csv)) else {
        anyhow::bail!(
            "usage: punktfunk-host abr-record [--csv] <file> (records are in {})",
            files::dir().display()
        );
    };
    let bytes = std::fs::read(file).with_context(|| format!("read {file}"))?;
    let record = record::read(&bytes).with_context(|| format!("read {file}"))?;
    let text = if csv {
        record::csv(&record)
    } else {
        record::timeline(&record)
    };
    std::io::Write::write_all(&mut std::io::stdout(), text.as_bytes()).context("print the record")
}

/// Every session's state.
struct Host {
    store: Store,
    sessions: HashMap<u64, Session>,
}

impl Host {
    fn new(store: Store) -> Host {
        Host {
            store,
            sessions: HashMap::new(),
        }
    }

    /// Takes facts until every recorder is gone. The sweep keeps its own clock, since one busy
    /// session never leaves the queue quiet.
    fn run(mut self, facts: &Receiver<Fact>) {
        let mut swept = Instant::now();
        loop {
            let fact = if self.sessions.is_empty() {
                facts.recv().map_err(RecvTimeoutError::from)
            } else {
                facts.recv_timeout(SWEEP_EVERY.saturating_sub(swept.elapsed()))
            };
            match fact {
                Ok(fact) => self.take(fact),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if swept.elapsed() >= SWEEP_EVERY {
                self.sweep();
                swept = Instant::now();
            }
        }
        self.sweep();
    }

    /// Ends each session that is over and has no fact left in the queue, and puts what the
    /// others wrote on disk.
    fn sweep(&mut self) {
        let store = &self.store;
        self.sessions.retain(|_, session| {
            let shared = &session.shared;
            let drained = session.taken == shared.pushed.load(Ordering::Relaxed);
            match shared.ended.get().copied() {
                Some(at_us) if drained => {
                    session.end(at_us, store);
                    false
                }
                _ => {
                    session.flush();
                    true
                }
            }
        });
    }

    /// One fact for one session.
    fn take(&mut self, fact: Fact) {
        let Fact {
            session: id,
            at_us,
            what,
        } = fact;
        let what = match what {
            What::Begins(b) => {
                self.sweep();
                self.sessions.insert(id, Session::begin(*b, &self.store));
                return;
            }
            what => what,
        };
        let Some(session) = self.sessions.get_mut(&id) else {
            return;
        };
        session.taken += 1;
        session.missing(at_us, &self.store);
        match what {
            What::Begins(_) => {}
            What::Config(config) => session.config(at_us, config, &self.store),
            What::Rate { kbps, by } => {
                if std::mem::replace(&mut session.rate_kbps, kbps) != kbps {
                    session.note(at_us, &Entry::Rate { kbps, by }, &self.store);
                }
            }
            What::Sent(sent) => {
                session.frames.sent(sent.index);
                session.note(at_us, &Entry::Sent(sent), &self.store);
            }
            What::Report(entries) => {
                for entry in entries {
                    if let Some(entry) = session.frames.first_report(entry) {
                        session.note(at_us, &entry, &self.store);
                    }
                }
            }
            What::Ends => {
                session.end(at_us, &self.store);
                self.sessions.remove(&id);
            }
        }
    }
}

/// What the host holds of one session.
struct Session {
    config: Config,
    rate_kbps: u32,
    frames: SentFrames,
    /// Facts taken off the queue after the begin.
    taken: u64,
    shared: Arc<Shared>,
    /// `None` once a write failed: the session goes on without a record.
    file: Option<RecordFile>,
}

impl Session {
    fn begin(b: Begins, store: &Store) -> Session {
        let file = store
            .open(&b.device, b.started_unix_ms, 0)
            .inspect_err(|error| tracing::warn!(%error, "session record not opened"))
            .ok();
        let mut session = Session {
            config: b.config,
            rate_kbps: 0,
            frames: SentFrames::default(),
            taken: 0,
            shared: b.shared,
            file,
        };
        let config = Entry::Config(session.config.clone());
        session.note(0, &config, store);
        session
    }

    fn config(&mut self, at_us: u64, config: Config, store: &Store) {
        if config != self.config {
            self.config = config.clone();
            self.note(at_us, &Entry::Config(config), store);
        }
    }

    /// Notes the facts the queue did not take since the last note of them.
    fn missing(&mut self, at_us: u64, store: &Store) {
        let missed = self.shared.missed.swap(0, Ordering::Relaxed);
        if missed > 0 {
            self.note(at_us, &Entry::Missing(missed), store);
        }
    }

    /// The last entries. The file closes with the session.
    fn end(&mut self, at_us: u64, store: &Store) {
        self.missing(at_us, store);
        self.note(at_us, &Entry::End, store);
        self.flush();
    }

    fn flush(&mut self) {
        let flushed = self.file.as_mut().map_or(Ok(()), RecordFile::flush);
        self.keep_file_if(flushed);
    }

    /// Appends `entry` to the session's file. A full file ends here, and the next one starts
    /// with what the session runs, so each can be read alone.
    fn note(&mut self, at_us: u64, entry: &Entry, store: &Store) {
        let Some(file) = &mut self.file else {
            return;
        };
        let written = file.write(at_us, entry).and_then(|()| {
            if file.len() < store.file_limit() {
                return Ok(());
            }
            *file = file.next(store)?;
            file.write(at_us, &Entry::Config(self.config.clone()))
        });
        self.keep_file_if(written);
    }

    fn keep_file_if(&mut self, written: std::io::Result<()>) {
        if let Err(error) = written {
            tracing::warn!(%error, "session record write");
            self.file = None;
        }
    }
}

/// The newest [`SENT_KEPT`] frames sent, each with the kinds of report already taken for it.
struct SentFrames(Vec<Option<(u32, u8)>>);

impl Default for SentFrames {
    fn default() -> SentFrames {
        SentFrames(vec![None; SENT_KEPT])
    }
}

impl SentFrames {
    fn sent(&mut self, index: u32) {
        self.0[index as usize % SENT_KEPT] = Some((index, 0));
    }

    /// `entry` as the record holds it, the first time it comes for a frame that was sent.
    fn first_report(&mut self, entry: report::Entry) -> Option<Entry> {
        let (index, bit, entry) = match entry {
            report::Entry::Frame(a) => (a.index, 1, Entry::Arrival(a)),
            report::Entry::HandedToDecoder(t) => (t.index, 2, Entry::HandedToDecoder(t)),
            report::Entry::PictureOut(t) => (t.index, 4, Entry::PictureOut(t)),
            // No host sends an opening train.
            report::Entry::Train(_) => return None,
        };
        let (_, taken) = self.0[index as usize % SENT_KEPT]
            .as_mut()
            .filter(|(sent, taken)| *sent == index && taken & bit == 0)?;
        *taken |= bit;
        Some(entry)
    }
}

/// A recorder on a queue of its own, and the frames it was told of once it is dropped.
#[cfg(test)]
pub(crate) fn for_test() -> (Recorder, impl FnOnce() -> Vec<Sent>) {
    let (queue, facts) = sync_channel(QUEUE);
    let config = Config::default();
    let recorder = Recorder::on(queue, "test", config, (20_000, AskedBy::Host));
    let sent = move || {
        let sent = facts.into_iter().filter_map(|f| match f.what {
            What::Sent(sent) => Some(sent),
            _ => None,
        });
        sent.collect()
    };
    (recorder.expect("the queue is empty"), sent)
}

#[cfg(test)]
mod tests;
