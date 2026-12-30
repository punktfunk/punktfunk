//! The SDL side of [`GamepadService`](super::GamepadService): the pad list, forwarded
//! slots, input forwarding, menu navigation, and the rumble/HID-output render. [`run`]
//! drives a [`Worker`] on its own thread; [`GamepadPump`](super::GamepadPump) drives one
//! from the caller's loop. Player numbers come from [`Numbers`]: a slot opens on its
//! controller's number minus one, and a resting controller is declared at its first press.
//!
//! Each side of the window keeps its own asks and menu navigation ([`Side`]) and its own
//! stream. A controller is a slot on the stream of its side, or a menu pad of its side's
//! console.

use super::cue::CuePad;
use super::cue_player::{CuePlayer, SDL_SETTLE};
use super::feedback::{hid_plan, is_dualsense, rumble_verdict, HidPlan, HidTarget, RumbleVerdict};
use super::numbers::{arrival_flags, counted, flash, Lit, Numbers, Resumed};
use super::route::{
    self, menu_events, ring_on_select_a, route, Action, Gates, MenuReads, PadInput, PadMenuEvent,
    PadRoute, Prefs, Side, Steer,
};
use super::{
    is_steam_deck, set_valve_hidapi, Ctl, LinkAction, LinkHook, PadCmd, PadReading, PadsHook,
    ShortcutFired, PAD_TEST,
};
use crate::ds5::Ds5Feedback;
use crate::haptics::{Feel, Hands};
use crate::menu_nav::{MenuSample, PadBattery, PadInfo, PadLink, MENU_DEADZONE};
use crate::settings::PAD_SPEAKER_VOLUME_DEFAULT;
use crate::shortcuts::{pad_events, Binding, Phase};
use crate::sides::{SideId, Sides};
use crate::switch_rumble;
use punktfunk_core::audio::pad_mix;
use punktfunk_core::client::{ActuatorQuirks, NativeClient, RumbleCommand};
use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::{gamepad as wire, InputEvent, InputKind};
use punktfunk_core::quic::{HidOutput, RichInput, HID_RAW_FEATURE};
use std::cell::Cell;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// SDL gyro is rad/s and accel is m/s²; the DualSense report wants the wire LSBs
/// ([`wire::MOTION_GYRO_LSB_PER_DEG_S`] / [`wire::MOTION_ACCEL_LSB_PER_G`]).
const GYRO_LSB_PER_RAD_S: f32 =
    wire::MOTION_GYRO_LSB_PER_DEG_S as f32 * 180.0 / std::f32::consts::PI;
const ACCEL_LSB_PER_G: f32 = wire::MOTION_ACCEL_LSB_PER_G as f32;
const G: f32 = 9.80665;

/// Deck actuator keepalive, declared as [`ActuatorQuirks`] at slot open. The built-in
/// actuator decays inside SDL's ~2 s rumble resend, and an identical `set_rumble` is a
/// no-op, so a steady level pulses unless re-kicked sub-decay; 40 ms matches SDL's
/// Steam Controller 2 driver. The engine owns timing and 1-LSB jitter.
const DECK_RUMBLE_KEEPALIVE_MS: u16 = 40;

/// Gap between two asks for a Deck's motion sensors. A write shows in the reports within
/// 10 ms; this bounds a refused one to four a second.
const DECK_IMU_RETRY: Duration = Duration::from_millis(250);

/// Steam on a Deck turns the built-in controller's IMU off while its own layout binds no
/// gyro, again on every overlay close. Off reads zero on all six axes; a live IMU never
/// does, gravity is always there.
fn deck_imu_off(pref: GamepadPref, gyro: [i16; 3], accel: [i16; 3]) -> bool {
    pref == GamepadPref::SteamDeck && gyro == [0; 3] && accel == [0; 3]
}

/// Open-pad battery re-read, far slower than the worker loop's tick (see [`run`]). The read
/// is a cached HID report.
const BATTERY_POLL: Duration = Duration::from_secs(15);

/// Open-pad power report. `None` is wired-no-battery, error, unknown, and SDL's `-1`
/// percent — draw no battery, never 0 % (that looks like empty).
fn battery_of(pad: &sdl3::gamepad::Gamepad) -> Option<PadBattery> {
    use sdl3::joystick::PowerLevel;
    let info = pad.power_info();
    let charging = match info.state {
        PowerLevel::OnBattery => false,
        PowerLevel::Charging | PowerLevel::Charged => true,
        PowerLevel::NoBattery | PowerLevel::Error | PowerLevel::Unknown => return None,
    };
    if info.percentage < 0 {
        return None;
    }
    Some(PadBattery {
        percent: info.percentage.min(100) as u8,
        charging,
    })
}

/// Every open controller's power, read on one clock: each [`BATTERY_POLL`], and at once when a
/// controller opens or closes.
#[derive(Default)]
struct Batteries {
    read: Vec<(u32, Option<PadBattery>)>,
    at: Option<Instant>,
}

impl Batteries {
    /// The open controllers are `open`: true when they are due a read.
    fn due(&self, open: &[u32], now: Instant) -> bool {
        let same =
            self.read.len() == open.len() && (self.read.iter()).all(|(id, _)| open.contains(id));
        !same
            || self
                .at
                .is_none_or(|t| now.saturating_duration_since(t) >= BATTERY_POLL)
    }

    /// The levels read at `now`. True when the board shows something new.
    fn set(&mut self, read: Vec<(u32, Option<PadBattery>)>, now: Instant) -> bool {
        self.at = Some(now);
        let moved = read != self.read;
        self.read = read;
        moved
    }

    fn of(&self, id: u32) -> Option<PadBattery> {
        self.read
            .iter()
            .find(|(r, _)| *r == id)
            .and_then(|(_, b)| *b)
    }
}

/// Identify's rumble: both motors at half, a little under half a second.
const IDENTIFY_RUMBLE: (u16, u16, u32) = (0x8000, 0x8000, 400);
/// Identify's light while it is on.
const IDENTIFY_WHITE: [u8; 3] = [255, 255, 255];

/// Log every joystick SDL sees, gamepad or not. A controller SDL has no mapping
/// for never becomes a pad, so this line is the only place it shows up.
fn log_joysticks(subsystem: &sdl3::GamepadSubsystem) {
    let mut count = 0i32;
    // SAFETY: the subsystem exists, so SDL's joystick code is initialised. The
    // call returns null or an array of `count` ids that the caller frees.
    let ids = unsafe { sdl3::sys::joystick::SDL_GetJoysticks(&mut count) };
    if ids.is_null() {
        return;
    }
    // SAFETY: non-null, `count` ids long, and not freed until the line below.
    let list = unsafe { std::slice::from_raw_parts(ids, count.max(0) as usize) }.to_vec();
    // SAFETY: `ids` came from `SDL_GetJoysticks` and is freed exactly once.
    unsafe { sdl3::sys::stdinc::SDL_free(ids.cast()) };
    if list.is_empty() {
        tracing::info!("no controller seen at session start");
    }
    for id in list.into_iter().map(sdl3::joystick::JoystickId::from) {
        tracing::info!(
            id = format_args!(
                "{:04x}:{:04x}",
                subsystem.vendor_for_id(id).unwrap_or(0),
                subsystem.product_for_id(id).unwrap_or(0)
            ),
            name = %subsystem.name_for_id(id).unwrap_or_default(),
            path = %subsystem.path_for_id(id).unwrap_or_default(),
            gamepad = subsystem.is_gamepad(id),
            "controller seen at session start"
        );
    }
}

fn pref_for_type(t: sdl3::gamepad::GamepadType) -> GamepadPref {
    use sdl3::gamepad::GamepadType as T;
    match t {
        T::PS5 => GamepadPref::DualSense,
        T::PS4 => GamepadPref::DualShock4,
        T::XboxOne => GamepadPref::XboxOne,
        T::NintendoSwitchPro => GamepadPref::SwitchPro,
        // A single Joy-Con is half a pad and stays on the Xbox 360 fallback.
        T::NintendoSwitchJoyconPair => GamepadPref::JoyConPair,
        _ => GamepadPref::Xbox360,
    }
}

/// Kind declared in [`InputKind::GamepadArrival`]: an explicit setting emulates that
/// pad on every slot; `Auto` keeps per-pad detection. Applied per pad, not only in
/// Hello — the host builds each virtual device from arrival. Local feedback still
/// uses the physical kind (the controller in hand, not the host's pretence).
fn declared_kind(setting: GamepadPref, physical: GamepadPref) -> GamepadPref {
    match setting {
        GamepadPref::Auto => physical,
        explicit => explicit,
    }
}

/// What SDL's HIDAPI driver calls the Deck's built-in controller.
const DECK_NAME: &str = "Steam Deck";

/// A Deck's pad list: its own controls once, and no shadow. Steam Input lists a pad for the
/// Deck's own controls and one for each external pad SDL already lists (the session clears
/// Steam's device filter). The Deck's controls are the raw 28DE:1205 when a session has it,
/// else Steam's pad for them ([`deck_stand_in`]). A Steam Controller is listed raw too: its SDL
/// drivers stay on while the Deck's is off.
fn fold_deck_shadows(list: &mut Vec<PadInfo>) {
    let keep = match list.iter().any(raw_deck) {
        true => None,
        false => deck_stand_in(list.iter().filter_map(|p| Some((p.id.parse().ok()?, p)))),
    };
    list.retain(|p| !p.steam_virtual || p.id.parse().ok() == keep);
}

/// The Deck's built-in controller listed raw (`28DE:1205`: SDL's in-session driver, or the
/// kernel's while Steam is not running), not Steam Input's pad for it.
fn raw_deck(p: &PadInfo) -> bool {
    !p.steam_virtual && p.pref == GamepadPref::SteamDeck
}

/// Where [`PadInfo::key`] starts for a pad Steam reports with the Deck's own USB ids.
const DECK_KEY: &str = "28de:1205:";

/// Of a Deck's `pads` in plug order, Steam's pad for the Deck's own controls: the one Steam
/// reports with the Deck's ids, else Steam's first. Every other Steam pad shadows an external
/// controller.
fn deck_stand_in<'a>(pads: impl Iterator<Item = (u32, &'a PadInfo)>) -> Option<u32> {
    let steam: Vec<(u32, &PadInfo)> = pads.filter(|(_, p)| p.steam_virtual).collect();
    let named = steam.iter().find(|(_, p)| p.key.starts_with(DECK_KEY));
    named.or(steam.first()).map(|(id, _)| *id)
}

/// The two handles of a Deck's own controls among its `pads`: the one the player rules know
/// them by, and Steam's pad for them while that is another. The rules know the raw pad while
/// SDL lists it, else Steam's pad.
fn deck_handles(pads: &[(u32, PadInfo)]) -> (Option<u32>, Option<u32>) {
    let stand_in = deck_stand_in(pads.iter().map(|(id, p)| (*id, p)));
    match pads.iter().find(|(_, p)| raw_deck(p)) {
        Some((raw, _)) => (Some(*raw), stand_in),
        None => (stand_in, None),
    }
}

