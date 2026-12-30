//! Client-side file sends (`design/clipboard-and-file-transfer.md`).
//!
//! Per-session task. The embedder names files and folders; this module walks the folders,
//! reads every file itself and pushes each on its own transfer stream: a [`FilePut`], the
//! host's go-ahead, the bytes, the host's word on where the file landed. A send goes one file
//! at a time.
//!
//! A send's streams run on a connection the task dials for that send ([`dial`]), never on
//! the session's. One connection has one congestion window, and input waits whenever
//! file bytes fill the window of the connection that carries it.
//!
//! The stream the session shows still shares the path with a send, so [`Pace`] holds a
//! send to what the path has spare. No file byte crosses the embedder's bridge: it passes
//! paths and reads [`FileEvent`]s.
//!
//! The task also answers what the host asks about files copied here ([`crate::copied`]),
//! on one connection it keeps for that ([`Link`]).

use std::collections::HashMap;
use std::io::{self, Read as _};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::{mpsc, oneshot};

use crate::copied::{self, Copied, Copies, SharedPace};
use crate::quic::v2::msg::V2Message as _;
use crate::quic::v2::{io as v2io, msg, registry};
use crate::quic::{
    clipstream, FileAnswer, FileAsk, FileEntry, FilePut, FILE_ASK_LIST, FILE_ASK_READ,
    FILE_BAD_NAME, FILE_NAME_MAX, FILE_OK, FILE_PATH_PARTS_MAX, FILE_SEND_MAX, FILE_TOO_MANY,
};

/// Bytes read from a file and written to the stream at a time. Small, so [`Pace`] can hold a
/// slow send to an even rate.
const SEND_CHUNK: usize = 16 * 1024;

/// A host this long without an answer or without taking a byte has failed the send.
const STALL: Duration = Duration::from_secs(60);

/// The wait for a file's landing. The host's disk holds the whole file by then, which a slow
/// disk takes minutes for.
const LANDING_WAIT: Duration = Duration::from_secs(600);

/// At most this often the embedder hears how far a send is.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// How often the task looks whether its [`Link`] is still in use. A link nothing used
/// between two looks is closed.
const LINK_LOOK: Duration = Duration::from_secs(30);

/// What the embedder reads of its sends and pulls (`NativeClient::next_file_event`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileEvent {
    /// Bytes of the send handed to the connection so far, of `total`.
    Progress { send: u32, sent: u64, total: u64 },
    /// The send is over. No further event names it.
    Ended { send: u32, report: SendReport },
    /// Bytes of the pull written to this device so far, of `total`.
    Pulling { pull: u32, got: u64, total: u64 },
    /// The pull is over. What it copied is at its destination only for [`SendEnd::Done`].
    /// Any other end is [`SendEnd::Cancelled`] or [`SendEnd::Lost`].
    Pulled { pull: u32, end: SendEnd },
    /// The host's answer to drag ask `ask`: `count` items are being dragged there, and
    /// `seq` names them for a list or a pull. `seq` 0: no files are dragged.
    Dragged { ask: u32, seq: u32, count: u32 },
}

/// How a send went.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendReport {
    pub end: SendEnd,
    /// Files on the host, of `files`.
    pub landed: u32,
    pub files: u32,
    /// Dropped items with a file on the host: a file, or a folder with what was in it.
    pub items: u32,
    /// The name the first of them has on the host.
    pub first: String,
    /// The name of the host's folder they are in, for a person to read.
    pub folder: String,
}

/// Why a send stopped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SendEnd {
    /// Every file is on the host.
    #[default]
    Done,
    /// The embedder cancelled it, or the session ended.
    Cancelled,
    /// The host refused a file or gave up on one: a `FILE_*` status of [`crate::quic`].
    Refused(u8),
    /// A file or folder couldn't be read on this device.
    Unreadable,
    /// The connection or the host stopped answering.
    Lost,
}

/// Embedder → file task.
pub enum FileCommand {
    /// Send `paths`: files, and folders with what is in them. `send` names it in every event.
    Send {
        send: u32,
        paths: Vec<PathBuf>,
    },
    /// Send files the embedder opened, each under the name beside it. For a platform whose
    /// file picker hands out an open file and no path. A file is read from where it stands.
    SendOpen {
        send: u32,
        files: Vec<(std::fs::File, String)>,
    },
    Cancel {
        send: u32,
    },
    /// The files of the copy that offer `seq` announces. The host may ask about them.
    Copied {
        seq: u32,
        paths: Vec<PathBuf>,
    },
    /// Clipboard sharing is off: no copy is answered for.
    Forget,
    /// The host asks about a copy.
    Ask(FileAsk),
    /// What the host's copy of offer `seq` holds at `path`: the copied items for no path.
    List {
        seq: u32,
        path: String,
        told: oneshot::Sender<io::Result<Vec<FileEntry>>>,
    },
    /// The bytes of the host's file at `path` from `offset`, and how many they are.
    Read {
        seq: u32,
        path: String,
        offset: u64,
        told: oneshot::Sender<io::Result<(u64, HostBytes)>>,
    },
    /// Copy the host's item at `path` to `dest` on this device. `pull` names it in every
    /// event, and [`FileCommand::Cancel`] with it stops the pull.
    Pull {
        pull: u32,
        seq: u32,
        path: String,
        dest: PathBuf,
    },
}

/// An answer about the host's copy, for the embedder to await or to block on. It fails
/// when the session ends first.
pub type Told<T> = oneshot::Receiver<io::Result<T>>;

/// A file's bytes from the host. Its connection stays open while this lives, and dropping
/// it ends the host's read of the file.
pub struct HostBytes {
    recv: quinn::RecvStream,
    _in_use: Arc<()>,
}

impl tokio::io::AsyncRead for HostBytes {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.recv).poll_read(cx, buf)
    }
}

/// What a send carries: paths to read, and open files with their names.
type Picked = (Vec<PathBuf>, Vec<(std::fs::File, String)>);

/// A count that rises when the session's video loses packets, for [`Pace`].
pub type VideoLoss = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Bytes a second the video leaves spare on the device's link, for a [`Pace`] toward the
/// device. `None` until the device has measured its link.
pub type Room = Arc<dyn Fn() -> Option<f64> + Send + Sync>;

