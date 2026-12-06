//! TLS for the HTTPS nvhttp port (47984) and the management API.
//!
//! Moonlight does mutual TLS: it presents a client cert and expects the
//! server to request one. A server-auth-only config makes post-pairing
//! `pairchallenge` fail. This config requests the cert and verifies the
//! client owns its key, then accepts any well-formed cert at the handshake
//! — pairing is the identity proof. Authorization is per-request:
//! [`serve_https`] attaches [`PeerCertFingerprint`]; nvhttp/mgmt handlers
//! reject unpinned callers (Apollo's post-handshake `get_verified_cert`).
//!
//! [`DeviceKey`] and [`sha256`] are the device-key helpers the browser plane and the
//! management API share.

use anyhow::{Context, Result};
use axum::Router;
use rustls::client::danger::HandshakeSignatureValid;
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, ServerConfig, SignatureScheme};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// SHA-256 of the peer client cert (hex). `None` on plain HTTP or a certless
/// browser (bearer token). Handlers authorize against the paired store.
#[derive(Clone)]
pub(crate) struct PeerCertFingerprint(pub Option<String>);

/// TCP source of an HTTPS request. `/launch` records which paired client
/// owns the session so the unauthenticated RTSP/UDP media plane can bind
/// to that IP.
#[derive(Clone, Copy)]
pub(crate) struct PeerAddr(pub SocketAddr);

/// The host address a request arrived on. `/serverinfo` reports that interface's IP and MAC,
/// which Moonlight stores for Wake-on-LAN; the default route may be a VPN or another NIC.
#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub(crate) struct LocalAddr(pub SocketAddr);

/// The plugin whose own pipe, and whose own AppContainer, a request came in through: the
/// connection is the credential. Absent on every socket.
#[derive(Clone, Debug)]
pub(crate) struct PipePlugin(pub String);

/// A listening socket nothing else on the box can bind beside.
///
/// Windows lets a second socket bind a specific address on a port a wildcard socket holds,
/// and the specific one then takes that traffic; the cross-account refusal is the only thing
/// in the way. `SO_EXCLUSIVEADDRUSE` closes it for every account. Unix keeps std's
/// `SO_REUSEADDR` so a restart does not wait out TIME_WAIT.
pub(crate) fn bind_exclusive(addr: SocketAddr) -> std::io::Result<std::net::TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        use windows::Win32::Networking::WinSock::{
            setsockopt, SOCKET, SOL_SOCKET, SO_EXCLUSIVEADDRUSE,
        };
        let on = 1i32.to_ne_bytes();
        // SAFETY: `socket` is a live, unbound socket we own; `on` is a 4-byte int the option
        // expects, borrowed for the call only.
        let rc = unsafe {
            setsockopt(
                SOCKET(socket.as_raw_socket() as usize),
                SOL_SOCKET,
                SO_EXCLUSIVEADDRUSE,
                Some(&on),
            )
        };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.bind(&addr.into())?;
    socket.listen(128)?;
    Ok(socket.into())
}

/// Caps on the HTTP(S) acceptors. Without them a LAN peer holding sockets
/// (incomplete TLS, idle connections) exhausts fds with no authentication.
/// 256 / 32 is generous: a console browser holds a handful, a paired client a few.
const MAX_CONNS: usize = 256;
const MAX_CONNS_PER_IP: usize = 32;
/// Slots a LAN peer never takes: two full per-IP buckets (127.0.0.1, ::1) stay free for the
/// console, `ctl`, the tray and the plugin runner.
const LOOPBACK_RESERVE: usize = 2 * MAX_CONNS_PER_IP;
/// A LAN handshake completes in milliseconds; a peer still negotiating after
/// this is holding a slot, not pairing.
const TLS_HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// Bounds a connection's first request head on any protocol, every later HTTP/1 head
/// (slowloris), each wait for a frame of a request body, a body's head start on
/// [`MIN_BODY_RATE`], and an [`idle`] connection. A streamed answer is in flight.
const HEADER_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// The slowest average a request body may arrive at, or a finished answer may leave at, bytes a
/// second. 1 KiB/s is far under bad Wi-Fi, so honest traffic never meets it; a peer holding a
/// slot with a body or an unread answer pays this rate.
const MIN_BODY_RATE: f64 = 1024.0;
/// A quiet HTTP/2 peer is pinged after this, and dropped when the ack misses the same window.
const H2_PING: std::time::Duration = std::time::Duration::from_secs(30);
/// Requests in flight on one HTTP/2 connection. A client past it queues on that connection
/// rather than opening another, so a library's worth of covers stays one of `MAX_CONNS_PER_IP`.
const MAX_H2_STREAMS: u32 = 32;

/// Decrements the per-IP live count on drop so every exit path (handshake
/// failure, served connection, cancellation) releases the ceiling.
struct IpGuard(
    Arc<std::sync::Mutex<std::collections::HashMap<std::net::IpAddr, usize>>>,
    std::net::IpAddr,
);

impl Drop for IpGuard {
    fn drop(&mut self) {
        let mut m = self.0.lock().unwrap();
        if let Some(n) = m.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.1);
            }
        }
    }
}

/// The first byte of a TLS record: a ClientHello opens with it, and no HTTP method does.
const TLS_HANDSHAKE: u8 = 0x16;

/// HTTPS server that surfaces the verified client cert to handlers.
/// `axum_server` cannot expose the peer cert, so this runs the rustls
/// handshake (tokio-rustls) and attaches [`PeerCertFingerprint`] on every
/// request. The nvhttp HTTPS listener; the management API takes [`serve_https_with_plain`].
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub(crate) async fn serve_https(
    bind: SocketAddr,
    app: Router,
    tls: Arc<ServerConfig>,
) -> Result<()> {
    serve_governed(bind, app, Some(tls), None).await
}

