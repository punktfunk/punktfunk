package io.unom.punktfunk

import android.view.InputDevice
import android.view.MotionEvent
import io.unom.punktfunk.kit.GamepadRouter

/**
 * A forwarded controller's own touchpad, read through the pointer grab
 * ([MouseForwarder.grabForPad]) and sent as contacts on its wire pad. Over USB the capture link
 * reads the touchpad itself and none of this runs.
 */
class PadTouchpad(private val router: GamepadRouter) {
    /** The contacts down on the host, as (deviceId, finger). */
    private val down = mutableSetOf<Pair<Int, Int>>()

    /** Whether [ev] was such a touchpad's. Android numbers the fingers 0 and 1 and keeps a
     *  finger's number until it lifts, which is what the wire wants. The pad's click is its own
     *  button and comes as a key. */
    fun onCaptured(ev: MotionEvent): Boolean {
        if (!ev.isFromSource(InputDevice.SOURCE_TOUCHPAD) || !router.takesTouch(ev.deviceId)) return false
        val lifts = when (ev.actionMasked) {
            MotionEvent.ACTION_POINTER_UP -> ev.actionIndex..ev.actionIndex
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> 0 until ev.pointerCount
            else -> IntRange.EMPTY
        }
        for (i in 0 until ev.pointerCount) {
            val finger = ev.getPointerId(i)
            if (finger > 1) continue
            val active = i !in lifts
            if (active) down.add(ev.deviceId to finger) else down.remove(ev.deviceId to finger)
            router.deviceTouch(
                ev.deviceId,
                finger,
                active,
                x = wire(ev.getX(i), ev.device, MotionEvent.AXIS_X, DEFAULT_W),
                y = wire(ev.getY(i), ev.device, MotionEvent.AXIS_Y, DEFAULT_H),
            )
        }
        return true
    }

    /** The grab went away: lifts every contact, as no more events will. */
    fun release() {
        for ((deviceId, finger) in down) router.deviceTouch(deviceId, finger, false, 0, 0)
        down.clear()
    }

    private fun wire(v: Float, dev: InputDevice?, axis: Int, default: Float): Int {
        val r = dev?.getMotionRange(axis, InputDevice.SOURCE_TOUCHPAD)?.takeIf { it.range > 0f }
        return toWire(v, r?.min ?: 0f, r?.range ?: default)
    }

    internal companion object {
        /** A DualSense's contact range, for a device that reports none. */
        private const val DEFAULT_W = 1919f
        private const val DEFAULT_H = 1079f

        /** [v] on an axis that starts at [min] and runs for [range], as the wire's 0..65535. */
        fun toWire(v: Float, min: Float, range: Float): Int =
            (((v - min) / range).coerceIn(0f, 1f) * 65535f).toInt()
    }
}