/// Per-session file task. Runs until the command sender is dropped. `ep` is the endpoint
/// that dialed `conn`, the session's connection.
pub async fn run(
    conn: quinn::Connection,
    ep: quinn::Endpoint,
    events: Sender<FileEvent>,
    mut cmd_rx: UnboundedReceiver<FileCommand>,
    video_loss: VideoLoss,
) {
    let mut cancels: HashMap<u32, oneshot::Sender<()>> = HashMap::new();
    let mut copies = Copies::default();
    let link = Link::default();
    let mut look = tokio::time::interval(LINK_LOOK);
    loop {
        let cmd = tokio::select! {
            cmd = cmd_rx.recv() => cmd,
            _ = look.tick() => {
                link.close_unused();
                continue;
            }
        };
        let Some(cmd) = cmd else { break };
        let (send, picked) = match cmd {
            FileCommand::Send { send, paths } => (send, (paths, Vec::new())),
            FileCommand::SendOpen { send, files } => (send, (Vec::new(), files)),
            FileCommand::Cancel { send } => {
                if let Some(tx) = cancels.remove(&send) {
                    let _ = tx.send(());
                }
                continue;
            }
            FileCommand::Copied { seq, paths } => {
                copies.keep(seq, Copied::new(paths));
                continue;
            }
            FileCommand::Forget => {
                copies.clear();
                continue;
            }
            FileCommand::Ask(ask) => {
                let dialing = (conn.clone(), ep.clone(), video_loss.clone());
                let copied = copies.of(ask.seq);
                tokio::spawn(answer(link.clone(), dialing, ask, copied));
                continue;
            }
            FileCommand::List { seq, path, told } => {
                let asking = (link.clone(), (conn.clone(), ep.clone(), video_loss.clone()));
                let session = conn.clone();
                tokio::spawn(async move {
                    // A session that ends drops `told`, so nobody waits on for the answer.
                    tokio::select! {
                        listed = list_host(&asking, seq, path) => {
                            let _ = told.send(listed);
                        }
                        _ = session.closed() => {}
                    }
                });
                continue;
            }
            FileCommand::Read {
                seq,
                path,
                offset,
                told,
            } => {
                let asking = (link.clone(), (conn.clone(), ep.clone(), video_loss.clone()));
                tokio::spawn(async move {
                    let _ = told.send(read_host(&asking, seq, path, offset).await);
                });
                continue;
            }
            FileCommand::Pull {
                pull,
                seq,
                path,
                dest,
            } => {
                cancels.retain(|_, tx| !tx.is_closed());
                let (cancel_tx, cancel_rx) = oneshot::channel();
                cancels.insert(pull, cancel_tx);
                let asking = (link.clone(), (conn.clone(), ep.clone(), video_loss.clone()));
                let what = (pull, seq, path, dest);
                tokio::spawn(run_pull(asking, what, events.clone(), cancel_rx));
                continue;
            }
        };
        // A send that ended dropped its receiver.
        cancels.retain(|_, tx| !tx.is_closed());
        let (cancel_tx, cancel_rx) = oneshot::channel();
        cancels.insert(send, cancel_tx);
        let session = (conn.clone(), ep.clone());
        let (events, loss) = (events.clone(), video_loss.clone());
        tokio::spawn(run_send(session, send, picked, events, cancel_rx, loss));
    }
}

/// One send to its `Ended` event. A cancel drops the stream in flight, which resets it. A
/// send ends with its session.
async fn run_send(
    (conn, ep): (quinn::Connection, quinn::Endpoint),
    send: u32,
    picked: Picked,
    events: Sender<FileEvent>,
    cancel: oneshot::Receiver<()>,
    video_loss: VideoLoss,
) {
    let mut report = SendReport::default();
    let end = tokio::select! {
        end = push((&conn, &ep), send, picked, &events, &mut report, video_loss) => end,
        _ = cancel => SendEnd::Cancelled,
        _ = conn.closed() => SendEnd::Lost,
    };
    report.end = end;
    let _ = events.send(FileEvent::Ended { send, report });
}

/// The connection one send's files travel on: to the host of `session`, from the socket of
/// `session`. `None` when the host does not answer, or answers with another certificate.
async fn dial(session: &quinn::Connection, ep: &quinn::Endpoint) -> Option<quinn::Connection> {
    let dialing = ep.connect(session.remote_address(), "punktfunk").ok()?;
    let files = tokio::time::timeout(STALL, dialing).await.ok()?.ok()?;
    let host = crate::quic::endpoint::peer_fingerprint;
    (host(&files).is_some() && host(&files) == host(session)).then_some(files)
}

/// The connection the host's asks are answered on, with its pace: dialed for the first
/// answer and kept while answers use it. The session's connection carries input.
#[derive(Clone, Default)]
struct Link(Arc<tokio::sync::Mutex<LinkState>>);

#[derive(Default)]
struct LinkState {
    open: Option<(quinn::Connection, SharedPace)>,
    /// An answer holds one for as long as it runs.
    in_use: Arc<()>,
    /// No answer ran at the last look.
    unused: bool,
}

impl Link {
    /// The connection, dialed if none is open, and the mark of an answer in flight.
    async fn hold(
        &self,
        (session, ep, video_loss): &(quinn::Connection, quinn::Endpoint, VideoLoss),
    ) -> Option<(quinn::Connection, SharedPace, Arc<()>)> {
        let mut state = self.0.lock().await;
        state.unused = false;
        let live = state
            .open
            .take()
            .filter(|(conn, _)| conn.close_reason().is_none());
        let (conn, pace) = match live {
            Some(open) => open,
            None => {
                let conn = dial(session, ep).await?;
                let pace = Pace::new(conn.clone(), video_loss.clone());
                (conn, Arc::new(tokio::sync::Mutex::new(pace)))
            }
        };
        state.open = Some((conn.clone(), pace.clone()));
        Some((conn, pace, state.in_use.clone()))
    }

    /// Closes a connection no answer used since the last call. One that is being dialed
    /// is in use.
    fn close_unused(&self) {
        let Ok(mut state) = self.0.try_lock() else {
            return;
        };
        let idle = Arc::strong_count(&state.in_use) == 1;
        if idle && std::mem::replace(&mut state.unused, idle) {
            if let Some((conn, _)) = state.open.take() {
                conn.close(0u32.into(), b"unused");
            }
        }
    }
}

/// Answers one ask of the host on a stream of the link. `copied` is the copy it names.
async fn answer(
    link: Link,
    dialing: (quinn::Connection, quinn::Endpoint, VideoLoss),
    ask: FileAsk,
    copied: Option<Arc<Copied>>,
) {
    let Some((conn, pace, _in_use)) = link.hold(&dialing).await else {
        return;
    };
    let Ok((mut send, _recv)) = conn.open_bi().await else {
        return;
    };
    let typed = v2io::write_stream_type(&mut send, registry::STREAM_TRANSFER).await;
    if typed.is_ok() {
        let _ = copied::tell(&mut send, &ask, copied, &pace, || true).await;
    }
}

/// The link to the host and what dials it.
type Asking = (Link, (quinn::Connection, quinn::Endpoint, VideoLoss));

fn asking(seq: u32, what: u8, path: String, offset: u64) -> FileAsk {
    FileAsk {
        ask: 0,
        seq,
        what,
        path,
        offset,
    }
}

