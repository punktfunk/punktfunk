package io.unom.punktfunk

import androidx.compose.ui.input.pointer.PointerId
import io.unom.punktfunk.kit.SessionAccess
import org.junit.Assert.assertEquals
import org.junit.Test

/** What the stream re-reads when the host changes what the session may do. */
class LiveCapsTest {
    private val desktop = HostCaps(pen = true, touch = true, text = false, cursor = true)
    private val gameMode = HostCaps(pen = false, touch = true, text = true, cursor = false)

    @Test
    fun theCachedOffersAreReadAgainOnlyWhenTheSequenceMoves() {
        var seq = 0
        var host = gameMode
        var pad = false
        var reads = 0
        val ui = StreamUi(
            0, intArrayOf(SessionAccess.ALL, 0), StatsVerbosity.entries.first(),
            applyInvertScroll = { true },
            readTouchpad = { HostTouchpad(pad, pad) },
            readCapsSeq = { seq },
            readCaps = { reads++; host },
        )
        ui.seed()
        assertEquals(gameMode, ui.caps)

        host = desktop
        pad = true
        ui.followCaps()
        assertEquals("the sequence stood still", gameMode, ui.caps)
        assertEquals(false, ui.touchpad.presents)
        assertEquals(1, reads)

        for ((n, offer) in listOf(desktop, gameMode, desktop).withIndex()) {
            host = offer
            pad = offer.pen
            seq = n + 1
            ui.followCaps()
            assertEquals(offer, ui.caps)
            assertEquals(offer.pen, ui.touchpad.presents)
            assertEquals(n + 1, ui.capsSeq)
        }
    }

    @Test
    fun theCursorIsMadeAndDroppedOnTheEdgesAndToldAgainBetweenThem() {
        val log = mutableListOf<String>()
        var made = 0
        var cursor: Int? = null
        for (offered in listOf(false, true, true, false, false, true)) {
            cursor = followOffer(
                cursor, offered,
                make = { (++made).also { log += "make $it" } },
                again = { log += "again $it" },
                drop = { log += "drop $it" },
            )
        }
        assertEquals(listOf("make 1", "again 1", "drop 1", "make 2"), log)
        assertEquals(2, cursor)
    }

    @Test
    fun aPassthroughPickReturnsWhenTheHostTakesTouchAgain() {
        assertEquals(TouchMode.TRACKPAD, effectiveTouchMode(TouchMode.TOUCH, hostTouch = false))
        assertEquals(TouchMode.TOUCH, effectiveTouchMode(TouchMode.TOUCH, hostTouch = true))
        for (mode in TouchMode.entries - TouchMode.TOUCH) {
            assertEquals(mode, effectiveTouchMode(mode, hostTouch = false))
        }
    }

    @Test
    fun aStylusContactKeepsTheRouteItBeganOn() {
        val stylus = StylusStream(now = { 0L }) { _, _ -> }
        stylus.offered = false
        val early = PointerId(1)
        assertEquals("down without a pen: a finger", false, stylus.takes(early, heldBefore = false))
        stylus.offered = true
        assertEquals("still that finger mid-drag", false, stylus.takes(early, heldBefore = true))
        val next = PointerId(2)
        assertEquals(true, stylus.takes(next, heldBefore = false))
        stylus.offered = false
        assertEquals("a withdrawn stroke is no finger", true, stylus.takes(next, heldBefore = true))
        assertEquals(false, stylus.takes(PointerId(3), heldBefore = false))
    }

    @Test
    fun theClipboardIsAnnouncedAgainOnlyWhenSharingComesBack() {
        val sharing = ClipSharing()
        val states = listOf(true, true, false, false, true, true, false, true)
        assertEquals(
            listOf(false, false, false, false, true, false, false, true),
            states.map(sharing::backOn),
        )
    }
}
