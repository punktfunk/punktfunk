//! The management API for a page that cannot `fetch` the host: `/mgmt` on the browser plane.
//!
//! A packaged TV app runs from `file://`, and nothing there completes a TLS connection to a
//! self-signed certificate — not `fetch`, not an `<img>`, and nobody clicks through a warning on
//! a TV. The plane it CAN reach, pinned by hash, so the API rides the plane: one HTTP request
//! per bidirectional stream, dispatched into the router the HTTPS listener serves.
//!
//! The same router *instance*, not a second `app()`: each one mints its own `DeviceAuth`, and a
//! token earned over HTTPS would be refused here. Every request carries the QUIC peer as
//! [`PeerAddr`], because the auth gate refuses a request with none and reads loopback as
//! admin; and a [`PeerCertFingerprint`] of `None`, never one a peer could name. A tunnelled
//! request has exactly the authority a browser's `fetch` has: the public routes, the device
//! exchange, and the paired-device lane behind a token it earned.
//!
//! Framing is four bytes of big-endian length, a JSON head, then the body until FIN, both ways
//! ([`Head`], [`Reply`]). Nothing here parses HTTP, so there is no parser to smuggle past.
//!
//! A native `punktfunk/2` connection whose streams are typed management ([`serve_quic`]) gets the
//! same router, each request after its stream type. Its requests carry the client certificate its
//! handshake proved, so a paired device has the authority it has over HTTPS with that certificate.

use super::Serving;
use crate::https::{LocalAddr, PeerAddr, PeerCertFingerprint};
use crate::mgmt::shared::api_error;
use crate::native_pairing::Relay;
use anyhow::{Context, Result};
use axum::body::{Body, HttpBody as _};
use axum::http::{header, HeaderName, HeaderValue, Method, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use punktfunk_core::provenance::{CLIENT_ADDR_HEADER, CLIENT_ADDR_UNKNOWN};
use punktfunk_core::quic::v2::registry::MANAGEMENT_REFUSED_CLOSE_CODE;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tower::ServiceExt as _;
use wtransport::{Connection, VarInt};

/// A request head: the JSON a page writes after the length prefix.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct Head {
    /// Method; [`dispatch`] names the ones the tunnel carries.
    pub(crate) m: String,
    /// Path and query as `fetch` would send them: `/api/v1/library/page?limit=50`.
    pub(crate) p: String,
    /// Headers as pairs. Only [`PASSED`] reach the router.
    #[serde(default)]
    pub(crate) h: Vec<(String, String)>,
}

/// A response head: status and headers. The body follows until FIN.
#[derive(serde::Serialize)]
struct Reply {
    s: u16,
    h: Vec<(String, String)>,
}

/// A head is a bearer and a path; 16 KiB is a hundred of them.
const MAX_HEAD: usize = 16 * 1024;
/// A log upload is the largest body the paired lane takes; its endpoint caps it at this same
/// size (`client_logs::MAX_BUNDLE_BYTES`).
const MAX_BODY: usize = 1024 * 1024;
/// Requests in flight on one tunnel. The HTTPS lane gives a page 32 (`https::MAX_H2_STREAMS`);
/// a library's covers queue behind it.
const MAX_STREAMS: usize = 16;
/// Tunnels one address, or one paired device, may hold open. A page needs one.
const MAX_TUNNELS: usize = 4;
/// A tunnel with nothing in flight for this long is closed; the page reopens on its next call.
const IDLE: Duration = Duration::from_secs(60);
/// A request must arrive whole within this, or its stream is answered 408 and released. Without
/// it a stream opened and left silent would hold a slot, and the idle close would never come.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The request headers that reach the router. `host` and `forwarded` never do: the router sees
/// this request as what it is, a LAN peer on the plane.
const PASSED: [HeaderName; 4] = [
    header::AUTHORIZATION,
    header::CONTENT_TYPE,
    header::ACCEPT,
    header::IF_NONE_MATCH,
];
/// The slowest an answer may leave at, bytes a second over each [`REQUEST_TIMEOUT`]: the floor
/// HTTPS holds its answers to. An answer the peer takes slower is cut, and its slot returns.
const MIN_ANSWER_RATE: f64 = 1024.0;

/// The router `mgmt::run` built, handed over before it serves. Unset, a tunnel is refused.
static ROUTER: OnceLock<Router> = OnceLock::new();

/// Hand the live management router to the plane. Once per process; a second call is ignored.
pub(crate) fn publish_router(app: Router) {
    let _ = ROUTER.set(app);
}

static SESSIONS: LazyLock<Mutex<HashMap<Holder, usize>>> = LazyLock::new(Default::default);

/// Whose share of [`MAX_TUNNELS`] a tunnel takes. A public IPv6 address counts as its /64, so a
/// home LAN on IPv6 would share four tunnels: a paired device counts as itself instead.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Holder {
    Address(IpAddr),
    /// The fingerprint a connection proved, once the caller found it paired.
    Device(String),
}

/// One holder's share of [`MAX_TUNNELS`], released on drop.
struct TunnelSlot(Holder);