/// What the host's copy of offer `seq` holds at `path`.
async fn list_host((link, dialing): &Asking, seq: u32, path: String) -> io::Result<Vec<FileEntry>> {
    let held = link.hold(dialing).await;
    let (conn, _pace, _in_use) = held.ok_or(io::ErrorKind::NotConnected)?;
    let (tell, mut recv) = copied::ask(&conn, asking(seq, FILE_ASK_LIST, path, 0)).await?;
    let listed = tokio::time::timeout(STALL, copied::entries(&mut recv, &tell)).await;
    listed.map_err(|_| io::ErrorKind::TimedOut)?
}

/// The bytes of the host's file at `path` from `offset`, and how many they are.
async fn read_host(
    (link, dialing): &Asking,
    seq: u32,
    path: String,
    offset: u64,
) -> io::Result<(u64, HostBytes)> {
    let held = link.hold(dialing).await;
    let (conn, _pace, _in_use) = held.ok_or(io::ErrorKind::NotConnected)?;
    let (tell, recv) = copied::ask(&conn, asking(seq, FILE_ASK_READ, path, offset)).await?;
    Ok((tell.size, HostBytes { recv, _in_use }))
}

/// One pull to its `Pulled` event. A cancel drops it where it stands, which takes what it
/// wrote off the disk. A pull ends with its session.
async fn run_pull(
    (link, dialing): Asking,
    (pull, seq, path, dest): (u32, u32, String, PathBuf),
    events: Sender<FileEvent>,
    cancel: oneshot::Receiver<()>,
) {
    let session = dialing.0.clone();
    let pulling = async {
        let held = link.hold(&dialing).await;
        let (conn, _pace, _in_use) = held.ok_or(io::ErrorKind::NotConnected)?;
        let ask = |what, path, offset| {
            let conn = conn.clone();
            async move { copied::ask(&conn, asking(seq, what, path, offset)).await }
        };
        let mut told = Instant::now();
        let on_got = |got, total| {
            if told.elapsed() >= PROGRESS_EVERY {
                told = Instant::now();
                let _ = events.send(FileEvent::Pulling { pull, got, total });
            }
        };
        copied::pull(ask, &path, &dest, on_got).await
    };
    let end = tokio::select! {
        pulled = pulling => match pulled {
            Ok(()) => SendEnd::Done,
            Err(e) => {
                tracing::debug!(pull, error = %e, "pull of the host's copied files stopped");
                SendEnd::Lost
            }
        },
        _ = cancel => SendEnd::Cancelled,
        _ = session.closed() => SendEnd::Lost,
    };
    let _ = events.send(FileEvent::Pulled { pull, end });
}

/// Sends every file of `picked` in turn, filling `report` as they land.
async fn push(
    (session, ep): (&quinn::Connection, &quinn::Endpoint),
    send: u32,
    picked: Picked,
    events: &Sender<FileEvent>,
    report: &mut SendReport,
    video_loss: VideoLoss,
) -> SendEnd {
    let gathering = tokio::task::spawn_blocking(move || gather(&picked.0, picked.1));
    let entries = match gathering.await {
        Ok(Ok(entries)) => entries,
        Ok(Err(end)) => return end,
        Err(_) => return SendEnd::Unreadable,
    };
    report.files = entries.len() as u32;
    let total: u64 = entries.iter().map(|e| e.size).sum();
    let (mut rest, mut sent) = (total, 0u64);
    let Some(conn) = dial(session, ep).await else {
        return SendEnd::Lost;
    };
    let conn = &conn;
    let mut pace = Pace::new(conn.clone(), video_loss);
    let mut told = Instant::now();
    let mut last_top = String::new();
    for entry in entries {
        let put = FilePut {
            send,
            count: report.files,
            size: entry.size,
            rest,
            name: entry.name,
        };
        let on_sent = |bytes: u64| {
            sent += bytes;
            if told.elapsed() >= PROGRESS_EVERY {
                told = Instant::now();
                let _ = events.send(FileEvent::Progress { send, sent, total });
            }
        };
        let landed = match send_one(conn, &put, entry.source, &mut pace, on_sent).await {
            Ok(landed) => landed,
            Err(end) => return end,
        };
        rest -= entry.size;
        report.landed += 1;
        let top = landed.name.split('/').next().unwrap_or_default();
        if report.items == 0 || top != last_top {
            report.items += 1;
            last_top = top.to_string();
        }
        if report.first.is_empty() {
            report.first = last_top.clone();
        }
        report.folder = landed.folder;
    }
    SendEnd::Done
}

/// A file of a send: where it is here, and the name it travels under.
struct Entry {
    source: Source,
    name: String,
    size: u64,
}

/// Where a file's bytes are: at a path, opened when the file's turn comes, or in a file
/// that is open already.
pub(crate) enum Source {
    Path(PathBuf),
    Open(std::fs::File),
}

/// The files `paths` name, a folder as the files in it by their paths inside it, then the
/// files of `open`. Links and empty folders inside a folder do not travel. Blocking.
fn gather(paths: &[PathBuf], open: Vec<(std::fs::File, String)>) -> Result<Vec<Entry>, SendEnd> {
    let mut entries = Vec::new();
    for path in paths {
        let name = path.file_name().ok_or(SendEnd::Unreadable)?;
        let name = name.to_string_lossy().into_owned();
        // Folders still to read, each with the name its files travel under.
        let mut folders = Vec::new();
        let meta = std::fs::metadata(path).map_err(|_| SendEnd::Unreadable)?;
        if meta.is_dir() {
            folders.push((path.clone(), name));
        } else {
            entries.push(entry(Source::Path(path.clone()), name, meta.len())?);
        }
        while let Some((dir, prefix)) = folders.pop() {
            let listed = std::fs::read_dir(&dir).map_err(|_| SendEnd::Unreadable)?;
            let mut listed: Vec<_> = listed.flatten().collect();
            listed.sort_by_key(std::fs::DirEntry::file_name);
            for child in listed {
                let name = format!("{prefix}/{}", child.file_name().to_string_lossy());
                // `DirEntry::metadata` does not follow a link, so one is neither.
                let meta = child.metadata().map_err(|_| SendEnd::Unreadable)?;
                if meta.is_dir() {
                    folders.push((child.path(), name));
                } else if meta.is_file() {
                    entries.push(entry(Source::Path(child.path()), name, meta.len())?);
                }
            }
            if entries.len() > FILE_SEND_MAX as usize {
                return Err(SendEnd::Refused(FILE_TOO_MANY));
            }
        }
    }
    for (file, name) in open {
        // A pipe has no length to announce: only a regular file travels.
        let meta = file.metadata().ok().filter(std::fs::Metadata::is_file);
        let size = meta.ok_or(SendEnd::Unreadable)?.len();
        entries.push(entry(Source::Open(file), name, size)?);
    }
    if entries.len() > FILE_SEND_MAX as usize {
        return Err(SendEnd::Refused(FILE_TOO_MANY));
    }
    Ok(entries)
}

