//! Windows-only window branding for the SDL session window.
//!
//! SDL's window class carries a generic icon. [`stamp_window_icon`] copies the
//! exe's icon resource (ordinal 1, embedded by the session binary's `build.rs`)
//! onto the HWND via `WM_SETICON` at `SM_CXSMICON` / `SM_CXICON` so Win32 does
//! not scale at draw time.
//!
//! [`set_app_user_model_id`] stamps the shared AppUserModelID on unpackaged
//! runs so the shell and session windows group as one taskbar app. Packaged
//! processes already share MSIX identity; overriding it detaches the Start-menu
//! pin, so they are left alone.
//!
//! [`window_monitor`] names the monitor the window is on, the key the HDR volume
//! lookup matches DXGI outputs against. [`window_edid`] reads that monitor's EDID;
//! [`display_edid`] reads any display's EDID. [`disable_vblank_virtualization`] lets DXGI
//! show this process the panel's real refresh under Dynamic refresh rate, and [`ClockBoost`]
//! holds that refresh at its boosted rate while a stream needs it.

use windows_sys::core::{s, w};
use windows_sys::Win32::Foundation::{APPMODEL_ERROR_NO_PACKAGE, HWND, LPARAM, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR,
    SM_CXICON, SM_CXSMICON, WM_SETICON,
};

/// Must match the WinUI shell (`clients/windows/src/main.rs`) or the two windows stop grouping.
const APP_USER_MODEL_ID: *const u16 = w!("io.unom.punktfunk.client");

/// Unpackaged runs only. Call before any window exists; later calls do not re-tag existing windows.
pub(crate) fn set_app_user_model_id() {
    // SAFETY: `GetCurrentPackageFullName` is called with `len = 0` and a NULL buffer, which is the
    // documented identity PROBE — it writes nothing and only reports whether the process is
    // packaged. `SetCurrentProcessExplicitAppUserModelID` takes a static wide literal.
    unsafe {
        let mut len: u32 = 0;
        if GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) != APPMODEL_ERROR_NO_PACKAGE {
            return; // packaged or indeterminate — do not override MSIX identity
        }
        let _ = SetCurrentProcessExplicitAppUserModelID(APP_USER_MODEL_ID);
    }
}

/// A function pointer as `GetProcAddress` returns it, before it is cast to its signature.
type Proc = unsafe extern "system" fn() -> isize;

