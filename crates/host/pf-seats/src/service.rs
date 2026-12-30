//! Carries out the supervisor's commands, one at a time, on the ledger and the platform.
//!
//! A change to the ledger is applied to a copy, saved with a new generation number, and only
//! then published in memory.
//!
//! - **Create**: the account is provisioned first, then the row is saved. If either step fails,
//!   what was made is removed again through the backend's `remove`, which checks the account's
//!   marker. Only an explicit `Delete` removes the account of a saved seat.
//! - **Runtime state**: what the backend observes, failures included, is saved too.
//! - **At startup**: seats marked autostart are started and the state of the others is read.
//!
//! Two locks. `ops` lets one lifecycle call run at a time: a few seats need nothing finer. The
//! ledger's own lock is held only for an edit and its save, never across a slow backend call
//! (create, start, stop, delete, Enable), so `List` still answers while a seat takes tens of
//! seconds to start.
//!
//! A password check runs under the limits of [`crate::attempts`]. On Linux it also runs outside
//! `ops`. The accounts' failures are kept in [`PASSWORD_FAILURES`] across a restart. A person's
//! Linux row starts only through [`unlock`].

mod pads;
mod unlock;

use crate::attempts::{Attempts, Outcome, Saved, Target, Ticket, SAVED_BYTES};
use crate::backend::{
    BackendError, Opening, PlatformBackend, HOST_CERT_FILE, HOST_MLDSA_CERT_FILE,
};
use crate::ipc::{
    ApiError, Command, CommandResult, Diagnostic, DiagnosticLevel, DoctorReport, ErrorCode,
    SeatingStatus,
};
use crate::model::{CreateSeat, Ledger, RuntimeState, RuntimeStatus, Seat, SeatId};
use crate::persistence::{LedgerStore, SecretRoot, StoreError};
use crate::secret::Secret;
use crate::unlock::Challenges;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

/// The device a password typed in the console counts against.
const CONSOLE: &str = "console";
/// The file under the ledger's root that keeps each account's failed password checks.
const PASSWORD_FAILURES: &str = "password-failures.json";

pub struct SeatService<B> {
    backend: B,
    store: LedgerStore,
    ledger: Mutex<Ledger>,
    /// Held across every create, start, stop, delete, adopt, credential, unlock grant, lend,
    /// take-back, Enable and Disable, but not a Linux password check. Only a call under it adds
    /// or drops a row.
    ops: Mutex<()>,
    /// Failed password checks and key proofs, per device and per account.
    attempts: Mutex<Attempts>,
    /// Held from a password check's count through the write of [`PASSWORD_FAILURES`], so the
    /// file takes the counts in order. `attempts` is taken inside it and released before the write.
    saving: Mutex<()>,
    /// The live challenge of each person's device with a key.
    challenges: Mutex<Challenges>,
    /// The start, stop or delete in flight; `List` reports its seat's published state meanwhile.
    changing: Mutex<Option<Change>>,
    /// Held by the one box-wide Flatpak change allowed at a time.
    flatpak: Mutex<()>,
    /// Held by the one box-wide emulator change allowed at a time.
    emulator: Mutex<()>,
}

/// A change to one seat's unit or account, and whether a stop has reached it as a start.
struct Change {
    id: SeatId,
    start: bool,
    cancelled: bool,
}

impl<B: PlatformBackend> SeatService<B> {
    pub fn open(root: impl AsRef<Path>, backend: B) -> Result<Self, StoreError> {
        Self::with_store(LedgerStore::open(root)?, backend)
    }

    /// A service over `store`, already open: the caller may reshape its root's mode before the
    /// ledger loads. The accounts' failed password checks load from the same root.
    pub fn with_store(store: LedgerStore, backend: B) -> Result<Self, StoreError> {
        let ledger = store.load()?;
        let attempts = saved_attempts(store.root());
        Ok(Self {
            backend,
            store,
            ledger: Mutex::new(ledger),
            ops: Mutex::new(()),
            attempts: Mutex::new(attempts),
            saving: Mutex::new(()),
            challenges: Mutex::new(Challenges::default()),
            changing: Mutex::new(None),
            flatpak: Mutex::new(()),
            emulator: Mutex::new(()),
        })
    }

