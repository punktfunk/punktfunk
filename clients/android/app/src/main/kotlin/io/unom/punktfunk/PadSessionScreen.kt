package io.unom.punktfunk

import android.app.Activity
import android.view.View
import android.view.WindowManager
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.SportsEsports
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.LifecycleOwner
import io.unom.punktfunk.components.SCREEN_MARGIN
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.PlayerNumbers
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.Say
import io.unom.punktfunk.kit.SessionAccess
import io.unom.punktfunk.kit.SessionEndClass
import io.unom.punktfunk.kit.say
import io.unom.punktfunk.kit.security.KnownHostStore
import io.unom.punktfunk.models.ActiveSession
import kotlinx.coroutines.delay

/** How long a second Back leaves after the first. */
internal const val BACK_AGAIN_MS = 3_000L

/**
 * A pad session while it lasts: which host this device is a controller for, and how to leave. It
 * runs the session's controllers ([StreamPeripherals]), the host's sound while its switch is on
 * ([HostSound]), and nothing of a picture.
 *
 * Android hands a controller's input to the focused window alone, so out of sight the controllers
 * would stand still in the game. Leaving the app therefore ends the session, like Disconnect: on
 * purpose, and the host drops the controllers at once. A stop on the way to a recreated activity
 * is not leaving.
 */
@Composable
internal fun PadSessionScreen(session: ActiveSession, onEnded: (SessionEndClass) -> Unit) {
    val context = LocalContext.current
    val activity = context as? MainActivity
    val handle = session.handle
    val ended by rememberUpdatedState(onEnded)
    val sound = remember(handle) { HostSound.of(session, isTvDevice(context)) }
    val leave = {
        sound?.set(false)
        NativeBridge.nativeDisconnectQuit(handle)
        ended(SessionEndClass.LOCAL)
    }
    val hostName = remember(session.hostId) {
        session.hostId?.let { KnownHostStore(context).byId(it) }?.name.orEmpty()
    }
    val initialAccess = remember(handle) { NativeBridge.nativeAccessState(handle) }
    val ui = remember(handle) { StreamUi(handle, initialAccess, StatsVerbosity.OFF) }
    var capture by remember(handle) { mutableStateOf<KeyCaptureView?>(null) }
    val peripherals = remember(handle) {
        StreamPeripherals(context, activity, session, ui, keyCapture = { capture }, onSessionEnded = { ended(it) })
    }

    DisposableEffect(handle) {
        val wifi = SessionWifiLocks(context)
        SessionGate.owner.attach(handle)
        activity?.window?.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        wifi.acquire()
        peripherals.start()
        onDispose {
            // For the ends that don't pass through `leave`: the host's, and a controller's shortcut.
            sound?.set(false)
            peripherals.stop()
            wifi.release()
            activity?.window?.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            SessionGate.owner.detach(handle)
        }
    }
    PathChangeEffect(handle)
    DisposableEffect(handle) {
        val lifecycle = (context as? LifecycleOwner)?.lifecycle
        val away = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_STOP && (context as? Activity)?.isChangingConfigurations != true) {
                // The composition is paused from here, so its disposal comes too late to end the
                // sound or to give a wired pad back to Android for the next app.
                peripherals.setAway(true)
                leave()
            }
        }
        lifecycle?.addObserver(away)
        onDispose { lifecycle?.removeObserver(away) }
    }
    LaunchedEffect(handle) {
        // The view that holds focus keeps the sticks off the vsync batch ([KeyCaptureView]).
        capture?.requestFocus()
        var seen = initialAccess?.getOrNull(2) ?: 0
        while (true) {
            delay(1000)
            seen = followAccess(context, handle, ui, peripherals, seen)
            if (NativeBridge.nativeSessionEnded(handle)) {
                val end = SessionEndClass.fromNative(NativeBridge.nativeEndClass(handle))
                endedLine(context, handle, end)?.let { Toast.makeText(context, it, Toast.LENGTH_LONG).show() }
                ended(end)
                return@LaunchedEffect
            }
        }
    }
    LaunchedEffect(ui.motionHint) {
        if (ui.motionHint) {
            delay(6000)
            ui.motionHint = false
        }
    }

    val connected by rememberPadsConnected()
    val leaving = remember(handle) { session.settings.padSessionShortcuts().leaving() }
    PadSessionContent(
        headline = if (hostName.isEmpty()) say(R.string.hostcard_status_controller) else say(R.string.controller_connected, hostName),
        status = padSessionStatus(ui.accessGrants and SessionAccess.GAMEPAD != 0, connected, ui.exitArming, leaving),
        noMotion = ui.motionHint,
        sound = sound,
        skipsBack = { activity?.takenBack?.skips() == true },
        onLeave = leave,
    ) {
        // The focus and pointer-grab target, as in a stream: a controller's touchpad reports its
        // contacts only to a window that grabbed the pointer.
        AndroidView(
            modifier = Modifier.size(1.dp),
            factory = { ctx ->
                KeyCaptureView(ctx).also { v ->
                    capture = v
                    v.importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
                    v.setOnCapturedPointerListener { _, ev -> activity?.mouseForwarder?.onCapturedPointer(ev) ?: false }
                    v.preIme = { ev -> activity?.streamKey(ev) == true }
                }
            },
        )
    }
}

