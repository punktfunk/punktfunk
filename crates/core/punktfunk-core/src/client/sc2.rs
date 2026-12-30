//! A Steam Controller's raw reports on their way to the host, either generation. Every client's
//! capture hands them to [`NativeClient::send_rich_input`](super::NativeClient::send_rich_input),
//! and one [`Filter`] per pad decides what the host sees: wireless status stays local, the ring
//! chord and a masked pad stay off the wire, Steam and QAM follow the gate, and a frozen IMU
//! block goes out zeroed. A host pad of another kind can't read the report, so its trackpads and
//! IMU go out typed instead ([`Typed`]). Raw HID reports come only from these captures, so a
//! report's first bytes alone select the rules ([`Layout`]).

use crate::config::GamepadPref;
use crate::input::gamepad::{MOTION_ACCEL_LSB_PER_G, MOTION_GYRO_LSB_PER_DEG_S};
use crate::quic::RichInput;

/// SDL `ETritonReportIDTypes`.
const ID_STATE: u8 = 0x42;
const ID_STATE_BLE: u8 = 0x45;
const ID_WIRELESS_X: u8 = 0x46;
const ID_STATE_TIMESTAMP: u8 = 0x47;
const ID_WIRELESS: u8 = 0x79;

/// SDL `TritonButtons` bits the gate acts on. SDL's enum calls `0x4000` MENU, but drives BACK
/// from it, as hid-steam does (`clients/shared/sc2-vectors.json` `buttons`).
const BTN_A: u32 = 0x0000_0001;
const BTN_QAM: u32 = 0x0000_0010;
const BTN_SELECT: u32 = 0x0000_4000;
const BTN_STEAM: u32 = 0x0001_0000;

/// The 2015 controller's frames carry no report id: a version word of 1, then the type
/// (SDL `ValveInReportHeader_t`).
const CLASSIC_STATE: u8 = 0x01;
const CLASSIC_WIRELESS: u8 = 0x03;

/// Where a state report keeps its buttons, and the bits the gate acts on.
struct Layout {
    at: usize,
    len: usize,
    a: u32,
    select: u32,
    /// Steam, and QAM where the pad has one.
    system: u32,
    /// Bits the gate may hold back. The rest say what the report's other fields mean.
    buttons: u32,
}

const TRITON: Layout = Layout {
    at: 2,
    len: 4,
    a: BTN_A,
    select: BTN_SELECT,
    system: BTN_STEAM | BTN_QAM,
    buttons: u32::MAX,
};

/// `ID_CONTROLLER_STATE`: 24 bits at 8..11. Bit 19 (left touch) says 16..20 is the left pad, not
/// the stick; bit 20 is the right touch; bit 23 says the two interleave. Held back, a resting
/// thumb would read as a pushed stick.
const CLASSIC: Layout = Layout {
    at: 8,
    len: 3,
    a: 0x80,
    select: 0x1000,
    system: 0x2000,
    buttons: 0x47_FFFF,
};

impl Layout {
    /// The layout of state report `r`; `None` for a report the gate leaves alone.
    fn of(r: &[u8]) -> Option<&'static Layout> {
        match r {
            [ID_STATE | ID_STATE_BLE | ID_STATE_TIMESTAMP, ..] if r.len() >= 6 => Some(&TRITON),
            [0x01, 0x00, CLASSIC_STATE, ..] if r.len() >= 11 => Some(&CLASSIC),
            _ => None,
        }
    }

    fn read(&self, r: &[u8]) -> u32 {
        let mut b = [0u8; 4];
        b[..self.len].copy_from_slice(&r[self.at..self.at + self.len]);
        u32::from_le_bytes(b)
    }
}

/// The feature queries a 2015 controller's identity is made of, id first (its reports have no
/// id, so it reads 0): the attributes, the board serial, the unit serial.
const CLASSIC_REQUESTS: &[&[u8]] = &[
    &[0x00, 0x83, 0x00],
    &[0x00, 0xAE, 0x15, 0x00],
    &[0x00, 0xAE, 0x15, 0x01],
];

/// What a client reads off a 2015 Steam Controller, as [`identity_requests`] for the newer pad.
pub fn classic_identity_requests() -> impl Iterator<Item = &'static [u8]> {
    CLASSIC_REQUESTS.iter().copied()
}

/// Wire pads a client can address: every `pad` masks to 16.
pub(crate) const PADS: usize = 16;

/// Feature queries whose replies make a pad's identity, id first: the attributes, the four
/// strings, the three firmware blocks. Steam asks the same; the slot state (`0xB4`) is live
/// and stays out.
const PAD_REQUESTS: &[&[u8]] = &[
    &[0x01, 0x83, 0x00],
    &[0x01, 0xAE, 0x15, 0x00],
    &[0x01, 0xAE, 0x15, 0x01],
    &[0x01, 0xAE, 0x15, 0x02],
    &[0x01, 0xAE, 0x15, 0x03],
    &[0x01, 0xF2, 0x01, 0x00],
    &[0x01, 0xF2, 0x01, 0x01],
    &[0x01, 0xF2, 0x01, 0x02],
];
/// A Puck slot adds the pad's two config keys and the dongle's attributes and bond.
const PUCK_REQUESTS: &[&[u8]] = &[
    b"\x01\xED\x17user/wireless_transport",
    b"\x01\xED\x08esb/bond",
    &[0x02, 0x83, 0x00],
    &[0x02, 0xA3, 0x00],
];

