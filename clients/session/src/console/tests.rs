use super::*;
use pf_client_core::presets::{PresetsFile, StreamPreset};
use pf_console_ui::model::pinned_key;
use punktfunk_core::input::gamepad as wire;
use std::net::TcpListener;

#[cfg(unix)]
#[path = "../../../../crates/client/pf-client-core/tests/common/mod.rs"]
mod common;

/// A fingerprint of one repeated digit: readable, and distinct per digit.
fn fp(c: char) -> String {
    std::iter::repeat_n(c, 64).collect()
}

fn saved(name: &str, addr: &str, fp_hex: &str) -> trust::KnownHost {
    trust::KnownHost {
        name: name.into(),
        addr: addr.into(),
        port: 9777,
        fp_hex: fp_hex.into(),
        paired: !fp_hex.is_empty(),
        ..Default::default()
    }
}

fn advert(name: &str, addr: &str, fp_hex: &str) -> discovery::DiscoveredHost {
    discovery::DiscoveredHost {
        key: name.into(),
        fullname: name.into(),
        name: name.into(),
        addr: addr.into(),
        port: 9777,
        fp_hex: fp_hex.into(),
        pq_hex: String::new(),
        pair: "optional".into(),
        mgmt_port: None,
        mac: Vec::new(),
        os: String::new(),
        wire: Vec::new(),
    }
}

/// `list` folded as the browse folds it.
fn adverts(list: Vec<discovery::DiscoveredHost>) -> discovery::Adverts {
    let mut folded = discovery::Adverts::default();
    for a in list {
        discovery::fold(&mut folded, discovery::DiscoveryEvent::Resolved(a));
    }
    folded
}

fn preset(name: &str) -> StreamPreset {
    let mut p = StreamPreset::new(name);
    p.id = format!("id-{name}");
    p
}

/// The rows for a store, a catalog, the visible adverts and the hosts the sweep found up.
fn rows_of(
    hosts: Vec<trust::KnownHost>,
    catalog: &PresetsFile,
    list: Vec<discovery::DiscoveredHost>,
    up: &[&str],
    seed: Option<&HostRow>,
) -> Vec<HostRow> {
    build_rows(
        &trust::KnownHosts { hosts },
        catalog,
        &adverts(list),
        |key| up.contains(&key.as_str()),
        seed,
        |_| false,
        true,
    )
}

fn rows(hosts: Vec<trust::KnownHost>, adverts: Vec<discovery::DiscoveredHost>) -> Vec<HostRow> {
    rows_of(hosts, &PresetsFile::default(), adverts, &[], None)
}

/// A pinned record keys on its fingerprint, a placeholder on `addr:port`, and the store's
/// order is the list's order.
#[test]
fn saved_hosts_keep_store_order_and_key_on_the_pin() {
    let r = rows(
        vec![
            saved("Pinned", "10.0.0.2", &fp('a')),
            saved("Typed", "10.0.0.3", ""),
        ],
        vec![],
    );
    let keys: Vec<&str> = r.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys, [fp('a').as_str(), "10.0.0.3:9777"]);
    assert!(r.iter().all(|r| r.saved));
    assert!(r[0].paired && !r[1].paired);
}

/// A live advert wins where it speaks; the record's own value stands where it is silent, and
/// the default port is the last rung.
#[test]
fn an_advert_wins_where_it_speaks_and_the_record_where_it_is_silent() {
    let known = trust::KnownHost {
        mgmt_port: Some(47993),
        os: "linux/arch".into(),
        ..saved("Desk", "10.0.0.2", &fp('a'))
    };
    let speaks = discovery::DiscoveredHost {
        mgmt_port: Some(47991),
        os: "windows".into(),
        ..advert("Desk", "10.0.0.2", &fp('a'))
    };
    let r = rows(vec![known.clone()], vec![speaks]);
    assert_eq!((r[0].mgmt_port, r[0].os.as_str()), (47991, "windows"));

    let silent = advert("Desk", "10.0.0.2", &fp('a'));
    let r = rows(vec![known], vec![silent]);
    assert_eq!((r[0].mgmt_port, r[0].os.as_str()), (47993, "linux/arch"));

    let r = rows(vec![saved("Bare", "10.0.0.4", &fp('b'))], vec![]);
    assert_eq!(r[0].mgmt_port, library::DEFAULT_MGMT_PORT);
}

/// The other OS of a dual-boot box answers at the saved host's address with its own pin. It
/// is a host to add, not the one already saved; the saved host's own advert adds nothing.
#[test]
fn a_second_os_at_one_address_is_discovered_not_covered() {
    let r = rows(
        vec![saved("Windows", "10.0.0.2", &fp('a'))],
        vec![
            advert("Windows", "10.0.0.2", &fp('a')),
            advert("Linux", "10.0.0.2", &fp('b')),
        ],
    );
    assert_eq!(r.len(), 2);
    assert_eq!((r[1].key.as_str(), r[1].saved), (fp('b').as_str(), false));
    assert!(!r[1].paired && r[1].actions.is_empty());
}

/// An advert whose host has moved to a new lease is still the saved host: the pin decides.
#[test]
fn a_saved_host_that_moved_is_not_listed_twice() {
    let r = rows(
        vec![saved("Desk", "10.0.0.2", &fp('a'))],
        vec![advert("Desk", "10.0.0.77", &fp('a'))],
    );
    assert_eq!(r.len(), 1);
}

/// A host that advertises under a second mDNS instance name (a conflict suffix) is still one
/// host key, and one row.
#[test]
fn one_host_under_two_instance_names() {
    let mut svc = service(&LibraryShared::default());
    for name in ["Den", "Den (2)"] {
        let den = discovery::DiscoveredHost {
            fullname: format!("{name}._punktfunk._udp.local."),
            ..advert("Den", "10.0.0.5", &fp('c'))
        };
        svc.on_discovery(discovery::DiscoveryEvent::Resolved(den));
    }
    let r = build_rows(
        &trust::KnownHosts::default(),
        &PresetsFile::default(),
        &svc.discovered,
        |_| false,
        None,
        |_| false,
        true,
    );
    assert_eq!(r.len(), 1);
}

