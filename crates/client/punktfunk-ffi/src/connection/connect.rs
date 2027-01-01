//! Dialing a host: every `punktfunk_connect*` entry point and their options, plus
//! pairing, identity generation and the pre-connect probe.

#[cfg(feature = "quic")]
use super::planes::{AudioPcmState, PadPcmState};
#[cfg(feature = "quic")]
use crate::*;

/// Trust: `pin_sha256` (NULL or 32 bytes) is the expected SHA-256 of the host
/// certificate — a mismatch is rejected. NULL = trust on first use; persist
/// `observed_sha256_out` (NULL or 32 bytes, filled on success) and pass it as
/// the pin on every later connect.
///
/// Identity: `client_cert_pem`/`client_key_pem` (both NULL, or both NUL-terminated
/// PEM — [`punktfunk_generate_identity`]) are TLS client auth so a host can
/// recognize this client once paired. That is the P-256 identity alone, which a host of 1.0
/// or newer refuses: use [`punktfunk_connect_opts`]. NULL = anonymous;
/// a host that requires pairing, the default, rejects anonymous sessions.
///
/// # Safety
/// `host` is a NUL-terminated UTF-8 string (IP or resolvable hostname);
/// `pin_sha256`/`observed_sha256_out` are each NULL or valid for 32 bytes;
/// `client_cert_pem`/`client_key_pem` are each NULL or NUL-terminated UTF-8.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connect(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    timeout_ms: u32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        timeout_ms,
        ..legacy_opts()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, std::ptr::null_mut()) }
}

/// [`punktfunk_connect`] plus a `compositor` (`PUNKTFUNK_COMPOSITOR_*`). `AUTO`
/// (or unrecognized) lets the host decide; a concrete value is honored only if
/// available. Same as [`punktfunk_connect_ex2`] with `gamepad = PUNKTFUNK_GAMEPAD_AUTO`.
///
/// # Safety
/// Same as [`punktfunk_connect`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connect_ex(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    compositor: u32,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    timeout_ms: u32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        compositor,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        timeout_ms,
        ..legacy_opts()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, std::ptr::null_mut()) }
}

/// [`punktfunk_connect_ex`] plus a virtual `gamepad` (`PUNKTFUNK_GAMEPAD_*`).
/// `AUTO` (or unrecognized) lets the host decide (`PUNKTFUNK_GAMEPAD` env, else
/// X-Box 360). Resolved via [`punktfunk_connection_gamepad`]. HID-output feedback, for the
/// backends that emit it, arrives on [`punktfunk_connection_next_hidout`].
///
/// # Safety
/// Same as [`punktfunk_connect`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connect_ex2(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    compositor: u32,
    gamepad: u32,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    timeout_ms: u32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        compositor,
        gamepad,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        timeout_ms,
        ..legacy_opts()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, std::ptr::null_mut()) }
}

/// [`punktfunk_connect_ex2`] plus encoder `bitrate_kbps`. `0` = host default;
/// other values clamp to the host range, except PyroWave, which pins its own rate.
/// Read [`punktfunk_connection_bitrate`].
///
/// # Safety
/// Same as [`punktfunk_connect`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connect_ex3(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    compositor: u32,
    gamepad: u32,
    bitrate_kbps: u32,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    timeout_ms: u32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        compositor,
        gamepad,
        bitrate_kbps,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        timeout_ms,
        ..legacy_opts()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, std::ptr::null_mut()) }
}

/// [`punktfunk_connect_ex3`] plus a library title. `launch_id` is any id from the host's
/// library, such as `steam:<appid>`; the host resolves it against its own library. `NULL` /
/// empty ⇒ default session, no game. An id the host can't start gives the default session and
/// a refused launch outcome.
///
/// # Safety
/// Same as [`punktfunk_connect`]; non-NULL `launch_id` is a NUL-terminated C string.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connect_ex4(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    compositor: u32,
    gamepad: u32,
    bitrate_kbps: u32,
    launch_id: *const std::os::raw::c_char,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    timeout_ms: u32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        compositor,
        gamepad,
        bitrate_kbps,
        launch_id,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        timeout_ms,
        ..legacy_opts()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, std::ptr::null_mut()) }
}

/// [`punktfunk_connect_ex4`] plus `video_caps` (`PUNKTFUNK_VIDEO_CAP_*`).
/// Host upgrades only when the bit is set. Read colour via
/// [`punktfunk_connection_color_info`] / [`punktfunk_connection_next_hdr_meta`].
///
/// # Safety
/// Same as [`punktfunk_connect`]; non-NULL `launch_id` is a NUL-terminated C string.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn punktfunk_connect_ex5(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    compositor: u32,
    gamepad: u32,
    bitrate_kbps: u32,
    video_caps: u8,
    launch_id: *const std::os::raw::c_char,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    timeout_ms: u32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        compositor,
        gamepad,
        bitrate_kbps,
        video_caps,
        launch_id,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        timeout_ms,
        ..legacy_opts()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, std::ptr::null_mut()) }
}

/// [`punktfunk_connect_ex5`] plus audio channel count: `2` (stereo), `6` (5.1) or
/// `8` (7.1). Host clamps to what it can capture; read
/// [`punktfunk_connection_audio_channels`]. Advertises HEVC-only, no codec
/// preference ([`punktfunk_connect_ex7`] negotiates).
///
/// # Safety
/// Same as [`punktfunk_connect`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn punktfunk_connect_ex6(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    compositor: u32,
    gamepad: u32,
    bitrate_kbps: u32,
    video_caps: u8,
    audio_channels: u8,
    launch_id: *const std::os::raw::c_char,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    timeout_ms: u32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        compositor,
        gamepad,
        bitrate_kbps,
        video_caps,
        audio_channels,
        launch_id,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        timeout_ms,
        ..legacy_opts()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, std::ptr::null_mut()) }
}

/// [`punktfunk_connect_ex6`] plus `video_codecs` (`PUNKTFUNK_CODEC_*` bits) and a
/// soft `preferred_codec` (one codec bit, `0` = none). Host honors preference when
/// it can produce it, else best shared codec. Read [`punktfunk_connection_codec`].
///
/// # Safety
/// Same as [`punktfunk_connect`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn punktfunk_connect_ex7(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    compositor: u32,
    gamepad: u32,
    bitrate_kbps: u32,
    video_caps: u8,
    audio_channels: u8,
    video_codecs: u8,
    preferred_codec: u8,
    launch_id: *const std::os::raw::c_char,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    timeout_ms: u32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        compositor,
        gamepad,
        bitrate_kbps,
        video_caps,
        audio_channels,
        video_codecs,
        preferred_codec,
        launch_id,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        timeout_ms,
        ..Default::default()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, std::ptr::null_mut()) }
}

/// [`punktfunk_connect_ex7`] plus `status_out` (nullable): the mapped
/// [`PunktfunkStatus`], including typed host rejections. NULL alone cannot say why.
///
/// # Safety
/// Same as [`punktfunk_connect`]; non-null `status_out` points to a writable `i32`.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn punktfunk_connect_ex8(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    compositor: u32,
    gamepad: u32,
    bitrate_kbps: u32,
    video_caps: u8,
    audio_channels: u8,
    video_codecs: u8,
    preferred_codec: u8,
    launch_id: *const std::os::raw::c_char,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    timeout_ms: u32,
    status_out: *mut i32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        compositor,
        gamepad,
        bitrate_kbps,
        video_caps,
        audio_channels,
        video_codecs,
        preferred_codec,
        launch_id,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        timeout_ms,
        ..Default::default()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, status_out) }
}

/// [`punktfunk_connect_ex8`] plus `client_caps`. Cursor bit: host stops compositing;
/// the embedder must drain shape/state or there is no pointer. Pass 0 for composited.
///
/// # Safety
/// Same as [`punktfunk_connect_ex8`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn punktfunk_connect_ex9(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    compositor: u32,
    gamepad: u32,
    bitrate_kbps: u32,
    video_caps: u8,
    audio_channels: u8,
    video_codecs: u8,
    preferred_codec: u8,
    client_caps: u8,
    launch_id: *const std::os::raw::c_char,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    timeout_ms: u32,
    status_out: *mut i32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        compositor,
        gamepad,
        bitrate_kbps,
        video_caps,
        audio_channels,
        video_codecs,
        preferred_codec,
        client_caps,
        launch_id,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        timeout_ms,
        ..Default::default()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, status_out) }
}

/// [`punktfunk_connect_ex9`] plus `device_name` — the label this device knocks
/// with. NULL/empty = [`punktfunk_core::client::device_name`]. Longer than
/// [`HELLO_NAME_MAX`] is truncated on a character boundary, not rejected.
///
/// # Safety
/// Same as [`punktfunk_connect_ex9`]; non-null `device_name` is a NUL-terminated C string.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn punktfunk_connect_ex10(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    compositor: u32,
    gamepad: u32,
    bitrate_kbps: u32,
    video_caps: u8,
    audio_channels: u8,
    video_codecs: u8,
    preferred_codec: u8,
    client_caps: u8,
    launch_id: *const std::os::raw::c_char,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    device_name: *const std::os::raw::c_char,
    timeout_ms: u32,
    status_out: *mut i32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        compositor,
        gamepad,
        bitrate_kbps,
        video_caps,
        audio_channels,
        video_codecs,
        preferred_codec,
        client_caps,
        launch_id,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        device_name,
        timeout_ms,
        ..Default::default()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, status_out) }
}

/// [`punktfunk_connect_ex10`] plus an audio-format ask (`audio_rate_hz` /
/// `audio_bits`). Any non-zero pair — including `48000`/`16` — sets
/// `CLIENT_CAP_AUDIO_HIRES` and asks for lossless `0xD3`. `0`/`0` is unspecified
/// (Opus). Do not pass 48 kHz/16 as a stand-in for default.
///
/// The host may still resolve Opus (`design/hi-res-audio.md`); open the device
/// from [`punktfunk_connection_audio_sample_rate`] / `_bits`, not from the ask.
/// At 44.1 kHz, [`punktfunk_connection_audio_frame_us`] is a nominal length —
/// advance clocks from samples / rate, not from that figure.
///
/// # Safety
/// Same as [`punktfunk_connect_ex10`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn punktfunk_connect_ex11(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    compositor: u32,
    gamepad: u32,
    bitrate_kbps: u32,
    video_caps: u8,
    audio_channels: u8,
    audio_rate_hz: u32,
    audio_bits: u8,
    video_codecs: u8,
    preferred_codec: u8,
    client_caps: u8,
    launch_id: *const std::os::raw::c_char,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    device_name: *const std::os::raw::c_char,
    timeout_ms: u32,
    status_out: *mut i32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        compositor,
        gamepad,
        bitrate_kbps,
        video_caps,
        audio_channels,
        audio_rate_hz,
        audio_bits,
        video_codecs,
        preferred_codec,
        client_caps,
        launch_id,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        device_name,
        timeout_ms,
        ..Default::default()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, status_out) }
}

/// [`punktfunk_connect_ex11`] plus `video_fit`: how this client fills its view when the frame's
/// shape differs (`PUNKTFUNK_VIDEO_FIT_*`; unknown = fit). A host that frames the picture for
/// another device reframes to it. Every other argument is [`punktfunk_connect_ex11`]'s.
///
/// Frozen, like the rest of the `connect_ex*` family: new options land only in
/// [`PunktfunkConnectOpts`]. Prefer [`punktfunk_connect_opts`].
///
/// # Safety
/// Same as [`punktfunk_connect_ex10`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn punktfunk_connect_ex12(
    host: *const std::os::raw::c_char,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    compositor: u32,
    gamepad: u32,
    bitrate_kbps: u32,
    video_caps: u8,
    audio_channels: u8,
    audio_rate_hz: u32,
    audio_bits: u8,
    video_codecs: u8,
    preferred_codec: u8,
    client_caps: u8,
    video_fit: u8,
    launch_id: *const std::os::raw::c_char,
    pin_sha256: *const u8,
    observed_sha256_out: *mut u8,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    device_name: *const std::os::raw::c_char,
    timeout_ms: u32,
    status_out: *mut i32,
) -> *mut PunktfunkConnection {
    let o = PunktfunkConnectOpts {
        host,
        port,
        width,
        height,
        refresh_hz,
        compositor,
        gamepad,
        bitrate_kbps,
        video_caps,
        audio_channels,
        audio_rate_hz,
        audio_bits,
        video_codecs,
        preferred_codec,
        client_caps,
        video_fit,
        launch_id,
        pin_sha256,
        client_cert_pem,
        client_key_pem,
        device_name,
        timeout_ms,
        ..Default::default()
    };
    // SAFETY: the caller's pointers, moved unchanged into `o`; this shim dereferences nothing.
    unsafe { connect_ex_impl(&o, observed_sha256_out, status_out) }
}

/// [`PunktfunkConnectOpts::video_fit`]: whole picture, bars.
pub const PUNKTFUNK_VIDEO_FIT_FIT: u8 = 0;
/// [`PunktfunkConnectOpts::video_fit`]: fill the view, cut the overflow.
pub const PUNKTFUNK_VIDEO_FIT_CROP: u8 = 1;
/// [`PunktfunkConnectOpts::video_fit`]: fill the view, scale each axis alone.
pub const PUNKTFUNK_VIDEO_FIT_STRETCH: u8 = 2;

/// Cut a device name to [`HELLO_NAME_MAX`] bytes on a character boundary.
/// Truncate, don't reject: a too-long label must not fail connect.
#[cfg(feature = "quic")]
fn clamp_device_name(s: &str) -> String {
    let end = s
        .char_indices()
        .map(|(i, c)| i + c.len_utf8())
        .take_while(|&i| i <= punktfunk_core::quic::HELLO_NAME_MAX)
        .last()
        .unwrap_or(0);
    s[..end].to_string()
}