/// [`serve_https`], and a peer that speaks plain HTTP on the same port is answered by `plain`
/// instead: the one route a packaged page reads before it can dial the browser plane
/// (`mgmt::bootstrap_app`). The first byte tells the two apart, and nothing else changes —
/// a TLS peer never sees the sniff, and `None` drops plaintext as [`serve_https`] does.
pub(crate) async fn serve_https_with_plain(
    bind: SocketAddr,
    app: Router,
    tls: Arc<ServerConfig>,
    plain: Option<Router>,
) -> Result<()> {
    serve_governed(bind, app, Some(tls), plain).await
}

/// Same acceptor without TLS — the plain nvhttp listener (47989). Pre-auth
/// by protocol; still needs the connection ceilings.
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub(crate) async fn serve_plain(bind: SocketAddr, app: Router) -> Result<()> {
    serve_governed(bind, app, None, None).await
}

async fn serve_governed(
    bind: SocketAddr,
    app: Router,
    tls: Option<Arc<ServerConfig>>,
    plain: Option<Router>,
) -> Result<()> {
    let listener = bind_exclusive(bind)
        .and_then(|l| {
            l.set_nonblocking(true)?;
            tokio::net::TcpListener::from_std(l)
        })
        .with_context(|| format!("bind HTTP(S) {bind}"))?;
    serve_listener(listener, app, tls, plain).await
}

/// The accept loop on a bound socket. Split from the bind so a test serves a port it chose.
async fn serve_listener(
    listener: tokio::net::TcpListener,
    app: Router,
    tls: Option<Arc<ServerConfig>>,
    plain: Option<Router>,
) -> Result<()> {
    let acceptor = tls.map(tokio_rustls::TlsAcceptor::from);
    let conns = Arc::new(tokio::sync::Semaphore::new(MAX_CONNS));
    let per_ip: Arc<std::sync::Mutex<std::collections::HashMap<std::net::IpAddr, usize>>> =
        Arc::default();
    loop {
        let (tcp, peer) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => {
                // A persistent accept() error (fd exhaustion / EMFILE) would otherwise hot-spin
                // this loop and storm the log; back off so a stuck accept can't burn a core.
                tracing::warn!(error = %e, "HTTP(S) accept failed — backing off 100ms");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            }
        };
        // Drop rather than queue when a ceiling is hit: a well-behaved client retries,
        // and queuing is the unbounded buildup the ceiling exists to prevent.
        // Both guards travel into the task so every exit path releases them.
        let floor = if peer.ip().to_canonical().is_loopback() {
            0
        } else {
            LOOPBACK_RESERVE
        };
        let permit = match conns.clone().try_acquire_owned() {
            Ok(permit) if conns.available_permits() >= floor => permit,
            _ => {
                tracing::warn!(%peer, "HTTP(S) connection ceiling reached — dropping new connection");
                continue;
            }
        };
        let ip_guard = {
            let mut m = per_ip.lock().unwrap();
            let n = m.entry(peer.ip()).or_insert(0);
            if *n >= MAX_CONNS_PER_IP {
                tracing::warn!(%peer, "per-IP connection ceiling reached — dropping new connection");
                continue;
            }
            *n += 1;
            IpGuard(per_ip.clone(), peer.ip())
        };
        let acceptor = acceptor.clone();
        let app = app.clone();
        let plain = plain.clone();
        let local = tcp.local_addr().ok().map(LocalAddr);
        tokio::spawn(async move {
            let _permit = permit;
            let _ip_guard = ip_guard;
            match &acceptor {
                Some(acceptor) => {
                    // One byte peeked and left in the socket, so the handshake that follows
                    // still reads it as its own first byte.
                    if let Some(plain) = plain {
                        let mut first = [0u8; 1];
                        let peeked =
                            tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, tcp.peek(&mut first)).await;
                        match peeked {
                            Ok(Ok(1)) if first[0] != TLS_HANDSHAKE => {
                                serve_conn(
                                    tcp,
                                    plain,
                                    PeerCertFingerprint(None),
                                    PeerAddr(peer),
                                    local,
                                    None,
                                )
                                .await;
                                return;
                            }
                            Ok(Ok(1)) => {}
                            // Closed before a byte, or dawdling: no slot for either.
                            _ => return,
                        }
                    }
                    let tls_stream =
                        match tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(tcp))
                            .await
                        {
                            Ok(Ok(s)) => s,
                            // Failed or dawdling handshake is routine (port scan, browser
                            // bailing on the self-signed cert) — not fatal.
                            _ => return,
                        };
                    // Verifier accepts any well-formed cert; handlers authorize by fingerprint.
                    let fp = tls_stream
                        .get_ref()
                        .1
                        .peer_certificates()
                        .and_then(|c| c.first())
                        .map(|c| {
                            hex::encode(punktfunk_core::quic::endpoint::cert_fingerprint(
                                c.as_ref(),
                            ))
                        });
                    serve_conn(
                        tls_stream,
                        app,
                        PeerCertFingerprint(fp),
                        PeerAddr(peer),
                        local,
                        None,
                    )
                    .await;
                }
                None => {
                    serve_conn(
                        tcp,
                        app,
                        PeerCertFingerprint(None),
                        PeerAddr(peer),
                        local,
                        None,
                    )
                    .await
                }
            }
        });
    }
}

fn connection_builder() -> hyper_util::server::conn::auto::Builder<hyper_util::rt::TokioExecutor> {
    let mut builder =
        hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
    builder
        .http1()
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(HEADER_READ_TIMEOUT);
    builder
        .http2()
        .timer(hyper_util::rt::TokioTimer::new())
        .max_concurrent_streams(MAX_H2_STREAMS)
        .keep_alive_interval(H2_PING)
        .keep_alive_timeout(H2_PING);
    builder
}