/// `name` in system DLL `dll`, loaded from System32 only. `None` where this Windows lacks it.
/// The DLL stays loaded for the process.
fn system_proc(dll: *const u16, name: *const u8) -> Option<Proc> {
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    // SAFETY: `dll` is a static wide literal; a System32-only search loads no DLL planted beside
    // the exe.
    let module = unsafe { LoadLibraryExW(dll, std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if module.is_null() {
        return None;
    }
    // SAFETY: `module` stays loaded for the process lifetime; `name` is a static C string.
    unsafe { GetProcAddress(module, name) }
}

/// Lets this process's swap chains and v-blank waits see the panel's real refresh. Under Dynamic
/// refresh rate, DXGI otherwise shows them a fixed lower rate, 60 Hz on a 120 Hz mode. Call before
/// any swap chain exists. Windows before 11 build 22502 lacks the call, and keeps the old timing.
pub(crate) fn disable_vblank_virtualization() {
    type Disable = unsafe extern "system" fn() -> i32;
    let Some(proc) = system_proc(w!("dxgi.dll"), s!("DXGIDisableVBlankVirtualization")) else {
        return;
    };
    // SAFETY: dxgi1_6.h declares DXGIDisableVBlankVirtualization as `HRESULT WINAPI (void)`.
    let hr = unsafe { std::mem::transmute::<Proc, Disable>(proc)() };
    if hr < 0 {
        tracing::debug!(hr, "v-blank virtualization stays on");
    }
}

/// A held request that the compositor clock run at Dynamic refresh rate's boosted rate, 120 Hz
/// where it idles at 60. Windows counts each process's requests, so this holds at most one and
/// drops it with itself. A no-op before Windows 11, which lacks the call.
#[derive(Default)]
pub(crate) struct ClockBoost {
    held: bool,
    /// The monitor and stream rate last asked about: the display path is read on a change only.
    seen: Option<(isize, u32)>,
}

impl ClockBoost {
    /// Hold the request while a stream at `mhz` on `monitor` needs the boosted rate
    /// ([`pf_client_core::display_rate::monitor_boosts_past`]).
    pub(crate) fn follow(&mut self, monitor: Option<isize>, mhz: u32) {
        let Some(monitor) = monitor else {
            return;
        };
        if self.seen == Some((monitor, mhz)) {
            return;
        }
        self.seen = Some((monitor, mhz));
        self.set(pf_client_core::display_rate::monitor_boosts_past(
            monitor, mhz,
        ));
    }

    fn set(&mut self, want: bool) {
        if want != self.held && boost_compositor_clock(want) {
            self.held = want;
            tracing::debug!(boosted = want, "compositor clock boost");
        }
    }
}

impl Drop for ClockBoost {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// `DCompositionBoostCompositorClock(on)`; whether Windows took the request.
fn boost_compositor_clock(on: bool) -> bool {
    type Boost = unsafe extern "system" fn(i32) -> i32;
    let Some(proc) = system_proc(w!("dcomp.dll"), s!("DCompositionBoostCompositorClock")) else {
        return false;
    };
    // SAFETY: dcomp.h declares DCompositionBoostCompositorClock as `HRESULT WINAPI (BOOL)`.
    unsafe { std::mem::transmute::<Proc, Boost>(proc)(i32::from(on)) >= 0 }
}

/// The `HWND` SDL owns for this window; `None` before SDL has created it.
pub(crate) fn window_hwnd(window: &sdl3::video::Window) -> Option<HWND> {
    // SAFETY: the SDL property lookups only read the live `window` borrow's property set.
    let hwnd = unsafe {
        sdl3::sys::properties::SDL_GetPointerProperty(
            sdl3::sys::video::SDL_GetWindowProperties(window.raw()),
            sdl3::sys::video::SDL_PROP_WINDOW_WIN32_HWND_POINTER,
            std::ptr::null_mut(),
        )
    } as HWND;
    (!hwnd.is_null()).then_some(hwnd)
}

/// The `HMONITOR` holding most of the window, as an integer for the DXGI output match.
pub(crate) fn window_monitor(window: &sdl3::video::Window) -> Option<isize> {
    let hwnd = window_hwnd(window)?;
    // SAFETY: `hwnd` is SDL's live handle; the call only reads it and returns a monitor handle.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    (!monitor.is_null()).then_some(monitor as isize)
}

#[link(name = "gdi32")]
unsafe extern "system" {
    /// d3dkmthk.h: nonzero while a Direct3D device holds a display exclusively.
    fn D3DKMTCheckExclusiveOwnership() -> u8;
}

/// Whether a Direct3D device holds a display exclusively now. A Vulkan driver that takes a
/// covering window's monitor holds it this way.
pub(crate) fn exclusive_ownership() -> bool {
    // SAFETY: no arguments; the thunk only asks the kernel.
    unsafe { D3DKMTCheckExclusiveOwnership() != 0 }
}

/// Log when exclusive display ownership comes or goes. AMD's Vulkan driver takes a covering
/// window's monitor this way; the line shows when it holds it and when it stops.
pub(crate) fn note_exclusive_ownership() {
    use std::sync::atomic::{AtomicU8, Ordering};
    /// 0 unread, 1 not held, 2 held.
    static LAST: AtomicU8 = AtomicU8::new(0);
    let held = exclusive_ownership();
    let now = 1 + u8::from(held);
    if LAST.swap(now, Ordering::Relaxed) != now {
        tracing::info!(exclusive = held, "exclusive display ownership");
    }
}

/// Whether `value`, the flags of `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2`, says the user's
/// HDR switch is on: HDR supported (bit 4) and switched on (bit 5), not limited by policy
/// (bit 3). "Active" (bit 1) is left out: it drops while a swapchain holds the display in SDR.
fn hdr_switch(value: u32) -> bool {
    value & 0x38 == 0x30
}

/// Whether the user's HDR switch is on for the monitor the window is on. False before
/// Windows 11 24H2, which has no such reading.
pub(crate) fn hdr_switched_on(window: &sdl3::video::Window) -> bool {
    use windows_sys::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    };
    /// `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2` (wingdi.h), absent from the bindings.
    #[repr(C)]
    #[derive(Default)]
    struct AdvancedColorInfo2 {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        value: u32,
        color_encoding: u32,
        bits_per_color_channel: u32,
        active_color_mode: u32,
    }
    /// `DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_2`.
    const GET_ADVANCED_COLOR_INFO_2: i32 = 15;
    let Some(hwnd) = window_hwnd(window) else {
        return false;
    };
    // SAFETY: `hwnd` is SDL's live handle; the call only reads it and returns a monitor handle.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let Some(path) = monitor_path(monitor) else {
        return false;
    };
    let mut info = AdvancedColorInfo2::default();
    info.header.r#type = GET_ADVANCED_COLOR_INFO_2;
    info.header.size = std::mem::size_of::<AdvancedColorInfo2>() as u32;
    info.header.adapterId = path.targetInfo.adapterId;
    info.header.id = path.targetInfo.id;
    // SAFETY: the header states the packet's own type and size, and `info` outlives the call.
    // A Windows that does not know the type fails the call and writes nothing.
    let read = unsafe { DisplayConfigGetDeviceInfo(&mut info.header) } == 0;
    let on = read && hdr_switch(info.value);
    tracing::info!(
        read,
        value = info.value,
        on,
        "HDR switch of the window's monitor"
    );
    on
}

/// The EDID of the monitor the window is on: [`monitor_edid`].
pub(crate) fn window_edid(window: &sdl3::video::Window) -> Option<Vec<u8>> {
    // SAFETY: `hwnd` is SDL's live handle; the call only reads it and returns a monitor handle.
    monitor_edid(unsafe { MonitorFromWindow(window_hwnd(window)?, MONITOR_DEFAULTTONEAREST) })
}

/// The EDID of the monitor that shows SDL display `display`: [`monitor_edid`].
pub(crate) fn display_edid(display: &sdl3::video::Display) -> Option<Vec<u8>> {
    // SAFETY: the SDL property lookups only read the display's property set.
    let monitor = unsafe {
        sdl3::sys::properties::SDL_GetPointerProperty(
            sdl3::sys::video::SDL_GetDisplayProperties(display.to_ll()),
            sdl3::sys::video::SDL_PROP_DISPLAY_WINDOWS_HMONITOR_POINTER,
            std::ptr::null_mut(),
        )
    } as HMONITOR;
    monitor_edid((!monitor.is_null()).then_some(monitor)?)
}

/// The EDID of `monitor`, as the registry holds it beside the monitor's device. `None` when
/// Windows names no path or monitor device, or stores no EDID.
fn monitor_edid(monitor: HMONITOR) -> Option<Vec<u8>> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiCreateDeviceInfoList, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
        SetupDiOpenDevRegKey, SetupDiOpenDeviceInterfaceW, DICS_FLAG_GLOBAL, DIREG_DEV,
        SP_DEVICE_INTERFACE_DATA, SP_DEVINFO_DATA,
    };
    use windows_sys::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        DISPLAYCONFIG_TARGET_DEVICE_NAME,
    };
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegQueryValueExW, KEY_READ};
    let path = monitor_path(monitor)?;
    let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
    target.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
    target.header.adapterId = path.targetInfo.adapterId;
    target.header.id = path.targetInfo.id;
    // SAFETY: the header states the packet's own type and size, and `target` outlives the call.
    if unsafe { DisplayConfigGetDeviceInfo(&mut target.header) } != 0 {
        return None;
    }
    let mut iface = SP_DEVICE_INTERFACE_DATA {
        cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
        ..Default::default()
    };
    let mut dev = SP_DEVINFO_DATA {
        cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };
    // SAFETY: the set starts empty and is destroyed on every path. `monitorDevicePath` is a
    // NUL-terminated array the call only reads; `iface` and `dev` are locals whose `cbSize`
    // names their own size, so the set's one device is the monitor the path opened.
    let key = unsafe {
        let set = SetupDiCreateDeviceInfoList(std::ptr::null(), std::ptr::null_mut());
        if set == INVALID_HANDLE_VALUE as isize {
            return None;
        }
        let opened =
            SetupDiOpenDeviceInterfaceW(set, target.monitorDevicePath.as_ptr(), 0, &mut iface) != 0
                && SetupDiEnumDeviceInfo(set, 0, &mut dev) != 0;
        let key = if opened {
            SetupDiOpenDevRegKey(set, &dev, DICS_FLAG_GLOBAL, 0, DIREG_DEV, KEY_READ)
        } else {
            INVALID_HANDLE_VALUE
        };
        SetupDiDestroyDeviceInfoList(set);
        key
    };
    if key == INVALID_HANDLE_VALUE || key.is_null() {
        return None;
    }
    let value = w!("EDID");
    let mut len = 0u32;
    let mut edid = Vec::new();
    // SAFETY: `key` is open until the close below. The first call only writes the size into
    // `len`; the second writes at most `len` bytes into `edid`, which holds that many.
    let rc = unsafe {
        let mut rc = RegQueryValueExW(
            key,
            value,
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut len,
        );
        if rc == 0 {
            edid.resize(len as usize, 0);
            rc = RegQueryValueExW(
                key,
                value,
                std::ptr::null(),
                std::ptr::null_mut(),
                edid.as_mut_ptr(),
                &mut len,
            );
        }
        RegCloseKey(key);
        rc
    };
    edid.truncate(len as usize);
    (rc == 0).then_some(edid)
}