    pub fn store(&self) -> &LedgerStore {
        &self.store
    }

    pub fn ledger(&self) -> Ledger {
        self.lock().clone()
    }

    pub fn dispatch(&self, command: Command) -> Result<CommandResult, ApiError> {
        match command {
            Command::List => self.list(),
            Command::Create(request) => self.create(request),
            Command::Start { id } => self.start(&id),
            Command::Stop { id } => self.stop(&id),
            Command::Delete { id } => self.delete(&id),
            Command::Doctor => Ok(self.doctor()),
            Command::Seating => self.seating(|backend| backend.seating()),
            Command::Enable {
                allow_rdp_from_network,
                prepare,
            } => {
                // Installing a Windows role takes minutes; the ledger stays readable meanwhile.
                let prepared = if prepare {
                    self.backend.prepare()
                } else {
                    Vec::new()
                };
                let _op = self.op();
                self.seating(|backend| backend.enable(allow_rdp_from_network, prepared))
            }
            Command::Disable { keep_accounts } => self.disable(keep_accounts),
            Command::AdoptOwner { account } => self.adopt_owner(&account),
            Command::Adopt {
                seat,
                sid,
                password,
            } => self.adopt(seat, sid, &password),
            Command::AdoptUser { seat, password } => self.adopt_user(seat, &password),
            Command::Credential { id, password } => self.credential(&id, &password),
            Command::InstallFlatpak { id } => self.flatpak(&id, |b| b.install_flatpak(&id)),
            Command::RemoveFlatpak { id } => {
                self.flatpak(&id, |b| b.remove_flatpak(&id).map(|()| None))
            }
            Command::InstallEmulator { id, reinstall } => {
                self.emulator(&id, |b| b.install_emulator(&id, reinstall).map(Some))
            }
            Command::RemoveEmulator { id } => {
                self.emulator(&id, |b| b.remove_emulator(&id).map(|()| None))
            }
            Command::Unlock {
                id,
                device,
                proof,
                take_over,
            } => self.unlock(&id, &device, proof, take_over),
            Command::UnlockState { id, fingerprint } => self.unlock_state(&id, &fingerprint),
            Command::Challenge { id, fingerprint } => self.challenge(&id, &fingerprint),
            Command::Left { id, fingerprint } => self.left(&id, &fingerprint),
            Command::SignOut { id, fingerprint } => self.sign_out(&id, fingerprint.as_deref()),
            Command::Devices { id } => self.devices(&id),
            Command::Pads => self.pads(),
            Command::Lend { id, key } => self.lend(&id, &key),
            Command::TakeBack { key } => self.take_back(&key),
            // Neither the ledger nor `ops`: a seat's start never holds a library change back.
            Command::SyncLibrary => self
                .backend
                .sync_library()
                .map(|changed| CommandResult::Synced { changed })
                .map_err(ApiError::from),
        }
    }