/// What menu mode opens of `ids`. While Steam lists a pad for the Deck's own controls
/// ([`deck_stand_in`] of `order`), it stands in for the raw Deck controller: the raw pad stays
/// listed after a session until its removal arrives, and opening it clears lizard mode. With
/// Steam not running, the raw pad opens.
fn menu_pads(ids: Vec<u32>, order: &[u32], info: impl Fn(u32) -> Option<PadInfo>) -> Vec<u32> {
    let listed: Vec<(u32, PadInfo)> = (order.iter())
        .filter_map(|&id| Some((id, info(id)?)))
        .collect();
    let Some(stand_in) = deck_stand_in(listed.iter().map(|(id, p)| (*id, p))) else {
        return ids;
    };
    let raw = |id: u32| listed.iter().any(|(l, p)| *l == id && raw_deck(p));
    let mut out = Vec::new();
    for id in ids {
        let id = if raw(id) { stand_in } else { id };
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// The controller an input test names, while that is a Deck's own controls. `named`: what the
/// running tests name, `deck`: whether a handle is those controls. The controls change handle
/// once the test turns the Deck driver on, so the test that began (`was`) keeps them to its end.
fn deck_test(was: Option<u32>, named: &[u32], deck: impl Fn(u32) -> bool) -> Option<u32> {
    was.filter(|id| named.contains(id))
        .or_else(|| named.iter().copied().find(|&id| deck(id)))
}

/// What the streams forward of `ids`: each controller on a side that `forwards`. A controller
/// with no side forwards nothing.
fn forwarded(
    ids: Vec<u32>,
    side_of: impl Fn(u32) -> Option<SideId>,
    forwards: impl Fn(SideId) -> bool,
) -> Vec<u32> {
    (ids.into_iter())
        .filter(|&id| side_of(id).is_some_and(&forwards))
        .collect()
}

/// One per-transition event tagged with wire pad index (`flags`). Core folds these into
/// seq'd [`GamepadState`](punktfunk_core::input::InputKind::GamepadState) keyed on that index.
fn send(connector: &NativeClient, kind: InputKind, code: u32, x: i32, pad: u8) {
    let _ = connector.send_input(&InputEvent {
        kind,
        _pad: [0; 3],
        code,
        x,
        y: 0,
        flags: pad as u32,
    });
}

fn button_bit(b: sdl3::gamepad::Button) -> Option<u32> {
    use sdl3::gamepad::Button;
    Some(match b {
        Button::South => wire::BTN_A,
        Button::East => wire::BTN_B,
        Button::West => wire::BTN_X,
        Button::North => wire::BTN_Y,
        Button::Back => wire::BTN_BACK,
        Button::Start => wire::BTN_START,
        Button::Guide => wire::BTN_GUIDE,
        Button::LeftStick => wire::BTN_LS_CLICK,
        Button::RightStick => wire::BTN_RS_CLICK,
        Button::LeftShoulder => wire::BTN_LB,
        Button::RightShoulder => wire::BTN_RB,
        Button::DPadUp => wire::BTN_DPAD_UP,
        Button::DPadDown => wire::BTN_DPAD_DOWN,
        Button::DPadLeft => wire::BTN_DPAD_LEFT,
        Button::DPadRight => wire::BTN_DPAD_RIGHT,
        Button::Touchpad => wire::BTN_TOUCHPAD,
        // PADDLE1/2/3/4 = R4/L4/R5/L5 (host `input::gamepad`).
        Button::RightPaddle1 => wire::BTN_PADDLE1,
        Button::LeftPaddle1 => wire::BTN_PADDLE2,
        Button::RightPaddle2 => wire::BTN_PADDLE3,
        Button::LeftPaddle2 => wire::BTN_PADDLE4,
        Button::Misc1 => wire::BTN_MISC1,
        // A two-trackpad Steam pad's Misc2 is a trackpad click; `steam_click_surface` takes it first.
        Button::Misc2 => wire::BTN_MISC2,
        _ => return None,
    })
}

/// The menu-navigation state of one open pad. Read off the handle, not from events — the
/// console polls, so a stick that never moves again still holds its direction.
fn menu_sample(pad: &sdl3::gamepad::Gamepad) -> MenuSample {
    use sdl3::gamepad::{Axis, Button};
    MenuSample {
        buttons: [
            pad.button(Button::South),
            pad.button(Button::East),
            pad.button(Button::West),
            pad.button(Button::North),
            pad.button(Button::LeftShoulder),
            pad.button(Button::RightShoulder),
            pad.button(Button::Start),
            pad.button(Button::Back),
        ],
        triggers: [pad.axis(Axis::TriggerLeft), pad.axis(Axis::TriggerRight)],
        lx: pad.axis(Axis::LeftX),
        ly: pad.axis(Axis::LeftY),
        dpad: [
            pad.button(Button::DPadUp),
            pad.button(Button::DPadDown),
            pad.button(Button::DPadLeft),
            pad.button(Button::DPadRight),
        ],
    }
}

/// A press for the player numbers: a button going down, or a stick or trigger past
/// [`MENU_DEADZONE`], half its travel. The menu sample is no help: it reads some inputs only.
fn is_press(event: &sdl3::event::Event) -> bool {
    use sdl3::event::Event;
    match *event {
        Event::GamepadButtonDown { .. } => true,
        Event::GamepadAxisMotion { value, .. } => {
            i32::from(value).unsigned_abs() > u32::from(MENU_DEADZONE)
        }
        _ => false,
    }
}

/// SDL's bus number for Bluetooth, the first two bytes of a joystick GUID.
const BUS_BLUETOOTH: u16 = 0x05;

/// The link from a pad's GUID bus and, for an open pad, SDL's connection state.
fn pad_link(bus: u16, state: Option<sdl3::joystick::ConnectionState>) -> PadLink {
    use sdl3::joystick::ConnectionState;
    match (bus, state) {
        (BUS_BLUETOOTH, _) => PadLink::Bluetooth,
        (_, Some(ConnectionState::Wired)) => PadLink::Usb,
        (_, Some(ConnectionState::Wireless)) => PadLink::Wireless,
        _ => PadLink::Unknown,
    }
}

/// The pad an input transition came from. `None` for hotplug and everything else.
fn input_pad(event: &sdl3::event::Event) -> Option<u32> {
    use sdl3::event::Event;
    match *event {
        Event::GamepadButtonDown { which, .. }
        | Event::GamepadButtonUp { which, .. }
        | Event::GamepadAxisMotion { which, .. }
        | Event::GamepadTouchpadDown { which, .. }
        | Event::GamepadTouchpadMotion { which, .. }
        | Event::GamepadTouchpadUp { which, .. }
        | Event::GamepadSensorUpdated { which, .. } => Some(which.raw()),
        _ => None,
    }
}

/// Every SDL button [`button_bit`] maps.
const BUTTONS: [sdl3::gamepad::Button; 22] = {
    use sdl3::gamepad::Button::*;
    [
        South,
        East,
        West,
        North,
        Back,
        Start,
        Guide,
        LeftStick,
        RightStick,
        LeftShoulder,
        RightShoulder,
        DPadUp,
        DPadDown,
        DPadLeft,
        DPadRight,
        Touchpad,
        RightPaddle1,
        LeftPaddle1,
        RightPaddle2,
        LeftPaddle2,
        Misc1,
        Misc2,
    ]
};

/// LX LY RX RY, then LT RT: the order of [`PadReading::axes`].
const AXES: [sdl3::gamepad::Axis; 6] = {
    use sdl3::gamepad::Axis::*;
    [LeftX, LeftY, RightX, RightY, TriggerLeft, TriggerRight]
};

/// What the console's input test shows: buttons held on any pad, axes of the one pushed furthest.
fn pad_reading(pads: &[(u32, &sdl3::gamepad::Gamepad)]) -> PadReading {
    let mut reading = PadReading::default();
    let mut furthest = -1.0;
    for (_, pad) in pads {
        let two_pads = pad.touchpads_count() >= 2;
        for b in BUTTONS.into_iter().filter(|&b| pad.button(b)) {
            press(&mut reading, two_pads, b);
        }
        // SDL numbers a Valve pad's trackpads left, right; a lone touchpad is 0.
        let order: &[(u16, usize)] = if two_pads {
            &[(1, 0), (0, 1)]
        } else {
            &[(0, 0)]
        };
        for &(touchpad, i) in order {
            reading.fingers[i] = reading.fingers[i].or_else(|| finger(pad, touchpad));
        }
        let axes = AXES.map(|a| (f32::from(pad.axis(a)) / 32767.0).clamp(-1.0, 1.0));
        let reach: f32 = axes.iter().map(|v| v * v).sum();
        if reach > furthest {
            furthest = reach;
            reading.axes = axes;
        }
    }
    reading
}

/// One held button into the input test's reading. A two-trackpad pad clicks its left pad as
/// `touchpad` and its right as `misc2` (SDL's Deck and Triton mappings).
fn press(reading: &mut PadReading, two_pads: bool, b: sdl3::gamepad::Button) {
    use sdl3::gamepad::Button;
    match (two_pads, b) {
        (true, Button::Touchpad) => reading.left_pad = true,
        (true, Button::Misc2) => reading.buttons |= wire::BTN_TOUCHPAD,
        _ => reading.buttons |= button_bit(b).unwrap_or(0),
    }
}

/// A two-trackpad Steam pad's stick touch: SDL maps the left as `misc3`, the right as `misc4`.
/// Other pads put real buttons there, with no wire bit.
fn stick_touch_bit(two_pads: bool, b: sdl3::gamepad::Button) -> Option<u32> {
    use sdl3::gamepad::Button;
    match (two_pads, b) {
        (true, Button::Misc3) => Some(wire::BTN_LS_TOUCH),
        (true, Button::Misc4) => Some(wire::BTN_RS_TOUCH),
        _ => None,
    }
}

/// Finger 0 on `touchpad`, −1…1 each, +y down; `None` while it is up.
fn finger(pad: &sdl3::gamepad::Gamepad, touchpad: u16) -> Option<(f32, f32)> {
    let (mut down, mut x, mut y, mut pressure) = (false, 0.0f32, 0.0f32, 0.0f32);
    // SAFETY: `pad` keeps the handle open for this call; SDL only writes the four out-params.
    let ok = unsafe {
        sdl3::sys::gamepad::SDL_GetGamepadTouchpadFinger(
            pad.raw(),
            touchpad.into(),
            0,
            &mut down,
            &mut x,
            &mut y,
            &mut pressure,
        )
    };
    (ok && down).then_some((x * 2.0 - 1.0, y * 2.0 - 1.0))
}

/// SDL sticks are +y = down; the wire (XInput) is +y = up. Triggers 0..32767 → 0..255.
fn axis_value(axis: sdl3::gamepad::Axis, v: i16) -> (u32, i32) {
    use sdl3::gamepad::Axis;
    match axis {
        Axis::LeftX => (wire::AXIS_LS_X, (v as i32).max(-32767)),
        Axis::LeftY => (wire::AXIS_LS_Y, -(v as i32).max(-32767)),
        Axis::RightX => (wire::AXIS_RS_X, (v as i32).max(-32767)),
        Axis::RightY => (wire::AXIS_RS_Y, -(v as i32).max(-32767)),
        Axis::TriggerLeft => (wire::AXIS_LT, (v as i32).clamp(0, 32767) >> 7),
        Axis::TriggerRight => (wire::AXIS_RT, (v as i32).clamp(0, 32767) >> 7),
    }
}

/// Decimal or `0x`-hex (DS5 report bytes are named in hex). `None` on a typo so it
/// falls back to the default rather than to zero.
fn env_u8(key: &str) -> Option<u8> {
    let v = std::env::var(key).ok()?;
    let v = v.trim();
    match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        Some(hex) => u8::from_str_radix(hex, 16).ok(),
        None => v.parse().ok(),
    }
}

/// Puts a DualSense's sound on its own speaker: its channel 1 powers up on the headphone jack.
pub(super) fn speaker_route_packet() -> [u8; 47] {
    Ds5Feedback::speaker_enable_packet(
        env_u8("PUNKTFUNK_PAD_SPEAKER_VOLUME").unwrap_or(0x64),
        env_u8("PUNKTFUNK_PAD_SPEAKER_PATH").unwrap_or(0x20),
    )
}

/// One forwarded controller while a stream is attached on its side. Opening grabs the hidraw
/// node (SDL HIDAPI); idle/menu never populates slots.
struct Slot {
    /// SDL instance id (`ControllerDevice*::which`).
    id: u32,
    /// The side whose stream it is declared on.
    side: SideId,
    /// [`PadInfo::key`], the handle a per-pad setting hangs off.
    key: String,
    /// Wire pad index: the controller's player number minus one, fixed for the slot's life.
    index: u8,
    pad: sdl3::gamepad::Gamepad,
    /// Physical kind, captured at open so feedback paths need no `&mut` SDL re-query.
    pref: GamepadPref,
    /// Kind declared in [`InputKind::GamepadArrival`] — the host's pretence, not `pref`.
    declared: GamepadPref,
    last_axis: [i32; 6],
    /// Held buttons, this pad's shortcuts, a local Guide: where its input goes.
    route: PadRoute,
    /// Host-believed contacts `(surface, finger)`; lifted on close. 0 = legacy pad, 1/2 = Steam.
    held_touches: std::collections::HashSet<(u8, u8)>,
    /// Per Steam surface (0 = left, 1 = right): last wire coords, finger-down and pressure.
    /// Clicks carry no position or pressure, so the click forward reuses the live contact.
    surface_last: [(i16, i16, bool, u16); 2],
    /// Held Steam-pad clicks: motion frames would otherwise clear the bit host-side.
    held_clicks: [bool; 2],
    last_accel: [i16; 3],
    /// At least one motion sample went out — gates the zero-gyro park in [`Worker::flush_slot`].
    sent_motion: bool,
    /// Log-once: this path runs at the pad's sensor rate.
    motion_unreachable_logged: bool,
    /// When this Deck's motion sensors were last asked for ([`DECK_IMU_RETRY`]).
    imu_asked: Option<Instant>,
    /// bit0 = haptics, bit1 = speaker. Nonzero only for tier-A; bit0 also suppresses wire rumble
    /// while haptics frames arrive.
    audio_caps: u8,
    rumble_suppressed_logged: bool,
    /// Log-once: a backend without trigger motors (evdev) refuses every live level.
    trigger_rumble_logged: bool,
    /// A wire rumble went out since the coils were last armed; SDL's rumble bits mute them.
    coils_muted: bool,
    /// Raw passthrough for a Steam Controller declared as itself, either generation.
    sc2: Option<crate::sc2_capture::Sc2Capture>,
    /// A second handle on a Deck's node for the host's trackpad haptics, opened at the first.
    deck_hid: Option<crate::sc2_capture::Dev>,
    /// The host sent raw writes or Switch rumble reports, so those own the motors and wire
    /// rumble is skipped.
    raw_rumble: bool,
    /// When a Deck's own controls began to play through Steam's pad, until [`RAW_DECK_WAIT`]
    /// has passed. `None` on any other pad.
    stand_in_since: Option<Instant>,
    /// [`PadInfo::limited`].
    limited: bool,
    /// The host's Switch rumble reports, once one arrives for this Switch Pro.
    hd: Option<switch_rumble::Pacer>,
    /// SDL refused a Switch rumble report; wire rumble plays for the rest of the slot's life.
    hd_refused: bool,
    /// The last level SDL was given moved a motor, and when it was given.
    sdl_level: Option<(bool, Instant)>,
}

impl Slot {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: u32,
        side: SideId,
        key: String,
        index: u8,
        pref: GamepadPref,
        declared: GamepadPref,
        pad: sdl3::gamepad::Gamepad,
        route: PadRoute,
    ) -> Slot {
        Slot {
            id,
            side,
            key,
            index,
            pad,
            pref,
            declared,
            last_axis: [i32::MIN; 6],
            route,
            held_touches: std::collections::HashSet::new(),
            surface_last: [(0, 0, false, 0); 2],
            held_clicks: [false; 2],
            last_accel: [0; 3],
            sent_motion: false,
            motion_unreachable_logged: false,
            imu_asked: None,
            audio_caps: 0,
            rumble_suppressed_logged: false,
            trigger_rumble_logged: false,
            coils_muted: false,
            sc2: None,
            deck_hid: None,
            raw_rumble: false,
            stand_in_since: None,
            limited: false,
            hd: None,
            hd_refused: false,
            sdl_level: None,
        }
    }

    /// Two touchpads: `TouchpadEx` surface encoding and pad-click re-route.
    fn is_multi_touchpad(&self) -> bool {
        self.pad.touchpads_count() >= 2
    }
}

/// The event a rumble update pushes to end the worker's wait; it carries nothing.
struct RumbleWake;

/// SDL lists the raw Deck controller well within this once its driver is on. A stream that
/// still plays through Steam's pad then has no grips, trackpads or gyro.
const RAW_DECK_WAIT: Duration = Duration::from_secs(2);

/// When the first Switch rumble report may be written. Only a level SDL may still hold or have
/// queued makes it wait; a pad SDL never rumbled takes it at once.
fn hd_start(sdl_level: Option<(bool, Instant)>, now: Instant) -> Instant {
    match sdl_level {
        Some((held, at)) if held || now.duration_since(at) < SDL_SETTLE => now + SDL_SETTLE,
        _ => now,
    }
}

pub(super) struct Worker {
    subsystem: sdl3::GamepadSubsystem,
    /// Handed to each attached session: a rumble update ends the event wait at once.
    rumble_wake: Arc<dyn Fn() + Send + Sync>,
    pads_out: Arc<Mutex<Vec<PadInfo>>>,
    active_out: Arc<Mutex<Option<PadInfo>>>,
    /// Told the count whenever [`Self::publish`] changes it ([`Ctl::PadsHook`]).
    pads_hook: Option<PadsHook>,
    /// Told what the console asks of a Bluetooth controller's link ([`Ctl::LinkHook`]).
    link_hook: Option<LinkHook>,
    /// Open only while a stream is attached on the pad's side; opening grabs hardware.
    slots: Vec<Slot>,
    /// Forwarded pads open on a streaming side and not yet declared to its host: a controller
    /// that rests waits here for its first press. Mutually exclusive with `slots` per pad.
    undeclared: Vec<(u32, sdl3::gamepad::Gamepad)>,
    /// The player numbers, one table for every side.
    numbers: Numbers,
    /// Menu pads: each pad whose side shows its console, or a ring before its stream attaches.
    /// Mutually exclusive with `slots`. EVERY controller the rules count, not the newest one:
    /// a second controller is otherwise dead on the console, and one left shut keeps the dark
    /// lightbar `reset_slot_feedback` gave it.
    menu_open: Vec<(u32, sdl3::gamepad::Gamepad)>,
    /// The console's haptic cues on the menu pads.
    cues: CuePlayer,
    /// Each side's input test and its last reading, so a test only hears changes.
    pad_test_last: Vec<(SideId, PadReading)>,
    /// On a Deck, the handle the player rules know its own controls by ([`deck_handles`]).
    deck: Option<u32>,
    /// On a Deck, Steam's pad for its own controls while the rules know them by the raw pad.
    /// Menu mode opens it, and it answers as the raw pad ([`Self::known_as`]).
    deck_stand_in: Option<u32>,
    /// The handle an input test names while it tests a Deck's own controls ([`deck_test`]).
    /// The Deck driver is on for it, so the test reads the raw pad.
    deck_test: Option<u32>,
    /// Each open controller's power. Cached: [`publish`](Self::publish) runs on every hotplug.
    batteries: Batteries,
    /// What the menu pads' lights show, the ones no stream holds.
    lit: Lit,
    /// The menu pad Identify flashes, when it began, and whether its light is on now.
    identifying: Option<(u32, Instant, Option<bool>)>,
    /// Connected ids in connection order (metadata only, no open).
    order: Vec<u32>,
    /// Each side the client named: its menu mode, mask and ring, and its menu navigation.
    sides: Vec<Side>,
    /// The window's sides and who is on each ([`Ctl::Sides`]).
    placement: Sides,
    /// The menu navigation of each controller with no side during a split: it steers only the
    /// side picker.
    alone: Vec<(u32, Steer)>,
    /// Owed synthetic presses and releases `(side, pad, bit, down, due)`, in send order. A
    /// tap's first press went out on receipt ([`pad_events`]).
    synthetic: Vec<(SideId, u8, u32, bool, Instant)>,
    /// The stream attached on each side that has one.
    streams: Vec<(SideId, Arc<NativeClient>)>,
    menu_tx: async_channel::Sender<PadMenuEvent>,
    shortcut_tx: async_channel::Sender<ShortcutFired>,
    /// A menu or shortcut event went out since [`Self::take_posted`].
    posted: Cell<bool>,
}

/// The open slot SDL's `which` names, and the stream of its side. Takes the two fields, not
/// `&mut Worker`, so a caller still reads the worker's flags while holding the slot.
fn stream_slot<'a>(
    streams: &[(SideId, Arc<NativeClient>)],
    slots: &'a mut [Slot],
    which: u32,
) -> Option<(Arc<NativeClient>, &'a mut Slot)> {
    let slot = slots.iter_mut().find(|s| s.id == which)?;
    let c = streams
        .iter()
        .find(|(side, _)| *side == slot.side)?
        .1
        .clone();
    Some((c, slot))
}

impl Worker {
    /// The stream attached on `side`.
    fn stream(&self, side: SideId) -> Option<Arc<NativeClient>> {
        (self.streams.iter())
            .find(|(on, _)| *on == side)
            .map(|(_, c)| c.clone())
    }

    fn streams_on(&self, side: SideId) -> bool {
        self.streams.iter().any(|(on, _)| *on == side)
    }

    /// What the client asked of `side`. A side it never named shows nothing.
    fn gates(&self, side: SideId) -> Gates {
        route::side(&self.sides, side).map_or(Gates::default(), |s| s.gates)
    }

    /// What the launch on `side` chose for its controllers.
    fn prefs(&self, side: SideId) -> &Prefs {
        static UNLAUNCHED: Prefs = Prefs::unlaunched();
        route::side(&self.sides, side).map_or(&UNLAUNCHED, |s| &s.prefs)
    }

    /// The Deck driver is wanted while a side streams and forwards its controllers, or while an
    /// input test reads the Deck's own controls.
    fn deck_driver_wanted(&self) -> bool {
        self.deck_test.is_some()
            || (self.streams.iter()).any(|(side, _)| self.prefs(*side).forwarding)
    }

    /// Side `id`, with no asks and no launch's settings when the client names it for the first
    /// time. A side the window does not hold is `None`, and the call naming it changes nothing.
    fn side_mut(&mut self, id: SideId) -> Option<&mut Side> {
        if route::side(&self.sides, id).is_none() {
            if !self.placement.has(id) {
                tracing::debug!(?id, "gamepad call names a side the window does not hold");
                return None;
            }
            self.sides.push(Side {
                id,
                gates: Gates::default(),
                prefs: Prefs::unlaunched(),
                menu: Steer::default(),
            });
        }
        route::side_mut(&mut self.sides, id)
    }

    /// The side controller `id` plays or steers on: the window's answer, else the side of its
    /// slot, else the side whose host holds the number it takes. `None` during a split until
    /// it picks a side.
    fn side_of(&self, id: u32) -> Option<SideId> {
        let id = self.known_as(id);
        (self.placement.side_of(id))
            .or_else(|| self.slots.iter().find(|s| s.id == id).map(|s| s.side))
            .or_else(|| self.numbers.held_side(id))
    }

    /// The handle the player rules know pad `id` by: a Deck's own controls go by one handle,
    /// whichever of Steam's pad and the raw pad is open.
    fn known_as(&self, id: u32) -> u32 {
        match self.deck {
            Some(deck) if self.deck_stand_in == Some(id) => deck,
            _ => id,
        }
    }

    /// Every connected pad with its metadata, in plug order.
    fn listed(&self) -> Vec<(u32, PadInfo)> {
        (self.order.iter())
            .filter_map(|&id| Some((id, self.pad_info(id)?)))
            .collect()
    }

    /// A Deck's own controls go on under the handle SDL lists them by now: Steam's pad on the
    /// console, the raw pad once a stream turns the Deck driver on. The rules keep them one
    /// controller, so its number, its place and its side stay.
    fn carry_deck(&mut self) {
        if !is_steam_deck() {
            return;
        }
        let (now, stand_in) = deck_handles(&self.listed());
        if let (Some(was), Some(to)) = (self.deck, now) {
            if was != to && self.numbers.knows(was) {
                let steam = self.pad_info(to).is_some_and(|p| p.steam_virtual);
                self.numbers.carried(was, to, steam, Instant::now());
            }
        }
        (self.deck, self.deck_stand_in) = (now, stand_in);
    }

    /// The window's sides changed. A controller that changes sides lets go on the old one
    /// before the new one takes it ([`Self::sync_open`]); a side the window closed with no
    /// stream on it is forgotten. The rules hear whether the window is split.
    fn on_sides(&mut self, sides: Sides) {
        self.placement = sides;
        (self.numbers).split(self.placement.count() > 1, Instant::now());
        let (placement, streams) = (&self.placement, &self.streams);
        (self.sides).retain(|s| placement.has(s.id) || streams.iter().any(|(on, _)| *on == s.id));
        self.sync_open();
        self.publish();
    }

