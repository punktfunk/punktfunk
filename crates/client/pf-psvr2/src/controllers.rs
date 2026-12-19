//! [`Controllers`]: both Sense controllers as bytes. Input reports go in; a grip pose with every
//! input, and the vibration reports to send, come out. The tracker under it is Halliday's
//! (`sense`).
//!
//! A controller has a gyro and an accelerometer and no compass. Its orientation is measured, its
//! heading is set by [`Hand::face_head`], and its position is assumed beside the head.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::headset::{lock, Headset, PredictedPose};
use crate::math::{add, scale, Quat, Vec3};
use crate::sense::{
    self, buttons, Calibration, Controller, InputReport, ReportError, OUTPUT_REPORT_LEN,
    REPORT_ID_BLUETOOTH,
};

pub use crate::sense::Hand as Side;

/// A controller silent for this long is gone until its next report. The VR driver calls a pose
/// this old lost too.
const SILENT_NS: i64 = 500_000_000;

/// The gyro turns the newest orientation at most this far ahead: a report comes every 15 ms over
/// Bluetooth, and the asked moment leads by the display's latency.
const MAX_CARRY_NS: i64 = 80_000_000;

/// From the motion sensor's axes to the aim pose, then to the grip pose, about +x (Monado's
/// pssense driver: 50.2703° + 39° − 39.4°, and 20.6° + 39.4° more).
const SENSOR_TO_AIM_DEG: f32 = 49.8703;
const AIM_TO_GRIP_DEG: f32 = 60.0;

/// The aim's slope, as the sine of its angle to the horizon, below which its heading is taken:
/// 45°. On a table the controller aims 78° up, and the heading of that aim is noise.
const MAX_AIM_SLOPE: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Where a right hand is assumed to be, from the head, in axes that follow the head's heading:
/// metres right, up and back. The left hand mirrors it.
const ASSUMED_HAND_M: Vec3 = [0.18, -0.32, -0.32];

/// The controller stops a vibration by itself after five seconds, so a longer one is sent again
/// this often.
const RESEND_NS: i64 = 2_000_000_000;

/// The longest pulse the wire carries.
const MAX_PULSE_S: f32 = 5.0;

/// What a pulse of duration 0 plays, and the floor for any other: about one Bluetooth report
/// interval for the start and the stop to leave in separate reports.
const SHORTEST_PULSE_NS: i64 = 20_000_000;

/// One controller at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ControllerPose {
    /// Metres, tracking axes: an assumed place beside the head.
    pub position: Vec3,
    /// Turns the grip pose's axes into tracking axes.
    pub orientation: Quat,
    /// rad/s as an axis times its rate, tracking axes. Zero once the newest report is too old to
    /// turn `orientation` any further ahead.
    pub angular_velocity: Vec3,
    /// False until a report at rest has shown which way is up: `orientation` then says nothing.
    pub oriented: bool,
    pub inputs: InputReport,
}

/// What [`Controllers::next_output`] answers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Output {
    /// The report to send now.
    pub report: Option<[u8; OUTPUT_REPORT_LEN]>,
    /// When to ask again; `None` until the next [`Controllers::play`].
    pub due_ns: Option<i64>,
}

/// A vibration between its first report and its stop.
#[derive(Debug, Clone, Copy)]
struct Vibration {
    frequency_hz: f32,
    amplitude: f32,
    end_ns: i64,
    /// When its settings are next sent.
    due_ns: i64,
}

struct Hand {
    side: Side,
    sense: Controller,
    /// When the newest report arrived.
    heard_ns: Option<i64>,
    /// The newest report came over Bluetooth. A controller on a cable takes no vibration.
    bluetooth: bool,
    /// [`Hand::face_head`] still sets the heading.
    heading_due: bool,
    vibration: Option<Vibration>,
    /// The motor runs: a vibration was sent and its stop was not.
    running: bool,
    /// Output reports made, wrapping. The controller counts them.
    sent: u8,
}

impl Hand {
    fn new(side: Side) -> Hand {
        Hand {
            side,
            sense: Controller::new(side),
            heard_ns: None,
            bluetooth: false,
            heading_due: true,
            vibration: None,
            running: false,
            sent: 0,
        }
    }

