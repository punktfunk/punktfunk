//! The wake of a sleeping host, from the press that sends it to the connect that waited for it.

use super::Effect;
use crate::model::{ConsoleCmd, HostRow, WakeStatus};
use crate::screens::ConnectIntent;
use pf_client_core::menu_nav::MenuPulse;

#[derive(Default)]
pub(crate) enum Wake {
    #[default]
    Down,
    /// The wake card is up.
    Up {
        card: WakeStatus,
        /// The connect that goes on once the host is awake. `None` for a wake its host's row sent
        /// alone: that one connects to the host itself, or to nothing.
        waiting: Option<Box<ConnectIntent>>,
    },
}

impl Wake {
    pub(crate) fn card(&self) -> Option<&WakeStatus> {
        match self {
            Wake::Up { card, .. } => Some(card),
            Wake::Down => None,
        }
    }

    /// The connect that waits for the host.
    pub(crate) fn intent(&self) -> Option<&ConnectIntent> {
        match self {
            Wake::Up { waiting, .. } => waiting.as_deref(),
            Wake::Down => None,
        }
    }

    fn waiting(self) -> Option<Box<ConnectIntent>> {
        match self {
            Wake::Up { waiting, .. } => waiting,
            Wake::Down => None,
        }
    }
}

pub(crate) enum Event {
    /// A `Wake` goes out. Its card is up in the same press: the first status is up to a second
    /// away, and the input the card holds back would run on until then.
    Raise(WakeStatus),
    /// The connect that has the host woken.
    Waits(Box<ConnectIntent>),
    /// What the shared slot holds of the wake now.
    Slot(Option<WakeStatus>),
    Back,
}

/// A host that is awake goes on to its connect once: the slot is cleared, and a late status for that
/// wake is dropped. A wake that worked or ran out plays that once. `hosts` are the rows a wake finds
/// its host among.
pub(crate) fn step(wake: &mut Wake, event: Event, hosts: &[HostRow]) -> Vec<Effect> {
    let ends = || vec![Effect::Send(ConsoleCmd::CancelWake), Effect::PutWake(None)];
    match (std::mem::take(wake), event) {
        (Wake::Down, Event::Waits(_) | Event::Back) | (_, Event::Slot(None)) => Vec::new(),
        (Wake::Up { .. }, Event::Back) => ends(),
        (Wake::Up { card, .. }, Event::Waits(intent)) => {
            let waiting = Some(intent);
            *wake = Wake::Up { card, waiting };
            Vec::new()
        }
        (was, Event::Raise(card)) => {
            let put = Effect::PutWake(Some(card.clone()));
            let waiting = was.waiting();
            *wake = Wake::Up { card, waiting };
            vec![put]
        }
        (was, Event::Slot(Some(w))) if w.online => {
            let own = || {
                let row = hosts.iter().find(|h| h.key == w.key)?;
                Some(Box::new(ConnectIntent::to_host(row, None)))
            };
            let connect = (w.then_connect.then(|| was.waiting().or_else(own))).flatten();
            let mut effects = vec![Effect::Cue(MenuPulse::Success)];
            effects.extend(ends());
            effects.extend(connect.map(Effect::Connect));
            effects
        }
        (was, Event::Slot(Some(card))) => {
            let gave_up = card.timed_out && !was.card().is_some_and(|w| w.timed_out);
            let waiting = was.waiting();
            *wake = Wake::Up { card, waiting };
            let cue = gave_up.then_some(Effect::Cue(MenuPulse::Fail));
            cue.into_iter().collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RequestKey;

    fn host() -> HostRow {
        HostRow::fixture("aa11", "Desk")
    }

    fn card() -> WakeStatus {
        WakeStatus {
            req: RequestKey {
                host: "aa11".into(),
                epoch: 7,
            },
            key: "aa11".into(),
            name: "Desk".into(),
            seconds: 0,
            timed_out: false,
            online: false,
            then_connect: true,
        }
    }

    fn online(then_connect: bool) -> Event {
        Event::Slot(Some(WakeStatus {
            online: true,
            then_connect,
            ..card()
        }))
    }

    /// The connect of a title on that host.
    fn title() -> Box<ConnectIntent> {
        Box::new(ConnectIntent::to_host(
            &host(),
            Some(("steam:570", "Dota 2")),
        ))
    }

    fn up(waiting: Option<Box<ConnectIntent>>) -> Wake {
        Wake::Up {
            card: card(),
            waiting,
        }
    }

    fn look(wake: &Wake) -> String {
        match wake {
            Wake::Down => "down".into(),
            Wake::Up { card, waiting } => format!("{card:?} {waiting:?}"),
        }
    }

    #[test]
    fn wake_steps() {
        let late = || WakeStatus {
            seconds: 90,
            timed_out: true,
            ..card()
        };
        let ends = || vec![Effect::Send(ConsoleCmd::CancelWake), Effect::PutWake(None)];
        let awake = |connect: Option<Box<ConnectIntent>>| {
            let mut all = vec![Effect::Cue(MenuPulse::Success)];
            all.extend(ends());
            all.extend(connect.map(Effect::Connect));
            all
        };
        let own = || Some(Box::new(ConnectIntent::to_host(&host(), None)));
        let rows = [
            (
                "the card is up in the press that wakes",
                Wake::Down,
                Event::Raise(card()),
                up(None),
                vec![Effect::PutWake(Some(card()))],
            ),
            (
                "the connect waits for the host",
                up(None),
                Event::Waits(title()),
                up(Some(title())),
                vec![],
            ),
            (
                "it waits through a retry",
                Wake::Up {
                    card: late(),
                    waiting: Some(title()),
                },
                Event::Raise(card()),
                up(Some(title())),
                vec![Effect::PutWake(Some(card()))],
            ),
            (
                "and through the host's silence, which the card shows",
                up(Some(title())),
                Event::Slot(Some(late())),
                Wake::Up {
                    card: late(),
                    waiting: Some(title()),
                },
                vec![Effect::Cue(MenuPulse::Fail)],
            ),
            (
                "the silence plays once",
                Wake::Up {
                    card: late(),
                    waiting: None,
                },
                Event::Slot(Some(late())),
                Wake::Up {
                    card: late(),
                    waiting: None,
                },
                vec![],
            ),
            (
                "the host is awake, and the connect that waited goes on",
                up(Some(title())),
                online(true),
                Wake::Down,
                awake(Some(title())),
            ),
            (
                "with none waiting the host itself is connected to",
                up(None),
                online(true),
                Wake::Down,
                awake(own()),
            ),
            (
                "a wake alone connects to nothing",
                up(None),
                online(false),
                Wake::Down,
                awake(None),
            ),
            (
                "a wake the service began shows its card",
                Wake::Down,
                Event::Slot(Some(card())),
                up(None),
                vec![],
            ),
            (
                "one it ended takes the connect along",
                up(Some(title())),
                Event::Slot(None),
                Wake::Down,
                vec![],
            ),
            (
                "Back ends the wake and drops the connect",
                up(Some(title())),
                Event::Back,
                Wake::Down,
                ends(),
            ),
            (
                "with no wake under way nothing waits",
                Wake::Down,
                Event::Waits(title()),
                Wake::Down,
                vec![],
            ),
        ];
        for (name, mut state, event, then, effects) in rows {
            let did = step(&mut state, event, &[host()]);
            assert_eq!(did, effects, "{name}");
            assert_eq!(look(&state), look(&then), "{name}");
        }
    }
}
