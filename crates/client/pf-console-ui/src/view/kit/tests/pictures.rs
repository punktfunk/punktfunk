//! Pictures as a page of titles has them: covers on shelves and in a grid, and the room behind.

use super::*;
use crate::anim::springs;
use crate::art::pictures::{Behind, Named, Wide};
use crate::art::{Pic, Shown};
use crate::render::{Absent, Align, Follow, Look, Mounted, Painter, Pin, ScopeKey};
use crate::theme::{fade, fill, shaded, size, Fonts, Tone, Type};
use crate::view::kit::{
    on_shelf, opened_size, room_size, Cover, Face, Grid, Letters, Room, Shelf, Swatch, Title,
};
use crate::view::SharedTree;
use crate::widgets::framed::{ramp, Badge, Framed, Front, Over, Under, Words, WIDE};
use pf_client_core::library::ArtKind;
use skia_safe::{surfaces, Color};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Names of titles that nobody sells.
pub(crate) const NAMES: [&str; 12] = [
    "Harbour Lights",
    "Northwind Trader",
    "Glass Orchard",
    "Tin Astronaut",
    "Quiet Rivers",
    "The Lamplighter",
    "Paper Dragons",
    "Zero Kelvin",
    "Moss & Iron",
    "Salt Road",
    "Umbra Station",
    "Velvet Engine",
];

/// Picture number `seed`, drawn here: a sky over hills, in two colours of its own.
pub(crate) fn picture(seed: usize, (w, h): (i32, i32)) -> Pic {
    let mut surface = surfaces::raster_n32_premul((w, h)).unwrap();
    let hue = (seed * 67 % 360) as f32;
    let of = |turn: f32, s: f32, v: f32| {
        Color4f::from(skia_safe::HSV::from(((hue + turn) % 360.0, s, v)).to_color(255))
    };
    let (wf, hf) = (w as f32, h as f32);
    let ends = (Point::new(0.0, 0.0), Point::new(wf * 0.3, hf));
    let mut sky = shaded();
    sky.set_shader(ramp(
        ends,
        &[of(0.0, 0.55, 0.45), of(40.0, 0.60, 0.95)],
        None,
    ));
    let c = surface.canvas();
    c.draw_paint(&sky);
    c.draw_circle(
        (wf * 0.66, hf * 0.32),
        hf * 0.12,
        &fill(of(60.0, 0.25, 1.0)),
    );
    for (i, v) in [0.50, 0.32, 0.18].into_iter().enumerate() {
        let i = i as f32;
        let at = Point::new(wf * (0.2 + 0.35 * i), hf * (1.15 + 0.10 * i));
        c.draw_circle(at, wf.max(hf) * 0.45, &fill(of(200.0, 0.6, v)));
    }
    Pic(surface.image_snapshot())
}

/// A name drawn as a logo is: white, with nothing behind it.
pub(crate) fn logo(name: &str) -> Pic {
    let fonts = crate::theme::test_fonts(&[]);
    let style = fonts.at(Type::DISPLAY, 2.0);
    let w = style.measure(name).ceil() as i32;
    let mut surface = surfaces::raster_n32_premul((w, 100)).unwrap();
    style.mid(surface.canvas(), name, 0.0, 50.0, Color::WHITE.into());
    Pic(surface.image_snapshot())
}

pub(crate) fn wide(seed: usize, name: Named) -> Wide {
    Wide {
        picture: picture(seed, (852, 480)),
        name,
    }
}

/// Title number `i`: two titles of each name.
pub(crate) fn title(i: usize) -> Title {
    let of = ["Steam", "GOG", "Heroic"][i % 3];
    Title {
        id: format!("t{i}"),
        name: NAMES[i % NAMES.len()].into(),
        facts: vec![of.into(), format!("{} h played", 3 + i * 7 % 90)],
        pictured: true,
        ..Title::default()
    }
}

pub(crate) fn titles(of: impl IntoIterator<Item = usize>) -> Rc<[Title]> {
    of.into_iter().map(title).collect()
}

