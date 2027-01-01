//! The launcher accounts a plugin reports, whose games a profile lists and starts by them, and
//! a seat's own copy of the box's games.

use super::person::{as_device, locked_box, OTHER};
use super::profile_view::{OWNER, SEAT, SEAT_P, SHARER};
use super::*;
use crate::library::{launch_refusal, resolve_launch, Reach, View};
use serde_json::{json, Value};

/// Set on the seat's child only: its library dir.
const CHILD: &str = "PF_ACCOUNTS_CHILD";
const ACCOUNTS: &str = "/api/v1/library/accounts";

/// The titles the plugin `demo` finds under two accounts, 1 and 2.
fn entries() -> Value {
    let game = |id: &str, title: &str, of: &[&str], hidden_by: &[&str]| {
        json!({"external_id": id, "title": title, "accounts": of, "hidden_by": hidden_by,
            "launch": {"kind": "steam_appid", "value": id}})
    };
    json!([
        game("1001", "Ann's", &["1"], &[]),
        game("1002", "Ben's", &["2"], &[]),
        game("1003", "Everyone's", &[], &[]),
        game("1004", "Both's", &["1", "2"], &[]),
        game("1005", "Hidden by Ben", &[], &["2"]),
    ])
}

/// Reports the two accounts and [`entries`] as the plugin does.
async fn publish(app: &Router) {
    let accounts = json!({"accounts": [{"id": "1", "name": "Ann"}, {"id": "2", "name": "Ben"}]});
    let path = "/api/v1/library/provider/demo";
    let report = json_req(Method::PUT, &format!("{path}/accounts"), accounts);
    let (s, why) = send(app, with_bearer(report, "demo-secret")).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{why}");
    let rows = json_req(Method::PUT, path, entries());
    let (s, why) = send(app, with_bearer(rows, "demo-secret")).await;
    assert_eq!(s, StatusCode::OK, "{why}");
}

/// The plugin's titles in `json`, a list or a page.
fn demo(json: &Value) -> Vec<&str> {
    let rows = json.get("items").unwrap_or(json).as_array().expect("rows");
    let theirs = rows.iter().filter(|g| g["provider"] == "demo");
    theirs.map(|g| g["title"].as_str().unwrap()).collect()
}

async fn choose(app: &Router, profile: &str, source: &str, ids: Value) -> (StatusCode, Value) {
    let path = format!("{ACCOUNTS}/{source}?as={profile}");
    send(app, json_req(Method::PUT, &path, json!({ "chosen": ids }))).await
}

