//! The settings document, in punktfunk's shared shape.
//!
//! `settings.json` persists [`pf_client_core::trust::Settings`] — the same struct the desktop
//! shells, the session binary and the Android client write, and this client's in-memory
//! [`Settings`] is that struct too: ONE stored schema, presented by the shared gamepad shell,
//! which speaks `trust::Settings` natively and therefore needs no conversion at all. What lives
//! here is the rest — host records, row keys, the profile catalog and the launch merge.
//!
//! Anything punktfunk has no field for rides in `trust::Settings::extra`, a `#[serde(flatten)]`
//! map that every writer round-trips untouched. That is what keeps a client-only row — HDR
//! calibration, the audio route — from either being dropped by another client or forced into the
//! shared struct. Android's platform rows use the same mechanism.
//!
//! ⚠ Two in-memory views of one file can drift within a session. The shell re-reads through
//! `SettingsStore::load` before every mutation, and the menu reloads the document on every entry;
//! nothing here can enforce that.

use pf_client_core::trust;

use pf_client_core::presets;

use crate::core::model::{Persisted, DESKTOP_PIN_ID};
use crate::core::settings::ConsoleSettings;
use pf_client_core::trust::Settings;

/// The shell's copy of a host record: the shared half, verbatim.
pub fn to_shared_host(h: &crate::core::model::KnownHost) -> trust::KnownHost {
    h.shared.clone()
}

/// The shell's stable row key for a host: its pinned fingerprint, else `addr:port`
/// (`pf_console_ui::HostRow::key`, the desktop's rule — the two must agree or a link copied
/// on one client names nothing on the other).
///
/// Every host-scoped command the shell raises (Forget, Wake, Edit, the clipboard toggle)
/// carries this string and nothing else, so [`find_known`] has to invert it. That is the
/// whole reason both live here, ungated, where `task test` can actually run them.
pub fn host_key(fp_hex: &str, addr: &str, port: u16) -> String {
    if fp_hex.is_empty() {
        format!("{addr}:{port}")
    } else {
        fp_hex.to_string()
    }
}

/// [`host_key`] for a record this client holds.
pub fn known_host_key(h: &crate::core::model::KnownHost) -> String {
    host_key(&h.fp_hex, &h.addr, h.port)
}

/// The record a shell row key addresses, or `None` if it names no host this client knows.
///
/// A pinned-profile card's key is `<host key>\0<profile id>` (`console::model` mints one per pin
/// from `Persisted::profiles`). The card addresses its host, so the suffix is trimmed.
pub fn find_known(hosts: &[crate::core::model::KnownHost], key: &str) -> Option<usize> {
    let key = key.split('\0').next().unwrap_or(key);
    hosts.iter().position(|h| known_host_key(h) == key)
}

/// The store a library id belongs to — the `steam` of `steam:570`.
///
/// `GameEntry::id` is store-qualified by contract (see its doc); the shell prints this as the
/// card's store line. An id with no prefix yields the whole id rather than an empty string,
/// which reads as "unknown store" instead of a blank.
pub fn store_of(id: &str) -> &str {
    id.split_once(':').map_or(id, |(store, _)| store)
}

