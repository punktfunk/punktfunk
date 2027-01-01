//! `quic` client connector: the connection handle and the wire vocabulary its calls
//! share. Items marked `#[cfg(feature = "quic")]` sit under `PUNKTFUNK_FEATURE_QUIC` in the
//! header; the plain `pub const`s here do not.

// Declaration order is header order, as in `lib.rs`; blank lines keep rustfmt from sorting.
mod connect;

mod planes;

mod pad;

mod video;

mod screens;

mod input;

mod host;

mod clipboard;

mod files;

mod control;

mod au_memory;

mod mgmt;

mod vr;

pub use au_memory::*;
pub use clipboard::*;
pub use connect::*;
pub use control::*;
pub use files::*;
#[cfg(feature = "quic")]
pub use host::*;
#[cfg(feature = "quic")]
pub use input::*;
#[cfg(feature = "quic")]
pub use mgmt::*;
pub use pad::*;
#[cfg(feature = "quic")]
pub use planes::*;
#[cfg(feature = "quic")]
pub use screens::*;
pub use video::*;
pub use vr::*;

#[cfg(feature = "quic")]
use crate::*;

/// Live `punktfunk/2` connection (one QUIC connection and its media, pumped on internal threads).
/// One puller thread per plane; never two threads on the same plane.
#[cfg(feature = "quic")]
pub struct PunktfunkConnection {
    inner: punktfunk_core::client::NativeClient,
    /// Last `next_au` payload. Pointer valid until the next video pull.
    last: std::sync::Mutex<Option<punktfunk_core::session::Frame>>,
    /// Last `next_screen_au` payload of screens 1 to 3. Each pointer valid until that screen's
    /// next pull.
    last_screens: std::sync::Mutex<[Option<punktfunk_core::session::Frame>; 3]>,
    /// Last `next_audio` payload. Independent of the video slot.
    last_audio: std::sync::Mutex<Option<punktfunk_core::client::AudioPacket>>,
    /// In-core PCM decode. Returned pointer valid until the next PCM call.
    audio_pcm: std::sync::Mutex<AudioPcmState>,
    /// In-core decode of one DualSense's sound. Returned pointer valid until the next pad PCM call.
    pad_pcm: std::sync::Mutex<PadPcmState>,
    /// Last clipboard payload. Pointer valid until the next `next_clipboard`.
    last_clip: std::sync::Mutex<Option<Vec<u8>>>,
    /// The words of the last `Ended` file event. Pointers valid until the next
    /// `next_file_event`.
    last_file: std::sync::Mutex<files::FileWords>,
    /// The records of the last list of the host's copied files. Valid until the next
    /// `clipboard_files_list`.
    last_list: std::sync::Mutex<Option<Vec<u8>>>,
    /// Last cursor RGBA. Pointer valid until the next cursor-shape call.
    last_cursor_shape: std::sync::Mutex<Option<punktfunk_core::quic::CursorShape>>,
    /// Stats overlay window as last drained; `hud_text` formats it at any tier.
    hud_snap: std::sync::Mutex<punktfunk_core::hud::StatsSnapshot>,
}

// Plane pullers and the demo host's callers use these handles from several threads at once.
#[cfg(feature = "quic")]
const _: fn() = || {
    fn shared<T: Send + Sync>() {}
    shared::<PunktfunkConnection>();
    shared::<PunktfunkDemoHost>();
};

/// `PunktfunkHidOutput::kind`: lightbar RGB (`r`/`g`/`b` valid).
pub const PUNKTFUNK_HIDOUT_LED: u8 = 1;
/// `PunktfunkHidOutput::kind`: player-indicator LEDs (`player_bits` valid, low 5 bits).
pub const PUNKTFUNK_HIDOUT_PLAYER_LEDS: u8 = 2;
/// `PunktfunkHidOutput::kind`: one adaptive-trigger effect (`which` + `effect`/`effect_len` valid).
pub const PUNKTFUNK_HIDOUT_TRIGGER: u8 = 3;
/// Trackpad haptic pulse. `which` = side (0 right, 1 left); `effect[0..6]` =
/// amplitude/period/count as LE `u16`, `effect_len = 6`. Drop if no coils.
pub const PUNKTFUNK_HIDOUT_TRACKPAD_HAPTIC: u8 = 4;
/// DS5 audio-control region. Samples arrive via [`punktfunk_connection_next_pad_audio`].
/// `which` = flags; `effect[0..6]` = report bytes 5..=10; `effect_len = 6`. Change-only.
pub const PUNKTFUNK_HIDOUT_AUDIO_CTL: u8 = 5;
/// Raw hidraw report to replay (`HidRaw`). `hid_kind` + `raw`/`raw_len` valid.
/// The Steam Controller, Steam Controller 2, Puck and Switch Pro backends emit these.
pub const PUNKTFUNK_HIDOUT_HID_RAW: u8 = 6;
/// `PunktfunkHidOutput::kind`: DualSense microphone-mute LED. `which` = mode (0 off, 1 on,
/// 2 pulse).
pub const PUNKTFUNK_HIDOUT_MIC_LED: u8 = 7;
/// Capacity of `PunktfunkHidOutput::effect` (DualSense trigger parameter block).
pub const PUNKTFUNK_HID_EFFECT_MAX: u8 = 11;
// The wire clamps a trigger effect to this length; `effect` must hold it whole.
const _: () =
    assert!(PUNKTFUNK_HID_EFFECT_MAX as usize == punktfunk_core::quic::TRIGGER_EFFECT_MAX);

