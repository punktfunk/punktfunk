//! A node whose painter is another one ([`Attr::Crossfades`]).

use super::*;
use skia_safe::Color;

/// Half of it is always as dark, and the other half as bright as it says. So wide, design units.
#[derive(PartialEq)]
struct Halves(u8, f32);

impl Painter for Halves {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (self.1, 50.0)
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, _: &Fonts, rect: Rect, _: f64, _: &Look) {
        let grey = |g| crate::theme::fill(Color::from_rgb(g, g, g).into());
        canvas.draw_rect(rect, &grey(self.0));
        canvas.draw_rect(Rect::from_xywh(rect.left, rect.top, 40.0, 50.0), &grey(100));
    }
}

/// How bright the next frame is in the half that stays, in the one that changes, and past both.
fn frame_of(tree: &mut Tree, reduced: bool) -> [u8; 3] {
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
    surface.canvas().clear(Color::BLACK);
    let ui = Frame::new(Frame::default().ink, reduced, false, 0.0);
    let rect = Rect::from_wh(400.0, 300.0);
    FONTS.with(|fonts| {
        let fire: Fire = &mut |_, _| false;
        tree.frame(surface.canvas(), &ui, fonts, rect, 1.0, 1.0 / 60.0, fire);
    });
    let map = surface.peek_pixels().unwrap();
    [20, 60, 120].map(|x| map.get_color((x, 25)).r())
}

fn halves(crossfades: bool) -> (Tree, NodeId) {
    let mut tree = Tree::default();
    let node = tree.create(Kind::Paint(None));
    tree.set(node, Attr::Crossfades(crossfades));
    tree.set(node, Attr::Painter(Some(Painted::new(Halves(0, 150.0)))));
    let row = tree.create(Kind::Row);
    tree.append(row, node);
    tree.append(tree.root(), row);
    (tree, node)
}

/// What differs goes over in some frames, and what both draw stays as it is. It is a fade, so Reduce
/// Motion keeps it. After it the tree is at rest.
#[test]
fn another_painter_takes_over_by_a_crossfade() {
    for reduced in [false, true] {
        let (mut tree, node) = halves(true);
        assert_eq!(frame_of(&mut tree, reduced)[1], 0);
        tree.set(node, Attr::Painter(Some(Painted::new(Halves(200, 90.0)))));
        let (mut shown, mut frames) = (vec![0], 0);
        while shown[frames] < 200 {
            let [same, now, past] = frame_of(&mut tree, reduced);
            // The last steps of the fade are so small that two frames can round to one value.
            let up = now >= shown[frames] && (frames == 0 || now > shown[frames - 1]);
            assert!(up, "{now} after {shown:?}");
            assert!(same.abs_diff(100) <= 1, "{same}");
            assert_eq!(past, 0);
            shown.push(now);
            frames += 1;
            assert!(frames < 30, "{shown:?}");
        }
        assert!(frames >= 5, "{shown:?}");
        frame_of(&mut tree, reduced);
        assert!(!tree.animating());
    }
}

/// Another one while the last is still on its way does not start over from what nobody saw.
#[test]
fn a_change_during_a_crossfade_goes_on_from_what_shows() {
    let (mut tree, node) = halves(true);
    frame_of(&mut tree, false);
    tree.set(node, Attr::Painter(Some(Painted::new(Halves(200, 150.0)))));
    let was = frame_of(&mut tree, false)[1];
    tree.set(node, Attr::Painter(Some(Painted::new(Halves(0, 150.0)))));
    let now = frame_of(&mut tree, false)[1];
    assert!(now <= was, "{now} after {was}");
}

/// Nothing fades where nobody asks for it, nor before the first frame, nor where a step on the node set
/// its value: that one slides.
#[test]
fn a_painter_is_another_at_once_without_it() {
    let (mut tree, node) = halves(false);
    frame_of(&mut tree, false);
    let bright = || Attr::Painter(Some(Painted::new(Halves(200, 150.0))));
    tree.set(node, bright());
    assert_eq!(frame_of(&mut tree, false)[1], 200);

    let (mut tree, node) = halves(true);
    tree.set(node, bright());
    assert_eq!(frame_of(&mut tree, false)[1], 200);
}

/// White, as strong as it stands. Two of them draw the same.
#[derive(PartialEq)]
struct White(u8);

impl Painter for White {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (150.0, 50.0)
    }

    fn fades(&self) -> bool {
        true
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, _: &Fonts, rect: Rect, _: f64, look: &Look) {
        let mut white = crate::theme::fill(Color::WHITE.into());
        white.set_alpha_f(look.strength);
        canvas.draw_rect(rect, &white);
    }
}

/// A painter that fades itself is as strong as its node says, alone and while another takes over.
#[test]
fn a_painter_that_fades_itself_fades_once() {
    let (mut tree, node) = halves(true);
    tree.set(node, Attr::Painter(Some(Painted::new(White(0)))));
    tree.set(
        node,
        Attr::Send(Moves::Opacity, Some(To(0.5, (400.0, 40.0)))),
    );
    let grey = |tree: &mut Tree| frame_of(tree, false)[0].abs_diff(128) <= 1;
    for _ in 0..90 {
        frame_of(&mut tree, false);
    }
    assert!(grey(&mut tree));
    tree.set(node, Attr::Painter(Some(Painted::new(White(1)))));
    for frame in 0..30 {
        assert!(grey(&mut tree), "{frame}");
    }
}
