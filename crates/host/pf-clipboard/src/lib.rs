//! Host-side shared clipboard and file receive.
//!
//! Wire protocol and the client half live in `punktfunk-core`
//! (`punktfunk_core::quic` + `punktfunk_core::clipboard`). This crate opens the
//! per-OS backends in [`host`] and bridges them to the QUIC and WebTransport
//! clipboard planes through [`host::session`]. A file a device sends goes to [`receive`], on a
//! connection of its own, with or without a clipboard.
//!
//! The orchestrator uses only this portable facade so its control loop compiles
//! on every host platform; the OS split is behind [`start`]. Evidence:
//! `design/clipboard-and-file-transfer.md`.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use punktfunk_core::quic::{clipstream, ClipFetch, ClipOffer, GRANT_CLIPBOARD};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};

/// The session connection carrying clipboard fetch bi-streams, whichever transport carries the
/// session. Native clients ride `quinn`. Browsers ride WebTransport and take no copied files.
#[derive(Clone)]
pub enum ClipConn {
    Quic(quinn::Connection),
    Web(wtransport::Connection),
}

pub(crate) enum ClipSend {
    Quic(quinn::SendStream),
    Web(wtransport::SendStream),
}

pub(crate) enum ClipRecv {
    Quic(quinn::RecvStream),
    Web(wtransport::RecvStream),
}

impl ClipSend {
    #[cfg_attr(
        not(any(target_os = "linux", target_os = "windows", target_os = "macos")),
        allow(dead_code)
    )]
    pub(crate) fn set_priority(&self, priority: i32) {
        match self {
            ClipSend::Quic(s) => {
                let _ = s.set_priority(priority);
            }
            ClipSend::Web(s) => s.set_priority(priority),
        }
    }

    pub(crate) fn reset(&mut self, code: u32) {
        match self {
            ClipSend::Quic(s) => {
                let _ = s.reset(quinn::VarInt::from_u32(code));
            }
            ClipSend::Web(s) => {
                let _ = s.reset(wtransport::VarInt::from_u32(code));
            }
        }
    }
}

