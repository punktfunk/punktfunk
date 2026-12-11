//! What a player's TV has stored: `settings.json` and the four identity PEMs.
//!
//! `fixtures/webos/settings.json` is the bytes a 0.28.0 build wrote. The TV keeps its files in
//! `$HOME`; here the process installs one temporary folder with the TV's facts, and the tests
//! that use it take it alone. The identity is made by each test, never committed.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use pf_client_core::presets::{SettingsOverlay, StreamPreset};
use pf_client_core::profiles::ProfilePick;
use pf_client_core::settings::PadPrefs;
use pf_client_core::trust::{self, MouseMode, StatsVerbosity};
use pf_console_app::core::caps::VideoCaps;
use pf_console_app::core::model::{
    CodecPref, ExitAction, GamepadType, KnownHost, Persisted, DESKTOP_PIN_ID,
};
use pf_console_app::core::settings::default_document;
use pf_console_app::services::paths::{self, AppFacts};
use pf_console_app::services::store::shared::{launch_settings, migrate_mouse_mode};
use pf_console_app::services::store::{
    load, load_or_create_identity, pq_identity_or_log, save, ConsoleSettings, Settings,
};
use punktfunk_core::quic::endpoint::{generate_identity, generate_identity_mldsa87};

/// The document with no trailing newline, as the store writes it.
const SETTINGS: &str = include_str!("fixtures/webos/settings.json");

/// The version stamp of the release that wrote [`SETTINGS`].
const WRITTEN_BY: &str = "0.28.0";

/// The version a new build stamps.
const VERSION: &str = "0.28.1";

const HOST_PIN: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
const HOST_PQ_PIN: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";
const HOST_ID: &str = "0b1c2d3e-4f50-4a6b-8c7d-9e0f1a2b3c4d";
const PROFILE_ID: &str = "7a6b5c4d-3e2f-4a1b-9c8d-0e1f2a3b4c5d";
const PAD_KEY: &str = "054c:0ce6:DualSense Wireless Controller";

/// The TV's own rows the tests set, by the keys and values the TV writes them under.
fn tv_row(settings: &mut Settings, key: &str, value: serde_json::Value) {
    settings.extra.insert(format!("webos.{key}"), value);
}

/// The document a fresh TV starts from: the shared defaults, the panel's default HDR volume
/// uncalibrated, and Desktop mouse mode.
fn tv_defaults() -> Settings {
    let mut settings = Settings::default();
    tv_row(&mut settings, "hdr_peak_nits", 800.into());
    tv_row(&mut settings, "hdr_frame_avg_nits", 150.into());
    tv_row(&mut settings, "hdr_black_code", 68.into());
    tv_row(&mut settings, "hdr_calibrated", false.into());
    settings.mouse_mode = MouseMode::Desktop.as_name().into();
    settings
}

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// The TV's facts, installed once for the process.
fn installed() -> &'static PathBuf {
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("pf-ca-webos-{}", std::process::id()));
        paths::install(AppFacts {
            dir: dir.clone(),
            version: VERSION,
            caps: VideoCaps::FULL,
            defaults: tv_defaults(),
        });
        dir
    })
}

/// The app folder, empty, held by one test at a time and emptied when the test ends.
struct Home {
    dir: &'static PathBuf,
    _alone: MutexGuard<'static, ()>,
}

fn home() -> Home {
    static ALONE: Mutex<()> = Mutex::new(());
    let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = installed();
    assert_eq!(
        paths::app_dir(),
        *dir,
        "another test installed the app folder first"
    );
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    Home { dir, _alone: alone }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.dir);
    }
}

impl Home {
    fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap()
    }
}