/// A pinned fingerprint as the lowercase hex the shell's rows and links carry.
pub fn hex(bytes: [u8; 32]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The inverse: a fingerprint the shell handed back, or `None` for anything that is not
/// exactly 32 bytes of hex.
///
/// Strict on purpose. This is the pin a session is verified against, so a short, odd-length or
/// non-hex string has to fail rather than silently produce a shorter key that would either be
/// rejected on the wire or — worse — compared against the wrong thing.
pub fn parse_fp(fp_hex: &str) -> Option<[u8; 32]> {
    if fp_hex.len() != 64 {
        return None;
    }
    let bytes: Vec<u8> = (0..64)
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(fp_hex.get(i..i + 2)?, 16).ok())
        .collect();
    bytes.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Host records reach the shell named and reachable, with `paired` following the fingerprint
    /// and the hex being the full 32 bytes.
    #[test]
    fn hosts_convert_for_the_shell() {
        let mut paired = crate::core::model::KnownHost {
            shared: trust::KnownHost {
                name: "desk".into(),
                addr: "192.168.1.5".into(),
                port: 47_989,
                mgmt_port: Some(47_990),
                ..Default::default()
            },
            ..Default::default()
        };
        paired.set_fingerprint([0xab; 32]);
        let h = to_shared_host(&paired);
        assert_eq!(
            (h.name.as_str(), h.addr.as_str(), h.port),
            ("desk", "192.168.1.5", 47_989)
        );
        assert_eq!(h.mgmt_port, Some(47_990));
        assert!(h.paired);
        assert_eq!(h.fp_hex, "ab".repeat(32), "32 bytes is 64 hex chars");
        assert_eq!(
            paired.fingerprint(),
            Some([0xab; 32]),
            "the pin decodes back"
        );
        // The record carries a stable id now, minted once: the same answer every call.
        assert!(h.id.is_some(), "a saved record has an id");
        assert_eq!(to_shared_host(&paired).id, h.id, "same host, same answer");

        let unpaired = crate::core::model::KnownHost {
            shared: trust::KnownHost {
                fp_hex: String::new(),
                paired: false,
                ..paired.shared.clone()
            },
            ..paired
        };
        let h = to_shared_host(&unpaired);
        assert!(!h.paired, "no fingerprint means not paired");
        assert!(h.fp_hex.is_empty());
    }

    /// The shell addresses hosts by row key alone, so every key this client mints must lead
    /// back to the record it came from — a miss is a Forget or a Wake that silently does
    /// nothing. Both spellings, and the pinned-card suffix the shell may append.
    #[test]
    fn row_keys_invert_to_their_host() {
        let mut paired = crate::core::model::KnownHost {
            shared: trust::KnownHost {
                name: "desk".into(),
                addr: "192.168.1.5".into(),
                port: 47_989,
                ..Default::default()
            },
            ..Default::default()
        };
        paired.set_fingerprint([0xab; 32]);
        let unpaired = crate::core::model::KnownHost {
            shared: trust::KnownHost {
                name: "typed".into(),
                addr: "10.0.0.9".into(),
                port: 47_989,
                ..Default::default()
            },
            ..Default::default()
        };
        let hosts = vec![paired.clone(), unpaired.clone()];

        assert_eq!(
            known_host_key(&paired),
            "ab".repeat(32),
            "paired keys on its pin"
        );
        assert_eq!(
            known_host_key(&unpaired),
            "10.0.0.9:47989",
            "unpaired keys on addr:port"
        );
        assert_eq!(find_known(&hosts, &known_host_key(&paired)), Some(0));
        assert_eq!(find_known(&hosts, &known_host_key(&unpaired)), Some(1));
        // A pinned profile card rides its host's key behind a NUL.
        let pinned = format!("{}\0work", known_host_key(&paired));
        assert_eq!(
            find_known(&hosts, &pinned),
            Some(0),
            "the card resolves to its host"
        );
        assert_eq!(find_known(&hosts, "nothing"), None);
    }

    /// The pin the shell hands back has to survive the round trip exactly, and anything that
    /// is not a whole fingerprint has to be refused rather than truncated — this is the value
    /// a session is verified against.
    #[test]
    fn fingerprints_round_trip_and_refuse_junk() {
        let fp = [0xab; 32];
        assert_eq!(parse_fp(&hex(fp)), Some(fp));
        assert_eq!(parse_fp(""), None, "an unpaired row carries no pin");
        assert_eq!(
            parse_fp(&"ab".repeat(31)),
            None,
            "62 hex chars is not a fingerprint"
        );
        assert_eq!(parse_fp(&"zz".repeat(32)), None, "not hex at all");
    }

    /// The card's store line comes off the id, and an id without a prefix must not read blank.
    #[test]
    fn store_comes_off_the_id() {
        assert_eq!(store_of("steam:570"), "steam");
        assert_eq!(store_of("custom:my-thing"), "custom");
        assert_eq!(store_of("bare"), "bare");
    }
}

