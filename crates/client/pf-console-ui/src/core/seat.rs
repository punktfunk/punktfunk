//! The seat of the profile a connect plays as: dial it now, or have the host bring its desktop up
//! first and wait. There is no limit to that wait: Back is the way out.

use super::connect::Connect;
use super::{Effect, Timer};
use crate::model::{ConsoleCmd, ProfilesAnswer, SeatWake};
use crate::screens::{ConnectIntent, Seated};
use pf_client_core::profiles::{self, seat_gate, ListedProfile, SeatGate};
use pf_client_core::unlock::{self, Gate};

/// [`pf_client_core::profiles::SEAT_POLL`] in the shell's seconds.
pub(crate) const SEAT_POLL: f64 = profiles::SEAT_POLL.as_secs_f64();

/// A connect waiting for its profile's seat to come up.
#[derive(Clone, Debug)]
pub(crate) struct SeatWait {
    pub(crate) intent: ConnectIntent,
    pub(crate) mgmt: u16,
    /// The profile's id and name, for the poll and the title.
    pub(crate) id: String,
    pub(crate) name: String,
    /// The progress line the host last gave.
    pub(crate) detail: Option<String>,
    /// Takeover fade-in, 0 → 1.
    pub(crate) appear: f64,
}

#[derive(Clone, Debug)]
pub(crate) enum Event {
    /// The connect knows who plays. `field_up` is how far a takeover's field is up already.
    Picked {
        intent: Box<ConnectIntent>,
        field_up: f64,
    },
    /// What came of the wake of profile `id`'s seat on host `fp`: it did not start it.
    Woken {
        fp: String,
        id: String,
        answer: SeatWake,
    },
    /// The waited host's list of profiles.
    Listed(ProfilesAnswer),
    /// The list is due to be read again.
    PollDue,
}

/// A profile somebody else uses is asked about before anything is woken or dialed
/// ([`profiles::takeover`]). Then the seat decides: dial, wake a stopped one, or wait for a starting one. `ready` or `occupied`
/// dials. An unavailable seat, a wake that did not start it, or a list without the profile says why
/// and stops; the card's pick stays. A failed read waits for the next. `prompts` is a console that
/// asks for a locked profile's password before the dial.
pub(crate) fn step(connect: &mut Connect, event: Event, prompts: bool) -> Vec<Effect> {
    let event = match event {
        Event::Picked { intent, field_up } => return picked(connect, *intent, field_up, prompts),
        event => event,
    };
    let Connect::SeatWait(w) = connect else {
        return Vec::new();
    };
    let ends = match event {
        Event::Picked { .. } => return Vec::new(),
        Event::PollDue => {
            return vec![
                Effect::Send(ConsoleCmd::FetchProfiles {
                    addr: w.intent.addr.clone(),
                    mgmt: w.mgmt,
                    fp_hex: w.intent.fp_hex.clone(),
                }),
                Effect::After(Timer::SeatPoll, SEAT_POLL),
            ]
        }
        Event::Woken { fp, id, .. } if fp != w.intent.fp_hex || id != w.id => return Vec::new(),
        Event::Woken { answer, .. } => Effect::error(match answer {
            SeatWake::Refused => pf_l10n::host::apierr_device_not_allowed_to_wake_seat().into(),
            SeatWake::Failed(why) => pf_l10n::client::profile_wake_failed(&w.name, why),
        }),
        Event::Listed(ProfilesAnswer::Failed(_)) => return Vec::new(),
        Event::Listed(answer) => {
            let row = match &answer {
                ProfilesAnswer::Listed(rows) => rows.iter().find(|p| p.id == w.id),
                _ => None,
            };
            match row.map(|row| (row, seat_gate(row))) {
                None => Effect::error(pf_l10n::client::profile_gone(&w.name)),
                Some((row, SeatGate::Dial)) => dial(w.intent.clone(), row, prompts),
                Some((_, SeatGate::Refuse(line))) => Effect::error(line),
                Some((_, SeatGate::Wait { detail })) => {
                    w.detail = detail;
                    return Vec::new();
                }
                Some((_, SeatGate::Wake)) => return Vec::new(),
            }
        }
    };
    *connect = Connect::Idle;
    vec![ends]
}

