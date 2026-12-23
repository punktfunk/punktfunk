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
