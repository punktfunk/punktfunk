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
//!
//! The transport sends only what Halliday sends on every start: SET `0x0C` (gaze), `0x12`
//! (brightness), `0x0B` (camera mode) and GET `0x8F` (lens calibration). Never GET `0x80`, never a
//! scan of report numbers. Open the motion stream first: a pose left in its endpoint by an earlier
//! reader is then refused as stale. The gaze stream stops after a display change: send its SET
//! again when it has been silent for 500 ms.
//!
//! The Sense controllers are HID devices of their own: [`Controllers`] takes their input reports
//! and gives their poses and the output reports due.
//! [`Headset::pose_at`] is the presenter's call: OpenVR's tracking space, metres, right-handed,
//! +x right, +y up, -z forward. The tracker under it is Halliday's (`tracking::head`), copied with
//! its notices under `src/vendor/halliday`.

mod controllers;
mod gaze;
mod headset;

pub use controllers::{
    Controllers, HandPose, Inputs, Output, Play, Power, Report, Side, CABLE_REPORT_LEN,
};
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
