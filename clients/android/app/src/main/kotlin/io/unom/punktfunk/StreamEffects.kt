package io.unom.punktfunk

import android.app.Activity
import android.content.Context
import android.os.SystemClock
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.os.BatteryManager
import android.widget.Toast
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.LifecycleOwner
import io.unom.punktfunk.kit.Gamepad
import io.unom.punktfunk.kit.GamepadRouter
import io.unom.punktfunk.kit.HostText
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.Say
import io.unom.punktfunk.kit.SessionAccess
import io.unom.punktfunk.kit.SessionEndClass
import io.unom.punktfunk.kit.VideoDecoders
import io.unom.punktfunk.kit.startLine
import io.unom.punktfunk.kit.library.LibraryClient
import io.unom.punktfunk.kit.library.RunningGame
import io.unom.punktfunk.kit.security.IdentityLoad
import io.unom.punktfunk.kit.security.IdentityStore
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.R as AppR
import io.unom.punktfunk.models.ActiveSession
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlin.math.roundToInt

/**
 * The start-of-stream banner's two moments: [up] composes the pill at all, [alpha] runs it down
 * over the last 600 ms. A stream takes the whole screen and answers to none of the device's usual
 * gestures, so the banner says once how to get back out. The desktop console draws the same pill
 * for the same reason and as long (`EXIT_HINT` in `pf-console-ui/src/stream/mod.rs`, with the tail
 * `NOTICE_TAIL` of `theme/tokens.rs`).
 */
internal class StartBanner(up: State<Boolean>, alpha: State<Float>) {
    val up by up
    val alpha by alpha
}

@Composable
internal fun rememberStartBanner(handle: Long): StartBanner {
    val up = remember(handle) { mutableStateOf(true) }
    var fading by remember(handle) { mutableStateOf(false) }
    val alpha = animateFloatAsState(
        targetValue = if (fading) 0f else 1f,
        // Linear, like the desktop's (BANNER_S - age) / BANNER_FADE_S ramp — Compose's default
        // easing would hold near-opaque and then drop, which reads as a glitch rather than a fade.
        animationSpec = tween(600, easing = LinearEasing),
        label = "streamStartBanner",
    )
    LaunchedEffect(handle) {
        delay(5400) // 6 s − the 0.6 s tail: fully opaque until here, exactly as on the desktop
        fading = true
        delay(600)
        up.value = false // stop composing it once it is invisible
    }
    return StartBanner(up, alpha)
}

/**
 * The decoder's picture size once known: a host framing the picture for this device (a join, a
 * mirrored head) sends a size other than the mode, and the placement follows the frames.
 * [onPoll] runs on each 500 ms poll, for what else the stream re-reads at that pace.
 */
@Composable
internal fun rememberDecodedSize(handle: Long, onPoll: () -> Unit): State<IntArray?> {
    val size = remember(handle) { mutableStateOf<IntArray?>(null) }
    LaunchedEffect(handle) {
        while (true) {
            NativeBridge.nativeVideoDecodedSize(handle)
                ?.takeIf { it.size >= 2 && it[0] > 0 && it[1] > 0 && !it.contentEquals(size.value) }
                ?.let { size.value = it }
            onPoll()
            delay(500)
        }
    }
    return size
}

/**
 * What the host waits on before the first picture ([startLine]), polled until the decoder has a
 * picture, then null for good. Null too while the host names no stage.
 */
@Composable
internal fun rememberStartLine(handle: Long): State<Say?> {
    val line = remember(handle) { mutableStateOf<Say?>(null) }
    LaunchedEffect(handle) {
        while (NativeBridge.nativeVideoDecodedSize(handle) == null) {
            line.value = startLine(NativeBridge.nativeStartStatus(handle))
            // 100 ms ≈ 6 frames at 60 Hz: the longest the line stays over the first picture.
            delay(100)
        }
        line.value = null
    }
    return line
}