    /// A box-wide emulator change for `id`, checked before `run` sees it, one at a time as a
    /// Flatpak change is ([`Self::flatpak`]). `run` answers hermir's row for the copy.
    fn emulator(
        &self,
        id: &str,
        run: impl FnOnce(&B) -> Result<Option<String>, BackendError>,
    ) -> Result<CommandResult, ApiError> {
        if !crate::ipc::valid_emulator_id(id) {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "not a catalog emulator id",
            ));
        }
        let _one = match self.emulator.try_lock() {
            Ok(one) => one,
            Err(std::sync::TryLockError::Poisoned(one)) => one.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "another emulator change is running",
                ));
            }
        };
        let row = run(&self.backend)?;
        Ok(CommandResult::Emulator {
            id: id.to_owned(),
            row,
        })
    }

    /// A box-wide Flatpak change for `id`, checked before `run` sees it. It holds neither the
    /// ledger nor `ops`: an install takes minutes. A second change meanwhile answers Conflict, so
    /// installs never fill the socket's connections.
    fn flatpak(
        &self,
        id: &str,
        run: impl FnOnce(&B) -> Result<Option<String>, BackendError>,
    ) -> Result<CommandResult, ApiError> {
        if !crate::ipc::valid_flatpak_id(id) {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "not a Flatpak app id",
            ));
        }
        let _one = match self.flatpak.try_lock() {
            Ok(one) => one,
            Err(std::sync::TryLockError::Poisoned(one)) => one.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "another Flatpak change is running",
                ));
            }
        };
        let version = run(&self.backend)?;
        Ok(CommandResult::Flatpak {
            id: id.to_owned(),
            version,
        })
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Records the pins of `seat`'s host while it runs, one per certificate. A host that hasn't
    /// written an identity yet leaves the last pin known.
    fn learn_pin(&self, seat: &mut Seat) {
        if seat.runtime.state != RuntimeState::Running {
            return;
        }
        let Some(dir) = self.backend.host_config_dir(seat) else {
            return;
        };
        if let Some(pin) = host_fingerprint(&dir, HOST_CERT_FILE) {
            seat.fingerprint = Some(pin);
        }
        if let Some(pin) = host_fingerprint(&dir, HOST_MLDSA_CERT_FILE) {
            seat.pq_fingerprint = Some(pin);
        }
    }

    /// Refresh every seat's state and the owner's uid, then start the autostart seats one at a
    /// time. A start runs outside the ledger lock, as a `start` command does, so `list` answers
    /// meanwhile; a failed start is recorded on its row, and the first one is returned once all
    /// have run. A person's Linux row never autostarts: only its person's proof starts it.
    pub fn reconcile_startup(&self) -> Result<(), ApiError> {
        let autostarts = |seat: &Seat| seat.autostart && !seat.kind.starts_on_proof();
        let autostart: Vec<SeatId> = {
            let mut current = self.lock();
            let mut next = current.clone();
            for seat in next.seats.iter_mut().filter(|seat| !autostarts(seat)) {
                seat.runtime = self.observe(seat);
                self.learn_pin(seat);
            }
            // A uid a person's row already holds stays off: the save would refuse the whole ledger.
            if let Some(uid) = self.backend.owner_uid() {
                let mut noted = next.clone();
                for owner in noted.seats.iter_mut().filter(|s| s.kind.is_owner()) {
                    owner.kind = owner.kind.clone().prepared(uid);
                }
                match noted.validate() {
                    Ok(()) => next = noted,
                    Err(error) => tracing::warn!(%error, "owner's uid not recorded"),
                }
            }
            let ids = next
                .seats
                .iter()
                .filter(|seat| autostarts(seat))
                .map(|seat| seat.id.clone())
                .collect();
            if next != *current {
                self.commit(&mut current, next)?;
            }
            ids
        };
        let mut first = None;
        for id in autostart {
            if let Err(error) = self.change_runtime(&id, true) {
                first.get_or_insert(error);
            }
        }
        self.backend.startup_over();
        first.map_or(Ok(()), Err)
    }

    /// `seat`'s state as its backend reads it, after the backend has brought what runs beside
    /// the unit level with it.
    fn observe(&self, seat: &Seat) -> RuntimeStatus {
        match self.backend.status(seat) {
            Ok(status) => {
                self.backend.reconcile(seat, &status);
                status
            }
            Err(error) => RuntimeStatus::failed(error.to_string()),
        }
    }

    /// Every seat as its backend reads it now. A state dir that can't take the refreshed states
    /// still answers them: they are kept in memory, logged once, and saved with the next write.
    fn list(&self) -> Result<CommandResult, ApiError> {
        let mut current = self.lock();
        // Read under the ledger lock: a change marks its seat under it, before its backend runs.
        let changing = self
            .changing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|change| change.id.clone());
        let mut next = current.clone();
        for seat in &mut next.seats {
            if changing.as_ref() == Some(&seat.id) {
                // A start in flight shows the step its backend is on.
                if let Ok(status) = self.backend.status(seat)
                    && status.state == RuntimeState::Starting
                    && status.detail.is_some()
                {
                    seat.runtime = status;
                }
                continue;
            }
            seat.runtime = self.observe(seat);
            self.learn_pin(seat);
        }
        if next != *current
            && let Err(error) = self.commit(&mut current, next.clone())
        {
            tracing::warn!(error = %error.message, "seat states not saved");
            *current = next;
        }
        Ok(CommandResult::List {
            seats: current.seats.clone(),
        })
    }

    fn create(&self, request: CreateSeat) -> Result<CommandResult, ApiError> {
        let _op = self.op();
        // Allocated on a copy: provisioning takes minutes, and the ledger answers meanwhile.
        let mut next = self.lock().clone();
        self.room(&next)?;
        let seat = next.allocate(request).map_err(ApiError::from)?;
        if let Err(error) = self.backend.provision(&seat) {
            // A name the backend refused, or an account that is not the seat's, made nothing of
            // ours. Any other failure may have made the account, and no ledger row will name it.
            if !matches!(error.code.as_str(), "account_invalid" | "account_not_owned") {
                let _ = self.backend.remove(&seat);
            }
            return Err(ApiError::from(error));
        }
        self.land(seat)
    }

    /// Refuses a new row on a box whose ledger holds its seat limit already. The backend may
    /// read a file for the limit, so no caller holds the ledger lock.
    fn room(&self, ledger: &Ledger) -> Result<(), ApiError> {
        ledger
            .room(self.backend.seat_limit())
            .map_err(ApiError::from)
    }

    /// Puts `seat`, whose account the backend has readied, in the ledger. A row that no longer
    /// fits is taken back from the backend: no delete could reach what no row names.
    fn land(&self, seat: Seat) -> Result<CommandResult, ApiError> {
        if let Err(error) = self.amend(|next| next.insert(seat.clone()).map_err(ApiError::from)) {
            let _ = self.backend.remove(&seat);
            return Err(error);
        }
        Ok(CommandResult::Created { seat })
    }

    /// The owner's row: the one that exists when it names `account`, else a new one the backend
    /// has checked. The box has one owner, whom the backend names: a row for another account is
    /// stale, from an owner since changed, and the new one replaces it. An account the backend
    /// doesn't accept leaves that row and answers Conflict. The new row keeps the uid the backend
    /// prepared it for, so a person's row on that uid under another name refuses it.
    fn adopt_owner(&self, account: &str) -> Result<CommandResult, ApiError> {
        let _op = self.op();
        let limit = self.backend.seat_limit();
        let (stale, mut seat) = {
            let current = self.lock();
            let stale = current.owner().cloned();
            if let Some(owner) = stale.as_ref().filter(|owner| owner.account == account) {
                return Ok(CommandResult::Created {
                    seat: owner.clone(),
                });
            }
            let mut next = current.clone();
            if let Some(owner) = &stale {
                next.remove(&owner.id);
            }
            next.room(limit).map_err(ApiError::from)?;
            let seat = next.allocate_owner(account).map_err(ApiError::from)?;
            (stale, seat)
        };
        if let Err(error) = self.backend.adopt(&seat) {
            return Err(match &stale {
                Some(owner) => ApiError::new(
                    ErrorCode::Conflict,
                    format!("the box owner is already {}: {error}", owner.account),
                ),
                None => ApiError::from(error),
            });
        }
        if let Some(uid) = self.backend.owner_uid() {
            seat.kind = seat.kind.prepared(uid);
        }
        // Released after the new row is adopted, so what they share stays with the new owner.
        if let Some(owner) = &stale
            && let Err(error) = self.backend.remove(owner)
        {
            let _ = self.backend.remove(&seat);
            return Err(ApiError::from(error));
        }
        let replaced = self.amend(|next| {
            if let Some(owner) = &stale {
                next.remove(&owner.id);
            }
            next.insert(seat.clone()).map_err(ApiError::from)
        });
        if let Err(error) = replaced {
            // Releasing the row removes what adopting prepared and never the account.
            let _ = self.backend.remove(&seat);
            return Err(error);
        }
        Ok(CommandResult::Created { seat })
    }

    /// A seat on a person's own account, whose SID is `sid`. Allocated on a copy, as `create`
    /// is; a backend that refuses has undone its own steps. Its sign-in counts against the
    /// account's attempt limit. The row records what the backend changed, for release.
    fn adopt(
        &self,
        request: CreateSeat,
        sid: String,
        password: &Secret,
    ) -> Result<CommandResult, ApiError> {
        let account = format!("sid:{sid}");
        let _op = self.op();
        let mut next = self.lock().clone();
        self.room(&next)?;
        let mut seat = next
            .allocate_adopted(request, sid)
            .map_err(ApiError::from)?;
        let target = Target {
            device: None,
            account: Some(&account),
        };
        let adopted = self.limited(target, || self.backend.adopt_account(&seat, password))?;
        seat.kind = seat.kind.with_adopted(adopted);
        self.land(seat)
    }

    /// A seat on a Linux person's own account. The backend names the uid, so the row records the
    /// daemon's reading and never the caller's. The password check takes seconds, so it runs
    /// outside `ops`, under the console's and the account's attempt limits, and keeps nothing.
    /// What it rested on is read again under `ops`: a uid that moved meanwhile is refused.
    fn adopt_user(
        &self,
        request: CreateSeat,
        password: &Secret,
    ) -> Result<CommandResult, ApiError> {
        let checked = self.person_row(&request)?;
        let account = format!("uid:{}", checked.kind.uid().unwrap_or_default());
        let target = Target {
            device: Some((&account, CONSOLE)),
            account: Some(&account),
        };
        self.limited(target, || self.backend.check_password(&checked, password))?;
        let _op = self.op();
        let seat = self.person_row(&request)?;
        if seat.kind.uid() != checked.kind.uid() {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                format!(
                    "account {} changed while its password was checked",
                    seat.account
                ),
            ));
        }
        self.backend
            .adopt_account(&seat, password)
            .map_err(ApiError::from)?;
        self.land(seat)
    }

    /// `request`'s row on the ledger as it is now, for the uid the backend names: refused when
    /// the account doesn't resolve, is the owner's or is another row's.
    fn person_row(&self, request: &CreateSeat) -> Result<Seat, ApiError> {
        let mut current = self.lock().clone();
        self.room(&current)?;
        let uid = self
            .backend
            .account_uid(request.account.trim(), &current)
            .map_err(ApiError::from)?;
        current
            .allocate_adopted_user(request.clone(), uid)
            .map_err(ApiError::from)
    }

    /// Stores `password` for `id`, a Windows adopted row, once the backend has verified it under
    /// the account's attempt limit. A made row's password is the backend's own, and a Linux
    /// person's is nobody's: both are refused before the backend sees them.
    fn credential(&self, id: &SeatId, password: &Secret) -> Result<CommandResult, ApiError> {
        let _op = self.op();
        let seat = self.lock().seat(id).cloned().ok_or_else(|| not_found(id))?;
        let Some(sid) = seat.kind.sid() else {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "only an adopted Windows account's password can be updated",
            ));
        };
        let account = format!("sid:{sid}");
        let target = Target {
            device: None,
            account: Some(&account),
        };
        self.limited(target, || self.backend.reseal(&seat, password))?;
        Ok(CommandResult::Resealed { seat })
    }

    /// Runs `check`, a password or key-proof check for `target`, under the attempt limits: a
    /// refusal answers `unlock_locked_out` before the check runs, and the check's answer counts
    /// once it returns. Only a password check has an account side.
    fn limited<T>(
        &self,
        target: Target<'_>,
        check: impl FnOnce() -> Result<T, BackendError>,
    ) -> Result<T, ApiError> {
        let admitted = self.attempts().admit(target, Instant::now());
        let ticket = admitted.map_err(|wait| {
            tracing::warn!(?target, wait_s = wait.as_secs(), "unlock check refused");
            ApiError::from(crate::attempts::lockout(wait, target.account.is_some()))
        })?;
        let answer = check();
        let outcome = match &answer {
            Ok(_) => Outcome::Passed,
            Err(error) if unproven(&error.code) => Outcome::Failed,
            Err(_) => Outcome::Unjudged,
        };
        self.count(target, ticket, outcome);
        answer.map_err(ApiError::from)
    }

    /// Counts `outcome` for `target`. A password judged right or wrong changes the accounts'
    /// failures, which are then written to [`PASSWORD_FAILURES`] outside the `attempts` lock. A
    /// write that fails is logged: the limit still holds in memory.
    fn count(&self, target: Target<'_>, ticket: Ticket, outcome: Outcome) {
        let now = Instant::now();
        if outcome == Outcome::Unjudged || target.account.is_none() {
            self.attempts().settle(target, ticket, outcome, now);
            return;
        }
        let _saving = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        let saved = {
            let mut attempts = self.attempts();
            attempts.settle(target, ticket, outcome, now);
            attempts.export(now, unix_now())
        };
        let Some(bytes) = saved.to_json() else {
            tracing::warn!(cap = SAVED_BYTES, "password failures over the file's cap");
            return;
        };
        if let Err(error) = self.store.root().write_atomic(PASSWORD_FAILURES, &bytes) {
            tracing::warn!(%error, "password failures not saved");
        }
    }

    fn start(&self, id: &SeatId) -> Result<CommandResult, ApiError> {
        self.change_runtime(id, true)
    }

    fn stop(&self, id: &SeatId) -> Result<CommandResult, ApiError> {
        self.change_runtime(id, false)
    }

    /// A start or stop asked of `id`. A person's Linux row answers `unlock_required` to a start:
    /// it starts only once its person proves they are there ([`Self::unlock`]).
    fn change_runtime(&self, id: &SeatId, start: bool) -> Result<CommandResult, ApiError> {
        if !start {
            self.interrupt_start(id);
        } else if self
            .lock()
            .seat(id)
            .is_some_and(|s| s.kind.starts_on_proof())
        {
            return Err(unlock::unlock_required());
        }
        let _op = self.op();
        let seat = self.change_locked(id, start, None)?;
        Ok(if start {
            CommandResult::Started { seat }
        } else {
            CommandResult::Stopped { seat }
        })
    }

    /// The start or stop of `id`, under `ops`, which the caller holds: the row as it is after. A
    /// start for a device on a person's row hands the backend what that device brought (`ask`).
    fn change_locked(
        &self,
        id: &SeatId,
        start: bool,
        ask: Option<Opening<'_>>,
    ) -> Result<Seat, ApiError> {
        let original = self.begin(id, start)?;
        if start {
            let published = self.publish_runtime(
                id,
                RuntimeStatus {
                    state: RuntimeState::Starting,
                    detail: None,
                    ..RuntimeStatus::default()
                },
            );
            if let Err(error) = published {
                self.end();
                return Err(error);
            }
        }
        let result = if !start {
            self.backend.stop(&original)
        } else if self.start_cancelled() {
            Err(BackendError::new(
                "seat_stopped",
                "the seat was stopped before it began to start",
            ))
        } else if let Some(ask) = ask {
            self.backend.open(&original, ask)
        } else {
            self.backend.start(&original)
        };
        let cancelled = self.end();
        let mut current = self.lock();
        let mut next = current.clone();
        let seat = next
            .seats
            .iter_mut()
            .find(|seat| &seat.id == id)
            .expect("cloned ledger retains the selected seat");
        match result {
            Ok(status) => {
                seat.runtime = status;
                self.learn_pin(seat);
            }
            Err(_) if cancelled => {
                // The stop that reached this start records the seat's state next.
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "the seat was stopped while it started",
                ));
            }
            Err(error) => {
                // The backend's own account of the failure, when it has one, is the sentence
                // the console shows; the code and the operator's message go to the caller. A
                // start refused at the desk failed nothing: the row keeps the unit's state.
                // What the failed change left running beside the unit is taken back now.
                let observed = self.backend.status(&original);
                if let Ok(status) = &observed {
                    self.backend.reconcile(&original, status);
                }
                seat.runtime = match observed {
                    Ok(status) if error.code == "account_at_desk" => status,
                    Ok(status)
                        if status.state == RuntimeState::Failed && status.detail.is_some() =>
                    {
                        status
                    }
                    _ => RuntimeStatus::failed(error.to_string()),
                };
                self.commit(&mut current, next)?;
                return Err(ApiError::from(error));
            }
        }
        let changed = seat.clone();
        self.commit(&mut current, next)?;
        Ok(changed)
    }

    fn delete(&self, id: &SeatId) -> Result<CommandResult, ApiError> {
        let _op = self.op();
        let seat = self.begin(id, false)?;
        let removed = self.backend.remove(&seat);
        self.end();
        removed.map_err(ApiError::from)?;
        self.amend(|next| next.remove(id).map(drop).ok_or_else(|| not_found(id)))?;
        Ok(CommandResult::Deleted { id: id.clone() })
    }

    /// Marks `id` as the seat a change is on and returns its row. The mark is made under the
    /// ledger lock a `List` holds while it reads each seat, so a `List` either finishes with the
    /// seat first or skips it.
    fn begin(&self, id: &SeatId, start: bool) -> Result<Seat, ApiError> {
        let current = self.lock();
        let seat = current.seat(id).cloned().ok_or_else(|| not_found(id))?;
        *self.changing.lock().unwrap_or_else(|e| e.into_inner()) = Some(Change {
            id: id.clone(),
            start,
            cancelled: false,
        });
        Ok(seat)
    }

    /// Ends the change in flight. `true` when a stop reached it as a start.
    fn end(&self) -> bool {
        let change = self
            .changing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        change.is_some_and(|change| change.cancelled)
    }

    fn start_cancelled(&self) -> bool {
        let changing = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        changing.as_ref().is_some_and(|change| change.cancelled)
    }

    /// A stop reaches the seat whose start is in flight at once, instead of queueing behind the
    /// start for as long as it runs. The backend's stop ends what the start waits on, so the start
    /// returns; the stop then runs in turn, for a start that hadn't reached its backend yet.
    fn interrupt_start(&self, id: &SeatId) {
        {
            let mut changing = self.changing.lock().unwrap_or_else(|e| e.into_inner());
            match changing.as_mut() {
                Some(change) if change.start && &change.id == id => change.cancelled = true,
                _ => return,
            }
        }
        let seat = self.lock().seat(id).cloned();
        if let Some(seat) = seat {
            let _ = self.backend.stop(&seat);
        }
    }

    /// `edit` applied to a copy of the ledger as it is now, then written. The ledger lock is held
    /// for that and no longer; the seats can't change meanwhile, since the caller holds `ops`.
    fn amend(
        &self,
        edit: impl FnOnce(&mut Ledger) -> Result<(), ApiError>,
    ) -> Result<(), ApiError> {
        let mut current = self.lock();
        let mut next = current.clone();
        edit(&mut next)?;
        self.commit(&mut current, next)
    }

    fn seating(
        &self,
        run: impl FnOnce(&B) -> Result<SeatingStatus, BackendError>,
    ) -> Result<CommandResult, ApiError> {
        run(&self.backend)
            .map(|status| CommandResult::Seating { status })
            .map_err(ApiError::from)
    }

    /// Stops every seat before the backend turns seats off, so none runs without its display
    /// driver. `ops` is held from the first stop to the end, so no start lands in between; a
    /// start in flight is interrupted first. Only Windows turns seats off; elsewhere the
    /// backend's refusal answers before any seat stops.
    fn disable(&self, keep_accounts: bool) -> Result<CommandResult, ApiError> {
        if !keep_accounts {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "seat accounts are removed with their profile, not when seats go off",
            ));
        }
        if !cfg!(windows) {
            return self.seating(|backend| backend.disable(keep_accounts));
        }
        let ids = || -> Vec<SeatId> { self.lock().seats.iter().map(|s| s.id.clone()).collect() };
        for id in &ids() {
            self.interrupt_start(id);
        }
        let _op = self.op();
        for id in &ids() {
            self.change_locked(id, false, None)?;
        }
        self.seating(|backend| backend.disable(keep_accounts))
    }

    fn doctor(&self) -> CommandResult {
        // A copy: the backend's checks take seconds, and the ledger stays readable meanwhile.
        let current = self.lock().clone();
        let mut diagnostics = vec![Diagnostic::info(
            "ledger",
            format!("Seats set up: {} of 4.", current.seats.len()),
        )
        .worded("seatcheck_ledger")
        .param("count", current.seats.len())];
        match self.backend.doctor(&current) {
            Ok(mut backend) => diagnostics.append(&mut backend),
            Err(error) => diagnostics.push(Diagnostic::error("backend", error.to_string())),
        }
        for seat in &current.seats {
            if seat.runtime.state == RuntimeState::Failed {
                diagnostics.push(Diagnostic {
                    level: DiagnosticLevel::Error,
                    seat_id: Some(seat.id.clone()),
                    id: seat.runtime.detail_id.clone(),
                    params: seat.runtime.detail_params.clone(),
                    ..Diagnostic::info(
                        "runtime_failed",
                        seat.runtime
                            .detail
                            .clone()
                            .unwrap_or_else(|| "seat runtime failed".into()),
                    )
                });
            }
        }
        let healthy = diagnostics
            .iter()
            .all(|diagnostic| diagnostic.level != DiagnosticLevel::Error);
        CommandResult::Doctor {
            report: DoctorReport {
                healthy,
                diagnostics,
            },
        }
    }

    fn commit(&self, current: &mut Ledger, mut next: Ledger) -> Result<(), ApiError> {
        next.generation = current.generation.checked_add(1).ok_or_else(|| {
            ApiError::new(ErrorCode::Persistence, "ledger generation is exhausted")
        })?;
        self.store.save(&next).map_err(ApiError::from)?;
        *current = next;
        Ok(())
    }

    /// Persists `status` as `id`'s runtime so `List` shows it before a long backend call.
    fn publish_runtime(&self, id: &SeatId, status: RuntimeStatus) -> Result<(), ApiError> {
        let mut current = self.lock();
        let mut next = current.clone();
        if let Some(seat) = next.seats.iter_mut().find(|seat| &seat.id == id) {
            seat.runtime = status;
        }
        self.commit(&mut current, next)
    }

    fn lock(&self) -> MutexGuard<'_, Ledger> {
        self.ledger
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn op(&self) -> MutexGuard<'_, ()> {
        self.ops.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn attempts(&self) -> MutexGuard<'_, Attempts> {
        self.attempts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

