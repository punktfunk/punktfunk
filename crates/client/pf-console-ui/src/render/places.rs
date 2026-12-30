//! Where a tree's nodes were painted, and what is found from that: the target a direction
//! reaches, the node under a pointer, the child a group hands focus back to. A paint fills one
//! [`Places`], and the next input asks it.

use super::focus::{score, Group};
use super::scroll::Axis;
use pf_client_core::menu_nav::MenuDir;
use skia_safe::Rect;
use std::collections::HashMap;

/// A focus target answers a pointer on at least this many dp on each axis, a finger's width.
const HIT_MIN: f32 = 44.0;

/// What a node goes by here: its number in the tree, or its name, hashed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Id(pub(crate) u64);

impl Id {
    pub(crate) fn new(name: &str, index: usize) -> Id {
        use std::hash::{Hash, Hasher};
        // `DefaultHasher::new` has fixed keys, so an id is stable across frames and runs.
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (name, index).hash(&mut h);
        Id(h.finish())
    }
}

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
    /// `rect` once it has arrived where the last layout put it, which a direction goes by: of two in a row
    /// the one that comes later, or from another row, is not over or under the other on its way.
    pub(crate) stands: Rect,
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
        self.step_among(from, dir, |_| true)
    }

    /// [`Self::step`] to one of the targets that `among` takes.
    pub(crate) fn step_among(
        &self,
        from: Id,
        dir: MenuDir,
        among: impl Fn(Id) -> bool,
    ) -> Option<Id> {
        let from = self
            .placed
            .iter()
            .find(|p| p.id == from && p.focus.is_some())?;
        let targets = || {
            self.placed
                .iter()
                .filter(|p| p.focus.is_some() && p.id != from.id && among(p.id))
        };
        let nearest = |cands: &mut dyn Iterator<Item = &Placed>| {
            cands
                .filter_map(|p| score(from.stands, p.stands, dir).map(|s| (s, p.id)))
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
        Some(self.recall(from.group, to, dir))
    }

    /// Where focus lands that goes `dir` from `from` to `to`, as [`Self::step`] has it.
    pub(crate) fn lands(&self, from: Id, to: Id, dir: MenuDir) -> Id {
        let from = self.placed.iter().find(|p| p.id == from);
        self.recall(from.and_then(|p| p.group), to, dir)
    }

    /// Entering groups from outside lands on the child the outermost of them last had. A row that is
    /// entered along itself gives the child at that end: any other would pass over what stands next.
    fn recall(&self, from: Option<usize>, to: Id, dir: MenuDir) -> Id {
        let Some(target) = self.placed.iter().find(|p| p.id == to) else {
            return to;
        };
        let mut out = to;
        let mut g = target.group;
        while let Some(gi) = g {
            let along = self.groups[gi].kind == Group::Row && Group::Row.holds(dir);
            if !along && !self.inside(from, gi) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use MenuDir::{Down, Left, Right, Up};

    /// `x, y, w, h` in dp at `k` px per dp.
    fn dp(k: f32, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_xywh(x * k, y * k, w * k, h * k)
    }

    /// A node that takes no focus, outside of any scroll.
    fn node(name: &str, i: usize, rect: Rect) -> Placed {
        Placed {
            id: Id::new(name, i),
            name: Id::new(name, i),
            rect,
            stands: rect,
            visible: rect,
            clip: None,
            axis: None,
            focus: None,
            group: None,
        }
    }

    fn target(name: &str, i: usize, rect: Rect) -> Placed {
        Placed {
            focus: Some(8.0),
            ..node(name, i, rect)
        }
    }

    fn at(k: f32, placed: Vec<Placed>) -> Places {
        Places {
            placed,
            k,
            ..Places::default()
        }
    }

    /// A row of three over a lone target under the third, and one far below the first.
    fn shelf() -> Places {
        let card = |i| Placed {
            group: Some(0),
            ..target("card", i, dp(1.0, i as f32 * 120.0, 0.0, 100.0, 60.0))
        };
        let mut all: Vec<_> = (0..3).map(card).collect();
        all.push(target("below", 0, dp(1.0, 240.0, 120.0, 100.0, 60.0)));
        all.push(target("far", 0, dp(1.0, 0.0, 400.0, 100.0, 60.0)));
        let mut places = at(1.0, all);
        places.groups.push(GroupBox {
            id: Some(Id::new("row", 0)),
            kind: Group::Row,
            parent: None,
        });
        places
    }

    #[test]
    fn focus_moves_by_geometry_overlap_first() {
        let (places, card) = (shelf(), |i| Id::new("card", i));
        assert_eq!(places.step(card(0), Right), Some(card(1)));
        assert_eq!(places.step(card(1), Left), Some(card(0)));
        assert_eq!(places.step(card(0), Left), None, "nothing is left of it");
        assert_eq!(places.step(card(1), Up), None, "nor over the top row");
        // "below" is nearer, but only "far" shares the first card's columns.
        assert_eq!(places.step(card(0), Down), Some(Id::new("far", 0)));
    }

    #[test]
    fn a_group_hands_focus_back_to_the_child_it_left() {
        let (mut places, below) = (shelf(), Id::new("below", 0));
        places.remember(Some(Id::new("card", 0)));
        // Straight up is card 2; the row remembers card 0.
        assert_eq!(places.step(below, Up), Some(Id::new("card", 0)));
        assert_eq!(places.step(Id::new("card", 2), Down), Some(below));
    }

    /// From what stands beside a row a step goes to the end of the row, whatever that had last.
    #[test]
    fn a_step_along_a_row_enters_it_at_its_end() {
        let (mut places, card) = (shelf(), |i| Id::new("card", i));
        let beside = target("beside", 0, dp(1.0, 400.0, 0.0, 100.0, 60.0));
        places.placed.push(beside);
        places.remember(Some(card(0)));
        assert_eq!(places.step(Id::new("beside", 0), Left), Some(card(2)));
    }

    /// A focus target grows to 44 dp each way where nothing else is near; a node that takes no
    /// focus answers on its painted rect alone, and a container under the target gives way.
    #[test]
    fn a_lone_chip_answers_on_44_dp() {
        for k in [0.75, 3.0] {
            let places = at(
                k,
                vec![
                    node("bar", 0, dp(k, 0.0, 100.0, 600.0, 24.0)),
                    target("chip", 0, dp(k, 100.0, 100.0, 24.0, 24.0)),
                    node("label", 0, dp(k, 300.0, 300.0, 24.0, 24.0)),
                ],
            );
            let hit = |x: f32, y: f32| places.hit(x * k, y * k);
            let (bar, chip) = (Some(Id::new("bar", 0)), Some(Id::new("chip", 0)));
            // 24 dp grows by 10 each side: 90..134 on both axes, half-open.
            for (x, y) in [(90.5, 112.0), (133.5, 112.0), (112.0, 90.5), (112.0, 133.5)] {
                assert_eq!(hit(x, y), chip, "inside the 44 dp at k {k}: {x}, {y}");
            }
            assert_eq!(hit(89.5, 112.0), bar, "past it, the bar, at k {k}");
            assert_eq!(hit(112.0, 134.5), None, "past it, at k {k}");
            assert_eq!(hit(134.5, 112.0), bar, "the bar beyond the chip's reach");
            assert_eq!(hit(312.0, 312.0), Some(Id::new("label", 0)));
            assert_eq!(hit(312.0, 325.0), None, "a label does not grow");
        }
    }

    /// Two 32 dp pills 6 dp apart split the gap at its middle; each still grows to 44 dp across.
    #[test]
    fn two_pills_split_the_gap_between_them() {
        for k in [0.75, 3.0] {
            let pill = |i, x| target("pill", i, dp(k, x, 40.0, 32.0, 32.0));
            let places = at(k, vec![pill(0, 40.0), pill(1, 78.0)]);
            let hit = |x: f32, y: f32| places.hit(x * k, y * k);
            let (a, b) = (Some(Id::new("pill", 0)), Some(Id::new("pill", 1)));
            assert_eq!(hit(75.0, 56.0), b, "the middle, half-open, at k {k}");
            assert_eq!(hit(74.9, 56.0), a, "just short of the middle, at k {k}");
            assert_eq!(hit(56.0, 34.5), a, "6 dp above, at k {k}");
            assert_eq!(hit(56.0, 33.5), None, "past 44 dp, at k {k}");
            assert_eq!(hit(115.5, 56.0), b, "the far side grows 6 dp, at k {k}");
        }
    }

    /// A chip laid over a card's edge takes the card's points only where it is painted, and the
    /// points around it that neither covers.
    #[test]
    fn a_small_target_over_a_large_one_takes_only_what_neither_covers() {
        for k in [0.75, 3.0] {
            let places = at(
                k,
                vec![
                    target("card", 0, dp(k, 0.0, 0.0, 200.0, 100.0)),
                    target("chip", 0, dp(k, 190.0, 40.0, 24.0, 24.0)),
                ],
            );
            let hit = |x: f32, y: f32| places.hit(x * k, y * k);
            let (card, chip) = (Some(Id::new("card", 0)), Some(Id::new("chip", 0)));
            assert_eq!(hit(185.0, 50.0), card, "the card's own point, at k {k}");
            assert_eq!(hit(195.0, 50.0), chip, "painted last, on top, at k {k}");
            assert_eq!(hit(220.0, 50.0), chip, "beside both, at k {k}");
            assert_eq!(hit(205.0, 35.0), chip, "over it, off the card, at k {k}");
            assert_eq!(hit(100.0, 101.0), None, "past 44 dp nothing grows");
        }
    }

    /// A chip at the start of a sideways row grows into the row but never past its viewport,
    /// scrolled or not; where nothing reaches, the viewport answers.
    #[test]
    fn a_target_reaches_no_further_than_its_scroll_viewport() {
        for k in [0.75, 3.0] {
            let view = dp(k, 100.0, 50.0, 200.0, 24.0);
            let scrolled = |by: f32| {
                let row = Placed {
                    axis: Some(Axis::Horizontal),
                    ..node("row", 0, view)
                };
                let chip = |i: usize| {
                    let left = 100.0 - by + i as f32 * 84.0;
                    let rect = dp(k, left, 50.0, 24.0, 24.0);
                    let mut visible = rect;
                    if !visible.intersect(view) {
                        visible = Rect::new_empty();
                    }
                    Placed {
                        visible,
                        clip: Some(view),
                        ..target("chip", i, rect)
                    }
                };
                at(k, std::iter::once(row).chain((0..20).map(chip)).collect())
            };
            let hit = |places: &Places, x: f32, y: f32| places.hit(x * k, y * k);
            let (row, chip) = (Some(Id::new("row", 0)), Some(Id::new("chip", 0)));
            let still = scrolled(0.0);
            assert_eq!(hit(&still, 130.0, 62.0), chip, "grown into the row at {k}");
            assert_eq!(hit(&still, 95.0, 62.0), None, "not past its edge at {k}");
            assert_eq!(hit(&still, 112.0, 45.0), None, "nor above it at {k}");
            assert_eq!(hit(&still, 160.0, 62.0), row, "nothing reaches there");
            let find = |axis| still.scroll_at(160.0 * k, 62.0 * k, axis);
            assert_eq!((find(Axis::Horizontal), find(Axis::Vertical)), (row, None));
            // Half the chip scrolled out: it still answers in the row, and only there.
            let half = scrolled(12.0);
            assert_eq!(hit(&half, 118.0, 62.0), chip, "the shown half grows at {k}");
            assert_eq!(hit(&half, 95.0, 62.0), None, "and stops at the edge at {k}");
        }
    }

    #[test]
    fn ids_are_stable_and_distinct() {
        assert_eq!(Id::new("row", 3), Id::new("row", 3));
        assert_ne!(Id::new("row", 3), Id::new("row", 4));
        assert_ne!(Id::new("row", 3), Id::new("tab", 3));
    }
}
