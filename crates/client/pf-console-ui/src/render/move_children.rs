//! Takes what a container holds to new places ([`super::Attr::MovesChildren`]). A layout puts each
//! node at its new place at once, and the tree draws the node on its way there from where it was.
//!
//! [`Tree::note`] writes down where the nodes of a container are drawn: before an edit takes one of
//! them out of its place or calls it something else, or else as a layout starts. After the layout
//! [`Tree::set_children_out`] finds each of them again, by the node itself or by its
//! [`super::Attr::Id`], and leaves in the node's [`Motion`] how far each side is from its new place.
//! [`Tree::run`] springs that to nothing.
//!
//! A place counts from the corner of the container, so a container that goes elsewhere takes along
//! what it holds. Where a layout puts the scroll around it elsewhere, that is taken back
//! ([`Tree::shoved`]), so that nothing jumps on screen.

use super::motion::{carried, Motion};
use super::tree::{id, Kind, Tree};
use super::Axis;
use crate::anim::Spring;
use skia_safe::Rect;
use taffy::{NodeId, TraversePartialTree};

/// A side that goes less than this goes at once, px. A layout rounds each side to a whole pixel, so the
/// least that one goes is a whole pixel, and that is seen: where a row closes up, one of its nodes can
/// go by one while those beside it glide.
const STANDS: f64 = 0.5;

/// What a container held before a layout, and where that itself was.
pub(super) struct Noted {
    container: NodeId,
    at: At,
    all: Vec<Stood>,
}

/// The corner that a layout gave a container, and how far the scroll around it stands, px.
#[derive(Clone, Copy, Default)]
struct At {
    corner: [f64; 2],
    offset: [f64; 2],
}

/// A node of a container as it was drawn before a layout.
pub(super) struct Stood {
    node: NodeId,
    id: Option<String>,
    /// Its left, top, right and bottom side in the container, px, each with its speed.
    sides: [Spring; 4],
    /// Its width and height in the layout before, px.
    size: (f32, f32),
    lit: f64,
    born: Option<f64>,
    /// The focus plate was on it, or on its way there.
    plate: bool,
    /// What else it did by itself, once the node is gone.
    motion: Option<Box<Motion>>,
}

impl Tree {
    /// [`Self::note`] for the container around `node`, which an edit is about to take out of it or to
    /// call something else. Answers whether there is one.
    pub(super) fn note_around(&mut self, node: NodeId) -> bool {
        if self.movers.is_empty() {
            return false;
        }
        let around = self.up(node).skip(1).find(|n| self.apart(*n));
        let container = around.filter(|n| self.node(*n).moves_children);
        container.inspect(|n| self.note(*n)).is_some()
    }

    /// [`Self::note`] for each container, as a layout starts. In one for another size of the tree, or
    /// under Reduce Motion, nothing sets out from where it was.
    pub(super) fn note_all(&mut self, sets_out: bool) {
        if !sets_out || self.reduced {
            self.stood.clear();
            return;
        }
        for i in 0..self.movers.len() {
            self.note(self.movers[i]);
        }
        for i in 0..self.stood.len() {
            let container = self.stood[i].container;
            if self.nodes.get_node_context(container).is_some() {
                self.stood[i].at = self.at(container);
            }
        }
    }

    /// Writes down where each node of `container` is drawn, once for each layout. Nobody sees what is
    /// hidden, so that has no place to set out from.
    fn note(&mut self, container: NodeId) {
        let hidden = |n: NodeId| self.node(n).removed || self.node(n).hidden();
        let noted = self.stood.iter().any(|s| s.container == container);
        if noted || self.up(container).any(hidden) {
            return;
        }
        let mut all = Vec::new();
        self.note_in(container, container, &mut all);
        self.stood.push(Noted {
            container,
            at: At::default(),
            all,
        });
    }

    /// Keeps what `node` did by itself for the one that comes with its [`super::Attr::Id`]. `node` is
    /// about to go.
    pub(super) fn keep_motion(&mut self, node: NodeId) {
        let motion = self.node_mut(node).motion.take();
        let mut all = self.stood.iter_mut().flat_map(|s| &mut s.all);
        if let Some(was) = all.find(|s| s.node == node) {
            was.motion = motion;
        }
    }

