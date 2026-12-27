//! Pads through SDL. One thread owns SDL for the life of the process: the shared loops hand
//! [`SdlPads`] from the menu to a stream's input thread and back, which SDL's handles cannot do.

use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use pf_client_core::ds5::Ds5Feedback;
use pf_console_app::platform::{
    KeyMouse, PadFeedback, PadKind, PadMotion, PadSample, PadTouch, Pads, PAD_SLOTS,
};
use punktfunk_core::input::gamepad as wire;
use sdl3::event::Event;
use sdl3::gamepad::{Axis, Button, Gamepad, GamepadType};
use sdl3::sensor::SensorType;

use crate::audio::DEVICE_FRAMES;
use crate::keys::Keys;

/// How long the thread sleeps with no pad event: rumble waits this long at most.
const TICK: Duration = Duration::from_millis(2);

/// SDL's longest rumble. A level holds until the next one.
const RUMBLE_MS: u32 = 0xFFFF;

/// Sony's `DualSense` Edge, which SDL calls a PS5 pad like the plain one.
const DUALSENSE_EDGE: (u16, u16) = (0x054C, 0x0DF2);

const BUTTONS: [(Button, u32); 21] = [
    (Button::South, wire::BTN_A),
    (Button::East, wire::BTN_B),
    (Button::West, wire::BTN_X),
    (Button::North, wire::BTN_Y),
    (Button::Back, wire::BTN_BACK),
    (Button::Guide, wire::BTN_GUIDE),
    (Button::Start, wire::BTN_START),
    (Button::LeftStick, wire::BTN_LS_CLICK),
    (Button::RightStick, wire::BTN_RS_CLICK),
    (Button::LeftShoulder, wire::BTN_LB),
    (Button::RightShoulder, wire::BTN_RB),
    (Button::DPadUp, wire::BTN_DPAD_UP),
    (Button::DPadDown, wire::BTN_DPAD_DOWN),
    (Button::DPadLeft, wire::BTN_DPAD_LEFT),
    (Button::DPadRight, wire::BTN_DPAD_RIGHT),
    (Button::Misc1, wire::BTN_MISC1),
    (Button::RightPaddle1, wire::BTN_PADDLE1),
    (Button::LeftPaddle1, wire::BTN_PADDLE2),
    (Button::RightPaddle2, wire::BTN_PADDLE3),
    (Button::LeftPaddle2, wire::BTN_PADDLE4),
    (Button::Touchpad, wire::BTN_TOUCHPAD),
];

type Samples = Arc<Mutex<Vec<PadSample>>>;

pub struct SdlPads {
    /// Every connected pad as the SDL thread last read it.
    samples: Samples,
    feedback: Sender<(u8, PadFeedback)>,
    keys: Keys,
}

impl SdlPads {
    /// Starts SDL with sound on `audio_device`, an ALSA name, or on ALSA's own default.
    pub fn start(audio_device: Option<String>) -> Result<Self> {
        let samples = Samples::default();
        let (feedback, asked) = channel();
        let (ready, started) = sync_channel(1);
        let out = samples.clone();
        std::thread::Builder::new()
            .name("sdl".into())
            .spawn(move || {
                if let Err(e) = run(audio_device, &out, &asked, &ready) {
                    let _ = ready.try_send(Err(e));
                }
            })
            .context("start the SDL thread")?;
        started.recv().context("start SDL")??;
        Ok(Self {
            samples,
            feedback,
            keys: Keys::default(),
        })
    }
}

impl Pads for SdlPads {
    fn poll(&mut self, out: &mut Vec<PadSample>) {
        out.extend_from_slice(&self.samples.lock().unwrap_or_else(PoisonError::into_inner));
    }

    fn feedback(&mut self, slot: u8, feedback: &PadFeedback) {
        let _ = self.feedback.send((slot, feedback.clone()));
    }

    fn release_all(&mut self) {
        for slot in 0..PAD_SLOTS as u8 {
            self.feedback(slot, &PadFeedback::Rumble { low: 0, high: 0 });
            for which in 0..2 {
                let effect = Vec::new();
                self.feedback(slot, &PadFeedback::Trigger { which, effect });
            }
        }
    }

    fn keys(&mut self, out: &mut Vec<KeyMouse>) {
        self.keys.poll(out);
    }
}