/**
 * The virtual controller's wire pad (design/touch-client-overlay.md §4). While [shown] it holds
 * one pad on the router, so the host sees one controller arrive and, on hide, one leave (§9).
 * Never toggled by the ring's own open and close (§8 trap 4). Its kind follows the Controller type
 * setting: Automatic is an Xbox 360 pad, or a DualSense when this phone's gyro is to speak for it
 * — a 360 has no motion plane.
 */
@Composable
internal fun rememberVirtualPad(
    handle: Long,
    shown: Boolean,
    settings: Settings,
    activity: MainActivity?,
): State<GamepadRouter.ExternalPad?> {
    val pad = remember(handle) { mutableStateOf<GamepadRouter.ExternalPad?>(null) }
    val kind = when {
        settings.gamepad != Gamepad.PREF_AUTO -> settings.gamepad
        settings.gyroOnPhone -> Gamepad.PREF_DUALSENSE
        else -> Gamepad.PREF_XBOX360
    }
    DisposableEffect(shown) {
        val ext = if (shown) {
            activity?.gamepadRouter?.openExternal(kind, ownMotion = false)
        } else {
            null
        }
        pad.value = ext
        onDispose {
            ext?.close()
            pad.value = null
        }
    }
    return pad
}

/** One second of the statistics: [panel] for the overlay, [lines] for the companion panel's text page. */
internal class StatsReadout(val panel: StatsPanel?, val lines: List<HudLine>) {
    companion object {
        val NONE = StatsReadout(null, emptyList())
    }
}

/**
 * The statistics, polled once a second while [statsOn], and the same windows as numbers pushed
 * into [history] for the companion panel's graphs. Enabling resets the native window and the
 * history, so a re-show never renders stale data; switching off drops the last window for the
 * same reason. [tier] is read at each poll, so a tier change never blanks the numbers.
 */
@Composable
internal fun rememberStats(
    session: ActiveSession,
    statsOn: Boolean,
    tier: StatsVerbosity,
    history: StatsHistory? = null,
): State<StatsReadout> {
    val handle = session.handle
    val context = LocalContext.current
    // The preset stands in the first line, and says so when the host set this game's stream.
    val preset = listOfNotNull(
        session.presetName,
        session.redial?.overrides?.let { context.getString(R.string.overlay_host_override) },
    ).joinToString(" · ").ifEmpty { null }
    val stats = remember { mutableStateOf(StatsReadout.NONE) }
    val pollTier by rememberUpdatedState(tier)
    LaunchedEffect(handle, statsOn) {
        NativeBridge.nativeSetVideoStatsEnabled(handle, statsOn)
        if (statsOn) {
            history?.clear()
            while (true) {
                delay(1000)
                // The panel's LIVE rate, re-read each poll: a governor that ignored the mode pin
                // leaves the panel below the stream, which the overlay names as a warning line.
                val display = runCatching { context.display }.getOrNull()
                val advanced = session.settings.advancedStats
                // The lines come first: that call closes the window the panel and the sample read.
                val lines = NativeBridge.nativeVideoStatsLines(
                    handle, pollTier.ordinal, advanced,
                    display?.refreshRate ?: 0f, display?.mode?.refreshRate ?: 0f,
                    preset,
                )
                val panel = lines?.let { NativeBridge.nativeVideoStatsPanel(handle, pollTier.ordinal, advanced) }
                stats.value = StatsReadout(decodeStatsPanel(panel), decodeHudLines(lines))
                if (history != null) StatsSample.of(NativeBridge.nativeVideoStatsSample(handle))?.let(history::push)
            }
        } else {
            stats.value = StatsReadout.NONE
        }
    }
    return stats
}

/** [percent] of a full charge, and whether external power feeds the device, also when it is full. */
internal data class DeviceCharge(val percent: Int, val onPower: Boolean)

