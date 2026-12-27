//! Decode GameStream controller packets on the encrypted control stream ([`super::input`])
//! into [`GamepadEvent`]s and the types a pad's touchpad and motion sensors take, and encode what
//! goes back to its controller.
//!
//! Layouts match moonlight-common-c `Input.h` (`#pragma pack(1)`; `size` is big-endian, the
//! rest little-endian). Only Gen5+ `MULTI_CONTROLLER` (`0x0C`) and Sunshine's
//! `CONTROLLER_ARRIVAL`, `CONTROLLER_TOUCH` and `CONTROLLER_MOTION` (`0x55000004` to
//! `0x55000006`) arrive here. A negative 4th `appversion` component
//! (Sunshine-class) makes clients append `buttonFlags2` (paddles / Share / touchpad click)
//! inside the MC body. Spec: `design/research/gamestream-protocol-research.json`.

/// Same inner type as [`super::input`] (`packetTypesGen7[IDX_INPUT_DATA]`).
const INPUT_DATA_TYPE: u16 = 0x0206;

/// Gen5+ multi-controller; older magics are not sent to Sunshine-class hosts.
const MAGIC_MULTI_CONTROLLER: u32 = 0x0C;
/// Sunshine extension; not in stock NVIDIA magics.
const MAGIC_CONTROLLER_ARRIVAL: u32 = 0x5500_0004;
/// Sunshine extension: a finger on a controller's own touchpad.
const MAGIC_CONTROLLER_TOUCH: u32 = 0x5500_0005;
/// Sunshine extension: what one of a controller's motion sensors reads.
const MAGIC_CONTROLLER_MOTION: u32 = 0x5500_0006;

use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::gamepad::{BTN_PADDLE1, BTN_PADDLE2, BTN_PADDLE3, BTN_PADDLE4};
use punktfunk_core::input::gamepad::{MOTION_ACCEL_LSB_PER_G, MOTION_GYRO_LSB_PER_DEG_S};
use punktfunk_core::input::{GamepadEvent, GamepadFrame};
use punktfunk_core::quic::{HidOutput, RichInput};

/// `LI_CTYPE_*`: the family an arrival puts its controller in (moonlight-common-c
/// `Limelight.h`). 0 is unknown.
const CTYPE_XBOX: u8 = 1;
const CTYPE_PS: u8 = 2;
const CTYPE_NINTENDO: u8 = 3;
const CTYPE_STEAM: u8 = 4;

/// `LI_CCAP_*` bits of an arrival's capabilities.
pub(super) const CCAP_TRIGGER_RUMBLE: u16 = 0x04;
const CCAP_RGB_LED: u16 = 0x80;
const CCAP_TOUCHPAD: u16 = 0x08;
pub(super) const CCAP_ACCEL: u16 = 0x10;
pub(super) const CCAP_GYRO: u16 = 0x20;
pub(super) const CCAP_DUAL_TOUCHPAD: u16 = 0x100;

/// An input packet's magic, and the body after it.
fn body(plaintext: &[u8]) -> Option<(u32, &[u8])> {
    if plaintext.len() < 4 || u16::from_le_bytes([plaintext[0], plaintext[1]]) != INPUT_DATA_TYPE {
        return None;
    }
    let p = &plaintext[4..];
    if p.len() < 8 {
        return None;
    }
    Some((u32::from_le_bytes([p[4], p[5], p[6], p[7]]), &p[8..]))
}

/// `None` for mouse/keyboard/keepalive — those go to [`super::input::decode`].
pub fn decode(plaintext: &[u8]) -> Option<GamepadEvent> {
    let (magic, b) = body(plaintext)?;
    let le16 = |o: usize| -> Option<i16> { Some(i16::from_le_bytes([*b.get(o)?, *b.get(o + 1)?])) };

    match magic {
        MAGIC_MULTI_CONTROLLER => {
            // headerB@0, midB@6, tailA@20, tailB@24 are present and ignored, matching Sunshine.
            let buttons_lo = le16(8)? as u16 as u32;
            // Absent on pre-extension (shorter) packets — treat as 0.
            let buttons_hi = le16(22).map(|v| v as u16 as u32).unwrap_or(0);
            Some(GamepadEvent::State(GamepadFrame {
                index: le16(2)?,
                active_mask: le16(4)? as u16,
                // Limelight.h halves; bit-identical to the native wire (`gamepad_wire_bits_are_pinned`).
                buttons: buttons_lo | (buttons_hi << 16),
                left_trigger: *b.get(10)?,
                right_trigger: *b.get(11)?,
                ls_x: le16(12)?,
                ls_y: le16(14)?,
                rs_x: le16(16)?,
                rs_y: le16(18)?,
            }))
        }
        MAGIC_CONTROLLER_ARRIVAL => Some(GamepadEvent::Arrival {
            index: *b.first()?,
            kind: *b.get(1)?,
            capabilities: le16(2)? as u16,
            // GameStream LI_CCAP has no pad-audio bit — native-plane only.
            audio_caps: 0,
        }),
        _ => None,
    }
}

