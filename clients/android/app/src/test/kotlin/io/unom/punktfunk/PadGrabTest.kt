package io.unom.punktfunk

import android.view.InputDevice
import android.view.MotionEvent
import android.view.View
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** Who holds the pointer grab when a controller with a touchpad and a mouse are both connected. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class PadGrabTest {
    private var asked = 0
    private var released = 0
    private val mouse = MouseForwarder(
        handle = 0L, captureWanted = false, scrollFactorV = 1f, scrollFactorH = 1f, density = 1f,
        frameAt = { _, _ -> null }, takenBack = TakenBack(), takesTouch = { it == PAD },
    ).apply {
        onRequestCapture = { asked++ }
        onReleaseCapture = { released++ }
    }

    @Test
    fun aMouseThatMovesEndsTheGrabAndTheNextTouchTakesItBack() {
        mouse.grabForPad(true)
        assertEquals("the controller grabs", 1, asked)
        mouse.onCaptureChanged(true)

        assertTrue(mouse.onCapturedPointer(event(MOUSE, MotionEvent.ACTION_MOVE, InputDevice.SOURCE_MOUSE_RELATIVE)))
        assertEquals("the mouse points as its mode says", 1, released)
        mouse.onCaptureChanged(false)

        assertFalse("the mouse's own motion is the mouse's", mouse.padAsPointer(event(MOUSE)))
        assertTrue("the end of a hover is no touch", mouse.padAsPointer(event(PAD, MotionEvent.ACTION_HOVER_EXIT)))
        assertEquals(1, asked)

        assertTrue("the touch never goes out as a mouse", mouse.padAsPointer(event(PAD)))
        assertEquals("the touch grabs again", 2, asked)
    }

    /** The menus' release can arrive after the stream has asked. */
    @Test
    fun aLateReleaseLeavesTheGrabTheControllers() {
        mouse.grabForPad(true)
        mouse.onCaptureChanged(false)
        mouse.onCaptureChanged(true)
        mouse.onCapturedPointer(event(MOUSE, MotionEvent.ACTION_MOVE, InputDevice.SOURCE_MOUSE_RELATIVE))
        assertEquals(1, released)
    }

    @Test
    fun aBuiltInTouchpadEndsTheGrabToo() {
        mouse.grabForPad(true)
        mouse.onCaptureChanged(true)
        mouse.onCapturedPointer(event(MOUSE, MotionEvent.ACTION_MOVE, InputDevice.SOURCE_TOUCHPAD))
        assertEquals(1, released)
    }

    @Test
    fun theRingAndTheReleaseChordLeaveThePadItsGrab() {
        mouse.grabForPad(true)
        mouse.onCaptureChanged(true)
        mouse.setSuspended(true)
        mouse.setSuspended(false)
        assertEquals("the ring frees a mouse, not the touchpad", 0, released)

        mouse.toggleCapture()
        assertEquals("the chord gives the mouse the grab", 2, asked)
        mouse.toggleCapture()
        assertEquals("and frees it", 1, released)
        mouse.onCaptureChanged(false)
        assertTrue(mouse.padAsPointer(event(PAD)))
        assertEquals("a touch grabs for the controller again", 3, asked)
    }

    @Test
    fun theMenusGrabUntilAMouseMoves() {
        val view = GrabView()
        var connected = false
        val menus = MenuPointer(view, { connected }) { true }
        menus.sync()
        assertFalse("no controller", view.grabbed)
        connected = true
        menus.sync()
        assertTrue(view.grabbed)

        val contact = event(PAD, from = InputDevice.SOURCE_TOUCHPAD)
        assertFalse("the input test reads the contact", menus.takes(contact, fromPad = true))
        assertTrue(menus.takes(event(MOUSE, from = InputDevice.SOURCE_MOUSE_RELATIVE), fromPad = false))
        menus.sync()
        assertFalse("the mouse has the pointer", view.grabbed)
        assertFalse("and moves in the menu", menus.takes(event(MOUSE), fromPad = false))

        assertTrue("the touchpad never does", menus.takes(event(PAD), fromPad = true))
        assertTrue("its touch grabs again", view.grabbed)
    }

    private class GrabView : View(RuntimeEnvironment.getApplication()) {
        var grabbed = false
        override fun requestPointerCapture() { grabbed = true }
        override fun releasePointerCapture() { grabbed = false }
        override fun hasPointerCapture() = grabbed
    }

    private fun event(device: Int, action: Int = MotionEvent.ACTION_HOVER_MOVE, from: Int = InputDevice.SOURCE_MOUSE) =
        MotionEvent.obtain(0, 0, action, 1f, 1f, 1f, 1f, 0, 1f, 1f, device, 0).apply { source = from }

    private companion object {
        const val PAD = 4
        const val MOUSE = 5
    }
}