/// Growable connect options for [`punktfunk_connect_opts`]. Zero-init, set
/// `struct_size = sizeof(PunktfunkConnectOpts)`, then the fields you mean.
/// Zero = auto/unspecified (`audio_rate_hz = 0` is Opus; a non-zero pair is
/// lossless). Append only; no tail padding (sizes asserted in `punktfunk-ffi`); bump ABI.
#[cfg(feature = "quic")]
#[repr(C)]
pub struct PunktfunkConnectOpts {
    /// `sizeof(PunktfunkConnectOpts)` as this caller was compiled. Smaller than
    /// the frozen minimum is rejected; a shorter prefix defaults the tail.
    pub struct_size: u32,
    /// NUL-terminated UTF-8 IP or hostname. Required, except beside `invite_server`, where it
    /// and `port` are not read.
    pub host: *const std::os::raw::c_char,
    /// Library id to auto-launch, or null ([`punktfunk_connect_ex4`]).
    pub launch_id: *const std::os::raw::c_char,
    /// Null (trust on first use) or the 32-byte P-256 fingerprint a host goes by: the saved
    /// one, or for a host with no saved record its advert's `fp`. With no `pq_pin_sha256` the
    /// host's certificate must match it. Null beside `pq_cert_pem` reports the ML-DSA-87
    /// fingerprint as the host's, which no advert's `fp` and no reachability probe answers to.
    pub pin_sha256: *const u8,
    /// TLS client identity: both null (anonymous) or both NUL-terminated PEM
    /// ([`punktfunk_generate_identity`]).
    pub client_cert_pem: *const std::os::raw::c_char,
    /// See `client_cert_pem`.
    pub client_key_pem: *const std::os::raw::c_char,
    /// Label this device knocks with, or null for the OS default
    /// ([`punktfunk_connect_ex10`]).
    pub device_name: *const std::os::raw::c_char,
    /// Requested mode ([`punktfunk_connect`]).
    pub width: u32,
    /// See `width`.
    pub height: u32,
    /// See `width`.
    pub refresh_hz: u32,
    /// `PUNKTFUNK_COMPOSITOR_*`; `0`/unrecognized = auto ([`punktfunk_connect_ex`]).
    pub compositor: u32,
    /// `PUNKTFUNK_GAMEPAD_*`; `0`/unrecognized = auto ([`punktfunk_connect_ex2`]).
    pub gamepad: u32,
    /// Session wire budget in kbps; `0` = host default ([`punktfunk_connect_ex3`]).
    pub bitrate_kbps: u32,
    /// Audio format ask; `0`/`0` = unspecified (Opus). An explicit pair — including
    /// 48000/16 — is lossless and derives `PUNKTFUNK_CLIENT_CAP_AUDIO_HIRES`.
    pub audio_rate_hz: u32,
    /// Connect timeout in milliseconds.
    pub timeout_ms: u32,
    /// Required: the host's UDP port.
    pub port: u16,
    /// `PUNKTFUNK_VIDEO_CAP_*` bits ([`punktfunk_connect_ex5`]).
    pub video_caps: u8,
    /// Channel ask: 2 / 6 / 8; `0` = stereo ([`punktfunk_connect_ex6`]).
    pub audio_channels: u8,
    /// See `audio_rate_hz`.
    pub audio_bits: u8,
    /// `PUNKTFUNK_CODEC_*` bits the client can decode ([`punktfunk_connect_ex7`]).
    pub video_codecs: u8,
    /// The one `PUNKTFUNK_CODEC_*` bit to prefer; `0` = host's choice
    /// ([`punktfunk_connect_ex7`]).
    pub preferred_codec: u8,
    /// `PUNKTFUNK_CLIENT_CAP_*` bits ([`punktfunk_connect_ex9`]).
    pub client_caps: u8,
    /// Always `0`, ignored. Held so the struct keeps its v35 size.
    pub reserved1: u32,
    /// `PUNKTFUNK_VIDEO_FIT_*`: how this client fills its view when the frame's shape
    /// differs; unknown = fit. A host that frames the picture for another device reframes
    /// to it. v35–v40 callers zeroed this byte as `reserved0`, so they ask for fit.
    pub video_fit: u8,
    /// Always `0`. Fills what would otherwise be padding: C leaves padding unspecified
    /// even under `= {0}`, so a later field there would read a caller's garbage.
    pub reserved0: [u8; 3],
    /// The settings preset this dial names: its stable id, or null. The host shows it and
    /// hands it to hooks; the stream is unchanged. Null falls back to
    /// [`punktfunk_set_session_preset`].
    pub preset_id: *const std::os::raw::c_char,
    /// The preset's display name, or null. Read only beside a non-null `preset_id`.
    pub preset_name: *const std::os::raw::c_char,
    /// Always `0`.
    pub reserved3: u8,
    /// `2` dials a network check's probes-only session (`EXT_DELIVERY_PROBE_ONLY`). `4` dials a
    /// pad session (`EXT_DELIVERY_PAD_ONLY`): controllers only, and a host that can't serve one
    /// rejects the dial with `PUNKTFUNK_STATUS_REJECTED_HOST_NEEDS_UPDATE`. `0` streams, which
    /// is what a shorter prefix defaults to.
    pub delivery_flags: u8,
    /// Always `0`. Fills what would otherwise be padding, as `reserved0` does.
    pub reserved2: [u8; 6],
    /// The profile to play as: a host profile id (at most 64 bytes), or null to let the host
    /// choose. [`punktfunk_connection_profile`] reads which it resolved.
    pub profile_id: *const std::os::raw::c_char,
    /// The player's PyroWave quality in hundredths of a bit per pixel, 50 to 200
    /// ([`punktfunk_pyrowave_kbps`]). `0`, which a shorter prefix defaults to, leaves the
    /// host's own.
    pub pyrowave_bpp_x100: u16,
    /// `PUNKTFUNK_REFORMAT_*` bits: what this caller follows when the host changes it
    /// mid-session, by rebuilding or by reading it again. `0`, which a shorter prefix defaults
    /// to, keeps all of it as it was at connect.
    pub reformat: u8,
    /// Always `0`. Fills what would otherwise be padding.
    pub reserved4: [u8; 5],
    /// Called once, on the connecting thread, when the host answers that its operator is
    /// deciding about this device: show "waiting for approval" and the device code it hands
    /// over. The host lists this device under that code, so show no other one, and none before
    /// this call. The connect then waits three minutes for the host's verdict, the host's own
    /// wait, then `timeout_ms` for a session slot. Null: `timeout_ms` stands.
    pub on_pending: PunktfunkOnPending,
    /// Handed back to `on_pending` untouched.
    pub on_pending_ctx: *mut std::os::raw::c_void,
    /// The screens this caller shows, screen 0 first at the connect's mode, read for
    /// `screen_count` records during the call; null for one. Further screens' access units come
    /// from [`punktfunk_connection_next_screen_au`].
    pub screens: *const PunktfunkScreen,
    /// See `screens`; at most `PUNKTFUNK_SCREENS_MAX` are read.
    pub screen_count: u8,
    /// `1`: this caller opens a picture per screen, so it may ask for screens later
    /// ([`punktfunk_connection_request_screens`]) with none asked here.
    pub shows_screens: u8,
    /// Always `0`. Fills what would otherwise be padding.
    pub reserved5: [u8; 6],
    /// The profile unlock this connect sends, or null. Read during the call: the secret is
    /// copied into a buffer the library wipes, and the caller wipes its own. An unlock outside
    /// the wire's bounds, or one without `pin_sha256`, fails the connect with `INVALID_ARG`
    /// before anything is dialed.
    pub unlock: *const PunktfunkProfileUnlock,
    /// `1`: this caller asks the player for a profile's password and dials again with it after
    /// `PUNKTFUNK_STATUS_REJECTED_PROFILE_LOCKED`. A non-null `unlock` implies it.
    pub prompts_unlock: u8,
    /// Always `0`. Fills what would otherwise be padding.
    pub reserved6: [u8; 7],
    /// The size this caller shows the picture at, when smaller than the mode: the host scales
    /// the picture to it before encoding. `0` on either axis, which a shorter prefix defaults
    /// to, encodes the mode.
    pub view_width: u32,
    /// See `view_width`.
    pub view_height: u32,
    /// Each asked screen's view, read for `screen_count` records beside `screens` during the
    /// call; null, which a shorter prefix defaults to, names none.
    pub screen_views: *const PunktfunkScreenView,
    /// The screen this dial's preset asks for, as a preset spells it: `only`, `main`, `second`
    /// or `monitor:<connector>`. Null, empty, which a shorter prefix defaults to, or any other
    /// spelling asks for none. [`punktfunk_connection_screen_role`] reads what the session got.
    pub host_screen: *const std::os::raw::c_char,
    /// The display's exact rate in millihertz when it is not whole hertz: `59940` beside
    /// `refresh_hz = 60`. `0`, which a shorter prefix defaults to, or a rate that does not
    /// round to `refresh_hz`, asks for the whole rate.
    /// [`punktfunk_connection_refresh_mhz`] reads what the host delivers.
    pub refresh_mhz: u32,
    /// The size the picture has on this caller's glass, in millimetres: the panel when it
    /// fills the screen, less in a window. The host declares a display that size. `0` on
    /// either side, which callers that zeroed `reserved7` send, is unknown.
    pub display_width_mm: u16,
    /// See `display_width_mm`.
    pub display_height_mm: u16,
    /// Each asked screen's area and panel size, read for `screen_count` records beside
    /// `screens` during the call; null, which a shorter prefix defaults to, names none.
    pub screen_areas: *const PunktfunkScreenArea,
    /// This device's ML-DSA-87 identity from [`punktfunk_generate_identity_mldsa87`]: both
    /// NUL-terminated PEM, or both null. With it the connect shows the host this certificate
    /// alone and asks for the host's ML-DSA-87 one; `client_cert_pem` then only tells the P-256
    /// fingerprint a host may list this device under. A host too old for it is
    /// `REJECTED_HOST_NEEDS_UPDATE`. Null connects on P-256, which a host may refuse with
    /// `REJECTED_WIRE_VERSION`.
    pub pq_cert_pem: *const std::os::raw::c_char,
    /// See `pq_cert_pem`.
    pub pq_key_pem: *const std::os::raw::c_char,
    /// The host's ML-DSA-87 pin, 32 bytes, or null: the saved one
    /// ([`punktfunk_connection_pq_pin`]), or for a host with no saved record its advert's `pq`.
    /// Null beside a `pin_sha256` that is the host's P-256 fingerprint is
    /// `REJECTED_PAIR_AGAIN` from a host that has moved to ML-DSA-87.
    pub pq_pin_sha256: *const u8,
    /// Non-zero: a connect ran on `pq_pin_sha256` before. A connect dials both kinds alike and
    /// reports one that was not confirmed as confirmed.
    pub pq_pin_confirmed: u8,
    /// Zero.
    pub reserved8: u8,
    /// The size of the whole monitor the picture is on, in millimetres. The host scales a
    /// window as it scales that monitor. `0` on either side, which callers that zeroed the
    /// seven bytes of `reserved8` send, is unknown: the host takes the picture for the
    /// whole monitor.
    pub monitor_width_mm: u16,
    /// See `monitor_width_mm`.
    pub monitor_height_mm: u16,
    /// Zero.
    pub reserved9: [u8; 2],
    /// Each eye's tangents as OpenVR's `GetProjectionRaw` gives them, left, right, top, bottom,
    /// left eye first. Read only with `vr_headset`.
    pub vr_projection: [f32; 8],
    /// Each eye's offset from the head in metres, x, y, z, left eye first.
    pub vr_eye_offset: [f32; 6],
    /// Refresh rates the panel offers, millihertz; a zero is no rate. The panel's size and
    /// current rate are the connect's mode, both eyes side by side.
    pub vr_refresh_mhz: [u32; 8],
    /// The panel's peak over SDR white; `0` reads as `1`.
    pub vr_peak_over_sdr_white: f32,
    /// `1`: this caller streams to the headset these fields describe and offers the host VR.
    /// `0`, which a shorter prefix defaults to, is a plain session. A value that is not finite
    /// fails the connect with `INVALID_ARG`. `punktfunk_connection_vr_eye_size` reads the answer.
    pub vr_headset: u8,
    /// `PUNKTFUNK_VR_GAZE`, `PUNKTFUNK_VR_LEFT_CONTROLLER` and `PUNKTFUNK_VR_RIGHT_CONTROLLER`
    /// bits: what the headset has besides the head.
    pub vr_devices: u8,
    /// Zero.
    pub reserved10: [u8; 2],
    /// The invite server of an invite link (`server=`), NUL-terminated `host[:port]`: the
    /// connect joins the invite's host through it. Null, which a shorter prefix defaults to,
    /// dials `host`. A join needs `invite_code`, `pq_pin_sha256` (the link's `pq=`) and the
    /// `pq_cert_pem` pair, else `INVALID_ARG`, and runs on that ML-DSA-87 pair alone: a device
    /// code shown meanwhile is its certificate's. The connect reports `pq_pin_sha256` as the
    /// host's fingerprint, the only one a join proves, and does not read `pin_sha256`.
    /// `on_pending` reports that the operator decides, which may take ten minutes.
    pub invite_server: *const std::os::raw::c_char,
    /// The invite's code: the 32 characters of its link, NUL-terminated. It holds the invite's
    /// secret: never log it.
    pub invite_code: *const std::os::raw::c_char,
    /// The 16-byte token [`punktfunk_connection_joined`] gave at the last connect to this host,
    /// or null. The host lets a device that has it in without asking its operator.
    pub invite_rejoin: *const u8,
    /// The strongest shape this caller reads, for [`PunktfunkVrRenderPose::shape`]: along x and
    /// along y, each from 0 to 1, else the connect fails with `INVALID_ARG`. Zero, which a
    /// shorter prefix defaults to, asks for flat pictures. Read only with `vr_headset`.
    pub vr_strongest_shape: [f32; 2],
    /// `1` takes `profile_id` over from the device that streams it: set it for one dial, after
    /// the player said yes. `0`, which a shorter prefix defaults to, asks nothing.
    pub take_over: u8,
    /// Zero.
    pub reserved11: [u8; 7],
    /// Ends this connect from another thread ([`punktfunk_connect_cancel`]): it withdraws what
    /// the host's operator was asked, and fails. Null, which a shorter prefix defaults to,
    /// waits the connect out.
    pub cancel: *const PunktfunkConnectCancel,
}

/// What ends a connect early: [`PunktfunkConnectOpts::cancel`].
#[cfg(feature = "quic")]
pub struct PunktfunkConnectCancel {
    inner: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// A cancel for one connect. Free it with [`punktfunk_connect_cancel_free`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub extern "C" fn punktfunk_connect_cancel_new() -> *mut PunktfunkConnectCancel {
    Box::into_raw(Box::new(PunktfunkConnectCancel {
        inner: Default::default(),
    }))
}

/// End the connect `c` was passed to, now or as soon as it starts. A connect that returned
/// keeps its connection. Null is a no-op.
///
/// # Safety
/// `c` is null or came from [`punktfunk_connect_cancel_new`] and is not freed yet.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connect_cancel(c: *const PunktfunkConnectCancel) {
    // SAFETY: null or live, under this fn's contract; only the shared flag is written.
    if let Some(c) = unsafe { c.as_ref() } {
        c.inner.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Free a cancel. Null is a no-op.
///
/// # Safety
/// `c` is null or came from [`punktfunk_connect_cancel_new`], no call that takes it is running,
/// and it is not used after this call.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connect_cancel_free(c: *mut PunktfunkConnectCancel) {
    if !c.is_null() {
        // SAFETY: a live handle from `punktfunk_connect_cancel_new`, freed once (contract).
        drop(unsafe { Box::from_raw(c) });
    }
}

