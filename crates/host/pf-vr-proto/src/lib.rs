//! The link between the Punktfunk host and its SteamVR driver, which runs inside `vrserver`.
//! The host lends the driver a pool of buffers; the driver renders each finished frame into one
//! and reports it ready with the pose it was drawn for; the host hands the buffer back when the
//! encoder lets go. Poses flow the other way through the pose plane, shared memory the driver
//! reads without a syscall.
//!
//! - [`msg`]: every message, its bytes, and the checks a receiver runs on them.
//! - [`pose`]: the pose sample and the pose plane's seqlock.
//! - [`shape`]: the curve that squeezes a picture towards its rim.
//! - `seqpacket`: one message per `SOCK_SEQPACKET` datagram, descriptors as `SCM_RIGHTS`.
//! - `shm`: the pose plane's memfd and its two mappings.
//! - `driver`: the driver's end of the link. It never blocks once connected.
//!
//! Host and driver ship in one package and speak exactly [`VERSION`]; the host refuses any
//! other. Poses are in OpenVR's tracking space (metres, +x right, +y up, -z forward); times are
//! the host's `CLOCK_MONOTONIC` in nanoseconds. Design: `design/vr-streaming-implementation-plan.md`
//! §4.2–4.3 in the planning repository.

pub mod msg;
pub mod pose;
pub mod shape;

#[cfg(target_os = "linux")]
pub mod driver;
#[cfg(target_os = "linux")]
pub mod seqpacket;
#[cfg(target_os = "linux")]
pub mod shm;

/// The protocol both ends speak. A driver of another version is refused at its hello.
pub const VERSION: u32 = 7;

/// The first four bytes of a hello and of the pose plane, `PFVR`.
pub const MAGIC: u32 = u32::from_le_bytes(*b"PFVR");

/// The socket, under `~/.local/state`. Steam's runtime container shares the home directory but
/// gives vrserver its own `$XDG_RUNTIME_DIR`, which holds only the session bus, audio and Wayland.
pub const SOCKET_NAME: &str = "punktfunk/vr.sock";

/// The most buffers one pool lends, and so the most descriptors one message carries.
pub const MAX_POOL: usize = 6;

/// DRM `XB24`: 8-bit RGB, what an SDR frame is written in.
pub const XB24: u32 = u32::from_le_bytes(*b"XB24");
/// DRM `XB30`: 10-bit RGB, what a BT.2020 PQ frame is written in.
pub const XB30: u32 = u32::from_le_bytes(*b"XB30");

/// The socket's path under `state_dir`.
pub fn socket_path(state_dir: &std::path::Path) -> std::path::PathBuf {
    state_dir.join(SOCKET_NAME)
}

/// `$HOME/.local/state/punktfunk/vr.sock`, the path both ends use; `None` without `$HOME`. It
/// ignores `$XDG_STATE_HOME`, which the host's service and Steam may not share.
pub fn default_socket() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(socket_path(
        &std::path::Path::new(&home).join(".local/state"),
    ))
}

/// The host's `CLOCK_MONOTONIC` in nanoseconds: the clock every time in the protocol is on.
#[cfg(target_os = "linux")]
pub fn monotonic_ns() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}
