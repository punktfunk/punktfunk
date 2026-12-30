//! The service as the shell drives it: a command on the bus, a tick, then the document, the
//! rows and the shelf. No test reaches the network: a sweep never starts on its own, and a
//! worker's answer is handed to the channel the tick drains.
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pf_client_core::display_targets::{DisplayTarget, Targets};
use pf_client_core::library::GameOverrides;
use pf_client_core::trust::{hex, Answered, HostEdit};
use pf_console_ui::{ConsoleCmd, ConsoleHandles, LibraryGame, LibraryPhase, PairPhase, RequestKey};
use punktfunk_core::client::{PairedHost, PqPin};

use super::workers::{sweep, PairOutcome, SweepTarget, Swept};
use super::{Browse, Client, Service};
use crate::core::model::{GameEntry, KnownHost, Persisted, DESKTOP_PIN_ID};
use crate::services::discovery::DiscoveredHost;
use crate::services::library::{GamesLoaded, LibraryError};
use crate::services::power::PowerRights;
use crate::services::store::console::ConsoleStore;
use crate::services::store::shared::known_host_key;
use crate::services::store::StateWriter;

mod requests;
mod wake;

const PIN: [u8; 32] = [0xab; 32];
const OTHER: [u8; 32] = [0x22; 32];

/// What a scripted browse hears next, and how often it was asked to start over.
#[derive(Default)]
struct Air {
    adverts: Vec<DiscoveredHost>,
    settled: Option<Instant>,
    rescans: u32,
}

struct Scripted(Rc<RefCell<Air>>);

impl Browse for Scripted {
    fn poll(&mut self) -> Vec<DiscoveredHost> {
        std::mem::take(&mut self.0.borrow_mut().adverts)
    }
    /// The crate's rule, and once a round has settled, an advert it did not hear is gone.
    fn hear(
        &self,
        heard: &mut Vec<(DiscoveredHost, Instant)>,
        arrived: Vec<DiscoveredHost>,
        now: Instant,
    ) -> bool {
        let changed = crate::services::discovery::hear(heard, arrived, now);
        let Some(since) = self.0.borrow().settled else {
            return changed;
        };
        let before = heard.len();
        heard.retain(|(_, at)| *at >= since);
        changed | (heard.len() != before)
    }
    fn rescan(&mut self) {
        self.0.borrow_mut().rescans += 1;
    }
}

/// A service over `state`, with its sweep held open: [`Run::sweep`] hands in its answers.
struct Run {
    service: Service,
    handles: ConsoleHandles,
    air: Rc<RefCell<Air>>,
    sweep: Sender<Swept>,
}

impl Run {
    fn new(state: Persisted) -> Run {
        let handles = ConsoleHandles::new();
        let writer = Arc::new(StateWriter::spawn(state.clone()));
        let store = Arc::new(ConsoleStore::new(state, writer));
        let air = Rc::new(RefCell::new(Air::default()));
        let client = Client {
            device_name: "PlayStation 5".into(),
            build: "punktfunk-test".into(),
            notices: &[],
            video_caps: 0,
            browse: Some(Box::new(Scripted(air.clone()))),
        };
        let identity = (String::new(), String::new());
        let mut service = Service::new(handles.clone(), store, identity, client);
        let (sweep, rx) = channel();
        service.sweep = Some(rx);
        Run {
            service,
            handles,
            air,
            sweep,
        }
    }

    /// Sends `cmd` as the shell does, and serves it.
    fn send(&mut self, cmd: ConsoleCmd) {
        self.handles.bus.send(cmd);
        self.service.tick();
    }

    /// Takes in what the background answered, as the next service tick does.
    fn serve(&mut self) {
        self.service.last_tick = None;
        self.service.tick();
    }