/// [`PunktfunkProfileUnlock::kind`]: the account password as typed.
pub const PUNKTFUNK_UNLOCK_PASSWORD: u8 = 1;
/// [`PunktfunkProfileUnlock::kind`]: a signature over [`punktfunk_profile_unlock_message`].
pub const PUNKTFUNK_UNLOCK_KEY_PROOF: u8 = 2;
/// [`PunktfunkProfileUnlock::enroll_alg`]: enrol no key.
pub const PUNKTFUNK_ENROLL_NONE: u8 = 0;
/// [`PunktfunkProfileUnlock::enroll_alg`]: ECDSA P-256 with SHA-256, the 65-byte SEC1 point.
pub const PUNKTFUNK_ENROLL_P256: u8 = 1;
/// [`PunktfunkProfileUnlock::enroll_alg`]: RSA 2048 PKCS#1 v1.5 with SHA-256, a DER
/// `RSAPublicKey` of at most 600 bytes.
pub const PUNKTFUNK_ENROLL_RSA2048: u8 = 2;
/// Bytes [`punktfunk_profile_unlock_message`] writes.
pub const PUNKTFUNK_UNLOCK_MESSAGE_LEN: usize = 152;

/// What opens a profile on a person's own account ([`PunktfunkConnectOpts::unlock`]). Password:
/// `secret` is the password as typed, UTF-8, 1 to 512 bytes, never trimmed, no NUL; optionally
/// with a key to enrol. Key proof: `secret` is the signature, 1 to 1024 bytes, and nothing else
/// is set.
#[cfg(feature = "quic")]
#[repr(C)]
pub struct PunktfunkProfileUnlock {
    /// `PUNKTFUNK_UNLOCK_*`.
    pub kind: u8,
    /// Password only: `1` keeps this device signed in to the profile.
    pub stay_signed_in: u8,
    /// Password only: `PUNKTFUNK_ENROLL_*` of `enroll_key`.
    pub enroll_alg: u8,
    /// Always `0`.
    pub reserved: [u8; 5],
    /// Readable for `secret_len` bytes during the call.
    pub secret: *const u8,
    /// See `secret`.
    pub secret_len: usize,
    /// The public key to enrol, readable for `enroll_key_len` bytes; null with
    /// `PUNKTFUNK_ENROLL_NONE`.
    pub enroll_key: *const u8,
    /// See `enroll_key`.
    pub enroll_key_len: usize,
}

/// The unlock `u` points at, copied. Null is none; a null buffer with a length is `NullPointer`,
/// any bound of the wire broken `InvalidArg`. Neither buffer is read past the wire's longest
/// value.
///
/// # Safety
/// `u` is null or a readable [`PunktfunkProfileUnlock`] whose buffers are readable for their
/// lengths.
#[cfg(feature = "quic")]
unsafe fn unlock_of(
    u: *const PunktfunkProfileUnlock,
) -> Result<Option<punktfunk_core::quic::v2::msg::ProfileUnlock>, PunktfunkStatus> {
    use punktfunk_core::quic::v2::msg::{
        ProfileUnlock, Zeroizing, ENROLL_RSA_KEY_MAX, UNLOCK_SIGNATURE_MAX,
    };
    // SAFETY: null or readable for one struct, per this fn's contract.
    let Some(u) = (unsafe { u.as_ref() }) else {
        return Ok(None);
    };
    let bytes = |p: *const u8, len: usize, cap: usize| {
        if len > cap {
            return Err(PunktfunkStatus::InvalidArg);
        }
        // SAFETY: null or readable for `len` bytes (caller contract).
        Ok(unsafe { in_bytes(p, len) }?.to_vec())
    };
    let secret = Zeroizing::new(bytes(u.secret, u.secret_len, UNLOCK_SIGNATURE_MAX)?);
    let key = bytes(u.enroll_key, u.enroll_key_len, ENROLL_RSA_KEY_MAX)?;
    ProfileUnlock::new(u.kind, secret, u.stay_signed_in != 0, u.enroll_alg, key)
        .map(Some)
        .map_err(|_| PunktfunkStatus::InvalidArg)
}

/// The bytes a profile's unlock key signs, with SHA-256 as the digest, into `out`:
/// `"punktfunk-seat-unlock-v1" ‖ challenge ‖ seat id ‖ device fingerprint ‖ box fingerprint`.
/// `seat_id` is the seat's 32 lowercase hex characters; `device_sha256` is this device's
/// certificate fingerprint, `box_sha256` the box's as this caller pinned it. `INVALID_ARG` for
/// any other seat id, `NULL_POINTER` for a null argument.
///
/// # Safety
/// `challenge`, `device_sha256` and `box_sha256` are readable for 32 bytes; `seat_id` is a
/// NUL-terminated string; `out` is writable for [`PUNKTFUNK_UNLOCK_MESSAGE_LEN`] bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_profile_unlock_message(
    challenge: *const u8,
    seat_id: *const std::os::raw::c_char,
    device_sha256: *const u8,
    box_sha256: *const u8,
    out: *mut u8,
) -> PunktfunkStatus {
    let build = punktfunk_core::quic::v2::msg::unlock_signed_message;
    // SAFETY: this function's contract is `message_into`'s.
    guard(|| unsafe { message_into(challenge, seat_id, device_sha256, box_sha256, out, build) })
}

/// Bytes [`punktfunk_locked_profile_unlock_message`] writes.
pub const PUNKTFUNK_LOCKED_PROFILE_UNLOCK_MESSAGE_LEN: usize = 187;

/// What a locked profile's unlock key signs, with SHA-256 as the digest, into `out`:
/// `"punktfunk-profile-unlock-v1" ‖ challenge ‖ profile id, zero-padded to 64 ‖ device
/// fingerprint ‖ box fingerprint`. `profile_id` is 1 to 64 of `[A-Za-z0-9_-]`; the rest is
/// [`punktfunk_profile_unlock_message`]'s. `INVALID_ARG` for any other id, `NULL_POINTER` for a
/// null argument.
///
/// # Safety
/// `challenge`, `device_sha256` and `box_sha256` are readable for 32 bytes; `profile_id` is a
/// NUL-terminated string; `out` is writable for [`PUNKTFUNK_LOCKED_PROFILE_UNLOCK_MESSAGE_LEN`]
/// bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_locked_profile_unlock_message(
    challenge: *const u8,
    profile_id: *const std::os::raw::c_char,
    device_sha256: *const u8,
    box_sha256: *const u8,
    out: *mut u8,
) -> PunktfunkStatus {
    let build = punktfunk_core::quic::v2::msg::profile_unlock_signed_message;
    // SAFETY: this function's contract is `message_into`'s.
    guard(|| unsafe { message_into(challenge, profile_id, device_sha256, box_sha256, out, build) })
}

/// A signed unlock message's builder: challenge, id, device and box fingerprints.
#[cfg(feature = "quic")]
type BuildMessage<const N: usize> =
    fn(&[u8; 32], &str, &[u8; 32], &[u8; 32]) -> punktfunk_core::Result<[u8; N]>;

/// `build`'s message over the three 32-byte inputs and the id, into `out`.
///
/// # Safety
/// As [`punktfunk_profile_unlock_message`], with `out` writable for `N` bytes.
#[cfg(feature = "quic")]
unsafe fn message_into<const N: usize>(
    challenge: *const u8,
    id: *const std::os::raw::c_char,
    device_sha256: *const u8,
    box_sha256: *const u8,
    out: *mut u8,
    build: BuildMessage<N>,
) -> PunktfunkStatus {
    if out.is_null() {
        return PunktfunkStatus::NullPointer;
    }
    // SAFETY: null or readable for 32 bytes (caller contract).
    let fp = |p: *const u8| unsafe { in_bytes(p, 32) }.map(<[u8; 32]>::try_from);
    let (Ok(Ok(c)), Ok(Ok(d)), Ok(Ok(b))) = (fp(challenge), fp(device_sha256), fp(box_sha256))
    else {
        return PunktfunkStatus::NullPointer;
    };
    // SAFETY: null or NUL-terminated, per this function's contract.
    let id = match unsafe { opt_cstr(id) } {
        Ok(Some(s)) => s,
        Ok(None) => return PunktfunkStatus::NullPointer,
        Err(()) => return PunktfunkStatus::InvalidArg,
    };
    match build(&c, id, &d, &b) {
        Ok(m) => {
            // SAFETY: `out` is non-null and writable for the message's length (caller
            // contract); a byte array has alignment 1.
            unsafe { put(out.cast(), m) };
            PunktfunkStatus::Ok
        }
        Err(_) => PunktfunkStatus::InvalidArg,
    }
}

/// [`PunktfunkConnectOpts::reformat`]: this caller rebuilds its decoder on a frame flagged
/// [`FRAME_NEW_FORMAT`](punktfunk_core::packet::FRAME_NEW_FORMAT), from the codec, colour and
/// chroma getters read right after it.
#[cfg(feature = "quic")]
pub const PUNKTFUNK_REFORMAT_VIDEO: u8 = 1;

/// [`PunktfunkConnectOpts::reformat`]: this caller reopens its audio player when
/// `punktfunk_connection_next_audio_pcm` returns `PUNKTFUNK_STATUS_AUDIO_FORMAT`.
#[cfg(feature = "quic")]
pub const PUNKTFUNK_REFORMAT_AUDIO: u8 = 2;

/// [`PunktfunkConnectOpts::reformat`]: this caller reads the compositor, the host capability
/// bytes and the two host touchpad getters again whenever [`punktfunk_connection_caps_seq`]
/// moves.
#[cfg(feature = "quic")]
pub const PUNKTFUNK_REFORMAT_CAPS: u8 = 4;

// No tail padding (append contract). On grow: freeze `CONNECT_OPTS_MIN_SIZE`, update these sizes.
// `video_fit` sits in the byte v35–v40 callers zeroed as `reserved0`, `display_*_mm` in the
// v73–v75 `reserved7`, `monitor_*_mm` in bytes of the v80–v85 `reserved8`.
#[cfg(feature = "quic")]
const _: () = {
    use core::mem::{offset_of, size_of};
    #[cfg(target_pointer_width = "64")]
    assert!(
        size_of::<PunktfunkConnectOpts>() == 408
            && offset_of!(PunktfunkConnectOpts, video_fit) == 100
            && offset_of!(PunktfunkConnectOpts, delivery_flags) == 121
            && offset_of!(PunktfunkConnectOpts, profile_id) == 128
            && offset_of!(PunktfunkConnectOpts, pyrowave_bpp_x100) == 136
            && offset_of!(PunktfunkConnectOpts, reformat) == 138
            && offset_of!(PunktfunkConnectOpts, on_pending) == 144
            && offset_of!(PunktfunkConnectOpts, screens) == 160
            && offset_of!(PunktfunkConnectOpts, shows_screens) == 169
            && offset_of!(PunktfunkConnectOpts, unlock) == 176
            && offset_of!(PunktfunkConnectOpts, prompts_unlock) == 184
            && offset_of!(PunktfunkConnectOpts, view_width) == 192
            && offset_of!(PunktfunkConnectOpts, screen_views) == 200
            && offset_of!(PunktfunkConnectOpts, host_screen) == 208
            && offset_of!(PunktfunkConnectOpts, refresh_mhz) == 216
            && offset_of!(PunktfunkConnectOpts, display_width_mm) == 220
            && offset_of!(PunktfunkConnectOpts, screen_areas) == 224
            && offset_of!(PunktfunkConnectOpts, pq_cert_pem) == 232
            && offset_of!(PunktfunkConnectOpts, pq_pin_confirmed) == 256
            && offset_of!(PunktfunkConnectOpts, monitor_width_mm) == 258
            && offset_of!(PunktfunkConnectOpts, vr_projection) == 264
            && offset_of!(PunktfunkConnectOpts, vr_headset) == 356
            && offset_of!(PunktfunkConnectOpts, invite_server) == 360
            && offset_of!(PunktfunkConnectOpts, vr_strongest_shape) == 384
            && offset_of!(PunktfunkConnectOpts, take_over) == 392
            && offset_of!(PunktfunkConnectOpts, cancel) == 400
            && size_of::<PunktfunkProfileUnlock>() == 40
    );
    #[cfg(target_pointer_width = "32")]
    assert!(
        size_of::<PunktfunkConnectOpts>() == 312
            && offset_of!(PunktfunkConnectOpts, video_fit) == 72
            && offset_of!(PunktfunkConnectOpts, delivery_flags) == 85
            && offset_of!(PunktfunkConnectOpts, profile_id) == 92
            && offset_of!(PunktfunkConnectOpts, pyrowave_bpp_x100) == 96
            && offset_of!(PunktfunkConnectOpts, reformat) == 98
            && offset_of!(PunktfunkConnectOpts, on_pending) == 104
            && offset_of!(PunktfunkConnectOpts, screens) == 112
            && offset_of!(PunktfunkConnectOpts, shows_screens) == 117
            && offset_of!(PunktfunkConnectOpts, unlock) == 124
            && offset_of!(PunktfunkConnectOpts, prompts_unlock) == 128
            && offset_of!(PunktfunkConnectOpts, view_width) == 136
            && offset_of!(PunktfunkConnectOpts, screen_views) == 144
            && offset_of!(PunktfunkConnectOpts, host_screen) == 148
            && offset_of!(PunktfunkConnectOpts, refresh_mhz) == 152
            && offset_of!(PunktfunkConnectOpts, display_width_mm) == 156
            && offset_of!(PunktfunkConnectOpts, screen_areas) == 160
            && offset_of!(PunktfunkConnectOpts, pq_cert_pem) == 164
            && offset_of!(PunktfunkConnectOpts, pq_pin_confirmed) == 176
            && offset_of!(PunktfunkConnectOpts, monitor_width_mm) == 178
            && offset_of!(PunktfunkConnectOpts, vr_projection) == 184
            && offset_of!(PunktfunkConnectOpts, vr_headset) == 276
            && offset_of!(PunktfunkConnectOpts, invite_server) == 280
            && offset_of!(PunktfunkConnectOpts, vr_strongest_shape) == 292
            && offset_of!(PunktfunkConnectOpts, take_over) == 300
            && offset_of!(PunktfunkConnectOpts, cancel) == 308
            && size_of::<PunktfunkProfileUnlock>() == 24
    );
};

