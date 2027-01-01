//! One frame: the motion steps, the nodes are laid out if they have to be, and the tree is
//! walked once from its root, drawing.
//!
//! A scroll keeps the focused node where its [`Follow`] says. One that runs down draws its
//! children through soft edges, or on a dark card under trays. The focus plate goes under
//! everything in the focused node's scroll, so it covers no neighbour. It travels from node to
//! node; the node it is on or on its way to takes it along. What lies wholly outside its scroll is
//! not drawn.
//!
//! What stands over the shell's trays ([`super::Attr::Over`]) is walked apart, once the shell has
//! drawn those over the rest.

use super::flight::{landed, lent, Flight};
use super::motion::{laid_out, stands, Former, Recoil};
use super::places::{GroupBox, Placed};
use super::scope::{FadesAs, Mounted, ScopeKey};
use super::tree::{id, Carried, Follow, Kind, Node, Page, Scope, Scrolled, Seen, Surface, Tree};
use super::{Axis, Fire, Group, Id, Look, Painted, Plate, PLATE_OUTSET, PLATE_SHADOW_REACH};
use crate::anim::{approach, Spring, BUMP_C, BUMP_K, TRAY_C, TRAY_K};
use crate::theme::{fade, layer_flags, save_layer_alpha, Fonts, Frame, HAIRLINE};
use crate::widgets::{
    end_trays, fade_above, rest, soft_across, soft_inside, soft_scroll, soft_scroll_by, whip,
    PLATE_AIR,
};
use skia_safe::canvas::SaveLayerRec;
use skia_safe::{BlendMode, Canvas, IRect, Matrix, RRect, Rect, RoundOut};
use std::ops::Range;
use taffy::{NodeId, TaffyTree, TraversePartialTree};

/// How much of the tree's width a sideways scroll draws past the tree's own side. A push shows a
/// screen at 0.96 of its size, and with it what lies past its sides.
const BESIDE: f32 = 0.1;

impl Tree {
    /// Whether [`Self::frame`] may draw something else than its last one did. `false` is certain,
    /// and asking lays nothing out. Of `ui` its margin and its [`Frame::finish`] count, and not the
    /// text that an input method composes.
    // The console draws every frame. The stream's chrome draws only on a change.
    pub(crate) fn needs_frame(&self, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64) -> bool {
        let room = super::tree::Room::new(ui, fonts, (rect.width(), rect.height()), k);
        let moved = self.origin != self.corner(rect);
        self.restless() || self.due(&room) || moved || self.finish != Some(ui.finish())
    }

    /// [`Self::needs_frame`] for an owner that always draws in one place: an edit or an input waits
    /// for a frame, or something moves by itself.
    pub(crate) fn restless(&self) -> bool {
        self.work.edits > 0 || self.steered || self.animating()
    }

    /// What the last frame drew on, in paint order: a rectangle each for a painter, a line of
    /// words and the focus plate with its shadow, and one for a list that can scroll, whose soft
    /// edges draw anywhere in it. A painter counts with its node's rectangle, whether it draws on
    /// less of it or past it.
    ///
    /// In pixels from the corner of the surface, as the presenter blends them, and not from the
    /// corner of the part of it the tree fills.
    pub(crate) fn painted(&self) -> &[IRect] {
        &self.painted
    }

    /// Each painter and line of words as the last frame had it: its node, what the owner calls the
    /// node or the one around it, where it is on screen, and its opacity.
    #[cfg(test)]
    pub(crate) fn stand(&self) -> Vec<(u64, String, Rect, f32)> {
        let up = |n: NodeId| std::iter::successors(Some(n), |n| self.nodes.parent(*n));
        let mut all = Vec::new();
        let mut left = vec![self.root()];
        while let Some(n) = left.pop() {
            let held = (0..self.nodes.child_count(n)).map(|i| self.child(n, i));
            left.extend(held.filter(|n| !self.node(*n).gone()));
            if matches!(self.node(n).kind, Kind::Paint(_) | Kind::Str(..)) {
                let called = up(n)
                    .find_map(|n| self.node(n).id.clone())
                    .unwrap_or_default();
                let opacity = up(n).map(|n| self.node(n).moved.opacity).product();
                all.push((n.into(), called, self.on_screen(n), opacity));
            }
        }
        all
    }

