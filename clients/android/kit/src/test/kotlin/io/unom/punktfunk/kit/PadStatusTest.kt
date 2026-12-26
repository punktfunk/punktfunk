package io.unom.punktfunk.kit

import io.unom.punktfunk.kit.DsDevice.Model
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The status a wired Sony pad's report carries ([PadStatus]) and when it goes out ([PadStatusGate]). */
class PadStatusTest {
    /** A 64-byte input report at rest with bytes set by index. */
    private fun report(vararg set: Pair<Int, Int>): ByteArray = ByteArray(64).also {
        it[0] = 0x01
        for ((at, value) in set) it[at] = value.toByte()
    }

    private fun ds5(power: Int, plugs: Int, muted: Boolean = false) =
        PadStatus.fromUsbReport(Model.DUALSENSE, report(53 to power, 54 to plugs), 64, muted)

    private fun ds4(power: Int, muted: Boolean = false) =
        PadStatus.fromUsbReport(Model.DUALSHOCK4, report(30 to power), 64, muted)

    /** The flag values the wire has, which the native test pins too. */
    @Test
    fun theFlagsAreTheWiresBits() {
        assertEquals(
            listOf(0x01, 0x02, 0x04, 0x08, 0x10),
            listOf(
                PadStatus.HEADPHONES, PadStatus.HEADSET_MIC, PadStatus.MIC_MUTED,
                PadStatus.CHARGING, PadStatus.WIRED,
            ),
        )
    }

    @Test
    fun aDualSenseReportCarriesItsBatteryAndPlugs() {
        // The bytes of a real pad charging on a phone: level 6, USB data without USB power.
        assertEquals(PadStatus(65, 0x18), ds5(0x16, 0x08))
        assertEquals("full", PadStatus(100, 0x10), ds5(0x2A, 0x18))
        assertEquals("discharging, headphones", PadStatus(5, 0x11), ds5(0x00, 0x09))
        assertEquals("a headset with its microphone", PadStatus(100, 0x1B), ds5(0x1A, 0x0B))
        // The mute is the caller's, whatever the pad's own bit 2 says.
        assertEquals(PadStatus(65, 0x18), ds5(0x16, 0x0C))
        assertEquals(PadStatus(65, 0x1C), ds5(0x16, 0x08, muted = true))
        val edge = report(53 to 0x16, 54 to 0x08)
        assertEquals(PadStatus(65, 0x18), PadStatus.fromUsbReport(Model.DUALSENSE_EDGE, edge, 64, false))
    }

    @Test
    fun aDualShock4ReportCarriesItsBattery() {
        assertEquals("charging", PadStatus(65, 0x18), ds4(0x16))
        assertEquals("charging at the top", PadStatus(100, 0x18), ds4(0x1A))
        assertEquals("full", PadStatus(100, 0x10), ds4(0x1B))
        assertEquals("the cable gives no power", PadStatus(45, 0x10), ds4(0x04))
        assertEquals(PadStatus(65, 0x1C), ds4(0x16, muted = true))
    }

    @Test
    fun aReportWithNoLevelHasNoStatus() {
        assertNull("too hot to charge", ds5(0xA6, 0x08))
        assertNull("a charge error", ds5(0xF0, 0x08))
        assertNull("no such level", ds5(0x1C, 0x08))
        assertNull("a charge error", ds4(0x1F))
        assertNull("full without a cable", ds4(0x0B))
        val r = report(53 to 0x16, 54 to 0x08)
        assertNull("cut before the plug byte", PadStatus.fromUsbReport(Model.DUALSENSE, r, 54, false))
        r[0] = 0x31
        assertNull("another report", PadStatus.fromUsbReport(Model.DUALSENSE, r, 64, false))
    }

    @Test
    fun aStatusGoesOutOnChangeThenOnceMoreThenEveryFifteenSeconds() {
        val gate = PadStatusGate()
        val (low, high) = PadStatus(65, 0x18) to PadStatus(75, 0x18)
        assertTrue("the first", gate.due(low, 1_000))
        assertFalse(gate.due(low, 1_004))
        assertTrue("a change", gate.due(high, 1_008))
        assertFalse(gate.due(high, 2_007))
        assertTrue("once more, 1 s after the change", gate.due(high, 2_008))
        assertFalse(gate.due(high, 17_007))
        assertTrue("15 s after the last send", gate.due(high, 17_008))
        assertFalse(gate.due(high, 17_012))
        assertTrue("back again", gate.due(low, 17_016))
        assertTrue("and once more", gate.due(low, 18_016))
    }
}
