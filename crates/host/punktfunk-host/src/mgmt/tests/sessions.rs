//! Live-session routes, `/status` and the tray's local summary.

use super::*;

fn fake_native_session(
    width: u32,
    height: u32,
    fps: u32,
) -> crate::session_status::LiveSessionGuard {
    let packed = ((width as u64) << 32) | ((height as u64) << 16) | fps as u64;
    // Desktop stream: no game row.
    crate::session_status::register(crate::session_status::Registration {
        mode: Arc::new(std::sync::atomic::AtomicU64::new(packed)),
        client_name: Some("studio-deck".into()),
        ..crate::session_status::Registration::fake("test-client")
    })
}

/// Every per-session route on an id nothing is streaming: a 404 in the ApiError envelope,
/// never a panic and never another session's teardown.
#[tokio::test]
async fn a_per_session_route_404s_an_unknown_id() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);
    let (_live, stop, _quit, idr) = fake_session_with_flags("aabbccddeeff");
    let ghost = u64::MAX;

    for req in [
        axum::http::Request::delete(format!("/api/v1/session/{ghost}"))
            .body(Body::empty())
            .unwrap(),
        axum::http::Request::post(format!("/api/v1/session/{ghost}/idr"))
            .body(Body::empty())
            .unwrap(),
        json_req(
            Method::PUT,
            &format!("/api/v1/session/{ghost}/audio"),
            serde_json::json!({ "muted": true }),
        ),
        json_req(
            Method::PUT,
            &format!("/api/v1/session/{ghost}/access"),
            serde_json::json!({ "level": "view" }),
        ),
    ] {
        let (status, body) = send(&app, req).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body["error"].is_string(), "ApiError envelope: {body}");
    }
    assert!(
        !stop.load(Ordering::SeqCst),
        "the live session is untouched"
    );
    assert!(!idr.load(Ordering::Relaxed));
}

/// `GET /session/last` answers a host that has streamed and a host that has not: a list,
/// never a 404 and never a 500. A stopped session arrives on it with the reason attached.
#[tokio::test]
async fn the_last_session_route_answers_before_and_after_a_session() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);

    let (status, body) = send(&app, get_req("/api/v1/session/last")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["sessions"].is_array(),
        "always a list, empty on a host that has not streamed: {body}"
    );

    let one = fake_session_with_flags("aabbccddeeff").0;
    let id = one.id;
    let del = axum::http::Request::delete(format!("/api/v1/session/{id}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, del).await.0, StatusCode::NO_CONTENT);
    drop(one);

    let (status, body) = send(&app, get_req("/api/v1/session/last")).await;
    assert_eq!(status, StatusCode::OK);
    // By id: the ring is process-global and bounded, so a count is not a claim.
    let mine = body["sessions"]
        .as_array()
        .expect("a list")
        .iter()
        .find(|s| s["id"] == id)
        .unwrap_or_else(|| panic!("session {id} is on the list: {body}"));
    assert_eq!(mine["ended"], "stopped_by_operator");
    assert_eq!(mine["mode"], "1920x1080@60");
    assert_eq!(mine["codec"], "hevc");
    // No video loop ran, so it has no totals to claim — absent, not zero.
    assert!(mine.get("frames_sent").is_none(), "{mine}");
}

/// A pad session is listed under `controllers`, never as a session, and the per-session stop
/// ends it by its id.
#[tokio::test]
async fn a_pad_session_is_listed_apart_and_stops_by_its_id() {
    use crate::session_status::pads;
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);
    let life = crate::lifecycle::Lifecycle::new();
    let controls = crate::session_status::SessionControls::open();
    let gamepad = punktfunk_core::quic::GRANT_GAMEPAD;
    controls.grants.store(gamepad, Ordering::Relaxed);
    let id = crate::session_status::next_id();
    let _listed = pads::register(pads::PadSession {
        id,
        life: life.clone(),
        controls,
        client: "aabbccddeeff".into(),
        client_name: Some("Phone".into()),
        plane: crate::events::Plane::Native,
        started: std::time::Instant::now(),
    });

    let (status, body) = send(&app, get_req("/api/v1/status")).await;
    assert_eq!(status, StatusCode::OK);
    let row = body["controllers"]
        .as_array()
        .expect("a list")
        .iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("pad session {id} is listed: {body}"));
    assert_eq!(row["client_name"], "Phone");
    assert_eq!(row["access_level"], "controller");
    let sessions = body["sessions"].as_array().expect("a list");
    assert!(sessions.iter().all(|s| s["id"] != id), "no session: {body}");
    assert_eq!(body["active_sessions"], sessions.len());

    let del = axum::http::Request::delete(format!("/api/v1/session/{id}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, del).await.0, StatusCode::NO_CONTENT);
    let stopped = crate::events::SessionEndReason::StoppedByOperator;
    assert_eq!(life.reason(), Some(stopped));
}

/// With two clients on one host, stopping one leaves the other streaming, and the id-less
/// `DELETE /session` takes both.
#[tokio::test]
async fn a_per_session_stop_drops_only_that_session() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);
    let (one, stop1, quit1, idr1) = fake_session_with_flags("aabbccddeeff");
    let (_two, stop2, quit2, idr2) = fake_session_with_flags("112233445566");

    let del = axum::http::Request::delete(format!("/api/v1/session/{}", one.id))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, del).await.0, StatusCode::NO_CONTENT);
    assert!(stop1.load(Ordering::SeqCst) && quit1.load(Ordering::SeqCst));
    assert!(
        !stop2.load(Ordering::SeqCst),
        "the other client keeps streaming"
    );

    // Same for the keyframe: one id, one encoder.
    let post = axum::http::Request::post(format!("/api/v1/session/{}/idr", one.id))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, post).await.0, StatusCode::ACCEPTED);
    assert!(idr1.load(Ordering::Relaxed));
    assert!(!idr2.load(Ordering::Relaxed));

    // The id-less form stops every live session.
    let all = axum::http::Request::delete("/api/v1/session")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, all).await.0, StatusCode::NO_CONTENT);
    assert!(stop2.load(Ordering::SeqCst) && quit2.load(Ordering::SeqCst));
}

