//! Controller menu vocabulary and synthesizer: [`MenuEvent`], [`MenuNav`], [`PadInfo`].
//!
//! [`MenuNav`] maps a [`MenuSample`] to rising-edge buttons, snapshot-on-entry,
//! and stick/D-pad moves and trigger pulls with initial-delay auto-repeat. Cadence,
//! dead zone, and hysteresis live here so desktop SDL and Android JNI share one feel.
//!
//! Dead zone and repeat timing match Apple `GamepadMenuInput`. Tests in this file pin the cadence.

use punktfunk_core::config::GamepadPref;
use std::time::{Duration, Instant};

/// 0.5 of full scale — Apple `GamepadMenuInput`.
pub const MENU_DEADZONE: u16 = 16384;
/// Apple `GamepadMenuInput`: 380 ms before auto-repeat.
pub const MENU_REPEAT_DELAY: Duration = Duration::from_millis(380);
/// Apple `GamepadMenuInput`: 160 ms between repeats.
pub const MENU_REPEAT_INTERVAL: Duration = Duration::from_millis(160);
/// 0.3 of full scale. An engaged direction or trigger holds until its own axis drops here,
/// so a diagonal flick does not fire two moves and a wobble does not jitter.
pub const MENU_RELEASE: u16 = 9830;
// Release must sit below engage; crossing them would drop hysteresis silently.
const _: () = assert!(MENU_RELEASE > 0 && MENU_RELEASE < MENU_DEADZONE);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuDir {
    Up,
    Down,
    Left,
    Right,
}

/// One pad action for the launcher UI. Buttons are rising-edge; `Move` and the triggers
/// auto-repeat after [`MENU_REPEAT_DELAY`] / [`MENU_REPEAT_INTERVAL`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuEvent {
    Move(MenuDir),
    /// Six 60° ring slots. `Some(k)` on change, `None` at rest. Lists still `Move`.
    Sector(Option<u8>),
    Confirm,
    Back,
    Secondary,
    Tertiary,
    JumpBack,
    JumpForward,
    /// ☰, the Menu or Start button.
    Menu,
    /// ⧉, the button across from ☰: View, Back, Select, Share, Create or −, by brand.
    View,
    /// L2, pulled past [`MENU_DEADZONE`].
    PageBack,
    /// R2, the same.
    PageForward,
}

/// A menu cue: what happened, for a controller or a phone to play as haptics.
/// [`crate::haptics`] holds how each one feels. Never during a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuPulse {
    /// Focus moved one step.
    Move,
    /// A press acted.
    Confirm,
    /// A move or a press was refused: the list ended, the value is at its limit.
    Boundary,
    /// A screen, a sheet or a menu closed.
    Back,
    /// The section changed.
    Tab,
    /// A sheet, a menu or a card opened.
    Open,
    /// A key typed.
    Key,
    /// A switch flipped; `true` is on.
    Toggle(bool),
    /// A value moved one detent, to this percent of its range.
    Adjust(u8),
    /// A hold fired.
    Hold,
    /// A stream is starting.
    Launch,
    /// Something asked for earlier worked.
    Success,
    /// Something asked for earlier did not.
    Fail,
}

impl MenuPulse {
    /// Every cue once, a switch both ways and a value at three levels: what a test walks and
    /// the Feel screen lists.
    pub const ALL: [MenuPulse; 16] = [
        MenuPulse::Move,
        MenuPulse::Confirm,
        MenuPulse::Boundary,
        MenuPulse::Back,
        MenuPulse::Tab,
        MenuPulse::Open,
        MenuPulse::Key,
        MenuPulse::Toggle(true),
        MenuPulse::Toggle(false),
        MenuPulse::Adjust(0),
        MenuPulse::Adjust(50),
        MenuPulse::Adjust(100),
        MenuPulse::Hold,
        MenuPulse::Launch,
        MenuPulse::Success,
        MenuPulse::Fail,
    ];

    /// The cue's wire name, for a shell that takes cues as JSON.
    pub fn name(self) -> &'static str {
        match self {
            MenuPulse::Move => "move",
            MenuPulse::Confirm => "confirm",
            MenuPulse::Boundary => "boundary",
            MenuPulse::Back => "back",
            MenuPulse::Tab => "tab",
            MenuPulse::Open => "open",
            MenuPulse::Key => "key",
            MenuPulse::Toggle(true) => "toggle_on",
            MenuPulse::Toggle(false) => "toggle_off",
            MenuPulse::Adjust(_) => "adjust",
            MenuPulse::Hold => "hold",
            MenuPulse::Launch => "launch",
            MenuPulse::Success => "success",
            MenuPulse::Fail => "fail",
        }
    }
}