/// HID-output feedback from the host virtual pad ([`punktfunk_connection_next_hidout`]).
/// `kind` selects which fields to replay on the physical controller.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PunktfunkHidOutput {
    /// One of `PUNKTFUNK_HIDOUT_*`.
    pub kind: u8,
    /// Gamepad index.
    pub pad: u8,
    /// LED: lightbar red.
    pub r: u8,
    /// LED: lightbar green.
    pub g: u8,
    /// LED: lightbar blue.
    pub b: u8,
    /// PlayerLeds: lit player indicators (low 5 bits).
    pub player_bits: u8,
    /// Trigger: 0 = L2, 1 = R2.
    pub which: u8,
    /// Trigger: number of valid bytes in `effect` (≤ `PUNKTFUNK_HID_EFFECT_MAX`).
    pub effect_len: u8,
    /// DualSense trigger parameter block. Length is [`PUNKTFUNK_HID_EFFECT_MAX`], not a second `11`.
    pub effect: [u8; PUNKTFUNK_HID_EFFECT_MAX as usize],
    /// HidRaw channel: `PUNKTFUNK_HID_RAW_OUTPUT` or `PUNKTFUNK_HID_RAW_FEATURE`.
    pub hid_kind: u8,
    /// HidRaw: number of valid bytes in `raw` (≤ `PUNKTFUNK_HID_REPORT_MAX`).
    pub raw_len: u8,
    /// HidRaw report, id byte first. Feature frames may be zero-padded; sized off `HID_REPORT_MAX`.
    pub raw: [u8; punktfunk_core::quic::HID_REPORT_MAX],
}

#[cfg(feature = "quic")]
impl PunktfunkHidOutput {
    /// Map every [`HidOutput`](punktfunk_core::quic::HidOutput) variant. `HidRaw` uses `raw`/`hid_kind`.
    fn from_hid(h: &punktfunk_core::quic::HidOutput) -> PunktfunkHidOutput {
        use punktfunk_core::quic::HidOutput;
        let mut out = PunktfunkHidOutput {
            kind: 0,
            pad: 0,
            r: 0,
            g: 0,
            b: 0,
            player_bits: 0,
            which: 0,
            effect_len: 0,
            effect: [0u8; 11],
            hid_kind: 0,
            raw_len: 0,
            raw: [0u8; punktfunk_core::quic::HID_REPORT_MAX],
        };
        match h {
            HidOutput::Led { pad, r, g, b } => {
                out.kind = PUNKTFUNK_HIDOUT_LED;
                out.pad = *pad;
                out.r = *r;
                out.g = *g;
                out.b = *b;
            }
            HidOutput::PlayerLeds { pad, bits } => {
                out.kind = PUNKTFUNK_HIDOUT_PLAYER_LEDS;
                out.pad = *pad;
                out.player_bits = *bits;
            }
            HidOutput::Trigger { pad, which, effect } => {
                out.kind = PUNKTFUNK_HIDOUT_TRIGGER;
                out.pad = *pad;
                out.which = *which;
                let n = effect.len().min(out.effect.len());
                out.effect[..n].copy_from_slice(&effect[..n]);
                out.effect_len = n as u8;
            }
            HidOutput::TrackpadHaptic {
                pad,
                side,
                amplitude,
                period,
                count,
            } => {
                // No size guard: pack into `which` + `effect[0..6]` LE, `effect_len = 6`.
                out.kind = PUNKTFUNK_HIDOUT_TRACKPAD_HAPTIC;
                out.pad = *pad;
                out.which = *side;
                out.effect[0..2].copy_from_slice(&amplitude.to_le_bytes());
                out.effect[2..4].copy_from_slice(&period.to_le_bytes());
                out.effect[4..6].copy_from_slice(&count.to_le_bytes());
                out.effect_len = 6;
            }
            HidOutput::HidRaw { pad, kind, data } => {
                out.kind = PUNKTFUNK_HIDOUT_HID_RAW;
                out.pad = *pad;
                out.hid_kind = *kind;
                // `decode` already bounds; clamp so a local oversize cannot overrun `raw`.
                let n = data.len().min(out.raw.len());
                out.raw[..n].copy_from_slice(&data[..n]);
                out.raw_len = n as u8;
            }
            HidOutput::AudioCtl { pad, flags, raw } => {
                // Same pack as TrackpadHaptic. `pad as u8` is lossless: decode rejects ≥ MAX_PADS.
                out.kind = PUNKTFUNK_HIDOUT_AUDIO_CTL;
                out.pad = *pad as u8;
                out.which = *flags;
                out.effect[0..6].copy_from_slice(raw);
                out.effect_len = 6;
            }
            HidOutput::MicLed { pad, mode } => {
                out.kind = PUNKTFUNK_HIDOUT_MIC_LED;
                out.pad = *pad;
                out.which = *mode;
            }
        }
        out
    }
}

/// `PunktfunkRichInput::kind`: a touchpad contact (`finger`/`active`/`x`/`y` valid).
pub const PUNKTFUNK_RICH_TOUCHPAD: u8 = 1;
/// `PunktfunkRichInput::kind`: a motion sample (`gyro`/`accel` valid).
pub const PUNKTFUNK_RICH_MOTION: u8 = 2;
/// `RichInput::TouchpadEx` on the wire: surface (0 single / 1 Steam-left / 2
/// Steam-right) plus click + pressure. C send path is size-prefixed
/// `PunktfunkRichInputEx` via `punktfunk_connection_send_rich_input2`.
pub const PUNKTFUNK_RICH_TOUCHPAD_EX: u8 = 3;
/// `RichInput::HidReport` on the wire (`[0xCC][0x04][pad][len][data…]`): raw HID
/// input for the host as-is pad (`PUNKTFUNK_GAMEPAD_STEAMCONTROLLER2`). C clients
/// send via [`punktfunk_connection_send_hid_report`], never by building the datagram.
pub const PUNKTFUNK_RICH_HID_REPORT: u8 = 4;

/// [`punktfunk_connection_set_sc2_gate`] bit: the client's overlay owns the pad. Its raw state
/// goes out neutral, and a button held now stays off the wire until it is released.
pub const PUNKTFUNK_SC2_GATE_MASKED: u32 = 1;
/// [`punktfunk_connection_set_sc2_gate`] bit: Steam and QAM stay with the client.
pub const PUNKTFUNK_SC2_GATE_SYSTEM_LOCAL: u32 = 2;
/// [`punktfunk_connection_set_sc2_gate`] bit: the client opens its ring on Select then A, so
/// that chord stays off the wire.
pub const PUNKTFUNK_SC2_GATE_CHORDS: u32 = 4;

