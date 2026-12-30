//! What an input does to the tree: which node it is for, and where focus goes.
//!
//! An event goes to a listener first. What nobody takes, the tree answers: a direction moves
//! focus to the next target that way, by where the targets were last painted, and a container
//! that has none recoils. Before the first frame nothing has a place, and a step goes through
//! the targets in tree order.
//!
//! Everything acts on a press, never on a release: the focused node scrolls toward the middle,
//! so by its release a finger is over another one.
//!
//! While a modal node stands ([`super::Attr::Modal`]), what it lies over takes no input either.
//!
//! What leaves takes no input and hears nothing. A tree that leaves as a whole answers none.

use super::focus::score;
use super::motion::{along, stands, LEFT};
use super::places::{nearest, Id, Placed};
use super::tree::{id, Kind, Node, Scrolled, Surface, Tree};
use super::{Axis, Event, Fire, Follow, Touched};
use crate::anim::{SPRING_C, SPRING_K};
use crate::pointer::{Pointer, PointerKind};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use skia_safe::{Contains, Point, Rect};
use taffy::NodeId;

/// How many targets of a row a jump passes.
const JUMP: isize = 5;
/// A pointer this near to where it turned a wheel or dragged has not left that place, design units: a
/// hand on a wheel moves the mouse a little.
const STAYS: f64 = 12.0;
/// How many lines of a text ([`super::Attr::Lines`]) a step up or down passes.
const STEP_LINES: f32 = 3.0;

impl Tree {
    /// Takes a menu event. The pulse is what the tree did on its own; a listener that acted on
    /// a direction leaves none, as its owner knows better.
    pub(crate) fn menu(&mut self, ev: MenuEvent, fire: Fire) -> Option<MenuPulse> {
        if self.deaf() {
            return None;
        }
        self.reseat(fire);
        if self.listed().typed {
            match ev {
                MenuEvent::Confirm => self.typed(Event::Secondary, fire),
                MenuEvent::Back => self.typed(Event::Back, fire),
                _ => false,
            };
            return None;
        }
        match ev {
            MenuEvent::Move(dir) => {
                self.stepped(self.focus, along(dir).1);
                if self.offer(Event::Move(dir), fire) {
                    return None;
                }
                self.stepped(self.focus, 0);
                Some(self.travel(dir, None, fire))
            }
            MenuEvent::Confirm => match self.focus {
                Some(on) => {
                    self.activate(on, false, fire);
                    Some(MenuPulse::Confirm)
                }
                None => self.told(Event::Activate, fire),
            },
            MenuEvent::JumpBack => self.jump(-1, fire),
            MenuEvent::JumpForward => self.jump(1, fire),
            MenuEvent::Secondary => self.told(Event::Secondary, fire),
            MenuEvent::Tertiary => self.told(Event::Tertiary, fire),
            MenuEvent::Menu => self.told(Event::Menu, fire),
            MenuEvent::View => self.told(Event::View, fire),
            MenuEvent::PageBack => self.told(Event::Page(-1), fire),
            MenuEvent::PageForward => self.told(Event::Page(1), fire),
            MenuEvent::Back => self.told(Event::Back, fire),
            MenuEvent::Sector(at) => {
                let hears = self.find(self.root(), &|n| n.listens.contains(&"sector"));
                if let Some(on) = hears {
                    self.fire(on, Event::Sector(at), fire);
                }
                None
            }
        }
    }

    /// Takes the mouse or a tap. `true` when it moved focus or was for a node; `false` leaves
    /// it to what lies behind.
    pub(crate) fn pointer(&mut self, p: Pointer, fire: Fire) -> bool {
        self.point(p, fire).0
    }

    /// [`Self::pointer`], with the pulse of what the tree did on its own, as [`Self::menu`] has it: a
    /// press on a target is OK there, or a step to it where the press only aims, and a wheel is a
    /// step.
    pub(crate) fn point(&mut self, p: Pointer, fire: Fire) -> (bool, Option<MenuPulse>) {
        let nobody = (false, None);
        if self.deaf() {
            return nobody;
        }
        self.reseat(fire);
        let near = |(x, y): (f64, f64)| (p.x - x).hypot(p.y - y) < STAYS * f64::from(self.places.k);
        self.turned = match p.kind {
            PointerKind::Scroll { .. } => Some((p.x, p.y)),
            PointerKind::Move => self.turned.filter(|at| near(*at)),
            _ => None,
        };
        if self.touch(p, fire) {
            return (true, None);
        }
        let hit = self.places.hit(p.x as f32, p.y as f32);
        let on = (self.targets().iter().copied()).find(|t| Some(id(*t)) == hit);
        // A small target takes a press beside it too. A key does not: the next one is as near.
        let within = |t: &NodeId| self.places.rect(id(*t)).is_some_and(|r| p.hits(r));
        let on = on.filter(|t| !self.on_keys() || within(t));
        match (p.kind, on) {
            (PointerKind::Scroll { .. } | PointerKind::Move, _) if self.on_keys() => {
                let over = (self.modal()).is_some_and(|m| p.hits(self.on_screen(m)));
                (over, None)
            }
            (PointerKind::Scroll { up }, _) => {
                let turn = Event::Wheel(if up { -1 } else { 1 });
                let under = self.turns(p);
                let heard = self.climb(under, turn.clone(), fire) || self.offer(turn, fire);
                (true, (!heard).then(|| self.wheel(p, up, fire)))
            }
            // A pointer at rest sends a move every frame; only a new node takes focus, and none that a
            // wheel or a trackpad brought under it.
            (PointerKind::Move, Some(on)) if self.focus != Some(on) && self.turned.is_none() => {
                self.give(on, fire);
                (true, Some(MenuPulse::Move))
            }
            (PointerKind::Press, Some(on)) => {
                let current = match self.around(on) {
                    Some(scroll) => self.current(scroll),
                    None => self.focus,
                } == Some(on);
                let mut did = None;
                if self.focus != Some(on) {
                    self.give(on, fire);
                    did = Some(MenuPulse::Move);
                }
                // A tap on a row that still flies catches it.
                let flies =
                    |s: NodeId| matches!(&self.node(s).kind, Kind::Scroll(s) if s.scroll.thrown());
                let caught = self.around(on).is_some_and(flies);
                if current && !caught || !self.node(on).aims {
                    self.activate(on, true, fire);
                    did = Some(MenuPulse::Confirm);
                }
                (true, did)
            }
            (PointerKind::Press, None) => {
                let modal = self.modal();
                if let Some(modal) = modal.filter(|m| !p.hits(self.on_screen(*m))) {
                    self.fire(modal, Event::Back, fire);
                }
                (modal.is_some(), None)
            }
            _ => nobody,
        }
    }