/// The index of the record a row, a launch or a dial names, by the rule every punktfunk client
/// keeps (`trust::KnownHosts::resolve_index`): the record pinned to `fp_hex`, else the unpinned
/// placeholder at `addr:port`, never a record pinned to another fingerprint. A dual-boot box's
/// two systems share one address. An empty `fp_hex` takes the record saved at the address.
pub fn resolve(
    hosts: &[crate::core::model::KnownHost],
    fp_hex: &str,
    addr: &str,
    port: u16,
) -> Option<usize> {
    let known = trust::KnownHosts {
        hosts: hosts.iter().map(to_shared_host).collect(),
    };
    known.resolve_index(Some(fp_hex).filter(|fp| !fp.is_empty()), addr, port)
}

/// The settings one launch runs with: the global document with the resolved profile applied
/// — one-off ?? per-title ?? host default, the shared resolver's own precedence — then this
/// console's caps. The single merge point every launch goes through. The host is the record
/// [`resolve`] finds.
pub fn launch_settings(
    state: &Persisted,
    fp_hex: &str,
    addr: &str,
    port: u16,
    launch: Option<&str>,
    one_off: Option<&str>,
) -> Settings {
    let id = launch.unwrap_or(DESKTOP_PIN_ID);
    let host = resolve(&state.known_hosts, fp_hex, addr, port).map(|i| &state.known_hosts[i]);
    let per_title = host.and_then(|h| h.game_profile(id));
    let bound = host.and_then(|h| h.preset_id.as_deref());
    let catalog = presets::PresetsFile {
        version: presets::PRESETS_VERSION,
        presets: state.profiles.clone(),
    };
    let profile = trust::resolve_preset(&catalog, bound, per_title, one_off);
    let global = &state.settings;
    let mut settings = profile
        .as_ref()
        .map_or_else(|| global.clone(), |p| p.overrides.apply(global));
    settings.clamp_to_caps();
    settings
}

/// Point a host's default at a catalog profile, or clear it. Refuses an id the catalog does not
/// hold: the record must never name a profile nothing resolves. Reports whether it changed.
pub fn bind_host_profile(state: &mut Persisted, key: &str, profile_id: Option<String>) -> bool {
    if let Some(id) = &profile_id {
        if !state.profiles.iter().any(|p| p.id == *id) {
            tracing::warn!(%id, "bind to a profile this document does not hold");
            return false;
        }
    }
    let Some(i) = find_known(&state.known_hosts, key) else {
        tracing::warn!(%key, "profile bind for an unknown host");
        return false;
    };
    let host = &mut state.known_hosts[i];
    if host.preset_id == profile_id {
        return false;
    }
    host.preset_id = profile_id;
    true
}

/// Pin or unpin one profile card on a host. Appends in press order; idempotent, so a repeat
/// inside one refresh cannot double a card. Reports whether it changed.
pub fn set_pin(state: &mut Persisted, key: &str, profile_id: String, pin: bool) -> bool {
    let Some(i) = find_known(&state.known_hosts, key) else {
        tracing::warn!(%key, "pin toggle for an unknown host");
        return false;
    };
    let pins = &mut state.known_hosts[i].pinned_presets;
    let had = pins.contains(&profile_id);
    if pin && !had {
        pins.push(profile_id);
    } else if !pin && had {
        pins.retain(|id| *id != profile_id);
    } else {
        return false;
    }
    true
}

/// Drop one profile and every binding or pin that named it: the record never names a profile
/// nothing resolves. Reports whether it changed.
pub fn delete_profile(state: &mut Persisted, id: &str) -> bool {
    let before = state.profiles.len();
    state.profiles.retain(|p| p.id != id);
    if state.profiles.len() == before {
        return false;
    }
    for h in &mut state.known_hosts {
        if h.preset_id.as_deref() == Some(id) {
            h.preset_id = None;
        }
        h.game_presets.retain(|_, p| p != id);
        h.pinned_presets.retain(|p| p != id);
    }
    true
}

