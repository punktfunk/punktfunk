//! The facts of every session's frames, in one place: each session's record of them, and what the
//! rule decides from them.
//!
//! A session's threads push what they learn through its [`Recorder`] into one queue and never
//! wait on it. One thread for the whole host, started with the first session, takes the facts in
//! order: [`Host::take`] is one fact for one session, with the state of every session at hand.
//! Once a second it also ends the sessions whose end a full queue lost ([`Host::sweep`]). It never
//! waits either: a second thread writes the files ([`writer`]), and what that one is too far
//! behind to take is counted in the record.
//!
//! For a session whose rate the host decides, each fact also steps the rule
//! ([`punktfunk_core::abr::frame_rule`]), as an entry of the record does in a replay. The
//! session's threads act on its [`Decided`].
//!
//! A client's report costs at most one entry of each kind for each frame the host sent
//! ([`SentFrames`]), so a client cannot fill the disk.

mod decided;
mod files;
mod writer;

pub(crate) use decided::{rebuild_due, Decided};

use crate::send_pacing::HandOff;
use crate::stats_recorder::DriverSample;
use files::Store;
use punktfunk_core::abr::frame_rule::{self, Why};
use punktfunk_core::abr::record::{self, AskedBy, Config, Control, Entry, Sent, Told};
use punktfunk_core::abr::rule_feed::{self, RuleFeed};
use punktfunk_core::quic::v2::report::{self, Arrival};
use punktfunk_core::quic::VideoFormat;
use punktfunk_core::Mode;
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use writer::{ToFile, Writer};

/// Facts the first queue holds, and entries the writer's: a second of four sessions at 240 Hz,
/// about 1 MB.
const QUEUE: usize = 4096;

/// Newest frames whose reports are still taken. Divides 2^32, so an index that wraps keeps its
/// place in the table.
const SENT_KEPT: usize = 4096;

/// How often the thread looks for sessions that ended.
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
    /// The user's own rate, `None` for Automatic.
    Chosen(Option<u32>),
    Train(Sent),
    Sent(Sent),
    /// One datagram of the client's.
    Report(Vec<report::Entry>),
    Ends,
}

struct Begins {
    device: String,
    /// Kept in memory only: the record has a number in its place.
    address: IpAddr,
    started_unix_ms: u64,
    start: Instant,
    config: Config,
    shared: Arc<Shared>,
    decided: Option<Arc<Decided>>,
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
    /// Begins the facts of a session of `device` at `address`, which opens at a rate `by` asked.
    /// They step the rule for a session with a `decided`. With `PUNKTFUNK_ABR_RECORD=0` they reach
    /// no file. `None` in a unit test whose session decides nothing.
    pub(crate) fn begin(
        device: (&str, IpAddr),
        config: Config,
        opening: (u32, AskedBy),
        decided: Option<Arc<Decided>>,
    ) -> Option<Recorder> {
        if cfg!(test) && decided.is_none() {
            return None;
        }
        static HOST: OnceLock<Option<SyncSender<Fact>>> = OnceLock::new();
        let queue = HOST.get_or_init(start_host);
        Recorder::on(queue.clone()?, device, config, opening, decided)
    }

