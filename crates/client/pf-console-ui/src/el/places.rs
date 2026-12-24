//! Where a tree's nodes were painted, and what is found from that: the target a direction
//! reaches, the node under a pointer, the child a group hands focus back to. Both trees of the
//! console fill one [`Places`] a paint and ask it.

use super::focus::{score, Group};
use super::{Axis, Id};
use pf_client_core::menu_nav::MenuDir;
use skia_safe::Rect;
use std::collections::HashMap;

/// A focus target answers a pointer on at least this many dp on each axis, a finger's width.
const HIT_MIN: f32 = 44.0;

/// The nodes as last painted, in paint order.
pub(crate) struct Places {
    pub(crate) placed: Vec<Placed>,
    /// Focus containers as last painted; [`Placed::group`] indexes here.
    pub(crate) groups: Vec<GroupBox>,
    /// Per group id, the name of the child that last had focus. It outlives both.
    memory: HashMap<Id, Id>,
    /// Pixels per dp at the last paint: what [`Places::hit`] measures in.
    pub(crate) k: f32,
}

impl Default for Places {
    fn default() -> Places {
        Places {
            placed: Vec::new(),
            groups: Vec::new(),
            memory: HashMap::new(),
            k: 1.0,
        }
    }
}

pub(crate) struct Placed {
    pub(crate) id: Id,
    /// What its groups remember it by.
    pub(crate) name: Id,
    pub(crate) rect: Rect,
    /// `rect` inside every scroll viewport around it: what shows.
    pub(crate) visible: Rect,
    /// Every scroll viewport around the node, intersected; `None` outside any scroll.
    pub(crate) clip: Option<Rect>,
    /// Set on a scroll viewport.
    pub(crate) axis: Option<Axis>,
    /// Plate corner, px; set on a focus target.
    pub(crate) focus: Option<f32>,
    /// Innermost focus container around the node.
    pub(crate) group: Option<usize>,
}

#[derive(Clone, Copy)]
pub(crate) struct GroupBox {
    pub(crate) id: Option<Id>,
    pub(crate) kind: Group,
    pub(crate) parent: Option<usize>,
}

/// Of `targets`, the one whose centre is nearest `anchor`'s: where focus lands when the node
/// that held it is gone.
pub(crate) fn nearest(anchor: Rect, targets: impl Iterator<Item = (Id, Rect)>) -> Option<Id> {
    let far = |r: Rect| (r.center_x() - anchor.center_x()).hypot(r.center_y() - anchor.center_y());
    targets
        .min_by(|x, y| far(x.1).total_cmp(&far(y.1)))
        .map(|(id, _)| id)
}

