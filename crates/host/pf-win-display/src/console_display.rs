//! The console display's power state (`GUID_CONSOLE_DISPLAY_STATE`) and its documented wake.
//!
//! IddCx powers a virtual monitor's pipeline with the console display: while that is off, a new
//! monitor's path commits inactive and gets no swap-chain, so nothing streams. [`ensure_on`]
//! wakes a dark display before a monitor is created, and says so when Windows keeps it dark.
//!
//! Measured on Windows 11 24H2: a one-shot `ES_DISPLAY_REQUIRED` from the console session turns
//! the display on. The continuous form and `PowerRequestDisplayRequired` only keep a lit display
//! on, and no call from session 0 wakes it.
//!
//! A display woken for a stream that takes the monitors away is turned off again after it
//! ([`sleep_again`]): `SC_MONITORPOWER` through a window of our own, which no display power
//! request blocks or undoes, so a seat's request does not protect its stream. Local input
//! lights the display as usual. [`mark_was_dark`] keeps the fact for the next host.

use std::ffi::c_void;
use std::mem::offset_of;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{w, GUID};
use windows::Win32::Foundation::{HANDLE, LPARAM, WPARAM};
use windows::Win32::System::Power::{
    PowerSettingRegisterNotification, SetThreadExecutionState, DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
    ES_DISPLAY_REQUIRED, POWERBROADCAST_SETTING,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DEVICE_NOTIFY_CALLBACK, SC_MONITORPOWER,
    WM_SYSCOMMAND,
};

const GUID_CONSOLE_DISPLAY_STATE: GUID = GUID::from_u128(0x6fe6_9556_704a_47a0_8f24_c28d_936f_da47);
const PBT_POWERSETTINGCHANGE: u32 = 0x8013;

/// The console display as Windows reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayPower {
    Off,
    On,
    Dimmed,
}

impl DisplayPower {
    fn from_raw(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Off),
            1 => Some(Self::On),
            2 => Some(Self::Dimmed),
            _ => None,
        }
    }
}

/// What [`ensure_on`] found and did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// No state: the registration failed or never reported. Nothing was attempted.
    Unknown,
    AlreadyOn,
    /// The display was `was`, and Windows reported it lit `took` after the wake.
    Woken {
        was: DisplayPower,
        took: Duration,
    },
    /// Still off when the wait ran out.
    StillOff,
}

static STATE: Mutex<Option<DisplayPower>> = Mutex::new(None);
static CHANGED: Condvar = Condvar::new();

/// The value a `PBT_POWERSETTINGCHANGE` carries for the console display, if that is what it is.
///
/// # Safety
/// For `PBT_POWERSETTINGCHANGE`, `setting` points to a `POWERBROADCAST_SETTING` whose `Data`
/// holds `DataLength` bytes, readable for the call.
unsafe fn decode(kind: u32, setting: *const c_void) -> Option<DisplayPower> {
    if kind != PBT_POWERSETTINGCHANGE || setting.is_null() {
        return None;
    }
    let s = setting.cast::<POWERBROADCAST_SETTING>();
    // SAFETY: `s` is a live POWERBROADCAST_SETTING (caller contract); both fields are read by value.
    let (guid, len) = unsafe { ((*s).PowerSetting, (*s).DataLength) };
    if guid != GUID_CONSOLE_DISPLAY_STATE || len < 4 {
        return None;
    }
    // SAFETY: `Data` holds `len` >= 4 bytes (caller contract); it is only byte-aligned.
    let raw = unsafe {
        setting
            .cast::<u8>()
            .add(offset_of!(POWERBROADCAST_SETTING, Data))
            .cast::<u32>()
            .read_unaligned()
    };
    DisplayPower::from_raw(raw)
}

