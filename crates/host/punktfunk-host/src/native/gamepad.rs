//! Virtual-gamepad backend selection for the native host session.
//!
//! [`pick_gamepad`] maps client [`GamepadPref`] plus `PUNKTFUNK_GAMEPAD` onto a backend this
//! host can build (compile-time OS flags). [`resolve_gamepad`] is the session shell: env, logs,
//! and the runtime degrades. [`resolve_pad_kind`] is the same ladder for one mixed-type pad
//! (no Auto/env). [`route_decision`] pins a live pad to its owning manager so a later declared
//! kind cannot duplicate it.
//!
//! `degrade_if_no_uhid`, `degrade_steam_on_conflict` and `warn_if_ds_inhibit_storm` are
//! cfg-split linux/other; `degrade_xbox_identity` and `degrade_missing_driver_identity`
//! windows/other. One OS's clippy does not see the other's copies; re-verify there when those
//! arms change.

use super::*;

/// Pin a pad to one manager for its lifetime.
///
/// A live device stays in `owner` even if `declared` later changes — never a second device
/// in another manager. `declared` is used only on create. Removal routes to `owner` so the
/// right device is torn down, then clears ownership.
pub(super) fn route_decision(
    owner: Option<GamepadPref>,
    declared: GamepadPref,
    present: bool,
) -> (GamepadPref, Option<GamepadPref>) {
    match (owner, present) {
        (Some(k), true) => (k, Some(k)),
        (Some(k), false) => (k, None),
        (None, true) => (declared, Some(declared)),
        (None, false) => (declared, None),
    }
}

/// Same platform + UHID/Steam degrades as [`resolve_gamepad`], without Auto/env.
/// A per-pad declaration is always a concrete kind.
pub(super) fn resolve_pad_kind(kind: GamepadPref, steam_force: bool) -> GamepadPref {
    let chosen = pick_gamepad(
        kind,
        None,
        cfg!(target_os = "linux"),
        cfg!(target_os = "windows"),
        cfg!(target_os = "macos"),
    );
    degrade_missing_driver_identity(degrade_xbox_identity(degrade_steam_on_conflict(
        degrade_if_no_uhid(chosen),
        steam_force,
    )))
}

/// Session backend from client `pref`, then `PUNKTFUNK_GAMEPAD` under Auto, then Xbox 360.
///
/// `linux`/`windows`/`macos` are the host OS. Every kind has a Linux and a Windows backend, the
/// two Switch 2 pads folding to the Switch Pro on Windows. Steam Controller 2 is Linux usbip
/// (UHID its fallback) and Windows DEVTYPE_TRITON; the SC2 Puck has a native Linux identity and
/// folds onto the wired one on Windows. macOS builds only what GameController allows virtual:
/// the Nintendo pads fold to the Switch Pro, every other kind to DualSense, and its Xbox 360 is
/// the Xbox Wireless pad. Other wishes fold to Xbox 360 (never an error — a session without rich
/// pads still streams).
///
/// Compile-time OS flags only. The Windows XUSB backend un-varies Xbox identity at runtime;
/// that fold is [`degrade_xbox_identity`], not this function.
pub(super) fn pick_gamepad(
    pref: GamepadPref,
    env: Option<&str>,
    linux: bool,
    windows: bool,
    macos: bool,
) -> GamepadPref {
    let want = match pref {
        GamepadPref::Auto => env
            .and_then(GamepadPref::from_name)
            .unwrap_or(GamepadPref::Auto),
        explicit => explicit,
    };
    match want {
        GamepadPref::DualSense if linux || windows => GamepadPref::DualSense,
        GamepadPref::DualShock4 if linux || windows => GamepadPref::DualShock4,
        GamepadPref::XboxOne if linux || windows => GamepadPref::XboxOne,
        // Linux: uinput `045E:0B00`, the one Xbox identity whose paddles SDL maps.
        GamepadPref::XboxElite if linux || windows => GamepadPref::XboxElite,
        GamepadPref::SteamDeck if linux => GamepadPref::SteamDeck,
        GamepadPref::SteamController if linux || windows => GamepadPref::SteamController,
        GamepadPref::SteamDeck if windows => GamepadPref::SteamDeck,
        GamepadPref::DualSenseEdge if linux || windows => GamepadPref::DualSenseEdge,
        // Linux UHID hid-nintendo (≥ 5.16); Windows UMDF device type 8.
        GamepadPref::SwitchPro if linux || windows => GamepadPref::SwitchPro,
        // Linux: 28DE:1302 over usbip, UHID fallback; no kernel driver, Steam Input reads hidraw.
        GamepadPref::SteamController2 if linux => GamepadPref::SteamController2,
        GamepadPref::SteamController2 if windows => GamepadPref::SteamController2,
        // 28DE:1304's seven interfaces have a native Linux synthesis only.
        GamepadPref::SteamController2Puck if linux => GamepadPref::SteamController2Puck,
        // Windows needs none: the dongle PIDs are client-side transports, and Steam treats the
        // wired PID as the canonical controller (triton_proto.rs), so a Puck pad folds onto the
        // same 28DE:1302 pad a cabled one mints. That descriptor declares 0x79, so the client's
        // forwarded connect edge stays legal on it.
        GamepadPref::SteamController2Puck if windows => GamepadPref::SteamController2,
        // Linux UHID, read by SDL and Steam through hidraw; Windows UMDF device types 9–14.
        GamepadPref::EightBitDoUltimate2 if linux || windows => GamepadPref::EightBitDoUltimate2,
        GamepadPref::EightBitDoPro2 if linux || windows => GamepadPref::EightBitDoPro2,
        GamepadPref::EightBitDoPro3 if linux || windows => GamepadPref::EightBitDoPro3,
        GamepadPref::HoripadSteam if linux || windows => GamepadPref::HoripadSteam,
        GamepadPref::JoyConPair if linux || windows => GamepadPref::JoyConPair,
        // usbip on Linux: SDL and Steam read these through libusb, which a UMDF HID devnode lacks.
        GamepadPref::Switch2Pro if linux => GamepadPref::Switch2Pro,
        GamepadPref::Switch2GameCube if linux => GamepadPref::Switch2GameCube,
        GamepadPref::Switch2Pro | GamepadPref::Switch2GameCube if windows => GamepadPref::SwitchPro,
        // macOS: `IOHIDUserDevice` identities GameController lists as allowed virtual.
        GamepadPref::DualSense
        | GamepadPref::DualSenseEdge
        | GamepadPref::DualShock4
        | GamepadPref::XboxOne
        | GamepadPref::XboxElite
        | GamepadPref::SwitchPro
            if macos =>
        {
            want
        }
        GamepadPref::JoyConPair | GamepadPref::Switch2Pro | GamepadPref::Switch2GameCube
            if macos =>
        {
            GamepadPref::SwitchPro
        }
        GamepadPref::Auto | GamepadPref::Xbox360 => GamepadPref::Xbox360,
        // No other identity is allowed virtual on macOS; DualSense keeps touchpad, motion, lights.
        _ if macos => GamepadPref::DualSense,
        _ => GamepadPref::Xbox360,
    }
}