impl TunnelSlot {
    fn take(holder: Holder) -> Option<TunnelSlot> {
        let holder = match holder {
            Holder::Address(ip) => Holder::Address(punktfunk_core::provenance::limit_key(ip)),
            device => device,
        };
        let mut m = SESSIONS.lock().expect("tunnel slots");
        let n = m.entry(holder.clone()).or_insert(0);
        if *n >= MAX_TUNNELS {
            return None;
        }
        *n += 1;
        Some(TunnelSlot(holder))
    }
}

impl Drop for TunnelSlot {
    fn drop(&mut self) {
        let mut m = SESSIONS.lock().expect("tunnel slots");
        if let Some(n) = m.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.0);
            }
        }
    }
}

/// A `/mgmt` session on the plane: dispatch into the published router until the page goes.
/// `relay` is what a page server said about the browser behind the session.
pub(super) async fn serve(connection: Connection, serving: &Serving, relay: Relay) -> Result<()> {
    let peer = connection.remote_address();
    let Some(router) = ROUTER.get() else {
        connection.close(
            VarInt::from_u32(MANAGEMENT_REFUSED_CLOSE_CODE),
            b"the management API is not up yet",
        );
        return Ok(());
    };
    let Some(_slot) = TunnelSlot::take(Holder::Address(peer.ip())) else {
        tracing::warn!(%peer, "management tunnel refused: too many from this address");
        connection.close(
            VarInt::from_u32(MANAGEMENT_REFUSED_CLOSE_CODE),
            b"too many management tunnels from this address",
        );
        return Ok(());
    };
    tunnel(connection, router.clone(), peer, serving.plane.bind, relay).await
}

/// Serve every stream the page opens, [`MAX_STREAMS`] at a time, until the page closes the
/// session or leaves it idle. Every request carries the session's `relay`. The router is a
/// parameter so a test hands in its own.
pub(crate) async fn tunnel(
    connection: Connection,
    router: Router,
    peer: SocketAddr,
    local: SocketAddr,
    relay: Relay,
) -> Result<()> {
    let streams = Arc::new(tokio::sync::Semaphore::new(MAX_STREAMS));
    tracing::info!(%peer, "management tunnel open");
    loop {
        let (tx, rx) = match tokio::time::timeout(IDLE, connection.accept_bi()).await {
            Ok(stream) => stream.context("accept a tunnel stream")?,
            Err(_) if streams.available_permits() == MAX_STREAMS => {
                tracing::info!(%peer, "management tunnel idle, closing");
                connection.close(VarInt::from_u32(0), b"idle");
                return Ok(());
            }
            Err(_) => continue,
        };
        tokio::spawn(answer(
            streams.clone(),
            rx,
            tx,
            router.clone(),
            peer,
            local,
            None,
            relay,
        ));
    }
}

/// A `punktfunk/2` connection opened for management: `first` is its first stream, its type
/// already read. Every later stream must be typed management too; [`tunnel`]'s caps apply.
/// `device` is the paired fingerprint the connection proved: it counts against that device's
/// share rather than its address's.
pub(crate) async fn serve_quic(
    conn: quinn::Connection,
    first: (quinn::SendStream, quinn::RecvStream),
    local: SocketAddr,
    device: Option<String>,
) -> Result<()> {
    let peer = conn.remote_address();
    let refuse =
        |why: &[u8]| conn.close(quinn::VarInt::from_u32(MANAGEMENT_REFUSED_CLOSE_CODE), why);
    let Some(router) = ROUTER.get() else {
        refuse(b"the management API is not up yet");
        return Ok(());
    };
    let holder = device.map_or(Holder::Address(peer.ip()), Holder::Device);
    let Some(_slot) = TunnelSlot::take(holder) else {
        tracing::warn!(%peer, "management connection refused: too many from this address or device");
        refuse(b"too many management tunnels from this address");
        return Ok(());
    };
    tunnel_quic(conn, first, router.clone(), local).await
}

/// [`serve_quic`]'s streams, served like [`tunnel`]'s. No page server relays the native plane.
/// The router is a parameter so a test hands in its own.
pub(crate) async fn tunnel_quic(
    conn: quinn::Connection,
    first: (quinn::SendStream, quinn::RecvStream),
    router: Router,
    local: SocketAddr,
) -> Result<()> {
    use punktfunk_core::quic::v2::{io, registry};
    let peer = conn.remote_address();
    // The certificate the QUIC handshake proved, as the HTTPS listener reads its own.
    let fingerprint = punktfunk_core::quic::endpoint::peer_fingerprint(&conn).map(hex::encode);
    let streams = Arc::new(tokio::sync::Semaphore::new(MAX_STREAMS));
    tracing::info!(%peer, paired_lane = fingerprint.is_some(), "management connection open");
    let mut next = Some((first, true));
    loop {
        let ((mut tx, mut rx), typed) = match next.take() {
            Some(stream) => stream,
            None => match tokio::time::timeout(IDLE, conn.accept_bi()).await {
                Ok(Ok(stream)) => (stream, false),
                Ok(Err(_)) => return Ok(()),
                Err(_) if streams.available_permits() == MAX_STREAMS => {
                    tracing::info!(%peer, "management connection idle, closing");
                    conn.close(quinn::VarInt::from_u32(0), b"idle");
                    return Ok(());
                }
                Err(_) => continue,
            },
        };
        let streams = streams.clone();
        let router = router.clone();
        let fingerprint = fingerprint.clone();
        tokio::spawn(async move {
            if !typed {
                let ty = tokio::time::timeout(REQUEST_TIMEOUT, io::read_stream_type(&mut rx)).await;
                if !matches!(ty, Ok(Ok(registry::STREAM_MANAGEMENT))) {
                    let _ = rx.stop(quinn::VarInt::from_u32(0));
                    let _ = tx.reset(quinn::VarInt::from_u32(0));
                    return;
                }
            }
            answer(
                streams,
                rx,
                tx,
                router,
                peer,
                local,
                fingerprint,
                Relay::Direct,
            )
            .await;
        });
    }
}

