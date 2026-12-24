//! A page: a scroll that is drawn past its own ends and goes only as far as it takes.

use super::*;
use crate::blur::{set_style_override, Style};
use crate::widgets::PLATE_AIR;
use MenuDir::{Down, Up};

/// Twenty blocks 50 high, two of them to a line that says it is shown whole, in a page with 40 px
/// over it and 60 under it. A line has a heading 30 high over it, and the first line shows it.
fn page(page: Page) -> (Tree, NodeId) {
    let mut tree = Tree::default();
    let [head, foot] = [40.0, 60.0].map(|h| {
        let n = tree.create(Kind::Column);
        tree.set(n, Attr::Height(Some(h)));
        n
    });
    let scroll = tree.create(Kind::Scroll(Default::default()));
    tree.set(scroll, Attr::Grow(true));
    tree.set(scroll, Attr::Follow(Some(Follow::Shown(10.0))));
    tree.set(scroll, Attr::Page(Some(page)));
    for i in 0..10 {
        let heading = tree.create(Kind::Column);
        tree.set(heading, Attr::Height(Some(30.0)));
        let line = tree.create(Kind::Column);
        tree.set(line, Attr::Whole(Some(if i == 0 { 30.0 } else { 0.0 })));
        for _ in 0..2 {
            let b = block(&mut tree, 50.0);
            tree.append(line, b);
        }
        tree.append(scroll, heading);
        tree.append(scroll, line);
    }
    for n in [head, scroll, foot] {
        tree.append(tree.root(), n);
    }
    (tree, scroll)
}

fn offset(tree: &Tree, scroll: NodeId) -> f32 {
    let Kind::Scroll(s) = &tree.node(scroll).kind else {
        unreachable!()
    };
    s.scroll.destination()
}

/// The view is 200 high: a line and its air stand in it, and the scroll moves only for one that does
/// not. The first line counts with its heading.
#[test]
fn a_page_goes_only_as_far_as_it_takes_to_show_a_line_whole() {
    let (mut tree, scroll) = page(Page::Whole);
    frame_reduced(&mut tree);
    assert_eq!(offset(&tree, scroll), 0.0);
    let mut step = |dir| {
        tree.menu(MenuEvent::Move(dir), &mut |_, _| false);
        frame_reduced(&mut tree);
        offset(&tree, scroll)
    };
    // Lines start at 30, 160 and 290 and are 100 high.
    assert_eq!([(); 4].map(|_| step(Down)), [0.0, 70.0, 70.0, 200.0]);
    assert_eq!([(); 4].map(|_| step(Up)), [150.0, 150.0, 0.0, 0.0]);
    step(Down);
    step(Down);
    tree.leave(&mut |_, _| false);
    frame_reduced(&mut tree);
    assert_eq!(offset(&tree, scroll), 0.0, "focus is elsewhere");
}

/// A node hears how much of it stands above the end of its page, once and whenever that changes.
#[test]
fn a_node_hears_how_much_of_it_shows() {
    let (mut tree, scroll) = page(Page::Whole);
    // The second line, 100 high from 160 down, in a view of 200.
    let line = tree.nodes.child_at_index(scroll, 3).unwrap();
    tree.name(line, 7);
    tree.listen(line, "shows", true);
    let ui = Frame::default().next(Frame::default().ink, true, false, 0.0);
    let hear = |tree: &mut Tree| {
        let mut heard = Vec::new();
        for _ in 0..2 {
            frame_with(tree, (400.0, 300.0), 1.0, &ui, &mut |name, ev| {
                heard.push((name, ev));
                false
            });
        }
        heard
    };
    assert_eq!(hear(&mut tree), [(7, Event::Shows(40.0))]);
    tree.menu(MenuEvent::Move(Down), &mut |_, _| false);
    assert_eq!(hear(&mut tree), []);
    tree.menu(MenuEvent::Move(Down), &mut |_, _| false);
    assert_eq!(hear(&mut tree), [(7, Event::Shows(100.0))]);
}

