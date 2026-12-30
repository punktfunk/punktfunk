//! Every cue of the console by its name, to feel on the controller or the phone in hand: OK
//! plays the row's cue, Left and Right play it on that side.
//!
//! A developer's screen: no row or hint offers it, and the names stay English as data. Secondary on
//! About's version row opens it. [`view`] is what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::menu_nav::MenuPulse;

mod view;

#[derive(Default)]
pub(crate) struct FeelScreen;

/// OK on a row, or a step to either side of it: the row's cue plays.
pub(crate) struct Msg(usize);

impl ScreenState for FeelScreen {
    type Msg = Msg;

    fn step(&mut self, Msg(row): Msg, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        MenuPulse::ALL.get(row).copied()
    }

    fn title(&self) -> String {
        "Feel".into()
    }

    fn title_icon(&self) -> Option<&'static str> {
        Some("activity")
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_play()),
            Hint::new(HintKey::Back, pf_l10n::common::common_back()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::Nav;
    use crate::testbed::Testbed;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};

    /// OK, Left and Right each play the focused row's cue, on every row; Back leaves.
    #[test]
    fn every_row_plays_its_own_cue() {
        let mut bed = Testbed::new(Hosted::of(FeelScreen), &[]);
        bed.frames(2);
        for cue in MenuPulse::ALL {
            for ev in [
                MenuEvent::Confirm,
                MenuEvent::Move(MenuDir::Left),
                MenuEvent::Move(MenuDir::Right),
            ] {
                assert_eq!(bed.pad(ev), Some(cue), "{ev:?}");
            }
            bed.go(MenuDir::Down);
        }
        bed.pad(MenuEvent::Back);
        assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
    }
}
