//! The host's end of a send: a device pushes files, one transfer stream each.
//!
//! The streams arrive on a connection the device opens for its files, beside its session
//! ([`serve`]). The certificate the device shows on both ties that connection to the
//! session's [`Receiver`]. A stream about copied files goes to the session's
//! [`Plane`](crate::copies::Plane). Each other stream's [`FilePut`] goes to
//! [`Receiver::receive`],
//! which checks the right, the setting, the name and the count, then hands the stream's bytes
//! to a blocking thread. That thread runs as the person whose desktop is streamed ([`Desk`]),
//! checks the room on their disk and lands the file ([`crate::landing`]). The host answers
//! twice: before the bytes, and with where the file is.
//!
//! The right is read again at every chunk, so a revoke stops a file that is arriving.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use punktfunk_core::copied::{self, SharedPace};
use punktfunk_core::files::{Pace, Room};
use punktfunk_core::quic::v2::io as v2io;
use punktfunk_core::quic::v2::msg::{self, V2Message};
use punktfunk_core::quic::{
    clipstream, endpoint, FileAnswer, FilePut, FileTell, FILE_BAD_NAME, FILE_FAILED, FILE_NOBODY,
    FILE_NOT_PERMITTED, FILE_NO_ROOM, FILE_OFF, FILE_OK, FILE_SEND_MAX, FILE_TOO_MANY,
    GRANT_CLIPBOARD,
};
use tokio::sync::{mpsc, oneshot};

use crate::copies::Plane;
use crate::landing::{self, Folder};

/// Bytes the disk keeps free after a send.
const SPARE_BYTES: u64 = 1 << 30;

/// A stream this long without a byte is given up, so a device that went away frees its file.
const IDLE: Duration = Duration::from_secs(60);

/// Sends a session remembers the folders of. A device runs one or two at a time.
const SENDS_KEPT: usize = 16;

/// Batches that wait for the disk. A slow disk then holds the stream back, not memory.
const CHUNKS_QUEUED: usize = 16;

/// Chunks of a stream handed to the disk thread at once. A chunk is one packet's worth, and
/// a thread woken for every packet takes a fast link's file at a few megabytes a second.
const BATCH: usize = 32;

/// The sessions that run on this host, each with the receiver of its device's sends.
static SESSIONS: Mutex<Vec<(quinn::Connection, Receiver)>> = Mutex::new(Vec::new());

fn sessions() -> std::sync::MutexGuard<'static, Vec<(quinn::Connection, Receiver)>> {
    SESSIONS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Serves a connection a device opened for its files. `first` is the connection's first
/// stream, with the stream's type read. The connection ends with the device's session. A
/// device with no session here, or one that showed no certificate, is closed at once.
pub async fn serve(conn: quinn::Connection, first: (quinn::SendStream, quinn::RecvStream)) {
    let device = endpoint::peer_fingerprint(&conn);
    let of_device = |(session, _): &&(quinn::Connection, Receiver)| {
        device.is_some() && endpoint::peer_fingerprint(session) == device
    };
    // The device's newest session, should it hold two.
    let found = sessions().iter().rev().find(of_device).cloned();
    let Some((session, files)) = found else {
        conn.close(0u32.into(), b"no session");
        return;
    };
    // What the host answers about its own copied files goes out at this connection's pace.
    let pace = Pace::beside_video(conn.clone(), files.room.clone());
    let pace: SharedPace = Arc::new(tokio::sync::Mutex::new(pace));
    tokio::spawn(take_stream(first, files.clone(), pace.clone(), true));
    loop {
        tokio::select! {
            _ = session.closed() => break,
            next = conn.accept_bi() => match next {
                Ok(stream) => {
                    tokio::spawn(take_stream(stream, files.clone(), pace.clone(), false));
                }
                Err(_) => return,
            },
        }
    }
    conn.close(0u32.into(), b"session ended");
}

/// One stream of a device's file connection, by its first frame: a file the device sends,
/// the device's ask about a copy of the host, or its answer to an ask of the host. `typed`
/// says the stream's type is read already.
async fn take_stream(
    (mut send, mut recv): (quinn::SendStream, quinn::RecvStream),
    files: Receiver,
    pace: SharedPace,
    typed: bool,
) {
    let first = async {
        if !typed {
            clipstream::read_stream_header(&mut recv).await?;
        }
        v2io::read_one_frame(&mut recv).await
    };
    let Ok((ty, body)) = first.await else {
        let _ = send.reset(clipstream::cancelled_code());
        return;
    };
    if let Some(ask) = copied::asked(ty, &body) {
        files.plane.tell(&mut send, &ask, &pace).await;
    } else if let Ok(tell) = msg::decode::<FileTell>(ty, &body) {
        files.plane.answered(tell, recv);
    } else if let Ok(put) = msg::decode::<FilePut>(ty, &body) {
        files.receive(send, recv, put).await;
    } else {
        let _ = send.reset(clipstream::cancelled_code());
    }
}

/// How this host reaches the person whose desktop is streamed. The function runs a job as
/// them, on the calling thread, with the folder their sent files land in. It returns false,
/// and runs nothing, when nobody is signed in.
#[derive(Clone)]
pub struct Desk(Arc<DeskFn>);

type DeskFn = dyn Fn(&mut dyn FnMut(&Path)) -> bool + Send + Sync;

impl Desk {
    pub fn new(run: impl Fn(&mut dyn FnMut(&Path)) -> bool + Send + Sync + 'static) -> Desk {
        Desk(Arc::new(run))
    }
}

/// A session's end of the sends its device makes.
#[derive(Clone)]
pub struct Receiver {
    desk: Desk,
    /// The session's live grant mask.
    grants: Arc<AtomicU32>,
    /// Whether the host's setting takes files, as the session began.
    takes_files: bool,
    sends: Arc<Mutex<Sends>>,
    /// The session's copied files.
    plane: Arc<Plane>,
    /// What the session's video leaves spare on the device's link.
    room: Room,
}

