package io.unom.punktfunk

import android.content.Context
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import io.unom.punktfunk.kit.Gamepad
import io.unom.punktfunk.kit.ConnectRequest
import io.unom.punktfunk.kit.DecodeNeed
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.VideoDecoders
import io.unom.punktfunk.kit.library.GameOverrides
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.kit.security.KnownHostStore
import io.unom.punktfunk.models.ActiveSession
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/** Handshake budget for a normal / library-launch connect (not the long request-access park). */
const val CONNECT_TIMEOUT_MS = 10_000

/**
 * Handshake budget for the no-PIN "request access" connect. Must exceed the host's approval-park
 * window (~180 s) so a slow operator approval still lands on this same parked connection rather than
 * timing the client out first. Mirrors the Linux client's 185 s.
 */
const val REQUEST_ACCESS_TIMEOUT_MS = 185_000

/**
 * Handshake budget for a dial that carries a profile unlock: above the supervisor's 120 s answer
 * window (30 s PAM, 90 s cold start), with room for the redirect to the seat.
 */
const val UNLOCK_TIMEOUT_MS = 150_000

/** How often a dial in flight checks whether the host parked it for its operator. */
const val PENDING_POLL_MS = 250L

/**
 * The device code to show for the dial or access request in flight ([NativeBridge.nativePendingCode]):
 * returns once the host asks its operator, and waits until then. The caller cancels it when the
 * call is over.
 */
suspend fun awaitPendingCode(): String {
    while (true) {
        NativeBridge.nativePendingCode().ifEmpty { null }?.let { return it }
        delay(PENDING_POLL_MS)
    }
}

/** The session [HostServices.dial] hands every shell once a dial lands. */
object SessionFactory {
    /**
     * The session a dial opened, for its screen. [settings] is what the dial used. The
     * clipboard decision is [record]'s: a host never saved gets none until the user enables it.
     * A dial that was a pad session's gives one with no clipboard and no [redial].
     * The Welcome's management port is saved on [record]: it is the one source that needs no mDNS
     * advert, so a host off DEFAULT_MGMT_PORT stays browsable over a VPN or when added by address.
     * `0` means not advertised and is ignored.
     */
    fun afterDial(
        handle: Long,
        record: KnownHost?,
        settings: Settings,
        preset: StreamPreset?,
        store: KnownHostStore,
        mgmtPort: Int,
        redial: DialSpec? = null,
    ): ActiveSession {
        if (record != null) store.learnMgmtPort(record, mgmtPort)
        val padOnly = redial?.padOnly == true
        return ActiveSession(
            handle,
            settings,
            clipboardSync = !padOnly && record?.clipboardSync == true,
            presetName = preset?.name,
            hostId = record?.id,
            redial = redial.takeUnless { padOnly },
            padOnly = padOnly,
        )
    }

}

/**
 * The one session this process owns, and the one dial allowed to be in flight.
 *
 * [owner] holds the session for the process: an activity recreated mid-stream attaches to it
 * again, and the process dying ends it. A caller that starts the app inside its own task gets a
 * second activity instance that knows nothing about the first; static state crosses that gap.
 *
 * It also gates [HostServices.open]. The console's native shell and its event pump outlive the
 * screen that raised them, so a `Launch` behind a live stream still reaches the dial: the host
 * admits it by `mode-conflict: JOIN` at the owner's mode and this side neither shows nor closes
 * it. One launch, one session.
 */
object SessionGate {
    /** The host a live stream is on, or with [padOnly] the one this device is a controller for. */
    data class Live(val hostId: String?, val padOnly: Boolean = false)

    val owner = SessionOwner(::close)

    /** Null with no session. Read off the main thread by [take]. */
    val live: Live? get() = owner.session?.let { Live(it.hostId, it.padOnly) }

    private val dialing = AtomicBoolean(false)

    /** Claim the dial, or `false` when a session or another dial holds it. Pair with [release]. */
    fun take(): Boolean = live == null && dialing.compareAndSet(false, true)

    fun release() {
        dialing.set(false)
    }

    /** Session closes, off the UI thread: the QUIC close drains for up to 300 ms. */
    private val closer = Executors.newSingleThreadExecutor { r ->
        Thread(r, "pf-close").apply { isDaemon = true }
    }

    /** Close [handle] in the background. The next dial waits for it, so sessions never overlap. */
    fun close(handle: Long) = closer.execute { NativeBridge.nativeClose(handle) }

    /** Block until every queued close finished, bounded. Off the main thread. */
    fun awaitClosed() {
        runCatching { closer.submit {}.get(2, TimeUnit.SECONDS) }
    }
}