/** The charge in Android's battery broadcast, or null on a device without a battery. */
internal fun deviceCharge(broadcast: Intent?): DeviceCharge? {
    val level = broadcast?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: return null
    val full = broadcast.getIntExtra(BatteryManager.EXTRA_SCALE, 0)
    if (level < 0 || full <= 0 || !broadcast.getBooleanExtra(BatteryManager.EXTRA_PRESENT, true)) return null
    val onPower = broadcast.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0
    return DeviceCharge((level * 100f / full).roundToInt(), onPower)
}

/** A charge that lasts an hour falls by less than one percent in it. */
private const val BATTERY_EVERY_MS = 30_000L

/**
 * Tells the statistics this device's charge while they are [shown], at once and then every
 * [BATTERY_EVERY_MS]. The broadcast is sticky: a null receiver reads the last one and registers
 * nothing.
 */
@Composable
internal fun BatteryEffect(handle: Long, shown: Boolean) {
    val context = LocalContext.current
    LaunchedEffect(handle, shown) {
        while (shown) {
            val charge = deviceCharge(context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED)))
            NativeBridge.nativeSetDeviceBattery(handle, charge?.percent ?: -1, charge?.onPower == true)
            delay(BATTERY_EVERY_MS)
        }
    }
}

/**
 * The 1 Hz session watch: the access level and its countdown, the operator's mute, and the end
 * of the session. At start it says once that the screen is another device's, else why the
 * preset's [hostScreen] was not applied ([DisplayTargets.startLine]). It also says once that a
 * device decoder stopped answering, and once that this device can't decode the stream's size:
 * when every decoder configuration at the live mode was refused, or when that mode shows no
 * picture and no hardware decoder takes its size ([VideoDecoders.sizeNoticeDue]).
 * A host that sleeps, crashes or drops off the network stops answering the QUIC keep-alive, and
 * the connection idle-times out (core's `DEFAULT_IDLE_TIMEOUT`). The moment the session is dead
 * this drops back to the menu, so the user can wake the host instead of being stranded on a
 * frozen picture. The keep-alive holds a merely quiet connection open, so this fires only on a
 * dead peer. The core's [SessionEndClass] says what the end tells the player ([endedLine]). Keyed
 * on [handle], so it stops the moment the screen goes (the handle is freed later, in onDispose).
 */
@Composable
internal fun SessionWatchEffect(
    handle: Long,
    hostScreen: String,
    initialAccess: IntArray?,
    ui: StreamUi,
    peripherals: StreamPeripherals,
    wakeRedial: () -> Boolean,
    onSessionEnded: (SessionEndClass) -> Unit,
) {
    val context = LocalContext.current
    LaunchedEffect(handle) {
        var lastAccessSeq = initialAccess?.getOrNull(2) ?: 0
        var decoderStuckShown = false
        var sizeNoticeShown = false
        // The no-picture state, codec and mode last checked: each change is checked once more.
        var sizeChecked: List<Any>? = null
        DisplayTargets.startLine(
            NativeBridge.nativeSharesScreen(handle),
            hostScreen,
            NativeBridge.nativeScreenRoleReason(handle),
            context.resources,
        )?.let { Toast.makeText(context, it, Toast.LENGTH_LONG).show() }
        while (true) {
            delay(1000)
            lastAccessSeq = followAccess(context, handle, ui, peripherals, lastAccessSeq)
            // The operator's per-session mute rides the control stream, so the badge learns it
            // on this tick. The local bit is in the same mask — the toggle writes it at once.
            ui.audioMute = NativeBridge.nativeAudioMute(handle)
            if (!decoderStuckShown && NativeBridge.nativeVideoDecoderStuck(handle)) {
                decoderStuckShown = true
                Toast.makeText(context, context.getString(R.string.notice_decoder_stuck), Toast.LENGTH_LONG).show()
            }
            val noPicture = if (sizeNoticeShown) 0 else NativeBridge.nativeVideoNoPicture(handle)
            if (noPicture != 0) {
                val mime = NativeBridge.nativeVideoMime(handle)
                val mode = NativeBridge.nativeVideoSize(handle)?.takeIf { it.size >= 3 }
                val asked = mode?.let { listOf(noPicture, mime, it[0], it[1], it[2]) }
                if (mode != null && asked != sizeChecked) {
                    sizeChecked = asked
                    val (w, h, hz) = mode
                    // A refused configuration is the decoder's own answer; a silent one needs the
                    // declared limits to name the size before the size is blamed.
                    sizeNoticeShown = noPicture == 2 || withContext(Dispatchers.IO) {
                        VideoDecoders.sizeNoticeDue(mime, w, h, hz)
                    }
                    if (sizeNoticeShown) {
                        Toast.makeText(context, context.getString(R.string.notice_size_too_large, w, h), Toast.LENGTH_LONG).show()
                    }
                }
            }
            if (NativeBridge.nativeSessionEnded(handle)) {
                val end = SessionEndClass.fromNative(NativeBridge.nativeEndClass(handle))
                // A woken host that refused before streaming is dialed again; that dial says why.
                if (end == SessionEndClass.REJECTED && wakeRedial()) return@LaunchedEffect
                // A lost link's redial says what happens next; this only says why the picture went.
                if (end == SessionEndClass.LOST) {
                    Toast.makeText(context, context.getString(R.string.notice_reconnecting), Toast.LENGTH_SHORT).show()
                } else {
                    endedLine(context, handle, end)?.let { Toast.makeText(context, it, Toast.LENGTH_LONG).show() }
                }
                onSessionEnded(end)
                return@LaunchedEffect
            }
        }
    }
}

