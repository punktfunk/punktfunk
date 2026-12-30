//! Steam Controller / Deck rich-input fallback when the host backend is not
//! virtual `hid-steam` (DualSense / DualShock 4 / Xbox), plus a Steam pad's motion: the rescale
//! and the orientation its firmware works out ([`Orientation`]).
//!
//! `PUNKTFUNK_STEAM_REMAP`: `key=value`, `,`/`;`-separated (`paddles=stickclicks`).
//! Pin paddles here; motion units in `crates/host/pf-inject/tests/motion_contract.rs`.
//!
//! uinput Xbox already exposes the grips as Elite paddles (`BTN_TRIGGER_HAPPY5-8`);
//! DualSense, DS4 and Switch Pro (no native back-button slot) fold them; the Steam Controller
//! (two grips) folds PADDLE3/4.

use punktfunk_core::input::gamepad as gs;
use std::time::{Duration, Instant};

/// Target for the four Steam back grips when the backend has no native HID slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PaddleFallback {
    #[default]
    Drop,
    /// L4/L5 → left-stick click, R4/R5 → right-stick click.
    StickClicks,
    /// L4/L5 → left bumper, R4/R5 → right bumper.
    Shoulders,
}

/// Parsed from `PUNKTFUNK_STEAM_REMAP`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemapConfig {
    pub paddles: PaddleFallback,
}

impl RemapConfig {
    pub fn from_env() -> RemapConfig {
        std::env::var("PUNKTFUNK_STEAM_REMAP")
            .map(|s| RemapConfig::parse(&s))
            .unwrap_or_default()
    }

    /// Unknown `paddles=` values → [`PaddleFallback::Drop`].
    pub fn parse(s: &str) -> RemapConfig {
        let mut cfg = RemapConfig::default();
        for kv in s.split([',', ';']) {
            let mut it = kv.splitn(2, '=');
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                if k.trim().eq_ignore_ascii_case("paddles") {
                    cfg.paddles = match v.trim().to_ascii_lowercase().as_str() {
                        "stickclicks" | "l3r3" | "sticks" => PaddleFallback::StickClicks,
                        "shoulders" | "lbrb" | "bumpers" => PaddleFallback::Shoulders,
                        _ => PaddleFallback::Drop,
                    };
                }
            }
        }
        cfg
    }
}

/// Wire PADDLE1/2/3/4 = R4/L4/R5/L5, not L then R.
pub fn fold_paddles(mut buttons: u32, policy: PaddleFallback) -> u32 {
    let left = buttons & (gs::BTN_PADDLE2 | gs::BTN_PADDLE4) != 0; // L4 | L5
    let right = buttons & (gs::BTN_PADDLE1 | gs::BTN_PADDLE3) != 0; // R4 | R5
    buttons &= !(gs::BTN_PADDLE1 | gs::BTN_PADDLE2 | gs::BTN_PADDLE3 | gs::BTN_PADDLE4);
    let (lbit, rbit) = match policy {
        PaddleFallback::Drop => return buttons,
        PaddleFallback::StickClicks => (gs::BTN_LS_CLICK, gs::BTN_RS_CLICK),
        PaddleFallback::Shoulders => (gs::BTN_LB, gs::BTN_RB),
    };
    if left {
        buttons |= lbit;
    }
    if right {
        buttons |= rbit;
    }
    buttons
}

// hid-steam STEAM_DECK_GYRO_RES_PER_DPS = 16, ACCEL_RES_PER_G = 16384. Wire is DualSense
// (`gs::MOTION_*`). DualSense / DS4 consume 1:1 (cal blobs declare wire units).
// Pin: `crates/host/pf-inject/tests/motion_contract.rs`.
const GYRO_NUM: i32 = 16;
const GYRO_DEN: i32 = gs::MOTION_GYRO_LSB_PER_DEG_S;
const ACCEL_NUM: i32 = 16384;
const ACCEL_DEN: i32 = gs::MOTION_ACCEL_LSB_PER_G;

fn scale(v: i16, num: i32, den: i32) -> i16 {
    ((v as i32 * num) / den).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// Wire DualSense (`gs::MOTION_*`) → a Steam pad's raw IMU (16 LSB/°·s, 16384 LSB/g).
/// The wire has Y up and Z toward the player. A Steam pad has Z up and Y away from the
/// player, so raw is `[x, −z, y]`: the inverse of what `hid-steam` and SDL read.
pub fn motion_wire_to_deck(gyro: [i16; 3], accel: [i16; 3]) -> ([i16; 3], [i16; 3]) {
    let raw = |[x, y, z]: [i16; 3], num, den| {
        [scale(x, num, den), scale(z, -num, den), scale(y, num, den)]
    };
    (
        raw(gyro, GYRO_NUM, GYRO_DEN),
        raw(accel, ACCEL_NUM, ACCEL_DEN),
    )
}

/// A Steam pad's orientation, which its firmware reports beside the raw IMU: the rotation from
/// the pad's axes to a world with Z up, as a unit quaternion `[w, x, y, z]`. Tilt follows
/// gravity. Heading has no reference, so it is the gyro's sum since the pad was made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Orientation {
    q: [f32; 4],
    /// When the last sample arrived; `None` before the first.
    at: Option<Instant>,
}

