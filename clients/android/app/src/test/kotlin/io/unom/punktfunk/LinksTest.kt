package io.unom.punktfunk

import io.unom.punktfunk.kit.library.Artwork
import io.unom.punktfunk.kit.library.GameEntry
import io.unom.punktfunk.kit.security.KnownHost
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Pure JVM test of the launcher-file halves in Links.kt: the name a title saves under, and the
 * link a frontend's file hands back. Run: `./gradlew -PexcludeScreenshots :app:testDebugUnitTest`.
 */
class LinksTest {
    private val url = "punktfunk://connect/abc?launch=steam:570"

    @Test
    fun aTitleSavesUnderANameEverySdCardTakes() {
        assertEquals("Halo Reach.punktfunk", launcherFileName("Halo: Reach"))
        assertEquals("AC DC Live.punktfunk", launcherFileName("AC/DC  Live?"))
        assertEquals("Punktfunk.punktfunk", launcherFileName(" ... "))
    }

    @Test
    fun aShelfSavesOneFilePerTitleAndNoNameTwice() {
        val host = KnownHost("192.168.1.42", 9777, "Desk", "a".repeat(64), paired = true)
        fun game(id: String, title: String) = GameEntry(id, "steam", title, Artwork(null, null, null))
        val files = launcherFiles(
            host,
            listOf(
                game("steam:570", "Dota 2"),
                game("epic:dota", "DOTA 2"),
                game("steam:620", "Portal: 2"),
                GameEntry.desktop("Desktop"),
            ),
            preset = null,
        )
        assertEquals(listOf("Dota 2.punktfunk", "DOTA 2 (2).punktfunk", "Portal 2.punktfunk"), files.map { it.first })
        assertTrue(files[0].second.startsWith("punktfunk://") && files[0].second.contains("launch=steam"))
    }

    @Test
    fun theFilesFirstNonBlankLineIsTheLink() {
        assertEquals(url, launcherFileLink("$url\n"))
        assertEquals(url, launcherFileLink("﻿\r\n  $url  \r\nignored"))
        assertEquals("pf://connect/abc", launcherFileLink("pf://connect/abc"))
    }

    @Test
    fun aFileWithNoLinkOfOursYieldsNone() {
        assertNull(launcherFileLink(""))
        assertNull(launcherFileLink("https://example.com/\n$url"))
        assertNull(launcherFileLink("[Desktop Entry]"))
    }

    @Test
    fun aLinkTheRoutersWillRefuseStillReachesThemToSayWhy() {
        assertEquals("punktfunk://pair/abc", launcherFileLink("punktfunk://pair/abc"))
    }
}
