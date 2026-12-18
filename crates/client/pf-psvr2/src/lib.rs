//! The PS VR2 headset as bytes: its USB reports in, a head pose predicted to any moment out.
//!
//! The parsers and the head tracker are Halliday's, copied with their notices under
//! `src/vendor/halliday`.

// The copied files keep upstream's formatting.
#[rustfmt::skip]
#[path = "vendor/halliday/math.rs"]
pub mod math;
#[rustfmt::skip]
#[path = "vendor/halliday/recording.rs"]
pub mod recording;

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
