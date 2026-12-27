//! [`Controllers`]: both Sense controllers as bytes. Input reports go in; a grip pose, every
//! input, and the output reports to send come out. The tracker under it is Halliday's (`sense`).
//!
//! A controller has a gyro and an accelerometer and no compass. Its orientation is measured, its
//! heading is set by [`Hand::face_head`], and its position is assumed beside the head. With the
//! `hands` feature the headset's cameras place it instead, once they saw it: by a calibration file
//! ([`Controllers::start_hands`]), or by what they learn themselves ([`Controllers::learn_hands`]).
//!
//! An output report always tells a controller everything: vibration, trigger effect and tracking
//! LEDs. [`Hand::report`] makes every one, so none can undo a part that another one set. The
//! layout, the battery states and the trigger modes are from Monado's `pssense_protocol.h`
//! (BSL-1.0, `vendor/halliday/LICENSE-MONADO`).

use std::sync::{Arc, Mutex, MutexGuard};

use crate::headset::{lock, Headset, PredictedPose};
use crate::math::{add, scale, Quat, Vec3};
use crate::sense::{
    self, buttons, led_phase, Calibration, Controller, InputReport, LedBlink, ReportError,
    OUTPUT_REPORT_LEN, REPORT_ID_BLUETOOTH,
};

pub use crate::sense::Hand as Side;

/// A controller silent for this long is gone until its next report. The VR driver calls a pose
/// this old lost too.
pub const SILENT_NS: i64 = 500_000_000;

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

/// The longest pulse, whatever the host asks.
const MAX_PULSE_US: u32 = 10_000_000;

/// The floor of a pulse's length: about one Bluetooth report interval, for the start and the stop
/// to leave in separate reports.
const SHORTEST_PULSE_NS: i64 = 20_000_000;

/// The log takes a controller's charge line this often at most: a loose charging contact changes the
/// power state with each report.
const CHARGE_NEWS_NS: i64 = 10_000_000_000;

/// Trigger modes a report may carry: every one Monado lists. Modes 0xFC to 0xFE are not among
/// them: they corrupt the trigger until the reset button is pressed.
const TRIGGER_MODES: [u8; 12] = [
    0x01, 0x02, 0x05, 0x06, 0x11, 0x12, 0x21, 0x22, 0x23, 0x25, 0x26, 0x27,
];
/// The trigger moves freely.
const NO_EFFECT: [u8; 11] = [0x05, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// Bytes of an output report on a cable. One over Bluetooth has [`OUTPUT_REPORT_LEN`].
pub const CABLE_REPORT_LEN: usize = 39;

/// The settings every output report carries: flags, vibration, trigger block, time, LEDs.
const SETTINGS_LEN: usize = 38;

/// The flags that make a controller take the vibration (bits 0 and 1) and the trigger block (bit
/// 2) of a report. Bits 5 and 6 are the vibration's mode.
const TAKE_VIBRATION_AND_TRIGGER: u8 = 0b111;

/// Where a controller's power comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Power {
    #[default]
    Unknown = 0,
    Battery = 1,
    Charging = 2,
    Full = 3,
    /// On a charger, and not charging: an abnormal voltage or temperature, or a charging error.
    Fault = 4,
}

/// Where a hand is at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HandPose {
    /// Metres, tracking axes, above the floor. Where the cameras placed the controller, or last did
    /// when they lost it; for 100 ms after they found it again, between the two. Without any of
    /// these, an assumed place beside the head.
    pub position: Vec3,
    /// Turns the grip pose's axes into tracking axes.
    pub orientation: Quat,
    /// rad/s as an axis times its rate, tracking axes. Zero once the newest report is too old to
    /// turn `orientation` any further ahead.
    pub angular_velocity: Vec3,
    /// False until a report at rest has shown which way is up: `orientation` then says nothing.
    pub oriented: bool,
    /// m/s, tracking axes; zero unless `placed`.
    pub linear_velocity: Vec3,
    /// The cameras placed it within the last 250 ms.
    pub placed: bool,
}

/// The newest of what a hand's controller reported.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Inputs {
    /// How often each button was pressed or released, wrapping at 256: odd while it is down. A
    /// [`buttons`] bit's place is the button's place here. The count belongs to the hand and goes
    /// on when another controller takes the place of the first.
    pub edges: [u8; 8],
    /// The buttons a finger rests on, in the same places.
    pub touched: u8,
    /// Percent; `None` when the controller does not say.
    pub charge: Option<u8>,
    pub power: Power,
    /// When the report arrived.
    pub reported_ns: i64,
    pub report: InputReport,
}

/// What the host wants one hand's controller to play, as its output datagram has it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Play {
    /// The pulse's number. The same one again changes nothing.
    pub pulse: u8,
    pub frequency_hz: f32,
    /// 0..1; 0 is silence.
    pub amplitude: f32,
    pub remaining_us: u32,
    /// The trigger's mode and its ten parameters.
    pub trigger_effect: [u8; 11],
}

/// One output report, report id first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Report {
    bytes: [u8; OUTPUT_REPORT_LEN],
    len: usize,
}

impl Report {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// What [`Controllers::next_output`] answers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Output {
    /// The report to send now.
    pub report: Option<Report>,
    /// When to ask again; `None` while nothing plays.
    pub due_ns: Option<i64>,
}

/// A pulse under way.
#[derive(Debug, Clone, Copy)]
struct Vibration {
    /// The flag bits of one of the controller's fixed modes.
    mode: u8,
    strength: u8,
    end_ns: i64,
}

/// What one report tells the controller to play.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Told {
    mode: u8,
    strength: u8,
    effect: [u8; 11],
}

struct Hand {
    side: Side,
    // The hand's own, whichever controller is in it.
    edges: [u8; 8],
    /// The number of the pulse that plays or last played; `None` after silence.
    pulse: Option<u8>,
    vibration: Option<Vibration>,
    effect: [u8; 11],
    // The controller's.
    sense: Controller,
    touched: u8,
    charge: Option<u8>,
    power: Power,
    /// What [`Hand::charge_news`] gave the log last, and when.
    logged: Option<(Option<u8>, Power, i64)>,
    /// When the newest report arrived.
    heard_ns: Option<i64>,
    /// The newest report came over Bluetooth, not on a cable.
    bluetooth: bool,
    /// [`Hand::face_head`] still sets the heading.
    heading_due: bool,
    /// What its newest output report said and when; `None` before the first.
    told: Option<(Told, i64)>,
    /// Output reports made, wrapping. The controller counts them.
    sent: u8,
    /// The newest light command, which every output report carries, and whether a report with
    /// it is still to go.
    led: Option<LedBlink>,
    led_due: bool,
    /// The light timing's newest command, held while the one before is under a second old, and
    /// its own number, to tell it when the report that carries it went. A placing that ends and
    /// starts again keeps them, so the second between two commands holds across it.
    #[cfg(feature = "hands")]
    led_waiting: Option<LedBlink>,
    #[cfg(feature = "hands")]
    led_taken: Option<u8>,
    #[cfg(feature = "hands")]
    led_sent_ns: Option<i64>,
    /// The motion sensor's calibration, for a placing that starts after it was read.
    #[cfg(feature = "hands")]
    calibration: Option<Calibration>,
}

impl Hand {
    fn new(side: Side) -> Hand {
        Hand {
            side,
            edges: [0; 8],
            pulse: None,
            vibration: None,
            effect: NO_EFFECT,
            sense: Controller::new(side),
            touched: 0,
            charge: None,
            power: Power::Unknown,
            logged: None,
            heard_ns: None,
            bluetooth: false,
            heading_due: true,
            told: None,
            sent: 0,
            led: None,
            led_due: false,
            #[cfg(feature = "hands")]
            led_waiting: None,
            #[cfg(feature = "hands")]
            led_taken: None,
            #[cfg(feature = "hands")]
            led_sent_ns: None,
            #[cfg(feature = "hands")]
            calibration: None,
        }
    }

    /// The hand without its controller. A press it left open is closed by one edge, and what the
    /// hand plays stays for the next controller.
    fn emptied(&self) -> Hand {
        Hand {
            edges: self.edges.map(|n| n.wrapping_add(n & 1)),
            pulse: self.pulse,
            vibration: self.vibration,
            effect: self.effect,
            ..Hand::new(self.side)
        }
    }

    /// Takes a report; whether a button or a touch changed.
    fn feed(&mut self, report: &[u8], arrival_ns: i64) -> Result<bool, ReportError> {
        let newest = self.sense.ingest_at(report, arrival_ns)?;
        let before = (self.edges, self.touched);
        for (n, count) in self.edges.iter_mut().enumerate() {
            let down = (newest.buttons >> n & 1) as u8;
            *count = count.wrapping_add((*count & 1) ^ down);
        }
        self.touched = touched(newest.buttons);
        let pressed = |edges: [u8; 8]| edges[PS] & 1 != 0;
        self.heading_due |= pressed(self.edges) && !pressed(before.0);
        self.heard_ns = Some(arrival_ns);
        self.bluetooth = report.first() == Some(&REPORT_ID_BLUETOOTH);
        // The battery byte, 41 bytes into what both forms share: the state, then the level.
        let battery = report[if self.bluetooth { 43 } else { 42 }];
        self.power = match battery >> 4 {
            0x0 => Power::Battery,
            0x1 => Power::Charging,
            0x2 => Power::Full,
            0xA | 0xB | 0xF => Power::Fault,
            _ => Power::Unknown,
        };
        self.charge = (battery & 0x0F <= 10).then_some(newest.battery_percent);
        Ok(before != (self.edges, self.touched))
    }

