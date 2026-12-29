//! The management API over a native connection: one typed management stream per request,
//! framed as the host's tunnel reads it (four bytes of length, a JSON head, the body to FIN;
//! the reply the same). The connection presents this device's certificate, so a paired device
//! reaches its lane on the stream port alone, without TCP 47990. Blocking, for the shells'
//! worker threads; [`request`] keeps one connection per host for the whole process.

use crate::error::{PunktfunkError, Result};
use crate::quic::endpoint;
use crate::quic::v2::{io, registry};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// A reply is a poster at most, and every shell refuses art over 16 MiB.
const MAX_REPLY: usize = 16 << 20;
/// A request is answered within this or not at all, the ceiling pf-client-core's HTTPS agents
/// hold.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// A dial that failed is not retried for this long, so a port that does not answer costs one
/// wait rather than one per request.
const DIAL_BACKOFF: Duration = Duration::from_secs(10);

/// One worker drives every tunnel between requests: keep-alives go out and a host's close
/// lands. Requests block on it from the shells' own threads.
static RT: LazyLock<std::io::Result<tokio::runtime::Runtime>> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("punktfunk-mgmt")
        .enable_all()
        .build()
});

fn runtime() -> Result<&'static tokio::runtime::Runtime> {
    RT.as_ref().map_err(|e| io_err(e))
}

fn io_err(e: &dyn std::fmt::Display) -> PunktfunkError {
    PunktfunkError::Io(std::io::Error::other(e.to_string()))
}

/// The host has no ML-DSA-87 certificate to show an ML-DSA-87 identity.
fn host_needs_update() -> PunktfunkError {
    let why = crate::reject::RejectReason::HostNeedsUpdate;
    PunktfunkError::Rejected(why, Default::default())
}

/// One host's management connection.
struct MgmtTunnel {
    _ep: quinn::Endpoint,
    conn: quinn::Connection,
}

/// A reply's status and body.
#[derive(Debug)]
pub struct MgmtReply {
    pub status: u16,
    pub body: Vec<u8>,
}

impl MgmtTunnel {
    /// Dial `host:port`, the stream port, presenting `identity` and pinning `pin`. A host that
    /// does not answer within `timeout` is `Timeout`; one that answers the wrong certificate is
    /// `Crypto`, and one that has none for an ML-DSA-87 `identity` is `HostNeedsUpdate`.
    fn open(
        host: &str,
        port: u16,
        identity: (&str, &str),
        pin: Option<[u8; 32]>,
        timeout: Duration,
    ) -> Result<MgmtTunnel> {
        runtime()?.block_on(async {
            let addr = super::dial_addr(host, port).await?;
            // A plain endpoint: the shared one starts a media reader that a tunnel never uses.
            let (made, observed) =
                endpoint::client_pinned_offering(pin, Some(identity), &[registry::ALPN], addr.ip());
            let ep = made.map_err(|e| io_err(&e))?;
            let connecting = ep.connect(addr, "punktfunk").map_err(|e| io_err(&e))?;
            match tokio::time::timeout(timeout, connecting).await {
                Err(_) => Err(PunktfunkError::Timeout),
                Ok(Ok(conn)) => Ok(MgmtTunnel { _ep: ep, conn }),
                Ok(Err(e)) => {
                    let wrong_host =
                        pin.is_some() && observed.lock().unwrap().is_some_and(|fp| Some(fp) != pin);
                    Err(match wrong_host {
                        true => PunktfunkError::Crypto,
                        false if endpoint::no_shared_certificate(&e) => host_needs_update(),
                        false => io_err(&e),
                    })
                }
            }
        })
    }

    /// Opens a management stream and sends `req` on it, whole.
    async fn send(&self, req: &Request<'_>) -> Result<quinn::RecvStream> {
        let (mut tx, rx) = self.conn.open_bi().await.map_err(|e| io_err(&e))?;
        io::write_stream_type(&mut tx, registry::STREAM_MANAGEMENT).await?;
        tx.write_all(&frame(req)).await.map_err(|e| io_err(&e))?;
        tx.finish().map_err(|e| io_err(&e))?;
        Ok(rx)
    }

    /// `method` `path` with `body`, sent as `content_type` when there is one.
    fn request(&self, req: &Request) -> Result<MgmtReply> {
        let exchange = async {
            let mut rx = self.send(req).await?;
            let all = rx.read_to_end(MAX_REPLY).await.map_err(|e| io_err(&e))?;
            parse_reply(&all).ok_or_else(|| io_err(&"a reply that is not one"))
        };
        runtime()?.block_on(async {
            tokio::time::timeout(REQUEST_TIMEOUT, exchange)
                .await
                .map_err(|_| PunktfunkError::Timeout)?
        })
    }

