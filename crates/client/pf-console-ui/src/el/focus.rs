//! Focus on the element tree: which target a direction reaches, and the plate behind it.
//!
//! Search, modelled on the tvOS focus engine: of the targets ahead in the direction, one
//! that overlaps the current target across the axis wins, then the nearest, then the most
//! centred. A [`Group`] is searched before the rest of the tree along the axes it holds;
//! a group with an id hands focus back to the child it last had.
//!
//! [`Plate`] is one sprung rounded rect that morphs from target to target behind the
//! focused node. Its leading edge runs ahead and its trailing edge overshoots into it, so
//! one motion stretches it on the way and squashes it on arrival. With no target it fades
//! out. Under Reduce Motion it jumps and fades. Pinned by `el::tests`.

use crate::anim::{Spring, SpringSpec};
use crate::theme::{fade, fill, stroke, Frame};
use pf_client_core::menu_nav::MenuDir;
use skia_safe::{gradient, BlurStyle, Canvas, Color4f, MaskFilter, Point, RRect, Rect, TileMode};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

/// A focus container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// Left and Right stay inside; Up and Down leave.
    Row,
    /// Up and Down stay inside; Left and Right leave.
    Column,
    /// Every direction stays inside while a target lies that way.
    Grid,
}

impl Group {
    pub(crate) fn holds(self, dir: MenuDir) -> bool {
        match self {
            Group::Row => matches!(dir, MenuDir::Left | MenuDir::Right),
            Group::Column => matches!(dir, MenuDir::Up | MenuDir::Down),
            Group::Grid => true,
        }
    }
}

/// How `to` ranks as the next target from `from` going `dir`; lower is better. `None`
/// when it is not ahead.
pub(crate) fn score(from: Rect, to: Rect, dir: MenuDir) -> Option<(u8, f32, f32)> {
    let (f, t) = (from.center(), to.center());
    let overlap = |a0: f32, a1: f32, b0: f32, b1: f32| a1.min(b1) - a0.max(b0);
    let (ahead, gap, across, off) = match dir {
        MenuDir::Right => (
            t.x - f.x,
            to.left - from.right,
            overlap(from.top, from.bottom, to.top, to.bottom),
            t.y - f.y,
        ),
        MenuDir::Left => (
            f.x - t.x,
            from.left - to.right,
            overlap(from.top, from.bottom, to.top, to.bottom),
            t.y - f.y,
        ),
        MenuDir::Down => (
            t.y - f.y,
            to.top - from.bottom,
            overlap(from.left, from.right, to.left, to.right),
            t.x - f.x,
        ),
        MenuDir::Up => (
            f.y - t.y,
            from.top - to.bottom,
            overlap(from.left, from.right, to.left, to.right),
            t.x - f.x,
        ),
    };
    (ahead > 0.5).then_some((u8::from(across <= 0.0), gap.max(0.0), off.abs()))
}

/// The plate's travel: the focus spring. The size it morphs through rides it too.
pub const TRAVEL: SpringSpec = crate::anim::springs::FOCUS;
/// The leading edge, quicker than [`TRAVEL`]: it covers most of the hop first.
const LEAD: SpringSpec = SpringSpec {
    response: 0.18,
    damping: 0.85,
};
/// The trailing edge, softer: it lags, then runs a little past its target into the front.
/// One motion stretches the plate on the way and squashes it on arrival: on a one-card hop
/// about 1.35× at 50 ms, 0.92× at 220 ms, settled by 0.55 s.
const TRAIL: SpringSpec = SpringSpec {
    response: 0.36,
    damping: 0.62,
};
/// An axis leads and trails only when the hop's unit direction moves along it this much.
const AXIS_MIN: f64 = 0.3;
/// Plate growth past its target, design units. A surface that holds a focus target keeps at
/// least this much room round it.
pub(crate) const OUTSET: f32 = 7.0;
/// The plate's shadow, design units: how far it falls, its blur, and how far past the plate
/// it reaches. The blur fades out within three times itself.
const SHADOW_DROP: f32 = 10.0;
const SHADOW_BLUR: f32 = 12.0;
pub(crate) const SHADOW_REACH: f32 = SHADOW_DROP + 3.0 * SHADOW_BLUR;
/// The plate's rim, design units: centred on the plate's edge, or inside the edge of a flush
/// target ([`super::El::flush`]).
const RIM: f32 = 1.5;
/// A flush plate's rim strength: one bright line in place of the lit glass.
const FLUSH_RIM: f32 = 0.9;
/// Stretch and squash saturate toward these fractions of the plate's length.
const STRETCH_MAX: f64 = 0.5;
const SQUASH_MAX: f64 = 0.12;
/// Of a stretch, the share the cross axis gives up; of a squash, the share it bulges.
const THIN: f64 = 0.2;
const BULGE: f64 = 0.6;
/// Seconds within which a soft plate's drawn length follows its edges ([`Soft::spans`]): one frame
/// at 120 Hz. The stretch looks the same, and no side changes its speed at once.
const SPAN: f64 = 0.008;

/// A plate's name in a [`Handoff`]: unique across trees, never 0.
static NEXT_PLATE: AtomicU64 = AtomicU64::new(1);

/// Where a plate stood when it gave up focus: device px, so any tree can read it.
#[derive(Clone, Copy)]
struct Handoff {
    owner: u64,
    rect: Rect,
    corner: f32,
    frame: u64,
    taken: bool,
}