    /// The charge in percent and the power state after a report, when the log is to have them: with
    /// a controller's first report, at each new lowest charge, and when the power state changed, the
    /// last two [`CHARGE_NEWS_NS`] after the line before at the earliest. The lowest charge counts
    /// from that line.
    fn charge_news(&mut self) -> Option<(Option<u8>, Power)> {
        let heard_ns = self.heard_ns?;
        if let Some((charge, power, at_ns)) = self.logged {
            let lower = (self.charge).is_some_and(|now| charge.is_none_or(|before| now < before));
            if heard_ns - at_ns < CHARGE_NEWS_NS || (!lower && power == self.power) {
                return None;
            }
        }
        self.logged = Some((self.charge, self.power, heard_ns));
        Some((self.charge, self.power))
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

    fn inputs_at(&self, at_ns: i64) -> Option<Inputs> {
        let report = self.sense.newest().filter(|_| self.reports_at(at_ns))?;
        Some(Inputs {
            edges: self.edges,
            touched: self.touched,
            charge: self.charge,
            power: self.power,
            reported_ns: self.heard_ns?,
            report,
        })
    }

    fn pose_at(&mut self, at_ns: i64, head: &PredictedPose) -> Option<HandPose> {
        if !self.reports_at(at_ns) {
            return None;
        }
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
        Some(HandPose {
            position: add(head.position, heading.rotate(hand)),
            orientation: (turned * about_x(SENSOR_TO_AIM_DEG + AIM_TO_GRIP_DEG)).normalized(),
            // The host carries a pose along its rate, and this one no longer turns.
            angular_velocity: if ahead_ns > MAX_CARRY_NS {
                [0.0; 3]
            } else {
                own.rotate(rate)
            },
            oriented: self.sense.is_settled(),
            linear_velocity: [0.0; 3],
            placed: false,
        })
    }

    /// Takes what the host wants played from `now_ns` on. Silence also forgets the pulse's number,
    /// so a pulse that is told again after it plays.
    fn play(&mut self, p: &Play, now_ns: i64) {
        self.effect = match TRIGGER_MODES.contains(&p.trigger_effect[0]) {
            true => p.trigger_effect,
            false => NO_EFFECT,
        };
        // False for NaN too.
        let sounds = p.amplitude > 0.0;
        if sounds && self.pulse == Some(p.pulse) {
            return;
        }
        self.pulse = sounds.then_some(p.pulse);
        let lasts_ns = i64::from(p.remaining_us.min(MAX_PULSE_US)) * 1000;
        self.vibration = (sounds && lasts_ns > 0).then(|| Vibration {
            mode: vibration_mode(p.frequency_hz),
            strength: (p.amplitude.min(1.0) * 255.0) as u8,
            end_ns: now_ns + lasts_ns.max(SHORTEST_PULSE_NS),
        });
    }

    /// The controller is told again when what it should play differs from what it was told last,
    /// which is so for each controller's first report: that one also ends what an earlier run of
    /// the app left on. A pulse that ended before a report could leave is never told late.
    fn next_output(&mut self, now_ns: i64) -> Output {
        if self.heard_ns.is_none() {
            // Nothing says yet whether it takes the Bluetooth form or the cable's.
            return Output {
                report: None,
                due_ns: None,
            };
        }
        let vibration = self.vibration.filter(|v| now_ns < v.end_ns);
        let (mode, strength) = vibration.map_or((0, 0), |v| (v.mode, v.strength));
        let now = Told {
            mode,
            strength,
            effect: self.effect,
        };
        let due = match self.told {
            Some((told, at)) if told == now => vibration.is_some() && now_ns >= at + RESEND_NS,
            _ => true,
        } || self.led_due;
        self.led_due = false;
        let told_ns = match self.told {
            Some((_, at)) if !due => at,
            _ => now_ns,
        };
        self.told = Some((now, told_ns));
        Output {
            report: due.then(|| self.report(now, now_ns)),
            due_ns: vibration.map(|v| v.end_ns.min(told_ns + RESEND_NS)),
        }
    }

    /// The one maker of output reports, in the form the controller's transport takes. Flags 2, the
    /// strength reduction and the status LED stay 0, which leaves them as the controller has them.
    fn report(&mut self, told: Told, now_ns: i64) -> Report {
        let n = self.sent;
        self.sent = n.wrapping_add(1);
        let mut settings = [0; SETTINGS_LEN];
        settings[0] = TAKE_VIBRATION_AND_TRIGGER | told.mode;
        settings[2] = told.strength;
        settings[4..15].copy_from_slice(&told.effect);
        settings[15..19].copy_from_slice(&((now_ns / 1000) as u32).to_le_bytes());
        // Zeros would be a command to the LEDs too: their start-up phase. The newest command again
        // is none: its number is the same.
        settings[19..34].copy_from_slice(&led_settings(self.led));
        let mut bytes = [0; OUTPUT_REPORT_LEN];
        if !self.bluetooth {
            // The cable's form has no report id: HID sends the first byte as one.
            bytes[0] = n << 4 | 0x02;
            bytes[1..CABLE_REPORT_LEN].copy_from_slice(&settings);
            return Report {
                bytes,
                len: CABLE_REPORT_LEN,
            };
        }
        bytes[..3].copy_from_slice(&[REPORT_ID_BLUETOOTH, n << 4, 0x10]);
        bytes[3..41].copy_from_slice(&settings);
        bytes[41] = n;
        let crc = sense::crc32(&[0xA2], &bytes[..74]);
        bytes[74..].copy_from_slice(&crc.to_le_bytes());
        Report {
            bytes,
            len: OUTPUT_REPORT_LEN,
        }
    }
}

/// The LED part of an output report's settings: phase, number, pulse, place in the cycle, cycle,
/// and every LED. "Off" numbered 0 without a command.
fn led_settings(led: Option<LedBlink>) -> [u8; 15] {
    let mut b = [0; 15];
    let Some(l) = led else {
        b[0] = led_phase::ALL_OFF;
        return b;
    };
    b[..3].copy_from_slice(&[l.phase, l.sequence, l.period_id]);
    b[3..7].copy_from_slice(&l.cycle_position.to_le_bytes());
    b[7..11].copy_from_slice(&l.cycle_length.to_le_bytes());
    b[11..].copy_from_slice(&[0xFF; 4]);
    b
}

/// The place of PS in [`Hand::edges`].
const PS: usize = buttons::PS.trailing_zeros() as usize;

/// The buttons a finger rests on, each in its own button's place.
fn touched(pressed: u32) -> u8 {
    let on = |touch: u32, button: u32| if pressed & touch != 0 { button } else { 0 };
    let all = on(buttons::TRIGGER_TOUCH, buttons::TRIGGER)
        | on(buttons::GRIP_TOUCH, buttons::GRIP)
        | on(buttons::STICK_TOUCH, buttons::STICK)
        | on(buttons::LOWER_TOUCH, buttons::LOWER)
        | on(buttons::UPPER_TOUCH, buttons::UPPER);
    all as u8
}

/// The fixed mode nearest a pulse's pitch, as flag bits: 60 Hz, 120 Hz, or the classic rumble
/// between them and for a pitch that is not a number. Monado's limits.
fn vibration_mode(frequency_hz: f32) -> u8 {
    if frequency_hz <= 70.0 {
        0x20
    } else if frequency_hz >= 110.0 {
        0x00
    } else {
        0x40
    }
}

/// Both controllers of one headset. Any thread may call but a real-time one, and each call takes
/// microseconds, but while the cameras place the hands (`hands` feature): a light report solves,
/// and so does a controller's report now and then when the solver is free: at most
/// 15 ms of work, longer when the thread waits for a core (134 ms measured on a loaded Mac).
/// Poses, output reports and controller reports never wait for another call's solve; the
/// calibrations and [`Controllers::hands_status`] do. Times are on the clock of the headset's
/// arrival times.
pub struct Controllers {
    headset: Arc<Headset>,
    hands: Mutex<[Hand; 2]>,
    /// The cameras' placing, from the app's start until the last "off" after the app ended it.
    #[cfg(feature = "hands")]
    tracking: Mutex<Placing>,
    /// The headset's own camera calibration, once it came. Locked before `tracking`, and for as
    /// long as a tracker is made of it.
    #[cfg(feature = "hands")]
    cameras: Mutex<Option<crate::CameraCalibration>>,
}

/// What places the hands by the cameras.
#[cfg(feature = "hands")]
#[derive(Default)]
enum Placing {
    #[default]
    Off,
    /// Started without a calibration file: the tracker is made of the headset's camera calibration.
    Waiting {
        /// Where what is learned is kept.
        store: Option<std::path::PathBuf>,
        /// The camera calibration that came holds a number no headset can have. No other one is tried.
        refused: bool,
    },
    Runs(Arc<crate::hands::Hands>),
}

impl Controllers {
    pub fn new(headset: Arc<Headset>) -> Controllers {
        Controllers {
            headset,
            hands: Mutex::new([Hand::new(Side::Left), Hand::new(Side::Right)]),
            #[cfg(feature = "hands")]
            tracking: Mutex::default(),
            #[cfg(feature = "hands")]
            cameras: Mutex::new(None),
        }
    }

    fn hands(&self) -> MutexGuard<'_, [Hand; 2]> {
        lock(&self.hands)
    }