/// What a client reads off a pad (SET the request, GET the reply) for
/// [`NativeClient::send_pad_identity`](super::NativeClient::send_pad_identity). A Puck stalls
/// each GET until the pad answers over the radio, about 40 ms; retry for a second.
pub fn identity_requests(puck: bool) -> impl Iterator<Item = &'static [u8]> {
    let extra: &[&[u8]] = if puck { PUCK_REQUESTS } else { &[] };
    PAD_REQUESTS.iter().chain(extra).copied()
}

/// [`Sc2Gate::from_bits`]: the C ABI and JNI spelling of a gate.
pub const SC2_GATE_MASKED: u32 = 1;
pub const SC2_GATE_SYSTEM_LOCAL: u32 = 2;
pub const SC2_GATE_CHORDS: u32 = 4;

/// How a client wants one pad's raw reports gated. The default forwards everything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sc2Gate {
    /// The client's overlay owns the pad: state reports go out neutral, and a button held now
    /// stays off the wire until it is released.
    pub masked: bool,
    /// Steam and QAM stay with the client.
    pub system_local: bool,
    /// The client opens its ring on Select then A, so that chord stays off the wire.
    pub chords: bool,
}

impl Sc2Gate {
    /// Unknown bits are ignored.
    pub fn from_bits(bits: u32) -> Self {
        Sc2Gate {
            masked: bits & SC2_GATE_MASKED != 0,
            system_local: bits & SC2_GATE_SYSTEM_LOCAL != 0,
            chords: bits & SC2_GATE_CHORDS != 0,
        }
    }
}

/// One wire pad's gate and the state its rules carry from report to report.
#[derive(Default)]
pub(crate) struct Filter {
    pub(crate) gate: Sc2Gate,
    ring: RingGate,
    imu: ImuGate,
    pub(crate) imu_on: ImuOn,
    typed: Typed,
}

/// Whether a state report has a button held or a pad touched, for the keep-awake rule. A raw
/// pad's buttons ride no other event; its IMU fills every report, held or not.
pub(crate) fn holds_button(r: &[u8]) -> bool {
    Layout::of(r).is_some_and(|l| l.read(r) != 0)
}

impl Filter {
    /// Gate one report in place; `input_masked` shuts the gate whatever this pad's own says. False
    /// for a report that stays off the wire: the host keeps its own connect edges, a Puck's and a
    /// 2015 dongle's alike.
    pub(crate) fn apply(&mut self, r: &mut [u8], input_masked: bool) -> bool {
        if matches!(
            r,
            [] | [ID_WIRELESS | ID_WIRELESS_X, ..] | [0x01, 0x00, CLASSIC_WIRELESS, ..]
        ) {
            return false;
        }
        if let Some(l) = Layout::of(r) {
            let gate = Sc2Gate {
                masked: self.gate.masked || input_masked,
                ..self.gate
            };
            self.imu_on.watch(r, gate.masked);
            let held = l.read(r);
            let mut b = self.ring.apply(held & l.buttons, gate, l) | (held & !l.buttons);
            if gate.masked {
                r[l.at..].fill(0);
            } else {
                if gate.system_local {
                    b &= !l.system;
                }
                r[l.at..l.at + l.len].copy_from_slice(&b.to_le_bytes()[..l.len]);
            }
        }
        self.imu.apply(r);
        true
    }

    /// A new pad on this index, declared as `kind`, or none: drop the old one's held buttons and
    /// IMU clock, keep the gate. `motion` says the host's device for `kind` has a motion plane.
    /// True when the old pad's reports went out typed.
    pub(crate) fn declare(&mut self, kind: Option<GamepadPref>, motion: bool) -> bool {
        self.ring = RingGate::default();
        self.imu = ImuGate::default();
        self.imu_on = ImuOn::default();
        let typed = Typed {
            kind,
            motion,
            ..Typed::default()
        };
        std::mem::replace(&mut self.typed, typed).started
    }

    /// What the gated report `r` becomes for a host pad that can't read it; `None` while the
    /// declared kind is the pad's own and takes `r` as it is. The first one asks the pad for its
    /// IMU: no Steam on the host will. The bool is true for that first report.
    pub(crate) fn typed(&mut self, pad: u8, r: &[u8]) -> Option<(bool, [Option<RichInput>; 3])> {
        if self.typed.kind.is_none_or(|k| reads(k, r)) {
            return None;
        }
        let first = !std::mem::replace(&mut self.typed.started, true);
        if first && self.typed.motion {
            self.imu_on.ask(is_classic(r));
        }
        Some((first, self.typed.events(pad, r)))
    }
}

/// A 2015 controller's frame, whatever its type.
fn is_classic(r: &[u8]) -> bool {
    matches!(r, [0x01, 0x00, ..])
}

/// Whether the host's pad of `kind` reads the raw report `r`.
fn reads(kind: GamepadPref, r: &[u8]) -> bool {
    use GamepadPref as P;
    match kind {
        P::SteamController => is_classic(r),
        P::SteamController2 | P::SteamController2Puck => !is_classic(r),
        P::Auto
        | P::Xbox360
        | P::XboxOne
        | P::XboxElite
        | P::DualShock4
        | P::DualSense
        | P::DualSenseEdge
        | P::SteamDeck
        | P::SwitchPro
        | P::JoyConPair
        | P::Switch2Pro
        | P::Switch2GameCube
        | P::EightBitDoUltimate2
        | P::EightBitDoPro2
        | P::EightBitDoPro3
        | P::HoripadSteam
        | P::RazerKishiV2
        | P::RazerKishiV3
        | P::RazerKishiV3Pro
        | P::RazerKishiUltra => false,
    }
}

/// One trackpad as last sent: touch, click, x, y (+y down), pressure.
type Trackpad = (bool, bool, i16, i16, u16);

