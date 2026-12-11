//! A stream below the run loop: what the decoder is fed, the counters the overlay reads, and
//! the speed test over a session that streams nothing.
pub mod probe;
mod stats;

pub use stats::StreamStats;