/// Mute is per session: the other client on the same display keeps its audio, and the
/// state is on `/status` so the operator sees why one of them is silent.
///
/// The wire half — that a muted session stops sending datagrams — needs two real clients
/// on a real host; this covers the flag the audio thread reads.
#[tokio::test]
async fn muting_one_session_leaves_the_other_hearing() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);
    let (one, ..) = fake_session_with_flags("aabbccddeeff");
    let (two, ..) = fake_session_with_flags("112233445566");
    let muted = |id: u64| {
        crate::session_status::controls(id)
            .unwrap()
            .muted
            .load(Ordering::SeqCst)
    };

    let (status, _) = send(
        &app,
        json_req(
            Method::PUT,
            &format!("/api/v1/session/{}/audio", one.id),
            serde_json::json!({ "muted": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(muted(one.id));
    assert!(
        !muted(two.id),
        "the session sharing the sink still hears it"
    );

    let (_, body) = send(&app, get_req("/api/v1/status")).await;
    let row = |id: u64| {
        body["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
            .unwrap()
    };
    assert_eq!(row(one.id)["muted"], true, "{body}");
    assert_eq!(row(two.id)["muted"], false);

    // Unmute puts it back without touching the sibling.
    let (status, _) = send(
        &app,
        json_req(
            Method::PUT,
            &format!("/api/v1/session/{}/audio", one.id),
            serde_json::json!({ "muted": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!muted(one.id));
}

/// The operator mutes a Moonlight session like any other. Its access and player stay refused:
/// that plane has no lane for either.
#[tokio::test]
async fn a_moonlight_session_can_be_muted() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);
    let (row, _life) = crate::session_status::tests::fake_compat();
    let mut answers = Vec::new();
    for (lane, body) in [
        ("audio", serde_json::json!({ "muted": true })),
        ("player", serde_json::json!({ "slot": 1 })),
    ] {
        let uri = format!("/api/v1/session/{}/{lane}", row.id);
        answers.push(send(&app, json_req(Method::PUT, &uri, body)).await.0);
    }
    assert_eq!(answers, [StatusCode::NO_CONTENT, StatusCode::CONFLICT]);
    let controls = crate::session_status::controls(row.id).unwrap();
    assert!(controls.muted.load(Ordering::SeqCst));
}

/// The operator places one session's player: the pick lands on that row of `/status`
/// and nothing else, and it can be handed back.
///
/// Whether the pool actually hands that slot over is pinned in `pf_inject::pad_pool`
/// against a private pool — the process-wide one is shared with every other test here.
#[tokio::test]
async fn placing_a_player_touches_only_that_session() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);
    let (one, ..) = fake_session_with_flags("aabbccddeeff");
    let (two, ..) = fake_session_with_flags("112233445566");
    let pick = |id: u64, body: serde_json::Value| {
        json_req(Method::PUT, &format!("/api/v1/session/{id}/player"), body)
    };

    // Past the host's slot count: refused, so no console can store a slot no pad can take.
    let (status, _) = send(&app, pick(one.id, serde_json::json!({ "slot": 16 }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // An id nothing is streaming is never another session's controllers.
    let ghost = one.id + two.id + 1000;
    let (status, _) = send(&app, pick(ghost, serde_json::json!({ "slot": 1 }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = send(&app, pick(one.id, serde_json::json!({ "slot": 1 }))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["slot"], 1, "{body}");

    let (_, body) = send(&app, get_req("/api/v1/status")).await;
    let row = |id: u64| {
        body["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
            .unwrap()
    };
    assert_eq!(row(one.id)["preferred_pad_slot"], 1, "{body}");
    assert!(
        row(two.id)["preferred_pad_slot"].is_null(),
        "the other session keeps the first-free claim"
    );
    // Both rows carry the pads column whether or not anything is placed.
    assert_eq!(row(two.id)["pads"], serde_json::json!([]));

    // Handing it back leaves the row unplaced again.
    let (status, _) = send(&app, pick(one.id, serde_json::json!({ "slot": null }))).await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = send(&app, get_req("/api/v1/status")).await;
    assert!(body["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["preferred_pad_slot"].is_null()));
}

/// A share joins one session's pads to a player for this session only: the stored pick
/// stays, and a plain pick ends the share.
#[tokio::test]
async fn sharing_a_player_leaves_the_stored_pick_alone() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);
    let (one, ..) = fake_session_with_flags("aabbccddeeff");
    let pick = |body: serde_json::Value| {
        json_req(
            Method::PUT,
            &format!("/api/v1/session/{}/player", one.id),
            body,
        )
    };
    let row = |body: &serde_json::Value| {
        body["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == one.id)
            .cloned()
            .unwrap()
    };

    let (status, body) = send(&app, pick(serde_json::json!({ "slot": 2, "share": true }))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["share"], true, "{body}");
    let (_, body) = send(&app, get_req("/api/v1/status")).await;
    assert_eq!(row(&body)["shared_pad_slot"], 2, "{body}");
    assert!(row(&body)["preferred_pad_slot"].is_null(), "{body}");

    // Without a slot there is nothing to share: the session goes back to its own pads.
    let (_, body) = send(
        &app,
        pick(serde_json::json!({ "slot": null, "share": true })),
    )
    .await;
    assert_eq!(body["share"], false, "{body}");
    let (_, body) = send(&app, get_req("/api/v1/status")).await;
    assert!(row(&body)["shared_pad_slot"].is_null(), "{body}");
}

/// A live re-point moves the mask the input thread reads, and cannot widen past the
/// pairing: these sessions are paired controller-only, so `full` comes back clamped.
#[tokio::test]
async fn a_live_access_change_applies_to_the_running_session() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);
    let (one, ..) = fake_session_with_flags("aabbccddeeff");
    let (two, ..) = fake_session_with_flags("112233445566");
    let grants = |id: u64| {
        crate::session_status::controls(id)
            .unwrap()
            .grants
            .load(Ordering::Relaxed)
    };
    let before_other = grants(two.id);

    let (status, body) = send(
        &app,
        json_req(
            Method::PUT,
            &format!("/api/v1/session/{}/access", one.id),
            serde_json::json!({ "level": "view" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["level"], "view", "{body}");
    assert_eq!(
        grants(one.id),
        punktfunk_core::quic::GRANT_PRESET_VIEW_ONLY,
        "the live mask moved, with no reconnect"
    );
    assert_eq!(
        grants(two.id),
        before_other,
        "the other session is untouched"
    );

    // Handing the pad back: `full` is asked for, the controller-only pairing is what lands.
    let (status, body) = send(
        &app,
        json_req(
            Method::PUT,
            &format!("/api/v1/session/{}/access", one.id),
            serde_json::json!({ "level": "full" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["grants"].as_u64().unwrap() as u32,
        punktfunk_core::quic::GRANT_PRESET_CONTROLLER_ONLY,
        "clamped to the pairing's ceiling: {body}"
    );
    assert_eq!(
        grants(one.id),
        punktfunk_core::quic::GRANT_PRESET_CONTROLLER_ONLY
    );

    // Neither field, an unknown level, and a reserved bit are all 400s.
    for bad in [
        serde_json::json!({}),
        serde_json::json!({ "level": "admin" }),
        serde_json::json!({ "grants": punktfunk_core::quic::GRANT_RESERVED }),
    ] {
        let (status, body) = send(
            &app,
            json_req(
                Method::PUT,
                &format!("/api/v1/session/{}/access", one.id),
                bad,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["error"].is_string());
    }
}

/// A native session must read as streaming in `/local/summary`. The GameStream `streaming` flag
/// stays false for the whole native stream, so the tray must not key off that flag alone.
#[tokio::test]
async fn local_summary_reports_a_native_session_as_streaming() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);

    let (status, body) = send(&app, summary_req()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["video_streaming"], false);
    assert_eq!(body["session"], serde_json::Value::Null);

    let session = fake_native_session(3840, 2160, 120);
    let (_, body) = send(&app, summary_req()).await;
    assert_eq!(body["video_streaming"], true, "native session: {body}");
    assert_eq!(body["audio_streaming"], true, "native session: {body}");
    assert_eq!(body["session"]["width"], 3840);
    assert_eq!(body["session"]["height"], 2160);
    assert_eq!(body["session"]["fps"], 120);
    // Live `client_name` is for the tray connect toast; idle-side is the next test.
    assert_eq!(body["client_name"], "studio-deck");

    drop(session);
    let (_, body) = send(&app, summary_req()).await;
    assert_eq!(body["video_streaming"], false);
    assert_eq!(body["session"], serde_json::Value::Null);
    assert_eq!(
        body["client_name"],
        serde_json::Value::Null,
        "no live session → no client name in the summary"
    );
}

/// `/local/summary` takes the tray token from loopback: position alone is nobody on a box
/// with several accounts, and a LAN peer is refused with the token. The body must not carry
/// PINs, fingerprints, or a paired-but-idle device's name. This test pairs a device and
/// registers no session so `client_name` stays absent.
#[tokio::test]
async fn local_summary_takes_the_tray_token_from_loopback_only_and_is_non_sensitive() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(
            Some(crate::test_support::scratch().join("pf-mgmt-summary.json")),
            None,
            false,
        )
        .unwrap(),
    );
    np.add("secret-device-name", "deadbeefcafe0123").unwrap();
    let app = test_app_native(test_state(), np);

    let (status, body) = send(&app, summary_req()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["video_streaming"], false);
    assert_eq!(body["native_paired_clients"], 1);
    assert_eq!(body["pending_approvals"], 0);
    assert!(body["version"].is_string());
    let raw = body.to_string();
    assert!(
        !raw.contains("deadbeefcafe0123") && !raw.contains("secret-device-name"),
        "summary must not leak fingerprints or device names: {raw}"
    );

    let (status, _) = send(&app, summary_req_from("192.168.1.50:40000")).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the local summary must be rejected for a LAN peer, token or not"
    );

    let (status, _) = send(&app, summary_req_from("[::1]:40000")).await;
    assert_eq!(status, StatusCode::OK, "::1 is a loopback peer");

    // Loopback with a wrong bearer: `send` adds the admin one to a request that has none.
    let mut bare = get_req("/api/v1/local/summary");
    bare.extensions_mut()
        .insert(PeerAddr("127.0.0.1:40000".parse().unwrap()));
    bare.headers_mut().insert(
        axum::http::header::AUTHORIZATION,
        axum::http::HeaderValue::from_static("Bearer not-the-tray-token"),
    );
    let (status, _) = send(&app, bare).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "loopback is not a credential: a wrong bearer is refused"
    );

    // `ctl summary` presents the admin token and reaches it through its own lane.
    let mut admin = get_req("/api/v1/local/summary");
    admin
        .extensions_mut()
        .insert(PeerAddr("127.0.0.1:40000".parse().unwrap()));
    let (status, _) = send(&app, admin).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the admin bearer still reads the summary"
    );
}

#[tokio::test]
async fn status_reflects_runtime_state() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let state = test_state();
    let app = test_app(state.clone(), None);

    let (_, body) = send(&app, get_req("/api/v1/status")).await;
    assert_eq!(body["video_streaming"], false);
    assert_eq!(body["session"], serde_json::Value::Null);

    *state.gs.launch.lock().unwrap() = Some(LaunchSession {
        gcm_key: [0; 16],
        rikeyid: 1,
        width: 2560,
        height: 1440,
        fps: 120,
        appid: 1,
        host_audio: false,
        peer_ip: None,
        owner_fp: None,
        gamepad: Default::default(),
    });
    state.gs.streaming.store(true, Ordering::SeqCst);

    let (_, body) = send(&app, get_req("/api/v1/status")).await;
    assert_eq!(body["video_streaming"], true);
    assert_eq!(body["session"]["width"], 2560);
    assert_eq!(body["session"]["fps"], 120);
    assert!(!body.to_string().contains("gcm"));
}

/// A launcher still opening reads `launching`, which holds a client's cover over the stream. The
/// host can't end a launcher, so not even the operator is offered it.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_launcher_that_is_opening_is_not_offered_to_end() {
    use crate::gamelease::{LauncherWindows, WindowSource};
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);
    for launcher in [true, false] {
        let mut req = crate::gamelease::tests::req("steam:ui", Default::default(), true);
        req.launcher = launcher;
        req.window = LauncherWindows::never()
            .filter(|_| launcher)
            .map(WindowSource::Launcher);
        let lease = crate::gamelease::open(req, Box::new(|| {}));
        let _session = crate::session_status::register(crate::session_status::Registration {
            game: Some(lease.shared()),
            ..crate::session_status::Registration::fake("test-client")
        });
        let (_, body) = send(&app, get_req("/api/v1/status")).await;
        let row = &body["games"][0];
        let state = if launcher { "launching" } else { "running" };
        assert_eq!(row["state"], state, "{row}");
        assert_eq!(row["endable"] == true, !launcher, "{row}");
    }
}

#[tokio::test]
async fn stop_session_clears_runtime_state() {
    // This route quits every live native session, a sibling test's included.
    let _registry = crate::session_status::tests::REGISTRY.lock().await;
    let state = test_state();
    let app = test_app(state.clone(), None);
    state.gs.streaming.store(true, Ordering::SeqCst);
    state.gs.audio_streaming.store(true, Ordering::SeqCst);
    *state.gs.launch.lock().unwrap() = Some(LaunchSession {
        gcm_key: [0; 16],
        rikeyid: 0,
        width: 1920,
        height: 1080,
        fps: 60,
        appid: 1,
        host_audio: false,
        peer_ip: None,
        owner_fp: None,
        gamepad: Default::default(),
    });
    // A Moonlight row, and a stand-in for its video loop: the loop ends as `host_ended` the
    // moment `streaming` drops, so the stop's own reason must already be set by then.
    let (_row, life) = crate::session_status::tests::fake_compat();
    let video_loop = {
        let (streaming, life) = (state.gs.streaming.clone(), life.clone());
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        std::thread::spawn(move || {
            while streaming.load(Ordering::SeqCst) && std::time::Instant::now() < until {
                std::hint::spin_loop();
            }
            life.end(crate::events::SessionEndReason::HostEnded);
        })
    };

    let del = axum::http::Request::delete("/api/v1/session")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, del).await.0, StatusCode::NO_CONTENT);
    assert!(!state.gs.streaming.load(Ordering::SeqCst));
    assert!(!state.gs.audio_streaming.load(Ordering::SeqCst));
    assert!(state.gs.launch.lock().unwrap().is_none());
    video_loop.join().unwrap();
    let operator = Some(crate::events::SessionEndReason::StoppedByOperator);
    assert_eq!(life.reason(), operator, "the Moonlight row says why");
}

/// A seat host closes its sessions as a power action's when the door says why, and a plain
/// stop leaves the close untyped. Nothing else in this binary sends the flag.
#[tokio::test]
async fn stop_session_for_power_closes_as_power() {
    let _registry = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);
    let mut closing = crate::power::closing_rx();
    let stop = |query: &str| {
        axum::http::Request::delete(format!("/api/v1/session{query}"))
            .body(Body::empty())
            .unwrap()
    };
    for plain in ["", "?reason=other"] {
        assert_eq!(send(&app, stop(plain)).await.0, StatusCode::NO_CONTENT);
        assert!(!closing.has_changed().unwrap(), "{plain:?} is a plain stop");
    }
    assert_eq!(
        send(&app, stop("?reason=power")).await.0,
        StatusCode::NO_CONTENT
    );
    assert!(*closing.borrow_and_update(), "the sessions close as power");
    // Nothing resets the flag on a seat host. A session that starts afterwards reads no close,
    // and a second power stop still reaches every session.
    let mut later = crate::power::closing_rx();
    assert!(!later.has_changed().unwrap(), "a new session is not closed");
    assert_eq!(
        send(&app, stop("?reason=power")).await.0,
        StatusCode::NO_CONTENT
    );
    assert!(closing.has_changed().unwrap() && later.has_changed().unwrap());
    assert!(*later.borrow_and_update(), "the second stop closes typed");
    crate::power::set_closing(false);
}

/// A door taking a seat over for another device ends the seat host's sessions as taken, not
/// as a quit: the desktop and its game stay for the device taking over. A controller's session
/// goes on: it holds no screen.
#[tokio::test]
async fn stop_session_for_a_take_over_ends_as_stolen() {
    use crate::events::SessionEndReason;
    use crate::session_status::pads;
    let _registry = crate::session_status::tests::REGISTRY.lock().await;
    let app = test_app(test_state(), None);
    let (_g, live) = crate::session_status::tests::fake_session("aabbccddeeff");
    let pad = crate::lifecycle::Lifecycle::new();
    let _pad = pads::register(pads::PadSession {
        id: crate::session_status::next_id(),
        life: pad.clone(),
        controls: crate::session_status::SessionControls::open(),
        client: "112233445566".into(),
        client_name: None,
        plane: crate::events::Plane::Native,
        started: std::time::Instant::now(),
    });
    let del = axum::http::Request::delete("/api/v1/session?reason=taken&by=c0ffee")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, del).await.0, StatusCode::NO_CONTENT);
    assert_eq!(live.reason(), Some(SessionEndReason::Stolen));
    assert!(!live.quit_flag().load(Ordering::SeqCst));
    assert_eq!(pad.reason(), None, "the controller stays");
}

/// A paired device with the launch grant, and its call from this machine: the rest of the
/// launch route is the operator's alone to reach. `state` carries the profile store, if any.
fn desk_devices(store: &str, state: Arc<AppState>) -> (Router, String, String) {
    use punktfunk_core::quic::{GRANT_GAMEPAD, GRANT_LAUNCH};
    let path = crate::test_support::scratch().join(store);
    let np =
        Arc::new(crate::native_pairing::NativePairing::load_with(Some(path), None, false).unwrap());
    let access = |grants| {
        Some(crate::native_pairing::Access {
            grants,
            expires_unix: None,
            until_disconnect: false,
        })
    };
    let (player, guest) = ("a1".repeat(32), "b2".repeat(32));
    np.add_with_access("player", &player, access(GRANT_GAMEPAD | GRANT_LAUNCH))
        .unwrap();
    np.add_with_access("guest", &guest, access(GRANT_GAMEPAD))
        .unwrap();
    (test_app_native(state, np), player, guest)
}

/// `POST /game/launch` for a title no library has, from `peer`, as device `fp` or the operator.
fn desk_launch(peer: &str, fp: Option<&str>) -> axum::http::Request<Body> {
    let body = serde_json::json!({ "app_id": "custom:no-such-desk-title" });
    let mut req = json_req(Method::POST, "/api/v1/game/launch", body);
    req.extensions_mut().insert(PeerAddr(peer.parse().unwrap()));
    if let Some(fp) = fp {
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(fp.to_string())));
    }
    req
}

