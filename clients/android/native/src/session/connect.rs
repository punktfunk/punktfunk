//! Connect lifecycle + the trust surface: identity mint, connect (TOFU / pinned), close,
//! host-fingerprint read, and the SPAKE2 PIN pairing ceremony.

use jni::errors::LogErrorAndDefault;
use jni::objects::{JByteArray, JObject, JString};
use jni::sys::{jboolean, jint, jlong};
use jni::EnvUnowned;
use punktfunk_core::client::{ConnectParams, NativeClient, Redial};
use punktfunk_core::config::{CompositorPref, GamepadPref, Mode};
use punktfunk_core::quic::v2::hello::ScreenWish;
use punktfunk_core::quic::v2::msg::{self, ProfileUnlock, Zeroizing};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{hex, jni_guard, lock_recover, parse_hex32, HandleTable, SessionHandle, SESSIONS};

/// Machine token of the most recent `nativeConnect`/`nativePair` failure, taken (and cleared)
/// by `nativeTakeLastError` so Kotlin can render a cause-specific message. The app runs one
/// attempt at a time, so one slot suffices; a stale token is harmless (it is taken immediately
/// after the failed call).
static LAST_ERROR: Mutex<String> = Mutex::new(String::new());
/// What the host said with that failure's refusal, beside its token, as [`refusal_json`]
/// writes it; empty when it said nothing.
static LAST_REFUSAL: Mutex<String> = Mutex::new(String::new());
/// The newest `nativeConnect` or `nativeRequestAccess` in flight, until it returns or
/// [`cancel_waiting`] ends it.
static WAITING: Mutex<Option<Waiting>> = Mutex::new(None);

/// A call that may wait for the host's operator.
struct Waiting {
    /// Ends the call once set.
    cancel: Arc<AtomicBool>,
    /// The device code to show, empty until the host asks its operator.
    code: String,
}

/// The stable token and what the host said for a failed pair or connect, matched by Kotlin
/// (`ConnectErrors.kt`). A typed host rejection gives its `RejectReason::as_str()` token
/// ("not-armed", "denied", "approval-timeout", …) and what the host said; transport causes give
/// "crypto", "timeout" or "io", an invite's ending its `InviteError::as_str()` token
/// ("invite-gone", …), anything else "error", each with nothing said.
fn error_token(
    e: &punktfunk_core::error::PunktfunkError,
) -> (&str, Option<&punktfunk_core::quic::Refused>) {
    use punktfunk_core::error::PunktfunkError as E;
    match e {
        E::Rejected(r, said) => (r.as_str(), Some(said)),
        E::Invite(why) => (why.as_str(), None),
        E::Crypto => ("crypto", None),
        E::Timeout => ("timeout", None),
        E::Io(_) => ("io", None),
        _ => ("error", None),
    }
}

/// Keep `e`'s token and words for `nativeTakeLastError` and `nativeTakeLastRefusal`.
fn note_error(e: &punktfunk_core::error::PunktfunkError) {
    let (token, said) = error_token(e);
    *lock_recover(&LAST_ERROR) = token.to_string();
    *lock_recover(&LAST_REFUSAL) = said.map(refusal_json).unwrap_or_default();
}

/// What a host said with a refusal as Kotlin reads it, in `nativeLaunchRefusal`'s shape:
/// `{"id", "message", "params": {name: value}}`, the id empty from a host that names none.
/// `""` when it said nothing.
fn refusal_json(said: &punktfunk_core::quic::Refused) -> String {
    if said.reason.is_empty() && said.reason_id.is_empty() {
        return String::new();
    }
    let params: serde_json::Map<String, serde_json::Value> = said
        .reason_params
        .iter()
        .map(|(name, value)| (name.clone(), value.clone().into()))
        .collect();
    serde_json::json!({ "id": said.reason_id, "message": said.reason, "params": params })
        .to_string()
}

/// `NativeBridge.nativeTakeLastRefusal(): String` — what the host said with the most recent
/// refusal ([`refusal_json`]), cleared on read (`""` when it said nothing). Read beside
/// `nativeTakeLastError`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeTakeLastRefusal<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
) -> JString<'local> {
    let said = std::mem::take(&mut *lock_recover(&LAST_REFUSAL));
    env.with_env(|env| env.new_string(said))
        .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativePendingCode(): String` — the device code to show ([`pending_code`]). The
/// call in flight then waits for the operator's verdict.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePendingCode<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
) -> JString<'local> {
    let code = pending_code();
    env.with_env(|env| env.new_string(code))
        .resolve::<LogErrorAndDefault>()
}

/// The device code of the call in [`WAITING`]: empty with none, and until its host asks.
fn pending_code() -> String {
    let waiting = lock_recover(&WAITING);
    waiting.as_ref().map(|w| w.code.clone()).unwrap_or_default()
}

/// Ends the call in [`WAITING`] and forgets its code, though the call takes a moment to return.
/// `false` with none to end.
fn cancel_waiting() -> bool {
    let ended = lock_recover(&WAITING).take();
    if let Some(call) = &ended {
        call.cancel.store(true, Ordering::SeqCst);
    }
    ended.is_some()
}

/// Runs `call` as the one in [`WAITING`], handing it the flag that ends it and the hook that sets
/// its code. A call that outlives its cancel changes nothing of a newer one's.
fn while_waiting<T>(
    call: impl FnOnce(Arc<AtomicBool>, Arc<dyn Fn(String) + Send + Sync>) -> T,
) -> T {
    let mine = Arc::new(AtomicBool::new(false));
    *lock_recover(&WAITING) = Some(Waiting {
        cancel: mine.clone(),
        code: String::new(),
    });
    let own = mine.clone();
    let told = Arc::new(move |code| {
        let mut waiting = lock_recover(&WAITING);
        if let Some(w) = waiting.as_mut().filter(|w| Arc::ptr_eq(&w.cancel, &own)) {
            w.code = code;
        }
    });
    let out = call(mine.clone(), told);
    lock_recover(&WAITING).take_if(|w| Arc::ptr_eq(&w.cancel, &mine));
    out
}

/// `NativeBridge.nativeCancelDial(): Boolean` — end the `nativeConnect` or `nativeRequestAccess`
/// in flight, which then fails with the token "timeout". `false` with none to end.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeCancelDial(
    _env: EnvUnowned,
    _this: JObject,
) -> jboolean {
    cancel_waiting()
}

/// `NativeBridge.nativeTakeLastError(): String` — the machine token of the most recent failed
/// `nativeConnect`/`nativePair`, cleared on read (`""` when none). Call right after a `0`
/// handle / `""` fingerprint.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeTakeLastError<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
) -> JString<'local> {
    let token = std::mem::take(&mut *lock_recover(&LAST_ERROR));
    env.with_env(|env| env.new_string(token))
        .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeGenerateIdentity(): String` — mint a fresh persistent self-signed identity.
/// Returns `"<certPem>\n-----PUNKTFUNK-KEY-----\n<keyPem>"`, or `""` on failure (logged). Kotlin
/// persists it (Keystore-wrapped) and only calls this again when the store is genuinely empty.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeGenerateIdentity<'local>(
    env: EnvUnowned<'local>,
    _this: JObject<'local>,
) -> JString<'local> {
    minted(env, punktfunk_core::quic::endpoint::generate_identity())
}

/// `NativeBridge.nativeGenerateIdentityMldsa87(): String` — mint this device's ML-DSA-87 identity,
/// in [`Java_io_unom_punktfunk_kit_NativeBridge_nativeGenerateIdentity`]'s form. Kotlin keeps it
/// beside the P-256 one and hands both to `nativeConnect`; pairing stays on the P-256 one.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeGenerateIdentityMldsa87<
    'local,
>(
    env: EnvUnowned<'local>,
    _this: JObject<'local>,
) -> JString<'local> {
    minted(
        env,
        punktfunk_core::quic::endpoint::generate_identity_mldsa87(),
    )
}