    /// Serves the console until `done` holds.
    fn until(&mut self, what: &str, done: impl Fn(&Run) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            self.serve();
            if done(self) {
                return;
            }
            assert!(Instant::now() < end, "{what} did not come");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Starts a pairing with `addr` under request `epoch`, whose host answers once the sender
    /// it returns does.
    fn pair_with(&mut self, addr: &str, epoch: u64) -> Sender<PairedHost> {
        let req = RequestKey {
            host: addr.into(),
            epoch,
        };
        let (answer, answered) = channel();
        let ask = move |_: &str, _: u16, _: &(String, String)| Ok(answered.recv().unwrap());
        let wording = pf_client_core::trust::pair_error_message;
        self.service
            .start_pair(addr.into(), 9777, req, wording, ask);
        answer
    }

    fn doc(&self) -> Persisted {
        self.service.store.snapshot()
    }

    /// Serves the library the host at 192.0.2.7 named `pin` answered, to a shelf waiting on it.
    fn load_library(&mut self, pin: [u8; 32], result: Result<Vec<GameEntry>, LibraryError>) {
        let req = RequestKey {
            host: hex(&pin),
            epoch: 1,
        };
        self.handles.library.begin_for_test(&req);
        let (tx, rx) = channel();
        self.service.games = Some((req, rx));
        let loaded = GamesLoaded {
            host: "192.0.2.7".into(),
            port: 9777,
            mgmt_port: 47990,
            identity: (String::new(), String::new()),
            fingerprint: Some(pin),
            result,
        };
        tx.send(loaded).unwrap();
        self.serve();
    }
}

fn paired(name: &str, addr: &str, pin: [u8; 32]) -> KnownHost {
    let mut h = KnownHost::default();
    (h.name, h.addr, h.port) = (name.into(), addr.into(), 9777);
    h.set_fingerprint(pin);
    h
}

fn hosts(known_hosts: Vec<KnownHost>) -> Persisted {
    Persisted {
        known_hosts,
        ..Persisted::default()
    }
}

fn advert(addr: &str, fp_hex: &str) -> DiscoveredHost {
    DiscoveredHost {
        key: String::new(),
        fullname: String::new(),
        name: "Desk".into(),
        addr: addr.into(),
        port: 9777,
        fp_hex: fp_hex.into(),
        pq_hex: String::new(),
        pair: String::new(),
        mgmt_port: None,
        mac: Vec::new(),
        os: String::new(),
        wire: Vec::new(),
    }
}

/// A finished pairing saves the host under the pin it answered with, keeps the post-quantum
/// pin it returned, and gives a new host its Desktop card. Unpairing drops both pins and keeps
/// the card, and an unpaired host is no default.
#[test]
fn a_pairing_saves_the_host_under_the_pin_it_answered_with() {
    let mut run = Run::new(Persisted::default());
    let pq = PqPin::Pending([0xcd; 32]);
    let outcome = PairOutcome {
        req: RequestKey::default(),
        name: "Desk".into(),
        addr: "192.0.2.7".into(),
        port: 9777,
        mgmt_port: Some(47990),
        mac: vec!["aa:bb:cc:dd:ee:ff".into()],
        os: "linux".into(),
        result: Ok(PairedHost {
            host: PIN,
            pq: Some(pq),
        }),
    };
    run.service.pairings.0.lock().unwrap().push(outcome);
    run.serve();
    let doc = run.doc();
    let [host] = doc.known_hosts.as_slice() else {
        panic!("one host saved");
    };
    assert_eq!((host.fingerprint(), host.pq()), (Some(PIN), Some(pq)));
    assert_eq!((host.name.as_str(), host.mgmt_port), ("Desk", Some(47990)));
    assert!(host.game_profile(DESKTOP_PIN_ID).is_some());

    run.service.store.edit(|s| {
        s.settings.default_host = s.known_hosts[0].id.clone();
        s.settings.default_host.is_some()
    });
    run.send(ConsoleCmd::UnpairHost { key: hex(&PIN) });
    let doc = run.doc();
    assert!(!doc.known_hosts[0].is_paired());
    assert_eq!(doc.settings.default_host, None);
}

/// Two pairings run at once when the player leaves the first and pairs another host. Each is
/// saved whichever answers last, and the shell keeps the phase of the newer one.
#[test]
fn a_pairing_that_answers_after_a_newer_one_is_saved() {
    let host = |host| PairedHost { host, pq: None };
    let mut run = Run::new(Persisted::default());
    let first = run.pair_with("192.0.2.7", 1);
    let second = run.pair_with("192.0.2.8", 2);
    second.send(host(OTHER)).unwrap();
    run.until("the second host", |run| run.doc().known_hosts.len() == 1);
    first.send(host(PIN)).unwrap();
    run.until("the first host", |run| run.doc().known_hosts.len() == 2);
    let shown = run.handles.console.pair();
    assert_eq!(shown.req.epoch, 2);
    assert_eq!(shown.phase, PairPhase::Paired { key: hex(&OTHER) });
}

/// A stream ends the menu a pairing started in. The next menu saves what the pairing answered.
#[test]
fn a_pairing_that_answers_during_a_stream_is_saved_by_the_next_menu() {
    let mut menu = Run::new(Persisted::default());
    let answer = menu.pair_with("192.0.2.7", 1);
    let pairings = menu.service.pairings.clone();
    drop(menu);
    answer
        .send(PairedHost {
            host: PIN,
            pq: None,
        })
        .unwrap();
    let mut menu = Run::new(Persisted::default());
    menu.service.pairings = pairings;
    menu.until("the host", |run| run.doc().known_hosts.len() == 1);
}

/// The card's edits change the record in place: a rename and a new address keep the pin, and
/// an added address joins the card. Forgetting the host clears every pointer to it.
#[test]
fn card_edits_keep_the_record_until_it_is_forgotten() {
    let mut desk = paired("Desk", "192.0.2.7", PIN);
    desk.id = Some("desk".into());
    let mut doc = hosts(vec![desk]);
    doc.settings.default_host = Some("desk".into());
    doc.selected_host = Some(("192.0.2.9".into(), 9800));
    doc.last_host_key = Some(hex(&PIN));
    let mut run = Run::new(doc);
    let key = hex(&PIN);
    run.send(ConsoleCmd::UpdateHost {
        key: key.clone(),
        name: "Study".into(),
        addr: "192.0.2.9:9800".into(),
        port: 9777,
    });
    run.send(ConsoleCmd::AddHostAddress {
        key: key.clone(),
        addr: "10.0.0.9".into(),
        port: Some(9777),
    });
    let doc = run.doc();
    let h = &doc.known_hosts[0];
    assert_eq!(
        (h.name.as_str(), h.addr.as_str(), h.port),
        ("Study", "192.0.2.9", 9800)
    );
    assert_eq!(h.fingerprint(), Some(PIN));
    assert!(h.added_addrs.iter().any(|a| a.addr == "10.0.0.9"));

    run.send(ConsoleCmd::ForgetHost { key });
    let doc = run.doc();
    assert!(doc.known_hosts.is_empty());
    assert_eq!(doc.settings.default_host, None);
    assert_eq!((doc.selected_host, doc.last_host_key), (None, None));
}

/// An address that a person typed is a saved host though nobody answers there, so it can be removed.
#[test]
fn a_typed_host_is_saved_though_nobody_answers() {
    let mut run = Run::new(Persisted::default());
    let edit = HostEdit::typed(String::new(), "192.0.2.9".into(), 9777);
    run.service.typed_tx.send((edit, None)).unwrap();
    run.serve();
    let rows = run.service.rows();
    assert!(matches!(rows.as_slice(), [h] if h.saved && !h.paired && !h.online));
    run.send(ConsoleCmd::ForgetHost {
        key: rows[0].key.clone(),
    });
    assert!(run.service.rows().is_empty());
}

/// An advert carrying a saved host's pin lights that host's card wherever it advertises, and
/// teaches the record a wake address it lacks but never replaces one. An advert no saved host
/// names is a card of its own. The Rescan tile starts the browse over.
#[test]
fn an_advert_lights_its_saved_host_and_teaches_it_a_wake_address() {
    let mut run = Run::new(hosts(vec![paired("Desk", "100.64.0.7", PIN)]));
    let mut home = advert("192.0.2.7", &hex(&PIN));
    home.mac = vec!["aa:bb:cc:dd:ee:ff".into()];
    home.mgmt_port = Some(48000);
    run.air.borrow_mut().adverts = vec![home.clone(), advert("192.0.2.8", &hex(&OTHER))];
    run.serve();
    let rows = run.service.rows();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].saved && rows[0].online);
    assert_eq!(rows[0].mgmt_port, 48000);
    assert!(!rows[1].saved);
    assert_eq!(run.doc().known_hosts[0].mac, home.mac);

    home.mac = vec!["11:22:33:44:55:66".into()];
    run.air.borrow_mut().adverts = vec![home];
    run.serve();
    assert_eq!(run.doc().known_hosts[0].mac, ["aa:bb:cc:dd:ee:ff"]);

    run.send(ConsoleCmd::Probe);
    assert_eq!(run.air.borrow().rescans, 1);
}

