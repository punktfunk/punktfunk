//! The boundary with `shim.cpp`: the records both sides read, the `pf_shim_*` calls into
//! vrserver, and the `pf_*` entry points the shim forwards OpenVR's calls to. The entry points
//! reach the shim as a table of pointers at the factory call, so the library exports
//! `HmdDriverFactory` alone. An entry point never unwinds into vrserver: a panic inside one is
//! caught and the call does nothing.

use crate::driver;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// One device's pose, as the shim turns it into a `DriverPose_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PfPose {
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    /// `w, x, y, z`.
    pub rotation: [f64; 4],
    /// Radians per second about the device's own axes.
    pub angular_velocity: [f64; 3],
    /// Seconds from the `PoseUpdated` call back to the pose's sample; negative for a past pose.
    pub time_offset: f64,
    /// An OpenVR `ETrackingResult`.
    pub result: i32,
    pub valid: u8,
    pub connected: u8,
}

/// The headset's display.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PfDisplay {
    pub eye_width: u32,
    pub eye_height: u32,
    /// The size SteamVR gives a game for an eye's picture. An eye's part of the stream, the window
    /// and the viewports keep `eye_width` by `eye_height`.
    pub named_width: u32,
    pub named_height: u32,
    /// Per eye: left, right, top, bottom tangents.
    pub projection: [[f32; 4]; 2],
}

/// What an input component holds, as `pf_shim_component` numbers the kinds.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Component {
    /// On or off.
    Button = 0,
    /// From 0 to 1.
    Scalar = 1,
    /// One axis of a stick, from −1 to 1.
    Stick = 2,
    /// A vibration motor: SteamVR drives it.
    Haptic = 3,
    /// Where the player looks: [`gaze_updated`].
    Gaze = 4,
}

/// OpenVR's `SwapTextureSetDesc_t`. `format` is a `VkFormat` on Linux.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SwapDesc {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub samples: u32,
}

/// OpenVR's `SwapTextureSet_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SwapSet {
    pub handles: [u64; 3],
    pub flags: u32,
}

/// OpenVR's `SubmitLayerPerEye_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LayerEye {
    pub texture: u64,
    pub depth: u64,
    /// uMin, vMin, uMax, vMax.
    pub bounds: [f32; 4],
    /// The matrix the layer's depth buffer was drawn with, by rows; [`crate::fov::place`] judges
    /// whether it is a projection.
    pub projection: [[f32; 4]; 4],
    /// The head pose the layer was drawn for, a 3×4 row-major matrix.
    pub pose: [[f32; 4]; 3],
    /// How far ahead of the `SubmitLayer` call the pose was predicted.
    pub prediction_s: f32,
}

const _: () = assert!(size_of::<PfPose>() == 120 && size_of::<PfDisplay>() == 48);
const _: () = assert!(size_of::<SwapDesc>() == 16 && size_of::<SwapSet>() == 32);
const _: () = assert!(size_of::<LayerEye>() == 152 && std::mem::offset_of!(LayerEye, pose) == 96);

// The definitions in shim.cpp, with the same parameter types. Each one does nothing without a
// driver context, so every call is sound with or without vrserver around.
unsafe extern "C" {
    fn pf_shim_factory(name: *const c_char, code: *mut c_int, calls: *const Calls) -> *mut c_void;
    fn pf_shim_log(line: *const c_char);
    fn pf_shim_add_hmd(serial: *const c_char) -> bool;
    fn pf_shim_add_controller(n: u32, serial: *const c_char) -> bool;
    fn pf_shim_pose(id: u32, pose: *const PfPose);
    fn pf_shim_display(id: u32, display: *const PfDisplay);
    pub safe fn pf_shim_prop_f32(container: u64, prop: u32, value: f32);
    pub safe fn pf_shim_prop_bool(container: u64, prop: u32, value: bool);
    pub safe fn pf_shim_prop_i32(container: u64, prop: u32, value: i32);
    pub safe fn pf_shim_prop_u64(container: u64, prop: u32, value: u64);
    fn pf_shim_prop_str(container: u64, prop: u32, value: *const c_char);
    pub safe fn pf_shim_worn(container: u64);
    fn pf_shim_component(container: u64, path: *const c_char, kind: u32) -> u64;
    safe fn pf_shim_button(component: u64, on: bool, offset_s: f64);
    safe fn pf_shim_scalar(component: u64, value: f32, offset_s: f64);
    safe fn pf_shim_gaze(
        component: u64,
        active: bool,
        x: f32,
        y: f32,
        z: f32,
        offset_s: f64,
    ) -> i32;
    pub safe fn pf_shim_vsync();
    pub safe fn pf_shim_quit(id: u32);
    fn pf_shim_device(id: u32, serial: *mut c_char, len: u32) -> i32;
    fn pf_shim_new_image(format: u32, width: u32, height: u32, usage: u32, out: *mut u64) -> bool;
    /// A new descriptor the caller owns, or -1. Takes a reference on `handle`.
    ///
    /// # Safety
    /// A descriptor that comes back carries a reference: the caller drops it once, with
    /// `pf_shim_unref`, when it no longer uses the resource.
    pub fn pf_shim_fd(handle: u64) -> c_int;
    /// Drops one reference on `handle`; vrserver frees the resource with its last one.
    ///
    /// # Safety
    /// The caller holds a reference on `handle` (from its creation or `pf_shim_fd`) and gives it
    /// up: nothing of this driver reads the resource through that reference afterwards.
    pub fn pf_shim_unref(handle: u64);
}