    /// The most recently connected pad, but never Steam Input's virtual pad while a real one
    /// exists, and never a controller's other link.
    fn active_id(&self) -> Option<u32> {
        self.order
            .iter()
            .rev()
            .copied()
            .find(|&id| {
                !self.numbers.spare(id) && self.pad_info(id).is_some_and(|p| !p.steam_virtual)
            })
            .or_else(|| self.order.last().copied())
    }

    /// ID-based metadata — no device open (an open would grab the hardware).
    fn pad_info(&self, id: u32) -> Option<PadInfo> {
        if !self.order.contains(&id) {
            return None;
        }
        let jid = sdl3::joystick::JoystickId::new(id);
        let mut pref = pref_for_type(self.subsystem.type_for_id(jid));
        let (vid, pid) = (
            self.subsystem.vendor_for_id(jid).unwrap_or(0),
            self.subsystem.product_for_id(jid).unwrap_or(0),
        );
        // A pad SDL's type cannot name declares its own kind, so the host builds that identity.
        if let Some(own) = punktfunk_core::config::pad_kind_for_usb_id(vid, pid) {
            pref = own;
        }
        let name = self
            .subsystem
            .name_for_id(jid)
            .unwrap_or_else(|_| "Controller".into());
        let key = format!("{vid:04x}:{pid:04x}:{name}");
        let steam_virtual =
            (vid == 0x28DE && pid == 0x11FF) || name.starts_with("Steam Virtual Gamepad");
        // On a Deck, Steam Input's pad is the built-in controls until a session enables Valve
        // HIDAPI and the raw 28DE:1205 appears. The key keeps SDL's name so a pin still matches.
        let name = if steam_virtual && is_steam_deck() {
            pref = GamepadPref::SteamDeck;
            DECK_NAME.to_string()
        } else {
            name
        };
        Some(PadInfo {
            id: id.to_string(),
            key,
            steam_virtual,
            name,
            pref,
            // SDL reports power only for an OPEN device; `publish` fills the one we hold.
            battery: None,
            // `forwarded`/`rumble` are console-screen fields; rumble, like battery, needs OPEN.
            detail: format!("{vid:04X}:{pid:04X}"),
            forwarded: true,
            rumble: false,
            audio: crate::pad_audio::is_tier_a_ds5(vid, pid),
            ..Default::default()
        })
    }

    /// Every real pad and a Deck's own controls, or every virtual pad when that is all Steam
    /// Input exposes, in plug order ([`counted`]). These are the links the player numbers hear
    /// of.
    fn counted_links(&self) -> Vec<u32> {
        let listed = self.listed();
        let deck = match is_steam_deck() {
            true => deck_handles(&listed).0,
            false => None,
        };
        let pads: Vec<(u32, bool)> = (listed.iter())
            .map(|(id, p)| (*id, p.steam_virtual))
            .collect();
        counted(&pads, deck)
    }

    /// [`Self::counted_links`] but each controller's other link: the pads the player numbers
    /// count and a session forwards.
    fn automatic_ids(&self) -> Vec<u32> {
        let mut ids = self.counted_links();
        ids.retain(|&id| !self.numbers.spare(id));
        ids
    }

    /// What the streams forward: [`Self::automatic_ids`] on a side whose launch forwards.
    fn forwarded_ids(&self) -> Vec<u32> {
        let forwards = |side| self.prefs(side).forwarding;
        forwarded(self.automatic_ids(), |id| self.side_of(id), forwards)
    }

    /// What menu mode holds open: every controller the player numbers count
    /// ([`Self::counted_links`]). A Steam pad that shadows a real controller stays shut: it
    /// has no side of its own, so in a split it would steer beside its controller. Console
    /// navigation is local, so a user who turned wire forwarding off still drives the
    /// launcher. Steam's pad stands in for the raw Deck controller while both are listed
    /// ([`menu_pads`]), except in an input test of the Deck. A controller's other link stays
    /// shut.
    fn menu_ids(&self) -> Vec<u32> {
        let mut ids = self.counted_links();
        if self.deck_test.is_none() {
            ids = menu_pads(ids, &self.order, |id| self.pad_info(id));
        }
        ids.retain(|&id| !self.numbers.spare(id));
        ids
    }

    /// The one place that opens (= grabs) hardware: each controller as its side wants it
    /// ([`open_as`](route::open_as)), a forwarded slot where its side streams, else a menu pad
    /// while its side's menu mode or ring wants one. What closes goes before what opens.
    /// Dropping a handle is `SDL_CloseGamepad`; on a Deck the firmware watchdog then restores
    /// lizard mode.
    ///
    /// The rules hear a pad that is gone before a newcomer opens, so the newcomer can take its
    /// number, and hear an open pad they count once its serial is readable. A pad they count
    /// may have a side only then, the held place it takes back, or be another link of a known
    /// controller, so the controllers open again.
    fn sync_open(&mut self) {
        self.carry_deck();
        self.numbers.keep(&self.counted_links(), Instant::now());
        self.hand_over();
        let (forwarded, menu) = (self.forwarded_ids(), self.menu_ids());
        let want = self.wanted(&forwarded, &menu);
        self.open_wanted(&want, &forwarded, &menu);
        if self.count_open_pads() {
            self.hand_over();
            let (forwarded, menu) = (self.forwarded_ids(), self.menu_ids());
            let again = self.wanted(&forwarded, &menu);
            if again != want {
                self.open_wanted(&again, &forwarded, &menu);
            }
        }
        self.apply_numbers();
    }

    /// Each link that stopped carrying its controller hands its side to the link that carries
    /// it now and closes its slot. The host keeps the wire pad for that link, which resumes it
    /// on the same index and side: the game keeps its player and sees no remove, and the
    /// controller keeps its lightbar and trigger effects.
    fn hand_over(&mut self) {
        for (from, to) in self.numbers.take_handed() {
            self.placement.hand(from, to);
            let Some(i) = self.slots.iter().position(|s| s.id == from) else {
                continue;
            };
            let s = &self.slots[i];
            let carries = self.numbers.controller(to).and_then(|c| c.number) == Some(s.index + 1);
            if carries {
                (self.numbers).pass_on(s.index, s.side, s.declared, &s.key, s.pref);
            }
            self.close_slot(i, !carries);
        }
    }

    /// How each connected controller wants to be open ([`route::open_as`]).
    fn wanted(&self, forwarded: &[u32], menu: &[u32]) -> Vec<(u32, route::Open)> {
        let streaming: Vec<SideId> = self.streams.iter().map(|(side, _)| *side).collect();
        (self.order.iter())
            .map(|&id| {
                let (fwd, nav) = (forwarded.contains(&id), menu.contains(&id));
                let side = self.side_of(id);
                (id, route::open_as(side, &self.sides, &streaming, fwd, nav))
            })
            .collect()
    }

    /// Opens each controller as `want` says, closing what goes before opening what comes.
    fn open_wanted(&mut self, want: &[(u32, route::Open)], forwarded: &[u32], menu: &[u32]) {
        let streaming: Vec<SideId> = self.streams.iter().map(|(side, _)| *side).collect();
        let wants = |id: u32| {
            want.iter()
                .find(|w| w.0 == id)
                .map_or(route::Open::Shut, |w| w.1)
        };
        // A streaming side's console has no pads: its detent buzzes no one.
        for side in self.sides.iter_mut().filter(|s| streaming.contains(&s.id)) {
            side.menu.last = None;
        }
        let menu_side = |id| match wants(id) {
            route::Open::Menu(side) => Some(side),
            _ => None,
        };
        let shut = self.close_menu_pads(|id| menu_side(id).is_some());
        self.reconcile_slots(forwarded, |id| match wants(id) {
            route::Open::Slot(side) => Some(side),
            _ => None,
        });
        self.open_menu_pads(menu, shut, menu_side);
    }

    /// Closes each menu pad `keep` refuses, after what the cues opened on it: a stream can take
    /// the pad next. Answers the sides that lost one.
    fn close_menu_pads(&mut self, keep: impl Fn(u32) -> bool) -> Vec<SideId> {
        let shut: Vec<u32> = (self.menu_open.iter())
            .map(|(id, _)| *id)
            .filter(|&id| !keep(id))
            .collect();
        self.cues.close(&shut);
        self.menu_open.retain(|(id, _)| !shut.contains(id));
        shut.into_iter().filter_map(|id| self.side_of(id)).collect()
    }

    /// Opens each of `menu`, in plug order, that `side` opens, on a side or on none. `shut`:
    /// the sides [`Self::close_menu_pads`] took a pad from.
    fn open_menu_pads(
        &mut self,
        menu: &[u32],
        shut: Vec<SideId>,
        side: impl Fn(u32) -> Option<Option<SideId>>,
    ) {
        let mut opened = Vec::new();
        for &id in menu {
            let Some(on) = side(id) else { continue };
            if self.menu_open.iter().any(|(open, _)| *open == id) {
                continue;
            }
            match self.subsystem.open(sdl3::joystick::JoystickId::new(id)) {
                Ok(pad) => {
                    self.menu_open.push((id, pad));
                    opened.push(on);
                }
                Err(e) => tracing::warn!(id, error = %e, "gamepad open failed"),
            }
        }
        // Hot-plug under the launcher adopts held state instead of firing it. A pad just opened
        // reads every button up until it reports, so its side adopts through the settle.
        let now = Instant::now();
        let streaming: Vec<SideId> = self.streams.iter().map(|(side, _)| *side).collect();
        for side in &mut self.sides {
            if opened.contains(&Some(side.id)) {
                side.menu.settle.start(now);
            } else if shut.contains(&side.id) && !streaming.contains(&side.id) {
                side.menu.reset();
            }
        }
    }

    /// Every open pad the rules count and do not know yet, in plug order, with the serial SDL
    /// reads from it and its link. The serial never reaches a log. True when it counted one.
    fn count_open_pads(&mut self) -> bool {
        let new: Vec<(u32, Option<String>)> = (self.automatic_ids().into_iter())
            .filter(|&id| !self.numbers.knows(id))
            .filter_map(|id| Some((id, self.open_known(id)?.serial_number())))
            .collect();
        let now = Instant::now();
        for (id, serial) in &new {
            if let Some(info) = self.pad_info(*id) {
                let link = self.link_of(*id);
                self.numbers
                    .opened(*id, serial.as_deref(), &info, link, now);
            }
        }
        !new.is_empty()
    }

    /// What the rules moved since the last call. Every open pad on a streaming side that now
    /// has a number is declared there, in number order, after each pad whose hold ended is
    /// removed from its side's host. A changed order is saved, a changed board published, and
    /// the menu pads' lights follow their numbers. A retired pin's controller, once placed
    /// first and saved, takes the stored pin with it.
    fn apply_numbers(&mut self) {
        // Removes first: a hold that ran out can hand its number to a newcomer in the same
        // step, and the host must see the remove before that index's next arrival.
        for (index, side) in self.numbers.take_ended() {
            self.remove_held(index, side);
        }
        let open: Vec<u32> = self.undeclared.iter().map(|(id, _)| *id).collect();
        for (id, index) in self.numbers.due(&open) {
            let Some(side) = self.side_of(id).filter(|&side| self.streams_on(side)) else {
                continue;
            };
            if let Some(i) = self.undeclared.iter().position(|(u, _)| *u == id) {
                let (_, pad) = self.undeclared.remove(i);
                self.declare(id, side, pad, index);
            }
        }
        let changed = self.numbers.take();
        if changed.order {
            if let Err(e) = crate::players::save_order(self.numbers.order()) {
                tracing::warn!(error = %e, "player order not saved");
            }
        }
        if self.numbers.take_placed_pin() {
            crate::trust::Settings::clear_retired_pin();
        }
        if changed.board {
            self.publish();
        }
        self.light();
    }

    /// The host of `side` lets go of held wire pad `index`. A side where no stream runs any
    /// more owes the next stream no remove.
    fn remove_held(&self, index: u8, side: SideId) {
        if let Some(c) = self.stream(side) {
            send(&c, InputKind::GamepadRemove, 0, 0, index);
            tracing::info!(index, "held gamepad removed");
        }
    }

    /// A controller-type change on `side`. While it streams, each of its forwarded pads whose
    /// declared kind moves is closed and reopened, a re-plug the host builds the new kind from.
    /// Another side's pads keep their kind.
    fn set_kind_override(&mut self, side: SideId, pref: GamepadPref) {
        let Some(s) = self.side_mut(side) else { return };
        // The same setting again moves nothing: a slot that resumed a hold keeps its kind.
        if std::mem::replace(&mut s.prefs.kind, pref) == pref || !self.streams_on(side) {
            return;
        }
        let moved: Vec<u32> = self
            .slots
            .iter()
            .filter(|s| s.side == side && declared_kind(pref, s.pref) != s.declared)
            .map(|s| s.id)
            .collect();
        for id in moved {
            if let Some(i) = self.slots.iter().position(|s| s.id == id) {
                self.close_slot_at(i);
                self.open_slot(id);
            }
        }
        self.apply_numbers();
    }

    /// Close each slot whose side `side` no longer names (flush first) and open each newly
    /// wanted pad of `forwarded` undeclared; the caller declares each on its number. A
    /// disconnect frees only its own index; others keep theirs.
    fn reconcile_slots(&mut self, forwarded: &[u32], side: impl Fn(u32) -> Option<SideId>) {
        let mut i = 0;
        while i < self.slots.len() {
            if side(self.slots[i].id) == Some(self.slots[i].side) {
                i += 1;
            } else {
                self.close_slot_at(i);
            }
        }
        self.undeclared.retain(|(id, _)| side(*id).is_some());
        for &id in forwarded {
            if side(id).is_some() && self.open_pad(id).is_none() {
                self.open_slot(id);
            }
        }
    }

    /// Open a forwarded pad. It waits undeclared until the rules give it a number.
    fn open_slot(&mut self, id: u32) {
        match self.subsystem.open(sdl3::joystick::JoystickId::new(id)) {
            Ok(pad) => self.undeclared.push((id, pad)),
            Err(e) => tracing::warn!(id, error = %e, "gamepad open failed"),
        }
    }

    /// Declare an open pad to the host of `side` on wire pad `index`, its arrival marked placed
    /// when the person placed it, and make it a slot. A pad that resumes a hold of that side
    /// declares the kind the host built there: the host keeps a built pad's kind, and the game
    /// keeps its player. A hold of another side is removed there first.
    fn declare(&mut self, id: u32, side: SideId, pad: sdl3::gamepad::Gamepad, index: u8) {
        let info = self.pad_info(id);
        let pref = info.as_ref().map_or(GamepadPref::Xbox360, |p| p.pref);
        let stand_in = is_steam_deck() && info.as_ref().is_some_and(|p| p.steam_virtual);
        let key = info.map(|p| p.key).unwrap_or_default();
        let kind = self.prefs(side).kind;
        let declared = match self.numbers.resume(index, side) {
            Resumed::Kept(kind) => kind,
            Resumed::Elsewhere(held) => {
                self.remove_held(index, held);
                declared_kind(kind, pref)
            }
            Resumed::Fresh => declared_kind(kind, pref),
        };
        let stream = self.stream(side);
        let quick_access = wire::quick_access_presses(stream.as_ref().is_some_and(|c| {
            punktfunk_core::config::pad_has_quick_access(
                declared,
                c.requested_gamepad,
                c.resolved_gamepad,
            )
        }));
        let route = PadRoute::new(&self.prefs(side).bindings, quick_access);
        let mut slot = Slot::new(id, side, key, index, pref, declared, pad, route);
        // Only a pad declared as a Deck promises the host grips, trackpads and gyro.
        slot.stand_in_since = (stand_in && declared == GamepadPref::SteamDeck).then(Instant::now);
        let raw = crate::sc2_capture::raw_model(pref, declared, slot.pad.product_id().unwrap_or(0));
        // A raw Steam Controller's IMU mode is Steam's to set, through the raw plane.
        if raw.is_none() {
            Self::set_slot_sensors(&mut slot, true);
        }
        // A stop written now tells whether this pad's SDL takes Switch rumble reports,
        // before a rumble depends on it.
        if pref == GamepadPref::SwitchPro {
            slot.hd_refused = slot.pad.send_effect(&switch_rumble::NEUTRAL).is_err();
        }
        let (audio_caps, bluetooth) = self.pad_audio_caps_for(id, side, &slot.pad);
        slot.audio_caps = audio_caps;
        self.apply_speaker_volume(&slot);
        if let Some(path) = slot.pad.path() {
            let (vid, pid) = (slot.pad.vendor_id(), slot.pad.product_id());
            crate::sc2_capture::log_descriptor(&path, vid.unwrap_or(0), pid.unwrap_or(0));
        }
        // Kind before any input so the host builds a matching virtual device. Core
        // re-sends against datagram loss; an older host ignores it.
        if let Some(c) = &stream {
            // Caps first — core ORs them into this arrival (and every re-send). Always
            // set (0 for non-tier-A): wire indices are reused; leftover bits would stick.
            c.set_pad_audio_caps(index, slot.audio_caps);
            let controller = self.numbers.controller(id);
            let placed = controller.is_some_and(|p| p.placed);
            let pressed = controller.is_some_and(|p| p.has_pressed());
            let _ = c.send_input(&InputEvent {
                kind: InputKind::GamepadArrival,
                _pad: [0; 3],
                code: declared.to_u8() as u32,
                x: 0,
                y: 0,
                flags: arrival_flags(index, placed),
            });
            // Always set (defaults for a well-behaved pad): wire indices are reused.
            let quirks = if pref == GamepadPref::SteamDeck {
                ActuatorQuirks {
                    keepalive_ms: DECK_RUMBLE_KEEPALIVE_MS,
                    min_pulse_ms: 0,
                    dedup_jitter: true,
                }
            } else {
                ActuatorQuirks::default()
            };
            c.set_rumble_quirks(index as u16, quirks);
            // The host builds a pad at its first frame. A controller someone pressed gets a
            // neutral one now, so a game that reads controllers only as it starts finds it.
            if pressed && raw.is_none() {
                send(c, InputKind::GamepadAxis, wire::AXIS_LS_X, 0, index);
            }
            // After the arrival, so the host builds the as-is pad before raw reports.
            if let Some(model) = raw {
                slot.sc2 = slot.pad.path().and_then(|path| {
                    c.set_sc2_gate(index, self.gates(side).sc2());
                    crate::sc2_capture::Sc2Capture::open(
                        &path,
                        c.clone(),
                        index,
                        slot.pad.serial_number(),
                        model,
                    )
                });
            }
        }
        if slot.audio_caps != 0 {
            if slot.audio_caps & 0x01 != 0 {
                // SDL rumble sets ucEnableBits1 0x01|0x02, muting the 0xD1 coils.
                // Clear those bits at open; render_feedback clears them again when
                // haptics resume after a rumble. Fails if hid-playstation owns the HID
                // link — that driver asserts the same bit on every FF update.
                if let Err(e) = slot.pad.send_effect(&Ds5Feedback::audio_haptics_packet()) {
                    tracing::info!(
                        index,
                        error = %e,
                        "could not re-arm the DualSense's audio-haptics bit (SDL does \
                         not own this pad's HID link) — haptics still work unless \
                         something else has rumbled the pad this plug-in"
                    );
                }
            }
            if slot.audio_caps & 0x02 != 0 {
                if let Err(e) = slot.pad.send_effect(&speaker_route_packet()) {
                    tracing::info!(
                        index,
                        error = %e,
                        "could not point the DualSense at its own speaker (SDL does \
                         not own this pad's HID link) — the pad's speaker may stay \
                         silent even though the stream reaches it"
                    );
                }
            }
            crate::pad_audio::register_tier_a(index, slot.pad.path(), bluetooth);
            tracing::info!(
                index,
                caps = slot.audio_caps,
                bluetooth,
                "tier-A DualSense: pad-audio render caps declared"
            );
        }
        tracing::info!(
            id,
            index,
            pref = ?pref,
            declared = ?declared,
            raw = slot.sc2.is_some(),
            "gamepad forwarding (slot opened)"
        );
        self.slots.push(slot);
        if let Some(s) = self.side_mut(side) {
            s.menu.settle.start(Instant::now());
        }
    }

