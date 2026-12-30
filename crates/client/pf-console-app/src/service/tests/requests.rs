//! What the console asks a host's management port for, and what it shows for each answer: a
//! command goes in, a loopback host ([`TestHost`]) reads the request, and the shell's model
//! says what the player sees. A sentence is compared to its message, never to its wording.
use std::time::Duration;

use pf_client_core::library::{agent_within, fetch_host_art, GameEnd, HostApi};
use pf_client_core::profiles::start_seat;
use pf_client_core::trust;
use pf_console_ui::SnapshotStore;
use pf_l10n::{client, console};
use punktfunk_core::quic::endpoint::{fingerprint_of_pem, generate_identity};
use serde_json::json;

use super::*;
use crate::services::library::{end_game, host_api, phrase, IMAGE_TYPES};
use crate::services::test_host::{json, reply, Asked, TestHost};
use crate::services::{budget, power, store};

/// This console with one paired host, `Desk`, whose management port is `host`'s.
struct Paired {
    run: Run,
    host: TestHost,
    me: (String, String),
    model: SnapshotStore,
}

impl Paired {
    fn with(host: TestHost) -> Paired {
        let mut desk = paired("Desk", "127.0.0.1", host.pin);
        (desk.port, desk.mgmt_port) = (host.stream_port, Some(host.port));
        let mut run = Run::new(hosts(vec![desk]));
        let me = generate_identity().expect("this console's identity");
        run.service.identity = me.clone();
        let model = SnapshotStore::new(Default::default(), Vec::new());
        Paired {
            run,
            host,
            me,
            model,
        }
    }

    fn fp(&self) -> String {
        hex(&self.host.pin)
    }

    /// The certificate a management call shows.
    fn device(&self) -> [u8; 32] {
        fingerprint_of_pem(&store::pq_identity().0).expect("this console's fingerprint")
    }

    /// The row a screen pick writes, named by this console's P-256 certificate.
    fn row(&self) -> String {
        trust::hex(&fingerprint_of_pem(&self.me.0).expect("this console's name"))
    }

    /// The host's management API as this console's workers call it.
    fn management(&self) -> (HostApi, ureq::Agent) {
        let (identity, pin) = store::mgmt_certs(self.host.pin, None);
        let limits = budget::limits(budget::REQUEST);
        let https = agent_within(identity, pin, limits).expect("an agent");
        (host_api("127.0.0.1", self.host.port, identity, pin), https)
    }

