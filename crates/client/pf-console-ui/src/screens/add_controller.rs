//! The board's "Add a controller" card: what it says before a search, while one runs and after
//! it, and the card each controller the search finds gets. Where the console cannot pair, the
//! card says where pairing is done instead. Design: `controllers-and-players.md` §3.5 and §6.
//!
//! Pure state and text: [`super::players`] shows it and sends its commands.

use crate::model::{BtAdapter, BtStep};
use crate::platform::Platform;
use crate::screens::Pairs;
use pf_client_core::menu_nav::PadInfo;

/// The search report a card waits for before it says the search ended. The heartbeat renews
/// every 2 s and the session reports within a second of it.
const FIRST_REPORT: f64 = 5.0;

/// The Add card after OK opened it, until the tab is left.
#[derive(Clone, Copy)]
pub(super) struct Adding {
    /// The adapter has been seen searching since the card opened.
    searched: bool,
    /// When the card opened, or the adapter last came to another state, on the console's clock.
    since: f64,
}

/// What an open Add card says and does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Searching,
    /// The adapter is off: OK switches it on.
    TurnOn,
    NoAdapter,
    /// The sandbox withholds Bluetooth.
    Blocked,
    /// The search ran out its time: OK searches again.
    Ended,
}

impl Adding {
    /// It opens at the time `t`, with the adapter in state `adapter`.
    pub(super) fn open(adapter: BtAdapter, t: f64) -> Adding {
        Adding {
            searched: adapter == BtAdapter::Searching,
            since: t,
        }
    }

    /// From the time `t` on the adapter is in another state, and is or was `searching`.
    pub(super) fn reported(&mut self, searching: bool, t: f64) {
        self.searched |= searching;
        self.since = t;
    }

    /// `adapter` is the state the adapter is in at the time `t`.
    pub(super) fn mode(&self, adapter: BtAdapter, t: f64) -> Mode {
        match adapter {
            BtAdapter::NoAdapter => Mode::NoAdapter,
            BtAdapter::Off => Mode::TurnOn,
            BtAdapter::Blocked => Mode::Blocked,
            BtAdapter::Searching => Mode::Searching,
            BtAdapter::On if self.searched || t - self.since >= FIRST_REPORT => Mode::Ended,
            BtAdapter::On => Mode::Searching,
        }
    }
}

/// The Add card's mark, title and line, whether it lists how to pair each family, and the
/// warning it gives before OK.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct AddCard {
    pub icon: &'static str,
    pub title: &'static str,
    pub line: &'static str,
    pub howto: bool,
    pub warn: Option<&'static str>,
}

/// `mode` is `None` while the card is closed. While another side of the window plays
/// (`others_play`), the closed card that searches here warns that a search can slow that game.
pub(super) fn add_card(mode: Option<Mode>, pairs: Pairs, others_play: bool) -> AddCard {
    use pf_l10n::console as c;
    let (icon, title, line) = match (mode, pairs) {
        (Some(Mode::Searching), _) => (
            "search",
            c::console_pad_add_searching(),
            c::console_pad_add_searching_line(),
        ),
        (Some(Mode::TurnOn), _) => (
            "power",
            c::console_pad_add_off(),
            c::console_pad_add_off_line(),
        ),
        (Some(Mode::NoAdapter), _) => (
            "triangle-alert",
            c::console_pad_add_no_adapter(),
            c::console_pad_add_no_adapter_line(),
        ),
        (Some(Mode::Blocked), _) => (
            "triangle-alert",
            c::console_pad_add_blocked(),
            c::console_pad_add_blocked_line(),
        ),
        (Some(Mode::Ended), _) => (
            "search",
            c::console_pad_add_ended(),
            c::console_pad_add_ended_line(),
        ),
        (None, _) => (
            "plus",
            c::console_pad_add_title(),
            c::console_pad_add_line(),
        ),
    };
    let warns = mode.is_none() && pairs == Pairs::Here && others_play;
    AddCard {
        icon,
        title,
        line,
        howto: mode == Some(Mode::Searching),
        warn: warns.then(c::console_pad_add_slows_others),
    }
}

/// The labels printed on a PlayStation controller's two pairing buttons. They are never
/// translated.
const PLAYSTATION_PAIR: [&str; 2] = ["PS", "Create"];

/// How to put a controller of each family into pairing mode, as the searching card lists it.
pub(super) fn howto() -> [String; 4] {
    use pf_l10n::console as c;
    let [home, create] = PLAYSTATION_PAIR;
    [
        c::console_pad_add_howto().into(),
        c::console_pad_add_howto_playstation(home, create),
        c::console_pad_add_howto_xbox().into(),
        c::console_pad_add_howto_nintendo().into(),
    ]
}

/// Where a controller is paired when this console does not pair it.
pub(super) fn where_text(pairs: Pairs, platform: Platform) -> Option<&'static str> {
    match pairs {
        Pairs::Here => None,
        Pairs::Steam => Some(pf_l10n::console::console_pad_add_where_steam()),
        Pairs::Elsewhere => Some((platform.facts().pair_where)()),
    }
}

/// The line under the row for the Add card: why a blocked search cannot run. Where pairing is
/// done is what OK on the card says, once, as a notice.
pub(super) fn add_foot(mode: Option<Mode>) -> Option<&'static str> {
    (mode == Some(Mode::Blocked)).then(pf_l10n::console::console_pad_add_blocked_detail)
}