/// Fold a pad whose transport is missing *now*: a Switch 2 pad without `vhci_hcd` to the Switch
/// Pro, then UHID backends without a writable `/dev/uhid` to the uinput Xbox 360 pad. Opens and
/// drops the char device — no `UHID_CREATE2`, so nothing is created. No-op off Linux.
#[cfg(target_os = "linux")]
fn degrade_if_no_uhid(chosen: GamepadPref) -> GamepadPref {
    let chosen = match chosen {
        GamepadPref::Switch2Pro | GamepadPref::Switch2GameCube
            if !crate::inject::switch2_usbip::available() =>
        {
            tracing::warn!(
                wanted = chosen.as_str(),
                "vhci_hcd not loaded — falling back to the Switch Pro pad"
            );
            GamepadPref::SwitchPro
        }
        other => other,
    };
    let needs_uhid = matches!(
        chosen,
        GamepadPref::DualSense
            | GamepadPref::DualSenseEdge
            | GamepadPref::DualShock4
            | GamepadPref::SteamDeck
            | GamepadPref::SteamController
            | GamepadPref::SteamController2
            | GamepadPref::SteamController2Puck
            | GamepadPref::SwitchPro
            | GamepadPref::EightBitDoUltimate2
            | GamepadPref::EightBitDoPro2
            | GamepadPref::EightBitDoPro3
            | GamepadPref::HoripadSteam
            | GamepadPref::JoyConPair
    );
    // A Steam Controller attaches over usbip first; UHID is only its fallback.
    let on_usbip = matches!(
        chosen,
        GamepadPref::SteamController
            | GamepadPref::SteamController2
            | GamepadPref::SteamController2Puck
    ) && crate::inject::switch2_usbip::available();
    if needs_uhid && !on_usbip && !uhid_reachable() {
        tracing::warn!(
            wanted = chosen.as_str(),
            "/dev/uhid not writable — falling back to the X-Box 360 pad"
        );
        return GamepadPref::Xbox360;
    }
    chosen
}

/// Can this host make a uhid pad? A seat that can't write `/dev/uhid` asks the supervisor's
/// broker, so its socket is what counts there; any other host opens `/dev/uhid` (and drops it:
/// nothing is created).
#[cfg(target_os = "linux")]
fn uhid_reachable() -> bool {
    if crate::inject::pad_broker::brokered(std::path::Path::new("/dev/uhid")) {
        return std::path::Path::new(pf_paths::seat::PADS_SOCKET).exists();
    }
    std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/uhid")
        .is_ok()
}