    fn on(
        queue: SyncSender<Fact>,
        (device, address): (&str, IpAddr),
        config: Config,
        (kbps, by): (u32, AskedBy),
        decided: Option<Arc<Decided>>,
    ) -> Option<Recorder> {
        static SESSIONS: AtomicU64 = AtomicU64::new(0);
        let shared = Arc::new(Shared::default());
        let session = SESSIONS.fetch_add(1, Ordering::Relaxed);
        let start = Instant::now();
        let begins = What::Begins(Box::new(Begins {
            device: device.to_owned(),
            address: address.to_canonical(),
            started_unix_ms: crate::clock::unix_ms(),
            start,
            config: config.clone(),
            shared: shared.clone(),
            decided,
        }));
        let begun = queue.try_send(Fact {
            session,
            at_us: 0,
            what: begins,
        });
        if begun.is_err() {
            tracing::warn!("session facts not taken: the queue is full");
            return None;
        }
        let recorder = Recorder(Arc::new(Inner {
            queue,
            session,
            start,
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

    /// The session now streams `mode` in `format` out of `encoder`, a PyroWave stream inside
    /// its `bounds_kbps`.
    pub(crate) fn streams(
        &self,
        mode: Mode,
        format: VideoFormat,
        encoder: &str,
        bounds_kbps: Option<(u32, u32)>,
    ) {
        self.push(
            Instant::now(),
            What::Config(Config {
                width: mode.width as u16,
                height: mode.height as u16,
                refresh_mhz: mode.millihz(),
                codec: format.codec.as_str().to_owned(),
                encoder: encoder.to_owned(),
                upper_kbps: bounds_kbps.map_or_else(|| upper_kbps(mode, format), |b| Some(b.1)),
                lower_kbps: bounds_kbps.map(|b| b.0),
                ..self.0.config.clone()
            }),
        );
    }

    /// The session was given a rate. One it already runs at leaves no entry.
    pub(crate) fn rate(&self, kbps: u32, by: AskedBy) {
        self.push(Instant::now(), What::Rate { kbps, by });
    }

    /// The user fixed the rate of a session the host decides, or chose Automatic again.
    pub(crate) fn chosen(&self, kbps: Option<u32>) {
        self.push(Instant::now(), What::Chosen(kbps));
    }

    /// A train left as `hand_off`.
    pub(crate) fn train(&self, hand_off: &HandOff) {
        self.left(hand_off, Sent::default(), What::Train);
    }

    /// A frame left as `hand_off`, which fills in `sent`'s packets and runs.
    pub(crate) fn sent(&self, hand_off: &HandOff, sent: Sent) {
        self.left(hand_off, sent, What::Sent);
    }

    /// Timed by the end of the last run.
    fn left(&self, hand_off: &HandOff, sent: Sent, what: fn(Sent) -> What) {
        let us = Duration::from_micros(hand_off.runs.end_us().into());
        let left = hand_off
            .started
            .map_or_else(Instant::now, |start| start + us);
        self.push(
            left,
            what(Sent {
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

/// A frame's wait before the encoder, microseconds. `None` where nothing measured it: a driver
/// without the split reports one span for wait and encode, and a repeated picture was not
/// captured.
pub(crate) fn encode_wait(
    queue_us: u32,
    repeat: bool,
    driver: Option<DriverSample>,
) -> Option<u32> {
    match driver {
        Some(DriverSample::Split { pool, .. }) => pool,
        Some(DriverSample::Lump(_)) => None,
        None => (!repeat).then_some(queue_us),
    }
}

/// `(service time, stay)` of a frame in the encoder, microseconds: `own` for the host's encoder.
/// The driver's follow the same rule: the stay counts only where the frame before was still
/// inside, and a repeated picture tells nothing. A driver without the split has neither.
pub(crate) fn encode_times(
    own: (Option<u32>, Option<u32>),
    repeat: bool,
    driver: Option<DriverSample>,
) -> (Option<u32>, Option<u32>) {
    match driver {
        Some(DriverSample::Split {
            encode, service, ..
        }) if !repeat => (Some(service), (encode > service).then_some(encode)),
        Some(_) => (None, None),
        None => own,
    }
}

/// The most `mode` can use in `format`, for a mode with a size.
pub(crate) fn upper_kbps(mode: Mode, format: VideoFormat) -> Option<u32> {
    let kbps = punktfunk_core::abr::stream_ceiling_kbps(
        mode.width,
        mode.height,
        mode.refresh_hz,
        format.codec,
        format.bit_depth,
        format.chroma_format,
    );
    (kbps != u32::MAX).then_some(kbps)
}

/// The record files of one session, by its client's label and its start in unix milliseconds, or
/// of every session. Newest first.
pub(crate) fn record_files(session: Option<(&str, u64)>) -> Vec<std::path::PathBuf> {
    Store::host().find(session)
}

/// Starts the host's one thread for facts, and the one that writes them unless
/// `PUNKTFUNK_ABR_RECORD=0`. Both queues live as long as the host. A test writes no file here.
fn start_host() -> Option<SyncSender<Fact>> {
    let records = super::HostKnobs::get().abr_record && !cfg!(test);
    let writer = records.then(|| {
        let store = Store::host();
        start("punktfunk-abr-file", move |entries| {
            Writer::new(store).run(&entries)
        })
    });
    let writer = writer.flatten();
    start("punktfunk-abr", move |facts| Host::new(writer).run(&facts))
}

/// A thread at the end of a queue.
fn start<T: Send + 'static>(
    name: &str,
    run: impl FnOnce(Receiver<T>) + Send + 'static,
) -> Option<SyncSender<T>> {
    let (queue, items) = sync_channel(QUEUE);
    let spawned = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || run(items));
    spawned
        .inspect_err(|error| tracing::warn!(%error, name, "thread did not start"))
        .ok()
        .map(|_| queue)
}

/// `abr-record [--csv | --replay] <file>`: a session's record as a timeline, as one row per frame,
/// or as a timeline with what the rule decides from its facts.
pub(crate) fn print_record(args: &[String]) -> anyhow::Result<()> {
    use anyhow::Context;
    let (options, files): (Vec<_>, Vec<_>) = args.iter().partition(|a| a.starts_with("--"));
    let options: Vec<&str> = options.iter().map(|o| o.as_str()).collect();
    let print = match options[..] {
        [] => Some(record::timeline as fn(&record::Record) -> String),
        ["--csv"] => Some(record::csv as _),
        ["--replay"] => Some(record::replay as _),
        _ => None,
    };
    let ([file], Some(print)) = (&files[..], print) else {
        anyhow::bail!(
            "usage: punktfunk-host abr-record [--csv | --replay] <file> (records are in {})",
            files::dir().display()
        );
    };
    let bytes = std::fs::read(file).with_context(|| format!("read {file}"))?;
    let record = record::read(&bytes).with_context(|| format!("read {file}"))?;
    let text = print(&record);
    std::io::Write::write_all(&mut std::io::stdout(), text.as_bytes()).context("print the record")
}

/// Every session's state.
struct Host {
    /// `None` when no session leaves a record.
    writer: Option<SyncSender<ToFile>>,
    sessions: HashMap<u64, Session>,
    /// The number a record has for each client address. Two sessions with one share a path.
    paths: HashMap<IpAddr, u16>,
    /// The rule's state of the sessions whose rate the host decides, on the clock that starts at
    /// `epoch`.
    rule: frame_rule::Host,
    epoch: Instant,
}

impl Host {
    fn new(writer: Option<SyncSender<ToFile>>) -> Host {
        Host {
            writer,
            sessions: HashMap::new(),
            paths: HashMap::new(),
            rule: frame_rule::Host::new(None),
            epoch: Instant::now(),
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

    /// Ends each session that is over and has no fact left in the queue. One whose end the full
    /// writer did not take stays for the next sweep.
    fn sweep(&mut self) {
        let (writer, rule) = (self.writer.as_ref(), &mut self.rule);
        self.sessions.retain(|_, session| {
            let shared = &session.shared;
            let drained = session.taken == shared.pushed.load(Ordering::Relaxed);
            match shared.ended.get().copied() {
                Some(at_us) if drained => !session.note(at_us, Entry::End, rule, writer),
                _ => true,
            }
        });
    }

    /// One fact for one session. Makes no blocking call.
    fn take(&mut self, fact: Fact) {
        let Fact {
            session: id,
            at_us,
            what,
        } = fact;
        let what = match what {
            What::Begins(b) => {
                self.sweep();
                let next = (self.paths.len() % usize::from(u16::MAX)) as u16;
                let path = *self.paths.entry(b.address).or_insert(next);
                // Every session shares the host's port. One that begins alone brings its speed.
                if b.decided.is_some() && self.sessions.values().all(|s| s.ruled.is_none()) {
                    self.rule = frame_rule::Host::new(rule_feed::port(b.config.host_link));
                }
                let start_us = b.start.saturating_duration_since(self.epoch).as_micros() as f64;
                let writer = self.writer.as_ref();
                let session = Session::begin(id, *b, path, start_us, &mut self.rule, writer);
                self.sessions.insert(id, session);
                return;
            }
            // The mark that came before this fact is what ends the session.
            What::Ends => return self.sweep(),
            what => what,
        };
        let (writer, rule) = (self.writer.as_ref(), &mut self.rule);
        let Some(session) = self.sessions.get_mut(&id) else {
            return;
        };
        session.taken += 1;
        match what {
            What::Begins(_) | What::Ends => {}
            What::Config(config) => {
                let (path, control) = (session.config.path, session.config.control);
                let config = Config {
                    path,
                    control,
                    ..config
                };
                session.configure(at_us, config, rule, writer);
            }
            What::Rate { kbps, by } => {
                if std::mem::replace(&mut session.rate_kbps, kbps) != kbps {
                    session.note(at_us, Entry::Rate { kbps, by }, rule, writer);
                }
            }
            What::Chosen(fixed) => {
                let control = match fixed {
                    Some(_) => Control::Fixed,
                    None => Control::HostDecides,
                };
                let config = session.config.clone();
                session.configure(at_us, Config { control, ..config }, rule, writer);
                if let Some(kbps) = fixed {
                    session.rate_kbps = kbps;
                    let by = AskedBy::Fixed;
                    session.note(at_us, Entry::Rate { kbps, by }, rule, writer);
                }
            }
            What::Train(sent) => {
                session.frames.train_out = true;
                session.note(at_us, Entry::Train(sent), rule, writer);
            }
            What::Sent(sent) => {
                session.frames.sent(sent.index);
                session.note(at_us, Entry::Sent(sent), rule, writer);
            }
            What::Report(entries) => {
                for entry in entries {
                    if let Some(entry) = session.frames.first_report(entry) {
                        session.note(at_us, entry, rule, writer);
                    }
                }
            }
        }
        self.share_path(id);
    }

    /// Tells a session's send thread whose frames it takes turns with: those of the other sessions
    /// the host decides for on its path.
    fn share_path(&self, id: u64) {
        let Some(own) = self.sessions.get(&id).and_then(|s| s.ruled.as_ref()) else {
            return;
        };
        let near = |&&other: &&u64| other != id && self.rule.one_path(id as u32, other as u32);
        let others = self.sessions.keys().filter(near);
        let others = others.filter_map(|other| self.sessions[other].ruled.as_ref());
        own.decided.share_with(others.map(|r| &*r.decided));
    }
}

/// What the host holds of one session.
struct Session {
    id: u64,
    config: Config,
    rate_kbps: u32,
    frames: SentFrames,
    /// Facts taken off the queue after the begin.
    taken: u64,
    shared: Arc<Shared>,
    /// The writer took the session's opening.
    recorded: bool,
    /// Facts and entries that a full queue lost since the record last said so.
    missing: u32,
    /// For a session whose rate the host decides.
    ruled: Option<Ruled>,
}

/// One session's way through the rule.
struct Ruled {
    feed: RuleFeed,
    told: Told,
    count: Count,
    ask: decided::Ask,
    tails: decided::HeldTails,
    /// A train left, or video did.
    began: bool,
    decided: Arc<Decided>,
}

/// The packets of the frames whose fate is known. A frame's is once its report came, a later
/// frame's came, or the rule gave the reports up. The last two count it lost whole; a report that
/// comes after all brings its packets back.
#[derive(Default)]
struct Count {
    /// Index and packets of each frame that waits for its report, oldest first.
    waiting: VecDeque<(u32, u32)>,
    sent: u32,
    arrived: u32,
}

impl Count {
    /// Packets the socket refused never reached the link.
    fn sent(&mut self, sent: &Sent) {
        let packets = sent.packets.saturating_sub(sent.refused);
        self.waiting.push_back((sent.index, packets));
        if self.waiting.len() > SENT_KEPT {
            self.settle(1);
        }
    }

    fn arrived(&mut self, arrival: &Arrival) {
        let at = self.waiting.iter().position(|w| w.0 == arrival.index);
        self.settle(at.map_or(0, |at| at + 1));
        let packets = arrival.packets.unwrap_or(0).into();
        self.arrived = self.arrived.wrapping_add(packets);
    }

    fn give_up(&mut self) {
        self.settle(self.waiting.len());
    }

    fn settle(&mut self, frames: usize) {
        let packets: u32 = self.waiting.drain(..frames).map(|w| w.1).sum();
        self.sent = self.sent.wrapping_add(packets);
    }
}

impl Ruled {
    /// Steps the rule with `entry` and hands the decision to the session's threads. `Some` when it
    /// belongs in the record.
    fn step(
        &mut self,
        rule: &mut frame_rule::Host,
        at_us: u64,
        entry: &Entry,
        config: &Config,
    ) -> Option<record::Decision> {
        let host = std::mem::replace(rule, frame_rule::Host::new(None));
        let (host, decision) = self.feed.step(host, at_us, entry);
        *rule = host;
        match entry {
            Entry::Train(_) => self.decided.train_told(),
            Entry::Sent(sent) => {
                self.count.sent(sent);
                self.tails.sent(sent.index, at_us);
                self.ask.sent(at_us, sent, config.refresh_mhz);
            }
            Entry::Arrival(arrival) => {
                self.count.arrived(arrival);
                if !self.decided.tails_held() && self.tails.note(arrival) {
                    self.decided.mark_tails_held();
                    tracing::info!(
                        "a packet now follows every frame: the receiver holds a frame's last \
                         packets until the next one"
                    );
                }
                #[cfg(test)]
                self.decided
                    .pauses_us
                    .lock()
                    .unwrap()
                    .extend(arrival.longest_gap_us);
            }
            _ => {}
        }
        let decision = decision?;
        if decision.why == Why::NoReports {
            self.count.give_up();
        }
        self.decided.count(self.count.sent, self.count.arrived);
        self.began |= matches!(entry, Entry::Train(_) | Entry::Sent(_));
        let fixed = config.control == Control::Fixed;
        let target = decided::target_kbps(&decision);
        let ask = self.ask.rate(target, fixed);
        self.decided.decide(&decision, ask, self.began, fixed);
        self.told.take(&decision)
    }
}

impl Session {
    /// `start_us`: the session's start on the rule's clock.
    fn begin(
        id: u64,
        b: Begins,
        path: u16,
        start_us: f64,
        rule: &mut frame_rule::Host,
        writer: Option<&SyncSender<ToFile>>,
    ) -> Session {
        let config = Config {
            path: Some(path),
            ..b.config
        };
        let opens = ToFile::Opens {
            session: id,
            device: b.device,
            started_unix_ms: b.started_unix_ms,
        };
        let recorded = writer.is_some_and(|w| w.try_send(opens).is_ok());
        if writer.is_some() && !recorded {
            tracing::warn!("session record not begun: the writer is behind");
        }
        let mut session = Session {
            id,
            config: config.clone(),
            rate_kbps: 0,
            frames: SentFrames::default(),
            taken: 0,
            shared: b.shared,
            recorded,
            missing: 0,
            ruled: b.decided.map(|decided| Ruled {
                feed: RuleFeed::new(id as u32, start_us),
                told: Told::default(),
                count: Count::default(),
                ask: decided::Ask::default(),
                tails: decided::HeldTails::default(),
                began: false,
                decided,
            }),
        };
        session.note(0, Entry::Config(config), rule, writer);
        session
    }

    /// The session goes on with `config`.
    fn configure(
        &mut self,
        at_us: u64,
        config: Config,
        rule: &mut frame_rule::Host,
        writer: Option<&SyncSender<ToFile>>,
    ) {
        if config != self.config {
            self.config = config.clone();
            self.note(at_us, Entry::Config(config), rule, writer);
        }
    }

    /// Steps the rule with an entry where the host decides, and hands the writer the entry and the
    /// decision. `false` when the writer's full queue did not take the entry.
    fn note(
        &mut self,
        at_us: u64,
        entry: Entry,
        rule: &mut frame_rule::Host,
        writer: Option<&SyncSender<ToFile>>,
    ) -> bool {
        let (ruled, config) = (self.ruled.as_mut(), &self.config);
        let decision = ruled.and_then(|r| r.step(rule, at_us, &entry, config));
        let taken = self.write(at_us, entry, writer);
        if let Some(decision) = decision {
            self.write(at_us, Entry::Decision(decision), writer);
        }
        taken
    }

    /// Hands the writer an entry, after a note of what was lost before it. `false` when the
    /// writer's full queue did not take it.
    fn write(&mut self, at_us: u64, entry: Entry, writer: Option<&SyncSender<ToFile>>) -> bool {
        self.missing += self.shared.missed.swap(0, Ordering::Relaxed);
        let Some(writer) = writer.filter(|_| self.recorded) else {
            return true;
        };
        let send = |entry| {
            let session = self.id;
            let entry = ToFile::Entry {
                session,
                at_us,
                entry,
            };
            writer.try_send(entry).is_ok()
        };
        // The end is tried again at the next sweep.
        let lost = u32::from(entry != Entry::End);
        if self.missing > 0 && send(Entry::Missing(self.missing)) {
            self.missing = 0;
        }
        let taken = self.missing == 0 && send(entry);
        if !taken {
            self.missing += lost;
        }
        taken
    }
}

struct SentFrames {
    /// The newest [`SENT_KEPT`] frames sent, each with the kinds of report already taken for it.
    newest: Vec<Option<(u32, u8)>>,
    /// A train left, and its report did not come yet.
    train_out: bool,
}

impl Default for SentFrames {
    fn default() -> SentFrames {
        SentFrames {
            newest: vec![None; SENT_KEPT],
            train_out: false,
        }
    }
}

impl SentFrames {
    fn sent(&mut self, index: u32) {
        self.newest[index as usize % SENT_KEPT] = Some((index, 0));
    }

    /// `entry` as the record holds it, the first time it comes for a frame that was sent.
    fn first_report(&mut self, entry: report::Entry) -> Option<Entry> {
        let (index, bit, entry) = match entry {
            report::Entry::Frame(a) => (a.index, 1, Entry::Arrival(a)),
            report::Entry::HandedToDecoder(t) => (t.index, 2, Entry::HandedToDecoder(t)),
            report::Entry::PictureOut(t) => (t.index, 4, Entry::PictureOut(t)),
            report::Entry::Train(a) => {
                return std::mem::take(&mut self.train_out).then_some(Entry::TrainArrival(a));
            }
        };
        let (_, taken) = self.newest[index as usize % SENT_KEPT]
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
    let device = ("test", std::net::Ipv4Addr::LOCALHOST.into());
    let recorder = Recorder::on(queue, device, config, (20_000, AskedBy::Host), None);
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