/// The controller an arrival says its client holds. The default is one no arrival described.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Declared {
    /// Its wire pad.
    pub pad: usize,
    /// The kind to build it as, before this host's own limits. `Auto` where the client can't say.
    pub kind: GamepadPref,
    /// What it can do: `CCAP_*`.
    pub caps: u16,
    /// Its triggers take a game's effects. No capability says so: a PlayStation controller's do.
    pub trigger_effects: bool,
}

impl Declared {
    /// Whether it can do all of `caps`.
    pub fn has(&self, caps: u16) -> bool {
        self.caps & caps == caps
    }
}

/// The controller an arrival declares. `None` for any other packet.
pub fn decode_arrival(plaintext: &[u8]) -> Option<Declared> {
    let (MAGIC_CONTROLLER_ARRIVAL, b) = body(plaintext)? else {
        return None;
    };
    let &[index, kind, c0, c1, b0, b1, b2, b3, ..] = b else {
        return None;
    };
    let caps = u16::from_le_bytes([c0, c1]);
    let buttons = u32::from_le_bytes([b0, b1, b2, b3]);
    Some(Declared {
        pad: usize::from(index),
        kind: declared_kind(kind, caps, buttons),
        caps,
        trigger_effects: kind == CTYPE_PS,
    })
}

/// The kind of a controller an arrival describes by family, capabilities and buttons. An arrival
/// doesn't tell a DualShock 4 from a DualSense, which has all a DualShock 4 has. A client that
/// lends a controller its own gyro calls the family unknown: a DualSense takes that gyro to the
/// game.
fn declared_kind(family: u8, capabilities: u16, buttons: u32) -> GamepadPref {
    let has = |caps: u16| capabilities & caps != 0;
    let paddles = buttons & (BTN_PADDLE1 | BTN_PADDLE2 | BTN_PADDLE3 | BTN_PADDLE4) != 0;
    match family {
        CTYPE_XBOX if paddles => GamepadPref::XboxElite,
        CTYPE_XBOX if has(CCAP_TRIGGER_RUMBLE) => GamepadPref::XboxOne,
        CTYPE_XBOX => GamepadPref::Xbox360,
        CTYPE_PS if paddles => GamepadPref::DualSenseEdge,
        CTYPE_PS => GamepadPref::DualSense,
        CTYPE_NINTENDO => GamepadPref::SwitchPro,
        CTYPE_STEAM => GamepadPref::SteamDeck,
        _ if has(CCAP_GYRO | CCAP_TOUCHPAD) => GamepadPref::DualSense,
        _ => GamepadPref::Auto,
    }
}

/// Every kind an arrival can declare for a controller with all capabilities.
pub fn declarable_kinds() -> impl Iterator<Item = GamepadPref> {
    (0..=CTYPE_STEAM).flat_map(|family| {
        let no_buttons_or_all = [0, u32::MAX];
        no_buttons_or_all.map(|buttons| declared_kind(family, u16::MAX, buttons))
    })
}

/// A finger on a controller's own touchpad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PadTouch {
    /// The wire pad.
    pub pad: usize,
    pub phase: TouchPhase,
    /// The touchpad: 0, and 1 for the right one of two.
    pub touchpad: usize,
    /// The client's number for the finger, one from down to up.
    pub finger: u32,
    /// From the touchpad's top left corner, `u16::MAX` over its width and over its height.
    pub x: u16,
    pub y: u16,
    /// The touchpad's raw force reading, as a Steam Deck reports it.
    pub pressure: u16,
}

