package io.unom.punktfunk

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** Pure JVM test of the stream's display-mode pick ([pickStreamMode]). */
class StreamModeTest {
    /** A Pixel 8 Pro's table: two sizes, each at 60 and 120 Hz. */
    private val low60 = PanelMode(1, 2244, 1008, 60f)
    private val low120 = PanelMode(2, 2244, 1008, 120f)
    private val full60 = PanelMode(3, 2992, 1344, 60f)
    private val full120 = PanelMode(4, 2992, 1344, 120f)
    private val table = listOf(low60, low120, full60, full120)

    private fun pick(current: PanelMode, hz: Int, size: Pair<Int, Int>?) =
        pickStreamMode(table, current, hz.toFloat(), size)?.id

    @Test
    fun aStreamOfThePanelSizeTakesThePanelToIt() {
        assertEquals(3, pick(low60, 60, 2992 to 1344))
        assertEquals(4, pick(low60, 120, 2992 to 1344))
        // The refresh rule holds at the new size: a 30 stream gets its smallest multiple.
        assertEquals(3, pick(low120, 30, 2992 to 1344))
    }

    @Test
    fun anyOtherStreamKeepsTheUsersResolution() {
        assertEquals(1, pick(low60, 60, 2244 to 1008))
        assertEquals(2, pick(low60, 120, 1920 to 1080))
        assertEquals(2, pick(low120, 120, null))
        // A phone already at full size is never taken down to a smaller stream's size.
        assertEquals(3, pick(full120, 60, 2244 to 1008))
        assertNull(pick(low60, 0, 2992 to 1344))
    }

    /** A TV's table: 59.94 beside 60, 119.88 beside 120. The stream's own rate wins. */
    @Test
    fun aFractionalStreamTakesTheModeAtItsRate() {
        val ntsc60 = PanelMode(1, 3840, 2160, 59.94f)
        val whole60 = PanelMode(2, 3840, 2160, 60f)
        val ntsc120 = PanelMode(3, 3840, 2160, 119.88f)
        val whole120 = PanelMode(4, 3840, 2160, 120f)
        val tv = listOf(ntsc60, whole60, ntsc120, whole120)
        fun at(hz: Float) = pickStreamMode(tv, whole60, hz, null)?.id
        assertEquals(1, at(59.94f))
        assertEquals(2, at(60f))
        assertEquals(3, at(119.88f))
        assertEquals(4, at(120f))
        // No mode at the stream's rate: the nearest double, 119.88 under a 59.94 stream.
        val doubles = listOf(ntsc120, whole120)
        assertEquals(3, pickStreamMode(doubles, whole120, 59.94f, null)?.id)
        assertEquals(4, pickStreamMode(doubles, whole120, 60f, null)?.id)
        // A panel that lists only 59.94 serves a 60 stream at it.
        assertEquals(1, pickStreamMode(listOf(ntsc60), ntsc60, 60f, null)?.id)
    }

    /** A SHIELD's table, 4K at 59.94 and 60 and 1080p at 60 and 120. The player runs it at 4K59.94. */
    private val shield = listOf(
        PanelMode(1, 3840, 2160, 59.94f),
        PanelMode(2, 3840, 2160, 60f),
        PanelMode(3, 1920, 1080, 60f),
        PanelMode(4, 1920, 1080, 120f),
    )

    private fun tvPin(
        size: Pair<Int, Int>,
        hz: Float,
        match: MatchContentRate = MatchContentRate.ALWAYS,
        modes: List<PanelMode> = shield,
        playerMode: Int = 1,
    ) = tvStreamPin(modes, modes.first { it.id == playerMode }, hz, size, match)?.id

    /** The presenter's seed on the SHIELD at [live], from the player's mode id [tvPlayer]. */
    private fun seed(live: Int, tvPlayer: Int, hz: Float, match: MatchContentRate = MatchContentRate.ALWAYS) =
        streamModeOf(shield, shield.first { it.id == live }, hz, 1920 to 1080, tvPlayer, match)?.id