impl AsyncWrite for ClipSend {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            ClipSend::Quic(s) => AsyncWrite::poll_write(Pin::new(s), cx, buf),
            ClipSend::Web(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            ClipSend::Quic(s) => AsyncWrite::poll_flush(Pin::new(s), cx),
            ClipSend::Web(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            ClipSend::Quic(s) => AsyncWrite::poll_shutdown(Pin::new(s), cx),
            ClipSend::Web(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

impl AsyncRead for ClipRecv {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            ClipRecv::Quic(s) => AsyncRead::poll_read(Pin::new(s), cx, buf),
            ClipRecv::Web(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl ClipConn {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn as_quic(&self) -> Option<&quinn::Connection> {
        match self {
            ClipConn::Quic(c) => Some(c),
            ClipConn::Web(_) => None,
        }
    }

    pub(crate) async fn accept_bi(&self) -> Result<(ClipSend, ClipRecv), ()> {
        match self {
            ClipConn::Quic(c) => c
                .accept_bi()
                .await
                .map(|(s, r)| (ClipSend::Quic(s), ClipRecv::Quic(r)))
                .map_err(|_| ()),
            ClipConn::Web(c) => c
                .accept_bi()
                .await
                .map(|(s, r)| (ClipSend::Web(s), ClipRecv::Web(r)))
                .map_err(|_| ()),
        }
    }

    #[cfg_attr(
        not(any(target_os = "linux", target_os = "windows", target_os = "macos")),
        allow(dead_code)
    )]
    pub(crate) async fn open_fetch(
        &self,
        req: &ClipFetch,
    ) -> std::io::Result<(ClipSend, ClipRecv)> {
        let (mut send, recv) = match self {
            ClipConn::Quic(c) => {
                let (s, r) = c.open_bi().await.map_err(std::io::Error::other)?;
                (ClipSend::Quic(s), ClipRecv::Quic(r))
            }
            ClipConn::Web(c) => {
                let (s, r) = c
                    .open_bi()
                    .await
                    .map_err(std::io::Error::other)?
                    .await
                    .map_err(std::io::Error::other)?;
                (ClipSend::Web(s), ClipRecv::Web(r))
            }
        };
        send.set_priority(-1);
        clipstream::write_fetch_request(&mut send, req).await?;
        Ok((send, recv))
    }
}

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
///
/// A seat host follows the box's Seat defaults (`seat-defaults.json`), so toggling
/// Shared clipboard on a door reaches a running seat host's next session without
/// restarting it. While `seat-defaults.json` is absent or omits `clipboard` (for example
/// while an upgraded door waits to adopt the owner's setting), the seat keeps its own
/// value — matching `dualsense_usbip`, `webtransport` and `ipv6`. Once the box sets
/// `clipboard` in `seat-defaults.json`, the box's value wins on every seat.
pub fn policy() -> Option<u8> {
    resolve_policy(
        pf_host_config::seat_defaults::is_seat_host(),
        pf_host_config::seat_defaults::of_box().as_ref(),
        pf_host_config::config().clipboard,
    )
}

fn resolve_policy(
    is_seat: bool,
    box_defaults: Option<&pf_host_config::seat_defaults::SeatDefaults>,
    own: pf_host_config::ClipboardPolicy,
) -> Option<u8> {
    let active = if is_seat {
        box_defaults.and_then(|d| d.clipboard).unwrap_or(own)
    } else {
        own
    };
    policy_bits(active)
}

fn policy_bits(policy: pf_host_config::ClipboardPolicy) -> Option<u8> {
    use pf_host_config::ClipboardPolicy;
    use punktfunk_core::quic::{CLIP_POLICY_FILES, CLIP_POLICY_TEXT};
    match policy {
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
    conn: ClipConn,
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
pub fn spawn_decline_loop(conn: ClipConn) {
    tokio::spawn(async move {
        while let Ok((send, recv)) = conn.accept_bi().await {
            tokio::spawn(decline_fetch(send, recv));
        }
    });
}

/// Answer one clipboard fetch with a non-OK status header and finish the send half.
pub(crate) async fn write_decline(send: &mut ClipSend, status: u8) {
    let hdr = punktfunk_core::quic::ClipFetchHdr {
        status,
        total_size: 0,
    };
    if clipstream::write_fetch_hdr(send, &hdr).await.is_ok() {
        let _ = send.shutdown().await;
    }
}

/// Read one fetch and answer that there is no clipboard to read.
async fn decline_fetch(mut send: ClipSend, mut recv: ClipRecv) {
    use punktfunk_core::quic::CLIP_FETCH_UNAVAILABLE;
    if clipstream::read_stream_header(&mut recv).await.is_err() {
        send.reset(clipstream::CLIP_CANCELLED_CODE);
        return;
    }
    if clipstream::read_fetch(&mut recv).await.is_err() {
        return;
    }
    write_decline(&mut send, CLIP_FETCH_UNAVAILABLE).await;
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

    #[test]
    fn policy_bits_map_each_setting() {
        use pf_host_config::ClipboardPolicy;
        use punktfunk_core::quic::{CLIP_POLICY_FILES, CLIP_POLICY_TEXT};
        assert_eq!(policy_bits(ClipboardPolicy::Off), None);
        assert_eq!(policy_bits(ClipboardPolicy::Text), Some(CLIP_POLICY_TEXT));
        assert_eq!(
            policy_bits(ClipboardPolicy::Files),
            Some(CLIP_POLICY_TEXT | CLIP_POLICY_FILES)
        );
    }

    #[test]
    fn seat_policy_follows_box_and_falls_back_when_missing() {
        use pf_host_config::seat_defaults::SeatDefaults;
        use pf_host_config::{ClipboardPolicy, HostConfig};
        use punktfunk_core::quic::{CLIP_POLICY_FILES, CLIP_POLICY_TEXT};

        let box_with = |clipboard| {
            SeatDefaults::of(&HostConfig {
                clipboard,
                ..Default::default()
            })
        };

        // Standalone host follows its own config.
        assert_eq!(
            resolve_policy(false, None, ClipboardPolicy::Text),
            Some(CLIP_POLICY_TEXT)
        );
        assert_eq!(resolve_policy(false, None, ClipboardPolicy::Off), None);

        // Seat host follows SeatDefaults over its own config.
        let box_text = box_with(ClipboardPolicy::Text);
        let box_files = box_with(ClipboardPolicy::Files);
        let box_off = box_with(ClipboardPolicy::Off);
        assert_eq!(
            resolve_policy(true, Some(&box_text), ClipboardPolicy::Off),
            Some(CLIP_POLICY_TEXT)
        );
        assert_eq!(
            resolve_policy(true, Some(&box_off), ClipboardPolicy::Files),
            None
        );
        assert_eq!(
            resolve_policy(true, Some(&box_files), ClipboardPolicy::Off),
            Some(CLIP_POLICY_TEXT | CLIP_POLICY_FILES)
        );

        // Missing file or omitted clipboard key falls back to the host's own value.
        assert_eq!(
            resolve_policy(true, None, ClipboardPolicy::Files),
            Some(CLIP_POLICY_TEXT | CLIP_POLICY_FILES)
        );
        let mut box_missing_clip = box_with(ClipboardPolicy::Off);
        box_missing_clip.clipboard = None;
        assert_eq!(
            resolve_policy(true, Some(&box_missing_clip), ClipboardPolicy::Text),
            Some(CLIP_POLICY_TEXT)
        );
    }

    #[test]
    fn seat_policy_end_to_end_reads_trust_dir_and_falls_back_when_missing() {
        use punktfunk_core::quic::{CLIP_POLICY_FILES, CLIP_POLICY_TEXT};

        const MODE_ENV: &str = "PF_TEST_CLIP_SEAT_MODE";
        if let Ok(mode) = std::env::var(MODE_ENV) {
            match mode.as_str() {
                "from_box" => assert_eq!(policy(), Some(CLIP_POLICY_TEXT)),
                "box_wins_over_env" => assert_eq!(policy(), Some(CLIP_POLICY_TEXT)),
                "missing_file" => assert_eq!(policy(), Some(CLIP_POLICY_TEXT | CLIP_POLICY_FILES)),
                "missing_file_env_off" => assert_eq!(policy(), None),
                other => panic!("unknown mode {other}"),
            }
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "pf-clip-seat-e2e-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let trust_with = dir.join("trust-with");
        let trust_empty = dir.join("trust-empty");
        let cfg_files = dir.join("cfg-files");
        std::fs::create_dir_all(&trust_with).unwrap();
        std::fs::create_dir_all(&trust_empty).unwrap();
        std::fs::create_dir_all(&cfg_files).unwrap();
        std::fs::write(
            trust_with.join(pf_host_config::seat_defaults::FILE),
            r#"{"clipboard":"text"}"#,
        )
        .unwrap();
        std::fs::write(
            cfg_files.join("host-settings.json"),
            r#"{"version":1,"clipboard":"files"}"#,
        )
        .unwrap();

        let exe = std::env::current_exe().unwrap();
        let test_name = "tests::seat_policy_end_to_end_reads_trust_dir_and_falls_back_when_missing";

        let run =
            |mode: &str, trust: &std::path::Path, cfg: &std::path::Path, clip_env: Option<&str>| {
                let mut cmd = std::process::Command::new(&exe);
                cmd.args(["--exact", test_name, "--nocapture"])
                    .env(MODE_ENV, mode)
                    .env("PUNKTFUNK_SEAT_SESSION", "1")
                    .env("PUNKTFUNK_SEAT_ID", "0123456789abcdef")
                    .env("PUNKTFUNK_TRUST_DIR", trust)
                    .env("PUNKTFUNK_CONFIG_DIR", cfg)
                    .env_remove("PUNKTFUNK_CLIPBOARD");
                if let Some(v) = clip_env {
                    cmd.env("PUNKTFUNK_CLIPBOARD", v);
                }
                let out = cmd.output().unwrap();
                assert!(
                    out.status.success(),
                    "mode={mode} failed:\nstdout: {}\nstderr: {}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr),
                );
            };

        run("from_box", &trust_with, &trust_empty, None);
        run("box_wins_over_env", &trust_with, &trust_empty, Some("off"));
        run("missing_file", &trust_empty, &cfg_files, None);
        run(
            "missing_file_env_off",
            &trust_empty,
            &cfg_files,
            Some("off"),
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
