//! The owner's row: the seat on the box owner's own account, which the owner's own host serves
//! while the owner sits at the machine.
//!
//! While the owner has a session at the machine ([`owner_at_desk`]), the row's headless unit stays
//! down and the owner's own `punktfunk-host` serves the row ([`LinuxBackend::owner_status`]).
//! [`user_host`] starts or restarts that host: the owner's user units stand down while the row's
//! unit runs, so `start` is what brings them back.
//!
//! [`LinuxBackend::prepare_owners`] writes the owner's files again at supervisor start: `/run` is
//! empty after a boot, and the owner's own host would otherwise start on the box's ports, in the
//! door's way. The owner's home is also where the box library comes from:
//! [`refresh_box_library`] copies it for the door's group ([`door_reader`]).

use super::resources::{Order, UnitChange};
use super::{accounts, adoptions, library_copy, logind, session, socket, trust_copy};
use super::{run, Inner, LinuxBackend};
use crate::backend::BackendError;
use crate::model::{Ledger, RuntimeState, RuntimeStatus, Seat};

/// The owner's own host, a unit of their user manager.
pub(super) const OWNER_HOST: &str = "punktfunk-host.service";

/// Runs `systemctl --user <verb>` on the owner's own `punktfunk-host`. The owner's user units
/// stand down while the row's unit runs, so `start` is what brings them back: the host, and the
/// headless KDE session when the owner enabled it. A user with no manager has no login to host,
/// and nothing runs.
pub(super) fn user_host(account: &str, verb: &str) {
    const KDE_SESSION: &str = "punktfunk-kde-session.service";
    let Ok(Some(user)) = accounts::lookup(account) else {
        return;
    };
    let systemctl = |args: &[&str]| user_systemctl(&user, args);
    let mut units = vec![verb, OWNER_HOST];
    if verb == "start" && systemctl(&["is-enabled", "--quiet", KDE_SESSION]).is_ok() {
        units.push(KDE_SESSION);
    }
    if let Err(error) = systemctl(&units) {
        tracing::debug!(%account, verb, %error, "owner's own host not reached");
    }
}

/// Runs `systemctl --user` with `args` in `user`'s own systemd manager. `setpriv` becomes the user
/// without a PAM session. A user with no manager is an error.
pub(super) fn user_systemctl(
    user: &accounts::Passwd,
    args: &[&str],
) -> Result<String, BackendError> {
    let (uid, gid) = (user.uid.to_string(), user.gid.to_string());
    let runtime = format!("XDG_RUNTIME_DIR=/run/user/{uid}");
    let mut all = vec!["--reuid", &uid, "--regid", &gid, "--init-groups"];
    all.extend(["env", &runtime, "systemctl", "--user"]);
    all.extend_from_slice(args);
    run("systemctl_failed", "setpriv", &all)
}

/// The door's group, which reads the box's library. `None` while there is no such group.
pub(super) fn door_reader(inner: &Inner) -> Option<trust_copy::Reader> {
    let gid = match inner.door_gid.get() {
        Some(gid) => *gid,
        None => {
            let gid = accounts::group_gid(socket::DOOR_GROUP).ok().flatten()?;
            *inner.door_gid.get_or_init(|| gid)
        }
    };
    Some(trust_copy::Reader::group(gid))
}

/// Copies the owner's library into the box's library copy, once the owner's row is known, and
/// the emulators the owner adopted that a made seat may run ([`adoptions::refresh`]). Returns
/// whether anything changed. The adoptions follow even when the library can't; the first failure
/// is the answer.
pub(super) fn refresh_box_library(inner: &Inner) -> Result<bool, BackendError> {
    let owner = inner
        .owner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|owner| (owner.home.clone(), owner.uid));
    let (Some((home, uid)), Some(reader)) = (owner, door_reader(inner)) else {
        return Ok(false);
    };
    let library = library_copy::refresh_box_library(&home, &inner.state, reader);
    let adopted = adoptions::refresh(&home, uid, &inner.state, reader);
    Ok(library? | adopted?)
}

/// Whether `account`, the owner's or a person's, has a session at the machine. A `loginctl` that
/// doesn't answer reads as no.
pub fn owner_at_desk(account: &str) -> bool {
    logind::desk_login_of(account).is_ok_and(|login| login.is_some())
}

impl LinuxBackend {
    pub(super) fn owner(&self) -> Option<accounts::Passwd> {
        self.inner
            .owner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Writes the owner's files again at supervisor start: `/run` is empty after a boot, and the
    /// owner's own host would otherwise start on the box's ports, in the door's way. A host
    /// already up restarts onto files that changed; at boot none is up yet. The row is tracked, as
    /// [`crate::backend::PlatformBackend::adopt`] tracks it, for as long as it exists.
    pub fn prepare_owners(&self, ledger: &Ledger) {
        for seat in ledger.seats.iter().filter(|s| s.kind.is_owner()) {
            let prepared = accounts::require_owner(&seat.account).and_then(|passwd| {
                self.inner.apply_change(
                    seat,
                    Some(&passwd),
                    UnitChange::OwnerKnown,
                    Order::BeforeUnit,
                    None,
                )
            });
            match prepared {
                Ok(true) => user_host(&seat.account, "try-restart"),
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(account = %seat.account, %error, "owner's host files not written")
                }
            }
        }
    }

    /// The owner's row as it is: the headless unit's state while it runs, else running when the
    /// owner is at the machine and their own host answers on the row's ports, else stopped. A host
    /// the owner's manager keeps without a login has no desktop to stream, so it isn't the row.
    pub(super) fn owner_status(&self, seat: &Seat, state: &session::UnitState) -> RuntimeStatus {
        if state.live() {
            if state.active == "active" && !self.is_ready(seat) {
                return RuntimeStatus {
                    state: RuntimeState::Starting,
                    detail: Some("starting".into()),
                    ..RuntimeStatus::default()
                };
            }
            return state.runtime();
        }
        if self.serving(seat) && owner_at_desk(&seat.account) {
            return RuntimeStatus::running();
        }
        state.runtime()
    }
}
