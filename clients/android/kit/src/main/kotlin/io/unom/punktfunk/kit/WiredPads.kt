package io.unom.punktfunk.kit

/** One capture that [WiredPads] drives: [DsCapture], over its USB device. */
interface WiredPad<D> {
    /** The device it claimed or lent out; null while it has none. */
    val device: D?

    /** The device is with Android ([lend]), and its wire slot still waits for it. */
    val isLent: Boolean

    /** Claim [dev], for a lent pad on the slot it kept. False when the claim was refused. */
    fun startUsb(dev: D): Boolean

    /** Give the device back to Android. The pad stays plugged in on the host, at rest. */
    fun lend()

    /** Give the device back and unplug the pad on the host. */
    fun stop()
}

/**
 * The wired Sony pads of one stream. While the stream is on screen an attached pad with a USB grant
 * is captured; while it is away every pad is lent to Android, so other apps can use it, and the
 * game sees no unplug. Main thread.
 */
class WiredPads<D>(
    private val attached: () -> List<D>,
    private val granted: (D) -> Boolean,
    private val make: () -> WiredPad<D>,
) {
    private val pads = mutableListOf<WiredPad<D>>()
    private var away = false

    /** Follow what is attached and granted now. Call on a plug, an unplug and a grant. */
    fun sync() {
        val here = attached()
        for (p in pads) {
            val dev = p.device?.takeIf { p.isLent } ?: continue
            // A lent pad has no link that would report its unplug. One that can't be claimed again
            // leaves the game too: its input stays with Android.
            val back = dev in here && (away || (granted(dev) && p.startUsb(dev)))
            if (!back) p.stop()
        }
        if (away) return
        for (dev in here) {
            if (!granted(dev) || pads.any { it.device == dev }) continue
            val idle = pads.firstOrNull { it.device == null } ?: make().also { pads += it }
            idle.startUsb(dev)
        }
    }

    /** The stream left the screen ([on]) or is back. Not for a configuration change. */
    fun setAway(on: Boolean) {
        away = on
        if (on) pads.forEach { it.lend() } else sync()
    }

    fun stop() = pads.forEach { it.stop() }
}
