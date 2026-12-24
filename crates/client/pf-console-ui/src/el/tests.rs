use super::*;
use crate::pointer::{Pointer, PointerKind};
use crate::theme::Frame as Ui;
use std::cell::RefCell;

mod in_window;

fn canvas() -> skia_safe::Surface {
    skia_safe::surfaces::raster_n32_premul((1280, 800)).expect("raster surface")
}

/// Rows laid out the way `MenuList` builds them: a gap apart, a header band above a
/// sectioned row, `ROW_MAX_W` wide and centred. The gap and band here are this test's own.
#[test]
fn a_menu_column_lays_out_the_list_rhythm() {
    let (row_h, gap, header_h, max_w) = (50.0, 6.0, 34.0, 620.0);
    let headed = [false, false, true, false, true];
    let list = Id::new("list", 0);
    let root = El::scroll(list, Axis::Vertical)
        .gap(gap)
        .style(|s| s.align_items = taffy::AlignItems::CENTER)
        .children(headed.iter().enumerate().map(|(i, &h)| {
            let row = El::paint(|_, _| {})
                .id(Id::new("row", i))
                .size(max_w, row_h);
            match h {
                true => El::column().child(El::column().height(header_h)).child(row),
                false => row,
            }
        }));
    let mut tree = Tree::new();
    let frame = tree.layout(root, Rect::from_xywh(0.0, 100.0, 1280.0, 600.0));
    let tops: Vec<f32> = (0..headed.len())
        .map(|i| frame.rect(Id::new("row", i)).unwrap().top - 100.0)
        .collect();
    assert_eq!(tops, [0.0, 56.0, 146.0, 202.0, 292.0]);
    let r = frame.rect(Id::new("row", 0)).unwrap();
    assert_eq!(
        (r.left, r.width(), r.height()),
        ((1280.0 - max_w) / 2.0, max_w, row_h)
    );
    // Content ends at the last row; it fits, so nothing scrolls.
    assert_eq!(frame.scroll(list).map(|(_, max)| max), Some(0.0));
}

fn tall_list<'a>(id: Id, rows: usize, drawn: &'a RefCell<Vec<usize>>) -> El<'a> {
    El::scroll(id, Axis::Vertical)
        .gap(10.0)
        .children((0..rows).map(move |i| {
            El::paint(move |_, _| drawn.borrow_mut().push(i))
                .id(Id::new("row", i))
                .height(90.0)
        }))
}

#[test]
fn a_scroll_offsets_clips_and_hit_tests_its_children() {
    let list = Id::new("list", 0);
    let drawn = RefCell::new(Vec::new());
    let mut surface = canvas();
    let mut tree = Tree::new();
    let view = Rect::from_xywh(0.0, 0.0, 400.0, 300.0);
    // 20 rows at a 100 px pitch, 300 px of viewport.
    let frame = tree.layout(tall_list(list, 20, &drawn), view);
    assert_eq!(frame.scroll(list).map(|(_, max)| max), Some(1690.0));
    tree.paint(surface.canvas(), &Ui::default(), frame);
    assert_eq!(*drawn.borrow(), [0, 1, 2]);
    assert_eq!(tree.hit(10.0, 150.0), Some(Id::new("row", 1)));
    // The gap between rows belongs to the viewport, not a row.
    assert_eq!(tree.hit(10.0, 95.0), Some(list));

    tree.set_offset(list, 250.0);
    drawn.borrow_mut().clear();
    let frame = tree.layout(tall_list(list, 20, &drawn), view);
    tree.paint(surface.canvas(), &Ui::default(), frame);
    assert_eq!(*drawn.borrow(), [2, 3, 4, 5]);
    assert_eq!(tree.rect(Id::new("row", 2)).map(|r| r.top), Some(-50.0));
    // Row 2 hangs above the viewport: the part outside is not hittable.
    assert_eq!(tree.hit(10.0, -10.0), None);
    assert_eq!(tree.hit(10.0, 10.0), Some(Id::new("row", 2)));

    // Content shrank under the offset: it clamps to the new end.
    tree.set_offset(list, 5000.0);
    let frame = tree.layout(tall_list(list, 5, &drawn), view);
    tree.paint(surface.canvas(), &Ui::default(), frame);
    assert_eq!(tree.offset(list), 190.0);
}

/// 2000 items at a 100 px pitch; `built` records which ones were made.
fn grid(list: Id, built: &RefCell<Vec<usize>>) -> El<'_> {
    El::scroll(list, Axis::Vertical).child(El::virtual_list(
        Axis::Vertical,
        2000,
        90.0,
        10.0,
        move |i| {
            built.borrow_mut().push(i);
            El::row().child(El::paint(|_, _| {}).id(Id::new("cell", i)).width(50.0))
        },
    ))
}

