//! The friend invites: what they answer, and the reasons a host makes none.

use super::*;
use crate::invites::knock_tests::{let_in, Friend};
use crate::invites::tests::{displays, eventually, FakeHost, FakeServer};
use crate::invites::{InviteState, Invites, LinkHost};
use crate::mgmt::shared::{ApiJson, Code};
use crate::native_pairing::NativePairing;
use pf_invite::seal::{Answer, Denial};
use std::time::Duration;

/// A host whose invite server setting is `server`, with `refused` as `serve` works it out.
pub(super) fn state_with(server: &'static str, refused: Option<Code>) -> Arc<AppState> {
    let state = test_state();
    let host = LinkHost {
        pq: "bb",
        name: "test-host",
    };
    let path = crate::test_support::scratch().join("invites.json");
    let np = NativePairing::load_with(Some(path.with_file_name("paired.json")), None, false);
    let np = Arc::new(np.unwrap());
    let server = move || server.into();
    let invites = Invites::open(path, server, move || refused, host, np, displays());
    assert!(state.invites.set(Arc::new(invites)).is_ok());
    state
}

async fn make(app: &Router, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
    send(app, json_req(Method::POST, "/api/v1/invites", body)).await
}

#[tokio::test]
async fn an_invite_is_made_listed_and_closed() {
    let app = test_app(state_with("invite.example.org", None), None);
    let (s, made) = make(&app, serde_json::json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    let made_at = made["created_unix"].as_i64().unwrap();
    assert_eq!(made["expires_unix"], made_at + 24 * 3600);
    // Left out, the access is a controller for as long as the invite.
    assert_eq!(made["access_level"], "controller");
    assert_eq!(made["until_invite_ends"], true);
    assert!(made["access_secs"].is_null());
    assert_eq!(made["shares_screen"], true);
    assert_eq!(made["state"], "connecting");
    let link = made["link"].as_str().unwrap();
    assert!(link.starts_with("punktfunk://invite/"), "{link}");
    assert!(
        link.ends_with("?server=invite.example.org&pq=bb&name=test-host"),
        "{link}"
    );

    let (s, b) = send(&app, get_req("/api/v1/invites")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b["server"], "invite.example.org");
    assert_eq!(b["punktfunk_server"], "invite.punktfunk.unom.io");
    assert!(b["unavailable"].is_null());
    assert_eq!(b["invites"], serde_json::json!([made]));

    let close = || {
        let path = format!("/api/v1/invites/{}", made["id"].as_str().unwrap());
        axum::http::Request::delete(path)
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(send(&app, close()).await.0, StatusCode::NO_CONTENT);
    assert_eq!(send(&app, close()).await.0, StatusCode::NOT_FOUND);
    let (_, b) = send(&app, get_req("/api/v1/invites")).await;
    assert_eq!(b["invites"], serde_json::json!([]));
}

#[tokio::test]
async fn an_invite_gives_the_access_that_was_picked() {
    let app = test_app(state_with("invite.example.org", None), None);
    let body = serde_json::json!({
        "lifetime_secs": 604800, "grants": 0, "expires_in_secs": 7200, "until_disconnect": true,
        "shares_screen": false,
    });
    let (s, made) = make(&app, body).await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    assert_eq!(made["access_level"], "view");
    assert_eq!(made["access_secs"], 7200);
    assert_eq!(made["until_invite_ends"], false);
    assert_eq!(made["until_disconnect"], true);
    assert_eq!(made["shares_screen"], false);

    // Without a time the access lasts as long as the invite. Access without an end is asked for.
    for (body, until_invite_ends, level) in [
        (serde_json::json!({"grants": 0}), true, "view"),
        (
            serde_json::json!({"grants": 0, "until_disconnect": false}),
            true,
            "view",
        ),
        (
            serde_json::json!({"grants": 0, "until_invite_ends": false}),
            false,
            "view",
        ),
        (
            serde_json::json!({"until_invite_ends": false}),
            false,
            "controller",
        ),
    ] {
        let (s, made) = make(&app, body.clone()).await;
        assert_eq!(s, StatusCode::CREATED, "{body}: {made}");
        assert_eq!(made["until_invite_ends"], until_invite_ends, "{body}");
        assert_eq!(made["access_level"], level, "{body}");
        assert!(made["access_secs"].is_null(), "{body}");
        assert_eq!(made["until_disconnect"], false, "{body}");
    }
}

#[tokio::test]
async fn an_invite_lasts_seven_days_at_most() {
    let app = test_app(state_with("invite.example.org", None), None);
    for body in [
        serde_json::json!({"lifetime_secs": 604801}),
        serde_json::json!({"lifetime_secs": 0}),
        serde_json::json!({"grants": 0x8000_0000_u32}),
        serde_json::json!({"until_disconnect": true}),
        serde_json::json!({"until_invite_ends": true, "expires_in_secs": 60}),
        serde_json::json!({"until_invite_ends": true, "grants": 0, "until_disconnect": true}),
    ] {
        let (s, b) = make(&app, body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {b}");
    }
}

#[tokio::test]
async fn a_host_that_makes_no_invite_says_why() {
    let named = "invite.example.org";
    let hosts = [
        (test_app(state_with("", None), None), "invite_no_server"),
        (
            test_app(state_with("a/b", None), None),
            "invite_server_invalid",
        ),
        (
            test_app(state_with(named, Some(Code("invite_pairing_off"))), None),
            "invite_pairing_off",
        ),
        (
            test_app(state_with(named, Some(Code("invite_seats"))), None),
            "invite_seats",
        ),
    ];
    for (app, code) in hosts {
        let (s, b) = make(&app, serde_json::json!({})).await;
        assert_eq!((s, &b["code"]), (StatusCode::CONFLICT, &code.into()));
        let (s, b) = send(&app, get_req("/api/v1/invites")).await;
        assert_eq!(
            (s, &b["unavailable"]["code"]),
            (StatusCode::OK, &code.into())
        );
        assert_eq!(b["invites"], serde_json::json!([]));
    }
}

#[tokio::test]
async fn a_setting_that_is_no_server_address_is_refused() {
    let app = test_app(state_with("", None), None);
    let body = serde_json::json!({"invite_server": "https://invite.example.org"});
    let (s, b) = send(&app, json_req(Method::PATCH, "/api/v1/host/settings", body)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(b["code"], "invite_server_invalid");
}

/// From the knock of a friend's device over the invite server to the answer it gets there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_that_knocks_is_let_in_through_the_route() {
    let server = FakeServer::start(true);
    let host = FakeHost::start(&server, Duration::from_secs(20));
    let state = test_state();
    assert!(state.invites.set(host.invites.clone()).is_ok());
    let app = test_app(state, None);
    let (s, made) = make(&app, serde_json::json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    let invite = host.invites.list().remove(0);
    let registered = || host.invites.list()[0].state() == InviteState::Registered;
    eventually("registered", registered).await;

    let friends = [
        Friend::new(&server, &invite, 1),
        Friend::new(&server, &invite, 2),
    ];
    for friend in &friends {
        friend.knock();
        assert_eq!(friend.answer(), Some(Answer::Waiting));
    }
    let (_, b) = send(&app, get_req("/api/v1/invites")).await;
    let knocks = b["invites"][0]["knocks"].as_array().unwrap();
    assert_eq!(knocks.len(), 2);
    let ids = [0, 1].map(|i| knocks[i]["id"].as_str().unwrap().to_string());
    assert!(ids[0].len() == 32 && ids[0] != ids[1], "{ids:?}");
    assert_eq!(knocks[0]["name"], "Anna's phone");
    assert_eq!(knocks[0]["platform"], "ios");
    assert_eq!(knocks[0]["code"], "0101 0101 0101 0101");
    assert_eq!(knocks[0]["state"], "waiting");
    assert_eq!(knocks[0]["grants"], b["invites"][0]["grants"]);
    assert_eq!(knocks[0]["shares_screen"], true);
    assert_eq!(b["invites"][0]["devices"], serde_json::json!([]));

    // The tray's token is any local account's: it learns that two ask, and not who.
    let (s, summary) = send(&app, summary_req()).await;
    assert_eq!((s, &summary["invite_knocks"]), (StatusCode::OK, &2.into()));
    let raw = summary.to_string();
    assert!(!raw.contains("Anna") && !raw.contains("0101"), "{raw}");

    let decide = |friend: usize, what: &str| {
        let path = format!(
            "/api/v1/invites/{}/knocks/{}/{what}",
            invite.id, ids[friend]
        );
        axum::http::Request::post(path).body(Body::empty()).unwrap()
    };
    let (s, _) = send(&app, decide(0, "approve")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let Some(Answer::Go {
        host_name, seen_at, ..
    }) = friends[0].answer()
    else {
        panic!("let in")
    };
    assert_eq!(host_name, "PC");
    assert_eq!(seen_at.iter().collect::<Vec<_>>(), [host.addr]);
    assert!(!friends[0].punches(Duration::from_millis(500)).is_empty());
    let (_, b) = send(&app, get_req("/api/v1/invites")).await;
    assert_eq!(b["invites"][0]["knocks"][0]["state"], "approved");

    let (s, _) = send(&app, decide(1, "deny")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let declined = Answer::Denied(Denial::Declined);
    assert_eq!(friends[1].answer(), Some(declined));
    for what in ["approve", "deny"] {
        let (s, b) = send(&app, decide(1, what)).await;
        assert_eq!(
            (s, &b["code"]),
            (StatusCode::NOT_FOUND, &"invite_knock_gone".into())
        );
    }
}

/// A device that came through an invite reads connected while it is in a session, on this host or,
/// behind a door, on a seat of the box.
#[tokio::test]
async fn an_admitted_device_is_listed_connected_while_it_plays() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let device = [0xc7; 32];
    let state = state_with("invite.example.org", None);
    let invites = state.invites.get().unwrap().clone();
    let soon = crate::clock::unix_secs() + 60;
    let invite = invites.create(soon, crate::invites::Grant::DEFAULT);
    let_in(&invites, &invite.unwrap(), device);
    let connected = async |app: &Router| {
        let (_, b) = send(app, get_req("/api/v1/invites")).await;
        b["invites"][0]["devices"][0]["connected"].clone()
    };
    let app = test_app(state.clone(), None);
    assert_eq!(connected(&app).await, false);
    let (live, ..) = fake_session_with_flags(&hex::encode(device)[..12]);
    assert_eq!(connected(&app).await, true);
    drop(live);

    let playing = super::door::box_snapshot(Some(&hex::encode(device)));
    let door = test_app_door(state, None, super::door::FakeSeats::new(playing));
    assert_eq!(connected(&door).await, true);
}

/// The invite path route of a host that is a seat's host.
fn on_a_seat(invites: Arc<Invites>) -> Router {
    let open =
        async move |ApiJson(req)| crate::mgmt::invites::open_path(true, &invites, &req).await;
    Router::new().route("/api/v1/invites/path", axum::routing::post(open))
}

pub(super) async fn open_path(
    app: &Router,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    send(app, json_req(Method::POST, "/api/v1/invites/path", body)).await
}

pub(super) fn path_body(server: &str, device: &str) -> serde_json::Value {
    serde_json::json!({ "server": server, "device": device, "tag": "0011223344556677" })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seat_s_host_says_where_an_invited_device_reaches_it() {
    let server = FakeServer::start(true);
    let host = FakeHost::start(&server, Duration::from_secs(20));
    host.opens_paths().await;
    let app = on_a_seat(host.invites.clone());
    let (s, b) = open_path(&app, path_body(&server.addr.to_string(), "127.0.0.1:9")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b, serde_json::json!({ "addr": host.addr.to_string() }));
}

#[tokio::test]
async fn a_path_nobody_can_open_is_refused() {
    let state = state_with("invite.example.org", Some(Code("invite_seats")));
    let seat = on_a_seat(state.invites.get().unwrap().clone());
    let (server, device) = ("192.0.2.9:9770", "192.0.2.7:40112");
    let good = path_body(server, device);

    // No task owns a socket here, so nothing answers.
    let (s, b) = open_path(&seat, good.clone()).await;
    assert_eq!(s, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(b["code"], "invite_path_no_answer");

    let tagged = |tag: &str| {
        let mut body = good.clone();
        body["tag"] = tag.into();
        body
    };
    for bad in [
        path_body("invite.example.org:9770", device),
        path_body("192.0.2.9", device),
        path_body("[2001:db8::1]:9770", device),
        path_body(server, "[2001:db8::1]:40112"),
        path_body(server, ""),
        tagged("00112233445566"),
        tagged("001122334455667788"),
        tagged("001122334455667g"),
    ] {
        let (s, b) = open_path(&seat, bad.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {b}");
    }

    // This process is no seat's host.
    let (s, b) = open_path(&test_app(state, None), good).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(b["code"], "invite_path_not_seat");
}
