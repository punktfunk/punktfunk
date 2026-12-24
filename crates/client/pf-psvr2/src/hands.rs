//! [`Hands`]: the two Sense controllers placed by the headset's cameras, with the `pf_hands`
//! library (the `hands` feature) doing the solving.
//!
//! The headset finds the controllers' lights in each exposure of its four cameras. [`Hands`]
//! does what the library leaves to its caller: it puts every time on the exposures' clock,
//! carries the head's pose to each exposure, moves each light from the factory's lens formula
//! onto the library's four-term lens, and feeds the library in arrival order. Every value from a
//! device is checked first.
//!
//! The cameras' places come from a calibration file made for one headset ([`Hands::new`]), or are
//! learned from the lights while the player plays and kept for the next start
//! ([`Hands::of_headset`]). Until they are known no hand is placed. A hand the cameras lost is
//! carried on its motion for 250 ms by the library; then its place stays, and its turn follows the
//! motion sensor, until the cameras see it again. From there it glides to its place ([`Glide`]).
//!
//! Locks: the solver's state is held through a solve: at most 15 ms of work, and up to 134 ms
//! measured at low priority on a loaded Mac. So a controller report is queued for whoever holds the
//! solver next, and [`Hands::place_at`] answers from the newest place while the solver is busy.
//! Under the solver's lock the queue's, the answers' or the timing's is taken, never the other way
//! round. The learner's thread shares one mutex with [`Hands::lights`], held with no other.

mod calibration;
mod learn;
mod learner_thread;
mod light_log;
mod light_table;
mod of_headset;
mod stored_rig;
mod sys;
mod tracking_log;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

pub use calibration::{Calibration, CalibrationError};
pub(crate) use learn::RecordingLearner;
use learner_thread::{Exposure, LearnerThread, NewRig};
use of_headset::{FactoryRig, Mount, KEPT_FROM, TURN_STEP};

use crate::headset::{lock, Headset};
use crate::light_timing::{Burst, Clock, Timing};
use crate::math::{add, scale, sub, Quat, Vec3};
use crate::sense::{self, Controller, InputReport, LedBlink, REPORT_ID_BLUETOOTH};
use crate::tracking::clock::VtsUnwrapper;
use crate::{
    calibration_entries, CameraCalibration, LightReport, Refused, Side, CAMERAS,
    CAMERA_CALIBRATION, SILENT_NS,
};

const MS: i64 = 1_000_000;
/// The exposures' clock starts 1 s in: the library takes a moment of 0 as never.
const ORIGIN_NS: i64 = 1_000 * MS;
/// A device time this far out of step with its arrival is odd; three in a row are a new clock.
const JUMP_NS: i64 = 300 * MS;
const RESYNC_AFTER: u32 = 3;
/// They tell of a new clock only when they are out of step by the same: reports held up together
/// arrive at once, each less late than the one before by the time between two.
const SAME_WAY_NS: i64 = 8 * MS;
/// A light report that arrives this much sooner than the fastest one is odd too: its exposure
/// would be taken as the newest and refuse the real ones after it.
const EARLY_NS: i64 = 50 * MS;
/// The library takes at most this many lights a camera.
const MAX_LIGHTS: usize = 250;
/// A head pose is carried at most this far past the newest pose report, and never before the
/// oldest: an exposure outside that is not solved.
const HEAD_CARRY_NS: f64 = 100e6;
/// The library's place counts as the cameras' this long after its newest light and report.
const TRACKED_NS: i64 = 250 * MS;
/// A place further than this from the head is no hand: an arm and a controller reach about 1 m.
const REACH_M: f64 = 1.5;
/// A controller that turns slower than this, rad/s, lies still. Recorded: at most 0.0035 in 50 s
/// of two on a table. One held still read over the limit in 7 of 10 reports or more, and up to
/// 0.020 in its stillest second.
const LIES_BELOW: f32 = 0.01;
/// The fastest arrivals are kept this long.
const CLOCK_WINDOW_NS: i64 = 30_000 * MS;
/// While the solver is busy its newest answer is carried by its speeds this far at most: about
/// four of the longest solves of a usual sitting (13 ms). Past it the answer stands as it was.
const CARRY_NS: i64 = 50 * MS;
/// A held hand's turn is carried by its rate this far past its newest report, as the assumed
/// pose in `controllers.rs` is.
const TURN_CARRY_NS: i64 = 80 * MS;
/// A glide takes this long. At 120 Hz its first step is 2 % of the way and its longest 12.5 %, so 5 cm
/// of a 40 cm one; at 90 Hz they are 3.4 % and 16.6 %.
const GLIDE_NS: i64 = 100 * MS;
/// Controller reports waiting for the solver; more are dropped, oldest first.
const QUEUED: usize = 64;
/// A learned rig is put in once neither hand was seen for [`TRACKED_NS`], as a new tracker takes
/// about 50 ms to place one, and after this long whatever is seen.
const SWAP_WITHIN_NS: i64 = 5_000 * MS;
/// A rig that only refines the one in use is put in this long after it at the earliest.
const SWAP_EVERY_NS: i64 = 60_000 * MS;
/// How often the headset's own turn is looked at. It moves by less than 0.06 degrees a record.
const LOOK_EVERY_NS: i64 = 1_000 * MS;
/// The headset's own turn, once at 1 degree, reaches where it settles within minutes. When it stays
/// this long below the stored one, the cameras' mount has changed.
const MOUNT_CHANGED_NS: i64 = 300_000 * MS;

/// Where a hand is at one moment, in the head pose's tracking axes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// Metres: the grip pose's origin.
    pub position: Vec3,
    /// Turns the controller's light frame into tracking axes.
    pub orientation: Quat,
    /// Turns the controller's motion sensor axes into tracking axes.
    pub sensor_orientation: Quat,
    /// m/s, of the grip's origin. While `tracked` is false, only what the turn swings it by. On a
    /// glide between that one and the hand's, as the place is, without what the glide itself adds.
    pub linear_velocity: Vec3,
    /// rad/s as an axis times its rate.
    pub angular_velocity: Vec3,
    /// The cameras placed it within the last 250 ms. False: the place is where they last did. For
    /// 100 ms after they found it again the place is still on its way from there.
    pub tracked: bool,
}

/// Whether the headset is the one the hands are placed for, by its camera calibration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Match {
    /// No camera calibration came yet: nothing is placed.
    #[default]
    Unknown,
    Same,
    /// Not the calibration file's headset, or without a file one whose numbers no headset can have:
    /// nothing is placed, and the lights go off.
    Foreign,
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
    /// When the controller's lights flash, ms from the nearest exposure; below zero is before it.
    pub light_delay_ms: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Status {
    /// Light reports solved.
    pub exposures: u64,
    pub headset: Match,
    pub hands: [HandStatus; 2],
}

