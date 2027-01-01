//! How the covers of a page arrive: one after another, once, as the page comes for the first time.

use super::bar::{console, draw, home};
use super::games::{games, tell};
use super::home::{with_picture, with_titles};
use super::*;
use crate::anim::{entrances, EntranceSpec};
use crate::screens::home::tests::gallery;
use crate::screens::library::{Filter, Msg};
use crate::theme::LAYERS;
use std::collections::BTreeMap;

/// Frames in a second here: more than one in each gap between two covers.
const RATE: f64 = 200.0;

/// Where each cover or collection of the page in front is and how strong it is there, by its name.
pub(super) fn covers(s: &Shell) -> BTreeMap<String, (Rect, f32)> {
    let mut tree = s.picture.tree().borrow_mut();
    let around = tree.entered();
    let page = *s.picture.standing().last().unwrap();
    let scope = tree.enter(page);
    let (page, all) = (scope.strength().max(0.001), scope.stand().into_iter());
    let all = all.filter(|c| {
        c.1.contains(':') || ["continue ", "\0deck"].iter().any(|p| c.1.starts_with(p))
    });
    let all = all.map(|(_, name, at, there)| (name, (at, (there / page).min(1.0))));
    let all = all.collect();
    tree.enter(around);
    all
}

/// The next frame of `s`, and its [`covers`].
fn next(s: &mut Shell, d: &Dump) -> BTreeMap<String, (Rect, f32)> {
    draw(s, d, &mut d.surface(), 1);
    covers(s)
}

fn at_rate(s: &mut Shell) {
    s.fake_clock = Some((100.0, 1.0 / RATE));
}

/// In a grid of covers or of collections those of a row follow each other away from the one in focus, and so do the rows. In a
/// row of Home they do so from the one in focus to both sides. All are at rest once the last one can be.
#[test]
fn covers_arrive_one_after_another() {
    let d = Dump::blind((1280, 800), None);
    let mut decks = games(&d, 60, "grid");
    tell(&mut decks.0, Msg::Narrow(Filter::Collections));
    let pages: [(&str, (Shell, ConsoleShared), EntranceSpec); 4] = [
        ("grid", games(&d, 60, "grid"), entrances::GRID),
        ("grid of collections", decks, entrances::GRID),
        ("rows", with_titles(&d, &[]), entrances::CARDS),
        ("picture", with_picture(&d, &[]), entrances::CARDS),
    ];
    for (name, (mut s, _console), spec) in pages {
        at_rate(&mut s);
        // When each cover was half there, and when the first one was to be seen.
        let mut half: BTreeMap<String, usize> = BTreeMap::new();
        let mut first = None;
        let mut at = 0;
        let last = loop {
            let now = next(&mut s, &d);
            for (cover, (_, there)) in &now {
                first = first.or((*there > 0.0).then_some(at));
                if *there >= 0.5 {
                    half.entry(cover.clone()).or_insert(at);
                }
            }
            at += 1;
            let over = first.map(|f| f + ((spec.cap + spec.window) * RATE).ceil() as usize);
            if over.is_some_and(|over| at > over) {
                break now;
            }
            assert!(at < 1000, "{name}: no cover");
        };
        assert!(last.values().all(|c| c.1 > 0.999), "{name}: {last:?}");
        for _ in 0..40 {
            draw(&mut s, &d, &mut d.surface(), 1);
        }
        assert_eq!(covers(&s), last, "{name}: at rest");

        // What shows of each row, from its left.
        let mut rows: BTreeMap<i32, Vec<(f32, usize)>> = BTreeMap::new();
        for (cover, (at, _)) in &last {
            if at.left >= 0.0 && at.right < 1280.0 && at.bottom < 780.0 {
                let row = rows.entry(at.top as i32).or_default();
                row.push((at.left, half[cover]));
            }
        }
        let rows: Vec<Vec<usize>> = rows
            .into_values()
            .map(|mut row| {
                row.sort_by(|a, b| a.0.total_cmp(&b.0));
                row.dedup_by_key(|c| c.0 as i32);
                row.into_iter().map(|c| c.1).collect()
            })
            .collect();
        assert!(rows[0].len() > 2, "{name}: {rows:?}");
        let from = (0..rows[0].len()).min_by_key(|i| rows[0][*i]).unwrap();
        assert_eq!(
            from,
            usize::from(!name.starts_with("grid")),
            "{name}: {rows:?}"
        );
        for row in &rows {
            let (left, right) = row.split_at(from.min(row.len() - 1));
            assert!(left.windows(2).all(|w| w[0] > w[1]), "{name}: {rows:?}");
            assert!(right.windows(2).all(|w| w[0] < w[1]), "{name}: {rows:?}");
        }
        if name.starts_with("grid") {
            let down = rows.windows(2).all(|w| w[0][0] < w[1][0]);
            assert!(rows.len() > 1 && down, "{name}: {rows:?}");
        }
    }
}

