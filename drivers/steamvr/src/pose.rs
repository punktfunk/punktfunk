//! The poses SteamVR gets: the head and the controllers of the pose plane's newest sample, in
//! OpenVR's terms.
//!
//! The plane and `DriverPose_t` share the tracking space and the units. Two things differ:
//! `DriverPose_t` wants the pose's time as `poseTimeOffset`, seconds from the `PoseUpdated` call
//! to the pose's stamp: negative for a stamp in the past, positive for one ahead. SteamVR carries
//! the pose from that stamp to the moment it predicts for. It also wants angular velocity
//! about the device's own axes. The plane carries it about the tracking axes, so it turns by the
//! inverse orientation. Valve's driver docs name the driver's world space for it, but both
//! Monado's SteamVR driver (`ovrd_driver.cpp`) and ALVR (`offset_controller_motion`) turn it so.
//!
//! A controller differs in one thing more. The plane holds its OpenXR grip pose, the palm, and
//! SteamVR wants the raw pose its render model and its tip are measured from ([`raw_of`]).
//!
//! The plane holds a direction per eye, and SteamVR wants one point the player looks at ([`gaze`]).

use crate::ffi::PfPose;
#[cfg(test)]
pub use pf_vr_proto::pose::STALE_NS;
use pf_vr_proto::pose::{eye_valid, present, tracking, BodyPose, PoseSample};
pub use pf_vr_proto::pose::{newer, stale};
use std::ops::Range;

/// The furthest ahead a pose may claim to be: the host's own bound on a client's prediction.
pub const LEAD_NS: i64 = 100_000_000;

/// The oldest reading of the eyes SteamVR gets: the headset gives 120 a second, so twelve are
/// missing by then. Eyes move on too fast for an older one to say where they look now.
pub const GAZE_STALE_NS: u64 = 100_000_000;

/// Where the OpenXR grip pose lies in the raw pose of SteamVR's Quest 2 controller: metres, x for
/// the left hand and mirrored for the right, then a turn about x in degrees. Both numbers are
/// component `openxr_grip` of render models `oculus_quest2_controller_{left,right}`. Monado's
/// PlayStation VR2 Sense driver uses the same ones for the Sense (`T_steamvrroot_xrgrip`), and so
/// do this driver's own render models of it.
pub const GRIP_IN_RAW: ([f64; 3], f64) = ([0.007, -0.001_829_41, 0.101_948_2], 20.6);

/// OpenVR's `ETrackingResult`.
mod result {
    pub const UNINITIALIZED: i32 = 1;
    pub const RUNNING_OK: i32 = 200;
    pub const RUNNING_OUT_OF_RANGE: i32 = 201;
    pub const FALLBACK_ROTATION_ONLY: i32 = 300;
}

/// No device: outside a session, or a controller the client does not track.
pub fn disconnected() -> PfPose {
    PfPose {
        rotation: [1.0, 0.0, 0.0, 0.0],
        result: result::UNINITIALIZED,
        ..PfPose::default()
    }
}

/// A connected device with no pose to trust.
fn lost() -> PfPose {
    PfPose {
        connected: 1,
        result: result::RUNNING_OUT_OF_RANGE,
        ..disconnected()
    }
}

/// The headset during a session, from the plane's newest sample at `now_ns`.
pub fn head(sample: Option<&PoseSample>, now_ns: u64) -> PfPose {
    sample
        .filter(|s| s.present & present::HEAD != 0)
        .map_or_else(lost, |s| body(&s.head, s.pose_ns, now_ns))
}

/// Where the player looks at `now_ns`, for the headset's eye tracking component: the point 1 m
/// away in head space, and the reading's age as a negative offset in seconds. `None` with no
/// reading, an old one, or no eye to go by. An eye counts when it is open and its direction is
/// about one long. Two eyes give the middle of both directions, one eye gives its own. Valve's
/// header names no space for the point: that SteamVR reads it in head space is assumed.
pub fn gaze(sample: Option<&PoseSample>, now_ns: u64) -> Option<([f32; 3], f64)> {
    let eyes = &sample.filter(|s| s.present & present::EYES != 0)?.eyes;
    let age_ns = now_ns.saturating_sub(eyes.measured_ns);
    if eyes.measured_ns == 0 || age_ns > GAZE_STALE_NS {
        return None;
    }
    let has = |bit: u32| eyes.valid & bit != 0;
    let mut sum = [0.0; 3];
    for (i, eye) in eyes.eyes.iter().enumerate() {
        let closed = has(eye_valid::LEFT_OPENNESS << i) && eye.openness <= 0.0;
        if !has(eye_valid::LEFT_GAZE << i) || closed {
            continue;
        }
        if let Some(direction) = unit(eye.gaze.map(f64::from), 0.5..2.0) {
            sum = [0, 1, 2].map(|n| sum[n] + direction[n]);
        }
    }
    // Two eyes that point opposite ways have no middle: their sum is about 0 long, not 2.
    let target = unit(sum, 0.1..3.0)?;
    Some((target.map(|v| v as f32), -(age_ns as f64) / 1e9))
}

