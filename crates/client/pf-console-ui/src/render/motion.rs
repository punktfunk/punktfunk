//! What moves a node by itself: its place, its size, its strength, and a number its painter
//! draws from. An owner names a goal ([`To`]) and the tree gets there.
//!
//! Motion changes how a node is drawn and never how it is laid out, so a frame in which only
//! motion runs edits nothing and lays nothing out. Each frame [`Tree::step`] leaves what came of
//! it in the node ([`Moved`]). The drawing, the rectangles a pointer hits and the focus plate all
//! read that.

use super::tree::{Kind, Node, Tree};
use crate::anim::Spring;
use skia_safe::{Matrix, Point, Rect};
use taffy::{NodeId, TaffyTree};

/// Where a value of a node goes, and the spring that takes it there: the stiffness and damping
/// of a token of [`crate::anim`]. A node starts on its goal, and only a new one moves it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)] // A component names what it needs.
pub(crate) struct To(pub(crate) f64, pub(crate) (f64, f64));

/// The values of a node that go to a goal.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Moves {
    /// Right of where it was laid out, design units.
    X,
    /// Below where it was laid out, design units.
    Y,
    /// Times its size, about its middle.
    Scale,
    /// 0 is not there, 1 is whole.
    Opacity,
    /// For its painter alone ([`super::Look::number`]).
    Number,
}

/// A value on its way to its goal.
#[derive(Clone, Copy)]
struct Track {
    now: Spring,
    to: To,
}

impl Track {
    fn step(&mut self, moves: Moves, dt: f64, snap: bool) {
        let To(to, (k, c)) = self.to;
        if snap {
            self.now = Spring::rest(to);
        }
        self.now.step(to, k, c, dt);
        let (near, slow) = match moves {
            Moves::X | Moves::Y => (0.25, 4.0),
            Moves::Scale | Moves::Opacity | Moves::Number => (0.001, 0.01),
        };
        self.now.settle(to, near, slow);
    }
}

/// What a node was told to do by itself.
#[derive(Default)]
pub(super) struct Motion {
    /// By [`Moves`].
    tracks: [Option<Track>; 5],
}

impl Motion {
    /// Sends `moves` to `to`. Without one the node stands as laid out again, at once.
    pub(super) fn send(&mut self, moves: Moves, to: Option<To>) {
        let track = &mut self.tracks[moves as usize];
        *track = to.map(|to| Track {
            now: track.map_or(Spring::rest(to.0), |t| t.now),
            to,
        });
    }

    fn now(&self, moves: Moves) -> Option<f64> {
        self.tracks[moves as usize].map(|t| t.now.pos)
    }
}

/// How this frame draws a node, beside where it was laid out.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Moved {
    /// px
    pub(super) by: (f32, f32),
    /// About the node's middle.
    pub(super) scale: f32,
    pub(super) opacity: f32,
    pub(super) number: Option<f64>,
}

impl Moved {
    pub(super) const STILL: Moved = Moved {
        by: (0.0, 0.0),
        scale: 1.0,
        opacity: 1.0,
        number: None,
    };

    /// Takes a node that was laid out at `rect`, and all it holds, to where it is drawn.
    /// `None` when that is the same place.
    pub(super) fn place(&self, rect: Rect) -> Option<Matrix> {
        if self.by == (0.0, 0.0) && self.scale == 1.0 {
            return None;
        }
        let mid = rect.center();
        let mut m = Matrix::translate(mid + Point::from(self.by));
        m.pre_scale((self.scale, self.scale), None);
        m.pre_translate(-mid);
        Some(m)
    }
}

/// Where motion and scrolls have `node`, and how much larger than laid out: on screen from the
/// tree's corner, or in the content of the scroll `within`.
pub(super) fn stands(nodes: &TaffyTree<Node>, node: NodeId, within: Option<NodeId>) -> (Rect, f32) {
    let get = |n| nodes.get_node_context(n).expect("a live node");
    let (mut rect, mut scale, mut at) = (get(node).rect, 1.0, node);
    loop {
        let n = get(at);
        if let Some(m) = n.moved.place(n.rect) {
            rect = m.map_rect(rect).0;
            scale *= n.moved.scale;
        }
        match nodes.parent(at) {
            Some(up) if Some(up) != within => at = up,
            _ => return (rect, scale),
        }
        if let Kind::Scroll(s) = &get(at).kind {
            rect = rect.with_offset((0.0, -s.scroll.offset));
        }
    }
}

impl Tree {
    /// Steps what moves by itself and leaves in each such node how it is drawn. `snap` lands
    /// every value on its goal.
    pub(super) fn run(&mut self, k: f64, dt: f64, snap: bool) {
        for i in 0..self.listed().moving.len() {
            let node = self.listed().moving[i];
            let n = self.node_mut(node);
            let motion = n.motion.as_deref_mut().expect("listed as moving");
            for moves in [
                Moves::X,
                Moves::Y,
                Moves::Scale,
                Moves::Opacity,
                Moves::Number,
            ] {
                if let Some(track) = &mut motion.tracks[moves as usize] {
                    track.step(moves, dt, snap);
                }
            }
            let px = |moves| (motion.now(moves).unwrap_or(0.0) * k) as f32;
            // A spring runs past its goal, and nothing is smaller than gone.
            let scale = motion.now(Moves::Scale).unwrap_or(1.0).max(0.001);
            let opacity = motion.now(Moves::Opacity).unwrap_or(1.0);
            n.moved = Moved {
                by: (px(Moves::X), px(Moves::Y)),
                scale: scale as f32,
                opacity: opacity.clamp(0.0, 1.0) as f32,
                number: motion.now(Moves::Number),
            };
        }
    }
}