/**
 * The open session, held outside any composition. It ends on [end] alone: the player ends it, the
 * host closes it, or the process dies with it. A session's screen [attach]es while it shows the
 * session and [detach]es when its composition goes; the last screen off an ended session closes
 * the handle, after its planes stopped. With no screen on it, [end] closes at once. Main thread.
 */
class SessionOwner(private val close: (Long) -> Unit) {
    /** Null with no session, a stream's or a pad session's. Compose state: the shells follow it. */
    var session by mutableStateOf<ActiveSession?>(null)
        private set

    // One entry per screen on a handle: a second activity instance can show the same one.
    private val screens = mutableListOf<Long>()

    fun open(session: ActiveSession) {
        this.session = session
    }

    fun attach(handle: Long) {
        screens += handle
    }

    fun detach(handle: Long) {
        screens -= handle
        if (session?.handle != handle && handle !in screens) close(handle)
    }

    fun end(handle: Long) {
        if (session?.handle != handle) return
        session = null
        if (handle !in screens) close(handle)
    }
}

/** The host's HDR and pad for this game in place of the device's; the mode is [GameOverrides.fit]'s. */
fun Settings.underHost(o: GameOverrides?): Settings =
    if (o == null) this else copy(hdrEnabled = o.hdr ?: hdrEnabled, gamepad = o.gamepadPref ?: gamepad)

/**
 * The mode a connect asks for and the view beside it: [base] × render scale, then the host's game
 * overrides [o] within [panel] and the codec. Above 1x the view is [base]'s size; an override that
 * brings the mode down to it drops it.
 */
internal fun Settings.streamAsk(
    base: Triple<Int, Int, Int>,
    o: GameOverrides?,
    panel: () -> Triple<Int, Int, Int>,
): Pair<Triple<Int, Int, Int>, Pair<Int, Int>?> {
    val max = RenderScale.maxDimension(codec)
    val (w, h) = RenderScale.apply(base.first, base.second, renderScale, max)
    val mode = o?.fit(Triple(w, h, base.third), panel(), max) ?: Triple(w, h, base.third)
    val view = RenderScale.view(base.first, base.second, renderScale, max)
    return mode to RenderScale.viewUnder(mode.first, mode.second, view)
}

/**
 * The decoders' size limits ([VideoDecoders.readSizeLimits]), then the vendor keys the caps line
 * logs ([VideoDecoders.readVendorKeys]), read once per process off the main thread.
 * [readVendorKeysAtStart] starts it with the app; a connect waits for it before the dial, since a
 * box with one hardware decoder can't open the stream's while this holds one.
 */
private val vendorKeys = CoroutineScope(Dispatchers.IO).async(start = CoroutineStart.LAZY) {
    VideoDecoders.readSizeLimits()
    VideoDecoders.readVendorKeys()
}

/** Starts the one size-limit and vendor-key read, so composition and a connect seldom wait for it. */
fun readVendorKeysAtStart() {
    vendorKeys.start()
}

/**
 * What every dial of [spec] says: who dials and where, the profile and preset, its controllers.
 * A pad session asks nothing else, and the host builds nothing from the mode it names. A
 * stream's dial adds its picture and sound to this ([connectToHost]).
 */
internal fun dialRequest(
    spec: DialSpec,
    gamepadPref: Int,
    deviceName: String,
    appVersion: String,
    unlocks: Boolean,
): ConnectRequest {
    // A join reaches the host through its invite, and its ML-DSA-87 pin is the only identity.
    val invite = spec.invite
    return ConnectRequest(
        host = if (invite == null) spec.host else "", port = if (invite == null) spec.port else 0,
        width = 1280, height = 720, refreshHz = 60, refreshMilliHz = 0,
        certPem = spec.identity.certPem, keyPem = spec.identity.privateKeyPem,
        pinHex = if (invite == null) spec.pinHex else "",
        inviteServer = invite?.server.orEmpty(), inviteCode = invite?.code.orEmpty(),
        inviteRejoinHex = invite?.rejoin.orEmpty(),
        // The certificate the host is shown, and the only one core dials with when it is here.
        pqCertPem = spec.identity.pqCertPem, pqKeyPem = spec.identity.pqKeyPem,
        pqPinHex = spec.pqPin, pqPinConfirmed = spec.pqConfirmed,
        bitrateKbps = 0, compositorPref = 0, gamepadPref = gamepadPref,
        hdrEnabled = false, tenBitSdr = false, multiSliceOk = false, framePartsOk = false,
        audioChannels = 2, audioRateHz = 0, audioBits = 0, videoCodecs = 0, preferredCodec = 0,
        timeoutMs = if (unlocks) maxOf(spec.timeoutMs, UNLOCK_TIMEOUT_MS) else spec.timeoutMs,
        launch = spec.launch,
        // The host's approval-list / trust-store label for this device — the same user-set
        // device name the pairing dialogs offer for nativePair.
        deviceName = deviceName,
        // Tier-A pad audio: ask for the 0xD1 plane only when a setting would render it, so a
        // user with it off does not make the host provision endpoints it will never feed.
        padAudioOk = spec.settings.padHaptics || spec.settings.padSpeaker,
        keepHostAudio = false,
        // Which build, and which shell and path, opened this session — the host's
        // `handshake complete` `client=` field.
        dialer = "android $appVersion ${spec.dialer}",
        presetId = spec.preset?.id,
        presetName = spec.preset?.name,
        deliveryFlags = spec.deliveryFlags,
        profile = spec.profile,
    )
}

