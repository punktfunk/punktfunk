package io.unom.punktfunk

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.hardware.input.InputManager
import android.hardware.usb.UsbManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyCharacterMap
import android.view.KeyEvent
import android.view.ViewConfiguration
import android.view.MotionEvent
import android.widget.Toast
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.systemBars
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.fragment.app.FragmentActivity
import io.unom.punktfunk.console.watchWhile
import io.unom.punktfunk.kit.DsBluetooth
import io.unom.punktfunk.kit.DsDevice
import io.unom.punktfunk.kit.Gamepad
import io.unom.punktfunk.kit.GamepadRouter
import io.unom.punktfunk.kit.Keymap
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.PlayerNumbers
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.RingNav
import io.unom.punktfunk.kit.Sc2BleLink
import io.unom.punktfunk.kit.Sc2Capture
import io.unom.punktfunk.kit.Sc2Device
import io.unom.punktfunk.kit.SessionAccess
import io.unom.punktfunk.kit.Shortcuts
import io.unom.punktfunk.kit.isExternalDevice
import io.unom.punktfunk.kit.ringNavForKey
import io.unom.punktfunk.kit.discovery.HostDiscovery
import io.unom.punktfunk.kit.link.DeepLinkResult
import io.unom.punktfunk.kit.link.DeepLinks
import io.unom.punktfunk.kit.link.HostResolution
import io.unom.punktfunk.kit.security.KnownHostStore
import kotlin.concurrent.thread

/** Broadcast action for the menu-time SC2 USB-permission grant (see [MainActivity.startSc2MenuNav]). */
private const val SC2_MENU_PERMISSION = "io.unom.punktfunk.SC2_MENU_USB_PERMISSION"

/** Request code for the Bluetooth grant (see [MainActivity.maybeAskBtPermission]). */
private const val REQ_BLUETOOTH = 0x5C2B

/** The saved-state key of [MainActivity.onSaveInstanceState]. */
private const val JOINING_LINK = "joining_link"
private const val ASKING_LINK = "asking_link"

/** Never ours, however modal the thing on screen is: the box's own volume and power. */
private val SYSTEM_KEYS = intArrayOf(
    KeyEvent.KEYCODE_VOLUME_UP,
    KeyEvent.KEYCODE_VOLUME_DOWN,
    KeyEvent.KEYCODE_VOLUME_MUTE,
    KeyEvent.KEYCODE_POWER,
)

/**
 * Keeps ONE window-insets reader alive for as long as the app's UI exists, so the menus coming
 * back from a stream are laid out against the current safe area.
 *
 * Compose attaches its `OnApplyWindowInsets` and `WindowInsetsAnimation` callbacks when the first
 * composable reads an inset, and removes them again when the last reader goes away
 * (`WindowInsetsHolder.increment/decrementAccessors`). [StreamScreen] reads no insets outside the
 * safe-area mode — it's a bare full-screen surface — so a stream drops the reader count to zero.
 *
 * A session that ends while the app is BACKGROUNDED (leaving the app ends it unless the keep-alive
 * holds it — see the ON_STOP observer in StreamEffects) restores the window — `show(systemBars())`,
 * releasing the landscape lock — on a stopped activity, while Compose has no listener attached.
 * When the menus recompose, `incrementAccessors` re-attaches and calls `requestApplyInsets`, but
 * no fresh dispatch reaches it after resume, so Compose keeps serving what it last saw: the
 * landscape, bars-hidden values.
 *
 * Reading an inset here holds the count above zero for the activity's whole life, so the listeners
 * survive the stream and every dispatch lands. It subscribes to no inset VALUE (only the holder
 * object), so it triggers no recomposition — the cost is one DisposableEffect.
 */
@Composable
private fun HoldWindowInsetsListeners() {
    // The read itself IS the registration (the accessor is scoped to this composable, which never
    // leaves the composition); `remember` is only what keeps it from being a value nobody uses.
    remember(WindowInsets.systemBars) {}
}

// A FragmentActivity: BiometricPrompt hosts the unlock key's sheet in a fragment of it.
class MainActivity : FragmentActivity() {
    /**
     * The active stream session handle (0 = not streaming). Set by [StreamScreen] while it's shown.
     * `dispatchKeyEvent` is the earliest key hook an app has — above Compose's focus system — so
     * hardware keys are forwarded regardless of which view holds focus; [KeyCaptureService] is
     * earlier still, and follows this handle and the window's focus.
     */
    var streamHandle: Long = 0L
        set(value) {
            // The stream takes a grab of its own, and hears of it only as a change.
            if (value != 0L && field == 0L) window.decorView.releasePointerCapture()
            field = value
            syncKeyCapture()
            menuPointer.sync()
        }

    /** The pointer grab while no stream runs. */
    private val menuPointer by lazy { MenuPointer(window.decorView) { streamHandle == 0L && hasWindowFocus() } }

    /** A controller with a touchpad came or left. */
    private val padDevices = object : InputManager.InputDeviceListener {
        override fun onInputDeviceAdded(deviceId: Int) = changed()
        override fun onInputDeviceRemoved(deviceId: Int) = changed()
        override fun onInputDeviceChanged(deviceId: Int) = changed()

        private fun changed() {
            menuPointer.sync()
            mouseForwarder?.padsChanged()
        }
    }

