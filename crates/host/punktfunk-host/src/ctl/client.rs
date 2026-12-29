//! Loopback client for `punktfunk-host ctl`: discovery, pinned TLS, and the
//! one place a credential is read.
//!
//! Three files, nothing from argv or the environment:
//!
//! | file | what | absent ⇒ |
//! |------|------|----------|
//! | `mgmt-endpoint` | bound port (`pf_paths::published_mgmt_port_in`) | `mgmt::DEFAULT_PORT` |
//! | `native-cert.pem` (else `cert.pem`) | the leaf — **the pin** | [`EXIT_UNREACHABLE`] |
//! | `mgmt-token` | operator bearer | [`EXIT_UNREACHABLE`] |
//!
//! Pin before token: [`PinVerify`](punktfunk_core::tls::PinVerify) with the
//! host leaf. rustls validates in the handshake; ureq writes the request only
//! after it completes, so a mismatch never serialises `Authorization`.
//! [`PinVerify::with_observed`] records the seen leaf first: a foreign
//! fingerprint is [`EXIT_PIN`] (squat/rotation); empty is [`EXIT_UNREACHABLE`].
//!
//! No `--token`, no env: `/proc/<pid>/environ` would leak it. A missing
//! `mgmt-token` is a hard error — ctl never mints. Responses are
//! [`serde_json::Value`] so `--json` echoes the server; OpenAPI pins the shape.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Distinct because scripts branch on them. [`EXIT_PIN`] is a security signal,
/// not an ordinary failure.
pub const EXIT_API: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_UNREACHABLE: i32 = 3;
pub const EXIT_PIN: i32 = 4;

/// JSON envelope version. Additive: fields may be added, never removed or retyped.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug)]
pub struct Failure {
    pub code: i32,
    pub message: String,
}

impl Failure {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Failure {
            code,
            message: message.into(),
        }
    }
    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(EXIT_USAGE, message)
    }
    pub fn unreachable(message: impl Into<String>) -> Self {
        Self::new(EXIT_UNREACHABLE, message)
    }
    pub fn api(message: impl Into<String>) -> Self {
        Self::new(EXIT_API, message)
    }
}

pub type Result<T> = std::result::Result<T, Failure>;

/// Loopback: a slow connect means nothing is listening, not a far network.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// One-shot verbs. `watch` passes `None` (long-lived by design).
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
/// A proxied answer's ceiling: library art is the largest thing a seat host serves.
pub const RAW_BODY_LIMIT: u64 = 64 << 20;
/// A seat host's answer starts within this, a tail's too: only a tail's body is untimed.
const SEAT_HEAD_TIMEOUT: Duration = Duration::from_secs(30);

/// All of `body`, refused past `limit` bytes.
pub fn read_capped(body: impl std::io::Read, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    body.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::other(format!("body over {limit} bytes")));
    }
    Ok(bytes)
}

