//! Console-shell motion: springs for anything the user can retarget, timed
//! choreography for fire-and-forget arrivals.
//!
//! [`Spring`] wraps [`spring_advance`]. Velocity carries across a
//! retarget, so a Back mid-push turns the screen around where it is.
//! [`SpringSpec`] and [`springs`] name a feel instead of a `k`/`c` pair.
//!
//! [`Entrance`] plus the easing functions are a pure function of the clock.
//! A screen holds one and asks it per item; there is no per-item state.
//! Evidence: `spring_spec_matches_the_tray_constants`, `entrance_envelope`.

/// The time step that every spring's `k` and `c` in this console is tuned for, seconds. No spring takes
/// such steps: [`spring_advance`] computes where they lead.
const STEP: f64 = 1.0 / 180.0;
/// Cursor chase: ζ ≈ 0.85 — settles in ~0.3 s with a whisker of overshoot.
pub const SPRING_K: f64 = 200.0;
pub const SPRING_C: f64 = 24.0;
/// Boundary recoil: soft and underdamped (ζ ≈ 0.4) — a rubbery bounce, two visible
/// wobbles, ~0.5 s to rest.
pub const BUMP_K: f64 = 260.0;
pub const BUMP_C: f64 = 13.0;

/// Where a damped spring is after `dt` seconds, and how fast it moves then. It is at `pos` now, moves at
/// `vel` a second and is pulled to `target`. `k` is its stiffness and `c` its damping.
///
/// The answer is where steps of [`STEP`] seconds would have the spring after `dt`, where one step is
/// `vel += (k * (target - pos) - c * vel) * STEP` and then `pos += vel * STEP`. It is computed in one
/// go, so a long frame ends where several short ones do. It runs half a step behind such steps, because
/// each of them moves at the speed that it ends with.
///
/// One step multiplies the distance to the target and the speed by the same 2×2 matrix each time. The
/// logarithm of an eigenvalue of that matrix, over `STEP`, is a rate a second: how fast the spring
/// settles and how fast it swings. These rates go into the formula of a damped spring.
pub fn spring_advance(pos: f64, vel: f64, target: f64, k: f64, c: f64, dt: f64) -> (f64, f64) {
    // The share of its speed that a step takes from the spring.
    let braked = c * STEP;
    debug_assert!(braked < 1.0, "a spring too stiff for its step");
    // The matrix's eigenvalues are `middle` plus and minus the square root of `under_root`. Where that is
    // negative the spring swings past its target and back.
    let middle = 1.0 - (braked + k * STEP * STEP) / 2.0;
    let under_root = middle * middle - (1.0 - braked);
    let ratio = under_root.abs().sqrt() / middle;
    let settle_rate = -(1.0 - braked).ln() / 2.0 / STEP;
    // The formula's cosine at `dt` and its sine over the swing's rate, both shrunk by how far the spring
    // has settled, and the stiffness that belongs to these rates.
    let (cosine, sine, stiffness) = if ratio < 1e-6 {
        // It settles just without a swing.
        let settled = (-settle_rate * dt).exp();
        (settled, settled * dt, settle_rate * settle_rate)
    } else if under_root < 0.0 {
        let swing_rate = ratio.atan() / STEP;
        let settled = (-settle_rate * dt).exp();
        let (sin, cos) = (swing_rate * dt).sin_cos();
        (
            settled * cos,
            settled * sin / swing_rate,
            settle_rate * settle_rate + swing_rate * swing_rate,
        )
    } else {
        // It does not swing: it settles as the sum of a slow part and a fast one.
        let apart = ratio.atanh() / STEP;
        let slow = ((apart - settle_rate) * dt).exp();
        let fast = ((-apart - settle_rate) * dt).exp();
        (
            (slow + fast) / 2.0,
            (slow - fast) / 2.0 / apart,
            settle_rate * settle_rate - apart * apart,
        )
    };
    let away = pos - target;
    (
        target + cosine * away + sine * (vel + settle_rate * away),
        cosine * vel - sine * (stiffness * away + settle_rate * vel),
    )
}