    /// Draws the tree in `rect`, `dt` seconds after the last frame: [`Self::aim`], then
    /// [`Self::draw`], for a tree whose owner edits nothing in between.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn frame(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        k: f64,
        dt: f64,
        fire: Fire,
    ) {
        self.aim(ui, fonts, rect, k, dt, fire);
        self.draw(canvas, ui, fonts, k, dt, fire);
    }

    /// The first half of a frame. The clock goes on, what an edit changed is laid out, and focus and
    /// each scroll go where this frame has them. `ui`'s Reduce Motion holds for all of the frame.
    /// `fire` hears where focus lands when it has no target to rest on, and what a window then shows.
    /// After an edit that comes of it, call this again, with no time gone by, before [`Self::draw`].
    pub(crate) fn aim(
        &mut self,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        k: f64,
        dt: f64,
        fire: Fire,
    ) {
        self.age += dt;
        (self.reduced, self.trays) = (ui.reduce_motion, ui.trays.get());
        self.origin = self.corner(rect);
        self.layout(ui, fonts, (rect.width(), rect.height()), k);
        self.reseat(fire);
        // A plate that fades out has no focus to keep it on its row, and goes along with that.
        let off = std::mem::take(&mut self.plate_off);
        if (self.shows_focus()).is_none_or(|on| self.node(on).bare) {
            self.plate.carry([0.0, f64::from(-off)]);
        }
        self.land(fire);
        // A carousel hears of a step before it moves, so that it starts in the step's own frame,
        // with the lift of the card. A list starts in the next.
        self.follow(k, true);
        for i in 0..self.listed().scrolls.len() {
            self.glide(self.scrolls()[i], dt);
        }
        for i in 0..self.coasting().len() {
            self.glide(self.coasting()[i], dt);
        }
        self.catch_up(fire);
        self.follow(k, false);
        self.ask(fire);
    }

    /// Steps `scroll` by `dt` seconds, and says so where a finger took it past an end
    /// ([`Tree::take_past_end`]).
    fn glide(&mut self, scroll: NodeId, dt: f64) {
        let reduced = self.reduced;
        let s = self.scrolled(scroll).expect("a scroll");
        let mut out = s.scroll.pulled_out();
        s.scroll.tick(dt as f32);
        if reduced {
            out |= s.scroll.pulled_out();
            s.scroll.stop_at_ends();
        }
        s.scroll.clamp();
        for side in [&mut s.start, &mut s.end] {
            side.step(0.0, TRAY_K, TRAY_C, dt);
            side.settle(0.0, 0.25, 4.0);
        }
        if !s.scroll.moving() && !s.scroll.following() {
            // A fling stops anywhere, and a finger lets go anywhere.
            s.scroll.offset = s.scroll.offset.round();
        }
        self.past_end |= out;
    }

    /// Whether a frame since the last call showed a scroll of any scope past the end that a finger
    /// took it to.
    pub(crate) fn take_past_end(&mut self) -> bool {
        std::mem::take(&mut self.past_end)
    }

    /// The second half of a frame: steps what moves by `dt` seconds and paints it all as
    /// [`Self::aim`] left it. `fire` hears what has come to rest.
    #[cfg(test)]
    pub(crate) fn draw(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        k: f64,
        dt: f64,
        fire: Fire,
    ) {
        self.advance(k, dt);
        self.paint(canvas, ui, fonts, k, dt);
        self.rested(ui, fire);
    }

    /// The first part of [`Self::draw`]: steps what moves in this scope by `dt` seconds. Each scope
    /// that this frame shows has to have this before the one around it is painted.
    pub(crate) fn advance(&mut self, k: f64, dt: f64) {
        self.drawn_at = self.age;
        self.arrive();
        self.step(dt);
        self.run(k, dt, self.fresh);
        self.hang();
        self.lift();
    }

    /// The last part of [`Self::draw`], once this scope has been painted: `fire` hears what has come
    /// to rest in it.
    pub(crate) fn rested(&mut self, ui: &Frame, fire: Fire) {
        self.rest_current(fire);
        self.finish = Some(ui.finish());
        (self.fresh, self.steered) = (false, false);
        self.done = std::mem::take(&mut self.work);
    }

    /// Draws what stands over the shell's trays ([`super::Attr::Over`]), which [`Self::draw`] left
    /// out of the same frame, as a mount of it in another scope does ([`Mounted::Over`]).
    #[cfg(test)]
    pub(crate) fn draw_over(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        k: f64,
        dt: f64,
    ) {
        self.walk(canvas, ui, fonts, k, dt, true);
    }

    /// Where a frame in `rect` puts the root's corner.
    fn corner(&self, rect: Rect) -> (f32, f32) {
        (rect.left.round(), rect.top.round())
    }

    /// Takes each scroll around the focused node to where that node rests in it. Once focus is
    /// elsewhere a list stays by the one that had it last, and a scroll that is centred on focus as
    /// [`Follow::Centre`] says. One that comes stands there at once. In the outer one of two, what
    /// rests is the inner one ([`Self::stop`]). `carousels` are the ones that keep their current target
    /// ([`Self::current`]) at their start, wherever focus is, and else all others.
    fn follow(&mut self, k: f64, carousels: bool) {
        for i in 0..self.listed().scrolls.len() {
            let scroll = self.listed().scrolls[i];
            let Kind::Scroll(s) = &self.node(scroll).kind else {
                continue;
            };
            if (s.to == Some(Follow::Start)) != carousels {
                continue;
            }
            // Under a modal node a list stays by the row that had focus.
            let had = self.behind.last().copied();
            let on = [self.focus, had].into_iter().flatten();
            let on = on.filter_map(|f| self.stop(f, scroll)).next();
            let to = match (on, s.to, s.axis) {
                (on, Some(Follow::Start), axis) => {
                    self.beside(on.or(self.current(scroll)), scroll, Follow::Start, axis)
                }
                (on, Some(Follow::Current), axis) => {
                    let only = || {
                        let targets = self.targets().iter().copied();
                        let mut held = targets.filter(|t| self.stop(*t, scroll).is_some());
                        held.next().filter(|_| held.next().is_none())
                    };
                    let on = on.or_else(|| self.current(scroll)).or_else(only);
                    self.beside(on, scroll, Follow::Centre, axis)
                }
                (Some(on), Some(Follow::AsNeeded), axis) => self.needed(on, scroll, axis),
                (None, Some(Follow::AsNeeded), _) => continue,
                (Some(on), None, Axis::Vertical) => self.rest(on, scroll, k),
                (Some(_), Some(Follow::Shown(air)), _) => self.shown(scroll, air * k as f32),
                (on @ Some(_), to, axis) => {
                    self.beside(on, scroll, to.unwrap_or(Follow::Centre), axis)
                }
                (None, Some(Follow::Centre), Axis::Vertical) if self.under(scroll) => s.scroll.max,
                (None, Some(Follow::Shown(_)), _) | (None, _, Axis::Horizontal) => 0.0,
                (None, to, Axis::Vertical) => match self.current(scroll) {
                    Some(had) if to.is_none() => self.rest(had, scroll, k),
                    _ => continue,
                },
            };
            let fresh = self.fresh || self.node(scroll).born == Some(self.age);
            let (reduced, to) = (self.reduced, to.round());
            let s = self.scrolled(scroll).expect("a scroll");
            let snap = fresh || (reduced && s.to != Some(Follow::Start));
            if s.follow {
                s.scroll.follow(to.clamp(0.0, s.scroll.max), snap);
            }
        }
    }

    /// The offset at which `scroll` shows what is around focus ([`Follow::Shown`]), `air` px from its
    /// ends. It sets out from where it is headed, so one that shows it already stays.
    fn shown(&self, scroll: NodeId, air: f32) -> f32 {
        let from = match &self.node(scroll).kind {
            Kind::Scroll(s) => s.scroll.destination(),
            _ => 0.0,
        };
        let had = [self.focus, self.behind.last().copied()];
        let held = |f: &NodeId| self.stop(*f, scroll).is_some();
        let Some(focus) = had.into_iter().flatten().find(held) else {
            return from;
        };
        let inside = self.up(focus).take_while(|n| *n != scroll);
        let whole = |n: NodeId| self.node(n).whole.map(|more| (n, more));
        let (on, more) = inside.filter_map(whole).last().unwrap_or((focus, 0.0));
        let (at, view) = (self.exact(on), self.exact(scroll));
        // Where a tray lies over the end it stays clear of that.
        let [top, foot] = self.leads(scroll);
        let above = (more * self.scale() as f32 + air.max(top)).max(top);
        let down = from.max(at.bottom + air.max(foot) - view.bottom);
        down.min(at.top - above - view.top)
    }

    /// What `scroll` stops at for the target `node` in it: that itself, or the scroll in `scroll`
    /// that the target stands in.
    pub(super) fn stop(&self, node: NodeId, scroll: NodeId) -> Option<NodeId> {
        let mut up = std::iter::successors(Some(node), |n| self.node(*n).scroll);
        up.find(|n| self.node(*n).scroll == Some(scroll))
    }

    /// What has focus stands under `scroll`.
    fn under(&self, scroll: NodeId) -> bool {
        let foot = self.on_screen(scroll).bottom;
        self.focus.is_some_and(|f| self.on_screen(f).top >= foot)
    }

    /// The row of `scroll` that `node` stands in, or else `node`.
    fn whole_row(&self, node: NodeId, scroll: NodeId) -> NodeId {
        let up = std::iter::successors(Some(node), |n| self.nodes.parent(*n));
        let inside = up.take_while(|n| *n != scroll);
        let rows = inside.filter(|n| matches!(self.node(*n).kind, Kind::Row));
        rows.last().unwrap_or(node)
    }

    /// Where `node` is laid out, each side in its unrounded place.
    fn exact(&self, node: NodeId) -> Rect {
        let n = self.node(node);
        n.exact(n.rect)
    }

    /// The offset at which the list `scroll` rests around its stop `on` ([`rest`]). Its edges are
    /// as deep there as that leaves them.
    fn rest(&mut self, on: NodeId, scroll: NodeId, k: f64) -> f32 {
        let view = self.exact(scroll);
        let mut stops: Vec<_> = (self.targets().iter())
            .filter_map(|t| self.stop(*t, scroll))
            .collect();
        stops.dedup();
        let row = |i: usize| stops.get(i).map(|n| self.exact(*n));
        let on = stops.iter().position(|n| *n == on).unwrap_or(0);
        let (centre, soft) = rest(row, on, stops.len(), view, k);
        let s = self.scrolled(scroll).expect("a scroll");
        s.soft = s
            .deep
            .map_or(soft, |deep| soft.min((f64::from(deep) * k) as f32));
        centre.map_or(0.0, |y| y - view.center_y())
    }

    /// The offset at which the stop `node` stands `to` in `scroll`, along `axis`.
    pub(super) fn beside(
        &self,
        node: Option<NodeId>,
        scroll: NodeId,
        to: Follow,
        axis: Axis,
    ) -> f32 {
        let stop = |n: NodeId| self.stop(n, scroll);
        let first = self.targets().iter().find_map(|t| stop(*t));
        let (Some(on), Some(first)) = (node.and_then(stop), first) else {
            return 0.0;
        };
        let by = match to {
            // It takes the place where the first one is drawn.
            Follow::Start => {
                let (on, first) = (self.node(on).rect, self.node(first).rect);
                (on.left - first.left, on.top - first.top)
            }
            Follow::Centre | Follow::Current | Follow::AsNeeded | Follow::Shown(_) => {
                let Kind::Scroll(s) = &self.node(scroll).kind else {
                    return 0.0;
                };
                let on = match axis {
                    Axis::Vertical => self.whole_row(on, scroll),
                    Axis::Horizontal => on,
                };
                let by = self.exact(on).center() - self.exact(scroll).center();
                (by.x + s.lead, by.y)
            }
        };
        match axis {
            Axis::Vertical => by.1,
            Axis::Horizontal => by.0,
        }
    }

    /// The offset of `scroll` around its stop `on` under [`Follow::AsNeeded`].
    fn needed(&self, on: NodeId, scroll: NodeId, axis: Axis) -> f32 {
        let Kind::Scroll(s) = &self.node(scroll).kind else {
            return 0.0;
        };
        let along = |r: Rect| match axis {
            Axis::Vertical => (r.top, r.bottom),
            Axis::Horizontal => (r.left, r.right),
        };
        let pad = self.nodes.layout(scroll).expect("a laid-out node").padding;
        let pad = along(Rect::new(pad.left, pad.top, pad.right, pad.bottom));
        let view = along(self.exact(scroll));
        let view = (view.0 + pad.0, view.1 - pad.1);
        let held = std::iter::successors(Some(on), |n| self.nodes.parent(*n));
        let held = held.take_while(|n| *n != scroll);
        let held = held.map(|n| along(self.extent(n)));
        let fits = held.filter(|(from, to)| to - from <= view.1 - view.0);
        let (from, to) = fits.last().unwrap_or(along(self.exact(on)));
        let rests = s.scroll.destination().clamp(0.0, s.scroll.max);
        if from - rests >= view.0 - 0.5 && to - rests <= view.1 + 0.5 {
            return rests;
        }
        self.beside(Some(on), scroll, Follow::Centre, axis)
    }

    /// What `node` and all it holds reach over, each side in its unrounded place.
    fn extent(&self, node: NodeId) -> Rect {
        let mut all = self.exact(node);
        for i in 0..self.nodes.child_count(node) {
            let child = self.child(node, i);
            if !self.node(child).removed {
                all.join(self.extent(child));
            }
        }
        all
    }

    /// Steps each target's look and the recoil.
    fn step(&mut self, dt: f64) {
        let focus = self.shows_focus();
        for i in 0..self.targets().len() {
            let target = self.targets()[i];
            let to = f64::from(u8::from(Some(target) == focus));
            let fresh = self.fresh;
            let n = self.node_mut(target);
            n.lit = approach(n.lit, to, dt, fade::STATE);
            // An ease never arrives; land once the rest of it can't be seen.
            if fresh || (n.lit - to).abs() < 0.002 {
                n.lit = to;
            }
        }
        self.flash = approach(self.flash, 0.0, dt, fade::APPEAR);
        if self.flash < 0.002 {
            self.flash = 0.0;
        }
        self.bump.step(0.0, BUMP_K, BUMP_C, dt);
        self.bump.settle(0.0, 0.3, 4.0);
        if self.reduced {
            self.bump = Spring::rest(0.0);
        }
    }

    /// Draws this scope and each one that is mounted in it, as they stand, and what is on its way from
    /// one to another ([`Tree::fly`]): the second part of [`Self::draw`].
    pub(crate) fn paint(&mut self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, k: f64, dt: f64) {
        self.fly(ui, k, dt);
        self.walk(canvas, ui, fonts, k, dt, false);
    }

    /// [`Self::paint`], or what stands `over` the shell's trays alone.
    fn walk(&mut self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, k: f64, dt: f64, over: bool) {
        let here = self.entered();
        let mounts = self.order.as_ref().map_or(&[][..], |o| &o.mounts);
        let of = |n: &NodeId| match self.node(*n).kind {
            Kind::Mount(of) => of,
            _ => None,
        };
        let held = mounts.iter().filter_map(of);
        let held: Vec<_> = held.filter(|of| self.holds(of.key())).collect();
        for key in held.iter().map(|of| of.key()).chain([here]) {
            self.enter(key).look_around();
        }
        let light = ui.on_dark();
        let Tree {
            nodes,
            now,
            others,
            flights,
            ..
        } = self;
        let whole = |of: &&Mounted| matches!(of, Mounted::Whole(_));
        let pass = Pass {
            canvas,
            ui,
            dark: light.as_ref().unwrap_or(ui),
            fonts,
            k,
            dt,
            air: &flights.air,
            top: held.iter().rfind(whole).copied(),
            over: 0.0,
        };
        pass.scope(nodes, now, others, over);
        if let Some(caret) = light.and_then(|l| l.caret.get()) {
            ui.caret.set(Some(caret));
        }
    }

    /// Works out what the walk goes by, which has only the nodes ([`Seen`]).
    fn look_around(&mut self) {
        // What leaves takes its plate along.
        let holds = |n: &NodeId| {
            let on = self.node(*n);
            let drawn = !self.up(*n).any(|n| self.node(n).gone());
            drawn && on.is_ground()
        };
        let place = |f: &NodeId| self.targets().iter().position(|t| t == f);
        let focus = self.shows_focus();
        self.seen = Seen {
            focus: focus.zip(focus.as_ref().and_then(place)),
            lost: self.under_plate().filter(holds).map(id),
            covered: self.covered() as f32,
            modal: self.modal().is_some(),
        };
    }
}