/// A cover for each of the first `n` titles.
pub(crate) fn covers(n: usize) -> Shown {
    let own = |i| (format!("t{i}"), picture(i, (200, 300)).0);
    Shown(Rc::new((0..n).map(own).collect::<HashMap<_, _>>()))
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Msg {
    /// Focus is on this title of this row, or left it.
    On(usize, usize),
    Off(usize, usize),
    Pick(usize, usize),
    Letter(usize),
}

/// What a page of titles shows.
#[derive(Clone, PartialEq)]
pub(crate) struct Shows {
    /// Shelves, or the titles of the one grid.
    pub(crate) rows: Vec<Rc<[Title]>>,
    pub(crate) grid: bool,
    pub(crate) covers: Shown,
    pub(crate) wide: Vec<(String, Wide)>,
    pub(crate) on: Option<(usize, usize)>,
    pub(crate) behind: Behind,
    /// Letters beside it: the one it is at, and whether focus jumps along them.
    pub(crate) letters: Option<(usize, bool)>,
}

pub(crate) struct Shop {
    pub(crate) shows: Shows,
    pub(crate) picked: Option<(usize, usize)>,
    /// The letter that was pressed.
    pub(crate) letter: Option<usize>,
}

impl Shop {
    pub(crate) fn new(rows: Vec<Rc<[Title]>>, grid: bool) -> Shop {
        Shop {
            shows: Shows {
                rows,
                grid,
                covers: covers(24),
                wide: Vec::new(),
                on: Some((0, 0)),
                behind: Behind::Nothing,
                letters: None,
            },
            picked: None,
            letter: None,
        }
    }
}

/// A page of them: the room, and over it a scroll with the rows.
#[component]
pub(crate) fn Page(shows: Shows) -> Element {
    let Shows {
        rows,
        grid,
        covers,
        wide,
        on,
        behind,
        letters,
    } = shows;
    let room = behind != Behind::Nothing;
    let row = |(r, titles): (usize, Rc<[Title]>)| {
        let on = on.filter(|on| on.0 == r).map(|on| on.1);
        let (covers, wide) = (covers.clone(), wide.clone());
        let onfocus = move |i| send(Msg::On(r, i));
        let onblur = move |i| send(Msg::Off(r, i));
        let onpick = move |i| send(Msg::Pick(r, i));
        match grid {
            true => rsx! {
                column { key: "{r}", edge: true,
                    Grid { titles, covers, on, onfocus, onblur, onpick }
                }
            },
            false => rsx! {
                Shelf {
                    key: "{r}",
                    id: "row {r}",
                    // Its covers are whole pixels wide at the scale the rules of motion are checked at.
                    height: size::SHELF_OPEN_H,
                    titles, covers, on, wide, onfocus, onblur, onpick,
                    column { height: 30.0, text { style: Type::TILE, tone: Tone::TEXT, "Row {r}" } }
                }
            },
        }
    };
    rsx! {
        column { grow: true, dark: room,
            Room { behind, past: [0.0; 4] }
            scroll { grow: true, follow: Follow::Shown(24.0),
                {rows.into_iter().enumerate().map(row)}
            }
            if let Some((at, jumps)) = letters {
                Letters {
                    letters: ('A'..='Z').map(String::from).collect::<Rc<[String]>>(),
                    at, jumps,
                    onpick: |i| send(Msg::Letter(i)),
                }
            }
        }
    }
}

impl ScreenState for Shop {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::On(r, i) => self.shows.on = Some((r, i)),
            Msg::Off(r, i) if self.shows.on == Some((r, i)) => self.shows.on = None,
            Msg::Off(..) => {}
            Msg::Pick(r, i) => self.picked = Some((r, i)),
            Msg::Letter(i) => self.letter = Some(i),
        }
        Some(MenuPulse::Move)
    }

    fn title(&self) -> String {
        "Titles".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

impl Drawn for Shop {
    type Props = PageProps;
    const COMPONENT: fn(PageProps) -> Element = Page;

    fn props(&self, _: &Ctx) -> PageProps {
        PageProps {
            shows: self.shows.clone(),
        }
    }
}

type Bed = Testbed<Hosted<Shop>>;

fn bed(shop: Shop) -> Bed {
    let mut bed = Testbed::new(Hosted::of(shop), &[]);
    // Under Reduce Motion a cover is as wide as it gets at once.
    bed.jumps = true;
    bed
}

/// Two shelves of forty; the first two titles and the fourth have a wide picture, the third has none.
fn shelves() -> Bed {
    let mut shop = Shop::new(vec![titles(0..40), titles(0..40)], false);
    let named = [Named::Logo(Some(logo("Harbour"))), Named::Set, Named::Drawn];
    let opens = [0, 1, 3].into_iter().zip(named);
    let opens = opens.map(|(i, name)| (format!("t{i}"), wide(i, name)));
    shop.shows.wide = opens.collect();
    bed(shop)
}

fn shows(bed: &mut Bed) -> &mut Shows {
    &mut bed.screen.state_mut().shows
}

fn cover_at(bed: &mut Bed, row: usize, i: usize) -> Rect {
    bed.place(&on_shelf(&format!("row {row}"), &format!("t{i}")))
}

/// The pixel at `at` in the next frame, over black.
fn next(bed: &mut Bed, at: (f32, f32)) -> Color4f {
    bed.surface.canvas().clear(Color::BLACK);
    bed.frames(1);
    let px = bed.surface.peek_pixels().expect("a raster");
    px.get_color((at.0 as i32, at.1 as i32)).into()
}

/// `framed` in 160 by 240 on black, or 16 to 9, with its numbers where they belong: its words, and the
/// pixel at a share of its size.
fn drawn(framed: Framed) -> (Vec<Run>, impl Fn(f32, f32) -> Color4f) {
    let goals = framed.goals();
    drawn_at(framed, &goals)
}

/// The same with its numbers `at` these.
fn drawn_at(framed: Framed, at: &[f64]) -> (Vec<Run>, impl Fn(f32, f32) -> Color4f + use<>) {
    let fonts = crate::theme::test_fonts(&[]);
    let mut surface = surfaces::raster_n32_premul((480, 320)).unwrap();
    surface.canvas().clear(Color::BLACK);
    let (w, h) = if framed.open {
        (240.0 * WIDE, 240.0)
    } else {
        (160.0, 240.0)
    };
    let rect = Rect::from_xywh(10.0, 10.0, w as f32, h);
    let numbers: Vec<_> = at.iter().map(|n| crate::anim::Spring::rest(*n)).collect();
    let look = Look {
        numbers: &numbers,
        ..Look::STILL
    };
    crate::textprobe::begin();
    let canvas = surface.canvas();
    let (ui, picture, framed) = (Frame::default(), framed.picture(), Rc::new(framed));
    Under(framed.clone()).paint(canvas, &ui, &fonts, rect, 1.0, &look);
    picture.paint(canvas, &ui, &fonts, rect, 1.0, &look);
    Over(framed).paint(canvas, &ui, &fonts, rect, 1.0, &look);
    let words = crate::textprobe::end();
    let image = surface.image_snapshot();
    let pixel = move |x: f32, y: f32| {
        let at = (rect.left + x * rect.width(), rect.top + y * rect.height());
        let px = image.peek_pixels().unwrap();
        Color4f::from(px.get_color((at.0 as i32, at.1 as i32)))
    };
    (words, pixel)
}

fn framed(front: Front, wide: Option<Wide>) -> Framed {
    Framed {
        name: NAMES[1].into(),
        facts: Vec::new(),
        front,
        mark: None,
        open: wide.is_some(),
        wide,
        large: false,
        badge: None,
        off: false,
        words: Words::Never,
    }
}

/// A title shows the first of these that it has: its cover, an empty frame for one that is on its way,
/// its name.
#[test]
fn a_cover_falls_back_by_what_its_title_has() {
    let (here, mut t) = (covers(1), title(0));
    assert!(matches!(t.front(&here), Front::Picture(_)));
    assert_eq!(t.front(&Shown::default()), Front::Waits);
    t.pictured = false;
    assert_eq!(t.front(&Shown::default()), Front::Name);

    let (words, at) = drawn(framed(Front::Waits, None));
    assert!(words.is_empty() && at(0.5, 0.5).r == 0.0, "an empty frame");
    let (words, at) = drawn(framed(Front::Name, None));
    assert_eq!(words.len(), 1);
    assert_eq!(words[0].text, NAMES[1]);
    assert!(at(0.5, 0.3).r > 0.0, "the name stands on a face");
    let (words, at) = drawn(framed(pictured(), None));
    assert!(words.is_empty());
    assert!(at(0.5, 0.3).r + at(0.5, 0.3).g > 0.2);
}

/// A title with a mark shows that until its picture is there, whether one is on its way or not, and
/// through the moment in which the picture comes.
#[test]
fn a_mark_stands_in_for_a_picture() {
    let marked = |front, mark: Option<&str>| Framed {
        mark: mark.map(str::to_owned),
        ..framed(front, None)
    };
    let lit = |c: Color4f| c.r + c.g + c.b;
    // The last one's picture has only just come.
    for front in [Front::Waits, Front::Name, pictured()] {
        let (words, at) = drawn_at(marked(front, Some("steam")), &[0.0; 3]);
        assert!(words.is_empty(), "the mark says it");
        let bright = |y: f32| (30..70).any(|x| lit(at(x as f32 / 100.0, y)) > 2.4);
        assert!(bright(0.5) && !bright(0.2));
    }
    let plain = drawn(marked(pictured(), None)).1(0.5, 0.5);
    let (_, at) = drawn(marked(pictured(), Some("steam")));
    assert_eq!(at(0.5, 0.5), plain, "its picture covers the mark");
}

fn pictured() -> Front {
    Front::Picture(picture(3, (200, 300)))
}

/// An open cover says its name once: by its logo, else in type, and never over a picture that has it.
#[test]
fn an_open_cover_says_its_name_once() {
    let black = |name| {
        let mut surface = surfaces::raster_n32_premul((160, 90)).unwrap();
        surface.canvas().clear(Color::BLACK);
        let picture = Pic(surface.image_snapshot());
        framed(pictured(), Some(Wide { picture, name }))
    };
    let mut white = surfaces::raster_n32_premul((40, 10)).unwrap();
    white.canvas().clear(Color::WHITE);
    let (words, at) = drawn(black(Named::Logo(Some(Pic(white.image_snapshot())))));
    assert!(words.is_empty());
    assert!(at(0.08, 0.88).r > 0.95, "the logo is at the lower left");
    assert_eq!(at(0.8, 0.3).r, 0.0, "with nothing else on the picture");
    let (words, _) = drawn(black(Named::Set));
    assert_eq!(words.len(), 1);
    for name in [Named::Logo(None), Named::Drawn] {
        let (words, at) = drawn(black(name));
        assert!(words.is_empty() && at(0.08, 0.88).r == 0.0);
    }
}

/// The badge stands in the upper left corner, on any kind of cover.
#[test]
fn a_badge_stands_on_every_kind() {
    let runs = Badge {
        words: "Running".into(),
        icon: None,
        runs: true,
    };
    for front in [Front::Waits, Front::Name, pictured()] {
        let (words, at) = drawn(Framed {
            badge: Some(runs.clone()),
            ..framed(front, None)
        });
        assert!(words.iter().any(|w| w.text == "Running"));
        // Right of its left end, over the words.
        let green = at(0.12, 0.05);
        assert!(green.g > 0.8 && green.r < 0.4, "{green:?}");
    }
}

/// A picture that is there when the page opens is as strong as its cover from the first frame. One that
/// comes later fades in, and nothing about the page is laid out for it.
#[test]
fn only_a_picture_that_comes_later_fades_in() {
    let mut bed = shelves();
    shows(&mut bed).covers = Shown::default();
    bed.settle();
    let place = cover_at(&mut bed, 0, 3);
    let at = (place.center_x(), place.top + 30.0);
    let empty = next(&mut bed, at);
    shows(&mut bed).covers = covers(24);
    bed.dt = 0.02;
    bed.frames(1);
    let coming = next(&mut bed, at);
    assert_eq!(bed.screen.tree().last().layouts, 0);
    bed.settle();
    let there = next(&mut bed, at);
    let lit = |c: Color4f| c.r + c.g + c.b;
    assert!(
        lit(empty) < lit(coming) && lit(coming) < lit(there),
        "{coming:?}"
    );

    // Over black a cover that has come by some share has that share of each colour.
    let mut bed = shelves();
    bed.dt = 0.02;
    let hue = |c: Color4f| [c.g / c.b, c.r / c.b];
    let mut seen = 0;
    while seen < 5 {
        let now = next(&mut bed, at);
        if now.b > 0.3 * there.b {
            let off = hue(now).into_iter().zip(hue(there));
            assert!(
                off.into_iter().all(|(a, b)| (a - b).abs() < 0.04),
                "{now:?}"
            );
            seen += 1;
        }
    }
}

/// The cover in focus opens to its wide picture and the others move aside; it closes once focus goes to
/// the next one or to another shelf. One without a wide picture stays as it is.
#[test]
fn a_cover_opens_in_focus_and_closes_after_it() {
    let mut bed = shelves();
    bed.settle();
    let open = 240.0 * WIDE as f32;
    let widths = |bed: &mut Bed| [0, 1, 2].map(|i| cover_at(bed, 0, i).width().round());
    assert_eq!(widths(&mut bed), [open.round(), 160.0, 160.0]);
    let (first, next) = (cover_at(&mut bed, 0, 0), cover_at(&mut bed, 0, 1));
    assert_eq!(
        next.left - first.right,
        crate::theme::space::SHELF_GAP as f32
    );
    bed.go(Right);
    bed.settle();
    assert_eq!(widths(&mut bed), [160.0, open.round(), 160.0]);
    bed.go(Right);
    bed.settle();
    assert_eq!(widths(&mut bed), [160.0; 3], "no wide picture, none opens");
    bed.go(Left);
    bed.settle();
    bed.go(Down);
    bed.settle();
    assert_eq!(widths(&mut bed), [160.0; 3], "focus is on another shelf");
    assert_eq!(shows(&mut bed).on.unwrap().0, 1);
}

/// Along a shelf, to the next one and back, no cover jumps and the plate stays on its own.
#[test]
fn covers_move_aside_without_a_jump() {
    let step = |dir: MenuDir| match dir {
        Right => (|b: &mut Bed| _ = b.go(Right)) as fn(&mut Bed),
        Left => |b: &mut Bed| _ = b.go(Left),
        Down => |b: &mut Bed| _ = b.go(Down),
        Up => |b: &mut Bed| _ = b.go(Up),
    };
    Bed::walk(
        shelves,
        90,
        &[Right, Right, Right, Left, Down, Up].map(step),
    );
}

/// A shelf that has no pictures yet opens once they come, and stays where it is.
#[test]
fn a_cover_opens_when_its_picture_comes() {
    let mut bed = shelves();
    let all = std::mem::take(&mut shows(&mut bed).wide);
    bed.settle();
    assert_eq!(cover_at(&mut bed, 0, 0).width(), 160.0);
    let left = cover_at(&mut bed, 0, 0).left;
    shows(&mut bed).wide = all;
    bed.frames(3);
    let now = cover_at(&mut bed, 0, 0);
    assert!(now.width() > 160.0 && now.width() < 400.0, "it is opening");
    bed.settle();
    let now = cover_at(&mut bed, 0, 0);
    assert_eq!((now.left, now.width().round()), (left, 427.0));
}

/// The page draws only what is near: a shelf and a grid of thousands build as much as a short one.
#[test]
fn only_what_is_near_is_built() {
    let built = |bed: &mut Bed| {
        let all = bed.screen.tree().stand().into_iter().map(|s| s.1);
        let titles = all.filter(|name| name.contains('t'));
        titles.collect::<HashSet<_>>().len()
    };
    let mut bed = bed(Shop::new(vec![titles(0..5000)], true));
    bed.settle();
    assert!((12..60).contains(&built(&mut bed)), "{}", built(&mut bed));
    let mut bed = self::bed(Shop::new(vec![titles(0..5000)], false));
    bed.settle();
    for _ in 0..70 {
        bed.go(Right);
        bed.frames(2);
    }
    bed.settle();
    assert_eq!(shows(&mut bed).on, Some((0, 70)));
    let on = cover_at(&mut bed, 0, 70);
    assert!(
        (on.center_x() - 640.0).abs() < 1.0,
        "it is in the middle: {on:?}"
    );
    let next = cover_at(&mut bed, 0, 71);
    assert_eq!(next.left - on.right, crate::theme::space::SHELF_GAP as f32);
    assert!(built(&mut bed) < 70, "{}", built(&mut bed));
}

/// A grid in another order moves its cells there, and focus stays on its title wherever that goes.
#[test]
fn a_sorted_grid_keeps_focus_on_its_title() {
    let make = || {
        let mut shop = Shop::new(vec![titles(0..60)], true);
        shop.shows.on = Some((0, 2));
        bed(shop)
    };
    // Title 2 goes from the first row to the third.
    fn sort(bed: &mut Bed) {
        let order: Vec<usize> = (0..60).map(|i| (i * 7 + 2) % 60).collect();
        let order: Vec<usize> = order[42..].iter().chain(&order[..42]).copied().collect();
        let to = order.iter().position(|t| *t == 2).unwrap();
        let shows = shows(bed);
        shows.rows = vec![titles(order)];
        shows.on = Some((0, to));
    }
    let mut bed = make();
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("t2"));
    let was = bed.place("t2");
    sort(&mut bed);
    bed.frames(1);
    let sets_out = bed.place("t2");
    assert!(
        (sets_out.top - was.top).abs() < 60.0,
        "{was:?} {sets_out:?}"
    );
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("t2"));
    let to = shows(&mut bed).on.unwrap().1;
    assert_eq!((to, shows(&mut bed).rows[0][to].id.as_str()), (18, "t2"));
    assert!(bed.place("t2").top > was.top + 200.0);
    Bed::walk(make, 120, &[sort]);
}

