//! A tray of keys that comes up under a list, and what of the list goes with it.

use super::*;

/// Where a tray is before it comes, `y` under its place.
fn under(y: f64) -> Absent {
    Absent {
        y,
        opacity: 1.0,
        ..Absent::FADED
    }
}

/// A list of ten blocks 50 high, called by their numbers, that each say how they look.
fn rows() -> (Tree, Vec<NodeId>, Vec<Seeing>) {
    let (mut tree, _, blocks) = list(10);
    let looks: Vec<Seeing> = blocks.iter().map(|_| Seeing::default()).collect();
    for (i, (b, look)) in blocks.iter().zip(&looks).enumerate() {
        tree.set(*b, Attr::Id(Some(i.to_string())));
        let painter = Painted::new(Looked(look.clone()));
        tree.set(*b, Attr::Painter(Some(painter)));
    }
    (tree, blocks, looks)
}

/// Under the list: a node that lifts the row called `id`, and a tray 100 high with a line of three
/// keys on it. Answers with the row's stand-in, how that one looks, the tray and its keys.
fn keyboard(tree: &mut Tree, id: &str) -> (NodeId, Seeing, NodeId, Vec<NodeId>) {
    let look = Seeing::default();
    let slot = tree.create(Kind::Paint(Some(Painted::new(Looked(look.clone())))));
    tree.set(slot, Attr::Lifts(Some(id.into())));
    tree.set(slot, Attr::Enter(Some(Enter::From(under(0.0)))));
    tree.set(slot, Attr::Exit(Some(under(0.0))));
    tree.append(tree.root(), slot);
    let tray = tree.create(Kind::Column);
    tree.set(tray, Attr::Modal(true));
    tree.set(tray, Attr::Height(Some(100.0)));
    tree.set(tray, Attr::Enter(Some(Enter::From(under(100.0)))));
    let keys = tree.create(Kind::Row);
    tree.set(keys, Attr::Line(true));
    tree.append(tray, keys);
    let all = (0..3).map(|_| {
        let key = block(tree, 50.0);
        tree.set(key, Attr::Grow(true));
        tree.append(keys, key);
        key
    });
    let all = all.collect();
    tree.append(tree.root(), tray);
    (slot, look, tray, all)
}

/// The place of what is drawn for `node`, from the top.
fn top(tree: &Tree, node: NodeId) -> f32 {
    tree.on_screen(node).top
}

/// Where its parent is too short, each gives way evenly and none under its least. What says no least
/// keeps its length.
#[test]
fn what_may_be_lower_gives_way_down_to_its_least() {
    let mut tree = Tree::default();
    let [fixed, a, b] = [0, 1, 2].map(|_| {
        let c = tree.create(Kind::Column);
        tree.set(c, Attr::Height(Some(100.0)));
        tree.append(tree.root(), c);
        c
    });
    tree.set(a, Attr::Least(Some(40.0)));
    tree.set(b, Attr::Least(Some(80.0)));
    let panel = tree.create(Kind::Paint(Some(Painted::new(Block(10.0)))));
    let air = 5.0;
    let (x, y) = (Align::Fill, Align::Fill);
    tree.set(panel, Attr::Pin(Some(Pin { x, y, air })));
    tree.append(b, panel);
    let high = |tree: &Tree| [fixed, a, b].map(|n| tree.node(n).rect.height());
    for (room, expect) in [
        (300.0, [100.0, 100.0, 100.0]),
        (280.0, [100.0, 90.0, 90.0]),
        (240.0, [100.0, 60.0, 80.0]),
        (100.0, [100.0, 40.0, 80.0]),
    ] {
        frame_at(&mut tree, (400.0, room), 1.0);
        assert_eq!(high(&tree), expect, "in {room}");
        let inside = tree.node(b).rect.with_inset((air, air));
        assert_eq!(
            tree.node(panel).rect,
            inside,
            "a panel fills what it is behind"
        );
    }
    // In a row it is the width that gives way.
    let mut tree = Tree::default();
    let row = tree.create(Kind::Row);
    tree.append(tree.root(), row);
    let cells = [0, 1].map(|_| {
        let c = block(&mut tree, 20.0);
        tree.set(c, Attr::Width(Some(100.0)));
        tree.set(c, Attr::Least(Some(0.0)));
        tree.append(row, c);
        c
    });
    frame_at(&mut tree, (150.0, 100.0), 1.0);
    let rects = cells.map(|c| tree.node(c).rect);
    assert_eq!(rects.map(|r| (r.width(), r.height())), [(75.0, 20.0); 2]);
}