impl Orientation {
    /// Flat on a table, facing ahead.
    pub const LEVEL: Orientation = Orientation {
        q: [1.0, 0.0, 0.0, 0.0],
        at: None,
    };
    /// Share of the tilt error gravity removes per second. With 0.2 the samples of a physical
    /// Deck handled for 90 s give its own quaternion to 2 degrees.
    const TILT_PER_S: f32 = 0.2;
    /// A feed quiet for longer restarts: the tilt is read off gravity, the heading holds.
    const GAP: Duration = Duration::from_millis(100);

    /// Add one sample in a Deck's raw units and axes ([`motion_wire_to_deck`]).
    pub fn turn(&mut self, gyro: [i16; 3], accel: [i16; 3], now: Instant) {
        let dt = self
            .at
            .replace(now)
            .map(|at| now.saturating_duration_since(at))
            .filter(|dt| *dt <= Self::GAP)
            .map(|dt| dt.as_secs_f32());
        let half = gyro
            .map(|v| (f32::from(v) / GYRO_NUM as f32).to_radians() * dt.unwrap_or_default() / 2.0);
        let angle = norm(&half);
        let sinc = if angle > 0.0 {
            angle.sin() / angle
        } else {
            1.0
        };
        let [x, y, z] = half.map(|v| v * sinc);
        self.q = mul(self.q, [angle.cos(), x, y, z]);

        let g = norm(&accel.map(f32::from));
        if g > 0.0 {
            let up = accel.map(|v| f32::from(v) / g);
            let share = dt.map_or(1.0, |dt| dt * Self::TILT_PER_S);
            self.q = mul(self.q, arc(up, self.up(), share));
        }
        let n = norm(&self.q);
        self.q = self.q.map(|v| v / n);
    }

    /// World up in the pad's axes: what the accelerometer reads at rest, in g.
    fn up(&self) -> [f32; 3] {
        let [w, x, y, z] = self.q;
        [
            2.0 * (x * z - w * y),
            2.0 * (w * x + y * z),
            1.0 - 2.0 * (x * x + y * y),
        ]
    }

    /// The report's four words, little-endian, 32767 for 1.
    pub fn to_le_bytes(self) -> [u8; 8] {
        let mut r = [0; 8];
        for (to, v) in r.chunks_exact_mut(2).zip(self.q) {
            to.copy_from_slice(&((v * 32767.0).round() as i16).to_le_bytes());
        }
        r
    }
}

impl Default for Orientation {
    fn default() -> Orientation {
        Orientation::LEVEL
    }
}

fn norm(v: &[f32]) -> f32 {
    v.iter().map(|v| v * v).sum::<f32>().sqrt()
}

/// Hamilton product: `b` turns in `a`'s own axes.
fn mul([aw, ax, ay, az]: [f32; 4], [bw, bx, by, bz]: [f32; 4]) -> [f32; 4] {
    [
        aw * bw - ax * bx - ay * by - az * bz,
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
    ]
}

