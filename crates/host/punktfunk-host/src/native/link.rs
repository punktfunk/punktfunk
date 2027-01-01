//! The session's control connection, whichever transport carries it.
//!
//! The native plane rides quinn; a browser rides WebTransport (`design/web-client.md`). Video
//! goes through `Session`'s `Box<dyn Transport>`; audio, cursor, rumble and HID out call
//! `send_datagram` here, and the handshake and control plane are streams on the connection.
//!
//! **An enum, not a trait.** Both variants are known at compile time, so no `dyn`, and `async fn`
//! stays an ordinary `async fn`: a `dyn`-compatible trait would box a future on `closed()`, which
//! is on the per-session path. Datagrams carry a kind on both.
//!
//! Path questions and `close` delegate rather than branch: WebTransport *is* QUIC, and
//! `wtransport` hands out the `quinn::Connection` underneath ([`SessionLink::quic`]), so they
//! have one answer for both.

use punktfunk_core::quic::v2::clock::SessionClock;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The control stream's write half, whichever carrier. Delegates every poll, because both
/// halves already implement tokio's traits — this exists so the session code can name one type.
pub(crate) enum CtlSend {
    Quic(quinn::SendStream),
    Web(wtransport::SendStream),
}

/// The control stream's read half. See [`CtlSend`].
pub(crate) enum CtlRecv {
    Quic(quinn::RecvStream),
    Web(wtransport::RecvStream),
}

/// The control stream's frames, read cancel-safe under `select!`.
pub(crate) type CtlReader = punktfunk_core::quic::v2::io::FrameReader<CtlRecv>;

