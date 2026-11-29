package io.unom.punktfunk.kit.library

import io.unom.punktfunk.kit.Say
import org.junit.Assert.assertEquals
import org.junit.Test

/** [LibraryWatch.loop] over scripted ticks, as `pf-client-core`'s `watch_shelf_table` and Swift. */
class LibraryWatchTest {
    private val dota = GameEntry("steam:570", "steam", "Dota 2", Artwork(null, null, null))

    /**
     * `c` a change, `.` none, `u` the host refusing; past the script the host refuses. Each tick
     * is a second on the clock and the cursor is the tick count. Each fetch takes the next of
     * [answers] (null: one title). Returns the cursor of each catalog handed on, and the fetches.
     */
    private fun watch(ticks: String, vararg answers: LibraryResult?): Pair<List<Long>, Int> {
        var tick = 0L
        val queue = ArrayDeque(answers.toList())
        var fetches = 0
        val emitted = ArrayList<Long>()
        LibraryWatch.loop(
            next = {
                tick++
                when (ticks.getOrNull(tick.toInt() - 1) ?: 'u') {
                    'c' -> LibraryWatch.Next.Changed
                    'u' -> LibraryWatch.Next.Unsupported
                    else -> LibraryWatch.Next.Idle
                }
            },
            cursor = { tick },
            fetch = {
                fetches++
                queue.removeFirst() ?: LibraryResult.Ok(listOf(dota))
            },
            live = { true },
            now = { tick * 1_000 },
            each = { _, cursor -> emitted += cursor; true },
        )
        return emitted to fetches
    }

    @Test
    fun aWatchFetchesOncePerChangeAndRetriesAFailedFetch() {
        val down = LibraryResult.Error(Say.Text("timed out"))
        assertEquals(emptyList<Long>() to 0, watch(".."))
        assertEquals(listOf(1L, 3L) to 2, watch("c.c", null, null))
        // Tried again five seconds on, with no new change.
        assertEquals(listOf(6L) to 2, watch("c.....", down, null))
        assertEquals(emptyList<Long>() to 0, watch("uc"))
        // An empty answer keeps the shelf.
        assertEquals(emptyList<Long>() to 1, watch("c", LibraryResult.Ok(emptyList())))
    }
}
