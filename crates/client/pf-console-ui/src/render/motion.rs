//! What moves a node by itself: its place, its size, its strength, and a number its painter
//! draws from. An owner names a goal ([`To`]) and the tree gets there. A node can also arrive
//! ([`Enter`]), leave ([`Absent`]), recoil from a refused move ([`Recoil`]), and go to the new place
//! that a layout gave it ([`super::Attr::MovesChildren`]).
//!
//! Motion changes how a node is drawn and never how it is laid out, so a frame in which only
//! motion runs edits nothing and lays nothing out. Each frame [`Tree::run`] leaves what came of
//! it in the node ([`Moved`]). The drawing, the rectangles a pointer hits and the focus plate all
//! read that.

use super::tree::{id, Follow, Kind, Node, Tree};
use super::{Axis, Event, Fire, Painted, Swap};
use crate::anim::{approach, entrances, Entrance, EntranceAt, Spring};
use crate::anim::{springs, BUMP_V, ENTER_RISE, ENTER_SCALE, SPRING_C, SPRING_K, TRAY_C, TRAY_K};
use crate::theme::fade;
use pf_client_core::menu_nav::MenuDir;
use skia_safe::{Matrix, Point, Rect};
use taffy::{NodeId, TaffyTree};

/// Where a value of a node goes, and the spring that takes it there: the stiffness and damping
/// of a token of [`crate::anim`]. A node starts on its goal, and only a new one moves it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)] // A component names what it needs.
pub(crate) struct To(pub(crate) f64, pub(crate) (f64, f64));

/// Several numbers for one painter ([`super::Look::numbers`]), each on its way to its goal, all at one
/// speed: how far each part of what it draws has lit up. As a value does, a number starts on its goal.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Numbers(pub(crate) Vec<f64>, pub(crate) Speed);

/// How a node arrives, once, and for all but the last three its place in the order at that time. Rows,
/// cards and covers arrive outward from the place of the focused one.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)] // A component names what it needs.
pub(crate) enum Enter {
    /// As a row of a list ([`entrances::ROWS`]). Its painter draws it coming, from
    /// [`super::Look::arrived`], and going where [`super::Attr::Shown`] hides it. Removed, it goes at
    /// once: the next row has its place.
    Row(usize),
    /// As a row of a list that takes the place of another one on its screen: it arrives though the
    /// rows of that one have, from the first row on.
    Anew(usize),
    /// As a card ([`entrances::CARDS`]). The tree raises it to its size and place, and fades it in.
    /// One that comes later than the first arrives on its own. It leaves as [`Absent::CARD`].
    Card(usize),
    /// As a cover in a row ([`entrances::CARDS`]). The tree raises it as it does a card, but only with
    /// the first covers of its page: one that a scroll, a filter or another order brings stands at once,
    /// and one that is removed goes at once.
    Cover(usize),
    /// As a part of a page ([`entrances::PARTS`]), from the first one on. The tree raises it to its
    /// place and fades it in. It keeps its size: a line as wide as the page would shift its first word.
    /// Under Reduce Motion it is there with its page.
    Part(usize),
    /// As a cover in a grid ([`entrances::GRID`]), so many steps after the first, and else as
    /// [`Enter::Cover`].
    Cell(usize),
    /// As a whole row of covers that one painter draws ([`entrances::CARDS`]). That draws each of them
    /// coming, by how many steps it is from the first one ([`super::Look::arrives`]).
    Line,
    /// On its own, from there. It leaves the same way.
    From(Absent),
    /// On its own, at the first speed, and it leaves at the second. The painters in it draw it coming
    /// and going, from [`super::Look::arrived`]: on a spring that runs past 1. Under Reduce Motion too,
    /// so its owner says then that both are at once.
    Drawn(Speed, Speed),
}

/// How fast a node comes or leaves, or a number of its painter goes.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)] // A component names what it needs.
pub(crate) enum Speed {
    /// On a spring: its stiffness and damping, as in [`To`].
    Spring(f64, f64),
    /// Evenly, the whole way in so many seconds. 0 is at once.
    Over(f64),
    /// Slower the nearer it is ([`approach`]): in so many seconds it goes 63 % of what is left.
    Eased(f64),
}

impl Speed {
    /// Takes `now` a step of `dt` seconds toward `to`.
    fn step(self, now: &mut Spring, to: f64, dt: f64) {
        match self {
            Speed::Spring(k, c) => now.step(to, k, c, dt),
            Speed::Over(secs) => {
                let most = if secs > 0.0 { dt / secs } else { 1.0 };
                *now = Spring::rest(now.pos + (to - now.pos).clamp(-most, most));
            }
            Speed::Eased(tau) => *now = Spring::rest(approach(now.pos, to, dt, tau)),
        }
        now.settle(to, 0.001, 0.01);
    }
}

