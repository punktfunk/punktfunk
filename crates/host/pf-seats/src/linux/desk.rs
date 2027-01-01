//! A person's seat, served inside the login they have open at the desk.
//!
//! The seat's own headless session never runs beside that login. The supervisor starts
//! `punktfunk-seat-desk@<seat id>.service` in the person's own systemd manager instead: the
//! seat's host, on the seat's ports, which streams the desktop that is already there. It starts
//! only for a device that proved itself ([`crate::service`]), and [`admit`] decides from the
//! login's state whether that device gets it:
//!
//! - Locked: yes. The person left the desk.
//! - Unlocked in the foreground: only a device that the box lets take the desktop over.
//! - Behind another user's session: no.
//!
//! The host lifts the lock screen for its stream and puts it back, so the login reads as
//! unlocked meanwhile. The host's mark ([`lifted`]) says that the person left it locked.
//!
//! The unit's environment file ([`env_path`]) exists exactly while the host may run: [`up`]
//! reads it, and so does the udev helper that gives the person their controllers ([`serves`]).
//! [`follow`] ends the host once the person logged out, and clears up behind a host that ended by
//! itself. The login itself is never touched.

use super::logind::{desk_login_of, set_lock, DeskLogin, DeskState};
use super::owner_host::user_systemctl;
use super::resources::{Order, UnitChange};
use super::start::stop_unit;
use super::{accounts, err, layout, safe_open, session, silent_host};
use super::{Inner, LinuxBackend, SeatAccount};
use crate::backend::{BackendError, Opening};
use crate::model::{Ledger, RuntimeState, RuntimeStatus, Seat, SeatId};
use crate::persistence::LEDGER_FILE;
use std::io::Write as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the desktop gets to lock before its host is killed all the same. One that works needs
/// a fraction of a second.
const LOCKS: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 2_000 });

/// The user unit that serves the seat `id` inside its person's login.
pub(super) fn unit(id: &SeatId) -> String {
    format!("punktfunk-seat-desk@{id}.service")
}

/// The environment that unit reads, as the person. It is named by the seat's id, because the
/// person's own `punktfunk-host.service` reads the file that is named by their account.
pub(super) fn env_path(id: &SeatId) -> PathBuf {
    session::env_path(id.as_str())
}

/// Whether the seat `id` has a host in its person's login, or is starting one.
pub(super) fn up(id: &SeatId) -> bool {
    env_path(id).exists()
}

/// Whether `account`, which is user `uid`, has a host in their login at the desk, or one that is
/// starting. For the udev helper, which has only the disk to read: `ledger` is the folder of the
/// ledger. The person's own row names the file, and [`write_for`] made that file theirs. Only root
/// can put a file there, so no other account passes with it.
pub(super) fn serves(account: &str, uid: u32, ledger: &Path) -> bool {
    let text = std::fs::read(ledger.join(LEDGER_FILE)).ok();
    let ledger = text.and_then(|text| serde_json::from_slice::<Ledger>(&text).ok());
    ledger.is_some_and(|ledger| {
        ledger.seats.iter().any(|seat| {
            seat.kind.is_person()
                && seat.kind.uid() == Some(uid)
                && seat.account == account
                && std::fs::symlink_metadata(env_path(&seat.id))
                    .is_ok_and(|file| file.is_file() && file.uid() == uid)
        })
    })
}

/// The unit of `seat`'s host in the login of `user`. A user with no systemd manager has none.
fn shown(seat: &Seat, user: &accounts::Passwd) -> Option<session::UnitState> {
    let unit = unit(&seat.id);
    let args = [&["show", unit.as_str()], &session::SHOWN[..]].concat();
    let shown = user_systemctl(user, &args).ok()?;
    Some(session::parse_show(&shown))
}

/// Whether that host runs or is on its way.
fn live(seat: &Seat, user: &accounts::Passwd) -> bool {
    shown(seat, user).is_some_and(|unit| unit.live())
}

/// Whether that host is gone for good. Behind a killed one the unit first locks the login, and
/// then systemd starts the next.
fn over(seat: &Seat, user: &accounts::Passwd) -> bool {
    shown(seat, user).is_none_or(|unit| !unit.live() && unit.active != "deactivating")
}

/// The refusal of a person's seat while their login at the desk keeps it from the device.
fn taken(seat: &Seat) -> BackendError {
    err(
        "account_at_desk",
        format!(
            "{} is signed in at the machine. Try again once they have signed out.",
            seat.account
        ),
    )
    .said("account_at_desk")
    .param("account", &seat.account)
}

