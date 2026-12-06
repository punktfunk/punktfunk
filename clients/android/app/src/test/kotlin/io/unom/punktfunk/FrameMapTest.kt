package io.unom.punktfunk

import androidx.compose.ui.unit.IntSize
import io.unom.punktfunk.kit.VideoFit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Pure JVM test of [FrameMap] — how the whole-container gesture layer turns a finger into a frame
 * pixel. The placement itself is pinned by the kit's shared-vector test. Run:
 * `./gradlew :app:testDebugUnitTest`.
 */
class FrameMapTest {
    private val phone = IntSize(3216, 1440)

    @Test
    fun fitClampsABarContactOntoThePictureEdge() {
        // A 16:9 stream on a 20:9 panel: the picture spans x 328…2888.
        val m = VideoFrame(VideoFit.FIT, 1920, 1080).at(phone)
        assertEquals(0, m.x(100f))
        assertEquals(1919, m.x(3100f))
        assertEquals(960, m.x(1608f))
        assertEquals(1920 to 1080, m.width to m.height)
    }

    @Test
    fun cropMapsTheScreenEdgeOntoTheFirstVisibleRow() {
        val m = VideoFrame(VideoFit.CROP, 1920, 1080).at(phone)
        assertEquals(0, m.x(0f))
        assertEquals(110, m.y(0f)) // the top ~110 rows are cut off
        assertEquals(970, m.y(1440f))
    }

    @Test
    fun stretchReachesEveryFrameEdge() {
        val m = VideoFrame(VideoFit.STRETCH, 1920, 1080).at(phone)
        assertEquals(1919 to 1079, m.x(3216f) to m.y(1440f))
        assertEquals(0.5f, m.nx(1608f), 1e-3f)
    }

    @Test
    fun anUnknownFrameMapsTheContainerOntoItself() {
        val m = VideoFrame(VideoFit.CROP, 0, 0).at(IntSize(1280, 720))
        assertEquals(640 to 360, m.x(640f) to m.y(360f))
        assertEquals(1280 to 720, m.width to m.height)
    }

    @Test
    fun anUnmeasuredContainerIsEmpty() {
        assertTrue(VideoFrame(VideoFit.FIT, 1920, 1080).at(IntSize.Zero).isEmpty)
    }

    // A 1920×2160 picture spanning two screens: a Thor's lower 1240×1080 panel shows rows
    // 1080…2159, letterboxed, and the host still sees one 1920×2160 frame.
    @Test
    fun theLowerHalfLandsInTheLowerRows() {
        val m = VideoFrame(VideoFit.FIT, 1920, 2160, originY = 1080, span = 1080).at(IntSize(1240, 1080))
        assertEquals(1920 to 2160, m.width to m.height)
        assertEquals(1080, m.y(0f))
        assertEquals(2159, m.y(1080f))
        assertEquals(0.5f, m.ny(0f), 1e-3f)
        val crop = m.sourceCrop()
        assertEquals(0.5f, crop[1], 1e-3f)
        assertEquals(1f, crop[3], 1e-3f)
    }

    @Test
    fun theUpperHalfStopsAtTheSplit() {
        val m = VideoFrame(VideoFit.FIT, 1920, 2160, originY = 0, span = 1080).at(IntSize(1920, 1080))
        assertEquals(0 to 1079, m.y(0f) to m.y(1080f))
        assertEquals(0.5f, m.sourceCrop()[3], 1e-3f)
        assertEquals(floatArrayOf(0f, 0f, 1f, 1f).toList(), VideoFrame(VideoFit.FIT, 0, 0).at(IntSize.Zero).sourceCrop().toList())
    }

    // A fold in tabletop: two 1920×1080 boxes, an 84-px hinge between them, one 1920×2160 picture.
    @Test
    fun aPointOverTheOtherHalfMapsThroughIt() {
        val (upper, lower) = spannedHalves(VideoFrame(VideoFit.FIT, 1920, 2160), 1080, FoldSplit(1080, 84), 2244)
        val up = upper.at(IntSize(1920, 1080))
        assertEquals(1079, up.forY(1100f).y(1100f)) // over the hinge: this half's edge row
        assertEquals(1080, up.forY(1164f).y(1164f))
        assertEquals(1620, up.forY(1704f).y(1704f))
        val low = lower.at(IntSize(1920, 1080))
        assertEquals(100, low.forY(-1064f).y(-1064f))
        assertEquals(1080, low.forY(-40f).y(-40f))
    }

    @Test
    fun aSecondDisplaysHalvesStillClamp() {
        val (upper, _) = spannedHalves(VideoFrame(VideoFit.FIT, 1920, 2160), 1080, null, 2244)
        assertEquals(1079, upper.at(IntSize(1920, 1080)).forY(1700f).y(1700f))
        // A frame of unknown size maps each box onto itself, fold or not.
        val (unknown, _) = spannedHalves(VideoFrame(VideoFit.FIT, 0, 0), 0, FoldSplit(1080, 84), 2244)
        assertEquals(1079, unknown.at(IntSize(1920, 1080)).forY(1700f).y(1700f))
    }

    // A 1920×1080 mode on a 2176×1812 fold creased at 906: each half letterboxed by 147 px.
    @Test
    fun aLetterboxedHalfMapsAsItsOwnBoxDoes() {
        val (upper, lower) = spannedHalves(VideoFrame(VideoFit.FIT, 1920, 1080), 540, FoldSplit(906, 0), 1812)
        val box = IntSize(2176, 906)
        val up = upper.at(box)
        val low = lower.at(box)
        assertEquals(147, low.placement.dstY)
        for (y in listOf(906f, 1000f, 1359f, 1811f)) {
            for (x in listOf(0f, 1088f, 2175f)) {
                val m = up.forY(y)
                assertEquals(low.x(x) to low.y(y - 906), m.x(x) to m.y(y))
                assertEquals(low.ny(y - 906), m.ny(y), 1e-6f)
            }
        }
        assertEquals(810, up.forY(1359f).y(1359f))
    }
}