/// Refused-move recoil: the kick against the push, design units/s. A velocity, not a
/// displacement, so the list eases out and springs back rather than jumping.
pub const BUMP_V: f64 = 380.0;
/// Mount entrance ([`Entrance`]): arrival scale, rise (design units), yaw. The home carousel
/// takes scale and rise; the library coverflow adds the yaw.
pub const ENTER_SCALE: f64 = 0.96;
pub const ENTER_RISE: f64 = 12.0;
pub const ENTER_TURN_DEG: f64 = 62.0;

pub fn ease_out_cubic(t: f64) -> f64 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// `tau` is seconds. The exponential is frame-rate independent and never overshoots.
pub fn approach(current: f64, target: f64, dt: f64, tau: f64) -> f64 {
    current + (target - current) * (1.0 - (-dt / tau).exp())
}

/// `response` is the undamped period in seconds; `damping` is ζ (1.0 lands dead).
/// [`SpringSpec::kc`] converts to the integrator's `k`/`c` the same way SwiftUI's
/// `.spring(response:dampingFraction:)` does.
#[derive(Clone, Copy)]
pub struct SpringSpec {
    pub response: f64,
    pub damping: f64,
}

impl SpringSpec {
    /// `k = ω²`, `c = 2ζω` with `ω = 2π/response`. Written with `ω` not `2ζ√k`:
    /// `√k` is `ω`, and `f64::sqrt` is not `const`.
    pub const fn kc(self) -> (f64, f64) {
        let w = std::f64::consts::TAU / self.response;
        (w * w, 2.0 * self.damping * w)
    }
}

/// Shell springs. Carousel pairs ([`SPRING_K`]/[`SPRING_C`], [`BUMP_K`]/[`BUMP_C`]) stay raw:
/// wrapping them as specs invites a tidy-up that retunes the home carousel and the library
/// coverflow.
pub mod springs {
    use super::SpringSpec;

    /// Screen push/pop. Damping 0.88 is just under critical: a full-screen bounce
    /// reads as broken. A spring, not a tween, so a mid-push Back retargets to 0
    /// and the screen turns around where it is.
    pub const NAV: SpringSpec = SpringSpec {
        response: 0.42,
        damping: 0.88,
    };
    /// A push or a pop under Reduce Motion, which is a crossfade: short, and it lands without a bounce.
    pub const NAV_REDUCED: SpringSpec = SpringSpec {
        response: 0.22,
        damping: 1.0,
    };
    /// Focus travel: the plate, and the scrolls that follow focus. Damping 0.78 leaves a
    /// slight overshoot on arrival; that is the pop.
    pub const FOCUS: SpringSpec = SpringSpec {
        response: 0.32,
        damping: 0.78,
    };
    /// The leading edge of the focus plate, quicker than [`FOCUS`]: it covers most of the hop first.
    pub const LEAD: SpringSpec = SpringSpec {
        response: 0.18,
        damping: 0.85,
    };
    /// The trailing edge, softer: it lags, then runs a little past its target into the front.
    /// One motion stretches the plate on the way and squashes it on arrival: on a one-card hop
    /// about 1.35× at 50 ms, 0.92× at 220 ms, settled by 0.55 s.
    pub const TRAIL: SpringSpec = SpringSpec {
        response: 0.36,
        damping: 0.62,
    };
    /// OK down: the pressed element dips to [`super::PRESS_SCALE`] and springs back. Damping
    /// 0.65 so a press reads as a press, not a fade.
    pub const PRESS: SpringSpec = SpringSpec {
        response: 0.16,
        damping: 0.65,
    };
    /// A toast or a modal arriving: the screen push's feel, no bounce.
    pub const MODAL: SpringSpec = SpringSpec {
        response: 0.42,
        damping: 0.88,
    };
    /// Quick-action ring. Looser than [`FOCUS`]: without a whisker past the seats
    /// the twist reads as stopping dead at the commit.
    pub const RING: SpringSpec = SpringSpec {
        response: 0.38,
        damping: 0.72,
    };
    /// A title's page arriving, and a cover on its way there or to the wait for a launch: the two land
    /// together. It sets off as [`FOCUS`] does: 69 % of the way in 0.1 s, 97 % in 0.2 s, at rest in
    /// 0.4 s. It runs 0.2 % past its goal, a pixel on 600: a large picture settles and does not swing.
    pub const ARRIVE: SpringSpec = SpringSpec {
        response: 0.30,
        damping: 0.85,
    };
}