/// A line that glides stays on the panel as it rises under the line and goes again.
#[test]
fn a_line_that_glides_rides_the_panel() {
    let (mut tree, scroll, _) = list(3);
    tree.set(scroll, Attr::Grow(true));
    let line = block(&mut tree, 30.0);
    tree.set(line, Attr::Glides(true));
    tree.append(tree.root(), line);
    rest_after(&mut tree, &[]);
    let foot = |tree: &Tree| tree.on_screen(line).bottom;
    let bottom = foot(&tree);

    let panel = block(&mut tree, 100.0);
    tree.set(panel, Attr::Enter(Some(Enter::From(under(100.0)))));
    tree.set(panel, Attr::Exit(Some(under(100.0))));
    tree.append(tree.root(), panel);
    let rides = |tree: &mut Tree| {
        for _ in 0..90 {
            frame(tree);
            let gap = tree.on_screen(panel).top - foot(tree);
            assert!(gap.abs() <= 1.0, "{gap} apart");
        }
    };
    rides(&mut tree);
    assert_eq!(foot(&tree), bottom - 100.0);
    tree.remove(panel);
    rest_after(&mut tree, &[]);
    assert_eq!(foot(&tree), bottom);
}

/// A line that yields gives way before the panel under it is lower than it would be, and is whole or
/// not there at all. It fades as it goes and as it comes back, and stands at once when it is new.
#[test]
fn a_line_that_yields_goes_before_the_panel_is_lower() {
    let mut tree = Tree::default();
    let line = tree.create(Kind::Text(Type::BODY, Tone::TEXT));
    let words = tree.create(Kind::Str("Type the PIN".into(), Type::BODY, Tone::TEXT));
    tree.set(line, Attr::Yields(true));
    tree.append(line, words);
    let panel = tree.create(Kind::Column);
    tree.set(panel, Attr::Height(Some(100.0)));
    tree.set(panel, Attr::Least(Some(40.0)));
    tree.append(tree.root(), line);
    tree.append(tree.root(), panel);
    let mut stands = |room: f32, frames: usize| {
        (0..frames).for_each(|_| frame_at(&mut tree, (400.0, room), 1.0));
        let (n, panel) = (tree.node(line), tree.node(panel).rect);
        (n.moved.opacity, n.rect.height(), panel.height())
    };
    let (seen, high, full) = stands(300.0, 1);
    assert!(seen == 1.0 && high > 10.0 && full == 100.0);
    let (seen, _, full) = stands(100.0 + high - 4.0, 2);
    assert!(seen > 0.1 && seen < 1.0 && full == 100.0, "{seen} {full}");
    assert_eq!(stands(100.0 + high - 4.0, 90), (0.0, high - 4.0, 100.0));
    assert_eq!(stands(80.0, 1), (0.0, 0.0, 80.0));
    let (seen, _, _) = stands(100.0 + high, 2);
    assert!(seen > 0.0 && seen < 1.0, "{seen}");
    assert_eq!(stands(100.0 + high, 90), (1.0, high, 100.0));
}

