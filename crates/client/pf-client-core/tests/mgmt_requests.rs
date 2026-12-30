//! The management requests on the console apps' terms: their own certificates, limits and cap,
//! HTTPS alone, and each answer handed back for the caller to read. A loopback host reads every
//! request. The last test holds what the desktop reads from the same answers.
#![cfg(fetch)]

mod common;

// The console app's test host, which names nothing of that crate.
#[allow(dead_code)]
#[path = "../../pf-console-app/src/services/test_host.rs"]
mod test_host;

use std::time::Duration;

use pf_client_core::display_targets::{self, DisplayTarget, Pick};
use pf_client_core::library::{agent_within, fetch_host_art, Budget, HostApi, LibraryError};
use pf_client_core::{host_actions, host_text, profiles, trust};
use punktfunk_core::quic::endpoint::{fingerprint_of_pem, generate_identity};
use serde_json::json;
use test_host::{json, reply, Asked, TestHost};

const CONSOLE_CAP: u64 = 10 * 1024 * 1024;
const JPEG_OR_PNG: [&str; 2] = ["image/jpeg", "image/png"];

/// A console paired with one host.
struct Desk {
    host: TestHost,
    /// The identity the host hears: this console's, or the desktop's own ML-DSA-87 one.
    me: (String, String),
    api: HostApi,
    https: ureq::Agent,
}

impl Desk {
    fn new(answer: impl Fn(&Asked) -> Vec<u8> + Send + 'static) -> Desk {
        let host = TestHost::start(answer);
        let me = generate_identity().expect("this console's identity");
        let budget = Budget {
            connect: Duration::from_secs(3),
            whole: Duration::from_secs(9),
        };
        let https = agent_within(&me, host.pin, budget).expect("an agent");
        let api = HostApi {
            body_cap: CONSOLE_CAP,
            ..HostApi::new("127.0.0.1", host.port, 0, &me, Some(host.pin))
        };
        Desk {
            host,
            me,
            api,
            https,
        }
    }

    /// The requests' lines, each on this console's certificate and none on the stream port.
    fn lines(&self) -> Vec<String> {
        let device = fingerprint_of_pem(&self.me.0).expect("this console's fingerprint");
        let asked = self.host.asked();
        assert!(asked.iter().all(|a| a.device == Some(device)));
        assert!(!self.host.stream_port_dialled());
        self.host.lines()
    }
}

/// A console's title, which reads no `store`.
#[derive(Debug, serde::Deserialize)]
struct Title {
    id: String,
}

fn ids(titles: Vec<Title>) -> Vec<String> {
    titles.into_iter().map(|t| t.id).collect()
}

/// The library is walked a page at a time and read as the caller's titles.
#[test]
fn the_library_is_read_as_the_callers_titles() {
    let desk = Desk::new(|asked| {
        let (id, next) = match asked.line.contains("cursor=") {
            false => ("a", Some("a+b/c=&d e")),
            true => ("b", None),
        };
        let titles = [json!({"id": id, "title": id})];
        json(200, json!({"items": titles, "next_cursor": next}))
    });
    let (titles, ..) = desk.api.fetch_catalog(&desk.https, None).expect("titles");
    assert_eq!(ids(titles), ["a", "b"]);
    assert_eq!(
        desk.lines(),
        [
            "GET /api/v1/library/page?limit=200",
            "GET /api/v1/library/page?limit=200&cursor=a%2Bb%2Fc%3D%26d%20e",
        ]
    );
}

/// A host that refuses the paged route or doesn't know it answers the whole library.
#[test]
fn a_host_without_the_paged_route_answers_whole() {
    for refused in [401, 403, 404] {
        let desk = Desk::new(move |asked| match asked.line.contains("/page") {
            true => json(refused, "{}"),
            false => json(200, json!([{"id": "a", "title": "A"}])),
        });
        let (titles, ..) = desk.api.fetch_catalog(&desk.https, None).expect("titles");
        assert_eq!(ids(titles), ["a"], "{refused}");
        assert_eq!(
            desk.lines(),
            ["GET /api/v1/library/page?limit=200", "GET /api/v1/library"]
        );
    }
}

