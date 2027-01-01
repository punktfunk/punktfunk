//! Lets the Steam of every seat and the Steam at the desk run side by side.
//!
//! Steam allows one client per PC. A starting `steam.exe` looks for the event `Global\`[`EVENT`].
//! When it is there, `SteamPID` under [`STEAM_KEY`] decides what happens: a Steam of the
//! starter's own session gets the command line, and so does any Steam while the value is 0. A
//! Steam of another session is told to shut down.
//!
//! Both names belong to the whole PC. While seats are on, this module changes what they lead to:
//!
//! - **Each logon has an event of its own.** [`EVENT`] is a symbolic link to
//!   `\??\`[`LOGON_NAME`]. Windows makes that name in the caller's logon. It looks the name up
//!   there first, and then among the names of the whole PC.
//! - **Every logon of a seat** has a link there, to one event in the seat's session.
//! - **The PC's name** leads to the event of the Steam at the desk, so that a start on another logon
//!   finds it: from an elevated program, or by the next person at the desk.
//! - **`SteamPID` is 0 while a seat is up.** Steam's service stops at once when it starts and
//!   reads 0, so the value is cleared only after the service has read it.
//!
//! Whatever starts the PC's own `steam.exe` on a seat, that Steam is ended, and the seat's copy
//! ([`super::steam`]) starts with its arguments.

use crate::windows::backend::seats_enabled;
use crate::windows::process;
use crate::windows::util::{io_error, with_privilege, WinResult};
use crate::windows::{accounts, wts};
use pf_paths_win::SecurityAttributes;
use std::collections::BTreeMap;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use windows::core::{HSTRING, PWSTR};
use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows::Win32::Foundation::{
    HANDLE, NTSTATUS, OBJECT_ATTRIBUTE_FLAGS, OBJ_CASE_INSENSITIVE, STATUS_OBJECT_NAME_COLLISION,
    UNICODE_STRING, WAIT_OBJECT_0,
};
use windows::Win32::Security::{
    GetTokenInformation, SetKernelObjectSecurity, TokenLinkedToken, TokenStatistics,
    DACL_SECURITY_INFORMATION, TOKEN_INFORMATION_CLASS, TOKEN_LINKED_TOKEN, TOKEN_STATISTICS,
};
use windows::Win32::Storage::FileSystem::WRITE_DAC;
use windows::Win32::System::Registry::{RegNotifyChangeKeyValue, HKEY, REG_NOTIFY_CHANGE_LAST_SET};
use windows::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSDisconnected};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, WaitForSingleObject, SYNCHRONIZATION_ACCESS_RIGHTS,
};
use windows_service::service::{ServiceAccess, ServiceState};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_64KEY};
use winreg::RegKey;

/// The event a running Steam holds and a starting one looks for.
const EVENT: &str = "Valve_SteamIPC_Class";
/// The name of the event, or of a link to it, under `\Sessions\0\DosDevices\<logon>` and
/// `\GLOBAL??`.
const LOGON_NAME: &str = "PunktfunkSteamIpc";
const STEAM_KEY: &str = r"SOFTWARE\WOW6432Node\Valve\Steam";
const STEAM_SERVICE: &str = "Steam Client Service";
const STEAM_EXE: &str = "steam.exe";

/// How often [`watch`] looks without a change under [`STEAM_KEY`].
const TICK: Duration = Duration::from_secs(2);
/// The same while a link is missing. A Steam older than the links holds [`EVENT`], and the name
/// is free only between that Steam and the next.
const UNLINKED_TICK: Duration = Duration::from_millis(100);
/// How long Steam's service gets to start, and then to read `SteamPID`. It starts in 25 ms.
const SERVICE_START: Duration = Duration::from_secs(1);
const SERVICE_READ: Duration = Duration::from_millis(100);
/// The pause between two starts of a service that no Steam asked for, so that one which won't
/// stay up isn't started in a loop.
const SERVICE_RETRY: Duration = Duration::from_secs(30);

/// A seat whose session is up.
struct Seat {
    sid: String,
    /// The logons of the seat's user, each with its link once that is made.
    logons: Vec<(String, Option<OwnedHandle>)>,
    /// The arguments of a start of the PC's Steam, kept until the seat's copy is made.
    waiting: Option<String>,
}

/// Whether [`link_pc`] has made its link.
static LINKED: AtomicBool = AtomicBool::new(false);
/// By session id.
static SEATS: Mutex<BTreeMap<u32, Seat>> = Mutex::new(BTreeMap::new());

