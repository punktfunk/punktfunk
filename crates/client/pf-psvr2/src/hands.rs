//! [`Hands`]: the two Sense controllers placed by the headset's cameras, with the `pf_hands`
//! library (the `hands` feature) doing the solving.
//!
//! The headset finds the controllers' lights in each exposure of its four cameras and sends their
//! centres. [`Hands`] does what the library leaves to its caller: it puts every time on the
//! exposures' clock (a controller's report through the fastest arrivals of both devices and the
//! calibration's `motion_late_ns`), carries the headset's own pose to each exposure, moves each
//! light from the factory's lens formula onto the library's four-term lens, and feeds the library
//! in the order things arrive, under one lock. Everything from a device is checked first: a count
//! is bounded, a value finite, and a time that jumps 300 ms against its arrival starts over.
//!
//! A controller silent for [`SILENT_NS`] starts over, and so does the library with both hands:
//! it has no call for one hand, and straight lines over the gap would be wrong.
//!
//! A hand the cameras lost is carried on its motion for 250 ms by the library. After that its
//! place stays where the library last placed it, and its turn follows the motion sensor from the
//! turn it had there, until the cameras see it again.
//!
//! [`Calibration`] reads one headset's file. The file's `about` field names every unit and axis.

mod calibration;
mod sys;

use std::sync::{Arc, Mutex};

pub use calibration::{Calibration, CalibrationError};

use crate::headset::{lock, Headset};
use crate::light_timing::{Clock, Timing};
use crate::math::{Quat, Vec3};
use crate::sense::{self, Controller, InputReport, LedBlink, REPORT_ID_BLUETOOTH};
use crate::tracking::clock::VtsUnwrapper;
use crate::{
    calibration_entries, CameraCalibration, LightReport, Refused, Side, CAMERAS,
    CAMERA_CALIBRATION, SILENT_NS,
};

const MS: i64 = 1_000_000;
/// The exposures' clock starts 1 s in: the library takes a moment of 0 as never.
const ORIGIN_NS: i64 = 1_000 * MS;
/// A device time this far out of step with its arrival is a new clock.
const JUMP_NS: i64 = 300 * MS;
/// Light reports in a row out of step with the clock that start everything over.
const RESYNC_AFTER: u32 = 3;
/// The library takes at most this many lights a camera.
const MAX_LIGHTS: usize = 250;
/// A head pose is carried at most this far past the newest pose report.
const HEAD_CARRY_NS: f64 = 100e6;
/// No pose report within this of an exposure: the exposure is not solved.
const HEAD_STALE_NS: f64 = 500e6;
/// The library's place counts as the cameras' this long after its newest light and report.
const TRACKED_NS: i64 = 250 * MS;
/// The fastest arrivals are kept this long.
const CLOCK_WINDOW_NS: i64 = 30_000 * MS;

/// Where a hand is at one moment, in the head pose's tracking axes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// Metres: the middle of the controller's ring of lights.
    pub position: Vec3,
    /// Turns the controller's light frame into tracking axes.
    pub orientation: Quat,
    /// Turns the controller's motion sensor axes into tracking axes.
    pub sensor_orientation: Quat,
    /// m/s; zero while `tracked` is false.
    pub linear_velocity: Vec3,
    /// rad/s as an axis times its rate.
    pub angular_velocity: Vec3,
    /// The cameras placed it within the last 250 ms. False: the place is where they last did.
    pub tracked: bool,
}

/// What [`Hands::status`] says of one hand.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HandStatus {
    /// Exposures whose lights placed this hand.
    pub seen: u64,
    /// The newest of them, on the exposures' clock.
    pub seen_ns: Option<i64>,
    /// Times this hand's controller started over.
    pub restarts: u32,
    /// The delay after an exposure the controller's lights flash at, ms.
    pub light_delay_ms: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Status {
    /// Light reports solved.
    pub exposures: u64,
    /// The headset's own calibration is not the file's: nothing is placed.
    pub foreign: bool,
    pub hands: [HandStatus; 2],
}

/// The library's rig, from a calibration.
struct Rig {
    calibration: Calibration,
    cameras: [sys::Camera; 4],
    controllers: [sys::Controller; 2],
    camera0: Rigid,
    sensor_turn: [Quat; 2],
}

