//! Auth lanes: the admin bearer, the plugin token, the cert allowlist and per-route grants.

use super::*;

/// Discovery reports `permitted` from the live grant mask; invoke 403s without Power and 404s an unknown id.
/// Stored pre-power "Full control" (`GRANT_ALL_PRE_POWER`) still carries Power.
/// Never drive a 202: that would actually suspend the box.
#[tokio::test]
async fn host_actions_follow_the_power_grant() {
    use punktfunk_core::quic::{GRANT_ALL_PRE_POWER, GRANT_GAMEPAD};
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(
            Some(crate::test_support::scratch().join("pf-mgmt-actions.json")),
            None,
            false,
        )
        .unwrap(),
    );
    let guest_fp = "aaaa00000001";
    let owner_fp = "bbbb00000002";
    let legacy_fp = "cccc00000003";
    np.add_with_access(
        "guest",
        guest_fp,
        Some(crate::native_pairing::Access {
            grants: GRANT_GAMEPAD,
            expires_unix: None,
            until_disconnect: false,
        }),
    )
    .unwrap();
    np.add("owner", owner_fp).unwrap(); // absent grants = full control, including Power
    np.add_with_access(
        "legacy",
        legacy_fp,
        Some(crate::native_pairing::Access {
            grants: GRANT_ALL_PRE_POWER,
            expires_unix: None,
            until_disconnect: false,
        }),
    )
    .unwrap();
    let app = test_app_native(test_state(), np);

    let discover = |fp: &str| {
        let mut req = get_req("/api/v1/actions");
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(fp.to_string())));
        req
    };
    let (status, body) = send(&app, discover(guest_fp)).await;
    assert_eq!(status, StatusCode::OK);
    let rows = body["actions"].as_array().unwrap();
    assert_eq!(rows.len(), 5, "{body}");
    assert!(
        rows.iter().all(|a| a["permitted"] == false),
        "a controller-only guest must not be offered power: {body}"
    );
    for fp in [owner_fp, legacy_fp] {
        let (_, body) = send(&app, discover(fp)).await;
        assert!(
            body["actions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|a| a["group"] != "display")
                .all(|a| a["permitted"] == true),
            "full control (current or legacy-stored) carries Power: {body}"
        );
    }
    // Admin bearer without a cert is the console/owner surface: everything permitted.
    let (_, body) = send(&app, get_req("/api/v1/actions")).await;
    assert!(body["actions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["permitted"] == true));

    let post = |path: &str| axum::http::Request::post(path).body(Body::empty()).unwrap();
    // Typed 403 without the grant; unpaired never reaches this handler.
    assert_eq!(
        send_cert(&app, post("/api/v1/actions/power.sleep"), guest_fp).await,
        StatusCode::FORBIDDEN,
        "no Power bit ⇒ 403"
    );
    // Unknown id 404s before grant or platform checks.
    let (status, _) = send(&app, post("/api/v1/actions/no.such")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// `host.update` follows the manage grant, not Power: a device without it is refused by name,
/// one with it gets past the grant to the update's own refusal. No release is cached in a
/// test, so nothing can start, and no row is listed.
#[tokio::test]
async fn the_update_action_follows_the_manage_grant() {
    use punktfunk_core::quic::{GRANT_GAMEPAD, GRANT_MANAGE_GAMES, GRANT_POWER};
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(
            Some(crate::test_support::scratch().join("pf-mgmt-update-action.json")),
            None,
            false,
        )
        .unwrap(),
    );
    let (power_fp, manager_fp) = ("aaaa00000011", "bbbb00000012");
    for (name, fp, grants) in [
        ("power", power_fp, GRANT_GAMEPAD | GRANT_POWER),
        ("manager", manager_fp, GRANT_GAMEPAD | GRANT_MANAGE_GAMES),
    ] {
        let access = crate::native_pairing::Access {
            grants,
            expires_unix: None,
            until_disconnect: false,
        };
        np.add_with_access(name, fp, Some(access)).unwrap();
    }
    let app = test_app_native(test_state(), np);
    let as_device = |mut req: axum::http::Request<Body>, fp: &str| {
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(fp.to_string())));
        req
    };
    let update = || {
        axum::http::Request::post("/api/v1/actions/host.update")
            .body(Body::empty())
            .unwrap()
    };

    let (status, body) = send(&app, as_device(update(), power_fp)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "Power is not Manage: {body}");
    assert_eq!(body["code"], "device_not_allowed_to_manage_host", "{body}");

    let (status, body) = send(&app, as_device(update(), manager_fp)).await;
    assert_eq!(status, StatusCode::CONFLICT, "past the grant: {body}");

    let (_, body) = send(&app, as_device(get_req("/api/v1/actions"), manager_fp)).await;
    let listed = body["actions"].as_array().unwrap();
    assert!(
        listed.iter().all(|a| a["id"] != "host.update"),
        "nothing on offer, no row: {body}"
    );
}

/// `display.release` follows the manage grant too, and answers 200 with nothing kept, which is
/// also when it has no row.
#[tokio::test]
async fn the_release_action_follows_the_manage_grant() {
    use punktfunk_core::quic::{GRANT_DISPLAY, GRANT_GAMEPAD, GRANT_MANAGE_GAMES};
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(
            Some(crate::test_support::scratch().join("pf-mgmt-release-action.json")),
            None,
            false,
        )
        .unwrap(),
    );
    let (picker_fp, manager_fp) = ("aaaa00000031", "bbbb00000032");
    for (name, fp, grants) in [
        ("picker", picker_fp, GRANT_GAMEPAD | GRANT_DISPLAY),
        ("manager", manager_fp, GRANT_GAMEPAD | GRANT_MANAGE_GAMES),
    ] {
        let access = crate::native_pairing::Access {
            grants,
            expires_unix: None,
            until_disconnect: false,
        };
        np.add_with_access(name, fp, Some(access)).unwrap();
    }
    let app = test_app_native(test_state(), np);
    let as_device = |mut req: axum::http::Request<Body>, fp: &str| {
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(fp.to_string())));
        req
    };
    let release = || {
        axum::http::Request::post("/api/v1/actions/display.release")
            .body(Body::empty())
            .unwrap()
    };

    let (status, body) = send(&app, as_device(release(), picker_fp)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "device_not_allowed_to_manage_host", "{body}");

    let (status, body) = send(&app, as_device(release(), manager_fp)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (_, body) = send(&app, as_device(get_req("/api/v1/actions"), manager_fp)).await;
    let rows = body["actions"].as_array().unwrap();
    assert!(
        rows.iter().all(|a| a["id"] != "display.release"),
        "nothing kept, no row: {body}"
    );
}

