//! How the tree moves what it draws, frame by frame on a clock the test holds.

use super::*;

/// The spring the tests send things on.
const KC: (f64, f64) = crate::anim::springs::FOCUS.kc();

/// The tree's clock and its node's age, as last handed to it. `spins` under Reduce Motion too.
#[derive(Clone)]
struct Clock {
    read: Rc<Cell<(f64, f64)>>,
    spins: bool,
}

impl PartialEq for Clock {
    fn eq(&self, other: &Clock) -> bool {
        Rc::ptr_eq(&self.read, &other.read)
    }
}

impl Painter for Clock {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(40.0), 50.0)
    }

    fn reads_clock(&self, reduced: bool) -> bool {
        self.spins || !reduced
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, _: f64, look: &Look) {
        self.read.set((look.t, look.age));
        let hand = Rect::from_xywh(rect.left, rect.top, (look.t % 1.0) as f32 * 40.0, 50.0);
        canvas.draw_rect(hand, &crate::theme::fill(ui.ink(Tone::FULL)));
    }
}

/// A list of ten blocks with a clock in place of the first, half a second after its first frame.
fn clocked(spins: bool) -> (Tree, [NodeId; 2], Clock) {
    let (mut tree, scroll, _) = list(9);
    for _ in 0..30 {
        frame(&mut tree);
    }
    let clock = block(&mut tree, 50.0);
    let painter = Clock {
        read: Rc::default(),
        spins,
    };
    tree.set(clock, Attr::Painter(Some(Painted::new(painter.clone()))));
    let first = tree.child(scroll, 0);
    tree.insert(first, clock, false);
    (tree, [scroll, clock], painter)
}

/// A painter that reads the clock gets the time and its node's age, and costs no edit and no layout.
#[test]
fn a_painter_reads_the_clock() {
    let (mut tree, _, Clock { read, .. }) = clocked(true);
    frame(&mut tree);
    let (from, age) = read.get();
    assert!((from - 31.0 / 60.0).abs() < 1e-9 && age == 0.0);
    for n in 1..60 {
        frame(&mut tree);
        let (t, age) = read.get();
        assert!((t - from - age).abs() < 1e-9 && (age - f64::from(n) / 60.0).abs() < 1e-9);
        assert_eq!(tree.done, tree::Work::default());
    }
    assert!(tree.animating(), "it goes on");
}

/// Frames come for a clock only while a person can see it.
#[test]
fn a_clock_out_of_sight_asks_for_no_frame() {
    type Hide = fn(&mut Tree, [NodeId; 2], bool);
    fn send(tree: &mut Tree, node: NodeId, moves: Moves, to: f64) {
        tree.set(node, Attr::Send(moves, Some(To(to, KC))));
    }
    let ways: [(&str, Hide); 4] = [
        ("scrolled out", |t, _, out| {
            let dir = if out { MenuDir::Down } else { MenuDir::Up };
            for _ in 0..9 {
                t.menu(MenuEvent::Move(dir), &mut |_, _| false);
            }
        }),
        ("past the surface", |t, [scroll, _], out| {
            send(t, scroll, Moves::Y, if out { -400.0 } else { 0.0 });
        }),
        ("cut away", |t, [scroll, _], out| {
            t.set(t.root(), Attr::Cut(true));
            send(t, scroll, Moves::Y, if out { 400.0 } else { 0.0 });
        }),
        ("at no strength", |t, [_, clock], out| {
            send(t, clock, Moves::Opacity, if out { 0.0 } else { 1.0 });
        }),
    ];
    let on = Stage {
        rect: Rect::from_wh(400.0, 300.0),
        k: 1.0,
        fonts: test_fonts(&[]),
    };
    for (what, hide) in ways {
        let (mut tree, nodes, _) = clocked(true);
        for out in [false, true, false] {
            hide(&mut tree, nodes, out);
            for _ in 0..120 {
                on.draw(&mut tree);
            }
            assert_eq!((tree.animating(), on.needs(&tree)), (!out, !out), "{what}");
        }
    }
}