    /// `GET path`, answered with its status once the reply's head is in, and its body as it
    /// arrives. [`REQUEST_TIMEOUT`] covers the head alone.
    fn open_stream(
        self: &Arc<Self>,
        path: &str,
        closed: tokio::sync::watch::Receiver<bool>,
    ) -> Result<(u16, Body)> {
        let req = Request {
            method: "GET",
            path,
            content_type: None,
            body: &[],
        };
        let exchange = async {
            let mut rx = self.send(&req).await?;
            let mut len = [0u8; 4];
            rx.read_exact(&mut len).await.map_err(|e| io_err(&e))?;
            let len = u32::from_be_bytes(len) as usize;
            if len > MAX_HEAD {
                return Err(io_err(&"a reply head past its bound"));
            }
            let mut head = vec![0; len];
            rx.read_exact(&mut head).await.map_err(|e| io_err(&e))?;
            let status = std::str::from_utf8(&head).ok().and_then(parse_status);
            let status = status.ok_or_else(|| io_err(&"a reply that is not one"))?;
            let body = Body {
                rx,
                closed,
                _tunnel: self.clone(),
            };
            Ok((status, body))
        };
        runtime()?.block_on(async {
            tokio::time::timeout(REQUEST_TIMEOUT, exchange)
                .await
                .map_err(|_| PunktfunkError::Timeout)?
        })
    }
}

/// A reply head is a status and a few headers.
const MAX_HEAD: usize = 64 << 10;

/// A streamed reply's body, read as it arrives on the shell's own thread. It ends with the
/// stream, or at once when its `closed` watch turns true or its sender goes. Holds the
/// connection open while it lasts.
pub(crate) struct Body {
    rx: quinn::RecvStream,
    closed: tokio::sync::watch::Receiver<bool>,
    _tunnel: Arc<MgmtTunnel>,
}

impl std::io::Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let rt = runtime().map_err(|e| std::io::Error::other(e.to_string()))?;
        let Body { rx, closed, .. } = self;
        rt.block_on(async {
            tokio::select! {
                read = rx.read(buf) => match read {
                    Ok(n) => Ok(n.unwrap_or(0)),
                    Err(e) => Err(std::io::Error::other(e)),
                },
                _ = closed.wait_for(|c| *c) => Ok(0),
            }
        })
    }
}

