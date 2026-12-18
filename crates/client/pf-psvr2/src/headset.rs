//! [`Headset`]: the head tracker behind a lock the presenter never waits on.

use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};

use thiserror::Error;

use crate::math::{Quat, Vec3};
use crate::psvr2::protocol::{
    ImuRecord, ParseError, SlamRecord, StatusReport, IMU_RECORD_SIZE, STATUS_HEADER_SIZE,
};
use crate::tracking::{HeadTracker, TrackedHeadPose, TrackerConfig};

/// A pose report this much older than the newest motion sample is a leftover from before the
/// stream was opened: the endpoint keeps poses that nobody read.
const STALE_US: u32 = 500_000;

/// Why a report was not taken. The tracker is unchanged by a refused report.
#[derive(Debug, Error, PartialEq)]
pub enum Refused {
    #[error(transparent)]
    Parse(#[from] ParseError),
    #[error("report not newer than the last one taken")]
    OutOfOrder,
    #[error("pose report over 500 ms older than the motion stream")]
    Stale,
    #[error("motion report ends inside a sample")]
    Truncated,
    #[error("pose report holds no unit quaternion and finite position")]
    BadPose,
}

/// The head at one moment, in OpenVR's tracking space: metres, right-handed, +x right, +y up,
/// -z forward. The origin is where the headset's own tracker put it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PredictedPose {
    /// The centre between the eyes.
    pub position: Vec3,
    /// Unit quaternion with components (w, x, y, z), turning head axes into tracking axes.
    pub orientation: Quat,
    /// m/s, tracking axes. Zero unless `linear_velocity_known`.
    pub linear_velocity: Vec3,
    /// rad/s as an axis times its rate, tracking axes. Zero unless `angular_velocity_known`.
    pub angular_velocity: Vec3,
    pub linear_velocity_known: bool,
    pub angular_velocity_known: bool,
    /// False until motion samples arrive: the pose is then the last pose report, not carried on.
    pub predicted: bool,
    /// How far the asked moment lies past the pose report the answer starts from.
    pub pose_age_ns: i64,
    /// Changes when the tracker jumps (a gap, a large correction): a picture drawn for another
    /// generation must not be turned to this one.
    pub tracking_generation: u64,
}

impl From<TrackedHeadPose> for PredictedPose {
    fn from(t: TrackedHeadPose) -> Self {
        let m = t.motion;
        let linear = m.motion_flags & 1 != 0;
        let angular = m.motion_flags & 2 != 0;
        PredictedPose {
            position: m.pose.position,
            orientation: m.pose.orientation,
            linear_velocity: if linear { m.linear_velocity } else { [0.0; 3] },
            // The tracker gives the gyro in head axes.
            angular_velocity: if angular {
                m.pose.orientation.rotate(m.angular_velocity)
            } else {
                [0.0; 3]
            },
            linear_velocity_known: linear,
            angular_velocity_known: angular,
            predicted: m.predicted,
            pose_age_ns: m.slam_age_ns,
            tracking_generation: t.tracking_generation,
        }
    }
}

impl PredictedPose {
    /// This pose carried `dt_ns` further along its own velocities.
    fn carried(self, dt_ns: i64) -> PredictedPose {
        let dt = dt_ns as f32 * 1e-9;
        let turn = Quat::from_rotation_vector(self.angular_velocity.map(|w| w * dt));
        PredictedPose {
            position: [0, 1, 2].map(|i| self.position[i] + self.linear_velocity[i] * dt),
            orientation: (turn * self.orientation).normalized(),
            pose_age_ns: self.pose_age_ns + dt_ns,
            ..self
        }
    }
}

struct State {
    tracker: HeadTracker,
    last_pose_vts: Option<u32>,
    /// Sample time of the newest motion sample taken, on the headset's microsecond clock.
    last_motion_us: Option<u32>,
}

/// One headset. Feed it from the USB threads, ask it from the presenter's.
///
/// Feeds take a lock for a few microseconds and may allocate (the status report's samples).
/// [`Headset::pose_at`] never waits for a feed and never allocates: when a feed holds the lock it
/// carries its own previous answer forward along that answer's velocities. Two threads asking at
/// once wait for each other.
pub struct Headset {
    state: Mutex<State>,
    served: Mutex<Option<(i64, PredictedPose)>>,
}