/// `req` with the door's two headers: the device it vouches for, and its word that the device
/// called from this machine.
fn door_says(
    mut req: axum::http::Request<Body>,
    fp: &str,
    loopback: bool,
) -> axum::http::Request<Body> {
    use axum::http::HeaderValue;
    let headers = req.headers_mut();
    headers.insert(auth::VOUCH_HEADER, HeaderValue::from_str(fp).unwrap());
    if loopback {
        headers.insert(auth::LOOPBACK_HEADER, HeaderValue::from_static("1"));
    }
    req
}

/// A device needs the launch grant and a call from this machine; the operator needs neither.
/// A LAN peer with the grant, a relayed call and a device the door vouches for without its word
/// on loopback are not this device. The door's word counts on its own lane alone: this host's
/// token, from loopback, for a device this host admits. Past the gate, a title the library lacks
/// is the route's own 404.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_desk_launch_takes_the_launch_grant_and_this_machine() {
    let _dir = ConfigDirOverride::new();
    let (app, player, guest) = desk_devices("pf-mgmt-desk-launch.json", test_state());
    let (here, lan) = ("127.0.0.1:40000", "192.168.1.50:40000");
    let code = |body: &serde_json::Value| body["code"].as_str().unwrap_or("").to_string();

    for peer in [here, lan] {
        let (status, body) = send(&app, desk_launch(peer, Some(&guest))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{peer}");
        assert_eq!(code(&body), "device_not_allowed_to_start_games", "{peer}");
    }
    let (status, body) = send(&app, desk_launch(lan, Some(&player))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(code(&body), "local_not_this_device");
    // The certificate lane from the LAN, carrying the door's headers itself.
    let (status, body) = send(
        &app,
        door_says(desk_launch(lan, Some(&player)), &player, true),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a device's own header");
    assert_eq!(code(&body), "local_not_this_device");

    let mut relayed = door_says(desk_launch(here, Some(&player)), &player, true);
    relayed.headers_mut().insert(
        punktfunk_core::provenance::CLIENT_ADDR_HEADER,
        axum::http::HeaderValue::from_static("192.168.1.20"),
    );
    let (status, body) = send(&app, relayed).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a page server's call");
    assert_eq!(code(&body), "local_not_this_device");

    // The door's own call, from loopback, for a device it placed here: loopback on its word.
    let (status, body) = send(&app, door_says(desk_launch(here, None), &player, false)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "no word from the door");
    assert_eq!(code(&body), "local_not_this_device");
    let (status, body) = send(&app, door_says(desk_launch(here, None), &player, true)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the door's word: {body}");
    assert_eq!(code(&body), "local_no_such_game");
    let (status, body) = send(&app, door_says(desk_launch(here, None), &guest, true)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "the word buys no grant");
    assert_eq!(code(&body), "device_not_allowed_to_start_games");

    // The word on any other lane: no device this host admits, a relayed or LAN admin call, the
    // plugin token, and a person the door names with no device.
    let unpaired = "c3".repeat(32);
    let (status, _) = send(&app, door_says(desk_launch(here, None), &unpaired, true)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "a device not paired here");
    let mut relayed = door_says(desk_launch(here, None), &player, true);
    relayed.headers_mut().insert(
        punktfunk_core::provenance::CLIENT_ADDR_HEADER,
        axum::http::HeaderValue::from_static("192.168.1.20"),
    );
    assert_eq!(send(&app, relayed).await.0, StatusCode::UNAUTHORIZED);
    let from_lan = door_says(desk_launch(lan, None), &player, true);
    assert_eq!(send(&app, from_lan).await.0, StatusCode::UNAUTHORIZED);
    let plugin = with_bearer(
        door_says(desk_launch(here, None), &player, true),
        "plugin-secret",
    );
    assert_eq!(send(&app, plugin).await.0, StatusCode::FORBIDDEN);
    let mut person = desk_launch(here, None);
    person.headers_mut().insert(
        crate::mgmt::person::VOUCH_HEADER,
        axum::http::HeaderValue::from_static("a1a1a1a1a1a1"),
    );
    person.headers_mut().insert(
        auth::LOOPBACK_HEADER,
        axum::http::HeaderValue::from_static("1"),
    );
    assert_eq!(send(&app, person).await.0, StatusCode::UNAUTHORIZED);

    // The QUIC tunnel passes neither header: a device's certificate from the LAN stays the LAN.
    let head = crate::webtransport::mgmt::Head {
        m: "POST".into(),
        p: "/api/v1/game/launch".into(),
        h: [
            ("content-type", "application/json"),
            (auth::VOUCH_HEADER, player.as_str()),
            (auth::LOOPBACK_HEADER, "1"),
        ]
        .iter()
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect(),
    };
    let body = br#"{"app_id":"custom:no-such-desk-title"}"#.to_vec();
    let res = crate::webtransport::mgmt::dispatch(
        &app,
        lan.parse().unwrap(),
        "0.0.0.0:9777".parse().unwrap(),
        Some(player.clone()),
        Relay::Direct,
        head,
        body,
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN, "through the tunnel");
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(code(&body), "local_not_this_device");

    for fp in [Some(player.as_str()), None] {
        let (status, body) = send(&app, desk_launch(here, fp)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{fp:?}: {body}");
        assert_eq!(code(&body), "local_no_such_game");
    }
    let (status, _) = send(&app, desk_launch(lan, None)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the admin bearer is loopback-only"
    );

    let (_, host) = send(&app, get_req("/api/v1/host")).await;
    assert_eq!(host["local_play"], true, "a plain host has a desk: {host}");
}

/// A call that names no title leaves the game someone plays at the box, even from a caller that
/// may end it; naming the title ends it, for a device only while it opens the owner's profile.
/// A device's blanket call reaches no other test's games.
#[cfg(target_os = "linux")]
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_blanket_end_leaves_the_desk_s_game() {
    use super::profile_view::{profiles_state, OWNER};
    use crate::desk::lease_tests::{launch, state, target, wait_for};
    let _dir = ConfigDirOverride::new();
    let owner = serde_json::json!({"profiles": [
        {"id": OWNER, "display_name": OWNER, "os_account": {"kind": "operator"}}]});
    let app_state = profiles_state(&crate::test_support::scratch(), owner);
    let store = app_state.profiles.get().unwrap().clone();
    let (app, player, _) = desk_devices("pf-mgmt-desk-end.json", app_state);
    let id = "custom:desk-blanket-end";
    launch(target(id, "sleep 60"));
    let up = crate::gamelease::SHIM_WINDOW + std::time::Duration::from_secs(5);
    wait_for(id, Some("running"), up);
    let end = |body: serde_json::Value| {
        let mut req = json_req(Method::POST, "/api/v1/game/end", body);
        req.extensions_mut()
            .insert(PeerAddr("127.0.0.1:40000".parse().unwrap()));
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(player.clone())));
        req
    };
    let (status, body) = send(&app, end(serde_json::json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "no_game_to_end");
    assert_eq!(state(id), Some("running"), "the desk's game plays on");
    let lock = |locked| store.locks().edit(OWNER, |l, _| l.locked = locked).unwrap();
    lock(true);
    let (status, body) = send(&app, end(serde_json::json!({ "app_id": id }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "locked: {body}");
    assert_eq!(body["code"], "no_game_to_end");
    assert_eq!(state(id), Some("running"), "the desk's game plays on");
    lock(false);
    let (status, body) = send(&app, end(serde_json::json!({ "app_id": id }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ended"], 1);
    wait_for(id, None, std::time::Duration::from_secs(15));
}

/// Steam's launch of a synced entry: the map names the title, the handoff holds it for the desk
/// from the call on and answers its command; a Steam game's id and an entry the map lacks are
/// refused, a second handoff starts nothing, and the reports take the token alone.
#[cfg(target_os = "linux")]
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_synced_entry_is_handed_to_steam_s_tree() {
    use crate::desk::lease_tests::{state, wait_for};
    use std::time::Duration;
    let tmp = ConfigDirOverride::new();
    super::library::steam_box(tmp.path());
    let app = test_app(test_state(), None);
    let id = "rom-manager:snes/chrono";
    let map = serde_json::json!({ "version": 1,
        "entries": { "rom-manager:snes/chrono": 2_890_012_345u32 }, "own": [] });
    let put = json_req(Method::PUT, "/api/v1/steam/entries", map);
    assert_eq!(send(&app, put).await.0, StatusCode::NO_CONTENT);
    let handoff = |gameid: &str| {
        let body = serde_json::json!({ "steam_gameid": gameid, "sdl_ignore": "",
            "sdl_ignore_except": "" });
        json_req(Method::POST, "/api/v1/game/handoff", body)
    };
    let unmapped = crate::library::steam_gameid(7).to_string();
    for gameid in ["570", unmapped.as_str(), "not a number"] {
        let (status, body) = send(&app, handoff(gameid)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{gameid}: {body}");
        assert_eq!(body["code"], "local_not_in_steam", "{gameid}");
    }

    let (status, handed) = send(&app, handoff("12412508506844823552")).await;
    assert_eq!(status, StatusCode::OK, "{handed}");
    assert_eq!(
        (&handed["app_id"], &handed["command"], &handed["cwd"]),
        (
            &serde_json::json!(id),
            &serde_json::json!("sleep 30"),
            &serde_json::Value::Null
        )
    );
    assert_eq!(handed["env"]["APPIMAGELAUNCHER_DISABLE"], "1");
    let token = handed["token"].as_str().expect("a token").to_string();
    assert!(token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(state(id), Some("launching"), "held from the handoff on");
    let (_, again) = send(&app, handoff("12412508506844823552")).await;
    assert_eq!(again["running"], true, "{again}");
    assert!(again.get("command").is_none());

    let report = |token: &str, body| {
        let path = format!("/api/v1/game/handoff/{token}");
        json_req(Method::POST, &path, body)
    };
    let stranger = report(
        &"0".repeat(64),
        serde_json::json!({ "event": "exited", "code": 0 }),
    );
    assert_eq!(send(&app, stranger).await.0, StatusCode::NOT_FOUND);
    let mut game = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let started = serde_json::json!({ "event": "started", "pid": game.id() });
    assert_eq!(
        send(&app, report(&token, started.clone())).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(&app, report(&token, started)).await.0,
        StatusCode::CONFLICT
    );
    wait_for(id, Some("running"), Duration::from_secs(10));
    let _ = game.kill();
    let _ = game.wait();
    let exited = serde_json::json!({ "event": "exited", "code": 137 });
    assert_eq!(
        send(&app, report(&token, exited)).await.0,
        StatusCode::NO_CONTENT
    );
    wait_for(id, None, Duration::from_secs(15));
}

#[tokio::test]
async fn idr_requires_an_active_stream() {
    // A sibling test's live native session would look like an active stream to this route.
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let state = test_state();
    let app = test_app(state.clone(), None);
    let post = || {
        axum::http::Request::post("/api/v1/session/idr")
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(send(&app, post()).await.0, StatusCode::CONFLICT);

    state.gs.streaming.store(true, Ordering::SeqCst);
    assert_eq!(send(&app, post()).await.0, StatusCode::ACCEPTED);
    assert!(state.gs.force_idr.load(Ordering::SeqCst));
}

/// An emulator that fails at once is reported, whatever its title's detect signals still promise.
/// A wrapper that fails the same way may have started its game, which the scan then looks for.
#[cfg(target_os = "linux")]
#[test]
fn an_emulator_that_fails_at_once_is_a_dead_launch() {
    let tmp = ConfigDirOverride::new();
    let entry = |id: &str, kind: &str, value: &str| serde_json::json!({"id": id, "title": id, "launch": {"kind": kind, "value": value}});
    let rows = [
        entry("emu", "emulator", "dolphin"),
        entry("wrap", "command", "true"),
    ];
    let library = serde_json::json!({ "entries": rows });
    std::fs::write(tmp.path().join("library.json"), library.to_string()).unwrap();
    let told = |id: &str| {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let spec = crate::library::DetectSpec::dir(tmp.path());
        let mut req = crate::gamelease::tests::req(id, spec, false);
        req.child = Some((std::process::Command::new("false").spawn().unwrap(), true));
        req.outcome = Some(tx);
        let _lease = crate::gamelease::open(req, Box::new(|| {}));
        let by = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < by {
            if let Ok(outcome) = rx.try_recv() {
                return Some(outcome.message_id);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        None
    };
    assert_eq!(told("custom:emu").as_deref(), Some("launch_closed_at_once"));
    assert_eq!(told("custom:wrap"), None);
}
