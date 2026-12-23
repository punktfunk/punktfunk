//! The console's side of a host's management API, whose requests are `pf_client_core::library`'s:
//! the terms a console calls a host on, the sentence it shows for each failure, the thread that
//! loads the game library, and the fetch of a cover on a public address.
use pf_client_core::library::{agent_within, fetch_host_art, HostApi};

use crate::services::budget;

pub use crate::core::model::GameEntry;
pub use pf_client_core::library::{base_url, classify, LibraryError, DEFAULT_MGMT_PORT};

/// What the player reads for a failed management call: one short sentence, since it lands on a
/// status line and a modal body. The cause inside `e` is the log's (`{e:?}`).
///
/// Only the sentence for [`LibraryError::Unreachable`] may say that the host is down: behind
/// every other kind is a host that is up, or this device's own fault.
pub fn sentence(e: &LibraryError) -> String {
    use pf_l10n::console as m;
    match e {
        LibraryError::NotPaired => m::console_lib_not_paired().into(),
        LibraryError::PinMismatch => pf_l10n::client::dial_fingerprint_changed().into(),
        LibraryError::Http(code) => m::console_lib_http(code),
        LibraryError::Unreachable(_) => m::console_lib_unreachable().into(),
        LibraryError::Timeout(_) => m::console_lib_timeout().into(),
        LibraryError::BadReply(_) => m::console_lib_bad_reply().into(),
        LibraryError::Tls(_) => m::console_lib_tls().into(),
        LibraryError::Identity(_) => m::console_lib_identity().into(),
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

/// The longest answer a console reads, in decoded bytes. A cover from a public address has the
/// same cap: it is where ureq stops by default.
const BODY_CAP: u64 = 10 * 1024 * 1024;

/// A paired host's management API as a console calls it. `identity` and `pin` are the pair
/// [`crate::services::store::mgmt_certs`] picks. No stream port: a console calls over HTTPS alone.
pub fn host_api(addr: &str, mgmt_port: u16, identity: &(String, String), pin: [u8; 32]) -> HostApi {
    HostApi {
        body_cap: BODY_CAP,
        ..HostApi::new(addr, mgmt_port, 0, identity, Some(pin))
    }
}

/// The agent of a management call, within [`budget::REQUEST`].
pub fn agent(identity: &(String, String), pin: [u8; 32]) -> Result<ureq::Agent, LibraryError> {
    agent_within(identity, pin, budget::limits(budget::REQUEST))
}

/// One JSON GET on the management lane under an explicit whole-request budget `whole`, errors
/// pre-classified for the UI (401/403→NotPaired, a pin mismatch→PinMismatch, everything else
/// by status). Every mgmt read goes through here, so the classification and the "couldn't
/// read/parse" wording are stated once.
pub fn get_json<T: serde::de::DeserializeOwned>(
    addr: &str,
    mgmt_port: u16,
    identity: &(String, String),
    pin: [u8; 32],
    path: &str,
    whole: std::time::Duration,
) -> Result<T, LibraryError> {
    let agent = agent_within(identity, pin, budget::limits(whole))?;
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

/// One host's library as [`load_games_async`] read it, with what its covers are fetched by.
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

/// Reads the host's library on a thread of its own, each request within `whole`. Dropping the
/// receiver drops the answer.
pub fn load_games_async(
    host: String,
    port: u16,
    mgmt_port: u16,
    identity: (String, String),
    pin: [u8; 32],
    whole: std::time::Duration,
) -> std::sync::mpsc::Receiver<GamesLoaded> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("pf-library".into())
        .spawn(move || {
            let api = host_api(&host, mgmt_port, &identity, pin);
            let result = agent_within(&identity, pin, budget::limits(whole))
                .and_then(|https| api.fetch_catalog(&https, None))
                .map(|(games, ..)| games);
            let _ = tx.send(GamesLoaded {
                host,
                port,
                mgmt_port,
                identity,
                fingerprint: Some(pin),
                result,
            });
        })
        .expect("spawn library-fetch thread");
    rx
}

/// The image types this build decodes.
pub(crate) const IMAGE_TYPES: [&str; 2] = ["image/jpeg", "image/png"];

/// [`IMAGE_TYPES`] as a public server is asked for them. `q=0.1` keeps a server that has neither
/// from refusing the request.
const ART_ACCEPT: &str = "image/jpeg,image/png,image/*;q=0.1";

/// One cover's raw bytes (JPEG/PNG, undecoded) from `art_path`, one of `GameEntry::art`'s
/// fields: a full `http(s)` URL is fetched there ([`fetch_public_art`]), a host-relative path
/// from `api`'s host on `https`, and anything else is refused. The caller keeps `https` from
/// cover to cover, so a shelf costs one TLS handshake.
pub fn fetch_art(
    api: &HostApi,
    https: &ureq::Agent,
    art_path: &str,
) -> Result<Vec<u8>, LibraryError> {
    if art_path.starts_with("http://") || art_path.starts_with("https://") {
        return fetch_public_art(art_path);
    }
    fetch_host_art(api, https, art_path, &IMAGE_TYPES)
}

/// A cover on a public address, under the public CAs. The request never carries this console's
/// certificate. A type this build can't decode is refused by its header: Steam's CDN sends WebP
/// whatever it is asked for, up to 8.7 MB of it.
fn fetch_public_art(url: &str) -> Result<Vec<u8>, LibraryError> {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_connect(Some(budget::PROBE))
            .timeout_global(Some(budget::REQUEST))
            .build()
            .into()
    });
    let mut answer = (agent.get(url).header("Accept", ART_ACCEPT).call()).map_err(classify)?;
    let kind = answer.headers().get("content-type");
    let kind = kind
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or(v).trim().to_ascii_lowercase());
    // A body with no type is read: its bytes will tell.
    if let Some(kind) =
        kind.filter(|k| k.starts_with("image/") && !IMAGE_TYPES.contains(&k.as_str()))
    {
        let why = format!("undecodable art type {kind}");
        return Err(LibraryError::BadReply(why));
    }
    (answer.body_mut().read_to_vec())
        .map_err(|e| LibraryError::BadReply(format!("read art body: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::test_host::{json, reply, Asked, TestHost};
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
                assert!(sentence(e).starts_with('['), "{e:?}");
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
        let said = phrase(&sentence(&LibraryError::PinMismatch));
        assert!(
            !said.ends_with('.') && said.starts_with(char::is_lowercase),
            "{said}"
        );
    }

    fn page(ids: &[&str], next: Option<&str>) -> Vec<u8> {
        let items: Vec<_> = ids.iter().map(|id| game(id)).collect();
        let body =
            serde_json::json!({"items": items, "next_cursor": next, "total": 4, "platforms": []});
        json(200, body)
    }

    fn game(id: &str) -> serde_json::Value {
        serde_json::json!({"id": id, "title": id, "store": "custom", "hidden": false})
    }

    fn ids(games: &[GameEntry]) -> Vec<&str> {
        games.iter().map(|g| g.id.as_str()).collect()
    }

    /// The library a console reads from a host that answers with `answer`, and what it asked for.
    fn library_of(
        answer: impl Fn(&Asked) -> Vec<u8> + Send + 'static,
    ) -> (Result<Vec<GameEntry>, LibraryError>, Vec<String>) {
        let me = generate_identity().expect("this device's identity");
        let host = TestHost::start(answer);
        let (addr, port) = ("127.0.0.1".into(), host.stream_port);
        let rx = load_games_async(addr, port, host.port, me, host.pin, budget::REQUEST);
        (rx.recv().expect("an answer").result, host.lines())
    }

    /// The cursor a request for a page names.
    fn cursor(line: &str) -> Option<&str> {
        line.split_once("&cursor=").map(|(_, cursor)| cursor)
    }

    /// A host with the paged route is not asked for the whole library.
    fn pages_only(asked: &[String]) -> bool {
        asked.iter().all(|line| line.contains("/library/page?"))
    }

    #[test]
    fn a_walk_follows_the_cursor_to_the_last_page() {
        let (games, asked) = library_of(|asked| match cursor(&asked.line) {
            None => page(&["a", "b"], Some("c1")),
            Some("c1") => page(&["c"], Some("c2")),
            _ => page(&["d"], None),
        });
        let games = games.expect("the walk ends");
        assert_eq!(ids(&games), ["a", "b", "c", "d"]);
        assert!(pages_only(&asked));
        let asked: Vec<_> = asked.iter().map(|line| cursor(line)).collect();
        assert_eq!(asked, [None, Some("c1"), Some("c2")]);
    }

    /// A host older than the paged route refuses it on the paired lane or does not know it; the
    /// whole library answers. Any other refusal stands.
    #[test]
    fn a_host_without_the_paged_route_answers_whole() {
        for refused in [401, 404] {
            let (games, _) = library_of(move |asked| match asked.line.contains("/page") {
                true => json(refused, "{}"),
                false => json(200, serde_json::json!([game("a"), game("b")])),
            });
            assert_eq!(ids(&games.expect("the whole library")), ["a", "b"]);
        }
        let (failed, asked) = library_of(|_| json(500, "{}"));
        assert!(matches!(failed, Err(LibraryError::Http(500))));
        assert!(pages_only(&asked));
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
        let (failed, asked) = library_of(|asked| match cursor(&asked.line) {
            None => page(&["a"], Some("c1")),
            Some(_) => json(500, "{}"),
        });
        assert!(matches!(failed, Err(LibraryError::Http(500))));
        assert!(pages_only(&asked));
        let (garbled, asked) = library_of(|_| json(200, "{"));
        assert!(
            matches!(garbled, Err(LibraryError::BadReply(_))),
            "a page that does not decode"
        );
        assert!(pages_only(&asked));
    }

    /// The pinned host answers through core's TLS agent, and a host under another certificate
    /// reads as a changed pin, never as a host that is down.
    #[test]
    fn a_changed_host_certificate_reads_as_a_changed_pin() {
        let me = generate_identity().expect("this device's identity");
        let host = TestHost::start(|_| json(200, "{}"));
        let (port, pin) = (host.port, host.pin);
        let get = |pin| {
            let whole = budget::REQUEST;
            get_json::<serde_json::Value>("127.0.0.1", port, &me, pin, "/", whole)
        };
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
        let me = Default::default();
        let api = host_api("10.0.0.2", DEFAULT_MGMT_PORT, &me, [0; 32]);
        for path in ["@host.invalid/x.png", "x.png", ".host.invalid/x.png"] {
            let fetched = fetch_art(&api, &agent, path);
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
        let whole = limits(agent_within(&me, [7; 32], budget::limits(budget::REQUEST)));
        assert_eq!(whole, (Some(budget::REQUEST), Some(budget::PROBE)));
        let quitting = limits(agent_within(
            &me,
            [7; 32],
            budget::limits(budget::EXIT_ACTION),
        ));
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
        let limits = budget::limits(budget::REQUEST);
        let agent = agent_within(&me, host.pin, limits).expect("an agent");
        let api = host_api("127.0.0.1", host.port, &me, host.pin);
        let public = format!("http://127.0.0.1:{}/cover", cdn.port);
        ["/cover", &public].map(|path| fetch_art(&api, &agent, path))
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
