package io.unom.punktfunk

import android.content.Intent
import android.os.BatteryManager
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** What the statistics hear of this device's battery. `sdk = [36]`: see [OsdScaleTest]. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class DeviceChargeTest {
    private fun broadcast(level: Int, scale: Int, plugged: Int = 0, present: Boolean = true) =
        Intent(Intent.ACTION_BATTERY_CHANGED)
            .putExtra(BatteryManager.EXTRA_LEVEL, level)
            .putExtra(BatteryManager.EXTRA_SCALE, scale)
            .putExtra(BatteryManager.EXTRA_PLUGGED, plugged)
            .putExtra(BatteryManager.EXTRA_PRESENT, present)

    @Test
    fun theChargeIsAShareOfTheScale() {
        assertEquals(DeviceCharge(18, onPower = false), deviceCharge(broadcast(18, 100)))
        assertEquals(DeviceCharge(50, onPower = false), deviceCharge(broadcast(100, 200)))
    }

    /** A full device on its charger no longer charges, and is not on its battery either. */
    @Test
    fun aPluggedDeviceIsOnPower() {
        val full = broadcast(100, 100, BatteryManager.BATTERY_PLUGGED_USB)
            .putExtra(BatteryManager.EXTRA_STATUS, BatteryManager.BATTERY_STATUS_NOT_CHARGING)
        assertEquals(DeviceCharge(100, onPower = true), deviceCharge(full))
    }

    @Test
    fun aTvBoxHasNoBattery() {
        assertNull(deviceCharge(null))
        assertNull(deviceCharge(Intent(Intent.ACTION_BATTERY_CHANGED)))
        assertNull(deviceCharge(broadcast(0, 100, BatteryManager.BATTERY_PLUGGED_AC, present = false)))
    }
}