/// The event each of [`MenuSample::buttons`] makes when pressed, in the same order.
pub const BUTTON_EVENTS: [MenuEvent; 8] = [
    MenuEvent::Confirm,
    MenuEvent::Back,
    MenuEvent::Tertiary,
    MenuEvent::Secondary,
    MenuEvent::JumpBack,
    MenuEvent::JumpForward,
    MenuEvent::Menu,
    MenuEvent::View,
];

/// The event each of [`MenuSample::triggers`] makes when pulled, in the same order.
pub const TRIGGER_EVENTS: [MenuEvent; 2] = [MenuEvent::PageBack, MenuEvent::PageForward];

#[derive(Clone, Copy, Default)]
pub struct MenuSample {
    /// a, b, x, y, l1, r1, ☰, ⧉ — the order [`MenuNav::poll`] maps to events.
    pub buttons: [bool; 8],
    /// l2, r2, from 0 at rest to `i16::MAX`. One that is only a button is at either end.
    pub triggers: [i16; 2],
    /// Left stick, SDL convention (+y = down).
    pub lx: i16,
    pub ly: i16,
    /// up, down, left, right.
    pub dpad: [bool; 4],
}

impl MenuSample {
    /// Whether it holds the button or the trigger that makes `event`. A trigger on its way back
    /// counts down to [`MENU_RELEASE`], as far as [`MenuNav`] repeats it.
    pub fn holds(&self, event: MenuEvent) -> bool {
        let mut buttons = BUTTON_EVENTS.iter().zip(self.buttons);
        let mut triggers = TRIGGER_EVENTS.iter().zip(self.triggers);
        buttons.any(|(e, down)| *e == event && down)
            || triggers.any(|(e, travel)| *e == event && pulled(travel, true))
    }
}

/// Whether a trigger this far down is pulled: past [`MENU_DEADZONE`], and one that `was` until
/// it is back at [`MENU_RELEASE`].
fn pulled(travel: i16, was: bool) -> bool {
    let floor = if was { MENU_RELEASE } else { MENU_DEADZONE };
    travel > floor as i16
}

/// An input that fires as it engages, and again while it is held.
struct Repeat<T> {
    on: Option<T>,
    /// Instant `on` engaged; start of [`MENU_REPEAT_DELAY`].
    since: Instant,
    last: Instant,
}

impl<T: Copy + PartialEq> Repeat<T> {
    /// It holds `on` without firing it.
    fn adopt(on: Option<T>, now: Instant) -> Self {
        Repeat {
            on,
            since: now,
            last: now,
        }
    }

    /// What it fires at `now`, with `on` held.
    fn poll(&mut self, on: Option<T>, now: Instant) -> Option<T> {
        if on != self.on {
            *self = Self::adopt(on, now);
            return on;
        }
        let due = now.duration_since(self.since) >= MENU_REPEAT_DELAY
            && now.duration_since(self.last) >= MENU_REPEAT_INTERVAL;
        if due {
            self.last = now;
        }
        on.filter(|_| due)
    }
}

/// Snapshot-on-reset: the poll after [`reset`](Self::reset) adopts held buttons, triggers
/// and direction without firing; buttons fire on the rising edge only.
pub struct MenuNav {
    /// Next poll adopts held state without firing (mode entry, stream detach, pad change).
    snapshot_pending: bool,
    was: [bool; 8],
    dir: Repeat<MenuDir>,
    /// The event of each trigger, while it is pulled.
    triggers: [Repeat<MenuEvent>; 2],
    sector: Option<u8>,
    /// True once a sector event went out. A snapshot-adopted sector never did,
    /// so its release stays silent.
    sector_announced: bool,
}

/// Hold this many degrees past a 30° sector edge so a stick on the boundary does not flicker.
pub const SECTOR_OVERLAP_DEG: f32 = 5.0;

