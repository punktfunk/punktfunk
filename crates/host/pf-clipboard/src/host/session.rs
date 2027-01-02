//! Host clipboard coordinator (`design/clipboard-and-file-transfer.md`).
//!
//! One task per streaming session: the platform [`super::HostClipboard`] on one
//! side, the QUIC or WebTransport clipboard plane on the other. Host copy becomes a [`ClipOffer`]
//! on `offer_tx`; inbound `accept_bi` fetches read the host selection while
//! [`crate::sync_permitted`];
//! [`ClipCoordCmd::RemoteOffer`] installs a lazy host source; [`ClipEvent::Paste`]
//! opens an outbound fetch and fills the [`PasteResponder`].
//!
//! Copied files are a kind of their own ([`WIRE_FILES`]) and no fetch carries them. The
//! host's copy is announced once its paths are read, and the device asks the session's
//! [`Plane`] about them. A device's copy shows in a folder on a Linux host, and a paste
//! gets the paths there at once: a file's bytes cross when something opens it.
//!
//! The session outlives its backend: one closes with its compositor, and
//! [`ClipCoordCmd::Retarget`] opens the next. Without one, fetches are declined.
//!
//! Backend-agnostic. The control loop talks [`ClipCoordCmd`] so it compiles on
//! every host platform.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use punktfunk_core::clipboard::CLIP_FETCH_CAP;
use punktfunk_core::quic::{
    clipstream, ClipFetch, ClipFetchHdr, ClipKind, ClipOffer, CLIP_FETCH_OK, CLIP_FETCH_STALE,
    CLIP_FETCH_UNAVAILABLE, CLIP_FILE_INDEX_NONE,
};

use punktfunk_core::copied::Copied;

use super::{ClipEvent, HostClipboard, PasteResponder, WIRE_FILES};
use crate::copies::{self, Plane};
use crate::{ClipConn, ClipCoord, ClipCoordCmd, ClipRecv, ClipSend};

/// 60 s: a silent client must not hang the host app's paste pipe; the paste then goes empty.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// An app that copied files names them within this, or the copy is announced without them.
const PATHS_TIMEOUT: Duration = Duration::from_secs(5);

/// Work the session started that comes back to it.
enum Late {
    /// The files of the host's copy that was the newest at `stamp`, for its offer `mimes`.
    Paths {
        stamp: u32,
        mimes: Vec<String>,
        copied: Copied,
    },
    /// The files of the device's offer `seq` show in the folder.
    #[cfg(target_os = "linux")]
    Shown {
        seq: u32,
        shown: pf_filemount::Shown,
    },
}

/// Open `target` and spawn the session's coordinator, with or without a backend.
pub async fn start(
    conn: ClipConn,
    clip_enabled: Arc<AtomicBool>,
    grants: Arc<AtomicU32>,
    target: crate::ClipTarget,
    files: Arc<Plane>,
) -> ClipCoord {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (offer_tx, offer_rx) = tokio::sync::mpsc::unbounded_channel();
    let (late_tx, late_rx) = tokio::sync::mpsc::unbounded_channel();
    let bound = Bound::open(target).await;
    let (available_tx, available) = tokio::sync::watch::channel(bound.is_some());
    let session = Session {
        conn,
        bound,
        available: available_tx,
        clip_enabled,
        grants,
        offer_tx,
        host_seq: Arc::new(AtomicU32::new(0)),
        next_seq: 1,
        client_seq: 0,
        client_offer: None,
        files,
        late_tx,
        stamp: 0,
        #[cfg(target_os = "linux")]
        shown: None,
    };
    tokio::spawn(session.run(cmd_rx, late_rx));
    ClipCoord {
        available,
        cmd_tx,
        offer_rx,
        drags: None,
    }
}

/// An open backend and its events.
struct Bound {
    backend: Arc<HostClipboard>,
    events: UnboundedReceiver<ClipEvent>,
}

impl Bound {
    /// What the host's clipboard holds as this opens is the backend's current selection, not an
    /// event: [`Session::share_newest`] announces it.
    async fn open(target: crate::ClipTarget) -> Option<Bound> {
        match HostClipboard::open(target).await {
            Ok((backend, mut events)) => {
                let mut early = std::iter::from_fn(|| events.try_recv().ok());
                let closed = early.any(|ev| matches!(ev, ClipEvent::Closed));
                (!closed).then(|| Bound {
                    backend: Arc::new(backend),
                    events,
                })
            }
            Err(e) => {
                tracing::info!(error = %format!("{e:#}"), "clipboard backend unavailable — fetches will be declined");
                None
            }
        }
    }

    /// Let go of the client's offer and close the backend, on a thread nobody waits for: a
    /// compositor on its way out can leave either call unanswered. A fetch in flight keeps the
    /// backend it reads.
    fn close(self) {
        tokio::task::spawn_blocking(move || {
            if let Err(e) = self.backend.clear_offer() {
                tracing::debug!(error = %e, "clipboard clear_offer failed");
            }
        });
    }
}

/// The backend's next event. One that ended without saying so reads as closed, and no backend
/// has no event.
async fn next_event(bound: &mut Option<Bound>) -> ClipEvent {
    match bound {
        Some(b) => b.events.recv().await.unwrap_or(ClipEvent::Closed),
        None => std::future::pending().await,
    }
}

