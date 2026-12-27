package io.unom.punktfunk.kit

import org.junit.Assert.assertEquals
import org.junit.Test

/** What a pad's touchpad and gyro put on the wire around the quick-action ring. */
class PadTouchMotionTest {
    private val sent = mutableListOf<String>()
    private var ringOpen = false
    private val pad = PadTouchMotion(
        masked = { ringOpen },
        sendTouch = { finger, active, x, y -> sent += "touch $finger $active $x $y" },
        sendMotion = { gyro, accel -> sent += "motion ${gyro.toList()} ${accel.toList()}" },
    )

    /** The router's order in `setRingOpen`: the mask first, then the release. */
    private fun openRing() {
        ringOpen = true
        pad.release()
    }

    private fun drain(): List<String> = sent.toList().also { sent.clear() }

    @Test
    fun `opening the ring lifts every contact where it lies`() {
        pad.touch(0, true, 10, 20)
        pad.touch(0, true, 11, 21)
        pad.touch(1, true, 30, 40)
        drain()
        openRing()
        assertEquals(listOf("touch 0 false 11 21", "touch 1 false 30 40"), drain())
    }

    @Test
    fun `opening the ring stops the rotation but keeps gravity`() {
        pad.motion(intArrayOf(900, -5, 0), intArrayOf(1, 10_000, 2))
        drain()
        openRing()
        assertEquals(listOf("motion [0, 0, 0] [1, 10000, 2]"), drain())
        pad.release()
        assertEquals("a pad already at rest is not told twice", emptyList<String>(), drain())
    }

    @Test
    fun `nothing goes out under the ring`() {
        pad.touch(0, true, 10, 20)
        openRing()
        drain()
        pad.touch(0, true, 12, 22)
        pad.touch(1, true, 50, 60)
        pad.motion(intArrayOf(900, 0, 0), intArrayOf(0, 10_000, 0))
        // The host let go of both already.
        pad.touch(0, false, 12, 22)
        pad.touch(1, false, 50, 60)
        pad.release()
        assertEquals(emptyList<String>(), drain())
    }

    @Test
    fun `a finger that stayed down is a new contact once the ring closes`() {
        pad.touch(0, true, 10, 20)
        openRing()
        drain()
        ringOpen = false
        assertEquals("the close itself sends nothing", emptyList<String>(), drain())
        pad.touch(0, true, 13, 23)
        pad.motion(intArrayOf(7, 0, 0), intArrayOf(0, 10_000, 0))
        pad.touch(0, false, 13, 23)
        assertEquals(
            listOf("touch 0 true 13 23", "motion [7, 0, 0] [0, 10000, 0]", "touch 0 false 13 23"),
            drain(),
        )
    }
}