/// What a finger does (`LI_TOUCH_EVENT_*`). A hover is none of these: no pad reports one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    Down,
    Move,
    /// Lifted, or its touch cancelled.
    Up,
    /// Every finger on the controller's touchpads at once.
    AllUp,
}

/// A finger on a controller's touchpad. `None` for any other packet, a hover, and a finger on
/// the pad at a position that is no number. A lifted finger's position means nothing.
pub fn decode_touch(plaintext: &[u8]) -> Option<PadTouch> {
    let (MAGIC_CONTROLLER_TOUCH, b) = body(plaintext)? else {
        return None;
    };
    let b: &[u8; 20] = b.first_chunk()?;
    let phase = match b[1] {
        1 => TouchPhase::Down,
        2 | 4 => TouchPhase::Up,
        3 => TouchPhase::Move,
        7 => TouchPhase::AllUp,
        _ => return None,
    };
    let word = |o: usize| [b[o], b[o + 1], b[o + 2], b[o + 3]];
    let [x, y, pressure] = [8, 12, 16].map(|o| f32::from_le_bytes(word(o)));
    let on_pad = matches!(phase, TouchPhase::Down | TouchPhase::Move);
    if on_pad && !(x.is_finite() && y.is_finite()) {
        return None;
    }
    // A share of the touchpad, 0 to 1. `as` keeps one past an edge at the edge.
    let along = |v: f32| (v * f32::from(u16::MAX)) as u16;
    Some(PadTouch {
        pad: usize::from(b[0]),
        phase,
        touchpad: usize::from(b[3]),
        finger: u32::from_le_bytes(word(4)),
        x: along(x),
        y: along(y),
        // SDL's Steam drivers give a client the raw reading over 32768. A client with no pressure
        // to report sends NaN, which reads as none.
        pressure: (pressure.clamp(0.0, 1.0) * 32768.0) as u16,
    })
}

impl PadTouch {
    /// This touch for the pad's device, on `contact` of the touchpad. A controller with `two`
    /// touchpads names the left or the right one. No GameStream message says which of two was
    /// clicked: the click is a button of the pad's state.
    pub fn rich(&self, contact: u8, two: bool) -> RichInput {
        let pad = self.pad as u8;
        let touch = matches!(self.phase, TouchPhase::Down | TouchPhase::Move);
        if !two {
            return RichInput::Touchpad {
                pad,
                finger: contact,
                active: touch,
                x: self.x,
                y: self.y,
            };
        }
        let from_centre = |v: u16| (i32::from(v) - 32768) as i16;
        RichInput::TouchpadEx {
            pad,
            surface: self.touchpad as u8 + 1,
            finger: contact,
            touch,
            click: false,
            x: from_centre(self.x),
            y: from_centre(self.y),
            pressure: self.pressure,
        }
    }
}

/// A controller's motion sensors (`LI_MOTION_TYPE_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionSensor {
    Accel = 1,
    Gyro = 2,
}

/// What one sensor of a controller reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PadMotion {
    /// The wire pad.
    pub pad: usize,
    pub sensor: MotionSensor,
    /// X, Y and Z in the units and on the axes of [`RichInput::Motion`].
    pub axes: [i16; 3],
}

/// What a controller's sensor reads. `None` for any other packet and for a reading that is no
/// number. The wire has m/s² with gravity in it and degrees a second, on the axes SDL gives a
/// controller, which are the pad's own.
pub fn decode_motion(plaintext: &[u8]) -> Option<PadMotion> {
    const G: f32 = 9.80665;
    let (MAGIC_CONTROLLER_MOTION, b) = body(plaintext)? else {
        return None;
    };
    let b: &[u8; 16] = b.first_chunk()?;
    let (sensor, one, lsb) = match b[1] {
        1 => (MotionSensor::Accel, G, MOTION_ACCEL_LSB_PER_G),
        2 => (MotionSensor::Gyro, 1.0, MOTION_GYRO_LSB_PER_DEG_S),
        _ => return None,
    };
    let axes = [4, 8, 12].map(|o| f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]));
    axes.iter().all(|v| v.is_finite()).then(|| PadMotion {
        pad: usize::from(b[0]),
        sensor,
        // `as` ends a reading past the range at its end.
        axes: axes.map(|v| (v / one * lsb as f32).round() as i16),
    })
}