/** The native dial of [request] for [spec], off the main thread. Wipes [unlock]. */
private fun dialNative(spec: DialSpec, request: ConnectRequest, unlock: Unlock?): Long {
    if (!spec.promptsUnlock && unlock == null) return NativeBridge.nativeConnect(request.toJson(), spec.takeOver)
    try {
        return NativeBridge.nativeConnectWithUnlock(
            request.toJson(), spec.takeOver, spec.promptsUnlock || unlock != null, unlock?.kind ?: 0, unlock?.secret,
            unlock?.staySignedIn == true, unlock?.enrollAlg ?: 0, unlock?.enrollKey,
        )
    } finally {
        unlock?.wipe()
    }
}

/**
 * The one place [NativeBridge.nativeConnect] is assembled, for [JniHostNative]. A pad session
 * sends [dialRequest] as it is and reads no decoder and no display. For a stream it derives the mode
 * and view ([streamAsk]), the picture's size and its monitor's ([pictureSizeMm]), HDR and gamepad
 * settings the host needs from [spec]'s settings under its game overrides, keeps the codecs and
 * 10-bit a hardware decoder takes at that mode from one walk of the codec list
 * ([VideoDecoders.snapshot]), waits for the last session's close and the vendor key read, and
 * dials off the main thread. The dial cannot be interrupted, so it runs `NonCancellable`. [unlock]
 * crosses as byte arrays and is wiped when the native call returns. Returns the session handle, or
 * `0` on failure. Native gets "Low-latency audio" first: the dial's rate check opens an output.
 */