/// One rich client→host input for the host virtual DualSense
/// ([`punktfunk_connection_send_rich_input`]): touchpad contact or motion sample.
/// Set `kind` and the matching fields; the others are ignored.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PunktfunkRichInput {
    /// One of `PUNKTFUNK_RICH_*`.
    pub kind: u8,
    /// Gamepad index.
    pub pad: u8,
    /// Touchpad: contact id (0 or 1).
    pub finger: u8,
    /// Touchpad: 1 = finger down, 0 = lifted.
    pub active: u8,
    /// Touchpad: normalized x, 0..=65535 across the touchpad.
    pub x: u16,
    /// Touchpad: normalized y, 0..=65535 across the touchpad.
    pub y: u16,
    /// Motion: gyro (pitch, yaw, roll), raw signed-16.
    pub gyro: [i16; 3],
    /// Motion: accelerometer (x, y, z), raw signed-16.
    pub accel: [i16; 3],
}

#[cfg(feature = "quic")]
impl PunktfunkRichInput {
    fn to_rich(self) -> Option<punktfunk_core::quic::RichInput> {
        use punktfunk_core::quic::RichInput;
        match self.kind {
            PUNKTFUNK_RICH_TOUCHPAD => Some(RichInput::Touchpad {
                pad: self.pad,
                finger: self.finger,
                active: self.active != 0,
                x: self.x,
                y: self.y,
            }),
            PUNKTFUNK_RICH_MOTION => Some(RichInput::Motion {
                pad: self.pad,
                gyro: self.gyro,
                accel: self.accel,
            }),
            _ => None,
        }
    }
}

/// Superset of [`PunktfunkRichInput`] for `TouchpadEx` (second pad, click, signed
/// coords, pressure). Set `struct_size = sizeof(PunktfunkRichInputEx)`.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PunktfunkRichInputEx {
    /// Must equal `sizeof(PunktfunkRichInputEx)`.
    pub struct_size: u32,
    /// One of `PUNKTFUNK_RICH_*` (`TOUCHPAD` / `MOTION` / `TOUCHPAD_EX`).
    pub kind: u8,
    /// Gamepad index.
    pub pad: u8,
    /// Touchpad/TouchpadEx: contact id.
    pub finger: u8,
    /// Touchpad/TouchpadEx: 1 = finger down / touching, 0 = lifted.
    pub active: u8,
    /// TouchpadEx: surface — 0 = single/DualSense, 1 = Steam left pad, 2 = Steam right pad.
    pub surface: u8,
    /// TouchpadEx: 1 = the pad is physically clicked, distinct from a touch contact.
    pub click: u8,
    /// Reserved for alignment; set to 0.
    pub _reserved: [u8; 2],
    /// TouchpadEx: x, **signed**, centred at 0 (Steam report convention). For a
    /// `TOUCHPAD` kind through this struct, store the unsigned `0..=65535` bits.
    pub x: i16,
    /// TouchpadEx: y, signed, centred at 0.
    pub y: i16,
    /// TouchpadEx: contact pressure (`0` if the surface has no force sensor).
    pub pressure: u16,
    /// Motion: gyro (pitch, yaw, roll), raw signed-16.
    pub gyro: [i16; 3],
    /// Motion: accelerometer (x, y, z), raw signed-16.
    pub accel: [i16; 3],
}

#[cfg(feature = "quic")]
impl PunktfunkRichInputEx {
    fn to_rich(self) -> Option<punktfunk_core::quic::RichInput> {
        use punktfunk_core::quic::RichInput;
        match self.kind {
            PUNKTFUNK_RICH_TOUCHPAD_EX => Some(RichInput::TouchpadEx {
                pad: self.pad,
                surface: self.surface,
                finger: self.finger,
                touch: self.active != 0,
                click: self.click != 0,
                x: self.x,
                y: self.y,
                pressure: self.pressure,
            }),
            PUNKTFUNK_RICH_MOTION => Some(RichInput::Motion {
                pad: self.pad,
                gyro: self.gyro,
                accel: self.accel,
            }),
            PUNKTFUNK_RICH_TOUCHPAD => Some(RichInput::Touchpad {
                pad: self.pad,
                finger: self.finger,
                active: self.active != 0,
                x: self.x as u16,
                y: self.y as u16,
            }),
            _ => None,
        }
    }
}

/// [`PunktfunkPenSample::tool`]: the pen tip.
pub const PUNKTFUNK_PEN_TOOL_PEN: u8 = 0;
/// [`PunktfunkPenSample::tool`]: the eraser. Client-side mode — no hardware eraser
/// end; squeeze/double-tap mapping usually drives this.
pub const PUNKTFUNK_PEN_TOOL_ERASER: u8 = 1;
/// Longest profile id, in bytes, that [`PunktfunkConnectOpts::profile_id`] sends and
/// [`punktfunk_connection_profile`] writes (before the NUL).
pub const PUNKTFUNK_PROFILE_ID_MAX: usize = 64;

