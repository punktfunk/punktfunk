//! The door as a router: what it answers itself, what it passes to the owner's host, and
//! what a device's call reaches as that device. The seats are a fake that records every call.

use super::*;
use crate::seats::hosts::{Answer, Forwarded, Seats, Target};
use crate::seats::Snapshot;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

const OWNER_SEAT: &str = "0123456789abcdef0123456789abcdef";
const KID_SEAT: &str = "fedcba9876543210fedcba9876543210";

/// A seat row as the supervisor lists it; `owner` marks the box owner's.
fn seat(id: &str, owner: bool, mgmt_port: u16) -> pf_seats::Seat {
    serde_json::from_value(serde_json::json!({
        "id": id, "name": if owner { "Enrico" } else { "Kid" }, "account": "pf_seat",
        "display_slot": 12, "native_port": 9778, "mgmt_port": mgmt_port, "owner": owner,
        "runtime": { "state": "running" },
    }))
    .unwrap()
}

/// Seats that answer what they were told to and remember what was asked.
pub(super) struct FakeSeats {
    snapshot: Arc<Snapshot>,
    /// Target path → status and JSON body.
    answers: BTreeMap<String, (u16, Vec<u8>)>,
    /// Scripted answers returned in order for a target path before falling back to `answers`.
    scripted: Mutex<BTreeMap<String, VecDeque<Answer>>>,
    calls: Mutex<Vec<(Target, Forwarded)>>,
    /// The supervisor lists no owner row.
    no_owner: bool,
    /// The host every call reaches instead of `answers`.
    relay: Option<Router>,
    /// Device fingerprint → the door's records of where it sent that device, oldest first.
    sent: BTreeMap<String, Vec<crate::seats::sent::Sent>>,
    /// How long each call takes.
    hold: Option<std::time::Duration>,
    /// Calls running now, and the most that ran at once.
    running: (AtomicUsize, AtomicUsize),
}

impl FakeSeats {
    pub(super) fn new(snapshot: Snapshot) -> Arc<Self> {
        Arc::new(FakeSeats {
            snapshot: Arc::new(snapshot),
            answers: BTreeMap::new(),
            scripted: Mutex::new(BTreeMap::new()),
            calls: Mutex::new(Vec::new()),
            no_owner: false,
            relay: None,
            sent: BTreeMap::new(),
            hold: None,
            running: (AtomicUsize::new(0), AtomicUsize::new(0)),
        })
    }

    fn holding(mut self: Arc<Self>, hold: std::time::Duration) -> Arc<Self> {
        Arc::get_mut(&mut self).unwrap().hold = Some(hold);
        self
    }

    /// The most calls that ran at once.
    fn peak(&self) -> usize {
        self.running.1.load(Ordering::SeqCst)
    }

    /// The door sends `fp` to `seat`: a newer redirect supersedes the device's older records.
    fn sent(mut self: Arc<Self>, fp: &str, seat: &str) -> Arc<Self> {
        let records = Arc::get_mut(&mut self).unwrap().sent.entry(fp.into());
        let records = records.or_default();
        for older in records.iter_mut() {
            older.superseded = true;
        }
        records.push(crate::seats::sent::Sent {
            seat: seat.into(),
            since_unix: 1,
            superseded: false,
        });
        self
    }

    /// The hold of `fp`'s record for `seat` ends.
    fn ended(mut self: Arc<Self>, fp: &str, seat: &str) -> Arc<Self> {
        let records = Arc::get_mut(&mut self).unwrap().sent.get_mut(fp).unwrap();
        records.retain(|s| s.seat != seat);
        self
    }

    fn without_owner(mut self: Arc<Self>) -> Arc<Self> {
        Arc::get_mut(&mut self).unwrap().no_owner = true;
        self
    }

    fn relaying(mut self: Arc<Self>, host: Router) -> Arc<Self> {
        Arc::get_mut(&mut self).unwrap().relay = Some(host);
        self
    }

    fn answering(self: Arc<Self>, target: &str, status: u16, body: serde_json::Value) -> Arc<Self> {
        self.answering_bytes(target, status, body.to_string().into_bytes())
    }

    fn answering_bytes(mut self: Arc<Self>, target: &str, status: u16, body: Vec<u8>) -> Arc<Self> {
        Arc::get_mut(&mut self)
            .unwrap()
            .answers
            .insert(target.into(), (status, body));
        self
    }

    fn answering_seq(self: Arc<Self>, target: &str, answers: Vec<Answer>) -> Arc<Self> {
        self.scripted
            .lock()
            .unwrap()
            .insert(target.into(), answers.into());
        self
    }

    fn calls(&self) -> Vec<(Target, Forwarded)> {
        self.calls.lock().unwrap().clone()
    }
}

impl Seats for FakeSeats {
    fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&self.snapshot)
    }

    fn ledger(&self) -> Snapshot {
        (*self.snapshot).clone()
    }

    fn ask(
        &self,
        _: pf_seats::ipc::Command,
    ) -> Result<pf_seats::ipc::CommandResult, pf_seats::ipc::ApiError> {
        Err(pf_seats::ipc::ApiError::new(
            pf_seats::ipc::ErrorCode::Transport,
            "no supervisor in this test",
        ))
    }

    fn sent_to(&self, fp: &str) -> Vec<crate::seats::sent::Sent> {
        self.sent.get(fp).cloned().unwrap_or_default()
    }

    fn call(&self, target: &Target, call: Forwarded, _: &crate::seats::Turn) -> Answer {
        let stream = call.stream;
        let path = call.target.clone();
        self.calls
            .lock()
            .unwrap()
            .push((target.clone(), call.clone()));
        if let Some(hold) = self.hold {
            let now = self.running.0.fetch_add(1, Ordering::SeqCst) + 1;
            self.running.1.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(hold);
            self.running.0.fetch_sub(1, Ordering::SeqCst);
        }
        if let Some(host) = &self.relay {
            return relay(host, call);
        }
        if self.no_owner && *target == Target::Owner {
            return Answer::NoSeat;
        }
        if stream {
            return Answer::Stream(
                200,
                Some("text/event-stream".into()),
                Body::from("event: pad.state\ndata: {}\n\n"),
            );
        }
        if let Some(answer) = self
            .scripted
            .lock()
            .unwrap()
            .get_mut(&path)
            .and_then(VecDeque::pop_front)
        {
            return answer;
        }
        match self.answers.get(&path) {
            Some((status, body)) => {
                Answer::Reply(*status, Some("application/json".into()), body.clone())
            }
            None => Answer::Reply(404, None, Vec::new()),
        }
    }
}

/// `call` as a seat host gets it from the door: the request [`Forwarded::request`] builds, with
/// that host's token, from loopback. Blocking, as [`Seats::call`] is.
fn relay(host: &Router, call: Forwarded) -> Answer {
    let uri = format!("/api/v1/{}", call.target);
    let mut req = call
        .request(uri, "Bearer test-secret")
        .unwrap()
        .map(Body::from);
    req.extensions_mut()
        .insert(PeerAddr("127.0.0.1:40001".parse().unwrap()));
    tokio::runtime::Handle::current().block_on(async {
        let resp = host.clone().oneshot(req).await.unwrap();
        let status = resp.status().as_u16();
        let content_type = resp
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        Answer::Reply(status, content_type, bytes.to_vec())
    })
}

/// A box with the owner's row running and one seat of its own, `device` playing on the kid's.
pub(super) fn box_snapshot(device: Option<&str>) -> Snapshot {
    let mut occupants = BTreeMap::new();
    let mut statuses = BTreeMap::new();
    if let Some(fp) = device {
        let row = serde_json::json!({
            "id": 3, "plane": "native", "phase": "streaming", "client": &fp[..12],
            "client_name": "Kid's Deck", "mode": "1280x800@60", "hdr": false, "join": false,
            "muted": false, "pads": [], "uptime_s": 10,
        });
        statuses.insert(
            KID_SEAT.to_string(),
            serde_json::json!({
                "video_streaming": true, "audio_streaming": true, "active_sessions": 1, "vr": true,
                "sessions": [row], "games": [{"session_id": 3, "client": &fp[..12], "title": "Hades", "state": "running"}],
                "downloads": [{"id": "steam:1145360", "title": "Hades"}],
                "session": {"width": 1280, "height": 800, "fps": 60},
            }),
        );
        occupants.insert(
            KID_SEAT.to_string(),
            vec![crate::seats::Occupant {
                client: fp[..12].to_string(),
                name: Some("Kid's Deck".into()),
            }],
        );
    }
    Snapshot {
        on: true,
        single_session: false,
        seats: vec![seat(OWNER_SEAT, true, 47991), seat(KID_SEAT, false, 47992)],
        occupants,
        statuses,
        failed_lately: Default::default(),
    }
}

/// A pairing store with `fps` paired, full control each.
fn paired(fps: &[&str]) -> Arc<crate::native_pairing::NativePairing> {
    let np = crate::native_pairing::NativePairing::load_with(
        Some(crate::test_support::scratch().join("pf-door.json")),
        None,
        false,
    )
    .unwrap();
    for (n, fp) in fps.iter().enumerate() {
        np.add(&format!("device {n}"), fp).unwrap();
    }
    Arc::new(np)
}

fn admin_door(seats: Arc<FakeSeats>) -> Router {
    test_app_door(test_state(), None, seats)
}

#[tokio::test]
async fn the_door_passes_an_admin_call_to_the_owner_s_host() {
    let seats = FakeSeats::new(box_snapshot(None)).answering(
        "gpus",
        200,
        serde_json::json!({"gpus": [{"id": "amd"}]}),
    );
    let app = admin_door(seats.clone());
    let (status, body) = send(&app, get_req("/api/v1/gpus")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["gpus"][0]["id"], "amd",
        "the owner's answer, as it came"
    );
    let calls = seats.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, Target::Owner);
    assert_eq!(calls[0].1.method, "GET");
    assert_eq!(calls[0].1.target, "gpus");
    assert_eq!(calls[0].1.device, None);
    assert!(calls[0].1.start, "a console call wakes the owner's session");
}