/// An answer that can't be read is a bad reply, a host too slow for the limit a timeout, and
/// another certificate a changed pin.
#[test]
fn an_answer_that_fails_has_its_kind() {
    let cut = b"HTTP/1.1 200 OK\r\ncontent-length: 900\r\n\r\n{\"items\"".to_vec();
    let not_http = b"SSH-2.0-OpenSSH_9.9\r\n\r\n".to_vec();
    for answer in [cut, not_http, json(200, "<html>"), json(200, "[]")] {
        let desk = Desk::new(move |_| answer.clone());
        let read = desk.api.fetch_catalog::<Title>(&desk.https, None);
        assert!(matches!(read, Err(LibraryError::BadReply(_))), "{read:?}");
    }
    let desk = Desk::new(|_| Vec::new());
    let short = Duration::from_secs(1);
    let budget = Budget {
        connect: short,
        whole: short,
    };
    let https = agent_within(&desk.me, desk.host.pin, budget).expect("an agent");
    let slow = host_actions::request(&desk.api, &https, "power.sleep");
    assert!(matches!(slow, Err(LibraryError::Timeout(_))), "{slow:?}");
    let https = agent_within(&desk.me, [7; 32], budget).expect("an agent");
    let other = host_actions::request(&desk.api, &https, "power.sleep");
    assert!(matches!(other, Err(LibraryError::PinMismatch)), "{other:?}");
    assert_eq!(desk.lines(), ["POST /api/v1/actions/power.sleep"]);
}

/// A console asks for the image types it can decode and refuses another by its header. A caller
/// that names none reads any.
#[test]
fn a_cover_comes_in_a_type_the_caller_decodes() {
    let path = "/api/v1/library/art/a/p?v=1";
    for (kind, reads) in [
        ("image/jpeg", true),
        ("Image/PNG; q=1", true),
        ("application/octet-stream", true),
        ("image/webp", false),
    ] {
        let desk = Desk::new(move |_| reply(200, kind, "bytes"));
        let cover = fetch_host_art(&desk.api, &desk.https, path, &JPEG_OR_PNG);
        match reads {
            true => assert_eq!(cover.expect(kind), b"bytes"),
            false => assert!(matches!(cover, Err(LibraryError::BadReply(_))), "{kind}"),
        }
        let any = fetch_host_art(&desk.api, &desk.https, path, &[]);
        assert_eq!(any.expect(kind), b"bytes");
        let line = format!("GET {path}");
        assert_eq!(desk.lines(), [line.as_str(), line.as_str()]);
        let accept = |n: usize| desk.host.asked()[n].header("accept").map(String::from);
        let console = "image/jpeg,image/png,image/*;q=0.1";
        assert_eq!(accept(0).as_deref(), Some(console));
        assert_ne!(accept(1).as_deref(), Some(console));
    }
    let gone = Desk::new(|_| reply(404, "image/webp", "bytes"));
    let missing = fetch_host_art(&gone.api, &gone.https, path, &JPEG_OR_PNG);
    assert!(matches!(missing, Err(LibraryError::Http(404))));
    for path in ["@host.invalid/x.png", "x.png", ".host.invalid/x.png"] {
        let read = fetch_host_art(&gone.api, &gone.https, path, &JPEG_OR_PNG);
        assert!(matches!(read, Err(LibraryError::BadReply(_))), "{path}");
    }
    assert_eq!(gone.host.lines().len(), 1);
}

/// The caller's cap holds for a cover and for JSON: read whole up to it, refused one byte past
/// it. The desktop's cap takes the same body.
#[test]
fn a_body_is_read_up_to_the_callers_cap() {
    let cap = CONSOLE_CAP as usize;
    let past = |e: LibraryError| {
        let cause = ureq::Error::BodyExceedsLimit(CONSOLE_CAP).to_string();
        matches!(e, LibraryError::BadReply(why) if why.contains(&cause))
    };
    for (len, fits) in [(cap, true), (cap + 1, false)] {
        let desk = Desk::new(move |asked| match asked.line.contains("/art/") {
            true => reply(200, "image/png", vec![b'x'; len]),
            false => json(200, "null".to_string() + &" ".repeat(len - 4)),
        });
        let cover = || fetch_host_art(&desk.api, &desk.https, "/art/a", &JPEG_OR_PNG);
        let screens = |api: &HostApi| display_targets::read(api, &desk.https);
        if fits {
            assert_eq!(cover().expect("a cover at the cap").len(), len);
            assert_eq!(screens(&desk.api).expect("JSON at the cap"), None);
        } else {
            assert!(past(cover().unwrap_err()));
            assert!(past(screens(&desk.api).unwrap_err()));
            let (port, pin) = (desk.host.port, desk.host.pin);
            let desktop = HostApi::new("127.0.0.1", port, 0, &desk.me, Some(pin));
            assert_eq!(screens(&desktop).expect("JSON under 16 MiB"), None);
        }
    }
}

