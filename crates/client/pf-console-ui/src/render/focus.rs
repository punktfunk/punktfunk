//! Focus in the tree: which target a direction reaches, and the plate behind it.
//!
//! Search, modelled on the tvOS focus engine: of the targets ahead in the direction, one
//! that overlaps the current target across the axis wins, then the nearest, then the most
//! centred. A [`Group`] is searched before the rest of the tree along its axis;
//! a group with an id hands focus back to the child it last had, but for a row that a step goes along.
//! Up and down look in the list around the target first, and stop at each row on their way, also where
//! that is empty.
//!
//! [`Plate`] is one sprung rounded rect that morphs from target to target behind the
//! focused node. Its leading edge runs ahead and its trailing edge overshoots into it, so
//! one motion stretches it on the way and squashes it on arrival. With no target it fades
//! out. Under Reduce Motion it jumps and fades.

use super::places::Id;
use crate::anim::springs::{LEAD, TRAIL};
use crate::anim::{Spring, SpringSpec};
use crate::theme::{fade, shaded, shaded_stroke, soft_shadow, Frame};
use pf_client_core::menu_nav::MenuDir;
use skia_safe::{gradient, Canvas, ClipOp, Color4f, Point, RRect, Rect, Shader, TileMode, M44};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};

/// A focus container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    /// Left and Right stay inside; Up and Down leave.
    Row,
    /// Up and Down stay inside; Left and Right leave.
    Column,
}

impl Group {
    pub(crate) fn holds(self, dir: MenuDir) -> bool {
        match self {
            Group::Row => matches!(dir, MenuDir::Left | MenuDir::Right),
            Group::Column => matches!(dir, MenuDir::Up | MenuDir::Down),
        }
    }
}

/// How the plate stands to its target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Form {
    /// It stands past the target by this much on every side, design units, at most [`OUTSET`].
    Free(f32),
    /// It lies on the target's own edge, with its corner ([`super::Attr::Flush`]).
    Flush,
    /// One bright line inside the target's edge, without glass and shadow ([`super::Attr::Outlined`]).
    Outlined,
}

impl Default for Form {
    fn default() -> Form {
        Form::Free(OUTSET)
    }
}

