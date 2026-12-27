//! The driver's state and what each OpenVR call does with it.
//!
//! The driver stays out of a SteamVR that starts while no host listens ([`init`]).
//!
//! The headset exists only while the host runs a session. OpenVR cannot take a device back once
//! added, so the driver adds the headset at the first session it sees, and between sessions
//! reports it disconnected, with no valid pose. Before the first session it adds nothing, and a
//! headset another driver adds keeps SteamVR to itself. The controllers follow their own rule,
//! in [`controller`].
//!
//! The driver looks for such a headset once a second in `RunFrame`, which vrserver first calls
//! once every driver's `Init` has added its devices, and the link thread tells the host. The
//! host's quit is raised from `RunFrame` too: only vrserver's own calls into the driver call
//! back into vrserver.

use crate::controller::{self, Hands};
use crate::ffi::{self, Component, PfDisplay, PfPose};
use crate::gpu::Gpu;
use crate::link::{self, Shared};
use crate::pose;
use crate::present::{FrameEvents, Frames};
use pf_vr_proto::msg::SessionStart;
use pf_vr_proto::pose::PoseSample;
use pf_vr_proto::shape::named_size;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long `Init` waits for a session that is already running, so the headset is there from
/// SteamVR's start. A host that starts SteamVR for a session has it open by then. `Init` does
/// not wait for a host that refuses the driver.
const INIT_WAIT: Duration = Duration::from_millis(500);

/// The display SteamVR reads before any session: never shown, as no headset exists then.
pub const FALLBACK_DISPLAY: PfDisplay = PfDisplay {
    eye_width: 1920,
    eye_height: 1920,
    named_width: 1920,
    named_height: 1920,
    projection: [[-1.0, 1.0, -1.0, 1.0]; 2],
};

/// OpenVR's `EVRInitError` values that `Init` returns.
const INIT_NONE: i32 = 0;
/// `VRInitError_Init_HmdNotFound`: no hardware here, and nothing broken. vrserver itself gives
/// apps this error when no driver has a headset, so the owner reads what they would anyway.
const INIT_HMD_NOT_FOUND: i32 = 108;
/// `VRInitError_Driver_Failed`: the driver is broken here.
pub const INIT_FAILED: i32 = 200;

const NO_DEVICE: u32 = u32::MAX;
/// OpenVR's `TrackedDeviceClass_HMD`, and its `k_unMaxTrackedDeviceCount`.
const CLASS_HMD: i32 = 1;
const MAX_DEVICES: u32 = 64;
/// How often `RunFrame` looks for another driver's headset.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// OpenVR's `ETrackedDeviceProperty` values the driver sets.
pub mod prop {
    pub const TRACKING_SYSTEM_NAME: u32 = 1000;
    pub const MODEL_NUMBER: u32 = 1001;
    pub const SERIAL_NUMBER: u32 = 1002;
    pub const RENDER_MODEL_NAME: u32 = 1003;
    pub const MANUFACTURER_NAME: u32 = 1005;
    pub const DEVICE_IS_CHARGING: u32 = 1011;
    /// 0 to 1.
    pub const DEVICE_BATTERY_PERCENTAGE: u32 = 1012;
    pub const DEVICE_PROVIDES_BATTERY_STATUS: u32 = 1026;
    pub const REGISTERED_DEVICE_TYPE: u32 = 1036;
    pub const INPUT_PROFILE_PATH: u32 = 1037;
    pub const SECONDS_FROM_VSYNC_TO_PHOTONS: u32 = 2001;
    pub const DISPLAY_FREQUENCY: u32 = 2002;
    pub const USER_IPD_METERS: u32 = 2003;
    pub const CURRENT_UNIVERSE_ID: u32 = 2004;
    pub const IS_ON_DESKTOP: u32 = 2007;
    pub const USER_HEAD_TO_EYE_DEPTH_METERS: u32 = 2026;
    pub const DRIVER_DIRECT_MODE_SENDS_VSYNC_EVENTS: u32 = 2043;
    pub const GRAPHICS_ADAPTER_LUID: u32 = 2045;
    pub const DRIVER_PROVIDED_CHAPERONE_JSON: u32 = 2095;
    pub const SUPPORTED_BUTTONS: u32 = 3001;
    /// Axis 0's type; those of axes 1 to 4 follow it.
    pub const AXIS0_TYPE: u32 = 3002;
    pub const CONTROLLER_ROLE_HINT: u32 = 3007;
    pub const HAS_DISPLAY_COMPONENT: u32 = 6002;
    pub const SUPPORTS_XR_EYE_GAZE_INTERACTION: u32 = 6009;
    pub const CONTROLLER_TYPE: u32 = 7000;
}

