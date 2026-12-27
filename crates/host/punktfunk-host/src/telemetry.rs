//! What the host records about itself and its sessions: live status, stats captures, the
//! per-minute health lines, and the logs the host and its clients keep.

// Client log bundles uploaded over the management API.
pub(crate) mod client_logs;
// The encoder's quantizer a minute at a time, beside the link health line.
#[forbid(unsafe_code)]
pub(crate) mod encoder_qp;
// The zip of `GET /diagnostics/export`.
pub(crate) mod export;
// Who else holds an NVENC session (NVML); names the neighbour when a stream falls behind.
pub(crate) mod encoder_sessions;
// How busy the CPU and the encoding GPU are, once a second, for a client that shows it.
pub(crate) mod host_load;
#[forbid(unsafe_code)]
pub(crate) mod link_health;
pub(crate) mod log_capture;
#[cfg(target_os = "macos")]
pub(crate) mod log_file;
pub(crate) mod net_health;
pub(crate) mod session_status;
pub(crate) mod stats_recorder;
