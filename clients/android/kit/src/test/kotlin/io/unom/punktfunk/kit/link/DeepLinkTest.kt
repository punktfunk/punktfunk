package io.unom.punktfunk.kit.link

import io.unom.punktfunk.kit.Say
import io.unom.punktfunk.kit.security.KnownHost
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * `clients/shared/deeplink-vectors.json` against this app's half: the reader of what Rust makes of a
 * link, and the emitter. The Rust suite checks that a case's `expect` is exactly what
 * [io.unom.punktfunk.kit.NativeBridge.nativeParseLink] returns, so no native library is needed here.
 */
class DeepLinkVectorTest {
    private val vectors: JSONObject by lazy {
        // Gradle runs a unit test with the module directory as its working directory, so the shared
        // file is two levels up (clients/android/kit → clients/shared). Resolved rather than
        // copied: a copy would be a fourth contract, free to go stale.
        val file = File("../../shared/deeplink-vectors.json")
        assertTrue(
            "the shared vector file must be reachable at ${file.absolutePath}",
            file.isFile,
        )
        JSONObject(file.readText())
    }

    @Test
    fun everySharedVectorReads() {
        val cases = listOf("cases" to 50, "rollover" to 7, "invite" to 36, "web" to 26).flatMap { (list, atLeast) ->
            vectors.getJSONArray(list).objects().also { assertTrue("$list is the contract", it.size >= atLeast) }
        }
        for (case in cases) {
            val name = case.getString("name")
            if (case.has("error")) {
                val code = case.getString("error")
                val refusal = DeepLinks.read("""{"error":"$code","detail":null}""") as DeepLinkResult.Refused
                assertEquals(name, code, refusal.error.code)
                assertTrue("$name: a refusal must be explainable", refusal.message() is Say.Msg)
                continue
            }
            val want = case.getJSONObject("expect")
            val result = DeepLinks.read(want.toString())
            val link = (result as DeepLinkResult.Parsed).link
            assertEquals(name, want.getString("route"), link.route.word)
            assertEquals(name, want.optStringOrNull("host_ref").orEmpty(), link.hostRef)
            assertEquals("$name fp", want.optStringOrNull("fp"), link.fp)
            assertEquals("$name pq", want.optStringOrNull("pq"), link.pq)
            assertEquals("$name launch", want.optStringOrNull("launch"), link.launch)
            assertEquals("$name preset", want.optStringOrNull("preset"), link.preset)
            assertEquals("$name name", want.optStringOrNull("name"), link.name)
            assertEquals("$name as", want.optStringOrNull("as"), link.asProfile)
            assertEquals("$name host_addr", want.optStringOrNull("host_addr"), link.host?.first)
            assertEquals(
                "$name host_port",
                if (want.has("host_port")) want.getInt("host_port") else null,
                link.host?.second,
            )
            assertEquals("$name code", want.optStringOrNull("code"), link.invite?.code)
            assertEquals("$name server", want.optStringOrNull("server"), link.invite?.server)
            link.invite?.let {
                assertEquals("$name pq", link.pq, it.pq)
                assertFalse("$name says the code", it.code in "$result")
            }
            if (case.has("emit")) assertEquals("$name emit", case.getString("emit"), link.toUrl())
        }
    }

    /** The part of the link a refusal names reaches its sentence; a code this app lacks still says one. */
    @Test
    fun aRefusalKeepsThePartItNames() {
        assertEquals(
            DeepLinkResult.Refused(LinkError.UNKNOWN_ROUTE, "teleport"),
            DeepLinks.read("""{"detail":"teleport","error":"unknown-route"}"""),
        )
        assertEquals(DeepLinkResult.Refused(LinkError.BAD_ESCAPE), DeepLinks.read("""{"error":"new-one"}"""))
    }

    @Test
    fun everyForHostRowAgrees() {
        for (case in vectors.getJSONArray("for_host").objects()) {
            val h = case.getJSONObject("host")
            val host = KnownHost(
                h.getString("addr"), h.getInt("port"), "", h.optString("fp"), paired = true, id = h.getString("id"),
            )
            val link = DeepLinks.forHost(host, case.optStringOrNull("launch"), case.optStringOrNull("preset"))
            assertEquals(case.getString("name"), case.getString("emit"), link.toUrl())
        }
    }

    private fun JSONArray.objects() = List(length()) { getJSONObject(it) }

    private fun JSONObject.optStringOrNull(key: String): String? =
        if (has(key)) getString(key) else null
}

/**
 * Resolution and emission — the half the vector file can't cover, because it depends on what is in
 * THIS device's host store. The rules are the one-click contract in resolution form: an id beats a
 * name beats an address, an ambiguous name refuses rather than guesses, and a link whose record is
 * gone still lands on the confirmation sheet via `host=`+`fp=` instead of dying. Only the id — the
 * one reference nothing can guess — dials on its own; a name or an address resolves to the same
 * host behind a confirmation.
 */
