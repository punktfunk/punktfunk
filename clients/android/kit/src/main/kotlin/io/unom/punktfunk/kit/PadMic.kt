package io.unom.punktfunk.kit

/**
 * The player's own microphone, as a DualSense's mic light shows it. With the system buttons kept on
 * this device ([systemForward] off) the pad's mute button mutes this microphone and never reaches
 * the host, so the light answers for this microphone too. One per stream, read from any thread.
 */
class PadMic(private val systemForward: Boolean) {
    /** The player muted the microphone, by whichever control. */
    @Volatile
    var muted = false
        private set

    /** The mic light's mode ([GamepadFeedback.PadFeedbackSink.micLed]): lit while muted. Null
     *  while the host's own message drives it: the buttons are forwarded, or no microphone runs. */
    @Volatile
    var light: Int? = null
        private set

    /** Follow the microphone; [uplink] while its capture runs. True when [light] changed. */
    @Synchronized
    fun follow(muted: Boolean, uplink: Boolean): Boolean {
        this.muted = muted
        val before = light
        light = if (systemForward || !uplink) null else if (muted) 1 else 0
        return light != before
    }
}