/// How far a press dips the pressed element.
pub const PRESS_SCALE: f64 = 0.97;

/// How long focus stays on one thing before what a press on it would show is fetched, seconds. A held
/// direction steps every 0.16 s ([`MENU_REPEAT_INTERVAL`]), and stops at nothing for this long.
///
/// [`MENU_REPEAT_INTERVAL`]: pf_client_core::menu_nav::MENU_REPEAT_INTERVAL
pub const FOCUS_RESTS: f64 = 0.2;

/// How long a page about a title has its name's line empty for a logo that is on its way, seconds. Then
/// the name stands there in type.
pub const LOGO_WAITS: f64 = 0.25;

/// A scroll that a finger let go of.
pub mod coast {
    /// The speed of a released fling falls to 1/e every this many seconds.
    pub const FLING_TAU: f32 = 0.4;
    /// Past an end, a pan moves the content at most this fraction of the finger...
    pub const RUBBER: f32 = 0.5;
    /// ...halving again once the stretch reaches this fraction of the viewport.
    pub const RUBBER_SPAN: f32 = 0.25;
}

/// What goes round for as long as it shows, turns a second.
pub mod ambient {
    /// The arc of a spinner.
    pub const SPINNER: f64 = 5.0 / 6.0;
    /// The part of a bar that runs along it while nobody knows how much is done.
    pub const BAR: f64 = 0.6;
    /// The ring that spreads from the newest point of a live curve.
    pub const PULSE: f64 = 1.4;
}

/// `k`/`c` come from [`SPRING_K`]/[`SPRING_C`], [`BUMP_K`]/[`BUMP_C`], [`TRAY_K`]/[`TRAY_C`]
/// or [`SpringSpec::kc`].
#[derive(Clone, Copy, PartialEq)]
pub struct Spring {
    pub pos: f64,
    pub vel: f64,
}

impl Default for Spring {
    /// At rest on zero.
    fn default() -> Spring {
        Spring::rest(0.0)
    }
}

impl Spring {
    pub fn rest(pos: f64) -> Spring {
        Spring { pos, vel: 0.0 }
    }

    pub fn step(&mut self, target: f64, k: f64, c: f64, dt: f64) {
        (self.pos, self.vel) = spring_advance(self.pos, self.vel, target, k, c, dt);
    }

    pub fn step_spec(&mut self, target: f64, spec: SpringSpec, dt: f64) {
        let (k, c) = spec.kc();
        self.step(target, k, c, dt);
    }

    /// Snap onto `target` once motion is imperceptible, so the frame loop stops dirtying.
    pub fn settle(&mut self, target: f64, eps_pos: f64, eps_vel: f64) {
        if (target - self.pos).abs() < eps_pos && self.vel.abs() < eps_vel {
            self.pos = target;
            self.vel = 0.0;
        }
    }
}

/// Tray slide: `.spring(response: 0.32, dampingFraction: 0.86)`, rounded
/// (exact is 385.53 / 33.77). Pinned by `spring_spec_matches_the_tray_constants`.
pub const TRAY_K: f64 = 385.0;
pub const TRAY_C: f64 = 33.7;

/// Overshoots 1.0 then settles, so a card reads as thrown. `C1` is 1.2, not the CSS
/// 1.70158: full strength reads as a bounce.
pub fn ease_out_back(t: f64) -> f64 {
    const C1: f64 = 1.2;
    const C3: f64 = C1 + 1.0;
    let u = t.clamp(0.0, 1.0) - 1.0;
    1.0 + C3 * u * u * u + C1 * u * u
}

/// Fraction of `window` spent fading. 0.34 so the card is solid before it stops moving.
const FADE_SHARE: f64 = 0.34;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct EntranceSpec {
    /// Seconds for one item to arrive.
    pub window: f64,
    /// Seconds from the anchor to the item beside it.
    pub stagger: f64,
    /// Seconds that the delay comes near to and never passes. Each gap is smaller than the one before it
    /// by the share `stagger / cap`, so the far items close up and none of them land in one block.
    pub cap: f64,
}

