package io.unom.punktfunk.kit

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class FeelTest {
    /** Every tuned click, 12 ms long but for a thud's 300. */
    private val allTaps = TapKind.entries.associateWith { if (it == TapKind.THUD) 300 else 12 }

    private fun click(at: Int, strength: Float, sharpness: Float) = Feel.Beat(at, 0, strength, sharpness)

    private fun taps(vararg beats: Feel.Beat, kinds: Map<TapKind, Int> = allTaps) =
        (bodyBuzz(beats.toList(), kinds, amplitudes = true) as Buzz.Taps).taps

    @Test
    fun `an event reads as its cue`() {
        val feel = Feel.from(
            JSONObject(
                """{"key":"move 0 -1 1","cue":"move","hands":"pad","pan":-1.0,""" +
                    """"beats":[{"at":0,"len":0,"i":0.450,"s":0.750}],""" +
                    """"motors":[{"at":0,"ms":30,"low":0.000,"high":0.202}]}""",
            ),
        )
        assertEquals("move 0 -1 1", feel.key)
        assertFalse(feel.onBody)
        assertEquals(listOf(Feel.Beat(0, 0, 0.45f, 0.75f)), feel.beats)
        assertEquals(listOf(Feel.Motor(0, 30, 0f, 0.202f)), feel.motors)
        assertTrue(Feel.from(JSONObject("""{"hands":"body"}""")).onBody)
    }

    @Test
    fun `sharpness picks the tuned click and strength scales it`() {
        assertEquals(
            listOf(TapKind.THUD, TapKind.LOW_TICK, TapKind.CLICK, TapKind.TICK),
            listOf(0.1f, 0.3f, 0.5f, 0.9f).map { taps(click(0, 1f, it)).single().kind },
        )
        assertEquals(listOf(Tap(TapKind.TICK, 0.45f, 0)), taps(click(0, 0.45f, 0.75f)))
        val old = mapOf(TapKind.TICK to 0, TapKind.CLICK to 0)
        assertEquals(TapKind.CLICK, taps(click(0, 1f, 0.1f), kinds = old).single().kind)
        assertEquals(TapKind.TICK, taps(click(0, 1f, 0.3f), kinds = old).single().kind)
    }

    @Test
    fun `a click waits from the end of the one before it`() {
        assertEquals(listOf(0, 78), taps(click(0, 0.5f, 0.5f), click(90, 1f, 0.9f)).map { it.delayMs })
        // Just too close: the second follows at once.
        assertEquals(listOf(0, 0), taps(click(0, 0.5f, 0.5f), click(5, 1f, 0.9f)).map { it.delayMs })
    }

    @Test
    fun `an echo inside a thud is left out`() {
        assertEquals(1, taps(click(0, 1f, 0.1f), click(80, 0.5f, 0.1f)).size)
    }

    @Test
    fun `a held beat is a waveform, or one buzz without levels`() {
        val beats = listOf(click(0, 1f, 1f), Feel.Beat(40, 100, 0.5f, 0.2f))
        assertEquals(
            Buzz.Wave(listOf(10L, 30L, 100L), listOf(128, 0, 64)),
            bodyBuzz(beats, allTaps, amplitudes = true),
        )
        assertEquals(Buzz.Once(140), bodyBuzz(beats, emptyMap(), amplitudes = false))
        assertNull(bodyBuzz(emptyList(), allTaps, amplitudes = true))
    }

    @Test
    fun `each motor plays its own part, long enough to be felt`() {
        val motors = listOf(Feel.Motor(0, 10, 0f, 0.2f), Feel.Motor(100, 60, 1f, 0f))
        assertEquals(Buzz.Wave(listOf(30L, 70L, 60L), listOf(51, 0, 0)), motorWave(motors) { it.high })
        assertEquals(Buzz.Wave(listOf(30L, 70L, 60L), listOf(0, 0, 255)), motorWave(motors) { it.low })
        assertNull(motorWave(listOf(Feel.Motor(0, 30, 0f, 0.2f))) { it.low })
    }

    @Test
    fun `a stretched motor run ends where the next begins`() {
        val motors = listOf(Feel.Motor(0, 10, 0f, 1f), Feel.Motor(20, 40, 0f, 0.5f))
        assertEquals(Buzz.Wave(listOf(20L, 40L), listOf(255, 128)), motorWave(motors) { it.high })
    }

    /** A wired DualSense, and every pad without voice coils, keeps the route it has. */
    @Test
    fun `only a DualSense off USB plays over Bluetooth`() {
        val (sony, dualSense, edge) = Triple(DsDevice.VID_SONY, DsDevice.PID_DUALSENSE, DsDevice.PID_DUALSENSE_EDGE)
        assertTrue(overBluetooth(sony, dualSense, emptyList()))
        assertTrue(overBluetooth(sony, edge, listOf(0x1532 to 0x071B)))
        assertFalse(overBluetooth(sony, dualSense, listOf(sony to dualSense)))
        assertFalse(overBluetooth(sony, DsDevice.PID_DUALSHOCK4_V2, emptyList()))
        // A Kishi, a Steam Controller 2, and another maker's pad with a DualSense's product id.
        assertFalse(overBluetooth(0x1532, 0x071B, emptyList()))
        assertFalse(overBluetooth(0x28DE, 0x1302, emptyList()))
        assertFalse(overBluetooth(0x045E, dualSense, emptyList()))
    }

    @Test
    fun `the body plays touches, what the pad could not, and every cue under the mirror`() {
        fun body(touched: Boolean, onPad: Boolean, mirror: Boolean, touchFeedback: Boolean) =
            playsOnBody(touched, onPad, mirror, touchFeedback)
        assertFalse(body(touched = false, onPad = true, mirror = false, touchFeedback = true))
        assertTrue(body(touched = false, onPad = false, mirror = false, touchFeedback = true))
        assertTrue(body(touched = true, onPad = false, mirror = false, touchFeedback = true))
        // The system's switch silences the screen's clicks, never the mirror the player turned on.
        assertFalse(body(touched = false, onPad = false, mirror = false, touchFeedback = false))
        assertFalse(body(touched = true, onPad = false, mirror = true, touchFeedback = false))
        assertTrue(body(touched = false, onPad = true, mirror = true, touchFeedback = false))
    }
}