#[cfg(not(target_os = "linux"))]
fn degrade_if_no_uhid(chosen: GamepadPref) -> GamepadPref {
    chosen
}

/// `true` when `steamos-manager` is running (`comm` is 15 chars — the name fits exactly) and
/// SELinux is enforcing (`enforce` reads `1`). Both required: permissive logs one denial per
/// walk; without steamos-manager there is no ds_inhibit.
#[cfg(target_os = "linux")]
fn ds_inhibit_storm_risk(proc_root: &std::path::Path, enforce: &std::path::Path) -> bool {
    let enforcing = std::fs::read_to_string(enforce).is_ok_and(|v| v.trim() == "1");
    if !enforcing {
        return false;
    }
    std::fs::read_dir(proc_root)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            std::fs::read_to_string(e.path().join("comm"))
                .is_ok_and(|c| c.trim() == "steamos-manager")
        })
}

/// Warn once when a hid-playstation pad would trip Valve's ds_inhibit walk under SELinux.
///
/// `steamos-manager` walks `/proc/*/fd/` on every hidraw open/close (no VID/PID filter).
/// Under enforcing that walk is denied; `setroubleshootd` can amplify it into a stall.
/// Warn-only: a per-pad fold has no wire channel (`Welcome::gamepad` is the session default)
/// and would strip DualSense here. The fix is the shipped SELinux drop-in; this cannot see
/// the policy store (root-only), so it still fires after install. Audit
/// `comm="tokio-rt-worker"` is steamos-manager — check `scontext=`.
#[cfg(target_os = "linux")]
fn warn_if_ds_inhibit_storm(chosen: GamepadPref) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static ONCE: AtomicBool = AtomicBool::new(true);
    // hid-playstation backends. The kernel's own DS5/DS4 touchpad path selects them; descriptor
    // shaping cannot duck it.
    let playstation = matches!(
        chosen,
        GamepadPref::DualSense | GamepadPref::DualSenseEdge | GamepadPref::DualShock4
    );
    if !playstation
        || !ds_inhibit_storm_risk(
            std::path::Path::new("/proc"),
            std::path::Path::new("/sys/fs/selinux/enforce"),
        )
        || !ONCE.swap(false, Ordering::Relaxed)
    {
        return;
    }
    tracing::warn!(
        gamepad = chosen.as_str(),
        "steamos-manager is running and SELinux is enforcing — its ds_inhibit scans /proc on \
         every open/close of this pad's hidraw, the scan is denied at hundreds of AVCs/sec, and \
         setroubleshootd can amplify that into a box-wide stall that starves the stream. Install \
         the shipped SELinux drop-in (`sudo punktfunk-sysext reapply`, or `sudo semodule -i \
         /usr/share/punktfunk/selinux/punktfunk-ds-inhibit.cil`) — harmless if already installed. \
         Masking setroubleshootd (`sudo systemctl mask --now setroubleshootd`) hardens the box \
         against any audit flood. Details: packaging/bazzite/README.md."
    );
}

#[cfg(not(target_os = "linux"))]
fn warn_if_ds_inhibit_storm(_chosen: GamepadPref) {}

/// Valve product id (`28DE:xxxx`) a virtual Steam backend must not duplicate. Only the Deck:
/// a Deck host's own controls plus a virtual Deck confuse Steam Input. Steam drives several
/// Steam Controllers or Pucks side by side, so a host's own pad never folds a streamed one.
#[cfg(target_os = "linux")]
fn steam_backend_product(pref: GamepadPref) -> Option<u16> {
    match pref {
        GamepadPref::SteamDeck => Some(0x1205),
        _ => None,
    }
}

/// True if a physical Valve device with this exact product id is already attached.
///
/// Match VID **and** PID: a physical SC2 (`28DE:1302`) must not block a virtual Deck
/// (`28DE:1205`) — Steam Input drives distinct controllers side by side.
///
/// HID dirs are `BUS:VID:PID.INST`. Skip our own pads (`HID_UNIQ=FVPF…`,
/// [`steam_proto::deck_serial`](crate::inject::steam_proto::deck_serial)). Skip
/// `/devices/virtual/` and `vhci_hcd`: usbip/gadget presents a real USB device, so a
/// detaching or concurrent session pad would look physical and fold the next Deck session.
#[cfg(target_os = "linux")]
fn physical_steam_product_present(product: u16) -> bool {
    let needle = format!(":28DE:{product:04X}");
    let Ok(entries) = std::fs::read_dir("/sys/bus/hid/devices") else {
        return false;
    };
    entries.flatten().any(|e| {
        if !e.file_name().to_string_lossy().contains(&needle) {
            return false;
        }
        if std::fs::read_to_string(e.path().join("uevent"))
            .is_ok_and(|u| u.lines().any(|l| l.starts_with("HID_UNIQ=FVPF")))
        {
            return false;
        }
        match std::fs::read_link(e.path()) {
            Ok(target) => {
                let t = target.to_string_lossy();
                !t.contains("/virtual/") && !t.contains("vhci_hcd")
            }
            Err(_) => true,
        }
    })
}