/// A request body that fails once its peer has sent nothing for `quiet`, or has fallen behind
/// [`MIN_BODY_RATE`] since the first poll after a `quiet` head start. The handler's read errors,
/// and an HTTP/1 connection closes behind the answer: a stalled or trickled upload holds no slot.
struct QuietBody {
    inner: hyper::body::Incoming,
    quiet: std::time::Duration,
    /// Armed while a read waits on the peer.
    waiting: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
    /// Armed at the first poll; each data frame moves it out by its length at [`MIN_BODY_RATE`].
    due: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}

impl hyper::body::Body for QuietBody {
    type Data = hyper::body::Bytes;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        use std::future::Future;
        use std::task::Poll;
        let this = &mut *self;
        let quiet = this.quiet;
        let due = this
            .due
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(quiet)));
        if let Poll::Ready(frame) = std::pin::Pin::new(&mut this.inner).poll_frame(cx) {
            this.waiting = None;
            let data = frame.as_ref().and_then(|f| f.as_ref().ok()?.data_ref());
            if let Some(data) = data {
                let earned = std::time::Duration::from_secs_f64(data.len() as f64 / MIN_BODY_RATE);
                let at = due.deadline() + earned;
                due.as_mut().reset(at);
            }
            return Poll::Ready(frame.map(|f| f.map_err(Into::into)));
        }
        if due.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Some(Err("request body too slow".into())));
        }
        let waiting = this
            .waiting
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(quiet)));
        match waiting.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Some(Err("request body stalled".into()))),
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.inner.size_hint()
    }
}

/// Drive one accepted stream — a socket, a TLS stream or a pipe — through `app`, with the
/// peer facts the handlers read as request extensions. A peer that has not sent a whole
/// request head within [`HEADER_READ_TIMEOUT`] is dropped; a request body that goes that long
/// without a frame, or falls behind [`MIN_BODY_RATE`], fails; a connection idle that long
/// shuts down.
pub(crate) async fn serve_conn<S>(
    stream: S,
    app: Router,
    fp: PeerCertFingerprint,
    addr: PeerAddr,
    local: Option<LocalAddr>,
    pipe_plugin: Option<PipePlugin>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    serve_conn_within(
        HEADER_READ_TIMEOUT,
        stream,
        app,
        fp,
        addr,
        local,
        pipe_plugin,
    )
    .await
}

/// [`serve_conn`] with its deadline as an argument: `quiet` bounds the first request head, a
/// request body, and an [`idle`] connection, which then shuts down gracefully and is dropped
/// if its drain goes idle too: HTTP/2 has no idle timer of hyper's own. Later HTTP/1 heads and
/// pings are under hyper's timers. An HTTP/1 upgrade takes the socket out of `conn`.
async fn serve_conn_within<S>(
    quiet: std::time::Duration,
    stream: S,
    app: Router,
    fp: PeerCertFingerprint,
    addr: PeerAddr,
    local: Option<LocalAddr>,
    pipe_plugin: Option<PipePlugin>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use tower::ServiceExt;
    // Requests in flight. This end outlives `conn`, so `busy` never reads a closed channel.
    let (open, mut busy) = tokio::sync::watch::channel(0usize);
    let counted = open.clone();
    let svc = hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
        let held = InFlight::new(&counted);
        let app = app.clone();
        let fp = fp.clone();
        let pipe_plugin = pipe_plugin.clone();
        async move {
            let mut req = req.map(|inner| {
                axum::body::Body::new(QuietBody {
                    inner,
                    quiet,
                    waiting: None,
                    due: None,
                })
            });
            req.extensions_mut().insert(fp);
            req.extensions_mut().insert(addr);
            if let Some(local) = local {
                req.extensions_mut().insert(local);
            }
            if let Some(plugin) = pipe_plugin {
                req.extensions_mut().insert(plugin);
            }
            let answer = app.oneshot(req).await;
            answer.map(|res| {
                res.map(|inner| Answer {
                    inner,
                    held: Some(held),
                })
            })
        }
    });
    let sent = Arc::new(AtomicU64::new(0));
    let io = hyper_util::rt::TokioIo::new(Written {
        inner: stream,
        sent: sent.clone(),
    });
    let builder = connection_builder();
    let conn = builder.serve_connection_with_upgrades(io, svc);
    tokio::pin!(conn);
    tokio::select! {
        _ = &mut conn => return,
        _ = busy.changed() => {}
        _ = tokio::time::sleep(quiet) => return,
    }
    tokio::select! {
        _ = &mut conn => return,
        () = idle(&mut busy, &sent, quiet) => {}
    }
    conn.as_mut().graceful_shutdown();
    // A drain that goes idle again is cut: an answer stuck behind a peer that grants no
    // window would otherwise hold the connection.
    tokio::select! {
        _ = &mut conn => {}
        () = idle(&mut busy, &sent, quiet) => {}
    }
}

/// Returns once a connection has had no request in flight, and written under
/// [`MIN_BODY_RATE`], for `quiet`. An answer still leaving at that rate keeps it busy.
async fn idle(
    busy: &mut tokio::sync::watch::Receiver<usize>,
    sent: &AtomicU64,
    quiet: std::time::Duration,
) {
    let floor = (MIN_BODY_RATE * quiet.as_secs_f64()) as u64;
    loop {
        let _ = busy.wait_for(|n| *n == 0).await;
        let mark = sent.load(Ordering::Relaxed);
        if tokio::time::timeout(quiet, busy.changed()).await.is_err()
            && sent.load(Ordering::Relaxed) - mark < floor
        {
            return;
        }
    }
}

/// A connection's stream, counting the bytes written to it.
struct Written<S> {
    inner: S,
    sent: Arc<AtomicU64>,
}