/// A JSON or error answer, decoded, at most 10 MiB. Past that, or unreadable, it is empty.
fn body_text(resp: &mut ureq::http::Response<ureq::Body>) -> String {
    pf_update_check::body::read_capped(resp, 10 << 20)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

pub struct Client {
    agent: ureq::Agent,
    base: String,
    /// `Bearer <token>` from the 0600 file. The only place in this crate the
    /// operator credential exists outside `mgmt_token` — grep `bearer` to audit.
    bearer: String,
    /// Leaf the last handshake presented — the [`EXIT_PIN`] discriminator.
    observed: Arc<Mutex<Option<[u8; 32]>>>,
    pin: [u8; 32],
}

impl Client {
    pub fn connect(global_timeout: Option<Duration>) -> Result<Client> {
        Self::connect_in(&pf_paths::config_dir(), global_timeout)
    }

    /// [`Self::connect`] for a one-shot verb: each call ends within [`CALL_TIMEOUT`].
    pub fn one_shot() -> Result<Client> {
        Self::connect(Some(CALL_TIMEOUT))
    }

    /// Explicit config dir so pin-mismatch tests need no `PUNKTFUNK_CONFIG_DIR`
    /// (`unsafe` since edition 2024).
    pub fn connect_in(dir: &Path, global_timeout: Option<Duration>) -> Result<Client> {
        let port = pf_paths::published_mgmt_port_in(dir).unwrap_or(crate::mgmt::DEFAULT_PORT);
        Self::build(load_pin(dir)?, load_token(dir)?, port, global_timeout, None)
    }

    /// A seat host's API on `port`, pinned to its own certificate (`pin`, from the ledger); the
    /// token is the seat's, in `seat_dir`. Each answer starts within [`SEAT_HEAD_TIMEOUT`].
    pub fn seat(
        pin: [u8; 32],
        seat_dir: &Path,
        port: u16,
        global_timeout: Option<Duration>,
    ) -> Result<Client> {
        let head = Some(SEAT_HEAD_TIMEOUT);
        Self::build(pin, load_token(seat_dir)?, port, global_timeout, head)
    }

    fn build(
        pin: [u8; 32],
        token: String,
        port: u16,
        global_timeout: Option<Duration>,
        head_timeout: Option<Duration>,
    ) -> Result<Client> {
        let observed = Arc::new(Mutex::new(None));
        Ok(Client {
            agent: agent(pin, observed.clone(), global_timeout, head_timeout),
            // Always loopback: mgmt honours LOOPBACK peers only, so any other
            // address would be refused anyway.
            base: format!("https://127.0.0.1:{port}"),
            bearer: format!("Bearer {token}"),
            observed,
            pin,
        })
    }

    pub fn get(&self, path: &str) -> Result<serde_json::Value> {
        let sent = self
            .agent
            .get(self.url(path))
            .header("Authorization", &self.bearer)
            .call();
        self.finish(sent, path)
    }

    pub fn delete(&self, path: &str) -> Result<serde_json::Value> {
        let sent = self
            .agent
            .delete(self.url(path))
            .header("Authorization", &self.bearer)
            .call();
        self.finish(sent, path)
    }

    pub fn post(&self, path: &str, body: &serde_json::Value) -> Result<serde_json::Value> {
        let sent = self
            .agent
            .post(self.url(path))
            .header("Authorization", &self.bearer)
            .header("Content-Type", "application/json")
            .send(body.to_string());
        self.finish(sent, path)
    }

    /// Whole-object replace. Its one caller, `ctl display preset`, reads stored policy
    /// first or unnamed axes default.
    pub fn put(&self, path: &str, body: &serde_json::Value) -> Result<serde_json::Value> {
        let sent = self
            .agent
            .put(self.url(path))
            .header("Authorization", &self.bearer)
            .header("Content-Type", "application/json")
            .send(body.to_string());
        self.finish(sent, path)
    }

    pub fn patch(&self, path: &str, body: &serde_json::Value) -> Result<serde_json::Value> {
        let sent = self
            .agent
            .patch(self.url(path))
            .header("Authorization", &self.bearer)
            .header("Content-Type", "application/json")
            .send(body.to_string());
        self.finish(sent, path)
    }

    /// One call passed through as bytes, with the body left for the caller to read as it
    /// arrives. The answer keeps its status and content type, so a seat host's refusal reads as
    /// its own. The request carries what the call vouches for and nothing else
    /// ([`crate::seats::hosts::Forwarded::request`]).
    pub fn send(
        &self,
        call: crate::seats::hosts::Forwarded,
    ) -> Result<(u16, Option<String>, Box<dyn std::io::Read + Send>)> {
        let path = format!("/api/v1/{}", call.target);
        let req = call
            .request(self.url(&path), &self.bearer)
            .map_err(|e| Failure::usage(format!("{path}: {e}")))?;
        let resp = self
            .agent
            .run(req)
            .map_err(|e| self.transport_failure(e, &path))?;
        let status = resp.status().as_u16();
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        Ok((
            status,
            content_type,
            Box::new(resp.into_body().into_reader()),
        ))
    }

    /// Raw GET body, left unread so `watch` can consume SSE frames as they arrive.
    pub fn stream(&self, path: &str) -> Result<Box<dyn std::io::Read + Send>> {
        let resp = self
            .agent
            .get(self.url(path))
            .header("Authorization", &self.bearer)
            .call()
            .map_err(|e| self.transport_failure(e, path))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let mut resp = resp;
            let body = body_text(&mut resp);
            return Err(Failure::api(http_error(status, &body, path)));
        }
        Ok(Box::new(resp.into_body().into_reader()))
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn finish(
        &self,
        sent: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>,
        path: &str,
    ) -> Result<serde_json::Value> {
        let mut resp = sent.map_err(|e| self.transport_failure(e, path))?;
        let status = resp.status().as_u16();
        let body = body_text(&mut resp);
        if !(200..300).contains(&status) {
            return Err(Failure::api(http_error(status, &body, path)));
        }
        if body.trim().is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_str(&body)
            .map_err(|e| Failure::api(format!("{path}: the host sent JSON we can't parse ({e})")))
    }

    /// Observed-fingerprint slot separates squat ([`EXIT_PIN`]) from nobody
    /// listening ([`EXIT_UNREACHABLE`]).
    fn transport_failure(&self, e: ureq::Error, path: &str) -> Failure {
        if let Some(seen) = *self.observed.lock().unwrap() {
            if seen != self.pin {
                return Failure::new(
                    EXIT_PIN,
                    format!(
                        "certificate pin mismatch on {base} — the process answering there presented \
                         {seen}, but this host's identity is {ours}. No token was sent. Either the \
                         host regenerated its certificate (delete the stale pairing state and \
                         re-pair) or another local process is squatting the management port.",
                        base = self.base,
                        seen = hex::encode(seen),
                        ours = hex::encode(self.pin),
                    ),
                );
            }
        }
        Failure::unreachable(format!(
            "can't reach the management API at {}{path}: {e}. Is the host running \
             (`systemctl --user status punktfunk-host`)?",
            self.base
        ))
    }
}

/// Non-2xx as a human line, unwrapping the `ApiError` envelope when present.
fn http_error(status: u16, body: &str, path: &str) -> String {
    let detail = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("error")?.as_str().map(str::to_string))
        .unwrap_or_else(|| body.trim().chars().take(200).collect());
    match status {
        401 | 403 => format!(
            "{path}: the host rejected our token ({status}). The persisted `mgmt-token` and the \
             running host disagree — restart the host, or delete the file and let it re-mint."
        ),
        404 => format!("{path}: no such thing here ({status} {detail})"),
        503 => format!("{path}: {detail} ({status})"),
        _ if detail.is_empty() => format!("{path}: the host answered {status}"),
        _ => format!("{path}: {detail} ({status})"),
    }
}

