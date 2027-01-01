//! The boundary to the platform: everything that touches an account, a session or a process.
//!
//! The portable core allocates and saves each seat's identity and resources. Then it asks this
//! trait to provision, start, stop, remove and inspect the seat. Every method receives a
//! complete, validated seat record. A platform's secrets never enter the ledger or a response.
//!
//! `WindowsBackend` and `LinuxBackend` are the production implementations. Tests use an
//! in-memory fake. `UnsupportedBackend` answers with a stable "unsupported" diagnostic and never
//! pretends that a seat is running.

use crate::ipc::{Diagnostic, SeatingStatus};
use crate::model::{Ledger, RuntimeStatus, Seat};
use crate::secret::Secret;
use crate::unlock::DeviceList;
use std::collections::BTreeMap;

/// The certificate a seat's host serves a P-256 dial, in [`PlatformBackend::host_config_dir`].
pub(crate) const HOST_CERT_FILE: &str = "native-cert.pem";
/// The certificate a seat's host serves an ML-DSA-87 dial, beside [`HOST_CERT_FILE`].
pub(crate) const HOST_MLDSA_CERT_FILE: &str = "native-mldsa87-cert.pem";

/// What a device brings to a person's row it wants to play on. The default is a plain start, which
/// no device asked for.
#[derive(Clone, Copy, Default)]
pub struct Opening<'a> {
    /// The device proved just now that its person is there. Nothing starts without it.
    pub proved: bool,
    /// The password of that proof, when it was one. Linux may open the person's session with it;
    /// nothing keeps it past the start.
    pub password: Option<&'a Secret>,
    /// This box lets the device have a desktop that is open and unlocked at the machine.
    pub take_over: bool,
}

