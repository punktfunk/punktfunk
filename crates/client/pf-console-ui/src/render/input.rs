//! What an input does to the tree: which node it is for, and where focus goes.
//!
//! An event goes to a listener first. What nobody takes, the tree answers: a direction moves
//! focus to the next target that way, by where the targets were last painted, and a list whose
//! end it hits recoils. Before the first frame nothing has a place, and up and down step
//! through the targets in tree order.
//!
//! Everything acts on a press, never on a release: the focused node scrolls toward the middle,
//! so by its release a finger is over another one.

use super::tree::{id, Kind, Scrolled, Tree};
use super::{Event, Fire};
use crate::anim::BUMP_V;
use crate::el::places::nearest;
use crate::el::Axis;
use crate::pointer::{Pointer, PointerKind};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use skia_safe::Rect;
use taffy::{NodeId, TraversePartialTree};

impl Tree {
    /// Takes a menu event. The pulse is what the tree did on its own; a listener that acted on
    /// a direction leaves none, as its owner knows better.
    pub(crate) fn menu(&mut self, ev: MenuEvent, fire: Fire) -> Option<MenuPulse> {
        self.reseat(fire);
        match ev {
            MenuEvent::Move(dir) => {
                if self.offer(Event::Move(dir), fire) {
                    return None;
                }
                Some(self.travel(dir, fire))
            }
            MenuEvent::Confirm => self.focus.map(|on| {
                self.activate(on, fire);
                MenuPulse::Confirm
            }),
            MenuEvent::Back => {
                self.offer(Event::Back, fire);
                None
            }
            _ => None,
        }
    }

    /// Takes the mouse or a tap. `true` when it moved focus or was for a node; `false` leaves
    /// it to what lies behind.
    pub(crate) fn pointer(&mut self, p: Pointer, fire: Fire) -> bool {
        self.reseat(fire);
        let hit = self.places.hit(p.x as f32, p.y as f32);
        let on = (self.targets().iter().copied()).find(|t| Some(id(*t)) == hit);
        match (p.kind, on) {
            (PointerKind::Scroll { up }, _) => {
                self.travel(if up { MenuDir::Up } else { MenuDir::Down }, fire);
                true
            }
            // A pointer at rest sends a move every frame; only a new node takes focus.
            (PointerKind::Move, Some(on)) if self.focus != Some(on) => {
                self.give(on, fire);
                true
            }
            (PointerKind::Press, Some(on)) => {
                if self.focus != Some(on) {
                    self.give(on, fire);
                }
                self.activate(on, fire);
                true
            }
            _ => false,
        }
    }

    /// A finger's drag: the scroll it started on follows it, and flies on at its lift. `false`
    /// when it started on none.
    pub(crate) fn pan(&mut self, p: Pointer) -> bool {
        match p.kind {
            PointerKind::PanStart { horizontal: false } => {
                let under = (self.places).scroll_at(p.x as f32, p.y as f32, Axis::Vertical);
                self.dragging =
                    (self.listed().scrolls.iter().copied()).find(|s| Some(id(*s)) == under);
                self.dragged(|s| {
                    s.scroll.pan(0.0);
                    s.follow = false;
                })
            }
            PointerKind::Pan { dy, .. } => self.dragged(|s| s.scroll.pan(-dy as f32)),
            PointerKind::Fling { vy, .. } => {
                let taken = self.dragged(|s| s.scroll.release(-vy as f32));
                self.dragging = None;
                taken
            }
            _ => false,
        }
    }

    fn dragged(&mut self, act: impl FnOnce(&mut Scrolled)) -> bool {
        self.dragging
            .and_then(|s| self.scrolled(s))
            .map(act)
            .is_some()
    }

    /// OK went down on what has focus, and has not come up yet: it dips.
    pub(crate) fn press(&mut self) {
        self.plate.press();
    }

    /// What a screen reader says for what has focus.
    pub(crate) fn spoken(&self) -> Option<&str> {
        let on = self.nodes.get_node_context(self.focus?)?;
        on.label.as_deref()
    }

    /// Where the `i`th focus target was drawn last frame.
    #[cfg(test)]
    pub(crate) fn target_rect(&self, i: usize) -> Option<Rect> {
        self.places.rect(id(*self.targets().get(i)?))
    }

