//! Copied files between this host and a device (`design/clipboard-and-file-transfer.md`).
//!
//! [`Plane`] is what a session's coordinator and its device's file connection share. The
//! coordinator keeps the host's own copies in it, and the device asks about them on its
//! file connection ([`Plane::tell`]). The host's asks about a device's copy leave on the
//! session's connection ([`Plane::ask`]), and the answers arrive on the file connection
//! ([`Plane::answered`]).
//!
//! Copied files cross only while the plane is open ([`Plane::open`]): the host's setting
//! takes files, the device holds the Clipboard right, shares its clipboard and asked for
//! files. Every ask and every piece of a file reads that again.
//!
//! Files dragged on this host are kept here too, once the device asked what is dragged
//! where its pointer left the stream. The device's person drags each of them, so those
//! cross on the host's setting and the right alone ([`Plane::drags`]).

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use punktfunk_core::copied::{self, Copied, Copies, SharedPace};
use punktfunk_core::quic::v2::io as v2io;
use punktfunk_core::quic::v2::msg::V2Message as _;
use punktfunk_core::quic::v2::registry::STREAM_TRANSFER;
use punktfunk_core::quic::{FileAsk, FileTell, CLIP_FETCH_OK, DRAG_SEQ, GRANT_CLIPBOARD};
use tokio::sync::oneshot;

/// A device this long without an answer to an ask has failed it.
const ANSWER_WAIT: Duration = Duration::from_secs(30);

/// An answer's first frame, and the stream the rest of it arrives on.
pub(crate) type Answer = (FileTell, quinn::RecvStream);

/// A session's copied files, both ways.
pub struct Plane {
    grants: Arc<AtomicU32>,
    /// The device shares its clipboard.
    enabled: Arc<AtomicBool>,
    /// The host's setting takes files, as the session began.
    takes_files: bool,
    /// The device asked for files with its clipboard.
    wanted: AtomicBool,
    /// The host's copies the device may ask about.
    copies: Mutex<Copies>,
    /// The files of the drags the device asked about, by the number each answer named.
    dragged: Mutex<Copies>,
    next_drag: AtomicU32,
    /// The host's asks the device has not answered, by their number.
    waiting: Mutex<HashMap<u32, oneshot::Sender<Answer>>>,
    next_ask: AtomicU32,
}

impl Plane {
    pub fn new(grants: Arc<AtomicU32>, enabled: Arc<AtomicBool>, takes_files: bool) -> Arc<Plane> {
        Arc::new(Plane {
            grants,
            enabled,
            takes_files,
            wanted: AtomicBool::new(false),
            copies: Mutex::default(),
            dragged: Mutex::default(),
            next_drag: AtomicU32::new(1),
            waiting: Mutex::default(),
            next_ask: AtomicU32::new(1),
        })
    }

    /// Whether copied files may cross now.
    pub fn open(&self) -> bool {
        self.takes_files
            && self.wanted.load(Ordering::Relaxed)
            && crate::sync_permitted(&self.grants, &self.enabled)
    }

    /// Whether the device may take files dragged on this host now.
    pub fn drags(&self) -> bool {
        self.takes_files && self.grants.load(Ordering::Relaxed) & GRANT_CLIPBOARD != 0
    }

    /// Keeps the files of a drag for the device to ask about and returns the number that
    /// names them. A drag the device asks about twice keeps its number.
    pub fn keep_dragged(&self, copied: Copied) -> u32 {
        let mut dragged = self.dragged.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(seq) = dragged.newest_is(&copied) {
            return seq;
        }
        let seq = DRAG_SEQ | self.next_drag.fetch_add(1, Ordering::Relaxed);
        dragged.keep(seq, copied);
        seq
    }

    /// What the device said of files when it turned its clipboard on.
    pub(crate) fn set_wanted(&self, wanted: bool) {
        self.wanted.store(wanted, Ordering::Relaxed);
    }

    /// The host announces `copied` with offer `seq`: the device may ask about it.
    pub(crate) fn keep(&self, seq: u32, copied: Copied) {
        self.copies().keep(seq, copied);
    }

    /// The device stopped sharing: it reads none of the host's copies.
    pub(crate) fn forget(&self) {
        self.copies().clear();
    }

    fn copies(&self) -> std::sync::MutexGuard<'_, Copies> {
        self.copies.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<u32, oneshot::Sender<Answer>>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Answers a device's `ask` on the stream it came on, about a copy or about dragged
    /// files as its number says. A plane that is shut answers as for files the host no
    /// longer holds.
    pub(crate) async fn tell(
        &self,
        send: &mut quinn::SendStream,
        ask: &FileAsk,
        pace: &SharedPace,
    ) {
        let dragged = ask.seq & DRAG_SEQ != 0;
        let open = || if dragged { self.drags() } else { self.open() };
        let held = if dragged { &self.dragged } else { &self.copies };
        let held = || held.lock().unwrap_or_else(|e| e.into_inner()).of(ask.seq);
        let copied = open().then(held).flatten();
        let _ = copied::tell(send, ask, copied, pace, open).await;
    }