    /**
     * The session on [streamHandle] is a pad session: [PadSessionScreen] is up, not a picture. The
     * host gets the controllers. Every other key, click and touch is the screen's own.
     */
    var padSession = false

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        syncKeyCapture()
        if (hasFocus) mouseForwarder?.regrabForPad()
        menuPointer.sync()
    }

    /** The key-filtering service forwards to this window only while a stream has focus. Losing the
     *  stream or the focus stops the key repeat and drops the record of a taken Back key
     *  ([takenBack]), whose UP may never come. */
    private fun syncKeyCapture() {
        val focused = streamHandle != 0L && hasWindowFocus()
        if (!focused) {
            cancelKeyRepeat()
            takenBack.clear()
        }
        KeyCaptureService.stream = if (focused) ::streamKey else null
    }

    /**
     * Key repeat for the service path. Android synthesises repeats in the input dispatcher,
     * and a key the accessibility filter consumed never reaches it, so a held key sent one
     * DOWN. Armed only while the service is on; the dispatcher path repeats on its own.
     */
    private val keyRepeat = Handler(Looper.getMainLooper())
    private var repeatVk = 0

    private fun armKeyRepeat(handle: Long, vk: Int) {
        cancelKeyRepeat()
        repeatVk = vk
        val delay = ViewConfiguration.getKeyRepeatDelay().toLong()
        val tick = object : Runnable {
            override fun run() {
                if (streamHandle != handle || repeatVk != vk || !KeyCaptureService.running) return
                NativeBridge.nativeSendKey(handle, vk, true, 0)
                keyRepeat.postDelayed(this, delay)
            }
        }
        keyRepeat.postDelayed(tick, ViewConfiguration.getKeyRepeatTimeout().toLong())
    }

    private fun cancelKeyRepeat() {
        repeatVk = 0
        keyRepeat.removeCallbacksAndMessages(null)
    }

    /**
     * The active session's access-grant mask ([SessionAccess] bits) — set with [streamHandle] by
     * StreamScreen and kept live by its access poll; back to [SessionAccess.ALL] when the stream
     * leaves. Consulted only while streaming: the VK keyboard path below goes inert without
     * [SessionAccess.KEYBOARD] (the keys are consumed, not sent — the host would drop them, and
     * letting them fall through would drive Android navigation under a live stream). Courtesy
     * gating; the host enforces regardless.
     */
    var streamAccess: Int = SessionAccess.ALL

    /**
     * Multi-controller router for the active session (built/released by StreamScreen): assigns each
     * connected pad a stable wire index, threads it onto every event, declares/removes pads on
     * hot-plug, and routes rumble/HID feedback back by pad index. Null while not streaming.
     */
    var gamepadRouter: GamepadRouter? = null

    /**
     * One screen's claim on the pad while not streaming: its key/motion observers, consulted for
     * every event before the focus-navigation fallbacks below; a `true` return consumes the event.
     * Holders are the Skia console shell, the Controllers screen's input test and the Shortcuts
     * screen's chord capture.
     */
    class PadProbes(val key: (KeyEvent) -> Boolean, val motion: (MotionEvent) -> Boolean)

    /**
     * The pad-probe claims, a STACK — only the top entry sees events. A single last-writer-wins
     * slot loses the pad for good: a screen composed over the console shell (Controllers,
     * Shortcuts) would overwrite it, then null it on its way out, and the shell — whose install
     * effect has no reason to re-run — never gets it back. Pushing on install and removing BY
     * IDENTITY on dispose survives every ordering Compose produces (cross-fades compose both
     * screens at once, and dispose is not always LIFO): whatever leaves takes only its own entry,
     * and whatever is left on top resumes seeing the pad.
     */
    private val padProbes = mutableListOf<PadProbes>()

    fun pushPadProbes(p: PadProbes) { padProbes += p }
    fun removePadProbes(p: PadProbes) { padProbes.remove(p) }

    private val padKeyProbe: ((KeyEvent) -> Boolean)? get() = padProbes.lastOrNull()?.key
    private val padMotionProbe: ((MotionEvent) -> Boolean)? get() = padProbes.lastOrNull()?.motion

    /**
     * Physical-mouse forwarder for the active session (built/released by StreamScreen, like
     * [gamepadRouter]): uncaptured hover/click/wheel forwards as absolute cursor input, captured
     * ([android.view.View.requestPointerCapture]) raw deltas as relative mouse-look. The dispatch
     * overrides below route every SOURCE_MOUSE event here while streaming. Null while not streaming.
     */
    var mouseForwarder: MouseForwarder? = null

    /** The Back keys [streamKey] took and the mouse Back edges, which the ring's BackHandler skips. */
    val takenBack = TakenBack()

    /**
     * The quick-action ring's claim on the keyboard/remote — non-null exactly while the ring is up
     * (set from its open/close edge, beside the pad router's own mask). A pad reaches the ring
     * through [gamepadRouter]; every other device reaches it through here, which is what makes the
     * ring drivable from a TV remote.
     */
    var ringKeys: ((RingNav) -> Unit)? = null

    /**
     * The keyboard's shortcuts for the active session, read by [streamKey] before the ring's claim
     * on the keys. Null while not streaming.
     */
    var keyShortcuts: Shortcuts.Engine? = null
        set(value) {
            field = value
            hostKeys.clear()
        }

    /** What a fired keyboard shortcut does. Null while not streaming. */
    var fireShortcut: ((Shortcuts.Action, Shortcuts.Phase) -> Unit)? = null

    /** The key row's latched modifiers, which let go after a key [keyOn] lifts on the host. */
    internal var keyLatch: KeyLatch? = null

    /** Keys down on the host, by shortcut id: the VK each went down as, for a lift. */
    private val hostKeys = HashMap<Int, Int>()

    private val isTv by lazy { isTvDevice(this) }

    /** Who holds the window in landscape ([HoldLandscape]). With none, the device decides. */
    private val landscapeHolders = mutableSetOf<String>()

    fun holdLandscape(holder: String, hold: Boolean) {
        if (hold) landscapeHolders += holder else landscapeHolders -= holder
        val want = if (landscapeHolders.isEmpty()) {
            ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        } else {
            ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        }
        if (requestedOrientation != want) requestedOrientation = want
    }

    /**
     * TV remote-as-pointer for the active session (StreamScreen builds it on TV devices only):
     * hold SELECT to toggle, then the D-pad glides the host cursor. Consulted first for
     * non-gamepad keys while streaming. Null while not streaming or not a TV.
     */
    var remotePointer: RemotePointer? = null

    /**
     * Set by the stream's peripherals: follow the USB pads plugged in and out mid-stream. Called on
     * an attach, a detach and on resume, since the default handler's grant lands after the attach
     * broadcast.
     */
    var recaptureUsbPads: (() -> Unit)? = null

    /**
     * Set by [StreamScreen] to its disconnect action. The pad router's exit chord invokes it so a
     * couch user with no keyboard/Back can always leave a stream.
     */
    var requestStreamExit: (() -> Unit)? = null


    /**
     * The `InputDevice.id` of the controller driving the console UI, or 0 for none. A captured Steam
     * Controller has no id and counts as [KeyCharacterMap.VIRTUAL_KEYBOARD]. Menu haptics play on
     * this pad: a rumble out of the device you are not holding is worse than none.
     */
    var lastPadDeviceId by mutableIntStateOf(0)
        private set

    /**
     * A `punktfunk://` URL waiting to be routed — set from the VIEW intent that started (or
     * re-entered) this activity, cleared by whoever handles it. Compose observes it.
     *
     * Read in both [onCreate] and [onNewIntent]: `launchMode` is `singleTop`, so a link to the
     * running app arrives as a new intent on this instance. A link arriving while an earlier one
     * is still unhandled replaces it — the user's latest intent is the live one.
     */
    var pendingDeepLink by mutableStateOf<String?>(null)

    /** The last link this instance received, handled or not: [onSaveInstanceState] keeps it. */
    private var lastLink: String? = null

    /** The panel's highest-refresh display mode (0 = unknown/unsupported), resolved once at startup. */
    private var highRefreshModeId = 0

    /** That mode's refresh rate in Hz; 0 with [highRefreshModeId]. */
    private var highRefreshHz = 0f

    /**
     * Menu-time Steam Controller 2 capture (UI mode — no router): a captured SC2 never produces
     * ordinary gamepad events (lizard mode is kb/mouse; the claim removes even those), so this
     * drives the console UI directly from the parsed reports via [sc2NavKey]. Runs while the app
     * is foreground and NOT streaming; StreamScreen pauses it around its own stream-mode capture.
     * [sc2MenuActive] is observed by the console-UI gate ([rememberControllerConnected]) and the
     * Controllers screen.
     */
    private var sc2Menu: io.unom.punktfunk.kit.Sc2Capture? = null
    var sc2MenuActive by mutableStateOf(false)
        private set

    /** The captured Steam Controller while it is the pad driving the menu, else null. */
    internal val menuSteam: io.unom.punktfunk.kit.Sc2Capture?
        get() = sc2Menu?.takeIf { it.isActive && lastPadDeviceId == PlayerNumbers.MENU_STEAM_PAD }

    /**
     * The touch Controllers screen's input test, while it is on: the menu SC2's whole reading
     * goes here ([sc2TestState]) and its menu keys stay out ([sc2NavKey]).
     */
    internal var sc2TestSink: ((io.unom.punktfunk.console.ConsoleJson.PadTest) -> Unit)? = null

    /** A wired SC2 or Puck is plugged in — the console lists it before the capture grant lands. */
    var sc2UsbAttached by mutableStateOf(false)
        private set
    private var sc2Receiver: BroadcastReceiver? = null
    private var sc2PermissionAsked = false

    /** Bluetooth asked once this process — a denial must not re-prompt on every resume. */
    private var btPermissionAsked = false

    /** Sony-pad USB grant asked this attach — a deny doesn't re-nag until a fresh attach (or the
     *  Controllers screen's explicit button). */
    private var dsPermissionAsked = false

    /**
     * Compose focus hook for the SC2's synthetic D-pad (set by [onCreate]'s composition). A
     * synthetic KeyEvent dispatched from OUTSIDE the real input pipeline never reaches
     * ViewRootImpl's focus-navigation stage — the one that grants initial focus for a real
     * pad's first D-pad press — so on a phone in touch mode it lands on a focus-less window
     * and does nothing. `FocusManager.moveFocus` is the public API for exactly this.
     */
    private var sc2MoveFocus: ((androidx.compose.ui.focus.FocusDirection) -> Boolean)? = null

    /** Only for settings that ask for lossless surround, since it takes the TV's surround output. */
    private fun testSurroundAtStart() {
        val s = SettingsStore(this).load()
        if (s.audioChannels <= 2 || s.audioFormatWire() == AUDIO_FORMAT_WIRE_UNSPECIFIED) return
        val isTv = packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK)
        NativeBridge.nativeTestSurround(s.audioChannels, s.lowLatencyMode, isTv)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        CrashLog.install(applicationContext)
        super.onCreate(savedInstanceState)
        // A URL may never preempt a live session (design/client-deep-links.md §3.2). App refuses
        // one that reaches the streaming activity. A caller that starts this activity inside its
        // own task gets a second instance instead, refused here before it resumes: finishing now
        // leaves the streaming task untouched. A recreated activity already handled its intent.
        val link = if (savedInstanceState == null) deepLinkFrom(intent) else null
        val live = SessionGate.live
        if (live != null && link != null) {
            // Pointing at the host already being streamed is the one exception, and its right
            // answer is to do nothing: the intent has already brought the app forward, which is
            // what "focus it" means here. A pad session streams no host.
            if (live.padOnly || !targetsHost(link, live)) {
                Toast.makeText(this, sessionRunningLine(this, live.hostId, live.padOnly), Toast.LENGTH_LONG).show()
            }
            finish()
            return
        }
        StreamKeepAliveService.renameChannel(this)
        readVendorKeysAtStart()
        testSurroundAtStart()
        pendingDeepLink = link
        // The friend was reading the join screen or sending the device's code when the system
        // ended the app: ask or wait again.
        val joining = savedInstanceState?.getString(JOINING_LINK)
        val invite = joining ?: savedInstanceState?.getString(ASKING_LINK)
        (invite?.let(DeepLinks::parse) as? DeepLinkResult.Parsed)
            ?.let { JoinFlow.shared(this).resume(it.link, joined = joining != null) }
        lastLink = invite ?: link
        resolveHighRefreshMode()
        setConsoleHighRefreshRate(true) // the console UI wants max refresh; streaming manages its own
        // Dark, transparent system bars regardless of the system theme — our UI is always dark, so
        // the status/nav bars blend with our surface and get light icons. (The no-arg edge-to-edge
        // picks the *system* light/dark.)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT),
        )
        // Dev escape hatch: force the console UI without a physical pad — `adb shell am start -n
        // io.unom.punktfunk/.MainActivity --ez pf_force_gamepad_ui true`. Never set in normal use;
        // real activation is a connected pad / TV.
        val forceGamepadUi = intent?.getBooleanExtra("pf_force_gamepad_ui", false) ?: false
        getSystemService(InputManager::class.java)?.registerInputDeviceListener(padDevices, null)
        // SC2 hot-plug + the menu-time USB-permission grant both (re)start the menu capture.
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(c: Context?, intent: Intent?) {
                when (intent?.action) {
                    UsbManager.ACTION_USB_DEVICE_ATTACHED,
                    UsbManager.ACTION_USB_DEVICE_DETACHED,
                    -> {
                        recaptureUsbPads?.invoke()
                        sc2PermissionAsked = false // a fresh attach may ask once again
                        startSc2MenuNav()
                        dsPermissionAsked = false
                        maybeAskDsPermission()
                    }
                    SC2_MENU_PERMISSION -> {
                        if (intent.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false)) {
                            startSc2MenuNav()
                        }
                    }
                }
            }
        }
        sc2Receiver = receiver
        val filter = IntentFilter().apply {
            addAction(UsbManager.ACTION_USB_DEVICE_ATTACHED)
            addAction(UsbManager.ACTION_USB_DEVICE_DETACHED)
            addAction(SC2_MENU_PERMISSION)
        }
        if (Build.VERSION.SDK_INT >= 33) {
            registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            @Suppress("UnspecifiedRegisterReceiverFlag")
            registerReceiver(receiver, filter)
        }
        setContent {
            PunktfunkTheme {
                HoldWindowInsetsListeners()
                // Focus hook for the SC2's synthetic navigation (see [sc2MoveFocus]). `Next` is
                // the bootstrap: directional moves need an already-focused node, while one-
                // dimensional traversal assigns initial focus when there is none.
                val focusManager = androidx.compose.ui.platform.LocalFocusManager.current
                androidx.compose.runtime.DisposableEffect(Unit) {
                    sc2MoveFocus = { dir ->
                        focusManager.moveFocus(dir) ||
                            focusManager.moveFocus(androidx.compose.ui.focus.FocusDirection.Next)
                    }
                    onDispose { sc2MoveFocus = null }
                }
                Surface(modifier = Modifier.fillMaxSize()) { App(forceGamepadUi = forceGamepadUi) }
            }
        }
    }

    /**
     * The link of a join under way, or of its join screen. The system restores an activity with the intent that started
     * it, never one [onNewIntent] took. The link is a secret, and saved state lives where the
     * intent does: in the system server's memory.
     */
    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        val join = JoinFlow.shared(this)
        if (join.dialingLink) outState.putString(JOINING_LINK, lastLink)
        if (join.askingLink) outState.putString(ASKING_LINK, lastLink)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        // `getIntent()` stays the intent this instance last received.
        setIntent(intent)
        deepLinkFrom(intent)?.let {
            pendingDeepLink = it
            lastLink = it
        }
    }

    /**
     * The link of a VIEW intent, or null: a `punktfunk://` URL, an invite's web address, or the
     * launcher file a frontend hands over as `content://` (read now, while its grant holds). Only
     * VIEW: the launcher's MAIN intent carries no data, and nothing else may inject a URL into the
     * router. An app started from the list of recent apps gets the intent of its first start
     * again, whose link has had its answer.
     */
    private fun deepLinkFrom(intent: Intent?): String? {
        val data = intent?.takeIf { it.action == Intent.ACTION_VIEW }?.data ?: return null
        if (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) return null
        if (data.scheme != ContentResolver.SCHEME_CONTENT) return data.toString()
        return linkFromLauncherFile(this, data) ?: run {
            Toast.makeText(this, getString(R.string.android_link_file_unreadable), Toast.LENGTH_LONG)
                .show()
            null
        }
    }

    /** The link and the report-back of a "Save launcher file" waiting on the system's save dialog. */
    private var launcherFileSave: Pair<String, (String) -> Unit>? = null
    private val launcherFilePicker =
        registerForActivityResult(ActivityResultContracts.CreateDocument(LAUNCHER_FILE_MIME)) { uri ->
            val (url, report) = launcherFileSave ?: return@registerForActivityResult
            launcherFileSave = null
            if (uri == null) return@registerForActivityResult // the user backed out
            report(
                getString(
                    if (writeLauncherFile(this, uri, url)) R.string.android_launcher_saved else R.string.android_launcher_save_failed,
                ),
            )
        }

    /**
     * "Save launcher file", for both shells: the system's save dialog, then [url] written as a
     * `.punktfunk` file a frontend lists and opens. [report] gets the line to show.
     */
    fun saveLauncherFile(title: String, url: String, report: (String) -> Unit) {
        launcherFileSave = url to report
        runCatching { launcherFilePicker.launch(launcherFileName(title)) }.onFailure {
            launcherFileSave = null
            report(getString(R.string.android_save_dialog_failed))
        }
    }

    /** The files ([launcherFiles]) and the report-back of a "Save launcher files" waiting on the folder picker. */
    private var launcherFilesSave: Pair<List<Pair<String, String>>, (String) -> Unit>? = null
    private val launcherFolderPicker =
        registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { tree ->
            val (files, report) = launcherFilesSave ?: return@registerForActivityResult
            launcherFilesSave = null
            if (tree == null) return@registerForActivityResult // the user backed out
            thread(name = "pf-launcher-files") {
                val saved = writeLauncherFiles(this, tree, files)
                val line = if (saved == files.size) {
                    resources.getQuantityString(R.plurals.android_launcher_files_saved, saved, saved)
                } else {
                    getString(R.string.android_launcher_files_failed)
                }
                runOnUiThread { report(line) }
            }
        }

    /**
     * "Save launcher files", for both shells: the system's folder picker, then each of [files]
     * written into the folder, replacing the file a title wrote there before. [report] gets the line to show.
     */
    fun saveLauncherFiles(files: List<Pair<String, String>>, report: (String) -> Unit) {
        launcherFilesSave = files to report
        runCatching { launcherFolderPicker.launch(null) }.onFailure {
            launcherFilesSave = null
            report(getString(R.string.android_save_dialog_failed))
        }
    }

    // The activity handles a language change itself, so the notification channel's name follows here.
    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        StreamKeepAliveService.renameChannel(this)
    }

    // Discovery and its Wi-Fi locks follow the app on screen, whichever shell subscribed, and so
    // do the console's library watch, the controllers' number lights and a join's wait.
    override fun onStart() {
        super.onStart()
        HostDiscovery.shared(this).onAppStart()
        io.unom.punktfunk.console.SkiaConsole.watchWhile(started = true)
        PlayerNumbers.foreground(true)
        JoinFlow.shared(this).shown()
    }

    override fun onStop() {
        HostDiscovery.shared(this).onAppStop()
        io.unom.punktfunk.console.SkiaConsole.watchWhile(started = false)
        PlayerNumbers.foreground(false)
        JoinFlow.shared(this).hidden()
        super.onStop()
    }

    override fun onResume() {
        super.onResume()
        // The panel's own rate, for the stream to ask for: read before a connect needs it.
        ownDisplay()?.let { PanelRate.measure(this, it) }
        recaptureUsbPads?.invoke()
        startSc2MenuNav()
        maybeAskDsPermission()
    }

    override fun onPause() {
        // Release the claim while backgrounded so the OS (and other apps) get the pad back.
        stopSc2MenuNav()
        super.onPause()
    }

    override fun onDestroy() {
        getSystemService(InputManager::class.java)?.unregisterInputDeviceListener(padDevices)
        sc2Receiver?.let { runCatching { unregisterReceiver(it) } }
        sc2Receiver = null
        stopSc2MenuNav()
        super.onDestroy()
    }

    /**
     * Engage the menu-time SC2 capture if possible: not streaming, and a wired/Puck
     * pad attached (asking for USB permission at most once per attach — [forceAsk] re-arms the
     * dialog, for the Controllers screen's explicit grant button) — else an already-paired BLE
     * controller, asking for Bluetooth access once if one appears to be attached
     * ([maybeAskBtPermission]). Safe to call repeatedly.
     *
     * [sc2UsbAttached] is refreshed first, before any of the gates below: the console lists the
     * pad whether or not this client may capture it.
     */
    fun startSc2MenuNav(forceAsk: Boolean = false) {
        if (forceAsk) sc2PermissionAsked = false
        val usbManager = getSystemService(Context.USB_SERVICE) as UsbManager
        sc2UsbAttached = usbManager.deviceList.values.any {
            it.vendorId == Sc2Device.VID_VALVE &&
                (it.productId in Sc2Device.USB_PIDS || it.productId in io.unom.punktfunk.kit.Sc1Device.USB_PIDS)
        }
        if (streamHandle != 0L) return // StreamScreen owns the pad while streaming
        if (sc2Menu?.isActive == true) return
        val cap = sc2Menu ?: io.unom.punktfunk.kit.Sc2Capture(this).also { c ->
            c.onUiKey = { key, down -> runOnUiThread { sc2NavKey(key, down) } }
            c.onUiState = { state, classic -> runOnUiThread { sc2TestState(state, classic) } }
            c.onActiveChanged = { on -> runOnUiThread { sc2MenuActive = on } }
            sc2Menu = c
        }
        val dev = cap.findUsbDevice()
        when {
            dev != null && usbManager.hasPermission(dev) -> cap.startUsb(dev)
            dev != null && !sc2PermissionAsked -> {
                sc2PermissionAsked = true
                usbManager.requestPermission(
                    dev,
                    PendingIntent.getBroadcast(
                        this, 1,
                        Intent(SC2_MENU_PERMISSION).setPackage(packageName),
                        // MUTABLE: the USB stack appends the grant extras to this intent.
                        PendingIntent.FLAG_MUTABLE,
                    ),
                )
            }
            dev == null && Sc2BleLink.permissionGranted(this) -> {
                cap.pairedBleAddress()?.let { cap.startBle(it) }
            }
            dev == null -> maybeAskBtPermission(Gamepad.sc2InputDevicePresent())
        }
    }

    /**
     * Ask for Bluetooth access when a controller that needs it looks attached — once per process,
     * and never on a device that shows no sign of owning one.
     *
     * A BLE-paired SC2: the bonded-device list and `connectGatt` both need the permission from API
     * 31 ([Sc2BleLink.CONNECT_PERMISSION]), and without it the list comes back empty, not as an
     * error. An uncaptured SC2 sits in lizard mode as a keyboard/mouse
     * [android.view.InputDevice], visible without any permission ([Gamepad.sc2InputDevicePresent]).
     * A DualSense: its output reports need it ([DsBluetooth.wantsPermission]).
     */
    private fun maybeAskBtPermission(present: Boolean) {
        val permission = Sc2BleLink.CONNECT_PERMISSION ?: return // granted at install time here
        if (!present || btPermissionAsked) return
        btPermissionAsked = true
        requestPermissions(arrayOf(permission), REQ_BLUETOOTH)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<String>,
        grantResults: IntArray,
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        // Engage immediately on the grant — the pad is already paired, so there is nothing else to
        // wait for and the user just told us what they want it for.
        if (requestCode == REQ_BLUETOOTH &&
            grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED
        ) {
            startSc2MenuNav()
        }
    }

    /**
     * Buzz the captured SC2's own grip motors — the rumble test for a pad the input stack cannot
     * see, so [testRumble] has no `InputDevice` to reach for. False when nothing is captured.
     */
    fun testSc2Rumble(): Boolean = sc2Menu?.testRumble() == true

    /** Release the menu-time SC2 capture (backgrounded / no stream takes it). Idempotent. */
    fun stopSc2MenuNav() {
        sc2Menu?.stop()
        sc2MenuActive = false
    }

    /**
     * Give up the live menu-time capture for a stream to go on with ([Sc2Capture.streamTo]); the
     * caller stops it. Null, and stopped, when none is live or a new one would pick another link.
     */
    fun takeSc2Menu(): Sc2Capture? {
        val cap = sc2Menu?.takeIf { it.isPreferredLink } ?: return null.also { stopSc2MenuNav() }
        sc2Menu = null
        sc2MenuActive = false
        return cap
    }

    /**
     * Ask for USB access to an attached Sony pad the moment it appears — a fresh attach while
     * the app is open, or the app coming to the foreground with one already plugged in — at most
     * once per attach, so the stream-mode capture ([io.unom.punktfunk.kit.DsCapture]) engages
     * silently instead of interrupting stream start with the dialog. Unlike the SC2's menu flow
     * there is nothing to START on the grant: an uncaptured Sony pad is an ordinary InputDevice
     * at menu time, so the grant is simply recorded (Android keeps it while the pad stays
     * attached). The broadcast only refreshes the Controllers screen's card if it happens to be
     * open; a deny leaves that card's explicit button as the re-ask. With no wired pad, a
     * Bluetooth DualSense asks for its own grant ([maybeAskBtPermission]).
     */
    private fun maybeAskDsPermission() {
        if (streamHandle != 0L) return // StreamScreen owns its own permission flow while streaming
        val settings = SettingsStore(this).load()
        val usbManager = getSystemService(Context.USB_SERVICE) as UsbManager
        val dev = usbManager.deviceList.values.firstOrNull {
            it.vendorId == DsDevice.VID_SONY && it.productId in DsDevice.USB_PIDS
        }
        if (dev == null) {
            maybeAskBtPermission(settings.gamepadForwarding && DsBluetooth.wantsPermission(this))
            return
        }
        if (dsPermissionAsked || !settings.dsCapture) return
        if (usbManager.hasPermission(dev)) return
        dsPermissionAsked = true
        usbManager.requestPermission(
            dev,
            PendingIntent.getBroadcast(
                this, 4, // requestCode 4 — 0..3 are the SC2 stream/menu + DS stream/card grants
                Intent(DS_USB_PERMISSION_ACTION).setPackage(packageName),
                // MUTABLE: the USB stack appends the grant extras to this intent.
                PendingIntent.FLAG_MUTABLE,
            ),
        )
    }

    /**
     * One SC2 navigation key transition from the menu-time capture (main thread) — routed the
     * same way [dispatchKeyEvent]'s not-streaming branch routes a real pad's buttons: B backs,
     * A activates the focused element, everything else (D-pad, shoulders, Start/Select) goes to
     * the framework's focus navigation. Also claims the console-UI glyphs for the pad.
     */
    /** The menu SC2's reading, to the input test that is on: the console's, else the touch one. */
    private fun sc2TestState(state: Sc2Device.State, classic: Boolean) {
        if (streamHandle != 0L) return
        val test = io.unom.punktfunk.console.ConsoleJson.sc2PadTest(state, classic)
        if (!io.unom.punktfunk.console.SkiaConsole.padTestSc2(test)) sc2TestSink?.invoke(test)
    }

    private fun sc2NavKey(keyCode: Int, down: Boolean) {
        if (streamHandle != 0L) return // raced a stream start — the wire path owns input now
        // An input test reads the pad whole (sc2TestState); its menu keys would fight that.
        if (sc2TestSink != null || io.unom.punktfunk.console.SkiaConsole.padTesting()) return
        val action = if (down) KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP
        if (down) lastPadDeviceId = PlayerNumbers.MENU_STEAM_PAD
        // The console UI navigates through padKeyProbe, not the focus system, so a synthesized
        // key has to reach it exactly like a real one. The Skia probe asks the event's source,
        // and a 2-arg KeyEvent is the virtual keyboard — a captured pad read as a TV remote.
        padKeyProbe?.let { if (it(padKeyEvent(action, keyCode))) return }
        when (keyCode) {
            // B → back, on release (same edge the real-pad path uses).
            KeyEvent.KEYCODE_BUTTON_B -> if (!down) onBackPressedDispatcher.onBackPressed()
            // A → activate the focused element (the focus system understands DPAD_CENTER; the
            // Compose node focused via the moveFocus hook receives it once the ComposeView
            // holds view-focus).
            KeyEvent.KEYCODE_BUTTON_A ->
                super.dispatchKeyEvent(KeyEvent(action, KeyEvent.KEYCODE_DPAD_CENTER))
            // D-pad → Compose's own focus API (a synthetic DPAD KeyEvent can't grant initial
            // focus — see [sc2MoveFocus]); one move per press edge.
            KeyEvent.KEYCODE_DPAD_UP -> if (down) moveSc2Focus(androidx.compose.ui.focus.FocusDirection.Up)
            KeyEvent.KEYCODE_DPAD_DOWN -> if (down) moveSc2Focus(androidx.compose.ui.focus.FocusDirection.Down)
            KeyEvent.KEYCODE_DPAD_LEFT -> if (down) moveSc2Focus(androidx.compose.ui.focus.FocusDirection.Left)
            KeyEvent.KEYCODE_DPAD_RIGHT -> if (down) moveSc2Focus(androidx.compose.ui.focus.FocusDirection.Right)
            else -> super.dispatchKeyEvent(KeyEvent(action, keyCode))
        }
    }

    /** A capture-synthesized pad key, stamped SOURCE_GAMEPAD the way a real pad's event is. */
    private fun padKeyEvent(action: Int, keyCode: Int): KeyEvent {
        val now = SystemClock.uptimeMillis()
        return KeyEvent(
            now, now, action, keyCode, 0, 0,
            PlayerNumbers.MENU_STEAM_PAD, 0, 0, InputDevice.SOURCE_GAMEPAD,
        )
    }

    private fun moveSc2Focus(dir: androidx.compose.ui.focus.FocusDirection) {
        val hook = sc2MoveFocus
        if (hook == null || !hook(dir)) {
            // No composition hook (shouldn't happen) — fall back to the raw key dispatch.
            super.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, dirToKey(dir)))
            super.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, dirToKey(dir)))
        }
    }

    private fun dirToKey(dir: androidx.compose.ui.focus.FocusDirection): Int = when (dir) {
        androidx.compose.ui.focus.FocusDirection.Up -> KeyEvent.KEYCODE_DPAD_UP
        androidx.compose.ui.focus.FocusDirection.Down -> KeyEvent.KEYCODE_DPAD_DOWN
        androidx.compose.ui.focus.FocusDirection.Left -> KeyEvent.KEYCODE_DPAD_LEFT
        else -> KeyEvent.KEYCODE_DPAD_RIGHT
    }

    /**
     * Resolve the panel's highest-refresh mode at the user's resolution once, for
     * [setConsoleHighRefreshRate] and [voteConsoleFrameRate].
     *
     * Same resolution only: a pin to another size is a non-seamless mode switch that rescales every
     * app on open and again on exit, and `display.mode` is what [nativeDisplayMode] reads at connect.
     *
     * NEVER on a TV, which leaves both at `0`: no console pin, and the vote a no-op. A TV has no
     * 60 Hz governor to defeat, and a menu-time pin makes "Native" negotiate the pinned rate while
     * [StreamScreen] releases the pin for the decoder's own HDMI switch — the panel drops back under
     * a host already serving the higher rate.
     */
    private fun resolveHighRefreshMode() {
        if (isTvDevice(this)) return
        val mode = ownDisplay()?.sameResolutionModes()?.maxByOrNull { it.refreshRate } ?: return
        highRefreshModeId = mode.modeId
        highRefreshHz = mode.refreshRate
    }

    @Suppress("DEPRECATION")
    private fun ownDisplay(): android.view.Display? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) display else windowManager.defaultDisplay

    /**
     * Opt the CONSOLE UI into the panel's highest refresh mode, else drop the window's mode pin.
     * Left alone, a panel may run a third-party app at 60 Hz, which halves the smoothness of the
     * UI's scrolling/animation on a 120/144Hz panel. [StreamScreen] replaces this with
     * [setStreamDisplayMode] while streaming (matched to the video, not to the panel maximum). A
     * TV has no console mode, so this drops a stream's pin and the TV returns to the player's own
     * mode.
     */
    fun setConsoleHighRefreshRate(high: Boolean) {
        val id = if (high) highRefreshModeId else 0
        if (window.attributes.preferredDisplayModeId == id) return
        window.attributes = window.attributes.apply { preferredDisplayModeId = id }
    }

    /**
     * A TV stream's pin and the player's own mode and choice it decides from ([setTvStreamMode]).
     * The presenter's seed reads the same two ([streamPanelFps]), so the seed and the pin agree.
     */
    internal val tvModePin = TvModePin()

    /**
     * Pin a TV in low-latency mode to the mode a [hz] stream of [size] needs and the frame-rate
     * vote can't reach ([tvStreamPin]). Without such a mode, or with the player's "Match content
     * frame rate" set to Never, the TV follows the vote. The decision starts from the player's own
     * mode ([TvModePin]). [again]: a mode switch inside the session, where the vote may have moved
     * the TV off that mode. [setConsoleHighRefreshRate] drops the pin.
     */
    fun setTvStreamMode(hz: Float, size: Pair<Int, Int>?, again: Boolean = false) {
        val d = ownDisplay() ?: return
        val match = matchContentRate()
        val from = if (again) tvModePin.playerMode else d.mode.modeId
        val pin = tvModePin.next(from, match) { d.tvPinFor(hz, size, it, match)?.modeId ?: 0 }
        if (window.attributes.preferredDisplayModeId == pin) return
        window.attributes = window.attributes.apply { preferredDisplayModeId = pin }
    }

    /**
     * Vote the console surface to the [setConsoleHighRefreshRate] rate. Android 15+ renders a game's
     * unvoted layer at 60 Hz even under the mode pin; the surface's own vote outranks that default.
     */
    fun voteConsoleFrameRate(surface: android.view.Surface) {
        if (highRefreshHz <= 0f || Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        runCatching {
            surface.setFrameRate(
                highRefreshHz,
                android.view.Surface.FRAME_RATE_COMPATIBILITY_DEFAULT,
                android.view.Surface.CHANGE_FRAME_RATE_ALWAYS,
            )
        }
    }

    /**
     * Pin the panel to a display mode matching the STREAM's refresh for the session's duration
     * ([streamModeFor]). The window-level mode pin is the belt to the decoder's
     * `ANativeWindow_setFrameRate` braces: the surface hint alone is advisory, and refresh
     * governors may ignore it — leaving a 120 Hz session presenting on a 60/90 Hz panel, which
     * reads as judder + a refresh of extra latency. The preferredDisplayModeId is the one signal
     * they all honor. A stream of the panel's own [size] also takes the panel to that size;
     * [setConsoleHighRefreshRate] puts the user's resolution back. [hz] ≤ 0 falls back to
     * releasing the pin.
     */
    fun setStreamDisplayMode(hz: Float, size: Pair<Int, Int>? = null) {
        if (hz <= 0) {
            setConsoleHighRefreshRate(false)
            return
        }
        val target = ownDisplay()?.streamModeFor(hz, size) ?: return
        window.attributes = window.attributes.apply { preferredDisplayModeId = target.modeId }
    }

    /** The grave key went down as Tab ([Keymap.altTabAlias]); its repeats and release follow. */
    private var graveAsTab = false

    /**
     * A key while streaming: true = ours (forwarded, claimed by the mouse/pad/ring, or swallowed),
     * false = the system's. Asked twice on a false answer — by the capture view before the IME
     * sees a hardware key, then by [dispatchKeyEvent] — and a false answer changes nothing the
     * second ask reads, so both answer alike.
     *
     * A keyboard's Esc that the key layout names Back ([isEscAsBack]) goes on as Esc, so every
     * step below sees an ordinary Esc. A Back press whose first DOWN is ours stays ours until its
     * UP ([takenBack]): on Android 16 the ring's BackHandler sees the system Back that key raises
     * first, and skips it. From Android 17 only [KeyCaptureService] brings a Back key here.
     *
     * In a [padSession] only the controllers' keys are ours: sent, or swallowed ([strayPadKey]).
     */
    fun streamKey(raw: KeyEvent): Boolean {
        val handle = streamHandle
        if (handle == 0L) return false
        val escAsBack = raw.keyCode == KeyEvent.KEYCODE_BACK && isEscAsBack(
            raw.keyCode, raw.scanCode, raw.flags and KeyEvent.FLAG_FALLBACK != 0, fromPad(raw), isTv,
        )
        val event = if (!escAsBack) raw else KeyEvent(
            raw.downTime, raw.eventTime, raw.action, KeyEvent.KEYCODE_ESCAPE, raw.repeatCount,
            raw.metaState, raw.deviceId, raw.scanCode, raw.flags, raw.source,
        )
        val taken = if (padSession) {
            padKey(event) || strayPadKey(event.keyCode, isSteamPad(event.device))
        } else run {
            // A mouse's side buttons, when they arrive key-shaped, are X1/X2 — not the ring.
            // Resolved before the gamepad and remote-pointer hooks so neither can claim them as
            // its own BACK; [mouseSideButton] answers null for a pad's and a TV remote's.
            mouseSideButton(event)?.let { back ->
                when (event.action) {
                    KeyEvent.ACTION_DOWN ->
                        if (event.repeatCount == 0) mouseForwarder?.sideButtonKey(back, true)
                    KeyEvent.ACTION_UP -> mouseForwarder?.sideButtonKey(back, false)
                }
                return@run true
            }
            padKey(event) || shortcutKey(event, handle)
        }
        if (raw.keyCode != KeyEvent.KEYCODE_BACK) return taken
        return takenBack.key(raw.action == KeyEvent.ACTION_DOWN, raw.repeatCount, taken)
    }

    /**
     * A controller's button, sent on that device's own wire pad: true when it went there. D-pad
     * keys count only from a real gamepad, else they are a keyboard's arrows, and a pad with no
     * Select scancode sends Select as BACK ([Gamepad.padButtonBit]). A pad with no trigger axis
     * sends its triggers as L2/R2 keys. The router declines a device that is no pad yet (a
     * remote's D-pad), which then goes on as a key.
     */
    private fun padKey(event: KeyEvent): Boolean {
        if (!fromPad(event)) return false
        val key = Gamepad.padKeyCode(event)
        val bit = Gamepad.padButtonBit(key, event.flags)
        return if (bit == 0) gamepadRouter?.onTriggerKey(event, key) == true
        else gamepadRouter?.onButton(event, bit) == true
    }

    /** Whether [dev] is a Steam Controller 2, which types and points until a capture claims it. */
    private fun isSteamPad(dev: InputDevice?): Boolean = dev != null && Gamepad.isSc2VidPid(dev.vendorId, dev.productId)

    /** A pad session's mouse events are its screen's, but a controller's touchpad presses nothing there. */
    private fun strayPadPointer(event: MotionEvent): Boolean =
        event.device?.let(Gamepad::hasTouchpad) == true || isSteamPad(event.device)

    /**
     * The keyboard's shortcuts read [event] first, the ring's claim included: what they forward
     * takes the old key path ([keyOn]), a fired key's repeat and release never reach the host, and
     * a fire lifts on the host the modifiers it holds. Every event an id names ends in true, so
     * the second ask of a false answer finds the engine untouched.
     */
    private fun shortcutKey(event: KeyEvent, handle: Long): Boolean {
        val engine = keyShortcuts
        val id = shortcutId(event)
        val down = when (event.action) {
            KeyEvent.ACTION_DOWN -> true
            KeyEvent.ACTION_UP -> false
            else -> null
        }
        if (engine == null || id == 0 || down == null) return keyOn(event, handle, id)
        if (event.repeatCount > 0) return id !in hostKeys || keyOn(event, handle, id)
        var ours = true
        for (o in engine.step(id, down, event.eventTime)) {
            when (o) {
                is Shortcuts.Out.Forward -> ours = keyOn(event, handle, id)
                is Shortcuts.Out.Lift -> o.ids.forEach { k ->
                    hostKeys.remove(k)?.let { vk ->
                        NativeBridge.nativeSendKey(handle, vk, false, 0)
                        if (vk == repeatVk) cancelKeyRepeat()
                    }
                }
                is Shortcuts.Out.Fire -> fireShortcut?.invoke(o.action, o.phase)
            }
        }
        return ours
    }

    /**
     * One key past the shortcuts: the ring's, the remote pointer's, or the host's. A key the host
     * takes lets the key row's latched modifiers go at its lift ([keyLatch]).
     */
    private fun keyOn(event: KeyEvent, handle: Long, id: Int): Boolean {
        // The ring is modal: its scrim owns every finger, the router masks the pad behind it,
        // and this is the same claim for keys. Non-nav keys are swallowed, not sent — except
        // modifiers, so the Ctrl+Alt+Shift that opened it still lift on the host.
        ringKeys?.let { nav ->
            if (!fromPad(event) && event.keyCode !in SYSTEM_KEYS &&
                !KeyEvent.isModifierKey(event.keyCode)
            ) {
                if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                    ringNavForKey(event.keyCode)?.let(nav)
                }
                return true
            }
        }
        // TV remote-as-pointer sees non-gamepad keys first (SELECT long-press toggles it;
        // while active it owns the D-pad/SELECT/PLAY-PAUSE/BACK).
        if (!event.isFromSource(InputDevice.SOURCE_GAMEPAD)) {
            remotePointer?.let { if (it.onKey(event)) return true }
        }
        when (event.keyCode) {
            // What [mouseSideButton] and the pad branch left: a FALLBACK duplicate of an
            // unconsumed BUTTON_* press, or a mouse-sourced BACK whose motion edge already went
            // (a captured mouse stamps SOURCE_MOUSE_RELATIVE). The rest open the ring.
            KeyEvent.KEYCODE_BACK, KeyEvent.KEYCODE_FORWARD ->
                if (event.isFromSource(InputDevice.SOURCE_MOUSE) ||
                    event.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE) ||
                    event.flags and KeyEvent.FLAG_FALLBACK != 0
                ) {
                    return true
                }
            // Leave these to the system even while streaming.
            in SYSTEM_KEYS -> {}
            else -> {
                val down = when (event.action) {
                    KeyEvent.ACTION_DOWN -> true
                    KeyEvent.ACTION_UP -> false
                    else -> return false
                }
                // Without the KEYBOARD grant the key path is inert: consumed (so nothing
                // drives Android navigation under the stream) but never sent — the host
                // would drop it, and the Access chip is what says why. Courtesy gating.
                if (streamAccess and SessionAccess.KEYBOARD == 0) return true
                // Full-event overload: evdev scancode first (positional under ANY selected
                // physical-keyboard layout), keycode fallback — see Keymap docs.
                var vk = Keymap.toVk(event)
                // Android keeps Alt+Tab for its own switcher unless the key service is on;
                // Alt+` is the stand-in.
                if (vk == 0xC0 && !KeyCaptureService.running) {
                    val altOnly = event.isAltPressed && !event.isCtrlPressed && !event.isMetaPressed
                    graveAsTab = Keymap.altTabAlias(down, event.repeatCount > 0, altOnly, graveAsTab)
                    if (graveAsTab) vk = 0x09
                }
                if (vk != 0) {
                    // Soft-keyboard events (the IME's virtual device — the stream's
                    // KeyCaptureView path) carry Shift only as META state, where a real
                    // keyboard sends discrete Shift transitions — so mirror the meta bit as
                    // a VK_LSHIFT wrap or every IME capital/symbol lands unshifted on the
                    // host. Never applied to hardware events: their Shift already went over
                    // the wire, and a synthetic release here would un-hold a physical Shift
                    // the user is still pressing.
                    val imeShift = event.deviceId == KeyCharacterMap.VIRTUAL_KEYBOARD &&
                        event.isShiftPressed && vk != 0xA0 && vk != 0xA1
                    if (down && imeShift) NativeBridge.nativeSendKey(handle, 0xA0, true, 0)
                    // An IME's letter is the letter it shows, not a place on a keyboard.
                    val letter = event.deviceId == KeyCharacterMap.VIRTUAL_KEYBOARD &&
                        event.keyCode in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z
                    NativeBridge.nativeSendKey(handle, vk, down, if (letter) NativeBridge.KEY_BY_CHARACTER else 0)
                    if (!down && !KeyEvent.isModifierKey(event.keyCode)) keyLatch?.release()
                    if (down) hostKeys[id] = vk else hostKeys.remove(id)
                    if (!down && imeShift) NativeBridge.nativeSendKey(handle, 0xA0, false, 0)
                    // The service path never sees a dispatcher repeat, so a held hardware
                    // key repeats from here. Modifiers do not repeat on Android either; a
                    // new key takes the repeat over, and its own release ends it.
                    val hardware = event.deviceId != KeyCharacterMap.VIRTUAL_KEYBOARD && !fromPad(event)
                    if (KeyCaptureService.running && hardware && !KeyEvent.isModifierKey(event.keyCode)) {
                        if (down && event.repeatCount == 0) armKeyRepeat(handle, vk)
                        else if (!down && vk == repeatVk) cancelKeyRepeat()
                    }
                    return true // consumed — don't let the system also act on it
                }
            }
        }
        return false
    }

    /**
     * The id the keyboard's shortcuts know [event] by: the VK of its label, as the old chords
     * read `KEYCODE_Q` under AZERTY too, else its positional VK, left and right modifiers folded.
     * 0 for a key they never see: the system's, and Back and Forward.
     */
    private fun shortcutId(event: KeyEvent): Int {
        val kc = event.keyCode
        if (kc in SYSTEM_KEYS || kc == KeyEvent.KEYCODE_BACK || kc == KeyEvent.KEYCODE_FORWARD) return 0
        return when (val vk = Keymap.toVk(kc).takeIf { it != 0 } ?: Keymap.toVk(event)) {
            0xA0, 0xA1 -> 0x10
            0xA2, 0xA3 -> 0x11
            0xA4, 0xA5 -> 0x12
            else -> vk
        }
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (streamHandle != 0L) {
            if (streamKey(event)) return true
        } else {
            // The pad driving the console: its motors play the menu haptics.
            if (event.action == KeyEvent.ACTION_DOWN && isConsoleNavKey(event.keyCode) && fromPad(event)) {
                lastPadDeviceId = event.deviceId
            }
            // The Controllers debug screen sees pad events before the navigation remap below.
            padKeyProbe?.let { if (it(event)) return true }
            if (fromPad(event)) {
                // Not streaming: a game controller drives the Compose UI (TV + phone). Map the face
                // buttons to the navigation the focus system / back stack understand; D-pad *keys*
                // already move focus on their own, so they fall through to super untouched. Read
                // through [Gamepad.padKeyCode] so a pad Android has no key layout for reaches the
                // menus on the right buttons too, not only the stream.
                when (Gamepad.padKeyCode(event)) {
                    // B → back. Drive the OnBackPressedDispatcher directly rather than synthesising a
                    // BACK KeyEvent: a synthetic event isn't "tracking", so the framework's default
                    // onKeyUp(BACK) never calls onBackPressed() and Compose BackHandlers wouldn't fire.
                    KeyEvent.KEYCODE_BUTTON_B -> {
                        if (event.action == KeyEvent.ACTION_UP) onBackPressedDispatcher.onBackPressed()
                        return true
                    }
                    // A → activate the focused element (the focus system understands DPAD_CENTER).
                    KeyEvent.KEYCODE_BUTTON_A ->
                        return super.dispatchKeyEvent(KeyEvent(event.action, KeyEvent.KEYCODE_DPAD_CENTER))
                }
            }
        }
        return super.dispatchKeyEvent(event)
    }

    /**
     * Did this key event come from a controller — the question every pad branch here actually
     * means when it asks `isFromSource(SOURCE_GAMEPAD)`. The rule, and why it is drawn where it
     * is, lives on [Gamepad.eventFromPad].
     *
     * Only the menus take the Steam Controller 2's identity fallback. While streaming, an
     * uncaptured SC2 is a keyboard and a mouse, and its keys have to keep typing at the host.
     */
    private fun fromPad(event: KeyEvent): Boolean =
        Gamepad.eventFromPad(event, includeSc2Fallback = streamHandle == 0L)

    /**
     * `true` (back) / `false` (forward) when this key event is a MOUSE side button, null when it
     * belongs to the ring or a pad. The rule, and why a TV differs, is [isMouseSideKey].
     *
     * A mouse that carries its side buttons on the HID consumer page (AC Back / AC Forward) reaches
     * us only as `KEYCODE_BACK`/`KEYCODE_FORWARD`, with no `BUTTON_BACK`/`BUTTON_FORWARD` motion
     * edge behind it, and may stamp them SOURCE_KEYBOARD — so the DEVICE is what we ask. A captured
     * mouse reports SOURCE_MOUSE_RELATIVE instead of SOURCE_MOUSE; both count.
     */
    private fun mouseSideButton(event: KeyEvent): Boolean? {
        val back = when (event.keyCode) {
            KeyEvent.KEYCODE_BACK -> true
            KeyEvent.KEYCODE_FORWARD -> false
            else -> return null
        }
        val device = event.device ?: return null
        val claimed = isMouseSideKey(
            tv = isTv,
            external = device.isExternalDevice(),
            pad = fromPad(event) || Gamepad.isPad(device),
            fallback = event.flags and KeyEvent.FLAG_FALLBACK != 0,
            mouse = device.supportsSource(InputDevice.SOURCE_MOUSE) ||
                device.supportsSource(InputDevice.SOURCE_MOUSE_RELATIVE),
            dpad = device.supportsSource(InputDevice.SOURCE_DPAD),
            mousePresent = hasPhysicalMouse(),
            gestureIsKey = android.os.Build.VERSION.SDK_INT < 36,
        )
        return if (claimed) back else null
    }

    /** The D-pad key a pad's HAT or left stick is pushed towards, 0 at rest or for no pad. */
    private fun stickDir(event: MotionEvent): Int {
        if (!event.isFromSource(InputDevice.SOURCE_JOYSTICK) &&
            !event.isFromSource(InputDevice.SOURCE_GAMEPAD)
        ) return 0
        val x = event.getAxisValue(MotionEvent.AXIS_HAT_X)
            .let { if (it != 0f) it else event.getAxisValue(MotionEvent.AXIS_X) }
        val y = event.getAxisValue(MotionEvent.AXIS_HAT_Y)
            .let { if (it != 0f) it else event.getAxisValue(MotionEvent.AXIS_Y) }
        return when {
            x <= -0.5f -> KeyEvent.KEYCODE_DPAD_LEFT
            x >= 0.5f -> KeyEvent.KEYCODE_DPAD_RIGHT
            y <= -0.5f -> KeyEvent.KEYCODE_DPAD_UP
            y >= 0.5f -> KeyEvent.KEYCODE_DPAD_DOWN
            else -> 0
        }
    }

    /** Last D-pad direction synthesised from a stick/HAT — edge detection (one focus move per push). */
    private var lastNavDir = 0

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean {
        if (streamHandle != 0L) {
            if (gamepadRouter?.onMotion(event) == true) return true
            // Physical mouse (uncaptured): hover motion, wheel, button edges.
            if (event.isFromSource(InputDevice.SOURCE_MOUSE) ||
                (event.actionMasked == MotionEvent.ACTION_SCROLL && event.isFromSource(InputDevice.SOURCE_TOUCHPAD))
            ) {
                if (mouseForwarder?.padAsPointer(event) == true) return true
                if (padSession) return strayPadPointer(event) || super.dispatchGenericMotionEvent(event)
                mouseForwarder?.let { if (it.onGenericMotion(event)) return true }
            }
            return super.dispatchGenericMotionEvent(event)
        }
        if (menuPointer.takes(event)) return true
        // The pad driving the console, as its keys note it. The probe below takes the event.
        val dir = stickDir(event)
        if (dir != 0) lastPadDeviceId = event.deviceId
        // The Controllers debug screen sees pad motion before the stick→D-pad synthesis below.
        padMotionProbe?.let { if (it(event)) return true }
        if (isPadTouch(event)) return true
        // Not streaming: turn the gamepad HAT / left stick into discrete D-pad focus moves, so a
        // controller navigates the menus even when its D-pad reports as axes (not key events) and
        // for stick-based navigation. Edge-detected so a held direction moves focus exactly once.
        if (event.isFromSource(InputDevice.SOURCE_JOYSTICK) ||
            event.isFromSource(InputDevice.SOURCE_GAMEPAD)
        ) {
            if (dir != lastNavDir) {
                lastNavDir = dir
                if (dir != 0) {
                    super.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, dir))
                    super.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, dir))
                    return true
                }
            } else if (dir != 0) {
                return true // already moved for this push; swallow until the stick returns to centre
            }
        }
        return super.dispatchGenericMotionEvent(event)
    }

    /**
     * Mouse clicks/drags ride the TOUCH stream (the pointer is "down"), and so does a ChromeOS
     * touchpad's two-finger scroll. While streaming they belong to the mouse forwarder, never to
     * the Compose touch-gesture layer — a physical mouse click must be a real click at the cursor,
     * not a synthesized trackpad tap. A mouse tool counts whatever source the platform stamps.
     * Below API 30 a stream's gesture leaves the vsync batch here ([unbufferGesture]). A
     * [padSession] has no such layer: its screen takes the mouse, and no controller's touchpad.
     */
    override fun dispatchTouchEvent(ev: MotionEvent): Boolean {
        if (streamHandle != 0L) window.decorView.unbufferGesture(ev)
        if (streamHandle != 0L &&
            (ev.isFromSource(InputDevice.SOURCE_MOUSE) || ev.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE)
        ) {
            if (mouseForwarder?.padAsPointer(ev) == true) return true
            if (padSession) return strayPadPointer(ev) || super.dispatchTouchEvent(ev)
            mouseForwarder?.let { if (it.onTouchEvent(ev)) return true }
        }
        if (menuPointer.takes(ev)) return true
        return super.dispatchTouchEvent(ev)
    }

    /** A grabbed mouse's motion that no view took. In a stream the capture view takes it. */
    override fun dispatchTrackballEvent(ev: MotionEvent): Boolean =
        menuPointer.takes(ev) || super.dispatchTrackballEvent(ev)

    /** The OS is the source of truth for pointer capture (it releases on focus loss). */
    override fun onPointerCaptureChanged(hasCapture: Boolean) {
        super.onPointerCaptureChanged(hasCapture)
        mouseForwarder?.onCaptureChanged(hasCapture)
        menuPointer.sync()
    }

    /** Keys that drive the console UI — D-pad + face buttons; used to classify the last input source. */
    private fun isConsoleNavKey(kc: Int): Boolean = when (kc) {
        KeyEvent.KEYCODE_DPAD_UP, KeyEvent.KEYCODE_DPAD_DOWN, KeyEvent.KEYCODE_DPAD_LEFT,
        KeyEvent.KEYCODE_DPAD_RIGHT, KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_ENTER,
        -> true
        else -> KeyEvent.isGamepadButton(kc)
    }

    /** Does [url] resolve to the host [live] is already streaming? */
    private fun targetsHost(url: String, live: SessionGate.Live): Boolean {
        val parsed = DeepLinks.parse(url) as? DeepLinkResult.Parsed ?: return false
        val target = DeepLinks.resolveHost(parsed.link, KnownHostStore(this).all())
        return target is HostResolution.Record && target.host.id == live.hostId
    }
}
