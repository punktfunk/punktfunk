//! A cover that goes with a person from one page to the next, in the console.

use super::bar::draw;
use super::home::settle;
use super::title::on_home;
use super::*;
use crate::screens::home::tests::gallery::Pictures;

/// The frames of a flight for a look, seconds from its first one.
const LOOKS: [f64; 5] = [0.0, 0.08, 0.2, 0.4, 1.2];

fn in_flight(s: &Shell) -> usize {
    s.picture.tree().borrow().in_flight().len()
}

/// Games over titles that a host tells everything of, in a grid or in the line of large covers, with the
/// first cover in focus.
fn on_games(d: &Dump, line: bool) -> (Shell, ConsoleShared) {
    let (mut s, console) = on_home(d, &[], false);
    s.settings.library_view = if line { "shelf" } else { "grid" }.into();
    s.switch_tab(Tab::Games);
    settle(&mut s, d, &mut Pictures::default());
    for _ in 0..4 {
        let on_cover = |s: &Shell| match s.stack.last() {
            Some(Screen::Library(games)) => {
                (games.peek().focused()).is_some_and(|on| on.0.starts_with("steam:"))
            }
            _ => false,
        };
        if !on_cover(&s) {
            s.handle_menu(MenuEvent::Move(MenuDir::Down));
            draw(&mut s, d, &mut d.surface(), 40);
        }
    }
    (s, console)
}

/// From either view of Games the cover in focus flies to the title's page, and Back flies it home. Once
/// it is there nothing is in the air.
#[test]
fn a_cover_of_games_flies_to_its_page_and_back() {
    let d = Dump::blind((1280, 800), None);
    for line in [false, true] {
        let (mut s, _console) = on_games(&d, line);
        for key in [MenuEvent::Tertiary, MenuEvent::Back] {
            s.handle_menu(key);
            draw(&mut s, &d, &mut d.surface(), 4);
            assert_eq!(in_flight(&s), 1, "in a line: {line}, {key:?}");
            settle(&mut s, &d, &mut Pictures::default());
            assert_eq!(in_flight(&s), 0, "in a line: {line}, {key:?}");
        }
    }
}

/// OK on the cover in focus, which starts its title, up to the first frame of the wait.
fn launch(s: &mut Shell, d: &Dump) {
    let waits = |s: &Shell| s.picture.shown().as_ref().is_some_and(|s| s.wait.is_some());
    s.handle_menu(MenuEvent::Confirm);
    for _ in 0..300 {
        while s.take_action().is_some() {}
        draw(s, d, &mut d.surface(), 1);
        if waits(s) {
            return;
        }
    }
    panic!("no wait");
}

/// B on the wait.
fn cancel(s: &mut Shell) {
    s.handle_menu(MenuEvent::Back);
    while s.take_action().is_some() {}
    assert!(s.takeover().is_none(), "no wait");
}

/// OK on a cover starts its title: the cover flies to the wait's picture as it flies to a title's page,
/// and back from there, on Home and on Games.
#[test]
fn a_cover_flies_to_its_wait_and_back() {
    let d = Dump::blind((1280, 800), None);
    for (name, (mut s, _console)) in [
        ("home", on_home(&d, &[], false)),
        ("grid", on_games(&d, false)),
        ("shelf", on_games(&d, true)),
    ] {
        launch(&mut s, &d);
        assert_eq!(in_flight(&s), 1, "{name}, there");
        settle(&mut s, &d, &mut Pictures::default());
        assert_eq!(in_flight(&s), 0, "{name}, there");
        cancel(&mut s);
        draw(&mut s, &d, &mut d.surface(), 1);
        assert_eq!(in_flight(&s), 1, "{name}, back");
        settle(&mut s, &d, &mut Pictures::default());
        assert_eq!(in_flight(&s), 0, "{name}, back");
    }
}

/// Writes the frames of [`LOOKS`] after `act`, each as `name` and its time.
fn film(s: &mut Shell, d: &Dump, name: &str, act: impl FnOnce(&mut Shell)) {
    let (unseen, mut drawn) = (d.unseen(), 0);
    act(s);
    for at in LOOKS {
        let to = 1 + (at * 60.0) as usize;
        draw(s, &unseen, &mut unseen.surface(), to - drawn - 1);
        let mut surface = d.surface();
        draw(s, d, &mut surface, 1);
        drawn = to;
        d.save(
            &mut surface,
            &format!("{name}-{:04}", (at * 1000.0) as usize),
        );
    }
    settle(s, &unseen, &mut Pictures::default());
}

/// Each flight of a cover for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_flights() {
    let d = Dump::from_env((1280, 800));
    for (name, line) in [("grid", false), ("line", true)] {
        let (mut s, _console) = on_games(&d.unseen(), line);
        film(&mut s, &d, &format!("{name}-page"), |s| {
            s.handle_menu(MenuEvent::Tertiary);
        });
        film(&mut s, &d, &format!("{name}-back"), |s| {
            s.handle_menu(MenuEvent::Back);
        });
        film(&mut s, &d, &format!("{name}-wait"), |s| {
            launch(s, &d.unseen())
        });
        film(&mut s, &d, &format!("{name}-waited"), cancel);
    }
    for (name, picture) in [("home", false), ("picture", true)] {
        let (mut s, _console) = on_home(&d.unseen(), &[], picture);
        film(&mut s, &d, &format!("{name}-wait"), |s| {
            launch(s, &d.unseen())
        });
        film(&mut s, &d, &format!("{name}-waited"), cancel);
    }
}
