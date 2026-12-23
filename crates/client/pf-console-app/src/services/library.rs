//! Game-library fetch from the host's management REST API: `GET
//! https://<host>:<mgmt_port>/api/v1/library`, mTLS-authenticated by this device's
//! paired identity (no bearer token — the host authorizes by client certificate).
//! The page walk, the URL and the default port are `pf_client_core::library`'s; the TLS config,
//! the pin check and the ureq transport are core's (`punktfunk_core::tls`). What stays here is
//! the console's own: its error classes, its budgets and its cover fetch.
use std::sync::Arc;

pub use crate::core::model::GameEntry;
pub use pf_client_core::library::{base_url, DEFAULT_MGMT_PORT};

/// Errors surfaced to the UI so it can explain what to do next.
///
/// [`Unreachable`](Self::Unreachable) is the only variant that means the host never answered,
/// so it is the only one Wake-on-LAN can help with — everything below it is a host that is
/// demonstrably up. Keeping them apart is what stops a cut reply or an unreadable identity
/// telling the user their PC is asleep.
///
/// Each carries the operator-side cause for the log (`{e:?}`); `Display` is the user register
/// and stays one short sentence, because these land on a status line and a modal body.
#[derive(Debug)]
pub enum LibraryError {
    /// The host rejected our certificate — this device isn't on its paired list.
    NotPaired,
    /// The host's certificate didn't hash to the pinned fingerprint.
    PinMismatch,
    Http(u16),
    /// Nothing answered: a refused connection, no route, or the connect budget spent.
    Unreachable(String),
    /// Connected, then the whole-request budget ran out. The host is up and too slow, or
    /// busy building the answer.
    Timeout(String),
    /// The host answered and the answer didn't survive: a cut body, malformed HTTP, or JSON
    /// this build can't read.
    BadReply(String),
    /// The socket opened and TLS failed. Not [`PinMismatch`](Self::PinMismatch), which is the
    /// pin check specifically.
    Tls(String),
    /// This device's own certificate, key or TLS setup wouldn't load. Says nothing about the
    /// host at all.
    Identity(String),
}

impl std::fmt::Display for LibraryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use pf_l10n::console as m;
        match self {
            Self::NotPaired => f.write_str(m::console_lib_not_paired()),
            Self::PinMismatch => f.write_str(pf_l10n::client::dial_fingerprint_changed()),
            Self::Http(code) => f.write_str(&m::console_lib_http(code)),
            Self::Unreachable(_) => f.write_str(m::console_lib_unreachable()),
            Self::Timeout(_) => f.write_str(m::console_lib_timeout()),
            Self::BadReply(_) => f.write_str(m::console_lib_bad_reply()),
            Self::Tls(_) => f.write_str(m::console_lib_tls()),
            Self::Identity(_) => f.write_str(m::console_lib_identity()),
        }
    }
}

impl LibraryError {
    /// The sentence as the tail of another: `Couldn't load the profiles — the host isn't answering`.
    pub fn phrase(&self) -> String {
        phrase(&self.to_string())
    }
}

/// A sentence as the tail of another: lowercase first letter, no closing period.
pub(crate) fn phrase(line: &str) -> String {
    let line = line.strip_suffix('.').unwrap_or(line);
    let mut chars = line.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_lowercase().chain(chars).collect())
}

/// Builds mTLS `ureq::Agent` reusable across requests (avoids repeated TLS handshakes).
/// The console service builds one per host, outside its per-game art loop.
pub fn agent(
    identity: &(String, String),
    pin: Option<[u8; 32]>,
) -> Result<ureq::Agent, LibraryError> {
    agent_within(identity, pin, crate::services::budget::REQUEST)
}

