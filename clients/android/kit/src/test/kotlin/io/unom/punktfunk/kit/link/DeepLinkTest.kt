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
 * **The cross-language contract.** `clients/shared/deeplink-vectors.json` is consumed verbatim by
 * the Rust, Swift and Kotlin suites, so the three parsers cannot drift into three different
 * security postures — a URL that Rust refuses as a control-character smuggle must not quietly
 * parse here. Any new case belongs in that file, not in this one.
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
    fun everySharedVectorAgrees() {
        val cases = vectors.getJSONArray("cases").objects()
        assertTrue("the vector file is the contract; keep it rich", cases.size > 20)
        val rollover = vectors.getJSONArray("rollover").objects()
        assertTrue("the rollover cases are part of the contract", rollover.size >= 7)
        for (case in cases + rollover) {
            val name = case.getString("name")
            val result = DeepLinks.parse(case.getString("url"))
            if (case.has("error")) {
                val refusal = result as? DeepLinkResult.Refused
                    ?: throw AssertionError("$name: expected ${case.getString("error")}, parsed ok")
                assertEquals(name, case.getString("error"), refusal.error.code)
                assertTrue("$name: a refusal must be explainable", refusal.message() is Say.Msg)
                continue
            }
            val link = (result as? DeepLinkResult.Parsed)?.link
                ?: throw AssertionError("$name: refused, expected a parse — $result")
            val want = case.getJSONObject("expect")
            assertEquals(name, want.getString("route"), link.route.word)
            assertEquals(name, want.getString("host_ref"), link.hostRef)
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
            if (case.has("emit")) assertEquals("$name emit", case.getString("emit"), link.toUrl())
        }
    }

    @Test
    fun everyInviteVectorAgrees() {
        val cases = vectors.getJSONArray("invite").objects()
        assertTrue("the invite cases are part of the contract", cases.size >= 33)
        for (case in cases) {
            val name = case.getString("name")
            val result = DeepLinks.parse(case.getString("url"))
            if (case.has("error")) {
                val refusal = result as? DeepLinkResult.Refused ?: throw AssertionError("$name: parsed")
                assertEquals(name, case.getString("error"), refusal.error.code)
                assertTrue("$name: a refusal must be explainable", refusal.message() is Say.Msg)
                continue
            }
            val link = (result as? DeepLinkResult.Parsed)?.link ?: throw AssertionError("$name: refused, $result")
            val want = case.getJSONObject("expect")
            assertEquals(name, want.getString("route"), link.route.word)
            assertEquals("$name code", want.getString("code"), link.invite?.code)
            assertEquals("$name server", want.getString("server"), link.invite?.server)
            assertEquals("$name pq", want.getString("pq"), link.pq)
            assertEquals("$name pq", want.getString("pq"), link.invite?.pq)
            assertEquals("$name name", want.optStringOrNull("name"), link.name)
            // A join doesn't prove a P-256 certificate, so no link files anything under one.
            assertNull("$name fp", link.fp)
            assertFalse("$name says the code", link.invite!!.code in "$result")
            if (case.has("emit")) assertEquals("$name emit", case.getString("emit"), link.toUrl())
        }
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

    @Test
    fun anInvitesWebAddressReadsAsItsAppLink() {
        val rest = "7K2M9QXR4TB6WCNP7K2M9QXR4TB6WCNP?server=invite.punktfunk.unom.io&pq=${"ab".repeat(32)}&name=Desk%20PC"
        val app = DeepLinks.parse("punktfunk://invite/$rest")
        assertTrue(app is DeepLinkResult.Parsed)
        val pages = listOf(
            "punktfunk.unom.io/invite",
            "punktfunk.unom.io/de/invite",
            "Punktfunk.unom.io/en/invite",
            // The intent filter matches a page with a query too, so the app is opened for it.
            "punktfunk.unom.io/invite?via=chat",
        )
        for (page in pages) {
            assertEquals(page, app, DeepLinks.parse("https://$page#$rest"))
        }
        for (page in listOf(
            "evil.example/invite",
            "punktfunk.unom.io.evil.example/invite",
            "punktfunk.unom.io@evil.example/invite",
            "punktfunk.unom.io:8443/invite",
            "punktfunk.unom.io/",
            "punktfunk.unom.io/invite/",
            "punktfunk.unom.io/invites",
            "punktfunk.unom.io/legal/invite",
            "punktfunk.unom.io/invites?x=1",
            "evil.example/?punktfunk.unom.io/invite",
        )) {
            val refused = DeepLinks.parse("https://$page#$rest")
            assertEquals(page, DeepLinkResult.Refused(LinkError.NOT_OUR_SCHEME), refused)
        }
        assertEquals(
            DeepLinkResult.Refused(LinkError.NOT_OUR_SCHEME),
            DeepLinks.parse("http://punktfunk.unom.io/invite#$rest"),
        )
        // The fragment is the invite's part alone: it names no other route, and it must be there.
        for (url in listOf("https://punktfunk.unom.io/invite", "https://punktfunk.unom.io/invite#../connect/desk")) {
            assertEquals(url, DeepLinkResult.Refused(LinkError.INCOMPLETE_INVITE), DeepLinks.parse(url))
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

    private fun resolve(url: String) =
        DeepLinks.resolveHost((DeepLinks.parse(url) as DeepLinkResult.Parsed).link, hosts)

    /** A typed address is stored bare: no brackets, and a pasted port wins over the field. */
    @Test
    fun aTypedHostIsStoredBare() {
        assertEquals("200:abcd::1" to 9777, DeepLinks.typedHost("[200:abcd::1]", 9777))
        assertEquals("200:abcd::1" to 9800, DeepLinks.typedHost("[200:abcd::1]:9800", 9777))
        assertEquals("200:abcd::1" to 9777, DeepLinks.typedHost("200:abcd::1", 9777))
        assertEquals("fd00::9777" to 9800, DeepLinks.typedHost("fd00::9777", 9800))
        assertEquals("desk.lan" to 9800, DeepLinks.typedHost(" desk.lan:9800 ", 9777))
        assertEquals("192.168.1.9" to 9801, DeepLinks.typedHost("192.168.1.9", 9801))
        // What reads as no host stays as typed, for the form to refuse.
        assertEquals("[::1" to 9777, DeepLinks.typedHost("[::1", 9777))
    }

    @Test
    fun idBeatsNameBeatsAddress() {
        assertEquals(desk, (resolve("punktfunk://connect/${desk.id}") as HostResolution.Record).host)
        assertEquals(desk, (resolve("punktfunk://connect/desk") as HostResolution.Record).host)
        assertEquals(desk, (resolve("punktfunk://connect/192.168.1.50") as HostResolution.Record).host)
        assertEquals(
            desk,
            (resolve("punktfunk://connect/192.168.1.50:9777") as HostResolution.Record).host,
        )
        // Two hosts answer to "Couch" — refuse with a notice, never pick one.
        assertEquals(HostResolution.Ambiguous, resolve("punktfunk://connect/couch"))
    }

    /**
     * The record id is a UUID nothing can guess; a display name ("Gaming PC") and a LAN address are
     * guesses any web page can make. So the id — and only the id — is the silent one-click dial;
     * everything else that finds a saved host stops at [HostResolution.Confirm].
     */
    @Test
    fun onlyTheRecordIdDialsWithoutAsking() {
        assertEquals(HostResolution.Known(desk), resolve("punktfunk://connect/${desk.id}"))
        assertEquals(HostResolution.Confirm(desk), resolve("punktfunk://connect/desk"))
        assertEquals(HostResolution.Confirm(desk), resolve("punktfunk://connect/DESK"))
        assertEquals(HostResolution.Confirm(desk), resolve("punktfunk://connect/192.168.1.50"))
        assertEquals(HostResolution.Confirm(desk), resolve("punktfunk://connect/192.168.1.50:9777"))
        // …including the `host=` recovery path, as `resolveHost`'s doc says.
        assertEquals(
            HostResolution.Confirm(desk),
            resolve("punktfunk://connect/00000000-0000-4000-8000-000000000000?host=192.168.1.50"),
        )
        // A launch id doesn't buy a name any authority it didn't have.
        assertEquals(
            HostResolution.Confirm(desk),
            resolve("punktfunk://connect/desk?launch=steam:570"),
        )
    }

    @Test
    fun aStaleIdRecoversThroughTheHostParameter() {
        val stale = "00000000-0000-4000-8000-000000000000"
        assertEquals(
            desk,
            (resolve("punktfunk://connect/$stale?host=192.168.1.50") as HostResolution.Record).host,
        )
        // …but a stale id is NOT a hostname: dialing "00000000-…" would be a confusing dead end
        // rather than the recovery the grammar specifies.
        assertEquals(HostResolution.Unresolvable, resolve("punktfunk://connect/$stale"))
        // Neither is the host's own id: 32 hex digits, no dashes.
        val hostId = "0123456789abcdef0123456789abcdef"
        assertEquals(
            HostResolution.Unknown("203.0.113.5", DeepLinks.DEFAULT_PORT, null, null),
            resolve("punktfunk://connect/$hostId?host=203.0.113.5"),
        )
        assertEquals(HostResolution.Unresolvable, resolve("punktfunk://connect/$hostId"))
        // Neither is a display name that can't be an address.
        assertEquals(HostResolution.Unresolvable, resolve("punktfunk://connect/Basement%20PC"))
    }

    /** Both OS installs of a dual-boot box at one address: the link's `fp` picks its own record. */
    @Test
    fun aLinksPinPicksItsOwnOsAtASharedAddress() {
        val linuxFp = "b".repeat(64)
        val third = "c".repeat(64)
        val linux = host("Desk (Linux)", "192.168.1.50", "66666666-7777-4888-8999-bbbbbbbbbbbb", linuxFp)
        val both = listOf(desk, linux)
        fun r(url: String) = DeepLinks.resolveHost((DeepLinks.parse(url) as DeepLinkResult.Parsed).link, both)
        assertEquals(HostResolution.Confirm(desk), r("punktfunk://connect/192.168.1.50?fp=$fp"))
        assertEquals(HostResolution.Confirm(linux), r("punktfunk://connect/192.168.1.50?fp=$linuxFp"))
        // A pin nobody holds is a new host — the sheet, never the neighbour.
        assertEquals(
            HostResolution.Unknown("192.168.1.50", DeepLinks.DEFAULT_PORT, null, third),
            r("punktfunk://connect/192.168.1.50?fp=$third"),
        )
    }

    @Test
    fun anUnknownHostBecomesTheConfirmationSheetsInput() {
        val r = resolve("punktfunk://connect/10.0.0.9:7000?name=Studio&fp=$fp")
        assertEquals(HostResolution.Unknown("10.0.0.9", 7000, "Studio", fp), r)
        // An mDNS/DNS name we've never saved is offered the same way — the sheet, never a connect.
        assertEquals(
            HostResolution.Unknown("nas.local", DeepLinks.DEFAULT_PORT, null, null),
            resolve("punktfunk://connect/nas.local"),
        )
    }

    @Test
    fun aPinThatContradictsTheStoredOneIsTheLinkLying() {
        fun link(url: String) = (DeepLinks.parse(url) as DeepLinkResult.Parsed).link
        assertTrue(link("punktfunk://connect/desk?fp=${"b".repeat(64)}").pinConflict(desk))
        assertFalse(link("punktfunk://connect/desk?fp=$fp").pinConflict(desk))
        // No pin stored (an address-only record) → nothing to contradict; the trust flow runs.
        assertFalse(link("punktfunk://connect/desk?fp=${"b".repeat(64)}").pinConflict(hosts[1]))
    }

    /** The ML-DSA-87 pin is held to the same rule as the name: a link that contradicts it lies. */
    @Test
    fun aPqThatContradictsTheStoredOneIsTheLinkLying() {
        fun link(url: String) = (DeepLinks.parse(url) as DeepLinkResult.Parsed).link
        val pq = "d".repeat(64)
        val rolled = desk.copy(pqPin = pq)
        assertTrue(link("punktfunk://connect/desk?pq=${"e".repeat(64)}").pinConflict(rolled))
        assertTrue(link("punktfunk://connect/desk?pq=${"E".repeat(64)}").pinConflict(rolled))
        assertFalse(link("punktfunk://connect/desk?pq=${pq.uppercase()}").pinConflict(rolled))
        assertFalse(link("punktfunk://connect/desk?fp=$fp&pq=$pq").pinConflict(rolled))
        // Either half contradicting is enough.
        assertTrue(link("punktfunk://connect/desk?fp=${"b".repeat(64)}&pq=$pq").pinConflict(rolled))
        // No ML-DSA-87 pin saved yet (the host is not rolled over) → nothing to contradict.
        assertFalse(link("punktfunk://connect/desk?pq=${"e".repeat(64)}").pinConflict(desk))
    }

    @Test
    fun aRolledOverHostEmitsItsPqAfterTheFingerprint() {
        val pq = "d".repeat(64)
        val link = DeepLinks.forHost(desk.copy(pqPin = pq))
        assertEquals(pq, link.pq)
        assertTrue(link.toUrl().contains("?fp=$fp&pq=$pq&host="))
        assertEquals(link, (DeepLinks.parse(link.toUrl()) as DeepLinkResult.Parsed).link)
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
        assertEquals(link, (DeepLinks.parse(url) as DeepLinkResult.Parsed).link)

        // Names with spaces and non-ASCII survive the round trip.
        val labelled = DeepLink(hostRef = "Wohnzimmer PC", name = "Büro · Mac")
        assertTrue(labelled.toUrl().startsWith("punktfunk://connect/Wohnzimmer%20PC?"))
        assertEquals(labelled, (DeepLinks.parse(labelled.toUrl()) as DeepLinkResult.Parsed).link)

        // An emitted IPv6 host parameter comes back bracketed, so it parses again.
        val v6 = DeepLink(hostRef = "x", host = "::1" to 1234)
        assertEquals(v6.host, (DeepLinks.parse(v6.toUrl()) as DeepLinkResult.Parsed).link.host)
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
        assertTrue(DeepLinks.parse(link.toUrl()) is DeepLinkResult.Parsed)
    }

    private fun host(name: String, addr: String, id: String, fp: String) =
        KnownHost(addr, DeepLinks.DEFAULT_PORT, name, fp, paired = true, id = id)
}
