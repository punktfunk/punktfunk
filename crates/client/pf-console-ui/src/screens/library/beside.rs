//! The drawn grid and the component walk one script side by side.

use super::*;
use crate::screens::home::HomeScreen;
use crate::theme::test_fonts;
use pf_client_core::trust::Settings;

#[derive(Clone, Copy, Debug)]
enum Act {
    Wait(usize),
    Pad(MenuEvent),
    List(usize),
    /// The pointer on the middle of this title, as the drawn grid has it.
    At(usize, PointerKind),
    /// A finger in the middle of the screen.
    Finger(PointerKind),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Tab,
    Drilled,
    Hidden,
    Home,
}

fn script(place: Place) -> Vec<Act> {
    use Act::{At, Finger, List, Pad, Wait};
    use MenuDir::{Down, Left, Right, Up};
    use MenuEvent::{Back, JumpBack, JumpForward, Move};
    use PointerKind::{Fling, Pan, PanStart, Press, Scroll};
    let mut all = vec![Wait(90)];
    let go = |all: &mut Vec<Act>, dirs: &[MenuDir], wait| {
        for d in dirs {
            all.extend([Pad(Move(*d)), Wait(wait)]);
        }
    };
    if place == Place::Home {
        go(&mut all, &[Down, Down], 70);
    }
    go(&mut all, &[Right, Right, Down, Down, Left], 60);
    // Fast steps, and a refused one at each side.
    go(&mut all, &[Right, Right, Right, Down, Down], 3);
    all.push(Wait(60));
    go(
        &mut all,
        &[Left, Left, Left, Left, Left, Left, Left, Left, Left],
        8,
    );
    all.push(Wait(60));
    all.extend([Pad(JumpForward), Wait(80), Pad(JumpForward), Wait(2)]);
    all.extend([Pad(JumpForward), Wait(80), Pad(JumpForward), Wait(80)]);
    go(
        &mut all,
        &[Right, Right, Right, Right, Right, Right, Right, Down],
        20,
    );
    all.extend([Wait(70), Pad(JumpBack), Wait(80)]);
    // Titles come and go around the one with focus, and it goes itself.
    for i in [1, 2, 3, 0] {
        all.extend([List(i), Wait(80)]);
    }
    go(&mut all, &[Up], 80);
    all.extend([Pad(JumpBack), Wait(80), Pad(JumpBack), Wait(80)]);
    all.extend([Pad(JumpBack), Wait(80)]);
    for (title, kind) in [
        (4, PointerKind::Move),
        (4, PointerKind::Move),
        (5, Press),
        (5, Press),
        (4, Scroll { up: false }),
        (4, Scroll { up: false }),
        (4, Scroll { up: true }),
    ] {
        all.extend([At(title, kind), Wait(70)]);
    }
    all.push(Finger(PanStart { horizontal: false }));
    for _ in 0..12 {
        all.extend([Finger(Pan { dx: 0.0, dy: -22.0 }), Wait(1)]);
    }
    let up = |vy| Finger(Fling { vx: 0.0, vy });
    all.extend([up(0.0), Wait(60)]);
    all.extend([
        Finger(PanStart { horizontal: false }),
        up(-2_500.0),
        Wait(150),
    ]);
    go(&mut all, &[Down], 90);
    all.extend([
        Finger(PanStart { horizontal: false }),
        up(9_000.0),
        Wait(150),
    ]);
    go(&mut all, &[Right, Up, Up, Up, Up, Up], 60);
    go(&mut all, &[Down, Down, Down], 60);
    if place == Place::Home {
        all.extend([Pad(Back), Wait(80)]);
        go(&mut all, &[Down, Down, Right, Right], 60);
    }
    all
}

fn lists() -> [Vec<LibraryGame>; 4] {
    let game = |i: usize| LibraryGame {
        id: format!("g{i}"),
        title: format!("Title {i:02}"),
        store: ["steam", "epic", "lutris"][i % 3].into(),
        launcher: i < 2,
        platform: (i % 4 == 0).then(|| "PS2".to_string()),
        running: i == 7,
        ..Default::default()
    };
    let all: Vec<_> = (0..64).map(game).collect();
    let mut more = all.clone();
    more.insert(5, game(70));
    more.remove(9);
    let mut half = more.clone();
    half.truncate(30);
    let few = all[..9].to_vec();
    [all, more, half, few]
}