const SERIAL: &str = "punktfunk-headset";

/// The headset's tracking universe, and the one its chaperone describes. OpenVR's universe ids
/// are uint32, 0 is invalid and 1 is Oculus's. 2, the docs' example, is ALVR's too; this is the
/// bytes of `pfvr`.
const UNIVERSE_ID: u32 = 0x7066_7672;
const _: () = assert!(UNIVERSE_ID > 1);
/// The play area's side, the side of the square of walls around it, and their height, in metres.
const PLAY_AREA_M: f32 = 2.0;
const BOUNDS_M: f32 = 100.0;
const WALL_M: f32 = 2.5;
/// How far the seated origin lies above the floor, in metres. OpenVR puts it at the resting head,
/// and the client takes the eyes to be this high when the headset goes on.
const SEATED_ORIGIN_M: f32 = 1.6;

struct Driver {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
    gpu: Arc<Gpu>,
    frames: Arc<Frames>,
    device: Mutex<Device>,
    /// The headset's device index, or [`NO_DEVICE`] before `Activate`.
    id: AtomicU32,
    eyes: EyeTracking,
    hands: Hands,
}

#[derive(Default)]
struct Device {
    added: bool,
    /// The property container, once activated.
    container: Option<u64>,
    /// The link and session whose display facts SteamVR holds.
    shown: Option<(u64, u32)>,
    /// When `RunFrame` last looked for another driver's headset.
    looked: Option<Instant>,
    /// When `RunFrame` last came.
    ran: Option<Instant>,
}

/// The headset's eye tracking component, through which games learn where the player looks. The
/// headset has it whatever the client's headset can do: vrserver asks once in a run of SteamVR,
/// and a run can serve several clients.
#[derive(Default)]
pub struct EyeTracking {
    /// The component's handle, 0 before `Activate` and when vrserver refused it.
    component: AtomicU64,
    /// When the reading SteamVR was told last was measured, 0 after it was told of none.
    told_ns: AtomicU64,
    /// Whether the log says that SteamVR took a gaze since `Activate`.
    taken: AtomicBool,
    /// Whether the log says that SteamVR refused an update since `Init`.
    refused: AtomicBool,
}

impl EyeTracking {
    /// Creates the component of the headset whose properties are `container`. When vrserver
    /// refuses it, the shim logs the input error and the headset has no eye tracking. Nothing is
    /// logged when vrserver has no input interface at all.
    pub fn activate(&self, container: u64) {
        let component = ffi::component(container, "/eyetracking", Component::Gaze);
        let there = component != 0;
        ffi::pf_shim_prop_bool(container, prop::SUPPORTS_XR_EYE_GAZE_INTERACTION, there);
        self.told_ns.store(0, Ordering::Relaxed);
        self.taken.store(false, Ordering::Relaxed);
        self.component.store(component, Ordering::Relaxed);
    }

    /// The handle ends with the headset's properties.
    pub fn deactivate(&self) {
        self.component.store(0, Ordering::Relaxed);
    }