/// Fold a virtual Deck to DualSense when the host has a Deck controller of its own.
/// `forced` (`PUNKTFUNK_STEAM_FORCE=1`) keeps it, on a host with no competing Steam Input.
#[cfg(target_os = "linux")]
fn degrade_steam_on_conflict(chosen: GamepadPref, forced: bool) -> GamepadPref {
    let Some(product) = steam_backend_product(chosen) else {
        return chosen;
    };
    if !forced && physical_steam_product_present(product) {
        let conflict = format!("28DE:{product:04X}");
        tracing::warn!(
            wanted = chosen.as_str(),
            conflict = conflict.as_str(),
            "the host has a Steam Deck controller of its own and Steam Input confuses two Decks — \
             falling back to DualSense (set PUNKTFUNK_STEAM_FORCE=1 to override)"
        );
        return degrade_if_no_uhid(GamepadPref::DualSense);
    }
    chosen
}

#[cfg(not(target_os = "linux"))]
fn degrade_steam_on_conflict(chosen: GamepadPref, _forced: bool) -> GamepadPref {
    chosen
}

/// Fold Xbox One / Elite to 360 when [`windows_xbox_hid`] picks XUSB.
/// The XUSB companion has one fixed 360 identity; folding here keeps the `Welcome` echo honest.
/// No-op off Windows: `XboxOne` and `XboxElite` are uinput identities there.
#[cfg(target_os = "windows")]
fn degrade_xbox_identity(chosen: GamepadPref) -> GamepadPref {
    if matches!(chosen, GamepadPref::XboxOne | GamepadPref::XboxElite) && !windows_xbox_hid() {
        tracing::warn!(
            wanted = chosen.as_str(),
            "the XUSB backend has one fixed X-Box 360 identity — falling back to the 360 pad"
        );
        return GamepadPref::Xbox360;
    }
    chosen
}

#[cfg(not(target_os = "windows"))]
fn degrade_xbox_identity(chosen: GamepadPref) -> GamepadPref {
    chosen
}

/// UMDF identities newer than the first driver package, with the INF model token each needs. One
/// package carries both Joy-Con halves, so the left one stands for the pair.
#[cfg(target_os = "windows")]
const DRIVER_IDENTITIES: [(GamepadPref, &str); 9] = [
    (GamepadPref::SteamController, "pf_steamcontroller"),
    (GamepadPref::SwitchPro, "pf_switchpro"),
    (GamepadPref::EightBitDoUltimate2, "pf_8bitdo_ultimate2"),
    (GamepadPref::EightBitDoPro2, "pf_8bitdo_pro2"),
    (GamepadPref::EightBitDoPro3, "pf_8bitdo_pro3"),
    (GamepadPref::HoripadSteam, "pf_horipad_steam"),
    (GamepadPref::JoyConPair, "pf_joycon_left"),
    (GamepadPref::SteamController2, "pf_triton"),
    (GamepadPref::SteamController2Puck, "pf_triton"),
];

/// Fold an identity to the 360 pad when no driver-store package declares its hardware id. An
/// older package cannot bind that devnode, so the pad would sit dead in Device Manager.
#[cfg(target_os = "windows")]
fn degrade_missing_driver_identity(chosen: GamepadPref) -> GamepadPref {
    static STAGED: std::sync::OnceLock<[bool; DRIVER_IDENTITIES.len()]> =
        std::sync::OnceLock::new();
    let Some(i) = DRIVER_IDENTITIES.iter().position(|(k, _)| *k == chosen) else {
        return chosen;
    };
    let staged = STAGED.get_or_init(|| {
        DRIVER_IDENTITIES.map(|(_, hwid)| crate::windows::install::store_declares_hwid(hwid))
    });
    if !staged[i] {
        tracing::warn!(
            wanted = chosen.as_str(),
            fix = "reinstall the host with its controller drivers",
            "the installed controller driver predates this pad — falling back to the X-Box 360 \
             pad"
        );
        return GamepadPref::Xbox360;
    }
    chosen
}

#[cfg(not(target_os = "windows"))]
fn degrade_missing_driver_identity(chosen: GamepadPref) -> GamepadPref {
    chosen
}

