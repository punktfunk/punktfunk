//! Steam Controller / Steam Deck HID contract, shared by UHID and the USB
//! gadget/usbip backends. Layout is `drivers/hid/hid-steam.c`
//! (`steam_do_deck_input_event` / `steam_do_deck_sensors_event`); see
//! `design/steam-controller-deck-support.md`.
//!
//! Three traps DualSense does not have:
//! - Input reports are unnumbered (raw 64 bytes, no report-id prefix).
//!   FEATURE get/set reports carry a leading `0x00` that `steam_recv_report`
//!   strips.
//! - `steam_do_deck_input_event` early-returns unless `gamepad_mode` is on
//!   (`!gamepad_mode && lizard_mode`). The backend enters gamepad mode; this
//!   module does not.
//! - `UHID_SET_REPORT` must be answered.
#![allow(dead_code)]

use super::steam_remap::Orientation;
use pf_driver_proto::gamepad::REPORT_PERIOD_US;
use punktfunk_core::input::{gamepad as gs, GamepadFrame};
use punktfunk_core::quic::RichInput;
use std::time::{Duration, Instant};

/// `hid-steam` matches VID/PID on `BUS_USB`; no usage-page probe.
pub const STEAM_VENDOR: u32 = 0x28DE;
/// Same PID on LCD and OLED Decks.
pub const STEAMDECK_PRODUCT: u32 = 0x1205;
/// Wired Steam Controller (`ID_CONTROLLER_STATE`, report id 1).
pub const STEAMCTRL_WIRED_PRODUCT: u32 = 0x1102;

/// Unnumbered 64-byte frame (report-id 0).
pub const STEAM_REPORT_LEN: usize = 64;

// Command IDs from `drivers/hid/hid-steam.c`.
pub const ID_CLEAR_DIGITAL_MAPPINGS: u8 = 0x81;
pub const ID_GET_ATTRIBUTES_VALUES: u8 = 0x83;
pub const ID_SET_SETTINGS_VALUES: u8 = 0x87;
pub const ID_LOAD_DEFAULT_SETTINGS: u8 = 0x8E;
pub const ID_GET_DEVICE_INFO: u8 = 0xA1;
pub const ID_GET_STRING_ATTRIBUTE: u8 = 0xAE;
pub const ATTRIB_STR_UNIT_SERIAL: u8 = 0x01;
/// Host rumble: `steam_haptic_rumble` `[0xEB, 9, …]`. Trackpad pulses use `0x8F`.
pub const ID_TRIGGER_RUMBLE_CMD: u8 = 0xEB;
pub const ID_TRIGGER_HAPTIC_PULSE: u8 = 0x8F;
/// A Deck's tick, click or tone on one trackpad (SDL `MsgTriggerHaptic`).
pub const ID_TRIGGER_HAPTIC_CMD: u8 = 0xEA;
pub const ID_TURN_OFF_CONTROLLER: u8 = 0x9F;
pub const ID_PLAY_AUDIO: u8 = 0xB6;
pub const ID_SET_AUDIO_MAPPING: u8 = 0xC1;
pub const ID_RESET_IMU: u8 = 0xCE;
/// `ID_SET_SETTINGS_VALUES` entries that pick what a trackpad does in the pad's own firmware.
pub const SETTING_LEFT_TRACKPAD_MODE: u8 = 7;
pub const SETTING_RIGHT_TRACKPAD_MODE: u8 = 8;
/// Trackpad mode: the firmware emulates nothing, the pad only reports.
pub const TRACKPAD_NONE: u16 = 7;
pub const ID_CONTROLLER_STATE: u8 = 0x01;
pub const ID_CONTROLLER_DECK_STATE: u8 = 0x09;
/// Deck state header length byte: 64, as a real Deck sends. SDL drops any other value.
pub const DECK_STATE_LEN: u8 = 64;

/// Controller is the dual-trackpad, report-id-1 identity on the same path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SteamModel {
    Deck,
    Controller,
}

impl SteamModel {
    pub fn product(self) -> u32 {
        match self {
            SteamModel::Deck => STEAMDECK_PRODUCT,
            SteamModel::Controller => STEAMCTRL_WIRED_PRODUCT,
        }
    }
}

/// Packed across report bytes 8..16 as bit `(byte-8)*8 + bit`. Bytes 12 and 15
/// carry no buttons (`steam_do_deck_input_event`).
pub mod btn {
    // byte 8
    pub const RT_FULL: u64 = 1 << 0; // BTN_TR2
    pub const LT_FULL: u64 = 1 << 1; // BTN_TL2
    pub const RB: u64 = 1 << 2; // BTN_TR
    pub const LB: u64 = 1 << 3; // BTN_TL
    pub const Y: u64 = 1 << 4;
    pub const B: u64 = 1 << 5;
    pub const X: u64 = 1 << 6;
    pub const A: u64 = 1 << 7;
    // byte 9
    pub const DPAD_UP: u64 = 1 << 8;
    pub const DPAD_RIGHT: u64 = 1 << 9;
    pub const DPAD_LEFT: u64 = 1 << 10;
    pub const DPAD_DOWN: u64 = 1 << 11;
    pub const VIEW: u64 = 1 << 12; // BTN_SELECT
    pub const STEAM: u64 = 1 << 13; // BTN_MODE
    pub const MENU: u64 = 1 << 14; // BTN_START
    pub const L5: u64 = 1 << 15; // BTN_GRIPL2 (bottom left)
                                 // byte 10
    pub const R5: u64 = 1 << 16; // BTN_GRIPR2 (bottom right)
    pub const LPAD_CLICK: u64 = 1 << 17; // BTN_THUMB
    pub const RPAD_CLICK: u64 = 1 << 18; // BTN_THUMB2
    pub const LPAD_TOUCH: u64 = 1 << 19; // gates ABS_HAT0
    pub const RPAD_TOUCH: u64 = 1 << 20; // gates ABS_HAT1
    pub const L3: u64 = 1 << 22; // BTN_THUMBL
    /// 2015 pad only: the left pad and the joystick are both in use, so their shared words
    /// alternate between reports ([`super::serialize_sc_state`]).
    pub const LPAD_AND_JOY: u64 = 1 << 23;
    // byte 11
    pub const R3: u64 = 1 << 26; // BTN_THUMBR
                                 // byte 13
    pub const L4: u64 = 1 << 41; // BTN_GRIPL (top left)
    pub const R4: u64 = 1 << 42; // BTN_GRIPR (top right)
    pub const LJOY_TOUCH: u64 = 1 << 46;
    pub const RJOY_TOUCH: u64 = 1 << 47;
    // byte 14
    pub const QAM: u64 = 1 << 50; // BTN_BASE
    /// Held ~450 ms with no hidraw client toggles `gamepad_mode` (byte 9 bit 6; hid-steam
    /// 6.12 to 7.4).
    pub const STEAM_MENU_RIGHT: u64 = MENU;
}

/// Controls of any Steam pad, in a Deck's terms. Analog fields are the raw LE values the kernel
/// reads; it then negates Y (`ABS_Y = -raw`). [`serialize_deck_state`] is a memcpy of these.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SteamState {
    /// Report bytes 8..16.
    pub buttons: u64,
    /// Report 48/50/52/54. Kernel negates Y.
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    /// Report 44/46 → ABS_HAT2Y/X.
    pub lt: u16,
    pub rt: u16,
    /// Report 16/18/20/22, centre 0. Kernel surfaces these only while `*PAD_TOUCH` is set.
    pub lpad_x: i16,
    pub lpad_y: i16,
    pub rpad_x: i16,
    pub rpad_y: i16,
    pub lpad_pressure: u16,
    pub rpad_pressure: u16,
    /// `[X, Y, Z]`. Kernel maps to ABS_X/Z/Y + ABS_RX/RZ/RY (Z/RZ negated)
    /// on the sensors evdev.
    pub accel: [i16; 3],
    pub gyro: [i16; 3],
    /// What the pad's firmware makes of the two above. Steam reads it for its gyro modes.
    pub orientation: Orientation,
    /// Trackpad clicks from [`apply_rich`]. Kept out of `buttons` because
    /// the manager rebuilds `buttons` from the gamepad frame every tick.
    /// [`Self::pressed`] ORs them with `from_gamepad`'s `RPAD_CLICK`
    /// so each source releases independently.
    pub lpad_click: bool,
    pub rpad_click: bool,
}

