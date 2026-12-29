//! A list that runs on under the shell's trays, and what stands over them.

use super::*;

/// A list of `count` blocks between a line 40 high, which can have focus, and one 30 high. Both
/// lines stand over the trays, whose run-up is 20.
fn screen(count: usize) -> (Tree, NodeId, [NodeId; 2], Vec<NodeId>) {
    let (mut tree, scroll, blocks) = list(count);
    tree.set(scroll, Attr::Under(Some(20.0)));
    let lines = [40.0, 30.0].map(|high| {
        let line = block(&mut tree, high);
        tree.set(line, Attr::Over(true));
        line
    });
    tree.insert(scroll, lines[0], false);
    tree.append(tree.root(), lines[1]);
    tree.set(lines[1], Attr::Focusable(None));
    tree.set(blocks[0], Attr::Autofocus(true));
    (tree, scroll, lines, blocks)
}

/// A frame from 50 to 350 of a canvas 400 high, and which rows of it have ink before and after what
/// stands over the trays is drawn.
fn drawn(tree: &mut Tree) -> [Vec<bool>; 2] {
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 400)).unwrap();
    let (ui, rect, dt) = (
        Frame::default(),
        Rect::from_ltrb(0.0, 50.0, 400.0, 350.0),
        1.0 / 60.0,
    );
    let inked = |surface: &mut skia_safe::Surface| {
        let map = surface.image_snapshot();
        let info = ImageInfo::new((1, 400), ColorType::RGBA8888, AlphaType::Premul, None);
        let mut bytes = vec![0u8; 1600];
        let at = IPoint::new(200, 0);
        let hint = skia_safe::image::CachingHint::Disallow;
        assert!(map.read_pixels(&info, &mut bytes, 4, at, hint));
        bytes.chunks(4).map(|p| p[3] > 0).collect()
    };
    FONTS.with(|fonts| {
        tree.frame(surface.canvas(), &ui, fonts, rect, 1.0, dt, &mut |_, _| {
            false
        });
        let before = inked(&mut surface);
        tree.draw_over(surface.canvas(), &ui, fonts, 1.0, dt);
        [before, inked(&mut surface)]
    })
}

/// The list is drawn out to the ends of the canvas and rests where it would without a tray. A tray is
/// as deep as the line over it and a run-up, no more than what there is to scroll that way.
#[test]
fn a_list_runs_on_under_the_trays() {
    let (mut tree, _, _, blocks) = screen(20);
    let [before, after] = drawn(&mut tree);
    assert_eq!(tree.trays(), (40.0, 50.0));
    assert!(!before[60] && after[60], "the line over it comes later");
    assert!(before[398], "a row past the list's end");
    rest_after_drawn(&mut tree, 19);
    assert_eq!(tree.focus, Some(blocks[19]));
    assert_eq!(tree.trays(), (60.0, 30.0));
    let [before, _] = drawn(&mut tree);
    assert!(before[2], "a row over the list's start");
    assert_eq!(tree.on_screen(blocks[19]).bottom, 320.0);
}

fn rest_after_drawn(tree: &mut Tree, steps: usize) {
    for _ in 0..steps {
        tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
        drawn(tree);
    }
    for _ in 0..90 {
        drawn(tree);
    }
}

/// A list that has room for all of its rows is sharp at both ends.
#[test]
fn a_list_that_fits_has_no_run_up() {
    let (mut tree, ..) = screen(3);
    drawn(&mut tree);
    assert_eq!(tree.trays(), (40.0, 30.0));
    assert_eq!(tree.runs_on().past, [0.0; 2]);
}