    @Test
    fun aTvLeavesItsSizeOnlyForTheStreamsRate() {
        assertEquals(4, tvPin(1920 to 1080, 120f))
        // 4K has 60: the frame-rate vote reaches it.
        assertNull(tvPin(1920 to 1080, 60f))
        // No mode that covers 4K runs at 120.
        assertNull(tvPin(3840 to 2160, 120f))
        // A phone never takes the table's other size for a smaller stream.
        assertEquals(2, pickStreamMode(shield, shield[0], 120f, 1920 to 1080)?.id)
    }

    @Test
    fun belowApi31ATvPinsOnlyWhenItsOwnModeDoesNotFit() {
        // 1080p60 under a 120 stream: the seamless vote can't reach 1080p120.
        assertEquals(4, tvPin(1920 to 1080, 120f, MatchContentRate.SEAMLESS, playerMode = 3))
        // 1080p120 serves a 60 stream at twice its rate.
        assertNull(tvPin(1920 to 1080, 60f, MatchContentRate.SEAMLESS, playerMode = 4))
        // 59.94 is within a hertz of a 60 stream.
        assertNull(tvPin(1920 to 1080, 60f, MatchContentRate.SEAMLESS))
        assertNull(tvPin(3840 to 2160, 120f, MatchContentRate.SEAMLESS))
    }

    @Test
    fun aTvSetToNeverMatchKeepsThePlayersMode() {
        // 4K59.94 has no 120: either other choice pins 1080p120.
        assertNull(tvPin(1920 to 1080, 120f, MatchContentRate.NEVER))
        assertNull(tvPin(1920 to 1080, 120f, MatchContentRate.NEVER, playerMode = 3))
        assertEquals(1, seed(live = 1, tvPlayer = 1, hz = 120f, MatchContentRate.NEVER))
        assertEquals(4, seed(live = 1, tvPlayer = 1, hz = 120f, MatchContentRate.SEAMLESS))
    }

    @Test
    fun aTvKeepsItsHdrTypes() {
        val hdr = shield.map { if (it.width == 3840) it.copy(hdr = 3) else it }
        assertNull(tvPin(1920 to 1080, 120f, modes = hdr))
    }

    @Test
    fun theSeedReadsThePlayersModeNotTheLiveOne() {
        // Back to back: the TV still sits in the last pin, 1080p120, and the player's mode is 4K59.94.
        assertEquals(4, seed(live = 4, tvPlayer = 1, hz = 120f))
        assertEquals(2, seed(live = 4, tvPlayer = 1, hz = 60f))
        // Below API 31 the vote leaves the TV at the player's mode.
        assertEquals(1, seed(live = 4, tvPlayer = 1, hz = 60f, MatchContentRate.SEAMLESS))
        assertEquals(4, seed(live = 1, tvPlayer = 4, hz = 60f, MatchContentRate.SEAMLESS))
        // Off a TV, or an id the table doesn't list: the pick from the live mode.
        assertEquals(3, seed(live = 4, tvPlayer = 0, hz = 60f))
        assertEquals(3, seed(live = 4, tvPlayer = 9, hz = 60f))
    }

    @Test
    fun aTvDecidesFromThePlayersModeNotTheLastPin() {
        val pin = TvModePin()
        val decidedFrom = mutableListOf<Int>()
        fun next(live: Int, to: Int, match: MatchContentRate = MatchContentRate.SEAMLESS) =
            pin.next(live, match) { decidedFrom += it; to }
        assertEquals(4, next(live = 1, to = 4))
        // The next session starts while the TV still sits in pin 4, and pins nothing.
        assertEquals(0, next(live = 4, to = 0))
        // The TV still sits in pin 4: the player's mode holds.
        next(live = 4, to = 0)
        // The TV has left the pin: the live mode is the player's.
        next(live = 2, to = 0, MatchContentRate.NEVER)
        assertEquals(listOf(1, 1, 1, 2), decidedFrom)
        assertEquals(2, pin.playerMode)
        // The seed reads the choice the pin decided under, not a later one.
        assertEquals(MatchContentRate.NEVER, pin.match)
    }
}