/// With no owner row the owner's calls are refused, never answered from the door's own files.
#[tokio::test]
async fn without_an_owner_row_the_owner_s_calls_are_refused() {
    let seats = FakeSeats::new(box_snapshot(None)).without_owner();
    let app = admin_door(seats.clone());
    let (status, _) = send(&app, get_req("/api/v1/hooks")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let patch = json_req(
        Method::PATCH,
        "/api/v1/host/settings",
        serde_json::json!({"encoder": "auto"}),
    );
    let (status, _) = send(&app, patch).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "an owner's row");
}

/// The door runs no seat, and passes the ask for an invited device's path to nobody.
#[tokio::test]
async fn the_door_opens_no_invite_path() {
    use super::invites::{open_path, path_body, state_with};
    let seats = FakeSeats::new(box_snapshot(None));
    let state = state_with("invite.example.org", None);
    let app = test_app_door(state, None, seats.clone());
    let (status, body) = open_path(&app, path_body("192.0.2.9:9770", "192.0.2.7:40112")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "invite_path_not_seat");
    assert!(seats.calls().is_empty());
}

#[tokio::test]
async fn the_door_answers_its_own_routes_itself() {
    let seats = FakeSeats::new(box_snapshot(None));
    let app = admin_door(seats.clone());
    for own in [
        "/api/v1/native/pending",
        "/api/v1/profiles",
        "/api/v1/actions",
    ] {
        let (status, _) = send(&app, get_req(own)).await;
        assert_ne!(status, StatusCode::BAD_GATEWAY, "{own} is the door's");
    }
    assert!(seats.calls().is_empty(), "nothing left the door");
}

/// A plugin's token holds on the door; its calls never carry to another host.
#[tokio::test]
async fn a_plugin_s_call_never_leaves_the_door() {
    let seats = FakeSeats::new(box_snapshot(None));
    let app = admin_door(seats.clone());
    let req = with_bearer(get_req("/api/v1/gpus"), "plugin-secret");
    let (status, _) = send(&app, req).await;
    assert_eq!(status, StatusCode::OK);
    assert!(seats.calls().is_empty());
}

#[tokio::test]
async fn a_dot_segment_never_leaves_the_door() {
    let seats = FakeSeats::new(box_snapshot(None));
    let app = admin_door(seats.clone());
    let (status, _) = send(&app, get_req("/api/v1/plugins/x/ui/%2e%2e/native/clients")).await;
    assert_ne!(status, StatusCode::OK);
    assert!(seats.calls().is_empty());
}

/// The device plays on the kid's seat: its End game from the LAN reaches that host, vouched as
/// the device.
#[tokio::test]
async fn a_device_s_own_play_reaches_its_seat_as_that_device() {
    let fp = "aa11bb22cc33dd44ee55ff6600112233445566778899aabbccddeeff00112233";
    let np = paired(&[fp]);
    let seats = FakeSeats::new(box_snapshot(Some(fp)))
        .sent(fp, KID_SEAT)
        .answering("game/end", 200, serde_json::json!({"ended": true}));
    let app = test_app_door(test_state(), Some(np), seats.clone());
    let mut req = json_req(Method::POST, "/api/v1/game/end", serde_json::json!({}));
    req.extensions_mut()
        .insert(PeerAddr("192.168.1.50:40000".parse().unwrap()));
    req.extensions_mut()
        .insert(PeerCertFingerprint(Some(fp.to_string())));
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let calls = seats.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, Target::Seat(KID_SEAT.into()));
    assert_eq!(calls[0].1.device.as_deref(), Some(fp));
    assert_eq!(calls[0].1.target, "game/end");
}

/// Its screen picker reads the screens of the seat it plays on, as that device, and wakes no
/// seat: the door has no screens of its own.
#[tokio::test]
async fn a_device_s_screen_picker_reads_its_seat() {
    let fp = "aa11bb22cc33dd44ee55ff6600112233445566778899aabbccddeeff00112233";
    let np = paired(&[fp]);
    let seats = FakeSeats::new(box_snapshot(Some(fp)))
        .sent(fp, KID_SEAT)
        .answering("display/targets", 200, serde_json::json!({"targets": []}));
    let app = test_app_door(test_state(), Some(np), seats.clone());
    let mut req = get_req("/api/v1/display/targets");
    req.extensions_mut()
        .insert(PeerCertFingerprint(Some(fp.to_string())));
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let calls = seats.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, Target::Seat(KID_SEAT.into()));
    assert_eq!(calls[0].1.device.as_deref(), Some(fp));
    assert!(!calls[0].1.start, "a device's read wakes no seat");
}

/// A burst of one device's calls to its seat runs four at a time on the door's blocking
/// threads; the rest wait their turn and are answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_s_calls_to_one_seat_take_four_threads_at_most() {
    let fp = "ab11bb22cc33dd44ee55ff6600112233445566778899aabbccddeeff00112233";
    // A seat no other test sends to: every test in the process shares the turns.
    let seat_id = "a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5";
    let seats = FakeSeats::new(box_snapshot(None))
        .sent(fp, seat_id)
        .holding(std::time::Duration::from_millis(50))
        .answering("display/targets", 200, serde_json::json!({"targets": []}));
    let app = test_app_door(test_state(), Some(paired(&[fp])), seats.clone());
    let burst = (0..12).map(|_| {
        let mut req = get_req("/api/v1/display/targets");
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(fp.to_string())));
        app.clone().oneshot(req)
    });
    for resp in futures_util::future::join_all(burst).await {
        assert_eq!(resp.unwrap().status(), StatusCode::OK);
    }
    assert_eq!(seats.calls().len(), 12);
    assert!(seats.peak() <= 4, "{} calls at once", seats.peak());
}

/// A device's call goes to the seat the door sent it to. Another seat that lists the device,
/// as any seat's player can make it do, takes none of its calls.
#[tokio::test]
async fn a_device_s_call_goes_to_the_seat_the_door_sent_it_to() {
    let fp = "aa11bb22cc33dd44ee55ff6600112233445566778899aabbccddeeff00112233";
    let picker = |seats: &Arc<FakeSeats>| {
        let app = test_app_door(test_state(), Some(paired(&[fp])), seats.clone());
        let mut req = get_req("/api/v1/display/targets");
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(fp.to_string())));
        app.oneshot(req)
    };
    // The kid's seat lists the device; the door sent it to the owner's row.
    let seats = FakeSeats::new(box_snapshot(Some(fp))).sent(fp, OWNER_SEAT);
    picker(&seats).await.unwrap();
    let to: Vec<_> = seats.calls().into_iter().map(|(to, _)| to).collect();
    assert_eq!(to, [Target::Seat(OWNER_SEAT.into())]);
    // Sent nowhere: the kid's seat still takes nothing.
    let seats = FakeSeats::new(box_snapshot(Some(fp)));
    picker(&seats).await.unwrap();
    let kid = Target::Seat(KID_SEAT.into());
    assert!(seats.calls().iter().all(|(to, _)| *to != kid));
}

/// A device's install, pause and removal reach the owner's host as that device, wherever it
/// plays: the owner's plugins download into the box's shared game files.
#[tokio::test]
async fn a_device_s_install_reaches_the_owner_s_host_as_that_device() {
    let fp = "aa11bb22cc33dd44ee55ff6600112233445566778899aabbccddeeff00112233";
    let np = paired(&[fp]);
    for plays in [Some(fp), None] {
        let seats = FakeSeats::new(box_snapshot(plays)).answering(
            "library/install/steam:570",
            202,
            serde_json::json!({"id": "steam:570"}),
        );
        let app = test_app_door(test_state(), Some(np.clone()), seats.clone());
        let calls = [
            (Method::POST, "/api/v1/library/install/steam:570"),
            (Method::DELETE, "/api/v1/library/install/steam:570"),
            (Method::POST, "/api/v1/library/install/steam:570/pause"),
        ];
        for (method, path) in calls {
            let mut req = axum::http::Request::builder()
                .method(method)
                .uri(path)
                .body(Body::empty())
                .unwrap();
            req.extensions_mut()
                .insert(PeerCertFingerprint(Some(fp.to_string())));
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_ne!(resp.status(), StatusCode::CONFLICT, "{path}");
        }
        let calls = seats.calls();
        assert_eq!(calls.len(), 3);
        for (target, call) in &calls {
            assert_eq!(*target, Target::Owner, "{}", call.target);
            assert_eq!(call.device.as_deref(), Some(fp), "never as the operator");
        }
        assert_eq!(calls[0].1.method, "POST");
        assert_eq!(calls[2].1.target, "library/install/steam:570/pause");
    }
}