/// The active display path whose source is `monitor`. `None` when Windows names none.
fn monitor_path(
    monitor: HMONITOR,
) -> Option<windows_sys::Win32::Devices::Display::DISPLAYCONFIG_PATH_INFO> {
    use windows_sys::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_MODE_INFO,
        DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
    };
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO, MONITORINFOEXW};
    // SAFETY: MONITORINFOEXW is integers and a name array; all-zero is a valid value.
    let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `monitor` is a handle Windows gave out; a stale one fails the call. `info` is a
    // local whose `cbSize` names the EX form, which starts with the MONITORINFO the call is
    // typed for.
    let named = unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast::<MONITORINFO>()) };
    if named == 0 {
        return None;
    }
    let (mut np, mut nm) = (0u32, 0u32);
    // SAFETY: both counts are live locals the call fills.
    if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) } != 0
        || np == 0
    {
        return None;
    }
    // SAFETY: both records are integers and unions of integers; all-zero is a valid value.
    let (path, mode): (DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_MODE_INFO) =
        unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    let mut paths = vec![path; np as usize];
    let mut modes = vec![mode; nm as usize];
    // SAFETY: each array holds the count passed beside it, and the call writes no more. The
    // topology id is only written under `QDC_DATABASE_CURRENT`, so null is allowed here.
    let rc = unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            std::ptr::null_mut(),
        )
    };
    if rc != 0 {
        return None;
    }
    paths.truncate(np as usize);
    paths.into_iter().find(|p| {
        // SAFETY: the request packet is integers and a name array; all-zero is a valid value.
        let mut name: DISPLAYCONFIG_SOURCE_DEVICE_NAME = unsafe { std::mem::zeroed() };
        name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        name.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        name.header.adapterId = p.sourceInfo.adapterId;
        name.header.id = p.sourceInfo.id;
        // SAFETY: the header states the packet's own type and size, and `name` outlives the call.
        let found = unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } == 0;
        found && name.viewGdiDeviceName == info.szDevice
    })
}

