//! Amlogic's hardware video decoder on CoreELEC.
//!
//! The kernel decodes and shows the picture itself: an access unit written to an
//! `/dev/amstream_*` port comes out on the video plane, under the framebuffer the UI draws in.
//! No picture ever reaches the caller. The same device nodes and request codes serve the 4.9
//! kernel of CoreELEC 21 and the 5.15 kernel of CoreELEC 22, so one 64-bit program runs on both.
//!
//! [`Decoder`] owns the port. [`caps`] says which codecs the SoC decodes.

mod profile;

#[cfg(target_os = "linux")]
mod decoder;

pub use profile::{parse_profile, Caps};

#[cfg(target_os = "linux")]
pub use decoder::{caps, place, Config, Decoder, Rect};
