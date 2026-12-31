package io.unom.punktfunk

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbManager
import android.os.Build
import android.os.SystemClock
import android.text.InputType
import android.util.Log
import android.view.Display
import android.view.KeyEvent
import android.view.PointerIcon
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.movableContentOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.referentialEqualityPolicy
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import io.unom.punktfunk.R as AppR
import io.unom.punktfunk.kit.Gamepad
import io.unom.punktfunk.kit.GamepadRouter
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.PlayerNumbers
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.Shortcuts
import io.unom.punktfunk.kit.SlotId
import io.unom.punktfunk.kit.security.IdentityLoad
import io.unom.punktfunk.kit.security.IdentityStore
import io.unom.punktfunk.kit.security.KnownHostStore
import io.unom.punktfunk.kit.SessionAccess
import io.unom.punktfunk.kit.SessionEndClass
import io.unom.punktfunk.kit.VideoFit
import io.unom.punktfunk.models.ActiveSession
import io.unom.punktfunk.kit.say
import io.unom.punktfunk.kit.library.GameEnd
import io.unom.punktfunk.kit.library.LibraryClient
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * The immersive stream. Everything it reads about the session comes from [session] — the settings
 * the connect actually resolved (globals, or a preset's overrides on top of them) and the HOST's
 * clipboard decision — rather than from a fresh `SettingsStore` load, which could disagree with
 * the connect that produced this handle.
 */
@Composable
fun StreamScreen(
    session: ActiveSession,
    /** The hinge across the window ([rememberFoldHinge]), or null. */
    hinge: IntRect?,
    /** The session ended as a woken host not yet ready: dial it again; true when that is on its way. */
    wakeRedial: () -> Boolean = { false },
    /** Leaving the app is about to end the session; [onSessionEnded] follows. */
    onLeft: () -> Unit = {},
    /** The picture is on a screen you watch, so this window holds only the controls; or no longer. */
    onControlsOnly: (Boolean) -> Unit = {},
    onSessionEnded: (SessionEndClass) -> Unit,
) {
    val handle = session.handle
    val initialSettings = session.settings
    val context = LocalContext.current
    val activity = context as? MainActivity
    // The View hosting this composition — the one that receives the stream's touch/pointer events
    // (the gesture Box below is a Compose node inside it), so it is where unbuffered dispatch is
    // requested.
    val composeView = androidx.compose.ui.platform.LocalView.current
    val window = activity?.window
    // `[w, h, hz, milliHz]` as the stream runs now, known from the handshake. A mode switch moves
    // it at its first frame, off the composition, so [readMode] copies it here.
    var liveMode by remember(handle) {
        mutableStateOf(NativeBridge.nativeVideoSize(handle)?.takeIf { it.size >= 4 } ?: IntArray(4))
    }
    fun readMode() {
        NativeBridge.nativeVideoSize(handle)
            ?.takeIf { it.size >= 4 && !it.contentEquals(liveMode) }
            ?.let { liveMode = it }
    }
    // The rate to the millihertz: 59.94 where the host delivers the panel's 59.94 Hz. The mode pin
    // and the rate votes take this one, so a table with 59.94 and 60 lands on the first.
    fun streamRate() = liveMode[3] / 1000f
    // The size, landscape — a stream of the panel's own size pins the panel to it.
    fun streamSize() = liveMode.takeIf { it[0] > 0 && it[1] > 0 }
        ?.let { maxOf(it[0], it[1]) to minOf(it[0], it[1]) }

    // The session's access level (the per-client grants of design/per-client-access.md), the
    // courtesy mirror of what the host enforces: seeded from the Welcome's advert here, kept live
    // by the 1 Hz poll below (the host's AccessUpdate messages fold latest-wins into the native
    // state). Full control + permanent — the only state an old host or an old native lib ever
    // reports — gates nothing and draws nothing.
    val initialAccess = remember(handle) { NativeBridge.nativeAccessState(handle) }
    // The Compose state the session's peripherals write (see [StreamUi]). Seeded here, before any
    // source reads the host's touchpad: core answers that from the invert flag.
    val ui = remember(handle) {
        StreamUi(
            handle, initialAccess, initialSettings.statsVerbosity, initialSettings.invertScroll,
            readTouchpad = { HostTouchpad.read(handle) },
            initialMicMuted = MicMuteMemory.muted(context),
            keepMicMuted = { MicMuteMemory.keep(context, it) },
            readCapsSeq = { NativeBridge.nativeCapsSeq(handle) },
            readCaps = { HostCaps.read(handle) },
        ).also {
            it.seed()
            // Host only: the host plays, and the stream's mute control can bring this device in.
            if (initialSettings.audioOutput == AudioOutput.HOST) it.muteStream(true)
        }
    }

    LaunchedEffect(ui.micHint) {
        if (ui.micHint != null) {
            delay(1600)
            ui.micHint = null
        }
    }
    LaunchedEffect(ui.shortcutHint) {
        ui.shortcutHint?.let {
            // A host's sentence takes longer to read than a slot's state: 60 ms a letter.
            delay(maxOf(2000L, it.length * 60L))
            ui.shortcutHint = null
        }
    }
    LaunchedEffect(ui.motionHint) {
        if (ui.motionHint) {
            // Longer than the mic chord's 1.6 s: that one confirms something the user just did,
            // this one explains something they did not, in a sentence they have to read.
            delay(6000)
            ui.motionHint = false
        }
    }
    // The start-of-stream banner: what this session's shortcuts ARE, said once.
    val banner = rememberStartBanner(handle)
    // Live: the ring's Touch mode slot cycles the pick mid-stream (the gesture layer is keyed on
    // the mode, so a change applies from the next gesture — trap 2 in the design: never
    // mid-gesture). The pick survives a host that drops contacts for a while.
    var touchPick by remember(handle) { mutableStateOf(initialSettings.touchMode) }
    val touchMode by remember(handle) { derivedStateOf { effectiveTouchMode(touchPick, ui.caps.touch) } }
    val touchUnsupported = touchPick == TouchMode.TOUCH && !ui.caps.touch
    // The quick-action ring (design/touch-client-overlay.md §2), declared ahead of the pad
    // router that opens and drives it.
    val ring = remember(handle) { RingState() }
    // The held numbers the corner stack names; the board moves each second while one is held.
    var heldCards by remember { mutableStateOf(PlayerNumbers.board.held) }
    DisposableEffect(Unit) {
        val heard: (PlayerNumbers.Board) -> Unit = { heldCards = it.held }
        PlayerNumbers.listen(heard)
        onDispose { PlayerNumbers.unlisten(heard) }
    }
    var containerSize by remember { mutableStateOf(IntSize.Zero) }
    // How the picture fills the container, and the frame it places: the SurfaceView, the touch and
    // pen lanes and the mouse all map through this one placement (kit `VideoFit`).
    val videoFit = remember(handle) { VideoFit.fromName(initialSettings.videoFit) }
    val decodedSize by rememberDecodedSize(handle) {
        ui.followCaps()
        readMode()
    }
    val startLine by rememberStartLine(handle)
    fun videoFrame() = decodedSize?.let { VideoFrame(videoFit, it[0], it[1]) }
        ?: VideoFrame(videoFit, liveMode[0], liveMode[1])
    val haptics = rememberConsoleHaptics()
    val overlayCfg = remember(initialSettings.overlayActions) { OverlayConfig.parse(initialSettings.overlayActions) }
    // TV form factor (leanback): the frame-rate vote may switch a TV's mode non-seamlessly only in
    // low-latency mode, a phone/tablet's always (`DecodeOptions::force_rate_switch`).
    val isTv = remember { context.packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK) }
    val isChromeOs = remember { context.packageManager.hasSystemFeature("org.chromium.arc") }
    // Focus anchor the soft keyboard is summoned onto AND the pointer-capture grab target (a grab
    // needs a focusable view; captured-pointer events land on it). Declared before the effect
    // below so the capture callbacks can reach the view once it exists.
    var keyCapture by remember { mutableStateOf<KeyCaptureView?>(null) }

    // The video SurfaceView, hoisted for the same reason: the pointer paths built below map WINDOW
    // coordinates onto the picture, and with a letterboxed stream that rect is the video's, not the
    // panel's. Set when the view is created.
    var videoView by remember { mutableStateOf<SurfaceView?>(null) }

    // Video, audio and the mic, started and stopped with the video surface.
    val planes = remember(handle) {
        StreamPlanes(context, session, ui, isTv, isChromeOs, ::streamRate, ::streamSize)
    }

    // Everything that runs beside the picture for the session — the pad router and its chords,
    // the mouse and TV-remote pointers, clipboard, feedback, sensors, the USB captures.
    val peripherals = remember(handle) {
        StreamPeripherals(
            context, activity, session, ui, ring, haptics, isTv, planes::stopMic,
            keyCapture = { keyCapture },
            videoView = { videoView },
            containerSize = { containerSize },
            video = { videoFrame() },
            onSessionEnded = onSessionEnded,
        )
    }

    // The virtual controller (design §4), shown from the ring's `pad` slot, per session.
    var padShown by remember(handle) { mutableStateOf(false) }
    val virtualPad by rememberVirtualPad(handle, padShown, initialSettings, activity)
    var touchHint by remember { mutableStateOf(false) }
    LaunchedEffect(touchUnsupported) {
        touchHint = touchUnsupported
        if (touchHint) {
            delay(6000)
            touchHint = false
        }
    }
    // "Low-latency mode" master toggle, resolved once for the session. On (the default) enables the
    // fast pipeline — decoder ranking + vendor keys + thread boosts (native side), HDMI ALLM below,
    // game-tagged audio, and DSCP marking (applied earlier, at connect); off runs the same decode
    // loop and presenter with plain keys and no boosts, the per-device escape hatch.
    val lowLatencyMode = initialSettings.lowLatencyMode
    // A screen with fingers on it — the start banner may only name the three-finger stats tap on a
    // device that can perform it. A TV box has no touchscreen at all, and its remote is not one.
    val keyboard = remember { !isTv && hasPhysicalKeyboard() }
    val hasTouch = remember {
        context.packageManager.hasSystemFeature(PackageManager.FEATURE_TOUCHSCREEN)
    }
    PathChangeEffect(handle)
    // The companion panel (design/android-dual-screen.md): a second screen below the picture —
    // the lower half of a hinge with room for it, else a small second display — carries pages the
    // player flips between. Only while streaming; showing the pad brings its page forward.
    val density = LocalDensity.current
    var rootSize by remember { mutableStateOf(IntSize.Zero) }
    // The Second screen setting (off: a phone on a TV) keeps the pair from forming at all; a
    // half-open fold then still takes the pad alone.
    val secondScreen = initialSettings.secondScreen
    val fold = hinge?.let { foldSplit(it, rootSize) }
    val hingeCompanion = secondScreen && fold?.carriesCompanion(rootSize.height) == true
    val secondDisplay = rememberCompanionDisplay().takeIf { secondScreen && !hingeCompanion }
    // A screen you watch takes the picture and leaves this one the controls, or mirrors this one.
    val watching = remember(secondDisplay?.displayId) { secondDisplay?.let { watched(context, it) } == true }
    // Spanning the picture needs the ASurfaceControl presenter's second layer: API 29 up, never
    // ChromeOS. A static gate: an ASC init failure elsewhere leaves the second window dark,
    // which the pf-present log names.
    val spannable = remember { !isChromeOs && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q }
    // Which screen of the pair holds the picture — or both: the layout the player cycled to,
    // kept per second screen. A hinge's two halves are one display, so they share one key. A
    // two-screen console's launch starts spanned and leaves the memory alone.
    val screenKey = secondDisplay?.name ?: "hinge".takeIf { hingeCompanion }
    fun keptLayout(key: String): ScreenLayout =
        secondDisplay?.let { displayLayout(context, it) } ?: CompanionMemory.layout(context, key)
    var layoutPick by remember(screenKey) {
        mutableStateOf(
            when {
                screenKey == null -> ScreenLayout.PANEL
                spannable && !watching && twoScreenPlatform(session.launchHold?.game?.platform) -> ScreenLayout.SPANNED
                else -> keptLayout(screenKey)
            },
        )
    }
    val layoutsOffered = when {
        screenKey == null -> emptyList()
        watching -> ScreenLayout.forWatched
        spannable -> ScreenLayout.forHeld
        else -> ScreenLayout.forHeld - ScreenLayout.SPANNED
    }
    val layout = layoutPick.takeIf { it in layoutsOffered } ?: layoutsOffered.firstOrNull() ?: ScreenLayout.PANEL
    val spanned = layout == ScreenLayout.SPANNED
    // A mirrored screen is Android's to fill: no window goes there, and this screen is the whole stream.
    val companionDisplay = secondDisplay.takeIf { layout != ScreenLayout.MIRRORED }
    val companionUp = hingeCompanion || companionDisplay != null
    // With the picture on a screen you watch this window holds only the controls, so it may
    // turn. The virtual controller is a landscape layout and holds the window itself.
    val controlsOnly = layout == ScreenLayout.ON_WATCHED
    DisposableEffect(controlsOnly) {
        onControlsOnly(controlsOnly)
        onDispose {}
    }
    // The POINTER grant gates every touch capture layer: "don't capture what can't land".
    val pointerOk = ui.accessGrants and SessionAccess.POINTER != 0
    val companionPages = companionPages(
        pointerOk,
        padShown || activity?.gamepadRouter?.sendsEnabled() == true,
        keyboard = ui.accessGrants and SessionAccess.KEYBOARD != 0,
    )
    // A screen you watch makes this one the pointer first, until the player picks a page.
    var companionPick by remember(watching) {
        mutableStateOf(CompanionMemory.page(context, if (watching) CompanionPage.TRACKPAD else CompanionPage.STATS))
    }
    val companionPage = companionPick.takeIf { it in companionPages } ?: CompanionPage.STATS
    HoldLandscape("companion-pad", controlsOnly && companionPage == CompanionPage.PAD)
    // Black until touched: an OLED under a game then uses no power and can't burn in.
    var companionDark by remember { mutableStateOf(CompanionMemory.dark(context)) }
    fun darkenCompanion(dark: Boolean) {
        companionDark = dark
        CompanionMemory.keepDark(context, dark)
    }
    LaunchedEffect(padShown) {
        if (padShown) {
            companionPick = CompanionPage.PAD
            companionDark = false
        }
    }

    // The tier the HUD is polled at. `statsOn` gates the whole native pipeline: the per-frame
    // sampling (a hidden HUD costs one atomic load per frame) and the 1 s poll. With a companion
    // up the picture stays clear and the stats page is the only reader, never at Off. A 3-finger
    // tap or Select + X cycles `ui.statsVerbosity` live (Off → Compact → Normal → Detailed → Off).
    val hudTier = when {
        !companionUp -> ui.statsVerbosity
        companionPage != CompanionPage.STATS -> StatsVerbosity.OFF
        ui.statsVerbosity == StatsVerbosity.OFF -> StatsVerbosity.NORMAL
        else -> ui.statsVerbosity
    }
    val statsOn = hudTier != StatsVerbosity.OFF
    // The panel's graphs read the same windows as the lines; the view is remembered.
    val statsHistory = remember(handle) { StatsHistory() }
    BatteryEffect(handle, statsOn)
    val stats by rememberStats(session, statsOn, hudTier, statsHistory)
    var statsView by remember { mutableStateOf(CompanionMemory.statsView(context)) }

    // Host-gone watchdog and the live access level.
    SessionWatchEffect(handle, initialSettings.hostScreen, initialAccess, ui, peripherals, wakeRedial, onSessionEnded)

    // Everything this stream does to the window — wake/Wi-Fi locks, the refresh pin, ALLM, the
    // cutout and soft-keyboard modes — and the prior values it puts back.
    val streamWindow = remember(handle) {
        StreamWindow(activity, context, composeView, lowLatencyMode, isTv)
    }

    DisposableEffect(handle) {
        SessionGate.owner.attach(handle)
        streamWindow.attach()
        peripherals.start()
        streamWindow.takeInput()
        onDispose {
            peripherals.stop()
            streamWindow.detach()
            planes.dispose()
            // Closes an ended session only. A recreated activity's screen attaches to a live one.
            SessionGate.owner.detach(handle)
        }
    }
    // The panel's refresh pin and the rate votes, again at each rate or size a mode switch brings.
    DisposableEffect(handle, streamRate(), streamSize()) {
        streamWindow.pinDisplay(streamRate(), streamSize())
        videoView?.holder?.let(planes::voteRate)
        onDispose {}
    }

    // Frame mode (design/touchpad-passthrough.md §4): toward a host with a touchpad of its own,
    // Trackpad mode sends up to two fingers. Each read of the host's touchpad is a new decision;
    // the gesture layer takes it at the next gesture. Empty updates announce the surface when
    // frame mode starts and lift every contact when it ends, unless core no longer presents it.
    val touchpad = ui.touchpad
    val frames = remember(touchpad, pointerOk, touchMode) {
        if (touchpad.presents && hasTouch && pointerOk && touchMode == TouchMode.TRACKPAD) {
            NativeTouchpadFrames(handle, touchpad.taps, context.resources, peripherals::handBack)
        } else {
            null
        }
    }
    val liveFrames by rememberUpdatedState(frames)
    DisposableEffect(frames) {
        frames?.idle(containerSize.width, containerSize.height)
        onDispose { if (ui.touchpad.presents) frames?.idle(containerSize.width, containerSize.height) }
    }
    // The captured touchpad decides per gesture; a new decision also re-grabs and announces.
    LaunchedEffect(touchpad) { activity?.mouseForwarder?.touchpadChanged() }

    // The twist and the three-finger tap live in the pointer touch models only — passthrough gives
    // every finger to the host verbatim — and need a screen plus the POINTER grant.
    val gestures = hasTouch && touchMode != TouchMode.TOUCH && pointerOk
    // The shortcuts the start banner and Back's fallback read: this session's, live bindings.
    val shortcuts = remember(handle) { initialSettings.shortcutBindings() }
    val ringOpener = listOfNotNull(
        shortcuts.hint(Shortcuts.Action.Ring, Shortcuts.Device.PAD).takeIf { ui.padPresent },
        shortcuts.hint(Shortcuts.Action.Ring, Shortcuts.Device.KEYBOARD).takeIf { keyboard },
    ).firstOrNull()?.words(context.resources)
    // Settings can turn Back off, but only while another opener exists: the ring holds End stream.
    val backOpensRing = initialSettings.backOpensRing || !(ringOpener != null || gestures)
    val openRingCentred = { ring.openAt(Offset(containerSize.width / 2f, containerSize.height / 2f)) }
    // The quick-action ring (design/touch-client-overlay.md §2). Back opens it at the screen
    // centre instead of ending the session; "End stream" is a slot inside, behind a two-press arm.
    // Back never falls through: an edge swipe mid-game must not tear the session down. A system
    // Back raised by a Back key the stream took ([TakenBack]) does nothing here.
    BackHandler {
        when {
            activity?.takenBack?.skips() == true -> {}
            ring.committed -> ring.back()
            backOpensRing -> openRingCentred()
        }
    }
    val hostRecord = remember(session.hostId) {
        session.hostId?.let { id -> KnownHostStore(context).all().firstOrNull { it.id == id } }
    }
    val hostActions by rememberHostActions(handle, hostRecord)
    val streamedGame by rememberStreamedGame(handle, hostRecord, ring.committed)
    val scope = rememberCoroutineScope()

    // The background keep-alive (Settings › General). Off, the default, means leaving the app
    // ends the session. Never on a TV: the notification the End action lives on has nowhere to
    // appear there, so a held session would be one nothing outside the app could stop.
    val keepAliveSpan = keepAliveSpanMs(initialSettings, isTv)

    // Ends the session at once. A stopped activity runs no animation, so this screen's fade-out and
    // the disposal after it wait until the player is back, and the host streams until then.
    // Repeating is free: a stale handle makes every native call here a no-op, and the disposal runs
    // the same ones. `reason` decides where the app lands: `GAME_EXITED` returns a library launch
    // to its own shelf.
    fun endAway(deliberate: Boolean, reason: SessionEndClass = SessionEndClass.LOCAL) {
        if (deliberate) NativeBridge.nativeDisconnectQuit(handle) else NativeBridge.nativeClose(handle)
        StreamKeepAliveService.stop(context)
        onSessionEnded(reason)
    }

    KeepAliveEffects(
        session, hostRecord, keepAliveSpan, rememberModeLine(handle, liveMode, decodedSize), { ui.picking },
        { endAway(it) }, peripherals::setAway, onLeft,
    )

    // File sends, from the dial's Send files. Android's picker hands out content addresses, so
    // the app opens each file and the core reads the open descriptor.
    val sendHost = hostRecord?.name?.takeIf { it.isNotEmpty() } ?: stringResource(AppR.string.app_name)
    val filePicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { picked ->
        ui.picking = false
        if (picked.isNotEmpty()) {
            scope.launch {
                val opened = withContext(Dispatchers.IO) { FileSends.open(context.contentResolver, picked) }
                val send = opened?.let { NativeBridge.nativeSendFiles(handle, it) } ?: -1
                if (send >= 0) ui.sends += send
                // A session that ended under the picker says so itself.
                val said = if (opened == null) say(R.string.files_unreadable) else FileSends.progress(0, 1, sendHost)
                if (opened == null || send >= 0) ui.fileLine = said.words(context.resources)
            }
        }
    }
    LaunchedEffect(handle) {
        while (true) {
            delay(200)
            while (true) {
                val line = NativeBridge.nativeNextFile(handle) ?: break
                val event = FileSends.event(line, sendHost) ?: continue
                if (event.over) ui.sends -= event.send
                ui.fileLine = event.say.words(context.resources)
            }
        }
    }
    LaunchedEffect(ui.fileLine, ui.sends.isEmpty()) {
        if (ui.fileLine != null && ui.sends.isEmpty()) {
            delay(5000)
            ui.fileLine = null
        }
    }

    // "Keep screen awake": asked every few seconds, since with the setting off the answer
    // follows the player's input. With it on the answer never changes.
    LaunchedEffect(handle) {
        while (true) {
            ui.screenHeld = NativeBridge.nativeHoldsScreenAwake(handle, initialSettings.keepAwake)
            streamWindow.holdAwake(ui.screenHeld)
            delay(5_000)
        }
    }

    // Auto-engage pointer capture at stream start (setting on + a mouse actually present).
    // Delayed a beat: the grab needs window focus and the capture view attached.
    LaunchedEffect(handle) {
        delay(400)
        activity?.mouseForwarder?.engageFromStart()
    }

    // A hinge splits the stream (design §4.4): the picture keeps the upper half, the lower one the
    // companion panel, or the pad alone on a fold too shallow for the panel. The stream half is a
    // container like any other — the video fit, the gesture layer, the ring and the hints all
    // measure against it, so none of them knows a fold happened.
    var padSize by remember { mutableStateOf(IntSize.Zero) }
    val split = fold?.takeIf { hingeCompanion || (padShown && !companionUp) }
    // A line about something picked in the menu: on it while it is up, else over the picture.
    fun tellPick(line: String) {
        if (ring.committed) ring.hint = line else ui.shortcutHint = line
    }
    // The mode ask the host has not answered yet, followed until it has. Only a player's pick says
    // its refusal.
    var asked by remember(handle) { mutableStateOf<AskedMode?>(null) }
    LaunchedEffect(asked) {
        val ask = asked ?: return@LaunchedEffect
        val since = SystemClock.elapsedRealtime()
        var at = ModeAsk.WAITING
        while (at == ModeAsk.WAITING) {
            delay(100)
            readMode()
            val refused = NativeBridge.nativeModeRefusals(handle) != ask.refusals
            at = modeAsk(ask.mode, liveMode, refused, SystemClock.elapsedRealtime() - since)
        }
        if (at == ModeAsk.REFUSED && ask.picked) tellPick(context.getString(R.string.ring_mode_refused))
        asked = null
    }
    // Asks for a live mode switch, shown at [view] when the mode is larger, none clearing it; a
    // player's pick ([picked]) keeps the host's own view instead.
    // [milliHz] is the exact rate behind [hz], `hz * 1000` for a whole one. A second ask for the
    // mode on its way is none: the host refuses one that follows the last within half a second.
    fun switchMode(w: Int, h: Int, hz: Int, milliHz: Int, view: Pair<Int, Int>?, picked: Boolean = false) {
        val mode = intArrayOf(w, h, hz, milliHz)
        if (mode.contentEquals(asked?.mode)) return
        val (vw, vh) = if (picked) -1 to -1 else (view?.first ?: 0) to (view?.second ?: 0)
        val refusals = NativeBridge.nativeModeRefusals(handle)
        if (NativeBridge.nativeRequestMode(handle, w, h, hz, milliHz, vw, vh)) {
            asked = AskedMode(mode, refusals, picked)
        }
    }
    // A mode the player picked in the sheet this stream, which a swap never changes.
    var modePicked by remember(handle) { mutableStateOf(false) }

    /**
     * What Automatic resolves for layout [l] on this pair, and its view: the menu's own mode from
     * here on, asked when it differs from the one that runs or is asked for. It applies live where
     * the host takes the switch, else from the next connect, which resolves against the same
     * screen ([pictureDisplay]) and the kept layout ([pictureSpanned]). [moved] says a second
     * display came or went: the ask then also runs with none left, for this screen's own mode.
     */
    fun askModeFor(l: ScreenLayout, moved: Boolean = false) {
        val automatic = initialSettings.width <= 0 || initialSettings.height <= 0 || initialSettings.hz <= 0
        if ((secondDisplay == null && !moved) || modePicked || !automatic) return
        // The picture screen follows the KEPT layout, so a launch that spans over a kept swap
        // asks at the second screen's width; the next cycle sets it right.
        val base = initialSettings.effectiveMode(context, spanned = l == ScreenLayout.SPANNED)
        val (mode, view) = initialSettings.streamAsk(base, null) { base }
        val (w, h, hz) = mode
        // Native's exact rate, unless the ask landed on another whole one.
        val exact = initialSettings.effectiveRefreshMilliHz(context)
        val milliHz = if (wholeHz(exact) == hz) exact else hz * 1000
        val mine = intArrayOf(w, h, hz, milliHz)
        ring.nativeMode = mine
        if (!mine.contentEquals(asked?.mode ?: liveMode)) switchMode(w, h, hz, milliHz, view)
    }

    /** The pair's next layout, remembered, and the mode that goes with it. */
    fun cycleScreens() {
        val key = screenKey ?: return
        layoutPick = layout.next(layoutsOffered)
        CompanionMemory.keepLayout(context, key, layoutPick)
        runCatching { NativeBridge.nativeLogDisplay("screens: ${layoutPick.name.lowercase()} $key") }
        askModeFor(layoutPick)
    }
    // A layout the connect did not ask for — a two-screen console's launch — asks now. So does a
    // second display that comes or goes mid-stream: the picture may move, and its mode with it.
    val lastSecond = remember(handle) { intArrayOf(secondDisplay?.displayId ?: Display.INVALID_DISPLAY) }
    LaunchedEffect(handle, screenKey, secondDisplay?.displayId) {
        val id = secondDisplay?.displayId ?: Display.INVALID_DISPLAY
        val moved = id != lastSecond[0]
        lastSecond[0] = id
        if (moved || (screenKey != null && layout != keptLayout(screenKey))) askModeFor(layout, moved)
    }
    // The second display took no window: the picture comes back to this screen, for this stream.
    fun pictureHome() {
        layoutPick = if (watching) ScreenLayout.MIRRORED else ScreenLayout.PANEL
    }
    // The host changed what the session may do: the cursor channel follows, and a mode it
    // refused before is asked again ([askModeFor] asks nothing while the live mode matches).
    val seededCaps = remember(handle) { ui.capsSeq }
    LaunchedEffect(ui.capsSeq) {
        if (ui.capsSeq != seededCaps) {
            peripherals.followCursor()
            askModeFor(layout)
        }
    }
    // Which picture layers show: the second window's alone with the picture below on a second
    // display, both when it spans, else the activity's.
    LaunchedEffect(handle, layout, companionDisplay?.displayId) {
        NativeBridge.nativePictureShown(
            handle,
            when {
                spanned -> NativeBridge.PICTURE_FIRST or NativeBridge.PICTURE_SECOND
                layout.pictureOnSecond && companionDisplay != null -> NativeBridge.PICTURE_SECOND
                else -> NativeBridge.PICTURE_FIRST
            },
        )
    }
    // What the ring's slots and the companion's action tiles do this session.
    val ringActions = RingActions(
        endStream = { NativeBridge.nativeDisconnectQuit(handle); onSessionEnded(SessionEndClass.LOCAL) },
        disconnectLinger = { onSessionEnded(SessionEndClass.LOCAL) },
        touchMode = { touchMode },
        cycleTouchMode = {
            // Passthrough is skipped toward a host that drops contacts (§5.4).
            val order = if (ui.caps.touch) TouchMode.entries else TouchMode.entries - TouchMode.TOUCH
            touchPick = order[(order.indexOf(touchMode) + 1) % order.size]
        },
        keyboardGranted = { ui.accessGrants and SessionAccess.KEYBOARD != 0 },
        keyboard = { keyCapture?.setImeVisible(true) },
        textSupported = ui.caps.text,
        sendText = { NativeBridge.nativeSendText(handle, it) },
        stats = { ui.statsVerbosity },
        cycleStats = { ui.statsVerbosity = ui.statsVerbosity.next() },
        micAvailable = { ui.micRunning },
        micMuted = { ui.micMuted },
        toggleMic = { ui.mute(!ui.micMuted) },
        hostActions = { hostActions },
        invokeHost = { act ->
            hostRecord?.let { kh ->
                val label = act.text(context.resources)
                scope.launch {
                    val said = withContext(Dispatchers.IO) {
                        (IdentityStore(context).load() as? IdentityLoad.Ok)?.identity?.let { id ->
                            HostActions.invoke(id, kh.address, kh.effectiveMgmtPort, kh.pins, kh.name.ifBlank { kh.address }, act.id, label, kh.port)
                        } ?: say(R.string.hostcard_action_failed, label, say(R.string.android_lib_error_no_identity))
                    }
                    tellPick(said.words(context.resources))
                }
            }
        },
        sendShortcut = { sendChord(handle, it) },
        padAvailable = { activity?.gamepadRouter?.sendsEnabled() == true },
        padShown = { padShown },
        togglePad = { padShown = !padShown },
        tapPadButton = { bit -> activity?.gamepadRouter?.tapButton(bit) },
        pointerGranted = { ui.accessGrants and SessionAccess.POINTER != 0 },
        padMouseTarget = { padMouseTarget(ring, activity?.gamepadRouter) },
        padMouseMode = {
            NativeBridge.nativePadMouseMode(handle, padMouseTarget(ring, activity?.gamepadRouter))
        },
        cyclePadMouse = {
            NativeBridge.nativeCyclePadMouse(handle, padMouseTarget(ring, activity?.gamepadRouter))
        },
        audioMute = { ui.audioMute },
        audioMuteLabel = { ui.audioMuteLabel },
        toggleStreamMute = { ui.muteStream(!ui.streamMuted) },
        // A TV has no file picker to open.
        pickFiles = if (isTv) null else ({
            val gate = NativeBridge.nativeFileGate(handle)
            if (gate != FileSends.OK) {
                ui.fileLine = FileSends.refused(gate, sendHost).words(context.resources)
            } else {
                ui.picking = true
                runCatching { filePicker.launch(arrayOf("*/*")) }.onFailure { ui.picking = false }
            }
        }),
        sending = { ui.sends.isNotEmpty() },
        stopSending = { ui.sends.toList().forEach { NativeBridge.nativeCancelFiles(handle, it) } },
        scrollInverted = { ui.invertScroll },
        toggleScrollInversion = { ui.setScrollInverted(!ui.invertScroll) },
        streamedGame = { streamedGame },
        endGame = {
            val game = streamedGame
            val appId = game?.appId
            val kh = hostRecord
            if (game != null && appId != null && kh != null) {
                scope.launch {
                    val outcome = withContext(Dispatchers.IO) {
                        (IdentityStore(context).load() as? IdentityLoad.Ok)?.identity?.let { id ->
                            LibraryClient.endGame(id, kh.address, kh.effectiveMgmtPort, kh.pins, appId, kh.port)
                        } ?: GameEnd.Failed(say(R.string.android_lib_error_no_identity))
                    }
                    // Gone either way: leave as End stream does. A refusal keeps the stream.
                    if (outcome.gameGone) {
                        NativeBridge.nativeDisconnectQuit(handle)
                        onSessionEnded(SessionEndClass.LOCAL)
                    } else {
                        Toast.makeText(context, outcome.notice(game.title).words(context.resources), Toast.LENGTH_LONG).show()
                    }
                }
            }
        },
        currentMode = { liveMode },
        // The ring picks the host's mode itself, so a pick keeps the host's view.
        requestMode = { w, h, hz ->
            modePicked = true
            // The ring's own rate is the screen's, fraction and all; every other rate it offers
            // is whole hertz.
            val milliHz = ring.nativeMode?.takeIf { it[2] == hz }?.get(3) ?: (hz * 1000)
            switchMode(w, h, hz, milliHz, null, picked = true)
        },
        screenLayouts = { layoutsOffered },
        screenLayout = { layout },
        cycleScreens = ::cycleScreens,
        padType = { activity?.gamepadRouter?.padType ?: Gamepad.PREF_AUTO },
        padTypeAvailable = {
            activity?.gamepadRouter?.let { it.sendsEnabled() && it.takesPadType() } == true
        },
        // This stream only: the next one starts from the Controller type setting.
        cyclePadType = { activity?.gamepadRouter?.let { it.setPadType(nextPadType(it.padType)) } },
        pointerCapture = { hasPhysicalMouse() },
        toggleCapture = { activity?.mouseForwarder?.toggleCapture() },
        sheetHead = {
            statsHistory.version // a push recomposes
            SheetHead(
                title = streamedGame?.title ?: session.launchHold?.game?.title ?: "",
                host = hostRecord?.let { it.name.ifBlank { it.address } } ?: "",
                facts = pictureFacts(context, liveMode, statsHistory.latest.takeIf { statsOn }),
            )
        },
    )
    // A shortcut fires through this composition's ring actions, whichever is current.
    val shortcutArm = remember(handle) { ShortcutArm() }
    SideEffect {
        peripherals.onShortcut = { action, phase ->
            fireShortcut(action, phase, handle, ring, overlayCfg, ringActions, context, shortcutArm, openRingCentred) {
                ui.shortcutHint = it
            }
        }
    }
    // The summon rides a pointer gesture but TYPES, so it also needs the KEYBOARD grant
    // (dismissing is always allowed).
    val showKeyboard: (Boolean) -> Unit = { show ->
        if (!show || ui.accessGrants and SessionAccess.KEYBOARD != 0) keyCapture?.setImeVisible(show)
    }
    val companion: @Composable () -> Unit = {
        CompanionPanel(
            pages = companionPages,
            page = companionPage,
            onPage = { companionPick = it; CompanionMemory.keep(context, it) },
            dark = companionDark,
            onDark = ::darkenCompanion,
            header = PanelHeader(
                title = listOfNotNull(hostRecord?.name, streamedGame?.title ?: session.launchHold?.game?.title)
                    .joinToString(" · ").ifEmpty { "Punktfunk" },
                // The size that arrives: a host that scales sends less than its mode.
                detail = liveMode.takeIf { it[0] > 0 }
                    ?.let { m ->
                        val rate = hzLabel(m[3])
                        (decodedSize ?: m).let { "${it[0]}×${it[1]} · $rate Hz" }
                    }.orEmpty(),
            ),
            history = statsHistory,
            stats = stats.lines,
            statsView = statsView,
            onStatsView = { statsView = it; CompanionMemory.keepStatsView(context, it) },
            tier = hudTier,
            onTier = { ui.statsVerbosity = it },
            cfg = overlayCfg,
            actions = ringActions,
            haptics = haptics,
            keys = KeySink { vk, down, flags -> NativeBridge.nativeSendKey(handle, vk, down, flags) },
            trackpad = {
                streamTouchInput(
                    NativeTouchSink(handle, peripherals::handBack), null, ::videoFrame, trackpad = true,
                    onCycleStats = { ui.statsVerbosity = ui.statsVerbosity.next() },
                    onKeyboard = showKeyboard,
                    onDial = {},
                )
            },
            pad = { size -> PadHalf(virtualPad, overlayCfg.pad, size, haptics, openRingCentred) },
        )
    }
    // A safe-area mode asked the host for a picture narrower than the panel by the housing, so the
    // box it lands in is the window's live cutout-safe width: it follows a flip to the other
    // landscape. Left and right are physical sides, so an RTL layout cannot swap them.
    val safe = initialSettings.width == SAFE_AREA_MODE
    // A surface laid out at the frame's placement: MediaCodec scales whatever it decodes to fill
    // the Surface, so the SurfaceView carries the picture's shape, and native crops the source to
    // the part that stays visible (Crop to fill).
    fun videoRect(frameMap: FrameMap): Modifier = if (frameMap.isEmpty) {
        Modifier.fillMaxSize()
    } else {
        val place = frameMap.placement
        Modifier
            .offset { IntOffset(place.dstX, place.dstY) }
            .layout { measurable, _ ->
                val p = measurable.measure(Constraints.fixed(place.dstW, place.dstH))
                layout(place.dstW, place.dstH) { p.place(0, 0) }
            }
    }
    // The decoder's window: the activity's video SurfaceView, created once per stream. Movable
    // content, so the picture can take a hinge's lower half and come back without the surface —
    // and with it the decoder — being recreated.
    val videoSurface = remember(handle) {
        movableContentOf { frameMap: FrameMap ->
            LaunchedEffect(handle, frameMap) {
                val c = frameMap.sourceCrop()
                NativeBridge.nativeVideoSourceCrop(handle, c[0], c[1], c[2], c[3])
            }
            AndroidView(
                modifier = videoRect(frameMap),
                factory = { ctx ->
                    SurfaceView(ctx).apply {
                        videoView = this
                        holder.addCallback(object : SurfaceHolder.Callback {
                            override fun surfaceCreated(holder: SurfaceHolder) =
                                planes.surfaceCreated(holder, this@apply)

                            override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) =
                                planes.surfaceChanged(holder, this@apply)

                            override fun surfaceDestroyed(holder: SurfaceHolder) = planes.surfaceDestroyed()
                        })
                    }
                },
            )
        }
    }
    // The second picture window's surface, for the presenter's second layer (design §4): the
    // picture on a second display, or its lower half there or below a hinge.
    val pictureSurface: @Composable (FrameMap) -> Unit = { frameMap ->
        LaunchedEffect(handle, frameMap) {
            val c = frameMap.sourceCrop()
            NativeBridge.nativePictureCrop(handle, c[0], c[1], c[2], c[3])
        }
        PictureSurface(handle, videoRect(frameMap))
    }
    // The row the two screens split a spanned picture at: half for a second display (the mode
    // is two equal halves), the hinge's share of the panel on a fold.
    fun splitRow(): Int {
        val h = videoFrame().height
        val s = split?.takeIf { companionDisplay == null } ?: return h / 2
        val panel = (rootSize.height - s.hingePx).coerceAtLeast(1)
        return (h.toLong() * s.videoPx / panel).toInt().coerceIn(0, h)
    }
    // A fold's two halves share this window and its touch surface, so a pointer pressed in one
    // and dragged over the other maps through that half. A second display's halves do not.
    fun halves() = spannedHalves(videoFrame(), splitRow(), split?.takeIf { companionDisplay == null }, rootSize.height)
    fun upperFrame(): VideoFrame = if (spanned) halves().first else videoFrame()
    fun lowerFrame(): VideoFrame = halves().second
    // One pen lane per session, whichever box the pen is over (design/pen-tablet-input.md §7),
    // with the POINTER grant. It takes contacts only while the host offers a pen, and is not
    // keyed on that offer, so a finger mid-drag keeps its gesture. Its heartbeat keeps a still
    // stroke alive; cancelling it lifts the pen.
    val stylus = remember(handle, pointerOk) {
        if (pointerOk) {
            StylusStream { s, n -> NativeBridge.nativeSendPen(handle, s, n) }
        } else {
            null
        }
    }
    SideEffect { stylus?.offered = ui.caps.pen }
    if (stylus != null) LaunchedEffect(stylus) { stylus.heartbeatLoop() }
    /**
     * The picture in one box: [surface] at [frame]'s placement, the gesture layer over it, and
     * with [chrome] everything else drawn on it or read off it — the HUD and hints, the pad, the
     * ring. [frame] is the whole picture, or the half this box shows when it spans two screens;
     * the pointer handlers read the latest one, so a layout switch remaps a running stroke. The
     * box with the chrome is the one the mouse and the ring measure against.
     */
    val picture: @Composable (Modifier, () -> VideoFrame, @Composable (FrameMap) -> Unit, Boolean) -> Unit =
        { modifier, frame, surface, chrome ->
            var size by remember { mutableStateOf(IntSize.Zero) }
            // A pointer handler keeps the lambda it started with; this one reads the newest frame.
            val liveFrame = rememberLive(frame)
            Box(
                modifier = modifier
                    .then(
                        if (safe) {
                            Modifier.windowInsetsPadding(WindowInsets.displayCutout.only(WindowInsetsSides.Horizontal))
                        } else {
                            Modifier
                        },
                    )
                    .onSizeChanged {
                        size = it
                        if (chrome) containerSize = it
                    },
            ) {
                surface(frame().at(size))
                if (chrome) {
                    startLine?.let { OsdScaled { StartWait(it.asString(), Modifier.align(Alignment.Center)) } }
                    // Live stats HUD (FPS / throughput / capture→client latency), drawn over the video
                    // but BEFORE the transparent gesture layer below, so it shows through and never
                    // eats touches. A companion panel carries it instead.
                    val statsPanel = stats.panel.takeIf { !companionUp && statsOn }
                    val statsCorner = hudAlignment(initialSettings.hudPlacement)
                    if (statsPanel != null) {
                        val placement = Modifier.align(statsCorner).padding(12.dp)
                        OsdScaled { StatsOverlay(statsPanel, statsCorner, placement, initialSettings.statsScalePct / 100f) }
                    }
                    // The Access chip — what this session is allowed to do, said in the preset
                    // vocabulary ("Controller only · 1 h 58 m left"), shown while the stats HUD is on.
                    // It rides the stats tier rather than standing for the whole stream: a pill that
                    // never goes away is chrome you read as distraction. Full control with no expiry —
                    // every session against an old host, and most against a new one — shows NOTHING:
                    // the chip exists for the sessions where input silently not landing needs an
                    // explanation, not as new chrome on everyone's stream. TopEnd, in the shared pill
                    // family (TopStart is the HUD's, TopCentre the transient cues', BottomCentre the
                    // banner's).
                    val accessLevel = stringResource(SessionAccess.label(ui.accessGrants))
                    val accessChip = when {
                        ui.statsVerbosity == StatsVerbosity.OFF -> null
                        SessionAccess.normalizeLegacyFull(ui.accessGrants) and SessionAccess.ALL == SessionAccess.ALL &&
                            ui.accessRemaining == 0 -> null
                        ui.accessRemaining > 0 ->
                            "$accessLevel · " + if (ui.accessRemaining < 60) {
                                stringResource(R.string.grant_chip_ends_soon)
                            } else {
                                stringResource(R.string.grant_chip_ends, context.accessRemaining(ui.accessRemaining))
                            }
                        else -> accessLevel
                    }
                    // Same corner, stacked: the mute sentence and each held place stand whatever the
                    // stats tier, because a player who cannot hear, or whose controller dropped, is
                    // owed the reason. Top left while the stats panel holds the top right.
                    if (accessChip != null || ui.audioMuteLabel != null || heldCards.isNotEmpty()) {
                        val left = statsPanel != null && statsCorner == Alignment.TopEnd
                        OsdScaled {
                            Column(
                                Modifier.align(if (left) Alignment.TopStart else Alignment.TopEnd).padding(12.dp),
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                                horizontalAlignment = if (left) Alignment.Start else Alignment.End,
                            ) {
                                ui.audioMuteLabel?.let { AccessChip(stringResource(it)) }
                                accessChip?.let { AccessChip(it) }
                                heldCards.forEach { HeldNote(it) }
                            }
                        }
                    }
                    // "Hold to quit" hint while the gamepad exit chord is armed — the exit fires
                    // after a ~1 s hold, so without this cue a couch user reads the chord as
                    // broken. Purely visual; it sits above the video and below the gesture layer.
                    if (ui.exitArming) {
                        OsdScaled { ExitChordHint(Modifier.align(Alignment.TopCenter).padding(top = 16.dp)) }
                    }
                    // Remote-pointer mode hint — the remote's keys are remapped while it's on, so say so.
                    if (ui.remotePointerOn) {
                        OsdScaled { RemotePointerHint(Modifier.align(Alignment.TopCenter).padding(top = 16.dp)) }
                    }
                    // The exit hint (desktop parity): one line on how to leave with the input in hand,
                    // the pad chord when a controller is here. Without one, leaving is a slot in the
                    // quick-action dial, so the line names what opens it. Recomputed rather than
                    // captured: a pad can wake mid-hint. Above the video and below the gesture layer,
                    // so it never eats a touch.
                    //
                    // Bottom-centre, which MotionUnreachableHint also owns at t≈0. The hint YIELDS: the
                    // notice reports something broken about THIS session, the hint repeats every stream.
                    if (initialSettings.exitHint && banner.up && !ui.motionHint && !touchHint) OsdScaled {
                        // The pad's End stream hold, as the player bound it.
                        val exitHold = shortcuts.bindings.firstOrNull {
                            it.action == Shortcuts.Action.Slot(SlotId.EndStream) &&
                                it.trigger.device == Shortcuts.Device.PAD && it.trigger.hold
                        }?.trigger?.chord()
                        StreamStartBanner(
                            text = when {
                                ui.padPresent && exitHold != null -> stringResource(R.string.notice_exit_hold, exitHold)
                                backOpensRing -> stringResource(R.string.notice_ring_opens_keys, "Back")
                                gestures -> stringResource(R.string.notice_ring_twist)
                                else -> stringResource(R.string.notice_ring_opens_keys, ringOpener.orEmpty())
                            },
                            alpha = banner.alpha,
                            modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = 24.dp),
                        )
                    }
                }
                // Touch input per the Settings model: trackpad/direct-pointer mouse (the shared gesture
                // vocabulary), the same gestures with nothing sent (Off, so a miss beside the pad stays
                // put), or real multi-touch passthrough — see TouchInput.kt. Passthrough gets no
                // keyboard gesture: its fingers belong to the host verbatim (a swipe there may BE a
                // host-OS gesture), so intercepting three fingers would corrupt real multi-touch.
                // A stylus goes to the session's pen lane through its own pointer handler, beside the
                // finger one, in every touch mode.
                // The POINTER grant gates the whole touch/stylus capture layer — "don't capture what
                // can't land": ungranted, no gesture handler is installed at all (and no pen lane opens),
                // rather than fingers being read into events the host will drop. Keyed on the grant so an
                // AccessUpdate flipping it mid-session swaps the layer live.
                Box(
                    Modifier.fillMaxSize().then(
                        if (stylus != null) Modifier.pointerInput(stylus) { streamStylus(stylus, liveFrame) } else Modifier,
                    ).pointerInput(handle, touchMode, pointerOk) {
                        when {
                            !pointerOk -> {} // no capture — the Access chip is what says why
                            touchMode == TouchMode.TOUCH ->
                                streamTouchPassthrough(NativeTouchSink(handle), stylus, liveFrame)
                            else -> streamTouchInput(
                                if (touchMode == TouchMode.OFF) {
                                    DroppedTouchSink
                                } else {
                                    NativeTouchSink(handle, peripherals::handBack)
                                },
                                stylus,
                                liveFrame,
                                trackpad = touchMode != TouchMode.POINTER,
                                frames = { liveFrames },
                                onCycleStats = { ui.statsVerbosity = ui.statsVerbosity.next() },
                                onKeyboard = showKeyboard,
                                // The two-finger twist turns the quick-action ring, frame by frame.
                                onDial = { ev ->
                                    when (ev) {
                                        is DialEvent.Turn ->
                                            if (ring.turn(ev.progress, ev.clockwise, ev.x, ev.y)) haptics.tick()
                                        DialEvent.Commit -> { ring.commit(); haptics.confirm() }
                                        DialEvent.Cancel -> ring.cancel()
                                    }
                                },
                            )
                        }
                    },
                )
                if (chrome) {
                    // No standing mic element here: mute is a slot in the quick-action ring and the
                    // Select + Y chord, and the hint below is what confirms the toggle: a toggle
                    // that showed nothing at all would be indistinguishable from one that never
                    // registered.
                    // The virtual controller: above the gesture layer, so its controls take their
                    // fingers first and every other finger falls through; below the ring, whose scrim
                    // owns every finger while it is up. Composed only while shown (tenet 1) — and with
                    // a lower half or a companion panel it leaves this half entirely for that.
                    if (split == null && !companionUp) PadHalf(virtualPad, overlayCfg.pad, containerSize, haptics, openRingCentred)
                    // The ring, above the gesture layer so its buttons take the finger first. Composed
                    // only while open: a closed overlay costs nothing (tenet 1).
                    OsdScaled {
                        RingOverlay(
                            state = ring,
                            cfg = overlayCfg,
                            actions = ringActions,
                            containerSize = containerSize,
                            haptics = haptics,
                        )
                    }
                    ui.micHint?.let {
                        OsdScaled { MicChordHint(stringResource(it), Modifier.align(Alignment.TopCenter).padding(top = 16.dp)) }
                    }
                    // A shortcut's dimmed action says why; a danger one asks for its second press.
                    ui.shortcutHint?.let {
                        OsdScaled { MicChordHint(it, Modifier.align(Alignment.TopCenter).padding(top = 16.dp)) }
                    }
                    // Under the mic and shortcut lines, which come and go above it.
                    ui.fileLine?.let {
                        OsdScaled { MicChordHint(it, Modifier.align(Alignment.TopCenter).padding(top = 60.dp)) }
                    }
                    // Bottom, not top: this can coincide with a mic-chord confirmation or the exit cue,
                    // and a notice landing on top of one of those would cost the user both.
                    OsdScaled {
                        if (ui.motionHint) {
                            MotionUnreachableHint(Modifier.align(Alignment.BottomCenter).padding(bottom = 24.dp))
                        } else if (touchHint) {
                            TouchFallbackHint(Modifier.align(Alignment.BottomCenter).padding(bottom = 24.dp))
                        }
                    }
                }
            }
        }
    Box(Modifier.fillMaxSize().background(Color.Black).onSizeChanged { rootSize = it }) {
        StreamPointer(
            hidden = !ring.committed,
            host = ui.hostPointer,
            scale = videoFrame().at(containerSize).placement.let { minOf(it.scaleX, it.scaleY).toFloat() },
            Modifier.fillMaxSize(),
        )
        // Invisible 1-px focus anchor for the host-typing soft keyboard (three-finger swipe up in
        // the mouse modes) AND the pointer-capture grab target. It never draws or takes touches,
        // and it stays in the activity's window wherever the picture is: that window keeps focus.
        AndroidView(
            modifier = Modifier.size(1.dp),
            factory = { ctx ->
                KeyCaptureView(ctx).also { v ->
                    keyCapture = v
                    v.keyLatch = peripherals.keyLatch
                    v.setOnCapturedPointerListener { _, ev ->
                        (ctx as? MainActivity)?.mouseForwarder?.onCapturedPointer(ev) ?: false
                    }
                    v.preIme = { ev -> (ctx as? MainActivity)?.streamKey(ev) == true }
                }
            },
            // Real IME text path while the host types committed text (see KeyCaptureView).
            update = { it.textHandle = if (ui.caps.text) handle else 0L },
        )
        Column(Modifier.fillMaxSize()) {
            val upper = Modifier.fillMaxWidth().then(
                if (split != null) Modifier.height(with(density) { split.videoPx.toDp() }) else Modifier.weight(1f),
            )
            when {
                // The picture below on a second display: the decoder's window stays in this one,
                // hidden under the panel, so nothing restarts.
                layout.pictureOnSecond && companionDisplay != null -> Box(upper) {
                    videoSurface(VideoFrame(videoFit, 0, 0).at(IntSize.Zero))
                    // On a phone the panel stays clear of the camera cutout.
                    Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.displayCutout)) { companion() }
                }
                layout == ScreenLayout.SWAPPED -> Box(upper) { companion() }
                else -> picture(upper, ::upperFrame, videoSurface, true)
            }
            if (split != null) {
                // The hinge itself: nothing on a creased panel, a real strip on a two-panel device.
                Spacer(Modifier.height(with(density) { split.hingePx.toDp() }))
                Box(modifier = Modifier.fillMaxWidth().weight(1f).onSizeChanged { padSize = it }) {
                    when {
                        !hingeCompanion -> PadHalf(virtualPad, overlayCfg.pad, padSize, haptics, openRingCentred)
                        layout == ScreenLayout.SWAPPED -> picture(Modifier.fillMaxSize(), ::videoFrame, videoSurface, true)
                        spanned -> picture(Modifier.fillMaxSize(), ::lowerFrame, pictureSurface, false)
                        else -> companion()
                    }
                }
            }
            companionDisplay?.let {
                when (layout) {
                    ScreenLayout.SWAPPED, ScreenLayout.ON_WATCHED ->
                        CompanionOnDisplay(it, pictureHz = liveMode[2], lit = ui.screenHeld, onRefused = ::pictureHome) {
                            picture(Modifier.fillMaxSize(), ::videoFrame, pictureSurface, true)
                        }
                    // The lower half keeps the panel's own rate: it is the touch screen under a game.
                    ScreenLayout.SPANNED ->
                        CompanionOnDisplay(it, pictureHz = 0, lit = ui.screenHeld, onRefused = ::pictureHome) {
                            picture(Modifier.fillMaxSize(), ::lowerFrame, pictureSurface, false)
                        }
                    ScreenLayout.PANEL -> CompanionOnDisplay(it, content = companion)
                    ScreenLayout.MIRRORED -> {}
                }
            }
            // Last, so it covers everything: the launched title's poster until its game is up.
            var launchHold by remember(session) { mutableStateOf(session.launchHold) }
            launchHold?.let {
                LaunchHoldOverlay(
                    it,
                    handle,
                    startLine,
                    // Retry is the shelf the launch came off: ending as `GAME_EXITED` puts a library
                    // launch back on it, one press from the same tile.
                    onRetry = { endAway(true, SessionEndClass.GAME_EXITED) },
                    onShow = { launchHold = null },
                )
            }
            // The cover takes touches. Keys, the mouse and controllers go past it, so core holds
            // them back.
            SideEffect { NativeBridge.nativeSetInputMasked(handle, launchHold != null) }
        }
        // Over everything while the summoned keyboard is up. A TV's remote cannot reach its keys.
        if (!isTv && !overlayCfg.rowHidden && keyCapture?.imeShown == true) {
            KeyRow(
                overlayCfg.rowButtons, overlayCfg, ringActions, peripherals.keyLatch, haptics,
                onPress = { keyCapture?.settleIme() },
            ) { action, phase ->
                // The row is up only with the keyboard, so there the Keyboard action hides it.
                if (action == Shortcuts.Action.Slot(SlotId.Keyboard)) {
                    showKeyboard(false)
                } else {
                    fireShortcut(
                        action, phase, handle, ring, overlayCfg, ringActions, context, shortcutArm, openRingCentred,
                        confirmEndStream = true,
                    ) { ui.shortcutHint = it }
                }
            }
        }
    }
}

