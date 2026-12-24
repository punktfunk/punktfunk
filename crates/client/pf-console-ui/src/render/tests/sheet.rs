//! What a sheet needs of the tree: a node that fills another, a share of its height, a dark plate,
//! and a text that scrolls.

use super::*;
use MenuDir::{Down, Left, Right, Up};

/// One that fills its parent lays out what it holds from its own corner, and a child of it takes no
/// more than its share of the height.
#[test]
fn a_node_that_fills_its_parent_lays_out_what_it_holds() {
    let mut tree = Tree::default();
    let over = tree.create(Kind::Column);
    let pin = Pin {
        x: Align::Fill,
        y: Align::Fill,
        air: 20.0,
    };
    tree.set(over, Attr::Pin(Some(pin)));
    let card = tree.create(Kind::Column);
    tree.set(card, Attr::MaxHigh(Some(0.5)));
    let inner = block(&mut tree, 500.0);
    tree.set(inner, Attr::Fill(true));
    tree.set(inner, Attr::Least(Some(0.0)));
    tree.append(card, inner);
    // Pinned in one that is not the tree's own, a second one takes its size from that.
    let [within, held] = [1, 2].map(|_| tree.create(Kind::Column));
    let pin = Pin { air: 0.0, ..pin };
    tree.set(within, Attr::Pin(Some(pin)));
    tree.set(held, Attr::Grow(true));
    tree.append(within, held);
    tree.append(card, within);
    tree.append(over, card);
    tree.append(tree.root(), over);
    frame(&mut tree);
    let rect = |n| tree.node(n).rect;
    assert_eq!(rect(over), Rect::from_ltrb(20.0, 20.0, 380.0, 280.0));
    for n in [card, inner, within, held] {
        assert_eq!(rect(n), Rect::from_ltrb(20.0, 20.0, 380.0, 150.0));
    }
}

/// A block that notes how light the ink is that it is drawn with.
#[derive(Clone)]
struct Ink(Rc<Cell<f32>>);