/// A captured pad's trackpads and IMU as typed events, for a host pad of another kind. Its
/// buttons, sticks and triggers are the client's own typed mirror. A 2015 pad's right trackpad is
/// the right stick there, so only its IMU is read here, as SDL reads it.
#[derive(Default)]
struct Typed {
    /// What the pad's arrival declared. Before one, reports pass as they are.
    kind: Option<GamepadPref>,
    motion: bool,
    started: bool,
    /// Left, then right.
    trackpads: [Trackpad; 2],
    /// The IMU clock of the last report.
    clock: Option<u32>,
    accel: [i16; 3],
    /// The last sample sent carries a rotation.
    turning: bool,
}

impl Typed {
    /// `(touch, click)` bits of the left and the right trackpad (SDL `TritonButtons`).
    const TOUCH_CLICK: [(u32, u32); 2] = [(0x0200_0000, 0x0400_0000), (0x0020_0000, 0x0040_0000)];

    fn events(&mut self, pad: u8, r: &[u8]) -> [Option<RichInput>; 3] {
        let Some(layout) = Layout::of(r) else {
            return [None; 3];
        };
        if is_classic(r) {
            return [None, None, self.sample(pad, r, 28)];
        }
        // `0x47` puts a u16 trackpad timestamp first, and halves the IMU's own to make room.
        let at = if r[0] == ID_STATE_TIMESTAMP { 20 } else { 18 };
        let buttons = layout.read(r);
        [
            self.contact(pad, 0, buttons, r.get(at..at + 6)),
            self.contact(pad, 1, buttons, r.get(at + 6..at + 12)),
            self.sample(pad, r, 34),
        ]
    }

    /// Trackpad `side`, when it changed: `at` is its x, y (+y up) and pressure. A lift keeps the
    /// last place.
    fn contact(
        &mut self,
        pad: u8,
        side: usize,
        buttons: u32,
        at: Option<&[u8]>,
    ) -> Option<RichInput> {
        let at = at?;
        let (touch, click) = Self::TOUCH_CLICK[side];
        let click = buttons & click != 0;
        let touch = click || buttons & touch != 0;
        let (.., last_x, last_y, _) = self.trackpads[side];
        let now = if touch {
            let pressure = u16::from_le_bytes([at[4], at[5]]);
            (
                touch,
                click,
                i16_at(at, 0),
                i16_at(at, 2).saturating_neg(),
                pressure,
            )
        } else {
            (false, false, last_x, last_y, 0)
        };
        if std::mem::replace(&mut self.trackpads[side], now) == now {
            return None;
        }
        let (touch, click, x, y, pressure) = now;
        Some(RichInput::TouchpadEx {
            pad,
            surface: side as u8 + 1,
            finger: 0,
            touch,
            click,
            x,
            y,
            pressure,
        })
    }

    /// The IMU sample whose accelerometer starts at `at`, the gyro after it. A block of zeros is a
    /// masked pad or an IMU that is off: it stops the rotation, with the last acceleration, since
    /// zero there reads as free fall. A clock that stands still is a sample already sent.
    fn sample(&mut self, pad: u8, r: &[u8], at: usize) -> Option<RichInput> {
        if !self.motion || r.len() < at + 12 {
            return None;
        }
        let raw = |o: usize| [0, 2, 4].map(|i| i32::from(i16_at(r, at + o + i)));
        let (accel, mut gyro) = (raw(0), raw(6));
        if (accel, gyro) == ([0; 3], [0; 3]) {
            return std::mem::take(&mut self.turning).then_some(RichInput::Motion {
                pad,
                gyro: [0; 3],
                accel: self.accel,
            });
        }
        if let Some(clock) = triton_clock(r) {
            if self.clock.replace(clock).is_none_or(|last| last == clock) {
                return None;
            }
        }
        if is_classic(r) {
            gyro[1] = -gyro[1]; // SDL and hid-steam read this axis against the newer pads' sign
        }
        let gyro = steam_to_wire(gyro, 2000 * MOTION_GYRO_LSB_PER_DEG_S);
        self.accel = steam_to_wire(accel, 2 * MOTION_ACCEL_LSB_PER_G);
        self.turning = gyro != [0; 3];
        Some(RichInput::Motion {
            pad,
            gyro,
            accel: self.accel,
        })
    }
}

fn i16_at(r: &[u8], o: usize) -> i16 {
    i16::from_le_bytes([r[o], r[o + 1]])
}

/// A Steam pad's raw IMU words in the wire's axes and units, `full` being the wire's value at
/// full scale (2000 °/s, 2 g). The pad has Z up and Y away from the player; the wire has Y up and
/// Z toward the player. `pf-inject`'s `motion_wire_to_deck` is the inverse.
fn steam_to_wire([x, y, z]: [i32; 3], full: i32) -> [i16; 3] {
    [x, z, -y].map(|v| (v * full / 32768).clamp(i16::MIN.into(), i16::MAX.into()) as i16)
}

/// A Steam Controller 2's IMU timestamp; `None` on a 2015 pad's frame, which has none.
fn triton_clock(r: &[u8]) -> Option<u32> {
    let u16_at = |o: usize| Some(u32::from(u16::from_le_bytes([*r.get(o)?, *r.get(o + 1)?])));
    match r[0] {
        ID_STATE | ID_STATE_BLE => Some(u16_at(30)? | u16_at(32)? << 16),
        ID_STATE_TIMESTAMP => u16_at(32),
        _ => None,
    }
}

/// Buttons held off the wire until the hardware releases them: the ring chord, decided here
/// because a client's own mask lands reports later, and anything held while masked. Their
/// presses never went out, so their releases must not either.
#[derive(Default)]
struct RingGate {
    held: u32,
    swallow: u32,
}

