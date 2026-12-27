//! What a painter draws by itself of the motion that the tree keeps for it.

use super::*;
use std::cell::RefCell;

/// Keeps the numbers of its look, and how far it has arrived: travel and strength.
#[derive(Clone, Default)]
struct Eye {
    numbers: Rc<RefCell<Vec<f64>>>,
    arrived: Rc<Cell<(f64, f64)>>,
}

impl PartialEq for Eye {
    fn eq(&self, other: &Eye) -> bool {
        Rc::ptr_eq(&self.numbers, &other.numbers)
    }
}

impl Painter for Eye {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (200.0, 100.0)
    }

    /// One, which goes from its left side to its right as it arrives.
    fn parts(&self, _: &Fonts, _: f64, (width, _): (f64, f64), look: &Look) -> Vec<Rect> {
        let left = look.arrived.travel * width - 20.0;
        vec![Rect::from_xywh(left as f32, 0.0, 20.0, 20.0)]
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, look: &Look) {
        *self.numbers.borrow_mut() = look.numbers.iter().map(|n| n.pos).collect();
        self.arrived.set((look.arrived.travel, look.arrived.fade));
    }
}

/// A tree with nothing but such a painter.
fn eye() -> (Tree, NodeId, Eye) {
    let (mut tree, eye) = (Tree::default(), Eye::default());
    let node = tree.create(Kind::Paint(Some(Painted::new(eye.clone()))));
    tree.set(node, Attr::Width(Some(200.0)));
    tree.append(tree.root(), node);
    (tree, node, eye)
}

fn near(is: f64, want: f64) {
    assert!((is - want).abs() < 0.002, "{is} and not {want}");
}

/// Each number goes to its goal from where it is, and costs no layout on the way. One that comes later
/// starts on its goal, and under Reduce Motion each is there at once.
#[test]
fn numbers_go_each_to_its_own_goal() {
    let (mut tree, node, eye) = eye();
    let to = |all: &[f64]| Attr::Numbers(Some(Numbers(all.to_vec(), Speed::Eased(0.06))));
    let now = || eye.numbers.borrow().clone();
    let left = |n: f64| (-n / 60.0 / 0.06).exp();
    frame(&mut tree);
    assert!(now().is_empty());
    tree.set(node, to(&[1.0, 0.0]));
    frame(&mut tree);
    assert_eq!(now(), [1.0, 0.0], "they start on their goals");
    assert!(!tree.animating());

    tree.set(node, to(&[0.0, 1.0]));
    for n in 1..=3 {
        frame(&mut tree);
        near(now()[0], left(f64::from(n)));
        near(now()[1], 1.0 - left(f64::from(n)));
    }
    assert_eq!(tree.done.layouts, 0);
    tree.set(node, to(&[1.0, 1.0, 5.0]));
    frame(&mut tree);
    near(now()[0], 1.0 - (1.0 - left(3.0)) * left(1.0));
    near(now()[1], 1.0 - left(4.0));
    assert_eq!(now()[2], 5.0, "a new one");
    while tree.animating() {
        frame(&mut tree);
    }
    assert_eq!(now(), [1.0, 1.0, 5.0]);

    tree.set(node, to(&[0.0]));
    frame_reduced(&mut tree);
    assert_eq!(now(), [0.0]);
    tree.set(node, Attr::Numbers(None));
    frame(&mut tree);
    assert!(now().is_empty() && !tree.animating());
}

/// A part whose painter draws its coming and going goes at its own two speeds. On a spring it travels
/// past its place, and is never more than whole. It stands where it is, as strong as it is, and takes
/// no input once it leaves.
#[test]
fn a_painter_draws_its_own_coming_and_going() {
    let (mut tree, node, eye) = eye();
    let spring = crate::anim::springs::RING.kc();
    let how = Enter::Drawn(Speed::Spring(spring.0, spring.1), Speed::Eased(0.06));
    tree.set(node, Attr::Enter(Some(how)));
    tree.set(node, Attr::Focusable(Some(4.0)));
    let (mut last, mut most) = (0.0, 0.0f64);
    while tree.age == 0.0 || tree.animating() {
        frame(&mut tree);
        let (travel, fade) = eye.arrived.get();
        assert!(travel > last || last > 0.9, "{last} to {travel}");
        assert_eq!(fade, travel.min(1.0));
        assert_eq!(tree.node(node).moved.opacity, 1.0);
        (last, most) = (travel, most.max(travel));
    }
    assert!(most > 1.01, "it went no further than {most}");
    assert_eq!(eye.arrived.get(), (1.0, 1.0));
    let on = |tree: &mut Tree| tree.pointer(at(20.0, 20.0, PointerKind::Press), &mut |_, _| false);
    assert!(on(&mut tree));

    let left = |n: f64| (-n / 60.0 / 0.06).exp();
    tree.set(node, Attr::Shown(false));
    for n in 1..=6 {
        frame(&mut tree);
        near(eye.arrived.get().0, left(f64::from(n)));
    }
    assert!(!on(&mut tree) && !tree.painted().is_empty());
    tree.set(node, Attr::Shown(true));
    frame(&mut tree);
    let back = eye.arrived.get().0;
    assert!(back > left(6.0) && back < 0.5, "it turns round at {back}");

    tree.remove(node);
    while tree.animating() {
        frame(&mut tree);
    }
    assert!(tree.painted().is_empty() && tree.leaving.is_empty());
}

