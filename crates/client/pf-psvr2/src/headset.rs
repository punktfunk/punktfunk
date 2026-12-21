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

/// How far a report's headset time may run ahead of its arrival time, or behind the last report's.
/// Arrival jitter measures under 30 ms; a second leaves room for a stalled reader.
const STEP_SLACK_US: i64 = 1_000_000;

/// Reports in a row out of step with the clock that mean a new clock, not a corrupt report:
/// 6 ms of motion, 50 ms of pose.
const RESYNC_AFTER: u32 = 3;

/// A carried answer follows its velocities this far, about three frames at 60 Hz.
const MAX_CARRY_NS: i64 = 50_000_000;

/// The tracker's own limit (`TrackerConfig::stale_after_ns`): no answer past it.
const STALE_NS: i64 = 500_000_000;

/// A room-scale tracker never puts the head this far from its origin.
const MAX_POSITION_M: f32 = 100.0;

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
    #[error("pose report holds no unit quaternion or a position past 100 m")]
    BadPose,
    #[error("report time out of step with its arrival time")]
    OutOfStep,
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

/// A report's time on the headset's microsecond clock and the moment it arrived.
#[derive(Debug, Clone, Copy)]
struct Stamp {
    vts_us: u32,
    arrival_ns: i64,
}

#[derive(Debug, Default)]
struct Stream {
    /// The newest report taken. For motion, its newest sample.
    last: Option<Stamp>,
    /// Reports refused in a row as out of step with `last`.
    out_of_step: u32,
}

enum Step {
    Next,
    Behind,
    Jumped,
    Resync,
}

impl Stream {
    /// How `next` follows the last report taken.
    fn step(&mut self, next: Stamp) -> Step {
        let Some(last) = self.last else {
            return Step::Next;
        };
        if let Some(later) = follows(last, next) {
            self.out_of_step = 0;
            return if later { Step::Next } else { Step::Behind };
        }
        self.out_of_step += 1;
        if self.out_of_step < RESYNC_AFTER {
            Step::Jumped
        } else {
            Step::Resync
        }
    }
}

struct State {
    tracker: HeadTracker,
    pose: Stream,
    motion: Stream,
    /// The newest pose reports taken, as sent, for the hand tracker: headset time, head pose.
    #[cfg(feature = "hands")]
    poses: std::collections::VecDeque<(u32, crate::math::Pose)>,
    /// The newest motion sample's label, as sent, and its arrival.
    #[cfg(feature = "hands")]
    newest_sample: Option<(u32, i64)>,
}

/// Pose reports kept for the hand tracker: a quarter of a second.
#[cfg(feature = "hands")]
const KEPT_POSES: usize = 16;

/// What the hand tracker reads of the headset: the newest pose reports, oldest first, and the
/// newest motion sample's headset time with its arrival.
#[cfg(feature = "hands")]
pub(crate) struct HeadView {
    pub poses: Vec<(u32, crate::math::Pose)>,
    pub motion: Option<(u32, i64)>,
}

impl State {
    fn new() -> State {
        State {
            tracker: HeadTracker::new(TrackerConfig::default()),
            pose: Stream::default(),
            motion: Stream::default(),
            #[cfg(feature = "hands")]
            poses: std::collections::VecDeque::with_capacity(KEPT_POSES),
            #[cfg(feature = "hands")]
            newest_sample: None,
        }
    }
}