/**
 * The virtual controller wherever it is held: overlaid on the picture, alone on the lower half of a
 * fold, or on the companion's controller page. The wire pad itself lives in [rememberVirtualPad],
 * so moving the layer never makes the host see a controller reconnect.
 */
@Composable
private fun PadHalf(pad: GamepadRouter.ExternalPad?, cfg: PadConfig, size: IntSize, haptics: ConsoleHaptics, openRing: () -> Unit) {
    if (pad == null) return
    val ring by rememberUpdatedState(openRing)
    val sink = remember(pad) { PadSink(pad::button, pad::axis) { ring() } }
    VirtualPadLayer(cfg, size, sink, haptics)
}

/**
 * "This host doesn't accept touch" — shown briefly when the Touch (passthrough) model meets a host
 * whose injector drops contacts (no `HOST_CAP2_TOUCH`). The session runs the trackpad model
 * instead; without this line the user would see their setting silently ignored.
 */
@Composable
private fun TouchFallbackHint(modifier: Modifier = Modifier) {
    Text(
        stringResource(R.string.notice_touch_unsupported),
        modifier = modifier
            .background(Color.Black.copy(alpha = 0.55f), RoundedCornerShape(8.dp))
            .padding(horizontal = 14.dp, vertical = 8.dp),
        color = Color.White,
        fontSize = 15.sp,
    )
}