impl PartialEq for Ink {
    fn eq(&self, other: &Ink) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Painter for Ink {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (100.0, 50.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, _: f64, _: &Look) {
        self.0.set(ui.fg(1.0).r);
        ui.caret.set(Some((rect, 30.0)));
        assert!(!canvas.local_clip_bounds().is_none_or(|c| c.is_empty()));
    }
}

/// On a pale palette, what a dark plate holds is drawn with light ink and so is the focus plate on
/// it, over the dark plate's own picture. What stands beside it keeps the palette's ink.
#[test]
fn what_stands_on_a_dark_plate_is_drawn_light() {
    let pale = crate::theme::Ink::of(crate::palette::palette("paper"));
    let pale = Frame::default().next(pale, false, false, 0.0);
    let mut tree = Tree::default();
    let inks: [Ink; 2] = std::array::from_fn(|_| Ink(Rc::new(Cell::new(-1.0))));
    let paint = |tree: &mut Tree, ink: &Ink| {
        let n = tree.create(Kind::Paint(Some(Painted::new(ink.clone()))));
        tree.set(n, Attr::Focusable(Some(8.0)));
        n
    };
    let beside = paint(&mut tree, &inks[0]);
    let card = tree.create(Kind::Column);
    tree.set(card, Attr::Dark(true));
    let on = paint(&mut tree, &inks[1]);
    tree.append(card, on);
    tree.append(tree.root(), beside);
    tree.append(tree.root(), card);
    let draw = |tree: &mut Tree| {
        for _ in 0..60 {
            frame_with(tree, (400.0, 300.0), 1.0, &pale, &mut |_, _| false);
        }
        (tree.plate.space(), tree.plate_rect().unwrap().0.top)
    };
    assert_eq!(draw(&mut tree), (None, 0.0));
    let [beside, light] = inks.map(|i| i.0.get());
    assert!(beside < 0.2 && light > 0.8, "{beside} {light}");
    assert!(pale.caret.get().is_some(), "the caret of a field on it");
    tree.menu(MenuEvent::Move(Down), &mut |_, _| false);
    assert_eq!(draw(&mut tree), (Some(tree::id(card)), 50.0));
}

/// Three hundred lines of text 10 high in a scroll that fills the tree.
fn text() -> (Tree, NodeId) {
    let (mut tree, scroll, blocks) = list(1);
    tree.set(blocks[0], Attr::Focusable(None));
    tree.set(blocks[0], Attr::Painter(Some(Painted::new(Block(3000.0)))));
    tree.set(scroll, Attr::Lines(Some(10.0)));
    frame(&mut tree);
    (tree, scroll)
}

/// With nothing to focus, a step scrolls three lines and a step to the side what shows but one. It
/// glides there, or is there at once under Reduce Motion, and the ends refuse.
#[test]
fn a_text_scrolls_by_its_lines() {
    let (mut tree, scroll) = text();
    let offset = |t: &mut Tree| t.scrolled(scroll).unwrap().scroll.offset;
    let go = |t: &mut Tree, dir| t.menu(MenuEvent::Move(dir), &mut |_, _| false).unwrap();
    assert!(matches!(go(&mut tree, Up), MenuPulse::Boundary));
    assert!(matches!(go(&mut tree, Down), MenuPulse::Move));
    frame(&mut tree);
    let on = offset(&mut tree);
    assert!(on > 0.0 && on < 30.0, "{on}: it glides");
    go(&mut tree, Down);
    let settle = |t: &mut Tree| (0..90).for_each(|_| frame(t));
    settle(&mut tree);
    assert_eq!(
        offset(&mut tree),
        60.0,
        "two steps, though the first had not landed"
    );
    go(&mut tree, Right);
    settle(&mut tree);
    assert_eq!(offset(&mut tree), 350.0);
    tree.pointer(
        at(50.0, 50.0, PointerKind::Scroll { up: true }),
        &mut |_, _| false,
    );
    settle(&mut tree);
    assert_eq!(offset(&mut tree), 320.0, "a wheel steps");
    go(&mut tree, Left);
    settle(&mut tree);
    go(&mut tree, Left);
    settle(&mut tree);
    assert_eq!(offset(&mut tree), 0.0);
    frame_reduced(&mut tree);
    go(&mut tree, Right);
    assert_eq!(offset(&mut tree), 290.0, "at once");
}

/// With nothing to focus, OK goes to the first node that listens for it, whose pulse it is to give.
#[test]
fn a_view_without_focus_takes_ok() {
    let (mut tree, scroll) = text();
    let ok = |t: &mut Tree| {
        let mut heard = Vec::new();
        let pulse = t.menu(MenuEvent::Confirm, &mut |on, ev| {
            heard.push((on, ev));
            true
        });
        (heard, pulse.is_some())
    };
    let words = tree.child(scroll, 0);
    assert_eq!(ok(&mut tree), (vec![(0, Event::Activate)], false));
    tree.listen(words, "activate", false);
    assert_eq!(ok(&mut tree), (vec![], false), "nobody listens");
}

/// A finger has the text while it drags, and a fling coasts. A step takes over the fling, and goes
/// on from where it is.
#[test]
fn a_finger_drags_a_text_and_a_step_takes_it_over() {
    let (mut tree, scroll) = text();
    let offset = |t: &mut Tree| t.scrolled(scroll).unwrap().scroll.offset;
    drag(&mut tree, -100.0);
    assert_eq!(offset(&mut tree), 100.0);
    let fling = PointerKind::Fling {
        vx: 0.0,
        vy: -2000.0,
    };
    for kind in [PointerKind::PanStart { horizontal: false }, fling] {
        tree.pan(at(100.0, 200.0, kind), &mut |_, _| false);
    }
    (0..12).for_each(|_| frame(&mut tree));
    let flown = offset(&mut tree);
    assert!(flown > 300.0, "{flown}");
    tree.menu(MenuEvent::Move(Down), &mut |_, _| false);
    frame(&mut tree);
    assert!(offset(&mut tree) > flown + 10.0, "as fast as it flew");
    (0..120).for_each(|_| frame(&mut tree));
    let rest = offset(&mut tree);
    assert!((rest - flown - 30.0).abs() <= 0.5, "{rest} from {flown}");
}

/// A text that something modal lies over does not scroll.
#[test]
fn a_covered_text_does_not_scroll() {
    let (mut tree, scroll) = text();
    let modal = tree.create(Kind::Column);
    tree.set(modal, Attr::Modal(true));
    tree.append(tree.root(), modal);
    frame(&mut tree);
    let pulse = tree.menu(MenuEvent::Move(Down), &mut |_, _| false);
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    (0..9).for_each(|_| frame(&mut tree));
    assert_eq!(tree.scrolled(scroll).unwrap().scroll.offset, 0.0);
}

/// A card is as wide as the wider of two things it holds, each of which takes no more than its part
/// of the whole tree. A share of the card itself would say nothing to it.
#[test]
fn what_a_card_holds_takes_a_part_of_the_whole_tree() {
    let mut tree = Tree::default();
    let row = tree.create(Kind::Row);
    let card = tree.create(Kind::Column);
    let [one, other] = [300.0, 500.0].map(|w| {
        let b = block(&mut tree, 20.0);
        tree.set(b, Attr::Width(Some(w)));
        tree.append(card, b);
        b
    });
    tree.append(row, card);
    tree.append(tree.root(), row);
    let mut wide = |most: [Option<Most>; 2], w: f32| {
        tree.set(one, Attr::Most(most[0]));
        tree.set(other, Attr::Most(most[1]));
        tree.set(other, Attr::Width(Some(w)));
        frame(&mut tree);
        tree.node(card).rect.width()
    };
    let (share, margins) = (Some(Most::Share(0.5)), Some(Most::Margins));
    // The tree is 400 wide, with margins of 40.
    assert_eq!(wide([share, margins], 500.0), 320.0);
    assert_eq!(wide([share, margins], 250.0), 250.0);
    assert_eq!(wide([share, margins], 100.0), 200.0);
    assert_eq!(wide([None, margins], 100.0), 300.0);
    tree.set(one, Attr::MaxShare(Some(0.5)));
    frame(&mut tree);
    assert_eq!(tree.node(card).rect.width(), 300.0);
}