/// Build Xbox-family pads as HID ([`crate::inject::xbox_windows`]) instead of XUSB
/// ([`crate::inject::gamepad`]). Windows only; decided once per process by [`xbox_backend_hid`]
/// from the process's [`HostKnobs::xbox_backend`], and logged.
///
/// An XUSB pad is shaped as a wired 360 pad: XInput reads it, and its `IG_00` HID view is what
/// makes SDL and Steam notice it arrive. HID plus inbox `xinputhid` is a superset, but without
/// that filter (Windows Server) XInput cannot see the HID pad at all.
///
/// The two backends are mutually exclusive per pad: both would be two controllers for one pair
/// of hands. Read by both input planes (`Pads::handle` and `gamestream::control::SessionPads`).
#[cfg(target_os = "windows")]
pub(crate) fn windows_xbox_hid() -> bool {
    static HID: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HID.get_or_init(|| {
        let env = HostKnobs::get().xbox_backend.as_deref();
        let xinputhid = crate::inject::xbox_windows::xinputhid_registered();
        let hid = xbox_backend_hid(env, xinputhid);
        tracing::info!(
            backend = if hid { "hid" } else { "xusb" },
            env = env.unwrap_or(""),
            xinputhid,
            "virtual Xbox pad backend"
        );
        hid
    })
}

/// `PUNKTFUNK_XBOX_BACKEND` (`hid` / `xusb`) wins; unset or unrecognised follows `xinputhid`.
/// Without that filter the HID pad sits on the unfiltered line, where XInput cannot see it.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn xbox_backend_hid(env: Option<&str>, xinputhid: bool) -> bool {
    match env.map(str::trim) {
        Some(v) if v.eq_ignore_ascii_case("xusb") => false,
        Some(v) if v.eq_ignore_ascii_case("hid") => true,
        _ => xinputhid,
    }
}

/// Settings/logging shell around [`pick_gamepad`]. Always concrete: `Welcome` reports what we drive.
/// `steam_force` is the session's `PUNKTFUNK_STEAM_FORCE`.
pub(super) fn resolve_gamepad(pref: GamepadPref, steam_force: bool) -> GamepadPref {
    let env = pf_host_config::config().gamepad.clone();
    let chosen = pick_gamepad(
        pref,
        env.as_deref(),
        cfg!(target_os = "linux"),
        cfg!(target_os = "windows"),
        cfg!(target_os = "macos"),
    );
    let chosen = degrade_if_no_uhid(chosen);
    let chosen = degrade_steam_on_conflict(chosen, steam_force);
    let chosen = degrade_xbox_identity(chosen);
    let chosen = degrade_missing_driver_identity(chosen);
    warn_if_ds_inhibit_storm(chosen);
    match pref {
        GamepadPref::Auto => {
            // The Default gamepad row did not produce `chosen` (typo, or a DualSense wish with
            // no UHID): log it.
            if let Some(env) = env.as_deref() {
                if GamepadPref::from_name(env) != Some(chosen) {
                    tracing::warn!(
                        env,
                        chosen = chosen.as_str(),
                        "Default gamepad (PUNKTFUNK_GAMEPAD) unrecognized or unavailable — \
                         falling back"
                    );
                }
            }
            tracing::info!(gamepad = chosen.as_str(), "gamepad backend (client: auto)")
        }
        want if want == chosen => {
            tracing::info!(gamepad = chosen.as_str(), "honoring client gamepad request")
        }
        want => tracing::warn!(
            requested = want.as_str(),
            chosen = chosen.as_str(),
            "client-requested gamepad backend unavailable — falling back"
        ),
    }
    chosen
}

/// Whether this session's virtual pads play. A macOS pad is box-wide and plays into whichever
/// login session holds the console, so it rests while another one does. A Linux pad stays on
/// another user's desk, marked gamepad-only; Windows follows the console.
pub(crate) fn pads_play() -> bool {
    !cfg!(target_os = "macos") || crate::inject::desk_is_ours()
}

#[cfg(test)]
mod tests {
    use super::{pick_gamepad, route_decision, xbox_backend_hid};
    use punktfunk_core::config::GamepadPref;

    /// The env override wins either way; otherwise HID only where `xinputhid` can promote it.
    #[test]
    fn xbox_backend_follows_xinputhid_unless_overridden() {
        assert!(xbox_backend_hid(None, true));
        assert!(!xbox_backend_hid(None, false), "no xinputhid → XUSB");
        assert!(!xbox_backend_hid(Some(" XUSB "), true));
        assert!(xbox_backend_hid(Some("hid"), false), "operator forces HID");
        assert!(
            !xbox_backend_hid(Some("hdi"), false),
            "a typo follows the machine"
        );
        assert!(xbox_backend_hid(Some(""), true));
    }

    #[test]
    fn per_pad_route_decision() {
        use GamepadPref::{DualSense, Xbox360};
        assert_eq!(
            route_decision(None, DualSense, true),
            (DualSense, Some(DualSense))
        );
        // Arrival-after-first-frame reorder: stay on `owner`, never a second device.
        assert_eq!(
            route_decision(Some(DualSense), Xbox360, true),
            (DualSense, Some(DualSense))
        );
        assert_eq!(
            route_decision(Some(DualSense), Xbox360, false),
            (DualSense, None)
        );
        assert_eq!(route_decision(None, Xbox360, false), (Xbox360, None));
        assert_eq!(
            route_decision(None, Xbox360, true),
            (Xbox360, Some(Xbox360))
        );
    }