impl<S: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Written<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for Written<S> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let n = std::task::ready!(std::pin::Pin::new(&mut self.inner).poll_write(cx, buf))?;
        self.sent.fetch_add(n as u64, Ordering::Relaxed);
        std::task::Poll::Ready(Ok(n))
    }

    fn poll_write_vectored(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let n =
            std::task::ready!(std::pin::Pin::new(&mut self.inner).poll_write_vectored(cx, bufs))?;
        self.sent.fetch_add(n as u64, Ordering::Relaxed);
        std::task::Poll::Ready(Ok(n))
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// One request on a connection, counted from its head until its answer ends or is dropped.
struct InFlight(tokio::sync::watch::Sender<usize>);

impl InFlight {
    fn new(count: &tokio::sync::watch::Sender<usize>) -> Self {
        count.send_modify(|n| *n += 1);
        InFlight(count.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}

/// An answer's body, holding its request in flight until its last frame is polled or hyper
/// drops it. A streamed answer keeps its connection from the idle shutdown; a finished one
/// does not, even while a peer that grants no window keeps its bytes from leaving.
struct Answer {
    inner: axum::body::Body,
    held: Option<InFlight>,
}

impl hyper::body::Body for Answer {
    type Data = hyper::body::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let this = &mut *self;
        let frame = std::task::ready!(std::pin::Pin::new(&mut this.inner).poll_frame(cx));
        if frame.is_none() || this.inner.is_end_stream() {
            this.held = None;
        }
        std::task::Poll::Ready(frame)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.inner.size_hint()
    }
}

#[cfg(test)]
mod governed_tests {
    use super::*;
    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A client that offers `h2` gets it, and more requests than the per-IP connection ceiling
    /// all ride its one connection, `MAX_H2_STREAMS` at a time.
    #[tokio::test]
    async fn the_management_api_multiplexes_a_burst_over_http2() {
        punktfunk_core::tls::install_default_provider();
        let id = crate::identity::ephemeral().unwrap();
        let server_tls = server_config_optional_client(id.certs().unwrap()).unwrap();
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        let app = Router::new().route("/", get(|| async { "ok" }));
        tokio::spawn(async move {
            let tls = tokio_rustls::TlsAcceptor::from(server_tls)
                .accept(server_io)
                .await
                .unwrap();
            let peer = PeerAddr("127.0.0.1:1".parse().unwrap());
            serve_conn(tls, app, PeerCertFingerprint(None), peer, None, None).await;
        });

        let mut client = rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(punktfunk_core::tls::PinVerify::new(None)))
            .with_no_client_auth();
        client.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let tls = tokio_rustls::TlsConnector::from(Arc::new(client))
            .connect("localhost".try_into().unwrap(), client_io)
            .await
            .unwrap();
        assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));

        let (h2, connection) = h2::client::handshake(tls).await.unwrap();
        tokio::spawn(connection);
        let mut replies = tokio::task::JoinSet::new();
        for _ in 0..MAX_CONNS_PER_IP * 3 {
            let mut ready = h2.clone().ready().await.unwrap();
            let request = axum::http::Request::get("https://localhost/")
                .body(())
                .unwrap();
            let (response, _) = ready.send_request(request, true).unwrap();
            replies.spawn(async move { response.await.unwrap().status() });
        }
        let mut ok = 0;
        while let Some(status) = replies.join_next().await {
            assert_eq!(status.unwrap(), axum::http::StatusCode::OK);
            ok += 1;
        }
        assert_eq!(ok, MAX_CONNS_PER_IP * 3);
        assert_eq!(h2.current_max_send_streams(), MAX_H2_STREAMS as usize);
    }

    /// A GET on the TLS port in plain text reaches the plain router, and only where one is
    /// offered; a TLS peer on the same socket is served as before. The nvhttp listener offers
    /// none, so the sniff is the management port's alone.
    #[tokio::test]
    async fn plain_http_on_the_tls_port_reaches_the_plain_router_only_where_offered() {
        punktfunk_core::tls::install_default_provider();
        let id = crate::identity::ephemeral().unwrap();
        let server_tls = server_config_optional_client(id.certs().unwrap()).unwrap();
        let secure = Router::new().route("/", get(|| async { "over tls" }));
        let plain = Router::new()
            .route("/api/v1/webtransport", get(|| async { "the plane" }))
            .fallback(|| async { (axum::http::StatusCode::NOT_FOUND, "no") });
        let bind = |plain: Option<Router>, tls: Arc<ServerConfig>| {
            let secure = secure.clone();
            async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                tokio::spawn(serve_listener(listener, secure, Some(tls), plain));
                addr
            }
        };
        let http = |addr: SocketAddr, path: &'static str| async move {
            let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
            tcp.write_all(
                format!("GET {path} HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n").as_bytes(),
            )
            .await
            .unwrap();
            let mut out = Vec::new();
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(5), tcp.read_to_end(&mut out))
                    .await;
            String::from_utf8_lossy(&out).into_owned()
        };

        let offered = bind(Some(plain), server_tls.clone()).await;
        let answer = http(offered, "/api/v1/webtransport").await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.ends_with("the plane"), "{answer}");
        let other = http(offered, "/").await;
        assert!(other.starts_with("HTTP/1.1 404"), "{other}");

        let mut client = rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(punktfunk_core::tls::PinVerify::new(None)))
            .with_no_client_auth();
        client.alpn_protocols = vec![b"http/1.1".to_vec()];
        let tcp = tokio::net::TcpStream::connect(offered).await.unwrap();
        let mut tls = tokio_rustls::TlsConnector::from(Arc::new(client))
            .connect("localhost".try_into().unwrap(), tcp)
            .await
            .unwrap();
        tls.write_all(b"GET / HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut out = Vec::new();
        let _ = tls.read_to_end(&mut out).await;
        let over_tls = String::from_utf8_lossy(&out);
        assert!(over_tls.starts_with("HTTP/1.1 200"), "{over_tls}");
        assert!(over_tls.ends_with("over tls"), "{over_tls}");

        // No plain router: the TLS acceptor meets the GET and answers with its alert, as it
        // always has. Nothing HTTP comes back.
        let unoffered = bind(None, server_tls).await;
        let refused = http(unoffered, "/api/v1/webtransport").await;
        assert!(!refused.starts_with("HTTP/"), "{refused:?}");
    }

    #[tokio::test]
    async fn configured_header_timeout_has_a_timer() {
        let (mut client, server) = tokio::io::duplex(4096);
        let app = Router::new().route("/", get(|| async { "ok" }));
        let served = tokio::spawn(serve_conn(
            server,
            app,
            PeerCertFingerprint(None),
            PeerAddr("127.0.0.1:1234".parse().unwrap()),
            None,
            None,
        ));
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            client.read_to_end(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        served.await.unwrap();
        assert!(String::from_utf8_lossy(&response).contains("200 OK"));
    }

    /// A peer that never sends a request is dropped at the deadline; an answer that takes
    /// longer than the deadline still arrives.
    #[tokio::test]
    async fn a_silent_connection_is_dropped_but_a_slow_answer_is_not() {
        let limit = std::time::Duration::from_millis(200);
        let app = Router::new().route(
            "/",
            get(move || async move {
                tokio::time::sleep(limit * 3).await;
                "late"
            }),
        );
        let serve = |io| {
            let peer = PeerAddr("127.0.0.1:1".parse().unwrap());
            tokio::spawn(serve_conn_within(
                limit,
                io,
                app.clone(),
                PeerCertFingerprint(None),
                peer,
                None,
                None,
            ))
        };

        let (mut silent, server) = tokio::io::duplex(4096);
        let served = serve(server);
        let mut out = Vec::new();
        tokio::time::timeout(limit * 5, silent.read_to_end(&mut out))
            .await
            .expect("a silent peer is dropped")
            .unwrap();
        assert!(out.is_empty());
        served.await.unwrap();

        let (mut client, server) = tokio::io::duplex(4096);
        let _served = serve(server);
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        assert!(String::from_utf8_lossy(&response).ends_with("late"));
    }

    /// A request body that stops arriving, or trickles in under [`MIN_BODY_RATE`] with each
    /// byte inside the deadline, is refused and its connection closed. One that keeps up the
    /// rate is read whole, however long past the deadline it takes.
    #[tokio::test]
    async fn a_stalled_or_trickled_request_body_frees_its_connection() {
        let limit = std::time::Duration::from_millis(200);
        let app = Router::new().route(
            "/",
            axum::routing::post(|body: axum::body::Bytes| async move { body.len().to_string() }),
        );
        let serve = |io| {
            let peer = PeerAddr("127.0.0.1:1".parse().unwrap());
            tokio::spawn(serve_conn_within(
                limit,
                io,
                app.clone(),
                PeerCertFingerprint(None),
                peer,
                None,
                None,
            ))
        };
        let head = b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\n\r\n";

        let (mut stalled, server) = tokio::io::duplex(4096);
        let served = serve(server);
        stalled.write_all(head).await.unwrap();
        stalled.write_all(b"a").await.unwrap();
        let mut out = Vec::new();
        tokio::time::timeout(limit * 5, stalled.read_to_end(&mut out))
            .await
            .expect("a stalled body ends the connection")
            .unwrap();
        let answer = String::from_utf8_lossy(&out);
        assert!(answer.starts_with("HTTP/1.1 4"), "{answer}");
        served.await.unwrap();

        let (trickle, server) = tokio::io::duplex(4096);
        let served = serve(server);
        let (mut rx, mut tx) = tokio::io::split(trickle);
        tx.write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 64\r\n\r\n")
            .await
            .unwrap();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(limit / 2).await;
                if tx.write_all(b"a").await.is_err() {
                    break;
                }
            }
        });
        let mut out = Vec::new();
        tokio::time::timeout(limit * 5, rx.read_to_end(&mut out))
            .await
            .expect("a trickled body ends the connection")
            .unwrap();
        let answer = String::from_utf8_lossy(&out);
        assert!(answer.starts_with("HTTP/1.1 4"), "{answer}");
        served.await.unwrap();

        let (mut slow, server) = tokio::io::duplex(4096);
        let _served = serve(server);
        slow.write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2048\r\n\r\n")
            .await
            .unwrap();
        for _ in 0..4 {
            tokio::time::sleep(limit / 2).await;
            slow.write_all(&[b'a'; 512]).await.unwrap();
        }
        let mut out = vec![0u8; 4096];
        let n = slow.read(&mut out).await.unwrap();
        let answer = String::from_utf8_lossy(&out[..n]);
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.ends_with("2048"), "{answer}");
    }

    /// An HTTP/2 connection with nothing in flight shuts down after the deadline. An answer
    /// streamed for longer is in flight: the connection takes the next request after it.
    #[tokio::test]
    async fn an_idle_http2_connection_shuts_down_but_a_streamed_answer_holds_it() {
        let limit = std::time::Duration::from_millis(200);
        let app = Router::new().route("/", get(|| async { "ok" })).route(
            "/stream",
            get(move || async move {
                let ticks = futures_util::stream::unfold(0u8, move |n| async move {
                    if n == 6 {
                        return None;
                    }
                    tokio::time::sleep(limit / 2).await;
                    Some((Ok::<_, std::convert::Infallible>(vec![b'0' + n]), n + 1))
                });
                axum::body::Body::from_stream(ticks)
            }),
        );
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        let peer = PeerAddr("127.0.0.1:1".parse().unwrap());
        let served = tokio::spawn(serve_conn_within(
            limit,
            server_io,
            app,
            PeerCertFingerprint(None),
            peer,
            None,
            None,
        ));
        let (h2, connection) = h2::client::handshake(client_io).await.unwrap();
        tokio::spawn(connection);
        let get = |path: &str| {
            axum::http::Request::get(format!("http://localhost{path}"))
                .body(())
                .unwrap()
        };

        let mut ready = h2.clone().ready().await.unwrap();
        let (response, _) = ready.send_request(get("/stream"), true).unwrap();
        let mut body = response.await.unwrap().into_body();
        let mut got = Vec::new();
        while let Some(chunk) = body.data().await {
            let chunk = chunk.unwrap();
            body.flow_control().release_capacity(chunk.len()).unwrap();
            got.extend_from_slice(&chunk);
        }
        assert_eq!(got, b"012345");

        let mut ready = h2.clone().ready().await.unwrap();
        let (response, _) = ready.send_request(get("/"), true).unwrap();
        let status = response.await.expect("no shutdown while an answer streams");
        assert_eq!(status.status(), axum::http::StatusCode::OK);

        tokio::time::timeout(limit * 5, served)
            .await
            .expect("an idle connection shuts down")
            .unwrap();
        drop(h2);
    }

    /// A finished answer the peer takes slowly, above [`MIN_BODY_RATE`], arrives whole however
    /// long it takes. One the peer grants no window never leaves: its connection shuts down and
    /// is dropped when the drain goes idle too.
    #[tokio::test]
    async fn a_finished_answer_holds_its_http2_connection_only_while_it_leaves() {
        let limit = std::time::Duration::from_millis(200);
        let app = Router::new().route("/", get(|| async { vec![b'x'; 16 * 1024] }));
        let open = |window: u32| {
            let app = app.clone();
            async move {
                let (client_io, server_io) = tokio::io::duplex(1 << 16);
                let peer = PeerAddr("127.0.0.1:1".parse().unwrap());
                let served = tokio::spawn(serve_conn_within(
                    limit,
                    server_io,
                    app,
                    PeerCertFingerprint(None),
                    peer,
                    None,
                    None,
                ));
                let (h2, connection) = h2::client::Builder::new()
                    .initial_window_size(window)
                    .handshake::<_, hyper::body::Bytes>(client_io)
                    .await
                    .unwrap();
                tokio::spawn(connection);
                let request = axum::http::Request::get("http://localhost/")
                    .body(())
                    .unwrap();
                let mut ready = h2.clone().ready().await.unwrap();
                let (response, _) = ready.send_request(request, true).unwrap();
                let response = response.await.unwrap();
                assert_eq!(response.status(), axum::http::StatusCode::OK);
                (served, h2, response.into_body())
            }
        };

        // 1 KiB each limit / 4: four times the deadline, and twenty times the rate.
        let (_served, _h2, mut body) = open(1024).await;
        let mut got = 0;
        while let Some(chunk) = body.data().await {
            let chunk = chunk.expect("a slow reader is not cut");
            tokio::time::sleep(limit / 4).await;
            body.flow_control().release_capacity(chunk.len()).unwrap();
            got += chunk.len();
        }
        assert_eq!(got, 16 * 1024);

        let (served, h2, body) = open(0).await;
        tokio::time::timeout(limit * 5, served)
            .await
            .expect("an answer the peer never takes frees its connection")
            .unwrap();
        drop((body, h2));
    }
}