impl EntranceSpec {
    /// Seconds that an item so many `steps` from the anchor waits.
    fn delay(&self, steps: usize) -> f64 {
        self.cap * (1.0 - (1.0 - self.stagger / self.cap).powf(steps as f64))
    }
}

pub mod entrances {
    use super::EntranceSpec;

    /// Cards, posters and coverflow: 40 ms from the first to the second, a ripple rather than a
    /// sequence. Each gap after that is a sixth smaller.
    pub const CARDS: EntranceSpec = EntranceSpec {
        window: 0.5,
        stagger: 0.04,
        cap: 0.24,
    };
    /// A poster grid: the [`CARDS`] ripple along a row, with room for rows to follow one
    /// another. The grid counts a row as several steps, so a screenful cascades downward.
    pub const GRID: EntranceSpec = EntranceSpec {
        window: 0.5,
        stagger: 0.04,
        cap: 0.6,
    };
    /// Menu rows. A shorter window than [`CARDS`], still staggered: under about three frames
    /// apart the rows read as one arrival rather than a ripple.
    pub const ROWS: EntranceSpec = EntranceSpec {
        window: 0.42,
        stagger: 0.055,
        cap: 0.33,
    };
    /// The words of a page about one title: its name, the facts, the buttons, the blocks. As [`ROWS`],
    /// but short enough that the fourth stands within 0.45 s of the press.
    pub const PARTS: EntranceSpec = EntranceSpec {
        window: 0.29,
        stagger: 0.045,
        cap: 0.135,
    };
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct EntranceAt {
    /// Progress on [`ease_out_back`] (overshoots 1.0). The screen picks what moves.
    pub travel: f64,
    pub fade: f64,
}

impl EntranceAt {
    pub const SETTLED: EntranceAt = EntranceAt {
        travel: 1.0,
        fade: 1.0,
    };
}

/// Pure function of the shell clock. A screen holds one and asks it per item;
/// there is no per-card state. Arm once per mount, not per frame.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Entrance {
    spec: EntranceSpec,
    anchor: usize,
    t0: f64,
    /// Snapshotted at arm time so one entrance plays one way if the setting moves.
    reduced: bool,
}

impl Entrance {
    /// Arm at `t0`, under the frame's Reduce Motion. Callers pass the cursor as `anchor`
    /// so a restored selection assembles around the eye, not from a corner.
    pub fn new(spec: EntranceSpec, anchor: usize, t0: f64, reduced: bool) -> Entrance {
        Entrance {
            spec,
            anchor,
            t0,
            reduced,
        }
    }

    pub fn at(&self, i: usize, t: f64) -> EntranceAt {
        let elapsed = t - self.t0;
        if self.reduced {
            return EntranceAt {
                travel: 1.0,
                fade: (elapsed / self.spec.window).clamp(0.0, 1.0),
            };
        }
        let delay = self.spec.delay(self.anchor.abs_diff(i));
        let w = ((elapsed - delay) / self.spec.window).clamp(0.0, 1.0);
        EntranceAt {
            travel: ease_out_back(w),
            fade: ease_out_cubic(w / FADE_SHARE),
        }
    }

