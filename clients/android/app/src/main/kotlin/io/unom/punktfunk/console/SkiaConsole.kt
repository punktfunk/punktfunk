package io.unom.punktfunk.console

import android.app.ActivityManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.res.Resources
import android.hardware.usb.UsbManager
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.res.stringResource
import io.unom.punktfunk.CONNECT_TIMEOUT_MS
import io.unom.punktfunk.ConnectErrors
import io.unom.punktfunk.DialSpec
import io.unom.punktfunk.DisplayTargets
import io.unom.punktfunk.HostActions
import io.unom.punktfunk.HostProfiles
import io.unom.punktfunk.HostRecords
import io.unom.punktfunk.HostServices
import io.unom.punktfunk.JniHostNative
import io.unom.punktfunk.ProfilesAnswer
import io.unom.punktfunk.PadFinger
import io.unom.punktfunk.PROFILE_LOCKED
import io.unom.punktfunk.PresetStore
import io.unom.punktfunk.Settings
import io.unom.punktfunk.SettingsStore
import io.unom.punktfunk.SpeedTestPhase
import io.unom.punktfunk.StreamPreset
import io.unom.punktfunk.UNLOCK_PASSWORD
import io.unom.punktfunk.Unlock
import io.unom.punktfunk.appVersion
import io.unom.punktfunk.awaitPendingCode
import io.unom.punktfunk.deviceName
import io.unom.punktfunk.effectiveFor
import io.unom.punktfunk.isForwarded
import io.unom.punktfunk.isPadTouch
import io.unom.punktfunk.launcherFiles
import io.unom.punktfunk.matches
import io.unom.punktfunk.padAxes
import io.unom.punktfunk.padClick
import io.unom.punktfunk.padFingers
import io.unom.punktfunk.pinTitleShortcut
import io.unom.punktfunk.runSpeedTest
import io.unom.punktfunk.shortcutId
import io.unom.punktfunk.kit.DsBluetooth
import io.unom.punktfunk.kit.DsDevice
import io.unom.punktfunk.kit.Feel
import io.unom.punktfunk.kit.Gamepad
import io.unom.punktfunk.kit.HostText
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.NativeBridge.ConsolePush
import io.unom.punktfunk.kit.PlayerNumbers
import io.unom.punktfunk.kit.ProfilePick
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.VideoDecoders
import io.unom.punktfunk.kit.deviceBodyVibrator
import io.unom.punktfunk.kit.discovery.DiscoveredHost
import io.unom.punktfunk.kit.discovery.HostAddr
import io.unom.punktfunk.kit.discovery.HostDiscovery
import io.unom.punktfunk.kit.library.LibraryCache
import io.unom.punktfunk.kit.link.DeepLinkResult
import io.unom.punktfunk.kit.link.DeepLinks
import io.unom.punktfunk.kit.link.HostResolution
import io.unom.punktfunk.kit.link.StartScreen
import io.unom.punktfunk.kit.link.host
import io.unom.punktfunk.kit.library.LibraryClient
import io.unom.punktfunk.kit.library.MgmtReply
import io.unom.punktfunk.kit.library.RunningGame
import io.unom.punktfunk.kit.security.ClientIdentity
import io.unom.punktfunk.kit.security.HostPins
import io.unom.punktfunk.kit.security.IdentityHolder
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.kit.security.KnownHostStore
import io.unom.punktfunk.kit.security.nowSecs
import io.unom.punktfunk.models.ActiveSession
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener

/**
 * The Skia console (`crates/client/pf-console-ui`, drawn by native over EGL — design
 * `android-skia-console-port.md`) as this app holds it: ONE instance for the process, created
 * lazily and never torn down while the app lives, so the console's screen stack survives a trip
 * through the stream exactly as the desktop's does (the shelf is where you left it when the game
 * exits). [SkiaConsoleShell] attaches a surface, the pad probes and the overlays to it while the
 * console is on screen; between, it idles parked.
 *
 * This object is the console's adapter over [HostServices] (`ConsoleShared` / `LibraryShared` /
 * `ConsoleBus` on the native side): it turns the console's commands and asks (`OverlayAction`)
 * into a dial, a pairing, a wake, the library pipeline, the settings round-trip, a clipboard
 * write or a task-to-back, and their results into bridge JSON. Host facts live in [services];
 * what the console itself changes lives in [state], which only the main thread reaches.
 * Everything blocking runs on its own executor; every native call is cheap.
 */
object SkiaConsole {
    private const val TAG = "pf.console"

    /**
     * On-glass triage switch: `adb shell setprop debug.punktfunk.console_backend none` makes the
     * app behave as if the native console host were absent (the touch UI fronts everything, a
     * controller drives it through Compose focus). Anything else = the console.
     */
    private const val BACKEND_PROP = "debug.punktfunk.console_backend"

    /** Where the console-owned settings keys (`library_view`, `reduce_motion`, …) persist. */
    internal const val PREFS = "punktfunk_console_settings"

    /** Written once by [ensure] before the event thread starts; `0` until then. */
    @Volatile
    internal var handle = 0L
        private set

    /**
     * False once the console has proven it cannot draw — the native create failed, or the render
     * thread died (a GL context that never came up, or one Android reclaimed and that would not
     * come back). Compose observes it: `App` folds it into the gamepad-UI gate, so the answer to a
     * dead console is the touch UI — not the gray, never-painted `SurfaceView` the shell would
     * otherwise sit on for the rest of the process.
     */
    var healthy by mutableStateOf(true)
        private set

    /** The field the console opened for the system keyboard; [SkiaConsoleShell] shows it. */
    internal var systemEntry by mutableStateOf<SystemEntry?>(null)
        private set

    internal var appContext: Context? = null
        private set

    /** The presence sweep's cadence. */
    private val main = Handler(Looper.getMainLooper())
    internal val ioPool = Executors.newCachedThreadPool { r -> Thread(r, "pf-console-io").apply { isDaemon = true } }
    /** One thread, so pad lists reach the console in the order they were asked for. */
    private val padPool = Executors.newSingleThreadExecutor { r -> Thread(r, "pf-console-pads").apply { isDaemon = true } }
    private var eventThread: Thread? = null
    private val running = AtomicBoolean(false)

    // Services.
    /** Dial, pin, wake and presence: every host fact the console shows comes from here. */
    internal lateinit var services: HostServices
        private set
    internal lateinit var presetStore: PresetStore
        private set
    private lateinit var settingsStore: SettingsStore
    internal lateinit var identities: IdentityHolder
        private set
    internal val identity: ClientIdentity? get() = identities.current
    private var discovery: HostDiscovery? = null

    /** Everything the console changes after [ensure]; the main thread reaches it, nothing else. */
    internal val state = MainConfined(ConsoleState())

    // ---- availability -------------------------------------------------------------------

    /**
     * Whether the console can front the gamepad UI on this device: the native host must be in
     * this build (every shipping ABI today — see `nativeConsoleAvailable`) and the triage sysprop
     * must not say `none`.
     */
    fun wanted(): Boolean {
        val available = runCatching { NativeBridge.nativeConsoleAvailable() }.getOrDefault(false)
        if (!available) return false
        return backendProp() != "none"
    }

    /**
     * Why the console cannot front the gamepad UI here, or null when it can — for the settings
     * screen to print under the switch that asks for it.
     *
     * `App` gates the console on `wanted() && healthy` on top of the user's own setting, and those
     * two terms are the ONLY ones that can veto "Always": the mode, the attached pad, the TV check
     * and the dev flag are ORed together, so a device where the console never comes up ignores
     * every one of them. Without a note the switch looks broken rather than overruled. Reads
     * [healthy] as Compose state, so the note appears as soon as the console dies.
     */
    @Composable
    fun unavailable(): String? = when {
        !wanted() -> stringResource(R.string.android_console_unavailable_build)
        !healthy -> stringResource(R.string.android_console_unavailable_failed)
        else -> null
    }

    private fun backendProp(): String = runCatching {
        val cls = Class.forName("android.os.SystemProperties")
        cls.getMethod("get", String::class.java, String::class.java)
            .invoke(null, BACKEND_PROP, "") as String
    }.getOrDefault("").trim().lowercase()

    // ---- lifecycle -----------------------------------------------------------------------

