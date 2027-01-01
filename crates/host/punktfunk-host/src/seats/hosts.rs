//! One call to a seat host as the box passes it on, and the host's answer. [`Seats`] is the
//! seats as a door or a Windows box reaches them: [`LiveSeats`] there, a fake in a test.

use super::{Snapshot, Turn};
use std::sync::Arc;

/// Which seat host a call goes to.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Target {
    Owner,
    Seat(String),
}

/// One call to a seat host, as the door passes it on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Forwarded {
    pub method: String,
    /// Under `/api/v1/`, query included.
    pub target: String,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
    /// The device the door vouches for: the seat host answers as it would that device.
    pub device: Option<String>,
    /// The profile the door found `device` is the person of.
    pub person: Option<String>,
    /// `device` called the door from this machine: the door's loopback verdict for that call.
    pub local: bool,
    /// Hand the body over as it arrives.
    pub stream: bool,
    /// Start a stopped seat; a check that must not wake anyone passes `false`.
    pub start: bool,
}

impl Forwarded {
    /// A plain buffered `GET` of `target`, which wakes no seat.
    pub(crate) fn get(target: String) -> Forwarded {
        Forwarded {
            method: "GET".into(),
            target,
            content_type: None,
            body: Vec::new(),
            device: None,
            person: None,
            local: false,
            stream: false,
            start: false,
        }
    }
}

/// A seat host's answer, or why there is none.
pub(crate) enum Answer {
    /// No such row. Off a door every call is the host's own; on a door a device's own play
    /// with no seat stays on the door, and an owner's call is refused.
    NoSeat,
    /// The seat's session is stopped. It was asked to start.
    Starting,
    /// The seat host didn't answer.
    Down,
    Reply(u16, Option<String>, Vec<u8>),
    Stream(u16, Option<String>, axum::body::Body),
}

impl Answer {
    /// The body of a `200`, else `None`.
    pub(crate) fn ok_body(self) -> Option<Vec<u8>> {
        match self {
            Answer::Reply(200, _, body) => Some(body),
            _ => None,
        }
    }
}

/// The seats as a box reaches them. A test hands in what it wants answered.
pub(crate) trait Seats: Send + Sync {
    /// Blocking.
    fn snapshot(&self) -> Arc<Snapshot>;
    /// `call` on `target`, on a turn for that host. Blocking.
    fn call(&self, target: &Target, call: Forwarded, turn: &Turn) -> Answer;
    /// The ledger, with no seat host asked. Blocking.
    fn ledger(&self) -> Snapshot;
    /// [`Self::ledger`], shared by a burst of calls ([`super::recent_ledger`]). Blocking.
    fn recent_ledger(&self) -> Arc<Snapshot> {
        Arc::new(self.ledger())
    }
    /// One request to the seat supervisor. Blocking.
    fn ask(
        &self,
        command: pf_seats::ipc::Command,
    ) -> Result<pf_seats::ipc::CommandResult, pf_seats::ipc::ApiError>;
    /// The door's records of where it sent `fp`, oldest first, while it holds the device on each.
    fn sent_to(&self, fp: &str) -> Vec<super::sent::Sent>;
}

/// The live seats, through the supervisor and each seat host's loopback API.
pub(crate) struct LiveSeats;

/// `read`, or no seats while they are off: every Windows host has a [`LiveSeats`], and most never
/// turn seats on, so its calls must not wait on the supervisor.
fn while_on(read: fn() -> Arc<Snapshot>) -> Arc<Snapshot> {
    match super::in_play() {
        true => read(),
        false => Arc::default(),
    }
}

impl Seats for LiveSeats {
    fn snapshot(&self) -> Arc<Snapshot> {
        while_on(super::snapshot)
    }

    fn ledger(&self) -> Snapshot {
        super::ledger()
    }

    fn recent_ledger(&self) -> Arc<Snapshot> {
        while_on(super::recent_ledger)
    }

    fn ask(
        &self,
        command: pf_seats::ipc::Command,
    ) -> Result<pf_seats::ipc::CommandResult, pf_seats::ipc::ApiError> {
        super::call(command)
    }

    fn sent_to(&self, fp: &str) -> Vec<super::sent::Sent> {
        super::sent::sent_to(fp)
    }

    fn call(&self, target: &Target, call: Forwarded, turn: &Turn) -> Answer {
        let seats = super::recent_ledger();
        let row = match row(&seats, target) {
            Ok(row) => row,
            Err(answer) => return answer,
        };
        if super::wake::needs_start(&row.runtime.state) {
            if !call.start {
                return Answer::Down;
            }
            super::wake::start_seat(row.id.as_str());
            return Answer::Starting;
        }
        let limit = crate::ctl::client::RAW_BODY_LIMIT;
        super::forward_in(row, call, turn, limit).unwrap_or(Answer::Down)
    }
}

/// The row `target` names in `seats`, or the answer a call gets without one: [`Answer::Down`]
/// while the supervisor is silent, [`Answer::NoSeat`] when it lists no such row.
fn row<'a>(seats: &'a Snapshot, target: &Target) -> Result<&'a pf_seats::Seat, Answer> {
    let owner = seats.owner().map_err(|_| Answer::Down)?;
    let row = match target {
        Target::Owner => owner,
        Target::Seat(id) => seats.seat(id).map(|(s, _)| s),
    };
    row.ok_or(Answer::NoSeat)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A supervisor that didn't answer is a host that didn't, never a box without the row.
    #[test]
    fn a_silent_supervisor_is_down_and_a_missing_row_is_no_seat() {
        let seat = |owner: bool| -> pf_seats::Seat {
            serde_json::from_value(serde_json::json!({
                "id": "0123456789abcdef0123456789abcdef", "name": "Enrico", "account": "enrico",
                "display_slot": 12, "native_port": 9778, "mgmt_port": 47991, "owner": owner,
            }))
            .unwrap()
        };
        let snapshot = |on: bool, seats| Snapshot {
            on,
            seats,
            ..Default::default()
        };
        let seat_id = Target::Seat("0123456789abcdef0123456789abcdef".into());
        // On Windows seats that are off list no rows, and that is an answer.
        let silent = snapshot(false, Vec::new());
        let answer = |target| match row(&silent, target) {
            Err(Answer::Down) => !cfg!(windows),
            Err(Answer::NoSeat) => cfg!(windows),
            _ => false,
        };
        assert!(answer(&Target::Owner) && answer(&seat_id));
        let no_owner = snapshot(true, vec![seat(false)]);
        assert!(matches!(
            row(&no_owner, &Target::Owner),
            Err(Answer::NoSeat)
        ));
        assert!(row(&no_owner, &seat_id).is_ok());
        let owned = snapshot(true, vec![seat(true)]);
        assert!(matches!(row(&owned, &Target::Owner), Ok(s) if s.account == "enrico"));
    }
}