/// Under Reduce Motion a cover is open, and a sorted grid in order, in the frame of the change.
#[test]
fn reduce_motion_places_all_at_once() {
    let mut bed = shelves();
    bed.ui = Frame::new(bed.ui.ink, true, false, 0.0);
    bed.settle();
    bed.go(Right);
    bed.frames(1);
    let widths = [0, 1].map(|i| cover_at(&mut bed, 0, i).width().round());
    assert_eq!(widths, [160.0, 427.0]);
    let mut bed = self::bed(Shop::new(vec![titles(0..60)], true));
    bed.ui = Frame::new(bed.ui.ink, true, false, 0.0);
    bed.settle();
    let was = [0, 1].map(|i| bed.place(&format!("t{i}")));
    shows(&mut bed).rows = vec![titles((0..60).map(|i| i ^ 1))];
    shows(&mut bed).on = Some((0, 1));
    bed.frames(1);
    assert_eq!([1, 0].map(|i| bed.place(&format!("t{i}"))), was);
}

/// A page at rest runs no component and no layout, and asks for no frame.
#[test]
fn a_page_at_rest_costs_nothing() {
    for grid in [false, true] {
        let mut bed = shelves();
        shows(&mut bed).grid = grid;
        shows(&mut bed).rows.truncate(if grid { 1 } else { 2 });
        shows(&mut bed).behind = Behind::Picture(picture(1, (640, 300)), None, ArtKind::Wide);
        bed.settle();
        bed.frames(1);
        assert_eq!(bed.screen.tree().last(), Default::default());
        assert!(!bed.screen.moves());
    }
}