/// One file to send, refused here if the host could only refuse its name.
fn entry(source: Source, name: String, size: u64) -> Result<Entry, SendEnd> {
    if name.len() > FILE_NAME_MAX || name.split('/').count() > FILE_PATH_PARTS_MAX {
        return Err(SendEnd::Refused(FILE_BAD_NAME));
    }
    Ok(Entry { source, name, size })
}

/// One file on one stream: announce, wait for the go-ahead, write at [`Pace`]'s rate, wait
/// for the landing. `on_sent` hears each write's bytes.
async fn send_one(
    conn: &quinn::Connection,
    put: &FilePut,
    source: Source,
    pace: &mut Pace,
    mut on_sent: impl FnMut(u64),
) -> Result<FileAnswer, SendEnd> {
    let lost = |_: std::io::Error| SendEnd::Lost;
    let (send, mut recv) = conn.open_bi().await.map_err(|_| SendEnd::Lost)?;
    let mut send = Resetting {
        stream: send,
        finished: false,
    };
    v2io::write_stream_type(&mut send.stream, registry::STREAM_TRANSFER)
        .await
        .map_err(lost)?;
    v2io::write_frame(&mut send.stream, &put.encode_v2())
        .await
        .map_err(lost)?;
    let go = read_answer(&mut recv, STALL).await?;
    if go.status != FILE_OK {
        return Err(SendEnd::Refused(go.status));
    }
    let (chunk_tx, mut chunks) = mpsc::channel(4);
    let size = put.size;
    tokio::task::spawn_blocking(move || read_file(source, size, &chunk_tx));
    'file: while let Some(chunk) = chunks.recv().await {
        let chunk = chunk.map_err(|_| SendEnd::Unreadable)?;
        let mut rest = &chunk[..];
        while !rest.is_empty() {
            let (piece, later) = rest.split_at(pace.piece().min(rest.len()));
            match tokio::time::timeout(STALL, send.stream.write_all(piece)).await {
                Ok(Ok(())) => {}
                // The host stopped reading: its second answer says why.
                Ok(Err(quinn::WriteError::Stopped(_))) => break 'file,
                _ => return Err(SendEnd::Lost),
            }
            on_sent(piece.len() as u64);
            pace.wrote(piece.len()).await;
            rest = later;
        }
    }
    send.finished = send.stream.finish().is_ok();
    let landed = read_answer(&mut recv, LANDING_WAIT).await?;
    if landed.status != FILE_OK {
        return Err(SendEnd::Refused(landed.status));
    }
    Ok(landed)
}

/// A send stream that resets when dropped before its last byte, so the host removes what it
/// has of the file. quinn's own drop finishes the stream, which reads as a complete file.
struct Resetting {
    stream: quinn::SendStream,
    finished: bool,
}

impl Drop for Resetting {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.stream.reset(clipstream::cancelled_code());
        }
    }
}

async fn read_answer(recv: &mut quinn::RecvStream, wait: Duration) -> Result<FileAnswer, SendEnd> {
    let frame = tokio::time::timeout(wait, v2io::read_one_frame(recv)).await;
    let (ty, body) = frame.ok().and_then(Result::ok).ok_or(SendEnd::Lost)?;
    msg::decode::<FileAnswer>(ty, &body).map_err(|_| SendEnd::Lost)
}

/// Reads the next `size` bytes of the file at `source` into `chunks`, on a blocking thread. A
/// file that got shorter since it was listed is an error.
pub(crate) fn read_file(
    source: Source,
    size: u64,
    chunks: &mpsc::Sender<std::io::Result<Vec<u8>>>,
) {
    let mut left = size;
    let opened = match source {
        Source::Path(path) => std::fs::File::open(path),
        Source::Open(file) => Ok(file),
    };
    let mut file = match opened {
        Ok(file) => file,
        Err(e) => {
            let _ = chunks.blocking_send(Err(e));
            return;
        }
    };
    while left > 0 {
        let mut chunk = vec![0; SEND_CHUNK.min(left.try_into().unwrap_or(SEND_CHUNK))];
        let read = file.read_exact(&mut chunk);
        left -= chunk.len() as u64;
        let failed = read.is_err();
        // The receiver is gone once the send is cancelled.
        if chunks.blocking_send(read.map(|()| chunk)).is_err() || failed {
            return;
        }
    }
}

/// The rate a send starts at, bytes a second.
const START_RATE: f64 = 256.0 * 1024.0;
/// The rate a crowded path holds a send down to, and the rate of a quiet judgement: too
/// little to crowd an uplink, enough packets to time its round trip.
const MIN_RATE: f64 = 64.0 * 1024.0;
/// The rate a crowded path holds a send toward the device down to: three packets a second.
/// A slow link the video fills has less than `MIN_RATE` spare.
const LOWEST: f64 = 4.0 * 1024.0;
/// How often the rate is judged.
const JUDGE_EVERY: Duration = Duration::from_millis(100);
/// Judgements in one round. The first `QUIET` of them run at `MIN_RATE`.
const ROUND: u32 = 20;
const QUIET: u32 = 2;
/// The step up after a clear judgement, for a send the path has not crowded yet.
const GROW: f64 = 1.25;
/// The step up right after a crowded judgement, so a send meets a limit slowly. The step
/// widens by as much again with every `WIDEN` clear judgements, up to `GROW`.
const GROW_NEAR: f64 = 0.02;
const WIDEN: f64 = 10.0;
/// What a judgement that found a queue or video loss leaves of the rate.
const EASE: f64 = 0.85;
/// A round trip this many seconds over its quiet level is a queue, unless the level
/// itself moves further.
const QUEUE_SLACK: f64 = 0.003;
/// Loss up to this share of the connection's packets is the link's own, not a full queue.
const LOSS_OWN: f64 = 0.02;
/// Seconds a send may add, on average, to the wait of a packet that shares its link.
const WAIT: f64 = 0.0005;
/// Bytes of a full packet on the link.
const PACKET: f64 = 1500.0;
/// Busy judgements a send keeps to its share of a link for, before it climbs again: 11 s
/// the first time. Each climb ends in a short queue that input meets too, so a limit found
/// again within `AGREE` of the last doubles the time, up to `HOLD_MAX`. A limit found
/// elsewhere is the link's own movement or a changed link, and starts over.
const HOLD: u32 = 100;
const HOLD_MAX: u32 = 800;
const AGREE: f64 = 0.15;
/// A queue shows a link's limit when the rate stands at least this near the most the path
/// has carried. That most fades by `FADE` a judgement outside a hold, so an old one is
/// forgotten.
const NEAR: f64 = 0.75;
const FADE: f64 = 0.999;
/// A send toward the device runs beside the video. Its packets fall between a frame's
/// packets and delay the frame's last one, and its first climb ends in a queue the video
/// meets. Such a send starts at `MIN_RATE`, as the video may fill a slow link, climbs by
/// `GROW_BESIDE` and keeps at most `MOST_BESIDE` of a limit, which leaves the video as
/// much room as the send takes.
const GROW_BESIDE: f64 = 1.1;
const MOST_BESIDE: f64 = 0.5;

