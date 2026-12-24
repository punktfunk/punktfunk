package io.unom.punktfunk.kit

import android.view.InputDevice
import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * Pure JVM test of [Gamepad.padButtonBit] — the streaming branch's gamepad keycode resolution
 * (`KeyEvent`'s keycode/flag constants are compile-time-inlined ints, so no Android runtime is
 * involved). Run: `./gradlew :kit:testDebugUnitTest`.
 *
 * A pad that delivers Select as the plain `KEYCODE_BACK` a remote uses has no `BUTTON_SELECT`
 * scancode behind it. Left unmapped, that press reaches the activity back stack, the
 * deliberate-quit exit, and [Gamepad.BTN_BACK] — with every shortcut built on Select — is
 * unreachable on those pads. So a gamepad's `KEYCODE_BACK` is the Select bit.
 */
class PadButtonBitTest {

    /** Select on an Android-TV pad arrives as BACK and must be the Select bit. */
    @Test
    fun `a pad's BACK is its Select button`() {
        assertEquals(Gamepad.BTN_BACK, Gamepad.padButtonBit(KeyEvent.KEYCODE_BACK, 0))
        // Same bit either spelling reaches us by — a pad that DOES carry BUTTON_SELECT is unchanged.
        assertEquals(
            Gamepad.padButtonBit(KeyEvent.KEYCODE_BUTTON_SELECT, 0),
            Gamepad.padButtonBit(KeyEvent.KEYCODE_BACK, 0),
        )
    }

    /**
     * With Select mapped, every default pad shortcut is reachable on a pad that has only a BACK
     * keycode — which is the whole point of the mapping, not a side effect of it. The engine is
     * [Shortcuts.Engine]'s; what is pinned here is that the bits a SHIELD can produce cover each
     * default chord.
     */
    @Test
    fun `the Select chords are reachable from a BACK-only pad`() {
        val select = Gamepad.padButtonBit(KeyEvent.KEYCODE_BACK, 0)
        val start = Gamepad.padButtonBit(KeyEvent.KEYCODE_BUTTON_START, 0)
        val l1 = Gamepad.padButtonBit(KeyEvent.KEYCODE_BUTTON_L1, 0)
        val r1 = Gamepad.padButtonBit(KeyEvent.KEYCODE_BUTTON_R1, 0)
        val a = Gamepad.padButtonBit(KeyEvent.KEYCODE_BUTTON_A, 0)
        val x = Gamepad.padButtonBit(KeyEvent.KEYCODE_BUTTON_X, 0)
        val y = Gamepad.padButtonBit(KeyEvent.KEYCODE_BUTTON_Y, 0)
        val pad = Shortcuts.defaults(Shortcuts.Client.ANDROID, gameMode = false, legacyGuideGesture = "on")
            .bindings.mapNotNull { (it.trigger as? Shortcuts.Trigger.Pad)?.ids() }
        val reachable = listOf(listOf(select, a), listOf(select, x), listOf(select, y), listOf(select), listOf(l1, r1, start, select))
        assertEquals(reachable.map { it.sorted() }.toSet(), pad.toSet())
    }

    /**
     * The synthetic BACK the framework raises after an unconsumed `BUTTON_*` press is not a button
     * anyone touched — forwarding it would put a phantom Select on the wire, and one of those
     * landing while Start + L1 + R1 were held would complete the exit chord out of nowhere.
     */
    @Test
    fun `a fallback BACK is not a button press`() {
        assertEquals(0, Gamepad.padButtonBit(KeyEvent.KEYCODE_BACK, KeyEvent.FLAG_FALLBACK))
        // Only BACK is filtered on the flag; a real button keeps its bit whatever rides alongside.
        assertEquals(
            Gamepad.BTN_A,
            Gamepad.padButtonBit(KeyEvent.KEYCODE_BUTTON_A, KeyEvent.FLAG_FALLBACK),
        )
    }

    /** A handheld's back buttons arrive as C and Z; a pad numbering straight through never does. */
    @Test
    fun `C and Z are the upper back grips`() {
        assertEquals(Gamepad.BTN_PADDLE2, Gamepad.padButtonBit(KeyEvent.KEYCODE_BUTTON_C, 0))
        assertEquals(Gamepad.BTN_PADDLE1, Gamepad.padButtonBit(KeyEvent.KEYCODE_BUTTON_Z, 0))
        val x = Gamepad.PadButtons.GENERIC_XBOX.correct(0x132, KeyEvent.KEYCODE_BUTTON_C)
        val rb = Gamepad.PadButtons.GENERIC_XBOX.correct(0x135, KeyEvent.KEYCODE_BUTTON_Z)
        assertEquals(Gamepad.BTN_X, Gamepad.padButtonBit(x, 0))
        assertEquals(Gamepad.BTN_RB, Gamepad.padButtonBit(rb, 0))
    }

    /** Everything else is [Gamepad.buttonBit] verbatim — BACK is the only row this adds. */
    @Test
    fun `every other keycode is unchanged`() {
        for (code in 0..0x400) {
            if (code == KeyEvent.KEYCODE_BACK) continue
            assertEquals(Gamepad.buttonBit(code), Gamepad.padButtonBit(code, 0))
        }
        // And BACK is genuinely a new row, not one buttonBit already had.
        assertEquals(0, Gamepad.buttonBit(KeyEvent.KEYCODE_BACK))
    }

    /** A Sony pad with no kernel driver clicks its touchpad as `BUTTON_1`; a flight stick's trigger
     *  is that key too, and stays its own. */
    @Test
    fun `a sony pad's BUTTON_1 is its touchpad`() {
        val key = Gamepad.sonyTouchpadKey(0x054C, 0x13d, KeyEvent.KEYCODE_BUTTON_1)
        assertEquals(Gamepad.BTN_TOUCHPAD, Gamepad.buttonBit(key!!))
        assertEquals(null, Gamepad.sonyTouchpadKey(0x046D, 0x13d, KeyEvent.KEYCODE_BUTTON_1))
        assertEquals(null, Gamepad.sonyTouchpadKey(0x054C, 0x13d, KeyEvent.KEYCODE_BUTTON_THUMBL))
    }

    /** Before the grab an older Android calls a Sony pad's touchpad a mouse. */
    @Test
    fun `a sony pad that is also a mouse has a touchpad`() {
        val pad = InputDevice.SOURCE_GAMEPAD or InputDevice.SOURCE_JOYSTICK
        assertEquals(true, Gamepad.hasTouchpad(pad or InputDevice.SOURCE_MOUSE, 0x054C))
        assertEquals(true, Gamepad.hasTouchpad(pad or InputDevice.SOURCE_TOUCHPAD, 0x28DE))
        assertEquals(false, Gamepad.hasTouchpad(pad or InputDevice.SOURCE_MOUSE, 0x2DC8))
        assertEquals(false, Gamepad.hasTouchpad(pad, 0x054C))
        assertEquals(false, Gamepad.hasTouchpad(InputDevice.SOURCE_MOUSE, 0x054C))
    }
}