/// Ring slot for the left stick, given the sector already engaged.
///
/// Past the deadzone by magnitude (a diagonal counts), angle falls into six 60°
/// sectors: slot `k` at `-90° + 60°·k`, 12 o'clock first, clockwise. An engaged
/// sector holds until magnitude < [`MENU_RELEASE`] or the angle leaves by
/// [`SECTOR_OVERLAP_DEG`]. SDL sticks are +y = down.
pub fn ring_sector(lx: i16, ly: i16, current: Option<u8>) -> Option<u8> {
    let (x, y) = (f32::from(lx), f32::from(ly));
    let mag = x.hypot(y);
    let floor = if current.is_some() {
        f32::from(MENU_RELEASE)
    } else {
        f32::from(MENU_DEADZONE)
    };
    if mag <= floor {
        return None;
    }
    // Degrees clockwise from 12 o'clock; slot k's centre is 60·k.
    let deg = (y.atan2(x).to_degrees() + 90.0).rem_euclid(360.0);
    if let Some(k) = current {
        let off = (deg - 60.0 * f32::from(k) + 180.0).rem_euclid(360.0) - 180.0;
        if off.abs() <= 30.0 + SECTOR_OVERLAP_DEG {
            return Some(k);
        }
    }
    Some((((deg + 30.0) / 60.0) as u8) % 6)
}

impl Default for MenuNav {
    fn default() -> Self {
        Self::new()
    }
}

impl MenuNav {
    pub fn new() -> MenuNav {
        let now = Instant::now();
        MenuNav {
            snapshot_pending: true,
            was: [false; 8],
            dir: Repeat::adopt(None, now),
            triggers: [(); 2].map(|()| Repeat::adopt(None, now)),
            sector: None,
            sector_announced: false,
        }
    }

    /// Next poll adopts held state without firing.
    pub fn reset(&mut self) {
        self.snapshot_pending = true;
        self.dir.on = None;
        for t in &mut self.triggers {
            t.on = None;
        }
        self.sector = None;
        self.sector_announced = false;
    }

    /// Dominant axis past the deadzone, else dpad. SDL +y = down.
    pub fn resolve_dir(s: &MenuSample) -> Option<MenuDir> {
        let (ax, ay) = (s.lx.unsigned_abs(), s.ly.unsigned_abs());
        if ax > MENU_DEADZONE || ay > MENU_DEADZONE {
            return Some(if ax >= ay {
                if s.lx > 0 {
                    MenuDir::Right
                } else {
                    MenuDir::Left
                }
            } else if s.ly > 0 {
                MenuDir::Down
            } else {
                MenuDir::Up
            });
        }
        let [up, down, left, right] = s.dpad;
        if left {
            Some(MenuDir::Left)
        } else if right {
            Some(MenuDir::Right)
        } else if up {
            Some(MenuDir::Up)
        } else if down {
            Some(MenuDir::Down)
        } else {
            None
        }
    }

    /// True while this stick axis is still past [`MENU_RELEASE`]. Holds the
    /// engaged direction so dominant-axis cannot flip mid-gesture.
    pub(crate) fn stick_holds(s: &MenuSample, d: MenuDir) -> bool {
        match d {
            MenuDir::Left => s.lx < -(MENU_RELEASE as i16),
            MenuDir::Right => s.lx > MENU_RELEASE as i16,
            MenuDir::Up => s.ly < -(MENU_RELEASE as i16),
            MenuDir::Down => s.ly > MENU_RELEASE as i16,
        }
    }

    fn resolve_engaged(&self, s: &MenuSample) -> Option<MenuDir> {
        match self.dir.on {
            Some(d) if Self::stick_holds(s, d) => Some(d),
            _ => Self::resolve_dir(s),
        }
    }

