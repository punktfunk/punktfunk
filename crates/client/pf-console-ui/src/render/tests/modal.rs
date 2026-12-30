//! A node that lies over the others and has every input to itself.

use super::*;

/// A column at the foot of the tree, 200 wide, that lies over it and holds `count` blocks with 10
/// between them.
fn over(tree: &mut Tree, count: usize) -> (NodeId, Vec<NodeId>) {
    let modal = tree.create(Kind::Column);
    tree.set(modal, Attr::Modal(true));
    tree.set(modal, Attr::Width(Some(200.0)));
    tree.set(modal, Attr::Height(Some(50.0 * count as f32 + 10.0)));
    let pin = Pin {
        x: Align::Middle,
        y: Align::End,
        air: 0.0,
    };
    tree.set(modal, Attr::Pin(Some(pin)));
    let scroll = tree.create(Kind::Scroll(Default::default()));
    tree.set(scroll, Attr::Still(true));
    tree.set(scroll, Attr::Grow(true));
    tree.set(scroll, Attr::Gap(Some(10.0)));
    tree.append(modal, scroll);
    let blocks = (0..count).map(|_| {
        let b = block(tree, 50.0);
        tree.append(scroll, b);
        b
    });
    let blocks = blocks.collect();
    for name in ["back", "move", "jump"] {
        tree.listen(modal, name, true);
    }
    tree.name(modal, 70);
    tree.append(tree.root(), modal);
    (modal, blocks)
}

/// Focus goes into it, no step leaves it, and what it lies over meets no pointer, no drag and no
/// event. A press outside of it is its Back. Once it goes, focus is where it was.
#[test]
fn a_modal_node_has_the_input_to_itself() {
    use MenuDir::{Down, Up};
    let (mut tree, list, blocks) = list(12);
    for name in ["back", "move", "jump"] {
        tree.listen(list, name, true);
    }
    tree.name(list, 60);
    rest_after(&mut tree, &[Down, Down]);
    let (modal, held) = over(&mut tree, 2);
    let mut heard = Vec::new();
    let mut hear = |name, ev: Event| {
        heard.push((name, ev));
        false
    };
    // Before a frame has placed it, too.
    assert!(matches!(
        tree.menu(MenuEvent::Move(Down), &mut |_, _| false),
        Some(MenuPulse::Move)
    ));
    assert_eq!(tree.focus, Some(held[1]));
    frame(&mut tree);
    let boundary = tree.menu(MenuEvent::Move(Down), &mut hear);
    assert!(matches!(boundary, Some(MenuPulse::Boundary)));
    tree.menu(MenuEvent::Move(Up), &mut hear);
    let boundary = tree.menu(MenuEvent::Move(Up), &mut hear);
    assert!(matches!(boundary, Some(MenuPulse::Boundary)));
    assert_eq!(tree.focus, Some(held[0]));
    tree.menu(MenuEvent::JumpForward, &mut hear);
    tree.menu(MenuEvent::Back, &mut hear);
    assert!(heard.iter().all(|h| h.0 == 70), "{heard:?}");
    assert_eq!(heard.len(), 5);

    let on = tree.on_screen(modal);
    let mut heard = Vec::new();
    let mut hear = |name, ev: Event| {
        heard.push((name, ev));
        true
    };
    let hover = tree.pointer(at(20.0, 20.0, PointerKind::Move), &mut hear);
    assert!(!hover && tree.focus == Some(held[0]));
    let gap = at(200.0, f64::from(on.top) + 55.0, PointerKind::Press);
    assert!(tree.pointer(gap, &mut hear), "between two of its targets");
    assert!(tree.pointer(at(20.0, 20.0, PointerKind::Press), &mut hear));
    assert_eq!(heard, [(70, Event::Back)]);
    for y in [20.0, f64::from(on.top) + 20.0] {
        let start = at(200.0, y, PointerKind::PanStart { horizontal: false });
        assert!(!tree.pan(start, &mut |_, _| false), "a drag at {y}");
    }

    // One over the other: focus comes back step by step.
    let (top, _) = over(&mut tree, 1);
    frame(&mut tree);
    assert!(!tree.focus_on("nobody", &mut |_, _| false));
    tree.remove(top);
    frame(&mut tree);
    assert_eq!(tree.focus, Some(held[0]));
    tree.remove(modal);
    frame(&mut tree);
    assert_eq!(tree.focus, Some(blocks[2]));
    assert!(tree.pointer(at(20.0, 20.0, PointerKind::Move), &mut |_, _| false));
}

