package io.unom.punktfunk.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Whose mute a DualSense's mic light shows. */
class PadMicTest {
    @Test
    fun theLightFollowsThisMicWhileTheButtonsStayHere() {
        val mic = PadMic(systemForward = false)
        assertFalse("no microphone runs yet: the host drives the light", mic.follow(muted = true, uplink = false))
        assertNull(mic.light)
        assertTrue(mic.muted)
        assertTrue(mic.follow(muted = true, uplink = true))
        assertEquals(1, mic.light)
        assertTrue(mic.follow(muted = false, uplink = true))
        assertEquals(0, mic.light)
        assertFalse(mic.follow(muted = false, uplink = true))
        assertTrue("the light goes back to the host with the capture", mic.follow(muted = false, uplink = false))
        assertNull(mic.light)
    }

    @Test
    fun forwardedButtonsLeaveTheLightToTheHost() {
        val mic = PadMic(systemForward = true)
        for (muted in listOf(true, false)) assertFalse(mic.follow(muted, uplink = true))
        assertNull(mic.light)
        mic.follow(muted = true, uplink = true)
        assertTrue("the mute itself stays readable", mic.muted)
    }
}