    pub fn poll(&mut self, s: &MenuSample, now: Instant, out: &mut Vec<MenuEvent>) {
        let dir = self.resolve_engaged(s);
        let trigger = |i: usize, was: bool| pulled(s.triggers[i], was).then_some(TRIGGER_EVENTS[i]);
        let sector = ring_sector(s.lx, s.ly, self.sector);
        if self.snapshot_pending {
            self.snapshot_pending = false;
            self.was = s.buttons;
            self.dir = Repeat::adopt(dir, now);
            for (i, t) in self.triggers.iter_mut().enumerate() {
                *t = Repeat::adopt(trigger(i, false), now);
            }
            self.sector = sector;
            self.sector_announced = false;
            return;
        }
        // Sector before buttons and Move of the same sample, so the ring is
        // engaged before a step, and A lands on the slot the stick points at.
        if sector != self.sector {
            self.sector = sector;
            if sector.is_some() || self.sector_announced {
                out.push(MenuEvent::Sector(sector));
            }
            self.sector_announced = sector.is_some();
        }
        for (i, ev) in BUTTON_EVENTS.iter().enumerate() {
            if s.buttons[i] && !self.was[i] {
                out.push(*ev);
            }
            self.was[i] = s.buttons[i];
        }
        for (i, t) in self.triggers.iter_mut().enumerate() {
            out.extend(t.poll(trigger(i, t.on.is_some()), now));
        }
        out.extend(self.dir.poll(dir, now).map(MenuEvent::Move));
    }
}

#[derive(Clone, Debug, Default)]
pub struct PadInfo {
    pub name: String,
    /// Stable across runs, not per physical pad: desktop keys `vid:pid:name` (hex ids), so two
    /// pads of one model and name share a key. SDL instance ids are per-run;
    /// `Settings::pads` persists this.
    pub key: String,
    /// What "Automatic" resolves this physical pad to. Fallback is Xbox 360.
    pub pref: GamepadPref,
    /// Steam Input's emulated pad (Valve 28de:11ff). Shadows the physical
    /// controller and has no sensors, so auto-selection skips it while a real pad is connected.
    pub steam_virtual: bool,
    /// Local SDL power state. `None` is wired / unreported — show no battery, not 0 %.
    pub battery: Option<PadBattery>,
    /// Line under the name (`VID:PID · gamepad · dpad`). Empty is not an error.
    pub detail: String,
    /// Forwarded: real, non-virtual, OS-classified GAMEPAD. Joystick siblings are listed, not forwarded.
    pub forwarded: bool,
    pub rumble: bool,
    /// This client plays the host's pad audio on this pad (a DualSense with a lane open), so
    /// its card offers the per-controller audio rows.
    pub audio: bool,
    /// Names this controller while it stays connected, and only in this run: the desktop's SDL
    /// instance id. Never a serial number. A command names a controller by it, never by `key`.
    pub id: String,
    /// Its player number, 1 to 16; `None` while it rests or the rules do not count it.
    pub number: Option<u8>,
    /// The person put it in the remembered order.
    pub placed: bool,
    pub link: PadLink,
    /// The controller that pressed something last. It moves only when another one presses.
    pub acting: bool,
    /// Seconds its number still waits for it after it dropped out of a running game; `None`
    /// while it is connected.
    pub held: Option<u32>,
    /// While Change order runs, the number it waits on: one past the count in use once everyone
    /// has pressed. The same on every controller.
    pub waits_on: Option<u8>,
    /// The side of the window it plays or steers on: `None` during a split until it picks one,
    /// and on a client without sides. A held number's card names the side whose host keeps its
    /// place.
    pub side: Option<crate::sides::SideId>,
    /// In use in a running game with no number: every wire pad is taken, so the host has no
    /// pad for it.
    pub left_out: bool,
    /// A Deck's own controls that a stream plays through Steam's pad, because the raw controller
    /// did not come up: their grips, trackpads and gyro do not reach the host.
    pub limited: bool,
    /// The handle this controller had while another of its links carried it. A window that
    /// placed that handle on a side moves the side to this one.
    pub was: Option<u32>,
}

/// How a controller reaches this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PadLink {
    Usb,
    Bluetooth,
    /// Its own radio, such as a dongle.
    Wireless,
    /// Not known yet: the desktop learns the link only from an open controller.
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PadBattery {
    /// 0–100. SDL −1 ("on power, level unknown") is mapped to `None` by callers.
    pub percent: u8,
    pub charging: bool,
}

