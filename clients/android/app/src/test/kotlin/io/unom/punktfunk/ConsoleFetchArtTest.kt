package io.unom.punktfunk

import io.unom.punktfunk.console.cover
import io.unom.punktfunk.console.fetchArt
import io.unom.punktfunk.console.fetchPicture
import io.unom.punktfunk.kit.library.Artwork
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * A malformed cover URL costs that cover, never the console's art thread. A cover the disk gave
 * is not asked of the host again. Each picture a page asks for is answered, with no bytes where
 * there is none.
 */
class ConsoleFetchArtTest {
    private val poster = byteArrayOf(1, 2, 3)

    // Answers every request itself, so the walk runs without a network.
    private val client = OkHttpClient.Builder().addInterceptor { chain ->
        Response.Builder().request(chain.request()).protocol(Protocol.HTTP_1_1).code(200).message("OK")
            .body(poster.toResponseBody()).build()
    }.build()

    @Test
    fun malformedUrlFallsThroughToTheNextCandidate() {
        assertArrayEquals(poster, fetchArt(listOf("not a url", "https://art.example/p.png"), client, offline = false))
    }

    @Test
    fun onlyMalformedUrlsIsNoCover() {
        assertNull(fetchArt(listOf("not a url", "ftp://art.example/p.png"), client, offline = true))
    }

    @Test
    fun aCoverOnDiskIsNotFetchedAgain() {
        // A cache over a host: a request for the cache alone misses with a 504, any other is counted.
        val kept = setOf("https://art.example/a/portrait", "https://art.example/b/header")
        var asked = 0
        val http = OkHttpClient.Builder().addInterceptor { chain ->
            val req = chain.request()
            val here = req.url.toString() in kept
            if (!req.cacheControl.onlyIfCached) asked++
            Response.Builder().request(req).protocol(Protocol.HTTP_1_1).message("")
                .code(if (here || !req.cacheControl.onlyIfCached) 200 else 504).body(poster.toResponseBody()).build()
        }.build()
        val posters = { id: String -> listOf("https://art.example/$id/portrait", "https://art.example/$id/header") }
        val disk = HashMap<String, String>()
        val fromDisk = listOf("a", "b", "c").map { cover(it, posters(it), http, offline = true, disk) != null }
        assertEquals("b's header on disk is no cover, c has nothing there", listOf(true, false, false), fromDisk)
        assertEquals("the disk pass asks no host", 0, asked)
        assertNull("a's own poster came from disk", cover("a", posters("a"), http, offline = false, disk))
        assertEquals(0, asked)
        assertArrayEquals(poster, cover("b", posters("b"), http, offline = false, disk))
        assertArrayEquals(poster, cover("c", posters("c"), http, offline = false, disk))
        assertEquals(2, asked)
    }

    @Test
    fun aPictureAskIsAnsweredFromItsOwnArtField() {
        // The body is the URL's path; one picture the host refuses.
        val host = OkHttpClient.Builder().addInterceptor { chain ->
            val path = chain.request().url.encodedPath
            Response.Builder().request(chain.request()).protocol(Protocol.HTTP_1_1)
                .code(if (path == "/gone") 404 else 200).message("").body(path.toResponseBody()).build()
        }.build()
        val at = "https://art.example"
        val art = Artwork("$at/portrait", header = "$at/header", hero = "$at/hero", logo = "$at/logo")
        for (kind in listOf("hero", "header", "logo")) {
            assertEquals("/$kind", String(fetchPicture(art, kind, host)))
        }
        val none = mapOf(
            "the host refuses it" to fetchPicture(art.copy(hero = "$at/gone"), "hero", host),
            "the title names none, and its cover does not stand in" to fetchPicture(art.copy(logo = null), "logo", host),
            "the title is not on the shelf" to fetchPicture(null, "hero", host),
            "no client for the host" to fetchPicture(art, "hero", null),
        )
        for ((why, bytes) in none) assertEquals(why, 0, bytes.size)
    }
}
