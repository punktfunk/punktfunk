//! The calls of `hands/pf_hands.h` and `hands/pf_hands_learn.h`, declared by hand. `build.rs`
//! compiles the libraries behind them. Layouts follow the headers field by field.

use std::ffi::c_int;
use std::ptr::NonNull;

use serde::{Deserialize, Serialize};

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Pose {
    pub position: [f32; 3],
    /// x, y, z, w.
    pub orientation: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    pub fx: f32,
    pub fy: f32,
    pub cx: f32,
    pub cy: f32,
    pub kb4: [f32; 4],
    pub width: c_int,
    pub height: c_int,
    pub in_head: Pose,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Led {
    pub position: [f32; 3],
    pub normal: [f32; 3],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Controller {
    pub leds: [Led; 17],
    pub imu_turn: [f32; 4],
    pub imu_place: [f32; 3],
    pub accel_end: [f32; 3],
    pub led_visibility: f32,
    pub gyro_end: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Light {
    pub x: f32,
    pub y: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Hand {
    pub position: [f32; 3],
    pub orientation: [f32; 4],
    pub velocity: [f32; 3],
    pub angular_velocity: [f32; 3],
    /// C `bool`s, read as bytes: anything but 0 is true, and no value is undefined behaviour.
    pub place_valid: u8,
    pub place_tracked: u8,
    pub turn_tracked: u8,
    pub seen_ns: i64,
}

/// What the solver did for one hand: `pf_counts`, field by field.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Counts {
    pub poses: u32,
    pub matched: u32,
    pub searches: u32,
    pub found: u32,
    pub out_of_budget: u32,
    pub no_candidate: u32,
    pub bad_fit: u32,
    pub low_coverage: u32,
    pub rival: u32,
    pub unconfirmed: u32,
    pub filter_refused: u32,
    pub slip: u32,
}

impl std::ops::AddAssign for Counts {
    fn add_assign(&mut self, more: Counts) {
        self.poses += more.poses;
        self.matched += more.matched;
        self.searches += more.searches;
        self.found += more.found;
        self.out_of_budget += more.out_of_budget;
        self.no_candidate += more.no_candidate;
        self.bad_fit += more.bad_fit;
        self.low_coverage += more.low_coverage;
        self.rival += more.rival;
        self.unconfirmed += more.unconfirmed;
        self.filter_refused += more.filter_refused;
        self.slip += more.slip;
    }
}

/// The learner's rig and the numbers of its newest fit: `pf_hands_learned`. The stored file holds
/// it by these names.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Learned {
    /// The rig, for [`Tracker::new`]. A camera not learned has a picture of one pixel: give the
    /// tracker no lights of it.
    pub cameras: [Camera; 4],
    /// 0 while no rig passed the checks; counts up with each one worth swapping in.
    pub version: u32,
    /// Bit c: camera c is learned.
    pub learned: u32,
    /// C `bool`s, read as bytes. `stale`: a camera has moved since.
    pub stale: u8,
    pub done: u8,
    /// The checks the newest fit failed: [`super::learn::check`].
    pub refused: u32,
    pub fits: u32,
    pub starts: u32,
    pub poses: u32,
    pub cells: u32,
    pub lights: [u32; 4],
    pub faced: [u32; 4],
    pub explained: [f32; 4],
    pub left_px: f32,
    pub halves_px: f32,
    pub unseen_px: f32,
    pub turned_deg: [f32; 4],
    pub moved_mm: [f32; 4],
    pub size: [f32; 4],
}

#[repr(C)]
struct Opaque {
    _private: [u8; 0],
}

#[repr(C)]
pub struct LearnOpaque {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn pf_hands_new(
        cameras: *const Camera,
        left: *const Controller,
        right: *const Controller,
    ) -> *mut Opaque;
    fn pf_hands_free(hands: *mut Opaque);
    fn pf_hands_lever(hands: *mut Opaque, side: c_int, lever: *const f32);
    fn pf_hands_motion(
        hands: *mut Opaque,
        side: c_int,
        t_ns: i64,
        gyro: *const f32,
        accel: *const f32,
        turn: *const f32,
    );
    fn pf_hands_lights(
        hands: *mut Opaque,
        t_ns: i64,
        head: Pose,
        lights: *const *const Light,
        count: *const u32,
    );
    fn pf_hands_pose(hands: *const Opaque, side: c_int, at_ns: i64, out: *mut Hand) -> bool;
    fn pf_hands_take_counts(hands: *mut Opaque, side: c_int, out: *mut Counts);

    pub fn pf_hands_learn_new(
        factory: *const Camera,
        known: *const Camera,
        left: *const Controller,
        right: *const Controller,
    ) -> *mut LearnOpaque;
    pub fn pf_hands_learn_free(learn: *mut LearnOpaque);
    pub fn pf_hands_learn_add(
        learn: *mut LearnOpaque,
        t_ns: i64,
        lights: *const *const Light,
        count: *const u32,
    ) -> bool;
    pub fn pf_hands_learn_work(learn: *mut LearnOpaque) -> bool;
    pub fn pf_hands_learn_result(learn: *const LearnOpaque, out: *mut Learned) -> bool;
    #[cfg(test)]
    pub fn pf_hands_learn_ignore(learn: *mut LearnOpaque, checks: u32);
}

/// One `pf_hands` object. It is not `Sync`, so no two of its calls run at once.
pub struct Tracker(NonNull<Opaque>);

// SAFETY: the library ties nothing to a thread, so one object may move between threads. The one
// static that all objects share is Eigen's cache sizes: set once, under C++'s guard, then read. Calls never overlap: `Tracker` is not `Sync`, and the mutating ones take `&mut self`.
unsafe impl Send for Tracker {}

impl Tracker {
    /// `None` when the library refuses the rig.
    pub fn new(cameras: &[Camera; 4], left: &Controller, right: &Controller) -> Option<Tracker> {
        // SAFETY: four cameras and two controllers, read during the call only.
        let raw = unsafe { pf_hands_new(cameras.as_ptr(), left, right) };
        NonNull::new(raw).map(Tracker)
    }

    pub fn lever(&mut self, side: usize, lever: &[f32; 3]) {
        // SAFETY: a live object; three floats read during the call.
        unsafe { pf_hands_lever(self.0.as_ptr(), side as c_int, lever.as_ptr()) }
    }

    pub fn motion(
        &mut self,
        side: usize,
        t_ns: i64,
        gyro: &[f32; 3],
        accel: &[f32; 3],
        turn: &[f32; 4],
    ) {
        let (obj, side) = (self.0.as_ptr(), side as c_int);
        // SAFETY: a live object; each array read during the call.
        unsafe {
            pf_hands_motion(
                obj,
                side,
                t_ns,
                gyro.as_ptr(),
                accel.as_ptr(),
                turn.as_ptr(),
            )
        }
    }

    pub fn lights(&mut self, t_ns: i64, head: Pose, lights: &[impl AsRef<[Light]>; 4]) {
        let lights = lights.each_ref().map(AsRef::as_ref);
        let at = lights.map(<[Light]>::as_ptr);
        let count = lights.map(|l| l.len() as u32);
        // SAFETY: a live object; camera c's pointer is readable for `count[c]` lights.
        unsafe { pf_hands_lights(self.0.as_ptr(), t_ns, head, at.as_ptr(), count.as_ptr()) }
    }

    pub fn pose(&self, side: usize, at_ns: i64) -> Option<Hand> {
        let mut out = Hand::default();
        // SAFETY: a live object; `out` is a local the call writes whole or leaves alone.
        let seen = unsafe { pf_hands_pose(self.0.as_ptr(), side as c_int, at_ns, &mut out) };
        seen.then_some(out)
    }

    /// What it did for a hand since the last call.
    pub fn take_counts(&mut self, side: usize) -> Counts {
        let mut out = Counts::default();
        // SAFETY: a live object; `out` is a local the call writes whole or leaves alone.
        unsafe { pf_hands_take_counts(self.0.as_ptr(), side as c_int, &mut out) };
        out
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        // SAFETY: the object from `pf_hands_new`, freed once.
        unsafe { pf_hands_free(self.0.as_ptr()) }
    }
}

/// The headers' sizes and offsets, from a C program the build script runs against them.
mod header {
    include!(concat!(env!("OUT_DIR"), "/pf_hands_layout.rs"));
}

// A header that changed a struct stops the build here.
const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<Pose>() == header::POSE && size_of::<Camera>() == header::CAMERA);
    assert!(size_of::<Led>() == header::LED && size_of::<Controller>() == header::CONTROLLER);
    assert!(size_of::<Light>() == header::LIGHT && size_of::<Hand>() == header::HAND);
    assert!(offset_of!(Pose, position) == header::POSE_POSITION);
    assert!(offset_of!(Pose, orientation) == header::POSE_ORIENTATION);
    assert!(
        offset_of!(Camera, fx) == header::CAMERA_FX && offset_of!(Camera, fy) == header::CAMERA_FY
    );
    assert!(
        offset_of!(Camera, cx) == header::CAMERA_CX && offset_of!(Camera, cy) == header::CAMERA_CY
    );
    assert!(offset_of!(Camera, kb4) == header::CAMERA_KB4);
    assert!(offset_of!(Camera, width) == header::CAMERA_WIDTH);
    assert!(offset_of!(Camera, height) == header::CAMERA_HEIGHT);
    assert!(offset_of!(Camera, in_head) == header::CAMERA_IN_HEAD);
    assert!(offset_of!(Led, position) == header::LED_POSITION);
    assert!(offset_of!(Led, normal) == header::LED_NORMAL);
    assert!(offset_of!(Controller, leds) == header::CONTROLLER_LEDS);
    assert!(offset_of!(Controller, imu_turn) == header::CONTROLLER_IMU_TURN);
    assert!(offset_of!(Controller, imu_place) == header::CONTROLLER_IMU_PLACE);
    assert!(offset_of!(Controller, accel_end) == header::CONTROLLER_ACCEL_END);
    assert!(offset_of!(Controller, led_visibility) == header::CONTROLLER_LED_VISIBILITY);
    assert!(offset_of!(Controller, gyro_end) == header::CONTROLLER_GYRO_END);
    assert!(offset_of!(Light, x) == header::LIGHT_X && offset_of!(Light, y) == header::LIGHT_Y);
    assert!(offset_of!(Hand, position) == header::HAND_POSITION);
    assert!(offset_of!(Hand, orientation) == header::HAND_ORIENTATION);
    assert!(offset_of!(Hand, velocity) == header::HAND_VELOCITY);
    assert!(offset_of!(Hand, angular_velocity) == header::HAND_ANGULAR_VELOCITY);
    assert!(offset_of!(Hand, place_valid) == header::HAND_PLACE_VALID);
    assert!(offset_of!(Hand, place_tracked) == header::HAND_PLACE_TRACKED);
    assert!(offset_of!(Hand, turn_tracked) == header::HAND_TURN_TRACKED);
    assert!(offset_of!(Hand, seen_ns) == header::HAND_SEEN_NS);
    assert!(size_of::<Counts>() == header::COUNTS);
    assert!(offset_of!(Counts, poses) == header::COUNTS_POSES);
    assert!(offset_of!(Counts, matched) == header::COUNTS_MATCHED);
    assert!(offset_of!(Counts, searches) == header::COUNTS_SEARCHES);
    assert!(offset_of!(Counts, found) == header::COUNTS_FOUND);
    assert!(offset_of!(Counts, out_of_budget) == header::COUNTS_OUT_OF_BUDGET);
    assert!(offset_of!(Counts, no_candidate) == header::COUNTS_NO_CANDIDATE);
    assert!(offset_of!(Counts, bad_fit) == header::COUNTS_BAD_FIT);
    assert!(offset_of!(Counts, low_coverage) == header::COUNTS_LOW_COVERAGE);
    assert!(offset_of!(Counts, rival) == header::COUNTS_RIVAL);
    assert!(offset_of!(Counts, unconfirmed) == header::COUNTS_UNCONFIRMED);
    assert!(offset_of!(Counts, filter_refused) == header::COUNTS_FILTER_REFUSED);
    assert!(offset_of!(Counts, slip) == header::COUNTS_SLIP);
    assert!(size_of::<Learned>() == header::HANDS_LEARNED);
    assert!(offset_of!(Learned, cameras) == header::HANDS_LEARNED_CAMERAS);
    assert!(offset_of!(Learned, version) == header::HANDS_LEARNED_VERSION);
    assert!(offset_of!(Learned, learned) == header::HANDS_LEARNED_LEARNED);
    assert!(offset_of!(Learned, stale) == header::HANDS_LEARNED_STALE);
    assert!(offset_of!(Learned, done) == header::HANDS_LEARNED_DONE);
    assert!(offset_of!(Learned, refused) == header::HANDS_LEARNED_REFUSED);
    assert!(offset_of!(Learned, fits) == header::HANDS_LEARNED_FITS);
    assert!(offset_of!(Learned, starts) == header::HANDS_LEARNED_STARTS);
    assert!(offset_of!(Learned, poses) == header::HANDS_LEARNED_POSES);
    assert!(offset_of!(Learned, cells) == header::HANDS_LEARNED_CELLS);
    assert!(offset_of!(Learned, lights) == header::HANDS_LEARNED_LIGHTS);
    assert!(offset_of!(Learned, faced) == header::HANDS_LEARNED_FACED);
    assert!(offset_of!(Learned, explained) == header::HANDS_LEARNED_EXPLAINED);
    assert!(offset_of!(Learned, left_px) == header::HANDS_LEARNED_LEFT_PX);
    assert!(offset_of!(Learned, halves_px) == header::HANDS_LEARNED_HALVES_PX);
    assert!(offset_of!(Learned, unseen_px) == header::HANDS_LEARNED_UNSEEN_PX);
    assert!(offset_of!(Learned, turned_deg) == header::HANDS_LEARNED_TURNED_DEG);
    assert!(offset_of!(Learned, moved_mm) == header::HANDS_LEARNED_MOVED_MM);
    assert!(offset_of!(Learned, size) == header::HANDS_LEARNED_SIZE);
};