/// Whether a device gets `login`, which `user`, the person of `seat`, has open at the desk.
/// `take_over`: this box lets it have an unlocked one.
fn admit(
    seat: &Seat,
    user: &accounts::Passwd,
    login: &DeskLogin,
    take_over: bool,
) -> Result<(), BackendError> {
    let left_locked = || {
        lifted(user.uid, &seat.id).as_ref() == Some(&login.session)
            && up(&seat.id)
            && live(seat, user)
    };
    let given = match login.state {
        DeskState::Locked => true,
        DeskState::Open => take_over || left_locked(),
        DeskState::Background => false,
    };
    given.then_some(()).ok_or_else(|| taken(seat))
}

/// The session whose lock screen the seat `id`'s host lifted and has not put back. The mark lies
/// in the runtime folder of user `uid`, who may write it: it opens nothing but their own desktop,
/// to devices that proved themselves. It is read through no link and never waited on.
fn lifted(uid: u32, id: &SeatId) -> Option<String> {
    let runtime = safe_open::dir(Path::new(&format!("/run/user/{uid}"))).ok()?;
    let own = safe_open::dir_at(&runtime, &format!("punktfunk-seat-desk-{id}")).ok()??;
    let (mark, _) = safe_open::read_at(&own, pf_paths::seat::DESK_LIFTED, 64).ok()??;
    Some(String::from_utf8(mark).ok()?.trim().to_owned())
}

