//! Whether a stopped seat may start, and the start itself. The wake route, a dial's seat start
//! and the door's calls to a seat host all start a seat here. A dial also has a running seat's
//! silent host restarted here ([`restart_silent`]).

use crate::profiles::{Opens, Profiles};
use pf_seats::ipc::{ApiError, Command};
use pf_seats::RuntimeState;

/// Seats with a wake thread running: a second wake for one has nothing to add.
static WAKING: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

/// A seat's place in [`WAKING`], held until the wake ends or its thread is gone.
struct Waking(String);

impl Waking {
    fn claim(id: &str) -> Option<Self> {
        let mut waking = WAKING.lock().unwrap_or_else(|e| e.into_inner());
        waking.insert(id.to_string()).then(|| Self(id.to_string()))
    }
}

impl Drop for Waking {
    fn drop(&mut self) {
        WAKING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

/// Whether a seat in `state` wants a start. A `Stopping` seat does: the supervisor runs the
/// start after the stop.
pub(crate) fn needs_start(state: &RuntimeState) -> bool {
    !matches!(state, RuntimeState::Running | RuntimeState::Starting)
}

/// Whether the door may start `seat`: one that is down, and never a person's own Linux account,
/// which starts only for its person's unlock.
fn may_start(seat: &pf_seats::Seat) -> bool {
    needs_start(&seat.runtime.state) && !seat.kind.starts_on_proof()
}

/// Starts a stopped seat in the background when [`may_start`] lets it, as the ledger has its row
/// now: a first logon takes tens of seconds, and the caller answers with the seat as it is now,
/// `starting`. No seat host is asked who plays there.
pub(crate) fn start_seat(id: &str) {
    let Ok(id) = pf_seats::SeatId::parse(id) else {
        return;
    };
    let Some(waking) = Waking::claim(id.as_str()) else {
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("seat-wake".into())
        .spawn(move || {
            let _waking = waking;
            let seats = super::ledger();
            let idle = seats.seat(id.as_str()).is_some_and(|(s, _)| may_start(s));
            if !idle || !seats.on {
                return;
            }
            super::invalidate();
            if let Err(e) = super::call(Command::Start { id: id.clone() }) {
                tracing::warn!(code = ?e.code, "seat did not start: {}", e.message);
            }
            super::start_returned(id.as_str());
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "seat wake thread did not start");
    }
}

/// How often a dial looks whether another one's restart of the same seat is over.
const TURN_POLL: std::time::Duration = std::time::Duration::from_millis(500);

/// Has the supervisor start `seat`, which runs and whose host didn't answer the door. The
/// supervisor asks that host again itself, ends one that stays silent, and answers once the next
/// one listens. Dials to one seat take turns, and one that waited asks only while the host is
/// still silent. An error means the host is silent still. The caller made sure the device may
/// start the seat. Blocking, as long as the start takes.
pub(crate) fn restart_silent(
    seats: &dyn super::hosts::Seats,
    seat: &pf_seats::Seat,
) -> Result<(), ApiError> {
    let id = seat.id.as_str();
    let mut waited = false;
    let _waking = loop {
        if let Some(waking) = Waking::claim(id) {
            break waking;
        }
        waited = true;
        std::thread::sleep(TURN_POLL);
    };
    if waited && super::occupants(seat).is_some() {
        return Ok(());
    }
    let id = seat.id.clone();
    let started = seats.ask(Command::Start { id });
    super::start_returned(seat.id.as_str());
    match started {
        Err(error) if super::occupants(seat).is_none() => Err(error),
        _ => Ok(()),
    }
}

/// A paired device wakes only a profile it opens with nothing asked ([`Profiles::opens`]): the
/// one it lands in when it names none, one that can't play yet included, and another only while
/// its live mask (expiry-aware) in `native` carries the launch grant. A dial's seat start keeps
/// the same rule.
pub(crate) fn may_wake(
    native: Option<&crate::native_pairing::NativePairing>,
    profiles: &Profiles,
    id: &str,
    fp: Option<&str>,
) -> bool {
    let Some(fp) = fp else {
        return false;
    };
    if profiles.opens(id, Some(fp)) != Opens::Yes {
        return false;
    }
    let own = profiles.pick(Some(fp), None).is_ok_and(|r| r.id == id);
    own || native
        .and_then(|n| n.effective(fp, crate::clock::unix_secs()))
        .is_some_and(|mask| mask & punktfunk_core::quic::GRANT_LAUNCH != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_seats::model::RowKind;

    #[test]
    fn a_seat_wakes_once_at_a_time_and_a_stopping_one_wakes_too() {
        let first = Waking::claim("wake-test-seat").expect("nothing is waking it");
        assert!(Waking::claim("wake-test-seat").is_none());
        assert!(Waking::claim("wake-test-other").is_some());
        drop(first);
        assert!(Waking::claim("wake-test-seat").is_some());

        for state in [
            RuntimeState::Stopped,
            RuntimeState::Stopping,
            RuntimeState::Failed,
            RuntimeState::Unknown,
        ] {
            assert!(needs_start(&state), "{state:?}");
        }
        assert!(!needs_start(&RuntimeState::Running));
        assert!(!needs_start(&RuntimeState::Starting));
    }

    /// The door starts a stopped seat, a Windows one on an existing account too, and never a
    /// person's own Linux account, whatever asks.
    #[test]
    fn the_door_never_starts_a_person_s_own_account() {
        let mut seat: pf_seats::Seat = serde_json::from_value(serde_json::json!({
            "id": "0123456789abcdef0123456789abcdef", "name": "Kid", "account": "pf_seat1",
            "display_slot": 12, "native_port": 9778, "mgmt_port": 47991,
            "runtime": { "state": RuntimeState::Stopped },
        }))
        .unwrap();
        assert!(may_start(&seat));
        seat.kind = RowKind::windows_person("S-1-5-21-1-2-3-1001".into());
        assert!(may_start(&seat));
        seat.kind = RowKind::linux_person(1500);
        assert!(!may_start(&seat));
        seat.runtime.state = RuntimeState::Running;
        assert!(!may_start(&seat));
    }
}