/// Requests the client cert and verifies its `CertificateVerify` signature,
/// but does not judge the certificate. Authorization is after the handshake
/// against the pinned allow-list (`nvhttp::peer_is_paired`).
///
/// Pinning here is not expressible: the handshake finishes before the
/// request line, and the protocol fixes the ports, so post-pair routes
/// cannot use a different listener. `/serverinfo` on 47984 must answer
/// unpaired peers (`PairStatus=0`) or pairing has no entry point. The
/// management API shares this verifier and admits certless browsers
/// (`mandatory: false`) that authenticate by bearer token.
///
/// A peer that reaches a handler has proved possession of the presented
/// key (webpki, or [`accept_legacy_moonlight_cert`] for pre-v3 RSA).
/// `peer_is_paired` then pins that cert's SHA-256. Skipping the signature
/// check would let anyone replay a paired client's public certificate.
#[derive(Debug)]
struct AcceptAnyClientCert {
    provider: Arc<CryptoProvider>,
    /// nvhttp/pairing requires the client cert; the mgmt API requests it but
    /// lets a certless peer (browser + bearer token) through.
    mandatory: bool,
}

impl ClientCertVerifier for AcceptAnyClientCert {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        self.mandatory
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer,
        _intermediates: &[CertificateDer],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let verdict = verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        );
        // Moonlight-client-cert leniency only when the compat planes are on;
        // native clients present webpki-clean certs and never need it.
        #[cfg(feature = "gamestream")]
        let verdict = verdict.or_else(|e| accept_legacy_moonlight_cert(message, cert, dss, e));
        verdict
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let verdict = verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        );
        // Moonlight-client-cert leniency only when the compat planes are on;
        // native clients present webpki-clean certs and never need it.
        #[cfg(feature = "gamestream")]
        let verdict = verdict.or_else(|e| accept_legacy_moonlight_cert(message, cert, dss, e));
        verdict
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Fallback `CertificateVerify` for pre-v3 (X.509 v2) certificates, used
/// only after rustls-webpki has already rejected the cert.
///
/// rustls-webpki 0.103 accepts only X.509 v3 and returns
/// `UnsupportedCertVersion` before looking at the signature.
/// moonlight-embedded still mints self-signed v2 certs with no `keyUsage`,
/// so pairing fails here while Sunshine's OpenSSL callback never inspects
/// version. The version is the gap; a v3 cert with no extensions passes.
///
/// X.509 version and extensions carry no GameStream security weight: the
/// cert is self-signed and later pinned by SHA-256 (`nvhttp::peer_is_paired`).
/// The property that matters is possession of the private key. We re-run
/// that check with a version-agnostic parser (x509-parser + RSA), the same
/// primitive `pairing::verify256` uses. A bad signature still fails; any
/// non-RSA scheme returns `webpki_err`. Not a bypass.
#[cfg(feature = "gamestream")]
fn accept_legacy_moonlight_cert(
    message: &[u8],
    cert: &CertificateDer,
    dss: &DigitallySignedStruct,
    webpki_err: rustls::Error,
) -> Result<HandshakeSignatureValid, rustls::Error> {
    use rsa::pkcs8::DecodePublicKey;
    use rsa::signature::Verifier;
    use rsa::{pkcs1v15, pss, PublicKey as RsaPublicKey};
    use sha2::{Sha256, Sha384, Sha512};

    let Ok((_, x509)) = x509_parser::parse_x509_certificate(cert.as_ref()) else {
        return Err(webpki_err);
    };
    let Ok(key) = RsaPublicKey::from_public_key_der(x509.public_key().raw) else {
        return Err(webpki_err); // not RSA — keep webpki's error
    };
    let sig = dss.signature();

    // `VerifyingKey`/`Signature` hash `message` internally; each arm moves
    // `key`, but exactly one arm runs.
    let ok = match dss.scheme {
        SignatureScheme::RSA_PKCS1_SHA256 => pkcs1v15::Signature::try_from(sig)
            .map(|s| {
                pkcs1v15::VerifyingKey::<Sha256>::new(key)
                    .verify(message, &s)
                    .is_ok()
            })
            .unwrap_or(false),
        SignatureScheme::RSA_PKCS1_SHA384 => pkcs1v15::Signature::try_from(sig)
            .map(|s| {
                pkcs1v15::VerifyingKey::<Sha384>::new(key)
                    .verify(message, &s)
                    .is_ok()
            })
            .unwrap_or(false),
        SignatureScheme::RSA_PKCS1_SHA512 => pkcs1v15::Signature::try_from(sig)
            .map(|s| {
                pkcs1v15::VerifyingKey::<Sha512>::new(key)
                    .verify(message, &s)
                    .is_ok()
            })
            .unwrap_or(false),
        SignatureScheme::RSA_PSS_SHA256 => pss::Signature::try_from(sig)
            .map(|s| {
                pss::VerifyingKey::<Sha256>::new(key)
                    .verify(message, &s)
                    .is_ok()
            })
            .unwrap_or(false),
        SignatureScheme::RSA_PSS_SHA384 => pss::Signature::try_from(sig)
            .map(|s| {
                pss::VerifyingKey::<Sha384>::new(key)
                    .verify(message, &s)
                    .is_ok()
            })
            .unwrap_or(false),
        SignatureScheme::RSA_PSS_SHA512 => pss::Signature::try_from(sig)
            .map(|s| {
                pss::VerifyingKey::<Sha512>::new(key)
                    .verify(message, &s)
                    .is_ok()
            })
            .unwrap_or(false),
        _ => return Err(webpki_err),
    };

    if ok {
        tracing::debug!(
            "accepted a legacy (pre-v3) Moonlight client cert via version-agnostic RSA verify"
        );
        Ok(HandshakeSignatureValid::assertion())
    } else {
        Err(webpki_err)
    }
}