fn art() -> HashMap<String, Image> {
    let cover = |i: usize| {
        let mut s = skia_safe::surfaces::raster_n32_premul((100, 150)).unwrap();
        let hue = |n: usize| ((i * n) % 200 + 40) as u8;
        s.canvas()
            .clear(skia_safe::Color::from_rgb(hue(37), hue(59), hue(83)));
        let band = Rect::from_xywh(10.0, 20.0 + i as f32, 60.0, 30.5);
        s.canvas().draw_rect(band, &skia_safe::Paint::default());
        s.image_snapshot()
    };
    let some = (0..71).filter(|i| i % 3 != 1);
    some.map(|i| (format!("g{i}"), cover(i))).collect()
}

fn shelf(
    place: Place,
    next: bool,
    host: &HostRow,
    covers: &HashMap<String, Image>,
) -> LibraryScreen {
    let mut s = match place {
        Place::Home => LibraryScreen::embedded(host),
        Place::Hidden => LibraryScreen::hidden(host, "p", "Kid"),
        _ => LibraryScreen::new(host),
    };
    s.next = next;
    s.drilled |= place == Place::Drilled;
    s.adopt_art(covers.clone());
    s
}

enum Both {
    Games(Box<LibraryScreen>),
    Home(Box<HomeScreen>),
}

impl Both {
    fn games(&mut self) -> &mut LibraryScreen {
        match self {
            Both::Games(s) => s,
            Both::Home(s) => s.shelf_mut().unwrap(),
        }
    }

    fn view(&mut self) -> &mut dyn ScreenView {
        match self {
            Both::Games(s) => &mut **s,
            Both::Home(s) => &mut **s,
        }
    }
}