/// Whether a check that answered `code` may have met a wrong password or key proof: a refusal of
/// it, or a check that gave no verdict. Either counts as a failure.
fn unproven(code: &str) -> bool {
    matches!(
        code,
        "credential_wrong" | "credential_verify" | "pam_unavailable" | "proof_invalid"
    )
}

impl From<crate::model::ValidationError> for ApiError {
    /// A seat limit refusal is a sentence for the console, the English of the host message
    /// `apierr_seat_limit_reached`.
    fn from(error: crate::model::ValidationError) -> Self {
        use crate::model::ValidationError::{Duplicate, NoAllocation, SeatLimit, TooManySeats};
        if let SeatLimit(limit) = error {
            let seats = if limit == 1 { "seat" } else { "seats" };
            let english = format!(
                "This host already serves {limit} {seats}, the most its seat limit allows."
            );
            let mut refusal = Self::new(ErrorCode::Capacity, english).said("seat_limit_reached");
            refusal.params.insert("count".into(), limit.to_string());
            return refusal;
        }
        let code = match &error {
            TooManySeats(_) | NoAllocation(_) => ErrorCode::Capacity,
            Duplicate { .. } => ErrorCode::Conflict,
            _ => ErrorCode::InvalidRequest,
        };
        Self::new(code, error.to_string())
    }
}