/// `PfCalls` in `shim.cpp`, field for field.
#[repr(C)]
pub struct Calls {
    init: extern "C" fn() -> i32,
    cleanup: extern "C" fn(),
    run_frame: extern "C" fn(),
    activate: extern "C" fn(u32, u64),
    deactivate: extern "C" fn(),
    pose: unsafe extern "C" fn(*mut PfPose),
    display: unsafe extern "C" fn(*mut PfDisplay),
    create_swap_set: unsafe extern "C" fn(u32, *const SwapDesc, *mut SwapSet),
    destroy_swap_set: extern "C" fn(u64),
    destroy_swap_sets: extern "C" fn(u32),
    next_swap_index: unsafe extern "C" fn(*const [u64; 2], *mut [u32; 2]),
    submit_layer: unsafe extern "C" fn(*const [LayerEye; 2]),
    present: extern "C" fn(),
    post_present: extern "C" fn(),
    wrong_adapter: extern "C" fn(u32),
    activate_controller: extern "C" fn(u32, u32, u64),
    deactivate_controller: extern "C" fn(u32),
    haptic: extern "C" fn(u64, f32, f32, f32),
    dashboard: extern "C" fn(bool),
    process: extern "C" fn(u32, u32, bool, bool),
}

const _: () = assert!(size_of::<Calls>() == 20 * size_of::<usize>());

static CALLS: Calls = Calls {
    init: pf_init,
    cleanup: pf_cleanup,
    run_frame: pf_run_frame,
    activate: pf_activate,
    deactivate: pf_deactivate,
    pose: pf_pose,
    display: pf_display,
    create_swap_set: pf_create_swap_set,
    destroy_swap_set: pf_destroy_swap_set,
    destroy_swap_sets: pf_destroy_swap_sets,
    next_swap_index: pf_next_swap_index,
    submit_layer: pf_submit_layer,
    present: pf_present,
    post_present: pf_post_present,
    wrong_adapter: pf_wrong_adapter,
    activate_controller: pf_activate_controller,
    deactivate_controller: pf_deactivate_controller,
    haptic: pf_haptic,
    dashboard: pf_dashboard,
    process: pf_process,
};

/// A new shared image from vrserver, with the one reference its creation holds.
pub fn new_image(format: u32, width: u32, height: u32, usage: u32) -> Option<u64> {
    let mut handle = 0;
    // SAFETY: `handle` is a local the call writes.
    unsafe { pf_shim_new_image(format, width, height, usage, &mut handle) }.then_some(handle)
}

/// One line in vrserver's log, prefixed with the driver's name by vrserver.
pub fn log(line: &str) {
    let line = CString::new(line.replace('\0', " ")).unwrap_or_default();
    // SAFETY: `line` is a NUL-terminated string that lives across the call.
    unsafe { pf_shim_log(line.as_ptr()) };
    #[cfg(test)]
    eprintln!("{}", line.to_string_lossy());
}

pub fn add_hmd(serial: &str) -> bool {
    let serial = CString::new(serial).unwrap_or_default();
    // SAFETY: `serial` is a NUL-terminated string that lives across the call.
    unsafe { pf_shim_add_hmd(serial.as_ptr()) }
}

/// Adds controller device `n` of [`crate::controller::DEVICES`].
pub fn add_controller(n: usize, serial: &str) -> bool {
    let serial = CString::new(serial).unwrap_or_default();
    // SAFETY: `serial` is a NUL-terminated string that lives across the call.
    unsafe { pf_shim_add_controller(n as u32, serial.as_ptr()) }
}

/// A new input or output component at `path`: its handle, 0 when vrserver refused it.
pub fn component(container: u64, path: &str, kind: Component) -> u64 {
    let path = CString::new(path).unwrap_or_default();
    // SAFETY: `path` is a NUL-terminated string that lives across the call.
    unsafe { pf_shim_component(container, path.as_ptr(), kind as u32) }
}

/// The value of input `component` since `offset_s` seconds from now, 0 or negative; a button is
/// down at anything but 0.
pub fn input_updated(component: u64, kind: Component, value: f32, offset_s: f64) {
    match kind {
        Component::Button => pf_shim_button(component, value != 0.0, offset_s),
        Component::Scalar | Component::Stick => pf_shim_scalar(component, value, offset_s),
        Component::Haptic | Component::Gaze => {}
    }
}