    /// Takes one input report, report id first, that arrived at `arrival_ns`. Whether it changed
    /// a button or a touch.
    pub fn feed(&self, side: Side, report: &[u8], arrival_ns: i64) -> Result<bool, ReportError> {
        let (changed, news) = {
            let hand = &mut self.hands()[side as usize];
            (hand.feed(report, arrival_ns)?, hand.charge_news())
        };
        // Written without the lock, which each pose waits for.
        if let Some((percent, power)) = news {
            let hand = format!("{side:?}").to_lowercase();
            tracing::info!(%hand, percent, ?power, "vr controller charge");
        }
        #[cfg(feature = "hands")]
        if let Some(t) = self.tracking() {
            t.motion(side, report, arrival_ns);
            // Detached meanwhile: the tracker must not wait for that controller at the end.
            let hands = self.hands();
            if hands[side as usize].heard_ns.is_none() {
                t.gone(side);
            }
        }
        Ok(changed)
    }

    /// Takes the two halves of the motion sensor's calibration, feature report `0x05` read
    /// twice, in either order. False when they are not that, and nothing changes.
    pub fn calibrate(&self, side: Side, first: &[u8], second: &[u8]) -> bool {
        let Some(c) = Calibration::parse(first, second) else {
            return false;
        };
        self.hands()[side as usize].sense.set_calibration(c);
        #[cfg(feature = "hands")]
        {
            self.hands()[side as usize].calibration = Some(c);
            if let Some(t) = self.tracking() {
                t.set_calibration(side, c);
            }
        }
        true
    }

    /// Forgets the controller in this hand. Another one, or the same one back, starts afresh; the
    /// hand's edge counts and what it plays go on.
    pub fn detach(&self, side: Side) {
        // Held until the tracker knows too, so no light command is made for the hand between.
        let mut hands = self.hands();
        hands[side as usize] = hands[side as usize].emptied();
        #[cfg(feature = "hands")]
        if let Some(t) = self.tracking() {
            t.gone(side);
        }
    }

    /// What both controllers last reported, left first. `None` for one that has not reported in
    /// the 500 ms before `at_ns`.
    pub fn inputs_at(&self, at_ns: i64) -> [Option<Inputs>; 2] {
        self.hands().each_ref().map(|h| h.inputs_at(at_ns))
    }

    /// Both hands at `at_ns`, left first, above the same floor as the presenter's head for that
    /// moment ([`Headset::pose_at`]), so that one state can carry both. `None` for one whose
    /// controller has not reported in the last 500 ms, and for both while the headset has no pose.
    pub fn poses_at(&self, at_ns: i64) -> [Option<HandPose>; 2] {
        #[cfg(feature = "hands")]
        if let Some(t) = self.tracking() {
            return self.poses_with(at_ns, |side| Some(placed_pose(&t.place_at(side, at_ns)?)));
        }
        self.poses_with(at_ns, |_| None)
    }

    /// [`Controllers::poses_at`], with `placed` giving a hand's place by the cameras. That place is
    /// raw: the cameras' tracker works from the head's raw poses.
    fn poses_with(
        &self,
        at_ns: i64,
        placed: impl Fn(Side) -> Option<HandPose>,
    ) -> [Option<HandPose>; 2] {
        let Some((head, floor_raw_m)) = self.headset.pose_beside(at_ns) else {
            return [None, None];
        };
        let assumed = self.hands().each_mut().map(|h| h.pose_at(at_ns, &head));
        let sides = [Side::Left, Side::Right];
        std::array::from_fn(|i| {
            let beside_head = assumed[i]?;
            let Some(mut hand) = placed(sides[i]) else {
                return Some(beside_head);
            };
            hand.position[1] -= floor_raw_m;
            Some(hand)
        })
    }

    /// Takes what the host wants this hand's controller to play, from `now_ns` on. It holds while
    /// no controller is there. `Play::default()` stops the motor and frees the trigger.
    pub fn play(&self, side: Side, play: &Play, now_ns: i64) {
        self.hands()[side as usize].play(play, now_ns);
    }

    /// The report to send to this controller now, and when to ask again. Ask after each
    /// [`Controllers::play`] too, and after the controller's first input report.
    pub fn next_output(&self, side: Side, now_ns: i64) -> Output {
        #[cfg(feature = "hands")]
        if let Some(t) = self.tracking() {
            return self.next_output_lit(t, side, now_ns);
        }
        let out = self.hands()[side as usize].next_output(now_ns);
        #[cfg(feature = "hands")]
        // Also when the tracker was made since the look above.
        if !matches!(*lock(&self.tracking), Placing::Off) {
            return Self::ask_soon(out, now_ns);
        }
        out
    }
}

/// The light timing in the output reports, while the cameras place the hands.
#[cfg(feature = "hands")]
impl Controllers {
    /// Asked again this soon at most while the light timing runs: it changes a command at most
    /// once a second, and a search tries a new one each second.
    const LIGHT_ASK_NS: i64 = 100_000_000;

    /// The tracker that runs.
    pub(crate) fn tracking(&self) -> Option<Arc<crate::hands::Hands>> {
        match &*lock(&self.tracking) {
            Placing::Runs(t) => Some(t.clone()),
            _ => None,
        }
    }

    /// `out`, asked again soon: the light timing has a command at any moment.
    fn ask_soon(out: Output, now_ns: i64) -> Output {
        let ask = now_ns.saturating_add(Self::LIGHT_ASK_NS);
        Output {
            due_ns: Some(out.due_ns.map_or(ask, |d| d.min(ask))),
            ..out
        }
    }

    /// Places the hands by the cameras with this headset's calibration. The headset's camera
    /// calibration and the controllers' own, when they came before, are taken at once. Nothing is
    /// learned or stored. False while a placing runs, until its last "off" went, or when the
    /// library refuses the file.
    pub fn start_hands(&self, calibration: crate::hands::Calibration) -> bool {
        let Some(t) = crate::hands::Hands::new(self.headset.clone(), calibration) else {
            return false;
        };
        // Made before the slot is locked, which every other call reads.
        let t = Arc::new(t);
        let mut tracking = lock(&self.tracking);
        if !matches!(*tracking, Placing::Off) {
            return false;
        }
        *tracking = Placing::Runs(t.clone());
        drop(tracking);
        // Read after the tracker can be found, so one that comes meanwhile is not missed.
        if let Some(cameras) = &*lock(&self.cameras) {
            t.check(cameras);
        }
        self.give_calibrations(&t);
        true
    }

    /// Places the hands by the cameras without a calibration file: what they need is learned during
    /// play, and read from `store` when an earlier session left it there. Without a `store` it is
    /// learned for this placing only.
    ///
    /// The tracker is made of the headset's camera calibration, at once when it came before. Until
    /// then no controller is lit, and the hands stay at their assumed place. False while a placing
    /// runs, until its last "off" went.
    pub fn learn_hands(&self, store: Option<&std::path::Path>) -> bool {
        {
            let mut tracking = lock(&self.tracking);
            if !matches!(*tracking, Placing::Off) {
                return false;
            }
            *tracking = Placing::Waiting {
                store: store.map(Into::into),
                refused: false,
            };
        }
        self.make_waiting();
        true
    }

    /// Makes the tracker of a start without a calibration file, once the headset's camera calibration
    /// is there. Whether that one can be used; `None` when nothing waits for it.
    ///
    /// `cameras` stays locked meanwhile, so two calls make one tracker, and an end comes before it
    /// or finds it.
    fn make_waiting(&self) -> Option<bool> {
        let cameras = lock(&self.cameras);
        let found = cameras.as_ref()?;
        let store = match &*lock(&self.tracking) {
            Placing::Waiting {
                store,
                refused: false,
            } => store.clone(),
            _ => return None,
        };
        let made = crate::hands::Hands::of_headset(self.headset.clone(), found, store.as_deref());
        let t = match made {
            Ok(t) => Arc::new(t),
            Err(cause) => {
                tracing::warn!(%cause, "vr camera calibration refused");
                *lock(&self.tracking) = Placing::Waiting {
                    store,
                    refused: true,
                };
                return Some(false);
            }
        };
        *lock(&self.tracking) = Placing::Runs(t.clone());
        drop(cameras);
        self.give_calibrations(&t);
        Some(true)
    }

    /// The controllers' motion calibrations that came before `t` could be found.
    fn give_calibrations(&self, t: &crate::hands::Hands) {
        for side in [Side::Left, Side::Right] {
            let calibration = self.hands()[side as usize].calibration;
            if let Some(c) = calibration {
                t.set_calibration(side, c);
            }
        }
    }

    /// Ends the cameras' placing: no flash is handed out any more, and the hands go back to
    /// their assumed place once each lit controller's "off" was handed out.
    ///
    /// That is at most 1 s after this call plus the time until the hand's next
    /// [`Controllers::next_output`]: "off" waits a second after the last command made and the last
    /// one handed out, and both came before the end. A silent controller gets it too, a detached
    /// one does not. A placing that waits for the headset's camera calibration ends at once.
    pub fn end_hands(&self) {
        let _made = lock(&self.cameras);
        let mut tracking = lock(&self.tracking);
        if let Placing::Runs(t) = &*tracking {
            let t = t.clone();
            drop(tracking);
            t.finish();
        } else {
            *tracking = Placing::Off;
        }
    }

    /// Takes one light report (interface 8, bulk `0x89`). `None` while no tracker runs.
    pub fn feed_lights(
        &self,
        packet: &[u8],
        arrival_ns: i64,
    ) -> Option<Result<(), crate::Refused>> {
        Some(self.tracking()?.lights(packet, arrival_ns))
    }