/// The document a TV that has paired a host, set every row off its default and made one
/// profile saves. Only fields a 0.28.0 build writes are set.
fn the_document() -> Persisted {
    let mut settings = default_document();
    settings.width = 3840;
    settings.height = 2160;
    settings.refresh_hz = 120;
    settings.bitrate_kbps = 80_000;
    settings.pyrowave_bpp = 1.25;
    settings.render_scale = 1.5;
    settings.video_fit = "crop".into();
    settings.screens = "all".into();
    settings.host_screen = "second".into();
    settings.set_gamepad_type(GamepadType::DualSense);
    settings.gamepad_forwarding = false;
    settings.forward_pad = PAD_KEY.into();
    settings.system_buttons = "forward".into();
    settings.guide_gesture = "off".into();
    settings.compositor = "hyprland".into();
    settings.touch_mode = "pointer".into();
    // Capture is off this TV's default; the flag below keeps the migration from undoing it.
    settings.mouse_mode = MouseMode::Capture.as_name().into();
    settings.inhibit_shortcuts = false;
    settings.mic_enabled = true;
    settings.echo_cancel = false;
    settings.audio_channels = 6;
    settings.keep_host_audio = true;
    settings.set_codec_pref(CodecPref::Hevc);
    settings.decoder = "software".into();
    settings.adapter = "Test adapter".into();
    settings.enable_444 = true;
    settings.ten_bit_sdr = true;
    settings.present_priority = "smooth".into();
    settings.smooth_buffer = 3;
    settings.vsync = false;
    settings.allow_vrr = false;
    settings.set_stats_verbosity(StatsVerbosity::Detailed);
    settings.advanced_stats = true;
    settings.hud_placement = "bottomLeading".into();
    settings.stats_scale_pct = 125;
    settings.exit_hint = false;
    settings.keep_awake = false;
    settings.show_advanced = true;
    settings.fullscreen_on_stream = false;
    settings.ui_palette = "ocean".into();
    settings.follow_os_theme = false;
    settings.reduce_motion = true;
    settings.library_sort = "title".into();
    settings.library_view = "shelf".into();
    settings.library_sections = "desktops,-recent,games".into();
    settings.start_in = "library".into();
    settings.default_host = Some(HOST_ID.into());
    settings.auto_wake = false;
    settings.invert_scroll = true;
    settings.speaker_device = "alsa_output.test_sink".into();
    settings.pad_rumble = false;
    settings.pad_haptics = false;
    settings.pad_speaker = "off".into();
    settings.match_window = true;
    settings.last_window_w = 1920;
    settings.last_window_h = 1080;
    settings.pads.insert(
        PAD_KEY.into(),
        PadPrefs {
            speaker_volume: Some(60),
        },
    );
    tv_row(&mut settings, "audio_route", "ndlopus".into());
    tv_row(&mut settings, "hdr_peak_nits", 1000.into());
    tv_row(&mut settings, "hdr_frame_avg_nits", 400.into());
    tv_row(&mut settings, "hdr_black_code", 72.into());
    tv_row(&mut settings, "hdr_calibrated", true.into());
    tv_row(&mut settings, "game_picture", false.into());
    // Another client's row: kept through a load and a save.
    settings
        .extra
        .insert("nx.handheld_gyro".into(), true.into());

    let host = KnownHost {
        shared: trust::KnownHost {
            name: "Living room PC".into(),
            addr: "192.168.1.40".into(),
            port: 47_989,
            fp_hex: HOST_PIN.into(),
            pq_pin: HOST_PQ_PIN.into(),
            pq_confirmed: true,
            paired: true,
            last_used: Some(1_780_000_000),
            mac: vec!["aa:bb:cc:dd:ee:ff".into()],
            os: "linux/arch".into(),
            mgmt_port: Some(47_991),
            clipboard_sync: true,
            keep_addr: true,
            preset_id: Some(PROFILE_ID.into()),
            pinned_presets: vec![PROFILE_ID.into()],
            game_presets: BTreeMap::from([("steam:1245620".into(), PROFILE_ID.into())]),
            id: Some(HOST_ID.into()),
            prev_addrs: vec!["192.168.1.38".into(), "100.64.0.7".into()],
            profile: Some(ProfilePick {
                id: "seat-kid".into(),
                display_name: "Kid".into(),
                avatar: Some("/api/v1/profiles/seat-kid/avatar".into()),
                remember: true,
            }),
            advert_name: "living-room-pc".into(),
            ..Default::default()
        },
        wol_auto: true,
        exit_action: ExitAction::Sleep,
    };
    let profile = StreamPreset {
        id: PROFILE_ID.into(),
        name: "Couch".into(),
        accent: Some("#7c3aed".into()),
        overrides: SettingsOverlay {
            bitrate_kbps: Some(40_000),
            codec: Some("h264".into()),
            hdr_enabled: Some(false),
            ..Default::default()
        },
        extra: BTreeMap::new(),
    };
    Persisted {
        settings,
        known_hosts: vec![host],
        selected_host: None,
        last_host_key: Some(HOST_PIN.into()),
        version: Some(WRITTEN_BY.into()),
        profiles: vec![profile],
        mouse_mode_migrated: true,
    }
}