    #[test]
    fn gamepad_resolution_precedence() {
        use GamepadPref::*;
        assert_eq!(
            pick_gamepad(DualSense, Some("xbox360"), true, false, false),
            DualSense
        );
        assert_eq!(
            pick_gamepad(Xbox360, Some("dualsense"), true, false, false),
            Xbox360
        );
        assert_eq!(
            pick_gamepad(Auto, Some("dualsense"), true, false, false),
            DualSense
        );
        assert_eq!(
            pick_gamepad(Auto, Some("xbox360"), true, false, false),
            Xbox360
        );
        assert_eq!(pick_gamepad(Auto, None, true, false, false), Xbox360);
        assert_eq!(
            pick_gamepad(Auto, Some("bogus"), true, false, false),
            Xbox360
        );
        assert_eq!(pick_gamepad(DualSense, None, false, true, false), DualSense);
        assert_eq!(
            pick_gamepad(Auto, Some("dualsense"), false, true, false),
            DualSense
        );
        assert_eq!(pick_gamepad(DualSense, None, false, false, false), Xbox360);
        assert_eq!(
            pick_gamepad(Auto, Some("dualsense"), false, false, false),
            Xbox360
        );
        assert_eq!(
            pick_gamepad(DualShock4, None, true, false, false),
            DualShock4
        );
        assert_eq!(
            pick_gamepad(Auto, Some("ps4"), true, false, false),
            DualShock4
        );
        assert_eq!(
            pick_gamepad(DualShock4, None, false, true, false),
            DualShock4
        );
        assert_eq!(pick_gamepad(DualShock4, None, false, false, false), Xbox360);
        // Distinct on Linux (uinput) and Windows (UMDF). The xusb fold is [`degrade_xbox_identity`].
        assert_eq!(pick_gamepad(XboxOne, None, true, false, false), XboxOne);
        assert_eq!(
            pick_gamepad(Auto, Some("series"), true, false, false),
            XboxOne
        );
        assert_eq!(pick_gamepad(XboxOne, None, false, true, false), XboxOne);
        assert_eq!(pick_gamepad(XboxOne, None, false, false, false), Xbox360);
        // Linux UHID; Windows UMDF (the driver-store gate is `degrade_missing_driver_identity`).
        for p in [
            EightBitDoUltimate2,
            EightBitDoPro2,
            EightBitDoPro3,
            HoripadSteam,
            JoyConPair,
        ] {
            assert_eq!(pick_gamepad(p, None, true, false, false), p);
            assert_eq!(pick_gamepad(p, None, false, true, false), p);
            assert_eq!(pick_gamepad(p, None, false, false, false), Xbox360);
        }
        assert_eq!(
            pick_gamepad(Auto, Some("ultimate2"), true, false, false),
            EightBitDoUltimate2
        );
        // Switch 2 pads are usbip devices: Linux only, the Switch Pro on Windows.
        for p in [Switch2Pro, Switch2GameCube] {
            assert_eq!(pick_gamepad(p, None, true, false, false), p);
            assert_eq!(pick_gamepad(p, None, false, true, false), SwitchPro);
            assert_eq!(pick_gamepad(p, None, false, false, false), Xbox360);
        }
        // Linux uinput 045E:0B00; Windows UMDF.
        assert_eq!(pick_gamepad(XboxElite, None, false, true, false), XboxElite);
        assert_eq!(
            pick_gamepad(Auto, Some("elite"), false, true, false),
            XboxElite
        );
        assert_eq!(pick_gamepad(XboxElite, None, true, false, false), XboxElite);
        assert_eq!(pick_gamepad(XboxElite, None, false, false, false), Xbox360);

        assert_eq!(pick_gamepad(SteamDeck, None, true, false, false), SteamDeck);
        assert_eq!(pick_gamepad(SteamDeck, None, false, true, false), SteamDeck);
        assert_eq!(
            pick_gamepad(Auto, Some("deck"), false, true, false),
            SteamDeck
        );
        assert_eq!(pick_gamepad(SteamDeck, None, false, false, false), Xbox360);
        assert_eq!(
            pick_gamepad(SteamController, None, true, false, false),
            SteamController
        );
        assert_eq!(
            pick_gamepad(Auto, Some("steamcontroller"), true, false, false),
            SteamController
        );
        assert_eq!(
            pick_gamepad(SteamController, None, false, true, false),
            SteamController
        );
        assert_eq!(
            pick_gamepad(SteamController, None, false, false, false),
            Xbox360
        );

        assert_eq!(
            pick_gamepad(DualSenseEdge, None, true, false, false),
            DualSenseEdge
        );
        assert_eq!(
            pick_gamepad(DualSenseEdge, None, false, true, false),
            DualSenseEdge
        );
        assert_eq!(
            pick_gamepad(Auto, Some("edge"), true, false, false),
            DualSenseEdge
        );
        assert_eq!(
            pick_gamepad(DualSenseEdge, None, false, false, false),
            Xbox360
        );
        assert_eq!(pick_gamepad(SwitchPro, None, true, false, false), SwitchPro);
        assert_eq!(
            pick_gamepad(Auto, Some("switchpro"), true, false, false),
            SwitchPro
        );
        assert_eq!(
            pick_gamepad(Auto, Some("switch"), true, false, false),
            SwitchPro
        );
        assert_eq!(pick_gamepad(SwitchPro, None, false, true, false), SwitchPro);
        assert_eq!(pick_gamepad(SwitchPro, None, false, false, false), Xbox360);
        assert_eq!(
            pick_gamepad(SteamController2, None, true, false, false),
            SteamController2
        );
        assert_eq!(
            pick_gamepad(Auto, Some("sc2"), true, false, false),
            SteamController2
        );
        assert_eq!(
            pick_gamepad(Auto, Some("ibex"), true, false, false),
            SteamController2
        );
        assert_eq!(
            pick_gamepad(SteamController2, None, false, true, false),
            SteamController2
        );
        assert_eq!(
            pick_gamepad(SteamController2, None, false, false, false),
            Xbox360
        );
        assert_eq!(
            pick_gamepad(SteamController2Puck, None, true, false, false),
            SteamController2Puck
        );
        assert_eq!(
            pick_gamepad(Auto, Some("sc2puck"), true, false, false),
            SteamController2Puck
        );
        // Windows has no virtual Puck; the pref folds onto the wired Triton identity, which
        // Steam treats as the canonical controller — NOT to the Xbox 360 degrade.
        assert_eq!(
            pick_gamepad(SteamController2Puck, None, false, true, false),
            SteamController2
        );
    }