/// One with nothing in it that can have focus takes it all the same, and gives it back.
#[test]
fn a_modal_node_without_a_target_takes_focus_away() {
    let (mut tree, _, blocks) = list(3);
    rest_after(&mut tree, &[MenuDir::Down]);
    let (modal, _) = over(&mut tree, 0);
    frame(&mut tree);
    assert_eq!(tree.focus, None);
    let mut heard = Vec::new();
    tree.menu(MenuEvent::Confirm, &mut |name, ev| {
        heard.push((name, ev));
        true
    });
    tree.menu(MenuEvent::Back, &mut |name, ev| {
        heard.push((name, ev));
        true
    });
    assert_eq!(heard, [(70, Event::Back)]);
    tree.remove(modal);
    frame(&mut tree);
    assert_eq!(tree.focus, Some(blocks[1]));
}

/// What it lies over may get shorter meanwhile: a list stays by the row that had focus.
#[test]
fn a_list_under_a_modal_node_stays_by_its_row() {
    let (mut tree, scroll, blocks) = list(12);
    rest_after(&mut tree, &[MenuDir::Down; 5]);
    let (modal, _) = over(&mut tree, 1);
    tree.set(scroll, Attr::Grow(false));
    tree.set(scroll, Attr::Height(Some(100.0)));
    for _ in 0..90 {
        frame(&mut tree);
    }
    let row = tree.on_screen(blocks[5]);
    assert!(row.top >= 0.0 && row.bottom <= 100.0, "{row:?}");
    tree.remove(modal);
    frame(&mut tree);
    assert_eq!(tree.focus, Some(blocks[5]));
}

/// The row that had focus goes while a modal node lies over the list, as when the host's list comes
/// anew under an open sheet. The list still draws, and focus comes back to a row that stands.
#[test]
fn the_row_a_modal_node_took_focus_from_can_go_under_it() {
    let (mut tree, _, blocks) = list(12);
    rest_after(&mut tree, &[MenuDir::Down; 5]);
    let (modal, held) = over(&mut tree, 1);
    frame(&mut tree);
    assert_eq!(tree.focus, Some(held[0]));
    tree.remove(blocks[5]);
    frame(&mut tree);
    assert_eq!(tree.focus, Some(held[0]));
    tree.remove(modal);
    frame(&mut tree);
    assert!(tree
        .focus
        .is_some_and(|f| f != blocks[5] && blocks.contains(&f)));
}

/// A screen that opens under one is on its first target once that is gone, and not on the one
/// that is nearest to it.
#[test]
fn a_screen_that_opens_under_a_modal_node_starts_at_its_first_target() {
    let (mut tree, _, blocks) = list(5);
    let (modal, held) = over(&mut tree, 1);
    frame(&mut tree);
    assert_eq!(tree.focus, Some(held[0]));
    tree.remove(modal);
    frame(&mut tree);
    assert_eq!(tree.focus, Some(blocks[0]));
}

/// Focus is sent to a row that a modal node lies over, as to a field that opens from another row. The
/// list goes to that row, focus stays in the modal node, and goes to the row once that is gone.
#[test]
fn focus_sent_under_a_modal_node_waits_until_it_is_gone() {
    let (mut tree, scroll, blocks) = list(20);
    tree.set(blocks[9], Attr::Id(Some("tenth".into())));
    frame(&mut tree);
    let (modal, held) = over(&mut tree, 2);
    assert!(tree.focus_on("tenth", &mut |_, _| false));
    assert_eq!(tree.focus, Some(held[0]));
    for _ in 0..120 {
        frame(&mut tree);
    }
    assert_eq!(tree.focus, Some(held[0]));
    assert!(tree.scrolled(scroll).unwrap().scroll.offset > 0.0);
    assert_eq!(tree.on_screen(blocks[9]).center_y(), 150.0, "in the middle");
    tree.remove(modal);
    frame(&mut tree);
    assert_eq!(tree.focus, Some(blocks[9]));
}

/// Where a stick is held is said to whoever listens for it, wherever focus is: a stick let go under a
/// sheet is no longer held once the sheet is gone. It is nobody's input, so nothing pulses.
#[test]
fn a_sticks_sector_is_heard_from_under_a_modal_node() {
    let (mut tree, list, _) = list(3);
    tree.listen(list, "sector", true);
    tree.name(list, 60);
    frame(&mut tree);
    over(&mut tree, 2);
    frame(&mut tree);
    let mut heard = Vec::new();
    for at in [Some(2), None] {
        let pulse = tree.menu(MenuEvent::Sector(at), &mut |on, ev| {
            heard.push((on, ev));
            true
        });
        assert!(pulse.is_none(), "{pulse:?}");
    }
    let sector = |at| (60, Event::Sector(at));
    assert_eq!(heard, [sector(Some(2)), sector(None)]);
}
