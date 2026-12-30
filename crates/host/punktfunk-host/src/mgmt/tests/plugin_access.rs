//! Plugin access requests: ownership, decisions, form grants and refusals.

use super::*;
use crate::test_support::abs;

/// The next `plugins.changed` for `id`, failing on timeout. Subscribe BEFORE the call so the
/// event cannot race past the receiver.
async fn expect_plugins_changed(
    mut rx: tokio::sync::broadcast::Receiver<crate::events::HostEvent>,
    id: &str,
) {
    let seen = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Ok(ev) = rx.recv().await {
                if let crate::events::EventKind::PluginsChanged { id: got } = ev.kind {
                    if got == id {
                        return;
                    }
                }
            }
        }
    })
    .await;
    assert!(seen.is_ok(), "no plugins.changed for {id} within 5s");
}

/// A request lands pending, the same plugin reads its own rows, and the shared runner token —
/// which carries no plugin identity — gets 403 on both.
#[tokio::test]
async fn plugin_access_request_and_own_rows() {
    let dir = crate::test_support::tempdir().unwrap();
    let wanted = crate::test_support::tempdir().unwrap();
    let app = test_app_access(test_state(), dir.path());
    let path = wanted
        .path()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .to_string();

    let rx = crate::events::bus().subscribe_live();
    let body = serde_json::json!({ "paths": [{ "path": path }], "reason": "library folder" });
    let (s, json) = send(
        &app,
        with_bearer(
            json_req(Method::POST, "/api/v1/plugin-access/requests", body),
            "demo-secret",
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{json}");
    assert_eq!(json[0]["outcome"], "pending");
    assert_eq!(json[0]["path"], path);
    // The new row announces itself.
    expect_plugins_changed(rx, "demo").await;

    let (s, json) = send(
        &app,
        with_bearer(get_req("/api/v1/plugin-access/requests"), "demo-secret"),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{json}");
    assert_eq!(json["plugin"], "demo");
    assert_eq!(json["pending"][0]["path"], path);
    assert_eq!(json["pending"][0]["reason"], "library folder");

    for req in [
        json_req(
            Method::POST,
            "/api/v1/plugin-access/requests",
            serde_json::json!({ "paths": [{ "path": path }] }),
        ),
        json_req(
            Method::POST,
            "/api/v1/plugin-access/requests",
            serde_json::json!({ "paths": [] }),
        ),
    ] {
        let (s, _) = send(&app, with_bearer(req, "plugin-secret")).await;
        assert_eq!(
            s,
            StatusCode::FORBIDDEN,
            "the shared runner token has no identity"
        );
    }
    let (s, _) = send(
        &app,
        with_bearer(get_req("/api/v1/plugin-access/requests"), "plugin-secret"),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

/// Another plugin's token sees only its own rows and cannot reach the admin decision.
#[tokio::test]
async fn plugin_access_rows_stay_with_their_plugin() {
    let dir = crate::test_support::tempdir().unwrap();
    let wanted = crate::test_support::tempdir().unwrap();
    let app = test_app_access(test_state(), dir.path());
    let path = wanted
        .path()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .to_string();

    let (s, _) = send(
        &app,
        with_bearer(
            json_req(
                Method::POST,
                "/api/v1/plugin-access/requests",
                serde_json::json!({ "paths": [{ "path": path }] }),
            ),
            "demo-secret",
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    // `other` gets an empty snapshot, not demo's row.
    let (s, json) = send(
        &app,
        with_bearer(get_req("/api/v1/plugin-access/requests"), "other-secret"),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{json}");
    assert_eq!(json["plugin"], "other");
    assert!(json["pending"].as_array().unwrap().is_empty());

    // And no plugin token may decide — demo's own row included.
    let decide = |token: &str| {
        with_bearer(
            json_req(
                Method::POST,
                "/api/v1/plugin-access/demo/decide",
                serde_json::json!({ "path": path, "decision": "allow" }),
            ),
            token,
        )
    };
    let (s, _) = send(&app, decide("demo-secret")).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = send(&app, decide("other-secret")).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // The admin overview is likewise off-lane.
    let (s, _) = send(
        &app,
        with_bearer(get_req("/api/v1/plugin-access"), "demo-secret"),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

/// Allow turns the pending row into a grant; deny sticks across a rebuilt store; a denied
/// repost answers `denied` and files nothing.
#[tokio::test]
async fn plugin_access_decisions_land_and_stick() {
    let dir = crate::test_support::tempdir().unwrap();
    let wanted = crate::test_support::tempdir().unwrap();
    let denied_dir = crate::test_support::tempdir().unwrap();
    let app = test_app_access(test_state(), dir.path());
    let allow_path = wanted
        .path()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let deny_path = denied_dir
        .path()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .to_string();

    let post = |p: &str| {
        with_bearer(
            json_req(
                Method::POST,
                "/api/v1/plugin-access/requests",
                serde_json::json!({ "paths": [{ "path": p }] }),
            ),
            "demo-secret",
        )
    };
    assert_eq!(send(&app, post(&allow_path)).await.0, StatusCode::OK);
    assert_eq!(send(&app, post(&deny_path)).await.0, StatusCode::OK);

    let rx = crate::events::bus().subscribe_live();
    let (s, json) = send(
        &app,
        json_req(
            Method::POST,
            "/api/v1/plugin-access/demo/decide",
            serde_json::json!({ "path": allow_path, "decision": "allow" }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{json}");
    assert_eq!(json["grants"][0]["path"], allow_path);
    assert_eq!(json["grants"][0]["by"], "console");
    assert!(json["pending"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["path"] != allow_path));
    expect_plugins_changed(rx, "demo").await;

    let (s, json) = send(
        &app,
        json_req(
            Method::POST,
            "/api/v1/plugin-access/demo/decide",
            serde_json::json!({ "path": deny_path, "decision": "deny" }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{json}");
    assert_eq!(json["denied"], serde_json::json!([deny_path]));

    // Rebuilt store over the same dir: the denial still answers, without a new row.
    let app2 = test_app_access(test_state(), dir.path());
    let (s, json) = send(&app2, post(&deny_path)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json[0]["outcome"], "denied");

    // The admin overview lists both verdicts under the plugin.
    let (s, json) = send(&app, get_req("/api/v1/plugin-access")).await;
    assert_eq!(s, StatusCode::OK, "{json}");
    let demo = json
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["plugin"] == "demo")
        .expect("demo row");
    assert_eq!(demo["grants"].as_array().unwrap().len(), 1);
    assert_eq!(demo["denied"], serde_json::json!([deny_path]));

    // Deciding a path that was never asked for is a 404.
    let (s, _) = send(
        &app,
        json_req(
            Method::POST,
            "/api/v1/plugin-access/demo/decide",
            serde_json::json!({ "path": deny_path, "decision": "allow" }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// A file a form hands over grants its folder, and the grant goes when the form lets go.
#[tokio::test]
async fn plugin_access_form_grants_go_with_the_form() {
    let dir = crate::test_support::tempdir().unwrap();
    let saves = crate::test_support::tempdir().unwrap();
    let app = test_app_access(test_state(), dir.path());
    let folder = saves.path().canonicalize().unwrap();
    let ini = folder.join("game.ini");
    std::fs::write(&ini, "x").unwrap();
    let ini = ini.to_string_lossy().into_owned();

    let (s, json) = send(
        &app,
        json_req(
            Method::POST,
            "/api/v1/plugin-access/demo/decide",
            serde_json::json!({
                "path": ini, "decision": "allow", "write": true, "form": "game:steam:1",
            }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{json}");
    assert_eq!(json["grants"][0]["path"], folder.to_string_lossy().as_ref());
    assert_eq!(
        json["grants"][0]["forms"],
        serde_json::json!(["game:steam:1"])
    );

    let release = |form: &str, keep: &[&str]| {
        json_req(
            Method::POST,
            "/api/v1/plugin-access/demo/release",
            serde_json::json!({ "form": form, "keep": keep }),
        )
    };
    let (s, json) = send(&app, release("game:steam:1", &[&ini])).await;
    assert_eq!(s, StatusCode::OK, "{json}");
    assert_eq!(json["grants"].as_array().unwrap().len(), 1, "{json}");
    let (s, json) = send(&app, release("game:steam:1", &[])).await;
    assert_eq!(s, StatusCode::OK, "{json}");
    assert_eq!(json["grants"], serde_json::json!([]));
    assert_eq!(
        send(&app, release("", &[])).await.0,
        StatusCode::BAD_REQUEST
    );
}

/// A refused path is an answer, not a row; a plugin-authored reason loses its control bytes.
#[tokio::test]
async fn plugin_access_refusals_and_reason_sanitizing() {
    let dir = crate::test_support::tempdir().unwrap();
    let wanted = crate::test_support::tempdir().unwrap();
    let app = test_app_access(test_state(), dir.path());
    let path = wanted
        .path()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .to_string();

    let (s, json) = send(
        &app,
        with_bearer(
            json_req(
                Method::POST,
                "/api/v1/plugin-access/requests",
                serde_json::json!({
                    "paths": [
                        { "path": abs("/") },
                        { "path": "relative/dir" },
                        { "path": path },
                    ],
                    "reason": "games\u{7}\u{2066}\n library"
                }),
            ),
            "demo-secret",
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{json}");
    let outcomes: Vec<&str> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes[0], "refused:broad_root");
    assert_eq!(outcomes[1], "refused:not_absolute");
    assert_eq!(outcomes[2], "pending");

    let (s, json) = send(
        &app,
        with_bearer(get_req("/api/v1/plugin-access/requests"), "demo-secret"),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // One row only — the refused paths never became rows — with the controls stripped.
    assert_eq!(json["pending"].as_array().unwrap().len(), 1);
    assert_eq!(json["pending"][0]["reason"], "games library");

    // The cap is in Unicode chars: a longer reason is truncated, not refused.
    let other = crate::test_support::tempdir().unwrap();
    let (s, _) = send(
        &app,
        with_bearer(
            json_req(
                Method::POST,
                "/api/v1/plugin-access/requests",
                serde_json::json!({
                    "paths": [{ "path": other.path().canonicalize().unwrap().to_string_lossy() }],
                    "reason": "x".repeat(200)
                }),
            ),
            "demo-secret",
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, json) = send(
        &app,
        with_bearer(get_req("/api/v1/plugin-access/requests"), "demo-secret"),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let reasons: Vec<&str> = json["pending"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["reason"].as_str())
        .collect();
    assert!(reasons.iter().any(|r| r.chars().count() == 120));
}

/// `\\nas\games\roms` in a query.
const NET_ROOT: &str = "%5C%5Cnas%5Cgames%5Croms";

/// One well-formed call to each network-folder route.
fn net_calls() -> Vec<axum::http::Request<Body>> {
    let put = format!("/api/v1/plugin-access/net/file?path={NET_ROOT}%5Ca.sfc&offset=0");
    vec![
        get_req(&format!("/api/v1/plugin-access/net/tree?path={NET_ROOT}")),
        get_req(&format!(
            "/api/v1/plugin-access/net/file?path={NET_ROOT}%5Ca.sfc"
        )),
        axum::http::Request::put(put).body(Body::from("x")).unwrap(),
        json_req(
            Method::POST,
            "/api/v1/plugin-access/net/change",
            serde_json::json!({ "op": "mkdir", "path": r"\\nas\games\roms\new" }),
        ),
    ]
}

/// The network-folder routes act for one plugin: the shared runner token and the operator's
/// carry none, and get 403.
#[tokio::test]
async fn net_routes_need_a_plugin_s_own_token() {
    let dir = crate::test_support::tempdir().unwrap();
    let app = test_app_access(test_state(), dir.path());
    for token in ["plugin-secret", "test-secret"] {
        for req in net_calls() {
            let uri = req.uri().clone();
            let (s, _) = send(&app, with_bearer(req, token)).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{token} {uri}");
        }
    }
}

/// Off Windows no path is a network path: each route answers a bare 404, which the kit reads as
/// a host without network folders. A request it can't read answers 400 first.
#[cfg(not(windows))]
#[tokio::test]
async fn net_routes_answer_a_bare_404_off_windows() {
    let dir = crate::test_support::tempdir().unwrap();
    let app = test_app_access(test_state(), dir.path());
    for req in net_calls() {
        let uri = req.uri().clone();
        let (s, body) = send(&app, with_bearer(req, "demo-secret")).await;
        assert_eq!(
            (s, body.get("code")),
            (StatusCode::NOT_FOUND, None),
            "{uri}"
        );
    }
    let change = |body: serde_json::Value| {
        let req = json_req(Method::POST, "/api/v1/plugin-access/net/change", body);
        with_bearer(req, "demo-secret")
    };
    let path = r"\\nas\games\roms\a";
    for req in [
        change(serde_json::json!({ "op": "rename", "path": path })),
        change(serde_json::json!({ "op": "chmod", "path": path })),
        change(serde_json::json!({ "op": "mkdir" })),
        with_bearer(get_req("/api/v1/plugin-access/net/tree"), "demo-secret"),
        with_bearer(
            axum::http::Request::put(format!("/api/v1/plugin-access/net/file?path={NET_ROOT}"))
                .body(Body::from("x"))
                .unwrap(),
            "demo-secret",
        ),
    ] {
        let uri = req.uri().clone();
        assert_eq!(send(&app, req).await.0, StatusCode::BAD_REQUEST, "{uri}");
    }
}

/// A chunk of 8 MiB passes the body limit and one byte more doesn't, on the router each
/// plugin's pipe serves too.
#[tokio::test]
async fn a_chunk_is_at_most_8_mib() {
    let dir = crate::test_support::tempdir().unwrap();
    let app = test_app_access(test_state(), dir.path());
    let put = |len: usize| {
        let uri = format!("/api/v1/plugin-access/net/file?path={NET_ROOT}%5Ca.sfc&offset=0");
        let req = axum::http::Request::put(uri)
            .body(Body::from(vec![0u8; len]))
            .unwrap();
        with_bearer(req, "demo-secret")
    };
    let max = crate::plugins::netfs::MAX_CHUNK;
    assert_ne!(send(&app, put(max)).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        send(&app, put(max + 1)).await.0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

/// A plugin called `net` still reaches its decision: the literal `net` routes beside it take
/// nothing from `{plugin}`.
#[tokio::test]
async fn a_plugin_called_net_keeps_its_decision_route() {
    let dir = crate::test_support::tempdir().unwrap();
    let app = test_app_access(test_state(), dir.path());
    let decide = json_req(
        Method::POST,
        "/api/v1/plugin-access/net/decide",
        serde_json::json!({ "path": abs("/never/asked"), "decision": "allow" }),
    );
    let (s, body) = send(&app, decide).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "there is no pending request for that path");
}
