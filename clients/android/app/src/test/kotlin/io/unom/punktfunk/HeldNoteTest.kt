package io.unom.punktfunk

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The held note's tag inks its number as the console kit does: on the colour's plain luma. */
class HeldNoteTest {
    @Test
    fun `a tag's number is black on a light square and white on a dark one`() {
        // Player 8's purple: linear luminance would pick white, the kit's rule picks black.
        assertTrue(tagInkIsBlack(0xFFA880FF.toInt()))
        assertTrue(tagInkIsBlack(0xFFF5D64D.toInt()))
        assertFalse(tagInkIsBlack(0xFF203060.toInt()))
    }
}