/// One stream's request answered once it holds one of the tunnel's `streams`: refused when none
/// frees within [`REQUEST_TIMEOUT`], timed out, or dispatched with the client certificate its
/// connection proved, if any, and the session's `relay`. A burst waits for its turn; the turn is
/// held until the answer is written or cut at [`MIN_ANSWER_RATE`].
#[allow(clippy::too_many_arguments)]
async fn answer<R, W>(
    streams: Arc<tokio::sync::Semaphore>,
    mut rx: R,
    tx: W,
    router: Router,
    peer: SocketAddr,
    local: SocketAddr,
    fingerprint: Option<String>,
    relay: Relay,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let permit = tokio::time::timeout(REQUEST_TIMEOUT, streams.acquire_owned())
        .await
        .ok()
        .and_then(Result::ok);
    let response = match &permit {
        Some(_) => match tokio::time::timeout(REQUEST_TIMEOUT, read_request(&mut rx)).await {
            Ok(Ok((head, body))) => {
                dispatch(&router, peer, local, fingerprint, relay, head, body).await
            }
            Ok(Err(refusal)) => refusal,
            Err(_) => api_error(
                StatusCode::REQUEST_TIMEOUT,
                "the request did not arrive whole in time",
            ),
        },
        None => api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many requests in flight on this tunnel",
        ),
    };
    if let Err(e) = write_response(tx, response, REQUEST_TIMEOUT).await {
        tracing::debug!(%peer, error = %e, "tunnel response not delivered");
    }
    drop(permit);
}

/// Length-prefixed head, then the body until FIN, both capped. `Err` is the response to send.
async fn read_request<R: AsyncRead + Unpin>(rx: &mut R) -> Result<(Head, Vec<u8>), Response> {
    let truncated = |_| api_error(StatusCode::BAD_REQUEST, "the request is truncated");
    let mut len = [0u8; 4];
    rx.read_exact(&mut len).await.map_err(truncated)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_HEAD {
        return Err(api_error(
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            "the request head is over 16 KiB",
        ));
    }
    let mut head = vec![0u8; len];
    rx.read_exact(&mut head).await.map_err(truncated)?;
    let head: Head = serde_json::from_slice(&head)
        .map_err(|_| api_error(StatusCode::BAD_REQUEST, "the request head is not one"))?;
    let mut body = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = rx.read(&mut buf).await.map_err(truncated)?;
        if n == 0 {
            break;
        }
        if body.len() + n > MAX_BODY {
            return Err(api_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "the request body is over 1 MiB",
            ));
        }
        body.extend_from_slice(&buf[..n]);
    }
    Ok((head, body))
}

/// One request into the router, as the LAN peer it came from.
///
/// Refused here, before the router: a method the API doesn't route, a path outside `/api/v1/`
/// or under `/api/v1/local/` (the position-authenticated lane, which a LAN peer must never
/// reach), and a malformed header name or [`PASSED`] header value. Other headers are dropped.
/// What passes is stamped like a request off the HTTPS listener — the peer, the bound
/// address, the client certificate its connection proved (`fingerprint`, hex), never one a
/// request could name, and the relay header a page server put on the session (`relay`) — so
/// `require_auth` judges it as that request, `PUT` and `PATCH` as over HTTPS.
pub(crate) async fn dispatch(
    router: &Router,
    peer: SocketAddr,
    local: SocketAddr,
    fingerprint: Option<String>,
    relay: Relay,
    head: Head,
    body: Vec<u8>,
) -> Response {
    let method = match head.m.as_str() {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "PATCH" => Method::PATCH,
        "DELETE" => Method::DELETE,
        _ => {
            return api_error(
                StatusCode::METHOD_NOT_ALLOWED,
                "the tunnel carries GET, POST, PUT, PATCH and DELETE only",
            )
        }
    };
    if !path_reachable(&head.p) {
        return api_error(
            StatusCode::FORBIDDEN,
            "that path is not reachable through the tunnel",
        );
    }
    let mut req = Request::builder().method(method).uri(&head.p);
    for (name, value) in &head.h {
        let Ok(name) = HeaderName::from_bytes(name.as_bytes()) else {
            return api_error(StatusCode::BAD_REQUEST, "a header name is not one");
        };
        if !PASSED.contains(&name) {
            continue;
        }
        let Ok(value) = HeaderValue::from_str(value) else {
            return api_error(StatusCode::BAD_REQUEST, "a header value is not one");
        };
        req = req.header(name, value);
    }
    match relay {
        Relay::Direct => {}
        Relay::For(ip) => req = req.header(CLIENT_ADDR_HEADER, ip.to_string()),
        Relay::Unnamed => req = req.header(CLIENT_ADDR_HEADER, CLIENT_ADDR_UNKNOWN),
    }
    let Ok(mut req) = req.body(Body::from(body)) else {
        return api_error(StatusCode::BAD_REQUEST, "the request path is not one");
    };
    req.extensions_mut().insert(PeerAddr(peer));
    req.extensions_mut().insert(LocalAddr(local));
    req.extensions_mut()
        .insert(PeerCertFingerprint(fingerprint));
    let status_of = |r: &Response| r.status().as_u16();
    let response = router.clone().oneshot(req).await.expect("infallible");
    tracing::debug!(%peer, method = %head.m, path = %head.p, status = status_of(&response), "tunnelled");
    response
}