    /// Takes one transfer from the camera calibration endpoint (interface 10, bulk `0x8B`), and
    /// keeps it for a tracker started later. Whether the running tracker takes the headset; `None`
    /// while no placing runs.
    pub fn feed_camera_calibration(&self, transfer: &[u8]) -> Option<bool> {
        let found = crate::calibration_entries(transfer)
            .filter(|(kind, _)| *kind == crate::CAMERA_CALIBRATION)
            .find_map(|(_, bytes)| crate::CameraCalibration::parse(bytes).ok())?;
        self.take_cameras(found)
    }

    /// The same, parsed.
    pub(crate) fn take_cameras(&self, found: crate::CameraCalibration) -> Option<bool> {
        // Kept first: a start fills its slot, then reads this, so one of the two sees the other.
        *lock(&self.cameras) = Some(found.clone());
        match self.tracking() {
            Some(t) => Some(t.check(&found)),
            None => self.make_waiting(),
        }
    }

    /// How the cameras' placing goes, while one runs. A tracker of another headset runs, placing
    /// nothing, until the app ends it; so does a placing whose headset sent a camera calibration
    /// no headset can have.
    pub fn hands_status(&self) -> Option<crate::hands::Status> {
        use crate::hands::{Match, Status};
        let t = match &*lock(&self.tracking) {
            Placing::Off => return None,
            Placing::Runs(t) => t.clone(),
            Placing::Waiting { refused, .. } => {
                return Some(Status {
                    headset: match refused {
                        true => Match::Foreign,
                        false => Match::Unknown,
                    },
                    ..Status::default()
                })
            }
        };
        Some(t.status())
    }

    /// Whether the cameras place each hand at `at_ns`. It counts as a question for a pose at that
    /// moment: the answer is kept, and carried on while the solver is busy.
    pub fn hands_placed(&self, at_ns: i64) -> [bool; 2] {
        let t = self.tracking();
        [Side::Left, Side::Right].map(|side| {
            let place = t.as_ref().and_then(|t| t.place_at(side, at_ns));
            place.is_some_and(|p| p.tracked)
        })
    }

    fn next_output_lit(&self, t: Arc<crate::hands::Hands>, side: Side, now_ns: i64) -> Output {
        // Held while the commands are made, so none is put back after a later call dropped it.
        let mut hands = self.hands();
        for (s, blink) in t.due(now_ns) {
            hands[s as usize].led_waiting = Some(blink);
        }
        // Asked after `due`: an end between the two drops the flash that `due` made.
        if t.finishing() {
            for hand in hands.iter_mut() {
                hand.led_waiting = hand.led_waiting.filter(|b| b.phase == led_phase::ALL_OFF);
            }
        }
        let hand = &mut hands[side as usize];
        // Without a report from the controller none goes to it, and the command goes on waiting.
        if hand.heard_ns.is_some() {
            hand.take_waiting_led(now_ns);
        }
        let out = hand.next_output(now_ns);
        // Handed to the app, which sends a report again until the system takes it: taken.
        if let Some(sequence) = hand.led_taken.filter(|_| out.report.is_some()) {
            t.taken(side, sequence, now_ns);
            (hand.led_taken, hand.led_sent_ns) = (None, Some(now_ns));
        }
        drop(hands);
        if t.finished(now_ns) {
            drop_if_same(&mut lock(&self.tracking), &t);
            return out;
        }
        Self::ask_soon(out, now_ns)
    }
}

#[cfg(feature = "hands")]
impl Hand {
    /// Makes the light timing's waiting command the one every report carries, once a second
    /// passed since the last one went, under a number the controller did not see last.
    fn take_waiting_led(&mut self, now_ns: i64) {
        let free = self
            .led_sent_ns
            .is_none_or(|sent| now_ns - sent >= crate::light_timing::COMMAND_NS);
        let Some(blink) = self.led_waiting.filter(|_| free) else {
            return;
        };
        // Never 0, which the reports carry before any command.
        let number = self.led.map_or(0, |l| l.sequence).wrapping_add(1).max(1);
        self.led = Some(LedBlink {
            sequence: number,
            ..blink
        });
        (self.led_due, self.led_waiting, self.led_taken) = (true, None, Some(blink.sequence));
    }
}

/// Empties `slot` if it still holds `t`: a tracker started meanwhile stays.
#[cfg(feature = "hands")]
fn drop_if_same(slot: &mut Placing, t: &Arc<crate::hands::Hands>) {
    if matches!(slot, Placing::Runs(held) if Arc::ptr_eq(held, t)) {
        *slot = Placing::Off;
    }
}