/// A line that gave way and is told to yield no more takes its room again at once, and fades in there
/// from as much of it as there was, also while it still fades out.
#[test]
fn a_line_that_yields_no_more_comes_back() {
    for gone in [5, 90] {
        let mut tree = Tree::default();
        let line = block(&mut tree, 40.0);
        tree.set(line, Attr::Yields(true));
        let panel = tree.create(Kind::Column);
        tree.set(panel, Attr::Height(Some(100.0)));
        tree.set(panel, Attr::Least(Some(40.0)));
        tree.append(tree.root(), line);
        tree.append(tree.root(), panel);
        frame(&mut tree);
        let seen = |tree: &mut Tree| {
            frame_at(tree, (400.0, 100.0), 1.0);
            tree.node(line).moved.opacity
        };
        let mut was = 1.0;
        (0..gone).for_each(|_| was = seen(&mut tree));
        assert!(was < 0.8 && (was == 0.0) == (gone == 90), "{was}");
        tree.set(line, Attr::Yields(false));
        let is = seen(&mut tree);
        assert!((is - was).abs() < 0.2, "{was} then {is}");
        assert_eq!(tree.node(line).rect.height(), 40.0);
        (0..90).for_each(|_| was = seen(&mut tree));
        assert_eq!(was, 1.0);
        assert!(!tree.animating());
    }
}

/// Left and right stop at the ends of a line, though another target lies that way, and up and down
/// leave it. It is so before a frame has placed anything, too.
#[test]
fn a_step_stops_at_the_end_of_a_line() {
    use MenuDir::{Down, Left, Right};
    let mut tree = Tree::default();
    let lines = [(2, 0.0), (3, 40.0)].map(|(count, lead)| {
        let row = tree.create(Kind::Row);
        tree.set(row, Attr::Line(true));
        let gap = tree.create(Kind::Column);
        tree.set(gap, Attr::Width(Some(lead)));
        tree.append(row, gap);
        tree.append(tree.root(), row);
        let cells = (0..count).map(|_| {
            let c = block(&mut tree, 40.0);
            tree.set(c, Attr::Width(Some(100.0)));
            tree.append(row, c);
            c
        });
        cells.collect::<Vec<_>>()
    });
    let go = |tree: &mut Tree, dir| {
        let pulse = tree.menu(MenuEvent::Move(dir), &mut |_, _| false);
        (matches!(pulse, Some(MenuPulse::Move)), tree.focus.unwrap())
    };
    assert_eq!(go(&mut tree, Right), (true, lines[0][1]));
    assert_eq!(go(&mut tree, Right), (false, lines[0][1]));
    frame(&mut tree);
    assert_eq!(
        go(&mut tree, Right),
        (false, lines[0][1]),
        "one lies right of it"
    );
    assert_eq!(go(&mut tree, Left), (true, lines[0][0]));
    assert_eq!(go(&mut tree, Down), (true, lines[1][0]));
    assert_eq!(go(&mut tree, Left), (false, lines[1][0]));
}