/**
 * Engage a USB capture on [dev], asking the user for access first when we don't already hold it.
 *
 * Returns the receiver left waiting on that grant — the caller unregisters it on teardown — or null
 * when [start] has already run, which is the common case: Android remembers a grant for as long as
 * the device stays attached, so the dialog appears once per plug-in and never mid-stream after that.
 *
 * Shared by the Steam Controller 2 and Sony captures, which differ only in the broadcast action,
 * the [requestCode] and the wording of the denial.
 */
internal fun requestUsbCapture(
    context: Context,
    dev: UsbDevice,
    action: String,
    /** Distinct per capture: PendingIntents with equal request codes and actions collide. */
    requestCode: Int,
    /** What the denial is called in the log — the pad the user just refused. */
    label: String,
    /** The user refused, or the device left while the dialog was up. */
    denied: () -> Unit = {},
    start: (UsbDevice) -> Unit,
): BroadcastReceiver? {
    val usb = context.getSystemService(Context.USB_SERVICE) as UsbManager
    if (usb.hasPermission(dev)) {
        start(dev)
        return null
    }
    val receiver = object : BroadcastReceiver() {
        override fun onReceive(c: Context?, intent: Intent?) {
            if (intent?.action != action) return
            val ok = intent.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false)
            if (ok) {
                start(dev)
            } else {
                Log.i("punktfunk", "$label USB permission denied")
                denied()
            }
        }
    }
    ContextCompat.registerReceiver(
        context, receiver, IntentFilter(action), ContextCompat.RECEIVER_NOT_EXPORTED,
    )
    usb.requestPermission(
        dev,
        PendingIntent.getBroadcast(
            context, requestCode,
            Intent(action).setPackage(context.packageName),
            // MUTABLE: the USB stack appends the grant extras to this intent.
            PendingIntent.FLAG_MUTABLE,
        ),
    )
    return receiver
}