fn game(id: &str, overrides: Option<GameOverrides>) -> GameEntry {
    let store = id.split_once(':').map_or(id, |(store, _)| store);
    let wire = serde_json::json!({"id": id, "title": id, "store": store});
    let mut game: GameEntry = serde_json::from_value(wire).unwrap();
    game.overrides = overrides;
    game
}

/// Collections group by platform, so the string the host sends reaches the shelf; a title
/// without one says nothing.
#[test]
fn a_games_platform_reaches_the_shelf() {
    let wire = r#"[{"id":"custom:1","store":"custom","title":"Lantern","platform":"PS2"},
                   {"id":"steam:2","store":"steam","title":"Gatehouse"}]"#;
    let games: Vec<GameEntry> = serde_json::from_str(wire).unwrap();
    let shelf = super::rows::to_model(&games);
    let platforms: Vec<_> = shelf.iter().map(|g| g.platform.as_deref()).collect();
    assert_eq!(platforms, [Some("PS2"), None]);
}

/// Every field of a shelf's title comes from the host's entry. The destructuring names them
/// all, so a new field does not build here until this bridge fills it.
#[test]
fn a_shelf_title_carries_every_field_the_host_sends() {
    let wire = r#"[{"id":"custom:1","store":"custom","title":"Lantern","platform":"PS2",
        "role":"launcher","icon":"steam","developer":"Mara","release_year":2004,
        "genres":["Puzzle"],"description":"A lamp.","players":4,
        "art":{"portrait":"/p","hero":"/h","header":"/d","logo":"/l"},
        "age_ratings":["PEGI 12"],
        "stats":{"last_played_unix_ms":7,"play_time_ms":60000},"first_seen_unix_ms":9,
        "install":{"state":"missing"},"overrides":{"hz":60}}]"#;
    let games: Vec<GameEntry> = serde_json::from_str(wire).unwrap();
    let LibraryGame {
        id,
        title,
        store,
        launcher,
        icon,
        platform,
        developer,
        year,
        genres,
        description,
        players,
        art,
        age_ratings,
        stats,
        first_seen_unix_ms,
        running,
        endable,
        resumable,
        install,
        overrides,
    } = super::rows::to_model(&games).remove(0);
    assert_eq!(
        (id.as_str(), title.as_str(), store.as_str()),
        ("custom:1", "Lantern", "custom")
    );
    assert_eq!((launcher, icon.as_str()), (true, "steam"));
    assert_eq!(first_seen_unix_ms, Some(9));
    assert_eq!(platform.as_deref(), Some("PS2"));
    assert_eq!((developer.as_deref(), year), (Some("Mara"), Some(2004)));
    assert_eq!(genres, ["Puzzle"]);
    assert_eq!(
        (description.as_deref(), players),
        (Some("A lamp."), Some(4))
    );
    assert_eq!(art, games[0].art);
    assert_eq!(art.logo.as_deref(), Some("/l"));
    assert!(!age_ratings.is_empty());
    assert_eq!(
        stats.map(|s| (s.last_played_unix_ms, s.play_time_ms)),
        Some((7, 60000))
    );
    assert!(install.is_some_and(|f| f.install.missing()));
    assert!(overrides.is_some_and(|o| !o.is_empty()));
    // Host state from `/status`, which this bridge does not read.
    assert!(!running && !endable && !resumable);
}

