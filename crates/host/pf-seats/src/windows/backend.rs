//! `WindowsBackend`: the portable seat commands, carried out on Windows.
//!
//! It runs inside the punktfunk service and owns only its own state. It opens one hardened secret
//! root, takes the host executable's path from its caller and hands each portable command to the
//! module that does the work: accounts, credentials, the supervisor, the switch.
//!
//! The registry key `HKLM\SOFTWARE\Punktfunk\Seats` is the on/off switch. `enable` writes and
//! removes it. Without the key no seat starts. A turn-on that did not finish leaves the key marked
//! `Enabling`, which counts as off.
//!
//! The seat check (`doctor`) reports what a seat needs, who owns each account and the state of
//! the driver package. It never reads HDR or live display state.

use super::accounts::{self, AccountManager, SEATS_GROUP};
use super::credentials::CredentialStore;
use super::doctor::{report_rows, seat_rows, BoxFacts, SeatFacts};
use super::lent::{Hardware, Lent};
use super::supervisor::Supervisor;
use super::util::{self, backend_error, io_error, require_local_system, WinResult};
use super::util::{port_open, udp_port_owners};
use super::{enable, keeper, rdp, seat_listener, steam};
use crate::backend::{Adopted, BackendError, PlatformBackend, PresentPad};
use crate::ipc::{Diagnostic, DiagnosticLevel, SeatingStatus};
use crate::model::{Ledger, RuntimeState, RuntimeStatus, Seat};
use crate::persistence::SecretRoot;
use crate::secret::Secret;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::System::SystemInformation::{
    IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_AMD64, OSVERSIONINFOW,
};
use windows::Win32::System::Threading::{GetCurrentProcess, IsWow64Process2};
use windows_service::service::{ServiceAccess, ServiceState};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_READ, KEY_WOW64_64KEY};
use winreg::RegKey;

/// Whose existence reserves the display slots the seat limit gives seats
/// (`pf_paths::seat::seat_slots`), and turns seats on unless it holds [`ENABLING`].
pub(super) const SEATS_KEY: &str = r"SOFTWARE\Punktfunk\Seats";
/// How long the boot warm-up waits for TermService, and how often it looks.
const TERMSERVICE_WAIT: Duration = Duration::from_secs(600);
const TERMSERVICE_POLL: Duration = Duration::from_secs(2);
/// A value of the Seats key while a turn-on is unfinished. A key without it is a complete one,
/// which older builds left too.
pub(super) const ENABLING: &str = "Enabling";

#[derive(Clone)]
pub struct WindowsBackend {
    root: SecretRoot,
    host_path: PathBuf,
    accounts: AccountManager,
    supervisor: Supervisor,
    /// The seats a stop reached since their last start: a start reads its own seat's between
    /// its steps.
    stopped: Arc<Mutex<HashSet<String>>>,
    /// The desk pads lent to rows. Without [`Self::equip_pads`] lending is unsupported.
    lent: Arc<Lent>,
    /// The box's seat limit, which this service's console host split the connectors by.
    seat_limit: usize,
}

/// The profile folder of the local account `account`, where its own emulator data lives. `None`
/// for an account that doesn't exist or never signed in.
pub fn account_profile(account: &str) -> Option<PathBuf> {
    account_sid_profile(account).map(|(_, profile)| profile)
}

/// `account`'s SID as `S-1-…` and its [`account_profile`], from one lookup of the SID.
pub fn account_sid_profile(account: &str) -> Option<(String, PathBuf)> {
    let sid = accounts::sid_string(account)?;
    steam::profile_dir(&sid).map(|profile| (sid, profile))
}

/// Whether seats are on: the Seats key exists and no turn-on is unfinished, read through the
/// 64-bit registry view.
pub fn seats_enabled() -> bool {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(SEATS_KEY, KEY_QUERY_VALUE | KEY_WOW64_64KEY)
        .is_ok_and(|seats| finished(&seats))
}

/// A Seats key no turn-on is still filling: the ones older builds left have no `Enabling`.
fn finished(seats: &RegKey) -> bool {
    seats.get_value::<u32, _>(ENABLING).is_err()
}

/// Turn seats off without the supervisor, for the uninstaller once the service is gone: Remote
/// Desktop's listener and firewall scope go back as they were. Seat accounts stay.
pub fn turn_off() -> Result<(), BackendError> {
    enable::turn_off()
}