/// Each profile lists and starts the games of the accounts it chose, on every surface a device
/// reads. The operator still sees every title, named by account and marked; so does the plugin.
#[tokio::test]
async fn a_profile_plays_as_the_accounts_it_chose() {
    let tmp = ConfigDirOverride::new();
    let (app, _) = locked_box(tmp.path());
    publish(&app).await;
    let list = |who: &str| get_req(&format!("/api/v1/library?as={who}"));
    let page = |who: &str| get_req(&format!("/api/v1/library/page?as={who}"));

    // No choice: everyone's titles less the hidden one, and the operator reads whose each is.
    let shown = ["Ann's", "Ben's", "Both's", "Everyone's"];
    let (_, seen) = as_device(&app, page(SHARER), OTHER).await;
    assert_eq!(demo(&seen), shown);
    assert!(!seen.to_string().contains("\"Ann\""), "{seen}");
    let (_, rows) = send(&app, page(OWNER)).await;
    let row = |rows: &Value, title: &str| {
        let all = rows["items"].as_array().unwrap();
        let found = all.iter().find(|g| g["title"] == title).cloned();
        found.unwrap_or_else(|| panic!("no {title}"))
    };
    assert_eq!(row(&rows, "Ann's")["accounts"], json!(["Ann"]));
    assert!(row(&rows, "Both's").get("accounts").is_none());
    assert!(row(&rows, "Everyone's").get("accounts").is_none());
    assert_eq!(row(&rows, "Hidden by Ben")["by_account"], "hidden");

    // The owner plays as Ann: her titles and the shared ones, and Ben's hide is not hers.
    let (s, set) = choose(&app, OWNER, "demo", json!(["1"])).await;
    assert_eq!(s, StatusCode::OK, "{set}");
    assert_eq!(set[0]["chosen"], json!(["1"]));
    let ann = ["Ann's", "Both's", "Everyone's", "Hidden by Ben"];
    let owner = View::default();
    let listed = crate::library::all_games_for(&owner);
    let theirs = listed.iter().filter(|g| g.provider.is_some());
    let titles: Vec<&str> = theirs.map(|g| g.title.as_str()).collect();
    assert!(ann.iter().all(|t| titles.contains(t)), "{titles:?}");
    assert!(!titles.contains(&"Ben's"), "{titles:?}");
    let (_, rows) = send(&app, page(OWNER)).await;
    assert_eq!(row(&rows, "Ben's")["by_account"], "other");
    let bens = row(&rows, "Ben's")["id"].as_str().unwrap().to_string();
    assert!(resolve_launch(&owner, &bens).is_none());
    assert_eq!(
        launch_refusal(&owner, &bens).0,
        "launch_title_not_in_library"
    );

    // Her choice is hers alone; the other profile makes its own.
    let (_, seen) = as_device(&app, list(SHARER), OTHER).await;
    assert_eq!(demo(&seen), shown);
    assert_eq!(choose(&app, SHARER, "demo", json!(["2"])).await.0, 200);
    let ben = ["Ben's", "Both's", "Everyone's"];
    for req in [list(SHARER), page(SHARER)] {
        assert_eq!(demo(&as_device(&app, req, OTHER).await.1), ben);
    }
    let sharer = View::of(SHARER, false, Reach::default());
    assert!(resolve_launch(&sharer, &bens).is_some());

    // The plugin that fills in art and details reads every shown title.
    for path in ["/api/v1/library", "/api/v1/library/page"] {
        let (_, all) = send(&app, with_bearer(get_req(path), "demo-secret")).await;
        assert_eq!(demo(&all).len(), 5, "{path}: {all}");
    }

    // An account that is gone from the launcher narrows nothing.
    let gone = json!({"accounts": [{"id": "1", "name": "Ann"}, {"id": "3", "name": "Cy"}]});
    let report = json_req(Method::PUT, "/api/v1/library/provider/demo/accounts", gone);
    let (s, _) = send(&app, with_bearer(report, "demo-secret")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(demo(&as_device(&app, list(SHARER), OTHER).await.1), shown);

    // Choosing none is every account again.
    assert_eq!(choose(&app, OWNER, "demo", json!([])).await.0, 200);
    let listed = crate::library::all_games_for(&owner);
    assert!(listed.iter().any(|g| g.title == "Ben's"));
}

/// What the host refuses: a profile with a sign-in of its own, a source or an account nobody
/// reported, and a device.
#[tokio::test]
async fn a_choice_names_reported_accounts_on_a_profile_without_a_sign_in() {
    let tmp = ConfigDirOverride::new();
    let (app, _) = locked_box(tmp.path());
    publish(&app).await;
    let (s, none) = send(&app, get_req(&format!("{ACCOUNTS}?as={SEAT_P}"))).await;
    assert_eq!((s, none), (StatusCode::OK, json!([])));
    let (s, why) = choose(&app, SEAT_P, "demo", json!(["1"])).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(why["code"], "library_accounts_own_desktop");
    for (source, id) in [("demo", "9"), ("steam", "1")] {
        let (s, why) = choose(&app, OWNER, source, json!([id])).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{source}");
        assert_eq!(why["code"], "library_account_unknown");
    }
    let (s, all) = send(&app, get_req(ACCOUNTS)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(all[0]["source"], "demo");
    assert_eq!(all[0]["accounts"][1], json!({"id": "2", "name": "Ben"}));
    assert_eq!(all[0]["chosen"], json!([]));
    let read = send_cert(&app, get_req(ACCOUNTS), OTHER).await;
    assert_ne!(read, StatusCode::OK, "a device reads no account names");
}

/// A seat lists every game installed on the box and the shortcuts of the accounts its owner plays
/// as. One its own launcher finds again is there once: as the box's row, so the box's hide holds.
/// A game its own account hides stays away.
#[tokio::test]
async fn a_seat_lists_a_game_of_the_box_once() {
    let Some(library) = std::env::var_os(CHILD) else {
        let module = module_path!().split_once("::").expect("crate::module").1;
        let path = format!("{module}::a_seat_lists_a_game_of_the_box_once");
        let printed = super::own_account::on_seat(&path, CHILD, false);
        return on_the_box(&printed).await;
    };
    /// A Steam shortcut's id.
    const BENS: &str = "9223372041183297536";
    let library = std::path::PathBuf::from(library);
    let write = |dir: &std::path::Path, file: &str, v: Value| {
        std::fs::write(dir.join(file), v.to_string()).unwrap();
    };
    let steam = |id: &str, title: &str, appid: &str, tags: Value| {
        let mut row = json!({"id": id, "title": title, "provider": "steam", "external_id": appid,
            "launch": {"kind": "steam_appid", "value": appid}});
        for (k, v) in tags.as_object().unwrap() {
            row[k] = v.clone();
        }
        row
    };
    write(
        &library,
        "library.json",
        json!({"claims": {"steam": "steam"},
        "accounts": {"steam": [{"id": "1", "name": "Ann"}, {"id": "2", "name": "Ben"}]},
        "entries": [
            steam("a", "Portal", "400", json!({"store": "steam"})),
            steam("b", "Dota", "570", json!({"store": "steam"})),
            steam("c", "Ben's", BENS, json!({"store": "steam", "accounts": ["2"]})),
            steam("d", "Ben bought", "620", json!({"store": "steam", "accounts": ["2"]})),
        ]}),
    );
    write(
        &library,
        "library-hidden.json",
        json!({"hidden": ["steam:570"]}),
    );
    write(
        &library,
        "library-accounts.json",
        json!({"chosen": {"steam": ["1"]}}),
    );
    write(
        &pf_paths::config_dir(),
        "library.json",
        json!({"entries": [
            steam("own:aaaaaaaaaaaa", "Portal", "400", json!({})),
            steam("own:bbbbbbbbbbbb", "Dota", "570", json!({})),
            steam("own:cccccccccccc", "Mine", BENS, json!({})),
            steam("own:dddddddddddd", "Put away", "90", json!({"hidden_by": ["7"]})),
            {"id": "own:eeeeeeeeeeee", "title": "Portal by hand",
             "launch": {"kind": "steam_appid", "value": "400"}},
        ]}),
    );
    let games = crate::library::all_games_for(&View::here());
    let mut shown: Vec<(&str, bool)> = games
        .iter()
        .filter(|g| g.launch.is_some() && g.role == crate::library::GameRole::Game)
        .map(|g| (g.title.as_str(), g.own))
        .collect();
    shown.sort_unstable();
    // Ben's is left out by the owner's choice, so the seat's own copy is the only one.
    let want = [
        ("Ben bought", false),
        ("Mine", true),
        ("Portal", false),
        ("Portal by hand", true),
    ];
    assert_eq!(shown, want);
    println!(
        "{}",
        serde_json::to_string(&crate::library::published_own_titles()).unwrap()
    );
}

/// The box's half: it lists what the seat published beside its own rows, each game once.
async fn on_the_box(printed: &str) {
    let published = printed.lines().find(|l| l.starts_with("[{")).unwrap();
    let tmp = ConfigDirOverride::new();
    let (app, _) = locked_box(tmp.path());
    let library = json!({"claims": {"steam": "steam"}, "entries": [
        {"id": "a", "title": "Portal", "provider": "steam", "store": "steam",
         "external_id": "400", "launch": {"kind": "steam_appid", "value": "400"}}]});
    std::fs::write(tmp.path().join("library.json"), library.to_string()).unwrap();
    let store = axum::http::Request::put(format!("/api/v1/library/own?as={SEAT_P}"))
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(published.to_string()))
        .unwrap();
    let (s, why) = send(&app, store).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{why}");
    let view = View::of(SEAT_P, false, Reach::seat(false, SEAT));
    let games = crate::library::all_games_for(&view);
    let count = |title: &str| games.iter().filter(|g| g.title == title).count();
    assert_eq!((count("Portal"), count("Portal by hand")), (1, 1));
    assert_eq!((count("Mine"), count("Put away")), (1, 0));
}