    /**
     * Build the console if it does not exist yet. Idempotent; call from the main thread. Returns
     * the native handle (`0` = the console could not be built; [healthy] is false and the touch
     * UI takes over).
     *
     * @param link a `punktfunk://` URL waiting to be routed, taken here so its connect is up
     *   before the surface draws a frame: as the entry of the console this call builds, else
     *   through [handleDeepLink]. A console built on a link it refuses opens on the host list.
     */
    fun ensure(context: Context, initial: Settings, link: String? = null): Long {
        if (handle != 0L) {
            link?.let { handleDeepLink(it); state.now { entryLink = it } }
            return handle
        }
        val app = context.applicationContext
        appContext = app
        services = HostServices(KnownHostStore(app), JniHostNative(app))
        identities = IdentityHolder.shared(app)
        presetStore = PresetStore(app)
        settingsStore = SettingsStore(app)
        state.now { settings = initial }
        val prefs = app.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val base = prefs.getString("json", null)?.let { runCatching { JSONObject(it) }.getOrNull() }
        val presets = presetStore.all()
        val opts = JSONObject()
            .put("device_name", deviceName(app))
            .put("version", appVersion(app))
            // The app's languages, most preferred first: the console's text follows.
            .put("languages", JSONArray(io.unom.punktfunk.languageTags(app)))
            .put("gpu_cache_bytes", gpuCacheBytes(app))
            // The touch shell exists as a fallback on phones/tablets but not on a TV —
            // gates the console's own "Controller-optimized UI" off switch.
            .put("fallback_ui", !io.unom.punktfunk.isTvDevice(app))
            // No clipboard worth copying a link to on a TV.
            .put("tv", io.unom.punktfunk.isTvDevice(app))
            // The same MediaCodec answer the Hello advertises by: without a real AV1
            // decoder the codec row marks AV1 unsupported instead of offering a dead pick.
            .put("av1_ok", VideoDecoders.decodableCodecBits() and 4 != 0)
            // The HDR row asks once before it turns on where HDR comes out darker than SDR.
            .put(
                "hdr_no_headroom",
                io.unom.punktfunk.displayHdr(context, initial.secondScreen) == io.unom.punktfunk.DisplayHdr.NoHeadroom,
            )
            // A player whose language the tray cannot type gets the system IME for every field
            // but a password: composition, candidates and dictation live there.
            .put(
                "system_keyboard",
                needsSystemKeyboard(imeLanguageTag(app), io.unom.punktfunk.languageTags(app).firstOrNull().orEmpty()),
            )
            // Answers `FetchProfiles`, so a connect checks the box's profiles first.
            .put("profiles", true)
            // Takes each launch's password out of the console (`nativeConsoleTakeUnlock`) and
            // reports a `profile-locked` close as phase 7, so the console asks for it.
            .put("prompts_unlock", true)
            // Answers `SetHidden` and `FetchHidden`, so a locked profile's game menu offers Hide.
            .put("hides", true)
            .put("settings", ConsoleJson.settings(initial, base))
            .put("presets", JSONArray(ConsoleJson.presets(presets)))
            .put("known_hosts", JSONObject(ConsoleJson.knownHosts(services.store.all())))
            .put("entry", startEntry(initial, link, presets))
        // A phone's own shape leads the Aspect row; a TV's panel is a standard one.
        if (!io.unom.punktfunk.isTvDevice(app)) {
            val (panel, safe) = io.unom.punktfunk.panelScreens(app, initial.secondScreen)
            opts.put("screen", JSONArray(panel.toList())).put("safe_area", JSONArray(safe.toList()))
        }
        handle = runCatching { NativeBridge.nativeConsoleCreate(opts.toString(), app.assets) }.getOrDefault(0L)
        if (handle == 0L) {
            Log.e(TAG, "console: native create failed")
            healthy = false // see [healthy] — the touch UI fronts everything from here
            return 0L
        }
        Log.i(TAG, "console: created (gpu cache ${gpuCacheBytes(app) shr 20} MB)")
        startEventThread()
        startServices(app)
        return handle
    }

    /**
     * The console's entry screen: `{}` for the host list, `{"library": row}` for the default
     * host's shelf, `{"stream": row}` to also dial its desktop. A [link] this console opens is
     * its own entry. Once per process — this runs inside [ensure], which returns early on every
     * later call.
     */
    private fun startEntry(
        s: Settings,
        link: String?,
        presets: List<StreamPreset>,
    ): JSONObject {
        if (link != null) {
            val ask = linkAsk(link) as? LinkAsk.Open ?: return JSONObject()
            state.now { entryLink = link }
            return ask.entry
        }
        val hosts = services.store.all()
        val start = StartScreen.resolve(s.startIn, s.defaultHost, hosts)
        val host = start.host ?: return JSONObject()
        Log.i(TAG, "console start: start_in=${s.startIn} default=${host.name}")
        val row = ConsoleJson.hostRow(host, null, presets)
        return JSONObject().put(if (start is StartScreen.Stream) "stream" else "library", row)
    }

    /**
     * Skia's resource budget: the desktop's (`DEFAULT_GPU_CACHE_BYTES`) from a 256 MB app heap
     * class up, 64 MB below it (design D11 — a 160 MB texture cache is how a TV box gets its
     * process killed).
     */
    private fun gpuCacheBytes(context: Context): Int {
        val am = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
        val classMb = am?.memoryClass ?: 128
        return if (classMb >= 256) 160 shl 20 else 64 shl 20
    }

    /** Held as one value so [resumeDiscovery] and [pauseDiscovery] name the same subscriber. */
    private val onDiscovered: (List<DiscoveredHost>) -> Unit = { list ->
        services.discovered = list
        // Learn names / wake MACs / mgmt ports from live adverts, as the desktop service does.
        ioPool.execute {
            var changed = false
            for (dh in list) {
                val kh = services.store.all().firstOrNull { it.matches(dh) } ?: continue
                if (services.store.learnName(kh, dh.name)) changed = true
                if (services.store.learnMac(kh, dh.mac)) changed = true
                dh.mgmtPort?.let { if (it != kh.mgmtPort) { services.store.learnMgmtPort(kh, it); changed = true } }
                if (dh.os.isNotEmpty() && dh.os != kh.os) { services.store.learnOs(kh, dh.os); changed = true }
            }
            state.launch { pushHosts(); if (changed) pushKnownHosts() }
        }
        pushHosts()
    }

    /**
     * Subscribe to the shared browse, ask it for a fresh answer and probe every saved host now —
     * the console is back on screen, or a dial that was holding the radio let go. Paired with
     * [pauseDiscovery], which drops the subscription; the browse itself ends only once nobody has
     * claimed it back.
     */
    internal fun resumeDiscovery() {
        discovery?.let {
            it.addListener(onDiscovered)
            it.rescan()
        }
        sweepNow()
    }

    /** Let the browse go, so the radio belongs to the stream that is about to start. */
    internal fun pauseDiscovery() {
        discovery?.removeListener(onDiscovered)
    }

    /** The device landed on another network: the browse was rebuilt, now ask the hosts. */
    private val onNetworkChanged: () -> Unit = { sweepNow() }

    /**
     * The reachability sweep — the whole of presence, every [SWEEP_MS], and at once on
     * [sweepNow]. Every saved host, including the ones on mDNS: an advert is a cache entry with a
     * 75-minute TTL that a suspending host sends no goodbye for, so trusting it would read a
     * sleeping machine as Online and, since Wake is gated on `!online`, leave it unwakeable.
     *
     * Only while the console is ON SCREEN (attached, the app in front): parked behind the touch
     * UI, a stream or Home there is nobody to show the pips to — and mid-stream the radio belongs
     * to the session. The timer keeps ticking so probes resume within a cadence of coming back.
     */
    private val sweep = object : Runnable {
        override fun run() {
            if (handle == 0L) return
            main.removeCallbacks(this)
            main.postDelayed(this, SWEEP_MS)
            if (state.now { onConnected == null } || discovery?.appVisible == false) return
            val saved = services.store.all()
            val live = services.discovered
            ioPool.execute {
                // A pinned host that answered somewhere else has moved, and the sweep followed it
                // so the dial and the library fetch go where it lives.
                val swept = services.sweep(saved) { kh -> live.firstOrNull { kh.matches(it) } }
                state.launch {
                    if (swept.changed || swept.moved) {
                        pushHosts()
                        if (swept.moved) pushKnownHosts()
                    }
                }
            }
        }
    }

    /** Probe now rather than at the next tick; the cadence restarts from here. */
    private fun sweepNow() {
        main.removeCallbacks(sweep)
        main.post(sweep)
    }

    private fun startServices(app: Context) {
        val load = identities.ensure()
        discovery = HostDiscovery.shared(app).also { it.addNetworkListener(onNetworkChanged) }
        resumeDiscovery()
        // Commands wait in [ConsoleState.heldCmds] until the identity load ends: a start entry
        // queues its shelf fetch and its connect's profile ask before that.
        ioPool.execute {
            runCatching { load.get() }
            state.launch { identitySettled() }
        }
        pushHosts()
    }

    /** The first identity load has ended: run the commands that waited for it, in order. */
    private fun ConsoleState.identitySettled() {
        val held = heldCmds ?: return
        heldCmds = null
        held.forEach { runCommands(it) }
    }

    /** Waits until the host of the call in flight asks its operator, then gives the console the code to show. */
    internal suspend fun showPendingCode() {
        val code = awaitPendingCode()
        if (handle != 0L) NativeBridge.nativeConsolePush(handle, ConsolePush.DEVICE_CODE, JSONObject.quote(code))
    }

    private fun startEventThread() {
        running.set(true)
        eventThread = Thread({
            while (running.get() && handle != 0L) {
                val json = runCatching { NativeBridge.nativeConsoleNextEvent(handle) }.getOrDefault("")
                if (json.isEmpty()) continue
                val ev = runCatching { JSONObject(json) }.getOrNull() ?: continue
                state.launch { onEvent(ev) }
            }
        }, "pf-console-events").apply { isDaemon = true; start() }
    }

    // ---- what the composable attaches ------------------------------------------------------

