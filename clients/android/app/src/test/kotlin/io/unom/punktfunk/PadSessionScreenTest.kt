package io.unom.punktfunk

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.requestFocus
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.say
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** A pad session's ways out and its Sound switch, on a phone held sideways in a clip-on controller. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w800dp-h360dp-xxhdpi")
class PadSessionScreenTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private var left = 0
    private var padsOwnBack = false
    private val said = mutableListOf<String>()
    private var hostHears = true
    private val sound = HostSound(
        ask = { wanted -> hostHears.also { if (it) said += "ask $wanted" } },
        play = { said += "play" },
        silence = { said += "silence" },
    )

    private fun show(sound: HostSound? = null) = compose.setContent {
        PadSessionContent(
            headline = say(R.string.controller_connected, "Desk"),
            status = say(R.string.ring_no_controller),
            noMotion = false,
            sound = sound,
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

    /** Without [HostSound], toward an older host, the screen says nothing about sound. */
    @Test
    fun only_a_host_that_sends_its_sound_gets_the_switch() {
        show()
        compose.onNodeWithText("Sound").assertDoesNotExist()
        compose.onNodeWithText("Also plays the host's sound on this device.").assertDoesNotExist()
        compose.onNodeWithText("Disconnect").assertIsDisplayed()
    }

    /** Off at first. The host is asked before the player starts, and told to stop after it stopped. */
    @Test
    fun the_switch_starts_and_stops_the_sound() {
        show(sound)
        val switch = compose.onNodeWithText("Sound").assertIsDisplayed().assertIsOff()
        compose.onNodeWithText("Disconnect").assertIsDisplayed()
        assertEquals(emptyList<String>(), said)
        switch.performClick().assertIsOn()
        assertEquals(listOf("ask true", "play"), said)
        switch.performClick().assertIsOff()
        assertEquals(listOf("ask true", "play", "silence", "ask false"), said)
        assertEquals(0, left)
    }

    /** Every end of the session turns it off, one after the other: only the first finds it on. */
    @Test
    fun an_end_stops_the_sound_once() {
        sound.set(false)
        assertEquals(emptyList<String>(), said)
        sound.set(true)
        repeat(2) { sound.set(false) }
        assertEquals(listOf("ask true", "play", "silence", "ask false"), said)
    }

    @Test
    fun a_host_that_cannot_be_asked_leaves_it_off() {
        hostHears = false
        show(sound)
        compose.onNodeWithText("Sound").performClick().assertIsOff()
        assertEquals(emptyList<String>(), said)
    }

    /** No key flips the switch, a controller's or another: it never takes the focus. */
    @Test
    fun the_switch_takes_no_focus() {
        show(sound)
        compose.onNodeWithText("Sound").requestFocus().assertIsNotFocused()
        compose.onNodeWithText("Disconnect").requestFocus().assertIsFocused()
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
