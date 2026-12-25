//! One scroll's offset and what moves it: a finger, a fling, a bounce back from past an end,
//! and the glide that follows focus. It knows no node and no rectangle; the tree that owns it
//! says how far its content reaches ([`Scroll::lay_out`]) and steps it once a frame
//! ([`Scroll::tick`]).
//!
//! A finger wins over a follow: a scroll it panned stays parked where the finger left it until
//! focus asks for somewhere new, or its owner says that focus moved ([`Scroll::resume`]).

use crate::anim::{springs, Spring};

/// A released fling's speed falls to 1/e every this many seconds.
const FLING_TAU: f32 = 0.4;
/// Slower than this, px/s, a fling has stopped.
const FLING_STOP: f32 = 20.0;
/// Past an end, a pan moves the content at most this fraction of the finger...
const RUBBER: f32 = 0.5;
/// ...halving again once the stretch reaches this fraction of the viewport.
const RUBBER_SPAN: f32 = 0.25;

/// The way a scroll runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Vertical,
    Horizontal,
}

/// A scroll's offset, and the one motion that has it now.
#[derive(Clone, Copy, Default)]
pub(crate) struct Scroll {
    pub(crate) offset: f32,
    /// px/s: a fling, or a bounce back from past an end.
    vel: f32,
    /// A finger is panning it.
    held: bool,
    /// Where it is springing back to from past an end, until the spring settles there: that end, or
    /// what a [`Scroll::follow`] asks for.
    bounce: Option<f32>,
    /// Where a [`Scroll::follow`] is taking the offset, and its speed, until it lands.
    goal: Option<(f32, f32)>,
    /// The last target [`Scroll::follow`] was asked for. A finger parks the scroll where
    /// it left it until a different target arrives.
    asked: Option<f32>,
    parked: bool,
    /// The follow took over from a finger ([`Scroll::land`]) or meets an end that came nearer
    /// ([`Scroll::lay_out`]), until it lands.
    thrown: bool,
    /// The stiffness and damping a follow glides on; the focus spring where nobody sets it.
    pub(crate) glide: Option<(f64, f64)>,
    /// Furthest in-range offset and the viewport's length, as of the last layout.
    pub(crate) max: f32,
    pub(crate) view: f32,
    /// Set at layout; a drag is taken only along it.
    pub(crate) axis: Option<Axis>,
}

impl Scroll {
    /// Signed distance past the nearest end; zero in range.
    fn excess(&self) -> f32 {
        self.offset - self.offset.clamp(0.0, self.max)
    }

    /// The axis it runs on, its viewport's length and its furthest offset, as just laid out. A glide
    /// can meet an end that came nearer than its goal at any speed: it runs over that end and springs
    /// back, as a fling does.
    pub(crate) fn lay_out(&mut self, axis: Axis, view: f32, max: f32) {
        self.thrown |= max < self.max && self.goal.is_some_and(|(goal, _)| goal > max);
        self.max = max;
        self.view = view;
        self.axis = Some(axis);
        self.clamp();
    }

    /// Keeps a resting or gliding offset on the content; one in motion springs back on its own.
    /// A glide overshoots its goal, so this runs every frame after [`Scroll::tick`].
    pub(crate) fn clamp(&mut self) {
        let max = self.max;
        if let Some((goal, _)) = self.goal.as_mut() {
            *goal = goal.clamp(0.0, max);
        }
        if !self.held && self.vel == 0.0 && self.bounce.is_none() {
            self.offset = self.offset.clamp(0.0, max);
        }
    }

    /// Jump there and stop; clamped to the content on the next layout. Ends a follow and a
    /// finger's park.
    pub(crate) fn jump(&mut self, offset: f32) {
        self.offset = offset;
        self.vel = 0.0;
        self.bounce = None;
        self.goal = None;
        self.asked = None;
        self.parked = false;
        self.thrown = false;
    }

