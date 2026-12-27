package io.unom.punktfunk.kit

import android.content.Context
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbEndpoint
import android.hardware.usb.UsbInterface
import android.hardware.usb.UsbManager
import android.os.Process
import android.util.Log
import android.view.InputDevice
import java.util.concurrent.locks.LockSupport
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.sin

/**
 * A Razer Kishi's two haptic coils, driven over USB.
 *
 * The coils sit behind an HID interface of their own: one 64-byte interrupt OUT endpoint and no
 * input. Android reports no vibrator for them, so a Kishi's rumble goes through this link. The
 * link claims that interface alone, and the gamepad stays an [InputDevice].
 *
 * The coils play 4 kHz stereo PCM, 12 frames to a report, so a report is due every 3 ms.
 * [rumble] sets one tone per coil and [play] hands over PCM; the writer thread renders and paces
 * them, and sleeps while both are silent.
 */
class KishiCoils(context: Context) {
    private val usb = context.getSystemService(Context.USB_SERVICE) as UsbManager
    private var conn: UsbDeviceConnection? = null
    private var iface: UsbInterface? = null
    @Volatile private var writer: Thread? = null
    private val tones = RumbleTones()

    /** The cue [play] was last given. While it lasts it plays in place of the tones. */
    @Volatile private var cue = CoilCue(ShortArray(0))

    /** The Kishi this link drives, or null while it drives none. */
    @Volatile private var device: UsbDevice? = null

    @Volatile private var running = false

    /** When the current command ends by itself, in `System.nanoTime()`. */
    @Volatile private var until = 0L

    val isActive: Boolean get() = device != null

    /** First attached Razer gamepad with a coil interface. Needs no USB permission. */
    fun findDevice(): UsbDevice? = usb.deviceList.values.firstOrNull { dev ->
        coilEndpoint(dev) != null && InputDevice.getDeviceIds().any { id ->
            InputDevice.getDevice(id)?.let { it.isPad() && it.isSameUsbDevice(dev) } == true
        }
    }

    /** [pad]'s device when it is a Kishi this app may open already. Never asks for the permission. */
    fun grantedFor(pad: InputDevice): UsbDevice? = usb.deviceList.values.firstOrNull { dev ->
        coilEndpoint(dev) != null && pad.isSameUsbDevice(dev) && usb.hasPermission(dev)
    }

    /** Claim [dev]'s coil interface and switch the coils on. USB permission is already granted. */
    fun start(dev: UsbDevice): Boolean {
        if (isActive) return false
        stop() // a link that went down still holds its connection
        val (f, ep) = coilEndpoint(dev) ?: return false
        val c = usb.openDevice(dev) ?: return false
        // Forced: the kernel's HID driver holds this interface. The gamepad's own is not touched.
        if (!c.claimInterface(f, true) || !setStrength(c, f, COIL_ON) || !setStrength(c, f, COIL_FULL)) {
            Log.w(TAG, "coil interface on ${dev.productName} did not open")
            c.releaseInterface(f)
            c.close()
            return false
        }
        conn = c
        iface = f
        running = true
        device = dev
        writer = Thread({ write(c, ep) }, "pf-kishi-coils").apply { isDaemon = true; start() }
        Log.i(TAG, "coils open on ${dev.productName} (PID=0x%04x)".format(dev.productId))
        return true
    }

    /** True while this link plays the rumble of [pad]. */
    fun plays(pad: InputDevice): Boolean = device?.let(pad::isSameUsbDevice) == true

    /** One rumble command, `0..0xFFFF` per motor. `(0, 0)` stops; else it ends after [backstopMs]. */
    fun rumble(low: Int, high: Int, backstopMs: Long) {
        // Under the lock the writer ends a command with, so a new command is never silenced.
        synchronized(tones) {
            until = System.nanoTime() + backstopMs * 1_000_000
            tones.low = low / 65535f
            tones.high = high / 65535f
        }
        LockSupport.unpark(writer)
    }

    /** Play [pcm], interleaved stereo at [RATE], in place of a cue still playing. Empty stops one. */
    fun play(pcm: ShortArray) {
        cue = CoilCue(pcm)
        LockSupport.unpark(writer)
    }