/// How a node stands while it is not there: where it comes from or goes to, from its own place, in
/// design units. Between the two it goes at `speed` and stays in the layout as if it were there.
/// Under Reduce Motion it only fades, from `opacity`, or from nothing where that is 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Absent {
    pub(crate) x: f64,
    pub(crate) y: f64,
    /// Times its size, about its middle.
    pub(crate) scale: f64,
    pub(crate) opacity: f64,
    /// Its strength between the two goes by how much of it is there to this power. At 1 it fades evenly,
    /// at more it is as good as gone before it has left.
    pub(crate) falls: f64,
    pub(crate) speed: Speed,
}

impl Absent {
    /// Where it stands, faded out.
    pub(crate) const FADED: Absent = Absent {
        x: 0.0,
        y: 0.0,
        scale: 1.0,
        opacity: 0.0,
        falls: 1.0,
        speed: Speed::Spring(TRAY_K, TRAY_C),
    };
    /// As a card is before it arrives.
    pub(crate) const CARD: Absent = Absent {
        y: ENTER_RISE,
        scale: ENTER_SCALE,
        ..Absent::FADED
    };

    /// How strong it is while it is so far `off`, and how fast that changes.
    fn strength(&self, off: Spring) -> Spring {
        let (all, there) = (1.0 - self.opacity, (1.0 - off.pos).max(0.0));
        Spring {
            pos: self.opacity + all * there.powf(self.falls),
            vel: -all * self.falls * there.powf(self.falls - 1.0) * off.vel,
        }
    }
}

/// The speed that a bent way's own spring starts with, 1/s: it then gets about as far as 1 on the
/// springs that screens move on, which is what a spring comes to rest by.
const BENT_V: f64 = 20.0;

/// What leaves on a spring is gone after this many seconds, however far it has got. It is long
/// enough for every spring of [`crate::anim`] to get there.
const LEAVES_WITHIN: f64 = 0.6;

/// How a container takes a move along its axis that finds nothing: what it holds is pushed back
/// and springs home. The innermost one around the focused node takes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // A component names what it needs.
pub(crate) enum Recoil {
    /// Each focus target takes its share, the focused one the most, and its painter draws it from
    /// [`super::Look::recoil`]. What stands between two of them, as a heading does, takes that of
    /// the next one. The plate stays.
    Each(Axis),
    /// All it holds goes as one, the plate with it.
    Whole(Axis),
    /// All it holds is drawn pushed, either way. The plate and what a pointer hits stay.
    Drawn,
}

/// The furthest a held direction drives a setting from its place, in steps.
const PILES: f64 = 1.5;

/// What a node is set to, and what a step took it from ([`super::Attr::Value`]).
#[derive(Default)]
pub(super) struct Setting {
    now: String,
    /// The way of a step the node took since the last frame, 0 for none.
    pub(super) stepped: i32,
    was: Option<String>,
    way: f64,
    /// How far `now` is from its place, in steps, and how far it was when it set out.
    left: Spring,
    from: f64,
}

impl Setting {
    /// Only a change that a step made swaps. The speed of the swap before it stays.
    fn set(&mut self, to: String, reduced: bool) {
        let was = std::mem::replace(&mut self.now, to);
        let way = f64::from(std::mem::take(&mut self.stepped));
        if way == 0.0 || reduced || was == self.now {
            return;
        }
        self.left.pos = (self.left.pos + way).clamp(-PILES, PILES);
        // A step back that meets the one before it half-way has nowhere to go.
        self.was = (self.left.pos != 0.0).then_some(was);
        (self.way, self.from) = (way, self.left.pos);
    }

    fn step(&mut self, dt: f64, snap: bool) {
        self.stepped = 0;
        self.left.step_spec(0.0, springs::FOCUS, dt);
        self.left.settle(0.0, 0.002, 0.02);
        if snap || (self.left.pos, self.left.vel) == (0.0, 0.0) {
            (self.was, self.left) = (None, Spring::rest(0.0));
        }
    }

