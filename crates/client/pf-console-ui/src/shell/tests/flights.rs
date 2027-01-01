//! A cover that goes with a person from one page to the next, in the console.

use super::bar::draw;
use super::home::{settle, with_titles};
use super::title::on_home;
use super::*;
use crate::library::DecodedPoster;
use crate::screens::home::tests::gallery::{self, Pictures};
use crate::textprobe;
use crate::view::kit::tests::pictures::picture;
use crate::widgets::framed::{DREW, LOGOS};
use pf_client_core::library::ArtKind;
use skia_safe::{Color, IRect};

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
pub(super) fn on_games(d: &Dump, bare: &[usize], line: bool) -> (Shell, ConsoleShared) {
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
pub(super) fn hurry(s: &mut Shell, d: &Dump) {
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    draw(s, d, &mut d.surface(), 2);
    s.library.take_picture_asks();
    s.handle_menu(MenuEvent::Tertiary);
}

/// All the way to a title's page and back each picture is drawn in a shape between those of its places: a
/// cover never in that of the wide picture, nor the other way round. So it is where Back comes in the middle.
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
                        let (least, most) = match own.width > own.height {
                            true => (16.0 / 9.0, 1280.0 / 600.0),
                            false => (2.0 / 3.0, 2.0 / 3.0),
                        };
                        let shape = at.width() / at.height();
                        let wide = bare.is_empty();
                        assert!(
                            shape > 0.98 * least && shape < 1.02 * most,
                            "{name}, wide {wide}, {key:?}: {shape} in frame {frame}, {at:?}"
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
/// the way of the page itself, with what of it an open cover shows more.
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
        assert_eq!((own.width, own.height), (1280, 720));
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
        let whole = |own: &skia_safe::ISize| (own.width, own.height) == (1280, 720);
        assert!(DREW.take().iter().any(|p| whole(&p.0)), "{name}");
        draw(&mut s, &d, &mut d.surface(), 30);
        assert_eq!(s.library.take_picture_asks(), [], "{name}, on the page");
    }
}