pub trait PlatformBackend: Send + Sync + 'static {
    fn provision(&self, seat: &Seat) -> Result<(), BackendError>;
    fn start(&self, seat: &Seat) -> Result<RuntimeStatus, BackendError>;

    /// Opens a person's row for a device: starts it on a proof, or checks that a device without
    /// one may join it as it runs. Linux may refuse either while the person has a login open at
    /// the machine.
    fn open(&self, seat: &Seat, ask: Opening<'_>) -> Result<RuntimeStatus, BackendError> {
        if ask.proved {
            self.start(seat)
        } else {
            self.status(seat)
        }
    }

    /// The starts the supervisor makes for itself when it comes up are over; someone asks for
    /// each start from here on.
    fn startup_over(&self) {}

    fn stop(&self, seat: &Seat) -> Result<RuntimeStatus, BackendError>;
    fn remove(&self, seat: &Seat) -> Result<(), BackendError>;
    /// A pure read of `seat`'s state.
    fn status(&self, seat: &Seat) -> Result<RuntimeStatus, BackendError>;

    /// Brings what runs beside `seat`'s unit level with `status`, a reading just taken. The
    /// service calls it only for a seat that no start, stop or delete is changing.
    fn reconcile(&self, _seat: &Seat, _status: &RuntimeStatus) {}

    fn doctor(&self, _ledger: &Ledger) -> Result<Vec<Diagnostic>, BackendError> {
        Ok(Vec::new())
    }

    /// The box's seat limit as it stands now: a new seat is refused once the ledger holds that
    /// many rows ([`Ledger::room`]).
    fn seat_limit(&self) -> usize {
        pf_paths::seat::DEFAULT_SEAT_LIMIT
    }

    /// The config dir `seat`'s host runs with, where it keeps its own identity.
    fn host_config_dir(&self, _seat: &Seat) -> Option<std::path::PathBuf> {
        None
    }

    /// Check that `seat`, the owner's new row, names an ordinary account that already exists,
    /// and prepare what its host reads. Nothing is created: the account is the owner's own.
    fn adopt(&self, _seat: &Seat) -> Result<(), BackendError> {
        Err(UnsupportedBackend::unavailable())
    }

    /// Linux: the uid of the owner whose row this backend last prepared, by [`Self::adopt`] or at
    /// the supervisor's start. `None` before then, and on other platforms.
    fn owner_uid(&self) -> Option<u32> {
        None
    }

    /// Linux: the uid of `account`, an existing user a new row may adopt, or why it may not. The
    /// uid is the backend's own reading, never the caller's. `ledger` holds the rows that exist:
    /// the box owner's account and any account another row holds are refused.
    fn account_uid(&self, _account: &str, _ledger: &Ledger) -> Result<u32, BackendError> {
        Err(UnsupportedBackend::unavailable())
    }

    /// Linux: whether `password` opens `seat`'s account, a person's, before the row exists. The
    /// service calls it outside its lock and under the attempt limits; nothing keeps the password.
    fn check_password(&self, _seat: &Seat, _password: &Secret) -> Result<(), BackendError> {
        Err(UnsupportedBackend::unavailable())
    }

    /// Make `seat`, a new adopted row, ready to run on its person's account with `password`. A
    /// refusal undoes its own steps; the answer is what release must take back. Windows verifies
    /// the password here and seals it; Linux has had [`Self::check_password`] pass and ignores it.
    fn adopt_account(&self, _seat: &Seat, _password: &Secret) -> Result<Adopted, BackendError> {
        Err(UnsupportedBackend::unavailable())
    }

    /// Verify `password`, an adopted row's new one, and store it in place of the old.
    fn reseal(&self, _seat: &Seat, _password: &Secret) -> Result<(), BackendError> {
        Err(UnsupportedBackend::unavailable())
    }

    /// Linux, a person's row: its account still resolves to the uid the row recorded, so a device
    /// let on reaches the person it adopted. Elsewhere there is no such row.
    fn account_owned(&self, _seat: &Seat) -> Result<(), BackendError> {
        Ok(())
    }

    /// Linux, a person's row: its device list after `edit`, which gets the list with expired
    /// presence dropped and the time in unix seconds. A changed list is saved, and the seat's
    /// trust copy follows who it admits, before this returns.
    fn devices(
        &self,
        _seat: &Seat,
        _edit: &mut dyn FnMut(&mut DeviceList, i64),
    ) -> Result<DeviceList, BackendError> {
        Err(UnsupportedBackend::unavailable())
    }

    /// Linux: the box certificate's SHA-256, pinned the first time it is asked for. A
    /// certificate that no longer matches the pin is refused.
    fn box_fingerprint(&self) -> Result<[u8; 32], BackendError> {
        Err(UnsupportedBackend::unavailable())
    }

    /// Whether seats are on, with the checks that gate turning them on.
    fn seating(&self) -> Result<SeatingStatus, BackendError> {
        Err(UnsupportedBackend::unavailable())
    }

    /// Set up what turning seats on needs and the platform can install itself, before the
    /// ledger lock. One row per thing done or refused, for [`Self::enable`] to lead with.
    fn prepare(&self) -> Vec<Diagnostic> {
        Vec::new()
    }

    /// Run the checks, then turn seats on, after the rows [`Self::prepare`] gave. A refusal is
    /// `Ok` with an error-level check, so the operator reads why; `Err` is a failure the
    /// operator can't act on.
    fn enable(
        &self,
        _allow_rdp_from_network: bool,
        _prepared: Vec<Diagnostic>,
    ) -> Result<SeatingStatus, BackendError> {
        Err(UnsupportedBackend::unavailable())
    }

    /// Turn seats off after every seat has stopped.
    fn disable(&self, _keep_accounts: bool) -> Result<SeatingStatus, BackendError> {
        Err(UnsupportedBackend::unavailable())
    }

    /// Install the Flatpak app `id`, already checked, from Flathub for every account on the box,
    /// and answer its version.
    fn install_flatpak(&self, _id: &str) -> Result<Option<String>, BackendError> {
        Err(no_flatpaks())
    }

    /// Remove the box-wide Flatpak app `id`, already checked. Every account keeps its data of it.
    fn remove_flatpak(&self, _id: &str) -> Result<(), BackendError> {
        Err(no_flatpaks())
    }

    /// Install the catalog emulator `id`, already checked, for every account on the box, or
    /// update it, and answer hermir's row for the copy as JSON.
    fn install_emulator(&self, _id: &str, _reinstall: bool) -> Result<String, BackendError> {
        Err(no_box_emulators())
    }

    /// Remove the box-wide emulator `id`, already checked.
    fn remove_emulator(&self, _id: &str) -> Result<(), BackendError> {
        Err(no_box_emulators())
    }

    /// Every game controller attached to the box that may be lent, and every attached one a row of
    /// `ledger` holds.
    fn desk_pads(&self, _ledger: &Ledger) -> Result<Vec<PresentPad>, BackendError> {
        Err(no_lending())
    }

    /// The attached pad `key` names, when it may be lent: a game controller and nothing else.
    /// A key a row of `ledger` lends names the pad that lend does. The backend reads the
    /// hardware itself; nothing the caller says about it counts.
    fn lendable_pad(&self, _key: &str, _ledger: &Ledger) -> Result<PresentPad, BackendError> {
        Err(no_lending())
    }

    /// Hands each pad in `keys` to the holder that `ledger` names now, or to the desk when no row
    /// holds it, and closes what the last holder had open. The service saved `ledger` first and
    /// holds `ops`.
    ///
    /// Between such changes the backend keeps each row's pads in step with the row's seat by
    /// itself:
    ///
    /// - live before [`Self::start`] runs anything of the seat's
    /// - parked once [`Self::stop`] or a failure ends the seat ([`Self::reconcile`])
    /// - the desk's again after [`Self::remove`]
    fn settle_pads(&self, _ledger: &Ledger, _keys: &[String]) -> Result<(), BackendError> {
        Err(no_lending())
    }

    /// Copies the owner's library into the box's library copy now. `true` when the copy
    /// changed. A platform whose box host lists the library it writes itself keeps no copy.
    fn sync_library(&self) -> Result<bool, BackendError> {
        Ok(false)
    }
}