/// The element layer's share of a [`Frame`]: whether focus sleeps in the layer painting now,
/// the running census of focus targets, and the plate handed from one tree to another.
#[derive(Default)]
pub struct Ledger {
    /// Focus is on the shell's tab strip, not in the layer painting now: its trees step
    /// their plates without drawing them, so one plate shows. Set by the shell per layer.
    dormant: Cell<bool>,
    /// Focus targets placed inside the running [`Ledger::census`]; `None` outside one.
    census: Cell<Option<usize>>,
    /// The last plate to give up focus, for a plate in another tree to glide on from.
    handoff: Cell<Option<Handoff>>,
    /// Frames since the first; a handoff keeps for its frame and the next.
    frame: u64,
}

impl Ledger {
    /// The next frame's: the handoff carries over, the rest starts again.
    pub(crate) fn next(&self) -> Ledger {
        Ledger {
            handoff: Cell::new(self.handoff.get()),
            frame: self.frame + 1,
            ..Ledger::default()
        }
    }

    pub fn set_dormant(&self, on: bool) {
        self.dormant.set(on);
    }

    pub(crate) fn dormant(&self) -> bool {
        self.dormant.get()
    }

    /// Runs `paint` and answers how many focus targets it placed. A tree counts its own;
    /// focus drawn outside a tree [`Ledger::claim`]s it. Zero is a surface focus cannot enter.
    pub fn census(&self, paint: impl FnOnce()) -> usize {
        let outer = self.census.replace(Some(0));
        paint();
        let n = self.census.replace(outer).unwrap_or(0);
        self.claim(n);
        n
    }

    /// `n` more focus targets for the running [`Ledger::census`]; nothing outside one.
    pub fn claim(&self, n: usize) {
        self.census.set(self.census.get().map(|m| m + n));
    }

    /// `owner`'s plate just gave up focus at `rect`, device px.
    pub(crate) fn offer(&self, owner: u64, rect: Rect, corner: f32) {
        self.handoff.set(Some(Handoff {
            owner,
            rect,
            corner,
            frame: self.frame,
            taken: false,
        }));
    }

    /// The rect another plate left this frame or the last, once: a plate that takes it
    /// glides on from there, and the one that left hides.
    pub(crate) fn take(&self, taker: u64) -> Option<(Rect, f32)> {
        let mut o = (self.handoff.get())
            .filter(|o| o.owner != taker && !o.taken && self.frame <= o.frame + 1)?;
        o.taken = true;
        self.handoff.set(Some(o));
        Some((o.rect, o.corner))
    }

    /// Drop any rect a plate left: nothing drawn since should glide from it.
    pub(crate) fn forget_handoff(&self) {
        self.handoff.set(None);
    }

    /// Another plate took up where `owner`'s left off.
    pub(crate) fn taken_from(&self, owner: u64) -> bool {
        (self.handoff.get()).is_some_and(|o| o.owner == owner && o.taken)
    }
}

/// Sprung rect behind the focused node. It springs in its scroll's content space, so it
/// rides a scrolling list rigidly and only its own travel lags. In flight its leading edge
/// runs ahead and its trailing edge overshoots into it, so it stretches, squashes and settles
/// as one motion; with nothing to rest on it glides on and fades out, and never freezes on
/// a stale rect.
#[derive(Default)]
pub struct Plate {
    /// left, top, right, bottom, corner, in `space`'s content px; `None` until the first
    /// target.
    edges: Option<[Spring; 5]>,
    /// Width and height on [`TRAVEL`]: the size the plate morphs through, which its span is
    /// measured against.
    size: [Spring; 2],
    /// Came in from another tree or scroll this hop. Its viewport would cut it on the way
    /// in, so it draws unclipped until it lands.
    arriving: bool,
    /// Where the edges are springing to: the last target's rect and corner.
    goal: [f64; 5],
    /// Target the plate is travelling to or resting on.
    to: Option<super::Id>,
    /// Scroll whose content the plate lives in, and that scroll's shift this frame.
    space: Option<super::Id>,
    shift: (f32, f32),
    /// Seconds on the plate's own clock.
    t: f64,
    /// Unit direction of the last hop: which edges lead and which trail.
    axis: (f64, f64),
    /// Travelling: to a new target, or after one that moved under it. Cleared on landing.
    armed: bool,
    /// Opacity 0..1, easing toward `fade_to`.
    shown: f64,
    fade_to: f64,
    /// OK went down: the plate's scale, springing back to 1.
    press: Option<Spring>,
    /// This plate's name in a [`Handoff`]; 0 until first asked.
    id: u64,
    /// Focus arrived with nothing on screen: this frame the plate waits, unseen, for a plate
    /// leaving another tree ([`Ledger::take`]); `fresh` if it had never been drawn.
    waiting: bool,
    fresh: bool,
    /// Reduce Motion as of the last frame that stepped the plate: a press reads it.
    reduced: bool,
    /// The target takes its focus flush ([`super::El::flush`]), and how far the plate has
    /// gone there, 0 to 1 on [`TRAVEL`]: the outset, wash and shadow give way to a rim.
    flush: bool,
    flat: Spring,
    /// Its tree appears at once and takes no plate from another: the first plate lands on
    /// its target in the frame the tree first paints, with or without Reduce Motion.
    in_place: bool,
    /// What a soft plate eases. `None` has it all there at once.
    soft: Option<Soft>,
    /// What the last draw held back of a squash's bulge on each side ([`held`]), px.
    holds: [f32; 4],
    /// What it held back as the plate passed to another scroll, and how much of the hold is still
    /// that one: 1 then, to 0 on [`LEAD`]. The two scrolls have other edges, so the hold changes
    /// over on the way.
    held_before: [f32; 4],
    before: Spring,
    /// It has just passed to another scroll, and goes as fast in that one's content as on screen.
    passed: bool,
    /// How fast the target went as the plate last went along with it ([`Plate::ride`]), px a second.
    /// `None` until it goes along with a target it has just set out for.
    rode: Option<(f32, f32)>,
}