#[test]
fn a_virtual_list_builds_only_what_is_in_view() {
    let list = Id::new("grid", 0);
    let built = RefCell::new(Vec::new());
    let mut tree = Tree::new();
    let view = Rect::from_xywh(0.0, 0.0, 400.0, 800.0);
    let frame = tree.layout(grid(list, &built), view);
    assert_eq!(
        frame.scroll(list).map(|(_, max)| max),
        Some(199_990.0 - 800.0)
    );
    // 800 px of viewport plus 400 px of overscan below it: items 0..12.
    assert_eq!(*built.borrow(), (0..12).collect::<Vec<_>>());
    assert_eq!(
        frame.rect(Id::new("cell", 3)),
        Some(Rect::from_xywh(0.0, 300.0, 50.0, 90.0))
    );

    tree.set_offset(list, 100_000.0);
    built.borrow_mut().clear();
    let frame = tree.layout(grid(list, &built), view);
    // 400 px of overscan each side of 100 000..100 800.
    assert_eq!(*built.borrow(), (996..1012).collect::<Vec<_>>());
    let mut surface = canvas();
    tree.paint(surface.canvas(), &Ui::default(), frame);
    assert_eq!(tree.rect(Id::new("cell", 1000)).map(|r| r.top), Some(0.0));
    assert_eq!(tree.hit(10.0, 5.0), Some(Id::new("cell", 1000)));
}

/// Layout and paint 20 rows at a 100 px pitch in a 300 px viewport.
fn frame_of(tree: &mut Tree, list: Id) {
    let drawn = RefCell::new(Vec::new());
    let frame = tree.layout(
        tall_list(list, 20, &drawn),
        Rect::from_xywh(0.0, 0.0, 400.0, 300.0),
    );
    tree.paint(canvas().canvas(), &Ui::default(), frame);
}

fn run(tree: &mut Tree, list: Id, seconds: f32) {
    for _ in 0..(seconds * 120.0) as usize {
        tree.tick(1.0 / 120.0);
        frame_of(tree, list);
    }
}

#[test]
fn a_pan_follows_the_finger_and_rubber_bands_past_an_end() {
    let list = Id::new("list", 0);
    let mut tree = Tree::new();
    frame_of(&mut tree, list);
    assert_eq!(tree.scroll_at(10.0, 150.0, Axis::Vertical), Some(list));
    assert_eq!(tree.scroll_at(10.0, 150.0, Axis::Horizontal), None);

    tree.pan(list, 100.0);
    assert_eq!(tree.offset(list), 100.0);
    tree.pan(list, -150.0);
    assert_eq!(tree.offset(list), -50.0, "in range, one to one");
    tree.pan(list, -50.0);
    let stretched = tree.offset(list);
    assert!(
        (-70.0..-55.0).contains(&stretched),
        "past the top it lags: {stretched}"
    );
    // Held past the end, layout leaves it there.
    frame_of(&mut tree, list);
    assert_eq!(tree.offset(list), stretched);
    assert!(tree.moving(list));

    tree.release(list, 0.0);
    run(&mut tree, list, 1.0);
    assert_eq!(tree.offset(list), 0.0, "springs back to the top");
    assert!(!tree.moving(list));
}

/// Content that gets shorter while a scroll glides over what goes takes the scroll back with it, to
/// where the content ends at last.
#[test]
fn an_end_that_moves_in_springs_a_glide_back() {
    let mut s = scroll::Scroll::default();
    s.lay_out(Axis::Horizontal, 100.0, 200.0);
    let (mut was, mut step) = (0.0, 0.0);
    for f in 0..1000 {
        s.follow(150.0_f32.min(s.max), false);
        s.tick(0.001);
        s.clamp();
        s.max = (200.0 - f as f32).max(0.0);
        let now = s.offset - was;
        assert!((now - step).abs() < 0.5, "{f}: {step} to {now}");
        (was, step) = (s.offset, now);
    }
    assert_eq!((s.offset, s.moving()), (0.0, false));
}

/// Past an end that came nearer it goes to where focus has it, and does not stop at that end first.
#[test]
fn a_scroll_past_its_end_goes_where_it_is_asked() {
    let mut s = scroll::Scroll::default();
    s.lay_out(Axis::Horizontal, 100.0, 200.0);
    s.follow(200.0, true);
    s.max = 120.0;
    for f in 0..1000 {
        let was = s.offset;
        s.tick(0.001);
        s.clamp();
        s.follow(40.0, false);
        assert_eq!(s.destination(), 40.0);
        let stands = s.offset >= was && (60.0..190.0).contains(&was);
        assert!(!stands, "{f}: at {was}");
    }
    assert_eq!((s.offset, s.moving()), (40.0, false));
}