/// Full stylus state at one instant ([`punktfunk_connection_send_pen`];
/// `design/pen-tablet-input.md`). Fill every field (`*_UNKNOWN` if missing); the
/// host diffs samples. `x`/`y` are `0.0..=1.0` in video-frame space.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PunktfunkPenSample {
    /// Normalized `0.0..=1.0` across the video frame. Must be finite.
    pub x: f32,
    /// Normalized `0.0..=1.0` across the video frame. Must be finite.
    pub y: f32,
    /// Tip force, `0..=65535` full scale (`0` while hovering).
    pub pressure: u16,
    /// Hover distance `0..=65534` (0 = at the hover floor), or `PUNKTFUNK_PEN_DISTANCE_UNKNOWN`.
    pub distance: u16,
    /// The direction the pen's top (cap end) leans, degrees `0..=359` clockwise from screen-up, or
    /// `PUNKTFUNK_PEN_ANGLE_UNKNOWN`. A platform angle for where the tip points needs 180 added.
    pub azimuth_deg: u16,
    /// Barrel roll, degrees `0..=359` clockwise seen from the cap end, or
    /// `PUNKTFUNK_PEN_ANGLE_UNKNOWN`. Apple Pencil Pro's `rollAngle` turns the other way.
    pub roll_deg: u16,
    /// µs since the previous sample in the same call (`0` for the first) — coalesced
    /// capture spacing.
    pub dt_us: u16,
    /// Bitfield of `PUNKTFUNK_PEN_*` state bits. Unknown bits are rejected (`InvalidArg`).
    pub state: u8,
    /// `PUNKTFUNK_PEN_TOOL_PEN` or `PUNKTFUNK_PEN_TOOL_ERASER`.
    pub tool: u8,
    /// Tilt from the surface normal, degrees `0..=90`, or `PUNKTFUNK_PEN_TILT_UNKNOWN`.
    pub tilt_deg: u8,
    /// Set to 0.
    pub _reserved: [u8; 3],
}

#[cfg(feature = "quic")]
impl PunktfunkPenSample {
    /// `None` = invalid field (non-finite coordinate, unknown state bit, unknown tool).
    /// Embedder input is validated strictly, unlike the loss-tolerant wire decode.
    fn to_sample(self) -> Option<punktfunk_core::quic::PenSample> {
        use punktfunk_core::quic as q;
        let known = q::PEN_IN_RANGE | q::PEN_TOUCHING | q::PEN_BARREL1 | q::PEN_BARREL2;
        if !self.x.is_finite() || !self.y.is_finite() || self.state & !known != 0 {
            return None;
        }
        let tool = match self.tool {
            PUNKTFUNK_PEN_TOOL_PEN => q::PenTool::Pen,
            PUNKTFUNK_PEN_TOOL_ERASER => q::PenTool::Eraser,
            _ => return None,
        };
        Some(q::PenSample {
            state: self.state,
            tool,
            x: self.x,
            y: self.y,
            pressure: self.pressure,
            distance: self.distance,
            tilt_deg: self.tilt_deg,
            azimuth_deg: self.azimuth_deg,
            roll_deg: self.roll_deg,
            dt_us: self.dt_us,
        })
    }
}

/// [`PunktfunkTouchpadContact::state`] bit: the finger touches the surface.
pub const PUNKTFUNK_TOUCHPAD_TIP: u8 = 0x01;
/// [`PunktfunkTouchpadContact::state`] bit: a real finger. Clear it for one frame, then lift
/// the contact, to take a gesture back: the host treats the contact as accidental.
pub const PUNKTFUNK_TOUCHPAD_CONFIDENT: u8 = 0x02;
/// Most contacts in one [`PunktfunkTouchpadFrame`].
pub const PUNKTFUNK_TOUCHPAD_MAX_CONTACTS: u32 = 5;
/// Highest [`PunktfunkTouchpadContact::id`].
pub const PUNKTFUNK_TOUCHPAD_MAX_ID: u8 = 31;
/// [`punktfunk_connection_send_touchpad_pinch`] phase: the pinch starts.
pub const PUNKTFUNK_PINCH_BEGIN: u8 = 0;
/// [`punktfunk_connection_send_touchpad_pinch`] phase: the pinch moves.
pub const PUNKTFUNK_PINCH_UPDATE: u8 = 1;
/// [`punktfunk_connection_send_touchpad_pinch`] phase: the pinch ends or is cancelled.
pub const PUNKTFUNK_PINCH_END: u8 = 2;

/// One finger on the client's touchpad surface.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PunktfunkTouchpadContact {
    /// Stable for the life of the contact, `0..=PUNKTFUNK_TOUCHPAD_MAX_ID`, unique in a frame.
    pub id: u8,
    /// `PUNKTFUNK_TOUCHPAD_*` bits. Unknown bits are rejected (`InvalidArg`).
    pub state: u8,
    /// `0..=65535` across the surface, origin top-left.
    pub x: u16,
    /// `0..=65535` down the surface.
    pub y: u16,
}

/// The whole touchpad at one instant ([`punktfunk_connection_send_touchpad`]). A contact
/// absent from a frame has lifted.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PunktfunkTouchpadFrame {
    /// The surface in tenths of a millimetre; `0` is unknown and the host assumes 100 × 60 mm.
    pub width_dmm: u16,
    pub height_dmm: u16,
    /// `1` while the pad's button is pressed, else `0`.
    pub button: u8,
    /// Contacts in `contacts`, `0..=PUNKTFUNK_TOUCHPAD_MAX_CONTACTS`.
    pub count: u8,
    pub contacts: [PunktfunkTouchpadContact; 5],
}

#[cfg(feature = "quic")]
impl PunktfunkTouchpadFrame {
    /// `None` on a count above five or an unknown state bit. Core checks the ids.
    fn to_contacts(self) -> Option<(usize, [punktfunk_core::quic::TouchpadContact; 5])> {
        let known = PUNKTFUNK_TOUCHPAD_TIP | PUNKTFUNK_TOUCHPAD_CONFIDENT;
        let n = usize::from(self.count);
        let raw = self.contacts.get(..n)?;
        let mut out = [punktfunk_core::quic::TouchpadContact::default(); 5];
        for (slot, c) in out.iter_mut().zip(raw) {
            if c.state & !known != 0 {
                return None;
            }
            *slot = punktfunk_core::quic::TouchpadContact {
                id: c.id,
                tip: c.state & PUNKTFUNK_TOUCHPAD_TIP != 0,
                confident: c.state & PUNKTFUNK_TOUCHPAD_CONFIDENT != 0,
                x: c.x,
                y: c.y,
            };
        }
        Some((n, out))
    }
}

