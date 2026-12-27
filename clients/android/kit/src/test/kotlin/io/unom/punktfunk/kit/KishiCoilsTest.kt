package io.unom.punktfunk.kit

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.abs

class KishiCoilsTest {
    private fun frames() = ShortArray(KishiFrame.FRAMES)

    @Test
    fun `a silent report is the header and its checksum`() {
        val report = ByteArray(KishiFrame.SIZE) { 0x7F }
        KishiFrame.write(report, frames(), frames())
        val want = ByteArray(KishiFrame.SIZE)
        intArrayOf(0x55, 0xAA, 0, 0, 0, 0, 0, 0x30, 0xFE, 0x79).forEachIndexed { i, b -> want[i] = b.toByte() }
        want[58] = (0x30 xor 0xFE xor 0x79).toByte()
        assertArrayEquals(want, report)
    }

    @Test
    fun `samples go in left first, low byte first, and into the checksum`() {
        val left = frames().also { it[0] = 0x1234; it[11] = -2 }
        val right = frames().also { it[0] = 0x0102 }
        val report = ByteArray(KishiFrame.SIZE)
        KishiFrame.write(report, left, right)
        assertEquals(listOf(0x34, 0x12, 0x02, 0x01), report.slice(10..13).map { it.toInt() and 0xFF })
        assertEquals(listOf(0xFE, 0xFF, 0, 0), report.slice(54..57).map { it.toInt() and 0xFF })
        val check = report.slice(2..57).fold(0) { x, b -> x xor b.toInt() }.toByte()
        assertEquals(check, report[58])
        assertTrue(report.slice(59..63).all { it == 0.toByte() })
    }

    @Test
    fun `each motor plays on its own coil and stays under the peak`() {
        val tones = RumbleTones().also { it.low = 1f }
        val left = ShortArray(400)
        val right = ShortArray(400)
        tones.render(left, right)
        assertTrue(left.maxOf { abs(it.toInt()) } > RumbleTones.PEAK * 0.9)
        assertTrue(left.all { abs(it.toInt()) <= RumbleTones.PEAK })
        assertTrue(right.all { it == 0.toShort() })
    }

    @Test
    fun `a stop fades out and then reads silent`() {
        val tones = RumbleTones().also { it.high = 0.5f }
        val left = ShortArray(400)
        val right = ShortArray(400)
        tones.render(left, right)
        assertFalse(tones.silent)
        tones.silence()
        assertFalse(tones.silent) // still fading
        tones.render(left, right)
        assertTrue(tones.silent)
        assertEquals(0, right.last().toInt())
    }

    @Test
    fun `a cue plays left first at half scale and ends in silence`() {
        val cue = CoilCue(shortArrayOf(Short.MAX_VALUE, 200, 100, Short.MIN_VALUE))
        val left = ShortArray(3)
        val right = ShortArray(3)
        cue.render(left, right)
        assertArrayEquals(shortArrayOf(16383, 50, 0), left)
        assertArrayEquals(shortArrayOf(100, -16384, 0), right)
        assertTrue(cue.done)
    }
}
