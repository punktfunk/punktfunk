package io.unom.punktfunk

import android.os.Build
import android.view.InputDevice
import android.view.MotionEvent
import android.view.View
import io.unom.punktfunk.kit.Gamepad
import io.unom.punktfunk.kit.GamepadRouter

/** One finger of a [padFingers] reading: Android's number for it, and its place on the touchpad in
 *  the wire's 0..65535, or null as it lifts. */
internal data class PadFinger(val id: Int, val at: Pair<Int, Int>?)

/** Whether [ev] comes from a controller's touchpad under the pointer grab. */
internal fun isPadTouch(ev: MotionEvent): Boolean =
    ev.isFromSource(InputDevice.SOURCE_TOUCHPAD) && Gamepad.isPad(ev.device)

/** The fingers of a grabbed touchpad's event. Android keeps a finger's number until it lifts. */
internal fun padFingers(ev: MotionEvent): List<PadFinger> {
    val lifts = when (ev.actionMasked) {
        MotionEvent.ACTION_POINTER_UP -> ev.actionIndex..ev.actionIndex
        MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> 0 until ev.pointerCount
        else -> IntRange.EMPTY
    }
    return (0 until ev.pointerCount).map { i ->
        val at = if (i in lifts) null else Pair(
            PadTouchpad.wire(ev.getX(i), ev.device, MotionEvent.AXIS_X, PadTouchpad.DEFAULT_W),
            PadTouchpad.wire(ev.getY(i), ev.device, MotionEvent.AXIS_Y, PadTouchpad.DEFAULT_H),
        )
        PadFinger(ev.getPointerId(i), at)
    }
}

/** Whether a grabbed touchpad is pressed down. The kernel gives the click to the touchpad as its
 *  left button, never to the gamepad as a key. The last finger's lift ends it: no event follows. */
internal fun padClick(ev: MotionEvent): Boolean = when (ev.actionMasked) {
    MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> false
    else -> ev.buttonState and MotionEvent.BUTTON_PRIMARY != 0
}

/** Grabs the pointer on this view so that a touchpad reports its contacts. From API 37 a plain grab
 *  reports a touchpad as a relative mouse, so the grab asks for them absolute. */
internal fun View.grabForContacts() {
    if (Build.VERSION.SDK_INT >= 37) {
        requestPointerCapture(View.POINTER_CAPTURE_MODE_ABSOLUTE)
    } else {
        requestPointerCapture()
    }
}

/** Whether [ev] ends a pointer's stay instead of moving or pressing it, as Android sends when a
 *  grab goes. */
internal fun endsPointer(ev: MotionEvent): Boolean =
    ev.actionMasked == MotionEvent.ACTION_HOVER_EXIT || ev.actionMasked == MotionEvent.ACTION_CANCEL

/**
 * Keeps a controller's touchpad from moving a cursor over the menus. Android makes a mouse of it
 * unless a window has grabbed the pointer, so [view]'s window grabs while [active] and while a
 * controller with a touchpad is connected. A mouse that moves takes the pointer, and the next
 * touch on the controller takes the grab back. A stream has its own grab ([MouseForwarder]).
 */
internal class MenuPointer(
    private val view: View,
    private val padConnected: () -> Boolean = { Gamepad.pads().any(Gamepad::hasTouchpad) },
    private val active: () -> Boolean,
) {
    private var mouseHasIt = false

    /** Takes or releases the grab as things stand now. Call when a device, the focus, the stream
     *  or the grab changed. */
    fun sync() {
        if (!active()) return
        val want = !mouseHasIt && padConnected()
        if (want == view.hasPointerCapture()) return
        if (want) view.grabForContacts() else view.releasePointerCapture()
    }

    /** Reads [ev] first; true = no menu gets it. A grabbed touchpad's contacts pass, for the
     *  input test. */
    fun takes(ev: MotionEvent, fromPad: Boolean = ev.device?.let(Gamepad::hasTouchpad) == true): Boolean {
        if (!active()) return false
        val touchpad = ev.isFromSource(InputDevice.SOURCE_TOUCHPAD)
        if (!touchpad && !ev.isFromSource(InputDevice.SOURCE_MOUSE) &&
            !ev.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE)
        ) {
            return false
        }
        val passes = if (view.hasPointerCapture()) fromPad && touchpad else !fromPad
        if (passes || endsPointer(ev)) return false
        mouseHasIt = !fromPad
        sync()
        return true
    }
}

/**
 * A forwarded controller's own touchpad, read through the pointer grab
 * ([MouseForwarder.grabForPad]) and sent as contacts and a click on its wire pad. Over USB the
 * capture link reads the touchpad itself and none of this runs.
 */
class PadTouchpad(private val router: GamepadRouter) {
    /** The contacts down on the host, as (deviceId, finger). */
    private val down = mutableSetOf<Pair<Int, Int>>()

    /** The devices whose touchpad is pressed down. */
    private val clicked = mutableSetOf<Int>()

    /** Whether [ev] was such a touchpad's. A click goes out after the contacts it lands on and is
     *  let go before they lift: a game may read where the finger is as the click comes. */
    fun onCaptured(ev: MotionEvent): Boolean {
        if (!ev.isFromSource(InputDevice.SOURCE_TOUCHPAD) || !router.takesTouch(ev.deviceId)) return false
        val click = padClick(ev)
        if (!click) click(ev.deviceId, false)
        for ((finger, at) in padFingers(ev)) {
            if (finger > 1) continue
            if (at != null) down.add(ev.deviceId to finger) else down.remove(ev.deviceId to finger)
            router.deviceTouch(ev.deviceId, finger, at != null, at?.first ?: 0, at?.second ?: 0)
        }
        if (click) click(ev.deviceId, true)
        return true
    }

    /** The grab went away: lifts every click and contact, as no more events will. */
    fun release() {
        clicked.toList().forEach { click(it, false) }
        for ((deviceId, finger) in down) router.deviceTouch(deviceId, finger, false, 0, 0)
        down.clear()
    }

    private fun click(deviceId: Int, on: Boolean) {
        if (if (on) clicked.add(deviceId) else clicked.remove(deviceId)) router.deviceTouchClick(deviceId, on)
    }

    internal companion object {
        /** A DualSense's contact range, for a device that reports none. */
        const val DEFAULT_W = 1919f
        const val DEFAULT_H = 1079f

        fun wire(v: Float, dev: InputDevice?, axis: Int, default: Float): Int {
            val r = dev?.getMotionRange(axis, InputDevice.SOURCE_TOUCHPAD)?.takeIf { it.range > 0f }
            return toWire(v, r?.min ?: 0f, r?.range ?: default)
        }

        /** [v] on an axis that starts at [min] and runs for [range], as the wire's 0..65535. */
        fun toWire(v: Float, min: Float, range: Float): Int =
            (((v - min) / range).coerceIn(0f, 1f) * 65535f).toInt()
    }
}