impl AsyncWrite for CtlSend {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            CtlSend::Quic(s) => AsyncWrite::poll_write(Pin::new(s), cx, buf),
            CtlSend::Web(s) => Pin::new(s).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            CtlSend::Quic(s) => AsyncWrite::poll_flush(Pin::new(s), cx),
            CtlSend::Web(s) => Pin::new(s).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            CtlSend::Quic(s) => AsyncWrite::poll_shutdown(Pin::new(s), cx),
            CtlSend::Web(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

impl AsyncRead for CtlRecv {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            CtlRecv::Quic(s) => AsyncRead::poll_read(Pin::new(s), cx, buf),
            CtlRecv::Web(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

/// What accepting the control stream produced.
pub(crate) enum Accepted {
    Stream(CtlSend, CtlRecv),
    /// A `punktfunk/2` connection opened for management: its first stream is a request, and
    /// no session follows.
    Management(quinn::SendStream, quinn::RecvStream),
    /// A connection a device opened for the files it sends beside its session: its first
    /// stream is a transfer.
    Files(quinn::SendStream, quinn::RecvStream),
    /// A clean application close before any stream: a reachability probe, not a client.
    ProbeClose,
}

/// A session's state on either carrier: who it is, and its media clock.
pub(crate) struct V2Session {
    pub session_id: [u8; 16],
    /// The session's media clock. Every host stamp it sends leaves in its time: video pts,
    /// audio and timing datagrams, and clock echoes.
    pub clock: Arc<SessionClock>,
    suite: Mutex<Option<punktfunk_core::crypto::MediaSuite>>,
}

impl V2Session {
    pub(crate) fn new() -> V2Session {
        let mut session_id = [0u8; 16];
        rand::Rng::fill_bytes(&mut rand::rng(), &mut session_id);
        V2Session {
            session_id,
            clock: Arc::new(SessionClock::new()),
            suite: Mutex::new(None),
        }
    }

    /// The media AEAD, fixed by the handshake before the `ServerHello` that names it. `None` on
    /// a carrier that already encrypts.
    pub(crate) fn settle(&self, suite: Option<punktfunk_core::crypto::MediaSuite>) {
        *self.suite.lock().unwrap_or_else(|e| e.into_inner()) = suite;
    }

    pub(crate) fn suite(&self) -> Option<punktfunk_core::crypto::MediaSuite> {
        *self.suite.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A `punktfunk/1` datagram as it leaves: host stamps in session time, its kind in front.
    /// `None` for a datagram with no kind, a bug the caller drops.
    pub(crate) fn outgoing(&self, mut payload: Vec<u8>) -> Option<Vec<u8>> {
        self.clock.retime_datagram(&mut payload);
        punktfunk_core::quic::v2::dgram::wrap(&payload)
    }
}

/// One client datagram the session reads.
pub(crate) enum Incoming {
    /// Audio, input or a host-event kind: the `punktfunk/1` datagram inside.
    Plain(Vec<u8>),
    /// The client's receive state.
    Feedback(punktfunk_core::quic::v2::dgram::Feedback),
    /// The client's frame report; `None` when its entries do not read.
    FrameReport(Option<Vec<punktfunk_core::quic::v2::report::Entry>>),
    /// A client's VR state with its number, read and checked.
    VrState(u32, Box<punktfunk_core::quic::v2::vr::State>),
}

/// What a client's `punktfunk/2` datagram carries, or `None` for a kind the session takes
/// nothing from.
fn incoming(b: &[u8]) -> Option<Incoming> {
    use punktfunk_core::quic::v2::dgram::{decode, Dgram};
    match decode(b) {
        Some(Dgram::Audio(p) | Dgram::InputState(p) | Dgram::HostEvent(p)) => {
            Some(Incoming::Plain(p.to_vec()))
        }
        Some(Dgram::Feedback(fb)) => Some(Incoming::Feedback(fb)),
        Some(Dgram::FrameReport(p)) => Some(Incoming::FrameReport(
            punktfunk_core::quic::v2::report::decode(p).ok(),
        )),
        Some(Dgram::Pose(p)) => punktfunk_core::quic::v2::vr::State::decode(p)
            .map(|(seq, state)| Incoming::VrState(seq, Box::new(state))),
        _ => None,
    }
}

/// The native carrier of a `punktfunk/2` session: its connection, and the endpoint's socket
/// that media leaves from. Derefs to the session's [`V2Session`].
pub(crate) struct V2Link {
    pub conn: quinn::Connection,
    /// A clone of the endpoint's socket: media leaves from the address the client dialed.
    pub media_socket: Arc<std::net::UdpSocket>,
    pub s: Arc<V2Session>,
    /// The key the session is keyed by ([`SessionLink::peer_fingerprint`]). The presented
    /// certificate's fingerprint until [`Self::keyed_by`] names the record.
    device: Option<[u8; 32]>,
}

impl V2Link {
    pub(crate) fn new(conn: quinn::Connection, media_socket: Arc<std::net::UdpSocket>) -> V2Link {
        V2Link {
            device: punktfunk_core::quic::endpoint::peer_fingerprint(&conn),
            conn,
            media_socket,
            s: Arc::new(V2Session::new()),
        }
    }

    /// Key the session by the name of the record the presented certificate names or pins
    /// ([`crate::native_pairing::NativePairing::device_name`]). An ML-DSA-87 certificate is
    /// noted on that record, so a record approved after its device left still lists it.
    pub(crate) fn keyed_by(self, np: &crate::native_pairing::NativePairing) -> V2Link {
        let mldsa87 = Some(crate::https::KeyAlgorithm::MlDsa87);
        let alg = super::presented_key(&self.conn).filter(|k| Some(*k) == mldsa87);
        let device = self.device.and_then(|fp| np.device_name(&fp, alg));
        V2Link { device, ..self }
    }

    /// [`Self::keyed_by`] on a seat host for an ML-DSA-87 certificate: waits up to `wait` for
    /// the box's copy to show the record the certificate pins
    /// ([`crate::native_pairing::NativePairing::pinned_name_within`]).
    pub(crate) async fn keyed_within(
        self,
        np: &crate::native_pairing::NativePairing,
        wait: std::time::Duration,
    ) -> V2Link {
        let device = match self.device {
            Some(fp) => np.pinned_name_within(&fp, wait).await,
            None => None,
        };
        V2Link { device, ..self }
    }
}

impl std::ops::Deref for V2Link {
    type Target = V2Session;
    fn deref(&self) -> &V2Session {
        &self.s
    }
}

/// One client's control connection. Cheap to clone — every variant is a handle.
#[derive(Clone)]
pub(crate) enum SessionLink {
    /// The native plane: datagrams carry a kind, and media rides the connection's own socket.
    QuicV2(quinn::Connection, Arc<V2Link>),
    /// The browser plane: the same protocol over one WebTransport session, the device
    /// fingerprint its key signature proved (`None` before admission and under `serve --open`),
    /// and the page server and page it came through ([`Self::via`]).
    Web(
        wtransport::Connection,
        Option<[u8; 32]>,
        Arc<V2Session>,
        Arc<crate::native_pairing::Via>,
    ),
}

impl SessionLink {
    /// The QUIC connection underneath, which both carriers have.
    pub(crate) fn quic(&self) -> &quinn::Connection {
        match self {
            SessionLink::QuicV2(c, _) => c,
            SessionLink::Web(c, ..) => c.quic_connection(),
        }
    }

    /// Smoothed round trip of the connection underneath.
    pub(crate) fn rtt(&self) -> std::time::Duration {
        self.quic().rtt()
    }

    /// Unreliable datagram: audio, cursor, rumble, HID out.
    ///
    /// The three outcomes callers actually act on, because they act differently: a frame too big
    /// for this path is dropped and the plane continues, while datagrams being unavailable at all
    /// ends the plane rather than pacing a wire that cannot take it.
    pub(crate) fn send_datagram(&self, payload: Vec<u8>) -> DatagramSend {
        match self {
            // Host stamps leave in session time. Every datagram the host sends has a kind; one
            // without is a bug, dropped here.
            SessionLink::QuicV2(c, v2) => match v2.outgoing(payload) {
                Some(w) => match c.send_datagram(w.into()) {
                    Ok(()) => DatagramSend::Sent,
                    Err(quinn::SendDatagramError::TooLarge) => DatagramSend::TooLarge,
                    Err(_) => DatagramSend::Unavailable,
                },
                None => DatagramSend::TooLarge,
            },
            // Not the quinn connection: a WebTransport datagram carries a session-id prefix, so
            // it has to go through the layer that writes one.
            SessionLink::Web(c, _, v2, _) => {
                let Some(payload) = v2.outgoing(payload) else {
                    return DatagramSend::TooLarge;
                };
                match c.send_datagram(&payload) {
                    Ok(()) => DatagramSend::Sent,
                    Err(wtransport::error::SendDatagramError::TooLarge) => DatagramSend::TooLarge,
                    Err(_) => DatagramSend::Unavailable,
                }
            }
        }
    }

    /// The next datagram from the peer — mic, rich input, pen. `Err` once the peer is gone.
    pub(crate) async fn read_datagram(&self) -> Result<Incoming, LinkClosed> {
        match self {
            // The payload is the datagram the session logic already reads. A kind it does not
            // take from a client is skipped.
            SessionLink::QuicV2(c, _) => loop {
                let b = c.read_datagram().await.map_err(LinkClosed::from)?;
                if let Some(p) = incoming(&b) {
                    break Ok(p);
                }
            },
            SessionLink::Web(c, ..) => loop {
                let d = c.receive_datagram().await.map_err(LinkClosed::from)?;
                if let Some(p) = incoming(&d.payload()) {
                    break Ok(p);
                }
            },
        }
    }

    /// Largest datagram [`Self::send_datagram`] will take. Lower on the browser plane — HTTP/3
    /// framing comes out of the same budget — which is why callers must ask rather than assume
    /// 1500-MTU maths.
    pub(crate) fn max_datagram_size(&self) -> Option<usize> {
        use punktfunk_core::config::{DATAGRAM_QUEUE_OVERHEAD, DATAGRAM_SEND_BUFFER};
        // quinn reports what the path carries, yet refuses a datagram its send buffer cannot
        // hold. On a jumbo path the buffer is the smaller of the two.
        const BUFFER: usize = DATAGRAM_SEND_BUFFER - DATAGRAM_QUEUE_OVERHEAD;
        match self {
            // The kind byte comes out of the same budget.
            SessionLink::QuicV2(c, _) => {
                let path = c.max_datagram_size()?;
                Some(path.min(BUFFER).saturating_sub(1))
            }
            SessionLink::Web(c, ..) => c.max_datagram_size().map(|n| n.saturating_sub(1)),
        }
    }

    /// Free bytes in the outgoing datagram buffer, which evicts its oldest datagram once
    /// full. `None` on the browser plane: media checks `quic_connection().datagram_send_buffer_space()`
    /// directly in [`WebTransportPlane`](crate::webtransport::datagrams::WebTransportPlane), while
    /// PCM-part splitting remains native-only (`pcm_parts`).
    pub(crate) fn datagram_space(&self) -> Option<usize> {
        match self {
            SessionLink::QuicV2(c, _) => Some(c.datagram_send_buffer_space()),
            SessionLink::Web(..) => None,
        }
    }

    pub(crate) fn remote_address(&self) -> SocketAddr {
        self.quic().remote_address()
    }

    /// The address at the client's end of the path. Two sessions with one share a path. For a
    /// browser a page server relays, the visitor the page server names: the connection's own
    /// peer is the page server, one address for every browser behind it.
    pub(crate) fn path_ip(&self) -> IpAddr {
        match self.via().relay {
            crate::native_pairing::Relay::For(visitor) => visitor,
            _ => self.remote_address().ip(),
        }
    }

    /// The page server and page this session came through, which can make its knock strict.
    /// [`Via::DIRECT`](crate::native_pairing::Via::DIRECT) on the native plane, which has neither.
    pub(crate) fn via(&self) -> &crate::native_pairing::Via {
        static DIRECT: crate::native_pairing::Via = crate::native_pairing::Via::DIRECT;
        match self {
            SessionLink::QuicV2(..) => &DIRECT,
            SessionLink::Web(.., via) => via,
        }
    }

    /// Local address the connection arrived on, for binding a data socket on the same NIC.
    pub(crate) fn local_ip(&self) -> Option<IpAddr> {
        self.quic().local_ip()
    }

    /// Path MTU as the stack currently believes it.
    pub(crate) fn current_mtu(&self) -> u16 {
        self.quic().stats().path.current_mtu
    }

    /// `Some` once the connection has ended, without awaiting.
    pub(crate) fn close_reason(&self) -> Option<LinkClosed> {
        self.quic().close_reason().map(LinkClosed::from)
    }

    pub(crate) fn close(&self, code: u32, reason: &[u8]) {
        self.quic().close(code.into(), reason);
    }

    /// Close with a typed code and its reason. A browser is never shown a close reason, so it
    /// gets the same code and text on a stream first.
    pub(crate) async fn refuse(&self, code: u32, reason: &str) {
        self.refuse_said(code, &super::Said::new("", reason)).await;
    }

    /// [`Self::refuse`] with words a client also reads by their message id, from a `Refused`
    /// frame sent before the close. A browser always gets one. A native client gets one when
    /// the words say more than the code ([`super::Said::says_more`]).
    pub(crate) async fn refuse_said(&self, code: u32, said: &super::Said) {
        match self {
            SessionLink::Web(c, ..) => {
                crate::webtransport::refuse(c, said.refused(code)).await;
                self.close(code, said.text.as_bytes());
            }
            SessionLink::QuicV2(c, _) => refuse_native(c, code, said).await,
        }
    }

    /// Resolves when the peer is gone.
    ///
    /// A page's `close({closeCode})` ends the WebTransport session, not the QUIC connection
    /// under it, which the driver then closes with a code of its own. So a browser's close is
    /// read from the session. The page never opens a unidirectional stream, so this accept only
    /// ever returns the session's end.
    pub(crate) async fn closed(&self) -> LinkClosed {
        match self {
            SessionLink::QuicV2(c, _) => LinkClosed::from(c.closed().await),
            SessionLink::Web(c, ..) => loop {
                if let Err(e) = c.accept_uni().await {
                    break LinkClosed::from(e);
                }
            },
        }
    }

    /// The peer's first bidirectional stream — the control stream on both carriers, or on
    /// `punktfunk/2` a management request.
    ///
    /// A clean close before any stream is a reachability probe, and is reported rather than
    /// failed. Anything else that is not a stream is the error it was.
    pub(crate) async fn accept_bi(&self) -> anyhow::Result<Accepted> {
        match self {
            // The client's first stream says what the connection is for.
            SessionLink::QuicV2(c, _) => match c.accept_bi().await {
                Ok((send, mut recv)) => {
                    use punktfunk_core::quic::v2::{io, registry};
                    let ty = io::read_stream_type(&mut recv)
                        .await
                        .map_err(|e| anyhow::anyhow!("read control stream type: {e}"))?;
                    if ty == registry::STREAM_MANAGEMENT {
                        return Ok(Accepted::Management(send, recv));
                    }
                    if ty == registry::STREAM_TRANSFER {
                        return Ok(Accepted::Files(send, recv));
                    }
                    anyhow::ensure!(
                        ty == registry::STREAM_CONTROL,
                        "first stream is type {ty}, not control"
                    );
                    Ok(Accepted::Stream(CtlSend::Quic(send), CtlRecv::Quic(recv)))
                }
                Err(quinn::ConnectionError::ApplicationClosed(ref ac))
                    if ac.error_code == quinn::VarInt::from_u32(0) =>
                {
                    Ok(Accepted::ProbeClose)
                }
                Err(e) => Err(anyhow::Error::new(e).context("accept control stream")),
            },
            // Admission reads a browser's control stream before this link exists.
            SessionLink::Web(..) => anyhow::bail!("a browser's control stream is already open"),
        }
    }

    /// The quinn connection, for QUIC-only features (file transfers, pause). `None` on WebTransport.
    pub(crate) fn as_quic(&self) -> Option<&quinn::Connection> {
        match self {
            SessionLink::QuicV2(c, _) => Some(c),
            SessionLink::Web(..) => None,
        }
    }

    /// The connection carrying clipboard fetch bi-streams on either carrier.
    pub(crate) fn clip_conn(&self) -> pf_clipboard::ClipConn {
        match self {
            SessionLink::QuicV2(c, _) => pf_clipboard::ClipConn::Quic(c.clone()),
            SessionLink::Web(c, ..) => pf_clipboard::ClipConn::Web(c.clone()),
        }
    }

    /// The `punktfunk/2` session state, on either carrier.
    pub(crate) fn v2_session(&self) -> &Arc<V2Session> {
        match self {
            SessionLink::QuicV2(_, v2) => &v2.s,
            SessionLink::Web(_, _, v2, _) => v2,
        }
    }

    /// The native `punktfunk/2` link, with the socket its media leaves from.
    pub(crate) fn v2(&self) -> Option<&Arc<V2Link>> {
        match self {
            SessionLink::QuicV2(_, v2) => Some(v2),
            _ => None,
        }
    }

    /// The device this session is keyed by: on the native plane the paired record's name, which
    /// stays the fingerprint of the certificate it paired with after its pin moved; the admitted
    /// device key's on the browser plane. `None` for an anonymous client.
    pub(crate) fn peer_fingerprint(&self) -> Option<[u8; 32]> {
        match self {
            SessionLink::QuicV2(_, v2) => v2.device,
            SessionLink::Web(_, fp, ..) => *fp,
        }
    }

    /// The client dialed on the ML-DSA-87 certificates. A client presents its ML-DSA-87
    /// identity exactly when it offers the host only ML-DSA-87, so the host showed its own.
    pub(crate) fn on_mldsa87(&self) -> bool {
        let mldsa87 = Some(crate::https::KeyAlgorithm::MlDsa87);
        match self {
            SessionLink::QuicV2(c, _) => super::presented_key(c) == mldsa87,
            SessionLink::Web(..) => false,
        }
    }

    /// The fingerprint of the certificate the client presented on this connection: the record's
    /// name or its pin. Pairing binds to it, and the rollover reads it.
    pub(crate) fn presented_fingerprint(&self) -> Option<[u8; 32]> {
        match self {
            SessionLink::QuicV2(c, _) => punktfunk_core::quic::endpoint::peer_fingerprint(c),
            SessionLink::Web(_, fp, ..) => *fp,
        }
    }

    /// The plane events and session rows name this session by.
    pub(crate) fn plane(&self) -> crate::events::Plane {
        match self {
            SessionLink::QuicV2(..) => crate::events::Plane::Native,
            SessionLink::Web(..) => crate::events::Plane::Web,
        }
    }

    /// Whether a browser is on the other end. For the few decisions that really are about the
    /// carrier: media is not sealed twice, and the capabilities that ride quinn streams are not
    /// on offer.
    pub(crate) fn is_web(&self) -> bool {
        matches!(self, SessionLink::Web(..))
    }

    /// The picture size this client states, in millimetres. A page can't measure one and states
    /// its scale that way ([`size_from_page`](crate::vdisplay::size_from_page)).
    pub(crate) fn picture_mm(&self, stated: Option<(u16, u16)>) -> Option<(u16, u16)> {
        if self.is_web() {
            crate::vdisplay::size_from_page(stated)
        } else {
            stated
        }
    }
}

/// [`SessionLink::refuse_said`] on a native connection.
pub(crate) async fn refuse_native(conn: &quinn::Connection, code: u32, said: &super::Said) {
    if said.says_more(code) {
        say_refusal(conn, &said.refused(code)).await;
    }
    conn.close(code.into(), said.text.as_bytes());
}

/// Sends `refused` on a [`STREAM_REFUSAL`] stream, then waits until the client's transport has
/// acknowledged it, 300 ms at most: the close that follows carries no retransmit. A client
/// that never accepts the stream still acknowledges it.
///
/// [`STREAM_REFUSAL`]: punktfunk_core::quic::v2::registry::STREAM_REFUSAL
async fn say_refusal(conn: &quinn::Connection, refused: &punktfunk_core::quic::Refused) {
    use punktfunk_core::quic::v2::{io, msg::V2Message, registry};
    let said = async {
        let mut uni = conn.open_uni().await?;
        io::write_stream_type(&mut uni, registry::STREAM_REFUSAL).await?;
        tokio::io::AsyncWriteExt::write_all(&mut uni, &refused.encode_v2()).await?;
        uni.finish()?;
        let _ = uni.stopped().await;
        anyhow::Ok(())
    };
    let _ = tokio::time::timeout(std::time::Duration::from_millis(300), said).await;
}

/// What became of one datagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DatagramSend {
    Sent,
    /// Over this path's datagram ceiling. The frame is lost; the plane carries on, and a caller
    /// that sees these should be resizing what it sends rather than retrying.
    TooLarge,
    /// The peer will take no more datagrams for the rest of the connection.
    Unavailable,
}

/// Why a connection ended, in the terms callers actually branch on: our own close codes ride an
/// application close, and a timeout is the one transport failure worth telling apart from the
/// rest. Everything else is noise for a log line.
#[derive(Clone, Debug)]
pub(crate) enum LinkClosed {
    /// The peer closed with an application code — where `QUIT_CODE` and the reject codes live.
    App {
        code: u64,
        reason: String,
    },
    /// The path went quiet. Distinguished because a client that timed out did not choose to leave.
    TimedOut,
    Other(String),
}

impl LinkClosed {
    /// The application close code, if that is how it ended.
    pub(crate) fn app_code(&self) -> Option<u64> {
        match self {
            LinkClosed::App { code, .. } => Some(*code),
            _ => None,
        }
    }

    /// Did the peer close with this application code?
    pub(crate) fn closed_with(&self, code: u32) -> bool {
        self.app_code() == Some(u64::from(code))
    }
}

impl From<quinn::ConnectionError> for LinkClosed {
    fn from(e: quinn::ConnectionError) -> LinkClosed {
        match e {
            quinn::ConnectionError::ApplicationClosed(ref ac) => LinkClosed::App {
                code: ac.error_code.into_inner(),
                reason: String::from_utf8_lossy(&ac.reason).into_owned(),
            },
            quinn::ConnectionError::TimedOut => LinkClosed::TimedOut,
            other => LinkClosed::Other(other.to_string()),
        }
    }
}

impl From<wtransport::error::ConnectionError> for LinkClosed {
    fn from(e: wtransport::error::ConnectionError) -> LinkClosed {
        use wtransport::error::ConnectionError;
        match e {
            ConnectionError::ApplicationClosed(ac) => LinkClosed::App {
                code: ac.code().into_inner(),
                reason: String::from_utf8_lossy(ac.reason()).into_owned(),
            },
            ConnectionError::TimedOut => LinkClosed::TimedOut,
            other => LinkClosed::Other(other.to_string()),
        }
    }
}

impl std::fmt::Display for LinkClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkClosed::App { code, reason } if reason.is_empty() => {
                write!(f, "closed by peer (code {code})")
            }
            LinkClosed::App { code, reason } => write!(f, "closed by peer (code {code}): {reason}"),
            LinkClosed::TimedOut => f.write_str("timed out"),
            LinkClosed::Other(s) => f.write_str(s),
        }
    }
}