unsafe extern "system" fn on_setting(
    _ctx: *const c_void,
    kind: u32,
    setting: *const c_void,
) -> u32 {
    // SAFETY: Windows calls this with the documented PDEVICE_NOTIFY_CALLBACK_ROUTINE arguments.
    if let Some(power) = unsafe { decode(kind, setting) } {
        *STATE.lock().unwrap_or_else(|p| p.into_inner()) = Some(power);
        CHANGED.notify_all();
    }
    0
}

/// Subscribe once for the process. Windows reports the current value at registration.
fn registered() -> bool {
    static DONE: OnceLock<bool> = OnceLock::new();
    *DONE.get_or_init(|| {
        // Leaked: the registration lives as long as the process.
        let params = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(on_setting),
            Context: std::ptr::null_mut(),
        }));
        let mut handle = std::ptr::null_mut();
        // SAFETY: the GUID is a static, `params` is leaked so it outlives the registration, and
        // `handle` is a live out-param. DEVICE_NOTIFY_CALLBACK makes `recipient` that struct.
        let rc = unsafe {
            PowerSettingRegisterNotification(
                &GUID_CONSOLE_DISPLAY_STATE,
                DEVICE_NOTIFY_CALLBACK,
                HANDLE(std::ptr::from_mut(params).cast()),
                &mut handle,
            )
        };
        if rc.is_err() {
            tracing::warn!(rc = rc.0, "console display state subscription refused");
        }
        rc.is_ok()
    })
}

/// Wake a dark console display and wait up to `timeout` for Windows to report it lit. Call from
/// the console session; elsewhere the wake has no effect and this reports [`Wake::StillOff`].
pub fn ensure_on(timeout: Duration) -> Wake {
    if !registered() {
        return Wake::Unknown;
    }
    let lock = || STATE.lock().unwrap_or_else(|p| p.into_inner());
    // The first report can trail the registration by a callback dispatch.
    let (guard, _) = CHANGED
        .wait_timeout_while(lock(), Duration::from_millis(500), |s| s.is_none())
        .unwrap_or_else(|p| p.into_inner());
    let was = match *guard {
        None => return Wake::Unknown,
        Some(DisplayPower::On) => return Wake::AlreadyOn,
        Some(was) => was,
    };
    drop(guard);
    let started = Instant::now();
    // SAFETY: plain flag call. Without ES_CONTINUOUS it resets the display idle timer once.
    let _ = unsafe { SetThreadExecutionState(ES_DISPLAY_REQUIRED) };
    let (guard, _) = CHANGED
        .wait_timeout_while(lock(), timeout, |s| *s == Some(DisplayPower::Off))
        .unwrap_or_else(|p| p.into_inner());
    if *guard == Some(DisplayPower::Off) {
        Wake::StillOff
    } else {
        Wake::Woken {
            was,
            took: started.elapsed(),
        }
    }
}

/// Turn the console display off and wait up to `timeout` for Windows to report it. `false`
/// when it stayed lit. Call from the console session.
fn sleep(timeout: Duration) -> bool {
    if !registered() {
        return false;
    }
    // SAFETY: a window of the predefined STATIC class, made, used and destroyed on this thread.
    // `DefWindowProcW` handles the command itself, so the window needs no message loop.
    unsafe {
        let made = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            w!("punktfunk display sleep"),
            Default::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        );
        let Ok(hwnd) = made else {
            return false;
        };
        // lParam 2 is "off"; 1 is low power and -1 is on.
        DefWindowProcW(
            hwnd,
            WM_SYSCOMMAND,
            WPARAM(SC_MONITORPOWER as usize),
            LPARAM(2),
        );
        let _ = DestroyWindow(hwnd);
    }
    let lock = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let (guard, _) = CHANGED
        .wait_timeout_while(lock, timeout, |s| *s != Some(DisplayPower::Off))
        .unwrap_or_else(|p| p.into_inner());
    *guard == Some(DisplayPower::Off)
}