/// Delete the accounts among `names` that seats were made on, each with its profile, for an
/// uninstall that deletes all data. Answers the names that went. A person's account stays.
pub fn delete_made_accounts(
    names: impl IntoIterator<Item = String>,
) -> Result<Vec<String>, BackendError> {
    accounts::delete_made(names)
}

/// Whether this is a Windows Server edition (`ProductType` other than `WinNT`), which
/// allows concurrent RDP sessions without a session provider. `None` when unreadable.
pub fn server_edition() -> Option<bool> {
    let product: String = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            r"SYSTEM\CurrentControlSet\Control\ProductOptions",
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
        )
        .ok()?
        .get_value("ProductType")
        .ok()?;
    Some(!product.eq_ignore_ascii_case("WinNT"))
}

/// Whether TermService loads a DLL other than `termsrv.dll`: a Remote Desktop wrapper the
/// operator installed, which lets a desktop edition run a session per seat. We ship none.
pub fn session_wrapper() -> bool {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            r"SYSTEM\CurrentControlSet\Services\TermService\Parameters",
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
        )
        .and_then(|key| key.get_value::<String, _>("ServiceDll"))
        .is_ok_and(|dll| wraps_termsrv(&dll))
}

/// `ServiceDll` names a DLL other than `termsrv.dll`. An in-place patch of `termsrv.dll` keeps
/// the stock name, so it reads as no wrapper.
fn wraps_termsrv(service_dll: &str) -> bool {
    let name = service_dll
        .trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default();
    !name.is_empty() && !name.eq_ignore_ascii_case("termsrv.dll")
}

pub(super) fn termservice_running() -> WinResult<bool> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|error| io_error("termservice", "open Service Control Manager", error))?;
    let service = manager
        .open_service("TermService", ServiceAccess::QUERY_STATUS)
        .map_err(|error| io_error("termservice", "open TermService", error))?;
    let status = service
        .query_status()
        .map_err(|error| io_error("termservice", "query TermService", error))?;
    Ok(status.current_state == ServiceState::Running)
}

impl WindowsBackend {
    /// `host_path` is the absolute `punktfunk-host.exe` each seat runs, the service's own.
    pub fn open(root: impl AsRef<Path>, host_path: PathBuf) -> Result<Self, BackendError> {
        if !host_path.is_absolute() {
            return Err(backend_error(
                "host_path_invalid",
                "host executable path is not absolute",
            ));
        }
        let root = SecretRoot::open(root)
            .map_err(|error| io_error("seat_root", "open hardened seat root", error))?;
        let credentials = CredentialStore::new(root.clone());
        let accounts = AccountManager::new(credentials);
        let lent = Arc::<Lent>::default();
        let supervisor = Supervisor::new(
            root.clone(),
            accounts.clone(),
            host_path.clone(),
            Arc::clone(&lent),
        );
        Ok(Self {
            root,
            host_path,
            accounts,
            supervisor,
            stopped: Arc::default(),
            lent,
            seat_limit: pf_paths::seat::DEFAULT_SEAT_LIMIT,
        })
    }

    /// Sets the box's seat limit as the service read it at its start. The console host in the
    /// same process keeps the connectors that limit leaves, so both read it once.
    pub fn with_seat_limit(mut self, limit: usize) -> Self {
        self.seat_limit = limit;
        self
    }

    /// Gives lending the box's USB devices and their fence, and parks the pads `ledger` lends.
    /// For the service's start, before any seat does.
    pub fn equip_pads(&self, hardware: Arc<dyn Hardware>, ledger: &Ledger) {
        self.lent.equip(hardware, ledger);
    }

    pub fn stop_all(&self) {
        self.supervisor.stop_all();
    }

    /// Narrows Remote Desktop to this PC again where the operator chose that and a firewall
    /// rule has opened it since. For the service's start and its tick: a registry read decides
    /// whether anything runs.
    pub fn keep_rdp_local(&self) {
        enable::keep_rdp_local();
    }

    /// Lets the Steam of each seat run beside the one at the desk, until `stop`. For a thread of
    /// the service's own, from its start: the links it makes should be older than any Steam.
    pub fn keep_steams_apart(&self, stop: &AtomicBool) {
        super::steam_sessions::watch(stop);
    }