#[test]
fn discovered_hosts_follow_the_saved_ones_sorted_by_name() {
    let r = rows(
        vec![saved("Saved", "10.0.0.2", &fp('a'))],
        vec![
            advert("zeta", "10.0.0.5", &fp('c')),
            advert("Alpha", "10.0.0.6", &fp('d')),
            advert("beta", "10.0.0.7", &fp('e')),
        ],
    );
    let names: Vec<&str> = r.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["Saved", "Alpha", "beta", "zeta"]);
}

/// Presence is the sweep's answer. An advert outlives a host that went to sleep, and a
/// sleeping saved host with a MAC is the one that can be woken.
#[test]
fn presence_comes_from_the_sweep_and_waking_needs_a_mac() {
    let with_mac = trust::KnownHost {
        mac: vec!["aa:bb:cc:dd:ee:ff".into()],
        ..saved("Desk", "10.0.0.2", &fp('a'))
    };
    let no_mac = saved("Den", "10.0.0.3", &fp('b'));
    let catalog = PresetsFile::default();
    let adverts = vec![advert("Desk", "10.0.0.2", &fp('a'))];

    let r = rows_of(
        vec![with_mac.clone(), no_mac.clone()],
        &catalog,
        adverts.clone(),
        &[],
        None,
    );
    assert_eq!((r[0].online, r[0].can_wake), (false, true));
    assert_eq!((r[1].online, r[1].can_wake), (false, false));

    let up = [fp('a')];
    let up: Vec<&str> = up.iter().map(String::as_str).collect();
    let r = rows_of(vec![with_mac, no_mac], &catalog, adverts, &up, None);
    assert_eq!((r[0].online, r[0].can_wake), (true, false));
}

/// A host is neither up nor asleep until a sweep asked it, its pinned card with it. One that is only
/// ever joined, or is this device's own, waits for no answer.
#[test]
fn a_host_that_no_sweep_asked_is_not_said_to_sleep() {
    let row = |key: String| HostRow {
        key,
        addr: "10.0.0.2".into(),
        can_wake: true,
        ..HostRow::default()
    };
    let mut joined = row(fp('c'));
    joined.invite_ended = Some(false);
    let mut own = row(fp('d'));
    own.local = true;
    let mut rows = [
        row(fp('a')),
        row(format!("{}\0couch", fp('a'))),
        joined,
        own,
    ];
    let looks = |rows: &[HostRow]| {
        rows.iter()
            .map(|r| (r.unasked, r.can_wake))
            .collect::<Vec<_>>()
    };
    let mut swept = trust::Presence::default();
    mark_unasked(&mut rows, &swept);
    let (unknown, known) = ((true, false), (false, true));
    assert_eq!(looks(&rows), [unknown, unknown, known, known]);
    swept.note(CardKey::parse(&fp('a')), false);
    rows.iter_mut().for_each(|r| r.can_wake = true);
    mark_unasked(&mut rows, &swept);
    assert_eq!(looks(&rows), [known; 4]);
}

/// The host that answered at loopback as itself is this device's own: its row says so, saved
/// or only advertised, and a sleeping one is never offered a wake from here.
#[test]
fn this_devices_own_host_is_marked_and_never_woken() {
    let asleep = trust::KnownHost {
        mac: vec!["aa:bb:cc:dd:ee:ff".into()],
        ..saved("Desk", "10.0.0.2", &fp('a'))
    };
    let here = fp('a');
    let found = fp('c');
    let r = build_rows(
        &trust::KnownHosts {
            hosts: vec![asleep, saved("Den", "10.0.0.3", &fp('b'))],
        },
        &PresetsFile::default(),
        &adverts(vec![advert("Box", "10.0.0.9", &found)]),
        |_| false,
        None,
        |fp_hex| fp_hex == here || fp_hex == found,
        true,
    );
    assert_eq!(
        r.iter().map(|r| (r.local, r.can_wake)).collect::<Vec<_>>(),
        [(true, false), (false, false), (true, false)]
    );
}

/// A sleeping saved host with a MAC can be woken whatever Auto-wake says, so the menu's Wake
/// stays; with the setting off its row says so, and OK on it dials.
#[test]
fn a_row_says_when_auto_wake_is_off() {
    let asleep = trust::KnownHost {
        mac: vec!["aa:bb:cc:dd:ee:ff".into()],
        ..saved("Desk", "10.0.0.2", &fp('a'))
    };
    let row = |auto_wake| {
        let known = trust::KnownHosts {
            hosts: vec![asleep.clone()],
        };
        let catalog = PresetsFile::default();
        let none = adverts(vec![]);
        build_rows(
            &known,
            &catalog,
            &none,
            |_| false,
            None,
            |_| false,
            auto_wake,
        )
        .remove(0)
    };
    let (on, off) = (row(true), row(false));
    assert_eq!(
        (on.can_wake, on.auto_wake_off, on.wakes_on_ok()),
        (true, false, true)
    );
    assert_eq!(
        (off.can_wake, off.auto_wake_off, off.wakes_on_ok()),
        (true, true, false)
    );
}

