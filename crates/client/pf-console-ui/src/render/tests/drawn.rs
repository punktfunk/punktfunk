//! What a painter draws by itself of the motion that the tree keeps for it.

use super::*;
use std::cell::RefCell;

/// Keeps the numbers of its look.
#[derive(Clone, Default)]
struct Eye {
    numbers: Rc<RefCell<Vec<f64>>>,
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

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, look: &Look) {
        *self.numbers.borrow_mut() = look.numbers.iter().map(|n| n.pos).collect();
    }
}

/// A tree with nothing but such a painter.
fn eye() -> (Tree, NodeId, Eye) {
    let (mut tree, eye) = (Tree::default(), Eye::default());
    let node = tree.create(Kind::Paint(Some(Painted::new(eye.clone()))));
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
