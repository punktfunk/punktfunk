//! The `client` module of a build without the `quic` feature: the rules a client needs whatever
//! transport it speaks. The browser client speaks WebTransport and builds this crate that way.
//!
//! With `quic`, `client/mod.rs` is the module instead. It declares the same files and re-exports
//! the same names, so a path is the same in both builds. Nothing declared here may use a
//! dependency `quic` brings in: CI lints this build for wasm, where such a use does not compile.

mod feedback;
pub use self::feedback::FeedbackOut;
mod frame_report;
pub use self::frame_report::{now_us, picture_out_us, FrameReport, PtsIndex};
mod loss_window;
pub use self::loss_window::LossWindow;
mod recovery;
pub use self::recovery::{
    Arrival, Decoded, FrameOrder, RecoveryAsk, RecoveryDriver, RecoveryEvent, RecoveryStep, Shown,
};
mod session_end;
pub use self::session_end::{end_class, PunktfunkEndClass, PunktfunkEndReason, Redial};
