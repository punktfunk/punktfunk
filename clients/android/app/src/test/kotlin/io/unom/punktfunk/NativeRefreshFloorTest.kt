package io.unom.punktfunk

import android.content.Context
import android.hardware.display.DisplayManager
import android.view.Display
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowDisplayManager
import org.robolectric.util.ReflectionHelpers
import org.robolectric.util.ReflectionHelpers.ClassParameter

/**
 * A Native refresh under 30 Hz asks for 30, as `pf-client-core`'s `stream_mode` does. SDK 32:
 * from SDK 35 Robolectric's `setSupportedModes` fills a list that `Display.getMode` never reads.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [32])
class NativeRefreshFloorTest {
    private val context = ApplicationProvider.getApplicationContext<Context>()

    /** The default display's active mode, at [hz]. */
    private fun panelAt(hz: Float) {
        val now = context.getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY).mode
        val int = Int::class.javaPrimitiveType
        val mode = ReflectionHelpers.callStaticMethod<Display.Mode>(
            ShadowDisplayManager::class.java, "displayModeOf",
            ClassParameter(int, now.modeId), ClassParameter(int, now.physicalWidth),
            ClassParameter(int, now.physicalHeight), ClassParameter(Float::class.javaPrimitiveType, hz),
        )
        ShadowDisplayManager.setSupportedModes(Display.DEFAULT_DISPLAY, mode)
    }

    @Test
    fun aSlowPanelAsksForThirty() {
        panelAt(24f)
        assertEquals("the panel reads 24 Hz", 24, nativeDisplayMode(context, spanned = false).third)
        assertEquals(30, Settings().effectiveMode(context, spanned = false).third)
    }

    @Test
    fun aPickedRateAndAFastPanelStand() {
        panelAt(24f)
        assertEquals(24, Settings(hz = 24).effectiveMode(context, spanned = false).third)
        panelAt(120f)
        assertEquals(120, Settings().effectiveMode(context, spanned = false).third)
    }
}