/// Turn off a console display this host woke for a stream that is over, and drop the mark.
/// It stays lit outside the console session, and while another session is active: a seat's
/// stream needs the console display powered.
pub fn sleep_again() {
    mark_was_dark(false);
    if crate::console_session_mismatch().is_some() {
        return;
    }
    if crate::other_session_active() {
        tracing::info!("console display left lit — another session is active on this box");
        return;
    }
    if sleep(Duration::from_secs(1)) {
        tracing::info!("console display asleep before the stream is asleep again");
    } else {
        tracing::warn!("console display did not turn off after the stream");
    }
}

fn mark_path() -> std::path::PathBuf {
    pf_paths::config_dir().join("console-was-dark")
}

/// Seconds since the epoch at which this boot started, to within clock steps.
fn boot_secs() -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    // SAFETY: takes no arguments and returns the uptime by value.
    now.as_secs()
        .saturating_sub(unsafe { GetTickCount64() } / 1000)
}

/// Record that the console display was dark before the live stream, or drop the record. The
/// file holds this boot's start: a mark from an earlier boot says nothing about this desk.
pub fn mark_was_dark(dark: bool) {
    let path = mark_path();
    if !dark {
        let _ = std::fs::remove_file(path);
    } else if let Err(e) = std::fs::write(&path, boot_secs().to_string()) {
        tracing::warn!(error = %e, "console display mark not written — a crash leaves the desk lit");
    }
}

/// A previous host died in a stream it woke the console display for: turn it off again.
/// Call once at startup, after the monitors are back.
pub fn startup_recover() {
    let Ok(text) = std::fs::read_to_string(mark_path()) else {
        return;
    };
    if same_boot(text.trim().parse().ok(), boot_secs()) {
        sleep_again();
    } else {
        mark_was_dark(false);
    }
}

/// Is a mark written at boot start `marked` from the boot that started at `now`? The two are
/// computed from the wall clock, so a few seconds of drift still match.
fn same_boot(marked: Option<u64>, now: u64) -> bool {
    marked.is_some_and(|m| m.abs_diff(now) <= 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_mark_from_this_boot_counts() {
        assert!(same_boot(Some(1_000), 1_004));
        assert!(same_boot(Some(1_004), 1_000));
        assert!(!same_boot(Some(1_000), 1_600), "an earlier boot");
        assert!(!same_boot(None, 1_000), "an unreadable mark");
    }

    #[test]
    fn decode_reads_only_the_console_display_setting() {
        let mut s = POWERBROADCAST_SETTING {
            PowerSetting: GUID_CONSOLE_DISPLAY_STATE,
            DataLength: 4,
            Data: [0],
        };
        // Data is the first byte of a little-endian u32 that spills into the struct's padding.
        let p = std::ptr::from_mut(&mut s).cast::<c_void>();
        // SAFETY: `s` is a live POWERBROADCAST_SETTING of 24 bytes; Data plus padding covers 4.
        let at = |kind, v: u32| unsafe {
            p.cast::<u8>()
                .add(offset_of!(POWERBROADCAST_SETTING, Data))
                .cast::<u32>()
                .write_unaligned(v);
            decode(kind, p)
        };
        assert_eq!(at(PBT_POWERSETTINGCHANGE, 0), Some(DisplayPower::Off));
        assert_eq!(at(PBT_POWERSETTINGCHANGE, 1), Some(DisplayPower::On));
        assert_eq!(at(PBT_POWERSETTINGCHANGE, 2), Some(DisplayPower::Dimmed));
        assert_eq!(at(PBT_POWERSETTINGCHANGE, 7), None);
        assert_eq!(at(0x000A, 1), None);
        // SAFETY: as above; the write goes through the same pointer the reads use.
        let other = unsafe {
            (*p.cast::<POWERBROADCAST_SETTING>()).PowerSetting = GUID::zeroed();
            decode(PBT_POWERSETTINGCHANGE, p)
        };
        assert_eq!(other, None);
    }
}