    /** Idempotent. Silences the coils and hands the interface back to the kernel. */
    fun stop() {
        running = false
        LockSupport.unpark(writer)
        runCatching { writer?.join() }
        writer = null
        device = null
        val c = conn ?: return
        iface?.let {
            setStrength(c, it, COIL_OFF)
            c.releaseInterface(it)
        }
        c.close()
        conn = null
        iface = null
    }

    private fun write(c: UsbDeviceConnection, ep: UsbEndpoint) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        val left = ShortArray(KishiFrame.FRAMES)
        val right = ShortArray(KishiFrame.FRAMES)
        val report = ByteArray(KishiFrame.SIZE)
        var due = System.nanoTime()
        var failed = 0
        while (running && failed < MAX_FAILED) {
            synchronized(tones) { if (System.nanoTime() - until >= 0) tones.silence() }
            val playing = cue
            if (playing.done && tones.silent) {
                LockSupport.parkNanos(IDLE_WAIT_NS)
                due = System.nanoTime()
                continue
            }
            if (playing.done) tones.render(left, right) else playing.render(left, right)
            KishiFrame.write(report, left, right)
            val wait = due - System.nanoTime()
            // Late by more than the coils can have buffered: start the clock again from now.
            if (wait > 0) LockSupport.parkNanos(wait) else if (wait < -LATE_NS) due = System.nanoTime()
            due += PERIOD_NS
            failed = if (c.bulkTransfer(ep, report, report.size, WRITE_TIMEOUT_MS) == report.size) 0 else failed + 1
        }
        // An unplugged Kishi fails every write: its pad goes back to the plain rumble path.
        if (running) {
            Log.i(TAG, "coil writes failing — link down")
            device = null
        }
    }

    /** Set both coils to [level]: a feature report per coil, `00 <coil> <level>`. */
    private fun setStrength(c: UsbDeviceConnection, f: UsbInterface, level: Int): Boolean =
        (1..2).all { coil ->
            val report = byteArrayOf(0, coil.toByte(), level.toByte())
            c.controlTransfer(0x21, 0x09, 0x0300, f.id, report, report.size, WRITE_TIMEOUT_MS) == report.size
        }

    companion object {
        /** The coils' sample rate, in Hz. */
        const val RATE = 4000

        private const val TAG = "pf.kishi"
        private const val COIL_OFF = 0x00
        private const val COIL_ON = 0x01

        /** The firmware's own top strength step: 100. */
        private const val COIL_FULL = 0x64

        /** 12 frames at [RATE]. */
        private const val PERIOD_NS = 3_000_000L
        private const val LATE_NS = 30_000_000L
        private const val WRITE_TIMEOUT_MS = 100
        private const val IDLE_WAIT_NS = 500_000_000L

        /** Eight reports in a row, 24 ms of rumble, before the link counts as unplugged. */
        private const val MAX_FAILED = 8
    }
}

internal const val VID_RAZER = 0x1532

private fun InputDevice.isPad(): Boolean =
    sources and InputDevice.SOURCE_GAMEPAD == InputDevice.SOURCE_GAMEPAD

private fun InputDevice.isSameUsbDevice(dev: UsbDevice): Boolean =
    vendorId == dev.vendorId && productId == dev.productId

/** A Razer device's coil interface and its endpoint, or null when it has none. */
private fun coilEndpoint(dev: UsbDevice): Pair<UsbInterface, UsbEndpoint>? {
    if (dev.vendorId != VID_RAZER) return null
    for (i in 0 until dev.interfaceCount) {
        val f = dev.getInterface(i)
        if (f.interfaceClass != UsbConstants.USB_CLASS_HID || f.endpointCount != 1) continue
        val ep = f.getEndpoint(0)
        val out = ep.type == UsbConstants.USB_ENDPOINT_XFER_INT && ep.direction == UsbConstants.USB_DIR_OUT
        if (out && ep.maxPacketSize == KishiFrame.SIZE) return f to ep
    }
    return null
}