/// All zero, as C's `= {0}` leaves it, with this build's `struct_size`.
#[cfg(feature = "quic")]
impl Default for PunktfunkConnectOpts {
    fn default() -> Self {
        PunktfunkConnectOpts {
            struct_size: std::mem::size_of::<Self>() as u32,
            host: ptr::null(),
            launch_id: ptr::null(),
            pin_sha256: ptr::null(),
            client_cert_pem: ptr::null(),
            client_key_pem: ptr::null(),
            device_name: ptr::null(),
            width: 0,
            height: 0,
            refresh_hz: 0,
            compositor: 0,
            gamepad: 0,
            bitrate_kbps: 0,
            audio_rate_hz: 0,
            timeout_ms: 0,
            port: 0,
            video_caps: 0,
            audio_channels: 0,
            audio_bits: 0,
            video_codecs: 0,
            preferred_codec: 0,
            client_caps: 0,
            reserved1: 0,
            video_fit: 0,
            reserved0: [0; 3],
            preset_id: ptr::null(),
            preset_name: ptr::null(),
            reserved3: 0,
            delivery_flags: 0,
            reserved2: [0; 6],
            profile_id: ptr::null(),
            pyrowave_bpp_x100: 0,
            reformat: 0,
            reserved4: [0; 5],
            on_pending: None,
            on_pending_ctx: ptr::null_mut(),
            screens: ptr::null(),
            screen_count: 0,
            shows_screens: 0,
            reserved5: [0; 6],
            unlock: ptr::null(),
            prompts_unlock: 0,
            reserved6: [0; 7],
            view_width: 0,
            view_height: 0,
            screen_views: ptr::null(),
            host_screen: ptr::null(),
            refresh_mhz: 0,
            display_width_mm: 0,
            display_height_mm: 0,
            screen_areas: ptr::null(),
            pq_cert_pem: ptr::null(),
            pq_key_pem: ptr::null(),
            pq_pin_sha256: ptr::null(),
            pq_pin_confirmed: 0,
            reserved8: 0,
            monitor_width_mm: 0,
            monitor_height_mm: 0,
            reserved9: [0; 2],
            vr_projection: [0.0; 8],
            vr_eye_offset: [0.0; 6],
            vr_refresh_mhz: [0; 8],
            vr_peak_over_sdr_white: 0.0,
            vr_headset: 0,
            vr_devices: 0,
            reserved10: [0; 2],
            invite_server: ptr::null(),
            invite_code: ptr::null(),
            invite_rejoin: ptr::null(),
            vr_strongest_shape: [0.0; 2],
            take_over: 0,
            reserved11: [0; 7],
            cancel: ptr::null(),
        }
    }
}

#[cfg(feature = "quic")]
thread_local! {
    /// What the host said with the last connect or pairing it refused on this thread.
    static REFUSAL: std::cell::RefCell<punktfunk_core::quic::Refused> =
        std::cell::RefCell::new(Default::default());
}

/// Keep `e`'s sentence for [`punktfunk_connect_refusal`], and give its status.
#[cfg(feature = "quic")]
fn refused(e: &punktfunk_core::error::PunktfunkError) -> PunktfunkStatus {
    let said = match e {
        punktfunk_core::error::PunktfunkError::Rejected(_, said) => said.clone(),
        _ => Default::default(),
    };
    REFUSAL.with(|r| *r.borrow_mut() = said);
    e.status()
}

/// The sentence the host sent when it refused the last connect, pairing or request for
/// access on this thread, for a caller holding a `PUNKTFUNK_STATUS_REJECTED_*` status: a
/// host can name what only it knows, such as who holds the seat. Empty when it said nothing.
/// Read on the same thread, right after the failed call. `INVALID_ARG` when `out` is null or
/// `cap` too small for it and a NUL.
///
/// # Safety
/// `out` is null or writable for `cap` bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connect_refusal(
    out: *mut std::os::raw::c_char,
    cap: usize,
) -> PunktfunkStatus {
    crate::guard(|| {
        let said = REFUSAL.with(|r| r.borrow().reason.clone());
        // SAFETY: the caller passes `out` null or writable for `cap` bytes.
        match unsafe { crate::write_cstr(out, cap, &said) } {
            true => PunktfunkStatus::Ok,
            false => PunktfunkStatus::InvalidArg,
        }
    })
}

/// [`punktfunk_connect_refusal`] by message, in `punktfunk_connection_launch_message`'s
/// lines: the host message the sentence is the English of, the sentence, then each placeholder
/// as `name<TAB>value`. The id is empty from a host that names none. A 1024-byte buffer is
/// ample: the wire caps the id at 64 bytes, the sentence at 256 and each of at most 2
/// placeholders at 64 + 200.
///
/// # Safety
/// `out` is null or writable for `cap` bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connect_refusal_message(
    out: *mut std::os::raw::c_char,
    cap: usize,
) -> PunktfunkStatus {
    crate::guard(|| {
        let said = REFUSAL.with(|r| crate::connection::host::refusal_lines(&r.borrow()));
        // SAFETY: the caller passes `out` null or writable for `cap` bytes.
        match unsafe { crate::write_cstr(out, cap, &said) } {
            true => PunktfunkStatus::Ok,
            false => PunktfunkStatus::InvalidArg,
        }
    })
}

/// Tells an app that the host's operator is deciding about this device. `ctx` is the pointer
/// registered beside it; `device_code` is the code to show, NUL-terminated and valid during the
/// call, empty for a connect with no identity. Null: not told.
#[cfg(feature = "quic")]
pub type PunktfunkOnPending = Option<
    unsafe extern "C" fn(ctx: *mut std::os::raw::c_void, device_code: *const std::os::raw::c_char),
>;

/// A caller's `on_pending` and its context, carried to the connecting thread that calls it.
#[cfg(feature = "quic")]
struct PendingHook(
    unsafe extern "C" fn(*mut std::os::raw::c_void, *const std::os::raw::c_char),
    usize,
);

#[cfg(feature = "quic")]
impl PendingHook {
    fn call(&self, code: String) {
        let code = std::ffi::CString::new(code).unwrap_or_default();
        // SAFETY: the caller's contract on [`PunktfunkOnPending`]: the function takes back the
        // context it registered, on the thread inside the call, and reads `code` before it
        // returns.
        unsafe { (self.0)(self.1 as *mut std::os::raw::c_void, code.as_ptr()) }
    }
}

/// What the entry points before [`punktfunk_connect_ex7`] imply: stereo, HEVC only.
#[cfg(feature = "quic")]
fn legacy_opts() -> PunktfunkConnectOpts {
    PunktfunkConnectOpts {
        audio_channels: 2,
        video_codecs: punktfunk_core::quic::CODEC_HEVC,
        ..Default::default()
    }
}

/// What [`punktfunk_set_session_preset`] last named. Process-wide, so a connect whose opts name
/// no preset reads it once, at entry, into that dial's own parameters.
#[cfg(feature = "quic")]
static SESSION_PRESET: std::sync::Mutex<Option<punktfunk_core::quic::SessionPreset>> =
    std::sync::Mutex::new(None);

/// Name the settings preset the next connect sends: its stable id and display name. The host
/// shows it and hands it to hooks; the stream is unchanged. A null `id` names none. The value
/// outlives the call, so set it before every connect. ABI v38.
///
/// Process-wide: two overlapping dials share it. [`PunktfunkConnectOpts::preset_id`] names a
/// preset for one dial and wins over this.
///
/// # Safety
/// `id` and `name` are null or NUL-terminated C strings, read during this call only.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_set_session_preset(
    id: *const std::os::raw::c_char,
    name: *const std::os::raw::c_char,
) {
    // SAFETY: null or NUL-terminated per the contract above.
    let preset = match unsafe { (opt_cstr(id), opt_cstr(name)) } {
        (Ok(Some(id)), name) => {
            punktfunk_core::quic::SessionPreset::new(id, name.ok().flatten().unwrap_or(""))
        }
        _ => None,
    };
    *lock_recover(&SESSION_PRESET) = preset;
}

/// Minimum `struct_size` [`punktfunk_connect_opts`] accepts. Frozen: when the
/// struct grows this stays put so older callers keep connecting; only the size
/// asserts above move.
#[cfg(all(feature = "quic", target_pointer_width = "64"))]
const CONNECT_OPTS_MIN_SIZE: usize = 96;
#[cfg(all(feature = "quic", target_pointer_width = "32"))]
const CONNECT_OPTS_MIN_SIZE: usize = 68;

/// Connect with every option in one growable [`PunktfunkConnectOpts`]: the `connect_ex*`
/// family's arguments, `video_fit` and the session preset. New options land only in this
/// struct; the `connect_ex*` entry points stay frozen.
///
/// `status_out` (nullable) is written on every path; `observed_sha256_out`
/// (null or 32 bytes) receives the host fingerprint on success.
///
/// # Safety
/// `opts` is null or points to at least `opts->struct_size` readable bytes laid
/// out as its declared [`PunktfunkConnectOpts`]; pointer fields follow
/// [`punktfunk_connect_ex11`]; `observed_sha256_out` is null or valid for 32 bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connect_opts(
    opts: *const PunktfunkConnectOpts,
    observed_sha256_out: *mut u8,
    status_out: *mut i32,
) -> *mut PunktfunkConnection {
    let set_status = |s: punktfunk_core::error::PunktfunkStatus| {
        // SAFETY: the caller passes `status_out` null or writable for one value.
        unsafe { put(status_out, s as i32) };
    };
    // SAFETY: the caller's `opts`, under this fn's contract.
    let o = match unsafe { opts_prefix(opts) } {
        Ok(o) => o,
        Err(s) => {
            set_status(s);
            return std::ptr::null_mut();
        }
    };
    // SAFETY: pointer fields forwarded unchanged; the copy did not deref what they point at.
    unsafe { connect_ex_impl(&o, observed_sha256_out, status_out) }
}

/// `opts` as this build lays it out: the caller's `struct_size` bytes over zeros, so a field past
/// them reads as zero. Null is `NullPointer`, a size under the frozen minimum `InvalidArg`.
///
/// # Safety
/// `opts` is null or readable for its own `struct_size` bytes, as [`punktfunk_connect_opts`].
#[cfg(feature = "quic")]
unsafe fn opts_prefix(
    opts: *const PunktfunkConnectOpts,
) -> Result<PunktfunkConnectOpts, PunktfunkStatus> {
    if opts.is_null() {
        return Err(PunktfunkStatus::NullPointer);
    }
    // SAFETY: `addr_of!` does not form a `&`; the caller may have a different size.
    let declared = unsafe { std::ptr::addr_of!((*opts).struct_size).read_unaligned() } as usize;
    if declared < CONNECT_OPTS_MIN_SIZE {
        return Err(PunktfunkStatus::InvalidArg);
    }
    let mut o = PunktfunkConnectOpts::default();
    let take = declared.min(std::mem::size_of::<PunktfunkConnectOpts>());
    // SAFETY: `opts` is readable for `declared >= take`; `o` is a local and cannot overlap.
    // Every field is an integer, a raw pointer or an `Option` of a function pointer (null is
    // `None`), so any bytes are a valid value.
    unsafe {
        std::ptr::copy_nonoverlapping(
            opts.cast::<u8>(),
            std::ptr::addr_of_mut!(o).cast::<u8>(),
            take,
        );
    }
    Ok(o)
}

/// Shared body of the connect family: [`connect_params`], then the dial. `status_out` is
/// written on every path.
///
/// # Safety
/// `o`'s pointer fields follow [`punktfunk_connect_opts`]; `observed_sha256_out` is null or
/// valid for 32 bytes; `status_out` is null or writable for one `i32`.
#[cfg(feature = "quic")]
unsafe fn connect_ex_impl(
    o: &PunktfunkConnectOpts,
    observed_sha256_out: *mut u8,
    status_out: *mut i32,
) -> *mut PunktfunkConnection {
    let set_status = |s: punktfunk_core::error::PunktfunkStatus| {
        // SAFETY: the caller passes `status_out` null or writable for one value.
        unsafe { put(status_out, s as i32) };
    };
    let r = std::panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `o`'s pointer fields are the caller's, under this fn's contract.
        let params = match unsafe { connect_params(o) } {
            Ok(p) => p,
            Err(s) => {
                set_status(s);
                return std::ptr::null_mut();
            }
        };
        match punktfunk_core::client::NativeClient::connect(params) {
            Ok(c) => {
                // SAFETY: `observed_sha256_out` is null or writable for 32 bytes (caller contract).
                unsafe { put_sha256(observed_sha256_out, c.host_fingerprint) };
                set_status(punktfunk_core::error::PunktfunkStatus::Ok);
                Box::into_raw(Box::new(PunktfunkConnection {
                    inner: c,
                    last: std::sync::Mutex::new(None),
                    last_screens: std::sync::Mutex::default(),
                    last_audio: std::sync::Mutex::new(None),
                    audio_pcm: std::sync::Mutex::new(AudioPcmState::default()),
                    pad_pcm: std::sync::Mutex::new(PadPcmState::default()),
                    last_clip: std::sync::Mutex::new(None),
                    last_file: std::sync::Mutex::new(None),
                    last_list: std::sync::Mutex::new(None),
                    last_cursor_shape: std::sync::Mutex::new(None),
                    hud_snap: std::sync::Mutex::new(punktfunk_core::hud::StatsSnapshot::default()),
                }))
            }
            Err(e) => {
                set_status(refused(&e));
                std::ptr::null_mut()
            }
        }
    }));
    r.unwrap_or_else(|_| {
        set_status(punktfunk_core::error::PunktfunkStatus::Panic);
        std::ptr::null_mut()
    })
}

