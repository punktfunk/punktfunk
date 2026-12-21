//! The six calls of `pf_hands.h`, declared by hand. The library is not in this repository: the
//! `hands` feature links it from `PF_HANDS_LIB_DIR`. Layouts follow the header field by field.

use std::ffi::c_int;
use std::ptr::NonNull;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pose {
    pub position: [f32; 3],
    /// x, y, z, w.
    pub orientation: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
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

#[repr(C)]
struct Opaque {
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
}

/// One `pf_hands` object. It is not `Sync`, so no two of its calls run at once.
pub struct Tracker(NonNull<Opaque>);

// SAFETY: the library keeps no thread-local or global state, so one object may move between
// threads. Calls never overlap: `Tracker` is not `Sync`, and the mutating ones take `&mut self`.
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

    pub fn lights(&mut self, t_ns: i64, head: Pose, lights: &[Vec<Light>; 4]) {
        let at: [*const Light; 4] = std::array::from_fn(|c| lights[c].as_ptr());
        let count: [u32; 4] = std::array::from_fn(|c| lights[c].len() as u32);
        // SAFETY: a live object; camera c's pointer is readable for `count[c]` lights.
        unsafe { pf_hands_lights(self.0.as_ptr(), t_ns, head, at.as_ptr(), count.as_ptr()) }
    }

    pub fn pose(&self, side: usize, at_ns: i64) -> Option<Hand> {
        let mut out = Hand::default();
        // SAFETY: a live object; `out` is a local the call writes whole or leaves alone.
        let seen = unsafe { pf_hands_pose(self.0.as_ptr(), side as c_int, at_ns, &mut out) };
        seen.then_some(out)
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        // SAFETY: the object from `pf_hands_new`, freed once.
        unsafe { pf_hands_free(self.0.as_ptr()) }
    }
}

/// The header's sizes and offsets, from a C program the build script runs against it.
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
};