    fun attach(
        onConnected: (ActiveSession) -> Unit,
        onSettingsChange: (Settings) -> Unit,
        onQuit: () -> Unit,
        onPadAction: (JSONObject) -> Unit,
        onFeel: (Feel) -> Unit,
        onAnnounce: (String) -> Unit,
        onSaveLauncherFile: (String, String) -> Unit,
        onSaveLauncherFiles: (List<Pair<String, String>>) -> Unit,
    ) {
        state.now {
            this.onConnected = onConnected
            this.onSettingsChange = onSettingsChange
            this.onQuit = onQuit
            this.onPadAction = onPadAction
            this.onFeel = onFeel
            this.onAnnounce = onAnnounce
            this.onSaveLauncherFile = onSaveLauncherFile
            this.onSaveLauncherFiles = onSaveLauncherFiles
        }
        resumeDiscovery()
        watchWhile(attached = true)
        // The touch UI may have paired/forgotten/edited hosts or presets while we were away.
        pushHosts()
        pushKnownHosts()
        if (handle != 0L) NativeBridge.nativeConsolePush(handle, ConsolePush.PRESETS, ConsoleJson.presets(presetStore.all()))
    }

    fun detach() {
        // Parked behind the touch UI, which runs the browse itself: hold it here too and the two
        // screens would both be subscribers, so neither could ever quiet it for a measurement.
        pauseDiscovery()
        // The touch UI watches its own shelf.
        watchWhile(attached = false)
        state.now {
            onConnected = null
            onSettingsChange = null
            onQuit = null
            onPadAction = null
            onFeel = null
            onAnnounce = null
            onSaveLauncherFile = null
            onSaveLauncherFiles = null
        }
    }

    /**
     * Settings changed, in the touch UI, a link or the console itself: the console reads the new
     * snapshot next, and the rows follow Auto-wake.
     */
    fun settingsChanged(s: Settings) {
        state.now { settings = s }
        if (handle == 0L) return
        val prefs = appContext?.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val base = prefs?.getString("json", null)?.let { runCatching { JSONObject(it) }.getOrNull() }
        NativeBridge.nativeConsolePush(handle, ConsolePush.SETTINGS, ConsoleJson.settings(s, base).toString())
        pushHosts()
    }

    /** The preset catalog changed (the touch settings edited it). */
    fun presetsChanged() {
        if (handle == 0L) return
        NativeBridge.nativeConsolePush(handle, ConsolePush.PRESETS, ConsoleJson.presets(presetStore.all()))
        pushHosts()
    }

    /** The host store changed outside the console (touch UI pairing / forget). */
    fun hostsChanged() {
        if (handle == 0L) return
        pushHosts()
        pushKnownHosts()
    }

    /** A session the console started (or any session) has ended; [reason] = the abnormal one. */
    fun sessionEnded(reason: String?) {
        if (handle == 0L) return
        NativeBridge.nativeConsoleSessionPhase(handle, 3, reason.orEmpty())
        resumeDiscovery()
    }

    /** Re-root the console on a host's shelf (a game launched from it just exited; a deep link). */
    fun openLibrary(hostId: String, pinId: String?) {
        if (handle == 0L) return
        val kh = services.store.byId(hostId) ?: return
        val presets = presetStore.all()
        val pin = pinId?.let { id -> presets.firstOrNull { it.id == id } }
        val entry = JSONObject().put("library", ConsoleJson.hostRow(kh, pin, presets))
        NativeBridge.nativeConsolePush(handle, ConsolePush.NAVIGATE, entry.toString())
    }

    /**
     * A `punktfunk://` link while the console is up: the console re-roots on the link's shelf
     * and connects, as a press on that card would, or opens Pair for a host not paired yet. The link [ensure] routed is skipped once.
     */
    fun handleDeepLink(url: String) {
        if (handle == 0L) return
        if (state.now { entryLink.also { entryLink = null } } == url) return
        when (val ask = linkAsk(url)) {
            is LinkAsk.Open -> NativeBridge.nativeConsolePush(handle, ConsolePush.NAVIGATE, ask.entry.toString())
            is LinkAsk.Notice -> notice(ask.text)
            null -> {}
        }
    }

    /** What a link asks of the console: the entry that connects or pairs it, or why it does not. */
    private sealed interface LinkAsk {
        class Open(val entry: JSONObject) : LinkAsk
        class Notice(val text: String) : LinkAsk
    }

    /**
     * [url] as the console takes it; null for a URL that is not ours. Named-by-id and pinned is
     * the one-click contract. A host not paired yet opens the Pair screen, where the player
     * decides: a link never establishes trust. A paired host named by a guessable label or
     * address is a notice.
     */
    private fun linkAsk(url: String): LinkAsk? {
        val app = appContext ?: return null
        fun no(id: Int, vararg args: Any) = LinkAsk.Notice(app.getString(id, *args))
        val parsed = DeepLinks.parse(url)
        if (parsed is DeepLinkResult.Refused) {
            if (parsed.error == io.unom.punktfunk.kit.link.LinkError.NOT_OUR_SCHEME) return null
            return LinkAsk.Notice(parsed.message().words(app.resources))
        }
        val link = (parsed as DeepLinkResult.Parsed).link
        if (link.route != io.unom.punktfunk.kit.link.LinkRoute.CONNECT) {
            return no(R.string.link_route_unsupported, link.route.word)
        }
        // The link's preset rides as the row's pin: the shelf and the connect are that card's.
        val pin = link.preset?.let { ref ->
            val (preset, resolution) = presetStore.resolve(ref)
            if (resolution != io.unom.punktfunk.PresetResolution.FOUND) {
                return no(R.string.link_unknown_preset, ref)
            }
            preset
        }
        return when (val resolved = DeepLinks.resolveHost(link, services.store.all())) {
            is HostResolution.Record -> {
                val kh = resolved.host
                when {
                    link.pinConflict(kh) -> no(R.string.link_pin_conflict, kh.name)
                    kh.fpHex.isEmpty() || !kh.paired -> pairAsk(kh.copy(fpHex = kh.fpHex.ifEmpty { link.fp.orEmpty() }))
                    resolved is HostResolution.Confirm -> no(R.string.android_link_by_id_only, kh.name)
                    else -> LinkAsk.Open(
                        JSONObject()
                            .put("stream", ConsoleJson.hostRow(kh, pin, presetStore.all()))
                            .put("launch", link.launch ?: JSONObject.NULL),
                    )
                }
            }
            is HostResolution.Unknown -> {
                state.now { linkPins = HostPins(resolved.fp.orEmpty(), resolved.pq.orEmpty()) }
                pairAsk(
                    KnownHost(
                        address = resolved.address, port = resolved.port, name = resolved.name.orEmpty(),
                        fpHex = resolved.fp.orEmpty(), paired = false,
                    ),
                )
            }
            HostResolution.Ambiguous -> no(R.string.link_ambiguous_host, link.hostRef)
            HostResolution.Unresolvable -> no(R.string.link_host_not_saved)
        }
    }

    /** The console's Pair screen for [host], over Home; it saves nothing until the pairing lands. */
    private fun pairAsk(host: KnownHost) =
        LinkAsk.Open(JSONObject().put("pair", ConsoleJson.hostRow(host, null, presetStore.all())))

    internal fun openPair(host: KnownHost) {
        if (handle != 0L) NativeBridge.nativeConsolePush(handle, ConsolePush.NAVIGATE, pairAsk(host).entry.toString())
    }

    /**
     * The connected controllers, for the chip + settings rows, plus pads with no `InputDevice`.
     * Built on [padPool]: each pad's battery and motor reads are binder calls into the input
     * service, which can stall for seconds and must never hold the main thread.
     */
    internal fun padsChanged(driving: InputDevice?, extras: List<ConsoleJson.ExtraPad> = emptyList()) {
        val h = handle
        if (h == 0L) return
        val app = appContext
        padPool.execute {
            NativeBridge.nativeConsolePush(
                h,
                ConsolePush.PADS,
                ConsoleJson.pads(
                    Gamepad.pads(),
                    driving ?: Gamepad.firstPad(),
                    extras,
                    app?.let(::deviceBodyVibrator),
                    ConsoleJson.otherInputs(),
                    padAudio = app != null && padAudioOn(app),
                    board = PlayerNumbers.board,
                ),
            )
        }
    }

    /** A stream would play pad audio: a lane is on, and a DualSense is reachable — a wired one by
     *  its capture, else a Bluetooth one by its link. */
    private fun padAudioOn(app: Context): Boolean {
        val s = SettingsStore(app).load()
        if (!(s.padHaptics || s.padSpeaker)) return false
        val usb = app.getSystemService(Context.USB_SERVICE) as UsbManager
        val wired = usb.deviceList.values.any {
            it.vendorId == DsDevice.VID_SONY &&
                DsDevice.modelFor(it.productId).let { m -> m != null && m != DsDevice.Model.DUALSHOCK4 }
        }
        return if (wired) s.dsCapture else s.gamepadForwarding && DsBluetooth.usable(app)
    }

    /** The speaker volume saved for the pad the console keys [key], 0..100 (100 = unscaled). */
    fun padSpeakerVolume(context: Context, key: String): Int {
        val saved = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString("json", null)
        return ConsoleJson.padSpeakerVolume(saved?.let { runCatching { JSONObject(it) }.getOrNull() }, key)
    }

    /** Whether the console's input test (`ConsoleCmd::PadTest`) has the pad, not the menu. */
    internal fun padTesting(): Boolean = state.now { padTest != null }

