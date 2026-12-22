//! Where the floor is. The headset reports the head's height above a point it chose when its
//! tracking began (the raw height), and no report says where the floor is. So the floor is
//! assumed: [`EYE_HEIGHT_M`] under the eyes of a player who has just put the headset on.
//!
//! A move of the floor moves the whole world, so it moves at four moments only, each a
//! [`FloorMove`]:
//!
//! - `start`: 0.2 s after the first pose. Until then it follows the head.
//! - `put_on`: the headset goes on for the first time, or first since a restart while it was off.
//! - `stood`: the player put it on sitting and has stood up, as [`Floor::has_stood_up`] finds.
//! - `restart`: the tracker started over from another point. The eyes keep their height.
//!
//! A floor moved up by mistake, under a player who climbed on something, stays until a new
//! session. A pause on the way up, above the limit, leaves the rest of the way uncorrected.
//!
//! Plain arithmetic, with no lock and no clock of its own: [`Headset`](crate::Headset) feeds it
//! each pose report and each worn flag, and takes its height off every pose it answers with.

use std::fmt;

/// The eyes' height above the floor when the headset goes on: the middle of standing adults, 5 to
/// 95 of 100 of whom have their eyes between 1.42 and 1.75 m.
const EYE_HEIGHT_M: f32 = 1.6;

/// Eyes higher than this belong to a player who has stood up. It is 0.25 m above
/// [`EYE_HEIGHT_M`]: standing up lifts the eyes by about 0.4 m, straightening up by under 0.15 m.
const STOOD_M: f32 = EYE_HEIGHT_M + 0.25;

/// How long the eyes must stay above [`STOOD_M`]: longer than a jump.
const STOOD_NS: i64 = 1_000_000_000;

/// How long the height must have been still, so that the player is no longer rising.
const STILL_NS: i64 = 500_000_000;

/// How far a still height may stray: a standing player's head sways by about 2 cm in a second.
const STILL_M: f32 = 0.025;

/// The first poses may be left over from an earlier stream, up to 0.45 m away. They are gone
/// within this time.
const SETTLE_NS: i64 = 200_000_000;

/// A longer gap between two poses says nothing about the height in between, so it counts neither
/// as high nor as still. Poses come every 17 ms.
const GAP_NS: i64 = 100_000_000;

/// One move of the floor. Shown, it is the text of a log line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloorMove {
    /// The moment, as the module's head lists them.
    pub why: &'static str,
    /// The eyes' raw height.
    pub eye_raw_m: f32,
    /// The floor's raw height after the move.
    pub floor_raw_m: f32,
    /// How far the floor went up.
    pub moved_m: f32,
}

impl fmt::Display for FloorMove {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "why={} eye_raw_m={:.2} floor_raw_m={:.2} moved_m={:.2}",
            self.why, self.eye_raw_m, self.floor_raw_m, self.moved_m
        )
    }
}

#[derive(Debug, Default)]
pub(crate) struct Floor {
    raw_m: f32,
    /// The eyes' height above the floor at the newest pose.
    eyes_m: f32,
    first_ns: Option<i64>,
    /// When the newest pose arrived.
    last_ns: i64,
    settled: bool,
    worn: bool,
    was_worn: bool,
    /// The next pose is the first of a new tracker.
    restarted: bool,
    /// Since when the eyes have been above [`STOOD_M`].
    high_since: Option<i64>,
    /// Since when the height has stayed within [`STILL_M`] of the height beside it.
    still_since: Option<(i64, f32)>,
}

impl Floor {
    /// The floor's raw height.
    pub fn raw_m(&self) -> f32 {
        self.raw_m
    }

    /// Takes the worn flag of a motion report.
    pub fn worn(&mut self, on: bool) {
        self.worn = on;
        if !on {
            (self.high_since, self.still_since) = (None, None);
        }
    }

    /// The tracker starts over: its raw heights count from another point from now on. A headset
    /// that is off may have been carried away meanwhile, so its next wearing counts as the first.
    pub fn tracker_restarted(&mut self) {
        self.restarted = self.settled;
        self.was_worn &= self.worn;
    }

    /// Takes the raw height of the eyes in a pose report that arrived at `at_ns`.
    pub fn pose(&mut self, eye_raw_m: f32, at_ns: i64) -> Option<FloorMove> {
        let first_ns = *self.first_ns.get_or_insert(at_ns);
        if at_ns - std::mem::replace(&mut self.last_ns, at_ns) > GAP_NS {
            (self.high_since, self.still_since) = (None, None);
        }
        let why = if !self.settled {
            self.settled = at_ns - first_ns >= SETTLE_NS;
            if !self.settled {
                self.raw_m = eye_raw_m - EYE_HEIGHT_M;
            }
            self.settled.then_some("start")
        } else if self.worn && !self.was_worn {
            Some("put_on")
        } else if self.restarted {
            Some("restart")
        } else {
            self.has_stood_up(eye_raw_m, at_ns).then_some("stood")
        };
        let moved = why.map(|why| {
            let eyes_m = match why {
                "restart" => self.eyes_m,
                _ => EYE_HEIGHT_M,
            };
            let from_m = std::mem::replace(&mut self.raw_m, eye_raw_m - eyes_m);
            self.restarted = false;
            self.was_worn |= self.worn;
            (self.high_since, self.still_since) = (None, None);
            FloorMove {
                why,
                eye_raw_m,
                floor_raw_m: self.raw_m,
                moved_m: self.raw_m - from_m,
            }
        });
        self.eyes_m = eye_raw_m - self.raw_m;
        moved
    }

