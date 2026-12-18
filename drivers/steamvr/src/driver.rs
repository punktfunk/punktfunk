//! The driver's state and what each OpenVR call does with it.
//!
//! The headset exists only while the host runs a session. OpenVR cannot take a device back once
//! added, so the driver adds the headset at the first session it sees, and between sessions
//! reports it disconnected, with no valid pose. Before the first session it adds nothing, and a
//! headset another driver adds keeps SteamVR to itself.

use crate::ffi::{self, PfDisplay, PfPose};
use crate::gpu::Gpu;
use crate::link::{self, Shared};
use crate::pose;
use crate::present::{FrameEvents, Frames};
use pf_vr_proto::msg::SessionStart;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long `Init` waits for a session that is already running, so the headset is there from
/// SteamVR's start. A host that starts SteamVR for a session has it open by then.
const INIT_WAIT: Duration = Duration::from_millis(500);

/// The display SteamVR reads before any session: never shown, as no headset exists then.
pub const FALLBACK_DISPLAY: PfDisplay = PfDisplay {
    eye_width: 1920,
    eye_height: 1920,
    projection: [[-1.0, 1.0, -1.0, 1.0]; 2],
};

const NO_DEVICE: u32 = u32::MAX;

/// OpenVR's `ETrackedDeviceProperty` values the driver sets.
mod prop {
    pub const TRACKING_SYSTEM_NAME: u32 = 1000;
    pub const MODEL_NUMBER: u32 = 1001;
    pub const SERIAL_NUMBER: u32 = 1002;
    pub const RENDER_MODEL_NAME: u32 = 1003;
    pub const MANUFACTURER_NAME: u32 = 1005;
    pub const SECONDS_FROM_VSYNC_TO_PHOTONS: u32 = 2001;
    pub const DISPLAY_FREQUENCY: u32 = 2002;
    pub const USER_IPD_METERS: u32 = 2003;
    pub const CURRENT_UNIVERSE_ID: u32 = 2004;
    pub const IS_ON_DESKTOP: u32 = 2007;
    pub const USER_HEAD_TO_EYE_DEPTH_METERS: u32 = 2026;
    pub const GRAPHICS_ADAPTER_LUID: u32 = 2045;
    pub const HAS_DISPLAY_COMPONENT: u32 = 6002;
}

const SERIAL: &str = "punktfunk-headset";

struct Driver {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
    gpu: Arc<Gpu>,
    frames: Arc<Frames>,
    device: Mutex<Device>,
    /// The headset's device index, or [`NO_DEVICE`] before `Activate`.
    id: AtomicU32,
}

#[derive(Default)]
struct Device {
    added: bool,
    /// The property container, once activated.
    container: Option<u64>,
    /// The session whose display facts SteamVR holds.
    shown: Option<u32>,
}

/// The driver between `Init` and `Cleanup`. A call takes its own reference and drops the lock:
/// vrserver may call `Activate` from inside `TrackedDeviceAdded`.
static DRIVER: Mutex<Option<Arc<Driver>>> = Mutex::new(None);