/// [`agent`] with an explicit whole-request budget, for the one caller that cannot wait the
/// default: the exit action, which the process blocks on while quitting.
///
/// The host is held to `pin`, and `identity` is presented
/// ([`punktfunk_core::tls::client_auth_config`]): an ML-DSA-87 identity offers the host only
/// ML-DSA-87, so the host answers with its ML-DSA-87 certificate. Callers pick both by
/// [`crate::services::store::mgmt_certs`].
pub fn agent_within(
    identity: &(String, String),
    pin: Option<[u8; 32]>,
    budget: std::time::Duration,
) -> Result<ureq::Agent, LibraryError> {
    let verify = punktfunk_core::tls::PinVerify::new(pin);
    // This device's own PEMs or crypto setup, not the host's: nothing is dialled yet.
    let cfg = punktfunk_core::tls::client_auth_config(verify, (&identity.0, &identity.1))
        .map_err(|e| LibraryError::Identity(format!("client auth: {e}")))?;
    let config = ureq::Agent::config_builder()
        // Connect is capped by the whole budget too: a 5 s connect inside a 200 ms request is
        // just a slower way to hit the same wall.
        .timeout_connect(Some(budget.min(crate::services::budget::PROBE)))
        .timeout_global(Some(budget))
        .build();
    // ureq's TlsConfig has no hook for a custom verifier, so the config above (with `PinVerify`
    // installed) goes through core's transport instead.
    Ok(punktfunk_core::tls::ureq_agent::agent(
        Arc::new(cfg),
        config,
    ))
}

/// One JSON GET on the management lane under an explicit whole-request `budget`, errors
/// pre-classified for the UI (401/403→NotPaired, a pin mismatch→PinMismatch, everything else
/// by status). Every mgmt read goes through here, so the classification and the "couldn't
/// read/parse" wording are stated once.
pub fn get_json<T: serde::de::DeserializeOwned>(
    addr: &str,
    mgmt_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
    path: &str,
    budget: std::time::Duration,
) -> Result<T, LibraryError> {
    let agent = agent_within(identity, pin, budget)?;
    let url = format!("{}{path}", base_url(addr, mgmt_port));
    read_json(agent.get(url.as_str()).call())
}

