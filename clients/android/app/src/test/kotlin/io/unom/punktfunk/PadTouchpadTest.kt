package io.unom.punktfunk

import org.junit.Assert.assertEquals
import org.junit.Test

class PadTouchpadTest {
    @Test
    fun aContactFillsTheWireRange() {
        assertEquals(0, PadTouchpad.toWire(0f, 0f, 1919f))
        assertEquals(65535, PadTouchpad.toWire(1919f, 0f, 1919f))
        assertEquals(32767, PadTouchpad.toWire(10f, 5f, 10f))
        assertEquals("outside the range clamps", 65535, PadTouchpad.toWire(2000f, 0f, 1919f))
    }
}