/// Of a line that has no room the top shows.
#[test]
fn a_page_shows_the_top_of_a_line_longer_than_it_is() {
    let (mut tree, scroll) = page(Page::Whole);
    frame_with(
        &mut tree,
        (400.0, 190.0),
        1.0,
        &Frame::default(),
        &mut |_, _| false,
    );
    for _ in 0..2 {
        tree.menu(MenuEvent::Move(Down), &mut |_, _| false);
    }
    frame(&mut tree);
    frame_at(&mut tree, (400.0, 190.0), 1.0);
    assert_eq!(offset(&tree, scroll), 150.0);
}

/// The rows of `page` that are drawn on, a canvas of 400 by 300 px whole, once it is scrolled to the
/// middle, as the first and the last of them. The page is 50 px in from the canvas's ends.
fn drawn(kind: Page) -> (i32, i32) {
    let (mut tree, scroll) = page(kind);
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
    let rect = Rect::from_ltrb(0.0, 50.0, 400.0, 250.0);
    let ui = Frame::default().next(Frame::default().ink, true, false, 0.0);
    for i in 0..2 {
        FONTS.with(|f| tree.frame(surface.canvas(), &ui, f, rect, 1.0, 0.1, &mut |_, _| false));
        if i == 0 {
            tree.scrolled(scroll).unwrap().scroll.pan(430.0);
        }
    }
    let on = |y: i32| {
        tree.painted()
            .iter()
            .skip(1)
            .any(|r| r.top <= y && y < r.bottom)
    };
    let rows = || (0..300).filter(|y| on(*y));
    (rows().next().unwrap(), rows().next_back().unwrap())
}

/// Its own ends are at 90 and 190. What is drawn under a tray that blurs runs on to both ends of the
/// canvas, but for a page that something is drawn above. Where nothing blurs it starts at its top.
#[test]
fn a_page_is_drawn_to_the_ends_of_the_canvas() {
    assert_eq!(drawn(Page::Whole), (0, 299));
    assert_eq!(drawn(Page::Fades(16.0)), (0, 299));
    assert_eq!(drawn(Page::Below), (88, 299));
    set_style_override(Some(Style::Off));
    assert_eq!(drawn(Page::Whole), (88, 299));
    set_style_override(None);
}

/// At a side of the tree a page shows what lies past that side, a tenth of the width of it: a screen
/// that another pushes away is drawn smaller. At a side of its own it holds the plate's outset.
#[test]
fn a_page_is_not_cut_at_the_side_of_the_tree() {
    let (mut tree, scroll) = page(Page::Whole);
    let sides = |tree: &mut Tree| {
        frame_reduced(tree);
        let cut = tree.places.rect(tree::id(scroll)).unwrap();
        (cut.left, cut.right)
    };
    assert_eq!(sides(&mut tree), (-40.0, 440.0));
    let (row, side) = (tree.create(Kind::Row), tree.create(Kind::Column));
    tree.set(row, Attr::Grow(true));
    tree.set(side, Attr::Width(Some(100.0)));
    tree.insert(scroll, row, false);
    tree.append(row, side);
    tree.append(row, scroll);
    let air = PLATE_AIR as f32;
    assert_eq!(sides(&mut tree), (100.0 - air, 440.0));
}

/// What a sideways scroll holds shows wherever in the page that scroll stands.
#[test]
fn a_sideways_scroll_shows_far_down_a_page() {
    let (mut tree, scroll) = page(Page::Whole);
    let row = tree.create(Kind::Scroll(Default::default()));
    tree.set(row, Attr::Sideways(true));
    let b = block(&mut tree, 50.0);
    tree.set(b, Attr::Width(Some(50.0)));
    tree.set(b, Attr::Id(Some("last".into())));
    tree.append(row, b);
    tree.append(scroll, row);
    tree.focus_on("last", &mut |_, _| false);
    frame_reduced(&mut tree);
    assert!(offset(&tree, scroll) > 900.0, "three screens down");
    assert!(tree.shows().any(|id| id == "last"));
}

/// A page with a carousel of four cards at its top and what it holds else under that.
fn page_under_cards() -> (Tree, NodeId, Vec<NodeId>) {
    let (mut tree, scroll) = page(Page::Whole);
    let row = tree.create(Kind::Scroll(Default::default()));
    tree.set(row, Attr::Sideways(true));
    tree.set(row, Attr::Follow(Some(Follow::Start)));
    let cards = (0..4).map(|_| {
        let card = block(&mut tree, 50.0);
        tree.set(card, Attr::Width(Some(150.0)));
        tree.append(row, card);
        card
    });
    let cards = cards.collect();
    let first = tree.child(scroll, 0);
    tree.insert(first, row, false);
    rest_after(&mut tree, &[]);
    (tree, scroll, cards)
}

