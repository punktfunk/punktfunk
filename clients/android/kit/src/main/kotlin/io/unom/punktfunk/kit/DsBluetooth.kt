package io.unom.punktfunk.kit

import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.view.InputDevice
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap

/**
 * One Bluetooth pad's output channel, which the platform's HID host writes to. The host comes from
 * [DsBluetooth.askHidHost], the one place that checks whether this Android passes a report on.
 */
@SuppressLint("MissingPermission") // [DsBluetooth.askHidHost] gates the host, and every call is guarded.
class DsBtPad private constructor(private val host: BluetoothProfile, private val device: BluetoothDevice) {
    /**
     * Write one finished Bluetooth report. False when the platform refused it. The native
     * renderers call this by name.
     */
    fun write(report: ByteArray): Boolean = runCatching {
        wake()
        lastUse[device.address] = SystemClock.elapsedRealtime()
        NativeBridge.nativeHidHostSend(host, device, DsBluetooth.hex(report))
    }.getOrDefault(false)

    /**
     * Android parks an idle link in sniff mode after 30 s, where most of an audio stream is
     * dropped and no write wakes it. A service lookup does, and every write restarts the 30 s.
     */
    fun wake() {
        val now = SystemClock.elapsedRealtime()
        val last = lastUse[device.address]
        if (last != null && now - last <= WAKE_AFTER_MS) return
        runCatching { device.fetchUuidsWithSdp() }
        lastUse[device.address] = now
    }

    companion object {
        /** Short of the 30 s after which an idle link goes to sniff mode. */
        private const val WAKE_AFTER_MS = 25_000L

        /** When a pad's link was last written to or woken (`elapsedRealtime`), by its address. */
        private val lastUse = ConcurrentHashMap<String, Long>()

        /** The pad [dev] is, or null when [host] does not list it. */
        internal fun find(host: BluetoothProfile, dev: InputDevice): DsBtPad? =
            runCatching { host.connectedDevices }.getOrNull()
                ?.firstOrNull { DsBluetooth.isSamePad(dev.descriptor, dev.vendorId, dev.productId, it.address) }
                ?.let { DsBtPad(host, it) }
    }
}

/**
 * A Bluetooth DualSense's output side: adaptive triggers, lightbar, LEDs, rumble, voice-coil
 * haptics and the speaker. Its input stays with Android, which owns the link: buttons and sticks
 * arrive on the pad's [InputDevice], motion through [PadSensors].
 *
 * Output reports go through `BluetoothHidHost.sendData`, the platform's own HID host writing to the
 * pad's interrupt channel ([NativeBridge.nativeHidHostSend]). Nothing is claimed, so a pad this
 * class can't reach keeps the platform's rumble and lights. [supported] says which releases pass a
 * report on.
 *
 * One [Link] per pad, from its slot opening to its slot closing. Slot edges and the profile
 * callbacks come on the main thread, feedback on the poll threads, audio on its renderer's thread.
 */