/// One touch on a touch surface ([`punktfunk_connection_touchpad_surface`]).
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PunktfunkSurfaceTouch {
    /// The platform's identity for the touch, stable while it is down.
    pub id: u64,
    /// `0.0..=1.0` across the surface, origin top-left. Must be finite; outside values clamp.
    pub x: f32,
    /// `0.0..=1.0` down the surface.
    pub y: f32,
}

/// Compositor preference for [`punktfunk_connect_ex`]. `AUTO` lets the host pick.
/// A concrete value is honored only if that backend is available now; else auto-detect.
/// Resolved choice is on `Welcome`.
pub const PUNKTFUNK_COMPOSITOR_AUTO: u32 = 0;
/// KWin / KDE Plasma.
pub const PUNKTFUNK_COMPOSITOR_KWIN: u32 = 1;
/// wlroots (Sway). Older clients sent it for Hyprland too; the host still honors that.
pub const PUNKTFUNK_COMPOSITOR_WLROOTS: u32 = 2;
/// Mutter / GNOME.
pub const PUNKTFUNK_COMPOSITOR_MUTTER: u32 = 3;
/// gamescope (spawned nested).
pub const PUNKTFUNK_COMPOSITOR_GAMESCOPE: u32 = 4;
/// Hyprland.
pub const PUNKTFUNK_COMPOSITOR_HYPRLAND: u32 = 5;
/// A Windows host's virtual display. Only ever resolved, never requested.
pub const PUNKTFUNK_COMPOSITOR_WINDOWS: u32 = 6;
/// niri (the biri fork, which adds virtual outputs).
pub const PUNKTFUNK_COMPOSITOR_NIRI: u32 = 7;
/// Umbriel, Noctalia's wlroots compositor, which creates virtual outputs.
pub const PUNKTFUNK_COMPOSITOR_UMBRIEL: u32 = 8;
/// mango, a dwl-based wlroots compositor, which creates named headless outputs.
pub const PUNKTFUNK_COMPOSITOR_MANGO: u32 = 9;
/// Aqueous, a River fork on wlroots, which creates virtual outputs at runtime.
pub const PUNKTFUNK_COMPOSITOR_AQUEOUS: u32 = 10;

/// Gamepad-backend preference for [`punktfunk_connect_ex2`]: which virtual pad
/// the host creates. Precedence: client choice > `PUNKTFUNK_GAMEPAD` env > X-Box 360.
/// `AUTO` (or unrecognized) = host decides. Resolved via [`punktfunk_connection_gamepad`].
/// Which hosts take which kind: `pick_gamepad` in punktfunk-host.
pub const PUNKTFUNK_GAMEPAD_AUTO: u32 = 0;
/// uinput X-Box 360 pad (default — every game speaks XInput).
pub const PUNKTFUNK_GAMEPAD_XBOX360: u32 = 1;
/// UHID DualSense (`hid-playstation`): adaptive triggers, lightbar, touchpad, motion.
/// Feedback on [`punktfunk_connection_next_hidout`]. Linux UHID / Windows UMDF; else X-Box 360.
pub const PUNKTFUNK_GAMEPAD_DUALSENSE: u32 = 2;
/// X-Box One/Series identity on the 360 backend (glyphs). No impulse-trigger rumble:
/// evdev `FF_RUMBLE` has two magnitudes. Windows HID Xbox can; see `next_rumble_cmd2`.
pub const PUNKTFUNK_GAMEPAD_XBOXONE: u32 = 3;
/// UHID DualShock 4 (`hid-playstation`): lightbar, touchpad, motion, rumble.
/// Rich-input + HID-output planes, no adaptive triggers / player LEDs / mute.
/// Linux UHID / Windows UMDF; else X-Box 360.
pub const PUNKTFUNK_GAMEPAD_DUALSHOCK4: u32 = 4;
/// Classic Steam Controller (`hid-steam` on Linux): one stick + dual trackpads + two
/// grip paddles. Linux and Windows hosts; else Xbox 360.
pub const PUNKTFUNK_GAMEPAD_STEAMCONTROLLER: u32 = 5;
/// Steam Deck controller: four back grips, both trackpads, IMU. Steam Input
/// re-grabs with native glyphs when Steam runs on the host. Linux/Windows; else X-Box 360.
pub const PUNKTFUNK_GAMEPAD_STEAMDECK: u32 = 6;
/// DualSense Edge: DualSense plus two back buttons + two Fn buttons, so client
/// paddles land on native slots. Linux UHID / Windows UMDF; else X-Box 360.
pub const PUNKTFUNK_GAMEPAD_DUALSENSEEDGE: u32 = 7;
/// Nintendo Switch Pro: Nintendo glyphs + positional layout, gyro/accel, HD rumble.
/// Linux UHID `hid-nintendo` / Windows UMDF; else X-Box 360.
pub const PUNKTFUNK_GAMEPAD_SWITCHPRO: u32 = 8;
/// Steam Controller 2 as-is passthrough. Linux (usbip, UHID fallback) / Windows; else X-Box 360.
pub const PUNKTFUNK_GAMEPAD_STEAMCONTROLLER2: u32 = 9;
/// Steam Controller Puck dongle: native seven-interface topology, four slots.
/// For capture clients that own the physical Puck; wired/BLE SC2 stays `STEAMCONTROLLER2`.
pub const PUNKTFUNK_GAMEPAD_STEAMCONTROLLER2_PUCK: u32 = 10;
/// Xbox Elite identity. Linux hosts carry the paddles; Windows hosts drop them.
pub const PUNKTFUNK_GAMEPAD_XBOXELITE: u32 = 11;
/// 8BitDo Ultimate 2 Wireless (`2DC8:6012`): L4/R4, back paddles, gyro.
pub const PUNKTFUNK_GAMEPAD_8BITDO_ULTIMATE2: u32 = 12;
/// 8BitDo Pro 2 (`2DC8:6003`): back paddles, gyro.
pub const PUNKTFUNK_GAMEPAD_8BITDO_PRO2: u32 = 13;
/// 8BitDo Pro 3 (`2DC8:6009`): L4/R4, back paddles, gyro.
pub const PUNKTFUNK_GAMEPAD_8BITDO_PRO3: u32 = 14;
/// Wireless HORIPAD for Steam (`0F0D:01AB`): rear buttons, gyro.
pub const PUNKTFUNK_GAMEPAD_HORIPAD_STEAM: u32 = 15;
/// Joy-Con pair (`057E:2006` + `2007`): SL/SR as paddles, gyro.
pub const PUNKTFUNK_GAMEPAD_JOYCON_PAIR: u32 = 16;
/// Switch 2 Pro Controller (`057E:2069`): GL/GR, gyro. Linux hosts only (usbip).
pub const PUNKTFUNK_GAMEPAD_SWITCH2_PRO: u32 = 17;
/// Switch 2 GameCube controller (`057E:2073`): analog triggers. Linux hosts only (usbip).
pub const PUNKTFUNK_GAMEPAD_SWITCH2_GAMECUBE: u32 = 18;
/// Razer Kishi V2 or V2 Pro. Every host builds its Xbox Elite pad.
pub const PUNKTFUNK_GAMEPAD_RAZER_KISHI_V2: u32 = 19;
/// Razer Kishi V3 (`1532:0721`): two back buttons. Every host builds its Xbox Elite pad.
pub const PUNKTFUNK_GAMEPAD_RAZER_KISHI_V3: u32 = 20;
/// Razer Kishi V3 Pro or V3 Pro XL (`1532:0724`). Every host builds its Xbox Elite pad.
pub const PUNKTFUNK_GAMEPAD_RAZER_KISHI_V3_PRO: u32 = 21;
/// Razer Kishi Ultra (`1532:071A`). Every host builds its Xbox Elite pad.
pub const PUNKTFUNK_GAMEPAD_RAZER_KISHI_ULTRA: u32 = 22;