    /// Glide to `target` on [`Scroll::glide`]; call it every frame. A finger holds it off, and a
    /// scroll a finger parked waits for a target other than the one it left. It takes over a fling at
    /// its speed. Past an end it springs back to `target` and not to that end. `snap` lands at once.
    /// Clamped to the content of the last layout, once there is one.
    pub(crate) fn follow(&mut self, target: f32, snap: bool) {
        if self.parked && self.asked == Some(target) {
            return;
        }
        self.parked = false;
        self.asked = Some(target);
        if let Some(to) = &mut self.bounce {
            *to = target.clamp(0.0, self.max);
            return;
        }
        if self.held || self.vel != 0.0 && self.excess() != 0.0 {
            return;
        }
        let thrown = std::mem::take(&mut self.vel);
        if snap || self.offset == target {
            // Past the end, the next tick would take it for a stretch and bounce it back.
            let laid_out = self.view > 0.0;
            self.offset = if laid_out {
                target.clamp(0.0, self.max)
            } else {
                target
            };
            self.goal = None;
        } else {
            self.goal = Some((target, self.goal.map_or(thrown, |(_, v)| v)));
        }
    }

    /// Focus moved: the next [`Scroll::follow`] counts as new, even to where the scroll was
    /// headed when a finger took it. Two rows near an end share one target.
    pub(crate) fn resume(&mut self) {
        self.asked = None;
    }

    /// A follow is still gliding: keep drawing frames.
    pub(crate) fn following(&self) -> bool {
        self.goal.is_some()
    }

    /// Where it comes to rest: what it springs back to, a gliding follow's goal, else its offset.
    pub(crate) fn destination(&self) -> f32 {
        let goal = self.goal.map(|(goal, _)| goal);
        self.bounce.or(goal).unwrap_or(self.offset)
    }

    /// A finger moved the offset by `delta`. Past an end the content lags the finger, more the
    /// further it is stretched.
    pub(crate) fn pan(&mut self, delta: f32) {
        self.held = true;
        self.vel = 0.0;
        self.bounce = None;
        self.goal = None;
        self.parked = true;
        self.thrown = false;
        let excess = self.excess();
        self.offset += if excess * delta > 0.0 {
            delta * RUBBER / (1.0 + excess.abs() / (RUBBER_SPAN * self.view.max(1.0)))
        } else {
            delta
        };
    }

    /// The finger lifted with the offset moving at `vel` px/s.
    pub(crate) fn release(&mut self, vel: f32) {
        self.held = false;
        self.vel = vel;
        if vel.abs() < FLING_STOP && self.excess() == 0.0 {
            self.stop();
        }
    }

    /// What a finger moved stands still, on a whole pixel: words between two are blurred.
    fn stop(&mut self) {
        self.vel = 0.0;
        self.offset = self.offset.round().min(self.max);
    }

    /// Glides `by` px on from where it is headed, as far as it goes, and parks it there as a finger
    /// does. It sets out as fast as it goes already. `false` where it is at that end.
    pub(crate) fn turn(&mut self, by: f32, snap: bool) -> bool {
        if self.vel != 0.0 {
            self.land();
        }
        let from = self.destination();
        let to = (from + by).clamp(0.0, self.max);
        if to == from {
            return false;
        }
        let asked = self.asked.take();
        self.follow(to, snap);
        (self.asked, self.parked) = (asked, true);
        true
    }

    /// How fast the finger that let go had it, px/s, until something else moves it.
    pub(crate) fn speed(&self) -> f32 {
        self.vel
    }

    /// The next [`Scroll::follow`] takes over the fling at its speed. Past an end the bounce comes
    /// first.
    pub(crate) fn land(&mut self) {
        if self.excess() == 0.0 {
            self.goal = Some((self.offset, std::mem::take(&mut self.vel)));
            self.thrown = true;
        }
    }

    /// It glides to where a finger threw it.
    pub(crate) fn thrown(&self) -> bool {
        self.thrown && self.goal.is_some()
    }