    /// Deletes the profiles of removed seat accounts this install made whose profile was still
    /// loaded at the removal. For the service's start.
    pub fn delete_owed_profiles(&self) {
        accounts::delete_owed_profiles();
    }

    /// With seats on, waits until TermService runs, `stop` is set or [`TERMSERVICE_WAIT`] is
    /// up. The service starts at boot without waiting for it, and no seat starts before it.
    pub fn wait_for_termservice(&self, stop: &AtomicBool) {
        let deadline = Instant::now() + TERMSERVICE_WAIT;
        while seats_enabled()
            && !stop.load(Ordering::SeqCst)
            && !matches!(termservice_running(), Ok(true))
            && Instant::now() < deadline
        {
            std::thread::sleep(TERMSERVICE_POLL);
        }
    }

    fn stopped(&self) -> MutexGuard<'_, HashSet<String>> {
        self.stopped
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Ends `seat`'s start in flight once a stop of that seat has reached it, between two of its
    /// steps. The service tells the start's caller the seat was stopped.
    fn unless_stopped(&self, seat: &Seat) -> WinResult<()> {
        if self.stopped().contains(seat.id.as_str()) {
            return Err(backend_error(
                "seat_stopped",
                "the seat was stopped while it started",
            ));
        }
        Ok(())
    }

    fn ensure_runtime_prerequisites(&self) -> WinResult<()> {
        require_local_system()?;
        if !seats_enabled() {
            return Err(backend_error(
                "seats_off",
                r"HKLM\SOFTWARE\Punktfunk\Seats is missing or unfinished; seats are off on this host",
            ));
        }
        if !termservice_running()? {
            return Err(backend_error(
                "termservice_stopped",
                "TermService is not running",
            ));
        }
        Ok(())
    }
}

impl PlatformBackend for WindowsBackend {
    fn provision(&self, seat: &Seat) -> Result<(), BackendError> {
        self.ensure_runtime_prerequisites()?;
        self.accounts.provision(seat)
    }

    fn start(&self, seat: &Seat) -> Result<RuntimeStatus, BackendError> {
        self.stopped().remove(seat.id.as_str());
        // A slot past a lowered seat limit is a connector the console host uses.
        if !pf_paths::seat::seat_slots(self.seat_limit).contains(&seat.display_slot) {
            return Err(backend_error(
                "seat_over_limit",
                "This seat is over the host's seat limit. Raise the Seat limit setting, then start the seat again.",
            )
            .said("seat_over_limit"));
        }
        self.ensure_runtime_prerequisites()?;
        // An uninstall deletes the seat display driver and an upgrade only stages the new one:
        // without it the seat logs on to Microsoft's adapter and never streams.
        enable::ensure_driver(&self.host_path)?;
        self.unless_stopped(seat)?;
        // An upgrade's new enumerator reaches the listener here. Without it the seat still
        // starts, on `RDP-Tcp`, with Remote Audio and no pad audio.
        if let Err(cause) = seat_listener::ensure(&self.host_path) {
            tracing::warn!(%cause, "seat listener not ready — seats start without pad audio");
        }
        self.unless_stopped(seat)?;
        // The box's shared Steam shortcuts start a seat's own copy on a seat.
        match self.root.open_child_dir("temp") {
            Ok(temp) => steam::wrap_box_shortcuts(&self.host_path, temp.path()),
            Err(error) => tracing::warn!(%error, "box steam shortcuts not rewired"),
        }
        self.supervisor.start(seat)
    }

    fn stop(&self, seat: &Seat) -> Result<RuntimeStatus, BackendError> {
        self.stopped().insert(seat.id.to_string());
        self.supervisor.stop(seat)
    }