/// From a card of a row that has gone along to what stands below and to its right: the plate goes there
/// as it does from the row's first card, with its right side ahead, though the row counts its places
/// from its own start.
#[test]
fn a_plate_leaves_a_row_that_scrolled_the_way_it_goes() {
    let went = |right: &[MenuDir]| -> Vec<Rect> {
        let (mut tree, scroll, cards) = page_under_cards();
        let below = block(&mut tree, 50.0);
        tree.set(below, Attr::Width(Some(150.0)));
        tree.set(below, Attr::Id(Some("below".into())));
        let [line, air] = [Kind::Row, Kind::Column].map(|kind| tree.create(kind));
        tree.set(air, Attr::Width(Some(100.0)));
        tree.append(line, air);
        tree.append(line, below);
        let next = tree.child(scroll, 1);
        tree.insert(next, line, false);
        rest_after(&mut tree, right);
        assert_eq!(tree.on_screen(cards[right.len()]).left, 0.0);
        tree.focus_on("below", &mut |_, _| false);
        let plate = |_| {
            crate::el::frame_begins();
            frame(&mut tree);
            crate::el::drawn()[0].rect
        };
        (0..60).map(plate).collect()
    };
    let (first, second) = (went(&[]), went(&[MenuDir::Right]));
    for (a, b) in first.iter().zip(&second) {
        let off = [
            a.left - b.left,
            a.top - b.top,
            a.right - b.right,
            a.bottom - b.bottom,
        ];
        assert!(off.iter().all(|by| by.abs() < 0.1), "{a:?} and {b:?}");
    }
}

/// A wheel over a carousel and a jump in it go along its cards, though a page runs down around it.
/// Over what listens for a wheel it goes to that, wherever focus is.
#[test]
fn a_wheel_goes_where_the_pointer_is() {
    let (mut tree, scroll, cards) = page_under_cards();
    assert_eq!(tree.focus, Some(cards[0]));
    let line = tree.child(scroll, 2);
    tree.name(line, 7);
    tree.listen(line, "wheel", true);
    frame(&mut tree);
    let mut heard = Vec::new();
    let mut turn = |tree: &mut Tree, y: f64| {
        let wheel = at(100.0, y, PointerKind::Scroll { up: false });
        tree.pointer(wheel, &mut |name, ev| {
            heard.push((name, ev));
            name == 7
        });
        tree.focus
    };
    // The page starts at 40, the cards end at 90, and the line starts at 120.
    assert_eq!(turn(&mut tree, 60.0), Some(cards[1]));
    assert_eq!(turn(&mut tree, 150.0), Some(cards[1]), "the line's own");
    assert_eq!(heard, [(7, Event::Wheel(1))]);
    tree.menu(MenuEvent::JumpForward, &mut |_, _| false);
    assert_eq!(tree.focus, Some(cards[3]));
}

/// What a wheel or a trackpad brought under the pointer does not take focus, until the pointer goes
/// elsewhere.
#[test]
fn a_wheel_keeps_focus_from_what_comes_under_the_pointer() {
    let (mut tree, _, cards) = page_under_cards();
    let turn = at(200.0, 60.0, PointerKind::Scroll { up: false });
    tree.pointer(turn, &mut |_, _| false);
    rest_after(&mut tree, &[]);
    for (x, on) in [(200.0, 1), (205.0, 1), (220.0, 2)] {
        tree.pointer(at(x, 60.0, PointerKind::Move), &mut |_, _| false);
        assert_eq!(tree.focus, Some(cards[on]), "{x}");
    }
    let drag = at(20.0, 60.0, PointerKind::PanStart { horizontal: false });
    tree.pan(drag, &mut |_, _| false);
    tree.pointer(at(20.0, 60.0, PointerKind::Move), &mut |_, _| false);
    assert_eq!(tree.focus, Some(cards[2]), "the drag's place");
}

