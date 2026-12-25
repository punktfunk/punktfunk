//! Every cue of the console by its name, to feel on the controller or the phone in hand: OK
//! plays the row's cue, Left and Right play it on that side. A developer's screen: no row or
//! hint offers it, and the names stay English as data. Secondary on About's version row opens it.

use crate::glyphs::{Hint, HintKey};
use crate::pointer::Pointer;
use crate::screens::{Ctx, Outbox, ScreenView};
use crate::theme::Fonts;
use crate::widgets::{ListMsg, MenuList, RowSpec};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use skia_safe::{Canvas, Rect};

pub(crate) struct FeelScreen {
    list: MenuList,
}

impl FeelScreen {
    pub(crate) fn new() -> FeelScreen {
        FeelScreen {
            list: MenuList::new(),
        }
    }

    /// The focused row's cue for a press or a step on it, else the list's own.
    fn played(&self, (msg, pulse): (ListMsg, Option<MenuPulse>)) -> Option<MenuPulse> {
        match msg {
            ListMsg::None => pulse,
            ListMsg::Activate | ListMsg::Adjust(_) => MenuPulse::ALL.get(self.list.cursor).copied(),
        }
    }
}

impl ScreenView for FeelScreen {
    fn title(&self) -> String {
        "Feel".into()
    }

    fn menu(&mut self, ev: MenuEvent, _ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if ev == MenuEvent::Back {
            fx.pop();
            return None;
        }
        let event = self.list.menu(ev, MenuPulse::ALL.len());
        self.played(event)
    }

    fn pointer(&mut self, p: Pointer, _ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let Some(event) = self.list.taken(p, MenuPulse::ALL.len()) else {
            return false;
        };
        fx.cue = self.played(event);
        true
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_play()),
            Hint::new(HintKey::Back, pf_l10n::common::common_back()),
        ]
    }

    fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        let rows = MenuPulse::ALL.map(|cue| match cue {
            MenuPulse::Adjust(at) => {
                RowSpec::slider(cue.name(), at.to_string(), f32::from(at) / 100.0)
            }
            _ => RowSpec::action(cue.name(), true),
        });
        self.list
            .render(canvas, ctx.ui, rect, &rows, fonts, k, dt, true);
    }

    fn list(&self) -> Option<&MenuList> {
        Some(&self.list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::LibraryShared;
    use pf_client_core::menu_nav::MenuDir;
    use pf_client_core::trust::Settings;

    /// OK, Left and Right each play the focused row's cue, on every row; Back leaves.
    #[test]
    fn every_row_plays_its_own_cue() {
        let (mut settings, library) = (Settings::default(), LibraryShared::default());
        let mut ctx = Ctx::test(&mut settings, &library);
        let (mut s, mut fx) = (FeelScreen::new(), Outbox::default());
        for cue in MenuPulse::ALL {
            for ev in [
                MenuEvent::Confirm,
                MenuEvent::Move(MenuDir::Left),
                MenuEvent::Move(MenuDir::Right),
            ] {
                assert_eq!(s.menu(ev, &mut ctx, &mut fx), Some(cue), "{ev:?}");
            }
            s.menu(MenuEvent::Move(MenuDir::Down), &mut ctx, &mut fx);
        }
        s.menu(MenuEvent::Back, &mut ctx, &mut fx);
        assert!(matches!(fx.nav, Some(crate::screens::Nav::Pop)));
    }
}