suspend fun connectToHost(context: Context, spec: DialSpec, unlock: Unlock? = null): Long {
    val settings = spec.settings.underHost(spec.overrides)
    NativeBridge.nativeSetLowLatencyAudio(settings.lowLatencyAudio)
    val said = dialRequest(
        // "Automatic" resolves to a concrete pad type from the connected controller's VID/PID.
        spec, Gamepad.resolvePref(settings.gamepad), deviceName(context), appVersion(context), unlocks = unlock != null,
    )
    if (spec.padOnly) {
        return withContext(Dispatchers.IO + NonCancellable) {
            SessionGate.awaitClosed()
            // DSCP marking: the controllers' datagrams take it as a stream's do.
            NativeBridge.nativeSetLowLatencyMode(settings.lowLatencyMode)
            dialNative(spec, said, unlock)
        }
    }
    val base = settings.effectiveMode(context)
    val (mode, view) = settings.streamAsk(base, spec.overrides) {
        val panel = nativeDisplayMode(context, secondScreen = settings.secondScreen)
        // Under Native or safe area a game's line count also stops at the decoder: the panel's
        // height in the base's shape, fitted as the base is.
        if (settings.width > 0 && settings.height > 0 || base.second <= 0) {
            panel
        } else {
            settings.decodable(Triple(panel.second * base.first / base.second, panel.second, panel.third))
        }
    }
    val (w, h, hz) = mode
    // The glass the picture lands on and the monitor around it, read once: the host sizes and
    // scales its display from them.
    val mm = pictureSizeMm(context, w to h, settings.videoFit, settings.secondScreen)
    // HDR only where the display shows it: else the host sends SDR, not PQ the panel mis-tone-maps.
    val hdrEnabled = settings.hdrOn(displayHdr(context, settings.secondScreen))
    // 10-bit on its own asks nothing of the PANEL: Main10 at BT.709 decodes and presents on an
    // ordinary display, and the compositor dithers what it cannot show. So this is the user's
    // setting alone, with no display probe — unlike HDR directly above it.
    val tenBitSdr = settings.tenBitSdr
    // The requested audio format as the two Hello fields — `0`/`0` for Standard, or for a muted
    // host-only session, which keeps the lossless capability bit OFF (see `audioFormatWire`). Sent
    // at every channel count: the host's frame ladder decides with the real datagram size in hand.
    val (audioRateHz, audioBits) =
        if (settings.audioOutput == AudioOutput.HOST) AUDIO_FORMAT_WIRE_UNSPECIFIED else settings.audioFormatWire()
    // NonCancellable: a cancelled withContext drops its result, and the dial cannot be
    // interrupted — the session would open with nobody to close it.
    return withContext(Dispatchers.IO + NonCancellable) {
        SessionGate.awaitClosed() // the last stream's close, which its screen handed off
        // Transport-level half of "Low-latency mode" (DSCP marking on the media sockets) —
        // must be applied before connect, since sockets are tagged at creation.
        NativeBridge.nativeSetLowLatencyMode(settings.lowLatencyMode)
        // A codec, and 10-bit, only where a hardware decoder takes them at this mode.
        val need = DecodeNeed(w, h, hz, hdrEnabled || tenBitSdr)
        val decoders = VideoDecoders.snapshot(need)
        val multiSlice = decoders.multiSliceTolerant
        val studioRange = decoders.needsStudioSdr
        val partialFrame = decoders.partialFrameCapable
        // Slice-progressive delivery: decoder truth AND the low-latency toggle — parts are part of
        // the fast pipeline, and the toggle's "off" is the conservative configuration throughout.
        val frameParts = settings.lowLatencyMode && partialFrame
        val decode = decoders.decode
        val codecBits = decode.codecBits
        // Automatic codec: "Automatic" prefers AV1 when its bit is set AND the device lacks
        // FEATURE_PartialFrame — a partial-frame device keeps HEVC, whose slice overlap AV1
        // cannot ride. The host honors the preference only inside the shared codec set. An
        // explicit user choice always wins.
        val preferredCodec = settings.preferredCodec().takeIf { it != 0 }
            ?: if (codecBits and 4 != 0 && !partialFrame) 4 else 0
        // The connect-time capability readout (`adb logcat -s pf.caps`): the P2 slice pipeline
        // is client-inert unless BOTH probes pass — this line says which decoder failed one.
        vendorKeys.await()
        val caps = decoders.capsReport() +
            " → multiSlice=$multiSlice parts=$frameParts studioRange=$studioRange" +
            " codecs=$codecBits tenBit=${decode.tenBit} prefer=$preferredCodec" +
            " (lowLatency=${settings.lowLatencyMode})"
        Log.i("pf.caps", caps)
        // `Log` never reaches a "Send logs" bundle; the ring does.
        runCatching {
            NativeBridge.nativeLogCaps(caps)
            NativeBridge.nativeLogCaps("decoders at ${w}x$h@$hz: ${decoders.census}")
        }
        val request = said.copy(
            width = w, height = h, refreshHz = hz,
            // Native's exact rate. Core drops it where an override moved the whole rate.
            refreshMilliHz = settings.effectiveRefreshMilliHz(context),
            viewWidth = view?.first ?: 0, viewHeight = view?.second ?: 0,
            // Zero is Automatic. Under PyroWave any other value is Fixed: the host ignores the
            // number and pins the player's quality.
            bitrateKbps = settings.bitrateKbps, compositorPref = settings.compositor,
            pyrowaveBppX100 = settings.pyrowaveBppX100(),
            hdrEnabled = hdrEnabled && decode.tenBit, tenBitSdr = tenBitSdr && decode.tenBit,
            multiSliceOk = multiSlice,
            framePartsOk = frameParts, studioRange = studioRange,
            audioChannels = settings.audioChannels,
            // The audio format this session asks for. Only ever a request: the host's own gate
            // may resolve it back to Opus, and the native side downgrades it first if AAudio on
            // this device will not open the rate — a rate the wire has committed to cannot be
            // rescued afterwards, so the fallback has to happen before the Hello.
            audioRateHz = audioRateHz, audioBits = audioBits,
            // What this device decodes (H.264 always; HEVC and AV1 when a hardware decoder fits) +
            // the soft codec preference (user choice, or the Automatic AV1 rule above) — the
            // host resolves the emitted codec from both.
            videoCodecs = codecBits, preferredCodec = preferredCodec,
            // The host taps its own default output rather than silencing it for the session.
            // Free to ask for — an older host just ignores it.
            keepHostAudio = settings.audioOutput != AudioOutput.CLIENT,
            // Only a mouse wears the host's pointer; without one the channel costs a Linux host
            // an encoder blend for nothing.
            clientCursor = settings.mouseMode == MouseMode.DESKTOP && hasPhysicalMouse(),
            videoFit = settings.videoFit,
            hostScreen = settings.hostScreen,
            displayWidthMm = mm?.size?.first ?: 0, displayHeightMm = mm?.size?.second ?: 0,
            monitorWidthMm = mm?.monitor?.first ?: 0, monitorHeightMm = mm?.monitor?.second ?: 0,
        )
        dialNative(spec, request, unlock)
    }
}