/// Under Reduce Motion a spinner turns on and a pulse stands still.
#[test]
fn a_painter_says_what_it_does_under_reduce_motion() {
    for spins in [true, false] {
        let (mut tree, _, Clock { read, .. }) = clocked(spins);
        for _ in 0..90 {
            frame_reduced(&mut tree);
        }
        assert_eq!((tree.animating(), read.get().1 > 1.0), (spins, spins));
        assert_eq!(read.get().0 == 0.0, !spins);
    }
}

/// The frames after which what leaves is gone at the latest.
const GONE: usize = 37;

/// Below its place, and a little smaller there.
const BELOW: Absent = Absent {
    y: 40.0,
    scale: 0.9,
    ..Absent::FADED
};

/// Draws until nothing moves, and answers how many frames that took.
fn settle(tree: &mut Tree) -> usize {
    let frames = (0..200).find(|_| {
        frame(tree);
        !tree.animating()
    });
    frames.expect("it settles") + 1
}

/// A list of three blocks, and at the tree's foot a panel with a block of its own that listens for
/// everything.
fn panelled(enter: Option<Enter>) -> (Tree, NodeId, NodeId) {
    let (mut tree, _, _) = list(3);
    let panel = tree.create(Kind::Column);
    let foot = Pin {
        x: Align::Start,
        y: Align::End,
        air: 0.0,
    };
    tree.set(panel, Attr::Pin(Some(foot)));
    tree.set(panel, Attr::Enter(enter));
    let key = block(&mut tree, 60.0);
    tree.name(key, 7);
    tree.set(key, Attr::Width(Some(400.0)));
    tree.set(key, Attr::Id(Some("key".into())));
    for what in [
        "focus", "blur", "back", "text", "pointer", "rest", "activate",
    ] {
        tree.listen(key, what, true);
    }
    tree.append(panel, key);
    tree.append(tree.root(), panel);
    (tree, panel, key)
}

/// How far off its place a node is drawn, and its opacity.
fn stand(tree: &Tree, node: NodeId) -> (f32, f32) {
    let moved = tree.node(node).moved;
    (moved.by.1, moved.opacity)
}

/// A part of a screen that is shown and hidden goes out and comes in by itself, keeps its room, and
/// costs one edit and no layout. While it goes nothing can be done with it.
#[test]
fn a_part_that_is_hidden_leaves() {
    let (mut tree, panel, key) = panelled(Some(Enter::From(BELOW)));
    frame(&mut tree);
    let from = stand(&tree, panel);
    assert!(from.0 > 36.0 && from.1 < 0.1, "{from:?}");
    settle(&mut tree);
    assert_eq!(stand(&tree, panel), (0.0, 1.0));
    assert!(tree.focus_on("key", &mut |_, _| false));
    frame(&mut tree);
    let laid = tree.rects();

    tree.set(panel, Attr::Shown(false));
    tree.set(
        key,
        Attr::Input(Some(Input {
            text: Some(String::new()),
            digits: false,
        })),
    );
    let mut heard = Vec::new();
    let mut was = (0.0, 1.0);
    for n in 1.. {
        let over = at(200.0, 270.0, [PointerKind::Press, PointerKind::Move][n % 2]);
        let mut fire = |name, ev: Event| {
            heard.push((name, ev.name()));
            name == 7
        };
        tree.pointer(over, &mut fire);
        tree.menu(MenuEvent::Back, &mut fire);
        assert!(!tree.focus_on("key", &mut fire) && !tree.text("a", &mut fire));
        frame_heard(&mut tree, (400.0, 300.0), 1.0, &mut fire);
        assert_eq!(tree.done.layouts, 0);
        assert!(tree.focus != Some(key) && tree.field().is_none());
        if tree.node(panel).gone() {
            assert!(n < GONE && was.1 < 0.1, "{n} frames, {was:?}");
            break;
        }
        let now = stand(&tree, panel);
        assert!(now.0 > was.0 && now.1 < was.1, "{was:?} {now:?}");
        was = now;
    }
    assert!(heard.iter().all(|(name, _)| *name != 7), "{heard:?}");
    settle(&mut tree);
    assert!(tree.stand().iter().all(|(.., rect, _)| rect.top < 240.0));
    assert_eq!(tree.rects(), laid, "its room is kept");

    tree.set(panel, Attr::Shown(true));
    settle(&mut tree);
    assert_eq!(stand(&tree, panel), (0.0, 1.0));
    assert!(tree.focus_on("key", &mut |_, _| false));
}

