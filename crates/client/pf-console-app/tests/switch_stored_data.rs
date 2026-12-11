//! What a Switch's SD card holds: `settings.json` as release 1.4.0 wrote it.
//!
//! Each test copies a fixture into a temporary app folder and runs the store's own loaders and
//! savers on it, with the Switch's facts installed. The store has to read the same files and
//! write the same bytes the release did.
//!
//! Release 1.4.0's own `save` wrote `fixtures/switch/settings-twin-records.json` from records an
//! older build saved one per address.
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use pf_console_app::core::caps::VideoCaps;
use pf_console_app::core::model::{ExitAction, Persisted};
use pf_console_app::services::paths::{self, AppFacts};
use pf_console_app::services::store::{
    load, load_or_create_identity, load_or_create_pq_identity, Settings,
};
use punktfunk_core::quic::endpoint::{generate_identity, generate_identity_mldsa87};

const TWIN_RECORDS: &str = include_str!("fixtures/switch/settings-twin-records.json");

/// The version a new build stamps.
const VERSION: &str = "1.4.1";

/// The app folder every test here uses. The store reads one process-wide folder that is set
/// once, so the tests take turns and each starts from an empty folder.
struct AppFolder {
    dir: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

static TURN: Mutex<()> = Mutex::new(());
static DIR: OnceLock<PathBuf> = OnceLock::new();

impl AppFolder {
    fn empty() -> Self {
        let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = DIR.get_or_init(|| {
            let dir = std::env::temp_dir().join(format!("pf-ca-switch-{}", std::process::id()));
            paths::install(AppFacts {
                dir: dir.clone(),
                version: VERSION,
                caps: VideoCaps::SWITCH,
                defaults: Settings::default(),
            });
            dir
        });
        assert_eq!(
            &paths::app_dir(),
            dir,
            "another test set the app folder first"
        );
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        Self {
            dir: dir.clone(),
            _turn: turn,
        }
    }

    fn put(&self, name: &str, text: &str) {
        std::fs::write(self.dir.join(name), text).unwrap();
    }

    fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap()
    }

    fn document(&self) -> Persisted {
        serde_json::from_str(&self.text("settings.json")).unwrap()
    }
}

impl Drop for AppFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const PORT: u16 = 47_990;
const DESK_ID: &str = "530e5c84-9f29-525c-99ff-740369266d65";
const DESK_PIN: &str = "446c5d77e0454ab1238e59d238219dccbdec7034974da272f50f2e65de82de2a";
const DESK_PQ_PIN: &str = "7551220014a1955c4f6907fb43da27573afcb15cf5f93186822840df967ab975";

/// A host an older build saved once per address is one card after load, with the pairing of the
/// first record, the addresses of both, and the bindings the first lacked. The fold is written
/// back, so the next launch reads one record. The fixture holds the host at its LAN address, an
/// unrelated host, and the first host again at its Tailscale address.
#[test]
fn twin_records_saved_per_address_fold_on_load() {
    let folder = AppFolder::empty();
    folder.put("settings.json", TWIN_RECORDS);
    assert_eq!(
        folder.document().known_hosts.len(),
        3,
        "the fixture holds a record per address"
    );

    let loaded = load();
    let [desk, laptop] = &loaded.known_hosts[..] else {
        panic!("two records, got {}", loaded.known_hosts.len());
    };
    assert_eq!(laptop.name, "Laptop");
    assert_eq!(
        (desk.addr.as_str(), desk.id.as_deref()),
        ("192.168.1.20", Some(DESK_ID))
    );
    assert!(desk.paired);
    assert_eq!(
        (desk.fp_hex.as_str(), desk.pq_pin.as_str()),
        (DESK_PIN, DESK_PQ_PIN)
    );
    assert!(desk.pq_confirmed);
    assert_eq!(desk.prev_addrs, ["100.64.0.2", "100.64.0.9"]);
    assert_eq!(desk.mac, ["aa:bb:cc:dd:ee:ff"]);
    assert_eq!(desk.mgmt_port, Some(47_991));
    assert_eq!(desk.preset_id.as_deref(), Some("couch"));
    assert_eq!(desk.game_profile("steam:730"), Some("couch"));
    assert!(desk.wol_auto);
    assert_eq!(desk.exit_action, ExitAction::Sleep);
    // The default host and the selection named the second record; they name the first now.
    assert_eq!(loaded.settings.default_host.as_deref(), Some(DESK_ID));
    assert_eq!(
        loaded.selected_host,
        Some(("192.168.1.20".to_string(), PORT))
    );

    assert_eq!(
        folder.document(),
        loaded,
        "the folded document is what the card holds"
    );
}

/// A build that stamped its version before the fold existed still writes the fold back.
#[test]
fn a_fold_is_saved_without_a_new_version() {
    let folder = AppFolder::empty();
    let stamped = TWIN_RECORDS.replace(
        "\"version\": \"1.3.1\"",
        &format!("\"version\": \"{VERSION}\""),
    );
    assert_ne!(stamped, TWIN_RECORDS);
    folder.put("settings.json", &stamped);
    let loaded = load();
    assert_eq!(loaded.known_hosts.len(), 2);
    assert_eq!(folder.document(), loaded);
}

/// A pair that parses and belongs together is returned as it is, and the four PEM files stay the
/// bytes they were: a console keeps the identity every host has pinned. The store may add a lock
/// file beside each key, and nothing else.
#[test]
fn a_usable_identity_is_read_not_rewritten() {
    let folder = AppFolder::empty();
    let (cert, key) = generate_identity().unwrap();
    let (pq_cert, pq_key) = generate_identity_mldsa87().unwrap();
    let files = [
        ("client-cert.pem", &cert),
        ("client-key.pem", &key),
        ("client-mldsa87-cert.pem", &pq_cert),
        ("client-mldsa87-key.pem", &pq_key),
    ];
    for (name, pem) in files {
        folder.put(name, pem);
    }

    assert_eq!(
        load_or_create_identity().unwrap(),
        (cert.clone(), key.clone())
    );
    assert_eq!(
        *load_or_create_pq_identity().unwrap(),
        (pq_cert.clone(), pq_key.clone())
    );
    for (name, pem) in files {
        assert_eq!(&folder.text(name), pem, "{name} was rewritten");
    }
    let mut names: Vec<String> = std::fs::read_dir(&folder.dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| !n.ends_with(".lock"))
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "client-cert.pem",
            "client-key.pem",
            "client-mldsa87-cert.pem",
            "client-mldsa87-key.pem"
        ]
    );
}