/// A row that another node lifts goes to that one's place and back to its own. On the way and there
/// the other one is drawn for it, looks as it does and is where a person types into it.
#[test]
fn a_lifted_row_leaves_its_place_and_goes_back() {
    let (mut tree, blocks, looks) = rows();
    rest_after(&mut tree, &[MenuDir::Down; 2]);
    let home = tree.on_screen(blocks[2]);
    let holds = Input {
        label: "Name".into(),
        text: Some("ab".into()),
        digits: false,
        system: false,
    };
    tree.set(blocks[2], Attr::Input(Some(holds)));
    frame(&mut tree);
    assert_eq!(tree.field().unwrap().rect, home);
    let (slot, look, tray, _) = keyboard(&mut tree, "2");
    looks[2].set(None);
    frame(&mut tree);
    let lit = look.get().expect("drawn").focus;
    assert!(lit > 0.5, "it had focus until now: {lit}");
    let mut was = home.top - 1.0;
    let mut ways = 0;
    for _ in 0..90 {
        let now = top(&tree, slot);
        assert!(looks[2].take().is_none(), "the row itself is not drawn");
        assert_eq!(tree.field().unwrap().rect.top, now);
        assert!(now >= was || now > 145.0, "{was} {now}");
        ways += usize::from(now > was && now < 145.0);
        was = now;
        frame(&mut tree);
    }
    assert!(ways > 5, "it goes there");
    assert_eq!((was, top(&tree, tray)), (150.0, 200.0));
    assert_eq!(look.get().unwrap().focus, 0.0, "focus is on a key");

    tree.set(blocks[2], Attr::Input(None));
    tree.remove(slot);
    tree.remove(tray);
    let mut ways = 0;
    while looks[2].take().is_none() {
        frame(&mut tree);
        ways += 1;
        assert!(ways < 60, "it comes back");
    }
    assert!(ways > 5 && tree.field().is_none());
    assert_eq!(tree.on_screen(blocks[2]), home);

    // Under Reduce Motion it is there at once, and back at once.
    let (slot, _, tray, _) = keyboard(&mut tree, "2");
    frame_reduced(&mut tree);
    assert_eq!(top(&tree, slot), 150.0);
    assert!(looks[2].take().is_none());
    tree.remove(slot);
    tree.remove(tray);
    frame_reduced(&mut tree);
    assert!(looks[2].take().is_some());
}

/// Where a list gets shorter or longer, its end goes to the new place on a spring, and so does what
/// it can then no longer scroll to. Under Reduce Motion both are there at once.
#[test]
fn the_end_of_a_list_goes_where_it_has_to() {
    let (mut tree, blocks, _) = rows();
    rest_after(&mut tree, &[MenuDir::Down; 9]);
    let whole = list_end(&tree);
    let last = |tree: &Tree| tree.on_screen(blocks[9]).bottom;
    assert_eq!(last(&tree), 300.0);
    let (slot, _, tray, _) = keyboard(&mut tree, "9");
    tree.set(tray, Attr::Shown(false));
    let mut seen = vec![(whole, 300.0)];
    for _ in 0..60 {
        frame(&mut tree);
        let (now, was) = ((list_end(&tree), last(&tree)), *seen.last().unwrap());
        assert!(
            was.0 - now.0 < 40 && was.1 - now.1 < 40.0,
            "{was:?} {now:?}"
        );
        seen.push(now);
    }
    assert_eq!(last(&tree), 150.0, "its last row stays at its end");
    assert!(!tree.animating());
    tree.remove(slot);
    tree.remove(tray);
    frame_reduced(&mut tree);
    assert_eq!(list_end(&tree), whole);
}

/// What stands under a list and glides goes with the list's end as a tray comes, and back as it goes.
/// Under Reduce Motion it is there at once.
#[test]
fn what_glides_goes_with_the_end_of_the_list() {
    let (mut tree, _, _) = rows();
    let line = block(&mut tree, 20.0);
    tree.set(line, Attr::Glides(true));
    tree.append(tree.root(), line);
    frame(&mut tree);
    assert_eq!(top(&tree, line), 280.0, "a new one stands at once");
    let (slot, _, tray, _) = keyboard(&mut tree, "2");
    let mut last = 280.0;
    for _ in 0..60 {
        frame(&mut tree);
        let now = top(&tree, line);
        assert!((now - last).abs() < 40.0 && now >= 129.0, "{last} {now}");
        last = now;
    }
    assert_eq!(last, 130.0);
    tree.remove(slot);
    tree.remove(tray);
    frame(&mut tree);
    let now = top(&tree, line);
    assert!(now > 130.0 && now < 200.0, "{now}");
    (0..60).for_each(|_| frame(&mut tree));
    keyboard(&mut tree, "2");
    frame_reduced(&mut tree);
    assert_eq!(top(&tree, line), 130.0);
}