/// About `share` of the shortest turn that takes unit vector `a` to `b`, as a unit quaternion.
fn arc(a: [f32; 3], b: [f32; 3], share: f32) -> [f32; 4] {
    let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let mut turn = [
        1.0 + dot,
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    // Opposite vectors have no shortest turn: any axis square to `a` does.
    if turn[0] < 1e-4 {
        turn = if a[0].abs() < 0.9 {
            [0.0, 0.0, a[2], -a[1]]
        } else {
            [0.0, -a[2], 0.0, a[0]]
        };
    }
    let n = norm(&turn);
    let mut q = turn.map(|v| v / n * share);
    q[0] += 1.0 - share;
    let n = norm(&q);
    q.map(|v| v / n)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Degrees between where the pad's `axis` points and world direction `to`.
    fn off(o: &Orientation, axis: [f32; 3], to: [f32; 3]) -> f32 {
        let [w, x, y, z] = o.q;
        let v = mul(mul(o.q, [0.0, axis[0], axis[1], axis[2]]), [w, -x, -y, -z]);
        let dot = v[1] * to[0] + v[2] * to[1] + v[3] * to[2];
        dot.clamp(-1.0, 1.0).acos().to_degrees()
    }

    const X: [f32; 3] = [1.0, 0.0, 0.0];
    const Y: [f32; 3] = [0.0, 1.0, 0.0];
    const Z: [f32; 3] = [0.0, 0.0, 1.0];

    /// A quarter turn to the left on a table points the pad's Y at world −X, a further quarter
    /// turn about its own X stands it up, and then it holds.
    #[test]
    fn orientation_sums_the_gyro_in_the_pads_own_axes() {
        let mut o = Orientation::LEVEL;
        let mut now = Instant::now();
        let mut feed = |o: &mut Orientation, gyro, accel: &dyn Fn(f32) -> [i16; 3], n: u16| {
            for i in 1..=n {
                now += Duration::from_millis(4);
                o.turn(gyro, accel(f32::from(i) / f32::from(n)), now);
            }
        };
        let flat = |_| [0, 0, 16384];
        feed(&mut o, [0; 3], &flat, 1);
        assert_eq!(o.to_le_bytes(), [0xFF, 0x7F, 0, 0, 0, 0, 0, 0]);
        // 90 °/s for one second, at 16 LSB per °/s.
        feed(&mut o, [0, 0, 90 * 16], &flat, 250);
        assert!(off(&o, Y, [-1.0, 0.0, 0.0]) < 0.5, "{o:?}");
        assert!(off(&o, Z, Z) < 0.1, "{o:?}");
        let rising = |t: f32| {
            let a = (t * 90.0).to_radians();
            [0, (a.sin() * 16384.0) as i16, (a.cos() * 16384.0) as i16]
        };
        feed(&mut o, [90 * 16, 0, 0], &rising, 250);
        assert!(off(&o, Y, Z) < 0.5, "{o:?}");
        assert!(off(&o, X, Y) < 0.5, "{o:?}");
        let held = o;
        feed(&mut o, [0; 3], &|_| [0, 16384, 0], 250);
        assert!(off(&o, X, Y) < 0.5, "the heading holds: {held:?} {o:?}");
    }

    /// The first sample, and the first after a quiet feed, take the tilt from gravity whole,
    /// upside down included. Later ones close a fifth of the error a second.
    #[test]
    fn orientation_takes_its_tilt_from_gravity() {
        let t0 = Instant::now();
        for (accel, axis) in [
            ([0, 0, -16384], [0.0, 0.0, -1.0]),
            ([16384, 0, 0], X),
            ([0, 16384, 0], Y),
        ] {
            let mut o = Orientation::LEVEL;
            o.turn([0; 3], accel, t0);
            assert!(off(&o, axis, Z) < 0.1, "{accel:?}: {o:?}");
            o.turn([0; 3], accel.map(|v: i16| -v), t0 + Duration::from_secs(5));
            assert!(off(&o, axis.map(|v| -v), Z) < 0.1, "{accel:?} over: {o:?}");
        }
        let mut o = Orientation::LEVEL;
        o.turn([0; 3], [0, 0, 16384], t0);
        // 10 degrees about X, never seen by the gyro.
        let tipped = [0, 2845, 16135];
        for i in 1..=250 {
            o.turn([0; 3], tipped, t0 + Duration::from_millis(4 * i));
        }
        let left = off(&o, Z, Z);
        assert!((1.5..2.5).contains(&left), "{left} of 10 degrees closed");
        o.turn([0; 3], [0; 3], t0 + Duration::from_millis(1004));
        assert!(
            (off(&o, Z, Z) - left).abs() < 0.01,
            "free fall pulls nothing"
        );
    }

    #[test]
    fn parse_paddle_policy() {
        assert_eq!(RemapConfig::parse("").paddles, PaddleFallback::Drop);
        assert_eq!(
            RemapConfig::parse("paddles=stickclicks").paddles,
            PaddleFallback::StickClicks
        );
        assert_eq!(
            RemapConfig::parse("foo=bar; paddles = Shoulders").paddles,
            PaddleFallback::Shoulders
        );
        assert_eq!(
            RemapConfig::parse("paddles=nonsense").paddles,
            PaddleFallback::Drop
        );
    }

    #[test]
    fn fold_paddles_maps_and_clears() {
        let b = gs::BTN_A | gs::BTN_PADDLE1 | gs::BTN_PADDLE2 | gs::BTN_PADDLE3 | gs::BTN_PADDLE4;
        assert_eq!(fold_paddles(b, PaddleFallback::Drop), gs::BTN_A);
        assert_eq!(
            fold_paddles(b, PaddleFallback::StickClicks),
            gs::BTN_A | gs::BTN_LS_CLICK | gs::BTN_RS_CLICK
        );
        assert_eq!(
            fold_paddles(gs::BTN_PADDLE2, PaddleFallback::Shoulders),
            gs::BTN_LB
        );
    }

    #[test]
    fn motion_lands_in_deck_units_on_deck_axes() {
        // gyro × 16/20 = 0.8; accel × 16384/10000 = 1.6384. Wire y is raw z, wire z is raw −y.
        let (g, a) = motion_wire_to_deck([1000, -2000, 500], [10000, -5000, 2500]);
        assert_eq!(g, [800, -400, -1600]);
        assert_eq!(a, [16384, -4096, -8192]);
        // SDL's Deck driver and `hid-steam` read `[x, z, −y]`: the wire axes come back.
        assert_eq!([g[0], g[2], -g[1]], [800, -1600, 400]);
        // Saturates rather than wraps, the negated axis too.
        let (_, a) = motion_wire_to_deck([0; 3], [32767, i16::MIN, i16::MIN]);
        assert_eq!(a, [i16::MAX, i16::MAX, i16::MIN]);
    }
}