/// `v` made one long, when its length is within `lengths`. A broken number is within none.
fn unit(v: [f64; 3], lengths: Range<f64>) -> Option<[f64; 3]> {
    let length = v.iter().map(|c| c * c).sum::<f64>().sqrt();
    lengths.contains(&length).then(|| v.map(|c| c / length))
}

/// A connected controller of the hand `left` names, its grip pose `grip` from `pose_ns`. One
/// whose hand has no pose has an empty `grip`, which reads as lost.
pub fn controller(grip: &BodyPose, left: bool, pose_ns: u64, now_ns: u64) -> PfPose {
    let grip = body(grip, pose_ns, now_ns);
    if grip.valid == 0 {
        return grip;
    }
    raw_of(&grip, left)
}

/// A connected device's pose as the plane holds it: lost when it is stale, broken or untracked.
/// With the orientation alone tracked the pose stays valid and carries its own result.
fn body(b: &BodyPose, pose_ns: u64, now_ns: u64) -> PfPose {
    // Signed, and wide enough for any two stamps: a client's prediction puts `pose_ns` ahead.
    let ahead = (i128::from(pose_ns) - i128::from(now_ns)).min(i128::from(LEAD_NS));
    let result = match b.tracking {
        tracking::TRACKED => result::RUNNING_OK,
        tracking::ROTATION_ONLY => result::FALLBACK_ROTATION_ONLY,
        tracking::OUT_OF_RANGE => result::RUNNING_OUT_OF_RANGE,
        _ => return lost(),
    };
    let q = b.orientation.map(f64::from);
    let norm = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    let finite = [&b.position[..], &b.linear_velocity, &b.angular_velocity]
        .concat()
        .iter()
        .all(|v| v.is_finite());
    if stale(pose_ns, now_ns) || !(0.5..2.0).contains(&norm) || !finite {
        return lost();
    }
    let q = q.map(|v| v / norm);
    PfPose {
        position: b.position.map(f64::from),
        velocity: b.linear_velocity.map(f64::from),
        rotation: q,
        angular_velocity: to_local(q, b.angular_velocity.map(f64::from)),
        time_offset: ahead as f64 / 1e9,
        result,
        valid: 1,
        connected: 1,
    }
}

/// The raw pose of the controller whose grip pose is `grip`, by [`GRIP_IN_RAW`]. The raw origin
/// lies about 10 cm ahead of the palm, so a turning wrist moves it: its velocity gains the
/// turn's share.
fn raw_of(grip: &PfPose, left: bool) -> PfPose {
    let ([x, y, z], degrees) = GRIP_IN_RAW;
    let (sin, cos) = (degrees.to_radians() / 2.0).sin_cos();
    // The grip's axes in the raw pose's, and back.
    let (turn, back) = ([cos, sin, 0.0, 0.0], [cos, -sin, 0.0, 0.0]);
    let origin = [if left { x } else { -x }, y, z];
    // The raw origin as the grip pose sees it.
    let arm = rotate(back, origin.map(|v| -v));
    let add = |a: [f64; 3], b: [f64; 3]| [0, 1, 2].map(|i| a[i] + b[i]);
    let swing = cross(grip.angular_velocity, arm);
    PfPose {
        position: add(grip.position, rotate(grip.rotation, arm)),
        velocity: add(grip.velocity, rotate(grip.rotation, swing)),
        rotation: mul(grip.rotation, back),
        angular_velocity: rotate(turn, grip.angular_velocity),
        ..*grip
    }
}

/// `v` about the tracking axes, turned into the axes of a device at unit orientation `q`
/// (`w, x, y, z`): the conjugate of `q` applied to `v`.
pub fn to_local(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    rotate([q[0], -q[1], -q[2], -q[3]], v)
}