fn seats() -> MutexGuard<'static, BTreeMap<u32, Seat>> {
    SEATS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Seat {
    /// Makes the links still missing. `true` once every logon has one. Windows makes the directory
    /// of an administrator's elevated logon a quarter of a second after the sign-in.
    fn link(&mut self, session: u32) -> bool {
        let target = format!(r"\Sessions\{session}\BaseNamedObjects\{EVENT}");
        for (logon, made) in self.logons.iter_mut().filter(|(_, made)| made.is_none()) {
            match link(&logon_name(logon), &target, OBJ_CASE_INSENSITIVE) {
                Ok(link) => *made = Some(link),
                Err(error) => tracing::debug!(session, %error, "seat steam link not made yet"),
            }
        }
        self.logons.iter().all(|(_, made)| made.is_some())
    }
}

/// A seat session's own Steam event. Dropped once the session is logged off.
pub(super) struct SeatEvent {
    session: u32,
}

impl SeatEvent {
    /// For `account`, signed in to `session`. A Steam that Windows started there before this call
    /// starts again, as the seat's copy.
    pub(super) fn open(session: u32, account: &str) -> Self {
        let logons = logons(session).unwrap_or_else(|error| {
            tracing::warn!(session, %error, "seat logon not read; its Steam shares the desk's");
            Vec::new()
        });
        if let Some(sid) = accounts::sid_string(account) {
            let mut seat = Seat {
                sid,
                logons: logons.into_iter().map(|logon| (logon, None)).collect(),
                waiting: None,
            };
            seat.link(session);
            seats().insert(session, seat);
        }
        if !link_pc() {
            deny_desk_event();
        }
        for (_, pid) in running_steams()
            .into_iter()
            .filter(|(id, _)| *id == session)
        {
            redirect(pid, session, false);
        }
        Self { session }
    }
}

impl Drop for SeatEvent {
    fn drop(&mut self) {
        seats().remove(&self.session);
    }
}

/// Starts what waited for the copy of the seat in `session`, which its launchers name by now.
pub(super) fn copy_ready(session: u32) {
    let mut seats = seats();
    let Some(seat) = seats.get_mut(&session) else {
        return;
    };
    if let Some(waiting) = seat.waiting.take() {
        start_copy(&waiting, session, &seat.sid);
    }
}

/// On the seat user's own logon, whoever started the Steam that this one replaces: that user can
/// write to the copy.
fn start_copy(arguments: &str, session: u32, sid: &str) {
    let Some(copy) = super::steam::wired_copy(sid) else {
        return;
    };
    let started = super::steam::user_token(session)
        .and_then(|user| process::start_as_user(&user, &copy, arguments));
    match started {
        Ok(()) => tracing::info!(
            session,
            "the PC's Steam on a seat started as the seat's copy"
        ),
        Err(error) => tracing::warn!(session, %error, "seat steam not started"),
    }
}

/// Makes the seat in `session` run its own copy instead of `pid`, a Steam of the PC's install.
/// Two Steams in one folder overwrite each other's sign-ins and settings. With `just_started`, one
/// that has run for a while is left alone: a game may run in it. `true` when `pid` ended.
fn redirect(pid: u32, session: u32, just_started: bool) -> bool {
    let Some(install) = super::steam::box_install() else {
        return false;
    };
    // Locked to the end, so `copy_ready` can't run between the look for the copy and the wait.
    let mut seats = seats();
    let Some(seat) = seats.get_mut(&session) else {
        return false;
    };
    let image = just_started.then(|| install.join(STEAM_EXE));
    match process::stop_started(pid, image.as_deref()) {
        Ok(Some(arguments)) if super::steam::wired_copy(&seat.sid).is_some() => {
            start_copy(&arguments, session, &seat.sid);
            true
        }
        Ok(Some(arguments)) => {
            tracing::info!(session, "steam on the seat waits for the seat's copy");
            seat.waiting = Some(arguments);
            true
        }
        Ok(None) => false,
        Err(error) => {
            tracing::warn!(session, pid, %error, "the PC's Steam on a seat not replaced");
            false
        }
    }
}

