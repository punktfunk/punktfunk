//! Virtual tablet ("Punktfunk Pen"): a uinput stylus with pressure, tilt, barrel
//! roll, hover distance, eraser, and barrel buttons.
//!
//! Compositors have no virtual-tablet protocol; they consume evdev tablets via
//! libinput and forward `zwp_tablet_v2`. udev's `input_id` builtin classifies
//! `BTN_TOOL_PEN` + `ABS_X/Y` as `ID_INPUT_TABLET`. Where the compositor maps tablets, the host
//! pins this device to the streamed head (`pen_sink`) by its stable name and ids.
//!
//! [`PenTracker`](punktfunk_core::quic::PenTracker) feeds [`PenTransition`]s.
//! [`crate::pen_frames`] turns them into SYN frames; this file declares the device
//! and writes them. The uinput ABI and device live in [`crate::uinput_abi`].
//!
//! Evidence: `design/pen-tablet-input.md`.

use crate::pen_frames::{
    Event, PenFrames, ABS_DISTANCE, ABS_PRESSURE, ABS_TILT_X, ABS_TILT_Y, ABS_X, ABS_Y, ABS_Z,
    BTN_STYLUS, BTN_STYLUS2, BTN_TOOL_PEN, BTN_TOOL_RUBBER, BTN_TOUCH, PRESSURE_MAX, ROLL_ZERO,
};
use crate::uinput_abi::{
    AbsInfo, InputId, UinputDevice, EV_ABS, EV_KEY, EV_MSC, MSC_SCAN, UI_SET_EVBIT, UI_SET_KEYBIT,
    UI_SET_MSCBIT, UI_SET_PROPBIT,
};
use anyhow::{Context, Result};
use punktfunk_core::quic::PenTransition;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// A screen tablet: the compositor maps the whole ABS range onto one output or the whole layout.
const INPUT_PROP_DIRECT: u16 = 0x01;

/// The tablet's name, as a compositor announces it.
pub const PEN_NAME: &str = "Punktfunk Pen";
/// pid.codes' vendor id, so compositor tablet mapping can target this device.
pub const PEN_VENDOR: u16 = 0x1209;
/// "PF".
pub const PEN_PRODUCT: u16 = 0x5046;

/// Half of libinput's 50 ms range timeout, so a late wake still lands inside it.
const KEEPALIVE: Duration = Duration::from_millis(25);

/// The device and its frame state. A batch holds the lock from plan to last write, so a
/// keepalive never lands inside a half-written frame.
struct Tablet {
    dev: UinputDevice,
    frames: PenFrames,
    /// One batch's events, kept to reuse the allocation.
    events: Vec<Event>,
}

/// Per-session uinput tablet. While the pen is in range, a thread writes
/// [`PenFrames::keepalive`] every [`KEEPALIVE`]; out of range it sleeps until a batch brings the
/// pen in. Drop stops the thread before the device goes.
pub struct VirtualPen {
    tablet: Arc<Mutex<Tablet>>,
    stop: Arc<AtomicBool>,
    keepalive: Option<JoinHandle<()>>,
}