/// How many blurs may lie on one point of the screen. A TV-class GPU has no time for a third.
const MOST_BLURS: f32 = 2.0;

/// What every scope of a frame is drawn with.
#[derive(Clone, Copy)]
struct Pass<'a> {
    canvas: &'a Canvas,
    ui: &'a Frame,
    /// The frame for what stands on a dark plate ([`super::Attr::Dark`]).
    dark: &'a Frame,
    fonts: &'a Fonts,
    k: f64,
    dt: f64,
    /// The pictures on their way from one scope to another, and the mount that they are drawn over: of
    /// all whole ones the last.
    air: &'a [Flight],
    top: Option<Mounted>,
    /// How many blurs lie over all of the scope, in the sheets of the scope around it.
    over: f32,
}

impl Pass<'_> {
    /// Draws `scope` without what stands `over` the shell's trays, or that alone. A scope whose root
    /// comes or leaves is one picture: it fades as a whole, and what is over the trays fades with it
    /// and stays in its place. A picture on its way in it does not fade: it is drawn under the layer
    /// too, and shows through as much as it fades in it.
    fn scope(
        self,
        nodes: &TaffyTree<Node>,
        scope: &mut Scope,
        others: &mut [Option<Box<Scope>>],
        over: bool,
    ) {
        let (canvas, k) = (self.canvas, self.k);
        if !over {
            scope.places.k = k as f32;
            scope.places.placed.clear();
            scope.places.groups.clear();
            scope.surfaces.clear();
            scope.painted.clear();
            scope.typing = None;
            scope.clock_shows = false;
        }
        let root = nodes.get_node_context(scope.root).expect("a live node");
        if root.gone() {
            return;
        }
        let (left, top) = scope.origin;
        scope.canvas = (canvas.local_clip_bounds()).map(|c| c.with_offset((-left, -top)));
        let all = root.rect.with_offset(scope.origin);
        let place = root.moved.place(all).filter(|_| !over);
        let faded = root.moved.opacity < 0.999 && !scope.sheet;
        let layered = faded || (place.is_some() && !scope.sheet);
        if faded {
            let held = self.air.iter().filter(|f| !over && f.is_in(scope.root));
            for f in held {
                let t = scope.time.unwrap_or(scope.age);
                f.draw(canvas, ([self.ui, self.dark], self.fonts), k, t, all);
            }
            save_layer_alpha(canvas, None, root.moved.opacity);
        } else {
            canvas.save();
        }
        if let Some(m) = &place {
            canvas.concat(m);
        }
        // What copies the surface finds none of this layer there.
        let around = self.ui.in_layer.replace(layered || self.ui.in_layer.get());
        self.dark.in_layer.set(self.ui.in_layer.get());
        let apart = scope.order.as_ref().map_or(&[][..], |o| &o.over);
        let Seen {
            focus,
            lost,
            covered,
            modal,
        } = scope.seen;
        let mut walk = Walk {
            nodes,
            others,
            pass: self,
            root: scope.root,
            placed: &mut scope.places.placed,
            groups: &mut scope.places.groups,
            surfaces: &mut scope.surfaces,
            painted: &mut scope.painted,
            typing: &mut scope.typing,
            clock_shows: &mut scope.clock_shows,
            age: scope.age,
            time: scope.time.unwrap_or(scope.age),
            reduced: scope.reduced,
            all,
            plate: &mut scope.plate,
            carried: &mut scope.carried,
            rests: scope.rests,
            pressed: scope.flash,
            focus,
            lifted: &scope.lifted,
            apart,
            sheets: scope.order.as_ref().map_or(&[], |o| &o.modals),
            mounts: scope.order.as_ref().map_or(&[], |o| &o.mounts),
            over: 0.0,
            covered,
            lost,
            recoil: scope.bump.pos,
            recoiling: scope.recoiling,
            axis: scope.bump_axis,
            pushed: false,
            push: (0.0, 0.0),
            targets: 0,
            leaves: false,
            list: None,
            canvas,
            ui: self.ui,
            fonts: self.fonts,
            k,
            dt: self.dt,
        };
        walk.over = walk.blurs_over();
        let mut view = View {
            at: scope.origin,
            // Places count from the scope's corner, so the plate goes where that goes.
            shift: (-left, -top),
            room: all,
            clip: None,
            scroll: None,
            ground: None,
            round: None,
            group: None,
            moved: Matrix::new_identity(),
            strength: if scope.sheet { root.moved.opacity } else { 1.0 },
        };
        if let Some(m) = &place {
            view = view.inside(m);
        }
        match over {
            false => {
                walk.plate(&view);
                walk.still(scope.root, all, &view, Look::STILL);
            }
            true => {
                let top = scope.order.as_ref().and_then(|o| Some(o.modal.as_ref()?.0));
                for (node, held) in apart {
                    let n = walk.get(*node);
                    if !n.gone() {
                        // A modal node takes the input of all but the part that it stands in.
                        let holds = std::iter::successors(top, |up| nodes.parent(*up));
                        let under = modal && !{ holds }.any(|up| up == *node);
                        (walk.targets, walk.leaves) = (held.start, under || n.leaves());
                        walk.node(*node, &view, Look::STILL);
                    }
                }
            }
        }
        self.ui.in_layer.set(around);
        self.dark.in_layer.set(around);
        canvas.restore();
        scope.places.remember(scope.focus.map(id));
    }
}