/// What a soft plate eases of its shape.
#[derive(Clone, Copy, PartialEq)]
struct Soft {
    /// How far width and height give way to a stretch or a squash of the other ([`cross`]), on
    /// [`LEAD`]: a plate that lands fast bulges without a jolt.
    gives: [Spring; 2],
    /// The drawn length along each axis, of the width and the height ([`ratio`]), eased over
    /// [`SPAN`]. The edges can be much closer than the shortest length that is drawn. On a turn they
    /// part within 3 ms, and without this the drawn trailing edge would stop dead there.
    spans: [f64; 2],
}

impl Soft {
    const REST: Soft = Soft {
        gives: [Spring { pos: 0.0, vel: 0.0 }; 2],
        spans: [1.0; 2],
    };
}

impl Plate {
    /// A plate that eases what its shape would do at once.
    pub(crate) fn soft() -> Plate {
        Plate {
            soft: Some(Soft::REST),
            ..Plate::default()
        }
    }

    /// Chase `target`, `id`'s content rect in the scroll `space` shifted by `shift` this
    /// frame, by `dt` seconds. Dormant, it fades out on the way; a plate that had faded
    /// out starts over on its target instead of gliding in from where it vanished.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn step(
        &mut self,
        id: super::Id,
        target: Rect,
        corner: f32,
        dt: f64,
        space: Option<super::Id>,
        shift: (f32, f32),
        ui: &Frame,
    ) {
        // A new scroll: carry the plate over where it stands on screen.
        if let Some(e) = self.edges.as_mut().filter(|_| space != self.space) {
            let (dx, dy) = (
                f64::from(shift.0 - self.shift.0),
                f64::from(shift.1 - self.shift.1),
            );
            for (i, d) in [dx, dy, dx, dy].into_iter().enumerate() {
                e[i].pos += d;
                self.goal[i] += d;
            }
            self.arriving = true;
        }
        self.space = space;
        self.shift = shift;
        let from = self.goal;
        self.goal = goal(target, corner);
        let reduced = ui.reduce_motion;
        self.reduced = reduced;
        let live = !ui.el.dormant();
        if self.to != Some(id) {
            self.armed = true;
            // Off the last target it goes on as fast as that one took it along.
            let rode = self.rode.take().unwrap_or_default();
            self.speed_up(rode);
            let (dx, dy) = (
                self.goal[0] + self.goal[2] - from[0] - from[2],
                self.goal[1] + self.goal[3] - from[1] - from[3],
            );
            if dx.hypot(dy) > 1.0 {
                self.turn((dx / dx.hypot(dy), dy / dx.hypot(dy)));
            }
            if reduced {
                self.shown = 0.0;
            }
        }
        self.to = Some(id);
        // Nothing on screen and focus arriving: wait one frame, unseen, for a plate leaving
        // another tree to glide on from. The leaving tree may paint after this one.
        let empty = self.edges.is_none() || self.shown == 0.0;
        if empty && live && !reduced && !self.waiting && !self.in_place {
            self.waiting = true;
            self.fresh = self.edges.is_none();
            self.rest_on(self.goal);
            self.shown = 0.0;
            self.armed = true;
            return;
        }
        if std::mem::take(&mut self.waiting) && empty && self.fresh {
            // No plate left one: the first appears in place.
            self.shown = 1.0;
        }
        if self.edges.is_none() {
            self.shown = if live && (self.in_place || !reduced) {
                1.0
            } else {
                0.0
            };
        }
        if reduced || self.edges.is_none() || self.shown == 0.0 {
            self.rest_on(self.goal);
        }
        self.travel(dt, live);
    }

    /// The target `id` stands on `target` now and glides `speed` px a second: a plate that is on it
    /// or on its way there goes along, and what it has left to travel stays the same. One that has
    /// just set out for it gives up that speed of its own, and so goes on as fast as it went.
    pub(crate) fn ride(&mut self, id: super::Id, target: Rect, corner: f32, speed: (f32, f32)) {
        let (Some(edges), true) = (self.edges.as_mut(), self.to == Some(id)) else {
            return;
        };
        let was = std::mem::replace(&mut self.goal, goal(target, corner));
        let by: [f64; 5] = std::array::from_fn(|i| self.goal[i] - was[i]);
        for (edge, by) in edges.iter_mut().zip(by) {
            edge.pos += by;
        }
        for (i, size) in self.size.iter_mut().enumerate() {
            size.pos += by[i + 2] - by[i];
        }
        if self.rode.replace(speed).is_none() {
            self.speed_up((-speed.0, -speed.1));
        }
    }

    /// The plate goes `by` px a second faster by itself.
    fn speed_up(&mut self, by: (f32, f32)) {
        let edges = self.edges.iter_mut().flatten();
        for (edge, by) in edges.zip([by.0, by.1].repeat(2)) {
            edge.vel += f64::from(by);
        }
    }

    /// All that the plate is among moved `by` px down, and the plate goes along.
    pub(crate) fn carry(&mut self, by: f32) {
        let by = f64::from(by);
        for i in [1, 3] {
            self.goal[i] += by;
            if let Some(edges) = self.edges.as_mut() {
                edges[i].pos += by;
            }
        }
    }

    /// The plate leaves a scroll for the scroll `space`, shifted by `shift` this frame: it stands
    /// `by` px further in that one's content and goes `speed` px a second faster, and has `strength` of
    /// its opacity left, so that on screen it goes on as it went. The next hop's way is told from
    /// where its last goal is there.
    pub(crate) fn pass(
        &mut self,
        by: (f32, f32),
        speed: (f32, f32),
        strength: f32,
        space: Option<super::Id>,
        shift: (f32, f32),
    ) {
        let Some(edges) = self.edges.as_mut() else {
            return;
        };
        self.shown *= f64::from(strength);
        for (edge, (by, speed)) in edges
            .iter_mut()
            .zip([(by.0, speed.0), (by.1, speed.1)].repeat(2))
        {
            edge.pos += f64::from(by);
            edge.vel += f64::from(speed);
        }
        for (goal, by) in self.goal.iter_mut().zip([by.0, by.1].repeat(2)) {
            *goal += f64::from(by);
        }
        (self.space, self.shift, self.arriving) = (space, shift, true);
        (self.held_before, self.before) = (self.holds, Spring::rest(1.0));
        self.passed = true;
    }

    /// The content of the plate's scroll goes `speed` px a second on screen. A scroll shows that
    /// from its second frame on: a plate that passed to it in the first gives up as much there, and
    /// so goes on as fast as it went on screen.
    pub(crate) fn goes_with(&mut self, speed: (f32, f32)) {
        if !std::mem::take(&mut self.passed) {
            return;
        }
        self.speed_up((-speed.0, -speed.1));
    }

    /// Has the plate stretch along `axis` from here on. The axis says which edge a stretched plate
    /// keeps its length from, so both edges move by what keeps it where it is drawn, and as fast.
    fn turn(&mut self, axis: (f64, f64)) {
        let was = std::mem::replace(&mut self.axis, axis);
        let Some(e) = self.edges.as_mut() else {
            return;
        };
        for (i, (was, now)) in [(was.0, axis.0), (was.1, axis.1)].into_iter().enumerate() {
            let (lo, hi, size) = (e[i], e[i + 2], self.size[i]);
            let soft = self.soft.map(|s| s.spans[i]);
            let to = ratio(lo.pos, hi.pos, size.pos);
            let off = |t: f64| {
                let [lo, hi, size] = [lo, hi, size].map(|s| s.pos + s.vel * t);
                let long = match soft {
                    Some(long) => long + (to - long) * t / SPAN,
                    None => ratio(lo, hi, size),
                };
                span(lo, hi, size, long, leader(was)).0 - span(lo, hi, size, long, leader(now)).0
            };
            const SOON: f64 = 1e-4;
            let (by, vel) = (off(0.0), (off(SOON) - off(0.0)) / SOON);
            for edge in [i, i + 2] {
                e[edge].pos += by;
                e[edge].vel += vel;
            }
        }
    }

    /// At rest on `at` (left, top, right, bottom, corner), at its own size and look.
    fn rest_on(&mut self, at: [f64; 5]) {
        self.edges = Some(at.map(Spring::rest));
        self.size = [Spring::rest(at[2] - at[0]), Spring::rest(at[3] - at[1])];
        self.flat = Spring::rest(f64::from(u8::from(self.flush)));
        self.soft = self.soft.map(|_| Soft::REST);
        self.before = Spring::rest(0.0);
        self.passed = false;
        self.rode = Some((0.0, 0.0));
    }

    /// Whether the first plate lands at once in place, taking none from another tree.
    pub(crate) fn set_in_place(&mut self, in_place: bool) {
        self.in_place = in_place;
    }

    /// Whether the next target takes its focus flush on its edge.
    pub(crate) fn set_flush(&mut self, flush: bool) {
        self.flush = flush;
    }

    /// No target this frame: the plate glides on to its last goal and fades out, riding
    /// its scroll at `shift` while that scroll is drawn.
    pub(crate) fn lose(&mut self, dt: f64, shift: Option<(f32, f32)>, ui: &Frame) {
        self.reduced = ui.reduce_motion;
        if let Some(s) = shift {
            self.shift = s;
        }
        self.waiting = false;
        self.travel(dt, false);
    }

    /// This plate's name in a handoff.
    pub(crate) fn id(&mut self) -> u64 {
        if self.id == 0 {
            self.id = NEXT_PLATE.fetch_add(1, Ordering::Relaxed);
        }
        self.id
    }

    /// Showing, and staying: what a plate is when it can hand off.
    pub(crate) fn live(&self) -> bool {
        self.fade_to == 1.0 && self.shown > 0.0
    }

    /// Waiting this frame for a plate to glide on from.
    pub(crate) fn waiting(&self) -> bool {
        self.waiting
    }

    /// Start from `rect` (content px of `space`, shifted by `shift`), fully shown and drawn
    /// unclipped: the next step glides from here to the target.
    pub(crate) fn seed(
        &mut self,
        rect: Rect,
        corner: f32,
        space: Option<super::Id>,
        shift: (f32, f32),
    ) {
        let at = goal(rect, corner);
        let (dx, dy) = (
            self.goal[0] + self.goal[2] - at[0] - at[2],
            self.goal[1] + self.goal[3] - at[1] - at[3],
        );
        if dx.hypot(dy) > 1.0 {
            self.axis = (dx / dx.hypot(dy), dy / dx.hypot(dy));
        }
        self.rest_on(at);
        self.space = space;
        self.shift = shift;
        self.shown = 1.0;
        self.fade_to = 1.0;
        self.waiting = false;
        self.arriving = true;
    }

    /// In from another tree or scroll and not landed yet: its viewport must not clip it.
    pub(crate) fn arriving(&self) -> bool {
        self.arriving
    }

    /// Gone at once: another plate took up where this one left.
    pub(crate) fn hide(&mut self) {
        self.shown = 0.0;
        self.fade_to = 0.0;
    }

    /// What the plate lives in has this name for whoever gets it next.
    #[cfg_attr(not(test), allow(dead_code))] // No plate goes from one scope to another yet.
    pub(crate) fn stands_in(&mut self, space: super::Id) {
        self.space = Some(space);
    }

    /// The scroll the plate lives in.
    pub(crate) fn space(&self) -> Option<super::Id> {
        self.space
    }

    /// Spring the edges and size `dt` toward the goal, a soft plate's width and height toward what
    /// that has them give way by, the hold toward that of the scroll the plate is in, and fade
    /// toward `live` at the state fade: out with no target or while dormant, in on the way back.
    /// Along the hop the leading edge takes [`LEAD`] and the trailing edge [`TRAIL`].
    fn travel(&mut self, dt: f64, live: bool) {
        self.t += dt;
        // A target without a plate dips too.
        if let Some(p) = self.press.as_mut() {
            p.step_spec(1.0, crate::anim::springs::PRESS, dt);
            p.settle(1.0, 0.0005, 0.01);
        }
        self.press = self.press.filter(|p| p.pos != 1.0 || p.vel != 0.0);
        let Some(edges) = self.edges.as_mut() else {
            return;
        };
        let (ax, ay) = self.axis;
        let specs = [
            edge_spec(ax, false),
            edge_spec(ay, false),
            edge_spec(ax, true),
            edge_spec(ay, true),
            TRAVEL,
        ];
        for ((s, g), spec) in edges.iter_mut().zip(self.goal).zip(specs) {
            s.step_spec(g, spec, dt);
            s.settle(g, 0.25, 4.0);
        }
        let size = [self.goal[2] - self.goal[0], self.goal[3] - self.goal[1]];
        for (s, g) in self.size.iter_mut().zip(size) {
            s.step_spec(g, TRAVEL, dt);
            s.settle(g, 0.25, 4.0);
        }
        if let Some(soft) = self.soft.as_mut() {
            for along in 0..2 {
                let long = ratio(edges[along].pos, edges[along + 2].pos, self.size[along].pos);
                let (give, to) = (&mut soft.gives[1 - along], cross(long));
                give.step_spec(to, LEAD, dt);
                if to == 0.0 {
                    give.settle(to, 0.0002, 0.004);
                }
                let was = &mut soft.spans[along];
                *was = crate::anim::approach(*was, long, dt, SPAN);
                if long == 1.0 && (*was - long).abs() < 0.00002 {
                    *was = long;
                }
            }
        }
        let flat = f64::from(u8::from(self.flush));
        self.flat.step_spec(flat, TRAVEL, dt);
        self.flat.settle(flat, 0.001, 0.01);
        self.before.step_spec(0.0, LEAD, dt);
        self.before.settle(0.0, 0.001, 0.01);
        self.fade_to = if live { 1.0 } else { 0.0 };
        self.shown = crate::anim::approach(self.shown, self.fade_to, dt, fade::STATE);
        if (self.shown - self.fade_to).abs() < 0.01 {
            self.shown = self.fade_to;
        }
        let landed = edges
            .iter()
            .zip(self.goal)
            .chain(self.size.iter().zip(size))
            .chain([(&self.flat, flat), (&self.before, 0.0)])
            .all(|(s, g)| s.pos == g && s.vel == 0.0)
            && self.soft.is_none_or(|s| s == Soft::REST);
        self.arriving &= !landed;
        self.armed = !landed;
    }

    /// Still travelling, fading or pressed: the frame loop must keep drawing.
    pub fn busy(&self) -> bool {
        self.armed || self.shown != self.fade_to || self.press.is_some()
    }

    /// Any of the plate is on screen.
    pub(crate) fn visible(&self) -> bool {
        self.shown > 0.0
    }

    /// OK went down on the focused node: the plate dips and springs back. Reduce Motion
    /// keeps it still; the release acts either way.
    pub(crate) fn press(&mut self) {
        if !self.reduced {
            self.press = Some(Spring::rest(crate::anim::PRESS_SCALE));
        }
    }

    /// The pressed element's scale this frame: 1 at rest.
    pub(crate) fn press_scale(&self) -> f32 {
        self.press.map_or(1.0, |p| p.pos as f32)
    }

    /// The plate on screen this frame, before its outset: stretched or squashed along its
    /// travel by where its edges are, the cross axis thinning or bulging to match, dipped by
    /// a press.
    pub(crate) fn rect(&self) -> Option<(Rect, f32)> {
        self.shaped().map(|(r, corner, _)| (r, corner))
    }

    /// [`Self::rect`], and how far a squash bulges each side of it across the travel, px.
    fn shaped(&self) -> Option<(Rect, f32, (f32, f32))> {
        let e = self.edges.as_ref()?;
        let (w, h) = (self.size[0].pos, self.size[1].pos);
        let [rx, ry] = [(0, w), (1, h)].map(|(i, size)| ratio(e[i].pos, e[i + 2].pos, size));
        let (gives, [wide, high]) = match &self.soft {
            Some(s) => (s.gives.map(|g| g.pos), s.spans),
            None => ([cross(ry), cross(rx)], [rx, ry]),
        };
        let (l, r) = span(e[0].pos, e[2].pos, w, wide, leader(self.axis.0));
        let (t, b) = span(e[1].pos, e[3].pos, h, high, leader(self.axis.1));
        let (qx, qy) = (gives[0] * w / 2.0, gives[1] * h / 2.0);
        let r = Rect::from_ltrb(
            (l - qx) as f32,
            (t - qy) as f32,
            (r + qx) as f32,
            (b + qy) as f32,
        );
        let s = self.press.map_or(1.0, |p| p.pos) as f32;
        let (dx, dy) = (r.width() * (1.0 - s) / 2.0, r.height() * (1.0 - s) / 2.0);
        Some((
            r.with_inset((dx, dy))
                .with_offset((-self.shift.0, -self.shift.1)),
            e[4].pos.max(0.0) as f32 * s,
            (qx.max(0.0) as f32, qy.max(0.0) as f32),
        ))
    }

    /// A lifted glass plate with a brighter rim, drawn inside `clip`, its scroll's viewport.
    /// The rim glows as the plate squashes on arrival, and its bulge stops at the clip: at once in
    /// the scroll it is in, over a few frames in one it passed to on its way. The shadow falls past
    /// the clip on each side the plate stands whole ([`shadow_clip`]). On a flush target the
    /// outset, the wash and the shadow give way to one bright rim inside the target's edge. `k`
    /// scales the outset; `cheap` skips the blurred shadow. Under test, each draw is recorded for
    /// [`cut_plates`].
    pub(crate) fn draw(
        &mut self,
        canvas: &Canvas,
        clip: Option<Rect>,
        k: f32,
        cheap: bool,
        ui: &Frame,
    ) {
        let Some((r, corner, bulge)) = self.shaped().filter(|_| self.visible()) else {
            #[cfg(test)]
            record(self.id, None);
            return;
        };
        let under = |clip: Option<Rect>| {
            canvas.save();
            if let Some(c) = clip {
                canvas.clip_rect(c, None, true);
            }
        };
        under(clip);
        let alpha = self.shown as f32;
        let flat = self.flat.pos.clamp(0.0, 1.0) as f32;
        let glass = alpha * (1.0 - flat);
        let out = OUTSET * k * (1.0 - flat) - RIM * k / 2.0 * flat;
        let (hold, before) = (held(canvas, r, bulge, out + RIM * k / 2.0), self.before.pos);
        self.holds = std::array::from_fn(|i| {
            let was = self.held_before[i].min([bulge.0, bulge.1][i % 2]);
            hold[i] + (was - hold[i]) * before as f32
        });
        let [left, top, right, bottom] = self.holds;
        let r = Rect::from_ltrb(
            r.left + left,
            r.top + top,
            r.right - right,
            r.bottom - bottom,
        );
        let round = (corner + out).max(0.0);
        let rr = RRect::new_rect_xy(r.with_outset((out, out)), round, round);
        #[cfg(test)]
        record(
            self.id,
            Some(Drawn::of(
                canvas,
                (self.id, alpha * ui.opacity),
                (r, corner),
                rr.rect().with_outset((RIM * k / 2.0, RIM * k / 2.0)),
            )),
        );
        if !cheap && glass > 0.0 {
            let mut shadow = fill(Color4f::new(0.0, 0.0, 0.0, glass * ui.shadow(0.4)));
            shadow.set_mask_filter(MaskFilter::blur(BlurStyle::Normal, SHADOW_BLUR * k, None));
            canvas.restore();
            under(clip.map(|c| shadow_clip(c, *rr.rect(), k)));
            canvas.draw_rrect(rr.with_offset((0.0, SHADOW_DROP * k)), &shadow);
            canvas.restore();
            under(clip);
        }
        canvas.draw_rrect(rr, &fill(ui.fg(0.12 * glass)));
        canvas.draw_rrect(rr, &fill(ui.accent(0.10 * glass)));
        let squash = self.edges.as_ref().map_or(0.0, |e| {
            let rx = ratio(e[0].pos, e[2].pos, self.size[0].pos);
            let ry = ratio(e[1].pos, e[3].pos, self.size[1].pos);
            (1.0 - rx.min(ry)).max(0.0)
        });
        let pulse = (squash / SQUASH_MAX * 0.35).min(0.35) as f32;
        let lit = |glass: f32| (glass + (FLUSH_RIM - glass) * flat) * alpha;
        let rim = [ui.fg(lit(0.62 + pulse)), ui.fg(lit(0.14 + pulse / 2.0))];
        let mut p = stroke(ui.fg(1.0), RIM * k);
        p.set_shader(linear(rr.rect(), &rim, None));
        canvas.draw_rrect(rr, &p);
        canvas.restore();
    }
}