/// [`punktfunk_connection_set_pad_audio_caps`] bit: the pad renders the HAPTICS stream
/// (DualSense voice coils).
pub const PUNKTFUNK_PAD_AUDIO_CAP_HAPTICS: u8 = 0x01;
/// [`punktfunk_connection_set_pad_audio_caps`] bit: the pad renders the SPEAKER stream.
pub const PUNKTFUNK_PAD_AUDIO_CAP_SPEAKER: u8 = 0x02;

// ABI cap bits must match the wire constants.
#[cfg(feature = "quic")]
const _: () = {
    // Setter cap bits are arrival flags 8/9 shifted down.
    assert!(
        (PUNKTFUNK_PAD_AUDIO_CAP_HAPTICS as u32) << 8
            == punktfunk_core::input::ARRIVAL_FLAG_PAD_AUDIO_HAPTICS
    );
    assert!(
        (PUNKTFUNK_PAD_AUDIO_CAP_SPEAKER as u32) << 8
            == punktfunk_core::input::ARRIVAL_FLAG_PAD_AUDIO_SPEAKER
    );
    assert!(PUNKTFUNK_SC2_GATE_MASKED == punktfunk_core::client::SC2_GATE_MASKED);
    assert!(PUNKTFUNK_SC2_GATE_SYSTEM_LOCAL == punktfunk_core::client::SC2_GATE_SYSTEM_LOCAL);
    assert!(PUNKTFUNK_SC2_GATE_CHORDS == punktfunk_core::client::SC2_GATE_CHORDS);
};

// No `struct_size`: growing these corrupts old callers. Additive kinds must not
// grow them; a deliberate widen needs an [`punktfunk_core::ABI_VERSION`] bump. RichInput
// is frozen at 20. HidOutput is 19 + 2 + `HID_REPORT_MAX`.
#[cfg(feature = "quic")]
const _: () = {
    assert!(core::mem::size_of::<PunktfunkRichInput>() == 20);
    assert!(
        core::mem::size_of::<PunktfunkHidOutput>() == 19 + 2 + punktfunk_core::quic::HID_REPORT_MAX
    );
};

#[cfg(test)]
mod compositor_constants {
    use super::*;
    use punktfunk_core::config::CompositorPref;

    /// Each `PUNKTFUNK_COMPOSITOR_*` constant is its row's wire byte. The `match` has no
    /// wildcard, so a row without a constant stops the build.
    #[test]
    fn ffi_constants_cover_every_pref() {
        for &pref in CompositorPref::ALL {
            let constant = match pref {
                CompositorPref::Auto => PUNKTFUNK_COMPOSITOR_AUTO,
                CompositorPref::Kwin => PUNKTFUNK_COMPOSITOR_KWIN,
                CompositorPref::Wlroots => PUNKTFUNK_COMPOSITOR_WLROOTS,
                CompositorPref::Mutter => PUNKTFUNK_COMPOSITOR_MUTTER,
                CompositorPref::Gamescope => PUNKTFUNK_COMPOSITOR_GAMESCOPE,
                CompositorPref::Hyprland => PUNKTFUNK_COMPOSITOR_HYPRLAND,
                CompositorPref::Windows => PUNKTFUNK_COMPOSITOR_WINDOWS,
                CompositorPref::Niri => PUNKTFUNK_COMPOSITOR_NIRI,
                CompositorPref::Umbriel => PUNKTFUNK_COMPOSITOR_UMBRIEL,
                CompositorPref::Mango => PUNKTFUNK_COMPOSITOR_MANGO,
                CompositorPref::Aqueous => PUNKTFUNK_COMPOSITOR_AQUEOUS,
            };
            assert_eq!(constant, u32::from(pref.to_u8()), "{pref:?}");
        }
    }
}

#[cfg(test)]
mod gamepad_constants {
    use super::*;
    use punktfunk_core::config::GamepadPref;

