//! One scroll's offset and what moves it: a finger, a fling, a bounce back from past an end,
//! and the glide that follows focus. It knows no node and no rectangle; the tree that owns it
//! says how far its content reaches ([`Scroll::lay_out`]) and steps it once a frame
//! ([`Scroll::tick`]).
//!
//! A finger wins over a follow: a scroll it panned stays parked where the finger left it until
//! focus asks for somewhere new, or its owner says that focus moved ([`Scroll::resume`]).
//! Pinned by `el::tests`.

use super::Axis;
use crate::anim::{springs, Spring};

/// A released fling's speed falls to 1/e every this many seconds.
const FLING_TAU: f32 = 0.4;
/// Slower than this, px/s, a fling has stopped.
const FLING_STOP: f32 = 20.0;
/// Past an end, a pan moves the content at most this fraction of the finger...
const RUBBER: f32 = 0.5;
/// ...halving again once the stretch reaches this fraction of the viewport.
const RUBBER_SPAN: f32 = 0.25;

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