/// The dial `o` asks for. A null or non-UTF-8 `host` without an invite, half an invite, half an
/// identity and an unlock outside the wire's bounds are `InvalidArg`; a bad launch id, device name, preset or screen wish degrades
/// to none (the OS name for the device).
///
/// # Safety
/// Each pointer field of `o` is null or valid as [`punktfunk_connect_opts`] documents.
#[cfg(feature = "quic")]
unsafe fn connect_params(
    o: &PunktfunkConnectOpts,
) -> Result<punktfunk_core::client::ConnectParams, PunktfunkStatus> {
    // SAFETY: caller C string, NUL-terminated or null; borrowed for this call only.
    let host = match unsafe { opt_cstr(o.host) } {
        _ if !o.invite_server.is_null() => "",
        Ok(Some(host)) => host,
        _ => return Err(PunktfunkStatus::InvalidArg),
    };
    // SAFETY: as above.
    let launch = match unsafe { opt_cstr(o.launch_id) } {
        Ok(Some(s)) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    };
    // Truncate on a character boundary; empty is the OS default.
    // SAFETY: as above.
    let name = match unsafe { opt_cstr(o.device_name) } {
        Ok(Some(s)) if !s.trim().is_empty() => clamp_device_name(s.trim()),
        _ => punktfunk_core::client::device_name(),
    };
    // Unrecognized = Auto must hold for the full u32 domain: `as u8` would wrap
    // 0x101 into a concrete choice before `from_u8`'s fallback could apply.
    let compositor = u8::try_from(o.compositor)
        .map(punktfunk_core::config::CompositorPref::from_u8)
        .unwrap_or_default();
    let gamepad = u8::try_from(o.gamepad)
        .map(punktfunk_core::config::GamepadPref::from_u8)
        .unwrap_or_default();
    let pin = if o.pin_sha256.is_null() {
        None
    } else {
        let mut p = [0u8; 32];
        // SAFETY: a non-null pin is valid for 32 bytes (caller contract); copied out here.
        p.copy_from_slice(unsafe { std::slice::from_raw_parts(o.pin_sha256, 32) });
        Some(p)
    };
    // SAFETY: as above.
    let identity = match unsafe { (opt_cstr(o.client_cert_pem), opt_cstr(o.client_key_pem)) } {
        (Ok(Some(c)), Ok(Some(k))) => Some((c.to_string(), k.to_string())),
        (Ok(None), Ok(None)) => None,
        // Half an identity or bad UTF-8: fail closed.
        _ => return Err(PunktfunkStatus::InvalidArg),
    };
    // SAFETY: as above.
    let preset = match unsafe { opt_cstr(o.preset_id) } {
        Ok(None) => lock_recover(&SESSION_PRESET).clone(),
        Ok(Some(id)) => {
            // SAFETY: as above.
            let name = unsafe { opt_cstr(o.preset_name) }.ok().flatten();
            punktfunk_core::quic::SessionPreset::new(id, name.unwrap_or(""))
        }
        Err(()) => None,
    };
    // An id the host can't hold is no ask: the host then picks, as it does for null.
    // SAFETY: as above.
    let profile = match unsafe { opt_cstr(o.profile_id) } {
        Ok(Some(id)) if !id.is_empty() && id.len() <= PUNKTFUNK_PROFILE_ID_MAX => {
            Some(id.to_string())
        }
        _ => None,
    };
    // SAFETY: as above.
    let screen_wish = unsafe { opt_cstr(o.host_screen) }
        .ok()
        .flatten()
        .and_then(punktfunk_core::quic::v2::hello::ScreenWish::parse);
    let mode = punktfunk_core::config::Mode {
        width: o.width,
        height: o.height,
        refresh_hz: o.refresh_hz,
        refresh_mhz: 0,
    }
    .stating(o.refresh_mhz);
    let n = usize::from(o.screen_count).min(PUNKTFUNK_SCREENS_MAX);
    // SAFETY: `screens`, `screen_views` and `screen_areas` are null or readable for
    // `screen_count >= n` records (caller contract).
    let screens =
        unsafe { super::screens::screens_at(o.screens, o.screen_views, o.screen_areas, n) };
    // An unlock goes only to a pinned host; refused before its secret is read.
    if !o.unlock.is_null() && pin.is_none() {
        return Err(PunktfunkStatus::InvalidArg);
    }
    // SAFETY: `unlock` is null or a readable struct whose buffers match their lengths.
    let unlock = unsafe { unlock_of(o.unlock) }?;
    // SAFETY: as above; `pq_pin_sha256` is null or readable for 32 bytes.
    let pq = unsafe { pq_trust_of(o) }?;
    // SAFETY: as above; `invite_rejoin` is null or readable for 16 bytes.
    let invite = unsafe { invite_of(o) }?;
    // An invite's link names the host by its ML-DSA-87 certificate alone.
    let pinned = pq.as_ref().is_some_and(|t| t.host_pin.is_some());
    if invite.is_some() && !pinned {
        return Err(PunktfunkStatus::InvalidArg);
    }
    let vr = vr_headset_of(o)?;
    Ok(punktfunk_core::client::ConnectParams {
        vr,
        view: (o.view_width > 0 && o.view_height > 0).then_some((o.view_width, o.view_height)),
        display_mm: (o.display_width_mm > 0 && o.display_height_mm > 0)
            .then_some((o.display_width_mm, o.display_height_mm)),
        monitor_mm: (o.monitor_width_mm > 0 && o.monitor_height_mm > 0)
            .then_some((o.monitor_width_mm, o.monitor_height_mm)),
        prompts_unlock: o.prompts_unlock != 0,
        unlock,
        compositor,
        gamepad,
        bitrate_kbps: o.bitrate_kbps,
        pyrowave_bpp_x100: o.pyrowave_bpp_x100,
        video_caps: o.video_caps,
        audio_channels: punktfunk_core::audio::normalize_channels(o.audio_channels),
        // Unvalidated on purpose: a bad rate is the host's to decline, not a failed connect.
        audio_rate_hz: o.audio_rate_hz,
        audio_bits: o.audio_bits,
        video_fit: punktfunk_core::video_fit::VideoFit::from_wire(o.video_fit),
        video_codecs: o.video_codecs,
        preferred_codec: punktfunk_core::quic::CodecPreference::from_byte(o.preferred_codec),
        // CLIENT_CAP_CURSOR: host stops compositing; only if the embedder draws the cursor.
        client_caps: o.client_caps,
        launch,
        name: Some(name),
        pin,
        identity,
        pq,
        invite,
        preset,
        profile,
        take_over: o.take_over == 1,
        screen_wish,
        probe_only: o.delivery_flags & punktfunk_core::quic::EXT_DELIVERY_PROBE_ONLY != 0,
        pad_only: o.delivery_flags & punktfunk_core::quic::EXT_DELIVERY_PAD_ONLY != 0,
        rebuilds_decoder: o.reformat & PUNKTFUNK_REFORMAT_VIDEO != 0,
        reopens_audio: o.reformat & PUNKTFUNK_REFORMAT_AUDIO != 0,
        follows_caps: o.reformat & PUNKTFUNK_REFORMAT_CAPS != 0,
        screens,
        shows_screens: o.shows_screens != 0,
        on_pending: o.on_pending.map(|f| {
            let hook = PendingHook(f, o.on_pending_ctx as usize);
            let told: std::sync::Arc<dyn Fn(String) + Send + Sync> =
                std::sync::Arc::new(move |code| hook.call(code));
            told
        }),
        // SAFETY: null or a live cancel, under this fn's contract.
        cancel: unsafe { o.cancel.as_ref() }.map(|c| c.inner.clone()),
        // The rest stays default: Legacy coupling (embedders decode what the host answers),
        // no display volume, whole AUs (`PunktfunkFrame` cannot tell a part).
        ..punktfunk_core::client::ConnectParams::new(
            host,
            o.port,
            mode,
            std::time::Duration::from_millis(u64::from(o.timeout_ms)),
        )
    })
}

/// The headset `o` describes, or none without `vr_headset`. A value that is not finite, and a
/// strongest shape outside 0..=1, is `InvalidArg`: the host would refuse the description and run
/// the session plain, or read no shape in it.
#[cfg(feature = "quic")]
fn vr_headset_of(
    o: &PunktfunkConnectOpts,
) -> Result<Option<punktfunk_core::quic::v2::vr::VrHeadset>, PunktfunkStatus> {
    if o.vr_headset == 0 {
        return Ok(None);
    }
    let floats = o.vr_projection.iter().chain(&o.vr_eye_offset);
    if !floats
        .chain([&o.vr_peak_over_sdr_white])
        .all(|f| f.is_finite())
        || !punktfunk_core::quic::v2::vr::is_shape(&o.vr_strongest_shape)
    {
        return Err(PunktfunkStatus::InvalidArg);
    }
    let (p, e) = (o.vr_projection, o.vr_eye_offset);
    Ok(Some(punktfunk_core::quic::v2::vr::VrHeadset {
        projection: [[p[0], p[1], p[2], p[3]], [p[4], p[5], p[6], p[7]]],
        eye_offset: [[e[0], e[1], e[2]], [e[3], e[4], e[5]]],
        refresh_mhz: o
            .vr_refresh_mhz
            .iter()
            .copied()
            .filter(|&r| r > 0)
            .collect(),
        peak_over_sdr_white: match o.vr_peak_over_sdr_white {
            0.0 => 1.0,
            peak => peak,
        },
        gaze: o.vr_devices & PUNKTFUNK_VR_GAZE != 0,
        strongest_shape: o.vr_strongest_shape,
    }))
}

/// The rate, kbps, a PyroWave quality of `bpp_x100` hundredths of a bit per pixel needs at a
/// mode: what the quality row shows. `0` prices the client default
/// (`punktfunk_core::pyrowave::BPP_DEFAULT`). Pass the mode a connect would ask for and the
/// chroma and depth the player's switches ask.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub extern "C" fn punktfunk_pyrowave_kbps(
    width: u32,
    height: u32,
    refresh_hz: u32,
    chroma_444: bool,
    bit_depth: u8,
    bpp_x100: u16,
) -> u32 {
    use punktfunk_core::pyrowave::{bpp_of_x100, kbps_for, BPP_DEFAULT};
    let mode = punktfunk_core::config::Mode {
        width,
        height,
        refresh_hz,
        refresh_mhz: 0,
    };
    let bpp = bpp_of_x100(bpp_x100).unwrap_or(BPP_DEFAULT);
    kbps_for(&mode, chroma_444, bit_depth, bpp)
}

/// What the OS says about this device's interface toward `host_ip`, or toward its default
/// route when `host_ip` is null or no IP literal: `PUNKTFUNK_IFACE_KIND_*` and link speed in
/// Mbit/s, `0` where it did not say. `false` when it named no interface; both outs are written
/// either way. A route lookup: nothing is sent.
///
/// # Safety
/// `host_ip` is null or a NUL-terminated C string; `out_kind` and `out_mbps` are null or
/// writable for one value.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_local_link_facts(
    host_ip: *const std::os::raw::c_char,
    out_kind: *mut u8,
    out_mbps: *mut u32,
) -> bool {
    std::panic::catch_unwind(|| {
        // SAFETY: null or NUL-terminated, per this function's contract.
        let toward = unsafe { opt_cstr(host_ip) }
            .ok()
            .flatten()
            .and_then(|s| s.trim().parse().ok());
        let facts = punktfunk_core::transport::ifinfo::local_link_facts(toward);
        // SAFETY: the caller passes each out null or writable for one value.
        unsafe {
            put(out_kind, facts.kind);
            put(out_mbps, facts.mbps);
        }
        facts.kind != punktfunk_core::transport::IFACE_KIND_UNKNOWN
    })
    .unwrap_or(false)
}

/// `kbps` as a player reads it: `940 Mbit/s`, `1.3 Gbit/s`.
#[cfg(feature = "quic")]
fn pyrowave_rate_text(kbps: u32) -> String {
    use punktfunk_core::pyrowave::{rate, Rate};
    match rate(kbps) {
        Rate::Mbit(n) => pf_l10n::common::common_mbits(n),
        Rate::Gbit(n) => pf_l10n::common::common_gbits(n),
    }
}

/// [`punktfunk_pyrowave_link_warning`]'s line, in the language the process is set to.
#[cfg(feature = "quic")]
fn pyrowave_link_warning(
    required_kbps: u32,
    facts: punktfunk_core::transport::LinkFacts,
) -> Option<String> {
    use pf_l10n::client as m;
    use punktfunk_core::pyrowave::{link_shortfall, LinkShortfall};
    Some(match link_shortfall(required_kbps, facts)? {
        LinkShortfall::Wifi => m::player_pyrowave_bpp_wifi_warning().into(),
        LinkShortfall::Port(mbps) => m::player_pyrowave_bpp_port_warning(
            pyrowave_rate_text(required_kbps),
            pyrowave_rate_text(mbps.saturating_mul(1000)),
        ),
        LinkShortfall::Gbe => m::player_pyrowave_bpp_gbe_warning(pyrowave_rate_text(required_kbps)),
    })
}

/// The line the PyroWave quality row shows when `required_kbps` is more than this device's
/// link carries ([`punktfunk_local_link_facts`]'s `kind` and `mbps`), NUL-terminated into
/// `out`; empty when it fits. One wording for every client, in the language the process is set
/// to ([`pf_l10n::set_languages`]), English before. 160 bytes is ample.
///
/// # Safety
/// `out` is writable for `cap` bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_pyrowave_link_warning(
    required_kbps: u32,
    kind: u8,
    mbps: u32,
    out: *mut std::os::raw::c_char,
    cap: usize,
) -> PunktfunkStatus {
    if out.is_null() || cap == 0 {
        return PunktfunkStatus::NullPointer;
    }
    let facts = punktfunk_core::transport::LinkFacts { kind, mbps };
    let line = pyrowave_link_warning(required_kbps, facts).unwrap_or_default();
    // SAFETY: `out` is writable for `cap` bytes, per this function's contract.
    if !unsafe { crate::write_cstr(out, cap, &line) } {
        return PunktfunkStatus::InvalidArg;
    }
    PunktfunkStatus::Ok
}

/// The ML-DSA-87 half of `o`: its identity and the host's pin it holds. `InvalidArg` for half
/// an identity, or a pin with no identity to dial it on.
///
/// # Safety
/// `o`'s `pq_cert_pem`/`pq_key_pem` are null or NUL-terminated; `pq_pin_sha256` is null or
/// readable for 32 bytes.
#[cfg(feature = "quic")]
unsafe fn pq_trust_of(
    o: &PunktfunkConnectOpts,
) -> Result<Option<punktfunk_core::client::PqTrust>, PunktfunkStatus> {
    use punktfunk_core::client::{PqPin, PqTrust};
    let held = (!o.pq_pin_sha256.is_null()).then(|| {
        let mut p = [0u8; 32];
        // SAFETY: a non-null pin is valid for 32 bytes (caller contract); copied out here.
        p.copy_from_slice(unsafe { std::slice::from_raw_parts(o.pq_pin_sha256, 32) });
        match o.pq_pin_confirmed {
            0 => PqPin::Pending(p),
            _ => PqPin::Confirmed(p),
        }
    });
    // SAFETY: null or NUL-terminated, per this function's contract.
    match unsafe { (opt_cstr(o.pq_cert_pem), opt_cstr(o.pq_key_pem)) } {
        (Ok(Some(c)), Ok(Some(k))) => Ok(Some(PqTrust {
            identity: (c.to_string(), k.to_string()),
            host_pin: held,
        })),
        (Ok(None), Ok(None)) if held.is_none() => Ok(None),
        _ => Err(PunktfunkStatus::InvalidArg),
    }
}

/// The invite `o` joins its host through, or none without `invite_server`. `InvalidArg` for a
/// code no invite link holds.
///
/// # Safety
/// `o`'s `invite_server`/`invite_code` are null or NUL-terminated; `invite_rejoin` is null or
/// readable for 16 bytes.
#[cfg(feature = "quic")]
unsafe fn invite_of(
    o: &PunktfunkConnectOpts,
) -> Result<Option<punktfunk_core::client::Invite>, PunktfunkStatus> {
    if o.invite_server.is_null() {
        return Ok(None);
    }
    let rejoin = match o.invite_rejoin.is_null() {
        true => None,
        // SAFETY: non-null, so readable for 16 bytes (caller contract).
        false => unsafe { in_bytes(o.invite_rejoin, 16) }?.try_into().ok(),
    };
    // SAFETY: null or NUL-terminated, per this function's contract.
    let (server, code) = unsafe { (opt_cstr(o.invite_server), opt_cstr(o.invite_code)) };
    match (server, code) {
        (Ok(Some(server)), Ok(Some(code))) => {
            punktfunk_core::client::Invite::from_link(server, code, rejoin)
                .map(Some)
                .ok_or(PunktfunkStatus::InvalidArg)
        }
        _ => Err(PunktfunkStatus::InvalidArg),
    }
}

