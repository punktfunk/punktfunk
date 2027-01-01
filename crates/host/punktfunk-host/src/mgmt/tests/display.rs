//! Host info, diagnostics, display and host settings, and the GPU preference.

use super::*;

#[tokio::test]
async fn host_info_reports_identity_and_ports() {
    let app = test_app(test_state(), None);
    let (status, body) = send(&app, get_req("/api/v1/host")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["hostname"], "test-host");
    assert_eq!(body["uniqueid"], "deadbeef");
    // `os` is the icon-walk chain; `os_name` is the human label. Both copied from Host.
    assert_eq!(body["os"], "linux/arch/steamos");
    assert_eq!(body["os_name"], "SteamOS");
    // GameStream's ports only with GameStream on, which a test host is not.
    assert_eq!(body["ports"]["http"], serde_json::Value::Null);
    assert_eq!(body["ports"]["mgmt"], DEFAULT_PORT);
    // Assert against `wire_caps`, not a fixed set. HEVC serializes as "hevc", never "h265".
    use punktfunk_core::quic::{CODEC_AV1, CODEC_H264, CODEC_HEVC, CODEC_PYROWAVE};
    let caps = crate::encode::resolve().wire_caps();
    let expected: Vec<&str> = [
        (CODEC_H264, "h264"),
        (CODEC_HEVC, "hevc"),
        (CODEC_AV1, "av1"),
        (CODEC_PYROWAVE, "pyrowave"),
    ]
    .into_iter()
    .filter(|(bit, _)| caps & bit != 0)
    .map(|(_, name)| name)
    .collect();
    assert_eq!(body["codecs"], serde_json::json!(expected));
    assert!(caps & CODEC_H264 != 0, "H.264 is always encodable");
    assert_eq!(body["gamestream"], false);
    assert_eq!(body["door"], false, "a test host is no door");
}

/// A device sent a connect link has to be able to check what it reached, so the host publishes
/// its own leaf fingerprint. Public by construction — every client reads it off the handshake.
#[tokio::test]
async fn host_info_publishes_the_hosts_own_fingerprint() {
    let stats = test_stats();
    let state = test_state();
    let app = from_loopback(crate::mgmt::app(
        state,
        Some("test-secret".to_string()),
        Some("plugin-secret".to_string()),
        shared_plugin_tokens(test_plugin_tokens()),
        Some(TRAY_TOKEN.to_string()),
        DEFAULT_PORT,
        None,
        stats,
        test_client_logs_dir(),
        test_access_dir(),
        false,
        Some([[0xab; 32], [0xcd; 32]]),
        false,
        false,
        None,
        None,
        None,
    ));
    let (status, body) = send(&app, get_req("/api/v1/host")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["fingerprint"], "ab".repeat(32));
    assert_eq!(body["pq_fingerprint"], "cd".repeat(32));

    // An identity that could not be parsed says so rather than publishing a wrong pin.
    let app = test_app(test_state(), None);
    let (_, body) = send(&app, get_req("/api/v1/host")).await;
    assert!(body["fingerprint"].is_null() && body["pq_fingerprint"].is_null());
}

#[tokio::test]
async fn compositors_lists_all_backends_with_flags() {
    let app = test_app(test_state(), None);
    let (status, body) = send(&app, get_req("/api/v1/compositors")).await;
    assert_eq!(status, StatusCode::OK);
    let arr = body.as_array().expect("array");
    // Compositors are Linux-only; elsewhere the list is empty so the console can say N/A.
    #[cfg(not(target_os = "linux"))]
    assert!(arr.is_empty(), "non-Linux hosts advertise no compositors");
    #[cfg(target_os = "linux")]
    {
        let ids: Vec<&str> = arr.iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert_eq!(
            ids,
            [
                "kwin",
                "gamescope",
                "mutter",
                "wlroots",
                "hyprland",
                "niri",
                "umbriel",
                "mango",
                "aqueous"
            ]
        );
    }
    for c in arr {
        assert!(c["available"].is_boolean());
        assert!(c["default"].is_boolean());
        assert!(c["label"].as_str().is_some_and(|s| !s.is_empty()));
    }
    // At most one auto-detect default; none if the test env has no desktop.
    assert!(arr.iter().filter(|c| c["default"] == true).count() <= 1);
}

