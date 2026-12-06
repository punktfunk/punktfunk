package io.unom.punktfunk

import android.view.KeyEvent
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Which Back keys reach the host, as X1 or as Esc, instead of opening the ring. */
class MouseSideKeyTest {
    private fun claim(
        tv: Boolean = false,
        external: Boolean = true,
        pad: Boolean = false,
        fallback: Boolean = false,
        mouse: Boolean = true,
        dpad: Boolean = false,
        mousePresent: Boolean = false,
        gestureIsKey: Boolean = false,
    ) = isMouseSideKey(tv, external, pad, fallback, mouse, dpad, mousePresent, gestureIsKey)

    @Test
    fun offTvEveryExternalBackIsTheHosts() {
        assertTrue("plain mouse", claim())
        assertTrue("keyboard-and-mouse combo", claim(dpad = true))
        assertTrue("consumer-page node without a mouse source", claim(mouse = false))
    }

    @Test
    fun theRingKeepsTheGestureAndThePad() {
        assertFalse("nav bar or gesture Back", claim(external = false))
        assertFalse("a pad's Select-as-Back", claim(pad = true))
        assertFalse("the framework's fallback duplicate", claim(fallback = true))
    }

    /** A side button the system maps to Back arrives as a Back from one of its own devices. */
    @Test
    fun anInternalBackIsTheMousesWhileOneIsAttached() {
        val virtual = { present: Boolean, tv: Boolean ->
            claim(tv = tv, external = false, mouse = false, dpad = true, mousePresent = present)
        }
        assertTrue("mouse attached", virtual(true, false))
        assertFalse("no mouse: the nav bar's Back", virtual(false, false))
        assertFalse("a TV keeps its Back", virtual(true, true))
        // Before Android 16 the gesture is this same key, and it opens the ring.
        assertFalse(
            "gesture as a key",
            claim(external = false, mouse = false, dpad = true, mousePresent = true, gestureIsKey = true),
        )
    }

    @Test
    fun onTvARemoteKeepsItsBack() {
        assertTrue("mouse", claim(tv = true))
        assertFalse("air-mouse remote", claim(tv = true, dpad = true))
        assertFalse("D-pad remote", claim(tv = true, mouse = false, dpad = true))
    }

    /** [isEscAsBack]: a Back that keeps the Esc key's scancode is the keyboard's Esc. */
    @Test
    fun aBackWithTheEscScancodeIsEsc() {
        val back = KeyEvent.KEYCODE_BACK
        assertTrue("layout maps KEY_ESC to Back", isEscAsBack(back, 1, false, false, false))
        assertFalse("mouse or nav bar Back", isEscAsBack(back, 0, false, false, false))
        assertFalse("consumer-page Back", isEscAsBack(back, 158, false, false, false))
        assertFalse("the framework's fallback duplicate", isEscAsBack(back, 1, true, false, false))
        assertFalse("a pad", isEscAsBack(back, 1, false, true, false))
        assertFalse("a TV remote keeps its Back", isEscAsBack(back, 1, false, false, true))
        assertFalse("already Esc", isEscAsBack(KeyEvent.KEYCODE_ESCAPE, 1, false, false, false))
    }

    /** [TakenBack]: the ring skips the one system Back a press the stream took raises, then no more. */
    @Test
    fun aTakenBackSkipsTheRingOnceForItsPress() {
        val b = TakenBack()
        assertFalse("nothing taken", b.skips(now = 10_000))
        b.key(down = true, repeat = 0, taken = true)
        b.key(down = true, repeat = 1, taken = false)
        assertTrue("its Back, after a long hold", b.skips(now = 60_000))
        assertFalse("one Back per press, its UP seen or not", b.skips(now = 60_000))
        b.key(down = true, repeat = 0, taken = true)
        b.key(down = false, repeat = 0, taken = true)
        assertFalse("after its UP", b.skips(now = 60_000))
        b.key(down = true, repeat = 0, taken = true)
        b.key(down = true, repeat = 0, taken = false)
        assertFalse("a Back key the stream left", b.skips(now = 60_000))
        b.key(down = true, repeat = 0, taken = true)
        b.clear()
        assertFalse("focus lost", b.skips(now = 60_000))
    }

    @Test
    fun theStreamOwnsTheRestOfAPressItTook() {
        val b = TakenBack()
        assertTrue("its first DOWN", b.key(down = true, repeat = 0, taken = true))
        assertTrue("a repeat after the ring closed", b.key(down = true, repeat = 1, taken = false))
        assertTrue("its UP after the ring closed", b.key(down = false, repeat = 0, taken = false))
        assertFalse("a press the stream left", b.key(down = true, repeat = 0, taken = false))
        assertFalse("that press's UP", b.key(down = false, repeat = 0, taken = false))
    }

    @Test
    fun aMouseBackEdgeSkipsTheRingBriefly() {
        val b = TakenBack()
        b.edge(now = 10_000)
        assertTrue("its echo", b.skips(now = 10_299))
        assertFalse("a later Back", b.skips(now = 10_300))
    }
}