/// The room goes from one title's picture to the next by a fade that never shows what is behind both,
/// and keeps the one it has until the next has come.
#[test]
fn the_room_fades_from_one_picture_to_the_next() {
    let plain = |c: Color| {
        let mut surface = surfaces::raster_n32_premul((64, 36)).unwrap();
        surface.canvas().clear(c);
        Behind::Picture(Pic(surface.image_snapshot()), None, ArtKind::Wide)
    };
    let mut bed = bed(Shop::new(vec![titles(0..3)], false));
    let at = (1200.0, 40.0);
    shows(&mut bed).behind = plain(Color::from_rgb(200, 0, 0));
    let red = next(&mut bed, at);
    assert!(red.r > 0.7, "it is there from the first frame");
    shows(&mut bed).behind = Behind::Waits;
    bed.settle();
    assert_eq!(next(&mut bed, at), red);
    shows(&mut bed).behind = plain(Color::from_rgb(0, 200, 0));
    bed.dt = fade::FIELD / 4.0;
    let mut last = next(&mut bed, at);
    for _ in 0..6 {
        let now = next(&mut bed, at);
        assert!((now.r + now.g - red.r).abs() < 0.03, "{now:?}");
        assert!(now.g > last.g);
        last = now;
    }
    bed.settle();
    assert!(next(&mut bed, at).r == 0.0);
    // The title after that has no picture, and the one after it comes from nothing.
    shows(&mut bed).behind = Behind::Nothing;
    bed.settle();
    assert_eq!(next(&mut bed, at).g, 0.0);
    shows(&mut bed).behind = plain(Color::from_rgb(200, 0, 0));
    bed.frames(1);
    let coming = next(&mut bed, at).r;
    assert!(coming > 0.0 && coming < red.r, "{coming}");
}