/// Host→client: report `sensor` this many times a second, or stop at 0 (`0x5501`).
pub fn motion_request_plaintext(index: u16, sensor: MotionSensor, hz: u16) -> Vec<u8> {
    let mut pt = Vec::with_capacity(9);
    for v in [0x5501, 5, index, hz] {
        pt.extend_from_slice(&u16::to_le_bytes(v));
    }
    pt.push(sensor as u8);
    pt
}

/// Host→client rumble (`0x010B`). Caller GCM-seals on the control peer.
pub fn rumble_plaintext(index: u16, low: u16, high: u16) -> Vec<u8> {
    let mut pt = Vec::with_capacity(14);
    pt.extend_from_slice(&0x010Bu16.to_le_bytes());
    pt.extend_from_slice(&10u16.to_le_bytes());
    pt.extend_from_slice(&0x00C0_FFEEu32.to_le_bytes()); // present; client ignores
    pt.extend_from_slice(&index.to_le_bytes());
    pt.extend_from_slice(&low.to_le_bytes());
    pt.extend_from_slice(&high.to_le_bytes());
    pt
}

/// Host→client trigger rumble (`0x5500`): the motor in each trigger, on the handle motors' scale.
/// Only for a controller with [`CCAP_TRIGGER_RUMBLE`].
pub fn trigger_rumble_plaintext(index: u16, left: u16, right: u16) -> Vec<u8> {
    let mut pt = Vec::with_capacity(10);
    for v in [0x5500, 6, index, left, right] {
        pt.extend_from_slice(&u16::to_le_bytes(v));
    }
    pt
}