/**
 * Transient confirmation that the mic chord (Select + Y) registered. Nothing else on screen says
 * *muted* or *un*muted, so this pill carries both — "did that press do anything?" is the whole
 * doubt a chord with no button under the finger creates. Same pill vocabulary as the other
 * in-stream cues; the caller clears it after a beat.
 */
@Composable
private fun MicChordHint(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        modifier = modifier
            .background(Color.Black.copy(alpha = 0.55f), RoundedCornerShape(8.dp))
            .padding(horizontal = 14.dp, vertical = 8.dp),
        color = Color.White,
        fontSize = 15.sp,
    )
}

/**
 * The black screen before the first picture, while the host names what it waits on: a spinner
 * and that line, as the launch hold draws its wait. TalkBack reads each new line once.
 */
@Composable
private fun StartWait(text: String, modifier: Modifier = Modifier) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically) {
        CircularProgressIndicator(Modifier.size(16.dp), color = Color.White, strokeWidth = 2.dp)
        Text(
            text,
            modifier = Modifier.padding(start = 9.dp).semantics { liveRegion = LiveRegionMode.Polite },
            color = Color.White,
            fontSize = 15.sp,
        )
    }
}

/**
 * The standing Access chip — the session's access level in the preset vocabulary, with the live
 * countdown when the grant expires ("Controller only · 1 h 58 m left"). Same pill family as the
 * other in-stream overlays, sized down a step because it stands for the whole session rather than
 * flashing a moment's confirmation. Only composed when there is something to say: a full-control
 * permanent session shows nothing at all.
 */
