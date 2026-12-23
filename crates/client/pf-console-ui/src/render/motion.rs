//! What moves a node by itself: its place, its size, its strength, and a number its painter
//! draws from. An owner names a goal ([`To`]) and the tree gets there. A node can also arrive
//! ([`Enter`]), and recoil from a refused move ([`Recoil`]).
//!
//! Motion changes how a node is drawn and never how it is laid out, so a frame in which only
//! motion runs edits nothing and lays nothing out. Each frame [`Tree::run`] leaves what came of
//! it in the node ([`Moved`]). The drawing, the rectangles a pointer hits and the focus plate all
//! read that.

use super::tree::{Follow, Kind, Node, Tree};
use super::{Event, Fire};
use crate::anim::{entrances, Entrance, EntranceAt, Spring};
use crate::anim::{springs, BUMP_V, ENTER_RISE, ENTER_SCALE, SPRING_C, SPRING_K};
use crate::el::scroll::Scroll;
use crate::el::Axis;
use crate::pointer::PointerKind;
use pf_client_core::menu_nav::MenuDir;
use skia_safe::{Matrix, Point, Rect};
use taffy::{NodeId, TaffyTree};

/// Where a value of a node goes, and the spring that takes it there: the stiffness and damping
/// of a token of [`crate::anim`]. A node starts on its goal, and only a new one moves it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)] // A component names what it needs.
pub(crate) struct To(pub(crate) f64, pub(crate) (f64, f64));

/// How a node arrives, once, and its place in the order at that time. Rows and cards arrive outward
/// from the place of the focused one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // A component names what it needs.
pub(crate) enum Enter {
    /// As a row of a list ([`entrances::ROWS`]). Its painter draws it coming, from
    /// [`super::Look::arrived`].
    Row(usize),
    /// As a card ([`entrances::CARDS`]). The tree raises it to its size and place, and fades it in.
    /// One that comes later than the first arrives on its own.
    Card(usize),
    /// As a cell of a grid ([`entrances::GRID`]), so many steps after the first. Its painter draws
    /// it coming, from [`super::Look::arrived`].
    Cell(usize),
}

/// How a container takes a move along its axis that finds nothing: what it holds is pushed back
/// and springs home. The innermost one around the focused node takes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // A component names what it needs.
pub(crate) enum Recoil {
    /// Each focus target takes its share, the focused one the most, and its painter draws it from
    /// [`super::Look::recoil`]. The plate stays.
    Each(Axis),
    /// All it holds goes as one, the plate with it.
    Whole(Axis),
    /// All it holds is drawn pushed, either way. The plate and what a pointer hits stay.
    Drawn,
}

/// A node that slides up out of the way, by `way` design units while it is `up`, and down again. It
/// moves as a scroll of that length does ([`Scroll`]), so a finger takes it along ([`Tree::pan`])
/// and lets go of it toward one end. While one has it, `up` is not its owner's to say: `None`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Slide {
    pub(crate) way: f64,
    pub(crate) up: Option<bool>,
}

/// A [`Slide`] on its way, in design units.
#[derive(Default)]
pub(super) struct Sliding {
    pub(super) up: bool,
    pub(super) scroll: Scroll,
}

impl Sliding {
    /// The share of its way that a slow drag has to take it from the end it was on.
    const TURNS: f32 = 0.2;

    /// One step toward its end, in a view `view` long. Answers how far up it is then.
    fn step(&mut self, view: f32, dt: f64, snap: bool) -> f64 {
        self.scroll.view = view;
        let to = if self.up { self.scroll.max } else { 0.0 };
        self.scroll.follow(to, snap);
        self.scroll.tick(dt as f32);
        f64::from(self.scroll.offset)
    }