/// Left, top, right, bottom and corner, as the edges spring to them.
fn goal(on: Rect, corner: f32) -> [f64; 5] {
    [on.left, on.top, on.right, on.bottom, corner].map(f64::from)
}

/// `clip` for the shadow of `plate`: grown by the shadow's reach on each side where the
/// clip does not cut the plate. A plate scrolled part out of view keeps its shadow in too.
fn shadow_clip(clip: Rect, plate: Rect, k: f32) -> Rect {
    let reach = SHADOW_REACH * k;
    let past = |whole: bool| if whole { reach } else { 0.0 };
    Rect::from_ltrb(
        clip.left - past(plate.left >= clip.left),
        clip.top - past(plate.top >= clip.top),
        clip.right + past(plate.right <= clip.right),
        clip.bottom + past(plate.bottom <= clip.bottom),
    )
}

/// How much of the `bulge` of `r`'s squash, px a side, would carry `r` past the canvas's clip by
/// `reach`, at the left, top, right and bottom. A landing plate gives that back: it presses against
/// the edge of the surface it lies on.
fn held(canvas: &Canvas, r: Rect, (bx, by): (f32, f32), reach: f32) -> [f32; 4] {
    let m = canvas.local_to_device_as_3x3();
    let (Some(inv), Some(clip)) = (m.invert(), canvas.device_clip_bounds()) else {
        return [0.0; 4];
    };
    let room = inv
        .map_rect(Rect::from_irect(clip))
        .0
        .with_inset((reach, reach));
    let give = |past: f32, bulge: f32| past.clamp(0.0, bulge);
    [
        give(room.left - r.left, bx),
        give(room.top - r.top, by),
        give(r.right - room.right, bx),
        give(r.bottom - room.bottom, by),
    ]
}