/// `rate` held to `MOST_BESIDE` of what the video leaves `spare`. The rule finds a limit by
/// its queue, and on a link the video fills that queue costs the video a frame.
fn beside(rate: f64, spare: Option<f64>) -> f64 {
    spare.map_or(rate, |spare| rate.min((MOST_BESIDE * spare).max(LOWEST)))
}

/// The part of `limit` a send takes once it knows the link carries `limit` bytes a second.
/// A packet's time on the link is `PACKET / limit`. On a link filled to the share `s`, a
/// packet that arrives waits `s / (2 (1 - s))` packet times on average, so this is the
/// share that waits `WAIT`: three tenths of 5 Mbit/s, six tenths of 20 Mbit/s. Never more
/// than `EASE`, as a send any nearer a limit meets its queue again.
fn share(limit: f64) -> f64 {
    (2.0 * WAIT / (PACKET / limit + 2.0 * WAIT)).min(EASE)
}
/// A write due sooner than this goes at once, as timers are no finer.
const SLEEP_FROM: Duration = Duration::from_millis(1);
/// A writer that woke late makes up at most this much of its rate at once. A key press
/// waits behind what is made up: 3 ms of the rate is 2 ms of a link filled to six tenths.
const LATE: Duration = Duration::from_millis(3);
/// One write holds what the rate sends in this time: one or two packets on a slow uplink,
/// as input waits behind every packet of a train. At least a packet's worth, at most a
/// chunk.
const PIECE: Duration = Duration::from_millis(1);
const PIECE_MIN: usize = 1200;
/// Readings a new connection's round trip gets to settle in. Its first one is the
/// handshake's, several times the path's, and a rule that took it for the quiet level
/// would see no queue.
const SETTLE: u32 = 10;

/// What one judgement saw since the judgement before it.
struct Seen {
    /// The connection's round trip, seconds.
    rtt: f64,
    /// Packets the connection sent, and how many of its packets it lost.
    sent: u64,
    lost: u64,
    /// What the video lost: see [`VideoLoss`].
    video_lost: u64,
    /// Bytes a second the send wrote.
    carried: f64,
}

/// How fast a send may write. The send shares its path with the session's input and video,
/// so it takes only what is spare, as RFC 6817 describes for a background transfer.
///
/// Every round starts with `QUIET` judgements at `MIN_RATE`. They read what the path does
/// without the send: `level`, the round trip, `stray`, how far that round trip moves
/// between readings, and `ambient`, the video's loss. A busy judgement finds the path
/// crowded when the round trip stands over `level` by more than `stray` explains, when
/// the video loses more than twice `ambient`, or when the connection loses more than
/// `LOSS_OWN` of its packets.
///
/// A clear judgement raises the rate: by `GROW_NEAR` after a crowded one, by more the
/// longer the path stays clear. A queue or video loss eases the rate by `EASE`. Lost
/// packets or a long queue halve it. A queue also shows the link's limit: the send drops
/// to its [`share`] of the last rate that built none, and keeps that for `HOLD` busy
/// judgements or more. A send that climbed straight back would sit at the limit, with a
/// file packet in front of nearly every key press.
struct Rate {
    /// Bytes a second in a busy judgement.
    busy: f64,
    /// Judgements made. Its place in the round says whether the running one is quiet.
    turn: u32,
    /// The quiet round trip in seconds. `None` before the first reading.
    level: Option<f64>,
    stray: f64,
    /// What the video loses in one judgement without the send.
    ambient: f64,
    /// What the video lost in this round's quiet judgements so far.
    quiet_lost: u64,
    /// Clear busy judgements since the last crowded one. `None` before the first crowded.
    calm: Option<f64>,
    /// The rate of the last clear busy judgement: the most the path carried with no queue.
    clear: f64,
    /// The most the path carried with no queue of late: `clear` at its highest, fading.
    limit: f64,
    /// Busy judgements the send still keeps to its share for, and that share's rate.
    hold: u32,
    keep: f64,
    /// The limit the last hold started at, and how long that hold was.
    found: f64,
    span: u32,
    /// The step up before the first crowded judgement, and the most of a limit to keep.
    grow: f64,
    most: f64,
    /// The rate a crowded judgement never eases under.
    floor: f64,
}

impl Rate {
    fn new() -> Rate {
        Rate {
            busy: START_RATE,
            turn: 0,
            level: None,
            stray: 0.0,
            ambient: 0.0,
            quiet_lost: 0,
            calm: None,
            clear: MIN_RATE,
            limit: MIN_RATE,
            hold: 0,
            keep: 0.0,
            found: 0.0,
            span: 0,
            grow: GROW,
            most: EASE,
            floor: MIN_RATE,
        }
    }

    /// The rule for a send toward the device.
    fn beside_video() -> Rate {
        Rate {
            busy: MIN_RATE,
            grow: GROW_BESIDE,
            most: MOST_BESIDE,
            floor: LOWEST,
            ..Rate::new()
        }
    }

    fn quiet(&self) -> bool {
        self.turn % ROUND < QUIET
    }

    /// Bytes a second for the judgement now running. A quiet one never writes faster than
    /// a busy one, or it would fill a link that has less than `MIN_RATE` spare.
    fn now(&self) -> f64 {
        if self.quiet() {
            MIN_RATE.min(self.busy)
        } else {
            self.busy
        }
    }

    /// How far over `level` the round trip may stand before it counts as a queue.
    fn slack(&self) -> f64 {
        QUEUE_SLACK.max(2.0 * self.stray)
    }

    fn judge(&mut self, seen: &Seen) {
        let place = self.turn % ROUND;
        self.turn += 1;
        if place < QUIET {
            self.quiet_lost += seen.video_lost;
            // Only the last quiet judgement reads: by then the send's own queue has drained.
            if place == QUIET - 1 {
                let lost = self.quiet_lost as f64 / f64::from(QUIET);
                if let Some(level) = self.level {
                    self.stray = (seen.rtt - level).abs().max(self.stray * 0.75);
                    self.level = Some((level + seen.rtt) / 2.0);
                    self.ambient += (lost - self.ambient) / 4.0;
                } else {
                    self.level = Some(seen.rtt);
                    self.ambient = lost;
                }
                self.quiet_lost = 0;
            }
            return;
        }
        let over = seen.rtt - self.level.unwrap_or(seen.rtt);
        // One lost packet is no share of a slow send's few.
        let dropped = seen.lost >= 2 && seen.lost as f64 > LOSS_OWN * seen.sent as f64;
        let video = seen.video_lost as f64 > 2.0 * self.ambient + 2.0;
        let queue = over > self.slack();
        if dropped || video || queue {
            let cut = if dropped || over > 4.0 * self.slack() {
                0.5
            } else {
                EASE
            };
            let mut eased = self.busy * cut;
            // A queue met while the send keeps its share, or far under the most the path
            // has carried, is the link's own movement.
            if queue && self.hold == 0 && self.clear >= NEAR * self.limit {
                let agrees = (self.clear / self.found - 1.0).abs() < AGREE;
                self.span = if agrees {
                    (self.span * 2).min(HOLD_MAX)
                } else {
                    HOLD
                };
                self.found = self.clear;
                self.keep = share(self.clear).min(self.most) * self.clear;
                self.hold = self.span;
                eased = eased.min(self.keep);
            }
            self.busy = eased.max(self.floor);
            self.calm = Some(0.0);
            return;
        }
        self.clear = self.busy;
        if self.hold > 0 {
            // An ease inside the hold came from the link's own movement: make it up.
            self.hold -= 1;
            self.busy = (self.busy * (1.0 + GROW_NEAR)).min(self.keep);
            return;
        }
        self.limit = (self.limit * FADE).max(self.busy);
        let step = self.calm.map_or(self.grow, |calm| {
            self.grow.min(1.0 + GROW_NEAR * (1.0 + calm / WIDEN))
        });
        // A rate the writer did not reach is no base to grow from. It is no reason to
        // fall either: a late timer or a busy disk leaves the writer short for a moment.
        if self.busy * step <= seen.carried * 2.0 {
            self.busy *= step;
        }
        self.calm = self.calm.map(|calm| calm + 1.0);
    }
}

