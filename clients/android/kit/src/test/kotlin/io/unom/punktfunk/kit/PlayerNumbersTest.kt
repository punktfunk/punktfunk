package io.unom.punktfunk.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The board the Rust table answers, as [PlayerNumbers.Board] reads it, and the arrival word the
 * router sends for a number. The table's own rules are tested in `pf_client_core::players`.
 */
class PlayerNumbersTest {
    /** Two playing, one held: the shape `players::table::Board` serializes. */
    private val twoAndAHold = """
        {"controllers": [
          {"pad": 7, "id": "7", "name": "DualSense", "number": 1, "placed": true, "held": null,
           "acting": true, "awaits": false, "colour": [107, 166, 255]},
          {"pad": null, "id": "held:2", "name": "Xbox", "number": 2, "placed": false, "held": 240,
           "acting": false, "awaits": false, "colour": [255, 122, 107]},
          {"pad": -1001, "id": "-1001", "name": "", "number": null, "placed": false, "held": null,
           "acting": false, "awaits": false, "colour": null}
        ], "removed": [3], "waits_on": null, "board": true}
    """.trimIndent()

    @Test
    fun `the board reads every card`() {
        val b = PlayerNumbers.Board.parse(twoAndAHold)
        assertTrue(b.moved)
        assertEquals(listOf(3), b.removed)
        assertNull(b.waitsOn)
        val dualSense = b.card(7)!!
        assertEquals(1, dualSense.number)
        assertTrue(dualSense.placed && dualSense.acting)
        assertEquals(0xFF6BA6FF.toInt(), dualSense.colour)
        val held = b.cards[1]
        assertNull(held.pad)
        assertEquals("held:2", held.id)
        assertEquals(240, held.held)
        val resting = b.card(-1001)!!
        assertNull(resting.number)
        assertNull(resting.colour)
    }

    /** A held number keeps its wire index; a live or resting one does not. */
    @Test
    fun `a held number keeps its index`() {
        val b = PlayerNumbers.Board.parse(twoAndAHold)
        assertTrue(b.holds(1))
        assertFalse(b.holds(0))
        assertFalse(b.holds(2))
    }

    /**
     * One controller is Player 1 on wire pad 0, and its arrival word is the bare index an older
     * host reads. Placed, it carries bit 10, which such a host masks away.
     */
    @Test
    fun `a lone controller arrives as index 0`() {
        val alone = PlayerNumbers.Board.parse(
            """{"controllers": [{"pad": 3, "id": "3", "name": "Pad", "number": 1}], "removed": [], "board": true}""",
        )
        val index = alone.card(3)!!.number!! - 1
        assertEquals(0, GamepadRouter.arrivalFlags(index, placed = false))
        assertEquals(0, GamepadRouter.arrivalFlags(index, placed = true) and 0xFF)
        assertEquals(1 shl 10, GamepadRouter.arrivalFlags(0, placed = true))
    }
}
