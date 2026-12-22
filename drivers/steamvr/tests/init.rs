//! `Init` and `Cleanup` through the library's one export, as vrserver calls them. It is a single
//! test, because the open files and threads it counts belong to the whole process, and it runs
//! in a child with a `HOME` of its own, where the library looks for the host.
#![cfg(target_os = "linux")]

use driver_punktfunk as _;
use pf_vr::VrServer;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::Mutex;

/// A C++ object: a pointer to its table of virtual functions.
type Object<T> = *const *const T;

/// The first virtual functions of `IServerTrackedDeviceProvider`.
#[repr(C)]
struct Provider {
    init: unsafe extern "C" fn(Object<Provider>, Object<GetInterface>) -> i32,
    cleanup: unsafe extern "C" fn(Object<Provider>),
}

type Log = unsafe extern "C" fn(*const c_void, *const c_char);
type GetInterface = unsafe extern "C" fn(*const c_void, *const c_char, *mut c_int) -> *const c_void;

unsafe extern "C" {
    fn HmdDriverFactory(name: *const c_char, code: *mut c_int) -> Object<Provider>;
}

/// Set in the child.
const CHILD: &str = "PF_VR_INIT_TEST";

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `IVRDriverLog::Log`, the first function of the one interface the fake vrserver has.
unsafe extern "C" fn log(_: *const c_void, line: *const c_char) {
    // SAFETY: the shim passes a NUL-terminated string.
    let line = unsafe { CStr::from_ptr(line) }.to_string_lossy();
    let mut lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
    lines.push(line.into_owned());
}

/// `IVRDriverContext::GetGenericInterface`: the log, whatever `name` asks for.
unsafe extern "C" fn interface(_: *const c_void, _: *const c_char, _: *mut c_int) -> *const c_void {
    static LOG: &Log = &(log as Log);
    (&raw const LOG).cast()
}

/// This process's threads and open files.
fn running() -> [usize; 2] {
    ["/proc/self/task", "/proc/self/fd"].map(|d| std::fs::read_dir(d).unwrap().count())
}

#[test]
fn the_driver_starts_only_beside_a_host() {
    if std::env::var_os(CHILD).is_none() {
        let home = std::env::temp_dir().join(format!("pf-vr-driver-init-{}", std::process::id()));
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "the_driver_starts_only_beside_a_host"])
            .env(CHILD, "1")
            .env("HOME", &home)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(home);
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    let path = VrServer::default_path().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();

    let name = c"IServerTrackedDeviceProvider_004".as_ptr();
    // SAFETY: `name` is a string and a null code is allowed.
    let provider = unsafe { HmdDriverFactory(name, std::ptr::null_mut()) };
    let table = &(interface as GetInterface);
    // SAFETY: the provider and the context outlive every call, and the shim calls the context's
    // first function alone.
    let init = || unsafe { ((**provider).init)(provider, &raw const table as _) };
    // SAFETY: as above.
    let cleanup = || unsafe { ((**provider).cleanup)(provider) };

    let before = running();
    for found in ["no file", "a dead file"] {
        assert_eq!(init(), 108, "{found}: VRInitError_Init_HmdNotFound");
        let lines = std::mem::take(&mut *LINES.lock().unwrap());
        assert_eq!(lines.len(), 1, "{found}: {lines:?}");
        assert_eq!(running(), before, "{found}");
        cleanup();
        drop(std::os::unix::net::UnixListener::bind(&path));
        assert!(path.exists());
    }

    let _server = VrServer::bind(&path).unwrap();
    // Past the host, the first line is about the Vulkan device, found or not.
    let code = init();
    let lines = std::mem::take(&mut *LINES.lock().unwrap());
    let device = |l: &String| l.starts_with("renders on ") || l.starts_with("vulkan device: ");
    assert!(lines.first().is_some_and(device), "{code}: {lines:?}");
    cleanup();
}