fn run(
    audio_device: Option<String>,
    out: &Samples,
    asked: &Receiver<(u8, PadFeedback)>,
    ready: &SyncSender<Result<()>>,
) -> Result<()> {
    sdl3::hint::set("SDL_NO_SIGNAL_HANDLERS", "1");
    sdl3::hint::set("SDL_JOYSTICK_THREAD", "1");
    sdl3::hint::set("SDL_AUDIO_DRIVER", "alsa");
    sdl3::hint::set("SDL_AUDIO_DEVICE_SAMPLE_FRAMES", DEVICE_FRAMES);
    if let Some(device) = audio_device {
        sdl3::hint::set("SDL_AUDIO_ALSA_DEFAULT_PLAYBACK_DEVICE", &device);
    }
    let sdl_error = |e: sdl3::Error| anyhow!("start SDL: {e}");
    let sdl = sdl3::init().map_err(sdl_error)?;
    let pads = sdl.gamepad().map_err(sdl_error)?;
    let mut events = sdl.event_pump().map_err(sdl_error)?;
    // A box with no sound still streams a picture.
    let _audio = sdl
        .audio()
        .map_err(|e| tracing::error!(error = %e, "no sound"));
    let _ = ready.send(Ok(()));

    let mut slots: [Option<Pad>; PAD_SLOTS] = Default::default();
    loop {
        let mut event = events.wait_event_timeout(TICK);
        while let Some(e) = event {
            match e {
                Event::GamepadAdded { which, .. } => {
                    if let Some(slot) = slots.iter_mut().find(|slot| slot.is_none()) {
                        *slot = pads.open(which).map(Pad::new).ok();
                    }
                }
                Event::GamepadRemoved { which, .. } => {
                    for slot in &mut slots {
                        if slot.as_ref().is_some_and(|p| p.pad.id() == Ok(which)) {
                            *slot = None;
                            tracing::info!("pad gone");
                        }
                    }
                }
                _ => {}
            }
            event = events.poll_event();
        }
        for (slot, feedback) in asked.try_iter() {
            if let Some(Some(pad)) = slots.get_mut(usize::from(slot)) {
                pad.play(&feedback);
            }
        }
        let mut samples = out.lock().unwrap_or_else(PoisonError::into_inner);
        samples.clear();
        samples.extend(
            (0u8..)
                .zip(&slots)
                .filter_map(|(i, pad)| Some(pad.as_ref()?.sample(i))),
        );
    }
}

struct Pad {
    pad: Gamepad,
    kind: PadKind,
    moves: bool,
    /// The rumble SDL plays, as the 8-bit `(left, right)` a raw packet must carry.
    held: (u8, u8),
}