/// Native identity when present, else the legacy GameStream leaf (`mgmt::run`
/// / `identity::load_or_adopt`). Same order as the tray; pinning the other
/// of the pair is [`EXIT_PIN`] on a healthy host.
fn load_pin(dir: &Path) -> Result<[u8; 32]> {
    use rustls::pki_types::pem::PemObject;
    let pem = std::fs::read(dir.join("native-cert.pem"))
        .or_else(|_| std::fs::read(dir.join("cert.pem")))
        .map_err(|_| {
            Failure::unreachable(format!(
                "no host certificate in {} (looked for native-cert.pem, then cert.pem). \
                 Without it there is nothing to pin, and ctl will not send a token unpinned. \
                 Has the host ever run on this machine?",
                dir.display()
            ))
        })?;
    let der = rustls::pki_types::CertificateDer::from_pem_slice(&pem).map_err(|e| {
        Failure::unreachable(format!(
            "the host certificate in {} is not readable as PEM ({e})",
            dir.display()
        ))
    })?;
    Ok(punktfunk_core::tls::cert_fingerprint(der.as_ref()))
}

/// The SHA-256 of each host certificate in `dir` that parses: `native-cert.pem`, then
/// `cert.pem`. The console serves one of the two, and which one can change at first start.
pub fn host_pins(dir: &Path) -> Vec<[u8; 32]> {
    use rustls::pki_types::pem::PemObject;
    ["native-cert.pem", "cert.pem"]
        .iter()
        .filter_map(|name| {
            let pem = std::fs::read(dir.join(name)).ok()?;
            let der = rustls::pki_types::CertificateDer::from_pem_slice(&pem).ok()?;
            Some(punktfunk_core::tls::cert_fingerprint(der.as_ref()))
        })
        .collect()
}

/// Loopback: the console answers at once or not at all.
const PROBE_CONNECT: Duration = Duration::from_secs(2);
const PROBE_IO: Duration = Duration::from_secs(5);
/// The echo's head and body each fit in this.
const ECHO_LIMIT: usize = 4 << 10;