@Composable
private fun AccessChip(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        modifier = modifier
            .background(Color.Black.copy(alpha = 0.55f), RoundedCornerShape(8.dp))
            .padding(horizontal = 10.dp, vertical = 5.dp),
        color = Color.White,
        fontSize = 12.sp,
    )
}

/**
 * A held place in the corner stack: the player's tag, dimmed as a held card's is, and the line the
 * rules word with the time the place still waits. It goes when the controller is back or the hold
 * ends.
 */
@Composable
private fun HeldNote(card: PlayerNumbers.Card) {
    Row(
        Modifier
            .background(Color.Black.copy(alpha = 0.55f), RoundedCornerShape(8.dp))
            .padding(horizontal = 10.dp, vertical = 5.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        PlayerTag(card.number ?: 0, card.colour ?: android.graphics.Color.BLACK, Modifier.alpha(HELD_SHARE))
        Text(card.heldLine.orEmpty(), Modifier.padding(start = 6.dp), color = Color.White, fontSize = 12.sp)
    }
}

/** The share of its ink a held tag keeps, as the console's held card. */
private const val HELD_SHARE = 0.45f

/**
 * A player number as the console kit's `tag()` draws it: a square of the player's colour, its
 * corner 0.28 of the side, the number bold at 0.6 of it in black or white ([tagInkIsBlack]).
 */
@Composable
private fun PlayerTag(number: Int, argb: Int, modifier: Modifier = Modifier) {
    val side = 16.dp
    Box(
        modifier.size(side).background(Color(argb), RoundedCornerShape(side * 0.28f)),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            "$number",
            color = if (tagInkIsBlack(argb)) Color.Black else Color.White,
            fontSize = with(LocalDensity.current) { (side * 0.6f).toSp() },
            fontWeight = FontWeight.Bold,
        )
    }
}