/// `/api/v1/` and nothing under `/api/v1/local/`, raw and percent-decoded alike: the auth gate
/// compares raw paths, and a route's own decoding must not land where the raw path said it
/// would not. A dot segment or an empty one is refused rather than resolved.
fn path_reachable(p: &str) -> bool {
    let path = p.split(['?', '#']).next().unwrap_or("");
    let clean = |s: &str| {
        s.starts_with("/api/v1/")
            && !s.starts_with("/api/v1/local/")
            && !s[1..]
                .split('/')
                .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    };
    clean(path) && clean(&percent_decode(path))
}

/// `%41` → `A`. A malformed escape is kept as it is; the router refuses it on its own.
pub(crate) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%' && i + 2 < bytes.len())
            .then(|| std::str::from_utf8(&bytes[i + 1..i + 3]).ok())
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The reply head, then the body streamed frame by frame, then FIN. Covers run to megabytes,
/// so the body is never collected first. Each write must leave at [`MIN_ANSWER_RATE`] over
/// `quiet` ([`send`]); time waiting on the router is not charged, so an event stream stays open.
async fn write_response<W: AsyncWrite + Unpin>(
    mut tx: W,
    response: Response,
    quiet: Duration,
) -> Result<()> {
    let (parts, mut body) = response.into_parts();
    let h = parts
        .headers
        .iter()
        .filter_map(|(n, v)| {
            v.to_str()
                .ok()
                .map(|v| (n.as_str().to_string(), v.to_string()))
        })
        .collect();
    let head = serde_json::to_vec(&Reply {
        s: parts.status.as_u16(),
        h,
    })
    .context("encode the reply head")?;
    send(&mut tx, &(head.len() as u32).to_be_bytes(), quiet).await?;
    send(&mut tx, &head, quiet).await?;
    while let Some(frame) =
        std::future::poll_fn(|cx| std::pin::Pin::new(&mut body).poll_frame(cx)).await
    {
        let frame = frame.map_err(|e| anyhow::anyhow!("read the response body: {e}"))?;
        if let Ok(data) = frame.into_data() {
            send(&mut tx, &data, quiet).await?;
        }
    }
    tx.shutdown().await?;
    Ok(())
}