/// A connection to `addr` from a port this socket bound itself, with no reuse option set. An
/// explicit bind without one owns its port; a port that `connect` picks can be shared with
/// another socket's `connect` on Linux and Windows. A peer that accepted and hung up at once
/// counts as connected: macOS reports it as a failed connect, and the peer's address tells the
/// two apart. Windows names a peer for a connect that nothing answered, so it isn't asked there.
fn probe_socket(addr: std::net::SocketAddr) -> std::io::Result<std::net::TcpStream> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    let local: std::net::SocketAddr = match addr {
        std::net::SocketAddr::V4(_) => (std::net::Ipv4Addr::LOCALHOST, 0).into(),
        std::net::SocketAddr::V6(_) => (std::net::Ipv6Addr::LOCALHOST, 0).into(),
    };
    socket.bind(&local.into())?;
    match socket.connect_timeout(&addr.into(), PROBE_CONNECT) {
        Err(_) if cfg!(target_os = "macos") && socket.peer_addr().is_ok() => {}
        connected => connected?,
    }
    Ok(socket.into())
}

/// Whether anything accepts a connection at `addr`, the console's port.
#[cfg(target_os = "linux")]
pub fn console_listens(addr: std::net::SocketAddr) -> bool {
    probe_socket(addr).is_ok()
}

/// Whether the console at `addr` is the one this host runs, before `ctl console-url` hands it a
/// ticket. It must present one of `pins`, then answer `GET /_auth/peer` over that pinned
/// connection with this connection's own address and port: a relay's answer names its own
/// socket. Nothing accepting the connection is [`EXIT_UNREACHABLE`]; every later failure is
/// [`EXIT_PIN`].
pub fn console_presents(addr: std::net::SocketAddr, pins: &[[u8; 32]]) -> Result<()> {
    let refused = |why: &str| {
        Failure::new(
            EXIT_PIN,
            format!("verify the console at {addr}: {why}, no ticket sent"),
        )
    };
    let mut sock = probe_socket(addr)
        .map_err(|e| Failure::unreachable(format!("reach the console at {addr}: {e}")))?;
    let local = sock.local_addr().map_err(|e| refused(&e.to_string()))?;
    sock.set_read_timeout(Some(PROBE_IO))
        .and_then(|()| sock.set_write_timeout(Some(PROBE_IO)))
        .map_err(|e| refused(&e.to_string()))?;
    let tls = punktfunk_core::tls::pinned_builder(punktfunk_core::tls::PinVerify::new(None))
        .map_err(|e| refused(&e.to_string()))?
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::IpAddress(addr.ip().into());
    let mut conn =
        rustls::ClientConnection::new(Arc::new(tls), name).map_err(|e| refused(&e.to_string()))?;
    while conn.is_handshaking() {
        conn.complete_io(&mut sock)
            .map_err(|e| refused(&e.to_string()))?;
    }
    let seen = conn
        .peer_certificates()
        .and_then(|chain| chain.first())
        .map(|leaf| punktfunk_core::tls::cert_fingerprint(leaf.as_ref()))
        .ok_or_else(|| refused("no certificate"))?;
    if !pins.contains(&seen) {
        let why = format!("certificate {} is not this host's", hex::encode(seen));
        return Err(refused(&why));
    }
    let mut stream = rustls::Stream::new(&mut conn, &mut sock);
    let ask = format!("GET /_auth/peer HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    std::io::Write::write_all(&mut stream, ask.as_bytes()).map_err(|e| refused(&e.to_string()))?;
    let body = read_answer(&mut std::io::BufReader::new(stream)).map_err(|e| refused(&e))?;
    #[derive(serde::Deserialize)]
    struct Echo {
        address: String,
        port: u16,
    }
    let echo: Echo = serde_json::from_slice(&body).map_err(|e| refused(&e.to_string()))?;
    let ip: std::net::IpAddr = echo.address.parse().map_err(|_| refused("no address"))?;
    if (ip.to_canonical(), echo.port) != (local.ip().to_canonical(), local.port()) {
        return Err(refused("it answers through another socket"));
    }
    Ok(())
}

/// The body of a `200` answer, framed by `Content-Length` or chunked. The head, chunk-size and
/// trailer lines share one [`ECHO_LIMIT`]; the body has its own. Nothing is read past the body,
/// so a peer that closes without `close_notify` still passes.
fn read_answer(r: &mut impl std::io::BufRead) -> std::result::Result<Vec<u8>, String> {
    let mut left = ECHO_LIMIT;
    let mut next = |r: &mut _| -> std::result::Result<String, String> {
        let (text, used) = read_line(r, left)?;
        left -= used;
        Ok(text)
    };
    let status = next(r)?;
    if status.split(' ').nth(1) != Some("200") {
        return Err(format!("it answered {status:?}"));
    }
    let (mut length, mut chunked) = (None, false);
    loop {
        let header = next(r)?;
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').ok_or("a malformed header")?;
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => length = Some(value.parse::<usize>().map_err(|_| "a bad length")?),
            "transfer-encoding" if value.eq_ignore_ascii_case("chunked") => chunked = true,
            "transfer-encoding" => return Err(format!("transfer encoding {value}")),
            _ => {}
        }
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            let size = next(r)?;
            let size = size.split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(size, 16).map_err(|_| "a bad chunk size")?;
            if size == 0 {
                while !next(r)?.is_empty() {}
                return Ok(body);
            }
            if size > ECHO_LIMIT - body.len() {
                return Err("a body past 4 KiB".into());
            }
            let start = body.len();
            body.resize(start + size, 0);
            std::io::Read::read_exact(r, &mut body[start..]).map_err(|e| e.to_string())?;
            if !read_line(r, 2)?.0.is_empty() {
                return Err("a chunk longer than its size".into());
            }
        }
    }
    match length {
        Some(n) if n <= ECHO_LIMIT => {
            body.resize(n, 0);
            std::io::Read::read_exact(r, &mut body).map_err(|e| e.to_string())?;
            Ok(body)
        }
        Some(_) => Err("a body past 4 KiB".into()),
        None => Err("no content length".into()),
    }
}