/// One plate as drawn, device px: the focused element and its corner, the plate with its outset
/// and rim, the clip it was drawn under and the canvas. The plate's soft shadow is not in it.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Drawn {
    /// The plate's name ([`Plate::id`]) and its opacity.
    pub id: u64,
    pub shown: f32,
    pub rect: Rect,
    pub corner: f32,
    pub plate: Rect,
    pub clip: Rect,
    pub canvas: Rect,
}

#[cfg(test)]
impl Drawn {
    /// `rect` with its `corner`, and `plate`, local to `canvas`, as they draw now.
    fn of(
        canvas: &Canvas,
        (id, shown): (u64, f32),
        (rect, corner): (Rect, f32),
        plate: Rect,
    ) -> Drawn {
        let m = canvas.local_to_device_as_3x3();
        let size = canvas.base_layer_size();
        Drawn {
            id,
            shown,
            rect: m.map_rect(rect).0,
            corner: corner * m.scale_x(),
            plate: m.map_rect(plate).0,
            clip: canvas
                .device_clip_bounds()
                .map_or_else(Rect::new_empty, Rect::from_irect),
            canvas: Rect::from_iwh(size.width, size.height),
        }
    }

    /// Some of the plate lies outside its clip or the canvas. Half a pixel is rounding.
    pub(crate) fn cut(&self) -> bool {
        let p = self.plate.with_inset((0.5, 0.5));
        let inside = |o: Rect| {
            p.left >= o.left && p.top >= o.top && p.right <= o.right && p.bottom <= o.bottom
        };
        !(inside(self.clip) && inside(self.canvas))
    }
}

