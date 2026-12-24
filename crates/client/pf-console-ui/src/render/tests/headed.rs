//! A sideways row of groups, each a heading over its cards: when the row goes along with focus, and
//! what a heading is told of the room that shows.

use super::*;

/// Three groups in a sideways row, 40 apart: under a pinned heading `heading` wide two cards, 60
/// wide and 10 apart.
fn groups(heading: f32) -> (Tree, NodeId, Vec<NodeId>) {
    let mut tree = Tree::default();
    let row = tree.create(Kind::Scroll(Default::default()));
    tree.set(row, Attr::Sideways(true));
    tree.set(row, Attr::Edge(true));
    tree.set(row, Attr::Gap(Some(40.0)));
    tree.set(row, Attr::Follow(Some(Follow::AsNeeded)));
    tree.append(tree.root(), row);
    let mut all = Vec::new();
    for _ in 0..3 {
        let group = tree.create(Kind::Column);
        tree.append(row, group);
        let head = block(&mut tree, 20.0);
        tree.set(head, Attr::Focusable(None));
        tree.set(head, Attr::Width(Some(heading)));
        let top = Pin {
            x: Align::Start,
            y: Align::Start,
            air: 0.0,
        };
        tree.set(head, Attr::Pin(Some(top)));
        tree.append(group, head);
        let cards = tree.create(Kind::Row);
        tree.set(cards, Attr::Gap(Some(10.0)));
        tree.append(group, cards);
        for _ in 0..2 {
            let card = block(&mut tree, 50.0);
            tree.set(card, Attr::Width(Some(60.0)));
            tree.append(cards, card);
            all.push(card);
        }
    }
    (tree, row, all)
}

/// The row stays while the focused card stands whole with its group and the heading over that. A
/// heading that is wider than the row's own room does not count, and no group wider than that does.
#[test]
fn a_row_stays_while_the_focused_card_and_its_group_stand_whole() {
    use MenuDir::{Left, Right};
    let edge = Frame::default().edge(1.0) as f32;
    let room = 400.0 - 2.0 * edge;
    // The second group stands from 170 to 300, and its first card from 170 to 230.
    let middle = edge + 200.0 - 200.0;
    for (heading, second) in [
        (100.0, 0.0),
        (room - 170.0, 0.0),
        (room - 160.0, middle),
        (room + 10.0, 0.0),
    ] {
        let (mut tree, row, cards) = groups(heading);
        let offset = |tree: &mut Tree| tree.scrolled(row).unwrap().scroll.offset;
        rest_after(&mut tree, &[Right]);
        assert_eq!(offset(&mut tree), 0.0, "the first group, {heading}");
        rest_after(&mut tree, &[Right]);
        assert_eq!(tree.focus, Some(cards[2]));
        assert_eq!(offset(&mut tree), second, "the second group, {heading}");
        rest_after(&mut tree, &[Right, Right]);
        let third = offset(&mut tree);
        assert!(third > second, "the third one is past the side");
        rest_after(&mut tree, &[Right]);
        assert_eq!(offset(&mut tree), third, "within the third, {heading}");
        rest_after(&mut tree, &[Left; 5]);
        assert_eq!(offset(&mut tree), 0.0);
    }
}

/// The shell makes wheel steps of a drag nobody takes, and a wheel steps along a sideways row.
#[test]
fn a_finger_up_or_down_on_a_sideways_row_moves_nothing() {
    let (mut tree, row, cards) = groups(100.0);
    frame(&mut tree);
    let took = [
        PointerKind::PanStart { horizontal: false },
        PointerKind::Pan { dx: 0.0, dy: -80.0 },
        PointerKind::Fling {
            vx: 0.0,
            vy: -900.0,
        },
    ]
    .map(|kind| tree.pan(at(200.0, 40.0, kind), &mut |_, _| false));
    assert!(took[0], "taken, so that it makes no steps");
    rest_after(&mut tree, &[]);
    let offset = tree.scrolled(row).unwrap().scroll.offset;
    assert_eq!((tree.focus, offset), (Some(cards[0]), 0.0));
    let under = PointerKind::PanStart { horizontal: false };
    assert!(!tree.pan(at(200.0, 250.0, under), &mut |_, _| false));
}

/// A jump would throw the whole row across the screen.
#[test]
fn a_row_that_goes_as_needed_glides_under_reduce_motion_too() {
    let (mut tree, row, _) = groups(100.0);
    frame_reduced(&mut tree);
    for _ in 0..4 {
        tree.menu(MenuEvent::Move(MenuDir::Right), &mut |_, _| false);
    }
    (0..3).for_each(|_| frame_reduced(&mut tree));
    let first = tree.scrolled(row).unwrap().scroll.offset;
    for _ in 0..120 {
        frame_reduced(&mut tree);
    }
    let last = tree.scrolled(row).unwrap().scroll.offset;
    assert!(first > 0.0 && first < last / 2.0, "{first} of {last}");
}

/// The room is the row's own wherever the row is scrolled to, and in a node that is moved it is as
/// far off as that node: what is drawn at a side of it stands there on screen. Outside of every
/// scroll it is the whole tree.
#[test]
fn a_painter_knows_what_shows_of_the_row_it_scrolls_in() {
    let (mut tree, row, cards) = groups(100.0);
    let [inside, outside] = [Seeing::default(), Seeing::default()];
    let look = |to: &Seeing| Attr::Painter(Some(Painted::new(Looked(to.clone()))));
    tree.set(cards[0], look(&inside));
    let under = tree.create(Kind::Paint(None));
    tree.set(under, look(&outside));
    tree.append(tree.root(), under);
    let whole = Rect::from_wh(400.0, 300.0);
    for right in [0, 5] {
        rest_after(&mut tree, &vec![MenuDir::Right; right]);
        let at = tree.node(row).rect;
        assert_eq!((at.left, at.right), (0.0, 400.0));
        assert_eq!(inside.get().unwrap().view, at, "{right} cards on");
        assert_eq!(outside.get().unwrap().view, whole);
    }
    tree.set(
        cards[0],
        Attr::Send(Moves::X, Some(To(30.0, (170.0, 26.0)))),
    );
    rest_after(&mut tree, &[]);
    let at = tree.node(row).rect;
    assert_eq!(inside.get().unwrap().view, at.with_offset((-30.0, 0.0)));
}