impl SteamState {
    /// Still pad: 1 g up, not free-fall zeros. Routed through
    /// [`super::steam_remap::motion_wire_to_deck`] so 1 g has one definition
    /// ([`gs::MOTION_NEUTRAL_ACCEL`]).
    pub fn neutral() -> SteamState {
        let (_, accel) = super::steam_remap::motion_wire_to_deck([0; 3], gs::MOTION_NEUTRAL_ACCEL);
        SteamState {
            accel,
            ..SteamState::default()
        }
    }

    /// Every bit a report carries: `buttons` and the rich plane's trackpad clicks.
    pub fn pressed(&self) -> u64 {
        let click = |down: bool, m: u64| if down { m } else { 0 };
        self.buttons
            | click(self.lpad_click, btn::LPAD_CLICK)
            | click(self.rpad_click, btn::RPAD_CLICK)
    }

    /// Zero gyro only (gravity stays). `true` if anything changed —
    /// `PadState::neutralize_gyro`.
    pub fn neutralize_gyro(&mut self) -> bool {
        let changed = self.gyro != [0; 3];
        self.gyro = [0; 3];
        changed
    }

    /// Drop trackpad + motion. A pad that took this slot inside the replug
    /// grace must not inherit the last finger or rotation (`PadState::clear_rich`).
    pub fn clear_rich(&mut self) {
        *self = SteamState {
            buttons: self.buttons & !(btn::LPAD_TOUCH | btn::RPAD_TOUCH),
            lx: self.lx,
            ly: self.ly,
            rx: self.rx,
            ry: self.ry,
            lt: self.lt,
            rt: self.rt,
            ..SteamState::neutral()
        };
    }

    pub fn press(&mut self, mask: u64, down: bool) {
        if down {
            self.buttons |= mask;
        } else {
            self.buttons &= !mask;
        }
    }

    /// XInput frame → Deck. Sticks pass through (kernel negates Y). Triggers
    /// scale u8 → u16 via [`trigger_u16`] and set the full-pull bit past [`FULL_PULL`].
    /// Trackpad and motion arrive via [`apply_rich`].
    pub fn from_gamepad(
        buttons: u32,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u8,
        rt: u8,
    ) -> SteamState {
        let on = |bit: u32| buttons & bit != 0;
        let mut s = SteamState {
            lx,
            ly,
            rx,
            ry,
            lt: trigger_u16(lt),
            rt: trigger_u16(rt),
            ..SteamState::neutral()
        };
        let mut b = deck_low_buttons(buttons, lt, rt);
        let set = |b: &mut u64, on: bool, m: u64| {
            if on {
                *b |= m;
            }
        };
        set(&mut b, on(gs::BTN_LS_CLICK), btn::L3);
        set(&mut b, on(gs::BTN_RS_CLICK), btn::R3);
        // DualSense touchpad-click → Deck right-pad click (same pad apply_rich uses).
        set(&mut b, on(gs::BTN_TOUCHPAD), btn::RPAD_CLICK);
        // PADDLE1/2/3/4 = R4/L4/R5/L5 (`input::gamepad`); MISC1 = QAM.
        set(&mut b, on(gs::BTN_PADDLE1), btn::R4);
        set(&mut b, on(gs::BTN_PADDLE2), btn::L4);
        set(&mut b, on(gs::BTN_PADDLE3), btn::R5);
        set(&mut b, on(gs::BTN_PADDLE4), btn::L5);
        set(&mut b, on(gs::BTN_MISC1), btn::QAM);
        set(&mut b, on(gs::BTN_LS_TOUCH), btn::LJOY_TOUCH);
        set(&mut b, on(gs::BTN_RS_TOUCH), btn::RJOY_TOUCH);
        s.buttons = b;
        s
    }

    /// Fold a Deck button/stick frame over `prev`. Trackpads with their pressure, motion and pad
    /// clicks arrive on the rich plane and survive it. Clicks are their own fields, not `buttons`:
    /// the serializer ORs them with the frame's `RPAD_CLICK`, so keeping them cannot strand wire
    /// BTN_TOUCHPAD.
    pub fn merge_frame(prev: &SteamState, f: &GamepadFrame) -> SteamState {
        let mut s = SteamState::from_gamepad(
            f.buttons,
            f.ls_x,
            f.ls_y,
            f.rs_x,
            f.rs_y,
            f.left_trigger,
            f.right_trigger,
        );
        s.rpad_x = prev.rpad_x;
        s.rpad_y = prev.rpad_y;
        s.lpad_x = prev.lpad_x;
        s.lpad_y = prev.lpad_y;
        s.lpad_pressure = prev.lpad_pressure;
        s.rpad_pressure = prev.rpad_pressure;
        s.gyro = prev.gyro;
        s.accel = prev.accel;
        s.orientation = prev.orientation;
        s.buttons |= prev.buttons & (btn::RPAD_TOUCH | btn::LPAD_TOUCH);
        s.lpad_click = prev.lpad_click;
        s.rpad_click = prev.rpad_click;
        s
    }

    /// One rich event. [`RichInput::Touchpad`] is the right pad (DualSense
    /// analogue); left pad is [`RichInput::TouchpadEx`]. Wire Y is screen
    /// convention (+down); Deck raw is stick convention (+up, centre origin)
    /// so Y is negated here. Leaving it through inverts both trackpads.
    /// Pressure is the pad's raw force reading: Steam makes a Deck pad click from it.
    /// `now` is when a motion sample arrived: the orientation turns by the time between two.
    pub fn apply_rich(&mut self, rich: RichInput, now: Instant) {
        /// Screen +down → Deck +up. Saturating: `-32768` has no i16 negation.
        fn flip_y(y: i16) -> i16 {
            (y as i32).saturating_neg().clamp(-32768, 32767) as i16
        }
        match rich {
            RichInput::Touchpad { active, x, y, .. } => {
                self.press(btn::RPAD_TOUCH, active);
                // Wire 0..=65535 (centre 32768, +y down) → centred s16 (+y up).
                self.rpad_x = ((x as i32) - 32768) as i16;
                self.rpad_y = (32768 - (y as i32)).min(32767) as i16;
            }
            RichInput::Motion { gyro, accel, .. } => {
                // Wire is DualSense units and axes; the pad's raw IMU has its own.
                (self.gyro, self.accel) = super::steam_remap::motion_wire_to_deck(gyro, accel);
                self.orientation.turn(self.gyro, self.accel, now);
            }
            RichInput::TouchpadEx {
                surface,
                touch,
                click,
                x,
                y,
                pressure,
                ..
            } => {
                // surface 1 = left pad; 0 (single) and 2 = right. Y flipped to +up.
                if surface == 1 {
                    self.press(btn::LPAD_TOUCH, touch);
                    // Click stays out of `buttons`: `handle()` rebuilds that mask every frame.
                    self.lpad_click = click;
                    self.lpad_x = x;
                    self.lpad_y = flip_y(y);
                    self.lpad_pressure = pressure;
                } else {
                    self.press(btn::RPAD_TOUCH, touch);
                    self.rpad_click = click;
                    self.rpad_x = x;
                    self.rpad_y = flip_y(y);
                    self.rpad_pressure = pressure;
                }
            }
            // A raw report is never typed state: [`ScState`] mirrors it, the Deck has none. Neither
            // pad's state report carries a battery or a jack.
            RichInput::HidReport { .. } | RichInput::PadStatus { .. } => {}
        }
    }
}