/// A pad's HID output as a message to `to`, the client's controller there. `None` where that
/// controller has no part for it, or GameStream no message.
pub fn feedback(to: &Declared, out: &HidOutput) -> Option<Vec<u8>> {
    match *out {
        // Light colour (`0x5502`).
        HidOutput::Led { pad, r, g, b } if to.has(CCAP_RGB_LED) => {
            Some(vec![0x02, 0x55, 5, 0, pad, 0, r, g, b])
        }
        // Trigger effect (`0x5503`): which trigger, then each one's mode, then each one's ten
        // parameters. A game sets one at a time, so the other's bytes stay zero and unflagged.
        HidOutput::Trigger {
            pad,
            which,
            ref effect,
        } if to.trigger_effects => {
            let (&mode, params) = effect.split_first()?;
            let (flag, mode_at, params_at) = if which == 0 {
                (0x08, 7, 9)
            } else {
                (0x04, 8, 19)
            };
            let mut pt = vec![0x03, 0x55, 25, 0, pad, 0, flag];
            pt.resize(29, 0);
            pt[mode_at] = mode;
            let n = params.len().min(10);
            pt[params_at..params_at + n].copy_from_slice(&params[..n]);
            Some(pt)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::input::gamepad::{BTN_A, BTN_RB};

    fn wrap(magic: u32, body: &[u8]) -> Vec<u8> {
        let mut inp = Vec::new();
        inp.extend_from_slice(&((4 + body.len()) as u32).to_be_bytes());
        inp.extend_from_slice(&magic.to_le_bytes());
        inp.extend_from_slice(body);
        let mut pt = Vec::new();
        pt.extend_from_slice(&INPUT_DATA_TYPE.to_le_bytes());
        pt.extend_from_slice(&(inp.len() as u16).to_le_bytes());
        pt.extend_from_slice(&inp);
        pt
    }

    #[test]
    fn decodes_multi_controller() {
        let mut body = Vec::new();
        body.extend_from_slice(&0x001Ai16.to_le_bytes());
        body.extend_from_slice(&1i16.to_le_bytes());
        body.extend_from_slice(&0b10i16.to_le_bytes());
        body.extend_from_slice(&0x0014i16.to_le_bytes());
        body.extend_from_slice(&((BTN_A | BTN_RB) as u16).to_le_bytes());
        body.push(10);
        body.push(200);
        body.extend_from_slice(&1000i16.to_le_bytes());
        body.extend_from_slice(&(-2000i16).to_le_bytes());
        body.extend_from_slice(&(-1i16).to_le_bytes());
        body.extend_from_slice(&32767i16.to_le_bytes());
        body.extend_from_slice(&0x009Ci16.to_le_bytes());
        body.extend_from_slice(&0x0001u16.to_le_bytes());
        body.extend_from_slice(&0x0055i16.to_le_bytes());

        let Some(GamepadEvent::State(f)) = decode(&wrap(MAGIC_MULTI_CONTROLLER, &body)) else {
            panic!("expected State");
        };
        assert_eq!(f.index, 1);
        assert_eq!(f.active_mask, 0b10);
        assert_eq!(f.buttons, BTN_A | BTN_RB | 0x0001_0000);
        assert_eq!((f.left_trigger, f.right_trigger), (10, 200));
        assert_eq!((f.ls_x, f.ls_y, f.rs_x, f.rs_y), (1000, -2000, -1, 32767));
    }

    #[test]
    fn decodes_arrival() {
        let body = [0u8, 1, 0x02, 0x00, 0xFF, 0xFF, 0x0F, 0x00];
        let Some(GamepadEvent::Arrival {
            index,
            kind,
            capabilities,
            ..
        }) = decode(&wrap(MAGIC_CONTROLLER_ARRIVAL, &body))
        else {
            panic!("expected Arrival");
        };
        assert_eq!((index, kind, capabilities), (0, 1, 0x0002));
    }

    /// The kind each arrival names. The first button bits are the ones every pad has, the
    /// second its four paddles.
    #[test]
    fn an_arrival_names_the_controller_its_client_holds() {
        use GamepadPref::*;
        const PAD: u32 = 0x0000_ffff;
        const PADDLES: u32 = 0x000f_ffff;
        const ONE_PADDLE: u32 = 0x0008_ffff;
        // Touchpad click and share: no paddle.
        const CLICK_SHARE: u32 = 0x0030_ffff;
        for (kind, capabilities, buttons, want) in [
            (1, 0x0003, PAD, Xbox360),
            (1, 0x0000, CLICK_SHARE, Xbox360),
            (1, 0x0007, PAD, XboxOne),
            (1, 0x0007, PADDLES, XboxElite),
            (1, 0x0003, ONE_PADDLE, XboxElite),
            (2, 0x00bb, CLICK_SHARE, DualSense),
            (2, 0x0000, PAD, DualSense),
            (2, 0x00bb, PADDLES, DualSenseEdge),
            (3, 0x0032, PAD, SwitchPro),
            (4, 0x013b, PADDLES, SteamDeck),
            (0, 0x0020, PAD, DualSense),
            (0, 0x0008, PAD, DualSense),
            (0, 0x0017, PADDLES, Auto),
            (9, 0x0000, PAD, Auto),
        ] {
            let mut body = vec![3u8, kind];
            body.extend_from_slice(&u16::to_le_bytes(capabilities));
            body.extend_from_slice(&u32::to_le_bytes(buttons));
            assert_eq!(
                decode_arrival(&wrap(MAGIC_CONTROLLER_ARRIVAL, &body)),
                Some(Declared {
                    pad: 3,
                    kind: want,
                    caps: capabilities,
                    trigger_effects: kind == 2
                }),
                "type {kind}, capabilities {capabilities:#06x}, buttons {buttons:#010x}"
            );
        }
        assert_eq!(
            decode_arrival(&wrap(MAGIC_CONTROLLER_ARRIVAL, &[0; 7])),
            None
        );
        assert_eq!(
            decode_arrival(&wrap(MAGIC_MULTI_CONTROLLER, &[0; 26])),
            None
        );
    }

    #[test]
    fn ignores_mouse_and_short_packets() {
        assert!(decode(&wrap(0x07, &[0, 1, 0, 2])).is_none()); // relative-mouse magic
        assert!(decode(&[0u8; 3]).is_none());
    }

    #[test]
    fn rumble_layout() {
        let pt = rumble_plaintext(2, 0x1234, 0xBEEF);
        assert_eq!(pt.len(), 14);
        assert_eq!(u16::from_le_bytes([pt[0], pt[1]]), 0x010B);
        assert_eq!(u16::from_le_bytes([pt[2], pt[3]]), 10);
        assert_eq!(u16::from_le_bytes([pt[8], pt[9]]), 2);
        assert_eq!(u16::from_le_bytes([pt[10], pt[11]]), 0x1234);
        assert_eq!(u16::from_le_bytes([pt[12], pt[13]]), 0xBEEF);
    }
}