impl Rig {
    fn new(calibration: Calibration) -> Rig {
        let place = |p: &calibration::Place| Rigid {
            p: p.position,
            q: p.orientation,
        };
        let camera0 = place(&calibration.cameras[0].in_head);
        let cameras = std::array::from_fn(|c| {
            let cam = &calibration.cameras[c];
            let k = cam.lens.map(|v| v as f32);
            sys::Camera {
                fx: k[0],
                fy: k[1],
                cx: k[2],
                cy: k[3],
                kb4: [k[4], k[5], k[6], k[7]],
                width: cam.size[0] as i32,
                height: cam.size[1] as i32,
                // The library takes the cameras in camera 0's frame, and camera 0 as the head.
                in_head: camera0.inverse().compose(place(&cam.in_head)).into_sys(),
            }
        });
        let controllers = std::array::from_fn(|h| {
            let c = &calibration.controllers[h];
            sys::Controller {
                leds: c.lights.map(|l| sys::Led {
                    position: [l[0], l[1], l[2]].map(|v| v as f32),
                    normal: [l[3], l[4], l[5]].map(|v| v as f32),
                }),
                imu_turn: c.sensor_turn.map(|v| v as f32),
                imu_place: c.sensor_place.map(|v| v as f32),
                accel_end: c.accel_end.map(|v| v as f32),
            }
        });
        let sensor_turn = calibration.controllers.each_ref().map(|c| {
            let [x, y, z, w] = c.sensor_turn.map(|v| v as f32);
            Quat { w, x, y, z }.normalized()
        });
        Rig {
            calibration,
            cameras,
            controllers,
            camera0,
            sensor_turn,
        }
    }

    fn tracker(&self) -> Option<sys::Tracker> {
        let [left, right] = &self.controllers;
        let mut t = sys::Tracker::new(&self.cameras, left, right)?;
        for (side, c) in self.calibration.controllers.iter().enumerate() {
            t.lever(side, &c.lever.map(|v| v as f32));
        }
        Some(t)
    }

    /// Each camera's lights: centres moved onto the four-term lens, at most [`MAX_LIGHTS`]. A
    /// centre half a picture or more outside it is no light.
    fn lights(&self, report: &LightReport) -> [Vec<sys::Light>; 4] {
        std::array::from_fn(|c| {
            let cam = &self.calibration.cameras[c];
            let size = cam.size.map(f64::from);
            report
                .lights(c)
                .filter_map(|l| {
                    // The light's brightness, and its sums along x and y: a record is 36 bytes.
                    let word = |o: usize| {
                        let b = [l.raw[o], l.raw[o + 1], l.raw[o + 2], l.raw[o + 3]];
                        f64::from(u32::from_le_bytes(b))
                    };
                    let sum = word(13).max(1.0);
                    let px = [
                        f64::from(l.left) + word(17) / sum,
                        f64::from(l.top) + word(21) / sum,
                    ];
                    let inside = (0..2).all(|i| (-size[i] / 2.0..=size[i] * 1.5).contains(&px[i]));
                    let moved = calibration::move_light(&cam.factory, &cam.moved_onto, px);
                    let sane = moved.iter().all(|v| v.is_finite() && v.abs() < 1e4);
                    (inside && sane).then(|| sys::Light {
                        x: moved[0] as f32,
                        y: moved[1] as f32,
                    })
                })
                .take(MAX_LIGHTS)
                .collect()
        })
    }
}

/// The place where the library last placed a hand, and what turns the controller's own
/// orientation into the library's there.
#[derive(Debug, Clone, Copy)]
struct Held {
    position: Vec3,
    align: Quat,
}

struct HandState {
    sense: Controller,
    calibration: sense::Calibration,
    clock: Clock,
    /// The motion sensor's clock, without its wraps.
    ticks: Option<i64>,
    heard_ns: Option<i64>,
    /// The newest report given to the library, on the exposures' clock.
    given_ns: Option<i64>,
    held: Option<Held>,
    status: HandStatus,
}

impl HandState {
    fn new(side: Side, calibration: sense::Calibration, status: HandStatus) -> HandState {
        let mut sense = Controller::new(side);
        sense.set_calibration(calibration);
        HandState {
            sense,
            calibration,
            clock: Clock::new(CLOCK_WINDOW_NS, 1),
            ticks: None,
            heard_ns: None,
            given_ns: None,
            held: None,
            status,
        }
    }
}

struct State {
    rig: Rig,
    tracker: Option<sys::Tracker>,
    vts: VtsUnwrapper,
    /// The headset's clock against the arrivals of its light reports.
    exposures: Clock,
    out_of_step: u32,
    newest_ns: Option<i64>,
    hands: [HandState; 2],
    status: Status,
}

impl State {
    /// A new library: both hands start over in it.
    fn new_tracker(&mut self) {
        self.tracker = None;
        self.tracker = self.rig.tracker();
        for hand in &mut self.hands {
            (hand.given_ns, hand.status.seen_ns) = (None, None);
        }
    }

    /// The headset's clock jumped: everything starts over but the controllers' clocks.
    fn restart(&mut self) {
        (self.vts, self.exposures) = (VtsUnwrapper::default(), Clock::new(CLOCK_WINDOW_NS, 1));
        (self.out_of_step, self.newest_ns) = (0, None);
        self.new_tracker();
    }

