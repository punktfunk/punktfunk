//! The age filter's choices: any rating, or up to one of those that the shelf's titles offer. OK
//! takes one and goes back to the shelf.
//!
//! [`AgeFilter`] is the screen's state, and [`AgeFilter::step`] the one place it acts. [`view`] is
//! what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::library::AgeRating;
use pf_client_core::menu_nav::MenuPulse;
use std::cell::Cell;
use std::rc::Rc;

mod view;

/// The strictest rating a library shows, `None` for any. The open library's shelves and this
/// screen hold the same one, and it goes with them.
pub(crate) type AgeLimit = Rc<Cell<Option<AgeRating>>>;

pub(crate) struct AgeFilter {
    choices: Vec<Option<AgeRating>>,
    limit: AgeLimit,
}

/// OK on the choice at this place.
pub(crate) struct Pick(usize);

impl AgeFilter {
    /// Any rating, then each of `limits`. The one that is picked goes to `limit`.
    pub(crate) fn new(limits: &[AgeRating], limit: AgeLimit) -> AgeFilter {
        let limits = limits.iter().copied().map(Some);
        AgeFilter {
            choices: std::iter::once(None).chain(limits).collect(),
            limit,
        }
    }
}

impl ScreenState for AgeFilter {
    type Msg = Pick;

    fn step(&mut self, Pick(i): Pick, _: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        self.limit.set(self.choices[i]);
        fx.pop();
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        pf_l10n::client::lib_age_rating().into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_choose()),
            Hint::new(HintKey::Back, pf_l10n::common::common_cancel()),
        ]
    }
}
