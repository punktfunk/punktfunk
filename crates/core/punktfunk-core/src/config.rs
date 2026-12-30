//! Session configuration: role, FEC, shard/MTU knobs, and `Config`.

use crate::error::{PunktfunkError, Result};
use crate::packet::{MAX_DATAGRAM_BYTES, WIRE_OVERHEAD};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Host = 0,
    Client = 1,
}

/// On-wire `fec_scheme` tag.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FecScheme {
    /// Classic RS, GameStream-compatible; 255 shards/block.
    Gf8 = 0,
    /// Leopard-RS; 65535 shards/block.
    Gf16 = 1,
}

impl FecScheme {
    pub fn from_u8(v: u8) -> Option<FecScheme> {
        match v {
            0 => Some(FecScheme::Gf8),
            1 => Some(FecScheme::Gf16),
            _ => None,
        }
    }

    pub fn max_total_shards(self) -> usize {
        match self {
            FecScheme::Gf8 => 255,
            FecScheme::Gf16 => u16::MAX as usize, // wire fields are u16
        }
    }
}

/// Size and rate the host should produce on the virtual output.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    /// The rate in whole hertz, rounded: 60 for a 59.94 Hz panel.
    pub refresh_hz: u32,
    /// The exact rate in millihertz when it is not a whole number of hertz, else `0`. Read it
    /// through [`Mode::millihz`]: code that only knows whole hertz changes `refresh_hz` alone.
    pub refresh_mhz: u32,
}

impl Mode {
    /// A mode at an exact rate in millihertz: 59 940 for a 59.94 Hz panel.
    pub const fn exact(width: u32, height: u32, mhz: u32) -> Mode {
        Mode {
            width,
            height,
            refresh_hz: mhz.saturating_add(500) / 1000,
            refresh_mhz: if mhz % 1000 == 0 { 0 } else { mhz },
        }
    }

    /// The rate in millihertz. A `refresh_mhz` that does not round to `refresh_hz` is left
    /// over from before the whole rate changed, and reads as the whole rate.
    pub const fn millihz(&self) -> u32 {
        if self.refresh_mhz != 0 && self.refresh_mhz.saturating_add(500) / 1000 == self.refresh_hz {
            self.refresh_mhz
        } else {
            self.refresh_hz.saturating_mul(1000)
        }
    }

    /// This size at `mhz`.
    pub const fn at_millihz(self, mhz: u32) -> Mode {
        Mode::exact(self.width, self.height, mhz)
    }

    /// This mode with the exact rate a peer or caller states beside the whole one. A rate
    /// that does not round to `refresh_hz`, or a whole one, states nothing.
    pub const fn stating(self, mhz: u32) -> Mode {
        let stated = Mode {
            refresh_mhz: mhz,
            ..self
        };
        Mode {
            refresh_mhz: if stated.millihz() % 1000 == 0 { 0 } else { mhz },
            ..self
        }
    }

    /// One frame at this rate. A rate of zero reads as one hertz.
    pub fn frame_interval(&self) -> std::time::Duration {
        std::time::Duration::from_nanos(millihz_period_ns(self.millihz()))
    }

    /// Whether a client takes this mode from a host: each axis at most [`AXIS_MAX`], the rate
    /// at most [`HZ_MAX`]. Zero stays legal.
    pub(crate) fn in_reach(&self) -> bool {
        self.width <= AXIS_MAX && self.height <= AXIS_MAX && self.refresh_hz <= HZ_MAX
    }
}

/// The longest axis a client takes from a host. A host delivers at most its captured size, and
/// clients size buffers from it. Twice the codecs' 8192.
pub(crate) const AXIS_MAX: u32 = 16_384;

/// The fastest whole rate a client takes from a host. Its millihertz fits a `u32` with room.
pub(crate) const HZ_MAX: u32 = 1_000_000;

/// Whether a client takes this picture size from a host. `None` encodes the mode.
pub(crate) fn picture_in_reach(picture: Option<(u32, u32)>) -> bool {
    picture.is_none_or(|(w, h)| w <= AXIS_MAX && h <= AXIS_MAX)
}

/// One period of `mhz` in nanoseconds, rounded. Zero reads as one hertz.
pub const fn millihz_period_ns(mhz: u32) -> u64 {
    let mhz = if mhz == 0 { 1000 } else { mhz as u64 };
    (1_000_000_000_000 + mhz / 2) / mhz
}

/// A rate in hertz to the millihertz, for a compositor that parses a decimal: `60`, `59.940`.
pub fn hz_decimal(mhz: u32) -> String {
    if mhz % 1000 == 0 {
        (mhz / 1000).to_string()
    } else {
        format!("{}.{:03}", mhz / 1000, mhz % 1000)
    }
}

/// A rate for a player: `60` for a whole number of hertz, else two decimals, `59.94`.
pub fn hz_label(mhz: u32) -> String {
    if mhz % 1000 == 0 {
        (mhz / 1000).to_string()
    } else {
        let c = (mhz + 5) / 10;
        format!("{}.{:02}", c / 100, c % 100)
    }
}