    fn feed(&mut self, report: &[u8], arrival_ns: i64) -> Result<(), ReportError> {
        let ps = |r: InputReport| r.buttons & buttons::PS != 0;
        let was_pressed = self.sense.newest().is_some_and(ps);
        let newest = self.sense.ingest_at(report, arrival_ns)?;
        self.heading_due |= ps(newest) && !was_pressed;
        self.heard_ns = Some(arrival_ns);
        self.bluetooth = report.first() == Some(&REPORT_ID_BLUETOOTH);
        Ok(())
    }

    fn reports_at(&self, ns: i64) -> bool {
        self.heard_ns
            .is_some_and(|heard| ns.saturating_sub(heard) <= SILENT_NS)
    }

    /// The one rule for the heading: the aim follows the head's heading until a hand holds the
    /// controller with its aim near level, and again from each press of PS until that is so.
    fn face_head(&mut self, head: &PredictedPose) {
        if !self.heading_due || !self.sense.is_settled() {
            return;
        }
        let own = self.sense.orientation();
        let aim = own * about_x(SENSOR_TO_AIM_DEG);
        // `recenter` sets the heading of the sensor's -z; the aim's may differ from it.
        self.sense
            .recenter(head.orientation.yaw() + own.yaw() - aim.yaw());
        let slope = aim.rotate([0.0, 0.0, -1.0])[1];
        self.heading_due = !self.is_held() || slope.abs() >= MAX_AIM_SLOPE;
    }

    /// A hand touches the controller, is near its trigger or grip, or presses something.
    fn is_held(&self) -> bool {
        self.sense
            .newest()
            .is_some_and(|r| r.buttons != 0 || r.trigger_proximity > 0.0 || r.grip_proximity > 0.0)
    }

    fn pose_at(&mut self, at_ns: i64, head: &PredictedPose) -> Option<ControllerPose> {
        let inputs = self.sense.newest().filter(|_| self.reports_at(at_ns))?;
        self.face_head(head);
        let own = self.sense.orientation();
        let rate = self.sense.angular_velocity();
        let taken_ns = self.sense.sample_host_ns().unwrap_or(at_ns);
        let ahead_ns = at_ns.saturating_sub(taken_ns).max(0);
        let ahead_s = ahead_ns.min(MAX_CARRY_NS) as f32 * 1e-9;
        let turned = own * Quat::from_rotation_vector(scale(rate, ahead_s));
        let mut hand = ASSUMED_HAND_M;
        if self.side == Side::Left {
            hand[0] = -hand[0];
        }
        let heading = Quat::from_axis_angle([0.0, 1.0, 0.0], head.orientation.yaw());
        Some(ControllerPose {
            position: add(head.position, heading.rotate(hand)),
            orientation: (turned * about_x(SENSOR_TO_AIM_DEG + AIM_TO_GRIP_DEG)).normalized(),
            // The host carries a pose along its rate, and this one no longer turns.
            angular_velocity: if ahead_ns > MAX_CARRY_NS {
                [0.0; 3]
            } else {
                own.rotate(rate)
            },
            oriented: self.sense.is_settled(),
            inputs,
        })
    }

    fn play(&mut self, frequency_hz: f32, amplitude: f32, duration_s: f32, now_ns: i64) {
        if !self.bluetooth {
            return;
        }
        // False for NaN too, which then stops the motor.
        let on = amplitude > 0.0;
        let lasts_ns = (duration_s.clamp(0.0, MAX_PULSE_S) * 1e9) as i64;
        let end_ns = now_ns
            + if on {
                lasts_ns.max(SHORTEST_PULSE_NS)
            } else {
                0
            };
        match &mut self.vibration {
            // A game that repeats a pulse every frame moves its end and sends nothing more.
            Some(v) if on && v.amplitude == amplitude && v.frequency_hz == frequency_hz => {
                v.end_ns = end_ns;
            }
            v => {
                *v = Some(Vibration {
                    frequency_hz,
                    amplitude,
                    end_ns,
                    due_ns: now_ns,
                });
            }
        }
    }