    /// Offers `p` to the topmost node under it, and up from there, each in its own rectangle. The
    /// one that takes a press gets focus, and has the pointer until it is released.
    fn touch(&mut self, p: Pointer, fire: Fire) -> bool {
        use PointerKind::{Cancel, LongPress, Move, Press, Release};
        let ends = matches!(p.kind, Release | Cancel);
        if !ends && !matches!(p.kind, Move | Press | LongPress) {
            return false;
        }
        if let Some(on) = self
            .pressed
            .filter(|h| self.nodes.get_node_context(*h).is_some() && !self.leaves(*h))
        {
            self.pressed = Some(on).filter(|_| !ends);
            self.touches(on, p, fire);
            return true;
        }
        let mut at = self.surface(p).filter(|_| !ends);
        while let Some(node) = at.filter(|n| !self.touches(*n, p, fire)) {
            at = self.nodes.parent(node);
        }
        if p.kind == Press {
            self.pressed = at;
            let mut up = std::iter::successors(at, |n| self.nodes.parent(*n));
            let target = up.find(|n| self.targets().contains(n));
            if let Some(to) = target.filter(|t| self.focus != Some(*t)) {
                self.give(to, fire);
            }
        }
        at.is_some()
    }

    /// The topmost node drawn under `p` that listens for a pointer or takes focus.
    fn surface(&self, p: Pointer) -> Option<NodeId> {
        let on = |r: &Rect| p.hits(*r);
        let target = (self.places.placed.iter()).rposition(|t| t.focus.is_some() && on(&t.visible));
        let over = self.surfaces.iter().rfind(|s| on(&s.visible));
        match (over, target) {
            (Some(s), Some(t)) if t >= s.after => Some(NodeId::from(self.places.placed[t].id.0)),
            (Some(s), _) => Some(s.node),
            // No listener is under the pointer, so none is around the target either.
            (None, _) => None,
        }
    }

    /// Hands `p` to `node` as that one meets it. `true` when it listens and acted.
    fn touches(&self, node: NodeId, p: Pointer, fire: Fire) -> bool {
        let Some(s) = self.surfaces.iter().find(|s| s.node == node) else {
            return false;
        };
        let (rect, k) = (s.rect, f64::from(self.places.k));
        let size = self.node(node).drawn();
        // As far across the node as it is drawn, whatever its motion made of its size.
        let along = |at: f64, from: f32, drawn: f32, len: f32| {
            (at - f64::from(from)) / f64::from(drawn.max(1.0)) * f64::from(len) / k
        };
        let (x, y) = (
            along(p.x, rect.left, rect.width(), size.width()),
            along(p.y, rect.top, rect.height(), size.height()),
        );
        let under = |r: &Rect| r.contains(Point::new(x as f32, y as f32));
        let touched = Touched {
            kind: p.kind,
            x,
            y,
            width: f64::from(size.width()) / k,
            height: f64::from(size.height()) / k,
            part: s.parts.iter().rposition(under),
        };
        self.fire(node, Event::Pointer(touched), fire)
    }

    /// The topmost node drawn under `p` that listens for a wheel.
    fn turns(&self, p: Pointer) -> Option<NodeId> {
        let hears = |s: &&Surface| self.node(s.node).listens.contains(&"wheel");
        let mut over = self.surfaces.iter().filter(|s| p.hits(s.visible));
        over.rfind(hears).map(|s| s.node)
    }

    /// A wheel goes from node to node along the list that focus is in ([`Self::wheeled`]), and never out
    /// of it. With focus in none it brings focus to the list under it first, to the one that had it last
    /// there. It goes along a row instead where a jump does ([`Self::sideways`]). On a screen that says
    /// so ([`super::Attr::Wheel`]) it scrolls. The pulse is a step's, or that of the end.
    fn wheel(&mut self, p: Pointer, up: bool, fire: Fire) -> MenuPulse {
        if let Some(on) = self.find(self.root(), &|n| n.wheel.is_some()) {
            let notch = (self.node(on).wheel.unwrap_or(0.0) * self.places.k).round();
            let turned =
                |s: &NodeId| self.axis(*s) == Axis::Vertical && self.up(*s).any(|n| n == on);
            let turned = self.scrolls().iter().copied().find(turned);
            let (reduced, by) = (self.reduced, if up { -notch } else { notch });
            let turned = turned.and_then(|s| self.scrolled(s));
            let went = turned.is_some_and(|s| s.scroll.turn(by, reduced));
            self.steered |= went;
            return match went {
                true => MenuPulse::Move,
                false => MenuPulse::Boundary,
            };
        }
        let list = |tree: &Tree| tree.focus.and_then(|f| tree.wheeled(f));
        if list(self).is_none() {
            let under = (self.places).scroll_at(p.x as f32, p.y as f32, Axis::Vertical);
            let under = self.scrolls().iter().find(|s| Some(id(**s)) == under);
            if let Some(had) = under.and_then(|s| self.current(*s)) {
                self.give(had, fire);
            }
        }
        if self.sideways() {
            return self.skip(if up { -1 } else { 1 }, fire);
        }
        let dir = if up { MenuDir::Up } else { MenuDir::Down };
        self.travel(dir, list(self), fire)
    }

