//! The friend invites: what they answer, and the reasons a host makes none.

use super::*;
use crate::invites::knock_tests::Friend;
use crate::invites::tests::{displays, eventually, FakeHost, FakeServer};
use crate::invites::{InviteState, Invites, LinkHost};
use crate::mgmt::shared::Code;
use crate::native_pairing::NativePairing;
use pf_invite::seal::{Answer, Denial};
use std::time::Duration;

/// A host whose invite server setting is `server`, with `refused` as `serve` works it out.
fn state_with(server: &'static str, refused: Option<Code>) -> Arc<AppState> {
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
    assert_eq!(knocks[0]["id"], "01".repeat(16));
    assert_eq!(knocks[0]["name"], "Anna's phone");
    assert_eq!(knocks[0]["platform"], "ios");
    assert_eq!(knocks[0]["code"], "0101 0101 0101 0101");
    assert_eq!(knocks[0]["state"], "waiting");
    assert_eq!(b["invites"][0]["devices"], serde_json::json!([]));

    // The tray's token is any local account's: it learns that two ask, and not who.
    let (s, summary) = send(&app, summary_req()).await;
    assert_eq!((s, &summary["invite_knocks"]), (StatusCode::OK, &2.into()));
    let raw = summary.to_string();
    assert!(!raw.contains("Anna") && !raw.contains("0101"), "{raw}");

    let decide = |n: &str, what: &str| {
        let path = format!(
            "/api/v1/invites/{}/knocks/{}/{what}",
            invite.id,
            n.repeat(16)
        );
        axum::http::Request::post(path).body(Body::empty()).unwrap()
    };
    let (s, _) = send(&app, decide("01", "approve")).await;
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

    let (s, _) = send(&app, decide("02", "deny")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let declined = Answer::Denied(Denial::Declined);
    assert_eq!(friends[1].answer(), Some(declined));
    for what in ["approve", "deny"] {
        let (s, b) = send(&app, decide("02", what)).await;
        assert_eq!(
            (s, &b["code"]),
            (StatusCode::NOT_FOUND, &"invite_knock_gone".into())
        );
    }
}
