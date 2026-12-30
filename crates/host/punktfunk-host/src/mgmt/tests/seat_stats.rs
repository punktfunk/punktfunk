//! A box with seats answers with every seat's play stats added to its own.

use super::profile_view::{box_lists, profiles, profiles_state, row, write_fixture};
use super::profile_view::{OWNER, SEAT, SEAT_P};
use super::*;
use pf_paths::seat::{PLAY_STATS, SEAT_STATS};
use std::path::Path;

/// Set in the child process that is the door.
const DOOR_CHILD: &str = "PF_DOOR_TEST_CHILD";
/// A second profile with a seat of its own, and that seat.
const OTHER_P: &str = "b2b2b2b2b2b2";
const OTHER_SEAT: &str = "fedcba9876543210fedcba9876543210";

fn two_seats() -> serde_json::Value {
    let mut file = profiles();
    let other = serde_json::json!({"id": OTHER_P, "display_name": OTHER_P,
        "os_account": {"kind": "seat", "seat": OTHER_SEAT}});
    file["profiles"].as_array_mut().unwrap().push(other);
    file
}

/// One title's numbers, its last run as long as all its play time.
fn numbers(last_played: u64, play_time: u64, launches: u64) -> serde_json::Value {
    serde_json::json!({"last_played_unix_ms": last_played, "play_time_ms": play_time,
        "last_run_ms": play_time, "launch_count": launches})
}

/// One title in a stats file: `totals`, and `by` as each profile's own numbers.
fn title(mut totals: serde_json::Value, by: serde_json::Value) -> serde_json::Value {
    totals["by_profile"] = by;
    totals
}

fn write_stats(dir: &Path, games: serde_json::Value) {
    std::fs::create_dir_all(dir).unwrap();
    let file = serde_json::json!({ "games": games });
    std::fs::write(dir.join(PLAY_STATS), file.to_string()).unwrap();
}

/// The box's library and its own numbers in `library`, each seat's in its folder of `seats`.
/// [`SEAT`]'s file also claims launches of the owner's.
fn write_box(library: &Path, seats: &Path) {
    write_fixture(library);
    let own = numbers(1000, 100, 1);
    write_stats(
        library,
        serde_json::json!({"steam:400": title(own.clone(), serde_json::json!({OWNER: own}))}),
    );
    let first = numbers(3000, 50, 2);
    let claims = serde_json::json!({SEAT_P: first, OWNER: numbers(9000, 9000, 99)});
    write_stats(
        &seats.join(SEAT),
        serde_json::json!({"steam:400": title(first.clone(), claims)}),
    );
    write_other(seats);
}

fn write_other(seats: &Path) {
    let second = numbers(2000, 7, 4);
    let theirs = title(second.clone(), serde_json::json!({ OTHER_P: second }));
    write_stats(
        &seats.join(OTHER_SEAT),
        serde_json::json!({"steam:400": theirs, "steam:70": theirs}),
    );
}

async fn stats(app: &Router, profile: &str, title: &str) -> serde_json::Value {
    row(&box_lists(app, profile).await, title)["stats"].clone()
}

/// Every title carries the numbers of the box and both seats, and `mine` those of the profile
/// that asks, whatever another seat's file says about it.
async fn adds_up(app: &Router) {
    for (profile, mine) in [
        (OWNER, numbers(1000, 100, 1)),
        (SEAT_P, numbers(3000, 50, 2)),
        (OTHER_P, numbers(2000, 7, 4)),
    ] {
        let mut want = numbers(3000, 157, 7);
        want["last_run_ms"] = 50.into();
        want["mine"] = mine;
        assert_eq!(stats(app, profile, "Portal").await, want, "{profile}");
    }
    let other = stats(app, OWNER, "Half-Life").await;
    assert_eq!(other, numbers(2000, 7, 4), "a title only a seat played");
}

/// A seat's file that is no plain stats file counts as none. The list and the other numbers
/// stand, and a good file counts again.
async fn a_bad_file_counts_as_none(app: &Router, seats: &Path) {
    let file = seats.join(OTHER_SEAT).join(PLAY_STATS);
    for what in ["over the cap", "broken", "a link"] {
        std::fs::remove_file(&file).unwrap();
        match what {
            "over the cap" => {
                let big = std::fs::File::create(&file).unwrap();
                big.set_len(8 * 1024 * 1024 + 1).unwrap();
            }
            "broken" => std::fs::write(&file, "{ not json").unwrap(),
            #[cfg(unix)]
            _ => std::os::unix::fs::symlink(seats.join(SEAT).join(PLAY_STATS), &file).unwrap(),
            // A link needs a privilege on Windows.
            #[cfg(not(unix))]
            _ => std::fs::create_dir(&file).unwrap(),
        }
        let left = stats(app, OTHER_P, "Portal").await;
        assert_eq!(left["launch_count"], 3, "{what}");
        assert_eq!(left["mine"], serde_json::Value::Null, "{what}");
        let (_, all) = send(app, get_req("/api/v1/library")).await;
        assert_eq!(row(&all, "Portal")["stats"]["launch_count"], 3, "{what}");
        let _ = std::fs::remove_file(&file).or_else(|_| std::fs::remove_dir(&file));
        write_other(seats);
        adds_up(app).await;
    }
}

/// Whether this process is the child of [`run_door_child`], which then is the door. The first
/// [`pf_paths::seat::resolve`] of a process wins, so a test of the door runs in a child of its own.
pub(super) fn is_door_child() -> bool {
    let child = std::env::var_os(DOOR_CHILD).is_some();
    if child {
        pf_paths::seat::resolve(true);
    }
    child
}

/// `test`, by its path in [`crate`], in a child of this test binary that is the door, with its own
/// config in `config` and the box's library in `library`.
pub(super) fn run_door_child(test: &str, config: &Path, library: &Path) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(DOOR_CHILD, "1")
        .env("PUNKTFUNK_CONFIG_DIR", config)
        .env("PUNKTFUNK_LIBRARY_DIR", library)
        .env_remove("PUNKTFUNK_SEAT_SESSION")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.contains("1 passed"),
        "the child ran no test: {stdout}"
    );
}

async fn as_the_box(app: &Router, seats: &Path) {
    adds_up(app).await;
    a_bad_file_counts_as_none(app, seats).await;
}

/// The door answers from the supervisor's copies. The box's host on Windows reads the seat hosts'
/// own files. A host with no seats answers with its own numbers alone.
#[tokio::test]
async fn a_box_adds_up_the_play_stats_of_its_seats() {
    if is_door_child() {
        let app = test_app(profiles_state(&pf_paths::config_dir(), two_seats()), None);
        as_the_box(&app, &pf_paths::seat::library_dir().join(SEAT_STATS)).await;
        return;
    }
    let tmp = ConfigDirOverride::new();
    let app = test_app(profiles_state(tmp.path(), two_seats()), None);
    write_box(tmp.path(), &tmp.path().join(SEAT_STATS));
    let own = stats(&app, OWNER, "Portal").await;
    assert_eq!(own["launch_count"], 1, "no seat's");
    if cfg!(windows) {
        let hosts = crate::seats::hosts_dir();
        write_box(tmp.path(), &hosts);
        as_the_box(&app, &hosts).await;
    }

    let (config, library) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_box(library.path(), &library.path().join(SEAT_STATS));
    let module = module_path!().split_once("::").expect("crate::module").1;
    let test = format!("{module}::a_box_adds_up_the_play_stats_of_its_seats");
    run_door_child(&test, config.path(), library.path());
}