/// A game controller attached to the box, over USB or Bluetooth, as the backend reads it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresentPad {
    /// [`crate::model::valid_pad_key`] holds for it.
    pub key: String,
    /// What the hardware calls itself, cleaned by [`crate::model::pad_name`].
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    /// Where it is plugged in, for [`crate::model::LentPad::port`].
    pub port: Option<String>,
}

pub(crate) fn no_lending() -> BackendError {
    BackendError::new(
        "pads_unsupported",
        "Giving a controller to a profile isn't available on this host.",
    )
    .said("pads_unsupported")
}

/// The pad a lend names isn't plugged in, or isn't connected when it is a `bluetooth` one.
pub fn pad_not_present(bluetooth: bool) -> BackendError {
    if bluetooth {
        return BackendError::new(
            "pad_not_present",
            "That controller isn't connected. Turn it on, then try again.",
        )
        .said("pad_not_connected");
    }
    BackendError::new(
        "pad_not_present",
        "That controller isn't plugged in. Plug it in, then try again.",
    )
    .said("pad_not_present")
}

/// The device a lend names is no game controller.
pub fn pad_not_a_controller() -> BackendError {
    BackendError::new(
        "pad_not_a_controller",
        "Only game controllers can be given to a profile.",
    )
    .said("pad_not_a_controller")
}

/// The hardware didn't change hands. A `bluetooth` pad has no cable to pull.
pub fn pad_handover(bluetooth: bool) -> BackendError {
    if bluetooth {
        return BackendError::new(
            "pad_handover",
            "Couldn't hand the controller over. Turn it off, turn it back on, then try again.",
        )
        .said("pad_handover_bluetooth");
    }
    BackendError::new(
        "pad_handover",
        "Couldn't hand the controller over. Unplug it, plug it back in, then try again.",
    )
    .said("pad_handover")
}

/// What [`PlatformBackend::adopt_account`] found and changed on a person's account. The row keeps
/// both, so release takes back only what adopt gave.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Adopted {
    /// Adopt put the account in Remote Desktop Users.
    pub rdp_granted: bool,
    /// The account already held the console deny before adopt.
    pub console_deny_kept: bool,
}

fn no_flatpaks() -> BackendError {
    BackendError::new("not_supported", "box-wide Flatpaks are Linux's")
}

fn no_box_emulators() -> BackendError {
    BackendError::new("not_supported", "box-wide emulator installs are Linux's")
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct BackendError {
    pub code: String,
    pub message: String,
    /// When `message` is a sentence for a person: the code of the host message
    /// `apierr_<said>` it is the English of, worded with `params`.
    pub said: Option<String>,
    pub params: BTreeMap<String, String>,
}

impl BackendError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            said: None,
            params: BTreeMap::new(),
        }
    }

    /// Marks `message` as the English of the host message `apierr_<code>`.
    pub fn said(mut self, code: &str) -> Self {
        self.said = Some(code.to_string());
        self
    }

    /// Fills the placeholder `name` of that message.
    pub fn param(mut self, name: &str, value: impl ToString) -> Self {
        self.params.insert(name.to_string(), value.to_string());
        self
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct UnsupportedBackend;

impl UnsupportedBackend {
    fn unavailable() -> BackendError {
        BackendError::new(
            "platform_unavailable",
            "seat account, RDP, WTS, and process supervision require Windows.",
        )
    }
}

impl PlatformBackend for UnsupportedBackend {
    fn provision(&self, _seat: &Seat) -> Result<(), BackendError> {
        Err(Self::unavailable())
    }

    fn start(&self, _seat: &Seat) -> Result<RuntimeStatus, BackendError> {
        Err(Self::unavailable())
    }

    fn stop(&self, _seat: &Seat) -> Result<RuntimeStatus, BackendError> {
        Err(Self::unavailable())
    }

    fn remove(&self, _seat: &Seat) -> Result<(), BackendError> {
        Err(Self::unavailable())
    }

    fn status(&self, _seat: &Seat) -> Result<RuntimeStatus, BackendError> {
        Ok(RuntimeStatus::failed(Self::unavailable().to_string()))
    }

    fn doctor(&self, _ledger: &Ledger) -> Result<Vec<Diagnostic>, BackendError> {
        Ok(vec![Diagnostic::error(
            "platform_unavailable",
            Self::unavailable().message,
        )])
    }
}