    /** A pad key for the input test; false when no test is on and the menu takes it. */
    internal fun padTestKey(ev: KeyEvent): Boolean = padTestRead {
        it.key("${ev.deviceId}", Gamepad.padKeyCode(ev), ev.flags, ev.action == KeyEvent.ACTION_DOWN)
    }

    /** A pad's axes or touchpad for the input test; false when no test is on and the menu takes
     *  them. */
    internal fun padTestMotion(ev: MotionEvent): Boolean = padTestRead {
        val pad = "${ev.deviceId}"
        if (isPadTouch(ev)) {
            it.touch(pad, padFingers(ev), padClick(ev))
        } else if (ev.isFromSource(InputDevice.SOURCE_JOYSTICK) && ev.device?.let(::isForwarded) == true) {
            it.motion(pad, padAxes(ev))
        }
    }

    /** A captured Steam Controller's whole reading for the input test; false when none is on. */
    internal fun padTestSc2(reading: ConsoleJson.PadTest): Boolean = padTestRead { it.captured(reading) }

    /** Feeds the running input test and shows what it reads now; false when none is on. */
    private fun padTestRead(feed: (PadTestReading) -> Unit): Boolean = state.now {
        val test = padTest ?: return@now false
        feed(test)
        if (handle != 0L) NativeBridge.nativeConsolePush(handle, ConsolePush.PAD_TEST, test.reading().json())
        true
    }

    private fun setPadTest(c: JSONObject) {
        val on = c.optBoolean("on")
        state.now {
            // No name, or the empty one of a pad with no card, tests every controller.
            val pad = if (c.isNull("pad")) null else c.getString("pad").ifEmpty { null }
            padTest = if (on) PadTestReading(pad) else null
        }
    }

    // ---- model pushers -----------------------------------------------------------------------

    private fun pushHosts() {
        if (handle == 0L) return
        refreshHostState()
        NativeBridge.nativeConsolePush(
            handle,
            ConsolePush.HOSTS,
            ConsoleJson.hostRows(
                services.store.all(), services.discovered, services.reachable, presetStore.all(),
                state.now { settings.autoWakeEnabled }, services.hostActions, services.nowPlaying, appContext?.resources, services.screens,
                asked = services.asked,
            ),
        )
    }

    /**
     * Keep each paired, reachable host's advertised actions and running title fresh, mirroring
     * the desktop's `ServiceState::refresh_host_state`.
     *
     * Actions run on a slow TTL and never when a menu opens: the row list has to be SETTLED
     * before the menu draws, or rows would appear under a cursor already moving toward
     * something else — and two of those rows shut a machine down. What a host has UP changes
     * between two visits to the carousel, so it gets its own, far shorter one.
     */
    private fun refreshHostState() {
        val id = identity ?: return
        val now = android.os.SystemClock.elapsedRealtime()
        for (h in services.store.all()) {
            if (!h.answers) continue
            // Reachable means it answered the probe — an advert would say yes for a host that
            // is asleep, and this asks it a question only a live host can answer.
            if (h.id !in services.reachable) continue
            val (addr, mgmt, fp) = Triple(h.address, h.effectiveMgmtPort, h.fpHex)
            val port = h.port
            // Stamp BEFORE the request, so a slow host cannot make every push spawn another.
            if (now - (services.nowPlayingAt[fp] ?: 0L) >= NOW_PLAYING_TTL_MS) {
                services.nowPlayingAt[fp] = now
                ioPool.execute {
                    val up = LibraryClient.fetchRunning(addr, mgmt, id, pins(fp), port)
                    state.launch { recordNowPlaying(fp, up) }
                }
            }
            if (now - (services.screensAt[fp] ?: 0L) >= SCREENS_TTL_MS) {
                services.screensAt[fp] = now
                ioPool.execute {
                    val found = DisplayTargets.fetch(id, addr, mgmt, pins(fp), port)
                    state.launch { recordScreens(fp, found) }
                }
            }
            if (now - (services.hostActionsAt[fp] ?: 0L) < HOST_ACTIONS_TTL_MS) continue
            services.hostActionsAt[fp] = now
            ioPool.execute {
                val found = HostActions.list(id, addr, mgmt, pins(fp), port)
                state.launch {
                    services.hostActions[fp] = found
                    pushHosts()
                }
            }
        }
    }

    /**
     * Adopt a `/status` answer as the carousel's "▶ <title>" line and its Resume. Re-pushes only
     * on a real change, so a host answering every [NOW_PLAYING_TTL_MS] does not churn the
     * snapshot generation.
     */
    internal fun recordNowPlaying(fpHex: String, games: List<RunningGame>) {
        val up = games.filter { it.isUp }
        if (services.nowPlaying[fpHex] == up) return
        services.nowPlaying[fpHex] = up
        pushHosts()
    }

    /** Adopt a `/display/targets` answer; null drops the Screen section. Re-pushes only on a change. */
    private fun recordScreens(fpHex: String, found: DisplayTargets.Targets?) {
        if (services.screens[fpHex] == found) return
        if (found == null) services.screens.remove(fpHex) else services.screens[fpHex] = found
        pushHosts()
    }

    private fun pushKnownHosts() {
        if (handle == 0L) return
        NativeBridge.nativeConsolePush(handle, ConsolePush.KNOWN_HOSTS, ConsoleJson.knownHosts(services.store.all()))
    }

    internal fun notice(text: String) {
        if (handle != 0L) NativeBridge.nativeConsolePush(handle, ConsolePush.NOTICE, JSONObject.quote(text))
    }

    /**
     * What the held session knows, read on the hold's own poll: that its first frame is here, which
     * starts the hold's limits, and the host's refusal, which the hold says.
     */
    private fun tellHold() {
        val res = appContext?.resources ?: return
        val session = state.now { pendingSession } ?: return
        if (NativeBridge.nativeFrameArrived(session.handle)) {
            NativeBridge.nativeConsolePush(handle, ConsolePush.FIRST_PICTURE, "true")
        }
        val said = HostText.message(NativeBridge.nativeLaunchRefusal(session.handle)) ?: return
        NativeBridge.nativeConsolePush(handle, ConsolePush.LAUNCH_REFUSED, JSONObject.quote(said.words(res)))
    }

    /** The system keyboard finished: [typed] replaces the field's text, and the field closes. */
    fun finishEntry(typed: String) {
        val entry = systemEntry ?: return
        systemEntry = null
        if (handle == 0L) return
        val (erase, text) = entry.replacement(typed)
        repeat(erase) { NativeBridge.nativeConsoleKey(handle, 7, false, false) }
        NativeBridge.nativeConsoleText(handle, text)
        NativeBridge.nativeConsoleKey(handle, 4, false, false)
    }

    /** The system keyboard was dismissed: the field closes as it was (Escape). */
    fun cancelEntry() {
        systemEntry ?: return
        systemEntry = null
        if (handle != 0L) NativeBridge.nativeConsoleKey(handle, 6, false, false)
    }

    // ---- events from the console ---------------------------------------------------------

    private fun ConsoleState.onEvent(ev: JSONObject) {
        when {
            ev.has("cmds") -> {
                val cmds = ev.getJSONArray("cmds")
                val held = heldCmds
                if (held != null) held.add(cmds) else runCommands(cmds)
            }
            ev.has("pictures") -> answerPictureAsks(ev.getJSONArray("pictures"))
            ev.has("action") -> onAction(ev.get("action"))
            ev.has("feel") -> onFeel?.invoke(Feel.from(ev.getJSONObject("feel")))
            ev.has("edit_text") -> systemEntry = SystemEntry.from(ev.getJSONObject("edit_text"))
            ev.has("editing") -> if (!ev.optBoolean("editing")) systemEntry = null
            // The Skia surface has no accessibility node tree, so the focused row is spoken
            // instead. Already de-duplicated by the render thread: this fires only on a change.
            ev.has("announce") -> onAnnounce?.invoke(ev.optString("announce"))
            ev.has("settings") -> onSettingsSaved(ev.getJSONObject("settings"))
            ev.has("gles") -> Log.i(TAG, "console: GLES ${ev.optInt("gles")}")
            ev.has("dead") -> {
                Log.e(TAG, "console: render thread died: ${ev.optString("dead")}")
                healthy = false // the touch UI takes over; only a process restart tries again
                dropHeldSession()
            }
        }
    }

    /** Close the session the launch hold keeps and tell the console it ended: nothing will show it. */
    private fun ConsoleState.dropHeldSession() {
        val s = pendingSession ?: return
        pendingSession = null
        ioPool.execute { NativeBridge.nativeClose(s.handle) }
        if (handle != 0L) NativeBridge.nativeConsoleSessionPhase(handle, 3, "")
    }

    private fun ConsoleState.onSettingsSaved(j: JSONObject) {
        appContext?.getSharedPreferences(PREFS, Context.MODE_PRIVATE)?.edit()
            ?.putString("json", j.toString())?.apply()
        val next = ConsoleJson.applySettings(settings, j)
        if (next != settings) adoptSettings(next)
    }

    /** Store [next] and hand it to the app, whose [settingsChanged] pushes it back to the console. */
    private fun ConsoleState.adoptSettings(next: Settings) {
        settings = next
        settingsStore.save(next)
        onSettingsChange?.invoke(next)
    }