struct Session {
    conn: ClipConn,
    bound: Option<Bound>,
    /// Whether [`Self::bound`] holds a backend, for the control task.
    available: tokio::sync::watch::Sender<bool>,
    clip_enabled: Arc<AtomicBool>,
    grants: Arc<AtomicU32>,
    offer_tx: UnboundedSender<ClipOffer>,
    /// Last announced host offer. A fetch naming another seq is stale.
    host_seq: Arc<AtomicU32>,
    next_seq: u32,
    /// Client offer seq, echoed on the outbound fetch when a host app pastes.
    client_seq: u32,
    /// The client's offer while it is the newest copy on either side, for the next backend.
    client_offer: Option<Vec<String>>,
    /// The session's copied files, which the device's file connection shares.
    files: Arc<Plane>,
    late_tx: UnboundedSender<Late>,
    /// Counts the host's copies. Paths that come back for an older copy are dropped.
    stamp: u32,
    /// The files of the client's offer, in the folder. They leave it when this drops.
    #[cfg(target_os = "linux")]
    shown: Option<pf_filemount::Shown>,
}

impl Session {
    async fn run(
        mut self,
        mut cmd_rx: UnboundedReceiver<ClipCoordCmd>,
        mut late_rx: UnboundedReceiver<Late>,
    ) {
        loop {
            tokio::select! {
                cmd = cmd_rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    self.on_cmd(cmd).await;
                }
                ev = next_event(&mut self.bound) => self.on_event(ev),
                // The session holds a sender, so this never ends.
                Some(late) = late_rx.recv() => self.on_late(late),
                accepted = self.conn.accept_bi() => {
                    let Ok((send, recv)) = accepted else { break };
                    // Handshake already took the control stream; every accept here is a fetch.
                    // Off-task: `read_current` blocks on the source app's pipe.
                    match &self.bound {
                        Some(b) => {
                            tokio::spawn(serve_fetch(
                                send,
                                recv,
                                Arc::clone(&b.backend),
                                Arc::clone(&self.host_seq),
                                Arc::clone(&self.grants),
                                Arc::clone(&self.clip_enabled),
                            ));
                        }
                        None => {
                            tokio::spawn(crate::decline_fetch(send, recv));
                        }
                    }
                }
            }
        }
        // Do not leave our lazy source as the compositor's selection after the session ends.
        if let Some(b) = &self.bound {
            let _ = b.backend.clear_offer();
        }
        self.files.forget();
    }

    async fn on_cmd(&mut self, cmd: ClipCoordCmd) {
        match cmd {
            ClipCoordCmd::WantsFiles(wanted) => self.files.set_wanted(wanted),
            ClipCoordCmd::SetEnabled(true) => self.share_newest(),
            ClipCoordCmd::SetEnabled(false) => {
                self.client_offer = None;
                self.files.forget();
                self.unshow();
                self.install_client();
            }
            ClipCoordCmd::RemoteOffer { seq, mimes } => {
                // Re-check here: a revoke can land after this offer was queued.
                if self.permitted() {
                    self.client_seq = seq;
                    self.client_offer = (!mimes.is_empty()).then_some(mimes);
                    self.unshow();
                    self.install_client();
                }
            }
            ClipCoordCmd::Retarget(target) => self.retarget(target).await,
        }
    }

    fn on_late(&mut self, late: Late) {
        match late {
            Late::Paths {
                stamp,
                mut mimes,
                copied,
            } => {
                if stamp != self.stamp || !self.permitted() {
                    return;
                }
                let copied = (self.files.open() && !copied.is_empty()).then_some(copied);
                if copied.is_none() {
                    mimes.retain(|m| m != WIRE_FILES);
                }
                self.offer(mimes, copied);
            }
            #[cfg(target_os = "linux")]
            Late::Shown { seq, shown } => {
                if seq == self.client_seq && self.client_offer.is_some() {
                    self.shown = Some(shown);
                    self.install_client();
                }
            }
        }
    }

    /// Takes the files of the client's last offer out of the folder.
    fn unshow(&mut self) {
        #[cfg(target_os = "linux")]
        {
            self.shown = None;
        }
    }

    /// The client's files as a host app pastes them: the paths in the folder. Empty while
    /// none show.
    fn shown_list(&self) -> Vec<u8> {
        #[cfg(target_os = "linux")]
        if let Some(shown) = &self.shown {
            return pf_filemount::uri_list(&shown.paths()).into_bytes();
        }
        Vec::new()
    }

    /// Shows the files of the client's offer in the folder, which then comes back as
    /// [`Late::Shown`]. Only where a host app can paste them, and while files may cross.
    #[cfg(target_os = "linux")]
    fn show(&self) {
        let pastes = |b: &Bound| b.backend.pastes_files();
        let Some(quic) = self.conn.as_quic() else {
            return;
        };
        if !self.bound.as_ref().is_some_and(pastes) || !self.files.open() {
            return;
        }
        let copy = copies::DeviceCopy {
            plane: self.files.clone(),
            session: quic.clone(),
            seq: self.client_seq,
        };
        let late = self.late_tx.clone();
        tokio::spawn(async move {
            let Some(mount) = copies::mount().await else {
                return;
            };
            match copy.items().await {
                Ok(items) => {
                    let seq = copy.seq;
                    let shown = mount.show(items, Arc::new(copy));
                    let _ = late.send(Late::Shown { seq, shown });
                }
                Err(e) => tracing::debug!(error = %e, "device did not list its copied files"),
            }
        });
    }

    fn on_event(&mut self, ev: ClipEvent) {
        match ev {
            ClipEvent::Selection { mimes } => {
                if !mimes.is_empty() {
                    self.client_offer = None;
                }
                self.announce(mimes);
            }
            ClipEvent::Paste { mime, responder } if mime == WIRE_FILES => {
                // No fetch: a Qt app waits one second for these paths.
                tokio::spawn(responder.respond(self.shown_list()));
            }
            ClipEvent::Paste { mime, responder } => {
                // Off-task: the loop must keep serving.
                tokio::spawn(fetch_into_pipe(
                    self.conn.clone(),
                    self.client_seq,
                    mime,
                    responder,
                    Arc::clone(&self.grants),
                    Arc::clone(&self.clip_enabled),
                ));
            }
            ClipEvent::Closed => {
                tracing::info!("clipboard backend closed — fetches will be declined");
                if let Some(dead) = self.bound.take() {
                    dead.close();
                }
                self.publish();
            }
        }
    }

    /// Move to the clipboard `target` names. Offers made from the old one are stale. While sync
    /// is permitted the client's copy goes along, or the client hears what the new clipboard
    /// holds, nothing included: it still has the old one's offer. Else
    /// [`ClipCoordCmd::SetEnabled`] brings the newest copy.
    async fn retarget(&mut self, target: crate::ClipTarget) {
        if let Some(old) = self.bound.take() {
            old.close();
        }
        let stale = self.take_seq();
        self.host_seq.store(stale, Ordering::SeqCst);
        self.bound = Bound::open(target).await;
        if self.permitted() {
            match &self.client_offer {
                Some(_) => self.install_client(),
                None => self.announce(self.selection()),
            }
        }
        self.publish();
    }

    /// Give each side the newest copy: the client's offer to the host, else the host's selection
    /// to the client, so an enable is not a silent empty clipboard.
    fn share_newest(&mut self) {
        match &self.client_offer {
            Some(_) => self.install_client(),
            None => {
                let mimes = self.selection();
                if !mimes.is_empty() {
                    self.announce(mimes);
                }
            }
        }
    }

    /// What a host app copied, as wire mimes. No backend holds nothing.
    fn selection(&self) -> Vec<String> {
        let bound = self.bound.as_ref();
        bound.map_or_else(Vec::new, |b| b.backend.current_wire_mimes())
    }

    fn permitted(&self) -> bool {
        crate::sync_permitted(&self.grants, &self.clip_enabled)
    }

    /// Offer the client's copy to the host's apps; none clears what the client offered.
    /// Its files are offered once they show in the folder, which this starts.
    fn install_client(&self) {
        let Some(b) = &self.bound else { return };
        let mut mimes = self.client_offer.clone().unwrap_or_default();
        #[cfg(target_os = "linux")]
        let shown = self.shown.is_some();
        #[cfg(not(target_os = "linux"))]
        let shown = false;
        if !shown && mimes.iter().any(|m| m == WIRE_FILES) {
            mimes.retain(|m| m != WIRE_FILES);
            #[cfg(target_os = "linux")]
            self.show();
        }
        let res = if mimes.is_empty() {
            b.backend.clear_offer()
        } else {
            b.backend.set_offer(&mimes)
        };
        if let Err(e) = res {
            tracing::warn!(error = %format!("{e:#}"), "client copy not offered to host apps");
        }
    }

    /// Offer the host's `mimes` to the client, while sync is permitted. A copy of files is
    /// offered once its paths are read ([`Late::Paths`]).
    fn announce(&mut self, mut mimes: Vec<String>) {
        if !self.permitted() {
            return;
        }
        self.stamp = self.stamp.wrapping_add(1);
        if mimes.iter().any(|m| m == WIRE_FILES) {
            if let (true, Some(b)) = (self.files.open(), &self.bound) {
                let (backend, late) = (Arc::clone(&b.backend), self.late_tx.clone());
                tokio::spawn(copied_paths(backend, self.stamp, mimes, late));
                return;
            }
            mimes.retain(|m| m != WIRE_FILES);
        }
        self.offer(mimes, None);
    }

    /// Offers `mimes` to the client now, and keeps `copied` for what the client asks about
    /// that offer's files.
    fn offer(&mut self, mimes: Vec<String>, copied: Option<Copied>) {
        let seq = self.take_seq();
        self.host_seq.store(seq, Ordering::SeqCst);
        if let Some(copied) = copied {
            self.files.keep(seq, copied);
        }
        let kinds = mimes
            .into_iter()
            .map(|mime| ClipKind { mime, size_hint: 0 })
            .collect();
        let _ = self.offer_tx.send(ClipOffer { seq, kinds });
    }

    /// Seq 0 is "never offered"; wrap skips it.
    fn take_seq(&mut self) -> u32 {
        let seq = self.next_seq;
        self.next_seq = seq.checked_add(1).unwrap_or(1);
        seq
    }

    fn publish(&self) {
        let bound = self.bound.is_some();
        self.available
            .send_if_modified(|was| std::mem::replace(was, bound) != bound);
    }
}