/// While a node hides focus, no row in it looks as if it had any, no plate shows and nothing is said.
/// A step still goes to the next row, and that one shows it as soon as the node hides it no more.
#[test]
fn a_node_can_hide_which_row_has_focus() {
    let (mut tree, blocks, looks) = rows();
    let list = tree.nodes.parent(blocks[0]).unwrap();
    tree.set(blocks[1], Attr::Label(Some("Two".into())));
    rest_after(&mut tree, &[]);
    assert!(looks[0].take().unwrap().on && tree.plate_rect().is_some());
    tree.set(list, Attr::HidesFocus(true));
    rest_after(&mut tree, &[MenuDir::Down]);
    assert!(looks.iter().all(|l| l.take().is_none_or(|l| !l.on)));
    assert!(tree.plate_rect().is_none() && tree.spoken().is_none());
    assert_eq!(tree.focus, Some(blocks[1]));
    tree.set(list, Attr::HidesFocus(false));
    rest_after(&mut tree, &[]);
    assert!(looks[1].take().unwrap().on && tree.plate_rect().is_some());
    assert_eq!(tree.spoken(), Some("Two"));
}

/// Where a line that yields goes from over a list, the list's rows and its start set out from where
/// they were, though they are laid out higher at once.
#[test]
fn a_list_sets_out_from_under_the_line_that_gave_way() {
    let (mut tree, scroll, blocks) = list(4);
    let line = block(&mut tree, 40.0);
    tree.set(line, Attr::Yields(true));
    tree.insert(scroll, line, false);
    frame(&mut tree);
    let tray = tree.create(Kind::Column);
    tree.set(tray, Attr::Height(Some(300.0)));
    tree.append(tree.root(), tray);
    let mut last = top(&tree, blocks[0]);
    assert_eq!((last, tree.node(scroll).rect.top), (40.0, 40.0));
    for i in 0..60 {
        frame(&mut tree);
        let now = top(&tree, blocks[0]);
        assert!(last - now < 12.0 && (i > 0 || now > 28.0), "{last} {now}");
        last = now;
    }
    let offset = tree.scrolled(scroll).unwrap().scroll.offset;
    assert_eq!((last, tree.node(scroll).rect.top), (-offset, 0.0));
    assert!(!tree.animating());
}

/// The line and the list end between two pixels here. A row that sets out is on the pixel it was on.
#[test]
fn a_row_sets_out_from_its_own_pixel() {
    let (mut tree, scroll, blocks) = list(4);
    tree.set(scroll, Attr::Least(Some(110.0)));
    let line = block(&mut tree, 122.0);
    tree.set(line, Attr::Yields(true));
    tree.insert(scroll, line, false);
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 560)).unwrap();
    let mut tops = |tree: &mut Tree| {
        let (ui, rect) = (Frame::default(), Rect::from_wh(400.0, 560.0));
        let mut fire = |_, _| false;
        // No time goes by.
        FONTS.with(|f| tree.frame(surface.canvas(), &ui, f, rect, 1.35, 0.0, &mut fire));
        [0, 1, 2, 3].map(|i| top(tree, blocks[i]))
    };
    let was = tops(&mut tree);
    let tray = tree.create(Kind::Column);
    tree.set(tray, Attr::Height(Some(298.0)));
    tree.append(tree.root(), tray);
    let is = tops(&mut tree);
    let off = was.iter().zip(is).map(|(was, is)| (was - is).abs());
    assert!(off.fold(0.0, f32::max) <= 0.5, "{was:?} then {is:?}");
}

/// The plate that fades out on the row that had focus rises with it.
#[test]
fn a_fading_plate_rises_with_its_row() {
    let (mut tree, scroll, blocks) = list(4);
    let line = block(&mut tree, 40.0);
    tree.set(line, Attr::Yields(true));
    tree.set(line, Attr::Focusable(None));
    tree.insert(scroll, line, false);
    rest_after(&mut tree, &[]);
    let tray = tree.create(Kind::Column);
    tree.set(tray, Attr::Height(Some(300.0)));
    tree.set(tray, Attr::Modal(true));
    let key = block(&mut tree, 40.0);
    tree.set(key, Attr::Bare(true));
    tree.append(tray, key);
    tree.append(tree.root(), tray);
    let mut frames = 0;
    frame(&mut tree);
    assert_eq!(tree.focus, Some(key));
    while let Some((plate, _)) = tree.plate_rect() {
        let row = top(&tree, blocks[0]);
        assert!((plate.top - row).abs() < 0.01, "{plate:?} on {row}");
        frame(&mut tree);
        frames += 1;
    }
    assert!(frames > 5, "the plate is gone after {frames} frames");
}