/// Where the player looks, for eye tracking `component`: a point in head space, and its reading's
/// time in seconds from now, 0 or negative. `None` says that it is not known. Returns vrserver's
/// `EVRInputError`, 0 when it took the update.
pub fn gaze_updated(component: u64, gaze: Option<([f32; 3], f64)>) -> i32 {
    let ([x, y, z], offset_s) = gaze.unwrap_or_default();
    pf_shim_gaze(component, gaze.is_some(), x, y, z, offset_s)
}

pub fn pose_updated(id: u32, pose: &PfPose) {
    // SAFETY: `pose` points to a whole `PfPose`, which the shim copies before returning.
    unsafe { pf_shim_pose(id, pose) };
}

pub fn display_changed(id: u32, display: &PfDisplay) {
    // SAFETY: `display` points to a whole `PfDisplay`, which the shim reads before returning.
    unsafe { pf_shim_display(id, display) };
}

pub fn prop_str(container: u64, prop: u32, value: &str) {
    let value = CString::new(value).unwrap_or_default();
    // SAFETY: `value` is a NUL-terminated string that lives across the call.
    unsafe { pf_shim_prop_str(container, prop, value.as_ptr()) };
}

/// Tracked device `id`'s class, 0 when vrserver has none there, and its serial number.
pub fn device(id: u32) -> (i32, String) {
    let mut serial = [0u8; 128];
    // SAFETY: the shim writes at most `serial.len()` bytes into the local, then returns.
    let class = unsafe { pf_shim_device(id, serial.as_mut_ptr().cast(), serial.len() as u32) };
    let serial = CStr::from_bytes_until_nul(&serial)
        .map_or_else(|_| String::new(), |s| s.to_string_lossy().into_owned());
    (class, serial)
}

/// Runs an entry point's body; a panic becomes `fallback`, logged once per call.
fn guard<T>(fallback: T, body: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or_else(|_| {
        log("a driver call panicked and did nothing");
        fallback
    })
}

/// What vrserver looks up first in the library.
///
/// # Safety
/// `name` is a NUL-terminated string and `code` is null or points to an `int`, as OpenVR passes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HmdDriverFactory(name: *const c_char, code: *mut c_int) -> *mut c_void {
    // SAFETY: the caller's contract above is the shim's; `CALLS` lives for the whole program.
    guard(std::ptr::null_mut(), || unsafe {
        pf_shim_factory(name, code, &CALLS)
    })
}

extern "C" fn pf_init() -> i32 {
    guard(driver::INIT_FAILED, || {
        driver::init(pf_vr_proto::default_socket())
    })
}

extern "C" fn pf_cleanup() {
    guard((), driver::cleanup);
}

extern "C" fn pf_run_frame() {
    guard((), driver::run_frame);
}

extern "C" fn pf_activate(id: u32, container: u64) {
    guard((), || driver::activate(id, container));
}

extern "C" fn pf_deactivate() {
    guard((), driver::deactivate);
}

/// # Safety
/// `out` points to a writable `PfPose`.
unsafe extern "C" fn pf_pose(out: *mut PfPose) {
    let pose = guard(crate::pose::disconnected(), driver::pose);
    // SAFETY: the caller hands a writable `PfPose`.
    unsafe { out.write(pose) };
}

/// # Safety
/// `out` points to a writable `PfDisplay`.
unsafe extern "C" fn pf_display(out: *mut PfDisplay) {
    let display = guard(driver::FALLBACK_DISPLAY, driver::display);
    // SAFETY: the caller hands a writable `PfDisplay`.
    unsafe { out.write(display) };
}

fn frames() -> Option<std::sync::Arc<crate::present::Frames>> {
    driver::frames()
}

/// # Safety
/// `desc` points to a whole `SwapDesc` and `out` to a writable `SwapSet`.
unsafe extern "C" fn pf_create_swap_set(pid: u32, desc: *const SwapDesc, out: *mut SwapSet) {
    // SAFETY: the caller hands a whole `SwapDesc`.
    let desc = unsafe { *desc };
    let set = guard(SwapSet::default(), || {
        frames().map_or_else(SwapSet::default, |f| f.create_set(pid, &desc))
    });
    // SAFETY: the caller hands a writable `SwapSet`.
    unsafe { out.write(set) };
}

extern "C" fn pf_destroy_swap_set(handle: u64) {
    guard((), || frames().map_or((), |f| f.destroy_set(handle)));
}

extern "C" fn pf_destroy_swap_sets(pid: u32) {
    guard((), || frames().map_or((), |f| f.destroy_sets(pid)));
}

/// # Safety
/// `handles` points to two handles and `indices` to two writable indices.
unsafe extern "C" fn pf_next_swap_index(handles: *const [u64; 2], indices: *mut [u32; 2]) {
    // SAFETY: the caller hands two handles.
    let handles = unsafe { *handles };
    let next = guard([0; 2], || {
        frames().map_or([0; 2], |f| handles.map(|h| f.next_index(h)))
    });
    // SAFETY: the caller hands two writable indices.
    unsafe { indices.write(next) };
}