/**
 * One look at the session's access: its grants into every gate that consults one, its time left
 * into [ui]. Answers the count of the host's access updates; [seen] is the count of the last look.
 */
internal fun followAccess(context: Context, handle: Long, ui: StreamUi, peripherals: StreamPeripherals, seen: Int): Int {
    val st = NativeBridge.nativeAccessState(handle) ?: return seen
    val grants = st.getOrNull(0) ?: SessionAccess.ALL
    if (grants != ui.accessGrants) {
        ui.accessGrants = grants
        peripherals.applyAccess(grants)
    }
    ui.accessRemaining = st.getOrNull(1) ?: 0
    val seq = st.getOrNull(2) ?: 0
    // A fresh AccessUpdate close to the deadline is the host's T−5 m / T−1 m courtesy warning —
    // surface it. Grant edits (and a warning's grant echo) otherwise just move the chip; a toast
    // per edit would be noise.
    if (seq != seen && ui.accessRemaining in 1..330) {
        val mins = (ui.accessRemaining + 30) / 60
        Toast.makeText(
            context,
            if (mins <= 1) {
                context.getString(R.string.grant_ends_soon)
            } else {
                context.getString(R.string.grant_ends_in, context.accessRemaining(ui.accessRemaining))
            },
            Toast.LENGTH_LONG,
        ).show()
    }
    return seq
}

/**
 * A roam: the default network or its addresses changed. The socket already follows it; the nudge
 * tells the host now instead of at the next datagram.
 */
@Composable
internal fun PathChangeEffect(handle: Long) {
    val context = LocalContext.current
    DisposableEffect(handle) {
        val cm = context.getSystemService(ConnectivityManager::class.java)
        val watch = object : ConnectivityManager.NetworkCallback() {
            override fun onLinkPropertiesChanged(network: Network, lp: LinkProperties) {
                NativeBridge.nativePathChanged(handle)
            }
        }
        runCatching { cm?.registerDefaultNetworkCallback(watch) }
        onDispose { runCatching { cm?.unregisterNetworkCallback(watch) } }
    }
}

/**
 * What the player is told when a session ends as [end]; null for a clean end, where leaving the
 * stream is the feedback. A typed close says the host's own sentence when it sent one, else its
 * token's message. Ask before [handle] is closed.
 */