/// Pause and remove need the manage-games bit on the cert lane; a stored pre-manage Full
/// still carries it. `/status` tells each device its own grants and the operator none.
#[tokio::test]
async fn title_installs_follow_the_manage_grant() {
    use punktfunk_core::quic::{GRANT_ALL, GRANT_ALL_PRE_MANAGE, GRANT_GAMEPAD, GRANT_LAUNCH};
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(
            Some(crate::test_support::scratch().join("pf-mgmt-installs.json")),
            None,
            false,
        )
        .unwrap(),
    );
    let access = |grants| {
        Some(crate::native_pairing::Access {
            grants,
            expires_unix: None,
            until_disconnect: false,
        })
    };
    let guest_fp = "aaaa00000021";
    let legacy_fp = "bbbb00000022";
    np.add_with_access("guest", guest_fp, access(GRANT_GAMEPAD | GRANT_LAUNCH))
        .unwrap();
    np.add_with_access("legacy", legacy_fp, access(GRANT_ALL_PRE_MANAGE))
        .unwrap();
    let app = test_app_native(test_state(), np);

    let pause = || {
        axum::http::Request::post("/api/v1/library/install/custom:no-such/pause")
            .body(Body::empty())
            .unwrap()
    };
    let remove = || {
        axum::http::Request::delete("/api/v1/library/install/custom:no-such")
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        send_cert(&app, pause(), guest_fp).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send_cert(&app, remove(), guest_fp).await,
        StatusCode::FORBIDDEN
    );
    // Past the grant: the title is unknown.
    assert_eq!(
        send_cert(&app, pause(), legacy_fp).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_cert(&app, remove(), legacy_fp).await,
        StatusCode::NOT_FOUND
    );

    let status = |fp: &str| {
        let mut req = get_req("/api/v1/status");
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(fp.to_string())));
        req
    };
    let (_, body) = send(&app, status(guest_fp)).await;
    assert_eq!(body["grants"], GRANT_GAMEPAD | GRANT_LAUNCH);
    crate::sleep_inhibit::note_input();
    let (_, body) = send(&app, status(legacy_fp)).await;
    assert_eq!(body["grants"], GRANT_ALL);
    assert!(body.get("last_input_s").is_none(), "{body}");
    let (_, body) = send(&app, get_req("/api/v1/status")).await;
    assert!(body.get("grants").is_none(), "{body}");
    assert!(body["last_input_s"].is_u64(), "{body}");
}

