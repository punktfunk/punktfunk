package io.unom.punktfunk.kit.library

import java.io.File
import java.nio.file.Files
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Replays `clients/shared/play-number-vectors.json`: whose play numbers a title shows. */
class PlayNumbersTest {
    private val vectors: JSONObject by lazy {
        val file = File("../../shared/play-number-vectors.json")
        assertTrue("vectors reachable at ${file.absolutePath}", file.isFile)
        JSONObject(file.readText())
    }

    private fun replay(section: String, ask: (pick: String?, get: (String) -> Pair<Int, String>) -> LibraryResult) {
        val cases = vectors.getJSONArray(section)
        assertTrue(cases.length() > 0)
        for (i in 0 until cases.length()) {
            val c = cases.getJSONObject(i)
            val name = c.getString("name")
            val host = c.getJSONObject("host")
            val expect = c.getJSONObject("expect")
            val want = expect.keys().asSequence().associateWith { GameStats.from(expect.optJSONObject(it)) }
            val shown = ask(if (c.isNull("pick")) null else c.getString("pick")) { path ->
                host.optJSONObject(path)?.let { it.getInt("status") to it.get("body").toString() } ?: (404 to "")
            } as LibraryResult.Ok
            assertEquals(name, want, shown.games.associate { it.id to it.stats })
            // The stored catalog keeps the numbers that were shown.
            val cache = LibraryCache(Files.createTempDirectory("pf-lib").toFile())
            cache.store("host", shown.profile, shown.games)
            assertEquals("$name: stored", shown.games, cache.load("host", shown.profile)?.games)
        }
    }

    @Test
    fun a_catalog_shows_the_numbers_of_who_asked() =
        replay("library") { pick, get -> LibraryClient.catalog(pick, "https://h:47990", get) }

    @Test
    fun a_hidden_title_keeps_its_persons_numbers() =
        replay("hidden_list") { pick, get -> Hide.hiddenList(pick!!, "https://h:47990", get) }
}
