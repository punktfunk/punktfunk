//! Home as a person sees it: under the bar and over the legend.

use super::bar::{console, draw, home};
use super::draw as draw_once;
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

/// The layout that a person picks in Settings is the one Home has, and it holds after a restart.
#[test]
fn the_layout_of_home_is_stored() {
    use crate::screens::home::layout::Layout;
    let store = std::sync::Arc::new(crate::store::SnapshotStore::new(
        pf_client_core::trust::Settings::default(),
        Vec::new(),
    ));
    let start = || {
        let mut options = test_options();
        options.store = Some(store.clone());
        let home = vec![Screen::Home(HomeScreen::new())];
        Shell::new(
            ConsoleShared::default(),
            LibraryShared::default(),
            ConsoleBus::default(),
            options,
            home,
        )
        .unwrap()
    };
    let mut s = start();
    assert_eq!(Layout::of(&s.settings), Layout::Rows);
    s.switch_tab(Tab::Settings);
    finish_motion(&mut s);
    draw_once(&mut s);
    press_until(&mut s, MenuEvent::Move(MenuDir::Down), "Home layout", |s| {
        let said = s.focus_announcement().unwrap_or_default();
        said.starts_with("Home layout, Rows")
    });
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    assert_eq!(Layout::of(&s.settings), Layout::Picture);
    assert_eq!(
        s.focus_announcement().as_deref(),
        Some("Home layout, Picture")
    );
    assert_eq!(Layout::of(&start().settings), Layout::Picture);
}

/// Over the gallery's titles in the picture layout.
fn with_picture(d: &Dump, bare: &[usize]) -> (Shell, ConsoleShared) {
    let (mut s, console) = with_titles(d, bare);
    let extra = &mut s.settings.extra;
    extra.insert("home_layout".into(), "picture".into());
    (s, console)
}

/// The trays stand on the title's picture where the page does, and on the background elsewhere.
#[test]
fn only_a_picture_page_has_its_trays_on_the_picture() {
    let d = Dump::blind((1280, 800), None);
    for (on, (mut s, _console)) in [(1.0, with_picture(&d, &[])), (0.0, with_titles(&d, &[]))] {
        settle(&mut s, &d, &mut Pictures::default());
        assert!((s.fill.get().picture - on).abs() < 0.02, "{on}");
    }
}

fn save(s: &mut Shell, d: &Dump, name: &str) {
    let mut surface = settle(s, d, &mut Pictures::default());
    d.save(&mut surface, name);
}

/// Home's two layouts for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_home() {
    let d = Dump::from_env((1280, 800));
    save(&mut with_titles(&d, &[]).0, &d, "home-rows");
    save(&mut with_picture(&d, &[]).0, &d, "home-picture");
}

/// What else Home shows, and the list of its rows.
#[test]
#[ignore]
fn dump_home_more() {
    let d = Dump::from_env((1280, 800));
    let go = |s: &mut Shell, to: MenuDir| _ = s.handle_menu(MenuEvent::Move(to));
    let (mut s, _console) = with_titles(&d, &[]);
    settle(&mut s, &d, &mut Pictures::default());
    go(&mut s, MenuDir::Down);
    go(&mut s, MenuDir::Down);
    save(&mut s, &d, "home-rows-down");

    let (mut s, _console) = with_picture(&d, &[]);
    settle(&mut s, &d, &mut Pictures::default());
    go(&mut s, MenuDir::Down);
    save(&mut s, &d, "home-picture-down");
    let (mut s, _console) = with_picture(&d, &[0]);
    save(&mut s, &d, "home-picture-cover");
    go(&mut s, MenuDir::Left);
    save(&mut s, &d, "home-picture-desktop");

    let (mut s, console) = console(home(), 1);
    d.ground(&mut s.settings);
    let found = |mut h: HostRow| {
        (h.saved, h.paired, h.online, h.last_used) = (false, false, true, None);
        h
    };
    console.set_hosts([2, 0].map(|i| found(hosts()[i].clone())).into());
    save(&mut s, &d, "home-first");
    let mut asleep = hosts()[1].clone();
    asleep.last_used = Some(1);
    console.set_hosts(vec![asleep]);
    save(&mut s, &d, "home-asleep");

    let (mut s, _console) = with_titles(&d, &[]);
    for i in [2, 5, 7, 9, 11] {
        crate::library::toggle_favorite(&mut s.settings, "aa11", &gallery::id(i));
    }
    let rows = Screen::Customize(crate::view::Hosted::of(Default::default()));
    s.push_screen(rows);
    settle(&mut s, &d, &mut Pictures::default());
    go(&mut s, MenuDir::Down);
    save(&mut s, &d, "home-editor");
}