    /// Hands SteamVR the gaze of what [`Driver::sample`] read when it is a new reading, and says
    /// once when there is none any more. A plane that no read settles on says neither: the next
    /// good read does. The log says when SteamVR takes the first gaze and when it refuses one: a
    /// headset with the component and neither line got no gaze from its client.
    pub fn follow(&self, read: &Option<Option<PoseSample>>, now_ns: u64) {
        if matches!(read, Some(None)) {
            return;
        }
        let sample = read.as_ref().and_then(Option::as_ref);
        let component = self.component.load(Ordering::Relaxed);
        let gaze = pose::gaze(sample, now_ns);
        let measured_ns = gaze.and(sample).map_or(0, |s| s.eyes.measured_ns);
        let told_ns = self.told_ns.load(Ordering::Relaxed);
        let ended = measured_ns == 0 && told_ns != 0;
        if component != 0 && (ended || pose::newer(measured_ns, told_ns)) {
            self.told_ns.store(measured_ns, Ordering::Relaxed);
            let error = ffi::gaze_updated(component, gaze);
            if error != 0 && !self.refused.swap(true, Ordering::Relaxed) {
                ffi::log(&format!(
                    "gaze update refused by vrserver: input error {error}"
                ));
            }
            if error == 0 && gaze.is_some() && !self.taken.swap(true, Ordering::Relaxed) {
                ffi::log("first gaze told to SteamVR");
            }
        }
    }
}

/// What [`Driver::follow`] tells vrserver.
#[derive(Debug, PartialEq)]
enum Step {
    Nothing,
    Add,
    /// Hand this container the session's display facts.
    Show(u64),
}

impl Device {
    /// The step for the live link's `session`. Each link numbers its sessions from one, so a
    /// session is new when its number or its link is.
    fn step(&mut self, link: u64, session: Option<&SessionStart>) -> Step {
        let Some(s) = session else {
            return Step::Nothing;
        };
        if !self.added {
            self.added = true;
            return Step::Add;
        }
        match self.container {
            Some(c) if self.shown != Some((link, s.session)) => {
                self.shown = Some((link, s.session));
                Step::Show(c)
            }
            _ => Step::Nothing,
        }
    }
}

/// Whether SteamVR's devices, each `(class, serial)`, hold another driver's headset. Ours, by
/// its serial, never counts.
fn other_headset(devices: impl IntoIterator<Item = (i32, String)>) -> bool {
    devices
        .into_iter()
        .any(|(class, serial)| class == CLASS_HMD && serial != SERIAL)
}

/// Looks at vrserver's devices, which it numbers from 0 without gaps, and tells the link thread.
fn look(shared: &Shared) {
    let devices = (0..MAX_DEVICES)
        .map(ffi::device)
        .take_while(|(class, _)| *class != 0);
    let active = other_headset(devices);
    if shared.set_other_headset(active) {
        ffi::log(&format!("another driver's headset active: {active}"));
    }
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
    fn follow(&self) {
        let (link, session) = {
            let state = self.shared.state();
            (state.link, state.session)
        };
        let step = self.device().step(link, session.as_ref());
        match (step, session) {
            (Step::Add, _) if !ffi::add_hmd(SERIAL) => ffi::log("headset add refused by vrserver"),
            (Step::Show(container), Some(s)) => {
                set_session_props(container, &s);
                ffi::display_changed(self.id.load(Ordering::Relaxed), &display_of(&s));
            }
            _ => {}
        }
    }

    /// The session's newest sample, `None` outside a session. The inner `None` is a pose plane
    /// that no read settles on.
    fn sample(&self) -> Option<Option<PoseSample>> {
        let state = self.shared.state();
        state.session.and(state.poses.as_ref()).map(|p| p.read())
    }

    /// Hands SteamVR the controllers of the newest sample; outside a session there are none.
    fn follow_hands(&self) {
        let (session, read) = {
            let state = self.shared.state();
            match (&state.session, &state.poses) {
                (Some(s), Some(poses)) => (Some((state.link, s.session)), poses.read()),
                _ => (None, Some(PoseSample::default())),
            }
        };
        let headset = self.id.load(Ordering::Relaxed) != NO_DEVICE;
        let now = pf_vr_proto::monotonic_ns();
        let waits = &self.frames.runs().hands;
        self.hands.follow(read, session, headset, now, waits);
    }
}