/// The fixture as a build that stamps `version` leaves it: only that line differs.
fn stamped(version: &str) -> String {
    let line = format!("\"version\": \"{WRITTEN_BY}\"");
    assert_eq!(
        SETTINGS.matches(&line).count(),
        1,
        "the fixture carries one version stamp"
    );
    SETTINGS.replace(&line, &format!("\"version\": \"{version}\""))
}

/// The top-level document as a 0.28.0 build declares it, to read what this store writes.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct Release {
    settings: Settings,
    known_hosts: Vec<KnownHost>,
    #[serde(default)]
    last_host_key: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    profiles: Vec<StreamPreset>,
    #[serde(default)]
    mouse_mode_migrated: bool,
}

#[test]
fn a_saved_document_keeps_its_bytes() {
    let home = home();
    save(&the_document()).unwrap();
    assert_eq!(home.text("settings.json"), SETTINGS);
}

#[test]
fn a_stored_document_loads_with_every_field() {
    let home = home();
    std::fs::write(home.dir.join("settings.json"), SETTINGS).unwrap();
    let loaded = load();

    assert_eq!(loaded.last_host_key.as_deref(), Some(HOST_PIN));
    assert!(loaded.mouse_mode_migrated);
    assert_eq!(
        loaded.version.as_deref(),
        Some(VERSION),
        "a load stamps this build's version"
    );
    assert_eq!(loaded.profiles.len(), 1);
    let profile = &loaded.profiles[0];
    assert_eq!(
        (profile.id.as_str(), profile.name.as_str()),
        (PROFILE_ID, "Couch")
    );
    assert_eq!(profile.accent.as_deref(), Some("#7c3aed"));
    assert_eq!(profile.overrides.bitrate_kbps, Some(40_000));
    assert_eq!(profile.overrides.codec.as_deref(), Some("h264"));
    assert_eq!(profile.overrides.hdr_enabled, Some(false));

    assert_eq!(loaded.known_hosts.len(), 1);
    let host = &loaded.known_hosts[0];
    assert_eq!(
        (host.name.as_str(), host.addr.as_str(), host.port),
        ("Living room PC", "192.168.1.40", 47_989)
    );
    assert_eq!((host.fp_hex.as_str(), host.paired), (HOST_PIN, true));
    assert_eq!(
        (host.pq_pin.as_str(), host.pq_confirmed),
        (HOST_PQ_PIN, true)
    );
    assert_eq!(host.prev_addrs, ["192.168.1.38", "100.64.0.7"]);
    assert_eq!(host.last_used, Some(1_780_000_000));
    assert_eq!(host.id.as_deref(), Some(HOST_ID));
    assert_eq!(host.mac, ["aa:bb:cc:dd:ee:ff"]);
    assert_eq!(
        (host.os.as_str(), host.mgmt_port),
        ("linux/arch", Some(47_991))
    );
    assert!(host.clipboard_sync && host.keep_addr);
    assert_eq!(host.preset_id.as_deref(), Some(PROFILE_ID));
    assert_eq!(host.pinned_presets, [PROFILE_ID]);
    assert_eq!(host.game_presets["steam:1245620"], PROFILE_ID);
    assert_eq!(
        host.profile.as_ref().map(|p| p.display_name.as_str()),
        Some("Kid")
    );
    assert_eq!(host.advert_name, "living-room-pc");
    assert!(host.wol_auto);
    assert_eq!(host.exit_action, ExitAction::Sleep);

    let s = &loaded.settings;
    assert_eq!(
        (s.width, s.height, s.refresh_hz, s.bitrate_kbps),
        (3840, 2160, 120, 80_000)
    );
    assert_eq!(s.codec_pref(), CodecPref::Hevc);
    assert_eq!(
        (s.present_priority.as_str(), s.smooth_buffer),
        ("smooth", 3)
    );
    assert_eq!(
        s.mouse_mode(),
        MouseMode::Capture,
        "a Capture saved after the migration stays"
    );
    assert_eq!(s.gamepad_type(), GamepadType::DualSense);
    for (key, value) in [
        ("audio_route", serde_json::json!("ndlopus")),
        ("game_picture", false.into()),
        ("hdr_peak_nits", 1000.into()),
        ("hdr_frame_avg_nits", 400.into()),
        ("hdr_black_code", 72.into()),
        ("hdr_calibrated", true.into()),
    ] {
        assert_eq!(
            s.extra[&format!("webos.{key}")],
            value,
            "the TV's {key} row"
        );
    }
    assert_eq!(s.default_host.as_deref(), Some(HOST_ID));
    assert_eq!(s.pads[PAD_KEY].speaker_volume, Some(60));
    assert_eq!(
        s.extra["nx.handheld_gyro"], true,
        "another client's row is kept"
    );

    let expected = Persisted {
        version: Some(VERSION.into()),
        ..the_document()
    };
    assert_eq!(loaded, expected);
}

