package io.unom.punktfunk

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.SessionEndClass
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * A host error or a lost link is worded as the desktop console words it (`pf-client-core`'s
 * `on_closed`). A clean end says nothing, here by this front-end's choice.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class SessionEndToastTest {
    private val context = ApplicationProvider.getApplicationContext<Context>()

    // Only a typed close reads the session, so no handle is needed here.
    private fun line(end: SessionEndClass) = endedLine(context, 0, end)

    @Test
    fun anAbnormalEndIsWordedFromTheMessages() {
        assertEquals(context.getString(R.string.ended_host_error), line(SessionEndClass.HOST_ERROR))
        assertEquals(context.getString(R.string.ended_lost), line(SessionEndClass.LOST))
    }

    @Test
    fun aCleanEndSaysNothing() {
        for (end in listOf(SessionEndClass.UNKNOWN, SessionEndClass.LOCAL, SessionEndClass.GAME_EXITED, SessionEndClass.HOST_ENDED)) {
            assertNull(end.name, line(end))
        }
    }
}
