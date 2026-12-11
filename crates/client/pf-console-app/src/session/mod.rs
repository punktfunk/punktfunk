//! A stream below the run loop: what the decoder is fed, the counters the overlay reads, and
//! the speed test over a session that streams nothing.
pub mod audio;
pub mod audio_out;
pub mod probe;
pub mod pump;
pub mod stage;
mod stats;
pub mod timeline;

pub use stats::StreamStats;