/// The rows are read as sent. A refusal, a host without the route and an answer without rows
/// are told apart.
#[test]
fn the_actions_are_read_or_say_why_not() {
    let list = |status: u16, body: &'static str| {
        let desk = Desk::new(move |_| json(status, body));
        let listed = host_actions::list(&desk.api, &desk.https);
        assert_eq!(desk.lines(), ["GET /api/v1/actions"]);
        listed
    };
    let rows = r#"{"actions": [{"id": "power.sleep", "available": true, "permitted": true}]}"#;
    assert_eq!(list(200, rows).expect("the rows").len(), 1);
    for refused in [401, 403] {
        assert!(matches!(list(refused, "{}"), Err(LibraryError::NotPaired)));
    }
    assert!(matches!(list(404, "{}"), Err(LibraryError::Http(404))));
    assert!(matches!(list(200, "{}"), Err(LibraryError::BadReply(_))));
}

/// A power action is an empty `POST`. A 401 or 403 is "not paired" for a console.
#[test]
fn a_power_action_is_an_empty_post() {
    for status in [202, 401, 403, 409] {
        let desk = Desk::new(move |_| json(status, "{}"));
        let console = host_actions::request(&desk.api, &desk.https, "power.sleep")
            .and_then(|answer| answer.ok());
        assert_eq!(desk.lines(), ["POST /api/v1/actions/power.sleep"]);
        assert_eq!(desk.host.asked()[0].body, "");
        match status {
            202 => assert!(console.is_ok()),
            401 | 403 => assert!(matches!(console, Err(LibraryError::NotPaired))),
            _ => assert!(matches!(console, Err(LibraryError::Http(409)))),
        }
    }
}

/// One profile, whose seat has a line the host worded and named.
fn ada() -> Vec<u8> {
    let seat = json!({"state": "unavailable", "detail": "As the host words it.",
        "detail_id": "seatline_not_started"});
    json(
        200,
        json!([{"id": "p1", "display_name": "Ada", "seat": seat}]),
    )
}

/// The line of the first profile's seat.
fn line(listed: Option<Vec<profiles::ListedProfile>>) -> String {
    let seat = listed.expect("profiles").remove(0).seat;
    seat.expect("a seat").detail.expect("its line")
}

/// The profiles come as the host sent them, a seat's line included. Only a 404 is a host
/// without profiles.
#[test]
fn the_profiles_come_as_sent() {
    let desk = Desk::new(|_| ada());
    let sent = profiles::enumerate(&desk.api, &desk.https).expect("the list");
    assert_eq!(line(sent), "As the host words it.");
    assert_eq!(desk.lines(), ["GET /api/v1/profiles/enumerate"]);

    let answer = |status: u16| {
        let desk = Desk::new(move |_| json(status, "{}"));
        profiles::enumerate(&desk.api, &desk.https)
    };
    assert!(matches!(answer(404), Ok(None)));
    assert!(matches!(answer(403), Err(LibraryError::NotPaired)));
    assert!(matches!(answer(500), Err(LibraryError::Http(500))));
    assert!(matches!(answer(200), Err(LibraryError::BadReply(_))));
}

/// Starting a seat is an empty `POST`, and any 2xx starts it, whatever its body holds.
#[test]
fn a_seat_is_started_by_an_empty_post() {
    let start = |status: u16| {
        let desk = Desk::new(move |_| reply(status, "text/plain", ""));
        let console =
            profiles::start_seat(&desk.api, &desk.https, "p1").and_then(|answer| answer.ok());
        assert_eq!(desk.lines(), ["POST /api/v1/profiles/p1/wake"]);
        assert_eq!(desk.host.asked()[0].body, "");
        console
    };
    assert!(start(202).is_ok());
    assert!(matches!(start(403), Err(LibraryError::NotPaired)));
    assert!(matches!(start(500), Err(LibraryError::Http(500))));
}

