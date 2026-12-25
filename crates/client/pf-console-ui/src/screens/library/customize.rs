//! Customize: which sections the Games tab shows and in what order, stored as `library_sections`.
//!
//! OK picks up the row that has focus, Up and Down carry it, and OK or Back sets it down. Left hides
//! a section and Right shows it, a held one too. A click flips the switch and picks nothing up.
//!
//! [`Customize`] is the screen's state, and [`Customize::step`] the one place it acts. [`view`] is
//! what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::library::{sections, stored_sections, Section};
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::menu_nav::MenuPulse;
use pf_l10n::console as m;

mod view;

#[derive(Default)]
pub(crate) struct Customize {
    /// The section whose row has focus.
    on: Option<Section>,
    /// That row is picked up.
    held: bool,
}

pub(crate) enum Msg {
    /// Focus came to a row.
    On(usize),
    /// The row that has focus is picked up, or set down.
    Hold,
    /// The held row goes a place up (−1) or down (1).
    Carry(isize),
    /// A row's section is shown or hidden.
    Set(usize, bool),
    /// A click on a row: shown where it is hidden, and hidden where it is shown.
    Flip(usize),
}

impl Customize {
    fn place(&self, rows: &[(Section, bool)]) -> Option<usize> {
        rows.iter().position(|(s, _)| self.on == Some(*s))
    }

    /// Does what `msg` asks to `rows`, with its pulse. `None` where it asks for what is so already, or
    /// for a place past an end.
    fn change(&self, rows: &mut [(Section, bool)], msg: &Msg) -> Option<MenuPulse> {
        match *msg {
            Msg::Carry(by) => {
                let from = self.place(rows)?;
                let to = from.checked_add_signed(by).filter(|to| *to < rows.len())?;
                rows.swap(from, to);
            }
            Msg::Set(i, on) => {
                let row = rows.get_mut(i).filter(|r| r.1 != on)?;
                row.1 = on;
                return Some(MenuPulse::Toggle(on));
            }
            Msg::Flip(i) => {
                let row = rows.get_mut(i)?;
                row.1 = !row.1;
                return Some(MenuPulse::Toggle(row.1));
            }
            Msg::On(_) | Msg::Hold => {}
        }
        Some(MenuPulse::Move)
    }
}

impl ScreenState for Customize {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        let mut rows = sections(&ctx.settings.library_sections);
        match msg {
            Msg::On(i) => {
                self.on = rows.get(i).map(|(s, _)| *s);
                Some(MenuPulse::Move)
            }
            Msg::Hold => {
                self.held = !self.held;
                Some(MenuPulse::Confirm)
            }
            _ => {
                let Some(pulse) = self.change(&mut rows, &msg) else {
                    return Some(MenuPulse::Boundary);
                };
                ctx.write(|c| {
                    c.settings.library_sections = stored_sections(&rows);
                    true
                });
                Some(pulse)
            }
        }
    }

    fn title(&self) -> String {
        pf_l10n::client::player_library_sections().into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        if self.held {
            let down = |key| Hint::new(key, m::console_lib_sections_set_down());
            return [HintKey::Confirm, HintKey::Back].map(down).into();
        }
        vec![
            Hint::new(HintKey::Confirm, m::console_lib_sections_move()),
            Hint::new(HintKey::Adjust, m::console_lib_sections_toggle()),
            Hint::new(HintKey::Back, pf_l10n::common::common_done()),
        ]
    }

    /// The section, whether it shows, and whether it is held.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let rows = sections(&ctx.settings.library_sections);
        let (section, on) = rows[self.place(&rows)?];
        let shows = match on {
            true => m::console_lib_section_shown_a11y(),
            false => m::console_lib_section_hidden_a11y(),
        };
        let moving = self.held.then(m::console_lib_section_moving_a11y);
        let said = [Some(section.label()), Some(shows), moving];
        Some(said.into_iter().flatten().collect::<Vec<_>>().join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pointer::PointerKind;
    use crate::testbed::Testbed;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};
    use skia_safe::Point;

    fn bed() -> Testbed<Hosted<Customize>> {
        Testbed::new(Hosted::of(Customize::default()), &[])
    }

    /// OK picks a row up, Down carries it, OK sets it down; Left hides the section.
    /// Each step lands in `library_sections` in the Mac's format.
    #[test]
    fn it_reorders_and_hides_with_the_remotes_keys() {
        let mut bed = bed();
        bed.pad(MenuEvent::Confirm);
        bed.go(MenuDir::Down);
        bed.pad(MenuEvent::Confirm);
        bed.go(MenuDir::Left);
        let pulse = bed.go(MenuDir::Left);
        assert!(matches!(pulse, Some(MenuPulse::Boundary)), "already hidden");
        assert_eq!(
            bed.settings.library_sections,
            "recent,-desktops,favorites,launchers,collections,games"
        );
    }

    /// Back sets a held row down and leaves the screen only after that. A click flips the switch
    /// where OK would pick the row up.
    #[test]
    fn back_sets_down_and_a_click_flips() {
        let mut bed = bed();
        bed.frames(1);
        bed.pad(MenuEvent::Confirm);
        assert!(bed.screen.held);
        bed.pad(MenuEvent::Back);
        assert!(!bed.screen.held && bed.fx.nav.is_none());

        let row = bed.place("recent");
        bed.point(
            Point::new(row.center_x(), row.center_y()),
            PointerKind::Press,
        );
        assert!(!bed.screen.held);
        assert!(bed.settings.library_sections.contains("-recent"));
        bed.pad(MenuEvent::Back);
        assert!(matches!(bed.fx.nav, Some(crate::screens::Nav::Pop)));
    }

    #[test]
    fn a_row_is_carried_by_the_rules() {
        let held = || {
            let mut bed = bed();
            bed.settle();
            bed.pad(MenuEvent::Confirm);
            bed
        };
        let carries: [fn(&mut Testbed<_>); 3] = [
            |bed| _ = bed.go(MenuDir::Down),
            |bed| _ = bed.go(MenuDir::Left),
            |bed| _ = bed.go(MenuDir::Up),
        ];
        Testbed::walk(held, 200, &carries);
    }
}