/// While seats are on, and until `stop`: makes the links, and after each change under
/// [`STEAM_KEY`] puts back what a Steam on a seat wrote there. Runs on a thread of its own.
pub(super) fn watch(stop: &AtomicBool) {
    // SAFETY: no pointers; an unnamed auto-reset event.
    let changed = match unsafe { CreateEventW(None, false, false, None) } {
        // SAFETY: the create succeeded, so this frame alone owns the handle.
        Ok(event) => unsafe { OwnedHandle::from_raw_handle(event.0) },
        Err(error) => {
            tracing::warn!(%error, "steam sessions not watched");
            return;
        }
    };
    let changed = HANDLE(changed.as_raw_handle());
    let mut key = None;
    // The service may have stopped while a seat was up, with `SteamPID` cleared.
    let mut keeper = Keeper {
        cleared: true,
        service_tried: None,
        desk: None,
    };
    while !stop.load(Ordering::SeqCst) {
        if !seats_enabled() && seats().is_empty() {
            // Gives back what the last seat left changed.
            if let Some(key) = key.take() {
                keeper.settle(&key);
            }
            std::thread::sleep(TICK);
            continue;
        }
        let seats_linked = seats()
            .iter_mut()
            .fold(true, |all, (session, seat)| seat.link(*session) && all);
        let tick = if link_pc() && seats_linked {
            TICK
        } else {
            UNLINKED_TICK
        };
        // Watched before it is read, so no change falls between the two.
        if key.is_none() {
            key = watched_key(changed);
        }
        if let Some(key) = &key {
            keeper.settle(key);
        }
        // SAFETY: `changed` is a live event for the whole loop.
        if unsafe { WaitForSingleObject(changed, tick.as_millis() as u32) } == WAIT_OBJECT_0 {
            key = None;
        }
    }
}

/// [`STEAM_KEY`], with its next change set to signal `changed`. `None` while the PC has no Steam.
fn watched_key(changed: HANDLE) -> Option<RegKey> {
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(STEAM_KEY, KEY_READ | KEY_SET_VALUE | KEY_WOW64_64KEY)
        .ok()?;
    let raw = HKEY(key.raw_handle().cast());
    // SAFETY: `key` is open with KEY_NOTIFY, part of KEY_READ, and `changed` is a live event.
    // Closing the key ends the registration.
    let armed = unsafe {
        RegNotifyChangeKeyValue(raw, false, REG_NOTIFY_CHANGE_LAST_SET, Some(changed), true)
    };
    armed.is_ok().then_some(key)
}

struct Keeper {
    /// `SteamPID` was cleared for the seats, and is owed to the Steam that still runs.
    cleared: bool,
    service_tried: Option<Instant>,
    /// The logon of the Steam last seen at the desk, and the PC's link to its event.
    desk: Option<(String, OwnedHandle)>,
}

impl Keeper {
    /// Leads the PC's name to the event of `pid`, a Steam at the desk.
    fn follow_desk(&mut self, pid: u32) {
        let Some(logon) = process::token(pid).and_then(|token| logon_id(&token).ok()) else {
            return;
        };
        if self.desk.as_ref().is_some_and(|(known, _)| *known == logon) {
            return;
        }
        // The name is free only once the old link is closed.
        self.desk = None;
        let name = format!(r"\GLOBAL??\{LOGON_NAME}");
        match link(&name, &logon_name(&logon), OBJ_CASE_INSENSITIVE) {
            Ok(link) => self.desk = Some((logon, link)),
            Err(error) => tracing::warn!(%error, "desk steam link not made"),
        }
    }

    fn settle(&mut self, key: &RegKey) {
        super::steam::restore_registration();
        let claimed = key.get_value::<u32, _>("SteamPID").unwrap_or(0);
        let write = |pid: u32| {
            if let Err(error) = key.set_value("SteamPID", &pid) {
                tracing::warn!(%error, "SteamPID not written");
            }
        };
        let session = (claimed != 0).then(|| session_of(claimed)).flatten();
        if session.is_some_and(|session| !seats().contains_key(&session)) {
            self.follow_desk(claimed);
        }
        if seats().is_empty() {
            if std::mem::take(&mut self.cleared)
                && claimed == 0
                && let Some((_, pid)) = running_steams().first()
            {
                write(*pid);
            }
            return;
        }
        if claimed != 0 {
            if session.is_some_and(disconnected_desk) {
                return;
            }
            if !session.is_some_and(|session| redirect(claimed, session, true)) {
                start_service();
            }
            self.cleared = true;
            write(0);
            return;
        }
        // The service ends with the Steam that it read. The others still need it.
        let due = (self.service_tried).is_none_or(|tried| tried.elapsed() >= SERVICE_RETRY);
        if due
            && service_stopped()
            && let Some((_, pid)) = running_steams().first()
        {
            self.service_tried = Some(Instant::now());
            write(*pid);
            start_service();
            write(0);
        }
    }
}

