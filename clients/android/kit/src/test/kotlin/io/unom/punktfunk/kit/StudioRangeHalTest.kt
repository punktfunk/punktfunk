package io.unom.punktfunk.kit

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Pins the two rules behind [DecoderSnapshot.needsStudioSdr]: [limitedOnlyBt709Hal], a Qualcomm
 * decoder on a vendor older than Android 13, and [fullRangeBt709LosesPlane], an RK3588.
 * Run: `./gradlew :kit:testDebugUnitTest`.
 */
class StudioRangeHalTest {
    @Test
    fun anOldQualcommVendorAsks() {
        assertTrue(limitedOnlyBt709Hal("c2.qti.avc.decoder.low_latency", 30))
        assertTrue(limitedOnlyBt709Hal("OMX.qcom.video.decoder.avc", 32))
    }

    @Test
    fun anUnreadableVendorLevelAsks() = assertTrue(limitedOnlyBt709Hal("c2.qti.hevc.decoder", 0))

    @Test
    fun anAndroid13OrLaterQualcommVendorKeepsFullRange() {
        assertFalse(limitedOnlyBt709Hal("c2.qti.hevc.decoder", 33))
        assertFalse(limitedOnlyBt709Hal("c2.qti.av1.decoder.low_latency", 202404))
    }

    @Test
    fun otherVendorsNeverAsk() = assertFalse(limitedOnlyBt709Hal("c2.exynos.hevc.decoder", 30))

    @Test
    fun anRk3588Asks() {
        assertTrue(fullRangeBt709LosesPlane("RK3588"))
        assertTrue(fullRangeBt709LosesPlane("rk3588s"))
    }

    @Test
    fun otherSocsKeepFullRange() {
        for (soc in listOf("", "unknown", "RK3568", "RK3528", "RK3576", "SM8550")) {
            assertFalse(soc, fullRangeBt709LosesPlane(soc))
        }
    }

    /** The SoC asks on its own: the composer reads the layer, whichever decoder filled it. */
    @Test
    fun anRk3588SnapshotAsksWithoutAPick() {
        fun box(soc: String) = DecoderSnapshot(
            emptyList(), false, pyrowave = false, api = 31, vendorApi = 31, soc = soc, listed = false, census = "",
        )
        assertTrue(box("RK3588").needsStudioSdr)
        assertFalse(box("RK3568").needsStudioSdr)
    }
}