/// Generate a persistent client identity: self-signed certificate + private key,
/// both PEM, NUL-terminated, written into the caller's buffers. Generate once,
/// store both, pass them to [`punktfunk_pair_pq`] and every [`punktfunk_connect_opts`], beside
/// the pair of [`punktfunk_generate_identity_mldsa87`].
/// A host may list this client by the certificate's fingerprint. 4096-byte buffers
/// are ample.
///
/// # Safety
/// `cert_pem_out` is writable for `cert_cap` bytes; `key_pem_out` for `key_cap`.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_generate_identity(
    cert_pem_out: *mut std::os::raw::c_char,
    cert_cap: usize,
    key_pem_out: *mut std::os::raw::c_char,
    key_cap: usize,
) -> PunktfunkStatus {
    let mint = punktfunk_core::quic::endpoint::generate_identity;
    // SAFETY: this function's contract is `write_identity`'s.
    unsafe { write_identity(mint, (cert_pem_out, cert_cap), (key_pem_out, key_cap)) }
}

/// Generate this device's ML-DSA-87 identity, as [`punktfunk_generate_identity`] does the
/// P-256 one. Store it beside that one and pass it as `pq_cert_pem`/`pq_key_pem`, to a
/// connect and to pairing. A host that paired this device before 1.0 still names it by the P-256
/// one. 16384-byte buffers are ample.
///
/// # Safety
/// `cert_pem_out` is writable for `cert_cap` bytes; `key_pem_out` for `key_cap`.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_generate_identity_mldsa87(
    cert_pem_out: *mut std::os::raw::c_char,
    cert_cap: usize,
    key_pem_out: *mut std::os::raw::c_char,
    key_cap: usize,
) -> PunktfunkStatus {
    let mint = punktfunk_core::quic::endpoint::generate_identity_mldsa87;
    // SAFETY: this function's contract is `write_identity`'s.
    unsafe { write_identity(mint, (cert_pem_out, cert_cap), (key_pem_out, key_cap)) }
}

/// `mint`'s certificate and key into the two buffers: both fit or neither is written.
///
/// # Safety
/// Each buffer is null or writable for its capacity.
#[cfg(feature = "quic")]
unsafe fn write_identity<E>(
    mint: fn() -> Result<(String, String), E>,
    (cert_pem_out, cert_cap): (*mut std::os::raw::c_char, usize),
    (key_pem_out, key_cap): (*mut std::os::raw::c_char, usize),
) -> PunktfunkStatus {
    guard(|| {
        if cert_pem_out.is_null() || key_pem_out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        let (cert, key) = match mint() {
            Ok(t) => t,
            Err(_) => return PunktfunkStatus::Io,
        };
        // Both fit or neither is written.
        if cert.len() + 1 > cert_cap || key.len() + 1 > key_cap {
            return PunktfunkStatus::InvalidArg;
        }
        // SAFETY: each buffer is writable for its `cap` bytes, per this function's contract.
        unsafe {
            write_cstr(cert_pem_out, cert_cap, &cert);
            write_cstr(key_pem_out, key_cap, &key);
        }
        PunktfunkStatus::Ok
    })
}

/// QUIC reachability probe, mDNS-independent. `Ok` if something answered, `Timeout`
/// otherwise. Blocks up to `timeout_ms`; off the UI thread.
///
/// The handshake is unpinned, so `Ok` says an address is occupied, not that it is YOUR
/// host: pass `observed_sha256_out` and compare it against the record's pin. A stranger
/// who inherits a sleeping host's lease answers too, and counting that as the host lights
/// the pip and shuts the wake gate against the machine that needs waking.
///
/// # Safety
/// `host` is a NUL-terminated UTF-8 string; `observed_sha256_out` is null, or writable
/// for 32 bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_probe(
    host: *const std::os::raw::c_char,
    port: u16,
    timeout_ms: u32,
    observed_sha256_out: *mut u8,
) -> PunktfunkStatus {
    guard(|| {
        // SAFETY: pointers are caller-supplied and null-checked on this path.
        let Ok(Some(host)) = (unsafe { opt_cstr(host) }) else {
            return PunktfunkStatus::NullPointer;
        };
        match punktfunk_core::client::NativeClient::probe_identity(
            host,
            port,
            std::time::Duration::from_millis(timeout_ms as u64),
        ) {
            Some(fp) => {
                // SAFETY: `observed_sha256_out` is null or writable for 32 bytes (caller contract).
                unsafe { put_sha256(observed_sha256_out, fp) };
                PunktfunkStatus::Ok
            }
            None => PunktfunkStatus::Timeout,
        }
    })
}

/// This device's two identities. A pairing call presents the ML-DSA-87 pair
/// ([`punktfunk_generate_identity_mldsa87`]) alone when it is set; the P-256 pair then only tells
/// the fingerprint a host may list this device under. The ML-DSA-87 pair is both null or both
/// set; null pairs on P-256, which a host may refuse.
#[cfg(feature = "quic")]
#[repr(C)]
pub struct PunktfunkPairIdentity {
    pub cert_pem: *const std::os::raw::c_char,
    pub key_pem: *const std::os::raw::c_char,
    pub pq_cert_pem: *const std::os::raw::c_char,
    pub pq_key_pem: *const std::os::raw::c_char,
}

/// A certificate and its key, as PEM.
#[cfg(feature = "quic")]
type PemPair<'a> = (&'a str, &'a str);

/// The PEM pairs of `identity`, P-256 then ML-DSA-87: `NullPointer` without the P-256 pair,
/// `InvalidArg` for half an ML-DSA-87 pair.
///
/// # Safety
/// `identity` is null or valid, and each of its strings null or NUL-terminated UTF-8, all
/// outliving `'a`.
#[cfg(feature = "quic")]
unsafe fn pair_identity<'a>(
    identity: *const PunktfunkPairIdentity,
) -> Result<(PemPair<'a>, Option<PemPair<'a>>), PunktfunkStatus> {
    // SAFETY: null or valid, per this function's contract.
    let id = unsafe { identity.as_ref() }.ok_or(PunktfunkStatus::NullPointer)?;
    // SAFETY: each string is null or NUL-terminated, per this function's contract.
    let (cert, key, pq_cert, pq_key) = unsafe {
        (
            opt_cstr(id.cert_pem),
            opt_cstr(id.key_pem),
            opt_cstr(id.pq_cert_pem),
            opt_cstr(id.pq_key_pem),
        )
    };
    let (Ok(Some(cert)), Ok(Some(key))) = (cert, key) else {
        return Err(PunktfunkStatus::NullPointer);
    };
    match (pq_cert, pq_key) {
        (Ok(Some(c)), Ok(Some(k))) => Ok(((cert, key), Some((c, k)))),
        (Ok(None), Ok(None)) => Ok(((cert, key), None)),
        _ => Err(PunktfunkStatus::InvalidArg),
    }
}

/// What a pairing gave, into the caller's buffers: the host's fingerprint, and the host's
/// ML-DSA-87 pin as [`punktfunk_connection_pq_pin`] writes it.
///
/// # Safety
/// `host_out` and `pq_pin_out` are null or writable for 32 bytes, `pq_state_out` null or
/// writable for one.
#[cfg(feature = "quic")]
unsafe fn put_paired(
    paired: punktfunk_core::client::PairedHost,
    host_out: *mut u8,
    pq_state_out: *mut u8,
    pq_pin_out: *mut u8,
) {
    use punktfunk_core::client::PqPin;
    let state = match paired.pq {
        None => PUNKTFUNK_PQ_PIN_NONE,
        Some(PqPin::Pending(_)) => PUNKTFUNK_PQ_PIN_PENDING,
        Some(PqPin::Confirmed(_)) => PUNKTFUNK_PQ_PIN_CONFIRMED,
    };
    // SAFETY: each buffer is null or writable for its size, per this function's contract.
    unsafe {
        put_sha256(host_out, paired.host);
        put(pq_state_out, state);
        if let Some(pin) = paired.pq {
            put_sha256(pq_pin_out, pin.fingerprint());
        }
    }
}

/// PIN pairing: the host displays a PIN; pass it here. On success the host has stored this
/// client's identity, and its fingerprint is in `host_sha256_out`: persist it as `pin_sha256`
/// for [`punktfunk_connect_opts`]. The host's ML-DSA-87 pin goes into `pq_state_out` (a
/// `PUNKTFUNK_PQ_PIN_*`) and `pq_pin_sha256_out`: persist it too, as
/// `pq_pin_sha256`/`pq_pin_confirmed`. [`PunktfunkStatus::Crypto`]: a wrong PIN.
/// `REJECTED_HOST_NEEDS_UPDATE`: the host has no ML-DSA-87 certificate.
///
/// # Safety
/// `host`/`pin`/`name` are NUL-terminated UTF-8; `identity` is valid, its strings
/// NUL-terminated UTF-8 or, for the ML-DSA-87 pair, null; `host_sha256_out` is writable for
/// 32 bytes; `pq_state_out` is null or writable for one byte, `pq_pin_sha256_out` null or
/// writable for 32.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_pair_pq(
    host: *const std::os::raw::c_char,
    port: u16,
    identity: *const PunktfunkPairIdentity,
    pin: *const std::os::raw::c_char,
    name: *const std::os::raw::c_char,
    host_sha256_out: *mut u8,
    pq_state_out: *mut u8,
    pq_pin_sha256_out: *mut u8,
    timeout_ms: u32,
) -> PunktfunkStatus {
    guard(|| {
        // SAFETY: `identity` and its strings are the caller's, under this fn's contract.
        let ((cert, key), pq) = match unsafe { pair_identity(identity) } {
            Ok(id) => id,
            Err(s) => return s,
        };
        let (Ok(Some(host)), Ok(Some(pin)), Ok(Some(name))) = (
            // SAFETY: pointers are caller-supplied and null-checked on this path.
            unsafe { opt_cstr(host) },
            // SAFETY: pointers are caller-supplied and null-checked on this path.
            unsafe { opt_cstr(pin) },
            // SAFETY: pointers are caller-supplied and null-checked on this path.
            unsafe { opt_cstr(name) },
        ) else {
            return PunktfunkStatus::NullPointer;
        };
        if host_sha256_out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        match punktfunk_core::client::NativeClient::pair(
            host,
            port,
            (cert, key),
            pq,
            pin,
            name,
            std::time::Duration::from_millis(timeout_ms as u64),
        ) {
            Ok(paired) => {
                // SAFETY: `host_sha256_out` is non-null and writable for 32 bytes; the other
                // two are null or writable, per this fn's contract.
                unsafe { put_paired(paired, host_sha256_out, pq_state_out, pq_pin_sha256_out) };
                PunktfunkStatus::Ok
            }
            Err(e) => refused(&e),
        }
    })
}

/// Request access without a PIN: blocks until the host's operator approves this device or
/// refuses it, or `timeout_ms` passes, and never starts a stream. On success the host's
/// fingerprint and ML-DSA-87 pin come back as [`punktfunk_pair_pq`]'s do, to save the same way.
/// `pin_sha256` names the host, its advert's `fp` (null is refused: a host with none pairs by
/// PIN); `pq_pin_sha256` is its advert's `pq`, or null when the advert has none. `on_pending` is
/// called once, on this thread, when the host asks its operator, as
/// [`PunktfunkConnectOpts::on_pending`] is. A refusal is its `PUNKTFUNK_STATUS_REJECTED_*` code:
/// `REJECTED_HOST_NEEDS_UPDATE` from a host that takes no request on ML-DSA-87,
/// `REJECTED_PAIR_AGAIN` from one that has moved to it while `pq_pin_sha256` is null.
///
/// # Safety
/// `host`/`name` are NUL-terminated UTF-8; `identity` is valid, its strings NUL-terminated
/// UTF-8 or, for the ML-DSA-87 pair, null; `pin_sha256` is valid for 32 bytes, `pq_pin_sha256`
/// null or valid for 32; `on_pending` is null or callable with `on_pending_ctx` during this
/// call; `host_sha256_out` is writable for 32 bytes; `pq_state_out` is null or writable for one
/// byte, `pq_pin_sha256_out` null or writable for 32.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_request_access_pq(
    host: *const std::os::raw::c_char,
    port: u16,
    identity: *const PunktfunkPairIdentity,
    pin_sha256: *const u8,
    pq_pin_sha256: *const u8,
    name: *const std::os::raw::c_char,
    on_pending: PunktfunkOnPending,
    on_pending_ctx: *mut std::os::raw::c_void,
    host_sha256_out: *mut u8,
    pq_state_out: *mut u8,
    pq_pin_sha256_out: *mut u8,
    timeout_ms: u32,
) -> PunktfunkStatus {
    use punktfunk_core::client::{PqPin, PqTrust};
    guard(|| {
        // SAFETY: `identity` and its strings are the caller's, under this fn's contract.
        let ((cert, key), pq) = match unsafe { pair_identity(identity) } {
            Ok(id) => id,
            Err(s) => return s,
        };
        let (Ok(Some(host)), Ok(Some(name))) = (
            // SAFETY: pointers are caller-supplied and null-checked on this path.
            unsafe { opt_cstr(host) },
            // SAFETY: pointers are caller-supplied and null-checked on this path.
            unsafe { opt_cstr(name) },
        ) else {
            return PunktfunkStatus::NullPointer;
        };
        if host_sha256_out.is_null() || pin_sha256.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        // SAFETY: a non-null pin is valid for 32 bytes (caller contract); copied out here.
        let read = |p: *const u8| unsafe { p.cast::<[u8; 32]>().read_unaligned() };
        let host_pin = (!pq_pin_sha256.is_null()).then(|| PqPin::Pending(read(pq_pin_sha256)));
        let pq = pq.map(|(c, k)| PqTrust {
            identity: (c.to_string(), k.to_string()),
            host_pin,
        });
        let hook = on_pending.map(|f| PendingHook(f, on_pending_ctx as usize));
        let told = hook.as_ref().map(|h| move |code| h.call(code));
        match punktfunk_core::client::NativeClient::request_access(
            host,
            port,
            (cert, key),
            pq.as_ref(),
            read(pin_sha256),
            name,
            std::time::Duration::from_millis(timeout_ms as u64),
            None,
            told.as_ref().map(|t| t as &dyn Fn(String)),
        ) {
            Ok(paired) => {
                // SAFETY: `host_sha256_out` is non-null and writable for 32 bytes; the other
                // two are null or writable, per this fn's contract.
                unsafe { put_paired(paired, host_sha256_out, pq_state_out, pq_pin_sha256_out) };
                PunktfunkStatus::Ok
            }
            Err(e) => refused(&e),
        }
    })
}

#[cfg(all(test, feature = "quic"))]
mod tests {
    use super::*;

