package io.unom.punktfunk

import io.unom.punktfunk.kit.library.RunningGame
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

/** Where a player lands who comes back to a stream that leaving the app ended ([comeback]). */
class ComebackTest {
    private fun game(id: String, state: String, endable: Boolean = true) =
        RunningGame(appId = id, title = id, state = state, endable = endable)

    /** The landing and how often the host was asked; the waits run out after [waits] asks. */
    private fun land(
        launch: String?,
        vararg answers: List<RunningGame>?,
        launcher: Boolean = false,
        waits: Int = 5,
    ): Pair<Comeback, Int> = runBlocking {
        var waited = 0
        var asked = 0
        comeback(launch, launcher, { if (waited++ < waits) 0L else null }) { answers.getOrNull(asked++) } to asked
    }

    /** Neither starts a game, so the host is not asked. */
    @Test
    fun aDesktopAndALauncherStreamAgain() {
        assertEquals(Comeback.STREAM to 0, land(null))
        assertEquals(Comeback.STREAM to 0, land("steam:big-picture", launcher = true))
    }

    @Test
    fun aGameThatStillRunsStreamsAgain() {
        for (state in listOf("running", "window", "grace", "detached")) {
            assertEquals(state, Comeback.STREAM to 1, land("steam:570", listOf(game("steam:570", state))))
        }
    }

    /** A dial would start the game anew. */
    @Test
    fun aGameThatQuitIsNotDialed() {
        val rows = listOf(
            emptyList(),
            listOf(game("steam:570", "exited")),
            listOf(game("steam:440", "running")),
            listOf(game("steam:570", "running", endable = false)),
        )
        for (up in rows) assertEquals("$up", Comeback.GAME_GONE to 1, land("steam:570", up))
    }

    /** The network may still be waking with the device. */
    @Test
    fun aHostThatDoesNotAnswerIsAskedAgain() {
        assertEquals(Comeback.STREAM to 3, land("steam:570", null, null, listOf(game("steam:570", "detached"))))
        assertEquals(Comeback.NO_ANSWER to 2, land("steam:570", waits = 2))
    }
}
