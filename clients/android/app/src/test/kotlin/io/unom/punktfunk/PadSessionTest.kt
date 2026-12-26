package io.unom.punktfunk

import android.view.InputDevice
import android.view.KeyEvent
import io.unom.punktfunk.console.padSessionSpec
import io.unom.punktfunk.kit.ConnectRequest
import io.unom.punktfunk.kit.Gamepad
import io.unom.punktfunk.kit.ProfilePick
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.SessionAccess
import io.unom.punktfunk.kit.Shortcuts
import io.unom.punktfunk.kit.SlotId
import io.unom.punktfunk.kit.say
import io.unom.punktfunk.kit.security.ClientIdentity
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.kit.security.SavedInvite
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** What a pad session asks the host for, and what of a stream's it keeps. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36]) // Robolectric has no SDK 37 image yet; the app targets 37
class PadSessionTest {
    private fun spec(settings: Settings) =
        DialSpec(settings, ClientIdentity("cert", "key"), "10.0.0.2", 9777, "ab".repeat(32), launch = "steam:1", dialer = "touch/host-grid")

    private fun request(spec: DialSpec): ConnectRequest =
        dialRequest(spec, Gamepad.PREF_DUALSENSE, "Phone", "1.0.0", unlocks = false)

    @Test
    fun a_pad_session_asks_for_the_pads_and_nothing_else() {
        val stream = spec(Settings(gamepadForwarding = false, hdrEnabled = true, bitrateKbps = 40_000, audioChannels = 8))
        assertFalse(stream.padOnly)
        val pads = stream.asPadSession()
        assertTrue(pads.padOnly)
        assertTrue(pads.settings.gamepadForwarding)
        val said = request(pads)
        assertEquals(4, said.deliveryFlags)
        assertEquals(Gamepad.PREF_DUALSENSE, said.gamepadPref)
        assertEquals("ab".repeat(32), said.pinHex)
        assertEquals("android 1.0.0 touch/host-grid", said.dialer)
        // No game and no picture, whatever the player streams with. Sound is asked for later.
        assertEquals(null, said.launch)
        assertEquals(0, said.bitrateKbps)
        assertEquals(0, said.videoCodecs)
        assertFalse(said.hdrEnabled || said.tenBitSdr || said.keepHostAudio || said.clientCursor)
        assertEquals(2, said.audioChannels)
    }

    @Test
    fun a_controllers_own_sound_and_haptics_follow_the_settings() {
        assertTrue(request(spec(Settings(padHaptics = true, padSpeaker = false)).asPadSession()).padAudioOk)
        assertFalse(request(spec(Settings(padHaptics = false, padSpeaker = false)).asPadSession()).padAudioOk)
    }

    @Test
    fun only_a_paired_host_that_answers_offers_it() {
        val desk = KnownHost("10.0.0.2", 9777, "Desk", "ab".repeat(32), paired = true)
        fun offers(kh: KnownHost, pinned: Boolean = false, online: Boolean = true) =
            CardAct.CONTROLLER in cardActs(kh, pinned, online, resumes = false, switches = false)
        assertTrue(offers(desk))
        assertFalse(offers(desk, online = false))
        assertFalse(offers(desk, pinned = true))
        assertFalse(offers(desk.copy(paired = false)))
        assertFalse(offers(desk.copy(invite = SavedInvite("https://example.invalid", "0b".repeat(32)))))
    }

    @Test
    fun the_console_dials_a_pad_session_as_the_remembered_profile() {
        val kid = ProfilePick("kid", "Kid", remember = true)
        val desk = KnownHost("10.0.0.2", 9777, "Desk", "ab".repeat(32), paired = true, asProfile = kid)
        fun dial(kh: KnownHost) =
            padSessionSpec(kh, ClientIdentity("cert", "key"), Settings(gamepadForwarding = false), preset = null)
        val spec = dial(desk)
        assertTrue(spec.padOnly)
        assertTrue(spec.settings.gamepadForwarding)
        assertEquals(null, spec.launch)
        assertEquals("ab".repeat(32), spec.pinHex)
        assertEquals("console/controller", spec.dialer)
        assertEquals("kid", spec.profile)
        assertEquals("a pick for one connect only", null, dial(desk.copy(asProfile = kid.copy(remember = false))).profile)
    }