/// One line of at most `cap` bytes, without its line end, and the bytes it took.
fn read_line(
    r: &mut impl std::io::BufRead,
    cap: usize,
) -> std::result::Result<(String, usize), String> {
    let mut bytes = Vec::new();
    let mut capped = std::io::Read::take(&mut *r, cap as u64);
    std::io::BufRead::read_until(&mut capped, b'\n', &mut bytes).map_err(|e| e.to_string())?;
    if !bytes.ends_with(b"\n") {
        return Err("an answer line past its limit, or cut short".into());
    }
    let text = String::from_utf8_lossy(&bytes).trim_end().to_string();
    Ok((text, bytes.len()))
}

/// Persisted operator token. Never generates one — see the module docs.
fn load_token(dir: &Path) -> Result<String> {
    crate::mgmt_token::read_persisted(dir).ok_or_else(|| {
        Failure::unreachable(format!(
            "no management token in {} — ctl reads the one the host persists and never mints its \
             own. Start the host once (`systemctl --user start punktfunk-host`) and retry.",
            dir.join("mgmt-token").display()
        ))
    })
}

/// Pinned agent over [`punktfunk_core::tls::pinned_builder`], pin mandatory,
/// observed slot wired so a mismatch is reportable.
fn agent(
    pin: [u8; 32],
    observed: Arc<Mutex<Option<[u8; 32]>>>,
    global_timeout: Option<Duration>,
    head_timeout: Option<Duration>,
) -> ureq::Agent {
    let tls = punktfunk_core::tls::pinned_builder(punktfunk_core::tls::PinVerify::with_observed(
        Some(pin),
        observed,
    ))
    .expect("rustls default protocol versions")
    .with_no_client_auth();
    // ureq's `TlsConfig` has no hook for a custom verifier, so the agent takes
    // `ClientConfig` directly through the shared glue.
    punktfunk_core::tls::ureq_agent::agent(
        Arc::new(tls),
        ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(global_timeout)
            .timeout_send_request(head_timeout)
            .timeout_recv_response(head_timeout)
            // 4xx/5xx as responses so the `ApiError` body reaches the operator
            // instead of flattening into "status 400".
            .http_status_as_error(false)
            .max_redirects(0)
            .build(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;

    /// Port-squat: another local uid answers on the mgmt port with a valid
    /// self-signed cert that is not ours.
    ///
    /// The verb fails with [`EXIT_PIN`] (scripts must not retry into the
    /// squatter). The squatter receives zero application bytes: rustls rejects
    /// during the handshake, so ureq never serialises `Authorization`.
    #[test]
    fn a_squatter_gets_exit_4_and_not_one_byte_of_the_token() {
        punktfunk_core::tls::install_default_provider();
        let dir = std::env::temp_dir().join(format!("pf-ctl-pin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let ours = crate::identity::ephemeral().unwrap();
        let squatter = crate::identity::ephemeral().unwrap();
        let server =
            crate::https::server_config_optional_client(squatter.certs().unwrap()).unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(dir.join("native-cert.pem"), &ours.cert_pem).unwrap();
        std::fs::write(
            dir.join("mgmt-token"),
            "PUNKTFUNK_MGMT_TOKEN=s3kr1t-token\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("mgmt-endpoint"),
            format!("PUNKTFUNK_MGMT_URL=https://127.0.0.1:{port}\n"),
        )
        .unwrap();

        let seen = Arc::new(Mutex::new(Vec::<u8>::new()));
        let recorder = seen.clone();
        let squat = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("squatter accept");
            let mut conn = rustls::ServerConnection::new(server).expect("squatter tls");
            // Client sends a fatal alert instead of finishing; an error here is the pass.
            let _ = conn.complete_io(&mut sock);
            let mut plaintext = Vec::new();
            let _ = conn.reader().read_to_end(&mut plaintext);
            *recorder.lock().unwrap() = plaintext;
        });

        let err = Client::connect_in(&dir, Some(Duration::from_secs(10)))
            .and_then(|c| c.get("/api/v1/status"))
            .expect_err("a mismatched certificate must not produce a successful call");
        assert_eq!(err.code, EXIT_PIN, "wrong exit code: {}", err.message);
        assert!(
            err.message.contains("pin mismatch"),
            "the operator must be told WHICH failure this is: {}",
            err.message
        );

        squat.join().unwrap();
        let bytes = seen.lock().unwrap().clone();
        assert!(
            bytes.is_empty(),
            "the squatter read {} application bytes; the token must never leave the process \
             before the pin matches",
            bytes.len()
        );
        assert!(!String::from_utf8_lossy(&bytes).contains("s3kr1t-token"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No certificate is [`EXIT_UNREACHABLE`], never an unverified connect.
    /// The tray can afford that shape (it holds no token); ctl cannot.
    #[test]
    fn no_certificate_means_no_call_at_all() {
        let dir = std::env::temp_dir().join(format!("pf-ctl-nocert-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mgmt-token"), "PUNKTFUNK_MGMT_TOKEN=deadbeef\n").unwrap();
        // `.err()` not `expect_err`: `Client` has no `Debug` so a derived one
        // cannot print the bearer into a panic or `{:?}`.
        let err = Client::connect_in(&dir, None)
            .err()
            .expect("no cert, no connection");
        assert_eq!(err.code, EXIT_UNREACHABLE);
        assert!(err.message.contains("native-cert.pem"), "{}", err.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Certificate without token fails and leaves the directory unchanged.
    #[test]
    fn a_missing_token_is_an_error_never_a_freshly_minted_one() {
        let dir = std::env::temp_dir().join(format!("pf-ctl-notoken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ours = crate::identity::ephemeral().unwrap();
        std::fs::write(dir.join("native-cert.pem"), &ours.cert_pem).unwrap();
        let err = Client::connect_in(&dir, None)
            .err()
            .expect("no token, no connection");
        assert_eq!(err.code, EXIT_UNREACHABLE);
        assert!(!dir.join("mgmt-token").exists(), "ctl minted a token");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_error_unwraps_the_api_envelope() {
        let msg = http_error(
            400,
            r#"{"error":"grants has reserved bits set"}"#,
            "/api/v1/x",
        );
        assert!(msg.contains("grants has reserved bits set"), "{msg}");
        assert!(msg.contains("400"), "{msg}");
    }

    #[test]
    fn http_error_names_the_token_when_auth_fails() {
        let msg = http_error(401, "", "/api/v1/status");
        assert!(msg.contains("mgmt-token"), "{msg}");
    }

    #[test]
    fn exit_codes_are_distinct() {
        // Scripts branch on these; a collision merges "no host" with "squatter".
        let all = [EXIT_API, EXIT_USAGE, EXIT_UNREACHABLE, EXIT_PIN];
        let mut seen: Vec<i32> = all.to_vec();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), all.len());
        // None is 0 — a failure that exits 0 is worse than a wrong code.
        assert!(all.iter().all(|c| *c != 0));
    }

    use std::net::{SocketAddr, TcpListener, TcpStream};

    /// A console on loopback for one connection, serving `id`'s P-256 pair alone. It reads the
    /// request head, writes what `answer` makes of the peer's address, and closes without
    /// `close_notify`. The thread returns the plaintext it read.
    fn console(
        id: &crate::identity::NativeIdentity,
        answer: impl FnOnce(SocketAddr) -> String + Send + 'static,
    ) -> (SocketAddr, std::thread::JoinHandle<Vec<u8>>) {
        use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
        punktfunk_core::tls::install_default_provider();
        let cert = CertificateDer::from_pem_slice(id.cert_pem.as_bytes()).unwrap();
        let key = PrivateKeyDer::from_pem_slice(id.key_pem.as_bytes()).unwrap();
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let served = std::thread::spawn(move || {
            let (mut sock, peer) = listener.accept().unwrap();
            let mut conn = rustls::ServerConnection::new(Arc::new(config)).unwrap();
            let mut stream = rustls::Stream::new(&mut conn, &mut sock);
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                match stream.read(&mut byte) {
                    Ok(1) => head.push(byte[0]),
                    _ => return head,
                }
            }
            let _ = std::io::Write::write_all(&mut stream, answer(peer).as_bytes());
            let _ = std::io::Write::flush(&mut stream);
            head
        });
        (at, served)
    }

    /// The console's answer to `/_auth/peer`, `address` spelled as given.
    fn echo(address: &str, port: u16) -> String {
        let body = format!(r#"{{"address":"{address}","port":{port}}}"#);
        let len = body.len();
        format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {len}\r\n\r\n{body}")
    }

    fn ours() -> (crate::identity::NativeIdentity, [u8; 32]) {
        use rustls::pki_types::pem::PemObject;
        let id = crate::identity::ephemeral().unwrap();
        let der =
            rustls::pki_types::CertificateDer::from_pem_slice(id.cert_pem.as_bytes()).unwrap();
        let pin = punktfunk_core::tls::cert_fingerprint(der.as_ref());
        (id, pin)
    }

    /// The console that answers with this connection's own address passes: either spelling of
    /// an IPv4 peer, chunked or not, with no `close_notify`.
    #[test]
    fn the_console_s_own_echo_passes() {
        let (id, pin) = ours();
        for spell in ["127.0.0.1", "::ffff:127.0.0.1"] {
            let (at, served) = console(&id, move |peer| echo(spell, peer.port()));
            console_presents(at, &[[0; 32], pin]).unwrap();
            let head = String::from_utf8(served.join().unwrap()).unwrap();
            assert!(head.starts_with("GET /_auth/peer HTTP/1.1\r\n"), "{head}");
        }
        let chunked = |peer: SocketAddr| {
            let body = format!(r#"{{"address":"127.0.0.1","port":{}}}"#, peer.port());
            let (a, b) = body.split_at(10);
            let (n, m) = (a.len(), b.len());
            format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{n:x}\r\n{a}\r\n{m:x};x=1\r\n{b}\r\n0\r\n\r\n"
            )
        };
        let (at, _) = console(&id, chunked);
        console_presents(at, &[pin]).unwrap();
    }

    /// Another certificate is refused after the handshake, before one byte of the request.
    #[test]
    fn a_foreign_certificate_hears_nothing() {
        let (_, pin) = ours();
        let squatter = crate::identity::ephemeral().unwrap();
        let (at, served) = console(&squatter, |peer| echo("127.0.0.1", peer.port()));
        let err = console_presents(at, &[pin]).unwrap_err();
        assert_eq!(err.code, EXIT_PIN, "{}", err.message);
        assert!(err.message.contains("not this host's"), "{}", err.message);
        assert!(
            served.join().unwrap().is_empty(),
            "the squatter read the request"
        );
    }

    /// A relay to the real console passes the pinned handshake through, and the console names
    /// the relay's own socket: refused.
    #[test]
    fn a_relay_to_the_console_is_refused() {
        let (id, pin) = ours();
        let (console_at, _) = console(&id, |peer| echo(&peer.ip().to_string(), peer.port()));
        let relay = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = relay.local_addr().unwrap();
        std::thread::spawn(move || {
            let (inbound, _) = relay.accept().unwrap();
            let outbound = TcpStream::connect(console_at).unwrap();
            let (mut from, mut to) = (inbound.try_clone().unwrap(), outbound.try_clone().unwrap());
            std::thread::spawn(move || std::io::copy(&mut from, &mut to));
            let (mut from, mut to) = (outbound, inbound);
            let _ = std::io::copy(&mut from, &mut to);
        });
        let err = console_presents(at, &[pin]).unwrap_err();
        assert_eq!(err.code, EXIT_PIN, "{}", err.message);
        assert!(err.message.contains("another socket"), "{}", err.message);
    }

    /// A loopback port nothing listens on, for as long as the socket lives. The socket is bound
    /// and never listens, so no other test is handed the port.
    fn unheard() -> (socket2::Socket, SocketAddr) {
        use socket2::{Domain, Socket, Type};
        let held = Socket::new(Domain::IPV4, Type::STREAM, None).unwrap();
        held.bind(&SocketAddr::from(([127, 0, 0, 1], 0)).into())
            .unwrap();
        let at = held.local_addr().unwrap().as_socket().unwrap();
        (held, at)
    }

    /// Exit 3 only when nothing accepted the connection; any answer that is not a framed echo
    /// of this connection is exit 4.
    #[test]
    fn nothing_listening_is_3_and_a_bad_answer_is_4() {
        let (id, pin) = ours();
        let (_held, free) = unheard();
        assert_eq!(
            console_presents(free, &[pin]).unwrap_err().code,
            EXIT_UNREACHABLE
        );

        let hangs_up = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = hangs_up.local_addr().unwrap();
        std::thread::spawn(move || drop(hangs_up.accept()));
        assert_eq!(console_presents(at, &[pin]).unwrap_err().code, EXIT_PIN);

        let big = "x".repeat(ECHO_LIMIT + 1);
        type Answer = Box<dyn FnOnce(SocketAddr) -> String + Send>;
        let refused: [Answer; 5] = [
            Box::new(|p| {
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: 5000\r\n\r\n{}",
                    p.port()
                )
            }),
            Box::new(|p| echo("127.0.0.1", p.port()).replace("content-length", "x-length")),
            Box::new(move |_| {
                let n = big.len();
                format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{n:x}\r\n{big}\r\n0\r\n\r\n")
            }),
            Box::new(|p| echo("127.0.0.1", p.port()).replacen("200 OK", "404 Not Found", 1)),
            Box::new(|p| echo("127.0.0.1", p.port().wrapping_add(1))),
        ];
        for (n, answer) in refused.into_iter().enumerate() {
            let (at, _) = console(&id, answer);
            let err = console_presents(at, &[pin]).unwrap_err();
            assert_eq!(err.code, EXIT_PIN, "answer {n}: {}", err.message);
        }
    }

    /// A plain `connect` may take a port that another socket's `connect` picked, never the
    /// probe's: the walk holds every ephemeral port. The control proves the walk can land.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "holds every ephemeral port; run alone in the Linux container, `ulimit -n` past it"]
    fn a_connect_walk_never_lands_on_the_probe_port() {
        let first = TcpListener::bind("127.0.0.1:0").unwrap();
        let to = first.local_addr().unwrap();
        let probe = probe_socket(to).unwrap();
        let port = probe.local_addr().unwrap().port();
        assert!(
            !walk_lands_on(port),
            "a plain connect took the probe's port {port}"
        );
        drop(probe);
        let plain = TcpStream::connect(to).unwrap();
        let port = plain.local_addr().unwrap().port();
        assert!(
            walk_lands_on(port),
            "the walk never took the plain port {port}"
        );
    }

    /// A probe socket held for five minutes, its port printed as `PROBE_PORT=<n>`, for a walk run
    /// as another Windows account to aim at. `PLAIN_PORT` is a plain connect's, the control.
    #[cfg(windows)]
    #[test]
    #[ignore = "holds a probe port for a walk run by hand as another account"]
    fn hold_a_probe_port() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let to = listener.local_addr().unwrap();
        let probe = probe_socket(to).unwrap();
        let plain = TcpStream::connect(to).unwrap();
        println!("PROBE_PORT={}", probe.local_addr().unwrap().port());
        println!("PLAIN_PORT={}", plain.local_addr().unwrap().port());
        std::thread::sleep(Duration::from_secs(300));
    }

    /// Plain connects from 127.0.0.1 to a listener on 127.0.0.2, each held open, until one
    /// takes `port` or no port is left.
    #[cfg(target_os = "linux")]
    fn walk_lands_on(port: u16) -> bool {
        let target = TcpListener::bind("127.0.0.2:0").unwrap();
        let to = target.local_addr().unwrap();
        std::thread::spawn(move || target.incoming().for_each(drop));
        let mut held = Vec::new();
        for _ in 0..70_000 {
            match TcpStream::connect(to) {
                Ok(s) if s.local_addr().unwrap().port() == port => return true,
                Ok(s) => held.push(s),
                Err(e) if e.kind() == std::io::ErrorKind::AddrNotAvailable => return false,
                Err(e) => panic!("the walk stopped after {} connects: {e}", held.len()),
            }
        }
        false
    }
}
