//! Change order (design §3.4), raised from a controller's row on Controllers: every controller presses a
//! button in turn, and the order they press in becomes the player numbers. The pad worker runs
//! it and publishes the number it waits on ([`PadInfo::waits_on`]); this screen draws that and
//! never sees a controller's first press, which the worker keeps from the menu.
//!
//! The shell starts Change order while this screen is on top, and keeps the old order when the
//! screen leaves any way but Done. Every other console side opens this screen while the ask
//! runs, and its Done and Back act on everyone. Done and Keep the old order are the legend's OK
//! and Back, and a pointer presses them there. A stream that starts ends Change order in the
//! worker, and the shell closes the screen.
//!
//! [`ChangeOrderScreen`] is what the screen does, and [`view`] is what it looks like. All it shows
//! is in the pad list.

use crate::glyphs::{Hint, HintKey};
use crate::screens::players::PadAction;
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::menu_nav::{MenuPulse, PadInfo};

mod view;

pub(crate) struct ChangeOrderScreen;

/// OK: the numbers go by the order that the controllers pressed in.
pub(crate) struct Done;

/// The number Change order waits on, as the pad list carries it. Before the worker's first answer
/// nobody has pressed, so it waits on Player 1.
fn waits_on(pads: &[PadInfo]) -> u8 {
    pads.iter().find_map(|p| p.waits_on).unwrap_or(1)
}

/// The controllers in use, in number order.
fn players(pads: &[PadInfo]) -> Vec<&PadInfo> {
    let mut out: Vec<&PadInfo> = (pads.iter())
        .filter(|p| p.held.is_none() && p.number.is_some())
        .collect();
    out.sort_by_key(|p| p.number);
    out
}

/// What a screen reader says: the number it waits on and what to do, or that everyone has one.
fn copy(pads: &[PadInfo]) -> (String, &'static str) {
    use pf_l10n::console as c;
    let waits = waits_on(pads);
    if usize::from(waits) > players(pads).len() {
        (c::console_change_order_all_in().into(), "")
    } else {
        (
            c::console_pad_player(waits),
            c::console_change_order_prompt(),
        )
    }
}

impl ScreenState for ChangeOrderScreen {
    type Msg = Done;

    /// Back leaves without this, and the shell keeps the old order.
    fn step(&mut self, _: Done, _ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        fx.cmds.push(PadAction::OrderDone.command(""));
        fx.pop();
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        pf_l10n::console::console_pad_row_change_order().into()
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_done()),
            Hint::new(HintKey::Back, pf_l10n::console::console_change_order_keep()),
        ]
    }

    fn names_every_key(&self) -> bool {
        true
    }

    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let (title, line) = copy(ctx.pads);
        Some(match line {
            "" => title,
            line => format!("{title}, {line}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::Nav;
    use crate::testbed::Testbed;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::MenuDir::{Right, Up};
    use pf_client_core::menu_nav::MenuEvent;

    fn player(name: &str, number: u8, waits_on: Option<u8>) -> PadInfo {
        PadInfo {
            name: name.into(),
            number: Some(number),
            forwarded: true,
            waits_on,
            ..Default::default()
        }
    }

    /// It names the number it waits on, Player 1 before the worker answers, and says
    /// everyone has one once each controller pressed.
    #[test]
    fn what_is_said_follows_the_wait() {
        let pads = |waits| [player("A", 1, waits), player("B", 2, waits)];
        let prompt = pf_l10n::console::console_change_order_prompt();
        assert_eq!(copy(&pads(None)).0, "Player 1");
        assert_eq!(copy(&pads(Some(2))), ("Player 2".to_string(), prompt));
        let (title, line) = copy(&pads(Some(3)));
        assert_eq!(title, pf_l10n::console::console_change_order_all_in());
        assert!(line.is_empty());
    }

    /// OK asks the worker to keep the order as pressed, then leaves, also before the first frame.
    /// Back only leaves: the shell keeps the old order. A direction moves nothing, and a press on
    /// the places does nothing.
    #[test]
    fn ok_is_done_and_back_only_leaves() {
        use crate::pointer::PointerKind;
        let run = |frames: usize, events: &[MenuEvent]| {
            let mut bed = Testbed::new(Hosted::of(ChangeOrderScreen), &[]);
            bed.pads = vec![player("A", 1, Some(1)), player("B", 2, Some(1))];
            bed.frames(frames);
            let mut pulse = None;
            for ev in events {
                pulse = bed.pad(*ev);
            }
            if frames > 0 {
                assert!(bed.point((640.0, 400.0).into(), PointerKind::Press));
            }
            (pulse, bed.fx)
        };
        for frames in [0, 1] {
            let (pulse, fx) = run(frames, &[MenuEvent::Move(Up), MenuEvent::Move(Right)]);
            assert!(fx.cmds.is_empty() && fx.nav.is_none());
            assert!(matches!(pulse, Some(MenuPulse::Boundary)));
            let (pulse, fx) = run(frames, &[MenuEvent::Confirm]);
            assert_eq!(fx.cmds, [PadAction::OrderDone.command("")]);
            assert!(matches!(fx.nav, Some(Nav::Pop)));
            assert!(matches!(pulse, Some(MenuPulse::Confirm)));
            let (_, fx) = run(frames, &[MenuEvent::Back]);
            assert!(fx.cmds.is_empty() && matches!(fx.nav, Some(Nav::Pop)));
        }
    }
}