    /// One controller starts over, with the calibration it had.
    fn restart_hand(&mut self, side: Side) {
        let hand = &mut self.hands[side as usize];
        let status = HandStatus {
            restarts: hand.status.restarts + 1,
            ..hand.status
        };
        *hand = HandState::new(side, hand.calibration, status);
        self.new_tracker();
    }

    /// Counts the exposures a hand was placed by.
    fn count_seen(&mut self) {
        let (Some(t), Some(at)) = (&self.tracker, self.newest_ns) else {
            return;
        };
        for (side, hand) in self.hands.iter_mut().enumerate() {
            let seen = t.pose(side, at).map(|h| h.seen_ns).filter(|&ns| ns > 0);
            if seen.is_some() && seen != hand.status.seen_ns {
                hand.status.seen += 1;
                hand.status.seen_ns = seen;
            }
        }
    }
}

/// Both controllers placed by the cameras of one headset. Feed it from any thread but a real-time
/// one: a light report takes as long as the library solves it, up to about 12 ms.
pub struct Hands {
    headset: Arc<Headset>,
    timing: Mutex<Lights>,
    state: Mutex<State>,
}

/// The controllers' light timing, which controller it was told is gone, and whether it ends.
struct Lights {
    timing: Timing,
    gone: [bool; 2],
    ending: bool,
}

impl Lights {
    fn finish(&mut self) {
        self.timing.finish();
        self.ending = true;
    }
}

impl Hands {
    /// `None` when the library refuses the calibration's rig.
    pub fn new(headset: Arc<Headset>, calibration: Calibration) -> Option<Hands> {
        let rig = Rig::new(calibration);
        let tracker = Some(rig.tracker()?);
        let hand =
            |side| HandState::new(side, sense::Calibration::default(), HandStatus::default());
        Some(Hands {
            headset,
            timing: Mutex::new(Lights {
                timing: Timing::default(),
                gone: [false; 2],
                ending: false,
            }),
            state: Mutex::new(State {
                rig,
                tracker,
                vts: VtsUnwrapper::default(),
                exposures: Clock::new(CLOCK_WINDOW_NS, 1),
                out_of_step: 0,
                newest_ns: None,
                hands: [hand(Side::Left), hand(Side::Right)],
                status: Status::default(),
            }),
        })
    }

    /// Takes one light report (interface 8, bulk `0x89`) that arrived at `arrival_ns`.
    pub fn lights(&self, packet: &[u8], arrival_ns: i64) -> Result<(), Refused> {
        let report = LightReport::parse(packet)?;
        let view = self.headset.hand_view();
        {
            let timing = &mut lock(&self.timing).timing;
            if let Some((us, at)) = view.motion {
                timing.motion(us, at);
            }
            let lights = (0..CAMERAS).map(|c| report.count(c)).sum();
            timing.exposure(lights, report.time_us(), arrival_ns);
        }
        let mut guard = lock(&self.state);
        let st = &mut *guard;
        if st.status.foreign {
            return Ok(());
        }
        let time_us = report.time_us();
        let mut vts_ns = st.vts.unwrap_ns(time_us);
        let out_of_step = |least: i64, vts_ns: i64| (arrival_ns - vts_ns - least).abs() > JUMP_NS;
        if st
            .exposures
            .fastest()
            .is_some_and(|least| out_of_step(least, vts_ns))
        {
            st.out_of_step += 1;
            if st.out_of_step < RESYNC_AFTER {
                return Err(Refused::OutOfStep);
            }
            st.restart();
            vts_ns = st.vts.unwrap_ns(time_us);
        }
        st.out_of_step = 0;
        let t = vts_ns + ORIGIN_NS;
        if st.newest_ns.is_some_and(|newest| t <= newest) {
            return Err(Refused::OutOfOrder);
        }
        st.exposures.take(vts_ns, arrival_ns);
        st.newest_ns = Some(t);
        let late = st.rig.calibration.head_late_ns;
        let Some(head) = head_at(&view.poses, time_us, late) else {
            return Ok(());
        };
        let lights = st.rig.lights(&report);
        let head = head.compose(st.rig.camera0).into_sys();
        let Some(tracker) = &mut st.tracker else {
            return Ok(());
        };
        tracker.lights(t, head, &lights);
        st.status.exposures += 1;
        st.count_seen();
        Ok(())
    }