    /// Whether the eyes of a player who wears the headset have been above [`STOOD_M`] for
    /// [`STOOD_NS`], and still for the last [`STILL_NS`].
    fn has_stood_up(&mut self, eye_raw_m: f32, at_ns: i64) -> bool {
        if !self.worn {
            return false;
        }
        let still_since = match self.still_since {
            Some((since, m)) if (eye_raw_m - m).abs() <= STILL_M => since,
            _ => {
                self.still_since = Some((at_ns, eye_raw_m));
                at_ns
            }
        };
        if eye_raw_m - self.raw_m <= STOOD_M {
            self.high_since = None;
            return false;
        }
        let high_since = *self.high_since.get_or_insert(at_ns);
        at_ns - high_since >= STOOD_NS && at_ns - still_since >= STILL_NS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000_000;
    /// A pose report every 16.7 ms.
    const STEP_NS: i64 = S / 60;

    /// A player with a floor: every height is one the tracker reports, in metres.
    struct Player {
        floor: Floor,
        ns: i64,
        moves: Vec<(i64, FloorMove)>,
    }

    impl Player {
        /// Starts with the headset on, the eyes at 0.5 m, and lets the start pass.
        fn sitting() -> Player {
            let mut p = Player {
                floor: Floor::default(),
                ns: 0,
                moves: Vec::new(),
            };
            p.floor.worn(true);
            p.stay(1.0, 0.5);
            p.moves.clear();
            p
        }

        /// `s` seconds along `height`, which gets the seconds since the call.
        fn go(&mut self, s: f32, height: impl Fn(f32) -> f32) {
            for k in 0..(s * 60.0) as i64 {
                self.ns += STEP_NS;
                let m = height(k as f32 / 60.0);
                let moved = self.floor.pose(m, self.ns);
                self.moves.extend(moved.map(|v| (self.ns, v)));
            }
        }

        fn stay(&mut self, s: f32, m: f32) {
            self.go(s, |_| m);
        }

        fn why(&self) -> Vec<&'static str> {
            self.moves.iter().map(|(_, m)| m.why).collect()
        }

        fn eyes(&self) -> f32 {
            self.floor.eyes_m
        }
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    #[test]
    fn a_leftover_first_pose_does_not_set_the_floor() {
        let mut p = Player::sitting();
        p.floor = Floor::default();
        p.stay(0.02, 0.95);
        assert!(near(p.eyes(), 1.6));
        p.stay(0.1, 0.5);
        assert!(p.moves.is_empty() && near(p.eyes(), 1.6));
        p.stay(3.0, 0.5);
        assert_eq!(p.why(), ["start"]);
        assert!(near(p.floor.raw_m(), -1.1), "{:?}", p.moves);
    }

    /// The first wearing sets the floor again, and a later one keeps it.
    #[test]
    fn the_first_wearing_sets_the_floor_and_a_later_one_keeps_it() {
        let mut p = Player::sitting();
        p.floor = Floor::default();
        p.stay(5.0, 0.1);
        p.floor.worn(true);
        p.stay(5.0, 0.5);
        assert_eq!(p.why(), ["start", "put_on"]);
        assert!(near(p.moves[1].1.moved_m, 0.4) && near(p.eyes(), 1.6));
        for (on, m) in [(false, 0.1), (true, 0.6), (false, 0.55), (true, 0.4)] {
            p.floor.worn(on);
            p.stay(20.0, m);
        }
        assert_eq!(p.moves.len(), 2);
        assert!(near(p.eyes(), 1.5));
    }

    /// Up by 0.44 m in 1.3 s, as measured: one move, and none for sitting down and standing again.
    #[test]
    fn standing_up_moves_the_floor_once() {
        let mut p = Player::sitting();
        let rise = |t: f32| 0.5 + 0.44 * (t / 1.3).min(1.0);
        let from = p.ns;
        p.go(10.0, rise);
        assert_eq!(p.why(), ["stood"]);
        let (at, moved) = p.moves[0];
        let above = from + (1.3 * 0.25 / 0.44 * 1e9) as i64;
        assert!((S..S * 3 / 2).contains(&(at - above)), "{}", at - above);
        assert!(near(moved.moved_m, 0.44) && near(p.eyes(), 1.6));
        p.stay(60.0, 0.5);
        assert!(near(p.eyes(), 1.16));
        p.go(60.0, rise);
        assert_eq!(p.moves.len(), 1);
        // Another 0.3 m up is a second time.
        p.stay(5.0, 1.24);
        assert_eq!(p.why(), ["stood"; 2]);
    }

    #[test]
    fn a_jump_a_tiptoe_and_a_restless_height_do_not_move_the_floor() {
        let air = 2.0 * (2.0f32 * 0.5 / 9.81).sqrt();
        let jumps = |t: f32| {
            let t = (t % 1.5).min(air);
            0.5 + 9.81 * t * (air - t) / 2.0
        };
        let mut p = Player::sitting();
        p.go(30.0, jumps);
        p.stay(10.0, 0.62);
        p.stay(5.0, 0.5);
        p.stay(0.9, 1.0);
        p.stay(5.0, 0.5);
        // 7 cm up and down twice a second, all of it above the limit.
        p.go(10.0, |t| {
            1.0 + 0.07 * (t * std::f32::consts::TAU * 2.0).sin()
        });
        assert_eq!(p.why(), [""; 0]);
        p.stay(2.0, 1.0);
        assert_eq!(p.why(), ["stood"]);
    }

    #[test]
    fn only_a_headset_worn_all_the_time_finds_a_player_standing() {
        let mut p = Player::sitting();
        p.floor.worn(false);
        p.stay(5.0, 1.0);
        p.floor.worn(true);
        p.stay(0.9, 1.0);
        // The flag drops for less than the time between two poses.
        p.floor.worn(false);
        p.floor.worn(true);
        p.stay(0.9, 1.0);
        assert!(p.moves.is_empty());
        p.floor.worn(false);
        p.stay(20.0, 0.1);
        p.floor.worn(true);
        let from = p.ns;
        p.stay(5.0, 0.95);
        assert_eq!(p.why(), ["stood"]);
        assert!((S..S * 3 / 2).contains(&(p.moves[0].0 - from)));
        assert!(near(p.eyes(), 1.6));
    }

    #[test]
    fn a_tracker_that_starts_over_keeps_the_eyes_height() {
        let mut p = Player::sitting();
        p.stay(1.0, 0.3);
        assert!(near(p.eyes(), 1.4));
        p.floor.tracker_restarted();
        p.stay(5.0, 1.8);
        assert_eq!(p.why(), ["restart"]);
        assert!(near(p.moves[0].1.moved_m, 1.5) && near(p.eyes(), 1.4));
    }

    /// Laid down at 0.9 m with nobody in it, the headset goes on before the new tracker's first
    /// pose: the wearing sets the floor, not the restart.
    #[test]
    fn a_first_wearing_during_a_restart_sets_the_floor() {
        let mut p = Player::sitting();
        p.floor = Floor::default();
        p.stay(1.0, 1.0);
        p.stay(1.0, 0.3);
        assert!(near(p.eyes(), 0.9));
        p.floor.tracker_restarted();
        p.floor.worn(true);
        p.stay(5.0, 0.2);
        assert_eq!(p.why(), ["start", "put_on"]);
        assert!(near(p.eyes(), 1.6));
    }

    /// Off while the tracker starts over: the eyes keep their height until the next wearing, which
    /// sets the floor again. A headset worn all the while has no second first wearing.
    #[test]
    fn a_restart_forgets_the_wearing_of_a_headset_that_is_off() {
        for on in [false, true] {
            let mut p = Player::sitting();
            p.floor.worn(on);
            p.stay(1.0, 0.3);
            p.floor.tracker_restarted();
            p.stay(1.0, 0.8);
            assert_eq!(p.why(), ["restart"]);
            assert!(near(p.eyes(), 1.4));
            p.floor.worn(true);
            p.stay(1.0, 0.7);
            let (why, eyes): (&[_], _) = match on {
                false => (&["restart", "put_on"], 1.6),
                true => (&["restart"], 1.3),
            };
            assert_eq!(p.why(), why);
            assert!(near(p.eyes(), eyes));
        }
    }

    /// Two high poses with a second of lost ones between them are no second of standing.
    #[test]
    fn a_gap_between_poses_is_no_time() {
        let mut p = Player::sitting();
        p.stay(0.02, 1.0);
        p.ns += S;
        p.stay(0.9, 1.0);
        assert!(p.moves.is_empty());
        p.stay(0.5, 1.0);
        assert_eq!(p.why(), ["stood"]);
    }

    #[test]
    fn a_move_is_shown_as_the_log_has_it() {
        let m = FloorMove {
            why: "stood",
            eye_raw_m: 0.971,
            floor_raw_m: -0.629,
            moved_m: 0.531,
        };
        let line = "why=stood eye_raw_m=0.97 floor_raw_m=-0.63 moved_m=0.53";
        assert_eq!(m.to_string(), line);
    }
}