/// Starts the driver for the host that listens at `path`, and returns an `EVRInitError`. With no
/// host it opens no Vulkan device and leaves no thread or file behind, because vrserver unloads
/// a driver whose `Init` fails.
pub fn init(path: Option<PathBuf>) -> i32 {
    let Some(path) = path else {
        ffi::log("vr link: HOME is not set");
        return INIT_FAILED;
    };
    if link::nobody_listens(&path) {
        ffi::log("stays out of SteamVR: no host listens");
        return INIT_HMD_NOT_FOUND;
    }
    let gpu = match Gpu::new() {
        Ok(gpu) => Arc::new(gpu),
        Err(e) => {
            ffi::log(&format!("vulkan device: {e}"));
            return INIT_FAILED;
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
            return INIT_FAILED;
        }
    };
    let events = FrameEvents(frames.clone());
    let thread = match link::spawn(shared.clone(), path, gpu.caps.clone(), events) {
        Ok(t) => t,
        Err(e) => {
            ffi::log(&format!("start the vr link thread: {e}"));
            return INIT_FAILED;
        }
    };
    let end = Instant::now() + INIT_WAIT;
    while shared.state().session.is_none() && shared.trying() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    let d = Arc::new(Driver {
        shared,
        thread: Mutex::new(Some(thread)),
        gpu,
        frames,
        device: Mutex::default(),
        id: AtomicU32::new(NO_DEVICE),
        eyes: EyeTracking::default(),
        hands: Hands::new(
            std::env::var("PUNKTFUNK_VR_CONTROLLER")
                .ok()
                .and_then(|v| controller::forced(&v)),
            std::env::var("PUNKTFUNK_VR_INPUT_DEBUG").is_ok_and(|v| v == "1"),
        ),
    });
    *DRIVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(d.clone());
    d.follow();
    INIT_NONE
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
    d.follow();
    let id = d.id.load(Ordering::Relaxed);
    if d.shared.take_quit() {
        if id == NO_DEVICE {
            ffi::log("the host's quit needs this driver's headset, and none was added");
        } else {
            ffi::log("asks SteamVR to quit for the host");
            ffi::pf_shim_quit(id);
        }
    }
    let now = Instant::now();
    let due = {
        let mut dev = d.device();
        let runs = d.frames.runs();
        runs.calls.fetch_add(1, Ordering::Relaxed);
        if let Some(last) = dev.ran.replace(now) {
            runs.gaps.add(now - last);
        }
        let due = dev.looked.is_none_or(|t| now - t >= LOOK_EVERY);
        if due {
            dev.looked = Some(now);
        }
        due
    };
    if due {
        look(&d.shared);
    }
    let (sample, now_ns) = (d.sample(), pf_vr_proto::monotonic_ns());
    if id != NO_DEVICE {
        ffi::pose_updated(id, &headset(&sample, now_ns));
    }
    d.eyes.follow(&sample, now_ns);
    d.follow_hands();
}

/// The headset's pose from what [`Driver::sample`] read.
fn headset(sample: &Option<Option<PoseSample>>, now_ns: u64) -> PfPose {
    let sample = sample.as_ref().map(Option::as_ref);
    sample.map_or_else(pose::disconnected, |s| pose::head(s, now_ns))
}

/// Sets the headset's properties when SteamVR activates it: its names, its universe and that
/// universe's chaperone, its eye tracking, and the display of the session running then, if one
/// is.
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
    ffi::prop_str(
        container,
        prop::DRIVER_PROVIDED_CHAPERONE_JSON,
        &chaperone(),
    );
    ffi::pf_shim_prop_u64(container, prop::CURRENT_UNIVERSE_ID, UNIVERSE_ID.into());
    ffi::pf_shim_prop_u64(container, prop::GRAPHICS_ADAPTER_LUID, d.gpu.adapter_id());
    ffi::pf_shim_prop_f32(container, prop::USER_HEAD_TO_EYE_DEPTH_METERS, 0.0);
    ffi::pf_shim_prop_bool(container, prop::IS_ON_DESKTOP, false);
    ffi::pf_shim_prop_bool(container, prop::HAS_DISPLAY_COMPONENT, true);
    // `PostPresent` reports each vsync of the driver's timer.
    ffi::pf_shim_prop_bool(container, prop::DRIVER_DIRECT_MODE_SENDS_VSYNC_EVENTS, true);
    ffi::pf_shim_worn(container);
    d.eyes.activate(container);
    let (link, session) = {
        let state = d.shared.state();
        (state.link, state.session)
    };
    let mut dev = d.device();
    dev.container = Some(container);
    if let Some(s) = session {
        set_session_props(container, &s);
        dev.shown = Some((link, s.session));
    }
}