/// Focus is where a finger leaves a page that it leads in: once that rests, it is on the first target
/// that shows whole, unless what had it is still in view. Nothing scrolls for it. A row counts by the
/// card it stands on, and a drag across no row moves nothing.
#[test]
fn focus_goes_to_what_a_finger_brought_into_view() {
    let (mut tree, scroll, cards) = page_under_cards();
    tree.set(scroll, Attr::Led(true));
    tree.menu(MenuEvent::Move(MenuDir::Right), &mut |_, _| false);
    rest_after(&mut tree, &[]);
    let drag = |tree: &mut Tree, horizontal: bool, kind: PointerKind| {
        for kind in [
            PointerKind::PanStart { horizontal },
            kind,
            PointerKind::Fling { vx: 0.0, vy: 0.0 },
        ] {
            assert!(tree.pan(at(100.0, 200.0, kind), &mut |_, _| false));
        }
        let first = tree.focus;
        rest_after(tree, &[]);
        let offset = tree.scrolled(scroll).unwrap().scroll.offset;
        (first, offset, tree.focus.unwrap())
    };
    let up = |dy| PointerKind::Pan { dx: 0.0, dy };
    let line = |tree: &Tree, i, b| tree.child(tree.child(scroll, i), b);
    // The cards are 50 high. The first line starts at 80 and its blocks are 50 high each.
    let (held, first) = (Some(cards[1]), line(&tree, 2, 0));
    let second = line(&tree, 2, 1);
    assert_eq!(drag(&mut tree, false, up(-20.0)), (held, 20.0, cards[1]));
    assert_eq!(drag(&mut tree, false, up(-20.0)), (held, 40.0, first));
    let held = Some(first);
    assert_eq!(drag(&mut tree, false, up(-60.0)), (held, 100.0, first));
    assert_eq!(drag(&mut tree, false, up(-10.0)), (held, 110.0, second));
    let held = Some(second);
    let side = PointerKind::Pan { dx: 90.0, dy: 0.0 };
    assert_eq!(drag(&mut tree, true, side), (held, 110.0, second));
    tree.menu(MenuEvent::Move(Down), &mut |_, _| false);
    rest_after(&mut tree, &[]);
    let far = drag(&mut tree, false, up(400.0));
    assert_eq!((far.1, far.2), (0.0, cards[1]));
    // A step while the page flies on has the last word.
    let fling = PointerKind::Fling {
        vx: 0.0,
        vy: -3000.0,
    };
    for kind in [PointerKind::PanStart { horizontal: false }, fling] {
        tree.pan(at(100.0, 200.0, kind), &mut |_, _| false);
    }
    (0..6).for_each(|_| frame(&mut tree));
    tree.menu(MenuEvent::Move(MenuDir::Right), &mut |_, _| false);
    rest_after(&mut tree, &[]);
    assert_eq!(tree.focus, Some(cards[2]));
}

/// A finger parks a page where it lets go. The next step shows focus again, one that finds nothing
/// that way too, and so does focus that goes elsewhere.
#[test]
fn a_refused_step_brings_a_parked_page_back_to_focus() {
    let (mut tree, scroll) = page(Page::Whole);
    frame_reduced(&mut tree);
    let park = |tree: &mut Tree| {
        tree.scrolled(scroll).unwrap().follow = false;
        tree.scrolled(scroll).unwrap().scroll.jump(600.0);
        frame_reduced(tree);
        assert_eq!(offset(tree, scroll), 600.0);
    };
    for steer in [
        |tree: &mut Tree| {
            tree.menu(MenuEvent::Move(MenuDir::Left), &mut |_, _| false);
        },
        |tree: &mut Tree| tree.refuse(MenuDir::Up),
        |tree: &mut Tree| tree.leave(&mut |_, _| false),
    ] {
        park(&mut tree);
        steer(&mut tree);
        frame_reduced(&mut tree);
        assert_eq!(offset(&tree, scroll), 0.0);
    }
}

