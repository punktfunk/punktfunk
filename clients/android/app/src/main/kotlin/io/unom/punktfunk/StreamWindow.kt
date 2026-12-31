package io.unom.punktfunk

import android.app.GameManager
import android.app.GameState
import android.content.Context
import android.hardware.display.DisplayManager
import android.media.AudioManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Log
import android.view.Display
import android.view.MotionEvent
import android.view.View
import android.view.WindowManager
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import io.unom.punktfunk.kit.NativeBridge

/** Touch and mouse, sticks and triggers, captured mouse-look, captured touchpad. */
internal const val STREAM_UNBUFFERED_SOURCES = android.view.InputDevice.SOURCE_CLASS_POINTER or
    android.view.InputDevice.SOURCE_CLASS_JOYSTICK or
    android.view.InputDevice.SOURCE_CLASS_TRACKBALL or
    android.view.InputDevice.SOURCE_CLASS_POSITION

/**
 * Below API 30 there is no request for [STREAM_UNBUFFERED_SOURCES]: a touch gesture leaves the
 * vsync batch only when its down asks, from the window's touch dispatch. That covers fingers and
 * mouse-button drags; hover, sticks and the captured mouse stay batched there.
 */
internal fun View.unbufferGesture(ev: MotionEvent) {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R && ev.actionMasked == MotionEvent.ACTION_DOWN) {
        requestUnbufferedDispatch(ev)
    }
}

/** The display's modes at its current resolution, which is the one the user picked. */
internal fun Display.sameResolutionModes(): List<Display.Mode> {
    val current = mode
    return supportedModes.filter {
        it.physicalWidth == current.physicalWidth && it.physicalHeight == current.physicalHeight
    }
}

/** One row of a display's mode table, landscape. [hdr] counts its HDR types: API 34+, else 0. */
internal data class PanelMode(val id: Int, val width: Int, val height: Int, val hz: Float, val hdr: Int = 0)

/** 1 when [rate] is within a hertz of [hz], k when it is the integer multiple k ≥ 2, else 0. */
private fun rateFit(rate: Float, hz: Float): Int {
    // Rounded: 119.88 over 59.94 is 2, and a float division may land a hair under it.
    val k = kotlin.math.round(rate / hz).toInt().coerceAtLeast(1)
    return if (kotlin.math.abs(rate - hz * k) < 1f) k else 0
}

/**
 * The mode a [hz] stream of [size] runs at: the panel's own size when the stream is exactly that
 * and [current] renders below it, else [current]'s size. At that size, the rate within a hertz
 * that is nearest (59.94 for a 59.94 stream on a table that also lists 60), else the smallest
 * integer multiple (120 for a 60 stream: judder-free 2:1 pulldown), else the highest.
 *
 * With [tv] (a TV in low-latency mode, [current] the player's own mode), the pick keeps that size
 * when the size has a mode at the stream's rate or a multiple, else takes the smallest size that
 * covers the stream and has one ([tvStreamPin]). It skips modes with fewer HDR types than [current].
 */
internal fun pickStreamMode(
    modes: List<PanelMode>,
    current: PanelMode,
    hz: Float,
    size: Pair<Int, Int>?,
    tv: Boolean = false,
): PanelMode? {
    if (hz <= 0f) return null
    fun PanelMode.size() = width to height
    val own = current.size()
    val pool = if (tv) modes.filter { it.hdr >= current.hdr } else modes
    val fits = pool.filter { rateFit(it.hz, hz) > 0 }
    val at = when {
        !tv -> Resolutions.panelScreens(own, own, modes.map { it.size() }).first.takeIf { it == size } ?: own
        size == null || fits.any { it.size() == own } -> own
        else -> fits.filter { it.width >= size.first && it.height >= size.second }
            .minByOrNull { it.width.toLong() * it.height }?.size() ?: own
    }
    return pool.filter { it.size() == at }.minWithOrNull(
        compareBy(
            {
                when (rateFit(it.hz, hz)) {
                    1 -> 0 // the stream's rate — prefer nearest
                    0 -> 2 // no relation — prefer highest
                    else -> 1 // integer multiple — prefer smallest, then nearest
                }
            },
            {
                val k = rateFit(it.hz, hz)
                if (k == 0) -it.hz else k * 10f + kotlin.math.abs(it.hz - hz * k)
            },
        ),
    )
}

/**
 * The mode a TV in low-latency mode pins for a [hz] stream of [size]: the [pickStreamMode] answer
 * from the player's own mode [playerMode], when it has the stream's rate or a multiple and the
 * TV's frame-rate vote can't reach it. The vote never changes a TV's size, and where it reaches
 * only a seamless change ([MatchContentRate.SEAMLESS]) it reaches no other mode at all, so there a
 * [playerMode] that already fits the stream is kept. Null leaves the TV to the vote, and
 * [MatchContentRate.NEVER] always does: the player turned every switch off.
 */