pub fn wrong_adapter(pid: u32) {
    let id = driver().map_or(0, |d| d.gpu.adapter_id());
    ffi::log(&format!(
        "game {pid} renders on another GPU than the headset's {id:016x}"
    ));
}

pub fn deactivate() {
    if let Some(d) = driver() {
        d.id.store(NO_DEVICE, Ordering::Relaxed);
        d.eyes.deactivate();
        d.device().container = None;
    }
}

pub fn activate_controller(n: usize, id: u32, container: u64) {
    if let Some(d) = driver() {
        d.hands.activate(n, id, container);
    }
}

pub fn deactivate_controller(n: usize) {
    if let Some(d) = driver() {
        d.hands.deactivate(n);
    }
}

/// SteamVR's dashboard opened or closed. The next frame tells the host.
pub fn dashboard(open: bool) {
    let Some(d) = driver() else { return };
    if d.shared.set_dashboard(open) {
        let state = if open { "open" } else { "closed" };
        ffi::log(&format!("dashboard {state}"));
    }
}

/// A process joined or left SteamVR's server, or SteamVR raised a quit for one process or for
/// itself.
pub fn process(event: u32, pid: u32, forced: bool, lost: bool) {
    if let Some(line) = process_line(event, pid, forced, lost) {
        ffi::log(&line);
    }
}

/// The log line for `event`, OpenVR's `EVREventType` by number. `forced` and `lost` are a
/// disconnect's `bForced` and `bConnectionLost`.
fn process_line(event: u32, pid: u32, forced: bool, lost: bool) -> Option<String> {
    Some(match event {
        700 => format!("steamvr quits, process {pid}"),
        701 => format!("process {pid} quits"),
        1306 => format!("process {pid} connected"),
        1307 => {
            let forced = if forced { ", forced" } else { "" };
            let lost = if lost { ", connection lost" } else { "" };
            format!("process {pid} left{forced}{lost}")
        }
        _ => return None,
    })
}

/// A vibration SteamVR asks of `component`, on its way to the host.
pub fn haptic(component: u64, seconds: f32, hertz: f32, amplitude: f32) {
    let Some(d) = driver() else { return };
    let now = pf_vr_proto::monotonic_ns();
    let pulse = d.hands.pulse(component, seconds, hertz, amplitude, now);
    if let Some(pulse) = pulse {
        d.shared.haptic(pulse);
    }
}

pub fn pose() -> PfPose {
    let sample = driver().and_then(|d| d.sample());
    headset(&sample, pf_vr_proto::monotonic_ns())
}

pub fn display() -> PfDisplay {
    let session = driver().and_then(|d| d.shared.state().session);
    session.as_ref().map_or(FALLBACK_DISPLAY, display_of)
}

fn display_of(s: &SessionStart) -> PfDisplay {
    let stream = [s.eye_width, s.eye_height];
    let [named_width, named_height] = named_size(s.projection, stream, s.strongest_shape);
    PfDisplay {
        eye_width: s.eye_width,
        eye_height: s.eye_height,
        named_width,
        named_height,
        projection: s.projection,
    }
}