/// `ID_CONTROLLER_DECK_STATE` into the unnumbered 64-byte frame
/// `steam_do_deck_input_event` parses. `data[0]=0x01` is a message type, not
/// a HID report id.
pub fn serialize_deck_state(r: &mut [u8; STEAM_REPORT_LEN], st: &SteamState, seq: u32) {
    r.fill(0);
    r[0] = 0x01;
    r[1] = 0x00;
    r[2] = ID_CONTROLLER_DECK_STATE;
    // SDL drops a Deck frame whose length byte is not 64; the kernel ignores it.
    r[3] = DECK_STATE_LEN;
    r[4..8].copy_from_slice(&seq.to_le_bytes());
    let buttons = st.pressed();
    r[8..16].copy_from_slice(&buttons.to_le_bytes()); // bytes 12 and 15 stay 0
    r[16..18].copy_from_slice(&st.lpad_x.to_le_bytes());
    r[18..20].copy_from_slice(&st.lpad_y.to_le_bytes());
    r[20..22].copy_from_slice(&st.rpad_x.to_le_bytes());
    r[22..24].copy_from_slice(&st.rpad_y.to_le_bytes());
    r[24..26].copy_from_slice(&st.accel[0].to_le_bytes()); // accel X → IMU ABS_X
    r[26..28].copy_from_slice(&st.accel[1].to_le_bytes()); // accel Y → IMU ABS_Z (kernel negates)
    r[28..30].copy_from_slice(&st.accel[2].to_le_bytes()); // accel Z → IMU ABS_Y
    r[30..32].copy_from_slice(&st.gyro[0].to_le_bytes()); //  gyro X  → IMU ABS_RX
    r[32..34].copy_from_slice(&st.gyro[1].to_le_bytes()); //  gyro Y  → IMU ABS_RZ (kernel negates)
    r[34..36].copy_from_slice(&st.gyro[2].to_le_bytes()); //  gyro Z  → IMU ABS_RY
    r[36..44].copy_from_slice(&st.orientation.to_le_bytes()); // hidraw only: Steam reads it
    r[44..46].copy_from_slice(&st.lt.to_le_bytes()); // left trigger  → ABS_HAT2Y
    r[46..48].copy_from_slice(&st.rt.to_le_bytes()); // right trigger → ABS_HAT2X
    r[48..50].copy_from_slice(&st.lx.to_le_bytes()); // left joystick X  → ABS_X
    r[50..52].copy_from_slice(&st.ly.to_le_bytes()); // left joystick Y  → ABS_Y (kernel negates)
    r[52..54].copy_from_slice(&st.rx.to_le_bytes()); // right joystick X → ABS_RX
    r[54..56].copy_from_slice(&st.ry.to_le_bytes()); // right joystick Y → ABS_RY (kernel negates)
    r[56..58].copy_from_slice(&st.lpad_pressure.to_le_bytes());
    r[58..60].copy_from_slice(&st.rpad_pressure.to_le_bytes());
    // 60/62: how firmly each stick is touched. The wire has only the bit.
    for (o, m) in [(60, btn::LJOY_TOUCH), (62, btn::RJOY_TOUCH)] {
        if buttons & m != 0 {
            r[o..o + 2].copy_from_slice(&STICK_TOUCH.to_le_bytes());
        }
    }
}

/// Touch strength of a stick under a thumb: a physical Deck's reads 1900 to 3100, and about 0
/// with none.
const STICK_TOUCH: i16 = 3000;

/// How often a physical Deck sends a report, changed or not.
pub const DECK_REPORT_PERIOD: Duration = Duration::from_micros(REPORT_PERIOD_US);

/// `st` as an `ID_CONTROLLER_DECK_STATE` frame, for a transport whose report stream writes the
/// frame number.
pub fn deck_report(st: &SteamState) -> [u8; STEAM_REPORT_LEN] {
    let mut r = [0u8; STEAM_REPORT_LEN];
    serialize_deck_state(&mut r, st, 0);
    r
}

/// Trigger travel that sets the full-pull bit: 90 %, a physical Deck's
/// `SETTING_TRIGGER_THRESHOLD_PERCENT`.
const FULL_PULL: u8 = 230;

/// Wire buttons → the Deck bits the classic Steam Controller shares with it: face, shoulders,
/// full-pull triggers, View / Menu / Steam and the d-pad. Each model ORs its own tail on top.
/// [`FULL_PULL`] is where a trigger counts as pulled.
fn deck_low_buttons(buttons: u32, lt: u8, rt: u8) -> u64 {
    let on = |bit: u32| buttons & bit != 0;
    [
        (on(gs::BTN_A), btn::A),
        (on(gs::BTN_B), btn::B),
        (on(gs::BTN_X), btn::X),
        (on(gs::BTN_Y), btn::Y),
        (on(gs::BTN_LB), btn::LB),
        (on(gs::BTN_RB), btn::RB),
        (lt >= FULL_PULL, btn::LT_FULL),
        (rt >= FULL_PULL, btn::RT_FULL),
        (on(gs::BTN_BACK), btn::VIEW),
        (on(gs::BTN_START), btn::MENU),
        (on(gs::BTN_GUIDE), btn::STEAM),
        (on(gs::BTN_DPAD_UP), btn::DPAD_UP),
        (on(gs::BTN_DPAD_DOWN), btn::DPAD_DOWN),
        (on(gs::BTN_DPAD_LEFT), btn::DPAD_LEFT),
        (on(gs::BTN_DPAD_RIGHT), btn::DPAD_RIGHT),
    ]
    .into_iter()
    .filter(|&(down, _)| down)
    .fold(0, |b, (_, m)| b | m)
}

/// Classic Steam Controller mapping. Low 16 button bits match the Deck;
/// the SC tail (`steam_do_input_event`):
/// - `9.7`/`10.0` = the two grips (Deck L5/R5). Wire `BTN_PADDLE2`/`BTN_PADDLE1`
///   land here; fold PADDLE3/4 via [`super::steam_remap`] first.
/// - `10.2` = right-pad click (no right stick): `BTN_RS_CLICK` and DualSense
///   `BTN_TOUCHPAD`.
/// - `10.6` = joystick click = `BTN_LS_CLICK` (Deck L3). No QAM slot.
///
/// Right stick drives `rpad_x/y` + `10.4` while deflected.
pub fn sc_from_gamepad(
    buttons: u32,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
    lt: u8,
    rt: u8,
) -> SteamState {
    let on = |bit: u32| buttons & bit != 0;
    let mut s = SteamState {
        lx,
        ly,
        rx: 0,
        ry: 0,
        lt: trigger_u16(lt),
        rt: trigger_u16(rt),
        rpad_x: rx,
        rpad_y: ry,
        ..SteamState::neutral()
    };
    let mut b = deck_low_buttons(buttons, lt, rt);
    let set = |b: &mut u64, on: bool, m: u64| {
        if on {
            *b |= m;
        }
    };
    // Grips at Deck L5/R5 (9.7 / 10.0): wire L4/R4 (PADDLE2/PADDLE1).
    set(&mut b, on(gs::BTN_PADDLE2), btn::L5);
    set(&mut b, on(gs::BTN_PADDLE1), btn::R5);
    // 10.6 = joystick click (Deck L3); 10.2 = right-pad click.
    set(&mut b, on(gs::BTN_LS_CLICK), btn::L3);
    set(
        &mut b,
        on(gs::BTN_RS_CLICK) || on(gs::BTN_TOUCHPAD),
        btn::RPAD_CLICK,
    );
    // 10.4 while the stick is deflected (coords are live then).
    set(&mut b, rx != 0 || ry != 0, btn::RPAD_TOUCH);
    s.buttons = b;
    s
}

/// Fold a typed frame into a Steam Controller's typed state. PADDLE1/2 map natively in
/// [`sc_from_gamepad`]; 3/4 fold through `paddles`, masked so they cannot double-fire the same
/// grips. Left-pad contact, motion and pad clicks from the rich plane survive. The right pad is
/// the wire right stick, a rich contact winning only while the stick is centered.
pub fn sc_merge_frame(
    prev: &SteamState,
    f: &GamepadFrame,
    paddles: super::steam_remap::PaddleFallback,
) -> SteamState {
    let native = f.buttons & (gs::BTN_PADDLE1 | gs::BTN_PADDLE2);
    let folded =
        super::steam_remap::fold_paddles(f.buttons & !(gs::BTN_PADDLE1 | gs::BTN_PADDLE2), paddles);
    let mut s = sc_from_gamepad(
        folded | native,
        f.ls_x,
        f.ls_y,
        f.rs_x,
        f.rs_y,
        f.left_trigger,
        f.right_trigger,
    );
    s.lpad_x = prev.lpad_x;
    s.lpad_y = prev.lpad_y;
    s.gyro = prev.gyro;
    s.accel = prev.accel;
    s.orientation = prev.orientation;
    s.buttons |= prev.buttons & btn::LPAD_TOUCH;
    s.lpad_click = prev.lpad_click;
    if f.rs_x == 0 && f.rs_y == 0 {
        s.rpad_x = prev.rpad_x;
        s.rpad_y = prev.rpad_y;
        s.buttons |= prev.buttons & btn::RPAD_TOUCH;
        s.rpad_click = prev.rpad_click;
    }
    s
}

