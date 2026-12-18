//! A fake Punktfunk SteamVR driver. [`run`] connects to the host's VR socket and, once a session
//! lends it a pool, hands back one frame per tick: it writes the frame number as a little-endian
//! u64 into the buffer's first eight bytes, then reports it ready with [`fake_pose`] and a target
//! time two ticks ahead. With no free buffer it drops the frame, as the real driver does. It
//! renders on no GPU, so it writes only into a memfd pool; a GBM buffer's frame keeps whatever
//! the buffer held.

#[cfg(target_os = "linux")]
mod imp;
#[cfg(target_os = "linux")]
pub use imp::*;