fn driver() -> Option<Arc<Driver>> {
    DRIVER.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

impl Driver {
    fn device(&self) -> MutexGuard<'_, Device> {
        self.device.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds the headset at the first session, and hands SteamVR a new session's display.
    fn follow(&self, session: Option<&SessionStart>) {
        let Some(s) = session else { return };
        let mut dev = self.device();
        if !dev.added {
            dev.added = true;
            drop(dev);
            if !ffi::add_hmd(SERIAL) {
                ffi::log("headset add refused by vrserver");
            }
            return;
        }
        if let Some(container) = dev.container.filter(|_| dev.shown != Some(s.session)) {
            dev.shown = Some(s.session);
            drop(dev);
            set_session_props(container, s);
            ffi::display_changed(self.id.load(Ordering::Relaxed), &display_of(s));
        }
    }

    fn pose(&self) -> PfPose {
        let state = self.shared.state();
        match (&state.session, &state.poses) {
            (Some(_), Some(poses)) => {
                pose::head(poses.read().as_ref(), pf_vr_proto::monotonic_ns())
            }
            _ => pose::disconnected(),
        }
    }
}

pub fn init() -> bool {
    let gpu = match Gpu::new() {
        Ok(gpu) => Arc::new(gpu),
        Err(e) => {
            ffi::log(&format!("vulkan device: {e}"));
            return false;
        }
    };
    ffi::log(&format!(
        "renders on {} ({:016x}), {} pool formats, queue priority {:?}",
        gpu.name,
        gpu.adapter_id(),
        gpu.caps.len(),
        gpu.class
    ));
    let shared = Arc::new(Shared::default());
    let frames = match Frames::new(gpu.clone(), shared.clone()) {
        Ok(f) => f,
        Err(e) => {
            ffi::log(&format!("frame path: {e}"));
            return false;
        }
    };
    let events = FrameEvents(frames.clone());
    let Some(path) = pf_vr_proto::default_socket() else {
        ffi::log("vr link: HOME is not set");
        return false;
    };
    let thread = match link::spawn(shared.clone(), path, gpu.caps.clone(), events) {
        Ok(t) => t,
        Err(e) => {
            ffi::log(&format!("start the vr link thread: {e}"));
            return false;
        }
    };
    let end = Instant::now() + INIT_WAIT;
    while shared.state().session.is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    let d = Arc::new(Driver {
        shared,
        thread: Mutex::new(Some(thread)),
        gpu,
        frames,
        device: Mutex::default(),
        id: AtomicU32::new(NO_DEVICE),
    });
    *DRIVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(d.clone());
    let session = d.shared.state().session;
    d.follow(session.as_ref());
    true
}

/// The frame path, between `Init` and `Cleanup`.
pub fn frames() -> Option<Arc<Frames>> {
    driver().map(|d| d.frames.clone())
}

pub fn cleanup() {
    let Some(d) = DRIVER.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    d.shared.stop();
    let thread = d.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(t) = thread {
        let _ = t.join();
    }
}

pub fn run_frame() {
    let Some(d) = driver() else { return };
    let session = d.shared.state().session;
    d.follow(session.as_ref());
    let id = d.id.load(Ordering::Relaxed);
    if id != NO_DEVICE {
        ffi::pose_updated(id, &d.pose());
    }
}

pub fn activate(id: u32, container: u64) {
    let Some(d) = driver() else { return };
    d.id.store(id, Ordering::Relaxed);
    let str_props = [
        (prop::TRACKING_SYSTEM_NAME, "punktfunk"),
        (prop::MODEL_NUMBER, "Punktfunk"),
        (prop::SERIAL_NUMBER, SERIAL),
        (prop::RENDER_MODEL_NAME, "generic_hmd"),
        (prop::MANUFACTURER_NAME, "unom"),
    ];
    for (p, v) in str_props {
        ffi::prop_str(container, p, v);
    }
    ffi::pf_shim_prop_u64(container, prop::CURRENT_UNIVERSE_ID, 2);
    ffi::pf_shim_prop_u64(container, prop::GRAPHICS_ADAPTER_LUID, d.gpu.adapter_id());
    ffi::pf_shim_prop_f32(container, prop::USER_HEAD_TO_EYE_DEPTH_METERS, 0.0);
    ffi::pf_shim_prop_bool(container, prop::IS_ON_DESKTOP, false);
    ffi::pf_shim_prop_bool(container, prop::HAS_DISPLAY_COMPONENT, true);
    ffi::pf_shim_worn(container);
    let session = d.shared.state().session;
    let mut dev = d.device();
    dev.container = Some(container);
    if let Some(s) = session {
        set_session_props(container, &s);
        dev.shown = Some(s.session);
    }
}

pub fn deactivate() {
    if let Some(d) = driver() {
        d.id.store(NO_DEVICE, Ordering::Relaxed);
        d.device().container = None;
    }
}

pub fn pose() -> PfPose {
    driver().map_or_else(pose::disconnected, |d| d.pose())
}

pub fn display() -> PfDisplay {
    let session = driver().and_then(|d| d.shared.state().session);
    session.as_ref().map_or(FALLBACK_DISPLAY, display_of)
}

fn display_of(s: &SessionStart) -> PfDisplay {
    PfDisplay {
        eye_width: s.eye_width,
        eye_height: s.eye_height,
        projection: s.projection,
    }
}

fn set_session_props(container: u64, s: &SessionStart) {
    ffi::pf_shim_prop_f32(
        container,
        prop::DISPLAY_FREQUENCY,
        s.refresh_mhz as f32 / 1000.0,
    );
    ffi::pf_shim_prop_f32(container, prop::USER_IPD_METERS, s.ipd_m);
    let photons = s.vsync_to_photons_ns as f32 / 1e9;
    ffi::pf_shim_prop_f32(container, prop::SECONDS_FROM_VSYNC_TO_PHOTONS, photons);
}