impl Receiver {
    /// `enabled` is the device's clipboard switch, as the session's control task keeps it.
    pub fn new(
        desk: Desk,
        grants: Arc<AtomicU32>,
        enabled: Arc<std::sync::atomic::AtomicBool>,
        takes_files: bool,
        room: Room,
    ) -> Receiver {
        Receiver {
            desk,
            plane: Plane::new(grants.clone(), enabled, takes_files),
            grants,
            takes_files,
            sends: Arc::default(),
            room,
        }
    }

    /// The session's copied files, for its clipboard coordinator.
    pub fn plane(&self) -> Arc<Plane> {
        self.plane.clone()
    }

    /// Takes the files that the device of `session` sends, until `session` closes.
    pub fn attend(self, session: &quinn::Connection) {
        let session = session.clone();
        sessions().push((session.clone(), self));
        tokio::spawn(async move {
            session.closed().await;
            let ended = session.stable_id();
            sessions().retain(|(live, _)| live.stable_id() != ended);
        });
    }

    fn permitted(&self) -> bool {
        self.grants.load(Ordering::Relaxed) & GRANT_CLIPBOARD != 0
    }

    /// Takes the file `put` announces from its stream, and answers on it.
    async fn receive(self, mut send: quinn::SendStream, mut recv: quinn::RecvStream, put: FilePut) {
        let outcome = self.take(&mut send, &mut recv, &put).await;
        match &outcome {
            Ok(_) => self.count_landed(&put),
            Err(Stop::Gone) => tracing::debug!(send = put.send, "send cancelled by its device"),
            Err(Stop::Refused(status)) => {
                tracing::info!(send = put.send, status, "sent file refused");
            }
        }
        let answer = match outcome {
            Ok(landed) => landed,
            Err(Stop::Refused(status)) => refusal(status),
            // The device reset the stream: nobody reads an answer.
            Err(Stop::Gone) => return,
        };
        let _ = v2io::write_frame(&mut send, &answer.encode_v2()).await;
    }

    /// Checks `put`, says so, and moves the bytes that follow to the disk.
    async fn take(
        &self,
        send: &mut quinn::SendStream,
        recv: &mut quinn::RecvStream,
        put: &FilePut,
    ) -> Result<FileAnswer, Stop> {
        let parts = self.check(put).map_err(Stop::Refused)?;
        let (chunk_tx, chunk_rx) = mpsc::channel(CHUNKS_QUEUED);
        let (ready_tx, ready_rx) = oneshot::channel();
        let (me, announced) = (self.clone(), put.clone());
        let disk =
            tokio::task::spawn_blocking(move || me.write(&announced, &parts, ready_tx, chunk_rx));
        let landed = |disk: tokio::task::JoinHandle<Result<FileAnswer, u8>>| async {
            disk.await
                .unwrap_or(Err(FILE_FAILED))
                .map_err(Stop::Refused)
        };
        if ready_rx.await.is_err() {
            // The disk thread ended before the file opened, and returns why.
            return landed(disk).await;
        }
        let go = refusal(FILE_OK).encode_v2();
        if v2io::write_frame(send, &go).await.is_err() {
            return Err(Stop::Gone);
        }
        let stopped = loop {
            let mut chunks: [_; BATCH] = Default::default();
            let read = match tokio::time::timeout(IDLE, recv.read_chunks(&mut chunks)).await {
                Ok(Ok(Some(read))) => read,
                Ok(Ok(None)) => break None,
                Ok(Err(_)) => break Some(Stop::Gone),
                Err(_) => break Some(Stop::Refused(FILE_FAILED)),
            };
            if !self.permitted() {
                break Some(Stop::Refused(FILE_NOT_PERMITTED));
            }
            if chunk_tx.send(Some(chunks[..read].concat())).await.is_err() {
                // The disk thread gave up on the file, and returns why.
                let _ = recv.stop(clipstream::cancelled_code());
                return landed(disk).await;
            }
        };
        match stopped {
            // Every byte is in: the disk thread lands the file on this word alone.
            None => {
                let _ = chunk_tx.send(None).await;
                landed(disk).await
            }
            // Without that word the disk thread removes what it wrote.
            Some(stop) => {
                let _ = recv.stop(clipstream::cancelled_code());
                drop(chunk_tx);
                let _ = disk.await;
                Err(stop)
            }
        }
    }

    /// What can be refused before a thread is spent: the right, the setting, the name and
    /// the count. The name comes back as its safe components.
    fn check(&self, put: &FilePut) -> Result<Vec<String>, u8> {
        if !self.permitted() {
            return Err(FILE_NOT_PERMITTED);
        }
        if !self.takes_files {
            return Err(FILE_OFF);
        }
        let parts = landing::safe_path(&put.name).ok_or(FILE_BAD_NAME)?;
        let counted = (1..=FILE_SEND_MAX).contains(&put.count);
        if !counted || !self.sends().admit(put.send, put.count) {
            return Err(FILE_TOO_MANY);
        }
        Ok(parts)
    }

    /// The disk thread of one file: as the desktop's user, from the room check to the landing.
    fn write(
        &self,
        put: &FilePut,
        parts: &[String],
        ready: oneshot::Sender<()>,
        mut chunks: mpsc::Receiver<Option<Vec<u8>>>,
    ) -> Result<FileAnswer, u8> {
        let mut outcome = Err(FILE_NOBODY);
        let mut ready = Some(ready);
        (self.desk.0)(&mut |dir| {
            outcome = self.write_in(dir, put, parts, &mut ready, &mut chunks);
        });
        outcome
    }

