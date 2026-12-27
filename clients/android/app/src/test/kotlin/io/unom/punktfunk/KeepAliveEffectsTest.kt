package io.unom.punktfunk

import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.BroadcastFrameClock
import androidx.compose.runtime.Recomposer
import androidx.compose.runtime.snapshots.Snapshot
import io.unom.punktfunk.models.ActiveSession
import java.time.Duration
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * Leaving the app mid-stream with the screen off: no frame is drawn, so nothing recomposes and a
 * step that waits for a recomposition never runs. A Compose test rule recomposes regardless, and
 * Compose's own dispatcher stands still once an earlier test's looper was reset under it. So the
 * content runs on a recomposer of this test, whose frames [pass] draws.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class KeepAliveEffectsTest {
    private val heard = mutableListOf<String>()
    private val activity = Robolectric.buildActivity(ComponentActivity::class.java)
    private val frames = BroadcastFrameClock()
    private val scope = CoroutineScope(Dispatchers.Main + frames + Job())
    private val recomposer = Recomposer(scope.coroutineContext)

    /** Whether the screen is on. */
    private var draws = true

    /** Whether the system's file picker covers the stream. */
    private var picking = false

    private fun stream(keepAliveSpan: Long?) {
        scope.launch { recomposer.runRecomposeAndApplyChanges() }
        activity.setup().get().setContent(recomposer) {
            KeepAliveEffects(
                ActiveSession(handle = 7L, settings = Settings(), clipboardSync = false),
                host = null, keepAliveSpan, modeLine = "",
                picking = { picking },
                endAway = { heard += if (it) "quit" else "end" },
                onAway = { heard += if (it) "away" else "back" },
                onLeft = { heard += "left" },
            )
        }
        pass(100)
    }

    private fun leave() {
        draws = false
        activity.pause().stop()
    }

    private fun comeBack() {
        draws = true
        activity.restart().resume()
    }

    private fun pass(ms: Long) = repeat((ms / 20).toInt()) { n ->
        Snapshot.sendApplyNotifications()
        if (draws) frames.sendFrame(n * 20_000_000L)
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(20))
    }

    @After
    fun stop() {
        activity.close()
        scope.cancel()
    }

    @Test
    fun without_the_keep_alive_a_stop_ends_the_session_at_once() {
        stream(keepAliveSpan = null)
        leave()
        assertEquals(listOf("away", "left", "end"), heard)
        comeBack()
        pass(100)
        assertEquals(listOf("away", "left", "end"), heard)
    }

    @Test
    fun a_stop_under_the_file_picker_ends_nothing() {
        picking = true
        stream(keepAliveSpan = null)
        leave()
        pass(600)
        assertEquals(listOf("away"), heard)
        comeBack()
        pass(100)
        assertEquals(listOf("away", "back"), heard)
    }

    @Test
    fun a_held_session_ends_when_its_time_is_up() {
        stream(keepAliveSpan = 300)
        leave()
        pass(200)
        assertEquals(listOf("away"), heard)
        pass(200)
        assertEquals(listOf("away", "left", "end"), heard)
    }

    @Test
    fun coming_back_or_ending_it_from_the_notification_stops_the_countdown() {
        stream(keepAliveSpan = 300)
        leave()
        pass(200)
        comeBack()
        pass(600)
        assertEquals(listOf("away", "back"), heard)

        leave()
        pass(200)
        StreamKeepAliveService.onEnd!!.invoke()
        pass(600)
        assertEquals(listOf("away", "back", "away", "quit"), heard)
    }
}