/// The bottom of the first thing drawn that is as wide as the tree: the list's own space.
fn list_end(tree: &Tree) -> i32 {
    let wide = tree.painted().iter().find(|r| r.width() > 400);
    wide.expect("a list that scrolls").bottom
}

/// While the platform's keyboard types into the open field, OK is done and Back closes it from
/// wherever focus is, nothing else of a pad does anything, and no node shows focus. A pointer still
/// finds the rows.
#[test]
fn the_platforms_keyboard_has_ok_and_back() {
    let (mut tree, blocks, looks) = rows();
    tree.name(blocks[2], 5);
    for event in ["secondary", "back"] {
        tree.listen(blocks[2], event, true);
    }
    rest_after(&mut tree, &[MenuDir::Down]);
    let holds = |system| Input {
        label: "Name".into(),
        text: None,
        digits: false,
        system,
    };
    tree.set(blocks[2], Attr::Input(Some(holds(false))));
    frame(&mut tree);
    assert!(looks[1].get().unwrap().on);
    tree.set(blocks[2], Attr::Input(Some(holds(true))));
    let mut heard = Vec::new();
    let mut hear = |name, ev: Event| {
        heard.push((name, ev));
        true
    };
    use MenuEvent::{Back, Confirm, JumpForward, Move, Secondary, Tertiary};
    for ev in [
        Move(MenuDir::Down),
        Tertiary,
        Secondary,
        JumpForward,
        Confirm,
        Back,
    ] {
        assert!(tree.menu(ev, &mut hear).is_none(), "{ev:?}");
    }
    assert_eq!(heard, [(5, Event::Secondary), (5, Event::Back)]);
    assert_eq!(tree.focus, Some(blocks[1]));
    for _ in 0..60 {
        frame(&mut tree);
    }
    let look = looks[1].get().unwrap();
    assert!(!look.on && look.focus == 0.0 && tree.plate_rect().is_none());
    assert!(!tree.animating());
    assert!(tree.pointer(at(20.0, 170.0, PointerKind::Press), &mut |_, _| true));
    assert_eq!(tree.focus, Some(blocks[3]));
    tree.set(blocks[2], Attr::Input(None));
    frame(&mut tree);
    assert!(looks[3].get().unwrap().on && tree.plate_busy());
}

/// A node that shows focus by itself has no plate. A press on it is in its look and fades, also under
/// Reduce Motion.
#[test]
fn a_bare_node_has_no_plate_and_shows_a_press() {
    let (mut tree, blocks, looks) = rows();
    tree.set(blocks[1], Attr::Bare(true));
    rest_after(&mut tree, &[]);
    assert!(tree.plate_rect().is_some());
    rest_after(&mut tree, &[MenuDir::Down]);
    assert!(tree.plate_rect().is_none() && looks[1].get().unwrap().on);
    for draw in [frame, frame_reduced] {
        assert!(!tree.animating());
        tree.menu(MenuEvent::Confirm, &mut |_, _| true);
        draw(&mut tree);
        let pressed = looks[1].get().unwrap().pressed;
        assert!(pressed > 0.5 && tree.animating(), "{pressed}");
        assert_eq!(looks[0].get().unwrap().pressed, 0.0);
        for _ in 0..90 {
            draw(&mut tree);
        }
        assert_eq!(looks[1].get().unwrap().pressed, 0.0);
    }
}