    fn next_output(&mut self, now_ns: i64) -> Output {
        // A pulse played while the controller was already silent is dropped here too.
        let gone = !self.reports_at(now_ns);
        let Some(mut v) = self.vibration else {
            return Output {
                report: None,
                due_ns: None,
            };
        };
        // A pulse that ended before its first report left is never played late.
        if gone || now_ns >= v.end_ns {
            self.vibration = None;
            let stop = std::mem::take(&mut self.running);
            return Output {
                report: stop.then(|| self.vibrate(0.0, 0.0, now_ns)),
                due_ns: None,
            };
        }
        let due = now_ns >= v.due_ns;
        if due {
            v.due_ns = now_ns + RESEND_NS;
            self.vibration = Some(v);
            self.running = true;
        }
        Output {
            report: due.then(|| self.vibrate(v.amplitude, v.frequency_hz, now_ns)),
            due_ns: Some(v.due_ns.min(v.end_ns)),
        }
    }

    fn vibrate(
        &mut self,
        amplitude: f32,
        frequency_hz: f32,
        now_ns: i64,
    ) -> [u8; OUTPUT_REPORT_LEN] {
        let n = self.sent;
        self.sent = n.wrapping_add(1);
        sense::vibration_report(n, n, amplitude, frequency_hz, (now_ns / 1000) as u32)
    }
}

/// Both controllers of one headset. Every call takes one lock for a few microseconds, so any
/// thread may call but a real-time one. Times are on the clock the headset's arrival times use.
pub struct Controllers {
    headset: Arc<Headset>,
    hands: Mutex<[Hand; 2]>,
}

impl Controllers {
    pub fn new(headset: Arc<Headset>) -> Controllers {
        Controllers {
            headset,
            hands: Mutex::new([Hand::new(Side::Left), Hand::new(Side::Right)]),
        }
    }

    fn hands(&self) -> MutexGuard<'_, [Hand; 2]> {
        lock(&self.hands)
    }

    /// Takes one input report, report id first, that arrived at `arrival_ns`.
    pub fn feed(&self, side: Side, report: &[u8], arrival_ns: i64) -> Result<(), ReportError> {
        self.hands()[side as usize].feed(report, arrival_ns)
    }

    /// Takes the two halves of the motion sensor's calibration, feature report `0x05` read
    /// twice, in either order. False when they are not that, and nothing changes.
    pub fn calibrate(&self, side: Side, first: &[u8], second: &[u8]) -> bool {
        let Some(c) = Calibration::parse(first, second) else {
            return false;
        };
        self.hands()[side as usize].sense.set_calibration(c);
        true
    }

    /// Forgets the controller in this hand. Another one, or the same one back, starts afresh.
    pub fn detach(&self, side: Side) {
        self.hands()[side as usize] = Hand::new(side);
    }

    /// Both controllers at `at_ns`, left first. `None` for one that has not reported in the last
    /// 500 ms, and for both while the headset has no pose.
    pub fn poses_at(&self, at_ns: i64) -> [Option<ControllerPose>; 2] {
        let Some(head) = self.headset.pose_beside(at_ns) else {
            return [None, None];
        };
        self.hands().each_mut().map(|h| h.pose_at(at_ns, &head))
    }

    /// Plays a vibration from `now_ns`, replacing the one under way; an amplitude of 0 stops it.
    /// Dropped for a controller that is silent or on a cable. [`Controllers::next_output`] makes
    /// its reports.
    pub fn play(
        &self,
        side: Side,
        frequency_hz: f32,
        amplitude: f32,
        duration_s: f32,
        now_ns: i64,
    ) {
        self.hands()[side as usize].play(frequency_hz, amplitude, duration_s, now_ns);
    }

    /// The report to send to this controller now, and when to ask again.
    pub fn next_output(&self, side: Side, now_ns: i64) -> Output {
        self.hands()[side as usize].next_output(now_ns)
    }
}