    /// Each `PUNKTFUNK_GAMEPAD_*` kind constant is its row's wire byte. The `match` has no
    /// wildcard, so a kind without a constant stops the build.
    #[test]
    fn ffi_constants_cover_every_pad_kind() {
        for &kind in GamepadPref::ALL {
            let constant = match kind {
                GamepadPref::Auto => PUNKTFUNK_GAMEPAD_AUTO,
                GamepadPref::Xbox360 => PUNKTFUNK_GAMEPAD_XBOX360,
                GamepadPref::DualSense => PUNKTFUNK_GAMEPAD_DUALSENSE,
                GamepadPref::XboxOne => PUNKTFUNK_GAMEPAD_XBOXONE,
                GamepadPref::DualShock4 => PUNKTFUNK_GAMEPAD_DUALSHOCK4,
                GamepadPref::SteamController => PUNKTFUNK_GAMEPAD_STEAMCONTROLLER,
                GamepadPref::SteamDeck => PUNKTFUNK_GAMEPAD_STEAMDECK,
                GamepadPref::DualSenseEdge => PUNKTFUNK_GAMEPAD_DUALSENSEEDGE,
                GamepadPref::SwitchPro => PUNKTFUNK_GAMEPAD_SWITCHPRO,
                GamepadPref::SteamController2 => PUNKTFUNK_GAMEPAD_STEAMCONTROLLER2,
                GamepadPref::SteamController2Puck => PUNKTFUNK_GAMEPAD_STEAMCONTROLLER2_PUCK,
                GamepadPref::XboxElite => PUNKTFUNK_GAMEPAD_XBOXELITE,
                GamepadPref::EightBitDoUltimate2 => PUNKTFUNK_GAMEPAD_8BITDO_ULTIMATE2,
                GamepadPref::EightBitDoPro2 => PUNKTFUNK_GAMEPAD_8BITDO_PRO2,
                GamepadPref::EightBitDoPro3 => PUNKTFUNK_GAMEPAD_8BITDO_PRO3,
                GamepadPref::HoripadSteam => PUNKTFUNK_GAMEPAD_HORIPAD_STEAM,
                GamepadPref::JoyConPair => PUNKTFUNK_GAMEPAD_JOYCON_PAIR,
                GamepadPref::Switch2Pro => PUNKTFUNK_GAMEPAD_SWITCH2_PRO,
                GamepadPref::Switch2GameCube => PUNKTFUNK_GAMEPAD_SWITCH2_GAMECUBE,
                GamepadPref::RazerKishiV2 => PUNKTFUNK_GAMEPAD_RAZER_KISHI_V2,
                GamepadPref::RazerKishiV3 => PUNKTFUNK_GAMEPAD_RAZER_KISHI_V3,
                GamepadPref::RazerKishiV3Pro => PUNKTFUNK_GAMEPAD_RAZER_KISHI_V3_PRO,
                GamepadPref::RazerKishiUltra => PUNKTFUNK_GAMEPAD_RAZER_KISHI_ULTRA,
            };
            assert_eq!(constant, u32::from(kind.to_u8()), "{kind:?}");
        }
    }
}

#[cfg(test)]
mod kind_constants {
    use super::*;
    use punktfunk_core::quic::{RichInput, HID_REPORT_MAX};

    /// The FFI numbers the HID-output kinds itself, and `from_hid` ties each variant to its
    /// constant with no wildcard. What is left is that no two kinds share a number.
    #[test]
    fn hidout_constants_are_distinct() {
        let kinds = [
            PUNKTFUNK_HIDOUT_LED,
            PUNKTFUNK_HIDOUT_PLAYER_LEDS,
            PUNKTFUNK_HIDOUT_TRIGGER,
            PUNKTFUNK_HIDOUT_TRACKPAD_HAPTIC,
            PUNKTFUNK_HIDOUT_AUDIO_CTL,
            PUNKTFUNK_HIDOUT_HID_RAW,
            PUNKTFUNK_HIDOUT_MIC_LED,
        ];
        for (i, kind) in kinds.iter().enumerate() {
            assert!(!kinds[i + 1..].contains(kind), "{kind} is taken twice");
        }
    }

    /// Each `PUNKTFUNK_RICH_*` kind is the wire byte of the `RichInput` variant it names. A pad's
    /// status has none: no C call sends it. The `match` has no wildcard, so a variant without an
    /// answer here stops the build.
    #[test]
    fn rich_constants_cover_every_rich_input() {
        let every = [
            RichInput::Touchpad {
                pad: 0,
                finger: 0,
                active: false,
                x: 0,
                y: 0,
            },
            RichInput::Motion {
                pad: 0,
                gyro: [0; 3],
                accel: [0; 3],
            },
            RichInput::TouchpadEx {
                pad: 0,
                surface: 0,
                finger: 0,
                touch: false,
                click: false,
                x: 0,
                y: 0,
                pressure: 0,
            },
            RichInput::HidReport {
                pad: 0,
                len: 0,
                data: [0; HID_REPORT_MAX],
            },
        ];
        for rich in every {
            let constant = match rich {
                RichInput::Touchpad { .. } => PUNKTFUNK_RICH_TOUCHPAD,
                RichInput::Motion { .. } => PUNKTFUNK_RICH_MOTION,
                RichInput::TouchpadEx { .. } => PUNKTFUNK_RICH_TOUCHPAD_EX,
                RichInput::HidReport { .. } => PUNKTFUNK_RICH_HID_REPORT,
                RichInput::PadStatus { .. } => continue,
            };
            assert_eq!(rich.encode()[1], constant, "{rich:?}");
        }
    }

    /// Each C tool is the wire byte of the tool it names; the unknown tool has none. The match
    /// has no wildcard, so a tool without a C name stops the build.
    #[test]
    fn pen_tool_constants_are_the_wire_bytes() {
        use punktfunk_core::quic::PenTool;
        for tool in [PenTool::Pen, PenTool::Eraser, PenTool::Unknown] {
            let constant = match tool {
                PenTool::Pen => Some(PUNKTFUNK_PEN_TOOL_PEN),
                PenTool::Eraser => Some(PUNKTFUNK_PEN_TOOL_ERASER),
                PenTool::Unknown => None,
            };
            if let Some(constant) = constant {
                assert_eq!(constant, tool as u8, "{tool:?}");
            }
        }
    }