/** Whether a controller is connected, one a USB or Bluetooth capture has claimed included. Live. */
@Composable
private fun rememberPadsConnected(): State<Boolean> {
    fun any(board: PlayerNumbers.Board) = board.cards.any { it.pad != null }
    val connected = remember { mutableStateOf(any(PlayerNumbers.board)) }
    DisposableEffect(Unit) {
        val heard: (PlayerNumbers.Board) -> Unit = { connected.value = any(it) }
        PlayerNumbers.listen(heard)
        heard(PlayerNumbers.board)
        onDispose { PlayerNumbers.unlisten(heard) }
    }
    return connected
}

/**
 * [PadSessionScreen]'s words and its two ways out: Disconnect, and Back twice within
 * [BACK_AGAIN_MS]. A first Back only says so, so a stray one ends nobody's game. No dialog asks:
 * its window would take the controllers' input. [skipsBack] tells a Back that a controller's own
 * key raised. [sound] is null where the host sends none, and then there is no switch for it.
 */
@Composable
internal fun PadSessionContent(
    headline: Say,
    status: Say?,
    noMotion: Boolean,
    sound: HostSound?,
    skipsBack: () -> Boolean,
    onLeave: () -> Unit,
    anchor: @Composable () -> Unit = {},
) {
    var backAgain by remember { mutableStateOf(false) }
    LaunchedEffect(backAgain) {
        if (backAgain) {
            delay(BACK_AGAIN_MS)
            backAgain = false
        }
    }
    BackHandler {
        when {
            skipsBack() -> {}
            backAgain -> onLeave()
            else -> backAgain = true
        }
    }
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        anchor()
        Column(
            Modifier.fillMaxSize().safeArea().padding(SCREEN_MARGIN),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(16.dp, Alignment.CenterVertically),
        ) {
            // Large text on a phone held sideways scrolls; Disconnect stays in view.
            Column(
                Modifier.weight(1f, fill = false).widthIn(max = 560.dp).verticalScroll(rememberScrollState()),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Icon(
                    Icons.Filled.SportsEsports,
                    contentDescription = null,
                    Modifier.size(48.dp),
                    tint = MaterialTheme.colorScheme.primary,
                )
                Text(
                    headline.asString(),
                    Modifier.semantics { heading() },
                    style = MaterialTheme.typography.headlineSmall,
                    textAlign = TextAlign.Center,
                )
                val now = if (backAgain) say(R.string.android_controller_back_again) else status
                now?.let { Line(it.asString()) }
                Line(stringResource(if (noMotion) R.string.android_controller_no_motion else R.string.android_controller_keep_open))
                sound?.let { SoundRow(it) }
            }
            Button(onClick = onLeave) { Text(stringResource(R.string.common_disconnect)) }
        }
    }
}

/**
 * The switch for the host's sound, for a finger or a pointer. No key flips it, a controller's
 * least of all: it takes no focus, which stays with the view that reads the controllers.
 */
@Composable
private fun SoundRow(sound: HostSound) = Row(
    Modifier
        .widthIn(max = 360.dp)
        .fillMaxWidth()
        .focusProperties { canFocus = false }
        .toggleable(value = sound.on, role = Role.Switch, onValueChange = sound::set)
        .padding(vertical = 8.dp),
    verticalAlignment = Alignment.CenterVertically,
) {
    Column(Modifier.weight(1f).padding(end = 12.dp)) {
        Text(stringResource(R.string.controller_sound), style = MaterialTheme.typography.bodyLarge)
        Text(
            stringResource(R.string.controller_sound_hint),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
    Switch(checked = sound.on, onCheckedChange = null)
}

/** One line of [PadSessionContent]. A screen reader says it when it changes. */
@Composable
private fun Line(text: String) = Text(
    text,
    Modifier.semantics { liveRegion = LiveRegionMode.Polite },
    style = MaterialTheme.typography.bodyLarge,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    textAlign = TextAlign.Center,
)