    /// Removes the seat. The seat host's own directories are removed with it: its identity key, its
    /// token and its logs, as a Linux seat's directory is. A directory that can't be removed is
    /// logged, and the seat is gone anyway.
    ///
    /// An account that isn't the seat's is refused before the stop logs any session off. One case
    /// is let through: an adopted row whose account name the person has given to a new account.
    /// Its release works by the row's SID alone.
    fn remove(&self, seat: &Seat) -> Result<(), BackendError> {
        if !self.accounts.name_reassigned(seat) {
            self.accounts.ensure_owned_or_absent(seat)?;
        }
        let _ = self.supervisor.stop(seat)?;
        self.accounts.delete(seat)?;
        self.lent.release(seat);
        for parent in ["hosts", "temp"] {
            let dir = self
                .root
                .open_child_dir(parent)
                .and_then(|root| root.child_path(seat.id.as_str()));
            match dir.and_then(std::fs::remove_dir_all) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => tracing::warn!(%error, parent, "seat directory not removed"),
            }
        }
        Ok(())
    }

    fn adopt_account(&self, seat: &Seat, password: &Secret) -> Result<Adopted, BackendError> {
        self.ensure_runtime_prerequisites()?;
        self.accounts.adopt(seat, password)
    }

    fn reseal(&self, seat: &Seat, password: &Secret) -> Result<(), BackendError> {
        self.accounts.reseal(seat, password)
    }

    fn status(&self, seat: &Seat) -> Result<RuntimeStatus, BackendError> {
        Ok(self.supervisor.status(seat).status)
    }

    /// Before TermService runs there is no session to find, and the look waits for it.
    fn reconcile(&self, seat: &Seat, _status: &RuntimeStatus) {
        if termservice_running().unwrap_or(false) {
            self.supervisor.sweep_leftovers(seat);
        }
    }

    fn doctor(&self, ledger: &Ledger) -> Result<Vec<Diagnostic>, BackendError> {
        Ok(self.doctor_report(ledger))
    }

    fn seat_limit(&self) -> usize {
        self.seat_limit
    }

    /// `<root>\hosts\<id>`, the `PUNKTFUNK_CONFIG_DIR` the supervisor starts the host with.
    fn host_config_dir(&self, seat: &Seat) -> Option<PathBuf> {
        Some(self.root.path().join("hosts").join(seat.id.as_str()))
    }

    fn seating(&self) -> Result<SeatingStatus, BackendError> {
        Ok(SeatingStatus {
            enabled: seats_enabled(),
            allow_rdp_from_network: enable::rdp_from_network(),
            checks: enable::checks(),
        })
    }

    fn prepare(&self) -> Vec<Diagnostic> {
        enable::prepare()
    }

    fn enable(
        &self,
        allow_rdp_from_network: bool,
        prepared: Vec<Diagnostic>,
    ) -> Result<SeatingStatus, BackendError> {
        let mut checks = enable::checks();
        // A role waiting on a restart can't take a licensing mode yet; the restart row says so.
        if prepared.iter().any(|row| row.code == "restart") {
            checks.retain(|check| check.code != "rds_licensing" && check.code != "restart");
        }
        let blocked = prepared
            .iter()
            .chain(&checks)
            .any(|check| check.level == DiagnosticLevel::Error);
        checks.splice(0..0, prepared);
        if !blocked {
            let turned_on = enable::turn_on(&self.host_path, allow_rdp_from_network);
            checks.extend(turned_on.err().map(enable::refusal));
        }
        Ok(SeatingStatus {
            enabled: seats_enabled(),
            allow_rdp_from_network: enable::rdp_from_network(),
            checks,
        })
    }

    fn disable(&self, _keep_accounts: bool) -> Result<SeatingStatus, BackendError> {
        let checks = enable::turn_off().err().map(enable::refusal).into_iter();
        Ok(SeatingStatus {
            enabled: seats_enabled(),
            allow_rdp_from_network: enable::rdp_from_network(),
            checks: checks.collect(),
        })
    }

    fn desk_pads(&self, ledger: &Ledger) -> Result<Vec<PresentPad>, BackendError> {
        self.lent.desk_pads(ledger)
    }

    fn lendable_pad(&self, key: &str, _ledger: &Ledger) -> Result<PresentPad, BackendError> {
        self.lent.lendable_pad(key)
    }

    fn settle_pads(&self, ledger: &Ledger, _keys: &[String]) -> Result<(), BackendError> {
        self.lent.settle(ledger)
    }
}

