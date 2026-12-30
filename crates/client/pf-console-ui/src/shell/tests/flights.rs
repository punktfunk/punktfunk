//! A cover that goes with a person from one page to the next, in the console.

use super::bar::draw;
use super::home::{settle, with_titles};
use super::title::on_home;
use super::*;
use crate::screens::home::tests::gallery::{self, Pictures};

/// The frames of a flight for a look, seconds from its first one.
const LOOKS: [f64; 5] = [0.0, 0.08, 0.2, 0.4, 1.2];

fn in_flight(s: &Shell) -> usize {
    s.picture.tree().borrow().in_flight().len()
}

/// What has focus on Home or on Games.
fn on_page(s: &Shell) -> String {
    let on = match s.stack.last().unwrap() {
        Screen::Home(home) => home.peek().focused(),
        Screen::Library(games) => games.peek().focused(),
        _ => None,
    };
    on.map_or_else(String::new, |on| on.0)
}

/// Games over titles that a host tells everything of, in a grid or in the line of large covers, with the
/// first picture in focus.
fn on_games(d: &Dump, line: bool) -> (Shell, ConsoleShared) {
    let (mut s, console) = on_home(d, &[], false);
    s.settings.library_view = if line { "shelf" } else { "grid" }.into();
    s.switch_tab(Tab::Games);
    settle(&mut s, d, &mut Pictures::default());
    for _ in 0..4 {
        let on = on_page(&s);
        if !on.starts_with("steam:") {
            // The launcher is before the titles, and has no picture.
            let past = on == gallery::LAUNCHER;
            s.handle_menu(MenuEvent::Move(if past {
                MenuDir::Right
            } else {
                MenuDir::Down
            }));
            draw(&mut s, d, &mut d.surface(), 40);
        }
    }
    assert!(on_page(&s).starts_with("steam:"), "{}", on_page(&s));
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

/// The desktop and a launcher without a picture alone, on Home or in a view of Games, with focus on the
/// tile called `on`.
fn without_pictures(d: &Dump, view: &str, on: &str) -> (Shell, ConsoleShared) {
    let (mut s, console) = with_titles(d, &[]);
    let bare = gallery::games(&[]).into_iter();
    let bare = bare.filter(|g| !g.id.starts_with("steam:")).collect();
    s.library.set_games(&s.library.req(), bare);
    if view != "home" {
        s.settings.library_view = view.into();
        s.switch_tab(Tab::Games);
    }
    settle(&mut s, d, &mut Pictures::default());
    for dir in [MenuDir::Up, MenuDir::Down, MenuDir::Down, MenuDir::Down] {
        if on_page(&s).contains(on) {
            return (s, console);
        }
        s.handle_menu(MenuEvent::Move(dir));
        draw(&mut s, d, &mut d.surface(), 60);
    }
    panic!("nothing leads to {on} on {view}");
}

/// A tile with a drawn face, the desktop's or that of a launcher without a picture, goes with its page:
/// no part of it flies away from the rest. The tile on the wait has the launcher's mark from its first
/// frame to its last.
#[test]
fn a_drawn_face_stays_on_its_tile() {
    let d = Dump::probe((1280, 800), Some(1.0));
    let tiles = [
        ("home", "desktop"),
        ("home", gallery::LAUNCHER),
        ("grid", gallery::LAUNCHER),
        ("shelf", gallery::LAUNCHER),
    ];
    for ((view, tile), reduced) in tiles.into_iter().flat_map(|t| [(t, false), (t, true)]) {
        let name = format!("{tile} on {view}, reduced {reduced}");
        let (mut s, _console) = without_pictures(&d.unseen(), view, tile);
        s.settings.reduce_motion = reduced;
        s.handle_menu(MenuEvent::Confirm);
        let mut surface = d.surface();
        let mut unseen = d.unseen().surface();
        // How strong the wait is, and how much brighter the middle of its tile is than the glass there.
        let mut marks = Vec::new();
        for i in 0..100 {
            while s.take_action().is_some() {}
            match i % 4 {
                0 => draw(&mut s, &d, &mut surface, 1),
                _ => draw(&mut s, &d.unseen(), &mut unseen, 1),
            }
            assert_eq!(in_flight(&s), 0, "{name}");
            if i % 4 != 0 {
                continue;
            }
            let up = s.wait.as_ref().map(|wait| wait.up);
            if let Some((up, at)) = up.zip(s.picture.place("cover")) {
                let shot = surface.image_snapshot();
                let map = shot.peek_pixels().unwrap();
                let (x, y) = (at.center_x() as i32, at.center_y() as i32);
                let light = |x| i32::from(map.get_color((x, y)).g());
                let mark = (x - 40..x + 40).map(light).max().unwrap();
                marks.push((up, mark - light(at.left as i32 + 20)));
            }
        }
        assert!(s.takeover().is_some(), "{name}");
        assert_eq!(marks.is_empty(), tile == "desktop", "{name}");
        let whole = marks.last().map_or(0, |m| m.1);
        assert!(
            marks.is_empty() || whole > 60,
            "{name}: no mark on {marks:?}"
        );
        let there = |(up, mark): &(f64, i32)| f64::from(*mark) >= 0.5 * up * f64::from(whole);
        assert!(marks.iter().all(there), "{name}: {marks:?}");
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

/// A launch from a tile without a picture for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_drawn_faces() {
    let d = Dump::from_env((1280, 800));
    for (view, tile) in [
        ("home", "desktop"),
        ("home", gallery::LAUNCHER),
        ("shelf", gallery::LAUNCHER),
    ] {
        let (mut s, _console) = without_pictures(&d.unseen(), view, tile);
        let name = format!("{view}-{}", &tile[..7]);
        film(&mut s, &d, &name, |s| {
            s.handle_menu(MenuEvent::Confirm);
            for _ in 0..300 {
                while s.take_action().is_some() {}
                let shown = s.picture.shown().clone();
                if shown.is_some_and(|s| s.wait.is_some() || s.card.is_some()) {
                    return;
                }
                draw(s, &d.unseen(), &mut d.unseen().surface(), 1);
            }
            panic!("no wait");
        });
    }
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