internal fun tvStreamPin(
    modes: List<PanelMode>,
    playerMode: PanelMode,
    hz: Float,
    size: Pair<Int, Int>?,
    match: MatchContentRate,
): PanelMode? {
    if (match == MatchContentRate.NEVER) return null
    val seamlessOnly = match == MatchContentRate.SEAMLESS
    if (seamlessOnly && rateFit(playerMode.hz, hz) > 0) return null
    return pickStreamMode(modes, playerMode, hz, size, tv = true)?.takeIf {
        rateFit(it.hz, hz) > 0 && (
            it.width != playerMode.width || it.height != playerMode.height ||
                (seamlessOnly && it.id != playerMode.id)
            )
    }
}

/**
 * The mode a [hz] stream of [size] runs at, by [pickStreamMode] from the [live] mode. On a TV in
 * low-latency mode, [tvPlayer] is the player's mode id ([TvModePin.playerMode]), and the TV runs
 * at its pin or, without one, where the frame-rate vote leaves it: short of
 * [MatchContentRate.ALWAYS] at the player's mode. 0, or an id [modes] doesn't list, picks from [live].
 */
internal fun streamModeOf(
    modes: List<PanelMode>,
    live: PanelMode,
    hz: Float,
    size: Pair<Int, Int>?,
    tvPlayer: Int,
    match: MatchContentRate,
): PanelMode? {
    val playerMode = modes.firstOrNull { it.id == tvPlayer } ?: return pickStreamMode(modes, live, hz, size)
    if (match == MatchContentRate.ALWAYS) return pickStreamMode(modes, playerMode, hz, size, tv = true)
    return tvStreamPin(modes, playerMode, hz, size, match) ?: playerMode
}

/**
 * A TV stream's mode pin, and the player's own mode and [MatchContentRate] it decides from. A
 * session that starts while the TV still sits in the last session's pin decides from the mode
 * before that pin. The choice is read with each pin, so the presenter's seed agrees with it.
 */
internal class TvModePin {
    /** The mode id the player runs the TV at; 0 before the first TV stream. */
    var playerMode = 0
        private set

    /** The player's [MatchContentRate] at the last pin. */
    var match = MatchContentRate.SEAMLESS
        private set
    private var lastPin = 0

    /**
     * The pin under [match] for a session that starts at mode [live], or for a mode switch inside one,
     * where [live] is [playerMode]. [pinFor] maps the player's mode to a pin, 0 = none.
     */
    fun next(live: Int, match: MatchContentRate, pinFor: (Int) -> Int): Int {
        this.match = match
        if (live != lastPin) playerMode = live
        val pin = pinFor(playerMode)
        // The last pin is kept while the TV still sits in it, so the next session decides from the same mode.
        if (pin != 0 || live != lastPin) lastPin = pin
        return pin
    }
}

private fun Display.Mode.row() = PanelMode(
    modeId,
    maxOf(physicalWidth, physicalHeight),
    minOf(physicalWidth, physicalHeight),
    refreshRate,
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) supportedHdrTypes.size else 0,
)

/**
 * The player's "Match content frame rate" choice, and how far a TV's frame-rate vote moves its
 * mode under it: [NEVER] nowhere, [SEAMLESS] only within a seamless change, [ALWAYS] to any rate
 * at the TV's size.
 */
internal enum class MatchContentRate { NEVER, SEAMLESS, ALWAYS }

/** This device's [MatchContentRate]. Below API 31 there is no choice to read, and the vote is seamless. */
internal fun Context.matchContentRate(): MatchContentRate {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return MatchContentRate.SEAMLESS
    return when (getSystemService(DisplayManager::class.java)?.matchContentFrameRateUserPreference) {
        DisplayManager.MATCH_CONTENT_FRAMERATE_NEVER -> MatchContentRate.NEVER
        DisplayManager.MATCH_CONTENT_FRAMERATE_ALWAYS -> MatchContentRate.ALWAYS
        else -> MatchContentRate.SEAMLESS
    }
}

/**
 * [streamModeOf] on this display. [size] is the stream's, or null to stay at the current size.
 * [tvPlayer] is the player's mode id on a TV ([TvModePin.playerMode]), 0 elsewhere, and
 * [match] is that TV's [matchContentRate].
 */