internal fun endedLine(context: Context, handle: Long, end: SessionEndClass): String? = when (end) {
    SessionEndClass.UNKNOWN, SessionEndClass.LOCAL,
    SessionEndClass.GAME_EXITED, SessionEndClass.HOST_ENDED -> null
    SessionEndClass.HOST_ERROR -> context.getString(R.string.ended_host_error)
    SessionEndClass.LOST -> context.getString(R.string.ended_lost)
    SessionEndClass.ACCESS_EXPIRED, SessionEndClass.REJECTED ->
        HostText.message(NativeBridge.nativeEndRejectMessage(handle))?.words(context.resources)
            ?: context.getString(ConnectErrors.connectMessage(NativeBridge.nativeEndReject(handle), requestAccess = false))
}

/**
 * The host's actions, fetched at session start and every five minutes, never when the ring opens:
 * two of these buttons shut a machine down, and buttons that appear under a moving finger are a
 * hazard. Empty toward an older host, an unreachable one, one joined through an invite, or
 * without [host]'s record.
 */
@Composable
internal fun rememberHostActions(handle: Long, host: KnownHost?): State<List<HostActions.Action>> {
    val context = LocalContext.current
    val actions = remember(handle) { mutableStateOf<List<HostActions.Action>>(emptyList()) }
    LaunchedEffect(handle) {
        val kh = host ?: return@LaunchedEffect
        if (kh.fpHex.isEmpty() || kh.invite != null) return@LaunchedEffect
        val identity = withContext(Dispatchers.IO) {
            (IdentityStore(context).load() as? IdentityLoad.Ok)?.identity
        } ?: return@LaunchedEffect
        while (true) {
            actions.value = withContext(Dispatchers.IO) {
                HostActions.list(identity, kh.address, kh.effectiveMgmtPort, kh.pins, kh.port)
            }
            delay(300_000)
        }
    }
    return actions
}

/**
 * The game this device launched that this stream plays: the ring's End game. Read when the stream
 * starts and each time the ring opens ([ringOpen]); a failed read offers no End game, and
 * neither does a host joined through an invite, which has no address to ask at.
 */
@Composable
internal fun rememberStreamedGame(handle: Long, host: KnownHost?, ringOpen: Boolean): State<RunningGame?> {
    val context = LocalContext.current
    val game = remember(handle) { mutableStateOf<RunningGame?>(null) }
    LaunchedEffect(handle, ringOpen) {
        val kh = host ?: return@LaunchedEffect
        if (kh.fpHex.isEmpty() || kh.invite != null) return@LaunchedEffect
        val identity = withContext(Dispatchers.IO) {
            (IdentityStore(context).load() as? IdentityLoad.Ok)?.identity
        } ?: return@LaunchedEffect
        game.value = withContext(Dispatchers.IO) {
            LibraryClient.fetchRunning(
                kh.address, kh.effectiveMgmtPort, identity, kh.pins, kh.port,
            )
        }.firstOrNull { it.streamedHere }
    }
    return game
}

/**
 * The stream in one line for the keep-alive's notification: size, rate, codec. The size is
 * [decoded], [rememberDecodedSize]'s, once a picture arrives: a host that scales sends less than
 * its mode.
 */
@Composable
internal fun rememberModeLine(handle: Long, decoded: IntArray?): String = remember(handle, decoded) {
    val mode = NativeBridge.nativeVideoSize(handle)
    val size = decoded ?: mode
    val w = size?.getOrNull(0) ?: 0
    val h = size?.getOrNull(1) ?: 0
    val hz = mode?.getOrNull(2) ?: 0
    listOfNotNull(
        if (w > 0 && h > 0) "$w×$h" else null,
        if (hz > 0) "$hz Hz" else null,
        NativeBridge.nativeVideoCodecLabel(handle).takeIf { it.isNotEmpty() },
    ).joinToString(" · ")
}

/** A picker nobody comes back from holds the host for nobody. Five minutes finds a file. */
private const val PICK_HOLD_MS = 5 * 60_000L