/// Reads which files the host's copy names, for [`Late::Paths`]. A source app that does
/// not say names none. A device's own files, as the folder shows them, are left out.
async fn copied_paths(
    backend: Arc<HostClipboard>,
    stamp: u32,
    mimes: Vec<String>,
    late: UnboundedSender<Late>,
) {
    let read = tokio::time::timeout(PATHS_TIMEOUT, backend.read_current(WIRE_FILES)).await;
    let list = read.ok().and_then(Result::ok).unwrap_or_default();
    let copied = copies::named(&list);
    let _ = late.send(Late::Paths {
        stamp,
        mimes,
        copied,
    });
}

/// One device fetch of the host selection. Sync is read at use: a stream opened before a revoke
/// is refused after it, and a read in flight when the revoke lands is not sent.
async fn serve_fetch(
    mut send: ClipSend,
    mut recv: ClipRecv,
    backend: Arc<HostClipboard>,
    host_seq: Arc<AtomicU32>,
    grants: Arc<AtomicU32>,
    enabled: Arc<AtomicBool>,
) {
    send.set_priority(-1);
    if clipstream::read_stream_header(&mut recv).await.is_err() {
        send.reset(clipstream::CLIP_CANCELLED_CODE);
        return;
    }
    let req = match clipstream::read_fetch(&mut recv).await {
        Ok(r) => r,
        Err(_) => return,
    };

    if !crate::sync_permitted(&grants, &enabled) {
        crate::write_decline(&mut send, CLIP_FETCH_UNAVAILABLE).await;
        return;
    }
    if req.mime == WIRE_FILES || req.file_index != CLIP_FILE_INDEX_NONE {
        crate::write_decline(&mut send, CLIP_FETCH_UNAVAILABLE).await;
        return;
    }
    if req.seq == 0 || req.seq != host_seq.load(Ordering::SeqCst) {
        crate::write_decline(&mut send, CLIP_FETCH_STALE).await;
        return;
    }

    match backend.read_current(&req.mime).await {
        Ok(_) if !crate::sync_permitted(&grants, &enabled) => {
            crate::write_decline(&mut send, CLIP_FETCH_UNAVAILABLE).await;
        }
        Ok(data) => {
            let hdr = ClipFetchHdr {
                status: CLIP_FETCH_OK,
                total_size: data.len() as u64,
            };
            if clipstream::write_fetch_hdr(&mut send, &hdr).await.is_ok() {
                let _ = clipstream::write_data(&mut send, &data).await;
            }
        }
        // Clipboard moved or the read failed: decline UNAVAILABLE, not STALE (seq still matched).
        Err(e) => {
            tracing::warn!(mime = ?req.mime, error = %format!("{e:#}"), "host copy not read");
            crate::write_decline(&mut send, CLIP_FETCH_UNAVAILABLE).await;
        }
    }
}