impl WindowsBackend {
    /// The box's rows, then each seat's, then those about the owner's shortcuts on made seats.
    /// Every row is one plain sentence; a problem names the next move. `seating` adds what
    /// turning seats on checks (role, licensing, a GPU). The pin row records a new Remote Desktop
    /// certificate the machine holds, as a seat start does.
    fn doctor_report(&self, ledger: &Ledger) -> Vec<Diagnostic> {
        let deadline = Instant::now() + enable::DOCTOR_BUDGET;
        let build = windows_build().map_err(|error| error.message);
        let x64 = native_x64().map_err(|error| error.message);
        let local_system = matches!(util::is_local_system(), Ok(true));
        let seats_on = seats_enabled();
        let server = server_edition();
        let session_wrapper = server == Some(false) && session_wrapper();
        let checks = enable::checks_until(deadline);
        let licensing = if server == Some(true) {
            enable::licensing_row(deadline)
        } else {
            None
        };
        let termservice = matches!(termservice_running(), Ok(true));
        let keeper = keeper::keeper_path(&self.host_path);
        let missing_file = [&self.host_path, &keeper]
            .into_iter()
            .find(|path| !path.is_file())
            .cloned();
        let driver = enable::driver_state(&self.host_path);
        let inbox_driver_newer = enable::inbox_display_driver_newer(&self.host_path);
        let pin = match rdp::load_pin_optional(&self.root) {
            Ok(Some(pin)) => Some(rdp::require_live(&self.root, &self.host_path, pin).map(|_| ())),
            _ => None,
        };
        let steam_box = steam::box_install();
        let steam_registered = steam_box
            .is_none()
            .then(steam::registered_install)
            .flatten();
        let mut rows = report_rows(BoxFacts {
            build,
            x64,
            local_system,
            seats_on,
            server,
            session_wrapper,
            checks,
            licensing,
            termservice,
            rdp_local_only: enable::rdp_local_chosen(),
            rdp_reachable: enable::rdp_reachable(),
            listener_unblocked: enable::seat_listener_unblocked(),
            missing_file,
            driver,
            inbox_driver_newer,
            pin,
            steam_box,
            steam_registered,
            steam_older: super::steam_sessions::desk_steam_is_older(),
            seat_sound: seat_sound(),
            has_seats: !ledger.seats.is_empty(),
        });
        let mut made = Vec::new();
        for seat in &ledger.seats {
            let facts = self.seat_facts(seat);
            if seat.kind.supervisor_owns_account() {
                made.push((seat.id.clone(), facts.status.state == RuntimeState::Running));
            }
            rows.extend(seat_rows(seat, &facts));
        }
        rows.extend(steam::doctor_rows(&made));
        rows
    }

    fn seat_facts(&self, seat: &Seat) -> SeatFacts {
        let account = self.accounts.inspect(seat).map_err(|error| error.message);
        let box_steam = steam::box_install().is_some();
        let seat_steam = steam::seat_exe(&seat.account).is_some_and(|exe| exe.is_file());
        let snapshot = self.supervisor.status(seat);
        SeatFacts {
            account,
            group: SEATS_GROUP,
            box_steam,
            seat_steam,
            status: snapshot.status,
            session_id: snapshot.session_id,
            native_open: !udp_port_owners(seat.native_port).is_empty(),
            mgmt_open: port_open(seat.mgmt_port),
        }
    }
}

/// Whether Steam's streaming speakers driver, which a seat's sound device binds, is available.
/// It is when the driver is on disk, or is already bound to a sound device whose INF Windows
/// still holds. The host makes a seat's sound device from either, as `pf_audio`'s
/// `discover_driver` does, so Steam itself may be gone.
fn seat_sound() -> bool {
    let staged = std::env::var_os("CommonProgramFiles(x86)")
        .map(PathBuf::from)
        .is_some_and(|dir| {
            dir.join(r"Steam\drivers\Windows10")
                .join(if cfg!(target_arch = "aarch64") {
                    "arm64"
                } else {
                    "x64"
                })
                .join("SteamStreamingSpeakers.inf")
                .is_file()
        });
    staged || speakers_bound()
}

/// The MEDIA class's driver keys: one per sound device with a driver, naming the hardware id
/// it matched and the INF it came from.
const MEDIA_CLASS: &str =
    r"SYSTEM\CurrentControlSet\Control\Class\{4d36e96c-e325-11ce-bfc1-08002be10318}";

