//! The live pad sessions: a device's controllers on this host, and no picture.
//!
//! They are kept apart from the live sessions, whose readers each mean a stream: a seat's
//! occupants, the bitrate share, presence, the host-power busy check. A pad session is none of
//! those. What ends a session, by id, by device or all at once, and what re-points one by id,
//! reaches both lists. One counter numbers both, so an id names one session.

use super::SessionControls;
use crate::events::SessionEndReason;
use crate::lifecycle::Lifecycle;
use std::sync::{Mutex, MutexGuard};

pub(crate) struct PadSession {
    pub id: u64,
    pub life: Lifecycle,
    pub controls: SessionControls,
    /// The device, as [`super::session_client_label`] names it.
    pub client: String,
}

static LIVE: Mutex<Vec<PadSession>> = Mutex::new(Vec::new());

fn live() -> MutexGuard<'static, Vec<PadSession>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Lists `session` until the guard drops.
pub(crate) fn register(session: PadSession) -> Listed {
    let id = session.id;
    live().push(session);
    Listed(id)
}

pub(crate) struct Listed(u64);

impl Drop for Listed {
    fn drop(&mut self) {
        live().retain(|s| s.id != self.0);
    }
}

#[cfg(test)]
pub(crate) fn count() -> usize {
    live().len()
}

/// Ends the pad sessions `pick` names for `why`, and says how many.
pub(crate) fn end(why: SessionEndReason, pick: impl Fn(&PadSession) -> bool) -> usize {
    let live = live();
    let picked = live.iter().filter(|s| pick(s));
    picked.map(|s| s.life.end(why)).count()
}

/// Whether device `fp_hex` has a pad session listed.
pub(crate) fn held_by(fp_hex: &str) -> bool {
    live().iter().any(|s| super::is_client(&s.client, fp_hex))
}

pub(super) fn controls(id: u64) -> Option<SessionControls> {
    let live = live();
    live.iter().find(|s| s.id == id).map(|s| s.controls.clone())
}