/// A pad kind by name, Automatic and Xbox 360 included: the kind's brand, except the two kinds a
/// message words.
pub fn pad_name(pref: GamepadPref) -> &'static str {
    match pref {
        GamepadPref::Auto => pf_l10n::client::ring_pad_type_automatic(),
        GamepadPref::JoyConPair => pf_l10n::client::pad_kind_joycon_pair(),
        GamepadPref::Xbox360
        | GamepadPref::DualSense
        | GamepadPref::XboxOne
        | GamepadPref::DualShock4
        | GamepadPref::SteamController
        | GamepadPref::SteamDeck
        | GamepadPref::DualSenseEdge
        | GamepadPref::SwitchPro
        | GamepadPref::SteamController2
        | GamepadPref::SteamController2Puck
        | GamepadPref::XboxElite
        | GamepadPref::EightBitDoUltimate2
        | GamepadPref::EightBitDoPro2
        | GamepadPref::EightBitDoPro3
        | GamepadPref::HoripadSteam
        | GamepadPref::Switch2Pro
        | GamepadPref::Switch2GameCube
        | GamepadPref::RazerKishiV2
        | GamepadPref::RazerKishiV3
        | GamepadPref::RazerKishiV3Pro
        | GamepadPref::RazerKishiUltra => pref.brand(),
    }
}

impl PadInfo {
    /// Settings-list kind; `""` for a plain Xbox / standard pad.
    pub fn kind_label(&self) -> &'static str {
        kind_label(self.pref)
    }
}

/// The pad's name, or `""` for Automatic and a plain Xbox 360 pad.
fn kind_label(pref: GamepadPref) -> &'static str {
    match pref {
        GamepadPref::Auto | GamepadPref::Xbox360 => "",
        GamepadPref::DualSense
        | GamepadPref::XboxOne
        | GamepadPref::DualShock4
        | GamepadPref::SteamController
        | GamepadPref::SteamDeck
        | GamepadPref::DualSenseEdge
        | GamepadPref::SwitchPro
        | GamepadPref::SteamController2
        | GamepadPref::SteamController2Puck
        | GamepadPref::XboxElite
        | GamepadPref::EightBitDoUltimate2
        | GamepadPref::EightBitDoPro2
        | GamepadPref::EightBitDoPro3
        | GamepadPref::HoripadSteam
        | GamepadPref::JoyConPair
        | GamepadPref::Switch2Pro
        | GamepadPref::Switch2GameCube
        | GamepadPref::RazerKishiV2
        | GamepadPref::RazerKishiV3
        | GamepadPref::RazerKishiV3Pro
        | GamepadPref::RazerKishiUltra => pad_name(pref),
    }
}

#[cfg(test)]
mod menu_nav_tests {
    use super::*;

    /// Every kind's name and settings-list kind, written out by hand. Automatic and the Joy-Con
    /// pair are worded by messages, so these hold in every language.
    #[test]
    fn pad_names_and_kind_labels() {
        use GamepadPref::*;
        let automatic = pf_l10n::client::ring_pad_type_automatic();
        let joycons = pf_l10n::client::pad_kind_joycon_pair();
        #[rustfmt::skip]
        let rows = [
            (Auto,                 automatic,                 ""),
            (Xbox360,              "Xbox 360",                ""),
            (DualSense,            "DualSense",               "DualSense"),
            (XboxOne,              "Xbox One",                "Xbox One"),
            (DualShock4,           "DualShock 4",             "DualShock 4"),
            (SteamController,      "Steam Controller",        "Steam Controller"),
            (SteamDeck,            "Steam Deck",              "Steam Deck"),
            (DualSenseEdge,        "DualSense Edge",          "DualSense Edge"),
            (SwitchPro,            "Switch Pro",              "Switch Pro"),
            (SteamController2,     "Steam Controller 2",      "Steam Controller 2"),
            (SteamController2Puck, "Steam Controller 2 Puck", "Steam Controller 2 Puck"),
            (XboxElite,            "Xbox Elite Series 2",     "Xbox Elite Series 2"),
            (EightBitDoUltimate2,  "8BitDo Ultimate 2",       "8BitDo Ultimate 2"),
            (EightBitDoPro2,       "8BitDo Pro 2",            "8BitDo Pro 2"),
            (EightBitDoPro3,       "8BitDo Pro 3",            "8BitDo Pro 3"),
            (HoripadSteam,         "HORIPAD for Steam",       "HORIPAD for Steam"),
            (JoyConPair,           joycons,                   joycons),
            (Switch2Pro,           "Switch 2 Pro",            "Switch 2 Pro"),
            (Switch2GameCube,      "GameCube (Switch 2)",     "GameCube (Switch 2)"),
            (RazerKishiV2,         "Razer Kishi V2",          "Razer Kishi V2"),
            (RazerKishiV3,         "Razer Kishi V3",          "Razer Kishi V3"),
            (RazerKishiV3Pro,      "Razer Kishi V3 Pro",      "Razer Kishi V3 Pro"),
            (RazerKishiUltra,      "Razer Kishi Ultra",       "Razer Kishi Ultra"),
        ];
        assert_eq!(rows.map(|r| r.0), GamepadPref::ALL, "one row per kind");
        for (kind, name, label) in rows {
            assert_eq!(pad_name(kind), name, "{kind:?}");
            assert_eq!(kind_label(kind), label, "{kind:?}");
        }
    }