#[test]
fn a_fling_decays_to_a_stop_and_bounces_off_an_end() {
    let list = Id::new("list", 0);
    let mut tree = Tree::new();
    frame_of(&mut tree, list);
    tree.release(list, 1000.0);
    run(&mut tree, list, 3.0);
    // ∫ 1000·e^(−t/0.4) until it drops under 20 px/s: 0.4 × 1000 × 0.98.
    let travel = tree.offset(list);
    assert!((370.0..400.0).contains(&travel), "{travel}");
    assert!(!tree.moving(list));

    tree.set_offset(list, 1600.0);
    frame_of(&mut tree, list);
    tree.release(list, 3000.0);
    let mut furthest = 0.0f32;
    for _ in 0..360 {
        tree.tick(1.0 / 120.0);
        frame_of(&mut tree, list);
        furthest = furthest.max(tree.offset(list));
    }
    assert!(furthest > 1690.0, "overshoots the end: {furthest}");
    assert!(furthest < 1690.0 + 150.0, "but not by a screen: {furthest}");
    assert_eq!(tree.offset(list), 1690.0);
    assert!(!tree.moving(list));
}

#[test]
fn ids_are_stable_and_distinct() {
    assert_eq!(Id::new("row", 3), Id::new("row", 3));
    assert_ne!(Id::new("row", 3), Id::new("row", 4));
    assert_ne!(Id::new("row", 3), Id::new("tab", 3));
}

/// Focus moving between two trees glides from where the plate left, whichever tree paints
/// first, and the plate that left hides as the other takes over.
#[test]
fn the_plate_glides_between_trees() {
    for upper_first in [true, false] {
        let mut surface = canvas();
        let (mut upper, mut lower) = (Tree::new(), Tree::new());
        let lower_rect = Rect::from_xywh(400.0, 500.0, 100.0, 60.0);
        let mut ui = Ui::default();
        let mut frame = |upper: &mut Tree, lower: &mut Tree, s: &mut skia_safe::Surface| {
            ui = ui.next(ui.ink, false, false, 0.0);
            let ui = &ui;
            let paint = |t: &mut Tree, el: El<'_>, s: &mut skia_safe::Surface| {
                let root = El::column().child(el);
                let f = t.layout(root, Rect::from_xywh(0.0, 0.0, 1280.0, 800.0));
                t.paint_focus(s.canvas(), ui, f, 1.0, 1.0 / 120.0);
            };
            if upper_first {
                paint(upper, target("up", 0, card(0)), s);
                paint(lower, target("low", 0, lower_rect), s);
            } else {
                paint(lower, target("low", 0, lower_rect), s);
                paint(upper, target("up", 0, card(0)), s);
            }
        };
        upper.set_focus(Some(Id::new("up", 0)));
        lower.set_focus(None);
        for _ in 0..40 {
            frame(&mut upper, &mut lower, &mut surface);
        }
        assert_eq!(upper.plate_rect().map(|p| p.0.left), Some(0.0));
        upper.set_focus(None);
        lower.set_focus(Some(Id::new("low", 0)));
        frame(&mut upper, &mut lower, &mut surface);
        frame(&mut upper, &mut lower, &mut surface);
        let left = lower.plate_rect().map(|p| p.0.left);
        assert!(
            left.is_some_and(|l| l < 100.0),
            "starts where the other plate left, not on its target: {left:?} ({upper_first})"
        );
        // Painting first, the plate that left learns of it a frame later.
        frame(&mut upper, &mut lower, &mut surface);
        assert_eq!(upper.plate_rect(), None, "the plate that left hides");
        for _ in 0..240 {
            frame(&mut upper, &mut lower, &mut surface);
        }
        assert_eq!(
            lower.plate_rect().map(|p| p.0.left),
            Some(400.0),
            "and lands"
        );
    }
}

fn target<'a>(name: &str, i: usize, r: Rect) -> El<'a> {
    El::paint(|_, _| {})
        .id(Id::new(name, i))
        .focusable(8.0)
        .place(r)
}

fn card(i: usize) -> Rect {
    Rect::from_xywh(i as f32 * 120.0, 0.0, 100.0, 60.0)
}

/// A row of three over a lone target under the third, painted once so focus has rects.
fn shelf(tree: &mut Tree, surface: &mut skia_safe::Surface) {
    let row = El::column()
        .id(Id::new("row", 0))
        .group(Group::Row)
        .children((0..3).map(|i| target("card", i, card(i))));
    let root = El::column()
        .child(row.place(Rect::from_xywh(0.0, 0.0, 340.0, 60.0)))
        .child(target(
            "below",
            0,
            Rect::from_xywh(240.0, 120.0, 100.0, 60.0),
        ))
        .child(target("far", 0, Rect::from_xywh(0.0, 400.0, 100.0, 60.0)));
    let frame = tree.layout(root, Rect::from_xywh(0.0, 0.0, 600.0, 600.0));
    tree.paint(surface.canvas(), &Ui::default(), frame);
}