    fn note_in(&self, container: NodeId, parent: NodeId, all: &mut Vec<Stood>) {
        for i in 0..self.nodes.child_count(parent) {
            let node = self.child(parent, i);
            let n = self.node(node);
            let drawn = n.born.is_some_and(|born| born <= self.drawn_at);
            if !drawn || n.hidden() || n.glides() || matches!(n.kind, Kind::Gap) {
                continue;
            }
            all.push(Stood {
                node,
                id: n.id.clone(),
                sides: self.sides(node, container).0,
                size: (n.rect.width(), n.rect.height()),
                lit: n.lit,
                born: n.born,
                plate: self.plate.goes_to(id(node)),
                motion: None,
            });
            if !self.apart(node) {
                self.note_in(container, node, all);
            }
        }
    }

    /// What stands in `node` belongs to no container around that.
    fn apart(&self, node: NodeId) -> bool {
        let n = self.node(node);
        n.moves_children || matches!(n.kind, Kind::Scroll(_))
    }

    /// Where `node` is drawn in `container`, each side with its speed, and how much larger than laid
    /// out the nodes between the two are drawn. The place of `node` alone counts, and nothing else that
    /// it does by itself.
    fn sides(&self, node: NodeId, container: NodeId) -> ([Spring; 4], f64) {
        let n = self.node(node);
        let (at, left) = (n.rect, n.sides_left());
        let go = |side: f32, i: usize| side + left[i].pos as f32;
        let rect = Rect::from_ltrb(
            go(at.left, 0),
            go(at.top, 1),
            go(at.right, 2),
            go(at.bottom, 3),
        );
        let up = self.nodes.parent(node).filter(|up| *up != container);
        let (rect, scale) = match up {
            Some(up) => carried(&self.nodes, rect, up, Some(container)),
            None => (rect, 1.0),
        };
        let corner = self.at(container).corner;
        let between = || self.up(node).skip(1).take_while(|n| *n != container);
        let speed = |i: usize| -> f64 {
            let around = between().map(|n| self.node(n).sides_left()[i % 2].vel);
            left[i].vel + around.sum::<f64>()
        };
        let at = [rect.left, rect.top, rect.right, rect.bottom].map(f64::from);
        let sides = std::array::from_fn(|i| Spring {
            pos: at[i] - corner[i % 2],
            vel: speed(i),
        });
        (sides, f64::from(scale))
    }

    /// The scroll that takes along what `container` holds: that itself, or the one around it.
    fn scroll_of(&self, container: NodeId) -> Option<NodeId> {
        let c = self.node(container);
        match c.kind {
            Kind::Scroll(_) => Some(container),
            _ => c.scroll,
        }
    }

    fn at(&self, container: NodeId) -> At {
        let c = self.node(container);
        let corner = [c.rect.left, c.rect.top].map(f64::from);
        let scroll = self.scroll_of(container);
        let mut offset = [0.0; 2];
        if let Some((scroll, Kind::Scroll(s))) = scroll.map(|s| (s, &self.node(s).kind)) {
            offset[usize::from(self.axis(scroll) == Axis::Vertical)] = f64::from(s.scroll.offset);
        }
        At { corner, offset }
    }

    /// How far the layout put the scroll around `container` elsewhere since `was`, without what only
    /// makes up for another place of the container in that scroll.
    fn shoved(&self, container: NodeId, was: At) -> [f64; 2] {
        let now = self.at(container);
        let inside = !matches!(self.node(container).kind, Kind::Scroll(_));
        std::array::from_fn(|i| {
            let by = now.offset[i] - was.offset[i];
            let went = f64::from(u8::from(inside)) * (now.corner[i] - was.corner[i]);
            by - went.clamp(by.min(0.0), by.max(0.0))
        })
    }

    /// Has the plate stand on screen where it was, though the layout put the scroll that it lies in
    /// elsewhere. It may be on its way to another node by now, which it does not go along with yet.
    fn keep_plate(&mut self, stood: &[Noted]) {
        let space = self.plate.space();
        let lies = |n: &&Noted| {
            let lives = self.nodes.get_node_context(n.container).is_some();
            lives && space.is_some() && self.scroll_of(n.container).map(id) == space
        };
        if let Some(was) = stood.iter().find(lies) {
            let now = self.at(was.container).offset;
            let by = std::array::from_fn(|i| now[i] - was.at.offset[i]);
            self.plate.carry(by);
        }
    }