/// The covers have arrived. A filter, another order, a step down the page, its other end, pictures that
/// come, and another tab and back show each cover whole and in its size from its first frame on.
#[test]
fn covers_arrive_once() {
    let d = Dump::blind((1280, 800), None);
    let (mut s, _console) = games(&d, 60, "grid");
    // The letters beside a list by name would go with that order, and leave the covers more room.
    s.settings.library_sort = "added".into();
    draw(&mut s, &d, &mut d.surface(), 90);
    type Act = fn(&mut Shell);
    let acts: [(&str, Act); 8] = [
        ("a filter", |s| tell(s, Msg::Narrow(Filter::Favorites))),
        ("no filter", |s| tell(s, Msg::Narrow(Filter::All))),
        ("an order", |s| s.settings.library_sort = String::new()),
        ("down", |s| {
            _ = s.handle_menu(MenuEvent::Move(MenuDir::Down))
        }),
        ("a page", |s| _ = s.handle_menu(MenuEvent::PageForward)),
        ("pictures", |s| gallery::covers(&s.library)),
        ("a tab", |s| _ = s.switch_tab(Tab::Settings)),
        ("back", |s| _ = s.switch_tab(Tab::Games)),
    ];
    for (name, act) in acts {
        act(&mut s);
        let frames: Vec<_> = (0..40).map(|_| next(&mut s, &d)).collect();
        if name == "a tab" {
            continue;
        }
        let size = frames[39].values().next().unwrap().0.width();
        for (i, now) in frames.into_iter().enumerate() {
            for (cover, (at, there)) in now {
                let same = (at.width() - size).abs() < 1.1;
                assert!(there > 0.999 && same, "{name}, {i}: {cover} {at:?} {there}");
            }
        }
    }
}

/// Under Reduce Motion the covers fade in together where they stand.
#[test]
fn covers_only_fade_under_reduce_motion() {
    let d = Dump::blind((1280, 800), None);
    let (mut s, _console) = games(&d, 60, "grid");
    s.settings.reduce_motion = true;
    let mut faded = 0;
    let mut size = None;
    for _ in 0..90 {
        for (at, there) in next(&mut s, &d).into_values() {
            let size = *size.get_or_insert(at.width());
            assert!((at.width() - size).abs() < 1.1);
            faded += usize::from(there > 0.0 && there < 1.0);
        }
    }
    assert!(faded > 50, "{faded}");
    assert!(covers(&s).values().all(|c| c.1 > 0.999));
}

/// A frame in which covers arrive has no more layers than one at rest: one for each cover would be dozens
/// on a page.
#[test]
fn an_arriving_cover_needs_no_layer() {
    let d = Dump::blind((1280, 800), None);
    let pages = [
        ("grid", games(&d, 60, "grid")),
        ("rows", with_titles(&d, &[])),
    ];
    for (name, (mut s, _console)) in pages {
        gallery::covers(&s.library);
        let (mut layers, mut part) = (Vec::new(), 0);
        for _ in 0..90 {
            let was = LAYERS.get();
            let now = next(&mut s, &d);
            layers.push(LAYERS.get() - was);
            part += usize::from(now.values().any(|c| c.1 > 0.0 && c.1 < 1.0));
        }
        assert!(part > 5, "{name}: nothing arrives");
        let most = layers.iter().max().unwrap();
        assert!(*most <= layers[89], "{name}: {layers:?}");
    }
}

/// Titles that a host answers with only after its page has come arrive as well.
#[test]
fn covers_arrive_once_the_titles_are_there() {
    let d = Dump::blind((1280, 800), None);
    for tab in [Tab::Games, Tab::Hosts] {
        let (mut s, _console) = console(home(), 1);
        d.ground(&mut s.settings);
        s.switch_tab(tab);
        draw(&mut s, &d, &mut d.surface(), 120);
        s.library.set_games(&s.library.req(), gallery::games(&[]));
        let part = |now: BTreeMap<_, (Rect, f32)>| now.values().filter(|c| c.1 < 0.999).count();
        let part: usize = (0..60).map(|_| part(next(&mut s, &d))).sum();
        let of = tab == Tab::Games;
        assert!(part > 50 && !covers(&s).is_empty(), "games {of}: {part}");
    }
}

/// While covers arrive, a step goes where it goes once they stand: one that is still low is not under the
/// one beside it.
#[test]
fn a_step_goes_the_same_way_while_covers_arrive() {
    let d = Dump::blind((1280, 800), None);
    type Make = fn(&Dump) -> (Shell, ConsoleShared);
    let make: [(&str, Make); 3] = [
        ("grid", |d| games(d, 60, "grid")),
        ("shelf", |d| games(d, 60, "shelf")),
        ("rows", |d| with_titles(d, &[])),
    ];
    for (name, make) in make {
        for dir in [MenuDir::Up, MenuDir::Down, MenuDir::Left, MenuDir::Right] {
            let to = |from: usize, frames: usize| {
                let (mut s, _console) = make(&d);
                at_rate(&mut s);
                let mut surface = d.surface();
                draw(&mut s, &d, &mut surface, from);
                s.handle_menu(MenuEvent::Move(MenuDir::Right));
                draw(&mut s, &d, &mut surface, frames);
                s.handle_menu(MenuEvent::Move(dir));
                draw(&mut s, &d, &mut surface, 1);
                s.focus_announcement()
            };
            for frames in [1, 20, 40, 60] {
                assert_eq!(to(40, frames), to(400, frames), "{name}, {dir:?}, {frames}");
            }
        }
    }
}