/// Whether a Steam at the desk keeps [`link_pc`] from making its link, for the doctor.
pub(super) fn desk_steam_is_older() -> bool {
    seats_enabled() && !LINKED.load(Ordering::SeqCst) && !running_steams().is_empty()
}

fn session_of(pid: u32) -> Option<u32> {
    let mut session = 0;
    // SAFETY: `session` is a live out-parameter.
    unsafe { ProcessIdToSessionId(pid, &mut session) }.ok()?;
    Some(session)
}

/// Whether `session` is a person's at the desk whom Windows switched away from. Their Steam keeps
/// its `SteamPID`, so the next person's start closes it, as Steam means it to.
fn disconnected_desk(session: u32) -> bool {
    !seats().contains_key(&session)
        && wts::enumerate().is_ok_and(|sessions| {
            (sessions.iter()).any(|other| other.id == session && other.state == WTSDisconnected)
        })
}

/// The session and process id of every running Steam.
fn running_steams() -> Vec<(u32, u32)> {
    wts::processes(STEAM_EXE).unwrap_or_else(|error| {
        tracing::warn!(%error, "running Steams not listed");
        Vec::new()
    })
}

fn steam_service(access: ServiceAccess) -> Option<windows_service::service::Service> {
    ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .and_then(|manager| manager.open_service(STEAM_SERVICE, access))
        .ok()
}

fn service_stopped() -> bool {
    steam_service(ServiceAccess::QUERY_STATUS)
        .and_then(|service| service.query_status().ok())
        .is_some_and(|status| status.current_state == ServiceState::Stopped)
}

/// Starts Steam's service unless it runs, and returns once it has read `SteamPID`. A PC without
/// the service, or with it turned off, has nothing to start.
fn start_service() {
    let Some(service) = steam_service(ServiceAccess::QUERY_STATUS | ServiceAccess::START) else {
        return;
    };
    let state = || {
        service
            .query_status()
            .map(|status| status.current_state)
            .ok()
    };
    if state() == Some(ServiceState::Running) {
        return;
    }
    if let Err(error) = service.start::<&str>(&[]) {
        tracing::debug!(%error, "steam service not started");
        return;
    }
    let deadline = Instant::now() + SERVICE_START;
    while state() == Some(ServiceState::StartPending) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(SERVICE_READ);
}

windows::core::link!("ntdll.dll" "system" fn NtCreateSymbolicLinkObject(
    handle: *mut HANDLE,
    access: u32,
    attributes: *const OBJECT_ATTRIBUTES,
    target: *const UNICODE_STRING,
) -> NTSTATUS);

const SYMBOLIC_LINK_ALL_ACCESS: u32 = 0xF_0001;
/// The link outlives its handles, until the PC restarts.
const OBJ_PERMANENT: OBJECT_ATTRIBUTE_FLAGS = OBJECT_ATTRIBUTE_FLAGS(0x10);

/// The object-manager symbolic link `name`, leading to `target`. Everyone may follow it; only
/// SYSTEM and Administrators may change it.
fn link(
    name: &str,
    target: &str,
    attributes: OBJECT_ATTRIBUTE_FLAGS,
) -> windows::core::Result<OwnedHandle> {
    let security = SecurityAttributes::new("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;WD)(A;;GR;;;AC)")?;
    let mut name: Vec<u16> = name.encode_utf16().collect();
    let mut target: Vec<u16> = target.encode_utf16().collect();
    let text = |units: &mut Vec<u16>| UNICODE_STRING {
        Length: (units.len() * 2) as u16,
        MaximumLength: (units.len() * 2) as u16,
        Buffer: PWSTR(units.as_mut_ptr()),
    };
    let (name, target) = (text(&mut name), text(&mut target));
    let attributes = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        ObjectName: &name,
        Attributes: attributes,
        SecurityDescriptor: security.descriptor().0.cast(),
        ..Default::default()
    };
    let mut handle = HANDLE::default();
    // SAFETY: both strings, the descriptor and the attributes that point at them outlive the
    // call, and `handle` is a live out-parameter.
    unsafe {
        NtCreateSymbolicLinkObject(&mut handle, SYMBOLIC_LINK_ALL_ACCESS, &attributes, &target)
    }
    .ok()?;
    // SAFETY: the create succeeded, so this frame alone owns the handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

