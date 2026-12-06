package io.unom.punktfunk

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** [isEscAsBackKeyboard] and [keyCapturePrompt]: when the key service's launch prompt shows. */
class KeyCapturePromptTest {
    @Test
    fun aFullKeyboardWithBackAndNoEscNamesItsEscBack() {
        val kb = { alphabetic: Boolean, external: Boolean, esc: Boolean, back: Boolean ->
            isEscAsBackKeyboard(alphabetic, external, esc, back)
        }
        assertTrue("layout maps KEY_ESC to Back", kb(true, true, false, true))
        assertFalse("an ordinary keyboard", kb(true, true, true, false))
        assertFalse("Esc and a Back key of its own", kb(true, true, true, true))
        assertFalse("no key layout answers no to both", kb(true, true, false, false))
        assertFalse("a remote or the device's own buttons", kb(false, true, false, true))
        assertFalse("a built-in keyboard", kb(true, false, false, true))
    }

    private fun prompt(
        tv: Boolean = false,
        keyboard: Boolean = true,
        escAsBackKeyboard: Boolean = false,
        sdk: Int = 37,
        answered: Boolean = false,
        escAnswered: Boolean = false,
    ) = keyCapturePrompt(tv, keyboard, escAsBackKeyboard, sdk, answered, escAnswered)

    @Test
    fun thePlainPromptShowsOnceWithAKeyboard() {
        assertEquals(KeyCapturePrompt.PLAIN, prompt())
        assertEquals(KeyCapturePrompt.NONE, prompt(answered = true))
        assertEquals(KeyCapturePrompt.NONE, prompt(keyboard = false))
        assertEquals(KeyCapturePrompt.NONE, prompt(tv = true))
    }

    @Test
    fun anEscAsBackKeyboardOnAndroid17AsksOnceMore() {
        assertEquals(KeyCapturePrompt.ESC, prompt(escAsBackKeyboard = true))
        assertEquals(
            "answered before",
            KeyCapturePrompt.ESC,
            prompt(escAsBackKeyboard = true, answered = true),
        )
        assertEquals(
            "asked for this reason before",
            KeyCapturePrompt.NONE,
            prompt(escAsBackKeyboard = true, answered = true, escAnswered = true),
        )
        assertEquals(
            "Android 16 still hands the stream Back",
            KeyCapturePrompt.NONE,
            prompt(escAsBackKeyboard = true, sdk = 36, answered = true),
        )
        assertEquals(KeyCapturePrompt.PLAIN, prompt(escAsBackKeyboard = true, sdk = 36))
        assertEquals(KeyCapturePrompt.NONE, prompt(tv = true, escAsBackKeyboard = true))
    }
}