/// Once per document, on a client whose default document plays in Desktop mouse mode, bring the
/// document to it: a stored Capture turns Desktop, and each profile still exactly as older builds
/// seeded it for a new host's Desktop card goes, with its bindings. A seed is named `Desktop` or
/// `Desktop N`, overrides the mouse mode to desktop and nothing else, and is named by no binding
/// but a `DESKTOP_PIN_ID` one. Other profiles keep their mouse mode. On any other client the
/// document stays as it is. Reports whether the document changed.
pub fn migrate_mouse_mode(state: &mut Persisted) -> bool {
    let desktop = trust::MouseMode::Desktop.as_name();
    if crate::core::settings::default_document().mouse_mode != desktop {
        return false;
    }
    if std::mem::replace(&mut state.mouse_mode_migrated, true) {
        return false;
    }
    if state.settings.mouse_mode == trust::MouseMode::Capture.as_name() {
        state.settings.mouse_mode = desktop.into();
    }
    let seed = presets::SettingsOverlay {
        mouse_mode: Some(desktop.into()),
        ..Default::default()
    };
    let seeds: Vec<String> = state
        .profiles
        .iter()
        .filter(|p| {
            let named = p.name == "Desktop"
                || p.name
                    .strip_prefix("Desktop ")
                    .is_some_and(|n| n.parse::<u32>().is_ok());
            let untouched = p.overrides == seed && p.accent.is_none() && p.extra.is_empty();
            let desktop_only = state.known_hosts.iter().all(|h| {
                h.preset_id.as_deref() != Some(p.id.as_str())
                    && !h.pinned_presets.contains(&p.id)
                    && h.game_presets
                        .iter()
                        .all(|(game, id)| *id != p.id || game == DESKTOP_PIN_ID)
            });
            named && untouched && desktop_only
        })
        .map(|p| p.id.clone())
        .collect();
    for id in &seeds {
        delete_profile(state, id);
    }
    true
}

#[cfg(test)]
mod launch_tests {
    use super::*;
    use pf_client_core::presets::StreamPreset;