/// `display.next` takes a live session of the caller's own and the screen grant, never the
/// Host power grant, and a refusal ends nothing. Never invoked with a pass: `policy::prefs()`
/// is the developer's own `display-settings.json`, so a pinned two-head box would really switch.
#[tokio::test]
async fn display_next_needs_a_live_session_and_the_screen_grant() {
    use punktfunk_core::quic::{GRANT_DISPLAY, GRANT_GAMEPAD};
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(
            Some(crate::test_support::scratch().join("pf-mgmt-display-next.json")),
            None,
            false,
        )
        .unwrap(),
    );
    let guest_fp = "aaaa00000011"; // controller-only, streaming
    let idle_fp = "bbbb00000012"; // full control, nothing live
    let picker_fp = "cccc00000013"; // controller and screen choice, streaming
    let access = |grants| {
        Some(crate::native_pairing::Access {
            grants,
            expires_unix: None,
            until_disconnect: false,
        })
    };
    np.add_with_access("guest", guest_fp, access(GRANT_GAMEPAD))
        .unwrap();
    np.add("idle", idle_fp).unwrap();
    np.add_with_access("picker", picker_fp, access(GRANT_GAMEPAD | GRANT_DISPLAY))
        .unwrap();
    let app = test_app_native(test_state(), np);
    let (_guest, stop, quit, _) = fake_session_with_flags(guest_fp);
    let (_picker, ..) = fake_session_with_flags(picker_fp);

    let display_next = |body: &serde_json::Value| {
        body["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == "display.next")
            .cloned()
            .unwrap_or_else(|| panic!("display.next is always listed: {body}"))
    };
    let as_device = |mut req: axum::http::Request<Body>, fp: Option<&str>| {
        if let Some(fp) = fp {
            req.extensions_mut()
                .insert(PeerCertFingerprint(Some(fp.to_string())));
        }
        req
    };
    let discover = |fp: Option<&str>| as_device(get_req("/api/v1/actions"), fp);
    let row = display_next(&send(&app, discover(Some(picker_fp))).await.1);
    assert_eq!(
        row["permitted"], true,
        "its own session and the grant: {row}"
    );
    assert_eq!(row["group"], "display");
    assert_eq!(row["danger"], false);
    let row = display_next(&send(&app, discover(Some(guest_fp))).await.1);
    assert_eq!(
        row["permitted"], false,
        "streaming, but the operator picks its screen: {row}"
    );
    let row = display_next(&send(&app, discover(Some(idle_fp))).await.1);
    assert_eq!(
        row["permitted"], false,
        "Host power is not a session: {row}"
    );
    let row = display_next(&send(&app, discover(None)).await.1);
    assert_eq!(row["permitted"], true, "the console may always: {row}");

    let invoke = |fp| {
        let post = axum::http::Request::post("/api/v1/actions/display.next")
            .body(Body::empty())
            .unwrap();
        as_device(post, Some(fp))
    };
    let (status, body) = send(&app, invoke(guest_fp)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "screen_choice_not_granted", "{body}");
    // Down the power path this device has the grant and would meet the other live devices'
    // 409 instead.
    let (status, body) = send(&app, invoke(idle_fp)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "display_next_not_streaming", "{body}");
    assert!(
        !stop.load(Ordering::SeqCst) && !quit.load(Ordering::SeqCst),
        "a display action ends no session"
    );
}