    /// Over at `cap + window` regardless of `len`, so callers can drop the entrance
    /// without counting items.
    pub fn done(&self, t: f64) -> bool {
        t - self.t0 >= self.spec.cap + self.spec.window
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stay finite through a stalled frame (0.05 s).
    #[test]
    fn springs_converge() {
        let (mut pos, mut vel) = (0.0, 0.0);
        for _ in 0..120 {
            (pos, vel) = spring_advance(pos, vel, 3.0, SPRING_K, SPRING_C, 1.0 / 60.0);
        }
        assert!((pos - 3.0).abs() < 0.01, "{pos}");
        let (p, v) = spring_advance(0.0, 0.0, 1.0, BUMP_K, BUMP_C, 0.05);
        assert!(
            p.is_finite() && v.is_finite() && p > 0.0 && p < 2.0,
            "{p}/{v}"
        );
    }

    /// Where a spring from 0 to 1 is `later` than 50, 100, 220 and 400 ms, in `frames`, which repeat.
    fn walk((k, c): (f64, f64), frames: &[f64], later: f64) -> [f64; 4] {
        [0.05, 0.1, 0.22, 0.4].map(|end| {
            let (mut s, mut t) = (Spring::rest(0.0), 0.0);
            for dt in frames.iter().cycle() {
                let dt = dt.min(end + later - t);
                if dt < 1e-9 {
                    break;
                }
                s.step(1.0, k, c, dt);
                t += dt;
            }
            s.pos
        })
    }

    /// A spring is in one place at one time whatever the frames are, and the path is the one that its
    /// numbers were picked for: `at` is where steps of [`STEP`] have it, half a step ahead.
    #[test]
    fn a_spring_takes_one_path_at_every_frame_rate() {
        let spec = |response, damping| SpringSpec { response, damping }.kc();
        let (focus, press) = (springs::FOCUS.kc(), springs::PRESS.kc());
        let (ahead, behind) = (spec(0.18, 0.85), spec(0.36, 0.62));
        let springs = [
            ("the plate", focus, [0.323635, 0.702416, 1.005090, 1.001545]),
            ("its front", ahead, [0.626766, 0.931819, 1.000258, 1.000001]),
            ("its back", behind, [0.291863, 0.703309, 1.073207, 0.997836]),
            ("a press", press, [0.803132, 1.045008, 0.998310, 0.999997]),
            (
                "the tray",
                (TRAY_K, TRAY_C),
                [0.311335, 0.665325, 0.975952, 1.000975],
            ),
        ];
        let even = [60.0, 30.0, 40.0, 90.0, 120.0, 144.0, 240.0].map(|hz: f64| vec![1.0 / hz]);
        let uneven = vec![0.011, 0.023, 0.016, 0.009];
        let apart =
            |a: [f64; 4], b: [f64; 4]| (0..4).map(|i| (a[i] - b[i]).abs()).fold(0.0, f64::max);
        for (name, kc, at) in springs {
            let by = apart(walk(kc, &even[0], STEP / 2.0), at);
            assert!(by < 0.005, "{name} is {by} off its path");
            let first = walk(kc, &even[0], 0.0);
            for frames in even.iter().chain([&uneven]) {
                let by = apart(walk(kc, frames, 0.0), first);
                assert!(by < 0.002, "{name} is {by} off in frames of {frames:?}");
            }
        }
    }

    /// A long frame does what short ones do, from any place at any speed, whether the spring swings,
    /// creeps or neither, and its speed is what its place changes by. A frame of no time is none.
    #[test]
    fn a_long_frame_is_as_good_as_short_ones() {
        let critical = 20.0 * (2.0 - 20.0 * STEP);
        for (k, c) in [
            (200.0, 24.0),
            (260.0, 13.0),
            (400.0, critical),
            (200.0, 90.0),
        ] {
            let go = |(pos, vel), dt| spring_advance(pos, vel, 7.0, k, c, dt);
            let from = (3.0, -40.0);
            let (pos, vel) = go(from, 0.05);
            let (p, v) = [0.02, 0.001, 0.029].into_iter().fold(from, go);
            assert!((p - pos).abs() < 1e-6 && (v - vel).abs() < 1e-6, "{k}/{c}");
            let on = go((pos, vel), 1e-6).0;
            assert!(((on - pos) / 1e-6 - vel).abs() < 1e-2, "{k}/{c}: {vel}");
            assert_eq!(go(from, 0.0), from);
        }
    }

    #[test]
    fn ease_out_cubic_shape() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!(ease_out_cubic(0.5) > 0.5, "front-loaded");
        assert_eq!(ease_out_cubic(2.0), 1.0, "clamped");
    }

    #[test]
    fn approach_converges_and_never_overshoots() {
        let mut v = 0.0;
        for _ in 0..120 {
            v = approach(v, 1.0, 1.0 / 60.0, 0.06);
            assert!(v <= 1.0);
        }
        assert!((v - 1.0).abs() < 1e-6);
    }