/// A host's pinned cards follow it, share its live state under their own key, and drop a
/// preset that is gone or listed twice. The binding shows on the host's own tile only.
#[test]
fn pinned_cards_follow_their_host_and_share_its_state() {
    let (night, day, bound) = (preset("night"), preset("day"), preset("bound"));
    let catalog = PresetsFile {
        presets: vec![night.clone(), day.clone(), bound.clone()],
        ..Default::default()
    };
    let host = trust::KnownHost {
        preset_id: Some(bound.id.clone()),
        pinned_presets: vec![
            night.id.clone(),
            "gone".into(),
            night.id.clone(),
            day.id.clone(),
        ],
        ..saved("Desk", "10.0.0.2", &fp('a'))
    };
    let up = [fp('a')];
    let up: Vec<&str> = up.iter().map(String::as_str).collect();
    let r = rows_of(vec![host], &catalog, vec![], &up, None);

    let keys: Vec<String> = r.iter().map(|r| r.key.clone()).collect();
    assert_eq!(
        keys,
        [
            fp('a'),
            pinned_key(&fp('a'), &night.id),
            pinned_key(&fp('a'), &day.id)
        ]
    );
    assert_eq!(r[0].pin, None);
    assert_eq!(
        r[0].bound_preset.as_ref().map(|p| p.id.as_str()),
        Some("id-bound")
    );
    assert_eq!(r[1].pin.as_ref().map(|p| p.id.as_str()), Some("id-night"));
    assert!(r[1].bound_preset.is_none());
    assert!(r.iter().all(|r| r.online && r.fp_hex == fp('a')));
}

/// A `--browse` target that nothing covers yet stays on the list, up when the sweep says so.
/// A record or an advert at its address takes its place.
#[test]
fn a_seed_stays_until_the_store_or_an_advert_covers_it() {
    let seed = HostRow {
        key: "10.0.0.9:9777".into(),
        addr: "10.0.0.9".into(),
        port: 9777,
        ..Default::default()
    };
    let catalog = PresetsFile::default();
    let r = rows_of(vec![], &catalog, vec![], &["10.0.0.9:9777"], Some(&seed));
    assert_eq!(r.len(), 1);
    assert!(r[0].online);

    let covered = rows_of(
        vec![saved("Typed", "10.0.0.9", "")],
        &catalog,
        vec![],
        &[],
        Some(&seed),
    );
    assert_eq!(covered.len(), 1);
    assert!(covered[0].saved);

    let advertised = rows_of(
        vec![],
        &catalog,
        vec![advert("Desk", "10.0.0.9", &fp('a'))],
        &[],
        Some(&seed),
    );
    assert_eq!(advertised.len(), 1);
    assert!(!advertised[0].saved);
}

/// The rows every client builds from its saved and discovered hosts, from the vector file the
/// Apple and Android producers replay: store order, pins, advert fallbacks, a dual-boot
/// neighbour, Auto-wake off, this device's own host. Each expected row names every field a row
/// builder derives; a field a host's later answer fills is not one.
#[test]
fn the_shared_host_row_vectors_agree() {
    let raw = include_str!("../../../shared/host-row-vectors.json");
    let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
    let cases = file["cases"].as_array().expect("cases");
    assert!(!cases.is_empty());
    let answered = ["running", "resume", "actions", "screens"];
    let row = serde_json::to_value(HostRow::default()).unwrap();
    let derived: std::collections::BTreeSet<&str> = (row.as_object().unwrap().keys())
        .map(String::as_str)
        .filter(|k| !answered.contains(k))
        .collect();
    let text = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap().to_string();
    let texts = |v: &serde_json::Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_string())
            .collect()
    };
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let catalog = PresetsFile {
            presets: texts(&case["presets"])
                .into_iter()
                .map(|id| StreamPreset {
                    id: id.clone(),
                    ..StreamPreset::new(id)
                })
                .collect(),
            ..Default::default()
        };
        let hosts = case["saved"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| trust::KnownHost {
                id: Some(text(h, "id")),
                paired: h["paired"].as_bool().unwrap(),
                mac: texts(&h["mac"]),
                os: text(h, "os"),
                mgmt_port: h["mgmt_port"].as_u64().map(|p| p as u16),
                last_used: h["last_used"].as_u64(),
                pinned_presets: texts(&h["pins"]),
                clipboard_sync: h["clipboard"].as_bool().unwrap(),
                keep_addr: h["keep_addr"].as_bool().unwrap(),
                added_addrs: serde_json::from_value(h["added_addrs"].clone()).unwrap(),
                preset_id: h["preset"].as_str().map(String::from),
                game_presets: serde_json::from_value(h["game_presets"].clone()).unwrap(),
                profile: serde_json::from_value(h["profile"].clone()).unwrap(),
                ..saved(&text(h, "name"), &text(h, "addr"), &text(h, "fp"))
            })
            .collect();
        let found = case["discovered"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| discovery::DiscoveredHost {
                port: d["port"].as_u64().unwrap() as u16,
                mgmt_port: d["mgmt_port"].as_u64().map(|p| p as u16),
                os: text(d, "os"),
                ..advert(&text(d, "name"), &text(d, "addr"), &text(d, "fp"))
            })
            .collect();
        // The vector lists the saved records that answer by id; every advert is up, as it is
        // when the sweep reaches the host it found. The sweep keys its answers by row key.
        let reachable = texts(&case["online"]);
        let key_of = |fp: &str, addr: &str| -> String {
            if fp.is_empty() {
                format!("{addr}:9777")
            } else {
                fp.to_string()
            }
        };
        let mut up: Vec<String> = case["saved"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|h| reachable.contains(&text(h, "id")))
            .map(|h| key_of(&text(h, "fp"), &text(h, "addr")))
            .collect();
        up.extend(
            case["discovered"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| key_of(&text(d, "fp"), &text(d, "addr"))),
        );
        let here = case["here"].as_str();
        let got = build_rows(
            &trust::KnownHosts { hosts },
            &catalog,
            &adverts(found),
            |key| up.iter().any(|u| u == key.as_str()),
            None,
            |fp| here == Some(fp),
            case["auto_wake"].as_bool().unwrap(),
        );

        let want = case["rows"].as_array().unwrap();
        assert_eq!(got.len(), want.len(), "{name} row count");
        for (i, (got, want)) in got.iter().zip(want).enumerate() {
            let at = format!("{name} row {i}");
            let want = want.as_object().unwrap();
            let named: std::collections::BTreeSet<&str> = want.keys().map(String::as_str).collect();
            assert_eq!(named, derived, "{at} names every derived field");
            let got = serde_json::to_value(got).unwrap();
            for (k, w) in want {
                // A preset chip is named by its id.
                let g = match k.as_str() {
                    "pin" | "bound_preset" => got[k].get("id").cloned().unwrap_or_default(),
                    _ => got[k].clone(),
                };
                assert_eq!(&g, w, "{at} {k}");
            }
        }
    }
}