/// A loaded library reaches the shelf it was asked for, each title with what its host set for
/// it, and the launch reads those overrides back only for that host.
#[test]
fn a_loaded_library_reaches_the_shelf_with_the_hosts_overrides() {
    let mut run = Run::new(hosts(vec![paired("Desk", "192.0.2.7", PIN)]));
    let set = GameOverrides {
        lines: Some(720),
        ..Default::default()
    };
    let games = vec![game("steam:1", Some(set.clone())), game("steam:2", None)];
    run.load_library(PIN, Ok(games));
    let (_, shelf) = run.handles.library.shelf_for_test();
    // The shelf leads with the shell's own Desktop tile, keyed behind a NUL.
    let titles: Vec<_> = shelf
        .iter()
        .filter(|g| !g.id.starts_with('\0'))
        .map(|g| (g.id.as_str(), g.store.as_str(), g.overrides.is_some()))
        .collect();
    assert_eq!(
        titles,
        [("steam:1", "steam", true), ("steam:2", "steam", false)]
    );
    assert_eq!(run.service.game_overrides(&hex(&PIN), "steam:1"), Some(set));
    assert_eq!(run.service.game_overrides(&hex(&OTHER), "steam:1"), None);
    assert!(run.service.rows()[0].online, "the host just answered");
}

/// A library that failed offers Retry only where asking again could answer differently.
#[test]
fn a_failed_library_offers_a_retry_only_where_asking_again_can_help() {
    let errors = [
        (LibraryError::Unreachable("down".into()), true),
        (LibraryError::NotPaired, false),
    ];
    for (error, retry) in errors {
        let mut run = Run::new(hosts(vec![paired("Desk", "192.0.2.7", PIN)]));
        run.load_library(PIN, Err(error));
        let (phase, _) = run.handles.library.shelf_for_test();
        assert!(matches!(phase, LibraryPhase::Error { can_retry, .. } if can_retry == retry));
    }
}