/// A sound device runs Steam's streaming speakers driver and its INF is still in `%WINDIR%\INF`.
fn speakers_bound() -> bool {
    let Ok(class) = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(MEDIA_CLASS, KEY_READ | KEY_WOW64_64KEY)
    else {
        return false;
    };
    class
        .enum_keys()
        .flatten()
        .filter_map(|name| class.open_subkey_with_flags(name, KEY_QUERY_VALUE).ok())
        .any(|driver| {
            let matched = driver.get_value::<String, _>("MatchingDeviceId");
            let inf = driver.get_value::<String, _>("InfPath");
            matched.is_ok_and(|id| id.to_ascii_lowercase().contains("steamstreamingspeakers"))
                && inf.is_ok_and(|inf| {
                    Path::new(&pf_paths::windows_dir(&format!(r"INF\{inf}"))).is_file()
                })
        })
}

fn windows_build() -> WinResult<u32> {
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: `version` is the initialized, correctly sized output structure required by ntdll.
    let status = unsafe { RtlGetVersion(&mut version) };
    if status.is_ok() {
        Ok(version.dwBuildNumber)
    } else {
        Err(io_error(
            "windows_build",
            "RtlGetVersion failed",
            std::io::Error::from_raw_os_error(status.0),
        ))
    }
}

fn native_x64() -> WinResult<bool> {
    let mut process_machine = IMAGE_FILE_MACHINE::default();
    let mut native_machine = IMAGE_FILE_MACHINE::default();
    // SAFETY: current-process pseudo-handle is valid and both machine outputs remain writable.
    unsafe {
        IsWow64Process2(
            GetCurrentProcess(),
            &mut process_machine,
            Some(&mut native_machine),
        )
    }
    .map_err(|error| io_error("architecture", "IsWow64Process2 failed", error))?;
    Ok(native_machine == IMAGE_FILE_MACHINE_AMD64)
}

#[cfg(test)]
mod tests {
    use super::{finished, wraps_termsrv, WindowsBackend, ENABLING};
    use crate::backend::PlatformBackend as _;
    use crate::model::{RowKind, RuntimeStatus, Seat, SeatId};
    use std::path::PathBuf;
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    /// A bare key and one a turn-on finished are on; one still marked is off.
    #[test]
    fn a_key_marked_enabling_is_not_finished() {
        let path = format!(r"Software\Punktfunk\SeatsTest{}", std::process::id());
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = hkcu.create_subkey(&path).unwrap();
        assert!(finished(&key));
        key.set_value(ENABLING, &1_u32).unwrap();
        assert!(!finished(&key));
        key.delete_value(ENABLING).unwrap();
        assert!(finished(&key));
        drop(key);
        hkcu.delete_subkey(&path).unwrap();
    }

    /// A stop ends its own seat's start in flight at its next step, and no other seat's.
    #[test]
    fn a_stop_ends_the_start_in_flight_between_its_steps() {
        let temp = tempfile::tempdir().unwrap();
        let backend =
            WindowsBackend::open(temp.path(), PathBuf::from(r"C:\Windows\System32\cmd.exe"))
                .unwrap();
        let seat = |account: &str| Seat {
            id: SeatId::random(),
            name: "test".into(),
            account: account.into(),
            display_slot: 12,
            native_port: 9779,
            mgmt_port: 47995,
            autostart: false,
            runtime: RuntimeStatus::stopped(),
            kind: RowKind::made(),
            fingerprint: None,
            pq_fingerprint: None,
            lent: Vec::new(),
        };
        let (stopped, starting) = (seat("pfs-absent"), seat("pfs-absent-2"));
        assert!(backend.unless_stopped(&stopped).is_ok());
        backend.stop(&stopped).unwrap();
        assert_eq!(
            backend.unless_stopped(&stopped).unwrap_err().code,
            "seat_stopped"
        );
        assert!(backend.unless_stopped(&starting).is_ok());
    }

    #[test]
    fn only_a_dll_other_than_termsrv_is_a_wrapper() {
        assert!(!wraps_termsrv(r"%SystemRoot%\System32\termsrv.dll"));
        assert!(!wraps_termsrv(r"C:\Windows\System32\TermSrv.dll "));
        assert!(!wraps_termsrv(""));
        assert!(wraps_termsrv(r"%ProgramFiles%\RDP Wrapper\TermWrap.dll"));
        assert!(wraps_termsrv(r"%ProgramFiles%\RDP Wrapper\rdpwrap.dll"));
    }
}
