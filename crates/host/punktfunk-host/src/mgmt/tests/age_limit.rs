//! A profile's age limit: what it holds back from its library, who sets it, and who sees what.

use super::person::{as_device, locked_box, LISTED, OTHER};
use super::profile_view::{OWNER, SEAT_P, SHARER};
use super::*;
use crate::library::{launch_refusal, resolve_launch, Reach, View};
use serde_json::{json, Value};
use std::path::Path;

const LIMIT: &str = "/api/v1/library/age-limit";

/// Rates two titles of the `profile_view` box: Portal `PEGI 12`, Half-Life `PEGI 16`. Zelda, an
/// unhidden title, stays unrated.
fn rate(dir: &Path) {
    let path = dir.join("library.json");
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for e in doc["entries"].as_array_mut().unwrap() {
        match e["title"].as_str().unwrap() {
            "Portal" => e["age_ratings"] = json!(["PEGI 12", "ESRB T"]),
            "Half-Life" => e["age_ratings"] = json!(["PEGI 16", "CERO D"]),
            _ => {}
        }
    }
    std::fs::write(&path, doc.to_string()).unwrap();
}

fn put(path: &str, body: Value) -> axum::http::Request<Body> {
    json_req(Method::PUT, path, body)
}

fn titles(json: &Value) -> Vec<&str> {
    let rows = json.get("items").unwrap_or(json).as_array().expect("rows");
    rows.iter().map(|g| g["title"].as_str().unwrap()).collect()
}

async fn limit_to(app: &Router, profile: &str, limit: Value) -> (StatusCode, Value) {
    send(
        app,
        put(&format!("{LIMIT}?as={profile}"), json!({"limit": limit})),
    )
    .await
}