/// The console enters on the paired host its document selected: by the address a Switch saves,
/// else by the key a TV saves.
#[test]
fn the_console_enters_on_the_selected_paired_host() {
    let mut doc = hosts(vec![
        paired("Desk", "192.0.2.7", PIN),
        paired("Study", "192.0.2.8", OTHER),
    ]);
    doc.selected_host = Some(("192.0.2.8".into(), 9777));
    let entered = |doc: &Persisted| Run::new(doc.clone()).service.selected_row().map(|r| r.name);
    assert_eq!(entered(&doc).as_deref(), Some("Study"));
    doc.selected_host = None;
    doc.last_host_key = Some(hex(&PIN));
    assert_eq!(entered(&doc).as_deref(), Some("Desk"));
    doc.known_hosts[0].unpair();
    doc.last_host_key = Some(known_host_key(&doc.known_hosts[0]));
    assert_eq!(entered(&doc), None);
    let run = Run::new(doc);
    assert_eq!(run.service.saved_row_at(0), None);
    assert_eq!(
        run.service.row_named(OTHER).map(|r| r.name).as_deref(),
        Some("Study")
    );
}

/// Profile edits reach the record and the carousel: a bind names only a profile the document
/// holds, a pinned profile rides as a card behind its host, and deleting a profile clears every
/// binding to it.
#[test]
fn profile_edits_reach_the_record_and_the_carousel() {
    let mut run = Run::new(hosts(vec![paired("Desk", "192.0.2.7", PIN)]));
    let key = hex(&PIN);
    let bind = |game: Option<&str>, id: &str| ConsoleCmd::BindPreset {
        key: hex(&PIN),
        game: game.map(Into::into),
        preset_id: Some(id.into()),
    };
    run.send(ConsoleCmd::SavePreset {
        id: "p1".into(),
        name: "Couch".into(),
        overrides: serde_json::json!({ "bitrate_kbps": 20000 }),
    });
    run.send(bind(Some("steam:1"), "nope"));
    assert_eq!(run.doc().known_hosts[0].game_profile("steam:1"), None);
    run.send(bind(Some("steam:1"), "p1"));
    run.send(bind(None, "p1"));
    run.send(ConsoleCmd::SetPin {
        key: key.clone(),
        preset_id: "p1".into(),
        pin: true,
    });
    let doc = run.doc();
    assert_eq!(doc.known_hosts[0].game_profile("steam:1"), Some("p1"));
    assert_eq!(doc.known_hosts[0].preset_id.as_deref(), Some("p1"));
    let rows = run.service.rows();
    let keys: Vec<_> = rows.iter().map(|r| r.key.clone()).collect();
    assert_eq!(keys, [key.clone(), format!("{key}\0p1")]);
    assert_eq!(
        rows[0].bound_preset.as_ref().map(|c| c.bitrate_kbps),
        Some(Some(20000))
    );

    let pick = pf_client_core::profiles::ProfilePick {
        id: "anna".into(),
        ..Default::default()
    };
    run.send(ConsoleCmd::SetProfile {
        key,
        profile: Some(pick.clone()),
    });
    assert_eq!(run.doc().known_hosts[0].profile, Some(pick));

    run.send(ConsoleCmd::DeletePreset { id: "p1".into() });
    let doc = run.doc();
    assert!(doc.profiles.is_empty());
    assert_eq!(doc.known_hosts[0].game_profile("steam:1"), None);
    assert_eq!(doc.known_hosts[0].preset_id, None);
}

/// The Licences screen reads the client's notices; notices that do not inflate say so.
#[test]
fn the_licences_screen_reads_the_clients_notices() {
    let deflated = miniz_oxide::deflate::compress_to_vec(b"MIT License", 6);
    assert_eq!(super::notices_text(&deflated), "MIT License");
    assert_eq!(
        super::notices_text(b"\xff\xff"),
        pf_l10n::client::about_notices_unavailable()
    );
}