    /// A finger's drag, `k` pixels to a design unit. A flick sends it the way it points, however
    /// short it is. Let go of slowly it leaves its end from [`Sliding::TURNS`] of the way on.
    pub(super) fn drag(&mut self, kind: PointerKind, k: f32) {
        let s = &mut self.scroll;
        match kind {
            PointerKind::PanStart { .. } => s.pan(0.0),
            PointerKind::Pan { dy, .. } => s.pan(-dy as f32 / k),
            PointerKind::Fling { vy, .. } => {
                let ((stiff, damp), vel) = (springs::FOCUS.kc(), -vy as f32 / k);
                let by = vel * (damp / stiff) as f32;
                let left = if self.up { s.max - s.offset } else { s.offset };
                self.up = match by.abs() > LEFT as f32 * s.max {
                    true => by > 0.0,
                    false => self.up != (left > Self::TURNS * s.max),
                };
                s.release(vel);
                s.land();
                s.resume();
            }
            _ => {}
        }
    }
}

/// The axis a direction runs along, and which way: down and right count up.
pub(super) fn along(dir: MenuDir) -> (Axis, i32) {
    match dir {
        MenuDir::Up => (Axis::Vertical, -1),
        MenuDir::Down => (Axis::Vertical, 1),
        MenuDir::Left => (Axis::Horizontal, -1),
        MenuDir::Right => (Axis::Horizontal, 1),
    }
}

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

impl Moves {
    /// The value that leaves a node as it was laid out.
    fn none(self) -> f64 {
        match self {
            Moves::X | Moves::Y | Moves::Number => 0.0,
            Moves::Scale | Moves::Opacity => 1.0,
        }
    }
}

/// What moves by less than this share of its way counts as come to rest for its owner: a glide's
/// last few pixels take as long as all the others.
pub(super) const LEFT: f64 = 0.05;

/// A value on its way to its goal.
#[derive(Clone, Copy)]
struct Track {
    now: Spring,
    to: To,
    /// The furthest it was from a goal since it last stood on one.
    way: f64,
    /// The last goal that is not [`Moves::none`].
    far: f64,
}

impl Track {
    /// What the value adds to a node, where one more of it adds `px` pixels. `whole`: on its goal
    /// that is whole pixels, and on the way there the same share of them.
    fn adds(&self, none: f64, px: f64, whole: bool) -> f64 {
        let (now, all) = ((self.now.pos - none) * px, (self.far - none) * px);
        match whole && all.abs() >= 0.5 {
            true => now * all.round() / all,
            false => now,
        }
    }

    fn still(&self) -> bool {
        self.now.pos == self.to.0 && self.now.vel == 0.0
    }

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
    pub(super) enter: Option<Enter>,
    /// Its arrival has begun, and until it is over, whose it is and the place it had then: one that
    /// comes in ahead of it changes nothing.
    begun: bool,
    coming: Option<(Entrance, usize)>,
    /// How far it still is from where the last layout put it, px along the carousel it stands in.
    pub(super) behind: Spring,
    pub(super) recoil: Option<Recoil>,
    pub(super) slide: Option<Sliding>,
}

impl Motion {
    pub(super) fn slide(&mut self, to: Option<Slide>) {
        let was = self.slide.take().unwrap_or_default();
        self.slide = to.map(|to| {
            let (up, mut scroll) = (to.up.unwrap_or(was.up), was.scroll);
            scroll.max = to.way as f32;
            Sliding { up, scroll }
        });
    }

    /// Sends `moves` to `to`. Without one the node stands as laid out again, at once.
    pub(super) fn send(&mut self, moves: Moves, to: Option<To>) {
        let track = &mut self.tracks[moves as usize];
        *track = to.map(|to| {
            let now = track.map_or(Spring::rest(to.0), |t| t.now);
            let was = track.filter(|t| !t.still()).map_or(0.0, |t| t.way);
            let way = was.max((now.pos - to.0).abs());
            let far = match to.0 == moves.none() {
                true => track.map_or(to.0, |t| t.far),
                false => to.0,
            };
            Track { now, to, way, far }
        });
    }