    /// The pad-audio prefs of `side` for a physical DualSense/Edge (VID:PID, never the declared
    /// kind), and whether it is on Bluetooth; 0 otherwise. The link is SDL's; Unknown counts as
    /// wired only with a 4-ch audio sibling. Bluetooth audio needs a raw HID handle beside SDL's.
    fn pad_audio_caps_for(
        &self,
        id: u32,
        side: SideId,
        pad: &sdl3::gamepad::Gamepad,
    ) -> (u8, bool) {
        let prefs = self.prefs(side).pad_audio;
        if prefs == 0 {
            return (0, false);
        }
        let jid = sdl3::joystick::JoystickId::new(id);
        let vid = self.subsystem.vendor_for_id(jid).unwrap_or(0);
        let pid = self.subsystem.product_for_id(jid).unwrap_or(0);
        if !crate::pad_audio::is_tier_a_ds5(vid, pid) {
            return (0, false);
        }
        use sdl3::joystick::ConnectionState;
        let path = pad.path();
        let bluetooth = match pad.connection_state() {
            Ok(ConnectionState::Wired) => false,
            Ok(ConnectionState::Wireless) => true,
            _ if crate::pad_audio::wired_audio_sibling(path.as_deref()) => false,
            _ => return (0, false),
        };
        if bluetooth && path.is_none_or(|p| crate::sc2_capture::Dev::open(&p).is_none()) {
            tracing::info!(
                id,
                "bluetooth DualSense HID node did not open — pad audio off"
            );
            return (0, false);
        }
        (prefs, bluetooth)
    }

    /// The decode stage's gain for this slot's wire index: its pad's percent as its side's
    /// launch saved it, else full.
    fn apply_speaker_volume(&self, slot: &Slot) {
        let percent = self
            .prefs(slot.side)
            .speaker_volumes
            .get(&slot.key)
            .copied();
        pad_mix::set_speaker_volume(slot.index, percent.unwrap_or(PAD_SPEAKER_VOLUME_DEFAULT));
    }

    /// Flush held wire state and drop the SDL handle. Flush is wire-only, so unplug is safe.
    /// The shortcuts let go first: a key combination held down comes up on the client too.
    /// The pad leaves the host unless the rules hold its number; a held pad stays there at rest.
    fn close_slot_at(&mut self, i: usize) {
        self.close_slot(i, true);
    }

    /// [`Self::close_slot_at`]. `reset`: the controller's lightbar and trigger effects go too.
    /// Off for a controller that plays on over another link, whose effects are still the game's.
    fn close_slot(&mut self, i: usize, reset: bool) {
        let side = self.slots[i].side;
        let gates = self.gates(side);
        let acts = self.slots[i].route.flush(&gates, Instant::now());
        self.perform(i, acts);
        // Raw reports stop first: one landing after the remove would outlive the slot.
        self.slots[i].sc2 = None;
        // Silence before the handle drops; do not depend on SDL at close. Errors if already gone.
        // SDL's rumble call writes nothing to a pad its own rumble left silent, so a playing
        // Switch rumble report needs its own stop.
        let _ = self.slots[i].pad.set_rumble(0, 0, 100);
        punktfunk_core::audio::pad_bt::note_rumble(self.slots[i].index, 0, 0, 0);
        let stop_wait = self.slots[i]
            .hd
            .as_ref()
            .and_then(|p| p.stop_wait(Instant::now()));
        if let Some(wait) = stop_wait {
            std::thread::sleep(wait);
            let _ = self.slots[i].pad.send_effect(&switch_rumble::NEUTRAL);
        }
        let _ = self.slots[i].pad.set_rumble_triggers(0, 0, 100);
        if reset {
            Self::reset_slot_feedback(&mut self.slots[i]);
        }
        if let Some(c) = self.stream(side) {
            Self::flush_slot(&c, &mut self.slots[i]);
            let s = &self.slots[i];
            // After the flush so seq is past the zeroing snapshots; host seq-gates resurrection.
            if self.numbers.hold(s.index, side, s.declared, &s.key, s.pref) {
                // No remove stops the host's pad audio, so the arrival's re-send says none.
                c.set_pad_audio_caps(s.index, 0);
            } else {
                send(&c, InputKind::GamepadRemove, 0, 0, s.index);
            }
        }
        let slot = self.slots.remove(i);
        // Wire indices are reused: the next pad on this index starts at full.
        pad_mix::set_speaker_volume(slot.index, PAD_SPEAKER_VOLUME_DEFAULT);
        if slot.audio_caps != 0 {
            crate::pad_audio::unregister_tier_a(slot.index);
            crate::pad_audio::clear_haptics_liveness(slot.index);
            punktfunk_core::audio::pad_bt::note_rumble(slot.index, 0, 0, 0);
        }
        tracing::info!(
            id = slot.id,
            index = slot.index,
            "gamepad forwarding stopped (slot closed)"
        );
    }

    /// Neutral the physical pad before the handle closes. Rumble decays; adaptive-trigger
    /// and lightbar are latched in firmware and survive the stream. Best-effort: pad may
    /// already be gone.
    fn reset_slot_feedback(slot: &mut Slot) {
        if is_dualsense(slot.pref) {
            // Mode 0x00 = no effect. Both sides, then lightbar dark and player LEDs clear.
            for which in [0u8, 1] {
                let _ = slot
                    .pad
                    .send_effect(&Ds5Feedback::trigger_packet(which, &[0u8; 11]));
            }
            let _ = slot.pad.send_effect(&Ds5Feedback::lightbar_packet(0, 0, 0));
            let _ = slot.pad.send_effect(&Ds5Feedback::player_packet(0));
        } else {
            let _ = slot.pad.set_led(0, 0, 0);
        }
    }

    /// Every slot closes, and every pad still undeclared, which the host never saw, drops.
    pub(super) fn close_all_slots(&mut self) {
        while !self.slots.is_empty() {
            self.close_slot_at(0);
        }
        self.undeclared.clear();
    }

    /// Each raw Steam Controller's gate, from the asks of its side.
    fn push_sc2_gate(&self) {
        for slot in self.slots.iter().filter(|s| s.sc2.is_some()) {
            if let Some(c) = self.stream(slot.side) {
                c.set_sc2_gate(slot.index, self.gates(slot.side).sc2());
            }
        }
    }

    /// Motion sensors stream only while a session wants them (USB/BT bandwidth). Once at open.
    fn set_slot_sensors(slot: &mut Slot, enabled: bool) {
        use sdl3::sensor::SensorType;
        for s in [SensorType::Gyroscope, SensorType::Accelerometer] {
            // SAFETY: an SDL3 query on the gamepad this slot owns and keeps open; it takes a
            // plain sensor-type enum and only reads device state.
            if unsafe { slot.pad.has_sensor(s) } {
                let _ = slot.pad.sensor_set_enabled(s, enabled);
            }
        }
    }

    /// The ring or a launch hold on `side`. Before its stream attaches it reads the side's
    /// menu pads, so they open even outside menu mode.
    fn set_ring_nav(&mut self, side: SideId, on: bool) {
        let Some(s) = self.side_mut(side) else { return };
        s.gates.ring_nav = on;
        s.menu.reset();
        if !self.streams_on(side) {
            self.sync_open();
        }
    }

    /// After hotplug or pin change. [`Self::sync_open`] may publish too; a hotplug always does.
    fn refresh_active(&mut self) {
        self.sync_open();
        self.publish();
    }

    /// Zero host-held state. Wire events only — safe against an already-removed pad.
    fn flush_slot(c: &NativeClient, slot: &mut Slot) {
        let pad = slot.index;
        for (b, down) in slot.route.release() {
            send(c, InputKind::GamepadButton, b, down as i32, pad);
        }
        for (id, v) in slot.last_axis.iter_mut().enumerate() {
            if *v != 0 && *v != i32::MIN {
                send(c, InputKind::GamepadAxis, id as u32, 0, pad);
            }
            *v = i32::MIN;
        }
        for i in 0..2usize {
            if std::mem::take(&mut slot.held_clicks[i]) {
                let (x, y, ..) = slot.surface_last[i];
                let _ = c.send_rich_input(RichInput::TouchpadEx {
                    pad,
                    surface: (i as u8) + 1,
                    finger: 0,
                    touch: false,
                    click: false,
                    x,
                    y,
                    pressure: 0,
                });
            }
        }
        slot.surface_last = [(0, 0, false, 0); 2];
        for (surface, finger) in slot.held_touches.drain() {
            let rich = if surface == 0 {
                RichInput::Touchpad {
                    pad,
                    finger,
                    active: false,
                    x: 0,
                    y: 0,
                }
            } else {
                RichInput::TouchpadEx {
                    pad,
                    surface,
                    finger,
                    touch: false,
                    click: false,
                    x: 0,
                    y: 0,
                    pressure: 0,
                }
            };
            let _ = c.send_rich_input(rich);
        }
        // Gyro is level-triggered host-side; a close mid-rotation leaves the virtual pad turning.
        // Keep accel: gravity does not stop with the session.
        if std::mem::take(&mut slot.sent_motion) {
            let _ = c.send_rich_input(RichInput::Motion {
                pad,
                gyro: [0; 3],
                accel: slot.last_accel,
            });
        }
    }

    /// The mask on `side` lifts: each slot there takes its pad back.
    fn readopt_held(&mut self, side: SideId) {
        let (c, system_forward) = (self.stream(side), self.gates(side).system_forward);
        for slot in self.slots.iter_mut().filter(|s| s.side == side) {
            Self::readopt_slot(slot, c.as_deref(), system_forward);
        }
    }

    /// The pad is ours again: [`PadRoute::adopt`] takes what is down now, without a wire
    /// press. Axes are re-sent: the flush zeroed them and SDL only speaks on change, so a
    /// still-held stick would stay dead host-side. A local Guide still down keeps the pad.
    fn readopt_slot(slot: &mut Slot, c: Option<&NativeClient>, system_forward: bool) {
        use sdl3::gamepad::Button;
        // A trackpad click forwards as a surface, and its release never clears a bit.
        let down: Vec<u32> = BUTTONS
            .into_iter()
            .filter(|&b| Self::steam_click_surface(slot, b).is_none() && slot.pad.button(b))
            .filter_map(button_bit)
            .collect();
        let guide = slot.pad.button(Button::Guide);
        if !slot.route.adopt(down, guide, system_forward) {
            return;
        }
        let Some(c) = c else {
            return;
        };
        for a in AXES {
            let (id, v) = axis_value(a, slot.pad.axis(a));
            if slot.last_axis[id as usize] != v {
                slot.last_axis[id as usize] = v;
                send(c, InputKind::GamepadAxis, id, v, slot.index);
            }
        }
    }

    /// A tap's owed presses and releases, and each slot's shortcut clock: a hold fires, or a
    /// held-back tap lets go, with no new event. ~10 ms attached jitter at most. What a side
    /// owes is dropped once its stream is gone.
    pub(super) fn shortcut_poll(&mut self) {
        let now = Instant::now();
        let streams = &self.streams;
        self.synthetic.retain(|&(side, pad, bit, down, due)| {
            let Some((_, c)) = streams.iter().find(|(on, _)| *on == side) else {
                return false;
            };
            let keep = now < due;
            if !keep {
                send(c, InputKind::GamepadButton, bit, down as i32, pad);
            }
            keep
        });
        for i in 0..self.slots.len() {
            let gates = self.gates(self.slots[i].side);
            let acts = self.slots[i].route.poll(&gates, now);
            self.perform(i, acts);
        }
    }

    /// Slot `i`'s wire transitions on the stream of its side, and what its shortcuts fired for
    /// the client.
    fn perform(&self, i: usize, acts: Vec<Action>) {
        let (index, side) = (self.slots[i].index, self.slots[i].side);
        for action in acts {
            match action {
                Action::Wire { bit, down } => {
                    if let Some(c) = self.stream(side) {
                        send(&c, InputKind::GamepadButton, bit, down as i32, index);
                    }
                }
                Action::Fire(fired, phase) => {
                    let _ = self.shortcut_tx.try_send((side, index, fired, phase));
                    self.posted.set(true);
                }
                other => tracing::debug!(?other, "pad action outside an input event"),
            }
        }
    }

    /// Steam pads: `TouchpadEx` (SDL 0 = left → surface 1, signed). DualSense: legacy unsigned.
    /// SDL divides a Steam pad's raw force by 32768; the wire carries the raw value, from which
    /// the host's Steam makes the pad click.
    #[allow(clippy::too_many_arguments)]
    fn forward_touch(
        c: &NativeClient,
        slot: &mut Slot,
        touchpad: u32,
        finger: u8,
        x: f32,
        y: f32,
        pressure: f32,
        active: bool,
    ) {
        let pad = slot.index;
        let multi = slot.is_multi_touchpad();
        let (cx, cy) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        let surface = if multi { (touchpad as u8) + 1 } else { 0 };
        let rich = if multi {
            let (wx, wy) = (
                (cx * 65535.0 - 32768.0) as i16,
                (cy * 65535.0 - 32768.0) as i16,
            );
            let i = (surface - 1).min(1) as usize;
            let wp = (pressure.clamp(0.0, 1.0) * 32768.0) as u16;
            slot.surface_last[i] = (wx, wy, active, wp);
            RichInput::TouchpadEx {
                pad,
                surface,
                finger,
                touch: active,
                // Click is a separate button event; carry held so motion cannot clear it.
                click: slot.held_clicks[i],
                x: wx,
                y: wy,
                pressure: wp,
            }
        } else {
            RichInput::Touchpad {
                pad,
                finger,
                active,
                x: (cx * 65535.0) as u16,
                y: (cy * 65535.0) as u16,
            }
        };
        let _ = c.send_rich_input(rich);
        if active {
            slot.held_touches.insert((surface, finger));
        } else {
            slot.held_touches.remove(&(surface, finger));
        }
    }

    /// Steam pad clicks arrive as buttons (`touchpad` = left, `misc2` = right). Must not
    /// ride the button plane: the host maps `BTN_TOUCHPAD` to the RIGHT pad. DualSense's
    /// single touchpad button stays a wire button.
    fn steam_click_surface(slot: &Slot, button: sdl3::gamepad::Button) -> Option<u8> {
        use sdl3::gamepad::Button;
        if !slot.is_multi_touchpad() {
            return None;
        }
        match button {
            Button::Touchpad => Some(1),
            Button::Misc2 => Some(2),
            _ => None,
        }
    }

    /// Clicks carry no position or pressure — reuse the live contact. `touch` stays asserted
    /// while down even if the touch event has not arrived yet.
    fn forward_click(c: &NativeClient, slot: &mut Slot, surface: u8, down: bool) {
        let i = (surface - 1).min(1) as usize;
        slot.held_clicks[i] = down;
        let (x, y, touching, pressure) = slot.surface_last[i];
        let _ = c.send_rich_input(RichInput::TouchpadEx {
            pad: slot.index,
            surface,
            finger: 0,
            touch: touching || down,
            click: down,
            x,
            y,
            pressure,
        });
    }