/// Mutual-TLS `ServerConfig` with the host cert/key. nvhttp/pairing:
/// client cert is mandatory.
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub fn server_config(cert_pem: &str, key_pem: &str) -> Result<Arc<ServerConfig>> {
    let provider = punktfunk_core::tls::peer_provider();
    // rustls-pki-types `PemObject` (same path as punktfunk-core/src/quic/endpoint.rs) so
    // we don't pull the unmaintained `rustls-pemfile`.
    let certs = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("parse host cert PEM")?;
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).context("parse host key PEM")?;
    let certified = rustls::sign::CertifiedKey::from_der(certs, key, &provider)
        .context("rustls server cert")?;
    build_server_config(
        Arc::new(rustls::sign::SingleCertAndKey::from(certified)),
        true,
    )
}

/// Like [`server_config`] but the client cert is optional — a certless
/// peer (browser + bearer token) still completes the handshake. Mgmt
/// API: paired clients present a cert; everyone else falls back to the token.
/// Serves the host's two certificates as the QUIC plane does.
///
/// Offers HTTP/2. Over HTTP/1.1 a library screen spends one connection per cover, and past
/// `MAX_CONNS_PER_IP` the acceptor drops the rest — the covers that never load.
pub fn server_config_optional_client(
    certs: Arc<punktfunk_core::tls::HostCerts>,
) -> Result<Arc<ServerConfig>> {
    let mut config = Arc::unwrap_or_clone(build_server_config(certs, false)?);
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

fn build_server_config(
    certs: Arc<dyn rustls::server::ResolvesServerCert>,
    mandatory: bool,
) -> Result<Arc<ServerConfig>> {
    let provider = Arc::new(punktfunk_core::tls::peer_provider());
    let verifier = Arc::new(AcceptAnyClientCert {
        provider: provider.clone(),
        mandatory,
    });
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("rustls protocol versions")?
        .with_client_cert_verifier(verifier)
        .with_cert_resolver(certs);
    Ok(Arc::new(config))
}

/// The algorithm of a browser's device key. Its id in the store and the API is the lowercase
/// variant name: `p256`, `p384`, `mldsa87`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum KeyAlgorithm {
    P256,
    P384,
    MlDsa87,
}

