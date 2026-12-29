use super::{Cause, Verb};
use windows::core::{w, Error, Result as WinResult, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_NOT_ALL_ASSIGNED, HANDLE, LUID};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Power::{IsPwrSuspendAllowed, SetSuspendState};
use windows::Win32::System::Shutdown::{
    InitiateSystemShutdownExW, SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_OTHER,
    SHTDN_REASON_MINOR_OTHER,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// A restart and a shutdown need no question: an interactive token holds `SeShutdownPrivilege`
/// by default, and [`act`] enables it.
pub(super) fn probe(verb: Verb) -> Result<(), Cause> {
    match verb {
        Verb::Sleep => {
            // SAFETY: no arguments, no aliasing — a capability query.
            if unsafe { IsPwrSuspendAllowed() } {
                Ok(())
            } else {
                Err(Cause::NotSupported)
            }
        }
        Verb::Reboot | Verb::Shutdown => Ok(()),
    }
}

/// `SeShutdownPrivilege` is present but disabled on an interactive token; a token without it
/// fails here, before the system call.
pub(super) fn act(verb: Verb, reason: &str) -> Result<(), Cause> {
    enable_shutdown().map_err(|e| Cause::Other(format!("enabling SeShutdownPrivilege: {e}")))?;
    match verb {
        Verb::Sleep => {
            // SAFETY: SetSuspendState(hibernate, force, disable_wake) all false:
            // suspend, honor other apps' wake locks, do not force.
            if unsafe { SetSuspendState(false, false, false) } {
                Ok(())
            } else {
                let e = Error::from_thread();
                Err(Cause::Other(format!("SetSuspendState failed: {e}")))
            }
        }
        Verb::Reboot | Verb::Shutdown => {
            let reason = HSTRING::from(reason);
            // SAFETY: local machine (None); `reason` lives across the call.
            unsafe {
                InitiateSystemShutdownExW(
                    None,
                    &reason,
                    0,    // no countdown: whoever asked has confirmed
                    true, // force-close apps: a save prompt would hold it with nobody to answer
                    verb == Verb::Reboot,
                    SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_MINOR_OTHER | SHTDN_REASON_FLAG_PLANNED,
                )
            }
            .map_err(|e| Cause::Other(format!("InitiateSystemShutdownExW: {e}")))
        }
    }
}

/// Enable `SeShutdownPrivilege` on this process's token.
fn enable_shutdown() -> WinResult<()> {
    let mut token = HANDLE::default();
    // SAFETY: the current-process pseudo-handle is always valid and never closed; `token` is a
    // local the callee only writes, used below only on success.
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    }?;
    let enabled = enable_shutdown_on(token);
    // SAFETY: `token` was opened above, is owned here, and is closed exactly once.
    let _ = unsafe { CloseHandle(token) };
    enabled
}

/// `AdjustTokenPrivileges` succeeds on a token that lacks the privilege and reports
/// `ERROR_NOT_ALL_ASSIGNED` through `GetLastError`; that is an `Err` here.
fn enable_shutdown_on(token: HANDLE) -> WinResult<()> {
    let mut luid = LUID::default();
    // SAFETY: a null system name means the local system; the name is a static NUL-terminated
    // string, and `luid` is a local the callee only writes.
    unsafe { LookupPrivilegeValueW(PCWSTR::null(), w!("SeShutdownPrivilege"), &mut luid) }?;
    let tp = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    // SAFETY: `token` is live and opened with TOKEN_ADJUST_PRIVILEGES; `tp` is a local whose
    // `PrivilegeCount` matches its one-element array, borrowed only for the call.
    unsafe { AdjustTokenPrivileges(token, false, Some(&raw const tp), 0, None, None) }?;
    // SAFETY: reads this thread's last-error value, set by the call directly above.
    let last = unsafe { GetLastError() };
    if last == ERROR_NOT_ALL_ASSIGNED {
        return Err(last.into());
    }
    Ok(())
}