    /// macOS keeps the identities GameController allows virtual, puts the Nintendo pads on the
    /// Switch Pro and every other kind on DualSense. Its Xbox 360 stays the default.
    #[test]
    fn macos_keeps_allowed_identities_and_folds_the_rest() {
        use GamepadPref::*;
        let mac = |p, env| pick_gamepad(p, env, false, false, true);
        for p in [
            DualSense,
            DualSenseEdge,
            DualShock4,
            XboxOne,
            XboxElite,
            SwitchPro,
        ] {
            assert_eq!(mac(p, None), p);
        }
        for p in [JoyConPair, Switch2Pro, Switch2GameCube] {
            assert_eq!(mac(p, None), SwitchPro, "{p:?}");
        }
        for p in [
            SteamDeck,
            SteamController,
            SteamController2,
            SteamController2Puck,
            EightBitDoUltimate2,
            EightBitDoPro2,
            EightBitDoPro3,
            HoripadSteam,
        ] {
            assert_eq!(mac(p, None), DualSense, "{p:?}");
        }
        assert_eq!(mac(Xbox360, Some("dualsense")), Xbox360);
        assert_eq!(mac(Auto, None), Xbox360);
        assert_eq!(mac(Auto, Some("ps4")), DualShock4);
        assert_eq!(mac(Auto, Some("deck")), DualSense);
        assert_eq!(mac(Auto, Some("bogus")), Xbox360);
    }

    /// Each system's pad for every kind with `PUNKTFUNK_GAMEPAD` unset, written out by hand:
    /// kind, Linux, Windows, macOS. A new kind fails here until it has a row.
    #[test]
    fn each_system_builds_these_pads() {
        use GamepadPref::*;
        #[rustfmt::skip]
        let rows = [
            (Auto,                 Xbox360,              Xbox360,             Xbox360),
            (Xbox360,              Xbox360,              Xbox360,             Xbox360),
            (DualSense,            DualSense,            DualSense,           DualSense),
            (XboxOne,              XboxOne,              XboxOne,             XboxOne),
            (DualShock4,           DualShock4,           DualShock4,          DualShock4),
            (SteamController,      SteamController,      SteamController,     DualSense),
            (SteamDeck,            SteamDeck,            SteamDeck,           DualSense),
            (DualSenseEdge,        DualSenseEdge,        DualSenseEdge,       DualSenseEdge),
            (SwitchPro,            SwitchPro,            SwitchPro,           SwitchPro),
            (SteamController2,     SteamController2,     SteamController2,    DualSense),
            (SteamController2Puck, SteamController2Puck, SteamController2,    DualSense),
            (XboxElite,            XboxElite,            XboxElite,           XboxElite),
            (EightBitDoUltimate2,  EightBitDoUltimate2,  EightBitDoUltimate2, DualSense),
            (EightBitDoPro2,       EightBitDoPro2,       EightBitDoPro2,      DualSense),
            (EightBitDoPro3,       EightBitDoPro3,       EightBitDoPro3,      DualSense),
            (HoripadSteam,         HoripadSteam,         HoripadSteam,        DualSense),
            (JoyConPair,           JoyConPair,           JoyConPair,          SwitchPro),
            (Switch2Pro,           Switch2Pro,           SwitchPro,           SwitchPro),
            (Switch2GameCube,      Switch2GameCube,      SwitchPro,           SwitchPro),
        ];
        let kinds: Vec<_> = (0..=u8::MAX)
            .filter_map(|b| Some(GamepadPref::from_u8(b)).filter(|k| k.to_u8() == b))
            .collect();
        assert_eq!(rows.map(|r| r.0).to_vec(), kinds, "one row per kind");
        for (kind, linux, windows, macos) in rows {
            let pick = |l, w, m| pick_gamepad(kind, None, l, w, m);
            assert_eq!(pick(true, false, false), linux, "{kind:?} on Linux");
            assert_eq!(pick(false, true, false), windows, "{kind:?} on Windows");
            assert_eq!(pick(false, false, true), macos, "{kind:?} on macOS");
        }
    }