/// One headset. Feed it from the USB threads, and ask [`Headset::pose_at`] from one real-time
/// thread: the presenter's. The pose sender takes the head's pose from the presenter, and
/// [`Controllers`](crate::Controllers) asks by a call of its own, from any other thread.
///
/// Feeds take a lock for a few microseconds and may allocate (the status report's samples).
/// [`Headset::pose_at`] never waits for that lock and never allocates.
///
/// A report whose headset time is out of step with its arrival time is refused as
/// [`Refused::OutOfStep`] and changes nothing. Three in a row from one stream mean the headset's
/// clock restarted: they start a new tracker, with a new `tracking_generation`.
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
            state: Mutex::new(State::new()),
            served: Mutex::new(None),
        }
    }

    /// Takes one pose report (512 bytes) that arrived at `arrival_ns`.
    pub fn feed_pose(&self, report: &[u8], arrival_ns: i64) -> Result<(), Refused> {
        let record = SlamRecord::parse(report)?;
        let q = record.orientation;
        // `<=` is false for NaN, so this also refuses a position that is not finite.
        if !((q.dot(q) - 1.0).abs() < 0.01
            && record.position.iter().all(|p| p.abs() <= MAX_POSITION_M))
        {
            return Err(Refused::BadPose);
        }
        let stamp = Stamp {
            vts_us: record.vts_us,
            arrival_ns,
        };
        let mut guard = lock(&self.state);
        let s = &mut *guard;
        match s.pose.step(stamp) {
            Step::Behind => return Err(Refused::OutOfOrder),
            Step::Jumped => return Err(Refused::OutOfStep),
            Step::Resync => *s = State::new(),
            Step::Next => {}
        }
        if let Some(m) = s.motion.last {
            if after(m.vts_us, record.vts_us.wrapping_add(STALE_US)) {
                return Err(Refused::Stale);
            }
            // A pose's time never runs ahead of the motion stream's by more than the slack.
            if follows(m, stamp).is_none() {
                return Err(Refused::OutOfStep);
            }
        }
        s.pose.last = Some(stamp);
        s.tracker.ingest_slam(&record, arrival_ns);
        #[cfg(feature = "hands")]
        {
            if s.poses.len() == KEPT_POSES {
                s.poses.pop_front();
            }
            let pose = HeadTracker::slam_head_pose(&record);
            s.poses.push_back((record.vts_us, pose));
        }
        Ok(())
    }

    /// Takes one motion report that arrived at `arrival_ns` and returns what it says: the
    /// headset's status (worn, IPD dial, function button, display link) and its samples.
    pub fn feed_motion(&self, report: &[u8], arrival_ns: i64) -> Result<StatusReport, Refused> {
        let status = StatusReport::parse(report)?;
        if (report.len() - STATUS_HEADER_SIZE) % IMU_RECORD_SIZE != 0 {
            return Err(Refused::Truncated);
        }
        // Samples within one report lie about 500 µs apart.
        for w in status.imu.windows(2) {
            let step = i64::from(sample_us(&w[1]).wrapping_sub(sample_us(&w[0])) as i32);
            if !(1..STEP_SLACK_US).contains(&step) {
                return Err(Refused::OutOfStep);
            }
        }
        let stamp = |r: &ImuRecord| Stamp {
            vts_us: sample_us(r),
            arrival_ns,
        };
        let mut guard = lock(&self.state);
        let s = &mut *guard;
        if let Some(first) = status.imu.first() {
            match s.motion.step(stamp(first)) {
                Step::Behind => return Err(Refused::OutOfOrder),
                Step::Jumped => return Err(Refused::OutOfStep),
                Step::Resync => *s = State::new(),
                Step::Next => {}
            }
            s.motion.last = status.imu.last().map(stamp);
            #[cfg(feature = "hands")]
            {
                s.newest_sample = status.imu.last().map(|r| (r.vts_us, arrival_ns));
            }
        }
        s.tracker.ingest_status(&status, arrival_ns);
        Ok(status)
    }

    /// The head predicted for `at_ns`, on the clock the feeds' arrival times use. `None` before
    /// the first pose report or 500 ms after the last one.
    ///
    /// While a feed holds the lock the answer comes from the previous answer instead: carried
    /// along its velocities when `at_ns` lies within 50 ms of it, as it was when further, and
    /// `None` past the 500 ms limit or when the previous call answered `None` or none was made.
    pub fn pose_at(&self, at_ns: i64) -> Option<PredictedPose> {
        let mut served = lock(&self.served);
        let pose = match self.state.try_lock() {
            Ok(s) => s.tracker.predict_tracked(at_ns),
            Err(TryLockError::Poisoned(e)) => e.into_inner().tracker.predict_tracked(at_ns),
            Err(TryLockError::WouldBlock) => {
                let (t, p) = (*served)?;
                let dt = at_ns - t;
                return match dt {
                    _ if p.pose_age_ns + dt > STALE_NS => None,
                    _ if dt.abs() <= MAX_CARRY_NS => Some(p.carried(dt)),
                    _ => Some(p),
                };
            }
        }
        .map(PredictedPose::from);
        *served = pose.map(|p| (at_ns, p));
        pose
    }

    /// The head predicted for `at_ns`, for a thread other than the presenter's: it waits for a
    /// feed, and leaves the answer [`Headset::pose_at`] carries on untouched.
    pub(crate) fn pose_beside(&self, at_ns: i64) -> Option<PredictedPose> {
        let state = lock(&self.state);
        state
            .tracker
            .predict_tracked(at_ns)
            .map(PredictedPose::from)
    }

    /// The headset's clock against the host's, `host - headset` in ns, as the head's pose takes
    /// it; `None` before the first motion sample.
    #[cfg(feature = "hands")]
    pub(crate) fn clock_offset_ns(&self) -> Option<i64> {
        lock(&self.state).tracker.clock_offset_ns()
    }

    #[cfg(feature = "hands")]
    pub(crate) fn hand_view(&self) -> HeadView {
        let state = lock(&self.state);
        HeadView {
            poses: state.poses.iter().copied().collect(),
            motion: state.newest_sample,
        }
    }
}