    /// Takes one transfer from the camera calibration endpoint (interface 10, bulk `0x8B`).
    /// `Some(false)` when its camera calibration is not the one the file was made for: from then
    /// on nothing is placed. `None` when it holds no camera calibration.
    pub fn camera_calibration(&self, transfer: &[u8]) -> Option<bool> {
        let found = calibration_entries(transfer)
            .filter(|(kind, _)| *kind == CAMERA_CALIBRATION)
            .find_map(|(_, bytes)| CameraCalibration::parse(bytes).ok())?;
        let mut st = lock(&self.state);
        let same = st.rig.calibration.is_of(&found);
        if !same {
            st.status.foreign = true;
            st.tracker = None;
            lock(&self.timing).finish();
        }
        Some(same)
    }

    /// Takes the two halves of a controller's motion calibration, as
    /// [`Controllers::calibrate`](crate::Controllers::calibrate) does.
    pub fn calibrate(&self, side: Side, first: &[u8], second: &[u8]) -> bool {
        let Some(c) = sense::Calibration::parse(first, second) else {
            return false;
        };
        let hand = &mut lock(&self.state).hands[side as usize];
        hand.calibration = c;
        hand.sense.set_calibration(c);
        true
    }

    /// Takes one input report of a controller, report id first, that arrived at `arrival_ns`. A
    /// controller on a cable is not placed: its lights stay off.
    pub fn motion(&self, side: Side, report: &[u8], arrival_ns: i64) {
        if report.first() != Some(&REPORT_ID_BLUETOOTH) {
            return;
        }
        let Ok(input) = InputReport::parse(side, report) else {
            return;
        };
        {
            let mut lights = lock(&self.timing);
            lights.timing.heard(side, input.device_ticks, arrival_ns);
            lights.gone[side as usize] = false;
        }
        let mut guard = lock(&self.state);
        let st = &mut *guard;
        let i = side as usize;
        if st.hands[i]
            .heard_ns
            .is_some_and(|h| arrival_ns - h >= SILENT_NS)
        {
            st.restart_hand(side);
        }
        let unwrap = |before: Option<i64>| match before {
            Some(t) => t + i64::from(input.imu_ticks.wrapping_sub(t as u32) as i32),
            None => i64::from(input.imu_ticks),
        };
        let mut ticks = unwrap(st.hands[i].ticks);
        let jumped = |hand: &HandState, ticks: i64| {
            let way = arrival_ns - ticks * 1000 / 3;
            hand.clock
                .fastest()
                .is_some_and(|least| (way - least).abs() > JUMP_NS)
        };
        if jumped(&st.hands[i], ticks) {
            st.restart_hand(side);
            ticks = unwrap(None);
        }
        let hand = &mut st.hands[i];
        let device_ns = ticks * 1000 / 3;
        hand.ticks = Some(ticks);
        hand.clock.take(device_ns, arrival_ns);
        hand.heard_ns = Some(arrival_ns);
        if hand.sense.ingest_at(report, arrival_ns).is_err() || !hand.sense.is_settled() {
            return;
        }
        let c = hand.calibration;
        let accel: [f32; 3] = std::array::from_fn(|k| {
            (f32::from(input.accel_raw[k]) - c.accel_bias[k]) * c.accel_scale[k]
        });
        let gyro: [f32; 3] = std::array::from_fn(|k| {
            (f32::from(input.gyro_raw[k]) - c.gyro_bias[k]) * c.gyro_scale[k]
        });
        let own = hand.sense.orientation();
        let turn = [own.x, own.y, own.z, own.w];
        let (Some(cameras), Some(controller)) = (st.exposures.fastest(), hand.clock.fastest())
        else {
            return;
        };
        if !accel
            .iter()
            .chain(&gyro)
            .chain(&turn)
            .all(|v| v.is_finite())
        {
            return;
        }
        let late = st.rig.calibration.controllers[i].motion_late_ns.round() as i64;
        let t = device_ns + controller - cameras + ORIGIN_NS - late;
        if hand.given_ns.is_some_and(|given| t <= given) {
            return;
        }
        hand.given_ns = Some(t);
        let Some(tracker) = &mut st.tracker else {
            return;
        };
        tracker.motion(i, t, &gyro, &accel, &turn);
        st.count_seen();
        // Where the library has the hand now, and how the controller's own turn maps onto it.
        let hand = &st.hands[i];
        let fresh = recent(t, hand.status.seen_ns, Some(t));
        let solved = st.tracker.as_ref().and_then(|tracker| tracker.pose(i, t));
        if let Some(h) = solved.filter(|h| fresh && placed(h)) {
            let light = from_xyzw(h.orientation);
            let align = (light * st.rig.sensor_turn[i] * own.conjugate()).normalized();
            st.hands[i].held = Some(Held {
                position: h.position,
                align,
            });
        }
    }