/// A device whose pin moved to its ML-DSA-87 certificate is the same device on the certificate
/// lane. Once a handshake confirmed the pin, the name's certificate is refused.
#[tokio::test]
async fn cert_auth_follows_a_moved_pin() {
    let store = crate::test_support::scratch().join("pf-mgmt-cert-pin.json");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(Some(store), None, false).unwrap(),
    );
    let (name, pin) = ([0xa1; 32], [0xb2; 32]);
    np.add("desk", &hex::encode(name)).unwrap();
    assert!(np.hold_pin(&name, &pin));
    let app = test_app_native(test_state(), np);
    let (name, pin) = (hex::encode(name), hex::encode(pin));
    let host = |fp| send_cert(&app, get_req("/api/v1/host"), fp);
    assert_ne!(
        host(&name).await,
        StatusCode::UNAUTHORIZED,
        "pending: the name admits"
    );
    assert_ne!(host(&pin).await, StatusCode::UNAUTHORIZED, "the pin admits");
    assert_eq!(
        host(&name).await,
        StatusCode::UNAUTHORIZED,
        "the name is retired"
    );
}

/// A certificate whose key is not ML-DSA-87 (P-256, P-384, or a key of no device type) hears
/// `client_update_required` on the HTTPS lane, which an app that doesn't know the code shows in
/// English. The device's ML-DSA-87 certificate passes, and so does a tunnelled request, whose key
/// the QUIC handshake judged.
#[tokio::test]
async fn a_refused_p256_certificate_is_told_to_update() {
    use crate::https::{KeyAlgorithm, PeerCertKey};
    let store = crate::test_support::scratch().join("pf-mgmt-cert-refuse.json");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(Some(store), None, false).unwrap(),
    );
    let (name, pin) = ([0xc1; 32], [0xd2; 32]);
    np.add("desk", &hex::encode(name)).unwrap();
    assert!(np.hold_pin(&name, &pin));
    let app = test_app_native(test_state(), np);
    let req = |fp: [u8; 32], key: Option<Option<KeyAlgorithm>>| {
        let mut req = get_req("/api/v1/host");
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(hex::encode(fp))));
        if let Some(key) = key {
            req.extensions_mut().insert(PeerCertKey(key));
        }
        req
    };
    for key in [Some(KeyAlgorithm::P256), Some(KeyAlgorithm::P384), None] {
        let (status, body) = send(&app, req(name, Some(key))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{key:?}");
        assert_eq!(body["code"], "client_update_required", "{body}");
    }
    let told = crate::events::refusals(&hex::encode(name));
    assert_eq!(told, 1, "the owner hears of the device once");
    let (status, body) = send(&app, req(pin, Some(Some(KeyAlgorithm::MlDsa87)))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(&app, req(pin, None)).await;
    assert_eq!(status, StatusCode::OK, "a tunnelled request: {body}");
}

/// A paired streaming cert reaches only the read-only allowlist; PIN and mutating routes need the operator bearer.
#[tokio::test]
async fn cert_auth_is_a_read_only_allowlist() {
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(
            Some(crate::test_support::scratch().join("pf-mgmt-cert.json")),
            None,
            false,
        )
        .unwrap(),
    );
    let fp = "deadbeefcafe";
    np.add("streaming-client", fp).unwrap();
    let app = test_app_native(test_state(), np);

    for p in [
        "/api/v1/host",
        "/api/v1/status",
        "/api/v1/compositors",
        "/api/v1/library",
    ] {
        assert_ne!(
            send_cert(&app, get_req(p), fp).await,
            StatusCode::UNAUTHORIZED,
            "a paired streaming cert should authorize GET {p}"
        );
    }
    // Roster GETs are token-only: one cert must not list every other device's name + fingerprint.
    for p in ["/api/v1/clients", "/api/v1/native/clients"] {
        assert_eq!(
            send_cert(&app, get_req(p), fp).await,
            StatusCode::UNAUTHORIZED,
            "the client roster {p} must require the bearer token, not just a paired cert"
        );
    }
    // Exact `/api/v1/library` cert match must not leak `/library/scanners`.
    assert_eq!(
        send_cert(&app, get_req("/api/v1/library/scanners"), fp).await,
        StatusCode::UNAUTHORIZED,
        "the scanner settings must require the bearer token, not just a paired cert"
    );
    for p in [
        "/api/v1/plugins",
        "/api/v1/plugins/rom-manager/ui-credential",
    ] {
        assert_eq!(
            send_cert(&app, get_req(p), fp).await,
            StatusCode::UNAUTHORIZED,
            "the plugin directory {p} must require the bearer token, not just a paired cert"
        );
    }
    assert_eq!(
        send_cert(&app, get_req("/api/v1/native/pair"), fp).await,
        StatusCode::UNAUTHORIZED,
        "GET /native/pair exposes the PIN → must require the bearer token"
    );
    assert_eq!(
        send_cert(
            &app,
            json_req(
                Method::POST,
                "/api/v1/native/pair/arm",
                serde_json::json!({"ttl_secs": 60})
            ),
            fp,
        )
        .await,
        StatusCode::UNAUTHORIZED,
        "arming pairing must require the bearer token"
    );
    assert_eq!(
        send_cert(
            &app,
            axum::http::Request::delete("/api/v1/native/clients/deadbeefcafe")
                .body(Body::empty())
                .unwrap(),
            fp,
        )
        .await,
        StatusCode::UNAUTHORIZED,
        "unpair (DELETE) must require the bearer token"
    );
    assert_eq!(
        send_cert(&app, get_req("/api/v1/status"), "not-paired").await,
        StatusCode::UNAUTHORIZED,
        "an unpaired cert must be rejected"
    );
}