    #[test]
    fn spring_settles() {
        let mut s = Spring::rest(0.0);
        for _ in 0..240 {
            s.step(1.0, SPRING_K, SPRING_C, 1.0 / 60.0);
            s.settle(1.0, 0.001, 0.01);
        }
        assert_eq!((s.pos, s.vel), (1.0, 0.0));
    }

    /// The feel the raw [`TRAY_K`]/[`TRAY_C`] pair rounds.
    const TRAY: SpringSpec = SpringSpec {
        response: 0.32,
        damping: 0.86,
    };

    /// `kc` vs [`TRAY_K`]/[`TRAY_C`]. Those are rounded (385.0/33.7 vs 385.53/33.77),
    /// so the assert is 0.3 %, not exact.
    #[test]
    fn spring_spec_matches_the_tray_constants() {
        let (k, c) = TRAY.kc();
        assert!(
            (k - TRAY_K).abs() / TRAY_K < 0.003,
            "k: spec says {k}, TRAY_K is {TRAY_K}"
        );
        assert!(
            (c - TRAY_C).abs() / TRAY_C < 0.003,
            "c: spec says {c}, TRAY_C is {TRAY_C}"
        );
    }

    /// Asserted on fade, not travel: ease-out-back overshoots, so a card at 80 % of
    /// its window can be further displaced than one that has already landed.
    #[test]
    fn entrance_envelope() {
        let e = Entrance::new(entrances::CARDS, 5, 0.0, false);

        for t in [0.05, 0.2, 0.4, 0.7, 1.1] {
            let anchor = e.at(5, t).fade;
            for i in 0..14 {
                assert!(
                    e.at(i, t).fade <= anchor + 1e-9,
                    "item {i} beat the anchor at t={t}"
                );
            }
            assert_eq!(e.at(3, t), e.at(7, t));
        }

        // Past `cap / stagger` steps one item still comes after the other.
        let far = (entrances::CARDS.cap / entrances::CARDS.stagger).ceil() as usize + 1;
        assert!(e.at(5 + far, 0.3).fade > e.at(6 + far, 0.3).fade);

        let mut last = 0.0;
        for step in 0..=120 {
            let at = e.at(9, f64::from(step) * 0.01);
            assert!(at.fade >= last - 1e-9, "fade went backwards at step {step}");
            assert!((0.0..=1.0).contains(&at.fade));
            last = at.fade;
        }

        let over = entrances::CARDS.cap + entrances::CARDS.window;
        assert!(e.done(over));
        assert!(!e.done(over - 0.01));
        for i in [5, 9, 400] {
            assert_eq!(e.at(i, over), EntranceAt::SETTLED, "item {i} never landed");
        }
    }

    /// The items of a long list follow each other more and more closely, and no two come at once. The
    /// list is over when the farthest one has arrived.
    #[test]
    fn the_gaps_of_an_entrance_shrink_with_distance() {
        for (name, spec) in [
            ("CARDS", entrances::CARDS),
            ("GRID", entrances::GRID),
            ("ROWS", entrances::ROWS),
            ("PARTS", entrances::PARTS),
        ] {
            let gaps = (0..40).map(|i| spec.delay(i + 1) - spec.delay(i));
            let gaps: Vec<f64> = gaps.collect();
            assert!((gaps[0] - spec.stagger).abs() < 1e-12, "{name}: {gaps:?}");
            for (i, pair) in gaps.windows(2).enumerate() {
                let shrinks = 0.0 < pair[1] && pair[1] < pair[0];
                assert!(shrinks, "{name}, step {}: {pair:?}", i + 2);
            }
            let e = Entrance::new(spec, 0, 0.0, false);
            let over = spec.cap + spec.window;
            for i in [1, 40, 4000] {
                assert!(spec.delay(i) <= spec.cap, "{name}: {}", spec.delay(i));
                assert_eq!(e.at(i, over), EntranceAt::SETTLED, "{name} {i}");
            }
            assert!(e.done(over));
        }
    }

