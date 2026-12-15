package io.unom.punktfunk.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * [startLine] reads [NativeBridge.nativeStartStatus] as the JNI packs it
 * (`clients/android/native/src/session/start.rs`). Run: `./gradlew :kit:testDebugUnitTest`.
 */
class StartStageTest {
    @Test
    fun `a stage and its percent read as their line`() {
        assertEquals(say(R.string.dial_start_steam_updating_percent, 37), startLine(3 or (37 shl 8)))
        assertEquals(say(R.string.dial_start_steam_updating), startLine(3 or (255 shl 8)))
        assertEquals(say(R.string.dial_start_steam), startLine(2 or (255 shl 8)))
        assertEquals(say(R.string.dial_start_closing_steam), startLine(1 or (255 shl 8)))
        assertEquals(say(R.string.dial_start_steam_installing), startLine(4 or (255 shl 8)))
    }

    @Test
    fun `no stage, and a byte this build does not know, keep the screen's look`() {
        assertNull(startLine(0))
        assertNull(startLine(0 or (255 shl 8)))
        assertNull(startLine(9 or (255 shl 8)))
    }
}
