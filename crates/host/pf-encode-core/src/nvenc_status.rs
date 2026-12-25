//! Operator-actionable causes for `NVENCSTATUS` failures, shared by the
//! Windows (`pf-encode-win/src/windows/nvenc.rs`) and Linux
//! (`pf-encode/src/enc/linux/nvenc_cuda.rs`) direct-SDK backends. [`call_err`] folds
//! the cause into the `anyhow::Error` so `{e:#}` logs already name the real failure.
//!
//! `NV_ENC_ERR_INVALID_VERSION` is two failures: header/kernel skew (no session
//! has opened) and exhausted per-process driver state (a session already did).
//! [`note_session_opened`] latches the handshake; [`explain`] splits on it.
//! Pin the split with the tests below.

use std::sync::atomic::{AtomicBool, Ordering};

use nvidia_video_codec_sdk::sys::nvEncodeAPI as nv;

/// Set after any successful `nvEncOpenEncodeSessionEx` in this process.
/// `NvEncodeAPIGetMaxSupportedVersion` is userspace-only and cannot stand in:
/// a userspace/kernel skew still fails at open.
static SESSION_OPENED: AtomicBool = AtomicBool::new(false);

/// Latch after every successful `open_encode_session_ex`. [`explain`] uses it
/// to rule out a version skew for the rest of the process.
pub fn note_session_opened() {
    SESSION_OPENED.store(true, Ordering::Relaxed);
}

/// Split `NV_ENC_ERR_INVALID_VERSION` on whether a session already opened. Skew cannot appear
/// after a successful open, so the rest is this process's driver state: an unreturned resource or
/// a lost device. On Windows that process is not the host service.
/// Pure so every branch is testable without the process-wide latch.
fn invalid_version(session_opened: bool, windows: bool) -> String {
    if session_opened {
        let cure = if windows {
            "reboot, because the encoder runs in the virtual display driver's process or the \
             capture worker, not in the host service"
        } else {
            "restart the Punktfunk host service"
        };
        return format!(
            "this process already opened an NVENC session, so this is NOT a driver version \
             mismatch. The NVIDIA driver state in this process is exhausted or wedged: {cure}, and \
             report this with the host log"
        );
    }
    format!(
        "the NVIDIA driver is older than this build's NVENC headers (needs NVENC API {}.{} or \
         newer), or its user-mode and kernel-mode halves are different versions, common right \
         after a driver update. Update the NVIDIA driver, or reboot if you just updated it",
        nv::NVENCAPI_MAJOR_VERSION,
        nv::NVENCAPI_MINOR_VERSION,
    )
}

/// Where the NVIDIA kernel driver logs.
fn driver_log(windows: bool) -> &'static str {
    if windows {
        "the nvlddmkm entries in the System event log"
    } else {
        "dmesg"
    }
}

/// Operator-actionable cause for an NVENC status. Does not repeat the raw
/// code — callers print that alongside (see [`call_err`]).
pub fn explain(status: nv::NVENCSTATUS) -> String {
    match status {
        nv::NVENCSTATUS::NV_ENC_ERR_INVALID_VERSION => {
            invalid_version(SESSION_OPENED.load(Ordering::Relaxed), cfg!(windows))
        }
        nv::NVENCSTATUS::NV_ENC_ERR_NO_ENCODE_DEVICE => {
            "this GPU exposes no usable NVENC engine — it has no hardware video encoder, or NVENC is \
             disabled on this card"
                .to_string()
        }
        nv::NVENCSTATUS::NV_ENC_ERR_UNSUPPORTED_DEVICE => {
            "this GPU model is not supported by NVENC".to_string()
        }
        nv::NVENCSTATUS::NV_ENC_ERR_INVALID_ENCODERDEVICE
        | nv::NVENCSTATUS::NV_ENC_ERR_INVALID_DEVICE => {
            "the device/context handed to NVENC is invalid — a GPU reset or driver reload can cause \
             this"
                .to_string()
        }
        nv::NVENCSTATUS::NV_ENC_ERR_DEVICE_NOT_EXIST => {
            "the NVENC device no longer exists — the driver reset, or the GPU fell off the bus"
                .to_string()
        }
        // The driver answers this at the GeForce session limit as well.
        nv::NVENCSTATUS::NV_ENC_ERR_OUT_OF_MEMORY => {
            "the GPU is out of memory, or its limit of concurrent NVENC sessions is reached"
                .to_string()
        }
        nv::NVENCSTATUS::NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY => {
            "NVENC rejected the client key — the GeForce concurrent-NVENC-session limit was reached, \
             or the driver is unlicensed for this many encoders"
                .to_string()
        }
        nv::NVENCSTATUS::NV_ENC_ERR_UNIMPLEMENTED
        | nv::NVENCSTATUS::NV_ENC_ERR_UNSUPPORTED_PARAM => {
            "this driver/GPU does not implement the requested NVENC encode mode".to_string()
        }
        nv::NVENCSTATUS::NV_ENC_ERR_INVALID_PARAM => {
            "NVENC rejected a parameter — an encode mode this GPU does not support".to_string()
        }
        nv::NVENCSTATUS::NV_ENC_ERR_ENCODER_BUSY => {
            "the NVENC engine is busy — retry, or reduce the number of concurrent encode sessions"
                .to_string()
        }
        nv::NVENCSTATUS::NV_ENC_ERR_GENERIC => format!(
            "the NVIDIA driver returned a generic NVENC failure — check {} and the driver install",
            driver_log(cfg!(windows))
        ),
        other => format!("unexpected NVENC status ({other:?})"),
    }
}

