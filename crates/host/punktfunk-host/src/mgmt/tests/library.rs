//! Library routes: scanners, paging, stats, metadata, custom entries and providers.

use super::*;

// ------------------------------------------------------------------ library scanners

/// Toggle 404s unknown ids. A successful PUT would write `library-scanners.json` in the
/// real config dir, so only the rejection path is exercised here. Every row is a plugin;
/// an empty list is legitimate when no library plugins are installed.
#[tokio::test]
async fn library_scanner_list_and_unknown_toggle() {
    let app = test_app(test_state(), None);

    let (s, json) = send(&app, get_req("/api/v1/library/scanners")).await;
    assert_eq!(s, StatusCode::OK);
    let scanners = json.as_array().expect("a scanner array");
    assert!(
        scanners.iter().all(|sc| sc["origin"] == "plugin"),
        "no host build reports a builtin source any more: {json}"
    );
    assert!(
        scanners.iter().all(|sc| sc["id"].is_string()
            && sc["label"].is_string()
            && sc["enabled"].is_boolean()),
        "every source row must carry the shape the console renders: {json}"
    );
    // `custom` is a store, never a source — the toggle must not offer it.
    assert!(scanners.iter().all(|sc| sc["id"] != "custom"));

    let (s, json) = send(
        &app,
        axum::http::Request::put("/api/v1/library/scanners/not-a-store")
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::json!({"enabled": false}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "unknown source id must 404: {json}"
    );
}

/// Library ids are `<store>:<external_id>` (Heroic has two colons). If the router split on
/// `:`, hide would 404 an id the host produced. The body is invalid on purpose so we never
/// write `library-hidden.json` into the real config dir.
#[tokio::test]
async fn hide_route_matches_ids_containing_colons() {
    let app = test_app(test_state(), None);
    let put = |id: &str| {
        axum::http::Request::put(format!("/api/v1/library/hidden/{id}"))
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            // Not a `HiddenToggle` — rejected before the handler runs.
            .body(Body::from(serde_json::json!({"nope": 1}).to_string()))
            .unwrap()
    };

    for id in ["steam:70", "custom:abc", "heroic:legendary:fc0b13b7"] {
        let (s, json) = send(&app, put(id)).await;
        assert_ne!(
            s,
            StatusCode::NOT_FOUND,
            "`{id}` must ROUTE — a colon is a legal path character and every library id has one: {json}"
        );
        assert!(
            s.is_client_error(),
            "a body that is not a HiddenToggle must be refused, not accepted: {s} {json}"
        );
    }
}

#[allow(clippy::await_holding_lock)]
/// Seeds one custom title on a platform.
fn seed_title(title: &str, platform: &str) {
    crate::library::add_custom(
        crate::library::CustomInput {
            title: title.into(),
            art: Default::default(),
            launch: None,
            prep: None,
            role: Default::default(),
            icon: None,
            detect: None,
            on_window: None,
            audio: None,
            meta: crate::library::GameMeta {
                platform: Some(platform.into()),
                ..Default::default()
            },
        },
        false,
    )
    .expect("seed a title");
}

fn titles(page: &serde_json::Value) -> Vec<String> {
    page["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|g| g["title"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// Pages follow title order, the cursor names a place rather than an offset, and the filters
/// and counts agree with what the pages hold.
#[tokio::test]
async fn library_pages_by_cursor_with_search_and_counts() {
    let _tmp = ConfigDirOverride::new();
    let app = test_app(test_state(), None);
    for (t, p) in [
        ("Delta", "PS2"),
        ("alpha", "PS2"),
        ("Charlie", "N64"),
        ("bravo", "PS2"),
        ("Echo", "N64"),
    ] {
        seed_title(t, p);
    }

    let (s, first) = send(&app, get_req("/api/v1/library/page?limit=2")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(titles(&first), ["alpha", "bravo"]);
    assert_eq!(first["total"], 5);
    assert_eq!(first["platforms"][0]["platform"], "PS2");
    assert_eq!(first["platforms"][0]["count"], 3);
    let cursor = first["next_cursor"]
        .as_str()
        .expect("more pages")
        .to_string();

    // A title that sorts before the cursor arrives between two pages: nothing repeats.
    seed_title("Able", "PS2");
    let (_, second) = send(
        &app,
        get_req(&format!("/api/v1/library/page?limit=2&cursor={cursor}")),
    )
    .await;
    assert_eq!(titles(&second), ["Charlie", "Delta"]);
    let cursor = second["next_cursor"]
        .as_str()
        .expect("one more")
        .to_string();
    let (_, last) = send(
        &app,
        get_req(&format!("/api/v1/library/page?limit=2&cursor={cursor}")),
    )
    .await;
    assert_eq!(titles(&last), ["Echo"]);
    assert!(last.get("next_cursor").is_none(), "{last}");

    let (_, found) = send(&app, get_req("/api/v1/library/page?q=HA")).await;
    assert_eq!(titles(&found), ["alpha", "Charlie"]);
    assert_eq!(found["total"], 2);
    // `ＨＡ`, typed at full width.
    let (_, wide) = send(&app, get_req("/api/v1/library/page?q=%EF%BC%A8%EF%BC%A1")).await;
    assert_eq!(titles(&wide), ["alpha", "Charlie"]);

    // The platform filter narrows the page, not the counts beside it.
    let (_, n64) = send(&app, get_req("/api/v1/library/page?platform=n64")).await;
    assert_eq!(titles(&n64), ["Charlie", "Echo"]);
    assert_eq!(n64["platforms"].as_array().map(Vec::len), Some(2));

    let (s, _) = send(&app, get_req("/api/v1/library/page?cursor=not-a-cursor")).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let id = first["items"][1]["id"].as_str().expect("an id");
    let (_, one) = send(&app, get_req(&format!("/api/v1/library/page?id={id}"))).await;
    assert_eq!(titles(&one), ["bravo"]);

    // A hidden title leaves every page but the operator's, where it is flagged.
    crate::library::set_entry_hidden(&crate::library::View::here(), id, true).expect("hide");
    let (_, all) = send(&app, get_req("/api/v1/library/page")).await;
    assert_eq!(all["total"], 6);
    let flagged: Vec<_> = all["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter(|g| g["hidden"] == true)
        .map(|g| g["title"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(flagged, ["bravo"]);
}

/// The built list is kept between requests and dropped when a library file moves, whether
/// this process wrote it or someone else did.
#[test]
fn the_built_library_is_kept_until_an_input_moves() {
    let _tmp = ConfigDirOverride::new();
    seed_title("alpha", "PS2");
    let first = crate::library::sorted_games();
    assert!(Arc::ptr_eq(&first, &crate::library::sorted_games()));

    seed_title("bravo", "PS2");
    let second = crate::library::sorted_games();
    assert!(!Arc::ptr_eq(&first, &second));
    assert_eq!(second.len(), 2);

    let by_hand = pf_paths::config_dir().join("library-stats.json");
    std::fs::write(by_hand, r#"{"games":{}}"#).expect("write the stats file");
    assert!(!Arc::ptr_eq(&second, &crate::library::sorted_games()));
}

/// A Windows seat lists and resolves the box's titles from `PUNKTFUNK_LIBRARY_DIR`, leaves one
/// account's sources out, rebuilds on its own play stats, and answers a library write with 409.
#[tokio::test]
async fn a_seat_plays_the_boxs_library_and_changes_none_of_it() {
    let boxdir = tempfile::tempdir().unwrap();
    let catalog = serde_json::json!({
        "entries": [
            {"id": "s1", "title": "Portal", "provider": "steam", "store": "steam",
             "external_id": "400", "launch": {"kind": "steam_appid", "value": "400"}},
            {"id": "p1", "title": "The owner's", "provider": "playnite", "external_id": "x1"},
            {"id": "h1", "title": "The owner's too", "provider": "heroic", "store": "heroic",
             "external_id": "legendary:Quail",
             "launch": {"kind": "heroic", "value": "legendary:Quail"}},
        ],
        "claims": {"steam": "steam", "heroic": "heroic"},
    });
    std::fs::write(boxdir.path().join("library.json"), catalog.to_string()).unwrap();
    let seat = ConfigDirOverride::seat(boxdir.path());
    let app = test_app_on(test_state(), None, true);

    let games = crate::library::sorted_games();
    let ids: Vec<&str> = games.iter().map(|g| g.id.as_str()).collect();
    assert_eq!(ids, ["steam:400"]);
    assert!(crate::library::resolve_launch(&crate::library::View::here(), "steam:400").is_some());
    let sources: Vec<String> = crate::library::list_scanners(&crate::library::View::here())
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(sources, ["steam"]);

    std::fs::write(seat.path().join("library-stats.json"), r#"{"games":{}}"#).unwrap();
    assert!(!Arc::ptr_eq(&games, &crate::library::sorted_games()));

    let hide = json_req(
        Method::PUT,
        "/api/v1/library/hidden/steam:400",
        serde_json::json!({"hidden": true}),
    );
    let (s, _) = send(&app, hide).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(!boxdir.path().join("library-hidden.json").exists());
    let (s, _) = send(&app, get_req("/api/v1/library")).await;
    assert_eq!(s, StatusCode::OK);
}

// ------------------------------------------------------------------ game overrides

fn put_json(path: &str, body: serde_json::Value) -> axum::http::Request<Body> {
    json_req(Method::PUT, path, body)
}

fn delete_req(path: &str) -> axum::http::Request<Body> {
    axum::http::Request::delete(path)
        .body(Body::empty())
        .unwrap()
}

/// The entries of `GET /library` or of a page.
fn rows(json: &serde_json::Value) -> &Vec<serde_json::Value> {
    json.get("items")
        .unwrap_or(json)
        .as_array()
        .expect("entries")
}

/// A shared override, a source's default and a game's own entry resolve onto both library
/// routes; a set's change reaches its users, and its delete hands them back to the source.
#[tokio::test]
async fn game_overrides_resolve_onto_the_library() {
    let _tmp = ConfigDirOverride::new();
    let app = test_app(test_state(), None);
    seed_title("Alpha", "PC");
    seed_title("Bravo", "PC");
    let ids: Vec<String> = crate::library::sorted_games()
        .iter()
        .map(|g| g.id.clone())
        .collect();
    let alpha = format!("/api/v1/library/overrides/games/{}", ids[0]);

    let (s, set) = send(
        &app,
        json_req(
            Method::POST,
            "/api/v1/library/overrides/sets",
            serde_json::json!({"name": "1080p60 DualSense", "lines": 1080, "hz": 60, "gamepad": "ds"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{set}");
    let id = set["id"].as_str().expect("an id").to_string();
    assert_eq!(set["gamepad"], "dualsense", "the pad by its own name");
    let (s, _) = send(&app, put_json(&alpha, serde_json::json!({"set": id}))).await;
    assert_eq!(s, StatusCode::OK);
    let source = "/api/v1/library/overrides/sources/custom";
    let (s, _) = send(
        &app,
        put_json(source, serde_json::json!({"gamepad": "xbox"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    let named = serde_json::json!({"name": "1080p60 DualSense", "lines": 1080, "hz": 60, "gamepad": "dualsense"});
    for path in ["/api/v1/library", "/api/v1/library/page"] {
        let (s, json) = send(&app, get_req(path)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(rows(&json)[0]["overrides"], named, "{path}");
        assert_eq!(
            rows(&json)[1]["overrides"],
            serde_json::json!({"gamepad": "xbox360"}),
            "{path}"
        );
    }

    let set_path = format!("/api/v1/library/overrides/sets/{id}");
    let (s, set) = send(&app, put_json(&set_path, serde_json::json!({"hz": null}))).await;
    assert_eq!(s, StatusCode::OK, "{set}");
    assert_eq!(
        (set.get("hz"), &set["lines"]),
        (None, &serde_json::json!(1080))
    );
    let (_, json) = send(&app, get_req("/api/v1/library")).await;
    assert!(json[0]["overrides"].get("hz").is_none(), "{json}");

    let (s, users) = send(&app, delete_req(&set_path)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(users, serde_json::json!({"games": 1, "sources": 0}));
    let (_, json) = send(&app, get_req("/api/v1/library")).await;
    assert_eq!(
        json[0]["overrides"],
        serde_json::json!({"gamepad": "xbox360"})
    );

    let (s, cleared) = send(&app, put_json(source, serde_json::json!({}))).await;
    assert_eq!((s, cleared), (StatusCode::OK, serde_json::json!({})));
    let (_, json) = send(&app, get_req("/api/v1/library")).await;
    assert!(
        rows(&json).iter().all(|g| g.get("overrides").is_none()),
        "{json}"
    );
    let (_, doc) = send(&app, get_req("/api/v1/library/overrides")).await;
    let empty = serde_json::json!({"version": 1, "sets": {}, "games": {}, "sources": {}});
    assert_eq!(doc, empty);
}

/// A game's `none` skips its source's entry, outlives a set's delete, and stands alone; a
/// source refuses it.
#[tokio::test]
async fn a_game_opts_out_of_its_source_with_none() {
    let _tmp = ConfigDirOverride::new();
    let app = test_app(test_state(), None);
    seed_title("Alpha", "PC");
    seed_title("Bravo", "PC");
    let ids: Vec<String> = crate::library::sorted_games()
        .iter()
        .map(|g| g.id.clone())
        .collect();
    let game = |i: usize| format!("/api/v1/library/overrides/games/{}", ids[i]);
    let source = "/api/v1/library/overrides/sources/custom";
    let set = serde_json::json!({"name": "4K", "lines": 2160});
    let post = json_req(Method::POST, "/api/v1/library/overrides/sets", set);
    let (_, set) = send(&app, post).await;
    let id = set["id"].as_str().expect("an id").to_string();
    let none = serde_json::json!({"none": true});
    for (path, body) in [
        (
            source.to_string(),
            serde_json::json!({"gamepad": "xbox360"}),
        ),
        (game(0), none.clone()),
        (game(1), serde_json::json!({"set": id})),
    ] {
        let (s, stored) = send(&app, put_json(&path, body.clone())).await;
        assert_eq!((s, stored), (StatusCode::OK, body), "{path}");
    }
    let (_, json) = send(&app, get_req("/api/v1/library")).await;
    assert!(json[0].get("overrides").is_none(), "{json}");
    assert_eq!(json[1]["overrides"]["name"], "4K");

    let set_path = format!("/api/v1/library/overrides/sets/{id}");
    let (_, users) = send(&app, delete_req(&set_path)).await;
    assert_eq!(users, serde_json::json!({"games": 1, "sources": 0}));
    let (_, json) = send(&app, get_req("/api/v1/library")).await;
    assert!(json[0].get("overrides").is_none(), "{json}");
    assert_eq!(
        json[1]["overrides"],
        serde_json::json!({"gamepad": "xbox360"})
    );

    for (path, body) in [
        (game(0), serde_json::json!({"none": true, "hz": 60})),
        (
            game(0),
            serde_json::json!({"none": true, "set": "a1b2c3d4e5f6"}),
        ),
        (source.to_string(), none.clone()),
    ] {
        let (s, _) = send(&app, put_json(&path, body.clone())).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{path} {body}");
    }
    let (_, doc) = send(&app, get_req("/api/v1/library/overrides")).await;
    assert_eq!(doc["games"], serde_json::json!({(ids[0].as_str()): none}));
    assert_eq!(
        doc["sources"]["custom"],
        serde_json::json!({"gamepad": "xbox360"})
    );
}

/// Each refusal names what it could not store. Ids with colons route, and a set that is gone
/// overrides nothing, not even with the source's values.
#[tokio::test]
async fn game_override_writes_refuse_what_they_cannot_store() {
    let tmp = ConfigDirOverride::new();
    let app = test_app(test_state(), None);
    let post = |body| json_req(Method::POST, "/api/v1/library/overrides/sets", body);
    let (s, _) = send(&app, post(serde_json::json!({"lines": 1080}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a shared override needs a name");
    let (s, _) = send(&app, post(serde_json::json!({"name": "4K", "lines": 100}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, set) = send(&app, post(serde_json::json!({"name": "4K", "lines": 2160}))).await;
    assert_eq!(s, StatusCode::CREATED);
    let id = set["id"].as_str().unwrap().to_string();
    let (s, e) = send(&app, post(serde_json::json!({"name": "4k", "hz": 60}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(e["code"], "library_override_name_taken");

    let missing = "0123456789ab";
    let game = "/api/v1/library/overrides/games/steam:70";
    let (s, _) = send(&app, put_json(game, serde_json::json!({"set": missing}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = send(
        &app,
        put_json(game, serde_json::json!({"set": id, "hz": 60})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a set or values, never both");
    let unknown = format!("/api/v1/library/overrides/sets/{missing}");
    let (s, _) = send(&app, put_json(&unknown, serde_json::json!({"hz": 60}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = send(&app, delete_req(&unknown)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let set_path = format!("/api/v1/library/overrides/sets/{id}");
    let (s, _) = send(&app, put_json(&set_path, serde_json::json!({"name": null}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    for title in ["steam:70", "heroic:legendary:fc0b13b7"] {
        let path = format!("/api/v1/library/overrides/games/{title}");
        let (s, json) = send(&app, put_json(&path, serde_json::json!({"set": id}))).await;
        assert_eq!(s, StatusCode::OK, "`{title}` must route: {json}");
    }
    let (_, doc) = send(&app, get_req("/api/v1/library/overrides")).await;
    assert_eq!(
        doc["games"]["heroic:legendary:fc0b13b7"]["set"],
        id.as_str()
    );

    seed_title("Alpha", "PC");
    let alpha = crate::library::sorted_games()[0].id.clone();
    let dangling = serde_json::json!({
        "games": {(alpha.as_str()): {"set": missing}},
        "sources": {"custom": {"hz": 30}},
    });
    std::fs::write(
        tmp.path().join("library-overrides.json"),
        dangling.to_string(),
    )
    .unwrap();
    let (_, json) = send(&app, get_req("/api/v1/library")).await;
    assert!(json[0].get("overrides").is_none(), "{json}");
}

/// A seat streams under the box's overrides and changes none of them.
#[tokio::test]
async fn a_seat_reads_the_boxs_game_overrides_and_changes_none() {
    let boxdir = tempfile::tempdir().unwrap();
    let catalog = serde_json::json!({
        "entries": [{"id": "s1", "title": "Portal", "provider": "steam", "store": "steam",
                     "external_id": "400", "launch": {"kind": "steam_appid", "value": "400"}}],
        "claims": {"steam": "steam"},
    });
    std::fs::write(boxdir.path().join("library.json"), catalog.to_string()).unwrap();
    let file = boxdir.path().join("library-overrides.json");
    let doc = serde_json::json!({"version": 1, "sets": {}, "games": {"steam:400": {"hz": 60}}, "sources": {}});
    std::fs::write(&file, doc.to_string()).unwrap();
    let _seat = ConfigDirOverride::seat(boxdir.path());
    let app = test_app_on(test_state(), None, true);

    let (_, json) = send(&app, get_req("/api/v1/library")).await;
    assert_eq!(
        json[0]["overrides"],
        serde_json::json!({"hz": 60}),
        "{json}"
    );
    assert_eq!(
        crate::library::overrides_for(&crate::library::View::here(), "steam:400")
            .and_then(|o| o.hz),
        Some(60)
    );
    let (s, got) = send(&app, get_req("/api/v1/library/overrides")).await;
    assert_eq!((s, got), (StatusCode::OK, doc.clone()));

    let set = serde_json::json!({"name": "4K", "lines": 2160});
    for req in [
        json_req(Method::POST, "/api/v1/library/overrides/sets", set),
        put_json(
            "/api/v1/library/overrides/sets/0123456789ab",
            serde_json::json!({}),
        ),
        delete_req("/api/v1/library/overrides/sets/0123456789ab"),
        put_json(
            "/api/v1/library/overrides/games/steam:400",
            serde_json::json!({}),
        ),
        put_json(
            "/api/v1/library/overrides/sources/steam",
            serde_json::json!({}),
        ),
    ] {
        let what = format!("{} {}", req.method(), req.uri());
        let (s, _) = send(&app, req).await;
        assert_eq!(s, StatusCode::CONFLICT, "{what}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), doc.to_string());
}

/// Stats ride on the entry: absent until the first launch, then the four numbers as recorded.
#[tokio::test]
async fn library_stats_ride_on_the_entry() {
    let tmp = ConfigDirOverride::new();
    let (kid, enrico) = ("0a0b0c0d0e0f", "0f0e0d0c0b0a");
    let shares = |id: &str| serde_json::json!({"id": id, "display_name": id, "os_account": {"kind": "operator"}});
    let profiles = serde_json::json!({"profiles": [shares(enrico), shares(kid)]});
    let app = test_app(
        super::profile_view::profiles_state(tmp.path(), profiles),
        None,
    );
    let added = crate::library::add_custom(
        crate::library::CustomInput {
            title: "Chrono Trigger".into(),
            art: Default::default(),
            launch: None,
            prep: None,
            role: Default::default(),
            icon: None,
            detect: None,
            on_window: None,
            audio: None,
            meta: Default::default(),
        },
        false,
    )
    .expect("seed one custom title");
    let id = crate::library::library_id_for(&added);

    let (s, json) = send(&app, get_req("/api/v1/library")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json[0]["id"], id.as_str());
    assert!(
        json[0].get("stats").is_none(),
        "a never-launched title carries no stats key: {json}"
    );

    crate::library::record_launch(&id, Some(kid));
    crate::library::record_run_time(&id, Some(kid), std::time::Duration::from_millis(1_500));
    crate::library::record_run_time(&id, Some(kid), std::time::Duration::from_millis(500));
    // A run credited to an id with no entry is kept but never surfaces.
    crate::library::record_run_time("steam:404", None, std::time::Duration::from_secs(1));

    let (s, json) = send(&app, get_req("/api/v1/library")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json.as_array().map(Vec::len), Some(1), "{json}");
    let stats = &json[0]["stats"];
    assert_eq!(stats["launch_count"], 1, "{json}");
    assert_eq!(stats["play_time_ms"], 2_000);
    assert_eq!(stats["last_run_ms"], 2_000);
    assert!(stats["last_played_unix_ms"]
        .as_u64()
        .is_some_and(|ms| ms > 0));
    assert!(stats.get("mine").is_none(), "no `as`, no `mine`: {json}");

    // Another profile's launch moves the totals, not the kid's own numbers.
    crate::library::record_launch(&id, Some(enrico));
    for path in ["/api/v1/library", "/api/v1/library/page"] {
        let path = format!("{path}?as={kid}");
        let (s, json) = send(&app, get_req(&path)).await;
        assert_eq!(s, StatusCode::OK);
        let stats = json
            .get("items")
            .map_or(&json[0]["stats"], |items| &items[0]["stats"]);
        assert_eq!(stats["launch_count"], 2, "{path}: {json}");
        assert_eq!(stats["mine"]["launch_count"], 1, "{path}: {json}");
        assert_eq!(stats["mine"]["play_time_ms"], 2_000, "{path}: {json}");
    }
    let (s, json) = send(&app, get_req("/api/v1/library?as=0123456789ab")).await;
    assert_eq!(
        (s, &json["code"]),
        (StatusCode::NOT_FOUND, &"profile_unknown".into())
    );
}

/// The lease watcher credits a recorded launch's run: seen running, then gone, lands on disk.
/// Launches are counted by the planes, never by the lease — the count stays zero here.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "drives a real process for ~12s (shim window + exit confirmation)"]
fn a_recorded_launch_credits_its_run_to_the_library_stats() {
    use std::os::unix::process::CommandExt;
    let tmp = ConfigDirOverride::new();
    let script = tmp.path().join("game.sh");
    std::fs::write(&script, "#!/bin/sh\nexec sleep 30\n").unwrap();
    let launch_stamp = crate::gamelease::launch_clock();
    let child = std::process::Command::new("/bin/sh")
        .arg(&script)
        .process_group(0)
        .spawn()
        .expect("spawn the fake game");

    let lease = crate::gamelease::open(
        crate::gamelease::LeaseRequest {
            game: crate::gamelease::GameRef {
                id: Some("custom:stats-run".into()),
                store: Some("custom".into()),
                title: "Stats Run".into(),
            },
            client: "test".into(),
            fingerprint: None,
            preset: None,
            plane: crate::events::Plane::Native,
            profile: Some(crate::events::ProfileRef {
                id: "kid".into(),
                display_name: "Kid".into(),
            }),
            spec: crate::library::DetectSpec::dir(tmp.path()),
            nested: false,
            scope_pid: None,
            #[cfg(target_os = "linux")]
            gamescope: None,
            launcher: false,
            child: Some((child, true)),
            spawned: None,
            started_at: None,
            launch_stamp,
            // Recorded: this is what makes the run count.
            procs: Some(std::sync::Arc::new(std::sync::Mutex::new(Vec::new()))),
            #[cfg(target_os = "linux")]
            workspace: None,
            window: None,
            outcome: None,
            bindings: None,
        },
        Box::new(|| {}),
    );
    let shared = lease.shared();
    let wait_for = |state: crate::gamelease::GameState, secs: u64| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while std::time::Instant::now() < deadline && shared.state() != state {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(shared.state(), state);
    };
    // Past the shim window the child is the game.
    wait_for(crate::gamelease::GameState::Running, 15);
    crate::gamelease::terminate(shared.clone(), "test asked");
    wait_for(crate::gamelease::GameState::Exited, 30);

    let stats = crate::library::game_stats();
    let title = stats.get("custom:stats-run").expect("the run was credited");
    assert_eq!(title.by_profile["kid"], title.totals, "one profile ran it");
    let s = title.totals;
    assert!(s.play_time_ms >= 500, "seen running for a while: {s:?}");
    assert_eq!(s.last_run_ms, s.play_time_ms, "one run: {s:?}");
    assert_eq!(s.launch_count, 0, "the lease never counts launches: {s:?}");
    assert_eq!(s.last_played_unix_ms, 0);
}

/// A metadata source fills a gap, a pick beats it, the replace switch beats own art, and
/// DELETE forgets the source. The env override must cover the whole body.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn metadata_sources_fill_pick_replace_and_forget() {
    let _tmp = ConfigDirOverride::new();
    let app = test_app(test_state(), None);
    let json_req = |method: &str, uri: &str, body: serde_json::Value| {
        axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let added = crate::library::add_custom(
        crate::library::CustomInput {
            title: "Hades".into(),
            art: crate::library::Artwork {
                portrait: Some("https://own/p.png".into()),
                ..Default::default()
            },
            launch: None,
            prep: None,
            role: Default::default(),
            icon: None,
            detect: None,
            on_window: None,
            audio: None,
            meta: Default::default(),
        },
        false,
    )
    .expect("seed one custom title");
    let id = crate::library::library_id_for(&added);

    let (s, json) = send(
        &app,
        json_req(
            "PUT",
            "/api/v1/library/metadata/sgdb",
            serde_json::json!({
                "matching": "search",
                "entries": [
                    {"id": id, "art": {"portrait": "https://sgdb/p.png", "logo": "https://sgdb/l.png",
                     "hero": "file:///etc/passwd"}, "meta": {"developer": "Supergiant"}},
                    {"id": "not-an-id", "art": {"logo": "https://sgdb/x.png"}}
                ]
            }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{json}");
    assert_eq!(
        (json["entries"].as_u64(), json["dropped"].as_u64()),
        (Some(1), Some(2))
    );

    let (_, json) = send(&app, get_req("/api/v1/library")).await;
    let g = &json[0];
    assert_eq!(g["filled"]["logo"], "sgdb", "{json}");
    assert_eq!(g["developer"], "Supergiant");
    assert!(
        g["filled"].get("portrait").is_none(),
        "own art stays: {json}"
    );
    assert!(g["art"]["logo"]
        .as_str()
        .unwrap()
        .starts_with("/api/v1/library/art/"));

    let pick = format!("/api/v1/library/picks/{id}");
    let (s, _) = send(
        &app,
        json_req(
            "PUT",
            &pick,
            serde_json::json!({"kind": "logo", "url": "file:///x"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a pick is http(s) only");
    let (s, _) = send(
        &app,
        json_req(
            "PUT",
            &pick,
            serde_json::json!({"kind": "logo", "url": "https://pick/l.png"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (_, json) = send(&app, get_req("/api/v1/library")).await;
    assert_eq!(json[0]["filled"]["logo"], "pick");

    let (s, json) = send(
        &app,
        json_req(
            "PUT",
            "/api/v1/library/metadata",
            serde_json::json!([{"id": "sgdb", "enabled": true, "replace": true}]),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json[0]["replace"], true, "{json}");
    let (_, json) = send(&app, get_req("/api/v1/library")).await;
    assert_eq!(
        json[0]["filled"]["portrait"], "sgdb",
        "replace beats own art: {json}"
    );

    let del = axum::http::Request::delete("/api/v1/library/metadata/sgdb")
        .body(Body::empty())
        .unwrap();
    let (s, json) = send(&app, del).await;
    assert_eq!((s, json["removed"].as_bool()), (StatusCode::OK, Some(true)));
    let (_, json) = send(&app, get_req("/api/v1/library/metadata")).await;
    assert_eq!(json.as_array().map(Vec::len), Some(0), "{json}");
    let (_, json) = send(&app, get_req("/api/v1/library")).await;
    assert_eq!(
        json[0]["filled"]["logo"], "pick",
        "the pick outlives the source: {json}"
    );
    assert!(json[0].get("developer").is_none());
}

/// The stored row's `detect` and `prep` come back on the operator lane, and an update that
/// omits them keeps them. Sending the field, even empty, still replaces it.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn custom_entry_hints_round_trip_and_survive_an_update() {
    let _tmp = ConfigDirOverride::new();
    let app = test_app(test_state(), None);
    let added = crate::library::add_custom(
        crate::library::CustomInput {
            title: "Eden".into(),
            art: Default::default(),
            launch: None,
            prep: Some(vec![crate::hooks::PrepCmd {
                run: "true".into(),
                undo: None,
                elevated: false,
            }]),
            role: Default::default(),
            icon: None,
            detect: Some(crate::library::DetectHint {
                exe: Some("/usr/bin/eden".into()),
                ..Default::default()
            }),
            on_window: None,
            audio: None,
            meta: Default::default(),
        },
        false,
    )
    .expect("seed one custom title");
    let path = format!("/api/v1/library/custom/{}", added.id);

    let (s, json) = send(&app, get_req(&path)).await;
    assert_eq!(s, StatusCode::OK, "{json}");
    assert_eq!(json["detect"]["exe"], "/usr/bin/eden");
    assert_eq!(json["prep"][0]["do"], "true");

    let (s, json) = send(
        &app,
        json_req(
            Method::PUT,
            &path,
            serde_json::json!({ "title": "Eden II" }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{json}");
    let (_, json) = send(&app, get_req(&path)).await;
    assert_eq!(json["title"], "Eden II");
    assert_eq!(
        json["detect"]["exe"], "/usr/bin/eden",
        "omitted detect is kept: {json}"
    );
    assert_eq!(
        json["prep"][0]["do"], "true",
        "omitted prep is kept: {json}"
    );

    let body = serde_json::json!({ "title": "Eden II", "detect": {}, "prep": [] });
    let (s, json) = send(&app, json_req(Method::PUT, &path, body)).await;
    assert_eq!(s, StatusCode::OK, "{json}");
    let (_, json) = send(&app, get_req(&path)).await;
    assert!(
        json.get("detect").is_none(),
        "an explicit empty hint clears it: {json}"
    );
    assert!(
        json.get("prep").is_none(),
        "an explicit empty list clears it: {json}"
    );

    let (s, _) = send(&app, get_req("/api/v1/library/custom/nonesuch")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// ------------------------------------------------------------------ library providers

/// Validation only; a successful PUT would touch the real catalog (`library::custom` covers writes).
#[tokio::test]
async fn provider_reconcile_validation() {
    let app = test_app(test_state(), None);
    let put = |provider: &str, body: serde_json::Value| {
        axum::http::Request::put(format!("/api/v1/library/provider/{provider}"))
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };

    let (s, json) = send(&app, put("manual", serde_json::json!([]))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(json["error"].as_str().unwrap().contains("reserved"));
    let (s, _) = send(&app, put("Bad%2FName", serde_json::json!([]))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let (s, _) = send(
        &app,
        put(
            "romm",
            serde_json::json!([{"external_id": "", "title": "X"}]),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, json) = send(
        &app,
        put(
            "romm",
            serde_json::json!([
                {"external_id": "a", "title": "A"},
                {"external_id": "a", "title": "B"}
            ]),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(json["error"].as_str().unwrap().contains("duplicate"));

    let del = axum::http::Request::delete("/api/v1/library/provider/manual")
        .body(Body::empty())
        .unwrap();
    let (s, _) = send(&app, del).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

/// A plugin's whole set passes the body limit up to `PLUGIN_SET_MAX`, and one byte more doesn't.
/// The bodies are blank, so neither is a set to store.
#[tokio::test]
async fn a_plugins_whole_set_is_at_most_64_mib() {
    let app = test_app(test_state(), None);
    let max = crate::mgmt::library::PLUGIN_SET_MAX;
    for path in ["provider", "metadata"] {
        for (len, want) in [
            (max, StatusCode::BAD_REQUEST),
            (max + 1, StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let put = axum::http::Request::put(format!("/api/v1/library/{path}/romm"))
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .body(Body::from(vec![b' '; len]))
                .unwrap();
            assert_eq!(send(&app, put).await.0, want, "{path}, {len} bytes");
        }
    }
}

/// The plugin runner starts every store at once, so their first syncs land together.
#[test]
fn concurrent_provider_syncs_keep_every_row() {
    let _dir = ConfigDirOverride::new();
    std::thread::scope(|s| {
        for p in 0..8 {
            s.spawn(move || {
                for _ in 0..20 {
                    let row = serde_json::json!({"external_id": "a", "title": "A"});
                    let inputs = vec![serde_json::from_value(row).unwrap()];
                    crate::library::reconcile_provider(&format!("p{p}"), None, inputs)
                        .expect("sync saved");
                }
            });
        }
    });
    let rows = crate::library::load_custom();
    assert_eq!(rows.len(), 8, "one row per provider: {rows:?}");
}

/// A file that does not parse is refused by every writer, so a downgrade or a hand edit costs
/// the next sync nothing.
#[test]
fn a_library_file_that_does_not_parse_is_never_replaced() {
    let dir = ConfigDirOverride::new();
    let junk = b"{ \"entries\": [ not json";
    let files = [
        "library.json",
        "library-stats.json",
        "library-hidden.json",
        "library-picks.json",
    ];
    for f in files {
        std::fs::write(dir.path().join(f), junk).unwrap();
    }
    let view = crate::library::View::here();
    let row = serde_json::json!({"external_id": "a", "title": "A"});
    let inputs = vec![serde_json::from_value(row).unwrap()];
    assert!(crate::library::reconcile_provider("p", None, inputs).is_err());
    let manual = serde_json::from_value(serde_json::json!({"title": "A"})).unwrap();
    assert!(crate::library::add_custom(manual, false).is_err());
    assert!(crate::library::set_entry_hidden(&view, "steam:70", true).is_err());
    let url = Some("https://example.com/a.png".to_string());
    let art = crate::library::ArtKind::Portrait;
    assert!(crate::library::set_art_pick(&view, "steam:70", art, url).is_err());
    crate::library::record_run_time("steam:70", None, std::time::Duration::from_secs(60));
    for f in files {
        assert_eq!(std::fs::read(dir.path().join(f)).unwrap(), junk, "{f}");
    }
}

/// A plugin re-sends its whole set on a timer; only a set that differs is news to clients.
#[test]
fn an_unchanged_provider_sync_stays_quiet() {
    let _dir = ConfigDirOverride::new();
    let mut live = crate::events::bus().subscribe_live();
    let sync = |title: &str| {
        let row = serde_json::json!({"external_id": "a", "title": title});
        let inputs = vec![serde_json::from_value(row).unwrap()];
        crate::library::reconcile_provider("quiet-sync", None, inputs).expect("sync saved");
    };
    sync("A");
    sync("A");
    sync("B");
    let mut changed = 0;
    while let Ok(ev) = live.try_recv() {
        if matches!(&ev.kind, crate::events::EventKind::LibraryChanged { source } if source == "quiet-sync")
        {
            changed += 1;
        }
    }
    assert_eq!(changed, 2);
    assert_eq!(crate::library::load_custom()[0].title, "B");
}

/// Unknown titles are counted, not refused: a report races its own reconcile, and 400-ing
/// the whole report would drop every other running title. Catalog is untouched, so every
/// id here is unknown by construction.
#[tokio::test]
async fn provider_running_report_validation() {
    let app = test_app(test_state(), None);
    let put = |provider: &str, body: serde_json::Value| {
        axum::http::Request::put(format!("/api/v1/library/provider/{provider}/running"))
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };

    let (s, json) = send(&app, put("manual", serde_json::json!({"running": []}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(json["error"].as_str().unwrap().contains("reserved"));
    let (s, _) = send(&app, put("Bad%2FName", serde_json::json!({"running": []}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Unreported provider: a legitimate "nothing is running".
    let (s, json) = send(&app, put("playnite", serde_json::json!({"running": []}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json["matched"], 0);
    assert_eq!(json["unknown"], 0);
    assert!(json["ttl_s"].as_u64().unwrap() > 0);

    let (s, json) = send(
        &app,
        put(
            "playnite",
            serde_json::json!({"running": [{"external_id": "no-such-title", "pid": 4242}]}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json["matched"], 0);
    assert_eq!(json["unknown"], 1);

    // A report of unpublished titles must not hold a real lease open.
    assert!(!crate::runstate::speaks_for(Some("playnite:no-such-title")));
    crate::runstate::forget("playnite");
}

// ------------------------------------------------------------------ Steam entries

/// A box with Steam titles, two of them entries the Decky plugin made, a ROM it can sync, and a
/// launcher and another source's Steam title it can't.
pub(super) fn steam_box(dir: &std::path::Path) {
    let steam = |id: &str, title: &str| {
        serde_json::json!({ "id": id, "title": title, "provider": "steam", "store": "steam",
            "external_id": id, "launch": { "kind": "steam_appid", "value": id } })
    };
    let catalog = serde_json::json!({
        "entries": [
            steam("400", "Portal"),
            steam("2890012345", "Chrono Trigger"),
            steam("2764001122", "Punktfunk"),
            { "id": "r1", "title": "Chrono Trigger", "provider": "rom-manager",
              "store": "rom-manager", "external_id": "snes/chrono", "platform": "SNES",
              "launch": { "kind": "command", "value": "sleep 30" } },
            { "id": "l1", "title": "Lutris", "provider": "lutris", "store": "lutris",
              "external_id": "ui", "role": "launcher",
              "launch": { "kind": "launcher_ui", "value": "lutris" } },
            { "id": "l2", "title": "Portal 2", "provider": "lutris", "store": "lutris",
              "external_id": "portal-2", "launch": { "kind": "steam_appid", "value": "620" } },
        ],
        "claims": { "steam": "steam", "rom-manager": "rom-manager", "lutris": "lutris" },
    });
    std::fs::write(dir.join("library.json"), catalog.to_string()).unwrap();
}

/// The ids `GET /library` lists.
async fn library_ids(app: &Router) -> Vec<String> {
    let (status, body) = send(app, get_req("/api/v1/library")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ids = body.as_array().expect("entries").iter();
    ids.map(|g| g["id"].as_str().unwrap().to_string()).collect()
}

/// The list offers the games a Steam entry may start, no Steam title and no launcher. The map
/// comes back as it was sent, a map off the shape is refused whole, and the library leaves out
/// each `steam:<n>` the map names, synced or the plugin's own.
#[tokio::test]
async fn the_steam_map_round_trips_and_hides_what_was_synced() {
    let tmp = ConfigDirOverride::new();
    steam_box(tmp.path());
    let app = test_app(test_state(), None);

    let (status, list) = send(&app, get_req("/api/v1/steam/entries")).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["steam_owns_desk"], false);
    assert_eq!(
        list["entries"],
        serde_json::json!([{ "id": "rom-manager:snes/chrono", "title": "Chrono Trigger",
            "source": "rom-manager", "platform": "SNES", "art": [] }])
    );
    assert_eq!(
        list["sources"],
        serde_json::json!([{ "id": "rom-manager", "name": "rom-manager", "games": 1 }])
    );
    let all = ["steam:2764001122", "steam:2890012345", "steam:400"];
    let before = library_ids(&app).await;
    let listed = |id: &&str| before.iter().any(|b| b == id);
    assert!(all.iter().all(listed), "{before:?}");

    let map = serde_json::json!({ "version": 1,
        "entries": { "rom-manager:snes/chrono": 2_890_012_345u32 }, "own": [2_764_001_122u32] });
    let put = |body| json_req(Method::PUT, "/api/v1/steam/entries", body);
    let (status, body) = send(&app, put(map.clone())).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let stored = std::fs::read_to_string(tmp.path().join("library-steam-entries.json")).unwrap();
    let stored: serde_json::Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored, map, "the map as it was sent");

    for bad in [
        serde_json::json!({ "version": 2, "entries": {}, "own": [] }),
        serde_json::json!({ "version": 1, "entries": { "steam:400": 7 }, "own": [] }),
        serde_json::json!({ "version": 1, "entries": { "a:1": 7, "a:2": 7 }, "own": [] }),
        serde_json::json!({ "version": 1, "entries": { "a:1": 4_294_967_296u64 }, "own": [] }),
    ] {
        let (status, _) = send(&app, put(bad.clone())).await;
        assert!(status.is_client_error(), "{bad}: {status}");
    }
    let kept = serde_json::to_value(crate::library::SteamEntries::load()).unwrap();
    assert_eq!(kept, map, "a refused map changes nothing");

    let after = library_ids(&app).await;
    assert!(after.iter().any(|id| id == "steam:400"), "{after:?}");
    for synced in &all[..2] {
        assert!(!after.iter().any(|id| id == synced), "{synced} is left out");
    }
}

/// `id` → first-seen time of the listed titles.
fn first_seen() -> std::collections::BTreeMap<String, u64> {
    crate::library::all_games()
        .into_iter()
        .filter_map(|g| Some((g.id, g.first_seen_unix_ms?)))
        .collect()
}

/// A title's time is that of its first listing: a rescan, a restart and a leave and return
/// keep it, and a title under a new library id keeps the time of its source's own id.
#[test]
fn a_title_keeps_the_time_it_was_first_listed() {
    let _tmp = ConfigDirOverride::new();
    let sync = |ids: &[&str]| {
        let inputs = ids
            .iter()
            .map(|id| {
                serde_json::from_value(serde_json::json!({"external_id": id, "title": id}))
                    .expect("a provider entry")
            })
            .collect();
        crate::library::reconcile_provider("playnite", None, inputs).expect("reconcile");
        let games = crate::library::all_games();
        games
            .into_iter()
            .filter(|g| g.provider.is_some())
            .map(|g| (g.title, (g.id, g.first_seen_unix_ms.expect("a time"))))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let start = sync(&["alpha"]);
    assert_eq!(start["alpha"].1, 0, "the first listing is the baseline");

    let before = crate::clock::unix_ms();
    let added = sync(&["alpha", "bravo"]);
    let bravo = added["bravo"].1;
    assert!(bravo >= before, "a later title is new: {bravo}");
    assert_eq!(added["alpha"].1, 0);

    let gone = sync(&["alpha"]);
    assert!(!gone.contains_key("bravo"));
    let back = sync(&["alpha", "bravo"]);
    assert_ne!(back["bravo"].0, added["bravo"].0, "a new library id");
    assert_eq!(back["bravo"].1, bravo);

    // A restart holds nothing in memory: another input rebuilds the list from the files.
    std::fs::write(pf_paths::config_dir().join("library-stats.json"), "{}").expect("write");
    assert_eq!(sync(&["alpha", "bravo"])["bravo"].1, bravo);
}

/// A library that is there before the file is gets 0 for every title, the ones of a source
/// that is switched off and a profile's own included.
#[test]
fn a_library_from_before_is_not_new() {
    let tmp = ConfigDirOverride::new();
    seed_title("alpha", "PS2");
    seed_title("bravo", "PS2");
    let layer = tmp.path().join("library-profiles/a1b2c3d4e5f6");
    std::fs::create_dir_all(&layer).expect("layer");
    std::fs::write(
        layer.join("own-titles.json"),
        r#"{"titles":[{"id":"own:0123456789ab","title":"Mara's"}]}"#,
    )
    .expect("own titles");

    let times = first_seen();
    assert_eq!(times.len(), 2);
    assert!(times.values().all(|t| *t == 0), "{times:?}");
    let file = std::fs::read_to_string(tmp.path().join("title-first-seen.json")).expect("file");
    assert!(file.contains("\"own:0123456789ab\": 0"), "{file}");
}

/// The door's titles carry the times the owner's host kept. A door file full of zeros, as one from
/// before the copy is, holds none of them back. A title that is new to the door gets a time there
/// and keeps it, and a copy that is broken or gone takes no time away.
#[tokio::test]
async fn the_door_gives_each_title_the_time_the_box_first_listed_it() {
    use super::profile_view::{box_lists, profiles, profiles_state, row, SEAT_P};
    if !super::seat_stats::is_door_child() {
        let (config, library) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let module = module_path!().split_once("::").expect("crate::module").1;
        let test = format!("{module}::the_door_gives_each_title_the_time_the_box_first_listed_it");
        super::seat_stats::run_door_child(&test, config.path(), library.path());
        return;
    }
    let (config, library) = (pf_paths::config_dir(), pf_paths::seat::library_dir());
    let copy = library.join("title-first-seen.json");
    let titles = |names: &[&str]| {
        let row = |name: &&str| serde_json::json!({"id": name, "title": name});
        let entries: Vec<_> = names.iter().map(row).collect();
        let file = serde_json::json!({ "entries": entries });
        std::fs::write(library.join("library.json"), file.to_string()).unwrap();
    };
    let owners = |times: serde_json::Value| {
        let file = serde_json::json!({ "titles": times });
        std::fs::write(&copy, file.to_string()).unwrap();
    };

    titles(&["alpha", "bravo", "charlie"]);
    assert!(first_seen().values().all(|t| *t == 0), "no copy yet");
    owners(serde_json::json!({"custom:alpha": 1000, "custom:bravo": 0}));
    let times = first_seen();
    let known = ["custom:alpha", "custom:bravo", "custom:charlie"];
    assert_eq!(known.map(|id| times[id]), [1000, 0, 0]);

    let before = crate::clock::unix_ms();
    titles(&["alpha", "bravo", "charlie", "delta"]);
    let delta = first_seen()["custom:delta"];
    assert!(delta >= before, "new since the copy: {delta}");
    owners(serde_json::json!({"custom:alpha": 3000, "custom:charlie": 5000, "custom:delta": 0}));
    let times = first_seen();
    assert_eq!(known.map(|id| times[id]), [1000, 0, 5000]);
    assert_eq!(times["custom:delta"], delta, "the owner's file is younger");
    owners(serde_json::json!({ "custom:delta": delta + 60_000 }));
    assert_eq!(first_seen(), times, "the owner's host listed it later");

    std::fs::write(&copy, "{ not json").unwrap();
    assert_eq!(first_seen(), times, "a broken copy");
    std::fs::remove_file(&copy).unwrap();
    assert_eq!(first_seen(), times, "no copy");

    // A door that starts with the copy has a baseline: the owner's.
    std::fs::remove_file(config.join("title-first-seen.json")).unwrap();
    owners(serde_json::json!({ "custom:alpha": 1000 }));
    titles(&["alpha", "echo"]);
    let times = first_seen();
    assert_eq!(times["custom:alpha"], 1000);
    assert!(times["custom:echo"] >= before, "{times:?}");

    // A title that only a seat has is in no file of the owner's: the door keeps its time.
    let layer = library.join("library-profiles").join(SEAT_P);
    std::fs::create_dir_all(&layer).unwrap();
    let own = r#"{"titles":[{"id":"own:0123456789ab","title":"Mara's"}]}"#;
    std::fs::write(layer.join("own-titles.json"), own).unwrap();
    let app = test_app(profiles_state(&config, profiles()), None);
    let mara = |json: serde_json::Value| row(&json, "Mara's")["first_seen_unix_ms"].as_u64();
    let first = mara(box_lists(&app, SEAT_P).await);
    assert!(first >= Some(before), "{first:?}");
    titles(&["alpha", "echo", "foxtrot"]);
    assert_eq!(mara(box_lists(&app, SEAT_P).await), first);
}