/// A sweep's answer lights the pip and offers the power rows the pairing holds. A host with no
/// wake address is not woken.
#[test]
fn a_sweep_answer_offers_the_power_rows_the_pairing_holds() {
    let desk = paired("Desk", "192.0.2.7", PIN);
    let mut run = Run::new(hosts(vec![desk.clone()]));
    let swept = Swept {
        key: hex(&PIN),
        online: true,
        rights: Some(PowerRights {
            sleep: true,
            shutdown: false,
        }),
        screens: None,
        asked: desk.shared.clone(),
        found: Answered {
            at: Some(("192.0.2.7".into(), 9777)),
            who: None,
        },
    };
    run.sweep.send(swept).unwrap();
    run.serve();
    let row = &run.service.rows()[0];
    assert!(row.online && !row.can_wake);
    let actions: Vec<_> = row.actions.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(actions, ["power.sleep"]);

    run.send(ConsoleCmd::Wake {
        key: hex(&PIN),
        then_connect: false,
        req: RequestKey::default(),
    });
    assert!(
        run.service.wake_cancel.is_none(),
        "no wake address, no wake"
    );
}

/// Before its first answer a host is neither up nor asleep. One that is up says so at once, however
/// long a silent one before it is waited for, and what it lets this console do comes after that.
#[test]
fn a_host_that_is_up_waits_for_no_silent_one() {
    let mut desk = paired("Desk", "192.0.2.7", PIN);
    desk.mac = vec!["02:00:00:00:00:07".into()];
    let study = paired("Study", "192.0.2.8", OTHER);
    let mut run = Run::new(hosts(vec![desk.clone(), study.clone()]));
    let looks = |run: &Run| {
        let rows = run.service.rows();
        [0, 1].map(|i| (rows[i].unasked, rows[i].online, rows[i].can_wake))
    };
    let unknown = (true, false, false);
    assert_eq!(looks(&run), [unknown; 2]);

    let targets = [(PIN, desk), (OTHER, study)].map(|(pin, h)| SweepTarget {
        key: hex(&pin),
        host: h.shared.clone(),
        fingerprint: Some(pin),
        ..Default::default()
    });
    let (give_up, silent) = channel();
    let silent = std::sync::Mutex::new(silent);
    let tx = run.sweep.clone();
    let sweeps = std::thread::spawn(move || {
        let up = Answered {
            at: Some(("192.0.2.8".into(), 9777)),
            who: None,
        };
        let sleep = PowerRights {
            sleep: true,
            shutdown: false,
        };
        let ask = |each: &(dyn Fn(usize, &Answered) + Sync)| {
            each(1, &up);
            silent.lock().unwrap().recv().unwrap();
            each(0, &Answered::default());
        };
        sweep(&targets, &tx, ask, |_, _| (Some(sleep), None));
    });
    let offers = |run: &Run| run.service.rows()[1].actions.len() == 1;
    run.until("the power row of the host that is up", offers);
    assert_eq!(looks(&run), [unknown, (false, true, false)]);

    give_up.send(()).unwrap();
    run.until("the silent host's no", |run| !run.service.rows()[0].unasked);
    assert_eq!(looks(&run), [(false, false, true), (false, true, false)]);
    sweeps.join().unwrap();
}

/// Of the hosts that wait to say what they let this console do, the one in use, the first target, is
/// asked next.
#[test]
fn the_host_in_use_says_first_what_it_allows() {
    let targets = [0, 1, 2].map(|i| SweepTarget {
        key: i.to_string(),
        fingerprint: Some([i; 32]),
        ..Default::default()
    });
    let (tx, swept) = channel();
    let (all, told) = std::sync::mpsc::channel();
    let ask = |each: &(dyn Fn(usize, &Answered) + Sync)| {
        let up = Answered {
            at: Some(("192.0.2.7".into(), 9777)),
            who: None,
        };
        [2, 1, 0].into_iter().for_each(|i| each(i, &up));
        all.send(()).unwrap();
    };
    let more = |t: &SweepTarget, _: &str| {
        if t.key == "2" {
            told.recv().unwrap();
        }
        (None, None)
    };
    sweep(&targets, &tx, ask, more);
    drop(tx);
    let order: String = swept.iter().map(|s: Swept| s.key).collect();
    assert_eq!(&order[order.len() - 3..], "201");
}

/// A pin a speed test's dial changed is kept on the host's record.
#[test]
fn a_pin_a_speed_tests_dial_changed_is_kept() {
    let mut run = Run::new(hosts(vec![paired("Desk", "192.0.2.7", PIN)]));
    let pin = PqPin::Confirmed([0xcd; 32]);
    run.service.pq_kept_tx.send((PIN, pin)).unwrap();
    run.serve();
    assert_eq!(run.doc().known_hosts[0].pq(), Some(pin));
}

