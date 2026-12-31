//! A row of Settings that is typed into: it goes to the keys and comes back, or stays in its place
//! where the device's own keyboard types.

use super::bar::draw;
use super::shots::focus_row;
use super::title::on_home;
use super::*;
use crate::screens::settings::rows::{RowId, Section};
use crate::textprobe;
use skia_safe::{Contains, RoundOut, Surface};

const ROW: &str = "CustomSize";

/// Settings with focus on Custom size, at rest. `system`: the device's own keyboard types.
fn on_size(d: &Dump, system: bool) -> (Shell, ConsoleShared) {
    let d = &d.unseen();
    let (mut s, console) = on_home(d, &[], false);
    s.settings.show_advanced = true;
    s.device.system_keyboard = system;
    s.switch_tab(Tab::Settings);
    draw(&mut s, d, &mut d.surface(), 40);
    focus_row(&mut s, Section::Display, RowId::CustomSize);
    draw(&mut s, d, &mut d.surface(), 60);
    (s, console)
}

/// Where what is called `id` is drawn.
fn place(s: &Shell, id: &str) -> Option<Rect> {
    let mut tree = s.picture.tree().borrow_mut();
    let around = tree.entered();
    let mut pages = s.picture.standing().iter();
    let found = pages.find_map(|key| {
        let page = tree.enter(*key);
        let all = page.stand();
        all.into_iter().find(|n| n.1 == id).map(|n| n.2)
    });
    tree.enter(around);
    found
}

/// How light the picture is at `x` and `y`, 0–255.
fn light(surface: &mut Surface, x: f32, y: f32) -> i32 {
    let map = surface.peek_pixels().unwrap();
    map.get_color((x as i32, y as i32)).g().into()
}

/// How far two pictures of `on` are apart, all pixels together.
fn apart(was: &[i32], now: &[i32]) -> i32 {
    was.iter().zip(now).map(|(a, b)| (a - b).abs()).sum()
}

fn part(surface: &mut Surface, on: Rect) -> Vec<i32> {
    let on: skia_safe::IRect = on.round_out();
    let all = (on.top..on.bottom).flat_map(|y| (on.left..on.right).map(move |x| (x, y)));
    let map = surface.peek_pixels().unwrap();
    all.map(|at| map.get_color(at).g().into()).collect()
}

/// The row that stands over the keys lies on a blur of the list: no word there has an edge that shows
/// through it, on a pale field and in the reduced interface either.
#[test]
fn an_open_row_covers_the_words_under_it() {
    let d = Dump::probe((1280, 800), None);
    for (palette, reduced) in [("violet", false), ("violet", true), ("paper", false)] {
        let (mut s, _console) = on_size(&d, false);
        let key = s.device.platform.facts().reduce_ui_key;
        s.settings.extra.insert(key.into(), reduced.into());
        s.settings.ui_palette = palette.into();
        s.handle_menu(MenuEvent::Confirm);
        draw(&mut s, &d.unseen(), &mut d.unseen().surface(), 60);
        let mut surface = d.surface();
        textprobe::begin();
        draw(&mut s, &d, &mut surface, 1);
        let row = place(&s, "lifted").expect("over the keys");
        let runs = textprobe::end();
        let under = |r: &&textprobe::Run| r.text == "Automatic" && row.contains(r.on);
        let on = runs.iter().find(under).expect("a value of the list").on;
        // The row's own value stands on the end of it.
        let own = runs
            .iter()
            .find(|r| r.text == "Width")
            .expect("its value")
            .on;
        let wide = (own.left - on.left) as usize - 2;
        assert!(wide > 40, "{own:?} {on:?}");
        let map = part(
            &mut surface,
            Rect::from_xywh(on.left.round(), on.center_y(), wide as f32, 1.0),
        );
        let edge = map.windows(2).map(|w| (w[0] - w[1]).abs()).max();
        assert!(edge.unwrap() <= 6, "{palette} {reduced}: {map:?}");
    }
}

/// The keys stand in the middle of the list that they type into, and its row goes straight up or down to
/// them.
#[test]
fn the_keys_stand_under_the_list_they_are_for() {
    for (size, scale) in [
        ((1280, 800), None),
        ((1920, 1080), None),
        ((900, 800), Some(1.0)),
    ] {
        let d = Dump::probe(size, scale).unseen();
        let (mut s, _console) = on_size(&d, false);
        let middle = place(&s, ROW).unwrap().center_x();
        s.handle_menu(MenuEvent::Confirm);
        for i in 0..40 {
            draw(&mut s, &d, &mut d.surface(), 1);
            let [row, first, last] =
                ["lifted", "key 0 0", "key 0 9"].map(|id| place(&s, id).unwrap());
            for on in [row.center_x(), (first.left + last.right) / 2.0] {
                assert!((on - middle).abs() <= 1.0, "{size:?} {i}: {on} {middle}");
            }
        }
    }
}