/// A press on the cover in focus picks its title, and one on another only brings focus there.
#[test]
fn a_press_picks_only_what_has_focus() {
    let mut bed = shelves();
    bed.settle();
    let third = cover_at(&mut bed, 0, 2).center();
    bed.point(third, PointerKind::Press);
    bed.settle();
    assert_eq!(shows(&mut bed).on, Some((0, 2)));
    assert_eq!(bed.screen.state_mut().picked, None);
    let third = cover_at(&mut bed, 0, 2).center();
    bed.point(third, PointerKind::Press);
    bed.settle();
    assert_eq!(bed.screen.state_mut().picked, Some((0, 2)));
}

/// The large letter stands only while focus jumps, and a press on a small one says which.
#[test]
fn the_letter_shows_while_focus_jumps() {
    let mut bed = bed(Shop::new(vec![titles(0..60)], true));
    let large = |bed: &mut Bed, jumps| {
        shows(bed).letters = Some((2, jumps));
        bed.settle();
        crate::textprobe::begin();
        bed.frames(1);
        let all = crate::textprobe::end();
        let c = all.iter().filter(|r| r.text == "C");
        c.filter(|r| r.y1 - r.y0 > 40.0).count()
    };
    assert_eq!(
        [false, true, false].map(|on| large(&mut bed, on)),
        [0, 1, 0]
    );
    let fifth = Point::new(1260.0, 800.0 / 26.0 * 5.5);
    for (kind, letter) in [(PointerKind::Move, None), (PointerKind::Press, Some(5))] {
        bed.point(fifth, kind);
        bed.frames(1);
        assert_eq!(bed.screen.state_mut().letter, letter);
    }
}