/** Black ink on a light square, white on a dark one: the console's `Frame::on` rule. */
internal fun tagInkIsBlack(argb: Int): Boolean {
    val luma = 0.2126f * ((argb shr 16) and 0xFF) + 0.7152f * ((argb shr 8) and 0xFF) + 0.0722f * (argb and 0xFF)
    return luma / 255f > 0.55f
}

/**
 * "This pad's gyro can't reach the game" — shown briefly when a captured controller with motion
 * meets a session whose virtual pad has no motion plane (the X-Box classes have no gyro in their
 * HID contract, so every sample would be decoded and dropped host-side).
 *
 * It names the setting because that is the whole point: without it the player has a gyro that
 * silently does nothing and no way to tell that from a broken sensor. Not a control — the setting
 * applies from the next session, so offering to change it here would promise something this stream
 * cannot deliver. [GamepadRouter.onMotionUnreachable] raises it.
 */
@Composable
private fun MotionUnreachableHint(modifier: Modifier = Modifier) {
    Text(
        stringResource(R.string.notice_motion_unreachable),
        modifier = modifier
            .background(Color.Black.copy(alpha = 0.55f), RoundedCornerShape(8.dp))
            .padding(horizontal = 14.dp, vertical = 8.dp),
        color = Color.White,
        fontSize = 15.sp,
    )
}

