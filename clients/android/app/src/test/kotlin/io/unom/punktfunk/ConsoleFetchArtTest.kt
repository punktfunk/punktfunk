package io.unom.punktfunk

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
 * A malformed cover URL costs that cover, never the console's art thread. Each picture a page asks
 * for is answered, with no bytes where there is none.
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
