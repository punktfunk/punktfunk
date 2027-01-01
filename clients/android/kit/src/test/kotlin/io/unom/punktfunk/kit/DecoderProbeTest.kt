package io.unom.punktfunk.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Pins [codecCaps], the rule behind the Hello's codec bits and 10-bit asks: a codec counts only
 * with a hardware decoder that fits the mode and, with 10-bit asked, decodes Main10. Also the
 * [DecoderSnapshot] a connect reads them and its flags from, the stream's [sizeNoticeDue], the
 * [decodableSize] Native stays within, and [pointsFit], the performance points' word on a mode.
 * Run: `./gradlew :kit:testDebugUnitTest -PskipRustBuild`.
 */
class DecoderProbeTest {
    private val hevc = "video/hevc"
    private val av1 = "video/av01"
    private val main10 = listOf(1, 2)

    @Test
    fun softwareAv1BelowApi29IsNotAdvertised() {
        // Below API 29 the name decides, whatever the flag says.
        val tv = listOf(
            DecoderFacts("OMX.MTK.VIDEO.DECODER.HEVC", hevc, hardware = false, profiles = main10),
            DecoderFacts("OMX.MTK.VIDEO.DECODER.SW.AV1", av1, hardware = true),
            DecoderFacts("libgav1", av1, hardware = true),
            DecoderFacts("c2.android.av1-decoder", av1, hardware = true),
        )
        assertEquals(DecodeCaps(1 or 2, false), codecCaps(tv, tenBit = false, api = 28))
    }

    @Test
    fun fromApi29TheHardwareFlagDecides() {
        val dav1d = listOf(DecoderFacts("c2.vendor.av1.decoder", av1, hardware = false))
        assertEquals(1, codecCaps(dav1d, tenBit = false, api = 29).codecBits)
        val hw = listOf(DecoderFacts("c2.vendor.av1.decoder", av1, hardware = true))
        assertEquals(1 or 4, codecCaps(hw, tenBit = false, api = 29).codecBits)
    }

    @Test
    fun aDecoderThatCannotTakeTheModeIsNotAdvertised() {
        val box = listOf(
            DecoderFacts("c2.mtk.avc.decoder", "video/avc", hardware = true),
            DecoderFacts("c2.mtk.av1.decoder", av1, hardware = true, fits = false),
        )
        assertEquals(1, codecCaps(box, tenBit = false, api = 33).codecBits)
        // A mode no decoder claims keeps the codecs: H.264 alone would fare worst there.
        assertEquals(1 or 4, codecCaps(box.drop(1), tenBit = false, api = 33).codecBits)
    }

    @Test
    fun tenBitKeepsOnlyTheCodecsThatDecodeMain10() {
        val box = listOf(
            DecoderFacts("c2.amlogic.hevc.decoder", hevc, hardware = true, profiles = main10),
            DecoderFacts("c2.amlogic.av1.decoder", av1, hardware = true, profiles = listOf(1)),
        )
        assertEquals(DecodeCaps(1 or 2, true), codecCaps(box, tenBit = true, api = 30))
        assertEquals(DecodeCaps(1 or 2 or 4, false), codecCaps(box, tenBit = false, api = 30))
    }

    @Test
    fun withoutAnyMain10DecoderTenBitIsDroppedAndTheCodecsStand() {
        val box = listOf(
            DecoderFacts("OMX.qcom.video.decoder.hevc", hevc, hardware = true, profiles = listOf(1)),
            DecoderFacts("OMX.qcom.video.decoder.av1", av1, hardware = true, profiles = listOf(1)),
        )
        assertEquals(DecodeCaps(1 or 2 or 4, false), codecCaps(box, tenBit = true, api = 28))
    }

    @Test
    fun blockedAndSecureDecodersNeverCount() {
        val box = listOf(
            DecoderFacts("OMX.qcom.video.decoder.hevcswvdec", hevc, hardware = true),
            DecoderFacts("c2.qti.hevc.decoder.secure", hevc, hardware = true),
            DecoderFacts("c2.qti.av1.decoder", av1, hardware = true, secureRequired = true),
        )
        assertEquals(1, codecCaps(box, tenBit = false, api = 33).codecBits)
    }

    @Test
    fun theStreamPickRanksHardwareThenVendorThenLowLatency() {
        val list = listOf(
            DecoderFacts("OMX.google.hevc.decoder", hevc, hardware = false),
            DecoderFacts("c2.other.hevc.decoder", hevc, hardware = true, lowLatency = true),
            DecoderFacts("c2.qti.hevc.decoder", hevc, hardware = true),
            DecoderFacts("c2.qti.hevc.decoder.low_latency", hevc, hardware = true, lowLatency = true),
        )
        assertEquals("c2.qti.hevc.decoder.low_latency", bestDecoder(list, api = 33)?.name)
        assertTrue(softwareByName("OMX.SEC.vp9.sw.dec") && !softwareByName("ARC.h264.decoder"))
    }