    private fun ConsoleState.onAction(action: Any) {
        when (action) {
            is String -> when (action) {
                "Quit" -> onQuit?.invoke()
                "CancelConnect" -> {
                    dial?.cancel()
                    dial = null
                    // A cancel after the dial landed still has a session to let go of.
                    pendingSession?.let { s -> ioPool.execute { NativeBridge.nativeClose(s.handle) } }
                    pendingSession = null
                    resumeDiscovery()
                }
                // The console's launch hold is done — the game is up, or the player asked to
                // see. Only now does the stream view replace it; detached, nothing will.
                "ShowStream" -> {
                    val take = onConnected
                    if (take == null) dropHeldSession()
                    else pendingSession?.let { s -> pendingSession = null; take(s) }
                }
            }
            is JSONObject -> {
                action.optJSONObject("Launch")?.let { onLaunch(it) }
                action.optString("CopyText").takeIf { action.has("CopyText") }?.let { text ->
                    val cm = appContext?.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                    cm?.setPrimaryClip(ClipData.newPlainText("punktfunk", text))
                }
                action.optJSONObject("PinShortcut")?.let(::pinShortcut)
                action.optJSONObject("SaveLauncherFile")?.let { a ->
                    onSaveLauncherFile?.invoke(a.optString("title"), a.optString("url"))
                }
                action.optJSONObject("SaveLauncherFiles")?.let { saveLauncherFiles(it.optString("url")) }
            }
        }
    }

    /**
     * `OverlayAction::PinShortcut`: the title's link as a home-screen shortcut. The record and
     * the cached shelf the link names give the shortcut its key and its poster: the link's
     * profile's shelf, else the console's.
     */
    private fun pinShortcut(a: JSONObject) {
        val app = appContext ?: return
        val url = a.optString("url")
        val title = a.optString("title")
        val link = (DeepLinks.parse(url) as? DeepLinkResult.Parsed)?.link ?: return
        val host = (DeepLinks.resolveHost(link, services.store.all()) as? HostResolution.Record)?.host ?: return
        val me = identity
        ioPool.execute {
            val posters = link.launch?.let { id ->
                LibraryCache.standard(app.cacheDir)
                    .load(LibraryCache.keyFor(host, host.fpHex), link.asProfile ?: consoleProfile(host))
                    ?.games?.firstOrNull { it.id == id }?.art?.posterCandidates
            }.orEmpty()
            val key = shortcutId(host.id, link.launch, link.preset)
            pinTitleShortcut(app, me, host, posters, url, title, key)?.let { state.launch { notice(it) } }
        }
    }

    /**
     * `OverlayAction::SaveLauncherFiles`: a launcher file for each title of the host the link
     * names, from the shelf the console last cached for it, carrying the link's preset.
     */
    private fun saveLauncherFiles(url: String) {
        val app = appContext ?: return
        val link = (DeepLinks.parse(url) as? DeepLinkResult.Parsed)?.link ?: return
        val host = (DeepLinks.resolveHost(link, services.store.all()) as? HostResolution.Record)?.host ?: return
        ioPool.execute {
            val games = LibraryCache.standard(app.cacheDir)
                .load(LibraryCache.keyFor(host, host.fpHex), link.asProfile ?: consoleProfile(host))?.games.orEmpty()
            val files = launcherFiles(host, games, link.preset)
            state.launch {
                if (files.isEmpty()) notice(app.getString(R.string.android_launcher_files_none))
                else onSaveLauncherFiles?.invoke(files)
            }
        }
    }

    /**
     * `OverlayAction::Launch` — the console asked for a session. The trust decision was the
     * console's (an unpaired host went to its Pair screen first), so this is the dial itself
     * ([HostServices.dial]): pinned by the row's fingerprint, with the host's bound preset or the
     * pinned card's one-off and the host's overrides for a cached title. The password the
     * console's prompt typed rides the first dial and is wiped once it returns; a `profile-locked`
     * close reopens that prompt. The result lands on main, beside `CancelConnect`.
     */
    private fun ConsoleState.onLaunch(a: JSONObject) {
        // Taken first, so a launch that dials nothing still wipes it.
        val unlock = takeUnlock()
        val app = appContext
        if (app == null) {
            unlock?.wipe()
            return
        }
        val fp = a.optString("fp_hex")
        // The record the row's pin names — never the other OS saved at the same address — and
        // dialled where IT says: the last sweep may have followed the host to a new address. An
        // unpinned row is the placeholder at its address.
        val kh = services.store.resolve(fp, a.optString("addr"), a.optInt("port"))
        val addr = kh?.address ?: a.optString("addr")
        val port = kh?.port ?: a.optInt("port")
        val launchId = a.optString("launch").takeIf { a.has("launch") && !a.isNull("launch") && it.isNotEmpty() }
        val presetId = a.optString("preset").takeIf { a.has("preset") && !a.isNull("preset") && it.isNotEmpty() }
        val profile = a.optString("profile").takeIf { a.has("profile") && !a.isNull("profile") && it.isNotEmpty() }
        val id = identity
        if (id == null) {
            unlock?.wipe()
            NativeBridge.nativeConsoleSessionPhase(handle, 2, identities.blockedMessage())
            return
        }
        // The catalog cached for the profile this launch plays as: it holds the host's overrides
        // for the title.
        val entry = launchId?.let { id ->
            LibraryCache.standard(app.cacheDir).load(LibraryCache.keyFor(kh, fp), profile)?.games?.firstOrNull { it.id == id }
        }
        // A saved host with an invite is joined through it ([HostServices.open]).
        val joins = kh?.invite != null
        val preset: StreamPreset? = presetStore.resolveFor(kh, presetId, launchId)
        val effective = settings.effectiveFor(preset)
        val ticket = HostServices.Ticket()
        dial = ticket
        NativeBridge.nativeConsoleSessionPhase(handle, 0, "")
        pauseDiscovery() // the Wi-Fi radio belongs to the stream session now
        val spec = DialSpec(
            effective, id, addr, port, fp, launchId,
            dialer = if (launchId != null) "console/library" else "console/desktop",
            timeoutMs = CONNECT_TIMEOUT_MS,
            preset = preset,
            profile = profile,
            // The console asks; its yes rides the launch, and the one after a password prompt.
            takeOver = a.optBoolean("take_over"),
            // Its profiles list only at an address, so the prompt would have none to unlock.
            promptsUnlock = !joins,
            overrides = entry?.overrides,
            pqPin = services.advertisedPq(fp),
        )
        // A host the dial saves by what it presented is named by its advert, else its address.
        val name = services.discovered.firstOrNull { it.host == addr && it.port == port }?.name ?: addr
        // A dial the host parks for its operator narrates the approval wait (phase 6), whose card
        // shows the code: the code goes first.
        val watch = state.launch {
            showPendingCode()
            NativeBridge.nativeConsoleSessionPhase(handle, 6, "")
        }
        state.launch {
            val dialed = try {
                services.dial(spec, kh, name, ticket = ticket, unlock = unlock)
            } finally {
                unlock?.wipe()
            }
            watch.cancel()
            // The join renewed the invite, or found it ended.
            if (joins) {
                pushHosts(); pushKnownHosts()
            }
            if (dialed is HostServices.Cancelled) return@launch
            dial = null
            if (dialed is HostServices.Connected) {
                // A first dial to a host not saved yet saved what the host presented, so the next
                // connect is silent.
                if (dialed.pinned) {
                    pushHosts(); pushKnownHosts()
                }
                val h = dialed.session.handle
                val session = dialed.session
                    .copy(launchedFromLibrary = launchId != null, libraryPresetId = presetId)
                // The console learns the dial landed and keeps the screen while its launch hold
                // waits on the title; `ShowStream` releases the session. Only the shell knows
                // whether it holds: a desktop starts none. A console whose
                // render thread died never sends `ShowStream`, so it holds nothing.
                NativeBridge.nativeConsoleSessionPhase(handle, 1, "")
                val take = onConnected
                when {
                    healthy && NativeBridge.nativeConsoleHoldsLaunch(handle) ->
                        pendingSession = session
                    take != null -> take(session)
                    // Nothing on screen to hand it to (the console is parked behind a
                    // stream): close it rather than leave the host feeding a session
                    // nobody will ever see.
                    else -> ioPool.execute { NativeBridge.nativeClose(h) }
                }
            } else if (dialed is HostServices.Failed) {
                // The console decides whether the pick goes: it reads the host's list first.
                NativeBridge.nativeConsolePush(handle, ConsolePush.DIAL_END, dialEnd(dialed.token, dialed.said, app.resources, joins))
                resumeDiscovery()
            }
        }
    }

    /** The password the console's prompt typed for the launch it just raised, or `null`. */
    private fun takeUnlock(): Unlock? {
        val stays = BooleanArray(1)
        val secret = NativeBridge.nativeConsoleTakeUnlock(handle, stays) ?: return null
        return Unlock(UNLOCK_PASSWORD, secret, staySignedIn = stays[0])
    }

    // ---- commands from the console -----------------------------------------------------