/// A press finds a part of a painter where the frame drew it, on its way there too.
#[test]
fn a_press_finds_a_part_where_it_is_drawn() {
    let (mut tree, node, _) = eye();
    let at_once = Speed::Over(0.0);
    tree.set(node, Attr::Enter(Some(Enter::Drawn(at_once, at_once))));
    tree.listen(node, "pointer", true);
    for far in [0.25, 0.75] {
        tree.set(node, Attr::Held(Some(far)));
        frame(&mut tree);
        for x in [40.0, 140.0] {
            let mut part = None;
            tree.pointer(at(x, 10.0, PointerKind::Move), &mut |_, ev| {
                if let Event::Pointer(on) = ev {
                    part = on.part;
                }
                false
            });
            assert_eq!(part.is_some(), (far * 200.0 - x - 10.0).abs() < 10.0);
        }
    }
}

/// Under Reduce Motion a painter hears of its coming and going as ever, and the tree fades nothing.
#[test]
fn a_painter_draws_its_coming_under_reduce_motion_too() {
    let (mut tree, node, eye) = eye();
    let at_once = Speed::Over(0.0);
    tree.set(node, Attr::Enter(Some(Enter::Drawn(at_once, at_once))));
    tree.set(node, Attr::Held(Some(0.4)));
    frame_reduced(&mut tree);
    near(eye.arrived.get().0, 0.4);
    assert_eq!(tree.node(node).moved.opacity, 1.0);
    tree.set(node, Attr::Held(None));
    frame_reduced(&mut tree);
    assert_eq!(eye.arrived.get(), (1.0, 1.0));
    tree.set(node, Attr::Shown(false));
    frame_reduced(&mut tree);
    assert!(tree.painted().is_empty() && !tree.animating());
}

/// A gesture has a part as far in as it is itself, and the part rests while the gesture does. Let go,
/// it goes on from there at its own speed, in or out. A gesture that finds it on its way takes it.
#[test]
fn a_gesture_holds_a_part_on_its_way_in() {
    let (mut tree, node, eye) = eye();
    let how = Enter::Drawn(Speed::Eased(0.1), Speed::Eased(0.06));
    tree.set(node, Attr::Enter(Some(how)));
    let left = |n: f64, tau: f64| (-n / 60.0 / tau).exp();
    for far in [0.25, 0.5] {
        tree.set(node, Attr::Held(Some(far)));
        for _ in 0..3 {
            frame(&mut tree);
            assert_eq!(eye.arrived.get(), (far, far));
            assert!(!tree.restless(), "it waits for the gesture");
        }
    }
    tree.set(node, Attr::Held(None));
    frame(&mut tree);
    near(eye.arrived.get().0, 1.0 - 0.5 * left(1.0, 0.1));
    tree.set(node, Attr::Held(Some(0.5)));
    frame(&mut tree);
    tree.set(node, Attr::Held(None));
    tree.set(node, Attr::Shown(false));
    frame(&mut tree);
    near(eye.arrived.get().0, 0.5 * left(1.0, 0.06));
    tree.set(node, Attr::Shown(true));
    tree.set(node, Attr::Held(Some(0.1)));
    frame(&mut tree);
    near(eye.arrived.get().0, 0.1);
}

/// What a node cuts ends at its sides and its round corners, wherever its motion has it. What stands
/// beside it is whole.
#[test]
fn a_node_cuts_what_it_holds() {
    let mut tree = Tree::default();
    let row = tree.create(Kind::Row);
    for cut in [Some(20.0), None] {
        let node = tree.create(Kind::Column);
        tree.set(node, Attr::Width(Some(100.0)));
        tree.set(node, Attr::Height(Some(100.0)));
        tree.set(node, Attr::Cut(cut));
        let fill = tree.create(Kind::Paint(Some(Painted::new(Flood))));
        tree.set(
            fill,
            Attr::Pin(Some(Pin {
                x: Align::Fill,
                y: Align::Fill,
                air: 0.0,
            })),
        );
        tree.append(node, fill);
        tree.append(row, node);
        let gap = tree.create(Kind::Column);
        tree.set(gap, Attr::Width(Some(100.0)));
        tree.append(row, gap);
        tree.set(node, Attr::Send(Moves::Y, Some(To(50.0, (400.0, 40.0)))));
    }
    tree.append(tree.root(), row);
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
    let rect = Rect::from_wh(400.0, 300.0);
    let ui = Frame::default();
    FONTS.with(|f| tree.frame(surface.canvas(), &ui, f, rect, 1.0, 0.0, &mut |_, _| false));
    let mut on = |x: i32, y: i32| {
        let info = skia_safe::ImageInfo::new_n32_premul((1, 1), None);
        let mut px = [0u8; 4];
        assert!(surface.read_pixels(&info, &mut px, 4, (x, y)));
        px[3] > 0
    };
    // The middle, 5 past the right side, 5 past the foot, and a corner.
    let places = [(50, 100), (105, 100), (50, 155), (2, 52)];
    let seen = |x: i32, on: &mut dyn FnMut(i32, i32) -> bool| places.map(|p| on(x + p.0, p.1));
    assert_eq!(seen(0, &mut on), [true, false, false, false]);
    assert_eq!(seen(200, &mut on), [true, true, true, true]);
}

/// Draws a little past its node on every side.
#[derive(PartialEq)]
struct Flood;

impl Painter for Flood {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, _: f64, _: &Look) {
        let ink = crate::theme::fill(ui.ink(Tone::FULL));
        canvas.draw_rect(rect.with_outset((10.0, 10.0)), &ink);
    }
}
