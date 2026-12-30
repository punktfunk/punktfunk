//! A cover that goes with a person from one page to the next, in the console.

use super::bar::draw;
use super::home::{settle, with_titles};
use super::title::on_home;
use super::*;
use crate::screens::home::tests::gallery::{self, Pictures};
use crate::widgets::framed::DREW;
use pf_client_core::library::ArtKind;

/// Every title of the gallery, for one where each has a cover alone.
const ALL: [usize; 18] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17];

/// The frames of a flight for a look, seconds from its first one.
const LOOKS: [f64; 8] = [0.0, 0.05, 0.1, 0.15, 0.2, 0.3, 0.4, 0.5];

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
/// first picture in focus. The `bare` ones have a cover alone.
fn on_games(d: &Dump, bare: &[usize], line: bool) -> (Shell, ConsoleShared) {
    let (mut s, console) = on_home(d, bare, false);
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

/// Opens the page of the next title in Games before focus has rested on it, so before anything of it is
/// asked for.
fn hurry(s: &mut Shell, d: &Dump) {
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    draw(s, d, &mut d.surface(), 2);
    s.library.take_picture_asks();
    s.handle_menu(MenuEvent::Tertiary);
}

/// All the way to a title's page and back each picture is drawn in its own shape: a cover never in that
/// of the wide picture, nor the other way round. So it is where Back comes in the middle.
#[test]
fn a_picture_keeps_its_shape_on_the_way() {
    let d = Dump::blind((1280, 800), None);
    for bare in [&[][..], &ALL] {
        for (name, (mut s, _console)) in [
            ("home", on_home(&d, bare, false)),
            ("picture", on_home(&d, bare, true)),
            ("grid", on_games(&d, bare, false)),
            ("line", on_games(&d, bare, true)),
        ] {
            let (open, back) = (MenuEvent::Tertiary, MenuEvent::Back);
            for (key, frames) in [(open, 60), (back, 60), (open, 6), (back, 60)] {
                s.handle_menu(key);
                let mut pictures = 0;
                for frame in 0..frames {
                    DREW.take();
                    draw(&mut s, &d, &mut d.surface(), 1);
                    let drew = DREW.take();
                    pictures += drew.len();
                    for (own, at) in drew {
                        let own = own.width as f32 / own.height as f32;
                        let off = at.width() / at.height() / own - 1.0;
                        let wide = bare.is_empty();
                        assert!(
                            off.abs() < 0.02,
                            "{name}, wide {wide}, {key:?}: {off} in frame {frame}, {at:?}"
                        );
                    }
                }
                assert!(pictures > 0);
                settle(&mut s, &d, &mut Pictures::default());
            }
        }
    }
}

/// A wide picture that is not there when the page opens is waited for on the console's own background, and
/// then it fades in. No other picture stands in for it.
#[test]
fn a_page_waits_for_its_wide_picture_without_another_one() {
    let d = Dump::probe((1280, 800), Some(1.0));
    let (mut s, _console) = on_games(&d.unseen(), &[], false);
    hurry(&mut s, &d.unseen());
    draw(&mut s, &d.unseen(), &mut d.unseen().surface(), 60);
    let mut surface = d.surface();
    let mut shot = |s: &mut Shell| {
        DREW.take();
        draw(s, &d, &mut surface, 1);
        let shot = surface.image_snapshot();
        let sky = shot.peek_pixels().unwrap().get_color((900, 120));
        (
            DREW.take().len(),
            i32::from(sky.r()) + i32::from(sky.g()) + i32::from(sky.b()),
        )
    };
    let empty = shot(&mut s);
    assert_eq!(empty.0, 0, "nothing stands in for it");
    let (mut shots, mut pictures) = (vec![empty], Pictures::default());
    while shots.iter().filter(|s| s.0 > 0).count() < 40 {
        pictures.serve(&s.library);
        shots.push(shot(&mut s));
        if shots.last().unwrap().0 == 0 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(shots.len() < 400, "it comes");
    }
    let there: Vec<_> = shots.iter().filter(|s| s.0 > 0).map(|s| s.1).collect();
    let part = |i: usize| f64::from(there[i] - empty.1) / f64::from(there[39] - empty.1);
    assert!(
        part(0) < 0.5 && part(3) > part(0) && part(30) > 0.95,
        "{there:?}"
    );
}

/// A page asks for its wide picture once, from its first frame on at the size that it draws it in, whatever
/// the way of the page itself.
#[test]
fn a_page_asks_for_its_wide_picture_once() {
    let d = Dump::blind((1280, 800), None);
    for line in [false, true] {
        let (mut s, _console) = on_games(&d, &[], line);
        hurry(&mut s, &d);
        let (mut asks, mut pictures) = (0, Pictures::default());
        for _ in 0..60 {
            draw(&mut s, &d, &mut d.surface(), 1);
            asks += (pictures.serve(&s.library).iter())
                .filter(|kind| **kind == ArtKind::Wide)
                .count();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(asks, 1);
        DREW.take();
        draw(&mut s, &d, &mut d.surface(), 1);
        let drew = DREW.take();
        let (own, _) = drew.last().expect("a picture");
        assert_eq!((own.width, own.height), (1280, 600));
    }
}

/// Once focus rests on a title, what its page shows is asked for, and the page has it in its first frame.
/// Nothing is asked for a title that focus only passes, as fast as a held direction steps.
#[test]
fn focus_that_rests_asks_for_the_pictures_of_the_page() {
    let d = Dump::blind((1280, 800), None);
    for (name, (mut s, _console)) in [
        ("home", on_home(&d, &[], false)),
        ("picture", on_home(&d, &[], true)),
        ("grid", on_games(&d, &[], false)),
        ("line", on_games(&d, &[], true)),
    ] {
        s.fake_clock = Some((1000.0, 1.0 / 60.0));
        if matches!(s.stack.last(), Some(Screen::Home(_))) {
            // The row under the first one, whose pictures the page itself shows.
            s.handle_menu(MenuEvent::Move(MenuDir::Down));
        }
        settle(&mut s, &d, &mut Pictures::default());
        let step = pf_client_core::menu_nav::MENU_REPEAT_INTERVAL.as_secs_f64();
        for _ in 0..3 {
            s.handle_menu(MenuEvent::Move(MenuDir::Right));
            draw(&mut s, &d, &mut d.surface(), (step * 60.0).ceil() as usize);
            assert_eq!(s.library.take_picture_asks(), [], "{name}, on the way");
        }
        draw(&mut s, &d, &mut d.surface(), 6);
        let on = on_page(&s);
        let asks = s.library.take_picture_asks();
        for kind in [ArtKind::Wide, ArtKind::Logo] {
            let asked = |a: &&(String, ArtKind)| on.ends_with(&a.0) && a.1 == kind;
            assert_eq!(
                asks.iter().filter(asked).count(),
                1,
                "{name}: {on}, {asks:?}"
            );
        }
        assert_eq!(asks.len(), 2, "{name}: {on}, {asks:?}");
        for (id, kind) in asks {
            let picture = gallery::answer(&id, kind);
            s.library.push_picture(&id, kind, Some(picture));
        }
        for _ in 0..20 {
            draw(&mut s, &d, &mut d.surface(), 1);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        s.handle_menu(MenuEvent::Tertiary);
        DREW.take();
        draw(&mut s, &d, &mut d.surface(), 1);
        let whole = |own: &skia_safe::ISize| (own.width, own.height) == (1280, 600);
        assert!(DREW.take().iter().any(|p| whole(&p.0)), "{name}");
        draw(&mut s, &d, &mut d.surface(), 30);
        assert_eq!(s.library.take_picture_asks(), [], "{name}, on the page");
    }
}

/// From either view of Games the cover in focus flies to its place on the page of a title that has no
/// wide picture, and Back flies it home. Once it is there nothing is in the air.
#[test]
fn a_cover_of_games_flies_to_its_page_and_back() {
    let d = Dump::blind((1280, 800), None);
    for line in [false, true] {
        let (mut s, _console) = on_games(&d, &ALL, line);
        for key in [MenuEvent::Tertiary, MenuEvent::Back] {
            s.handle_menu(key);
            draw(&mut s, &d, &mut d.surface(), 4);
            assert_eq!(in_flight(&s), 1, "in a line: {line}, {key:?}");
            settle(&mut s, &d, &mut Pictures::default());
            assert_eq!(in_flight(&s), 0, "in a line: {line}, {key:?}");
        }
        // Another tab has that cover too, but it is no page that was opened from it.
        s.switch_tab(Tab::Hosts);
        draw(&mut s, &d, &mut d.surface(), 4);
        assert_eq!(in_flight(&s), 0, "in a line: {line}, another tab");
    }
}

/// A cover flies as one thing: all of it is on its way or none, and less than half a second after the
/// press it stands. It does not run past its place by a pixel that shows.
#[test]
fn a_cover_lands_quickly_and_whole() {
    let d = Dump::blind((1280, 800), None);
    let (mut s, _console) = on_games(&d, &ALL, false);
    s.handle_menu(MenuEvent::Tertiary);
    let mut way: Vec<Rect> = Vec::new();
    for _ in 0..40 {
        DREW.take();
        draw(&mut s, &d, &mut d.surface(), 1);
        way.push(DREW.take().last().expect("the cover").1);
    }
    let sides = |r: Rect| [r.left, r.top, r.right, r.bottom];
    let last = sides(way[39]);
    let first = sides(way[0]);
    for (i, at) in way.iter().enumerate() {
        let left: Vec<f32> = (0..4)
            .map(|s| (sides(*at)[s] - last[s]) / (first[s] - last[s]))
            .collect();
        let apart = left
            .iter()
            .fold(0.0, |most: f32, l| most.max((l - left[0]).abs()));
        assert!(apart < 0.02, "one progress in frame {i}: {left:?}");
        let past = (0..4).map(|s| -left[s] * (first[s] - last[s]).abs());
        assert!(
            past.fold(0.0, f32::max) < 1.0,
            "past its place in frame {i}"
        );
        assert!(i < 27 || *at == way[39], "on its way in frame {i}");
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

/// OK on a cover starts its title: where that has no wide picture the cover flies to its place on the
/// wait, and back from there, on Home and on Games.
#[test]
fn a_cover_flies_to_its_wait_and_back() {
    let d = Dump::blind((1280, 800), None);
    for (name, (mut s, _console)) in [
        ("home", on_home(&d, &ALL, false)),
        ("grid", on_games(&d, &ALL, false)),
        ("shelf", on_games(&d, &ALL, true)),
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

/// Writes the frames of [`LOOKS`] after `act`, each as `name` and its time. The pictures that are asked
/// for come after a quarter of a second.
fn film(s: &mut Shell, d: &Dump, name: &str, act: impl FnOnce(&mut Shell)) {
    let (unseen, mut drawn) = (d.unseen(), 0);
    act(s);
    for at in LOOKS {
        if at > 0.25 {
            Pictures::default().serve(&s.library);
        }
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

/// How a title's page comes and goes for a look: with its picture there, on its way, and none to come.
/// Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_title_pages() {
    let d = Dump::from_env((1280, 800));
    let (mut s, _console) = on_games(&d.unseen(), &[], false);
    settle(&mut s, &d.unseen(), &mut Pictures::default());
    film(&mut s, &d, "1-there", |s| {
        s.handle_menu(MenuEvent::Tertiary);
    });
    film(&mut s, &d, "4-back", |s| {
        s.handle_menu(MenuEvent::Back);
    });
    film(&mut s, &d, "2-on-its-way", |s| hurry(s, &d.unseen()));
    let (mut s, _console) = on_games(&d.unseen(), &ALL, false);
    settle(&mut s, &d.unseen(), &mut Pictures::default());
    film(&mut s, &d, "3-cover", |s| {
        s.handle_menu(MenuEvent::Tertiary);
    });
}

/// Each flight of a cover for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_flights() {
    let d = Dump::from_env((1280, 800));
    for (name, line) in [("grid", false), ("line", true)] {
        let (mut s, _console) = on_games(&d.unseen(), &[], line);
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
