//! The route table: every route's lanes, the seat proxy and the checked-in OpenAPI document.

use super::*;

/// Every live route has an explicit plugin/cert classification. A new route fails until a
/// row is added here; a removed route must not leave a stale row. The gates are allowlists:
/// unclassified means denied. The cert lane and the open routes are core's `mgmt_routes`, which
/// a page server relays by.
#[test]
fn every_route_is_classified_for_the_plugin_and_cert_lanes() {
    use axum::http::Method;

    // (method, path, plugin_ok, cert_ok). One row per live operation; no wildcards.
    const EXPECTED: &[(&str, &str, bool, bool)] = &[
        // Host/status: plugin-readable; the small read-only set is the cert lane's.
        ("GET", "/api/v1/health", true, false), // always open, handled before either gate
        // The browser plane's certificate hash. Neither gate admits it and neither needs to:
        // `require_auth` exempts the path outright, because a browser that has never paired holds
        // no credential and the response authorises nothing — a certificate hash is what any peer
        // learns by connecting. See `mgmt::webtransport`.
        ("GET", "/api/v1/webtransport", false, false),
        // The device exchange. Same reason as the row above: `require_auth` exempts both paths,
        // because they are what a browser calls in order to authenticate at all. See
        // `mgmt::device_auth`.
        ("POST", "/api/v1/auth/device/challenge", false, false),
        ("POST", "/api/v1/auth/device/token", false, false),
        // A person's session on their own seat host: opening one and verifying one are the
        // admin lane's, `require_auth` exempts ending one, whose token is the proof, and the
        // person lane reads its own profile.
        ("POST", "/api/v1/auth/person/session", false, false),
        ("DELETE", "/api/v1/auth/person/session", false, false),
        ("GET", "/api/v1/auth/person/profile", false, false),
        ("GET", "/api/v1/auth/person/profile/avatar", false, false),
        ("POST", "/api/v1/auth/person/verify", false, false),
        ("GET", "/api/v1/host", true, true),
        ("GET", "/api/v1/status", true, true),
        ("GET", "/api/v1/local/summary", true, false), // loopback-only, handled before the gates
        ("GET", "/api/v1/compositors", true, true),
        // A client's picker reads the profiles, their pictures, and wakes a seat. Every edit is
        // the console's. A plugin reads each profile's id, name and picture, to key a seat's
        // games by person: `a_plugin_reads_who_is_on_the_box_and_nothing_more`.
        ("GET", "/api/v1/profiles/enumerate", false, true),
        ("GET", "/api/v1/profiles/{id}/avatar", false, true),
        ("POST", "/api/v1/profiles/{id}/wake", false, true),
        // A device's own key unlock asks for its challenge; who is signed in, and signing a
        // device out, are the console's.
        (
            "POST",
            "/api/v1/profiles/{id}/unlock-challenge",
            false,
            true,
        ),
        ("GET", "/api/v1/profiles/{id}/devices", false, false),
        ("POST", "/api/v1/profiles/{id}/devices", false, false),
        ("DELETE", "/api/v1/profiles/{id}/devices", false, false),
        (
            "DELETE",
            "/api/v1/profiles/{id}/devices/{fingerprint}",
            false,
            false,
        ),
        // A profile's lock is the operator's: no device reads or changes who opens a profile.
        ("GET", "/api/v1/profiles/{id}/lock", false, false),
        ("POST", "/api/v1/profiles/{id}/lock", false, false),
        ("DELETE", "/api/v1/profiles/{id}/lock", false, false),
        ("PUT", "/api/v1/profiles/{id}/lock/pin", false, false),
        ("DELETE", "/api/v1/profiles/{id}/lock/pin", false, false),
        ("GET", "/api/v1/profiles", true, false),
        // Turning seats on installs a driver and opens Remote Desktop: the operator's alone.
        ("GET", "/api/v1/profiles/seating", false, false),
        ("PUT", "/api/v1/profiles/seating", false, false),
        ("GET", "/api/v1/profiles/doctor", false, false),
        // The local Windows accounts a take-turns profile can bind to: operator-only setup.
        ("GET", "/api/v1/profiles/windows-accounts", false, false),
        // Moving the box's host between the owner's session and a system service is root work
        // the operator starts: neither lane.
        ("PUT", "/api/v1/profiles/door", false, false),
        // The physical desk is the box's: only the operator gives a controller away.
        ("GET", "/api/v1/profiles/pads", false, false),
        ("PUT", "/api/v1/profiles/pads/{key}", false, false),
        ("PUT", "/api/v1/profiles/pads/{key}/label", false, false),
        ("POST", "/api/v1/profiles", false, false),
        ("PUT", "/api/v1/profiles/default", false, false),
        ("PUT", "/api/v1/profiles/{id}", false, false),
        ("DELETE", "/api/v1/profiles/{id}", false, false),
        ("PUT", "/api/v1/profiles/{id}/avatar", false, false),
        ("DELETE", "/api/v1/profiles/{id}/avatar", false, false),
        ("POST", "/api/v1/profiles/{id}/start", false, false),
        ("POST", "/api/v1/profiles/{id}/stop", false, false),
        ("POST", "/api/v1/profiles/{id}/end", false, false),
        // Mode + accent of the desktop, for a console that follows it. Operator
        // decoration, so it sits with the other host configuration rather than on
        // the cert lane — no streaming client asks what colour the desktop is.
        ("GET", "/api/v1/host/theme", true, false),
        ("GET", "/api/v1/events", true, false),
        // The door's hand-off of its own events to the owner's host: the door holds that host's
        // admin token, and nothing else has a reason to put an event on another host's bus.
        ("POST", "/api/v1/events/relay", false, false),
        // Unredacted host tracing (webhook URLs, hook command lines). Plugin access would void `/hooks`.
        ("GET", "/api/v1/logs", false, false),
        // Diagnostics name the host user, groups, and device nodes. Both lanes denied.
        ("GET", "/api/v1/diagnostics", false, false),
        ("POST", "/api/v1/diagnostics/refresh", false, false),
        // Every log the host can read, in one zip.
        ("GET", "/api/v1/diagnostics/export", false, false),
        // Upload is the cert lane's single write (size/quota-capped). List/fetch/delete are operator-only.
        ("POST", "/api/v1/client-logs", false, true),
        ("GET", "/api/v1/client-logs", false, false),
        ("GET", "/api/v1/client-logs/{id}", false, false),
        ("DELETE", "/api/v1/client-logs/{id}", false, false),
        // Rosters: plugin-readable, never another paired client. Removal is pairing admin in both lanes.
        ("GET", "/api/v1/clients", true, false),
        // Bulk DELETE shares the GET path; method+path match, so the read grant must not empty the roster.
        ("DELETE", "/api/v1/clients", false, false),
        ("DELETE", "/api/v1/clients/{fingerprint}", false, false),
        // PATCH shares the DELETE path. Labels distinguish Moonlight certs (same subject); setting
        // one is pairing administration, not a roster read.
        ("PATCH", "/api/v1/clients/{fingerprint}", false, false),
        ("GET", "/api/v1/native/clients", true, false),
        ("DELETE", "/api/v1/native/clients", false, false),
        (
            "DELETE",
            "/api/v1/native/clients/{fingerprint}",
            false,
            false,
        ),
        // Grant/expiry edits are pairing administration in both lanes.
        (
            "PATCH",
            "/api/v1/native/clients/{fingerprint}",
            false,
            false,
        ),
        // Pairing administration + PIN visibility: operator token alone.
        ("GET", "/api/v1/pair", false, false),
        ("POST", "/api/v1/pair/pin", false, false),
        ("GET", "/api/v1/native/pair", false, false),
        ("DELETE", "/api/v1/native/pair", false, false),
        ("POST", "/api/v1/native/pair/arm", false, false),
        ("GET", "/api/v1/native/pending", false, false),
        ("POST", "/api/v1/native/pending/{id}/approve", false, false),
        ("POST", "/api/v1/native/pending/{id}/deny", false, false),
        ("GET", "/api/v1/invites", false, false),
        ("POST", "/api/v1/invites", false, false),
        ("DELETE", "/api/v1/invites/{id}", false, false),
        ("POST", "/api/v1/invites/path", false, false),
        (
            "POST",
            "/api/v1/invites/{id}/knocks/{knock}/approve",
            false,
            false,
        ),
        (
            "POST",
            "/api/v1/invites/{id}/knocks/{knock}/deny",
            false,
            false,
        ),
        // GPU + display: host configuration, no privilege boundary.
        ("GET", "/api/v1/gpus", true, false),
        ("PUT", "/api/v1/gpus/preference", true, false),
        ("GET", "/api/v1/display/settings", true, false),
        ("PUT", "/api/v1/display/settings", true, false),
        ("GET", "/api/v1/display/state", true, false),
        ("GET", "/api/v1/display/monitors", true, false),
        // The screen picker: a device reads its own pick and who streams each head.
        ("GET", "/api/v1/display/targets", true, true),
        ("PUT", "/api/v1/display/layout", true, false),
        ("POST", "/api/v1/display/release", true, false),
        ("GET", "/api/v1/display/presets", true, false),
        ("POST", "/api/v1/display/presets", true, false),
        ("PUT", "/api/v1/display/presets/{id}", true, false),
        ("DELETE", "/api/v1/display/presets/{id}", true, false),
        // Per-device display settings. Same lane as the host-wide policy above and
        // deliberately no stricter: this route changes ONE device's behaviour, while
        // `PUT /display/settings` changes every device's. A paired device may PUT its own
        // row's pick alone; the handler refuses the rest (`a_device_writes_only_its_own_pick`).
        ("GET", "/api/v1/display/clients/{fingerprint}", true, false),
        ("PUT", "/api/v1/display/clients/{fingerprint}", true, true),
        (
            "DELETE",
            "/api/v1/display/clients/{fingerprint}",
            true,
            false,
        ),
        // Session control. Per-session stop/keyframe/mute ride the host-wide lane; the live
        // access re-point does not — that is access administration.
        ("DELETE", "/api/v1/session", true, false),
        ("POST", "/api/v1/session/idr", true, false),
        ("DELETE", "/api/v1/session/{id}", true, false),
        ("POST", "/api/v1/session/{id}/idr", true, false),
        ("PUT", "/api/v1/session/{id}/audio", true, false),
        ("PUT", "/api/v1/session/{id}/access", false, false),
        // Placing a player writes the device's pairing record, so it is pairing
        // administration too — and a cert caller is not bound to a session id, so it
        // could re-seat another session's controllers.
        ("PUT", "/api/v1/session/{id}/player", false, false),
        // Finished sessions: the same facts `/status` already shows a plugin about a live
        // one. Not the cert lane — it names every other client that streamed here.
        ("GET", "/api/v1/session/last", true, false),
        // Live pad feed: console lane only. A cert caller is not bound to a session
        // id, so it could watch another session's controller. A plugin has no use
        // for a 250 Hz input tap.
        ("GET", "/api/v1/session/{id}/pads", false, false),
        ("GET", "/api/v1/session/settings", true, false),
        // A locked profile's person sets and drops that profile's own game-exit choice.
        ("PUT", "/api/v1/session/settings", true, true),
        // Drops a profile's own settings. The plugin gate admits it as `session/{id}`; the
        // handler refuses a plugin's `as` (`only_the_operator_writes_a_profile_s_layer`).
        ("DELETE", "/api/v1/session/settings", true, true),
        // A device ends only games it launched; the handler scopes it.
        ("POST", "/api/v1/game/end", true, true),
        // A game on the host's own screen: a device with the launch grant, from this machine.
        // Never a plugin.
        ("POST", "/api/v1/game/launch", false, true),
        // A seat's held launch: only the host with the plugins lets it go.
        ("POST", "/api/v1/game/holds/{token}/release", false, false),
        // `punktfunk-host play` in Steam's tree, on the host's own token: never a plugin or a
        // device, since a handoff hands out a command line.
        ("POST", "/api/v1/game/handoff", false, false),
        ("POST", "/api/v1/game/handoff/{token}", false, false),
        // The Decky plugin syncs the desk's Steam through `ctl steam`, on the host's own token.
        ("GET", "/api/v1/steam/entries", false, false),
        ("PUT", "/api/v1/steam/entries", false, false),
        // Library writes are plugin-lane (scanner job); privileged fields inside the payload
        // are refused in the handler — see `plugin_lane_cannot_set_command_execution_fields`.
        ("GET", "/api/v1/library", true, true),
        ("GET", "/api/v1/library/page", true, true),
        // A device hears that the library changed; plugins have the whole bus at `/events`.
        ("GET", "/api/v1/library/changes", false, true),
        ("GET", "/api/v1/library/art/{id}/{kind}", true, true),
        ("GET", "/api/v1/library/scanners", true, false),
        // A device turns a source off or on for the locked profile it is the person of.
        ("PUT", "/api/v1/library/scanners/{id}", true, true),
        // Hide is curation: the operator's, or a locked profile's person's for that profile alone
        // (`mgmt::tests::person`). Never the plugin lane, unlike the scanner toggle.
        ("PUT", "/api/v1/library/hidden/{id}", false, true),
        // A profile's age limit is set for its person: no device and no plugin moves it.
        ("GET", "/api/v1/library/age-limit", false, false),
        ("PUT", "/api/v1/library/age-limit", false, false),
        ("PUT", "/api/v1/library/allowed/{id}", false, false),
        // Whose games a profile shows is the operator's to say; the names are for the console.
        ("GET", "/api/v1/library/accounts", false, false),
        ("PUT", "/api/v1/library/accounts/{source}", false, false),
        ("POST", "/api/v1/library/custom", true, false),
        // The stored row names host paths (`detect`): operator only, like hide.
        ("GET", "/api/v1/library/custom/{id}", false, false),
        // A plugin reaches only its own provider's rows: `a_plugin_changes_only_its_own_library_rows`.
        ("PUT", "/api/v1/library/custom/{id}", true, false),
        ("DELETE", "/api/v1/library/custom/{id}", true, false),
        // A seat's own titles go from its host to the box's writer by the admin tokens the door
        // holds; a client reads them on `GET /library`.
        ("GET", "/api/v1/library/own", false, false),
        ("PUT", "/api/v1/library/own", false, false),
        ("PUT", "/api/v1/library/provider/{provider}", true, false),
        ("DELETE", "/api/v1/library/provider/{provider}", true, false),
        // A source writes its own result and reads its mode; order, switches and picks are
        // curation, operator-only.
        ("GET", "/api/v1/library/metadata", true, false),
        ("PUT", "/api/v1/library/metadata", false, false),
        ("PUT", "/api/v1/library/metadata/{source}", true, false),
        ("DELETE", "/api/v1/library/metadata/{source}", true, false),
        ("PUT", "/api/v1/library/picks/{id}", false, false),
        // Game overrides are curation like picks. A client reads what each title resolves to
        // on `GET /library`, never the document.
        ("GET", "/api/v1/library/overrides", false, false),
        ("POST", "/api/v1/library/overrides/sets", false, false),
        ("PUT", "/api/v1/library/overrides/sets/{id}", false, false),
        (
            "DELETE",
            "/api/v1/library/overrides/sets/{id}",
            false,
            false,
        ),
        // A game's or a source's entry in a locked profile's own overrides: its person's too.
        ("PUT", "/api/v1/library/overrides/games/{id}", false, true),
        (
            "PUT",
            "/api/v1/library/overrides/sources/{source}",
            false,
            true,
        ),
        // A plugin reports its own downloads; the host maps them through the catalog.
        (
            "PUT",
            "/api/v1/library/provider/{provider}/downloads",
            true,
            false,
        ),
        // Installing is what launching a missing title does; the handler demands the launch
        // grant. Pause and remove demand the manage-games grant; cancel is the operator's.
        ("GET", "/api/v1/downloads", false, false),
        ("POST", "/api/v1/library/install/{id}", false, true),
        ("DELETE", "/api/v1/library/install/{id}", false, true),
        ("POST", "/api/v1/library/install/{id}/pause", false, true),
        ("POST", "/api/v1/library/install/{id}/cancel", false, false),
        // Provider liveness is plugin-lane like reconcile; the host maps through the catalog.
        // Never the cert lane — a streaming client has no titles of its own.
        (
            "PUT",
            "/api/v1/library/provider/{provider}/running",
            true,
            false,
        ),
        (
            "PUT",
            "/api/v1/library/provider/{provider}/accounts",
            true,
            false,
        ),
        // Stats.
        ("POST", "/api/v1/stats/capture/start", true, false),
        ("POST", "/api/v1/stats/capture/stop", true, false),
        ("GET", "/api/v1/stats/capture/status", true, false),
        ("GET", "/api/v1/stats/capture/live", true, false),
        ("GET", "/api/v1/stats/recordings", true, false),
        ("GET", "/api/v1/stats/recordings/{id}", true, false),
        ("DELETE", "/api/v1/stats/recordings/{id}", true, false),
        // Plugins: own directory entry and log ingest, never another plugin's UI secret.
        ("GET", "/api/v1/plugins", true, false),
        ("POST", "/api/v1/plugins/logs", true, false),
        ("PUT", "/api/v1/plugins/{id}", true, false),
        ("DELETE", "/api/v1/plugins/{id}", true, false),
        ("GET", "/api/v1/plugins/{id}/ui-credential", false, false),
        // A plugin parks a connection for its own page; the handler checks the identity is its own.
        ("GET", "/api/v1/plugins/{id}/ui/attach", true, false),
        // A plugin asks for a folder and reads its own rows (its own token, not the shared
        // runner's — the handler 403s without a PluginIdentity). Deciding is operator-only,
        // so the overview and decide routes admit neither lane.
        ("POST", "/api/v1/plugin-access/requests", true, false),
        ("GET", "/api/v1/plugin-access/requests", true, false),
        // A plugin's files in its own network grants, on its own token alike; never a device's.
        ("GET", "/api/v1/plugin-access/net/tree", true, false),
        ("GET", "/api/v1/plugin-access/net/file", true, false),
        ("PUT", "/api/v1/plugin-access/net/file", true, false),
        ("POST", "/api/v1/plugin-access/net/change", true, false),
        ("GET", "/api/v1/plugin-access", false, false),
        // A managed emulator's program is what a plugin's launch template points at; installing is
        // the operator's, like every install.
        ("GET", "/api/v1/emulators", true, false),
        ("GET", "/api/v1/emulators/catalog", true, false),
        ("POST", "/api/v1/emulators/{id}/install", false, false),
        ("POST", "/api/v1/emulators/{id}/prepare", true, false),
        ("POST", "/api/v1/emulators/{id}/remove", false, false),
        ("POST", "/api/v1/emulators/{id}/adopt", false, false),
        ("GET", "/api/v1/emulators/{id}/firmware", true, false),
        ("POST", "/api/v1/emulators/{id}/content", true, false),
        ("GET", "/api/v1/emulators/{id}/saves", true, false),
        ("POST", "/api/v1/emulators/{id}/saves/export", true, false),
        ("POST", "/api/v1/emulators/{id}/saves/import", true, false),
        (
            "POST",
            "/api/v1/plugin-access/{plugin}/decide",
            false,
            false,
        ),
        (
            "POST",
            "/api/v1/plugin-access/{plugin}/release",
            false,
            false,
        ),
        // Hooks: write is command execution as the host user; read exposes webhook creds.
        ("GET", "/api/v1/hooks", false, false),
        ("PUT", "/api/v1/hooks", false, false),
        // Store: installing a plugin runs new code with operator privileges.
        ("GET", "/api/v1/store/catalog", false, false),
        ("POST", "/api/v1/store/refresh", false, false),
        ("GET", "/api/v1/store/installed", false, false),
        ("POST", "/api/v1/store/install", false, false),
        ("POST", "/api/v1/store/uninstall", false, false),
        ("GET", "/api/v1/store/jobs", false, false),
        ("GET", "/api/v1/store/jobs/{id}", false, false),
        ("GET", "/api/v1/store/sources", false, false),
        ("PUT", "/api/v1/store/sources/{name}", false, false),
        ("DELETE", "/api/v1/store/sources/{name}", false, false),
        ("GET", "/api/v1/store/runtime", false, false),
        ("POST", "/api/v1/store/runtime", false, false),
        // Host settings: operator only. A plugin or a device must not reopen GameStream.
        ("GET", "/api/v1/host/settings", false, false),
        ("PATCH", "/api/v1/host/settings", false, false),
        ("GET", "/api/v1/host/audio/apps", false, false),
        // Updates: `apply` runs an installer / the root helper.
        ("GET", "/api/v1/update/status", false, false),
        ("POST", "/api/v1/update/check", false, false),
        ("POST", "/api/v1/update/apply", false, false),
        // Host actions: cert lane; handler filters discovery and requires GRANT_POWER on invoke.
        // Plugin token gets neither — power is operator-hook, not a shared-token capability.
        ("GET", "/api/v1/actions", false, true),
        ("POST", "/api/v1/actions/{id}", false, true),
    ];

    /// Substitute a literal for every `{param}` so the gates see a real request path.
    fn concrete(template: &str) -> String {
        template
            .split('/')
            .map(|s| if s.starts_with('{') { "sample" } else { s })
            .collect::<Vec<_>>()
            .join("/")
    }

    // PIN routes exist only in gamestream-featured builds; `cfg!` keeps both sides type-checked.
    let expected: Vec<(&str, &str, bool, bool)> = EXPECTED
        .iter()
        .copied()
        .filter(|(_, p, _, _)| {
            cfg!(feature = "gamestream") || !matches!(*p, "/api/v1/pair" | "/api/v1/pair/pin")
        })
        .collect();
    let doc: serde_json::Value = serde_json::from_str(&openapi_json()).unwrap();
    let mut live: Vec<(String, String)> = Vec::new();
    for (path, ops) in doc["paths"].as_object().unwrap() {
        for method in ops.as_object().unwrap().keys() {
            if matches!(method.as_str(), "get" | "post" | "put" | "delete" | "patch") {
                live.push((method.to_uppercase(), path.clone()));
            }
        }
    }

    // 1. Every live route has a row.
    for (method, path) in &live {
        assert!(
            expected.iter().any(|(m, p, _, _)| m == method && p == path),
            "route {method} {path} has no lane classification — add a row to EXPECTED in this test \
             and decide, deliberately, whether the plugin token and a paired streaming cert may \
             reach it"
        );
    }
    // 2. No stale rows for removed routes.
    for (method, path, _, _) in &expected {
        assert!(
            live.iter().any(|(m, p)| m == method && p == path),
            "EXPECTED lists {method} {path}, which is not in the live route table — remove the row"
        );
    }
    // 3. Gates match the classification on both lanes.
    for (method, path, plugin_ok, cert_ok) in &expected {
        let m = Method::from_bytes(method.as_bytes()).unwrap();
        let concrete = concrete(path);
        assert_eq!(
            auth::plugin_may_access(&m, &concrete),
            *plugin_ok,
            "plugin lane: {method} {path} should be {}",
            if *plugin_ok { "reachable" } else { "denied" }
        );
        assert_eq!(
            auth::cert_may_access(&m, &concrete),
            *cert_ok,
            "cert lane: {method} {path} should be {}",
            if *cert_ok { "reachable" } else { "denied" }
        );
    }
    // 4. The open routes a page server relays for a stranger are live.
    for (method, path) in punktfunk_core::mgmt_routes::OPEN_ROUTES {
        assert!(
            live.iter().any(|(m, p)| m == method && p == path),
            "OPEN_ROUTES lists {method} {path}, which is not in the live route table"
        );
    }
}