    /// A pairing takes the P-256 pair, and the ML-DSA-87 pair whole or not at all.
    #[test]
    fn a_pairing_identity_is_whole() {
        let (c, k) = (c"cert".as_ptr(), c"key".as_ptr());
        let none = std::ptr::null();
        let id = |cert_pem, key_pem, pq_cert_pem, pq_key_pem| PunktfunkPairIdentity {
            cert_pem,
            key_pem,
            pq_cert_pem,
            pq_key_pem,
        };
        let p256 = ("cert", "key");
        // SAFETY: every string is null or a NUL-terminated literal that outlives the call.
        unsafe {
            assert_eq!(pair_identity(&id(c, k, none, none)), Ok((p256, None)));
            assert_eq!(pair_identity(&id(c, k, c, k)), Ok((p256, Some(p256))));
            let half = pair_identity(&id(c, k, c, none));
            assert_eq!(half, Err(PunktfunkStatus::InvalidArg));
            let keyless = pair_identity(&id(c, none, none, none));
            assert_eq!(keyless, Err(PunktfunkStatus::NullPointer));
            assert_eq!(
                pair_identity(none.cast()),
                Err(PunktfunkStatus::NullPointer)
            );
        }
    }

    /// `video_fit` and the preset reach the dial. A null `preset_id` takes what
    /// `punktfunk_set_session_preset` named; a named one wins over it.
    #[test]
    fn connect_opts_carry_fit_and_preset() {
        let mut o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            video_fit: PUNKTFUNK_VIDEO_FIT_CROP,
            preset_id: c"dock-1".as_ptr(),
            preset_name: c"Docked".as_ptr(),
            ..Default::default()
        };
        // SAFETY: C-string literals outlive the call; `name` null names none.
        unsafe { punktfunk_set_session_preset(c"old".as_ptr(), std::ptr::null()) };
        // SAFETY: every pointer field is null or a live C-string literal.
        let p = unsafe { connect_params(&o) }.unwrap();
        assert_eq!(p.video_fit, punktfunk_core::video_fit::VideoFit::Crop);
        assert_eq!(
            p.preset,
            punktfunk_core::quic::SessionPreset::new("dock-1", "Docked")
        );