/**
 * The background keep-alive (Settings › General): its ongoing notification, the leave-the-app
 * watch, and the away countdown. A null [keepAliveSpan] means leaving the app ends the session.
 * [modeLine] is [rememberModeLine]'s. [endAway] ends the session at once, without the
 * composition's disposal. [onLeft] runs before either end that leaving the app causes. [onAway]
 * hears at once that the stream left the screen, ending or not, and that it is back. While
 * [picking], the system's file picker covers the stream: that is not leaving, so the session
 * holds for [PICK_HOLD_MS] where the setting would end it.
 */
@Composable
internal fun KeepAliveEffects(
    session: ActiveSession,
    host: KnownHost?,
    keepAliveSpan: Long?,
    modeLine: String,
    picking: () -> Boolean,
    endAway: (deliberate: Boolean) -> Unit,
    onAway: (away: Boolean) -> Unit,
    onLeft: () -> Unit,
) {
    val handle = session.handle
    val context = LocalContext.current
    val keepAlive = keepAliveSpan != null
    // Set while the app is away from a session that holds.
    var countdown by remember(handle) { mutableStateOf<Job?>(null) }
    val startedAt = remember(handle) { System.currentTimeMillis() }
    val noteHost = host?.name?.takeIf { it.isNotEmpty() }
        ?: context.getString(AppR.string.app_name)
    val noteTitle = session.launchHold?.game?.title
    // Away, the notification counts down to [deadline] and names no size.
    fun note(deadline: Long?) = StreamNote(noteHost, noteTitle, modeLine, startedAt, deadline)

    // The notification goes up when the session starts: from Android 12 an app already in the
    // background may not start a foreground service, and without it the OS freezes the process,
    // audio and QUIC traffic with it. Its End action is the ring's, a deliberate quit.
    DisposableEffect(handle, keepAlive) {
        if (keepAlive) {
            StreamKeepAliveService.onEnd = {
                countdown?.cancel()
                countdown = null
                endAway(true)
            }
            StreamKeepAliveService.start(context, note(null))
        }
        onDispose {
            StreamKeepAliveService.onEnd = null
            StreamKeepAliveService.stop(context)
        }
    }

    // A return to the app, and a decoded size that lands after the post.
    LaunchedEffect(modeLine, countdown) {
        if (countdown == null) StreamKeepAliveService.update(context, note(null))
    }

    // Leaving the app (Home, task switch, screen off). Without the keep-alive this ends the session,
    // or the host holds it for nobody; not a quit, so the host lingers the display. A stop on the
    // way to a recreated activity is not leaving: the new one attaches to the same session.
    //
    // A dark screen draws no frame, so nothing recomposes: the end and the countdown both start here,
    // never from a keyed effect. The countdown is the session's whole remaining life: a host can't
    // tell a player who walked off from one who is watching.
    val scope = rememberCoroutineScope()
    DisposableEffect(handle, keepAliveSpan) {
        val lifecycle = (context as? LifecycleOwner)?.lifecycle
        val obs = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_STOP -> if ((context as? Activity)?.isChangingConfigurations != true) {
                    onAway(true)
                    val span = keepAliveSpan ?: PICK_HOLD_MS.takeIf { picking() }
                    if (span == null) {
                        onLeft()
                        endAway(false)
                    } else {
                        if (keepAliveSpan != null) {
                            StreamKeepAliveService.update(context, note(System.currentTimeMillis() + span))
                        }
                        // `delay` stands still while the device sleeps; the deadline does not.
                        val until = SystemClock.elapsedRealtime() + span
                        countdown = scope.launch {
                            while (true) {
                                val left = until - SystemClock.elapsedRealtime()
                                if (left <= 0) break
                                delay(left.coerceAtMost(1_000))
                            }
                            onLeft()
                            endAway(false)
                        }
                    }
                }
                Lifecycle.Event.ON_START -> if (countdown != null) {
                    countdown?.cancel()
                    countdown = null
                    onAway(false)
                }
                else -> {}
            }
        }
        lifecycle?.addObserver(obs)
        onDispose {
            lifecycle?.removeObserver(obs)
            countdown?.cancel()
        }
    }
}
