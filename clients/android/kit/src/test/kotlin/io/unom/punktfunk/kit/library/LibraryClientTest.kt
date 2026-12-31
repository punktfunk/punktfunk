package io.unom.punktfunk.kit.library

import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.say
import io.unom.punktfunk.kit.security.ClientIdentity
import io.unom.punktfunk.kit.security.HostPins
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.kit.security.MgmtCerts
import io.unom.punktfunk.kit.security.mgmtCerts
import java.io.IOException
import javax.net.ssl.SSLPeerUnverifiedException
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.ResponseBody
import okhttp3.ResponseBody.Companion.asResponseBody
import okio.Buffer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** The Android mgmt client's contract with the desktop and Apple ones, and the shared wake fetch. */
class LibraryClientTest {
    @Test
    fun an_ipv6_host_is_bracketed_in_the_base_url() {
        assertEquals("https://192.168.1.9:47990", mgmtBase("192.168.1.9", 47990))
        assertEquals("https://desk.local:47990", mgmtBase("desk.local", 47990))
        assertEquals("https://[fe80::1]:47990", mgmtBase("fe80::1", 47990))
        assertEquals("https://[fe80::1]:47990", mgmtBase("[fe80::1]", 47990))
    }

    /** [HostLanes] picks the pinned host's requests by the name OkHttp gives a request's URL. */
    @Test
    fun the_pinned_host_is_named_the_way_okhttp_names_it() {
        assertEquals("2001:db8::1", urlHost("2001:DB8:0:0:0:0:0:1"))
        assertEquals("fe80::1", urlHost("[fe80::1]"))
        assertEquals("desk.local", urlHost("Desk.local"))
        assertEquals("192.168.1.9", urlHost("192.168.1.9"))
    }

    @Test
    fun a_403_reads_as_not_paired_like_a_401() {
        assertTrue(LibraryClient.refused(401) is LibraryResult.Unauthorized)
        assertTrue(LibraryClient.refused(403) is LibraryResult.Unauthorized)
        assertEquals(LibraryResult.Error(say(R.string.error_mgmt_refused, 500)), LibraryClient.refused(500))
    }

    @Test
    fun both_shells_file_a_catalog_under_the_record_id_else_the_pin() {
        val desk = KnownHost("192.168.1.9", 9777, "Desk", "ab".repeat(32), paired = true, id = "desk")
        assertEquals("desk", LibraryCache.keyFor(desk, desk.fpHex))
        assertEquals("ab".repeat(32), LibraryCache.keyFor(null, "ab".repeat(32)))
    }

    /** Replays `clients/shared/library-profile-vectors.json`, the rule Rust and Swift replay too. */
    @Test
    fun a_library_fetch_follows_the_shared_profile_vectors() {
        val file = java.io.File("../../shared/library-profile-vectors.json")
        assertTrue("vectors reachable at ${file.absolutePath}", file.isFile)
        val cases = org.json.JSONObject(file.readText()).getJSONArray("cases")
        assertTrue(cases.length() > 0)
        for (i in 0 until cases.length()) {
            val c = cases.getJSONObject(i)
            val name = c.getString("name")
            val host = c.getJSONObject("host")
            val expect = c.getJSONObject("expect")
            val asked = ArrayList<String>()
            val pick = if (c.isNull("pick")) null else c.getString("pick")
            val shown = LibraryClient.catalog(pick, "https://h:47990") { path ->
                asked += path
                host.optJSONObject(path)?.let { it.getInt("status") to it.get("body").toString() } ?: (404 to "")
            }
            val want = expect.getJSONArray("asked").let { a -> (0 until a.length()).map { a.getString(it) } }
            assertEquals("$name: asked", want, asked)
            val served = if (expect.isNull("as")) null else expect.getString("as")
            assertEquals("$name: as", served, (shown as? LibraryResult.Ok)?.profile)
            val ids = expect.optJSONArray("ids")?.let { a -> (0 until a.length()).map { a.getString(it) } }
            assertEquals("$name: ids", ids, (shown as? LibraryResult.Ok)?.games?.map { it.id })
            val seq = if (expect.isNull("event_seq")) null else expect.getLong("event_seq")
            assertEquals("$name: event_seq", seq, (shown as? LibraryResult.Ok)?.seq)
        }
    }