/// Resource ordinal 1 onto this HWND. No-op when the exe embeds no icon.
pub(crate) fn stamp_window_icon(window: &sdl3::video::Window) {
    let Some(hwnd) = window_hwnd(window) else {
        return;
    };
    // SAFETY: `hwnd` is the handle SDL owns for this live `window` borrow; the icon calls only
    // pass that handle and a resource ordinal back to Win32, and every result is checked before use.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        for (which, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
            let px = GetSystemMetrics(metric);
            // MAKEINTRESOURCE(1): integer ordinal through the name pointer, never
            // dereferenced. `without_provenance` states that; `1 as *const u16` is a
            // dangling pointer to clippy.
            let icon = LoadImageW(
                module,
                std::ptr::without_provenance(1),
                IMAGE_ICON,
                px,
                px,
                LR_DEFAULTCOLOR,
            );
            if !icon.is_null() {
                SendMessageW(hwnd, WM_SETICON, which as WPARAM, icon as LPARAM);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::hdr_switch;

    /// Flags as read on Windows 11 with an Intel display, HDR switched on.
    #[test]
    fn the_hdr_switch_outlasts_an_sdr_hold() {
        assert!(hdr_switch(0x73), "HDR active on the desktop");
        assert!(hdr_switch(0x71), "an SDR swapchain holds the display");
        assert!(!hdr_switch(0x51), "the user's switch is off");
        assert!(!hdr_switch(0x79), "limited by policy");
        assert!(!hdr_switch(0x21), "no HDR support");
    }
}
