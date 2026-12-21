package io.unom.punktfunk.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DsBluetoothTest {
    /** Android 15 and 16.0 end the Bluetooth process on a write, so they must never see one. */
    @Test
    fun onlyReleasesThatPassAReportOnAreSupported() {
        val full = { major: Int, minor: Int -> major * 100_000 + minor }
        assertFalse(DsBluetooth.supported(30, 0))
        for (sdk in 31..34) assertTrue("$sdk", DsBluetooth.supported(sdk, 0))
        assertFalse(DsBluetooth.supported(35, 0))
        assertFalse(DsBluetooth.supported(36, full(36, 0)))
        assertTrue(DsBluetooth.supported(36, full(36, 1)))
        assertTrue(DsBluetooth.supported(37, full(37, 0)))
    }

    /** `EventHub::generateDescriptor` for a DualSense's gamepad and motion nodes. */
    @Test
    fun aPadIsFoundByItsDescriptor() {
        val address = "02:00:00:AB:CD:EF"
        val pad = "d913f352ef3655cad3777f68ed56c17c9fb4427d"
        val motion = "3a2e558c425c6762e811d8bd03403fb94f7c3915"
        assertTrue(DsBluetooth.isSamePad(pad, 0x054C, 0x0CE6, address))
        assertTrue(DsBluetooth.isSamePad(motion, 0x054C, 0x0CE6, address))
        assertFalse(DsBluetooth.isSamePad(pad, 0x054C, 0x0CE6, "02:00:00:AB:CD:EE"))
        assertFalse(DsBluetooth.isSamePad(pad, 0x054C, 0x0DF2, address))
    }

    @Test
    fun reportsGoOutAsLowercaseHex() {
        assertEquals("31000aff", DsBluetooth.hex(byteArrayOf(0x31, 0x00, 0x0A, 0xFF.toByte())))
    }
}