/// A minted identity as `"<certPem>\n-----PUNKTFUNK-KEY-----\n<keyPem>"`, or `""` (logged).
fn minted<'local, E: std::fmt::Display>(
    mut env: EnvUnowned<'local>,
    identity: Result<(String, String), E>,
) -> JString<'local> {
    let out = match identity {
        Ok((cert, key)) => format!("{cert}\n-----PUNKTFUNK-KEY-----\n{key}"),
        Err(e) => {
            log::error!("identity not minted: {e}");
            String::new()
        }
    };
    env.with_env(|env| env.new_string(out))
        .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeSetLowLatencyMode(enabled)` — apply the user's "Low-latency mode
/// (experimental)" toggle to the process-wide transport defaults, today just DSCP/QoS marking on
/// the media sockets. Must be called BEFORE `nativeConnect` (the tag is applied at socket
/// creation); Kotlin's one connect choke point (`HostConnect.connectToHost`) does. The rest of the
/// toggle rides explicit per-session parameters (`nativeStartVideo` / `nativeStartAudio`).
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeSetLowLatencyMode(
    _env: EnvUnowned,
    _this: JObject,
    enabled: jboolean,
) {
    jni_guard((), || {
        punktfunk_core::transport::set_dscp_default(enabled);
    })
}

/// `debug.punktfunk.force_parts` = 1: arm slice-progressive parts delivery even when the
/// Kotlin `FEATURE_PartialFrame` probe said no, for a decoder that may accept
/// `BUFFER_FLAG_PARTIAL_FRAME` without declaring the feature. Android-only; everywhere else the
/// probe verdict stands.
fn force_parts_sysprop() -> bool {
    crate::sys::sysprop(c"debug.punktfunk.force_parts").as_deref() == Some("1")
}

/// The rates this session may ask for when the one the user chose will not open, best first.
///
/// **Down the requested rate's own FAMILY, then the 48 kHz floor.** The two families
/// ([`punktfunk_core::audio::pcm::rate_is_supported`]) are 44.1 / 88.2 / 176.4 kHz and 48 / 96 kHz,
/// and within a family the lower rates are the same material at half the samples — a 176.4 kHz
/// interface that will not open is overwhelmingly likely to be an 88.2 or 44.1 kHz one, and asking
/// there next is asking for the rate the endpoint most plausibly runs at.
///
/// **48 kHz terminates every ladder, including the 44.1 family's**, and that crossing is deliberate
/// rather than an oversight. It is the rate every Android output grants, it is the rate this
/// protocol has always run, and the alternative to a 48 kHz *lossless* session is a 48 kHz *Opus*
/// one — the same rate with a lossy stage added. Nothing is resampled by this decision: the host
/// captures at the rate it answers with, or declines (§8.2/§8.3), so a 44.1 kHz-locked endpoint
/// answers a 48 kHz request with Opus rather than with a quiet upsample.
///
/// The requested rate is the first rung, so an openable rate is asked for unchanged and a default
/// session's ladder is one rung long.
fn rate_fallback_ladder(rate_hz: u32) -> &'static [u32] {
    const HZ48: u32 = punktfunk_core::audio::SAMPLE_RATE_HZ;
    match rate_hz {
        176_400 => &[176_400, 88_200, 44_100, HZ48],
        88_200 => &[88_200, 44_100, HZ48],
        44_100 => &[44_100, HZ48],
        96_000 => &[96_000, HZ48],
        // 48 kHz itself, and — via the `rate_is_supported` guard in the caller — nothing else.
        _ => &[HZ48],
    }
}

/// Resolve the audio format this `Hello` ASKS for from Kotlin's setting, after proving this device
/// can open it (`design/hi-res-audio.md` §7: a client that cannot open an output at the format it
/// requests must not set `CLIENT_CAP_AUDIO_HIRES`). It has to happen before the handshake: AAudio
/// grants an explicitly requested rate or fails the open, and the host does not renegotiate the
/// plane mid-session (§6), so the fallback is made in the request.
///
/// A rate the device cannot open steps down [`rate_fallback_ladder`] and keeps the depth, so the
/// session stays lossless. Every rung above the 48 kHz floor is probed with
/// [`crate::audio::output_rate_is_openable`] until one holds; the floor is never probed, so an
/// ordinary session opens no stream here.
///
/// "Not asking" is `(0, 0)`, not `(48 000, 16)`. Core's `advertised_client_caps` sets
/// `CLIENT_CAP_AUDIO_HIRES` when either field is non-zero, so `(48 000, 16)` for the Standard
/// (Opus) setting would request the lossless `0xD3` plane. A rate or depth core cannot carry
/// resolves to `(0, 0)`. That pair also keeps the `Hello` byte-identical to a legacy one: the
/// wire encodes an explicit 48 000/16 the same as absent, so the difference is the capability bit.
fn resolve_requested_audio_format(rate_hz: u32, bits: u8, channels: u8) -> (u32, u8) {
    const HZ48: u32 = punktfunk_core::audio::SAMPLE_RATE_HZ;
    /// "This session did not ask for the lossless plane" — see the fn docs for why this is a
    /// pair of zeroes and not the legacy 48 000/16.
    const UNSPECIFIED: (u32, u8) = (0, 0);
    // A format core would not carry — including Kotlin's `0`/`0` for the Opus setting — asks for
    // nothing, rather than being an error: the request is a preference, and an unrecognized one
    // must not block a connect. The rate set comes from core rather than being re-expressed here,
    // so the host's gate and every client's request validation cannot drift apart.
    if !punktfunk_core::audio::pcm::depth_is_supported(bits)
        || !punktfunk_core::audio::pcm::rate_is_supported(rate_hz)
    {
        return UNSPECIFIED;
    }
    let granted = rate_fallback_ladder(rate_hz)
        .iter()
        .copied()
        // `HZ48` short-circuits the probe rather than being trusted after one: it is the ladder's
        // floor, so a probe there could only turn a working session into no lossless session at
        // all — and it is the rate a failed probe would have fallen back TO.
        .find(|&hz| hz == HZ48 || audio_rate_is_openable(hz, channels))
        // Unreachable while every ladder ends at `HZ48`; the belt is here so a future rung added
        // above the floor cannot silently produce an unrequestable format.
        .unwrap_or(HZ48);
    if granted != rate_hz {
        log::warn!(
            "audio: this device can't play {rate_hz} Hz without resampling, so the session asks for {granted} Hz / {bits}-bit instead — the wire is only ever offered a format this client has proved it can play"
        );
    }
    (granted, bits)
}

#[cfg(target_os = "android")]
fn audio_rate_is_openable(rate_hz: u32, channels: u8) -> bool {
    crate::audio::output_rate_is_openable(rate_hz, channels)
}

/// Off-device (the host `cargo build --workspace` leg, where there is no AAudio at all): nothing
/// can be proved, so nothing is claimed. The caller falls back to the legacy rate, which is the
/// safe answer for a build that never runs on a phone anyway.
#[cfg(not(target_os = "android"))]
fn audio_rate_is_openable(_rate_hz: u32, _channels: u8) -> bool {
    false
}

/// The `Hello`'s video capability bits, from what the panel can present and what the decoders
/// tolerate.
///
/// `hdr` is panel truth: Kotlin checks `Display.getHdrCapabilities()`, because asking for PQ on
/// an SDR screen gets a stream the panel mis-tone-maps. It implies 10 bits, so it carries both.
///
/// `ten_bit_sdr` is the separate ask, and not an HDR question: Main10 at BT.709 costs a little
/// bandwidth and buys gradients that do not band, on any panel. The decode path needs nothing for
/// it — the HDR metadata and the Surface dataspace are gated on the stream's own colour, so an
/// SDR Main10 stream skips both.
///
/// `multi_slice` is decoder truth: Kotlin probes every decoder this device would use because
/// Amlogic can wedge on multi-slice AUs. Only then may the host send more than one slice.
///
/// Android ARMv7 always asks for ChaCha because software AES limits these TV-class devices. Other
/// ABIs keep AES; their hardware acceleration makes the tradeoff target-specific.
fn video_caps(hdr: bool, ten_bit_sdr: bool, multi_slice: bool) -> u8 {
    use punktfunk_core::quic::{
        VIDEO_CAP_10BIT, VIDEO_CAP_CHACHA20, VIDEO_CAP_HDR, VIDEO_CAP_MULTI_SLICE,
    };
    let mut caps = if cfg!(all(target_os = "android", target_arch = "arm")) {
        VIDEO_CAP_CHACHA20
    } else {
        0
    };
    if hdr {
        caps |= VIDEO_CAP_10BIT | VIDEO_CAP_HDR;
    }
    if ten_bit_sdr {
        caps |= VIDEO_CAP_10BIT;
    }
    if multi_slice {
        caps |= VIDEO_CAP_MULTI_SLICE;
    }
    caps
}

/// The `Hello`'s `CLIENT_CAP_*` bits for the session-level asks.
///
/// `pad_audio_ok` is the session negotiation, separate from the per-pad arrival bits: without it
/// the host never emits the pad-audio plane. It follows the setting, so a user with pad audio
/// off does not make the host provision endpoints.
///
/// `keep_host_audio` has the host tap its default playback device rather than park the desktop
/// mix on a silent endpoint. It is a request with no host echo; an older host ignores it.
///
/// `client_cursor` is Desktop mouse mode with a mouse: Kotlin's `HostCursor` wears the host's
/// pointer and says when the host composites it instead.
fn client_caps(pad_audio_ok: bool, keep_host_audio: bool, client_cursor: bool) -> u8 {
    use punktfunk_core::quic::{
        CLIENT_CAP_CURSOR, CLIENT_CAP_KEEP_HOST_AUDIO, CLIENT_CAP_PAD_AUDIO,
    };
    let mut caps = 0;
    if pad_audio_ok {
        caps |= CLIENT_CAP_PAD_AUDIO;
    }
    if keep_host_audio {
        caps |= CLIENT_CAP_KEEP_HOST_AUDIO;
    }
    if client_cursor {
        caps |= CLIENT_CAP_CURSOR;
    }
    caps
}

/// The `CODEC_*` bits the `Hello` advertises: Kotlin's mask cut to the known codecs, and
/// H.264|HEVC when none is left, so a bogus mask cannot advertise nothing and kill the
/// handshake. PyroWave is the one bit naming no MediaCodec; it decodes as Vulkan compute.
fn advertised_codecs(bits: u8) -> u8 {
    use punktfunk_core::quic::{CODEC_AV1, CODEC_H264, CODEC_HEVC, CODEC_PYROWAVE};
    let known = bits & (CODEC_H264 | CODEC_HEVC | CODEC_AV1 | CODEC_PYROWAVE);
    if known == 0 {
        CODEC_H264 | CODEC_HEVC
    } else {
        known
    }
}

/// `s` unless it is empty: an empty launch id or profile asks for nothing, as `null` does.
fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.is_empty())
}

/// The label the host files this device under: trimmed, and none when blank.
fn device_label(name: Option<String>) -> Option<String> {
    non_empty(name.map(|s| s.trim().to_string()))
}

/// The ML-DSA-87 half of a request: `Some(None)` with no identity. `None` for a pin with no
/// identity to dial it on, or one that is not 64 hex.
fn pq_trust_of(
    (cert, key): (String, String),
    pin_hex: &str,
    confirmed: bool,
) -> Option<Option<punktfunk_core::client::PqTrust>> {
    use punktfunk_core::client::{PqPin, PqTrust};
    let held = match pin_hex {
        "" => None,
        hex => Some(parse_hex32(hex)?),
    };
    let host_pin = held.map(|p| match confirmed {
        true => PqPin::Confirmed(p),
        false => PqPin::Pending(p),
    });
    match identity_of(cert, key) {
        Some(identity) => Some(Some(PqTrust { identity, host_pin })),
        None => host_pin.is_none().then_some(None),
    }
}

/// The persistent identity as `(cert, key)` PEMs; anonymous unless both are present.
fn identity_of(cert: String, key: String) -> Option<(String, String)> {
    if cert.is_empty() || key.is_empty() {
        None
    } else {
        Some((cert, key))
    }
}

#[cfg(test)]
mod caps_tests {
    use super::video_caps;
    use punktfunk_core::quic::{
        VIDEO_CAP_10BIT, VIDEO_CAP_CHACHA20, VIDEO_CAP_HDR, VIDEO_CAP_MULTI_SLICE,
    };

    fn automatic_caps() -> u8 {
        video_caps(false, false, false)
    }

    /// HDR carries 10-bit with it, 10-bit-SDR asks for the depth alone, and neither reaches for
    /// the other's bit. The whole point of the split: an SDR panel can still get Main10.
    #[test]
    fn ten_bit_is_asked_for_with_or_without_hdr() {
        let automatic = automatic_caps();
        assert_eq!(
            video_caps(true, false, false),
            automatic | VIDEO_CAP_10BIT | VIDEO_CAP_HDR
        );
        assert_eq!(video_caps(false, true, false), automatic | VIDEO_CAP_10BIT);
        // HDR already implies the depth, so asking for both is the same request as HDR.
        assert_eq!(
            video_caps(true, true, false),
            automatic | VIDEO_CAP_10BIT | VIDEO_CAP_HDR
        );
        // …and 10-bit alone never implies PQ, which would be the mis-tone-mapped stream.
        assert_eq!(video_caps(false, true, false) & VIDEO_CAP_HDR, 0);
    }

    /// Multi-slice is decoder truth and rides alongside, never gated by the colour asks.
    #[test]
    fn multi_slice_is_independent_of_the_colour_bits() {
        let automatic = automatic_caps();
        assert_eq!(
            video_caps(false, false, true),
            automatic | VIDEO_CAP_MULTI_SLICE
        );
        assert_eq!(
            video_caps(true, false, true),
            automatic | VIDEO_CAP_10BIT | VIDEO_CAP_HDR | VIDEO_CAP_MULTI_SLICE
        );
    }

    #[cfg(all(target_os = "android", target_arch = "arm"))]
    #[test]
    fn armv7_android_automatically_requests_chacha() {
        assert_eq!(automatic_caps() & VIDEO_CAP_CHACHA20, VIDEO_CAP_CHACHA20);
    }

    #[cfg(not(all(target_os = "android", target_arch = "arm")))]
    #[test]
    fn other_targets_keep_aes() {
        assert_eq!(automatic_caps() & VIDEO_CAP_CHACHA20, 0);
    }
}

/// What Kotlin hands `nativeConnect`, as `ConnectRequest.toJson()` writes it (kit/ConnectRequest.kt
/// carries the per-field contract). Every field is a request the host may answer differently;
/// `connector.*` after the handshake is what actually happened.
#[derive(serde::Deserialize)]
struct ConnectRequest {
    host: String,
    port: u16,
    width: u32,
    height: u32,
    refresh_hz: u32,
    /// The display's exact rate in millihertz, `59940` beside `refresh_hz` 60. `0`, or a rate
    /// that is not `refresh_hz`'s fraction, asks for the whole rate.
    #[serde(default)]
    refresh_mhz: u32,
    /// Both non-empty ⇒ presented as the persistent identity, else anonymous.
    #[serde(default)]
    cert_pem: String,
    #[serde(default)]
    key_pem: String,
    /// The P-256 fingerprint the host goes by, 64 hex: the saved one, or for a host with no
    /// saved record its advert's `fp`. Empty ⇒ TOFU, which with an ML-DSA-87 identity reports
    /// the ML-DSA-87 fingerprint: no advert's `fp` and no probe answers to that one.
    #[serde(default)]
    pin_hex: String,
    /// This device's ML-DSA-87 identity, both or neither. With it the connect shows the host
    /// this certificate alone and asks for the host's ML-DSA-87 one.
    #[serde(default)]
    pq_cert_pem: String,
    #[serde(default)]
    pq_key_pem: String,
    /// The host's ML-DSA-87 pin, 64 hex: the saved one (`nativePqPin`), or for a host with no
    /// saved record its advert's `pq`. Empty: a host that moved to ML-DSA-87 is `pair-again`.
    #[serde(default)]
    pq_pin_hex: String,
    /// A connect ran on `pq_pin_hex` before. Both kinds are dialed alike, and `nativePqPin`
    /// reports one that was not confirmed as confirmed.
    #[serde(default)]
    pq_pin_confirmed: bool,
    /// 0 = host default.
    #[serde(default)]
    bitrate_kbps: u32,
    /// PyroWave quality in hundredths of a bit per pixel; 0 = the host's own.
    #[serde(default)]
    pyrowave_bpp_x100: u16,
    /// `CompositorPref` / `GamepadPref` wire bytes (unknown ⇒ Auto).
    #[serde(default)]
    compositor_pref: u8,
    #[serde(default)]
    gamepad_pref: u8,
    #[serde(default)]
    hdr_enabled: bool,
    #[serde(default)]
    ten_bit_sdr: bool,
    #[serde(default)]
    multi_slice_ok: bool,
    #[serde(default)]
    frame_parts_ok: bool,
    /// Requested surround layout (2/6/8; anything else ⇒ stereo).
    #[serde(default)]
    audio_channels: u8,
    /// The audio FORMAT asked for. `0`/`0` is "did not ask" (the Opus plane); any pair core can
    /// carry asks for the lossless `0xD3` plane, `48000`/`16` INCLUDED — that is the cheapest
    /// lossless rung, not a spelling of "default". [`resolve_requested_audio_format`] downgrades
    /// it here, before the `Hello`, if this device cannot open the rate.
    #[serde(default)]
    audio_rate_hz: u32,
    #[serde(default)]
    audio_bits: u8,
    /// `CODEC_*` bits this device decodes; 0 falls back to H.264|HEVC.
    #[serde(default)]
    video_codecs: u8,
    /// Soft codec preference wire byte (0 = Auto).
    #[serde(default)]
    preferred_codec: u8,
    /// `2` dials a network check's probes-only session (`EXT_DELIVERY_PROBE_ONLY`). `4` dials a
    /// pad session (`EXT_DELIVERY_PAD_ONLY`): controllers only.
    #[serde(default)]
    delivery_flags: u8,
    /// Handshake budget: short for a normal connect, long (≥ the host's approval-park window) for
    /// the no-PIN "request access" path so a slow operator approval lands on this connection.
    timeout_ms: u64,
    /// A store-qualified library id to boot straight into a game; rides the Hello as `launch`.
    #[serde(default)]
    launch: Option<String>,
    /// The host's approval-list / trust-store label for this device; rides the Hello as `name`.
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    pad_audio_ok: bool,
    #[serde(default)]
    keep_host_audio: bool,
    /// Ask for the host's cursor out of band (`CLIENT_CAP_CURSOR`): Desktop mouse mode.
    #[serde(default)]
    client_cursor: bool,
    /// The `video_fit` setting (`"fit"`/`"crop"`/`"stretch"`); absent reads as fit.
    #[serde(default)]
    video_fit: String,
    /// Build plus the shell that dialled; rides `Start`'s extension block as the host's log label.
    #[serde(default)]
    dialer: String,
    /// The settings preset this session streams with; `None` for the plain settings.
    #[serde(default)]
    preset_id: Option<String>,
    /// That preset's name.
    #[serde(default)]
    preset_name: Option<String>,
    /// The host profile to play as; rides the Hello as `profile`.
    #[serde(default)]
    profile: Option<String>,
    /// This display shows full-range video as studio (Kotlin's Qualcomm decoder probe): the
    /// `FEATURE_STUDIO_RANGE` ask.
    #[serde(default)]
    studio_range: bool,
    /// The size the picture is shown at when the mode is larger ([`ConnectParams::view`]);
    /// `0`×`0` names none.
    #[serde(default)]
    view_width: u32,
    #[serde(default)]
    view_height: u32,
    /// A preset's screen wish ([`ScreenWish::parse`]'s spelling); empty or unreadable asks for
    /// none.
    #[serde(default)]
    host_screen: String,
    /// The size the picture has on the glass, in millimetres
    /// ([`ConnectParams::display_mm`]); `0` on either side is unknown.
    #[serde(default)]
    display_width_mm: u16,
    #[serde(default)]
    display_height_mm: u16,
    /// The size of the whole monitor the picture is on, in millimetres
    /// ([`ConnectParams::monitor_mm`]); `0` on either side is unknown.
    #[serde(default)]
    monitor_width_mm: u16,
    #[serde(default)]
    monitor_height_mm: u16,
    /// The invite server of an invite link, `host[:port]`: join the host through it and read
    /// `host`, `port` and `pin_hex` for nothing. Needs `invite_code`, `pq_pin_hex` (the link's
    /// `pq=`), which `nativeHostFingerprint` then reports as the host's fingerprint, and the
    /// ML-DSA-87 identity. Empty dials `host`.
    #[serde(default)]
    invite_server: String,
    /// The invite's code as its link writes it, 32 characters: it holds the secret. Never logged.
    #[serde(default)]
    invite_code: String,
    /// The token `nativeJoined` gave at the last connect to this host, 32 hex, or empty.
    #[serde(default)]
    invite_rejoin_hex: String,
}

/// The invite a request joins its host through: `Some(None)` without a server. `None` for half
/// an invite, a code no link holds, or a rejoin token that is not 32 hex.
fn invite_of(
    server: &str,
    code: &str,
    rejoin_hex: &str,
) -> Option<Option<punktfunk_core::client::Invite>> {
    if server.is_empty() {
        return code.is_empty().then_some(None);
    }
    let whole = rejoin_hex.len() == 32 && rejoin_hex.bytes().all(|b| b.is_ascii_hexdigit());
    let rejoin = match rejoin_hex {
        "" => None,
        _ if !whole => return None,
        hex => Some(u128::from_str_radix(hex, 16).ok()?.to_be_bytes()),
    };
    punktfunk_core::client::Invite::from_link(server, code, rejoin).map(Some)
}

/// A `w`×`h` view, or `None` when either side is not positive.
fn view_of(w: i64, h: i64) -> Option<(u32, u32)> {
    Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?)).filter(|&(w, h)| w > 0 && h > 0)
}

/// The request Kotlin's JSON names; `None` (logged) when it doesn't parse.
fn request_of(env: &jni::Env, request: &JString) -> jni::errors::Result<Option<ConnectRequest>> {
    let text = request.try_to_string(env)?;
    Ok(match serde_json::from_str::<ConnectRequest>(&text) {
        Ok(r) => Some(r),
        Err(e) => {
            log::error!("nativeConnect: bad request JSON from Kotlin: {e}");
            None
        }
    })
}

/// `NativeBridge.nativeConnect(requestJson, takeOver): Long` — see [`ConnectRequest`]. `takeOver`
/// is [`ConnectParams::take_over`], for this one dial. Returns an opaque handle, or 0 on failure
/// (`nativeTakeLastError` carries the cause).
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConnect<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    request: JString<'local>,
    take_over: jboolean,
) -> jlong {
    // The one `Env` scope jni 0.22 grants a native method reads the JSON; everything below is
    // pure Rust over the owned request.
    let req: Option<ConnectRequest> = env
        .with_env(|env| request_of(env, &request))
        .resolve::<LogErrorAndDefault>();
    let Some(req) = req else {
        return 0;
    };
    jni_guard(0, || connect(req, take_over, false, None))
}

/// `NativeBridge.nativeConnectWithUnlock(requestJson, takeOver, promptsUnlock, kind, secret,
/// staySignedIn, enrollAlg, enrollKey): Long` — `nativeConnect` for a profile on a person's own account.
/// `promptsUnlock`: this app asks for the profile's password and dials again with it after the
/// `profile-locked` refusal. `secret` null sends no unlock; else `kind` 1 is the password as
/// typed (UTF-8) and 2 a key proof, and `enrollKey` is null or the key to enrol. The secret is
/// copied into a buffer that wipes; Kotlin wipes its own array once this returns. An unlock
/// outside the wire's bounds, or one whose request has no `pin_hex`, fails with the token
/// "error" before anything is dialed.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConnectWithUnlock<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    request: JString<'local>,
    take_over: jboolean,
    prompts_unlock: jboolean,
    kind: jint,
    secret: JByteArray<'local>,
    stay_signed_in: jboolean,
    enroll_alg: jint,
    enroll_key: JByteArray<'local>,
) -> jlong {
    type Read = Option<(
        ConnectRequest,
        Option<punktfunk_core::error::Result<ProfileUnlock>>,
    )>;
    let read: Read = env
        .with_env(|env| -> jni::errors::Result<Read> {
            let Some(req) = request_of(env, &request)? else {
                return Ok(None);
            };
            if secret.is_null() {
                return Ok(Some((req, None)));
            }
            // An unlock goes only to a pinned host; refused before its secret is read.
            if parse_hex32(&req.pin_hex).is_none() {
                let unpinned = punktfunk_core::error::PunktfunkError::InvalidArg(
                    "a profile unlock needs a pinned host",
                );
                return Ok(Some((req, Some(Err(unpinned)))));
            }
            let secret = Zeroizing::new(env.convert_byte_array(&secret)?);
            let key = match enroll_key.is_null() {
                true => Vec::new(),
                false => env.convert_byte_array(&enroll_key)?,
            };
            let byte = |v: jint| u8::try_from(v).unwrap_or(u8::MAX);
            let unlock =
                ProfileUnlock::new(byte(kind), secret, stay_signed_in, byte(enroll_alg), key);
            Ok(Some((req, Some(unlock))))
        })
        .resolve::<LogErrorAndDefault>();
    let Some((req, unlock)) = read else {
        return 0;
    };
    let unlock = match unlock.transpose() {
        Ok(u) => u,
        Err(e) => {
            log::error!("nativeConnectWithUnlock: {e}");
            note_error(&e);
            return 0;
        }
    };
    jni_guard(0, || connect(req, take_over, prompts_unlock, unlock))
}