/// One host app's paste of the client's copy. Sync is read at use: after a revoke the client is
/// not asked, and an answer in flight when the revoke lands is dropped. Any failure responds
/// empty so the host paste pipe does not hang.
async fn fetch_into_pipe(
    conn: ClipConn,
    seq: u32,
    mime: String,
    responder: PasteResponder,
    grants: Arc<AtomicU32>,
    enabled: Arc<AtomicBool>,
) {
    let permitted = || crate::sync_permitted(&grants, &enabled);
    if !permitted() {
        responder.respond(Vec::new()).await;
        return;
    }
    let req = ClipFetch {
        seq,
        file_index: CLIP_FILE_INDEX_NONE,
        mime,
    };
    let fetched = tokio::time::timeout(FETCH_TIMEOUT, async {
        let (send, mut recv) = conn.open_fetch(&req).await.ok()?;
        let hdr = clipstream::read_fetch_hdr(&mut recv).await.ok()?;
        if hdr.status != CLIP_FETCH_OK {
            return None;
        }
        let data = clipstream::read_data(&mut recv, CLIP_FETCH_CAP)
            .await
            .ok()?;
        drop(send); // Finish our send half; do not `reset`.
        Some(data)
    })
    .await
    .ok()
    .flatten()
    .filter(|_| permitted());

    if fetched.is_none() {
        tracing::warn!(mime = ?req.mime, "client sent no content for a paste on the host");
    }
    responder.respond(fetched.unwrap_or_default()).await;
}

#[cfg(test)]
mod tests {
    use super::super::{fake::Board, WIRE_HTML, WIRE_TEXT};
    use super::*;
    use crate::ClipTarget;
    use punktfunk_core::copied;
    use punktfunk_core::files::Pace;
    use punktfunk_core::quic::{endpoint, FileAsk, FileTell, FILE_ASK_LIST, GRANT_ALL};

    const HANG: Duration = Duration::from_secs(5);

    /// A coordinator over a loopback connection, and the client's end of it.
    struct Rig {
        clip: ClipCoord,
        files: Arc<Plane>,
        enabled: Arc<AtomicBool>,
        client: quinn::Connection,
        endpoints: (quinn::Endpoint, quinn::Endpoint),
    }

    async fn rig(target: ClipTarget) -> Rig {
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let dialer = endpoint::client_insecure().unwrap();
        let addr = server.local_addr().unwrap();
        let (host, client) = tokio::join!(
            async { server.accept().await.unwrap().await.unwrap() },
            async { dialer.connect(addr, "punktfunk").unwrap().await.unwrap() },
        );
        let enabled = Arc::new(AtomicBool::new(false));
        let grants = Arc::new(AtomicU32::new(GRANT_ALL));
        let files = Plane::new(grants.clone(), enabled.clone(), true);
        let clip = start(
            ClipConn::Quic(host),
            enabled.clone(),
            grants,
            target,
            files.clone(),
        )
        .await;
        Rig {
            clip,
            files,
            enabled,
            client,
            endpoints: (server, dialer),
        }
    }

    impl Rig {
        fn cmd(&self, cmd: ClipCoordCmd) {
            assert!(self.clip.cmd_tx.send(cmd).is_ok(), "the coordinator runs");
        }