/// `req` as the tunnel reads it: four bytes of length, the JSON head, the body.
fn frame(req: &Request) -> Vec<u8> {
    let mut head = format!(
        r#"{{"m":{},"p":{}"#,
        json_str(req.method),
        json_str(req.path)
    );
    if let Some(ct) = req.content_type {
        head.push_str(&format!(r#","h":[["content-type",{}]]"#, json_str(ct)));
    }
    head.push('}');
    let mut frame = (head.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(head.as_bytes());
    frame.extend_from_slice(req.body);
    frame
}

/// One management request: `method` (`GET`, `POST` or `DELETE`) `path` (`/api/v1/…` with its
/// query) with `body`, sent as `content_type` when there is one.
pub struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub content_type: Option<&'a str>,
    pub body: &'a [u8],
}

enum Slot {
    Empty,
    Open(Arc<MgmtTunnel>),
    /// When the dial failed, and the error a request gets until the next one.
    Failed(Instant, fn() -> PunktfunkError),
}

type Key = (String, u16, Option<[u8; 32]>, String);

// A host never asked again keeps its entry: a process talks to a handful of hosts.
static TUNNELS: LazyLock<Mutex<HashMap<Key, Arc<Mutex<Slot>>>>> = LazyLock::new(Default::default);

/// `req` to `host:port`, the stream port, as `identity`, refusing any host but `pin`. One
/// connection per host serves every request; one the host has since closed is dialled again,
/// within `dial`. A failed dial is not retried for [`DIAL_BACKOFF`]. `Crypto`: the host is not
/// the pinned one, or showed its ML-DSA-87 certificate to a caller that pins its P-256 one.
/// `Rejected(HostNeedsUpdate)`: `identity` is an ML-DSA-87 one and the host has none. Any other
/// failure: the host may still answer on its management port.
pub fn request(
    host: &str,
    port: u16,
    identity: (&str, &str),
    pin: Option<[u8; 32]>,
    dial: Duration,
    req: &Request,
) -> Result<MgmtReply> {
    with_tunnel(host, port, identity, pin, dial, |t| t.request(req))
}

/// [`request`]'s `GET path` on the same connection, answered once the reply's head is in: its
/// status, and its body to read as it arrives. The body ends when `closed` turns true.
pub(crate) fn open_stream(
    host: &str,
    port: u16,
    identity: (&str, &str),
    pin: Option<[u8; 32]>,
    dial: Duration,
    path: &str,
    closed: &tokio::sync::watch::Receiver<bool>,
) -> Result<(u16, Body)> {
    with_tunnel(host, port, identity, pin, dial, |t| {
        t.open_stream(path, closed.clone())
    })
}

/// `exchange` on the host's kept connection, else on one dialled within `dial`. A kept one that
/// fails is dialled once more: the host may have closed it idle.
fn with_tunnel<R>(
    host: &str,
    port: u16,
    identity: (&str, &str),
    pin: Option<[u8; 32]>,
    dial: Duration,
    exchange: impl Fn(&Arc<MgmtTunnel>) -> Result<R>,
) -> Result<R> {
    let key = (host.to_string(), port, pin, identity.0.to_string());
    let slot = TUNNELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(Slot::Empty)))
        .clone();
    for _ in 0..2 {
        let (tunnel, fresh) = {
            let mut s = slot.lock().unwrap_or_else(|e| e.into_inner());
            match &*s {
                Slot::Open(t) if t.conn.close_reason().is_none() => (t.clone(), false),
                Slot::Failed(at, again) if at.elapsed() < DIAL_BACKOFF => return Err(again()),
                _ => match MgmtTunnel::open(host, port, identity, pin, dial) {
                    Ok(t) => {
                        let t = Arc::new(t);
                        *s = Slot::Open(t.clone());
                        (t, true)
                    }
                    Err(e) => {
                        let again: fn() -> PunktfunkError = match e {
                            PunktfunkError::Crypto => || PunktfunkError::Crypto,
                            PunktfunkError::Rejected(..) => host_needs_update,
                            _ => || io_err(&"the stream port did not answer a moment ago"),
                        };
                        *s = Slot::Failed(Instant::now(), again);
                        return Err(e);
                    }
                },
            }
        };
        match exchange(&tunnel) {
            Ok(reply) => return Ok(reply),
            Err(e) if fresh => return Err(e),
            Err(_) => {
                let mut s = slot.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(&*s, Slot::Open(t) if Arc::ptr_eq(t, &tunnel)) {
                    *s = Slot::Empty;
                }
            }
        }
    }
    Err(io_err(&"the stream port dropped the request"))
}

/// `s` as a JSON string.
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Four bytes of length, `{"s":status,"h":[…]}`, then the body. Only the status is read.
fn parse_reply(all: &[u8]) -> Option<MgmtReply> {
    let len = u32::from_be_bytes(all.get(..4)?.try_into().ok()?) as usize;
    let head = std::str::from_utf8(all.get(4..4 + len)?).ok()?;
    Some(MgmtReply {
        status: parse_status(head)?,
        body: all[4 + len..].to_vec(),
    })
}

/// The status in a reply head, `{"s":status,"h":[…]}`.
fn parse_status(head: &str) -> Option<u16> {
    let at = head.find("\"s\":")? + 4;
    let digits: String = head[at..]
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Requests to one host over HTTPS that run at once; the rest wait. The host takes 32
/// connections per address, and a library grid asks for every poster together.
#[cfg(feature = "ureq-tls")]
const HTTPS_PER_HOST: usize = 4;
/// A kept HTTPS connection idle this long is dropped: the host closes one idle for 30 s.
#[cfg(feature = "ureq-tls")]
const HTTPS_IDLE: Duration = Duration::from_secs(20);

/// One host's HTTPS agent, which keeps its connections, and its requests in flight.
#[cfg(feature = "ureq-tls")]
struct HttpsHost {
    agent: ureq::Agent,
    busy: Mutex<usize>,
    freed: std::sync::Condvar,
}

/// A request's place in [`HTTPS_PER_HOST`], given back on drop.
#[cfg(feature = "ureq-tls")]
struct InFlight<'a>(&'a HttpsHost);

#[cfg(feature = "ureq-tls")]
impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        *self.0.busy.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        self.0.freed.notify_one();
    }
}

