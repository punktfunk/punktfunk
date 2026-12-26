package io.unom.punktfunk

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.say
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The ways out of a pad session, on a phone held sideways in a clip-on controller. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w800dp-h360dp-xxhdpi")
class PadSessionScreenTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private var left = 0
    private var padsOwnBack = false

    private fun show() = compose.setContent {
        PadSessionContent(
            headline = say(R.string.controller_connected, "Desk"),
            status = say(R.string.ring_no_controller),
            noMotion = false,
            skipsBack = { padsOwnBack },
            onLeave = { left++ },
        )
    }

    private fun back() {
        compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
    }

    private fun asks(count: Int) = compose.onAllNodesWithText("Go back once more to disconnect.").assertCountEquals(count)

    @Test
    fun it_names_the_host_and_disconnects() {
        show()
        compose.onNodeWithText("This device is a controller for Desk.").assertIsDisplayed()
        compose.onNodeWithText("Disconnect").assertIsDisplayed().performClick()
        assertEquals(1, left)
    }

    @Test
    fun a_stray_back_only_says_how_to_leave() {
        show()
        back()
        assertEquals(0, left)
        asks(1)
        // The offer runs out: the next Back is a first one again.
        compose.mainClock.advanceTimeBy(BACK_AGAIN_MS + 100)
        compose.waitForIdle()
        asks(0)
        back()
        assertEquals(0, left)
        // The Back that a controller's own key raised counts for nothing.
        padsOwnBack = true
        back()
        assertEquals(0, left)
        padsOwnBack = false
        back()
        assertEquals(1, left)
    }
}
