//! The VR source. [`VrServer`] listens for the Punktfunk SteamVR driver on
//! `~/.local/state/punktfunk/vr.sock`; [`VrServer::open`] starts a session on it and returns
//! the [`VrCapturer`] the stream loop pulls frames from. Each frame is a buffer of a lent pool
//! that the driver finished rendering; the buffer goes back to the driver when the frame's
//! hold drops. The driver is ours, but it runs inside another vendor's process, SteamVR's
//! `vrserver`: every message it sends is checked before it changes anything, and none can make
//! the host panic, block or hold more than one pool. Linux-only; elsewhere this crate is empty.

#[cfg(target_os = "linux")]
mod capturer;
#[cfg(target_os = "linux")]
mod pool;
#[cfg(target_os = "linux")]
mod server;

#[cfg(target_os = "linux")]
pub use capturer::{VrCapturer, VrControl, VrFrameMeta};
#[cfg(target_os = "linux")]
pub use pf_vr_proto as proto;
#[cfg(target_os = "linux")]
pub use pool::PoolKind;
#[cfg(target_os = "linux")]
pub use server::{OtherVersion, SessionSpec, VrServer, MAX_PER_SECOND};