    fn write_in(
        &self,
        dir: &Path,
        put: &FilePut,
        parts: &[String],
        ready: &mut Option<oneshot::Sender<()>>,
        chunks: &mut mpsc::Receiver<Option<Vec<u8>>>,
    ) -> Result<FileAnswer, u8> {
        let folder = Folder::open(dir).map_err(failed)?;
        let needed = put.rest.max(put.size).saturating_add(SPARE_BYTES);
        if folder.free_bytes().map_err(failed)? < needed {
            return Err(FILE_NO_ROOM);
        }
        let mut partial = folder.begin(put.size).map_err(failed)?;
        if let Some(ready) = ready.take() {
            let _ = ready.send(());
        }
        loop {
            match chunks.blocking_recv() {
                Some(Some(bytes)) => partial.write(&bytes).map_err(failed)?,
                Some(None) => break,
                // The stream ended early. Dropping `partial` removes the file.
                None => return Err(FILE_FAILED),
            }
        }
        let (name, folders) = parts.split_last().ok_or(FILE_BAD_NAME)?;
        let under = self.place(&folder, put.send, folders).map_err(failed)?;
        let landed = partial.land(&under, name).map_err(failed)?;
        let path = under.iter().map(|part| part.to_string_lossy());
        let path: Vec<_> = path.chain([landed.as_str().into()]).collect();
        Ok(FileAnswer {
            status: FILE_OK,
            name: path.join("/"),
            folder: folder.name(),
        })
    }

    /// The folder inside the target for a file below `folders`: the new folder this send made
    /// for the first of them, then the rest. Empty for a file dropped by itself.
    fn place(&self, folder: &Folder, send: u32, folders: &[String]) -> io::Result<PathBuf> {
        let Some((top, below)) = folders.split_first() else {
            return Ok(PathBuf::new());
        };
        let mut sends = self.sends();
        let tops = &mut sends.of(send).tops;
        let landed = match tops.get(top) {
            Some(landed) => landed.clone(),
            None => {
                let landed = folder.new_folder(top)?;
                tops.insert(top.clone(), landed.clone());
                landed
            }
        };
        Ok(below
            .iter()
            .fold(PathBuf::from(landed), |p, part| p.join(part)))
    }

    /// Logs a send once its last file is in. File names stay out of the log.
    fn count_landed(&self, put: &FilePut) {
        let mut sends = self.sends();
        let send = sends.of(put.send);
        send.landed += 1;
        send.bytes += put.size;
        if send.landed == put.count {
            tracing::info!(files = send.landed, bytes = send.bytes, "send received");
        }
    }

    fn sends(&self) -> std::sync::MutexGuard<'_, Sends> {
        self.sends.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Why a file did not land.
enum Stop {
    /// The host refused or gave up, with a `FILE_*` status for the device.
    Refused(u8),
    /// The device reset the stream.
    Gone,
}

fn refusal(status: u8) -> FileAnswer {
    FileAnswer {
        status,
        ..FileAnswer::default()
    }
}

/// The status for a disk error, which goes to the log.
fn failed(e: io::Error) -> u8 {
    tracing::warn!(error = %e, "sent file not written");
    match e.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => FILE_NO_ROOM,
        _ => FILE_FAILED,
    }
}

/// What a session knows of each send: how many files it has had, and the folders it made.
#[derive(Default)]
struct Sends(HashMap<u32, SendState>);

#[derive(Default)]
struct SendState {
    seen: u32,
    landed: u32,
    bytes: u64,
    /// A dropped folder's name as sent, to the name its new folder got.
    tops: HashMap<String, String>,
}

impl Sends {
    /// The state of `send`. A new one past [`SENDS_KEPT`] takes the oldest's place.
    fn of(&mut self, send: u32) -> &mut SendState {
        if !self.0.contains_key(&send)
            && self.0.len() >= SENDS_KEPT
            && let Some(oldest) = self.0.keys().min().copied()
        {
            self.0.remove(&oldest);
        }
        self.0.entry(send).or_default()
    }