    fn sample() -> MenuSample {
        MenuSample::default()
    }

    fn events(nav: &mut MenuNav, s: &MenuSample, at: Instant) -> Vec<MenuEvent> {
        let mut out = Vec::new();
        nav.poll(s, at, &mut out);
        out
    }

    #[test]
    fn snapshot_adopts_held_state_without_firing() {
        let mut nav = MenuNav::new();
        let t = Instant::now();
        let mut held = sample();
        held.buttons[0] = true; // A
        held.lx = 30000; // right
        assert!(events(&mut nav, &held, t).is_empty(), "snapshot poll fired");
        assert!(events(&mut nav, &held, t + Duration::from_millis(10)).is_empty());
        assert!(events(&mut nav, &sample(), t + Duration::from_millis(20)).is_empty());
        assert_eq!(
            events(&mut nav, &held, t + Duration::from_millis(30)),
            vec![
                MenuEvent::Sector(Some(2)),
                MenuEvent::Confirm,
                MenuEvent::Move(MenuDir::Right)
            ]
        );
    }

    #[test]
    fn buttons_fire_on_rising_edge_only() {
        let mut nav = MenuNav::new();
        let t = Instant::now();
        events(&mut nav, &sample(), t); // consume the snapshot
        let mut s = sample();
        s.buttons[1] = true; // B
        assert_eq!(
            events(&mut nav, &s, t + Duration::from_millis(10)),
            vec![MenuEvent::Back]
        );
        for i in 2..20 {
            assert!(
                events(&mut nav, &s, t + Duration::from_millis(10 * i)).is_empty(),
                "held button re-fired"
            );
        }
    }

    #[test]
    fn reset_rearms_the_snapshot() {
        let mut nav = MenuNav::new();
        let t = Instant::now();
        events(&mut nav, &sample(), t);
        nav.reset();
        let mut s = sample();
        s.buttons[1] = true;
        assert!(
            events(&mut nav, &s, t + Duration::from_millis(10)).is_empty(),
            "post-reset poll fired a held button"
        );
    }

    #[test]
    fn direction_repeats_after_delay_at_interval() {
        let mut nav = MenuNav::new();
        let t = Instant::now();
        events(&mut nav, &sample(), t);
        let mut s = sample();
        s.dpad[3] = true; // right
        assert_eq!(
            events(&mut nav, &s, t + Duration::from_millis(10)),
            vec![MenuEvent::Move(MenuDir::Right)]
        );
        assert!(events(&mut nav, &s, t + Duration::from_millis(300)).is_empty());
        assert_eq!(
            events(&mut nav, &s, t + Duration::from_millis(400)),
            vec![MenuEvent::Move(MenuDir::Right)]
        );
        assert!(events(&mut nav, &s, t + Duration::from_millis(500)).is_empty());
        assert_eq!(
            events(&mut nav, &s, t + Duration::from_millis(570)),
            vec![MenuEvent::Move(MenuDir::Right)]
        );
        assert!(events(&mut nav, &sample(), t + Duration::from_millis(580)).is_empty());
        assert_eq!(
            events(&mut nav, &s, t + Duration::from_millis(590)),
            vec![MenuEvent::Move(MenuDir::Right)]
        );
    }

    #[test]
    fn direction_change_fires_immediately() {
        let mut nav = MenuNav::new();
        let t = Instant::now();
        events(&mut nav, &sample(), t);
        let mut right = sample();
        right.lx = 30000;
        let mut left = sample();
        left.lx = -30000;
        // 3 o'clock is the 1/2 edge; 9 o'clock is 4/5.
        assert_eq!(
            events(&mut nav, &right, t + Duration::from_millis(10)),
            vec![MenuEvent::Sector(Some(2)), MenuEvent::Move(MenuDir::Right)]
        );
        assert_eq!(
            events(&mut nav, &left, t + Duration::from_millis(20)),
            vec![MenuEvent::Sector(Some(5)), MenuEvent::Move(MenuDir::Left)]
        );
    }