/// Puts back the lock screen that `seat`'s host lifted, and waits until it is up. This comes before
/// a kill of that host: the desktop turns the monitors on as soon as the host is gone, before the
/// unit has locked it. The person can write the mark, so it is only compared with the login's id.
pub(super) fn lock_lifted(seat: &Seat) {
    let left_open = || {
        let mark = lifted(seat.kind.uid()?, &seat.id)?;
        let login = desk_login_of(&seat.account).ok()??;
        (login.state == DeskState::Open && login.session == mark).then_some(login.session)
    };
    let Some(session) = left_open() else { return };
    if let Err(error) = set_lock(&session, true) {
        tracing::warn!(account = %seat.account, %error, "login at the desk not locked");
        return;
    }
    let until = Instant::now() + LOCKS;
    while left_open().is_some() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Writes `text` at `path` for `user` alone to read, `0400`. The folder is root's, and the file
/// is root's until it is whole, so no other account ever reads it.
fn write_for(user: &accounts::Passwd, path: &Path, text: &str) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let temp = path.with_extension("tmp");
    session::remove_if_present(&temp)?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(&temp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::os::unix::fs::fchown(&file, Some(user.uid), Some(user.gid))?;
    std::fs::rename(temp, path)
}

/// Ends `seat`'s host in its person's login and takes its environment away. Without one, nothing
/// runs. The unit puts back a lock screen its host had lifted.
pub(super) fn stop(seat: &Seat) -> Result<(), BackendError> {
    if !up(&seat.id) {
        return Ok(());
    }
    // Without a systemd manager of theirs the ask fails, and nothing of theirs runs.
    if let Some(user) = accounts::lookup(&seat.account)?
        && let Err(error) = user_systemctl(&user, &["stop", &unit(&seat.id)])
        && !over(seat, &user)
    {
        return Err(error);
    }
    session::remove_if_present(&env_path(&seat.id))
        .map(drop)
        .map_err(|e| err("session_files", format!("remove the desk environment: {e}")))
}

/// Ends the host in a login that is gone, and clears up behind a host that ended by itself: ten
/// minutes after its last device left, or past its restarts. Devices then prove themselves again.
/// A `loginctl` that doesn't answer ends nothing.
pub(super) fn follow(inner: &Inner, seat: &Seat) {
    let account = &seat.account;
    let why = if desk_login_of(account).is_ok_and(|login| login.is_none()) {
        "the login ended"
    } else if !accounts::lookup(account).is_ok_and(|user| user.is_some_and(|u| !over(seat, &u))) {
        "the host ended"
    } else {
        return;
    };
    tracing::info!(%account, why, "seat at the desk over");
    if let Err(error) = stop_unit(inner, seat, UnitChange::Stopped, None) {
        tracing::warn!(%account, %error, "host at the desk not ended");
    }
}

impl LinuxBackend {
    /// `seat`, a person's, served inside `login` for a device that proved itself and that
    /// [`admit`] lets have it. `asked` is the stop count the start began at.
    pub(super) fn start_in_login(
        &self,
        seat: &Seat,
        login: &DeskLogin,
        asked: u64,
        ask: Opening<'_>,
    ) -> Result<RuntimeStatus, BackendError> {
        if !ask.proved {
            return Err(taken(seat));
        }
        let user = accounts::require_person(seat)?;
        admit(seat, &user, login, ask.take_over)?;
        let started = self
            .raise_in_login(seat, &user, asked)
            .and_then(|()| self.wait_port(seat, asked, || !over(seat, &user)));
        if let Err(error) = started {
            let _ = self.stop_unit(seat);
            return Err(error);
        }
        Ok(RuntimeStatus::running())
    }

    /// The host in `user`'s login up from cold, with a fresh token, then the pad broker for it. A
    /// host that already runs keeps its token, and only a silent one is ended ([`silent_host`]).
    /// The unit locks the login again before systemd starts the next host.
    fn raise_in_login(
        &self,
        seat: &Seat,
        user: &accounts::Passwd,
        asked: u64,
    ) -> Result<(), BackendError> {
        let inner = &self.inner;
        if up(&seat.id) && live(seat, user) {
            self.end_silent_host(seat, asked, |seat| {
                silent_host::end_desk_host(seat, &unit(&seat.id))
            })?;
        } else {
            // The sync thread ends a headless session for this login too, up to 2 s later.
            if session::state(&seat.account)?.live() {
                self.stop_unit(seat)?;
            }
            if session::port_taken(seat.mgmt_port) {
                return Err(err(
                    "port_in_use",
                    format!("management port {} is already in use", seat.mgmt_port),
                ));
            }
            layout::ensure_person_dirs(&inner.state, &seat.id, user)?;
            let token = session::mint_token();
            inner.write_token(seat, &token)?;
            let (kind, browser) = (SeatAccount::Person, session::browser(&inner.box_dir));
            let text = session::render_env(seat, kind, &user.home, &inner.state, &token, &browser);
            write_for(user, &env_path(&seat.id), &text)
                .map_err(|e| err("session_files", format!("write the desk environment: {e}")))?;
            // After the environment: udev gives a lent controller only to a person it [`serves`].
            let change = UnitChange::Starting;
            inner.apply_change(seat, Some(user), change, Order::BeforeUnit, None)?;
            self.stopped_since(&seat.id, asked)?;
            let unit = unit(&seat.id);
            let _ = user_systemctl(user, &["reset-failed", &unit]);
            user_systemctl(user, &["start", &unit])?;
        }
        let change = UnitChange::Starting;
        inner.apply_change(seat, Some(user), change, Order::AfterUnit, None)?;
        Ok(())
    }

    /// Whether a device may join `seat`, a person's that runs: by [`admit`] when a host in their
    /// login serves it, always when the seat's own session does.
    pub(super) fn admits_in_login(&self, seat: &Seat, take_over: bool) -> Result<(), BackendError> {
        if !up(&seat.id) {
            return Ok(());
        }
        let user = accounts::require_person(seat)?;
        let login = desk_login_of(&seat.account)?.ok_or_else(|| taken(seat))?;
        admit(seat, &user, &login, take_over)
    }

    /// What `seat` is doing, whose own unit is in `state`: while a host in its person's login
    /// serves it, what that host is doing.
    pub(super) fn unit_or_login_status(
        &self,
        seat: &Seat,
        state: &session::UnitState,
    ) -> RuntimeStatus {
        let at_the_desk = (!state.live() && up(&seat.id)).then(|| self.status_in_login(seat));
        at_the_desk.flatten().unwrap_or_else(|| state.runtime())
    }

    /// The state of the host in the login of `seat`'s person: running once it answers on the
    /// row's port. `None` once it ended.
    fn status_in_login(&self, seat: &Seat) -> Option<RuntimeStatus> {
        if self.serving(seat) {
            return Some(RuntimeStatus::running());
        }
        let user = accounts::lookup(&seat.account).ok()??;
        (!over(seat, &user)).then(|| RuntimeStatus {
            state: RuntimeState::Starting,
            detail: Some("starting".into()),
            ..RuntimeStatus::default()
        })
    }

    /// Takes away the environment of each person's host at the desk that ended while the
    /// supervisor was down.
    pub(super) fn clear_ended_desks(&self, ledger: &Ledger) {
        for seat in ledger.seats.iter().filter(|s| up(&s.id)) {
            let user = accounts::lookup(&seat.account).ok().flatten();
            if user.is_none_or(|user| over(seat, &user))
                && let Err(error) = stop(seat)
            {
                tracing::warn!(account = %seat.account, %error, "desk environment not removed");
            }
        }
    }
}