impl VirtualPen {
    /// Makes the tablet and starts its keepalive thread.
    pub fn create() -> Result<VirtualPen> {
        let dev = UinputDevice::open()?;
        dev.set_bits(UI_SET_EVBIT, "UI_SET_EVBIT", &[EV_KEY, EV_ABS, EV_MSC])?;
        dev.set_bits(UI_SET_MSCBIT, "UI_SET_MSCBIT", &[MSC_SCAN])?;
        dev.set_bits(
            UI_SET_KEYBIT,
            "UI_SET_KEYBIT",
            &[
                BTN_TOOL_PEN,
                BTN_TOOL_RUBBER,
                BTN_TOUCH,
                BTN_STYLUS,
                BTN_STYLUS2,
            ],
        )?;
        dev.set_bits(UI_SET_PROPBIT, "UI_SET_PROPBIT", &[INPUT_PROP_DIRECT])?;

        // libinput ignores a tablet without a resolution. 100 units/mm makes 0..65535 a 655 mm
        // square. GNOME matches a tablet to a monitor by this size, and this square matches none.
        let pos = AbsInfo {
            minimum: 0,
            maximum: 65535,
            resolution: 100,
            ..Default::default()
        };
        // Degrees from vertical. resolution 57 units/radian ⇒ 1 unit = 1° (Wacom).
        let tilt = AbsInfo {
            minimum: -90,
            maximum: 90,
            resolution: 57,
            ..Default::default()
        };
        for (code, info) in [
            (ABS_X, pos),
            (ABS_Y, pos),
            (
                ABS_PRESSURE,
                AbsInfo {
                    minimum: 0,
                    maximum: PRESSURE_MAX,
                    ..Default::default()
                },
            ),
            (
                ABS_DISTANCE,
                AbsInfo {
                    minimum: 0,
                    maximum: 1023,
                    ..Default::default()
                },
            ),
            (ABS_TILT_X, tilt),
            (ABS_TILT_Y, tilt),
            (
                // 360 steps of 1°. The axis starts at `ROLL_ZERO`, which libinput reads as 0°.
                ABS_Z,
                AbsInfo {
                    value: ROLL_ZERO,
                    minimum: 0,
                    maximum: 359,
                    ..Default::default()
                },
            ),
        ] {
            dev.abs(code, info)?;
        }

        let id = InputId {
            bustype: 0x0006, // BUS_VIRTUAL
            vendor: PEN_VENDOR,
            product: PEN_PRODUCT,
            version: 1,
        };
        dev.create(id, PEN_NAME.as_bytes(), 0)?;
        tracing::info!("virtual tablet created (Punktfunk Pen, uinput)");

        let tablet = Arc::new(Mutex::new(Tablet {
            dev,
            frames: PenFrames::default(),
            events: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        // The kernel drops a repeated sample, so a still pen sends no frame; libinput takes it
        // out of range after 50 ms. Out of range the thread sleeps until a batch brings the pen
        // in, and it writes only after a full period, never right behind that batch's frame.
        let keepalive = std::thread::Builder::new()
            .name("pf-pen-keepalive".into())
            .spawn({
                let (tablet, stop) = (tablet.clone(), stop.clone());
                move || loop {
                    let in_range = lock(&tablet).frames.keepalive().is_some();
                    let parked = std::time::Instant::now();
                    if in_range {
                        std::thread::park_timeout(KEEPALIVE);
                    } else {
                        std::thread::park();
                    }
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    // A batch's wake can cut the timed wait short: that wake writes nothing.
                    if !in_range || parked.elapsed() < KEEPALIVE {
                        continue;
                    }
                    let t = &mut *lock(&tablet);
                    if let Some(frame) = t.frames.keepalive() {
                        for (ty, code, value) in frame {
                            t.dev.emit(ty, code, value);
                        }
                    }
                }
            })
            .context("spawn pf-pen-keepalive")?;
        Ok(VirtualPen {
            tablet,
            stop,
            keepalive: Some(keepalive),
        })
    }

    /// The tablet's `/dev/input/eventN`.
    pub fn event_node(&self) -> Option<std::path::PathBuf> {
        lock(&self.tablet).dev.event_node()
    }

    /// Writes one batch of tracker transitions as SYN frames ([`PenFrames::plan`]). A batch that
    /// brings the pen into range wakes the keepalive thread.
    pub fn apply_batch(&mut self, transitions: &[PenTransition]) {
        let t = &mut *lock(&self.tablet);
        t.events.clear();
        let entered = t.frames.plan(transitions, &mut t.events);
        for &(ty, code, value) in &t.events {
            t.dev.emit(ty, code, value);
        }
        if entered && let Some(keepalive) = &self.keepalive {
            keepalive.thread().unpark();
        }
    }
}

impl Drop for VirtualPen {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(keepalive) = self.keepalive.take() {
            keepalive.thread().unpark();
            let _ = keepalive.join();
        }
    }
}

fn lock(tablet: &Mutex<Tablet>) -> MutexGuard<'_, Tablet> {
    tablet.lock().unwrap_or_else(PoisonError::into_inner)
}