    #[test]
    fn direction_resolution() {
        let mut s = sample();
        s.lx = MENU_DEADZONE as i16;
        assert_eq!(MenuNav::resolve_dir(&s), None);
        // Dominant axis wins; SDL +y = down.
        s.lx = 20000;
        s.ly = 25000;
        assert_eq!(MenuNav::resolve_dir(&s), Some(MenuDir::Down));
        s.ly = -25000;
        assert_eq!(MenuNav::resolve_dir(&s), Some(MenuDir::Up));
        s.lx = 26000;
        assert_eq!(MenuNav::resolve_dir(&s), Some(MenuDir::Right));
        s.lx = -26000;
        assert_eq!(MenuNav::resolve_dir(&s), Some(MenuDir::Left));
        let mut d = sample();
        d.dpad[1] = true;
        assert_eq!(MenuNav::resolve_dir(&d), Some(MenuDir::Down));
        d.lx = 30000;
        assert_eq!(MenuNav::resolve_dir(&d), Some(MenuDir::Right));
    }

    #[test]
    fn the_stick_angle_picks_a_ring_sector_with_hysteresis() {
        assert_eq!(ring_sector(0, 0, None), None);
        assert_eq!(
            ring_sector(12000, 12000, None),
            Some(2),
            "16 971 > 16 384, 45° = slot 2"
        );
        assert_eq!(ring_sector(11000, 11000, None), None, "15 556 < 16 384");
        // Six centres, 12 o'clock first, clockwise (SDL +y = down).
        assert_eq!(ring_sector(0, -30000, None), Some(0));
        assert_eq!(ring_sector(26000, -15000, None), Some(1));
        assert_eq!(ring_sector(26000, 15000, None), Some(2));
        assert_eq!(ring_sector(0, 30000, None), Some(3));
        assert_eq!(ring_sector(-26000, 15000, None), Some(4));
        assert_eq!(ring_sector(-26000, -15000, None), Some(5));
        let (x, y) = (14084, -26489); // 30 000 at 28°
        assert_eq!(ring_sector(x, y, None), Some(0));
        let (x, y) = (15897, -25441); // 30 000 at 32°
        assert_eq!(
            ring_sector(x, y, Some(0)),
            Some(0),
            "5° of overlap holds it"
        );
        assert_eq!(ring_sector(x, y, None), Some(1));
        assert_eq!(
            ring_sector(x, y, Some(5)),
            Some(1),
            "36° from slot 5's edge lets go"
        );
        // Engaged sector releases under MENU_RELEASE, not the deadzone.
        assert_eq!(ring_sector(0, -12000, Some(0)), Some(0));
        assert_eq!(ring_sector(0, -9000, Some(0)), None);
    }

    #[test]
    fn the_sector_goes_out_before_the_move_and_only_on_change() {
        let mut nav = MenuNav::new();
        let t0 = Instant::now();
        assert!(events(&mut nav, &sample(), t0).is_empty(), "snapshot");
        let mut s = sample();
        s.lx = 26000;
        s.ly = 15000;
        assert_eq!(
            events(&mut nav, &s, t0),
            vec![MenuEvent::Sector(Some(2)), MenuEvent::Move(MenuDir::Right)]
        );
        assert!(
            events(&mut nav, &s, t0).is_empty(),
            "held: no repeat yet, no new sector"
        );
        s.ly = -15000;
        assert_eq!(events(&mut nav, &s, t0), vec![MenuEvent::Sector(Some(1))]);
        assert_eq!(
            events(&mut nav, &sample(), t0),
            vec![MenuEvent::Sector(None)],
            "neutral releases the sector"
        );
    }