/// What is hidden from the start is not there, and what is shown from the start is.
#[test]
fn a_part_starts_as_its_owner_has_it() {
    for on in [true, false] {
        let (mut tree, panel, _) = panelled(None);
        tree.set(panel, Attr::Shown(on));
        frame(&mut tree);
        assert_eq!(tree.node(panel).gone(), !on);
        assert_eq!(tree.targets().len(), 3 + usize::from(on));
        let steps = settle(&mut tree);
        assert!(steps <= 2, "nothing moves: {steps}");
    }
}

/// One that turns round on its way goes on from where it is, as fast as it was, whether its owner
/// hid it or removed it and made it again.
#[test]
fn what_comes_back_turns_round_where_it_is() {
    for removed in [false, true] {
        let (mut tree, panel, key) = panelled(None);
        let node = if removed { key } else { panel };
        tree.set(node, Attr::Enter(Some(Enter::From(BELOW))));
        settle(&mut tree);
        match removed {
            true => tree.remove(key),
            false => tree.set(panel, Attr::Shown(false)),
        }
        let mut at = [0.0; 3];
        for _ in 0..5 {
            frame(&mut tree);
            at = [at[1], at[2], stand(&tree, node).0];
        }
        let back = match removed {
            true => {
                let new = block(&mut tree, 60.0);
                tree.set(new, Attr::Id(Some("key".into())));
                tree.set(new, Attr::Enter(Some(Enter::From(BELOW))));
                tree.append(panel, new);
                new
            }
            false => {
                tree.set(panel, Attr::Shown(true));
                panel
            }
        };
        let mut furthest = at[2];
        for n in 0..60 {
            frame(&mut tree);
            at = [at[1], at[2], stand(&tree, back).0];
            let jolt = (at[2] - at[1]) - (at[1] - at[0]);
            // The spring pulls back with its whole force, a hundredth of its way a frame squared.
            let force = 40.0 * crate::anim::TRAY_K as f32 / 3600.0;
            assert!(
                jolt.abs() <= 1.5 * force,
                "frame {n} jolts by {jolt}: {at:?}"
            );
            furthest = furthest.max(at[2]);
        }
        assert!(furthest > at[0] && furthest < 40.0, "it slows down first");
        assert_eq!(stand(&tree, back), (0.0, 1.0));
        assert_eq!(tree.nodes.get_node_context(key).is_some(), !removed);
    }
}

/// A removed node leaves its room at once and goes in the place where it was, under what comes after
/// it. Then nothing of it is left.
#[test]
fn a_removed_node_leaves_where_it_was() {
    let (mut tree, scroll, blocks) = list(4);
    let held = tree.create(Kind::Column);
    tree.append(scroll, held);
    let inner = block(&mut tree, 50.0);
    tree.set(inner, Attr::Exit(Some(BELOW)));
    let plain = block(&mut tree, 50.0);
    tree.append(held, inner);
    tree.append(held, plain);
    tree.set(blocks[1], Attr::Enter(Some(Enter::Card(1))));
    settle(&mut tree);
    let all = tree.nodes.total_node_count();
    let was = tree.on_screen(blocks[1]);

    tree.remove(blocks[1]);
    tree.remove(held);
    tree.remove(blocks[3]);
    frame(&mut tree);
    assert_eq!(tree.on_screen(blocks[2]).top, was.top, "closed up at once");
    let now = tree.on_screen(blocks[1]);
    assert!(now.top > was.top && now.top < was.top + 12.0 && now.width() < was.width());
    let lives = |t: &Tree, n: NodeId| t.nodes.get_node_context(n).is_some();
    assert!(lives(&tree, inner), "it leaves out of what goes at once");
    assert!(!lives(&tree, plain) && !lives(&tree, blocks[3]));
    let order: Vec<_> = tree.stand().into_iter().map(|s| s.0).rev().collect();
    let place = |n: NodeId| order.iter().position(|o| *o == u64::from(n));
    assert!(place(blocks[1]) < place(blocks[2]) && place(blocks[1]).is_some());
    for _ in 1..GONE {
        frame(&mut tree);
        assert_eq!(tree.done, tree::Work::default());
    }
    assert!(!tree.animating());
    assert_eq!(tree.nodes.total_node_count(), all - 5);
}