    /// The device's answer to an ask of this host. One nobody waits for is stopped.
    pub(crate) fn answered(&self, tell: FileTell, recv: quinn::RecvStream) {
        if let Some(waiter) = self.waiting().remove(&tell.ask) {
            let _ = waiter.send((tell, recv));
        }
    }

    /// Asks the device of `session` about its copy and waits for the answer. An answer that
    /// is no [`CLIP_FETCH_OK`] is an error.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) async fn ask(
        &self,
        session: &quinn::Connection,
        mut ask: FileAsk,
    ) -> io::Result<Answer> {
        if !self.open() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        ask.ask = self.next_ask.fetch_add(1, Ordering::Relaxed);
        let (waiter, answer) = oneshot::channel();
        self.waiting().insert(ask.ask, waiter);
        let asked = async {
            let (mut send, _recv) = session.open_bi().await.map_err(io::Error::other)?;
            let _ = send.set_priority(-1);
            v2io::write_stream_type(&mut send, STREAM_TRANSFER).await?;
            v2io::write_frame(&mut send, &ask.encode_v2()).await?;
            send.finish().map_err(io::Error::other)?;
            let answer = tokio::time::timeout(ANSWER_WAIT, answer).await;
            let answer = answer.ok().and_then(Result::ok);
            answer.ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
        };
        let answered: io::Result<Answer> = asked.await;
        self.waiting().remove(&ask.ask);
        answered.and_then(|(tell, recv)| match tell.status {
            CLIP_FETCH_OK => Ok((tell, recv)),
            _ => Err(io::ErrorKind::NotFound.into()),
        })
    }
}

#[cfg(target_os = "linux")]
pub(crate) use linux::{mount, DeviceCopy};

/// The files of this host a `text/uri-list` names, as a copy or a drag carries one.
pub fn named(list: &[u8]) -> Copied {
    let mut paths = pf_filemount::paths_of(&String::from_utf8_lossy(list));
    paths.retain(|path| !is_shown(path));
    Copied::new(paths)
}

/// Whether `path` is one of a device's files this host shows. Such a file is the
/// device's to offer, never the host's.
pub(crate) fn is_shown(path: &std::path::Path) -> bool {
    #[cfg(target_os = "linux")]
    return linux::dir().is_some_and(|dir| path.starts_with(dir));
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use pf_filemount::{Asked, Bytes, Entry, Mount, Remote};
    use punktfunk_core::quic::{FileEntry, FILE_ASK_LIST, FILE_ASK_READ, FILE_KIND_FOLDER};

    /// Where the folder is: in the user's runtime folder, which only that user reads.
    pub(super) fn dir() -> Option<std::path::PathBuf> {
        let runtime = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
        Some(runtime.join("punktfunk/files"))
    }

    /// The folder a device's copied files show in, mounted when the first copy comes.
    /// `None` on a host that can't mount one: it has no FUSE, or no runtime folder.
    pub(crate) async fn mount() -> Option<&'static Mount> {
        static MOUNT: tokio::sync::OnceCell<Option<Mount>> = tokio::sync::OnceCell::const_new();
        let open = || async {
            let dir = dir()?;
            let runtime = tokio::runtime::Handle::current();
            let opened = tokio::task::spawn_blocking(move || Mount::open(&dir, runtime));
            let failed = |e: &io::Error| {
                tracing::info!(error = %e, "copied files folder did not mount");
            };
            opened.await.ok()?.inspect_err(failed).ok()
        };
        MOUNT.get_or_init(open).await.as_ref()
    }

    /// One copy on a device, as the folder reads it.
    pub(crate) struct DeviceCopy {
        pub plane: Arc<Plane>,
        pub session: quinn::Connection,
        pub seq: u32,
    }

    impl DeviceCopy {
        fn ask(
            &self,
            what: u8,
            path: &str,
            offset: u64,
        ) -> impl Future<Output = io::Result<Answer>> + use<> {
            let (plane, session) = (self.plane.clone(), self.session.clone());
            let ask = FileAsk {
                ask: 0,
                seq: self.seq,
                what,
                path: path.to_owned(),
                offset,
            };
            async move { plane.ask(&session, ask).await }
        }

        /// The copied items themselves.
        pub(crate) async fn items(&self) -> io::Result<Vec<Entry>> {
            self.list("").await
        }
    }

    impl Remote for DeviceCopy {
        fn list(&self, path: &str) -> Asked<Vec<Entry>> {
            let asked = self.ask(FILE_ASK_LIST, path, 0);
            Box::pin(async move {
                let (tell, mut recv) = asked.await?;
                let entries = copied::entries(&mut recv, &tell).await?;
                let entry = |e: FileEntry| Entry {
                    name: e.name,
                    folder: e.kind == FILE_KIND_FOLDER,
                    size: e.size,
                    modified: e.modified,
                };
                Ok(entries.into_iter().map(entry).collect())
            })
        }

        fn read(&self, path: &str, offset: u64) -> Asked<Bytes> {
            let asked = self.ask(FILE_ASK_READ, path, offset);
            // Dropping the stream stops it, which ends the device's read of the file.
            Box::pin(async move { Ok(Box::new(asked.await?.1) as Bytes) })
        }
    }
}