    /// Counts one more file of `send`. False once it has had the `count` it announced.
    fn admit(&mut self, send: u32, count: u32) -> bool {
        let state = self.of(send);
        state.seen += 1;
        state.seen <= count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::landing::tests::Scratch;
    use punktfunk_core::copied::Copied;
    use punktfunk_core::files::{self, FileCommand, FileEvent, SendEnd, SendReport};
    use punktfunk_core::quic::v2::registry::STREAM_TRANSFER;
    use punktfunk_core::quic::{
        endpoint, FileAsk, CLIP_FETCH_OK, CLIP_FETCH_STALE, CLIP_FETCH_UNAVAILABLE, FILE_ASK_LIST,
        FILE_ASK_READ, GRANT_ALL,
    };

    const HANG: Duration = Duration::from_secs(20);

    /// A host's receiver beside a loopback session, with the device's real file task and a
    /// bare file connection of the device for hand-made streams.
    struct Rig {
        /// The folder of the desktop's user.
        host: Scratch,
        /// Files on the device.
        device: Scratch,
        grants: Arc<AtomicU32>,
        conn: quinn::Connection,
        cmd: mpsc::UnboundedSender<FileCommand>,
        events: Arc<Mutex<std::sync::mpsc::Receiver<FileEvent>>>,
        next_send: u32,
        /// The address the host listens on.
        addr: std::net::SocketAddr,
        session: quinn::Connection,
        /// The host's end of the session, and the session's copied files.
        host_conn: quinn::Connection,
        plane: Arc<Plane>,
        /// The device's clipboard switch.
        enabled: Arc<std::sync::atomic::AtomicBool>,
        _endpoints: (quinn::Endpoint, quinn::Endpoint),
    }

    /// The device's clipboard task as far as files go: an ask of the host goes to the
    /// device's file task.
    async fn forward_asks(session: quinn::Connection, cmd: mpsc::UnboundedSender<FileCommand>) {
        while let Ok((_send, mut recv)) = session.accept_bi().await {
            let _ = clipstream::read_stream_header(&mut recv).await;
            let asked = v2io::read_one_frame(&mut recv).await.ok();
            if let Some(ask) = asked.and_then(|(ty, body)| copied::asked(ty, &body)) {
                let _ = cmd.send(FileCommand::Ask(ask));
            }
        }
    }

    /// A device's endpoint. The device shows a certificate of its own.
    fn device() -> quinn::Endpoint {
        let (cert, key) = endpoint::generate_identity().unwrap();
        let local = std::net::Ipv4Addr::LOCALHOST.into();
        let pinned = endpoint::client_pinned_with_identity(None, Some((&cert, &key)), local);
        pinned.0.unwrap()
    }

    /// The host's accepts past the session's: each connection is one for files.
    async fn accept_files(server: quinn::Endpoint) {
        while let Some(incoming) = server.accept().await {
            tokio::spawn(async move {
                let Ok(conn) = incoming.await else { return };
                let Ok((send, mut recv)) = conn.accept_bi().await else {
                    return;
                };
                if clipstream::read_stream_header(&mut recv).await.is_ok() {
                    serve(conn, (send, recv)).await;
                }
            });
        }
    }

    /// `signed_in` false is a host with nobody at its desktop.
    async fn rig(tag: &str, takes_files: bool, signed_in: bool) -> Rig {
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let dialer = device();
        let addr = server.local_addr().unwrap();
        let (host_conn, session) = tokio::join!(
            async { server.accept().await.unwrap().await.unwrap() },
            async { dialer.connect(addr, "punktfunk").unwrap().await.unwrap() },
        );
        let host = Scratch::new(&format!("{tag}-host"));
        let dir = host.0.clone();
        let desk = Desk::new(move |job| {
            if signed_in {
                job(&dir);
            }
            signed_in
        });
        let grants = Arc::new(AtomicU32::new(GRANT_ALL));
        let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let room: Room = Arc::new(|| None);
        let files = Receiver::new(desk, grants.clone(), enabled.clone(), takes_files, room);
        let plane = files.plane();
        plane.set_wanted(true);
        files.attend(&host_conn);
        tokio::spawn(accept_files(server.clone()));
        let (ev_tx, ev_rx) = std::sync::mpsc::channel();
        let (cmd, cmd_rx) = mpsc::unbounded_channel();
        tokio::spawn(forward_asks(session.clone(), cmd.clone()));
        let task = files::run(
            session.clone(),
            dialer.clone(),
            ev_tx,
            cmd_rx,
            Arc::new(|| 0),
        );
        tokio::spawn(task);
        let conn = dialer.connect(addr, "punktfunk").unwrap().await.unwrap();
        Rig {
            host,
            device: Scratch::new(&format!("{tag}-device")),
            grants,
            conn,
            cmd,
            events: Arc::new(Mutex::new(ev_rx)),
            next_send: 1,
            addr,
            session,
            host_conn,
            plane,
            enabled,
            _endpoints: (server, dialer),
        }
    }

    impl Rig {
        fn on_device(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.device.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }

        fn start(&mut self, paths: &[PathBuf]) -> u32 {
            let send = self.next_send;
            self.next_send += 1;
            let paths = paths.to_vec();
            self.cmd.send(FileCommand::Send { send, paths }).unwrap();
            send
        }

        /// How send `send` ended, past its progress.
        async fn ended(&self, send: u32) -> SendReport {
            let events = self.events.clone();
            let wait = tokio::task::spawn_blocking(move || loop {
                match events.lock().unwrap().recv_timeout(HANG).expect("an event") {
                    FileEvent::Ended { send: s, report } if s == send => return report,
                    _ => {}
                }
            });
            wait.await.unwrap()
        }

        /// How pull `pull` ended, and whether it said how far it was before that.
        async fn pulled(&self, pull: u32) -> (SendEnd, bool) {
            let events = self.events.clone();
            let wait = tokio::task::spawn_blocking(move || {
                let mut progress = false;
                loop {
                    match events.lock().unwrap().recv_timeout(HANG).expect("an event") {
                        FileEvent::Pulling { pull: p, .. } if p == pull => progress = true,
                        FileEvent::Pulled { pull: p, end } if p == pull => return (end, progress),
                        _ => {}
                    }
                }
            });
            wait.await.unwrap()
        }

        async fn send(&mut self, paths: &[PathBuf]) -> SendReport {
            let send = self.start(paths);
            self.ended(send).await
        }

        /// A hand-made stream that announced `put`, and the host's first answer.
        async fn put(&self, put: &FilePut) -> (quinn::SendStream, quinn::RecvStream, u8) {
            let (mut send, mut recv) = self.conn.open_bi().await.unwrap();
            v2io::write_stream_type(&mut send, STREAM_TRANSFER)
                .await
                .unwrap();
            v2io::write_frame(&mut send, &put.encode_v2())
                .await
                .unwrap();
            let status = answer(&mut recv).await.status;
            (send, recv, status)
        }

        /// What the host says when the device asks about the host's copy, on a stream of
        /// the device's file connection.
        async fn ask(&self, ask: &FileAsk) -> (FileTell, quinn::RecvStream) {
            let (mut send, mut recv) = self.conn.open_bi().await.unwrap();
            v2io::write_stream_type(&mut send, STREAM_TRANSFER)
                .await
                .unwrap();
            v2io::write_frame(&mut send, &ask.encode_v2())
                .await
                .unwrap();
            let tell = tokio::time::timeout(HANG, copied::told(&mut recv)).await;
            (tell.expect("an answer").unwrap(), recv)
        }

        /// Waits until nothing is arriving any more, then gives what the folder holds.
        async fn settled(&self) -> Vec<String> {
            let until = tokio::time::Instant::now() + HANG;
            while self.host.arriving() > 0 {
                assert!(
                    tokio::time::Instant::now() < until,
                    "a file is still arriving"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            self.host.names()
        }
    }

    async fn answer(recv: &mut quinn::RecvStream) -> FileAnswer {
        let frame = tokio::time::timeout(HANG, v2io::read_one_frame(recv)).await;
        let (ty, body) = frame.expect("an answer").unwrap();
        msg::decode::<FileAnswer>(ty, &body).unwrap()
    }

    fn one(name: &str, size: u64) -> FilePut {
        FilePut {
            send: 1,
            count: 1,
            size,
            rest: size,
            name: name.into(),
        }
    }

    /// A file and a folder dropped together land beside what the folder already held, whole,
    /// and the device hears the names they got.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_dropped_file_and_folder_land_and_the_device_hears_where() {
        let mut r = rig("land", true, true).await;
        std::fs::write(r.host.0.join("report.pdf"), b"theirs").unwrap();
        std::fs::create_dir(r.host.0.join("Photos")).unwrap();
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let report = r.on_device("report.pdf", &big);
        r.on_device("Photos/a.jpg", b"a");
        r.on_device("Photos/2026/b.jpg", b"");
        let photos = r.device.0.join("Photos");
        let got = r.send(&[report, photos]).await;
        let want = SendReport {
            end: SendEnd::Done,
            landed: 3,
            files: 3,
            items: 2,
            first: "report (1).pdf".into(),
            folder: r.host.0.file_name().unwrap().to_string_lossy().into_owned(),
        };
        assert_eq!(got, want);
        assert_eq!(
            r.settled().await,
            ["Photos", "Photos (1)", "report (1).pdf", "report.pdf"]
        );
        let read = |name: &str| std::fs::read(r.host.0.join(name)).unwrap();
        assert_eq!(read("report.pdf"), b"theirs");
        assert_eq!(read("report (1).pdf"), big);
        assert_eq!(read("Photos (1)/a.jpg"), b"a");
        assert_eq!(read("Photos (1)/2026/b.jpg"), b"");
        assert_eq!(
            std::fs::read_dir(r.host.0.join("Photos")).unwrap().count(),
            0
        );
        // A second send of the folder is a second new folder.
        let again = r.send(&[r.device.0.join("Photos")]).await;
        assert_eq!((again.first.as_str(), again.landed), ("Photos (2)", 2));
    }

    /// A landed file is its user's, and no program: the host's process is that user here.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_landed_file_belongs_to_the_user_and_cannot_run() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mut r = rig("owner", true, true).await;
        let script = r.on_device("run.sh", b"#!/bin/sh\n");
        let mut mode = std::fs::metadata(&script).unwrap().permissions();
        mode.set_mode(0o755);
        std::fs::set_permissions(&script, mode).unwrap();
        assert_eq!(r.send(&[script]).await.end, SendEnd::Done);
        let landed = std::fs::metadata(r.host.0.join("run.sh")).unwrap();
        assert_eq!(
            landed.mode() & 0o111,
            0,
            "the sender's mode does not travel"
        );
        assert_eq!(landed.uid(), std::fs::metadata(&r.host.0).unwrap().uid());
    }

    /// Each refusal reaches the device as its own status, before a byte, and writes nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_send_the_host_does_not_take_says_why() {
        let mut off = rig("off", false, true).await;
        let file = off.on_device("a.txt", b"a");
        assert_eq!(off.send(&[file]).await.end, SendEnd::Refused(FILE_OFF));
        assert_eq!(off.host.names(), [""; 0]);

        let mut nobody = rig("nobody", true, false).await;
        let file = nobody.on_device("a.txt", b"a");
        assert_eq!(
            nobody.send(&[file]).await.end,
            SendEnd::Refused(FILE_NOBODY)
        );

        let mut r = rig("refused", true, true).await;
        let file = r.on_device("a.txt", b"a");
        r.grants
            .store(GRANT_ALL & !GRANT_CLIPBOARD, Ordering::Relaxed);
        let no_right = r.send(std::slice::from_ref(&file)).await;
        assert_eq!(no_right.end, SendEnd::Refused(FILE_NOT_PERMITTED));
        r.grants.store(GRANT_ALL, Ordering::Relaxed);

        let r = &r;
        let status = |put: FilePut| async move { r.put(&put).await.2 };
        assert_eq!(status(one("../a.txt", 1)).await, FILE_BAD_NAME);
        assert_eq!(status(one("/etc/passwd", 1)).await, FILE_BAD_NAME);
        assert_eq!(status(one("a/../../b", 1)).await, FILE_BAD_NAME);
        let mut none = one("a.txt", 1);
        none.count = 0;
        assert_eq!(status(none).await, FILE_TOO_MANY);
        let mut many = one("a.txt", 1);
        many.count = FILE_SEND_MAX + 1;
        assert_eq!(status(many).await, FILE_TOO_MANY);
        let mut huge = one("a.txt", 1);
        huge.rest = u64::MAX / 2;
        assert_eq!(status(huge).await, FILE_NO_ROOM);
        // A send that announced one file gets one.
        let mut second = one("a.txt", 1);
        second.send = 7;
        assert_eq!(status(second.clone()).await, FILE_OK);
        assert_eq!(status(second).await, FILE_TOO_MANY);
        assert_eq!(r.settled().await, [""; 0], "nothing was written");
    }