#[test]
fn a_loaded_document_saves_the_same_bytes() {
    let home = home();
    std::fs::write(home.dir.join("settings.json"), SETTINGS).unwrap();
    let loaded = load();
    let expected = stamped(VERSION);
    assert_eq!(
        home.text("settings.json"),
        expected,
        "the load's own write changes the version stamp and nothing else"
    );
    save(&loaded).unwrap();
    assert_eq!(home.text("settings.json"), expected);
}

#[test]
fn a_missing_document_loads_as_the_tv_defaults() {
    let home = home();
    let loaded = load();
    assert_eq!(loaded.settings, tv_defaults());
    assert_eq!(
        loaded.settings.mouse_mode(),
        MouseMode::Desktop,
        "a TV starts in Desktop mode"
    );
    assert!(loaded.known_hosts.is_empty() && loaded.profiles.is_empty());
    assert_eq!(loaded.last_host_key, None);
    assert!(loaded.mouse_mode_migrated);
    assert_eq!(loaded.version.as_deref(), Some(VERSION));

    let kept: Persisted = serde_json::from_str(&home.text("settings.json")).unwrap();
    assert_eq!(kept, loaded, "the first load writes the stamped defaults");
    assert!(!home.dir.join("settings.json.bad").exists());
}

/// A 0.28.0 build reads what this store writes with the same values.
#[test]
fn the_release_reads_what_the_store_writes() {
    let home = home();
    let document = the_document();
    save(&document).unwrap();
    let release: Release = serde_json::from_str(&home.text("settings.json")).unwrap();
    assert_eq!(release.settings, document.settings);
    assert_eq!(release.known_hosts, document.known_hosts);
    assert_eq!(release.last_host_key, document.last_host_key);
    assert_eq!(release.version, document.version);
    assert_eq!(release.profiles, document.profiles);
    assert_eq!(release.mouse_mode_migrated, document.mouse_mode_migrated);
}