    /// `arrival_ns` on the exposures' clock; `None` before the first light report.
    pub fn exposure_clock(&self, arrival_ns: i64) -> Option<i64> {
        let least = lock(&self.state).exposures.fastest()?;
        Some(arrival_ns - least + ORIGIN_NS)
    }

    /// Where `side` is at `at_ns` on the exposures' clock. `None` while the cameras never placed
    /// it, after its controller fell silent, and for a foreign headset.
    pub fn place(&self, side: Side, at_ns: i64) -> Option<Place> {
        let st = lock(&self.state);
        let i = side as usize;
        let hand = &st.hands[i];
        if st.status.foreign || hand.heard_ns.is_none() {
            return None;
        }
        let solved = st.tracker.as_ref().and_then(|t| t.pose(i, at_ns));
        let recent = recent(at_ns, hand.status.seen_ns, hand.given_ns);
        let own = (hand.sense.orientation(), hand.sense.angular_velocity());
        choose(
            solved.filter(|_| recent),
            hand.held,
            own,
            st.rig.sensor_turn[i],
        )
    }

    /// Where `side` is at `arrival_ns`, on the clock of the arrivals.
    pub fn place_at(&self, side: Side, arrival_ns: i64) -> Option<Place> {
        self.place(side, self.exposure_clock(arrival_ns)?)
    }

    /// The light commands to put into the controllers' output reports now. Call it often: the
    /// second between two commands to one controller is kept here.
    pub fn due(&self, now_ns: i64) -> Vec<(Side, LedBlink)> {
        let heard = lock(&self.state).hands.each_ref().map(|h| h.heard_ns);
        let mut lights = lock(&self.timing);
        for (side, heard) in [Side::Left, Side::Right].into_iter().zip(heard) {
            let silent = heard.is_some_and(|h| now_ns - h >= SILENT_NS);
            if silent && !std::mem::replace(&mut lights.gone[side as usize], true) {
                lights.timing.gone(side);
            }
        }
        lights.timing.due(now_ns)
    }

    /// The controller took the light command numbered `sequence`.
    pub fn taken(&self, side: Side, sequence: u8, at_ns: i64) {
        lock(&self.timing).timing.taken(side, sequence, at_ns);
    }

    /// The controller in `side` is gone.
    pub fn gone(&self, side: Side) {
        let mut lights = lock(&self.timing);
        lights.timing.gone(side);
        lights.gone[side as usize] = true;
    }

    /// From now on only "off" goes to each controller that may be lit.
    pub fn finish(&self) {
        lock(&self.timing).finish();
    }

    /// [`Hands::finish`] was called, and every "off" went that may go.
    pub fn finished(&self, now_ns: i64) -> bool {
        let lights = lock(&self.timing);
        lights.ending && lights.timing.finished(now_ns)
    }

    pub fn status(&self) -> Status {
        let mut status = {
            let st = lock(&self.state);
            Status {
                hands: st.hands.each_ref().map(|h| h.status),
                ..st.status
            }
        };
        let timing = &lock(&self.timing).timing;
        for (hand, side) in status.hands.iter_mut().zip([Side::Left, Side::Right]) {
            hand.light_delay_ms = timing.delay_ms(side);
        }
        status
    }
}

/// The library's place while it has one from recent lights, else the place where it last had
/// one, turned since by the controller's own orientation and rate (`own`). `turn` takes the
/// motion sensor's axes into the light frame.
fn choose(
    solved: Option<sys::Hand>,
    held: Option<Held>,
    own: (Quat, Vec3),
    turn: Quat,
) -> Option<Place> {
    if let Some(h) = solved.filter(placed) {
        let orientation = from_xyzw(h.orientation);
        return Some(Place {
            position: h.position,
            orientation,
            sensor_orientation: (orientation * turn).normalized(),
            linear_velocity: h.velocity,
            angular_velocity: h.angular_velocity,
            tracked: true,
        });
    }
    let held = held?;
    let sensor = (held.align * own.0).normalized();
    Some(Place {
        position: held.position,
        orientation: (sensor * turn.conjugate()).normalized(),
        sensor_orientation: sensor,
        linear_velocity: [0.0; 3],
        angular_velocity: sensor.rotate(own.1),
        tracked: false,
    })
}

/// The newest light that placed a hand and its newest report both lie within 250 ms before
/// `at_ns`. The library's own flags say so too, but its newest light and report are kept here.
fn recent(at_ns: i64, seen_ns: Option<i64>, given_ns: Option<i64>) -> bool {
    let fresh = |ns: Option<i64>| ns.is_some_and(|ns| at_ns - ns <= TRACKED_NS);
    fresh(seen_ns) && fresh(given_ns)
}