/// From either view of Games the cover in focus flies to its place on the page of a title that has no
/// wide picture, with its name and its line, and Back flies them home. Once they are there nothing is in the
/// air.
#[test]
fn a_cover_of_games_flies_to_its_page_and_back() {
    let d = Dump::blind((1280, 800), None);
    for line in [false, true] {
        let (mut s, _console) = on_games(&d, &ALL, line);
        for key in [MenuEvent::Tertiary, MenuEvent::Back] {
            s.handle_menu(key);
            draw(&mut s, &d, &mut d.surface(), 4);
            assert_eq!(in_flight(&s), 3, "in a line: {line}, {key:?}");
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
pub(super) fn launch(s: &mut Shell, d: &Dump) {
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
/// wait with its name, and back from there, on Home and on Games.
#[test]
fn a_cover_flies_to_its_wait_and_back() {
    let d = Dump::blind((1280, 800), None);
    for (name, (mut s, _console)) in [
        ("home", on_home(&d, &ALL, false)),
        ("grid", on_games(&d, &ALL, false)),
        ("shelf", on_games(&d, &ALL, true)),
    ] {
        launch(&mut s, &d);
        assert_eq!(in_flight(&s), 2, "{name}, there");
        settle(&mut s, &d, &mut Pictures::default());
        assert_eq!(in_flight(&s), 0, "{name}, there");
        cancel(&mut s);
        draw(&mut s, &d, &mut d.surface(), 1);
        assert_eq!(in_flight(&s), 2, "{name}, back");
        settle(&mut s, &d, &mut Pictures::default());
        assert_eq!(in_flight(&s), 0, "{name}, back");
    }
}

/// What one frame has of the title in focus: each place of its wide picture, and each of its name, in type
/// or as a logo. A name that turns into another weight is drawn in both, one on the other: the new one counts.
fn pictured(s: &mut Shell, d: &Dump, title: &str) -> [Vec<Rect>; 2] {
    DREW.take();
    LOGOS.take();
    textprobe::begin();
    draw(s, d, &mut d.surface(), 1);
    let typed = textprobe::end().into_iter();
    let typed = typed.filter(|r| r.text == title).map(|r| (r.on, r.ink));
    let mut typed: Vec<_> = typed.rev().collect();
    typed.dedup_by(|old, new| (old.0.left - new.0.left).abs() < 1.0 && old.0.intersects(new.0));
    let names = typed
        .into_iter()
        .rev()
        .chain(LOGOS.take().into_iter().map(|l| (l.1, l.2)));
    let names = names.filter(|n| n.1 > 0.02).map(|n| n.0);
    let wide = DREW.take().into_iter();
    let wide = wide.filter(|p| p.0.width > p.0.height).map(|p| p.1);
    [wide.collect(), names.collect()]
}

/// From an open cover on Home the wide picture and the name on it go to the wait and to the title's page,
/// and back from both. Until each is there it is in one place, which goes one way. After that Home has its
/// own under the wait. A tall page has the title's cover for its picture, so only the name goes there.
#[test]
fn an_open_cover_goes_to_its_pages_as_one_picture() {
    const NAME: &str = "Harbour Lights";
    type Act = fn(&mut Shell, &Dump);
    let way: [(&str, Act); 4] = [
        ("to the wait", launch),
        ("back from the wait", |s, _| cancel(s)),
        ("to the page", |s, _| _ = s.handle_menu(MenuEvent::Tertiary)),
        ("back from the page", |s, _| {
            _ = s.handle_menu(MenuEvent::Back)
        }),
    ];
    // The last is how far its size may be from its way. A phone's page has a name in type in a lighter face,
    // which is narrower.
    for (size, scale, logo, goes, near) in [
        ((1422, 800), None, true, 0..2, 0.05),
        ((1422, 800), None, false, 0..2, 0.05),
        ((1280, 800), None, true, 0..2, 0.05),
        ((780, 1688), Some(2.0), true, 1..2, 0.05),
        ((780, 1688), Some(2.0), false, 1..2, 0.2),
    ] {
        let d = Dump::blind(size, scale);
        let (mut s, _console) = on_home(&d, &[], false);
        let mut games = gallery::games(&[]);
        for game in &mut games {
            game.art.logo = game.art.logo.take().filter(|_| logo);
        }
        s.library.set_games(&s.library.req(), games);
        settle(&mut s, &d, &mut Pictures::default());
        let one = |s: &mut Shell, at: &str| {
            let all = pictured(s, &d, NAME);
            for all in &all[goes.clone()] {
                let far = |r: &Rect| (r.left - all[0].left).abs() + (r.top - all[0].top).abs();
                let same = all.iter().all(|r| far(r) < 1.0);
                let at = format!("{size:?}, logo {logo}, {at}: {all:?}");
                assert!(!all.is_empty() && (same || in_flight(s) == 0), "{at}");
            }
            all.map(|all| all.last().copied().unwrap_or_default())
        };
        for (name, act) in way {
            let from = one(&mut s, name);
            act(&mut s, &d);
            let first = one(&mut s, name);
            assert!(in_flight(&s) >= goes.len(), "{size:?} {name}");
            let way: Vec<_> = (0..60)
                .map(|i| one(&mut s, &format!("{name}, {i}")))
                .collect();
            for of in goes.clone() {
                let (from, to) = (from[of], way[59][of]);
                let wide = to.width() - from.width();
                assert!(wide.abs() > 15.0, "{name}: {to:?}");
                let part = |at: &[Rect; 2]| (at[of].width() - from.width()) / wide;
                let gone = (first[of].left - from.left) / (to.left - from.left);
                let at = format!("{size:?}, logo {logo}, {name}, {of}: {from:?} {first:?} {way:?}");
                // It is as far in its size as on its way: a size of its own there would be a step.
                assert!(gone < 0.45 && (part(&first) - gone).abs() < near, "{at}");
                let on = way.windows(2).all(|w| part(&w[1]) > part(&w[0]) - 0.02);
                assert!(on, "{at}");
            }
        }
    }
}

/// Home about a title whose pictures for a page are one bright green each. The covers on its shelves are
/// black, so that nothing else on screen is green.
fn on_green(d: &Dump) -> (Shell, ConsoleShared) {
    let flat = |size, color: Color| {
        let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
        surface.canvas().clear(color);
        surface.image_snapshot()
    };
    let green = |size| {
        let image = flat(size, Color::from_rgb(0, 255, 0));
        let png = image.encode(None, skia_safe::EncodedImageFormat::PNG, 100);
        png.unwrap().as_bytes().to_vec()
    };
    let (mut s, console) = super::bar::console(super::bar::home(), 4);
    s.sync();
    let extra = &mut s.settings.extra;
    extra.insert("home_layout".into(), "picture".into());
    s.library.set_games(&s.library.req(), gallery::games(&[]));
    for i in ALL {
        let black = DecodedPoster::new(flat((300, 450), Color::BLACK)).unwrap();
        s.library.push_art(gallery::id(i), green((300, 450)));
        s.library.push_decoded(gallery::id(i), black);
    }
    s.fake_clock = Some((1000.0, 1.0 / 60.0));
    // The next title's too, and then back.
    for to in [None, Some(MenuDir::Right), Some(MenuDir::Left)] {
        to.map(|to| s.handle_menu(MenuEvent::Move(to)));
        for _ in 0..25 {
            for (id, kind) in s.library.take_picture_asks() {
                let picture = match kind {
                    ArtKind::Logo => gallery::answer(&id, kind),
                    _ => green((1280, 720)),
                };
                s.library.push_picture(&id, kind, Some(picture));
            }
            draw(&mut s, d, &mut d.surface(), 1);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    (s, console)
}

/// What a frame has of the green picture and of the words on it.
struct Lit {
    /// How green the greenest pixel is in each fourth row, from the top.
    green: Vec<i32>,
    /// How strong the name, the facts and the first button of each page are to show, and how white they
    /// are.
    words: Vec<(f32, f32)>,
}

fn lit(s: &mut Shell, d: &Dump) -> Lit {
    let mut surface = d.surface();
    draw(s, d, &mut surface, 1);
    let shot = surface.image_snapshot();
    let map = shot.peek_pixels().unwrap();
    let least = |x, y| {
        let c = map.get_color((x, y));
        let green = i32::from(c.g()) - i32::from(c.r().max(c.b()));
        (green, c.r().min(c.g()).min(c.b()))
    };
    let row = |y| (0..map.width()).step_by(4).map(|x| least(x, y).0).max();
    let green = (0..map.height()).step_by(4).filter_map(row).collect();
    let white = |on: Rect| {
        let on: IRect = on.round();
        let on = IRect::intersect(&on, &map.bounds()).unwrap_or_default();
        let all = (on.top..on.bottom).flat_map(|y| (on.left..on.right).map(move |x| (x, y)));
        let most = all.map(|(x, y)| least(x, y).1).max();
        f32::from(most.unwrap_or(0)) / 255.0
    };
    let mut words = Vec::new();
    let mut tree = s.picture.tree().borrow_mut();
    // A name on its way is on no page.
    let named = (tree.aloft().into_iter()).find(|f| f.0.ends_with(", name"));
    let strong = |shown: &[f32]| shown.iter().copied().fold(0.0, f32::max);
    words.extend(named.iter().map(|f| (strong(&f.2), white(f.1))));
    let around = tree.entered();
    let mut pages = [s.picture.standing(), &[s.picture.waiting()]].concat();
    pages.reverse();
    // From the top one down: what shows through the pages over it.
    let mut through = 1.0;
    for key in pages {
        let page = tree.enter(key);
        if page.strength() == 0.0 {
            continue;
        }
        let on_it = page.stand().into_iter();
        let on_it = on_it.filter(|w| {
            let words = ["name", "Play", "title", "home"].contains(&w.1.as_str());
            let words = words && (named.is_none() || w.1 != "name");
            words && w.2.width() < 0.9 * d.w as f32 && w.2.bottom < 0.8 * d.h as f32
        });
        words.extend(on_it.map(|w| (w.3 * through, white(w.2))));
        through *= 1.0 - page.strength();
    }
    tree.enter(around);
    drop(tree);
    Lit { green, words }
}

/// All the way to a page and back, the picture behind the two is under all that they have on it. Their
/// shade lies over it wherever they have that once they stand, and their words show as strong as they are.
/// The picture itself never fades for the background to show.
/// So it is for a title's page and Home, for the wait before a stream over either, for Home that goes on
/// to the next title meanwhile, and for a screen that is taller than wide, whose picture is the cover.
#[test]
fn a_picture_stays_under_the_shade_and_the_words_of_its_pages() {
    let page = |s: &mut Shell, _: &Dump| _ = s.handle_menu(MenuEvent::Tertiary);
    let back = |s: &mut Shell, _: &Dump| _ = s.handle_menu(MenuEvent::Back);
    // As soon as the page that comes takes an input.
    fn on(s: &mut Shell, d: &Dump, ev: MenuEvent, then: fn(&mut Shell, &Dump)) {
        s.handle_menu(ev);
        while s.nav_pos() < NAV_INPUT_OPENS {
            draw(s, d, &mut d.surface(), 1);
        }
        then(s, d);
    }
    let next = |s: &mut Shell, d: &Dump| {
        on(s, d, MenuEvent::Back, |s, _| {
            _ = s.handle_menu(MenuEvent::Move(MenuDir::Right))
        });
    };
    let starts = |s: &mut Shell, d: &Dump| on(s, d, MenuEvent::Tertiary, launch);
    let ends = |s: &mut Shell, _: &Dump| cancel(s);
    type Act = fn(&mut Shell, &Dump);
    let way: [(&str, Act, usize); 10] = [
        ("to the page", page, 30),
        ("home", back, 30),
        ("to the page again", page, 6),
        ("home from half-way", back, 30),
        ("to the wait", launch, 30),
        ("home from the wait", ends, 30),
        ("to the page and on to the wait", starts, 30),
        ("back to the page", ends, 30),
        ("home and on", next, 30),
        ("to the next page", page, 30),
    ];
    let mut wrong = Vec::new();
    for size in [(640, 400), (195, 422)] {
        let d = Dump::probe(size, Some(0.5));
        let (mut s, _console) = on_green(&d.unseen());
        let mut was = lit(&mut s, &d);
        assert!(was.green[20] > 200, "{:?}", was.green);
        for (name, act, frames) in way {
            act(&mut s, &d.unseen());
            let all: Vec<Lit> = (0..frames).map(|_| lit(&mut s, &d)).collect();
            let stand = was.green.iter().zip(&all.last().unwrap().green);
            let most: Vec<i32> = stand.clone().map(|(a, b)| *a.max(b)).collect();
            // Down to there the words leave some of the picture and its shade free in each row.
            let least: Vec<i32> = stand.map(|(a, b)| *a.min(b)).take(60).collect();
            for (i, now) in all.iter().enumerate() {
                let over = now.green.iter().zip(&most).map(|(now, most)| now - most);
                let over = over.max().unwrap();
                if over > 12 {
                    wrong.push(format!("{size:?} {name}, {i}: {over} too bright"));
                }
                let under = least.iter().zip(&now.green).map(|(least, now)| least - now);
                let under = under.max().unwrap();
                if under > 12 {
                    wrong.push(format!("{size:?} {name}, {i}: {under} too dark"));
                }
                for (there, white) in &now.words {
                    if *white < 0.6 * there - 0.05 {
                        wrong.push(format!("{size:?} {name}, {i}: {white} of {there}"));
                    }
                }
            }
            was = all.into_iter().last().unwrap();
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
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

/// Each copy of what the page has as `of` that is drawn: where, and how strong.
fn copies(s: &Shell, of: &str) -> Vec<(Rect, f32)> {
    let mut tree = s.picture.tree().borrow_mut();
    let aloft = tree.aloft().into_iter();
    let mut aloft = aloft.filter(|f| f.0.ends_with(&format!(", {of}")));
    if let Some((_, at, shown)) = aloft.next() {
        return shown.into_iter().map(|there| (at, there)).collect();
    }
    let (around, mut all) = (tree.entered(), Vec::new());
    for key in s.picture.standing() {
        let page = tree.enter(*key);
        let own = page.stand().into_iter().filter(|n| n.1 == of);
        let strength = page.strength();
        all.extend(own.map(|n| (n.2, n.3 * strength)));
    }
    tree.enter(around);
    all
}

/// Between Home on a title's picture and the title's page there is one name, or one logo, which is whole
/// all the way, and one line under it. What that says changes on the way, and is never there twice.
#[test]
fn a_name_goes_to_its_page_and_back_as_one() {
    for (size, k) in [((1280, 800), 1.0), ((780, 1688), 2.0)] {
        for bare in [&[][..], &ALL] {
            let d = Dump::blind(size, Some(k));
            let (mut s, _console) = on_home(&d, bare, true);
            for ev in [MenuEvent::Tertiary, MenuEvent::Back] {
                let was = copies(&s, "name");
                let at = format!("{size:?}, {} bare, {ev:?}", bare.len());
                s.handle_menu(ev);
                for i in 0..60 {
                    draw(&mut s, &d, &mut d.surface(), 1);
                    let [name, line] = ["name", "line"].map(|of| {
                        let all = copies(&s, of);
                        assert!(!all.is_empty(), "{at}, {i}: no {of}");
                        let strong: Vec<_> = all.iter().filter(|c| c.1 > 0.15).collect();
                        assert!(strong.len() <= 1, "{at}, {i}: {of} {all:?}");
                        strong.first().copied().copied()
                    });
                    let name = name.filter(|n| n.1 > 0.99);
                    let name = name.unwrap_or_else(|| panic!("{at}, {i}: a weak name")).0;
                    let clear = line.is_none_or(|f| f.0.top > name.bottom - 1.0);
                    assert!(clear, "{at}, {i}: {line:?} is on {name:?}");
                }
                let (from, to) = (was[0].0, copies(&s, "name")[0].0);
                assert!((from.top - to.top).abs() > 20.0, "{from:?} {to:?}");
            }
        }
    }
}

/// Titles with a wide picture and no logo, so that a page has their name in type.
fn without_logos(s: &mut Shell, d: &Dump) {
    let mut games = gallery::games(&[]);
    games.iter_mut().for_each(|game| game.art.logo = None);
    s.library.set_games(&s.library.req(), games);
    settle(s, d, &mut Pictures::default());
}

/// A cover and the title's page can have its name in two weights. In the air the one turns into the other as
/// the name goes: neither is ever there at once, and the two are always one whole name in one place.
#[test]
fn a_name_changes_its_weight_all_the_way() {
    let desk = Dump::blind((1280, 800), None);
    let phone = Dump::blind((780, 1688), Some(2.0));
    for (d, (mut s, _console)) in [
        (&desk, on_games(&desk, &[], false)),
        (&phone, on_home(&phone, &[], false)),
    ] {
        without_logos(&mut s, d);
        for ev in [MenuEvent::Tertiary, MenuEvent::Back] {
            s.handle_menu(ev);
            // How strong the new weight is, in each frame.
            let mut new = vec![0.0];
            while in_flight(&s) > 0 || new.len() < 3 {
                draw(&mut s, d, &mut d.surface(), 1);
                let all = copies(&s, "name");
                if in_flight(&s) == 0 {
                    break;
                }
                let sum: f32 = all.iter().map(|c| c.1).sum();
                assert!((sum - 1.0).abs() < 0.01, "{ev:?}: {all:?}");
                assert!(all.iter().all(|c| c.0 == all[0].0), "{ev:?}: {all:?}");
                new.push(all.last().unwrap().1);
            }
            let steps = new.windows(2).map(|w| w[1] - w[0]);
            let most = steps.fold(0.0, f32::max);
            assert!(most < 0.2, "{ev:?}: a step of {most} in {new:?}");
            for (frame, least, most) in [(1, 0.0, 0.2), (4, 0.3, 0.7), (12, 0.9, 1.0)] {
                let there = new[frame];
                assert!((least..=most).contains(&there), "{ev:?}, {frame}: {new:?}");
            }
            settle(&mut s, d, &mut Pictures::default());
        }
    }
}

/// Each button of a title's page that shows: where, and how strong.
fn buttons(s: &Shell) -> Vec<Rect> {
    let mut tree = s.picture.tree().borrow_mut();
    let (around, mut all) = (tree.entered(), Vec::new());
    for key in s.picture.standing() {
        let page = tree.enter(*key);
        let shows = |n: &(u64, String, Rect, f32)| n.3 * page.strength() > 0.01;
        let named = |of: &str| ["Play", "Favorite", "BindPreset", "CopyLink"].contains(&of);
        let own = page.stand().into_iter().filter(|n| named(&n.1) && shows(n));
        all.extend(own.map(|n| n.2));
    }
    tree.enter(around);
    all
}

/// From a cover low on Home the way to the title's page leads over its buttons, and so does the way back. The
/// name and the line do not take it: they go out together under the cover and come together on the page. No
/// frame has one of them without the other, in two places, or on a button. Where the page still waits for the
/// logo that is the name, the line does not set out alone.
#[test]
fn words_do_not_fly_over_the_buttons_of_a_page() {
    for (size, k) in [((1280, 800), 1.0), ((780, 1688), 2.0)] {
        for (bare, waits) in [(&[][..], false), (&ALL, false), (&[], true)] {
            let d = Dump::blind(size, Some(k));
            let (mut s, _console) = on_home(&d, bare, false);
            for _ in 0..if waits { 0 } else { 14 } {
                s.handle_menu(MenuEvent::Move(MenuDir::Down));
                draw(&mut s, &d, &mut d.surface(), 40);
            }
            settle(&mut s, &d, &mut Pictures::default());
            for ev in [MenuEvent::Tertiary, MenuEvent::Back] {
                let name = format!("{size:?}, {} bare, waits {waits}, {ev:?}", bare.len());
                match waits && ev == MenuEvent::Tertiary {
                    true => hurry(&mut s, &d),
                    false => _ = s.handle_menu(ev),
                }
                let mut places: Vec<Rect> = Vec::new();
                for i in 0..40 {
                    draw(&mut s, &d, &mut d.surface(), 1);
                    let there = |of| {
                        let all = copies(&s, of).into_iter().filter(|c| c.1 > 0.01);
                        all.collect::<Vec<_>>()
                    };
                    let (named, line) = (there("name"), there("line"));
                    assert!(line.len() < 2, "{name}, {i}: {line:?}");
                    for (at, _) in named.iter().chain(&line) {
                        let on = buttons(&s).into_iter().find(|b| b.intersects(*at));
                        assert!(on.is_none(), "{name}, {i}: {at:?} is on {on:?}");
                    }
                    if !waits {
                        let pair = named.iter().map(|c| c.1).eq(line.iter().map(|c| c.1));
                        assert!(pair, "{name}, {i}: {named:?} and {line:?}");
                    }
                    // Together the two can be anywhere on the way.
                    let alone = line.first().filter(|_| named.is_empty() || !waits);
                    places.extend(alone.map(|c| c.0));
                }
                // The page itself settles by some pixels.
                let ends = [places.first(), places.last()].into_iter().flatten();
                let ends: Vec<f32> = ends.map(|at| at.top).collect();
                let near = |at: &Rect| {
                    ends.iter()
                        .any(|end| (end - at.top).abs() < 14.0 * k as f32)
                };
                assert!(places.iter().all(near), "{name}: {places:?}");
                settle(&mut s, &d, &mut Pictures::default());
            }
        }
    }
}

/// Words on the screen, where they are, and how strong.
type Said = (String, Rect, f32);

/// All that the next frame says. A logo says a name, and one that is cut short is the whole name.
fn words(s: &mut Shell, d: &Dump) -> Vec<Said> {
    let games = gallery::games(&[]);
    let whole = |text: String| {
        let cut = text.strip_suffix('\u{2026}').map(str::trim_end);
        let of = cut.and_then(|cut| games.iter().find(|g| g.title.starts_with(cut)));
        of.map_or(text.clone(), |g| g.title.clone())
    };
    LOGOS.take();
    textprobe::begin();
    draw(s, d, &mut d.surface(), 1);
    let words = textprobe::end().into_iter();
    let words = words.map(|r| (whole(r.text), r.on, r.ink));
    let all = words.chain(LOGOS.take());
    all.filter(|w| w.2 > 0.01 && !w.0.trim().is_empty())
        .collect()
}

/// The names and facts of titles in the next frame of Home, on covers and under them.
fn said(s: &mut Shell, d: &Dump) -> Vec<Said> {
    let names = gallery::games(&[]);
    let ours =
        |w: &str| names.iter().any(|g| g.title == w) || w.contains("ago") || w.contains("total");
    let all = words(s, d).into_iter();
    all.filter(|w| ours(&w.0)).collect()
}

/// A cover that opens, and one that closes, says each thing in one place at a time: its name is under it
/// or on its picture, its facts are in the small line or in the large one. No two of its words meet. So it
/// is where a cover's own picture is broken: that has its name for a face, which comes back as it closes.
/// Any other cover that focus left says its name ever weaker, and not once more under it.
#[test]
fn an_opening_cover_says_nothing_twice() {
    let wide = ((1280, 800), None);
    // The broken ones first: a cover that is there once is there for each console of the thread.
    for ((size, k), logo, whole) in [
        (wide, false, false),
        (wide, true, true),
        (((710, 800), None), true, true),
        (((960, 540), Some(0.9)), true, true),
        (((780, 1688), Some(2.0)), true, true),
        (((2130, 2400), Some(3.0)), true, true),
        (wide, false, true),
    ] {
        let d = Dump::blind(size, k);
        let (mut s, _console) = super::bar::console(super::bar::home(), 4);
        d.ground(&mut s.settings);
        s.sync();
        let mut games = gallery::games(&[]);
        for game in &mut games {
            game.art.logo = game.art.logo.take().filter(|_| logo);
        }
        s.library.set_games(&s.library.req(), games.clone());
        match whole {
            true => gallery::covers(&s.library),
            false => (0..ALL.len()).for_each(|i| s.library.push_art(gallery::id(i), vec![0])),
        }
        let mut shots = Pictures::default();
        let mut next = |s: &mut Shell, at: &str| {
            shots.serve(&s.library);
            std::thread::sleep(std::time::Duration::from_millis(1));
            let all = said(s, &d);
            for (n, a) in all.iter().enumerate() {
                for b in &all[n + 1..] {
                    let across = a.1.left < b.1.right && b.1.left < a.1.right;
                    let meet = across && a.1.top < b.1.bottom && b.1.top < a.1.bottom;
                    assert!(!meet, "{at}: {a:?} is on {b:?}");
                    let twice = across && a.0 == b.0;
                    assert!(!twice, "{at}: twice {a:?} {b:?}");
                }
            }
            all
        };
        // Focus rests on the first cover before its wide picture comes.
        draw(&mut s, &d, &mut d.surface(), 60);
        let at = format!("{size:?}, logo {logo}, whole {whole}");
        let small = said(&mut s, &d).into_iter().map(|w| w.1.height());
        let small = small.fold(0.0, f32::max);
        let opened = (0..400).any(|_| {
            let all = next(&mut s, &at);
            all.iter().any(|w| w.1.height() > small && w.2 > 0.99)
        });
        assert!(opened || !whole, "{at}: it did not open");
        settle(&mut s, &d, &mut Pictures::default());
        for dir in [MenuDir::Right, MenuDir::Left, MenuDir::Down, MenuDir::Up] {
            let was = on_page(&s);
            let left = games.iter().find(|g| was.ends_with(&g.id)).unwrap();
            let mut before = 1.0;
            s.handle_menu(MenuEvent::Move(dir));
            for i in 0..40 {
                let at = format!("{at}, {dir:?} from {was}, {i}");
                let all = next(&mut s, &at);
                let name = all.iter().filter(|w| whole && w.0 == left.title);
                let ink = name.map(|w| w.2).fold(0.0, f32::max);
                assert!(ink <= before, "{at}: once more {all:?}");
                before = ink;
            }
        }
    }
}

/// Home in rows over titles that have a cover alone, but for the second one: that has no picture at all.
fn with_a_typed_face(d: &Dump) -> (Shell, ConsoleShared) {
    let (mut s, console) = super::bar::console(super::bar::home(), 4);
    d.ground(&mut s.settings);
    s.sync();
    let mut games = gallery::games(&ALL);
    let bare = games.iter_mut().find(|g| g.id == gallery::id(1));
    bare.unwrap().art.portrait = None;
    s.library.set_games(&s.library.req(), games);
    for i in (0..ALL.len()).filter(|i| *i != 1) {
        let cover = DecodedPoster::new(picture(i, (300, 450)).0).unwrap();
        s.library.push_decoded(gallery::id(i), cover);
    }
    settle(&mut s, d, &mut Pictures::default());
    (s, console)
}

/// Focus goes to title `i`, one of the first two, on Home or in one of the two views of Games.
fn go_to(s: &mut Shell, d: &Dump, view: &str, i: usize) {
    use MenuDir::{Down, Left, Right};
    if view != "home" {
        s.settings.library_view = view.into();
        s.switch_tab(Tab::Games);
        settle(s, d, &mut Pictures::default());
    }
    let go = |s: &mut Shell, dir| {
        s.handle_menu(MenuEvent::Move(dir));
        draw(s, d, &mut d.surface(), 60);
    };
    // From the bar to the covers.
    while !super::arrivals::covers(s).contains_key(&on_page(s)) {
        go(s, Down);
    }
    // Both ways along the row: the shelf may have kept focus on a later title.
    for dir in [Right, Right, Left, Left, Left, Left] {
        if on_page(s).ends_with(&gallery::id(i)) {
            return;
        }
        go(s, dir);
    }
    panic!("nothing leads to title {i} on {view}: {}", on_page(s));
}

/// A title whose cover is its name in type has that name once, and under it the line alone, as low as any
/// other cover has its line. When its picture comes the name goes under it, and is never in both places.
#[test]
fn a_typed_face_is_not_named_again() {
    const NAMES: [&str; 2] = ["Harbour Lights", "Northwind Trader"];
    for (size, k) in [((1280, 800), 1.0), ((780, 1688), 2.0)] {
        let d = Dump::blind(size, Some(k));
        let (mut s, _console) = with_a_typed_face(&d);
        for view in ["home", "grid", "shelf"] {
            let [there, typed] = [0, 1].map(|i| {
                go_to(&mut s, &d, view, i);
                let (all, cover) = (words(&mut s, &d), super::arrivals::covers(&s));
                let named = all.iter().filter(|w| w.0 == NAMES[i]).count();
                assert_eq!(named, 1, "{size:?}, {view}: {all:?}");
                let cover = cover[&on_page(&s)].0;
                let under = all.iter().filter(|w| {
                    let across = w.1.left < cover.right && cover.left < w.1.right;
                    across && w.1.top >= cover.bottom && w.0 != NAMES[i]
                });
                let line = under.map(|w| w.1.top - cover.bottom).reduce(f32::min);
                line.expect("a line under it")
            });
            let level = (there - typed).abs() < 0.5;
            assert!(level, "{size:?}, {view}: {there} {typed}");
        }
        s.switch_tab(Tab::Hosts);
        settle(&mut s, &d, &mut Pictures::default());
        go_to(&mut s, &d, "home", 1);
        let library = s.library.clone();
        let mut name = || {
            let all = said(&mut s, &d).into_iter();
            let all: Vec<_> = all.filter(|w| w.0 == NAMES[1]).collect();
            assert!(all.len() < 2, "{size:?}: twice {all:?}");
            all.first().map(|w| w.1.top)
        };
        let typed = name().expect("focus is on it");
        library.set_games(&library.req(), gallery::games(&ALL));
        gallery::covers(&library);
        let under = (0..60).map(|_| name()).last().flatten();
        assert!(under.unwrap() > typed + 10.0, "{size:?}: {typed} {under:?}");
    }
}

/// Writes the frames of [`LOOKS`] after `act`, each as `name` and its time. The pictures that are asked
/// for come after a quarter of a second.
pub(super) fn film(s: &mut Shell, d: &Dump, name: &str, act: impl FnOnce(&mut Shell)) {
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

/// How a page of covers, Home's rows and a long list arrive, and how a title's page comes over Home on a
/// title's picture and goes, for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_arrivals() {
    let d = Dump::from_env((1280, 800));
    let (mut s, _console) = on_home(&d.unseen(), &[], true);
    film(&mut s, &d, "page", |s| {
        s.handle_menu(MenuEvent::Tertiary);
    });
    film(&mut s, &d, "page-back", |s| {
        s.handle_menu(MenuEvent::Back);
    });
    s.settings.library_view = "grid".into();
    film(&mut s, &d, "games", |s| _ = s.switch_tab(Tab::Games));
    film(&mut s, &d, "settings", |s| _ = s.switch_tab(Tab::Settings));
    let (mut s, _console) = super::home::with_titles(&d.unseen(), &[]);
    film(&mut s, &d, "home", |_| ());
}

/// How the cover in focus opens on Home, and how it closes while the next one opens, for a look. Variables
/// as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_openings() {
    let d = Dump::from_env((1280, 800));
    let (mut s, _console) = with_titles(&d.unseen(), &[]);
    draw(&mut s, &d.unseen(), &mut d.unseen().surface(), 60);
    film(&mut s, &d, "opens", |s| {
        let inks = |s: &mut Shell| -> Vec<_> {
            let all = said(s, &d.unseen()).into_iter();
            all.map(|w| w.2).collect()
        };
        let (closed, mut shots) = (inks(s), Pictures::default());
        while inks(s) == closed {
            shots.serve(&s.library);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    });
    film(&mut s, &d, "closes", |s| {
        s.handle_menu(MenuEvent::Move(MenuDir::Right));
    });
}

/// A focused title that has no picture, on Home and in both views of Games, for a look. Variables as
/// [`Dump`] reads them.
#[test]
#[ignore]
fn dump_typed_faces() {
    let d = Dump::from_env((1280, 800));
    let (mut s, _console) = with_a_typed_face(&d.unseen());
    for view in ["home", "grid", "shelf"] {
        go_to(&mut s, &d.unseen(), view, 1);
        super::home::save(&mut s, &d, view);
    }
}

/// Each flight of a cover for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_flights() {
    let d = Dump::from_env((1280, 800));
    for (name, (mut s, _console)) in [
        ("home", on_home(&d.unseen(), &[], false)),
        ("picture", on_home(&d.unseen(), &[], true)),
        ("grid", on_games(&d.unseen(), &[], false)),
        ("line", on_games(&d.unseen(), &[], true)),
    ] {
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
}