/// Compares the step in headset time from `last` to `next` with the step in arrival time.
/// `None` when they are out of step, else whether `next` lies after `last`.
fn follows(last: Stamp, next: Stamp) -> Option<bool> {
    let ahead_us = i64::from(next.vts_us.wrapping_sub(last.vts_us) as i32);
    let arrived_us = (next.arrival_ns - last.arrival_ns) / 1000;
    (ahead_us > -STEP_SLACK_US && ahead_us - arrived_us < STEP_SLACK_US).then_some(ahead_us > 0)
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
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

    /// Tilted 0.4 rad about x, turning at 1 rad/s about the world's y.
    fn turning() -> PredictedPose {
        PredictedPose {
            position: [0.0, 1.6, 0.0],
            orientation: Quat::from_rotation_vector([0.4, 0.0, 0.0]),
            linear_velocity: [0.5, 0.0, 0.0],
            angular_velocity: [0.0, 1.0, 0.0],
            linear_velocity_known: true,
            angular_velocity_known: true,
            predicted: true,
            pose_age_ns: 20_000_000,
            tracking_generation: 1,
        }
    }

    fn about_y(v: Vec3, a: f32) -> Vec3 {
        let (s, c) = a.sin_cos();
        [v[0] * c + v[2] * s, v[1], v[2] * c - v[0] * s]
    }

    #[test]
    fn a_contended_answer_carries_the_last_one_on() {
        let p = turning();
        let headset = Headset::new();
        *lock(&headset.served) = Some((0, p));
        let _feeding = lock(&headset.state);
        let q = headset.pose_at(10_000_000).unwrap();
        assert!((q.position[0] - 0.005).abs() < 1e-6);
        // The head's axes turned 0.01 rad about the world's y, not the head's own.
        for axis in [[0.0, 0.0, -1.0], [0.0, 1.0, 0.0]] {
            let want = about_y(p.orientation.rotate(axis), 0.01);
            let got = q.orientation.rotate(axis);
            assert!(
                (0..3).all(|i| (got[i] - want[i]).abs() < 1e-5),
                "{got:?} {want:?}"
            );
        }
        assert_eq!(q.pose_age_ns, 30_000_000);
    }

    #[test]
    fn a_contended_answer_stops_at_its_bounds() {
        let p = turning();
        let headset = Headset::new();
        let _feeding = lock(&headset.state);
        assert_eq!(headset.pose_at(0), None);
        *lock(&headset.served) = Some((0, p));
        assert_eq!(headset.pose_at(MAX_CARRY_NS + 1), Some(p));
        assert_eq!(headset.pose_at(-MAX_CARRY_NS - 1), Some(p));
        assert_eq!(headset.pose_at(STALE_NS - p.pose_age_ns), Some(p));
        assert_eq!(headset.pose_at(STALE_NS - p.pose_age_ns + 1), None);
        assert_eq!(STALE_NS, TrackerConfig::default().stale_after_ns);
    }

    #[test]
    fn sample_times_wrap() {
        assert!(after(5, u32::MAX - 5));
        assert!(!after(u32::MAX - 5, 5));
        assert!(!after(7, 7));
    }
}
