package io.unom.punktfunk

import io.unom.punktfunk.kit.ConnectRequest
import io.unom.punktfunk.kit.Gamepad
import io.unom.punktfunk.kit.security.ClientIdentity
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** What a pad session asks the host for, and what of a stream's it keeps. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36]) // Robolectric has no SDK 37 image yet; the app targets 37
class PadSessionTest {
    private fun spec(settings: Settings) =
        DialSpec(settings, ClientIdentity("cert", "key"), "10.0.0.2", 9777, "ab".repeat(32), launch = "steam:1", dialer = "touch/host-grid")

    private fun request(spec: DialSpec): ConnectRequest =
        dialRequest(spec, Gamepad.PREF_DUALSENSE, "Phone", "1.0.0", unlocks = false)

    @Test
    fun a_pad_session_asks_for_the_pads_and_nothing_else() {
        val stream = spec(Settings(gamepadForwarding = false, hdrEnabled = true, bitrateKbps = 40_000, audioChannels = 8))
        assertFalse(stream.padOnly)
        val pads = stream.asPadSession()
        assertTrue(pads.padOnly)
        assertTrue(pads.settings.gamepadForwarding)
        val said = request(pads)
        assertEquals(4, said.deliveryFlags)
        assertEquals(Gamepad.PREF_DUALSENSE, said.gamepadPref)
        assertEquals("ab".repeat(32), said.pinHex)
        assertEquals("android 1.0.0 touch/host-grid", said.dialer)
        // No game, no picture and no sound, whatever the player streams with.
        assertEquals(null, said.launch)
        assertEquals(0, said.bitrateKbps)
        assertEquals(0, said.videoCodecs)
        assertFalse(said.hdrEnabled || said.tenBitSdr || said.keepHostAudio || said.clientCursor)
        assertEquals(2, said.audioChannels)
    }

    @Test
    fun a_controllers_own_sound_and_haptics_follow_the_settings() {
        assertTrue(request(spec(Settings(padHaptics = true, padSpeaker = false)).asPadSession()).padAudioOk)
        assertFalse(request(spec(Settings(padHaptics = false, padSpeaker = false)).asPadSession()).padAudioOk)
    }
}
