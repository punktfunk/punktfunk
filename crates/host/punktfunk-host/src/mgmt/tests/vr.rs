//! What `GET /status` says of VR, and the development route behind `punktfunk-host
//! vr-output-test`. What that route plays in a session is tested in `native::tests::vr`; its
//! tests here run no VR host, each in a child of its own: another test's VR host is this
//! process's too.

use super::*;
use crate::test_support::in_scratch_child;

/// Set on the child only.
const CHILD: &str = "PF_STATUS_VR_TEST_CHILD";

/// `/status` says `vr: true` on a host that offers VR, which is how a door learns of a seat's
/// offer. A host whose SteamVR is missing leaves the field out. The body runs in a child on a
/// seat host: the VR host is process-global, and its driver socket is in the home directory.
#[tokio::test]
async fn the_status_says_whether_the_host_offers_vr() {
    if std::env::var_os(CHILD).is_none() {
        let module = module_path!().split_once("::").expect("crate::module").1;
        let test = format!("{module}::the_status_says_whether_the_host_offers_vr");
        super::own_account::on_seat(&test, CHILD, false);
        return;
    }
    let app = test_app(test_state(), None);
    for offers in [false, true] {
        let _host = crate::native::vr_host(offers);
        let (status, json) = send(&app, get_req("/api/v1/status")).await;
        assert_eq!(status, StatusCode::OK, "{json}");
        let vr = offers.then_some(serde_json::Value::Bool(true));
        assert_eq!(json.get("vr"), vr.as_ref(), "{json}");
    }
}

fn play(body: serde_json::Value) -> axum::http::Request<Body> {
    json_req(Method::POST, "/api/v1/vr/output", body)
}

/// The operator's bearer from this machine alone. The API document does not list the route.
#[tokio::test]
async fn only_the_operator_plays_a_test_output() {
    if !in_scratch_child(module_path!(), "only_the_operator_plays_a_test_output") {
        return;
    }
    let app = test_app(test_state(), None);
    let off = || play(serde_json::json!({"play": "off"}));
    let (status, json) = send(&app, off()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["error"], "this host runs no VR");
    for token in ["plugin-secret", "demo-secret"] {
        let (status, _) = send(&app, with_bearer(off(), token)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{token}");
    }
    let (status, _) = send(&app, with_bearer(off(), "wrong")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let mut remote = off();
    let peer = PeerAddr("192.168.1.9:40000".parse().unwrap());
    remote.extensions_mut().insert(peer);
    assert_eq!(send(&app, remote).await.0, StatusCode::UNAUTHORIZED);
    assert!(!openapi_json().contains("vr/output"));
}

/// Every number out of its range is refused by name, before the host is looked for.
#[tokio::test]
async fn a_test_output_out_of_range_is_refused() {
    if !in_scratch_child(module_path!(), "a_test_output_out_of_range_is_refused") {
        return;
    }
    let app = test_app(test_state(), None);
    let pulse = |hz: f64, amplitude: f64, ms: u64| {
        serde_json::json!({"play": "pulse", "hand": "left", "frequency_hz": hz,
            "amplitude": amplitude, "ms": ms})
    };
    let effect = |bytes: &str, ms: Option<u64>| serde_json::json!({"play": "effect", "hand": "both", "bytes": bytes, "ms": ms});
    let eleven = "21".repeat(11);
    for body in [
        pulse(15.26, 0.0, 0),
        pulse(3333.0, 1.0, 10_000),
        effect(&eleven, None),
        effect(&eleven, Some(60_000)),
    ] {
        let (status, _) = send(&app, play(body.clone())).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }
    for (body, why) in [
        (pulse(15.0, 0.5, 10), "frequency"),
        (pulse(3334.0, 0.5, 10), "frequency"),
        (pulse(160.0, 1.1, 10), "amplitude"),
        (pulse(160.0, -0.1, 10), "amplitude"),
        (pulse(160.0, 0.5, 10_001), "pulse"),
        (effect(&"21".repeat(10), None), "11 bytes"),
        (effect(&"21".repeat(12), None), "11 bytes"),
        (effect(&"zz".repeat(11), None), "11 bytes"),
        (effect(&eleven, Some(60_001)), "60000 ms"),
        (
            serde_json::json!({"play": "effect", "hand": "foot", "bytes": eleven}),
            "hand",
        ),
    ] {
        let (status, json) = send(&app, play(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(json["error"].as_str().unwrap().contains(why), "{json}");
    }
    let long = effect(&"2".repeat(2_000), None);
    let (status, _) = send(&app, play(long)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}
