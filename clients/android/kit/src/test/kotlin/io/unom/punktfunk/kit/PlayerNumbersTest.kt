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
           "acting": true, "awaits": false, "colour": [107, 166, 255], "pressed": true},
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
        assertTrue(dualSense.pressed && !resting.pressed)
    }

    /** The note over the stream names each held number with its colour and line, and nothing else. */
    @Test
    fun `the note names each held number`() {
        val live = """{"pad": 7, "id": "7", "name": "A", "number": 1, "held": null, "held_line": null,
            "colour": [107, 166, 255]}"""
        fun held(n: Int, line: String, rgb: String) =
            """{"pad": null, "id": "held:$n", "name": "", "number": $n, "held": 272, "held_line": "$line",
            "colour": [$rgb]}"""
        fun note(vararg cards: String) = PlayerNumbers.Board
            .parse("""{"controllers": [${cards.joinToString()}], "removed": [], "board": true}""")
            .held.map { Triple(it.number, it.colour, it.heldLine) }

        assertEquals(emptyList<Any>(), note(live))
        assertEquals(
            listOf(Triple(2, 0xFFFF7A6B.toInt(), "Reconnecting · place held 4:32")),
            note(live, held(2, "Reconnecting · place held 4:32", "255, 122, 107")),
        )
        assertEquals(
            listOf(2, 3),
            note(live, held(2, "a", "255, 122, 107"), held(3, "b", "74, 222, 148")).map { it.first },
        )
    }

    /**
     * During Change order a counted controller waits until it pressed, a controller whose card
     * has not come yet waits, and a remote with no card steers. Outside it nothing waits.
     */
    @Test
    fun `a remote steers during change order`() {
        // ordering, the card's awaits or none, looks like a controller -> waits
        val rows = listOf(
            Triple(true, true, true) to true,
            Triple(true, false, true) to false,
            Triple(true, null, true) to true,
            Triple(true, null, false) to false,
            Triple(false, null, true) to false,
            Triple(false, true, true) to false,
            Triple(false, null, false) to false,
        )
        for ((facts, want) in rows) {
            val (ordering, awaits, controller) = facts
            assertEquals("$facts", want, Gamepad.waitsForOrder(ordering, awaits, controller))
        }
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