impl Pad {
    fn new(pad: Gamepad) -> Self {
        let ids = pad.vendor_id().zip(pad.product_id());
        let kind = kind(pad.r#type(), ids);
        // Both or neither: gravity without the gyro says nothing a game reads.
        let moves = [SensorType::Gyroscope, SensorType::Accelerometer]
            .into_iter()
            .all(|sensor| pad.sensor_set_enabled(sensor, true).is_ok());
        tracing::info!(
            name = pad.name().unwrap_or_default(),
            ?ids,
            ?kind,
            moves,
            "pad"
        );
        Self {
            pad,
            kind,
            moves,
            held: (0, 0),
        }
    }

    fn sample(&self, slot: u8) -> PadSample {
        let axis = |axis| self.pad.axis(axis);
        PadSample {
            slot,
            kind: self.kind,
            buttons: BUTTONS
                .iter()
                .filter(|(button, _)| self.pad.button(*button))
                .fold(0, |held, (_, bit)| held | bit),
            lx: axis(Axis::LeftX),
            ly: up(axis(Axis::LeftY)),
            rx: axis(Axis::RightX),
            ry: up(axis(Axis::RightY)),
            lt: trigger(axis(Axis::TriggerLeft)),
            rt: trigger(axis(Axis::TriggerRight)),
            touch: [self.finger(0), self.finger(1)],
            motion: self.motion(),
        }
    }

    fn finger(&self, finger: u8) -> Option<PadTouch> {
        let (mut down, mut x, mut y, mut pressure) = (false, 0.0f32, 0.0f32, 0.0f32);
        // SAFETY: `self.pad` keeps the gamepad open and the out-pointers are to locals. A pad
        // without a touchpad answers false.
        let read = unsafe {
            sdl3::sys::gamepad::SDL_GetGamepadTouchpadFinger(
                self.pad.raw(),
                0,
                finger.into(),
                &mut down,
                &mut x,
                &mut y,
                &mut pressure,
            )
        };
        let wide = |v: f32| (v.clamp(0.0, 1.0) * 65535.0) as u16;
        (read && down).then(|| PadTouch {
            id: finger,
            x: wide(x),
            y: wide(y),
        })
    }

    fn motion(&self) -> Option<PadMotion> {
        const G: f32 = 9.80665;
        if !self.moves {
            return None;
        }
        let read = |sensor, per_unit: f32| {
            let mut v = [0.0f32; 3];
            self.pad.sensor_get_data(sensor, &mut v).ok()?;
            Some(v.map(|v| (v * per_unit) as i16))
        };
        let per_rad = wire::MOTION_GYRO_LSB_PER_DEG_S as f32 * 1f32.to_degrees();
        Some(PadMotion {
            gyro: read(SensorType::Gyroscope, per_rad)?,
            accel: read(
                SensorType::Accelerometer,
                wire::MOTION_ACCEL_LSB_PER_G as f32 / G,
            )?,
        })
    }

    fn play(&mut self, feedback: &PadFeedback) {
        let dualsense = matches!(self.kind, PadKind::DualSense | PadKind::DualSenseEdge);
        match feedback {
            PadFeedback::Rumble { low, high } => {
                self.rumble(*low, *high);
            }
            // SDL's two motors play the louder side of each band.
            PadFeedback::Hd([left, right]) => {
                let level = |a: f32, b: f32| (a.max(b).clamp(0.0, 1.0) * 65535.0) as u16;
                let low = level(left.amp_low, right.amp_low);
                let high = level(left.amp_high, right.amp_high);
                self.rumble(low, high);
            }
            PadFeedback::Light { r, g, b } => {
                let _ = self.pad.set_led(*r, *g, *b);
            }
            PadFeedback::Trigger { which, effect } if dualsense => {
                let mut packet = Ds5Feedback::trigger_packet(*which, effect);
                if self.held != (0, 0) {
                    let improved = Ds5Feedback::improved_rumble(
                        self.pad.product_id(),
                        self.pad.firmware_version(),
                    );
                    Ds5Feedback::hold_rumble(&mut packet, self.held, improved);
                }
                let _ = self.pad.send_effect(&packet);
            }
            PadFeedback::Trigger { .. } | PadFeedback::Haptics(_) => {}
        }
    }

    fn rumble(&mut self, low: u16, high: u16) {
        self.held = ((low >> 8) as u8, (high >> 8) as u8);
        let _ = self.pad.set_rumble(low, high, RUMBLE_MS);
    }
}

fn kind(sdl: GamepadType, ids: Option<(u16, u16)>) -> PadKind {
    match sdl {
        GamepadType::PS5 if ids == Some(DUALSENSE_EDGE) => PadKind::DualSenseEdge,
        GamepadType::PS5 => PadKind::DualSense,
        GamepadType::NintendoSwitchPro => PadKind::SwitchPro,
        GamepadType::NintendoSwitchJoyconPair => PadKind::JoyConPair,
        GamepadType::NintendoSwitchJoyconLeft => PadKind::JoyConLeft,
        GamepadType::NintendoSwitchJoyconRight => PadKind::JoyConRight,
        _ => PadKind::Other,
    }
}

/// SDL's stick reads down as positive, the wire's reads up.
fn up(v: i16) -> i16 {
    v.checked_neg().unwrap_or(i16::MAX)
}

/// `0..=32767` as the wire's `0..=255`.
fn trigger(v: i16) -> u8 {
    (v.max(0) >> 7) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticks_and_triggers_read_as_the_wire_has_them() {
        assert_eq!([up(i16::MIN), up(0), up(i16::MAX)], [32767, 0, -32767]);
        assert_eq!([trigger(-5), trigger(0), trigger(32767)], [0, 0, 255]);
    }

    #[test]
    fn a_dualsense_edge_is_told_by_its_ids() {
        let ps5 = |ids| kind(GamepadType::PS5, ids);
        assert_eq!(ps5(Some(DUALSENSE_EDGE)), PadKind::DualSenseEdge);
        assert_eq!(ps5(Some((0x054C, 0x0CE6))), PadKind::DualSense);
        assert_eq!(ps5(None), PadKind::DualSense);
        assert_eq!(kind(GamepadType::PS4, None), PadKind::Other);
    }
}