    /// Has what each container holds set out from where [`Self::note`] had it.
    pub(super) fn set_children_out(&mut self) {
        let stood = std::mem::take(&mut self.stood);
        self.keep_plate(&stood);
        for mut noted in stood {
            let container = noted.container;
            if self.nodes.get_node_context(container).is_none() {
                continue;
            }
            let by = self.shoved(container, noted.at);
            for was in &mut noted.all {
                (0..4).for_each(|i| was.sides[i].pos += by[i % 2]);
            }
            self.set_out_in(container, container, (false, true), &mut noted.all);
        }
    }

    /// `resized`: the layout gave `parent` another size, so that all it holds goes along with that.
    /// `same`: `parent` stands for what it stood for before. In one that does not, only what has a name
    /// of its own is known.
    fn set_out_in(
        &mut self,
        container: NodeId,
        parent: NodeId,
        (resized, same): (bool, bool),
        all: &mut Vec<Stood>,
    ) {
        for i in 0..self.nodes.child_count(parent) {
            let node = self.child(parent, i);
            let n = self.node(node);
            if n.removed || n.glides() {
                continue;
            }
            // One that is called something else now shows another thing, and stands for that one.
            let own = |s: &Stood| s.node == node && s.id == n.id;
            let own = (all.iter().position(own)).filter(|_| same || n.id.is_some());
            let called = |s: &Stood| s.id.is_some() && s.id == n.id;
            let was = own.or_else(|| all.iter().position(called));
            let goes = resized || parent == container || n.id.is_some();
            if own.is_none() {
                self.plate.let_go(id(node));
            }
            let resized = match was.map(|at| all.swap_remove(at)) {
                Some(was) => self.set_out_from(was, node, container, goes),
                None => {
                    let left = self.node(node).sides_left();
                    let back = |s: Spring| Spring {
                        pos: -s.pos,
                        vel: -s.vel,
                    };
                    self.send_out(node, left.map(back));
                    false
                }
            };
            if !self.apart(node) {
                self.set_out_in(container, node, (resized, own.is_some()), all);
            }
        }
    }

    /// Has `node` set out for its place in `container` from where `was` had it, if it `goes`, or is on
    /// its way already. Answers whether it holds things for which it has another size now.
    fn set_out_from(&mut self, was: Stood, node: NodeId, container: NodeId, goes: bool) -> bool {
        if was.node != node {
            if was.plate {
                self.plate.stay_with(id(node));
            }
            let n = self.node_mut(node);
            (n.lit, n.born) = (was.lit, was.born);
            if let Some(motion) = &was.motion {
                self.motion(node).resume(motion);
            }
        }
        let (now, scale) = self.sides(node, container);
        let n = self.node(node);
        let grew = [n.rect.width() - was.size.0, n.rect.height() - was.size.1];
        let worded = matches!(n.kind, Kind::Text(..) | Kind::Str(..));
        let resized = !worded && grew.iter().any(|by| f64::from(by.abs()) >= STANDS);
        let by: [Spring; 4] = std::array::from_fn(|i| {
            // Words are broken for the width that they were laid out in, so they only go along.
            let i = if worded { i % 2 } else { i };
            Spring {
                pos: (was.sides[i].pos - now[i].pos) / scale,
                vel: was.sides[i].vel - now[i].vel,
            }
        });
        let on_its_way = n.sides_left() != [Spring::default(); 4];
        let far = |by: &Spring| by.pos.abs() >= STANDS || by.vel.abs() >= 1.0;
        if on_its_way || (goes && by.iter().any(far)) {
            self.send_out(node, by);
        }
        resized
    }

    /// Each side of `node` has so much further to go, and goes so much faster.
    fn send_out(&mut self, node: NodeId, by: [Spring; 4]) {
        if by != [Spring::default(); 4] {
            self.motion(node).set_out(by);
            self.node_mut(node).set_sides(by);
        }
    }
}