/// `NativeBridge.nativeProfileUnlockMessage(challenge, seatId, deviceFp, boxFp): ByteArray?` —
/// the [`msg::UNLOCK_SIGNED_LEN`] bytes a profile's unlock key signs, with SHA-256 as the digest
/// ([`punktfunk_core::quic::v2::msg::unlock_signed_message`]). `seatId` is the seat's 32
/// lowercase hex characters; the three arrays are 32 bytes each. Null for anything else.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeProfileUnlockMessage<
    'local,
>(
    env: EnvUnowned<'local>,
    _this: JObject<'local>,
    challenge: JByteArray<'local>,
    seat_id: JString<'local>,
    device_fp: JByteArray<'local>,
    box_fp: JByteArray<'local>,
) -> JByteArray<'local> {
    unlock_message(env, challenge, seat_id, device_fp, box_fp, false)
}

/// `NativeBridge.nativeLockedProfileUnlockMessage(challenge, profileId, deviceFp, boxFp):
/// ByteArray?` — the [`msg::PROFILE_UNLOCK_SIGNED_LEN`] bytes a locked profile's unlock key signs,
/// with SHA-256 as the digest
/// ([`msg::profile_unlock_signed_message`]). `profileId` is 1 to 64 of `[A-Za-z0-9_-]`; the three
/// arrays are 32 bytes each. Null for anything else.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeLockedProfileUnlockMessage<
    'local,