    fn still(&self) -> bool {
        let there = self.behind.pos == 0.0 && self.behind.vel == 0.0;
        let slides = |s: &Sliding| s.scroll.moving() || s.scroll.following();
        there
            && !self.slide.as_ref().is_some_and(slides)
            && self.coming.is_none()
            && self.tracks.iter().flatten().all(Track::still)
    }

    /// Each value has less than [`LEFT`] of its way to go.
    fn near(&self) -> bool {
        let near = |t: &Track| (t.now.pos - t.to.0).abs() <= LEFT * t.way;
        self.tracks.iter().flatten().all(near)
    }

    fn now(&self, moves: Moves) -> Option<f64> {
        self.tracks[moves as usize].map(|t| t.now.pos)
    }
}

/// How this frame draws a node, beside where it was laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Moved {
    /// px
    pub(super) by: (f32, f32),
    /// About the node's middle, across and down.
    pub(super) scale: (f32, f32),
    pub(super) opacity: f32,
    pub(super) number: Option<f64>,
    pub(super) arrived: Option<EntranceAt>,
}

impl Moved {
    pub(super) const STILL: Moved = Moved {
        by: (0.0, 0.0),
        scale: (1.0, 1.0),
        opacity: 1.0,
        number: None,
        arrived: None,
    };

    /// Takes a node that was laid out at `rect`, and all it holds, to where it is drawn.
    /// `None` when that is the same place.
    pub(super) fn place(&self, rect: Rect) -> Option<Matrix> {
        if self.by == (0.0, 0.0) && self.scale == (1.0, 1.0) {
            return None;
        }
        let mid = rect.center();
        let mut m = Matrix::translate(mid + Point::from(self.by));
        m.pre_scale(self.scale, None);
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
            scale *= n.moved.scale.0;
        }
        match nodes.parent(at) {
            Some(up) if Some(up) != within => at = up,
            _ => return (rect, scale),
        }
        if let Kind::Scroll(s) = &get(at).kind {
            let (x, y) = s.offset();
            rect = rect.with_offset((-x, -y));
        }
    }
}

impl Tree {
    /// Lets the nodes with an [`Enter`] arrive, from the first frame that has any until the last
    /// of them has. A row and a cell that come after that stand at once.
    pub(super) fn arrive(&mut self) {
        let reduced = self.reduced;
        let place = |n: &Node| match n.motion.as_ref()?.enter? {
            Enter::Row(i) | Enter::Card(i) | Enter::Cell(i) => Some(i),
        };
        let first = !self.came && self.moving().iter().any(|n| place(self.node(*n)).is_some());
        if first {
            self.came = true;
            let mut up = std::iter::successors(self.focus, |n| self.nodes.parent(*n));
            let from = up.find_map(|n| place(self.node(n))).unwrap_or(0);
            let new = |spec, from| Entrance::new(spec, from, self.age, reduced);
            self.entrance = Some([
                new(entrances::ROWS, from),
                new(entrances::CARDS, from),
                new(entrances::GRID, 0),
            ]);
        }
        let age = self.age;
        self.entrance = (self.entrance).filter(|all| all.iter().any(|e| !e.done(age)));
        let all = self.entrance;
        for i in 0..self.moving().len() {
            let n = self.moving()[i];
            let motion = self.node_mut(n).motion.as_deref_mut();
            let motion = motion.expect("listed as moving");
            if let (Some(enter), false) = (motion.enter, motion.begun) {
                motion.begun = true;
                motion.coming = match enter {
                    Enter::Row(i) => all.map(|e| (e[0], i)),
                    Enter::Card(i) => Some(match all.filter(|_| first) {
                        Some(e) => (e[1], i),
                        None => (Entrance::new(entrances::CARDS, i, age, reduced), i),
                    }),
                    Enter::Cell(i) => all.map(|e| (e[2], i)),
                };
            }
            motion.coming = motion.coming.filter(|(e, _)| !e.done(age));
        }
    }

