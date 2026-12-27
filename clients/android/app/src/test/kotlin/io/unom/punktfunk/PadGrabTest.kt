package io.unom.punktfunk

import android.view.InputDevice
import android.view.MotionEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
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

    @Test
    fun aTouchpadWithNoGrabToTakeStaysTheSystemsPointer() {
        assertFalse("no controller with a touchpad is forwarded", mouse.padAsPointer(event(PAD)))
        mouse.grabForPad(true)
        mouse.onCaptureChanged(true)
        mouse.toggleCapture()
        mouse.onCaptureChanged(false)
        assertFalse("the person released the grab", mouse.padAsPointer(event(PAD)))
        assertEquals(1, asked)
    }

    private fun event(device: Int, action: Int = MotionEvent.ACTION_HOVER_MOVE, from: Int = InputDevice.SOURCE_MOUSE) =
        MotionEvent.obtain(0, 0, action, 1f, 1f, 1f, 1f, 0, 1f, 1f, device, 0).apply { source = from }

    private companion object {
        const val PAD = 4
        const val MOUSE = 5
    }
}
