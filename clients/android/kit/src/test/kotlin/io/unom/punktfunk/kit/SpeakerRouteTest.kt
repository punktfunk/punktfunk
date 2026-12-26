package io.unom.punktfunk.kit

import org.junit.Assert.assertEquals
import org.junit.Test

/** The speaker pair follows the headphones in a wired pad's jack. */
class SpeakerRouteTest {
    private val model = DsDevice.Model.DUALSENSE
    private val written = mutableListOf<String>()
    private val route = SpeakerRoute { r ->
        written += when (r.toList()) {
            DsDevice.ds5JackRouteReport(model).toList() -> "jack"
            DsDevice.ds5SpeakerRouteReport(model).toList() -> "speaker"
            else -> "?"
        }
    }

    @Test
    fun aPlugAndAnUnplugEachWriteOnce() {
        for (headphones in listOf(false, false, true, true, false)) route.follow(model, headphones)
        assertEquals(listOf("speaker", "jack", "speaker"), written)
        route.reset()
        route.follow(model, false)
        assertEquals("a new claim may hold a pad that was off", listOf("speaker", "jack", "speaker", "speaker"), written)
    }

    /** A game that picks the speaker keeps its volume, and headphones keep the sound. */
    @Test
    fun aGamesOutputPathIsDroppedOnlyUnderHeadphones() {
        assertEquals("speaker setting off: the game decides", 0x1E, route.allowed(0x1E))
        route.follow(model, false)
        assertEquals(0x1E, route.allowed(0x1E))
        route.follow(model, true)
        assertEquals(0x0E, route.allowed(0x1E))
    }
}