#[test]
fn focus_moves_by_geometry_overlap_first() {
    use pf_client_core::menu_nav::MenuDir::*;
    let mut surface = canvas();
    let mut tree = Tree::new();
    shelf(&mut tree, &mut surface);
    tree.set_focus(Some(Id::new("card", 0)));
    assert_eq!(tree.move_focus(Right), Some(Id::new("card", 1)));
    assert_eq!(tree.move_focus(Left), Some(Id::new("card", 0)));
    assert_eq!(tree.move_focus(Left), None, "nothing is left of the first");
    assert_eq!(tree.focus(), Some(Id::new("card", 0)));
    // "below" is nearer, but only "far" shares the first card's columns.
    assert_eq!(tree.move_focus(Down), Some(Id::new("far", 0)));
}

#[test]
fn a_group_hands_focus_back_to_the_child_it_left() {
    use pf_client_core::menu_nav::MenuDir::*;
    let mut surface = canvas();
    let mut tree = Tree::new();
    shelf(&mut tree, &mut surface);
    tree.set_focus(Some(Id::new("card", 0)));
    tree.set_focus(Some(Id::new("below", 0)));
    // Straight up is card 2; the row remembers card 0.
    assert_eq!(tree.move_focus(Up), Some(Id::new("card", 0)));
    tree.set_focus(Some(Id::new("card", 2)));
    assert_eq!(tree.move_focus(Down), Some(Id::new("below", 0)));
}

#[test]
fn the_plate_travels_lands_and_settles() {
    use pf_client_core::menu_nav::MenuDir::*;
    let mut surface = canvas();
    let mut tree = Tree::new();
    let ui = &Ui::default();
    let draw_in = |tree: &mut Tree, surface: &mut skia_safe::Surface, ui: &Ui| {
        let root = El::column().children((0..3).map(|i| target("card", i, card(i))));
        let frame = tree.layout(root, Rect::from_xywh(0.0, 0.0, 600.0, 600.0));
        tree.paint_focus(surface.canvas(), ui, frame, 1.0, 1.0 / 120.0);
    };
    let draw = |tree: &mut Tree, surface: &mut skia_safe::Surface| draw_in(tree, surface, ui);
    tree.set_focus(Some(Id::new("card", 0)));
    draw(&mut tree, &mut surface);
    assert_eq!(
        tree.plate_rect(),
        None,
        "waits a frame for a plate leaving another tree"
    );
    draw(&mut tree, &mut surface);
    assert_eq!(
        tree.plate_rect().map(|p| p.0.left),
        Some(0.0),
        "none left, so it starts on its target"
    );
    tree.move_focus(Right);
    draw(&mut tree, &mut surface);
    let left = tree.plate_rect().unwrap().0.left;
    assert!(
        left > 0.0 && left < 120.0,
        "moves the frame focus does: {left}"
    );
    let mut peak = 0.0f32;
    for _ in 0..240 {
        draw(&mut tree, &mut surface);
        peak = peak.max(tree.plate_rect().unwrap().0.left);
    }
    assert!(peak > 120.0, "overshoots a little: {peak}");
    assert_eq!(tree.plate_rect().unwrap().0.left, 120.0);
    assert!(!tree.plate_busy(), "the landing wobble has settled");

    let reduced = Ui {
        reduce_motion: true,
        ..Ui::default()
    };
    tree.move_focus(Right);
    draw_in(&mut tree, &mut surface, &reduced);
    assert_eq!(
        tree.plate_rect().unwrap().0.left,
        240.0,
        "jumps under Reduce Motion"
    );
    assert!(tree.plate_busy(), "and fades in");
}

/// A plate sent back while it is still stretched turns round where it is drawn: over the turn no
/// side of it jumps, or changes its speed by more than a spring can.
#[test]
fn a_plate_turns_round_where_it_is_drawn() {
    const DT: f64 = 0.001;
    let ui = Ui::default();
    let mut plate = Plate::default();
    let mut to = |i: usize, frames: usize| -> Vec<[f32; 4]> {
        let mut step = |_| {
            plate.step(Id::new("card", i), card(i), 14.0, DT, None, (0.0, 0.0), &ui);
            let r = plate.rect().expect("a plate").0;
            [r.left, r.top, r.right, r.bottom]
        };
        (0..frames).map(&mut step).collect()
    };
    to(0, 2);
    let mut sides = to(2, 60);
    sides.extend(to(0, 60));
    // 240 px at the stiffest edge's 1200 per second squared is 0.3 px a frame for each frame.
    for s in sides.windows(3) {
        for (a, (b, c)) in s[0].iter().zip(s[1].iter().zip(s[2])) {
            let jolt = ((c - b) - (b - a)).abs();
            assert!(jolt < 1.0, "{jolt} px in {s:?}");
        }
    }
}

