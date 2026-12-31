package io.unom.punktfunk

import org.junit.Assert.assertEquals
import org.junit.Test

/** What the menu offers for the picture, and what becomes of a pick. */
class ModePicksTest {
    private val uhd = 3840 to 2160
    private val qhd = 2560 to 1440
    private val fhd = 1920 to 1080
    private val hd = 1280 to 720

    @Test
    fun aSizeIsOfferedOnceTheScreensOwnFirst() {
        assertEquals(listOf(uhd, qhd, fhd, hd), sizeChoices(native = uhd, live = uhd))
        assertEquals("a 1080p screen reaches 720p", listOf(fhd, qhd, hd), sizeChoices(native = fhd, live = qhd))
        val odd = 1240 to 1080
        assertEquals("the size that runs is always there", listOf(fhd, qhd, hd, odd), sizeChoices(native = fhd, live = odd))
    }

    @Test
    fun aRateIsOfferedOnceTheScreensOwnFirst() {
        assertEquals(listOf(60, 120), rateChoices(native = 60, live = 120))
        assertEquals(listOf(144, 120, 60), rateChoices(native = 144, live = 60))
        assertEquals(listOf(120, 60, 90), rateChoices(native = 120, live = 90))
    }

    @Test
    fun anAskIsFollowedUntilTheModeRunsTheHostRefusesOrTimeIsUp() {
        val asked = intArrayOf(1920, 1080, 120, 120_000)
        val before = intArrayOf(1920, 1080, 60, 60_000)
        assertEquals(ModeAsk.WAITING, modeAsk(asked, before, refused = false, waitedMs = 500))
        assertEquals("a slow display", ModeAsk.WAITING, modeAsk(asked, before, refused = false, waitedMs = 4_900))
        assertEquals(ModeAsk.TAKEN, modeAsk(asked, asked, refused = false, waitedMs = 3_000))
        assertEquals("another ask was refused", ModeAsk.TAKEN, modeAsk(asked, asked, refused = true, waitedMs = 100))
        assertEquals("119.88", ModeAsk.TAKEN, modeAsk(asked, intArrayOf(1920, 1080, 120, 119_880), false, 100))
        assertEquals(ModeAsk.REFUSED, modeAsk(asked, before, refused = true, waitedMs = 100))
        assertEquals(ModeAsk.UNANSWERED, modeAsk(asked, before, refused = false, waitedMs = MODE_ASK_MS))
    }
}