/// `v` turned by unit quaternion `q`.
fn rotate(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let (w, u) = (q[0], [q[1], q[2], q[3]]);
    // v + 2w(u × v) + 2u × (u × v)
    let t = cross(u, v).map(|c| 2.0 * c);
    let ut = cross(u, t);
    [0, 1, 2].map(|i| v[i] + w * t[i] + ut[i])
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The turn `b`, then `a`.
fn mul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let (u, v) = ([a[1], a[2], a[3]], [b[1], b[2], b[3]]);
    let c = cross(u, v);
    let w = a[0] * b[0] - u[0] * v[0] - u[1] * v[1] - u[2] * v[2];
    let [x, y, z] = [0, 1, 2].map(|i| a[0] * v[i] + b[0] * u[i] + c[i]);
    [w, x, y, z]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use pf_vr_proto::pose::{BodyPose, Eye, Eyes};

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
    }

    fn sample(pose_ns: u64, tracking: u32) -> PoseSample {
        let half = std::f32::consts::FRAC_PI_4;
        PoseSample {
            pose_ns,
            present: present::HEAD | present::LEFT_HAND,
            head: BodyPose {
                position: [0.1, 1.6, -0.2],
                // 90° about +y: a head turned left.
                orientation: [half.cos(), 0.0, half.sin(), 0.0],
                linear_velocity: [0.5, 0.0, 0.0],
                angular_velocity: [1.0, 0.0, 0.0],
                tracking,
            },
            ..PoseSample::default()
        }
    }

    /// A head turned left by 90°: the tracking +x axis is its own +z (backwards) axis.
    #[test]
    fn angular_velocity_turns_into_the_device_axes() {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        assert!(close(
            to_local([s, 0.0, s, 0.0], [1.0, 0.0, 0.0]),
            [0.0, 0.0, 1.0]
        ));
        assert!(close(
            to_local([s, 0.0, s, 0.0], [0.0, 2.0, 0.0]),
            [0.0, 2.0, 0.0]
        ));
        assert!(close(
            to_local([1.0, 0.0, 0.0, 0.0], [1.0, 2.0, 3.0]),
            [1.0, 2.0, 3.0]
        ));
    }

    #[test]
    fn a_fresh_pose_carries_its_age_and_velocities() {
        let p = head(
            Some(&sample(1_000_000_000, tracking::TRACKED)),
            1_020_000_000,
        );
        assert_eq!((p.valid, p.connected, p.result), (1, 1, result::RUNNING_OK));
        assert!((p.time_offset + 0.020).abs() < 1e-9);
        assert!(close(
            p.position,
            [0.1, 1.6, -0.2].map(|v: f32| f64::from(v))
        ));
        assert!(close(p.velocity, [0.5, 0.0, 0.0]));
        assert!(close(p.angular_velocity, [0.0, 0.0, 1.0]));
    }

    /// The offset keeps its sign: a pose 20 ms old, one for now, one predicted 20 ms ahead. A
    /// lead past [`LEAD_NS`] counts as [`LEAD_NS`], however far the stamp is.
    #[test]
    fn the_time_offset_runs_from_the_call_to_the_pose() {
        let now = 2_000_000_000;
        for (pose_ns, offset) in [
            (now - 20_000_000, -0.020),
            (now, 0.0),
            (now + 20_000_000, 0.020),
            (now + 300_000_000, 0.100),
            (1 << 63, 0.100),
            (u64::MAX, 0.100),
        ] {
            let p = head(Some(&sample(pose_ns, tracking::TRACKED)), now);
            assert_eq!(p.valid, 1);
            assert!(
                (p.time_offset - offset).abs() < 1e-9,
                "{pose_ns}: {}",
                p.time_offset
            );
        }
    }

    #[test]
    fn a_missing_lost_stale_or_broken_pose_is_tracking_lost() {
        let now = 2_000_000_000;
        let lost = |p: PfPose| p.valid == 0 && p.connected == 1;
        assert!(lost(head(None, now)));
        assert!(lost(head(Some(&sample(now, tracking::LOST)), now)));
        assert!(lost(head(
            Some(&sample(now - STALE_NS - 1, tracking::TRACKED)),
            now
        )));
        assert!(!lost(head(
            Some(&sample(now - STALE_NS, tracking::TRACKED)),
            now
        )));
        assert!(
            lost(head(Some(&sample(0, tracking::TRACKED)), 1)),
            "never stamped"
        );
        let mut no_head = sample(now, tracking::TRACKED);
        no_head.present = present::LEFT_HAND;
        assert!(lost(head(Some(&no_head), now)));
        let mut zero = sample(now, tracking::TRACKED);
        zero.head.orientation = [0.0; 4];
        assert!(lost(head(Some(&zero), now)));
        for bad in [
            |b: &mut BodyPose| b.position[1] = f32::NAN,
            |b: &mut BodyPose| b.orientation[0] = f32::INFINITY,
            |b: &mut BodyPose| b.linear_velocity[2] = f32::NAN,
            |b: &mut BodyPose| b.angular_velocity[0] = f32::NEG_INFINITY,
        ] {
            let mut s = sample(now, tracking::TRACKED);
            bad(&mut s.head);
            assert!(lost(head(Some(&s), now)));
        }
        assert_eq!(disconnected().connected, 0);
    }

    /// The turn by `degrees` about x, as a render model's `rotate_xyz` writes it.
    fn about_x(degrees: f64) -> [f64; 4] {
        let (sin, cos) = (degrees.to_radians() / 2.0).sin_cos();
        [cos, sin, 0.0, 0.0]
    }

    /// Where a point in the frame at `origin` and `turn`, itself measured from `p`, lies in the
    /// tracking space.
    fn out(p: &PfPose, origin: [f64; 3], turn: [f64; 4], point: [f64; 3]) -> [f64; 3] {
        let in_raw = rotate(turn, point);
        let turned = rotate(p.rotation, [0, 1, 2].map(|i| origin[i] + in_raw[i]));
        [0, 1, 2].map(|i| p.position[i] + turned[i])
    }

    fn grip(position: [f64; 3], orientation: [f64; 4], tracking: u32) -> BodyPose {
        BodyPose {
            position: position.map(|v| v as f32),
            orientation: orientation.map(|v| v as f32),
            tracking,
            ..BodyPose::default()
        }
    }

    const NOW: u64 = 2_000_000_000;

    /// SteamVR measures the palm, the ray and the model from the raw pose. A Sense points 60°
    /// below its grip's −z, so one that points level has that axis 60° up: SteamVR's ray then
    /// starts near the hand and runs level, straight ahead. The ray is component `openxr_aim` of
    /// the same models.
    #[test]
    fn what_lies_ahead_of_the_controller_lies_ahead_in_steamvr() {
        let palm = [0.3, 1.1, -0.4];
        for (left, side) in [(true, 1.0), (false, -1.0)] {
            let body = grip(palm, about_x(60.0), tracking::TRACKED);
            let p = controller(&body, left, NOW, NOW);
            assert_eq!((p.valid, p.connected, p.result), (1, 1, result::RUNNING_OK));
            let (aim, level) = ([side * 0.007, -0.038_947_66, 0.009_496_94], about_x(-39.4));
            let from = out(&p, aim, level, [0.0; 3]);
            let to = out(&p, aim, level, [0.0, 0.0, -1.0]);
            assert!(close([0, 1, 2].map(|i| to[i] - from[i]), [0.0, 0.0, -1.0]));
            let reach = [0, 1, 2].map(|i| from[i] - palm[i]);
            assert!(reach[0].abs() < 1e-6, "the ray starts above the palm");
            assert!((-0.12..-0.05).contains(&reach[2]), "ahead: {reach:?}");
            assert!(reach[1].abs() < 0.12, "{reach:?}");
        }
    }

    /// SteamVR's own step from raw to grip, with the render model's numbers, gives back the pose
    /// the client sent, in any orientation and for either hand.
    #[test]
    fn steamvr_finds_the_grip_where_the_client_had_it() {
        let palm = [-0.2, 0.9, 0.7];
        let third = std::f64::consts::FRAC_1_SQRT_2 * 0.5;
        for turned in [
            [1.0, 0.0, 0.0, 0.0],
            [
                std::f64::consts::FRAC_1_SQRT_2,
                0.0,
                0.0,
                std::f64::consts::FRAC_1_SQRT_2,
            ],
            [0.5, third, 0.5, -(0.5 - third * third).sqrt()],
        ] {
            for (left, x) in [(true, 0.007), (false, -0.007)] {
                let body = grip(palm, turned, tracking::TRACKED);
                let p = controller(&body, left, NOW, NOW);
                let (origin, turn) = ([x, -0.001_829_41, 0.101_948_2], about_x(20.6));
                assert!(close(out(&p, origin, turn, [0.0; 3]), palm));
                for axis in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
                    let want = rotate(turned, axis);
                    let got = out(&p, origin, turn, axis);
                    assert!(close([0, 1, 2].map(|i| got[i] - palm[i]), want));
                }
            }
        }
    }

    /// The velocities are those of the raw pose: what it does in a millisecond of a turning,
    /// moving palm, measured between two poses.
    #[test]
    fn a_turning_wrist_moves_the_raw_pose() {
        let (dt, rate) = (1e-3, 4.0);
        let start = about_x(35.0);
        let pose = |t: f64| {
            // A turn about the tracking space's +y at `rate`, while the palm moves along +x.
            let half = rate * t / 2.0;
            PfPose {
                position: [0.1 + 0.5 * t, 1.0, -0.3],
                velocity: [0.5, 0.0, 0.0],
                rotation: mul([half.cos(), 0.0, half.sin(), 0.0], start),
                angular_velocity: to_local(start, [0.0, rate, 0.0]),
                valid: 1,
                ..PfPose::default()
            }
        };
        let (before, at, after) = (pose(-dt), pose(0.0), pose(dt));
        for left in [true, false] {
            let [a, b, c] = [before, at, after].map(|p| raw_of(&p, left));
            let moved = [0, 1, 2].map(|i| (c.position[i] - a.position[i]) / (2.0 * dt));
            let off = [0, 1, 2].map(|i| (b.velocity[i] - moved[i]).abs());
            assert!(off.iter().all(|v| *v < 1e-4), "{:?} {moved:?}", b.velocity);
            assert!((b.velocity[0] - 0.5).abs() > 0.1, "the turn's share shows");
            // About the raw pose's own axes: turned back out, it is the turn itself.
            assert!(close(
                rotate(b.rotation, b.angular_velocity),
                [0.0, rate, 0.0]
            ));
        }
    }

    /// The client gives a turn about the tracking axes, SteamVR wants it about the raw pose's own.
    /// Tilted up by 35°, the grip carries a raw pose tilted by 35° − 20.6°: a turn about the
    /// tracking space's upright is mostly about the raw pose's +y, and a little about its −z.
    #[test]
    fn a_tilted_controller_turns_about_its_own_axes() {
        let mut body = grip([0.0; 3], about_x(35.0), tracking::TRACKED);
        body.angular_velocity = [0.0, 2.0, 0.0];
        let (sin, cos) = 14.4_f64.to_radians().sin_cos();
        let p = controller(&body, true, NOW, NOW);
        assert!(close(p.angular_velocity, [0.0, 2.0 * cos, -2.0 * sin]));
        // A turn about the axis the tilt is about is the same in every one of these frames.
        body.angular_velocity = [3.0, 0.0, 0.0];
        let p = controller(&body, true, NOW, NOW);
        assert!(close(p.angular_velocity, [3.0, 0.0, 0.0]));
    }

    /// A controller the cameras cannot see keeps its orientation, marked as such; one that is
    /// lost, stale or broken has no pose and stays connected.
    #[test]
    fn a_rotation_only_controller_says_so() {
        let palm = [0.3, 1.1, -0.4];
        let body = grip(palm, about_x(0.0), tracking::ROTATION_ONLY);
        let p = controller(&body, true, NOW, NOW);
        assert_eq!(p.result, result::FALLBACK_ROTATION_ONLY);
        assert_eq!((p.valid, p.connected), (1, 1));
        let late = controller(&body, true, NOW - STALE_NS - 1, NOW);
        let unseen = grip(palm, about_x(0.0), tracking::LOST);
        for gone in [late, controller(&unseen, true, NOW, NOW)] {
            assert_eq!((gone.valid, gone.connected), (0, 1));
            assert_eq!(gone.position, [0.0; 3]);
        }
    }

    const BOTH: u32 = eye_valid::LEFT_GAZE | eye_valid::RIGHT_GAZE;

    /// A made direction, in degrees right and up.
    fn toward(right: f32, up: f32) -> [f32; 3] {
        let ((sin_r, cos_r), (sin_u, cos_u)) =
            (right.to_radians().sin_cos(), up.to_radians().sin_cos());
        [sin_r * cos_u, sin_u, -cos_r * cos_u]
    }

    /// Both eyes open and read at `measured_ns`, looking along `left` and `right`.
    pub(crate) fn looking(left: [f32; 3], right: [f32; 3], measured_ns: u64) -> PoseSample {
        let eye = |gaze| Eye {
            gaze,
            openness: 1.0,
        };
        PoseSample {
            present: present::EYES,
            eyes: Eyes {
                eyes: [eye(left), eye(right)],
                valid: 0b1111,
                measured_ns,
                ..Eyes::default()
            },
            ..PoseSample::default()
        }
    }

    fn same(point: [f32; 3], direction: [f32; 3]) -> bool {
        close(point.map(f64::from), direction.map(f64::from))
    }

    /// Each eye counts the same, however long its direction is, and the middle is one long.
    #[test]
    fn two_eyes_become_the_middle() {
        let longer = toward(14.0, 0.0).map(|v| v * 1.5);
        let (point, _) = gaze(Some(&looking(toward(6.0, 0.0), longer, NOW)), NOW).unwrap();
        assert!(same(point, toward(10.0, 0.0)), "{point:?}");
        let (point, _) =
            gaze(Some(&looking([0.0, 0.0, -1.0], [0.0, 0.0, -1.0], NOW)), NOW).unwrap();
        assert!(same(point, [0.0, 0.0, -1.0]), "{point:?}");
    }

    /// An eye that is closed, without a reading or broken leaves the other one's direction. One
    /// whose openness nobody measured counts as open.
    #[test]
    fn one_eye_is_enough() {
        let (left, right) = (toward(12.0, 5.0), toward(8.0, -5.0));
        let both = looking(left, right, NOW);
        let only = |change: &dyn Fn(&mut Eyes)| {
            let mut s = both;
            change(&mut s.eyes);
            gaze(Some(&s), NOW).expect("a gaze").0
        };
        assert!(same(only(&|e| e.eyes[1].openness = 0.0), left));
        assert!(same(only(&|e| e.eyes[0].openness = 0.0), right));
        assert!(same(only(&|e| e.valid = eye_valid::LEFT_GAZE), left));
        assert!(same(only(&|e| e.valid = eye_valid::RIGHT_GAZE), right));
        for bad in [[f32::NAN, 0.0, -1.0], [0.0, f32::INFINITY, -1.0], [0.0; 3]] {
            assert!(same(only(&|e| e.eyes[0].gaze = bad), right), "{bad:?}");
        }
        let unmeasured = |e: &mut Eyes| (e.valid, e.eyes[0].openness) = (BOTH, 0.0);
        let point = only(&unmeasured);
        assert!(!same(point, right), "the left eye counts too");
    }

    #[test]
    fn closed_or_missing_eyes_are_not_active() {
        let ahead = [0.0, 0.0, -1.0];
        let open = looking(ahead, ahead, NOW);
        assert!(gaze(Some(&open), NOW).is_some());
        assert_eq!(gaze(None, NOW), None);
        for change in [
            |s: &mut PoseSample| s.present = 0,
            |s: &mut PoseSample| s.eyes.valid = 0,
            |s: &mut PoseSample| s.eyes.eyes.iter_mut().for_each(|e| e.openness = 0.0),
        ] {
            let mut s = open;
            change(&mut s);
            assert_eq!(gaze(Some(&s), NOW), None);
        }
    }

    #[test]
    fn gaze_older_than_100_ms_is_not_active() {
        let ahead = [0.0, 0.0, -1.0];
        let read = |measured_ns| gaze(Some(&looking(ahead, ahead, measured_ns)), NOW);
        assert!(read(NOW - 100_000_000).is_some());
        assert_eq!(read(NOW - 100_000_001), None);
        assert_eq!(read(NOW - 1_000_000_000), None, "the host's oldest stamp");
        let early = gaze(Some(&looking(ahead, ahead, 0)), 1);
        assert_eq!(early, None, "never measured");
    }

    /// The offset is never positive: nobody predicts an eye.
    #[test]
    fn gazes_time_lies_behind_now() {
        let ahead = [0.0, 0.0, -1.0];
        for (measured_ns, offset) in [
            (NOW - 30_000_000, -0.030),
            (NOW, 0.0),
            (NOW + 5_000_000, 0.0),
        ] {
            let (_, got) = gaze(Some(&looking(ahead, ahead, measured_ns)), NOW).unwrap();
            assert!((got - offset).abs() < 1e-9, "{got}");
        }
    }

    #[test]
    fn opposite_or_broken_directions_are_not_active() {
        let (left, right) = ([-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        assert_eq!(gaze(Some(&looking(left, right, NOW)), NOW), None);
        for bad in [
            [f32::NAN; 3],
            [f32::INFINITY; 3],
            [0.0; 3],
            [0.2; 3],
            [2.0; 3],
        ] {
            assert_eq!(gaze(Some(&looking(bad, bad, NOW)), NOW), None, "{bad:?}");
        }
    }
}