/// A paired card shows the screens its host last answered with, and a pick's read-back
/// replaces them.
#[test]
fn a_paired_card_shows_the_screens_its_host_answered() {
    let mut run = Run::new(hosts(vec![paired("Desk", "192.0.2.7", PIN)]));
    let targets = |may_choose| Targets {
        locked: false,
        may_choose,
        host_default: DisplayTarget::Own,
        yours: None,
        targets: Vec::new(),
        role: None,
    };
    let swept = Swept {
        key: hex(&PIN),
        online: true,
        rights: None,
        screens: Some(Some(targets(false))),
        asked: paired("Desk", "192.0.2.7", PIN).shared,
        found: Answered::default(),
    };
    run.sweep.send(swept).unwrap();
    run.serve();
    assert_eq!(run.service.rows()[0].screens, Some(targets(false)));
    run.service
        .picked_tx
        .send((hex(&PIN), targets(true)))
        .unwrap();
    run.serve();
    assert_eq!(run.service.rows()[0].screens, Some(targets(true)));
}

/// The input test turns on and off from the shell.
#[test]
fn the_pad_test_turns_on_and_off_from_the_shell() {
    let mut run = Run::new(Persisted::default());
    run.send(ConsoleCmd::PadTest {
        on: true,
        pad: Some("slot1".into()),
    });
    assert!(run.service.pad_test());
    assert_eq!(run.service.tested_pad(), Some("slot1"));
    run.send(ConsoleCmd::PadTest {
        on: false,
        pad: None,
    });
    assert!(!run.service.pad_test());
}

/// `base_url` brackets a bare IPv6 itself, and a pasted port is the one to dial.
#[test]
fn a_typed_address_is_stored_bare() {
    let typed = |addr: &str| super::records::typed(addr.into(), 9777);
    assert_eq!(typed(" desk.lan:9800 "), ("desk.lan".into(), 9800));
    assert_eq!(typed("[fd00::1]"), ("fd00::1".into(), 9777));
    assert_eq!(typed("192.168.1.20"), ("192.168.1.20".into(), 9777));
}

/// A host saved at its VPN address is the one advertising at home, not a second card, and
/// the other system of a dual-boot box at the saved address is a card of its own. With no pin
/// on the record, the address decides.
#[test]
fn an_advert_is_its_saved_host_by_pin_wherever_it_is() {
    let cards = |saved: KnownHost, heard: DiscoveredHost| {
        let mut run = Run::new(hosts(vec![saved]));
        run.air.borrow_mut().adverts = vec![heard];
        run.serve();
        run.service.rows().len()
    };
    let home = advert("192.168.1.9", &hex(&PIN));
    assert_eq!(cards(paired("Desk", "100.64.0.7", PIN), home.clone()), 1);
    assert_eq!(cards(paired("Desk", "192.168.1.9", OTHER), home.clone()), 2);
    let mut typed = KnownHost::default();
    (typed.addr, typed.port) = ("192.168.1.9".into(), 9777);
    assert_eq!(cards(typed, home), 1);
}

/// The post-quantum pin names a host as the P-256 one does: an advert carrying only the
/// ML-DSA-87 pin of a saved host lights that host's card wherever it is, and one carrying
/// another ML-DSA-87 pin at the saved address is another host, with a card of its own.
#[test]
fn an_advert_is_its_saved_host_by_the_post_quantum_pin() {
    let mut desk = paired("Desk", "100.64.0.7", PIN);
    desk.set_pq(Some(PqPin::Confirmed([0xcd; 32])));
    let mut run = Run::new(hosts(vec![desk.clone()]));
    let mut away = advert("192.0.2.7", "");
    away.pq_hex = desk.pq_pin.clone();
    run.air.borrow_mut().adverts = vec![away];
    run.serve();
    let rows = run.service.rows();
    assert_eq!(rows.len(), 1, "no second card");
    assert!(rows[0].online);

    let mut run = Run::new(hosts(vec![desk]));
    let mut other = advert("100.64.0.7", "");
    other.pq_hex = hex(&[0xef; 32]);
    run.air.borrow_mut().adverts = vec![other];
    run.serve();
    let rows = run.service.rows();
    assert_eq!(rows.len(), 2, "another host at the saved address");
    assert!(!rows[0].online);
}

