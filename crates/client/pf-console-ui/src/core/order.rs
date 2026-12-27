//! Change order, which acts on everyone's controllers at once. The pad worker runs it; a console
//! starts it by showing its screen, and the pad list says that it runs.
//!
//! A console that did not start it shows the screen when the list says it began, and sends no start
//! of its own. Whichever console's screen goes away ends it with the old order. The worker's end
//! closes the screen on every console.

use super::{Effect, Timer};
use crate::screens::players::PadAction;

/// Seconds after a console starts Change order in which the start that the pad list reports is its
/// own. The pad worker answers a start within a frame or two.
const OWN_ORDER: f64 = 1.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Order {
    /// The screen is up here, for this console's start or for another's.
    shown: bool,
    /// The worker runs it, by the pad list.
    runs: bool,
    /// This console has just started it, and the list has not said so yet.
    own: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Event {
    /// The screen came to the top of this console, or left it.
    Shown(bool),
    /// The pad list, once a frame: Change order runs. `streams` is a console over a stream, which
    /// shows nothing.
    Runs { on: bool, streams: bool },
    /// The time for this console's own start to be reported is over.
    OwnOver,
}

pub(crate) fn step(order: &mut Order, event: Event) -> Vec<Effect> {
    match event {
        Event::Shown(on) if on == order.shown => Vec::new(),
        Event::Shown(true) => {
            (order.shown, order.own) = (true, true);
            vec![
                Effect::Send(PadAction::OrderStart.command("")),
                Effect::After(Timer::OwnOrder, OWN_ORDER),
            ]
        }
        Event::Shown(false) => {
            order.shown = false;
            vec![Effect::Send(PadAction::OrderBack.command(""))]
        }
        Event::OwnOver => {
            order.own = false;
            Vec::new()
        }
        Event::Runs { on, .. } if on == order.runs => Vec::new(),
        Event::Runs { on: true, streams } => {
            order.runs = true;
            // Left at once, this console's own start is no reason to show the screen again.
            let own = std::mem::take(&mut order.own);
            if own || order.shown || streams {
                return Vec::new();
            }
            order.shown = true;
            vec![Effect::ShowOrder]
        }
        Event::Runs { on: false, .. } => {
            order.runs = false;
            order
                .shown
                .then_some(Effect::CloseOrder)
                .into_iter()
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn order(shown: bool, runs: bool, own: bool) -> Order {
        Order { shown, runs, own }
    }

    #[test]
    fn change_order_steps() {
        let send = |a: PadAction| Effect::Send(a.command(""));
        let runs = |on| Event::Runs { on, streams: false };
        let rows = [
            (
                "the screen comes: this console starts it",
                order(false, false, false),
                Event::Shown(true),
                order(true, false, true),
                vec![
                    send(PadAction::OrderStart),
                    Effect::After(Timer::OwnOrder, OWN_ORDER),
                ],
            ),
            (
                "the screen leaves: the old order stays",
                order(true, true, false),
                Event::Shown(false),
                order(false, true, false),
                vec![send(PadAction::OrderBack)],
            ),
            (
                "another console's start shows the screen",
                order(false, false, false),
                runs(true),
                order(true, true, false),
                vec![Effect::ShowOrder],
            ),
            (
                "the screen shown for another's start sends no start",
                order(true, true, false),
                Event::Shown(true),
                order(true, true, false),
                vec![],
            ),
            (
                "its own start, reported after the screen was left, shows nothing",
                order(false, false, true),
                runs(true),
                order(false, true, false),
                vec![],
            ),
            (
                "a start reported later than its own could be is another's",
                order(false, false, true),
                Event::OwnOver,
                order(false, false, false),
                vec![],
            ),
            (
                "over a stream nothing shows",
                order(false, false, false),
                Event::Runs {
                    on: true,
                    streams: true,
                },
                order(false, true, false),
                vec![],
            ),
            (
                "the worker's end closes the screen",
                order(true, true, false),
                runs(false),
                order(true, false, false),
                vec![Effect::CloseOrder],
            ),
            (
                "the worker's end with the screen gone",
                order(false, true, false),
                runs(false),
                order(false, false, false),
                vec![],
            ),
            (
                "the list says the same again",
                order(true, true, false),
                runs(true),
                order(true, true, false),
                vec![],
            ),
        ];
        for (name, mut state, event, then, effects) in rows {
            assert_eq!(step(&mut state, event), effects, "{name}");
            assert_eq!(state, then, "{name}");
        }
    }
}