/// Paces one connection's file bytes at its [`Rate`], and feeds the rate what the session
/// counts.
pub struct Pace {
    conn: quinn::Connection,
    video_loss: VideoLoss,
    rate: Rate,
    /// The counts at the last judgement: the connection's packets sent and lost, then
    /// the video's loss.
    counted: [u64; 3],
    judged: Instant,
    /// Bytes written since the last judgement.
    written: f64,
    /// When the next write is due at the rate.
    due: Instant,
    /// Readings left for the round trip to settle in, and the last of them.
    settling: u32,
    read: f64,
    /// What the video leaves spare, for a send toward the device.
    room: Option<Room>,
}

impl Pace {
    pub fn new(conn: quinn::Connection, video_loss: VideoLoss) -> Pace {
        let mut pace = Pace {
            conn,
            video_loss,
            rate: Rate::new(),
            counted: [0; 3],
            judged: Instant::now(),
            written: 0.0,
            due: Instant::now(),
            settling: SETTLE,
            read: f64::MAX,
            room: None,
        };
        pace.counted = pace.counts().1;
        pace
    }

    /// The pace of what a host sends a device. A host counts no loss of the video, so the
    /// round trip shows it a queue, and `room` holds it under one where the video fills
    /// the link.
    pub fn beside_video(conn: quinn::Connection, room: Room) -> Pace {
        let mut pace = Pace::new(conn, Arc::new(|| 0));
        pace.rate = Rate::beside_video();
        pace.room = Some(room);
        pace
    }

    /// Bytes a second for the judgement now running.
    fn rate(&self) -> f64 {
        beside(self.rate.now(), self.room.as_ref().and_then(|room| room()))
    }

    /// The connection's round trip in seconds, and the counts as `counted` holds them.
    fn counts(&self) -> (f64, [u64; 3]) {
        let path = self.conn.stats().path;
        let counts = [path.sent_packets, path.lost_packets, (self.video_loss)()];
        (path.rtt.as_secs_f64(), counts)
    }

    /// How many bytes to write at once at the rate.
    pub fn piece(&self) -> usize {
        ((self.rate() * PIECE.as_secs_f64()) as usize).clamp(PIECE_MIN, SEND_CHUNK)
    }

    /// Accounts for `bytes` just written, and waits until the next write is due.
    pub async fn wrote(&mut self, bytes: usize) {
        self.written += bytes as f64;
        let now = Instant::now();
        self.due = due_after(self.due, now, bytes, self.rate());
        if now.duration_since(self.judged) >= JUDGE_EVERY {
            self.judge();
        }
        if self.due.saturating_duration_since(now) >= SLEEP_FROM {
            sleep_until(self.due).await;
        }
    }

    fn judge(&mut self) {
        let (rtt, counted) = self.counts();
        // Until two readings in a row agree, the send stays at its first, quiet rate.
        let moved = (rtt - std::mem::replace(&mut self.read, rtt)).abs() > QUEUE_SLACK;
        self.settling = if moved {
            self.settling.saturating_sub(1)
        } else {
            0
        };
        if self.settling > 0 {
            (self.counted, self.judged, self.written) = (counted, Instant::now(), 0.0);
            return;
        }
        let since = |i: usize| counted[i].wrapping_sub(self.counted[i]);
        let seen = Seen {
            rtt,
            sent: since(0),
            lost: since(1),
            video_lost: since(2),
            carried: self.written / self.judged.elapsed().as_secs_f64(),
        };
        let quiet = self.rate.quiet();
        self.rate.judge(&seen);
        tracing::trace!(
            quiet,
            rate = self.rate.busy as u64,
            carried = seen.carried as u64,
            rtt_us = (seen.rtt * 1e6) as u64,
            level_us = (self.rate.level.unwrap_or(0.0) * 1e6) as u64,
            slack_us = (self.rate.slack() * 1e6) as u64,
            sent = seen.sent,
            lost = seen.lost,
            video_lost = seen.video_lost,
            ambient = self.rate.ambient,
            calm = self.rate.calm.unwrap_or(-1.0),
            hold = self.rate.hold,
            "send pace"
        );
        self.counted = counted;
        self.judged = Instant::now();
        self.written = 0.0;
    }
}

/// Waits until `due` on a thread of the blocking pool: the OS's sleep ends within a
/// millisecond of `due`. The runtime's timer ends with the system tick, on Windows up to
/// 15.6 ms late. A send woken that late writes one packet a tick, about 75 kB/s, and one that
/// made up the whole tick at once would put its bytes in front of a key press.
async fn sleep_until(due: Instant) {
    let slept = tokio::task::spawn_blocking(move || {
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
    });
    let _ = slept.await;
}