    #[test]
    fn engaged_direction_holds_until_its_own_axis_releases() {
        // Engaged DOWN holds while ly is above MENU_RELEASE even if lx dominates.
        let mut nav = MenuNav::new();
        let t = Instant::now();
        events(&mut nav, &sample(), t);
        let mut s = sample();
        s.ly = 25_000;
        assert_eq!(
            events(&mut nav, &s, t + Duration::from_millis(10)),
            vec![MenuEvent::Sector(Some(3)), MenuEvent::Move(MenuDir::Down)]
        );
        s.lx = 30_000;
        s.ly = 12_000; // above MENU_RELEASE (9830), below MENU_DEADZONE
        assert_eq!(
            events(&mut nav, &s, t + Duration::from_millis(20)),
            vec![MenuEvent::Sector(Some(2))],
            "the dominant-axis flip fired RIGHT while DOWN was still engaged; the ring's \
             sector, which has no axis to hold, followed the angle to 4 o'clock"
        );
        s.ly = 5_000;
        assert_eq!(
            events(&mut nav, &s, t + Duration::from_millis(30)),
            vec![MenuEvent::Move(MenuDir::Right)]
        );
        // No hold across sign.
        s.lx = -30_000;
        assert_eq!(
            events(&mut nav, &s, t + Duration::from_millis(40)),
            vec![MenuEvent::Sector(Some(4)), MenuEvent::Move(MenuDir::Left)]
        );
    }

    #[test]
    fn shoulder_and_face_button_mapping() {
        let mut nav = MenuNav::new();
        let t = Instant::now();
        events(&mut nav, &sample(), t);
        let mut s = sample();
        s.buttons = [false, false, true, true, true, true, true, true]; // x, y, l1, r1, ☰, ⧉
        assert_eq!(
            events(&mut nav, &s, t + Duration::from_millis(10)),
            vec![
                MenuEvent::Tertiary,
                MenuEvent::Secondary,
                MenuEvent::JumpBack,
                MenuEvent::JumpForward,
                MenuEvent::Menu,
                MenuEvent::View,
            ]
        );
    }

    fn pull(l2: i16, r2: i16) -> MenuSample {
        MenuSample {
            triggers: [l2, r2],
            ..sample()
        }
    }

    #[test]
    fn a_slow_pull_is_one_press() {
        let mut nav = MenuNav::new();
        let t = Instant::now();
        events(&mut nav, &sample(), t);
        // Down to the stop in 320 ms with a finger that trembles about the point where it engages.
        let travel = [
            4_000, 12_000, 16_500, 16_200, 16_500, 15_000, 24_000, 32_767,
        ];
        let mut out = Vec::new();
        for (i, r2) in travel.into_iter().enumerate() {
            nav.poll(
                &pull(0, r2),
                t + Duration::from_millis(40 * i as u64),
                &mut out,
            );
        }
        assert_eq!(out, [MenuEvent::PageForward]);
        out.clear();
        for (i, r2) in [20_000, 10_000, 9_000, 12_000, 16_000]
            .into_iter()
            .enumerate()
        {
            nav.poll(
                &pull(0, r2),
                t + Duration::from_millis(330 + i as u64),
                &mut out,
            );
        }
        assert!(out.is_empty(), "let go, and not pulled again: {out:?}");
        nav.poll(&pull(0, 17_000), t + Duration::from_millis(340), &mut out);
        assert_eq!(out, [MenuEvent::PageForward], "a second pull");
    }

    #[test]
    fn a_held_trigger_repeats_as_a_direction_does() {
        let run = |held: MenuSample| {
            let mut nav = MenuNav::new();
            let t = Instant::now();
            events(&mut nav, &sample(), t);
            (0..200)
                .filter(|i| !events(&mut nav, &held, t + Duration::from_millis(i * 10)).is_empty())
                .collect::<Vec<u64>>()
        };
        let right = MenuSample {
            dpad: [false, false, false, true],
            ..sample()
        };
        let at = run(pull(i16::MAX, 0));
        assert_eq!(at, run(right));
        assert_eq!(at[..3], [0, 38, 54]);
    }

    #[test]
    fn a_trigger_held_over_a_reset_fires_only_after_it_is_let_go() {
        let mut nav = MenuNav::new();
        let t = Instant::now();
        let held = pull(i16::MAX, 0);
        assert!(events(&mut nav, &held, t).is_empty());
        assert!(events(&mut nav, &sample(), t).is_empty());
        assert_eq!(events(&mut nav, &held, t), [MenuEvent::PageBack]);
        nav.reset();
        assert!(events(&mut nav, &held, t).is_empty());
        let both = pull(i16::MAX, i16::MAX);
        assert_eq!(events(&mut nav, &both, t), [MenuEvent::PageForward]);
    }
}