/// # Safety
/// `eyes` points to two whole `LayerEye`s.
unsafe extern "C" fn pf_submit_layer(eyes: *const [LayerEye; 2]) {
    // SAFETY: the caller hands two whole layers.
    let eyes = unsafe { *eyes };
    guard((), || frames().map_or((), |f| f.submit_layer(&eyes)));
}

extern "C" fn pf_present() {
    guard((), || frames().map_or((), |f| f.present()));
}

extern "C" fn pf_post_present() {
    guard((), || frames().map_or((), |f| f.post_present()));
}

/// vrserver's `VREvent_SceneApplicationUsingWrongGraphicsAdapter`: game `pid` renders on another
/// GPU than the one the headset names.
extern "C" fn pf_wrong_adapter(pid: u32) {
    guard((), || driver::wrong_adapter(pid));
}

/// vrserver activates or drops controller device `n`.
extern "C" fn pf_activate_controller(n: u32, id: u32, container: u64) {
    guard((), || {
        driver::activate_controller(n as usize, id, container)
    });
}

extern "C" fn pf_deactivate_controller(n: u32) {
    guard((), || driver::deactivate_controller(n as usize));
}

/// vrserver's `VREvent_Input_HapticVibration`, which `RunFrame` polls.
extern "C" fn pf_haptic(component: u64, seconds: f32, hertz: f32, amplitude: f32) {
    guard((), || driver::haptic(component, seconds, hertz, amplitude));
}

/// vrserver's `VREvent_DashboardActivated` and `VREvent_DashboardDeactivated`, which `RunFrame`
/// polls.
extern "C" fn pf_dashboard(open: bool) {
    guard((), || driver::dashboard(open));
}

/// vrserver's `VREvent_ProcessConnected`, `VREvent_ProcessDisconnected`, `VREvent_ProcessQuit`
/// and `VREvent_Quit`, which `RunFrame` polls.
extern "C" fn pf_process(event: u32, pid: u32, forced: bool, lost: bool) {
    guard((), || driver::process(event, pid, forced, lost));
}