    /// The unlock and enrol numbers a C embedder writes are the ones core sends.
    #[test]
    fn unlock_constants_are_cores() {
        use punktfunk_core::quic::v2::msg as m;
        assert_eq!(PUNKTFUNK_UNLOCK_PASSWORD, m::UNLOCK_PASSWORD);
        assert_eq!(PUNKTFUNK_UNLOCK_KEY_PROOF, m::UNLOCK_KEY_PROOF);
        assert_eq!(PUNKTFUNK_ENROLL_NONE, m::ENROLL_NONE);
        assert_eq!(PUNKTFUNK_ENROLL_P256, m::ENROLL_P256);
        assert_eq!(PUNKTFUNK_ENROLL_RSA2048, m::ENROLL_RSA2048);
        assert_eq!(PUNKTFUNK_UNLOCK_MESSAGE_LEN, m::UNLOCK_SIGNED_LEN);
    }

    /// A contact's C state bits are the wire's: each reaches the frame core encodes unchanged.
    #[cfg(feature = "quic")]
    #[test]
    fn touchpad_state_bits_are_the_wires() {
        use punktfunk_core::quic::TouchpadFrame;
        let both = PUNKTFUNK_TOUCHPAD_TIP | PUNKTFUNK_TOUCHPAD_CONFIDENT;
        for state in [PUNKTFUNK_TOUCHPAD_TIP, PUNKTFUNK_TOUCHPAD_CONFIDENT, both] {
            let contact = PunktfunkTouchpadContact {
                id: 0,
                state,
                x: 0,
                y: 0,
            };
            let frame = PunktfunkTouchpadFrame {
                width_dmm: 0,
                height_dmm: 0,
                button: 0,
                count: 1,
                contacts: [contact; 5],
            };
            let (n, contacts) = frame.to_contacts().expect("known state bits");
            let core = TouchpadFrame::new(0, false, 0, 0, &contacts[..n]).expect("one contact");
            // The header is 12 bytes; the contact's state follows its id.
            assert_eq!(core.encode()[13], state);
        }
    }
}

#[cfg(all(test, feature = "quic"))]
mod tests {
    use super::*;

    /// AudioCtl packs as kind 5, `which` = flags, `effect[0..6]`, `effect_len = 6`.
    #[test]
    fn hidout_abi_maps_audio_ctl() {
        let out = PunktfunkHidOutput::from_hid(&punktfunk_core::quic::HidOutput::AudioCtl {
            pad: 3,
            flags: 0x17,
            raw: [0x50, 0x60, 0x70, 0x05, 0, 0],
        });
        assert_eq!(out.kind, PUNKTFUNK_HIDOUT_AUDIO_CTL);
        assert_eq!(out.pad, 3);
        assert_eq!(out.which, 0x17);
        assert_eq!(out.effect_len, 6);
        assert_eq!(out.effect[..6], [0x50, 0x60, 0x70, 0x05, 0, 0]);
        assert_eq!(out.effect[6..], [0; 5]);
        assert_eq!(out.raw_len, 0);
    }

    /// MicLed maps to kind 7 with the mode in `which`.
    #[test]
    fn hidout_abi_maps_mic_led() {
        let out = PunktfunkHidOutput::from_hid(&punktfunk_core::quic::HidOutput::MicLed {
            pad: 2,
            mode: 2,
        });
        assert_eq!(out.kind, PUNKTFUNK_HIDOUT_MIC_LED);
        assert_eq!(out.pad, 2);
        assert_eq!(out.which, 2);
        assert_eq!(out.effect_len, 0);
    }

    /// HidRaw maps to kind 6 + `hid_kind`/`raw`/`raw_len`, not a skip.
    #[test]
    fn hidout_abi_maps_hid_raw() {
        // OUTPUT report (id 0x80), host-trimmed to its declared 10 bytes.
        let rumble: Vec<u8> = vec![0x80, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        let out = PunktfunkHidOutput::from_hid(&punktfunk_core::quic::HidOutput::HidRaw {
            pad: 2,
            kind: punktfunk_core::quic::HID_RAW_OUTPUT,
            data: rumble.clone(),
        });
        assert_eq!(out.kind, PUNKTFUNK_HIDOUT_HID_RAW);
        assert_eq!(out.pad, 2);
        assert_eq!(out.hid_kind, punktfunk_core::quic::HID_RAW_OUTPUT);
        assert_eq!(out.raw_len, 10);
        assert_eq!(out.raw[..10], rumble[..]);
        assert_eq!(
            out.raw[10..],
            [0; punktfunk_core::quic::HID_REPORT_MAX - 10]
        );
        // The other fields stay zero — `kind` alone says which ones are meaningful.
        assert_eq!(out.effect_len, 0);

        // A FEATURE frame arrives whole (zero-padded) and must round-trip whole;
        // anything longer clamps instead of overrunning.
        let mut lizard = vec![0u8; punktfunk_core::quic::HID_REPORT_MAX + 8];
        lizard[..6].copy_from_slice(&[0x01, 0x87, 0x03, 0x09, 0x00, 0x00]);
        let out = PunktfunkHidOutput::from_hid(&punktfunk_core::quic::HidOutput::HidRaw {
            pad: 0,
            kind: punktfunk_core::quic::HID_RAW_FEATURE,
            data: lizard.clone(),
        });
        assert_eq!(out.hid_kind, punktfunk_core::quic::HID_RAW_FEATURE);
        assert_eq!(out.raw_len as usize, punktfunk_core::quic::HID_REPORT_MAX);
        assert_eq!(out.raw[..], lizard[..punktfunk_core::quic::HID_REPORT_MAX]);
    }
}
