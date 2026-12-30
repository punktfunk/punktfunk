//! How the tree moves what it draws, frame by frame on a clock the test holds.

use super::*;
use crate::motionprobe::{Drew, Rules, DT};
use std::cell::RefCell;

mod children;
mod forms;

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
/// Prints what a frame takes in which nothing else moves.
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
    tree.clock(7.0);
    frame(&mut tree);
    let (t, age) = read.get();
    assert!(t == 7.0 && (age - 1.0).abs() < 1e-9, "the owner's time");
    let (ui, rect) = (Frame::default(), Rect::from_wh(400.0, 300.0));
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
    let start = std::time::Instant::now();
    FONTS.with(|fonts| {
        for _ in 0..500 {
            tree.frame(surface.canvas(), &ui, fonts, rect, 1.0, DT, &mut |_, _| {
                false
            });
        }
    });
    println!("a clock alone: {:?} a frame", start.elapsed() / 500);
}

/// Frames come for a clock only while a person can see it.
#[test]
fn a_clock_out_of_sight_asks_for_no_frame() {
    type Hide = fn(&mut Tree, [NodeId; 2], bool);
    fn send(tree: &mut Tree, node: NodeId, moves: Moves, to: f64) {
        tree.set(node, Attr::Send(moves, Some(To(to, KC))));
    }
    let ways: [(&str, Hide); 3] = [
        ("scrolled out", |t, _, out| {
            let dir = if out { MenuDir::Down } else { MenuDir::Up };
            for _ in 0..9 {
                t.menu(MenuEvent::Move(dir), &mut |_, _| false);
            }
        }),
        ("past the surface", |t, [scroll, _], out| {
            send(t, scroll, Moves::Y, if out { -400.0 } else { 0.0 });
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
            label: "Name".into(),
            text: Some(String::new()),
            digits: false,
            system: false,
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

/// An owner hears that a part has left by the name it gave it: not on the way out, and not of one that
/// is there, was removed or never was.
#[test]
fn an_owner_hears_that_a_part_has_left() {
    let (mut tree, panel, key) = panelled(Some(Enter::From(BELOW)));
    tree.set(panel, Attr::Id(Some("panel".into())));
    settle(&mut tree);
    assert!(!tree.has_left("panel") && !tree.has_left("nobody"));
    tree.set(panel, Attr::Shown(false));
    for _ in 0..GONE {
        frame(&mut tree);
        assert_eq!(tree.has_left("panel"), tree.node(panel).gone());
    }
    assert!(tree.has_left("panel") && !tree.has_left("key"));
    tree.set(panel, Attr::Shown(true));
    frame(&mut tree);
    assert!(!tree.has_left("panel"));

    settle(&mut tree);
    tree.set(key, Attr::Exit(Some(BELOW)));
    tree.remove(key);
    settle(&mut tree);
    assert!(!tree.has_left("key"));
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
        speed: Speed::Spring(1.0, 2.0),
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

/// What has a speed of its own comes and leaves by that: slower the nearer it is, evenly in a time
/// longer than a spring gets, or at once. Turned round, it goes on from where it is at the speed of
/// its new way.
#[test]
fn a_part_comes_and_leaves_in_its_own_time() {
    let dt = 1.0 / 60.0;
    let faded = |speed| Absent {
        speed,
        ..Absent::FADED
    };
    let (mut tree, panel, _) = panelled(Some(Enter::From(faded(Speed::Eased(0.1)))));
    tree.set(panel, Attr::Exit(Some(faded(Speed::Over(1.0)))));
    let near = |tree: &Tree, want: f64, n: u32| {
        let is = f64::from(stand(tree, panel).1);
        assert!((is - want).abs() < 0.002, "frame {n}: {is} and not {want}");
    };
    for n in 1..=30 {
        frame(&mut tree);
        near(&tree, 1.0 - (-f64::from(n) * dt / 0.1).exp(), n);
    }
    settle(&mut tree);

    tree.set(panel, Attr::Shown(false));
    for n in 1..=30 {
        frame(&mut tree);
        near(&tree, 1.0 - f64::from(n) * dt, n);
    }
    tree.set(panel, Attr::Shown(true));
    frame(&mut tree);
    near(&tree, 1.0 - 0.5 * (-dt / 0.1).exp(), 1);
    settle(&mut tree);

    tree.set(panel, Attr::Shown(false));
    for n in 1..60 {
        frame(&mut tree);
        near(&tree, 1.0 - f64::from(n) * dt, n);
        assert!(tree.animating() && !tree.node(panel).gone());
    }
    frame(&mut tree);
    assert!(tree.node(panel).gone() && !tree.animating());

    tree.set(panel, Attr::Exit(Some(faded(Speed::Over(0.0)))));
    tree.set(panel, Attr::Shown(true));
    settle(&mut tree);
    tree.remove(panel);
    frame(&mut tree);
    assert!(tree.leaving.is_empty() && !tree.animating());
}

/// Lines of small letters, each on its own and as a paragraph. In each another letter stands half-way
/// between two of the quarters of a pixel that a letter is drawn on.
#[derive(PartialEq)]
struct Words;

impl Painter for Words {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (700.0, 800.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (words, ink) = (fonts.at(Type::CAPTION, k), ui.ink(Tone::FULL));
        // One letter over and over: a paragraph would kern others.
        let line = "n".repeat(60);
        for i in 0..19 {
            let before = words.measure(&line[..i]);
            let x = f64::from(rect.left + 200.125 - before);
            let y = f64::from(rect.top) + 40.0 * i as f64;
            words.draw(canvas, &line, x, y + 16.0, ink);
            words.leading(canvas, &line, ink, x, y + 20.0, 600.0);
        }
    }
}

/// What fades is one picture that only grows weaker: each letter stands where it does before the fade
/// and after it.
#[test]
fn letters_keep_their_place_through_a_fade() {
    const SIZE: (i32, i32) = (1400, 900);
    let fades = Absent {
        speed: Speed::Over(1.0),
        ..Absent::FADED
    };
    let mut tree = Tree::default();
    let page = tree.create(Kind::Column);
    tree.set(page, Attr::Exit(Some(fades)));
    let side = Pin {
        x: Align::End,
        y: Align::Start,
        air: 0.0,
    };
    tree.set(page, Attr::Pin(Some(side)));
    tree.set(page, Attr::Width(Some(700.0)));
    let words = tree.create(Kind::Paint(None));
    tree.set(words, Attr::Painter(Some(Painted::new(Words))));
    tree.append(page, words);
    tree.append(tree.root(), page);

    let mut surface = skia_safe::surfaces::raster_n32_premul(SIZE).unwrap();
    let mut picture = |tree: &mut Tree| {
        let canvas = surface.canvas();
        canvas.clear(skia_safe::Color::TRANSPARENT);
        let rect = Rect::from_iwh(SIZE.0, SIZE.1);
        let ui = Frame::default();
        FONTS.with(|f| tree.frame(canvas, &ui, f, rect, 1.0, 1.0 / 60.0, &mut |_, _| false));
        surface.peek_pixels().unwrap().bytes().unwrap().to_vec()
    };
    picture(&mut tree);
    let rest = picture(&mut tree);
    assert!(rest.iter().any(|b| *b > 100));
    let mut check = |tree: &mut Tree, what: &str| {
        let now = picture(tree);
        let share = tree.node(page).moved.opacity;
        let off = |(now, rest): (&u8, &u8)| (f32::from(*now) - f32::from(*rest) * share).abs();
        let most = now.iter().zip(&rest).map(off).fold(0.0, f32::max);
        assert!(most < 2.0, "{what}, at {share}: off by {most}");
        share
    };
    tree.set(page, Attr::Shown(false));
    for n in 0..30 {
        assert!(check(&mut tree, &format!("frame {n} of the fade")) < 1.0);
    }
    tree.set(page, Attr::Shown(true));
    while check(&mut tree, "back again") < 1.0 {}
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
    assert!(!tree.pan(
        at(200.0, 100.0, PointerKind::Pan { dx: 0.0, dy: 30.0 }),
        &mut |_, _| false
    ));
}

/// A tree drawn in steps of a millisecond. The first frame that breaks a rule ends the test.
struct Walk {
    tree: Tree,
    rules: Rules,
    k: f64,
    ui: Frame,
    reduced: bool,
    /// What the last frame drew.
    drew: Vec<Drew>,
    ms: usize,
    /// How wide the frame is, design units.
    wide: f64,
    /// Whether what is drawn is cut anywhere: a plate presses against the edge of what it lies on.
    edges: bool,
    /// Whether a thing may come and go in one frame, as one with no way in and out does.
    at_once: bool,
}

impl Walk {
    /// `jolt`: how much a side may change its speed by from one frame to the next, design units.
    fn new(tree: Tree, k: f64, reduced: bool, jolt: f32) -> Walk {
        let ink = Frame::default().ink;
        Walk {
            tree,
            rules: Rules::new(k, reduced, jolt),
            k,
            ui: Frame::new(ink, reduced, false, 0.0),
            reduced,
            drew: Vec::new(),
            ms: 0,
            wide: 400.0,
            edges: true,
            at_once: false,
        }
    }

    fn run(&mut self, ms: usize) {
        let rect = Rect::from_wh((self.wide * self.k) as f32, (300.0 * self.k) as f32);
        let beside = (100.0 * self.k) as f32;
        let all = rect.with_outset((beside, beside));
        let endless = skia_safe::utils::new_null_canvas();
        let mut picture = skia_safe::PictureRecorder::new();
        for _ in 0..ms {
            self.ms += 1;
            crate::render::frame_begins();
            let (tree, ui, k) = (&mut self.tree, &self.ui, self.k);
            let canvas = match self.edges {
                true => picture.begin_recording(all, false),
                false => &*endless,
            };
            FONTS.with(|fonts| tree.frame(canvas, ui, fonts, rect, k, DT, &mut |_, _| false));
            self.ui = Frame::new(self.ui.ink, self.reduced, false, 0.0);
            let drew = tree.stand().into_iter();
            let drew: Vec<Drew> = drew
                .map(|(node, called, rect, opacity)| match called.is_empty() {
                    true => (node.to_string(), rect, opacity),
                    false => (called, rect, opacity),
                })
                .collect();
            let has = |all: &[Drew], name: &str| all.iter().any(|d| d.0 == name);
            let come = drew
                .iter()
                .filter(|d| !has(&self.drew, &d.0) && self.ms > 1);
            let gone = self.drew.iter().filter(|d| !has(&drew, &d.0));
            // What comes and what goes is not there to see in its first and its last frame.
            let seen = |d: &&Drew| d.2 > 0.05 && Rect::intersects(&d.1, rect);
            let pops = come.chain(gone).find(seen);
            assert!(
                self.at_once || pops.is_none(),
                "{pops:?} pops at {} ms",
                self.ms
            );
            let mut broken = self.rules.frame(drew.iter().cloned());
            let on = tree.focus.map(|f| (format!("{f:?}"), tree.on_screen(f)));
            broken.extend(self.rules.plate(on, tree.plate_busy()));
            assert!(broken.is_empty(), "{broken:?} at {} ms", self.ms);
            self.drew = drew;
        }
    }

    /// Draws until nothing moves, and answers how many milliseconds that took. What stands then
    /// stands on whole pixels.
    fn settle(&mut self) -> usize {
        let from = self.ms;
        while self.ms == from || self.tree.animating() {
            self.run(1);
            assert!(self.ms - from < 3000, "it settles");
        }
        let off = self.rules.rest(|n| !n.starts_with("plate"));
        assert!(off.is_empty(), "{off:?}");
        self.ms - from
    }

    fn act<T>(&mut self, act: impl FnOnce(&mut Tree) -> T) -> T {
        self.rules.acted();
        act(&mut self.tree)
    }

    fn go(&mut self, dir: MenuDir) {
        self.act(|t| t.menu(MenuEvent::Move(dir), &mut |_, _| false));
    }

    fn send(&mut self, node: NodeId, moves: Moves, to: f64) {
        self.tree.set(node, Attr::Send(moves, Some(To(to, KC))));
    }
}

/// A value goes to its goal on a spring, and to another one from where it is and as fast as it was.
/// What a node holds goes with it, and so does the plate.
#[test]
fn a_goal_keeps_the_rules() {
    for (k, reduced) in [(1.0, false), (1.35, false), (1.0, true)] {
        let (mut tree, scroll, _) = list(2);
        let held = tree.create(Kind::Column);
        tree.append(scroll, held);
        let pair = [50.0, 30.0].map(|h| block(&mut tree, h));
        for (node, id) in pair.iter().zip(["on", "under"]) {
            tree.set(*node, Attr::Id(Some(id.into())));
            tree.append(held, *node);
        }
        let start = [
            (Moves::X, 0.0),
            (Moves::Y, 0.0),
            (Moves::Scale, 1.0),
            (Moves::Opacity, 1.0),
            (Moves::Number, 0.0),
        ];
        // Reduce Motion takes a value there at once.
        let jolt = if reduced { f32::MAX } else { 0.5 };
        let mut w = Walk::new(tree, k, reduced, jolt);
        for (moves, to) in start {
            w.send(held, moves, to);
        }
        w.run(1);
        w.act(|t| assert!(t.focus_on("on", &mut |_, _| false)));
        w.settle();
        let goals = [
            (90, [137.3, -80.6, 1.2, 0.5, 3.0]),
            (60, [-112.0, 39.0, 0.9, 1.0, -1.0]),
            // Inside a column at another size than its own no side is whole.
            (0, [-7.3, 12.6, 1.0, 1.0, 2.0]),
        ];
        for (ms, to) in goals {
            for ((moves, _), to) in start.iter().zip(to) {
                w.send(held, *moves, to);
            }
            for _ in 0..ms {
                w.run(1);
                let [a, b] = pair.map(|n| w.tree.on_screen(n));
                assert!(
                    (a.bottom - b.top).abs() < 0.01 && a.left == b.left,
                    "{a:?} {b:?}"
                );
            }
        }
        let ms = w.settle();
        assert!(ms < 600 && (!reduced || ms < 3), "{ms} ms");
        assert_eq!(w.tree.node(held).moved.number, Some(2.0));
    }
}

/// The look of a focused, hovered or pressed node goes on from where it is, and the plate that shows
/// focus travels to the node and stays on it.
#[test]
fn a_look_keeps_the_rules() {
    for reduced in [false, true] {
        let (mut tree, _, blocks) = list(5);
        let seen: Vec<_> = blocks.iter().map(|_| Seen::default()).collect();
        for (node, seen) in blocks.iter().zip(&seen) {
            tree.set(*node, Attr::Painter(Some(Painted::new(seen.clone()))));
        }
        let mut w = Walk::new(tree, 1.0, reduced, 0.3);
        w.settle();
        let look = |i: usize| seen[i].0.get().unwrap().focus;
        let mut was: Vec<_> = (0..5).map(look).collect();
        let mut run = |w: &mut Walk, ms: usize| {
            for _ in 0..ms {
                w.run(1);
                for (i, was) in was.iter_mut().enumerate() {
                    let by = (look(i) - *was).abs();
                    assert!(by < 0.02, "the look of {i} jumps by {by}");
                    *was = look(i);
                }
            }
        };
        w.go(MenuDir::Down);
        run(&mut w, 40);
        // Back while it still comes, and on by the pointer.
        w.go(MenuDir::Up);
        run(&mut w, 30);
        for (kind, ms) in [(PointerKind::Move, 50), (PointerKind::Press, 700)] {
            let over = at(200.0, 175.0, kind);
            w.act(|t| t.pointer(over, &mut |_, _| false));
            // A press takes 3 in a hundred off its node at once, and gives them back on a spring.
            w.rules.jolt = if kind == PointerKind::Press { 6.5 } else { 0.3 };
            run(&mut w, 3);
            w.rules.jolt = 0.3;
            run(&mut w, ms);
        }
        assert!(!w.tree.animating(), "it settles");
        let lit: Vec<_> = (0..5).map(look).collect();
        assert_eq!(lit, [0.0, 0.0, 0.0, 1.0, 0.0]);
    }
}

/// Clocks show one time, and it goes on by what a frame takes, seen or not.
#[test]
fn a_clock_keeps_the_rules() {
    for reduced in [false, true] {
        let (mut tree, [scroll, _], first) = clocked(true);
        let second = Clock {
            read: Rc::default(),
            spins: true,
        };
        let node = block(&mut tree, 50.0);
        tree.set(node, Attr::Painter(Some(Painted::new(second.clone()))));
        tree.append(scroll, node);
        let mut w = Walk::new(tree, 1.0, reduced, 0.5);
        w.run(1);
        let from = first.read.get().0;
        let mut hidden = [0; 2];
        for ms in 1..=1600 {
            if ms % 60 == 0 {
                w.go([MenuDir::Down, MenuDir::Up][usize::from(ms > 800)]);
            }
            for clock in [&first, &second] {
                clock.read.set((0.0, 0.0));
            }
            w.run(1);
            for (clock, hidden) in [&first, &second].into_iter().zip(&mut hidden) {
                let t = clock.read.get().0;
                *hidden += usize::from(t == 0.0);
                assert!(t == 0.0 || (t - from - f64::from(ms) * DT).abs() < 1e-9);
            }
        }
        assert!(
            hidden.iter().all(|ms| (400..1400).contains(ms)),
            "{hidden:?}"
        );
    }
}

/// A finger has a row by its own way, and lets go of it at the speed it had. The row comes to rest
/// on a card, which has focus and the plate then.
#[test]
fn a_finger_keeps_the_rules() {
    for (k, reduced) in [(1.0, false), (1.35, false), (1.0, true)] {
        let (tree, [row, _], cards) = page(12, Follow::Start);
        // The finger comes down and turns round at a stroke, and only the row's speed is its own.
        let mut w = Walk::new(tree, k, reduced, 0.9);
        w.settle();
        let pan = |w: &mut Walk, kind| {
            let p = at(200.0 * k, 25.0 * k, kind);
            w.act(|t| assert!(t.pan(p, &mut |_, _| false)));
        };
        for (ways, ends) in [
            (vec![(-0.8, 250)], -800.0),
            (vec![(-0.4, 200), (0.4, 150)], 0.0),
        ] {
            pan(&mut w, PointerKind::PanStart { horizontal: true });
            w.run(1);
            for (dx, ms) in ways {
                for _ in 0..ms {
                    let was = w.tree.on_screen(cards[6]).left;
                    pan(
                        &mut w,
                        PointerKind::Pan {
                            dx: dx * k,
                            dy: 0.0,
                        },
                    );
                    w.run(1);
                    let went = w.tree.on_screen(cards[6]).left - was;
                    assert!((went - (dx * k) as f32).abs() < 0.01, "{went}");
                }
            }
            pan(
                &mut w,
                PointerKind::Fling {
                    vx: ends * k,
                    vy: 0.0,
                },
            );
            let ms = w.settle();
            assert!(ms < 1200, "{ms} ms");
            let on = w.tree.current(row).unwrap();
            assert_eq!(w.tree.focus, Some(on));
            let edge = Frame::default().edge(k) as f32;
            assert_eq!(w.tree.on_screen(on).left, edge.round());
        }
    }
}

/// A plate that comes in fast from far off narrows on its way and bulges as it lands. It goes from
/// one to the other without a jolt, after a held key and after a jump by a page. Here no edge holds
/// the bulge.
#[test]
fn a_plate_lands_softly() {
    for (rows, ms) in [
        ([1; 14], 40),
        ([10, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0, 0], 6),
    ] {
        let (tree, _, blocks) = list(30);
        let mut w = Walk::new(tree, 1.35, false, 0.8);
        (w.wide, w.edges) = (1280.0, false);
        w.settle();
        let to: usize = rows.iter().sum();
        let mut lefts = Vec::new();
        for (rows, ms) in rows.map(|n| (n, ms)).into_iter().chain([(0, 600)]) {
            (0..rows).for_each(|_| w.go(MenuDir::Down));
            for _ in 0..ms {
                w.run(1);
                lefts.push(crate::render::drawn()[0].rect.left);
            }
        }
        assert_eq!(w.tree.focus, Some(blocks[to]));
        let [least, most] = [f32::min, f32::max].map(|f| lefts.iter().copied().fold(0.0, f));
        assert!(least < -10.0 && most > 10.0, "{least} to {most}");
        let jolts = lefts.windows(3).map(|l| (l[2] - 2.0 * l[1] + l[0]).abs());
        let most = jolts.fold(0.0, f32::max);
        assert!(most < 0.3, "{most} px from one millisecond to the next");
    }
}

/// A row that is stepped along, jumped along and refused at its end. The verbs under it go with it.
#[test]
fn a_row_keeps_the_rules() {
    use MenuDir::{Left, Right};
    let (tree, _, cards) = page(9, Follow::Start);
    // A refused move is a kick: a third of a unit a millisecond from one frame to the next.
    let mut w = Walk::new(tree, 1.35, false, 0.45);
    w.settle();
    for (dir, ms) in [
        (Right, 60),
        (Right, 60),
        (Left, 60),
        (Right, 0),
        (Left, 0),
        (Left, 0),
    ] {
        w.go(dir);
        w.run(ms);
    }
    w.go(Left);
    assert!(w.settle() < 800);
    assert_eq!(w.tree.focus, Some(cards[0]));
}

/// What arrives and leaves goes out of sight and comes from there, whenever its owner changes its
/// mind, and what holds it closes up around the rest.
#[test]
fn what_comes_and_goes_keeps_the_rules() {
    let ways = [Some(Enter::From(BELOW)), Some(Enter::Card(0)), None];
    for (enter, reduced) in ways.into_iter().flat_map(|e| [(e, false), (e, true)]) {
        let (mut tree, panel, _) = panelled(enter);
        tree.set(panel, Attr::Exit(enter.is_none().then_some(BELOW)));
        let mut w = Walk::new(tree, 1.0, reduced, 0.3);
        // While it arrives, on its way out, on its way in, and to the end.
        for (on, ms) in [
            (true, 60),
            (false, 40),
            (true, 50),
            (false, 0),
            (true, 0),
            (false, 90),
        ] {
            w.act(|t| t.set(panel, Attr::Shown(on)));
            match ms {
                0 => {
                    let ms = w.settle();
                    assert!(ms < 800, "{enter:?} {reduced} {on}: {ms} ms");
                }
                ms => w.run(ms),
            }
            assert!(w.tree.done.layouts == 0 || w.ms == 60);
        }
        w.act(|t| t.set(panel, Attr::Shown(true)));
        w.act(|t| assert!(t.focus_on("key", &mut |_, _| false)));
        w.settle();
        // Removed with focus in it.
        w.act(|t| t.remove(panel));
        w.run(601);
        assert!(w.tree.leaving.is_empty());
        w.settle();
    }
}

/// A card that leaves its row goes where it was while the others close up, and one that comes back
/// before it has gone takes its place again.
#[test]
fn a_row_closes_up_by_the_rules() {
    for at in [0, 2, 4] {
        let (mut tree, [row, _], cards) = page(9, Follow::Start);
        for (i, card) in cards[..9].iter().enumerate() {
            tree.set(*card, Attr::Enter(Some(Enter::Card(i))));
            tree.set(*card, Attr::Id(Some(format!("card {i}"))));
        }
        // The row and each card in it take a last quarter of a unit while they still move.
        let mut w = Walk::new(tree, 1.0, false, 0.55);
        w.settle();
        for _ in 0..2 {
            w.go(MenuDir::Right);
        }
        w.settle();
        w.act(|t| t.remove(cards[at]));
        w.run(80);
        let new = block(&mut w.tree, 50.0);
        w.tree.set(new, Attr::Width(Some(100.0)));
        w.tree.set(new, Attr::Enter(Some(Enter::Card(at))));
        w.tree.set(new, Attr::Id(Some(format!("card {at}"))));
        w.act(|t| t.insert(cards[at + 1], new, false));
        w.settle();
        assert_eq!(w.tree.targets()[at], new);
        assert!(w.tree.current(row).is_some() && w.tree.leaving.is_empty());
    }
}

/// A row that rests at its end or still glides there loses cards, so its end comes nearer than it is
/// or goes: it springs back to where focus then has it, also while focus goes on.
#[test]
fn a_row_goes_with_its_end_by_the_rules() {
    for (ms, reduced) in [50, 100, 200, 600]
        .into_iter()
        .flat_map(|ms| [(ms, false), (ms, true)])
    {
        let (mut tree, _, cards) = page(7, Follow::AsNeeded);
        for card in &cards[..7] {
            tree.set(*card, Attr::Glides(true));
            tree.set(*card, Attr::Exit(Some(Absent::FADED)));
        }
        // Under Reduce Motion the row jumps, and its cards and the plate still keep together.
        let mut w = Walk::new(tree, 1.0, reduced, if reduced { f32::MAX } else { 0.5 });
        w.settle();
        (0..6).for_each(|_| w.go(MenuDir::Right));
        for gone in [0, 1, 5, 2] {
            w.run(ms);
            w.act(|t| t.remove(cards[gone]));
            w.run(ms);
            w.go(MenuDir::Left);
        }
        w.settle();
        assert_eq!(w.tree.focus, Some(cards[3]));
        assert!(w.tree.leaving.is_empty());
    }
}

/// Keeps what its look last said of a swap: the former setting, the way, and how far is left.
#[derive(Clone, Default)]
struct Swaps(Rc<RefCell<Option<(String, f64, f64)>>>);

impl PartialEq for Swaps {
    fn eq(&self, other: &Swaps) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Painter for Swaps {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (100.0, 50.0)
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, look: &Look) {
        let swap = look.swap.map(|s| (s.was.to_owned(), s.way, s.left));
        *self.0.borrow_mut() = swap;
    }
}

/// A setting that a step changes swaps with the one before it, from the side the step points to. A
/// change that no step made, and a step that changes nothing, show no swap.
#[test]
fn a_step_that_changes_a_setting_swaps_it() {
    let (mut tree, seen) = (Tree::default(), Swaps::default());
    let node = tree.create(Kind::Paint(Some(Painted::new(seen.clone()))));
    tree.set(node, Attr::Focusable(Some(4.0)));
    tree.listen(node, "move", true);
    tree.append(tree.root(), node);
    let is = |to: &str| Attr::Value(Some(to.into()));
    let step = |tree: &mut Tree, dir| {
        tree.menu(MenuEvent::Move(dir), &mut |_, _| true);
    };
    let swap = || seen.0.borrow().clone();
    tree.set(node, is("10"));
    frame(&mut tree);
    tree.set(node, is("20"));
    frame(&mut tree);
    assert_eq!(swap(), None, "nobody stepped");
    assert!(!tree.animating());

    step(&mut tree, MenuDir::Right);
    frame(&mut tree);
    tree.set(node, is("30"));
    frame(&mut tree);
    assert_eq!(swap(), None, "the step was a frame ago");

    step(&mut tree, MenuDir::Right);
    tree.set(node, is("40"));
    frame(&mut tree);
    let (was, way, left) = swap().expect("it swaps");
    assert_eq!((was.as_str(), way), ("30", 1.0));
    assert!((0.5..1.0).contains(&left), "{left}");
    assert_eq!(tree.done.layouts, 0);
    // The next step comes before the first one's setting is there.
    step(&mut tree, MenuDir::Right);
    tree.set(node, is("50"));
    frame(&mut tree);
    let (was, _, further) = swap().expect("it still swaps");
    assert!(was == "40" && further > left && further <= 1.5, "{further}");
    let mut frames = 0;
    while tree.animating() {
        frame(&mut tree);
        frames += 1;
    }
    assert!(swap().is_none() && frames < 60, "{frames} frames");

    step(&mut tree, MenuDir::Left);
    tree.set(node, is("40"));
    frame(&mut tree);
    let (_, way, left) = swap().expect("it swaps back");
    assert!(way == -1.0 && left < 0.0, "{left}");
    frame_reduced(&mut tree);
    assert_eq!(swap(), None, "Reduce Motion ends it");
    step(&mut tree, MenuDir::Right);
    tree.set(node, is("50"));
    frame_reduced(&mut tree);
    assert_eq!(swap(), None);
}

/// A heading in a list that recoils goes with the row under it, and one outside it stays.
#[test]
fn a_heading_is_pushed_with_the_row_under_it() {
    let (mut tree, scroll, blocks) = list(3);
    let seen = [Seen::default(), Seen::default(), Seen::default()];
    let mut painter = |i: usize| tree.create(Kind::Paint(Some(Painted::new(seen[i].clone()))));
    let [row, heading, outside] = [0, 1, 2].map(&mut painter);
    tree.set(row, Attr::Focusable(Some(4.0)));
    tree.insert(blocks[1], row, true);
    tree.insert(row, heading, false);
    tree.insert(scroll, outside, false);
    frame(&mut tree);
    tree.menu(MenuEvent::Move(MenuDir::Up), &mut |_, _| false);
    frame(&mut tree);
    let [row, heading, outside] = [0, 1, 2].map(|i| seen[i].0.get().unwrap().recoil);
    assert!(row > 0.0 && heading == row, "{heading} and {row}");
    assert_eq!(outside, 0.0);
}

/// Another list takes the place of the first, as behind the next tab, and focus goes to its tenth
/// row: the list stands there from its first frame on, and nothing of it arrives again.
#[test]
fn a_list_that_comes_stands_where_its_row_rests() {
    let (mut tree, scroll, blocks) = list(20);
    for (i, row) in blocks.into_iter().enumerate() {
        tree.set(row, Attr::Enter(Some(Enter::Row(i))));
    }
    for _ in 0..60 {
        frame(&mut tree);
    }
    tree.remove(scroll);
    let scroll = tree.create(Kind::Scroll(Default::default()));
    tree.set(scroll, Attr::Grow(true));
    tree.append(tree.root(), scroll);
    let seen = Seen::default();
    for i in 0..20 {
        let painter = Painted::new(seen.clone());
        let row = tree.create(Kind::Paint(Some(painter)));
        tree.set(row, Attr::Focusable(Some(4.0)));
        tree.set(row, Attr::Autofocus(i == 9));
        tree.set(row, Attr::Enter(Some(Enter::Row(i))));
        tree.append(scroll, row);
    }
    frame(&mut tree);
    let s = tree.scrolled(scroll).unwrap().scroll;
    assert!(s.offset > 0.0 && !s.following(), "{}", s.offset);
    assert_eq!(seen.0.get().unwrap().arrived.travel, 1.0);
    let row = tree.target_rect(9).unwrap();
    assert_eq!(row.center_y(), 150.0, "in the middle");
}

/// A list that comes while focus is elsewhere stands at the row that is to be its current one from its
/// first frame on, and leaves focus where it is. It stays there as its place changes.
#[test]
fn a_list_stands_at_its_current_row_without_focus() {
    let (mut tree, scroll, _) = list(20);
    let tab = block(&mut tree, 40.0);
    tree.insert(scroll, tab, false);
    frame(&mut tree);
    assert_eq!(tree.focus, Some(tab));
    tree.remove(scroll);
    let scroll = tree.create(Kind::Scroll(Default::default()));
    tree.set(scroll, Attr::Grow(true));
    tree.append(tree.root(), scroll);
    let rows: Vec<_> = (0..20).map(|_| block(&mut tree, 50.0)).collect();
    for row in &rows {
        tree.append(scroll, *row);
    }
    tree.set(rows[9], Attr::Current(true));
    let middle = |tree: &Tree| tree.on_screen(rows[9]).center_y();
    frame(&mut tree);
    assert_eq!((tree.focus, middle(&tree)), (Some(tab), 170.0));
    assert!(!tree.scrolled(scroll).unwrap().scroll.following());
    tree.set(tab, Attr::Painter(Some(Painted::new(Block(60.0)))));
    rest_after(&mut tree, &[]);
    assert_eq!(middle(&tree), 180.0);
    tree.pointer(
        at(200.0, 200.0, PointerKind::Scroll { up: false }),
        &mut |_, _| false,
    );
    assert_eq!(tree.focus, Some(rows[10]));
}

/// Six labels 40 wide in a row that keeps a margin of the frame's edge, each with 10 of padding
/// that hangs over the margin at both ends, 4 apart. The first can have focus, over a block that
/// can too.
fn labels() -> (Tree, NodeId, Vec<NodeId>) {
    let mut tree = Tree::default();
    let row = tree.create(Kind::Scroll(Default::default()));
    tree.set(row, Attr::Sideways(true));
    tree.set(row, Attr::Edge(true));
    tree.set(row, Attr::Gap(Some(4.0)));
    tree.set(row, Attr::Follow(Some(Follow::Current)));
    let tight = Tight {
        least: 0.25,
        hang: 10.0,
    };
    tree.set(row, Attr::Tight(Some(tight)));
    tree.append(tree.root(), row);
    let all = (0..6).map(|i| {
        let tab = tree.create(Kind::Column);
        tree.set(tab, Attr::Padding(Some(10.0)));
        tree.set(tab, Attr::Focusable((i == 0).then_some(8.0)));
        let words = block(&mut tree, 20.0);
        tree.set(words, Attr::Focusable(None));
        tree.set(words, Attr::Width(Some(40.0)));
        tree.append(tab, words);
        tree.append(row, tab);
        words
    });
    let all = all.collect();
    let under = block(&mut tree, 50.0);
    tree.set(under, Attr::Autofocus(true));
    tree.append(tree.root(), under);
    (tree, row, all)
}

/// The space beside the labels gives way evenly once the row with all of its padding is wider than
/// the margins leave, and only as far as it has to. The words of the first one keep to the margin.
/// What does not fit then scrolls, and fades at the end.
#[test]
fn a_row_of_words_gives_up_its_space_before_it_scrolls() {
    let edge = Frame::default().edge(1.0) as f32;
    // Six labels, and beside them 6 times 20 of padding and 5 times 4 of gap.
    let (words, space) = (6.0 * 40.0, 6.0 * 20.0 + 5.0 * 4.0);
    let full = words + space + 2.0 * edge;
    for (short, scrolls) in [
        (-50.0, false),
        (0.0, false),
        (35.0, false),
        (70.0, false),
        (105.0, false),
        (120.0, true),
    ] {
        let width = full - short;
        let pitch = 40.0 + 24.0 * (1.0 - short / space).clamp(0.25, 1.0);
        let (mut tree, row, all) = labels();
        let size = (width, 100.0);
        frame_at(&mut tree, size, 1.0);
        let at = |tree: &Tree, i: usize| tree.on_screen(all[i]);
        assert!((at(&tree, 0).left - edge).abs() < 0.01, "at {width}");
        for i in 1..6 {
            let by = at(&tree, i).left - at(&tree, i - 1).left;
            assert!((by - pitch).abs() < 0.01, "{by} apart at {width}");
        }
        assert_eq!(at(&tree, 0).top, 10.0, "only the space beside them");
        let max = tree.scrolled(row).unwrap().scroll.max;
        assert_eq!(max > 0.01, scrolls, "{max} over at {width}");
        let layouts = tree.done.layouts;
        frame_at(&mut tree, size, 1.0);
        assert_eq!((layouts, tree.done), (1, tree::Work::default()));
    }
}

/// A row that goes by its current target shows that one wherever focus is, and glides there when
/// another one takes its place. Focus on it goes over to the new one.
#[test]
fn a_row_shows_its_current_target_without_focus() {
    let (mut tree, row, all) = labels();
    let tabs: Vec<_> = all.iter().map(|n| tree.nodes.parent(*n).unwrap()).collect();
    let size = (200.0, 200.0);
    let on = |tree: &mut Tree, was: usize, is: usize| {
        tree.set(tabs[was], Attr::Focusable(None));
        tree.set(tabs[is], Attr::Focusable(Some(8.0)));
        frame_at(tree, size, 1.0);
    };
    let offset = |tree: &mut Tree| tree.scrolled(row).unwrap().scroll.offset;
    frame_at(&mut tree, size, 1.0);
    assert_eq!(offset(&mut tree), 0.0);
    on(&mut tree, 0, 5);
    assert!(tree.scrolled(row).unwrap().scroll.following());
    for _ in 0..90 {
        frame_at(&mut tree, size, 1.0);
    }
    let max = tree.scrolled(row).unwrap().scroll.max;
    assert_eq!(offset(&mut tree), max, "the last one shows");

    tree.menu(MenuEvent::Move(MenuDir::Up), &mut |_, _| false);
    assert_eq!(tree.focus, Some(tabs[5]));
    on(&mut tree, 5, 3);
    assert_eq!(tree.focus, Some(tabs[3]));
    for _ in 0..90 {
        frame_at(&mut tree, size, 1.0);
    }
    let middle = tree.on_screen(tabs[3]).center_x();
    assert!((middle - 100.0).abs() <= 0.5, "in the middle: {middle}");
}

/// From a row to a key on a panel that comes, and back before that has arrived: on screen the plate
/// goes on from where it is, and as fast.
#[test]
fn a_plate_passes_to_what_moves_by_the_rules() {
    for (k, reduced) in [(1.35, false), (1.0, true)] {
        let from = Absent {
            y: 120.0,
            opacity: 1.0,
            ..Absent::FADED
        };
        let (mut tree, panel, key) = panelled(Some(Enter::From(from)));
        tree.set(panel, Attr::Exit(Some(from)));
        tree.set(key, Attr::Id(Some("key".into())));
        tree.set(panel, Attr::Shown(false));
        let space = tree.create(Kind::Scroll(Default::default()));
        tree.append(panel, space);
        tree.append(space, key);
        let mut walk = Walk::new(tree, k, reduced, 0.5);
        walk.settle();
        for ms in [40, 90, 600] {
            walk.act(|t| t.set(panel, Attr::Shown(true)));
            walk.act(|t| t.reseat(&mut |_, _| false));
            assert!(walk.act(|t| t.focus_on("key", &mut |_, _| false)));
            walk.run(ms);
            walk.act(|t| t.set(panel, Attr::Shown(false)));
            walk.run(ms);
        }
        walk.settle();
    }
}

/// A panel with a list goes before it has arrived, and focus has nowhere else to go: the plate fades
/// out on its row and goes with that.
#[test]
fn a_lost_plate_goes_with_the_list_that_leaves() {
    let from = Absent {
        y: 120.0,
        ..Absent::FADED
    };
    let (mut tree, panel, key) = panelled(Some(Enter::From(from)));
    tree.set(panel, Attr::Exit(Some(from)));
    tree.set(panel, Attr::Shown(false));
    frame(&mut tree);
    for target in tree.targets().to_vec() {
        tree.set(target, Attr::Focusable(None));
    }
    tree.set(key, Attr::Focusable(Some(8.0)));
    let space = tree.create(Kind::Scroll(Default::default()));
    tree.append(panel, space);
    tree.append(space, key);
    let mut walk = Walk::new(tree, 1.35, false, 0.5);
    walk.settle();
    for ms in [40, 90, 600] {
        walk.act(|t| t.set(panel, Attr::Shown(true)));
        walk.run(ms);
        assert!(walk.tree.plate_rect().is_some());
        walk.act(|t| t.set(panel, Attr::Shown(false)));
        walk.run(ms);
        walk.settle();
    }
}

/// A plate that comes from elsewhere is whole on its way to a panel that still fades in. It stays
/// whole once it is there, and fades with the panel when that turns round and goes.
#[test]
fn a_plate_that_lands_on_a_panel_half_there_does_not_blink() {
    let slow = Absent {
        speed: Speed::Eased(1.0),
        ..Absent::FADED
    };
    let (mut tree, panel, _) = panelled(Some(Enter::From(slow)));
    tree.set(panel, Attr::Exit(Some(Absent::FADED)));
    tree.set(panel, Attr::Dark(true));
    tree.set(panel, Attr::Shown(false));
    let mut walk = Walk::new(tree, 1.0, false, 0.5);
    walk.settle();
    for ms in [1, 100, 1500] {
        walk.act(|t| t.set(panel, Attr::Shown(true)));
        walk.act(|t| t.reseat(&mut |_, _| false));
        assert!(walk.act(|t| t.focus_on("key", &mut |_, _| false)));
        walk.run(2);
        while walk.tree.plate.arriving() {
            walk.run(1);
        }
        assert!(walk.tree.carried.strength < 0.8, "it lands first");
        walk.run(ms);
        walk.act(|t| t.set(panel, Attr::Shown(false)));
        walk.settle();
    }
}

/// From a card that stands to one that still glides to its new place, and back: the plate takes up
/// and gives up the speed of what it goes along with.
#[test]
fn a_plate_goes_to_what_glides_by_the_rules() {
    for k in [1.0, 1.35] {
        for ms in [50, 100, 200] {
            let (mut tree, _, cards) = page(4, Follow::Centre);
            for (i, card) in cards[..4].iter().enumerate() {
                tree.set(*card, Attr::Glides(true));
                tree.set(*card, Attr::Id(Some(format!("card {i}"))));
            }
            let mut walk = Walk::new(tree, k, false, 1.0);
            walk.settle();
            walk.go(MenuDir::Right);
            walk.run(ms);
            for _ in 0..3 {
                let new = block(&mut walk.tree, 50.0);
                walk.tree.set(new, Attr::Width(Some(100.0)));
                walk.tree.set(new, Attr::Enter(Some(Enter::Card(0))));
                walk.act(|t| t.insert(cards[2], new, false));
            }
            walk.run(ms);
            assert!(walk.act(|t| t.focus_on("card 2", &mut |_, _| false)));
            walk.run(ms);
            assert!(walk.act(|t| t.focus_on("card 1", &mut |_, _| false)));
            walk.settle();
        }
    }
}

/// A row that is told how far past its sides it shows is cut there at its start, on its way and at
/// its end.
#[test]
fn a_row_is_cut_as_far_past_its_sides_as_it_is_told() {
    let mut tree = Tree::default();
    let [column, row] = [Kind::Column, Kind::Scroll(Default::default())].map(|k| tree.create(k));
    tree.set(column, Attr::Edge(true));
    tree.set(row, Attr::Sideways(true));
    tree.set(row, Attr::Beyond(Some(10.0)));
    for _ in 0..5 {
        let b = block(&mut tree, 20.0);
        tree.set(b, Attr::Width(Some(150.0)));
        tree.append(row, b);
    }
    tree.append(column, row);
    tree.append(tree.root(), column);
    let edge = Frame::default().edge(1.0) as f32;
    for _ in 0..5 {
        frame_reduced(&mut tree);
        let row = tree.places.placed.iter().find(|p| p.axis.is_some());
        let shown = row.expect("the row was drawn").visible;
        assert_eq!((shown.left, shown.right), (edge - 10.0, 410.0 - edge));
        tree.menu(MenuEvent::Move(MenuDir::Right), &mut |_, _| false);
    }
}

/// Draws nothing, for something that is drawn as far to the right of it as its number says.
#[derive(PartialEq)]
struct Beside;

impl Painter for Beside {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (50.0, 50.0)
    }

    fn lies(&self, rect: Rect, k: f64, look: &Look) -> Rect {
        rect.with_offset(((look.number.unwrap() * k) as f32, 0.0))
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, _: &Look) {}
}

/// A target that says it lies elsewhere is found there, also by the plate. It goes by the number of
/// the row around it.
#[test]
fn a_target_is_found_where_it_says_it_lies() {
    let mut tree = Tree::default();
    let row = tree.create(Kind::Row);
    tree.set(
        row,
        Attr::Send(Moves::Number, Some(To(100.0, (400.0, 40.0)))),
    );
    for i in 0..2 {
        let b = tree.create(Kind::Paint(None));
        tree.set(b, Attr::Painter(Some(Painted::new(Beside))));
        tree.set(b, Attr::Focusable(Some(4.0)));
        tree.set(b, Attr::Id(Some(i.to_string())));
        tree.append(row, b);
    }
    tree.append(tree.root(), row);
    frame(&mut tree);
    assert_eq!(
        tree.drawn("1"),
        Some(Rect::from_xywh(150.0, 0.0, 50.0, 50.0))
    );
    assert!(!tree.pointer(at(75.0, 25.0, PointerKind::Move), &mut |_, _| false));
    assert!(tree.pointer(at(175.0, 25.0, PointerKind::Move), &mut |_, _| false));
    tree.set(
        row,
        Attr::Send(Moves::Number, Some(To(200.0, (400.0, 40.0)))),
    );
    settle(&mut tree);
    let on = Rect::from_xywh(250.0, 0.0, 50.0, 50.0);
    assert_eq!(
        (tree.drawn("1"), tree.plate_rect().unwrap().0),
        (Some(on), on)
    );
}

/// Under Reduce Motion what is in a carousel goes to its goal, and what is not is there.
#[test]
fn a_carousel_goes_its_way_under_reduce_motion() {
    for carousel in [false, true] {
        let mut tree = Tree::default();
        let row = tree.create(Kind::Row);
        tree.set(row, Attr::Carousel(carousel));
        let b = block(&mut tree, 50.0);
        tree.set(b, Attr::Id(Some("b".into())));
        tree.append(row, b);
        tree.append(tree.root(), row);
        for goal in [0.0, 100.0] {
            tree.set(b, Attr::Send(Moves::X, Some(To(goal, (400.0, 40.0)))));
            frame_reduced(&mut tree);
        }
        let at = tree.drawn("b").unwrap().left;
        assert_eq!(at < 50.0, carousel, "{at}");
        settle(&mut tree);
        assert_eq!(tree.drawn("b").unwrap().left, 100.0);
    }
}

/// A row with something in it that is wider than its middle leaves room for shows the start of it
/// until it has focus, and the middle of it from then on.
#[test]
fn a_row_that_never_had_focus_stands_at_its_start() {
    let mut tree = Tree::default();
    let row = tree.create(Kind::Scroll(Default::default()));
    tree.set(row, Attr::Sideways(true));
    tree.set(row, Attr::Edge(true));
    tree.set(row, Attr::Follow(Some(Follow::Current)));
    let above = block(&mut tree, 20.0);
    let wide = [0, 1].map(|_| {
        let b = block(&mut tree, 20.0);
        tree.set(b, Attr::Width(Some(390.0)));
        tree.append(row, b);
        b
    });
    tree.append(tree.root(), above);
    tree.append(tree.root(), row);
    let left = |tree: &mut Tree| {
        frame_reduced(tree);
        settle(tree);
        tree.on_screen(wide[0]).left
    };
    let edge = Frame::default().edge(1.0) as f32;
    assert_eq!(left(&mut tree), edge);
    tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
    assert_eq!(left(&mut tree), 5.0, "390 in the middle of 400");
}

/// A step along a row that keeps its current item in the middle glides. Under Reduce Motion the row
/// is there at once.
#[test]
fn a_row_jumps_to_its_current_item_under_reduce_motion() {
    for reduced in [false, true] {
        let mut tree = Tree::default();
        let row = tree.create(Kind::Scroll(Default::default()));
        tree.set(row, Attr::Sideways(true));
        tree.set(row, Attr::Follow(Some(Follow::Current)));
        for _ in 0..4 {
            let b = block(&mut tree, 20.0);
            tree.set(b, Attr::Width(Some(200.0)));
            tree.append(row, b);
        }
        tree.append(tree.root(), row);
        let frame = if reduced { frame_reduced } else { super::frame };
        frame(&mut tree);
        for _ in 0..2 {
            tree.menu(MenuEvent::Move(MenuDir::Right), &mut |_, _| false);
        }
        (0..2).for_each(|_| frame(&mut tree));
        let s = tree.scrolled(row).unwrap().scroll;
        assert_eq!(s.destination(), 300.0);
        assert_eq!(s.offset == 300.0, reduced, "{}", s.offset);
    }
}

/// A list let go of past its end springs back, also where something is laid out in the same frame.
#[test]
fn a_list_let_go_past_its_end_springs_back_through_a_layout() {
    let (mut tree, scroll, _) = list(20);
    settle(&mut tree);
    let finger = |kind| at(200.0, 100.0, kind);
    for kind in [
        PointerKind::PanStart { horizontal: false },
        PointerKind::Pan { dx: 0.0, dy: 60.0 },
    ] {
        tree.pan(finger(kind), &mut |_, _| false);
    }
    frame(&mut tree);
    let past = tree.scrolled(scroll).unwrap().scroll.offset;
    assert!(past < -20.0, "{past}");
    tree.pan(
        finger(PointerKind::Fling { vx: 0.0, vy: 0.0 }),
        &mut |_, _| false,
    );
    let more = block(&mut tree, 50.0);
    tree.append(scroll, more);
    frame(&mut tree);
    let now = tree.scrolled(scroll).unwrap().scroll.offset;
    assert!(past < now && now < past / 2.0, "{past} {now}");
}

/// A plate that lands on a wide row bulges as far as the side of the list. A move to a key outside
/// the list, and one back, take it from there without a jump, however soon they come.
#[test]
fn a_plate_leaves_the_side_of_its_list_softly() {
    for k in [1.0, 1.35, 1.5] {
        for ms in [50, 100, 200, 250, 300] {
            let (tree, _, _) = panelled(None);
            let mut walk = Walk::new(tree, k, false, 1.0);
            walk.wide = 700.0;
            walk.settle();
            walk.go(MenuDir::Down);
            walk.run(ms);
            assert!(walk.act(|t| t.focus_on("key", &mut |_, _| false)));
            walk.run(ms);
            walk.go(MenuDir::Up);
            walk.settle();
        }
    }
}

/// From a key outside the list back to a row while the list still scrolls to it: on screen the plate
/// goes on as fast as it went, and not faster by what the list goes.
#[test]
fn a_plate_passes_into_a_list_that_scrolls_by_the_rules() {
    for k in [1.0, 1.35, 1.5] {
        for ms in [50, 100, 200] {
            let (mut tree, _, _) = list(30);
            let key = block(&mut tree, 60.0);
            tree.name(key, 40);
            tree.set(key, Attr::Id(Some("key".into())));
            let foot = Pin {
                x: Align::Start,
                y: Align::End,
                air: 0.0,
            };
            tree.set(key, Attr::Pin(Some(foot)));
            tree.append(tree.root(), key);
            let mut walk = Walk::new(tree, k, false, 1.0);
            walk.settle();
            (0..8).for_each(|_| walk.go(MenuDir::Down));
            walk.run(ms);
            assert!(walk.act(|t| t.focus_on("key", &mut |_, _| false)));
            walk.run(ms);
            walk.go(MenuDir::Up);
            walk.settle();
        }
    }
}

/// From a wide row to a narrow key and back before the plate has settled there: its sides are then
/// much closer than it is drawn. They part again without a jolt.
#[test]
fn a_plate_turns_back_from_a_key_by_the_rules() {
    for k in [1.0, 1.35, 1.5] {
        for ms in [50, 100, 200, 250, 300] {
            let (mut tree, _, key) = panelled(None);
            tree.set(key, Attr::Width(Some(48.0)));
            let mut walk = Walk::new(tree, k, false, 1.0);
            walk.wide = 640.0;
            walk.settle();
            for _ in 0..2 {
                assert!(walk.act(|t| t.focus_on("key", &mut |_, _| false)));
                walk.run(ms);
                walk.go(MenuDir::Up);
                walk.run(ms);
            }
            walk.settle();
        }
    }
}

/// Two tiles stand nearer to each other than a plate reaches. The plate lies on the edge of the one
/// with focus and never over the other. It goes from one to the other, and out to where it lies
/// around a node that asks for nothing.
#[test]
fn a_plate_lies_on_the_edge_of_a_node_that_asks_for_it() {
    let mut tree = Tree::default();
    let tiles = tree.create(Kind::Row);
    tree.set(tiles, Attr::Gap(Some(5.0)));
    let [first, second, plain] = ["first", "second", "plain"].map(|name| {
        let node = block(&mut tree, 60.0);
        tree.set(node, Attr::Id(Some(name.into())));
        node
    });
    for tile in [first, second] {
        tree.set(tile, Attr::Width(Some(100.0)));
        tree.set(tile, Attr::Flush(true));
        tree.append(tiles, tile);
    }
    tree.append(tree.root(), tiles);
    tree.append(tree.root(), plain);
    // The plate at rest on the node called `name`, and that node.
    let mut on = |name: &str| {
        frame(&mut tree);
        assert!(tree.focus_on(name, &mut |_, _| false));
        for _ in 0..60 {
            crate::render::frame_begins();
            frame(&mut tree);
        }
        (crate::render::drawn()[0].plate, tree.rect(name).unwrap())
    };
    for tile in ["first", "second"] {
        let (plate, tile) = on(tile);
        assert_eq!(plate, tile);
    }
    let (plate, node) = on("plain");
    assert!(
        plate.left < node.left && plate.bottom > node.bottom,
        "{plate:?} around {node:?}"
    );
}

/// What a tree has in its first frame comes in as the nodes say. In a tree that lands in place it
/// stands there whole under Reduce Motion.
#[test]
fn a_tree_that_lands_in_place_comes_whole_under_reduce_motion() {
    for (in_place, reduced) in [(false, false), (true, false), (false, true), (true, true)] {
        let ui = Frame::new(Frame::default().ink, reduced, false, 0.0);
        let (mut tree, panel, _) = panelled(Some(Enter::From(BELOW)));
        if in_place {
            tree.land_in_place();
        }
        frame_with(&mut tree, (400.0, 300.0), 1.0, &ui, &mut |_, _| false);
        let whole = stand(&tree, panel) == (0.0, 1.0);
        assert_eq!(whole, in_place && reduced, "{in_place} {reduced}");
        // What comes later comes in as ever.
        tree.set(panel, Attr::Shown(false));
        settle(&mut tree);
        tree.set(panel, Attr::Shown(true));
        frame_with(&mut tree, (400.0, 300.0), 1.0, &ui, &mut |_, _| false);
        assert!(stand(&tree, panel).1 < 1.0, "{in_place} {reduced}");
    }
}

/// The first plate is whole on its node from the first frame on. Under Reduce Motion it fades in, as
/// all does there, unless the tree lands in place.
#[test]
fn the_first_plate_lands_in_place_where_the_tree_says_so() {
    for (in_place, reduced) in [(false, false), (false, true), (true, false), (true, true)] {
        let ui = Frame::new(Frame::default().ink, reduced, false, 0.0);
        let mut tree = Tree::default();
        let (above, node) = (block(&mut tree, 200.0), block(&mut tree, 40.0));
        tree.set(above, Attr::Focusable(None));
        tree.append(tree.root(), above);
        tree.append(tree.root(), node);
        if in_place {
            tree.land_in_place();
        }
        crate::render::frame_begins();
        frame_with(&mut tree, (400.0, 300.0), 1.0, &ui, &mut |_, _| false);
        let drawn = crate::render::drawn().pop().expect("a plate");
        assert_eq!(drawn.rect, tree.on_screen(node));
        assert_eq!(drawn.shown == 1.0, in_place || !reduced);
    }
}

/// A hidden part that comes back together with what holds it is whole in it from the first frame. One
/// that comes back later fades in.
#[test]
fn a_part_comes_back_with_what_holds_it() {
    for inner_first in [false, true] {
        let (mut tree, panel, key) = panelled(Some(Enter::From(BELOW)));
        tree.set(key, Attr::Exit(Some(Absent::FADED)));
        settle(&mut tree);
        let show = |tree: &mut Tree, on| {
            let mut both = [panel, key];
            if inner_first {
                both.reverse();
            }
            both.into_iter().for_each(|n| tree.set(n, Attr::Shown(on)));
        };
        show(&mut tree, false);
        settle(&mut tree);
        show(&mut tree, true);
        frame(&mut tree);
        let (of_panel, of_key) = (stand(&tree, panel).1, stand(&tree, key).1);
        assert!(of_panel < 0.5 && of_key == 1.0, "{of_panel}, {of_key}");
        settle(&mut tree);

        tree.set(key, Attr::Shown(false));
        settle(&mut tree);
        tree.set(key, Attr::Shown(true));
        frame(&mut tree);
        assert!(stand(&tree, key).1 < 0.5, "alone it fades in");
    }
}