/// The library's rig, from a calibration.
#[derive(Clone)]
struct Rig {
    calibration: Calibration,
    cameras: [sys::Camera; 4],
    /// Bit c: camera c is where it is said to be, so the tracker gets its lights. With none there is
    /// no tracker.
    learned: u32,
    controllers: [sys::Controller; 2],
    /// Camera 0 in the head. For a headset without a file it follows the head pose records.
    camera0: Rigid,
    sensor_turn: [Quat; 2],
    grip: [Vec3; 2],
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
                led_visibility: c.light_half_angle as f32,
                gyro_end: c.gyro_end as f32,
            }
        });
        let sensor_turn = calibration.controllers.each_ref().map(|c| {
            let [x, y, z, w] = c.sensor_turn.map(|v| v as f32);
            Quat { w, x, y, z }.normalized()
        });
        let grip = calibration
            .controllers
            .each_ref()
            .map(|c| c.grip_place.map(|v| v as f32));
        Rig {
            calibration,
            cameras,
            learned: 0b1111,
            controllers,
            camera0,
            sensor_turn,
            grip,
        }
    }

    /// The rig with the lens sizes and camera places in `found`, or the number of them that is out
    /// of its range. The lights still move onto the factory rig's lens: the learner saw them there.
    ///
    /// A camera that is not learned has the factory's numbers in `found` and a picture of one pixel,
    /// which no calibration may have: the calibration keeps the factory's picture.
    fn learned(factory: &FactoryRig, found: &sys::Learned) -> Result<Rig, CalibrationError> {
        let mut calibration = factory.rig.calibration.clone();
        for (c, camera) in calibration.cameras.iter_mut().enumerate() {
            let sys::Camera {
                fx, fy, in_head, ..
            } = found.cameras[c];
            [camera.lens[0], camera.lens[1]] = [fx, fy].map(f64::from);
            let at = factory.rig.camera0.compose(Rigid {
                p: in_head.position.map(f64::from),
                q: in_head.orientation.map(f64::from),
            });
            camera.in_head = calibration::Place {
                position: at.p,
                orientation: at.q,
            };
        }
        Ok(Rig {
            cameras: found.cameras,
            learned: found.learned,
            ..Rig::new(calibration.checked()?)
        })
    }

    fn tracker(&self) -> Option<sys::Tracker> {
        if self.learned == 0 {
            return None;
        }
        let [left, right] = &self.controllers;
        let mut t = sys::Tracker::new(&self.cameras, left, right)?;
        for (side, c) in self.calibration.controllers.iter().enumerate() {
            t.lever(side, &c.lever.map(|v| v as f32));
        }
        Some(t)
    }

    /// `lights` without those of the cameras that are not learned: the tracker expects none there.
    fn for_tracker<'a>(&self, lights: &'a [Vec<sys::Light>; 4]) -> [&'a [sys::Light]; 4] {
        std::array::from_fn(|c| match self.learned >> c & 1 {
            0 => &[],
            _ => &lights[c][..],
        })
    }

    /// Each camera's lights: centres moved onto the four-term lens, at most [`MAX_LIGHTS`]. A
    /// centre the factory's formula does not reach is no light.
    fn lights(&self, report: &LightReport) -> [Vec<sys::Light>; 4] {
        std::array::from_fn(|c| {
            let cam = &self.calibration.cameras[c];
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
                    let moved = calibration::move_light(&cam.factory, &cam.moved_onto, px)?;
                    let sane = moved.iter().all(|v| v.is_finite() && v.abs() < 1e4);
                    sane.then(|| sys::Light {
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

/// The way of a hand that the cameras found again, from where it was shown while held to its place.
#[derive(Debug, Clone, Copy)]
struct Glide {
    /// The newest moment asked for before the find. The place shown for it stays, and from
    /// [`GLIDE_NS`] later on each place is the library's own.
    from_ns: i64,
    /// What was shown for that moment.
    held: Held,
}

/// A hand's place as the library has it, before the glide.
#[derive(Debug, Clone, Copy)]
struct Unglided {
    place: Place,
    /// The start of the hand's newest glide, and where the hand would be if it were still held.
    held: Option<(i64, Place)>,
}

impl Unglided {
    /// Both places carried `dt_ns` along their speeds.
    fn carried(self, dt_ns: i64) -> Unglided {
        Unglided {
            place: carried(self.place, dt_ns),
            held: self.held.map(|(from_ns, p)| (from_ns, carried(p, dt_ns))),
        }
    }

    /// The place to show for `at_ns`: between the two, by the share of the way that is left. The
    /// library learns a found hand's speeds only after the find, and what it corrects then is eased
    /// too. The speeds are eased alike: SteamVR carries a place on by them, and by the hand's whole
    /// speed it would jump at the find. The glide's own speed is not in them, it would overshoot.
    fn glided(self, at_ns: i64) -> Place {
        let Unglided { place, held } = self;
        let Some((from_ns, held)) = held else {
            return place;
        };
        let since = at_ns - from_ns;
        // Over, or its start is on a clock that ended. A moment up to CARRY_NS before the start is one
        // the app asks for now and then: the hand is still held there.
        if !(-CARRY_NS..GLIDE_NS).contains(&since) {
            return place;
        }
        let done = (since as f32 / GLIDE_NS as f32).max(0.0);
        // Slow at both ends; the steps are at GLIDE_NS.
        let left = 1.0 - done * done * (3.0 - 2.0 * done);
        let mix = |found, held| add(scale(found, 1.0 - left), scale(held, left));
        Place {
            position: mix(place.position, held.position),
            orientation: place.orientation.nlerp(held.orientation, left),
            sensor_orientation: place
                .sensor_orientation
                .nlerp(held.sensor_orientation, left),
            linear_velocity: mix(place.linear_velocity, held.linear_velocity),
            angular_velocity: mix(place.angular_velocity, held.angular_velocity),
            tracked: place.tracked,
        }
    }
}

/// Reports in a row whose arrival is out of step with their clock.
#[derive(Default)]
struct Odd {
    count: u32,
    way_ns: i64,
}

impl Odd {
    /// One more, that took `way_ns`. True when it makes a new clock.
    fn again(&mut self, way_ns: i64) -> bool {
        let same = self.count > 0 && (way_ns - self.way_ns).abs() <= SAME_WAY_NS;
        if !same {
            *self = Odd { count: 0, way_ns };
        }
        self.count += 1;
        self.count >= RESYNC_AFTER
    }
}

struct HandState {
    sense: Controller,
    calibration: sense::Calibration,
    clock: Clock,
    burst: Burst,
    /// The motion sensor's clock, without its wraps.
    ticks: Option<i64>,
    heard_ns: Option<i64>,
    odd: Odd,
    /// The newest report given to the library, on the exposures' clock.
    given_ns: Option<i64>,
    held: Option<Held>,
    /// The newest glide. It stays when it is over.
    glide: Option<Glide>,
    status: HandStatus,
    /// For the log, since the light report before.
    places: tracking_log::Places,
    /// An exposure placed it within reach of the head since the light report before.
    placed: bool,
}

impl HandState {
    fn new(side: Side, calibration: sense::Calibration, status: HandStatus) -> HandState {
        let mut sense = Controller::new(side);
        sense.set_calibration(calibration);
        HandState {
            sense,
            calibration,
            clock: Clock::new(CLOCK_WINDOW_NS, 1),
            burst: Burst::default(),
            ticks: None,
            heard_ns: None,
            odd: Odd::default(),
            given_ns: None,
            held: None,
            glide: None,
            status,
            places: tracking_log::Places::default(),
            placed: false,
        }
    }

    /// Takes the library's place at the newest exposure, `at_ns`. A second solve can give an
    /// exposure's place later, at a time of its own: each new time counts.
    fn count(&mut self, h: &sys::Hand, at_ns: i64, head: Option<[f64; 3]>) {
        if is_exposure(h.seen_ns, at_ns) && Some(h.seen_ns) != self.status.seen_ns {
            self.status.seen += 1;
            self.status.seen_ns = Some(h.seen_ns);
            self.placed |= is_hand(h, head);
            self.places.seen += 1;
            self.places.far += u32::from(placed(h) && head.is_some() && !is_hand(h, head));
        }
    }
}

/// What the solver's state keeps for a headset without a calibration file.
struct Learning {
    factory: Arc<FactoryRig>,
    /// The newest rig that is not put in yet, and from when on it may be.
    waiting: Option<(NewRig, i64)>,
    swapped_ns: Option<i64>,
    /// [`NewRig::moved`] of the rig in use.
    moved: u32,
    /// A stored rig was put in.
    stored: bool,
    looked_ns: Option<i64>,
    /// Radians: the turn taken back from camera 0 now. `None` while no record gave its place.
    turn: Option<f64>,
    /// The turn in the file, while the headset's own has not reached it.
    stored_turn: Option<f64>,
    /// Since when the headset's own turn is at 1 degree or more.
    grown_ns: Option<i64>,
    /// For the file: `turn` as last at 1 degree or more, `stored_turn` before the first look.
    kept_turn: Option<f64>,
    /// The log was told that the records do not give camera 0's place.
    told: bool,
}

impl Learning {
    fn new(factory: Arc<FactoryRig>) -> Learning {
        Learning {
            factory,
            waiting: None,
            swapped_ns: None,
            moved: 0,
            stored: false,
            looked_ns: None,
            turn: None,
            stored_turn: None,
            grown_ns: None,
            kept_turn: None,
            told: false,
        }
    }

    /// The turn to take back from camera 0 while the headset's own is `own`: the stored one until
    /// the headset's own reaches it, then the headset's own, but for [`TURN_STEP`]. A stored one
    /// that is not reached in [`MOUNT_CHANGED_NS`] goes over to the headset's own a step a look, so
    /// that no hand jumps.
    fn turn_for(&mut self, own: f64, arrival_ns: i64) -> f64 {
        self.grown_ns = (own.abs() >= KEPT_FROM).then(|| self.grown_ns.unwrap_or(arrival_ns));
        if let Some(stored) = self.stored_turn {
            if (stored - own) * stored.signum() >= TURN_STEP {
                let changed = |at| arrival_ns - at >= MOUNT_CHANGED_NS;
                let step = if self.grown_ns.is_some_and(changed) {
                    TURN_STEP * stored.signum()
                } else {
                    0.0
                };
                self.stored_turn = Some(stored - step);
                return stored - step;
            }
            self.stored_turn = None;
        }
        let near = |now: &f64| (now - own).abs() < TURN_STEP;
        self.turn.filter(near).unwrap_or(own)
    }

    /// Where a new head pose record puts camera 0, looked at once a second. `None` while the turn
    /// taken back from it stays.
    fn camera0(&mut self, record: Option<&[u8]>, arrival_ns: i64) -> Option<Rigid> {
        let record = record?;
        if (self.looked_ns).is_some_and(|at| arrival_ns - at < LOOK_EVERY_NS) {
            return None;
        }
        self.looked_ns = Some(arrival_ns);
        let found = Mount::read(&self.factory.beside, record).and_then(|mount| {
            let turn = self.turn_for(mount.turn, arrival_ns);
            Ok((turn, mount.camera0(turn)?))
        });
        match found {
            Ok((turn, camera0)) => {
                if turn.abs() >= KEPT_FROM {
                    self.kept_turn = Some(turn);
                }
                (self.turn.replace(turn) != Some(turn)).then_some(camera0)
            }
            Err(cause) => {
                if !std::mem::replace(&mut self.told, true) {
                    of_headset::not_read(&cause);
                }
                None
            }
        }
    }
}

/// What a swap took out of the state, freed and logged by the caller once the solver's lock is
/// free: freeing a tracker takes longer than the swap.
#[derive(Default)]
struct Replaced {
    tracker: Option<sys::Tracker>,
    waiting: Option<NewRig>,
    /// The learned cameras of the rig put in, and whether it is from the file.
    put_in: Option<(u32, bool)>,
}

impl Replaced {
    fn finish(self) {
        drop((self.tracker, self.waiting));
        if let Some((learned, stored)) = self.put_in {
            let learned = format!("{learned:04b}");
            tracing::info!(learned, stored, "vr hands placed by a camera rig");
        }
    }
}

/// The solver and everything it needs, under one lock.
struct State {
    /// The rig in use. Without a calibration file: the factory's until one is learned.
    rig: Arc<Rig>,
    /// `None` with a calibration file, whose rig stays.
    learning: Option<Learning>,
    /// `None` while no rig may place a hand.
    tracker: Option<sys::Tracker>,
    vts: VtsUnwrapper,
    /// The headset's clock against the arrivals of its light reports.
    exposures: Clock,
    odd: Odd,
    /// The newest exposure taken: its stamp as sent, and on the exposures' clock.
    newest: Option<(u32, i64)>,
    /// Where the head was at the newest exposure solved.
    head: Option<[f64; 3]>,
    hands: [HandState; 2],
    status: Status,
}

/// A controller report waiting for the solver.
struct Queued {
    side: Side,
    report: [u8; sense::REPORT_LEN_BLUETOOTH],
    arrival_ns: i64,
}

/// What asking for a place reads without the solver: the newest exposure, and per hand the
/// newest answer. And where a glide starts: per hand the newest moment asked for, on both clocks as
/// in [`Answer`], and the place shown for it.
#[derive(Default)]
struct Asked {
    newest: Option<(u32, i64)>,
    answers: [Option<Answer>; 2],
    shown: [Option<(i64, Option<i64>, Place)>; 2],
}

impl Asked {
    /// Keeps `place` as the newest shown of hand `i`, unless the one kept is for a later moment. One
    /// that is over [`CARRY_NS`] later gives way: the exposures' clock started over since, or it was
    /// for no refresh. Returns `place`.
    fn show(
        &mut self,
        i: usize,
        at_ns: i64,
        arrival_ns: Option<i64>,
        place: Option<Place>,
    ) -> Option<Place> {
        let later = |(kept, ..): (i64, _, _)| (1..=CARRY_NS).contains(&(kept - at_ns));
        if !self.shown[i].is_some_and(later) {
            self.shown[i] = place.map(|p| (at_ns, arrival_ns, p));
        }
        place
    }
}

/// An answer, and the moment it was for on the exposures' clock and on the arrivals'.
#[derive(Clone, Copy)]
struct Answer {
    at_ns: i64,
    arrival_ns: Option<i64>,
    place: Option<Unglided>,
}

/// Both controllers placed by the cameras of one headset. Feed it from any thread but a real-time
/// one: a light report takes as long as the library solves it.
///
/// Made without a calibration file, it has a thread that learns the cameras. [`Hands::finish`] tells
/// that thread to end and [`Hands::finished`] is false until it has, so dropping a finished one waits
/// for nothing. Dropping any other waits for what the thread is at: mostly a piece of work, up to
/// 55 ms of processor time.
pub struct Hands {
    headset: Arc<Headset>,
    learner: Option<LearnerThread>,
    timing: Mutex<Lights>,
    queue: Mutex<VecDeque<Queued>>,
    asked: Mutex<Asked>,
    state: Mutex<State>,
}

/// The controllers' light timing, what the log has of the lights and of the hands, when each
/// controller was heard, which one it was told is gone, and whether the app ended the placing.
struct Lights {
    timing: Timing,
    log: light_log::LightLog,
    tracking: tracking_log::TrackingLog,
    heard_ns: [Option<i64>; 2],
    gone: [bool; 2],
    ended: bool,
}

/// The lock, also when it is poisoned; `None` while another call holds it.
fn try_lock<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

impl State {
    fn new(rig: Arc<Rig>, tracker: Option<sys::Tracker>) -> State {
        let hand =
            |side| HandState::new(side, sense::Calibration::default(), HandStatus::default());
        State {
            rig,
            learning: None,
            tracker,
            vts: VtsUnwrapper::default(),
            exposures: Clock::new(CLOCK_WINDOW_NS, 1),
            odd: Odd::default(),
            newest: None,
            head: None,
            hands: [hand(Side::Left), hand(Side::Right)],
            status: Status::default(),
        }
    }

    /// Another tracker: both hands start over in it, each held where it is kept. Returns the
    /// tracker before.
    fn put_tracker(&mut self, tracker: Option<sys::Tracker>) -> Option<sys::Tracker> {
        for hand in &mut self.hands {
            (hand.given_ns, hand.status.seen_ns) = (None, None);
        }
        std::mem::replace(&mut self.tracker, tracker)
    }

    /// The headset's clock jumped: everything starts over but the controllers' clocks. A glide's
    /// start is on the clock that ended.
    fn restart(&mut self) {
        for hand in &mut self.hands {
            hand.glide = None;
        }
        (self.vts, self.exposures) = (VtsUnwrapper::default(), Clock::new(CLOCK_WINDOW_NS, 1));
        (self.odd, self.newest, self.head) = (Odd::default(), None, None);
        drop(self.put_tracker(None));
        self.tracker = self.rig.tracker();
    }

    /// Another headset without a calibration file: nothing of the one before stays.
    fn meet(&mut self, factory: Arc<FactoryRig>) -> (Option<sys::Tracker>, Option<Learning>) {
        self.rig = factory.rig.clone();
        let tracker = self.put_tracker(None);
        for hand in &mut self.hands {
            hand.held = None;
        }
        self.restart();
        (tracker, self.learning.replace(Learning::new(factory)))
    }

    /// Before an exposure that arrived at `arrival_ns`: takes the learner thread's `new` rig, puts
    /// the one that waits in when it is time, and moves camera 0 by the newest head pose record.
    fn renew(&mut self, new: Option<NewRig>, record: Option<&[u8]>, arrival_ns: i64) -> Replaced {
        let mut out = Replaced::default();
        let Some(learning) = &mut self.learning else {
            return out;
        };
        match new {
            // The thread may still work for a headset that is gone.
            Some(new) if !Arc::ptr_eq(&new.factory, &learning.factory) => out.waiting = Some(new),
            Some(new) => {
                let before = learning.waiting.take();
                let mut from = (before.as_ref()).map_or(arrival_ns, |(_, at)| arrival_ns.min(*at));
                // Another camera, or a rig in use that is known to be wrong: that cannot wait.
                let refines = new.rig.learned == self.rig.learned && new.moved == learning.moved;
                if let Some(at) = learning.swapped_ns.filter(|_| refines) {
                    from = from.max(at + SWAP_EVERY_NS);
                }
                learning.waiting = Some((new, from));
                out.waiting = before.map(|(rig, _)| rig);
            }
            None => {}
        }
        let newest = self.newest.map(|(_, at)| at);
        let seen = (self.hands.iter())
            .filter_map(|h| Some(newest? - h.status.seen_ns?))
            .any(|ago| ago < TRACKED_NS);
        let due = learning.waiting.as_ref().is_some_and(|(_, from)| {
            let waited = arrival_ns - from;
            waited >= SWAP_WITHIN_NS || (waited >= 0 && !seen)
        });
        let put_in = if due { learning.waiting.take() } else { None };
        if let Some((new, _)) = &put_in {
            (learning.swapped_ns, learning.moved) = (Some(arrival_ns), new.moved);
            learning.stored |= new.stored;
            if new.turn.is_some() {
                (learning.stored_turn, learning.kept_turn) = (new.turn, new.turn);
                learning.looked_ns = None;
            }
        }
        let camera0 = learning.camera0(record, arrival_ns);
        if let Some((new, _)) = put_in {
            // `motion` keeps a place only for a report newer than the newest exposure, and most are
            // older. So the old tracker is asked once more, for the newest moment it was given.
            if let Some(at) = newest {
                for i in 0..2 {
                    let given = self.hands[i].given_ns;
                    self.hold(i, given.map_or(at, |given| given.max(at)));
                }
            }
            out.put_in = Some((new.rig.learned, new.stored));
            self.rig = Arc::new(Rig {
                camera0: self.rig.camera0,
                ..new.rig
            });
            out.tracker = self.put_tracker(Some(new.tracker));
        }
        if let Some(camera0) = camera0 {
            Arc::make_mut(&mut self.rig).camera0 = camera0;
        }
        out
    }

    /// One controller starts over, with the calibration and the counts it had. The library starts
    /// its hand over by itself: its next report lies over 500 ms from the one before.
    fn restart_hand(&mut self, side: Side) {
        let hand = &mut self.hands[side as usize];
        let status = HandStatus {
            restarts: hand.status.restarts + 1,
            seen_ns: None,
            ..hand.status
        };
        *hand = HandState {
            places: hand.places,
            ..HandState::new(side, hand.calibration, status)
        };
    }

    /// Counts the exposures a hand was placed by, and what the library did for it. A time the library
    /// gives that is not one of the exposures given to it is not taken.
    fn count_seen(&mut self) {
        let (Some(t), Some((_, at))) = (&mut self.tracker, self.newest) else {
            return;
        };
        for (side, hand) in self.hands.iter_mut().enumerate() {
            hand.places.solver += t.take_counts(side);
            if let Some(h) = t.pose(side, at) {
                hand.count(&h, at, self.head);
            }
        }
    }

    /// Takes one controller report the queue held.
    fn motion(&mut self, q: &Queued) {
        let rig = self.rig.clone();
        let (side, report, arrival_ns) = (q.side, &q.report[..], q.arrival_ns);
        let Ok(input) = InputReport::parse(side, report) else {
            return;
        };
        let i = side as usize;
        if self.hands[i]
            .heard_ns
            .is_some_and(|h| arrival_ns - h >= SILENT_NS)
        {
            self.restart_hand(side);
        }
        let unwrap = |before: Option<i64>| match before {
            Some(t) => t + i64::from(input.imu_ticks.wrapping_sub(t as u32) as i32),
            None => i64::from(input.imu_ticks),
        };
        let mut ticks = unwrap(self.hands[i].ticks);
        let hand = &mut self.hands[i];
        let way = arrival_ns - ticks * 1000 / 3;
        let least = hand.clock.fastest().unwrap_or(way);
        if (way - least).abs() > JUMP_NS {
            // Odd or not, the controller is there.
            hand.heard_ns = Some(arrival_ns);
            if !hand.odd.again(way) {
                return;
            }
            self.restart_hand(side);
            ticks = unwrap(None);
        }
        let hand = &mut self.hands[i];
        let device_ns = ticks * 1000 / 3;
        (hand.ticks, hand.odd) = (Some(ticks), Odd::default());
        // By the motion sensor's clock a connection's burst is up to 10 ms faster than any later
        // report. It would put every reading of the first 30 s that much too early.
        if hand.burst.has(device_ns, arrival_ns) == Some(false) {
            hand.clock.take(device_ns, arrival_ns);
        }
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
        let (Some(cameras), Some(controller)) = (self.exposures.fastest(), hand.clock.fastest())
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
        let late = rig.calibration.controllers[i].motion_late_ns;
        let t = report_time(device_ns, controller, cameras, late);
        if hand.given_ns.is_some_and(|given| t <= given) {
            return;
        }
        hand.given_ns = Some(t);
        let Some(tracker) = &mut self.tracker else {
            return;
        };
        tracker.motion(i, t, &gyro, &accel, &turn);
        self.count_seen();
        self.hold(i, t);
    }

    /// Keeps where the library has hand `i` at `at_ns`, and how the controller's own turn, carried
    /// there from its newest report, maps onto the library's. Without a place the one kept stays.
    fn hold(&mut self, i: usize, at_ns: i64) {
        let hand = &self.hands[i];
        let (Some(h), Some(given)) = (self.solved(i, at_ns), hand.given_ns) else {
            return;
        };
        let turned = scale(hand.sense.angular_velocity(), (at_ns - given) as f32 * 1e-9);
        let own = hand.sense.orientation() * Quat::from_rotation_vector(turned);
        let light = from_xyzw(h.orientation);
        let align = (light * self.rig.sensor_turn[i] * own.conjugate()).normalized();
        self.hands[i].held = Some(Held {
            position: h.position,
            align,
        });
    }

    /// The library's place for hand `i` at `at_ns`, if it has one from recent lights, finite,
    /// and within reach of the head. A lost hand costs the library nothing.
    fn solved(&self, i: usize, at_ns: i64) -> Option<sys::Hand> {
        let hand = &self.hands[i];
        if !recent(at_ns, hand.status.seen_ns, hand.given_ns) {
            return None;
        }
        let h = self.tracker.as_ref()?.pose(i, at_ns)?;
        is_hand(&h, self.head).then_some(h)
    }

    /// The solver's own place for hand `i` at `at_ns`, before the glide.
    fn place(&self, i: usize, at_ns: i64, arrival_ns: Option<i64>) -> Option<Place> {
        Some(self.unglided(i, at_ns, arrival_ns)?.place)
    }

    /// Where hand `i` is at `at_ns` on the exposures' clock, and the glide it is in; `arrival_ns`, the
    /// same moment on the clock of the arrivals, carries a held turn.
    fn unglided(&self, i: usize, at_ns: i64, arrival_ns: Option<i64>) -> Option<Unglided> {
        let (rig, hand) = (&self.rig, &self.hands[i]);
        if self.status.headset != Match::Same || hand.heard_ns.is_none() {
            return None;
        }
        let own = carried_turn(&hand.sense, arrival_ns);
        let parts = (rig.sensor_turn[i], rig.grip[i]);
        // The library has no place for a moment before its newest light: that one, carried back.
        let from_ns = hand.status.seen_ns.map_or(at_ns, |seen| seen.max(at_ns));
        let place = choose(self.solved(i, from_ns), hand.held, own, parts)?;
        let place = match place.tracked {
            true => carried(place, at_ns - from_ns),
            false => place,
        };
        let held = self.still_held(i, own);
        Some(Unglided { place, held })
    }

    /// The start of hand `i`'s newest glide, and where the hand would be if it were still held, with
    /// its own turn and rate `own`.
    fn still_held(&self, i: usize, own: (Quat, Vec3)) -> Option<(i64, Place)> {
        let glide = self.hands[i].glide?;
        let parts = (self.rig.sensor_turn[i], self.rig.grip[i]);
        Some((glide.from_ns, choose(None, Some(glide.held), own, parts)?))
    }

    /// `now` is the library's newest answer for hand `i`, for `arrival_ns`. When it has a place, and
    /// `shown`, what was shown last, is a held one, the hand glides from there. The library is not
    /// asked for the moment of `shown`: controller reports wait meanwhile.
    fn glide(
        &mut self,
        i: usize,
        shown: Option<(i64, Option<i64>, Place)>,
        arrival_ns: Option<i64>,
        now: Unglided,
    ) -> Unglided {
        let hand = &mut self.hands[i];
        let Some((from_ns, from_arrival_ns, shown)) = shown else {
            return now;
        };
        let found = now.place.tracked && recent(from_ns, hand.status.seen_ns, hand.given_ns);
        if shown.tracked || !found {
            return now;
        }
        let (own, _) = carried_turn(&hand.sense, from_arrival_ns);
        let grip = shown.orientation.rotate(self.rig.grip[i]);
        // The same glide starts again until the app asks for the next moment.
        if hand.glide.is_none_or(|glide| glide.from_ns != from_ns) {
            let jump = crate::math::length(sub(now.place.position, shown.position));
            hand.places.returns += 1;
            hand.places.jump_m = hand.places.jump_m.max(jump);
        }
        hand.glide = Some(Glide {
            from_ns,
            held: Held {
                position: sub(shown.position, grip),
                align: (shown.sensor_orientation * own.conjugate()).normalized(),
            },
        });
        let own = carried_turn(&hand.sense, arrival_ns);
        Unglided {
            held: self.still_held(i, own),
            ..now
        }
    }
}

/// Whether `ns` can be the moment of an exposure given to the library, the newest at `newest_ns`.
fn is_exposure(ns: i64, newest_ns: i64) -> bool {
    (ORIGIN_NS..=newest_ns).contains(&ns)
}

/// Whether a hand at `position` is within [`REACH_M`] of the head.
fn in_reach(position: Vec3, head: [f64; 3]) -> bool {
    let d = (0..3).map(|k| (f64::from(position[k]) - head[k]).powi(2));
    d.sum::<f64>().sqrt() <= REACH_M
}

/// A report's moment on the exposures' clock: its device time, moved by the fastest way from the
/// controller to the host (`controller`, arrival minus device time) and back from the host to the
/// headset (`cameras`, the same for the light reports), less how late the motion clock runs.
fn report_time(device_ns: i64, controller: i64, cameras: i64, late_ns: f64) -> i64 {
    device_ns + controller - cameras + ORIGIN_NS - late_ns.round() as i64
}

/// The controller's own turn carried by its rate to `arrival_ns`, at most [`TURN_CARRY_NS`] past
/// its newest report, and the rate in its own axes: zero once it carries no further.
fn carried_turn(sense: &Controller, arrival_ns: Option<i64>) -> (Quat, Vec3) {
    let (own, rate) = (sense.orientation(), sense.angular_velocity());
    let Some(at) = arrival_ns else {
        return (own, rate);
    };
    let ahead = (at - sense.sample_host_ns().unwrap_or(at)).max(0);
    let turned =
        own * Quat::from_rotation_vector(scale(rate, ahead.min(TURN_CARRY_NS) as f32 * 1e-9));
    (
        turned.normalized(),
        if ahead > TURN_CARRY_NS {
            [0.0; 3]
        } else {
            rate
        },
    )
}

impl Hands {
    /// By a calibration file, whose rig stays as it is: nothing is learned or stored. `None` when
    /// the library refuses the rig.
    pub fn new(headset: Arc<Headset>, calibration: Calibration) -> Option<Hands> {
        let rig = Rig::new(calibration);
        let tracker = Some(rig.tracker()?);
        Some(Hands::with(
            headset,
            State::new(Arc::new(rig), tracker),
            None,
        ))
    }

    /// Without a calibration file, from the headset's own camera calibration on. No hand is placed
    /// until its cameras are learned, which takes a minute or less of play, or read from the file
    /// that an earlier session left in `store`.
    ///
    /// Without a `store` what is learned lasts as long as this value.
    ///
    /// # Errors
    /// When `cameras` holds a number no headset can have.
    pub fn of_headset(
        headset: Arc<Headset>,
        cameras: &CameraCalibration,
        store: Option<&Path>,
    ) -> Result<Hands, CalibrationError> {
        let factory = Arc::new(FactoryRig::new(cameras)?);
        if store.is_none() {
            tracing::info!("vr camera rig learned for this session only");
        }
        let learner = LearnerThread::start(factory.clone(), store.map(Path::to_path_buf))
            .inspect_err(|cause| tracing::warn!(%cause, "vr camera learner did not start"))
            .ok();
        let mut state = State::new(factory.rig.clone(), None);
        state.learning = Some(Learning::new(factory));
        state.status.headset = Match::Same;
        Ok(Hands::with(headset, state, learner))
    }

    fn with(headset: Arc<Headset>, state: State, learner: Option<LearnerThread>) -> Hands {
        Hands {
            headset,
            learner,
            timing: Mutex::new(Lights {
                timing: Timing::default(),
                log: light_log::LightLog::default(),
                tracking: tracking_log::TrackingLog::new(),
                heard_ns: [None; 2],
                gone: [false; 2],
                ended: false,
            }),
            queue: Mutex::new(VecDeque::with_capacity(QUEUED)),
            asked: Mutex::new(Asked::default()),
            state: Mutex::new(state),
        }
    }

    /// Takes one light report (interface 8, bulk `0x89`) that arrived at `arrival_ns`. The lens
    /// correction and the head's pose are worked out while the solver's lock is free. Never waits
    /// for the learner's thread.
    ///
    /// Without a calibration file the lights are worked on only while a controller is connected and
    /// was heard in the last [`SILENT_NS`]: without one each light is a lamp's.
    pub fn lights(&self, packet: &[u8], arrival_ns: i64) -> Result<(), Refused> {
        let report = LightReport::parse(packet)?;
        let view = self.headset.hand_view();
        let (news, heard) = {
            let Lights {
                timing,
                heard_ns,
                gone,
                ..
            } = &mut *lock(&self.timing);
            let heard = (heard_ns.iter().zip(&*gone))
                .any(|(h, gone)| !gone && h.is_some_and(|h| arrival_ns - h < SILENT_NS));
            if let Some((us, at)) = view.motion {
                timing.motion(us, at);
            }
            let lights = (0..CAMERAS).map(|c| report.count(c)).sum();
            timing.exposure(lights, report.time_us(), arrival_ns);
            (timing.news(), heard)
        };
        write_down(news);
        let time_us = report.time_us();
        let new = self.learner.as_ref().and_then(LearnerThread::take_rig);
        let (rig, learning, solves, replaced) = {
            let mut st = lock(&self.state);
            let replaced = st.renew(new, view.record.as_ref().map(|r| &r[..]), arrival_ns);
            let learning = (st.learning.as_ref())
                .filter(|_| heard)
                .map(|l| (l.factory.clone(), l.kept_turn, l.stored));
            let solves = st.tracker.is_some() && (heard || st.learning.is_none());
            (st.rig.clone(), learning, solves, replaced)
        };
        replaced.finish();
        let head = head_at(&view.poses, time_us, rig.calibration.head_late_ns);
        // The learner needs no head pose.
        let wanted = solves && head.is_some() || learning.is_some();
        let lights = wanted.then(|| rig.lights(&report));
        let given = (lights.as_ref()).map(|l| rig.for_tracker(l).map(|l| l.len() as u32));
        let (solved, placed, mut places, seen, of) = {
            let mut guard = lock(&self.state);
            let exposures = guard.status.exposures;
            self.drain(&mut guard);
            let from = Instant::now();
            let solved = self.solve(&mut guard, time_us, arrival_ns, head, lights.as_ref());
            let took = from.elapsed();
            self.drain(&mut guard);
            self.refresh(&mut guard);
            let seen = guard.hands.each_ref().map(|h| h.status.seen);
            let placed = guard
                .hands
                .each_mut()
                .map(|h| std::mem::take(&mut h.placed));
            let places = (guard.hands.each_mut()).map(|h| std::mem::take(&mut h.places));
            let moves = (guard.hands.each_ref())
                .map(|h| crate::math::length(h.sense.angular_velocity()) > LIES_BELOW);
            let of = guard.status.exposures;
            (
                solved,
                (of > exposures).then_some((placed, moves, took)),
                places,
                seen,
                of,
            )
        };
        self.give_queued();
        if let (Some(learner), Some((factory, turn, stored)), Some(lights), Ok(Some(t_ns))) =
            (&self.learner, learning, lights, &solved)
        {
            learner.give(Exposure {
                factory,
                t_ns: *t_ns,
                lights,
                turn,
                stored,
            });
        }
        if let (Some((placed, moves, _)), Some(lights)) = (placed, given) {
            let timing = &mut lock(&self.timing).timing;
            timing.solved(placed, moves, arrival_ns);
            let at_look = [Side::Left, Side::Right].map(|side| timing.at_look(side, arrival_ns));
            tracking_log::count(&mut places, lights, moves, at_look);
        }
        for line in self.light_lines(arrival_ns, seen, of) {
            tracing::info!("vr hand light {line}");
        }
        let solve = placed.map(|(.., took)| took).zip(given);
        for line in self.tracking_lines(arrival_ns, report.counter(), solve, places) {
            tracing::info!("vr hand tracking {line}");
        }
        solved.map(|_| ())
    }

    /// The log lines about the controllers' lights that are due, none once the placing ended.
    fn light_lines(&self, now_ns: i64, seen: [u64; 2], of: u64) -> Vec<light_log::Line> {
        let mut guard = lock(&self.timing);
        let Lights { timing, log, .. } = &mut *guard;
        if timing.finishing() {
            return Vec::new();
        }
        let lights = [Side::Left, Side::Right].map(|side| timing.light(side));
        log.lines(now_ns, lights, seen, of)
    }

    /// The same about how the hands were tracked. Counts the light report with the headset's `number`:
    /// how long its `solve` took and the lights of each camera in it, and what became of each hand.
    fn tracking_lines(
        &self,
        now_ns: i64,
        number: u32,
        solve: Option<(Duration, [u32; CAMERAS])>,
        places: [tracking_log::Places; 2],
    ) -> Vec<tracking_log::Line> {
        let mut guard = lock(&self.timing);
        if guard.timing.finishing() {
            return Vec::new();
        }
        guard.tracking.exposure(number, solve);
        guard.tracking.lines(now_ns, places)
    }

    /// Gives the library one exposure, if it has a tracker and the head's pose is known. Answers
    /// with the exposure's moment on the exposures' clock, `None` for another headset's.
    fn solve(
        &self,
        st: &mut State,
        time_us: u32,
        arrival_ns: i64,
        head: Option<Rigid>,
        lights: Option<&[Vec<sys::Light>; 4]>,
    ) -> Result<Option<i64>, Refused> {
        if st.status.headset == Match::Foreign {
            return Ok(None);
        }
        let mut vts_ns = st.vts.unwrap_ns(time_us);
        let way = arrival_ns - vts_ns;
        let least = st.exposures.fastest().unwrap_or(way);
        if way - least > JUMP_NS || least - way > EARLY_NS {
            if !st.odd.again(way) {
                return Err(Refused::OutOfStep);
            }
            st.restart();
            vts_ns = st.vts.unwrap_ns(time_us);
        }
        st.odd = Odd::default();
        let t = vts_ns + ORIGIN_NS;
        if st.newest.is_some_and(|(_, newest)| t <= newest) {
            return Err(Refused::OutOfOrder);
        }
        st.exposures.take(vts_ns, arrival_ns);
        st.newest = Some((time_us, t));
        lock(&self.asked).newest = st.newest;
        let (Some(head), Some(lights), Some(tracker)) = (head, lights, &mut st.tracker) else {
            return Ok(Some(t));
        };
        let head = head.compose(st.rig.camera0);
        tracker.lights(t, head.into_sys(), &st.rig.for_tracker(lights));
        st.head = Some(head.p);
        st.status.exposures += 1;
        st.count_seen();
        Ok(Some(t))
    }

    /// Gives the library the controller reports that waited, in the order they arrived.
    fn drain(&self, st: &mut State) {
        loop {
            let Some(q) = lock(&self.queue).pop_front() else {
                return;
            };
            st.motion(&q);
        }
    }

    /// Takes the solver if it is free and gives it what waits; again if more came meanwhile.
    fn give_queued(&self) {
        while !lock(&self.queue).is_empty() {
            let Some(mut st) = try_lock(&self.state) else {
                return;
            };
            self.drain(&mut st);
            self.refresh(&mut st);
        }
    }

    /// The newest answers again, from the solver as it is now, for the moments asked last. A hand
    /// shown as held until now starts its glide when the solver has it. One question to the solver
    /// per hand, because controller reports wait for this.
    fn refresh(&self, st: &mut State) {
        let asked = &mut *lock(&self.asked);
        for i in 0..2 {
            if let Some(a) = &mut asked.answers[i] {
                let now = st.unglided(i, a.at_ns, a.arrival_ns);
                a.place = now.map(|now| st.glide(i, asked.shown[i], a.arrival_ns, now));
            }
        }
    }

    /// Takes one transfer from the camera calibration endpoint (interface 10, bulk `0x8B`).
    /// What [`Hands::check`] says of the headset; `None` when it holds no camera calibration.
    pub fn camera_calibration(&self, transfer: &[u8]) -> Option<bool> {
        let found = calibration_entries(transfer)
            .filter(|(kind, _)| *kind == CAMERA_CALIBRATION)
            .find_map(|(_, bytes)| CameraCalibration::parse(bytes).ok())?;
        Some(self.check(&found))
    }

    /// Whether `headset` is the calibration's. Hands are placed from the first "same" on; after
    /// a "foreign" never again, and the lights go off.
    ///
    /// Without a calibration file another headset is no foreign one: its cameras are learned from
    /// here on, or read from its own file. Only one with numbers no headset can have is.
    pub fn check(&self, headset: &CameraCalibration) -> bool {
        let mut st = lock(&self.state);
        if st.status.headset == Match::Foreign {
            return false;
        }
        if st.rig.calibration.is_of(headset) {
            st.status.headset = Match::Same;
            return true;
        }
        if st.learning.is_some() {
            match FactoryRig::new(headset) {
                Ok(factory) => {
                    let before = st.meet(Arc::new(factory));
                    self.refresh(&mut st);
                    drop(st);
                    drop(before);
                    tracing::info!("another vr headset, its cameras are learned");
                    return true;
                }
                Err(cause) => tracing::warn!(%cause, "vr camera calibration refused"),
            }
        }
        st.status.headset = Match::Foreign;
        (st.tracker, st.learning) = (None, None);
        self.lights_off();
        false
    }

    /// Takes the two halves of a controller's motion calibration, as
    /// [`Controllers::calibrate`](crate::Controllers::calibrate) does.
    pub fn calibrate(&self, side: Side, first: &[u8], second: &[u8]) -> bool {
        let Some(c) = sense::Calibration::parse(first, second) else {
            return false;
        };
        self.set_calibration(side, c);
        true
    }

    /// The same, parsed.
    pub(crate) fn set_calibration(&self, side: Side, c: sense::Calibration) {
        let hand = &mut lock(&self.state).hands[side as usize];
        hand.calibration = c;
        hand.sense.set_calibration(c);
    }

    /// Takes one input report of a controller, report id first, that arrived at `arrival_ns`. It
    /// never waits for a solve: it is queued and given to the library by whoever holds it next.
    /// With the solver free that is this call, and the library may then solve the newest exposure
    /// once more.
    /// A controller on a cable is not placed: its lights stay off.
    pub fn motion(&self, side: Side, report: &[u8], arrival_ns: i64) {
        let Ok(bytes) = <[u8; sense::REPORT_LEN_BLUETOOTH]>::try_from(report) else {
            return;
        };
        let Ok(input) = InputReport::parse(side, &bytes) else {
            return;
        };
        if bytes[0] != REPORT_ID_BLUETOOTH {
            return;
        }
        {
            let mut lights = lock(&self.timing);
            lights.timing.heard(side, input.device_ticks, arrival_ns);
            lights.tracking.report(side, arrival_ns);
            lights.heard_ns[side as usize] = Some(arrival_ns);
            lights.gone[side as usize] = false;
        }
        {
            let mut queue = lock(&self.queue);
            if queue.len() == QUEUED {
                queue.pop_front();
            }
            queue.push_back(Queued {
                side,
                report: bytes,
                arrival_ns,
            });
        }
        self.give_queued();
    }

    /// `arrival_ns` on the exposures' clock, through the headset's own clock as the head's pose
    /// takes it. `None` before the first light report and the first motion report.
    pub fn exposure_clock(&self, arrival_ns: i64) -> Option<i64> {
        let offset = self.headset.clock_offset_ns()?;
        let (newest_us, newest_ns) = lock(&self.asked).newest?;
        let vts_ns = arrival_ns - offset;
        let us = (vts_ns.div_euclid(1000) as u32).wrapping_sub(newest_us) as i32;
        Some(newest_ns + i64::from(us) * 1000 + vts_ns.rem_euclid(1000))
    }

    /// Where the solver has `side` at `at_ns` on the exposures' clock, waiting for it: a measurement.
    /// It is before the glide, so a found hand is there at once, and what the app is shown takes no
    /// note of it. `None` while the cameras never placed the hand, and while the headset is not known
    /// to be the file's.
    pub fn place(&self, side: Side, at_ns: i64) -> Option<Place> {
        lock(&self.state).place(side as usize, at_ns, None)
    }

    /// Where `side` is at `arrival_ns`, on the clock of the arrivals. Never waits for a solve:
    /// while one runs, the newest answer, carried by its speeds.
    pub fn place_at(&self, side: Side, arrival_ns: i64) -> Option<Place> {
        let at = self.exposure_clock(arrival_ns)?;
        let i = side as usize;
        if let Some(st) = try_lock(&self.state) {
            let arrival_ns = Some(arrival_ns);
            let place = st.unglided(i, at, arrival_ns);
            let asked = &mut *lock(&self.asked);
            asked.answers[i] = Some(Answer {
                at_ns: at,
                arrival_ns,
                place,
            });
            return asked.show(i, at, arrival_ns, place.map(|p| p.glided(at)));
        }
        self.place_while_solving(side, at)
    }

    /// What [`Hands::place_at`] answers while the solver is busy, for `at_ns` on the exposures'
    /// clock: the newest answer, carried. A glide goes on in it.
    #[doc(hidden)]
    pub fn place_while_solving(&self, side: Side, at_ns: i64) -> Option<Place> {
        let (i, asked) = (side as usize, &mut *lock(&self.asked));
        let answer = asked.answers[i]?;
        let dt_ns = at_ns - answer.at_ns;
        let place = answer.place.map(|p| p.carried(dt_ns).glided(at_ns));
        asked.show(i, at_ns, answer.arrival_ns.map(|t| t + dt_ns), place)
    }

    /// The light commands to put into the controllers' output reports now. Call it often: the
    /// second between two commands to one controller is kept here.
    pub fn due(&self, now_ns: i64) -> Vec<(Side, LedBlink)> {
        let mut lights = lock(&self.timing);
        for side in [Side::Left, Side::Right] {
            let i = side as usize;
            let silent = lights.heard_ns[i].is_some_and(|h| now_ns - h >= SILENT_NS);
            if silent && !std::mem::replace(&mut lights.gone[i], true) {
                lights.timing.silent(side);
            }
        }
        lights.timing.due(now_ns)
    }

    /// The command numbered `sequence` was handed to the app to send. The app sends it again
    /// until the system takes it, so this counts as the controller taking it.
    pub fn taken(&self, side: Side, sequence: u8, at_ns: i64) {
        lock(&self.timing).timing.taken(side, sequence, at_ns);
    }

    /// The controller in `side` is not connected any more: a lit one gets no "off" either.
    pub fn gone(&self, side: Side) {
        let mut lights = lock(&self.timing);
        lights.timing.gone(side);
        lights.tracking.gone(side);
        lights.gone[side as usize] = true;
    }

    /// The app ends the placing: from now on only "off" goes to each controller that may be lit, and
    /// nothing more is learned.
    pub fn finish(&self) {
        if let Some(learner) = &self.learner {
            learner.stop();
        }
        self.lights_off();
        lock(&self.timing).ended = true;
    }

    /// Only "off" goes to a controller from now on. No light report need come after this, so the
    /// notes are written here.
    fn lights_off(&self) {
        let news = {
            let timing = &mut lock(&self.timing).timing;
            timing.finish();
            timing.news()
        };
        write_down(news);
    }

    /// Only "off" may go to a controller from now on: the app ended the placing, or the headset is
    /// another one.
    pub(crate) fn finishing(&self) -> bool {
        lock(&self.timing).timing.finishing()
    }

    /// [`Hands::finish`] was called, every "off" went that may go, and the learner's thread is gone.
    /// Any thread may hold the last reference by then, the one that sends the head's pose too: none
    /// of them waits in the drop.
    pub fn finished(&self, now_ns: i64) -> bool {
        let lights = lock(&self.timing);
        let dark = lights.ended && lights.timing.finished(now_ns);
        dark && self.learner.as_ref().is_none_or(LearnerThread::ended)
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

/// The light timing's notes, into the log.
fn write_down(notes: Vec<String>) {
    for note in notes {
        tracing::debug!(%note, "light timing");
    }
}

/// `p` carried `dt_ns` along its speeds, at most [`CARRY_NS`] either way.
fn carried(p: Place, dt_ns: i64) -> Place {
    let dt = dt_ns.clamp(-CARRY_NS, CARRY_NS) as f32 * 1e-9;
    let turn = Quat::from_rotation_vector(scale(p.angular_velocity, dt));
    Place {
        position: std::array::from_fn(|k| p.position[k] + p.linear_velocity[k] * dt),
        orientation: (turn * p.orientation).normalized(),
        sensor_orientation: (turn * p.sensor_orientation).normalized(),
        ..p
    }
}

/// The library's place while it has one from recent lights, else the place where it last had
/// one, turned since by the controller's own turn and rate (`own`, in its own axes). `parts`:
/// what turns the motion sensor's axes into the light frame, and the grip's origin in that frame.
fn choose(
    solved: Option<sys::Hand>,
    held: Option<Held>,
    own: (Quat, Vec3),
    parts: (Quat, Vec3),
) -> Option<Place> {
    let (turn, grip) = parts;
    // The grip's origin, and its speed: the ring's, and the turn's about the ring.
    let at_grip = |origin: Vec3, speed: Vec3, light: Quat, rate: Vec3| {
        let g = light.rotate(grip);
        let swing = crate::math::cross(rate, g);
        let place = std::array::from_fn(|k| origin[k] + g[k]);
        (place, std::array::from_fn(|k| speed[k] + swing[k]))
    };
    if let Some(h) = solved {
        let orientation = from_xyzw(h.orientation);
        let (position, linear_velocity) =
            at_grip(h.position, h.velocity, orientation, h.angular_velocity);
        return Some(Place {
            position,
            orientation,
            sensor_orientation: (orientation * turn).normalized(),
            linear_velocity,
            angular_velocity: h.angular_velocity,
            tracked: true,
        });
    }
    let held = held?;
    let sensor = (held.align * own.0).normalized();
    let orientation = (sensor * turn.conjugate()).normalized();
    let rate = sensor.rotate(own.1);
    let (position, linear_velocity) = at_grip(held.position, [0.0; 3], orientation, rate);
    Some(Place {
        position,
        orientation,
        sensor_orientation: sensor,
        linear_velocity,
        angular_velocity: rate,
        tracked: false,
    })
}

/// The newest light that placed a hand and its newest report both lie within 250 ms before
/// `at_ns`. The library's own flags say so too, but its newest light and report are kept here.
fn recent(at_ns: i64, seen_ns: Option<i64>, given_ns: Option<i64>) -> bool {
    let fresh = |ns: Option<i64>| ns.is_some_and(|ns| at_ns - ns <= TRACKED_NS);
    fresh(seen_ns) && fresh(given_ns)
}

/// The library has a place for the hand, from lights within the last 250 ms, all of it finite.
fn placed(h: &sys::Hand) -> bool {
    let finite = h
        .position
        .iter()
        .chain(&h.orientation)
        .chain(&h.velocity)
        .chain(&h.angular_velocity);
    h.place_valid != 0 && h.place_tracked != 0 && finite.into_iter().all(|v| v.is_finite())
}

/// It placed the hand, within reach of the head.
fn is_hand(h: &sys::Hand, head: Option<[f64; 3]>) -> bool {
    placed(h) && head.is_some_and(|head| in_reach(h.position, head))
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
/// the two around it, or carried on from the newest two, at most [`HEAD_CARRY_NS`] past the
/// newest. An exposure before the oldest kept pose, or further past the newest, has none. A pose
/// report stamped `late_ns` after an exposure belongs to it.
fn head_at(poses: &[(u32, crate::math::Pose)], exposure_us: u32, late_ns: f64) -> Option<Rigid> {
    let own: Vec<f64> = poses
        .iter()
        .map(|(us, _)| f64::from(us.wrapping_sub(exposure_us) as i32) * 1e3 - late_ns)
        .collect();
    let n = own.len();
    if n < 2 || own[0] > 0.0 || own[n - 1] < -HEAD_CARRY_NS {
        return None;
    }
    let b = own
        .iter()
        .position(|&o| o >= 0.0)
        .unwrap_or(n)
        .clamp(1, n - 1);
    let a = b - 1;
    let step = (own[b] - own[a]).max(1e6);
    let part = -own[a] / step;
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
mod learn_tests;
#[cfg(test)]
pub(crate) mod learner_thread_tests;
#[cfg(test)]
mod solver_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sense::crc32;

    pub(crate) const T0: i64 = 1_000_000_000_000;

    pub(crate) fn sensor_calibration(h: &Hands, side: Side) -> sense::Calibration {
        lock(&h.state).hands[side as usize].calibration
    }

    pub(crate) fn calibration() -> Calibration {
        Calibration::parse(&calibration::tests::file(|_| {})).unwrap()
    }

    /// A Bluetooth report of a controller lying level, turning at `gyro` counts, its motion
    /// sensor at `ticks` and its clock at `device`, thirds of a microsecond.
    pub(crate) fn turning_report(n: u32, ticks: u32, device: u32, gyro: [i16; 3]) -> [u8; 78] {
        moving_report(n, ticks, device, gyro, [0, 2630, 3120])
    }

    /// The same, pushed by `accel` counts.
    pub(super) fn moving_report(
        n: u32,
        ticks: u32,
        device: u32,
        gyro: [i16; 3],
        accel: [i16; 3],
    ) -> [u8; 78] {
        let mut b = [0u8; 78];
        b[0] = REPORT_ID_BLUETOOTH;
        b[2..4].copy_from_slice(&[128, 128]);
        b[13..17].copy_from_slice(&n.to_le_bytes());
        for k in 0..3 {
            b[17 + k * 2..19 + k * 2].copy_from_slice(&gyro[k].to_le_bytes());
            b[23 + k * 2..25 + k * 2].copy_from_slice(&accel[k].to_le_bytes());
        }
        b[29..33].copy_from_slice(&ticks.to_le_bytes());
        b[49..53].copy_from_slice(&device.to_le_bytes());
        let crc = crc32(&[0xA1], &b[..74]);
        b[74..].copy_from_slice(&crc.to_le_bytes());
        b
    }

    /// The same, at rest.
    pub(crate) fn sense_report(n: u32, ticks: u32, device: u32) -> [u8; 78] {
        turning_report(n, ticks, device, [0; 3])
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

    /// A headset's motion packet with one sample taken at `us`: bit 0 of its status says the
    /// label is the moment.
    pub(crate) fn status_report(us: u32) -> Vec<u8> {
        let mut b = vec![0; 32 + 24];
        b[32..36].copy_from_slice(&us.to_le_bytes());
        b[32 + 22] = 1;
        b
    }

    /// The headset at the origin, level, at `us`.
    fn pose_report(us: u32) -> Vec<u8> {
        let mut b = vec![0; 512];
        b[..3].copy_from_slice(b"SLP");
        b[8..12].copy_from_slice(&us.to_le_bytes());
        b[28..32].copy_from_slice(&1f32.to_le_bytes());
        b
    }

    fn hands() -> Hands {
        Hands::new(Arc::new(Headset::new()), calibration()).unwrap()
    }

    /// Feeds `n` reports of `side` 15 ms apart from `at`, turning at `gyro`; the time after the
    /// last.
    fn turning(h: &Hands, side: Side, at: i64, n: u32, gyro: [i16; 3]) -> i64 {
        let mut t = at;
        for k in 0..n {
            let ticks = (t / 1000 * 3) as u32;
            h.motion(side, &turning_report(k, ticks, ticks, gyro), t);
            t += 15 * MS;
        }
        t
    }

    fn reports(h: &Hands, side: Side, at: i64, n: u32) -> i64 {
        turning(h, side, at, n, [0; 3])
    }

    /// A hand held where the library last placed it, as after a loss.
    fn held(h: &Hands, side: Side) {
        lock(&h.state).hands[side as usize].held = Some(Held {
            position: [0.2, 1.1, -0.4],
            align: Quat::IDENTITY,
        });
    }

    /// Runs both controllers, the headset and its exposures for `ms` from `*t`, with no light of a
    /// controller in any of them. How many commands went out.
    fn unseen(h: &Hands, t: &mut i64, ms: i64) -> usize {
        among_lamps(h, t, ms, 0)
    }

    /// The same, with `lamps` lights of the room in each exposure.
    fn among_lamps(h: &Hands, t: &mut i64, ms: i64, lamps: u8) -> usize {
        in_play(h, t, ms, lamps, 0, true)
    }

    /// The same, with controllers that shake at `gyro` counts, and a head's pose or none.
    fn in_play(h: &Hands, t: &mut i64, ms: i64, lamps: u8, gyro: i16, posed: bool) -> usize {
        let mut commands = 0;
        for _ in 0..ms {
            *t += MS;
            let us = (*t / 1000) as u32;
            h.headset.feed_motion(&status_report(us), *t).unwrap();
            if *t % 16_683_333 < MS {
                if posed {
                    h.headset.feed_pose(&pose_report(us), *t).unwrap();
                }
                let mut report = light_report(us, Some(300));
                report[64] = lamps;
                let _ = h.lights(&report, *t + 9 * MS);
            }
            for side in [Side::Left, Side::Right] {
                if *t % (15 * MS) < MS {
                    let back = if *t % (30 * MS) < MS { -1 } else { 1 };
                    turning(h, side, *t, 1, [gyro * back, 0, 0]);
                }
            }
            for (side, blink) in h.due(*t) {
                h.taken(side, blink.sequence, *t);
                commands += 1;
            }
        }
        commands
    }

    /// Two unseen controllers: `lights` itself takes each line that is due.
    #[test]
    fn the_log_tells_of_each_hands_light() {
        let h = hands();
        let mut t = T0;
        unseen(&h, &mut t, 90_000);
        let of = lock(&h.state).status.exposures;
        assert_eq!(h.light_lines(t, [0; 2], of), []);
        let due: Vec<String> = (h.light_lines(t + 60_000 * MS, [0; 2], of).iter())
            .map(|line| line.to_string())
            .collect();
        for (line, side) in due.iter().zip(["left", "right"]) {
            let start = format!("hand={side} delay_us=none found=0 steps_back=0 lights=none ");
            assert!(line.starts_with(&start), "{line}");
        }
        assert_eq!(due.len(), 2);
        h.finish();
        assert_eq!(h.light_lines(t + 200_000 * MS, [0; 2], of), []);
    }

    /// `lights` itself takes each line that is due. One of a silent controller says so, one that
    /// left has none, and the end of the placing ends them.
    #[test]
    fn the_log_tells_how_each_connected_hand_was_tracked() {
        let h = hands();
        let mut t = T0;
        among_lamps(&h, &mut t, 25_000, 1);
        let lines = |after_ms: i64| -> Vec<String> {
            let due = h.tracking_lines(t + after_ms * MS, 0, None, Default::default());
            due.iter().map(|line| line.to_string()).collect()
        };
        assert_eq!(lines(0), Vec::<String>::new());
        let due = lines(10_000);
        for (line, side) in due.iter().zip(["left", "right"]) {
            assert!(
                line.starts_with(&format!("hand={side} reports=3")),
                "{line}"
            );
            assert!(line.contains(" gaps=0 seen=0 of=29"), "{line}");
            let lights = " lights=1.0/0.0/0.0/0.0 matched=none ";
            assert!(line.contains(lights), "{line}");
        }
        assert_eq!(due.len(), 2);
        h.gone(Side::Left);
        let due = lines(20_000);
        assert_eq!(due.len(), 1);
        assert!(due[0].starts_with("hand=right reports=0 "), "{}", due[0]);
        h.finish();
        assert_eq!(lines(40_000), Vec::<String>::new());
    }

    /// Six lamps gave a hand a delay, and one of them is inside the picture. No hand's place explains
    /// that one. A controller that lies still does not move, and one that shakes does.
    #[test]
    fn the_log_counts_what_moves_and_what_no_hand_explains() {
        // 3 counts are 0.006 rad/s, 10 are 0.021.
        for (gyro, moves) in [(3, false), (10, true)] {
            let h = hands();
            let mut t = T0;
            in_play(&h, &mut t, 4_000, 0, gyro, true);
            in_play(&h, &mut t, 21_000, 6, gyro, true);
            let found = [Side::Left, Side::Right].map(|s| lock(&h.timing).timing.found(s));
            assert!(found.contains(&true));
            let due = h.tracking_lines(t + 10_000 * MS, 0, None, Default::default());
            for (line, found) in due.iter().map(|line| line.to_string()).zip(found) {
                let told = |key| tracking_log::tests::number(&line, key).to_string();
                let moving = if moves { told("of") } else { "0".into() };
                assert!(told("of") != "0" && told("moving") == moving, "{line}");
                let left = if found { "1.0/none" } else { "none/none" };
                assert_eq!(told("left_over"), left, "{line}");
            }
            assert_eq!(due.len(), 2);
        }
    }

    /// Each search that sees nothing leaves a note. A session of them keeps none.
    #[test]
    fn the_light_timings_notes_do_not_pile_up() {
        let h = hands();
        let mut t = T0;
        assert!(unseen(&h, &mut t, 60_000) > 20);
        let _ = h.lights(&light_report((t / 1000) as u32, None), t + 9 * MS);
        assert_eq!(lock(&h.timing).timing.news(), Vec::<String>::new());
        // Lamps that come up during a try look like a hand's light. The end notes its delay.
        let h = hands();
        let mut t = T0;
        unseen(&h, &mut t, 4_000);
        among_lamps(&h, &mut t, 6_000, 6);
        assert!([Side::Left, Side::Right]
            .iter()
            .any(|&s| lock(&h.timing).timing.found(s)));
        h.finish();
        assert_eq!(lock(&h.timing).timing.news(), Vec::<String>::new());
    }

    /// The burst lies in two quarter seconds of the clock, so its second fastest is of it as well.
    #[test]
    fn a_connections_burst_does_not_set_the_readings_clock() {
        let h = hands();
        let mut t = T0 + 200 * MS;
        for n in 0..70 {
            let device = (t / 1000 * 3) as u32;
            h.motion(Side::Left, &sense_report(n, device, device), t);
            t += MS;
        }
        assert_eq!(lock(&h.state).hands[0].given_ns, None);
        for n in 70..700 {
            let device = (t / 1000 * 3) as u32;
            h.motion(Side::Left, &sense_report(n, device, device), t + 9 * MS);
            t += 15 * MS;
        }
        let fastest = lock(&h.state).hands[0].clock.fastest().unwrap();
        let way = 9 * MS + T0 - i64::from((T0 / 1000 * 3) as u32) * 1000 / 3;
        assert!(
            (fastest - way).abs() < MS / 100,
            "{} us",
            (fastest - way) / 1000
        );
    }

    /// Lamps come into view during a try. The library places no hand by them, so the delay they
    /// gave stays unproven, until something places the hand. Nothing asks about it while the
    /// controller lies still, by its gyroscope, or while no exposure can be solved.
    #[test]
    fn a_found_delay_waits_for_the_solver() {
        let timing = |h: &Hands, f: fn(&Timing, Side) -> bool| {
            let lights = lock(&h.timing);
            [Side::Left, Side::Right].map(|side| f(&lights.timing, side))
        };
        // 3 counts are 0.006 rad/s, 10 are 0.021.
        for (gyro, posed, asked) in [(3, true, false), (10, true, true), (10, false, false)] {
            let h = hands();
            let mut t = T0;
            in_play(&h, &mut t, 4_000, 0, gyro, posed);
            in_play(&h, &mut t, 26_000, 6, gyro, posed);
            let found = timing(&h, Timing::found);
            assert!(found.contains(&true));
            assert_eq!(timing(&h, Timing::proven), [false; 2]);
            let doubts = timing(&h, Timing::asked).contains(&true);
            assert_eq!(doubts, asked, "{gyro} counts, posed {posed}");
            if !posed {
                continue;
            }
            for _ in 0..12_000 {
                for hand in &mut lock(&h.state).hands {
                    hand.placed = true;
                }
                in_play(&h, &mut t, 1, 6, gyro, posed);
            }
            assert_eq!(timing(&h, Timing::proven), found);
        }
    }

    /// Each time the library gives counts once, also when a second solve gives a time of its own.
    /// A place out of reach of the head is none.
    #[test]
    fn a_hand_counts_as_placed_by_each_solve_within_reach() {
        let mut state = HandState::new(Side::Left, Default::default(), HandStatus::default());
        let at = ORIGIN_NS + 5;
        let head = Some([0.0, 1.6, 0.0]);
        let mut take = |h: sys::Hand, head| {
            state.count(&h, at, head);
            (state.status.seen, std::mem::take(&mut state.placed))
        };
        assert_eq!(take(hand(0.2), head), (1, true));
        assert_eq!(take(hand(0.2), head), (1, false));
        let second = |x| sys::Hand {
            seen_ns: ORIGIN_NS + 1,
            ..hand(x)
        };
        assert_eq!(take(second(0.2), head), (2, true));
        assert_eq!(take(hand(1.6), head), (3, false));
        assert_eq!(take(second(0.2), None), (4, false));
        let after = sys::Hand {
            seen_ns: at + 1,
            ..hand(0.2)
        };
        assert_eq!(take(after, head), (4, false));
        assert_eq!(state.places.far, 1);
    }

    #[test]
    fn a_silent_controller_starts_over() {
        let h = hands();
        let t = reports(&h, Side::Left, T0, 60);
        // 400 ms of silence is a gap, 500 ms a new start.
        let t = reports(&h, Side::Left, t + 400 * MS, 10);
        assert_eq!(h.status().hands[0].restarts, 0);
        // The other hand goes on in the same library.
        lock(&h.state).hands[1].given_ns = Some(7);
        lock(&h.state).hands[0].places.far = 3;
        reports(&h, Side::Left, t + SILENT_NS, 10);
        assert_eq!(h.status().hands.map(|s| s.restarts), [1, 0]);
        assert_eq!(lock(&h.state).hands[0].places.far, 3, "the log counts on");
        assert_eq!(lock(&h.state).hands[1].given_ns, Some(7));
    }

    /// A clock that jumps is a new one after three reports in a row, not after one.
    #[test]
    fn a_controller_clock_that_jumps_starts_over() {
        let h = hands();
        let t = reports(&h, Side::Right, T0, 30);
        let jumped = |k: i64| ((t / 1000 * 3 + k * 45_000) as u32).wrapping_add(30_000_000);
        for k in 0..2 {
            h.motion(
                Side::Right,
                &sense_report(31, jumped(k), 1),
                t + k * 15 * MS,
            );
        }
        assert_eq!(h.status().hands[1].restarts, 0);
        h.motion(Side::Right, &sense_report(33, jumped(2), 1), t + 30 * MS);
        assert_eq!(h.status().hands.map(|s| s.restarts), [0, 1]);
    }

    /// One report held up 400 ms on its way neither restarts the hand nor the next one.
    #[test]
    fn a_single_late_report_restarts_nothing() {
        let h = hands();
        let t = reports(&h, Side::Left, T0, 30);
        let ticks = (t / 1000 * 3) as u32;
        h.motion(Side::Left, &sense_report(30, ticks, ticks), t + 400 * MS);
        reports(&h, Side::Left, t + 15 * MS, 1);
        // The ones after it come on time again.
        let t = reports(&h, Side::Left, t + 420 * MS, 20);
        assert_eq!(h.status().hands[0].restarts, 0, "{t}");
    }

    /// One report that came 40 ms sooner than any other does not set the controller's clock.
    #[test]
    fn a_single_early_report_does_not_move_a_clock() {
        let h = hands();
        let t = reports(&h, Side::Left, T0, 30);
        let fastest = || lock(&h.state).hands[0].clock.fastest().unwrap();
        let before = fastest();
        let ticks = ((t + 40 * MS) / 1000 * 3) as u32;
        h.motion(Side::Left, &sense_report(30, ticks, ticks), t);
        reports(&h, Side::Left, t + 15 * MS, 2);
        assert_eq!(fastest(), before);
    }

    /// One light report out of step is refused, three in a row are a new clock; one older than
    /// the newest is refused, and one much sooner than the others leaves the newest alone.
    #[test]
    fn a_headset_clock_that_jumps_starts_over() {
        let h = hands();
        let (us, t) = (5_000_000u32, T0);
        assert!(h.lights(&light_report(us, None), t).is_ok());
        let old = light_report(us - 16_683, None);
        assert_eq!(h.lights(&old, t + 17 * MS), Err(Refused::OutOfOrder));
        // 200 ms ahead of its arrival: refused, and the next real one is taken.
        let early = light_report(us + 216_683, None);
        assert_eq!(h.lights(&early, t + 17 * MS), Err(Refused::OutOfStep));
        assert!(h
            .lights(&light_report(us + 33_366, None), t + 34 * MS)
            .is_ok());
        let later = us + 2_000_000;
        for k in 0..2 {
            let arrival = t + 51 * MS + 17 * MS * i64::from(k);
            let out = h.lights(&light_report(later + k * 16_683, None), arrival);
            assert_eq!(out, Err(Refused::OutOfStep));
        }
        let taken = h.lights(&light_report(later + 2 * 16_683, None), t + 85 * MS);
        assert!(taken.is_ok());
        let newest = lock(&h.state).newest;
        let us = later + 2 * 16_683;
        assert_eq!(newest, Some((us, i64::from(us) * 1000 + ORIGIN_NS)));
    }

    /// A centre the factory's formula does not reach is no light; one inside is moved and given.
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
            place_valid: 1,
            place_tracked: 1,
            turn_tracked: 1,
            seen_ns: ORIGIN_NS,
        }
    }

    /// While the library has a recent place it is given; without one, the place it last had,
    /// still, turned by the controller's own turn since.
    #[test]
    fn a_lost_hand_stays_where_it_was_last_placed() {
        let turn = Quat::from_axis_angle([1.0, 0.0, 0.0], -0.877);
        let held = Held {
            position: [0.3, 1.1, -0.5],
            align: turn,
        };
        let still = (Quat::IDENTITY, [0.0; 3]);
        let p = choose(Some(hand(0.2)), Some(held), still, (turn, [0.0; 3])).unwrap();
        assert!(p.tracked && p.position == [0.2, 1.0, -0.4] && p.linear_velocity[0] == 1.0);
        // Lost: the place stays; the turn is the controller's own, a quarter turn about y,
        // turned by `align` (written out: x = sin(-0.4385), w = cos(-0.4385) times it).
        let quarter = Quat::from_axis_angle([0.0, 1.0, 0.0], std::f32::consts::FRAC_PI_2);
        let p = choose(
            None,
            Some(held),
            (quarter, [0.0, 2.0, 0.0]),
            (turn, [0.0; 3]),
        )
        .unwrap();
        assert!(!p.tracked && p.position == held.position && p.linear_velocity == [0.0; 3]);
        let near = |a: Quat, b: Quat| {
            (a.w - b.w).abs() + (a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs() < 1e-4
        };
        let (c, s) = {
            let half = std::f32::consts::FRAC_1_SQRT_2;
            (0.4385f32.cos() * half, 0.4385f32.sin() * half)
        };
        let want = Quat {
            w: c,
            x: -s,
            y: c,
            z: -s,
        };
        assert!(
            near(p.sensor_orientation, want),
            "{:?}",
            p.sensor_orientation
        );
        // The rate about the sensor's y, turned by `align`: (0, 2 cos 0.877, -2 sin 0.877).
        let rate = [0.0, 2.0 * 0.877f32.cos(), -2.0 * 0.877f32.sin()];
        assert!(
            (0..3).all(|k| (p.angular_velocity[k] - rate[k]).abs() < 1e-4),
            "{:?}",
            p.angular_velocity
        );
        assert_eq!(choose(None, None, still, (turn, [0.0; 3])), None);
    }

    /// The place given is the grip's origin, `grip` metres from the ring's in the light frame.
    #[test]
    fn the_grip_offset_is_applied() {
        let quarter = Quat::from_axis_angle([0.0, 1.0, 0.0], std::f32::consts::FRAC_PI_2);
        let mut h = hand(0.2);
        h.orientation = [quarter.x, quarter.y, quarter.z, quarter.w];
        let parts = (Quat::IDENTITY, [0.0, 0.0, 0.1]);
        let p = choose(Some(h), None, (Quat::IDENTITY, [0.0; 3]), parts).unwrap();
        // A quarter turn about y takes the light frame's +z to the world's +x.
        let want = [0.3, 1.0, -0.4];
        assert!(
            (0..3).all(|k| (p.position[k] - want[k]).abs() < 1e-6),
            "{:?}",
            p.position
        );
    }

    /// A held hand's turn is carried by its rate past its newest report, 80 ms at most, and its
    /// rate is zero beyond.
    #[test]
    fn a_held_turn_is_carried_like_the_assumed_one() {
        let h = hands();
        // 938 counts are 2 rad/s about an axis in the sensor's y-z plane.
        let t = turning(&h, Side::Left, T0, 30, [0, 605, 717]);
        let last = t - 15 * MS;
        let st = lock(&h.state);
        let sense = &st.hands[0].sense;
        let at = sense.sample_host_ns().unwrap();
        assert!((at - last).abs() < 2 * MS, "{}", (at - last) / MS);
        let (now, _) = carried_turn(sense, Some(at));
        for (ahead_ms, turned) in [(40, 0.08), (100, 0.16)] {
            let (q, rate) = carried_turn(sense, Some(at + ahead_ms * MS));
            assert!(
                (q.angle_to(now) - turned).abs() < 2e-3,
                "{ahead_ms}: {}",
                q.angle_to(now)
            );
            let norm = rate.iter().map(|r| r * r).sum::<f32>().sqrt();
            assert!(
                (norm - if ahead_ms > 80 { 0.0 } else { 2.0 }).abs() < 0.02,
                "{norm}"
            );
        }
    }

    /// Reports held up 450 ms and let through together are late by less and less: no new clock.
    #[test]
    fn a_burst_of_late_reports_restarts_nothing() {
        let h = hands();
        let t = reports(&h, Side::Left, T0, 60);
        let arrival = t + 450 * MS;
        for k in 0..30 {
            let ticks = ((t + k * 15 * MS) / 1000 * 3) as u32;
            h.motion(Side::Left, &sense_report(k as u32, ticks, ticks), arrival);
        }
        reports(&h, Side::Left, arrival + 15 * MS, 40);
        assert_eq!(h.status().hands[0].restarts, 0);
    }

    /// A moving hand's answer carried 20 ms: 1 m/s is 2 cm, 2 rad/s about y are 0.04 rad.
    #[test]
    fn an_answer_is_carried_by_its_speeds() {
        let mut h = hand(0.2);
        h.angular_velocity = [0.0, 2.0, 0.0];
        let parts = (Quat::IDENTITY, [0.0; 3]);
        let p = choose(Some(h), None, (Quat::IDENTITY, [0.0; 3]), parts).unwrap();
        let q = carried(p, 20 * MS);
        assert!((q.position[0] - 0.22).abs() < 1e-6 && q.tracked, "{q:?}");
        assert!((q.orientation.yaw() - 0.04).abs() < 1e-4, "{q:?}");
    }

    /// A place at `x` along the x axis, turned by `turn`. As many m/s as metres, so that a glide's
    /// speed is right when it equals its place.
    fn at(x: f32, turn: Quat, tracked: bool) -> Place {
        Place {
            position: [x, 1.0, -0.4],
            orientation: turn,
            sensor_orientation: turn,
            linear_velocity: [x, 0.0, 0.0],
            angular_velocity: [0.0; 3],
            tracked,
        }
    }

    /// A glide from `held` to `found`, from T0 on, asked 120 times a second until it is over.
    fn glide(held: Place, found: Place) -> Vec<Place> {
        let hand = Unglided {
            place: found,
            held: Some((T0, held)),
        };
        // It starts at the held place, also for a moment before.
        for before in [0, 30 * MS] {
            let p = hand.glided(T0 - before);
            assert_eq!(p.position, held.position);
            assert!(p.sensor_orientation.angle_to(held.sensor_orientation) < 1e-3);
        }
        let way: Vec<Place> = (0..=12)
            .map(|k| hand.glided(T0 + k * GLIDE_NS / 12))
            .collect();
        assert_eq!(way[12], found);
        // The start is on a clock that ended.
        assert_eq!(hand.glided(T0 - 60 * MS), found);
        assert!(way
            .iter()
            .all(|p| (p.linear_velocity[0] - p.position[0]).abs() < 1e-6 && p.tracked));
        way
    }

    /// A hand found 20, 40 or 90 cm away goes there in steps of an eighth of the way at most, the
    /// first of 2 %. So does its turn, up to a quarter turn; a longer one takes a sixth.
    #[test]
    fn a_glide_takes_small_steps_to_the_found_place() {
        let about = |angle| Quat::from_axis_angle([0.0, 0.6, 0.8], angle);
        for (way, turned, turn_most) in [(0.2, 0.1, 0.13), (0.4, 1.5, 0.135), (0.9, 3.1, 0.165)] {
            let on_the_way = glide(at(0.0, about(turned), false), at(way, about(0.0), true));
            let steps: Vec<[f32; 2]> = (on_the_way.windows(2))
                .map(|w| {
                    let turn = w[0].orientation.angle_to(w[1].orientation);
                    [(w[1].position[0] - w[0].position[0]) / way, turn / turned]
                })
                .collect();
            let longest = |k: usize| steps.iter().fold(0.0, |m: f32, s| m.max(s[k]));
            println!(
                "{way} m: first step {:.4}, longest {:.4}; turn {:.4}",
                steps[0][0],
                longest(0),
                longest(1)
            );
            assert!(steps.iter().all(|s| s[0] > 0.0) && longest(0) < 0.125);
            assert!(longest(1) < turn_most);
            assert!(steps[0][0] < 0.02 && steps[0][1] < 0.025);
        }
    }

    /// While the solver is busy both ends of a glide go on by their speeds: 20 ms at 1 m/s and 2 rad/s.
    #[test]
    fn both_ends_of_a_glide_are_carried() {
        let end = |x| Place {
            angular_velocity: [0.0, 2.0, 0.0],
            ..at(x, Quat::IDENTITY, true)
        };
        let hand = Unglided {
            place: end(1.0),
            held: Some((T0, end(-1.0))),
        };
        let later = hand.carried(20 * MS);
        let (from_ns, held) = later.held.unwrap();
        assert_eq!(from_ns, T0);
        for (p, x) in [(later.place, 1.02), (held, -1.02)] {
            assert!((p.position[0] - x).abs() < 1e-6 && (p.orientation.yaw() - 0.04).abs() < 1e-4);
        }
    }

    /// The turn goes the short way whatever the quaternions' signs, and a difference of nothing, or
    /// next to nothing, stays one.
    #[test]
    fn a_glides_turn_goes_the_short_way() {
        let about = |angle| Quat::from_axis_angle([0.0, 1.0, 0.0], angle);
        for (from, to) in [(3.0, -3.0), (0.2, 0.2), (0.2, 0.2 + 1e-7), (1.0, 1.5)] {
            let way = about(from).angle_to(about(to));
            for turn in [about(to), -about(to)] {
                let mut before = 0.0;
                for p in glide(at(0.0, about(from), false), at(0.0, turn, true)) {
                    let done = p.orientation.angle_to(about(from));
                    // A NaN is in no range.
                    assert!((before - 1e-3..way + 1e-3).contains(&done), "{from} {to}");
                    before = done;
                }
                assert!((before - way).abs() < 1e-3, "{from} {to}: {before}");
            }
        }
    }

    /// A question about an earlier moment, as the status asks for now, does not move the start of a
    /// glide back. One far earlier is on a clock that started over.
    #[test]
    fn a_glide_starts_at_the_newest_moment_shown() {
        let mut asked = Asked::default();
        let mut newest = |ms: i64, x: f32| {
            let place = Some(at(x, Quat::IDENTITY, false));
            assert_eq!(asked.show(1, T0 + ms * MS, None, place), place);
            let (at_ns, _, place) = asked.shown[1].unwrap();
            ((at_ns - T0) / MS, place.position[0])
        };
        assert_eq!(newest(0, 0.1), (0, 0.1));
        assert_eq!(newest(8, 0.2), (8, 0.2));
        assert_eq!(newest(8, 0.3), (8, 0.3));
        assert_eq!(newest(-27, 0.4), (8, 0.3));
        assert_eq!(newest(-43, 0.5), (-43, 0.5));
        assert!(asked.shown[0].is_none());
    }

    /// A glide that starts again for the same moment is one return. The jump kept is the furthest,
    /// from where the hand was shown held.
    #[test]
    fn the_log_counts_each_return_once() {
        let h = hands();
        let st = &mut *lock(&h.state);
        (st.hands[1].status.seen_ns, st.hands[1].given_ns) = (Some(T0), Some(T0));
        let mut found_from = |ms: i64, x: f32, tracked: bool| {
            let shown = (T0 + ms * MS, None, at(x, Quat::IDENTITY, tracked));
            let now = Unglided {
                place: at(0.5, Quat::IDENTITY, true),
                held: None,
            };
            st.glide(1, Some(shown), None, now);
            let places = st.hands[1].places;
            (places.returns, (places.jump_m * 1e3).round())
        };
        assert_eq!(found_from(0, 0.0, true), (0, 0.0), "it was not lost");
        assert_eq!(found_from(8, 0.4, false), (1, 100.0));
        assert_eq!(found_from(8, 0.3, false), (1, 100.0));
        assert_eq!(found_from(30, 0.1, false), (2, 400.0));
        assert_eq!(found_from(60, 0.3, false), (3, 400.0));
    }

    /// The exposures' clock starts over: a glide's start on the one before is worth nothing.
    #[test]
    fn a_glide_ends_with_its_clock() {
        let h = hands();
        let st = &mut *lock(&h.state);
        st.hands[0].glide = Some(Glide {
            from_ns: T0,
            held: Held {
                position: [0.0; 3],
                align: Quat::IDENTITY,
            },
        });
        st.restart();
        assert!(st.hands[0].glide.is_none());
    }

    #[test]
    fn a_place_out_of_reach_or_a_strange_time_is_not_taken() {
        let head = [0.0, 1.6, 0.0];
        assert!(in_reach([0.0, 0.2, 0.0], head) && !in_reach([0.0, 0.05, 0.0], head));
        assert!(!in_reach([1e30, 0.0, 0.0], head));
        let newest = ORIGIN_NS + 5;
        assert!(is_exposure(ORIGIN_NS, newest) && is_exposure(newest, newest));
        for ns in [i64::MIN, 0, ORIGIN_NS - 1, newest + 1, i64::MAX] {
            assert!(!is_exposure(ns, newest), "{ns}");
        }
    }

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
        let mut h = hand(0.2);
        h.place_tracked = 0;
        assert!(!placed(&h));
        h.place_tracked = 7;
        assert!(placed(&h));
    }

    /// A transfer holding the camera calibration whose lenses carry `focal`.
    pub(crate) fn transfer(focal: f32) -> Vec<u8> {
        let mut block = vec![0u8; 24 + 4 * 228];
        block[..4].copy_from_slice(b"SIE\x01");
        let size = block.len() as u16;
        block[4..6].copy_from_slice(&size.to_le_bytes());
        block[15] = 4;
        let file = calibration();
        for (c, cam) in file.cameras.iter().enumerate() {
            let at = 24 + c * 228;
            block[at] = c as u8;
            for (k, m) in cam.factory[..9].iter().enumerate() {
                let m = if k == 0 { focal } else { *m as f32 };
                block[at + 8 + k * 4..at + 12 + k * 4].copy_from_slice(&m.to_le_bytes());
            }
            for (k, d) in cam.factory[9..].iter().enumerate() {
                block[at + 44 + k * 8..at + 52 + k * 8].copy_from_slice(&d.to_le_bytes());
            }
        }
        let mut transfer = vec![0u8; 32 + 12];
        transfer[..4].copy_from_slice(b"VD\x00\x02");
        transfer[8] = 1;
        transfer[32..34].copy_from_slice(&CAMERA_CALIBRATION.to_le_bytes());
        transfer[36..40].copy_from_slice(&(block.len() as u32).to_le_bytes());
        transfer[40..44].copy_from_slice(&44u32.to_le_bytes());
        transfer.extend(&block);
        let len = transfer.len() as u32;
        transfer[4..8].copy_from_slice(&len.to_le_bytes());
        transfer
    }

    /// Nothing is placed until the headset is known to be the file's; another headset's
    /// calibration stops the placing for good and stays in the status.
    #[test]
    fn a_hand_is_placed_only_on_the_calibrations_headset() {
        let h = hands();
        reports(&h, Side::Left, T0, 3);
        held(&h, Side::Left);
        assert_eq!(h.status().headset, Match::Unknown);
        assert_eq!(h.place(Side::Left, T0), None, "unknown");
        assert_eq!(h.camera_calibration(b"not a transfer"), None);
        let focal = calibration().cameras[0].factory[0] as f32;
        assert_eq!(h.camera_calibration(&transfer(focal)), Some(true));
        assert!(h.place(Side::Left, T0).is_some(), "same");
        assert_eq!(h.camera_calibration(&transfer(focal + 1.0)), Some(false));
        assert_eq!(h.status().headset, Match::Foreign);
        assert_eq!(h.place(Side::Left, T0), None);
        assert_eq!(
            h.camera_calibration(&transfer(focal)),
            Some(false),
            "foreign for good"
        );
    }

    /// The asked moment reaches the exposures' clock through the headset's own clock, as the
    /// head's pose does, not through the light reports' slower way.
    #[test]
    fn hands_and_head_are_placed_for_the_same_moment() {
        let headset = Arc::new(Headset::new());
        let h = Hands::new(headset.clone(), calibration()).unwrap();
        // Motion samples arrive 1 ms after they are taken: host = headset + 1 ms.
        for k in 0..50u32 {
            let us = 5_000_000 + k * 1_000;
            headset
                .feed_motion(&status_report(us), T0 + i64::from(k) * MS + MS)
                .unwrap();
        }
        // An exposure at 5,033,000 µs whose lights arrive 9 ms later.
        h.lights(&light_report(5_033_000, None), T0 + 42 * MS)
            .unwrap();
        // T0 + 34 ms is the headset's 5,033,000 µs: the exposure's own moment.
        assert_eq!(
            h.exposure_clock(T0 + 34 * MS),
            Some(5_033_000_000 + ORIGIN_NS)
        );
        assert_eq!(
            h.exposure_clock(T0 + 45 * MS),
            Some(5_044_000_000 + ORIGIN_NS)
        );
    }

    /// A report's moment, the numbers by hand: measured at the controller's 1,000 ms, which
    /// reaches the host 5 ms later at its fastest; an exposure at the headset's 2,000 ms reaches
    /// the host at 1,009 ms at its fastest, so the host's 1,005 ms is the headset's 1,996 ms;
    /// 7.75 ms of the motion clock's lateness off, 1 s of origin on.
    #[test]
    fn a_reports_moment_is_on_the_exposures_clock() {
        let controller = 1_005_000_000 - 1_000_000_000;
        let cameras = 1_009_000_000 - 2_000_000_000;
        let t = report_time(1_000_000_000, controller, cameras, 7.75e6);
        assert_eq!(t, 2_988_250_000);
    }

    /// A report that arrives while a light report is being solved waits in the queue and is
    /// given to the library, in order, by whoever takes the solver next.
    #[test]
    fn a_report_waits_for_the_solver_and_keeps_its_order() {
        let h = hands();
        reports(&h, Side::Right, T0, 3);
        let guard = lock(&h.state);
        let ticks = |t: i64| (t / 1000 * 3) as u32;
        let t = T0 + 45 * MS;
        // From another thread, which must come back while the solver is held.
        let (done, returned) = std::sync::mpsc::channel();
        let (back, queued, heard) = std::thread::scope(|scope| {
            scope.spawn(|| {
                h.motion(Side::Right, &sense_report(3, ticks(t), ticks(t)), t);
                let second = sense_report(4, ticks(t + 15 * MS), 0);
                h.motion(Side::Right, &second, t + 15 * MS);
                done.send(()).unwrap();
            });
            let back = returned.recv_timeout(std::time::Duration::from_secs(2));
            let queued = lock(&h.queue).len();
            let heard = guard.hands[1].heard_ns;
            // Let go before the thread is joined, so a call that waits fails here, not hangs.
            drop(guard);
            (back, queued, heard)
        });
        assert!(back.is_ok(), "the call waited for the solver");
        assert_eq!((queued, heard), (2, Some(T0 + 30 * MS)));
        h.give_queued();
        assert!(lock(&h.queue).is_empty());
        let st = lock(&h.state);
        assert_eq!(st.hands[1].heard_ns, Some(t + 15 * MS));
        assert_eq!(st.hands[1].ticks, Some(i64::from(ticks(t + 15 * MS))));
    }

    /// While the solver is busy a place is its newest answer carried by the answer's speeds; it
    /// agrees with the answer taken under the lock.
    #[test]
    fn a_place_asked_while_the_solver_is_busy_is_carried() {
        let headset = Arc::new(Headset::new());
        let h = Hands::new(headset.clone(), calibration()).unwrap();
        let focal = calibration().cameras[0].factory[0] as f32;
        h.camera_calibration(&transfer(focal));
        for k in 0..200u32 {
            let us = 5_000_000 + k * 1_000;
            headset
                .feed_motion(&status_report(us), T0 + i64::from(k) * MS)
                .unwrap();
        }
        h.lights(&light_report(5_100_000, None), T0 + 109 * MS)
            .unwrap();
        let t = turning(&h, Side::Left, T0 + 110 * MS, 6, [0, 605, 717]);
        held(&h, Side::Left);
        let first = h.place_at(Side::Left, t).unwrap();
        let asked = t + 20 * MS;
        let busy = {
            let _solving = lock(&h.state);
            h.place_at(Side::Left, asked).unwrap()
        };
        let free = h.place_at(Side::Left, asked).unwrap();
        let apart = (0..3).map(|k| (busy.position[k] - free.position[k]).abs());
        assert!(apart.fold(0.0, f32::max) < 1e-4, "{busy:?} {free:?}");
        assert!(busy.sensor_orientation.angle_to(free.sensor_orientation) < 2e-3);
        // 20 ms at 2 rad/s.
        assert!((busy.sensor_orientation.angle_to(first.sensor_orientation) - 0.04).abs() < 2e-3);
        // Carried 50 ms at most from the newest answer, the one asked last.
        let far = {
            let _solving = lock(&h.state);
            h.place_at(Side::Left, t + 500 * MS).unwrap()
        };
        assert!((far.sensor_orientation.angle_to(free.sensor_orientation) - 0.1).abs() < 2e-3);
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
        // Between the two, and past the newest, no further than 100 ms past it.
        let x = |us: u32| head_at(&poses, us, 0.0).map(|r| r.p[0]);
        assert!((x(9_000).unwrap() - 0.05).abs() < 1e-6);
        assert!((x(25_000).unwrap() - 0.15).abs() < 1e-6);
        assert!(x(117_000).is_some() && x(117_001).is_none());
        // Before the oldest kept pose there is none, nor with one pose alone.
        assert!(x(999).is_none());
        assert!(head_at(&poses[..1], 9_000, 0.0).is_none());
        // A pose stamped 8 ms after the exposure belongs to it.
        let late = head_at(&poses, 9_000, 8e6).unwrap().p[0];
        assert!((late - 0.1).abs() < 1e-6);
    }
}