/// Writes `data` in pieces of [`MIN_ANSWER_RATE`] × `quiet` bytes, each within `quiet`. A peer
/// that takes less than that in any `quiet` window loses the stream and frees what it held.
async fn send<W: AsyncWrite + Unpin>(tx: &mut W, data: &[u8], quiet: Duration) -> Result<()> {
    let piece = ((MIN_ANSWER_RATE * quiet.as_secs_f64()) as usize).max(1);
    for chunk in data.chunks(piece) {
        tokio::time::timeout(quiet, tx.write_all(chunk))
            .await
            .context("write the answer at the minimum rate")??;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};
    use http_body_util::BodyExt as _;
    use tokio::io::duplex;

    fn frame(head: &str, body: &[u8]) -> Vec<u8> {
        let mut v = (head.len() as u32).to_be_bytes().to_vec();
        v.extend_from_slice(head.as_bytes());
        v.extend_from_slice(body);
        v
    }

    #[tokio::test]
    async fn an_oversized_head_is_refused_before_it_is_read() {
        let (mut page, mut host) = duplex(1 << 16);
        page.write_all(&((MAX_HEAD as u32) + 1).to_be_bytes())
            .await
            .unwrap();
        drop(page);
        let refused = read_request(&mut host).await.unwrap_err();
        assert_eq!(
            refused.status(),
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE
        );
    }

    #[tokio::test]
    async fn an_oversized_body_is_refused() {
        let (mut page, mut host) = duplex(1 << 16);
        let writer = tokio::spawn(async move {
            let head = r#"{"m":"POST","p":"/api/v1/client-logs"}"#;
            page.write_all(&frame(head, b"")).await.unwrap();
            let chunk = vec![b'x'; 64 * 1024];
            for _ in 0..17 {
                if page.write_all(&chunk).await.is_err() {
                    break;
                }
            }
        });
        let refused = read_request(&mut host).await.unwrap_err();
        assert_eq!(refused.status(), StatusCode::PAYLOAD_TOO_LARGE);
        drop(host);
        let _ = writer.await;
    }

    /// An answer the page takes above [`MIN_ANSWER_RATE`] arrives whole, however long past
    /// `quiet` it takes. One the page never reads is cut once a write waits `quiet`.
    #[tokio::test]
    async fn an_answer_the_page_never_reads_is_cut() {
        let quiet = Duration::from_millis(200);
        let answer = || Response::new(Body::from(vec![b'x'; 4096]));

        let (host, _page) = duplex(64);
        let cut = tokio::time::timeout(quiet * 5, write_response(host, answer(), quiet))
            .await
            .expect("a stalled answer is cut");
        assert!(cut.is_err());

        let (host, mut page) = duplex(64);
        let reader = tokio::spawn(async move {
            let (mut got, mut buf) = (Vec::new(), [0u8; 64]);
            loop {
                tokio::time::sleep(Duration::from_millis(10)).await;
                match page.read(&mut buf).await {
                    Ok(0) | Err(_) => return got,
                    Ok(n) => got.extend_from_slice(&buf[..n]),
                }
            }
        });
        write_response(host, answer(), quiet)
            .await
            .expect("a slow reader is not cut");
        assert!(reader.await.unwrap().ends_with(&[b'x'; 4096]));
    }

    #[tokio::test]
    async fn a_truncated_or_malformed_head_is_refused() {
        let (mut page, mut host) = duplex(1 << 16);
        page.write_all(&[0, 0, 0, 9, b'{']).await.unwrap();
        drop(page);
        assert_eq!(
            read_request(&mut host).await.unwrap_err().status(),
            StatusCode::BAD_REQUEST
        );
        let (mut page, mut host) = duplex(1 << 16);
        page.write_all(&frame("not json", b"")).await.unwrap();
        drop(page);
        assert_eq!(
            read_request(&mut host).await.unwrap_err().status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn a_whole_request_is_read_with_its_body() {
        let (mut page, mut host) = duplex(1 << 16);
        let head =
            r#"{"m":"POST","p":"/api/v1/game/end","h":[["content-type","application/json"]]}"#;
        page.write_all(&frame(head, b"{\"app_id\":\"x\"}"))
            .await
            .unwrap();
        drop(page);
        let (head, body) = read_request(&mut host).await.unwrap();
        assert_eq!(head.m, "POST");
        assert_eq!(head.p, "/api/v1/game/end");
        assert_eq!(head.h.len(), 1);
        assert_eq!(body, b"{\"app_id\":\"x\"}");
    }

    /// The one lane the tunnel must never open is the position-authenticated one, raw or
    /// encoded; and nothing outside the versioned API at all.
    #[test]
    fn only_the_versioned_api_is_reachable_and_never_the_local_lane() {
        assert!(path_reachable("/api/v1/health"));
        assert!(path_reachable("/api/v1/library/page?limit=50&cursor=abc"));
        assert!(path_reachable("/api/v1/library/art/steam%3A570"));
        assert!(!path_reachable("/api/v1/local/summary"));
        assert!(!path_reachable("/api/v1/local%2Fsummary"));
        assert!(!path_reachable("/api/v1/%6cocal/summary"));
        assert!(!path_reachable("/api/v1/../local/summary"));
        assert!(!path_reachable("/api/v1/x/%2e%2e/local/summary"));
        assert!(!path_reachable("/api/v1//host"));
        assert!(!path_reachable("/api/docs"));
        assert!(path_reachable("/api/v1/host?x=/api/v1/local/summary"));
        assert!(!path_reachable("api/v1/host"));
        assert!(!path_reachable("https://host:47990/api/v1/host"));
        assert!(!path_reachable(""));
    }

    #[test]
    fn a_fifth_tunnel_from_one_address_is_refused() {
        let take = |ip: IpAddr| TunnelSlot::take(Holder::Address(ip));
        let ip: IpAddr = "10.9.8.7".parse().unwrap();
        let held: Vec<TunnelSlot> = (0..MAX_TUNNELS)
            .map(|_| take(ip).expect("within the cap"))
            .collect();
        assert!(take(ip).is_none(), "one over the cap");
        let other: IpAddr = "10.9.8.8".parse().unwrap();
        assert!(take(other).is_some(), "another address is not charged");
        drop(held);
        assert!(take(ip).is_some(), "released on drop");
    }

    /// A public IPv6 /64 is a whole home LAN: each paired device on it holds its own share.
    #[test]
    fn paired_devices_on_one_v6_prefix_hold_a_share_each() {
        let address = |ip: &str| TunnelSlot::take(Holder::Address(ip.parse().unwrap()));
        let device = |fp: &str| TunnelSlot::take(Holder::Device(fp.into()));
        let lan: Vec<TunnelSlot> = (0..MAX_TUNNELS)
            .map(|_| address("2a01:db8:7:2::a").expect("within the cap"))
            .collect();
        assert!(address("2a01:db8:7:2::b").is_none(), "one /64, one share");
        let mine: Vec<TunnelSlot> = (0..MAX_TUNNELS)
            .map(|_| device("aa").expect("its own share"))
            .collect();
        assert!(device("aa").is_none(), "a device's share is capped too");
        assert!(device("bb").is_some(), "another device is not charged");
        drop((lan, mine));
    }

    /// Only the headers a browser's `fetch` could have sent reach the router. `host`, the
    /// forwarding family and the door's vouches never do, whatever a page or a tool wrote in
    /// the head.
    #[tokio::test]
    async fn only_the_allowlisted_headers_reach_the_router() {
        let router = Router::new().route(
            "/api/v1/seen",
            get(|headers: axum::http::HeaderMap| async move {
                let mut names: Vec<String> =
                    headers.keys().map(|k| k.as_str().to_string()).collect();
                names.sort();
                names.join(",")
            }),
        );
        let lan: SocketAddr = "192.168.1.44:52000".parse().unwrap();
        let plane: SocketAddr = "0.0.0.0:9778".parse().unwrap();
        let head = Head {
            m: "GET".into(),
            p: "/api/v1/seen".into(),
            h: [
                ("authorization", "Bearer x"),
                ("Host", "127.0.0.1:47990"),
                ("x-forwarded-for", "127.0.0.1"),
                ("forwarded", "for=127.0.0.1"),
                ("cookie", "a=b"),
                ("accept", "*/*"),
                ("content-type", "text/plain"),
                ("if-none-match", "\"etag\""),
                (crate::mgmt::auth::VOUCH_HEADER, &*"ab".repeat(32)),
                (crate::mgmt::auth::LOOPBACK_HEADER, "1"),
                (crate::mgmt::person::VOUCH_HEADER, "a1a1a1a1a1a1"),
            ]
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect(),
        };
        let res = dispatch(&router, lan, plane, None, Relay::Direct, head, Vec::new()).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            &body[..],
            b"accept,authorization,content-type,if-none-match"
        );

        let bad = Head {
            m: "GET".into(),
            p: "/api/v1/seen".into(),
            h: vec![("authorization".into(), "Bearer\r\nX: y".into())],
        };
        let res = dispatch(&router, lan, plane, None, Relay::Direct, bad, Vec::new()).await;
        assert_eq!(
            res.status(),
            StatusCode::BAD_REQUEST,
            "a value no header can hold"
        );
    }

    /// A page's whole conversation over a real loopback WebTransport session: a read, a post
    /// with a body, a refused method, the in-flight cap, and the page server's relay header on
    /// every request.
    #[tokio::test]
    async fn a_page_reaches_the_router_through_a_loopback_tunnel() {
        let router = Router::new()
            .route("/api/v1/health", get(|| async { "ok" }))
            .route(
                "/api/v1/echo",
                post(|body: String| async move { format!("echo:{body}") }),
            )
            .route(
                "/api/v1/relayed",
                get(|headers: axum::http::HeaderMap| async move {
                    format!("{:?}", headers.get(CLIENT_ADDR_HEADER))
                }),
            );
        let identity = wtransport::Identity::self_signed(["localhost"]).unwrap();
        let cert = identity.certificate_chain().as_slice()[0].hash();
        let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let server = wtransport::Endpoint::server(
            wtransport::ServerConfig::builder()
                .with_bind_address(loopback)
                .with_identity(identity)
                .build(),
        )
        .unwrap();
        let bind = server.local_addr().unwrap();
        let url = format!("https://127.0.0.1:{}/mgmt", bind.port());
        tokio::spawn(async move {
            let request = server.accept().await.await.unwrap();
            assert_eq!(request.path(), "/mgmt");
            let conn = request.accept().await.unwrap();
            let peer = conn.remote_address();
            let relay = Relay::For("192.168.5.80".parse().unwrap());
            let _ = tunnel(conn, router, peer, bind, relay).await;
        });
        let page = wtransport::Endpoint::client(
            wtransport::ClientConfig::builder()
                .with_bind_address(loopback)
                .with_server_certificate_hashes([cert])
                .build(),
        )
        .unwrap()
        .connect(url)
        .await
        .unwrap();

        let (status, headers, body) = call(&page, r#"{"m":"GET","p":"/api/v1/health"}"#, b"").await;
        assert_eq!(status, 200);
        assert_eq!(body, b"ok");
        assert!(headers.iter().any(|(n, _)| n == "content-type"));

        let (status, _, body) = call(
            &page,
            r#"{"m":"POST","p":"/api/v1/echo"}"#,
            b"the page's log",
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body, b"echo:the page's log");

        let (status, _, _) = call(&page, r#"{"m":"TRACE","p":"/api/v1/health"}"#, b"").await;
        assert_eq!(status, 405);

        let (_, _, body) = call(&page, r#"{"m":"GET","p":"/api/v1/relayed"}"#, b"").await;
        assert_eq!(body, br#"Some("192.168.5.80")"#);

        // Sixteen streams opened and left without FIN hold every slot; the seventeenth waits for
        // one rather than failing, and is answered once one frees.
        let mut held = Vec::new();
        for _ in 0..MAX_STREAMS {
            let (mut tx, rx) = page.open_bi().await.unwrap().await.unwrap();
            tx.write_all(&frame(r#"{"m":"GET","p":"/api/v1/health"}"#, b""))
                .await
                .unwrap();
            held.push((tx, rx));
        }
        let (mut tx, mut waiting) = page.open_bi().await.unwrap().await.unwrap();
        tx.write_all(&frame(r#"{"m":"GET","p":"/api/v1/health"}"#, b""))
            .await
            .unwrap();
        let _ = tx.finish().await;
        let early = tokio::time::timeout(Duration::from_millis(300), read_reply(&mut waiting));
        assert!(early.await.is_err(), "one over the cap waits");
        let (mut tx, mut rx) = held.pop().unwrap();
        tx.finish().await.unwrap();
        assert_eq!(read_reply(&mut rx).await.0, 200);
        assert_eq!(
            read_reply(&mut waiting).await.0,
            200,
            "then takes the freed slot"
        );
        for (mut tx, mut rx) in held {
            tx.finish().await.unwrap();
            let (status, _, _) = read_reply(&mut rx).await;
            assert_eq!(status, 200, "the held streams are served once they finish");
        }
    }

    /// One request as the page sends it: open, write, finish, read the reply.
    async fn call(
        page: &Connection,
        head: &str,
        body: &[u8],
    ) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let (mut tx, mut rx) = page.open_bi().await.unwrap().await.unwrap();
        tx.write_all(&frame(head, body)).await.unwrap();
        // A refusal answers before the request is read to its end, and the host stops reading;
        // the page's own `close()` of its writer sees the same and must not mind.
        let _ = tx.finish().await;
        read_reply(&mut rx).await
    }

    async fn read_reply(rx: &mut wtransport::RecvStream) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let mut all = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(Some(n)) = rx.read(&mut buf).await {
            all.extend_from_slice(&buf[..n]);
        }
        parse_reply(&all)
    }

    /// A native client on a `punktfunk/2` management connection: the first stream and a later
    /// one are answered, a stream of another type is stopped unanswered, and every request
    /// carries the certificate the client's handshake proved.
    #[tokio::test]
    async fn a_native_client_reaches_the_router_over_a_management_connection() {
        use punktfunk_core::quic::endpoint;
        use punktfunk_core::quic::v2::{io, registry};
        let router = Router::new()
            .route("/api/v1/health", get(|| async { "ok" }))
            .route(
                "/api/v1/whoami",
                get(
                    |axum::Extension(fp): axum::Extension<PeerCertFingerprint>| async move {
                        fp.0.unwrap_or_else(|| "none".into())
                    },
                ),
            );
        let (cert, key) = endpoint::generate_identity().unwrap();
        let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let (server, _media) = endpoint::server_shared(
            loopback,
            endpoint::host_certs_minting_mldsa87(&cert, &key).unwrap(),
            Duration::from_secs(8),
            &[registry::ALPN],
        )
        .unwrap();
        let bind = server.local_addr().unwrap();
        tokio::spawn(async move {
            let conn = server.accept().await.unwrap().await.unwrap();
            let (tx, mut rx) = conn.accept_bi().await.unwrap();
            let ty = io::read_stream_type(&mut rx).await.unwrap();
            assert_eq!(ty, registry::STREAM_MANAGEMENT);
            let _ = tunnel_quic(conn, (tx, rx), router, bind).await;
        });
        let (me_cert, me_key) = endpoint::generate_identity().unwrap();
        let (client, _) = endpoint::client_shared(
            None,
            Some((&me_cert, &me_key)),
            &[registry::ALPN],
            bind.ip(),
            false,
        );
        let (client, _media) = client.unwrap();
        let conn = client.connect(bind, "punktfunk").unwrap().await.unwrap();
        let call = |ty: u64, path: &'static str| {
            let conn = conn.clone();
            async move {
                let (mut tx, mut rx) = conn.open_bi().await.unwrap();
                io::write_stream_type(&mut tx, ty).await.unwrap();
                let head = format!(r#"{{"m":"GET","p":"{path}"}}"#);
                tx.write_all(&frame(&head, b"")).await.unwrap();
                let _ = tx.finish();
                rx.read_to_end(1 << 20).await.map(|all| parse_reply(&all))
            }
        };
        for _ in 0..2 {
            let (status, _, body) = call(registry::STREAM_MANAGEMENT, "/api/v1/health")
                .await
                .unwrap();
            assert_eq!((status, body.as_slice()), (200, b"ok".as_slice()));
        }
        let (_, _, seen) = call(registry::STREAM_MANAGEMENT, "/api/v1/whoami")
            .await
            .unwrap();
        let mine = hex::encode(endpoint::fingerprint_of_pem(&me_cert).unwrap());
        assert_eq!(
            seen,
            mine.as_bytes(),
            "the handshake's certificate, as HTTPS reads it"
        );
        assert!(
            call(registry::STREAM_TRANSFER, "/api/v1/health")
                .await
                .is_err(),
            "a stream of another type is stopped"
        );
    }

    /// Core's blocking client against this tunnel: requests arrive with the client's certificate
    /// and content type, DELETE included, every reply comes back whole, and one connection
    /// serves them all — the server here accepts only one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_core_client_tunnel_reaches_the_router() {
        use axum::Json;
        use punktfunk_core::client::mgmt;
        use punktfunk_core::quic::endpoint;
        use punktfunk_core::quic::v2::{io, registry};
        let router = Router::new()
            .route(
                "/api/v1/whoami",
                get(
                    |axum::Extension(fp): axum::Extension<PeerCertFingerprint>| async move {
                        fp.0.unwrap_or_else(|| "none".into())
                    },
                ),
            )
            .route(
                "/api/v1/echo",
                post(|Json(v): Json<serde_json::Value>| async move { v.to_string() })
                    .delete(|| async { "gone" }),
            );
        let (cert, key) = endpoint::generate_identity().unwrap();
        let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let (server, _media) = endpoint::server_shared(
            loopback,
            endpoint::host_certs_minting_mldsa87(&cert, &key).unwrap(),
            Duration::from_secs(8),
            &[registry::ALPN],
        )
        .unwrap();
        let bind = server.local_addr().unwrap();
        tokio::spawn(async move {
            let conn = server.accept().await.unwrap().await.unwrap();
            let (tx, mut rx) = conn.accept_bi().await.unwrap();
            assert_eq!(
                io::read_stream_type(&mut rx).await.unwrap(),
                registry::STREAM_MANAGEMENT
            );
            let _ = tunnel_quic(conn, (tx, rx), router, bind).await;
        });
        let (me_cert, me_key) = endpoint::generate_identity().unwrap();
        let mine = hex::encode(endpoint::fingerprint_of_pem(&me_cert).unwrap());
        let replies = tokio::task::spawn_blocking(move || {
            let call = |method, path, content_type, body: &[u8]| {
                let req = mgmt::Request {
                    method,
                    path,
                    content_type,
                    body,
                };
                let wait = Duration::from_secs(5);
                let reply = mgmt::request(
                    "127.0.0.1",
                    bind.port(),
                    (&me_cert, &me_key),
                    None,
                    wait,
                    &req,
                )
                .unwrap();
                (reply.status, String::from_utf8(reply.body).unwrap())
            };
            [
                call("GET", "/api/v1/whoami", None, b""),
                call(
                    "POST",
                    "/api/v1/echo",
                    Some("application/json"),
                    br#"{"a":1}"#,
                ),
                call("DELETE", "/api/v1/echo", None, b""),
            ]
        })
        .await
        .unwrap();
        assert_eq!(replies[0], (200, mine));
        assert_eq!(replies[1], (200, r#"{"a":1}"#.to_string()));
        assert_eq!(replies[2], (200, "gone".to_string()));
    }

    /// Core's library watch through this tunnel: frames arrive as the host sends them, and a
    /// stream that ends is opened again from the last seq read.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_core_library_watch_resumes_through_the_tunnel() {
        use axum::response::sse::{Event, Sse};
        use axum::response::IntoResponse;
        use futures_util::StreamExt;
        use punktfunk_core::client::library_watch::{LibraryWatch, Next};
        use punktfunk_core::quic::endpoint;
        use punktfunk_core::quic::v2::{io, registry};
        let asked: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let seen = asked.clone();
        // The first stream sends a change and ends. The next sends one and stays open, so the
        // watch hears it only if the tunnel passes frames as they come.
        let changes = move |axum::extract::RawQuery(q): axum::extract::RawQuery| {
            let first = {
                let mut seen = seen.lock().unwrap();
                seen.push(q.unwrap_or_default());
                seen.len() == 1
            };
            async move {
                let event = |id: u64, kind: &str| {
                    Ok(Event::default().id(id.to_string()).event(kind).data("{}"))
                };
                let frames: Vec<Result<Event, std::convert::Infallible>> = match first {
                    true => vec![event(6, "library.changed"), event(7, "live")],
                    false => vec![event(7, "live"), event(8, "library.changed")],
                };
                let open = futures_util::stream::iter(frames);
                match first {
                    true => Sse::new(open).into_response(),
                    false => Sse::new(open.chain(futures_util::stream::pending())).into_response(),
                }
            }
        };
        let router = Router::new().route("/api/v1/library/changes", get(changes));
        let (cert, key) = endpoint::generate_identity().unwrap();
        let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let (server, _media) = endpoint::server_shared(
            loopback,
            endpoint::host_certs_minting_mldsa87(&cert, &key).unwrap(),
            Duration::from_secs(8),
            &[registry::ALPN],
        )
        .unwrap();
        let bind = server.local_addr().unwrap();
        tokio::spawn(async move {
            let conn = server.accept().await.unwrap().await.unwrap();
            let (tx, mut rx) = conn.accept_bi().await.unwrap();
            assert_eq!(
                io::read_stream_type(&mut rx).await.unwrap(),
                registry::STREAM_MANAGEMENT
            );
            let _ = tunnel_quic(conn, (tx, rx), router, bind).await;
        });
        let (me_cert, me_key) = endpoint::generate_identity().unwrap();
        let (first, cursor) = tokio::task::spawn_blocking(move || {
            let id = (me_cert.as_str(), me_key.as_str());
            let mut watch = LibraryWatch::open("127.0.0.1", bind.port(), id, None, 5).unwrap();
            let first = watch.next(Duration::from_secs(10));
            let open = watch.next(Duration::from_secs(10));
            assert_eq!(open, Next::Changed, "a change on a stream still open");
            assert_eq!(watch.next(Duration::from_millis(300)), Next::Idle);
            let asked = asked.lock().unwrap().clone();
            assert_eq!(
                asked,
                ["since=5", "since=7"],
                "resumed from the last seq read"
            );
            (first, watch.cursor())
        })
        .await
        .unwrap();
        assert_eq!(first, Next::Changed);
        assert_eq!(cursor, 8);
    }

    fn parse_reply(all: &[u8]) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let len = u32::from_be_bytes(all[..4].try_into().unwrap()) as usize;
        let reply: serde_json::Value = serde_json::from_slice(&all[4..4 + len]).unwrap();
        let headers = reply["h"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p[0].as_str().unwrap().to_string(),
                    p[1].as_str().unwrap().to_string(),
                )
            })
            .collect();
        (
            reply["s"].as_u64().unwrap() as u16,
            headers,
            all[4 + len..].to_vec(),
        )
    }
}