        o.preset_id = std::ptr::null();
        // SAFETY: as above.
        let p = unsafe { connect_params(&o) }.unwrap();
        assert_eq!(
            p.preset,
            punktfunk_core::quic::SessionPreset::new("old", "")
        );
        // SAFETY: null `id` clears the fallback.
        unsafe { punktfunk_set_session_preset(std::ptr::null(), std::ptr::null()) };
    }

    /// The view reaches the dial; a zero axis is no view.
    #[test]
    fn connect_opts_carry_the_view() {
        let mut o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            view_width: 1366,
            view_height: 768,
            ..Default::default()
        };
        // SAFETY: every pointer field is null or a live C-string literal.
        let params = unsafe { connect_params(&o) }.unwrap();
        assert_eq!(params.view, Some((1366, 768)));
        o.view_height = 0;
        // SAFETY: as above.
        assert_eq!(unsafe { connect_params(&o) }.unwrap().view, None);
    }

    /// The picture's size and its monitor's reach the dial; a zero side is unknown.
    #[test]
    fn connect_opts_carry_the_display_size() {
        let mut o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            display_width_mm: 600,
            display_height_mm: 340,
            monitor_width_mm: 929,
            monitor_height_mm: 392,
            ..Default::default()
        };
        // SAFETY: every pointer field is null or a live C-string literal.
        let params = unsafe { connect_params(&o) }.unwrap();
        assert_eq!(params.display_mm, Some((600, 340)));
        assert_eq!(params.monitor_mm, Some((929, 392)));
        (o.display_height_mm, o.monitor_width_mm) = (0, 0);
        // SAFETY: as above.
        let params = unsafe { connect_params(&o) }.unwrap();
        assert_eq!((params.display_mm, params.monitor_mm), (None, None));
    }

    /// `host_screen` reaches the dial as a wish; null, empty or another spelling is none, and
    /// a caller whose `struct_size` ends before it asks for none.
    #[test]
    fn connect_opts_carry_the_screen_wish() {
        use punktfunk_core::quic::v2::hello::ScreenWish;
        let mut o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            host_screen: c"monitor:DP-1".as_ptr(),
            ..Default::default()
        };
        // SAFETY: every pointer field is null or a live C-string literal.
        let wish = unsafe { connect_params(&o) }.unwrap().screen_wish;
        assert_eq!(wish, Some(ScreenWish::Monitor("DP-1".into())));
        for none in [c"".as_ptr(), c"Second".as_ptr(), std::ptr::null()] {
            o.host_screen = none;
            // SAFETY: as above.
            assert_eq!(unsafe { connect_params(&o) }.unwrap().screen_wish, None);
        }

        o.host_screen = c"second".as_ptr();
        // SAFETY: as above, and `o` is readable for its whole size.
        let whole = unsafe { opts_prefix(&o) }.unwrap();
        // SAFETY: as above.
        let wish = unsafe { connect_params(&whole) }.unwrap().screen_wish;
        assert_eq!(wish, Some(ScreenWish::Second));
        o.struct_size = core::mem::offset_of!(PunktfunkConnectOpts, host_screen) as u32;
        // SAFETY: `o` is readable for more than the size it declares.
        let older = unsafe { opts_prefix(&o) }.unwrap();
        assert!(older.host_screen.is_null());
    }

    /// `refresh_mhz` reaches the dial as the mode's exact rate. A rate that is not
    /// `refresh_hz`'s fraction, and a caller whose `struct_size` ends before it, ask whole.
    #[test]
    fn connect_opts_carry_the_exact_rate() {
        let mut o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            refresh_mhz: 59_940,
            ..Default::default()
        };
        // SAFETY: every pointer field is null or a live C-string literal.
        let mode = |o: &PunktfunkConnectOpts| unsafe { connect_params(o) }.unwrap().mode;
        assert_eq!(mode(&o).millihz(), 59_940);
        o.refresh_mhz = 119_880;
        assert_eq!(mode(&o).millihz(), 60_000);

        o.refresh_mhz = 59_940;
        o.struct_size = core::mem::offset_of!(PunktfunkConnectOpts, refresh_mhz) as u32;
        // SAFETY: `o` is readable for more than the size it declares.
        let older = unsafe { opts_prefix(&o) }.unwrap();
        assert_eq!(mode(&older).millihz(), 60_000);
    }

    /// The headset fields reach the dial only with `vr_headset`; a caller whose `struct_size`
    /// ends before them, or that leaves the flag zero, dials plain, so its hello is unchanged.
    #[test]
    fn connect_opts_carry_the_headset() {
        let mut o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            vr_projection: [-1.2, 1.0, -1.1, 1.1, -1.0, 1.2, -1.1, 1.1],
            vr_eye_offset: [-0.032, 0.0, 0.0, 0.032, 0.0, 0.0],
            vr_refresh_mhz: [90_000, 0, 120_000, 0, 0, 0, 0, 0],
            vr_devices: PUNKTFUNK_VR_GAZE,
            ..Default::default()
        };
        // SAFETY: every pointer field is null or a live C-string literal.
        let vr = |o: &PunktfunkConnectOpts| unsafe { connect_params(o) }.map(|p| p.vr);
        assert_eq!(vr(&o), Ok(None));
        o.vr_headset = 1;
        let want = punktfunk_core::quic::v2::vr::VrHeadset {
            projection: [[-1.2, 1.0, -1.1, 1.1], [-1.0, 1.2, -1.1, 1.1]],
            eye_offset: [[-0.032, 0.0, 0.0], [0.032, 0.0, 0.0]],
            refresh_mhz: vec![90_000, 120_000],
            peak_over_sdr_white: 1.0,
            gaze: true,
            strongest_shape: [0.0; 2],
        };
        assert_eq!(vr(&o), Ok(Some(want.clone())));
        assert_eq!(
            o.vr_refresh_mhz.len(),
            punktfunk_core::quic::v2::vr::REFRESH_RATES_MAX
        );

        o.struct_size = core::mem::offset_of!(PunktfunkConnectOpts, vr_projection) as u32;
        // SAFETY: `o` is readable for more than the size it declares.
        let older = unsafe { opts_prefix(&o) }.unwrap();
        assert_eq!(vr(&older), Ok(None));

        o.vr_peak_over_sdr_white = f32::INFINITY;
        assert_eq!(vr(&o), Err(PunktfunkStatus::InvalidArg));
        o.vr_peak_over_sdr_white = 4.0;
        assert_eq!(vr(&o).unwrap().unwrap().peak_over_sdr_white, 4.0);
    }

    /// The strongest shape reaches the dial. A caller whose `struct_size` ends before it, one of
    /// ABI 107, still describes its headset and asks for flat pictures.
    #[test]
    fn connect_opts_carry_the_strongest_shape() {
        let mut o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            vr_headset: 1,
            vr_strongest_shape: [1.0, 0.8],
            ..Default::default()
        };
        let strongest = |o: &PunktfunkConnectOpts| {
            // SAFETY: every pointer field is null or a live C-string literal.
            let p = unsafe { connect_params(o) }?;
            Ok(p.vr.expect("a headset").strongest_shape)
        };
        assert_eq!(strongest(&o), Ok([1.0, 0.8]));

        o.struct_size = core::mem::offset_of!(PunktfunkConnectOpts, vr_strongest_shape) as u32;
        // SAFETY: `o` is readable for more than the size it declares.
        let older = unsafe { opts_prefix(&o) }.unwrap();
        assert_eq!(strongest(&older), Ok([0.0; 2]));

        for bad in [f32::NAN, f32::INFINITY, -0.1, 1.1] {
            for shape in [[bad, 0.5], [0.5, bad]] {
                o.vr_strongest_shape = shape;
                assert_eq!(strongest(&o), Err(PunktfunkStatus::InvalidArg));
            }
        }
    }

    /// `profile_id` reaches the dial; one longer than the wire carries is no ask.
    #[test]
    fn connect_opts_carry_the_profile() {
        let long = format!("{}\0", "9".repeat(PUNKTFUNK_PROFILE_ID_MAX + 1));
        let mut o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            profile_id: c"9a3f1c2b7e40".as_ptr(),
            ..Default::default()
        };
        // SAFETY: every pointer field is null or a live C-string literal.
        let p = unsafe { connect_params(&o) }.unwrap();
        assert_eq!(p.profile.as_deref(), Some("9a3f1c2b7e40"));
        assert!(!p.take_over);
        o.take_over = 1;
        // SAFETY: as above.
        assert!(unsafe { connect_params(&o) }.unwrap().take_over);
        o.profile_id = long.as_ptr().cast();
        // SAFETY: `long` is NUL-terminated and outlives the call.
        assert_eq!(unsafe { connect_params(&o) }.unwrap().profile, None);
        o.profile_id = std::ptr::null();
        // SAFETY: as above.
        assert_eq!(unsafe { connect_params(&o) }.unwrap().profile, None);
    }

    /// A cancel reaches the dial, fired before or after the connect starts, and outlives its
    /// handle there. A caller that names none waits the connect out.
    #[test]
    fn connect_opts_carry_the_cancel() {
        let cancel = punktfunk_connect_cancel_new();
        let mut o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            cancel,
            ..Default::default()
        };
        // SAFETY: every pointer field is null, a live C-string literal or the live cancel.
        let flag = unsafe { connect_params(&o) }.unwrap().cancel.unwrap();
        assert!(!flag.load(std::sync::atomic::Ordering::SeqCst));
        // SAFETY: the live cancel, fired and then freed once; null is a no-op for both.
        unsafe {
            punktfunk_connect_cancel(cancel);
            punktfunk_connect_cancel_free(cancel);
            punktfunk_connect_cancel(std::ptr::null());
            punktfunk_connect_cancel_free(std::ptr::null_mut());
        }
        assert!(flag.load(std::sync::atomic::Ordering::SeqCst));
        o.cancel = std::ptr::null();
        // SAFETY: as above, with no cancel.
        assert!(unsafe { connect_params(&o) }.unwrap().cancel.is_none());
    }

    /// `on_pending` reaches the dial, and calling it hands the caller its context back and the
    /// code to show.
    #[test]
    fn connect_opts_carry_the_pending_callback() {
        unsafe extern "C" fn mark(
            ctx: *mut std::os::raw::c_void,
            code: *const std::os::raw::c_char,
        ) {
            // SAFETY: the test registers a live `AtomicU32` as the context, and the caller
            // hands a NUL-terminated string.
            let (n, code) = unsafe {
                let n = &*ctx.cast::<std::sync::atomic::AtomicU32>();
                (n, std::ffi::CStr::from_ptr(code))
            };
            assert_eq!(code, c"4F2A 91C3 07BE D512");
            n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        let calls = std::sync::atomic::AtomicU32::new(0);
        let o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            on_pending: Some(mark),
            on_pending_ctx: std::ptr::addr_of!(calls).cast_mut().cast(),
            ..Default::default()
        };
        // SAFETY: every pointer field is null, a C-string literal, or `calls`, live here.
        let p = unsafe { connect_params(&o) }.unwrap();
        (p.on_pending.expect("the callback is carried"))("4F2A 91C3 07BE D512".into());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let none = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            ..Default::default()
        };
        // SAFETY: as above.
        assert!(unsafe { connect_params(&none) }
            .unwrap()
            .on_pending
            .is_none());
    }

    /// The screens ask and the promise reach the dial; a count past the cap reads the cap.
    #[test]
    fn connect_opts_carry_the_screens() {
        let asked = [
            PunktfunkScreen {
                width: 1920,
                height: 1080,
                refresh_hz: 60,
                primary: 1,
                ..Default::default()
            },
            PunktfunkScreen {
                index: 1,
                width: 2560,
                height: 1440,
                refresh_hz: 144,
                x: 1920,
                ..Default::default()
            },
        ];
        let o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            screens: asked.as_ptr(),
            screen_count: 2,
            shows_screens: 1,
            ..Default::default()
        };
        // SAFETY: every pointer field is null, a live C-string literal or `asked`.
        let p = unsafe { connect_params(&o) }.unwrap();
        assert!(p.shows_screens);
        assert_eq!(p.screens.len(), 2);
        assert!(p.screens[0].primary);
        assert_eq!((p.screens[1].index, p.screens[1].x), (1, 1920));
        assert_eq!(p.screens[1].mode.refresh_hz, 144);
        assert!(p.screens.iter().all(|s| s.view.is_none()), "no views");
        // Each view rides with the screen at its place; a zero axis is none.
        let views = [
            PunktfunkScreenView {
                width: 0,
                height: 1080,
            },
            PunktfunkScreenView {
                width: 1280,
                height: 720,
            },
        ];
        let viewed = PunktfunkConnectOpts {
            screen_views: views.as_ptr(),
            ..o
        };
        // SAFETY: as above, and `views` is readable for `screen_count` records.
        let p = unsafe { connect_params(&viewed) }.unwrap();
        assert_eq!(
            (p.screens[0].view, p.screens[1].view),
            (None, Some((1280, 720)))
        );
        // Each area rides with the screen at its place; a zero side names none.
        let areas = [
            PunktfunkScreenArea::default(),
            PunktfunkScreenArea {
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
                width_mm: 597,
                height_mm: 0,
            },
        ];
        let placed = PunktfunkConnectOpts {
            screen_areas: areas.as_ptr(),
            ..o
        };
        // SAFETY: as above, and `areas` is readable for `screen_count` records.
        let p = unsafe { connect_params(&placed) }.unwrap();
        assert_eq!(p.screens[0].area, None);
        assert_eq!(
            p.screens[1].area.map(|a| (a.x, a.width)),
            Some((1920, 1920))
        );
        assert_eq!(p.screens[1].panel_mm, None, "a zero millimetre");
        // A caller whose `struct_size` ends before `screen_areas` names none.
        let older = PunktfunkConnectOpts {
            struct_size: core::mem::offset_of!(PunktfunkConnectOpts, screen_areas) as u32,
            ..placed
        };
        // SAFETY: `older` is readable for more than the size it declares; its pointers as above.
        let p = unsafe { connect_params(&opts_prefix(&older).unwrap()) }.unwrap();
        assert!(p.screens.iter().all(|s| s.area.is_none()));
        let one = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            ..Default::default()
        };
        // SAFETY: as above.
        let p = unsafe { connect_params(&one) }.unwrap();
        assert!(!p.shows_screens && p.screens.is_empty());
    }

    /// The quality reaches the dial as asked; the row's rate and warning come from core.
    #[test]
    fn connect_opts_carry_the_pyrowave_quality() {
        let o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            pyrowave_bpp_x100: 120,
            ..Default::default()
        };
        // SAFETY: every pointer field is null or a live C-string literal.
        let p = unsafe { connect_params(&o) }.unwrap();
        assert_eq!(p.pyrowave_bpp_x100, 120);
        assert_eq!(
            punktfunk_pyrowave_kbps(1920, 1080, 60, false, 8, 0),
            199_065
        );
        let mut line = [0 as std::os::raw::c_char; 160];
        let wifi = punktfunk_core::transport::IFACE_KIND_WIFI;
        // SAFETY: `line` is writable for its length.
        let st = unsafe {
            punktfunk_pyrowave_link_warning(100_000, wifi, 0, line.as_mut_ptr(), line.len())
        };
        assert_eq!(st, PunktfunkStatus::Ok);
        // SAFETY: the call above wrote a NUL-terminated string into `line`.
        let said = unsafe { std::ffi::CStr::from_ptr(line.as_ptr()) };
        assert!(said.to_str().unwrap().ends_with("on Wi-Fi."));
        let (mut kind, mut mbps) = (u8::MAX, u32::MAX);
        // SAFETY: both outs are locals; a null `host_ip` asks for the default route.
        unsafe { punktfunk_local_link_facts(std::ptr::null(), &mut kind, &mut mbps) };
        assert_ne!(kind, u8::MAX, "the kind is written either way");
    }

    /// An unlock and the prompt promise reach the dial; one outside the wire's bounds, or a null
    /// buffer with a length, fails the connect before any dial.
    #[test]
    fn connect_opts_carry_the_unlock() {
        let secret = *b"open sesame";
        let mut u = PunktfunkProfileUnlock {
            kind: PUNKTFUNK_UNLOCK_PASSWORD,
            stay_signed_in: 1,
            enroll_alg: PUNKTFUNK_ENROLL_NONE,
            reserved: [0; 5],
            secret: secret.as_ptr(),
            secret_len: secret.len(),
            enroll_key: std::ptr::null(),
            enroll_key_len: 0,
        };
        let mut o = PunktfunkConnectOpts {
            host: c"127.0.0.1".as_ptr(),
            unlock: &u,
            prompts_unlock: 1,
            ..Default::default()
        };
        // SAFETY: every pointer field is null, a C-string literal, or a live local.
        let unpinned = unsafe { connect_params(&o) }.err();
        assert_eq!(unpinned, Some(PunktfunkStatus::InvalidArg), "no pin");
        let pin = [7u8; 32];
        o.pin_sha256 = pin.as_ptr();
        // SAFETY: as above.
        let p = unsafe { connect_params(&o) }.unwrap();
        let got = p.unlock.expect("the unlock is carried");
        assert!(p.prompts_unlock && got.stay_signed_in);
        assert_eq!(*got.secret, secret);
        for (kind, len) in [(9, secret.len()), (PUNKTFUNK_UNLOCK_PASSWORD, 0)] {
            (u.kind, u.secret_len) = (kind, len);
            o.unlock = &u;
            // SAFETY: as above.
            let refused = unsafe { connect_params(&o) }.err();
            assert_eq!(refused, Some(PunktfunkStatus::InvalidArg));
        }
        u = PunktfunkProfileUnlock {
            secret: std::ptr::null(),
            secret_len: 4,
            kind: PUNKTFUNK_UNLOCK_KEY_PROOF,
            ..u
        };
        o.unlock = &u;
        // SAFETY: as above; the null buffer is refused before any read.
        let refused = unsafe { connect_params(&o) }.err();
        assert_eq!(refused, Some(PunktfunkStatus::NullPointer));
    }

    /// The C builder writes core's message and refuses a seat id that is not lowercase hex.
    #[test]
    fn the_unlock_message_is_cores() {
        let (challenge, dev, boxed) = ([1u8; 32], [0xaa; 32], [0xbb; 32]);
        let mut out = [0u8; PUNKTFUNK_UNLOCK_MESSAGE_LEN];
        let seat = c"0123456789abcdef0123456789abcdef";
        // SAFETY: each input is a live 32-byte local or a C-string literal; `out` fits the message.
        let st = unsafe {
            punktfunk_profile_unlock_message(
                challenge.as_ptr(),
                seat.as_ptr(),
                dev.as_ptr(),
                boxed.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(st, PunktfunkStatus::Ok);
        let want = punktfunk_core::quic::v2::msg::unlock_signed_message(
            &challenge,
            seat.to_str().unwrap(),
            &dev,
            &boxed,
        );
        assert_eq!(out, want.unwrap());
        // SAFETY: as above.
        let st = unsafe {
            punktfunk_profile_unlock_message(
                challenge.as_ptr(),
                c"0123456789ABCDEF0123456789abcdef".as_ptr(),
                dev.as_ptr(),
                boxed.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(st, PunktfunkStatus::InvalidArg);
        // SAFETY: a null fingerprint is refused before any read.
        let st = unsafe {
            punktfunk_profile_unlock_message(
                challenge.as_ptr(),
                seat.as_ptr(),
                std::ptr::null(),
                boxed.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(st, PunktfunkStatus::NullPointer);
    }

    /// The locked profile's builder writes core's message and refuses an id core refuses.
    #[test]
    fn the_locked_profile_message_is_cores() {
        let (challenge, dev, boxed) = ([1u8; 32], [0xaa; 32], [0xbb; 32]);
        let mut out = [0u8; PUNKTFUNK_LOCKED_PROFILE_UNLOCK_MESSAGE_LEN];
        let mut write = |id: &std::ffi::CStr| {
            // SAFETY: each input is a live 32-byte local or a C string; `out` fits the message.
            let st = unsafe {
                punktfunk_locked_profile_unlock_message(
                    challenge.as_ptr(),
                    id.as_ptr(),
                    dev.as_ptr(),
                    boxed.as_ptr(),
                    out.as_mut_ptr(),
                )
            };
            (st, out)
        };
        let want = punktfunk_core::quic::v2::msg::profile_unlock_signed_message(
            &challenge,
            "9a3f1c2b7e40",
            &dev,
            &boxed,
        );
        assert_eq!(write(c"9a3f1c2b7e40"), (PunktfunkStatus::Ok, want.unwrap()));
        assert_eq!(write(c"kid desk").0, PunktfunkStatus::InvalidArg);
    }

    /// An invite reaches the dial with the host's ML-DSA-87 pin, no P-256 one and no address.
    /// Half of one, or one without that pin, is refused, and an older caller's prefix joins nothing.
    #[test]
    fn connect_opts_carry_the_invite() {
        let (pq_pin, rejoin) = ([8u8; 32], [9u8; 16]);
        let whole = || PunktfunkConnectOpts {
            pq_cert_pem: c"cert".as_ptr(),
            pq_key_pem: c"key".as_ptr(),
            pq_pin_sha256: pq_pin.as_ptr(),
            invite_server: c"invite.example:9770".as_ptr(),
            invite_code: c"0123456789abcdefghjkmnpqrstvwxyz".as_ptr(),
            invite_rejoin: rejoin.as_ptr(),
            ..Default::default()
        };
        // SAFETY: every pointer field is null, a C-string literal or a live local.
        let read = |o: &PunktfunkConnectOpts| unsafe { connect_params(o) };
        let p = read(&whole()).unwrap();
        let invite = p.invite.expect("the invite is carried");
        assert_eq!((p.host.as_str(), p.pin), ("", None));
        assert_eq!(invite.server, "invite.example:9770");
        assert_eq!(invite.rejoin, Some(rejoin));
        let held = p.pq.unwrap().host_pin.unwrap();
        assert_eq!(held.fingerprint(), pq_pin);

        let refused = |change: fn(&mut PunktfunkConnectOpts)| {
            let mut bad = whole();
            change(&mut bad);
            assert_eq!(read(&bad).err(), Some(PunktfunkStatus::InvalidArg));
        };
        refused(|o| o.invite_code = std::ptr::null());
        refused(|o| o.invite_code = c"0123456789abcdefghjkmnpqrstvwxyu".as_ptr());
        refused(|o| o.invite_server = c"".as_ptr());
        refused(|o| o.pq_pin_sha256 = std::ptr::null());

        let old = PunktfunkConnectOpts {
            struct_size: std::mem::offset_of!(PunktfunkConnectOpts, invite_server) as u32,
            host: c"127.0.0.1".as_ptr(),
            ..whole()
        };
        // SAFETY: `old` is readable for the prefix it declares.
        let old = unsafe { opts_prefix(&old) }.unwrap();
        assert!(read(&old).unwrap().invite.is_none());
    }

    /// Size-prefix guard: null/undersized is a status, not a read.
    #[test]
    fn connect_opts_guards_size_prefix() {
        let mut status = 0i32;
        // SAFETY: null `opts` is the documented reported-not-UB case.
        let c =
            unsafe { punktfunk_connect_opts(std::ptr::null(), std::ptr::null_mut(), &mut status) };
        assert!(c.is_null());
        assert_eq!(status, PunktfunkStatus::NullPointer as i32);

        // SAFETY: an all-zero struct is a valid value (null pointers, zero scalars).
        let mut o: PunktfunkConnectOpts = unsafe { std::mem::zeroed() };
        o.struct_size = 4; // smaller than CONNECT_OPTS_MIN_SIZE
                           // SAFETY: `o` outlives the call; out-params are null or a live local.
        let c = unsafe { punktfunk_connect_opts(&o, std::ptr::null_mut(), &mut status) };
        assert!(c.is_null());
        assert_eq!(status, PunktfunkStatus::InvalidArg as i32);

        o.struct_size = std::mem::size_of::<PunktfunkConnectOpts>() as u32;
        // SAFETY: as above; the null `host` field is the documented InvalidArg path.
        let c = unsafe { punktfunk_connect_opts(&o, std::ptr::null_mut(), &mut status) };
        assert!(c.is_null());
        assert_eq!(status, PunktfunkStatus::InvalidArg as i32);
    }

    #[test]
    fn identity_rejects_undersized_buffers_without_writing() {
        let mut cert: [std::os::raw::c_char; 2] = [0x5a; 2];
        let mut key: [std::os::raw::c_char; 2] = [0x5a; 2];

        // SAFETY: each array is writable for the one-byte capacity reported to the core.
        let status =
            unsafe { punktfunk_generate_identity(cert.as_mut_ptr(), 1, key.as_mut_ptr(), 1) };

        assert_eq!(status, PunktfunkStatus::InvalidArg);
        assert_eq!(cert, [0x5a; 2]);
        assert_eq!(key, [0x5a; 2]);
    }

    /// An ML-DSA-87 identity fits the 16384-byte buffers its doc names. The connect options
    /// take it whole with or without the host's pin, and refuse half of one or a pin alone.
    #[test]
    fn an_ml_dsa_identity_fits_and_parses_whole() {
        use punktfunk_core::client::PqPin;
        let mut cert = vec![0 as std::os::raw::c_char; 16384];
        let mut key = vec![0 as std::os::raw::c_char; 16384];
        // SAFETY: each buffer is writable for the capacity reported to the core.
        let status = unsafe {
            punktfunk_generate_identity_mldsa87(cert.as_mut_ptr(), 16384, key.as_mut_ptr(), 16384)
        };
        assert_eq!(status, PunktfunkStatus::Ok);
        let pin = [7u8; 32];
        type Pem = *const std::os::raw::c_char;
        let with =
            |cert: Pem, key: Pem, pin_sha256: *const u8, pq_pin_confirmed| PunktfunkConnectOpts {
                pq_cert_pem: cert,
                pq_key_pem: key,
                pq_pin_sha256: pin_sha256,
                pq_pin_confirmed,
                ..Default::default()
            };
        let (c, k, none, no_pin) = (
            cert.as_ptr(),
            key.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        );
        // SAFETY: every pointer is null, a NUL-terminated buffer above, or `pin`'s 32 bytes.
        let read = |o: PunktfunkConnectOpts| unsafe { pq_trust_of(&o) };
        let held = |o| read(o).unwrap().and_then(|t| t.host_pin);
        assert!(read(with(none, none, no_pin, 0)).unwrap().is_none());
        assert!(read(with(c, k, no_pin, 0))
            .unwrap()
            .is_some_and(|t| t.host_pin.is_none()));
        assert_eq!(held(with(c, k, pin.as_ptr(), 0)), Some(PqPin::Pending(pin)));
        assert_eq!(
            held(with(c, k, pin.as_ptr(), 1)),
            Some(PqPin::Confirmed(pin))
        );
        assert!(read(with(c, none, no_pin, 0)).is_err(), "half an identity");
        assert!(
            read(with(none, none, pin.as_ptr(), 0)).is_err(),
            "a pin with no identity"
        );
    }

    /// Truncation lands on a character boundary; `s[..HELLO_NAME_MAX]` would panic mid-scalar.
    #[test]
    fn device_name_truncates_on_a_character_boundary() {
        let max = punktfunk_core::quic::HELLO_NAME_MAX;
        assert_eq!(clamp_device_name("Enrico's iPad"), "Enrico's iPad");

        // Straddling: 2-byte characters over an odd-length prefix, so the cap lands mid-scalar.
        let straddle = format!("{}{}", "x".repeat(max - 1), "ü".repeat(4));
        let cut = clamp_device_name(&straddle);
        assert!(cut.len() <= max, "{} bytes exceeds the cap", cut.len());
        assert_eq!(
            cut,
            "x".repeat(max - 1),
            "must drop the whole ü, not half of it"
        );

        // Three-byte characters: the cap keeps `max / 3` whole ones.
        assert_eq!(clamp_device_name(&"あ".repeat(max)), "あ".repeat(max / 3));
    }
}
