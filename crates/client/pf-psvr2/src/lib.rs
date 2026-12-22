//! The PS VR2 headset as bytes: its USB reports in, a head pose predicted to any moment out.
//!
//! No USB here: the crate parses what the transport read and builds the control requests it sends
//! (`psvr2::protocol::encode_control`). Each packet comes with the moment it arrived, on one
//! monotonic nanosecond clock, the clock later asked about:
//!
//! | Stream | Interface, endpoint | Rate | Goes to |
//! |---|---|---|---|
//! | Pose | 3, bulk `0x83` | 60 a second, about 21 ms old | [`Headset::feed_pose`] |
//! | Motion sensor and status | 7 alternate 1, interrupt `0x88` | 500 a second, 4 samples each | [`Headset::feed_motion`] |
//! | Gaze | 5, bulk `0x85`, after the gaze-enable SET of report `0x0C` | 120 a second | [`parse_gaze`] |
//! | Lights the cameras saw | 8, bulk `0x89` | one an exposure | [`LightReport`] |
//! | Camera calibration | 10, bulk `0x8B` | not known yet | [`calibration_entries`] |
//!
//! The transport may send SET `0x0C` (gaze), `0x12` (brightness), `0x0B` (camera mode) and GET
//! `0x8F` (lens calibration), and nothing else. Never GET `0x80`, never a scan of report numbers.
//! Open the motion stream first: a pose left in its endpoint by an earlier reader is then refused
//! as stale. Send the gaze SET again after 500 ms of silence: a display change ends the stream.
//!
//! [`Controllers`] takes the Sense controllers' HID input reports. [`Headset::pose_at`] is the
//! presenter's call: OpenVR's tracking space, metres, +x right, +y up from the floor (module
//! `floor`), -z forward. [`summary`] says what is in a [`recording`] of `tools/psvr2-recorder`. The
//! head tracker is Halliday's, copied with its notices under `src/vendor/halliday`.

mod cameras;
mod controllers;
mod floor;
mod gaze;
#[cfg(feature = "hands")]
pub mod hands;
mod headset;
pub mod light_timing;
pub mod summary;

pub use cameras::{
    calibration_entries, CameraCalibration, CameraLens, CameraLink, Light, LightReport, CAMERAS,
    CAMERA_CALIBRATION, LIGHT_REPORT_SIZE,
};
pub use controllers::{
    Controllers, HandPose, Inputs, Output, Play, Power, Report, Side, CABLE_REPORT_LEN, SILENT_NS,
};
pub use floor::FloorMove;
pub use gaze::{parse_gaze, Eye, Gaze, GAZE_REPORT_SIZE};
pub use headset::{Headset, PredictedPose, Refused};

// The copied files keep upstream's formatting.
#[rustfmt::skip]
#[path = "vendor/halliday/math.rs"]
pub mod math;
#[rustfmt::skip]
#[path = "vendor/halliday/recording.rs"]
pub mod recording;
#[rustfmt::skip]
#[path = "vendor/halliday/sense.rs"]
pub mod sense;
#[rustfmt::skip]
#[path = "vendor/halliday/sense_orientation_history.rs"]
mod sense_orientation_history;

#[rustfmt::skip]
#[path = "vendor/halliday/psvr2"]
pub mod psvr2 {
    pub mod protocol;
}

#[rustfmt::skip]
#[path = "vendor/halliday/tracking"]
pub mod tracking {
    pub mod clock;
    pub mod head;
    pub mod place;
    pub mod replay;

    pub use head::{HeadPose, HeadTracker, HeadsetStatus, TrackedHeadPose, TrackerConfig};
}