    /// `entrance_envelope` cannot see this: stagger 0 satisfies every shape property
    /// and arrives as one event. Derived from the specs so a re-tune that undoes the
    /// fan fails here.
    #[test]
    fn entrance_stagger_reads_as_a_sequence() {
        // Measured against the fade, not `window`: an item is perceptually done a
        // third of the way through the window, so `window` flatters the stagger.
        let separation = |spec: EntranceSpec| {
            let e = Entrance::new(spec, 5, 0.0, false);
            let t_mid = 0.5 * FADE_SHARE * spec.window;
            e.at(5, t_mid).fade - e.at(6, t_mid).fade
        };
        let cards = separation(entrances::CARDS);
        assert!(cards > 0.2, "CARDS neighbours arrive together: {cards}");
        let rows = separation(entrances::ROWS);
        assert!(rows > 0.5, "ROWS is quieter, not staggerless: {rows}");

        for (name, spec, budget) in [
            ("CARDS", entrances::CARDS, 1.25),
            ("GRID", entrances::GRID, 1.25),
            ("ROWS", entrances::ROWS, 0.8),
        ] {
            // Where a gap is less than three quarters of the one before it, the
            // third item already comes with the rest.
            let steps = spec.cap / spec.stagger;
            assert!(steps >= 4.0, "{name} fans only {steps} steps");
            // Cursor delay is 0, so this budget is peripheral polish. Fail here
            // rather than treat "too long" as an opinion.
            let total = spec.cap + spec.window;
            assert!(total <= budget, "{name} takes {total} s to retire");
        }
    }

    #[test]
    fn ease_out_back_overshoots_then_lands() {
        // Tolerance, not exact: `1 − 2.2 + 1.2` is 0 in reals and −2.2e−16 in f64.
        assert!(ease_out_back(0.0).abs() < 1e-12);
        assert_eq!(ease_out_back(1.0), 1.0);
        assert_eq!(ease_out_back(2.0), 1.0, "clamped");
        let peak = (0..=100)
            .map(|i| ease_out_back(f64::from(i) / 100.0))
            .fold(f64::MIN, f64::max);
        assert!(peak > 1.0, "no overshoot at all: {peak}");
        assert!(peak < 1.12, "overshoot reads as a bounce: {peak}");
    }

    /// Snapshotted at arm time: the flag is flipped after `new` and the entrance
    /// must still play as a staggerless crossfade.
    #[test]
    fn entrance_under_reduced_motion_is_a_staggerless_crossfade() {
        let e = Entrance::new(entrances::CARDS, 5, 0.0, true);
        for t in [0.0, 0.1, 0.3, 0.6] {
            let a = e.at(5, t);
            assert_eq!(a.travel, 1.0, "nothing travels");
            assert_eq!(a, e.at(200, t), "and nothing staggers");
        }
        assert_eq!(e.at(0, 0.6), EntranceAt::SETTLED);
    }

    /// Peak of a unit step as a fraction over the target. 120 Hz so this is the
    /// spring's shape, not the sampling's.
    fn peak_overshoot(spec: SpringSpec) -> f64 {
        let mut s = Spring::rest(0.0);
        let mut peak: f64 = 0.0;
        for _ in 0..600 {
            s.step_spec(1.0, spec, 1.0 / 120.0);
            peak = peak.max(s.pos);
        }
        (peak - 1.0).max(0.0)
    }

    /// FOCUS must overshoot enough to read as a pop; the tray and NAV must not
    /// wobble. A re-tune that breaks either fails here.
    #[test]
    fn spec_damping_choices_show_up_as_overshoot() {
        let focus = peak_overshoot(springs::FOCUS);
        assert!(focus > 0.005, "FOCUS must visibly overshoot, got {focus}");
        let tray = peak_overshoot(TRAY);
        assert!(
            tray < 0.01,
            "the tray must not visibly overshoot, got {tray}"
        );
        let nav = peak_overshoot(springs::NAV);
        assert!(nav < 0.01, "NAV must not visibly overshoot, got {nav}");
        assert!(
            peak_overshoot(springs::PRESS) > focus,
            "PRESS is the loosest of the table"
        );
    }
}
