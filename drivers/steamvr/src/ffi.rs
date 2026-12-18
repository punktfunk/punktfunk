//! The boundary with `shim.cpp`: the records both sides read, the `pf_shim_*` calls into
//! vrserver, and the `pf_*` entry points the shim forwards OpenVR's calls to. The entry points
//! reach the shim as a table of pointers at the factory call, so the library exports
//! `HmdDriverFactory` alone. An entry point never unwinds into vrserver: a panic inside one is
//! caught and the call does nothing.

use crate::driver;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// One head pose, as the shim turns it into a `DriverPose_t`.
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
    /// Per eye: left, right, top, bottom tangents.
    pub projection: [[f32; 4]; 2],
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
    pub projection: [[f32; 4]; 4],
    /// The head pose the layer was drawn for, a 3×4 row-major matrix.
    pub pose: [[f32; 4]; 3],
    /// How far ahead of the `SubmitLayer` call the pose was predicted.
    pub prediction_s: f32,
}

const _: () = assert!(size_of::<PfPose>() == 120 && size_of::<PfDisplay>() == 40);
const _: () = assert!(size_of::<SwapDesc>() == 16 && size_of::<SwapSet>() == 32);
const _: () = assert!(size_of::<LayerEye>() == 152 && std::mem::offset_of!(LayerEye, pose) == 96);

// The definitions in shim.cpp, with the same parameter types. Each one does nothing without a
// driver context, so every call is sound with or without vrserver around.
unsafe extern "C" {
    fn pf_shim_factory(name: *const c_char, code: *mut c_int, calls: *const Calls) -> *mut c_void;
    fn pf_shim_log(line: *const c_char);
    fn pf_shim_add_hmd(serial: *const c_char) -> bool;
    fn pf_shim_pose(id: u32, pose: *const PfPose);
    fn pf_shim_display(id: u32, display: *const PfDisplay);
    pub safe fn pf_shim_prop_f32(container: u64, prop: u32, value: f32);
    pub safe fn pf_shim_prop_bool(container: u64, prop: u32, value: bool);
    pub safe fn pf_shim_prop_u64(container: u64, prop: u32, value: u64);
    fn pf_shim_prop_str(container: u64, prop: u32, value: *const c_char);
    pub safe fn pf_shim_worn(container: u64);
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
    init: extern "C" fn() -> bool,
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
}

const _: () = assert!(size_of::<Calls>() == 15 * size_of::<usize>());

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

extern "C" fn pf_init() -> bool {
    guard(false, driver::init)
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