impl Places {
    /// The target one step `dir` from `from`. `None` when nothing is that way, or `from` was
    /// not painted as a target.
    pub(crate) fn step(&self, from: Id, dir: MenuDir) -> Option<Id> {
        let from = self
            .placed
            .iter()
            .find(|p| p.id == from && p.focus.is_some())?;
        let targets = || {
            self.placed
                .iter()
                .filter(move |p| p.focus.is_some() && p.id != from.id)
        };
        let nearest = |cands: &mut dyn Iterator<Item = &Placed>| {
            cands
                .filter_map(|p| score(from.rect, p.rect, dir).map(|s| (s, p.id)))
                .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(_, id)| id)
        };
        let mut best = None;
        let mut g = from.group;
        while let Some(gi) = g {
            if self.groups[gi].kind.holds(dir) {
                best = nearest(&mut targets().filter(|p| self.inside(p.group, gi)));
                if best.is_some() {
                    break;
                }
            }
            g = self.groups[gi].parent;
        }
        let to = best.or_else(|| nearest(&mut targets()))?;
        Some(self.recall(from.group, to))
    }

    /// Where focus lands that goes from `from` to `to`, as [`Self::step`] has it.
    pub(crate) fn lands(&self, from: Id, to: Id) -> Id {
        let from = self.placed.iter().find(|p| p.id == from);
        self.recall(from.and_then(|p| p.group), to)
    }

    /// Entering groups from outside lands on the child the outermost of them last had.
    fn recall(&self, from: Option<usize>, to: Id) -> Id {
        let Some(target) = self.placed.iter().find(|p| p.id == to) else {
            return to;
        };
        let mut out = to;
        let mut g = target.group;
        while let Some(gi) = g {
            if !self.inside(from, gi) {
                let back = self.groups[gi].id.and_then(|gid| self.memory.get(&gid));
                let back = back.and_then(|m| self.targets().find(|p| p.name == *m));
                if let Some(back) = back {
                    out = back.id;
                }
            }
            g = self.groups[gi].parent;
        }
        out
    }

    /// The focus targets, in paint order.
    pub(crate) fn targets(&self) -> impl DoubleEndedIterator<Item = &Placed> {
        self.placed.iter().filter(|p| p.focus.is_some())
    }

    /// `group` is `outer` or nested in it.
    fn inside(&self, mut group: Option<usize>, outer: usize) -> bool {
        while let Some(g) = group {
            if g == outer {
                return true;
            }
            group = self.groups[g].parent;
        }
        false
    }

    /// `focus` is the child its groups hand focus back to.
    pub(crate) fn remember(&mut self, focus: Option<Id>) {
        let Some(p) = self.placed.iter().find(|p| Some(p.id) == focus) else {
            return;
        };
        let (name, mut g) = (p.name, p.group);
        while let Some(gi) = g {
            if let Some(gid) = self.groups[gi].id {
                self.memory.insert(gid, name);
            }
            g = self.groups[gi].parent;
        }
    }

    /// The topmost node painted last frame under `(x, y)`. Half-open, like `Pointer::hits`.
    /// A scroll's viewport is a clip, not a surface: it answers only where no other node
    /// does, so a sibling scroll laid over a row cannot hide the row's cards. A point no
    /// focus target covers goes to the topmost target whose [`Self::reach`] holds it.
    pub(crate) fn hit(&self, x: f32, y: f32) -> Option<Id> {
        let on = |r: Rect| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        let under = || self.placed.iter().rev().filter(move |p| on(p.visible));
        let node = under()
            .find(|p| p.axis.is_none())
            .or_else(|| under().next());
        if under().any(|p| p.focus.is_some()) {
            return node.map(|p| p.id);
        }
        let mut targets = self.placed.iter().rev().filter(|p| p.focus.is_some());
        targets.find(|t| on(self.reach(t))).or(node).map(|p| p.id)
    }

    /// Where target `t` answers a pointer: its rect grown to [`HIT_MIN`] dp on each axis,
    /// cut halfway across the gap to each other shown target, along the axis they are
    /// further apart on, and kept inside the scroll viewports around `t`. Two targets that
    /// do not overlap never reach one point. Empty when none of `t` shows.
    fn reach(&self, t: &Placed) -> Rect {
        let (r, v) = (t.rect, t.visible);
        if v.is_empty() {
            return v;
        }
        let min = HIT_MIN * self.k;
        let grow = |len: f32| ((min - len) / 2.0).max(0.0);
        let mut a = r.with_outset((grow(r.width()), grow(r.height())));
        let others = self.placed.iter().filter(|n| n.focus.is_some());
        for w in others.filter(|n| !std::ptr::eq(*n, t)).map(|n| n.visible) {
            if w.is_empty() {
                continue;
            }
            // Positive where the two stand apart on that axis, negative where they overlap.
            let gx = (w.left - v.right).max(v.left - w.right);
            let gy = (w.top - v.bottom).max(v.top - w.bottom);
            if gx >= 0.0 && gx >= gy {
                if w.left >= v.right {
                    a.right = a.right.min((v.right + w.left) / 2.0);
                } else {
                    a.left = a.left.max((w.right + v.left) / 2.0);
                }
            } else if gy >= 0.0 {
                if w.top >= v.bottom {
                    a.bottom = a.bottom.min((v.bottom + w.top) / 2.0);
                } else {
                    a.top = a.top.max((w.bottom + v.top) / 2.0);
                }
            }
        }
        if let Some(c) = t.clip {
            if !a.intersect(c) {
                return Rect::new_empty();
            }
        }
        a
    }

    /// Where `id` was painted last frame, scroll offsets applied.
    pub(crate) fn rect(&self, id: Id) -> Option<Rect> {
        self.placed.iter().find(|p| p.id == id).map(|p| p.rect)
    }

    /// Where `id` shows: its rect last frame inside every scroll viewport around it. `None`
    /// where none of it shows.
    pub(crate) fn visible(&self, id: Id) -> Option<Rect> {
        let p = self.placed.iter().find(|p| p.id == id)?;
        (!p.visible.is_empty()).then_some(p.visible)
    }

    /// The innermost scroll on `axis` painted under `(x, y)` last frame.
    pub(crate) fn scroll_at(&self, x: f32, y: f32, axis: Axis) -> Option<Id> {
        self.placed
            .iter()
            .rev()
            .filter(|p| p.axis == Some(axis))
            .find(|p| {
                let v = p.visible;
                x >= v.left && x < v.right && y >= v.top && y < v.bottom
            })
            .map(|p| p.id)
    }
}