#[component]
fn Small(size: f64, on: bool, off: bool) -> Element {
    let onpick = |on: bool| on.then(|| EventHandler::new(|()| ()));
    rsx! {
        Face { name: "Jonas Reed", accent: "#f2a65a", size, off, onpick: onpick(on) }
        row { fill: true, Swatch { palette: "paper", name: "Paper", off, onpick: onpick(on) } }
    }
}

/// A face says its initials in the size of its circle. Neither it nor a background takes focus unless it
/// can be picked.
#[test]
fn a_face_and_a_background_take_focus_only_to_be_picked() {
    let fonts = crate::theme::test_fonts(&[]);
    let drawn = |size, on, off| {
        let mut host = Host::new(Small);
        let props = SmallProps { size, on, off };
        let (rect, ui) = (Rect::from_wh(400.0, 400.0), Frame::default());
        let canvas = skia_safe::utils::new_null_canvas();
        crate::textprobe::begin();
        let same = |_: &mut Host<SmallProps>, (): ()| props.clone();
        let first = props.clone();
        Host::frame(
            &mut host,
            |h| h,
            first,
            &canvas,
            &ui,
            &fonts,
            rect,
            1.0,
            DT,
            same,
        );
        let words = crate::textprobe::end();
        let stops = host.tree().stops();
        assert_eq!(words[0].text, "JR");
        assert!(words.iter().any(|w| w.text == "Paper"));
        (words[0].x1 - words[0].x0, stops)
    };
    let wide = [size::FACE, size::FACE_SHEET, size::FACE_PAGE].map(|s| drawn(s, true, false));
    assert!(wide.windows(2).all(|w| w[0].0 < w[1].0), "{wide:?}");
    assert_eq!(wide.map(|w| w.1), [2; 3]);
    assert_eq!(drawn(size::FACE, false, false).1, 0);
    assert_eq!(drawn(size::FACE, true, true).1, 0);
}