/** The coils' PCM report: a 10-byte header, 12 stereo 16-bit frames, a checksum, five zero bytes. */
internal object KishiFrame {
    const val SIZE = 64
    const val FRAMES = 12
    private const val HEADER = 10
    private const val PCM_BYTES = FRAMES * 4
    private const val CHECK_AT = HEADER + PCM_BYTES

    /** Fill [out] with one report playing [left] and [right], [FRAMES] samples each. */
    fun write(out: ByteArray, left: ShortArray, right: ShortArray) {
        out.fill(0)
        out[0] = 0x55
        out[1] = 0xAA.toByte()
        out[7] = PCM_BYTES.toByte()
        out[8] = 0xFE.toByte()
        out[9] = 0x79
        var at = HEADER
        for (i in 0 until FRAMES) {
            at = put(out, at, left[i])
            at = put(out, at, right[i])
        }
        // XOR of everything between the two sync bytes and the checksum itself.
        var check = 0
        for (i in 2 until CHECK_AT) check = check xor out[i].toInt()
        out[CHECK_AT] = check.toByte()
    }

    /** One little-endian sample at [at]; returns where the next one goes. */
    private fun put(out: ByteArray, at: Int, sample: Short): Int {
        out[at] = sample.toByte()
        out[at + 1] = (sample.toInt() shr 8).toByte()
        return at + 2
    }
}

/** One cue's PCM, interleaved stereo at full scale, on its way to the coils. */
internal class CoilCue(private val pcm: ShortArray) {
    private var at = 0

    val done: Boolean get() = at >= pcm.size

    /** The next samples, [left] and [right] alike in length, then silence. */
    fun render(left: ShortArray, right: ShortArray) {
        for (i in left.indices) {
            left[i] = next()
            right[i] = next()
        }
    }

    // Half scale, where a full-power rumble peaks too.
    private fun next(): Short = if (done) 0 else (pcm[at++] / 2).toShort()
}

/**
 * Two sine tones standing in for a pad's two rumble motors: the heavy motor on the left coil, the
 * light one on the right, where an Xbox pad carries them. Targets come from any thread;
 * [render] and [silent] belong to the one thread that plays.
 */
internal class RumbleTones {
    /** Heavy motor's level, `0..1`. */
    @Volatile var low = 0f

    /** Light motor's level, `0..1`. */
    @Volatile var high = 0f

    private var levelLeft = 0f
    private var levelRight = 0f
    private var phaseLeft = 0.0
    private var phaseRight = 0.0

    /** Nothing asked for and nothing still fading out. */
    val silent: Boolean get() = low == 0f && high == 0f && levelLeft == 0f && levelRight == 0f

    fun silence() {
        low = 0f
        high = 0f
    }

    /** Render the next samples, [left] and [right] alike in length. */
    fun render(left: ShortArray, right: ShortArray) {
        for (i in left.indices) {
            levelLeft = step(levelLeft, low)
            levelRight = step(levelRight, high)
            left[i] = (sin(phaseLeft) * levelLeft * PEAK).toInt().toShort()
            right[i] = (sin(phaseRight) * levelRight * PEAK).toInt().toShort()
            phaseLeft = (phaseLeft + LOW_STEP) % TURN
            phaseRight = (phaseRight + HIGH_STEP) % TURN
        }
    }

    // A level moves a twelfth of the way per sample, 3 ms to settle: an instant jump clicks.
    private fun step(level: Float, target: Float): Float {
        val next = level + (target - level) / 12f
        return if (abs(target - next) < 1e-3f) target else next
    }

    companion object {
        const val SAMPLE_RATE = KishiCoils.RATE.toDouble()
        const val TURN = 2 * PI

        // A pad's heavy motor turns near 60 Hz at full power, its light one near 180 Hz.
        const val LOW_STEP = TURN * 60.0 / SAMPLE_RATE
        const val HIGH_STEP = TURN * 180.0 / SAMPLE_RATE

        /** Half of full scale: a full-power command, with the coils at their top strength step. */
        const val PEAK = 16384.0
    }
}