/// The plugin lane reaches `PUT` and `DELETE /library/custom/{id}`, but a row is a plugin's only
/// when its own provider publishes it: the operator's rows and another plugin's answer 403.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_plugin_changes_only_its_own_library_rows() {
    let _dir = ConfigDirOverride::new();
    let app = test_app(test_state(), None);
    let manual = crate::library::add_custom(
        serde_json::from_value(serde_json::json!({ "title": "Mine" })).unwrap(),
        false,
    )
    .unwrap()
    .id;
    let published = |provider: &str| {
        let row = serde_json::json!({ "external_id": "a", "title": "A" });
        let inputs = vec![serde_json::from_value(row).unwrap()];
        match crate::library::reconcile_provider(provider, None, inputs).unwrap() {
            crate::library::MutateOutcome::Done(rows) => rows[0].id.clone(),
            _ => panic!("reconcile {provider}"),
        }
    };
    let (own, other) = (published("demo"), published("romm"));
    let put = |token: &str, id: &str| {
        let body = serde_json::json!({ "title": "Renamed" });
        let path = format!("/api/v1/library/custom/{id}");
        with_bearer(json_req(Method::PUT, &path, body), token)
    };
    let delete = |token: &str, id: &str| {
        let req = axum::http::Request::delete(format!("/api/v1/library/custom/{id}"))
            .body(Body::empty())
            .unwrap();
        with_bearer(req, token)
    };
    // `demo-secret` is the identified `demo` plugin; `plugin-secret` is the runner's shared token.
    for token in ["demo-secret", "plugin-secret"] {
        for id in [&manual, &other] {
            let (status, _) = send(&app, put(token, id)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{token} PUT {id}");
            let (status, _) = send(&app, delete(token, id)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{token} DELETE {id}");
        }
    }
    assert_eq!(crate::library::get_custom(&manual).unwrap().title, "Mine");
    // Its own row still changes through its reconcile, not here.
    let (status, _) = send(&app, put("demo-secret", &own)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = send(&app, put("test-secret", &manual)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&app, delete("test-secret", &manual)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// A write naming a profile (`?as=`) changes that profile's own layer: the operator's, and on the
/// person's routes alone a locked profile's device (`mgmt::tests::person`). On every write route
/// that takes `as`, the plugin lane gets 403 (coded where it reaches the route) and the cert lane
/// reaches the person's routes and no other. Reads with `as` stay open where the lane reaches them.
#[tokio::test]
async fn only_the_operator_writes_a_profile_s_layer() {
    use axum::http::Method;
    let _dir = ConfigDirOverride::new();
    let app = test_app(test_state(), None);
    let doc: serde_json::Value = serde_json::from_str(&openapi_json()).unwrap();
    let mut writes = 0;
    for (path, ops) in doc["paths"].as_object().unwrap() {
        for (method, op) in ops.as_object().unwrap() {
            let params = op["parameters"].as_array();
            if !params.is_some_and(|ps| ps.iter().any(|p| p["name"] == "as" && p["in"] == "query"))
            {
                continue;
            }
            let m = Method::from_bytes(method.to_uppercase().as_bytes()).unwrap();
            let concrete: Vec<&str> = path
                .split('/')
                .map(|s| if s.starts_with('{') { "demo" } else { s })
                .collect();
            let concrete = concrete.join("/");
            let uri = format!("{concrete}?as=a1b2c3d4e5f6");
            let reachable = auth::plugin_may_access(&m, &concrete);
            // `demo-secret` is the `demo` plugin's own token; `plugin-secret` the runner's.
            for token in ["plugin-secret", "demo-secret"] {
                let req = with_bearer(json_req(m.clone(), &uri, serde_json::json!({})), token);
                let (status, body) = send(&app, req).await;
                if m == Method::GET {
                    assert!(
                        !reachable || status != StatusCode::FORBIDDEN,
                        "{token} {m} {uri}"
                    );
                    continue;
                }
                assert_eq!(status, StatusCode::FORBIDDEN, "{token} {m} {uri}: {body}");
                if reachable {
                    assert_eq!(
                        body["code"], "profile_layer_console_only",
                        "{token} {m} {uri}"
                    );
                }
            }
            if m != Method::GET {
                writes += 1;
                let person = crate::mgmt::person::person_route(m.as_str(), &concrete);
                assert_eq!(
                    auth::cert_may_access(&m, &concrete),
                    person,
                    "cert lane: {m} {path}"
                );
            }
        }
    }
    // Hidden, scanner, pick, three on shared overrides, game, source, session settings' two, a
    // seat's own titles, the age limit, a title allowed past it, the launcher accounts.
    assert_eq!(
        writes, 14,
        "a new write that takes `as` belongs in this list"
    );
    // The operator passes the lane check and meets the profile check.
    let path = "/api/v1/library/hidden/steam:400?as=a1b2c3d4e5f6";
    let req = json_req(Method::PUT, path, serde_json::json!({"hidden": true}));
    let (status, body) = send(&app, req).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::NOT_FOUND, &"profile_unknown".into())
    );
    // An empty `as` names nobody: the plugin's own switch on the box.
    let req = json_req(
        Method::PUT,
        "/api/v1/library/scanners/demo?as=",
        serde_json::json!({"enabled": true}),
    );
    let (status, _) = send(&app, with_bearer(req, "demo-secret")).await;
    assert_ne!(status, StatusCode::FORBIDDEN);
}

/// The seat proxy is the operator's: no plugin and no paired device reaches a seat through it.
#[test]
fn the_seat_proxy_is_admin_only() {
    use axum::http::Method;
    for method in [Method::GET, Method::POST, Method::PUT, Method::DELETE] {
        for path in [
            "/api/v1/profiles/kid/proxy/library",
            "/api/v1/profiles/kid/proxy/status",
        ] {
            assert!(
                !auth::plugin_may_access(&method, path),
                "plugin {method} {path}"
            );
            assert!(
                !auth::cert_may_access(&method, path),
                "cert {method} {path}"
            );
        }
    }
}

/// Segment-wise match: a path that merely starts with an allowed one is not swallowed.
/// A prefix deny also covers routes that do not exist yet.
#[test]
fn plugin_allowlist_matches_whole_segments_only() {
    use axum::http::Method;
    // UI credential sits one segment below an allowed route and must stay denied.
    assert!(auth::plugin_may_access(
        &Method::PUT,
        "/api/v1/plugins/rom-manager"
    ));
    assert!(!auth::plugin_may_access(
        &Method::GET,
        "/api/v1/plugins/rom-manager/ui-credential"
    ));
    // Unclassified sub-route of an allowed path stays denied.
    assert!(!auth::plugin_may_access(
        &Method::GET,
        "/api/v1/library/secrets"
    ));
    assert!(!auth::plugin_may_access(
        &Method::POST,
        "/api/v1/session/settings/x"
    ));
    assert!(auth::plugin_may_access(&Method::GET, "/api/v1/clients"));
    assert!(!auth::plugin_may_access(
        &Method::DELETE,
        "/api/v1/clients/aabbcc"
    ));
    // A letter-prefix that is not a segment prefix must not match.
    assert!(!auth::plugin_may_access(&Method::GET, "/api/v1/statuses"));
    assert!(!auth::plugin_may_access(
        &Method::GET,
        "/api/v1/library-secrets"
    ));
    // Whole-prefix: a later store/update route is denied by default.
    for path in [
        "/api/v1/store/some-route-that-does-not-exist-yet",
        "/api/v1/update",
        "/api/v1/update/apply-does-not-exist-yet",
    ] {
        assert!(
            !auth::plugin_may_access(&Method::GET, path),
            "plugin token must not reach {path}"
        );
        assert!(
            !auth::plugin_may_access(&Method::POST, path),
            "plugin token must not reach {path}"
        );
        assert!(
            !auth::cert_may_access(&Method::GET, path),
            "a paired streaming cert must not reach {path}"
        );
    }
}

/// Unique operationIds (codegen) and a current checked-in snapshot. `api/openapi.json` is
/// the default-features document; a native-only spec (no PIN routes) is intentionally not checked in.
#[cfg(feature = "gamestream")]
#[test]
fn openapi_document_is_complete_and_checked_in() {
    let json = openapi_json();
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();

    let paths = doc["paths"].as_object().unwrap();
    for p in [
        "/api/v1/health",
        "/api/v1/host",
        "/api/v1/status",
        "/api/v1/clients",
        "/api/v1/clients/{fingerprint}",
        "/api/v1/pair",
        "/api/v1/pair/pin",
        "/api/v1/session",
        "/api/v1/session/idr",
    ] {
        assert!(paths.contains_key(p), "spec is missing {p}");
    }

    let mut op_ids: Vec<&str> = paths
        .values()
        .flat_map(|ops| ops.as_object().unwrap().values())
        .filter_map(|op| op["operationId"].as_str())
        .collect();
    let total = op_ids.len();
    op_ids.sort_unstable();
    op_ids.dedup();
    assert_eq!(total, op_ids.len(), "duplicate operationIds");
    assert!(doc["components"]["securitySchemes"]["bearerAuth"].is_object());
    // Health overrides the document-global bearer; the spec must match `require_auth`.
    assert_eq!(
        doc["paths"]["/api/v1/health"]["get"]["security"],
        serde_json::json!([{}])
    );

    let checked_in = include_str!("../../../../../../api/openapi.json");
    // Structural compare with `info.version` normalized: a version bump must not fail the snapshot.
    // JSON compare also ignores CRLF checkouts on Windows.
    let mut generated = doc;
    let mut snapshot: serde_json::Value = serde_json::from_str(checked_in).unwrap();
    generated["info"]["version"] = serde_json::json!("<any>");
    snapshot["info"]["version"] = serde_json::json!("<any>");
    assert_eq!(
        generated, snapshot,
        "api/openapi.json is stale — regenerate with: \
         cargo run -p punktfunk-host -- openapi > api/openapi.json"
    );
}

/// Every live route has a side on a door: the door's own, or the owner's host's. A new route
/// is the owner's host's until a row here says otherwise, and the table in `mgmt::owner`
/// names nothing the document doesn't have.
#[test]
fn every_route_has_a_side_on_the_door() {
    use crate::mgmt::owner::{classify, template_matches, Verdict, DOOR};
    use axum::http::Method;

    // (method, path, door): `door` is what the door answers itself.
    const EXPECTED: &[(&str, &str, bool)] = &[
        // Open routes, and what the door merges with the owner's host's answer.
        ("GET", "/api/v1/health", true),
        ("GET", "/api/v1/webtransport", true),
        ("POST", "/api/v1/auth/device/challenge", true),
        ("POST", "/api/v1/auth/device/token", true),
        ("POST", "/api/v1/auth/person/session", true),
        ("DELETE", "/api/v1/auth/person/session", true),
        ("GET", "/api/v1/auth/person/profile", true),
        ("GET", "/api/v1/auth/person/profile/avatar", true),
        ("POST", "/api/v1/auth/person/verify", true),
        ("GET", "/api/v1/local/summary", true),
        ("GET", "/api/v1/host", true),
        ("GET", "/api/v1/host/settings", true),
        ("PATCH", "/api/v1/host/settings", true),
        ("GET", "/api/v1/status", true),
        ("GET", "/api/v1/diagnostics", true),
        ("POST", "/api/v1/diagnostics/refresh", true),
        ("GET", "/api/v1/diagnostics/export", true),
        // What streams, encodes and runs plugins: the owner's host's.
        ("GET", "/api/v1/compositors", false),
        ("GET", "/api/v1/host/theme", false),
        ("GET", "/api/v1/host/audio/apps", false),
        ("GET", "/api/v1/gpus", false),
        ("PUT", "/api/v1/gpus/preference", false),
        ("GET", "/api/v1/display/settings", false),
        ("PUT", "/api/v1/display/settings", false),
        ("GET", "/api/v1/display/state", false),
        ("GET", "/api/v1/display/monitors", false),
        ("GET", "/api/v1/display/targets", false),
        ("POST", "/api/v1/display/release", false),
        ("PUT", "/api/v1/display/layout", false),
        ("GET", "/api/v1/display/presets", false),
        ("POST", "/api/v1/display/presets", false),
        ("PUT", "/api/v1/display/presets/{id}", false),
        ("DELETE", "/api/v1/display/presets/{id}", false),
        ("GET", "/api/v1/display/clients/{fingerprint}", false),
        ("PUT", "/api/v1/display/clients/{fingerprint}", false),
        ("DELETE", "/api/v1/display/clients/{fingerprint}", false),
        ("GET", "/api/v1/hooks", false),
        ("PUT", "/api/v1/hooks", false),
        ("GET", "/api/v1/stats/capture/live", false),
        ("POST", "/api/v1/stats/capture/start", false),
        ("GET", "/api/v1/stats/capture/status", false),
        ("POST", "/api/v1/stats/capture/stop", false),
        ("GET", "/api/v1/stats/recordings", false),
        ("GET", "/api/v1/stats/recordings/{id}", false),
        ("DELETE", "/api/v1/stats/recordings/{id}", false),
        // Sessions run on the seats; the owner's host is where a bare call lands.
        ("DELETE", "/api/v1/session", false),
        ("DELETE", "/api/v1/session/{id}", false),
        ("PUT", "/api/v1/session/{id}/access", false),
        ("PUT", "/api/v1/session/{id}/audio", false),
        ("POST", "/api/v1/session/{id}/idr", false),
        ("GET", "/api/v1/session/{id}/pads", false),
        ("PUT", "/api/v1/session/{id}/player", false),
        ("POST", "/api/v1/session/idr", false),
        ("GET", "/api/v1/session/last", false),
        ("GET", "/api/v1/session/settings", false),
        ("PUT", "/api/v1/session/settings", false),
        ("DELETE", "/api/v1/session/settings", false),
        ("POST", "/api/v1/game/end", false),
        ("POST", "/api/v1/game/holds/{token}/release", false),
        ("POST", "/api/v1/game/launch", false),
        ("POST", "/api/v1/game/handoff", false),
        ("POST", "/api/v1/game/handoff/{token}", false),
        ("GET", "/api/v1/steam/entries", false),
        ("PUT", "/api/v1/steam/entries", false),
        // Moonlight is the owner's row's: the door never serves it.
        ("GET", "/api/v1/pair", false),
        ("POST", "/api/v1/pair/pin", false),
        ("GET", "/api/v1/clients", false),
        ("DELETE", "/api/v1/clients", false),
        ("DELETE", "/api/v1/clients/{fingerprint}", false),
        ("PATCH", "/api/v1/clients/{fingerprint}", false),
        // Pairing, placement and the box's files: the door's.
        ("GET", "/api/v1/native/pair", true),
        ("DELETE", "/api/v1/native/pair", true),
        ("POST", "/api/v1/native/pair/arm", true),
        ("GET", "/api/v1/native/clients", true),
        ("DELETE", "/api/v1/native/clients", true),
        ("DELETE", "/api/v1/native/clients/{fingerprint}", true),
        ("PATCH", "/api/v1/native/clients/{fingerprint}", true),
        ("GET", "/api/v1/native/pending", true),
        ("POST", "/api/v1/native/pending/{id}/approve", true),
        ("POST", "/api/v1/native/pending/{id}/deny", true),
        ("GET", "/api/v1/invites", true),
        ("POST", "/api/v1/invites", true),
        ("DELETE", "/api/v1/invites/{id}", true),
        ("POST", "/api/v1/invites/path", true),
        ("POST", "/api/v1/invites/{id}/knocks/{knock}/approve", true),
        ("POST", "/api/v1/invites/{id}/knocks/{knock}/deny", true),
        ("GET", "/api/v1/profiles", true),
        ("POST", "/api/v1/profiles", true),
        ("PUT", "/api/v1/profiles/default", true),
        ("GET", "/api/v1/profiles/doctor", true),
        ("GET", "/api/v1/profiles/windows-accounts", true),
        ("PUT", "/api/v1/profiles/door", true),
        ("GET", "/api/v1/profiles/pads", true),
        ("PUT", "/api/v1/profiles/pads/{key}", true),
        ("PUT", "/api/v1/profiles/pads/{key}/label", true),
        ("GET", "/api/v1/profiles/enumerate", true),
        ("GET", "/api/v1/profiles/seating", true),
        ("PUT", "/api/v1/profiles/seating", true),
        ("PUT", "/api/v1/profiles/{id}", true),
        ("DELETE", "/api/v1/profiles/{id}", true),
        ("GET", "/api/v1/profiles/{id}/avatar", true),
        ("PUT", "/api/v1/profiles/{id}/avatar", true),
        ("DELETE", "/api/v1/profiles/{id}/avatar", true),
        ("POST", "/api/v1/profiles/{id}/start", true),
        ("POST", "/api/v1/profiles/{id}/stop", true),
        ("POST", "/api/v1/profiles/{id}/end", true),
        ("POST", "/api/v1/profiles/{id}/wake", true),
        ("POST", "/api/v1/profiles/{id}/unlock-challenge", true),
        ("GET", "/api/v1/profiles/{id}/devices", true),
        ("POST", "/api/v1/profiles/{id}/devices", true),
        ("DELETE", "/api/v1/profiles/{id}/devices", true),
        (
            "DELETE",
            "/api/v1/profiles/{id}/devices/{fingerprint}",
            true,
        ),
        ("GET", "/api/v1/profiles/{id}/lock", true),
        ("POST", "/api/v1/profiles/{id}/lock", true),
        ("DELETE", "/api/v1/profiles/{id}/lock", true),
        ("PUT", "/api/v1/profiles/{id}/lock/pin", true),
        ("DELETE", "/api/v1/profiles/{id}/lock/pin", true),
        ("GET", "/api/v1/actions", true),
        ("POST", "/api/v1/actions/{id}", true),
        ("GET", "/api/v1/update/status", true),
        ("POST", "/api/v1/update/check", true),
        ("POST", "/api/v1/update/apply", true),
        ("GET", "/api/v1/client-logs", true),
        ("POST", "/api/v1/client-logs", true),
        ("GET", "/api/v1/client-logs/{id}", true),
        ("DELETE", "/api/v1/client-logs/{id}", true),
        ("GET", "/api/v1/logs", true),
        ("GET", "/api/v1/events", true),
        ("POST", "/api/v1/events/relay", true),
        // The library: its copy is what every client reads from the door; its writes, its
        // sources and its downloads are the owner's host's.
        ("GET", "/api/v1/library", true),
        ("GET", "/api/v1/library/page", true),
        ("GET", "/api/v1/library/changes", true),
        ("GET", "/api/v1/library/art/{id}/{kind}", true),
        ("GET", "/api/v1/library/custom/{id}", false),
        ("POST", "/api/v1/library/custom", false),
        ("PUT", "/api/v1/library/custom/{id}", false),
        ("DELETE", "/api/v1/library/custom/{id}", false),
        // The door calls a seat host and the owner's host for these, never its own copy.
        ("GET", "/api/v1/library/own", false),
        ("PUT", "/api/v1/library/own", false),
        ("PUT", "/api/v1/library/hidden/{id}", false),
        ("GET", "/api/v1/library/age-limit", false),
        ("PUT", "/api/v1/library/age-limit", false),
        ("PUT", "/api/v1/library/allowed/{id}", false),
        ("GET", "/api/v1/library/accounts", false),
        ("PUT", "/api/v1/library/accounts/{source}", false),
        ("PUT", "/api/v1/library/picks/{id}", false),
        ("GET", "/api/v1/library/overrides", false),
        ("POST", "/api/v1/library/overrides/sets", false),
        ("PUT", "/api/v1/library/overrides/sets/{id}", false),
        ("DELETE", "/api/v1/library/overrides/sets/{id}", false),
        ("PUT", "/api/v1/library/overrides/games/{id}", false),
        ("PUT", "/api/v1/library/overrides/sources/{source}", false),
        ("GET", "/api/v1/library/metadata", false),
        ("PUT", "/api/v1/library/metadata", false),
        ("PUT", "/api/v1/library/metadata/{source}", false),
        ("DELETE", "/api/v1/library/metadata/{source}", false),
        ("GET", "/api/v1/library/scanners", false),
        ("PUT", "/api/v1/library/scanners/{id}", false),
        ("PUT", "/api/v1/library/provider/{provider}", false),
        ("DELETE", "/api/v1/library/provider/{provider}", false),
        ("PUT", "/api/v1/library/provider/{provider}/running", false),
        ("PUT", "/api/v1/library/provider/{provider}/accounts", false),
        (
            "PUT",
            "/api/v1/library/provider/{provider}/downloads",
            false,
        ),
        ("POST", "/api/v1/library/install/{id}", false),
        ("DELETE", "/api/v1/library/install/{id}", false),
        ("POST", "/api/v1/library/install/{id}/pause", false),
        ("POST", "/api/v1/library/install/{id}/cancel", false),
        ("GET", "/api/v1/downloads", false),
        // Plugins, their store and the emulators run in the owner's session.
        ("GET", "/api/v1/plugins", false),
        ("PUT", "/api/v1/plugins/{id}", false),
        ("DELETE", "/api/v1/plugins/{id}", false),
        ("GET", "/api/v1/plugins/{id}/ui-credential", false),
        ("GET", "/api/v1/plugins/{id}/ui/attach", false),
        ("POST", "/api/v1/plugins/logs", false),
        ("GET", "/api/v1/plugin-access", false),
        ("GET", "/api/v1/plugin-access/requests", false),
        ("POST", "/api/v1/plugin-access/requests", false),
        ("GET", "/api/v1/plugin-access/net/tree", false),
        ("GET", "/api/v1/plugin-access/net/file", false),
        ("PUT", "/api/v1/plugin-access/net/file", false),
        ("POST", "/api/v1/plugin-access/net/change", false),
        ("POST", "/api/v1/plugin-access/{plugin}/decide", false),
        ("POST", "/api/v1/plugin-access/{plugin}/release", false),
        ("GET", "/api/v1/store/catalog", false),
        ("GET", "/api/v1/store/installed", false),
        ("POST", "/api/v1/store/install", false),
        ("POST", "/api/v1/store/uninstall", false),
        ("GET", "/api/v1/store/jobs", false),
        ("GET", "/api/v1/store/jobs/{id}", false),
        ("POST", "/api/v1/store/refresh", false),
        ("GET", "/api/v1/store/runtime", false),
        ("POST", "/api/v1/store/runtime", false),
        ("GET", "/api/v1/store/sources", false),
        ("PUT", "/api/v1/store/sources/{name}", false),
        ("DELETE", "/api/v1/store/sources/{name}", false),
        ("GET", "/api/v1/emulators", false),
        ("GET", "/api/v1/emulators/catalog", false),
        ("POST", "/api/v1/emulators/{id}/adopt", false),
        ("POST", "/api/v1/emulators/{id}/content", false),
        ("GET", "/api/v1/emulators/{id}/firmware", false),
        ("POST", "/api/v1/emulators/{id}/install", false),
        ("POST", "/api/v1/emulators/{id}/prepare", false),
        ("POST", "/api/v1/emulators/{id}/remove", false),
        ("GET", "/api/v1/emulators/{id}/saves", false),
        ("POST", "/api/v1/emulators/{id}/saves/export", false),
        ("POST", "/api/v1/emulators/{id}/saves/import", false),
    ];
    // Outside the document: the seat proxy is the door's, a plugin's page the owner's host's.
    const UNLISTED: &[(&str, &str, bool)] = &[
        ("GET", "/api/v1/profiles/{id}/proxy/{rest}", true),
        ("GET", "/api/v1/plugins/{id}/ui/", false),
        ("GET", "/api/v1/plugins/{id}/ui/{rest}", false),
    ];

    let doc: serde_json::Value = serde_json::from_str(&openapi_json()).unwrap();
    let mut live: Vec<(String, String)> = Vec::new();
    for (path, ops) in doc["paths"].as_object().unwrap() {
        for method in ops.as_object().unwrap().keys() {
            live.push((method.to_uppercase(), path.clone()));
        }
    }
    let expect = |method: &str, path: &str| {
        EXPECTED
            .iter()
            .chain(UNLISTED)
            .find(|(m, p, _)| *m == method && *p == path)
            .map(|(_, _, door)| *door)
    };
    for (method, path) in &live {
        let door = expect(method, path)
            .unwrap_or_else(|| panic!("{method} {path} has no row: whose is it on a door?"));
        let rest = path.strip_prefix("/api/v1/").unwrap();
        let want = if door {
            Verdict::Door
        } else {
            Verdict::Forward
        };
        assert_eq!(
            classify(&Method::from_bytes(method.as_bytes()).unwrap(), rest),
            want,
            "{method} {path}"
        );
    }
    for (method, path, _) in EXPECTED {
        assert!(
            live.iter().any(|(m, p)| m == method && p == path),
            "{method} {path} is in the table and not in the document"
        );
    }
    for (method, path, door) in UNLISTED {
        let rest = path.strip_prefix("/api/v1/").unwrap();
        let want = if *door {
            Verdict::Door
        } else {
            Verdict::Forward
        };
        assert_eq!(
            classify(&Method::from_bytes(method.as_bytes()).unwrap(), rest),
            want
        );
    }
    let all: Vec<&str> = live
        .iter()
        .map(|(_, p)| p.strip_prefix("/api/v1/").unwrap())
        .chain(
            UNLISTED
                .iter()
                .map(|(_, p, _)| p.strip_prefix("/api/v1/").unwrap()),
        )
        .collect();
    for (_, template) in DOOR {
        assert!(
            all.iter().any(|rest| template_matches(template, rest)),
            "the door's table names {template}, which no route has"
        );
    }
}

/// Every route a paired device may call has a side on a door: the door's own, the owner's host
/// or the seat it plays on, as these lists and `owner::DEVICE` say. A new device route fails
/// here until someone decides.
#[test]
fn every_device_route_has_a_side_on_the_door() {
    use crate::mgmt::owner::{device_route, template_matches, Side, DEVICE};
    use axum::http::Method;

    // What the door answers a device itself: what it merges, power, its logs, the profiles and
    // the box's library copy.
    const DOOR_OWN: &[(&str, &str)] = &[
        ("GET", "/api/v1/host"),
        ("GET", "/api/v1/status"),
        ("GET", "/api/v1/actions"),
        ("POST", "/api/v1/actions/{id}"),
        ("POST", "/api/v1/client-logs"),
        ("GET", "/api/v1/profiles/enumerate"),
        ("GET", "/api/v1/profiles/{id}/avatar"),
        ("POST", "/api/v1/profiles/{id}/wake"),
        ("POST", "/api/v1/profiles/{id}/unlock-challenge"),
        ("GET", "/api/v1/library"),
        ("GET", "/api/v1/library/page"),
        ("GET", "/api/v1/library/changes"),
        ("GET", "/api/v1/library/art/{id}/{kind}"),
    ];
    // What the owner's host answers as the device: installs land in the box's shared game files,
    // a person's writes in the library that host writes, and a launch on the screen it plays.
    let owner: Vec<(&str, &str)> = [
        ("POST", "/api/v1/library/install/{id}"),
        ("DELETE", "/api/v1/library/install/{id}"),
        ("POST", "/api/v1/library/install/{id}/pause"),
        ("POST", "/api/v1/game/launch"),
    ]
    .into_iter()
    .chain(punktfunk_core::mgmt_routes::PERSON.iter().copied())
    .collect();
    // From this machine the owner's host, which plays the box's screen; else the device's seat.
    const DESK: &[(&str, &str)] = &[("POST", "/api/v1/game/end")];

    let doc: serde_json::Value = serde_json::from_str(&openapi_json()).unwrap();
    let mut device: Vec<(Method, &str)> = Vec::new();
    for (path, ops) in doc["paths"].as_object().unwrap() {
        for method in ops.as_object().unwrap().keys() {
            let method = Method::from_bytes(method.to_uppercase().as_bytes()).unwrap();
            if !auth::cert_may_access(&method, path) {
                continue;
            }
            let rest = path.strip_prefix("/api/v1/").unwrap();
            let row = (method.as_str(), path.as_str());
            let want = if DOOR_OWN.contains(&row) {
                None
            } else if owner.contains(&row) {
                Some(Side::Owner)
            } else if DESK.contains(&row) {
                Some(Side::Desk)
            } else {
                Some(Side::Seat)
            };
            assert_eq!(
                device_route(&method, rest),
                want,
                "{method} {path}: a paired device calls it; the door's, the owner's or its seat's?"
            );
            device.push((method, rest));
        }
    }
    for (method, path) in DOOR_OWN.iter().chain(&owner).chain(DESK) {
        let rest = path.strip_prefix("/api/v1/").unwrap();
        assert!(
            device.iter().any(|(m, p)| m == method && *p == rest),
            "{method} {path} is in the list and no device route"
        );
    }
    for (method, template, _) in DEVICE {
        assert!(
            device
                .iter()
                .any(|(m, rest)| m == method && template_matches(template, rest)),
            "DEVICE names {method} {template}, which no device route has"
        );
    }
}

/// Every operation in the document has one row in `mgmt::scope::SCOPES`, and the table names
/// nothing the document lacks. A concrete path finds its own row, and the document carries it
/// as `x-scope`.
#[test]
fn every_route_has_one_scope() {
    use crate::mgmt::scope::{row_of, scope_of, Scope, SCOPES};
    use axum::http::Method;

    let doc: serde_json::Value = serde_json::from_str(&openapi_json()).unwrap();
    let mut live: Vec<(String, &str)> = Vec::new();
    for (path, ops) in doc["paths"].as_object().unwrap() {
        for (method, op) in ops.as_object().unwrap() {
            let method = method.to_uppercase();
            let rows: Vec<Scope> = SCOPES
                .iter()
                .filter(|(m, p, _)| *m == method && p == path)
                .map(|&(.., scope)| scope)
                .collect();
            assert_eq!(
                rows.len(),
                1,
                "{method} {path} has {} rows in SCOPES (mgmt/scope.rs): decide whose it is",
                rows.len()
            );
            assert_eq!(op["x-scope"], rows[0].wire(), "{method} {path}");
            live.push((method, path));
        }
    }
    for &(method, path, scope) in SCOPES {
        let pin = matches!(path, "/api/v1/pair" | "/api/v1/pair/pin");
        assert!(
            (pin && !cfg!(feature = "gamestream"))
                || live.iter().any(|(m, p)| m == method && *p == path),
            "SCOPES names {method} {path}, which the document lacks"
        );
        let concrete = path
            .split('/')
            .map(|s| if s.starts_with('{') { "sample" } else { s })
            .collect::<Vec<_>>()
            .join("/");
        let m = Method::from_bytes(method.as_bytes()).unwrap();
        assert_eq!(scope_of(&m, &concrete), Some(scope), "{method} {concrete}");
    }
    // A forward resolves a dot segment, so it has no scope; the router reads it as a segment.
    let adopt = "/api/v1/emulators/../adopt";
    assert_eq!(scope_of(&Method::POST, adopt), None);
    assert_eq!(row_of(&Method::POST, adopt), Some(Scope::ProfileExec));
    assert_eq!(scope_of(&Method::GET, "/api/v1/library/%2E/x"), None);
    assert_eq!(
        scope_of(&Method::HEAD, "/api/v1/library"),
        Some(Scope::ProfileData)
    );
}

/// What a paired device may call is a host's report, a profile's data, or one of the few routes
/// of the box a device needs: its picker, power and its log upload. Never a route that runs code.
#[test]
fn a_device_reaches_no_route_of_the_box_but_its_picker_power_and_logs() {
    use crate::mgmt::scope::{scope_of, Scope};
    use axum::http::Method;

    const DEVICE_BOX: &[(&str, &str)] = &[
        ("GET", "/api/v1/profiles/enumerate"),
        ("GET", "/api/v1/profiles/{id}/avatar"),
        ("POST", "/api/v1/profiles/{id}/wake"),
        ("POST", "/api/v1/profiles/{id}/unlock-challenge"),
        ("GET", "/api/v1/actions"),
        ("POST", "/api/v1/actions/{id}"),
        ("POST", "/api/v1/client-logs"),
    ];

    let doc: serde_json::Value = serde_json::from_str(&openapi_json()).unwrap();
    let mut device: Vec<(String, &str)> = Vec::new();
    for (path, ops) in doc["paths"].as_object().unwrap() {
        for method in ops.as_object().unwrap().keys() {
            let method = Method::from_bytes(method.to_uppercase().as_bytes()).unwrap();
            if !auth::cert_may_access(&method, path) {
                continue;
            }
            let scope = scope_of(&method, path);
            assert_ne!(scope, Some(Scope::ProfileExec), "{method} {path} runs code");
            assert!(
                matches!(scope, Some(Scope::Host | Scope::ProfileData))
                    || DEVICE_BOX.contains(&(method.as_str(), path.as_str())),
                "{method} {path} is {scope:?} and a device calls it"
            );
            device.push((method.to_string(), path));
        }
    }
    for (method, path) in DEVICE_BOX {
        assert!(
            device.iter().any(|(m, p)| m == method && p == path),
            "DEVICE_BOX names {method} {path}, which no device may call"
        );
    }
}
