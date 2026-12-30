//! The Games tab follows its host: a shelf belongs to one host and to the profile that host's card
//! remembers, and the shared list holds one host's titles at a time.

use super::Effect;
use crate::model::HostRow;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Games {
    /// The shell has built no Games root yet. One that a deep link brought may be up all the same.
    #[default]
    Unbuilt,
    /// The Games root was built for the host with this key.
    Of(String),
}

impl Games {
    /// Whether a Games root that was put aside comes back as it was left. `shelf` is that its card
    /// is still `host` and the profile which that remembers; `fetched` is the host whose titles the
    /// shared list holds. A root whose titles are gone from the list would show other games.
    pub(crate) fn keeps(&self, host: &HostRow, shelf: bool, fetched: &str) -> bool {
        shelf && fetched == host.fp_hex && matches!(self, Games::Of(key) if *key == host.key)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Event {
    /// A Games root was built for the host with this key.
    Built(String),
    /// The rows or what shows are other ones. `other` is what a Games root that shows alone is to
    /// be the shelf of: its own row, which plays as another profile now, or the host in use once its
    /// own is gone. `dialing` is that a connect or a stream is up.
    Moved {
        other: Option<Box<HostRow>>,
        dialing: bool,
    },
}

/// A root goes where its host goes, or to `other`'s shelf. While a connect or a stream is up it
/// stays: the hold flies from it.
pub(crate) fn step(games: &mut Games, event: Event) -> Vec<Effect> {
    match event {
        Event::Built(key) => {
            *games = Games::Of(key);
            Vec::new()
        }
        Event::Moved { other, dialing } => {
            let other = other.filter(|_| !dialing);
            other.map(Effect::RenewShelf).into_iter().collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desk() -> Box<HostRow> {
        Box::new(HostRow::fixture("aa11", "Desk"))
    }

    fn of() -> Games {
        Games::Of("aa11".into())
    }

    #[test]
    fn games_steps() {
        let moved = |other, dialing| Event::Moved { other, dialing };
        let rows = [
            (
                "a root is known by the host it was built for",
                Games::Unbuilt,
                Event::Built("aa11".into()),
                of(),
                vec![],
            ),
            (
                "the card remembers another profile, and the root is that one's shelf",
                of(),
                moved(Some(desk()), false),
                of(),
                vec![Effect::RenewShelf(desk())],
            ),
            (
                "so is one that a link brought",
                Games::Unbuilt,
                moved(Some(desk()), false),
                Games::Unbuilt,
                vec![Effect::RenewShelf(desk())],
            ),
            (
                "under a connect it stays",
                of(),
                moved(Some(desk()), true),
                of(),
                vec![],
            ),
            (
                "a root that is its row's shelf stays",
                of(),
                moved(None, false),
                of(),
                vec![],
            ),
        ];
        for (name, mut state, event, then, effects) in rows {
            let did = step(&mut state, event);
            assert_eq!(did, effects, "{name}");
            assert_eq!(state, then, "{name}");
        }
    }

    #[test]
    fn a_root_put_aside_comes_back_only_as_its_hosts_shelf() {
        let rows = [
            ("as it was left", of(), true, "aa11", true),
            ("another profile's by now", of(), false, "aa11", false),
            ("another host's titles are there", of(), true, "bb22", false),
            (
                "built for another host",
                Games::Of("bb22".into()),
                true,
                "aa11",
                false,
            ),
            ("one a link brought", Games::Unbuilt, true, "aa11", false),
        ];
        for (name, state, shelf, fetched, keeps) in rows {
            assert_eq!(state.keeps(&desk(), shelf, fetched), keeps, "{name}");
        }
    }
}