    /// A stream that resets, ends short or runs long leaves the folder as it was.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_that_does_not_arrive_whole_leaves_nothing() {
        let r = rig("broken", true, true).await;
        let (mut send, _recv, status) = r.put(&one("reset.bin", 1000)).await;
        assert_eq!(status, FILE_OK);
        send.write_all(&[1; 400]).await.unwrap();
        send.reset(clipstream::cancelled_code()).unwrap();
        assert_eq!(r.settled().await, [""; 0]);

        let short = FilePut {
            send: 2,
            ..one("short.bin", 1000)
        };
        let (mut send, mut recv, status) = r.put(&short).await;
        assert_eq!(status, FILE_OK);
        send.write_all(&[1; 400]).await.unwrap();
        send.finish().unwrap();
        assert_eq!(answer(&mut recv).await.status, FILE_FAILED);

        let long = FilePut {
            send: 3,
            ..one("long.bin", 1000)
        };
        let (mut send, mut recv, status) = r.put(&long).await;
        assert_eq!(status, FILE_OK);
        let _ = send.write_all(&[1; 1200]).await;
        let _ = send.finish();
        assert_eq!(answer(&mut recv).await.status, FILE_FAILED);
        assert_eq!(r.settled().await, [""; 0]);
    }

    /// The device cancels a send in flight: it ends as cancelled and the host keeps nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cancelled_send_leaves_nothing() {
        let mut r = rig("cancel", true, true).await;
        let big = r.on_device("big.bin", &vec![7; 8 << 20]);
        let send = r.start(&[big]);
        let events = r.events.clone();
        let first = move || events.lock().unwrap().recv_timeout(HANG).unwrap();
        let first = tokio::task::spawn_blocking(first).await.unwrap();
        assert!(matches!(first, FileEvent::Progress { total, .. } if total == 8 << 20));
        r.cmd.send(FileCommand::Cancel { send }).unwrap();
        let report = r.ended(send).await;
        assert_eq!((report.end, report.landed), (SendEnd::Cancelled, 0));
        assert_eq!(r.settled().await, [""; 0]);
    }

    /// The right goes while a file arrives: the host stops reading and says so.
    /// A file connection is its device's session's: another device's is closed, and one
    /// that outlives the session ends with it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_connection_needs_its_devices_session() {
        let r = rig("session", true, true).await;
        let stranger = device().connect(r.addr, "punktfunk").unwrap();
        let stranger = stranger.await.unwrap();
        let (mut send, _recv) = stranger.open_bi().await.unwrap();
        v2io::write_stream_type(&mut send, STREAM_TRANSFER)
            .await
            .unwrap();
        let closed = tokio::time::timeout(HANG, stranger.closed()).await;
        assert!(closed.is_ok(), "the host kept a stranger's connection");

        let (mut send, _recv, status) = r.put(&one("a.bin", 1 << 20)).await;
        assert_eq!(status, FILE_OK);
        send.write_all(&[1; 1000]).await.unwrap();
        r.session.close(0u32.into(), b"");
        let closed = tokio::time::timeout(HANG, r.conn.closed()).await;
        assert!(closed.is_ok(), "the file connection outlived its session");
        assert_eq!(r.settled().await, [""; 0]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_revoke_stops_a_file_that_is_arriving() {
        let r = rig("revoke", true, true).await;
        let (mut send, mut recv, status) = r.put(&one("a.bin", 1 << 20)).await;
        assert_eq!(status, FILE_OK);
        send.write_all(&[1; 1000]).await.unwrap();
        r.grants
            .store(GRANT_ALL & !GRANT_CLIPBOARD, Ordering::Relaxed);
        // The host reads the right at the next chunk.
        let _ = send.write_all(&[1; 1000]).await;
        assert_eq!(answer(&mut recv).await.status, FILE_NOT_PERMITTED);
        assert_eq!(r.settled().await, [""; 0]);
    }

    fn asking(seq: u32, what: u8, path: &str, offset: u64) -> FileAsk {
        FileAsk {
            ask: 0,
            seq,
            what,
            path: path.into(),
            offset,
        }
    }

    async fn rest(mut recv: quinn::RecvStream) -> Vec<u8> {
        let read = tokio::time::timeout(HANG, recv.read_to_end(1 << 24)).await;
        read.expect("the bytes").unwrap()
    }

    /// The device pastes what the host copied: it lists the copy, walks into a folder and
    /// reads a file from an offset, and reaches nothing outside the copied items.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_device_reads_the_hosts_copied_files() {
        let r = rig("host-copy", true, true).await;
        let on_host = |name: &str, bytes: &[u8]| {
            let path = r.host.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let note = on_host("note.txt", b"hello");
        on_host("Trip/day 1/a.bin", &[7; 100_000]);
        on_host("secret.txt", b"not copied");
        r.plane
            .keep(5, Copied::new(vec![note, r.host.0.join("Trip")]));

        let (tell, mut recv) = r.ask(&asking(5, FILE_ASK_LIST, "", 0)).await;
        assert_eq!(tell.status, CLIP_FETCH_OK);
        let items = copied::entries(&mut recv, &tell).await.unwrap();
        let names: Vec<&str> = items.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["note.txt", "Trip"]);
        let (tell, mut recv) = r.ask(&asking(5, FILE_ASK_LIST, "Trip/day 1", 0)).await;
        let below = copied::entries(&mut recv, &tell).await.unwrap();
        assert_eq!((below[0].name.as_str(), below[0].size), ("a.bin", 100_000));

        let (tell, recv) = r
            .ask(&asking(5, FILE_ASK_READ, "Trip/day 1/a.bin", 99_990))
            .await;
        assert_eq!((tell.status, tell.size), (CLIP_FETCH_OK, 10));
        assert_eq!(rest(recv).await, [7; 10]);
        let (tell, recv) = r.ask(&asking(5, FILE_ASK_READ, "note.txt", 0)).await;
        assert_eq!(tell.size, 5);
        assert_eq!(rest(recv).await, b"hello");

        for outside in [
            "secret.txt",
            "Trip/../secret.txt",
            "note.txt/..",
            "/etc/hosts",
        ] {
            let (tell, _) = r.ask(&asking(5, FILE_ASK_READ, outside, 0)).await;
            assert_ne!(tell.status, CLIP_FETCH_OK, "{outside}");
        }
        // Another copy than the one the host announced, a device that stopped sharing its
        // clipboard, and one without the right.
        let (tell, _) = r.ask(&asking(4, FILE_ASK_LIST, "", 0)).await;
        assert_eq!(tell.status, CLIP_FETCH_STALE);
        r.enabled.store(false, Ordering::Relaxed);
        let (tell, _) = r.ask(&asking(5, FILE_ASK_LIST, "", 0)).await;
        assert_eq!(tell.status, CLIP_FETCH_STALE);
        r.enabled.store(true, Ordering::Relaxed);
        r.grants
            .store(GRANT_ALL & !GRANT_CLIPBOARD, Ordering::Relaxed);
        let (tell, _) = r.ask(&asking(5, FILE_ASK_LIST, "", 0)).await;
        assert_eq!(tell.status, CLIP_FETCH_STALE);
    }

    /// Files dragged on the host cross on the host's setting and the right alone: a device
    /// that shares no clipboard reads them, one without the right reads nothing, and
    /// their number opens no copy.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_device_reads_dragged_files_without_sharing_its_clipboard() {
        let r = rig("dragged", true, true).await;
        let note = r.host.0.join("note.txt");
        std::fs::write(&note, b"hello").unwrap();
        r.plane.keep(5, Copied::new(vec![note.clone()]));
        r.enabled.store(false, Ordering::Relaxed);
        r.plane.set_wanted(false);

        let seq = r.plane.keep_dragged(Copied::new(vec![note.clone()]));
        assert_ne!(seq & punktfunk_core::quic::DRAG_SEQ, 0);
        assert_eq!(r.plane.keep_dragged(Copied::new(vec![note.clone()])), seq);
        let (tell, mut recv) = r.ask(&asking(seq, FILE_ASK_LIST, "", 0)).await;
        assert_eq!(tell.status, CLIP_FETCH_OK);
        let items = copied::entries(&mut recv, &tell).await.unwrap();
        assert_eq!(items[0].name, "note.txt");
        let (tell, recv) = r.ask(&asking(seq, FILE_ASK_READ, "note.txt", 0)).await;
        assert_eq!(tell.status, CLIP_FETCH_OK);
        assert_eq!(rest(recv).await, b"hello");
        // The copy stays shut while the device shares no clipboard.
        let (tell, _) = r.ask(&asking(5, FILE_ASK_LIST, "", 0)).await;
        assert_eq!(tell.status, CLIP_FETCH_STALE);

        r.grants
            .store(GRANT_ALL & !GRANT_CLIPBOARD, Ordering::Relaxed);
        let (tell, _) = r.ask(&asking(seq, FILE_ASK_LIST, "", 0)).await;
        assert_eq!(tell.status, CLIP_FETCH_STALE);
    }

    /// The host pastes what the device copied: its ask leaves on the session's connection
    /// and the answer arrives on the device's file connection.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_host_reads_a_devices_copied_files() {
        let r = rig("device-copy", true, true).await;
        let big: Vec<u8> = (0..2_000_000u32).map(|i| (i % 253) as u8).collect();
        r.on_device("Trip/a.txt", b"a");
        let paths = vec![r.on_device("big.bin", &big), r.device.0.join("Trip")];
        let copied = FileCommand::Copied { seq: 9, paths };
        r.cmd.send(copied).unwrap();

        let ask =
            |what, path: &str, offset| r.plane.ask(&r.host_conn, asking(9, what, path, offset));
        let (tell, mut recv) = ask(FILE_ASK_LIST, "", 0).await.unwrap();
        let items = copied::entries(&mut recv, &tell).await.unwrap();
        let names: Vec<&str> = items.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["big.bin", "Trip"]);
        let (tell, recv) = ask(FILE_ASK_READ, "big.bin", 0).await.unwrap();
        assert_eq!(tell.size, 2_000_000);
        assert!(rest(recv).await == big, "the file's bytes");
        let (_, recv) = ask(FILE_ASK_READ, "Trip/a.txt", 0).await.unwrap();
        assert_eq!(rest(recv).await, b"a");
        assert!(ask(FILE_ASK_READ, "Trip/../big.bin", 0).await.is_err());

        // The device stops sharing its clipboard: it answers for no copy.
        r.cmd.send(FileCommand::Forget).unwrap();
        assert!(ask(FILE_ASK_LIST, "", 0).await.is_err());
        // A host whose device has not asked for files asks nothing.
        r.plane.set_wanted(false);
        let refused = ask(FILE_ASK_LIST, "", 0).await.unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        let _ = CLIP_FETCH_UNAVAILABLE;
    }

    /// A device whose desktop names the place of a paste pulls the host's copy there: a
    /// folder arrives whole or not at all, and nothing that is there is replaced.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_device_pulls_the_hosts_copied_folder_to_its_disk() {
        let r = rig("pull", true, true).await;
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 249) as u8).collect();
        for (name, bytes) in [("Trip/day 1/a.bin", &big[..]), ("Trip/b.txt", b"b")] {
            let path = r.host.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
        }
        std::fs::create_dir_all(r.host.0.join("Trip/empty")).unwrap();
        r.plane.keep(5, Copied::new(vec![r.host.0.join("Trip")]));
        let pull = |pull, path: &str, dest: &str| {
            let (path, dest) = (path.to_owned(), r.device.0.join(dest));
            let seq = 5;
            let command = FileCommand::Pull {
                pull,
                seq,
                path,
                dest,
            };
            r.cmd.send(command).unwrap();
        };

        let (told, listed) = oneshot::channel();
        let list = FileCommand::List {
            seq: 5,
            path: "Trip".into(),
            told,
        };
        r.cmd.send(list).unwrap();
        let listed = listed.await.unwrap().unwrap();
        let names: Vec<&str> = listed.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["b.txt", "day 1", "empty"]);
        // The end of a file, as a paste target reads that seeks.
        let (told, read) = oneshot::channel();
        let command = FileCommand::Read {
            seq: 5,
            path: "Trip/day 1/a.bin".into(),
            offset: 2_999_990,
            told,
        };
        r.cmd.send(command).unwrap();
        let (size, mut bytes) = read.await.unwrap().unwrap();
        let mut tail = Vec::new();
        let read = tokio::io::AsyncReadExt::read_to_end(&mut bytes, &mut tail);
        read.await.unwrap();
        assert_eq!((size, &tail[..]), (10, &big[2_999_990..]));

        pull(1, "Trip", "Trip");
        assert_eq!(r.pulled(1).await.0, SendEnd::Done);
        let at = r.device.0.join("Trip");
        assert!(std::fs::read(at.join("day 1/a.bin")).unwrap() == big);
        assert_eq!(std::fs::read(at.join("b.txt")).unwrap(), b"b");
        assert!(at.join("empty").is_dir());
        assert_eq!(r.device.names(), ["Trip"], "nothing else is left");

        // One file of the folder, to a name of its own. A place that is taken stays.
        pull(2, "Trip/b.txt", "pasted.txt");
        assert_eq!(r.pulled(2).await.0, SendEnd::Done);
        assert_eq!(std::fs::read(r.device.0.join("pasted.txt")).unwrap(), b"b");
        pull(3, "Trip/day 1/a.bin", "pasted.txt");
        assert_eq!(r.pulled(3).await.0, SendEnd::Lost);
        assert_eq!(std::fs::read(r.device.0.join("pasted.txt")).unwrap(), b"b");
        pull(4, "Trip/../Trip", "escaped");
        assert_eq!(r.pulled(4).await.0, SendEnd::Lost);

        // A pull stopped on its way leaves nothing.
        pull(6, "Trip", "stopped");
        r.cmd.send(FileCommand::Cancel { send: 6 }).unwrap();
        assert_eq!(r.pulled(6).await.0, SendEnd::Cancelled);
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(r.device.names(), ["Trip", "pasted.txt"]);
    }

    /// The whole way a paste on a Linux host goes: the device's copy shows in the folder,
    /// and reading a path there brings the bytes from the device.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs FUSE and XDG_RUNTIME_DIR"]
    async fn a_devices_copied_files_read_through_the_folder() {
        use crate::copies::{mount, DeviceCopy};
        let r = rig("folder", true, true).await;
        let big: Vec<u8> = (0..5_000_000u32).map(|i| (i % 253) as u8).collect();
        let file = r.on_device("big.bin", &big);
        r.on_device("Trip/day 1/a.txt", b"a");
        let paths = vec![file, r.device.0.join("Trip")];
        r.cmd.send(FileCommand::Copied { seq: 2, paths }).unwrap();

        let copy = DeviceCopy {
            plane: r.plane.clone(),
            session: r.host_conn.clone(),
            seq: 2,
        };
        let items = copy.items().await.unwrap();
        let shown = mount()
            .await
            .expect("the folder")
            .show(items, Arc::new(copy));
        let paths = shown.paths();
        let list = pf_filemount::uri_list(&paths);
        assert!(list.ends_with("/Trip\r\n"), "{list}");
        let read = tokio::task::spawn_blocking(move || {
            let below = std::fs::read(paths[1].join("day 1/a.txt")).unwrap();
            (std::fs::read(&paths[0]).unwrap(), below)
        });
        let (whole, below) = read.await.unwrap();
        assert!(whole == big, "the file's bytes");
        assert_eq!(below, b"a");
    }

    /// Both ways on a real desktop: `wl-paste` gets the paths of a device's copy and a read
    /// there brings the bytes, and a `wl-copy` of a host file reaches the device.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "needs a data-control compositor, wl-clipboard, FUSE and XDG_RUNTIME_DIR"]
    async fn live_copied_files_paste_both_ways() {
        use crate::host::WIRE_FILES;
        use crate::{ClipCoordCmd, ClipTarget};
        use std::process::{Command, Stdio};

        let r = rig("live", true, true).await;
        let (conn, enabled, grants) = (r.host_conn.clone(), r.enabled.clone(), r.grants.clone());
        let target = ClipTarget::Session;
        let clip = crate::host::session::start(
            crate::ClipConn::Quic(conn),
            enabled,
            grants,
            target,
            r.plane.clone(),
        );
        let mut clip = clip.await;
        assert!(*clip.available.borrow(), "no data-control compositor");

        let big: Vec<u8> = (0..5_000_000u32).map(|i| (i % 253) as u8).collect();
        let paths = vec![r.on_device("from device.bin", &big)];
        r.cmd.send(FileCommand::Copied { seq: 2, paths }).unwrap();
        let mimes = vec![WIRE_FILES.to_string()];
        let offer = ClipCoordCmd::RemoteOffer { seq: 2, mimes };
        clip.cmd_tx.send(offer).unwrap();
        let pasted = tokio::task::spawn_blocking(|| {
            for _ in 0..100 {
                let mut paste = Command::new("wl-paste");
                paste
                    .args(["-n", "-t", "text/uri-list"])
                    .stderr(Stdio::null());
                let paste = paste.output().expect("wl-paste");
                let paths = pf_filemount::paths_of(&String::from_utf8_lossy(&paste.stdout));
                if let [path] = &paths[..] {
                    return std::fs::read(path).unwrap();
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            panic!("the paths never came");
        });
        assert!(pasted.await.unwrap() == big, "the file's bytes");

        let on_host = r.host.0.join("from host.bin");
        std::fs::write(&on_host, b"host bytes").unwrap();
        let list = pf_filemount::uri_list(&[on_host]);
        let copy = Command::new("wl-copy")
            .args(["-t", "text/uri-list", &list])
            .status();
        assert!(copy.expect("wl-copy").success());
        let offer = loop {
            let offer = tokio::time::timeout(HANG, clip.offer_rx.recv()).await;
            let offer = offer.expect("an offer").unwrap();
            if offer.kinds.iter().any(|kind| kind.mime == WIRE_FILES) {
                break offer;
            }
        };
        let (tell, mut recv) = r.ask(&asking(offer.seq, FILE_ASK_LIST, "", 0)).await;
        let items = copied::entries(&mut recv, &tell).await.unwrap();
        assert_eq!(items[0].name, "from host.bin");
        let (_, recv) = r
            .ask(&asking(offer.seq, FILE_ASK_READ, "from host.bin", 0))
            .await;
        assert_eq!(rest(recv).await, b"host bytes");
    }
}