/// A tree drawn further down than before takes its plate along, also one still on its way.
#[test]
fn a_plate_goes_where_its_tree_is_drawn() {
    let mut tree = Tree::new();
    let draw = |tree: &mut Tree, on: usize, down: f32| {
        tree.set_focus(Some(Id::new("card", on)));
        let root = El::column().children((0..3).map(|i| target("card", i, card(i))));
        let frame = tree.layout(root, Rect::from_xywh(0.0, down, 600.0, 600.0));
        let ui = Ui::default();
        tree.paint_focus(canvas().canvas(), &ui, frame, 1.0, 1.0 / 60.0);
        tree.plate_rect().unwrap_or_default().0
    };
    draw(&mut tree, 0, 0.0);
    assert_eq!(draw(&mut tree, 0, 0.0), card(0));
    tree.carry(80.0);
    assert_eq!(draw(&mut tree, 0, 80.0), card(0).with_offset((0.0, 80.0)));
    let travels = draw(&mut tree, 2, 80.0);
    tree.carry(-50.0);
    let now = draw(&mut tree, 2, 30.0);
    assert!((now.center_y() - 60.0).abs() < 0.01, "{now:?}");
    assert!(travels.left < now.left && now.right < card(2).right + 20.0);
}

/// Two tiles 5 px apart take their focus flush: the plate lies on the focused tile's edge and
/// never over its neighbour. A plain target after them takes the outset plate again.
#[test]
fn a_flush_target_keeps_its_focus_on_its_edge() {
    use pf_client_core::menu_nav::MenuDir::*;
    let mut surface = canvas();
    let mut tree = Tree::new();
    let tile = |i: usize| Rect::from_xywh(20.0 + i as f32 * 105.0, 20.0, 100.0, 60.0);
    let button = Rect::from_xywh(20.0, 120.0, 205.0, 40.0);
    let mut draw = |tree: &mut Tree| {
        for _ in 0..60 {
            let tiles = (0..2).map(|i| target("tile", i, tile(i)).flush());
            let root = El::column()
                .children(tiles)
                .child(target("button", 0, button));
            let frame = tree.layout(root, Rect::from_xywh(0.0, 0.0, 400.0, 300.0));
            crate::el::frame_begins();
            tree.paint_focus(surface.canvas(), &Ui::default(), frame, 1.0, 1.0 / 60.0);
        }
        crate::el::drawn()[0].plate
    };
    tree.set_focus(Some(Id::new("tile", 0)));
    assert_eq!(draw(&mut tree), tile(0), "on the first tile's edge");
    tree.move_focus(Right);
    let plate = draw(&mut tree);
    assert_eq!(plate, tile(1), "on the second tile's edge");
    assert!(plate.left > tile(0).right, "clear of the first tile");
    tree.move_focus(Down);
    let out = 7.0 + 1.5 / 2.0;
    assert_eq!(
        draw(&mut tree),
        button.with_outset((out, out)),
        "outset again"
    );
}

/// Paint the cards in `shown` of a row of three, the plate stepping a 60 Hz frame.
fn cards(tree: &mut Tree, shown: &[usize]) {
    cards_in(tree, shown, &Ui::default());
}

/// [`cards`] in a given frame, whose census counts them.
fn cards_in(tree: &mut Tree, shown: &[usize], ui: &Ui) {
    let root = El::column().children(shown.iter().map(|&i| target("card", i, card(i))));
    let frame = tree.layout(root, Rect::from_xywh(0.0, 0.0, 600.0, 600.0));
    tree.paint_focus(canvas().canvas(), ui, frame, 1.0, 1.0 / 60.0);
}

#[test]
fn a_vanished_target_hands_focus_to_the_nearest_and_the_plate_glides() {
    let mut tree = Tree::new();
    tree.set_focus(Some(Id::new("card", 2)));
    // The first frame waits for a plate leaving another tree; none does.
    cards(&mut tree, &[0, 1, 2]);
    cards(&mut tree, &[0, 1, 2]);
    assert_eq!(tree.plate_rect().map(|p| p.0.left), Some(240.0));

    // Card 2 goes and nobody names it again: the tree reseats on its nearest neighbour.
    cards(&mut tree, &[0, 1]);
    assert_eq!(tree.focus(), Some(Id::new("card", 1)));
    let left = tree.plate_rect().unwrap().0.left;
    assert!(
        left > 120.0 && left < 240.0,
        "glides from where it was: {left}"
    );
    for _ in 0..120 {
        cards(&mut tree, &[0, 1]);
    }
    assert_eq!(tree.plate_rect().map(|p| p.0.left), Some(120.0));
    assert!(!tree.plate_busy());
}

