package io.unom.punktfunk.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Which wired pads a stream holds as pads come and go and the stream leaves the screen. */
class WiredPadsTest {
    private val attached = mutableListOf<String>()
    private val denied = mutableSetOf<String>()
    private val refused = mutableSetOf<String>()

    /** What happened to the pads, in order: `claim`, `resume`, `lend`, `unplug`. */
    private val log = mutableListOf<String>()

    private inner class FakePad : WiredPad<String> {
        override var device: String? = null
        override var isLent = false

        override fun startUsb(dev: String): Boolean {
            if (dev in refused) return false
            log += (if (isLent) "resume " else "claim ") + dev
            isLent = false
            device = dev
            return true
        }

        override fun lend() {
            if (device == null || isLent) return
            log += "lend $device"
            isLent = true
        }

        override fun stop() {
            if (device == null) return
            log += "unplug $device"
            device = null
            isLent = false
        }
    }

    private val pads = WiredPads({ attached.toList() }, { it !in denied }) { FakePad() }

    private fun happened(vararg events: String) {
        assertEquals(events.toList(), log)
        log.clear()
    }

    @Test
    fun aPadGoesToAndroidWhileTheStreamIsAwayAndComesBackOnItsSlot() {
        attached += "a"
        pads.sync()
        pads.setAway(true)
        happened("claim a", "lend a")
        // The attach of any device asks again. A pad must not be claimed for a hidden stream.
        attached += "b"
        denied += "b"
        pads.sync()
        assertTrue(log.isEmpty())
        pads.setAway(false)
        happened("resume a")
    }

    @Test
    fun aPadUnpluggedWhileAwayLeavesTheGameThen() {
        attached += "a"
        pads.sync()
        pads.setAway(true)
        log.clear()
        attached.clear()
        pads.sync()
        happened("unplug a")
        pads.setAway(false)
        assertTrue(log.isEmpty())
    }

    /** Another app may hold the pad, or its grant may be gone. */
    @Test
    fun aPadThatCannotBeClaimedAgainLeavesTheGame() {
        attached += listOf("a")
        pads.sync()
        for (blocked in listOf(refused, denied)) {
            pads.setAway(true)
            log.clear()
            blocked += "a"
            pads.setAway(false)
            happened("unplug a")
            blocked.clear()
            pads.sync()
            happened("claim a")
        }
    }

    @Test
    fun aReplugIsCapturedOnlyWithItsGrant() {
        attached += "a"
        denied += "a"
        pads.sync()
        assertTrue(log.isEmpty())
        denied.clear()
        pads.sync()
        pads.sync()
        happened("claim a")
    }
}