    /// Focus rests on a target that stands, where there is one: the first, or once the focused
    /// one is gone, the one nearest to where it was. A new one hears of it.
    pub(crate) fn reseat(&mut self, fire: Fire) {
        let focus = self.focus;
        let targets = &self.listed().targets;
        if focus.is_some_and(|f| targets.contains(&f)) {
            return;
        }
        let first = targets.first().copied();
        let was = focus.and_then(|f| self.places.rect(id(f)));
        let near = was.or(self.plate.rect().map(|p| p.0)).and_then(|was| {
            let places = self.targets().iter().map(|t| (id(*t), self.on_screen(*t)));
            nearest(was, places.filter(|(_, r)| !r.is_empty()))
        });
        self.focus = None;
        if let Some(to) = near.map(|i| NodeId::from(i.0)).or(first) {
            self.give(to, fire);
        }
    }

    /// One step `dir` from the focused target. Up and down take the list with them: it follows
    /// focus again after a drag, and it recoils when there is nothing that way.
    fn travel(&mut self, dir: MenuDir, fire: Fire) -> MenuPulse {
        let Some(from) = self.focus else {
            return MenuPulse::Boundary;
        };
        let step = match dir {
            MenuDir::Up => -1,
            MenuDir::Down => 1,
            MenuDir::Left | MenuDir::Right => 0,
        };
        let to = match self.places.rect(id(from)) {
            Some(_) => (self.places.step(id(from), dir)).map(|i| NodeId::from(i.0)),
            None => self.next(from, step),
        };
        if step != 0 {
            self.follow_again(from);
        }
        match to {
            Some(to) => {
                self.give(to, fire);
                self.follow_again(to);
                MenuPulse::Move
            }
            None => {
                if step != 0 {
                    self.bump.vel = -BUMP_V * f64::from(step);
                }
                MenuPulse::Boundary
            }
        }
    }

    /// The target `step` places from `from` in tree order.
    fn next(&self, from: NodeId, step: i32) -> Option<NodeId> {
        let targets = self.targets();
        let i = targets.iter().position(|t| *t == from)?;
        let to = i.checked_add_signed(step as isize)?;
        targets.get(to).copied().filter(|to| *to != from)
    }

    fn follow_again(&mut self, node: NodeId) {
        let scroll = self.node(node).scroll;
        if let Some(s) = scroll.and_then(|s| self.scrolled(s)) {
            s.follow = true;
            s.scroll.resume();
        }
    }

    pub(super) fn scrolled(&mut self, node: NodeId) -> Option<&mut Scrolled> {
        match &mut self.nodes.get_node_context_mut(node)?.kind {
            Kind::Scroll(s) => Some(s),
            _ => None,
        }
    }

    fn give(&mut self, to: NodeId, fire: Fire) {
        self.focus = Some(to);
        self.fire(to, Event::Focus, fire);
    }

    fn activate(&mut self, on: NodeId, fire: Fire) {
        self.plate.press();
        self.fire(on, Event::Activate, fire);
    }

    /// Offers `ev` to each listener from the focused node up, until one acts on it. With no
    /// focus the first that listens is asked, as a view with nothing to focus still takes Back.
    fn offer(&self, ev: Event, fire: Fire) -> bool {
        let mut at = self.focus.or_else(|| self.listener(self.root(), ev));
        while let Some(node) = at {
            if self.fire(node, ev, fire) {
                return true;
            }
            at = self.nodes.parent(node);
        }
        false
    }

    fn listener(&self, node: NodeId, ev: Event) -> Option<NodeId> {
        if self.node(node).listens.contains(&ev.name()) {
            return Some(node);
        }
        (0..self.nodes.child_count(node)).find_map(|i| self.listener(self.child(node, i), ev))
    }

    fn fire(&self, node: NodeId, ev: Event, fire: Fire) -> bool {
        let n = self.node(node);
        n.listens.contains(&ev.name()) && fire(n.name, ev)
    }

    /// Where the last frame had `node`, or would have had one it did not draw, px.
    fn on_screen(&self, node: NodeId) -> Rect {
        let n = self.node(node);
        let mut at = self.origin;
        let mut around = n.scroll;
        while let Some(s) = around.map(|s| self.node(s)) {
            if let Kind::Scroll(s) = &s.kind {
                at.1 -= s.scroll.offset;
            }
            around = s.scroll;
        }
        n.rect.with_offset(at)
    }
}