    /// The list `node` stands in: the innermost scroll around it that runs down.
    fn list_around(&self, node: NodeId) -> Option<NodeId> {
        let mut around = std::iter::successors(self.around(node), |s| self.around(*s));
        around.find(|s| self.axis(*s) == Axis::Vertical)
    }

    /// The lists around `node`, the innermost first.
    fn lists(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.list_around(node), |list| self.list_around(*list))
    }

    fn is_in(&self, node: NodeId, list: NodeId) -> bool {
        self.up(node).any(|n| n == list)
    }

    /// The list that a wheel goes along from `node`: the innermost around it, or the next one out while
    /// that has nothing to scroll.
    fn wheeled(&self, node: NodeId) -> Option<NodeId> {
        let whole =
            |s: NodeId| matches!(&self.node(s).kind, Kind::Scroll(s) if s.scroll.max == 0.0);
        let mut around = self.lists(node);
        let mut last = around.next()?;
        for next in around {
            if !whole(last) {
                break;
            }
            last = next;
        }
        Some(last)
    }

    /// A wheel and a jump go along the row that focus is in: a carousel, or one that hangs from it,
    /// or any other with nothing around it that runs down.
    fn sideways(&self) -> bool {
        let Some(row) = self.focus.and_then(|f| self.row(f)) else {
            return false;
        };
        let own = self.hangs_from(row).unwrap_or(row);
        let starts = matches!(&self.node(own).kind, Kind::Scroll(s) if s.to == Some(Follow::Start));
        starts || self.list_around(row).is_none()
    }

    /// Focus is on a key: it stands in a scroll that holds still ([`super::Attr::Still`]).
    fn on_keys(&self) -> bool {
        let around = self.focus.and_then(|f| self.around(f));
        around.is_some_and(|s| self.still(s))
    }

    fn still(&self, scroll: NodeId) -> bool {
        matches!(&self.node(scroll).kind, Kind::Scroll(s) if s.still)
    }

    pub(super) fn axis(&self, scroll: NodeId) -> Axis {
        match &self.node(scroll).kind {
            Kind::Scroll(s) => s.axis,
            _ => Axis::Vertical,
        }
    }

    /// A finger's drag: the scroll it started on along its axis follows it, and flies on at its
    /// lift. One that starts on a sideways row alone is taken and moves nothing: the shell makes wheel
    /// steps of a drag that is `false`, and those would walk focus along the row.
    pub(crate) fn pan(&mut self, p: Pointer, fire: Fire) -> bool {
        if self.deaf() {
            return false;
        }
        self.reseat(fire);
        self.turned = Some((p.x, p.y));
        if let PointerKind::PanStart { horizontal } = p.kind {
            self.dragging = self.draggable(p, horizontal);
            let row = (self.places).scroll_at(p.x as f32, p.y as f32, Axis::Horizontal);
            if self.dragging.is_none() && !horizontal && row.is_some() {
                return true;
            }
        }
        self.dragging = (self.dragging)
            .filter(|d| self.nodes.get_node_context(*d).is_some() && !self.leaves(*d));
        let taken = self.dragged(|s| match p.kind {
            PointerKind::PanStart { .. } => {
                s.scroll.pan(0.0);
                (s.follow, s.let_go) = (s.to == Some(Follow::Centre), false);
            }
            PointerKind::Pan { dx, dy } => s.scroll.pan(-s.along(dx, dy)),
            PointerKind::Fling { vx, vy } => {
                s.scroll.release(-s.along(vx, vy));
                // Past an end it is on its way back from now on: a layout would put it there.
                s.scroll.tick(0.0);
                s.let_go = true;
            }
            _ => {}
        });
        if matches!(p.kind, PointerKind::Fling { .. }) {
            self.dragging = None;
        }
        taken
    }

    /// What a drag that starts at `p` takes along: nothing where that scroll holds still. A scroll
    /// with nothing to scroll leaves it to the row it hangs from, or else to the next one around it
    /// that goes that way. A drag across no row is for the page that a finger leads in
    /// ([`super::Attr::Led`]).
    fn draggable(&mut self, p: Pointer, horizontal: bool) -> Option<NodeId> {
        let axis = match horizontal {
            true => Axis::Horizontal,
            false => Axis::Vertical,
        };
        self.listed();
        let under = |axis| {
            let under = (self.places).scroll_at(p.x as f32, p.y as f32, axis);
            (self.scrolls().iter().copied()).find(|s| Some(id(*s)) == under)
        };
        let on = under(axis);
        let whole =
            |s: NodeId| matches!(&self.node(s).kind, Kind::Scroll(s) if s.scroll.max == 0.0);
        let led = |s: &NodeId| matches!(&self.node(*s).kind, Kind::Scroll(s) if s.led);
        match on {
            Some(s) if self.still(s) => None,
            Some(s) => {
                let s = self.hangs_from(s).filter(|_| whole(s)).unwrap_or(s);
                let mut around = std::iter::successors(Some(s), |s| self.node(*s).scroll);
                Some(
                    around
                        .find(|s| self.axis(*s) == axis && !whole(*s))
                        .unwrap_or(s),
                )
            }
            None => under(Axis::Vertical).filter(led),
        }
    }

    /// Lands each carousel that a finger let go of: the card it lands on gets focus, and the row
    /// follows that. Where it is the row's current card already, focus stays where it is.
    pub(super) fn land(&mut self, fire: Fire) {
        for i in 0..self.listed().scrolls.len() {
            let scroll = self.listed().scrolls[i];
            let s = self.scrolled(scroll).expect("a scroll");
            if s.led || !std::mem::take(&mut s.let_go) || s.to != Some(Follow::Start) {
                continue;
            }
            let to = self.landing(scroll);
            self.scrolled(scroll).expect("a scroll").scroll.land();
            let Some(to) = to else {
                continue;
            };
            if self.current(scroll) != Some(to) {
                self.give(to, fire);
            }
            self.follow_again(to);
        }
    }

    /// Has focus catch up with each page that a finger led and that rests now ([`super::Attr::Led`]).
    pub(super) fn catch_up(&mut self, fire: Fire) {
        for i in 0..self.listed().scrolls.len() {
            let scroll = self.listed().scrolls[i];
            let s = self.scrolled(scroll).expect("a scroll");
            if s.led && s.let_go && !s.scroll.moving() {
                s.let_go = false;
                // A step since then has the page follow focus again.
                if !s.follow {
                    self.catch(scroll, fire);
                }
            }
        }
    }

    /// Focus goes to what `scroll` shows, if it stands in there out of view: to the first target that
    /// shows whole, or else to the first whose middle does. A row counts by its current one.
    fn catch(&mut self, scroll: NodeId, fire: Fire) {
        let view = self.on_screen(scroll);
        let shows = |t: NodeId| {
            let r = self.on_screen(t);
            let whole = view.top <= r.top && r.bottom <= view.bottom;
            let middle = (view.top..=view.bottom).contains(&r.center_y());
            (middle, whole)
        };
        let inside = |t: &NodeId| self.stop(*t, scroll).is_some();
        if !self.focus.is_some_and(|f| inside(&f) && !shows(f).0) {
            return;
        }
        let own = |t: NodeId| {
            let row = self.around(t).filter(|s| *s != scroll);
            row.and_then(|row| self.current(row)).unwrap_or(t)
        };
        let all = self.reach().iter().copied().filter(inside).map(own);
        let mut shown = all.filter(|t| shows(*t).0);
        let to = shown.clone().find(|t| shows(*t).1).or_else(|| shown.next());
        if let Some(to) = to {
            self.give(to, fire);
        }
    }

    /// The target of `scroll` nearest to where it would come to rest on its own: its spring
    /// takes a speed over [`SPRING_C`] / [`SPRING_K`] seconds and never adds to it. A flick goes to
    /// one ahead, however short its way. Of those that an end keeps at one place it is the
    /// current one, or else the first.
    fn landing(&self, scroll: NodeId) -> Option<NodeId> {
        let Kind::Scroll(s) = &self.node(scroll).kind else {
            return None;
        };
        let (from, max) = (s.scroll.offset, s.scroll.max);
        let by = s.scroll.speed() * (SPRING_C / SPRING_K) as f32;
        let end = (from + by).clamp(0.0, max);
        let held = || (self.targets().iter().copied()).filter(|t| self.around(*t) == Some(scroll));
        let stop = |t| {
            self.beside(Some(t), scroll, Follow::Start, s.axis)
                .clamp(0.0, max)
        };
        let pitch = self.pitch(scroll, s.current.map_or(0, |c| c.1));
        let flick = f64::from(by.abs()) > LEFT * pitch;
        let ahead = |t: &NodeId| flick && (stop(*t) - from) * by > 0.0;
        let nearest = |a: &NodeId, b: &NodeId| {
            let off = |t: &NodeId| (stop(*t) - end).abs();
            let other = |t: &NodeId| s.current.map(|c| c.0) != Some(*t);
            (off(a).total_cmp(&off(b))).then(other(a).cmp(&other(b)))
        };
        (held().filter(ahead).min_by(nearest)).or_else(|| held().min_by(nearest))
    }

    fn dragged(&mut self, act: impl FnOnce(&mut Scrolled)) -> bool {
        let taken = (self.dragging.and_then(|s| self.scrolled(s)).map(act)).is_some();
        self.steered |= taken;
        taken
    }

    /// Takes focus to the target called `id`, from wherever it is. One that a modal node lies over
    /// gets it once that is gone, and its scroll goes there now. `false` when there is none.
    pub(crate) fn focus_on(&mut self, id: &str, fire: Fire) -> bool {
        if self.deaf() {
            return false;
        }
        self.listed();
        let called = |t: &NodeId| self.node(*t).id.as_deref() == Some(id);
        let Some(to) = self.targets().iter().copied().find(called) else {
            return false;
        };
        if self.reach().contains(&to) {
            self.give(to, fire);
        } else {
            // A modal node that just came first notes where focus was.
            self.reseat(fire);
            self.behind.push(to);
        }
        self.follow_again(to);
        true
    }

    /// The target of those called `ids` that the last frame showed nearest across to what has focus,
    /// the first of two that are as near. `None` where it showed none of them, or not what has focus.
    pub(crate) fn across(&self, ids: &[String]) -> Option<String> {
        let shown = self.places.placed.iter().filter(|p| p.focus.is_some());
        let shown = shown.filter(|p| !p.visible.is_empty());
        let from = self.focus.map(id);
        let from = shown.clone().find(|p| Some(p.id) == from)?.rect.center_x();
        let called = |p: &Placed| {
            let n = self.nodes.get_node_context(NodeId::from(p.id.0))?;
            let name = n.id.as_ref().filter(|n| ids.contains(n))?;
            Some(((p.rect.center_x() - from).abs(), name))
        };
        // Every side stands on a whole pixel, so two middles as far off each differ by up to 2.
        let near = shown.filter_map(called);
        let near = near.reduce(|a, b| if b.0 < a.0 - 2.0 { b } else { a });
        near.map(|(_, name)| name.clone())
    }

    /// What the targets are called of which the last frame showed any part.
    pub(crate) fn shows(&self) -> impl Iterator<Item = &str> {
        let shown = self.places.placed.iter().filter(|p| p.focus.is_some());
        let shown = shown.filter(|p| !p.visible.is_empty());
        shown.filter_map(|p| {
            self.nodes
                .get_node_context(NodeId::from(p.id.0))?
                .id
                .as_deref()
        })
    }

    /// Where the last frame drew the target called `id`, all of it, if any part showed.
    pub(crate) fn drawn(&self, id: &str) -> Option<Rect> {
        let shown = self.places.placed.iter().filter(|p| p.focus.is_some());
        let mut shown = shown.filter(|p| !p.visible.is_empty());
        let named = |p: &Placed| {
            let n = self.nodes.get_node_context(NodeId::from(p.id.0));
            n.is_some_and(|n| n.id.as_deref() == Some(id))
        };
        shown.find(|p| named(p)).map(|p| p.rect)
    }

    /// How far down the scroll called `id` is, px. `None` where there is none.
    #[cfg(test)]
    pub(crate) fn offset(&self, id: &str) -> Option<f32> {
        let scroll = self.find(self.root(), &|n| n.id.as_deref() == Some(id))?;
        match &self.node(scroll).kind {
            Kind::Scroll(s) => Some(s.offset().1),
            _ => None,
        }
    }

    /// What has focus recoils from a move `dir` that its owner refused, and shows again if a finger
    /// had scrolled it away.
    pub(crate) fn refuse(&mut self, dir: MenuDir) {
        if let Some(on) = self.focus {
            self.follow_again(on);
            self.kick(on, dir);
        }
    }

    /// Tells `node` that focus left it, if it still stands.
    fn blur(&self, node: Option<NodeId>, fire: Fire) {
        if let Some(node) = node.filter(|n| self.nodes.get_node_context(*n).is_some()) {
            self.fire(node, Event::Blur, fire);
        }
    }

    /// OK went down on what has focus, or acts on it: it dips, and [`super::Look::pressed`] tells its
    /// painter.
    pub(crate) fn press(&mut self) {
        self.flash = 1.0;
        self.plate.press();
    }

    /// In how many places focus can rest.
    pub(crate) fn stops(&self) -> usize {
        self.targets().len()
    }

    /// What the node that has focus is called.
    pub(crate) fn on(&self) -> Option<&str> {
        self.nodes.get_node_context(self.focus?)?.id.as_deref()
    }

    /// What a screen reader says for what has focus. While the platform's keyboard types, the
    /// platform says what is typed.
    pub(crate) fn spoken(&self) -> Option<&str> {
        let on = self.nodes.get_node_context(self.shows_focus()?)?;
        on.label.as_deref()
    }

    /// Where the `i`th focus target was drawn last frame.
    #[cfg(test)]
    pub(crate) fn target_rect(&self, i: usize) -> Option<Rect> {
        self.places.rect(id(*self.targets().get(i)?))
    }

    /// Focus rests on a target that stands, where there is one: one that just came and asks for it
    /// ([`super::Attr::Autofocus`]), else the first. Once the focused one is gone it is the one that
    /// had focus before a modal node came, the one that took its place in its scroll
    /// ([`Self::heir`]), or else the nearest to where it was. A new one hears of it, and so does one
    /// that lost it and still stands.
    pub(crate) fn reseat(&mut self, fire: Fire) {
        self.seat(true, fire);
    }

    /// As [`Self::reseat`], once an input is dealt with and before the frame that shows what came of
    /// it. Where the nearest target gets focus and some target has yet to get its place, that frame
    /// chooses. `true` when focus moved.
    pub(crate) fn reseat_early(&mut self, fire: Fire) -> bool {
        let was = self.focus;
        self.seat(false, fire);
        self.focus != was
    }

    /// With `now` it waits for no frame. A tree that leaves keeps what has focus for when it comes back,
    /// and lets go of a node that was removed.
    fn seat(&mut self, now: bool, fire: Fire) {
        if self.deaf() {
            let stands = |f: &NodeId| self.nodes.get_node_context(*f).is_some();
            let on = self.focus.filter(stands);
            self.focus = on;
            return;
        }
        let focus = self.focus;
        self.listed();
        let covered = |f: &NodeId| self.targets().contains(f) && !self.reach().contains(f);
        // A screen that opens under a modal node opens on its first target once that is gone.
        let first = self.targets().first().copied();
        let opens = first.filter(|_| focus.is_none() && self.behind.is_empty());
        let was = focus.or(opens).filter(covered);
        self.behind.extend(was);
        let reach = self.reach();
        let back = self.behind.iter().rposition(|n| reach.contains(n));
        let back = back.map(|i| self.behind.split_off(i)[0]);
        if self.modal().is_none() {
            self.behind.clear();
        }
        let comes = self.comes.take();
        if let Some(to) = comes.filter(|c| self.reach().contains(c)) {
            self.give(to, fire);
            self.follow_again(to);
            return;
        }
        let targets = self.reach();
        if focus.is_some_and(|f| targets.contains(&f)) {
            return;
        }
        if let Some(to) = back {
            self.give(to, fire);
            self.follow_again(to);
            return;
        }
        let placed = |t: &NodeId| self.node(*t).born.is_some();
        let stale = self.closes_up || !targets.iter().all(placed);
        if !now && self.heir.is_none() && stale {
            return;
        }
        let first = targets.first().copied();
        let near = self
            .vacated
            .or(self.plate.rect().map(|p| p.0))
            .and_then(|was| {
                let places = self.reach().iter().map(|t| (id(*t), self.comes_to(*t)));
                nearest(was, places.filter(|(_, r)| !r.is_empty()))
            });
        let left = self.focus.take();
        self.blur(left, fire);
        let near = near.map(|i| NodeId::from(i.0));
        if let Some(to) = self.heir.take().or(near).or(first) {
            self.give(to, fire);
        }
    }

    /// One step `dir` from the focused target, or a recoil when there is nothing that way in `list`,
    /// or anywhere. A step brings the scrolls around the target with it, a refused one too: they
    /// follow focus again after a drag.
    fn travel(&mut self, dir: MenuDir, list: Option<NodeId>, fire: Fire) -> MenuPulse {
        let Some(from) = self.focus else {
            return self.read_on(dir);
        };
        let to = match self.places.rect(id(from)) {
            Some(_) => (self.step_in_list(from, dir))
                .or_else(|| self.places.step(id(from), dir))
                .map(|i| NodeId::from(i.0))
                .filter(|to| self.keeps(from, *to, dir)),
            None => self.next(from, dir),
        };
        let to = to.or_else(|| self.past_row(from, dir));
        let to = to.map(|to| self.row_between(from, to, dir).unwrap_or(to));
        let to = match self.list_around(from) {
            Some(own) if along(dir).0 == Axis::Vertical && self.strays(from, own) => to
                .filter(|to| self.list_around(*to) == Some(own))
                .or_else(|| {
                    let to = self.beyond(from, own, dir)?;
                    Some(NodeId::from(self.places.lands(id(from), id(to), dir).0))
                }),
            _ => to,
        };
        let to = to.filter(|to| list.is_none() || self.wheeled(*to) == list);
        self.follow_again(from);
        match to {
            Some(to) => {
                self.give(to, fire);
                self.follow_again(to);
                MenuPulse::Move
            }
            None => {
                self.kick(from, dir);
                MenuPulse::Boundary
            }
        }
    }

    /// Where a step up or down goes in the innermost list around `from` that has a target that way. The
    /// rows of a list run on behind what stands over it, so that can be drawn nearer than the next row.
    fn step_in_list(&self, from: NodeId, dir: MenuDir) -> Option<Id> {
        let mut lists = (self.lists(from)).take_while(|_| along(dir).0 == Axis::Vertical);
        lists.find_map(|list| {
            let held = |to: Id| self.is_in(NodeId::from(to.0), list);
            self.places.step_among(id(from), dir, held)
        })
    }

    /// `node` stands outside of `list`, which has yet to follow focus there. Its place is good for a
    /// step in the list, and says nothing of what is over and under that.
    fn strays(&self, node: NodeId, list: NodeId) -> bool {
        let (r, view) = (self.on_screen(node), self.on_screen(list));
        !(view.top..=view.bottom).contains(&r.center_y())
    }

    /// The first target over `list`, or under it, in tree order from `from`, which is in it.
    fn beyond(&self, from: NodeId, list: NodeId, dir: MenuDir) -> Option<NodeId> {
        let targets = self.reach();
        let i = targets.iter().position(|t| *t == from)?;
        let out = |t: &NodeId| self.list_around(*t) != Some(list);
        match along(dir).1 < 0 {
            true => targets[..i].iter().rev().copied().find(out),
            false => targets[i + 1..].iter().copied().find(out),
        }
    }

    /// Scrolls the first text an input reaches ([`super::Attr::Lines`]) by a step or by what shows of
    /// it. It sets out for the new place as fast as it goes already.
    fn read_on(&mut self, dir: MenuDir) -> MenuPulse {
        let (reduced, k, (axis, way)) = (self.reduced, self.places.k, along(dir));
        let modal = self.modal();
        let up = |n: NodeId| std::iter::successors(Some(n), |n| self.nodes.parent(*n));
        let reached = |n: NodeId| modal.is_none_or(|m| up(n).any(|n| n == m));
        let text = |n: &NodeId| {
            matches!(&self.node(*n).kind, Kind::Scroll(s) if s.lines.is_some()) && reached(*n)
        };
        let text = self.scrolls().iter().copied().find(text);
        let trays: f32 = text.map_or(0.0, |n| self.leads(n).iter().sum());
        let Some(s) = text.and_then(|n| self.scrolled(n)) else {
            return MenuPulse::Boundary;
        };
        let line = s.lines.unwrap_or(0.0) * k;
        let by = match axis {
            Axis::Vertical => STEP_LINES * line,
            // What shows between the trays, so that no line goes from the one to the other unread.
            Axis::Horizontal => (s.scroll.view - trays - line).max(line),
        };
        match s.scroll.turn(way as f32 * by, reduced) {
            true => MenuPulse::Move,
            false => MenuPulse::Boundary,
        }
    }

    /// A jump forward, or back with a negative `by`: a listener takes it, or else focus passes
    /// [`JUMP`] targets of its row. Outside a row the tree does nothing with it.
    fn jump(&mut self, by: isize, fire: Fire) -> Option<MenuPulse> {
        let taken = self.offer(Event::Jump(by), fire);
        (!taken && self.sideways()).then(|| self.skip(by * JUMP, fire))
    }

    /// Goes `by` targets along the focused one's row, as far as the row has them. From a row that
    /// hangs from another it goes along that one, and at its end back to it.
    fn skip(&mut self, by: isize, fire: Fire) -> MenuPulse {
        let own = |f| {
            let row = self.row(f)?;
            let Some(row) = self.hangs_from(row) else {
                return Some((row, f));
            };
            Some((row, self.current(row)?))
        };
        let Some((row, from)) = self.focus.and_then(own) else {
            return MenuPulse::Boundary;
        };
        let held = || (self.targets().iter().copied()).filter(|t| self.around(*t) == Some(row));
        let at = held().position(|t| t == from).unwrap_or(0);
        let to = held().take(at.saturating_add_signed(by) + 1).last();
        self.follow_again(from);
        match to.filter(|to| *to != from) {
            Some(to) => {
                self.give(to, fire);
                self.follow_again(to);
                MenuPulse::Move
            }
            None => {
                if self.focus != Some(from) {
                    self.give(from, fire);
                }
                let dir = if by < 0 {
                    MenuDir::Left
                } else {
                    MenuDir::Right
                };
                self.kick(from, dir);
                MenuPulse::Boundary
            }
        }
    }

    /// The target `dir` of `from` in tree order. Left and right step along a sideways scroll and
    /// along a line, up and down leave the scroll, and elsewhere up and down step.
    fn next(&self, from: NodeId, dir: MenuDir) -> Option<NodeId> {
        let (axis, step) = along(dir);
        if axis == Axis::Horizontal && self.row(from).or(self.line(from)).is_none() {
            return None;
        }
        let fits = |t: &NodeId| self.keeps(from, *t, dir);
        let targets = self.reach();
        let i = targets.iter().position(|t| *t == from)?;
        match step < 0 {
            true => targets[..i].iter().rev().copied().find(fits),
            false => targets[i + 1..].iter().copied().find(fits),
        }
    }

    /// Where a step `dir` goes from the last target of the sideways scroll around `from`: to the
    /// nearest one that stands beside the scroll in what holds that. What only lies over or under the
    /// scroll does not count.
    fn past_row(&self, from: NodeId, dir: MenuDir) -> Option<NodeId> {
        let row = self.row(from)?;
        let (holds, view) = (self.nodes.parent(row)?, self.on_screen(row));
        if along(dir).0 != Axis::Horizontal || self.line(from) != self.line(row) {
            return None;
        }
        let beside = |n: &NodeId| {
            let mut up = self.up(*n).take_while(|n| *n != row);
            let (_, gap, off) = score(view, self.on_screen(*n), dir).filter(|s| s.0 == 0)?;
            up.any(|n| n == holds).then_some(((gap, off), *n))
        };
        let all = self.reach().iter().filter_map(beside);
        let near = |a: &(f32, f32), b: &(f32, f32)| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1));
        let (_, to) = all.min_by(|a, b| near(&a.0, &b.0))?;
        Some(NodeId::from(self.places.lands(id(from), id(to), dir).0))
    }

    /// Where a step up or down from `from` to `to` stops on its way: in the first sideways scroll that it
    /// would pass over, at the nearest target. A scroll is as wide as its room, so one that holds little
    /// is also met where it is empty. Between two rows of a list is only what the list holds.
    fn row_between(&self, from: NodeId, to: NodeId, dir: MenuDir) -> Option<NodeId> {
        let list = self.lists(from).find(|list| self.is_in(to, *list));
        let (at, end) = (self.on_screen(from), self.on_screen(to));
        let (over, under) = match dir {
            MenuDir::Up => (end, at),
            MenuDir::Down => (at, end),
            MenuDir::Left | MenuDir::Right => return None,
        };
        let on_way = |n: &NodeId| {
            let view = self.on_screen(self.row(*n)?);
            let meets = view.left < at.right && at.left < view.right;
            let between = over.bottom <= view.top && view.bottom <= under.top;
            let (_, gap, _) = score(at, view, dir).filter(|_| meets && between)?;
            let off = (self.on_screen(*n).center_x() - at.center_x()).abs();
            Some(((gap, off), *n))
        };
        let held = |n: &&NodeId| list.is_none_or(|list| self.is_in(**n, list));
        let all = self.reach().iter().filter(held).filter_map(on_way);
        let near = |a: &(f32, f32), b: &(f32, f32)| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1));
        let (_, to) = all.min_by(|a, b| near(&a.0, &b.0))?;
        Some(NodeId::from(self.places.lands(id(from), id(to), dir).0))
    }

    /// Whether a step `dir` may go from `from` to `to`: left and right stay in a sideways scroll, but
    /// for [`Self::past_row`], and in a line ([`super::Attr::Line`]). Up and down leave the scroll, but
    /// down not for what stands beside a list.
    fn keeps(&self, from: NodeId, to: NodeId, dir: MenuDir) -> bool {
        let sideways = along(dir).0 == Axis::Horizontal;
        if sideways && self.line(from).is_some_and(|l| self.line(to) != Some(l)) {
            return false;
        }
        if dir == MenuDir::Down && self.beside_list(from, to) {
            return false;
        }
        let stays = self.around(to) == self.around(from);
        self.row(from).is_none() || stays == sideways
    }

    /// `to` stands beside a list that `from` is in: at the height of that, and to the side of `from`.
    fn beside_list(&self, from: NodeId, to: NodeId) -> bool {
        let (at, on) = (self.on_screen(from), self.on_screen(to));
        if on.left < at.right && at.left < on.right {
            return false;
        }
        self.lists(from).any(|list| {
            let view = self.on_screen(list);
            (view.top..view.bottom).contains(&on.center_y()) && !self.is_in(to, list)
        })
    }

    /// The line `node` stands in.
    fn line(&self, node: NodeId) -> Option<NodeId> {
        self.up(node).find(|n| self.node(*n).line)
    }

    /// The sideways scroll `node` stands in.
    fn row(&self, node: NodeId) -> Option<NodeId> {
        self.around(node)
            .filter(|s| self.axis(*s) == Axis::Horizontal)
    }

    /// The row that the sideways scroll `row` hangs from ([`super::Attr::Hangs`]).
    pub(super) fn hangs_from(&self, row: NodeId) -> Option<NodeId> {
        let hangs = |n: NodeId| matches!(&self.node(n).kind, Kind::Scroll(s) if s.hangs);
        let before = self.scrolls().iter().copied().take_while(|s| *s != row);
        let own = |s: &NodeId| !hangs(*s) && self.axis(*s) == Axis::Horizontal;
        hangs(row).then(|| before.filter(own).last())?
    }

    /// The scroll `node` stands in, laid out or not.
    pub(super) fn around(&self, node: NodeId) -> Option<NodeId> {
        let mut up = std::iter::successors(self.nodes.parent(node), |n| self.nodes.parent(*n));
        up.find(|n| matches!(self.node(*n).kind, Kind::Scroll(_)))
    }

    /// Has the scrolls around `node` follow focus again.
    fn follow_again(&mut self, node: NodeId) {
        let mut around = self.node(node).scroll;
        while let Some(scroll) = around {
            around = self.node(scroll).scroll;
            if let Some(s) = self.scrolled(scroll) {
                let parked = !std::mem::replace(&mut s.follow, true);
                s.scroll.resume();
                self.steered |= parked;
            }
        }
    }

    pub(super) fn scrolled(&mut self, node: NodeId) -> Option<&mut Scrolled> {
        match &mut self.nodes.get_node_context_mut(node)?.kind {
            Kind::Scroll(s) => Some(s),
            _ => None,
        }
    }

    fn give(&mut self, to: NodeId, fire: Fire) {
        (self.heir, self.comes) = (None, None);
        self.closes_up = false;
        self.vacated = None;
        let was = self.focus.replace(to).filter(|was| *was != to);
        self.blur(was, fire);
        self.make_current(to);
        // Now and not with the next frame: a second step can come before it.
        let on = self.focus.map(id);
        self.places.remember(on);
        self.fire(to, Event::Focus, fire);
    }

    /// `node` has focus now, or comes as if it had had it last, so its scroll goes by it.
    pub(super) fn make_current(&mut self, node: NodeId) {
        let Some(scroll) = self.around(node) else {
            return;
        };
        let mut held = (self.targets().iter()).filter(|t| self.around(**t) == Some(scroll));
        let at = held.position(|t| *t == node).unwrap_or(0);
        let s = self.scrolled(scroll).expect("a scroll");
        s.rested &= s.current.is_some_and(|c| c.0 == node);
        s.current = Some((node, at));
    }

    /// The target of `scroll` that has focus, or had it last.
    pub(super) fn current(&self, scroll: NodeId) -> Option<NodeId> {
        match &self.node(scroll).kind {
            Kind::Scroll(s) => s.current.map(|c| c.0),
            _ => None,
        }
    }

    /// OK on a node, or a pointer's press, which a node may tell from it ([`Event::Press`]).
    fn activate(&mut self, on: NodeId, pressed: bool, fire: Fire) {
        self.press();
        self.stepped(Some(on), 1);
        if !(pressed && self.fire(on, Event::Press, fire)) {
            self.fire(on, Event::Activate, fire);
        }
    }

    /// `on` takes a step this `way`: a change of its setting before the next frame comes of it
    /// ([`super::Attr::Value`]).
    fn stepped(&mut self, on: Option<NodeId>, way: i32) {
        let n = on.and_then(|on| self.nodes.get_node_context_mut(on));
        let motion = n.and_then(|n| n.motion.as_mut());
        if let Some(setting) = motion.and_then(|m| m.setting.as_mut()) {
            setting.stepped = way;
        }
    }

    /// Offers `ev`, whose pulse is the listener's to give.
    fn told(&self, ev: Event, fire: Fire) -> Option<MenuPulse> {
        self.offer(ev, fire);
        None
    }

    /// Offers `ev` to each listener from the focused node up, until one acts on it. With no
    /// focus the first that listens is asked, as a view with nothing to focus still takes Back.
    fn offer(&self, ev: Event, fire: Fire) -> bool {
        let hears = |n: &Node| n.listens.contains(&ev.name());
        let all = self.modal().unwrap_or(self.root());
        let at = (self.focus).or_else(|| self.find(all, &hears));
        self.climb(at, ev, fire)
    }

    /// Offers `ev` to each listener from `at` up, until one acts on it. It goes no further up than
    /// to a modal node.
    pub(super) fn climb(&self, mut at: Option<NodeId>, ev: Event, fire: Fire) -> bool {
        while let Some(node) = at {
            if self.fire(node, ev.clone(), fire) {
                return true;
            }
            at = (self.nodes.parent(node)).filter(|_| !self.node(node).modal);
        }
        false
    }

    pub(super) fn fire(&self, node: NodeId, ev: Event, fire: Fire) -> bool {
        let n = self.node(node);
        n.listens.contains(&ev.name()) && !self.leaves(node) && fire(n.name, ev)
    }

    /// Where `node`, drawn `on` screen now, is at the place the last layout gave it
    /// ([`super::Attr::MovesChildren`]), px.
    pub(super) fn laid_out(&self, node: NodeId, on: Rect) -> Rect {
        let grown = self.node(node).moved.grown;
        let left = |n| self.node(n).sides_left().map(|s| s.pos as f32);
        let by = self.up(node).map(left);
        let by = by.fold((0.0, 0.0), |by, s| (by.0 - s[0], by.1 - s[1]));
        let size = (on.width() - grown.0, on.height() - grown.1);
        Rect::from_xywh(on.left + by.0, on.top + by.1, size.0, size.1)
    }

    /// Where `node` is on screen once it is at the place the last layout gave it, and the scroll around
    /// it back on its content, px. A scroll that got shorter still stands past its end when focus looks
    /// for its next node.
    fn comes_to(&self, node: NodeId) -> Rect {
        let on = self.laid_out(node, self.on_screen(node));
        let Some(Kind::Scroll(s)) = self.around(node).map(|s| &self.node(s).kind) else {
            return on;
        };
        let past = s.scroll.offset - s.scroll.offset.clamp(0.0, s.scroll.max);
        on.with_offset(match s.axis {
            Axis::Vertical => (0.0, past),
            Axis::Horizontal => (past, 0.0),
        })
    }

    /// Where the node called `id` stands, a target or not.
    pub(crate) fn stands(&self, id: &str) -> Option<Rect> {
        let on = self.find(self.root(), &|n| n.id.as_deref() == Some(id))?;
        Some(self.on_screen(on))
    }

    /// Where the last frame had `node`, or would have had one it did not draw, px.
    pub(super) fn on_screen(&self, node: NodeId) -> Rect {
        stands(&self.nodes, node, None).0.with_offset(self.origin)
    }
}