/// The headset's chaperone, in the shape OpenVR's driver docs give it: one universe. The client
/// sends heights above the floor, so the standing origin is the raw origin and the seated origin
/// is [`SEATED_ORIGIN_M`] above it. SteamVR adds a `translation` to a raw position to get the
/// position in that space, so an origin above the raw origin has a negative one.
///
/// The docs name the first key `json_id`, but SteamVR reads `jsonid`, as in its other JSON files,
/// and refuses a chaperone without it. OpenVR has a calibration error for missing collision
/// bounds (`ChaperoneCalibrationState_Error_CollisionBoundsInvalid`), so the universe has walls.
/// The host does not know the player's room, so the walls stand out of anyone's reach.
/// It never changes, so its time is fixed.
fn chaperone() -> String {
    let h = BOUNDS_M / 2.0;
    let corners = [(-h, -h), (h, -h), (h, h), (-h, h)];
    let walls: Vec<String> = (0..4)
        .map(|i| {
            let ((x0, z0), (x1, z1)) = (corners[i], corners[(i + 1) % 4]);
            format!("[[{x0},0,{z0}],[{x0},{WALL_M},{z0}],[{x1},{WALL_M},{z1}],[{x1},0,{z1}]]")
        })
        .collect();
    let origin = |y: f32| format!(r#"{{"translation":[0,{y},0],"yaw":0}}"#);
    let (standing, seated) = (origin(0.0), origin(-SEATED_ORIGIN_M));
    format!(
        r#"{{"jsonid":"chaperone_info","version":5,"time":"2026-12-22T00:00:00","universes":[{{"collision_bounds":[{}],"play_area":[{PLAY_AREA_M},{PLAY_AREA_M}],"seated":{seated},"standing":{standing},"universeID":{UNIVERSE_ID}}}]}}"#,
        walls.join(",")
    )
}

/// The log's line for the display of a session that SteamVR is shown.
fn display_line(s: &SessionStart) -> String {
    let PfDisplay {
        named_width,
        named_height,
        ..
    } = display_of(s);
    let [across, down] = s.strongest_shape;
    format!(
        "headset display for session {}: {}x{} per eye, games are told {named_width}x{named_height}, \
         strongest shape {across:.3} {down:.3}",
        s.session, s.eye_width, s.eye_height
    )
}

/// Sets what a session changes of the headset's properties, and logs its display.
fn set_session_props(container: u64, s: &SessionStart) {
    ffi::log(&display_line(s));
    ffi::pf_shim_prop_f32(
        container,
        prop::DISPLAY_FREQUENCY,
        s.refresh_mhz as f32 / 1000.0,
    );
    ffi::pf_shim_prop_f32(container, prop::USER_IPD_METERS, s.ipd_m);
    let photons = s.vsync_to_photons_ns as f32 / 1e9;
    ffi::pf_shim_prop_f32(container, prop::SECONDS_FROM_VSYNC_TO_PHOTONS, photons);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(n: u32) -> SessionStart {
        SessionStart {
            session: n,
            eye_width: 64,
            eye_height: 32,
            refresh_mhz: 90_000,
            flags: 0,
            vsync_to_photons_ns: 0,
            ipd_m: 0.063,
            projection: [[-1.0, 1.0, -1.0, 1.0]; 2],
            strongest_shape: pf_vr_proto::shape::FLAT,
        }
    }

    #[test]
    fn each_process_event_has_its_line() {
        let line = |event, forced, lost| process_line(event, 1234, forced, lost);
        let is = |event, forced, lost, want: &str| {
            assert_eq!(line(event, forced, lost).as_deref(), Some(want));
        };
        is(1306, false, false, "process 1234 connected");
        is(1307, false, false, "process 1234 left");
        is(1307, true, false, "process 1234 left, forced");
        is(1307, false, true, "process 1234 left, connection lost");
        is(
            1307,
            true,
            true,
            "process 1234 left, forced, connection lost",
        );
        is(701, false, false, "process 1234 quits");
        is(700, false, false, "steamvr quits, process 1234");
        assert_eq!(line(502, false, false), None);
    }

    /// The stream keeps its size. A game is told it too in a flat session, and a larger one where
    /// the client reads a shape.
    #[test]
    fn a_games_size_follows_the_strongest_shape() {
        let mut s = session(1);
        let sizes = |s: &SessionStart| {
            let d = display_of(s);
            [d.eye_width, d.eye_height, d.named_width, d.named_height]
        };
        assert_eq!(sizes(&s), [64, 32, 64, 32]);
        s.strongest_shape = [1.0, 0.0];
        assert_eq!(sizes(&s), [64, 32, 74, 32]);
    }

    /// A headset counts by its class, and ours by its serial never does.
    #[test]
    fn only_another_drivers_headset_counts() {
        let dev = |class, serial: &str| (class, serial.to_string());
        assert!(!other_headset([]));
        assert!(!other_headset([dev(CLASS_HMD, SERIAL)]));
        assert!(!other_headset([
            dev(2, "a controller"),
            dev(4, "a base station")
        ]));
        assert!(other_headset([dev(CLASS_HMD, "Null Serial Number")]));
        assert!(other_headset([dev(CLASS_HMD, SERIAL), dev(CLASS_HMD, "")]));
    }

    /// The chaperone is one universe, the headset's own, with the standing origin at the raw origin
    /// and four walls 50 m from it. Each wall is an upright rectangle whose corners run
    /// bottom, top, top, bottom, so its outline does not cross itself.
    #[test]
    fn the_chaperone_is_the_headsets_universe() {
        let json: serde_json::Value = serde_json::from_str(&chaperone()).expect("valid JSON");
        assert_eq!(json["jsonid"], "chaperone_info");
        assert_eq!(json["version"], 5);
        let universes = json["universes"].as_array().expect("universes");
        assert_eq!(universes.len(), 1);
        let u = &universes[0];
        assert_eq!(u["universeID"].as_u64(), Some(u64::from(UNIVERSE_ID)));
        let numbers = |v: &serde_json::Value| -> Vec<f64> {
            let all = v.as_array().expect("an array").iter();
            all.map(|n| n.as_f64().expect("a number")).collect()
        };
        assert_eq!(numbers(&u["standing"]["translation"]), [0.0; 3]);
        // Added to a head 1.6 m above the floor, this gives seated height 0.
        assert_eq!(numbers(&u["seated"]["translation"]), [0.0, -1.6, 0.0]);
        for origin in [&u["standing"], &u["seated"]] {
            assert_eq!(origin["yaw"].as_f64(), Some(0.0));
        }
        let side = f64::from(PLAY_AREA_M);
        assert_eq!(numbers(&u["play_area"]), [side, side]);
        let walls = u["collision_bounds"].as_array().expect("collision bounds");
        assert_eq!(walls.len(), 4);
        let (half, height) = (f64::from(BOUNDS_M) / 2.0, f64::from(WALL_M));
        for wall in walls {
            let corners = wall.as_array().expect("a wall").iter().map(&numbers);
            let corners: Vec<Vec<f64>> = corners.collect();
            assert_eq!(corners.len(), 4);
            assert!(corners.iter().all(|c| c.len() == 3));
            assert!(corners.iter().all(|c| c[0].abs().max(c[2].abs()) == half));
            let heights: Vec<f64> = corners.iter().map(|c| c[1]).collect();
            assert_eq!(heights, [0.0, height, height, 0.0]);
            let ground = |c: &Vec<f64>| (c[0], c[2]);
            assert_eq!(ground(&corners[0]), ground(&corners[1]));
            assert_eq!(ground(&corners[2]), ground(&corners[3]));
            assert_ne!(ground(&corners[0]), ground(&corners[2]));
        }
    }

    /// The log line of a session's display names the size games are told and the strongest shape.
    #[test]
    fn the_log_names_a_sessions_display() {
        let s = SessionStart {
            eye_width: 2000,
            eye_height: 2040,
            strongest_shape: [0.8, 1.0],
            ..session(3)
        };
        assert_eq!(
            display_line(&s),
            "headset display for session 3: 2000x2040 per eye, games are told 2092x2356, \
             strongest shape 0.800 1.000"
        );
    }

    /// The headset is added once, at the first session; each later session shows its display
    /// once, and a restarted host's session 1 is new although the last host had a session 1.
    #[test]
    fn each_new_session_shows_its_display_once() {
        let mut dev = Device::default();
        assert_eq!(dev.step(1, None), Step::Nothing);
        assert_eq!(dev.step(1, Some(&session(1))), Step::Add);
        assert_eq!(
            dev.step(1, Some(&session(1))),
            Step::Nothing,
            "not activated yet"
        );
        dev.container = Some(9);
        dev.shown = Some((1, 1));
        assert_eq!(dev.step(1, Some(&session(1))), Step::Nothing);
        assert_eq!(dev.step(1, None), Step::Nothing);
        assert_eq!(dev.step(1, Some(&session(2))), Step::Show(9));
        assert_eq!(dev.step(1, Some(&session(2))), Step::Nothing);
        assert_eq!(dev.step(2, Some(&session(1))), Step::Show(9));
        assert_eq!(dev.step(2, Some(&session(1))), Step::Nothing);
    }
}