    /// Advance a fling, a bounce or a follow by `dt` seconds; a finger holds it still.
    pub(crate) fn tick(&mut self, dt: f32) {
        if self.held {
            return;
        }
        // Past an end: spring back, at the speed of the fling or the glide that led there. The
        // spring owns the offset until it settles, swings into range included. Its goal stays on the
        // content, whose length can change in every frame.
        if self.excess() != 0.0 && self.bounce.is_none() {
            if let Some((_, vel)) = self.goal.take() {
                self.vel = vel;
            }
            self.bounce = Some(self.offset - self.excess());
        }
        if let Some(end) = self.bounce.map(|end| end.clamp(0.0, self.max)) {
            let mut sp = Spring {
                pos: f64::from(self.offset - end),
                vel: f64::from(self.vel),
            };
            sp.step_spec(0.0, springs::FOCUS, f64::from(dt));
            sp.settle(0.0, 0.5, 5.0);
            self.offset = end + sp.pos as f32;
            self.vel = sp.vel as f32;
            if sp.pos == 0.0 && sp.vel == 0.0 {
                self.bounce = None;
            }
        } else if self.vel != 0.0 {
            self.offset += self.vel * dt;
            self.vel *= (-dt / FLING_TAU).exp();
            if self.vel.abs() < FLING_STOP {
                self.stop();
            }
        } else if let Some((goal, v)) = self.goal {
            let goal = goal.clamp(0.0, self.max);
            let mut sp = Spring {
                pos: f64::from(self.offset),
                vel: f64::from(v),
            };
            let (k, c) = self.glide.unwrap_or(springs::FOCUS.kc());
            sp.step(f64::from(goal), k, c, f64::from(dt));
            sp.settle(f64::from(goal), 0.5, 5.0);
            self.offset = sp.pos as f32;
            self.goal = (self.offset != goal || sp.vel != 0.0).then_some((goal, sp.vel as f32));
            self.thrown &= self.goal.is_some();
            if self.thrown && self.excess() != 0.0 {
                // Thrown into an end: it runs over that and springs back, as any fling does.
                self.vel = sp.vel as f32;
                self.goal = None;
            }
        }
    }

