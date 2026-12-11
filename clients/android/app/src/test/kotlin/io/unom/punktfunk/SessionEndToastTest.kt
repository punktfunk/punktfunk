package io.unom.punktfunk

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.SessionEndReason
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The console's end toast says what the desktop console says (`pf-client-core`'s `on_closed`). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class SessionEndToastTest {
    private val context = ApplicationProvider.getApplicationContext<Context>()

    @Test
    fun anAbnormalEndIsWordedFromTheMessages() {
        assertEquals(
            context.getString(R.string.ended_host_error),
            abnormalEndMessage(context, SessionEndReason.HOST_ERROR),
        )
        assertEquals(context.getString(R.string.ended_lost), abnormalEndMessage(context, SessionEndReason.LOST))
        assertNull(abnormalEndMessage(context, SessionEndReason.LOCAL))
    }
}