/// What the walk draws in: the whole tree, or one scroll's content. Its places are the canvas's
/// own, before what the nodes around it have moved.
struct View {
    /// Added to a node's rectangle, where it is on screen.
    at: (f32, f32),
    /// Added to where something is on screen, where it is in what the focus plate counts from:
    /// the tree's corner, or the content of the scrolls.
    shift: (f32, f32),
    /// The room of the scroll that is drawn here, or of the tree ([`Look::view`]).
    room: Rect,
    clip: Option<Rect>,
    scroll: Option<NodeId>,
    /// What the focus plate lies on here: the innermost [`Node::is_ground`], or the tree.
    ground: Option<NodeId>,
    /// What cuts the focus plate: the dark plate around it ([`super::Attr::Cut`]).
    round: Option<RRect>,
    /// The innermost group around it, in [`Places::groups`].
    group: Option<usize>,
    /// From here to where it is on screen.
    moved: Matrix,
    /// The opacity of the nodes around it. Each painter fades by it, and so does the focus plate.
    strength: f32,
}

impl View {
    /// The same view from inside a node that `by` moves.
    fn inside(&self, by: &Matrix) -> View {
        let back = by.invert().expect("a node moves by a scale above 0");
        View {
            at: self.at,
            shift: self.shift,
            room: back.map_rect(self.room).0,
            clip: self.clip.map(|c| back.map_rect(c).0),
            scroll: self.scroll,
            ground: self.ground,
            round: self.round.and_then(|r| r.transform(&back)),
            group: self.group,
            moved: self.moved * *by,
            strength: self.strength,
        }
    }

    /// The part of `rect` that nothing around the view cuts.
    fn within(&self, mut rect: Rect) -> Rect {
        match self.clip.is_none_or(|c| rect.intersect(c)) {
            true => rect,
            false => Rect::new_empty(),
        }
    }

    /// `rect` as a pointer meets it.
    fn on_screen(&self, rect: Rect) -> Rect {
        match self.moved.is_identity() {
            true => rect,
            false => self.moved.map_rect(rect).0,
        }
    }
}

struct Walk<'a> {
    nodes: &'a TaffyTree<Node>,
    /// The scopes that are not entered, for a [`Kind::Mount`].
    others: &'a mut [Option<Box<Scope>>],
    /// What another scope is drawn with.
    pass: Pass<'a>,
    root: NodeId,
    placed: &'a mut Vec<Placed>,
    groups: &'a mut Vec<GroupBox>,
    surfaces: &'a mut Vec<Surface>,
    painted: &'a mut Vec<IRect>,
    typing: &'a mut Option<(Rect, Option<f32>)>,
    clock_shows: &'a mut bool,
    /// How long the tree has been drawn, the time it shows, and its Reduce Motion.
    age: f64,
    time: f64,
    reduced: bool,
    /// What the tree fills, on screen.
    all: Rect,
    plate: &'a mut Plate,
    carried: &'a mut Carried,
    /// [`Scope::rests`]
    rests: bool,
    /// [`Scope::flash`]
    pressed: f64,
    /// The focused node, and its place among the targets.
    focus: Option<(NodeId, usize)>,
    /// [`Scope::lifted`]
    lifted: &'a [(NodeId, NodeId)],
    /// What stands over the shell's trays, each with which of the targets are in it. The walk of the
    /// tree passes it by.
    apart: &'a [(NodeId, Range<usize>)],
    /// The modal nodes that are drawn after what the walk is at, and lie over it.
    sheets: &'a [NodeId],
    /// Each mount, in the order that they are drawn in.
    mounts: &'a [NodeId],
    /// How many blurs those lay over it ([`Self::blurs_over`]).
    over: f32,
    /// How much of the room a modal node has, 0–1 ([`Tree::covered`]).
    covered: f32,
    /// The scroll in whose content a plate without a target fades out, or the tree's own.
    lost: Option<Id>,
    recoil: f64,
    /// The container that recoils, and whether the walk is in it.
    recoiling: Option<NodeId>,
    axis: Axis,
    pushed: bool,
    /// How far [`Recoil::Drawn`] has what a painter draws here pushed, px.
    push: (f32, f32),
    /// Targets walked so far.
    targets: usize,
    /// The walk is in something that leaves, or that a modal node lies over: it is drawn, and stands
    /// in the way of nothing.
    leaves: bool,
    /// The list that runs on to the edges of the card that is drawn now ([`Self::list_on`]).
    list: Option<NodeId>,
    canvas: &'a Canvas,
    /// What the walk draws with here.
    ui: &'a Frame,
    fonts: &'a Fonts,
    k: f64,
    dt: f64,
}