/// The profile's devices read and start only what the limit lets through; the operator sees what
/// it holds back and allows one.
#[tokio::test]
async fn a_limit_narrows_what_the_profile_lists_and_starts() {
    let tmp = ConfigDirOverride::new();
    let (app, _) = locked_box(tmp.path());
    rate(tmp.path());
    let page = format!("/api/v1/library/page?as={SHARER}");
    let (_, all) = send(&app, get_req(&page)).await;
    assert_eq!(
        all["age_limits"],
        json!([
            "PEGI 3",
            "PEGI 7",
            "PEGI 12",
            "PEGI 16",
            "ESRB E",
            "ESRB E10+",
            "ESRB T",
            "ESRB M"
        ])
    );

    let (s, set) = limit_to(&app, SHARER, json!("PEGI 12")).await;
    assert_eq!((s, &set["limit"]), (StatusCode::OK, &json!("PEGI 12")));

    let (_, seen) = as_device(&app, get_req(&page), OTHER).await;
    assert_eq!(titles(&seen), ["Portal"]);
    assert!(seen.get("age_limit").is_none(), "{seen}");
    let (_, whole) = as_device(
        &app,
        get_req(&format!("/api/v1/library?as={SHARER}")),
        OTHER,
    )
    .await;
    assert_eq!(titles(&whole), ["Portal"]);

    // The operator's row says what the limit does to it.
    let (_, rows) = send(&app, get_req(&page)).await;
    assert_eq!(rows["age_limit"], "PEGI 12");
    let standing = |rows: &Value, title: &str| {
        let row = rows["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["title"] == title);
        row.unwrap_or_else(|| panic!("no {title}"))["age_limit"].clone()
    };
    assert_eq!(standing(&rows, "Portal"), Value::Null);
    assert_eq!(standing(&rows, "Half-Life"), "held");
    assert_eq!(standing(&rows, "Zelda"), "held");
    let (_, held) = send(&app, get_req(&format!("{page}&age=held"))).await;
    assert!(!titles(&held).contains(&"Portal"), "{held}");

    let view = View::of(SHARER, false, Reach::default());
    assert!(resolve_launch(&view, "steam:70").is_none());
    assert_eq!(
        launch_refusal(&view, "steam:70").0,
        "launch_title_age_limit"
    );
    assert_ne!(
        launch_refusal(&view, "steam:999999").0,
        "launch_title_age_limit"
    );

    let allow = put(
        &format!("/api/v1/library/allowed/steam:70?as={SHARER}"),
        json!({"allowed": true}),
    );
    assert_eq!(send(&app, allow).await.0, StatusCode::OK);
    let (_, seen) = as_device(&app, get_req(&page), OTHER).await;
    assert_eq!(titles(&seen), ["Half-Life", "Portal"]);
    let (_, rows) = send(&app, get_req(&page)).await;
    assert_eq!(standing(&rows, "Half-Life"), "allowed");
    assert!(crate::library::find_game_for(&view, "steam:70").is_some());

    // The owner's library, and another profile's, stay whole. Lifting the limit keeps the title.
    let (_, owner) = send(&app, get_req(&format!("/api/v1/library/page?as={OWNER}"))).await;
    assert!(titles(&owner).contains(&"Zelda"));
    let (_, lifted) = limit_to(&app, SHARER, Value::Null).await;
    assert_eq!(lifted, json!({"allowed": ["steam:70"]}));
    let (_, seen) = as_device(&app, get_req(&page), OTHER).await;
    assert!(titles(&seen).contains(&"Zelda"));
}

/// The person of a locked profile neither moves the limit nor sees past it by a hide.
#[tokio::test]
async fn its_person_neither_moves_the_limit_nor_sees_past_it() {
    let tmp = ConfigDirOverride::new();
    let (app, _) = locked_box(tmp.path());
    rate(tmp.path());
    limit_to(&app, SEAT_P, json!("PEGI 12")).await;
    let before = std::fs::read(
        tmp.path()
            .join(format!("library-profiles/{SEAT_P}/library-age-limit.json")),
    );
    for (path, body) in [
        (format!("{LIMIT}?as={SEAT_P}"), json!({"limit": null})),
        (
            format!("/api/v1/library/allowed/steam:70?as={SEAT_P}"),
            json!({"allowed": true}),
        ),
    ] {
        let (s, _) = as_device(&app, put(&path, body), LISTED).await;
        assert!(
            s == StatusCode::FORBIDDEN || s == StatusCode::UNAUTHORIZED,
            "{path}: {s}"
        );
    }
    let after = std::fs::read(
        tmp.path()
            .join(format!("library-profiles/{SEAT_P}/library-age-limit.json")),
    );
    assert_eq!(before.unwrap(), after.unwrap());

    // The profile hides Half-Life itself, so its person lists hidden titles, but not that one.
    let hidden = format!("/api/v1/library/page?hidden=true&as={SEAT_P}");
    let (_, theirs) = as_device(&app, get_req(&hidden), LISTED).await;
    assert!(titles(&theirs).is_empty(), "{theirs}");
    let held = format!("/api/v1/library/page?age=held&as={SEAT_P}");
    let (_, theirs) = as_device(&app, get_req(&held), LISTED).await;
    assert!(titles(&theirs).is_empty(), "{theirs}");
    let show = put(
        &format!("/api/v1/library/hidden/steam:70?as={SEAT_P}"),
        json!({"hidden": false}),
    );
    as_device(&app, show, LISTED).await;
    let whole = format!("/api/v1/library/page?as={SEAT_P}");
    let (_, theirs) = as_device(&app, get_req(&whole), LISTED).await;
    assert_eq!(titles(&theirs), ["Portal"]);
}

/// A device that names no profile lands in the default one, so it reads that one's library.
#[tokio::test]
async fn a_device_that_names_no_profile_reads_what_the_default_ones_limit_leaves() {
    let tmp = ConfigDirOverride::new();
    let (app, store) = locked_box(tmp.path());
    rate(tmp.path());
    limit_to(&app, SHARER, json!("PEGI 12")).await;
    let page = "/api/v1/library/page";
    let (_, before) = as_device(&app, get_req(page), OTHER).await;
    assert!(titles(&before).contains(&"Zelda"), "{before}");
    store.set_default(Some(SHARER)).unwrap();
    let (_, after) = as_device(&app, get_req(page), OTHER).await;
    assert_eq!(titles(&after), ["Portal"]);
    // The operator's own call is still the box's.
    let (_, admin) = send(&app, get_req(page)).await;
    assert!(titles(&admin).contains(&"Zelda"));
}

/// Bad input changes nothing, and a file nobody can read holds back what it can.
#[tokio::test]
async fn a_limit_is_refused_or_fails_closed() {
    let tmp = ConfigDirOverride::new();
    let (app, _) = locked_box(tmp.path());
    rate(tmp.path());
    for (path, body, want) in [
        (
            format!("{LIMIT}?as={SHARER}"),
            json!({"limit": "CERO B"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            format!("{LIMIT}?as={OWNER}"),
            json!({"limit": "PEGI 12"}),
            StatusCode::CONFLICT,
        ),
        (
            LIMIT.to_string(),
            json!({"limit": "PEGI 12"}),
            StatusCode::CONFLICT,
        ),
        (
            format!("{LIMIT}?as=0123456789ab"),
            json!({"limit": "PEGI 12"}),
            StatusCode::NOT_FOUND,
        ),
    ] {
        assert_eq!(send(&app, put(&path, body)).await.0, want, "{path}");
    }
    let (s, _) = send(&app, put(&format!("{LIMIT}?as={SHARER}"), json!({}))).await;
    assert!(s.is_client_error(), "an absent limit is no `null`: {s}");
    let (s, _) = send(&app, get_req("/api/v1/library/page?age=CERO%20B")).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let file = tmp
        .path()
        .join(format!("library-profiles/{SHARER}/library-age-limit.json"));
    assert!(!file.exists());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    for damaged in ["{", r#"{"limit":"CERO B","allowed":["steam:70"]}"#] {
        std::fs::write(&file, damaged).unwrap();
        let page = format!("/api/v1/library/page?as={SHARER}");
        let (_, seen) = as_device(&app, get_req(&page), OTHER).await;
        assert!(titles(&seen).is_empty(), "{damaged}: {seen}");
        let (s, _) = limit_to(&app, SHARER, json!("PEGI 12")).await;
        assert_eq!(
            s,
            StatusCode::INTERNAL_SERVER_ERROR,
            "never replaced: {damaged}"
        );
    }
}

/// `age` narrows a page to what a limit of that rating would show, or to titles with no rating.
#[tokio::test]
async fn the_age_filter_follows_the_limits_rule() {
    let tmp = ConfigDirOverride::new();
    let (app, _) = locked_box(tmp.path());
    rate(tmp.path());
    let at = |age: &str| get_req(&format!("/api/v1/library/page?age={age}"));
    let (_, twelve) = send(&app, at("PEGI%2012")).await;
    assert_eq!(titles(&twelve), ["Portal"]);
    let (_, mature) = send(&app, at("ESRB%20M")).await;
    assert_eq!(titles(&mature), ["Half-Life", "Portal"]);
    let (_, none) = send(&app, at("none")).await;
    assert!(titles(&none).contains(&"Zelda") && !titles(&none).contains(&"Portal"));
}

/// A title the profile's own host found counts by its rating, its plugin's or one a source on the
/// box found. One added by hand is held back whatever rating it has.
#[tokio::test]
async fn a_limit_goes_by_the_rating_of_a_title_the_seat_s_plugin_found() {
    let tmp = ConfigDirOverride::new();
    let (app, _) = locked_box(tmp.path());
    limit_to(&app, SEAT_P, json!("PEGI 12")).await;
    let own = json!([
        {"id": "own:00000000000a", "title": "Mild", "start": "0123456789abcdea", "age_ratings": ["PEGI 7"]},
        {"id": "own:00000000000b", "title": "Mature", "start": "0123456789abcdeb", "age_ratings": ["PEGI 16"]},
        {"id": "own:00000000000c", "title": "Unrated", "start": "0123456789abcdec"},
        {"id": "own:00000000000d", "title": "Typed", "age_ratings": ["PEGI 3"]},
        {"id": "own:00000000000e", "title": "Typed and filled"},
    ]);
    let (s, j) = send(&app, put(&format!("/api/v1/library/own?as={SEAT_P}"), own)).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{j}");
    let held = || async {
        let path = format!("/api/v1/library/page?as={SEAT_P}&age=held");
        let (_, rows) = send(&app, get_req(&path)).await;
        let own = rows["items"].as_array().unwrap().iter();
        let own = own.filter(|g| g["own"] == true);
        own.map(|g| g["title"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        held().await,
        ["Mature", "Typed", "Typed and filled", "Unrated"]
    );

    let found = json!({"matching": "search", "entries": [
        {"id": "own:00000000000c", "meta": {"age_ratings": ["PEGI 12"]}},
        {"id": "own:00000000000e", "meta": {"age_ratings": ["PEGI 3"]}},
    ]});
    let (s, j) = send(&app, put("/api/v1/library/metadata/igdb", found)).await;
    assert_eq!(s, StatusCode::OK, "{j}");
    assert_eq!(held().await, ["Mature", "Typed", "Typed and filled"]);

    let page = format!("/api/v1/library/page?as={SEAT_P}");
    let (_, seen) = as_device(&app, get_req(&page), LISTED).await;
    assert_eq!(titles(&seen), ["Mild", "Unrated"]);

    // The box starts none of them, and names the limit only for one that it holds back.
    let view = View::of(SEAT_P, false, Reach::default());
    let why = |id: &str| launch_refusal(&view, id).0;
    assert_eq!(why("own:00000000000a"), "launch_title_not_on_desktop");
    assert_eq!(why("own:00000000000b"), "launch_title_age_limit");
    assert_eq!(why("own:00000000000d"), "launch_title_age_limit");
}
