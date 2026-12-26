//! The host's end of a send: a device pushes files, one transfer stream each.
//!
//! The streams arrive on a connection the device opens for the send, beside its session
//! ([`serve`]). The certificate the device shows on both ties that connection to the
//! session's [`Receiver`]. Each stream's [`FilePut`] goes to [`Receiver::receive`],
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

use punktfunk_core::quic::v2::io as v2io;
use punktfunk_core::quic::v2::msg::V2Message;
use punktfunk_core::quic::{
    clipstream, endpoint, FileAnswer, FilePut, FILE_BAD_NAME, FILE_FAILED, FILE_NOBODY,
    FILE_NOT_PERMITTED, FILE_NO_ROOM, FILE_OFF, FILE_OK, FILE_SEND_MAX, FILE_TOO_MANY,
    GRANT_CLIPBOARD,
};
use tokio::sync::{mpsc, oneshot};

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
    tokio::spawn(take_stream(first, files.clone(), true));
    loop {
        tokio::select! {
            _ = session.closed() => break,
            next = conn.accept_bi() => match next {
                Ok(stream) => drop(tokio::spawn(take_stream(stream, files.clone(), false))),
                Err(_) => return,
            },
        }
    }
    conn.close(0u32.into(), b"session ended");
}

/// One stream of a device's file connection: the file the stream announces. `typed` says the
/// stream's type is read already.
async fn take_stream(
    (mut send, mut recv): (quinn::SendStream, quinn::RecvStream),
    files: Receiver,
    typed: bool,
) {
    let announced = async {
        if !typed {
            clipstream::read_stream_header(&mut recv).await?;
        }
        let (ty, body) = v2io::read_one_frame(&mut recv).await?;
        let put = FilePut::from_body(&body)
            .ok()
            .filter(|_| ty == FilePut::TYPE);
        put.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not a file"))
    };
    match announced.await {
        Ok(put) => files.receive(send, recv, put).await,
        Err(_) => {
            let _ = send.reset(clipstream::cancelled_code());
        }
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
}

impl Receiver {
    pub fn new(desk: Desk, grants: Arc<AtomicU32>, takes_files: bool) -> Receiver {
        Receiver {
            desk,
            grants,
            takes_files,
            sends: Arc::default(),
        }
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
        if !self.0.contains_key(&send) && self.0.len() >= SENDS_KEPT {
            if let Some(oldest) = self.0.keys().min().copied() {
                self.0.remove(&oldest);
            }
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
    use punktfunk_core::files::{self, FileCommand, FileEvent, SendEnd, SendReport};
    use punktfunk_core::quic::v2::msg;
    use punktfunk_core::quic::v2::registry::STREAM_TRANSFER;
    use punktfunk_core::quic::{endpoint, GRANT_ALL};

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
        _endpoints: (quinn::Endpoint, quinn::Endpoint),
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
        Receiver::new(desk, grants.clone(), takes_files).attend(&host_conn);
        tokio::spawn(accept_files(server.clone()));
        let (ev_tx, ev_rx) = std::sync::mpsc::channel();
        let (cmd, cmd_rx) = mpsc::unbounded_channel();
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
}