    /// Whether the next frame moves something though nobody acts: an arrival, a value on its way
    /// to a goal, a focused look, the plate, a recoil, a scroll, or a painter in view that reads the
    /// clock. As of the last frame.
    pub(crate) fn animating(&self) -> bool {
        let gliding = |n: &NodeId| match &self.node(*n).kind {
            Kind::Scroll(s) => s.scroll.moving() || s.scroll.following(),
            _ => false,
        };
        let lit = |n: &NodeId| f64::from(u8::from(self.focus == Some(*n)));
        self.fresh
            || self.clock_shows
            || self.entrance.is_some()
            || self.plate.busy()
            || !self.leaving.is_empty()
            || self.bump.pos != 0.0
            || self.bump.vel != 0.0
            || self.scrolls().iter().any(gliding)
            || self.targets().iter().any(|n| self.node(*n).lit != lit(n))
            || (self.moving().iter())
                .any(|n| !self.node(*n).motion.as_ref().is_some_and(|m| m.still()))
    }

    /// Puts each row that hangs from another under the node that one goes by, where this frame
    /// draws it. The lift of that node is about its middle and moves nothing under it.
    pub(super) fn hang(&mut self) {
        for i in 0..self.scrolls().len() {
            let scroll = self.scrolls()[i];
            let Some(row) = self.hangs_from(scroll) else {
                continue;
            };
            let (Some(on), Kind::Scroll(s)) = (self.current(row), &self.node(row).kind) else {
                continue;
            };
            let up = std::iter::successors(self.nodes.parent(on), |n| self.nodes.parent(*n));
            let moved = |n| self.node(n).moved.by.0;
            let moved: f32 = up.take_while(|n| *n != row).map(moved).sum();
            let from = self.node(on).rect.left - s.offset().0 + moved + self.node(row).moved.by.0;
            let rect = self.node(scroll).rect;
            let s = self.scrolled(scroll).expect("a scroll");
            s.lead = from - rect.left;
            s.scroll.max = s.furthest(rect.width());
        }
    }

    /// Tells each scroll's current target that it has come to rest, once it has. How far the scroll
    /// has to go counts in steps, from one target to the next.
    pub(super) fn rest_current(&mut self, fire: Fire) {
        for i in 0..self.scrolls().len() {
            let scroll = self.scrolls()[i];
            let Kind::Scroll(s) = &self.node(scroll).kind else {
                continue;
            };
            let Some((on, at)) = s.current.filter(|_| !s.rested) else {
                continue;
            };
            let near = (self.node(on).motion.as_ref()).is_none_or(|m| m.near());
            let to_go = (s.scroll.offset - s.scroll.destination()).abs();
            if !near || s.scroll.moving() || f64::from(to_go) >= LEFT * self.pitch(scroll, at) {
                continue;
            }
            self.scrolled(scroll).expect("a scroll").rested = true;
            self.fire(on, Event::Rest, fire);
        }
    }

    /// How far the `at`th target of `scroll` is from the one beside it, px, or how long it is when
    /// it is alone.
    pub(super) fn pitch(&self, scroll: NodeId, at: usize) -> f64 {
        let along = |t: &NodeId| match self.axis(scroll) {
            Axis::Vertical => (self.node(*t).rect.top, self.node(*t).rect.height()),
            Axis::Horizontal => (self.node(*t).rect.left, self.node(*t).rect.width()),
        };
        let held = || (self.targets().iter()).filter(|t| self.around(**t) == Some(scroll));
        let own = held().nth(at).map_or((0.0, 0.0), along);
        let beside = held().nth(at + 1).or(held().nth(at.wrapping_sub(1)));
        f64::from(beside.map_or(own.1, |t| (along(t).0 - own.0).abs()))
    }