impl From<BackendError> for ApiError {
    fn from(error: BackendError) -> Self {
        Self {
            message: error.to_string(),
            refusal: Some(error.code),
            said: error.said,
            params: error.params,
            ..Self::new(ErrorCode::Backend, "")
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        Self::new(ErrorCode::Persistence, error.to_string())
    }
}

fn not_found(id: &SeatId) -> ApiError {
    ApiError::new(ErrorCode::NotFound, format!("seat {id} does not exist"))
}

/// The accounts' failed password checks the last run saved under `root`. A file that can't be
/// read or parsed is logged and loads as none: the supervisor starts all the same.
fn saved_attempts(root: &SecretRoot) -> Attempts {
    let mut attempts = Attempts::default();
    match root.read_current(PASSWORD_FAILURES, SAVED_BYTES) {
        Ok(None) => {}
        Ok(Some(bytes)) => match Saved::parse(&bytes) {
            Some(saved) => attempts.import(saved, Instant::now(), unix_now()),
            None => tracing::warn!("password failures file unreadable"),
        },
        Err(error) => tracing::warn!(%error, "password failures file not loaded"),
    }
    attempts
}

/// The wall clock in unix seconds.
fn unix_now() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// SHA-256 of the certificate DER in `dir`'s `file`, lowercase hex: the pin a client dials that
/// host with.
fn host_fingerprint(dir: &Path, file: &str) -> Option<String> {
    use rustls::pki_types::{pem::PemObject as _, CertificateDer};
    let der = CertificateDer::from_pem_file(dir.join(file)).ok()?;
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, der.as_ref());
    Some(hex::encode(digest.as_ref()))
}