    /** `ConsoleCmd::LoadLicenses`: the notices this APK bundles, for the console's Licences screen. */
    private fun loadLicenses() {
        val app = appContext ?: return
        ioPool.execute {
            val notices = runCatching {
                app.assets.open("THIRD-PARTY-NOTICES.txt").bufferedReader().use { it.readText() }
            }.getOrDefault(app.getString(R.string.about_notices_unavailable))
            val json = JSONArray()
                .put(JSONObject().put("heading", app.getString(R.string.about_third_party_heading)).put("text", notices))
                .toString()
            state.launch { if (handle != 0L) NativeBridge.nativeConsolePush(handle, ConsolePush.LICENSES, json) }
        }
    }

    /** Runs one batch the console queued. A unit variant is a bare string, one with fields `{"Name": {…}}`. */
    private fun runCommands(arr: JSONArray) {
        for (i in 0 until arr.length()) {
            when (val c = arr.opt(i)) {
                is String -> commands[c]?.invoke(JSONObject())
                is JSONObject -> for (name in c.keys()) c.optJSONObject(name)?.let { commands[name]?.invoke(it) }
            }
        }
    }

    /**
     * Every `ConsoleCmd` this shell runs, by serde name. `clients/shared/console-bridge-vectors.json`
     * holds one of each; a name missing here must be in [ignoredCommands].
     */
    internal val commands: Map<String, (JSONObject) -> Unit> = mapOf(
        // The console closed the card itself; a `null` here could close the next wake's.
        "CancelWake" to { _ -> services.wakes.next() },
        "Probe" to { _ -> resumeDiscovery(); pushHosts() },
        "LoadLicenses" to { _ -> loadLicenses() },
        "FetchLibrary" to { c -> fetchLibrary(c, refreshOnly = false) },
        "RefreshRunning" to { c -> tellHold(); fetchLibrary(c, refreshOnly = true) },
        "Pair" to ::pair,
        "RequestAccess" to ::requestAccess,
        "CancelPair" to { c -> state.now { accessRequest }?.let { (req, t) -> if (req == reqOf(c).toString()) t.cancel() } },
        "SendLogs" to ::sendLogs,
        "SpeedTest" to ::speedTest,
        "HostAction" to ::hostAction,
        "SetScreen" to ::setScreen,
        "EndGame" to this::endGame,
        "Install" to this::changeInstall,
        "SetHidden" to this::setHidden,
        "FetchHidden" to this::fetchHidden,
        "SaveHost" to ::saveHost,
        "UpdateHost" to ::updateHost,
        "AddHostAddress" to { c -> editAddresses(c) { given(c.optString("addr"), portOf(c, port)) } },
        "RemoveHostAddress" to { c -> editAddresses(c) { withoutAddress(c.optString("addr"), c.optInt("port")) } },
        "UseHostAddress" to { c -> editAddresses(c) { movedTo(c.optString("addr"), c.optInt("port")) } },
        "ForgetHost" to ::forgetHost,
        "UnpairHost" to ::unpairHost,
        "SavePreset" to ::savePreset,
        "DeletePreset" to { c -> presetStore.delete(c.optString("id")); pushPresets() },
        "Wake" to ::wake,
        "SetPin" to ::setPin,
        "FetchProfiles" to ::fetchProfiles,
        "FetchAvatar" to { c -> fetchAvatar(c) },
        "WakeProfile" to ::wakeProfile,
        "SetProfile" to ::setProfile,
        "BindPreset" to ::bindPreset,
        "SetClipboard" to ::setClipboard,
        "SetKeepAddress" to ::setKeepAddress,
        "PadTest" to ::setPadTest,
        "PadAction" to { c -> state.now { onPadAction }?.invoke(c) },
        "PadSession" to this::startPadSession,
        "LeavePadSession" to this::leavePadSession,
    )

    /** `ConsoleCmd`s this shell drops: it raises no prompt, so no `PromptAnswer` comes back. */
    internal val ignoredCommands = setOf("PromptAnswer")

    /**
     * The stream port of the saved host [fp] pins, where its management API answers without TCP.
     * 0 with no such record: HTTPS alone. A command names the mgmt port, not this.
     */
    internal fun streamPort(fp: String): Int = services.store.getByFp(fp)?.port ?: 0

    /**
     * What this device holds of the host named [fp], for a management call: its saved pins, else
     * the name alone.
     */
    internal fun pins(fp: String): HostPins = services.store.getByFp(fp)?.pins ?: HostPins(fp)

    private fun hostForKey(key: String): KnownHost? {
        val primary = ConsoleJson.hostKey(key)
        return services.store.all().firstOrNull { ConsoleJson.rowKey(it.fpHex, it.address, it.port) == primary }
    }

    /**
     * A manual entry has no pin yet. A saved host that answers at its address takes the address
     * onto its card ([HostServices.joinTyped]), said in a notice. Anything else renames the
     * placeholder at the address or adds one, whose address is the player's. A record pinned
     * there is another identity — the other OS of a dual-boot box — and keeps its name.
     */
    private fun saveHost(c: JSONObject) {
        val (addr, port) = DeepLinks.typedHost(c.optString("addr"), c.optInt("port"))
        val name = c.optString("name")
        val app = appContext ?: return
        ioPool.execute {
            val joined = services.joinTyped(addr, port)
            val existing = services.store.placeholderAt(addr, port)
            if (joined != null) {
                notice(app.getString(R.string.hosts_address_joined, joined.name))
            } else if (existing != null) {
                if (name.isNotEmpty()) services.store.save(existing.copy(name = name))
            } else {
                services.store.save(
                    KnownHost(
                        address = addr, port = port, name = name.ifEmpty { addr }, fpHex = "", paired = false,
                        addedAt = nowSecs(), addedAddresses = listOf(HostAddr(addr, port)),
                    ),
                )
            }
            pushHosts(); pushKnownHosts()
        }
    }

    private fun updateHost(c: JSONObject) {
        val kh = hostForKey(c.optString("key")) ?: return
        val name = c.optString("name").trim()
        val (addr, port) = DeepLinks.typedHost(c.optString("addr"), c.optInt("port"))
        services.store.save(kh.retyped(addr, port).copy(name = name.ifEmpty { addr }))
        pushHosts(); pushKnownHosts()
    }

    /** One edit of the Addresses list of the saved host [c] names by `key`, by a [KnownHost] rule. */
    private fun editAddresses(c: JSONObject, rule: KnownHost.() -> KnownHost) {
        val kh = hostForKey(c.optString("key")) ?: return
        services.store.save(kh.rule())
        pushHosts(); pushKnownHosts()
    }

    /** The command's `port`, or [own] when the console sent none: the host's own port. */
    private fun portOf(c: JSONObject, own: Int): Int = if (c.isNull("port")) own else c.optInt("port")

    /**
     * `ConsoleCmd::ForgetHost` — [HostRecords.forget]. A cleared default host is saved the way
     * the console's own settings edits are.
     */
    private fun forgetHost(c: JSONObject) {
        val app = appContext ?: return
        val kh = hostForKey(c.optString("key")) ?: return
        state.now { HostRecords.forget(app, services.store, kh, settings)?.let { adoptSettings(it) } }
        pushHosts(); pushKnownHosts()
    }

    /** `ConsoleCmd::SavePreset`: the console saved one preset whole, merged onto the stored one. */
    private fun savePreset(c: JSONObject) {
        val id = c.optString("id").takeIf { it.isNotEmpty() } ?: return
        val stored = presetStore.byId(id) ?: StreamPreset(id = id, name = "")
        val overrides = io.unom.punktfunk.SettingsOverlay.fromConsoleJson(
            c.optJSONObject("overrides") ?: JSONObject(), stored.overrides,
        )
        presetStore.save(stored.copy(name = c.optString("name"), overrides = overrides))
        pushPresets()
    }

    private fun pushPresets() {
        if (handle != 0L) NativeBridge.nativeConsolePush(handle, ConsolePush.PRESETS, ConsoleJson.presets(presetStore.all()))
    }

    /** `ConsoleCmd::UnpairHost` — [HostRecords.unpair]. */
    private fun unpairHost(c: JSONObject) {
        val kh = hostForKey(c.optString("key")) ?: return
        HostRecords.unpair(services.store, kh)
        pushHosts(); pushKnownHosts()
    }

    /** `ConsoleCmd::BindPreset` — [HostRecords.bindPreset]; a null `preset_id` clears. */
    private fun bindPreset(c: JSONObject) {
        val kh = hostForKey(c.optString("key")) ?: return
        val pid = c.optString("preset_id")
            .takeIf { c.has("preset_id") && !c.isNull("preset_id") && it.isNotEmpty() }
        val game = c.optString("game")
            .takeIf { c.has("game") && !c.isNull("game") && it.isNotEmpty() }
        HostRecords.bindPreset(services.store, kh, pid, game)
        pushHosts(); pushKnownHosts()
    }

    /** `ConsoleCmd::SetClipboard` — [HostRecords.setClipboard]. */
    private fun setClipboard(c: JSONObject) {
        val kh = hostForKey(c.optString("key")) ?: return
        HostRecords.setClipboard(services.store, kh, c.optBoolean("on"))
        pushHosts(); pushKnownHosts()
    }

    /** `ConsoleCmd::SetKeepAddress` — [HostRecords.setKeepAddress]. */
    private fun setKeepAddress(c: JSONObject) {
        val kh = hostForKey(c.optString("key")) ?: return
        HostRecords.setKeepAddress(services.store, kh, c.optBoolean("on"))
        pushHosts(); pushKnownHosts()
    }