/// A picture fills any rectangle that its node is drawn in, from a tall one to a wide one, up to its
/// round corners.
#[test]
fn a_picture_fills_whatever_it_is_drawn_in() {
    let mut white = surfaces::raster_n32_premul((30, 40)).unwrap();
    white.canvas().clear(Color::WHITE);
    let shows = framed(Front::Picture(Pic(white.image_snapshot())), None).picture();
    let numbers = [1.0, 0.0, 0.0].map(crate::anim::Spring::rest);
    let look = Look {
        numbers: &numbers,
        ..Look::STILL
    };
    let fonts = crate::theme::test_fonts(&[]);
    for (w, h) in [(40, 200), (200, 200), (300, 40)] {
        let mut surface = surfaces::raster_n32_premul((w, h)).unwrap();
        let canvas = surface.canvas();
        shows.paint(
            canvas,
            &Frame::default(),
            &fonts,
            Rect::from_wh(w as f32, h as f32),
            1.0,
            &look,
        );
        let px = surface.peek_pixels().unwrap();
        for at in [(w / 2, 0), (0, h / 2), (w - 1, h / 2), (w / 2, h - 1)] {
            assert_eq!(px.get_color(at), Color::WHITE, "{at:?} of {w} by {h}");
        }
        assert_eq!(px.get_color((0, 0)).a(), 0, "its corner is round");
    }
}