/// Admin bearer is loopback-only so an all-interfaces bind never LAN-exposes the console token.
/// A paired cert still reaches the read-only allowlist from a LAN peer.
#[tokio::test]
async fn bearer_admin_is_loopback_only() {
    let lan: SocketAddr = "192.168.1.50:54321".parse().unwrap();
    let loopback: SocketAddr = "127.0.0.1:33333".parse().unwrap();
    let bearer = |peer: SocketAddr| {
        let mut req = get_req("/api/v1/stats/recordings"); // bearer-only admin route
        req.extensions_mut().insert(PeerAddr(peer));
        req.headers_mut().insert(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_static("Bearer test-secret"),
        );
        req
    };

    let app = test_app(test_state(), None);
    assert_eq!(
        app.clone()
            .oneshot(bearer(lan))
            .await
            .expect("infallible")
            .status(),
        StatusCode::UNAUTHORIZED,
        "a bearer token from a LAN peer must be rejected on the admin API"
    );
    assert_ne!(
        app.clone()
            .oneshot(bearer(loopback))
            .await
            .expect("infallible")
            .status(),
        StatusCode::UNAUTHORIZED,
        "the bearer token must be accepted from a loopback peer"
    );
    // A dual-stack bind hands local IPv4 over IPv4-mapped; a mapped LAN peer stays out.
    let mapped_loopback: SocketAddr = "[::ffff:127.0.0.1]:33333".parse().unwrap();
    let mapped_lan: SocketAddr = "[::ffff:192.168.1.50]:54321".parse().unwrap();
    assert_ne!(
        app.clone()
            .oneshot(bearer(mapped_loopback))
            .await
            .expect("infallible")
            .status(),
        StatusCode::UNAUTHORIZED,
        "a mapped loopback peer is loopback"
    );
    assert_eq!(
        app.clone()
            .oneshot(bearer(mapped_lan))
            .await
            .expect("infallible")
            .status(),
        StatusCode::UNAUTHORIZED,
        "a mapped LAN peer is not"
    );

    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(
            Some(crate::test_support::scratch().join("pf-mgmt-lanlib.json")),
            None,
            false,
        )
        .unwrap(),
    );
    let fp = "deadbeefcafe";
    np.add("lan-client", fp).unwrap();
    let app = test_app_native(test_state(), np);
    let mut req = get_req("/api/v1/library");
    req.extensions_mut().insert(PeerAddr(lan));
    req.extensions_mut()
        .insert(PeerCertFingerprint(Some(fp.to_string())));
    assert_ne!(
        app.clone().oneshot(req).await.expect("infallible").status(),
        StatusCode::UNAUTHORIZED,
        "a paired cert must reach the library from a LAN peer"
    );

    // Art proxy is a prefix match in `cert_may_access` (dynamic id/kind). Unknown kind 404s
    // before I/O, so this is the auth gate, not art resolution (`library::tests`).
    let mut req = get_req("/api/v1/library/art/steam:570/not-a-real-kind");
    req.extensions_mut().insert(PeerAddr(lan));
    req.extensions_mut()
        .insert(PeerCertFingerprint(Some(fp.to_string())));
    assert_eq!(
        app.clone().oneshot(req).await.expect("infallible").status(),
        StatusCode::NOT_FOUND,
        "a paired cert must reach the per-image library art proxy from a LAN peer \
         (and an unknown kind 404s, rather than ever being rejected as unauthorized)"
    );
}