/// One answer, decoded, with its failure sorted for the UI.
fn read_json<T: serde::de::DeserializeOwned>(
    answer: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<T, LibraryError> {
    decode(&read_body(answer)?)
}

/// One answer's body, with its failure sorted for the UI.
fn read_body(
    answer: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<String, LibraryError> {
    answer
        .map_err(classify)?
        .body_mut()
        .read_to_string()
        .map_err(|e| LibraryError::BadReply(format!("read body: {e}")))
}

fn decode<T: serde::de::DeserializeOwned>(body: &str) -> Result<T, LibraryError> {
    serde_json::from_str(body).map_err(|e| LibraryError::BadReply(format!("bad JSON: {e}")))
}

/// The host's library on one connection, `budget` bounding each page ([`walk_catalog`]).
/// Blocking: [`load_games_async`] runs it off the menu thread.
pub fn fetch_games(
    addr: &str,
    mgmt_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
    budget: std::time::Duration,
) -> Result<Vec<GameEntry>, LibraryError> {
    use pf_client_core::library::PAGE_LIMIT;
    let agent = agent_within(identity, pin, budget)?;
    let base = base_url(addr, mgmt_port);
    walk_catalog(
        |cursor| {
            let page = agent
                .get(format!("{base}/api/v1/library/page"))
                .query("limit", PAGE_LIMIT.to_string());
            read_body(match cursor {
                Some(c) => page.query("cursor", c).call(),
                None => page.call(),
            })
        },
        || read_body(agent.get(format!("{base}/api/v1/library")).call()),
    )
}

/// The catalog by the client core's page walk ([`pf_client_core::library::walk_pages`]): `page`
/// answers the body of `GET /api/v1/library/page` after a cursor. A host older than that route
/// refuses it on this lane, so `whole` answers `GET /api/v1/library` instead.
fn walk_catalog(
    page: impl FnMut(Option<&str>) -> Result<String, LibraryError>,
    whole: impl FnOnce() -> Result<String, LibraryError>,
) -> Result<Vec<GameEntry>, LibraryError> {
    match pf_client_core::library::walk_pages(page, LibraryError::BadReply) {
        Err(LibraryError::NotPaired | LibraryError::Http(404)) => decode(&whole()?),
        walked => walked,
    }
}

/// One `fetch_games` result with `host/port/mgmt_port` (so `drain_games` can start art loading).
pub struct GamesLoaded {
    pub host: String,
    pub port: u16,
    pub mgmt_port: u16,
    /// The identity and pin the list was fetched under, so the covers that follow it go out on
    /// the same ones.
    pub identity: (String, String),
    pub fingerprint: Option<[u8; 32]>,
    pub result: Result<Vec<GameEntry>, LibraryError>,
}

/// Spawns background thread to run `fetch_games` under `budget` (avoids UI freeze from network
/// blocking). Safe to switch hosts before finish: receiver drop causes thread's send to fail.
pub fn load_games_async(
    host: String,
    port: u16,
    mgmt_port: u16,
    identity: (String, String),
    fingerprint: Option<[u8; 32]>,
    budget: std::time::Duration,
) -> std::sync::mpsc::Receiver<GamesLoaded> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("pf-library".into())
        .spawn(move || {
            let result = fetch_games(&host, mgmt_port, &identity, fingerprint, budget);
            let _ = tx.send(GamesLoaded {
                host,
                port,
                mgmt_port,
                identity,
                fingerprint,
                result,
            });
        })
        .expect("spawn library-fetch thread");
    rx
}

/// Content types this build can decode. CDNs ignoring this header (Steam) send WebP, caught
/// from the header before body downloads. `q=0.1` on wildcard keeps hosts that ignore headers working.
const ART_ACCEPT: &str = "image/jpeg,image/png,image/*;q=0.1";

/// One cover's raw bytes (JPEG/PNG, undecoded) from `art_path`, one of `GameEntry::art`'s
/// fields: a full `http(s)` URL goes out on public trust, a host-relative path on the pinned
/// `agent`, and anything else is refused. The caller's agent saves an mTLS handshake per
/// cover; `art.rs` decodes.
pub fn fetch_art(
    agent: &ureq::Agent,
    addr: &str,
    mgmt_port: u16,
    art_path: &str,
) -> Result<Vec<u8>, LibraryError> {
    // Some hosts hand back a full external URL (e.g. a SteamGridDB CDN link) instead
    // of a host-relative path — that can't go through the pinned agent (wrong CA,
    // and prefixing it with base_url would double up the authority).
    if art_path.starts_with("http://") || art_path.starts_with("https://") {
        return fetch_external_art(art_path);
    }
    // Appended to the base URL, so anything but a path would re-point it: `@other.host/…`
    // turns the host's address into userinfo.
    if !art_path.starts_with('/') {
        return Err(LibraryError::BadReply(format!(
            "art path {art_path:?} is not host-relative"
        )));
    }
    let url = format!("{}{art_path}", base_url(addr, mgmt_port));
    match agent.get(url.as_str()).header("Accept", ART_ACCEPT).call() {
        Ok(mut resp) => read_art_body(&mut resp, art_path),
        Err(e) => Err(classify(e)),
    }
}

/// The response body, unless `Content-Type` says this build cannot decode it.
///
/// Header arrives before body, so early rejection saves downloads from CDNs that ignore
/// [`ART_ACCEPT`] (e.g. Steam's 8.7 MB covers). Type-less bodies are read; the bytes will tell.
fn read_art_body(
    resp: &mut ureq::http::Response<ureq::Body>,
    what: &str,
) -> Result<Vec<u8>, LibraryError> {
    let kind = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or(v).trim().to_ascii_lowercase());
    if let Some(kind) = kind {
        if kind.starts_with("image/") && !matches!(kind.as_str(), "image/jpeg" | "image/png") {
            tracing::debug!(
                "art: {what} offered {kind} — not fetching a format this build cannot decode"
            );
            return Err(LibraryError::BadReply(format!(
                "undecodable art type {kind}"
            )));
        }
    }
    resp.body_mut()
        .read_to_vec()
        .map_err(|e| LibraryError::BadReply(format!("read art body: {e}")))
}