/// Makes [`EVENT`] a link to each logon's own name, until the PC restarts. `false` while a Steam
/// that started before it holds [`EVENT`] itself.
fn link_pc() -> bool {
    if LINKED.load(Ordering::SeqCst) {
        return true;
    }
    let name = format!(r"\BaseNamedObjects\{EVENT}");
    let target = format!(r"\??\{LOGON_NAME}");
    let made = with_privilege("SeCreatePermanentPrivilege", || {
        match link(&name, &target, OBJ_CASE_INSENSITIVE | OBJ_PERMANENT) {
            Ok(_) => true,
            // Made by this service before it restarted. A Steam's event is another error.
            Err(error) => error.code() == STATUS_OBJECT_NAME_COLLISION.to_hresult(),
        }
    });
    let made = made.unwrap_or(false);
    if made {
        tracing::info!("each seat's Steam runs beside the desk's");
        LINKED.store(true, Ordering::SeqCst);
    }
    made
}

/// Keeps the seats off the event of a Steam at the desk that is older than the links. Their own
/// Steam then starts as the only one it can see. It has no event until it starts again, so a
/// second start on the seat opens a second Steam.
fn deny_desk_event() {
    let denied: String = (seats().values())
        .map(|seat| format!("(D;;GA;;;{})", seat.sid))
        .collect();
    let set = SecurityAttributes::new(&format!("D:{denied}(A;;GA;;;WD)")).and_then(|security| {
        let name = HSTRING::from(format!(r"Global\{EVENT}"));
        let access = SYNCHRONIZATION_ACCESS_RIGHTS(WRITE_DAC.0);
        // SAFETY: `name` is NUL-terminated and outlives the call.
        let event = unsafe { OpenEventW(access, false, &name) }?;
        // SAFETY: the open succeeded, so this frame alone owns the handle.
        let event = unsafe { OwnedHandle::from_raw_handle(event.0) };
        // SAFETY: the event is open for WRITE_DAC and the descriptor outlives the call.
        unsafe {
            SetKernelObjectSecurity(
                HANDLE(event.as_raw_handle()),
                DACL_SECURITY_INFORMATION,
                security.descriptor(),
            )
        }
    });
    match set {
        Ok(()) => tracing::info!(
            "steam at the desk started before seats were on; seats get theirs in full once it restarts"
        ),
        Err(error) => tracing::warn!(%error, "seats not kept off the desk's Steam"),
    }
}

/// Where Windows keeps `logon`'s own names, and [`LOGON_NAME`] among them.
fn logon_name(logon: &str) -> String {
    format!(r"\Sessions\0\DosDevices\{logon}\{LOGON_NAME}")
}

/// The logons of `session`'s user: the user's own, and for an administrator under UAC the one that
/// elevated programs run on.
fn logons(session: u32) -> WinResult<Vec<String>> {
    let user = super::steam::user_token(session)?;
    // SAFETY: `TokenLinkedToken` fills a TOKEN_LINKED_TOKEN.
    let linked = unsafe { token_information::<TOKEN_LINKED_TOKEN>(&user, TokenLinkedToken) };
    // SAFETY: SYSTEM gets a fresh handle to the linked token, which this frame alone owns.
    let linked =
        (linked.ok()).map(|linked| unsafe { OwnedHandle::from_raw_handle(linked.LinkedToken.0) });
    std::iter::once(user)
        .chain(linked)
        .map(|token| logon_id(&token))
        .collect()
}

/// `token`'s logon as Windows spells it under `\Sessions\0\DosDevices`.
fn logon_id(token: &OwnedHandle) -> WinResult<String> {
    // SAFETY: `TokenStatistics` fills a TOKEN_STATISTICS.
    let id = unsafe { token_information::<TOKEN_STATISTICS>(token, TokenStatistics) }
        .map_err(|error| io_error("seat_user", "read the logon id", error))?
        .AuthenticationId;
    Ok(format!("{:08x}-{:08x}", id.HighPart, id.LowPart))
}

/// # Safety
/// `T` must be the plain structure that `class` fills.
unsafe fn token_information<T: Default>(
    token: &OwnedHandle,
    class: TOKEN_INFORMATION_CLASS,
) -> windows::core::Result<T> {
    let mut value = T::default();
    let mut length = 0;
    // SAFETY: `token` is live, and `value` is as large as the length passed and is what `class`
    // fills, by this function's contract.
    unsafe {
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            class,
            Some(std::ptr::from_mut(&mut value).cast()),
            std::mem::size_of::<T>() as u32,
            &mut length,
        )
    }?;
    Ok(value)
}