    /** `ConsoleCmd::FetchProfiles`: ask the host who plays on it; the answer goes back keyed on its pin. */
    private fun fetchProfiles(c: JSONObject) {
        val addr = c.optString("addr"); val mgmt = c.optInt("mgmt"); val fp = c.optString("fp_hex")
        val id = identity
        val res = appContext?.resources ?: return
        ioPool.execute {
            val answer = if (id == null) {
                ProfilesAnswer.Failed(identities.blockedMessage())
            } else {
                HostProfiles.fetch(id, addr, mgmt, pins(fp), streamPort(fp))
            }
            val json = JSONObject().put("fp_hex", fp)
                .put("answer", JSONTokener(ConsoleJson.profilesAnswer(answer, res)).nextValue())
                .toString()
            state.launch { if (handle != 0L) NativeBridge.nativeConsolePush(handle, ConsolePush.PROFILES, json) }
        }
    }

    /**
     * `ConsoleCmd::WakeProfile`: start a stopped seat. A seat that does not start is pushed as
     * `seat_wake`; one that does is not, and the shell polls `FetchProfiles`.
     */
    private fun wakeProfile(c: JSONObject) {
        val addr = c.optString("addr"); val mgmt = c.optInt("mgmt"); val fp = c.optString("fp_hex")
        val profile = c.optString("id")
        val id = identity ?: return
        val res = appContext?.resources ?: return
        ioPool.execute {
            val json = seatWake(fp, profile, HostProfiles.wake(id, addr, mgmt, pins(fp), profile, streamPort(fp)), res)
                ?: return@execute
            state.launch { if (handle != 0L) NativeBridge.nativeConsolePush(handle, ConsolePush.SEAT_WAKE, json) }
        }
    }

    /** `ConsoleCmd::SetProfile`: save (or with no profile, clear) the pick on a host. */
    private fun setProfile(c: JSONObject) {
        val kh = hostForKey(c.optString("key")) ?: return
        HostRecords.savePick(services.store, kh, ProfilePick.fromJson(c.optJSONObject("profile")))
        pushHosts(); pushKnownHosts()
    }

    /** `ConsoleCmd::SetPin` — [HostRecords.setPin]. */
    private fun setPin(c: JSONObject) {
        val kh = hostForKey(c.optString("key")) ?: return
        HostRecords.setPin(services.store, kh, c.optString("preset_id"), c.optBoolean("pin"))
        pushHosts(); pushKnownHosts()
    }

    /**
     * `ConsoleCmd::SendLogs` — [io.unom.punktfunk.SendLogs], the same upload the touch home's
     * card menu runs; the result comes back here as a notice.
     */
    private fun sendLogs(c: JSONObject) {
        val addr = c.optString("addr"); val mgmt = c.optInt("mgmt"); val fp = c.optString("fp_hex")
        val hostName = c.optString("host_name").ifEmpty { addr }
        val id = identity
        if (id == null) {
            notice(identities.blockedMessage())
            return
        }
        val app = appContext ?: return
        ioPool.execute {
            val message = io.unom.punktfunk.SendLogs.toHost(app, id, addr, mgmt, pins(fp), hostName, streamPort(fp))
            state.launch { notice(message) }
        }
    }

    /**
     * `ConsoleCmd::SpeedTest` — [io.unom.punktfunk.runSpeedTest], the same measurement the touch
     * home's card menu runs. Only the PHASE crosses back: the console raised the takeover when
     * it sent the command, and owns clearing it.
     */
    private fun speedTest(c: JSONObject) {
        val key = c.optString("key")
        val addr = c.optString("addr"); val port = c.optInt("port"); val fp = c.optString("fp_hex")
        val id = identity
        if (id == null) {
            advanceSpeed(key, SpeedTestPhase.Failed(identities.blockedMessage()))
            return
        }
        // The probe blocks for its two-second burst on the IO pool, and the console keeps
        // drawing.
        val res = appContext?.resources ?: return
        ioPool.execute {
            kotlinx.coroutines.runBlocking {
                runSpeedTest(
                    services, id, addr, port, fp, res,
                    onProgress = { kbps -> state.launch { advanceSpeedProgress(key, kbps) } },
                ) { p -> state.launch { advanceSpeed(key, p) } }
            }
        }
    }

    private fun advanceSpeed(key: String, p: SpeedTestPhase) = pushSpeed(key, ConsoleJson.speedPhase(p))

    /** A mid-burst figure for the console's graph. */
    private fun advanceSpeedProgress(key: String, kbps: Int) =
        pushSpeed(key, ConsoleJson.speedProgress(kbps))

    /** [phase], a `SpeedPhase`'s JSON, for the speed test on [key]. */
    private fun pushSpeed(key: String, phase: String) {
        val json = JSONObject().put("key", key).put("phase", JSONTokener(phase).nextValue())
        NativeBridge.nativeConsolePush(handle, ConsolePush.SPEED, json.toString())
    }

    /**
     * Sleep / restart / shut the host down (`design/host-actions.md` §7) — the console already
     * confirmed a destructive one twice before raising this, and the host re-checks this
     * device's Host-power grant on arrival, so nothing is decided here.
     */
    private fun hostAction(c: JSONObject) {
        val addr = c.optString("addr"); val mgmt = c.optInt("mgmt"); val fp = c.optString("fp_hex")
        val hostName = c.optString("host_name").ifEmpty { addr }
        val actionId = c.optString("action_id"); val label = c.optString("label")
        val id = identity
        if (id == null) {
            notice(identities.blockedMessage())
            return
        }
        val res = appContext?.resources ?: return
        ioPool.execute {
            val message = HostActions.invoke(id, addr, mgmt, pins(fp), hostName, actionId, label, streamPort(fp))
            state.launch { notice(message.words(res)) }
        }
    }

    /**
     * Write a Screen row's pick on the host, a role's topology with it, then ask again: the row
     * the card shows is the host's answer, refused or not. The console already toasted the pick;
     * a refusal is a notice.
     */
    private fun setScreen(c: JSONObject) {
        val addr = c.optString("addr"); val mgmt = c.optInt("mgmt"); val fp = c.optString("fp_hex")
        val pick = DisplayTargets.Pick.of(c) ?: return
        val label = c.optString("label")
        val id = identity
        if (id == null) {
            notice(identities.blockedMessage())
            return
        }
        val res = appContext?.resources ?: return
        ioPool.execute {
            val refused = DisplayTargets.setPick(id, addr, mgmt, pins(fp), pick, label, streamPort(fp))
            val found = DisplayTargets.fetch(id, addr, mgmt, pins(fp), streamPort(fp))
            state.launch {
                services.screensAt[fp] = android.os.SystemClock.elapsedRealtime()
                recordScreens(fp, found)
                refused?.let { notice(it.words(res)) }
            }
        }
    }

    private fun pair(c: JSONObject) {
        val pin = c.optString("pin"); val name = c.optString("device_name")
        runPairing(c, ConnectErrors::pairMessage) { id, addr, port ->
            services.pair(addr, port, id, pin, name)
        }
    }

    /**
     * No PIN: wait for the host's operator, held to the pins of the advert or the link the Pair
     * screen came from. The console shows this device's code once the host asks. Never streams.
     */
    private fun requestAccess(c: JSONObject) {
        val fpHex = c.optString("fp_hex"); val name = c.optString("device_name")
        val ticket = HostServices.Ticket()
        val linked = state.now {
            accessRequest = reqOf(c).toString() to ticket
            linkPins?.takeIf { it.name.equals(fpHex, ignoreCase = true) }?.pq.orEmpty()
        }
        runPairing(c, { ConnectErrors.connectMessage(it, requestAccess = true) }) { id, addr, port ->
            val watch = state.launch { showPendingCode() }
            try {
                services.requestAccess(addr, port, id, fpHex, linked.ifEmpty { services.advertisedPq(fpHex) }, name, ticket)
            } finally {
                watch.cancel()
            }
        }
    }

    private fun reqOf(c: JSONObject): JSONObject = c.optJSONObject("req") ?: JSONObject()

    /**
     * One pairing off the main thread, reported Busy, then Paired or Failed, under the command's
     * `req`. A later pairing makes this one's answer stale ([HostServices.pairings]).
     */
    private fun runPairing(
        c: JSONObject,
        wording: (String) -> Int,
        ask: (ClientIdentity, String, Int) -> HostServices.Paired,
    ) {
        val addr = c.optString("addr"); val port = c.optInt("port")
        val req = reqOf(c)
        val id = identity
        if (id == null) {
            NativeBridge.nativeConsolePush(handle, ConsolePush.PAIR, ConsoleJson.pairFailed(req, identities.blockedMessage()))
            return
        }
        val gen = services.pairings.next()
        NativeBridge.nativeConsolePush(handle, ConsolePush.PAIR, ConsoleJson.pairBusy(req))
        ioPool.execute {
            val paired = ask(id, addr, port)
            state.launch {
                if (!services.pairings.isCurrent(gen)) return@launch
                when (paired) {
                    is HostServices.Paired.Ok -> {
                        val fp = paired.fp
                        // Named once the ceremony says who answered: the address may carry both
                        // OS installs of a dual-boot box, and the first record there is not this one.
                        val live = services.discovered
                        val hostName = services.store.resolve(fp, addr, port)?.name
                            ?: live.firstOrNull { it.fingerprint.equals(fp, true) }?.name
                            ?: live.firstOrNull { it.fingerprint == null && it.host == addr && it.port == port }?.name
                            ?: addr
                        services.trustPaired(addr, port, hostName, paired)
                        pushHosts(); pushKnownHosts()
                        NativeBridge.nativeConsolePush(handle, ConsolePush.PAIR, ConsoleJson.pairPaired(req, fp))
                    }
                    is HostServices.Paired.Failed ->
                        NativeBridge.nativeConsolePush(
                            handle,
                            ConsolePush.PAIR,
                            ConsoleJson.pairFailed(
                                req,
                                paired.said.ifEmpty {
                                    (appContext ?: return@launch).getString(wording(paired.token))
                                },
                            ),
                        )
                }
            }
        }
    }