    /// Held, flinging or bouncing: not the moment for a widget to move it.
    pub(crate) fn moving(&self) -> bool {
        self.held || self.vel != 0.0 || self.bounce.is_some() || self.excess() != 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1,990 px of content in a viewport of 300.
    fn list() -> Scroll {
        let mut s = Scroll::default();
        s.lay_out(Axis::Vertical, 300.0, 1690.0);
        s
    }

    /// One frame of `dt` seconds, as the tree has it.
    fn frame(s: &mut Scroll, dt: f32) {
        s.tick(dt);
        s.lay_out(Axis::Vertical, s.view, s.max);
    }

    fn run(s: &mut Scroll, seconds: f32) {
        (0..(seconds * 120.0) as usize).for_each(|_| frame(s, 1.0 / 120.0));
    }

    #[test]
    fn a_pan_follows_the_finger_and_rubber_bands_past_an_end() {
        let mut s = list();
        s.pan(100.0);
        assert_eq!(s.offset, 100.0);
        s.pan(-150.0);
        assert_eq!(s.offset, -50.0, "in range, one to one");
        s.pan(-50.0);
        let stretched = s.offset;
        assert!(
            (-70.0..-55.0).contains(&stretched),
            "past the top it lags: {stretched}"
        );
        frame(&mut s, 1.0 / 120.0);
        assert_eq!(s.offset, stretched, "held there, a layout leaves it");
        assert!(s.moving());

        s.release(0.0);
        run(&mut s, 1.0);
        assert_eq!(s.offset, 0.0, "springs back to the top");
        assert!(!s.moving());
    }

    #[test]
    fn a_fling_decays_to_a_stop_and_bounces_off_an_end() {
        let mut s = list();
        s.release(1000.0);
        run(&mut s, 3.0);
        // ∫ 1000·e^(−t/0.4) until it drops under 20 px/s: 0.4 × 1000 × 0.98.
        assert!((370.0..400.0).contains(&s.offset), "{}", s.offset);
        assert!(!s.moving());

        s.jump(1600.0);
        s.release(3000.0);
        let mut furthest = 0.0f32;
        for _ in 0..360 {
            frame(&mut s, 1.0 / 120.0);
            furthest = furthest.max(s.offset);
        }
        assert!(furthest > 1690.0, "overshoots the end: {furthest}");
        assert!(furthest < 1690.0 + 150.0, "but not by a screen: {furthest}");
        assert_eq!((s.offset, s.moving()), (1690.0, false));
    }

    #[test]
    fn a_follow_glides_to_its_target_and_lands() {
        let mut s = list();
        s.follow(500.0, false);
        assert!(s.following());
        frame(&mut s, 1.0 / 120.0);
        let first = s.offset;
        assert!(first > 0.0 && first < 500.0, "one frame in: {first}");
        run(&mut s, 2.0);
        assert_eq!(s.offset, 500.0);
        assert!(!s.following() && !s.moving());
        // A snap lands at once; a target past the end stops at the end.
        s.follow(100.0, true);
        assert_eq!(s.offset, 100.0);
        s.follow(5000.0, false);
        run(&mut s, 2.0);
        assert_eq!(s.offset, 1690.0);
    }

    /// An owner under Reduce Motion snaps every frame, and its own sum for the end may lie past the
    /// laid-out one: the scroll rests at the end and does not bounce.
    #[test]
    fn a_snap_past_the_end_rests_at_the_end() {
        let mut s = list();
        for _ in 0..5 {
            s.follow(1698.0, true);
            frame(&mut s, 1.0 / 60.0);
            assert_eq!((s.offset, s.moving()), (1690.0, false));
        }
    }

    /// A finger leaves the scroll where it let go; the follow resumes once focus asks for
    /// somewhere new.
    #[test]
    fn a_finger_parks_a_follow_until_focus_moves() {
        let mut s = list();
        s.follow(500.0, true);
        s.pan(200.0);
        s.release(0.0);
        run(&mut s, 1.0);
        assert_eq!(s.offset, 700.0, "in range, it stays put");
        s.follow(500.0, false);
        run(&mut s, 1.0);
        assert_eq!(s.offset, 700.0, "the same target does not pull it back");
        s.follow(300.0, false);
        run(&mut s, 2.0);
        assert_eq!(s.offset, 300.0, "a new target does");
    }

    /// Content that gets shorter while a scroll glides over what goes takes the scroll back with it, to
    /// where the content ends at last.
    #[test]
    fn an_end_that_moves_in_springs_a_glide_back() {
        let mut s = Scroll::default();
        s.lay_out(Axis::Horizontal, 100.0, 200.0);
        let (mut was, mut step) = (0.0, 0.0);
        for f in 0..1000 {
            s.follow(150.0_f32.min(s.max), false);
            s.tick(0.001);
            s.clamp();
            s.max = (200.0 - f as f32).max(0.0);
            let now = s.offset - was;
            assert!((now - step).abs() < 0.5, "{f}: {step} to {now}");
            (was, step) = (s.offset, now);
        }
        assert_eq!((s.offset, s.moving()), (0.0, false));
    }

    /// Past an end that came nearer it goes to where focus has it, and does not stop at that end first.
    #[test]
    fn a_scroll_past_its_end_goes_where_it_is_asked() {
        let mut s = Scroll::default();
        s.lay_out(Axis::Horizontal, 100.0, 200.0);
        s.follow(200.0, true);
        s.max = 120.0;
        for f in 0..1000 {
            let was = s.offset;
            s.tick(0.001);
            s.clamp();
            s.follow(40.0, false);
            assert_eq!(s.destination(), 40.0);
            let stands = s.offset >= was && (60.0..190.0).contains(&was);
            assert!(!stands, "{f}: at {was}");
        }
        assert_eq!((s.offset, s.moving()), (40.0, false));
    }

    /// What a finger left stands on a whole pixel, thrown or not.
    #[test]
    fn a_scroll_that_a_finger_left_rests_on_a_whole_pixel() {
        for speed in [0.0, 12.0, 700.0] {
            let mut s = Scroll::default();
            s.lay_out(Axis::Vertical, 100.0, 1_000.0);
            s.pan(100.4);
            s.release(speed);
            (0..200).for_each(|_| s.tick(1.0 / 60.0));
            assert!(!s.moving() && s.offset >= 100.0, "{speed}");
            assert_eq!(s.offset.fract(), 0.0, "{speed}");
        }
    }
}