fn picked(
    connect: &mut Connect,
    mut intent: ConnectIntent,
    field_up: f64,
    prompts: bool,
) -> Vec<Effect> {
    let asks = !intent.take_over && !intent.local;
    let question = intent.seat.as_ref().filter(|_| asks);
    if let Some(body) = question.and_then(|s| profiles::takeover(&s.row).ask) {
        // The intent keeps its seat, which the yes comes back with.
        return vec![Effect::AskTakeOver(Box::new(intent), body)];
    }
    let Some(Seated { row, mgmt }) = intent.seat.take() else {
        return vec![Effect::Dial(Box::new(intent))];
    };
    let fp_hex = intent.fp_hex.clone();
    let (wake, detail) = match seat_gate(&row) {
        SeatGate::Dial => return vec![dial(intent, &row, prompts)],
        SeatGate::Refuse(line) => return vec![Effect::error(line)],
        SeatGate::Wake => {
            let wake = ConsoleCmd::WakeProfile {
                addr: intent.addr.clone(),
                mgmt,
                fp_hex: fp_hex.clone(),
                id: row.id.clone(),
            };
            (Some(wake), None)
        }
        SeatGate::Wait { detail } => (None, detail),
    };
    *connect = Connect::SeatWait(SeatWait {
        intent,
        mgmt,
        id: row.id,
        name: row.display_name,
        detail,
        appear: field_up,
    });
    let wake = wake.into_iter();
    // An answer left from an earlier ask is not this wait's.
    wake.flat_map(|cmd| [Effect::DropSeatWake, Effect::Send(cmd)])
        .chain([
            Effect::DropProfiles(fp_hex),
            Effect::After(Timer::SeatPoll, SEAT_POLL),
        ])
        .collect()
}