/// A pick is a `PUT` to the row of the fingerprint given, and names no profile unless asked. The
/// host's own words come back with any status, for the caller to show.
#[test]
fn a_screen_pick_comes_back_with_the_hosts_words() {
    let owner = r#"{"error": "Not on this host.", "code": "from_a_newer_host"}"#;
    let row = [0xab; 32];
    let pick = Pick {
        screen: DisplayTarget::Own,
        topology: Some("extend".into()),
    };
    for (status, body, words) in [
        (204, "", None),
        (403, owner, Some("Not on this host.")),
        (409, owner, Some("Not on this host.")),
        (403, "", None),
        (500, "{}", None),
    ] {
        let desk = Desk::new(move |_| json(status, body));
        let answer = display_targets::put_pick(&desk.api, &desk.https, &row, &pick, None)
            .expect("an answer");
        let put = format!("PUT /api/v1/display/clients/{}", "ab".repeat(32));
        assert_eq!(desk.lines(), [put]);
        let asked = &desk.host.asked()[0];
        assert_eq!(asked.body, r#"{"screen":"own","topology":"extend"}"#);
        assert_eq!(asked.header("content-type"), Some("application/json"));
        let said = host_text::api_error(&String::from_utf8_lossy(&answer.body));
        assert_eq!(said.as_deref(), words, "{status} {body}");
        match (status, answer.ok()) {
            (204, read) => assert!(read.is_ok()),
            (403, read) => assert!(matches!(read, Err(LibraryError::NotPaired))),
            (_, read) => assert!(matches!(read, Err(LibraryError::Http(code)) if code == status)),
        }
    }
}

/// The desktop's calls, in a config dir of their own: they look the host up in the known-hosts
/// store.
#[test]
fn the_desktop_reads_the_same_answers_its_own_way() {
    let name = "the_desktop_reads_the_same_answers_its_own_way";
    common::in_scratch_home(name, "PF_MGMT_REQUESTS_TEST_HOME", |_| desktop());
}

fn desktop() {
    let ask = |answer: Vec<u8>| {
        let mut desk = Desk::new(move |_| answer.clone());
        desk.me = trust::pq_identity()
            .expect("the desktop's identity")
            .clone();
        let (port, me, pin) = (desk.host.port, desk.me.clone(), Some(desk.host.pin));
        (HostApi::new("127.0.0.1", port, 0, &me, pin), desk)
    };
    let to = |api: &HostApi| (api.mgmt_port, api.identity.clone(), api.pin);

    let (api, desk) = ask(json(200, json!({"items": [{"id": "a", "title": "A"}]})));
    let limits = api.agent().expect("an agent").config().timeouts();
    let secs = |s| Some(Duration::from_secs(s));
    assert_eq!((limits.connect, limits.global), (secs(5), secs(10)));
    let no_store = api.fetch_games_with_seq(None);
    assert!(matches!(no_store, Err(LibraryError::BadReply(_))));
    assert_eq!(desk.lines(), ["GET /api/v1/library/page?limit=200"]);

    for (status, body) in [(401, "{}"), (403, "{}"), (404, "{}"), (200, "{}")] {
        let (api, _desk) = ask(json(status, body));
        let (port, me, pin) = to(&api);
        let rows = host_actions::fetch_actions("127.0.0.1", port, 0, &me, pin);
        assert!(rows.is_empty(), "{status}");
    }
    for status in [401, 403, 409] {
        let (api, _desk) = ask(json(status, "{}"));
        let (port, me, pin) = to(&api);
        let refused = host_actions::invoke("127.0.0.1", port, 0, &me, pin, "power.sleep");
        assert!(matches!(refused, Err(LibraryError::Http(code)) if code == status));
    }

    let (api, _desk) = ask(ada());
    let (port, me, pin) = to(&api);
    let listed = profiles::fetch_enumerate("127.0.0.1", port, 0, &me, pin);
    assert_ne!(line(listed.expect("the list")), "As the host words it.");

    let (api, _desk) = ask(reply(202, "text/plain", ""));
    let (port, me, pin) = to(&api);
    let no_row = profiles::wake("127.0.0.1", port, 0, &me, pin, "p1");
    assert!(matches!(no_row, Err(LibraryError::BadReply(_))));

    let owner = r#"{"error": "Not on this host.", "code": "from_a_newer_host"}"#;
    let pick = Pick {
        screen: DisplayTarget::Own,
        topology: None,
    };
    for (status, profile, words) in [
        (403, Some("kid"), "Not on this host.".to_string()),
        (403, None, LibraryError::Http(403).to_string()),
        (409, Some("kid"), LibraryError::Http(409).to_string()),
    ] {
        let (api, _desk) = ask(json(status, owner));
        let (port, me, pin) = to(&api);
        let fp_hex = punktfunk_core::fp::hex(&pin.expect("its pin"));
        let said = display_targets::set_pick("127.0.0.1", port, 0, &me, &fp_hex, &pick, profile);
        assert_eq!(said, Err(words), "{status} {profile:?}");
    }
}
