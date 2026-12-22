//! Host clipboard coordinator (`design/clipboard-and-file-transfer.md`).
//!
//! One task per streaming session: the platform [`super::HostClipboard`] on one
//! side, the QUIC clipboard plane on the other. Host copy becomes a [`ClipOffer`]
//! on `offer_tx`; inbound `accept_bi` fetches read the host selection while
//! [`crate::sync_permitted`];
//! [`ClipCoordCmd::RemoteOffer`] installs a lazy host source; [`ClipEvent::Paste`]
//! opens an outbound fetch and fills the [`PasteResponder`].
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

use super::{ClipEvent, HostClipboard, PasteResponder};
use crate::{ClipCoord, ClipCoordCmd};

/// 60 s: a silent client must not hang the host app's paste pipe; the paste then goes empty.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// Open `target` and spawn the session's coordinator, with or without a backend.
pub async fn start(
    conn: quinn::Connection,
    clip_enabled: Arc<AtomicBool>,
    grants: Arc<AtomicU32>,
    target: crate::ClipTarget,
) -> ClipCoord {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (offer_tx, offer_rx) = tokio::sync::mpsc::unbounded_channel();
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
    };
    tokio::spawn(session.run(cmd_rx));
    ClipCoord {
        available,
        cmd_tx,
        offer_rx,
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
    conn: quinn::Connection,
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
}

impl Session {
    async fn run(mut self, mut cmd_rx: UnboundedReceiver<ClipCoordCmd>) {
        loop {
            tokio::select! {
                cmd = cmd_rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    self.on_cmd(cmd).await;
                }
                ev = next_event(&mut self.bound) => self.on_event(ev),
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
    }

    async fn on_cmd(&mut self, cmd: ClipCoordCmd) {
        match cmd {
            ClipCoordCmd::SetEnabled(true) => self.share_newest(),
            ClipCoordCmd::SetEnabled(false) => {
                self.client_offer = None;
                self.install(&[]);
            }
            ClipCoordCmd::RemoteOffer { seq, mimes } => {
                // Re-check here: a revoke can land after this offer was queued.
                if self.permitted() {
                    self.client_seq = seq;
                    self.install(&mimes);
                    self.client_offer = (!mimes.is_empty()).then_some(mimes);
                }
            }
            ClipCoordCmd::Retarget(target) => self.retarget(target).await,
        }
    }

    fn on_event(&mut self, ev: ClipEvent) {
        match ev {
            ClipEvent::Selection { mimes } => {
                if !mimes.is_empty() {
                    self.client_offer = None;
                }
                self.announce(mimes);
            }
            ClipEvent::Paste { mime, responder } => {
                // Off-task: the loop must keep serving. A paste fetches from the client
                // only if sync is permitted when the host app asks.
                tokio::spawn(fetch_into_pipe(
                    self.conn.clone(),
                    self.client_seq,
                    mime,
                    responder,
                    self.permitted(),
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
                Some(mimes) => self.install(mimes),
                None => self.announce(self.selection()),
            }
        }
        self.publish();
    }

    /// Give each side the newest copy: the client's offer to the host, else the host's selection
    /// to the client, so an enable is not a silent empty clipboard.
    fn share_newest(&mut self) {
        match &self.client_offer {
            Some(mimes) => self.install(mimes),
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

    /// Offer `mimes` to the host's apps; none clears what the client offered.
    fn install(&self, mimes: &[String]) {
        let Some(b) = &self.bound else { return };
        let res = if mimes.is_empty() {
            b.backend.clear_offer()
        } else {
            b.backend.set_offer(mimes)
        };
        if let Err(e) = res {
            tracing::debug!(error = %e, "clipboard apply remote offer failed");
        }
    }

    /// Offer the host's `mimes` to the client, while sync is permitted.
    fn announce(&mut self, mimes: Vec<String>) {
        if !self.permitted() {
            return;
        }
        let seq = self.take_seq();
        self.host_seq.store(seq, Ordering::SeqCst);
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

/// One device fetch of the host selection. Sync is read at use: a stream opened before a revoke
/// is refused after it, and a read in flight when the revoke lands is not sent.
async fn serve_fetch(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    backend: Arc<HostClipboard>,
    host_seq: Arc<AtomicU32>,
    grants: Arc<AtomicU32>,
    enabled: Arc<AtomicBool>,
) {
    let _ = send.set_priority(-1);
    if clipstream::read_stream_header(&mut recv).await.is_err() {
        let _ = send.reset(clipstream::cancelled_code());
        return;
    }
    let req = match clipstream::read_fetch(&mut recv).await {
        Ok(r) => r,
        Err(_) => return,
    };

    let decline = |status: u8| ClipFetchHdr {
        status,
        total_size: 0,
    };
    if !crate::sync_permitted(&grants, &enabled) {
        let _ = clipstream::write_fetch_hdr(&mut send, &decline(CLIP_FETCH_UNAVAILABLE)).await;
        return;
    }
    if req.seq != host_seq.load(Ordering::SeqCst) {
        let _ = clipstream::write_fetch_hdr(&mut send, &decline(CLIP_FETCH_STALE)).await;
        return;
    }

    match backend.read_current(&req.mime).await {
        Ok(_) if !crate::sync_permitted(&grants, &enabled) => {
            let _ = clipstream::write_fetch_hdr(&mut send, &decline(CLIP_FETCH_UNAVAILABLE)).await;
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
        Err(_) => {
            let _ = clipstream::write_fetch_hdr(&mut send, &decline(CLIP_FETCH_UNAVAILABLE)).await;
        }
    }
}

/// Any failure or `enabled == false` responds empty so the host paste pipe does not hang.
async fn fetch_into_pipe(
    conn: quinn::Connection,
    seq: u32,
    mime: String,
    responder: PasteResponder,
    enabled: bool,
) {
    if !enabled {
        responder.respond(Vec::new()).await;
        return;
    }
    let req = ClipFetch {
        seq,
        file_index: CLIP_FILE_INDEX_NONE,
        mime,
    };
    let fetched = tokio::time::timeout(FETCH_TIMEOUT, async {
        let (send, mut recv) = clipstream::open_fetch(&conn, &req).await.ok()?;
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
    .flatten();

    responder.respond(fetched.unwrap_or_default()).await;
}

#[cfg(test)]
mod tests {
    use super::super::{fake::Board, WIRE_HTML, WIRE_TEXT};
    use super::*;
    use crate::ClipTarget;
    use punktfunk_core::quic::{endpoint, GRANT_ALL};

    const HANG: Duration = Duration::from_secs(5);

    /// A coordinator over a loopback connection, and the client's end of it.
    struct Rig {
        clip: ClipCoord,
        enabled: Arc<AtomicBool>,
        client: quinn::Connection,
        _endpoints: (quinn::Endpoint, quinn::Endpoint),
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
        let clip = start(host, enabled.clone(), grants, target).await;
        Rig {
            clip,
            enabled,
            client,
            _endpoints: (server, dialer),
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
}