    private fun page(ids: List<String>, next: String?): Pair<Int, String> {
        val items = ids.joinToString(",") { """{"id":"$it","store":"custom","title":"$it","art":{"portrait":"/api/v1/library/art/$it/portrait"}}""" }
        val cursor = next?.let { ""","next_cursor":"$it"""" } ?: ""
        return 200 to """{"items":[$items],"total":4,"platforms":[]$cursor}"""
    }

    /** An `age_ratings` this build can't read costs the title its ratings, never the catalog. */
    @Test
    fun a_bad_age_rating_never_fails_the_catalog() {
        val items = listOf("""["PEGI 12","CERO B",null]""", """"PEGI 12"""", "null").joinToString(",") {
            """{"id":"a","store":"custom","title":"a","art":{},"age_ratings":$it}"""
        }
        val walked = LibraryClient.walkPages("https://h:47990") {
            200 to """{"items":[$items],"total":3,"platforms":[]}"""
        } as LibraryClient.Walk.Done
        assertEquals(listOf(listOf(AgeRating.PEGI_12), emptyList(), emptyList()), walked.games.map { it.ageRatings })
    }

    @Test
    fun a_walk_follows_the_cursor_to_the_last_page() {
        val asked = ArrayList<String?>()
        val walked = LibraryClient.walkPages("https://h:47990") { cursor ->
            asked += cursor
            when (cursor) {
                null -> page(listOf("a", "b"), "c1")
                "c1" -> page(listOf("c"), "c2")
                else -> page(listOf("d"), null)
            }
        } as LibraryClient.Walk.Done
        assertEquals(listOf("a", "b", "c", "d"), walked.games.map { it.id })
        assertEquals(listOf(null, "c1", "c2"), asked)
        assertEquals("https://h:47990/api/v1/library/art/a/portrait", walked.games[0].art.portrait)
    }

    @Test
    fun a_title_carries_each_picture_the_host_names() {
        val art = """{"portrait":"/p","header":"/w","hero":"https://cdn.example/h.jpg","logo":"/l"}"""
        val walked = LibraryClient.walkPages("https://h:47990") {
            200 to """{"items":[{"id":"a","store":"custom","title":"a","art":$art}],"total":1,"platforms":[]}"""
        } as LibraryClient.Walk.Done
        val want = Artwork("https://h:47990/p", "https://h:47990/w", "https://cdn.example/h.jpg", "https://h:47990/l")
        assertEquals(want, walked.games.single().art)
        assertEquals("a logo is no poster", listOf(want.portrait, want.header, want.hero), want.posterCandidates)
    }

    @Test
    fun a_game_carries_the_hosts_overrides_and_an_older_host_none() {
        val body = """{"items":[
            {"id":"steam:1","store":"steam","title":"A","art":{},
             "overrides":{"lines":1080,"hz":60,"hdr":false,"gamepad":"dualsense","beyond_screen":true,"future":1}},
            {"id":"steam:2","store":"steam","title":"B","art":{},"overrides":{"name":"4K","lines":"x"}},
            {"id":"steam:3","store":"steam","title":"C","art":{}}
        ]}"""
        val games = (LibraryClient.walkPages("https://h:47990") { 200 to body } as LibraryClient.Walk.Done).games
        assertEquals(
            GameOverrides(lines = 1080, hz = 60, hdr = false, gamepad = "dualsense", beyondScreen = true),
            games[0].overrides,
        )
        assertNull("a name alone sets nothing", games[1].overrides)
        assertNull(games[2].overrides)
    }

    @Test
    fun a_walk_ends_on_a_cursor_that_does_not_move() {
        var calls = 0
        val walked = LibraryClient.walkPages("https://h:47990") {
            calls++
            page(listOf("a"), "stuck")
        } as LibraryClient.Walk.Done
        assertEquals(2, calls)
        assertEquals(2, walked.games.size)
    }

    @Test
    fun a_refused_page_stops_the_walk_with_its_status() {
        val walked = LibraryClient.walkPages("https://h:47990") { cursor ->
            if (cursor == null) page(listOf("a"), "c1") else 403 to ""
        }
        assertEquals(LibraryClient.Walk.Refused(403), walked)
    }

    @Test
    fun a_cursor_is_encoded_into_the_page_path() {
        assertEquals("/api/v1/library/page?limit=200", LibraryClient.pagePath(null))
        assertEquals("/api/v1/library/page?limit=200&cursor=a%2Bb%3D", LibraryClient.pagePath("a+b="))
    }

    private val unreachable = LibraryResult.Error(say(R.string.android_lib_error_unreachable))

    private class Run {
        var packets = 0
        var fetches = 0
        var wakingCalls = 0
        var slept = 0L
    }

    private fun fetch(
        waking: Boolean,
        answers: (Int) -> LibraryResult,
        run: Run,
        isCancelled: () -> Boolean = { false },
    ) = LibraryClient.acrossWake(
        waking = waking,
        fetch = { answers(run.fetches++) },
        wake = { run.packets++ },
        isCancelled = isCancelled,
        onWaking = { run.wakingCalls++ },
        sleep = { run.slept += it },
    )

    /** [CapReply] passes a body of [MAX_REPLY_BYTES] and fails one a byte longer, stated or not. */
    @Test
    fun a_reply_past_the_cap_fails_the_call() {
        fun call(body: ResponseBody) = OkHttpClient.Builder().addInterceptor(CapReply).addInterceptor { chain ->
            Response.Builder().request(chain.request()).protocol(Protocol.HTTP_1_1).code(200).message("OK")
                .body(body).build()
        }.build().newCall(Request.Builder().url("https://h:47990/").build()).execute()
        fun unsized(n: Long) = Buffer().write(ByteArray(n.toInt())).asResponseBody(null, -1)

        assertEquals(MAX_REPLY_BYTES, call(unsized(MAX_REPLY_BYTES)).use { it.body.bytes().size.toLong() })
        assertThrows(IOException::class.java) { call(unsized(MAX_REPLY_BYTES + 1)) }
        assertThrows(IOException::class.java) { call(Buffer().asResponseBody(null, MAX_REPLY_BYTES + 1)) }
    }

    /** A native reply is two bytes of status, then a body that may be binary. */
    @Test
    fun a_native_reply_is_its_status_then_its_body() {
        val (code, body) = nativeReply(byteArrayOf(0x01, 0x94.toByte(), 0x00, 0xff.toByte()))!!
        assertEquals(404, code)
        assertEquals(listOf<Byte>(0x00, 0xff.toByte()), body.toList())
        assertEquals(200, nativeReply(byteArrayOf(0x00, 0xc8.toByte()))?.first)
        assertEquals(0, nativeReply(byteArrayOf(0x00, 0x00))?.first)
        assertNull(nativeReply(byteArrayOf(0x01)))
    }

    private val identity = ClientIdentity("p256-cert", "p256-key", "mldsa-cert", "mldsa-key")
    private val name = "a".repeat(64)
    private val pq = "b".repeat(64)

    /** The host is shown the ML-DSA-87 identity alone, and held to its ML-DSA-87 pin, else to its name. */
    @Test
    fun a_call_shows_the_mldsa87_identity_whatever_pin_is_saved() {
        assertEquals(MgmtCerts("mldsa-cert", "mldsa-key", name, pqPinned = false), identity.mgmtCerts(HostPins(name)))
        for (confirmed in listOf(false, true)) {
            assertEquals(
                MgmtCerts("mldsa-cert", "mldsa-key", pq, pqPinned = true),
                identity.mgmtCerts(HostPins(name, pq, confirmed)),
            )
        }
    }

    private class Wires(val tunnel: ByteArray?, val https: ByteArray?) {
        val calls = mutableListOf<String>()
        val sent = mutableListOf<Pair<String, String>>()

        fun wire(label: String, reply: ByteArray?): Wire = { host, port, cert, _, pin, _, path, _, _, _ ->
            calls += "$label $host:$port$path"
            sent += cert to pin
            reply
        }
    }

    private fun status(code: Int, body: String = "") =
        byteArrayOf((code shr 8).toByte(), code.toByte()) + body.toByteArray()

    private fun call(
        w: Wires,
        streamPort: Int,
        url: String = "https://192.168.1.9:47990/api/v1/library?x=1",
        pins: HostPins = HostPins(name, pq, pqConfirmed = true),
    ): Response {
        val certs = identity.mgmtCerts(pins)
        val client = OkHttpClient.Builder()
            .addInterceptor(HostLanes("192.168.1.9", streamPort, certs, w.wire("tunnel", w.tunnel), w.wire("https", w.https)))
            .addInterceptor { chain ->
                w.calls += "network ${chain.request().url}"
                Response.Builder().request(chain.request()).protocol(Protocol.HTTP_1_1).code(200).message("OK")
                    .body(Buffer().asResponseBody(null, 0)).build()
            }
            .build()
        return client.newCall(Request.Builder().url(url).build()).execute()
    }

    /** The stream port's answer stands; HTTPS is not asked. Both go out with the chosen certificates and pin. */
    @Test
    fun the_stream_port_answers_first() {
        val w = Wires(tunnel = status(200, "ok"), https = status(500))
        call(w, streamPort = 9777).use { assertEquals("ok", it.body.string()) }
        assertEquals(listOf("tunnel 192.168.1.9:9777/api/v1/library?x=1"), w.calls)
        assertEquals(listOf("mldsa-cert" to pq), w.sent)
    }

    /**
     * A stream port that did not answer, refused the paired certificate, or carries no such method
     * (405) leaves HTTPS to decide.
     */
    @Test
    fun https_decides_when_the_stream_port_gave_no_answer_or_a_refusal() {
        for (tunnel in listOf(null, status(401), status(403), status(405))) {
            val w = Wires(tunnel = tunnel, https = status(200, "https"))
            call(w, streamPort = 9777).use { assertEquals("https", it.body.string()) }
            assertEquals("https 192.168.1.9:47990/api/v1/library?x=1", w.calls.last())
        }
        // The refusal stands when HTTPS has no answer either.
        val refused = Wires(tunnel = status(403), https = null)
        call(refused, streamPort = 9777).use { assertEquals(403, it.code) }
        // No stream port to try: HTTPS only.
        val plain = Wires(tunnel = status(200), https = status(200, "https"))
        call(plain, streamPort = 0).use { assertEquals("https", it.body.string()) }
        assertEquals(1, plain.calls.size)
    }

    /** `[0, 0]` is core's "not the pinned host": a pin mismatch, never an answer. No reply is no answer. */
    @Test
    fun a_host_that_is_not_the_pinned_one_fails_the_call() {
        assertThrows(SSLPeerUnverifiedException::class.java) { call(Wires(null, status(0)), streamPort = 0) }
        assertThrows(SSLPeerUnverifiedException::class.java) { call(Wires(status(404), status(0)), streamPort = 0) }
        val none = assertThrows(IOException::class.java) { call(Wires(null, null), streamPort = 0) }
        assertTrue(none !is SSLPeerUnverifiedException)
    }

    /**
     * `[0, 1]` is a host with no ML-DSA-87 certificate, on either lane and with any pin, and
     * `[0, 0]` without a saved ML-DSA-87 pin a host to pair again. Neither is asked a second time.
     */
    @Test
    fun a_refusal_the_player_has_to_act_on_ends_the_call() {
        val old = HostPins(name)
        for (pins in listOf(old, HostPins(name, pq))) {
            val tunnel = Wires(tunnel = status(1), https = status(200, "https"))
            assertThrows(HostRefused.NeedsUpdate::class.java) { call(tunnel, streamPort = 9777, pins = pins) }
            assertEquals(listOf("tunnel 192.168.1.9:9777/api/v1/library?x=1"), tunnel.calls)
            val https = Wires(tunnel = null, https = status(1))
            assertThrows(HostRefused.NeedsUpdate::class.java) { call(https, streamPort = 9777, pins = pins) }
        }
        // The stream port gives a wrong pin no answer, so HTTPS says what it is.
        val moved = Wires(tunnel = null, https = status(0))
        assertThrows(HostRefused.PairAgain::class.java) { call(moved, streamPort = 9777, pins = old) }
        assertEquals("mldsa-cert" to name, moved.sent.last())
    }

    /** Each refusal keeps its own sentence, and a wake's retries stop at it. */
    @Test
    fun a_refusal_says_the_next_move_and_is_not_waited_out() {
        val update = HostRefused.NeedsUpdate().result
        assertEquals(LibraryResult.Error(say(R.string.reject_host_needs_update), settled = true), update)
        val again = HostRefused.PairAgain().result
        assertEquals(LibraryResult.Unauthorized(say(R.string.reject_pair_again)), again)
        for (refusal in listOf(update, again)) {
            val run = Run()
            assertEquals(refusal, fetch(waking = true, answers = { refusal }, run = run))
            assertEquals(1, run.fetches)
        }
    }

    /** A request to anywhere else (a CDN's art) takes no identity and no native call. */
    @Test
    fun another_origin_passes_through() {
        val w = Wires(tunnel = status(200), https = status(200))
        call(w, streamPort = 9777, url = "https://cdn.example.com/art.png").use { assertEquals(200, it.code) }
        assertEquals(listOf("network https://cdn.example.com/art.png"), w.calls)
    }

    /** What a request carries to the host: method, content type and body. */
    @Test
    fun a_request_reaches_the_wire_with_its_method_and_body() {
        var seen = ""
        val wire: Wire = { _, _, _, _, _, method, path, type, body, _ -> seen = "$method $path $type ${body.decodeToString()}"; status(204) }
        val client = OkHttpClient.Builder()
            .addInterceptor(HostLanes("192.168.1.9", 0, identity.mgmtCerts(HostPins(name)), wire, wire))
            .build()
        val put = Request.Builder().url("https://192.168.1.9:47990/p")
            .put("{\"a\":1}".toRequestBody("application/json".toMediaType())).build()
        client.newCall(put).execute().use { assertEquals(204, it.code) }
        assertTrue(seen, seen.startsWith("PUT /p application/json"))
        assertTrue(seen, seen.endsWith("{\"a\":1}"))
    }

    /**
     * No packet without auto-wake on and a MAC to send to, and nothing may say "waking". A packet
     * here would load the native library, which a JVM test does not have.
     */
    @Test
    fun a_packet_needs_auto_wake_and_a_mac() {
        var waking = 0
        for ((macs, autoWake) in listOf(listOf("aa:bb:cc:dd:ee:ff") to false, emptyList<String>() to true)) {
            val res = LibraryClient.fetchAcrossWake(
                "192.168.1.9", 47990, ClientIdentity("", ""), HostPins(""),
                macs = macs, autoWake = autoWake, profile = null, onWaking = { waking++ },
            )
            assertTrue(res is LibraryResult.Unauthorized)
        }
        assertEquals(0, waking)
        val run = Run()
        fetch(waking = false, answers = { unreachable }, run = run)
        assertEquals(0, run.packets)
        assertEquals(1, run.fetches)
    }

    @Test
    fun a_waking_fetch_retries_across_the_boot_window_and_resends() {
        val run = Run()
        assertEquals(unreachable, fetch(waking = true, answers = { unreachable }, run = run))
        assertEquals(LibraryClient.WAKE_ATTEMPTS, run.fetches)
        assertEquals(1, run.wakingCalls)
        // The first packet, then one after every second miss (none after the last).
        assertEquals(6, run.packets)
        assertEquals((LibraryClient.WAKE_ATTEMPTS - 1) * LibraryClient.WAKE_RETRY_MS, run.slept)
    }

    /** Waiting does not pair a device: a refusal ends the loop at once. */
    @Test
    fun a_settled_answer_ends_the_retries() {
        val run = Run()
        val refusal = LibraryClient.refused(403)
        assertEquals(refusal, fetch(waking = true, answers = { if (it < 2) unreachable else refusal }, run = run))
        assertEquals(3, run.fetches)
        val ok = Run()
        assertTrue(fetch(waking = true, answers = { LibraryResult.Ok(emptyList()) }, run = ok) is LibraryResult.Ok)
        assertEquals(1, ok.fetches)
    }

    @Test
    fun a_cancelled_fetch_stops_asking() {
        val run = Run()
        fetch(waking = true, answers = { unreachable }, run = run, isCancelled = { run.fetches >= 2 })
        assertEquals(2, run.fetches)
    }
}