/// What nobody sees go does not: it was never drawn, is out of view, or the tree has a new size.
#[test]
fn what_is_out_of_sight_goes_at_once() {
    let (mut tree, scroll, blocks) = list(9);
    for b in &blocks {
        tree.set(*b, Attr::Exit(Some(Absent::FADED)));
    }
    settle(&mut tree);
    let new = block(&mut tree, 50.0);
    tree.set(new, Attr::Exit(Some(Absent::FADED)));
    tree.append(scroll, new);
    tree.remove(new);
    tree.remove(blocks[8]);
    assert!(tree.leaving.is_empty());
    tree.remove(blocks[0]);
    assert_eq!(tree.leaving, [blocks[0]]);
    frame_at(&mut tree, (400.0, 280.0), 1.0);
    assert!(tree.leaving.is_empty() && !tree.stand().iter().any(|s| s.0 == u64::from(blocks[0])));

    tree.set(scroll, Attr::Shown(false));
    settle(&mut tree);
    tree.remove(blocks[1]);
    assert!(tree.leaving.is_empty(), "what holds it has left");
}

/// However slowly its spring goes, what leaves is gone at its deadline.
#[test]
fn what_leaves_has_a_deadline() {
    let slow = Absent {
        spring: (1.0, 2.0),
        ..BELOW
    };
    let (mut tree, panel, key) = panelled(None);
    tree.set(panel, Attr::Exit(Some(slow)));
    tree.set(key, Attr::Exit(Some(slow)));
    settle(&mut tree);
    tree.remove(key);
    tree.set(panel, Attr::Shown(false));
    let mut frames = 0;
    while !tree.node(panel).gone() {
        frame(&mut tree);
        frames += 1;
    }
    assert_eq!(frames, GONE - 1);
    assert!(tree.leaving.is_empty() && !tree.animating());
}

/// A row's painter takes it out as it brought it in. Under Reduce Motion it fades where it is.
#[test]
fn a_row_that_is_hidden_goes_as_it_came() {
    let (mut tree, _, blocks) = list(2);
    let seen = Seen::default();
    tree.set(blocks[1], Attr::Painter(Some(Painted::new(seen.clone()))));
    tree.set(blocks[1], Attr::Enter(Some(Enter::Row(1))));
    settle(&mut tree);
    tree.set(blocks[1], Attr::Shown(false));
    for _ in 0..5 {
        frame(&mut tree);
    }
    let at = seen.0.get().unwrap().arrived;
    assert!(at.travel > 0.0 && at.travel < 0.9 && at.fade < 0.9);
    assert_eq!(stand(&tree, blocks[1]), (0.0, 1.0));

    let (mut tree, panel, _) = panelled(Some(Enter::From(BELOW)));
    for _ in 0..60 {
        frame_reduced(&mut tree);
    }
    tree.set(panel, Attr::Shown(false));
    for _ in 0..5 {
        frame_reduced(&mut tree);
    }
    let (off, opacity) = stand(&tree, panel);
    assert!(off == 0.0 && opacity > 0.0 && opacity < 0.9);
}

/// A list that leaves while it flies goes on to where it was going, and a finger lets go of it.
#[test]
fn a_scroll_that_leaves_flies_on() {
    let (mut tree, scroll, _) = list(20);
    settle(&mut tree);
    drag(&mut tree, -120.0);
    tree.scrolled(scroll).unwrap().scroll.release(900.0);
    frame(&mut tree);
    tree.set(scroll, Attr::Shown(false));
    let mut was = tree.scrolled(scroll).unwrap().scroll.offset;
    for _ in 0..8 {
        frame(&mut tree);
        let now = tree.scrolled(scroll).unwrap().scroll.offset;
        assert!(now > was, "{was} {now}");
        was = now;
    }
    assert!(!tree.pan(at(200.0, 100.0, PointerKind::Pan { dx: 0.0, dy: 30.0 })));
}