    /// Serves the console until `done` answers.
    fn wait<T>(&mut self, what: &str, mut done: impl FnMut(&Paired) -> Option<T>) -> T {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            self.run.serve();
            if let Some(answer) = done(self) {
                return answer;
            }
            assert!(Instant::now() < until, "{what} did not come");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The next answer in the shell's model slot `slot`, as JSON.
    fn shown(&mut self, slot: &str) -> serde_json::Value {
        self.wait(slot, |p| {
            let handles = &p.run.handles;
            let all = pf_console_ui::bridge::slots_for_test(handles, &p.model, &p.fp(), "");
            let said = serde_json::from_str(&all[slot]).expect("a slot is JSON");
            Some(said).filter(|v: &serde_json::Value| !v.is_null())
        })
    }

    fn asked(&mut self, n: usize) -> Vec<Asked> {
        self.wait("a request", |p| {
            Some(p.host.asked()).filter(|asked| asked.len() >= n)
        })
    }

    fn fetch_library(&mut self) {
        self.fetch_library_as(None);
    }

    fn fetch_library_as(&mut self, profile: Option<&str>) {
        let req = RequestKey {
            host: self.fp(),
            epoch: 1,
        };
        self.run.handles.library.begin_for_test(&req);
        let cmd = ConsoleCmd::FetchLibrary {
            addr: "127.0.0.1".into(),
            port: self.host.stream_port,
            mgmt: self.host.port,
            fp_hex: self.fp(),
            req,
            profile: profile.map(str::to_owned),
        };
        self.run.send(cmd);
    }

    /// The titles the shelf shows once its library is in, without the shell's Desktop tile.
    fn titles(&mut self) -> Vec<String> {
        self.wait("the shelf", |p| {
            let (phase, shelf) = p.run.handles.library.shelf_for_test();
            let games = shelf.into_iter().filter(|g| !g.id.starts_with('\0'));
            matches!(phase, LibraryPhase::Ready).then(|| games.map(|g| g.title).collect())
        })
    }

    /// The error the shelf shows: its title, its sentence and whether it offers a retry.
    fn library_error(&mut self) -> (String, String, bool) {
        self.wait("the error", |p| {
            match p.run.handles.library.shelf_for_test().0 {
                LibraryPhase::Error {
                    title,
                    body,
                    can_retry,
                    ..
                } => Some((title, body, can_retry)),
                _ => None,
            }
        })
    }

    fn host_action(&mut self, action_id: &str) {
        let cmd = ConsoleCmd::HostAction {
            addr: "127.0.0.1".into(),
            mgmt: self.host.port,
            fp_hex: self.fp(),
            host_name: "Desk".into(),
            action_id: action_id.into(),
            label: "Sleep host".into(),
        };
        self.run.send(cmd);
    }

    fn fetch_profiles(&mut self) {
        let cmd = ConsoleCmd::FetchProfiles {
            addr: "127.0.0.1".into(),
            mgmt: self.host.port,
            fp_hex: self.fp(),
        };
        self.run.send(cmd);
    }

    fn fetch_avatar(&mut self, url: &str) {
        let cmd = ConsoleCmd::FetchAvatar {
            addr: "127.0.0.1".into(),
            mgmt: self.host.port,
            fp_hex: self.fp(),
            url: url.into(),
        };
        self.run.send(cmd);
    }

    fn wake_profile(&mut self, id: &str) {
        let cmd = ConsoleCmd::WakeProfile {
            addr: "127.0.0.1".into(),
            mgmt: self.host.port,
            fp_hex: self.fp(),
            id: id.into(),
        };
        self.run.send(cmd);
    }

    fn set_screen(&mut self, screen: DisplayTarget, topology: Option<&str>) {
        let cmd = ConsoleCmd::SetScreen {
            addr: "127.0.0.1".into(),
            mgmt: self.host.port,
            fp_hex: self.fp(),
            screen,
            topology: topology.map(str::to_string),
            label: "Its own screen".into(),
            profile: None,
        };
        self.run.send(cmd);
    }

    fn send_logs(&mut self) {
        let cmd = ConsoleCmd::SendLogs {
            addr: "127.0.0.1".into(),
            mgmt: self.host.port,
            fp_hex: self.fp(),
            host_name: "Desk".into(),
        };
        self.run.send(cmd);
    }
}

fn title(id: &str, art: serde_json::Value) -> serde_json::Value {
    json!({"id": id, "title": id, "store": "custom", "art": art})
}

fn page(titles: Vec<serde_json::Value>, next: Option<&str>) -> Vec<u8> {
    let page = json!({"items": titles, "next_cursor": next, "total": 2, "platforms": []});
    json(200, page)
}

/// A cover small enough to be kept as sent.
fn jpeg() -> Vec<u8> {
    let mut bytes = Vec::new();
    let image = image::DynamicImage::new_rgb8(2, 3);
    let to = &mut std::io::Cursor::new(&mut bytes);
    image.write_to(to, image::ImageFormat::Jpeg).unwrap();
    bytes
}

/// The log an upload sends, one for the whole test process: a finished run and this one.
fn write_logs() {
    static WRITTEN: std::sync::Once = std::sync::Once::new();
    WRITTEN.call_once(|| {
        let dir = std::env::temp_dir().join(format!("pf-request-logs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("punktfunk-test-0.log"), "this run\n").unwrap();
        std::fs::write(dir.join("punktfunk-test-0.log.1"), "the run before\n").unwrap();
        crate::logger::files_for_test(crate::logger::LogFiles {
            dir,
            app: "punktfunk-test",
            version: "0",
        });
    });
}

/// The library is walked a page at a time, 200 titles a page, by the cursor the page before
/// gave; its covers follow on the same port. Each request carries this console's certificate.
#[test]
fn the_library_is_asked_for_by_page_then_its_covers() {
    let mut desk = Paired::with(TestHost::start(|asked| {
        if asked.line.contains("/art/") {
            return reply(200, "image/jpeg", jpeg());
        }
        match asked.line.contains("cursor=") {
            false => {
                let cover = json!({"portrait": format!("/api/v1/library/art/{}/p?v=1", uid())});
                page(vec![title(&uid(), cover)], Some("a+b/c=&d e"))
            }
            true => page(vec![title("last", json!({}))], None),
        }
    }));
    desk.fetch_library();
    assert_eq!(desk.titles(), [uid(), "last".into()]);
    let asked = desk.asked(3);
    let lines: Vec<_> = asked.iter().map(|a| a.line.as_str()).collect();
    assert_eq!(
        lines,
        [
            "GET /api/v1/library/page?limit=200",
            "GET /api/v1/library/page?limit=200&cursor=a%2Bb%2Fc%3D%26d%20e",
            &format!("GET /api/v1/library/art/{}/p?v=1", uid()),
        ]
    );
    let accept = asked[2].header("accept");
    assert_eq!(accept, Some("image/jpeg,image/png,image/*;q=0.1"));
    for a in &asked {
        assert_eq!(a.device, Some(desk.device()), "{}", a.line);
        assert_eq!(a.body, "", "{}", a.line);
    }
}

/// A title no earlier run of these tests can have left a cover for.
fn uid() -> String {
    static STARTED: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
    let started = STARTED.get_or_init(|| {
        let now = std::time::SystemTime::now();
        let since = now.duration_since(std::time::UNIX_EPOCH);
        since.map_or(0, |d| d.as_nanos())
    });
    format!("custom-{started}")
}

/// A host without the paged route refuses it or doesn't know it: the whole library answers.
#[test]
fn a_host_without_the_paged_route_is_asked_for_the_whole_library() {
    for refused in [401, 403, 404] {
        let mut desk = Paired::with(TestHost::start(move |asked| {
            match asked.line.contains("/page") {
                true => json(refused, "{}"),
                false => json(200, json!([title("a", json!({})), title("b", json!({}))])),
            }
        }));
        desk.fetch_library();
        assert_eq!(desk.titles(), ["a", "b"], "{refused}");
        assert_eq!(
            desk.host.lines(),
            ["GET /api/v1/library/page?limit=200", "GET /api/v1/library"]
        );
    }
}

/// The library is asked for as the person this console acts as, and each title has that person's play
/// numbers.
#[test]
fn a_persons_library_has_their_play_numbers() {
    let mut desk = Paired::with(TestHost::start(|_| {
        let mut mine = title("a", json!({}));
        mine["stats"] = json!({"launch_count": 4, "mine": {"launch_count": 1}});
        let mut others = title("b", json!({}));
        others["stats"] = json!({"launch_count": 3});
        page(vec![mine, others], None)
    }));
    desk.fetch_library_as(Some("a1b2c3d4e5f6"));
    assert_eq!(desk.titles(), ["a", "b"]);
    let (_, shelf) = desk.run.handles.library.shelf_for_test();
    let shelf = shelf.iter().filter(|g| !g.id.starts_with('\0'));
    let launches: Vec<_> = shelf.map(|g| g.stats.map(|s| s.launch_count)).collect();
    assert_eq!(launches, [Some(1), None]);
    let asked = "GET /api/v1/library/page?limit=200&as=a1b2c3d4e5f6";
    assert_eq!(desk.host.lines(), [asked]);
}

/// A cover on a public address is fetched there, by a client that presents no certificate.
#[test]
fn a_public_cover_never_sees_this_consoles_certificate() {
    let cdn = TestHost::public(|_| reply(200, "image/jpeg", jpeg()));
    let cover = json!({"portrait": format!("http://127.0.0.1:{}/c.jpg?s=1", cdn.port)});
    let id = format!("{}-public", uid());
    let mut desk = Paired::with(TestHost::start(move |_| {
        page(vec![title(&id, cover.clone())], None)
    }));
    desk.fetch_library();
    let asked = desk.wait("the cover", |_| cdn.asked().pop());
    assert_eq!(asked.line, "GET /c.jpg?s=1");
    let accept = asked.header("accept");
    assert_eq!(accept, Some("image/jpeg,image/png,image/*;q=0.1"));
    assert_eq!(asked.device, None);
    assert_eq!(desk.host.lines(), ["GET /api/v1/library/page?limit=200"]);
}

/// A power action is an empty `POST` named by its id. Taken or refused, the player reads one
/// sentence, with the cause of a refusal as its tail.
#[test]
fn a_power_action_is_an_empty_post() {
    let sent = client::hostcard_action_sent_body("Desk", "Sleep host");
    let failed = |why: &str| client::hostcard_action_failed("Sleep host", why);
    let answers = [
        (202, sent),
        (401, failed(&phrase(console::console_lib_not_paired()))),
        (403, failed(&phrase(console::console_lib_not_paired()))),
        (409, failed(&phrase(&console::console_lib_http(409)))),
    ];
    for (status, notice) in answers {
        let mut desk = Paired::with(TestHost::start(move |_| json(status, "{}")));
        desk.host_action("power.sleep");
        assert_eq!(desk.shown("notice"), json!(notice), "{status}");
        let asked = desk.host.asked();
        assert_eq!(asked[0].line, "POST /api/v1/actions/power.sleep");
        assert_eq!(asked[0].body, "");
        assert_eq!(asked[0].device, Some(desk.device()));
        assert_eq!(asked.len(), 1);
    }
}

/// The picker gets the host's profiles as the host sent them, a seat's line included. Only a
/// 404 is a host without profiles; any other failure is worded as the tail of a sentence.
#[test]
fn the_profiles_reach_the_picker_as_sent() {
    let rows = json!([{
        "id": "p1", "display_name": "Ada", "avatar": "/api/v1/profiles/p1/avatar?v=2",
        "seat": {"state": "unavailable", "detail": "As the host words it.",
            "detail_id": "seatline_not_started"},
    }]);
    let tail = |line: &str| json!({"Failed": phrase(line)});
    let answers = [
        (200, rows.clone(), None),
        (404, json!({}), Some(json!("NoProfiles"))),
        (
            403,
            json!({}),
            Some(tail(console::console_lib_not_paired())),
        ),
        (500, json!({}), Some(tail(&console::console_lib_http(500)))),
        (200, json!({}), Some(tail(console::console_lib_bad_reply()))),
    ];
    for (status, body, shown) in answers {
        let mut desk = Paired::with(TestHost::start(move |_| json(status, &body)));
        desk.fetch_profiles();
        let got = desk.shown("profiles");
        match shown {
            Some(shown) => assert_eq!(got, shown, "{status}"),
            None => {
                let row = &got["Listed"][0];
                for key in ["id", "display_name", "avatar"] {
                    assert_eq!(row[key], rows[0][key]);
                }
                assert_eq!(row["seat"]["detail"], rows[0]["seat"]["detail"]);
            }
        }
        let asked = desk.host.asked();
        assert_eq!(asked[0].line, "GET /api/v1/profiles/enumerate");
        assert_eq!(asked[0].device, Some(desk.device()));
        assert_eq!(asked.len(), 1);
    }
}

/// A profile's picture is read from the path its row names, as covers are.
#[test]
fn a_profile_picture_is_read_from_its_rows_path() {
    let mut desk = Paired::with(TestHost::start(|_| reply(200, "image/png", "picture")));
    desk.fetch_avatar("/api/v1/profiles/p1/avatar?v=2");
    let asked = desk.asked(1).remove(0);
    assert_eq!(asked.line, "GET /api/v1/profiles/p1/avatar?v=2");
    let accept = asked.header("accept");
    assert_eq!(accept, Some("image/jpeg,image/png,image/*;q=0.1"));
    assert_eq!(asked.device, Some(desk.device()));

    let path = "/api/v1/profiles/p1/avatar";
    let (api, https) = desk.management();
    let read = fetch_host_art(&api, &https, path, &IMAGE_TYPES);
    assert_eq!(read.expect("the picture"), b"picture");
}

/// Starting a seat is an empty `POST`. Any 2xx starts it, whatever its body holds. A 403 is the
/// host's refusal, and any other failure ends the wait with why.
#[test]
fn a_seat_is_woken_by_an_empty_post() {
    let answers = [
        (403, json!("Refused")),
        (
            500,
            json!({"Failed": phrase(&console::console_lib_http(500))}),
        ),
    ];
    for (status, shown) in answers {
        let mut desk = Paired::with(TestHost::start(move |_| json(status, "{}")));
        desk.wake_profile("p1");
        let want = json!([desk.fp(), "p1", shown]);
        assert_eq!(desk.shown("seat_wake"), want, "{status}");
        let asked = desk.host.asked();
        assert_eq!(asked[0].line, "POST /api/v1/profiles/p1/wake");
        assert_eq!(asked[0].body, "");
        assert_eq!(asked[0].device, Some(desk.device()));
        assert_eq!(asked.len(), 1);
    }
    let desk = Paired::with(TestHost::start(|_| reply(202, "text/plain", "")));
    let (api, https) = desk.management();
    let woken = start_seat(&api, &https, "p1").and_then(|answer| answer.ok());
    assert!(woken.is_ok(), "{woken:?}");
}

/// A pick is a `PUT` to the row this console's certificate names, and the host's screens are
/// read back after it, whatever the host said.
#[test]
fn a_screen_pick_is_put_then_the_screens_are_read_back() {
    let screens =
        r#"{"targets": [{"id": "own", "label": "Own"}, {"id": "DP-1", "label": "Left"}]}"#;
    let mut desk = Paired::with(TestHost::start(move |asked| {
        match asked.line.starts_with("GET") {
            true => json(200, screens),
            false => reply(204, "text/plain", ""),
        }
    }));
    desk.set_screen(DisplayTarget::Own, Some("extend"));
    let key = desk.fp();
    let rows = desk.wait("the screens", |p| {
        let (_, answer) = p.run.service.screens.get(&key)?;
        answer.clone()
    });
    let labels: Vec<_> = rows.targets.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(labels, ["Own", "Left"]);
    let asked = desk.host.asked();
    let row = desk.row();
    let put = format!("PUT /api/v1/display/clients/{row}");
    assert_eq!(
        desk.host.lines(),
        [put.as_str(), "GET /api/v1/display/targets"]
    );
    assert_eq!(asked[0].body, r#"{"screen":"own","topology":"extend"}"#);
    assert_eq!(asked[0].header("content-type"), Some("application/json"));
    assert!(asked.iter().all(|a| a.device == Some(desk.device())));
}

/// A refused pick reads in the host's own words when it sent any, else in this lane's.
#[test]
fn a_refused_screen_pick_says_why() {
    let owner = r#"{"error": "Not on this host.", "code": "from_a_newer_host"}"#;
    let not_paired = phrase(console::console_lib_not_paired());
    let answers = [
        (403, owner, phrase("Not on this host.")),
        (409, owner, phrase("Not on this host.")),
        (403, "", not_paired),
        (500, "{}", phrase(&console::console_lib_http(500))),
    ];
    for (status, body, why) in answers {
        let mut desk = Paired::with(TestHost::start(move |_| json(status, body)));
        desk.set_screen(DisplayTarget::Monitor("DP-1".into()), None);
        let notice = client::hostcard_action_failed("Its own screen", why);
        assert_eq!(desk.shown("notice"), json!(notice), "{status} {body}");
        assert_eq!(
            desk.host.asked()[0].body,
            r#"{"screen":{"monitor":"DP-1"}}"#
        );
    }
}

/// The log goes up as plain text under a line that names the build, the run before this one
/// first. The notice says it went, or why it didn't.
#[test]
fn the_log_goes_up_as_plain_text() {
    write_logs();
    let failed = |why: &str| console::console_logs_failed_why("Desk", why);
    let answers = [
        (200, client::hostcard_logs_sent_body("Desk")),
        (413, console::console_logs_too_large().into()),
        (403, console::console_logs_refused("Desk")),
        (500, failed(&console::console_lib_http(500))),
    ];
    for (status, notice) in answers {
        let mut desk = Paired::with(TestHost::start(move |_| json(status, "{}")));
        desk.send_logs();
        assert_eq!(desk.shown("notice"), json!(notice), "{status}");
        let asked = desk.host.asked();
        assert_eq!(asked[0].line, "POST /api/v1/client-logs");
        let kind = asked[0].header("content-type");
        assert_eq!(kind, Some("text/plain; charset=utf-8"));
        assert_eq!(
            asked[0].body,
            "punktfunk-test — client log bundle\n\
             --- previous run ---\nthe run before\n\n--- this run ---\nthis run\n"
        );
        assert_eq!(asked[0].device, Some(desk.device()));
        assert_eq!(asked.len(), 1);
    }
}

/// Each failure kind has one sentence and one answer to "is a retry worth it".
#[test]
fn each_failure_kind_has_its_sentence() {
    let cause = || String::from("the cause, for the log");
    let http = console::console_lib_http(418);
    let kinds = [
        (
            LibraryError::NotPaired,
            console::console_lib_not_paired(),
            false,
        ),
        (
            LibraryError::PinMismatch,
            client::dial_fingerprint_changed(),
            false,
        ),
        (
            LibraryError::HostNeedsUpdate,
            pf_l10n::host::reject_host_needs_update(),
            false,
        ),
        (LibraryError::Http(418), http.as_str(), false),
        (
            LibraryError::Unreachable(cause()),
            console::console_lib_unreachable(),
            true,
        ),
        (
            LibraryError::Timeout(cause()),
            console::console_lib_timeout(),
            true,
        ),
        (
            LibraryError::BadReply(cause()),
            console::console_lib_bad_reply(),
            true,
        ),
        (
            LibraryError::Tls(cause()),
            console::console_lib_tls(),
            false,
        ),
        (
            LibraryError::Identity(cause()),
            console::console_lib_identity(),
            false,
        ),
    ];
    for (kind, sentence, retry) in kinds {
        let mut run = Run::new(hosts(vec![paired("Desk", "192.0.2.7", PIN)]));
        let why = format!("{kind:?}");
        let pairs = matches!(kind, LibraryError::NotPaired | LibraryError::PinMismatch);
        run.load_library(PIN, Err(kind));
        let (phase, _) = run.handles.library.shelf_for_test();
        let LibraryPhase::Error {
            title,
            body,
            can_retry,
            pair,
        } = phase
        else {
            panic!("{why} is not an error");
        };
        assert_eq!(title, client::lib_load_failed(), "{why}");
        assert_eq!((body.as_str(), can_retry), (sentence, retry), "{why}");
        assert_eq!(pair, pairs, "{why}");
    }
}

/// What a host can do wrong once it answers, and the sentence the player reads for it.
#[test]
fn an_answer_that_fails_reads_as_its_kind() {
    let cut = b"HTTP/1.1 200 OK\r\ncontent-length: 900\r\n\r\n{\"items\"".to_vec();
    let not_http = b"SSH-2.0-OpenSSH_9.9\r\n\r\n".to_vec();
    let not_paired = console::console_lib_not_paired();
    let bad_reply = console::console_lib_bad_reply();
    let http = console::console_lib_http(500);
    let answers = [
        ("401", json(401, "{}"), not_paired, false),
        ("403", json(403, "{}"), not_paired, false),
        ("500", json(500, "{}"), http.as_str(), true),
        ("a cut body", cut, bad_reply, true),
        ("no HTTP", not_http, bad_reply, true),
        ("no JSON", json(200, "<html>"), bad_reply, true),
        ("no page", json(200, "[]"), bad_reply, true),
    ];
    for (why, answer, sentence, retry) in answers {
        let mut desk = Paired::with(TestHost::start(move |_| answer.clone()));
        desk.fetch_library();
        let (title, body, can_retry) = desk.library_error();
        assert_eq!(title, client::lib_load_failed(), "{why}");
        assert_eq!((body.as_str(), can_retry), (sentence, retry), "{why}");
    }
}

/// What can fail before a host answers, and the sentence the player reads for it: nobody
/// listens, another certificate answers or no TLS answers.
#[test]
fn a_connection_that_fails_reads_as_its_kind() {
    let nothing = || TestHost::start(|_| Vec::new());

    let mut desk = Paired::with(nothing());
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    desk.host.port = free.local_addr().unwrap().port();
    drop(free);
    desk.fetch_library();
    let (_, body, can_retry) = desk.library_error();
    let unreachable = console::console_lib_unreachable();
    assert_eq!((body.as_str(), can_retry), (unreachable, true));

    let mut desk = Paired::with(nothing());
    desk.host.pin = OTHER;
    desk.fetch_library();
    let (_, body, can_retry) = desk.library_error();
    let changed = client::dial_fingerprint_changed();
    assert_eq!((body.as_str(), can_retry), (changed, false));
    assert!(desk.host.asked().is_empty(), "no request to another host");

    let mut desk = Paired::with(nothing());
    let plain = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    desk.host.port = plain.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read as _, Write as _};
        let (mut tcp, _) = plain.accept().unwrap();
        let _ = tcp.read(&mut [0; 4096]);
        let _ = tcp.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        // Open until the client has read it: a close under unread bytes is a reset.
        let _ = tcp.read(&mut [0; 4096]);
    });
    desk.fetch_library();
    let (_, body, can_retry) = desk.library_error();
    assert_eq!(
        (body.as_str(), can_retry),
        (console::console_lib_tls(), false)
    );
}

/// The game of a stream is ended by its id, for the profile that plays, and a host that does not end
/// it says why in the sentence of any other request.
#[test]
fn a_streams_game_is_ended_on_its_host() {
    let desk = Paired::with(TestHost::start(|_| json(200, "{}")));
    let certs = store::mgmt_certs(desk.host.pin, None);
    let end = |port, profile| end_game(("127.0.0.1", port), certs, "steam:1", profile);
    assert_eq!(end(desk.host.port, Some("p1")), GameEnd::Ended);
    assert_eq!(end(desk.host.port, None), GameEnd::Ended);
    let asked = desk.host.asked();
    let lines: Vec<_> = asked.iter().map(|a| a.line.as_str()).collect();
    assert_eq!(
        lines,
        ["POST /api/v1/game/end?as=p1", "POST /api/v1/game/end"]
    );
    let said: serde_json::Value = serde_json::from_str(&asked[0].body).expect("JSON");
    assert_eq!(said["app_id"], "steam:1");
    assert_eq!(asked[0].device, Some(desk.device()));
    let gone = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = gone.local_addr().expect("its number").port();
    drop(gone);
    let why = phrase(console::console_lib_unreachable());
    assert_eq!(end(port, None), GameEnd::Failed(why));
}

/// Every request a console makes of a host goes to the management port. The stream port of the
/// same host hears nothing, even though the console knows it.
#[test]
fn no_request_dials_the_stream_port() {
    write_logs();
    let id = format!("{}-route", uid());
    let mut desk = Paired::with(TestHost::start(move |asked| {
        let cover = json!({"portrait": "/api/v1/library/art/route"});
        match asked.line.as_str() {
            line if line.contains("/library/page") => json(404, "{}"),
            line if line.contains("/library/art") => reply(200, "image/jpeg", jpeg()),
            "GET /api/v1/library" => json(200, json!([title(&id, cover)])),
            "GET /api/v1/actions" => json(200, r#"{"actions": []}"#),
            "GET /api/v1/profiles/enumerate" => json(200, "[]"),
            _ => json(200, "{}"),
        }
    }));
    desk.fetch_library();
    desk.asked(3);
    desk.host_action("power.sleep");
    desk.asked(4);
    desk.fetch_profiles();
    desk.asked(5);
    desk.fetch_avatar("/api/v1/profiles/p1/avatar");
    desk.asked(6);
    desk.wake_profile("p1");
    desk.asked(7);
    desk.set_screen(DisplayTarget::Own, None);
    desk.asked(9);
    desk.send_logs();
    desk.asked(10);
    let (identity, pin) = store::mgmt_certs(desk.host.pin, None);
    power::probe_rights("127.0.0.1", desk.host.port, identity, pin).expect("the actions");

    let row = desk.row();
    assert_eq!(
        desk.host.lines(),
        [
            "GET /api/v1/library/page?limit=200",
            "GET /api/v1/library",
            "GET /api/v1/library/art/route",
            "POST /api/v1/actions/power.sleep",
            "GET /api/v1/profiles/enumerate",
            "GET /api/v1/profiles/p1/avatar",
            "POST /api/v1/profiles/p1/wake",
            &format!("PUT /api/v1/display/clients/{row}"),
            "GET /api/v1/display/targets",
            "POST /api/v1/client-logs",
            "GET /api/v1/actions",
        ]
    );
    assert!(!desk.host.stream_port_dialled());
}