fn about_x(degrees: f32) -> Quat {
    Quat::from_axis_angle([1.0, 0.0, 0.0], degrees.to_radians())
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_000_000_000_000;
    const MS: i64 = 1_000_000;
    const PS: [u8; 3] = [0, 0x10, 0];
    const GRIP_TOUCH: [u8; 3] = [0, 0, 0x08];

    /// The world's up in the sensor's axes while the aim is level.
    const LEVEL: Vec3 = [0.0, 0.6445, 0.7646];

    /// What the accelerometers of two controllers lying on a table read, in counts: the captured
    /// reports in `sense`.
    const LYING: [(Side, Vec3); 2] = [
        (Side::Left, [515.0, 2701.0, -3104.0]),
        (Side::Right, [-632.0, 2719.0, -3039.0]),
    ];

    /// One hand fed a report every 15 ms.
    struct Rig {
        hand: Hand,
        seq: u32,
        ns: i64,
        /// The byte of a proximity sensor that feels a hand.
        near_sensor: Option<usize>,
    }

    impl Rig {
        fn new(side: Side) -> Rig {
            Rig {
                hand: Hand::new(side),
                seq: 0,
                ns: T0,
                near_sensor: None,
            }
        }

        /// Held still and level, with its up known.
        fn resting(side: Side) -> Rig {
            let mut rig = Rig::new(side);
            rig.feed(10, GRIP_TOUCH, [0.0; 3], LEVEL);
            rig
        }

        /// `n` Bluetooth reports: buttons, the rate in rad/s about the sensor's axes and the
        /// acceleration in g.
        fn feed(&mut self, n: u32, pressed: [u8; 3], rate: Vec3, accel: Vec3) {
            for _ in 0..n {
                self.seq += 1;
                self.ns += 15 * MS;
                let mut b = [0u8; 78];
                b[0] = REPORT_ID_BLUETOOTH;
                b[2] = 128;
                b[3] = 128;
                if let Some(at) = self.near_sensor {
                    b[at] = 1;
                }
                b[9..12].copy_from_slice(&pressed);
                b[13..17].copy_from_slice(&self.seq.to_le_bytes());
                let calibration = Calibration::default();
                for k in 0..3 {
                    let gyro = (rate[k] / calibration.gyro_scale[k]).round() as i16;
                    let accel = (accel[k] * 4080.0).round() as i16;
                    b[17 + k * 2..19 + k * 2].copy_from_slice(&gyro.to_le_bytes());
                    b[23 + k * 2..25 + k * 2].copy_from_slice(&accel.to_le_bytes());
                }
                b[29..33].copy_from_slice(&(self.seq * 45_000).to_le_bytes());
                let crc = sense::crc32(&[0xA1], &b[..74]);
                b[74..].copy_from_slice(&crc.to_le_bytes());
                self.hand.feed(&b, self.ns).unwrap();
            }
        }

        fn pose(&mut self, ahead_ms: i64, head_yaw: f32) -> Option<ControllerPose> {
            self.hand.pose_at(self.ns + ahead_ms * MS, &head(head_yaw))
        }

        fn out(&mut self, ns: i64) -> (Option<u8>, Option<i64>) {
            let out = self.hand.next_output(ns);
            (out.report.map(|r| r[5]), out.due_ns)
        }
    }

    /// 1.6 m up, turned `yaw` to the left.
    fn head(yaw: f32) -> PredictedPose {
        PredictedPose {
            position: [1.0, 1.6, 2.0],
            orientation: Quat::from_axis_angle([0.0, 1.0, 0.0], yaw),
            linear_velocity: [0.0; 3],
            angular_velocity: [0.0; 3],
            linear_velocity_known: true,
            angular_velocity_known: true,
            predicted: true,
            pose_age_ns: 0,
            tracking_generation: 1,
        }
    }

    fn near(a: Vec3, b: Vec3) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 0.01)
    }

    fn aim_yaw(p: &ControllerPose) -> f32 {
        (p.orientation * about_x(-AIM_TO_GRIP_DEG)).yaw()
    }

    /// Held level and aimed ahead, either hand's grip pose has +x to the right, and -z along the
    /// handle from the little finger to the thumb: up, and forward by 30°.
    #[test]
    fn the_pose_is_the_grip_pose_beside_the_head() {
        for (side, x) in [(Side::Left, -0.18), (Side::Right, 0.18)] {
            let mut rig = Rig::resting(side);
            let p = rig.pose(0, 0.0).unwrap();
            assert!(p.oriented);
            let axis = |v| p.orientation.rotate(v);
            assert!(near(axis([1.0, 0.0, 0.0]), [1.0, 0.0, 0.0]));
            let thumb = axis([0.0, 0.0, -1.0]);
            assert!(near(thumb, [0.0, 0.866, -0.5]), "{thumb:?}");
            assert!(near(p.position, [1.0 + x, 1.28, 1.68]), "{:?}", p.position);

            // With the head a quarter turn to the left, ahead is the world's -x.
            let mut rig = Rig::resting(side);
            let p = rig.pose(0, std::f32::consts::FRAC_PI_2).unwrap();
            let thumb = p.orientation.rotate([0.0, 0.0, -1.0]);
            assert!(near(thumb, [-0.5, 0.866, 0.0]), "{thumb:?}");
            assert!(near(p.position, [0.68, 1.28, 2.0 - x]), "{:?}", p.position);
        }
    }

    #[test]
    fn a_turn_is_told_in_tracking_axes_and_carried_ahead() {
        let mut rig = Rig::resting(Side::Right);
        let still = rig.pose(0, 0.0).unwrap();
        rig.feed(1, [0; 3], scale(LEVEL, 2.0), LEVEL);
        let now = rig.pose(0, 0.0).unwrap();
        assert!(near(now.angular_velocity, [0.0, 2.0, 0.0]), "{now:?}");
        // The reports arrive as they are taken here, so the moment asked about is the lead.
        for (ahead_ms, carried_s) in [(40, 0.04), (80, 0.08), (400, 0.08)] {
            let p = rig.pose(ahead_ms, 0.0).unwrap();
            let turned = aim_yaw(&p) - aim_yaw(&now);
            assert!((turned - 2.0 * carried_s).abs() < 2e-3, "{turned}");
            // Past the carry the pose stands still, and its rate says so.
            let rate = if ahead_ms > 80 { 0.0 } else { 2.0 };
            assert!(near(p.angular_velocity, [0.0, rate, 0.0]), "{p:?}");
        }
        assert!(aim_yaw(&now) > aim_yaw(&still));
    }

    #[test]
    fn each_press_of_ps_aims_the_controller_where_the_head_looks() {
        let mut rig = Rig::resting(Side::Left);
        assert!((aim_yaw(&rig.pose(0, 0.3).unwrap()) - 0.3).abs() < 0.01);
        let turning = scale(LEVEL, 1.0);
        rig.feed(60, [0; 3], turning, LEVEL);
        rig.feed(1, [0; 3], [0.0; 3], LEVEL);
        let away = aim_yaw(&rig.pose(0, 0.3).unwrap());
        assert!((away - 1.2).abs() < 0.03, "{away}");

        rig.feed(1, PS, [0.0; 3], LEVEL);
        let p = rig.pose(0, -0.5).unwrap();
        assert!((aim_yaw(&p) + 0.5).abs() < 0.01, "{}", aim_yaw(&p));
        assert!(p.inputs.buttons & buttons::PS != 0);
        // Held, it sets nothing more: the controller turns, and so does its aim.
        rig.feed(30, PS, turning, LEVEL);
        let held = aim_yaw(&rig.pose(0, -0.5).unwrap());
        assert!((held + 0.05).abs() < 0.03, "{held}");
        rig.feed(1, [0; 3], [0.0; 3], LEVEL);
        rig.feed(1, PS, [0.0; 3], LEVEL);
        assert!((aim_yaw(&rig.pose(0, 1.0).unwrap()) - 1.0).abs() < 0.01);
    }

    /// On the table the aim is 78° up. Picked up and levelled, it ends where the head looked,
    /// within the 5° the pick-up itself turns it below 45°, and it stays there.
    #[test]
    fn a_controller_picked_up_from_the_table_aims_where_the_head_looks() {
        for (side, counts) in LYING {
            // A press of PS on the table waits for the same moment.
            for on_the_table in [[0; 3], GRIP_TOUCH, PS] {
                let mut rig = Rig::new(side);
                let lying = scale(counts, 1.0 / crate::math::length(counts));
                rig.feed(10, [0; 3], [0.0; 3], lying);
                rig.pose(0, 2.0).unwrap();
                rig.feed(10, on_the_table, [0.0; 3], lying);
                rig.pose(0, 2.0).unwrap();

                // One second about the axis that takes the one direction to the other.
                let axis = crate::math::cross(LEVEL, lying);
                let cos = LEVEL[1] * lying[1] + LEVEL[2] * lying[2];
                let angle = crate::math::length(axis).atan2(cos);
                let axis = scale(axis, 1.0 / crate::math::length(axis));
                for step in 1..=67 {
                    let turned = angle * step as f32 / 67.0;
                    let up = Quat::from_axis_angle(axis, -turned).rotate(lying);
                    rig.feed(1, GRIP_TOUCH, scale(axis, angle / (67.0 * 0.015)), up);
                    rig.pose(0, 0.7).unwrap();
                }
                rig.feed(1, [0; 3], [0.0; 3], LEVEL);
                let aim = aim_yaw(&rig.pose(0, -1.0).unwrap());
                assert!((aim - 0.7).abs() < 0.1, "{side:?} {on_the_table:?} {aim}");
            }
        }
    }

    /// Level and with no hand on it, the aim follows the head; a hand near it ends that.
    #[test]
    fn the_aim_follows_the_head_until_a_hand_is_there() {
        for near_sensor in [5, 6] {
            let mut rig = Rig::new(Side::Right);
            rig.feed(10, [0; 3], [0.0; 3], LEVEL);
            for yaw in [0.5, -0.5] {
                assert!((aim_yaw(&rig.pose(0, yaw).unwrap()) - yaw).abs() < 0.01);
            }
            rig.near_sensor = Some(near_sensor);
            rig.feed(1, [0; 3], [0.0; 3], LEVEL);
            for yaw in [0.2, 0.9] {
                assert!((aim_yaw(&rig.pose(0, yaw).unwrap()) - 0.2).abs() < 0.01);
            }
        }
    }

    /// In a hand, an aim more than 45° up or down still follows the head.
    #[test]
    fn a_steep_aim_in_a_hand_follows_the_head() {
        for (up_deg, follows) in [
            (50.0f32, true),
            (40.0, false),
            (-40.0, false),
            (-50.0, true),
        ] {
            let (sin, cos) = (49.87 - up_deg).to_radians().sin_cos();
            let mut rig = Rig::new(Side::Left);
            rig.feed(10, GRIP_TOUCH, [0.0; 3], [0.0, cos, sin]);
            rig.pose(0, 0.2).unwrap();
            let aim = aim_yaw(&rig.pose(0, 0.9).unwrap());
            let expected = if follows { 0.9 } else { 0.2 };
            assert!((aim - expected).abs() < 0.01, "{up_deg} {aim}");
        }
    }

    /// Until a report at rest the orientation says nothing, and the inputs work.
    #[test]
    fn a_moving_controller_has_inputs_before_an_orientation() {
        let mut rig = Rig::new(Side::Right);
        rig.feed(3, PS, [0.0; 3], [0.0, 2.0, 0.0]);
        let p = rig.pose(0, 0.7).unwrap();
        assert!(!p.oriented);
        assert!(p.inputs.buttons & buttons::PS != 0);
        // It aims where the head looks then, not where it looked while up was unknown.
        rig.feed(1, [0; 3], [0.0; 3], LEVEL);
        let p = rig.pose(0, -0.4).unwrap();
        assert!(p.oriented && (aim_yaw(&p) + 0.4).abs() < 0.01);
    }

    /// The heading is the aim's, also for a controller that lies on its side.
    #[test]
    fn a_rolled_controller_aims_where_the_head_looks() {
        let up = LEVEL;
        let (sin, cos) = 0.6f32.sin_cos();
        let mut rig = Rig::new(Side::Right);
        rig.feed(10, [0; 3], [0.0; 3], [sin, cos * up[1], cos * up[2]]);
        let p = rig.pose(0, 0.3).unwrap();
        assert!(
            p.oriented && (aim_yaw(&p) - 0.3).abs() < 0.01,
            "{}",
            aim_yaw(&p)
        );
    }

    #[test]
    fn a_report_of_another_length_is_refused() {
        let mut b = [0u8; 79];
        b[0] = REPORT_ID_BLUETOOTH;
        let crc = sense::crc32(&[0xA1], &b[..74]);
        b[74..78].copy_from_slice(&crc.to_le_bytes());
        let mut hand = Hand::new(Side::Left);
        assert!(hand.feed(&b, T0).is_err() && hand.feed(&b[..77], T0).is_err());
        assert!(hand.heard_ns.is_none());
        hand.feed(&b[..78], T0).unwrap();
    }

    #[test]
    fn a_silent_controller_leaves_and_returns_with_its_next_report() {
        let mut rig = Rig::resting(Side::Left);
        rig.hand.play(160.0, 1.0, 5.0, rig.ns);
        let quiet = rig.ns;
        assert_eq!(rig.out(quiet), (Some(255), Some(quiet + RESEND_NS)));
        assert!(rig.pose(500, 0.0).is_some());
        assert!(rig.pose(501, 0.0).is_none());
        // Its motor is stopped, and a pulse for it is dropped.
        assert_eq!(rig.out(quiet + RESEND_NS), (Some(0), None));
        rig.hand.play(160.0, 1.0, 1.0, quiet + RESEND_NS);
        assert_eq!(rig.out(quiet + RESEND_NS), (None, None));
        rig.ns += 3_000 * MS;
        rig.feed(1, [0; 3], [0.0; 3], LEVEL);
        assert!(rig.pose(0, 0.0).unwrap().oriented);
        rig.hand.play(160.0, 1.0, 1.0, rig.ns);
        assert_eq!(rig.out(rig.ns).0, Some(255));
    }

    #[test]
    fn a_vibration_is_sent_sent_again_and_stopped() {
        let mut rig = Rig::resting(Side::Right);
        let t = rig.ns;
        assert_eq!(rig.out(t), (None, None));
        rig.hand.play(60.0, 0.5, 3.0, t);
        let first = rig.hand.next_output(t);
        let r = first.report.unwrap();
        assert_eq!((r[0], r[1], r[41], r[3], r[5]), (0x31, 0x00, 0, 0x23, 127));
        assert_eq!(r[18..22], ((t / 1000) as u32).to_le_bytes());
        assert_eq!(r[74..], sense::crc32(&[0xA2], &r[..74]).to_le_bytes());
        assert_eq!(first.due_ns, Some(t + 2_000 * MS));
        rig.ns = t + 1_900 * MS;
        rig.feed(1, [0; 3], [0.0; 3], LEVEL);
        assert_eq!(rig.out(t + 1_999 * MS), (None, Some(t + 2_000 * MS)));
        let again = rig.hand.next_output(t + 2_000 * MS);
        let r = again.report.unwrap();
        assert_eq!((r[1], r[41], r[5]), (0x10, 1, 127));
        assert_eq!(again.due_ns, Some(t + 3_000 * MS));
        rig.ns = t + 2_900 * MS;
        rig.feed(1, [0; 3], [0.0; 3], LEVEL);
        assert_eq!(rig.out(t + 2_999 * MS), (None, Some(t + 3_000 * MS)));
        let stop = rig.hand.next_output(t + 3_000 * MS).report.unwrap();
        assert_eq!((stop[1], stop[41], stop[5]), (0x20, 2, 0));
        assert_eq!(rig.out(t + 3_001 * MS), (None, None));
    }

    #[test]
    fn a_pulse_plays_at_its_time_or_never() {
        let mut rig = Rig::resting(Side::Right);
        let t = rig.ns;
        // A duration of 0 is the shortest pulse, and so is one below the floor or not a number.
        for duration_s in [0.0, 0.004, f32::NAN] {
            rig.hand.play(160.0, 1.0, duration_s, t);
            assert_eq!(rig.out(t), (Some(255), Some(t + SHORTEST_PULSE_NS)));
            assert_eq!(rig.out(t + SHORTEST_PULSE_NS), (Some(0), None));
        }
        // Over before its first report could leave.
        rig.hand.play(160.0, 1.0, 0.05, t);
        assert_eq!(rig.out(t + 50 * MS), (None, None));
        // The same pulse again moves the end and sends nothing; another one replaces it.
        rig.hand.play(160.0, 1.0, 0.05, t);
        assert_eq!(rig.out(t), (Some(255), Some(t + 50 * MS)));
        rig.hand.play(160.0, 1.0, 0.05, t + 40 * MS);
        assert_eq!(rig.out(t + 50 * MS), (None, Some(t + 90 * MS)));
        rig.hand.play(160.0, 0.2, 0.05, t + 60 * MS);
        assert_eq!(rig.out(t + 60 * MS), (Some(51), Some(t + 110 * MS)));
        rig.hand.play(60.0, 0.2, 0.05, t + 61 * MS);
        let other = rig.hand.next_output(t + 61 * MS).report.unwrap();
        assert_eq!((other[3], other[5]), (0x23, 51));
        // Five seconds is the longest one.
        rig.hand.play(160.0, 1.0, 9.0, t);
        assert_eq!(rig.hand.vibration.unwrap().end_ns, t + 5_000 * MS);
        // No amplitude, or one that is not a number, stops the motor once.
        for amplitude in [0.0, f32::NAN] {
            rig.hand.play(160.0, 0.2, 1.0, t + 60 * MS);
            rig.out(t + 60 * MS);
            rig.hand.play(160.0, amplitude, 1.0, t + 70 * MS);
            assert_eq!(rig.out(t + 70 * MS), (Some(0), None));
            rig.hand.play(160.0, amplitude, 1.0, t + 71 * MS);
            assert_eq!(rig.out(t + 71 * MS), (None, None));
        }
    }

    #[test]
    fn a_controller_on_a_cable_reports_and_takes_no_vibration() {
        let mut hand = Hand::new(Side::Left);
        let mut b = [0u8; 64];
        b[0] = 1;
        b[8] = 0x40;
        hand.feed(&b, T0).unwrap();
        let p = hand.pose_at(T0, &head(0.0)).unwrap();
        assert!(p.inputs.buttons & buttons::TRIGGER != 0);
        hand.play(160.0, 1.0, 1.0, T0);
        assert_eq!(hand.next_output(T0).report, None);
    }

    /// Half the counts for 540°/s make the same report twice the rate.
    #[test]
    fn a_calibration_is_taken_from_both_halves_only() {
        let mut data = [0u8; 116];
        let mut put = |at: usize, v: i16| data[at..at + 2].copy_from_slice(&v.to_le_bytes());
        for k in 0..3 {
            put(k * 14, 4080);
            put(k * 14 + 6, -4080);
            put(0x2A + k * 14, 2210);
            put(0x30 + k * 14, -2210);
        }
        put(0x4E, 540);
        put(0x50, 540);
        let half = |part: u8, bytes: &[u8]| {
            let mut r = [0u8; 64];
            (r[0], r[1]) = (0x05, part);
            r[2..60].copy_from_slice(bytes);
            let crc = sense::crc32(&[0xA3], &r[..60]);
            r[60..].copy_from_slice(&crc.to_le_bytes());
            r
        };
        let (a, b) = (half(0x00, &data[..58]), half(0x81, &data[58..]));
        let controllers = Controllers::new(Arc::new(Headset::new()));
        assert!(!controllers.calibrate(Side::Left, &a, &a));
        assert!(!controllers.calibrate(Side::Left, &a, &b[..63]));
        let rate_after = |calibrate: bool| {
            controllers.detach(Side::Left);
            assert!(!calibrate || controllers.calibrate(Side::Left, &b, &a));
            let mut rig = Rig::new(Side::Left);
            std::mem::swap(&mut rig.hand, &mut controllers.hands()[0]);
            rig.feed(10, [0; 3], [0.0; 3], LEVEL);
            rig.feed(1, [0; 3], scale(LEVEL, 1.0), LEVEL);
            rig.pose(0, 0.0).unwrap().angular_velocity[1]
        };
        let (plain, doubled) = (rate_after(false), rate_after(true));
        assert!(
            (plain - 1.0).abs() < 0.01 && (doubled - 2.0).abs() < 0.02,
            "{plain} {doubled}"
        );
    }

    #[test]
    fn a_detached_controller_comes_back_afresh() {
        let controllers = Controllers::new(Arc::new(Headset::new()));
        let mut rig = Rig::resting(Side::Right);
        rig.hand.play(160.0, 1.0, 5.0, rig.ns);
        let ns = rig.ns;
        controllers.hands()[1] = rig.hand;
        assert!(controllers.next_output(Side::Right, ns).report.is_some());
        controllers.detach(Side::Right);
        assert!(controllers.next_output(Side::Right, ns).report.is_none());
        let hand = &controllers.hands()[1];
        assert!(hand.heard_ns.is_none() && hand.heading_due && hand.sent == 0);
        assert_eq!(hand.sense.newest(), None);
        assert!(!hand.running);
    }
}