/// A hand as the cameras place it, at its raw height: the grip pose turned from the motion
/// sensor's axes as the assumed one is.
#[cfg(feature = "hands")]
fn placed_pose(p: &crate::hands::Place) -> HandPose {
    HandPose {
        position: p.position,
        orientation: (p.sensor_orientation * about_x(SENSOR_TO_AIM_DEG + AIM_TO_GRIP_DEG))
            .normalized(),
        angular_velocity: p.angular_velocity,
        oriented: true,
        linear_velocity: p.linear_velocity,
        placed: p.tracked,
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
    /// Resistance from the middle of the trigger's way.
    const STIFF: [u8; 11] = [0x21, 0xE0, 3, 0, 0, 0, 0, 0, 0, 0, 0];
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
        battery: u8,
    }

    impl Rig {
        fn new(side: Side) -> Rig {
            Rig {
                hand: Hand::new(side),
                seq: 0,
                ns: T0,
                near_sensor: None,
                battery: 0,
            }
        }

        /// Held still and level, with its up known.
        fn resting(side: Side) -> Rig {
            let mut rig = Rig::new(side);
            rig.feed(10, GRIP_TOUCH, [0.0; 3], LEVEL);
            rig
        }

        /// `n` Bluetooth reports: buttons, the rate in rad/s about the sensor's axes and the
        /// acceleration in g. Whether the last one changed a button or a touch.
        fn feed(&mut self, n: u32, pressed: [u8; 3], rate: Vec3, accel: Vec3) -> bool {
            let mut changed = false;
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
                b[43] = self.battery;
                let crc = sense::crc32(&[0xA1], &b[..74]);
                b[74..].copy_from_slice(&crc.to_le_bytes());
                changed = self.hand.feed(&b, self.ns).unwrap();
            }
            changed
        }

        fn press(&mut self, pressed: [u8; 3]) -> bool {
            self.feed(1, pressed, [0.0; 3], LEVEL)
        }

        fn inputs(&self) -> Inputs {
            self.hand.inputs_at(self.ns).unwrap()
        }

        fn pose(&mut self, ahead_ms: i64, head_yaw: f32) -> Option<HandPose> {
            self.hand.pose_at(self.ns + ahead_ms * MS, &head(head_yaw))
        }

        /// The strength the controller is told at `ns`, and when to ask again.
        fn out(&mut self, ns: i64) -> (Option<u8>, Option<i64>) {
            let out = self.hand.next_output(ns);
            (out.report.map(|r| r.bytes()[5]), out.due_ns)
        }
    }

    /// 160 Hz, no trigger effect.
    fn pulse(number: u8, amplitude: f32, ms: u32) -> Play {
        Play {
            pulse: number,
            frequency_hz: 160.0,
            amplitude,
            remaining_us: ms * 1000,
            trigger_effect: NO_EFFECT,
        }
    }

    fn effect(trigger_effect: [u8; 11]) -> Play {
        Play {
            trigger_effect,
            ..Play::default()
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

    fn aim_yaw(p: &HandPose) -> f32 {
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
        assert!(rig.inputs().report.buttons & buttons::PS != 0);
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
        assert!(rig.inputs().report.buttons & buttons::PS != 0);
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
    fn edges_count_every_press_and_release() {
        const CROSS: [u8; 3] = [0x02, 0, 0];
        let mut rig = Rig::new(Side::Right);
        let lower = |rig: &Rig| rig.inputs().edges[5];
        assert!(!rig.press([0; 3]));
        assert_eq!(rig.inputs().edges, [0; 8]);
        for presses in 1..=127u8 {
            assert!(rig.press(CROSS) && !rig.press(CROSS));
            assert_eq!(lower(&rig), presses * 2 - 1);
            assert!(rig.press([0; 3]) && !rig.press([0; 3]));
            assert_eq!(lower(&rig), presses * 2);
        }
        // The count wraps between a press and its release.
        assert!(rig.press(CROSS));
        assert_eq!(lower(&rig), 255);
        assert!(rig.press([0; 3]));
        assert_eq!(rig.inputs().edges, [0; 8]);
        // Each button counts for itself.
        assert!(rig.press(PS));
        assert_eq!(rig.inputs().edges, [0, 0, 0, 1, 0, 0, 0, 0]);
        assert!(rig.press(CROSS));
        assert_eq!(rig.inputs().edges, [0, 0, 0, 2, 0, 1, 0, 0]);
        assert_eq!(rig.inputs().reported_ns, rig.ns);
    }

    #[test]
    fn a_touch_is_told_in_its_buttons_place() {
        let mut rig = Rig::new(Side::Left);
        rig.press([0; 3]);
        for (pressed, button) in [
            ([0, 0x80, 0], 0),
            (GRIP_TOUCH, 1),
            ([0, 0, 0x04], 2),
            ([0, 0, 0x02], 5),
            ([0, 0, 0x01], 6),
        ] {
            assert!(rig.press(pressed) && !rig.press(pressed));
            assert_eq!(rig.inputs().touched, 1 << button);
        }
        assert!(rig.press([0; 3]));
        assert_eq!((rig.inputs().touched, rig.inputs().edges), (0, [0; 8]));
    }

    #[test]
    fn the_battery_byte_gives_the_charge_and_the_power_state() {
        let mut rig = Rig::new(Side::Left);
        for (battery, charge, power) in [
            (0x00, Some(5), Power::Battery),
            (0x07, Some(75), Power::Battery),
            (0x1A, Some(100), Power::Charging),
            (0x2A, Some(100), Power::Full),
            (0xA3, Some(35), Power::Fault),
            (0xB3, Some(35), Power::Fault),
            (0xF3, Some(35), Power::Fault),
            (0x3F, None, Power::Unknown),
        ] {
            rig.battery = battery;
            rig.press([0; 3]);
            let i = rig.inputs();
            assert_eq!((i.charge, i.power), (charge, power), "{battery:#x}");
        }
    }

    /// The log has the charge with the first report of a controller, at each new lowest one and when
    /// the power state changed, at most once in 10 s, not when it goes back up or a silent controller
    /// returns.
    #[test]
    fn the_log_takes_the_charge_when_it_says_something_new() {
        let mut rig = Rig::new(Side::Right);
        let news = |rig: &mut Rig, reports: u32, batteries: &[u8]| -> Vec<_> {
            let one = |n: u32| {
                rig.battery = batteries[n as usize % batteries.len()];
                rig.press([0; 3]);
                rig.hand.charge_news()
            };
            (0..reports).filter_map(one).collect()
        };
        let wait = |rig: &mut Rig| rig.ns += 10_000 * MS;
        let on_battery = |percent| (Some(percent), Power::Battery);
        assert_eq!(news(&mut rig, 100, &[0x02]), [on_battery(25)]);
        assert_eq!(news(&mut rig, 100, &[0x01]), [], "within 10 s of a line");
        wait(&mut rig);
        assert_eq!(news(&mut rig, 100, &[0x01]), [on_battery(15)]);
        wait(&mut rig);
        assert_eq!(
            news(&mut rig, 100, &[0x02, 0x01]),
            [],
            "no lower than before"
        );
        wait(&mut rig);
        assert_eq!(
            news(&mut rig, 1, &[0x01]),
            [],
            "silent, and still connected"
        );
        assert_eq!(
            news(&mut rig, 100, &[0x11, 0x12]),
            [(Some(15), Power::Charging)]
        );
        // Off the charger, the lowest charge counts from there.
        wait(&mut rig);
        assert_eq!(news(&mut rig, 100, &[0x09]), [on_battery(95)]);
        // 30 s of a loose contact, a report on the charger and one off it.
        let loose = news(&mut rig, 2_000, &[0x18, 0x08]);
        assert!((2..=3).contains(&loose.len()), "{loose:?}");
        // An unknown charge is no lower one, and a known one after it is.
        rig.hand = rig.hand.emptied();
        assert_eq!(news(&mut rig, 5, &[0x0F]), [(None, Power::Battery)], "new");
        wait(&mut rig);
        assert_eq!(news(&mut rig, 5, &[0x08]), [on_battery(85)]);
    }

    #[test]
    fn a_silent_controller_leaves_and_returns_with_its_next_report() {
        let mut rig = Rig::resting(Side::Left);
        rig.hand.play(&pulse(1, 1.0, 5_000), rig.ns);
        let quiet = rig.ns;
        assert_eq!(rig.out(quiet), (Some(255), Some(quiet + RESEND_NS)));
        assert!(rig.pose(500, 0.0).is_some());
        assert!(rig.hand.inputs_at(quiet + 500 * MS).is_some());
        assert!(rig.pose(501, 0.0).is_none());
        assert!(rig.hand.inputs_at(quiet + 501 * MS).is_none());
        // It may still hear: its pulse goes on until the host falls silent or takes it back.
        assert_eq!(rig.out(quiet + RESEND_NS).0, Some(255));
        rig.hand.play(&Play::default(), quiet + RESEND_NS);
        assert_eq!(rig.out(quiet + RESEND_NS), (Some(0), None));
        rig.ns += 3_000 * MS;
        rig.press([0; 3]);
        assert!(rig.pose(0, 0.0).unwrap().oriented);
    }

    /// The first report to a controller silences it and frees its trigger: an app that crashed may
    /// have left both on.
    #[test]
    fn a_vibration_is_sent_sent_again_and_stopped() {
        let mut rig = Rig::resting(Side::Right);
        let t = rig.ns;
        let release = rig.hand.next_output(t);
        let r = release.report.unwrap();
        let r = r.bytes();
        assert_eq!((r.len(), r[0], r[1], r[2], r[41]), (78, 0x31, 0, 0x10, 0));
        assert_eq!((r[3], r[5], &r[7..18]), (0x07, 0, &NO_EFFECT[..]));
        assert_eq!(release.due_ns, None);
        assert_eq!(rig.out(t), (None, None));

        let low = Play {
            frequency_hz: 60.0,
            ..pulse(1, 0.5, 3_000)
        };
        rig.hand.play(&low, t);
        let first = rig.hand.next_output(t);
        let r = first.report.unwrap();
        let r = r.bytes();
        assert_eq!((r[1], r[41], r[3], r[5]), (0x10, 1, 0x27, 127));
        assert_eq!(r[18..22], ((t / 1000) as u32).to_le_bytes());
        assert_eq!(r[74..], sense::crc32(&[0xA2], &r[..74]).to_le_bytes());
        assert_eq!(first.due_ns, Some(t + 2_000 * MS));
        rig.ns = t + 1_900 * MS;
        rig.press([0; 3]);
        assert_eq!(rig.out(t + 1_999 * MS), (None, Some(t + 2_000 * MS)));
        assert_eq!(rig.out(t + 2_000 * MS), (Some(127), Some(t + 3_000 * MS)));
        rig.ns = t + 2_900 * MS;
        rig.press([0; 3]);
        assert_eq!(rig.out(t + 2_999 * MS), (None, Some(t + 3_000 * MS)));
        let stop = rig.hand.next_output(t + 3_000 * MS).report.unwrap();
        let stop = stop.bytes();
        assert_eq!((stop[1], stop[41], stop[5]), (0x30, 3, 0));
        assert_eq!(rig.out(t + 3_001 * MS), (None, None));
        assert_eq!(
            rig.out(t + 9_000 * MS),
            (None, None),
            "silence is told once"
        );
    }

    #[test]
    fn a_pulse_plays_at_its_time_or_never() {
        let mut rig = Rig::resting(Side::Right);
        let t = rig.ns;
        rig.out(t);
        // 5 ms is below the floor of a pulse's length.
        rig.hand.play(&pulse(1, 1.0, 5), t);
        assert_eq!(rig.out(t), (Some(255), Some(t + SHORTEST_PULSE_NS)));
        // A copy of it neither plays it again nor moves its end.
        rig.hand.play(&pulse(1, 1.0, 5), t + 4 * MS);
        assert_eq!(rig.out(t + 4 * MS), (None, Some(t + SHORTEST_PULSE_NS)));
        assert_eq!(rig.out(t + SHORTEST_PULSE_NS), (Some(0), None));
        rig.hand.play(&pulse(1, 1.0, 5), t + 250 * MS);
        assert_eq!(rig.out(t + 250 * MS), (None, None));
        // Over before its first report could leave.
        rig.hand.play(&pulse(2, 1.0, 50), t);
        assert_eq!(rig.out(t + 50 * MS), (None, None));
        // A pulse with no time left is silence.
        rig.hand.play(&pulse(3, 1.0, 0), t);
        assert_eq!(rig.out(t), (None, None));
        // Another number replaces what plays, also by the same strength and pitch.
        rig.hand.play(&pulse(4, 1.0, 50), t);
        assert_eq!(rig.out(t), (Some(255), Some(t + 50 * MS)));
        rig.hand.play(&pulse(5, 1.0, 50), t + 40 * MS);
        assert_eq!(rig.out(t + 50 * MS), (None, Some(t + 90 * MS)));
        rig.hand.play(&pulse(6, 0.2, 50), t + 60 * MS);
        assert_eq!(rig.out(t + 60 * MS), (Some(51), Some(t + 110 * MS)));
        // Ten seconds is the longest one, and 1 the greatest strength.
        rig.hand.play(&pulse(7, 9.0, 99_000), t);
        let longest = rig.hand.vibration.unwrap();
        assert_eq!((longest.strength, longest.end_ns), (255, t + 10_000 * MS));
    }

    /// Silence, and an amplitude that is not a number, stop the motor once and forget the number.
    #[test]
    fn a_pulse_resumes_after_silence() {
        let mut rig = Rig::resting(Side::Right);
        let t = rig.ns;
        for (k, amplitude) in [0.0, f32::NAN].into_iter().enumerate() {
            let at = t + k as i64 * 100 * MS;
            rig.hand.play(&pulse(9, 0.2, 5_000), at);
            assert_eq!(rig.out(at).0, Some(51));
            rig.hand.play(&pulse(9, amplitude, 5_000), at);
            assert_eq!(rig.out(at), (Some(0), None));
            rig.hand.play(&pulse(9, amplitude, 5_000), at);
            assert_eq!(rig.out(at), (None, None));
        }
    }

    /// Pitches outside 15.26 to 1,500 Hz fall in the outer modes.
    #[test]
    fn a_pitch_picks_the_nearest_fixed_mode() {
        for (hz, mode) in [
            (0.0, 0x20),
            (70.0, 0x20),
            (71.0, 0x40),
            (f32::NAN, 0x40),
            (109.0, 0x40),
            (110.0, 0x00),
            (9_000.0, 0x00),
        ] {
            assert_eq!(vibration_mode(hz), mode, "{hz}");
        }
    }

    #[test]
    fn a_trigger_mode_off_the_list_frees_the_trigger() {
        for mode in 0..=255u8 {
            let mut rig = Rig::resting(Side::Left);
            let asked = [mode, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
            rig.hand.play(&effect(asked), rig.ns);
            let told = rig.hand.next_output(rig.ns).report.unwrap();
            let listed = [1, 2, 5, 6, 0x11, 0x12, 0x21, 0x22, 0x23, 0x25, 0x26, 0x27];
            let expected = match listed.contains(&mode) {
                true => asked,
                false => [5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            };
            assert_eq!(told.bytes()[7..18], expected, "{mode:#x}");
        }
    }

    /// The cable's form: 39 bytes with the same settings behind one byte, which is never 0, the
    /// report id that a controller on a cable refuses.
    #[test]
    fn a_controller_on_a_cable_takes_its_own_form() {
        let mut hand = Hand::new(Side::Left);
        let mut b = [0u8; 64];
        b[0] = 1;
        b[8] = 0x40;
        b[42] = 0x14;
        assert!(hand.feed(&b, T0).unwrap());
        let i = hand.inputs_at(T0).unwrap();
        assert_eq!((i.edges[0], i.charge), (1, Some(45)));
        assert_eq!(i.power, Power::Charging);
        let play = Play {
            trigger_effect: STIFF,
            ..pulse(1, 1.0, 1_000)
        };
        hand.play(&play, T0);
        let r = hand.next_output(T0).report.unwrap();
        let r = r.bytes();
        assert_eq!((r.len(), r[0], r[1], r[2], r[3]), (39, 0x02, 0x07, 0, 255));
        assert_eq!(r[5..16], STIFF);
        assert_eq!(r[16..20], ((T0 / 1000) as u32).to_le_bytes());
        assert_eq!(r[20], led_phase::ALL_OFF);
        for n in 1..=16u8 {
            hand.play(&pulse(1 + n, f32::from(n) / 16.0, 1_000), T0);
            let r = hand.next_output(T0).report.unwrap();
            assert_eq!(r.bytes()[0], n << 4 | 0x02);
        }
    }

    /// Whatever is called in whatever order, a report tells the newest effect, the LED settings
    /// and the running pulse. When none is due, the last one told all of that already.
    #[test]
    fn every_report_holds_the_effect_and_the_led_settings() {
        for (side, cable) in [(Side::Left, false), (Side::Right, true)] {
            let mut rig = Rig::resting(side);
            let mut random = 0x2545_F491_4F6C_DD1Du64;
            let mut next = |below: u64| {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                random % below
            };
            let (mut holds, mut reports) = (NO_EFFECT, 0);
            let mut last = None;
            for _ in 0..5_000 {
                match next(5) {
                    0 => {
                        let play = Play {
                            pulse: next(3) as u8,
                            frequency_hz: next(200) as f32,
                            amplitude: next(3) as f32 / 2.0,
                            remaining_us: next(60_000) as u32,
                            trigger_effect: [STIFF, NO_EFFECT, [0xFC; 11]][next(3) as usize],
                        };
                        rig.hand.play(&play, rig.ns);
                        holds = match play.trigger_effect[0] {
                            0xFC => NO_EFFECT,
                            _ => play.trigger_effect,
                        };
                    }
                    1 => {
                        rig.hand = rig.hand.emptied();
                        assert_eq!(rig.hand.next_output(rig.ns).report, None);
                        last = None;
                        continue;
                    }
                    2 => rig.ns += next(40) as i64 * MS,
                    _ => {
                        rig.press([0; 3]);
                    }
                }
                rig.hand.bluetooth &= !cable;
                let out = rig.hand.next_output(rig.ns);
                let runs = rig.hand.vibration.filter(|v| rig.ns < v.end_ns);
                let plays = (
                    holds,
                    runs.map(|v| (v.mode, v.strength)).unwrap_or_default(),
                );
                let Some(r) = out.report else {
                    assert!(rig.hand.heard_ns.is_none() || last == Some(plays));
                    continue;
                };
                last = Some(plays);
                reports += 1;
                let settings = &r.bytes()[if cable { 1 } else { 3 }..][..SETTINGS_LEN];
                let (mode, strength) = plays.1;
                assert_eq!(settings[0], TAKE_VIBRATION_AND_TRIGGER | mode);
                assert_eq!(settings[2], strength);
                assert_eq!((settings[1], settings[3]), (0, 0));
                assert_eq!(settings[4..15], holds);
                let mut leds = [0; 19];
                leds[0] = led_phase::ALL_OFF;
                assert_eq!(settings[19..], leds);
            }
            assert!(reports > 500, "{reports}");
        }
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
        #[cfg(feature = "hands")]
        {
            use crate::hands::tests::{calibration, sensor_calibration};
            assert!(controllers.calibrate(Side::Left, &a, &b));
            // A placing that starts later has it too.
            assert!(controllers.start_hands(calibration()));
            let taken = sensor_calibration(&controllers.tracking().unwrap(), Side::Left);
            assert_eq!(Some(taken), Calibration::parse(&a, &b));
        }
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

    /// The controller's state goes with it. The hand's goes on: its counts, with a press left open
    /// closed, the pulse that runs, and the trigger effect, which the next controller's first
    /// report carries.
    #[test]
    fn a_hand_goes_on_when_its_controller_is_swapped() {
        let controllers = Controllers::new(Arc::new(Headset::new()));
        let mut rig = Rig::resting(Side::Right);
        rig.press(PS);
        rig.press([0; 3]);
        rig.press([0x80, 0x80, 0]);
        let play = Play {
            trigger_effect: STIFF,
            ..pulse(1, 1.0, 5_000)
        };
        let ns = rig.ns;
        std::mem::swap(&mut rig.hand, &mut controllers.hands()[1]);
        controllers.play(Side::Right, &play, ns);
        assert_eq!(controllers.inputs_at(ns)[1].unwrap().edges[0], 1);
        assert!(controllers.next_output(Side::Right, ns).report.is_some());
        assert!(controllers.next_output(Side::Right, ns).report.is_none());

        controllers.detach(Side::Right);
        assert_eq!(controllers.inputs_at(ns), [None, None]);
        assert!(controllers.next_output(Side::Right, ns).report.is_none());
        std::mem::swap(&mut rig.hand, &mut controllers.hands()[1]);
        assert!(rig.hand.heading_due && rig.hand.sent == 0);
        assert_eq!(rig.hand.sense.newest(), None);
        assert!(!rig.press([0; 3]));
        assert_eq!(rig.inputs().edges, [2, 0, 0, 2, 0, 0, 0, 0]);
        let r = rig.hand.next_output(ns).report.unwrap();
        assert_eq!((r.bytes()[5], &r.bytes()[7..18]), (255, &STIFF[..]));
        // A copy of that pulse neither plays it again nor moves its end.
        rig.hand.play(&play, ns + MS);
        assert_eq!(rig.hand.vibration.unwrap().end_ns, ns + 5_000 * MS);
    }

    /// The cameras place a hand at a raw height. It keeps its distance to the head while the floor
    /// moves under both, as an assumed hand does.
    #[test]
    fn a_placed_hand_moves_with_the_head_when_the_floor_moves() {
        use crate::headset::tests::hold;
        let headset = Arc::new(Headset::new());
        let c = Controllers::new(headset.clone());
        let mut rig = Rig::resting(Side::Right);
        let mut ns = rig.ns;
        hold(&headset, &mut ns, 1.0, 0.5);
        // The head's height, then both kinds of hand against it. Without `present` the presenter
        // has not asked again: the head is the one it had last.
        let mut head = [0.0; 3];
        let mut ask = |ns: i64, eyes_raw_m: f32, present: bool| {
            rig.ns = ns - 15 * MS;
            rig.press(GRIP_TOUCH);
            std::mem::swap(&mut rig.hand, &mut c.hands()[1]);
            if present {
                head = headset.pose_at(ns).unwrap().position;
            }
            let assumed = c.poses_at(ns)[1].unwrap();
            let placed = c.poses_with(ns, |side| {
                (side == Side::Right).then_some(HandPose {
                    position: [0.2, eyes_raw_m - 0.4, -0.5],
                    placed: true,
                    ..assumed
                })
            });
            std::mem::swap(&mut rig.hand, &mut c.hands()[1]);
            assert_eq!(placed[0], None);
            let placed = placed[1].unwrap();
            assert!(placed.placed && !assumed.placed);
            assert!(near(
                assumed.position,
                [0.18, head[1] - 0.32, head[2] - 0.32]
            ));
            assert!(
                near(placed.position, [0.2, head[1] - 0.4, -0.5]),
                "{placed:?} {head:?}"
            );
            head[1]
        };
        assert!((ask(ns, 0.5, true) - 1.6).abs() < 0.01);
        // Stood up: 0.44 m higher for a second, then the floor follows.
        assert!(hold(&headset, &mut ns, 0.9, 0.94).is_empty());
        assert!((ask(ns, 0.94, true) - 2.04).abs() < 0.01);
        assert_eq!(hold(&headset, &mut ns, 0.5, 0.94).len(), 1);
        assert!((ask(ns, 0.94, false) - 2.04).abs() < 0.01);
        assert!((ask(ns, 0.94, true) - 1.6).abs() < 0.01);
    }

    /// The cameras' placing: a headset, both controllers and its light reports on one clock.
    #[cfg(feature = "hands")]
    mod hands {
        use super::*;
        use crate::hands::tests::{calibration, light_report, sense_report, transfer};
        use crate::hands::Match;

        const EXPOSURE_NS: i64 = 16_683_351;

        /// The camera calibration of a headset.
        fn factory() -> crate::CameraCalibration {
            crate::hands::learner_thread_tests::made(0).factory
        }

        /// A headset's motion packet with one sample at `us`.
        fn status(us: u32) -> Vec<u8> {
            let mut b = vec![0; 32 + 24];
            b[32..36].copy_from_slice(&us.to_le_bytes());
            b
        }

        type Sent = Vec<(i64, usize, Vec<u8>)>;

        /// Runs `ms` from `*t`, asks for both reports every 5 ms, and gives every report sent
        /// with its time and side.
        fn run(c: &Controllers, headset: &Headset, t: &mut i64, ms: i64) -> Sent {
            run_as(c, headset, t, ms, 5, [true; 2], [true; 2])
        }

        /// The same with a report asked for every `every` ms, only of the hands that are `asked`,
        /// and input only from those that `report`.
        fn run_as(
            c: &Controllers,
            headset: &Headset,
            t: &mut i64,
            ms: i64,
            every: i64,
            asked: [bool; 2],
            report: [bool; 2],
        ) -> Sent {
            let mut sent = Vec::new();
            for _ in 0..ms {
                *t += MS;
                let us = (*t / 1000) as u32;
                headset.feed_motion(&status(us), *t).unwrap();
                if *t % EXPOSURE_NS < MS {
                    let _ = c.feed_lights(&light_report(us, None), *t + 9 * MS);
                }
                if *t % (15 * MS) < MS {
                    for side in [Side::Left, Side::Right] {
                        if !report[side as usize] {
                            continue;
                        }
                        let ticks = (*t / 1000 * 3) as u32;
                        c.feed(side, &sense_report((*t / MS) as u32, ticks, ticks), *t)
                            .unwrap();
                    }
                }
                if *t % (every * MS) < MS {
                    for side in [Side::Left, Side::Right] {
                        let h = side as usize;
                        if !asked[h] {
                            continue;
                        }
                        if let Some(r) = c.next_output(side, *t).report {
                            sent.push((*t, h, r.bytes().to_vec()));
                        }
                    }
                }
            }
            sent
        }

        fn rig() -> (Arc<Headset>, Controllers) {
            let headset = Arc::new(Headset::new());
            let c = Controllers::new(headset.clone());
            (headset, c)
        }

        #[test]
        fn without_a_calibration_the_hands_stay_as_they_were() {
            let (headset, c) = rig();
            let mut t = T0;
            let sent = run(&c, &headset, &mut t, 500);
            assert!(c.feed_lights(&light_report(1, None), t).is_none());
            assert_eq!(c.hands_status(), None);
            // The first report frees the trigger; no light command and no asking again.
            assert_eq!(sent.len(), 2);
            assert!(sent.iter().all(|(_, _, r)| r[22..37] == led_settings(None)));
            assert_eq!(c.next_output(Side::Left, t).due_ns, None);
            assert!(c.poses_at(t).iter().all(|p| p.is_none_or(|p| !p.placed)));
        }

        /// The light timing flashes each controller through its reports, a new command at most
        /// once a second; every report carries the newest one; the end turns each lit one off.
        #[test]
        fn the_lights_ride_in_the_reports_and_go_off_at_the_end() {
            let (headset, c) = rig();
            assert!(c.start_hands(calibration()));
            assert!(!c.start_hands(calibration()), "one at a time");
            let mut t = T0;
            let sent = run(&c, &headset, &mut t, 8_000);
            let mut newest: [Option<(i64, [u8; 15])>; 2] = [None; 2];
            let mut flashes = 0;
            for (at, h, r) in &sent {
                let led: [u8; 15] = r[22..37].try_into().unwrap();
                if led[0] == 0 || led == led_settings(None) {
                    continue;
                }
                match newest[*h] {
                    Some((_, before)) if before == led => {}
                    Some((when, _)) => {
                        assert!(
                            at - when >= 1_000 * MS,
                            "a command {} ms after the one before",
                            (at - when) / MS
                        );
                        newest[*h] = Some((*at, led));
                    }
                    None => newest[*h] = Some((*at, led)),
                }
                flashes += usize::from(led[0] == led_phase::PRESCAN);
            }
            // Nothing is ever seen here: the left is searched for, the right waits its turn.
            assert!(flashes > 0 && newest[0].is_some(), "{newest:?}");
            assert!(c
                .next_output(Side::Left, t)
                .due_ns
                .is_some_and(|d| d <= t + 100 * MS));

            c.end_hands();
            let sent = run(&c, &headset, &mut t, 2_500);
            assert_eq!(
                c.hands_status(),
                None,
                "the tracker goes once the offs went"
            );
            for h in (0..2).filter(|&h| newest[h].is_some()) {
                let last = sent.iter().rfind(|s| s.1 == h).unwrap();
                assert_eq!(last.2[22], led_phase::ALL_OFF);
                assert_ne!(last.2[23], newest[h].unwrap().1[1], "a command of its own");
            }
            // From then on, every report still carries the off.
            c.play(Side::Left, &pulse(1, 1.0, 100), t);
            let r = c.next_output(Side::Left, t).report.unwrap();
            assert_eq!(r.bytes()[22], led_phase::ALL_OFF);
        }

        /// The light commands a run sent each hand: when, and the LED part of the report.
        fn commands(sent: &[(i64, usize, Vec<u8>)], h: usize) -> Vec<(i64, [u8; 15])> {
            let mut out: Vec<(i64, [u8; 15])> = Vec::new();
            for (at, side, r) in sent.iter().filter(|s| s.1 == h) {
                let led: [u8; 15] = r[22..37].try_into().unwrap();
                if led != led_settings(None) && out.last().is_none_or(|l| l.1 != led) {
                    out.push((*at, led));
                }
                let _ = side;
            }
            out
        }

        /// Runs until a flash for the left hand is made and waits for its report.
        fn until_a_flash_waits(
            c: &Controllers,
            headset: &Headset,
            t: &mut i64,
            asked: [bool; 2],
        ) -> Sent {
            let mut sent = Vec::new();
            for _ in 0..3_000 {
                sent.extend(run_as(c, headset, t, 1, 20, asked, [true; 2]));
                if c.hands()[0].led_waiting.is_some() {
                    return sent;
                }
            }
            panic!("no flash was made");
        }

        /// The app asks every 20 ms and waits 1.5 s for the end. However long after its making the
        /// left hand's last flash was handed out, "off" is within a second and one ask of the end,
        /// also when the end comes right after the next flash was made. That one never goes.
        #[test]
        fn off_goes_within_a_second_of_the_end() {
            for lag in [10, 390, 590, 790, 970] {
                let (headset, c) = rig();
                assert!(c.start_hands(calibration()));
                let mut t = T0;
                // The right hand's asks make the left one's flash, which waits `lag` and up to one
                // ask more for the left hand's own.
                until_a_flash_waits(&c, &headset, &mut t, [false, true]);
                run_as(&c, &headset, &mut t, lag, 20, [false, true], [true; 2]);
                let mut sent = run_as(&c, &headset, &mut t, 21, 20, [true; 2], [true; 2]);
                assert_eq!(commands(&sent, 0).len(), 1, "{lag}");
                sent.extend(until_a_flash_waits(&c, &headset, &mut t, [true; 2]));

                let end = t;
                c.end_hands();
                sent.extend(run_as(
                    &c, &headset, &mut t, 1_500, 20, [true; 2], [true; 2],
                ));
                assert_eq!(c.hands_status(), None, "{lag}");
                let after: Vec<_> = (commands(&sent, 0).into_iter())
                    .filter(|(at, _)| *at > end)
                    .map(|(at, led)| ((at - end) / MS, led[0]))
                    .collect();
                assert_eq!(after.len(), 1, "one off and no flash, lag {lag}: {after:?}");
                assert_eq!(after[0].1, led_phase::ALL_OFF, "{lag}");
                assert!(
                    after[0].0 <= 1_020,
                    "lag {lag}: off after {} ms",
                    after[0].0
                );
            }
        }

        /// A controller whose input pauses can still take reports: a lit one gets its "off", and
        /// the placing runs until it did.
        #[test]
        fn a_silent_lit_controller_gets_its_off() {
            let (headset, c) = rig();
            assert!(c.start_hands(calibration()));
            let mut t = T0;
            let mut sent = run(&c, &headset, &mut t, 3_000);
            assert_eq!(commands(&sent, 0).last().unwrap().1[0], led_phase::PRESCAN);
            let quiet = [false, true];
            sent.extend(run_as(&c, &headset, &mut t, 600, 20, [true; 2], quiet));
            let end = t;
            c.end_hands();
            while c.hands_status().is_some() {
                assert!(t - end <= 1_020 * MS, "still runs");
                sent.extend(run_as(&c, &headset, &mut t, 1, 20, [true; 2], quiet));
            }
            let (at, led) = *commands(&sent, 0).last().unwrap();
            assert_eq!(led[0], led_phase::ALL_OFF, "ended without an off");
            assert!(at > end);
        }

        /// A controller that is detached while it is lit takes nothing: the end does not wait.
        #[test]
        fn a_detached_lit_controller_does_not_hold_the_end() {
            let (headset, c) = rig();
            assert!(c.start_hands(calibration()));
            let mut t = T0;
            let sent = run(&c, &headset, &mut t, 3_000);
            assert_eq!(commands(&sent, 0).last().unwrap().1[0], led_phase::PRESCAN);
            c.detach(Side::Left);
            c.end_hands();
            assert!(c.hands_status().is_some());
            run_as(&c, &headset, &mut t, 20, 20, [true; 2], [false, true]);
            assert_eq!(c.hands_status(), None);
        }

        /// An end and a new start keep the second between two commands to a controller, and
        /// the new start's first command has a number the controller did not see last.
        #[test]
        fn a_new_start_keeps_the_light_commands_apart() {
            let (headset, c) = rig();
            assert!(c.start_hands(calibration()));
            let mut t = T0;
            let mut sent = run(&c, &headset, &mut t, 6_000);
            c.end_hands();
            // Ends, then starts again the moment the tracker is gone.
            while c.hands_status().is_some() {
                sent.extend(run(&c, &headset, &mut t, 1));
            }
            assert!(c.start_hands(calibration()));
            sent.extend(run(&c, &headset, &mut t, 6_000));
            let left = commands(&sent, 0);
            assert!(left.len() >= 3, "{left:?}");
            for w in left.windows(2) {
                assert!(
                    w[1].0 - w[0].0 >= 1_000 * MS,
                    "{} ms apart",
                    (w[1].0 - w[0].0) / MS
                );
                assert_ne!(w[1].1[1], w[0].1[1], "the same number twice");
            }
        }

        /// Another headset's calibration places nothing, puts the lights out, and stays in the
        /// status until the app ends the placing.
        #[test]
        fn another_headset_stays_visible_until_the_end() {
            let (headset, c) = rig();
            assert!(c.start_hands(calibration()));
            let focal = calibration().cameras[0].factory[0] as f32;
            assert_eq!(
                c.feed_camera_calibration(&transfer(focal + 1.0)),
                Some(false)
            );
            let mut t = T0;
            let sent = run(&c, &headset, &mut t, 4_000);
            let flash = |r: &Vec<u8>| r[22] == led_phase::PRESCAN;
            assert!(
                !sent.iter().any(|s| flash(&s.2)),
                "no light for another headset"
            );
            let status = c.hands_status().expect("still there");
            assert_eq!(status.headset, Match::Foreign);
            assert_eq!(c.hands_placed(t), [false; 2]);
            c.end_hands();
            run(&c, &headset, &mut t, 1_500);
            assert_eq!(c.hands_status(), None);
        }

        /// A headset calibration that came before the placing started is known to it.
        #[test]
        fn a_calibration_that_came_first_is_kept() {
            let (_, c) = rig();
            let focal = calibration().cameras[0].factory[0] as f32;
            assert_eq!(c.feed_camera_calibration(&transfer(focal)), None);
            assert!(c.start_hands(calibration()));
            assert_eq!(c.hands_status().unwrap().headset, Match::Same);
        }

        /// Without a file the hands wait for the headset's camera calibration, with nothing lit, and
        /// take the motion calibration that came meanwhile.
        #[test]
        fn a_start_without_a_file_waits_for_the_headsets_cameras() {
            use crate::hands::tests::sensor_calibration;
            let (headset, c) = rig();
            assert!(c.learn_hands(None));
            assert!(
                !c.learn_hands(None) && !c.start_hands(calibration()),
                "one at a time"
            );
            let mut t = T0;
            let sent = run(&c, &headset, &mut t, 1_500);
            assert!(commands(&sent, 0).is_empty() && commands(&sent, 1).is_empty());
            assert_eq!(c.hands_status().unwrap().headset, Match::Unknown);
            assert!(c.tracking().is_none());
            let soon = |c: &Controllers| c.next_output(Side::Left, t).due_ns;
            assert_eq!(soon(&c), Some(t + 100 * MS));

            let own = Calibration {
                gyro_scale: [0.5; 3],
                ..Calibration::default()
            };
            c.hands()[1].calibration = Some(own);
            assert_eq!(c.take_cameras(factory()), Some(true));
            assert_eq!(c.hands_status().unwrap().headset, Match::Same);
            let made = c.tracking().unwrap();
            assert_eq!(sensor_calibration(&made, Side::Right), own);
            assert_eq!(c.take_cameras(factory()), Some(true));
            assert!(
                Arc::ptr_eq(&made, &c.tracking().unwrap()),
                "the same tracker"
            );
            // The controllers are lit from here on.
            let sent = run(&c, &headset, &mut t, 3_000);
            assert_eq!(commands(&sent, 0).last().unwrap().1[0], led_phase::PRESCAN);
            // Ended before another calibration comes, it is not made again.
            until_ended(&c, &headset, &mut t);
            assert_eq!(c.take_cameras(factory()), None);
            assert!(c.tracking().is_none());
        }

        /// A camera calibration no headset can have ends the waiting for good, and so does the app.
        #[test]
        fn a_start_without_a_file_ends_before_it_has_a_tracker() {
            let (_, c) = rig();
            let mut bad = factory();
            bad.links.clear();
            assert!(c.learn_hands(None));
            assert_eq!(c.take_cameras(bad.clone()), Some(false));
            assert_eq!(c.take_cameras(factory()), None);
            assert_eq!(c.hands_status().unwrap().headset, Match::Foreign);
            c.end_hands();
            assert_eq!(c.hands_status(), None);
            // A new start tries the newest one.
            assert!(c.learn_hands(None) && c.tracking().is_some());

            let (_, c) = rig();
            assert!(c.learn_hands(None));
            c.end_hands();
            assert_eq!(c.hands_status(), None);
            assert_eq!(c.take_cameras(factory()), None);
            assert_eq!(c.hands_status(), None);
        }

        /// A camera calibration that comes during a start is not missed, two of them make one
        /// tracker, and an end meanwhile leaves none that goes on.
        #[test]
        fn starts_ends_and_camera_calibrations_come_at_once() {
            for round in 0..400 {
                let (_, c) = rig();
                let ends = round % 2 == 1;
                if ends {
                    assert!(c.learn_hands(None));
                }
                let gate = std::sync::Barrier::new(3);
                let feed = || {
                    gate.wait();
                    c.take_cameras(factory());
                    c.tracking()
                };
                let made = std::thread::scope(|s| {
                    let feeds = [s.spawn(feed), s.spawn(feed)];
                    gate.wait();
                    if ends {
                        c.end_hands();
                    } else {
                        assert!(c.learn_hands(None));
                    }
                    feeds.map(|f| f.join().unwrap())
                });
                let now = c.tracking();
                for t in made.iter().chain([&now]).flatten() {
                    assert!(
                        ends || Arc::ptr_eq(t, now.as_ref().unwrap()),
                        "{round}: two"
                    );
                    assert_eq!(t.finishing(), ends, "round {round}");
                }
                assert!(ends || now.is_some(), "round {round}: missed");
            }
        }

        /// A hand asked for its report at any moment of a start is asked again within 100 ms, so its
        /// first light command waits no longer.
        #[test]
        fn a_start_never_loses_the_next_ask() {
            for round in 0..400 {
                let (_, c) = rig();
                assert!(c.learn_hands(None));
                let gate = std::sync::Barrier::new(2);
                std::thread::scope(|s| {
                    let maker = s.spawn(|| {
                        gate.wait();
                        c.take_cameras(factory());
                    });
                    gate.wait();
                    loop {
                        let made = maker.is_finished();
                        let due = c.next_output(Side::Left, T0).due_ns;
                        assert_eq!(due, Some(T0 + 100 * MS), "round {round}");
                        if made {
                            break;
                        }
                    }
                });
            }
        }

        /// Ends the placing and asks for reports until it did, whatever the learner's thread needs.
        fn until_ended(c: &Controllers, headset: &Headset, t: &mut i64) {
            c.end_hands();
            let from = std::time::Instant::now();
            while c.hands_status().is_some() {
                assert!(from.elapsed().as_secs() < 60, "it goes on");
                run(c, headset, t, 5);
            }
        }

        /// The tracker is let go only when the slot still holds it.
        #[test]
        fn only_the_tracker_that_ended_is_let_go() {
            let headset = Arc::new(Headset::new());
            let tracker =
                || Arc::new(crate::hands::Hands::new(headset.clone(), calibration()).unwrap());
            let (old, new) = (tracker(), tracker());
            let mut slot = Placing::Runs(new.clone());
            drop_if_same(&mut slot, &old);
            assert!(matches!(&slot, Placing::Runs(s) if Arc::ptr_eq(s, &new)));
            drop_if_same(&mut slot, &new);
            assert!(matches!(slot, Placing::Off));
        }

        /// A command waits a second after the one before, also one of a new placing, and goes
        /// under the next number: here 7 after 6, then 1 after 255.
        #[test]
        fn a_waiting_command_keeps_the_second_and_the_next_number() {
            let mut hand = Hand::new(Side::Left);
            let blink = |sequence| LedBlink {
                phase: led_phase::PRESCAN,
                sequence,
                period_id: 32,
                cycle_position: 0,
                cycle_length: 50_050_000,
            };
            hand.led = Some(blink(6));
            hand.led_sent_ns = Some(T0);
            hand.led_waiting = Some(blink(1));
            hand.take_waiting_led(T0 + 999 * MS);
            assert_eq!((hand.led.unwrap().sequence, hand.led_due), (6, false));
            hand.take_waiting_led(T0 + 1_000 * MS);
            assert_eq!(hand.led.unwrap().sequence, 7);
            assert_eq!((hand.led_due, hand.led_taken), (true, Some(1)));
            hand.led = Some(blink(255));
            (hand.led_waiting, hand.led_sent_ns) = (Some(blink(2)), None);
            hand.take_waiting_led(T0);
            assert_eq!(hand.led.unwrap().sequence, 1);
        }
    }
}