/// `ID_CONTROLLER_STATE` into the unnumbered 64-byte frame
/// `steam_do_input_event` parses (SDL `ValveControllerStatePacket_t`). 24-bit buttons at
/// 8..11, **u8** triggers at 11/12 and again in 15 bits at 24/26 as a wired pad sends them,
/// right pad at 20..24, accel, gyro and orientation at 28..48. Kernel negates both Y axes.
///
/// The joystick and the left pad share 16..20: `10.3` says the words are the pad's. With both in
/// use `10.7` is set and the reports alternate, so a reader keeps each one's last place. The
/// left pad's place is also at 58..62, never shared.
pub fn serialize_sc_state(r: &mut [u8; STEAM_REPORT_LEN], st: &SteamState, seq: u32) {
    r.fill(0);
    r[0] = 0x01;
    r[1] = 0x00;
    r[2] = ID_CONTROLLER_STATE;
    r[3] = 0x3C;
    r[4..8].copy_from_slice(&seq.to_le_bytes());
    let mut buttons = st.pressed();
    if buttons & btn::LPAD_TOUCH != 0 && (st.lx, st.ly) != (0, 0) {
        buttons |= btn::LPAD_AND_JOY;
        if seq % 2 == 1 {
            buttons &= !btn::LPAD_TOUCH;
        }
    }
    r[8] = (buttons & 0xFF) as u8;
    r[9] = ((buttons >> 8) & 0xFF) as u8;
    r[10] = ((buttons >> 16) & 0xFF) as u8;
    r[11] = (st.lt >> 7).min(255) as u8; // u8; Deck uses u16 at 44/46
    r[12] = (st.rt >> 7).min(255) as u8;
    // 16..20: left pad if `10.3`, else joystick.
    let (x, y) = if buttons & btn::LPAD_TOUCH != 0 {
        (st.lpad_x, st.lpad_y)
    } else {
        (st.lx, st.ly)
    };
    r[16..18].copy_from_slice(&x.to_le_bytes());
    r[18..20].copy_from_slice(&y.to_le_bytes());
    r[20..22].copy_from_slice(&st.rpad_x.to_le_bytes());
    r[22..24].copy_from_slice(&st.rpad_y.to_le_bytes());
    r[24..26].copy_from_slice(&st.lt.to_le_bytes());
    r[26..28].copy_from_slice(&st.rt.to_le_bytes());
    // IMU: Steam reads it raw; `hid-steam` maps it only where it gives the pad a sensors evdev.
    // SDL and `hid-steam` both read this pad's gyro Y with the opposite sign to a Deck's.
    r[28..30].copy_from_slice(&st.accel[0].to_le_bytes());
    r[30..32].copy_from_slice(&st.accel[1].to_le_bytes());
    r[32..34].copy_from_slice(&st.accel[2].to_le_bytes());
    r[34..36].copy_from_slice(&st.gyro[0].to_le_bytes());
    r[36..38].copy_from_slice(&st.gyro[1].saturating_neg().to_le_bytes());
    r[38..40].copy_from_slice(&st.gyro[2].to_le_bytes());
    r[40..48].copy_from_slice(&st.orientation.to_le_bytes());
    r[58..60].copy_from_slice(&st.lpad_x.to_le_bytes());
    r[60..62].copy_from_slice(&st.lpad_y.to_le_bytes());
}

/// How long a mirrored pad's client may say nothing before the pad reads neutral. A live
/// client refreshes the typed state every 100 ms, whatever the pad itself is doing.
pub const RAW_STALE: Duration = Duration::from_millis(500);

/// A classic Steam Controller's state. A client that captured the physical pad sends its
/// reports ([`RichInput::HidReport`]) and the host mirrors them as-is; a client that sends none
/// drives the typed fields. Mirroring is sticky: typed frames ride alongside the raw feed.
#[derive(Clone, Copy)]
pub struct ScState {
    pub typed: SteamState,
    /// The pad's last state report; `None` until the first.
    raw: Option<[u8; STEAM_REPORT_LEN]>,
    /// When the client last sent anything for this pad: a report, a typed frame or an
    /// unchanged refresh ([`Self::hear`]).
    heard: Option<Instant>,
}

impl ScState {
    pub fn neutral() -> ScState {
        ScState {
            typed: SteamState::neutral(),
            raw: None,
            heard: None,
        }
    }

    /// Whether the physical pad's own reports drive this state.
    pub fn mirrors(&self) -> bool {
        self.raw.is_some()
    }

    /// A typed frame arrived: the fallback state, and proof the client is alive.
    pub fn typed_frame(&mut self, typed: SteamState, now: Instant) {
        self.typed = typed;
        self.heard = Some(now);
    }

    /// The client refreshed this pad and the state did not change: proof of life, nothing else.
    pub fn hear(&mut self, now: Instant) {
        self.heard = Some(now);
    }

    /// A raw state report becomes the state; every other rich event feeds the typed fields.
    /// A dongle pad's status frames are dropped: this pad is a wired one, with no battery.
    pub fn apply_rich(&mut self, rich: RichInput, now: Instant) {
        match rich {
            RichInput::HidReport { len, data, .. } => {
                let len = (len as usize).min(STEAM_REPORT_LEN);
                if data[..len].starts_with(&[0x01, 0x00, ID_CONTROLLER_STATE]) {
                    let mut raw = [0; STEAM_REPORT_LEN];
                    raw[..len].copy_from_slice(&data[..len]);
                    self.raw = Some(raw);
                    self.heard = Some(now);
                }
            }
            typed => self.typed.apply_rich(typed, now),
        }
    }

    /// The frame to present. A mirrored pad's own report, as long as its client was heard
    /// within [`RAW_STALE`]: a pad at rest may send nothing, a stalled client must not hold a
    /// stick. Otherwise the typed state, neutral for a mirrored pad, under the next `seq`.
    pub fn report(&self, seq: &mut u32, now: Instant) -> [u8; STEAM_REPORT_LEN] {
        let alive = self
            .heard
            .is_some_and(|at| now.duration_since(at) < RAW_STALE);
        let typed = match self.raw {
            Some(raw) if alive => return raw,
            Some(_) => SteamState::neutral(),
            None => self.typed,
        };
        *seq = seq.wrapping_add(1);
        let mut r = [0u8; STEAM_REPORT_LEN];
        serialize_sc_state(&mut r, &typed, *seq);
        r
    }

    /// A different pad took the slot: its reports, or its typed plane, start clean.
    pub fn clear_rich(&mut self) {
        self.raw = None;
        self.typed.clear_rich();
    }
}

/// Whether a feature SET from the host's stack goes on to the physical Steam Controller:
/// settings, haptics, the jingles, power-off and the IMU reset. Everything else stays on the
/// virtual pad: lizard mode is the client's to hold, and calibration, pairing and firmware
/// commands need replies the host cannot relay.
pub fn sc_forwards_to_pad(cmd: u8) -> bool {
    matches!(
        cmd,
        ID_SET_SETTINGS_VALUES
            | ID_TRIGGER_HAPTIC_PULSE
            | ID_TURN_OFF_CONTROLLER
            | ID_PLAY_AUDIO
            | ID_SET_AUDIO_MAPPING
            | ID_RESET_IMU
    )
}

/// Keep the firmware's trackpad mouse off in a settings write, `[cmd, len, (setting, u16)…]`.
/// A host app that closes the pad writes the mouse mode back, which would move the client's
/// pointer.
pub fn sc_hold_trackpads(set: &mut [u8]) {
    if set.first() != Some(&ID_SET_SETTINGS_VALUES) {
        return;
    }
    let end = set.len().min(2 + set.get(1).copied().unwrap_or(0) as usize);
    for entry in set[2.min(end)..end].chunks_exact_mut(3) {
        if matches!(
            entry[0],
            SETTING_LEFT_TRACKPAD_MODE | SETTING_RIGHT_TRACKPAD_MODE
        ) {
            entry[1..].copy_from_slice(&TRACKPAD_NONE.to_le_bytes());
        }
    }
}