/// A pair is under way, for any found controller: the adapter pairs one at a time.
pub(super) fn busy(pair: Option<&(String, BtStep)>) -> bool {
    matches!(pair, Some((_, BtStep::Pairing | BtStep::Connecting)))
}

/// The line on found controller `id`'s card.
pub(super) fn found_line(id: &str, pair: Option<&(String, BtStep)>) -> &'static str {
    use pf_l10n::console as c;
    match pair {
        Some((on, BtStep::Pairing)) if on == id => c::console_pad_add_pairing(),
        Some((on, BtStep::Connecting)) if on == id => c::console_pad_add_connecting(),
        Some((on, BtStep::Done)) if on == id => c::console_pad_add_paired(),
        _ => c::console_pad_add_found_line(),
    }
}

/// The number a controller takes when it comes into use: the lowest no controller holds.
pub(super) fn next_number(pads: &[PadInfo]) -> u8 {
    (1..=u8::MAX)
        .find(|n| pads.iter().all(|p| p.number != Some(*n)))
        .unwrap_or(u8::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A search that never reports ends the card's wait; one that reported and stopped ends it
    /// at once; the adapter's other states say themselves.
    #[test]
    fn the_mode_follows_the_adapter_and_whether_a_search_ran() {
        let a = Adding::open(BtAdapter::On, 10.0);
        assert_eq!(a.mode(BtAdapter::On, 10.0), Mode::Searching, "just opened");
        let waits = a.mode(BtAdapter::On, 14.0);
        assert_eq!(waits, Mode::Searching, "still waiting");
        assert_eq!(a.mode(BtAdapter::On, 15.0), Mode::Ended, "never reported");

        let mut a = Adding::open(BtAdapter::On, 10.0);
        a.reported(true, 10.5);
        assert_eq!(a.mode(BtAdapter::Searching, 10.5), Mode::Searching);
        a.reported(true, 40.0);
        let ran_out = a.mode(BtAdapter::On, 40.0);
        assert_eq!(ran_out, Mode::Ended, "the search ran out");
        let a = Adding::open(BtAdapter::Searching, 10.0);
        let ran_out = a.mode(BtAdapter::On, 10.5);
        assert_eq!(ran_out, Mode::Ended, "it ran before the card opened");

        let mut a = Adding::open(BtAdapter::On, 10.0);
        a.reported(false, 14.0);
        assert_eq!(a.mode(BtAdapter::Off, 18.0), Mode::TurnOn);
        a.reported(false, 18.0);
        assert_eq!(
            a.mode(BtAdapter::On, 20.0),
            Mode::Searching,
            "switched on a moment ago"
        );
        assert_eq!(a.mode(BtAdapter::NoAdapter, 20.0), Mode::NoAdapter);
        assert_eq!(a.mode(BtAdapter::Blocked, 20.0), Mode::Blocked);
    }

    #[test]
    fn a_found_card_says_how_far_its_own_pair_got() {
        let on = |step| Some(("a".to_string(), step));
        let said = |id, pair: Option<&(String, BtStep)>| found_line(id, pair);
        let (select, pairing) = (said("a", None), said("a", on(BtStep::Pairing).as_ref()));
        assert_ne!(select, pairing);
        assert_eq!(said("b", on(BtStep::Pairing).as_ref()), select, "another's");
        assert_eq!(said("a", on(BtStep::Failed).as_ref()), select, "a retry");
        assert!(busy(on(BtStep::Connecting).as_ref()));
        assert!(!busy(on(BtStep::Done).as_ref()) && !busy(on(BtStep::Failed).as_ref()));
    }

    /// The closed card that searches here warns while another side plays, and only then.
    #[test]
    fn the_add_card_warns_before_ok_while_another_side_plays() {
        let warn = Some(pf_l10n::console::console_pad_add_slows_others());
        #[rustfmt::skip]
        let rows = [
            ("another side plays", None, Pairs::Here, true, warn),
            ("no other side plays", None, Pairs::Here, false, None),
            ("the search runs", Some(Mode::Searching), Pairs::Here, true, None),
            ("the console does not pair", None, Pairs::Elsewhere, true, None),
            ("Steam pairs", None, Pairs::Steam, true, None),
        ];
        for (name, mode, pairs, others_play, want) in rows {
            assert_eq!(add_card(mode, pairs, others_play).warn, want, "{name}");
        }
    }

    /// The PlayStation line names its buttons by the labels on the controller, in every language.
    #[test]
    fn the_playstation_line_names_the_printed_labels() {
        for lang in ["en", "de", "es", "fr", "it", "pt-BR"] {
            let line = pf_l10n::with_language(lang, || howto()[1].clone());
            for label in PLAYSTATION_PAIR {
                assert!(line.contains(label), "{lang}: {line}");
            }
            assert!(!line.contains('{'), "{lang}: {line}");
        }
    }

    #[test]
    fn the_next_number_is_the_lowest_free() {
        let pad = |n| PadInfo {
            number: n,
            ..Default::default()
        };
        assert_eq!(next_number(&[]), 1);
        assert_eq!(next_number(&[pad(Some(1)), pad(None), pad(Some(3))]), 2);
    }
}