    pub(super) fn swap(&self) -> Option<Swap<'_>> {
        Some(Swap {
            was: self.was.as_deref()?,
            way: self.way,
            left: self.left.pos,
            from: self.from,
        })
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
    /// What the value adds to a node, where one more of it adds `px` pixels. On its goal that is
    /// whole pixels, and on the way there the same share of them. A new goal moves the
    /// node by less than a pixel, however far away it still is.
    fn adds(&self, none: f64, px: f64) -> f64 {
        let (now, all) = ((self.now.pos - none) * px, (self.far - none) * px);
        match all != 0.0 {
            true => now + (all.round() - all) * (now / all).clamp(0.0, 1.0),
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
    /// Where it goes when it leaves ([`super::Attr::Exit`]), if not back to where it came from.
    pub(super) exit: Option<Absent>,
    /// It leaves, or has left.
    pub(super) leaves: bool,
    /// How far it is from being there, 0–1.
    off: Spring,
    /// How it stands at 1. `None`: as its painter draws a row before it comes, or faded.
    absent: Option<Absent>,
    /// What takes it from the way it came to the way it goes, and how much of that is left: for how
    /// far apart the two were, and for how fast it was.
    bent: Option<[(Absent, Spring); 2]>,
    /// The tree's clock when it has left at the latest, on a spring.
    until: f64,
    /// [`super::Attr::Held`]
    pub(super) held: Option<f64>,
    /// How far it still is from where the last layout put it, px along the scroll it stands in, or down
    /// where it stands in none.
    pub(super) behind: Spring,
    /// [`super::Attr::Glides`]
    pub(super) glides: bool,
    /// How far its left, top, right and bottom side still are from where the last layout put them, px
    /// ([`super::Attr::MovesChildren`]), and what a layout has added to that since the last frame.
    sides: [Spring; 4],
    sets_out: [f64; 4],
    pub(super) recoil: Option<Recoil>,
    /// [`super::Attr::Lifts`]
    pub(super) lifts: Option<String>,
    pub(super) setting: Option<Setting>,
    /// [`super::Attr::Crossfades`]
    pub(super) former: Option<Former>,
    /// [`super::Attr::Numbers`], and where each of them is.
    numbers: Option<(Numbers, Vec<Spring>)>,
}

/// The painter that a node had before, on its way out.
pub(super) struct Former {
    pub(super) painter: Painted,
    /// How wide and high it was laid out, px.
    pub(super) size: (f32, f32),
    /// How strong it still is, 1–0. The new one has the rest.
    pub(super) left: f64,
}

impl Motion {
    /// `was` makes way for the painter that the node has now. One that comes while most of the last is
    /// still there makes way itself.
    pub(super) fn make_way(&mut self, was: Painted, size: (f32, f32)) {
        let steps = |s: &Setting| s.stepped != 0 || s.was.is_some();
        if self.setting.as_ref().is_some_and(steps) {
            self.former = None;
        } else if self.former.as_ref().is_none_or(|f| f.left < 0.5) {
            self.former = Some(Former {
                painter: was,
                size,
                left: 1.0,
            });
        }
    }

    /// Gives its painter's numbers their goals. One more than there were starts on its own.
    pub(super) fn count(&mut self, to: Option<Numbers>) {
        let had = self.numbers.take().map_or_else(Vec::new, |n| n.1);
        self.numbers = to.map(|to| {
            let new = to.0.iter().skip(had.len()).map(|goal| Spring::rest(*goal));
            let now = had.iter().copied().take(to.0.len()).chain(new).collect();
            (to, now)
        });
    }

    /// [`super::Look::numbers`]
    pub(super) fn numbers(&self) -> &[Spring] {
        self.numbers.as_ref().map_or(&[], |n| &n.1)
    }

    /// Gives it a setting, or a new one. The first one stands at once.
    pub(super) fn value(&mut self, to: Option<String>, reduced: bool) {
        match (to, &mut self.setting) {
            (Some(to), Some(setting)) => setting.set(to, reduced),
            (to, setting) => {
                *setting = to.map(|now| Setting {
                    now,
                    ..Setting::default()
                });
            }
        }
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

    fn comes_from(&self) -> Option<Absent> {
        match self.enter? {
            Enter::From(absent) => Some(absent),
            Enter::Card(_) => Some(Absent::CARD),
            _ => None,
        }
    }

    /// How it leaves, or comes. What is given for one of the two stands for the other as well.
    fn way(&self, leaves: bool) -> Option<Absent> {
        match leaves {
            true => self.exit.or(self.comes_from()),
            false => self.comes_from().or(self.exit),
        }
    }

    /// How fast it goes the way it goes now.
    fn speed(&self) -> Speed {
        match self.enter {
            Some(Enter::Drawn(comes, _)) if !self.leaves => comes,
            Some(Enter::Drawn(_, goes)) => goes,
            _ => self.way(self.leaves).unwrap_or(Absent::FADED).speed,
        }
    }

    /// Has it come from `from` from here on. One that `stood` already does that once it has left.
    pub(super) fn from(&mut self, from: Absent, stood: bool) {
        (self.enter, self.begun) = (Some(Enter::From(from)), stood);
    }

    /// Whether a node that is removed leaves, and does not go at once.
    pub(super) fn has_exit(&self) -> bool {
        self.way(true).is_some() || matches!(self.enter, Some(Enter::Drawn(..)))
    }

    /// It has left, and nothing of it is drawn.
    pub(super) fn gone(&self) -> bool {
        self.leaves && self.off.pos == 1.0
    }

    /// How much of it is there, 0–1. Its spring runs past both.
    pub(super) fn there(&self) -> f64 {
        1.0 - self.off.pos.clamp(0.0, 1.0)
    }

    /// Sends it out, or back in, from `age` on. One that is on its way turns round where it is, and
    /// goes back the way it came, at the speed of the way it goes now.
    pub(super) fn turn(&mut self, leaves: bool, age: f64) {
        if self.leaves == leaves {
            return;
        }
        if self.gone() || (leaves && self.off.pos == 0.0) {
            self.absent = self.way(leaves);
        }
        (self.leaves, self.until) = (leaves, age + LEAVES_WITHIN);
    }

    /// Has it not be there, at once.
    pub(super) fn vanish(&mut self) {
        self.off = Spring::rest(1.0);
    }

    /// Has it be there, at once.
    pub(super) fn appear(&mut self) {
        self.off = Spring::rest(0.0);
    }

    /// Has it go to `to` from where it is, which may be on its way in from elsewhere. What the two
    /// ways differ by there goes to nothing beside it, from the speed it has.
    pub(super) fn bend(&mut self, to: Absent) {
        let off = self.off;
        let Some(was) = self.absent.replace(to).filter(|_| off.pos != 0.0) else {
            return;
        };
        let part = |by: f64, fades: f64, left: Absent, per: f64| Absent {
            x: ((was.x - to.x) * by + left.x) / per,
            y: ((was.y - to.y) * by + left.y) / per,
            scale: ((was.scale - to.scale) * by + left.scale) / per,
            opacity: (fades + left.opacity) / per,
            ..to
        };
        let [is, goes_by] = [was, to].map(|way| way.strength(off));
        let far = part(off.pos, is.pos - goes_by.pos, self.bent(|s| s.pos), 1.0);
        let fast = part(off.vel, is.vel - goes_by.vel, self.bent(|s| s.vel), BENT_V);
        let goes = Spring {
            pos: 0.0,
            vel: BENT_V,
        };
        self.bent = Some([(far, Spring::rest(1.0)), (fast, goes)]);
    }

    /// What [`Self::bend`] left to go, by what `read` has of its springs.
    fn bent(&self, read: fn(&Spring) -> f64) -> Absent {
        let mut sum = Absent {
            scale: 0.0,
            ..Absent::FADED
        };
        for (by, left) in self.bent.iter().flatten() {
            let much = read(left);
            sum.x += by.x * much;
            sum.y += by.y * much;
            sum.scale += by.scale * much;
            sum.opacity += by.opacity * much;
        }
        sum
    }

    /// How far each side has to go to where the last layout put it, px, and how fast it goes.
    pub(super) fn sides_left(&self) -> [Spring; 4] {
        std::array::from_fn(|i| Spring {
            pos: self.sides[i].pos + self.sets_out[i],
            vel: self.sides[i].vel,
        })
    }

    /// Each side has so much further to go, and goes so much faster.
    pub(super) fn set_out(&mut self, by: [Spring; 4]) {
        for (i, by) in by.into_iter().enumerate() {
            self.sets_out[i] += by.pos;
            self.sides[i].vel += by.vel;
        }
    }

    /// One step of its sides. What the last layout added `waits` for the next frame.
    fn go_on(&mut self, dt: f64, waits: bool) {
        let sets_out = std::mem::take(&mut self.sets_out);
        for (side, by) in self.sides.iter_mut().zip(sets_out) {
            let later = if waits { by } else { 0.0 };
            side.pos += by - later;
            side.step_spec(0.0, springs::FOCUS, dt);
            side.settle(0.0, 0.25, 4.0);
            side.pos += later;
        }
    }

    /// Has it stand where it goes to, at once: there, or gone.
    pub(super) fn settle(&mut self) {
        self.off = Spring::rest(f64::from(u8::from(self.leaves)));
        (self.begun, self.coming) = (true, None);
        (self.behind, self.bent) = (Spring::rest(0.0), None);
        self.land();
    }

    /// Puts every value on its goal.
    pub(super) fn land(&mut self) {
        for t in self.tracks.iter_mut().flatten() {
            t.now = Spring::rest(t.to.0);
        }
        (self.sides, self.sets_out) = Default::default();
        self.reckon(0.0, true);
    }

    /// Takes each of its painter's numbers a step of `dt` seconds on, or with `snap` to its goal.
    fn reckon(&mut self, dt: f64, snap: bool) {
        let Some((Numbers(to, speed), now)) = &mut self.numbers else {
            return;
        };
        for (now, to) in now.iter_mut().zip(to) {
            match snap {
                true => *now = Spring::rest(*to),
                false => speed.step(now, *to, dt),
            }
        }
    }

    /// Goes on from where `was` is: the motion of the same thing, which left and is back.
    pub(super) fn resume(&mut self, was: &Motion) {
        (self.off, self.absent, self.behind) = (was.off, was.absent, was.behind);
        (self.begun, self.coming) = (true, was.coming);
        for (new, old) in self.tracks.iter_mut().zip(&was.tracks) {
            if let (Some(new), Some(old)) = (new, old) {
                new.now = old.now;
                new.way = (new.now.pos - new.to.0).abs();
            }
        }
        if let (Some(new), Some(old)) = (&mut self.numbers, &was.numbers) {
            (new.1.iter_mut().zip(&old.1)).for_each(|(new, old)| *new = *old);
        }
    }

    /// One step out or in, or to where a gesture holds it. Answers how far it is from being there. It
    /// has left once it first gets there: nobody sees it swing.
    fn go(&mut self, age: f64, dt: f64) -> f64 {
        if let Some(held) = self.held.filter(|_| !self.leaves) {
            self.off = Spring::rest(1.0 - held);
            return self.off.pos;
        }
        let to = f64::from(u8::from(self.leaves));
        let speed = self.speed();
        speed.step(&mut self.off, to, dt);
        for (by, left) in self.bent.iter_mut().flatten() {
            by.speed.step(left, 0.0, dt);
        }
        let goes = |(_, left): &(Absent, Spring)| (left.pos, left.vel) != (0.0, 0.0);
        self.bent = self.bent.filter(|bent| bent.iter().any(goes));
        let late = matches!(speed, Speed::Spring(..)) && age >= self.until;
        if self.leaves && (self.off.pos > 0.999 || late) {
            self.vanish();
        }
        self.off.pos
    }

    fn still(&self) -> bool {
        let there = self.behind.pos == 0.0 && self.behind.vel == 0.0;
        let held = self.held.is_some() && !self.leaves;
        let there = there && self.off.vel == 0.0 && (self.off.pos == 0.0 || held || self.gone());
        there
            && self.sides_left() == [Spring::default(); 4]
            && self.bent.is_none()
            && self.setting.as_ref().is_none_or(|s| s.was.is_none())
            && self.former.is_none()
            && self.coming.is_none()
            && self.tracks.iter().flatten().all(Track::still)
            && (self.numbers.iter()).all(|(to, now)| {
                (now.iter().zip(&to.0)).all(|(now, to)| (now.pos, now.vel) == (*to, 0.0))
            })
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
    /// How fast it goes to the place the last layout gave it, px a second ([`Motion::behind`],
    /// [`Motion::sides`]).
    pub(super) glides: (f32, f32),
    /// How much wider and higher it is drawn than it was laid out, px, and how fast that grows, px a
    /// second ([`Motion::sides`]). What it holds stands where that was laid out.
    pub(super) grown: (f32, f32),
    pub(super) grows: (f32, f32),
    /// About the node's middle, across and down.
    pub(super) scale: (f32, f32),
    pub(super) opacity: f32,
    /// The part of `by`, down, and of `scale` that it has only until it has arrived.
    pub(super) comes: (f32, f32),
    pub(super) number: Option<f64>,
    pub(super) arrived: Option<EntranceAt>,
    /// The entrance of a [`Enter::Line`], and how long the tree has been drawn.
    pub(super) line: Option<(Entrance, f64)>,
}

impl Moved {
    pub(super) const STILL: Moved = Moved {
        by: (0.0, 0.0),
        glides: (0.0, 0.0),
        grown: (0.0, 0.0),
        grows: (0.0, 0.0),
        scale: (1.0, 1.0),
        opacity: 1.0,
        comes: (0.0, 1.0),
        number: None,
        arrived: None,
        line: None,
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
/// tree's corner, or inside of `within`, a node around it: in a scroll that is in its content.
pub(super) fn stands(nodes: &TaffyTree<Node>, node: NodeId, within: Option<NodeId>) -> (Rect, f32) {
    let rect = nodes.get_node_context(node).expect("a live node").drawn();
    carried(nodes, rect, node, within)
}

/// Where motion and scrolls have `rect`, a place in the node `at` as laid out: as [`stands`] says.
pub(super) fn carried(
    nodes: &TaffyTree<Node>,
    mut rect: Rect,
    mut at: NodeId,
    within: Option<NodeId>,
) -> (Rect, f32) {
    let get = |n| nodes.get_node_context(n).expect("a live node");
    let mut scale = 1.0;
    loop {
        let n = get(at);
        if let Some(m) = n.moved.place(n.drawn()) {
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

/// Where `node`, drawn `on` screen now, is at the place the last layout gave it
/// ([`super::Attr::MovesChildren`]), px.
pub(super) fn laid_out(nodes: &TaffyTree<Node>, node: NodeId, on: Rect) -> Rect {
    let get = |n| nodes.get_node_context(n).expect("a live node");
    let grown = get(node).moved.grown;
    let up = std::iter::successors(Some(node), |n| nodes.parent(*n));
    let left = up.map(|n| get(n).sides_left().map(|s| s.pos as f32));
    let by = left.fold((0.0, 0.0), |by, s| (by.0 - s[0], by.1 - s[1]));
    let size = (on.width() - grown.0, on.height() - grown.1);
    Rect::from_xywh(on.left + by.0, on.top + by.1, size.0, size.1)
}

impl Tree {
    /// Lets the nodes with an [`Enter`] arrive, from the first frame that has any until the last
    /// of them has. Covers do so apart from the rest: a page may be there before its titles are. But for
    /// a card what comes after that stands at once, and so does a part of a tree that comes whole
    /// ([`Tree::land_in_place`]).
    pub(super) fn arrive(&mut self) {
        let reduced = self.reduced;
        let place = |n: &Node| match n.motion.as_ref()?.enter? {
            Enter::Row(i) | Enter::Card(i) | Enter::Cover(i) => Some(i),
            Enter::Cell(i) | Enter::Part(i) => Some(i),
            Enter::Line => Some(0),
            Enter::Anew(_) | Enter::From(_) | Enter::Drawn(..) => None,
        };
        let covers = |e| matches!(e, Enter::Cover(_) | Enter::Cell(_) | Enter::Line);
        let (mut first, age) = ([false; 2], self.age);
        for of in [0, 1] {
            let comes = |n: &Node| {
                let enter = n.motion.as_ref().and_then(|m| m.enter);
                place(n).is_some() && enter.is_some_and(|e| usize::from(covers(e)) == of)
            };
            if !self.came[of] && self.moving().iter().any(|n| comes(self.node(*n))) {
                (self.came[of], first[of]) = (true, true);
                let mut up = std::iter::successors(self.focus, |n| self.nodes.parent(*n));
                let from = up.find_map(|n| place(self.node(n))).unwrap_or(0);
                let new = |spec, from| Entrance::new(spec, from, age, reduced);
                self.entrance[of] = Some([
                    new(entrances::ROWS, from),
                    new(entrances::CARDS, from),
                    new(entrances::GRID, 0),
                    new(entrances::PARTS, 0),
                ]);
            }
            self.entrance[of] = (self.entrance[of]).filter(|all| all.iter().any(|e| !e.done(age)));
        }
        let (entrance, [first, _]) = (self.entrance, first);
        let whole = self.in_place && self.fresh && reduced;
        for i in 0..self.moving().len() {
            let n = self.moving()[i];
            let motion = self.node_mut(n).motion.as_deref_mut();
            let motion = motion.expect("listed as moving");
            if let (Some(enter), false) = (motion.enter, motion.begun) {
                motion.begun = true;
                let all = entrance[usize::from(covers(enter))];
                motion.coming = match enter {
                    Enter::Row(i) => all.map(|e| (e[0], i)),
                    Enter::Anew(i) => Some((Entrance::new(entrances::ROWS, 0, age, reduced), i)),
                    Enter::Card(i) => Some(match all.filter(|_| first) {
                        Some(e) => (e[1], i),
                        None => (Entrance::new(entrances::CARDS, i, age, reduced), i),
                    }),
                    Enter::Cover(i) => all.map(|e| (e[1], i)),
                    Enter::Line => all.map(|e| (e[1], 0)),
                    Enter::Cell(i) => all.map(|e| (e[2], i)),
                    Enter::Part(i) => all.filter(|_| !reduced).map(|e| (e[3], i)),
                    Enter::From(_) | Enter::Drawn(..) => {
                        motion.absent = motion.comes_from();
                        if !whole {
                            motion.vanish();
                        }
                        None
                    }
                };
            }
            motion.coming = motion.coming.filter(|(e, _)| !e.done(age));
        }
    }

    /// Whether the next frame moves something though nobody acts: what arrives or leaves, a value on
    /// its way to a goal, a focused look, the plate, a recoil, a scroll, a painter in view that reads the
    /// clock, or a picture on its way to another scope. As of the last frame.
    pub(crate) fn animating(&self) -> bool {
        let gliding = |n: &NodeId| match &self.node(*n).kind {
            Kind::Scroll(s) => {
                let sides = s.start.pos != 0.0 || s.end.pos != 0.0;
                s.scroll.moving() || s.scroll.following() || sides
            }
            _ => false,
        };
        let focus = self.shows_focus();
        let lit = |n: &NodeId| f64::from(u8::from(focus == Some(*n)));
        self.fresh
            || self.clock_shows
            || !self.flights.air.is_empty()
            || self.plate.busy()
            || self.flash != 0.0
            || self.bump.pos != 0.0
            || self.bump.vel != 0.0
            || self.scrolls().iter().chain(self.coasting()).any(gliding)
            || self.targets().iter().any(|n| self.node(*n).lit != lit(n))
            || (self.moving().iter())
                .any(|n| !self.node(*n).motion.as_ref().is_some_and(|m| m.still()))
    }

    /// Puts each row that hangs from another under the node that one goes by, where this frame
    /// draws it, on its way to a new place too. The lift of that node is about its middle and moves
    /// nothing under it.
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
            let on = self.node(on);
            let left = on.rect.left + on.sides_left()[0].pos as f32;
            let from = left - s.offset().0 + moved + self.node(row).moved.by.0;
            let rect = self.node(scroll).rect;
            let s = self.scrolled(scroll).expect("a scroll");
            s.lead = from - rect.left;
            s.scroll.max = s.furthest(rect.width());
        }
    }

    /// Tells each scroll's current target that it has come to rest, once it has. How far the scroll
    /// has to go counts in steps, from one target to the next.
    pub(super) fn rest_current(&mut self, fire: Fire) {
        if self.deaf() {
            return;
        }
        for i in 0..self.scrolls().len() {
            let scroll = self.scrolls()[i];
            let Kind::Scroll(s) = &self.node(scroll).kind else {
                continue;
            };
            let Some((on, at)) = s.current.filter(|_| !s.rested) else {
                continue;
            };
            let least = LEFT * self.pitch(scroll, at);
            let near = |m: &Motion| m.near() && m.sides_left().iter().all(|s| s.pos.abs() <= least);
            let near = self.node(on).motion.as_deref().is_none_or(near);
            let to_go = (s.scroll.offset - s.scroll.destination()).abs();
            if !near || s.scroll.moving() || f64::from(to_go) >= least {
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
    /// glides with what it holds ([`Follow::Start`], [`super::Attr::Carousel`]). What has left with
    /// that is taken away.
    pub(super) fn run(&mut self, k: f64, dt: f64, fresh: bool) {
        let mut gone = false;
        for i in 0..self.moving().len() {
            let node = self.moving()[i];
            let glides =
                |s| matches!(&self.node(s).kind, Kind::Scroll(s) if s.to == Some(Follow::Start));
            let around = self.around(node);
            let rides =
                || around.is_some_and(glides) || self.up(node).any(|n| self.node(n).carousel);
            let snap = fresh || (self.reduced && !rides());
            let (axis, spring) = match around {
                Some(s) => (self.axis(s), (SPRING_K, SPRING_C)),
                None => (Axis::Vertical, (TRAY_K, TRAY_C)),
            };
            // A list follows focus from the next frame on ([`Self::aim`]). What it holds sets out with
            // it, so that the focused row stands still on screen.
            let waits = around.is_some_and(|s| match &self.node(s).kind {
                Kind::Scroll(s) => s.to != Some(Follow::Start) && !s.scroll.moving(),
                _ => false,
            });
            let bump = match self.recoiling == Some(node) {
                true => self.bump.pos,
                false => 0.0,
            };
            let (age, reduced) = (self.age, self.reduced);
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
            motion.reckon(dt, snap);
            if let Some(setting) = &mut motion.setting {
                setting.step(dt, fresh || reduced);
            }
            if let Some(former) = &mut motion.former {
                former.left = approach(former.left, 0.0, dt, fade::STATE);
            }
            (motion.former).take_if(|f| fresh || f.left < 0.01);
            motion.behind.step(0.0, spring.0, spring.1, dt);
            motion.behind.settle(0.0, 0.25, 4.0);
            let along = |v: f64| match axis {
                Axis::Horizontal => (v as f32, 0.0),
                Axis::Vertical => (0.0, v as f32),
            };
            let (behind, glides) = (along(motion.behind.pos), along(motion.behind.vel));
            if motion.sides_left() != [Spring::default(); 4] {
                motion.go_on(dt, waits);
                if fresh || reduced {
                    motion.sides = Default::default();
                }
            }
            let sides = motion.sides;
            let longer = |of: fn(&Spring) -> f64| {
                let by = |i: usize| (of(&sides[i + 2]) - of(&sides[i])) as f32;
                (by(0), by(1))
            };
            let (mut row, mut card, mut line) = (None, EntranceAt::SETTLED, None);
            if let Some((entrance, i)) = motion.coming {
                match motion.enter {
                    Some(Enter::Row(_) | Enter::Anew(_)) => row = Some(entrance.at(i, age)),
                    Some(Enter::Line) => line = Some((entrance, age)),
                    _ => card = entrance.at(i, age),
                }
            }
            let was = motion.gone();
            let off = motion.go(age, dt);
            gone |= !was && motion.gone();
            let mut absent = motion.absent.unwrap_or(Absent::FADED);
            let mut bent = motion.bent(|s| s.pos);
            if reduced {
                (bent.x, bent.y, bent.scale) = (0.0, 0.0, 0.0);
                // What would only move comes from nothing.
                let faded = Some(absent.opacity).filter(|o| *o < 1.0);
                absent = Absent {
                    opacity: faded.unwrap_or(0.0),
                    falls: absent.falls,
                    ..Absent::FADED
                };
            }
            let painter = match motion.enter {
                Some(Enter::Row(_) | Enter::Anew(_)) => !reduced,
                Some(Enter::Drawn(..)) => true,
                _ => false,
            };
            if painter && motion.absent.is_none() && off != 0.0 {
                let at = row.unwrap_or(EntranceAt::SETTLED);
                row = Some(EntranceAt {
                    travel: at.travel * (1.0 - off),
                    fade: at.fade * (1.0 - off).clamp(0.0, 1.0),
                });
                absent.opacity = 1.0;
            }
            let (right, down) = match motion.recoil {
                Some(Recoil::Whole(Axis::Horizontal)) => (bump, 0.0),
                Some(Recoil::Whole(Axis::Vertical)) => (0.0, bump),
                _ => (0.0, 0.0),
            };
            let adds = |moves: Moves, px| {
                let track = &motion.tracks[moves as usize];
                (track.as_ref()).map_or(0.0, |t| t.adds(moves.none(), px))
            };
            let px = |moves, more| (adds(moves, k) + more * k) as f32;
            let rise = (1.0 - card.travel) * ENTER_RISE + absent.y * off + bent.y;
            let grown = match motion.enter {
                Some(Enter::Part(_)) => 1.0,
                _ => ENTER_SCALE + (1.0 - ENTER_SCALE) * card.travel,
            };
            let comes = (((1.0 - card.travel) * ENTER_RISE * k) as f32, grown as f32);
            let grown = grown * (1.0 + (absent.scale - 1.0) * off + bent.scale);
            let strength = absent.strength(motion.off).pos + bent.opacity;
            let strength = card.fade * strength;
            // A spring runs past its goal, and nothing is smaller than gone.
            let scale = |len: f32| {
                let half = f64::from(len.max(1.0)) / 2.0;
                let own = 1.0 + adds(Moves::Scale, half) / half;
                (own * grown).max(0.001) as f32
            };
            let opacity = motion.now(Moves::Opacity).unwrap_or(1.0) * strength;
            n.moved = Moved {
                by: (
                    px(Moves::X, right + absent.x * off + bent.x) + behind.0 + sides[0].pos as f32,
                    px(Moves::Y, rise + down) + behind.1 + sides[1].pos as f32,
                ),
                glides: (
                    glides.0 + sides[0].vel as f32,
                    glides.1 + sides[1].vel as f32,
                ),
                grown: longer(|s| s.pos),
                grows: longer(|s| s.vel),
                scale: (scale(n.rect.width()), scale(n.rect.height())),
                opacity: opacity.clamp(0.0, 1.0) as f32,
                comes,
                number: motion.now(Moves::Number),
                arrived: row,
                line,
            };
        }
        if gone {
            // A plate with nothing else to go to is gone with what it was on.
            let rides = |on| self.up(on).any(|n| self.node(n).gone());
            if self.shows_focus().is_none() && self.under_plate().is_some_and(rides) {
                self.plate.hide();
            }
            self.clear_away();
        }
    }

    /// Has each node that lifts another one ([`super::Attr::Lifts`]) as far on the way to that one's
    /// place and size as it is from being there. One that goes back shows what it showed there, and the
    /// node itself then turns from that into what it shows now. It has the focus plate as it is back.
    pub(super) fn lift(&mut self) {
        let were = std::mem::take(&mut self.lifted);
        for i in 0..self.moving().len() {
            let node = self.moving()[i];
            let motion = self.node(node).motion.as_deref().expect("listed as moving");
            let Some(name) = motion.lifts.as_ref() else {
                continue;
            };
            let called = |n: &Node| n.id.as_ref() == Some(name);
            let (off, leaves) = (motion.off.pos as f32, motion.leaves);
            let Some(from) = self.find(self.root(), &called) else {
                continue;
            };
            if self.reduced {
                // It stands at once where it goes, and the other one where it comes back.
                self.lifted.extend((!leaves).then_some((from, node)));
                continue;
            }
            self.lifted.push((from, node));
            let [at, to] = [from, node].map(|n| stands(&self.nodes, n, None).0);
            let moved = &mut self.node_mut(node).moved;
            moved.by.0 += (at.left - to.left) * off;
            moved.by.1 += (at.top - to.top) * off;
            moved.grown.0 += (at.width() - to.width()) * off;
            moved.grown.1 += (at.height() - to.height()) * off;
            let former = self.node_mut(from).motion.as_mut();
            if let Some(former) = former.and_then(|m| m.former.as_mut()).filter(|_| leaves) {
                former.left = 1.0;
            }
        }
        if self.lifted.iter().any(|l| self.plate.goes_to(id(l.0))) {
            self.plate.stay_behind();
        }
        let is = |all: &[(NodeId, NodeId)]| all.iter().any(|l| Some(l.0) == self.focus);
        if is(&were) && !is(&self.lifted) {
            self.plate.start_over();
        }
    }
}