@SuppressLint("MissingPermission") // [usable] gates [start], and every later call is guarded.
class DsBluetooth(
    private val context: Context,
    private val router: GamepadRouter,
    private val mic: PadMic,
) : GamepadFeedback.PadFeedbackSink {

    /** Pad audio, bound by the app layer, which owns the session handle. */
    interface PadAudioHook {
        /** Whether a renderer now writes to [link]. */
        fun start(link: Link): Boolean

        /** Returns once that renderer is joined. */
        fun stop(pad: Int)
    }

    var padAudio: PadAudioHook? = null

    /** The speaker lane is on, so a pad's output route is pointed at its speaker. */
    var padSpeaker = false

    /** Fires with the deviceId once this link renders that pad, so the platform's lights and
     *  vibrator bindings for it can go. */
    var onLinked: ((deviceId: Int) -> Unit)? = null

    private val mainHandler = Handler(Looper.getMainLooper())
    private val links = ConcurrentHashMap<Int, Link>()

    @Volatile private var host: BluetoothProfile? = null
    private var started = false

    /** One pad's output channel. */
    inner class Link internal constructor(
        val pad: Int,
        /** The console's key for this pad (`vendor:product:name`). */
        val key: String,
        private val model: DsDevice.Model,
        val out: DsBtPad,
    ) {
        internal val stopRumble = Runnable { rumble(0, 0) }

        @Volatile internal var audio = false

        // The rumble this pad plays, as `(low, high)`, which each report carries. The lock spans
        // the level and the write: no report with an older level lands after a rumble report.
        private var held = 0 to 0

        @Synchronized
        private fun send(usb: ByteArray) {
            out.write(DsDevice.ds5BluetoothReport(DsDevice.ds5HoldRumble(usb, held.first, held.second)))
        }

        @Synchronized
        internal fun rumble(low: Int, high: Int) {
            held = low to high
            send(DsDevice.ds5RumbleReport(model, low, high))
        }

        internal fun led(r: Int, g: Int, b: Int) = send(DsDevice.ds5LightbarReport(model, r, g, b))
        internal fun playerLeds(bits: Int) = send(DsDevice.ds5PlayerLedsReport(model, bits))
        internal fun micLed(mode: Int) = send(DsDevice.ds5MicLedReport(model, mode))
        internal fun trigger(which: Int, effect: ByteArray) =
            send(DsDevice.ds5TriggerReport(model, which, effect))

        internal fun audioCtl(flags: Int, raw: ByteArray) {
            if (audio) send(DsDevice.ds5AudioCtlReport(model, flags, raw))
        }

        /** [platformLights]: the kernel's own driver has set the lightbar up, so the light it
         *  shows now stays. */
        internal fun open(platformLights: Boolean) {
            if (!platformLights) send(DsDevice.ds5InitReport(model))
            mic.light?.let(::micLed)
            val hook = padAudio ?: return
            if (padSpeaker) send(DsDevice.ds5SpeakerRouteReport(model))
            audio = hook.start(this)
        }

        /** [connected] false for a pad that has left: there is nothing to write to. */
        internal fun close(connected: Boolean) {
            mainHandler.removeCallbacks(stopRumble)
            if (audio) padAudio?.stop(pad)
            audio = false
            if (!connected) return
            rumble(0, 0)
            DsDevice.ds5ResetReports(model).forEach(::send)
        }
    }

    private val listener = object : BluetoothProfile.ServiceListener {
        override fun onServiceConnected(profile: Int, proxy: BluetoothProfile) {
            if (!started) {
                closeHidHost(context, proxy)
                return
            }
            host = proxy
            router.forwardedDevices().forEach(::onSlotOpened)
        }

        /** Bluetooth went off or its process died: the pads leave with it. */
        override fun onServiceDisconnected(profile: Int) {
            host = null
            links.keys.toList().forEach(::onSlotClosed)
        }
    }

    /** Reach for the HID host, then link every pad that already has a slot. */
    fun start() {
        started = askHidHost(context, listener)
    }

    fun onSlotOpened(deviceId: Int) {
        val proxy = host ?: return
        if (links.containsKey(deviceId)) return
        val dev = InputDevice.getDevice(deviceId) ?: return
        val model = modelOf(dev) ?: return
        val pad = router.padOf(deviceId) ?: return
        val out = DsBtPad.find(proxy, dev)
        if (out == null) {
            Log.i(TAG, "pad $pad: $model is not a Bluetooth HID device this host lists")
            return
        }
        val link = Link(pad, "${dev.vendorId}:${dev.productId}:${dev.name}", model, out)
        links[deviceId] = link
        onLinked?.invoke(deviceId)
        link.open(platformLights = hasLights(dev))
        Log.i(TAG, "pad $pad: $model linked over Bluetooth, audio=${link.audio}")
    }

    fun onSlotClosed(deviceId: Int) {
        links.remove(deviceId)?.close(connected = InputDevice.getDevice(deviceId) != null)
    }

    /** Hand every pad back neutral and let the HID host go. */
    fun stop() {
        started = false
        links.keys.toList().forEach(::onSlotClosed)
        host?.let { closeHidHost(context, it) }
        host = null
    }

    // ---- PadFeedbackSink (feedback poll threads) ----

    private fun link(pad: Int): Link? = links.values.firstOrNull { it.pad == pad }

    override fun ownsPad(pad: Int): Boolean = link(pad) != null

    /** [backstopMs] stops the motors under a stalled poll thread: the pad holds its last level. */
    override fun rumble(pad: Int, low: Int, high: Int, backstopMs: Long) {
        val link = link(pad) ?: return
        mainHandler.removeCallbacks(link.stopRumble)
        link.rumble(low, high)
        if (low != 0 || high != 0) mainHandler.postDelayed(link.stopRumble, backstopMs.coerceAtLeast(1))
    }

    override fun led(pad: Int, r: Int, g: Int, b: Int) {
        link(pad)?.led(r, g, b)
    }

    override fun playerLeds(pad: Int, bits: Int) {
        link(pad)?.playerLeds(bits)
    }

    override fun micLed(pad: Int, mode: Int) {
        link(pad)?.micLed(mode)
    }

    override fun trigger(pad: Int, which: Int, effect: ByteArray) {
        link(pad)?.trigger(which, effect)
    }

    override fun audioCtl(pad: Int, flags: Int, raw: ByteArray) {
        link(pad)?.audioCtl(flags, raw)
    }

    companion object {
        private const val TAG = "DsBluetooth"

        /** `BluetoothProfile.HID_HOST`, which the SDK leaves out. */
        private const val PROFILE_HID_HOST = 4

        /**
         * Whether this Android's Bluetooth service passes an app's report on. Android 15 and the
         * first Android 16 queue the report as a `BluetoothDevice` and read it back as a byte
         * array, which ends the Bluetooth process. Below Android 12 the write needs a permission
         * this app doesn't hold.
         */
        internal fun supported(sdk: Int, sdkFull: Int): Boolean = when (sdk) {
            in 31..34 -> true
            36 -> sdkFull >= Build.VERSION_CODES_FULL.BAKLAVA_1 // Android 16 QPR2
            else -> sdk > 36
        }

        private val supportedHere: Boolean =
            supported(Build.VERSION.SDK_INT, if (Build.VERSION.SDK_INT >= 36) Build.VERSION.SDK_INT_FULL else 0)

        /** Whether a Bluetooth DualSense can be driven here, with the permission it takes. */
        fun usable(context: Context): Boolean = supportedHere && Sc2BleLink.permissionGranted(context)

        /**
         * Ask for the platform's HID host, which [listener] gets on the main thread. False where it
         * can't write to a pad: the release, the permission or the method is missing. No other code
         * asks for it, so every [DsBtPad] is behind these checks.
         */
        internal fun askHidHost(context: Context, listener: BluetoothProfile.ServiceListener): Boolean {
            if (!usable(context) || !NativeBridge.nativeHidHostReady()) return false
            val asked = runCatching {
                adapter(context)?.getProfileProxy(context, listener, PROFILE_HID_HOST)
            }.getOrNull() == true
            if (!asked) Log.w(TAG, "no HID host proxy: Bluetooth pads stay on the platform path")
            return asked
        }

        /** Give back what [askHidHost] brought. */
        internal fun closeHidHost(context: Context, host: BluetoothProfile) {
            runCatching { adapter(context)?.closeProfileProxy(PROFILE_HID_HOST, host) }
        }

        private fun adapter(context: Context) = context.getSystemService(BluetoothManager::class.java)?.adapter

        /** Whether the Bluetooth permission is all that a connected DualSense still needs. A wired
         *  one reads the same, so the caller rules that out first. */
        fun wantsPermission(context: Context): Boolean = supportedHere &&
            !Sc2BleLink.permissionGranted(context) &&
            InputDevice.getDeviceIds().any { id -> InputDevice.getDevice(id)?.let(::modelOf) != null }

        /** The DualSense or Edge [dev] is. A DualShock 4 gains nothing over the platform path. */
        internal fun modelOf(dev: InputDevice): DsDevice.Model? = DsDevice.dualSense(dev.vendorId, dev.productId)

        private fun hasLights(dev: InputDevice): Boolean =
            Build.VERSION.SDK_INT >= 31 && runCatching { dev.lightsManager.lights.isNotEmpty() }.getOrDefault(false)

        /**
         * Whether the [InputDevice] with [descriptor] is the Bluetooth device at [address]. Android
         * names a pad by the SHA-1 of its ids and its Bluetooth address, with a counter after them
         * where several of the pad's nodes would collide, so this holds with two pads of one model.
         */
        internal fun isSamePad(descriptor: String, vendor: Int, product: Int, address: String): Boolean {
            val ids = ":%04x:%04x:uniqueId:".format(vendor, product)
            val counters = listOf("") + (1..PAD_NODES).map { "nonce:%04x".format(it) }
            return listOf(address.lowercase(), address.uppercase()).any { a ->
                counters.any { hex(MessageDigest.getInstance("SHA-1").digest((ids + a + it).toByteArray())) == descriptor }
            }
        }

        /** A pad's gamepad, touchpad and motion nodes, and one to spare. */
        private const val PAD_NODES = 4

        private val HEX = "0123456789abcdef".toCharArray()

        internal fun hex(bytes: ByteArray): String {
            val out = CharArray(bytes.size * 2)
            for ((i, b) in bytes.withIndex()) {
                out[2 * i] = HEX[b.toInt() shr 4 and 0xF]
                out[2 * i + 1] = HEX[b.toInt() and 0xF]
            }
            return String(out)
        }
    }
}