/// When the write after one of `bytes` is due at `rate`, given when that one was `due`. A
/// timer that woke the writer late costs no rate: the next writes follow at once, up to
/// [`LATE`] of them.
fn due_after(due: Instant, now: Instant, bytes: usize, rate: f64) -> Instant {
    due.max(now.checked_sub(LATE).unwrap_or(now)) + Duration::from_secs_f64(bytes as f64 / rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes written in a second at `rate` by a writer whose every sleep ends `late` after
    /// it was due.
    fn written_in_a_second(rate: f64, late: Duration) -> f64 {
        let start = Instant::now();
        let (mut now, mut due, mut written) = (start, start, 0.0);
        while now < start + Duration::from_secs(1) {
            written += SEND_CHUNK as f64;
            due = due_after(due, now, SEND_CHUNK, rate);
            if due.saturating_duration_since(now) >= SLEEP_FROM {
                now = due + late;
            }
        }
        written
    }

    #[test]
    fn a_timer_that_wakes_late_costs_no_rate() {
        for rate in [256e3, 4e6, 100e6] {
            for late in [0, 1, 2] {
                let written = written_in_a_second(rate, Duration::from_millis(late));
                let off = (written / rate - 1.0).abs();
                assert!(off < 0.1, "{rate} B/s, {late} ms late: wrote {written}");
            }
        }
        // A writer stalled for a second does not send that second's bytes at once after it.
        let start = Instant::now();
        let due = due_after(start, start + Duration::from_secs(1), SEND_CHUNK, 4e6);
        assert!(due > start + Duration::from_secs(1) - LATE);
    }

    /// A connection to a loopback host, the host's end of it, and what keeps both open.
    async fn loopback() -> (quinn::Connection, quinn::Connection, impl Sized) {
        use crate::quic::endpoint;
        let host = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let local = std::net::Ipv4Addr::LOCALHOST.into();
        let device = endpoint::client_pinned_with_identity(None, None, local);
        let device = device.0.unwrap();
        let (accepted, conn) = tokio::join!(
            async { host.accept().await.unwrap().await.unwrap() },
            async {
                let dialing = device.connect(host.local_addr().unwrap(), "punktfunk");
                dialing.unwrap().await.unwrap()
            },
        );
        (conn, accepted, (host, device))
    }

    /// A send climbs on a runtime whose timers all end with the system tick of Windows, and
    /// writes no more at once than one with fine timers: a key press waits behind it.
    #[tokio::test]
    async fn a_coarse_timer_neither_holds_a_send_down_nor_makes_it_burst() {
        const TICK: Duration = Duration::from_micros(15_600);
        let (conn, _host, _open) = loopback().await;
        // The runtime's clock stands still but for one step a tick.
        tokio::time::pause();
        let ticks = tokio::spawn(async {
            loop {
                let at = Instant::now();
                let tick = tokio::task::spawn_blocking(|| std::thread::sleep(TICK));
                tick.await.unwrap();
                tokio::time::advance(at.elapsed()).await;
            }
        });
        let mut pace = Pace::new(conn, Arc::new(|| 0));
        let start = Instant::now();
        // The last wait's end, and the time the bytes written since then take at the rate.
        let (mut woke, mut since, mut written) = (start, Duration::ZERO, 0);
        while written < 1_000_000 {
            let over = start.elapsed() > Duration::from_secs(8);
            assert!(!over, "wrote {written} bytes in eight seconds");
            let ahead = since.saturating_sub(woke.elapsed());
            assert!(ahead < Duration::from_millis(5), "{ahead:?} at once");
            let (piece, rate, at) = (pace.piece(), pace.rate(), Instant::now());
            pace.wrote(piece).await;
            written += piece;
            since += Duration::from_secs_f64(piece as f64 / rate);
            if at.elapsed() >= SLEEP_FROM {
                (woke, since) = (Instant::now(), Duration::ZERO);
            }
        }
        ticks.abort();
    }

    /// A link the rule sends over: what it carries in bytes a second, its round trip in
    /// seconds, and how far that round trip moves on its own.
    struct Link {
        carries: f64,
        rtt: f64,
        moves: f64,
        /// The share of packets the link loses whatever the send does.
        loses: f64,
        queued: f64,
        /// The longest queue of the run so far, in seconds.
        worst: f64,
        dice: u64,
    }

    impl Link {
        fn open(carries: f64, moves: f64, loses: f64) -> Link {
            Link {
                carries,
                rtt: 0.02,
                moves,
                loses,
                queued: 0.0,
                worst: 0.0,
                dice: 7,
            }
        }

        /// A number in 0..1, the same run every time.
        fn roll(&mut self) -> f64 {
            self.dice = self
                .dice
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.dice >> 33) as f64 / (1u64 << 31) as f64
        }

        /// One judgement's time at `rate`. The queue holds a fifth of a second and drops
        /// what comes over it.
        fn carry(&mut self, rate: f64) -> Seen {
            let secs = JUDGE_EVERY.as_secs_f64();
            self.queued = (self.queued + (rate - self.carries) * secs).max(0.0);
            let over = (self.queued - self.carries * 0.2).max(0.0);
            self.queued -= over;
            self.worst = self.worst.max(self.queued / self.carries);
            let sent = rate * secs / 1200.0;
            let own = (sent * self.loses + self.roll()) as u64;
            Seen {
                rtt: self.rtt + self.queued / self.carries + self.moves * self.roll(),
                sent: sent as u64,
                lost: own + (over / 1200.0) as u64,
                video_lost: (100.0 * self.loses + self.roll()) as u64,
                carried: rate,
            }
        }

        /// Runs the rule for `secs`. Gives the mean rate of the second half, in bytes a
        /// second, and the longest queue of that half, in seconds.
        fn run(&mut self, secs: u32) -> (f64, f64) {
            self.run_rule(Rate::new(), secs)
        }

        fn run_rule(&mut self, mut rule: Rate, secs: u32) -> (f64, f64) {
            let (mut sum, mut worst) = (0.0, 0.0f64);
            for turn in 0..secs * 10 {
                let rate = rule.now();
                let seen = self.carry(rate);
                rule.judge(&seen);
                if turn >= secs * 5 {
                    sum += rate;
                    worst = worst.max(self.queued / self.carries);
                }
            }
            (sum / f64::from(secs * 5), worst)
        }
    }

    #[test]
    fn a_send_takes_what_a_link_has_spare_and_no_more() {
        // An open path is used within seconds.
        let (rate, _) = Link::open(1e9, 0.0, 0.0).run(8);
        assert!(rate > 100e6, "open path: {rate} B/s");
        // A 12 Mbit/s uplink is found, and the send keeps to its share of it.
        let (rate, queue) = Link::open(1.5e6, 0.0, 0.0).run(60);
        assert!((0.35..0.6).contains(&(rate / 1.5e6)), "uplink: {rate} B/s");
        assert!(queue < 0.012, "uplink: {queue} s queued");
        assert!((share(1.5e6) - 0.5).abs() < 0.01 && share(125e6) == EASE);
        // A round trip that moves 16 ms on its own and a link that loses 0.7 % of its
        // packets do not hold a send at the floor.
        let (rate, _) = Link::open(1e9, 0.016, 0.007).run(60);
        assert!(rate > 50e6, "noisy path: {rate} B/s");
        let (rate, queue) = Link::open(1.5e6, 0.016, 0.007).run(120);
        assert!(rate > 0.2 * 1.5e6, "noisy uplink: {rate} B/s");
        assert!(queue < 0.05, "noisy uplink: {queue} s queued");
    }

    #[test]
    fn a_send_beside_the_video_leaves_it_half_the_room() {
        // The first climb ends in the longest queue of a run. Where a climb's steps fall
        // around the limit decides how long, so the longest over several limits counts.
        let (mut short, mut long) = (0.0f64, 0.0f64);
        for spare in (20..40).map(|mb| f64::from(mb) * 1e6) {
            let (mut plain, mut beside) =
                (Link::open(spare, 0.0, 0.0), Link::open(spare, 0.0, 0.0));
            let (rate, _) = plain.run(60);
            assert!(rate > 0.7 * spare, "plain: {rate} of {spare} B/s");
            let (rate, _) = beside.run_rule(Rate::beside_video(), 60);
            assert!(
                (0.4..0.55).contains(&(rate / spare)),
                "beside: {rate} of {spare} B/s"
            );
            (short, long) = (short.max(beside.worst), long.max(plain.worst));
        }
        assert!(short < 0.6 * long, "{short} s beside, {long} s plain");
    }

    #[test]
    fn a_send_stays_under_the_floor_where_a_link_has_less_spare() {
        // 0.3 Mbit/s spare beside the video: less than a quiet judgement writes at on a
        // faster link.
        let (rate, queue) = Link::open(40e3, 0.0, 0.0).run_rule(Rate::beside_video(), 120);
        assert!(rate < 0.5 * 40e3, "{rate} B/s of 40 kB/s spare");
        // A packet is 0.03 s of this link. The queue stays far from the 0.2 s that drop.
        assert!(queue < 0.1, "{queue} s queued");
        // What the host knows of the link holds the send before any queue shows.
        assert_eq!(beside(1e6, None), 1e6);
        assert_eq!(beside(1e6, Some(40e3)), 20e3);
        assert_eq!(beside(1e6, Some(0.0)), LOWEST);
    }

    /// A new folder under the temp folder, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("pf-files-{}-{tag}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A file's pull asks for its bytes alone. A folder's asks for its lists too.
    #[tokio::test]
    async fn a_pull_of_one_file_lists_no_folder() {
        let (scratch, dest) = (Scratch::new("pull-from"), Scratch::new("pull-to"));
        scratch.write("Photos/2026/a.jpg", b"picture");
        scratch.write("Photos/note.txt", b"hello");
        let copied = Arc::new(Copied::new(vec![scratch.0.join("Photos")]));
        let (conn, host, _open) = loopback().await;
        let pace = Pace::new(host.clone(), Arc::new(|| 0));
        let pace: SharedPace = Arc::new(tokio::sync::Mutex::new(pace));
        tokio::spawn(async move {
            while let Ok((mut send, mut recv)) = host.accept_bi().await {
                v2io::read_stream_type(&mut recv).await.unwrap();
                let (ty, body) = v2io::read_one_frame(&mut recv).await.unwrap();
                let ask = copied::asked(ty, &body).unwrap();
                let held = Some(copied.clone());
                copied::tell(&mut send, &ask, held, &pace, || true)
                    .await
                    .unwrap();
            }
        });
        let asks = std::sync::Mutex::new(Vec::new());
        let pull = async |path: &str, to: &str| {
            let ask = |what, path: String, offset| {
                asks.lock().unwrap().push((what, path.clone()));
                let conn = conn.clone();
                async move { copied::ask(&conn, asking(1, what, path, offset)).await }
            };
            let pulled = copied::pull(ask, path, &dest.0.join(to), |_, _| {}).await;
            (pulled, std::mem::take(&mut *asks.lock().unwrap()))
        };

        let (pulled, asked) = pull("Photos/2026/a.jpg", "a.jpg").await;
        pulled.unwrap();
        assert_eq!(asked, [(FILE_ASK_READ, "Photos/2026/a.jpg".to_owned())]);
        assert_eq!(std::fs::read(dest.0.join("a.jpg")).unwrap(), b"picture");

        let (pulled, asked) = pull("Photos", "Photos").await;
        pulled.unwrap();
        let lists = asked.iter().filter(|(what, _)| *what == FILE_ASK_LIST);
        assert_eq!((asked.len(), lists.count()), (5, 2), "{asked:?}");
        let note = std::fs::read(dest.0.join("Photos/note.txt")).unwrap();
        assert_eq!(note, b"hello");

        let (pulled, _) = pull("Photos/gone.txt", "gone.txt").await;
        assert_eq!(pulled.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(!dest.0.join("gone.txt").exists());
    }

    #[test]
    fn a_folder_travels_as_its_files_by_their_paths_inside_it() {
        let scratch = Scratch::new("gather");
        let loose = scratch.write("loose.txt", b"12345");
        scratch.write("Photos/b.jpg", b"bb");
        scratch.write("Photos/2026/a.jpg", b"a");
        std::fs::create_dir(scratch.0.join("Photos/empty")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&loose, scratch.0.join("Photos/link.txt")).unwrap();
        let entries = gather(&[loose.clone(), scratch.0.join("Photos")], vec![]).unwrap();
        let mut names: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.size)).collect();
        names.sort_unstable();
        let want = [
            ("Photos/2026/a.jpg", 1),
            ("Photos/b.jpg", 2),
            ("loose.txt", 5),
        ];
        assert_eq!(names, want);
        assert_eq!(
            entries[0].name, "loose.txt",
            "dropped items keep their order"
        );
        assert_eq!(
            gather(&[scratch.0.join("missing")], vec![]).err(),
            Some(SendEnd::Unreadable)
        );
    }

    #[test]
    fn an_open_file_travels_under_the_name_given_with_it() {
        let scratch = Scratch::new("open");
        let open = std::fs::File::open(scratch.write("7", b"12345")).unwrap();
        let entries = gather(&[], vec![(open, "report.pdf".into())]).unwrap();
        let Entry { source, name, size } = entries.into_iter().next().unwrap();
        assert_eq!((name.as_str(), size), ("report.pdf", 5));
        // Its bytes come from the open file: the path it was opened at is not asked again.
        std::fs::remove_file(scratch.0.join("7")).unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        read_file(source, size, &tx);
        assert_eq!(rx.try_recv().unwrap().unwrap(), b"12345");
        // Windows opens no folder as a file, so none is handed in there.
        let folder = std::fs::File::open(&scratch.0);
        assert_eq!(folder.is_ok(), cfg!(unix));
        if let Ok(folder) = folder {
            let end = gather(&[], vec![(folder, "folder".into())]).err();
            assert_eq!(end, Some(SendEnd::Unreadable));
        }
    }

    #[test]
    fn a_name_the_host_could_only_refuse_stops_the_send_here() {
        let deep = vec!["d"; FILE_PATH_PARTS_MAX + 1].join("/");
        let refused = Some(SendEnd::Refused(FILE_BAD_NAME));
        assert_eq!(entry(Source::Path(PathBuf::new()), deep, 0).err(), refused);
        let long = "x".repeat(FILE_NAME_MAX + 1);
        assert_eq!(entry(Source::Path(PathBuf::new()), long, 0).err(), refused);
        assert!(entry(Source::Path(PathBuf::new()), "a/b.txt".into(), 0).is_ok());
    }
}