/// A pair that parses and matches is returned as the files hold it, and the files stay. The
/// store may add a lock file beside each key, and nothing else.
#[test]
fn a_usable_identity_is_read_not_rewritten() {
    let home = home();
    let (cert, key) = generate_identity().unwrap();
    let (pq_cert, pq_key) = generate_identity_mldsa87().unwrap();
    let pems = [
        ("client-cert.pem", &cert),
        ("client-key.pem", &key),
        ("client-mldsa87-cert.pem", &pq_cert),
        ("client-mldsa87-key.pem", &pq_key),
    ];
    for (name, pem) in pems {
        std::fs::write(home.dir.join(name), pem).unwrap();
    }
    assert_eq!(
        load_or_create_identity().unwrap(),
        (cert.clone(), key.clone())
    );
    let pq = pq_identity_or_log().expect("the ML-DSA-87 pair loads");
    assert_eq!(*pq, (pq_cert.clone(), pq_key.clone()));

    for (name, pem) in pems {
        assert_eq!(&home.text(name), pem, "{name} is not rewritten");
    }
    let others = std::fs::read_dir(home.dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.ends_with(".lock") && !pems.iter().any(|(pem, _)| pem == name))
        .count();
    assert_eq!(others, 0, "nothing is written beside the four files");
}

