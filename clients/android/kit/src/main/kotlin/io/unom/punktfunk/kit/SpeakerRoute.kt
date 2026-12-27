package io.unom.punktfunk.kit

/**
 * Where a wired DualSense plays its speaker pair: on the headphones in its jack, else on its
 * speaker. The pad powers on routed to the jack and keeps a route until power-off, so only a
 * change is written. The headphone volume stays the pad's own.
 */
internal class SpeakerRoute(private val write: (report: ByteArray) -> Unit) {
    /** The route last written; null for none since pad audio started. */
    @Volatile
    private var toJack: Boolean? = null

    /** Pad audio starts: the next input report writes the route. */
    fun reset() {
        toJack = null
    }

    /** What an input report says about the jack. Link thread. */
    fun follow(model: DsDevice.Model, headphones: Boolean) {
        if (headphones == toJack) return
        toJack = headphones
        write(if (headphones) DsDevice.ds5JackRouteReport(model) else DsDevice.ds5SpeakerRouteReport(model))
    }

    /**
     * The [flags] of a game's audio report ([DsDevice.ds5AudioCtlReport]) that may reach the pad.
     * The game's own pad has an empty jack, so its output path would take the sound off headphones.
     */
    fun allowed(flags: Int): Int = if (toJack == true) flags and DsDevice.AUDIO_CTL_PATH.inv() else flags
}