/// Dial `intent`, whose profile is `row` as the host listed it: first the prompt, where the profile
/// needs one and this console carries it. The console holds no device key.
fn dial(intent: ConnectIntent, row: &ListedProfile, prompts: bool) -> Effect {
    match prompts.then(|| unlock::before_dial(row.unlock, false)) {
        Some(Gate::Prompt { error }) => Effect::Prompt(Box::new(intent), error),
        Some(Gate::Dial | Gate::Key) | None => Effect::Dial(Box::new(intent)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::HostRow;
    use pf_client_core::profiles::{Seat, SeatState, UnlockNeed};

    fn intent() -> ConnectIntent {
        let row = HostRow {
            addr: "10.0.0.1".into(),
            fp_hex: "aa11".into(),
            ..HostRow::fixture("aa11", "Desk")
        };
        ConnectIntent {
            ask: None,
            ..ConnectIntent::to_host(&row, None)
        }
    }

    fn row(id: &str, state: SeatState) -> ListedProfile {
        ListedProfile {
            id: id.into(),
            display_name: "Kid".into(),
            seat: Some(Seat {
                state,
                ..Seat::default()
            }),
            ..ListedProfile::default()
        }
    }

    fn locked() -> ListedProfile {
        ListedProfile {
            unlock: UnlockNeed::Password,
            ..row("kid", SeatState::Ready)
        }
    }

    fn picked(row: Option<ListedProfile>) -> Event {
        let seat = row.map(|row| Seated { row, mgmt: 47990 });
        let intent = Box::new(ConnectIntent { seat, ..intent() });
        Event::Picked {
            intent,
            field_up: 0.5,
        }
    }

    fn listed(rows: &[ListedProfile]) -> Event {
        Event::Listed(ProfilesAnswer::Listed(rows.to_vec()))
    }

    fn woken(id: &str, answer: SeatWake) -> Event {
        Event::Woken {
            fp: "aa11".into(),
            id: id.into(),
            answer,
        }
    }

    fn waits(detail: Option<&str>) -> Connect {
        Connect::SeatWait(SeatWait {
            intent: intent(),
            mgmt: 47990,
            id: "kid".into(),
            name: "Kid".into(),
            detail: detail.map(str::to_string),
            appear: 0.5,
        })
    }

    /// Nothing is woken or dialed under the question, and a yes is not asked twice.
    #[test]
    fn a_profile_in_use_is_asked_about_first() {
        use pf_client_core::profiles::InUse;
        let mut used = row("kid", SeatState::Stopped);
        used.seat.as_mut().unwrap().in_use = Some(Box::new(InUse {
            by: Some("device".into()),
            last_used_s: None,
            may_take: Some(true),
        }));
        for yes in [false, true] {
            let mut connect = Connect::Idle;
            let mut event = picked(Some(used.clone()));
            if let Event::Picked { intent, .. } = &mut event {
                intent.take_over = yes;
            }
            let effects = step(&mut connect, event, true);
            let asked = matches!(
                &effects[..],
                [Effect::AskTakeOver(intent, _)] if intent.seat.is_some()
            );
            assert_eq!(asked, !yes, "{effects:?}");
            assert_eq!(matches!(connect, Connect::SeatWait(_)), yes);
        }
    }

    #[test]
    fn seat_steps() {
        let fetch = ConsoleCmd::FetchProfiles {
            addr: "10.0.0.1".into(),
            mgmt: 47990,
            fp_hex: "aa11".into(),
        };
        let wake = ConsoleCmd::WakeProfile {
            addr: "10.0.0.1".into(),
            mgmt: 47990,
            fp_hex: "aa11".into(),
            id: "kid".into(),
        };
        let poll = || Effect::After(Timer::SeatPoll, SEAT_POLL);
        let dials = || vec![Effect::Dial(Box::new(intent()))];
        let error = |line: String| vec![Effect::error(line)];
        let SeatGate::Refuse(refusal) = seat_gate(&row("kid", SeatState::Unavailable)) else {
            panic!("an unavailable seat refuses");
        };
        let mut starting = row("kid", SeatState::Starting);
        starting.seat.as_mut().unwrap().detail = Some("Starting the desktop".into());
        let rows = [
            (
                "a connect with no profile picked dials",
                Connect::Idle,
                picked(None),
                true,
                Connect::Idle,
                dials(),
            ),
            (
                "a seat that is ready dials",
                Connect::Idle,
                picked(Some(row("kid", SeatState::Ready))),
                true,
                Connect::Idle,
                dials(),
            ),
            (
                "a locked profile is asked for its password first",
                Connect::Idle,
                picked(Some(locked())),
                true,
                Connect::Idle,
                vec![Effect::Prompt(Box::new(intent()), None)],
            ),
            (
                "a console that asks for no password dials a locked profile as it stands",
                Connect::Idle,
                picked(Some(locked())),
                false,
                Connect::Idle,
                dials(),
            ),
            (
                "an unavailable seat says why",
                Connect::Idle,
                picked(Some(row("kid", SeatState::Unavailable))),
                true,
                Connect::Idle,
                error(refusal.clone()),
            ),
            (
                "a stopped seat is woken, with no answer left from before",
                Connect::Idle,
                picked(Some(row("kid", SeatState::Stopped))),
                true,
                waits(None),
                vec![
                    Effect::DropSeatWake,
                    Effect::Send(wake),
                    Effect::DropProfiles("aa11".into()),
                    poll(),
                ],
            ),
            (
                "a seat that comes up by itself is waited for",
                Connect::Idle,
                picked(Some(row("kid", SeatState::Starting))),
                true,
                waits(None),
                vec![Effect::DropProfiles("aa11".into()), poll()],
            ),
            (
                "the list is read again, and again after that",
                waits(None),
                Event::PollDue,
                true,
                waits(None),
                vec![Effect::Send(fetch), poll()],
            ),
            (
                "the seat is up",
                waits(None),
                listed(&[row("own", SeatState::Ready), row("kid", SeatState::Ready)]),
                true,
                Connect::Idle,
                dials(),
            ),
            (
                "the seat of a locked profile is up",
                waits(None),
                listed(&[locked()]),
                true,
                Connect::Idle,
                vec![Effect::Prompt(Box::new(intent()), None)],
            ),
            (
                "the seat still comes up, and says how far it is",
                waits(None),
                listed(&[starting]),
                true,
                waits(Some("Starting the desktop")),
                vec![],
            ),
            (
                "a seat that still reads as stopped is waited for",
                waits(Some("Starting the desktop")),
                listed(&[row("kid", SeatState::Stopped)]),
                true,
                waits(Some("Starting the desktop")),
                vec![],
            ),
            (
                "a seat that became unavailable ends the wait",
                waits(None),
                listed(&[row("kid", SeatState::Unavailable)]),
                true,
                Connect::Idle,
                error(refusal),
            ),
            (
                "a profile the host lists no more ends the wait",
                waits(None),
                listed(&[row("own", SeatState::Ready)]),
                true,
                Connect::Idle,
                error(pf_l10n::client::profile_gone("Kid")),
            ),
            (
                "so does a host with no profiles",
                waits(None),
                Event::Listed(ProfilesAnswer::NoProfiles),
                true,
                Connect::Idle,
                error(pf_l10n::client::profile_gone("Kid")),
            ),
            (
                "a failed read waits for the next",
                waits(None),
                Event::Listed(ProfilesAnswer::Failed("busy".into())),
                true,
                waits(None),
                vec![],
            ),
            (
                "a host that lets this device wake no seat ends the wait",
                waits(None),
                woken("kid", SeatWake::Refused),
                true,
                Connect::Idle,
                error(pf_l10n::host::apierr_device_not_allowed_to_wake_seat().into()),
            ),
            (
                "a wake that failed ends the wait",
                waits(None),
                woken("kid", SeatWake::Failed("busy".into())),
                true,
                Connect::Idle,
                error(pf_l10n::client::profile_wake_failed("Kid", "busy")),
            ),
            (
                "another profile's wake does not",
                waits(None),
                woken("own", SeatWake::Refused),
                true,
                waits(None),
                vec![],
            ),
            (
                "with no wait a poll that comes due asks nothing",
                Connect::Idle,
                Event::PollDue,
                true,
                Connect::Idle,
                vec![],
            ),
        ];
        let wait = |c: &Connect| c.seat_wait().map(|w| format!("{w:?}"));
        for (name, mut state, event, prompts, then, effects) in rows {
            let did = step(&mut state, event, prompts);
            assert_eq!(did, effects, "{name}");
            assert_eq!(wait(&state), wait(&then), "{name}");
        }
    }
}