impl RingGate {
    /// What is left of `buttons` for the host. Select first, then A, as on the typed plane.
    fn apply(&mut self, buttons: u32, gate: Sc2Gate, l: &Layout) -> u32 {
        let was = std::mem::replace(&mut self.held, buttons);
        self.swallow &= buttons;
        if gate.masked {
            self.swallow |= buttons;
        } else if gate.chords && buttons & !was & l.a != 0 && was & l.select != 0 {
            self.swallow |= l.a | l.select;
        }
        buttons & !self.swallow
    }
}

/// The pad streams IMU only after Steam writes `SETTING_IMU_MODE`. Until then the block and its
/// timestamp are a frozen resting sample, which Steam's desktop gyro-mouse reads as constant
/// rotation. Pass it only while the timestamp moves; `0x47` diverges from byte 18 and passes.
#[derive(Default)]
struct ImuGate {
    last: u32,
    seen: bool,
    stale: u8,
}

impl ImuGate {
    /// `TritonMTUNoQuat_t.imu` (struct offset 29 + id byte): u32 timestamp, 3× accel, 3× gyro.
    const OFFSET: usize = 30;
    const LEN: usize = 16;
    /// Three repeats still pass (report rate beats the IMU rate); the fourth freezes.
    const STALE_LIMIT: u8 = 4;

    fn apply(&mut self, r: &mut [u8]) {
        if r.len() < Self::OFFSET + Self::LEN || !matches!(r[0], ID_STATE | ID_STATE_BLE) {
            return;
        }
        let o = Self::OFFSET;
        let ts = u32::from_le_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]]);
        let live = if !std::mem::replace(&mut self.seen, true) {
            self.stale = Self::STALE_LIMIT;
            false
        } else if ts != self.last {
            self.stale = 0;
            true
        } else {
            self.stale = (self.stale + 1).min(Self::STALE_LIMIT);
            self.stale < Self::STALE_LIMIT
        };
        self.last = ts;
        if !live {
            r[o..o + Self::LEN].fill(0);
        }
    }
}

/// Keeps the IMU as the host's Steam set it. A Steam on the client's own machine switches the
/// IMU off each time its overlay closes, unless its own layout binds the gyro, and the host's
/// Steam does not write the setting again.
#[derive(Default)]
pub(crate) struct ImuOn {
    /// The feature frame that sets the host's mode and nothing else. `None` while that is off.
    frame: Option<Vec<u8>>,
    /// The IMU clock of the last report, and how many reports in a row left it standing.
    clock: Option<u32>,
    still: u8,
    owed: bool,
}

impl ImuOn {
    /// `ID_SET_SETTINGS_VALUES`: a length, then a {u8 number, u16 value} for each setting.
    const SET_SETTINGS: u8 = 0x87;
    const IMU_MODE: u8 = 0x30;
    /// About 250 ms of reports on a cable. A write shows in the reports within 10 ms.
    const ASK_AFTER: u8 = 64;

    /// A feature frame on its way from the host to the pad, with its report id or without.
    pub(crate) fn host_set(&mut self, frame: &[u8]) {
        let id = usize::from(frame.first().is_some_and(|&b| b < 0x80));
        let Some(&[Self::SET_SETTINGS, len, ref body @ ..]) = frame.get(id..) else {
            return;
        };
        let settings = body[..usize::from(len).min(body.len())].chunks_exact(3);
        let Some(mode) = settings.rev().find(|s| s[0] == Self::IMU_MODE) else {
            return;
        };
        *self = Self::default();
        if mode[1..] != [0, 0] {
            let mut on = vec![0; frame.len()];
            on[..id].copy_from_slice(&frame[..id]);
            on[id..id + 2].copy_from_slice(&[Self::SET_SETTINGS, 3]);
            on[id + 2..id + 5].copy_from_slice(mode);
            self.frame = Some(on);
        }
    }

    /// Set raw accelerometer and gyro (`0x18`, SDL `SETTING_GYRO_MODE_SEND_RAW_*`) as the host's
    /// Steam would, now. A 2015 pad's frame carries report id 0 and is a byte longer.
    fn ask(&mut self, classic: bool) {
        let mut frame = vec![0; if classic { 65 } else { 64 }];
        let id = u8::from(!classic);
        frame[..6].copy_from_slice(&[id, Self::SET_SETTINGS, 3, Self::IMU_MODE, 0x18, 0]);
        self.host_set(&frame);
        self.owed = true;
    }

    /// One state report, before the gate. A masked pad is in the hands of that overlay.
    fn watch(&mut self, r: &[u8], masked: bool) {
        if self.frame.is_none() {
            return;
        }
        let clock = Self::clock(r);
        let still = !masked && clock.is_some() && clock == self.clock;
        self.clock = clock;
        self.still = if still { self.still + 1 } else { 0 };
        if self.still == Self::ASK_AFTER {
            self.still = 0;
            self.owed = true;
        }
    }

    /// The IMU timestamp. A 2015 pad sends none: its accelerometer, gyro and orientation stand
    /// in, which all read zero only while the IMU is off.
    fn clock(r: &[u8]) -> Option<u32> {
        if is_classic(r) {
            return (r.get(28..48)? == [0; 20]).then_some(0);
        }
        triton_clock(r)
    }

