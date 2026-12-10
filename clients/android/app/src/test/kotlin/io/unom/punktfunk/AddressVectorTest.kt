package io.unom.punktfunk

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import io.unom.punktfunk.kit.discovery.DiscoveredHost
import io.unom.punktfunk.kit.discovery.HostAddr
import io.unom.punktfunk.kit.discovery.Presence
import io.unom.punktfunk.kit.security.AddressRow
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.kit.security.KnownHostStore
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * `clients/shared/address-vectors.json` against the Android client's rules for a host's
 * addresses: where a paired host is asked ([Presence.rounds]), what a move, a given address and
 * an edit leave behind, and how a typed address, a card with no pin that answers and a pairing
 * end in one card per host — the same rows the Rust `trust::hosts` / `trust::probe` and the
 * Apple client run. The store keeps no order, so cards compare as a set.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36]) // Robolectric has no SDK 37 image yet; the app targets 37
class AddressVectorTest {
    private val context: Context get() = ApplicationProvider.getApplicationContext()

    private val vectors: JSONObject by lazy {
        // Gradle runs unit tests with the module dir as cwd (clients/android/app).
        val file = File("../../shared/address-vectors.json")
        assertTrue("the shared vector file must be reachable at ${file.absolutePath}", file.isFile)
        JSONObject(file.readText())
    }

    private fun JSONArray.objects() = List(length()) { getJSONObject(it) }

    private fun cases(section: String, atLeast: Int): List<JSONObject> =
        vectors.getJSONArray(section).objects().also {
            assertTrue("the vector file is the contract", it.size >= atLeast)
        }

    private fun addr(v: JSONObject?): HostAddr? = v?.let { HostAddr(it.getString("addr"), it.getInt("port")) }

    /** A card as the vectors write one, and as a record holds one. A `null` pin is not compared. */
    private data class Card(val fp: String?, val at: HostAddr, val added: List<HostAddr>, val left: List<String>)

    private fun card(v: JSONObject, withFp: Boolean) = Card(
        fp = if (withFp) v.getString("fp") else null,
        at = addr(v)!!,
        added = v.getJSONArray("added").objects().map { addr(it)!! },
        left = v.getJSONArray("left").let { a -> List(a.length()) { a.getString(it) } },
    )

    private fun card(h: KnownHost, withFp: Boolean) =
        Card(h.fpHex.takeIf { withFp }, HostAddr(h.address, h.port), h.addedAddresses, h.prevAddresses)

    /** A host as the vectors write one. A host with no `fp` key is paired. */
    private fun host(v: JSONObject): KnownHost = card(v, withFp = false).let { c ->
        val fp = v.optString("fp", "ab12")
        KnownHost(
            c.at.address, c.at.port, name = c.at.address, fpHex = fp, paired = fp.isNotEmpty(),
            keepAddress = v.optBoolean("keep"), addedAddresses = c.added, prevAddresses = c.left,
        )
    }

    /** A store holding exactly the case's saved cards. */
    private fun store(case: JSONObject): KnownHostStore = KnownHostStore(context).also { store ->
        store.all().forEach(store::remove)
        case.getJSONArray("saved").objects().map(::host).forEach(store::save)
    }

    private fun assertCards(case: JSONObject, store: KnownHostStore) = assertEquals(
        case.getString("name"),
        case.getJSONArray("expect").objects().map { card(it, withFp = true) }.toSet(),
        store.all().map { card(it, withFp = true) }.toSet(),
    )

    @Test
    fun everySharedPickAgrees() {
        for (c in cases("pick", 10)) {
            val h = host(c.getJSONObject("host"))
            val live = addr(c.optJSONObject("advert"))
                ?.let { DiscoveredHost(key = "id", name = "Desk", host = it.address, port = it.port, fingerprint = h.fpHex) }
            val answers = c.getJSONArray("answers").objects().map { addr(it)!! }
            val found = Presence.rounds(h, live).firstNotNullOfOrNull { round -> round.firstOrNull { it in answers } }
            assertEquals(c.getString("name"), addr(c.optJSONObject("expect")), found)
        }
    }

    @Test
    fun everySharedMoveGiveAndEditAgrees() {
        val ops: List<Triple<String, String, (KnownHost, HostAddr) -> KnownHost>> = listOf(
            Triple("move", "to") { h, a -> h.movedTo(a.address, a.port) },
            Triple("give", "give") { h, a -> h.withAddress(a.address, a.port) },
            Triple("edit", "to") { h, a -> h.retyped(a.address, a.port) },
        )
        for ((section, key, op) in ops) {
            for (c in cases(section, 4)) {
                val got = op(host(c.getJSONObject("host")), addr(c.getJSONObject(key))!!)
                assertEquals(c.getString("name"), card(c.getJSONObject("expect"), false), card(got, false))
            }
        }
    }

    /** The lines of a host's Addresses list, and what a typed address does to the host. */
    @Test
    fun everySharedAddressListAgrees() {
        for (c in cases("list", 3)) {
            val want = c.getJSONArray("expect").objects().map {
                it.getString("text") to AddressRow(
                    it.getString("addr"), it.getInt("port"), it.getBoolean("in_use"), it.getBoolean("added"),
                )
            }
            val got = host(c.getJSONObject("host")).addressRows().map { it.text to it }
            assertEquals(c.getString("name"), want, got)
        }
        // A typed address: a paired host keeps it and stays, one with no pin moves there.
        val paired = host(cases("list", 3)[0].getJSONObject("host")).given("100.64.0.9", 9777)
        assertEquals("192.168.1.50", paired.address)
        assertEquals(true, paired.isAdded("100.64.0.9", 9777))
        val moved = paired.copy(fpHex = "").given("192.168.1.60", 9778)
        assertEquals(HostAddr("192.168.1.60", 9778), HostAddr(moved.address, moved.port))
        assertEquals(false, "192.168.1.50" in moved.prevAddresses)
    }

    /** A typed address: a saved host's pin joins it to that host, anything else is a new card. */
    @Test
    fun everySharedTypedAddressAgrees() {
        for (c in cases("typed", 7)) {
            val store = store(c)
            val typed = addr(c.getJSONObject("typed"))!!
            val joined = c.getString("answered").takeIf { it.isNotEmpty() }
                ?.let { store.join(it, typed.address, typed.port) }
            if (joined == null) {
                // As the console saves a typed host: its address is the player's.
                store.save(KnownHost(typed.address, typed.port, typed.address, "", false, addedAddresses = listOf(typed)))
            }
            assertEquals(c.getString("name"), c.getBoolean("joined"), joined != null)
            assertCards(c, store)
        }
    }

    @Test
    fun everySharedFoldAndPairingAgrees() {
        for (c in cases("fold", 3)) {
            val store = store(c)
            val at = addr(c.getJSONObject("at"))!!
            store.foldAnswered(c.getString("answered"), at.address, at.port, moveThere = !c.getBoolean("host_up"))
            assertCards(c, store)
        }
        for (c in cases("pair", 4)) {
            val store = store(c)
            val at = addr(c.getJSONObject("at"))!!
            store.trust(at.address, at.port, at.address, c.getString("pin"), paired = true)
            assertCards(c, store)
        }
    }
}