/**
 * The "hold to quit" cue shown while the gamepad exit chord (by default Select + Start + L1 + R1)
 * is held. The chord does not quit on a quick press — the router fires it after a ~1 s hold — so
 * this confirms the press registered and tells the user to keep holding. Purely visual;
 * [GamepadRouter.onExitArmed] toggles its visibility.
 */
@Composable
private fun ExitChordHint(modifier: Modifier = Modifier) {
    Text(
        stringResource(R.string.notice_exit_arming),
        modifier = modifier
            .background(Color.Black.copy(alpha = 0.55f), RoundedCornerShape(8.dp))
            .padding(horizontal = 14.dp, vertical = 8.dp),
        color = Color.White,
        fontSize = 15.sp,
    )
}

/**
 * The remote-pointer mode cue: while active the remote's keys are remapped (D-pad glides the host
 * cursor, SELECT clicks), so the overlay both confirms the toggle and teaches the vocabulary.
 */
@Composable
private fun RemotePointerHint(modifier: Modifier = Modifier) {
    Text(
        stringResource(R.string.android_remote_pointer_hint, "SELECT", "play/pause"),
        modifier = modifier
            .background(Color.Black.copy(alpha = 0.55f), RoundedCornerShape(8.dp))
            .padding(horizontal = 14.dp, vertical = 8.dp),
        color = Color.White,
        fontSize = 15.sp,
    )
}

/**
 * The start-of-stream banner: the shortcuts this session actually has, in the same pill as every
 * other in-stream cue, shown once and then gone. The desktop console draws the identical thing
 * bottom-centre (`pf-console-ui/src/stream/` — six seconds with a 0.6 s fade), because a
 * stream owns the whole screen and answers to none of the device's usual gestures: without a line
 * saying how to get back out, the only discoverable exit is force-quitting the app.
 *
 * [text] and [alpha] are the caller's. Only it knows what this session HAS — a pad, a mic, a
 * touchscreen — and only it owns the timer, which is precisely what a screenshot wants to skip.
 * Purely visual: it sits below the gesture layer, takes no touches and is never clickable. Internal
 * so the screenshot scene can shoot the real pill instead of a copy of it that drifts.
 */
@Composable
internal fun StreamStartBanner(text: String, alpha: Float, modifier: Modifier = Modifier) {
    Text(
        text,
        // Alpha FIRST: the fade has to take the pill's backdrop with it, and everything after this
        // in the chain draws inside the layer it opens.
        modifier = modifier
            .alpha(alpha)
            .background(Color.Black.copy(alpha = 0.55f), RoundedCornerShape(8.dp))
            .padding(horizontal = 14.dp, vertical = 8.dp),
        color = Color.White,
        fontSize = 15.sp,
    )
}

/**
 * The mouse pointer over the stream: the host's shape while the client draws it ([host], at
 * [scale] view pixels per frame pixel), else hidden so the host's cursor in the picture is the
 * only one — or the system's while [hidden] is false (the ring).
 *
 * Android takes the icon of the deepest view under the mouse that has one. Compose's own view
 * keeps the icon a hovered text field left, which beats one on the window, and Compose rewrites
 * it at will. This empty view covers the whole stream from deeper than both.
 */
@Composable
internal fun StreamPointer(hidden: Boolean, host: HostShape?, scale: Float, modifier: Modifier = Modifier) {
    AndroidView(
        modifier = modifier,
        factory = { View(it) },
        update = { v ->
            v.pointerIcon =
                if (hidden) host?.icon(scale) ?: PointerIcon.getSystemIcon(v.context, PointerIcon.TYPE_NULL) else null
        },
    )
}

/**
 * Invisible focus anchor for typing on the host: the three-finger swipe summons the device IME
 * onto this view. Two IME models, picked by the host's capabilities:
 *  * **Text path** ([textHandle] set — the host advertised `HOST_CAP_TEXT_INPUT`): a real
 *    editable [HostTextConnection], so the IME gives autocorrect, gesture typing, non-Latin
 *    composition and emoji, all mirrored to the host as committed text + diffs.
 *  * **Fallback** (older host): `TYPE_NULL` puts the IME in "dumb keyboard" mode — raw
 *    [KeyEvent]s flow through `MainActivity.dispatchKeyEvent` → `Keymap.toVk` → the host, the
 *    exact path a hardware keyboard takes (with the IME-shift wrap documented there).
 *
 * Doubles as the pointer-capture grab target: a grab needs a focusable view, and captured-pointer
 * events are delivered to it (routed to [MouseForwarder.onCapturedPointer] via the listener the
 * stream screen installs).
 */