/// Position is a credential, so a request no transport stamped is refused, never read as
/// local: the admin bearer, the tray token and an open route alike.
#[tokio::test]
async fn a_request_with_no_peer_address_is_refused() {
    let app = unstamped_app(test_state(), None, false);
    for (path, bearer) in [
        ("/api/v1/clients", "test-secret"),
        ("/api/v1/local/summary", TRAY_TOKEN),
        ("/api/v1/health", "test-secret"),
    ] {
        let (status, body) = send(&app, with_bearer(get_req(path), bearer)).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        assert_eq!(body["error"], "request carries no peer address", "{path}");
    }
    let stamped = from_loopback(app);
    assert_eq!(
        send(&stamped, get_req("/api/v1/clients")).await.0,
        StatusCode::OK,
        "the bearer was good all along"
    );
}

/// A page server on this machine reaches the host from loopback for every visitor, so a request
/// that carries its header is never local: no admin, plugin or tray lane opens for it.
#[tokio::test]
async fn a_relayed_request_is_never_loopback() {
    let app = test_app(test_state(), None);
    for (path, bearer, named) in [
        ("/api/v1/clients", "test-secret", "192.168.1.20"),
        ("/api/v1/clients", "plugin-secret", "unknown"),
        ("/api/v1/local/summary", TRAY_TOKEN, "127.0.0.1"),
    ] {
        let mut relayed = with_bearer(get_req(path), bearer);
        relayed.headers_mut().insert(
            punktfunk_core::provenance::CLIENT_ADDR_HEADER,
            axum::http::HeaderValue::from_static(named),
        );
        assert_eq!(
            send(&app, relayed).await.0,
            StatusCode::UNAUTHORIZED,
            "{path} with {bearer}, relayed"
        );
        assert_eq!(
            send(&app, with_bearer(get_req(path), bearer)).await.0,
            StatusCode::OK,
            "{path} with {bearer}, from loopback"
        );
    }
}

#[tokio::test]
async fn health_is_open_and_versioned() {
    let app = test_app(test_state(), None);
    let (status, body) = send(&app, get_req("/api/v1/health")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["abi_version"], punktfunk_core::ABI_VERSION);
}

#[tokio::test]
async fn bearer_token_is_enforced() {
    let app = test_app(test_state(), Some("sekrit"));

    let (status, body) = send(&app, get_req("/api/v1/status")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body["error"].as_str().unwrap().contains("bearer"));
    let wrong = axum::http::Request::get("/api/v1/status")
        .header("authorization", "Bearer nope")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, wrong).await.0, StatusCode::UNAUTHORIZED);

    let right = axum::http::Request::get("/api/v1/status")
        .header("authorization", "Bearer sekrit")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, right).await.0, StatusCode::OK);

    assert_eq!(
        send(&app, get_req("/api/v1/health")).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, get_req("/api/v1/openapi.json")).await.0,
        StatusCode::OK
    );
    let docs = app.clone().oneshot(get_req("/api/docs")).await.unwrap();
    assert_eq!(docs.status(), StatusCode::OK);
    let html = docs.into_body().collect().await.unwrap().to_bytes();
    assert!(
        html.starts_with(b"<!doctype html>"),
        "Scalar UI should serve HTML"
    );
}