        fn enable(&self, on: bool) {
            self.enabled.store(on, Ordering::SeqCst);
            self.cmd(ClipCoordCmd::SetEnabled(on));
        }

        fn copy_on_client(&self, seq: u32, mime: &str) {
            self.cmd(ClipCoordCmd::RemoteOffer {
                seq,
                mimes: vec![mime.into()],
            });
        }

        async fn offered(&mut self) -> ClipOffer {
            let offer = tokio::time::timeout(HANG, self.clip.offer_rx.recv()).await;
            offer.expect("an offer").expect("the coordinator runs")
        }

        async fn available(&mut self, want: bool) {
            let moved = self.clip.available.wait_for(|now| *now == want);
            let moved = tokio::time::timeout(HANG, moved).await;
            moved.expect("availability moves").expect("it runs");
        }

        /// What the device hears when it asks for the files of the host's offer `seq`, on a
        /// connection of its own as its file connection is.
        async fn ask_files(&self, seq: u32) -> (FileTell, quinn::RecvStream) {
            let (server, dialer) = &self.endpoints;
            let addr = server.local_addr().unwrap();
            let (host, device) = tokio::join!(
                async { server.accept().await.unwrap().await.unwrap() },
                async { dialer.connect(addr, "punktfunk").unwrap().await.unwrap() },
            );
            let ask = FileAsk {
                seq,
                what: FILE_ASK_LIST,
                ..FileAsk::default()
            };
            let (mut send, mut recv) = device.open_bi().await.unwrap();
            send.write_all(b"ask").await.unwrap();
            let (mut told, _asked) = host.accept_bi().await.unwrap();
            let pace = Pace::beside_video(host.clone(), Arc::new(|| None));
            let pace = Arc::new(tokio::sync::Mutex::new(pace));
            self.files.tell(&mut told, &ask, &pace).await;
            let tell = tokio::time::timeout(HANG, copied::told(&mut recv)).await;
            (tell.expect("an answer").unwrap(), recv)
        }

        /// The status and bytes a client's fetch of offer `seq` gets.
        async fn fetch(&self, seq: u32) -> (u8, Vec<u8>) {
            let req = ClipFetch {
                seq,
                file_index: CLIP_FILE_INDEX_NONE,
                mime: WIRE_TEXT.into(),
            };
            let answer = async {
                let (_send, mut recv) = clipstream::open_fetch(&self.client, &req).await.unwrap();
                let hdr = clipstream::read_fetch_hdr(&mut recv).await.unwrap();
                let data = match hdr.status {
                    CLIP_FETCH_OK => clipstream::read_data(&mut recv, 1024).await.unwrap(),
                    _ => Vec::new(),
                };
                (hdr.status, data)
            };
            tokio::time::timeout(HANG, answer).await.expect("an answer")
        }
    }

    /// A coordinator whose backend does not open declines a fetch, and a later compositor
    /// brings the clipboard.
    #[tokio::test]
    async fn a_session_without_a_clipboard_declines_until_a_compositor_has_one() {
        let mut r = rig(ClipTarget::Fake(None)).await;
        assert!(!*r.clip.available.borrow());
        r.enable(true);
        assert_eq!(r.fetch(1).await.0, CLIP_FETCH_UNAVAILABLE);
        let desk = Board::holding(b"desk");
        r.cmd(ClipCoordCmd::Retarget(ClipTarget::Fake(Some(desk))));
        let offer = r.offered().await;
        r.available(true).await;
        assert_eq!(r.fetch(offer.seq).await, (CLIP_FETCH_OK, b"desk".to_vec()));
    }

    /// The compositor takes its backend down: the session says so, declines, and takes the next
    /// compositor's.
    #[tokio::test]
    async fn a_closed_backend_leaves_the_session_running() {
        let game = Board::holding(b"game");
        let mut r = rig(ClipTarget::Fake(Some(game.clone()))).await;
        r.enable(true);
        let offer = r.offered().await;
        game.close();
        r.available(false).await;
        assert_eq!(r.fetch(offer.seq).await.0, CLIP_FETCH_UNAVAILABLE);
        let desk = Board::holding(b"desk");
        r.cmd(ClipCoordCmd::Retarget(ClipTarget::Fake(Some(desk))));
        r.available(true).await;
        assert_eq!(r.offered().await.kinds[0].mime, WIRE_TEXT);
    }

    /// A move with the host's copy the newest: the old compositor's offer is stale, and what the
    /// new one's clipboard holds is announced. An empty one takes the old offer off the client.
    #[tokio::test]
    async fn a_move_makes_the_old_offers_stale() {
        let game = Board::holding(b"game");
        let mut r = rig(ClipTarget::Fake(Some(game.clone()))).await;
        r.enable(true);
        let old = r.offered().await;
        assert_eq!(r.fetch(old.seq).await, (CLIP_FETCH_OK, b"game".to_vec()));
        let empty = Board::holding(b"");
        r.cmd(ClipCoordCmd::Retarget(ClipTarget::Fake(Some(empty))));
        let gone = r.offered().await;
        assert!(gone.kinds.is_empty() && gone.seq != old.seq, "{gone:?}");
        assert_eq!(r.fetch(old.seq).await.0, CLIP_FETCH_STALE);
        let desk = Board::holding(b"desk");
        r.cmd(ClipCoordCmd::Retarget(ClipTarget::Fake(Some(desk))));
        let new = r.offered().await;
        assert_ne!(new.seq, old.seq);
        assert_eq!(r.fetch(old.seq).await.0, CLIP_FETCH_STALE);
        assert_eq!(r.fetch(new.seq).await, (CLIP_FETCH_OK, b"desk".to_vec()));
    }