/// Wire u8 `0..=255` → Deck u16 `0..=32767`. Full pull reaches the declared max; `v * 128`
/// would stop at 32640. Inverse `>> 7` round-trips: `32767 >> 7 == 255`.
pub(crate) const fn trigger_u16(v: u8) -> u16 {
    ((v as u32 * 32767) / 255) as u16
}

/// What the host's stack wrote to a virtual pad since the last service pass.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct SteamFeedback {
    /// `(low, high)` = left/strong, right/weak, for the 0xCA plane. Deck `0xEB` only.
    pub rumble: Option<(u16, u16)>,
    /// Feature SETs for the physical pad, report id first: a classic Steam Controller's
    /// ([`sc_forwards_to_pad`]), or a Deck's trackpad haptics. Only the pad can play them.
    pub raw: Vec<Vec<u8>>,
}

impl SteamFeedback {
    /// Newest wins past 32: these are level-styled commands or one-shot pulses.
    fn push_raw(&mut self, frame: Vec<u8>) {
        if self.raw.len() >= 32 {
            self.raw.remove(0);
        }
        self.raw.push(frame);
    }

    /// Fold a later service pass in: its rumble level wins, its frames queue behind.
    pub fn merge(&mut self, later: SteamFeedback) {
        if later.rumble.is_some() {
            self.rumble = later.rumble;
        }
        for frame in later.raw {
            self.push_raw(frame);
        }
    }

    /// Queue a classic Steam Controller's feature SET (`[cmd, len, payload…]`) for the physical
    /// pad, if it is one that goes there, cut to its payload: the wire carries 64 bytes, id
    /// included.
    pub fn forward_sc_set(&mut self, set: &[u8]) {
        let Some(&cmd) = set.first() else { return };
        if !sc_forwards_to_pad(cmd) {
            tracing::debug!(
                cmd = format_args!("{cmd:#04x}"),
                "steam controller feature write kept on the virtual pad"
            );
            return;
        }
        let set = &set[..set.len().min(2 + usize::from(*set.get(1).unwrap_or(&0)))];
        let mut framed = Vec::with_capacity(set.len() + 1);
        framed.push(0);
        framed.extend_from_slice(set);
        sc_hold_trackpads(&mut framed[1..]);
        self.push_raw(framed);
    }
}

/// [`SteamFeedback::raw`] frames as feature reports for pad `pad`'s client.
pub fn feature_reports(pad: u8, raw: Vec<Vec<u8>>) -> Vec<punktfunk_core::quic::HidOutput> {
    raw.into_iter()
        .map(|data| punktfunk_core::quic::HidOutput::HidRaw {
            pad,
            kind: punktfunk_core::quic::HID_RAW_FEATURE,
            data,
        })
        .collect()
}

/// A Deck's FEATURE `SET_REPORT` `[0x00, cmd, len, …]`. `0xEB` (`steam_haptic_rumble`) is
/// `[…, 0, intensity(2), left_speed(2), right_speed(2), gains(2)]`, surfaced as `(low, high)` on
/// the 0xCA plane. Trackpad haptics (`0x8F`, `0xEA`) go to the client's Deck whole, cut to
/// their length. Every other command stays on the virtual pad.
pub fn parse_steam_output(data: &[u8]) -> SteamFeedback {
    let mut fb = SteamFeedback::default();
    match data {
        [_, ID_TRIGGER_RUMBLE_CMD, ..] if data.len() >= 10 => {
            let le = |o: usize| u16::from_le_bytes([data[o], data[o + 1]]);
            fb.rumble = Some((le(6), le(8))); // left_speed → low, right_speed → high
        }
        [_, ID_TRIGGER_HAPTIC_PULSE | ID_TRIGGER_HAPTIC_CMD, len, ..] => {
            let end = data.len().min(3 + usize::from(*len));
            fb.push_raw(data[..end].to_vec());
        }
        [_, cmd, ..] => tracing::debug!(
            cmd = format_args!("{cmd:#04x}"),
            len = data.len(),
            "steam pad feature write not forwarded"
        ),
        _ => {}
    }
    fb
}

// Captured 3-interface Deck descriptors, so Steam Input promotes a real-USB one (gadget, usbip).
// Controller is interface 2 — Steam's driver filters on that number. A UHID pad is that
// interface alone (`Interface: -1`) and is never promoted.

/// Interface 0, EP 0x81 (captured mouse).
#[rustfmt::skip]
pub const RDESC_DECK_MOUSE: &[u8] = &[
    0x05,0x01,0x09,0x02,0xa1,0x01,0x09,0x01,0xa1,0x00,0x05,0x09,0x19,0x01,0x29,0x02,
    0x15,0x00,0x25,0x01,0x75,0x01,0x95,0x02,0x81,0x02,0x75,0x06,0x95,0x01,0x81,0x01,
    0x05,0x01,0x09,0x30,0x09,0x31,0x15,0x81,0x25,0x7f,0x75,0x08,0x95,0x02,0x81,0x06,
    0x95,0x01,0x09,0x38,0x81,0x06,0x05,0x0c,0x0a,0x38,0x02,0x95,0x01,0x81,0x06,0xc0,0xc0];
/// Interface 1, EP 0x82 (captured boot keyboard).
#[rustfmt::skip]
pub const RDESC_DECK_KBD: &[u8] = &[
    0x05,0x01,0x09,0x06,0xa1,0x01,0x05,0x07,0x19,0xe0,0x29,0xe7,0x15,0x00,0x25,0x01,
    0x75,0x01,0x95,0x08,0x81,0x02,0x81,0x01,0x19,0x00,0x29,0x65,0x15,0x00,0x25,0x65,
    0x75,0x08,0x95,0x06,0x81,0x00,0xc0];
/// Interface 2, EP 0x83 (Usage Page `0xFFFF`, `bCountryCode 33`). Steam filters on this interface.
pub const RDESC_DECK_CTRL: &[u8] = &pf_driver_proto::deck::RDESC;

/// Unit serial of virtual Deck `index`, the one the Windows driver reports too. `FVPF` marks it
/// virtual, apart from a real Deck's `FVZZ`; Steam rejects a `PF`-leading serial.
pub fn deck_serial(index: u8) -> String {
    pf_driver_proto::gamepad::pad_serial(pf_driver_proto::gamepad::DEVTYPE_STEAMDECK, index)
}

/// Header only (controls released), as the Windows driver serves it. Real-USB transports
/// stream this until the first [`serialize_deck_state`].
pub fn neutral_deck_report() -> [u8; STEAM_REPORT_LEN] {
    pf_driver_proto::deck::NEUTRAL_REPORT
}

/// The Deck's GET_FEATURE answers, shared with the Windows driver. Serving the real `0x83` blob
/// stops Steam re-probing (gamepad-evdev churn). Raw 64-byte EP0 payload: command id first, no
/// report-id prefix. A UHID reply puts the id the kernel strips before it.
pub use pf_driver_proto::deck::feature_reply;

/// Controller interface of a wired Steam Controller (interface 2 of `28DE:1102`, mouse and
/// keyboard on 0 and 1 as on the Deck). The Windows driver serves the same bytes.
pub const RDESC_SC_CTRL: &[u8] = &pf_driver_proto::deck::SC_RDESC;

/// Unit serial of virtual Steam Controller `index`, the one the Windows driver reports too.
pub fn sc_serial(index: u8) -> String {
    pf_driver_proto::gamepad::pad_serial(pf_driver_proto::gamepad::DEVTYPE_STEAMCONTROLLER, index)
}

/// A Steam Controller at rest, as real-USB transports stream it before the first state.
pub fn neutral_sc_report() -> [u8; STEAM_REPORT_LEN] {
    let mut r = [0u8; STEAM_REPORT_LEN];
    serialize_sc_state(&mut r, &SteamState::neutral(), 0);
    r
}

/// A Steam Controller's GET_FEATURE answers, shared with the Windows driver.
pub use pf_driver_proto::deck::{sc_feature_reply, sc_mirror_reply};

#[cfg(test)]
mod tests {
    use super::*;

