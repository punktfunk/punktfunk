//! The friend invites: what they answer, and the three reasons a host makes none.

use super::*;
use crate::invites::{Invites, LinkHost};
use crate::mgmt::shared::Code;

/// A host whose invite server setting is `server`, with `refused` as `serve` works it out.
fn state_with(server: &'static str, refused: Option<Code>) -> Arc<AppState> {
    let state = test_state();
    let host = LinkHost {
        fp: "aa",
        pq: "bb",
        name: "test-host",
    };
    let path = crate::test_support::scratch().join("invites.json");
    let invites = Invites::open(path, move || server.into(), refused, host);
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
    assert_eq!(made["access_expires_unix"], made["expires_unix"]);
    assert_eq!(made["state"], "connecting");
    let link = made["link"].as_str().unwrap();
    assert!(link.starts_with("punktfunk://invite/"), "{link}");
    assert!(
        link.ends_with("?server=invite.example.org&fp=aa&pq=bb&name=test-host"),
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
        "lifetime_secs": 604800, "grants": 0, "until_disconnect": true,
    });
    let (s, made) = make(&app, body).await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    assert_eq!(made["access_level"], "view");
    assert!(made["access_expires_unix"].is_null());
    assert_eq!(made["until_disconnect"], true);
}

#[tokio::test]
async fn an_invite_lasts_seven_days_at_most() {
    let app = test_app(state_with("invite.example.org", None), None);
    for body in [
        serde_json::json!({"lifetime_secs": 604801}),
        serde_json::json!({"lifetime_secs": 0}),
        serde_json::json!({"grants": 0x8000_0000_u32}),
        serde_json::json!({"until_disconnect": true}),
    ] {
        let (s, b) = make(&app, body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {b}");
    }
}

#[tokio::test]
async fn a_host_that_makes_no_invite_says_why() {
    let named = "invite.example.org";
    let seats = super::door::a_box_with_seats();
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
        (
            test_app_door(state_with(named, None), None, seats),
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