    /// The pad list and the active pad, for the app side; the pads hook hears a new count of
    /// connected pads. A controller on two links is one card, its carrying link's. Each held
    /// number follows the connected pads with the seconds it waits.
    fn publish(&self) {
        // `pad_info` is open-free; SDL reports power and the connection state only for an OPEN
        // device. Other pads stay without — we cannot know without grabbing hardware that is
        // not ours.
        let with_battery = |id: u32| -> Option<PadInfo> {
            if self.numbers.spare(id) {
                return None;
            }
            let mut info = self.pad_info(id)?;
            info.battery = self.batteries.of(id);
            if let Some(c) = self.numbers.controller(id) {
                (info.number, info.placed, info.was) = (c.number, c.placed, c.was);
            }
            info.left_out = self.numbers.left_out(id);
            info.acting = self.numbers.acting() == Some(id);
            info.waits_on = self.numbers.waits_on();
            info.link = self.link_of(id);
            info.side = self.side_of(id);
            info.limited = self.slots.iter().any(|s| s.id == id && s.limited);
            Some(info)
        };
        let mut list: Vec<PadInfo> = self
            .order
            .iter()
            .copied()
            .filter_map(with_battery)
            .collect();
        if is_steam_deck() {
            fold_deck_shadows(&mut list);
        }
        list.reverse();
        let count = list.len();
        list.extend(self.numbers.held_pads(Instant::now()));
        let was = (std::mem::replace(&mut *self.pads_out.lock().unwrap(), list).iter())
            .filter(|p| p.held.is_none())
            .count();
        *self.active_out.lock().unwrap() = self.active_id().and_then(with_battery);
        if count != was {
            self.tell_pads(count);
        }
    }

    /// The link of pad `id`: the GUID's bus, and SDL's connection state where the pad is open.
    fn link_of(&self, id: u32) -> PadLink {
        let guid = self
            .subsystem
            .guid_for_id(sdl3::joystick::JoystickId::new(id));
        let bus = u16::from_le_bytes([guid.raw.data[0], guid.raw.data[1]]);
        let state = self
            .open_pad(id)
            .and_then(|pad| pad.connection_state().ok());
        pad_link(bus, state)
    }

    /// Every open handle: the menu pads', the undeclared pads' and the slots'.
    fn open_pads(&self) -> impl Iterator<Item = (u32, &sdl3::gamepad::Gamepad)> {
        (self.menu_open.iter().chain(&self.undeclared))
            .map(|(id, pad)| (*id, pad))
            .chain(self.slots.iter().map(|s| (s.id, &s.pad)))
    }

    /// Pad `id`'s open handle.
    fn open_pad(&self, id: u32) -> Option<&sdl3::gamepad::Gamepad> {
        self.open_pads()
            .find(|(open, _)| *open == id)
            .map(|(_, pad)| pad)
    }

    /// The open handle of the controller the rules know as `id`: its own, else Steam's pad
    /// for a Deck's own controls.
    fn open_known(&self, id: u32) -> Option<&sdl3::gamepad::Gamepad> {
        self.open_pad(id).or_else(|| {
            let stand_in = self.deck_stand_in.filter(|_| self.deck == Some(id))?;
            self.open_pad(stand_in)
        })
    }

    /// Pad `id`'s open handle, to write to.
    fn open_pad_mut(&mut self, id: u32) -> Option<&mut sdl3::gamepad::Gamepad> {
        (self.menu_open.iter_mut().chain(&mut self.undeclared))
            .find(|(open, _)| *open == id)
            .map(|(_, pad)| pad)
            .or_else(|| (self.slots.iter_mut().find(|s| s.id == id)).map(|s| &mut s.pad))
    }

    /// The pads hook hears `count`, outside every lock.
    fn tell_pads(&self, count: usize) {
        if let Some(hook) = &self.pads_hook {
            hook(count);
        }
    }

    /// A forwarded slot, an undeclared pad or a menu pad holds a device open.
    pub(super) fn has_open_pad(&self) -> bool {
        !self.slots.is_empty() || !self.undeclared.is_empty() || !self.menu_open.is_empty()
    }

    /// About once a second the rules hear the time: controllers rest, holds run out, and a held
    /// place's countdown is published. Identify's flashes run on every pass.
    pub(super) fn players_poll(&mut self) {
        let now = Instant::now();
        self.identify_poll(now);
        self.limited_poll(now);
        if self.numbers.tick(now) {
            self.apply_numbers();
            if self.numbers.any_held() {
                self.publish();
            }
        }
    }

    /// Marks each slot that has played a Deck's own controls through Steam's pad for
    /// [`RAW_DECK_WAIT`]. The raw pad takes the slot over if SDL lists it later.
    fn limited_poll(&mut self, now: Instant) {
        let mut marked = false;
        for slot in &mut self.slots {
            if (slot.stand_in_since)
                .is_some_and(|since| now.saturating_duration_since(since) >= RAW_DECK_WAIT)
            {
                (slot.stand_in_since, slot.limited, marked) = (None, true, true);
                tracing::warn!(
                    pad = slot.index,
                    "raw Deck controller not listed — grips, trackpads and gyro stay off the wire"
                );
            }
        }
        if marked {
            self.publish();
        }
    }

    /// Menu or shortcut events went out since the last call: a caller that polls for them
    /// is owed a wake.
    pub(super) fn take_posted(&self) -> bool {
        self.posted.replace(false)
    }

    /// Polled: nothing reports a battery changing. Every open controller is read on one clock.
    /// Every loop pass calls this, so the cheap exit comes first.
    pub(super) fn battery_poll(&mut self) {
        let now = Instant::now();
        let open: Vec<u32> = self.open_pads().map(|(id, _)| id).collect();
        if !self.batteries.due(&open, now) {
            return;
        }
        let read = (self.open_pads())
            .map(|(id, pad)| (id, battery_of(pad)))
            .collect();
        if self.batteries.set(read, now) {
            self.publish();
        }
    }