    /// A move `dir` from `from` was refused: the container that takes it is kicked back.
    pub(super) fn kick(&mut self, from: NodeId, dir: MenuDir) {
        let (axis, step) = along(dir);
        let takes = |n: NodeId| {
            let motion = self.node(n).motion.as_ref()?;
            match motion.recoil? {
                Recoil::Each(a) | Recoil::Whole(a) => (a == axis).then_some(n),
                Recoil::Drawn => Some(n),
            }
        };
        let mut up = std::iter::successors(Some(from), |n| self.nodes.parent(*n));
        let Some(container) = up.find_map(takes) else {
            return;
        };
        if self.recoiling.replace(container) != Some(container) {
            self.bump = Spring::rest(0.0);
        }
        self.bump.vel = -BUMP_V * f64::from(step);
        self.bump_axis = axis;
    }

    /// Steps what moves by itself and leaves in each such node how it is drawn. A `fresh` tree
    /// has every value on its goal, and so has one under Reduce Motion outside a carousel, which
    /// glides with what it holds ([`Follow::Start`]).
    pub(super) fn run(&mut self, k: f64, dt: f64, fresh: bool) {
        for i in 0..self.moving().len() {
            let node = self.moving()[i];
            let glides =
                |s| matches!(&self.node(s).kind, Kind::Scroll(s) if s.to == Some(Follow::Start));
            let around = self.around(node);
            let snap = fresh || (self.reduced && !around.is_some_and(glides));
            let axis = around.map_or(Axis::Horizontal, |s| self.axis(s));
            let bump = match self.recoiling == Some(node) {
                true => self.bump.pos,
                false => 0.0,
            };
            let (age, whole) = (self.age, self.whole);
            let view = self.room_size().map_or(0.0, |size| f64::from(size.1) / k);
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
            motion.behind.step(0.0, SPRING_K, SPRING_C, dt);
            motion.behind.settle(0.0, 0.25, 4.0);
            let behind = match axis {
                Axis::Horizontal => (motion.behind.pos as f32, 0.0),
                Axis::Vertical => (0.0, motion.behind.pos as f32),
            };
            let slid = motion.slide.as_mut().map_or(0.0, |s| {
                let up = s.step(view as f32, dt, snap) * k;
                // Whole pixels at its upper end, and on the way there the same share of them.
                let way = f64::from(s.scroll.max) * k;
                match whole && way >= 0.5 {
                    true => up * way.round() / way,
                    false => up,
                }
            });
            let (mut row, mut card) = (None, EntranceAt::SETTLED);
            if let Some((entrance, i)) = motion.coming {
                match motion.enter {
                    Some(Enter::Card(_)) => card = entrance.at(i, age),
                    _ => row = Some(entrance.at(i, age)),
                }
            }
            let (right, down) = match motion.recoil {
                Some(Recoil::Whole(Axis::Horizontal)) => (bump, 0.0),
                Some(Recoil::Whole(Axis::Vertical)) => (0.0, bump),
                _ => (0.0, 0.0),
            };
            let adds = |moves: Moves, px| {
                let track = &motion.tracks[moves as usize];
                (track.as_ref()).map_or(0.0, |t| t.adds(moves.none(), px, whole))
            };
            let px = |moves, more| (adds(moves, k) + more * k) as f32;
            let rise = (1.0 - card.travel) * ENTER_RISE;
            let grown = ENTER_SCALE + (1.0 - ENTER_SCALE) * card.travel;
            // A spring runs past its goal, and nothing is smaller than gone.
            let scale = |len: f32| {
                let half = f64::from(len.max(1.0)) / 2.0;
                let own = 1.0 + adds(Moves::Scale, half) / half;
                (own * grown).max(0.001) as f32
            };
            let opacity = motion.now(Moves::Opacity).unwrap_or(1.0) * card.fade;
            n.moved = Moved {
                by: (
                    px(Moves::X, right) + behind.0,
                    px(Moves::Y, rise + down) + behind.1 - slid as f32,
                ),
                scale: (scale(n.rect.width()), scale(n.rect.height())),
                opacity: opacity.clamp(0.0, 1.0) as f32,
                number: motion.now(Moves::Number),
                arrived: row,
            };
        }
    }
}
