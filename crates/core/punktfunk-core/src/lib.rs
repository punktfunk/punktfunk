//! Shared protocol, transport, and FEC core for Punktfunk hosts and clients.
//!
//! Platform capture, encode, decode, presentation, and input injection live elsewhere.
//! This crate owns wire framing and reassembly ([`packet`]), erasure coding ([`fec`]),
//! encryption ([`crypto`]), host/client data-plane state ([`session`]), packet I/O
//! ([`transport`]), and shared configuration and event vocabularies. The C ABI over it is
//! the `punktfunk-ffi` crate.
//! The optional `quic` feature adds the native control plane, pairing, clock sync, adaptive
//! bitrate, clipboard transport, and the embeddable client worker.
//!
//! Per-frame processing never enters an async runtime; `tokio` and `quinn` are confined to
//! the optional control plane.

// `unsafe` is crate-denied. Parsers of network bytes stay safe Rust. Carve-outs are only
// `client` (thread ids, QoS pins, hostname), `crash_windows`, the transport syscall shims
// (`udp`, `qos_windows`, `ifinfo`, `sockstat`, `wifi_scan`), the parity lane's frame borrow
// (`session::seal`), the version slot's volatile read (`version_slot`) and two tests. A wire
// parser may not add one; SAFETY proofs sit next to each `unsafe`.
#![deny(unsafe_code)]
#![forbid(unsafe_op_in_unsafe_fn)]

/// cbindgen:ignore
pub mod abr;
/// cbindgen:ignore
pub mod age_rating;
/// cbindgen:ignore
pub mod au;
pub mod audio;
#[cfg(feature = "quic")]
pub mod client;
// What of `client` builds without quinn, for the browser client. cbindgen reads the module above,
// which keeps these types behind `PUNKTFUNK_FEATURE_QUIC` in the C header.
/// cbindgen:ignore
#[cfg(not(feature = "quic"))]
#[path = "client/without_quic.rs"]
pub mod client;
/// Client-side shared-clipboard transport: the per-session task that runs the fetch-stream accept
/// loop, drives outbound fetches, and serves inbound ones — surfaced to the embedder as poll
/// events. Wire codecs live in [`quic`]; the OS pasteboard integration lives in the native client.
#[cfg(feature = "quic")]
pub mod clipboard;
pub mod config;
/// Files one side copied, read by the other: what a path from the other side may reach, and
/// the streams that ask and answer.
/// cbindgen:ignore
#[cfg(feature = "quic")]
pub mod copied;
/// The unhandled-SEH filter the Windows host, session binary and client install after logging
/// init.
#[cfg(windows)]
#[path = "crash_windows.rs"]
pub mod crash;
pub mod crypto;
/// Client-side file sends: the per-session task that reads the files an embedder names and
/// pushes them to the host, paced so the stream keeps its frames.
/// cbindgen:ignore
#[cfg(feature = "quic")]
pub mod files;
// Stored decoder-pin migration, shared by the decode ladder and every settings screen.
/// cbindgen:ignore
pub mod decoder_pref;
pub mod discovery;
pub mod error;
pub mod fec;
/// cbindgen:ignore
pub mod fp;
/// cbindgen:ignore
pub mod game_overrides;
// The stats overlay every client draws: window, snapshot, formatter. `punktfunk-ffi` exports it.
/// cbindgen:ignore
pub mod hud;
pub mod input;
/// cbindgen:ignore
pub mod mgmt_routes;
pub mod packet;
mod packet_log;
pub mod phase;
/// cbindgen:ignore
pub mod provenance;
// The bits-per-pixel rule host and client share; Rust-only, so the C header stays out of it.
/// cbindgen:ignore
pub mod pyrowave;
pub mod quic;
pub mod reanchor;
pub mod reject;
pub mod render_scale;
/// cbindgen:ignore
pub mod resolutions;
/// The rumble policy every client runs. Outside `client` because the browser, which has no
/// quinn, runs it too.
pub mod rumble;
/// cbindgen:ignore
pub mod search;
pub mod session;
/// cbindgen:ignore
pub mod sse;
pub mod stats;
/// cbindgen:ignore
pub mod time;
#[cfg(feature = "tls")]
pub mod tls;
pub mod transport;
/// cbindgen:ignore
pub mod version_slot;
// Placement every client twins by hand; the C header stays out of it.
/// cbindgen:ignore
pub mod video_fit;
pub mod wol;

pub use config::{CompositorPref, Config, FecConfig, FecScheme, Mode, Role};
pub use error::{PunktfunkError, PunktfunkStatus, Result};
pub use session::{Frame, Session};
pub use stats::Stats;

/// Explicit-off for a `PUNKTFUNK_*` switch: trimmed, case-insensitive `0`/`false`/`off`/`no`
/// are off, any other present value is on, unset is `None`. A kill switch reads
/// `!= Some(false)`, an opt-in `== Some(true)`. `pf-host-config` applies the same rule to
/// the host's rows; this one is for every process that has only the environment.
pub fn env_on(name: &str) -> Option<bool> {
    std::env::var(name).ok().map(|v| env_value_on(&v))
}

fn env_value_on(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "off" | "no"
    )
}

/// C-ABI generation. Mirrors `punktfunk_abi_version()`; embedders abort on mismatch.
///
/// Bump on any breaking change to the C ABI (`punktfunk-ffi`). Additive bumps add
/// symbols and leave every existing function's signature and behaviour alone.
/// New connect options append to `PunktfunkConnectOpts` behind `struct_size`;
/// do not mint another `connect_ex*` or grow `PunktfunkAudioPcm` / `PunktfunkStats`
/// (no size guard, allocated by value). Growing a struct the library writes whole into
/// the caller's buffer is a bump: the version check is the overrun guard
/// (`PunktfunkHidOutput`, `PunktfunkProbeResult`).
///
/// The wire is versioned by ALPN, not by this. Pin the integer in `punktfunk-ffi`
/// (`abi_version_is_pinned`). Per-bump notes live in `CHANGELOG.md`.
pub const ABI_VERSION: u32 = 119;
/// FNV-1a of the generated `include/punktfunk_core.h` without comments or the version define.
/// `gen-headers`'s `abi_header_hash` test fails on a change; update this beside `ABI_VERSION`.
/// cbindgen:ignore
pub const ABI_HEADER_HASH: u64 = 0x159f_0d70_8568_fb63;

#[cfg(test)]
mod env_tests {
    /// The host reads `PUNKTFUNK_UPDATE_CHECK=no` as off; every other process must too.
    #[test]
    fn env_switches_read_the_hosts_off_grammar() {
        for off in ["0", "false", "off", "no", "OFF", " No ", "0 "] {
            assert!(!super::env_value_on(off), "{off:?}");
        }
        for on in ["1", "true", "yes", "", "garbage"] {
            assert!(super::env_value_on(on), "{on:?}");
        }
    }
}