/// One row per [`CompositorPref`]: variant, wire byte, name, aliases, and whether a player may
/// pick it. Every table below comes from these rows, so a new compositor cannot miss one.
/// A byte never changes: it is on the wire.
macro_rules! compositor_names {
    ($(
        $(#[$meta:meta])*
        $variant:ident = $byte:literal, $name:literal, [$($alias:literal),*], $pickable:literal;
    )*) => {
        /// Client compositor preference on [`Hello`](crate::quic::Hello);
        /// [`Welcome`](crate::quic::Welcome) echoes the backend actually chosen. A concrete value
        /// is used only if that backend is available now; otherwise the host auto-detects. Older
        /// peers omit the byte.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
        pub enum CompositorPref {
            $($(#[$meta])* $variant,)*
        }

        impl CompositorPref {
            /// Every row, in table order.
            pub const ALL: &[CompositorPref] = &[$(Self::$variant),*];

            pub fn to_u8(self) -> u8 {
                match self {
                    $(Self::$variant => $byte,)*
                }
            }

            /// Unknown bytes decode to `Auto`, so a future concrete value still lets the host
            /// decide.
            pub fn from_u8(v: u8) -> Self {
                match v {
                    $($byte => Self::$variant,)*
                    _ => Self::Auto,
                }
            }

            /// The name a row goes by: the CLI and config value, and what the host echoes.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// A compositor's name or an alias of it, trimmed and in any case. `None` on an
            /// unknown name, so a caller can refuse it instead of silently taking `Auto`.
            pub fn from_name(s: &str) -> Option<Self> {
                Some(match s.trim().to_ascii_lowercase().as_str() {
                    $($name $(| $alias)* => Self::$variant,)*
                    _ => return None,
                })
            }

            /// Whether a player may ask for this compositor. `Windows` is a Welcome echo, never a
            /// choice.
            pub fn pickable(self) -> bool {
                match self {
                    $(Self::$variant => $pickable,)*
                }
            }

            /// The host streams Steam's Game Mode or a game's own gamescope, not a desktop.
            pub fn is_game_mode(self) -> bool {
                matches!(self, Self::Gamescope)
            }

            /// The spellings that name this row besides its name.
            #[cfg(test)]
            fn aliases(self) -> &'static [&'static str] {
                match self {
                    $(Self::$variant => &[$($alias),*],)*
                }
            }
        }
    };
}

compositor_names! {
    #[default]
    Auto = 0, "auto", ["detect", "default"], true;
    Kwin = 1, "kwin", ["kde", "plasma"], true;
    /// Nested process; available wherever the binary is installed.
    Gamescope = 4, "gamescope", [], true;
    Mutter = 3, "mutter", ["gnome"], true;
    Wlroots = 2, "wlroots", ["sway", "river", "wlr"], true;
    Hyprland = 5, "hyprland", ["hypr"], true;
    /// niri with virtual outputs (the biri fork today).
    Niri = 7, "niri", ["biri"], true;
    /// Umbriel, Noctalia's wlroots compositor: native virtual outputs.
    Umbriel = 8, "umbriel", [], true;
    /// mango, a dwl-based wlroots compositor: named headless outputs over its IPC.
    Mango = 9, "mango", ["mangowm", "mangowc"], true;
    /// Aqueous, a River fork on wlroots: virtual outputs made and removed at runtime.
    Aqueous = 10, "aqueous", [], true;
    /// The Windows virtual display, that host's only backend. A Welcome echo, never a choice.
    Windows = 6, "windows", [], false;
}

/// One row per [`GamepadPref`]: variant, wire byte, name, other names, brand, whether motion can
/// reach the game, whether the pad has a Quick Access button. Every table below comes from these
/// rows, so a new kind cannot miss one. A byte never changes: it is on the wire.
macro_rules! pad_kinds {
    ($(
        $(#[$meta:meta])*
        $variant:ident = $byte:literal, $name:literal, [$($alias:literal),*], $brand:literal,
            $motion:literal, $quick:literal;
    )*) => {
        /// Client gamepad preference on [`Hello`](crate::quic::Hello);
        /// [`Welcome`](crate::quic::Welcome) echoes the backend actually chosen. `Auto` uses
        /// `PUNKTFUNK_GAMEPAD` else Xbox 360. UHID backends (DualSense family, Switch Pro, Steam
        /// pads) fold if the host cannot build them. Older peers omit the byte; unknown bytes
        /// decode to `Auto`.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
        pub enum GamepadPref {
            $($(#[$meta])* $variant,)*
        }

        impl GamepadPref {
            /// Every kind, in byte order.
            pub const ALL: &[GamepadPref] = &[$(Self::$variant),*];

            /// Whether `RichInput::Motion` on this backend can reach the game.
            ///
            /// Answers one backend. For a particular pad use [`pad_motion_reaches`]: the host
            /// builds each virtual device from that pad's `GamepadArrival`, so
            /// [`Welcome::gamepad`](crate::quic::Welcome::gamepad) is not this pad's answer
            /// unless it declared the session default.
            ///
            /// `Auto` is `true` on purpose: unknown (old host, or not yet resolved). Suppressing
            /// on unknown would kill gyro against old DualSense hosts. No Xbox pad has a gyro in
            /// its HID contract, the Elite Series 2 included.
            pub const fn has_motion(self) -> bool {
                match self {
                    $(Self::$variant => $motion,)*
                }
            }

            /// Whether this backend's pad has a Quick Access button. Wire `MISC1` presses it
            /// there; on every other pad `MISC1` is another control (mute, Share, Capture) or
            /// nothing.
            ///
            /// Answers one backend; [`pad_has_quick_access`] answers for a particular pad.
            /// `Auto` is `false`: a host that names no backend builds an Xbox 360 pad.
            pub const fn has_quick_access(self) -> bool {
                match self {
                    $(Self::$variant => $quick,)*
                }
            }

            pub const fn to_u8(self) -> u8 {
                match self {
                    $(Self::$variant => $byte,)*
                }
            }

            /// Unknown bytes decode to `Auto` so a future concrete value still lets the host
            /// decide.
            pub fn from_u8(v: u8) -> Self {
                match v {
                    $($byte => Self::$variant,)*
                    _ => Self::Auto,
                }
            }

            /// A kind's name or one of its other names, trimmed and in any case. `None` on an
            /// unknown name, so a caller can refuse it instead of silently taking `Auto`.
            pub fn from_name(s: &str) -> Option<Self> {
                Some(match s.trim().to_ascii_lowercase().as_str() {
                    $($name $(| $alias)* => Self::$variant,)*
                    _ => return None,
                })
            }

            /// The name a kind goes by: `PUNKTFUNK_GAMEPAD`'s value and what the host echoes.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// The pad's maker and model as a person reads them, the same in every language.
            /// Empty for `Auto`, which names no pad.
            pub fn brand(self) -> &'static str {
                match self {
                    $(Self::$variant => $brand,)*
                }
            }

            /// The names besides its own that [`GamepadPref::from_name`] takes for this kind.
            #[cfg(test)]
            fn aliases(self) -> &'static [&'static str] {
                match self {
                    $(Self::$variant => &[$($alias),*],)*
                }
            }
        }
    };
}

pad_kinds! {
    // variant = byte, name, [other names], brand, motion, quick access
    /// `PUNKTFUNK_GAMEPAD`, else Xbox 360.
    #[default]
    Auto = 0, "auto", ["default"], "", true, false;
    /// Universal default: every game speaks XInput.
    Xbox360 = 1, "xbox360", ["xbox", "x360", "uinput"], "Xbox 360", false, false;
    /// Linux UHID DualSense (`hid-playstation`).
    DualSense = 2, "dualsense", ["ds", "ps5"], "DualSense", true, false;
    /// Linux: Xbox 360 uinput with One/Series VID/PID/name (XInput-identical).
    /// Windows: distinct HID `045E:02FD` through the UMDF minidriver.
    XboxOne = 3, "xboxone", ["xbox-one", "xone", "xbox1", "series", "xboxseries"], "Xbox One",
        false, false;
    /// Linux UHID DualShock 4 (`hid-playstation`, kernel ≥ 6.2).
    DualShock4 = 4, "dualshock4", ["dualshock", "ds4", "ps4"], "DualShock 4", true, false;
    /// Linux UHID classic Steam Controller (`28DE:1102`, `hid-steam`).
    /// Wire right stick drives the right pad; left-pad contact shadows the stick.
    SteamController = 5, "steamcontroller", ["steam-controller", "steamcon"], "Steam Controller",
        true, false;
    /// Steam Deck (`28DE:1205`): Linux `hid-steam` via UHID/usbip/gadget, or Windows UMDF.
    /// Steam Input re-grabs it with native glyphs when Steam is on the host.
    SteamDeck = 6, "steamdeck", ["steam-deck", "deck"], "Steam Deck", true, true;
    /// DualSense Edge (`054C:0DF2`, `hid-playstation` ≥ 6.3 / Windows UMDF).
    /// Back paddles land on native slots instead of the fold/drop policy.
    // "edge" names the DualSense Edge, never the Xbox Elite.
    DualSenseEdge = 7, "dualsenseedge", ["dualsense-edge", "edge", "dsedge"], "DualSense Edge",
        true, false;
    /// Linux UHID Switch Pro (`057E:2009`, `hid-nintendo` ≥ 5.16).
    SwitchPro = 8, "switchpro", ["switch-pro", "switch", "procontroller", "pro-controller"],
        "Switch Pro", true, false;
    /// Wired Steam Controller 2 (`28DE:1302`). Host presents that identity and
    /// mirrors client [`RichInput::HidReport`](crate::quic::RichInput); Steam on
    /// the host consumes hidraw (`hid-steam` stops at the Deck). Linux UHID.
    SteamController2 = 9, "steamcontroller2", ["steam-controller-2", "steamcon2", "sc2", "ibex"],
        "Steam Controller 2", true, true;
    /// Puck dongle (`28DE:1304`) carrying a captured SC2. A Linux host presents the
    /// native seven-interface Puck topology; a Windows host folds it onto the wired `1302`.
    SteamController2Puck = 10, "steamcontroller2puck",
        ["steam-controller-2-puck", "sc2puck", "ibexpuck"], "Steam Controller 2 Puck", true, true;
    /// Xbox Elite Series 2. Linux: uinput `045E:0B00`, paddles on
    /// `BTN_TRIGGER_HAPPY5-8`. Windows: HID `045E:0B22` (Bluetooth, UMDF), whose
    /// report has no paddles; `xinputhid` may also claim the collection
    /// (`design/xbox-pad-windows-handoff.md`).
    XboxElite = 11, "xboxelite", ["xbox-elite", "elite", "xboxelite2", "elite2"],
        "Xbox Elite Series 2", false, false;
    /// 8BitDo Ultimate 2 Wireless in its own mode (`2DC8:6012`, Bluetooth identity): L4/R4 and
    /// both back paddles, gyro, read by SDL's and Steam's `8bitdo` driver. Linux UHID, Windows
    /// UMDF, as the three kinds below.
    EightBitDoUltimate2 = 12, "8bitdoultimate2", ["8bitdo-ultimate-2", "ultimate2"],
        "8BitDo Ultimate 2", true, false;
    /// 8BitDo Pro 2 in D-input (`2DC8:6003`): two back paddles, gyro.
    EightBitDoPro2 = 13, "8bitdopro2", ["8bitdo-pro-2", "pro2"], "8BitDo Pro 2", true, false;
    /// 8BitDo Pro 3 in D-input (`2DC8:6009`): L4/R4 and two back paddles, gyro.
    EightBitDoPro3 = 14, "8bitdopro3", ["8bitdo-pro-3", "pro3"], "8BitDo Pro 3", true, false;
    /// Wireless HORIPAD for Steam (`0F0D:01AB`): four rear buttons, QAM, gyro. No rumble.
    HoripadSteam = 15, "horipadsteam", ["horipad-steam", "hori"], "HORIPAD for Steam", true, true;
    /// Joy-Con pair: two Bluetooth halves (`057E:2006` + `2007`) that SDL and Steam combine. SL/SR
    /// carry the paddles, each half its own gyro and motor. Linux UHID, Windows UMDF.
    JoyConPair = 16, "joyconpair", ["joycon-pair", "joycons"], "Joy-Con pair", true, false;
    /// Switch 2 Pro Controller (`057E:2069`): GL/GR back buttons, gyro. SDL and Steam read it only
    /// through libusb, so Linux hosts attach it over usbip; Windows hosts fold it to the Switch Pro.
    Switch2Pro = 17, "switch2pro", ["switch2-pro", "procontroller2"], "Switch 2 Pro", true, false;
    /// Switch 2 GameCube controller (`057E:2073`): analog L/R with a click, Z, ZL, no gyro. As
    /// [`GamepadPref::Switch2Pro`].
    Switch2GameCube = 18, "switch2gamecube", ["switch2-gamecube", "gamecube"],
        "GameCube (Switch 2)", false, false;
    /// Razer Kishi V2 and V2 Pro, a phone grip: two extra buttons by the triggers. No host builds
    /// a Kishi; each builds what it builds for [`GamepadPref::XboxElite`], as for the three below.
    RazerKishiV2 = 19, "razerkishiv2", ["kishi-v2", "kishiv2"], "Razer Kishi V2", false, false;
    /// Razer Kishi V3: two back buttons.
    RazerKishiV3 = 20, "razerkishiv3", ["kishi-v3", "kishiv3"], "Razer Kishi V3", false, false;
    /// Razer Kishi V3 Pro and V3 Pro XL: two back buttons, two extra bumpers.
    RazerKishiV3Pro = 21, "razerkishiv3pro", ["kishi-v3-pro", "kishiv3pro"], "Razer Kishi V3 Pro",
        false, false;
    /// Razer Kishi Ultra: two extra bumpers.
    RazerKishiUltra = 22, "razerkishiultra", ["kishi-ultra", "kishiultra"], "Razer Kishi Ultra",
        false, false;
}

/// Pads whose own kind a platform's pad type cannot name, by USB vendor and product id. SDL 3.4
/// has one STEAM type for every Valve and HORI Steam pad and none for 8BitDo, the Edge reads as
/// a PS5 and the Elite as an Xbox One.
const PAD_USB_IDS: &[(u16, u16, GamepadPref)] = {
    use GamepadPref::*;
    &[
        (0x28DE, 0x1205, SteamDeck),
        // The 2015 controller: cable, dongle, and Bluetooth under either firmware's id.
        (0x28DE, 0x1102, SteamController),
        (0x28DE, 0x1142, SteamController),
        (0x28DE, 0x1105, SteamController),
        (0x28DE, 0x1106, SteamController),
        // The 2026 controller wired and on BLE, then its two Puck dongles.
        (0x28DE, 0x1302, SteamController2),
        (0x28DE, 0x1303, SteamController2),
        (0x28DE, 0x1304, SteamController2Puck),
        (0x28DE, 0x1305, SteamController2Puck),
        (0x054C, 0x0DF2, DualSenseEdge),
        // Elite Series 1, Series 2 USB, Bluetooth and BLE.
        (0x045E, 0x02E3, XboxElite),
        (0x045E, 0x0B00, XboxElite),
        (0x045E, 0x0B05, XboxElite),
        (0x045E, 0x0B22, XboxElite),
        // 8BitDo in its own HID mode; X-input mode is `310B` and stays Xbox 360.
        (0x2DC8, 0x6012, EightBitDoUltimate2),
        (0x2DC8, 0x6003, EightBitDoPro2),
        (0x2DC8, 0x6006, EightBitDoPro2),
        (0x2DC8, 0x6009, EightBitDoPro3),
        (0x0F0D, 0x01AB, HoripadSteam),
        (0x0F0D, 0x0196, HoripadSteam),
        (0x057E, 0x2069, Switch2Pro),
        (0x057E, 0x2073, Switch2GameCube),
        // A Kishi in its HID mode. Its X-input mode shares one id across models: the name decides.
        (0x1532, 0x071A, RazerKishiUltra),
        (0x1532, 0x0721, RazerKishiV3),
        (0x1532, 0x0724, RazerKishiV3Pro),
    ]
};

/// The kind of a pad its platform's own type cannot name, by its USB vendor and product id.
/// `None`: the platform's type decides. `clients/shared/pad-usb-id-vectors.json` pins the
/// answer for every id a platform's table names.
pub fn pad_kind_for_usb_id(vid: u16, pid: u16) -> Option<GamepadPref> {
    PAD_USB_IDS
        .iter()
        .find(|&&(v, p, _)| (v, p) == (vid, pid))
        .map(|&(_, _, kind)| kind)
}

/// The kind of a Razer Kishi by the name it gives itself, for a pad whose USB id does not say:
/// a Kishi's X-input mode has one id for every model, and iOS shows no id at all. `None`: not a
/// Kishi this table knows. The longer model name is tried first, so "V3 Pro XL" is a V3 Pro.
/// `clients/shared/pad-name-vectors.json` pins it for Android and Apple too.
pub fn pad_kind_for_name(name: &str) -> Option<GamepadPref> {
    let name = name.to_ascii_lowercase();
    if !name.contains("kishi") {
        return None;
    }
    [
        ("v3 pro", GamepadPref::RazerKishiV3Pro),
        ("v3", GamepadPref::RazerKishiV3),
        ("ultra", GamepadPref::RazerKishiUltra),
        ("v2", GamepadPref::RazerKishiV2),
    ]
    .into_iter()
    .find(|(model, _)| name.contains(model))
    .map(|(_, kind)| kind)
}

/// Whether motion for one pad can reach the game.
///
/// `declared` is the pad's [`InputKind::GamepadArrival`](crate::input::InputKind::GamepadArrival),
/// `asked` is the Hello session default, `resolved` is
/// [`Welcome::gamepad`](crate::quic::Welcome::gamepad).
///
/// The host builds each virtual device from that pad's arrival and uses the
/// session default only when the pad never declared. It also folds backends it
/// cannot build (a Windows host whose driver package predates the pad, any UHID host
/// without `/dev/uhid`) to Xbox 360, dropping the motion plane — nothing local can
/// predict that. The echo is one sample of that fold for the Hello kind, so it is
/// authoritative when `declared == asked`.
///
/// Otherwise trust the declaration. Wrong the other way would silently kill a
/// working gyro; wasted datagrams are the cheaper miss.
pub const fn pad_motion_reaches(
    declared: GamepadPref,
    asked: GamepadPref,
    resolved: GamepadPref,
) -> bool {
    // PartialEq::eq is not const; u8 compare is.
    if declared.to_u8() == asked.to_u8() {
        resolved.has_motion()
    } else {
        declared.has_motion()
    }
}

/// Whether one pad's device on the host has a Quick Access button
/// ([`GamepadPref::has_quick_access`]). The arguments and the rule are
/// [`pad_motion_reaches`]': the echo answers for a pad that declared the session default,
/// the pad's own declaration for every other.
pub const fn pad_has_quick_access(
    declared: GamepadPref,
    asked: GamepadPref,
    resolved: GamepadPref,
) -> bool {
    if declared.to_u8() == asked.to_u8() {
        resolved.has_quick_access()
    } else {
        declared.has_quick_access()
    }
}

/// Per-block FEC. Recovery is GameStream's `m = ceil(k * fec_percent / 100)`, floored at
/// `MIN_RECOVERY_SHARDS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FecConfig {
    pub scheme: FecScheme,
    /// Percent of data shards. 0 disables FEC.
    pub fec_percent: u8,
    /// Data shards per block; larger frames split. GF(2⁸) is 255 total, so ≤ ~200 for `Gf8`.
    pub max_data_per_block: u16,
}

/// Parity floor per block while FEC is on. A burst is N packets whatever the frame size,
/// and a percent gives a small frame one shard or none; Moonlight's
/// `minRequiredFecPackets` floor is the same 2. Not a `FecConfig` field: that struct is
/// on the wire in `Welcome`, and the receiver sizes blocks from the packet header anyway.
pub(crate) const MIN_RECOVERY_SHARDS: usize = 2;

/// Parity shards a percent buys for a block of `data_shards`. The adaptive-FEC
/// target is sized against this, so there is one definition of it.
pub(crate) fn recovery_shards(data_shards: usize, fec_percent: u8) -> usize {
    if fec_percent == 0 || data_shards == 0 {
        return 0;
    }
    (data_shards * fec_percent as usize)
        .div_ceil(100)
        .max(MIN_RECOVERY_SHARDS)
}

impl FecConfig {
    pub fn recovery_for(&self, data_shards: usize) -> usize {
        recovery_shards(data_shards, self.fec_percent)
    }
}

/// Header and tag still fit in [`MAX_DATAGRAM_BYTES`].
pub const fn max_shard_payload() -> usize {
    MAX_DATAGRAM_BYTES - WIRE_OVERHEAD
}

/// Default IPv4 shard payload, even for FEC. It seals to 1454 B, a 1482-byte IP
/// packet that fits a PPPoE link (MTU 1492) before the MTU probe settles. The 1426
/// that fills a 1500 MTU would fragment there; either fragment lost drops the datagram.
/// Changing it changes every host's `Welcome::shard_payload`.
const DEFAULT_SHARD_PAYLOAD: usize = 1408;

/// Default shard payload for an IPv4 peer, `DEFAULT_SHARD_PAYLOAD`.
pub const fn mtu1500_shard_payload() -> usize {
    DEFAULT_SHARD_PAYLOAD
}

/// IPv6 sibling of [`mtu1500_shard_payload`]: 20 B less for IPv6's longer header, so
/// both families put the same 1482-byte IP packet on the wire. IPv6 routers never
/// fragment; an oversized datagram is ICMPv6 Packet-Too-Big or a silent blackhole.
pub const fn mtu1500_shard_payload_v6() -> usize {
    DEFAULT_SHARD_PAYLOAD - (40 - 20)
}

/// MTU-safe shard payload for `peer`. Genuine IPv6 uses the v6 size; IPv4 and
/// IPv4-mapped IPv6 (`::ffff:…`, dual-stack `[::]` reporting a v4 client) use v4 —
/// those ride IPv4 on the wire. Hosts send this as `Welcome::shard_payload`.
pub fn mtu1500_shard_payload_for(peer: core::net::IpAddr) -> usize {
    match peer {
        core::net::IpAddr::V4(_) => mtu1500_shard_payload(),
        core::net::IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some() => mtu1500_shard_payload(),
        core::net::IpAddr::V6(_) => mtu1500_shard_payload_v6(),
    }
}

/// Bytes of outgoing QUIC datagrams a connection queues before it evicts the oldest.
/// 4 KiB ≈ 200 ms of stereo Opus, ~14 ms of 48 kHz/24-bit PCM. Latest-wins under
/// congestion: the transport is built before the audio plane is known, so a PCM-sized
/// buffer would give Opus ~800 ms of lag.
/// cbindgen:ignore
pub const DATAGRAM_SEND_BUFFER: usize = 4 * 1024;

/// What a queued datagram costs [`DATAGRAM_SEND_BUFFER`] beyond its bytes: quinn's own record
/// of it, on a 64-bit target. An empty buffer reports this much less than its size.
/// cbindgen:ignore
pub const DATAGRAM_QUEUE_OVERHEAD: usize = 32;

/// Floor for a negotiated `shard_payload`. Below this the path cannot carry QUIC
/// either (QUIC's minimum UDP payload is 1200), so shrinking further buys nothing.
/// 512 is even and well under every real path.
pub const MIN_SHARD_PAYLOAD: usize = 512;

pub const fn sealed_datagram_bytes(shard_payload: usize) -> usize {
    shard_payload + WIRE_OVERHEAD
}

/// The 1500-MTU IPv4 UDP payload, 1472, which the sealed [`mtu1500_shard_payload`]
/// fits. Also the QUIC MTU-discovery probe ceiling: settled-at means the path carries
/// a 1500-byte wire; settled-below means it may not. quinn's stock 1452 ceiling
/// cannot make that discrimination.
pub const fn video_datagram_udp_ceiling() -> usize {
    1500 - 20 - 8
}

/// Largest even shard payload that fits `udp_budget` (what QUIC MTU discovery
/// measures). Clamped to [`mtu1500_shard_payload_for`] so a generous budget never
/// grows past the family 1500 default; floored at [`MIN_SHARD_PAYLOAD`].
pub fn shard_payload_for_udp_budget(udp_budget: usize, peer: core::net::IpAddr) -> usize {
    let p = udp_budget.saturating_sub(WIRE_OVERHEAD);
    let p = p - p % 2; // FEC requires even shards
    p.clamp(MIN_SHARD_PAYLOAD, mtu1500_shard_payload_for(peer))
}

/// IP+UDP headers between on-wire MTU and UDP payload: 20+8 IPv4 (and mapped), 40+8 IPv6.
fn ip_udp_overhead(peer: core::net::IpAddr) -> usize {
    match peer {
        core::net::IpAddr::V4(_) => 28,
        core::net::IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some() => 28,
        core::net::IpAddr::V6(_) => 48,
    }
}

/// [`shard_payload_for_udp_budget`] for an operator on-wire IP MTU (`ip link` / `netsh`):
/// subtract family IP+UDP headers first.
pub fn shard_payload_for_wire_mtu(wire_mtu: usize, peer: core::net::IpAddr) -> usize {
    shard_payload_for_udp_budget(wire_mtu.saturating_sub(ip_udp_overhead(peer)), peer)
}

/// Jumbo target on-wire IP MTU (`design/shard-payload-reneg.md`), or `None` = never probe or
/// grow above the 1500 default. `adapter_mtu` is what the OS reports for the adapter toward
/// the peer (`0` = unknown); above 1500 it is the target. `PUNKTFUNK_WIRE_MTU` pins it (above
/// 1500 that number, else no jumbo); `PUNKTFUNK_JUMBO=1` forces 9000 and `0` turns it off.
/// Sessions still start at the family default; growth waits for the path to prove it.
pub fn jumbo_wire_mtu(adapter_mtu: u32) -> Option<usize> {
    jumbo_decision(
        std::env::var("PUNKTFUNK_WIRE_MTU").ok().as_deref(),
        std::env::var("PUNKTFUNK_JUMBO").ok().as_deref(),
        adapter_mtu,
    )
}

/// [`jumbo_wire_mtu`] for the adapter this device reaches `peer` through. Loopback is not a
/// jumbo LAN.
#[cfg(not(target_family = "wasm"))]
pub fn jumbo_wire_mtu_toward(peer: core::net::IpAddr) -> Option<usize> {
    let adapter = if peer.to_canonical().is_loopback() {
        0
    } else {
        crate::transport::ifinfo::mtu_toward(peer)
    };
    jumbo_wire_mtu(adapter)
}

/// [`jumbo_wire_mtu`]'s rule on the two variables' raw values.
fn jumbo_decision(wire_mtu: Option<&str>, jumbo: Option<&str>, adapter_mtu: u32) -> Option<usize> {
    if let Some(mtu) = wire_mtu.and_then(|v| v.trim().parse::<usize>().ok()) {
        return (mtu > 1500).then_some(mtu);
    }
    match jumbo.map(str::trim) {
        Some("1") => Some(9000),
        Some("0") => None,
        _ => (adapter_mtu > 1500).then_some(adapter_mtu as usize),
    }
}

/// Jumbo sibling of [`shard_payload_for_wire_mtu`]: clamped to [`max_shard_payload`]
/// (receive ceiling), not the family 1500 default.
pub fn jumbo_shard_payload_for(wire_mtu: usize, peer: core::net::IpAddr) -> usize {
    let p = wire_mtu
        .saturating_sub(ip_udp_overhead(peer))
        .saturating_sub(WIRE_OVERHEAD);
    let p = p - p % 2; // FEC requires even shards
    p.clamp(MIN_SHARD_PAYLOAD, max_shard_payload())
}

/// Inputs to construct a [`Session`](crate::session::Session). Keys are not among them:
/// they come from the connection's exporter ([`crate::session::MediaV2`]).
#[derive(Clone, Debug)]
pub struct Config {
    pub role: Role,
    pub fec: FecConfig,
    /// Even, and ≤ [`max_shard_payload`].
    pub shard_payload: usize,
    /// Reassembler cap; bounds memory against hostile/corrupt headers.
    pub max_frame_bytes: usize,
    /// Test hook: drop one of every N loopback packets. 0 = lossless.
    pub loopback_drop_period: u32,
}

impl Config {
    /// Keeps receive-side allocations bounded.
    pub fn validate(&self) -> Result<()> {
        if self.shard_payload == 0 || self.shard_payload % 2 != 0 {
            return Err(PunktfunkError::InvalidArg(
                "shard_payload must be even and > 0",
            ));
        }
        if self.shard_payload > max_shard_payload() {
            return Err(PunktfunkError::InvalidArg(
                "shard_payload too large to fit a datagram (header + crypto overhead)",
            ));
        }
        // Client only: Welcome.shard_payload sets the reassembler floor. A hostile
        // 2-byte Welcome would otherwise be accepted for the whole session. Hosts
        // derive locally (helpers already clamp); a hand-set host below the floor stays legal.
        if self.role == Role::Client && self.shard_payload < MIN_SHARD_PAYLOAD {
            return Err(PunktfunkError::InvalidArg(
                "negotiated shard_payload below MIN_SHARD_PAYLOAD",
            ));
        }
        if self.fec.max_data_per_block == 0 {
            return Err(PunktfunkError::InvalidArg("max_data_per_block must be > 0"));
        }
        // Per-block total must fit the field ceiling and the u16 wire fields.
        let k = self.fec.max_data_per_block as usize;
        let total = k + self.fec.recovery_for(k);
        if total > self.fec.scheme.max_total_shards() {
            return Err(PunktfunkError::InvalidArg(
                "max_data_per_block + recovery exceeds the FEC scheme's shard ceiling",
            ));
        }
        if self.max_frame_bytes == 0 {
            return Err(PunktfunkError::InvalidArg("max_frame_bytes must be > 0"));
        }
        // Block count is a u16 on the wire.
        let total_data = self.max_frame_bytes.div_ceil(self.shard_payload).max(1);
        let max_blocks = total_data.div_ceil(k).max(1);
        if max_blocks > u16::MAX as usize {
            return Err(PunktfunkError::InvalidArg(
                "max_frame_bytes too large for this shard/block configuration (block count overflows u16)",
            ));
        }
        Ok(())
    }

    /// GF(2⁸), 15% FEC, 1024-byte shards, 64 MiB frame cap. A session's [`crate::quic::Welcome`]
    /// overrides the FEC and shard size it negotiated.
    pub fn defaults(role: Role) -> Self {
        Config {
            role,
            fec: FecConfig {
                scheme: FecScheme::Gf8,
                fec_percent: 15,
                max_data_per_block: 200,
            },
            shard_payload: 1024,
            max_frame_bytes: 64 * 1024 * 1024,
            loopback_drop_period: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An exact rate keeps its fraction and rounds its whole hertz; a whole one stores none.
    #[test]
    fn a_mode_carries_its_exact_rate() {
        let m = Mode::exact(1920, 1080, 59_940);
        assert_eq!(
            (m.refresh_hz, m.refresh_mhz, m.millihz()),
            (60, 59_940, 59_940)
        );
        assert_eq!(Mode::exact(1920, 1080, 59_800).refresh_hz, 60);
        assert_eq!(Mode::exact(1920, 1080, 23_976).refresh_hz, 24);
        let whole = Mode::exact(1920, 1080, 120_000);
        assert_eq!((whole.refresh_hz, whole.refresh_mhz), (120, 0));
        assert_eq!(whole.millihz(), 120_000);
        assert_eq!(m.at_millihz(119_880).millihz(), 119_880);
    }

    /// Code that sets `refresh_hz` alone leaves a fraction behind: it must not survive.
    #[test]
    fn a_fraction_of_another_rate_reads_as_whole() {
        let mut m = Mode::exact(1920, 1080, 119_880);
        m.refresh_hz = 60;
        assert_eq!(m.millihz(), 60_000);
        m.refresh_hz = 120;
        assert_eq!(m.millihz(), 119_880);
    }

    /// What a peer states beside the whole rate counts only when it is that rate's fraction.
    #[test]
    fn a_stated_rate_must_round_to_the_whole_one() {
        let whole = Mode::exact(1920, 1080, 60_000);
        assert_eq!(whole.stating(59_940), Mode::exact(1920, 1080, 59_940));
        assert_eq!(whole.stating(60_000), whole);
        assert_eq!(whole.stating(0), whole);
        assert_eq!(whole.stating(119_880), whole);
        assert_eq!(whole.stating(u32::MAX), whole);
    }

    #[test]
    fn a_frame_lasts_one_period_of_the_exact_rate() {
        assert_eq!(millihz_period_ns(60_000), 16_666_667);
        assert_eq!(millihz_period_ns(59_940), 16_683_350);
        assert_eq!(millihz_period_ns(0), 1_000_000_000);
        let m = Mode::exact(1280, 720, 59_940);
        assert_eq!(m.frame_interval().as_nanos(), 16_683_350);
    }

    #[test]
    fn a_rate_label_shows_a_fraction_only_when_there_is_one() {
        assert_eq!(hz_label(60_000), "60");
        assert_eq!(hz_label(59_940), "59.94");
        assert_eq!(hz_label(59_800), "59.80");
        assert_eq!(hz_label(119_880), "119.88");
        assert_eq!(hz_label(23_976), "23.98");
        assert_eq!(hz_decimal(60_000), "60");
        assert_eq!(hz_decimal(59_940), "59.940");
        assert_eq!(hz_decimal(23_976), "23.976");
    }

    /// A pin beats the switch, the switch beats the adapter, and only an adapter above 1500
    /// opts in by itself.
    #[test]
    fn jumbo_follows_the_adapter_unless_an_operator_pins_it() {
        assert_eq!(jumbo_decision(None, None, 9000), Some(9000));
        assert_eq!(jumbo_decision(None, None, 1500), None);
        assert_eq!(jumbo_decision(None, None, 0), None);
        assert_eq!(jumbo_decision(None, Some("0"), 9000), None);
        assert_eq!(jumbo_decision(None, Some("1"), 1500), Some(9000));
        assert_eq!(jumbo_decision(None, Some("yes"), 9000), Some(9000));
        assert_eq!(jumbo_decision(Some("8972"), Some("0"), 1500), Some(8972));
        assert_eq!(jumbo_decision(Some("1400"), Some("1"), 9000), None);
        assert_eq!(jumbo_decision(Some("nine"), None, 9000), Some(9000));
    }

    /// Client `shard_payload` comes from Welcome and is the reassembler floor;
    /// a sub-floor value must fail rather than lower that floor.
    #[test]
    fn rejects_negotiated_shard_payload_below_the_floor() {
        let mut c = Config::defaults(Role::Client);
        c.shard_payload = 2;
        assert!(c.validate().is_err());
        c.shard_payload = MIN_SHARD_PAYLOAD - 2;
        assert!(c.validate().is_err());
        c.shard_payload = MIN_SHARD_PAYLOAD;
        assert!(c.validate().is_ok());
        assert_eq!(
            crate::packet::ReassemblerLimits::from_config(&c).min_shard_bytes,
            MIN_SHARD_PAYLOAD
        );
    }

    #[test]
    fn rejects_oversized_shard_payload() {
        let mut c = Config::defaults(Role::Host);
        c.shard_payload = max_shard_payload() + 2; // even, but won't fit a datagram
        assert!(c.validate().is_err());
    }

    /// Pin IPv4 math: the sealed default is 1454 B, so its IP packet fits a PPPoE
    /// MTU (1492) and the 1500-MTU UDP payload (1472).
    #[test]
    fn mtu1500_shard_payload_never_fragments() {
        let p = mtu1500_shard_payload();
        assert_eq!(p % 2, 0, "FEC requires even shards");
        assert!(p <= max_shard_payload());
        assert_eq!(p, 1408);
        assert_eq!(sealed_datagram_bytes(p), 1454);
        assert_eq!(sealed_datagram_bytes(p) + 20 + 8, 1482);
        assert!(sealed_datagram_bytes(p) <= 1472);
    }

    /// Pin IPv6 math: the same 1482-byte IP packet as IPv4, inside the 1500-MTU v6
    /// UDP payload (1452). v6 routers do not fragment, so overshoot blackholes.
    #[test]
    fn mtu1500_shard_payload_v6_never_blackholes() {
        let p = mtu1500_shard_payload_v6();
        assert_eq!(p % 2, 0, "FEC requires even shards");
        assert!(p <= max_shard_payload());
        assert_eq!(p, 1388);
        assert_eq!(sealed_datagram_bytes(p) + 40 + 8, 1482);
        assert!(sealed_datagram_bytes(p) <= 1452);
    }

    /// QUIC MTU discovery probes to the IPv4 UDP payload, which the sealed default fits.
    #[test]
    fn video_datagram_ceiling_fits_the_sealed_default() {
        assert_eq!(video_datagram_udp_ceiling(), 1472);
        assert!(sealed_datagram_bytes(mtu1500_shard_payload()) <= video_datagram_udp_ceiling());
    }

    /// A sealed datagram is its shard, the v2 header and the AEAD tag.
    #[test]
    fn sealed_datagram_is_shard_plus_header_and_tag() {
        assert_eq!(WIRE_OVERHEAD, 46);
        assert_eq!(sealed_datagram_bytes(1000), 1046);
        assert_eq!(max_shard_payload() + WIRE_OVERHEAD, MAX_DATAGRAM_BYTES);
    }

    /// Even, fits the budget, clamped to the family default and [`MIN_SHARD_PAYLOAD`].
    #[test]
    fn shard_payload_for_udp_budget_math() {
        use core::net::IpAddr;
        let v4: IpAddr = "192.168.1.50".parse().unwrap();
        let v6: IpAddr = "fd00::50".parse().unwrap();
        assert_eq!(
            shard_payload_for_udp_budget(video_datagram_udp_ceiling(), v4),
            mtu1500_shard_payload()
        );
        // 1280-byte tunnel MTU: sealed result must fit, stay even.
        let p = shard_payload_for_udp_budget(1280, v4);
        assert_eq!(p % 2, 0);
        assert!(sealed_datagram_bytes(p) <= 1280);
        assert!(sealed_datagram_bytes(p + 2) > 1280, "not maximal");
        // Odd budgets round down to even shards.
        assert_eq!(shard_payload_for_udp_budget(1281, v4) % 2, 0);
        // Generous budget must not grow past the family default.
        assert_eq!(
            shard_payload_for_udp_budget(9000, v4),
            mtu1500_shard_payload()
        );
        assert_eq!(
            shard_payload_for_udp_budget(9000, v6),
            mtu1500_shard_payload_v6()
        );
        assert_eq!(shard_payload_for_udp_budget(100, v4), MIN_SHARD_PAYLOAD);
    }

    /// Subtracts the right IP+UDP header per family; 1500 reproduces the defaults.
    #[test]
    fn shard_payload_for_wire_mtu_math() {
        use core::net::IpAddr;
        let v4: IpAddr = "192.168.1.50".parse().unwrap();
        let v6: IpAddr = "fd00::50".parse().unwrap();
        let mapped: IpAddr = "::ffff:192.168.1.50".parse().unwrap();
        assert_eq!(
            shard_payload_for_wire_mtu(1500, v4),
            mtu1500_shard_payload()
        );
        assert_eq!(
            shard_payload_for_wire_mtu(1500, mapped),
            mtu1500_shard_payload()
        );
        assert_eq!(
            shard_payload_for_wire_mtu(1500, v6),
            mtu1500_shard_payload_v6()
        );
        // 1280 wire − 28 − 46 = 1206 (v4); − 48 − 46 = 1186 (v6).
        assert_eq!(shard_payload_for_wire_mtu(1280, v4), 1206);
        assert_eq!(shard_payload_for_wire_mtu(1280, v6), 1186);
    }

    /// Jumbo grow-target: even, sealed fits the wire, clamped to [`max_shard_payload`].
    #[test]
    fn jumbo_shard_payload_math() {
        use core::net::IpAddr;
        let v4: IpAddr = "192.168.1.50".parse().unwrap();
        let v6: IpAddr = "fd00::50".parse().unwrap();
        // 9000 − 28 − 46 = 8926 (v4); 9000 − 48 − 46 = 8906 (v6).
        assert_eq!(jumbo_shard_payload_for(9000, v4), 8926);
        assert_eq!(sealed_datagram_bytes(8926), 8972);
        assert!(sealed_datagram_bytes(8926) <= MAX_DATAGRAM_BYTES);
        assert_eq!(jumbo_shard_payload_for(9000, v6), 8906);
        // Oversize clamps to the receive ceiling; degenerate floors.
        assert_eq!(jumbo_shard_payload_for(64_000, v4), max_shard_payload());
        let p = jumbo_shard_payload_for(4000, v4);
        assert_eq!(p % 2, 0);
        assert!(sealed_datagram_bytes(p) <= 4000 - 28);
        assert_eq!(jumbo_shard_payload_for(100, v4), MIN_SHARD_PAYLOAD);
    }

    /// Genuine v6 gets the v6 size; v4 and IPv4-mapped v6 (`[::]` reporting a v4 client) keep v4.
    #[test]
    fn shard_payload_follows_peer_family() {
        use core::net::IpAddr;
        let v4: IpAddr = "192.168.1.50".parse().unwrap();
        let v6: IpAddr = "fd00::50".parse().unwrap();
        let mapped: IpAddr = "::ffff:192.168.1.50".parse().unwrap();
        assert_eq!(mtu1500_shard_payload_for(v4), mtu1500_shard_payload());
        assert_eq!(mtu1500_shard_payload_for(mapped), mtu1500_shard_payload());
        assert_eq!(mtu1500_shard_payload_for(v6), mtu1500_shard_payload_v6());
    }

    #[test]
    fn rejects_block_exceeding_scheme_ceiling() {
        let mut c = Config::defaults(Role::Host); // Gf8, ceiling 255
        c.fec.max_data_per_block = 250;
        c.fec.fec_percent = 15; // 250 + ceil(250*15/100) = 288 > 255
        assert!(c.validate().is_err());
    }

    #[test]
    fn gamepad_pref_steam_roundtrip() {
        use GamepadPref::*;
        // Unknown byte still degrades to Auto.
        for (p, b) in [(SteamController, 5u8), (SteamDeck, 6)] {
            assert_eq!(p.to_u8(), b);
            assert_eq!(GamepadPref::from_u8(b), p);
        }
        assert_eq!(GamepadPref::from_u8(99), Auto);
        assert_eq!(GamepadPref::from_name("steamdeck"), Some(SteamDeck));
        assert_eq!(GamepadPref::from_name("deck"), Some(SteamDeck));
        assert_eq!(
            GamepadPref::from_name("steamcontroller"),
            Some(SteamController)
        );
        assert_eq!(SteamDeck.as_str(), "steamdeck");
        assert_eq!(
            GamepadPref::from_name(SteamController.as_str()),
            Some(SteamController)
        );
    }

    #[test]
    fn compositor_pref_wire_and_names() {
        for &p in CompositorPref::ALL {
            assert_eq!(CompositorPref::from_u8(p.to_u8()), p);
            assert_eq!(CompositorPref::from_name(p.as_str()), Some(p));
        }
        assert_eq!(CompositorPref::from_name("KDE"), Some(CompositorPref::Kwin));
        assert_eq!(
            CompositorPref::from_name("sway"),
            Some(CompositorPref::Wlroots)
        );
        assert_eq!(
            CompositorPref::from_name("biri"),
            Some(CompositorPref::Niri)
        );
        assert_eq!(CompositorPref::from_u8(7), CompositorPref::Niri);
        assert_eq!(CompositorPref::from_u8(8), CompositorPref::Umbriel);
        assert_eq!(CompositorPref::from_u8(9), CompositorPref::Mango);
        assert_eq!(CompositorPref::from_u8(10), CompositorPref::Aqueous);
        assert_eq!(CompositorPref::from_name("nope"), None);
        // Unknown wire byte degrades to Auto.
        assert_eq!(CompositorPref::from_u8(200), CompositorPref::Auto);
    }

    /// Each compositor's wire byte and name. Both are on the wire and in files, and never move.
    #[test]
    fn each_compositor_keeps_its_wire_byte_and_name() {
        use CompositorPref::*;
        let wire = [
            (Auto, 0, "auto"),
            (Kwin, 1, "kwin"),
            (Wlroots, 2, "wlroots"),
            (Mutter, 3, "mutter"),
            (Gamescope, 4, "gamescope"),
            (Hyprland, 5, "hyprland"),
            (Windows, 6, "windows"),
            (Niri, 7, "niri"),
            (Umbriel, 8, "umbriel"),
            (Mango, 9, "mango"),
            (Aqueous, 10, "aqueous"),
        ];
        assert_eq!(wire.len(), CompositorPref::ALL.len());
        for (p, byte, name) in wire {
            assert_eq!(p.to_u8(), byte, "{name}");
            assert_eq!(CompositorPref::from_u8(byte), p, "{name}");
            assert_eq!(p.as_str(), name);
        }
    }

    /// Every row answers to its name and each alias, carries one byte, and shares none of them
    /// with another row. A player may pick every row but the Welcome's echo of a Windows host.
    #[test]
    fn every_row_is_named_and_numbered_once() {
        let mut spellings = std::collections::HashSet::new();
        let mut bytes = std::collections::HashSet::new();
        for &p in CompositorPref::ALL {
            assert!(bytes.insert(p.to_u8()), "{p:?} shares its byte");
            assert_eq!(CompositorPref::from_u8(p.to_u8()), p);
            let own = std::iter::once(p.as_str()).chain(p.aliases().iter().copied());
            for spelling in own {
                assert_eq!(CompositorPref::from_name(spelling), Some(p), "{spelling}");
                assert!(spellings.insert(spelling), "{spelling} names two rows");
            }
            assert_eq!(p.pickable(), p != CompositorPref::Windows, "{p:?}");
        }
    }

    /// The clients' compositor picker offers every row a player may ask for, and no other.
    #[test]
    fn catalog_lists_every_pref() {
        use std::collections::BTreeSet;
        let raw = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../clients/shared/settings-catalog.json"
        ));
        let file: serde_json::Value = serde_json::from_str(raw).expect("catalog parses");
        let setting = (file["settings"].as_array().expect("settings").iter())
            .find(|s| s["key"] == "compositor")
            .expect("compositor setting");
        let offered: BTreeSet<&str> = (setting["options"].as_array().expect("options").iter())
            .map(|o| o.as_str().expect("option is a string"))
            .collect();
        let pickable: BTreeSet<&str> = (CompositorPref::ALL.iter())
            .filter(|p| p.pickable())
            .map(|p| p.as_str())
            .collect();
        assert_eq!(offered, pickable);
    }

    /// Every spelling a compositor is named by. Every reader of a pin takes every one of them.
    #[test]
    fn from_name_answers_every_spelling_as_it_does_today() {
        use CompositorPref::*;
        let rows: &[(&str, Option<CompositorPref>)] = &[
            ("kwin", Some(Kwin)),
            ("kde", Some(Kwin)),
            ("plasma", Some(Kwin)),
            ("mutter", Some(Mutter)),
            ("gnome", Some(Mutter)),
            ("wlroots", Some(Wlroots)),
            ("sway", Some(Wlroots)),
            ("river", Some(Wlroots)),
            ("wlr", Some(Wlroots)),
            ("hyprland", Some(Hyprland)),
            ("hypr", Some(Hyprland)),
            ("niri", Some(Niri)),
            ("biri", Some(Niri)),
            ("umbriel", Some(Umbriel)),
            ("mango", Some(Mango)),
            ("mangowm", Some(Mango)),
            ("mangowc", Some(Mango)),
            ("aqueous", Some(Aqueous)),
            ("gamescope", Some(Gamescope)),
            // wanted: the wire carries these four; a pin and an `apps.json` entry refuse them
            ("auto", Some(Auto)),
            ("detect", Some(Auto)),
            ("default", Some(Auto)),
            ("windows", Some(Windows)),
            ("KWin", Some(Kwin)),
            (" kwin ", Some(Kwin)),
            ("nope", None),
        ];
        for (spelling, want) in rows {
            assert_eq!(CompositorPref::from_name(spelling), *want, "{spelling:?}");
        }
    }

    /// False negative kills working gyro; false positive streams ~250 Hz into a void.
    #[test]
    fn pads_without_a_gyro_lack_a_motion_plane() {
        for p in [
            GamepadPref::Xbox360,
            GamepadPref::XboxOne,
            GamepadPref::XboxElite,
            GamepadPref::Switch2GameCube,
            GamepadPref::RazerKishiV2,
            GamepadPref::RazerKishiV3,
            GamepadPref::RazerKishiV3Pro,
            GamepadPref::RazerKishiUltra,
        ] {
            assert!(
                !p.has_motion(),
                "{} should have no motion plane",
                p.as_str()
            );
        }
        for p in [
            GamepadPref::DualSense,
            GamepadPref::DualShock4,
            GamepadPref::DualSenseEdge,
            GamepadPref::SwitchPro,
            GamepadPref::SteamController,
            GamepadPref::SteamDeck,
            GamepadPref::SteamController2,
            GamepadPref::SteamController2Puck,
            GamepadPref::EightBitDoUltimate2,
            GamepadPref::EightBitDoPro2,
            GamepadPref::EightBitDoPro3,
            GamepadPref::HoripadSteam,
            GamepadPref::JoyConPair,
            GamepadPref::Switch2Pro,
        ] {
            assert!(p.has_motion(), "{} should carry motion", p.as_str());
        }
        // Unknown must not suppress: an old host may have resolved DualSense.
        assert!(GamepadPref::Auto.has_motion());
    }

    /// Per-pad, not per-session: which of declared / asked / resolved decides each row.
    #[test]
    fn motion_reach_is_answered_per_pad_not_per_session() {
        use GamepadPref::*;
        // Mixed pads under Auto: Hello/echo is Xbox, but this pad declared DualSense.
        // A session-level check would kill a gyro that works.
        assert!(pad_motion_reaches(DualSense, Xbox360, Xbox360));
        // The pad that declared Xbox still has no motion plane.
        assert!(!pad_motion_reaches(Xbox360, Xbox360, Xbox360));

        // Generic pad under Auto: detection lands on Xbox 360, no motion plane.
        assert!(!pad_motion_reaches(Xbox360, Xbox360, Xbox360));

        // Switch Pro on a Windows host whose driver predates it folds to Xbox 360. declared ==
        // asked, so the echo catches it.
        assert!(!pad_motion_reaches(SwitchPro, SwitchPro, Xbox360));
        assert!(pad_motion_reaches(SwitchPro, SwitchPro, SwitchPro));

        // DualSense on a host with no usable /dev/uhid folds the same way.
        assert!(!pad_motion_reaches(DualSense, DualSense, Xbox360));

        // Hello asked Auto; a later pad is judged on its own declaration.
        assert!(pad_motion_reaches(DualSense, Auto, Xbox360));
        assert!(!pad_motion_reaches(Xbox360, Auto, DualSense));

        // Old host echoes Auto; must not suppress (it may have resolved DualSense).
        assert!(pad_motion_reaches(DualSense, DualSense, Auto));
        assert!(!pad_motion_reaches(Xbox360, DualSense, Auto));
    }

    #[test]
    fn gamepad_pref_wire_and_names() {
        for (i, &p) in GamepadPref::ALL.iter().enumerate() {
            assert_eq!(usize::from(p.to_u8()), i, "{p:?}: ALL runs in byte order");
            assert_eq!(GamepadPref::from_u8(p.to_u8()), p);
            assert_eq!(GamepadPref::from_name(p.as_str()), Some(p));
        }
        // Bytes 0..=22 are assigned and pinned; older peers may know only a prefix.
        for (v, p) in [
            (0, GamepadPref::Auto),
            (1, GamepadPref::Xbox360),
            (2, GamepadPref::DualSense),
            (3, GamepadPref::XboxOne),
            (4, GamepadPref::DualShock4),
            (5, GamepadPref::SteamController),
            (6, GamepadPref::SteamDeck),
            (7, GamepadPref::DualSenseEdge),
            (8, GamepadPref::SwitchPro),
            (9, GamepadPref::SteamController2),
            (10, GamepadPref::SteamController2Puck),
            (11, GamepadPref::XboxElite),
            (12, GamepadPref::EightBitDoUltimate2),
            (13, GamepadPref::EightBitDoPro2),
            (14, GamepadPref::EightBitDoPro3),
            (15, GamepadPref::HoripadSteam),
            (16, GamepadPref::JoyConPair),
            (17, GamepadPref::Switch2Pro),
            (18, GamepadPref::Switch2GameCube),
            (19, GamepadPref::RazerKishiV2),
            (20, GamepadPref::RazerKishiV3),
            (21, GamepadPref::RazerKishiV3Pro),
            (22, GamepadPref::RazerKishiUltra),
        ] {
            assert_eq!(p.to_u8(), v);
            assert_eq!(GamepadPref::from_u8(v), p);
        }
        // Next unassigned byte degrades to Auto; assigning it later must update this.
        assert_eq!(GamepadPref::from_u8(23), GamepadPref::Auto);
        assert_eq!(GamepadPref::from_name("PS5"), Some(GamepadPref::DualSense));
        assert_eq!(GamepadPref::from_name("x360"), Some(GamepadPref::Xbox360));
        assert_eq!(GamepadPref::from_name("ps4"), Some(GamepadPref::DualShock4));
        assert_eq!(GamepadPref::from_name("DS4"), Some(GamepadPref::DualShock4));
        assert_eq!(
            GamepadPref::from_name("edge"),
            Some(GamepadPref::DualSenseEdge)
        );
        assert_eq!(
            GamepadPref::from_name("Switch-Pro"),
            Some(GamepadPref::SwitchPro)
        );
        assert_eq!(
            GamepadPref::from_name("ibex"),
            Some(GamepadPref::SteamController2)
        );
        assert_eq!(
            GamepadPref::from_name("sc2"),
            Some(GamepadPref::SteamController2)
        );
        assert_eq!(
            GamepadPref::from_name("sc2puck"),
            Some(GamepadPref::SteamController2Puck)
        );
        assert_eq!(
            GamepadPref::from_name("xbox-one"),
            Some(GamepadPref::XboxOne)
        );
        assert_eq!(GamepadPref::from_name("series"), Some(GamepadPref::XboxOne));
        // "edge" is DualSense Edge, never Elite.
        assert_eq!(
            GamepadPref::from_name("Elite"),
            Some(GamepadPref::XboxElite)
        );
        assert_eq!(
            GamepadPref::from_name("xbox-elite"),
            Some(GamepadPref::XboxElite)
        );
        assert_eq!(
            GamepadPref::from_name("elite2"),
            Some(GamepadPref::XboxElite)
        );
        assert_eq!(
            GamepadPref::from_name("edge"),
            Some(GamepadPref::DualSenseEdge)
        );
        assert_eq!(GamepadPref::from_name("nope"), None);
        // Unknown wire byte degrades to Auto.
        assert_eq!(GamepadPref::from_u8(200), GamepadPref::Auto);
    }

    /// The shared vector's `rust` column is the id table's answer for every id any platform
    /// names, and every id in the table has its one row.
    #[test]
    fn pad_usb_id_vectors() {
        let raw = include_str!("../../../../clients/shared/pad-usb-id-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
        let rows = file["ids"].as_array().expect("ids");
        let id = |row: &serde_json::Value| {
            let hex = |key: &str| u16::from_str_radix(row[key].as_str().unwrap(), 16).unwrap();
            (hex("vid"), hex("pid"))
        };
        for row in rows {
            let (vid, pid) = id(row);
            let kind = pad_kind_for_usb_id(vid, pid);
            assert_eq!(kind.map(GamepadPref::as_str), row["rust"].as_str(), "{row}");
        }
        for (i, &(vid, pid, _)) in PAD_USB_IDS.iter().enumerate() {
            let twice = PAD_USB_IDS[i + 1..]
                .iter()
                .any(|r| (r.0, r.1) == (vid, pid));
            assert!(!twice, "{vid:04X}:{pid:04X} is in the table twice");
            let rows_of = rows.iter().filter(|&r| id(r) == (vid, pid)).count();
            assert_eq!(rows_of, 1, "{vid:04X}:{pid:04X} has one row");
        }
        // An id the table lacks is its platform's to decide: 8BitDo's X-input mode.
        assert_eq!(pad_kind_for_usb_id(0x2DC8, 0x310B), None);
    }

    /// Each row's name gives its kind, the same in Kotlin and Swift.
    #[test]
    fn pad_name_vectors() {
        let raw = include_str!("../../../../clients/shared/pad-name-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
        for row in file["names"].as_array().expect("names") {
            let kind = pad_kind_for_name(row["name"].as_str().unwrap());
            assert_eq!(kind.map(GamepadPref::as_str), row["kind"].as_str(), "{row}");
        }
    }

    /// The cross-language contract: each row of the file holds every column of its kind's row,
    /// in the order of [`GamepadPref::ALL`]. Swift and Kotlin replay the same file.
    #[test]
    fn gamepad_kind_vectors() {
        let raw = include_str!("../../../../clients/shared/gamepad-kind-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
        let kinds = file["kinds"].as_array().expect("kinds");
        assert_eq!(kinds.len(), GamepadPref::ALL.len(), "one row per kind");
        for (i, row) in kinds.iter().enumerate() {
            let value = row["value"].as_u64().unwrap();
            assert_eq!(value, i as u64, "rows run 0, 1, 2… with no gap");
            let p = GamepadPref::from_u8(value as u8);
            assert_eq!(p, GamepadPref::ALL[i], "{row}");
            assert_eq!(u64::from(p.to_u8()), value, "{row}");
            assert_eq!(p.as_str(), row["name"].as_str().unwrap(), "{row}");
            assert_eq!(GamepadPref::from_name(p.as_str()), Some(p), "{row}");
            assert_eq!(p.brand(), row["brand"].as_str().unwrap(), "{row}");
            let aliases: Vec<_> = row["aliases"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap())
                .collect();
            assert_eq!(aliases, p.aliases(), "{row}");
            assert_eq!(
                p.has_motion(),
                row["has_motion"].as_bool().unwrap(),
                "{row}"
            );
            assert_eq!(
                p.has_quick_access(),
                row["quick_access"].as_bool().unwrap(),
                "{row}"
            );
            for alias in row["aliases"].as_array().unwrap() {
                let alias = alias.as_str().unwrap();
                assert_eq!(GamepadPref::from_name(alias), Some(p), "{alias}");
                let loud = format!(" {} ", alias.to_ascii_uppercase());
                assert_eq!(GamepadPref::from_name(&loud), Some(p), "{loud}");
            }
        }
        // Every byte past the last row is unassigned, so a new kind needs a row.
        for v in kinds.len()..=255 {
            assert_eq!(GamepadPref::from_u8(v as u8), GamepadPref::Auto, "byte {v}");
        }
        for name in file["rejected_names"].as_array().expect("rejected_names") {
            assert_eq!(
                GamepadPref::from_name(name.as_str().unwrap()),
                None,
                "{name}"
            );
        }
        let kind = |v: &serde_json::Value| GamepadPref::from_name(v.as_str().unwrap()).unwrap();
        for row in file["motion_reaches"].as_array().expect("motion_reaches") {
            let got = pad_motion_reaches(
                kind(&row["declared"]),
                kind(&row["asked"]),
                kind(&row["resolved"]),
            );
            assert_eq!(got, row["want"].as_bool().unwrap(), "{}", row["why"]);
        }
        for row in file["quick_access_pads"]
            .as_array()
            .expect("quick_access_pads")
        {
            let got = pad_has_quick_access(
                kind(&row["declared"]),
                kind(&row["asked"]),
                kind(&row["resolved"]),
            );
            assert_eq!(got, row["want"].as_bool().unwrap(), "{}", row["why"]);
        }
    }
}