#[cfg(feature = "ureq-tls")]
impl HttpsHost {
    fn new(identity: (&str, &str), pin: [u8; 32], dial: Duration) -> Result<HttpsHost> {
        let verify = crate::tls::PinVerify::new(Some(pin));
        let tls = crate::tls::client_auth_config(verify, identity)
            .map_err(|_| PunktfunkError::InvalidArg("client identity"))?;
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(dial))
            .timeout_global(Some(REQUEST_TIMEOUT))
            .http_status_as_error(false)
            .max_idle_connections_per_host(HTTPS_PER_HOST)
            .max_idle_age(HTTPS_IDLE)
            .build();
        Ok(HttpsHost {
            agent: crate::tls::ureq_agent::agent(Arc::new(tls), config),
            busy: Mutex::new(0),
            freed: std::sync::Condvar::new(),
        })
    }

    fn enter(&self) -> InFlight<'_> {
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        while *busy >= HTTPS_PER_HOST {
            busy = self.freed.wait(busy).unwrap_or_else(|e| e.into_inner());
        }
        *busy += 1;
        InFlight(self)
    }
}

#[cfg(feature = "ureq-tls")]
static HTTPS: LazyLock<Mutex<HashMap<Key, Arc<HttpsHost>>>> = LazyLock::new(Default::default);

/// [`request`] over HTTPS to `host:port`, the management port, as `identity`, refusing any host
/// but `pin`. Connections are kept per host and identity, and at most [`HTTPS_PER_HOST`]
/// requests to one host run at once. `Crypto` and `Rejected(HostNeedsUpdate)` mean what they
/// mean there. `Timeout`: no connection within `dial`, or no whole reply within
/// [`REQUEST_TIMEOUT`].
#[cfg(feature = "ureq-tls")]
pub fn https(
    host: &str,
    port: u16,
    identity: (&str, &str),
    pin: [u8; 32],
    dial: Duration,
    req: &Request,
) -> Result<MgmtReply> {
    let key = (host.to_string(), port, Some(pin), identity.0.to_string());
    let agent = {
        let mut hosts = HTTPS.lock().unwrap_or_else(|e| e.into_inner());
        match hosts.get(&key) {
            Some(h) => h.clone(),
            None => {
                let h = Arc::new(HttpsHost::new(identity, pin, dial)?);
                hosts.insert(key, h.clone());
                h
            }
        }
    };
    let _slot = agent.enter();
    let authority = match host.contains(':') {
        true => format!("[{host}]:{port}"),
        false => format!("{host}:{port}"),
    };
    let mut ask = ureq::http::Request::builder()
        .method(req.method)
        .uri(format!("https://{authority}{}", req.path));
    if let Some(ct) = req.content_type {
        ask = ask.header("content-type", ct);
    }
    let ask = ask
        .body(req.body)
        .map_err(|_| PunktfunkError::InvalidArg("management request"))?;
    let mut reply = agent.agent.run(ask).map_err(https_error)?;
    let status = reply.status().as_u16();
    let body = reply.body_mut().with_config().limit(MAX_REPLY as u64);
    let body = body.read_to_vec().map_err(https_error)?;
    Ok(MgmtReply { status, body })
}