    /**
     * The size notice for a stream whose decoder accepted it but shows no picture: it speaks only
     * when no usable hardware decoder takes the size. A decoder that claims the size says nothing.
     */
    @Test
    fun theSizeNoticeNeedsNoFittingHardwareDecoder() {
        val phone = listOf(
            DecoderFacts("c2.qti.hevc.decoder", hevc, hardware = true, fits = false),
            DecoderFacts("c2.qti.hevc.decoder.secure", hevc, hardware = true),
            // A software decoder that fits, under a name no block rule drops: only the hardware
            // rule keeps it from counting.
            DecoderFacts("OMX.vendor.hevc.decoder.sw", hevc, hardware = false),
        )
        assertTrue(sizeNoticeDue(phone, api = 36))
        val fits = phone + DecoderFacts("c2.qti.hevc.decoder.low_latency", hevc, hardware = true)
        assertFalse(sizeNoticeDue(fits, api = 36))
    }

    /**
     * A connect's snapshot: the codec bits read the mode, the flags read the pick of each codec
     * advertised at any size. An AV1 decoder that misses the mode still has its pick read.
     */
    @Test
    fun aSnapshotReadsTheBitsAtTheModeAndTheFlagsAtAnySize() {
        val box = listOf(
            DecoderFacts("c2.android.avc.decoder", "video/avc", hardware = false),
            DecoderFacts("c2.amlogic.avc.decoder", "video/avc", hardware = true, partialFrame = true),
            DecoderFacts("c2.amlogic.hevc.decoder", hevc, hardware = true, profiles = main10, partialFrame = true),
            DecoderFacts("c2.amlogic.av1.decoder", av1, hardware = true, fits = false),
        )
        val tv = DecoderSnapshot(box, false, pyrowave = true, api = 33, vendorApi = 202404, soc = "", listed = true, census = "")
        assertEquals(DecodeCaps(1 or 2 or 8, false), tv.decode)
        assertEquals(
            listOf("c2.amlogic.avc.decoder", "c2.amlogic.hevc.decoder", "c2.amlogic.av1.decoder"),
            tv.picks.map { it.second?.name },
        )
        assertFalse(tv.multiSliceTolerant || tv.partialFrameCapable || tv.needsStudioSdr)

        val qti = listOf(
            DecoderFacts("c2.qti.avc.decoder", "video/avc", hardware = true, partialFrame = true),
            DecoderFacts("c2.qti.hevc.decoder", hevc, hardware = true, partialFrame = true),
        )
        val phone = DecoderSnapshot(qti, false, pyrowave = false, api = 33, vendorApi = 32, soc = "", listed = true, census = "")
        assertEquals(DecodeCaps(1 or 2, false), phone.decode)
        assertTrue(phone.multiSliceTolerant && phone.partialFrameCapable && phone.needsStudioSdr)

        // No codec list: H.264 alone, no flag, and no decoder opened for the caps line.
        val none = DecoderSnapshot(emptyList(), true, pyrowave = false, api = 33, vendorApi = 0, soc = "", listed = false, census = "")
        assertEquals(DecodeCaps(1, false), none.decode)
        assertFalse(none.multiSliceTolerant || none.partialFrameCapable || none.needsStudioSdr)
        assertEquals("codec list unavailable", none.capsReport())
    }

    /** Snapdragon 695 (`media_codecs_blair.xml`): 1920 a side, 1920×1088 of macroblocks. */
    private val sd695 = { w: Int, h: Int -> w <= 1920 && h <= 1920 && ((w + 15) / 16) * ((h + 15) / 16) <= 8160 }
    private val uhd = { w: Int, h: Int -> w <= 4096 && h <= 2176 }
    private val avc = "video/avc"
    private val noPyrowave = { false }

    private fun hw(name: String, mime: String, takes: (Int, Int) -> Boolean) =
        DecoderFacts(name, mime, hardware = true, takes = takes)

    @Test
    fun nativeShrinksToTheLargestSizeOfItsShapeTheDecoderTakes() {
        val phone = listOf(hw("c2.qti.avc.decoder", avc, sd695), hw("c2.qti.hevc.decoder", hevc, sd695))
        assertEquals(1920 to 864, decodableSize(phone, 34, 0, noPyrowave, 2400, 1080))
        // A size the decoder takes stays, and so does an odd one.
        assertEquals(1920 to 1080, decodableSize(phone, 34, 0, noPyrowave, 1920, 1080))
        assertEquals(1600 to 721, decodableSize(phone, 34, 0, noPyrowave, 1600, 721))
        // Two screens stacked: a square-ish picture, the shape kept with even sides.
        assertEquals(1512 to 1360, decodableSize(phone, 34, 0, noPyrowave, 2400, 2160))
    }

