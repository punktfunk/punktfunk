//! Home rows: which rows Home shows under Continue and in what order, stored in `library_sections`.
//!
//! OK picks up the row that has focus, Up and Down carry it, and OK or Back sets it down. Left hides
//! a row and Right shows it, a held one too. A click flips the switch and picks nothing up.
//!
//! [`Customize`] is the screen's state, and [`Customize::step`] the one place it acts. [`view`] is
//! what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::screens::home::rows::name;
use crate::screens::home::small::Small;
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::library_layout::{home_rows, stored_home_rows, HomeRow};
use pf_client_core::menu_nav::MenuPulse;
use pf_l10n::console as m;

mod view;

#[derive(Default)]
pub(crate) struct Customize {
    /// The row that has focus.
    on: Option<HomeRow>,
    /// It is picked up.
    held: bool,
    /// Home as the list leaves it.
    small: Small,
}

pub(crate) enum Msg {
    /// Focus came to a row.
    On(HomeRow),
    /// The row that has focus is picked up, or set down.
    Hold,
    /// The held row goes a place up (−1) or down (1).
    Carry(isize),
    /// The row that has focus is shown or hidden.
    Set(bool),
    /// A click on a row: shown where it is hidden, and hidden where it is shown.
    Flip(HomeRow),
    /// A frame comes, at so many px a design unit.
    Frame(f64),
}

impl Customize {
    /// The row that has focus: the first one until a person moved it.
    fn at(&self, rows: &[(HomeRow, bool)]) -> usize {
        let on = rows.iter().position(|(row, _)| self.on == Some(*row));
        on.unwrap_or(0)
    }

    /// Does what `msg` asks to `rows`, with its pulse. `None` where it asks for what is so already, or
    /// for a place past an end.
    fn change(&self, rows: &mut [(HomeRow, bool)], msg: &Msg) -> Option<MenuPulse> {
        let at = self.at(rows);
        let (at, on) = match *msg {
            Msg::Carry(by) => {
                let to = at.checked_add_signed(by).filter(|to| *to < rows.len())?;
                rows.swap(at, to);
                return Some(MenuPulse::Move);
            }
            Msg::Set(on) => (at, on),
            Msg::Flip(row) => {
                let at = rows.iter().position(|(r, _)| *r == row)?;
                (at, !rows[at].1)
            }
            Msg::On(_) | Msg::Hold | Msg::Frame(_) => return None,
        };
        let row = rows.get_mut(at).filter(|r| r.1 != on)?;
        row.1 = on;
        Some(MenuPulse::Toggle(on))
    }
}

impl ScreenState for Customize {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::On(row) => {
                self.on = Some(row);
                Some(MenuPulse::Move)
            }
            Msg::Hold => {
                self.held = !self.held;
                Some(MenuPulse::Confirm)
            }
            Msg::Frame(k) => {
                self.small.frame(k, ctx);
                None
            }
            Msg::Carry(_) | Msg::Set(_) | Msg::Flip(_) => {
                let mut rows = home_rows(&ctx.settings.library_sections);
                let Some(pulse) = self.change(&mut rows, &msg) else {
                    return Some(MenuPulse::Boundary);
                };
                ctx.write(|c| {
                    let stored = &mut c.settings.library_sections;
                    *stored = stored_home_rows(stored, &rows);
                    true
                });
                Some(pulse)
            }
        }
    }

    fn title(&self) -> String {
        m::console_home_rows().into()
    }

    fn title_icon(&self) -> Option<&'static str> {
        Some("grip-vertical")
    }

    fn title_line(&self, _: &Ctx) -> Option<String> {
        Some(m::console_lib_sections_foot().into())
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

    /// The row, whether it shows, and whether it is held.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let rows = home_rows(&ctx.settings.library_sections);
        let (row, on) = rows[self.at(&rows)];
        let shows = match on {
            true => m::console_lib_section_shown_a11y(),
            false => m::console_lib_section_hidden_a11y(),
        };
        let moving = self.held.then(m::console_lib_section_moving_a11y);
        let said = [Some(name(row)), Some(shows), moving];
        Some(said.into_iter().flatten().collect::<Vec<_>>().join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{HostRow, RequestKey};
    use crate::pointer::PointerKind;
    use crate::screens::home::tests::gallery;
    use crate::testbed::Testbed;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};
    use skia_safe::Point;

    fn bed() -> Testbed<Hosted<Customize>> {
        Testbed::new(Hosted::of(Customize::default()), &[])
    }

    /// OK picks a row up, Down carries it, OK sets it down; Left hides the row. Each step lands in
    /// `library_sections`, in which the Games tab's sections keep their places.
    #[test]
    fn it_reorders_and_hides_with_the_remotes_keys() {
        let mut bed = bed();
        bed.frames(1);
        bed.pad(MenuEvent::Confirm);
        bed.go(MenuDir::Down);
        bed.pad(MenuEvent::Confirm);
        bed.go(MenuDir::Left);
        let pulse = bed.go(MenuDir::Left);
        assert!(matches!(pulse, Some(MenuPulse::Boundary)), "already hidden");
        assert_eq!(
            bed.settings.library_sections,
            "desktops,recent,recently_added,-together,favorites,not_played,play_again,collections,\
             launchers,genres,games"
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

        let row = bed.place("play_again");
        bed.point(
            Point::new(row.center_x(), row.center_y()),
            PointerKind::Press,
        );
        assert!(!bed.screen.held);
        assert!(bed.settings.library_sections.contains("-play_again"));
        bed.pad(MenuEvent::Back);
        assert!(matches!(bed.fx.nav, Some(crate::screens::Nav::Pop)));
    }

    /// Beside the list stands Home as the list leaves it, with the row in focus marked.
    #[test]
    fn home_in_small_follows_the_list() {
        let host = HostRow {
            last_used: Some(1),
            ..HostRow::fixture("aa", "Living Room PC")
        };
        let mut bed = Testbed::new(Hosted::of(Customize::default()), &[host]);
        let req = RequestKey::new("aa");
        bed.library.begin_for_test(&req);
        bed.library.set_games(&req, gallery::games(&[]));
        bed.frames(2);
        let shown = |bed: &mut Testbed<_>| {
            bed.with(|s: &mut Hosted<Customize>, ctx, _| {
                let rows = s.small.rows(s.on, ctx).into_iter();
                rows.map(|r| (r.name, r.on)).collect::<Vec<_>>()
            })
        };
        for _ in 0..3 {
            bed.go(MenuDir::Down);
        }
        let row = |on| (name(HomeRow::NotPlayed).to_owned(), on);
        assert!(shown(&mut bed).contains(&row(true)));
        bed.go(MenuDir::Left);
        let left = shown(&mut bed);
        assert!(!left.is_empty() && !left.contains(&row(true)));
        bed.go(MenuDir::Right);
        bed.go(MenuDir::Down);
        assert!(shown(&mut bed).contains(&row(false)));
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