class DeepLinkResolutionTest {
    private val fp = "a".repeat(64)
    private val desk = host("Desk", "192.168.1.50", "11111111-2222-4333-8444-555555555555", fp)
    private val hosts = listOf(
        desk,
        host("Couch", "192.168.1.60", "66666666-7777-4888-8999-aaaaaaaaaaaa", ""),
        host("Couch", "192.168.1.61", "bbbbbbbb-cccc-4ddd-8eee-ffffffffffff", ""),
    )

    private fun resolve(ref: String, host: Pair<String, Int>? = null) =
        DeepLinks.resolveHost(DeepLink(hostRef = ref, host = host), hosts)

    /** A typed address is stored bare: no brackets, and a pasted port wins over the field. */
    @Test
    fun aTypedHostIsStoredBare() {
        assertEquals("200:abcd::1" to 9777, DeepLinks.typedHost("[200:abcd::1]", 9777))
        assertEquals("200:abcd::1" to 9800, DeepLinks.typedHost("[200:abcd::1]:9800", 9777))
        assertEquals("200:abcd::1" to 9777, DeepLinks.typedHost("200:abcd::1", 9777))
        assertEquals("fd00::9777" to 9800, DeepLinks.typedHost("fd00::9777", 9800))
        assertEquals("desk.lan" to 9800, DeepLinks.typedHost(" desk.lan:9800 ", 9777))
        assertEquals("192.168.1.9" to 9801, DeepLinks.typedHost("192.168.1.9", 9801))
        for (address in listOf("", "desk.lan:9800", "[fd00::1]:9777")) assertNull(DeepLinks.typedLink(address))
        // What reads as no host stays as typed, for the form to refuse.
        assertEquals("[::1" to 9777, DeepLinks.typedHost("[::1", 9777))
    }

    @Test
    fun idBeatsNameBeatsAddress() {
        assertEquals(desk, (resolve("${desk.id}") as HostResolution.Record).host)
        assertEquals(desk, (resolve("desk") as HostResolution.Record).host)
        assertEquals(desk, (resolve("192.168.1.50") as HostResolution.Record).host)
        assertEquals(
            desk,
            (resolve("192.168.1.50:9777") as HostResolution.Record).host,
        )
        // Two hosts answer to "Couch" — refuse with a notice, never pick one.
        assertEquals(HostResolution.Ambiguous, resolve("couch"))
    }

    /**
     * The record id is a UUID nothing can guess; a display name ("Gaming PC") and a LAN address are
     * guesses any web page can make. So the id — and only the id — is the silent one-click dial;
     * everything else that finds a saved host stops at [HostResolution.Confirm].
     */
    @Test
    fun onlyTheRecordIdDialsWithoutAsking() {
        assertEquals(HostResolution.Known(desk), resolve("${desk.id}"))
        assertEquals(HostResolution.Confirm(desk), resolve("desk"))
        assertEquals(HostResolution.Confirm(desk), resolve("DESK"))
        assertEquals(HostResolution.Confirm(desk), resolve("192.168.1.50"))
        assertEquals(HostResolution.Confirm(desk), resolve("192.168.1.50:9777"))
        // …including the `host=` recovery path, as `resolveHost`'s doc says.
        assertEquals(
            HostResolution.Confirm(desk),
            resolve("00000000-0000-4000-8000-000000000000", host = "192.168.1.50" to DeepLinks.DEFAULT_PORT),
        )
        // A launch id doesn't buy a name any authority it didn't have.
        assertEquals(
            HostResolution.Confirm(desk),
            DeepLinks.resolveHost(DeepLink(hostRef = "desk", launch = "steam:570"), hosts),
        )
    }

    @Test
    fun aStaleIdRecoversThroughTheHostParameter() {
        val stale = "00000000-0000-4000-8000-000000000000"
        assertEquals(
            desk,
            (resolve("$stale", host = "192.168.1.50" to DeepLinks.DEFAULT_PORT) as HostResolution.Record).host,
        )
        // …but a stale id is NOT a hostname: dialing "00000000-…" would be a confusing dead end
        // rather than the recovery the grammar specifies.
        assertEquals(HostResolution.Unresolvable, resolve("$stale"))
        // Neither is the host's own id: 32 hex digits, no dashes.
        val hostId = "0123456789abcdef0123456789abcdef"
        assertEquals(
            HostResolution.Unknown("203.0.113.5", DeepLinks.DEFAULT_PORT, null, null),
            resolve("$hostId", host = "203.0.113.5" to DeepLinks.DEFAULT_PORT),
        )
        assertEquals(HostResolution.Unresolvable, resolve("$hostId"))
        // Neither is a display name that can't be an address.
        assertEquals(HostResolution.Unresolvable, resolve("Basement PC"))
    }