>(
    env: EnvUnowned<'local>,
    _this: JObject<'local>,
    challenge: JByteArray<'local>,
    profile_id: JString<'local>,
    device_fp: JByteArray<'local>,
    box_fp: JByteArray<'local>,
) -> JByteArray<'local> {
    unlock_message(env, challenge, profile_id, device_fp, box_fp, true)
}

/// The message a key signs for seat `id`, or for locked profile `id` when `profile`, as a Java
/// array. Null for an array that is not 32 bytes, or an id the message refuses.
fn unlock_message<'local>(
    mut env: EnvUnowned<'local>,
    challenge: JByteArray<'local>,
    id: JString<'local>,
    device_fp: JByteArray<'local>,
    box_fp: JByteArray<'local>,
    profile: bool,
) -> JByteArray<'local> {
    env.with_env(|env| -> jni::errors::Result<JByteArray<'local>> {
        let id = id.try_to_string(env)?;
        let fp = |a: &JByteArray| -> jni::errors::Result<Option<[u8; 32]>> {
            Ok(env.convert_byte_array(a)?.try_into().ok())
        };
        let (c, d, b) = (fp(&challenge)?, fp(&device_fp)?, fp(&box_fp)?);
        let (Some(c), Some(d), Some(b)) = (c, d, b) else {
            return Ok(JByteArray::default());
        };
        let built = match profile {
            false => msg::unlock_signed_message(&c, &id, &d, &b).map(|m| m.to_vec()),
            true => msg::profile_unlock_signed_message(&c, &id, &d, &b).map(|m| m.to_vec()),
        };
        match built {
            Ok(m) => env.byte_array_from_slice(&m),
            Err(_) => Ok(JByteArray::default()),
        }
    })
    .resolve::<LogErrorAndDefault>()
}

/// The connect proper, off the JNI seam. `prompts_unlock` and `unlock` are
/// [`ConnectParams`]'s.
fn connect(
    req: ConnectRequest,
    take_over: bool,
    prompts_unlock: bool,
    unlock: Option<ProfileUnlock>,
) -> jlong {
    let ConnectRequest {
        host,
        port,
        width,
        height,
        refresh_hz,
        refresh_mhz,
        cert_pem: cert,
        key_pem: key,
        pin_hex,
        pq_cert_pem,
        pq_key_pem,
        pq_pin_hex,
        pq_pin_confirmed,
        bitrate_kbps,
        pyrowave_bpp_x100,
        compositor_pref,
        gamepad_pref,
        hdr_enabled,
        ten_bit_sdr,
        multi_slice_ok,
        frame_parts_ok,
        audio_channels,
        audio_rate_hz,
        audio_bits,
        video_codecs,
        preferred_codec,
        delivery_flags,
        timeout_ms,
        launch,
        device_name,
        pad_audio_ok,
        keep_host_audio,
        client_cursor,
        video_fit,
        dialer,
        preset_id,
        preset_name,
        profile,
        studio_range,
        view_width,
        view_height,
        host_screen,
        display_width_mm,
        display_height_mm,
        monitor_width_mm,
        monitor_height_mm,
        invite_server,
        invite_code,
        invite_rejoin_hex,
    } = req;
    // Which shell asked, for the host's `handshake complete` line. Set before the dial: core reads
    // it once the host says it parses the block.
    punktfunk_core::client::set_client_label(&dialer);
    let preset = preset_id.as_deref().and_then(|id| {
        punktfunk_core::quic::SessionPreset::new(id, preset_name.as_deref().unwrap_or(""))
    });
    let launch = non_empty(launch);
    let profile = non_empty(profile);
    let device_name = device_label(device_name);
    let identity = identity_of(cert, key);
    let Some(pq) = pq_trust_of((pq_cert_pem, pq_key_pem), &pq_pin_hex, pq_pin_confirmed) else {
        log::error!("nativeConnect: an ML-DSA-87 pin with no identity, or not 64 hex");
        // The saved pin can't be dialed, and a new pairing replaces it: say so, not "unreachable".
        note_error(&punktfunk_core::error::PunktfunkError::Crypto);
        return 0;
    };
    let Some(invite) = invite_of(&invite_server, &invite_code, &invite_rejoin_hex) else {
        log::error!("nativeConnect: an incomplete invite");
        note_error(&punktfunk_core::error::PunktfunkError::InvalidArg("invite"));
        return 0;
    };
    // Slice-progressive parts, by decoder truth (Kotlin's FEATURE_PartialFrame probe), or forced
    // on by `debug.punktfunk.force_parts` for a decoder that may take BUFFER_FLAG_PARTIAL_FRAME
    // input without declaring the feature.
    let force_parts = force_parts_sysprop();
    let frame_parts = frame_parts_ok || force_parts;
    // The connect-time capability readout (`adb logcat -s pf.caps`): slice-progressive delivery
    // needs multi_slice and partial_frame (or the sysprop), and this line says which it has.
    log::info!(
        target: "pf.caps",
        "decoder caps: multi_slice={} partial_frame={}{} hdr={} ten_bit_sdr={} studio_range={} \
         codec_bits={:#x}",
        multi_slice_ok,
        frame_parts_ok,
        if force_parts { " (FORCED by sysprop)" } else { "" },
        hdr_enabled,
        ten_bit_sdr,
        studio_range,
        video_codecs,
    );
    let pin: Option<[u8; 32]> = if pin_hex.is_empty() {
        None
    } else {
        match parse_hex32(&pin_hex) {
            Some(fp) => Some(fp),
            None => {
                log::error!("nativeConnect: bad pin hex (len {})", pin_hex.len());
                return 0;
            }
        }
    };
    let mode = Mode {
        width,
        height,
        refresh_hz,
        refresh_mhz: 0,
    }
    .stating(refresh_mhz);
    // Requested surround layout (2 = stereo / 6 = 5.1 / 8 = 7.1); anything else is stereo. The
    // host clamps it and echoes the resolved count in `connector.audio_channels`, which drives the
    // decoder + AAudio layout (read through `client.audio_format()` in `AudioPlayback::start`).
    let audio_channels = punktfunk_core::audio::normalize_channels(audio_channels);
    // The audio format, downgraded to something this device has PROVED it can open before the
    // `Hello` carries it — see `resolve_requested_audio_format` for why it cannot wait until
    // playback.
    let (audio_rate_hz, audio_bits) =
        resolve_requested_audio_format(audio_rate_hz, audio_bits, audio_channels);
    let mut params = ConnectParams {
        probe_only: delivery_flags & punktfunk_core::quic::EXT_DELIVERY_PROBE_ONLY != 0,
        pad_only: delivery_flags & punktfunk_core::quic::EXT_DELIVERY_PAD_ONLY != 0,
        compositor: CompositorPref::from_u8(compositor_pref),
        gamepad: GamepadPref::from_u8(gamepad_pref),
        bitrate_kbps, // 0 = host default
        pyrowave_bpp_x100,
        // The audio supervisor reopens its device on a packet in a new format.
        reopens_audio: true,
        // Kotlin reads the offer again when `nativeCapsSeq` moves (`StreamUi.followCaps`).
        follows_caps: true,
        video_caps: video_caps(hdr_enabled, ten_bit_sdr, multi_slice_ok),
        audio_channels,
        // The audio format this session ASKS for (resolved above). A non-zero pair makes core set
        // `CLIENT_CAP_AUDIO_HIRES`, so it must never name a format this device cannot open. The
        // host may still decline: the device opens from `connector.audio_codec`,
        // `audio_sample_rate_hz` and `audio_bits`, never from these.
        audio_rate_hz,
        audio_bits,
        // Legacy coupling: libopus here decodes either, and nothing on Android needs the other.
        audio_layout: punktfunk_core::audio::AudioLayout::Legacy,
        video_fit: punktfunk_core::video_fit::VideoFit::from_name(&video_fit),
        // Codecs this device decodes (`VideoDecoders.decodableCodecBits`). The host echoes its
        // pick in `connector.codec`.
        video_codecs: advertised_codecs(video_codecs),
        preferred_codec: punktfunk_core::quic::CodecPreference::from_byte(preferred_codec),
        // Android forwards no display volume (the panel tone-maps PQ itself via the Surface
        // dataspace + static metadata); the host keeps its virtual-display EDID defaults.
        display_hdr: None,
        client_caps: client_caps(pad_audio_ok, keep_host_audio, client_cursor),
        // Slice-progressive delivery, by decoder truth (Kotlin probes FEATURE_PartialFrame on
        // every decoder this device would use; `debug.punktfunk.force_parts` overrides for the
        // on-glass experiment): AU prefixes then arrive as `Frame::part` pieces and the decode
        // loop feeds them with BUFFER_FLAG_PARTIAL_FRAME.
        frame_parts,
        // The decode loop rebuilds its codec on a frame in a new format (`RunEnd::Reformat`).
        rebuilds_decoder: true,
        launch, // a store-qualified library id to boot into a game, or None for the desktop
        name: device_name, // Kotlin's `deviceName()` — the host's approval-list / trust-store label
        pin,    // Some → Crypto on host-fp mismatch
        identity, // owned (cert, key) PEM, or None (anonymous)
        pq,
        invite,
        preset,
        profile,
        take_over,
        // An older Qualcomm display HAL (sm8150's `SelectCscType`) shows full-range BT.709 as
        // studio, so ask for studio SDR. The decode path takes the range from the Welcome either
        // way.
        studio_range,
        view: view_of(view_width.into(), view_height.into()),
        screen_wish: ScreenWish::parse(&host_screen),
        display_mm: (display_width_mm > 0 && display_height_mm > 0)
            .then_some((display_width_mm, display_height_mm)),
        monitor_mm: (monitor_width_mm > 0 && monitor_height_mm > 0)
            .then_some((monitor_width_mm, monitor_height_mm)),
        prompts_unlock,
        unlock,
        ..ConnectParams::new(&host, port, mode, Duration::from_millis(timeout_ms))
    };
    // Kotlin ends a dial the player cancels, and one at a silent address once the host answers at
    // another. No other dial starts before it ends.
    let dialed = while_waiting(|cancel, told| {
        params.cancel = Some(cancel);
        params.on_pending = Some(told);
        NativeClient::connect(params)
    });
    match dialed {
        Ok(client) => {
            let client = Arc::new(client);
            // A forwardable cursor starts composited by the host until the mouse takes it
            // (Kotlin's HostCursor), so no session starts without a pointer.
            if client.host_caps() & punktfunk_core::quic::HOST_CAP_CURSOR != 0 {
                let _ = client.set_cursor_render(false);
            }
            let handle = SessionHandle {
                stats: Arc::new(crate::stats::VideoStats::new(client.hud_shared())),
                client,
                video: Default::default(),
                video_started: std::sync::atomic::AtomicBool::new(false),
                drain: Default::default(),
                #[cfg(target_os = "android")]
                audio: Default::default(),
                #[cfg(target_os = "android")]
                mic: Default::default(),
                #[cfg(target_os = "android")]
                pad_audio: Default::default(),
                // The app seeds the mute the player last left (`nativeSetMicMuted`) before the capture opens.
                mic_muted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                access_seq: std::sync::atomic::AtomicU32::new(0),
                // Reported by Kotlin at `surfaceCreated` and on every resize after it.
                surface_size: Arc::new(std::sync::atomic::AtomicU64::new(0)),
                // The full frame until Kotlin places the picture.
                src_crop: Arc::new(std::sync::atomic::AtomicU64::new(0)),
                decoded_size: Arc::new(std::sync::atomic::AtomicU64::new(0)),
                layers: Arc::new(super::PictureLayers::new()),
            };
            SESSIONS.insert(handle)
        }
        Err(e) => {
            log::error!("nativeConnect to {host}:{port} failed: {e}");
            note_error(&e);
            0
        }
    }
}