    @Test
    fun onlyAUsableHardwareDecoderSetsTheSize() {
        val decoders = listOf(
            hw("c2.qti.hevc.decoder", hevc, sd695),
            DecoderFacts("c2.android.hevc.decoder", hevc, hardware = false, takes = uhd),
            DecoderFacts("OMX.vendor.hevc.decoder.sw", hevc, hardware = false, takes = uhd),
            hw("c2.qti.hevc.decoder.secure", hevc, uhd),
            DecoderFacts("c2.vendor.hevc.decoder", hevc, hardware = true, secureRequired = true, takes = uhd),
        )
        assertEquals(1920 to 864, decodableSize(decoders, 34, 0, noPyrowave, 2400, 1080))
        // No usable hardware decoder with limits, or one that takes nothing: the size stands and
        // the notice speaks.
        assertEquals(2400 to 1080, decodableSize(decoders.drop(1), 34, 0, noPyrowave, 2400, 1080))
        assertEquals(2400 to 1080, decodableSize(emptyList(), 34, 0, noPyrowave, 2400, 1080))
        val unlimited = listOf(DecoderFacts("c2.x", hevc, hardware = true))
        assertEquals(2400 to 1080, decodableSize(unlimited, 34, 0, noPyrowave, 2400, 1080))
        assertEquals(2400 to 1080, decodableSize(listOf(hw("c2.x", hevc) { _, _ -> false }), 34, 0, noPyrowave, 2400, 1080))
    }

    @Test
    fun aPreferredCodecNarrowsTheDecodersOnlyWhenThisDeviceHasIt() {
        val tv = listOf(hw("c2.amlogic.avc.decoder", avc, sd695), hw("c2.amlogic.hevc.decoder", hevc, uhd))
        // Automatic: the largest any codec takes, since the host picks among what fits.
        assertEquals(3840 to 2160, decodableSize(tv, 34, 0, noPyrowave, 3840, 2160))
        assertEquals(1920 to 1080, decodableSize(tv, 34, 1, noPyrowave, 3840, 2160))
        assertEquals(3840 to 2160, decodableSize(tv, 34, 2, noPyrowave, 3840, 2160))
        // No AV1 decoder here, or one with no limits: the host falls back, so every codec's count.
        assertEquals(3840 to 2160, decodableSize(tv, 34, 4, noPyrowave, 3840, 2160))
        val av1Unlimited = tv.take(1) + DecoderFacts("c2.amlogic.av1.decoder", av1, hardware = true)
        assertEquals(1920 to 1080, decodableSize(av1Unlimited, 34, 4, noPyrowave, 3840, 2160))
        // PyroWave decodes on the GPU; without one that does, the host falls back too.
        assertEquals(2400 to 1080, decodableSize(tv.take(1), 34, 8, { true }, 2400, 1080))
        assertEquals(1920 to 864, decodableSize(tv.take(1), 34, 8, noPyrowave, 2400, 1080))
    }

    @Test
    fun largestFitKeepsEvenSidesAndGivesUpUnchanged() {
        assertEquals(1280 to 576, largestFit(2400, 1080) { w, _ -> w <= 1281 })
        assertEquals(2400 to 1080, largestFit(2400, 1080) { _, _ -> false })
        assertEquals(0 to 0, largestFit(0, 0) { _, _ -> false })
    }

    /** A listed point as AOSP's `PerformancePoint.covers` reads it: 16×16 blocks, rate, block rate. */
    private fun point(pw: Int, ph: Int, pfps: Int): (Int, Int, Int) -> Boolean {
        val blocks = { w: Int, h: Int -> ((w + 15) / 16).toLong() * ((h + 15) / 16) }
        return { w, h, fps ->
            blocks(pw, ph) >= blocks(w, h) && pfps >= fps &&
                blocks(pw, ph) * pfps >= blocks(w, h) * fps
        }
    }

    @Test
    fun aFasterPointCoversTheModeAndALargerOneItsPixelRate() {
        // The SHIELD's HEVC decoder lists only 4K60.
        val shield = point(3840, 2160, 60)
        assertTrue(pointsFit(3840, 2160, 60, limits = false, covers = shield))
        assertTrue(pointsFit(1920, 1080, 120, limits = true, covers = shield))
        assertTrue(pointsFit(1920, 1080, 144, limits = true, covers = shield))
        // 1080 lines round up to 68 blocks: 1080p240 outruns 4K60's block rate.
        assertFalse(pointsFit(1920, 1080, 240, limits = true, covers = shield))
        // Without the limits' word, a slower point vouches only for its own rate.
        assertFalse(pointsFit(1920, 1080, 120, limits = false, covers = shield))
        // A point no larger than the frame proves no extra rate.
        assertFalse(pointsFit(1920, 1080, 120, limits = true, covers = point(1920, 1080, 60)))
    }
}