fn beside(place: Place, k: f64, (w, h): (i32, i32), reduce: bool) {
    crate::screens::settings::tests::fake_home();
    let fonts = test_fonts(&[]);
    let host = HostRow {
        fp_hex: "a".into(),
        ..HostRow::fixture("a", "a")
    };
    let hosts = [host.clone()];
    let mut settings = Settings {
        library_view: LibraryView::Grid.id().to_string(),
        ..Default::default()
    };
    let (lists, covers) = (lists(), art());
    let libraries = [(); 2].map(|()| {
        let library = LibraryShared::default();
        library.set_games(&library.req(), lists[0].clone());
        library
    });
    let mut both = [false, true].map(|next| {
        let mut s = shelf(place, next, &host, &covers);
        if place == Place::Hidden {
            s.set_hidden_list(crate::model::HiddenAnswer::Listed(lists[0].clone()));
        }
        match place {
            Place::Home => {
                let mut home = HomeScreen::new();
                home.set_shelf(s);
                Both::Home(Box::new(home))
            }
            _ => Both::Games(Box::new(s)),
        }
    });
    let ink = Frame::default().ink;
    let mut uis = [(); 2].map(|()| Frame::new(ink, reduce, false, 0.0));
    let rect = Rect::from_ltrb(0.0, 64.0, w as f32, h as f32 - 40.0);
    let mut acts = Vec::new();
    for act in script(place) {
        match act {
            Act::Wait(n) => acts.extend(vec![None; n]),
            act => acts.push(Some(act)),
        }
    }
    let (mut frames, mut equal, mut at_rest, mut last) = (0, 0, 0, 0);
    let mut worst: Vec<(u8, usize, bool, String)> = Vec::new();
    let mut furthest = 0f32;
    let mut same = [Vec::new(), Vec::new()];
    for (n, act) in acts.into_iter().enumerate() {
        if act.is_some() {
            last = n;
        }
        let event = match act {
            Some(Act::At(i, kind)) => {
                let r = both[0].games().drawn(i);
                Some((f64::from(r.center_x()), f64::from(r.center_y()), kind))
            }
            Some(Act::Finger(kind)) => Some((f64::from(w) / 2.0, f64::from(h) * 0.6, kind)),
            _ => None,
        };
        let mut shots = [Vec::new(), Vec::new()];
        let mut said = Vec::new();
        let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
        for (which, shot) in shots.iter_mut().enumerate() {
            let library = &libraries[which];
            let mut ctx = Ctx {
                hosts: &hosts,
                ui: &uis[which],
                t: n as f64 / 60.0,
                ..Ctx::test(&mut settings, library)
            };
            let mut fx = Outbox::default();
            let mut did = String::new();
            match act {
                Some(Act::Pad(ev)) => {
                    let pulse = both[which].view().menu(ev, &mut ctx, &mut fx);
                    did = format!("{:?}", pulse.map(|p| p as u8));
                }
                Some(Act::List(i)) if place == Place::Hidden => {
                    let games = lists[i].clone();
                    let answer = crate::model::HiddenAnswer::Listed(games);
                    both[which].games().set_hidden_list(answer);
                }
                Some(Act::List(i)) => library.set_games(&library.req(), lists[i].clone()),
                _ => {}
            }
            if let Some((x, y, kind)) = event {
                let p = Pointer { x, y, kind };
                let screen = both[which].view();
                did = match act {
                    Some(Act::Finger(_)) => format!("{}", screen.pan(p)),
                    _ => format!("{}", screen.pointer(p, &mut ctx, &mut fx)),
                };
                if kind == PointerKind::Press {
                    screen.press();
                }
            }
            did += &format!(
                " {:?} {} {}",
                fx.connect.is_some(),
                fx.nav.is_some(),
                fx.cmds.len()
            );
            let canvas = surface.canvas();
            canvas.clear(skia_safe::Color::from_rgb(20, 30, 50));
            let screen = both[which].view();
            screen.render(canvas, rect, k, 1.0 / 60.0, &fonts, &mut ctx);
            let words: Vec<_> = screen.hints(&ctx).into_iter().map(|h| h.label).collect();
            did += &format!(" {:?} {words:?}", screen.announcement(&ctx));
            let s = both[which].games();
            let zone = s.zone;
            did += &format!(" {} {zone:?}", s.cursor);
            did += &format!(" {:?}", s.covers.art_wanted(&s.games, &s.view));
            said.push(did);
            let info = skia_safe::ImageInfo::new_n32_premul((w, h), None);
            shot.resize((w * h * 4) as usize, 0);
            assert!(surface.read_pixels(&info, shot, (w * 4) as usize, (0, 0)));
        }
        let what = format!("frame {n}, {} after {act:?}", n - last);
        assert_eq!(said[1], said[0], "{place:?} {k} {reduce} {what}");
        let len = both[0].games().len();
        for i in 0..len {
            let [a, b] = [0, 1].map(|w| both[w].games().drawn(i));
            assert_eq!(
                a.is_empty(),
                b.is_empty(),
                "{place:?} title {i}, {what}: {a:?} {b:?}"
            );
            furthest = furthest
                .max((a.top - b.top).abs())
                .max((a.left - b.left).abs());
        }
        // At rest once neither has changed its picture for a frame.
        let still = (0..2).all(|i| same[i] == shots[i]);
        let [a, b] = &shots;
        let pairs = || a.iter().zip(b).filter(|(a, b)| a != b);
        let off = match a == b {
            true => 0,
            false => pairs().map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0),
        };
        frames += 1;
        equal += usize::from(off == 0);
        at_rest += usize::from(still);
        if off > 0 {
            let mut bx = (w, h, 0, 0);
            for (i, (a, b)) in a.iter().zip(b).enumerate() {
                if a != b {
                    let (x, y) = ((i as i32 / 4) % w, i as i32 / 4 / w);
                    bx = (bx.0.min(x), bx.1.min(y), bx.2.max(x), bx.3.max(y));
                }
            }
            worst.push((off, pairs().count(), still, format!("{bx:?} {what}")));
        }
        same = shots;
        uis = uis.map(|ui| ui.next(ink, reduce, false, 0.0));
    }
    let name = format!("{place:?} {k} {w}x{h} reduced {reduce}");
    let rest: Vec<_> = worst.iter().filter(|w| w.2).collect();
    println!(
        "R {name}: {frames} frames, {equal} equal, {at_rest} at rest of which {} differ, rects {furthest}",
        rest.len()
    );
    println!(
        "R {name}: most at rest {:?}",
        rest.iter().max_by_key(|w| (w.0, w.1))
    );
    println!(
        "R {name}: most of all {:?}",
        worst.iter().max_by_key(|w| (w.0, w.1))
    );
    for w in &worst {
        println!("D {name}: {w:?}");
    }
    assert!(rest.iter().all(|w| w.0 <= 8), "at rest");
}

#[test]
fn the_tab() {
    beside(Place::Tab, 1.0, (1280, 800), false);
}

#[test]
fn a_drilled_shelf_scaled() {
    beside(Place::Drilled, 1.35, (1280, 800), false);
}

#[test]
fn the_tab_reduced() {
    beside(Place::Tab, 1.0, (1280, 800), true);
}

#[test]
fn a_hidden_shelf() {
    beside(Place::Hidden, 1.0, (900, 700), false);
}

#[test]
fn under_home() {
    beside(Place::Home, 1.0, (1280, 800), false);
}

#[test]
fn under_home_scaled() {
    beside(Place::Home, 1.35, (1280, 800), false);
}
