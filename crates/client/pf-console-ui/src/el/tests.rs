use super::*;
use crate::pointer::{Pointer, PointerKind};
use crate::theme::Frame as Ui;
use std::cell::RefCell;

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

fn target<'a>(name: &str, i: usize, r: Rect) -> El<'a> {
    El::paint(|_, _| {})
        .id(Id::new(name, i))
        .focusable(8.0)
        .place(r)
}

fn card(i: usize) -> Rect {
    Rect::from_xywh(i as f32 * 120.0, 0.0, 100.0, 60.0)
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
            crate::render::frame_begins();
            tree.paint_focus(surface.canvas(), &Ui::default(), frame, 1.0, 1.0 / 60.0);
        }
        crate::render::drawn()[0].plate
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
    let root = El::column().children(shown.iter().map(|&i| target("card", i, card(i))));
    let frame = tree.layout(root, Rect::from_xywh(0.0, 0.0, 600.0, 600.0));
    tree.paint_focus(canvas().canvas(), &Ui::default(), frame, 1.0, 1.0 / 60.0);
}

#[test]
fn a_vanished_target_hands_focus_to_the_nearest_and_the_plate_glides() {
    let mut tree = Tree::new();
    tree.set_focus(Some(Id::new("card", 2)));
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
    assert_eq!(
        tree.plate_rect().map(|p| p.0.left),
        Some(240.0),
        "back on its target, not gliding in from where it vanished"
    );
    assert!(tree.plate_busy(), "fading in");
}

#[test]
fn focus_waits_while_a_tree_has_no_targets() {
    let mut tree = Tree::new();
    tree.set_focus(Some(Id::new("card", 2)));
    cards(&mut tree, &[0, 1, 2]);
    for _ in 0..60 {
        cards(&mut tree, &[]);
    }
    assert!(tree.plate_rect().is_none() && !tree.plate_busy());
    assert_eq!(tree.focus(), Some(Id::new("card", 2)));

    // Targets back: focus lands on the one nearest where it stood.
    cards(&mut tree, &[0, 1]);
    assert_eq!(tree.focus(), Some(Id::new("card", 1)));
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