/// A TLS failure ureq hands back, bare or inside an io error: `PinVerify`'s refusal is
/// `Crypto`, and alert 40 (`handshake_failure`) is a host that has no certificate for this
/// identity.
#[cfg(feature = "ureq-tls")]
fn https_error(e: ureq::Error) -> PunktfunkError {
    use rustls::{AlertDescription, CertificateError, Error::*};
    let tls = match &e {
        ureq::Error::Rustls(r) => Some(r),
        ureq::Error::Io(io) => io.get_ref().and_then(|inner| inner.downcast_ref()),
        _ => None,
    };
    match (tls, &e) {
        (Some(InvalidCertificate(CertificateError::ApplicationVerificationFailure)), _) => {
            PunktfunkError::Crypto
        }
        (Some(AlertReceived(AlertDescription::HandshakeFailure)), _) => host_needs_update(),
        (_, ureq::Error::Timeout(_)) => PunktfunkError::Timeout,
        _ => io_err(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_reply;
    #[cfg(feature = "ureq-tls")]
    use {super::Request, crate::error::PunktfunkError, std::sync::Arc, std::time::Duration};

    /// Over HTTPS the pinned host's status and body come back; any other certificate is
    /// `Crypto`, and nothing is read from it. An ML-DSA-87 identity asks for an ML-DSA-87
    /// certificate, and this host has none.
    #[cfg(feature = "ureq-tls")]
    #[test]
    fn https_reads_the_pinned_host_and_no_other() {
        use std::io::{Read as _, Write as _};
        crate::tls::install_default_provider();
        let (cert, key) = crate::quic::endpoint::generate_identity().unwrap();
        use rustls::pki_types::pem::PemObject as _;
        let leaf = rustls::pki_types::CertificateDer::from_pem_slice(cert.as_bytes()).unwrap();
        let secret = rustls::pki_types::PrivateKeyDer::from_pem_slice(key.as_bytes()).unwrap();
        let server = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![leaf], secret)
            .unwrap();
        let server = Arc::new(server);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for tcp in listener.incoming().take(3) {
                let conn = rustls::ServerConnection::new(server.clone()).unwrap();
                let mut tls = rustls::StreamOwned::new(conn, tcp.unwrap());
                // A client that refuses the certificate ends the handshake, and this read fails.
                if tls.read(&mut [0u8; 1024]).is_ok() {
                    let reply =
                        b"HTTP/1.1 201 Created\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";
                    let _ = tls.write_all(reply);
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                }
            }
        });
        let pin = crate::quic::endpoint::fingerprint_of_pem(&cert).unwrap();
        let (me, my_key) = crate::quic::endpoint::generate_identity().unwrap();
        let req = Request {
            method: "GET",
            path: "/api/v1/host",
            content_type: None,
            body: &[],
        };
        let wait = Duration::from_secs(5);
        let call = |pin| super::https("127.0.0.1", port, (&me, &my_key), pin, wait, &req);
        let (pq, pq_key) = crate::quic::endpoint::generate_identity_mldsa87().unwrap();
        let older = super::https("127.0.0.1", port, (&pq, &pq_key), pin, wait, &req);
        let why = crate::reject::RejectReason::HostNeedsUpdate;
        assert!(
            matches!(older, Err(PunktfunkError::Rejected(r, _)) if r == why),
            "{older:?}"
        );
        let reply = call(pin).unwrap();
        assert_eq!(
            (reply.status, reply.body.as_slice()),
            (201, b"ok".as_slice())
        );
        let mut wrong = pin;
        wrong[0] ^= 0xff;
        assert!(matches!(call(wrong), Err(PunktfunkError::Crypto)));
    }

    /// On the stream port a host without an ML-DSA-87 certificate reads as an older one, on the
    /// dial and while the next one waits. One that has moved shows a certificate that is not
    /// the P-256 one the caller pins.
    #[test]
    fn an_mldsa87_identity_tells_an_older_host_from_a_moved_one() {
        use crate::{error::PunktfunkError, quic::endpoint, reject::RejectReason};
        let _in_rt = super::runtime().unwrap().enter();
        let (older, older_pin) = endpoint::host_without_mldsa87();
        let (moved, [moved_pin, _]) = endpoint::two_cert_host();
        let (me, my_key) = endpoint::generate_identity_mldsa87().unwrap();
        let req = super::Request {
            method: "GET",
            path: "/api/v1/host",
            content_type: None,
            body: &[],
        };
        let call = |host: &quinn::Endpoint, pin| {
            let port = host.local_addr().unwrap().port();
            let wait = std::time::Duration::from_secs(5);
            super::request("127.0.0.1", port, (&me, &my_key), Some(pin), wait, &req)
        };
        for host in [&older, &moved] {
            let host = host.clone();
            tokio::spawn(async move {
                while let Some(incoming) = host.accept().await {
                    let _ = incoming.await;
                }
            });
        }
        for _ in 0..2 {
            let got = call(&older, older_pin);
            assert!(
                matches!(
                    got,
                    Err(PunktfunkError::Rejected(RejectReason::HostNeedsUpdate, _))
                ),
                "{got:?}"
            );
            let got = call(&moved, moved_pin);
            assert!(matches!(got, Err(PunktfunkError::Crypto)), "{got:?}");
        }
    }

    #[test]
    fn a_reply_parses_and_a_short_one_does_not() {
        let head = br#"{"s":403,"h":[]}"#;
        let mut all = (head.len() as u32).to_be_bytes().to_vec();
        all.extend_from_slice(head);
        all.extend_from_slice(b"no");
        let r = parse_reply(&all).unwrap();
        assert_eq!((r.status, r.body.as_slice()), (403, b"no".as_slice()));
        assert!(parse_reply(&all[..6]).is_none());
        assert!(parse_reply(&[0, 0]).is_none());
    }

    #[test]
    fn a_head_string_is_escaped() {
        assert_eq!(super::json_str("/a?b=\"c\\d\n"), r#""/a?b=\"c\\d\u000a""#);
    }
}