impl KeyAlgorithm {
    const ALL: [KeyAlgorithm; 3] = [Self::P256, Self::P384, Self::MlDsa87];

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::P256 => "p256",
            Self::P384 => "p384",
            Self::MlDsa87 => "mldsa87",
        }
    }

    /// The algorithm a stored id names. `None` for an id this host does not know.
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.id() == id)
    }

    /// Every SPKI of this algorithm starts with these bytes. The SEQUENCE, the OIDs and the BIT
    /// STRING tag are fixed by the key type, and so is the length of the key after them.
    fn spki_header(self) -> (&'static [u8], usize) {
        const P256: [u8; 26] = [
            0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06,
            0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
        ];
        const P384: [u8; 23] = [
            0x30, 0x76, 0x30, 0x10, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06,
            0x05, 0x2b, 0x81, 0x04, 0x00, 0x22, 0x03, 0x62, 0x00,
        ];
        const MLDSA87: [u8; 22] = [
            0x30, 0x82, 0x0a, 0x32, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03,
            0x04, 0x03, 0x13, 0x03, 0x82, 0x0a, 0x21, 0x00,
        ];
        match self {
            Self::P256 => (&P256, 65),
            Self::P384 => (&P384, 97),
            Self::MlDsa87 => (&MLDSA87, 2592),
        }
    }
}