/// `NativeBridge.nativeClose(handle)` — remove one session key and begin teardown.
///
/// Pad audio is joined here, since it borrows a USB fd Kotlin may close once this returns. Other
/// JNI calls keep their `Arc` until they return; the final drop joins the remaining workers and
/// closes the connector. Zero, stale, duplicate, and concurrent closes are no-ops.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeClose(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) {
    jni_guard((), || {
        // Joined while the key still resolves: a `nativeStopPadAudio` racing this close then
        // waits on the same join instead of finding no session and returning at once.
        #[cfg(target_os = "android")]
        if let Some(session) = SESSIONS.get(handle) {
            session.stop_pad_audio();
        }
        drop(SESSIONS.remove(handle));
    })
}

/// Mark an explicit user disconnect so the host skips reconnect linger.
///
/// Missing keys are ignored. The table lookup retains the session through this call even when
/// `nativeClose` removes the key concurrently.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeDisconnectQuit(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) {
    jni_guard((), || {
        if let Some(session) = SESSIONS.get(handle) {
            session.client.disconnect_quit();
        }
    })
}

/// Request an in-stream resolution switch without reconnecting, shown at the `view_width` ×
/// `view_height` view (`request_mode_view`). A side of `0` names none, which clears a view the
/// host keeps; a negative side keeps it (`request_mode`), for a rate pick that does not know it.
///
/// Returns `false` for a missing session, nonpositive geometry, or a closed request channel.
/// A concurrent close cannot invalidate the table-retained session during this enqueue.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeRequestMode(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    width: jint,
    height: jint,
    refresh_hz: jint,
    refresh_mhz: jint,
    view_width: jint,
    view_height: jint,
) -> jboolean {
    jni_guard(false, || {
        if width <= 0 || height <= 0 || refresh_hz <= 0 {
            return false;
        }
        let Some(session) = SESSIONS.get(handle) else {
            return false;
        };
        let mode = Mode {
            width: width as u32,
            height: height as u32,
            refresh_hz: refresh_hz as u32,
            refresh_mhz: 0,
        }
        .stating(refresh_mhz.max(0) as u32);
        if view_width < 0 || view_height < 0 {
            return session.client.request_mode(mode).is_ok();
        }
        let view = view_of(view_width.into(), view_height.into());
        session.client.request_mode_view(mode, view).is_ok()
    })
}

/// Return the connected host certificate's SHA-256 as 64 lowercase hex characters.
/// Missing or concurrently closed session keys return an empty string.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeHostFingerprint<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> JString<'local> {
    let out = SESSIONS
        .get(handle)
        .map(|session| hex(&session.client.host_fingerprint))
        .unwrap_or_default();
    env.with_env(|env| env.new_string(out))
        .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativePqPin(handle): ByteArray?` — the host's ML-DSA-87 pin this connect
/// learned: 33 bytes, `1` (pending: the next connect dials it) or `2` (confirmed: this connect
/// ran on it), then the pin. Save it beside the host. Null: nothing learned, keep what is saved.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePqPin<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> JByteArray<'local> {
    use punktfunk_core::client::PqPin;
    let learned = SESSIONS.get(handle).and_then(|s| s.client.pq_pin);
    let out = learned.map(|pin| match pin {
        PqPin::Pending(fp) => (1u8, fp),
        PqPin::Confirmed(fp) => (2u8, fp),
    });
    env.with_env(|env| match out {
        Some((state, fp)) => env.byte_array_from_slice(&[&[state][..], &fp[..]].concat()),
        None => Ok(JByteArray::default()),
    })
    .resolve::<LogErrorAndDefault>()
}

/// What a join left to save beside the host, as Kotlin reads it: `{"rejoin": "<32 hex>",
/// "host_name"}`.
fn joined_json(joined: &punktfunk_core::client::Joined) -> String {
    let rejoin = format!("{:032x}", u128::from_be_bytes(joined.rejoin));
    serde_json::json!({ "rejoin": rejoin, "host_name": joined.host_name }).to_string()
}

/// `NativeBridge.nativeJoined(handle): String` — [`joined_json`] of a connect through an
/// invite: the next connect's `invite_rejoin_hex`, and the host's own name, which may be empty.
/// The token lets its holder in, so store it as the invite's code is stored. `""` for a connect
/// without an invite.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeJoined<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> JString<'local> {
    let session = SESSIONS.get(handle);
    let joined = session.and_then(|s| s.client.joined.as_ref().map(joined_json));
    env.with_env(|env| env.new_string(joined.unwrap_or_default()))
        .resolve::<LogErrorAndDefault>()
}

/// Report whether the keyed session started on a screen another device opened and sized.
/// Missing or concurrently closed keys, and a host that does not say, return `false`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeSharesScreen(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jboolean {
    use punktfunk_core::quic::v2::hello::ScreenEcho;
    jni_guard(false, || {
        SESSIONS
            .get(handle)
            .is_some_and(|session| session.client.screen() == Some(&ScreenEcho::Shared))
    })
}

/// Return the reason byte of the host's role echo: `0` as asked, `1` not allowed, `2` monitors
/// held, `3` unavailable, `4` no monitors. A missing key and a host that sends no echo read `0`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeScreenRoleReason(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jint {
    jni_guard(0, || {
        (SESSIONS.get(handle))
            .and_then(|session| session.client.role())
            .map_or(0, |echo| echo.reason.to_u8().into())
    })
}

/// Report whether the keyed QUIC session has ended.
///
/// The stream watchdog polls this to leave a frozen final frame after disconnect. Missing or
/// concurrently closed keys return `false`; a successful lookup is one atomic client read.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeSessionEnded(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jboolean {
    jni_guard(false, || {
        SESSIONS
            .get(handle)
            .is_some_and(|session| session.client.is_session_ended())
    })
}

/// `NativeBridge.nativeEndClass(handle)` — the session's `PunktfunkEndClass` byte
/// (`SessionEndClass.fromNative`): its end reason and typed close, read together by the core.
/// `0` (unknown) before it ends, and for a missing or concurrently closed key.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeEndClass(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jint {
    jni_guard(0, || {
        SESSIONS
            .get(handle)
            .map_or(0, |session| session.client.end_class() as jint)
    })
}

