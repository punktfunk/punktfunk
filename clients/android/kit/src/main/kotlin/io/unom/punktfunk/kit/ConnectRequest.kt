package io.unom.punktfunk.kit

import org.json.JSONObject

/**
 * Everything [NativeBridge.nativeConnect] needs, carried as one JSON object so the JNI seam has
 * one argument instead of one per field. The Rust side deserialises the same field names
 * (`session/connect.rs`, `ConnectRequest`), which is where each one is read.
 *
 * The identity is presented when both PEMs are non-empty, else the session is anonymous.
 * [pinHex] is the P-256 fingerprint the host goes by, 64 hex: the saved one, or for a host with
 * no saved record its advert's `fp`. Empty = trust-on-first-use, which with an ML-DSA-87 identity
 * reports the ML-DSA-87 fingerprint ([NativeBridge.nativeHostFingerprint]): no advert's `fp` and
 * no probe answers to that one. [timeoutMs] is the handshake budget — short for a
 * normal connect, long (≥ the host's approval-park window) for the no-PIN "request access" path.
 */
data class ConnectRequest(
    val host: String,
    val port: Int,
    /** The requested virtual-output mode; the host streams at exactly this. */
    val width: Int,
    val height: Int,
    val refreshHz: Int,
    /**
     * The display's exact rate in millihertz, `59940` beside [refreshHz] 60. `0`, or a rate that
     * is not [refreshHz]'s fraction, asks for the whole rate.
     */
    val refreshMilliHz: Int,
    val certPem: String,
    val keyPem: String,
    val pinHex: String,
    /** `0` = host default. */
    val bitrateKbps: Int,
    /** `CompositorPref` / `GamepadPref` wire bytes (`0` = Auto). */
    val compositorPref: Int,
    val gamepadPref: Int,
    val hdrEnabled: Boolean,
    /** Ask for 10-bit WITHOUT HDR — Main10 at BT.709, for banding-free gradients on an
     *  ordinary panel. Ignored while [hdrEnabled] is set, which already implies 10-bit. */
    val tenBitSdr: Boolean,
    /** Every decoder this device would use tolerates multi-slice AUs
     *  ([DecoderSnapshot.multiSliceTolerant]) — advertises `VIDEO_CAP_MULTI_SLICE`; false keeps
     *  the host at single-slice frames. */
    val multiSliceOk: Boolean,
    /** Every decoder this device would use accepts partial-frame input
     *  ([VideoDecoders.partialFrameCapable]) — opts into slice-progressive delivery (the
     *  decode loop then feeds slices with `BUFFER_FLAG_PARTIAL_FRAME` as they arrive). */
    val framePartsOk: Boolean,
    val audioChannels: Int,
    /** Requested audio sample rate: **`0` (with [audioBits] `0`) for the legacy Opus plane**, or
     *  any rate of the lossless ladder (`punktfunk_core::audio::pcm::rate_is_supported`).
     *
     *  ⚠ **`48000`/`16` is NOT "the default" — it is the cheapest lossless rung.** Core sets
     *  `CLIENT_CAP_AUDIO_HIRES` when either field is non-zero, and the host's gate accepts
     *  48 kHz/16-bit, so passing it as a stand-in for "unset" opts every session into the `0xD3`
     *  plane. Send `0`/`0` for Standard.
     *
     *  A request on BOTH counts: the host's gate may answer Opus, and the native side first
     *  proves THIS device can open the rate (AAudio grants an explicit rate or fails the open,
     *  with no recovery once the wire is negotiated), downgrading the request if it cannot. */
    val audioRateHz: Int,
    /** Requested audio sample depth: `0` alongside a `0` [audioRateHz] for the legacy Opus
     *  plane, else a depth `punktfunk_core::audio::pcm::depth_is_supported` accepts. */
    val audioBits: Int,
    /** `quic::CODEC_*` bitfield of codecs this device decodes ([VideoDecoders.decodableCodecBits]);
     *  `0` falls back to H.264|HEVC. The host resolves the emitted codec from this ∩ its GPU. */
    val videoCodecs: Int,
    /** Preferred video codec as a `quic::CODEC_*` bit (`0` = auto). Soft — the host falls back. */
    val preferredCodec: Int,
    val timeoutMs: Int,
    /** Store-qualified library id (`steam:<appid>` / `custom:<id>`) to boot straight into a game,
     *  or `null` for a plain desktop connect. Rides the Hello as `launch`. */
    val launch: String?,
    /** This device's display name (rides the Hello as `name`) — what the host's pending-approval
     *  list and trust store show for it. `null`/blank ⇒ the host's fingerprint-derived label. */
    val deviceName: String?,
    /** Advertise `CLIENT_CAP_PAD_AUDIO` — the SESSION-level negotiation for the 0xD1 per-pad
     *  DualSense plane. Without it the host never sets `HOST_CAP_PAD_AUDIO` and emits nothing. */
    val padAudioOk: Boolean,
    /** Advertise `CLIENT_CAP_KEEP_HOST_AUDIO` — the host taps its default playback device
     *  instead of parking it on a silent endpoint. REQUEST-only: an older host ignores it. */
    val keepHostAudio: Boolean,
    /** Advertise `CLIENT_CAP_CURSOR`: this client wears the host's pointer (Desktop mode, a mouse). */
    val clientCursor: Boolean = false,
    /** The `video_fit` setting (`"fit"`/`"crop"`/`"stretch"`). Rides the Hello, so a host that
     *  frames the picture for another device (a join, a mirrored head) reframes it for this one. */
    val videoFit: String = "fit",
    /** Build plus the shell and path that dialled (`"android 0.38.0 console/library"`). Rides the
     *  `Start` extension block, and is the host's `handshake complete` `client=` field: it is how
     *  two sessions from one device are told apart without a capture. */
    val dialer: String = "",
    /** The settings preset this session streams with, `null` for the plain settings. Rides the
     *  `Start` extension block; the host shows it and hands it to hooks and plugins. */
    val presetId: String? = null,
    /** That preset's name, for people. */
    val presetName: String? = null,
    /** `2` dials a network check's probes-only session, `4` a pad session; `0` streams. */
    val deliveryFlags: Int = 0,
    /** The host profile to play as (its id); `null` sends none. Rides the Hello as `profile`. */
    val profile: String? = null,
    /** PyroWave quality in hundredths of a bit per pixel, between `punktfunk_core::pyrowave`'s
     *  `BPP_FLOOR` and `BPP_MAX`; `0` leaves the host's own. */
    val pyrowaveBppX100: Int = 0,
    /** This display shows full-range video as studio ([DecoderSnapshot.showsFullRangeAsStudio]):
     *  asks the host for studio-range SDR. An older host ignores it. */
    val studioRange: Boolean = false,
    /** The size the picture is shown at when the mode is larger (render scale above 1x): a host
     *  that reads it encodes this instead. `0`×`0` names none. An older host ignores it. */
    val viewWidth: Int = 0,
    val viewHeight: Int = 0,
    /** A preset's screen wish, as `host_screen` spells it (`second`, `monitor:HDMI-A-1`); empty
     *  asks for none. Rides the Hello; the host may not grant it. */
    val hostScreen: String = "",
    /** The size the picture has on the glass, in millimetres. `0` on either side is unknown
     *  and writes neither key: the host keeps its own sizing. */
    val displayWidthMm: Int = 0,
    val displayHeightMm: Int = 0,
    /** The size of the whole monitor the picture is on, in millimetres. `0` on either side is
     *  unknown and writes neither key: the host takes the picture for the whole monitor. */
    val monitorWidthMm: Int = 0,
    val monitorHeightMm: Int = 0,
    /** This device's ML-DSA-87 identity, both halves or neither. With it the connect shows the
     *  host this certificate alone; [certPem] only tells the name a host may list this device
     *  under. */
    val pqCertPem: String = "",
    val pqKeyPem: String = "",
    /** The host's ML-DSA-87 pin, 64 hex: the saved one ([NativeBridge.nativePqPin]), or for a
     *  host with no saved record its advert's `pq`. Empty beside [pinHex]: a host that moved to
     *  ML-DSA-87 is `pair-again`. */
    val pqPinHex: String = "",
    /** A connect ran on [pqPinHex] before. Both kinds are dialed alike. */
    val pqPinConfirmed: Boolean = false,
    /** The invite server to join the host through, `host[:port]`: [host], [port] and [pinHex] are
     *  then read for nothing, and [pqPinHex] and the ML-DSA-87 identity are needed. */
    val inviteServer: String = "",
    /** The invite's code as its link writes it, 32 characters: it holds a secret. */
    val inviteCode: String = "",
    /** The token [NativeBridge.nativeJoined] gave at the last join, 32 hex, or empty: a secret. */
    val inviteRejoinHex: String = "",
) {
    /** Private keys and an invite's secrets are among the fields, so no field is written. */
    override fun toString() = "ConnectRequest"

    fun toJson(): String = JSONObject()
        .put("host", host)
        .put("port", port)
        .put("width", width)
        .put("height", height)
        .put("refresh_hz", refreshHz)
        .put("refresh_mhz", refreshMilliHz)
        .put("cert_pem", certPem)
        .put("key_pem", keyPem)
        .put("pin_hex", pinHex)
        .put("pq_cert_pem", pqCertPem)
        .put("pq_key_pem", pqKeyPem)
        .put("pq_pin_hex", pqPinHex)
        .put("pq_pin_confirmed", pqPinConfirmed)
        .put("bitrate_kbps", bitrateKbps)
        .put("pyrowave_bpp_x100", pyrowaveBppX100)
        .put("compositor_pref", compositorPref)
        .put("gamepad_pref", gamepadPref)
        .put("hdr_enabled", hdrEnabled)
        .put("ten_bit_sdr", tenBitSdr)
        .put("multi_slice_ok", multiSliceOk)
        .put("frame_parts_ok", framePartsOk)
        .put("audio_channels", audioChannels)
        .put("audio_rate_hz", audioRateHz)
        .put("audio_bits", audioBits)
        .put("video_codecs", videoCodecs)
        .put("preferred_codec", preferredCodec)
        .put("delivery_flags", deliveryFlags)
        .put("timeout_ms", timeoutMs)
        .put("launch", launch ?: JSONObject.NULL)
        .put("device_name", deviceName ?: JSONObject.NULL)
        .put("pad_audio_ok", padAudioOk)
        .put("keep_host_audio", keepHostAudio)
        .put("client_cursor", clientCursor)
        .put("video_fit", videoFit)
        .put("dialer", dialer)
        .put("preset_id", presetId ?: JSONObject.NULL)
        .put("preset_name", presetName ?: JSONObject.NULL)
        .put("profile", profile ?: JSONObject.NULL)
        .put("studio_range", studioRange)
        .put("view_width", viewWidth)
        .put("view_height", viewHeight)
        .put("host_screen", hostScreen)
        .apply {
            if (inviteServer.isNotEmpty()) {
                put("invite_server", inviteServer).put("invite_code", inviteCode)
                put("invite_rejoin_hex", inviteRejoinHex)
            }
            if (displayWidthMm > 0 && displayHeightMm > 0) {
                put("display_width_mm", displayWidthMm).put("display_height_mm", displayHeightMm)
            }
            if (monitorWidthMm > 0 && monitorHeightMm > 0) {
                put("monitor_width_mm", monitorWidthMm).put("monitor_height_mm", monitorHeightMm)
            }
        }
        .toString()
}