    /// The frame to write to the pad now, once for each time it is due.
    pub(crate) fn take_owed(&mut self) -> Option<Vec<u8>> {
        std::mem::take(&mut self.owed)
            .then(|| self.frame.clone())
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Steam beside the client stops the IMU: the host's mode is written again, alone, until
    /// the reports move. Never under a mask, and never once the host turned it off.
    #[test]
    fn a_stopped_imu_is_asked_back_as_the_host_set_it() {
        // Trackpad mode 7 rides along; the IMU mode is the second setting.
        let host = |id: &[u8], mode: u8| {
            let mut f = [id, &[0x87, 6, 8, 7, 0, 0x30, mode, 0]].concat();
            f.resize(64, 0);
            f
        };
        let frozen = |id: u8| {
            let mut r = state(100, 0);
            r[0] = id;
            r
        };
        let feed = |f: &mut Filter, r: &[u8], n: u8| {
            for _ in 0..n {
                f.apply(&mut r.to_vec(), false);
            }
            f.imu_on.take_owed()
        };
        const DUE: u8 = ImuOn::ASK_AFTER + 1; // the first report only sets the clock
        for id in [ID_STATE, ID_STATE_BLE, ID_STATE_TIMESTAMP] {
            let mut f = filter(OPEN);
            assert_eq!(
                feed(&mut f, &frozen(id), DUE),
                None,
                "the host asked nothing"
            );
            f.imu_on.host_set(&host(&[1], 0x18));
            assert_eq!(feed(&mut f, &frozen(id), DUE - 1), None);
            let on = feed(&mut f, &frozen(id), 1).expect("due");
            assert_eq!(on[..6], [1, 0x87, 3, 0x30, 0x18, 0]);
            assert!(on.len() == 64 && on[6..].iter().all(|&b| b == 0));
            assert!(feed(&mut f, &frozen(id), DUE).is_some(), "and again");
            f.imu_on.host_set(&host(&[1], 0));
            assert_eq!(
                feed(&mut f, &frozen(id), DUE),
                None,
                "the host turned it off"
            );
        }

        let mut f = filter(OPEN);
        f.imu_on.host_set(&host(&[], 0x18));
        for ts in 0..u32::from(DUE) * 2 {
            f.apply(&mut state(ts, 0), false);
        }
        assert_eq!(f.imu_on.take_owed(), None, "a moving clock");
        f.gate.masked = true;
        assert_eq!(feed(&mut f, &frozen(ID_STATE), DUE), None, "masked");
        f.gate.masked = false;
        let on = feed(&mut f, &frozen(ID_STATE), DUE).expect("the overlay closed");
        assert_eq!(
            on[..5],
            [0x87, 3, 0x30, 0x18, 0],
            "no id came, none goes out"
        );
        f.imu_on.host_set(&host(&[1], 0x18));
        f.declare(None, false);
        assert_eq!(feed(&mut f, &frozen(ID_STATE), DUE), None, "another pad");
    }

    /// A 2015 pad's reports have no IMU clock: motion fields all at zero mean it is off.
    #[test]
    fn a_2015_pads_imu_is_asked_back_while_it_reads_zero() {
        let mut f = filter(OPEN);
        f.imu_on.host_set(&[0, 0x87, 3, 0x30, 0x18, 0]);
        let mut live = classic(0);
        live[33] = 0x40; // gravity
        for r in [live, classic(0)] {
            for _ in 0..=ImuOn::ASK_AFTER {
                f.apply(&mut r.clone(), false);
            }
            let on = f.imu_on.take_owed();
            assert_eq!(on.is_some(), r[33] == 0);
        }
    }

    /// Report `id` with the right trackpad touched or clicked at `(x, y)` and an IMU sample.
    fn touched(id: u8, buttons: u32, (x, y): (i16, i16), clock: u8) -> [u8; 54] {
        let mut r = state(0, buttons);
        r[0] = id;
        let pads = if id == ID_STATE_TIMESTAMP { 26 } else { 24 };
        let words = [x, y, 500].map(i16::to_le_bytes).concat();
        r[30..34].fill(0);
        r[pads..pads + 6].copy_from_slice(&words);
        r[32] = clock;
        // Raw accelerometer X Y Z, then gyro: 1 g and 1000 °/s are half of full scale.
        let imu = [0, -16384, 16384, 16384, -8192, 0].map(i16::to_le_bytes);
        r[34..46].copy_from_slice(&imu.concat());
        r
    }

    /// One gated report through `f`, as the client sends it.
    fn typed(f: &mut Filter, r: &[u8]) -> Option<Vec<RichInput>> {
        let mut r = r.to_vec();
        assert!(f.apply(&mut r, false));
        let (_, events) = f.typed(3, &r)?;
        Some(events.into_iter().flatten().collect())
    }

    /// A host pad of the pad's own kind reads the report. Any other gets nothing raw, or a pad
    /// declared as another kind would lie dead there.
    #[test]
    fn a_report_goes_raw_only_to_a_pad_of_its_own_kind() {
        let kind = |row: &serde_json::Value, key: &str| {
            GamepadPref::from_u8(row[key].as_u64().expect("a kind") as u8)
        };
        for row in vectors()["reads_raw"].as_array().expect("reads_raw") {
            let r = match kind(row, "own") {
                GamepadPref::SteamController => classic(0).to_vec(),
                _ => state(1, 0).to_vec(),
            };
            let mut f = filter(OPEN);
            f.declare(Some(kind(row, "declared")), true);
            assert_eq!(f.typed(0, &r).is_none(), row["raw"], "{row}");
        }
        let mut f = filter(OPEN);
        assert!(f.typed(0, &state(1, 0)).is_none(), "nothing declared yet");
        f.declare(Some(GamepadPref::Xbox360), false);
        assert_eq!(typed(&mut f, &[0x43, 1, 2]), Some(vec![]), "battery");
    }

    #[test]
    fn trackpads_go_out_on_change_and_lift_where_they_were() {
        const TOUCH: u32 = 0x0020_0000;
        const CLICK: u32 = 0x0040_0000;
        for id in [ID_STATE, ID_STATE_BLE, ID_STATE_TIMESTAMP] {
            let mut f = filter(OPEN);
            f.declare(Some(GamepadPref::DualSense), false);
            let at = |touch, click, pressure| RichInput::TouchpadEx {
                pad: 3,
                surface: 2,
                finger: 0,
                touch,
                click,
                x: 100,
                y: -200,
                pressure,
            };
            let mut feed = |buttons, place| typed(&mut f, &touched(id, buttons, place, 0)).unwrap();
            assert_eq!(feed(0, (0, 0)), [], "nothing touched");
            assert_eq!(feed(TOUCH, (100, 200)), [at(true, false, 500)]);
            assert_eq!(feed(TOUCH, (100, 200)), [], "unchanged");
            assert_eq!(feed(TOUCH | CLICK, (100, 200)), [at(true, true, 500)]);
            assert_eq!(feed(0, (0, 0)), [at(false, false, 0)]);
            feed(TOUCH, (100, 200));
            f.gate.masked = true;
            let r = touched(id, TOUCH, (100, 200), 0);
            assert_eq!(typed(&mut f, &r), Some(vec![at(false, false, 0)]), "masked");
        }
    }

    /// The pad is asked for its IMU once, a moving clock sends each sample once, and an IMU that
    /// goes quiet stops the rotation.
    #[test]
    fn motion_goes_out_in_the_wires_axes() {
        let motion = |gyro, accel| {
            vec![RichInput::Motion {
                pad: 3,
                gyro,
                accel,
            }]
        };
        let moving = motion([20_000, 0, 10_000], [0, 10_000, 10_000]);
        for id in [ID_STATE, ID_STATE_BLE, ID_STATE_TIMESTAMP] {
            let mut f = filter(OPEN);
            f.declare(Some(GamepadPref::DualSense), true);
            assert_eq!(typed(&mut f, &touched(id, 0, (0, 0), 1)), Some(vec![]));
            typed(&mut f, &touched(id, 0, (0, 0), 2)); // the IMU gate may still hold this one
            let on = f.imu_on.take_owed().expect("asked at once");
            assert_eq!((on.len(), &on[..6]), (64, &[1, 0x87, 3, 0x30, 0x18, 0][..]));
            let next = touched(id, 0, (0, 0), 3);
            assert_eq!(typed(&mut f, &next), Some(moving.clone()));
            assert_eq!(typed(&mut f, &next), Some(vec![]), "the same sample");
            assert_eq!(f.imu_on.take_owed(), None);
            f.gate.masked = true;
            let stop = motion([0; 3], [0, 10_000, 10_000]);
            assert_eq!(typed(&mut f, &next), Some(stop), "masked");
            assert_eq!(typed(&mut f, &next), Some(vec![]), "once");
        }

        let mut f = filter(OPEN);
        f.declare(Some(GamepadPref::DualSense), true);
        let mut r = classic(0);
        r[28..40].copy_from_slice(&touched(ID_STATE, 0, (0, 0), 0)[34..46]);
        let rolled = motion([20_000, 0, -10_000], [0, 10_000, 10_000]);
        assert_eq!(typed(&mut f, &r), Some(rolled), "a 2015 pad");
        let on = f.imu_on.take_owed().expect("asked at once");
        assert_eq!((on.len(), &on[..6]), (65, &[0, 0x87, 3, 0x30, 0x18, 0][..]));

        let mut f = filter(OPEN);
        f.declare(Some(GamepadPref::Xbox360), false);
        assert_eq!(
            typed(&mut f, &touched(ID_STATE, 0, (0, 0), 1)),
            Some(vec![])
        );
        assert_eq!(
            f.imu_on.take_owed(),
            None,
            "no motion there: the IMU stays off"
        );
        assert!(f.declare(None, false), "its reports went out typed");
        assert!(!f.declare(None, false));
    }

    /// A raw report is play only with a button held: the IMU fills every one.
    #[test]
    fn only_a_held_button_counts_as_play() {
        let mut r = [0u8; 12];
        r[0] = ID_STATE;
        r[8] = 0x55;
        assert!(!holds_button(&r));
        r[3] = 1;
        assert!(holds_button(&r));
        assert!(!holds_button(&[ID_WIRELESS, 0, 1, 1, 1, 1]));
        assert!(!holds_button(&[ID_STATE, 0, 1]));
    }

    const OPEN: Sc2Gate = Sc2Gate {
        masked: false,
        system_local: false,
        chords: true,
    };

    fn vectors() -> serde_json::Value {
        let raw = include_str!("../../../../../clients/shared/sc2-vectors.json");
        serde_json::from_str(raw).expect("vector file parses")
    }

    fn state(ts: u32, buttons: u32) -> [u8; 54] {
        let mut r = [0u8; 54];
        r[0] = ID_STATE;
        r[1] = 7;
        r[2..6].copy_from_slice(&buttons.to_le_bytes());
        r[10] = 0x40; // left stick x
        r[30..34].copy_from_slice(&ts.to_le_bytes());
        r[36] = 0x11; // gyro
        r
    }

    fn filter(gate: Sc2Gate) -> Filter {
        Filter {
            gate,
            ..Filter::default()
        }
    }

    /// Buttons one report puts on the wire through `f`.
    fn sent(f: &mut Filter, gate: Sc2Gate, buttons: u32) -> u32 {
        f.gate = gate;
        let mut r = state(5, buttons);
        f.apply(&mut r, false);
        u32::from_le_bytes([r[2], r[3], r[4], r[5]])
    }

    /// A 2015 controller's state frame: version word, type, length, packet number, buttons.
    fn classic(buttons: u32) -> [u8; 64] {
        let mut r = [0u8; 64];
        r[..5].copy_from_slice(&[0x01, 0x00, CLASSIC_STATE, 0x3C, 9]);
        r[8..11].copy_from_slice(&buttons.to_le_bytes()[..3]);
        r[11] = 0x7F; // left trigger, the byte after the buttons
        r[16] = 0x40; // left pad or stick x
        r
    }

    /// The same gate on the 2015 pad's own bits. Its pad-touch flags are not buttons: they
    /// pass the ring chord and come back at once after a mask.
    #[test]
    fn a_2015_controller_is_gated_on_its_own_layout() {
        const A: u32 = 0x80;
        const SELECT: u32 = 0x1000;
        const STEAM: u32 = 0x2000;
        const LPAD_TOUCH: u32 = 0x08_0000;
        let buttons = |r: &[u8]| u32::from_le_bytes([r[8], r[9], r[10], 0]);
        let mut f = filter(OPEN);
        let mut r = classic(SELECT | LPAD_TOUCH);
        assert!(f.apply(&mut r, false));
        assert_eq!(buttons(&r), SELECT | LPAD_TOUCH);
        let mut r = classic(SELECT | A | LPAD_TOUCH);
        f.apply(&mut r, false);
        assert_eq!(buttons(&r), LPAD_TOUCH, "the chord report");
        assert_eq!((r[11], r[16]), (0x7F, 0x40), "trigger and pad untouched");

        f.gate.system_local = true;
        let mut r = classic(STEAM | 0x40);
        f.apply(&mut r, false);
        assert_eq!(buttons(&r), 0x40);

        f.gate.masked = true;
        let mut r = classic(A | LPAD_TOUCH);
        assert!(f.apply(&mut r, false));
        assert_eq!(r[..5], [0x01, 0x00, CLASSIC_STATE, 0x3C, 9]);
        assert!(r[8..].iter().all(|&b| b == 0));
        f.gate = OPEN;
        let mut r = classic(A | LPAD_TOUCH);
        f.apply(&mut r, false);
        assert_eq!(buttons(&r), LPAD_TOUCH, "A was held through the mask");

        assert!(holds_button(&classic(A)));
        assert!(!holds_button(&classic(0)));
        let mut edge = [0x01, 0x00, CLASSIC_WIRELESS, 0x01, 0x02];
        assert!(
            !f.apply(&mut edge, false),
            "a dongle's connect edge stays local"
        );
        assert!(
            f.apply(&mut [0x01, 0x00, 0x04, 0x0B, 0, 0], false),
            "battery status"
        );
    }

    #[test]
    fn classic_identity_requests_pack_and_carry_no_report_id() {
        let asked: Vec<_> = classic_identity_requests().collect();
        assert_eq!(asked.len(), 3);
        assert!(asked.iter().all(|r| r[0] == 0));
        let packed = crate::quic::pack_identity_replies(asked.iter().map(|r| (*r, *r)));
        assert_eq!(
            crate::quic::unpack_identity_replies(&packed).unwrap().len(),
            3
        );
    }

    #[test]
    fn identity_requests_name_their_own_lengths() {
        assert_eq!(identity_requests(false).count(), 8);
        let puck: Vec<_> = identity_requests(true).collect();
        assert_eq!(puck.len(), 12);
        for key in puck.iter().filter(|r| r[1] == 0xED) {
            assert_eq!(usize::from(key[2]), key.len() - 3, "{key:02X?}");
        }
        assert!(
            identity_requests(true).all(|r| r[1] != 0xB4),
            "slot state stays live"
        );
        let packed = crate::quic::pack_identity_replies(puck.iter().map(|r| (*r, *r)));
        let back = crate::quic::unpack_identity_replies(&packed).unwrap();
        assert_eq!(back.len(), 12);
        assert_eq!(back[8].0, puck[8]);
        assert!(crate::quic::unpack_identity_replies(&packed[..packed.len() - 1]).is_none());
        assert!(
            crate::quic::unpack_identity_replies(&[1, 0x83]).is_none(),
            "a request alone"
        );
    }

    #[test]
    fn gate_bits_round_trip() {
        assert_eq!(Sc2Gate::from_bits(0), Sc2Gate::default());
        let all = SC2_GATE_MASKED | SC2_GATE_SYSTEM_LOCAL | SC2_GATE_CHORDS;
        assert_eq!(
            Sc2Gate::from_bits(all | 0x80),
            Sc2Gate {
                masked: true,
                system_local: true,
                chords: true
            }
        );
    }

    /// The chord's Select is the bit the shared vectors map to wire Back.
    #[test]
    fn ring_select_is_the_shared_back_bit() {
        let file = vectors();
        let back = file["buttons"]
            .as_array()
            .expect("buttons")
            .iter()
            .find(|r| r["name"] == "back")
            .expect("back row");
        assert_eq!(u64::from(BTN_SELECT), back["sc2"].as_u64().unwrap());
    }

    /// `clients/shared/sc2-vectors.json`'s trace through one gate.
    #[test]
    fn imu_gate_matches_the_shared_trace() {
        let file = vectors();
        let mut gate = ImuGate::default();
        for (i, step) in file["imu_trace"]
            .as_array()
            .expect("imu_trace")
            .iter()
            .enumerate()
        {
            let len = step["len"].as_u64().unwrap() as usize;
            let mut r = vec![0u8; len];
            r[0] = step["id"].as_u64().unwrap() as u8;
            let ts = step["ts"].as_u64().unwrap() as u32;
            let imu = ImuGate::OFFSET..len.min(ImuGate::OFFSET + ImuGate::LEN);
            r[ImuGate::OFFSET..ImuGate::OFFSET + 4].copy_from_slice(&ts.to_le_bytes());
            r[ImuGate::OFFSET + 4..imu.end].fill(0x11);
            let before = r.clone();
            gate.apply(&mut r);
            if step["pass"].as_bool().unwrap() {
                assert_eq!(r, before, "step {i}");
            } else {
                assert!(r[imu].iter().all(|&b| b == 0), "step {i}");
            }
        }
    }

    #[test]
    fn frozen_imu_is_zeroed_and_a_moving_one_passes() {
        let mut f = filter(OPEN);
        let mut r = state(100, 0);
        assert!(f.apply(&mut r, false));
        assert_eq!(r[36], 0, "first sample is unproven");
        let mut r = state(100, 0);
        f.apply(&mut r, false);
        assert_eq!(r[36], 0, "frozen timestamp");
        let mut r = state(101, 0);
        f.apply(&mut r, false);
        assert_eq!(r[36], 0x11, "moving timestamp");
        for _ in 0..3 {
            let mut r = state(101, 0);
            f.apply(&mut r, false);
            assert_eq!(r[36], 0x11, "short repeats pass");
        }
        let mut r = state(101, 0);
        f.apply(&mut r, false);
        assert_eq!(r[36], 0, "fourth repeat freezes");
    }

    #[test]
    fn reset_forgets_the_old_pad_but_keeps_the_gate() {
        let mut f = filter(OPEN);
        let mut r = state(100, 0);
        f.apply(&mut r, false);
        let mut r = state(101, 0);
        f.apply(&mut r, false);
        assert_eq!(r[36], 0x11);
        f.declare(None, false);
        let mut r = state(102, 0);
        f.apply(&mut r, false);
        assert_eq!(r[36], 0, "first sample of the new pad is unproven");
        assert_eq!(f.gate, OPEN);
    }

    #[test]
    fn mask_neutralises_state_but_keeps_id_and_seq() {
        let mut f = filter(Sc2Gate {
            masked: true,
            ..OPEN
        });
        let mut r = state(5, 0x1);
        assert!(f.apply(&mut r, false));
        assert_eq!((r[0], r[1]), (ID_STATE, 7));
        assert!(r[2..].iter().all(|&b| b == 0));
    }

    /// The session's mask holds whatever the pad's own gate says.
    #[test]
    fn masked_input_neutralises_a_pad_with_an_open_gate() {
        let mut f = filter(OPEN);
        let mut put = |buttons: u32, masked: bool| {
            let mut r = state(5, buttons);
            f.apply(&mut r, masked);
            u32::from_le_bytes([r[2], r[3], r[4], r[5]])
        };
        assert_eq!(put(BTN_STEAM | BTN_A, true), 0);
        assert_eq!(put(BTN_A, false), 0, "still held");
        put(0, false);
        assert_eq!(put(BTN_A, false), BTN_A);
    }

    #[test]
    fn local_system_buttons_stay_off_the_wire() {
        let mut f = filter(Sc2Gate {
            system_local: true,
            ..OPEN
        });
        let mut r = state(5, BTN_STEAM | BTN_QAM | 0x1);
        f.apply(&mut r, false);
        assert_eq!(u32::from_le_bytes([r[2], r[3], r[4], r[5]]), 0x1);
        assert_eq!(r[10], 0x40);
    }

    #[test]
    fn wireless_status_and_empty_reports_never_reach_the_host() {
        let mut f = filter(OPEN);
        assert!(!f.apply(&mut [ID_WIRELESS, 0x01], false));
        assert!(!f.apply(&mut [ID_WIRELESS_X, 0x02], false));
        assert!(!f.apply(&mut [], false));
        assert!(f.apply(&mut [0x43, 80], false));
    }

    #[test]
    fn select_then_a_stays_off_the_wire_until_each_is_released() {
        let mut f = Filter::default();
        assert_eq!(sent(&mut f, OPEN, BTN_SELECT), BTN_SELECT);
        assert_eq!(
            sent(&mut f, OPEN, BTN_SELECT | BTN_A),
            0,
            "the chord report"
        );
        assert_eq!(sent(&mut f, OPEN, BTN_SELECT | BTN_A | 0x2), 0x2);
        assert_eq!(sent(&mut f, OPEN, BTN_A), 0, "A outlives Select");
        assert_eq!(sent(&mut f, OPEN, 0), 0);
        assert_eq!(sent(&mut f, OPEN, BTN_A), BTN_A, "a fresh press goes out");
    }

    #[test]
    fn a_then_select_or_no_listener_is_no_chord() {
        let mut f = Filter::default();
        sent(&mut f, OPEN, BTN_A);
        assert_eq!(sent(&mut f, OPEN, BTN_A | BTN_SELECT), BTN_A | BTN_SELECT);
        let deaf = Sc2Gate {
            chords: false,
            ..OPEN
        };
        let mut f = Filter::default();
        sent(&mut f, deaf, BTN_SELECT);
        assert_eq!(sent(&mut f, deaf, BTN_SELECT | BTN_A), BTN_SELECT | BTN_A);
    }

    /// The ring closes on A; the host must not see that A pressed again.
    #[test]
    fn a_button_held_through_the_mask_stays_off_until_released() {
        let mut f = Filter::default();
        let masked = Sc2Gate {
            masked: true,
            ..OPEN
        };
        sent(&mut f, masked, BTN_A);
        assert_eq!(sent(&mut f, OPEN, BTN_A), 0);
        assert_eq!(sent(&mut f, OPEN, 0), 0);
        assert_eq!(sent(&mut f, OPEN, BTN_A), BTN_A);
    }
}
