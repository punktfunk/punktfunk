//! `ConnectPlan::for_dial` against a scratch config dir (see `common`).
#![cfg(any(target_os = "linux", windows))]

mod common;

use pf_client_core::orchestrate::{Connect, ConnectPlan, ConnectRequest, HostTarget, WhoPlays};
use pf_client_core::presets::{PresetsFile, SettingsOverlay, StreamPreset};
use pf_client_core::profiles::ProfilePick;
use pf_client_core::trust::{KnownHost, KnownHosts, Settings};
use std::path::Path;

/// Set on the child only: the scratch dir its body works in.
const CHILD_HOME: &str = "PF_DIAL_PLAN_TEST_HOME";

/// The plan a dial builds carries THIS DEVICE'S settings, with the host's bound preset
/// overlaid, not `Settings::default()`. The defaults are all plausible: the spec's
/// `bitrate_kbps: 0` means "host default", which the host reads as `DEFAULT_BITRATE_KBPS`. A
/// stream that ignores every setting looks exactly like a stream that is merely capped.
#[test]
fn the_plan_carries_resolved_settings_not_defaults() {
    common::in_scratch_home(
        "the_plan_carries_resolved_settings_not_defaults",
        CHILD_HOME,
        plan_in,
    );
}

/// The body, run in the child, whose config dir is the scratch one.
fn plan_in(_home: &Path) {
    // A device whose owner has set a bitrate, and a host bound to a preset that raises it
    // further: the two layers the spec has to carry.
    let globals = Settings {
        bitrate_kbps: 200_000,
        width: 2560,
        height: 1440,
        codec: "av1".into(),
        fullscreen_on_stream: false,
        ..Default::default()
    };
    globals.save();
    let mut catalog = PresetsFile {
        version: 1,
        presets: vec![StreamPreset {
            id: "aaaaaaaaaaaa".into(),
            name: "Game".into(),
            overrides: SettingsOverlay {
                bitrate_kbps: Some(750_000),
                ..Default::default()
            },
            ..StreamPreset::new("")
        }],
    };
    catalog.save().unwrap();
    let known = KnownHosts {
        hosts: vec![KnownHost {
            name: "Desk".into(),
            addr: "192.168.1.50".into(),
            port: 9777,
            fp_hex: "a".repeat(64),
            paired: true,
            preset_id: Some("aaaaaaaaaaaa".into()),
            clipboard_sync: true,
            profile: Some(ProfilePick {
                id: "saved".into(),
                display_name: "Kid".into(),
                remember: false,
                ..Default::default()
            }),
            ..Default::default()
        }],
    };
    KnownHosts::update(|stored| stored.hosts = known.hosts.clone()).unwrap();

    let req = ConnectRequest {
        host: HostTarget::from(&known.hosts[0]),
        ..ConnectRequest::default()
    };
    let fp = "a".repeat(64);
    let plan_for = |req: &ConnectRequest, who| {
        let mut connect = Connect::start(req.clone(), false, false).0;
        ConnectPlan::for_dial(&connect.dial(&fp, false, who)).unwrap()
    };

    // A card click: globals, with the BOUND preset's overrides on top.
    let plan = plan_for(&req, WhoPlays::default());
    assert_eq!(plan.settings.bitrate_kbps, 750_000, "preset override");
    assert_eq!((plan.settings.width, plan.settings.height), (2560, 1440));
    assert_eq!(plan.settings.codec, "av1");
    assert_eq!(plan.preset.as_ref().map(|p| p.name.as_str()), Some("Game"));
    assert!(plan.clipboard, "the host's own opt-in");
    // The saved pick rides until the picker's verdict replaces it, `None` included.
    assert_eq!(plan.profile.as_deref(), Some("saved"));
    let pick = |profile| WhoPlays {
        profile: Some(profile),
        ..WhoPlays::default()
    };
    let plan_pick = plan_for(&req, pick(Some("other".into())));
    assert_eq!(plan_pick.profile.as_deref(), Some("other"));
    let plan_none = plan_for(&req, pick(None));
    assert_eq!(plan_none.profile, None);
    // …and the spec the child actually runs from is those same settings.
    assert_eq!(plan.spec(plan.clipboard).settings, plan.settings);
    // The fullscreen policy rides the argv from the resolved settings, not a shell global.
    assert!(!plan.session_args().contains(&"--fullscreen".to_string()));

    // "Connect with ▸ Default settings" (`Some("")`) drops back to the globals, and the
    // flag still rides so the session agrees about which layer it is on.
    let defaults_req = ConnectRequest {
        preset: Some(String::new()),
        ..req.clone()
    };
    let plan = plan_for(&defaults_req, WhoPlays::default());
    assert_eq!(plan.settings.bitrate_kbps, 200_000, "back to the globals");
    assert_eq!(plan.preset, None);
    let args = plan.session_args();
    let i = args.iter().position(|a| a == "--preset").unwrap();
    assert_eq!(args[i + 1], "");
}