/// The one host every launch test here uses, at the address they all assert against.
fn host_record() -> KnownHost {
    KnownHost {
        shared: trust::KnownHost {
            addr: "10.0.0.2".into(),
            port: 47989,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn state_with(profile: StreamPreset, bind: impl FnOnce(&mut KnownHost)) -> Persisted {
    installed();
    let mut host = host_record();
    bind(&mut host);
    let mut state = Persisted::default();
    state.known_hosts.push(host);
    state.profiles.push(profile);
    state
}

fn captures(state: &Persisted, launch: Option<&str>) -> bool {
    let settings = launch_settings(state, "", "10.0.0.2", 47989, launch, None);
    settings.mouse_mode() == MouseMode::Capture
}

/// The Desktop card streams in the Mouse mode setting: the global value, else a profile's.
#[test]
fn the_desktop_card_follows_the_mouse_mode() {
    let mut pointer = StreamPreset::new("Pointer");
    pointer.overrides.mouse_mode = Some("desktop".into());
    let pid = pointer.id.clone();
    let mut state = state_with(pointer, |_| {});
    state.settings.mouse_mode = "capture".into();
    assert!(captures(&state, None), "the global Capture");
    state.settings.mouse_mode = "desktop".into();
    assert!(!captures(&state, None), "the global Desktop");
    state.settings.mouse_mode = "capture".into();
    state.known_hosts[0].bind_game_preset(DESKTOP_PIN_ID, Some(&pid));
    assert!(
        !captures(&state, None),
        "a profile on the card overrides the global"
    );
    state.profiles[0].overrides.mouse_mode = Some("capture".into());
    state.settings.mouse_mode = "desktop".into();
    assert!(captures(&state, None), "and the other way round");
}

/// A fresh install streams every card in Desktop mode; a profile pinning Capture wins on
/// its own card.
#[test]
fn a_fresh_install_streams_in_desktop_mode() {
    let mut aim = StreamPreset::new("Aim");
    aim.overrides.mouse_mode = Some("capture".into());
    let pid = aim.id.clone();
    let state = state_with(aim, |h| {
        h.bind_game_preset("doom", Some(&pid));
    });
    assert!(!captures(&state, None), "the Desktop card");
    assert!(!captures(&state, Some("quake")), "a game");
    assert!(captures(&state, Some("doom")), "a profile pinning Capture");
}

/// A Desktop profile as older builds seeded it, bound to host `h`'s Desktop card.
fn seed(state: &mut Persisted, name: &str, h: usize) -> String {
    let mut p = StreamPreset::new(name);
    p.overrides.mouse_mode = Some("desktop".into());
    let id = p.id.clone();
    state.profiles.push(p);
    state.known_hosts[h].bind_game_preset(DESKTOP_PIN_ID, Some(&id));
    id
}

/// Untouched seeds go with their bindings; one the player renamed, extended or bound
/// elsewhere stays. Once: a seed-shaped profile made after the first load survives a reload.
#[test]
fn seeded_desktop_profiles_go_once() {
    installed();
    let mut state = Persisted {
        known_hosts: (0..7).map(|_| host_record()).collect(),
        ..Default::default()
    };
    seed(&mut state, "Desktop", 0);
    seed(&mut state, "Desktop 2", 1);
    let renamed = seed(&mut state, "Desktop 3", 2);
    state.profiles[2].name = "Couch".into();
    seed(&mut state, "Desktop 4", 3);
    state.profiles[3].overrides.bitrate_kbps = Some(20_000);
    let default = seed(&mut state, "Desktop 5", 4);
    state.known_hosts[4].preset_id = Some(default.clone());
    let game = seed(&mut state, "Desktop 6", 5);
    state.known_hosts[5].bind_game_preset("steam:570", Some(&game));
    let pinned = seed(&mut state, "Desktop 7", 6);
    state.known_hosts[6].pinned_presets.push(pinned);

    assert!(migrate_mouse_mode(&mut state));
    let names: Vec<&str> = state.profiles.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        ["Couch", "Desktop 4", "Desktop 5", "Desktop 6", "Desktop 7"]
    );
    assert!(
        state.known_hosts[0].game_presets.is_empty(),
        "its binding goes too"
    );
    assert!(state.known_hosts[1].game_presets.is_empty());
    assert_eq!(
        state.known_hosts[2].game_profile(DESKTOP_PIN_ID),
        Some(renamed.as_str())
    );
    assert_eq!(
        state.known_hosts[4].preset_id.as_deref(),
        Some(default.as_str())
    );
    assert_eq!(
        state.known_hosts[4].game_profile(DESKTOP_PIN_ID),
        Some(default.as_str())
    );
    assert_eq!(
        state.known_hosts[5].game_profile("steam:570"),
        Some(game.as_str())
    );
    assert_eq!(
        state.known_hosts[5].game_profile(DESKTOP_PIN_ID),
        Some(game.as_str())
    );

    let made_after = seed(&mut state, "Desktop", 0);
    let json = serde_json::to_value(&state).unwrap();
    let mut reloaded: Persisted = serde_json::from_value(json).unwrap();
    assert!(
        !migrate_mouse_mode(&mut reloaded),
        "a second load changes nothing"
    );
    assert!(reloaded.profiles.iter().any(|p| p.id == made_after));
    assert_eq!(
        reloaded.known_hosts[0].game_profile(DESKTOP_PIN_ID),
        Some(made_after.as_str())
    );
}

/// A stored Capture turns Desktop once, also under the unreleased marker's name; a Capture
/// the player picks afterwards survives a reload, and a profile's pin is left alone.
#[test]
fn a_stored_capture_turns_desktop_once() {
    let mut aim = StreamPreset::new("Aim");
    aim.overrides.mouse_mode = Some("capture".into());
    let mut json = serde_json::to_value(state_with(aim, |_| {})).unwrap();
    json["settings"]["mouse_mode"] = "capture".into();
    json["desktop_seeds_dropped"] = true.into();
    let mut state: Persisted = serde_json::from_value(json).unwrap();

    assert!(migrate_mouse_mode(&mut state));
    assert_eq!(state.settings.mouse_mode, "desktop");
    assert_eq!(
        state.profiles[0].overrides.mouse_mode.as_deref(),
        Some("capture")
    );

    state.settings.mouse_mode = "capture".into();
    let mut reloaded: Persisted =
        serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
    assert!(!migrate_mouse_mode(&mut reloaded));
    assert_eq!(reloaded.settings.mouse_mode, "capture");
}

/// A document already on Desktop keeps its settings.
#[test]
fn a_document_on_desktop_keeps_its_settings() {
    let mut state = state_with(StreamPreset::new("Work"), |_| {});
    state.settings.mouse_mode = "desktop".into();
    let before = state.clone();
    assert!(migrate_mouse_mode(&mut state), "the marker is new");
    assert_eq!(
        (state.settings, state.profiles),
        (before.settings, before.profiles)
    );
}