/// The library has a place for the hand, from lights within the last 250 ms.
fn placed(h: &sys::Hand) -> bool {
    let finite = h
        .position
        .iter()
        .chain(&h.orientation)
        .chain(&h.velocity)
        .chain(&h.angular_velocity);
    h.place_valid && h.place_tracked && finite.into_iter().all(|v| v.is_finite())
}

fn from_xyzw(q: [f32; 4]) -> Quat {
    Quat {
        w: q[3],
        x: q[0],
        y: q[1],
        z: q[2],
    }
    .normalized()
}

/// The head's pose at an exposure, from the pose reports that arrived before its lights: between
/// the two around it, or carried on from the newest two, at most [`HEAD_CARRY_NS`] past the newest.
/// A pose report stamped `late_ns` after an exposure belongs to it.
fn head_at(poses: &[(u32, crate::math::Pose)], exposure_us: u32, late_ns: f64) -> Option<Rigid> {
    let own: Vec<f64> = poses
        .iter()
        .map(|(us, _)| f64::from(us.wrapping_sub(exposure_us) as i32) * 1e3 - late_ns)
        .collect();
    let n = own.len();
    if n < 2 || own[n - 1] < -HEAD_STALE_NS || own[0] > HEAD_STALE_NS {
        return None;
    }
    let b = own
        .iter()
        .position(|&o| o >= 0.0)
        .unwrap_or(n)
        .clamp(1, n - 1);
    let a = b - 1;
    let step = (own[b] - own[a]).max(1e6);
    let part = (-own[a]).min(step + HEAD_CARRY_NS) / step;
    let (pa, pb) = (Rigid::from(poses[a].1), Rigid::from(poses[b].1));
    let turn = qmul(
        from_rotvec(rotvec(qmul(pb.q, conj(pa.q))).map(|v| v * part)),
        pa.q,
    );
    let place = std::array::from_fn(|k| pa.p[k] + part * (pb.p[k] - pa.p[k]));
    Some(Rigid { p: place, q: turn })
}

/// A rigid transform in f64: rotate by `q` (x, y, z, w), then move by `p`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rigid {
    p: [f64; 3],
    q: [f64; 4],
}

impl From<crate::math::Pose> for Rigid {
    fn from(pose: crate::math::Pose) -> Rigid {
        let o = pose.orientation;
        Rigid {
            p: pose.position.map(f64::from),
            q: [o.x, o.y, o.z, o.w].map(f64::from),
        }
    }
}

impl Rigid {
    fn compose(self, inner: Rigid) -> Rigid {
        let moved = rotate(self.q, inner.p);
        Rigid {
            p: std::array::from_fn(|k| self.p[k] + moved[k]),
            q: qmul(self.q, inner.q),
        }
    }

    fn inverse(self) -> Rigid {
        let q = conj(self.q);
        Rigid {
            p: rotate(q, self.p).map(|v| -v),
            q,
        }
    }

    fn into_sys(self) -> sys::Pose {
        sys::Pose {
            position: self.p.map(|v| v as f32),
            orientation: self.q.map(|v| v as f32),
        }
    }
}

fn qmul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

fn conj(q: [f64; 4]) -> [f64; 4] {
    [-q[0], -q[1], -q[2], q[3]]
}

fn rotate(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let r = qmul(qmul(q, [v[0], v[1], v[2], 0.0]), conj(q));
    [r[0], r[1], r[2]]
}

/// The turn as an axis times its angle, the short way round.
fn rotvec(q: [f64; 4]) -> [f64; 3] {
    let q = if q[3] < 0.0 { q.map(|v| -v) } else { q };
    let s = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt();
    let k = if s < 1e-12 {
        2.0
    } else {
        2.0 * s.atan2(q[3]) / s
    };
    [q[0] * k, q[1] * k, q[2] * k]
}