const LOOPBACK: &str = "127.0.0.1";

/// A service over `library`, one console's, with an identity of its own, so its workers dial
/// for real.
fn service(library: &LibraryShared) -> ServiceState {
    let handles = ConsoleHandles {
        library: library.clone(),
        ..ConsoleHandles::new()
    };
    service_of(vec![handles])
}

/// A service over these consoles' handles.
fn service_of(consoles: Vec<ConsoleHandles>) -> ServiceState {
    ServiceState {
        consoles: (consoles.into_iter())
            .map(|h| Console::new(SideId::FIRST, h))
            .collect(),
        joins: Joins::default(),
        bt_asker: 0,
        order_owner: None,
        identity: punktfunk_core::quic::endpoint::generate_identity().expect("identity"),
        seed: None,
        gamepad: GamepadService::pumped(true).0,
        pairing: None,
        discovered: discovery::Adverts::default(),
        swept: Arc::default(),
        heard: Arc::default(),
        probe_inflight: Arc::default(),
        power_asked: Arc::default(),
        power_inflight: Arc::default(),
        last_probe: Some(Instant::now()),
        resweep: Arc::default(),
        rescan: None,
        stores: Stores::default(),
        learn_due: false,
        hidden: Arc::default(),
        updater: super::update::Updater::idle(ConsoleShared::default()),
    }
}

const TITLE: &str = "steam:1";

/// `req`'s shelf, as the shell opens it: one title, which its host reports up.
fn open_shelf(library: &LibraryShared, req: &RequestKey) {
    library.begin_for_test(req);
    let title = LibraryGame {
        id: TITLE.into(),
        title: "One".into(),
        store: "steam".into(),
        launcher: false,
        icon: String::new(),
        platform: None,
        developer: None,
        year: None,
        genres: Vec::new(),
        description: None,
        players: None,
        art: Default::default(),
        age_ratings: Vec::new(),
        stats: None,
        first_seen_unix_ms: None,
        running: false,
        endable: false,
        resumable: false,
        install: None,
        overrides: None,
    };
    library.set_games(req, vec![title]);
    library.set_running(&[library::RunningGame {
        app_id: Some(TITLE.into()),
        title: "One".into(),
        state: "running".into(),
        awaiting_window: false,
        session_id: None,
        endable: false,
        plane: String::new(),
        outcome: None,
    }]);
}

/// What a test compares: the phase, and each title's Resume badge.
fn shelf(library: &LibraryShared) -> (LibraryPhase, Vec<(String, bool)>) {
    let (phase, games) = library.shelf_for_test();
    (
        phase,
        games.into_iter().map(|g| (g.id, g.running)).collect(),
    )
}

