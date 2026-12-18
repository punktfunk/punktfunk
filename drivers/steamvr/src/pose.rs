//! The head pose SteamVR gets: the pose plane's newest head, in OpenVR's terms.
//!
//! The plane and `DriverPose_t` share the tracking space and the units. Two things differ:
//! `DriverPose_t` wants the pose's time as `poseTimeOffset`, seconds from the `PoseUpdated` call
//! to the instant the pose describes: negative for a pose in the past, positive for one the client
//! predicted ahead, so SteamVR does not predict again over it. It also wants angular velocity
//! about the device's own axes. The plane carries it about the tracking axes, so it turns by the
//! inverse orientation. The header says only "axis-angle"; ALVR turns its controllers' velocity
//! the same way before SteamVR gets it (`offset_controller_motion`). Controllers and eyes stay
//! unread.

use crate::ffi::PfPose;
use pf_vr_proto::pose::{present, tracking, PoseSample};

/// A pose older than this is tracking lost, not a head held still.
pub const STALE_NS: u64 = 500_000_000;
/// The furthest ahead a pose may claim to be: the host's own bound on a client's prediction.
pub const LEAD_NS: i64 = 100_000_000;

/// OpenVR's `ETrackingResult`.
mod result {
    pub const UNINITIALIZED: i32 = 1;
    pub const RUNNING_OK: i32 = 200;
    pub const RUNNING_OUT_OF_RANGE: i32 = 201;
    pub const FALLBACK_ROTATION_ONLY: i32 = 300;
}

/// No headset: outside a session.
pub fn disconnected() -> PfPose {
    PfPose {
        rotation: [1.0, 0.0, 0.0, 0.0],
        result: result::UNINITIALIZED,
        ..PfPose::default()
    }
}

/// The headset during a session, from the plane's newest sample at `now_ns`.
pub fn head(sample: Option<&PoseSample>, now_ns: u64) -> PfPose {
    let lost = PfPose {
        connected: 1,
        result: result::RUNNING_OUT_OF_RANGE,
        ..disconnected()
    };
    let Some(s) = sample.filter(|s| s.present & present::HEAD != 0) else {
        return lost;
    };
    let h = &s.head;
    // Signed, and wide enough for any two stamps: a client's prediction puts `sample_ns` ahead.
    let ahead = (i128::from(s.sample_ns) - i128::from(now_ns)).min(i128::from(LEAD_NS));
    let result = match h.tracking {
        tracking::TRACKED => result::RUNNING_OK,
        tracking::ROTATION_ONLY => result::FALLBACK_ROTATION_ONLY,
        tracking::OUT_OF_RANGE => result::RUNNING_OUT_OF_RANGE,
        _ => return lost,
    };
    let q = h.orientation.map(f64::from);
    let norm = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    let finite = [&h.position[..], &h.linear_velocity, &h.angular_velocity]
        .concat()
        .iter()
        .all(|v| v.is_finite());
    if s.sample_ns == 0 || -ahead > i128::from(STALE_NS) || !(0.5..2.0).contains(&norm) || !finite {
        return lost;
    }
    let q = q.map(|v| v / norm);
    PfPose {
        position: h.position.map(f64::from),
        velocity: h.linear_velocity.map(f64::from),
        rotation: q,
        angular_velocity: to_local(q, h.angular_velocity.map(f64::from)),
        time_offset: ahead as f64 / 1e9,
        result,
        valid: 1,
        connected: 1,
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
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    // v + 2w(u × v) + 2u × (u × v)
    let t = cross(u, v).map(|c| 2.0 * c);
    let ut = cross(u, t);
    [0, 1, 2].map(|i| v[i] + w * t[i] + ut[i])
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_vr_proto::pose::BodyPose;

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
    }

    fn sample(sample_ns: u64, tracking: u32) -> PoseSample {
        let half = std::f32::consts::FRAC_PI_4;
        PoseSample {
            sample_ns,
            present: present::HEAD | present::LEFT,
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
        for (sample_ns, offset) in [
            (now - 20_000_000, -0.020),
            (now, 0.0),
            (now + 20_000_000, 0.020),
            (now + 300_000_000, 0.100),
            (1 << 63, 0.100),
            (u64::MAX, 0.100),
        ] {
            let p = head(Some(&sample(sample_ns, tracking::TRACKED)), now);
            assert_eq!(p.valid, 1);
            assert!(
                (p.time_offset - offset).abs() < 1e-9,
                "{sample_ns}: {}",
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
        let mut no_head = sample(now, tracking::TRACKED);
        no_head.present = present::LEFT;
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
}