/// Fetches art from a full external URL with the system's default CA trust (no
/// client cert) — the host's pinned `agent` would reject this CA.
fn fetch_external_art(url: &str) -> Result<Vec<u8>, LibraryError> {
    // Public CA trust only: never share the host's pinned identity with a CDN.
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_connect(Some(crate::services::budget::PROBE))
            .timeout_global(Some(crate::services::budget::REQUEST))
            .build()
            .into()
    });
    match agent.get(url).header("Accept", ART_ACCEPT).call() {
        Ok(mut resp) => read_art_body(&mut resp, url),
        Err(e) => Err(classify(e)),
    }
}

/// Sorts one transport failure into "the host never answered" and the several ways a host that
/// *did* answer can still fail us. The split is what the Wake dialog and the reachability dot
/// key off, so a wrong bucket here tells the user to go and switch their PC on.
pub fn classify(e: ureq::Error) -> LibraryError {
    match e {
        ureq::Error::StatusCode(401 | 403) => LibraryError::NotPaired,
        ureq::Error::StatusCode(code) => LibraryError::Http(code),
        ureq::Error::Rustls(e) => classify_tls(&e),
        // Where a handshake failure actually arrives on the pinned lane: core's transport
        // (`tls::ureq_agent`) runs the handshake lazily inside its first write or read
        // (`rustls::StreamOwned`), which hands the error back inside an `io::Error(InvalidData)`
        // that ureq files under `Io`. Unwrapped here, or a changed certificate reads as down.
        ureq::Error::Io(io) => match io
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        {
            Some(tls) => classify_tls(tls),
            None => LibraryError::Unreachable(ureq::Error::Io(io).to_string()),
        },
        ureq::Error::Tls(what) => LibraryError::Tls(what.to_string()),
        // Connect carries its own (shorter) budget, so it is what expires when nothing is
        // listening; any later timeout means the connection came up and the host went quiet.
        ureq::Error::Timeout(t @ (ureq::Timeout::Connect | ureq::Timeout::Resolve)) => {
            LibraryError::Unreachable(format!("timeout: {t:?}"))
        }
        ureq::Error::Timeout(t) => LibraryError::Timeout(format!("timeout: {t:?}")),
        // Malformed HTTP is still a reply.
        ureq::Error::Protocol(e) => LibraryError::BadReply(e.to_string()),
        other => LibraryError::Unreachable(other.to_string()),
    }
}

