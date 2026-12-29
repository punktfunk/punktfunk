//! Home as a person sees it: under the bar and over the legend.

use super::bar::{console, draw, home};
use super::*;
use crate::screens::home::tests::gallery::{self, Pictures};

/// Settled frames of `s`, whose titles have their pictures.
fn settle(s: &mut Shell, d: &Dump, pictures: &mut Pictures) -> skia_safe::Surface {
    let mut surface = d.surface();
    let library = s.library.clone();
    for _ in 0..60 {
        pictures.serve(&library);
        draw(s, d, &mut surface, 2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    surface
}

/// A console on Home over [`gallery`]'s titles.
fn with_titles(d: &Dump, bare: &[usize]) -> (Shell, ConsoleShared) {
    let (mut s, console) = console(home(), 4);
    d.ground(&mut s.settings);
    s.sync();
    s.library.set_games(&s.library.req(), gallery::games(bare));
    gallery::covers(&s.library);
    (s, console)
}

/// Titles that come while a person is on the bar leave them there, and Down goes to the one played
/// last.
#[test]
fn titles_that_come_leave_the_bar_its_focus() {
    let (mut s, _console) = console(home(), 1);
    let d = Dump::blind((1280, 800), None);
    let frames = |s: &mut Shell| draw(s, &d, &mut d.surface(), 40);
    frames(&mut s);
    s.handle_menu(MenuEvent::Move(MenuDir::Up));
    frames(&mut s);
    assert!(s.on_bar());
    s.library.set_games(&s.library.req(), gallery::games(&[]));
    frames(&mut s);
    assert!(s.on_bar());
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    frames(&mut s);
    let Some(Screen::Home(home)) = s.stack.last() else {
        panic!("Home is up");
    };
    let on = home.peek().focused().map(|on| on.0);
    assert_eq!(on, Some(format!("continue {}", gallery::id(0))));
}

/// Home's own frames for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_home() {
    let d = Dump::from_env((1280, 800));
    let mut pictures = Pictures::default();
    let mut save = |s: &mut Shell, name: &str| {
        let mut surface = settle(s, &d, &mut pictures);
        d.save(&mut surface, name);
    };
    let (mut s, _console) = with_titles(&d, &[]);
    save(&mut s, "home-rows");
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    save(&mut s, "home-rows-down");
}