#[cfg(test)]
thread_local! {
    /// Each plate's last draw on this thread since the window frame began, by the plate's id.
    static DRAWN: std::cell::RefCell<Vec<(u64, Drawn)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Plate `id` drew as `d` this frame; `None`, it drew nothing.
#[cfg(test)]
fn record(id: u64, d: Option<Drawn>) {
    DRAWN.with_borrow_mut(|all| {
        all.retain(|e| id == 0 || e.0 != id);
        all.extend(d.map(|d| (id, d)));
    });
}

/// The plates drawn on this thread since the window frame began, each as it last drew.
#[cfg(test)]
pub(crate) fn drawn() -> Vec<Drawn> {
    DRAWN.with_borrow(|all| all.iter().map(|e| e.1).collect())
}

/// The plates of [`drawn`] that their clip or the canvas cuts.
#[cfg(test)]
pub(crate) fn cut_plates() -> Vec<Drawn> {
    drawn().into_iter().filter(Drawn::cut).collect()
}

/// A window frame begins: the plates drawn before it are forgotten.
#[cfg(test)]
pub(crate) fn frame_begins() {
    DRAWN.with_borrow_mut(Vec::clear);
}

/// The spring for one edge: `hi` is the right or bottom edge, `along` the hop's unit
/// direction on its axis. An axis the hop barely moves along keeps both edges together on
/// the leading edge's spring, so the front runs straight at the target, not along the row.
fn edge_spec(along: f64, hi: bool) -> SpringSpec {
    match leader(along) {
        None => LEAD,
        Some(lead) if lead == hi => LEAD,
        Some(_) => TRAIL,
    }
}

/// Which edge of an axis leads for the hop's unit direction `along` on it: `Some(true)`
/// the right or bottom one, `None` when the hop barely moves along the axis.
fn leader(along: f64) -> Option<bool> {
    (along.abs() >= AXIS_MIN).then_some(along > 0.0)
}

/// One axis: the edges' span against `size`, eased so a long throw saturates toward
/// [`STRETCH_MAX`] and [`SQUASH_MAX`] instead of tearing. 1 when they span `size`.
fn ratio(lo: f64, hi: f64, size: f64) -> f64 {
    let d = (hi - lo) / size.max(1.0) - 1.0;
    if d == 0.0 || size <= 1.0 {
        return 1.0;
    }
    let cap = if d > 0.0 { STRETCH_MAX } else { SQUASH_MAX };
    1.0 + cap * (d / cap).tanh()
}

/// The edges of one axis as drawn, `long` times `size` apart. The leading edge stays put and the
/// back gives; with no leader, the centre. At a `long` of 1 they stand where they are.
fn span(lo: f64, hi: f64, size: f64, long: f64, lead: Option<bool>) -> (f64, f64) {
    if long == 1.0 {
        return (lo, hi);
    }
    let len = size * long;
    match lead {
        Some(true) => (hi - len, hi),
        Some(false) => (lo, lo + len),
        None => ((lo + hi - len) / 2.0, (lo + hi + len) / 2.0),
    }
}

/// How far the cross axis grows, as a fraction of its size, for an axis at `ratio`:
/// thinner under a stretch, wider under a squash.
fn cross(ratio: f64) -> f64 {
    if ratio >= 1.0 {
        -(ratio - 1.0) * THIN
    } else {
        (1.0 - ratio) * BULGE
    }
}

/// Top-left to bottom-right across `r`.
fn linear(r: &Rect, colors: &[Color4f], pos: Option<&[f32]>) -> Option<skia_safe::Shader> {
    let (a, b) = (Point::new(r.left, r.top), Point::new(r.right, r.bottom));
    gradient::shaders::linear_gradient(
        (a, b),
        &gradient::Gradient::new(
            gradient::Colors::new(colors, pos, TileMode::Clamp, None),
            gradient::Interpolation::default(),
        ),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// OK down dips the plate around its centre, and the spring brings it back whole.
    #[test]
    fn a_press_dips_the_plate_and_it_springs_back() {
        let ui = Frame::default();
        let mut p = Plate::default();
        let id = super::super::Id::new("t", 0);
        let r = Rect::from_xywh(0.0, 0.0, 100.0, 50.0);
        let frame = |p: &mut Plate| p.step(id, r, 8.0, 1.0 / 60.0, None, (0.0, 0.0), &ui);
        frame(&mut p);
        p.press();
        frame(&mut p);
        let (dipped, _) = p.rect().unwrap();
        assert!(dipped.width() < 100.0 && dipped.center_x() == 50.0);
        assert!(p.busy(), "a dipping plate keeps the frames coming");
        for _ in 0..120 {
            frame(&mut p);
        }
        assert_eq!(p.rect().unwrap().0, r);
        assert!(p.press.is_none());
    }

    /// A target that moves under the plate keeps the frames coming until the plate is on it.
    #[test]
    fn a_plate_is_busy_until_it_has_caught_up_with_its_target() {
        let ui = Frame::default();
        let mut p = Plate::default();
        let id = super::super::Id::new("t", 0);
        let mut r = Rect::from_xywh(0.0, 0.0, 100.0, 50.0);
        let frame = |p: &mut Plate, r| p.step(id, r, 8.0, 1.0 / 60.0, None, (0.0, 0.0), &ui);
        for _ in 0..120 {
            frame(&mut p, r);
        }
        assert!(!p.busy());
        r.offset((30.0, 0.0));
        frame(&mut p, r);
        for n in 0.. {
            if !p.busy() {
                break;
            }
            assert!(n < 200, "it lands");
            frame(&mut p, r);
        }
        assert_eq!(p.rect().unwrap().0, r);
    }

    /// Travelling right, as one motion: the front covers most of the hop while the back
    /// still trails, the plate stretches on the way and squashes on arrival, a long throw
    /// saturates inside the caps, and it rests on its target's rect exactly.
    #[test]
    fn the_plate_stretches_then_squashes_in_one_motion() {
        let ui = Frame::default();
        let (a, b) = (super::super::Id::new("t", 0), super::super::Id::new("t", 1));
        for dist in [120.0_f32, 1000.0] {
            let mut p = Plate::default();
            let from = Rect::from_xywh(0.0, 0.0, 100.0, 60.0);
            let to = from.with_offset((dist, 0.0));
            p.step(a, from, 8.0, 1.0 / 60.0, None, (0.0, 0.0), &ui);
            let (mut widest, mut narrowest, mut ahead) = (0.0f32, f32::MAX, false);
            for _ in 0..120 {
                p.step(b, to, 8.0, 1.0 / 60.0, None, (0.0, 0.0), &ui);
                let (r, _) = p.rect().unwrap();
                let w = r.width() / 100.0;
                widest = widest.max(w);
                if widest > 1.1 {
                    narrowest = narrowest.min(w);
                }
                ahead |= to.right - r.right < 0.1 * dist && to.left - r.left > 15.0;
            }
            assert!(ahead, "{dist}: the front arrives first");
            let (most, least) = (1.0 + STRETCH_MAX as f32, 1.0 - SQUASH_MAX as f32);
            assert!(widest > 1.2 && widest <= most + 0.01, "{dist}: {widest}");
            assert!(
                narrowest < 0.97 && narrowest >= least - 0.01,
                "{dist}: {narrowest}"
            );
            assert_eq!(p.rect().unwrap().0, to);
            assert!(!p.busy(), "{dist}: settled");
        }
    }

    /// A hop mostly along one axis runs straight: the plate's front covers the short axis at
    /// the long axis's pace, not after it. Main tabs down to Settings' sections is this hop.
    #[test]
    fn a_mostly_sideways_hop_runs_straight() {
        let ui = Frame::default();
        let (a, b) = (super::super::Id::new("t", 0), super::super::Id::new("t", 1));
        let mut p = Plate::default();
        let from = Rect::from_xywh(460.0, 40.0, 140.0, 50.0);
        let to = Rect::from_xywh(40.0, 120.0, 100.0, 40.0);
        p.step(a, from, 8.0, 1.0 / 60.0, None, (0.0, 0.0), &ui);
        for _ in 0..8 {
            p.step(b, to, 8.0, 1.0 / 60.0, None, (0.0, 0.0), &ui);
            let (r, _) = p.rect().unwrap();
            let x = (from.left - r.left) / (from.left - to.left);
            let y = (r.center_y() - from.center_y()) / (to.center_y() - from.center_y());
            assert!(
                (x - y).abs() < 0.1,
                "front off the line: x {x:.2}, y {y:.2}"
            );
        }
    }

    /// A plate seeded from another tree is arriving until it lands, and only then clips.
    #[test]
    fn a_handed_over_plate_arrives_then_lands() {
        let ui = Frame::default();
        let id = super::super::Id::new("t", 0);
        let mut p = Plate::default();
        p.seed(
            Rect::from_xywh(0.0, -80.0, 60.0, 30.0),
            8.0,
            None,
            (0.0, 0.0),
        );
        assert!(p.arriving());
        let to = Rect::from_xywh(0.0, 20.0, 200.0, 90.0);
        for _ in 0..3 {
            p.step(id, to, 12.0, 1.0 / 60.0, None, (0.0, 0.0), &ui);
        }
        assert!(p.arriving(), "still in flight");
        for _ in 0..120 {
            p.step(id, to, 12.0, 1.0 / 60.0, None, (0.0, 0.0), &ui);
        }
        assert!(!p.arriving());
        assert_eq!(p.rect().unwrap().0, to);
    }
}