internal class KeyCaptureView(context: Context) : View(context) {
    init {
        isFocusable = true
        isFocusableInTouchMode = true
    }

    // A leaf keeps its unbuffered request; a ViewGroup's is recomputed whenever focus moves below
    // it. Pointer classes rise from any child, the rest through this view while it holds focus.
    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.R) {
            requestUnbufferedDispatch(STREAM_UNBUFFERED_SOURCES)
        }
    }

    override fun onDetachedFromWindow() {
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.R) {
            requestUnbufferedDispatch(0)
        }
        super.onDetachedFromWindow()
    }

    /**
     * The session handle while the host types committed text; `0` = VK-only fallback. A change
     * restarts a summoned keyboard on the other connection.
     */
    var textHandle: Long = 0L
        set(value) {
            if (field == value) return
            field = value
            if (imeShown) {
                (context.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager)?.restartInput(this)
            }
        }

    /** The session's latched modifiers, which typing on the text path goes under ([HostTextConnection]). */
    var keyLatch: KeyLatch? = null

    /**
     * Whether [setImeVisible] last showed the IME — for toggle-style callers (remote pointer) and
     * the key row. Compose state, so the row follows it.
     */
    var imeShown by mutableStateOf(false)
        private set

    override fun onCheckIsTextEditor(): Boolean = imeShown

    /**
     * The IME starts over on a fresh, empty connection, its composition left standing on the host
     * as typed. A key from outside the IME moves the host's caret, so the next diff must not reach
     * back past it.
     */
    fun settleIme() {
        if (!imeShown || textHandle == 0L) return
        (context.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager)?.restartInput(this)
    }

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        // Only an editor while the user has SUMMONED the keyboard (gesture / remote toggle).
        // This view holds focus for the whole stream (it's the capture anchor), and with an
        // always-live editable connection the IME counts input as active on it — TV IMEs then
        // pop their UI the moment a PHYSICAL keyboard key arrives. With no connection, hardware
        // typing stays on the raw dispatchKeyEvent → Keymap → wire path and no keyboard appears.
        if (!imeShown) return null
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_ENTER_ACTION
        return if (textHandle != 0L) {
            outAttrs.inputType = InputType.TYPE_CLASS_TEXT or
                InputType.TYPE_TEXT_FLAG_AUTO_CORRECT or InputType.TYPE_TEXT_FLAG_MULTI_LINE
            HostTextConnection(this, textHandle, keyLatch)
        } else {
            outAttrs.inputType = InputType.TYPE_NULL
            BaseInputConnection(this, false)
        }
    }

    fun setImeVisible(show: Boolean) {
        val imm = context.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
            ?: return
        imeShown = show
        if (show) {
            requestFocus()
            // The view may already be focused from a null-connection state — restart so the
            // framework re-queries onCreateInputConnection with the gate now open.
            imm.restartInput(this)
            imm.showSoftInput(this, 0)
        } else {
            imm.hideSoftInputFromWindow(windowToken, 0)
            imm.restartInput(this) // gate closed — drop the editable connection
        }
    }

    /** The stream's own key handling, run before the device IME sees a hardware key. */
    var preIme: ((KeyEvent) -> Boolean)? = null

    /**
     * Hardware keys reach the IME before any view, and a Korean IME answers 한/영 and 한자 itself
     * — so while the keyboard is not summoned the stream claims them first. Summoned, the IME is
     * in the loop on purpose (it composes for the text path) and keeps its first look.
     *
     * BACK while the summoned keyboard is up: the IME consumes it pre-IME to dismiss itself, so
     * [setImeVisible] never hears about it — sync the gate here or a stale `imeShown` leaves the
     * editable connection live and physical typing re-pops the keyboard.
     */
    override fun onKeyPreIme(keyCode: Int, event: KeyEvent): Boolean {
        if (!imeShown && preIme?.invoke(event) == true) return true
        if (keyCode == KeyEvent.KEYCODE_BACK && imeShown && event.action == KeyEvent.ACTION_UP) {
            imeShown = false
            (context.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager)
                ?.restartInput(this)
        }
        return super.onKeyPreIme(keyCode, event)
    }
}

/**
 * IME → host text bridge (the `HOST_CAP_TEXT_INPUT` path): a real **editable** connection, so
 * the IME runs its full machinery (autocorrect, gesture typing, non-Latin composition), mirrored
 * to the host as it happens. The one piece of host-side state tracked is *what the host currently
 * shows of the active composition* ([sentComposition]): composing updates send a common-prefix
 * diff (backspaces + the new suffix) so corrections materialize live on the host; a commit
 * settles it. [setComposingRegion] adopts already-committed text as the active composition
 * (autocorrect-revert / backspace-into-word flows), so the next update diffs against it instead
 * of retyping. Newlines become Enter taps; [deleteSurroundingText] becomes Backspace/Delete taps.
 *
 * Known approximation: diff lengths are counted in Unicode scalars, assuming one host Backspace
 * deletes one scalar — true for the composition text IMEs actually produce (emoji and other
 * multi-unit graphemes commit directly rather than composing).
 *
 * Committed text carries no modifiers. While [latch] holds one, what the IME types goes through
 * [KeyLatch.type] instead ([underLatch]).
 */
private class HostTextConnection(
    private val view: KeyCaptureView,
    private val handle: Long,
    private val latch: KeyLatch?,
) : BaseInputConnection(view, true) {
    /** What the host currently shows of the active composition ("" = none). */
    private var sentComposition = ""

    override fun commitText(text: CharSequence, newCursorPosition: Int): Boolean {
        if (underLatch(text)) return true
        retype(text.toString())
        sentComposition = ""
        val ok = super.commitText(text, newCursorPosition)
        trimEditable()
        return ok
    }

    override fun setComposingText(text: CharSequence, newCursorPosition: Int): Boolean {
        if (underLatch(text)) return true
        retype(text.toString())
        return super.setComposingText(text, newCursorPosition)
    }

    /**
     * [text] typed under a latched modifier goes as a key press, or as text once the latch is up.
     * The mirror never takes it and the IME starts over, so neither keeps a character the host
     * never showed. The row settled the IME at the latch, so [text] is this keystroke alone.
     */
    private fun underLatch(text: CharSequence): Boolean {
        val held = latch?.takeIf { it.latched.isNotEmpty() && text.isNotEmpty() } ?: return false
        held.type(text.toString(), ::sendText)
        view.settleIme()
        return true
    }

    override fun finishComposingText(): Boolean {
        // The composition text stands as committed — the host already shows it verbatim.
        sentComposition = ""
        return super.finishComposingText()
    }

    override fun setComposingRegion(start: Int, end: Int): Boolean {
        val e = editable
        if (e != null) {
            val a = start.coerceIn(0, e.length)
            val b = end.coerceIn(0, e.length)
            sentComposition = e.subSequence(minOf(a, b), maxOf(a, b)).toString()
        }
        return super.setComposingRegion(start, end)
    }

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
        repeat(beforeLength.coerceIn(0, MAX_TAPS)) { tapVk(VK_BACK) }
        repeat(afterLength.coerceIn(0, MAX_TAPS)) { tapVk(VK_DELETE) }
        return super.deleteSurroundingText(beforeLength, afterLength)
    }

    override fun performEditorAction(actionCode: Int): Boolean {
        tapVk(VK_RETURN)
        return true
    }

    /** Replace the host's view of the composition with [text] via a common-prefix diff. */
    private fun retype(text: String) {
        var common = sentComposition.commonPrefixWith(text)
        // Never split a surrogate pair mid-diff — back off to the pair boundary.
        if (common.isNotEmpty() && common.last().isHighSurrogate()) {
            common = common.dropLast(1)
        }
        val stale = sentComposition.substring(common.length)
        repeat(stale.codePointCount(0, stale.length).coerceAtMost(MAX_TAPS)) { tapVk(VK_BACK) }
        sendText(text.substring(common.length))
        sentComposition = text
    }

    /** Forward literal text, turning newlines into Enter taps (control chars never ride text). */
    private fun sendText(s: String) {
        var chunk = StringBuilder()
        for (ch in s) {
            if (ch == '\n') {
                if (chunk.isNotEmpty()) {
                    NativeBridge.nativeSendText(handle, chunk.toString())
                    chunk = StringBuilder()
                }
                tapVk(VK_RETURN)
            } else {
                chunk.append(ch)
            }
        }
        if (chunk.isNotEmpty()) NativeBridge.nativeSendText(handle, chunk.toString())
    }

    /** One key down and up: the next key for a latched modifier, which lets go after it. */
    private fun tapVk(vk: Int) {
        NativeBridge.nativeSendKey(handle, vk, true, 0)
        NativeBridge.nativeSendKey(handle, vk, false, 0)
        latch?.release()
    }

    /** Bound the mirror buffer: once nothing is composing, old text serves no purpose. */
    private fun trimEditable() {
        val e = editable ?: return
        if (getComposingSpanStart(e) == -1 && e.length > 4000) e.clear()
    }

    private companion object {
        const val VK_BACK = 0x08
        const val VK_RETURN = 0x0D
        const val VK_DELETE = 0x2E
        const val MAX_TAPS = 256
    }
}

/** The wire pads the controller-mouse toggle acts on: the ring's opener, else every open pad. */
private fun padMouseTarget(ring: RingState, router: GamepadRouter?): Int =
    ring.opener?.let { 1 shl it } ?: (router?.padMask() ?: 0)

/**
 * A lambda that calls the newest [f] this composition passed in, for a pointer handler that keeps
 * the lambda it started with. Two references to one local function are equal whatever they
 * captured, so the state compares by instance; an equality check would keep the first one.
 */
@Composable
internal fun <T> rememberLive(f: () -> T): () -> T {
    val latest = remember { mutableStateOf(f, referentialEqualityPolicy()) }
    latest.value = f
    return remember { { latest.value() } }
}