    /// Row `gamepad` lists a kind other than `auto` exactly when that OS builds the kind as
    /// itself. Each `differ` entry is a known exception: Windows builds the classic Steam
    /// Controller and does not list it; macOS lists kinds it folds.
    #[test]
    fn gamepad_setting_lists_what_each_system_builds() {
        use pf_host_config::registry::{OTHER_GAMEPADS, WINDOWS_GAMEPADS};
        use GamepadPref::*;
        let mac_folds = [
            SteamController,
            SteamDeck,
            SteamController2,
            SteamController2Puck,
            EightBitDoUltimate2,
            EightBitDoPro2,
            EightBitDoPro3,
            HoripadSteam,
            JoyConPair,
            Switch2Pro,
            Switch2GameCube,
        ];
        let systems: [(_, _, _, &[GamepadPref]); 3] = [
            ("Linux", OTHER_GAMEPADS, (true, false, false), &[]),
            (
                "Windows",
                WINDOWS_GAMEPADS,
                (false, true, false),
                &[SteamController],
            ),
            ("macOS", OTHER_GAMEPADS, (false, false, true), &mac_folds),
        ];
        for (system, names, (linux, windows, macos), differ) in systems {
            for name in names {
                let kind = GamepadPref::from_name(name);
                assert!(
                    kind.is_some_and(|k| k.as_str() == *name),
                    "{system} lists {name}, which is no kind's name"
                );
            }
            for kind in (1..=u8::MAX).map(GamepadPref::from_u8) {
                if kind == Auto {
                    continue;
                }
                let listed = names.contains(&kind.as_str());
                let built = pick_gamepad(kind, None, linux, windows, macos) == kind;
                assert_eq!(
                    listed != built,
                    differ.contains(&kind),
                    "{system}: {kind:?} listed {listed}, built as itself {built}"
                );
            }
        }
    }

    // Only a duplicate Deck folds; a host's own Steam Controller or Puck never does.
    #[cfg(target_os = "linux")]
    #[test]
    fn steam_backend_product_ids() {
        use super::steam_backend_product;
        use GamepadPref::*;
        assert_eq!(steam_backend_product(SteamDeck), Some(0x1205));
        assert_eq!(steam_backend_product(SteamController), None);
        assert_eq!(steam_backend_product(SteamController2), None);
        assert_eq!(steam_backend_product(SteamController2Puck), None);
        assert_eq!(steam_backend_product(DualSense), None);
        assert_eq!(steam_backend_product(Xbox360), None);
        assert_eq!(steam_backend_product(SwitchPro), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ds_inhibit_storm_risk_needs_both_halves() {
        use super::ds_inhibit_storm_risk;
        let dir = tempfile::tempdir().unwrap();
        let proc_root = dir.path().join("proc");
        let enforce = dir.path().join("enforce");
        std::fs::create_dir_all(proc_root.join("123")).unwrap();

        std::fs::write(proc_root.join("123/comm"), "steamos-manager\n").unwrap();
        std::fs::write(&enforce, "1\n").unwrap();
        assert!(ds_inhibit_storm_risk(&proc_root, &enforce));

        std::fs::write(&enforce, "0\n").unwrap();
        assert!(!ds_inhibit_storm_risk(&proc_root, &enforce));
        assert!(!ds_inhibit_storm_risk(
            &proc_root,
            &dir.path().join("missing")
        ));

        std::fs::write(&enforce, "1\n").unwrap();
        std::fs::write(proc_root.join("123/comm"), "not-steamos\n").unwrap();
        assert!(!ds_inhibit_storm_risk(&proc_root, &enforce));
        // Whole trimmed `comm` only — a prefix/contains match would false-positive.
        std::fs::write(proc_root.join("123/comm"), "steamos-managerX\n").unwrap();
        assert!(!ds_inhibit_storm_risk(&proc_root, &enforce));
    }
}