    /// A Windows app's copy reaches the device: handed over at once, promised as OLE apps do, and
    /// made after the device's own copy took the clipboard.
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "writes the clipboard of the session it runs in"]
    async fn a_windows_copy_reaches_the_device() {
        let copy = |words: &str, kept: bool| {
            let script = format!(
                "Add-Type -AssemblyName System.Windows.Forms; \
                 $d = New-Object Windows.Forms.DataObject; $d.SetText('{words}'); \
                 [Windows.Forms.Clipboard]::SetDataObject($d, ${kept}); \
                 1..80 | % {{ [Windows.Forms.Application]::DoEvents(); Start-Sleep -m 50 }}"
            );
            std::process::Command::new("powershell")
                .args(["-NoProfile", "-STA", "-Command", &script])
                .spawn()
                .expect("powershell runs")
        };
        let mut r = rig(ClipTarget::Session).await;
        r.enable(true);
        for (words, kept, after_device) in [
            ("handed over", true, false),
            ("promised", false, false),
            ("after the device", false, true),
        ] {
            if after_device {
                r.copy_on_client(7, WIRE_TEXT);
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            let mut app = copy(words, kept);
            // Windows can announce one copy twice, so an offer may still be the last one's.
            let want = (CLIP_FETCH_OK, words.as_bytes().to_vec());
            loop {
                let offer = r.offered().await;
                let got = r.fetch(offer.seq).await;
                if got == want {
                    break;
                }
            }
            app.wait().expect("powershell ends");
        }
    }

    /// The old compositor answers nothing as it goes: the next one's clipboard opens all the
    /// same, on a move and after the backend closed by itself.
    #[tokio::test]
    async fn a_backend_that_hangs_as_it_closes_holds_nothing_up() {
        for closes_first in [false, true] {
            let game = Board::holding(b"game");
            let mut r = rig(ClipTarget::Fake(Some(game.clone()))).await;
            r.enable(true);
            r.offered().await;
            game.hang(true);
            if closes_first {
                game.close();
                r.available(false).await;
            }
            let desk = Board::holding(b"desk");
            r.cmd(ClipCoordCmd::Retarget(ClipTarget::Fake(Some(desk))));
            let new = r.offered().await;
            assert_eq!(r.fetch(new.seq).await, (CLIP_FETCH_OK, b"desk".to_vec()));
            game.hang(false);
            game.wait_dropped().await;
        }
    }

    /// The client's copy is the newest: it leaves the old compositor and lands on the new one,
    /// whose own older selection does not replace it on the client.
    #[tokio::test]
    async fn the_clients_copy_moves_along() {
        let (game, desk) = (Board::holding(b""), Board::holding(b"older"));
        let mut r = rig(ClipTarget::Fake(Some(game.clone()))).await;
        r.enable(true);
        r.copy_on_client(7, WIRE_HTML);
        r.cmd(ClipCoordCmd::Retarget(ClipTarget::Fake(Some(desk.clone()))));
        desk.wait_offer(Some(WIRE_HTML)).await;
        game.wait_offer(None).await;
        assert!(r.clip.offer_rx.try_recv().is_err(), "nothing to announce");
        // Sync goes off on the device: its copy leaves, and a later move does not bring it back.
        r.enable(false);
        desk.wait_offer(None).await;
        let next = Board::holding(b"");
        r.cmd(ClipCoordCmd::Retarget(ClipTarget::Fake(Some(next.clone()))));
        r.enable(true);
        desk.wait_dropped().await;
        r.copy_on_client(8, WIRE_TEXT);
        next.wait_offer(Some(WIRE_TEXT)).await;
        assert_eq!(next.offers(), [WIRE_TEXT], "the dropped copy stayed away");
    }

    /// A file manager on the host copied a file. A device that asked for files hears of
    /// them and may list them, and one that did not hears of an empty clipboard.
    #[tokio::test]
    async fn the_hosts_copied_files_reach_only_a_device_that_asked_for_files() {
        let dir = std::env::temp_dir().join(format!("pf-clip-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("report.pdf");
        std::fs::write(&file, b"pdf").unwrap();
        for wants in [true, false] {
            let desk = Board::holding_files(std::slice::from_ref(&file));
            let mut r = rig(ClipTarget::Fake(Some(desk))).await;
            r.cmd(ClipCoordCmd::WantsFiles(wants));
            r.enable(true);
            let offer = r.offered().await;
            let kinds: Vec<&str> = offer.kinds.iter().map(|k| k.mime.as_str()).collect();
            assert_eq!(kinds, if wants { vec![WIRE_FILES] } else { vec![] });
            let (tell, mut recv) = r.ask_files(offer.seq).await;
            if !wants {
                assert_eq!(tell.status, CLIP_FETCH_STALE);
                continue;
            }
            let listed = copied::entries(&mut recv, &tell).await.unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!((listed[0].name.as_str(), listed[0].size), ("report.pdf", 3));
            // The device stops sharing its clipboard: the host answers for no copy.
            r.enable(false);
            assert_eq!(r.ask_files(offer.seq).await.0.status, CLIP_FETCH_STALE);
        }
    }

    /// A device's copy of files is never offered as a kind the host's apps can't read: with
    /// no folder to show them in, the rest of the copy is offered alone.
    #[tokio::test]
    async fn a_devices_files_are_not_offered_where_nothing_shows_them() {
        let desk = Board::holding(b"");
        let r = rig(ClipTarget::Fake(Some(desk.clone()))).await;
        r.cmd(ClipCoordCmd::WantsFiles(true));
        r.enable(true);
        r.cmd(ClipCoordCmd::RemoteOffer {
            seq: 3,
            mimes: vec![WIRE_FILES.into(), WIRE_TEXT.into()],
        });
        desk.wait_offer(Some(WIRE_TEXT)).await;
        r.cmd(ClipCoordCmd::RemoteOffer {
            seq: 4,
            mimes: vec![WIRE_FILES.into()],
        });
        desk.wait_offer(None).await;
        assert_eq!(desk.offers(), [WIRE_TEXT]);
    }

    /// A host app pastes the client's copy, and the client answers. If sync ended in between,
    /// the paste is empty.
    #[tokio::test]
    async fn a_paste_the_client_answers_after_a_revoke_is_empty() {
        for revoked in [false, true] {
            let desk = Board::holding(b"");
            let r = rig(ClipTarget::Fake(Some(desk.clone()))).await;
            r.enable(true);
            r.copy_on_client(7, WIRE_TEXT);
            desk.wait_offer(Some(WIRE_TEXT)).await;
            let answer = async {
                let (mut send, mut recv) = r.client.accept_bi().await.unwrap();
                clipstream::read_stream_header(&mut recv).await.unwrap();
                clipstream::read_fetch(&mut recv).await.unwrap();
                r.enabled.store(!revoked, Ordering::SeqCst);
                let hdr = ClipFetchHdr {
                    status: CLIP_FETCH_OK,
                    total_size: 4,
                };
                clipstream::write_fetch_hdr(&mut send, &hdr).await.unwrap();
                clipstream::write_data(&mut send, b"copy").await.unwrap();
            };
            let both = async { tokio::join!(desk.paste(WIRE_TEXT), answer).0 };
            let pasted = tokio::time::timeout(HANG, both).await.expect("a paste");
            let want: &[u8] = if revoked { b"" } else { b"copy" };
            assert_eq!(pasted, want, "revoked: {revoked}");
        }
    }

    /// Sync is off while the old backend is gone, as the control task sets it: the client's copy
    /// waits and lands once sync is on again.
    #[tokio::test]
    async fn the_clients_copy_waits_out_a_gap_without_a_backend() {
        let (desk, game) = (Board::holding(b""), Board::holding(b""));
        let mut r = rig(ClipTarget::Fake(Some(desk.clone()))).await;
        r.enable(true);
        r.copy_on_client(7, WIRE_TEXT);
        desk.wait_offer(Some(WIRE_TEXT)).await;
        desk.close();
        r.available(false).await;
        r.enabled.store(false, Ordering::SeqCst);
        r.cmd(ClipCoordCmd::Retarget(ClipTarget::Fake(Some(game.clone()))));
        r.available(true).await;
        assert_eq!(game.offers(), [""; 0], "sync is off");
        r.enable(true);
        game.wait_offer(Some(WIRE_TEXT)).await;
    }

    async fn wt_pair() -> (
        wtransport::Connection,
        wtransport::Connection,
        wtransport::Endpoint<wtransport::endpoint::endpoint_side::Server>,
        wtransport::Endpoint<wtransport::endpoint::endpoint_side::Client>,
    ) {
        let identity = wtransport::Identity::self_signed(["localhost"]).unwrap();
        let cert_hash = identity.certificate_chain().as_slice()[0].hash();
        let loopback: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let server = wtransport::Endpoint::server(
            wtransport::ServerConfig::builder()
                .with_bind_address(loopback)
                .with_identity(identity)
                .build(),
        )
        .unwrap();
        let port = server.local_addr().unwrap().port();
        let client_ep = wtransport::Endpoint::client(
            wtransport::ClientConfig::builder()
                .with_bind_address(loopback)
                .with_server_certificate_hashes([cert_hash])
                .build(),
        )
        .unwrap();
        let (host, browser) = tokio::join!(
            async { server.accept().await.await.unwrap().accept().await.unwrap() },
            async {
                client_ep
                    .connect(format!("https://127.0.0.1:{port}"))
                    .await
                    .unwrap()
            }
        );
        (host, browser, server, client_ep)
    }

    async fn wt_fetch(browser: &wtransport::Connection, seq: u32, mime: &str) -> (u8, Vec<u8>) {
        let req = ClipFetch {
            seq,
            file_index: CLIP_FILE_INDEX_NONE,
            mime: mime.into(),
        };
        let answer = async {
            let (mut send, mut recv) = browser.open_bi().await.unwrap().await.unwrap();
            clipstream::write_fetch_request(&mut send, &req)
                .await
                .unwrap();
            let hdr = clipstream::read_fetch_hdr(&mut recv).await.unwrap();
            let data = match hdr.status {
                CLIP_FETCH_OK => clipstream::read_data(&mut recv, 1024).await.unwrap(),
                _ => Vec::new(),
            };
            (hdr.status, data)
        };
        tokio::time::timeout(HANG, answer).await.expect("an answer")
    }

    /// A browser session rides the same clipboard coordinator over WebTransport bi-streams in
    /// both directions: host copy -> browser fetch, and browser offer -> host paste.
    #[tokio::test]
    async fn webtransport_clipboard_round_trips_both_directions() {
        let (host, browser, _s, _c) = wt_pair().await;
        let desk = Board::holding(b"from host \xf0\x9f\x93\x8b");
        let enabled = Arc::new(AtomicBool::new(false));
        let grants = Arc::new(AtomicU32::new(GRANT_ALL));
        let files = Plane::new(grants.clone(), enabled.clone(), false);
        let mut clip = start(
            ClipConn::Web(host),
            enabled.clone(),
            grants,
            ClipTarget::Fake(Some(desk.clone())),
            files,
        )
        .await;

        enabled.store(true, Ordering::SeqCst);
        clip.cmd_tx.send(ClipCoordCmd::SetEnabled(true)).unwrap();
        let offer = tokio::time::timeout(HANG, clip.offer_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            wt_fetch(&browser, offer.seq, WIRE_TEXT).await,
            (CLIP_FETCH_OK, b"from host \xf0\x9f\x93\x8b".to_vec())
        );
        assert_eq!(
            wt_fetch(&browser, offer.seq + 1, WIRE_TEXT).await.0,
            CLIP_FETCH_STALE
        );

        // Browser offers text -> host app pastes -> coordinator opens a bi-stream to browser.
        clip.cmd_tx
            .send(ClipCoordCmd::RemoteOffer {
                seq: 11,
                mimes: vec![WIRE_TEXT.into()],
            })
            .unwrap();
        desk.wait_offer(Some(WIRE_TEXT)).await;

        let browser_serve = browser.clone();
        let responder = tokio::spawn(async move {
            let (mut send, mut recv) = browser_serve.accept_bi().await.unwrap();
            clipstream::read_stream_header(&mut recv).await.unwrap();
            let req = clipstream::read_fetch(&mut recv).await.unwrap();
            assert_eq!((req.seq, req.mime.as_str()), (11, WIRE_TEXT));
            let body = b"from browser";
            clipstream::write_fetch_hdr(
                &mut send,
                &ClipFetchHdr {
                    status: CLIP_FETCH_OK,
                    total_size: body.len() as u64,
                },
            )
            .await
            .unwrap();
            clipstream::write_data(&mut send, body).await.unwrap();
        });

        let pasted = tokio::time::timeout(HANG, desk.paste(WIRE_TEXT))
            .await
            .expect("host paste completes");
        responder.await.unwrap();
        assert_eq!(pasted, b"from browser");
    }

    /// A browser session never shares copied files, revoking GRANT_CLIPBOARD stops fetches and
    /// clears the browser's selection, and `spawn_decline_loop` declines on WebTransport.
    #[tokio::test]
    async fn webtransport_clipboard_strips_files_revokes_and_declines() {
        let dir = std::env::temp_dir().join(format!("pf-clip-wt-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.txt");
        std::fs::write(&file, b"hi").unwrap();

        let (host, browser, _s, _c) = wt_pair().await;
        let desk = Board::holding_files(std::slice::from_ref(&file));
        let enabled = Arc::new(AtomicBool::new(false));
        let grants = Arc::new(AtomicU32::new(GRANT_ALL));
        // Browsers always open with takes_files = false.
        let files = Plane::new(grants.clone(), enabled.clone(), false);
        let mut clip = start(
            ClipConn::Web(host),
            enabled.clone(),
            grants.clone(),
            ClipTarget::Fake(Some(desk.clone())),
            files,
        )
        .await;

        clip.cmd_tx.send(ClipCoordCmd::WantsFiles(true)).unwrap();
        enabled.store(true, Ordering::SeqCst);
        clip.cmd_tx.send(ClipCoordCmd::SetEnabled(true)).unwrap();
        let offer = tokio::time::timeout(HANG, clip.offer_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            offer.kinds.is_empty(),
            "files must be stripped on WebTransport: {offer:?}"
        );
        // Direct fetches for WIRE_FILES or sentinel seq 0 are declined even while enabled.
        assert_eq!(
            wt_fetch(&browser, offer.seq, WIRE_FILES).await.0,
            CLIP_FETCH_UNAVAILABLE
        );
        assert_eq!(wt_fetch(&browser, 0, WIRE_TEXT).await.0, CLIP_FETCH_STALE);

        // Browser offer installed, then GRANT_CLIPBOARD revoked.
        desk.copy_text(b"secret");
        let text_offer = tokio::time::timeout(HANG, clip.offer_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            wt_fetch(&browser, text_offer.seq, WIRE_TEXT).await,
            (CLIP_FETCH_OK, b"secret".to_vec())
        );
        clip.cmd_tx
            .send(ClipCoordCmd::RemoteOffer {
                seq: 3,
                mimes: vec![WIRE_TEXT.into()],
            })
            .unwrap();
        desk.wait_offer(Some(WIRE_TEXT)).await;
        grants.store(GRANT_ALL & !crate::GRANT_CLIPBOARD, Ordering::Relaxed);
        clip.cmd_tx.send(ClipCoordCmd::SetEnabled(false)).unwrap();
        desk.wait_offer(None).await;
        assert_eq!(
            wt_fetch(&browser, text_offer.seq, WIRE_TEXT).await.0,
            CLIP_FETCH_UNAVAILABLE
        );

        // Decline loop over WebTransport declines cleanly without hanging.
        let (host2, browser2, _s2, _c2) = wt_pair().await;
        crate::spawn_decline_loop(ClipConn::Web(host2));
        assert_eq!(
            wt_fetch(&browser2, 1, WIRE_TEXT).await.0,
            CLIP_FETCH_UNAVAILABLE
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