/// `NativeBridge.nativeEndReject(handle)` — the token of the session's typed close
/// (`RejectReason::as_str`, matched by `ConnectErrors.kt`); `""` for none or a missing key.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeEndReject<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> JString<'local> {
    let token = jni_guard(None, || {
        SESSIONS.get(handle).and_then(|s| s.client.end_reject())
    })
    .map_or("", |r| r.as_str());
    env.with_env(|env| env.new_string(token))
        .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeEndRejectMessage(handle)` — what the host said with that close
/// ([`refusal_json`]), already stripped and capped by the core; `""` when it said nothing.
/// Render the token's own message then.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeEndRejectMessage<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> JString<'local> {
    let said = jni_guard(String::new(), || {
        SESSIONS
            .get(handle)
            .and_then(|s| s.client.end_reject_words().map(refusal_json))
            .unwrap_or_default()
    });
    env.with_env(|env| env.new_string(said))
        .resolve::<LogErrorAndDefault>()
}

/// The redial budgets Kotlin holds (`RedialBudget`), one per chain of redials.
static REDIALS: HandleTable<Mutex<Redial>> = HandleTable::new(0x5000_0000_0000_0001);

/// `NativeBridge.nativeRedialNew()` — the key of a new redial budget. Free it with
/// `nativeRedialFree`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeRedialNew(
    _env: EnvUnowned,
    _this: JObject,
) -> jlong {
    jni_guard(0, || REDIALS.insert(Mutex::new(Redial::default())))
}

/// `NativeBridge.nativeRedialFree(key)` — drop the budget. A stale key is a no-op.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeRedialFree(
    _env: EnvUnowned,
    _this: JObject,
    key: jlong,
) {
    jni_guard((), || {
        REDIALS.remove(key);
    })
}

/// `NativeBridge.nativeRedialNextMs(key)` — milliseconds before dialing again after a lost link
/// or a redial that did not connect; `-1` once the budget is spent, and for a stale key.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeRedialNextMs(
    _env: EnvUnowned,
    _this: JObject,
    key: jlong,
) -> jlong {
    jni_guard(-1, || {
        REDIALS
            .get(key)
            .and_then(|r| lock_recover(&r).next(Instant::now()))
            .map_or(-1, |d| d.as_millis() as jlong)
    })
}

/// `NativeBridge.nativeRedialStreamed(key)` — a redial connected and its stream is up. A minute
/// of streaming fills the budget again.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeRedialStreamed(
    _env: EnvUnowned,
    _this: JObject,
    key: jlong,
) {
    jni_guard((), || {
        if let Some(r) = REDIALS.get(key) {
            lock_recover(&r).streamed(Instant::now());
        }
    })
}

/// `sinceFirstMs` as the core reads it: negative is no refusal yet.
fn since_first(since_first_ms: jlong) -> Option<Duration> {
    u64::try_from(since_first_ms)
        .ok()
        .map(Duration::from_millis)
}

/// `NativeBridge.nativeWakeRedialDelayMs(autoWake, token, sinceFirstMs)` — milliseconds before
/// dialing again a host that refused a connect with `token` (`nativeTakeLastError`),
/// `sinceFirstMs` after its first such refusal (`-1`: the first); `-1` means show the refusal.
/// The rule every client shares (`punktfunk_core::reject::wake_redial_delay`).
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeWakeRedialDelayMs<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    auto_wake: jboolean,
    token: JString<'local>,
    since_first_ms: jlong,
) -> jlong {
    let token = env
        .with_env(|env| token.try_to_string(env))
        .resolve::<LogErrorAndDefault>();
    jni_guard(-1, || {
        let refused = punktfunk_core::reject::RejectReason::from_token(&token);
        punktfunk_core::reject::wake_redial_delay(
            auto_wake,
            refused,
            false,
            since_first(since_first_ms),
        )
        .map_or(-1, |d| d.as_millis() as jlong)
    })
}

/// `NativeBridge.nativeSessionWakeRedialDelayMs(handle, autoWake, sinceFirstMs)` — the same for
/// a session that ended: its typed close counts only before any frame. `-1` for a missing key.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeSessionWakeRedialDelayMs(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    auto_wake: jboolean,
    since_first_ms: jlong,
) -> jlong {
    jni_guard(-1, || {
        SESSIONS
            .get(handle)
            .and_then(|s| {
                s.client
                    .wake_redial_delay(auto_wake, since_first(since_first_ms))
            })
            .map_or(-1, |d| d.as_millis() as jlong)
    })
}

/// What a pairing gave, as the JNI pairing calls return it: the host's fingerprint, 64 hex.
/// With the host's ML-DSA-87 pin, a space, `1` (pending) or `2` (confirmed) as `nativePqPin`
/// says it, a space and the pin, 64 hex.
fn paired_answer(paired: punktfunk_core::client::PairedHost) -> String {
    use punktfunk_core::client::PqPin;
    match paired.pq {
        None => hex(&paired.host),
        Some(PqPin::Pending(pin)) => format!("{} 1 {}", hex(&paired.host), hex(&pin)),
        Some(PqPin::Confirmed(pin)) => format!("{} 2 {}", hex(&paired.host), hex(&pin)),
    }
}

/// `NativeBridge.nativePair(host, port, certPem, keyPem, pqCertPem, pqKeyPem, pin, name): String`
/// — run the SPAKE2 PIN ceremony on the ML-DSA-87 identity, or on the P-256 one when either of
/// its PEMs is empty. Returns [`paired_answer`]: the host's verified fingerprint to persist and
/// pin, and its ML-DSA-87 pin. `""` on any failure (wrong PIN, MITM, host reject, unreachable),
/// with the cause in `nativeTakeLastError`. Blocking: Kotlin calls it off the UI thread.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePair<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    host: JString<'local>,
    port: jint,
    cert_pem: JString<'local>,
    key_pem: JString<'local>,
    pq_cert_pem: JString<'local>,
    pq_key_pem: JString<'local>,
    pin: JString<'local>,
    name: JString<'local>,
) -> JString<'local> {
    env.with_env(|env| -> jni::errors::Result<JString<'local>> {
        let g = |e: &jni::Env<'local>, j: &JString<'local>| -> String {
            j.try_to_string(e).unwrap_or_default()
        };
        let host = g(env, &host);
        let cert = g(env, &cert_pem);
        let key = g(env, &key_pem);
        let pq = identity_of(g(env, &pq_cert_pem), g(env, &pq_key_pem));
        let pin = g(env, &pin);
        let name = g(env, &name);

        let out = if host.is_empty() || cert.is_empty() || key.is_empty() {
            log::error!("nativePair: missing host/identity");
            String::new()
        } else {
            match NativeClient::pair(
                &host,
                port as u16,
                (&cert, &key), // borrowed identity
                pq.as_ref().map(|(cert, key)| (cert.as_str(), key.as_str())),
                &pin,
                &name,
                Duration::from_secs(60),
            ) {
                Ok(paired) => paired_answer(paired),
                Err(e) => {
                    // Crypto error == wrong PIN / MITM; anything else == transport/host reject.
                    // The token lets Kotlin say WHICH (`nativeTakeLastError`).
                    log::error!("nativePair to {host}:{port} failed: {e}");
                    note_error(&e);
                    String::new()
                }
            }
        };
        env.new_string(out)
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeRequestAccess(host, port, certPem, keyPem, pqCertPem, pqKeyPem, pinHex,
/// pqPinHex, name): String` — ask for access with no PIN and wait for the host's operator, on the
/// ML-DSA-87 identity when both its PEMs are given. `pinHex` and `pqPinHex` are the advert's `fp`
/// and `pq`, the second empty when it has none. `nativePendingCode` has the code to show once
/// the host asks. Returns [`paired_answer`] to persist as paired, or `""` with the cause in
/// `nativeTakeLastError`. Never streams. Blocking.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeRequestAccess<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    host: JString<'local>,
    port: jint,
    cert_pem: JString<'local>,
    key_pem: JString<'local>,
    pq_cert_pem: JString<'local>,
    pq_key_pem: JString<'local>,
    pin_hex: JString<'local>,
    pq_pin_hex: JString<'local>,
    name: JString<'local>,
) -> JString<'local> {
    env.with_env(|env| -> jni::errors::Result<JString<'local>> {
        let g = |e: &jni::Env<'local>, j: &JString<'local>| -> String {
            j.try_to_string(e).unwrap_or_default()
        };
        let host = g(env, &host);
        let cert = g(env, &cert_pem);
        let key = g(env, &key_pem);
        let pq = (g(env, &pq_cert_pem), g(env, &pq_key_pem));
        let pq = pq_trust_of(pq, &g(env, &pq_pin_hex), false);
        let pin = punktfunk_core::fp::parse_hex32(&g(env, &pin_hex));
        let name = g(env, &name);

        let out = if host.is_empty() || cert.is_empty() || key.is_empty() {
            log::error!("nativeRequestAccess: missing host/identity");
            String::new()
        } else if let (Some(pin), Some(pq)) = (pin, pq) {
            let asked = while_waiting(|cancel, told| {
                NativeClient::request_access(
                    &host,
                    port as u16,
                    (&cert, &key),
                    pq.as_ref(),
                    pin,
                    &name,
                    pf_client_core::trust::REQUEST_ACCESS_TIMEOUT,
                    Some(cancel),
                    Some(&*told),
                )
            });
            match asked {
                Ok(paired) => paired_answer(paired),
                Err(e) => {
                    log::error!("nativeRequestAccess to {host}:{port} failed: {e}");
                    note_error(&e);
                    String::new()
                }
            }
        } else {
            // A host that advertised no fingerprint pairs by PIN; the app routes it there.
            log::error!("nativeRequestAccess: no usable fingerprint to hold {host}:{port} to");
            String::new()
        };
        env.new_string(out)
    })
    .resolve::<LogErrorAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::audio::pcm::{BITS_16, BITS_24};
    use punktfunk_core::audio::SAMPLE_RATE_HZ;

    /// The `Hello` never asks for an audio format this device has not proved it can open: after
    /// the handshake there is no way back, because AAudio grants an explicit rate or fails the
    /// open and the host does not renegotiate the plane mid-session.
    ///
    /// Off-device `audio_rate_is_openable` answers `false` for everything, so what is pinned here
    /// is the DOWNGRADE: a device that cannot do the rate still gets a lossless session at 48 kHz
    /// rather than Opus, and the depth survives.
    #[test]
    fn an_unopenable_rate_is_downgraded_before_the_hello_and_keeps_its_depth() {
        // 48 kHz/16-bit is the cheapest LOSSLESS rung, not a way of spelling "default": asking
        // for it passes through and probes nothing. A default session sends `(0, 0)`, pinned in
        // `an_opus_session_asks_for_nothing_and_a_lossless_one_asks_for_something`.
        assert_eq!(
            resolve_requested_audio_format(SAMPLE_RATE_HZ, BITS_16, 2),
            (SAMPLE_RATE_HZ, BITS_16)
        );
        // 48 kHz is never probed, so 48/24 lossless survives even where nothing can be opened.
        assert_eq!(
            resolve_requested_audio_format(SAMPLE_RATE_HZ, BITS_24, 2),
            (SAMPLE_RATE_HZ, BITS_24)
        );
        // Every rung above the floor IS probed, is refused here, and lands on 48 kHz with the
        // depth intact, the 44.1 kHz family included. AAudio never substitutes a rate, so a
        // device asked for 176 400 Hz it would not grant gets silence, not a slower session.
        for rate in [44_100u32, 88_200, 96_000, 176_400] {
            assert_eq!(
                resolve_requested_audio_format(rate, BITS_24, 2),
                (SAMPLE_RATE_HZ, BITS_24),
                "{rate} Hz should have fallen to 48 kHz and kept 24-bit"
            );
        }
        // Surround asks exactly as stereo does: the host decides the frame ladder per channel
        // count, and this leg only proves the OUTPUT opens, at the layout it will be opened with.
        assert_eq!(
            resolve_requested_audio_format(SAMPLE_RATE_HZ, BITS_24, 6),
            (SAMPLE_RATE_HZ, BITS_24)
        );
    }

    /// A settings string, a preset written by a newer build, or a corrupted preference must never
    /// reach the wire as a format the plane cannot carry, and must never block a connect either.
    /// Every one resolves to the "did not ask" sentinel, which every host can answer.
    ///
    /// The rate set is `pcm::rate_is_supported`'s, not a second copy of it.
    #[test]
    fn an_unrepresentable_request_falls_back_instead_of_failing() {
        for (rate, bits) in [
            (0, 0),               // Kotlin's Opus setting, and its "unset"
            (22_050, BITS_24),    // below the ladder — a rate this protocol never negotiates
            (192_000, BITS_24),   // out by §3's scope decision, not by any arithmetic
            (384_000, BITS_24),   // above anything anyone has asked for
            (SAMPLE_RATE_HZ, 32), // 32-bit float is deliberately not on the wire
            (SAMPLE_RATE_HZ, 8),  // not a depth this plane carries
            (176_400, 32),        // a carried rate cannot rescue an uncarried depth
        ] {
            assert_eq!(
                resolve_requested_audio_format(rate, bits, 2),
                (0, 0),
                "{rate} Hz / {bits}-bit should have asked for nothing at all"
            );
        }
    }

    /// The one that decides whether a user who chose Opus is quietly given lossless PCM.
    ///
    /// Core's `advertised_client_caps` sets `CLIENT_CAP_AUDIO_HIRES` when **either** field of the
    /// pair below is non-zero. It keys on "a format was specified" rather than "the format differs
    /// from the default": 48 kHz/16-bit is the legacy pair AND the cheapest lossless rung, so the
    /// other rule would make that rung the one nobody could request.
    ///
    /// So `(48 000, 16)` is not a way of saying "default": it is a request, and a host whose gate
    /// accepts that format gives the user who chose Standard the lossless `0xD3` plane instead of
    /// Opus.
    ///
    /// The rule is restated here rather than called, because it is private to core; core's own
    /// tests pin the other half of it. What this test owns is that **this** client never hands it a
    /// non-zero pair unless the user asked for one.
    #[test]
    fn an_opus_session_asks_for_nothing_and_a_lossless_one_asks_for_something() {
        // Core's rule, verbatim: `audio_rate_hz != 0 || audio_bits != 0`.
        let asks_for_hires = |(rate_hz, bits): (u32, u8)| rate_hz != 0 || bits != 0;

        assert!(
            !asks_for_hires(resolve_requested_audio_format(0, 0, 2)),
            "the default session must not advertise the capability"
        );
        // Surround changes nothing about it: the plane is negotiated by format, not by layout.
        assert!(!asks_for_hires(resolve_requested_audio_format(0, 0, 8)));

        // And every rung the settings screen offers does ask — otherwise the setting is inert.
        // The 48 kHz rows resolve unprobed; the rest fall to 48 kHz off-device (see above) and
        // still ask, because the fallback keeps the DEPTH and a 24-bit request is a real one.
        for rate in [44_100u32, SAMPLE_RATE_HZ, 88_200, 96_000, 176_400] {
            let wire = resolve_requested_audio_format(rate, BITS_24, 2);
            assert!(
                asks_for_hires(wire),
                "{rate} Hz / 24-bit resolved to {wire:?}, which asks for nothing"
            );
            assert_eq!(wire.1, BITS_24, "the depth must survive every fallback");
        }
    }

    /// The fallback ladder's shape, which decides what a device that refuses the user's rate is
    /// asked for next — and which is the only place this client makes a quality choice on the
    /// user's behalf, so it is worth pinning rather than reading.
    #[test]
    fn the_rate_ladder_descends_its_own_family_and_ends_at_the_48_khz_floor() {
        for rate in [44_100u32, SAMPLE_RATE_HZ, 88_200, 96_000, 176_400] {
            let ladder = rate_fallback_ladder(rate);
            assert_eq!(ladder[0], rate, "{rate} Hz must ask for itself first");
            assert_eq!(
                ladder.last().copied(),
                Some(SAMPLE_RATE_HZ),
                "{rate} Hz must end at the floor every Android output grants"
            );
            for &rung in ladder {
                assert!(
                    punktfunk_core::audio::pcm::rate_is_supported(rung),
                    "{rung} Hz is on {rate} Hz's ladder but is not a rate the plane carries"
                );
            }
            // Strictly descending, so a fallback is never an upgrade in cost — except for the
            // 48 kHz floor itself, which is above 44 100 and is the crossing the ladder makes on
            // purpose (see `rate_fallback_ladder`).
            for w in ladder.windows(2) {
                assert!(
                    w[1] < w[0] || w[1] == SAMPLE_RATE_HZ,
                    "{rate} Hz's ladder goes up at {:?}",
                    w
                );
            }
        }
        // The 44.1 family stays in the 44.1 family for as long as it can: a 176.4 kHz endpoint
        // that will not open is far likelier to be an 88.2 or 44.1 kHz one than a 96 kHz one.
        assert_eq!(
            rate_fallback_ladder(176_400),
            &[176_400, 88_200, 44_100, SAMPLE_RATE_HZ]
        );
        assert_eq!(rate_fallback_ladder(96_000), &[96_000, SAMPLE_RATE_HZ]);
        // A default session's ladder is one rung, so it opens no probe stream at all.
        assert_eq!(rate_fallback_ladder(SAMPLE_RATE_HZ), &[SAMPLE_RATE_HZ]);
    }
}