impl Form {
    /// How far past the target the middle of the plate's rim goes, design units, and how much of the
    /// plate is a line, 0 to 1.
    fn goals(self) -> [f64; 2] {
        match self {
            Form::Free(outset) => [outset.into(), 0.0],
            Form::Flush => [-f64::from(RIM) / 2.0, 0.0],
            Form::Outlined => [-f64::from(LINE) / 2.0, 1.0],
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
const TRAVEL: SpringSpec = crate::anim::springs::FOCUS;
/// An axis leads and trails only when the hop's unit direction moves along it this much.
const AXIS_MIN: f64 = 0.3;
/// How far a free plate stands past its target where that names no outset, and at most, design
/// units. A surface that holds a focus target keeps at least this much room round it.
pub(crate) const OUTSET: f32 = 7.0;
/// The plate's shadow, design units: how far it falls, its blur, and how far past the plate
/// it reaches. The blur fades out within three times itself.
const SHADOW_DROP: f32 = 10.0;
const SHADOW_BLUR: f32 = 12.0;
pub(crate) const SHADOW_REACH: f32 = SHADOW_DROP + 3.0 * SHADOW_BLUR;
/// The plate's shadow on a dark field, a share of black.
const SHADOW: f32 = 0.4;
/// The plate's rim, design units: centred on the edge of a free plate, else inside the edge of the
/// target. A [`Form::Outlined`] is all rim, a wider one, at full strength.
pub(super) const RIM: f32 = 1.5;
const LINE: f32 = 2.0;
/// How strong the ink of the plate is, from its top to its foot, on a dark and on a pale field: its
/// glass and its rim.
const GLASS: [f32; 2] = [0.22, 0.10];
const EDGE: [f32; 2] = [0.70, 0.16];
const GLASS_PALE: [f32; 2] = [0.17, 0.11];
const EDGE_PALE: [f32; 2] = [0.62, 0.26];
/// Stretch and squash saturate toward these fractions of the plate's length.
const STRETCH_MAX: f64 = 0.5;
const SQUASH_MAX: f64 = 0.12;
/// Of a stretch, the share the cross axis gives up; of a squash, the share it bulges.
const THIN: f64 = 0.2;
const BULGE: f64 = 0.6;
/// Seconds within which the plate's drawn length follows its edges ([`Soft::spans`]): one frame
/// at 120 Hz. The stretch looks the same, and no side changes its speed at once.
const SPAN: f64 = 0.008;

/// The next [`Plate::id`].
#[cfg(test)]
static NEXT_PLATE: AtomicU64 = AtomicU64::new(1);

/// Sprung rect behind the focused node. It springs in its scroll's content space, so it
/// rides a scrolling list rigidly and only its own travel lags. In flight its leading edge
/// runs ahead and its trailing edge overshoots into it, so it stretches, squashes and settles
/// as one motion; with nothing to rest on it glides on and fades out, and never freezes on
/// a stale rect.
#[derive(Default)]
pub(crate) struct Plate {
    /// left, top, right, bottom, corner, in `space`'s content px; `None` until the first
    /// target.
    edges: Option<[Spring; 5]>,
    /// Width and height on [`TRAVEL`]: the size the plate morphs through, which its span is
    /// measured against.
    size: [Spring; 2],
    /// Came in from another scope or scroll this hop. Its viewport would cut it on the way
    /// in, so it draws unclipped until it lands.
    arriving: bool,
    /// The space it came in from.
    from: Option<Id>,
    /// Some of it lies on a surface drawn later, which draws that part: from the plate to the
    /// screen, this frame.
    part: Option<M44>,
    /// Where the edges are springing to: the last target's rect and corner.
    goal: [f64; 5],
    /// Target the plate is travelling to or resting on.
    to: Option<Id>,
    /// Scroll whose content the plate lives in, and that scroll's shift this frame.
    space: Option<Id>,
    shift: (f32, f32),
    /// Seconds on the plate's own clock.
    t: f64,
    /// Unit direction of the last hop: which edges lead and which trail.
    axis: (f64, f64),
    /// It stays hidden for the next step ([`Self::stay_behind`]).
    waits: bool,
    /// Travelling: to a new target, or after one that moved under it. Cleared on landing.
    armed: bool,
    /// Opacity 0..1, easing toward `fade_to`.
    shown: f64,
    fade_to: f64,
    /// OK went down: the plate's scale, springing back to 1.
    press: Option<Spring>,
    /// Tells it from every other plate; 0 until it is first drawn.
    #[cfg(test)]
    id: u64,
    /// Reduce Motion as of the last frame that stepped the plate: a press reads it.
    reduced: bool,
    /// How it stands to its target, and how far it has gone there, on [`TRAVEL`]: its outset and
    /// how much of it is a line ([`Form::goals`]).
    form: Form,
    formed: [Spring; 2],
    /// Its tree appears at once, and its first plate is whole from the start under Reduce Motion too.
    in_place: bool,
    soft: Soft,
    /// What the last draw held back of a squash's bulge on each side ([`held`]), px.
    holds: [f32; 4],
    /// What it held back as the plate passed to another scroll, and how much of the hold is still
    /// that one: 1 then, to 0 on [`LEAD`]. The two scrolls have other edges, so the hold changes
    /// over on the way.
    held_before: [f32; 4],
    before: Spring,
    /// It has just passed to another scroll, and goes as fast in that one's content as on screen.
    passed: bool,
    /// How fast each side of the target went as the plate last went along with it ([`Plate::ride`]), px
    /// a second. `None` until it goes along with a target it has just set out for.
    rode: Option<[f32; 4]>,
}

/// What the plate eases of its shape, which would jolt otherwise.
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

impl Default for Soft {
    /// At rest.
    fn default() -> Soft {
        Soft {
            gives: [Spring::rest(0.0); 2],
            spans: [1.0; 2],
        }
    }
}

impl Plate {
    /// Chase `target`, `id`'s content rect in the scroll `space` shifted by `shift` this
    /// frame, by `dt` seconds. The first one stands on its target at once. A plate that had faded
    /// out starts over on its target instead of gliding in from where it vanished.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn step(
        &mut self,
        id: Id,
        target: Rect,
        corner: f32,
        dt: f64,
        space: Option<Id>,
        shift: (f32, f32),
        ui: &Frame,
    ) {
        if std::mem::take(&mut self.waits) {
            self.armed = true;
            return;
        }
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
        if self.edges.is_none() {
            self.shown = f64::from(u8::from(self.in_place || !reduced));
        }
        if reduced || self.edges.is_none() || self.shown == 0.0 {
            self.rest_on(self.goal);
        }
        self.travel(dt, true);
    }

    /// The target `id` stands on `target` now and each side of it glides `speed` px a second: a plate
    /// that is on it or on its way there goes along, and what it has left to travel stays the same. One
    /// that has just set out for it gives up that speed of its own, and so goes on as fast as it went.
    pub(crate) fn ride(&mut self, id: Id, target: Rect, corner: f32, speed: [f32; 4]) {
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
            self.speed_up(speed.map(|v| -v));
        }
    }

    /// Whether it is on the target `id`, or on its way there.
    pub(crate) fn goes_to(&self, id: Id) -> bool {
        self.to == Some(id)
    }

    /// The target `id` stands for another thing from here on: a plate on it sets out for that anew, from
    /// where it is.
    pub(crate) fn let_go(&mut self, id: Id) {
        self.to = self.to.filter(|to| *to != id);
    }

    /// What it is on, or on its way to, is the target `id` from here on, in the same place.
    pub(crate) fn stay_with(&mut self, id: Id) {
        self.to = Some(id);
    }

    /// Each side of the plate goes `by` px a second faster by itself, and its size with that.
    fn speed_up(&mut self, by: [f32; 4]) {
        for (edge, by) in self.edges.iter_mut().flatten().zip(by) {
            edge.vel += f64::from(by);
        }
        for (i, size) in self.size.iter_mut().enumerate() {
            size.vel += f64::from(by[i + 2] - by[i]);
        }
    }

    /// All that the plate is among moved `by` px across and down, and the plate goes along.
    pub(crate) fn carry(&mut self, by: [f64; 2]) {
        for i in 0..4 {
            self.goal[i] += by[i % 2];
            if let Some(edges) = self.edges.as_mut() {
                edges[i].pos += by[i % 2];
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
        space: Option<Id>,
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
        self.from = std::mem::replace(&mut self.space, space);
        (self.shift, self.arriving) = (shift, true);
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
        self.speed_up([-speed.0, -speed.1, -speed.0, -speed.1]);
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
            let long = self.soft.spans[i];
            let to = ratio(lo.pos, hi.pos, size.pos);
            let off = |t: f64| {
                let [lo, hi, size] = [lo, hi, size].map(|s| s.pos + s.vel * t);
                let long = long + (to - long) * t / SPAN;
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
        self.formed = self.form.goals().map(Spring::rest);
        self.soft = Soft::default();
        self.before = Spring::rest(0.0);
        self.passed = false;
        self.rode = Some([0.0; 4]);
    }

    /// Whether the first plate is whole from the start under Reduce Motion too.
    pub(crate) fn set_in_place(&mut self, in_place: bool) {
        self.in_place = in_place;
    }

    /// How the plate stands to the next target.
    pub(crate) fn set_form(&mut self, form: Form) {
        self.form = form;
    }

    /// No target this frame: the plate glides on to its last goal and fades out, riding
    /// its scroll at `shift` while that scroll is drawn.
    pub(crate) fn lose(&mut self, dt: f64, shift: Option<(f32, f32)>, ui: &Frame) {
        self.reduced = ui.reduce_motion;
        if let Some(s) = shift {
            self.shift = s;
        }
        self.travel(dt, false);
    }

    /// In from another scope or scroll and not landed yet: its viewport must not clip it.
    pub(crate) fn arriving(&self) -> bool {
        self.arriving
    }

    /// Where it came in from, until it lands.
    pub(crate) fn from(&self) -> Option<Id> {
        self.from.filter(|_| self.arriving)
    }

    /// Gone at once.
    pub(crate) fn hide(&mut self) {
        self.shown = 0.0;
        self.fade_to = 0.0;
    }

    /// What it is on goes away with a plate of its own. This one is gone at once, and fades in on its next
    /// target from the next frame on.
    pub(crate) fn stay_behind(&mut self) {
        self.hide();
        (self.to, self.waits) = (None, true);
    }

    /// The next target has it at once and whole, wherever it was: that one came with a plate of its own.
    pub(crate) fn start_over(&mut self) {
        self.edges = None;
    }

    /// What the plate lives in has this name for whoever gets it next.
    pub(crate) fn stands_in(&mut self, space: Id) {
        self.space = Some(space);
    }

    /// The scroll the plate lives in.
    pub(crate) fn space(&self) -> Option<Id> {
        self.space
    }

    /// Spring the edges and size `dt` toward the goal, the width and height toward what that has them
    /// give way by, the hold toward that of the scroll the plate is in, and fade
    /// toward `live` at the state fade: out with no target, in on the way back.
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
        let soft = &mut self.soft;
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
        let form = self.form.goals();
        for (s, g) in self.formed.iter_mut().zip(form) {
            s.step_spec(g, TRAVEL, dt);
            s.settle(g, 0.005, 0.05);
        }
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
            .chain(self.formed.iter().zip(form))
            .chain([(&self.before, 0.0)])
            .all(|(s, g)| s.pos == g && s.vel == 0.0)
            && self.soft == Soft::default();
        self.arriving &= !landed;
        self.armed = !landed;
    }

    /// Still travelling, fading or pressed: the frame loop must keep drawing.
    pub(crate) fn busy(&self) -> bool {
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
        let Soft { gives, spans } = self.soft;
        let [wide, high] = spans;
        let (l, r) = span(e[0].pos, e[2].pos, w, wide, leader(self.axis.0));
        let (t, b) = span(e[1].pos, e[3].pos, h, high, leader(self.axis.1));
        let (qx, qy) = (gives[0].pos * w / 2.0, gives[1].pos * h / 2.0);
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

    /// Draws the plate inside `clip`, its scroll's viewport, but for what of it lies on `later`, a
    /// surface that is drawn after it: [`Self::draw_part`] draws that. A squash's bulge stops at the
    /// clip: at once in the scroll it is in, over a few frames in one it passed to on its way. `k`
    /// scales the outset; `cheap` skips the blurred shadow, which falls only outside the plate. Under
    /// test, each draw is recorded for [`cut_plates`].
    pub(crate) fn draw(
        &mut self,
        canvas: &Canvas,
        clip: Option<Rect>,
        later: Option<RRect>,
        k: f32,
        cheap: bool,
        ui: &Frame,
    ) {
        self.part = later.map(|_| canvas.local_to_device());
        #[cfg(test)]
        if self.id == 0 {
            self.id = NEXT_PLATE.fetch_add(1, Ordering::Relaxed);
        }
        let Some((r, _, bulge)) = self.shaped().filter(|_| self.visible()) else {
            #[cfg(test)]
            record(self.id, None);
            return;
        };
        canvas.save();
        if let Some(c) = clip {
            canvas.clip_rect(c, None, true);
        }
        let (out, rim, _) = self.lines(k);
        let (hold, before) = (held(canvas, r, bulge, out + rim / 2.0), self.before.pos);
        self.holds = std::array::from_fn(|i| {
            let was = self.held_before[i].min([bulge.0, bulge.1][i % 2]);
            hold[i] + (was - hold[i]) * before as f32
        });
        #[cfg(test)]
        {
            let corner = self.shaped().map_or(0.0, |s| s.1);
            let (rr, half) = (self.glass(r, corner, out), rim / 2.0);
            let whole = rr.rect().with_outset((half, half));
            let drawn = PlateDrawn::of(
                canvas,
                (self.id, self.shown as f32 * ui.opacity, self.arriving),
                (rr.rect().with_inset((out, out)), corner),
                (whole, (corner + out).max(0.0) + half),
            );
            record(self.id, Some(drawn));
        }
        canvas.restore();
        canvas.save();
        if let Some(later) = later {
            canvas.clip_rrect(later, ClipOp::Difference, true);
        }
        self.paint(canvas, clip, k, cheap, ui);
        canvas.restore();
    }

    /// Draws what of the plate lies outside `clip`, where that cut it off, but for what lies on `later`.
    pub(crate) fn draw_past(
        &mut self,
        canvas: &Canvas,
        clip: Rect,
        later: Option<RRect>,
        k: f32,
        ui: &Frame,
    ) {
        let out = self.lines(k).0 + SHADOW_REACH * k;
        let reaches = self.rect().map(|(r, _)| r.with_outset((out, out)));
        if reaches.is_none_or(|r| Rect::join2(r, clip) == clip) {
            return;
        }
        #[cfg(test)]
        DRAWN.with_borrow_mut(|all| {
            for (_, d) in all.iter_mut().filter(|e| e.0 == self.id) {
                let on = canvas.device_clip_bounds();
                d.clip = on.map_or_else(Rect::new_empty, Rect::from_irect);
            }
        });
        canvas.save();
        canvas.clip_rect(clip, ClipOp::Difference, true);
        if let Some(later) = later {
            canvas.clip_rrect(later, ClipOp::Difference, true);
        }
        self.paint(canvas, None, k, ui.reduced_ui, ui);
        canvas.restore();
    }

    /// Draws what of the plate lies on `card`, the surface it left, where [`Self::draw`] kept that out.
    pub(crate) fn draw_part(
        &mut self,
        canvas: &Canvas,
        card: RRect,
        k: f32,
        cheap: bool,
        ui: &Frame,
    ) {
        let Some(place) = self.part.take() else {
            return;
        };
        canvas.save();
        canvas.clip_rrect(card, None, true);
        canvas.set_matrix(&place);
        self.paint(canvas, None, k, cheap, ui);
        canvas.restore();
    }

    /// How far the plate stands past `on`, how wide its rim is, px, and how much of it is a line.
    fn lines(&self, k: f32) -> (f32, f32, f32) {
        let [out, line] = self.formed.map(|s| s.pos as f32);
        let line = line.clamp(0.0, 1.0);
        let out = out.clamp(-LINE / 2.0, OUTSET) * k;
        (out, (RIM + (LINE - RIM) * line) * k, line)
    }

    /// The plate `out` px past the target at `r`, without what the last draw held back.
    fn glass(&self, r: Rect, corner: f32, out: f32) -> RRect {
        let [left, top, right, bottom] = self.holds;
        let r = Rect::from_ltrb(
            r.left + left,
            r.top + top,
            r.right - right,
            r.bottom - bottom,
        );
        let round = (corner + out).max(0.0);
        RRect::new_rect_xy(r.with_outset((out, out)), round, round)
    }

    /// A lifted plate of neutral glass with a brighter rim, which glows as the plate squashes on
    /// arrival. The shadow falls past `clip` on each side the plate stands whole ([`shadow_clip`]). In
    /// a [`Form::Outlined`] the glass and the shadow give way to one bright rim.
    fn paint(&self, canvas: &Canvas, clip: Option<Rect>, k: f32, cheap: bool, ui: &Frame) {
        let Some((r, corner, _)) = self.shaped().filter(|_| self.visible()) else {
            return;
        };
        let under = |clip: Option<Rect>| {
            canvas.save();
            if let Some(c) = clip {
                canvas.clip_rect(c, None, true);
            }
        };
        under(clip);
        let (out, rim, line) = self.lines(k);
        let alpha = self.shown as f32;
        let glass = alpha * (1.0 - line);
        let rr = self.glass(r, corner, out);
        if !cheap && glass > 0.0 {
            canvas.restore();
            under(clip.map(|c| shadow_clip(c, *rr.rect(), k)));
            canvas.clip_rrect(rr, ClipOp::Difference, true);
            let shadow = soft_shadow(glass * ui.shadow(SHADOW), SHADOW_BLUR * k);
            canvas.draw_rrect(rr.with_offset((0.0, SHADOW_DROP * k)), &shadow);
            canvas.restore();
            under(clip);
        }
        let (fill, edge) = match ui.ink.scrim.r > 0.5 {
            true => (GLASS_PALE, EDGE_PALE),
            false => (GLASS, EDGE),
        };
        let mut paint = shaded();
        paint.set_shader(falls(rr.rect(), fill.map(|a| ui.fg(a * glass))));
        canvas.draw_rrect(rr, &paint);
        let squash = self.edges.as_ref().map_or(0.0, |e| {
            let rx = ratio(e[0].pos, e[2].pos, self.size[0].pos);
            let ry = ratio(e[1].pos, e[3].pos, self.size[1].pos);
            (1.0 - rx.min(ry)).max(0.0)
        });
        let pulse = (squash / SQUASH_MAX * 0.35).min(0.35) as f32;
        let lit = |edge: f32| (edge + (1.0 - edge) * line).min(1.0) * alpha;
        let edge = [edge[0] + pulse, edge[1] + pulse / 2.0].map(|a| ui.fg(lit(a)));
        let mut paint = shaded_stroke(rim);
        paint.set_shader(falls(rr.rect(), edge));
        canvas.draw_rrect(rr, &paint);
        canvas.restore();
    }
}

/// Draws the plate at rest on `rect`, `strength` strong, for a row that shows it while focus is on a key.
pub(crate) fn plate_on(
    canvas: &Canvas,
    ui: &Frame,
    rect: Rect,
    corner: f64,
    strength: f64,
    k: f64,
) {
    let mut plate = Plate {
        form: Form::Flush,
        shown: strength,
        ..Plate::default()
    };
    plate.rest_on(goal(rect, (corner * k) as f32));
    plate.paint(canvas, None, k as f32, ui.reduced_ui, ui);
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
/// and rim and the corner of that, the clip it was drawn under and the canvas. The plate's soft
/// shadow is not in it.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PlateDrawn {
    /// The plate's name ([`Plate::id`]) and its opacity.
    pub id: u64,
    pub shown: f32,
    /// It is on its way in from another scope or scroll.
    pub arriving: bool,
    pub rect: Rect,
    pub corner: f32,
    pub plate: Rect,
    pub round: f32,
    pub clip: Rect,
    pub canvas: Rect,
}

#[cfg(test)]
impl PlateDrawn {
    /// `rect` with its `corner`, and `plate` with its own, local to `canvas`, as they draw now.
    fn of(
        canvas: &Canvas,
        (id, shown, arriving): (u64, f32, bool),
        (rect, corner): (Rect, f32),
        (plate, round): (Rect, f32),
    ) -> PlateDrawn {
        let m = canvas.local_to_device_as_3x3();
        let size = canvas.base_layer_size();
        PlateDrawn {
            id,
            shown,
            arriving,
            rect: m.map_rect(rect).0,
            corner: corner * m.scale_x(),
            plate: m.map_rect(plate).0,
            round: round * m.scale_x(),
            clip: canvas
                .device_clip_bounds()
                .map_or_else(Rect::new_empty, Rect::from_irect),
            canvas: Rect::from_iwh(size.width, size.height),
        }
    }

    /// Some of the plate lies outside its clip or the canvas. Half a pixel is rounding.
    pub(crate) fn cut(&self) -> bool {
        self.past(self.clip).contains(&true) || self.past(self.canvas).contains(&true)
    }

    /// Something other than the end of the canvas cuts the plate on its way in.
    pub(crate) fn cut_on_its_way(&self) -> bool {
        let sides = self.past(self.clip).into_iter().zip(self.past(self.canvas));
        self.arriving && sides.into_iter().any(|(clip, canvas)| clip && !canvas)
    }

    /// The sides on which some of the plate lies outside `of`.
    fn past(&self, of: Rect) -> [bool; 4] {
        let p = self.plate.with_inset((0.5, 0.5));
        [
            p.left < of.left,
            p.top < of.top,
            p.right > of.right,
            p.bottom > of.bottom,
        ]
    }
}

#[cfg(test)]
thread_local! {
    /// Each plate's last draw on this thread since the window frame began, by the plate's id.
    static DRAWN: std::cell::RefCell<Vec<(u64, PlateDrawn)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Plate `id` drew as `d` this frame; `None`, it drew nothing.
#[cfg(test)]
fn record(id: u64, d: Option<PlateDrawn>) {
    DRAWN.with_borrow_mut(|all| {
        all.retain(|e| id == 0 || e.0 != id);
        all.extend(d.map(|d| (id, d)));
    });
}

/// The plates drawn on this thread since the window frame began, each as it last drew.
#[cfg(test)]
pub(crate) fn drawn() -> Vec<PlateDrawn> {
    DRAWN.with_borrow(|all| all.iter().map(|e| e.1).collect())
}

/// The plates of [`drawn`] that their clip or the canvas cuts.
#[cfg(test)]
pub(crate) fn cut_plates() -> Vec<PlateDrawn> {
    drawn().into_iter().filter(PlateDrawn::cut).collect()
}

/// A window frame begins: the plates drawn before it are forgotten.
#[cfg(test)]
pub(crate) fn frame_begins() {
    crate::blur::frame_begins();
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

/// From one colour at the top of `r` to the other at its foot.
fn falls(r: &Rect, colours: [Color4f; 2]) -> Option<Shader> {
    gradient::shaders::linear_gradient(
        (Point::new(0.0, r.top), Point::new(0.0, r.bottom)),
        &gradient::Gradient::new(
            gradient::Colors::new_evenly_spaced(&colours, TileMode::Clamp, None),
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
        let id = Id::new("t", 0);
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
        let id = Id::new("t", 0);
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
        let (a, b) = (Id::new("t", 0), Id::new("t", 1));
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
        let (a, b) = (Id::new("t", 0), Id::new("t", 1));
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

    /// A plate that comes from another scope is arriving until it lands, and only then clips.
    #[test]
    fn a_handed_over_plate_arrives_then_lands() {
        let ui = Frame::default();
        let id = Id::new("t", 0);
        let (from, still) = (Rect::from_xywh(0.0, -80.0, 60.0, 30.0), (0.0, 0.0));
        let mut p = Plate::default();
        p.step(id, from, 8.0, 1.0 / 60.0, None, still, &ui);
        p.pass(still, still, 1.0, None, still);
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

    fn card(i: usize) -> Rect {
        Rect::from_xywh(i as f32 * 120.0, 0.0, 100.0, 60.0)
    }

    /// It starts on its target, sets out in the frame that focus moves, and overshoots a little.
    /// Under Reduce Motion it jumps and fades in.
    #[test]
    fn the_plate_travels_lands_and_settles() {
        let (ui, still) = (Frame::default(), (0.0, 0.0));
        let to = |p: &mut Plate, i: usize, ui: &Frame| {
            p.step(
                Id::new("card", i),
                card(i),
                8.0,
                1.0 / 120.0,
                None,
                still,
                ui,
            );
            p.rect().unwrap().0.left
        };
        let mut p = Plate::default();
        assert_eq!(to(&mut p, 0, &ui), 0.0);
        let left = to(&mut p, 1, &ui);
        assert!(left > 0.0 && left < 120.0, "it moves at once: {left}");
        let peak = (0..240).map(|_| to(&mut p, 1, &ui)).fold(0.0, f32::max);
        assert!(peak > 120.0, "overshoots a little: {peak}");
        assert_eq!(to(&mut p, 1, &ui), 120.0);
        assert!(!p.busy(), "the landing wobble has settled");

        let reduced = Frame {
            reduce_motion: true,
            ..Frame::default()
        };
        assert_eq!(to(&mut p, 2, &reduced), 240.0);
        assert!(p.busy(), "and fades in");
    }

    /// A plate whose target goes glides on and fades out. The next target finds it there at once,
    /// not on its way from where it vanished.
    #[test]
    fn a_plate_that_faded_out_starts_over_on_its_next_target() {
        let (ui, still) = (Frame::default(), (0.0, 0.0));
        let mut p = Plate::default();
        let to = |p: &mut Plate, i: usize| {
            p.step(
                Id::new("card", i),
                card(i),
                8.0,
                1.0 / 60.0,
                None,
                still,
                &ui,
            );
        };
        to(&mut p, 2);
        (0..60).for_each(|_| p.lose(1.0 / 60.0, None, &ui));
        assert!(!p.visible() && !p.busy(), "gone, and the frames stop");
        to(&mut p, 0);
        assert_eq!(p.rect().unwrap().0, card(0));
        assert!(p.busy(), "fading in");
    }

    /// A plate sent back while it is still stretched turns round where it is drawn: over the turn no
    /// side of it jumps, or changes its speed by more than a spring can.
    #[test]
    fn a_plate_turns_round_where_it_is_drawn() {
        const DT: f64 = 0.001;
        let ui = Frame::default();
        let mut plate = Plate::default();
        let mut to = |i: usize, frames: usize| -> Vec<[f32; 4]> {
            let mut step = |_| {
                plate.step(Id::new("card", i), card(i), 14.0, DT, None, (0.0, 0.0), &ui);
                let r = plate.rect().expect("a plate").0;
                [r.left, r.top, r.right, r.bottom]
            };
            (0..frames).map(&mut step).collect()
        };
        to(0, 2);
        let mut sides = to(2, 60);
        sides.extend(to(0, 60));
        // 240 px at the stiffest edge's 1200 per second squared is 0.3 px a frame for each frame.
        for s in sides.windows(3) {
            for (a, (b, c)) in s[0].iter().zip(s[1].iter().zip(s[2])) {
                let jolt = ((c - b) - (b - a)).abs();
                assert!(jolt < 1.0, "{jolt} px in {s:?}");
            }
        }
    }
}