internal fun Display.streamModeFor(
    hz: Float,
    size: Pair<Int, Int>? = null,
    tvPlayer: Int = 0,
    match: MatchContentRate = MatchContentRate.SEAMLESS,
): Display.Mode? {
    val rows = supportedModes.map { it.row() }
    val id = streamModeOf(rows, mode.row(), hz, size, tvPlayer, match)?.id ?: return null
    return supportedModes.firstOrNull { it.modeId == id }
}

/** [tvStreamPin] on this display from the player's mode id [playerMode]; null when the display lacks it. */
internal fun Display.tvPinFor(
    hz: Float,
    size: Pair<Int, Int>?,
    playerMode: Int,
    match: MatchContentRate,
): Display.Mode? {
    val rows = supportedModes.map { it.row() }
    val from = rows.firstOrNull { it.id == playerMode } ?: return null
    val id = tvStreamPin(rows, from, hz, size, match)?.id ?: return null
    return supportedModes.firstOrNull { it.modeId == id }
}

/**
 * The panel refresh a [hz] stream of [size] runs against on this display, from the mode TABLE:
 * `refreshRate` reports a per-uid frame-rate override (games get 60 on Android 15+), not the
 * panel. [tvPlayer] and [match] as in [streamModeFor]. `0` when unresolvable.
 */
internal fun Display.streamPanelFps(
    hz: Float,
    size: Pair<Int, Int>? = null,
    tvPlayer: Int = 0,
    match: MatchContentRate = MatchContentRate.SEAMLESS,
): Int = streamModeFor(hz, size, tvPlayer, match)?.refreshRate?.let { kotlin.math.round(it).toInt() } ?: 0

/**
 * The Wi-Fi locks of a session: BOTH of them, unconditionally. Without an effective lock, Wi-Fi
 * power save batches downlink delivery into beacon-interval clumps: late rumble, latency mush,
 * sawtoothing bitrate, and whole-frame loss when the AP's power-save buffer overflows.
 *  - FULL_LOW_LATENCY (API 29+) turns power save off and, where supported, the radio's
 *    low-latency mode on. It needs the app in front and the screen on, as in every session.
 *  - FULL_HIGH_PERF covers API 28 and, through API 33, keeps power save off when the
 *    low-latency lock lapses (background, screen off). API 34 serves it as FULL_LOW_LATENCY.
 * Non-reference-counted: one [acquire] and one [release].
 */
internal class SessionWifiLocks(context: Context) {
    private val locks: List<WifiManager.WifiLock> = run {
        val wm = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            ?: return@run emptyList()
        buildList {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                wm.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "punktfunk:stream-ll")
                    ?.let(::add)
            }
            @Suppress("DEPRECATION")
            wm.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "punktfunk:stream-hp")
                ?.let(::add)
        }.onEach { it.setReferenceCounted(false) }
    }

    /** Android enforces the WAKE_LOCK permission (manifest) here. A refusal is logged: silent, it
     *  would leave power save on unnoticed. */
    fun acquire() = locks.forEach { lock ->
        runCatching { lock.acquire() }.onFailure { e ->
            Log.w("punktfunk", "WifiLock acquire failed — power save stays ON: $lock", e)
        }
    }

    fun release() = locks.forEach { runCatching { if (it.isHeld) it.release() } }
}

/**
 * Everything a stream does to the activity's WINDOW, and how to put it back: the wake and Wi-Fi
 * locks, the Wi-Fi link log, the panel's refresh pin, HDMI ALLM, the Game Mode state, the
 * soft-keyboard and cutout modes, unbuffered input dispatch and the render-rate vote.
 *
 * It is one object because it is one obligation — every field below is a prior value captured on the
 * way in, and [detach] is the only thing that ever restores one. Held in [StreamScreen]'s session
 * `DisposableEffect`, whose lifetime it shares exactly.
 *
 * The order is load-bearing: [attach] runs before the session's input peripherals are built,
 * [takeInput] after, and [pinDisplay] then and at each new rate or size of the stream. Nothing here
 * reads Compose state or writes any, which is what lets it be a plain class.
 */
