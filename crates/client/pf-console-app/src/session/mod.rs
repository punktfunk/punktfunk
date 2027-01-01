//! A stream: the handshake and the decoder and audio route the Switch and PS5 build for it
//! through their platform, what the decoder is fed, the counters the overlay reads, and the
//! speed test over a session that streams nothing.
pub mod audio;
pub mod audio_out;
mod connect;
pub mod haptics;
mod pad_speaker;
mod pipeline;
pub mod probe;
pub mod pump;
pub mod stage;
mod stats;
pub mod timeline;

pub use connect::{connect, ConnectAttempt, ConnectParams, Connected, InputSender};
pub use pipeline::Media;
pub use stats::StreamStats;