impl<'a> Walk<'a> {
    fn get(&self, node: NodeId) -> &'a Node {
        self.nodes.get_node_context(node).expect("a live node")
    }

    /// Notes a drawing in `rect`, in what the canvas draws in now.
    fn drew(&mut self, rect: Rect) {
        if !rect.is_empty() {
            let on = self.canvas.local_to_device_as_3x3().map_rect(rect).0;
            self.painted.push(reach(on));
        }
    }

    /// Notes the plate as it was just drawn. Its shadow falls furthest.
    fn drew_plate(&mut self) {
        let out = (PLATE_OUTSET + PLATE_SHADOW_REACH) * self.k as f32;
        if let Some((rect, _)) = self.plate.rect().filter(|_| self.plate.visible()) {
            self.drew(rect.with_outset((out, out)));
        }
    }

    /// Draws `node` and all it holds, moved and faded as its own motion has it. What it holds fades
    /// painter by painter, so that one that lies on another shows it through, or as one
    /// ([`super::Attr::FadesWhole`]).
    fn node(&mut self, node: NodeId, view: &View, look: Look<'a>) {
        self.flies(|f| f.is_at(node), &view.moved);
        let moved = self.get(node).moved;
        let rect = self.get(node).drawn().with_offset(view.at);
        let place = moved.place(rect);
        if let Some(m) = &place {
            self.canvas.save();
            self.canvas.concat(m);
        }
        let mut inner = match &place {
            Some(m) => view.inside(m),
            None => View { ..*view },
        };
        inner.strength *= moved.opacity * self.fades(node);
        let with = self.get(node).lands_with.as_ref();
        inner.strength *= landed(self.pass.air, with, inner.on_screen(rect));
        let faded = inner.strength < 0.999;
        let whole = faded && self.get(node).fades_whole;
        let faded = faded && self.leaf(node) && !self.fades_itself(node);
        if whole {
            // As in a page that fades ([`Pass::scope`]). What leaves its page fades with the picture.
            if !self.get(node).leaves() {
                self.flies(|f| f.is_in(node), &inner.moved);
            }
            save_layer_alpha(self.canvas, None, inner.strength);
            inner.strength = 1.0;
        }
        if faded {
            // A painter's shadow falls past its node.
            let reach = PLATE_SHADOW_REACH * self.k as f32;
            save_layer_alpha(
                self.canvas,
                rect.with_outset((reach, reach)),
                inner.strength,
            );
            self.fonts.in_layer(true);
        }
        self.still(node, rect, &inner, look);
        if faded {
            self.fonts.in_layer(false);
        }
        if faded || whole {
            self.canvas.restore();
        }
        if place.is_some() {
            self.canvas.restore();
        }
    }

    /// Draws `node` at `rect`, where `view` has it.
    fn still(&mut self, node: NodeId, rect: Rect, view: &View, mut look: Look<'a>) {
        let n = self.get(node);
        if let Some(i) = self.sheets.iter().position(|s| n.modal && *s == node) {
            self.sheets = &self.sheets[i + 1..];
            self.over = self.blurs_over();
        }
        if n.modal && !self.leaves {
            // An input finds nothing of what it lies over.
            self.placed.clear();
            self.surfaces.clear();
        }
        let recoil = n.motion.as_ref().and_then(|m| m.recoil);
        let pushes = self.recoiling == Some(node) && matches!(recoil, Some(Recoil::Each(_)));
        let was = self.pushed;
        self.pushed |= pushes;
        let mut visible = rect;
        let shown = view.clip.is_none_or(|c| visible.intersect(c));
        if n.focusable.is_none() && look.recoil == 0.0 && self.leaf(node) {
            look.recoil = self.share();
        }
        if n.focusable.is_some() {
            look = self.look(n, look);
            look.on = self.focus.is_some_and(|(on, _)| on == node);
            look.pressed = if look.on { self.pressed } else { 0.0 };
        }
        let exact = n.exact(rect);
        look.room = Rect::from_ltrb(exact.left, rect.top, exact.right, rect.bottom);
        look.view = view.room;
        look.strength = view.strength;
        look.number = n.moved.number.or(look.number);
        look.numbers = n.motion.as_ref().map_or(&[], |m| m.numbers());
        look.lent = lent(self.pass.air, n.lends.as_ref());
        let setting = n.motion.as_ref().and_then(|m| m.setting.as_ref());
        look.swap = setting.and_then(|s| s.swap());
        look.arrived = n.moved.arrived.unwrap_or(look.arrived);
        look.line = n.moved.line.or(look.line);
        (look.t, look.age) = (0.0, 0.0);
        let ticks = matches!(&n.kind, Kind::Paint(Some(p)) if p.painter.reads_clock(self.reduced));
        if ticks {
            (look.t, look.age) = (self.time, self.age - n.born.unwrap_or(self.age));
        }
        if let Some(corner) = n.focusable {
            let lies = self.lies(n, rect, &look);
            // A target out of view still answers a direction; it only stops taking a pointer.
            let mut shows = lies;
            if !view.clip.is_none_or(|c| shows.intersect(c)) {
                shows = Rect::new_empty();
            }
            let (rect, (low, small)) = (view.on_screen(lies), n.moved.comes);
            let mut stands = laid_out(self.nodes, node, rect);
            if (low, small) != (0.0, 1.0) {
                let (w, h, mid) = (stands.width(), stands.height(), stands.center());
                let (w, h) = (w / small, h / small);
                stands = Rect::from_xywh(mid.x - w / 2.0, mid.y - low - h / 2.0, w, h);
            }
            if stands != rect {
                // On whole pixels, as at rest: else two of a row are not as far down.
                stands = stands.round().into();
            }
            self.note(Placed {
                id: id(node),
                name: self.called(node),
                rect,
                stands,
                visible: view.on_screen(shows),
                clip: view.clip.map(|c| view.on_screen(c)),
                axis: None,
                focus: Some(corner * self.k as f32),
                group: view.group,
            });
        }
        let hears = (n.listens.iter()).any(|ev| matches!(*ev, "pointer" | "wheel"));
        if hears && !self.leaves {
            let shows = if shown { visible } else { Rect::new_empty() };
            self.surfaces.push(Surface {
                node,
                rect: view.on_screen(rect),
                visible: view.on_screen(shows),
                after: self.placed.len(),
                parts: self.parts(n, &look),
            });
        }
        let grouped = n.group.map(|kind| View {
            group: Some(self.gather(node, kind, view.group)),
            ..*view
        });
        let view = grouped.as_ref().unwrap_or(view);
        let round = n.cut.map(|corner| (corner * self.k) as f32);
        let round = round.map(|r| RRect::new_rect_xy(rect, r, r));
        let cuts = round.filter(|_| !n.dark);
        if let Some(round) = cuts {
            self.canvas.save();
            self.canvas.clip_rrect(round, None, true);
        }
        let ink = self.ui;
        let ground = n.dark || n.ground;
        let on_plate = ground.then_some(View {
            ground: Some(node),
            round: round.filter(|_| n.dark).or(view.round),
            ..*view
        });
        let view = on_plate.as_ref().unwrap_or(view);
        if n.dark {
            self.ui = self.pass.dark;
        }
        let list = self.list;
        if n.dark && round.is_some() {
            self.list = self.list_on(node);
        }
        if ground {
            self.plate(view);
        }
        // What is lifted looks and is typed into as where it stands in the tree.
        let lifted = self.lifted.iter().any(|l| l.0 == node);
        let lifts = self.lifted.iter().find(|l| l.1 == node);
        let own = lifts.map_or(n, |l| self.get(l.0));
        let air = self.pass.air;
        let flies = (n.flies_as.as_ref()).is_some_and(|key| air.iter().any(|f| f.replaces(key)));
        if lifts.is_some() {
            look.focus = own.lit;
            look.to_sheet = self.sheets.first().map(|sheet| {
                let [row, sheet] = [node, *sheet].map(|n| stands(self.nodes, n, None).0);
                sheet.top - row.bottom
            });
        }
        // A press dips the focused node with its plate, and a field that opens while that fades out.
        let dips = match self.focus {
            Some((on, _)) => on == node,
            None => self.plate.visible() && self.plate.goes_to(id(node)),
        };
        let dip = if dips { self.plate.press_scale() } else { 1.0 };
        if dip < 1.0 {
            self.canvas.save();
            let mid = (rect.center_x(), rect.center_y());
            self.canvas.translate(mid);
            self.canvas.scale((dip, dip));
            self.canvas.translate((-mid.0, -mid.1));
        }
        // A scroll has cut the canvas for what it holds.
        let cut = view
            .clip
            .filter(|_| shown && view.scroll.is_none() && self.leaf(node));
        if let Some(clip) = cut {
            self.canvas.save();
            self.canvas.clip_rect(clip, None, true);
        }
        let stood = self.push;
        if self.recoiling == Some(node) && matches!(recoil, Some(Recoil::Drawn)) {
            let by = (self.recoil * self.k) as f32;
            self.push = match self.axis {
                Axis::Horizontal => (by, 0.0),
                Axis::Vertical => (0.0, by),
            };
        }
        if shown && !flies && self.leaf(node) {
            self.drew(view.within(rect.with_offset(self.push)));
        }
        // Only the painter's drawing goes: what cuts it stays.
        let goes = self.leaf(node) && self.push != (0.0, 0.0);
        if goes {
            self.canvas.save();
            self.canvas.translate(self.push);
        }
        match &n.kind {
            Kind::Paint(Some(p)) if shown && !lifted && !flies => {
                *self.clock_shows |= ticks && self.seen(visible, view);
                self.leave_blurs(MOST_BLURS);
                // What lifts a node turns from what that one showed until now, as it sets out.
                let turns = Some(own).filter(|_| lifts.is_none() || !self.leaves);
                let former = turns.and_then(|n| n.motion.as_ref()?.former.as_ref());
                if let Some(former) = former {
                    let mut was = look;
                    was.focus = look.focus.max(1.0 - former.left);
                    let under = &former.painter.painter;
                    under.ground(self.canvas, self.ui, rect, self.k, &was);
                }
                (p.painter).ground(self.canvas, self.ui, rect, self.k, &look);
                match former {
                    Some(former) => {
                        let size = match lifts {
                            Some(_) => (rect.width(), rect.height()),
                            None => former.size,
                        };
                        self.crossfade(former, size, p, rect, &look);
                    }
                    None => {
                        (p.painter).paint(self.canvas, self.ui, self.fonts, rect, self.k, &look)
                    }
                }
            }
            Kind::Str(words, style, tone) if shown => {
                let (font, ink) = (self.fonts.at(*style, self.k), self.ui.ink(*tone));
                let (x, y) = (f64::from(rect.left), f64::from(rect.top));
                font.leading(self.canvas, words, ink, x, y, look.room.width().into());
            }
            Kind::Scroll(s) => {
                let clip = self.scroll(node, s, rect, view, look);
                self.past_scroll(node, clip, view);
            }
            Kind::Mount(Some(of)) => self.mount(node, *of),
            _ => self.children(node, view, look),
        }
        if own.input.is_some() && !lifted && !self.leaves && self.typing.is_none() {
            let on = self.canvas.local_to_device_as_3x3().map_rect(rect).0;
            let caret = self.ui.caret.get();
            *self.typing = Some((on, caret.map(|(field, x)| field.left + x - on.left)));
        }
        if goes {
            self.canvas.restore();
        }
        self.push = stood;
        self.ui = ink;
        self.list = list;
        if cuts.is_some() {
            self.canvas.restore();
        }
        if cut.is_some() {
            self.canvas.restore();
        }
        if dip < 1.0 {
            self.canvas.restore();
        }
        self.pushed = was;
    }

    /// Draws `now` at `rect` and what is left of the painter before it, `w` by `h` px large. Where the two
    /// draw the same it stays as strong as it is, so that only the difference fades.
    fn crossfade(
        &self,
        former: &Former,
        (w, h): (f32, f32),
        now: &Painted,
        rect: Rect,
        look: &Look<'a>,
    ) {
        let was = Rect::from_xywh(rect.left, rect.top, w, h);
        let mut before = *look;
        before.room.right = before.room.left + w;
        let left = former.left as f32;
        let mut adds = crate::theme::layer();
        adds.set_alpha_f(1.0 - left);
        adds.set_blend_mode(BlendMode::Plus);
        let draw = |painter: &Painted, rect, look: &Look| {
            let mut look = *look;
            // The two fade in the layers here.
            if painter.painter.fades() {
                look.strength = 1.0;
            }
            (painter.painter).paint(self.canvas, self.ui, self.fonts, rect, self.k, &look);
        };
        let reach = PLATE_SHADOW_REACH * self.k as f32;
        let all = Rect::join2(rect, was).with_outset((reach, reach));
        self.fonts.in_layer(true);
        save_layer_alpha(self.canvas, all, 1.0);
        save_layer_alpha(self.canvas, all, left);
        draw(&former.painter, was, &before);
        self.canvas.restore();
        let flags = layer_flags(self.canvas);
        let layer = SaveLayerRec::default()
            .bounds(&all)
            .paint(&adds)
            .flags(flags);
        self.canvas.save_layer(&layer);
        draw(now, rect, look);
        self.canvas.restore();
        self.canvas.restore();
        self.fonts.in_layer(false);
    }

    /// How strong the scopes that `node` belongs to stand ([`super::Attr::FadesAs`]).
    fn fades(&self, node: NodeId) -> f32 {
        let Some(FadesAs(of)) = &self.get(node).fades_as else {
            return 1.0;
        };
        let held = |key: &ScopeKey| self.others.get(key.at())?.as_ref();
        let roots = of.iter().filter_map(held).map(|s| self.get(s.root));
        let there = roots.filter(|root| !root.gone());
        there.map(|root| root.moved.opacity).sum::<f32>().min(1.0)
    }

    /// Draws another scope here, and over the last whole one what is on its way between them and is not
    /// drawn in one ([`Flight::is_over_all`]). One that was dropped since shows nothing.
    fn mount(&mut self, node: NodeId, of: Mounted) {
        let key = of.key();
        let over = self.over + self.blurs_after(node);
        let Some(mut scope) = self.others.get_mut(key.at()).and_then(Option::take) else {
            return;
        };
        let pass = Pass { over, ..self.pass };
        let apart = matches!(of, Mounted::Over(_));
        pass.scope(self.nodes, &mut scope, self.others, apart);
        self.others[key.at()] = Some(scope);
        if self.pass.top == Some(of) {
            let air = self.pass.air.iter();
            air.filter(|f| f.is_over_all()).for_each(|f| self.fly(f));
        }
    }

    /// Draws each picture on its way that is one `of` those, on a canvas that `moved` it.
    fn flies(&mut self, of: impl Fn(&Flight) -> bool, moved: &Matrix) {
        for f in self.pass.air.iter().filter(|f| of(f)) {
            let Some(back) = moved.invert() else {
                return;
            };
            self.canvas.save();
            self.canvas.concat(&back);
            self.fly(f);
            self.canvas.restore();
        }
    }

    /// Draws a picture on its way, on a canvas that no node around it has moved.
    fn fly(&mut self, f: &Flight) {
        let with = ([self.pass.ui, self.pass.dark], self.fonts);
        f.draw(self.canvas, with, self.k, self.time, self.all);
        self.drew(f.rect());
    }

    /// Where the target `n`, laid out at `rect`, lies ([`super::Painter::lies`]).
    fn lies(&self, n: &Node, rect: Rect, look: &Look) -> Rect {
        match &n.kind {
            Kind::Paint(Some(p)) => p.painter.lies(rect, self.k, look),
            _ => rect,
        }
    }

    /// Notes where a target or a scroll is, for an input to find.
    fn note(&mut self, at: Placed) {
        if !self.leaves {
            self.placed.push(at);
        }
    }

    /// What a group remembers `node` by, and what a group itself goes by: its [`super::Attr::Id`], so
    /// that it is the same one once it has gone and come back. One without that is itself alone.
    fn called(&self, node: NodeId) -> Id {
        let name = self.get(node).id.as_deref();
        name.map_or(id(node), |name| Id::new(name, 0))
    }

    /// Notes `node` as a group inside `parent`, and answers its place in [`Places::groups`].
    fn gather(&mut self, node: NodeId, kind: Group, parent: Option<usize>) -> usize {
        self.groups.push(GroupBox {
            id: Some(self.called(node)),
            kind,
            parent,
        });
        self.groups.len() - 1
    }

    /// Whether a person sees any of `visible`, what nothing around `view` cuts of a node.
    fn seen(&self, visible: Rect, view: &View) -> bool {
        view.strength > 0.0 && view.on_screen(visible).intersects(self.all)
    }

    fn leaf(&self, node: NodeId) -> bool {
        matches!(self.get(node).kind, Kind::Paint(_) | Kind::Str(..))
    }

    /// [`super::Painter::fades`], also of the painter that it had before, while that still shows.
    fn fades_itself(&self, node: NodeId) -> bool {
        let n = self.get(node);
        let own = matches!(&n.kind, Kind::Paint(Some(p)) if p.painter.fades());
        own && n.motion.as_ref().is_none_or(|m| m.former.is_none())
    }

    /// The list in `card` that has more than its place there shows. It runs on to the edges of the
    /// card, under what stands over and under it.
    fn list_on(&self, card: NodeId) -> Option<NodeId> {
        let held = (0..self.nodes.child_count(card)).map(|i| self.nodes.child_at_index(card, i));
        held.map(|n| n.expect("a child"))
            .filter(|n| !self.get(*n).gone())
            .find_map(|n| match &self.get(n).kind {
                Kind::Scroll(s) => (s.axis == Axis::Vertical
                    && s.scroll.max > 0.0
                    && s.page.is_none()
                    && s.deep.is_none()
                    && crate::blur::active())
                .then_some(n),
                _ => self.list_on(n),
            })
    }

    /// How many blurs lie over what is drawn now: the frost of each sheet, and the trays of the list in
    /// it. One that comes or goes counts for as much of it as is there.
    fn blurs_over(&self) -> f32 {
        self.pass.over + self.blurs_of(self.sheets)
    }

    fn blurs_of(&self, sheets: &[NodeId]) -> f32 {
        let of = |n: &NodeId| {
            let there = self.get(*n).motion.as_ref().map_or(1.0, |m| m.there()) as f32;
            there * if self.list_on(*n).is_some() { 2.0 } else { 1.0 }
        };
        sheets.iter().map(of).sum()
    }

    /// The same for the scopes that are drawn after the one at `mount`.
    fn blurs_after(&self, mount: NodeId) -> f32 {
        let later = self.mounts.iter().skip_while(|n| **n != mount).skip(1);
        let of = |n: &NodeId| match self.get(*n).kind {
            Kind::Mount(Some(Mounted::Whole(key))) => self.others.get(key.at())?.as_deref(),
            _ => None,
        };
        let blurs = |s: &Scope| {
            let there = self.get(s.root).moved.opacity;
            there * s.order.as_ref().map_or(0.0, |o| self.blurs_of(&o.modals))
        };
        later.filter_map(of).map(blurs).sum()
    }

    /// Has what is drawn next blur only as far as that and what lies over it make `most` in one point.
    fn leave_blurs(&self, most: f32) {
        self.ui.blurs.set((most - self.over).clamp(0.0, 1.0));
    }

    /// Draws what `node` holds. A list that runs on to the edges of its card comes first: the rest of
    /// the card stands on the trays of that.
    fn children(&mut self, node: NodeId, view: &View, look: Look<'a>) {
        let nodes = self.nodes;
        let up = |n: &NodeId| nodes.parent(*n);
        let first = std::iter::successors(self.list, up).find(|n| up(n) == Some(node));
        let held = (0..nodes.child_count(node)).map(|i| nodes.child_at_index(node, i));
        let held = held.map(|n| n.expect("a child"));
        for child in first.into_iter().chain(held.filter(|n| Some(*n) != first)) {
            if let Some((_, held)) = self.apart.iter().find(|a| a.0 == child) {
                self.targets = held.end;
                continue;
            }
            let (n, was) = (self.get(child), self.leaves);
            if !n.gone() {
                self.leaves |= n.leaves();
                self.node(child, view, look);
                self.leaves = was;
            }
        }
    }

    /// Draws what scrolls in `rect`, or past its ends ([`Page`], [`super::Attr::Beyond`]). The
    /// viewport holds the plate's outset around the focused node; past an end it does only while the
    /// scroll rests on that end. A sideways scroll is cut there, a list fades, and so does a sideways
    /// one of words ([`super::Tight`]). A list that runs on under the shell's trays
    /// ([`super::Attr::Under`]) is cut where the canvas ends, and one on a dark card where the card
    /// does, under trays of its own ([`end_trays`]). At the tree's own side a page and a
    /// sideways one are not cut in view: a push shows the whole screen smaller than it is. Whatever comes
    /// to that side goes on to where the canvas ends: the side is that of the safe area. A sideways one
    /// cuts nothing above or below it: a plate's shadow falls there. Answers with what it was cut to.
    fn scroll(
        &mut self,
        node: NodeId,
        s: &Scrolled,
        mut rect: Rect,
        view: &View,
        look: Look<'a>,
    ) -> Rect {
        rect.top += s.start.pos as f32;
        rect.bottom += s.end.pos as f32;
        let (offset, max) = (s.scroll.offset, s.scroll.max);
        let air = (PLATE_AIR * self.k) as f32;
        let past = |hidden: f32| if hidden > 0.5 { 0.0 } else { air };
        let blurs = crate::blur::active();
        // How far it runs on. Its ends come in from outside the canvas as a modal node comes, and are
        // soft from there on: the trays give way to that node.
        let out = s.under.map_or(0.0, |_| 1.0 - self.covered);
        let deep = if out < 1.0 { s.soft } else { 0.0 };
        let tree = self.get(self.root).rect.with_offset(view.at);
        let more = |at_side: bool| if at_side { tree.width() * BESIDE } else { 0.0 };
        let (left, right) = (rect.left <= tree.left, rect.right >= tree.right);
        let all = self.canvas.local_clip_bounds().unwrap_or(rect);
        let shows = Rect::from_ltrb(
            rect.left,
            rect.top + (all.top.min(rect.top - air) - deep - rect.top) * out,
            rect.right,
            rect.bottom + (all.bottom.max(rect.bottom + air) + deep - rect.bottom) * out,
        );
        let mut clip = match s.axis {
            Axis::Vertical if s.page.is_some() => {
                let top = match blurs {
                    true => rect.top.min(all.top),
                    false => rect.top,
                };
                let bottom = rect.bottom.max(all.bottom);
                let (left, right) = (air.max(more(left)), air.max(more(right)));
                Rect::from_ltrb(rect.left - left, top, rect.right + right, bottom)
            }
            Axis::Vertical => Rect::from_ltrb(
                rect.left - air,
                shows.top - past(offset) * (1.0 - out),
                rect.right + air,
                shows.bottom + past(max - offset) * (1.0 - out),
            ),
            Axis::Horizontal if s.beyond.is_some() => {
                let more = s.beyond.unwrap_or(0.0) * self.k as f32;
                rect.with_outset((more, air))
            }
            Axis::Horizontal => Rect::from_ltrb(
                rect.left - past(offset).max(more(left)),
                rect.top - air,
                rect.right + past(max - offset).max(more(right)),
                rect.bottom + air,
            ),
        };
        // Each side is on a whole pixel by itself, so two that meet can be 1 px apart.
        if clip.left <= tree.left + 1.0 {
            clip.left = clip.left.min(all.left);
        }
        if clip.right >= tree.right - 1.0 {
            clip.right = clip.right.max(all.right);
        }
        clip = view.within(clip);
        let sides = clip;
        let card = view.round.filter(|_| self.list == Some(node));
        if let Some(card) = card.map(|c| *c.rect()) {
            clip = view.within(Rect::from_ltrb(
                clip.left,
                card.top,
                clip.right,
                card.bottom,
            ));
        }
        let found = (self.placed.len(), self.surfaces.len());
        self.note(Placed {
            id: id(node),
            name: self.called(node),
            rect: view.on_screen(sides),
            stands: view.on_screen(sides),
            visible: view.on_screen(sides),
            clip: view.clip.map(|c| view.on_screen(c)),
            axis: Some(s.axis),
            focus: None,
            group: view.group,
        });
        if s.axis == Axis::Horizontal {
            // Two screens up and down from where it stands, which can be far down a page.
            let far = 2.0 * self.get(self.root).rect.height();
            let (top, bottom) = (rect.top - far, rect.bottom + far);
            clip = view.within(Rect::from_ltrb(sides.left, top, sides.right, bottom));
        }
        let by = s.offset();
        let group = match s.axis {
            Axis::Vertical => view.group,
            Axis::Horizontal => Some(self.gather(node, Group::Row, view.group)),
        };
        let inner = View {
            at: (view.at.0 - by.0, view.at.1 - by.1),
            shift: (view.shift.0 + by.0, view.shift.1 + by.1),
            room: rect,
            clip: Some(clip),
            scroll: Some(node),
            ground: Some(node),
            round: view.round,
            group,
            moved: view.moved,
            strength: view.strength,
        };
        if s.axis == Axis::Vertical && max > 0.0 {
            self.drew(clip);
        }
        let (canvas, ui, k) = (self.canvas, self.ui, self.k);
        // The frost of a sheet over the list takes the place of its own blur.
        let soft = (s.soft, 1.0 - self.covered.max(self.pass.over).min(1.0));
        // The layer that the ends fade in is hardly larger than the viewport: it would cut a plate that
        // is on its way in, so that one is drawn under it.
        let mut plate = self.step_plate(&inner);
        if self.plate.arriving() {
            self.draw_plate(&inner, plate.take());
        }
        let mut inside = || {
            self.draw_plate(&inner, plate);
            canvas.save();
            canvas.clip_rect(clip, None, true);
            self.children(node, &inner, look);
            canvas.restore();
        };
        if let Some(card) = card {
            // The card's edge is a line inside it, and stays whole.
            let line = ((HAIRLINE * k) as f32).max(1.0);
            let card = card.with_inset((line, line));
            canvas.save();
            canvas.clip_rrect(card, None, true);
            inside();
            canvas.restore();
            let there = (s.soft, view.strength);
            // It lies on the frost of its own card.
            self.leave_blurs(MOST_BLURS - 1.0);
            end_trays(canvas, ui, &card, rect, (offset, max), there, k);
            // A pointer finds a row only where nothing stands over it.
            let place = view.on_screen(sides);
            let cut = |r: &mut Rect| {
                if !r.intersect(place) {
                    *r = Rect::new_empty();
                }
            };
            for at in self.placed.iter_mut().skip(found.0) {
                cut(&mut at.visible);
                at.clip.iter_mut().for_each(cut);
            }
            let heard = self.surfaces.iter_mut().skip(found.1);
            heard.for_each(|at| cut(&mut at.visible));
            return clip;
        }
        match s.axis {
            Axis::Vertical if s.page.is_some() => match s.page {
                Some(Page::Fades(over)) if blurs => {
                    fade_above(canvas, clip, rect.top, over * k as f32, inside);
                }
                _ if blurs => inside(),
                _ => soft_scroll(canvas, ui, clip, clip, (offset, max), k, inside),
            },
            Axis::Vertical if out >= 1.0 => inside(),
            Axis::Vertical if s.deep.is_some() => {
                soft_inside(canvas, shows, (offset, max), s.soft.max(1.0), inside);
            }
            Axis::Vertical => {
                soft_scroll_by(canvas, ui, clip, shows, (offset, max), soft, k, inside);
            }
            Axis::Horizontal if s.tight.is_some() => {
                let band = Rect::from_ltrb(rect.left, clip.top, rect.right, clip.bottom);
                soft_across(canvas, band, (offset, max), k, inside);
            }
            Axis::Horizontal => inside(),
        }
        clip
    }

    /// Draws what the scroll `node` cut off, at `clip`, of a plate on its way into a scroll in it. That
    /// one drew the plate, and what is in there is cut here too.
    fn past_scroll(&mut self, node: NodeId, clip: Rect, view: &View) {
        let space = self.plate.space().filter(|_| self.plate.arriving());
        let Some(space) = space.map(|id| NodeId::from(id.0)).filter(|n| *n != node) else {
            return;
        };
        let mut up = std::iter::successors(Some(space), |n| self.nodes.parent(*n));
        if self.nodes.get_node_context(space).is_none() || !up.any(|n| n == node) {
            return;
        }
        let ui = &self.ui.dim(self.carried.shown);
        let later = self.left_later(view);
        (self.plate).draw_past(self.canvas, clip, later, self.k as f32, ui);
        self.drew_plate();
    }

    /// What the focus plate on `node` lies on ([`View::ground`]).
    fn ground(&self, node: NodeId) -> Option<NodeId> {
        let holds = |n: &NodeId| self.get(*n).is_ground();
        std::iter::successors(self.nodes.parent(node), |n| self.nodes.parent(*n)).find(holds)
    }

    /// Steps and draws the focus plate where it lies on what is in `view`.
    fn plate(&mut self, view: &View) {
        let plate = self.step_plate(view);
        self.draw_plate(view, plate);
    }

    /// Steps the focus plate in the view that the focused node stands in, and says what cuts it there
    /// and how strong it is. With no focus it fades out in the view it was in, and goes where that
    /// one's content goes. The surface it left draws what of it still lies there.
    fn step_plate(&mut self, view: &View) -> Option<(Option<Rect>, f32)> {
        let on = self.focus.filter(|_| !self.rests);
        let on = on.map(|(on, _)| on).filter(|on| !self.get(*on).bare);
        // What is lifted has a plate of its own with it.
        let on = on.filter(|on| self.lifted.iter().all(|l| l.0 != *on));
        let (canvas, ui, k) = (self.canvas, self.pass.ui, self.k as f32);
        let space = view.ground.map(id);
        if space != on.map_or(self.lost, |on| self.ground(on).map(id)) {
            if let Some(card) = view.round.filter(|_| space == self.plate.from()) {
                let ui = &self.ui.dim(self.carried.shown);
                self.plate.draw_part(canvas, card, k, ui.reduced_ui, ui);
            }
            return None;
        }
        let mut strength = view.strength;
        // Where the content of what it lies on starts on screen, and how far that went.
        let at = (
            view.moved.translate_x() - view.shift.0,
            view.moved.translate_y() - view.shift.1,
        );
        let left = *self.carried;
        let gone = (at.0 - left.at.0, at.1 - left.at.1);
        let stays = self.plate.space() == space;
        let dt = self.dt as f32;
        let goes = match stays && dt > 0.0 {
            true => (gone.0 / dt, gone.1 / dt),
            false => (0.0, 0.0),
        };
        let sets_out = on.is_some_and(|on| !self.plate.goes_to(id(on))) && self.plate.visible();
        match on {
            Some(on) => {
                let content = (view.at.0 + view.shift.0, view.at.1 + view.shift.1);
                // On the node as drawn, so that it goes where the node's motion goes.
                let ground = view.ground.or(Some(self.root));
                let (at, scale) = stands(self.nodes, on, ground);
                let mut up = std::iter::successors(Some(on), |n| self.nodes.parent(*n));
                let look = Look {
                    room: self.get(on).exact(at),
                    number: up.find_map(|n| self.get(n).moved.number),
                    t: self.time,
                    ..Look::STILL
                };
                let at = self.lies(self.get(on), at, &look);
                let (to, corner) = (
                    at.with_offset(content),
                    self.get(on).focusable.unwrap_or(0.0) * k * scale,
                );
                let up = std::iter::successors(Some(on), |n| self.nodes.parent(*n));
                let within = up.take_while(|n| Some(*n) != ground);
                let mut speed = (0.0, 0.0);
                for n in within {
                    let moved = &self.get(n).moved;
                    strength *= moved.opacity;
                    speed = (speed.0 + moved.glides.0, speed.1 + moved.glides.1);
                }
                let ((x, y), grows) = (speed, self.get(on).moved.grows);
                let speed = [x, y, x + grows.0, y + grows.1];
                self.plate.set_form(self.get(on).form());
                self.plate.ride(id(on), to, corner, speed);
                if self.plate.space() != space {
                    // On screen it goes on from where it is, as fast and as strong.
                    let by = (-gone.0, -gone.1);
                    (self.plate).pass(by, left.speed, left.shown, space, view.shift);
                } else if dt > 0.0 {
                    self.plate.goes_with(goes);
                }
                (self.plate).step(id(on), to, corner, self.dt, space, view.shift, ui);
            }
            None => (self.plate).lose(self.dt, stays.then_some(view.shift), ui),
        }
        // A plate still coming in from outside its viewport would be cut at its edge. One stays as
        // strong as it was, also on what is weaker and still fades in, and fades out with what it is on.
        let (clip, shown) = match self.plate.arriving() {
            true => (None, 1.0),
            false if stays && left.shown > left.strength || sets_out => {
                let fell = !sets_out && strength < left.strength;
                let falls = if fell { strength / left.strength } else { 1.0 };
                (view.clip, (left.shown * falls).max(strength))
            }
            false => (view.clip, strength),
        };
        *self.carried = Carried {
            at,
            speed: goes,
            strength,
            shown,
        };
        Some((clip, shown))
    }

    /// Draws the focus plate in `view` as [`Self::step_plate`] said.
    fn draw_plate(&mut self, view: &View, plate: Option<(Option<Rect>, f32)>) {
        let Some((clip, shown)) = plate else {
            return;
        };
        let (canvas, ui, k) = (self.canvas, &self.ui.dim(shown), self.k as f32);
        let round = view.round.filter(|_| !self.plate.arriving());
        if let Some(round) = round {
            canvas.save();
            canvas.clip_rrect(round, None, true);
        }
        let later = self.left_later(view);
        self.plate.draw(canvas, clip, later, k, ui.reduced_ui, ui);
        if round.is_some() {
            canvas.restore();
        }
        self.drew_plate();
    }

    /// The dark plate that the focus plate comes from, in what the canvas draws in now, where that is
    /// drawn after what is in `view` and would cover the focus plate.
    fn left_later(&self, view: &View) -> Option<RRect> {
        let from = NodeId::from(self.plate.from()?.0);
        self.nodes.get_node_context(from)?;
        let up = std::iter::successors(Some(from), |n| self.nodes.parent(*n));
        let up: Vec<NodeId> = up.collect();
        if up.last() != Some(&self.root) || up.iter().any(|n| self.get(*n).gone()) {
            return None;
        }
        let card = *up
            .iter()
            .find(|n| self.get(**n).dark && self.get(**n).cut.is_some())?;
        if self.turn(card) <= self.turn(view.ground.unwrap_or(self.root)) {
            return None;
        }
        let (rect, scale) = stands(self.nodes, card, None);
        let round = (self.get(card).cut? * self.k) as f32 * scale;
        let rect = rect.with_offset((self.all.left, self.all.top));
        RRect::new_rect_xy(rect, round, round).transform(&view.moved.invert()?)
    }

    /// When `node` is drawn: before each node whose turn is greater, and before what it holds.
    fn turn(&self, node: NodeId) -> Vec<usize> {
        let mut turn = Vec::new();
        let mut at = node;
        loop {
            // What stands over the trays is drawn after all of the tree.
            if let Some(i) = self.apart.iter().position(|a| a.0 == at) {
                turn.push(i + 1);
                break;
            }
            let Some(up) = self.nodes.parent(at) else {
                turn.push(0);
                break;
            };
            let all = 0..self.nodes.child_count(up);
            turn.extend(all.filter(|i| self.nodes.child_at_index(up, *i) == Ok(at)));
            at = up;
        }
        turn.reverse();
        turn
    }

    /// The parts that the painter of `n` tells apart, drawn with `look`.
    fn parts(&self, n: &Node, look: &Look) -> Vec<Rect> {
        let Kind::Paint(Some(p)) = &n.kind else {
            return Vec::new();
        };
        let long = |px: f32| f64::from(px) / self.k;
        let size = (long(n.drawn().width()), long(n.drawn().height()));
        p.painter.parts(self.fonts, self.k, size, look)
    }

    /// The next target's look, standing in a node with the look `around`. One that leaves keeps the
    /// look it had, and is no target.
    fn look(&mut self, n: &Node, around: Look) -> Look<'a> {
        let recoil = self.share();
        self.targets += usize::from(!self.leaves);
        Look {
            focus: n.lit,
            arrived: around.arrived,
            line: around.line,
            number: around.number,
            recoil,
            ..Look::STILL
        }
    }

    /// How far a refused move pushes the next target, px ([`Recoil::Each`]).
    fn share(&self) -> f64 {
        match self.focus.filter(|_| self.pushed && !self.leaves) {
            Some((_, on)) => self.recoil * self.k * whip(self.targets.abs_diff(on)),
            None => 0.0,
        }
    }
}

/// The pixels an anti-aliased fill of `r` can touch: `r` rounded out, plus 2 px. Skia's GPU
/// analytic AA reaches half a pixel past the edge; the second pixel is slack.
fn reach(r: Rect) -> IRect {
    RoundOut::<IRect>::round_out(&r).with_outset((2, 2))
}