/// What a screen asks the pictures for is as large as they are drawn.
#[test]
fn pictures_are_asked_for_at_the_size_they_have() {
    assert_eq!(opened_size(240.0, 1.35), [(576, 324), (260, 137)]);
    assert_eq!(room_size(1422.0, 800.0), (1422, 600));
    assert_eq!(room_size(390.0, 844.0), (390, 585));
}

/// A picture of one colour.
fn plain(c: Color) -> Pic {
    let mut surface = surfaces::raster_n32_premul((64, 36)).unwrap();
    surface.canvas().clear(c);
    Pic(surface.image_snapshot())
}

/// A page with a small cover, or one that has a white picture of `kind` as its room.
#[component]
fn Shares(opened: bool, kind: ArtKind, flies_as: String) -> Element {
    let white = plain(Color::WHITE);
    match opened {
        false => rsx! {
            column { grow: true, padding: 100.0,
                Cover { id: "cover", title: title(0), front: Front::Picture(white), height: 90.0, flies_as }
            }
        },
        true => rsx! {
            column { grow: true, Room { behind: Behind::Picture(white, None, kind), past: [0.0; 4], flies_as } }
        },
    }
}

/// The pages that stand, the lowest first.
#[component]
fn Shell(pages: Vec<ScopeKey>) -> Element {
    let pin = Pin {
        x: Align::Fill,
        y: Align::Fill,
        air: 0.0,
    };
    rsx! {
        for page in pages {
            column { key: "{page:?}", pin, mount { scope: Mounted::Whole(page), grow: true } }
        }
    }
}

/// Lays `host` out in `all` with `props`.
fn lay<P: Clone + PartialEq + 'static>(host: &mut Host<P>, props: P, fonts: &Fonts, all: Rect) {
    let (ui, same) = (Frame::default(), props.clone());
    let step = move |_: &mut Host<P>, (): ()| same.clone();
    Host::lay(host, |h| h, props, &ui, fonts, all, 1.0, DT, step);
}

/// How many pictures are in the air at most as a page comes over the one with a closed cover, where its room
/// has the picture of `kind`.
fn flies_into_a_room(kind: ArtKind) -> usize {
    let fonts = crate::theme::test_fonts(&[]);
    let all = Rect::from_wh(400.0, 300.0);
    let tree = SharedTree::default();
    let (mut shell, mut pages) = (Host::new(Shell), [(); 2].map(|()| Host::new(Shares)));
    shell.join(&tree);
    pages.iter_mut().for_each(|page| page.join(&tree));
    let scopes = [pages[0].scope(), pages[1].scope()];
    let mut frame = |standing: usize| {
        crate::render::frame_begins();
        let pages_up = scopes[..standing].to_vec();
        lay(&mut shell, ShellProps { pages: pages_up }, &fonts, all);
        for (i, page) in pages[..standing].iter_mut().enumerate() {
            let props = SharesProps {
                opened: i == 1,
                kind,
                flies_as: "title 0".into(),
            };
            lay(page, props, &fonts, all);
        }
        let canvas = skia_safe::utils::new_null_canvas();
        (shell.tree()).paint(&canvas, &Frame::default(), &fonts, 1.0, DT);
        tree.borrow().in_flight().len()
    };
    (0..3).for_each(|_| _ = frame(1));
    let (k, c) = springs::NAV.kc();
    let away = Absent {
        speed: Speed::Spring(k, c),
        ..Absent::FADED
    };
    tree.borrow_mut().share_pictures(true);
    tree.borrow_mut().enter(scopes[0]).leave(away);
    tree.borrow_mut().enter(scopes[1]).come(away);
    (0..150).map(|_| frame(2)).max().unwrap()
}

/// A cover and a room with the wide picture are two images. Neither turns into the other, though both are said
/// to be of one title.
#[test]
fn a_cover_never_flies_into_a_room() {
    assert_eq!(flies_into_a_room(ArtKind::Wide), 0);
}

/// A tall page has the cover itself as its room, and that is where the cover flies.
#[test]
fn a_cover_flies_into_the_room_that_has_it() {
    assert_eq!(flies_into_a_room(ArtKind::Cover), 1);
}