#[tokio::test]
async fn plugin_token_lane_is_scoped_and_loopback_only() {
    use axum::http::Method;
    let app = test_app(test_state(), None);

    let plugin_req = |method: Method, path: &str| {
        axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", "Bearer plugin-secret")
            .body(Body::empty())
            .unwrap()
    };

    assert_eq!(
        send(&app, plugin_req(Method::GET, "/api/v1/status"))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, plugin_req(Method::GET, "/api/v1/plugins"))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &app,
            plugin_req(Method::DELETE, "/api/v1/plugins/no-such-plugin")
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );

    // The runner's only token (Windows LocalService cannot read the admin one), so log ingest
    // must take it.
    let body = serde_json::json!({"entries": [{
        "ts_ms": 1_700_000_000_000u64,
        "level": "INFO",
        "source": "virtualhere",
        "msg": "hello from the runner",
    }]});
    let req = axum::http::Request::post("/api/v1/plugins/logs")
        .header("content-type", "application/json")
        .header("authorization", "Bearer plugin-secret")
        .body(Body::from(body.to_string()))
        .unwrap();
    assert_eq!(send(&app, req).await.0, StatusCode::NO_CONTENT);

    // Carve-outs are 403 (authenticated but not authorized), not 401.
    #[cfg_attr(not(feature = "gamestream"), allow(unused_mut))]
    let mut carveouts = vec![
        (Method::GET, "/api/v1/hooks"),
        (Method::PUT, "/api/v1/hooks"),
        (Method::POST, "/api/v1/native/pair/arm"),
        (Method::GET, "/api/v1/native/pending"),
        (Method::DELETE, "/api/v1/clients/aabbcc"),
        (Method::GET, "/api/v1/plugins/x/ui-credential"),
        (Method::GET, "/api/v1/store/catalog"),
        (Method::POST, "/api/v1/store/install"),
        (Method::POST, "/api/v1/store/uninstall"),
        (Method::POST, "/api/v1/store/runtime"),
        (Method::PUT, "/api/v1/store/sources/evil"),
    ];
    // PIN route exists only in GameStream-featured builds.
    #[cfg(feature = "gamestream")]
    carveouts.push((Method::GET, "/api/v1/pair"));
    for (method, path) in carveouts {
        let (status, body) = send(&app, plugin_req(method.clone(), path)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        assert!(body["error"].as_str().unwrap().contains("plugin token"));
    }

    let wrong = axum::http::Request::get("/api/v1/status")
        .header("authorization", "Bearer plugin-wrong")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, wrong).await.0, StatusCode::UNAUTHORIZED);

    // LAN peer is refused before token compare, same as the admin token.
    let mut lan = plugin_req(Method::GET, "/api/v1/status");
    lan.extensions_mut()
        .insert(PeerAddr("192.168.1.50:40000".parse().unwrap()));
    assert_eq!(send(&app, lan).await.0, StatusCode::UNAUTHORIZED);
}

/// A blank token is no token: `run` refuses to start unauthenticated, even on loopback.
#[tokio::test]
async fn blank_token_rejected() {
    let opts = Options {
        bind: "127.0.0.1:0".parse().unwrap(),
        token: Some("   ".into()),
        plugin_token: None,
        ..Default::default()
    };
    let err = run(
        test_state(),
        opts,
        None,
        test_stats(),
        false,
        crate::identity::ephemeral().unwrap(),
        false,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("no token"), "{err}");
}

/// A host's GPU and encoder reach a paired device and nothing without a pairing.
#[tokio::test]
async fn a_hosts_facts_need_a_pairing() {
    let store = crate::test_support::scratch().join("pf-mgmt-host-facts.json");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(Some(store), None, false).unwrap(),
    );
    np.add("desk", "deadbeefcafe").unwrap();
    let app = test_app_native(test_state(), np);
    let _streaming = pf_gpu::session_begin(pf_gpu::ActiveGpu {
        id: "10de-2c05-0".into(),
        name: "Invented GPU".into(),
        vendor_id: pf_gpu::VENDOR_NVIDIA,
        backend: "nvenc",
    });
    let asked_by = |fp: Option<&str>| {
        let mut req = get_req("/api/v1/host");
        req.extensions_mut()
            .insert(PeerCertFingerprint(fp.map(str::to_string)));
        // A token of no one's, so `send` adds none of its own.
        req.headers_mut()
            .insert("authorization", "Bearer nobody".parse().unwrap());
        req
    };
    for fp in [None, Some("0123456789ab")] {
        let (status, body) = send(&app, asked_by(fp)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{fp:?}");
        assert!(body.get("gpu").is_none(), "{body}");
        assert!(body.get("encoder").is_none(), "{body}");
    }
    let (status, body) = send(&app, asked_by(Some("deadbeefcafe"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["gpu"], "Invented GPU", "{body}");
    assert_eq!(body["encoder"], "nvenc", "{body}");
    assert_eq!(body["version"], crate::version::get(), "{body}");
}
