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

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class PadTouchpadTest {
    @Test
    fun aContactFillsTheWireRange() {
        assertEquals(0, PadTouchpad.toWire(0f, 0f, 1919f))
        assertEquals(65535, PadTouchpad.toWire(1919f, 0f, 1919f))
        assertEquals(32767, PadTouchpad.toWire(10f, 5f, 10f))
        assertEquals("outside the range clamps", 65535, PadTouchpad.toWire(2000f, 0f, 1919f))
    }

    /** The touchpad's click is its left button, held through the moves under it; a finger that
     *  lifts beside another has no place. */
    @Test
    fun aGrabbedTouchpadReadsItsClickAndFingers() {
        val press = event(MotionEvent.ACTION_MOVE, MotionEvent.BUTTON_PRIMARY)
        assertTrue(padClick(press))
        assertEquals(listOf(0, 1), padFingers(press).map { it.id })
        assertEquals(0 to 0, padFingers(press)[0].at)
        assertEquals(65535 to 65535, padFingers(press)[1].at)

        val lift = event(MotionEvent.ACTION_POINTER_UP or (1 shl MotionEvent.ACTION_POINTER_INDEX_SHIFT), 0)
        assertFalse(padClick(lift))
        assertEquals(listOf(true, false), padFingers(lift).map { it.at != null })
        assertFalse("a lost grab lets go", padClick(event(MotionEvent.ACTION_CANCEL, MotionEvent.BUTTON_PRIMARY)))
    }

    /** Two fingers, in the corners of a DualSense's touchpad. */
    private fun event(action: Int, buttons: Int): MotionEvent {
        val ids = Array(2) { i -> MotionEvent.PointerProperties().apply { id = i } }
        val at = listOf(0f to 0f, PadTouchpad.DEFAULT_W to PadTouchpad.DEFAULT_H).map { (px, py) ->
            MotionEvent.PointerCoords().apply { x = px; y = py }
        }
        return MotionEvent.obtain(
            0, 0, action, 2, ids, at.toTypedArray(), 0, buttons, 1f, 1f, 0, 0, InputDevice.SOURCE_TOUCHPAD, 0,
        )
    }
}