fn from_rotvec(v: [f64; 3]) -> [f64; 4] {
    let angle = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let k = if angle < 1e-12 {
        0.5
    } else {
        (angle / 2.0).sin() / angle
    };
    [v[0] * k, v[1] * k, v[2] * k, (angle / 2.0).cos()]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sense::crc32;

    pub(crate) const T0: i64 = 1_000_000_000_000;

    pub(crate) fn calibration() -> Calibration {
        Calibration::parse(&calibration::tests::file(|_| {})).unwrap()
    }

    /// A Bluetooth report of a controller at rest, its motion sensor at `ticks` and its clock at
    /// `device`, thirds of a microsecond.
    pub(crate) fn sense_report(n: u32, ticks: u32, device: u32) -> [u8; 78] {
        let mut b = [0u8; 78];
        b[0] = REPORT_ID_BLUETOOTH;
        b[2..4].copy_from_slice(&[128, 128]);
        b[13..17].copy_from_slice(&n.to_le_bytes());
        for (k, g) in [0i16, 2630, 3120].into_iter().enumerate() {
            b[23 + k * 2..25 + k * 2].copy_from_slice(&g.to_le_bytes());
        }
        b[29..33].copy_from_slice(&ticks.to_le_bytes());
        b[49..53].copy_from_slice(&device.to_le_bytes());
        let crc = crc32(&[0xA1], &b[..74]);
        b[74..].copy_from_slice(&crc.to_le_bytes());
        b
    }

    /// A light report of an exposure at `time_us`, with one light in camera 0 whose box starts
    /// at `left`.
    pub(crate) fn light_report(time_us: u32, left: Option<u16>) -> Vec<u8> {
        let mut b = vec![0; crate::LIGHT_REPORT_SIZE];
        b[..2].copy_from_slice(b"LD");
        b[8..12].copy_from_slice(&time_us.to_le_bytes());
        if let Some(left) = left {
            b[64] = 1;
            let light = 64 + 3;
            b[light + 5..light + 7].copy_from_slice(&left.to_le_bytes());
            b[light + 9..light + 11].copy_from_slice(&200u16.to_le_bytes());
            b[light + 13..light + 17].copy_from_slice(&4u32.to_le_bytes());
        }
        b
    }

    fn hands() -> Hands {
        Hands::new(Arc::new(Headset::new()), calibration()).unwrap()
    }

    /// Feeds `n` reports of `side` 15 ms apart from `at`; the time after the last.
    fn reports(h: &Hands, side: Side, at: i64, n: u32) -> i64 {
        let mut t = at;
        for k in 0..n {
            let ticks = (t / 1000 * 3) as u32;
            h.motion(side, &sense_report(k, ticks, ticks), t);
            t += 15 * MS;
        }
        t
    }

    #[test]
    fn a_silent_controller_starts_over() {
        let h = hands();
        let t = reports(&h, Side::Left, T0, 60);
        // 400 ms of silence is a gap, 500 ms a new start.
        let t = reports(&h, Side::Left, t + 400 * MS, 10);
        assert_eq!(h.status().hands[0].restarts, 0);
        reports(&h, Side::Left, t + SILENT_NS, 10);
        assert_eq!(h.status().hands.map(|s| s.restarts), [1, 0]);
    }

    #[test]
    fn a_controller_clock_that_jumps_starts_over() {
        let h = hands();
        let t = reports(&h, Side::Right, T0, 30);
        let ticks = ((t / 1000 * 3) as u32).wrapping_add(30_000_000);
        h.motion(Side::Right, &sense_report(31, ticks, ticks), t);
        assert_eq!(h.status().hands.map(|s| s.restarts), [0, 1]);
    }

    /// One light report out of step is refused, three in a row are a new clock; one older than
    /// the newest is refused.
    #[test]
    fn a_headset_clock_that_jumps_starts_over() {
        let h = hands();
        let (us, t) = (5_000_000u32, T0);
        assert!(h.lights(&light_report(us, None), t).is_ok());
        assert_eq!(
            h.lights(&light_report(us - 16_683, None), t + 17 * MS),
            Err(Refused::OutOfOrder)
        );
        let later = us + 2_000_000;
        for k in 0..2 {
            let out = h.lights(
                &light_report(later + k * 16_683, None),
                t + 17 * MS * (i64::from(k) + 1),
            );
            assert_eq!(out, Err(Refused::OutOfStep));
        }
        assert!(h
            .lights(&light_report(later + 2 * 16_683, None), t + 51 * MS)
            .is_ok());
        assert_eq!(
            h.exposure_clock(t + 51 * MS),
            Some(i64::from(later + 2 * 16_683) * 1000 + ORIGIN_NS)
        );
    }

    /// A centre far outside the picture is no light; one inside is moved and given.
    #[test]
    fn a_light_far_outside_the_picture_is_left_out() {
        let rig = Rig::new(calibration());
        for (left, count) in [(Some(100), 1), (Some(6_000), 0), (None, 0)] {
            let packet = light_report(1, left);
            let lights = rig.lights(&LightReport::parse(&packet).unwrap());
            assert_eq!(lights[0].len(), count, "{left:?}");
            assert!(lights[0].iter().all(|l| l.x.is_finite() && l.y.is_finite()));
        }
    }

    fn hand(x: f32) -> sys::Hand {
        sys::Hand {
            position: [x, 1.0, -0.4],
            orientation: [0.0, 0.0, 0.0, 1.0],
            velocity: [1.0, 0.0, 0.0],
            angular_velocity: [0.0; 3],
            place_valid: true,
            place_tracked: true,
            turn_tracked: true,
            seen_ns: 1,
        }
    }

    /// While the library has a recent place it is given; without one, the place it last had,
    /// still, turned by the controller's own orientation since.
    #[test]
    fn a_lost_hand_stays_where_it_was_last_placed() {
        let turn = Quat::from_axis_angle([1.0, 0.0, 0.0], -0.877);
        let own = Quat::IDENTITY;
        let held = Held {
            position: [0.3, 1.1, -0.5],
            align: (Quat::IDENTITY * turn * own.conjugate()).normalized(),
        };
        let p = choose(Some(hand(0.2)), Some(held), (own, [0.0; 3]), turn).unwrap();
        assert!(p.tracked && p.position == [0.2, 1.0, -0.4] && p.linear_velocity[0] == 1.0);
        // Lost: the place stays, the turn follows the controller's own one.
        let turned = Quat::from_axis_angle([0.0, 1.0, 0.0], 0.5);
        let p = choose(None, Some(held), (turned, [0.0, 2.0, 0.0]), turn).unwrap();
        assert!(!p.tracked && p.position == held.position && p.linear_velocity == [0.0; 3]);
        assert!(p.sensor_orientation.angle_to(held.align * turned) < 1e-5);
        let rate = (held.align * turned).rotate([0.0, 2.0, 0.0]);
        assert!((0..3).all(|k| (p.angular_velocity[k] - rate[k]).abs() < 1e-5));
        // The library's place that is not recent, or not a place, is not taken either.
        let stale = sys::Hand {
            place_tracked: false,
            ..hand(0.2)
        };
        assert!(
            !choose(Some(stale), Some(held), (own, [0.0; 3]), turn)
                .unwrap()
                .tracked
        );
        assert_eq!(choose(None, None, (own, [0.0; 3]), turn), None);
    }

    /// A hand whose newest light or report is over 250 ms old is not placed by the library.
    #[test]
    fn a_place_needs_a_recent_light_and_report() {
        let at = T0;
        assert!(recent(at, Some(at - 250 * MS), Some(at - 10 * MS)));
        assert!(!recent(at, Some(at - 251 * MS), Some(at)));
        assert!(!recent(at, Some(at), Some(at - 251 * MS)));
        assert!(!recent(at, None, Some(at)) && !recent(at, Some(at), None));
    }

    #[test]
    fn a_place_that_is_not_finite_is_not_taken() {
        for bad in [f32::NAN, f32::INFINITY] {
            let mut h = hand(0.2);
            h.velocity[2] = bad;
            assert!(!placed(&h));
            h = hand(bad);
            assert!(!placed(&h));
        }
        assert!(placed(&hand(0.2)));
    }

    #[test]
    fn a_calibration_of_another_headset_stops_the_placing() {
        let h = hands();
        assert_eq!(h.camera_calibration(b"not a transfer"), None);
        let mut block = vec![0u8; 24 + 4 * 228];
        block[..4].copy_from_slice(b"SIE\x01");
        let size = block.len() as u16;
        block[4..6].copy_from_slice(&size.to_le_bytes());
        block[15] = 4;
        let mut transfer = vec![0u8; 32 + 12];
        transfer[..4].copy_from_slice(b"VD\x00\x02");
        transfer[8] = 1;
        transfer[32..34].copy_from_slice(&CAMERA_CALIBRATION.to_le_bytes());
        transfer[36..40].copy_from_slice(&(block.len() as u32).to_le_bytes());
        transfer[40..44].copy_from_slice(&44u32.to_le_bytes());
        transfer.extend(&block);
        let len = transfer.len() as u32;
        transfer[4..8].copy_from_slice(&len.to_le_bytes());
        assert_eq!(h.camera_calibration(&transfer), Some(false));
        assert!(h.status().foreign);
        reports(&h, Side::Left, T0, 3);
        assert_eq!(h.place(Side::Left, T0), None);
    }

    #[test]
    fn head_poses_are_carried_to_the_exposure() {
        let at = |x: f32, us: u32| {
            let p = crate::math::Pose {
                position: [x, 1.6, 0.0],
                orientation: Quat::IDENTITY,
            };
            (us, p)
        };
        let poses = [at(0.0, 1_000), at(0.1, 17_000)];
        // Between the two, past the newest, and no further than 100 ms past it.
        let x = |us: u32| head_at(&poses, us, 0.0).unwrap().p[0];
        assert!((x(9_000) - 0.05).abs() < 1e-6);
        assert!((x(25_000) - 0.15).abs() < 1e-6);
        assert!((x(500_000) - x(117_000)).abs() < 1e-9);
        assert!(head_at(&poses, 800_000, 0.0).is_none());
        assert!(head_at(&poses[..1], 9_000, 0.0).is_none());
        // A pose stamped 8 ms after the exposure belongs to it.
        assert!((head_at(&poses, 9_000, 8e6).unwrap().p[0] - 0.1).abs() < 1e-6);
    }
}