/// The owner's host answers a vouched install as the device: its grant decides, and a device
/// it holds no pairing for gets nothing. The admin token alone is the operator.
#[tokio::test]
async fn a_vouched_install_is_the_device_s_never_the_operator_s() {
    use punktfunk_core::quic::{GRANT_GAMEPAD, GRANT_LAUNCH};
    let (pad, deck) = (
        "1111111111111111111111111111111111111111111111111111111111111111",
        "2222222222222222222222222222222222222222222222222222222222222222",
    );
    let unpaired = "3333333333333333333333333333333333333333333333333333333333333333";
    let np = crate::native_pairing::NativePairing::load_with(
        Some(crate::test_support::scratch().join("pf-vouched.json")),
        None,
        false,
    )
    .unwrap();
    let access = |grants| {
        Some(crate::native_pairing::Access {
            grants,
            expires_unix: None,
            until_disconnect: false,
        })
    };
    np.add_with_access("pad", pad, access(GRANT_GAMEPAD))
        .unwrap();
    np.add_with_access("deck", deck, access(GRANT_GAMEPAD | GRANT_LAUNCH))
        .unwrap();
    let app = test_app_native(test_state(), Arc::new(np));
    let install = |device: Option<&str>| {
        let mut req = axum::http::Request::post("/api/v1/library/install/custom:no-such")
            .body(Body::empty())
            .unwrap();
        if let Some(fp) = device {
            let value = axum::http::HeaderValue::from_str(fp).unwrap();
            req.headers_mut()
                .insert(crate::mgmt::auth::VOUCH_HEADER, value);
        }
        req
    };
    let (status, body) = send(&app, install(Some(pad))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "device_not_allowed_to_start_games");
    let (status, _) = send(&app, install(Some(deck))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "past the grant");
    let (status, _) = send(&app, install(Some(unpaired))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = send(&app, install(None)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the operator");
}

/// A player with the launch grant and a guest without it, paired on the door and the owner's host
/// alike, and the owner's host behind a door that passes every call there. `plays`: the door
/// sent the player to the kid's seat, and it streams there.
fn desk_door(store: &str, plays: bool) -> (Router, Arc<FakeSeats>, String, String) {
    use punktfunk_core::quic::{GRANT_GAMEPAD, GRANT_LAUNCH};
    let (player, guest) = ("a1".repeat(32), "b2".repeat(32));
    let path = crate::test_support::scratch().join(store);
    let np = crate::native_pairing::NativePairing::load_with(Some(path), None, false).unwrap();
    let access = |grants| {
        Some(crate::native_pairing::Access {
            grants,
            expires_unix: None,
            until_disconnect: false,
        })
    };
    np.add_with_access("player", &player, access(GRANT_GAMEPAD | GRANT_LAUNCH))
        .unwrap();
    np.add_with_access("guest", &guest, access(GRANT_GAMEPAD))
        .unwrap();
    let np = Arc::new(np);
    let owner = test_app_native(test_state(), np.clone());
    let snapshot = box_snapshot(plays.then_some(player.as_str()));
    let mut seats = FakeSeats::new(snapshot).relaying(owner);
    if plays {
        seats = seats.sent(&player, KID_SEAT);
    }
    let door = test_app_door(test_state(), Some(np), seats.clone());
    (door, seats, player, guest)
}

/// `method` `path` from `peer`, as device `fp` by its certificate, with no bearer beside it.
async fn as_device(
    app: &Router,
    path: &str,
    body: serde_json::Value,
    peer: &str,
    fp: &str,
    headers: &[(&'static str, &str)],
) -> (StatusCode, serde_json::Value) {
    let mut req = json_req(Method::POST, path, body);
    req.extensions_mut().insert(PeerAddr(peer.parse().unwrap()));
    req.extensions_mut()
        .insert(PeerCertFingerprint(Some(fp.to_string())));
    for (name, value) in headers {
        let value = axum::http::HeaderValue::from_str(value).unwrap();
        req.headers_mut().insert(*name, value);
    }
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

/// The box's own client starts a title on the box's screen through the door: the owner's host
/// gets it as that device, with the door's word on loopback, taken from the door's own transport.
/// A LAN device with the grant is not this device there, though it sent the door's headers
/// itself; a loopback device without the grant may not start games.
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread")]
async fn a_desk_launch_reaches_the_owner_s_host_with_the_door_s_word_on_loopback() {
    use crate::mgmt::auth::{LOOPBACK_HEADER, VOUCH_HEADER};
    let _dir = ConfigDirOverride::new();
    let (app, seats, player, guest) = desk_door("pf-door-desk-launch.json", false);
    let (here, lan) = ("127.0.0.1:40000", "192.168.1.50:40000");
    let body = serde_json::json!({ "app_id": "custom:no-such-door-title" });
    // The LAN device sends the door's own headers, naming itself and loopback.
    let spoof = [(VOUCH_HEADER, player.as_str()), (LOOPBACK_HEADER, "1")];
    let none = &spoof[..0];
    let cases = [
        (
            here,
            &player,
            none,
            StatusCode::NOT_FOUND,
            "local_no_such_game",
        ),
        (
            lan,
            &player,
            &spoof[..],
            StatusCode::FORBIDDEN,
            "local_not_this_device",
        ),
        (
            here,
            &guest,
            none,
            StatusCode::FORBIDDEN,
            "device_not_allowed_to_start_games",
        ),
    ];
    for (peer, fp, headers, want, code) in cases {
        let path = "/api/v1/game/launch";
        let (status, got) = as_device(&app, path, body.clone(), peer, fp, headers).await;
        assert_eq!(status, want, "{peer} {code}: {got}");
        assert_eq!(got["code"], code, "{peer}");
    }

    let calls = seats.calls();
    let seen: Vec<_> = calls
        .iter()
        .map(|(to, c)| (to.clone(), c.target.as_str(), c.device.as_deref(), c.local))
        .collect();
    let launch = "game/launch";
    assert_eq!(
        seen,
        [
            (Target::Owner, launch, Some(player.as_str()), true),
            (Target::Owner, launch, Some(player.as_str()), false),
            (Target::Owner, launch, Some(guest.as_str()), true),
        ]
    );
}

/// End game from the box's own client reaches the owner's host, where the desk's game plays, and
/// ends it; the same device from the LAN reaches the seat it plays on, and ends no desk game.
#[cfg(target_os = "linux")]
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread")]
async fn end_game_from_this_machine_reaches_the_desk_behind_the_door() {
    use crate::desk::lease_tests::{launch, state, target, wait_for};
    let _dir = ConfigDirOverride::new();
    let (app, seats, player, _) = desk_door("pf-door-desk-end.json", true);
    let id = "custom:door-desk-end";
    launch(target(id, "sleep 60"));
    let up = crate::gamelease::SHIM_WINDOW + std::time::Duration::from_secs(5);
    wait_for(id, Some("running"), up);
    let (path, body) = ("/api/v1/game/end", serde_json::json!({ "app_id": id }));

    let lan = "192.168.1.50:40000";
    let (status, got) = as_device(&app, path, body.clone(), lan, &player, &[]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{got}");
    assert_eq!(state(id), Some("running"), "a LAN call ends no desk game");
    let here = "127.0.0.1:40000";
    let (status, got) = as_device(&app, path, body, here, &player, &[]).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["ended"], 1);
    wait_for(id, None, std::time::Duration::from_secs(15));

    let calls = seats.calls();
    let seen: Vec<_> = calls.iter().map(|(to, c)| (to.clone(), c.local)).collect();
    let kid = Target::Seat(KID_SEAT.into());
    assert_eq!(seen, [(kid, false), (Target::Owner, true)]);
}

/// The door answers a profile's view of the library from its own copy, for the console and
/// for a device alike.
#[tokio::test]
async fn the_door_answers_a_profile_s_library_itself() {
    let fp = "aa11bb22cc33dd44ee55ff6600112233445566778899aabbccddeeff00112233";
    let seats = FakeSeats::new(box_snapshot(None));
    let tmp = tempfile::tempdir().unwrap();
    let row = |id: &str| serde_json::json!({"id": id, "display_name": id, "os_account": {"kind": "operator"}});
    let profiles = serde_json::json!({"profiles": [row("000000000001"), row("a1a1a1a1a1a1")]});
    let state = super::profile_view::profiles_state(tmp.path(), profiles);
    let app = test_app_door(state, Some(paired(&[fp])), seats.clone());
    for path in [
        "/api/v1/library?as=a1a1a1a1a1a1",
        "/api/v1/library/page?as=a1a1a1a1a1a1",
    ] {
        let (status, _) = send(&app, get_req(path)).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let mut req = get_req(path);
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(fp.to_string())));
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{path}, a device");
    }
    assert!(seats.calls().is_empty(), "nothing left the door");
}

/// The seats' sessions, games and downloads are on the door's `/status`; a device sees the
/// others' rows without their identity.
#[tokio::test]
async fn status_carries_the_seats_sessions() {
    let fp = "aa11bb22cc33dd44ee55ff6600112233445566778899aabbccddeeff00112233";
    let other = "0000000000000000000000000000000000000000000000000000000000000000";
    let np = paired(&[fp, other]);
    let seats = FakeSeats::new(box_snapshot(Some(fp)));
    let app = test_app_door(test_state(), Some(np), seats.clone());

    // Other tests register sessions in this process: look for the seat's rows, not at [0].
    let rows = |body: &serde_json::Value, key: &str| -> Vec<serde_json::Value> {
        body[key].as_array().cloned().unwrap_or_default()
    };
    let (status, body) = send(&app, get_req("/api/v1/status")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["active_sessions"].as_u64().unwrap() >= 1);
    assert!(rows(&body, "sessions")
        .iter()
        .any(|r| r["client_name"] == "Kid's Deck"));
    assert!(rows(&body, "games").iter().any(|r| r["title"] == "Hades"));
    assert!(rows(&body, "downloads")
        .iter()
        .any(|r| r["id"] == "steam:1145360"));
    assert_eq!(body["video_streaming"], true);
    assert!(
        body.get("vr").is_none(),
        "the seat's answer, not the door's"
    );
    assert!(
        !body["session"].is_null(),
        "a representative, as on one host"
    );
    assert!(
        seats.calls().is_empty(),
        "status is the door's, from its snapshot"
    );

    let cert = |fp: &str| {
        let mut req = get_req("/api/v1/status");
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(fp.to_string())));
        req
    };
    let resp = app.clone().oneshot(cert(fp)).await.unwrap();
    let body: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(
        rows(&body, "games").iter().any(|r| r["title"] == "Hades"),
        "its own game, to resume"
    );
    let resp = app.clone().oneshot(cert(other)).await.unwrap();
    let body: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(
        body["active_sessions"].as_u64().unwrap() >= 1,
        "the row counts"
    );
    let kid = rows(&body, "sessions")
        .into_iter()
        .find(|r| r["id"] == 3)
        .expect("the seat's row");
    assert_eq!(kid["client"], "", "without the other device's identity");
    assert!(kid.get("client_name").is_none());
}

#[tokio::test]
async fn diagnostics_merge_the_owner_s_report() {
    let seats = FakeSeats::new(box_snapshot(None)).answering(
        "diagnostics",
        200,
        serde_json::json!({"ran_at_unix": 5, "checks": [{
            "id": "plugin_sandbox", "status": "fail", "severity": "critical",
            "summary": "no bwrap", "impact": "no plugins", "params": {}, "source": "startup",
        }]}),
    );
    let app = admin_door(seats.clone());
    let (status, body) = send(&app, get_req("/api/v1/diagnostics")).await;
    assert_eq!(status, StatusCode::OK);
    let sandbox = body["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "plugin_sandbox")
        .expect("the owner's check");
    assert_eq!(sandbox["status"], "fail");
    assert!(!seats.calls()[0].1.start, "a health check wakes nobody");
}

/// The owner's host streamed the session; the door adds what only it holds.
#[tokio::test]
async fn an_export_adds_the_door_s_log_to_the_owner_s_zip() {
    let mut owner_s = crate::telemetry::export::Export::new();
    owner_s.add("host-debug.log", b"the owner's lines").unwrap();
    let seats = FakeSeats::new(box_snapshot(None)).answering_bytes(
        "diagnostics/export?session=4",
        200,
        owner_s.finish().unwrap(),
    );
    let app = admin_door(seats.clone());
    let (status, zip) = send_raw(&app, get_req("/api/v1/diagnostics/export?session=4")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(files(zip), ["door-debug.log", "host-debug.log"]);
    assert!(!seats.calls()[0].1.start, "an export wakes nobody");
}

/// The names in a zip.
fn files(zip: Vec<u8>) -> Vec<String> {
    let zip = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
    let mut names: Vec<_> = zip.file_names().map(|n| n.unwrap().to_string()).collect();
    names.sort();
    names
}

/// A session on a seat is reported by that seat's host, on a door and on a box that streams
/// itself. This host adds its own log. A seat's refusal keeps no type a browser renders.
#[tokio::test]
async fn an_export_about_a_seat_s_session_is_its_host_s() {
    const KID: &str = "a1b2c3d4e5f6";
    let tmp = tempfile::tempdir().unwrap();
    let mut seat_s = crate::telemetry::export::Export::new();
    seat_s.add("host-debug.log", b"the seat's lines").unwrap();
    let seat_s = seat_s.finish().unwrap();
    for door in [true, false] {
        let seats = FakeSeats::new(box_snapshot(None))
            .answering_bytes("diagnostics/export?session=4", 200, seat_s.clone())
            .answering_bytes("diagnostics/export?session=5", 404, b"<script>".to_vec());
        let state = super::profile_view::profiles_state(
            tmp.path(),
            serde_json::json!({"profiles": [{"id": KID, "display_name": "Kid",
                "os_account": {"kind": "seat", "seat": KID_SEAT}}]}),
        );
        let app = match door {
            true => test_app_door(state, None, seats.clone()),
            false => test_app_box(state, None, seats.clone()),
        };
        let ask = |session: u32, profile: &str| {
            let query = format!("session={session}&seat={profile}");
            get_req(&format!("/api/v1/diagnostics/export?{query}"))
        };
        let (status, zip) = send_raw(&app, ask(4, KID)).await;
        assert_eq!(status, StatusCode::OK);
        let own = if door {
            "door-debug.log"
        } else {
            "box-debug.log"
        };
        assert_eq!(files(zip), [own, "host-debug.log"]);
        let (to, call) = seats.calls().remove(0);
        assert_eq!((to, call.start), (Target::Seat(KID_SEAT.into()), false));

        let mut gone = ask(5, KID);
        let bearer = axum::http::HeaderValue::from_static("Bearer test-secret");
        (gone.headers_mut()).insert(axum::http::header::AUTHORIZATION, bearer);
        let gone = app.clone().oneshot(gone).await.unwrap();
        assert_eq!(gone.status(), StatusCode::NOT_FOUND);
        let policy = gone.headers().get("content-security-policy").unwrap();
        assert_eq!(policy, "sandbox");
        let asked = seats.calls().len();
        let (status, _) = send_raw(&app, ask(4, "0f0f0f0f0f0f")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(seats.calls().len(), asked, "no such profile, no call");
    }
}

/// An export about the whole box has the log of each seat that runs, page by page. A seat that is
/// down is left out, and nothing starts it.
#[tokio::test]
async fn an_export_about_the_box_has_its_seats_logs() {
    let line = |seq: u64| {
        serde_json::json!({"seq": seq, "ts_ms": 0, "level": "INFO", "target": "seat",
            "msg": format!("line {seq}")})
    };
    let page = |from: u64, to: u64| {
        let entries: Vec<_> = (from..=to).map(line).collect();
        serde_json::json!({"entries": entries, "next": to, "dropped": false})
    };
    let log = format!("seats/{KID_SEAT}.log");
    for (door, down) in [(true, false), (false, false), (true, true)] {
        let mut snapshot = box_snapshot(None);
        if down {
            snapshot.seats[1].runtime.state = pf_seats::model::RuntimeState::Stopped;
        }
        let seats = FakeSeats::new(snapshot)
            .answering("logs?after=0", 200, page(1, 1000))
            .answering("logs?after=1000", 200, page(1001, 1001));
        let app = match door {
            true => admin_door(seats.clone()),
            false => test_app_box(test_state(), None, seats.clone()),
        };
        let (status, zip) = send_raw(&app, get_req("/api/v1/diagnostics/export")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(files(zip.clone()).contains(&log), !down);
        assert!(seats.calls().iter().all(|(_, call)| !call.start));
        if !down {
            let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
            let text = std::io::read_to_string(zip.by_name(&log).unwrap()).unwrap();
            assert_eq!(text.lines().count(), 1001);
            assert!(text.ends_with("line 1001\n"));
        }
    }
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn host_settings_show_the_owner_s_rows_beside_the_door_s() {
    let _dir = ConfigDirOverride::new();
    let seats = FakeSeats::new(box_snapshot(None)).answering(
        "host/settings",
        200,
        serde_json::json!({"settings": [{"id": "idle_timeout_ms", "title": "owner"}],
                           "restart_pending": [], "env_file": "/home/me/.config/punktfunk/host.env"}),
    );
    let app = admin_door(seats.clone());
    let (status, body) = send(&app, get_req("/api/v1/host/settings")).await;
    assert_eq!(status, StatusCode::OK);
    let rows = body["settings"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["id"] == "mdns" && r["title"] != "owner"),
        "the door's"
    );
    assert!(rows
        .iter()
        .any(|r| r["id"] == "idle_timeout_ms" && r["title"] == "owner"));
    assert_eq!(body["env_file"], "/home/me/.config/punktfunk/host.env");
}

/// On a door without an owner row, `PATCH /host/settings {"clipboard": ...}` stays on the door
/// and writes `seat-defaults.json`; on an owned door, `GET /host/settings` serves the door's row.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn clipboard_is_stored_on_the_door_and_written_to_seat_defaults() {
    let dir = ConfigDirOverride::new();
    let seats = FakeSeats::new(box_snapshot(None)).without_owner();
    let app = admin_door(seats.clone());
    let patch = json_req(
        Method::PATCH,
        "/api/v1/host/settings",
        serde_json::json!({"clipboard": "text"}),
    );
    let (status, body) = send(&app, patch).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = body["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "clipboard")
        .expect("clipboard row");
    assert_eq!(row["value"], "text");
    let raw = std::fs::read_to_string(dir.path().join(pf_host_config::seat_defaults::FILE))
        .expect("seat-defaults.json written");
    let defaults: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(defaults["clipboard"], "text");

    // On an owned door, GET /host/settings keeps the door's clipboard row over the owner's,
    // and PATCHes to `clipboard` (including `null` resets) are mirrored to the owner's host.
    let owned = FakeSeats::new(box_snapshot(None)).answering(
        "host/settings",
        200,
        serde_json::json!({
            "settings": [{"id": "clipboard", "title": "owner", "value": "off"}],
            "restart_pending": [],
            "env_file": "/home/me/.config/punktfunk/host.env"
        }),
    );
    let owned_app = admin_door(owned.clone());
    let (status, body) = send(&owned_app, get_req("/api/v1/host/settings")).await;
    assert_eq!(status, StatusCode::OK);
    let row = body["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "clipboard")
        .expect("clipboard row");
    assert_eq!(row["value"], "text");
    assert_ne!(row["title"], "owner");

    let off = json_req(
        Method::PATCH,
        "/api/v1/host/settings",
        serde_json::json!({"clipboard": "off"}),
    );
    let (status, _) = send(&owned_app, off).await;
    assert_eq!(status, StatusCode::OK);
    let reset = json_req(
        Method::PATCH,
        "/api/v1/host/settings",
        serde_json::json!({"clipboard": null}),
    );
    let (status, _) = send(&owned_app, reset).await;
    assert_eq!(status, StatusCode::OK);
    let mirrored: Vec<serde_json::Value> = owned
        .calls()
        .into_iter()
        .filter(|(_, c)| c.method == "PATCH")
        .map(|(_, c)| serde_json::from_slice(&c.body).unwrap())
        .collect();
    assert_eq!(
        mirrored,
        vec![
            serde_json::json!({"clipboard": "off"}),
            serde_json::json!({"clipboard": null}),
        ],
        "door mirrors clipboard writes and null resets to owner host"
    );
}

/// An upgraded door whose `seat-defaults.json` lacks `clipboard` takes over the owner's effective
/// `clipboard` value once (covering both a later console edit and a `PUNKTFUNK_CLIPBOARD` pin in
/// the owner's `host.env`), instead of reverting to the stale `host-settings.json` copied when the
/// door was first switched on.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn upgraded_door_adopts_owner_clipboard_once() {
    let dir = ConfigDirOverride::new();
    // Simulate a door switched on earlier: its host-settings.json has a stale "files" copy, and
    // its seat-defaults.json predates the `clipboard` key.
    std::fs::write(
        dir.path().join("host-settings.json"),
        r#"{"clipboard":"files"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join(pf_host_config::seat_defaults::FILE),
        r#"{"end_on_game_exit":true,"dualsense_usbip":false}"#,
    )
    .unwrap();
    pf_host_config::reload();
    assert_eq!(
        pf_host_config::config().clipboard,
        pf_host_config::ClipboardPolicy::Files
    );

    // The owner later turned Shared clipboard off (or pinned PUNKTFUNK_CLIPBOARD=off in host.env).
    let seats = FakeSeats::new(box_snapshot(None)).answering(
        "host/settings",
        200,
        serde_json::json!({
            "settings": [{"id": "clipboard", "value": "off", "source": "env", "title": "owner"}],
            "restart_pending": [],
            "env_file": "/home/me/.config/punktfunk/host.env"
        }),
    );
    let app = admin_door(seats.clone());

    // First GET adopts the owner's effective value ("off") onto the door and into seat-defaults.
    let (status, body) = send(&app, get_req("/api/v1/host/settings")).await;
    assert_eq!(status, StatusCode::OK);
    let row = body["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "clipboard")
        .expect("clipboard row");
    assert_eq!(row["value"], "off", "door adopted owner's off policy");
    let raw = std::fs::read_to_string(dir.path().join(pf_host_config::seat_defaults::FILE))
        .expect("seat-defaults.json updated");
    let defaults: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(defaults["clipboard"], "off");
    assert_eq!(
        pf_host_config::config().clipboard,
        pf_host_config::ClipboardPolicy::Off
    );

    // Once adopted, an explicit PATCH on the door wins and is not overwritten by later GETs.
    let patch = json_req(
        Method::PATCH,
        "/api/v1/host/settings",
        serde_json::json!({"clipboard": "text"}),
    );
    let (status, body) = send(&app, patch).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(&app, get_req("/api/v1/host/settings")).await;
    assert_eq!(status, StatusCode::OK);
    let row = body["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "clipboard")
        .expect("clipboard row");
    assert_eq!(
        row["value"], "text",
        "door keeps its own setting after adoption"
    );

    // Boot adoption task also adopts directly without waiting for a GET /host/settings request.
    std::fs::write(
        dir.path().join("host-settings.json"),
        r#"{"clipboard":"files"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join(pf_host_config::seat_defaults::FILE),
        r#"{"end_on_game_exit":true}"#,
    )
    .unwrap();
    pf_host_config::reload();
    crate::mgmt::settings::adopt_clipboard_on_boot(seats.clone(), dir.path().to_path_buf()).await;
    assert_eq!(
        pf_host_config::config().clipboard,
        pf_host_config::ClipboardPolicy::Off
    );
    let raw = std::fs::read_to_string(dir.path().join(pf_host_config::seat_defaults::FILE))
        .expect("seat-defaults.json written by boot task");
    let defaults: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(defaults["clipboard"], "off");

    // Reset so sibling tests sharing the global snapshot see the default.
    let reset = json_req(
        Method::PATCH,
        "/api/v1/host/settings",
        serde_json::json!({"clipboard": null}),
    );
    let (status, _) = send(&app, reset).await;
    assert_eq!(status, StatusCode::OK);
}

/// At boot with nobody logged in, the owner's host can answer `Starting`, then `Down`, before
/// answering `200`. The boot adoption task must keep retrying past both without waking the
/// owner's desktop (`start: false`).
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn boot_clipboard_adoption_retries_starting_and_down_without_starting_owner() {
    let dir = ConfigDirOverride::new();
    std::fs::write(
        dir.path().join("host-settings.json"),
        r#"{"clipboard":"files"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join(pf_host_config::seat_defaults::FILE),
        r#"{"end_on_game_exit":true}"#,
    )
    .unwrap();
    pf_host_config::reload();

    let owner_ok = serde_json::json!({
        "settings": [{"id": "clipboard", "value": "text", "source": "file", "title": "owner"}],
        "restart_pending": [],
        "env_file": "/home/me/.config/punktfunk/host.env"
    })
    .to_string()
    .into_bytes();
    let seats = FakeSeats::new(box_snapshot(None)).answering_seq(
        "host/settings",
        vec![
            Answer::Starting,
            Answer::Down,
            Answer::Reply(500, None, Vec::new()),
            Answer::Reply(200, Some("application/json".into()), b"not json".to_vec()),
            Answer::Reply(200, Some("application/json".into()), owner_ok),
        ],
    );

    let start = std::time::Instant::now();
    crate::mgmt::settings::adopt_clipboard_on_boot_with(
        seats.clone(),
        dir.path().to_path_buf(),
        std::time::Duration::from_millis(10),
        std::time::Duration::from_millis(10),
    )
    .await;

    let calls = seats.calls();
    assert_eq!(
        calls.len(),
        5,
        "retried through Starting, Down, 500, and bad 200 to valid 200"
    );
    assert!(
        start.elapsed() >= std::time::Duration::from_millis(35),
        "waited between every failed attempt instead of tight-looping"
    );
    assert!(
        calls.iter().all(|(t, c)| *t == Target::Owner && !c.start),
        "boot adoption must not start the owner's desktop"
    );
    assert_eq!(
        pf_host_config::config().clipboard,
        pf_host_config::ClipboardPolicy::Text
    );
    let raw = std::fs::read_to_string(dir.path().join(pf_host_config::seat_defaults::FILE))
        .expect("seat-defaults.json written");
    let defaults: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(defaults["clipboard"], "text");

    std::fs::write(dir.path().join("host-settings.json"), "{}").unwrap();
    pf_host_config::reload();
}

/// Switching the door off before clipboard adoption completes must not hand the door's stale
/// `clipboard` row over the owner's own setting; once adopted, it is handed back normally.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn switching_door_off_before_clipboard_adoption_omits_stale_clipboard() {
    let dir = ConfigDirOverride::new();
    std::fs::write(
        dir.path().join("host-settings.json"),
        r#"{"clipboard":"files","mdns":false}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join(pf_host_config::seat_defaults::FILE),
        r#"{"end_on_game_exit":true}"#,
    )
    .unwrap();
    pf_host_config::reload();

    let seats = FakeSeats::new(box_snapshot(None)).answering(
        "host/settings",
        200,
        serde_json::json!({"settings": [], "restart_pending": []}),
    );
    let not_adopted = std::sync::atomic::AtomicBool::new(false);
    let res =
        crate::mgmt::settings::hand_door_rows_home_with(seats.clone(), dir.path(), &not_adopted)
            .await;
    assert!(res.is_ok());
    let calls = seats.calls();
    assert_eq!(calls.len(), 1);
    let patch: serde_json::Value = serde_json::from_slice(&calls[0].1.body).unwrap();
    assert_eq!(patch["mdns"], false, "other door rows still go home");
    assert!(
        patch.get("clipboard").is_none(),
        "stale un-adopted clipboard must not overwrite owner's choice: {patch}"
    );

    // Once adopted (seat-defaults.json records clipboard), switching off hands it home.
    std::fs::write(
        dir.path().join(pf_host_config::seat_defaults::FILE),
        r#"{"end_on_game_exit":true,"clipboard":"files"}"#,
    )
    .unwrap();
    let res =
        crate::mgmt::settings::hand_door_rows_home_with(seats.clone(), dir.path(), &not_adopted)
            .await;
    assert!(res.is_ok());
    let calls = seats.calls();
    assert_eq!(calls.len(), 2);
    let patch: serde_json::Value = serde_json::from_slice(&calls[1].1.body).unwrap();
    assert_eq!(patch["clipboard"], "files");

    std::fs::write(dir.path().join("host-settings.json"), "{}").unwrap();
    pf_host_config::reload();
}

/// A door row the door won't take refuses the whole patch before the owner's host stores any.
#[tokio::test]
async fn a_bad_door_row_stores_none_of_the_owner_s() {
    let seats = FakeSeats::new(box_snapshot(None)).answering(
        "host/settings",
        200,
        serde_json::json!({"settings": [], "restart_pending": []}),
    );
    let app = admin_door(seats.clone());
    let patch = json_req(
        Method::PATCH,
        "/api/v1/host/settings",
        serde_json::json!({"encoder": "nvenc", "mdns": "bogus"}),
    );
    let (status, _) = send(&app, patch).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(seats.calls().is_empty(), "the owner's host was not asked");
}

/// A tail from the owner's host reaches the console as it arrives, not as one buffered answer.
#[tokio::test]
async fn a_tail_streams_through_the_door() {
    let seats = FakeSeats::new(box_snapshot(None));
    let app = admin_door(seats.clone());
    let req = with_bearer(get_req("/api/v1/session/7/pads"), "test-secret");
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(axum::http::header::CONTENT_TYPE)
            .unwrap(),
        "text/event-stream"
    );
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    assert!(bytes.starts_with(b"event: pad.state"));
    assert!(seats.calls()[0].1.stream);
}

/// A relayed event joins this host's bus; only the admin token may put one there.
#[tokio::test]
async fn a_relayed_event_joins_the_bus() {
    let app = test_app(test_state(), None);
    // The bus is the process's: other tests emit on it too, so look for this one event.
    let mut rx = crate::events::bus().subscribe_live();
    let ev = serde_json::json!({"event": {"seq": 1, "ts_ms": 1, "schema": 1,
        "kind": "pairing.denied",
        "device": {"name": "Deck", "fingerprint": "relayed-ab", "plane": "native"}}});
    let (status, _) = send(
        &app,
        json_req(Method::POST, "/api/v1/events/relay", ev.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let mut seen = false;
    while let Ok(got) = rx.try_recv() {
        if let crate::events::EventKind::PairingDenied { device, .. } = &got.kind {
            seen |= device.fingerprint == "relayed-ab";
        }
    }
    assert!(seen, "the relayed event is on the bus");

    // A seat's game keeps its seat, so this host's plugins know whose it is.
    let game = serde_json::json!({"event": {"seq": 1, "ts_ms": 1, "schema": 1,
        "seat": "9a3f1c2b7e40", "kind": "game.exited", "reason": "exited",
        "game": {"title": "relayed-game", "client": "deck", "plane": "native"}}});
    let (status, _) = send(&app, json_req(Method::POST, "/api/v1/events/relay", game)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let mut seat = None;
    while let Ok(got) = rx.try_recv() {
        if let crate::events::EventKind::GameExited { game, .. } = &got.kind
            && game.title == "relayed-game"
        {
            seat = got.seat.clone();
        }
    }
    assert_eq!(seat.as_deref(), Some("9a3f1c2b7e40"));

    let req = with_bearer(
        json_req(Method::POST, "/api/v1/events/relay", ev),
        "plugin-secret",
    );
    let (status, _) = send(&app, req).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// The door tells the owner's host how many friends wait, for the status icon that asks it alone.
#[tokio::test]
async fn the_owner_s_status_icon_counts_the_friends_at_the_door() {
    let app = test_app(test_state(), None);
    for count in [2, 0] {
        let told = serde_json::json!({ "invite_knocks": count });
        let (status, _) = send(&app, json_req(Method::POST, "/api/v1/events/relay", told)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let (_, summary) = send(&app, summary_req()).await;
        assert_eq!(summary["invite_knocks"], count);
    }
    let nothing = json_req(Method::POST, "/api/v1/events/relay", serde_json::json!({}));
    let (status, _) = send(&app, nothing).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// On a door a Moonlight device is paired with the owner's host, so adding one to a profile's
/// lock asks that host's list, once, and takes its label; a fingerprint neither lists is refused.
#[tokio::test]
async fn a_door_adds_a_moonlight_device_the_owner_s_host_paired() {
    let moonlight = "ef".repeat(32);
    let seats = FakeSeats::new(box_snapshot(None)).answering(
        "clients",
        200,
        serde_json::json!([{"fingerprint": moonlight.to_uppercase(), "label": "Living room"}]),
    );
    let state = test_state();
    let path = crate::test_support::scratch().join("profiles.json");
    let profiles = crate::profiles::Profiles::load_with(Some(path), None);
    profiles.ensure_owner("box").unwrap();
    let owner = profiles.owner_id().unwrap();
    let _ = state.profiles.set(Arc::new(profiles));
    let app = test_app_door(state, None, seats.clone());
    let devices = format!("/api/v1/profiles/{owner}/devices");
    let add = |fp: &str| {
        json_req(
            Method::POST,
            &devices,
            serde_json::json!({"fingerprint": fp}),
        )
    };
    let (status, body) = send(&app, add(&moonlight)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["fingerprint"], moonlight.as_str());
    assert_eq!(body[0]["name"], "Living room");
    assert_eq!(
        body[0]["moonlight"], true,
        "the list tags it from the owner's"
    );
    let (status, body) = send(&app, add(&"cd".repeat(32))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "profile_device_not_paired");
    let asked: Vec<_> = seats
        .calls()
        .into_iter()
        .map(|(t, c)| (t, c.target))
        .collect();
    // The add, the list it answers, the refused add.
    let clients = (Target::Owner, "clients".to_string());
    assert_eq!(asked, [clients.clone(), clients.clone(), clients]);
}

/// The door decides who a locked profile's person is, from its own lock file, and passes the
/// person's call to the owner's host as that device, naming the profile, never as the operator.
/// A device that isn't the person, the owner's id, an unknown one, no `as`, and a profile on a
/// person's own account are answered on the door, and nothing leaves it. Windows has no door.
#[cfg(not(windows))]
#[tokio::test]
async fn a_person_s_call_reaches_the_owner_s_host_as_that_device() {
    const OWNER_P: &str = "0f0f0f0f0f0f";
    const KID: &str = "a1b2c3d4e5f6";
    let (listed, other) = ("a7".repeat(32), "b8".repeat(32));
    for adopted in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let row =
            |id, account| serde_json::json!({"id": id, "display_name": id, "os_account": account});
        let profiles = serde_json::json!({"profiles": [
            row(OWNER_P, serde_json::json!({"kind": "operator"})),
            row(KID, serde_json::json!({"kind": "seat", "seat": KID_SEAT})),
        ]});
        let state = super::profile_view::profiles_state(tmp.path(), profiles);
        let device = pf_seats::ipc::Device {
            fingerprint: listed.clone(),
            name: "Kid's tablet".into(),
        };
        let store = state.profiles.get().unwrap().clone();
        let locked = store.locks().edit(KID, |lock, now| {
            lock.locked = true;
            lock.add(&device, now)
        });
        assert!(locked.unwrap());
        let mut snapshot = box_snapshot(None);
        if adopted {
            snapshot.seats[1].kind = pf_seats::model::RowKind::linux_person(1000);
        }
        let target = format!("library/hidden/steam:400?as={KID}");
        let seats = FakeSeats::new(snapshot).answering(
            &target,
            200,
            serde_json::json!({"id": "steam:400", "hidden": true}),
        );
        let np = paired(&[listed.as_str(), other.as_str()]);
        let app = test_app_door(state, Some(np), seats.clone());
        let hide = |fp: &str, query: &str| {
            let path = format!("/api/v1/library/hidden/steam:400{query}");
            let mut req = json_req(Method::PUT, &path, serde_json::json!({"hidden": true}));
            req.extensions_mut()
                .insert(PeerCertFingerprint(Some(fp.to_string())));
            req
        };
        for (fp, query, status) in [
            (other.as_str(), format!("?as={KID}"), StatusCode::FORBIDDEN),
            (
                listed.as_str(),
                format!("?as={OWNER_P}"),
                StatusCode::FORBIDDEN,
            ),
            (
                listed.as_str(),
                "?as=0123456789ab".into(),
                StatusCode::NOT_FOUND,
            ),
            (listed.as_str(), String::new(), StatusCode::UNAUTHORIZED),
        ] {
            let resp = app.clone().oneshot(hide(fp, &query)).await.unwrap();
            assert_eq!(resp.status(), status, "{query}");
        }
        assert!(seats.calls().is_empty(), "nothing left the door");
        let resp = app
            .clone()
            .oneshot(hide(&listed, &format!("?as={KID}")))
            .await;
        let status = resp.unwrap().status();
        if adopted {
            assert_eq!(status, StatusCode::FORBIDDEN, "a person's own account");
            assert!(seats.calls().is_empty());
            continue;
        }
        assert_eq!(status, StatusCode::OK);
        let calls = seats.calls();
        assert_eq!(calls.len(), 1);
        let (to, call) = &calls[0];
        assert_eq!(*to, Target::Owner);
        assert_eq!(call.target, target);
        assert_eq!(
            call.device.as_deref(),
            Some(listed.as_str()),
            "as the device"
        );
        assert_eq!(call.person.as_deref(), Some(KID));
    }
}

/// A device the door sent to two seats reaches each by naming its profile (`as`), and with no
/// name the newest, as with one. A name never reaches past the device's own seats: a profile on
/// a seat it has no record for, an unknown one, and one whose record ended are refused on the
/// door. With no record, a name reaches only the seat of the profile it opens with nothing asked.
#[tokio::test]
async fn a_device_on_two_seats_reaches_each_by_naming_its_profile() {
    const KID: &str = "a1b2c3d4e5f6";
    const BEN: &str = "b1b2c3d4e5f6";
    const OWNER_P: &str = "0f0f0f0f0f0f";
    const BEN_SEAT: &str = "00112233445566778899aabbccddeeff";
    let fp = "c3".repeat(32);
    let tmp = tempfile::tempdir().unwrap();
    let row = |id, seat| {
        let account = serde_json::json!({"kind": "seat", "seat": seat});
        serde_json::json!({"id": id, "display_name": id, "os_account": account})
    };
    let profiles = serde_json::json!({"default_profile_id": KID, "profiles": [
        row(KID, KID_SEAT), row(BEN, BEN_SEAT), row(OWNER_P, OWNER_SEAT),
    ]});
    let state = super::profile_view::profiles_state(tmp.path(), profiles);
    let mut snapshot = box_snapshot(None);
    snapshot.seats.push(seat(BEN_SEAT, false, 47993));
    let to = |sent: &[&str], query: &str| {
        let mut seats = FakeSeats::new(snapshot.clone());
        for seat in sent {
            seats = seats.sent(&fp, seat);
        }
        let app = test_app_door(state.clone(), Some(paired(&[fp.as_str()])), seats.clone());
        let mut req = get_req(&format!("/api/v1/display/targets{query}"));
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(fp.clone())));
        async move {
            let status = app.oneshot(req).await.unwrap().status();
            let to: Vec<_> = seats.calls().into_iter().map(|(to, _)| to).collect();
            (status, to)
        }
    };
    let seat = |id: &str| vec![Target::Seat(id.into())];
    let both = [KID_SEAT, BEN_SEAT];
    assert_eq!(to(&both, "").await.1, seat(BEN_SEAT), "no name: the newest");
    assert_eq!(to(&both, &format!("?as={KID}")).await.1, seat(KID_SEAT));
    assert_eq!(to(&both, &format!("?as={BEN}")).await.1, seat(BEN_SEAT));
    let refused = (StatusCode::FORBIDDEN, Vec::new());
    for name in [OWNER_P, "0123456789ab"] {
        let query = format!("?as={name}");
        assert_eq!(to(&both, &query).await, refused, "{name}: no record");
    }
    // Ben's hold ended: his name is stale.
    assert_eq!(to(&[KID_SEAT], &format!("?as={BEN}")).await, refused);
    // No record: the profile the device opens with nothing asked, and that one alone.
    assert_eq!(to(&[], "").await.1, seat(KID_SEAT));
    assert_eq!(to(&[], &format!("?as={KID}")).await.1, seat(KID_SEAT));
    assert_eq!(to(&[], &format!("?as={BEN}")).await, refused);
}

/// Sent to Ben's seat, then the owner's, and the owner's hold ended: a call that names no
/// profile is answered as with no record, never on Ben's older seat, which still answers a
/// call naming Ben while its record lives.
#[tokio::test]
async fn an_older_record_answers_only_a_call_that_names_its_profile() {
    const KID: &str = "a1b2c3d4e5f6";
    const BEN: &str = "b1b2c3d4e5f6";
    const OWNER_P: &str = "0f0f0f0f0f0f";
    const BEN_SEAT: &str = "00112233445566778899aabbccddeeff";
    let fp = "d4".repeat(32);
    let row = |id, seat| {
        let account = serde_json::json!({"kind": "seat", "seat": seat});
        serde_json::json!({"id": id, "display_name": id, "os_account": account})
    };
    let mut snapshot = box_snapshot(None);
    snapshot.seats.push(seat(BEN_SEAT, false, 47993));
    for default in [Some(KID), None] {
        let tmp = tempfile::tempdir().unwrap();
        let mut profiles = serde_json::json!({"profiles": [
            row(KID, KID_SEAT), row(BEN, BEN_SEAT), row(OWNER_P, OWNER_SEAT),
        ]});
        if let Some(id) = default {
            profiles["default_profile_id"] = id.into();
        }
        let state = super::profile_view::profiles_state(tmp.path(), profiles);
        let seats = FakeSeats::new(snapshot.clone())
            .sent(&fp, BEN_SEAT)
            .sent(&fp, OWNER_SEAT)
            .ended(&fp, OWNER_SEAT);
        let app = test_app_door(state, Some(paired(&[fp.as_str()])), seats.clone());
        for query in [String::new(), format!("?as={BEN}")] {
            let mut req = get_req(&format!("/api/v1/display/targets{query}"));
            req.extensions_mut()
                .insert(PeerCertFingerprint(Some(fp.clone())));
            app.clone().oneshot(req).await.unwrap();
        }
        let to: Vec<_> = seats.calls().into_iter().map(|(to, _)| to).collect();
        let ben = Target::Seat(BEN_SEAT.into());
        match default {
            // The profile the device opens with nothing asked, as with no record.
            Some(_) => assert_eq!(to, [Target::Seat(KID_SEAT.into()), ben]),
            // Nothing to fall back on: the door answers the unnamed call itself.
            None => assert_eq!(to, [ben]),
        }
    }
}

/// Split screen: one client plays as Kid on one seat and as Ben on another, and each side's
/// "end game" names its profile as the client sends it (`pf_client_core::library::end_game`,
/// `sides::seat_profile`). Each ends on its own seat, with the name passed on; a side that
/// names none reaches the newest seat, as with one side.
#[tokio::test]
async fn a_split_client_ends_the_game_on_the_seat_it_names() {
    const KID: &str = "a1b2c3d4e5f6";
    const BEN: &str = "b1b2c3d4e5f6";
    const BEN_SEAT: &str = "00112233445566778899aabbccddeeff";
    let fp = "e5".repeat(32);
    let tmp = tempfile::tempdir().unwrap();
    let row = |id, seat| {
        let account = serde_json::json!({"kind": "seat", "seat": seat});
        serde_json::json!({"id": id, "display_name": id, "os_account": account})
    };
    let profiles = serde_json::json!({"profiles": [row(KID, KID_SEAT), row(BEN, BEN_SEAT)]});
    let state = super::profile_view::profiles_state(tmp.path(), profiles);
    let mut snapshot = box_snapshot(None);
    snapshot.seats.push(seat(BEN_SEAT, false, 47993));
    let seats = FakeSeats::new(snapshot)
        .sent(&fp, KID_SEAT)
        .sent(&fp, BEN_SEAT);
    let app = test_app_door(state, Some(paired(&[fp.as_str()])), seats.clone());
    let body = serde_json::json!({ "app_id": "steam:570", "streaming": true });
    let lan = "192.168.1.50:40000";
    for query in [format!("?as={KID}"), format!("?as={BEN}"), String::new()] {
        let path = format!("/api/v1/game/end{query}");
        as_device(&app, &path, body.clone(), lan, &fp, &[]).await;
    }
    let to: Vec<_> = (seats.calls().into_iter())
        .map(|(to, call)| (to, call.target))
        .collect();
    let at = |seat: &str, target: String| (Target::Seat(seat.into()), target);
    assert_eq!(
        to,
        [
            at(KID_SEAT, format!("game/end?as={KID}")),
            at(BEN_SEAT, format!("game/end?as={BEN}")),
            at(BEN_SEAT, "game/end".into()),
        ]
    );
}

/// Unpairing on a door drops the device's display settings where they are kept, on the owner's
/// host. One that is still starting is asked again; a device paired again in between keeps its
/// settings.
#[tokio::test]
async fn an_unpaired_device_s_display_settings_go_at_the_owner_s_host() {
    use std::time::Duration;
    let fp = "c4".repeat(32);
    let route = format!("display/clients/{fp}");
    let done = serde_json::json!({});
    let asked = |seats: &FakeSeats| {
        let drops = |(to, c): &(Target, Forwarded)| {
            *to == Target::Owner && c.method == "DELETE" && c.target == route && c.start
        };
        seats.calls().iter().filter(|call| drops(call)).count()
    };

    let seats = FakeSeats::new(box_snapshot(None)).answering(&route, 200, done.clone());
    let np = paired(&[fp.as_str()]);
    let app = test_app_door(test_state(), Some(np), seats.clone());
    let path = format!("/api/v1/native/clients/{fp}");
    let unpair = Request::delete(path).body(Body::empty()).unwrap();
    assert_eq!(send(&app, unpair).await.0, StatusCode::NO_CONTENT);
    let arrived = async {
        while asked(&seats) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    (tokio::time::timeout(Duration::from_secs(10), arrived).await).expect("the owner's host");

    // How often it is asked when the device is paired again after `after` checks.
    let drop_it = |after: usize| {
        let starting = vec![Answer::Starting, Answer::Down];
        let seats = FakeSeats::new(box_snapshot(None))
            .answering(&route, 200, done.clone())
            .answering_seq(&route, starting);
        let (fps, checks) = (vec![fp.clone()], AtomicUsize::new(0));
        let again = move |_: &str| checks.fetch_add(1, Ordering::SeqCst) >= after;
        async move {
            let forget = super::super::display::forget_at_owner;
            forget(seats.clone(), fps, again, Duration::ZERO).await;
            asked(&seats)
        }
    };
    assert_eq!(drop_it(usize::MAX).await, 3);
    assert_eq!(drop_it(1).await, 1);
}

/// A box that streams itself, as on Windows, answers for its seats: the device that plays on one
/// finds its game in the box's `/status`, to resume or end, and the tray says the seat streams.
#[tokio::test]
async fn a_box_without_a_door_shows_what_its_seats_play() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let fp = "f6".repeat(32);
    let seats = FakeSeats::new(box_snapshot(Some(&fp)));
    let app = test_app_box(test_state(), Some(paired(&[fp.as_str()])), seats);
    let mut req = get_req("/api/v1/status");
    req.extensions_mut()
        .insert(PeerCertFingerprint(Some(fp.clone())));
    let (_, body) = send(&app, req).await;
    let hades = |body: &serde_json::Value| {
        let mut games = body["games"].as_array().unwrap().iter();
        games.find(|g| g["title"] == "Hades").cloned()
    };
    assert!(hades(&body).is_some(), "{body}");
    assert_eq!(body["active_sessions"], 1);

    let (_, summary) = send(&app, summary_req()).await;
    assert_eq!(summary["video_streaming"], true, "{summary}");
    assert_eq!(summary["audio_streaming"], true, "{summary}");
    assert_eq!(summary["session"]["width"], 1280, "{summary}");
    assert_eq!(summary["client_name"], "Kid's Deck", "{summary}");
    // The desk's own rows are one table for the whole test binary.
    let games = summary["games"].as_array().unwrap();
    assert!(games.contains(&"Hades".into()), "{summary}");
}

/// On that box a device's call about its play on a seat goes there. The box keeps the calls about
/// itself: one from this machine's own screen, installs, a profile with no seat or one the
/// supervisor doesn't list, a game the device launched on the box, and every call of the operator.
#[tokio::test]
async fn a_box_without_a_door_passes_on_a_device_s_play_on_a_seat_alone() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    const LAN: &str = "192.168.1.50:40000";
    const OWNER_P: &str = "0f0f0f0f0f0f";
    const BEN: &str = "b1b2c3d4e5f6";
    let fp = "a7".repeat(32);
    let tmp = tempfile::tempdir().unwrap();
    let unlisted = serde_json::json!({"kind": "seat", "seat": "00112233445566778899aabbccddeeff"});
    let profiles = serde_json::json!({"profiles": [
        {"id": OWNER_P, "display_name": "Enrico", "os_account": {"kind": "operator"}},
        {"id": BEN, "display_name": "Ben", "os_account": unlisted}]});
    let state = super::profile_view::profiles_state(tmp.path(), profiles);
    let seats = FakeSeats::new(box_snapshot(None))
        .sent(&fp, KID_SEAT)
        .answering("game/end", 200, serde_json::json!({"ended": 1}))
        .answering("display/targets", 200, serde_json::json!({"targets": []}));
    let app = test_app_box(state, Some(paired(&[fp.as_str()])), seats.clone());
    let end = |peer: &'static str, query: &str| {
        let path = format!("/api/v1/game/end{query}");
        let (app, fp) = (app.clone(), fp.clone());
        async move { as_device(&app, &path, serde_json::json!({}), peer, &fp, &[]).await }
    };

    assert_eq!(end(LAN, "").await.0, StatusCode::OK);
    let mut targets = get_req("/api/v1/display/targets");
    targets
        .extensions_mut()
        .insert(PeerCertFingerprint(Some(fp.clone())));
    send(&app, targets).await;
    let passed: Vec<_> = (seats.calls().into_iter())
        .map(|(to, call)| (to, call.target, call.device))
        .collect();
    let kid = |target: &str| {
        let seat = Target::Seat(KID_SEAT.into());
        (seat, target.to_string(), Some(fp.clone()))
    };
    assert_eq!(passed, [kid("game/end"), kid("display/targets")]);

    let on_the_box = crate::session_status::waiting_launch(crate::session_status::GameSnapshot {
        session_id: None,
        client: fp[..12].into(),
        app_id: Some("steam:570".into()),
        title: "Dota 2".into(),
        store: None,
        plane: crate::events::Plane::Native,
        state: "launching",
        awaiting_window: false,
        trackable: true,
        grace_remaining_s: None,
        launched_by: Some(fp.clone()),
        outcome: None,
    });
    end(LAN, "").await;
    drop(on_the_box);
    end("127.0.0.1:40000", "").await;
    for profile in [OWNER_P, BEN] {
        let (status, body) = end(LAN, &format!("?as={profile}")).await;
        assert_ne!(status, StatusCode::FORBIDDEN, "{profile}: {body}");
    }
    let install = "/api/v1/library/install/steam:570";
    as_device(&app, install, serde_json::json!({}), LAN, &fp, &[]).await;
    send(&app, get_req("/api/v1/display/targets")).await;
    assert_eq!(seats.calls().len(), 2, "answered on the box");
}

/// On a door, a device's screen actions are those of the seat it plays on: that host's rows stand
/// in the list beside the door's own power rows, and it runs the action as the device. A seat
/// host adds no other row, and one that doesn't answer has none.
#[tokio::test]
async fn a_device_s_screen_actions_are_its_seat_s() {
    let fp = "b8".repeat(32);
    let row = |id: &str| {
        serde_json::json!({"id": id, "title": id, "group": "display", "danger": false,
            "available": true, "permitted": true})
    };
    let rows =
        serde_json::json!({"actions": [row("display.release"), row("power.sleep"), row("x")]});
    for (status, screens) in [(200, vec!["display.release"]), (503, vec![])] {
        let seats = FakeSeats::new(box_snapshot(None))
            .sent(&fp, KID_SEAT)
            .answering("actions", status, rows.clone())
            .answering("actions/display.release", 200, serde_json::json!({}));
        let app = test_app_door(test_state(), Some(paired(&[fp.as_str()])), seats.clone());
        let mut list = get_req("/api/v1/actions");
        (list.extensions_mut()).insert(PeerCertFingerprint(Some(fp.clone())));
        let (_, body) = send(&app, list).await;
        let ids = body["actions"].as_array().unwrap().iter();
        let ids: Vec<_> = ids.map(|a| a["id"].as_str().unwrap()).collect();
        let shown: Vec<_> = (ids.iter().copied())
            .filter(|id| id.starts_with("display.") || *id == "x")
            .collect();
        assert_eq!(shown, screens, "{status}");
        assert_eq!(ids.iter().filter(|id| **id == "power.sleep").count(), 1);

        let lan = "192.168.1.50:40000";
        let release = "/api/v1/actions/display.release";
        let answer = as_device(&app, release, serde_json::json!({}), lan, &fp, &[]).await;
        assert_eq!(answer.0, StatusCode::OK);
        let calls: Vec<_> = (seats.calls().into_iter())
            .map(|(to, c)| (to, c.method, c.target, c.device))
            .collect();
        let kid = |method: &str, target: &str| {
            let seat = Target::Seat(KID_SEAT.into());
            (
                seat,
                method.to_string(),
                target.to_string(),
                Some(fp.clone()),
            )
        };
        let asked = [
            kid("GET", "actions"),
            kid("POST", "actions/display.release"),
        ];
        assert_eq!(calls, asked);
    }
}

/// The box keeps a player number picked on a seat, for the device the seat's row names and only
/// while its own records place that device there. A shared number, another call and a row the seat
/// doesn't list keep nothing.
#[test]
fn the_box_keeps_a_player_number_picked_on_a_seat() {
    use super::super::seat_proxy::remember_player;
    let (fp, other) = ("c4".repeat(32), "d5".repeat(32));
    let np = paired(&[fp.as_str(), other.as_str()]);
    let snapshot = box_snapshot(Some(&fp));
    let status = snapshot.statuses.get(KID_SEAT);
    let pick = |on_seat: bool, rest: &str, body: &str| {
        remember_player(&np, status, |_| on_seat, rest, body.as_bytes());
        np.pad_slot_of(&fp)
    };
    let route = "session/3/player";
    assert_eq!(pick(false, route, r#"{"slot":1}"#), None);
    assert_eq!(pick(true, "session/4/player", r#"{"slot":1}"#), None);
    assert_eq!(pick(true, "session/3/audio", r#"{"slot":1}"#), None);
    assert_eq!(pick(true, route, r#"{"slot":1,"share":true}"#), None);
    assert_eq!(pick(true, route, r#"{"slot":1}"#), Some(1));
    assert_eq!(pick(true, route, "{}"), None);
    assert_eq!(np.pad_slot_of(&other), None);
}

/// A device's own game on a seat can be ended while its call gets there: on the box's record that
/// it sent the device, never on the seat's word. Once that record ends, as after the device left a
/// person's own account, the game is still listed and End game isn't offered.
#[tokio::test]
async fn end_game_is_offered_only_where_the_call_gets_through() {
    let fp = "c9".repeat(32);
    let mut snapshot = box_snapshot(Some(&fp));
    let status = snapshot.statuses.get_mut(KID_SEAT).unwrap();
    status["games"][0]["endable"] = true.into();
    let seats = FakeSeats::new(snapshot).sent(&fp, KID_SEAT);
    let gone = seats.snapshot();
    let gone = FakeSeats::new((*gone).clone());
    for (seats, endable) in [(seats, true), (gone, false)] {
        let app = test_app_door(test_state(), Some(paired(&[fp.as_str()])), seats);
        let mut req = get_req("/api/v1/status");
        (req.extensions_mut()).insert(PeerCertFingerprint(Some(fp.clone())));
        let (_, body) = send(&app, req).await;
        let games = body["games"].as_array().unwrap();
        let hades = games.iter().find(|g| g["title"] == "Hades").unwrap();
        assert_eq!(hades["endable"] == true, endable, "{hades}");
    }
}

/// A title somebody plays on a seat keeps its files, on a door and on a box that streams itself:
/// the host that removes them hears it from the seats. A device that may not manage games gets
/// the refusal it always got, and any other title is still removed.
#[tokio::test]
async fn a_title_played_on_a_seat_is_not_uninstalled() {
    use punktfunk_core::quic::{GRANT_GAMEPAD, GRANT_LAUNCH, GRANT_MANAGE_GAMES};
    let (manager, guest) = ("a8".repeat(32), "b8".repeat(32));
    let path = crate::test_support::scratch().join("uninstall.json");
    let np = crate::native_pairing::NativePairing::load_with(Some(path), None, false).unwrap();
    for (fp, grants) in [(&manager, GRANT_MANAGE_GAMES), (&guest, GRANT_LAUNCH)] {
        let access = crate::native_pairing::Access {
            grants: grants | GRANT_GAMEPAD,
            expires_unix: None,
            until_disconnect: false,
        };
        np.add_with_access("device", fp, Some(access)).unwrap();
    }
    let np = Arc::new(np);
    let mut playing = box_snapshot(Some(&"c8".repeat(32)));
    playing.statuses.get_mut(KID_SEAT).unwrap()["games"][0]["app_id"] = "epic:hades".into();
    let remove = |id: &str, fp: Option<&String>| {
        let uri = format!("/api/v1/library/install/{id}");
        let mut req = axum::http::Request::delete(uri)
            .body(Body::empty())
            .unwrap();
        if let Some(fp) = fp {
            req.extensions_mut()
                .insert(PeerCertFingerprint(Some(fp.clone())));
        }
        req
    };
    let seats = FakeSeats::new(playing.clone());
    let door = test_app_door(test_state(), Some(np.clone()), seats.clone());
    let own = test_app_box(test_state(), Some(np), FakeSeats::new(playing));
    for app in [&door, &own] {
        for fp in [None, Some(&manager)] {
            let (status, body) = send(app, remove("epic%3Ahades", fp)).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "title_in_use", "{body}");
            assert_eq!(body["params"]["title"], "Hades", "{body}");
        }
    }
    assert!(seats.calls().is_empty(), "the owner's host is not asked");
    let (status, body) = send(&own, remove("epic:hades", Some(&guest))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    send(&door, remove("epic:hades", Some(&guest))).await;
    send(&door, remove("epic:quail", None)).await;
    assert_eq!(
        seats.calls().len(),
        2,
        "both are the owner's host's to answer"
    );
}

/// **Update now** on a box that streams itself, as on Windows, asks first while somebody plays on
/// a seat and while a running seat can't say. With `force`, and with every seat idle, the update
/// goes its usual way. On a door it always does: the seats play on through it.
#[tokio::test]
async fn an_update_asks_first_while_a_seat_plays() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let idle = |mut snapshot: Snapshot| {
        for seat in [OWNER_SEAT, KID_SEAT] {
            snapshot.occupants.entry(seat.into()).or_default();
        }
        snapshot
    };
    let playing = idle(box_snapshot(Some(&"d8".repeat(32))));
    let (silent, idle) = (box_snapshot(None), idle(box_snapshot(None)));
    let apply = |force: bool| {
        let body = serde_json::json!({ "force": force });
        json_req(Method::POST, "/api/v1/update/apply", body)
    };
    for (snapshot, force, asks) in [
        (&playing, false, true),
        (&playing, true, false),
        (&silent, false, true),
        (&idle, false, false),
    ] {
        let seats = || FakeSeats::new(snapshot.clone());
        let door = test_app_door(test_state(), None, seats());
        let own = test_app_box(test_state(), None, seats());
        for (app, asks) in [(door, false), (own, asks)] {
            let (_, body) = send(&app, apply(force)).await;
            let asked = body["code"] == "update_session_active";
            assert_eq!(asked, asks, "force {force}: {body}");
        }
    }
}