    /// Offsets match `steam_do_deck_input_event`; buttons pack into 8..16
    /// (12+15 zero). A one-byte slip is noise.
    #[test]
    fn serialize_is_byte_exact() {
        let mut st = SteamState::neutral();
        st.buttons = btn::A | btn::L4 | btn::R5 | btn::QAM;
        st.lx = 0x1122;
        st.ly = 0x3344;
        st.rx = 0x5566;
        st.ry = 0x778;
        st.lt = 0xABCD;
        st.rt = 0xEF01;
        st.lpad_x = 0x0A0B;
        st.lpad_y = 0x0C0D;
        st.rpad_x = 0x0E0F;
        st.rpad_y = 0x1011;
        st.accel = [0x0102, 0x0304, 0x0506];
        st.gyro = [0x0708, 0x090A, 0x0B0C];
        st.lpad_pressure = 0x1314;
        st.rpad_pressure = 0x1516;
        let mut r = [0u8; STEAM_REPORT_LEN];
        serialize_deck_state(&mut r, &st, 0xAABB_CCDD);
        // SDL's `ucLength == 64` check (SDL_hidapi_steamdeck.c) drops anything else.
        assert_eq!(&r[0..4], &[0x01, 0x00, 0x09, 0x40]);
        assert_eq!(neutral_deck_report()[..4], r[..4]);
        assert_eq!(&r[4..8], &[0xDD, 0xCC, 0xBB, 0xAA]);
        // A=bit7 (byte8), L4=bit41 (byte13.1), R5=bit16 (byte10.0), QAM=bit50 (byte14.2).
        assert_eq!(r[8], 0x80); // A
        assert_eq!(r[10], 0x01); // R5
        assert_eq!(r[12], 0x00); // unused button byte
        assert_eq!(r[13], 0x02); // L4 (bit 1)
        assert_eq!(r[14], 0x04); // QAM (bit 2)
        assert_eq!(r[15], 0x00); // unused button byte
        assert_eq!(&r[16..18], &0x0A0Bi16.to_le_bytes()); // lpad X
        assert_eq!(&r[20..22], &0x0E0Fi16.to_le_bytes()); // rpad X
        assert_eq!(&r[24..26], &0x0102i16.to_le_bytes()); // accel X
        assert_eq!(&r[26..28], &0x0304i16.to_le_bytes()); // accel Y
        assert_eq!(&r[28..30], &0x0506i16.to_le_bytes()); // accel Z
        assert_eq!(&r[30..32], &0x0708i16.to_le_bytes()); // gyro X
        assert_eq!(&r[44..46], &0xABCDu16.to_le_bytes()); // left trigger
        assert_eq!(&r[46..48], &0xEF01u16.to_le_bytes()); // right trigger
        assert_eq!(&r[48..50], &0x1122i16.to_le_bytes()); // left joy X
        assert_eq!(&r[50..52], &0x3344i16.to_le_bytes()); // left joy Y
        assert_eq!(&r[52..54], &0x5566i16.to_le_bytes()); // right joy X
        assert_eq!(&r[56..58], &0x1314u16.to_le_bytes()); // left pad pressure
        assert_eq!(&r[58..60], &0x1516u16.to_le_bytes()); // right pad pressure
    }

    #[test]
    fn from_gamepad_and_rich_mapping() {
        let s = SteamState::from_gamepad(
            gs::BTN_A | gs::BTN_START | gs::BTN_GUIDE | gs::BTN_LB,
            1000,
            -2000,
            0,
            0,
            255,
            0,
        );
        assert_ne!(s.buttons & btn::A, 0);
        assert_ne!(s.buttons & btn::MENU, 0);
        assert_ne!(s.buttons & btn::STEAM, 0);
        assert_ne!(s.buttons & btn::LB, 0);
        assert_ne!(s.buttons & btn::LT_FULL, 0); // lt=255 → full-pull bit
        assert_eq!(s.lt, 32767); // full pull reaches the TOP of the declared range
        assert_eq!(s.lx, 1000);
        assert_eq!(s.ly, -2000);

        let mut s = SteamState::neutral();
        s.apply_rich(
            RichInput::Touchpad {
                pad: 0,
                finger: 0,
                active: true,
                x: 65535,
                y: 0,
            },
            Instant::now(),
        );
        assert_ne!(s.buttons & btn::RPAD_TOUCH, 0);
        assert_eq!(s.rpad_x, 32767); // 65535-32768
        assert_eq!(s.rpad_y, 32767); // wire y=0 top (screen) → Deck +up
                                     // DualSense → Deck: gyro ×16/20, accel ×16384/10000, wire y on raw z.
        s.apply_rich(
            RichInput::Motion {
                pad: 0,
                gyro: [1000, -2000, 0],
                accel: [10000, -5000, 0],
            },
            Instant::now(),
        );
        assert_eq!(s.gyro, [800, 0, -1600]);
        assert_eq!(s.accel, [16384, 0, -8192]);
    }

    /// Stick touch lands where Steam reads it: report byte 13, bit 6 left, bit 7 right, and its
    /// strength at 60 and 62.
    #[test]
    fn stick_touch_sets_its_bit_and_its_strength() {
        for (wire, bit, strength) in [
            (gs::BTN_LS_TOUCH, 0x40, [0xB8, 0x0B, 0, 0]),
            (gs::BTN_RS_TOUCH, 0x80, [0, 0, 0xB8, 0x0B]),
        ] {
            let r = deck_report(&SteamState::from_gamepad(wire, 0, 0, 0, 0, 0, 0));
            assert_eq!((r[13], &r[60..64]), (bit, &strength[..]), "wire {wire:#x}");
        }
    }

    /// The pad's orientation is in both pads' reports, survives a button frame and goes with the
    /// pad that made it. The 2015 pad's gyro Y has the other sign.
    #[test]
    fn a_turned_pad_reports_its_orientation() {
        let t0 = Instant::now();
        let turn = |s: &mut SteamState| {
            for i in 0..=100 {
                // Wire: 90 °/s about Y, up, for 0.4 s, with a roll about Z.
                let motion = RichInput::Motion {
                    pad: 0,
                    gyro: [0, 1800, 25],
                    accel: [0, 10000, 0],
                };
                s.apply_rich(motion, t0 + Duration::from_millis(4) * i);
            }
        };
        let mut s = SteamState::neutral();
        assert_eq!(deck_report(&s)[36..44], [0xFF, 0x7F, 0, 0, 0, 0, 0, 0]);
        turn(&mut s);
        let words = |r: &[u8]| -> Vec<i16> {
            let w = r.chunks_exact(2);
            w.map(|w| i16::from_le_bytes([w[0], w[1]])).collect()
        };
        // 36 degrees about Z: cos 18 and sin 18 of 32767.
        let deck = words(&deck_report(&SteamState::merge_frame(
            &s,
            &GamepadFrame::default(),
        )));
        assert!((deck[18] - 31163).abs() < 40, "{deck:?}");
        assert!((deck[21] - 10126).abs() < 40, "{deck:?}");
        assert_eq!(deck[15..18], [0, -20, 1440]);

        let paddles = crate::steam_remap::PaddleFallback::Drop;
        let mut r = [0; STEAM_REPORT_LEN];
        serialize_sc_state(
            &mut r,
            &sc_merge_frame(&s, &GamepadFrame::default(), paddles),
            0,
        );
        let sc = words(&r);
        assert_eq!(sc[20..24], deck[18..22]);
        assert_eq!(sc[17..20], [0, 20, 1440]);

        s.clear_rich();
        assert_eq!(s, SteamState::neutral());
    }

