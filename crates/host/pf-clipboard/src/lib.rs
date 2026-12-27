//! Host-side shared clipboard and file receive.
//!
//! Wire protocol and the client half live in `punktfunk-core`
//! (`punktfunk_core::quic` + `punktfunk_core::clipboard`). This crate opens the
//! per-OS backends in [`host`] and bridges them to the QUIC clipboard plane
//! through [`host::session`]. A file a device sends goes to [`receive`], on a
//! connection of its own, with or without a clipboard.
//!
//! The orchestrator uses only this portable facade so its control loop compiles
//! on every host platform; the OS split is behind [`start`]. Evidence:
//! `design/clipboard-and-file-transfer.md`.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use punktfunk_core::quic::{ClipOffer, GRANT_CLIPBOARD};

/// Sync runs only while the session holds `GRANT_CLIPBOARD` and its device turned sync on. Every
/// clipboard gate calls this at use, so a revoke by any path stops both directions. It takes the
/// atomics, not their values, so no caller can pass a stale copy.
pub fn sync_permitted(grants: &AtomicU32, enabled: &AtomicBool) -> bool {
    grants.load(Ordering::Relaxed) & GRANT_CLIPBOARD != 0 && enabled.load(Ordering::SeqCst)
}

pub mod copies;
#[cfg(target_os = "linux")]
pub mod dragout;
pub mod landing;

/// A host with no covers to map: every ask about a drag is answered with no files.
#[cfg(not(target_os = "linux"))]
pub mod dragout {
    #[derive(Debug, PartialEq, Eq)]
    pub enum Seen {
        Mapped,
        Files(Vec<u8>),
        Settled,
    }

    pub struct Covers {
        pub seen: tokio::sync::mpsc::UnboundedReceiver<Seen>,
    }

    impl Covers {
        pub fn map() -> std::io::Result<Covers> {
            Err(std::io::ErrorKind::Unsupported.into())
        }

        pub fn end(&mut self, _end: u8) {}
    }
}
pub mod receive;

/// Per-OS backends and the backend-agnostic [`host::session`] coordinator.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub mod host;

/// The host's clipboard setting as a `CLIP_POLICY_*` bitfield. `Off` is `None`
/// (default): the host neither advertises the cap nor starts [`host::session`].
pub fn policy() -> Option<u8> {
    use pf_host_config::ClipboardPolicy;
    use punktfunk_core::quic::{CLIP_POLICY_FILES, CLIP_POLICY_TEXT};
    match pf_host_config::config().clipboard {
        ClipboardPolicy::Off => None,
        ClipboardPolicy::Text => Some(CLIP_POLICY_TEXT),
        ClipboardPolicy::Files => Some(CLIP_POLICY_TEXT | CLIP_POLICY_FILES),
    }
}

pub fn enabled() -> bool {
    policy().is_some()
}

/// Whether the host's setting takes files a device sends.
pub fn takes_files() -> bool {
    policy().is_some_and(|p| p & punktfunk_core::quic::CLIP_POLICY_FILES != 0)
}

/// Linux still advertises when the compositor has no data-control; enable then
/// returns `BACKEND_UNAVAILABLE` so the client can say why.
pub fn cap_advertised() -> bool {
    enabled()
        && cfg!(any(
            target_os = "linux",
            target_os = "windows",
            target_os = "macos"
        ))
}

/// Session-loop → coordinator. Defined here so the control loop compiles on
/// hosts with no backend; the consumer lives only where [`host::session`] does.
pub enum ClipCoordCmd {
    /// Sync toggle. On: (re)announce the current host clipboard. Off: drop any
    /// selection this session owns and stop forwarding host copies.
    SetEnabled(bool),
    /// Whether the device asked for files with its clipboard. It goes before the toggle.
    WantsFiles(bool),
    /// Client copy: install the offered wire MIMEs as a lazy host selection
    /// (empty = clear). Ignored while sync is off.
    RemoteOffer { seq: u32, mimes: Vec<String> },
    /// The session streams from another compositor: share the clipboard there.
    Retarget(ClipTarget),
}

pub struct ClipCoord {
    /// False while no backend is bound. The control loop then answers enable with
    /// `CLIP_REASON_BACKEND_UNAVAILABLE`, and answers it again when the value moves. Its sender
    /// is gone on an inert handle and once the coordinator ended.
    pub available: tokio::sync::watch::Receiver<bool>,
    pub cmd_tx: tokio::sync::mpsc::UnboundedSender<ClipCoordCmd>,
    pub offer_rx: tokio::sync::mpsc::UnboundedReceiver<ClipOffer>,
    /// On a session whose desktop can show the device a drag. `None` on every other.
    pub drags: Option<Drags>,
}