/// `clients/shared/connect-request-vectors.json`: the JSON Kotlin writes. The struct reads every
/// key through `#[serde(default)]` and ignores unknown ones, so a key renamed on either side
/// reads as its default; these tests fail instead.
#[cfg(test)]
mod request_vectors {
    use super::ConnectRequest;
    use serde::de::{self, Deserialize, Deserializer, Visitor};
    use std::collections::BTreeSet;

    /// The key names serde derived for [`ConnectRequest`], read from the `fields` the derive
    /// hands `deserialize_struct`.
    fn field_names() -> BTreeSet<String> {
        struct Fields;
        impl<'de> Deserializer<'de> for Fields {
            type Error = de::value::Error;
            fn deserialize_struct<V: Visitor<'de>>(
                self,
                _name: &'static str,
                fields: &'static [&'static str],
                _visitor: V,
            ) -> Result<V::Value, Self::Error> {
                Err(de::Error::custom(fields.join(",")))
            }
            fn deserialize_any<V: Visitor<'de>>(
                self,
                _visitor: V,
            ) -> Result<V::Value, Self::Error> {
                Err(de::Error::custom("not a struct"))
            }
            serde::forward_to_deserialize_any! {
                bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
                byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map enum
                identifier ignored_any
            }
        }
        let err = ConnectRequest::deserialize(Fields)
            .err()
            .expect("a struct reads fields");
        err.to_string().split(',').map(str::to_owned).collect()
    }

    fn cases() -> Vec<serde_json::Value> {
        let file: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../shared/connect-request-vectors.json"
        ))
        .unwrap();
        file["cases"].as_array().expect("cases").clone()
    }

    #[test]
    fn every_vector_key_is_a_field_and_every_field_is_in_a_vector() {
        let known = field_names();
        assert!(
            known.contains("host") && known.contains("timeout_ms"),
            "{known:?}"
        );
        let mut seen = BTreeSet::new();
        for case in cases() {
            let name = &case["name"];
            for key in case["json"].as_object().expect("json").keys() {
                assert!(
                    known.contains(key),
                    "{name}: ConnectRequest has no field `{key}`, so serde drops it"
                );
                seen.insert(key.clone());
            }
        }
        let unwritten: Vec<_> = known.difference(&seen).collect();
        assert!(unwritten.is_empty(), "no vector writes {unwritten:?}");
    }

    #[test]
    fn every_vector_parses() {
        for case in cases() {
            let text = case["json"].to_string();
            if let Err(e) = serde_json::from_str::<ConnectRequest>(&text) {
                panic!("{}: {e}", case["name"]);
            }
        }
    }
}

/// The decoders `connect` and `note_error` run over Kotlin's request: what reaches the `Hello`
/// and what Kotlin reads back as the failure token.
#[cfg(test)]
mod decoder_tests {
    use super::*;
    use punktfunk_core::error::PunktfunkError;
    use punktfunk_core::quic::{
        CLIENT_CAP_CURSOR, CLIENT_CAP_KEEP_HOST_AUDIO, CLIENT_CAP_PAD_AUDIO, CODEC_AV1, CODEC_H264,
        CODEC_HEVC, CODEC_PYROWAVE,
    };
    use punktfunk_core::reject::RejectReason;

    /// Tokens Kotlin reads for a transport failure; no typed rejection may take one.
    const TRANSPORT_TOKENS: [&str; 4] = ["crypto", "timeout", "io", "error"];

    fn rejected(reason: RejectReason, said: &str) -> PunktfunkError {
        let said = punktfunk_core::quic::Refused {
            reason: said.to_string(),
            ..Default::default()
        };
        PunktfunkError::Rejected(reason, said)
    }

    /// Only a lost link is redialed, and a takeover is not one.
    #[test]
    fn a_stream_another_device_took_over_is_refused_not_lost() {
        use punktfunk_core::client::{end_class, PunktfunkEndClass, PunktfunkEndReason};
        for reason in [PunktfunkEndReason::Lost, PunktfunkEndReason::HostError] {
            let class = end_class(reason, Some(RejectReason::TakenOver));
            assert_eq!(class, PunktfunkEndClass::Rejected);
        }
        assert_eq!(RejectReason::TakenOver.as_str(), "taken-over");
    }

    #[test]
    fn a_failure_maps_to_the_token_kotlin_matches_and_the_hosts_sentence() {
        // (name, error, token, said)
        let rows: Vec<(&str, PunktfunkError, &str, &str)> = vec![
            (
                "a rejection with no sentence",
                rejected(RejectReason::PairingNotArmed, ""),
                "not-armed",
                "",
            ),
            (
                "a rejection carries what the host said",
                rejected(RejectReason::Busy, "someone is streaming right now"),
                "busy",
                "someone is streaming right now",
            ),
            (
                "a locked profile",
                rejected(RejectReason::ProfileLocked, ""),
                "profile-locked",
                "",
            ),
            (
                "a wrong PIN or a changed host",
                PunktfunkError::Crypto,
                "crypto",
                "",
            ),
            (
                "a handshake timeout",
                PunktfunkError::Timeout,
                "timeout",
                "",
            ),
            (
                "a socket failure",
                PunktfunkError::Io(std::io::Error::other("unreachable")),
                "io",
                "",
            ),
            (
                "an invalid argument",
                PunktfunkError::InvalidArg("x"),
                "error",
                "",
            ),
            ("a malformed packet", PunktfunkError::BadPacket, "error", ""),
            ("no frame", PunktfunkError::NoFrame, "error", ""),
            (
                "an unsupported request",
                PunktfunkError::Unsupported("x"),
                "error",
                "",
            ),
            ("a closed session", PunktfunkError::Closed, "error", ""),
        ];
        for (name, err, token, said) in rows {
            let (got, words) = error_token(&err);
            let sentence = words.map_or("", |w| w.reason.as_str());
            assert_eq!((got, sentence), (token, said), "{name}");
        }
    }

    #[test]
    fn every_typed_rejection_keeps_its_own_token_and_never_a_transport_one() {
        for &reason in RejectReason::ALL {
            let err = rejected(reason, "said");
            let (token, said) = error_token(&err);
            assert_eq!(token, reason.as_str(), "{reason:?}");
            assert_eq!(said.map(|s| s.reason.as_str()), Some("said"), "{reason:?}");
            assert!(
                !TRANSPORT_TOKENS.contains(&token),
                "{reason:?} reads as a transport failure"
            );
        }
    }