/// Verdicts carry the host user, group layout, and device-node state.
#[tokio::test]
async fn diagnostics_require_the_operator_token() {
    let app = test_app(test_state(), Some("sekrit"));

    for req in [
        get_req("/api/v1/diagnostics"),
        axum::http::Request::post("/api/v1/diagnostics/refresh")
            .body(Body::empty())
            .unwrap(),
        get_req("/api/v1/diagnostics/export"),
    ] {
        let (status, body) = send(&app, req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(body["error"].as_str().unwrap().contains("bearer"));
    }
}

/// The export names its session, holds that device's log alone, and refuses an unknown session.
#[tokio::test]
async fn an_export_is_one_zip_about_the_session() {
    let _serial = crate::session_status::tests::REGISTRY.lock().await;
    let live = fake_session_with_flags("aabbccddeeff").0;
    let id = live.id;
    drop(live);
    let dir = test_client_logs_dir();
    let logs = crate::client_logs::ClientLogStore::new(dir.clone());
    logs.save("aabbccddeeff0011", "Deck", b"the deck's lines")
        .unwrap();
    logs.save("ffeeddccbbaa0011", "TV", b"the tv's lines")
        .unwrap();
    let app = from_loopback(crate::mgmt::app(
        test_state(),
        Some("test-secret".to_string()),
        None,
        shared_plugin_tokens(test_plugin_tokens()),
        None,
        DEFAULT_PORT,
        None,
        test_stats(),
        dir,
        test_access_dir(),
        false,
        None,
        false,
        false,
        None,
        None,
        None,
    ));

    let (status, zip) = send_raw(
        &app,
        get_req(&format!("/api/v1/diagnostics/export?session={id}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
    let names = zip.file_names().map(|name| name.unwrap().into_owned());
    let names: Vec<String> = names.collect();
    for name in [
        "about.txt",
        "host.json",
        "session.json",
        "sessions.json",
        "host-debug.log",
    ] {
        assert!(names.iter().any(|n| n == name), "{name} in {names:?}");
    }
    let sent: Vec<_> = names
        .iter()
        .filter(|n| n.starts_with("device-logs/"))
        .collect();
    assert!(
        sent.len() == 1 && sent[0].ends_with("_Deck.log"),
        "{sent:?}"
    );
    let host: serde_json::Value =
        serde_json::from_reader(zip.by_name("host.json").unwrap()).unwrap();
    for (route, answer) in host.as_object().unwrap() {
        assert!(
            !answer.is_null() && answer.get("error").is_none(),
            "{route}: {answer}"
        );
    }

    let gone = get_req("/api/v1/diagnostics/export?session=18446744073709551615");
    assert_eq!(send(&app, gone).await.0, StatusCode::NOT_FOUND);
}

/// Worst-first list; every registered check appears, including `ok` and `inapplicable`.
#[tokio::test]
async fn diagnostics_report_the_registered_checks() {
    // Process-global registry; take a first reading here rather than whatever a sibling left.
    crate::diagnostics::preflight();
    let app = test_app(test_state(), None);
    let (status, body) = send(&app, get_req("/api/v1/diagnostics")).await;
    assert_eq!(status, StatusCode::OK);

    assert!(body["ran_at_unix"].is_number(), "the report is stamped");
    let checks = body["checks"].as_array().expect("checks array");
    assert!(
        !checks.is_empty(),
        "the v1 catalog is registered at startup"
    );

    // Ids are console i18n keys; a rename silently drops every translation.
    let ids: Vec<&str> = checks.iter().filter_map(|c| c["id"].as_str()).collect();
    for expected in [
        "takeover_privilege",
        "virtual_deck_vhci",
        "uinput_access",
        "server_conflict",
    ] {
        assert!(ids.contains(&expected), "missing check {expected}: {ids:?}");
    }

    // N/N−1 on the wire: an older console has only these strings to render.
    for check in checks {
        let id = check["id"].as_str().unwrap();
        assert!(
            !check["summary"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .is_empty(),
            "{id}: summary must never be empty"
        );
        assert!(
            matches!(
                check["status"].as_str(),
                Some("ok" | "warn" | "fail" | "inapplicable")
            ),
            "{id}: unexpected status {:?}",
            check["status"]
        );
        if check["status"] == "fail" {
            assert!(
                !check["remedy"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .is_empty(),
                "{id}: a failing check must tell the operator what to do"
            );
        }
    }
}

#[tokio::test]
async fn diagnostics_refresh_reruns_and_returns_the_report() {
    let app = test_app(test_state(), None);
    let req = axum::http::Request::post("/api/v1/diagnostics/refresh")
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(&app, req).await;
    assert_eq!(status, StatusCode::OK);

    let checks = body["checks"].as_array().expect("checks array");
    assert!(!checks.is_empty(), "refresh answers with the full catalog");
    // Do not assert `source: "refresh"`: the registry is process-global and a sibling may have
    // primed a startup reading. Isolated pin: `diagnostics::tests::refresh_reruns_every_probe`.
    assert!(checks.iter().all(|c| c["id"].is_string()));
}

/// GET-only: `prefs()` is a process-global `OnceLock`, so a PUT would race other tests.
/// `keep_alive: forever` is read off the gaming-rig preset without writing.
#[tokio::test]
async fn display_settings_surface() {
    let app = test_app(test_state(), None);

    let (status, body) = send(&app, get_req("/api/v1/display/settings")).await;
    assert_eq!(status, StatusCode::OK);
    let presets = body["presets"].as_array().expect("presets array");
    assert_eq!(
        presets.len(),
        6,
        "every named preset is surfaced for the console picker"
    );
    assert!(
        body["effective"]["keep_alive"].is_object(),
        "the effective policy is echoed"
    );
    let gaming = presets
        .iter()
        .find(|p| p["id"] == "gaming-rig")
        .expect("gaming-rig preset surfaced");
    assert_eq!(
        gaming["fields"]["keep_alive"]["mode"], "forever",
        "gaming-rig is keep_alive: forever"
    );
    let enforced: Vec<&str> = body["enforced"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    // A macOS display neither outlives its session nor takes a console position.
    assert_eq!(
        enforced.contains(&"keep_alive"),
        cfg!(not(target_os = "macos"))
    );
    assert!(enforced.contains(&"topology"));
    assert!(enforced.contains(&"mode_conflict"));
    assert!(enforced.contains(&"identity"));
    // A layout acts where a backend places: always on Windows, never on macOS, and on Linux
    // where an available compositor's row does.
    #[cfg(target_os = "linux")]
    let lays_out = crate::mgmt::display::any_places(&crate::vdisplay::available());
    #[cfg(not(target_os = "linux"))]
    let lays_out = cfg!(not(target_os = "macos"));
    assert_eq!(enforced.contains(&"layout"), lays_out);
    // The console renders this list verbatim and hides anything absent from it
    // (design/web-console-overhaul.md D1), so a name here is a control an operator can
    // click. A build that cannot act on a field must not advertise it.
    assert_eq!(
        enforced.contains(&"ddc_power_off"),
        cfg!(target_os = "windows"),
        "DDC/CI power-off is the Windows exclusive-isolate lever"
    );
    assert_eq!(
        enforced.contains(&"pnp_disable_monitors"),
        cfg!(target_os = "windows"),
        "PnP monitor-disable is the Windows exclusive-isolate lever"
    );
    // These three are additionally conditional ON their platform — an AMD driver, the
    // MIRROR backend, a gamescope binary — so only the negative direction is universal.
    assert!(
        !enforced.contains(&"edid_lock") || cfg!(target_os = "windows"),
        "EDID lock is the AMD driver's connector emulation, which exists only on Windows"
    );
    assert!(
        !enforced.contains(&"capture_monitor")
            || cfg!(any(
                target_os = "linux",
                target_os = "windows",
                target_os = "macos"
            )),
        "pinning a real monitor needs a mirror backend"
    );
    assert!(
        !enforced.contains(&"game_session") || cfg!(target_os = "linux"),
        "a dedicated game session is a headless gamescope spawn"
    );
}

/// `/host/settings`: a PATCH stores, `null` resets, and a refused value writes nothing and names
/// the setting. Env beating the store is `pf-host-config`'s test, against a fake environment.
/// Uses only restart-class rows, so a concurrent session test never sees a changed value.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn host_settings_surface() {
    let dir = ConfigDirOverride::new();
    pf_host_config::reload();
    let app = test_app(test_state(), None);
    let patch = |body: serde_json::Value| {
        axum::http::Request::patch("/api/v1/host/settings")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let row = |body: &serde_json::Value, id: &str| {
        body["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("no {id} row"))
    };

    let (status, body) = send(&app, get_req("/api/v1/host/settings")).await;
    assert_eq!(status, StatusCode::OK);
    let name = row(&body, "host_name");
    assert_eq!(name["source"], "default");
    assert_eq!(name["kind"], "text");
    assert_eq!(name["apply"], "restart");
    assert_eq!(name["env"], "PUNKTFUNK_HOST_NAME");
    let ids: Vec<&str> = body["settings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["id"].as_str())
        .collect();
    assert_eq!(
        ids.contains(&"max_fps"),
        cfg!(target_os = "linux"),
        "a row this host does not act on is absent, not disabled"
    );

    let (status, body) = send(
        &app,
        patch(serde_json::json!({"host_name": "Den", "webtransport": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(row(&body, "host_name")["value"], "Den");
    assert_eq!(row(&body, "host_name")["source"], "store");
    let file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("host-settings.json")).unwrap())
            .unwrap();
    assert_eq!(file["webtransport"], true);

    let (status, err) = send(
        &app,
        patch(serde_json::json!({"webtransport": false, "host_name": "x".repeat(64)})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(err["error"].as_str().unwrap().contains("host_name"));
    let (status, _) = send(&app, patch(serde_json::json!({"no_such_setting": 1}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, body) = send(&app, get_req("/api/v1/host/settings")).await;
    assert_eq!(
        row(&body, "webtransport")["value"],
        true,
        "a refused patch writes nothing"
    );

    let (status, body) = send(
        &app,
        patch(serde_json::json!({"host_name": null, "webtransport": null})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(row(&body, "host_name")["source"], "default");
    assert!(row(&body, "webtransport")["stored"].is_null());
    drop(dir);
    pf_host_config::reload();
}

/// The per-device overlay routes (`design/web-console-overhaul.md` §6.1).
///
/// **Read-only on purpose.** `policy::prefs()` is a process-global `OnceLock`
/// bound to whatever `PUNKTFUNK_CONFIG_DIR` said at its FIRST use anywhere in
/// this binary, so `ConfigDirOverride` cannot move it afterwards — a test that
/// PUT a policy here wrote to the developer's real `display-settings.json`.
/// Resolution, sanitisation and the insert/remove round-trip are covered
/// against in-memory policies in `pf-vdisplay`'s `policy::tests::client_overlay`;
/// what is worth asserting HERE is the wiring the console depends on.
#[tokio::test]
async fn display_client_overlay_is_served_beside_the_policy_never_inside_it() {
    let app = test_app(test_state(), None);

    // An unknown device is "follows host", not 404: absent fields ARE the answer.
    let (status, body) = send(&app, get_req("/api/v1/display/clients/aa11")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, serde_json::json!({}));

    let (status, body) = send(&app, get_req("/api/v1/display/settings")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.get("clients").is_some(),
        "overlays ride their own field so one fetch paints the device rows"
    );
    assert!(
        body["settings"].get("clients").is_none(),
        "and never inside `settings`, which the console PUTs back whole"
    );

    // Only fields this build actually acts on per device, and never one the host
    // does not act on at all — the console renders this list verbatim (D1).
    let per_device: Vec<&str> = body["client_enforced"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(per_device.contains(&"mode_conflict"));
    let host_wide: Vec<&str> = body["enforced"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    // A field that IS a host axis must be enforced host-wide too — offering it per device
    // while the host ignores it everywhere would be the dead control D1 is about. Fields
    // that exist only per device (a mode cap, a scale) have no host-wide twin to check.
    const HOST_AXES: [&str; 4] = ["keep_alive", "topology", "mode_conflict", "identity"];
    for field in per_device.iter().filter(|f| HOST_AXES.contains(f)) {
        assert!(
            host_wide.contains(field),
            "{field} is offered per-device but this build does not act on it at all"
        );
    }
}

/// A contract seat clears host-wide enforcement and advertises per-device identity only on
/// platforms where seats take display identity from the box.
#[test]
fn a_contract_seat_narrows_client_enforced_to_its_contract() {
    let mut enforced = vec!["keep_alive".into(), "identity".into()];
    let mut client_enforced = vec![
        "keep_alive".into(),
        "mode_conflict".into(),
        "identity".into(),
        "max_mode".into(),
        "topology".into(),
        "scale".into(),
        "screen".into(),
    ];
    crate::mgmt::display::apply_seat_contract(&mut enforced, &mut client_enforced);
    assert!(enforced.is_empty());
    assert!(client_enforced.iter().any(|f| f == "max_mode"));
    assert!(client_enforced.iter().any(|f| f == "scale"));
    assert!(client_enforced.iter().any(|f| f == "mode_conflict"));
    assert!(!client_enforced.iter().any(|f| f == "keep_alive"));
    assert!(!client_enforced.iter().any(|f| f == "topology"));
    assert!(!client_enforced.iter().any(|f| f == "screen"));
    assert_eq!(
        client_enforced.iter().any(|f| f == "identity"),
        crate::vdisplay::policy::IDENTITY_FOLLOWS_A_SEAT
    );
}

/// The host-wide PUT's body laid onto `stored`, as the route stores it.
fn put_onto(
    stored: &crate::vdisplay::policy::DisplayPolicy,
    body: serde_json::Value,
) -> crate::vdisplay::policy::DisplayPolicy {
    let body = body.as_object().cloned().expect("a PUT body is an object");
    crate::mgmt::display::merged(stored, body).unwrap()
}

/// A host-wide PUT is a merge: a key the body omits keeps its stored value and `null` clears it.
/// Pure: `policy::prefs()` is bound to the config dir at its first use in this binary, so
/// driving the route would write the developer's own `display-settings.json`.
#[test]
fn a_host_wide_put_keeps_every_key_it_omits() {
    use crate::vdisplay::policy::{ClientOverlay, DisplayPolicy, KeepAlive, Preset};
    let mut stored = DisplayPolicy {
        capture_monitor: Some("DP-1".into()),
        keep_monitors: vec!["HDMI-A-1".into()],
        keep_alive: KeepAlive::Duration { seconds: 30 },
        ..DisplayPolicy::default()
    };
    let mut kept = ClientOverlay::default();
    kept.keep_alive = Some(KeepAlive::Forever);
    stored.clients.insert("aa11".into(), kept);
    let stored = stored.sanitized();

    assert_eq!(
        put_onto(&stored, serde_json::json!({"preset": "gaming-rig"})),
        DisplayPolicy {
            preset: Preset::GamingRig,
            ..stored.clone()
        },
        "a preset click keeps the pin, the lit monitors, the keep-alive and the overlays"
    );
    assert_eq!(
        put_onto(&stored, serde_json::json!({})),
        stored,
        "an empty body changes nothing"
    );
    assert_eq!(
        put_onto(&stored, serde_json::json!({"capture_monitor": null})).sanitized(),
        DisplayPolicy {
            screen: None,
            capture_monitor: None,
            ..stored.clone()
        },
        "`null` clears the pin and nothing else"
    );
}

/// `capture_monitor` is `screen`'s alias for one release: an older console that writes only
/// the connector moves the screen, and a newer one that writes only `screen` moves both.
#[test]
fn a_host_wide_put_moves_the_screen_through_either_name() {
    use crate::vdisplay::policy::{DisplayPolicy, DisplayTarget};
    let stored = DisplayPolicy {
        screen: Some(DisplayTarget::Monitor("DP-1".into())),
        ..DisplayPolicy::default()
    }
    .sanitized();
    let old = put_onto(&stored, serde_json::json!({"capture_monitor": "HDMI-A-2"})).sanitized();
    assert_eq!(old.screen, Some(DisplayTarget::Monitor("HDMI-A-2".into())));
    let new = put_onto(&stored, serde_json::json!({"screen": "own"})).sanitized();
    assert_eq!(new.screen, Some(DisplayTarget::Own));
    assert_eq!(new.capture_monitor, None, "the alias follows the screen");
}

/// A paired device on the cert lane, with the app it calls.
fn paired_app(name: &str, fp: &str) -> Router {
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(
            Some(crate::test_support::scratch().join(format!("pf-mgmt-{name}.json"))),
            None,
            false,
        )
        .unwrap(),
    );
    np.add(name, fp).unwrap();
    test_app_native(test_state(), np)
}

/// The picker answers every lane with the own screen first; only a paired device is told
/// what it is set to. The operator, a plugin and a Full device may choose.
#[tokio::test]
async fn display_targets_answer_each_lane() {
    let fp = "deadbeefcafe";
    let app = paired_app("picker", fp);
    let check = |body: &serde_json::Value| {
        assert!(body["locked"].is_boolean(), "{body}");
        assert!(!body["host_default"].is_null(), "{body}");
        assert_eq!(body["may_choose"], true, "{body}");
        assert_eq!(
            body["targets"][0],
            serde_json::json!({"id": "own", "label": "Own screen"})
        );
    };

    let (status, body) = send(&app, get_req("/api/v1/display/targets")).await;
    assert_eq!(status, StatusCode::OK);
    check(&body);
    assert!(body["yours"].is_null(), "the operator is no device");

    let req = with_bearer(get_req("/api/v1/display/targets"), "plugin-secret");
    let (status, body) = send(&app, req).await;
    assert_eq!(status, StatusCode::OK);
    check(&body);
    assert!(body["yours"].is_null(), "a plugin is no device");

    let mut req = get_req("/api/v1/display/targets");
    req.extensions_mut()
        .insert(PeerCertFingerprint(Some(fp.to_string())));
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    check(&body);
    assert!(
        !body["yours"].is_null(),
        "a device reads its own pick: {body}"
    );
    // A macOS own screen takes a role only as a virtual display.
    #[cfg(target_os = "macos")]
    let desk = crate::vdisplay::creates_displays();
    #[cfg(not(target_os = "macos"))]
    let desk = cfg!(any(target_os = "linux", target_os = "windows"));
    if !desk {
        assert!(
            body.get("role").is_none(),
            "no own screen with a role: {body}"
        );
    }
}

/// A device writes its screen, or its screen with a topology, and only on its own row.
/// Refusals come before any write; the accepted write is asserted on the pure parts, since
/// `policy::prefs()` is bound to the developer's config dir at its first use in this binary.
#[tokio::test]
async fn a_device_writes_only_its_own_pick() {
    use crate::mgmt::display::device_pick;
    use crate::vdisplay::policy::{ClientOverlay, DisplayTarget, KeepAlive, SetBy, Topology};
    use serde_json::json;
    let fp = "deadbeefcafe";
    let app = paired_app("screen", fp);
    let put = |row: &str, body: serde_json::Value| {
        json_req(Method::PUT, &format!("/api/v1/display/clients/{row}"), body)
    };
    let (forbidden, unreadable) = (StatusCode::FORBIDDEN, StatusCode::UNPROCESSABLE_ENTITY);
    let refused = [
        (
            "0123456789ab",
            json!({"screen": "own"}),
            forbidden,
            "another device's row",
        ),
        (
            fp,
            json!({"screen": "own", "keep_alive": {"mode": "forever"}}),
            forbidden,
            "a field beside the pick",
        ),
        (
            fp,
            json!({"screen": "own", "topology": "auto"}),
            unreadable,
            "auto is the host's",
        ),
        (
            fp,
            json!({"screen": "own", "topology": "sideways"}),
            unreadable,
            "no such topology",
        ),
        (
            fp,
            json!({"screen": "own", "topology": null}),
            unreadable,
            "a null topology",
        ),
        (
            fp,
            json!({"topology": "extend"}),
            unreadable,
            "a topology alone",
        ),
        (fp, json!({"screen": "tv"}), unreadable, "no such screen"),
    ];
    for (row, body, status, why) in refused {
        assert_eq!(send_cert(&app, put(row, body), fp).await, status, "{why}");
    }

    let pick = |body| device_pick(body).unwrap();
    let own = Some(DisplayTarget::Own);
    assert_eq!(pick(json!({"screen": "own"})), (own.clone(), None));
    let second = json!({"screen": "own", "topology": "extend"});
    assert_eq!(pick(second), (own, Some(Topology::Extend)));
    assert_eq!(pick(json!({"screen": null})), (None, None));
    assert_eq!(pick(json!({})), (None, None), "no screen clears");

    let (screen, topology) =
        pick(json!({"screen": {"monitor": "HDMI-A-1"}, "topology": "primary"}));
    let mut row = ClientOverlay::default();
    row.keep_alive = Some(KeepAlive::Forever);
    row.topology = Some(Topology::Exclusive);
    row.set_device_pick(screen, topology);
    assert_eq!(
        row.keep_alive,
        Some(KeepAlive::Forever),
        "the rest of the row stays"
    );
    assert_eq!(row.topology, None, "a monitor drops the topology");
    assert_eq!(row.set_by, Some(SetBy::Device));
    assert_eq!(row.capture_monitor.as_deref(), Some("HDMI-A-1"));
}

/// An app names itself by its P-256 certificate, whatever its record is named by. Every name of
/// its own reaches the body's check, and another device's stops before it.
#[tokio::test]
async fn a_device_names_its_own_row_by_any_name_it_has() {
    let path = crate::test_support::scratch().join("pf-mgmt-own-row.json");
    let _ = std::fs::remove_file(&path);
    let np =
        Arc::new(crate::native_pairing::NativePairing::load_with(Some(path), None, false).unwrap());
    let id = |b: u8| hex::encode([b; 32]);
    let [fresh, fresh_p256, moved, moved_pin, stale] = [1, 2, 3, 4, 5].map(id);
    np.add("Fresh", &fresh).unwrap();
    let mldsa87 = Some(crate::https::KeyAlgorithm::MlDsa87);
    np.device_hex(&fresh, mldsa87).unwrap();
    np.add("Moved", &moved).unwrap();
    assert!(np.hold_pin(&[3; 32], &[4; 32]));
    np.device_hex(&moved_pin, mldsa87).unwrap();
    np.add("Paired before", &stale).unwrap();
    let app = test_app_native(test_state(), np);

    let (own, other) = (StatusCode::UNPROCESSABLE_ENTITY, StatusCode::FORBIDDEN);
    let rows = [
        (&fresh, &fresh, own, "its record's name"),
        (
            &fresh,
            &fresh_p256,
            own,
            "the P-256 name of a device paired on ML-DSA-87",
        ),
        (
            &fresh,
            &stale,
            own,
            "the P-256 record it left when it paired again",
        ),
        (&moved_pin, &moved, own, "the name of a device that moved"),
        (&moved_pin, &moved_pin, own, "the key it moved to"),
        (&fresh, &moved, other, "another device's name"),
        (&fresh, &moved_pin, other, "another device's key"),
        (&moved_pin, &fresh, other, "another device's record"),
    ];
    for (cert, named, status, why) in rows {
        let unread = serde_json::json!({"screen": "tv"});
        let uri = format!("/api/v1/display/clients/{named}");
        let put = json_req(Method::PUT, &uri, unread);
        assert_eq!(send_cert(&app, put, cert).await, status, "{why}");
    }
}

/// The console's layout is offered on Linux only where an available compositor's row places:
/// mango and gamescope place their own outputs, so alone or together they leave it out.
#[test]
fn the_layout_is_offered_only_where_a_backend_places() {
    use crate::mgmt::display::any_places;
    use crate::vdisplay::Compositor::{Gamescope, Hyprland, Kwin, Mango, Mutter, Umbriel};
    assert!(!any_places(&[]), "no compositor");
    assert!(!any_places(&[Mango]), "mango alone");
    assert!(!any_places(&[Gamescope]), "gamescope alone");
    assert!(!any_places(&[Mango, Gamescope]), "mango with gamescope");
    assert!(any_places(&[Kwin, Gamescope]), "KWin with gamescope");
    for places in [Kwin, Mutter, Hyprland, Umbriel] {
        assert!(any_places(&[Mango, places]), "{places:?} with mango");
    }
}

/// `role` is absent off the desk, offers `main` only where the desktop has a main screen, and
/// names a device's own role only from its counted pick.
#[test]
fn screen_roles_exist_only_on_the_desk() {
    use crate::mgmt::display::screen_roles;
    use crate::vdisplay::{policy::Topology, Compositor};
    use serde_json::json;
    let roles = |seat, c: Compositor, physical, yours| {
        serde_json::to_value(screen_roles(
            seat,
            Some(c),
            physical,
            yours,
            Topology::Exclusive,
        ))
        .unwrap()
    };
    assert_eq!(
        roles(false, Compositor::Kwin, Some(true), Some(Topology::Extend)),
        json!({"yours": "second", "host_default": "only", "offered": ["only", "main", "second"]})
    );
    assert_eq!(
        roles(false, Compositor::Hyprland, None, Some(Topology::Primary)),
        json!({"yours": "second", "host_default": "only", "offered": ["only", "second"]}),
        "unreadable heads keep the roles; primary extends on a tiling desktop"
    );
    assert_eq!(
        roles(false, Compositor::Windows, Some(true), None)["yours"],
        serde_json::Value::Null
    );
    assert!(
        roles(true, Compositor::Kwin, Some(true), None).is_null(),
        "a contract seat"
    );
    assert!(
        roles(false, Compositor::Gamescope, Some(true), None).is_null(),
        "gamescope"
    );
    assert!(
        roles(false, Compositor::Kwin, Some(false), None).is_null(),
        "no monitor"
    );
    let unknown = screen_roles(false, None, None, None, Topology::Primary).unwrap();
    assert_eq!(
        serde_json::to_value(unknown).unwrap()["offered"],
        json!(["only", "second"])
    );
}

/// A device without `GRANT_DISPLAY` reads that it may not choose, and its write is refused
/// after the row and body checks, on its own lane and when the door vouches for it.
#[tokio::test]
async fn a_device_without_the_screen_grant_may_not_choose() {
    use punktfunk_core::quic::{GRANT_ALL, GRANT_DISPLAY};
    let fp = "ab".repeat(32);
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(
            Some(crate::test_support::scratch().join("pf-mgmt-screen-grant.json")),
            None,
            false,
        )
        .unwrap(),
    );
    let access = crate::native_pairing::Access {
        grants: GRANT_ALL & !GRANT_DISPLAY,
        expires_unix: None,
        until_disconnect: false,
    };
    np.add_with_access("tablet", &fp, Some(access)).unwrap();
    let app = test_app_native(test_state(), np);
    let as_device = |mut req: axum::http::Request<Body>| {
        req.extensions_mut()
            .insert(PeerCertFingerprint(Some(fp.clone())));
        req
    };

    let (status, body) = send(&app, as_device(get_req("/api/v1/display/targets"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["may_choose"], false, "{body}");

    let put = |row: &str, body: serde_json::Value| {
        json_req(Method::PUT, &format!("/api/v1/display/clients/{row}"), body)
    };
    let own = serde_json::json!({"screen": "own"});
    let (status, body) = send(&app, as_device(put("0123456789ab", own.clone()))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body["code"].is_null(), "another row first: {body}");
    let (status, body) = send(&app, as_device(put(&fp, own.clone()))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "screen_choice_not_granted");
    assert_eq!(
        body["error"],
        "Only the host's owner can change the screen for this device."
    );

    let mut vouched = put(&fp, own);
    vouched.headers_mut().insert(
        crate::mgmt::auth::VOUCH_HEADER,
        axum::http::HeaderValue::from_str(&fp).unwrap(),
    );
    let (status, body) = send(&app, vouched).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "screen_choice_not_granted");
}

/// A body that is not an object has no keys to merge.
#[tokio::test]
async fn the_host_wide_policy_put_refuses_a_body_that_is_not_an_object() {
    let app = test_app(test_state(), None);
    let (status, _) = send(
        &app,
        json_req(
            Method::PUT,
            "/api/v1/display/settings",
            serde_json::json!([]),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// A stale console must not be able to revert per-device work it never saw by
/// PUTting back the whole policy object it fetched earlier. Refused before any
/// write, so this asserts the guard without touching the store.
#[tokio::test]
async fn the_host_wide_policy_put_refuses_to_carry_overlays() {
    let app = test_app(test_state(), None);
    let (status, _) = send(
        &app,
        json_req(
            Method::PUT,
            "/api/v1/display/settings",
            serde_json::json!({
                "preset": "default",
                "clients": {"aa11": {"mode_conflict": "join"}}
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// No backend has created a display here (non-Windows reports none): empty `/state`, no-op `/release`.
#[tokio::test]
async fn display_state_and_release_empty() {
    let app = test_app(test_state(), None);

    let (status, body) = send(&app, get_req("/api/v1/display/state")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["displays"].as_array().map(|a| a.len()),
        Some(0),
        "no managed displays on an idle test host"
    );
    // The kind is this machine's to say: a Mac that runs the tests has a monitor on.
    let shared = &body["shared_screen"];
    let kind = shared["kind"].as_str().unwrap();
    assert!(["stream", "monitor", "new"].contains(&kind), "{shared}");
    if kind != "stream" {
        assert_eq!(shared["label"].is_null(), kind == "new", "{shared}");
    }

    let (status, body) = send(
        &app,
        json_req(
            Method::POST,
            "/api/v1/display/release",
            serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["released"], 0);
}

/// Always 200 with a well-formed envelope, even with no compositor. Enumeration failure is
/// an `error` string beside an empty list, never a 5xx.
#[tokio::test]
async fn display_monitors_answers_even_with_no_compositor() {
    let app = test_app(test_state(), None);

    let (status, body) = send(&app, get_req("/api/v1/display/monitors")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["monitors"].is_array(), "monitors is always an array");
    let listed = body["monitors"].as_array().map(|a| a.len()).unwrap_or(0);
    // gamescope owns no physical heads, so empty-and-silent is correct. A leftover
    // `gamescope-0` socket makes `detect()` resolve gamescope on a dev box that was in game mode.
    // A Windows box with no monitor attached lists none either.
    let headless = body["compositor"] == "gamescope" || body["compositor"] == "windows";
    assert!(
        listed > 0 || !body["error"].is_null() || body["compositor"].is_null() || headless,
        "an empty list must carry an error, an absent compositor, or a headless one: {body}"
    );
    // Pin is reported so the console can flag a missing monitor; unset here.
    assert!(body["pinned"].is_null(), "no PUNKTFUNK_CAPTURE_MONITOR set");
}

/// Inventory GET always answers (empty on a GPU-less box). Preference PUT validates
/// mode + gpu_id before touching the store.
#[tokio::test]
async fn gpu_endpoints_list_and_validate() {
    let app = test_app(test_state(), None);

    let (s, b) = send(&app, get_req("/api/v1/gpus")).await;
    assert_eq!(s, StatusCode::OK);
    assert!(b["gpus"].is_array());
    assert!(b["mode"].is_string());
    // `encoder_pin` is null when nothing is pinned; the console warns when a pin contradicts
    // the selected GPU (the pin is overridden at session open).
    assert!(
        b.as_object().unwrap().contains_key("encoder_pin"),
        "listGpus must carry encoder_pin"
    );

    let (s, _) = send(
        &app,
        json_req(
            Method::PUT,
            "/api/v1/gpus/preference",
            serde_json::json!({"mode": "fastest"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let (s, _) = send(
        &app,
        json_req(
            Method::PUT,
            "/api/v1/gpus/preference",
            serde_json::json!({"mode": "manual"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let (s, _) = send(
        &app,
        json_req(
            Method::PUT,
            "/api/v1/gpus/preference",
            serde_json::json!({"mode": "manual", "gpu_id": "ffff-ffff-9"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

/// The door's blockers name the account the host runs as: only the console reads them.
#[tokio::test]
async fn host_info_keeps_the_door_blockers_from_a_paired_device() {
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(
            Some(crate::test_support::scratch().join("pf-mgmt-host-door.json")),
            None,
            false,
        )
        .unwrap(),
    );
    let fp = "deadbeefcafe";
    np.add("couch", fp).unwrap();
    let app = test_app_native(test_state(), np);
    let mut req = get_req("/api/v1/host");
    req.extensions_mut()
        .insert(PeerCertFingerprint(Some(fp.to_string())));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(body["door_unavailable"].is_null(), "{body}");
}