    /// The one host every test in here uses, at the address they all assert against.
    fn host_record() -> crate::core::model::KnownHost {
        crate::core::model::KnownHost {
            shared: trust::KnownHost {
                addr: "10.0.0.2".into(),
                port: 47989,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn state_with(
        profile: StreamPreset,
        bind: impl FnOnce(&mut crate::core::model::KnownHost),
    ) -> Persisted {
        let mut host = host_record();
        bind(&mut host);
        let mut state = Persisted::default();
        state.known_hosts.push(host);
        state.profiles.push(profile);
        state
    }

    /// The gamepad shell's two profile writes: a pin toggles once per press and a card key
    /// (`host\0profile`) addresses the host; the default bind refuses an unknown profile.
    #[test]
    fn pins_and_host_bindings_write_the_record_once() {
        let profile = StreamPreset::new("Work");
        let pid = profile.id.clone();
        let mut state = state_with(profile, |_| {});
        let key = known_host_key(&state.known_hosts[0]);
        assert!(set_pin(&mut state, &key, pid.clone(), true));
        assert!(
            !set_pin(&mut state, &key, pid.clone(), true),
            "a repeat is a no-op"
        );
        assert_eq!(state.known_hosts[0].pinned_presets, vec![pid.clone()]);
        let card_key = format!("{key}\0{pid}");
        assert!(set_pin(&mut state, &card_key, pid.clone(), false));
        assert!(state.known_hosts[0].pinned_presets.is_empty());
        assert!(!bind_host_profile(&mut state, &key, Some("nothing".into())));
        assert!(bind_host_profile(&mut state, &key, Some(pid.clone())));
        assert_eq!(
            state.known_hosts[0].preset_id.as_deref(),
            Some(pid.as_str())
        );
        assert!(bind_host_profile(&mut state, &key, None));
        assert!(
            !set_pin(&mut state, "10.9.9.9:1", pid, true),
            "unknown host"
        );
    }

    /// Deleting a profile takes its default bind, title bind and pin with it; an unknown id
    /// changes nothing.
    #[test]
    fn deleting_a_profile_clears_every_name_of_it() {
        let profile = StreamPreset::new("Work");
        let pid = profile.id.clone();
        let mut state = state_with(profile, |h| {
            h.preset_id = Some(pid.clone());
            h.bind_game_preset("doom", Some(&pid));
            h.pinned_presets.push(pid.clone());
        });
        assert!(!delete_profile(&mut state, "nothing"));
        assert!(delete_profile(&mut state, &pid));
        assert!(state.profiles.is_empty());
        let h = &state.known_hosts[0];
        assert!(h.preset_id.is_none());
        assert!(h.game_presets.is_empty());
        assert!(h.pinned_presets.is_empty());
    }

    /// A client whose default document captures the mouse never migrates: no Capture turns
    /// Desktop, no seed goes, and the marker stays unwritten.
    #[test]
    fn a_capture_default_keeps_the_mouse_mode() {
        let mut seed = StreamPreset::new("Desktop");
        seed.overrides.mouse_mode = Some("desktop".into());
        let mut state = state_with(seed, |_| {});
        state.settings.mouse_mode = "capture".into();
        let before = state.clone();
        assert!(!migrate_mouse_mode(&mut state));
        assert_eq!(state, before);
        assert!(serde_json::to_value(&state)
            .unwrap()
            .get("mouse_mode_migrated")
            .is_none());
    }

    /// A title binding beats the host's default; a dangling id falls through to it.
    #[test]
    fn launch_follows_the_shared_precedence() {
        let mut title_profile = StreamPreset::new("Doom");
        title_profile.overrides.bitrate_kbps = Some(12_000);
        let tid = title_profile.id.clone();
        let mut host_profile = StreamPreset::new("Work");
        host_profile.overrides.bitrate_kbps = Some(34_000);
        let hid = host_profile.id.clone();
        let mut state = state_with(title_profile, |h| {
            h.bind_game_preset("doom", Some(&tid));
        });
        state.profiles.push(host_profile);
        state.known_hosts[0].preset_id = Some(hid);

        let doom = launch_settings(&state, "", "10.0.0.2", 47989, Some("doom"), None);
        assert_eq!(doom.bitrate_kbps, 12_000);
        let other = launch_settings(&state, "", "10.0.0.2", 47989, Some("quake"), None);
        assert_eq!(
            other.bitrate_kbps, 34_000,
            "the host default covers an unbound title"
        );

        state.known_hosts[0].bind_game_preset("doom", Some("gone"));
        let dangling = launch_settings(&state, "", "10.0.0.2", 47989, Some("doom"), None);
        assert_eq!(
            dangling.bitrate_kbps, 34_000,
            "a dangling title binding falls back to the host default"
        );
    }

    /// At a dual-boot box's address, a launch takes the bindings of the system its pin names,
    /// not the first record saved there.
    #[test]
    fn a_launch_takes_the_bindings_of_the_system_it_names() {
        let mut work = StreamPreset::new("Work");
        work.overrides.bitrate_kbps = Some(34_000);
        let pid = work.id.clone();
        let mut state = state_with(work, |h| h.set_fingerprint([1; 32]));
        let mut other = host_record();
        other.set_fingerprint([2; 32]);
        other.preset_id = Some(pid);
        state.known_hosts.push(other);
        let global = state.settings.bitrate_kbps;
        let launch =
            |fp: u8| launch_settings(&state, &hex([fp; 32]), "10.0.0.2", 47989, None, None);
        assert_eq!(launch(2).bitrate_kbps, 34_000);
        assert_eq!(launch(1).bitrate_kbps, global);
    }

    /// A preset's host screen survives the document and is what the launch asks for; the
    /// global document holds none.
    #[test]
    fn a_presets_host_screen_reaches_the_launch() {
        use punktfunk_core::quic::v2::hello::ScreenWish;
        let mut profile = StreamPreset::new("Couch");
        profile.overrides.host_screen = Some("second".into());
        let pid = profile.id.clone();
        let state = state_with(profile, |h| h.preset_id = Some(pid));
        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(json["profiles"][0]["overrides"]["host_screen"], "second");
        assert!(json["settings"].get("host_screen").is_none());
        let back: Persisted = serde_json::from_value(json).unwrap();

        let wish = |launch| {
            ScreenWish::parse(
                &launch_settings(&back, "", "10.0.0.2", 47989, launch, None).host_screen,
            )
        };
        assert_eq!(wish(None), Some(ScreenWish::Second));
        assert_eq!(
            wish(Some("doom")),
            Some(ScreenWish::Second),
            "a title without its own preset"
        );
        assert_eq!(ScreenWish::parse(&back.settings.host_screen), None);
    }
}