impl Default for Headset {
    fn default() -> Self {
        Headset::new()
    }
}

impl Headset {
    pub fn new() -> Headset {
        Headset {
            state: Mutex::new(State {
                tracker: HeadTracker::new(TrackerConfig::default()),
                last_pose_vts: None,
                last_motion_us: None,
            }),
            served: Mutex::new(None),
        }
    }

    /// Takes one pose report (512 bytes) that arrived at `arrival_ns`.
    pub fn feed_pose(&self, report: &[u8], arrival_ns: i64) -> Result<(), Refused> {
        let record = SlamRecord::parse(report)?;
        let q = record.orientation;
        if !((q.dot(q) - 1.0).abs() < 0.01 && record.position.iter().all(|p| p.is_finite())) {
            return Err(Refused::BadPose);
        }
        let mut s = lock(&self.state);
        if s.last_pose_vts
            .is_some_and(|last| !after(record.vts_us, last))
        {
            return Err(Refused::OutOfOrder);
        }
        if s.last_motion_us
            .is_some_and(|m| after(m, record.vts_us.wrapping_add(STALE_US)))
        {
            return Err(Refused::Stale);
        }
        s.last_pose_vts = Some(record.vts_us);
        s.tracker.ingest_slam(&record, arrival_ns);
        Ok(())
    }

    /// Takes one motion report that arrived at `arrival_ns` and returns what it says: the
    /// headset's status (worn, IPD dial, function button, display link) and its samples.
    pub fn feed_motion(&self, report: &[u8], arrival_ns: i64) -> Result<StatusReport, Refused> {
        let status = StatusReport::parse(report)?;
        if (report.len() - STATUS_HEADER_SIZE) % IMU_RECORD_SIZE != 0 {
            return Err(Refused::Truncated);
        }
        let mut s = lock(&self.state);
        let mut newest = s.last_motion_us;
        for t in status.imu.iter().map(sample_us) {
            if newest.is_some_and(|n| !after(t, n)) {
                return Err(Refused::OutOfOrder);
            }
            newest = Some(t);
        }
        s.last_motion_us = newest;
        s.tracker.ingest_status(&status, arrival_ns);
        Ok(status)
    }

    /// The head predicted for `at_ns`, on the clock the feeds' arrival times use. `None` before
    /// the first pose report or 500 ms after the last one.
    pub fn pose_at(&self, at_ns: i64) -> Option<PredictedPose> {
        let mut served = lock(&self.served);
        let pose = match self.state.try_lock() {
            Ok(s) => s.tracker.predict_tracked(at_ns),
            Err(TryLockError::Poisoned(e)) => e.into_inner().tracker.predict_tracked(at_ns),
            Err(TryLockError::WouldBlock) => {
                return served.map(|(t, p)| p.carried(at_ns - t));
            }
        }
        .map(PredictedPose::from);
        *served = pose.map(|p| (at_ns, p));
        pose
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `a` lies after `b` on a wrapping 32-bit microsecond clock.
fn after(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

/// When a motion sample was taken: a record without bit 0 of `status` is 500 µs past its label.
fn sample_us(r: &ImuRecord) -> u32 {
    r.vts_us
        .wrapping_add(if r.status & 1 == 0 { 500 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contended_answer_carries_the_last_one_on() {
        let p = PredictedPose {
            position: [0.0, 1.6, 0.0],
            orientation: Quat::IDENTITY,
            linear_velocity: [0.5, 0.0, 0.0],
            angular_velocity: [0.0, 1.0, 0.0],
            linear_velocity_known: true,
            angular_velocity_known: true,
            predicted: true,
            pose_age_ns: 0,
            tracking_generation: 1,
        };
        let headset = Headset::new();
        *lock(&headset.served) = Some((0, p));
        let _feeding = lock(&headset.state);
        let q = headset.pose_at(10_000_000).unwrap();
        assert!((q.position[0] - 0.005).abs() < 1e-6);
        assert!((q.orientation.yaw() - 0.01).abs() < 1e-5);
        assert_eq!(q.pose_age_ns, 10_000_000);
    }

    #[test]
    fn sample_times_wrap() {
        assert!(after(5, u32::MAX - 5));
        assert!(!after(u32::MAX - 5, 5));
        assert!(!after(7, 7));
    }
}