#[test]
fn a_held_focus_the_frame_lacks_fades_the_plate_out() {
    let mut tree = Tree::new();
    tree.set_focus(Some(Id::new("card", 2)));
    cards(&mut tree, &[0, 1, 2]);
    for _ in 0..60 {
        // The caller insists on card 2: the tree keeps it and the plate fades.
        tree.set_focus(Some(Id::new("card", 2)));
        cards(&mut tree, &[0, 1]);
    }
    assert_eq!(tree.focus(), Some(Id::new("card", 2)));
    assert!(tree.plate_rect().is_none(), "faded out");
    assert!(!tree.plate_busy(), "and the frames stop");

    tree.set_focus(Some(Id::new("card", 2)));
    cards(&mut tree, &[0, 1, 2]);
    assert!(
        tree.plate_rect().is_none(),
        "a frame's wait for another tree's plate"
    );
    cards(&mut tree, &[0, 1, 2]);
    assert_eq!(
        tree.plate_rect().map(|p| p.0.left),
        Some(240.0),
        "back on its target, not gliding in from where it vanished"
    );
    assert!(tree.plate_busy(), "fading in");
}

#[test]
fn a_tree_with_no_targets_counts_none_and_focus_waits() {
    let mut tree = Tree::new();
    let ui = &Ui::default();
    let el = &ui.el;
    tree.set_focus(Some(Id::new("card", 2)));
    assert_eq!(el.census(|| cards_in(&mut tree, &[0, 1, 2], ui)), 3);

    // Nothing focusable: the census says so, focus waits and the plate fades.
    let empty = |tree: &mut Tree| {
        let frame = tree.layout(El::column(), Rect::from_xywh(0.0, 0.0, 600.0, 600.0));
        tree.paint_focus(canvas().canvas(), ui, frame, 1.0, 1.0 / 60.0);
    };
    assert_eq!(el.census(|| empty(&mut tree)), 0);
    for _ in 0..60 {
        empty(&mut tree);
    }
    assert!(tree.plate_rect().is_none() && !tree.plate_busy());
    assert_eq!(tree.focus(), Some(Id::new("card", 2)));

    // Targets back: focus lands on the one nearest where it stood.
    cards(&mut tree, &[0, 1]);
    assert_eq!(tree.focus(), Some(Id::new("card", 1)));

    // Nested counts add up; a claim outside a census goes nowhere.
    assert_eq!(el.census(|| el.claim(2)), 2);
    let outer = el.census(|| {
        el.census(|| cards_in(&mut tree, &[0, 1], ui));
        el.claim(1);
    });
    assert_eq!(outer, 3);
    el.claim(5);
}

/// Up from the top row answers nothing and leaves focus put: a screen reads that as its
/// boundary, and the shell hands Up past a root's boundary to the tab strip.
#[test]
fn up_from_the_top_row_leaves_focus_put() {
    use pf_client_core::menu_nav::MenuDir::*;
    let mut surface = canvas();
    let mut tree = Tree::new();
    shelf(&mut tree, &mut surface);
    tree.set_focus(Some(Id::new("card", 1)));
    assert_eq!(tree.move_focus(Up), None);
    assert_eq!(tree.focus(), Some(Id::new("card", 1)));
    shelf(&mut tree, &mut surface);
    assert_eq!(tree.move_focus(Up), None, "still, after a paint");
}

/// A row of 20 cells at a 100 px pitch, for the sideways cases.
fn wide_row<'a>(id: Id, drawn: &'a RefCell<Vec<usize>>) -> El<'a> {
    El::scroll(id, Axis::Horizontal)
        .gap(10.0)
        .children((0..20).map(move |i| {
            El::paint(move |_, _| drawn.borrow_mut().push(i))
                .id(Id::new("cell", i))
                .width(90.0)
        }))
}

#[test]
fn a_follow_glides_to_its_target_and_lands() {
    let list = Id::new("list", 0);
    let mut tree = Tree::new();
    frame_of(&mut tree, list);
    tree.follow(list, 500.0, false);
    assert!(tree.following(list));
    tree.tick(1.0 / 120.0);
    frame_of(&mut tree, list);
    let first = tree.offset(list);
    assert!(first > 0.0 && first < 500.0, "one frame in: {first}");
    run(&mut tree, list, 2.0);
    assert_eq!(tree.offset(list), 500.0);
    assert!(!tree.following(list) && !tree.moving(list));
    // A snap lands at once; a target past the end stops at the end.
    tree.follow(list, 100.0, true);
    assert_eq!(tree.offset(list), 100.0);
    tree.follow(list, 5000.0, false);
    run(&mut tree, list, 2.0);
    assert_eq!(tree.offset(list), 1690.0);
}