/// Close each connection the worker opens until it ends: every request fails, as against a
/// host that dropped off the network.
fn hang_up(host: TcpListener, worker: Worker) {
    let worker = worker.expect("the worker starts");
    host.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !worker.is_finished() {
        assert!(Instant::now() < deadline, "the worker never gave up");
        match host.accept() {
            Ok((conn, _)) => drop(conn),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    worker.join().unwrap();
}

/// Starts one worker against host A: the service, A's management port, A's fetch.
type Start = fn(&ServiceState, &ConsoleHandles, u16, &RequestKey) -> Worker;

/// Whether the worker `start` spawns writes the shelf once host A fails to answer. The player
/// is on A's shelf when it starts; with `moved` they open B's, the same title up, before A
/// gives up.
fn writes_shelf(moved: bool, start: Start) -> bool {
    let library = LibraryShared::default();
    let svc = service(&library);
    let a = RequestKey {
        host: fp('a'),
        epoch: 1,
    };
    open_shelf(&library, &a);
    // Listening, so the worker connects and waits for a handshake until `hang_up`.
    let host = TcpListener::bind((LOOPBACK, 0)).unwrap();
    let port = host.local_addr().unwrap().port();
    let to = svc.consoles[0].handles.clone();
    let worker = start(&svc, &to, port, &a);
    if moved {
        let b = RequestKey {
            host: fp('b'),
            epoch: 2,
        };
        open_shelf(&library, &b);
    }
    let before = shelf(&library);
    hang_up(host, worker);
    shelf(&library) != before
}

/// The worker writes the shelf it was started for, and nothing once the player opened another.
fn lands_only_on_its_own_shelf(start: Start) {
    assert!(
        writes_shelf(false, start),
        "its own shelf kept its old state"
    );
    assert!(
        !writes_shelf(true, start),
        "another host's shelf took its answer"
    );
}

/// A `/status` read writes the badges of the shelf it was asked for, and nothing once the
/// player has opened another host's.
#[test]
fn a_running_refresh_a_newer_fetch_outlived_writes_nothing() {
    lands_only_on_its_own_shelf(|svc, to, port, _| {
        svc.refresh_running(to, LOOPBACK.into(), port, fp('a'))
    });
}

/// The re-read after ending a game, likewise.
#[test]
fn an_end_game_a_newer_fetch_outlived_writes_nothing() {
    lands_only_on_its_own_shelf(|svc, to, port, _| {
        svc.end_game(
            to,
            LOOPBACK.into(),
            port,
            (fp('a'), None),
            TITLE.into(),
            "One".into(),
        )
    });
}

/// The re-read after an install change, likewise.
#[test]
fn an_install_change_a_newer_fetch_outlived_writes_nothing() {
    lands_only_on_its_own_shelf(|svc, to, port, _| {
        svc.change_install(
            to,
            LOOPBACK.into(),
            port,
            fp('a'),
            TITLE.into(),
            "One".into(),
            library::InstallAction::Install,
        )
    });
}

/// A library fetch that fails shows its error on its own shelf, and leaves another host's
/// alone.
#[test]
fn a_library_fetch_a_newer_fetch_outlived_writes_nothing() {
    lands_only_on_its_own_shelf(|svc, to, port, a| {
        spawn_fetch(
            to.library.clone(),
            LOOPBACK.into(),
            (0, port),
            svc.identity.clone(),
            (fp('a'), None),
            Vec::new(),
            a.clone(),
        )
    });
}

/// A shelf this device is not paired for offers no Retry: the host refuses the same ask again.
#[test]
fn an_unpaired_shelf_offers_no_retry() {
    let library = LibraryShared::default();
    let svc = service(&library);
    let req = RequestKey {
        host: "10.0.0.3:9777".into(),
        epoch: 1,
    };
    library.begin_for_test(&req);
    // With no pin and no stream port nothing is dialled.
    let worker = spawn_fetch(
        library.clone(),
        LOOPBACK.into(),
        (0, 9),
        svc.identity.clone(),
        (String::new(), None),
        Vec::new(),
        req,
    );
    worker.expect("the worker starts").join().unwrap();
    let LibraryPhase::Error { can_retry, .. } = library.shelf_for_test().0 else {
        panic!("the shelf shows no error");
    };
    assert!(!can_retry);
}

/// A preset catalog this device can't read stays as it is: a save and a delete are refused, and
/// the console says so.
#[cfg(unix)]
#[test]
fn an_unreadable_catalog_refuses_a_preset_edit() {
    let test = "console::tests::an_unreadable_catalog_refuses_a_preset_edit";
    common::in_scratch_home(test, "PF_SESSION_PRESETS_TEST_HOME", |home| {
        let catalog = home.join("config/client-presets.json");
        // A link to itself can't be read by any user, root included.
        std::os::unix::fs::symlink(&catalog, &catalog).unwrap();
        let mut svc = service(&LibraryShared::default());
        let save = ConsoleCmd::SavePreset {
            id: "p1".into(),
            name: "Couch".into(),
            overrides: serde_json::json!({}),
        };
        for edit in [save, ConsoleCmd::DeletePreset { id: "p1".into() }] {
            svc.handle(0, edit);
            assert_eq!(std::fs::read_link(&catalog).ok(), Some(catalog.clone()));
            let why = PresetsFile::update(|_| ()).unwrap_err();
            let said = pf_l10n::client::error_save_failed(format!("{why:#}"));
            assert_eq!(notice(&svc.consoles[0].handles), serde_json::json!(said));
        }
    });
}

/// The notice the console shows next; reading it takes it.
#[cfg(unix)]
fn notice(handles: &ConsoleHandles) -> serde_json::Value {
    slot(handles, "notice")
}

/// What the console's take-once slot `name` holds; reading it takes it, and every other's.
#[cfg(unix)]
fn slot(handles: &ConsoleHandles, name: &str) -> serde_json::Value {
    let model = pf_console_ui::SnapshotStore::new(Default::default(), Vec::new());
    let slots = pf_console_ui::bridge::slots_for_test(handles, &model, "", "");
    serde_json::from_str(&slots[name]).unwrap()
}

/// Only the host knows which name it lists this device under, so no dial shows a code before the
/// host reports one: a launch, a launch of a host known by its invite, or a request for access.
#[cfg(unix)]
#[test]
fn no_dial_shows_a_code_the_host_did_not_report() {
    let test = "console::tests::no_dial_shows_a_code_the_host_did_not_report";
    common::in_scratch_home(test, "PF_SESSION_CODE_TEST_HOME", |_| {
        let pq = [0xb1; 32];
        let joined = trust::KnownHost {
            invite: Some(Box::new(trust::HostInvite {
                server: "a.example".into(),
                code: [7; 20],
                pq,
                rejoin: Some([1; 16]),
                ended: false,
            })),
            ..saved("Friend", "127.0.0.1", &format!("pq:{}", trust::hex(&pq)))
        };
        let plain = saved("Desk", "127.0.0.1", &fp('a'));
        let rows = [&joined, &plain].map(|h| h.fp_hex.clone());
        trust::KnownHosts::update(|known| known.hosts = vec![joined, plain]).unwrap();

        let handles = ConsoleHandles::new();
        let mut svc = service_of(vec![handles.clone()]);
        let launcher = Launcher {
            identity: svc.identity.clone(),
            all_screens: false,
            consoles: std::rc::Rc::new(std::cell::RefCell::new(vec![(
                SideId::FIRST,
                handles.console.clone(),
            )])),
        };
        let launch = |fp_hex: &str| {
            let action = OverlayAction::Launch {
                addr: "127.0.0.1".into(),
                port: 1,
                fp_hex: fp_hex.into(),
                launch: None,
                title: String::new(),
                preset: None,
                profile: None,
                take_over: false,
            };
            let mode = punktfunk_core::config::Mode {
                width: 1920,
                height: 1080,
                refresh_hz: 60,
                refresh_mhz: 0,
            };
            let (pads, soft) = (GamepadService::pumped(true).0, Arc::default());
            match launcher.act(SideId::FIRST, action, &pads, mode, None, soft, None) {
                ActionOutcome::Start(params) => params.join.is_some(),
                _ => panic!("the launch started nothing"),
            }
        };
        let none = serde_json::Value::Null;
        assert!(launch(&rows[0]));
        assert_eq!(slot(&handles, "device_code"), none);
        assert!(!launch(&rows[1]));
        assert_eq!(slot(&handles, "device_code"), none);
        let ask = ConsoleCmd::RequestAccess {
            addr: "127.0.0.1".into(),
            port: 1,
            fp_hex: fp('c'),
            device_name: "Test".into(),
            req: RequestKey {
                host: fp('c'),
                epoch: 1,
            },
        };
        svc.handle(0, ask);
        assert_eq!(slot(&handles, "device_code"), none);
    });
}

/// A `CancelPair` sets the withdraw flag of the pairing sent under its key, and no other's.
#[test]
fn a_cancel_withdraws_only_its_own_pairing() {
    let library = LibraryShared::default();
    let mut svc = service(&library);
    let at = |epoch| RequestKey {
        host: fp('a'),
        epoch,
    };
    let (withdrawn, heard) = std::sync::mpsc::channel();
    svc.run_pairing(0, at(1), trust::access_error_message, move |_, cancel| {
        while !cancel.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        withdrawn.send(()).unwrap();
        Err(punktfunk_core::PunktfunkError::Timeout)
    });
    svc.handle(0, ConsoleCmd::CancelPair { req: at(2) });
    let wait = Duration::from_millis(200);
    assert!(
        heard.recv_timeout(wait).is_err(),
        "another request's cancel"
    );
    svc.handle(0, ConsoleCmd::CancelPair { req: at(1) });
    let wait = Duration::from_secs(10);
    heard
        .recv_timeout(wait)
        .expect("its own cancel withdraws it");
}

/// Where the console opens: an explicit target opens its library when paired and Home seeded
/// into the list when not; a bare launch follows the start policy, which labels and seeds
/// nothing; the fake-library hook makes any target paired and, bare, opens the demo host.
#[test]
fn the_console_opens_where_the_target_or_the_policy_says() {
    let known = trust::KnownHosts {
        hosts: vec![
            saved("Desk", "10.0.0.2", &fp('a')),
            saved("Spare", "10.0.0.3", ""),
        ],
    };
    let policy = |start_in: &str| {
        let start_in = start_in.to_string();
        move || trust::Settings {
            start_in,
            ..Default::default()
        }
    };
    let e = console_entry(Some("10.0.0.2"), &known, false, policy("hosts"));
    assert!(matches!(e.entry, ConsoleEntry::Library(ref r) if r.name == "Desk" && r.paired));
    assert_eq!(e.label.as_deref(), Some("Desk"));
    assert!(e.seed.is_none(), "a saved host needs no seed");
    let e = console_entry(Some("10.0.0.3"), &known, false, policy("hosts"));
    assert!(matches!(e.entry, ConsoleEntry::Home));
    assert_eq!(e.label.as_deref(), Some("Spare"));
    assert!(e.seed.is_none());
    let e = console_entry(Some("10.0.0.9:9778"), &known, false, policy("hosts"));
    assert!(matches!(e.entry, ConsoleEntry::Home));
    assert_eq!(e.label.as_deref(), Some("10.0.0.9"));
    let seed = e.seed.expect("an unknown target is seeded");
    assert_eq!(
        (seed.addr.as_str(), seed.port, seed.paired, seed.saved),
        ("10.0.0.9", 9778, false, false)
    );
    let e = console_entry(Some("10.0.0.9"), &known, true, policy("hosts"));
    assert!(matches!(e.entry, ConsoleEntry::Library(ref r) if r.paired && !r.saved));
    assert!(
        e.seed.is_some_and(|r| r.paired),
        "the seed carries the fake pairing"
    );
    let e = console_entry(None, &known, true, policy("hosts"));
    assert!(matches!(e.entry, ConsoleEntry::Library(ref r) if r.name == "Demo Host"));
    assert!(e.label.is_none() && e.seed.is_none());
    let e = console_entry(None, &known, false, policy("hosts"));
    assert!(matches!(e.entry, ConsoleEntry::Home));
    let e = console_entry(None, &known, false, policy("library"));
    assert!(matches!(e.entry, ConsoleEntry::Library(ref r) if r.name == "Desk"));
    let e = console_entry(None, &known, false, policy("stream"));
    assert!(matches!(e.entry, ConsoleEntry::Stream(ref r) if r.name == "Desk"));
    assert!(e.label.is_none() && e.seed.is_none());
}

/// A woken host's online status reaches the shell one pass after it came: that pass publishes
/// rows carrying the address the host answered at, and the shell dials the row it names.
#[test]
fn a_woken_status_follows_the_rows_that_carry_its_address() {
    let mut slot = WokenSlot::default();
    let online = WakeStatus {
        req: RequestKey {
            host: fp('a'),
            epoch: 1,
        },
        key: fp('a'),
        name: "Desk".into(),
        seconds: 12,
        timed_out: false,
        online: true,
        then_connect: true,
    };
    assert_eq!(slot.pass(), (None, false));
    *slot.from_wake.lock().unwrap() = Some(online.clone());
    assert_eq!(slot.pass(), (None, true), "the rows go out first");
    assert_eq!(
        slot.pass(),
        (Some(online), false),
        "the status a pass later"
    );
    assert_eq!(slot.pass(), (None, false));
}

/// The shell's titles keep what the host set for each, so the hold and the settings rows
/// can say so.
#[test]
fn the_shell_model_keeps_a_titles_overrides() {
    let games: Vec<library::GameEntry> = serde_json::from_str(
        r#"[{"id":"steam:570","store":"steam","title":"Dota 2","overrides":{"lines":1080}},
            {"id":"steam:70","store":"steam","title":"Half-Life"}]"#,
    )
    .unwrap();
    let model = to_model(&games);
    assert_eq!(
        model[0].overrides.as_ref().and_then(|o| o.lines),
        Some(1080)
    );
    assert!(model[1].overrides.is_none());
}

/// The input test hears Xbox names, a paddle by its drawn name, and a trigger past half as held.
#[test]
fn a_pad_reading_names_what_the_input_test_draws() {
    let r = PadReading {
        buttons: wire::BTN_B | wire::BTN_BACK | wire::BTN_PADDLE2,
        axes: [0.0, -1.0, 0.0, 0.0, 0.8, 0.3],
        leave: true,
        ..PadReading::default()
    };
    let s = pad_test_state(r);
    assert!(s.leave, "the hold that ends the test");
    assert_eq!(s.held, ["B", "Back", "L4", "LT"]);
    assert_eq!(s.axes[1], ("LY".to_string(), -1.0));
    assert_eq!(s.axes[5], ("RT".to_string(), 0.3));
    assert_eq!(s.axes.len(), 6, "no finger, no pad axes");
}

/// A Steam Controller 2's trackpads: both clicks by their drawn names, a finger as its pad's
/// axes, and an untouched pad sends none.
#[test]
fn a_two_pad_reading_names_both_trackpads() {
    let r = PadReading {
        buttons: wire::BTN_TOUCHPAD,
        left_pad: true,
        fingers: [None, Some((-0.5, 0.25))],
        ..PadReading::default()
    };
    let s = pad_test_state(r);
    assert_eq!(s.held, ["Touchpad", "LPad"]);
    assert_eq!(
        s.axes[6..],
        [("LPadX".to_string(), -0.5), ("LPadY".to_string(), 0.25)]
    );
}

/// A seed row the service lists without a store: a host typed in, with no MAC to wake it by.
fn typed_seed() -> HostRow {
    seed_row(None, "10.0.0.9", 9777)
}

/// Two consoles in one process: a wake and a pairing answer the console that asked, a cancel
/// reaches only its own console's, and neither console sees the other's.
#[test]
fn each_console_gets_its_own_wake_and_pairing() {
    let a = ConsoleHandles::new();
    let b = a.another();
    let mut svc = service_of(vec![a.clone(), b.clone()]);
    svc.seed = Some(typed_seed());

    // B wakes the typed host, which has no MAC: the service ends B's card at once.
    // No shell raised a card here: epoch 0 is a wake that lands without one.
    let key = typed_seed().key;
    let woke = RequestKey {
        host: key.clone(),
        epoch: 0,
    };
    let wake = ConsoleCmd::Wake {
        key,
        then_connect: false,
        req: woke,
    };
    svc.handle(1, wake);
    assert!(
        b.console.wake().is_some_and(|w| w.timed_out),
        "B's card ends"
    );
    assert_eq!(a.console.wake(), None, "A never woke");

    // A pairs: B's phase stays idle while A's ceremony runs and fails.
    let req = RequestKey {
        host: "10.0.0.9:9777".into(),
        epoch: 7,
    };
    svc.run_pairing(0, req.clone(), trust::pair_error_message, |_, _| {
        Err(punktfunk_core::PunktfunkError::Timeout)
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !matches!(a.console.pair().phase, PairPhase::Failed(_)) {
        assert!(Instant::now() < deadline, "A's pairing never ended");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(a.console.pair().req, req);
    assert_eq!(b.console.pair(), PairStatus::default(), "B never paired");

    // A cancel names its console's own pairing and wake, never the other's.
    let flag = Arc::new(AtomicBool::new(false));
    svc.consoles[0].pair_cancel = Some((req.clone(), flag.clone()));
    svc.handle(1, ConsoleCmd::CancelPair { req: req.clone() });
    assert!(
        !flag.load(Ordering::SeqCst),
        "B's cancel withdrew A's pairing"
    );
    svc.handle(0, ConsoleCmd::CancelPair { req });
    assert!(flag.load(Ordering::SeqCst));
    let flag = Arc::new(AtomicBool::new(false));
    svc.consoles[1].wake_cancel = Some(flag.clone());
    svc.handle(0, ConsoleCmd::CancelWake);
    assert!(!flag.load(Ordering::SeqCst), "A's cancel ended B's wake");
    svc.handle(1, ConsoleCmd::CancelWake);
    assert!(flag.load(Ordering::SeqCst));
}

/// A side's console joins the service and leaves with its side: its wake ends with it, and
/// the index of the console Bluetooth answers stays on a console that is still there.
#[test]
fn a_side_console_joins_and_leaves() {
    use pf_client_core::sides::{Sides, Who};
    let a = ConsoleHandles::new();
    let mut svc = service_of(vec![a.clone()]);
    let side = Sides::new(2).open(Who::Keyboard).expect("a second side");
    svc.joins.lock().unwrap().push((side, Some(a.another())));
    svc.take_joins();
    assert_eq!(svc.consoles.len(), 2);
    let flag = Arc::new(AtomicBool::new(false));
    svc.consoles[1].wake_cancel = Some(flag.clone());
    svc.bt_asker = 1;
    svc.joins.lock().unwrap().push((side, None));
    svc.take_joins();
    assert_eq!(svc.consoles.len(), 1);
    assert!(
        flag.load(Ordering::SeqCst),
        "the wake ends with its console"
    );
    assert_eq!(svc.bt_asker, 0);
    svc.joins.lock().unwrap().push((SideId::FIRST, None));
    svc.take_joins();
    assert_eq!(svc.consoles.len(), 1, "the last console stays");
}

/// Each console that runs the input test has a test of its own: its side, the controller it
/// names, and its readings, which reach no other console.
#[test]
fn the_input_test_reads_to_the_console_that_runs_it() {
    use pf_client_core::sides::{Sides, Who};
    let (a, b) = (SideId::FIRST, Sides::new(2).open(Who::Keyboard).unwrap());
    let mut consoles = vec![
        Console::new(a, ConsoleHandles::new()),
        Console::new(b, ConsoleHandles::new()),
    ];
    assert!(pad_tests(&consoles).is_empty(), "no console tests: off");
    consoles[1].pad_test = Some(Some(7));
    let tests = pad_tests(&consoles);
    assert_eq!(tests.len(), 1);
    assert_eq!((tests[0].side, tests[0].pad), (b, Some(7)));
    (tests[0].sink)(PadReading::default());
    assert!(consoles[1].handles.console.take_pad_test().is_some());
    assert_eq!(consoles[0].handles.console.take_pad_test(), None);
}

/// The host list sleeps only while every console streams: a console still on its list keeps
/// it alive.
#[test]
fn the_hosts_sleep_only_while_every_console_streams() {
    use pf_client_core::console::SessionPhase;
    let a = ConsoleHandles::new();
    let b = a.another();
    let svc = service_of(vec![a.clone(), b.clone()]);
    let console = |handles: &ConsoleHandles| {
        let mut opts = ConsoleOptions::desktop("deck".into(), false);
        let store = pf_console_ui::SnapshotStore::new(trust::Settings::default(), Vec::new());
        opts.store = Some(Arc::new(store));
        pf_console_ui::Console::new(opts, ConsoleEntry::Home, handles).expect("console")
    };
    let (mut on_a, mut on_b) = (console(&a), console(&b));
    assert!(!svc.hosts_asleep());
    on_a.session_phase(SessionPhase::Streaming);
    assert!(!svc.hosts_asleep(), "B's list is on screen");
    on_b.session_phase(SessionPhase::Streaming);
    assert!(svc.hosts_asleep());
}

/// Change order acts on everyone: any console's OK or Back ends a running one, another
/// console's start waits until it ends, and an OK or Back with none running goes nowhere.
#[test]
fn change_order_ends_from_any_console() {
    use pf_client_core::sides::{Sides, Who};
    let (a, b) = (SideId::FIRST, Sides::new(2).open(Who::Keyboard).unwrap());
    let rows = [
        (None, a, "order_start", Some(a), true),
        (Some(a), b, "order_start", Some(a), false),
        (Some(a), b, "order_back", None, true),
        (Some(a), b, "order_done", None, true),
        (Some(a), a, "order_done", None, true),
        (Some(a), a, "order_back", None, true),
        (None, b, "order_back", None, false),
        (Some(a), b, "identify", Some(a), true),
    ];
    for (owner, side, action, want, passes) in rows {
        assert_eq!(
            order_owner(owner, side, action),
            (want, passes),
            "{action} from {side:?} with owner {owner:?}"
        );
    }
}

/// A side that closes while the Change order it started runs ends it; another side that
/// closes does not.
#[test]
fn a_closed_side_ends_the_change_order_it_started() {
    use pf_client_core::sides::{Sides, Who};
    let a = ConsoleHandles::new();
    let mut svc = service_of(vec![a.clone()]);
    let mut sides = Sides::new(3);
    let (b, c) = (sides.open(Who::Keyboard), sides.open(Who::Keyboard));
    let (b, c) = (b.expect("a second side"), c.expect("a third side"));
    svc.joins.lock().unwrap().push((b, Some(a.another())));
    svc.joins.lock().unwrap().push((c, Some(a.another())));
    svc.take_joins();
    let order = |action: &str| ConsoleCmd::PadAction {
        action: action.into(),
        pad_key: String::new(),
        pad: String::new(),
        to: None,
    };
    svc.handle(1, order("order_start"));
    assert_eq!(svc.order_owner, Some(b));
    svc.joins.lock().unwrap().push((c, None));
    svc.take_joins();
    assert_eq!(svc.order_owner, Some(b), "C's close ended B's order");
    svc.joins.lock().unwrap().push((b, None));
    svc.take_joins();
    assert_eq!(
        svc.order_owner, None,
        "the closed side still owns the order"
    );
}

/// An install waits while any open side streams: a second side's stream counts, and a closed
/// side's stream does not.
#[test]
fn an_install_waits_for_every_open_sides_stream() {
    use pf_client_core::console::SessionPhase;
    use pf_client_core::sides::{Sides, Who};
    let a = ConsoleHandles::new();
    let b = a.another();
    let mut svc = service_of(vec![a.clone()]);
    let side = Sides::new(2).open(Who::Keyboard).expect("a second side");
    svc.joins.lock().unwrap().push((side, Some(b.clone())));
    svc.take_joins();
    let mut opts = ConsoleOptions::desktop("deck".into(), false);
    let store = pf_console_ui::SnapshotStore::new(trust::Settings::default(), Vec::new());
    opts.store = Some(Arc::new(store));
    let mut on_b = pf_console_ui::Console::new(opts, ConsoleEntry::Home, &b).expect("console");
    on_b.session_phase(SessionPhase::Streaming);
    let streams = svc.any_streams();
    svc.updater.tick(streams);
    assert!(svc.updater.streaming.load(Ordering::SeqCst), "B's stream");
    svc.joins.lock().unwrap().push((side, None));
    svc.take_joins();
    let streams = svc.any_streams();
    svc.updater.tick(streams);
    assert!(
        !svc.updater.streaming.load(Ordering::SeqCst),
        "B's side closed"
    );
}

/// A failed pair's notice goes to the console that pressed pair: another console's search
/// renewing does not take it.
#[test]
fn a_pairs_notice_stays_with_the_console_that_pressed_it() {
    let a = ConsoleHandles::new();
    let mut svc = service_of(vec![a.clone(), a.another()]);
    svc.pairing = Some(crate::pairing::Pairing::start());
    let pad = |action: &str, pad: &str| ConsoleCmd::PadAction {
        action: action.into(),
        pad_key: String::new(),
        pad: pad.into(),
        to: None,
    };
    svc.handle(1, pad("pair", "token"));
    svc.handle(0, pad("scan", ""));
    assert_eq!(svc.bt_asker, 1, "A's search took B's notice");
}