/// What a session needs to answer a device that asks what is dragged on this host.
#[derive(Clone)]
pub struct Drags {
    /// Where the dragged files are kept for the device.
    pub plane: Arc<copies::Plane>,
    /// Puts the covers up: [`dragout::Covers::map`], or a test's stand-in.
    pub map: fn() -> std::io::Result<dragout::Covers>,
}

/// Where a session's clipboard lives.
pub enum ClipTarget {
    /// No display clipboard: the protocol-test source.
    None,
    /// The compositor the process environment names.
    Session,
    /// A gamescope session's Xwayland, once the stream has one.
    Gamescope(GamescopeXwayland),
    /// A clipboard in this process's memory; `None` opens none.
    #[cfg(test)]
    Fake(Option<Arc<host::fake::Board>>),
}

impl ClipCoord {
    /// A handle nothing runs behind: no clipboard, and it takes every command.
    pub fn inert() -> ClipCoord {
        ClipCoord {
            available: tokio::sync::watch::channel(false).1,
            cmd_tx: tokio::sync::mpsc::unbounded_channel().0,
            offer_rx: tokio::sync::mpsc::unbounded_channel().1,
            drags: None,
        }
    }
}

/// The X displays of the session's gamescope, set by the stream once it has a gamescope. The
/// clipboard waits until then: at handshake the gamescope may not exist yet.
#[derive(Clone, Default)]
pub struct GamescopeXwayland(Arc<Mutex<Option<Displays>>>);

type Displays = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

impl GamescopeXwayland {
    /// `displays` lists the session gamescope's X displays, first one preferred.
    pub fn set(&self, displays: impl Fn() -> Vec<String> + Send + Sync + 'static) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(displays));
    }

    /// Empty until [`Self::set`]; a lookup runs outside the lock.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn displays(&self) -> Vec<String> {
        let displays = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        displays.map(|f| f()).unwrap_or_default()
    }
}

/// Open the backend `target` names and spawn [`host::session`], which runs on without one when it
/// does not open. `None` for [`ClipTarget::None`] and while the operator has the clipboard off:
/// nothing runs, so the caller declines fetches ([`spawn_decline_loop`]). `grants` is the
/// session's live grant mask, read by [`sync_permitted`]. `files` is the session's copied
/// files, which its device's file connection shares ([`receive::Receiver::plane`]).
pub async fn start(
    conn: quinn::Connection,
    clip_enabled: Arc<AtomicBool>,
    grants: Arc<AtomicU32>,
    target: ClipTarget,
    files: Arc<copies::Plane>,
) -> Option<ClipCoord> {
    if matches!(target, ClipTarget::None) || !enabled() {
        return None;
    }
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    return Some(host::session::start(conn, clip_enabled, grants, target, files).await);
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = (conn, clip_enabled, grants, files);
        None
    }
}

/// The `accept_bi` consumer of a session [`start`] runs nothing for. Answers
/// `CLIP_FETCH_UNAVAILABLE` instead of hanging. Exactly one consumer of
/// `accept_bi` runs (this or the coordinator). The control stream is already
/// accepted, so this loop only sees clipboard fetch streams.
pub fn spawn_decline_loop(conn: quinn::Connection) {
    tokio::spawn(async move {
        while let Ok((send, recv)) = conn.accept_bi().await {
            tokio::spawn(decline_fetch(send, recv));
        }
    });
}

/// Read one fetch and answer that there is no clipboard to read.
async fn decline_fetch(mut send: quinn::SendStream, mut recv: quinn::RecvStream) {
    use punktfunk_core::quic::{clipstream, ClipFetchHdr, CLIP_FETCH_UNAVAILABLE};
    if clipstream::read_stream_header(&mut recv).await.is_err() {
        let _ = send.reset(clipstream::cancelled_code());
        return;
    }
    if clipstream::read_fetch(&mut recv).await.is_err() {
        return;
    }
    let none = ClipFetchHdr {
        status: CLIP_FETCH_UNAVAILABLE,
        total_size: 0,
    };
    let _ = clipstream::write_fetch_hdr(&mut send, &none).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::quic::GRANT_ALL;

    #[test]
    fn sync_needs_the_live_grant() {
        let permitted =
            |grants: u32, on: bool| sync_permitted(&AtomicU32::new(grants), &AtomicBool::new(on));
        assert!(permitted(GRANT_ALL, true));
        assert!(!permitted(GRANT_ALL & !GRANT_CLIPBOARD, true));
        assert!(!permitted(0, true));
        assert!(!permitted(GRANT_ALL & !GRANT_CLIPBOARD, false));
        assert!(!permitted(GRANT_ALL, false));

        let grants = AtomicU32::new(GRANT_ALL);
        let on = AtomicBool::new(true);
        assert!(sync_permitted(&grants, &on));
        grants.store(GRANT_ALL & !GRANT_CLIPBOARD, Ordering::Relaxed);
        assert!(!sync_permitted(&grants, &on));
    }
}