/// Typed root of a failed NVENC call so callers can classify, not just print.
/// The bitrate-clamp search must treat only a parameter/caps rejection as
/// "above the ceiling"; a transient failure that shrinks the search would
/// cache a bogus one. Downcast via [`is_param_rejection`].
#[derive(Debug)]
pub struct NvCallError(pub nv::NVENCSTATUS);

impl std::fmt::Display for NvCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} — {}", self.0, explain(self.0))
    }
}

impl std::error::Error for NvCallError {}

/// Parameter/capability rejection: this config is not encodable, so the
/// clamp search may treat it as "above the ceiling". Busy, session limit,
/// OOM, device loss, and version skew must propagate instead.
pub fn is_param_rejection(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<NvCallError>(),
        Some(NvCallError(
            nv::NVENCSTATUS::NV_ENC_ERR_INVALID_PARAM
                | nv::NVENCSTATUS::NV_ENC_ERR_UNSUPPORTED_PARAM
                | nv::NVENCSTATUS::NV_ENC_ERR_UNIMPLEMENTED,
        ))
    )
}

/// The engine was full: it took no picture and changed no session state, so
/// the next frame is the retry.
pub fn is_busy(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<NvCallError>(),
        Some(NvCallError(nv::NVENCSTATUS::NV_ENC_ERR_ENCODER_BUSY))
    )
}

/// `call` names the NVENC entry point. The chain carries the raw status and
/// its cause; [`NvCallError`] stays downcastable for failure-class checks.
pub fn call_err(call: &str, status: nv::NVENCSTATUS) -> anyhow::Error {
    anyhow::Error::new(NvCallError(status)).context(format!("NVENC {call} failed"))
}

/// Failed `nvEncDestroyEncoder` statuses that prove the driver holds no session for the handle:
/// the session or its device is gone. Anything else is ambiguous, so the Windows backend parks
/// the handle and retries its destroy. A wrong `true` leaks a session; a wrong `false` costs a
/// retry.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn destroy_proves_no_session(status: nv::NVENCSTATUS) -> bool {
    matches!(
        status,
        nv::NVENCSTATUS::NV_ENC_ERR_DEVICE_NOT_EXIST
            | nv::NVENCSTATUS::NV_ENC_ERR_INVALID_ENCODERDEVICE
            | nv::NVENCSTATUS::NV_ENC_ERR_INVALID_PTR
            | nv::NVENCSTATUS::NV_ENC_ERR_ENCODER_NOT_INITIALIZED
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_version_before_any_session_blames_the_driver_version() {
        for windows in [false, true] {
            let msg = invalid_version(false, windows);
            assert!(
                msg.contains("older than this build's NVENC headers"),
                "{msg}"
            );
            assert!(msg.contains("reboot if you just updated it"), "{msg}");
        }
    }

    /// The advice names the process that holds the state, and never a driver that just worked.
    #[test]
    fn invalid_version_after_a_session_blames_process_state_not_the_driver() {
        for (windows, cure) in [
            (false, "restart the Punktfunk host service"),
            (true, "virtual display driver's process"),
        ] {
            let msg = invalid_version(true, windows);
            assert!(msg.contains("NOT a driver version mismatch"), "{msg}");
            assert!(msg.contains(cure), "{msg}");
            assert_eq!(msg.contains("restart the"), !windows, "{msg}");
            assert!(
                !msg.contains("older than this build's NVENC headers"),
                "{msg}"
            );
            assert!(!msg.contains("Update the NVIDIA driver"), "{msg}");
        }
        assert!(!driver_log(true).contains("dmesg"));
    }

    /// One-way latch; other statuses must keep their own text.
    #[test]
    fn note_session_opened_latches() {
        note_session_opened();
        assert!(SESSION_OPENED.load(Ordering::Relaxed));
        note_session_opened();
        assert!(SESSION_OPENED.load(Ordering::Relaxed));
        let full = explain(nv::NVENCSTATUS::NV_ENC_ERR_OUT_OF_MEMORY);
        assert!(
            full.contains("out of memory") && full.contains("concurrent NVENC sessions"),
            "{full}"
        );
    }

    /// Busy is told apart from a failure through the context the caller adds.
    #[test]
    fn only_a_full_engine_reads_as_busy() {
        let failed = |status| call_err("encode_picture", status).context("submit");
        assert!(is_busy(&failed(nv::NVENCSTATUS::NV_ENC_ERR_ENCODER_BUSY)));
        assert!(!is_busy(&failed(nv::NVENCSTATUS::NV_ENC_ERR_GENERIC)));
        assert!(!is_busy(&anyhow::anyhow!("busy")));
    }

    #[test]
    fn destroy_classification_drops_only_on_proof() {
        for gone in [
            nv::NVENCSTATUS::NV_ENC_ERR_DEVICE_NOT_EXIST,
            nv::NVENCSTATUS::NV_ENC_ERR_INVALID_ENCODERDEVICE,
            nv::NVENCSTATUS::NV_ENC_ERR_INVALID_PTR,
            nv::NVENCSTATUS::NV_ENC_ERR_ENCODER_NOT_INITIALIZED,
        ] {
            assert!(
                destroy_proves_no_session(gone),
                "{gone:?} proves no session"
            );
        }
        for ambiguous in [
            nv::NVENCSTATUS::NV_ENC_ERR_GENERIC,
            nv::NVENCSTATUS::NV_ENC_ERR_ENCODER_BUSY,
            nv::NVENCSTATUS::NV_ENC_ERR_OUT_OF_MEMORY,
            nv::NVENCSTATUS::NV_ENC_ERR_INVALID_PARAM,
            // INVALID_DEVICE sounds gone but a confused driver also returns it.
            nv::NVENCSTATUS::NV_ENC_ERR_INVALID_DEVICE,
        ] {
            assert!(
                !destroy_proves_no_session(ambiguous),
                "{ambiguous:?} must park fail-closed"
            );
        }
    }
}