/// A vrserver of plain function tables, so a test runs the shim's own C++.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::tests::both;
    use crate::controller::Hands;
    use crate::driver::{prop, EyeTracking};
    use crate::pose::tests::looking;
    use crate::present::Times;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::sync::{LazyLock, Mutex, MutexGuard};

    /// What the driver told vrserver.
    struct Seen {
        refuses: bool,
        /// Each add's serial number and class, refused ones too.
        offers: Vec<(String, i32)>,
        /// The device of each pose, in the order told.
        poses: Vec<u32>,
        /// The properties by container and number.
        props: BTreeMap<(u64, u32), Vec<u8>>,
        /// The events `PollNextEvent` still has, by number.
        events: &'static [u32],
        /// The table's entries that `RunFrame` called for them.
        heard: Vec<&'static str>,
        /// The container and the path of each eye tracking component, refused ones too.
        eyes: Vec<(u64, String)>,
        /// Each update of such a component: its handle, the data and the offset.
        gazes: Vec<(u64, EyeData, f64)>,
        /// The device and the size of each `SetRecommendedRenderTargetSize`.
        sizes: Vec<(u32, [u32; 2])>,
    }

    thread_local! {
        /// The driver's lines in vrserver's log, from this thread's test alone.
        static LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    /// OpenVR's `VREyeTrackingData_t`.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct EyeData {
        /// Active, valid, tracked.
        flags: [bool; 3],
        origin: [f32; 3],
        target: [f32; 3],
    }

    /// The container whose eye tracking component vrserver refuses, and the one whose component
    /// it creates and takes no update of. A component's handle is its container's number plus
    /// [`HANDLE`].
    const REFUSED: u64 = 70;
    const NO_UPDATES: u64 = 75;
    const HANDLE: u64 = 500;

    static SEEN: Mutex<Seen> = Mutex::new(Seen {
        refuses: true,
        offers: Vec::new(),
        poses: Vec::new(),
        props: BTreeMap::new(),
        events: &[],
        heard: Vec::new(),
        eyes: Vec::new(),
        gazes: Vec::new(),
        sizes: Vec::new(),
    });

    /// No panic, since vrserver's functions call it: one that unwinds out of them ends the process.
    fn seen() -> MutexGuard<'static, Seen> {
        SEEN.lock().unwrap_or_else(|e| e.into_inner())
    }

    static HANDS: LazyLock<Hands> = LazyLock::new(|| Hands::new(None, false));
    /// The interfaces the fake has: the host, the properties, the inputs, the log, and one that
    /// does nothing.
    static FAKES: LazyLock<[usize; 5]> = LazyLock::new(|| {
        [
            object(&[
                (0, device_added as *const c_void),
                (1, pose_told as *const c_void),
                (5, next_event as *const c_void),
                (11, size_told as *const c_void),
            ]),
            object(&[
                (1, write_props as *const c_void),
                (3, container_of as *const c_void),
            ]),
            object(&[
                (9, create_eyes as *const c_void),
                (10, update_eyes as *const c_void),
            ]),
            object(&[(0, logged as *const c_void)]),
            object(&[]),
        ]
    });

    /// The shim's provider after its `Init` with the fake. The shim has one driver context and one
    /// table of calls, so every test shares this one.
    static PROVIDER: LazyLock<usize> = LazyLock::new(|| {
        let calls: &'static Calls = Box::leak(Box::new(Calls {
            init,
            activate_controller: activated,
            wrong_adapter: heard_adapter,
            haptic: heard_haptic,
            dashboard: heard_dashboard,
            process: heard_process,
            ..CALLS
        }));
        let name = c"IServerTrackedDeviceProvider_004".as_ptr();
        let context = object(&[(0, interface as *const c_void)]);
        // SAFETY: the name is a string, a null code is allowed, and the table lives on.
        let provider = unsafe { pf_shim_factory(name, std::ptr::null_mut(), calls) }
            .cast::<*const extern "C" fn(*const c_void, usize) -> i32>();
        assert!(!provider.is_null());
        // SAFETY: the provider's first virtual function is `Init`, which takes the context.
        assert_eq!(unsafe { (**provider)(provider.cast(), context) }, 0);
        provider as usize
    });

    /// A C++ object whose virtual functions are `methods`, by their place in the class; any other
    /// one returns 0. It lives for the rest of the program.
    fn object(methods: &[(usize, *const c_void)]) -> usize {
        let mut table = [nothing as *const c_void; 16];
        for (place, method) in methods {
            table[*place] = *method;
        }
        let table: &'static _ = Box::leak(Box::new(table));
        std::ptr::from_ref(Box::leak(Box::new(table.as_ptr()))) as usize
    }

    extern "C" fn nothing() -> u64 {
        0
    }

    /// # Safety
    /// `name` is a NUL-terminated string.
    unsafe extern "C" fn interface(_: usize, name: *const c_char, _: *mut c_int) -> usize {
        // SAFETY: the caller's contract.
        let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
        let [host, props, input, log, other] = *FAKES;
        match &*name {
            "IVRServerDriverHost_006" => host,
            "IVRProperties_001" => props,
            "IVRDriverInput_004" => input,
            "IVRDriverLog_001" => log,
            _ => other,
        }
    }

    /// `TrackedDeviceAdded`. It activates the device before it returns, as vrserver may.
    ///
    /// # Safety
    /// `serial` is a NUL-terminated string and `device` an `ITrackedDeviceServerDriver`.
    unsafe extern "C" fn device_added(
        _: usize,
        serial: *const c_char,
        class: i32,
        device: *const *const unsafe extern "C" fn(*const c_void, u32) -> i32,
    ) -> bool {
        let id = {
            let mut seen = seen();
            // SAFETY: the caller's contract.
            let serial = unsafe { CStr::from_ptr(serial) }.to_string_lossy();
            seen.offers.push((serial.into_owned(), class));
            if seen.refuses {
                return false;
            }
            seen.offers.len() as u32
        };
        // SAFETY: the caller's contract; `Activate` is the class's first virtual function.
        unsafe { (**device)(device.cast(), id) == 0 }
    }

    /// `TrackedDevicePoseUpdated`.
    extern "C" fn pose_told(_: usize, id: u32, _: *const c_void, _: u32) {
        seen().poses.push(id);
    }

    /// `SetRecommendedRenderTargetSize`.
    extern "C" fn size_told(_: usize, id: u32, width: u32, height: u32) {
        seen().sizes.push((id, [width, height]));
    }

    /// `PollNextEvent`. The event carries zeroes for its data.
    ///
    /// # Safety
    /// `event` points to `len` writable bytes, a `VREvent_t`.
    unsafe extern "C" fn next_event(_: usize, event: *mut u32, len: u32) -> bool {
        let mut seen = seen();
        let events = seen.events;
        let Some((next, rest)) = events.split_first() else {
            return false;
        };
        seen.events = rest;
        // SAFETY: the caller's contract; the event's number is its first field.
        unsafe {
            event.cast::<u8>().write_bytes(0, len as usize);
            event.write(*next);
        }
        true
    }

    extern "C" fn container_of(_: usize, id: u32) -> u64 {
        1000 + u64::from(id)
    }

    /// OpenVR's `PropertyWrite_t`.
    #[repr(C)]
    struct Write {
        prop: u32,
        kind: i32,
        set_error: i32,
        value: *const u8,
        len: u32,
        tag: u32,
        error: i32,
    }

    /// # Safety
    /// `writes` points to `count` whole records, and each value has the length its record names.
    unsafe extern "C" fn write_props(_: usize, c: u64, writes: *const Write, count: u32) -> i32 {
        // SAFETY: the caller's contract.
        for w in unsafe { std::slice::from_raw_parts(writes, count as usize) } {
            // SAFETY: the caller's contract.
            let value = unsafe { std::slice::from_raw_parts(w.value, w.len as usize) };
            seen().props.insert((c, w.prop), value.to_vec());
        }
        0
    }

    /// `CreateEyeTrackingComponent`.
    ///
    /// # Safety
    /// `path` is a NUL-terminated string and `handle` points to a writable handle.
    unsafe extern "C" fn create_eyes(
        _: usize,
        container: u64,
        path: *const c_char,
        handle: *mut u64,
    ) -> i32 {
        // SAFETY: the caller's contract.
        let path = unsafe { CStr::from_ptr(path) }.to_string_lossy();
        seen().eyes.push((container, path.into_owned()));
        if container == REFUSED {
            return 19;
        }
        // SAFETY: the caller's contract.
        unsafe { handle.write(container + HANDLE) };
        0
    }

    /// `UpdateEyeTrackingComponent`.
    ///
    /// # Safety
    /// `data` points to a whole record.
    unsafe extern "C" fn update_eyes(_: usize, handle: u64, data: *const EyeData, s: f64) -> i32 {
        // SAFETY: the caller's contract.
        let data = unsafe { *data };
        seen().gazes.push((handle, data, s));
        if handle == NO_UPDATES + HANDLE {
            4
        } else {
            0
        }
    }

    /// `IVRDriverLog::Log`.
    ///
    /// # Safety
    /// `line` is a NUL-terminated string.
    unsafe extern "C" fn logged(_: usize, line: *const c_char) {
        // SAFETY: the caller's contract.
        let line = unsafe { CStr::from_ptr(line) }.to_string_lossy();
        LINES.with_borrow_mut(|lines| lines.push(line.into_owned()));
    }

    /// The updates vrserver got for the component with this handle.
    fn told(handle: u64) -> Vec<(EyeData, f64)> {
        let seen = seen();
        let own = seen.gazes.iter().filter(|(h, ..)| *h == handle);
        own.map(|(_, data, offset_s)| (*data, *offset_s)).collect()
    }

    /// The headset whose properties are `container`, activated in the fake.
    fn eyes_of(container: u64) -> EyeTracking {
        let _ = *PROVIDER;
        let eyes = EyeTracking::default();
        eyes.activate(container);
        eyes
    }

    extern "C" fn activated(n: u32, id: u32, container: u64) {
        HANDS.activate(n as usize, id, container);
    }

    extern "C" fn init() -> i32 {
        0
    }

    extern "C" fn heard_adapter(_: u32) {
        seen().heard.push("wrong adapter");
    }

    extern "C" fn heard_haptic(_: u64, _: f32, _: f32, _: f32) {
        seen().heard.push("haptic");
    }

    extern "C" fn heard_dashboard(open: bool) {
        seen().heard.push(if open { "open" } else { "closed" });
    }

    extern "C" fn heard_process(event: u32, _: u32, _: bool, _: bool) {
        seen().heard.push(match event {
            700 => "steamvr quits",
            701 => "process quits",
            1306 => "connected",
            1307 => "left",
            _ => "another event",
        });
    }

    /// `PfCalls` in `shim.cpp` and [`Calls`] name the same entries in the same order. A shift
    /// calls the wrong function inside SteamVR, and neither compiler sees both tables.
    #[test]
    fn both_call_tables_name_the_same_entries() {
        let body = |source: &'static str, start: &str, end: &str| {
            let (_, body) = source.split_once(start).expect("the table");
            body.split_once(end).expect("its end").0.lines()
        };
        let shim: Vec<&str> = body(include_str!("../shim.cpp"), "struct PfCalls {", "};")
            .filter_map(|l| Some(l.split_once("(*")?.1.split_once(')')?.0))
            .collect();
        let ours: Vec<&str> = body(include_str!("ffi.rs"), "pub struct Calls {", "\n}")
            .filter_map(|l| Some(l.trim().split_once(": ")?.0))
            .collect();
        assert_eq!(shim, ours);
        assert_eq!(ours.len() * size_of::<usize>(), size_of::<Calls>());
    }

    /// A session's display tells SteamVR the size a game is to draw, not the stream's.
    #[test]
    fn vrserver_hears_the_size_a_game_is_to_draw() {
        let _ = *PROVIDER;
        let display = PfDisplay {
            eye_width: 2000,
            eye_height: 2040,
            named_width: 2546,
            named_height: 2430,
            ..PfDisplay::default()
        };
        display_changed(9, &display);
        assert_eq!(seen().sizes, [(9, [2546, 2430])]);
    }

    /// Through the shim, each hand's device of each kind is its own: the serial number it is added
    /// under leads to that kind's type and model, and to that hand's role and charge. A refused add is
    /// tried again after a while, and an added device never. A client whose controllers have no
    /// known model comes second here and gets a Touch. When both hands change their kind, vrserver
    /// hears of the disconnected devices first. `RunFrame` calls the entry of each event it takes
    /// and passes over the others.
    #[test]
    fn vrserver_gets_each_device_as_itself() {
        let provider = *PROVIDER as *const *const extern "C" fn(*const c_void);
        seen().events = &[502, 501, 408, 503, 1700, 1306, 1307, 701, 700];
        // SAFETY: `RunFrame` is the provider's fourth virtual function and takes nothing.
        let run_frame = unsafe { *(*provider).add(3) };
        run_frame(provider.cast());
        let heard = [
            "open",
            "wrong adapter",
            "closed",
            "haptic",
            "connected",
            "left",
            "process quits",
            "steamvr quits",
        ];
        assert_eq!(seen().heard, heard);

        let waits = Times::default();
        let follow = |session, model, now_ns: u64| {
            let mut s = both(now_ns);
            (s.left.model, s.right.model) = (model, model);
            (s.left.charge, s.right.charge) = (80, 55);
            s.right.power = pf_vr_proto::pose::power::CHARGING;
            HANDS.follow(Some(s), Some((1, session)), true, now_ns, &waits);
            seen().offers.len()
        };
        let second = 1_000_000_000;
        assert_eq!(follow(1, 1, second), 2);
        let again = follow(1, 1, second + 10_000_000);
        assert_eq!(again, 2, "refused a frame ago");
        seen().refuses = false;
        assert_eq!(follow(1, 1, 60 * second), 4);
        assert_eq!(follow(1, 1, 120 * second), 4, "added");
        assert_eq!(waits.take().len(), 2, "each hand's one update");
        assert_eq!(follow(2, 0, 180 * second), 6, "another kind");
        assert_eq!(follow(2, 0, 240 * second), 6, "added");
        for (model, at, order) in [(1, 250, [5, 6, 3, 4]), (0, 260, [3, 4, 5, 6])] {
            follow(2, model, at * second);
            let poses = &seen().poses;
            assert!(poses.ends_with(&order), "model {model}: {poses:?}");
        }

        let seen = seen();
        let kinds = [
            (
                ["punktfunk-sense-left", "punktfunk-sense-right"],
                "playstation_vr2_sense",
                ["PlayStation VR2 Sense Left", "PlayStation VR2 Sense Right"],
                [
                    "{punktfunk}playstation_vr2_sense_left",
                    "{punktfunk}playstation_vr2_sense_right",
                ],
            ),
            (
                ["punktfunk-controller-left", "punktfunk-controller-right"],
                "oculus_touch",
                [
                    "Oculus Quest2 (Left Controller)",
                    "Oculus Quest2 (Right Controller)",
                ],
                [
                    "oculus_quest2_controller_left",
                    "oculus_quest2_controller_right",
                ],
            ),
        ];
        let devices = kinds
            .iter()
            .flat_map(|(serials, controller_type, models, render_models)| {
                [0, 1].map(|hand| {
                    let (serial, model) = (serials[hand], models[hand]);
                    (serial, *controller_type, model, render_models[hand])
                })
            });
        for (n, (serial, controller_type, model, render_model)) in devices.enumerate() {
            let (role, level, charging) = [(1, 0.8f32, 0), (2, 0.55, 1)][n % 2];
            let offer = (serial.to_string(), 2);
            let id = 1 + seen
                .offers
                .iter()
                .rposition(|o| *o == offer)
                .expect("added");
            let value = |prop| seen.props[&(1000 + id as u64, prop)].as_slice();
            let text = |prop| CStr::from_bytes_with_nul(value(prop)).unwrap().to_str();
            assert_eq!(text(prop::SERIAL_NUMBER), Ok(serial));
            assert_eq!(text(prop::CONTROLLER_TYPE), Ok(controller_type));
            assert_eq!(text(prop::MODEL_NUMBER), Ok(model));
            assert_eq!(text(prop::RENDER_MODEL_NAME), Ok(render_model));
            assert_eq!(value(prop::CONTROLLER_ROLE_HINT), i32::to_ne_bytes(role));
            assert_eq!(
                value(prop::DEVICE_BATTERY_PERCENTAGE),
                f32::to_ne_bytes(level)
            );
            assert_eq!(value(prop::DEVICE_IS_CHARGING), [charging]);
        }
    }

    /// To the right, up and ahead.
    const POINT: [f32; 3] = [0.48, 0.6, -0.64];
    const MS: u64 = 1_000_000;

    /// SteamVR gets a ray from the middle of the head, once for each reading: a state that repeats
    /// a reading moves its time by less than half a millisecond.
    #[test]
    fn the_headset_gets_an_eye_tracking_component() {
        let eyes = eyes_of(71);
        assert!(seen().eyes.contains(&(71, "/eyetracking".into())));
        let supported = (71, prop::SUPPORTS_XR_EYE_GAZE_INTERACTION);
        assert_eq!(seen().props[&supported], [1]);

        let now = 1_000 * MS;
        let follow = |measured_ns| {
            eyes.follow(&Some(Some(looking(POINT, POINT, measured_ns))), now);
            told(71 + HANDLE)
        };
        let updates = follow(now - 20 * MS);
        let [(data, offset_s)] = updates[..] else {
            panic!("one update: {updates:?}")
        };
        assert_eq!((data.flags, data.origin), ([true; 3], [0.0; 3]));
        let off = [0, 1, 2].map(|n| (data.target[n] - POINT[n]).abs());
        assert!(off.iter().all(|v| *v < 1e-6), "{data:?}");
        assert!((offset_s + 0.020).abs() < 1e-9, "{offset_s}");
        assert_eq!(follow(now - 20 * MS + 90_000).len(), 1, "the same reading");
        assert_eq!(follow(now - 12 * MS).len(), 2, "the next one");
        eyes.deactivate();
        assert_eq!(follow(now).len(), 2, "no headset");
    }

    /// The log names vrserver's reason, OpenXR games hear of no gaze, and nothing is updated.
    #[test]
    fn a_refused_eye_component_is_left_out() {
        LINES.take();
        let eyes = eyes_of(REFUSED);
        let supported = (REFUSED, prop::SUPPORTS_XR_EYE_GAZE_INTERACTION);
        assert_eq!(seen().props[&supported], [0]);
        let reading = Some(Some(looking(POINT, POINT, 1_000 * MS)));
        eyes.follow(&reading, 1_000 * MS);
        eyes.follow(&None, 1_000 * MS);
        assert_eq!(told(0), []);
        let refused = "eye tracking refused by vrserver: input error 19";
        assert_eq!(LINES.take(), [refused]);
    }

    /// The log tells a client that sent no gaze from a SteamVR that takes none. Its line for the
    /// first gaze comes once after each activation, its line for a refused update once.
    #[test]
    fn the_log_tells_whether_steamvr_takes_the_gaze() {
        LINES.take();
        let now = 1_000 * MS;
        let reads = |eyes: &EyeTracking| {
            for ago in [20 * MS, 10 * MS] {
                eyes.follow(&Some(Some(looking(POINT, POINT, now - ago))), now);
            }
            eyes.follow(&None, now);
            LINES.take()
        };
        let eyes = eyes_of(74);
        eyes.follow(&None, now);
        eyes.follow(&Some(Some(Default::default())), now);
        assert_eq!(LINES.take(), [""; 0], "no gaze came");
        let first = ["first gaze told to SteamVR"];
        assert_eq!(reads(&eyes), first);
        assert_eq!(reads(&eyes), [""; 0], "told before");
        eyes.activate(74);
        assert_eq!(reads(&eyes), first, "a new activation");

        let eyes = eyes_of(NO_UPDATES);
        let refused = "gaze update refused by vrserver: input error 4";
        assert_eq!(reads(&eyes), [refused]);
        eyes.activate(NO_UPDATES);
        assert_eq!(reads(&eyes), [""; 0], "refused before");
        assert_eq!(told(NO_UPDATES + HANDLE).len(), 6, "each one was tried");
    }

    /// A plane that no read settles on ends no gaze. An old one ends at the next good read.
    #[test]
    fn an_unsettled_read_ends_no_gaze() {
        let eyes = eyes_of(76);
        let now = 1_000 * MS;
        let good = Some(Some(looking(POINT, POINT, now)));
        for (read, at, updates) in [
            (&good, now, 1),
            (&Some(None), now + 11 * MS, 1),
            (&Some(None), now + 200 * MS, 1),
            (&good, now + 211 * MS, 2),
        ] {
            eyes.follow(read, at);
            assert_eq!(told(76 + HANDLE).len(), updates, "{at}");
        }
        assert_eq!(told(76 + HANDLE)[1].0.flags, [false; 3]);
    }

    /// Without a session there is no sample. SteamVR hears once that there is no gaze any more, and
    /// again after the next reading when the client falls silent.
    #[test]
    fn an_ended_session_ends_the_gaze_once() {
        let eyes = eyes_of(73);
        let now = 1_000 * MS;
        let reading = Some(Some(looking(POINT, POINT, now)));
        let none = EyeData {
            flags: [false; 3],
            origin: [0.0; 3],
            target: [0.0; 3],
        };
        eyes.follow(&None, now);
        assert_eq!(told(73 + HANDLE), [], "nothing to end");
        for (sample, at, updates, active) in [
            (&reading, now, 1, true),
            (&None, now + 11 * MS, 2, false),
            (&None, now + 22 * MS, 2, false),
            (&reading, now + 33 * MS, 3, true),
            (&reading, now + 100 * MS, 3, true),
            (&reading, now + 101 * MS, 4, false),
            (&reading, now + 112 * MS, 4, false),
        ] {
            eyes.follow(sample, at);
            let told = told(73 + HANDLE);
            assert_eq!(told.len(), updates, "{at}");
            let (data, offset_s) = told[updates - 1];
            assert_eq!(data.flags, [active; 3], "{at}");
            assert!(active || (data, offset_s) == (none, 0.0), "{at}: {data:?}");
        }
    }
}
