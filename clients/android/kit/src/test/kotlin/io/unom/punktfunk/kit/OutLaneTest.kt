package io.unom.punktfunk.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The order of a captured pad's output reports, and the seal that makes a teardown's the last. */
class OutLaneTest {
    private val sent = mutableListOf<Int>()

    private fun OutLane.send(id: Int, coalesce: Int = OutReportQueue.NO_COALESCE): Boolean =
        write(byteArrayOf(id.toByte()), coalesce) { sent += -id; true }

    private fun open() = OutLane().also { lane -> lane.open { sent += it[0].toInt(); true } }

    @Test
    fun oneTransferIsInFlightAtATime() {
        val lane = open()
        assertTrue(lane.send(1) && lane.send(2) && lane.send(3))
        assertEquals(listOf(1), sent)
        lane.completed()
        lane.completed()
        lane.completed()
        assertEquals(listOf(1, 2, 3), sent)
        assertTrue(lane.send(4))
        assertEquals("an idle endpoint takes a report at once", listOf(1, 2, 3, 4), sent)
    }

    /** A rumble the host sent before the teardown would start the motors again after the stop. */
    @Test
    fun aSealedLaneSendsNeitherPendingNorNewReports() {
        val lane = open()
        lane.send(1)
        lane.send(2, OutReportQueue.KEY_RUMBLE)
        lane.seal()
        assertFalse(lane.send(3))
        lane.completed()
        assertEquals(listOf(1), sent)
    }

    /** Before the reader has set its request up, and after it closed, a report goes out directly. */
    @Test
    fun withoutARequestAReportGoesOutDirectlyUntilTheSeal() {
        val lane = OutLane()
        assertTrue(lane.send(1))
        lane.open { sent += it[0].toInt(); true }
        lane.send(2)
        lane.close()
        assertTrue(lane.send(3))
        assertEquals(listOf(-1, 2, -3), sent)
        lane.seal()
        assertFalse(lane.send(4))
        assertEquals(listOf(-1, 2, -3), sent)
    }

    /** A pending report would otherwise carry a state that a later report has since replaced. */
    @Test
    fun aReportIsFinishedAsItLeavesNotAsItIsWritten() {
        var level = 10
        val lane = OutLane { byteArrayOf(it[0], level.toByte()) }
        val left = mutableListOf<List<Int>>()
        val take = { r: ByteArray -> left += r.map(Byte::toInt); true }
        lane.write(byteArrayOf(1), OutReportQueue.NO_COALESCE, take)
        lane.open(take)
        lane.write(byteArrayOf(2), OutReportQueue.NO_COALESCE, take)
        lane.write(byteArrayOf(3), OutReportQueue.NO_COALESCE, take)
        level = 0
        lane.completed()
        assertEquals(listOf(listOf(1, 10), listOf(2, 10), listOf(3, 0)), left)
    }

    /** A report the request refuses is skipped, and the next pending one goes instead. */
    @Test
    fun aRefusedSubmitTriesTheNextReport() {
        val lane = OutLane()
        var refuse = false
        lane.open { sent += it[0].toInt(); !refuse }
        lane.send(1)
        lane.send(2)
        lane.send(3)
        refuse = true
        lane.completed()
        assertEquals(listOf(1, 2, 3), sent)
    }
}