    /// Paddle bits → four grips + QAM. `TouchpadEx` x passes through; y
    /// flips screen +down → Deck +up.
    #[test]
    fn back_buttons_and_dual_trackpad_mapping() {
        let s = SteamState::from_gamepad(
            gs::BTN_PADDLE1 | gs::BTN_PADDLE2 | gs::BTN_PADDLE3 | gs::BTN_PADDLE4 | gs::BTN_MISC1,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        assert_ne!(s.buttons & btn::R4, 0); // PADDLE1 = R4
        assert_ne!(s.buttons & btn::L4, 0); // PADDLE2 = L4
        assert_ne!(s.buttons & btn::R5, 0); // PADDLE3 = R5
        assert_ne!(s.buttons & btn::L5, 0); // PADDLE4 = L5
        assert_ne!(s.buttons & btn::QAM, 0); // MISC1 = QAM

        let mut s = SteamState::neutral();
        s.apply_rich(
            RichInput::TouchpadEx {
                pad: 0,
                surface: 1,
                finger: 0,
                touch: true,
                click: true,
                x: -5000,
                y: 6000,
                pressure: 100,
            },
            Instant::now(),
        );
        assert_ne!(s.buttons & btn::LPAD_TOUCH, 0);
        // Click is its own field; `handle()` rebuilds `buttons` each frame.
        assert!(s.lpad_click);
        assert_eq!(s.buttons & btn::LPAD_CLICK, 0);
        assert_eq!((s.lpad_x, s.lpad_y), (-5000, -6000));
        s.apply_rich(
            RichInput::TouchpadEx {
                pad: 0,
                surface: 2,
                finger: 0,
                touch: true,
                click: false,
                x: 7000,
                y: -8000,
                pressure: 0,
            },
            Instant::now(),
        );
        assert_ne!(s.buttons & btn::RPAD_TOUCH, 0);
        assert!(!s.rpad_click);
        assert_eq!((s.rpad_x, s.rpad_y), (7000, 8000));

        // Wire y = -32768 must clamp, not overflow.
        s.apply_rich(
            RichInput::TouchpadEx {
                pad: 0,
                surface: 2,
                finger: 0,
                touch: true,
                click: false,
                x: 0,
                y: -32768,
                pressure: 0,
            },
            Instant::now(),
        );
        assert_eq!(s.rpad_y, 32767);
    }

    /// Rich-plane click must survive `handle`'s per-frame `from_gamepad`
    /// rebuild of `buttons`.
    #[test]
    fn rich_click_survives_a_buttons_rebuild() {
        let mut held = SteamState::neutral();
        held.apply_rich(
            RichInput::TouchpadEx {
                pad: 0,
                surface: 1,
                finger: 0,
                touch: true,
                click: true,
                x: 0,
                y: 0,
                pressure: 0,
            },
            Instant::now(),
        );
        assert!(held.lpad_click);
        // Button-only frame rebuilds `buttons`; handle() must still carry the click.
        let mut merged = SteamState::from_gamepad(0, 0, 0, 0, 0, 0, 0);
        assert_eq!(merged.buttons & btn::LPAD_CLICK, 0); // rebuild alone drops the bit
        merged.lpad_click = held.lpad_click; // what handle() copies across
        let mut r = [0u8; STEAM_REPORT_LEN];
        serialize_deck_state(&mut r, &merged, 0);
        let serialized = u64::from_le_bytes(r[8..16].try_into().unwrap());
        assert_ne!(serialized & btn::LPAD_CLICK, 0);
    }

    /// A Deck pad's raw force reaches report bytes 56..60 and survives a button frame. Steam
    /// clicks the pad from it.
    #[test]
    fn pad_pressure_survives_a_button_frame() {
        let mut held = SteamState::neutral();
        for (surface, pressure) in [(1, 3000), (2, 12000)] {
            held.apply_rich(
                RichInput::TouchpadEx {
                    pad: 0,
                    surface,
                    finger: 0,
                    touch: true,
                    click: false,
                    x: 0,
                    y: 0,
                    pressure,
                },
                Instant::now(),
            );
        }
        let st = SteamState::merge_frame(&held, &GamepadFrame::default());
        let r = deck_report(&st);
        assert_eq!(&r[56..58], &3000u16.to_le_bytes());
        assert_eq!(&r[58..60], &12000u16.to_le_bytes());
    }

    /// The SC's low button bits are the Deck's: each shared wire button lands on the same bit
    /// under both mappers. A trigger counts as fully pulled at 90 % of its travel, not at first
    /// touch.
    #[test]
    fn deck_and_sc_share_the_low_buttons() {
        for wire in [
            gs::BTN_A,
            gs::BTN_B,
            gs::BTN_X,
            gs::BTN_Y,
            gs::BTN_LB,
            gs::BTN_RB,
            gs::BTN_BACK,
            gs::BTN_START,
            gs::BTN_GUIDE,
            gs::BTN_DPAD_UP,
            gs::BTN_DPAD_DOWN,
            gs::BTN_DPAD_LEFT,
            gs::BTN_DPAD_RIGHT,
        ] {
            let deck = SteamState::from_gamepad(wire, 0, 0, 0, 0, 0, 0).buttons;
            let sc = sc_from_gamepad(wire, 0, 0, 0, 0, 0, 0).buttons;
            assert_eq!(deck, sc, "wire {wire:#x}");
            assert_eq!(deck.count_ones(), 1, "wire {wire:#x}");
        }
        for (lt, rt, full) in [
            (1, 229, 0),
            (230, 0, btn::LT_FULL),
            (229, 255, btn::RT_FULL),
        ] {
            let deck = SteamState::from_gamepad(0, 0, 0, 0, 0, lt, rt).buttons;
            assert_eq!(
                (deck, sc_from_gamepad(0, 0, 0, 0, 0, lt, rt).buttons),
                (full, full)
            );
        }
    }

    /// `clients/shared/sc1-vectors.json` `buttons`: the Swift and Kotlin parsers read the same
    /// rows in the other direction.
    #[test]
    fn sc_fallback_buttons_match_the_shared_vectors() {
        let raw = include_str!("../../../../../../clients/shared/sc1-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
        for row in file["buttons"].as_array().expect("buttons") {
            let wire = row["wire"].as_u64().unwrap() as u32;
            let sc = sc_from_gamepad(wire, 0, 0, 0, 0, 0, 0).buttons;
            assert_eq!(sc, row["sc1"].as_u64().unwrap(), "{}", row["name"]);
        }
    }

    /// SC frame vs `ID_CONTROLLER_STATE`: 24-bit buttons, u8 triggers,
    /// joystick/left-pad multiplex, SC button tail (9.7/10.0/10.2/10.6).
    #[test]
    fn sc_serialize_and_mapping() {
        let s = sc_from_gamepad(
            gs::BTN_A | gs::BTN_PADDLE1 | gs::BTN_PADDLE2 | gs::BTN_LS_CLICK | gs::BTN_RS_CLICK,
            1000,
            -2000,
            3000,
            -4000,
            255,
            0,
        );
        assert_ne!(s.buttons & btn::A, 0);
        assert_ne!(s.buttons & btn::R5, 0); // PADDLE1 → right grip (10.0)
        assert_ne!(s.buttons & btn::L5, 0); // PADDLE2 → left grip (9.7)
        assert_ne!(s.buttons & btn::L3, 0); // LS click → joystick clicked (10.6)
        assert_ne!(s.buttons & btn::RPAD_CLICK, 0); // RS click → right-pad clicked (10.2)
        assert_ne!(s.buttons & btn::RPAD_TOUCH, 0); // deflected stick = touched pad (10.4)
        assert_eq!((s.rpad_x, s.rpad_y), (3000, -4000)); // right stick rides the right pad
        assert_eq!((s.rx, s.ry), (0, 0));

        let mut r = [0u8; STEAM_REPORT_LEN];
        serialize_sc_state(&mut r, &s, 0x0102_0304);
        assert_eq!(&r[0..4], &[0x01, 0x00, 0x01, 0x3C]); // ID_CONTROLLER_STATE
        assert_eq!(&r[4..8], &[0x04, 0x03, 0x02, 0x01]);
        assert_eq!(r[8] & 0x80, 0x80); // A = 8.7
        assert_eq!(r[9] & 0x80, 0x80); // left grip = 9.7
        assert_eq!(r[10] & 0x01, 0x01); // right grip = 10.0
        assert_eq!(r[10] & 0x04, 0x04); // right-pad clicked = 10.2
        assert_eq!(r[10] & 0x40, 0x40); // joystick clicked = 10.6
        assert_eq!(r[11], 255); // left trigger u8
        assert_eq!(r[12], 0); // right trigger u8
        assert_eq!(&r[24..28], &[0xFF, 0x7F, 0, 0]); // and again, 15 bits each
        assert_eq!(&r[16..18], &1000i16.to_le_bytes()); // joystick X (lpad untouched)
        assert_eq!(&r[18..20], &(-2000i16).to_le_bytes());
        assert_eq!(&r[20..22], &3000i16.to_le_bytes()); // right pad X
        assert_eq!(&r[22..24], &(-4000i16).to_le_bytes());

        // Left-pad contact beside a held joystick: 10.7 is set and the two take turns at
        // 16..20, 10.3 saying whose words they are.
        let mut s = sc_from_gamepad(0, 1234, 0, 0, 0, 0, 0);
        s.apply_rich(
            RichInput::TouchpadEx {
                pad: 0,
                surface: 1,
                finger: 0,
                touch: true,
                click: true,
                x: -5000,
                y: 6000,
                pressure: 0,
            },
            Instant::now(),
        );
        let pad = [(-5000i16).to_le_bytes(), (-6000i16).to_le_bytes()].concat(); // y flips to +up
        let stick = [1234i16.to_le_bytes(), [0; 2]].concat();
        for (seq, bits, words) in [(2, 0x8A, &pad), (3, 0x82, &stick), (4, 0x8A, &pad)] {
            serialize_sc_state(&mut r, &s, seq);
            assert_eq!((r[10], &r[16..20]), (bits, &words[..]), "report {seq}");
            assert_eq!(r[58..62], pad[..]);
        }
        s.lx = 0;
        serialize_sc_state(&mut r, &s, 5);
        assert_eq!((r[10], &r[16..20]), (0x0A, &pad[..]), "the pad alone");
    }

    #[test]
    fn parse_rumble_feedback() {
        // [report-id 0, 0xEB, len 9, 0, intensity(2), left(2), right(2), gains(2)]
        let mut d = vec![0u8; 12];
        d[1] = ID_TRIGGER_RUMBLE_CMD;
        d[2] = 9;
        d[6..8].copy_from_slice(&0x8000u16.to_le_bytes()); // left_speed
        d[8..10].copy_from_slice(&0x4000u16.to_le_bytes()); // right_speed
        assert_eq!(parse_steam_output(&d).rumble, Some((0x8000, 0x4000)));

        let mut d = vec![0u8; 12];
        d[1] = ID_SET_SETTINGS_VALUES; // a settings write — no rumble
        assert_eq!(parse_steam_output(&d).rumble, None);
    }

    /// Trackpad haptics go to the client's Deck cut to their length; settings stay here, and a
    /// later pass keeps an earlier rumble level.
    #[test]
    fn a_decks_trackpad_haptics_go_back_whole() {
        // [report-id 0, 0x8F, len 8, pad, duration(2), interval(2), count(2), gain]
        let mut pulse = vec![0u8; 64];
        pulse[1..11].copy_from_slice(&[ID_TRIGGER_HAPTIC_PULSE, 8, 1, 0x90, 1, 0, 0, 1, 0, 0]);
        let fb = parse_steam_output(&pulse);
        assert_eq!((fb.rumble, fb.raw), (None, vec![pulse[..11].to_vec()]));

        let click = [0, ID_TRIGGER_HAPTIC_CMD, 2, 0x02, 2]; // right pad, click
        assert_eq!(parse_steam_output(&click).raw, [click.to_vec()]);
        let settings = [0, ID_SET_SETTINGS_VALUES, 3, 0x30, 0x18, 0];
        assert!(parse_steam_output(&settings).raw.is_empty());

        let mut rumble = vec![0u8; 12];
        rumble[1] = ID_TRIGGER_RUMBLE_CMD;
        rumble[6] = 1;
        let mut fb = parse_steam_output(&rumble);
        fb.merge(parse_steam_output(&click));
        assert_eq!((fb.rumble, fb.raw.len()), (Some((1, 0)), 1));
    }

    fn raw_report(first: &[u8]) -> RichInput {
        let mut data = [0u8; punktfunk_core::quic::HID_REPORT_MAX];
        data[..first.len()].copy_from_slice(first);
        RichInput::HidReport {
            pad: 0,
            len: 64,
            data,
        }
    }

    /// The pad's own report goes out untouched and leaves the synth sequence alone. A pad that
    /// goes quiet with a button held keeps it while its client's typed refresh arrives; a
    /// client that says nothing reads neutral.
    #[test]
    fn sc_state_mirrors_raw_reports_while_its_client_is_heard() {
        let t0 = Instant::now();
        let mut st = ScState::neutral();
        let mut seq = 7;
        assert_eq!(st.report(&mut seq, t0)[..4], [0x01, 0x00, 0x01, 0x3C]);
        assert_eq!(seq, 8, "typed frames take the next sequence");

        st.apply_rich(raw_report(&[0x01, 0x00, 0x04, 0x0B]), t0);
        assert!(!st.mirrors(), "a status frame is not state");
        let frame = [0x01, 0x00, 0x01, 0x3C, 0x2A, 0, 0, 0, 0x80];
        st.apply_rich(raw_report(&frame), t0);
        assert!(st.mirrors());
        let refreshed = t0 + RAW_STALE * 3;
        st.typed_frame(sc_from_gamepad(gs::BTN_B, 0, 0, 0, 0, 0, 0), refreshed);
        let r = st.report(&mut seq, refreshed + RAW_STALE / 2);
        assert_eq!((&r[..9], seq), (&frame[..], 8));

        let stalled = st.report(&mut seq, refreshed + RAW_STALE);
        assert_eq!(
            stalled[8..11],
            [0, 0, 0],
            "a stalled client holds no button"
        );
        assert_eq!(seq, 9);

        st.clear_rich();
        assert!(!st.mirrors());
    }

    /// An unchanged refresh carries no frame, only [`ScState::hear`]: a mirrored pad holds its
    /// button past [`RAW_STALE`] while they keep coming, and reads neutral once they stop.
    #[test]
    fn a_heard_client_holds_a_mirrored_sc_past_the_stale_window() {
        let t0 = Instant::now();
        let mut st = ScState::neutral();
        let mut seq = 0;
        let frame = [0x01, 0x00, 0x01, 0x3C, 0x2A, 0, 0, 0, 0x80];
        st.apply_rich(raw_report(&frame), t0);

        let mut at = t0;
        for _ in 0..30 {
            at += Duration::from_millis(100);
            st.hear(at);
            let r = st.report(&mut seq, at + Duration::from_millis(8));
            assert_eq!((&r[..9], seq), (&frame[..], 0), "released at {at:?}");
        }
        let stalled = st.report(&mut seq, at + RAW_STALE);
        assert_eq!(stalled[8..11], [0, 0, 0]);
    }

    /// Settings and haptics reach the physical pad; lizard mode, calibration and firmware
    /// commands do not, and a settings write cannot turn the trackpad mouse back on.
    #[test]
    fn sc_feature_sets_are_filtered_for_the_physical_pad() {
        for cmd in [0x87, 0x8F, 0x9F, 0xB6, 0xC1, 0xCE] {
            assert!(sc_forwards_to_pad(cmd), "{cmd:#04x}");
        }
        for cmd in [0x81, 0x85, 0x86, 0x8E, 0x90, 0xA7, 0xA9, 0xAD, 0xB3, 0xBF] {
            assert!(!sc_forwards_to_pad(cmd), "{cmd:#04x}");
        }

        let mut fb = SteamFeedback::default();
        fb.forward_sc_set(&[ID_LOAD_DEFAULT_SETTINGS, 0]);
        assert!(fb.raw.is_empty());
        // Right trackpad → absolute mouse (0), IMU mode 0x18, left trackpad → none.
        fb.forward_sc_set(&[0x87, 9, 8, 0, 0, 0x30, 0x18, 0, 7, 7, 0, 0xEE]);
        assert_eq!(
            fb.raw,
            [vec![0, 0x87, 9, 8, 7, 0, 0x30, 0x18, 0, 7, 7, 0]],
            "id-first, mouse mode rewritten, cut at the payload length"
        );
        // A length that runs past the frame must not panic.
        fb.forward_sc_set(&[0x87, 0xFF, 8, 0]);
        fb.forward_sc_set(&[0x87]);
        assert_eq!(fb.raw.len(), 3);
    }

    #[test]
    fn sc_feature_reply_answers_attributes_and_the_serial() {
        let serial = sc_serial(3);
        assert_eq!(serial, "FVPF11020003");
        let r = sc_feature_reply(&[0x83], &serial);
        assert_eq!(r[..2], [0x83, 35]);
        assert_eq!(r[7..12], [0x01, 0x02, 0x11, 0, 0], "product id 0x1102");
        let r = sc_feature_reply(&[0xAE, 0x15, 0x01], &serial);
        assert_eq!(r[..3], [0xAE, 20, 0x01]);
        assert_eq!(&r[3..15], serial.as_bytes());
        assert_eq!(neutral_sc_report()[..4], [0x01, 0x00, 0x01, 0x3C]);
    }
}