internal class StreamWindow(
    private val activity: MainActivity?,
    private val context: Context,
    /** The view hosting the composition — the one unbuffered dispatch and the vote apply to. */
    private val composeView: View,
    private val lowLatencyMode: Boolean,
    private val isTv: Boolean,
) {
    private val window = activity?.window
    private val controller = window?.let { WindowCompat.getInsetsController(it, it.decorView) }
    private val wifiManager =
        context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager

    private val wifiLocks = SessionWifiLocks(context)

    private val displayManager =
        context.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager

    /**
     * One `pf.display` line in the log ring per panel change for the stream's lifetime. `mode=` is
     * the panel's active mode, `render=` what this app is allowed: `mode=120 render=60` is a
     * per-uid frame-rate override, `mode=60` a real mode switch. Below Android 13 the native
     * presenter's period is the requested mode, so this line is the bundle's only witness of a
     * slower panel.
     *
     * A display arriving or leaving writes the whole list to the log ring instead ([logDisplays]).
     */
    private val displayListener = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(displayId: Int) = logDisplays("added $displayId")
        override fun onDisplayRemoved(displayId: Int) = logDisplays("removed $displayId")
        override fun onDisplayChanged(displayId: Int) = logPanel("changed")
    }

    /** The last panel line written; `onDisplayChanged` also fires for changes that keep the rate. */
    private var lastPanel = ""

    private fun logPanel(why: String) {
        val d = runCatching { activity?.display }.getOrNull() ?: return // API 30; hidden below
        val panel = "mode=${d.mode.refreshRate} render=${d.refreshRate}"
        if (panel == lastPanel) return
        lastPanel = panel
        runCatching { NativeBridge.nativeLogDisplay("panel $why $panel") }
    }

    /** Every display, into the "Send logs" bundle: which dual-screen shape this device reports. */
    private fun logDisplays(why: String) {
        val dm = displayManager ?: return
        runCatching { NativeBridge.nativeLogDisplay("displays $why: ${describeDisplays(context, dm)}") }
    }

    /**
     * The Wi-Fi link read once a second, logged through the native ring ([WifiLinkLog]) so a
     * field bundle can tell a radio problem from a stream one. Its own thread: `connectionInfo`
     * is a binder call, and the main thread is the stream's input path. Stops in [detach].
     */
    private val wifiLinkLog = WifiLinkLog()
    private val wifiThread = HandlerThread("pf-wifi-link").apply { start() }
    private val wifiHandler = Handler(wifiThread.looper)
    private val pollWifiLink = object : Runnable {
        override fun run() {
            val link = wifiManager?.readLink() ?: return
            wifiLinkLog.reason(link, SystemClock.elapsedRealtime())?.let { why ->
                runCatching {
                    NativeBridge.nativeLogWifiLink(
                        why, link.rssiDbm, link.txMbps, link.rxMbps, link.freqMhz, link.standard,
                    )
                }
            }
            wifiHandler.postDelayed(this, 1_000)
        }
    }

    private var priorSoftInput = WindowManager.LayoutParams.SOFT_INPUT_ADJUST_UNSPECIFIED
    private var priorCutout: Int? = null

    /**
     * Hold the screen awake, or hand it back to the device's own timeout. [attach] holds it;
     * the stream screen calls this as the keep-awake rule changes its answer.
     */
    fun holdAwake(hold: Boolean) {
        if (hold) {
            window?.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        } else {
            window?.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
    }

    /** Window state the stream wants from its first frame, before any peripheral exists. */
    fun attach() {
        window?.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        wifiLocks.acquire()
        wifiHandler.post(pollWifiLink)
        // HDMI Auto Low-Latency Mode: ask the display to drop its post-processing (game mode) —
        // the biggest panel-side latency win on the TV boxes. No-op where ALLM isn't supported. API
        // 30+. Only in low-latency mode.
        if (lowLatencyMode && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window?.setPreferMinimalPostProcessing(true)
        }
        // Game Mode state (API 33): a game is in play, so the OEM power HAL applies its game
        // profile (MediaTek sizes CPU clocks by it). Interruptible: a stream has no match to guard.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.getSystemService(GameManager::class.java)
                ?.setGameState(GameState(false, GameState.MODE_GAMEPLAY_INTERRUPTIBLE))
        }
        // System bars: NOT hidden here — App.kt owns hide/show (one owner; the AnimatedContent
        // handoff broke per-screen ownership, see the `immersive` effect there).
        // The soft keyboard (three-finger swipe up → KeyCaptureView) must OVERLAY the stream, never
        // pan/resize it — the video is a fixed-mode surface, not a document. Scoped to the stream;
        // the app's other screens keep the default for their text fields.
        priorSoftInput = window?.attributes?.softInputMode
            ?: WindowManager.LayoutParams.SOFT_INPUT_ADJUST_UNSPECIFIED
        window?.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING)
        // Draw under the display cutout, explicitly. Android 15's SDK-35 edge-to-edge enforcement
        // makes ALWAYS the immersive default, but pre-15 devices letterbox the notch as a dead
        // black bar unless asked — and the stream's own letterbox is black anyway, so the cutout
        // region can never show anything wrong.
        priorCutout = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window?.attributes?.layoutInDisplayCutoutMode
        } else {
            null
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window?.let { w ->
                w.attributes = w.attributes.apply {
                    layoutInDisplayCutoutMode =
                        WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                }
            }
        }
    }

    /** Pointer events off the vsync batch, and the panel, display and sound lines of the bundle. */
    fun takeInput() {
        // Moves are vsync-batched by default — up to a frame of input latency the stream
        // shouldn't pay. Unbuffered dispatch delivers them the moment the kernel does. A focus
        // change below this view recomputes its request, so [KeyCaptureView] holds one too.
        // Undone by passing 0 on the way out (API 30+).
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            composeView.requestUnbufferedDispatch(STREAM_UNBUFFERED_SOURCES)
        }
        displayManager?.registerDisplayListener(displayListener, null)
        logDisplays("at start")
        context.getSystemService(AudioManager::class.java)?.let { am ->
            runCatching { NativeBridge.nativeLogDisplay("sound outputs at start: ${describeSoundOutputs(am)}") }
        }
    }

    /** Whether [pinDisplay] ran: a later call follows a mode switch inside the session. */
    private var pinned = false

    /**
     * Pin the panel to the stream's refresh [hz] (exact / multiple), and to the panel's own size
     * when the stream's [size] is that ([pickStreamMode]). [hz] is exact, 59.94 where the host
     * delivers that, 0 = unknown; [size] is landscape, null when unknown. [detach] and leaving the
     * foreground drop the pin. The decoder's own `ANativeWindow_setFrameRate` hint still aligns
     * vsync, but it is advisory — some OEM refresh governors ignore it outright and would leave a
     * 120 Hz session on a 60/90 Hz panel. A TV's HDMI mode follows the native frame-rate vote, and
     * is pinned only in low-latency mode where that vote can't reach the mode
     * ([MainActivity.setTvStreamMode]).
     *
     * Also votes the app's render rate up, which the stream pays a frame of latency for otherwise.
     */
    fun pinDisplay(hz: Float, size: Pair<Int, Int>?) {
        if (isTv) {
            if (lowLatencyMode) activity?.setTvStreamMode(hz, size, again = pinned)
        } else {
            activity?.setStreamDisplayMode(hz, size)
        }
        pinned = true
        // Vote the app's RENDER rate up to the stream's (API 35+). The mode pin above governs the
        // panel, but the platform separately down-rates a quiet app's choreographer stream
        // (a non-animating UI reads as "normal" = 60), and 16.6 ms vsync callbacks on a 120 Hz
        // panel would pace the presenter at half rate. [detach] resets it.
        if (Build.VERSION.SDK_INT >= 35 && hz > 0f) {
            composeView.requestedFrameRate = hz
        }
        logPanel("pinned")
    }

    /** Put every prior value back, in the order the stream took them. */
    fun detach() {
        displayManager?.unregisterDisplayListener(displayListener)
        activity?.setConsoleHighRefreshRate(true) // back to the console UI's max refresh
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            composeView.requestUnbufferedDispatch(0) // back to ordinary batched dispatch
        }
        if (Build.VERSION.SDK_INT >= 35) {
            composeView.requestedFrameRate = View.REQUESTED_FRAME_RATE_CATEGORY_DEFAULT
        }
        controller?.hide(WindowInsetsCompat.Type.ime()) // drop any keyboard left showing
        window?.setSoftInputMode(priorSoftInput)
        priorCutout?.let { prior ->
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                window?.let { w ->
                    w.attributes = w.attributes.apply { layoutInDisplayCutoutMode = prior }
                }
            }
        }
        window?.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        if (lowLatencyMode && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window?.setPreferMinimalPostProcessing(false)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.getSystemService(GameManager::class.java)
                ?.setGameState(GameState(false, GameState.MODE_NONE))
        }
        wifiLocks.release()
        wifiThread.quitSafely()
    }
}

/**
 * Every sound output for the bundle: its `AudioDeviceInfo.TYPE_*` number, the
 * `AudioFormat.ENCODING_*` numbers and channel counts it takes, then the device's surround choice
 * (`AudioManager.ENCODED_SURROUND_OUTPUT_*`, API 32). An output's name stays out: a Bluetooth
 * headset carries the one its owner gave it.
 */
internal fun describeSoundOutputs(am: AudioManager): String {
    val outputs = am.getDevices(AudioManager.GET_DEVICES_OUTPUTS).joinToString(" | ") { d ->
        "type=${d.type} enc=${d.encodings.joinToString("/")} ch=${d.channelCounts.joinToString("/")}"
    }
    val surround = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S_V2) am.encodedSurroundMode else "?"
    return "$outputs surround=$surround"
}