/// A caller under Reduce Motion snaps every frame, and its own sum for the end may lie past
/// the laid-out one: the scroll rests at the end and does not bounce.
#[test]
fn a_snap_past_the_end_rests_at_the_end() {
    let list = Id::new("list", 0);
    let mut tree = Tree::new();
    frame_of(&mut tree, list);
    for _ in 0..5 {
        tree.follow(list, 1698.0, true);
        tree.tick(1.0 / 60.0);
        frame_of(&mut tree, list);
        assert_eq!(tree.offset(list), 1690.0);
        assert!(!tree.moving(list));
    }
}

/// A finger leaves the scroll where it let go; the follow resumes once focus asks for
/// somewhere new.
#[test]
fn a_finger_parks_a_follow_until_focus_moves() {
    let list = Id::new("list", 0);
    let mut tree = Tree::new();
    frame_of(&mut tree, list);
    tree.follow(list, 500.0, true);
    tree.pan(list, 200.0);
    tree.release(list, 0.0);
    run(&mut tree, list, 1.0);
    assert_eq!(tree.offset(list), 700.0, "in range, it stays put");
    tree.follow(list, 500.0, false);
    run(&mut tree, list, 1.0);
    assert_eq!(
        tree.offset(list),
        700.0,
        "the same target does not pull it back"
    );
    tree.follow(list, 300.0, false);
    run(&mut tree, list, 2.0);
    assert_eq!(tree.offset(list), 300.0, "a new target does");
}

#[test]
fn a_sideways_drag_moves_a_row_and_flings_it() {
    let row = Id::new("row", 0);
    let drawn = RefCell::new(Vec::new());
    let mut tree = Tree::new();
    let mut surface = canvas();
    let view = Rect::from_xywh(0.0, 0.0, 400.0, 300.0);
    let frame = tree.layout(wide_row(row, &drawn), view);
    tree.paint(surface.canvas(), &Ui::default(), frame);
    let at = |kind| Pointer {
        x: 10.0,
        y: 150.0,
        kind,
    };
    assert!(
        !tree.drag(row, at(PointerKind::PanStart { horizontal: false })),
        "not a vertical scroll"
    );
    assert!(
        !tree.drag(
            row,
            at(PointerKind::Pan {
                dx: -100.0,
                dy: 0.0
            })
        ),
        "no start, no step"
    );
    assert!(tree.drag(row, at(PointerKind::PanStart { horizontal: true })));
    assert!(tree.drag(
        row,
        at(PointerKind::Pan {
            dx: -100.0,
            dy: 0.0
        })
    ));
    assert_eq!(tree.offset(row), 100.0);
    assert!(tree.drag(
        row,
        at(PointerKind::Fling {
            vx: -1000.0,
            vy: 0.0
        })
    ));
    for _ in 0..240 {
        tree.tick(1.0 / 120.0);
        let frame = tree.layout(wide_row(row, &drawn), view);
        tree.paint(surface.canvas(), &Ui::default(), frame);
    }
    let coasted = tree.offset(row);
    assert!(coasted > 400.0, "{coasted}");
    assert!(!tree.moving(row));
}

/// `x, y, w, h` in dp at `k` px per dp.
fn dp(k: f32, x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_xywh(x * k, y * k, w * k, h * k)
}

/// Lays `root` out on a 1280 x 800 dp surface at `k` and paints it with the plate, which is
/// how a tree learns `k`. Answers [`Tree::hit`] at a point in dp.
fn hit_at<'a>(k: f32, root: El<'a>) -> impl Fn(f32, f32) -> Option<Id> {
    let mut tree = Tree::new();
    let frame = tree.layout(root, dp(k, 0.0, 0.0, 1280.0, 800.0));
    tree.paint_focus(canvas().canvas(), &Ui::default(), frame, k, 1.0 / 60.0);
    move |x, y| tree.hit(x * k, y * k)
}

/// A focus target grows to 44 dp each way where nothing else is near; a node that takes no
/// focus answers on its painted rect alone, and a container under the target gives way.
#[test]
fn a_lone_chip_answers_on_44_dp() {
    for k in [0.75, 3.0] {
        let bar = Id::new("bar", 0);
        let root = El::column()
            .child(El::row().id(bar).place(dp(k, 0.0, 100.0, 600.0, 24.0)))
            .child(target("chip", 0, dp(k, 100.0, 100.0, 24.0, 24.0)))
            .child(
                El::paint(|_, _| {})
                    .id(Id::new("label", 0))
                    .place(dp(k, 300.0, 300.0, 24.0, 24.0)),
            );
        let hit = hit_at(k, root);
        let chip = Some(Id::new("chip", 0));
        // 24 dp grows by 10 each side: 90..134 on both axes, half-open.
        for (x, y) in [(90.5, 112.0), (133.5, 112.0), (112.0, 90.5), (112.0, 133.5)] {
            assert_eq!(hit(x, y), chip, "inside the 44 dp at k {k}: {x}, {y}");
        }
        assert_eq!(hit(89.5, 112.0), Some(bar), "past it, the bar, at k {k}");
        assert_eq!(hit(112.0, 134.5), None, "past it, at k {k}");
        assert_eq!(
            hit(134.5, 112.0),
            Some(bar),
            "the bar beyond the chip's reach"
        );
        assert_eq!(hit(312.0, 312.0), Some(Id::new("label", 0)));
        assert_eq!(hit(312.0, 325.0), None, "a label does not grow");
    }
}