    #[test]
    fn every_invite_ending_keeps_its_own_token() {
        for &(why, want) in punktfunk_core::error::InviteError::ALL {
            let err = PunktfunkError::Invite(why);
            assert_eq!(error_token(&err).0, want);
            let taken = RejectReason::ALL.iter().any(|r| r.as_str() == want);
            assert!(!taken && !TRANSPORT_TOKENS.contains(&want), "{want}");
        }
    }

    /// The one test that uses `WAITING`. A cancelled call can run on for a while: its code goes
    /// at once, and neither its host's answer nor its end touches the call that followed.
    #[test]
    fn a_cancelled_wait_leaves_the_next_ones_code_alone() {
        while_waiting(|cancelled, told_first| {
            assert_eq!(pending_code(), "");
            told_first("4F2A 91C3".into());
            assert_eq!(pending_code(), "4F2A 91C3");
            assert!(cancel_waiting());
            assert!(cancelled.load(Ordering::SeqCst));
            assert!(!cancel_waiting());
            assert_eq!(pending_code(), "");
            while_waiting(|next, told_next| {
                told_first("4F2A 91C3".into());
                assert_eq!(pending_code(), "");
                told_next("07BE D512".into());
                assert_eq!(pending_code(), "07BE D512");
                assert!(!next.load(Ordering::SeqCst));
            });
        });
        assert_eq!(pending_code(), "");
    }

    /// The one test that writes `LAST_ERROR` and `LAST_REFUSAL`, so it cannot race another.
    #[test]
    fn a_later_failure_without_a_sentence_clears_the_earlier_sentence() {
        let kept = || {
            (
                lock_recover(&LAST_ERROR).clone(),
                lock_recover(&LAST_REFUSAL).clone(),
            )
        };
        note_error(&rejected(RejectReason::Busy, "one session at a time"));
        let said = r#"{"id":"","message":"one session at a time","params":{}}"#;
        assert_eq!(kept(), ("busy".into(), said.into()));
        note_error(&PunktfunkError::Timeout);
        assert_eq!(kept(), ("timeout".into(), String::new()));
    }

    /// A refusal reaches Kotlin as its message, English and values; one that said nothing as "".
    #[test]
    fn a_refusal_carries_its_message_and_values() {
        let missing = punktfunk_core::quic::Refused {
            reason: "The monitor DP-9 isn't connected.".into(),
            ..Default::default()
        }
        .worded("close_monitor_missing", &[("monitor", "DP-9")]);
        let parsed: serde_json::Value = serde_json::from_str(&refusal_json(&missing)).unwrap();
        let want = serde_json::json!({
            "id": "close_monitor_missing",
            "message": "The monitor DP-9 isn't connected.",
            "params": { "monitor": "DP-9" },
        });
        assert_eq!(parsed, want);
        assert_eq!(refusal_json(&Default::default()), "");
    }

    #[test]
    fn the_caps_mask_is_the_union_of_the_asks_made() {
        // (name, pad audio, keep host audio, host cursor, bits)
        const CASES: &[(&str, bool, bool, bool, u8)] = &[
            ("no asks", false, false, false, 0),
            ("pad audio", true, false, false, CLIENT_CAP_PAD_AUDIO),
            (
                "keep host audio",
                false,
                true,
                false,
                CLIENT_CAP_KEEP_HOST_AUDIO,
            ),
            ("host cursor", false, false, true, CLIENT_CAP_CURSOR),
            (
                "pad audio and keep host audio",
                true,
                true,
                false,
                CLIENT_CAP_PAD_AUDIO | CLIENT_CAP_KEEP_HOST_AUDIO,
            ),
            (
                "pad audio and host cursor",
                true,
                false,
                true,
                CLIENT_CAP_PAD_AUDIO | CLIENT_CAP_CURSOR,
            ),
            (
                "keep host audio and host cursor",
                false,
                true,
                true,
                CLIENT_CAP_KEEP_HOST_AUDIO | CLIENT_CAP_CURSOR,
            ),
            (
                "all three",
                true,
                true,
                true,
                CLIENT_CAP_PAD_AUDIO | CLIENT_CAP_KEEP_HOST_AUDIO | CLIENT_CAP_CURSOR,
            ),
        ];
        for &(name, pad, keep, cursor, want) in CASES {
            assert_eq!(client_caps(pad, keep, cursor), want, "{name}");
        }
        let bits = [
            CLIENT_CAP_PAD_AUDIO,
            CLIENT_CAP_KEEP_HOST_AUDIO,
            CLIENT_CAP_CURSOR,
        ];
        assert_eq!(
            bits.iter().fold(0u8, |all, &b| all | b).count_ones(),
            3,
            "each ask has a bit of its own"
        );
    }

    #[test]
    fn a_codec_mask_is_cut_to_the_known_codecs_and_falls_back_to_h264_and_hevc() {
        const FALLBACK: u8 = CODEC_H264 | CODEC_HEVC;
        // (name, Kotlin's mask, advertised)
        const CASES: &[(&str, u8, u8)] = &[
            ("an empty mask", 0, FALLBACK),
            ("unknown bits only", 0xF0, FALLBACK),
            ("the top bit only", 0x80, FALLBACK),
            ("H.264 alone is not widened", CODEC_H264, CODEC_H264),
            ("HEVC alone is not widened", CODEC_HEVC, CODEC_HEVC),
            ("AV1 alone", CODEC_AV1, CODEC_AV1),
            ("PyroWave alone", CODEC_PYROWAVE, CODEC_PYROWAVE),
            (
                "every known codec",
                CODEC_H264 | CODEC_HEVC | CODEC_AV1 | CODEC_PYROWAVE,
                CODEC_H264 | CODEC_HEVC | CODEC_AV1 | CODEC_PYROWAVE,
            ),
            (
                "every bit set",
                0xFF,
                CODEC_H264 | CODEC_HEVC | CODEC_AV1 | CODEC_PYROWAVE,
            ),
            (
                "unknown bits beside known ones",
                0xF0 | CODEC_AV1 | CODEC_PYROWAVE,
                CODEC_AV1 | CODEC_PYROWAVE,
            ),
            ("an unknown bit beside H.264", 0x10 | CODEC_H264, CODEC_H264),
        ];
        for &(name, bits, want) in CASES {
            assert_eq!(advertised_codecs(bits), want, "{name}");
        }
    }

    #[test]
    fn an_empty_launch_or_profile_is_none_and_is_not_trimmed() {
        let some = |s: &str| Some(s.to_string());
        let rows = [
            ("absent", None, None),
            ("empty", some(""), None),
            (
                "a store-qualified id",
                some("steam:1245620"),
                some("steam:1245620"),
            ),
            ("blank is kept", some(" "), some(" ")),
            ("padding is kept", some(" steam:1 "), some(" steam:1 ")),
        ];
        for (name, input, want) in rows {
            assert_eq!(non_empty(input), want, "{name}");
        }
    }

    #[test]
    fn a_device_name_is_trimmed_and_blank_is_none() {
        let some = |s: &str| Some(s.to_string());
        let rows = [
            ("absent", None, None),
            ("empty", some(""), None),
            ("spaces only", some("   "), None),
            ("tab and newline only", some("\t\n"), None),
            ("a no-break space only", some("\u{a0}"), None),
            ("a model name", some("Pixel 9"), some("Pixel 9")),
            ("padding is trimmed", some("  Pixel 9\n"), some("Pixel 9")),
            ("inner spaces are kept", some("Pixel  9"), some("Pixel  9")),
        ];
        for (name, input, want) in rows {
            assert_eq!(device_label(input), want, "{name}");
        }
    }

    /// A saved ML-DSA-87 pin needs the identity it is dialed on, and 64 hex; the flag says
    /// whether it was confirmed.
    #[test]
    fn an_ml_dsa_pin_needs_its_identity() {
        use punktfunk_core::client::PqPin;
        let pin = "ab".repeat(32);
        let read = |c: &str, hex: &str, confirmed| {
            let held = pq_trust_of((c.to_string(), c.to_string()), hex, confirmed);
            held.map(|t| t.map(|t| t.host_pin))
        };
        assert_eq!(read("", "", false), Some(None), "none at all");
        assert_eq!(
            read("pem", "", false),
            Some(Some(None)),
            "an identity, no pin yet"
        );
        assert_eq!(
            read("pem", &pin, false),
            Some(Some(Some(PqPin::Pending([0xab; 32]))))
        );
        assert_eq!(
            read("pem", &pin, true),
            Some(Some(Some(PqPin::Confirmed([0xab; 32]))))
        );
        assert_eq!(read("", &pin, false), None, "a pin with no identity");
        assert_eq!(read("pem", "abc", false), None, "not 64 hex");
    }

    /// The invite and the token cross in Kotlin's spelling, and the token comes back as it went.
    #[test]
    fn an_invite_is_whole_or_refused() {
        let (code, token) = (
            "0123456789abcdefghjkmnpqrstvwxyz",
            format!("0{}", "a5".repeat(15) + "b"),
        );
        assert!(matches!(invite_of("", "", ""), Some(None)), "none at all");
        let whole = invite_of("a.example", code, &token).unwrap().unwrap();
        let joined = punktfunk_core::client::Joined {
            rejoin: whole.rejoin.unwrap(),
            host_name: "Desk".into(),
        };
        let want = format!(r#"{{"host_name":"Desk","rejoin":"{token}"}}"#);
        assert_eq!(joined_json(&joined), want);
        assert!(invite_of("a.example", code, "")
            .unwrap()
            .unwrap()
            .rejoin
            .is_none());
        let bad = [
            ("", code, ""),
            ("a.example", "", ""),
            ("a.example", code, "a5"),
        ];
        let signed = format!("+{}", &token[1..]);
        for (server, code, rejoin) in bad.into_iter().chain([("a.example", code, &*signed)]) {
            assert!(
                invite_of(server, code, rejoin).is_none(),
                "{server} {rejoin}"
            );
        }
    }

    #[test]
    fn an_identity_needs_both_halves() {
        let pair = |c: &str, k: &str| identity_of(c.to_string(), k.to_string());
        assert_eq!(pair("", ""), None, "both empty");
        assert_eq!(pair("cert", ""), None, "no key");
        assert_eq!(pair("", "key"), None, "no cert");
        assert_eq!(
            pair("cert", "key"),
            Some(("cert".to_string(), "key".to_string())),
            "both present"
        );
        assert!(
            pair(" ", " ").is_some(),
            "blank is not empty, and is not trimmed"
        );
    }

    #[test]
    fn a_negative_since_first_is_no_refusal_yet() {
        const CASES: &[(&str, jlong, Option<Duration>)] = &[
            ("i64::MIN", jlong::MIN, None),
            ("the first refusal", -1, None),
            ("no time since", 0, Some(Duration::ZERO)),
            (
                "a second and a half",
                1_500,
                Some(Duration::from_millis(1_500)),
            ),
            (
                "i64::MAX",
                jlong::MAX,
                Some(Duration::from_millis(jlong::MAX as u64)),
            ),
        ];
        for &(name, ms, want) in CASES {
            assert_eq!(since_first(ms), want, "{name}");
        }
    }
}