    /** Both OS installs of a dual-boot box at one address: the link's `fp` picks its own record. */
    @Test
    fun aLinksPinPicksItsOwnOsAtASharedAddress() {
        val linuxFp = "b".repeat(64)
        val third = "c".repeat(64)
        val linux = host("Desk (Linux)", "192.168.1.50", "66666666-7777-4888-8999-bbbbbbbbbbbb", linuxFp)
        val both = listOf(desk, linux)
        fun r(fp: String) = DeepLinks.resolveHost(DeepLink(hostRef = "192.168.1.50", fp = fp), both)
        assertEquals(HostResolution.Confirm(desk), r(fp))
        assertEquals(HostResolution.Confirm(linux), r(linuxFp))
        // A pin nobody holds is a new host — the sheet, never the neighbour.
        assertEquals(
            HostResolution.Unknown("192.168.1.50", DeepLinks.DEFAULT_PORT, null, third),
            r(third),
        )
    }

    @Test
    fun anUnknownHostBecomesTheConfirmationSheetsInput() {
        val r = DeepLinks.resolveHost(DeepLink(hostRef = "10.0.0.9:7000", name = "Studio", fp = fp), hosts)
        assertEquals(HostResolution.Unknown("10.0.0.9", 7000, "Studio", fp), r)
        // An mDNS/DNS name we've never saved is offered the same way — the sheet, never a connect.
        assertEquals(
            HostResolution.Unknown("nas.local", DeepLinks.DEFAULT_PORT, null, null),
            resolve("nas.local"),
        )
    }

    @Test
    fun aPinThatContradictsTheStoredOneIsTheLinkLying() {
        fun link(fp: String? = null, pq: String? = null) = DeepLink(hostRef = "desk", fp = fp, pq = pq)
        assertTrue(link(fp = "b".repeat(64)).pinConflict(desk))
        assertFalse(link(fp = fp).pinConflict(desk))
        // No pin stored (an address-only record) → nothing to contradict; the trust flow runs.
        assertFalse(link(fp = "b".repeat(64)).pinConflict(hosts[1]))
    }

    /** The ML-DSA-87 pin is held to the same rule as the name: a link that contradicts it lies. */
    @Test
    fun aPqThatContradictsTheStoredOneIsTheLinkLying() {
        fun link(fp: String? = null, pq: String? = null) = DeepLink(hostRef = "desk", fp = fp, pq = pq)
        val pq = "d".repeat(64)
        val rolled = desk.copy(pqPin = pq)
        assertTrue(link(pq = "e".repeat(64)).pinConflict(rolled))
        assertTrue(link(pq = "E".repeat(64)).pinConflict(rolled))
        assertFalse(link(pq = pq.uppercase()).pinConflict(rolled))
        assertFalse(link(fp = fp, pq = pq).pinConflict(rolled))
        // Either half contradicting is enough.
        assertTrue(link(fp = "b".repeat(64), pq = pq).pinConflict(rolled))
        // No ML-DSA-87 pin saved yet (the host is not rolled over) → nothing to contradict.
        assertFalse(link(pq = "e".repeat(64)).pinConflict(desk))
    }

    @Test
    fun aRolledOverHostEmitsItsPqAfterTheFingerprint() {
        val pq = "d".repeat(64)
        val link = DeepLinks.forHost(desk.copy(pqPin = pq))
        assertEquals(pq, link.pq)
        assertTrue(link.toUrl().contains("?fp=$fp&pq=$pq&host="))
        assertNull(DeepLinks.forHost(desk).pq)
    }

    @Test
    fun selfEmittedLinksRoundTripAndSurviveAWipedStore() {
        val h = desk.copy(port = 7777)
        val link = DeepLinks.forHost(h, launch = "steam:570", preset = "aaaaaaaaaaaa")
        val url = link.toUrl()
        assertEquals(
            "punktfunk://connect/${h.id}?fp=$fp&host=192.168.1.50:7777" +
                "&launch=steam:570&preset=aaaaaaaaaaaa&profile=aaaaaaaaaaaa",
            url,
        )

        // Names with spaces and non-ASCII are written so that they read back.
        val labelled = DeepLink(hostRef = "Wohnzimmer PC", name = "Büro · Mac")
        assertEquals("punktfunk://connect/Wohnzimmer%20PC?name=B%C3%BCro%20%C2%B7%20Mac", labelled.toUrl())

        // An emitted IPv6 host parameter comes back bracketed, so it parses again.
        val v6 = DeepLink(hostRef = "x", host = "::1" to 1234)
        assertEquals("punktfunk://connect/x?host=%5B::1%5D:1234", v6.toUrl())
    }

    @Test
    fun aHostWithNoPinEmitsNoFingerprint() {
        assertNull(DeepLinks.forHost(hosts[1]).fp)
    }

    /** The desktop tile's NUL id would make the parser refuse the link; its link is the host's. */
    @Test
    fun theDesktopTilesLinkIsTheHosts() {
        val link = DeepLinks.forHost(desk, launch = io.unom.punktfunk.kit.library.GameEntry.DESKTOP_ID)
        assertNull(link.launch)
    }

    private fun host(name: String, addr: String, id: String, fp: String) =
        KnownHost(addr, DeepLinks.DEFAULT_PORT, name, fp, paired = true, id = id)
}
