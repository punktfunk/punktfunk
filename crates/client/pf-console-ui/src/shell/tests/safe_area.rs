//! What a page draws beside and under the safe area: what scrolls goes on to the screen's edge, and what
//! has focus stays inside.

use super::bar::{console, draw, home};
use super::games::games;
use super::home::{save, settle, with_picture, with_titles};
use super::*;
use crate::library::DecodedPoster;
use crate::screens::home::tests::gallery::{self, Pictures};
use skia_safe::{surfaces, Color};

/// A phone on its side, with its camera at one end and room kept for it at both.
fn on_its_side(mut d: Dump) -> Dump {
    (d.w, d.h, d.scale) = (2868, 1320, Some(2.25));
    (d.insets.left, d.insets.right) = (186.0, 186.0);
    d
}

/// The same phone upright.
fn upright(mut d: Dump) -> Dump {
    (d.w, d.h, d.scale) = (1320, 2868, Some(3.0));
    (d.insets.top, d.insets.bottom) = (186.0, 102.0);
    d
}

/// Home in the layout `page`, or Games as a shelf, over titles whose covers are all one colour.
fn plain(d: &Dump, page: &str) -> (Shell, ConsoleShared) {
    let (mut s, console) = console(home(), 4);
    d.ground(&mut s.settings);
    s.settings.library_view = "shelf".into();
    (s.settings.extra).insert("home_layout".into(), page.into());
    s.sync();
    let titles = gallery::games(&[]);
    s.library.set_games(&s.library.req(), titles.clone());
    for title in titles {
        let mut cover = surfaces::raster_n32_premul((300, 450)).unwrap();
        cover.canvas().clear(Color::MAGENTA);
        let image = cover.image_snapshot();
        // A picture goes to another thread only as the last one that holds it.
        drop(cover);
        s.library
            .push_decoded(title.id, DecodedPoster::new(image).unwrap());
    }
    if page == "shelf" {
        s.switch_tab(Tab::Games);
    }
    (s, console)
}

/// A row of covers goes on through the safe area's sides to the screen's edge: at rest on the right,
/// where it starts on the safe line, and on both sides once it scrolled. What has focus stays between
/// the sides with its ring on every step.
#[test]
fn a_row_goes_on_to_the_screens_edge() {
    let d = on_its_side(Dump::probe((0, 0), None));
    // A tree's places count from the safe area's corner.
    let safe = d.w as f32 - 2.0 * d.insets.left;
    for name in ["rows", "picture", "shelf"] {
        let (mut s, _console) = plain(&d, name);
        settle(&mut s, &d.unseen(), &mut Pictures::default());
        for step in 0..7 {
            let mut surface = d.surface();
            draw(&mut s, &d, &mut surface, 1);
            let on = match s.stack.last() {
                Some(Screen::Home(page)) => page.peek().focused(),
                Some(Screen::Library(page)) => page.peek().focused(),
                _ => None,
            };
            let on = on.expect("a cover has focus").1;
            let ring = crate::render::drawn().into_iter().find(|p| p.shown > 0.0);
            for part in [on, ring.expect("a ring").plate] {
                let inside = 0.0 <= part.left && part.right <= safe;
                assert!(inside, "{name}, step {step}: {part:?}");
            }
            let frame = surface.image_snapshot();
            let frame = frame.peek_pixels().unwrap();
            let is_cover = |x: &i32| {
                let c = frame.get_color((*x, on.center_y() as i32));
                i32::from(c.r().min(c.b())) - i32::from(c.g()) > 60
            };
            // The room between two covers can be at the screen's edge: it is narrower than half of the
            // inset.
            let near = d.insets.left as i32 / 2;
            let first = (0..d.w).find(is_cover).expect("a cover");
            let last = (0..d.w).rev().find(is_cover).expect("a cover");
            assert!(last > d.w - near, "{name}, step {step}: cut at {last}");
            assert!(
                step < 4 || first < near,
                "{name}, step {step}: cut at {first}"
            );
            s.handle_menu(MenuEvent::Move(MenuDir::Right));
            draw(&mut s, &d.unseen(), &mut d.unseen().surface(), 60);
        }
    }
}

/// Each page of covers that goes on past the screen's sides or its foot, for a look, on the phone on its
/// side and upright.
/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_safe_area`.
#[test]
#[ignore]
fn dump_safe_area() {
    let from = || Dump::from_env((0, 0));
    let steps = |s: &mut Shell, d: &Dump, dir, n: usize| {
        for _ in 0..n {
            s.handle_menu(MenuEvent::Move(dir));
            draw(s, &d.unseen(), &mut d.unseen().surface(), 30);
        }
    };
    for (d, name) in [(on_its_side(from()), "side"), (upright(from()), "upright")] {
        for (page, (mut s, _console)) in [
            ("home-rows", with_titles(&d, &[])),
            ("home-picture", with_picture(&d, &[])),
            ("games-shelf", games(&d, 40, "shelf")),
            ("games-grid", games(&d, 40, "grid")),
        ] {
            save(&mut s, &d, &format!("{name}-{page}"));
            let along = match page {
                "games-grid" => MenuDir::Down,
                _ => MenuDir::Right,
            };
            steps(&mut s, &d, along, 6);
            save(&mut s, &d, &format!("{name}-{page}-on"));
        }
    }
}