/// What stands over a tray takes a pointer before the row under it does, and a step finds it. A row
/// that shows past the list's end takes one too.
#[test]
fn what_stands_over_a_tray_lies_over_the_list() {
    let (mut tree, _, lines, blocks) = screen(20);
    rest_after_drawn(&mut tree, 10);
    let point = |tree: &mut Tree, y: f64| {
        tree.pointer(at(200.0, y, PointerKind::Move), &mut |_, _| false);
        tree.focus
    };
    assert_eq!(point(&mut tree, 70.0), Some(lines[0]));
    let under = tree.focus.replace(blocks[10]);
    assert_eq!(under, Some(lines[0]));
    let past = point(&mut tree, 390.0);
    assert!(
        past.is_some_and(|on| blocks[11..].contains(&on)),
        "{past:?}"
    );
    let (mut tree, _, lines, _) = screen(3);
    drawn(&mut tree);
    tree.menu(MenuEvent::Move(MenuDir::Up), &mut |_, _| false);
    assert_eq!(tree.focus, Some(lines[0]));
}

/// Steps come faster than the list follows. From its first row, which stands over the line above the
/// list then, a step up goes to that line all the same.
#[test]
fn a_step_leaves_a_list_that_has_yet_to_follow() {
    let (mut tree, _, lines, blocks) = screen(20);
    rest_after_drawn(&mut tree, 19);
    for _ in 0..19 {
        tree.menu(MenuEvent::Move(MenuDir::Up), &mut |_, _| false);
    }
    assert_eq!(tree.focus, Some(blocks[0]));
    assert!(tree.on_screen(blocks[0]).bottom < 50.0);
    tree.menu(MenuEvent::Move(MenuDir::Up), &mut |_, _| false);
    assert_eq!(tree.focus, Some(lines[0]));
}

/// The line above the list has tabs in it: that step goes back to the one that had focus last.
#[test]
fn a_step_out_of_a_list_goes_back_to_the_tab_it_left() {
    let (mut tree, list, _) = list(20);
    let line = tree.create(Kind::Scroll(Default::default()));
    tree.set(line, Attr::Sideways(true));
    tree.insert(list, line, false);
    let tabs = [0, 1, 2].map(|_| {
        let tab = block(&mut tree, 40.0);
        tree.set(tab, Attr::Width(Some(100.0)));
        tree.append(line, tab);
        tab
    });
    drawn(&mut tree);
    rest_after_drawn(&mut tree, 19);
    for _ in 0..19 {
        tree.menu(MenuEvent::Move(MenuDir::Up), &mut |_, _| false);
    }
    assert_eq!(tree.focus, Some(tabs[0]));
}

/// While a modal node stands the list keeps to its place, the tray at the foot is gone, and what stands
/// over the trays is drawn and takes no pointer.
#[test]
fn a_modal_node_has_the_foot_to_itself() {
    let (mut tree, scroll, lines, _) = screen(20);
    drawn(&mut tree);
    let modal = tree.create(Kind::Column);
    tree.set(modal, Attr::Modal(true));
    tree.set(modal, Attr::Height(Some(100.0)));
    let away = Absent {
        y: 100.0,
        opacity: 1.0,
        ..Absent::FADED
    };
    tree.set(modal, Attr::Enter(Some(Enter::From(away))));
    let key = block(&mut tree, 50.0);
    tree.append(modal, key);
    tree.append(tree.root(), modal);
    drawn(&mut tree);
    let (_, foot) = tree.trays();
    assert!(
        foot > 30.0 && foot < 50.0,
        "it gives way as that comes: {foot}"
    );
    for _ in 0..90 {
        drawn(&mut tree);
    }
    assert_eq!(tree.trays(), (40.0, 0.0));
    let [before, after] = drawn(&mut tree);
    let end = tree.on_screen(scroll).bottom as usize;
    assert!(!before[end + 2] && after[end + 2] && after[60] && !before[398]);
    assert!(!tree.pointer(at(200.0, 70.0, PointerKind::Move), &mut |_, _| false));
    assert_eq!(tree.focus, Some(key));
    tree.remove(modal);
    for _ in 0..90 {
        drawn(&mut tree);
    }
    assert_eq!(tree.trays(), (40.0, 50.0));
    assert!(tree.pointer(at(200.0, 70.0, PointerKind::Move), &mut |_, _| false));
    assert_eq!(tree.focus, Some(lines[0]));
}