/// A step while a page flies takes that over: it goes on as fast as it flew, and turns to what has
/// focus from the step's own frame on.
#[test]
fn a_step_takes_over_a_page_that_flies() {
    let (mut tree, scroll) = page(Page::Whole);
    rest_after(&mut tree, &[]);
    let fling = PointerKind::Fling {
        vx: 0.0,
        vy: -3000.0,
    };
    for kind in [PointerKind::PanStart { horizontal: false }, fling] {
        tree.pan(at(100.0, 150.0, kind), &mut |_, _| false);
    }
    let offset = |t: &mut Tree| t.scrolled(scroll).unwrap().scroll.offset;
    let step = |tree: &mut Tree| {
        let was = offset(tree);
        frame(tree);
        offset(tree) - was
    };
    (0..6).for_each(|_| frame(&mut tree));
    let flew = step(&mut tree);
    assert!(flew > 30.0, "{flew}");
    tree.menu(MenuEvent::Move(Down), &mut |_, _| false);
    // The page hears of a step at the end of the step's own frame.
    step(&mut tree);
    let (first, second) = (step(&mut tree), step(&mut tree));
    assert!((0.0..flew).contains(&first), "{flew} then {first}");
    assert!(second < 0.0, "it turns: {first} then {second}");
    rest_after(&mut tree, &[]);
    assert_eq!(offset(&mut tree), 0.0);
}

/// A page that loses most of what it holds never shows nothing: it stands at its new end at once. One
/// that loses little springs back there, and rests at that end.
#[test]
fn a_page_that_gets_much_shorter_still_shows_something() {
    for (keeps, max, springs) in [(4, 60.0, false), (19, 1_000.0, true)] {
        let (mut tree, scroll) = page(Page::Whole);
        frame_reduced(&mut tree);
        rest_after(&mut tree, &[Down; 19]);
        assert_eq!(offset(&tree, scroll), 1_100.0);
        let past = |i| tree.child(scroll, i);
        let gone: Vec<_> = (keeps..20).map(past).collect();
        gone.into_iter().for_each(|n| tree.remove(n));
        frame(&mut tree);
        let s = tree.scrolled(scroll).unwrap().scroll;
        assert_eq!(s.offset > max, springs, "{}", s.offset);
        rest_after(&mut tree, &[]);
        assert_eq!(offset(&tree, scroll), max);
    }
}

/// Focus that comes from elsewhere, once a finger lifts, leaves the page where that put it. A step
/// into the page has it show what gets focus.
#[test]
fn focus_from_elsewhere_leaves_a_page_where_a_finger_parked_it() {
    for (parked, stands) in [(true, 60.0), (false, 0.0)] {
        let (mut tree, scroll) = page(Page::Whole);
        let block = tree.child(tree.child(scroll, 1), 0);
        tree.set(block, Attr::Id(Some("first".into())));
        frame_reduced(&mut tree);
        tree.leave(&mut |_, _| false);
        let s = tree.scrolled(scroll).unwrap();
        (s.follow, s.scroll.offset) = (!parked, 60.0);
        tree.focus_on("first", &mut |_, _| false);
        frame_reduced(&mut tree);
        assert_eq!(offset(&tree, scroll), stands);
    }
}

/// A target is drawn where it stands on screen, all of it where a part shows. What the page has
/// scrolled away is drawn nowhere.
#[test]
fn a_target_is_drawn_where_any_of_it_shows() {
    let (mut tree, scroll) = page(Page::Below);
    tree.set(scroll, Attr::Id(Some("page".into())));
    for (i, name) in ["first", "second"].into_iter().enumerate() {
        let line = tree.child(scroll, 1);
        let block = tree.child(line, i);
        tree.set(block, Attr::Id(Some(name.into())));
    }
    frame_reduced(&mut tree);
    let first = Rect::from_xywh(0.0, 70.0, 400.0, 50.0);
    assert_eq!(tree.drawn("first"), Some(first));
    assert_eq!(tree.offset("page"), Some(0.0));
    let s = tree.scrolled(scroll).unwrap();
    s.follow = false;
    s.scroll.jump(100.0);
    frame_reduced(&mut tree);
    assert_eq!(tree.offset("page"), Some(100.0));
    let second = Rect::from_xywh(0.0, 20.0, 400.0, 50.0);
    assert_eq!(
        (tree.drawn("first"), tree.drawn("second")),
        (None, Some(second))
    );
}