/// A rustls failure, however ureq delivered it. TLS runs on an open socket, so the host is up
/// whatever the handshake decided.
fn classify_tls(e: &rustls::Error) -> LibraryError {
    match e {
        // The one rejection `punktfunk_core::tls::PinVerify` raises on a mismatch.
        rustls::Error::InvalidCertificate(
            rustls::CertificateError::ApplicationVerificationFailure,
        ) => LibraryError::PinMismatch,
        other => LibraryError::Tls(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::budget;
    use crate::services::test_host::{json, reply, TestHost};
    use punktfunk_core::quic::endpoint::generate_identity;
    use std::time::Duration;

    /// The sentence for each failure comes from `pf-l10n`, not a literal.
    #[test]
    fn every_failure_reads_the_language() {
        let all = [
            LibraryError::NotPaired,
            LibraryError::PinMismatch,
            LibraryError::Http(500),
            LibraryError::Unreachable(String::new()),
            LibraryError::Timeout(String::new()),
            LibraryError::BadReply(String::new()),
            LibraryError::Tls(String::new()),
            LibraryError::Identity(String::new()),
        ];
        pf_l10n::with_language("en-XA", || {
            for e in &all {
                assert!(e.to_string().starts_with('['), "{e:?}");
            }
        });
    }

    /// Checks the rule on a literal: a message's wording belongs to the catalog.
    #[test]
    fn a_phrase_reads_as_the_tail_of_a_sentence() {
        assert_eq!(
            phrase("The host isn't answering."),
            "the host isn't answering"
        );
        let said = LibraryError::PinMismatch.phrase();
        assert!(
            !said.ends_with('.') && said.starts_with(char::is_lowercase),
            "{said}"
        );
    }

    fn page(ids: &[&str], next: Option<&str>) -> Result<String, LibraryError> {
        let items: Vec<_> = ids.iter().map(|id| game(id)).collect();
        let body =
            serde_json::json!({"items": items, "next_cursor": next, "total": 4, "platforms": []});
        Ok(body.to_string())
    }

    fn game(id: &str) -> serde_json::Value {
        serde_json::json!({"id": id, "title": id, "store": "custom", "hidden": false})
    }

    fn ids(games: &[GameEntry]) -> Vec<&str> {
        games.iter().map(|g| g.id.as_str()).collect()
    }

    fn no_whole() -> Result<String, LibraryError> {
        panic!("a host with the paged route is not asked for the whole library")
    }

    #[test]
    fn a_walk_follows_the_cursor_to_the_last_page() {
        let mut asked = Vec::new();
        let page = |cursor: Option<&str>| {
            asked.push(cursor.map(str::to_string));
            match cursor {
                None => page(&["a", "b"], Some("c1")),
                Some("c1") => page(&["c"], Some("c2")),
                _ => page(&["d"], None),
            }
        };
        let games = walk_catalog(page, no_whole).expect("the walk ends");
        assert_eq!(ids(&games), ["a", "b", "c", "d"]);
        assert_eq!(asked, [None, Some("c1".into()), Some("c2".into())]);
    }

    /// A host older than the paged route refuses it on the paired lane or does not know it; the
    /// whole library answers. Any other refusal stands.
    #[test]
    fn a_host_without_the_paged_route_answers_whole() {
        let whole = || Ok(serde_json::json!([game("a"), game("b")]).to_string());
        for refused in [LibraryError::NotPaired, LibraryError::Http(404)] {
            let mut refusal = Some(refused);
            let games = walk_catalog(|_| Err(refusal.take().expect("one page asked")), whole);
            assert_eq!(ids(&games.expect("the whole library")), ["a", "b"]);
        }
        let failed = walk_catalog(|_| Err(LibraryError::Http(500)), no_whole);
        assert!(matches!(failed, Err(LibraryError::Http(500))));
    }

    /// A pin mismatch is told apart from an unreachable host however ureq delivers it — typed,
    /// or wrapped in the `io::Error` the pinned transport's lazy handshake actually produces.
    #[test]
    fn a_pin_mismatch_is_not_an_unreachable_host() {
        let mismatch = || {
            rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            )
        };
        assert!(matches!(
            classify(ureq::Error::Rustls(mismatch())),
            LibraryError::PinMismatch
        ));
        let wrapped = std::io::Error::new(std::io::ErrorKind::InvalidData, mismatch());
        assert!(matches!(
            classify(ureq::Error::Io(wrapped)),
            LibraryError::PinMismatch
        ));
        let other_tls =
            std::io::Error::new(std::io::ErrorKind::InvalidData, rustls::Error::DecryptError);
        assert!(matches!(
            classify(ureq::Error::Io(other_tls)),
            LibraryError::Tls(_)
        ));
        let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        assert!(matches!(
            classify(ureq::Error::Io(refused)),
            LibraryError::Unreachable(_)
        ));
    }

    #[test]
    fn a_failed_page_fails_the_walk() {
        let page = |cursor: Option<&str>| match cursor {
            None => page(&["a"], Some("c1")),
            Some(_) => Err(LibraryError::Http(500)),
        };
        assert!(matches!(
            walk_catalog(page, no_whole),
            Err(LibraryError::Http(500))
        ));
        let garbled = walk_catalog(|_| Ok("{".into()), no_whole);
        assert!(
            matches!(garbled, Err(LibraryError::BadReply(_))),
            "a page that does not decode"
        );
    }

    /// The pinned host answers through core's TLS agent, and a host under another certificate
    /// reads as a changed pin, never as a host that is down.
    #[test]
    fn a_changed_host_certificate_reads_as_a_changed_pin() {
        let me = generate_identity().expect("this device's identity");
        let host = TestHost::start(|_| json(200, "{}"));
        let (port, pin) = (host.port, host.pin);
        let budget = crate::services::budget::REQUEST;
        let get =
            |pin| get_json::<serde_json::Value>("127.0.0.1", port, &me, Some(pin), "/", budget);
        assert_eq!(
            get(pin).expect("the pinned host answers"),
            serde_json::json!({})
        );
        let mut other = pin;
        other[0] ^= 0xff;
        assert!(matches!(get(other), Err(LibraryError::PinMismatch)));
    }

    /// A path is appended to the host's base URL, so anything but a path would point it at
    /// another host: `@host.invalid/x.png` makes the host's address userinfo.
    #[test]
    fn a_cover_path_that_is_not_host_relative_is_refused() {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(2)))
            .build()
            .into();
        for path in ["@host.invalid/x.png", "x.png", ".host.invalid/x.png"] {
            let fetched = fetch_art(&agent, "10.0.0.2", DEFAULT_MGMT_PORT, path);
            assert!(
                matches!(fetched, Err(LibraryError::BadReply(_))),
                "{path}: {fetched:?}"
            );
        }
    }

    /// Every kind of failure ureq hands back, and the kind the console tells the player.
    #[test]
    fn each_transport_failure_has_its_kind() {
        use rustls::{CertificateError, Error as Rustls};
        use std::io::{Error as Io, ErrorKind};
        use ureq::{Error, Timeout};
        let io = |kind: ErrorKind| Error::Io(Io::from(kind));
        let handshake = |e: Rustls| Error::Io(Io::new(ErrorKind::InvalidData, e));
        let changed =
            || Rustls::InvalidCertificate(CertificateError::ApplicationVerificationFailure);
        let kind = |e: Error| match classify(e) {
            LibraryError::NotPaired => "not paired".to_string(),
            LibraryError::PinMismatch => "pin mismatch".into(),
            LibraryError::Http(code) => format!("http {code}"),
            LibraryError::Unreachable(_) => "unreachable".into(),
            LibraryError::Timeout(_) => "timeout".into(),
            LibraryError::BadReply(_) => "bad reply".into(),
            LibraryError::Tls(_) => "tls".into(),
            LibraryError::Identity(_) => "identity".into(),
        };
        let expired = Rustls::InvalidCertificate(CertificateError::Expired);
        let no_scheme = ureq::http::Uri::builder()
            .path_and_query("/x")
            .scheme("https");
        let table = [
            (Error::StatusCode(401), "not paired"),
            (Error::StatusCode(403), "not paired"),
            (Error::StatusCode(404), "http 404"),
            (Error::StatusCode(500), "http 500"),
            (Error::Rustls(changed()), "pin mismatch"),
            (handshake(changed()), "pin mismatch"),
            (Error::Rustls(Rustls::DecryptError), "tls"),
            (handshake(Rustls::DecryptError), "tls"),
            (handshake(expired), "tls"),
            (Error::Tls("no server name"), "tls"),
            (io(ErrorKind::ConnectionRefused), "unreachable"),
            (io(ErrorKind::ConnectionReset), "unreachable"),
            (io(ErrorKind::UnexpectedEof), "unreachable"),
            (Error::Timeout(Timeout::Resolve), "unreachable"),
            (Error::Timeout(Timeout::Connect), "unreachable"),
            (Error::Timeout(Timeout::Global), "timeout"),
            (Error::Timeout(Timeout::PerCall), "timeout"),
            (Error::Timeout(Timeout::SendRequest), "timeout"),
            (Error::Timeout(Timeout::SendBody), "timeout"),
            (Error::Timeout(Timeout::RecvResponse), "timeout"),
            (Error::Timeout(Timeout::RecvBody), "timeout"),
            (Error::Http(no_scheme.build().unwrap_err()), "unreachable"),
            (Error::HostNotFound, "unreachable"),
            (Error::ConnectionFailed, "unreachable"),
            (Error::BadUri("x".into()), "unreachable"),
            (Error::RedirectFailed, "unreachable"),
            (Error::TooManyRedirects, "unreachable"),
            (Error::BodyExceedsLimit(1), "unreachable"),
            (Error::LargeResponseHeader(2, 1), "unreachable"),
            (Error::TlsRequired, "unreachable"),
        ];
        for (error, want) in table {
            let said = format!("{error:?}");
            assert_eq!(kind(error), want, "{said}");
        }
    }

    /// The limits a console sets: 9 s for a whole request, 3 s of it to connect, and 200 ms for
    /// the action sent as the app quits, its connect included.
    #[test]
    fn a_request_has_its_budget() {
        assert_eq!(budget::REQUEST, Duration::from_secs(9));
        assert_eq!(budget::PROBE, Duration::from_secs(3));
        assert_eq!(budget::EXIT_ACTION, Duration::from_millis(200));
        punktfunk_core::tls::install_default_provider();
        let me = generate_identity().expect("this device's identity");
        let limits = |agent: Result<ureq::Agent, LibraryError>| {
            let set = agent.expect("an agent").config().timeouts();
            (set.global, set.connect)
        };
        let whole = limits(agent(&me, Some([7; 32])));
        assert_eq!(whole, (Some(budget::REQUEST), Some(budget::PROBE)));
        let quitting = limits(agent_within(&me, Some([7; 32]), budget::EXIT_ACTION));
        let short = Some(budget::EXIT_ACTION);
        assert_eq!(quitting, (short, short));
    }

    /// The largest cover a console reads.
    const COVER_CAP: usize = 10 * 1024 * 1024;

    /// What a cover that `answer` serves reads as: from the host, then from a public address.
    fn covers(answer: impl Fn() -> Vec<u8> + Clone + Send + 'static) -> [CoverRead; 2] {
        let me = generate_identity().expect("this device's identity");
        let own = answer.clone();
        let (host, cdn) = (
            TestHost::start(move |_| own()),
            TestHost::public(move |_| answer()),
        );
        let agent = agent(&me, Some(host.pin)).expect("an agent");
        let public = format!("http://127.0.0.1:{}/cover", cdn.port);
        ["/cover", &public].map(|path| fetch_art(&agent, "127.0.0.1", host.port, path))
    }

    type CoverRead = Result<Vec<u8>, LibraryError>;

    /// A cover is read whole up to 10 MiB. One byte more is refused, never cut short.
    #[test]
    fn a_cover_is_read_up_to_its_cap() {
        let whole = covers(|| reply(200, "image/png", vec![b'x'; COVER_CAP]));
        for cover in whole {
            assert_eq!(cover.expect("a cover at the cap").len(), COVER_CAP);
        }
        for cover in covers(|| reply(200, "image/png", vec![b'x'; COVER_CAP + 1])) {
            assert!(past_the_cap(&cover));
        }
    }

    /// The cap counts what a compressed cover inflates to.
    #[test]
    fn a_compressed_cover_is_capped_as_it_inflates() {
        let deflated = miniz_oxide::deflate::compress_to_vec(&vec![0; COVER_CAP + 1], 6);
        assert!(deflated.len() < COVER_CAP / 100);
        let mut gzip = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
        gzip.extend_from_slice(&deflated);
        let head = "HTTP/1.1 200 OK\r\ncontent-encoding: gzip\r\nconnection: close\r\n";
        let length = format!("content-length: {}\r\n\r\n", gzip.len());
        let answer = [head.as_bytes(), length.as_bytes(), &gzip].concat();
        for cover in covers(move || answer.clone()) {
            assert!(past_the_cap(&cover));
        }
    }

    fn past_the_cap(cover: &CoverRead) -> bool {
        let cause = ureq::Error::BodyExceedsLimit(COVER_CAP as u64).to_string();
        matches!(cover, Err(LibraryError::BadReply(why)) if why.contains(&cause))
    }

    /// A cover arrives as sent. An image type this build can't decode is refused by its header;
    /// any other type is read, and its bytes will tell.
    #[test]
    fn a_cover_this_build_cannot_decode_is_refused_by_its_type() {
        for kind in ["image/jpeg", "Image/PNG; q=1", "application/octet-stream"] {
            for cover in covers(move || reply(200, kind, "bytes")) {
                assert_eq!(cover.expect(kind), b"bytes");
            }
        }
        for cover in covers(|| reply(200, "image/webp", "bytes")) {
            assert!(matches!(cover, Err(LibraryError::BadReply(_))));
        }
        for cover in covers(|| reply(404, "image/png", "bytes")) {
            assert!(matches!(cover, Err(LibraryError::Http(404))));
        }
    }
}
