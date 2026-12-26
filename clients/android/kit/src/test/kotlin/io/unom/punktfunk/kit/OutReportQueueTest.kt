package io.unom.punktfunk.kit

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The pending-OUT queue: a report replaces the pending one of its kind and no other, and a full
 * queue drops a report with a key before a one-shot.
 */
class OutReportQueueTest {
    /** A report carrying a 0..255 marker so a test can tell which one came back out. */
    private fun report(marker: Int) = byteArrayOf(0x02, marker.toByte())

    // Masked: the marker rides in a Byte, and Byte.toInt() sign-extends.
    private fun drain(q: OutReportQueue<ByteArray>): List<Int> =
        generateSequence { q.poll() }.map { it[1].toInt() and 0xFF }.toList()

    @Test
    fun `rumble supersedes the pending rumble instead of queueing another`() {
        val q = OutReportQueue<ByteArray>()
        assertTrue(q.offer(report(1), OutReportQueue.KEY_RUMBLE))
        assertTrue(q.offer(report(2), OutReportQueue.KEY_RUMBLE))
        assertTrue(q.offer(report(3), OutReportQueue.KEY_RUMBLE))
        assertEquals("a rumble burst must collapse to one entry", 1, q.size)
        assertArrayEquals(report(3), q.poll())
        assertNull(q.poll())
    }

    @Test
    fun `superseding keeps the queue position so a rumble stream cannot jump one-shots`() {
        val q = OutReportQueue<ByteArray>()
        q.offer(report(1), OutReportQueue.KEY_RUMBLE)
        q.offer(report(10)) // a one-shot queued behind it
        q.offer(report(2), OutReportQueue.KEY_RUMBLE)
        // The newer rumble takes the OLD rumble's slot, so the one-shot does not get starved
        // behind an endlessly-renewed entry.
        assertEquals(listOf(2, 10), drain(q))
    }

    @Test
    fun `a full queue sacrifices rumble, never a one-shot`() {
        val q = OutReportQueue<ByteArray>(cap = 4)
        q.offer(report(1), OutReportQueue.KEY_RUMBLE)
        q.offer(report(10))
        q.offer(report(11))
        q.offer(report(12))
        assertEquals(4, q.size)
        // Full: the rumble is the victim, so the one-shots all survive.
        assertTrue(q.offer(report(13)))
        assertEquals(listOf(10, 11, 12, 13), drain(q))
    }

    @Test
    fun `the one-shot the host never repeats survives a rumble storm`() {
        val q = OutReportQueue<ByteArray>(cap = 4)
        q.offer(report(200))
        repeat(50) { q.offer(report(it), OutReportQueue.KEY_RUMBLE) }
        val out = drain(q)
        assertTrue("the one-shot must still be queued, got $out", out.contains(200))
        assertEquals("rumble must not have accumulated", listOf(200, 49), out)
    }

    @Test
    fun `a queue full of one-shots refuses a rumble rather than dropping one`() {
        val q = OutReportQueue<ByteArray>(cap = 2)
        q.offer(report(10))
        q.offer(report(11))
        assertFalse(
            "with nothing coalescable to sacrifice, the replaceable report yields",
            q.offer(report(1), OutReportQueue.KEY_RUMBLE),
        )
        assertEquals(listOf(10, 11), drain(q))
    }

    @Test
    fun `only a queue of nothing but one-shots drops one, and it is the oldest`() {
        val q = OutReportQueue<ByteArray>(cap = 2)
        q.offer(report(10))
        q.offer(report(11))
        assertTrue(q.offer(report(12)))
        assertEquals(listOf(11, 12), drain(q))
    }

    /** Every kind a captured DualSense's feedback queues, one-shots aside. */
    private val dualSenseKeys = listOf(
        OutReportQueue.KEY_RUMBLE,
        OutReportQueue.KEY_LIGHTBAR,
        OutReportQueue.KEY_PLAYER_LEDS,
        OutReportQueue.KEY_MIC_LED,
        OutReportQueue.triggerKey(0),
        OutReportQueue.triggerKey(1),
        OutReportQueue.audioCtlKey(0),
    )

    @Test
    fun `each kind keeps its newest report and leaves the others alone`() {
        val q = OutReportQueue<ByteArray>()
        for (round in 0 until 20) {
            dualSenseKeys.forEachIndexed { kind, key -> q.offer(report(round * 10 + kind), key) }
        }
        assertEquals(dualSenseKeys.indices.map { 190 + it }, drain(q))
    }

    @Test
    fun `a fast light animation pushes nothing else out`() {
        val q = OutReportQueue<ByteArray>()
        q.offer(report(1)) // the pad's one-time setup report
        q.offer(report(2), OutReportQueue.triggerKey(0))
        repeat(200) { q.offer(report(it), OutReportQueue.KEY_LIGHTBAR) }
        assertEquals(listOf(1, 2, 199), drain(q))
    }

    /** Wire flags: 0x04 is the speaker's volume, 0x10 the output route. */
    @Test
    fun `an audio report replaces one with the same fields only`() {
        val volume = OutReportQueue.audioCtlKey(0x04)
        val route = OutReportQueue.audioCtlKey(0x10)
        val q = OutReportQueue<ByteArray>()
        q.offer(report(1), volume)
        q.offer(report(2), route)
        q.offer(report(3), volume)
        assertEquals(listOf(3, 2), drain(q))
        // The haptics-select flag is not part of the report, so it makes no new kind.
        assertEquals(volume, OutReportQueue.audioCtlKey(0x05))
    }

    @Test
    fun `the newest audio values are written last`() {
        val both = OutReportQueue.audioCtlKey(0x14)
        val route = OutReportQueue.audioCtlKey(0x10)
        val q = OutReportQueue<ByteArray>()
        q.offer(report(1), both)
        q.offer(report(2), route)
        q.offer(report(3), both)
        assertEquals("the older route must not follow the newer one", listOf(2, 3), drain(q))
    }

    @Test
    fun `every kind of one pad fits the queue`() {
        val keys = dualSenseKeys + (0..0xFF).map { OutReportQueue.audioCtlKey(it) }
        assertTrue(keys.toSet().size + 1 < OutReportQueue.CAP)
        assertFalse(OutReportQueue.NO_COALESCE in keys)
    }

    @Test
    fun `clear empties the queue`() {
        val q = OutReportQueue<ByteArray>()
        q.offer(report(1), OutReportQueue.KEY_RUMBLE)
        q.offer(report(10))
        q.clear()
        assertEquals(0, q.size)
        assertNull(q.poll())
    }
}