/// A sweep moves a host to where its own certificate answered, at that address's own port, and
/// the address the console enters on follows it. A host whose address the player kept never
/// moves.
#[test]
fn a_sweep_moves_a_host_where_it_answered_unless_its_address_is_kept() {
    let mut desk = paired("Desk", "192.0.2.7", PIN);
    desk.give_addr("100.64.0.2", Some(9800));
    let mut study = paired("Study", "192.0.2.8", OTHER);
    study.give_addr("10.0.0.8", Some(9777));
    study.keep_addr = true;
    let mut doc = hosts(vec![desk.clone(), study.clone()]);
    doc.selected_host = Some(("192.0.2.7".into(), 9777));
    let mut run = Run::new(doc);
    let at = |addr: &str, port| Answered {
        at: Some((addr.into(), port)),
        who: None,
    };
    run.service.settle(vec![
        (desk.shared, at("100.64.0.2", 9800)),
        (study.shared, at("10.0.0.8", 9777)),
    ]);
    let doc = run.doc();
    let (desk, study) = (&doc.known_hosts[0], &doc.known_hosts[1]);
    assert_eq!((desk.addr.as_str(), desk.port), ("100.64.0.2", 9800));
    assert_eq!(doc.selected_host, Some(("100.64.0.2".into(), 9800)));
    assert_eq!((study.addr.as_str(), study.port), ("192.0.2.8", 9777));
}

/// A connect stamps its host's last use, and the rows carry it in the order the hosts were
/// added: the shell sorts by the player's pick, Last connected among them.
#[test]
fn the_host_connected_last_leads_the_recent_order() {
    let run = Run::new(hosts(vec![
        paired("Desk", "192.0.2.7", PIN),
        paired("Study", "192.0.2.8", OTHER),
    ]));
    run.service.connected(OTHER);
    let mut rows = run.service.rows();
    let names =
        |rows: &[pf_console_ui::HostRow]| rows.iter().map(|r| r.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&rows), ["Desk", "Study"]);
    let mut settings = pf_client_core::trust::Settings::default();
    settings
        .extra
        .insert("host_sort".into(), "lastConnected".into());
    pf_client_core::host_order::arrange(&mut rows, &settings);
    assert_eq!(names(&rows), ["Study", "Desk"]);
}

/// The crate's browse asks again every 16 s at most, so an advert not heard for three of those
/// leaves the carousel: a host that went to sleep reads offline. A browse with a rule of its own
/// decides instead.
#[test]
fn an_advert_not_heard_again_leaves_the_carousel() {
    let mut run = Run::new(hosts(vec![paired("Desk", "100.64.0.7", PIN)]));
    let now = Instant::now();
    let quiet = now - crate::services::discovery::ADVERT_FOR - Duration::from_secs(1);
    run.service.discovered = vec![
        (advert("192.0.2.7", &hex(&PIN)), quiet),
        (advert("192.0.2.8", &hex(&OTHER)), now),
    ];
    run.serve();
    let rows = run.service.rows();
    assert!(!rows[0].online, "the saved host went quiet");
    assert_eq!(rows.len(), 2, "the other advert is fresh");

    run.air.borrow_mut().settled = Some(Instant::now());
    run.serve();
    assert_eq!(run.service.rows().len(), 1);
    run.air.borrow_mut().adverts = vec![advert("192.0.2.8", &hex(&OTHER))];
    run.serve();
    assert_eq!(run.service.rows().len(), 2, "heard in the settled round");
}

/// A library that loaded lights the pip of the system that answered it: both systems of a
/// dual-boot box share one address, and only the pin tells them apart.
#[test]
fn a_loaded_library_lights_the_system_that_answered() {
    let mut run = Run::new(hosts(vec![
        paired("Windows", "192.0.2.7", PIN),
        paired("Linux", "192.0.2.7", OTHER),
    ]));
    run.load_library(OTHER, Ok(Vec::new()));
    let online: Vec<_> = run.service.rows().iter().map(|r| r.online).collect();
    assert_eq!(online, [false, true]);
}

/// A row with no pin is not paired: its library is refused at once, with no Retry, and nothing
/// goes out to whoever answers at its address.
#[test]
fn an_unpinned_row_asks_the_network_nothing() {
    let mut typed = KnownHost::default();
    (typed.addr, typed.port) = ("192.0.2.7".into(), 9777);
    let mut run = Run::new(hosts(vec![typed]));
    let req = RequestKey {
        host: "192.0.2.7:9777".into(),
        epoch: 5,
    };
    run.handles.library.begin_for_test(&req);
    run.send(ConsoleCmd::FetchLibrary {
        addr: "192.0.2.7".into(),
        port: 9777,
        mgmt: 47990,
        fp_hex: String::new(),
        req,
        profile: None,
    });
    assert!(run.service.games.is_none(), "no fetch in flight");
    let (phase, _) = run.handles.library.shelf_for_test();
    assert!(matches!(
        phase,
        LibraryPhase::Error {
            can_retry: false,
            ..
        }
    ));
}