    /// Apply every queued control message. False when the app side is gone and the worker
    /// should exit; a closed queue still yields what it held first.
    pub(super) fn drain_ctl(&mut self, ctl: &Receiver<Ctl>) -> bool {
        loop {
            match ctl.try_recv() {
                Ok(msg) => self.apply_ctl(msg),
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
    }

    /// One control message. A repeat that changes nothing returns early; the drain goes on.
    fn apply_ctl(&mut self, msg: Ctl) {
        match msg {
            Ctl::Attach(side, c) => self.on_attach(side, c),
            Ctl::Detach(side) => self.on_detach(side),
            Ctl::KindOverride(side, pref) => self.set_kind_override(side, pref),
            Ctl::Shortcuts(side, bindings) => self.on_shortcuts(side, bindings),
            Ctl::SystemButtons(side, forward_raw) => {
                if let Some(s) = self.side_mut(side) {
                    s.gates.system_forward = forward_raw;
                }
                self.push_sc2_gate();
            }
            Ctl::TapButton(side, bit) => {
                self.on_tap(side.unwrap_or_else(|| self.placement.keyboard()), bit)
            }
            Ctl::Mask(side, on) => self.on_mask(side, on),
            Ctl::Forwarding(side, on) => self.on_forwarding(side, on),
            Ctl::PadAudioPrefs(side, bits) => {
                if let Some(s) = self.side_mut(side) {
                    s.prefs.pad_audio = bits & 0x03;
                }
            }
            Ctl::PadSpeakerVolumes(side, volumes) => {
                if let Some(s) = self.side_mut(side) {
                    s.prefs.speaker_volumes = volumes;
                }
                for slot in self.slots.iter().filter(|s| s.side == side) {
                    self.apply_speaker_volume(slot);
                }
            }
            Ctl::Rumble(side, on) => {
                if let Some(s) = self.side_mut(side) {
                    s.prefs.rumble = on;
                }
            }
            Ctl::MenuMode(side, on) => self.on_menu_mode(side, on),
            Ctl::RingNav(side, on) => self.set_ring_nav(side, on),
            Ctl::Feel(side, feel) => self.on_feel(side, feel),
            Ctl::PadsHook(hook) => {
                self.pads_hook = hook;
                let count = (self.pads_out.lock().unwrap().iter())
                    .filter(|p| p.held.is_none())
                    .count();
                self.tell_pads(count);
            }
            Ctl::LinkHook(hook) => self.link_hook = hook,
            Ctl::Pad(pad, cmd) => self.on_pad(pad, cmd),
            Ctl::Order(ask) => {
                self.numbers.change_order(ask, Instant::now());
                self.apply_numbers();
            }
            Ctl::Sides(sides) => self.on_sides(sides),
        }
    }

    /// A console command on controller `pad`, through the link that carries it: the Player row
    /// and Forget go to the rules, Identify to the controller, Turn off and Forget's pairing to
    /// the link hook.
    fn on_pad(&mut self, pad: u32, cmd: PadCmd) {
        let pad = self.numbers.carrier(pad).unwrap_or(pad);
        let now = Instant::now();
        match cmd {
            PadCmd::Step(to) => self.numbers.step_to(pad, to, now),
            PadCmd::Forget => {
                self.numbers.forget(pad, now);
                self.link_action(pad, LinkAction::Forget);
            }
            PadCmd::Identify => self.identify(pad, now),
            PadCmd::TurnOff => self.link_action(pad, LinkAction::TurnOff),
        }
        self.apply_numbers();
    }

    /// Hands `what` and the serial of `pad` to the link hook, when `pad` is open on Bluetooth
    /// and reports one.
    fn link_action(&self, pad: u32, what: LinkAction) {
        let Some(hook) = &self.link_hook else {
            return;
        };
        if self.link_of(pad) != PadLink::Bluetooth {
            return;
        }
        if let Some(serial) = self.open_pad(pad).and_then(|p| p.serial_number()) {
            hook(what, &serial);
        }
    }

    /// Rumble `pad`, and flash its light where no stream holds it. In a stream the host's
    /// lights stay.
    fn identify(&mut self, pad: u32, now: Instant) {
        let (low, high, ms) = IDENTIFY_RUMBLE;
        (self.cues).yield_to_rumble(pad, now + Duration::from_millis(ms.into()));
        let Some(handle) = self.open_pad_mut(pad) else {
            return;
        };
        let _ = handle.set_rumble(low, high, ms);
        if self.menu_open.iter().any(|(id, _)| *id == pad) {
            self.identifying = Some((pad, now, None));
        }
    }

    /// Identify's light at `now`; when it is over, the number's light comes back.
    fn identify_poll(&mut self, now: Instant) {
        let Some((pad, since, shown)) = self.identifying else {
            return;
        };
        let Some(on) = flash(now.saturating_duration_since(since)) else {
            self.identifying = None;
            self.lit.forget(pad);
            self.light();
            return;
        };
        if shown == Some(on) {
            return;
        }
        self.identifying = Some((pad, since, Some(on)));
        let [r, g, b] = if on { IDENTIFY_WHITE } else { [0; 3] };
        if let Some((_, handle)) = self.menu_open.iter_mut().find(|(id, _)| *id == pad) {
            let _ = handle.set_led(r, g, b);
        }
    }

    /// Each menu pad's lights show its number: the colour on the light bar, the number on
    /// the player lights. A slot's lights are the host's.
    fn light(&mut self) {
        let open: Vec<(u32, Option<u8>)> = (self.menu_open.iter())
            .map(|(id, _)| (*id, self.numbers.controller(*id).and_then(|c| c.number)))
            .collect();
        for (id, light) in self.lit.plan(&open) {
            let Some((_, pad)) = self.menu_open.iter_mut().find(|(open, _)| *open == id) else {
                continue;
            };
            let [r, g, b] = light.colour;
            let _ = pad.set_led(r, g, b);
            let _ = match light.player {
                Some(index) => pad.set_player_index(index),
                None => pad.unset_player_index(),
            };
        }
    }

    /// A stream attaches on `side`: its rumble wakes this worker, the side's slots open, and
    /// the numbers freeze with the first stream. The rules hear the open controllers first, so
    /// without a console before the stream they still number placed ones first. The Deck driver
    /// turns on only while a side streams with forwarding on; its enumeration kills the
    /// trackpad-mouse and grabs hardware a passthrough needs.
    fn on_attach(&mut self, side: SideId, c: Arc<NativeClient>) {
        c.set_rumble_wake(self.rumble_wake.clone());
        self.streams.retain(|(on, _)| *on != side);
        self.streams.push((side, c));
        if self.prefs(side).forwarding {
            set_valve_hidapi(true);
        }
        self.sync_open();
        self.numbers.stream(side, true, Instant::now());
        self.apply_numbers();
        log_joysticks(&self.subsystem);
    }

    /// The stream on `side` ends, and after its slots close the numbers may move again once
    /// no side streams. Every hold of the side ends with it, its pad removed as a slot's is.
    /// The Deck driver goes off with the last stream that forwards, before the menu pads
    /// reopen, so no slot is left to outlive it. A side the window closed while it streamed is
    /// forgotten now.
    fn on_detach(&mut self, side: SideId) {
        let mut i = 0;
        while i < self.slots.len() {
            if self.slots[i].side == side {
                self.close_slot_at(i);
            } else {
                i += 1;
            }
        }
        let waiting: Vec<u32> = (self.undeclared.iter())
            .map(|(id, _)| *id)
            .filter(|&id| self.side_of(id) == Some(side))
            .collect();
        self.undeclared.retain(|(id, _)| !waiting.contains(id));
        self.numbers.stream(side, false, Instant::now());
        self.apply_numbers();
        self.streams.retain(|(on, _)| *on != side);
        if !self.deck_driver_wanted() {
            set_valve_hidapi(false);
        }
        if !self.placement.has(side) {
            self.sides.retain(|s| s.id != side);
        }
        self.sync_open();
        if self.gates(side).menu_mode {
            // Adopt still-held buttons so the exit chord cannot ghost-fire the menu.
            if let Some(s) = self.side_mut(side) {
                s.menu.reset();
            }
        }
    }

    /// The pad shortcuts of the next stream on `side`. An open slot there lets go of what its
    /// old ones held; another side's slots keep theirs.
    fn on_shortcuts(&mut self, side: SideId, bindings: Vec<Binding>) {
        let Some(s) = self.side_mut(side) else { return };
        s.gates.ring_chord = ring_on_select_a(&bindings);
        let gates = s.gates;
        self.push_sc2_gate();
        let now = Instant::now();
        for i in 0..self.slots.len() {
            if self.slots[i].side == side {
                let acts = self.slots[i].route.rebind(&bindings, &gates, now);
                self.perform(i, acts);
            }
        }
        if let Some(s) = self.side_mut(side) {
            s.prefs.bindings = bindings;
        }
    }

    /// A synthetic tap on the first forwarded slot of `side` (pad 0 if none). With no slot
    /// there, a controller of the side that waits for a number gets one first, as its press
    /// would, so the host builds its kind. `MISC1` is Quick Access, pressed as that pad's host
    /// device reads it. The first press goes out now; the rest are owed to
    /// [`Self::shortcut_poll`].
    fn on_tap(&mut self, side: SideId, bit: u32) {
        let Some(c) = self.stream(side) else {
            return;
        };
        let waiting = (self.undeclared.iter())
            .map(|(id, _)| *id)
            .find(|&id| self.side_of(id) == Some(side));
        if let Some(id) = waiting.filter(|_| !self.slots.iter().any(|s| s.side == side)) {
            self.numbers.press(id, Instant::now(), true);
            self.apply_numbers();
        }
        let slot = self.slots.iter().find(|s| s.side == side);
        let pad = slot.map_or(0, |s| s.index);
        let presses: &[u32] = if bit == wire::BTN_MISC1 {
            wire::quick_access_presses(punktfunk_core::config::pad_has_quick_access(
                slot.map_or(c.requested_gamepad, |s| s.declared),
                c.requested_gamepad,
                c.resolved_gamepad,
            ))
        } else {
            &[bit]
        };
        let now = Instant::now();
        for (bit, down, after) in pad_events(presses, Phase::Tap) {
            if after.is_zero() {
                send(&c, InputKind::GamepadButton, bit, down as i32, pad);
            } else {
                self.synthetic.push((side, pad, bit, down, now + after));
            }
        }
    }

    /// The overlay of `side` takes its pads or gives them back. Masking flushes each slot there
    /// neutral but keeps it open, so the host sees no unplug; a shortcut's hold carries on,
    /// since the mask never reaches the shortcuts. Lifting adopts what is held.
    fn on_mask(&mut self, side: SideId, on: bool) {
        if self.gates(side).masked == on {
            return;
        }
        let Some(s) = self.side_mut(side) else { return };
        s.gates.masked = on;
        self.push_sc2_gate();
        if on {
            if let Some(c) = self.stream(side) {
                for slot in self.slots.iter_mut().filter(|s| s.side == side) {
                    Self::flush_slot(&c, slot);
                }
            }
        } else {
            self.readopt_held(side);
            if let Some(s) = self.side_mut(side) {
                s.menu.reset();
            }
        }
        tracing::info!(masked = on, "overlay input mask");
    }

    /// The slots of `side` open or close. On, the Deck driver turns on before
    /// [`Self::sync_open`] or a Deck pad opens under its old identity; off, it turns off after,
    /// so no slot outlives it, unless another streaming side still forwards.
    fn on_forwarding(&mut self, side: SideId, on: bool) {
        let Some(s) = self.side_mut(side) else { return };
        if s.prefs.forwarding == on {
            return;
        }
        s.prefs.forwarding = on;
        let streaming = self.streams_on(side);
        if on && streaming {
            set_valve_hidapi(true);
        }
        self.sync_open();
        if !on && streaming && !self.deck_driver_wanted() {
            set_valve_hidapi(false);
        }
    }

    fn on_menu_mode(&mut self, side: SideId, on: bool) {
        let Some(s) = self.side_mut(side) else { return };
        s.gates.menu_mode = on;
        if on {
            s.menu.reset();
        }
        self.sync_open();
    }

    /// A menu cue on `side`, dropped while a stream is attached there. It goes to the pad of
    /// that side that last acted, not the newest: with two on the console it belongs in the
    /// hands that moved the cursor. A touch acts through no pad: its cue plays on a Deck's own
    /// controls, and on any other screen nothing under the finger can play it.
    fn on_feel(&mut self, side: SideId, feel: Feel) {
        if self.streams_on(side) {
            return;
        }
        let last = match feel.hands {
            Hands::Pad => route::side(&self.sides, side).and_then(|s| s.menu.last),
            Hands::Body => self.deck,
        };
        let on_side: Vec<usize> = (0..self.menu_open.len())
            .filter(|&i| self.side_of(self.menu_open[i].0) == Some(side))
            .collect();
        let acted = (on_side.iter()).find(|&&i| Some(self.known_as(self.menu_open[i].0)) == last);
        let i = match feel.hands {
            Hands::Pad => acted.or(on_side.first()),
            Hands::Body => acted,
        };
        let Some(id) = i.map(|&i| self.menu_open[i].0) else {
            return;
        };
        let Some(info) = self.pad_info(id) else {
            return;
        };
        let jid = sdl3::joystick::JoystickId::new(id);
        let what = CuePad {
            pref: info.pref,
            usb: (
                self.subsystem.vendor_for_id(jid).unwrap_or(0),
                self.subsystem.product_for_id(jid).unwrap_or(0),
            ),
            deck: info.steam_virtual && self.deck == Some(self.known_as(id)),
            steam_virtual: info.steam_virtual,
            // `CuePlayer::start` decides these from the player's settings and the pad's nodes.
            coils: false,
            halves: false,
        };
        if let Some((_, pad)) = self.menu_open.iter_mut().find(|(open, _)| *open == id) {
            (self.cues).start(id, pad, what, &info.key, feel, Instant::now());
        }
    }

    /// The menu cues' writes due now. Every loop that drives the worker calls it at each pass.
    pub(super) fn feel_poll(&mut self) {
        self.cues.poll(&mut self.menu_open, Instant::now());
    }

    /// Hotplug always counts, or the slot table goes stale. Every input transition goes
    /// through [`route`].
    pub(super) fn handle_event(&mut self, event: sdl3::event::Event) {
        use sdl3::event::Event;
        match event {
            Event::GamepadAdded { which, .. } => {
                let which = which.raw();
                if !self.order.contains(&which) {
                    self.order.push(which);
                    if let Some(p) = self.pad_info(which) {
                        tracing::info!(
                            name = p.name,
                            key = p.key,
                            pref = ?p.pref,
                            steam_virtual = p.steam_virtual,
                            "gamepad attached"
                        );
                    }
                    self.refresh_active();
                }
            }
            Event::GamepadRemoved { which, .. } => {
                let which = which.raw();
                if self.order.contains(&which) {
                    self.order.retain(|&id| id != which);
                    tracing::info!("gamepad detached");
                    self.refresh_active();
                }
            }
            _ => self.on_input(&event),
        }
    }

    /// One transition on an open pad. A press reaches the rules first: a resting controller's
    /// first one declares it, so the press goes out behind its arrival. On a forwarded slot
    /// [`route`] decides, this performs.
    fn on_input(&mut self, event: &sdl3::event::Event) {
        let Some(which) = input_pad(event) else {
            return;
        };
        if is_press(event) {
            let in_game = self
                .side_of(which)
                .is_some_and(|side| self.streams_on(side));
            (self.numbers).press(self.known_as(which), Instant::now(), in_game);
            self.apply_numbers();
        }
        let Some((c, slot)) = stream_slot(&self.streams, &mut self.slots, which) else {
            return;
        };
        let Some(input) = Self::pad_input(slot, event) else {
            return;
        };
        let gates = route::side(&self.sides, slot.side).map_or(Gates::default(), |s| s.gates);
        for action in route(input, &gates, &mut slot.route, Instant::now()) {
            match action {
                Action::Wire { bit, down } => {
                    send(&c, InputKind::GamepadButton, bit, down as i32, slot.index)
                }
                Action::Click { surface, down } => Self::forward_click(&c, slot, surface, down),
                Action::Forward => Self::forward(&c, slot, event),
                Action::Flush => Self::flush_slot(&c, slot),
                Action::Readopt => Self::readopt_slot(slot, Some(&*c), gates.system_forward),
                Action::Fire(fired, phase) => {
                    let _ = self
                        .shortcut_tx
                        .try_send((slot.side, slot.index, fired, phase));
                    self.posted.set(true);
                }
            }
        }
    }

    /// A button as a wire bit, or a Steam pad's trackpad click or stick touch. `None` for a
    /// button with no wire bit.
    fn pad_input(slot: &Slot, event: &sdl3::event::Event) -> Option<PadInput> {
        use sdl3::event::Event;
        let button = |button, down| {
            if let Some(surface) = Self::steam_click_surface(slot, button) {
                return Some(PadInput::Click { surface, down });
            }
            if let Some(bit) = stick_touch_bit(slot.is_multi_touchpad(), button) {
                return Some(PadInput::Touch { bit, down });
            }
            button_bit(button).map(|bit| PadInput::Button { bit, down })
        };
        match *event {
            Event::GamepadButtonDown { button: b, .. } => button(b, true),
            Event::GamepadButtonUp { button: b, .. } => button(b, false),
            Event::GamepadAxisMotion { .. }
            | Event::GamepadTouchpadDown { .. }
            | Event::GamepadTouchpadMotion { .. }
            | Event::GamepadTouchpadUp { .. }
            | Event::GamepadSensorUpdated { .. } => Some(PadInput::Analog),
            _ => None,
        }
    }

    /// An analog sample [`route`] let through: an axis on change, touch and motion as is.
    fn forward(c: &NativeClient, slot: &mut Slot, event: &sdl3::event::Event) {
        use sdl3::event::Event;
        match *event {
            Event::GamepadAxisMotion { axis, value, .. } => {
                let (id, v) = axis_value(axis, value);
                if slot.last_axis[id as usize] != v {
                    slot.last_axis[id as usize] = v;
                    send(c, InputKind::GamepadAxis, id, v, slot.index);
                }
            }
            Event::GamepadTouchpadDown {
                touchpad,
                finger,
                x,
                y,
                pressure,
                ..
            }
            | Event::GamepadTouchpadMotion {
                touchpad,
                finger,
                x,
                y,
                pressure,
                ..
            }
            | Event::GamepadTouchpadUp {
                touchpad,
                finger,
                x,
                y,
                pressure,
                ..
            } => {
                let down = !matches!(event, Event::GamepadTouchpadUp { .. });
                Self::forward_touch(c, slot, touchpad as u32, finger as u8, x, y, pressure, down)
            }
            Event::GamepadSensorUpdated { sensor, data, .. } => {
                Self::forward_motion(c, slot, sensor, data)
            }
            _ => {}
        }
    }

    /// One sensor event to the wire: accel is kept, a gyro event sends both. A Deck whose
    /// IMU reads off is asked for it back here ([`deck_imu_off`]).
    fn forward_motion(
        c: &NativeClient,
        slot: &mut Slot,
        sensor: sdl3::sensor::SensorType,
        data: [f32; 3],
    ) {
        use sdl3::sensor::SensorType;
        match sensor {
            SensorType::Accelerometer => {
                for (i, v) in data.iter().enumerate() {
                    slot.last_accel[i] = (v / G * ACCEL_LSB_PER_G).clamp(-32768.0, 32767.0) as i16;
                }
            }
            SensorType::Gyroscope => {
                // Per-pad declaration, not the session echo: under Auto the Hello
                // carries pad 0's kind while pad 1 may still have a gyro.
                if !punktfunk_core::config::pad_motion_reaches(
                    slot.declared,
                    c.requested_gamepad,
                    c.resolved_gamepad,
                ) {
                    if !slot.motion_unreachable_logged {
                        slot.motion_unreachable_logged = true;
                        tracing::warn!(
                            pad = slot.index,
                            declared = ?slot.declared,
                            resolved = ?c.resolved_gamepad,
                            "this controller has a gyro but the host built it a backend \
                             without one — motion will not reach the game; pick a \
                             DualSense-class controller type to get it"
                        );
                    }
                    return;
                }
                let mut gyro = [0i16; 3];
                for (i, v) in data.iter().enumerate() {
                    gyro[i] = (v * GYRO_LSB_PER_RAD_S).clamp(-32768.0, 32767.0) as i16;
                }
                if deck_imu_off(slot.pref, gyro, slot.last_accel)
                    && slot.imu_asked.is_none_or(|t| t.elapsed() >= DECK_IMU_RETRY)
                {
                    let first = slot.imu_asked.replace(Instant::now()).is_none();
                    let path = slot.pad.path();
                    let on = path.is_some_and(|p| crate::sc2_capture::deck_imu_on(&p));
                    if first {
                        tracing::info!(pad = slot.index, on, "deck motion sensors were off");
                    }
                }
                slot.sent_motion = true;
                let _ = c.send_rich_input(RichInput::Motion {
                    pad: slot.index,
                    gyro,
                    accel: slot.last_accel,
                });
            }
            _ => {}
        }
    }

    /// Turns the Deck driver on while an input test names the Deck's own controls, and off
    /// after it: Steam's pad carries only what the Deck's layout binds.
    fn deck_test_poll(&mut self) {
        if !is_steam_deck() {
            return;
        }
        let named: Vec<u32> = (PAD_TEST.lock().unwrap_or_else(|e| e.into_inner()).iter())
            .filter_map(|t| t.pad)
            .collect();
        let test = deck_test(self.deck_test, &named, |id| {
            self.deck == Some(self.known_as(id))
        });
        if test == self.deck_test {
            return;
        }
        self.deck_test = test;
        set_valve_hidapi(self.deck_driver_wanted());
        self.sync_open();
    }

    /// Each side reads its own pads: its ring every forwarded pad of the side, as it opens from
    /// whichever pad pressed Select+A, which is not always the first slot; its console its menu
    /// pads. A masked side reads none, so one stick never scrolls Steam's UI and ours. A menu
    /// pad with no side steers the side picker alone. During Change order a pad steers only
    /// once it has pressed in it. A console that shows an input test moves no menu: its test
    /// reads the controller it names ([`PadTest`](super::PadTest)).
    pub(super) fn menu_poll(&mut self) {
        self.deck_test_poll();
        let mut reading = Vec::new();
        let mut pads: Vec<(u32, Option<SideId>, &sdl3::gamepad::Gamepad)> = (self.menu_open)
            .iter()
            .filter(|(id, _)| self.side_of(*id).is_none())
            .map(|(id, p)| (*id, None, p))
            .collect();
        let mut tested = Vec::new();
        let tests = PAD_TEST.lock().unwrap_or_else(|e| e.into_inner());
        for side in &self.sides {
            let reads = (side.gates)
                .input_route(self.streams.iter().any(|(on, _)| *on == side.id))
                .menu_reads();
            match reads {
                MenuReads::Slots => pads.extend(
                    (self.slots.iter())
                        .filter(|s| s.side == side.id)
                        .map(|s| (s.id, Some(side.id), &s.pad)),
                ),
                MenuReads::MenuPads => pads.extend(
                    (self.menu_open.iter())
                        .filter(|(id, _)| self.side_of(*id) == Some(side.id))
                        .map(|(id, p)| (*id, Some(side.id), p)),
                ),
                MenuReads::Nothing => continue,
            }
            // The input test reads a console's pads instead; reset adopts what is held when it
            // ends.
            if reads == MenuReads::MenuPads && tests.iter().any(|t| t.side == side.id) {
                tested.push(side.id);
            } else {
                reading.push(side.id);
            }
        }
        // Each test reads the controller it names, wherever that is open as a menu pad.
        let mut last = Vec::new();
        for test in tests.iter().filter(|t| tested.contains(&t.side)) {
            let named = match test.pad {
                Some(pad) if self.deck_test == Some(pad) => self.deck,
                pad => pad.map(|pad| self.numbers.carrier(pad).unwrap_or(pad)),
            };
            let open: Vec<(u32, &sdl3::gamepad::Gamepad)> = (self.menu_open.iter())
                .filter(|(id, _)| match named {
                    Some(pad) => self.known_as(*id) == pad,
                    None => self.side_of(*id) == Some(test.side),
                })
                .map(|(id, p)| (*id, p))
                .collect();
            let mut reading = pad_reading(&open);
            // The pad in hand ends the test, whichever pad the test reads.
            reading.leave = (self.menu_open.iter())
                .filter(|(id, _)| self.side_of(*id) == Some(test.side))
                .any(|(_, p)| p.button(sdl3::gamepad::Button::East));
            if !self.pad_test_last.contains(&(test.side, reading)) {
                (test.sink)(reading);
            }
            last.push((test.side, reading));
        }
        self.pad_test_last = last;
        drop(tests);
        let samples: Vec<(u32, Option<SideId>, MenuSample)> = (pads.iter())
            .filter(|(_, side, _)| side.is_none_or(|side| reading.contains(&side)))
            .map(|&(id, side, p)| (self.known_as(id), side, menu_sample(p)))
            .filter(|(id, _, _)| !self.numbers.awaits(*id))
            .collect();
        for side in self.sides.iter_mut().filter(|s| tested.contains(&s.id)) {
            side.menu.reset();
        }
        let (sides, alone) = (&mut self.sides, &mut self.alone);
        for e in menu_events(sides, alone, &samples, &reading, Instant::now()) {
            let _ = self.menu_tx.try_send(e);
            self.posted.set(true);
        }
    }

    /// Apply one engine command verbatim, all four motors. `backstop_ms` is the SDL duration —
    /// a hardware net under a stalled worker; the engine emits explicit zeros at every policy
    /// stop. Trigger motors render only on a backend that has them (HIDAPI, WGI; not evdev).
    /// The level is mirrored for the pad's other writes, which must carry it.
    fn issue_rumble(slot: &mut Slot, cmd: RumbleCommand) {
        let (low, high, lt, rt) = (cmd.low, cmd.high, cmd.left_trigger, cmd.right_trigger);
        let dur_ms: u32 = if (low, high) == (0, 0) {
            100
        } else {
            // No local floor: actuator floors live in `ActuatorQuirks::min_pulse_ms`.
            cmd.backstop_ms
        };
        punktfunk_core::audio::pad_bt::note_rumble(slot.index, low, high, dur_ms);
        slot.sdl_level = Some(((low, high) != (0, 0), Instant::now()));
        match slot.pad.set_rumble(low, high, dur_ms) {
            Err(e) => {
                tracing::warn!(pad = slot.index, low, high, error = %e, "rumble: SDL set_rumble failed")
            }
            Ok(()) => tracing::trace!(pad = slot.index, low, high, lt, rt, "rumble: rendered"),
        }
        // SDL skips a repeated zero without the driver, so only a live level errors here.
        if let Err(e) = slot.pad.set_rumble_triggers(lt, rt, cmd.backstop_ms) {
            if !slot.trigger_rumble_logged {
                slot.trigger_rumble_logged = true;
                tracing::info!(pad = slot.index, lt, rt, error = %e, "trigger rumble unsupported on this pad");
            }
        }
    }

    /// Single consumer of rumble + HID output. Engine commands are already effective: they
    /// play verbatim, or all drop with rumble off. A raw SC2 hands its motors to the host's
    /// raw writes, a Switch Pro to the host's rumble reports; HID output drains first, so a
    /// level that arrives with the first raw write is dropped, not played. A tier-A pad's coils
    /// go to whichever of wire rumble and haptics audio is arriving. [`feedback`](super::feedback)
    /// decides; this performs.
    /// Each stream renders onto the slots of its side.
    pub(super) fn render_feedback(&mut self) {
        for (side, connector) in self.streams.clone() {
            for slot in self.slots.iter_mut().filter(|s| s.side == side) {
                Self::rearm_coils(slot);
            }
            while let Ok(hid) = connector.next_hidout(Duration::ZERO) {
                self.render_hidout(side, hid);
            }
            while let Ok(cmd) = connector.next_rumble_command(Duration::ZERO) {
                self.render_rumble(side, cmd);
            }
            let now = Instant::now();
            for slot in self.slots.iter_mut().filter(|s| s.side == side) {
                Self::write_hd(slot, now);
            }
        }
    }

    /// Write the Switch rumble report that is due. A pad whose SDL refuses the effect call
    /// goes back to wire rumble.
    fn write_hd(slot: &mut Slot, now: Instant) {
        let Some(report) = slot.hd.as_mut().and_then(|p| p.due(now)) else {
            return;
        };
        if let Err(e) = slot.pad.send_effect(&report) {
            tracing::info!(pad = slot.index, error = %e, "Switch rumble report refused");
            slot.hd = None;
            slot.hd_refused = true;
            slot.raw_rumble = false;
        }
    }

    /// The host's raw writes own the motors from here on; SDL's held level is dropped.
    fn host_owns_motors(slot: &mut Slot) {
        if !std::mem::replace(&mut slot.raw_rumble, true) {
            let _ = slot.pad.set_rumble(0, 0, 100);
        }
    }

    /// Haptics resumed after a rumble muted the coils: arm them again.
    fn rearm_coils(slot: &mut Slot) {
        if !(slot.coils_muted && crate::pad_audio::haptics_live(slot.index)) {
            return;
        }
        slot.coils_muted = false;
        if let Err(e) = slot.pad.send_effect(&Ds5Feedback::audio_haptics_packet()) {
            tracing::debug!(pad = slot.index, error = %e, "audio-haptics re-arm");
        }
    }

    fn render_rumble(&mut self, side: SideId, cmd: RumbleCommand) {
        let rumble = self.prefs(side).rumble;
        let on = |s: &&mut Slot| s.side == side && s.index as u16 == cmd.pad;
        let Some(slot) = self.slots.iter_mut().find(on) else {
            return;
        };
        let live = crate::pad_audio::haptics_live(slot.index);
        match rumble_verdict(rumble, slot.raw_rumble, slot.audio_caps, live) {
            RumbleVerdict::Drop => {}
            RumbleVerdict::Suppress => {
                if !std::mem::replace(&mut slot.rumble_suppressed_logged, true) {
                    tracing::info!(
                        pad = slot.index,
                        "wire rumble suppressed — the pad-audio haptics stream carries feedback"
                    );
                }
            }
            RumbleVerdict::Play { mute_coils } => {
                slot.coils_muted |= mute_coils;
                Self::issue_rumble(slot, cmd);
            }
        }
    }

    fn render_hidout(&mut self, side: SideId, hid: HidOutput) {
        let idx = hidout_pad(&hid);
        let rumble = self.prefs(side).rumble;
        let Some(slot) = (self.slots.iter_mut()).find(|s| s.side == side && s.index == idx) else {
            return;
        };
        let target = HidTarget {
            dualsense: is_dualsense(slot.pref),
            audio_caps: slot.audio_caps,
            sc2: slot.sc2.is_some(),
            switch_hd: rumble && slot.pref == GamepadPref::SwitchPro && !slot.hd_refused,
            deck: slot.pref == GamepadPref::SteamDeck && slot.declared == GamepadPref::SteamDeck,
        };
        match hid_plan(hid, target) {
            HidPlan::Effect(mut packet) => {
                if let Some(levels) = crate::pad_audio::held_rumble(slot.index) {
                    let improved = Ds5Feedback::improved_rumble(
                        slot.pad.product_id(),
                        slot.pad.firmware_version(),
                    );
                    Ds5Feedback::hold_rumble(&mut packet, levels, improved);
                }
                let _ = slot.pad.send_effect(&packet);
            }
            HidPlan::Led(r, g, b) => {
                let _ = slot.pad.set_led(r, g, b);
            }
            HidPlan::PlayerLeds(bits) => {
                let _ = set_player_leds(&slot.pad, bits);
            }
            HidPlan::Raw { kind, data } => {
                Self::host_owns_motors(slot);
                if let Some(cap) = &slot.sc2 {
                    cap.write(kind, data);
                }
            }
            HidPlan::SwitchRumble(report) => {
                Self::host_owns_motors(slot);
                let now = Instant::now();
                let start = hd_start(slot.sdl_level, now);
                slot.hd
                    .get_or_insert_with(|| switch_rumble::Pacer::not_before(start))
                    .take(report, now);
            }
            // SDL's Deck driver plays rumble only, so the haptic takes a handle of its own.
            HidPlan::DeckHaptic(frame) => {
                if slot.deck_hid.is_none() {
                    let path = slot.pad.path();
                    slot.deck_hid = path.and_then(|p| crate::sc2_capture::Dev::open(&p));
                }
                let sent = slot
                    .deck_hid
                    .as_ref()
                    .map(|d| d.write(HID_RAW_FEATURE, &frame));
                if sent.is_none_or(|n| n < 0) {
                    tracing::debug!(pad = slot.index, "deck trackpad haptic not written");
                }
            }
            HidPlan::Ignore => {}
        }
    }
}

/// Wire bitmask (low 5) → SDL player index. Every convention here spells "player N" as
/// N lit LEDs; 0-based, so player 1 is index 0. No lit LED is *no* player, not player 0.
fn player_index_from_bits(bits: u8) -> Option<u16> {
    match (bits & 0x1F).count_ones() {
        0 => None,
        n => Some((n - 1) as u16),
    }
}

fn set_player_leds(pad: &sdl3::gamepad::Gamepad, bits: u8) -> Result<(), sdl3::Error> {
    match player_index_from_bits(bits) {
        None => pad.unset_player_index(),
        Some(i) => pad.set_player_index(i),
    }
}

fn hidout_pad(h: &HidOutput) -> u8 {
    match h {
        HidOutput::Led { pad, .. }
        | HidOutput::PlayerLeds { pad, .. }
        | HidOutput::Trigger { pad, .. }
        | HidOutput::TrackpadHaptic { pad, .. }
        | HidOutput::HidRaw { pad, .. }
        | HidOutput::MicLed { pad, .. } => *pad,
        // AudioCtl's pad is the plane's only u16; decode already rejects ≥ MAX_PADS.
        HidOutput::AudioCtl { pad, .. } => *pad as u8,
    }
}

impl Worker {
    pub(super) fn new(
        subsystem: sdl3::GamepadSubsystem,
        pads_out: Arc<Mutex<Vec<PadInfo>>>,
        active_out: Arc<Mutex<Option<PadInfo>>>,
        menu_tx: async_channel::Sender<PadMenuEvent>,
        shortcut_tx: async_channel::Sender<ShortcutFired>,
        console: bool,
    ) -> Worker {
        let at_start = (subsystem.gamepads().unwrap_or_default().into_iter())
            .map(|id| id.raw())
            .collect();
        let numbers = Numbers::new(crate::players::load_order(), at_start);
        // Without a console the first screen is a stream.
        let numbers = if console {
            numbers
        } else {
            numbers.stream_first()
        };
        Worker {
            subsystem,
            // A caller-pumped worker keeps this: its owner's loop drains rumble at its tick.
            rumble_wake: Arc::new(|| {}),
            pads_out,
            active_out,
            pads_hook: None,
            link_hook: None,
            slots: Vec::new(),
            undeclared: Vec::new(),
            numbers: numbers.retiring(
                crate::trust::Settings::load()
                    .retired_pin()
                    .map(str::to_owned),
            ),
            menu_open: Vec::new(),
            cues: CuePlayer::default(),
            pad_test_last: Vec::new(),
            deck: None,
            deck_stand_in: None,
            deck_test: None,
            placement: Sides::new(1),
            alone: Vec::new(),
            batteries: Batteries::default(),
            lit: Lit::default(),
            identifying: None,
            order: Vec::new(),
            sides: vec![Side {
                id: SideId::FIRST,
                gates: Gates::default(),
                prefs: Prefs::unlaunched(),
                menu: Steer::default(),
            }],
            synthetic: Vec::new(),
            streams: Vec::new(),
            menu_tx,
            shortcut_tx,
            posted: Cell::new(false),
        }
    }
}

pub(super) fn run(
    pads_out: Arc<Mutex<Vec<PadInfo>>>,
    active_out: Arc<Mutex<Option<PadInfo>>>,
    ctl: &Receiver<Ctl>,
    menu_tx: &async_channel::Sender<PadMenuEvent>,
    shortcut_tx: &async_channel::Sender<ShortcutFired>,
) -> Result<(), String> {
    // Off-main-thread, no video: keep SDL away from signals; poll pads on this thread. A shell
    // keeps the system timer at its default: SDL would otherwise hold Windows at 1 ms.
    sdl3::hint::set("SDL_NO_SIGNAL_HANDLERS", "1");
    sdl3::hint::set("SDL_JOYSTICK_THREAD", "1");
    sdl3::hint::set("SDL_TIMER_RESOLUTION", "0");
    // SDL defaults the Deck HIDAPI on; mere enumeration kills lizard mode.
    set_valve_hidapi(false);
    let sdl = sdl3::init().map_err(|e| e.to_string())?;
    let subsystem = sdl.gamepad().map_err(|e| e.to_string())?;
    let mut pump = sdl.event_pump().map_err(|e| e.to_string())?;
    // A rumble update pushes an event from the demux thread, so the wait below ends at
    // once instead of at its timeout; the pass then drains the commands.
    let events = sdl.event().map_err(|e| e.to_string())?;
    events
        .register_custom_event::<RumbleWake>()
        .map_err(|e| e.to_string())?;
    let sender = events.event_sender();

    let mut w = Worker::new(
        subsystem,
        pads_out,
        active_out,
        menu_tx.clone(),
        shortcut_tx.clone(),
        // A desktop app's own start is one the person saw.
        true,
    );
    w.rumble_wake = Arc::new(move || {
        let _ = sender.push_custom_event(RumbleWake);
    });

    loop {
        if !w.drain_ctl(ctl) {
            return Ok(());
        }

        // 10 ms attached/menu bounds a shortcut hold's and haptic jitter (`shortcuts::HOLD` is
        // 1 s); a rumble update ends SDL's wait at once. With no video device SDL waits by
        // pumping every 1 ms, so idle sleeps on the control channel and pumps every 30 ms.
        let menu = (w.sides.iter()).any(|s| s.gates.input_route(false).opens_menu_pads());
        let first = if !w.streams.is_empty() || menu {
            pump.wait_event_timeout(Duration::from_millis(10))
        } else {
            match ctl.recv_timeout(Duration::from_millis(30)) {
                Ok(msg) => w.apply_ctl(msg),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
            pump.poll_event()
        };
        if let Some(event) = first {
            w.handle_event(event);
            while let Some(event) = pump.poll_event() {
                w.handle_event(event);
            }
        }

        w.shortcut_poll();
        w.menu_poll();
        w.battery_poll();
        w.players_poll();
        w.feel_poll();
        w.render_feedback();
    }
}

/// The first Switch report waits only while SDL may still write a level of its own.
#[cfg(test)]
#[test]
fn the_first_switch_report_waits_only_for_sdl() {
    let now = Instant::now();
    let ms = Duration::from_millis;
    assert_eq!(hd_start(None, now), now, "SDL never rumbled");
    assert_eq!(
        hd_start(Some((true, now - ms(5000))), now),
        now + SDL_SETTLE,
        "a held level"
    );
    assert_eq!(
        hd_start(Some((false, now - ms(10))), now),
        now + SDL_SETTLE,
        "a queued stop"
    );
    assert_eq!(
        hd_start(Some((false, now - ms(500))), now),
        now,
        "a stop long out"
    );
}

#[cfg(test)]
mod menu_merge_tests {
    use super::super::route::merge_samples;
    use super::*;

    fn held(dpad_right: bool, lx: i16) -> MenuSample {
        MenuSample {
            dpad: [false, false, false, dpad_right],
            lx,
            ..MenuSample::default()
        }
    }

    #[test]
    fn either_pad_drives_the_menu() {
        let idle = MenuSample::default();
        let pressing = MenuSample {
            buttons: [true, false, false, false, false, false, false, false],
            ..MenuSample::default()
        };
        // Player 2's A must survive the fold: polling only one pad would leave a second
        // controller confirming nothing until a session attached.
        assert!(merge_samples(&[idle, pressing]).buttons[0]);
        assert!(merge_samples(&[pressing, idle]).buttons[0]);
        assert!(!merge_samples(&[idle, idle]).buttons[0]);
    }

    #[test]
    fn the_furthest_stick_wins_so_idle_drift_cannot_cancel_it() {
        let pushed = held(false, 30000);
        let drifting = held(false, -300);
        assert_eq!(merge_samples(&[drifting, pushed]).lx, 30000);
        assert_eq!(merge_samples(&[pushed, drifting]).lx, 30000);
    }
}

#[cfg(test)]
mod slot_tests {
    use super::*;

    /// SDL's names for a Switch 2 Pro's GR, GL and C: the bits the host's Switch 2 report sets
    /// them from (`switch2_proto`).
    #[test]
    fn switch2_extras_reach_the_wire() {
        use sdl3::gamepad::Button;
        assert_eq!(button_bit(Button::RightPaddle1), Some(wire::BTN_PADDLE1));
        assert_eq!(button_bit(Button::LeftPaddle1), Some(wire::BTN_PADDLE2));
        assert_eq!(button_bit(Button::Misc2), Some(wire::BTN_MISC2));
    }

    /// The input test reads a two-trackpad pad's clicks as its pads: left as `left_pad`, right
    /// as the touchpad bit. A one-touchpad pad keeps SDL's meaning.
    #[test]
    fn a_two_pad_click_names_its_side() {
        use sdl3::gamepad::Button;
        let mut two = PadReading::default();
        press(&mut two, true, Button::Touchpad);
        assert!(two.left_pad);
        assert_eq!(two.buttons, 0);
        press(&mut two, true, Button::Misc2);
        assert_eq!(two.buttons, wire::BTN_TOUCHPAD);
        let mut one = PadReading::default();
        press(&mut one, false, Button::Touchpad);
        press(&mut one, false, Button::Misc2);
        assert!(!one.left_pad);
        assert_eq!(one.buttons, wire::BTN_TOUCHPAD | wire::BTN_MISC2);
    }

    /// A Deck's stick touch reaches the wire; a GameCube pad's `misc3` trigger click does not.
    #[test]
    fn only_a_two_pad_misc3_and_misc4_are_stick_touch() {
        use sdl3::gamepad::Button;
        assert_eq!(
            stick_touch_bit(true, Button::Misc3),
            Some(wire::BTN_LS_TOUCH)
        );
        assert_eq!(
            stick_touch_bit(true, Button::Misc4),
            Some(wire::BTN_RS_TOUCH)
        );
        assert_eq!(stick_touch_bit(true, Button::Misc2), None);
        assert_eq!(stick_touch_bit(false, Button::Misc3), None);
        assert_eq!(button_bit(Button::Misc3), None);
    }

    /// A button down, or a stick or trigger past half its travel, is a press; a release and a
    /// small push are not.
    #[test]
    fn a_press_is_a_button_or_half_a_stick() {
        use sdl3::event::Event;
        use sdl3::gamepad::{Axis, Button};
        let which = sdl3::joystick::JoystickId::new(1);
        let axis = |axis, value| Event::GamepadAxisMotion {
            timestamp: 0,
            which,
            axis,
            value,
        };
        let (timestamp, button) = (0, Button::Start);
        let down = Event::GamepadButtonDown {
            timestamp,
            which,
            button,
        };
        let up = Event::GamepadButtonUp {
            timestamp,
            which,
            button,
        };
        let half = MENU_DEADZONE as i16;
        assert!(is_press(&down));
        assert!(!is_press(&up));
        assert!(is_press(&axis(Axis::LeftX, -half - 1)));
        assert!(!is_press(&axis(Axis::LeftX, half)));
        assert!(is_press(&axis(Axis::TriggerRight, half + 1)));
        assert!(!is_press(&axis(Axis::TriggerRight, 1000)));
    }

    /// Bluetooth from the bus, whatever SDL says; else SDL's state of an open pad.
    #[test]
    fn a_link_reads_the_bus_then_the_connection() {
        use sdl3::joystick::ConnectionState::{Wired, Wireless};
        const USB: u16 = 0x03;
        assert_eq!(pad_link(BUS_BLUETOOTH, Some(Wireless)), PadLink::Bluetooth);
        assert_eq!(pad_link(BUS_BLUETOOTH, None), PadLink::Bluetooth);
        assert_eq!(pad_link(USB, Some(Wired)), PadLink::Usb);
        assert_eq!(pad_link(USB, Some(Wireless)), PadLink::Wireless);
        assert_eq!(pad_link(USB, None), PadLink::Unknown);
    }

    #[test]
    fn only_a_deck_reading_zero_on_all_six_axes_has_its_imu_off() {
        let deck = GamepadPref::SteamDeck;
        assert!(deck_imu_off(deck, [0; 3], [0; 3]));
        // At rest the gyro reads zero and gravity does not.
        assert!(!deck_imu_off(deck, [0; 3], [0, 0, 10_000]));
        assert!(!deck_imu_off(deck, [1, 0, 0], [0; 3]));
        assert!(!deck_imu_off(GamepadPref::DualSense, [0; 3], [0; 3]));
    }

    /// A Deck's board shows its own controls once and no shadow of an external pad. Steam's
    /// pad for the Deck is the one it reports with the Deck's ids, else its first.
    #[test]
    fn a_deck_lists_its_built_in_controller_once() {
        let pad = |id: u32, key: &str, pref, steam_virtual| PadInfo {
            id: id.to_string(),
            name: key.into(),
            key: key.into(),
            pref,
            steam_virtual,
            forwarded: true,
            ..Default::default()
        };
        let ids = |mut list: Vec<PadInfo>| {
            fold_deck_shadows(&mut list);
            list.into_iter().map(|p| p.id).collect::<Vec<_>>()
        };
        let steam = |id| pad(id, "28de:11ff:Steam", GamepadPref::SteamDeck, true);
        let named = |id| pad(id, "28de:1205:Steam", GamepadPref::SteamDeck, true);
        let ds = |id| pad(id, "DualSense", GamepadPref::DualSense, false);
        // Idle: Steam's pads only; one stands in for the built-in controls.
        assert_eq!(ids(vec![steam(1)]), ["1"]);
        assert_eq!(ids(vec![steam(1), ds(2), steam(3)]), ["1", "2"]);
        assert_eq!(ids(vec![steam(1), ds(2), named(3)]), ["2", "3"]);
        // In session the raw 28DE:1205 is there, so every Steam pad is a shadow.
        let raw = pad(4, "Steam Deck", GamepadPref::SteamDeck, false);
        assert_eq!(ids(vec![steam(1), raw.clone(), ds(2)]), ["4", "2"]);

        // The rules know the Deck by its raw pad while SDL lists it, else by Steam's pad.
        let listed = |list: Vec<PadInfo>| -> Vec<(u32, PadInfo)> {
            (list.into_iter())
                .map(|p| (p.id.parse().unwrap(), p))
                .collect()
        };
        let console = listed(vec![steam(1), ds(2), steam(3)]);
        assert_eq!(deck_handles(&console), (Some(1), None));
        let stream = listed(vec![steam(1), ds(2), steam(3), raw]);
        assert_eq!(deck_handles(&stream), (Some(4), Some(1)));
        assert_eq!(deck_handles(&listed(vec![ds(2)])), (None, None));
    }

    /// Steam reads Quick Access on a pad without the button as Guide held, then A. The tap
    /// keeps that order on the wire and lets go of A first. A pad with the button taps it.
    #[test]
    fn a_quick_access_tap_holds_guide_before_it_presses_a() {
        use crate::shortcuts::TAP_PRESS;
        assert_eq!(
            pad_events(wire::quick_access_presses(false), Phase::Tap),
            [
                (wire::BTN_GUIDE, true, Duration::ZERO),
                (wire::BTN_A, true, TAP_PRESS),
                (wire::BTN_A, false, TAP_PRESS * 2),
                (wire::BTN_GUIDE, false, TAP_PRESS * 2),
            ]
        );
        assert_eq!(
            pad_events(wire::quick_access_presses(true), Phase::Tap),
            [
                (wire::BTN_MISC1, true, Duration::ZERO),
                (wire::BTN_MISC1, false, TAP_PRESS),
            ]
        );
    }

    #[test]
    fn an_explicit_setting_is_what_every_pad_declares() {
        assert_eq!(
            declared_kind(GamepadPref::DualShock4, GamepadPref::DualSense),
            GamepadPref::DualShock4
        );
        for physical in [
            GamepadPref::DualSense,
            GamepadPref::Xbox360,
            GamepadPref::SwitchPro,
            GamepadPref::SteamDeck,
        ] {
            assert_eq!(
                declared_kind(GamepadPref::Xbox360, physical),
                GamepadPref::Xbox360
            );
        }
        assert_eq!(
            declared_kind(GamepadPref::Auto, GamepadPref::DualSense),
            GamepadPref::DualSense
        );
        assert_eq!(
            declared_kind(GamepadPref::Auto, GamepadPref::SteamDeck),
            GamepadPref::SteamDeck
        );
    }

    #[test]
    fn hidout_pad_reads_every_variant() {
        assert_eq!(
            hidout_pad(&HidOutput::Led {
                pad: 3,
                r: 1,
                g: 2,
                b: 3
            }),
            3
        );
        assert_eq!(hidout_pad(&HidOutput::PlayerLeds { pad: 5, bits: 1 }), 5);
        assert_eq!(
            hidout_pad(&HidOutput::Trigger {
                pad: 2,
                which: 0,
                effect: vec![1, 2, 3]
            }),
            2
        );
        assert_eq!(
            hidout_pad(&HidOutput::TrackpadHaptic {
                pad: 4,
                side: 0,
                amplitude: 1,
                period: 2,
                count: 3
            }),
            4
        );
        assert_eq!(
            hidout_pad(&HidOutput::HidRaw {
                pad: 6,
                kind: 0,
                data: vec![0x80, 0, 0]
            }),
            6
        );
        assert_eq!(
            hidout_pad(&HidOutput::AudioCtl {
                pad: 7,
                flags: 0,
                raw: [0; 6]
            }),
            7
        );
    }

    /// A typo falls back to the default rather than silently meaning zero.
    #[test]
    fn env_u8_reads_hex_and_decimal() {
        assert_eq!(env_u8("PF_TEST_ABSENT_KEY_XYZ"), None);
        for (s, want) in [
            ("0x20", Some(0x20)),
            ("0X7f", Some(0x7F)),
            ("32", Some(32u8)),
        ] {
            let parsed = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                Some(hex) => u8::from_str_radix(hex, 16).ok(),
                None => s.parse().ok(),
            };
            assert_eq!(parsed, want, "{s}");
        }
    }
}

#[cfg(test)]
mod menu_pad_tests {
    use super::*;

    fn pad(pref: GamepadPref, steam_virtual: bool) -> PadInfo {
        PadInfo {
            name: String::new(),
            key: String::new(),
            pref,
            steam_virtual,
            forwarded: true,
            ..Default::default()
        }
    }

    /// 1 = the raw Deck controller, 2 = Steam Input's pad for it, 3 = a DualSense.
    fn info(id: u32) -> Option<PadInfo> {
        match id {
            1 => Some(pad(GamepadPref::SteamDeck, false)),
            2 => Some(pad(GamepadPref::SteamDeck, true)),
            3 => Some(pad(GamepadPref::DualSense, false)),
            _ => None,
        }
    }

    /// Menu mode opens Steam's pad, not the raw one, while both are listed: after a session the
    /// raw pad stays in `order` until its removal arrives.
    #[test]
    fn steams_pad_stands_in_for_the_raw_deck_pad_while_both_are_listed() {
        // (ids, order) → what opens
        let rows: [(&[u32], &[u32], &[u32]); 4] = [
            (&[1, 2, 3], &[1, 2, 3], &[2, 3]),
            (&[3, 2, 1], &[3, 2, 1], &[3, 2]),
            // Steam not running: the kernel's raw pad is the Deck's only pad, and it opens.
            (&[1, 3], &[1, 3], &[1, 3]),
            (&[1], &[1, 3], &[1]),
        ];
        for (ids, order, want) in rows {
            assert_eq!(
                menu_pads(ids.to_vec(), order, info),
                want,
                "{ids:?} of {order:?}"
            );
        }
    }

    /// A test of the Deck's own controls goes on under the handle it named after they change
    /// to another, and ends with the test. A test of another controller is none.
    #[test]
    fn a_test_keeps_the_decks_controls_when_their_handle_changes() {
        let steams = |id| id == 2;
        assert_eq!(deck_test(None, &[2], steams), Some(2), "the test begins");
        let raw = |id| id == 1;
        assert_eq!(deck_test(Some(2), &[2], raw), Some(2), "the raw pad came");
        assert_eq!(deck_test(Some(2), &[], raw), None, "the test ended");
        assert_eq!(deck_test(None, &[3], steams), None, "a DualSense");
        assert_eq!(deck_test(Some(2), &[3], raw), None, "another test");
    }

    /// A pin on the raw pad opens Steam's pad while it is listed, so the launcher keeps a pad.
    #[test]
    fn a_pin_on_the_raw_deck_pad_opens_steams_pad_while_it_is_listed() {
        assert_eq!(menu_pads(vec![1], &[1, 2, 3], info), [2]);
        assert_eq!(menu_pads(vec![1], &[3, 1], info), [1]);
    }

    /// Each side forwards its own controllers by its own launch's choice: the second side's
    /// forwarding off leaves the first side's set whole, and a controller with no side forwards
    /// nothing.
    #[test]
    fn a_side_with_forwarding_off_takes_no_controller_from_another_side() {
        let right = {
            let mut window = crate::sides::Sides::new(2);
            window
                .open(crate::sides::Who::Keyboard)
                .expect("a second side")
        };
        let side_of = |id| match id {
            1 | 2 => Some(SideId::FIRST),
            3 => Some(right),
            _ => None,
        };
        let ids = || vec![1, 2, 3, 4];
        let first_only = |side| side == SideId::FIRST;
        assert_eq!(forwarded(ids(), side_of, |_| true), [1, 2, 3]);
        assert_eq!(forwarded(ids(), side_of, first_only), [1, 2]);
        assert_eq!(forwarded(ids(), side_of, |side| side == right), [3]);
        assert!(forwarded(ids(), side_of, |_| false).is_empty());
    }
}

#[cfg(test)]
mod player_led_tests {
    use super::*;

    /// DualSense patterns are non-contiguous; Switch/XInput is a run of low bits. Count is N.
    #[test]
    fn player_index_counts_lit_leds_for_both_conventions() {
        assert_eq!(player_index_from_bits(0x04), Some(0));
        assert_eq!(player_index_from_bits(0x0A), Some(1));
        assert_eq!(player_index_from_bits(0x15), Some(2));
        assert_eq!(player_index_from_bits(0x1B), Some(3));
        assert_eq!(player_index_from_bits(0x1F), Some(4));

        assert_eq!(player_index_from_bits(0x01), Some(0));
        assert_eq!(player_index_from_bits(0x03), Some(1));
        assert_eq!(player_index_from_bits(0x07), Some(2));
        assert_eq!(player_index_from_bits(0x0F), Some(3));
    }

    /// No lit LED is "no player", not player 0.
    #[test]
    fn no_lit_led_is_no_player() {
        assert_eq!(player_index_from_bits(0x00), None);
        assert_eq!(player_index_from_bits(0xE0), None);
    }

    #[test]
    fn high_bits_are_masked_off_before_counting() {
        assert_eq!(player_index_from_bits(0xFF), Some(4));
        assert_eq!(player_index_from_bits(0xE4), Some(0));
    }
}

#[cfg(test)]
mod battery_tests {
    use super::*;

    fn level(percent: u8) -> Option<PadBattery> {
        Some(PadBattery {
            percent,
            charging: false,
        })
    }

    /// Two controllers keep a battery each, read together on one clock. One that opens is read
    /// at once, and one that closes takes its battery with it.
    #[test]
    fn each_open_controller_has_its_own_battery_on_one_clock() {
        let t = Instant::now();
        let mut b = Batteries::default();
        assert!(b.due(&[1, 2], t), "never read");
        assert!(b.set(vec![(1, level(80)), (2, level(30))], t));
        assert_eq!((b.of(1), b.of(2)), (level(80), level(30)));
        assert!(
            !b.due(&[1, 2], t + Duration::from_secs(5)),
            "one clock for both"
        );
        assert!(b.due(&[1, 2], t + BATTERY_POLL));
        assert!(!b.set(vec![(1, level(80)), (2, level(30))], t + BATTERY_POLL));
        let later = t + BATTERY_POLL + Duration::from_secs(1);
        assert!(b.due(&[1, 2, 3], later), "a third opens");
        assert!(b.due(&[2], later), "the first closes");
        assert!(b.set(vec![(2, level(29))], later));
        assert_eq!((b.of(1), b.of(2)), (None, level(29)));
    }
}

#[cfg(test)]
mod ctl_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::mpsc::{channel, Sender};

    /// Runs `test` on a worker over a real SDL gamepad subsystem with no pad plugged in.
    /// SDL allows one context at a time, so the tests take turns; a box with no SDL skips.
    fn with_worker(test: impl FnOnce(&mut Worker, Sender<Ctl>, Receiver<Ctl>)) {
        static ONE_SDL: Mutex<()> = Mutex::new(());
        let _turn = ONE_SDL.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(subsystem) = sdl3::init().and_then(|sdl| sdl.gamepad()) else {
            eprintln!("no SDL gamepad subsystem on this box, test skipped");
            return;
        };
        let (menu_tx, _) = async_channel::unbounded();
        let (shortcut_tx, _) = async_channel::unbounded();
        let mut w = Worker::new(
            subsystem,
            Arc::default(),
            Arc::default(),
            menu_tx,
            shortcut_tx,
            true,
        );
        let (tx, rx) = channel();
        test(&mut w, tx, rx);
    }

    /// A closed queue still yields what it held, and only then ends the worker.
    #[test]
    fn a_closed_queue_applies_what_it_held_then_ends_the_worker() {
        with_worker(|w, tx, rx| {
            assert!(w.drain_ctl(&rx), "an empty queue keeps the worker");
            tx.send(Ctl::Rumble(SideId::FIRST, false)).unwrap();
            drop(tx);
            assert!(!w.drain_ctl(&rx));
            assert!(!w.prefs(SideId::FIRST).rumble);
        });
    }

    /// The pads hook hears the count when it is installed and again only when the count moves.
    #[test]
    fn the_pads_hook_hears_the_count_now_and_on_each_change() {
        with_worker(|w, tx, rx| {
            let heard = Arc::new(Mutex::new(Vec::new()));
            let into = heard.clone();
            let hook: PadsHook = Box::new(move |n| into.lock().unwrap().push(n));
            tx.send(Ctl::PadsHook(Some(hook))).unwrap();
            assert!(w.drain_ctl(&rx));
            assert_eq!(*heard.lock().unwrap(), [0], "the count at once");
            w.publish();
            assert_eq!(
                *heard.lock().unwrap(),
                [0],
                "an unchanged count is not news"
            );
            w.pads_out.lock().unwrap().push(PadInfo {
                name: "Pad".into(),
                key: "045e:0b12:pad".into(),
                forwarded: true,
                rumble: true,
                ..Default::default()
            });
            w.publish();
            assert_eq!(*heard.lock().unwrap(), [0, 0], "the pad that went");
            tx.send(Ctl::PadsHook(None)).unwrap();
            assert!(w.drain_ctl(&rx));
            assert_eq!(Arc::strong_count(&heard), 1, "the hook was dropped");
        });
    }

    /// A message that changes nothing must not stop the drain: the one behind it still lands.
    #[test]
    fn a_message_that_changes_nothing_does_not_stop_the_drain() {
        with_worker(|w, tx, rx| {
            for msg in [
                Ctl::Mask(SideId::FIRST, false),
                Ctl::Forwarding(SideId::FIRST, true),
                Ctl::SystemButtons(SideId::FIRST, true),
                Ctl::Feel(SideId::FIRST, Feel::pad(crate::menu_nav::MenuPulse::Move)),
                Ctl::Rumble(SideId::FIRST, false),
            ] {
                tx.send(msg).unwrap();
            }
            assert!(w.drain_ctl(&rx));
            assert!(!w.prefs(SideId::FIRST).rumble);
        });
    }

    #[test]
    fn settings_land_in_the_gates_and_the_worker() {
        with_worker(|w, tx, rx| {
            let shortcuts =
                crate::shortcuts::defaults(crate::shortcuts::Client::Desktop, true, "auto");
            for msg in [
                Ctl::Shortcuts(SideId::FIRST, shortcuts.bindings.clone()),
                Ctl::SystemButtons(SideId::FIRST, false),
                Ctl::MenuMode(SideId::FIRST, true),
                Ctl::RingNav(SideId::FIRST, true),
                Ctl::PadAudioPrefs(SideId::FIRST, 0xFF),
                Ctl::KindOverride(SideId::FIRST, GamepadPref::DualShock4),
            ] {
                tx.send(msg).unwrap();
            }
            assert!(w.drain_ctl(&rx));
            let g = w.gates(SideId::FIRST);
            assert!(g.ring_chord && g.menu_mode && g.ring_nav);
            assert!(!g.system_forward && !g.masked);
            let prefs = w.prefs(SideId::FIRST);
            assert_eq!(prefs.bindings, shortcuts.bindings);
            assert_eq!(prefs.pad_audio, 0x03, "only haptics and speaker survive");
            assert_eq!(prefs.kind, GamepadPref::DualShock4);
        });
    }

    /// A launch on a second side sets that side's controller settings and leaves the first
    /// side's as its own launch set them.
    #[test]
    fn a_second_sides_settings_leave_the_first_sides_alone() {
        with_worker(|w, tx, rx| {
            let mut window = Sides::new(2);
            let right = (window.open(crate::sides::Who::Keyboard)).expect("a second side");
            tx.send(Ctl::Sides(window)).unwrap();
            let volumes = BTreeMap::from([("054c:0ce6:DualSense".to_string(), 40)]);
            for (side, on, kind) in [
                (SideId::FIRST, true, GamepadPref::Auto),
                (right, false, GamepadPref::Xbox360),
            ] {
                tx.send(Ctl::Forwarding(side, on)).unwrap();
                tx.send(Ctl::SystemButtons(side, on)).unwrap();
                tx.send(Ctl::PadAudioPrefs(side, if on { 0x03 } else { 0 }))
                    .unwrap();
                let v = if on { volumes.clone() } else { BTreeMap::new() };
                tx.send(Ctl::PadSpeakerVolumes(side, v)).unwrap();
                tx.send(Ctl::Rumble(side, on)).unwrap();
                tx.send(Ctl::KindOverride(side, kind)).unwrap();
            }
            let set = crate::shortcuts::defaults(crate::shortcuts::Client::Desktop, true, "auto");
            tx.send(Ctl::Shortcuts(SideId::FIRST, set.bindings.clone()))
                .unwrap();
            tx.send(Ctl::Shortcuts(right, Vec::new())).unwrap();
            assert!(w.drain_ctl(&rx));
            let first = w.prefs(SideId::FIRST);
            assert!(first.forwarding && first.rumble);
            assert_eq!(first.kind, GamepadPref::Auto);
            assert_eq!((first.pad_audio, &first.speaker_volumes), (0x03, &volumes));
            assert_eq!(first.bindings, set.bindings);
            assert!(w.gates(SideId::FIRST).system_forward && w.gates(SideId::FIRST).ring_chord);
            let second = w.prefs(right);
            assert!(!second.forwarding && !second.rumble);
            assert_eq!(second.kind, GamepadPref::Xbox360);
            assert_eq!((second.pad_audio, second.speaker_volumes.len()), (0, 0));
            assert!(second.bindings.is_empty());
            assert!(!w.gates(right).system_forward && !w.gates(right).ring_chord);
        });
    }

    /// A console command on a controller that is not there changes nothing, stops nothing and
    /// never reaches the link hook.
    #[test]
    fn a_command_on_a_missing_controller_does_nothing() {
        with_worker(|w, tx, rx| {
            let calls = Arc::new(Mutex::new(0));
            let counted = calls.clone();
            let hook: LinkHook = Box::new(move |_, _| *counted.lock().unwrap() += 1);
            tx.send(Ctl::LinkHook(Some(hook))).unwrap();
            for cmd in [
                PadCmd::Step(2),
                PadCmd::Identify,
                PadCmd::Forget,
                PadCmd::TurnOff,
            ] {
                tx.send(Ctl::Pad(7, cmd)).unwrap();
            }
            tx.send(Ctl::Rumble(SideId::FIRST, false)).unwrap();
            assert!(w.drain_ctl(&rx));
            assert!(w.identifying.is_none() && !w.prefs(SideId::FIRST).rumble);
            assert_eq!(*calls.lock().unwrap(), 0);
        });
    }

    /// Detach with nothing attached still turns the Deck driver off.
    #[test]
    fn detach_turns_the_deck_driver_off() {
        with_worker(|w, tx, rx| {
            sdl3::hint::set("SDL_JOYSTICK_HIDAPI_STEAMDECK", "1");
            tx.send(Ctl::Detach(SideId::FIRST)).unwrap();
            assert!(w.drain_ctl(&rx));
            assert!(w.streams.is_empty());
            assert_eq!(
                sdl3::hint::get("SDL_JOYSTICK_HIDAPI_STEAMDECK").as_deref(),
                Some("0")
            );
        });
    }

    /// A side the window closed is forgotten once its stream ends, and a call naming it later
    /// brings it back neither with its menu mode nor at all.
    #[test]
    fn a_closed_side_stays_closed() {
        with_worker(|w, tx, rx| {
            let mut window = Sides::new(2);
            let right = (window.open(crate::sides::Who::Keyboard)).expect("a second side");
            tx.send(Ctl::Sides(window.clone())).unwrap();
            tx.send(Ctl::MenuMode(right, true)).unwrap();
            assert!(w.drain_ctl(&rx));
            assert!(w.gates(right).menu_mode);
            window.close(right);
            tx.send(Ctl::Sides(window)).unwrap();
            assert!(w.drain_ctl(&rx));
            // As the worker keeps a closed side while its stream runs.
            w.sides.push(Side {
                id: right,
                gates: Gates {
                    menu_mode: true,
                    ..Gates::default()
                },
                prefs: Prefs::unlaunched(),
                menu: Steer::default(),
            });
            tx.send(Ctl::Detach(right)).unwrap();
            assert!(w.drain_ctl(&rx));
            assert!(
                route::side(&w.sides, right).is_none(),
                "gone with its stream"
            );
            tx.send(Ctl::MenuMode(right, true)).unwrap();
            tx.send(Ctl::Mask(right, true)).unwrap();
            assert!(w.drain_ctl(&rx));
            assert!(route::side(&w.sides, right).is_none(), "named in vain");
            assert!(!w.gates(right).menu_mode && !w.gates(right).masked);
        });
    }
}