    /**
     * The wake-and-wait loop ([HostServices.wake], the desktop's `spawn_wake`), each status under
     * the command's `req`; the console reads `online`/`timed_out` off it and acts (a `then_connect`
     * wake dials from the shell's side once online). Online is an answer from the host at any
     * address it is known by, where the dial then goes ([HostServices.find]).
     */
    private fun wake(c: JSONObject) {
        val key = c.optString("key"); val thenConnect = c.optBoolean("then_connect")
        val req = c.optJSONObject("req") ?: JSONObject()
        val kh = hostForKey(key) ?: return
        if (kh.mac.isEmpty()) return
        val claim = services.wakes.next()
        val name = kh.name.ifBlank { kh.address }
        ioPool.execute {
            services.wake(
                claim, kh.mac, kh.address,
                isOnline = { services.find(kh) },
                cancelled = { handle == 0L },
            ) { seconds, timedOut, online ->
                NativeBridge.nativeConsolePush(
                    handle,
                    ConsolePush.WAKE,
                    ConsoleJson.wakeStatus(req, key, name, seconds, timedOut, online, thenConnect),
                )
            }
        }
    }

    /** How long a host's advertised actions stay fresh before we ask again — the desktop's
     *  `pf_client_core::host_actions::TTL`. "Release kept screens" comes and goes with the
     *  screens a stream leaves behind. */
    private const val HOST_ACTIONS_TTL_MS = 20_000L

    /** The presence cadence; the desktop runs its own (`probe_due` in `ServiceState::run`). */
    private const val SWEEP_MS = 12_000L

    /** How long a host's running title stays fresh — `pf_client_core::library::RUNNING_TTL`.
     *  Short: this is the one host fact that changes while somebody is looking at the tile. */
    private const val NOW_PLAYING_TTL_MS = 20_000L

    /** How long a host's screens stay fresh — `pf_client_core::display_targets::TTL`. Another
     *  device starting a stream moves `in_use_by`. */
    private const val SCREENS_TTL_MS = 20_000L
}

/**
 * The console's `seat_wake` push for a wake of profile [id]'s seat the host answered with
 * [reply]: a 403 is the host refusing this device the seat, anything else but a success says
 * why in [reply]'s words. `null`: the seat is starting.
 */
internal fun seatWake(fp: String, id: String, reply: MgmtReply, res: Resources): String? {
    val answer: Any = when {
        reply is MgmtReply.Answer && reply.ok -> return null
        reply is MgmtReply.Answer && reply.code == 403 -> "Refused"
        else -> JSONObject().put("Failed", reply.why.words(res))
    }
    return JSONObject().put("fp_hex", fp).put("id", id).put("answer", answer).toString()
}

/**
 * The console's `dial_end` push for a dial that failed with [token]: the host's own sentence
 * ([said], empty for none), else this app's words for the token. A `profile-locked` close keeps
 * the host's sentence as it is, so the prompt reopens under it or bare. The console reads a token
 * that names no refusal as a plain failure, and `crypto` as a pin that no longer matches. A
 * [joins] dial names none: the console would go on to a password or a PIN, which need an address.
 */
internal fun dialEnd(token: String, said: String, res: Resources, joins: Boolean = false): String {
    if (joins) return JSONObject().put("msg", said.ifEmpty { res.getString(ConnectErrors.joinMessage(token)) }).toString()
    val msg = when (token) {
        PROFILE_LOCKED -> said
        else -> said.ifEmpty { res.getString(ConnectErrors.connectMessage(token, requestAccess = false)) }
    }
    return JSONObject().put("msg", msg).put("refused", token).put("trust_rejected", token == "crypto").toString()
}

/**
 * What the console's input test reads, by the names its `PadTestState` uses. [pad] is the
 * controller under test as `PadInfo::id` names it, or null for every controller. Another controller
 * shows as nothing, and its B ends the test as the tested one's does.
 */
internal class PadTestReading(private val pad: String?) {
    /** Wire bits held as keys, and those of the D-pad's HAT, which many pads report instead. */
    private var keys = 0
    private var hat = 0
    private var clicked = false
    private val triggers = linkedSetOf<String>()
    private var axes: Map<String, Float> = emptyMap()
    private val fingers = sortedMapOf<Int, Pair<Int, Int>>()

    /** A captured Steam Controller's reading, while it was the last to speak. */
    private var captured: ConsoleJson.PadTest? = null

    /** The controllers beside the tested one that hold B. */
    private val leaving = mutableSetOf<String>()

    /** A key by its CORRECTED code ([Gamepad.padKeyCode]), named after the wire bit a stream sends
     *  for it. A trigger's key has no bit: a stream reads the axis. */
    fun key(from: String, code: Int, flags: Int, down: Boolean) {
        val bit = Gamepad.padButtonBit(code, flags)
        if (!reads(from)) {
            if (bit == Gamepad.BTN_B) leave(from, down)
            return
        }
        keys = if (down) keys or bit else keys and bit.inv()
        val trigger = TRIGGERS[code] ?: return
        if (down) triggers += trigger else triggers -= trigger
    }

    fun motion(from: String, read: Map<String, Float>) {
        if (!reads(from)) return
        axes = read
        val (hx, hy) = (read["HX"] ?: 0f) to (read["HY"] ?: 0f)
        hat = 0
        if (hx < -0.5f) hat = hat or Gamepad.BTN_DPAD_LEFT
        if (hx > 0.5f) hat = hat or Gamepad.BTN_DPAD_RIGHT
        if (hy < -0.5f) hat = hat or Gamepad.BTN_DPAD_UP
        if (hy > 0.5f) hat = hat or Gamepad.BTN_DPAD_DOWN
    }

    fun touch(from: String, moved: List<PadFinger>, click: Boolean) {
        if (!reads(from)) return
        clicked = click
        for ((id, at) in moved) if (at != null) fingers[id] = at else fingers -= id
    }

    /** A captured Steam Controller's whole reading. */
    fun captured(reading: ConsoleJson.PadTest) {
        if (pad == null || pad.startsWith(SC2_PAD_KEY)) captured = reading else leave(SC2_PAD_KEY, "B" in reading.held)
    }

    fun reading(): ConsoleJson.PadTest {
        val leave = leaving.isNotEmpty()
        captured?.let { return ConsoleJson.PadTest(it.held, it.axes, it.pref, leave) }
        val bits = keys or hat or if (clicked) Gamepad.BTN_TOUCHPAD else 0
        val held = NAMES.filter { (bit, _) -> bits and bit != 0 }.map { it.second } + triggers
        val read = listOf("LX", "LY", "RX", "RY", "LT", "RT").map { it to (axes[it] ?: 0f) }
        // The drawing shows one finger: the first down.
        val finger = fingers.values.firstOrNull()?.let { (x, y) ->
            listOf("TouchpadX" to x / 32767.5f - 1f, "TouchpadY" to y / 32767.5f - 1f)
        }
        return ConsoleJson.PadTest(held, read + finger.orEmpty(), pref = null, leave)
    }

    private fun reads(from: String): Boolean {
        if (pad != null && pad != from) return false
        captured = null
        return true
    }

    private fun leave(from: String, down: Boolean) {
        if (down) leaving += from else leaving -= from
    }

    private companion object {
        val TRIGGERS = mapOf(KeyEvent.KEYCODE_BUTTON_L2 to "LT", KeyEvent.KEYCODE_BUTTON_R2 to "RT")

        /** Wire bit → the input test's name, for each bit an Android key or touchpad gives. */
        val NAMES = listOf(
            Gamepad.BTN_A to "A", Gamepad.BTN_B to "B", Gamepad.BTN_X to "X", Gamepad.BTN_Y to "Y",
            Gamepad.BTN_LB to "LB", Gamepad.BTN_RB to "RB", Gamepad.BTN_BACK to "Back",
            Gamepad.BTN_START to "Start", Gamepad.BTN_GUIDE to "Guide", Gamepad.BTN_LS_CLICK to "LS",
            Gamepad.BTN_RS_CLICK to "RS", Gamepad.BTN_DPAD_UP to "Up", Gamepad.BTN_DPAD_DOWN to "Down",
            Gamepad.BTN_DPAD_LEFT to "Left", Gamepad.BTN_DPAD_RIGHT to "Right",
            Gamepad.BTN_TOUCHPAD to "Touchpad", Gamepad.BTN_MISC1 to "Misc",
            Gamepad.BTN_PADDLE2 to "L4", Gamepad.BTN_PADDLE1 to "R4",
        )
    }
}