/// Two 32 dp pills 6 dp apart split the gap at its middle; each still grows to 44 dp across.
#[test]
fn two_pills_split_the_gap_between_them() {
    for k in [0.75, 3.0] {
        let root = El::column()
            .child(target("pill", 0, dp(k, 40.0, 40.0, 32.0, 32.0)))
            .child(target("pill", 1, dp(k, 78.0, 40.0, 32.0, 32.0)));
        let hit = hit_at(k, root);
        let (a, b) = (Some(Id::new("pill", 0)), Some(Id::new("pill", 1)));
        assert_eq!(
            hit(75.0, 56.0),
            b,
            "the middle of the gap, half-open, at k {k}"
        );
        assert_eq!(hit(74.9, 56.0), a, "just short of the middle, at k {k}");
        assert_eq!(hit(56.0, 34.5), a, "6 dp above, at k {k}");
        assert_eq!(hit(56.0, 33.5), None, "past 44 dp, at k {k}");
        assert_eq!(
            hit(115.5, 56.0),
            b,
            "the far side grows its full 6 dp, at k {k}"
        );
    }
}

/// A chip laid over a card's edge takes the card's points only where it is painted, and the
/// points around it that neither covers.
#[test]
fn a_small_target_over_a_large_one_takes_only_what_neither_covers() {
    for k in [0.75, 3.0] {
        let root = El::column()
            .child(target("card", 0, dp(k, 0.0, 0.0, 200.0, 100.0)))
            .child(target("chip", 0, dp(k, 190.0, 40.0, 24.0, 24.0)));
        let hit = hit_at(k, root);
        let (card, chip) = (Some(Id::new("card", 0)), Some(Id::new("chip", 0)));
        assert_eq!(hit(185.0, 50.0), card, "the card's own point, at k {k}");
        assert_eq!(hit(195.0, 50.0), chip, "painted last, on top, at k {k}");
        assert_eq!(hit(220.0, 50.0), chip, "beside both, at k {k}");
        assert_eq!(
            hit(205.0, 35.0),
            chip,
            "above the chip, off the card, at k {k}"
        );
        assert_eq!(
            hit(100.0, 101.0),
            None,
            "a card is past 44 dp and does not grow"
        );
    }
}

/// A chip at the start of a sideways row grows into the row but never past its viewport,
/// scrolled or not; where nothing reaches, the viewport answers.
#[test]
fn a_target_reaches_no_further_than_its_scroll_viewport() {
    for k in [0.75, 3.0] {
        let row = Id::new("row", 0);
        let build = || {
            El::column().child(
                El::scroll(row, Axis::Horizontal)
                    .place(dp(k, 100.0, 50.0, 200.0, 24.0))
                    .children((0..20).map(|i| {
                        El::paint(|_, _| {})
                            .id(Id::new("chip", i))
                            .focusable(8.0)
                            .size(24.0 * k, 24.0 * k)
                            .style(|s| {
                                s.margin.right = taffy::LengthPercentageAuto::length(60.0 * k)
                            })
                    })),
            )
        };
        let chip = Some(Id::new("chip", 0));
        let mut tree = Tree::new();
        let paint = |tree: &mut Tree| {
            let frame = tree.layout(build(), dp(k, 0.0, 0.0, 1280.0, 800.0));
            tree.paint_focus(canvas().canvas(), &Ui::default(), frame, k, 1.0 / 60.0);
        };
        paint(&mut tree);
        let hit = |tree: &Tree, x: f32, y: f32| tree.hit(x * k, y * k);
        assert_eq!(
            hit(&tree, 130.0, 62.0),
            chip,
            "grown into the row, at k {k}"
        );
        assert_eq!(
            hit(&tree, 95.0, 62.0),
            None,
            "not past the viewport's edge, at k {k}"
        );
        assert_eq!(hit(&tree, 112.0, 45.0), None, "nor above it, at k {k}");
        assert_eq!(
            hit(&tree, 160.0, 62.0),
            Some(row),
            "the viewport, where nothing reaches"
        );
        // Half the chip scrolled out: it still answers in the row, and only there.
        tree.set_offset(row, 12.0 * k);
        paint(&mut tree);
        assert_eq!(
            hit(&tree, 118.0, 62.0),
            chip,
            "the shown half grows, at k {k}"
        );
        assert_eq!(
            hit(&tree, 95.0, 62.0),
            None,
            "and stops at the edge, at k {k}"
        );
    }
}