    private fun shortcuts(vararg bindings: Shortcuts.Binding) =
        Settings(shortcuts = Shortcuts(bindings.toList()).toJson()).padSessionShortcuts()

    private fun pad(action: Shortcuts.Action, vararg buttons: Int, hold: Boolean = false) =
        Shortcuts.Binding(Shortcuts.Trigger.Pad(buttons.toList(), hold), action)

    @Test
    fun a_controller_keeps_the_shortcuts_that_need_no_picture() {
        val end = Shortcuts.Action.Slot(SlotId.EndStream)
        val kept = Settings().padSessionShortcuts()
        assertEquals(listOf(end), kept.map { it.action })
        assertTrue(kept.leaving()!!.hold)
        val own = pad(end, Gamepad.BTN_START, Gamepad.BTN_BACK)
        val guide = pad(Shortcuts.Action.Slot(SlotId.Guide), Gamepad.BTN_BACK, hold = true)
        val stats = pad(Shortcuts.Action.Slot(SlotId.Stats), Gamepad.BTN_BACK, Gamepad.BTN_X)
        assertEquals(listOf(own, guide), shortcuts(own, guide, stats))
        // A player whose own shortcuts leave from no controller gets the default way out.
        assertEquals(kept, shortcuts(guide, stats))
        assertEquals(kept, shortcuts())
    }

    @Test
    fun the_status_says_why_nothing_arrives_before_how_to_leave() {
        fun status(allowed: Boolean = true, connected: Boolean = true, arming: Boolean = false, hold: Boolean = true) =
            padSessionStatus(allowed, connected, arming, Shortcuts.Trigger.Pad(listOf(Gamepad.BTN_START, Gamepad.BTN_BACK), hold))
        val keys = "Start + Select"
        assertEquals(say(R.string.close_pad_not_allowed), status(allowed = false, connected = false, arming = true))
        assertEquals(say(R.string.ring_no_controller), status(connected = false))
        assertEquals(say(R.string.notice_exit_arming), status(arming = true))
        assertEquals(say(R.string.notice_exit_hold, keys), status())
        assertEquals(say(R.string.notice_exit_keys, keys), status(hold = false))
        assertEquals(null, padSessionStatus(allowed = true, connected = true, arming = false, leave = null))
    }

    /** A controller presses nothing on the pad session's screen; a remote or a keyboard does. */
    @Test
    fun only_a_controllers_keys_are_kept_from_the_screen() {
        val activity = Robolectric.buildActivity(MainActivity::class.java).get()
        fun taken(keyCode: Int, source: Int) =
            activity.streamKey(KeyEvent(0, 0, KeyEvent.ACTION_DOWN, keyCode, 0, 0, 0, 0, 0, source))
        activity.streamAccess = SessionAccess.GAMEPAD
        activity.padSession = true
        activity.streamHandle = 1L
        assertTrue(taken(KeyEvent.KEYCODE_BUTTON_A, InputDevice.SOURCE_GAMEPAD))
        assertFalse(taken(KeyEvent.KEYCODE_DPAD_CENTER, InputDevice.SOURCE_DPAD))
        assertFalse(taken(KeyEvent.KEYCODE_BACK, InputDevice.SOURCE_KEYBOARD))
        // A stream without the keyboard grant keeps the same key from the app's navigation.
        activity.padSession = false
        assertTrue(taken(KeyEvent.KEYCODE_DPAD_CENTER, InputDevice.SOURCE_DPAD))
    }
}