/// A browser's device key: its algorithm, and the public key inside its SPKI.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DeviceKey<'a> {
    pub(crate) alg: KeyAlgorithm,
    key: &'a [u8],
}

impl<'a> DeviceKey<'a> {
    /// The key in a P-256, P-384 or ML-DSA-87 SPKI, or `None` for anything else.
    ///
    /// Each algorithm's SPKI is one fixed shape, so matching its header whole and the length
    /// after it locates the key exactly and refuses every other key type, a truncated SPKI and
    /// a trailing byte. An ECDSA point must be uncompressed.
    pub(crate) fn parse(spki: &'a [u8]) -> Option<Self> {
        KeyAlgorithm::ALL.into_iter().find_map(|alg| {
            let (header, len) = alg.spki_header();
            let key = spki.strip_prefix(header)?;
            let point = alg != KeyAlgorithm::MlDsa87;
            (key.len() == len && (!point || key[0] == 0x04)).then_some(DeviceKey { alg, key })
        })
    }

    /// Whether `sig` is this key's signature over `msg`: ECDSA in ASN.1 DER, P-256 with SHA-256
    /// and P-384 with SHA-384, or ML-DSA-87 with an empty context.
    pub(crate) fn verifies(&self, msg: &[u8], sig: &[u8]) -> bool {
        use aws_lc_rs::signature::{self, UnparsedPublicKey, VerificationAlgorithm};
        let alg: &dyn VerificationAlgorithm = match self.alg {
            KeyAlgorithm::P256 => &signature::ECDSA_P256_SHA256_ASN1,
            KeyAlgorithm::P384 => &signature::ECDSA_P384_SHA384_ASN1,
            KeyAlgorithm::MlDsa87 => &signature::ML_DSA_87,
        };
        UnparsedPublicKey::new(alg, self.key)
            .verify(msg, sig)
            .is_ok()
    }
}

/// SHA-256 of `bytes`: a certificate DER, a device-key SPKI or a PEM body. The browser plane and
/// the management API's device lane key a device by this one digest.
pub(crate) fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{KeyPair, PublicKeyData as _, SigningKey as _};

    /// Each device key type is one fixed SPKI shape, so locating the key is exact rather than a
    /// guess — and anything that is not one of them has to be refused, not misread.
    #[test]
    fn only_a_p256_p384_or_mldsa87_spki_yields_a_key() {
        for (alg, want, len) in [
            (&rcgen::PKCS_ECDSA_P256_SHA256, KeyAlgorithm::P256, 65),
            (&rcgen::PKCS_ECDSA_P384_SHA384, KeyAlgorithm::P384, 97),
            (&rcgen::PKCS_ML_DSA_87, KeyAlgorithm::MlDsa87, 2592),
        ] {
            let pair = KeyPair::generate_for(alg).unwrap();
            let spki = pair.subject_public_key_info();
            let key = DeviceKey::parse(&spki).expect("a device key SPKI");
            assert_eq!((key.alg, key.key.len()), (want, len));
            assert_eq!(KeyAlgorithm::from_id(want.id()), Some(want));
            assert!(
                DeviceKey::parse(&spki[..spki.len() - 1]).is_none(),
                "truncated"
            );
            let mut trailing = spki.clone();
            trailing.push(0);
            assert!(DeviceKey::parse(&trailing).is_none(), "over-long");

            let sig = pair.sign(b"message").unwrap();
            assert!(key.verifies(b"message", &sig));
            assert!(!key.verifies(b"other", &sig));
        }
        let p521 = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P521_SHA512).unwrap();
        assert!(DeviceKey::parse(&p521.subject_public_key_info()).is_none());
        let ed = KeyPair::generate_for(&rcgen::PKCS_ED25519).unwrap();
        assert!(DeviceKey::parse(&ed.subject_public_key_info()).is_none());
        assert!(DeviceKey::parse(&[]).is_none());
        assert_eq!(KeyAlgorithm::from_id("p521"), None);
    }

    /// Keys and signatures as a browser's WebCrypto makes them (Node 26 `crypto.subtle`), with
    /// the SDK's `wireSignature` turning ECDSA's raw `r || s` into DER, over the message a device
    /// signs: the context, a 32-byte binding of `0x11` and a nonce of `0x22`.
    #[test]
    fn a_webcrypto_device_signature_verifies() {
        use base64::Engine as _;
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../testdata/device-key-interop.json")).unwrap();
        let msg = punktfunk_core::quic::auth_signed_message(&[0x11; 32], &[0x22; 32]);
        let b64 = |v: &serde_json::Value| {
            base64::engine::general_purpose::STANDARD
                .decode(v.as_str().unwrap())
                .unwrap()
        };
        for (name, alg) in [
            ("p384", KeyAlgorithm::P384),
            ("mldsa87", KeyAlgorithm::MlDsa87),
        ] {
            let (spki, sig) = (
                b64(&vectors[name]["spki"]),
                b64(&vectors[name]["signature"]),
            );
            let key = DeviceKey::parse(&spki).unwrap();
            assert_eq!(key.alg, alg);
            assert!(key.verifies(&msg, &sig), "{name}");
            assert!(!key.verifies(b"other bytes", &sig), "{name}");
        }
    }
}