/// On a narrow screen they have all of its width but the air at both sides, and on one that is little
/// wider they go no further aside than to that.
#[test]
fn the_keys_stay_on_a_screen_with_no_room_beside_them() {
    for wide in [390, 599, 620, 700, 800] {
        let d = Dump::probe((wide, 800), Some(1.0)).unseen();
        let (mut s, _console) = on_size(&d, false);
        s.handle_menu(MenuEvent::Confirm);
        draw(&mut s, &d, &mut d.surface(), 60);
        let row = place(&s, "lifted").unwrap();
        let wide = wide as f32;
        assert!(row.left >= 16.0 && row.right <= wide - 16.0, "{row:?}");
        if wide < 600.0 {
            assert_eq!((row.left, row.right), (16.0, wide - 16.0));
        }
    }
}

/// The row goes to the keys and home as one piece: it grows and shrinks on its way as far as it has
/// gone, the keys start and end under the screen, the focus plate is on a key and never on the rows
/// between, and the end of the list does not go before the keys are over it.
#[test]
fn a_row_goes_to_its_keys_and_home_in_one_move() {
    let d = Dump::probe((1280, 800), None);
    let (mut s, _console) = on_size(&d, false);
    let mut surface = d.surface();
    draw(&mut s, &d, &mut surface, 1);
    let home = place(&s, ROW).unwrap();
    // The value of the last row that no legend covers.
    let end = Rect::from_xywh(home.right - 80.0, 718.0, 64.0, 24.0);
    let mut was = part(&mut surface, end);
    let bare = *was.iter().min().unwrap();
    let words: i32 = was.iter().map(|px| px - bare).sum();
    let (mut over, mut clear) = (Rect::new_empty(), true);
    for opens in [true, false] {
        s.handle_menu(match opens {
            true => MenuEvent::Confirm,
            false => MenuEvent::Back,
        });
        let mut way = Vec::new();
        for i in 0..32 {
            crate::render::frame_begins();
            draw(&mut s, &d, &mut surface, 1);
            let now = part(&mut surface, end);
            let keys = place(&s, "key 0 0");
            let bare = keys.is_none_or(|key| key.top - 8.0 > end.bottom);
            if std::mem::replace(&mut clear, bare) && bare {
                let gone = apart(&was, &now);
                assert!(gone * 2 < words, "{opens} {i}: {gone} of {words} at once");
            }
            was = now;
            let Some((row, key)) = place(&s, "lifted").zip(keys) else {
                assert!(!opens && i > 5, "{opens} {i}");
                break;
            };
            for plate in crate::render::drawn() {
                let on_keys = plate.shown == 0.0 || plate.rect.top > key.top - 8.0;
                assert!(on_keys, "{opens} {i}: {plate:?} {key:?}");
            }
            way.push((row, key.top));
        }
        let (first, last) = (way[0], way[way.len() - 1]);
        if opens {
            over = last.0;
        }
        let far = |now: f32, from: f32, to: f32| (now - from) / (to - from);
        let gone = |row: Rect| far(row.top, home.top, over.top);
        for (i, (row, _)) in way.iter().enumerate() {
            let grown = far(row.width(), home.width(), over.width());
            assert!((gone(*row) - grown).abs() < 0.03, "{opens} {i}: {row:?}");
        }
        let (row, keys) = if opens { first } else { last };
        assert!(keys > 800.0, "{opens}: they are on the screen at {keys}");
        assert!(gone(row) < 0.15, "{opens}: {row:?}");
    }
}

/// Where the device's keyboard types, the row stays and is as bright as it was in focus all the way: the
/// caret takes over the glass of the plate. The words of the field come in over some frames.
#[test]
fn an_open_row_keeps_its_plate_where_it_stays() {
    let d = Dump::probe((1280, 800), None);
    let (mut s, _console) = on_size(&d, true);
    let mut surface = d.surface();
    draw(&mut s, &d, &mut surface, 1);
    let row = place(&s, ROW).unwrap();
    // How much lighter it is than the row under it, between the words of both.
    let glass = |surface: &mut Surface| {
        let under = light(surface, row.center_x(), row.bottom + 27.0);
        light(surface, row.center_x(), row.center_y()) - under
    };
    let lit = glass(&mut surface);
    let words = Rect::from_xywh(row.right - 80.0, row.center_y() - 10.0, 56.0, 20.0);
    let mut frames = Vec::new();
    for ev in [MenuEvent::Confirm, MenuEvent::Back] {
        s.handle_menu(ev);
        for i in 0..20 {
            draw(&mut s, &d, &mut surface, 1);
            let now = glass(&mut surface);
            assert!((now - lit).abs() * 5 <= lit, "{ev:?} {i}: {lit} {now}");
            frames.push(part(&mut surface, words));
        }
    }
    let [first, open, closed] = [0, 19, 39].map(|i| &frames[i]);
    let (all, first) = (apart(closed, open), apart(closed, first));
    assert!(all > 1000 && first * 2 < all, "{first} of {all}");
}
