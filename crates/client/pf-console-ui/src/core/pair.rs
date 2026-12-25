//! What a pairing leads to: its word to the person, and for the first one the games of the host it
//! was made with.

use super::{Effect, ToastKind};
use crate::model::HostRow;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Pair {
    #[default]
    Idle,
    /// The shelf of the host with this key opens once its row is there: the service lists the host
    /// under its new fingerprint a moment after the pairing.
    Opening(String),
}

impl Pair {
    pub(crate) fn opening(&self) -> Option<&str> {
        match self {
            Pair::Opening(key) => Some(key),
            Pair::Idle => None,
        }
    }
}

/// `asked` is that the Pair screen on top sent the request which this answers.
#[derive(Clone, Debug)]
pub(crate) enum Event {
    /// Paired with the host on row `key`, listed by this name if it is listed. `default` is that
    /// the pairing made it the host a launch goes to.
    Paired {
        key: String,
        name: Option<String>,
        asked: bool,
        default: bool,
    },
    Failed {
        why: String,
        asked: bool,
    },
    /// The rows or what shows are other ones: whether Home shows alone, and the row of the host
    /// whose shelf is to open.
    Moved {
        home: bool,
        row: Option<Box<HostRow>>,
    },
}

/// A success is said wherever the person is, and closes only the screen that asked. The first
/// pairing is where the default host comes into being, so its shelf opens: that is where the next
/// launch lands. A person who went elsewhere meanwhile is left there.
pub(crate) fn step(pair: &mut Pair, event: Event) -> Vec<Effect> {
    match event {
        Event::Paired {
            key,
            name,
            asked,
            default,
        } => {
            let said = name.map_or_else(
                || pf_l10n::console::console_pair_paired_unnamed().into(),
                |name| pf_l10n::client::pair_paired(&name),
            );
            if default {
                *pair = Pair::Opening(key);
            }
            let mut effects = vec![Effect::Toast(ToastKind::Success, said)];
            effects.extend(asked.then_some(Effect::ClosePair));
            effects
        }
        Event::Failed { why, asked } => {
            let effect = asked.then_some(Effect::PairFailed(why));
            effect.into_iter().collect()
        }
        Event::Moved { home, row } => match (std::mem::take(pair), row) {
            (Pair::Opening(_), Some(row)) if home => vec![Effect::OpenShelf(row)],
            (was, None) if home => {
                *pair = was;
                Vec::new()
            }
            _ => Vec::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_steps() {
        let paired = |name: Option<&str>, asked, default| Event::Paired {
            key: "aa11".into(),
            name: name.map(str::to_string),
            asked,
            default,
        };
        let failed = |asked| Event::Failed {
            why: "Wrong PIN".into(),
            asked,
        };
        let row = || Box::new(HostRow::fixture("aa11", "Desk"));
        let moved = |home, row| Event::Moved { home, row };
        let said = |line: &str| Effect::Toast(ToastKind::Success, line.into());
        let desk = pf_l10n::client::pair_paired("Desk");
        let unnamed = pf_l10n::console::console_pair_paired_unnamed();
        let opening = || Pair::Opening("aa11".into());
        let rows = [
            (
                "a pairing is said and closes the screen that asked",
                Pair::Idle,
                paired(Some("Desk"), true, false),
                Pair::Idle,
                vec![said(&desk), Effect::ClosePair],
            ),
            (
                "one that another screen shows over closes nothing",
                Pair::Idle,
                paired(Some("Desk"), false, false),
                Pair::Idle,
                vec![said(&desk)],
            ),
            (
                "the first one, whose host has no row yet, is to open its shelf",
                Pair::Idle,
                paired(None, true, true),
                opening(),
                vec![said(unnamed), Effect::ClosePair],
            ),
            (
                "the row is there, and the shelf opens",
                opening(),
                moved(true, Some(row())),
                Pair::Idle,
                vec![Effect::OpenShelf(row())],
            ),
            (
                "without the row it waits",
                opening(),
                moved(true, None),
                opening(),
                vec![],
            ),
            (
                "a person who went elsewhere is left there",
                opening(),
                moved(false, Some(row())),
                Pair::Idle,
                vec![],
            ),
            (
                "and is not fetched back when the row comes",
                Pair::Idle,
                moved(true, Some(row())),
                Pair::Idle,
                vec![],
            ),
            (
                "a later pairing that makes no default leaves the first one's shelf to open",
                opening(),
                paired(Some("Desk"), true, false),
                opening(),
                vec![said(&desk), Effect::ClosePair],
            ),
            (
                "the screen that asked says why it failed",
                Pair::Idle,
                failed(true),
                Pair::Idle,
                vec![Effect::PairFailed("Wrong PIN".into())],
            ),
            (
                "a failure nobody waits for is not said",
                Pair::Idle,
                failed(false),
                Pair::Idle,
                vec![],
            ),
        ];
        for (name, mut state, event, then, effects) in rows {
            let did = step(&mut state, event);
            assert_eq!(did, effects, "{name}");
            assert_eq!(state, then, "{name}");
        }
    }
}
