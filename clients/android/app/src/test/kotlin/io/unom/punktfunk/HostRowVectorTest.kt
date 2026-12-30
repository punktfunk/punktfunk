package io.unom.punktfunk

import io.unom.punktfunk.console.ConsoleJson
import io.unom.punktfunk.kit.ProfilePick
import io.unom.punktfunk.kit.discovery.DiscoveredHost
import io.unom.punktfunk.kit.discovery.HostAddr
import io.unom.punktfunk.kit.library.RunningGame
import io.unom.punktfunk.kit.nameOrder
import io.unom.punktfunk.kit.security.KnownHost
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * `clients/shared/host-row-vectors.json` against [ConsoleJson.hostRows] — the rows the Swift and
 * desktop producers send too, so a player moving between devices finds one carousel.
 */
class HostRowVectorTest {
    private val vectors: JSONObject by lazy {
        // Gradle runs unit tests with the module dir as cwd (clients/android/app).
        val file = File("../../shared/host-row-vectors.json")
        assertTrue("the shared vector file must be reachable at ${file.absolutePath}", file.isFile)
        JSONObject(file.readText())
    }

    private fun JSONArray.strings() = List(length()) { getString(it) }
    private fun JSONObject.optIntOrNull(k: String) = if (isNull(k)) null else getInt(k)
    private fun JSONObject.optLongOrNull(k: String) = if (isNull(k)) null else getLong(k)

    /** The fields a row may leave out, as the Rust model reads the gap. */
    private val defaults = mapOf<String, Any>(
        "id" to JSONObject.NULL, "clipboard_sync" to false, "keep_addr" to false,
        "auto_wake_off" to false, "game_presets" to JSONObject(), "profile" to JSONObject.NULL,
        "local" to false, "addrs" to JSONArray(),
    )

    /** [k] of a written row as the vector spells it: a preset chip by its id. */
    private fun JSONObject.field(k: String): Any = when (k) {
        "pin", "bound_preset" -> optJSONObject(k)?.getString("id") ?: JSONObject.NULL
        else -> if (has(k)) get(k) else defaults.getValue(k)
    }

    /** One JSON value, whatever the key order or number spelling. */
    private fun same(a: Any?, b: Any?): Boolean = when {
        a is JSONObject && b is JSONObject -> a.length() == b.length() &&
            a.keys().asSequence().all { b.has(it) && same(a.get(it), b.get(it)) }
        a is JSONArray && b is JSONArray -> a.length() == b.length() &&
            (0 until a.length()).all { same(a.get(it), b.get(it)) }
        a is Number && b is Number -> a.toDouble() == b.toDouble()
        else -> a == b
    }

    /**
     * Every field a row builder derives is compared. A case that names this device's own host is
     * the desktop's: this client never runs one.
     */
    @Test
    fun everySharedVectorAgrees() {
        val cases = vectors.getJSONArray("cases")
        for (i in 0 until cases.length()) {
            val case = cases.getJSONObject(i)
            if (!case.isNull("here")) continue
            val name = case.getString("name")
            val saved = case.getJSONArray("saved").let { a ->
                List(a.length()) { a.getJSONObject(it) }.map {
                    val picks = it.getJSONObject("game_presets")
                    KnownHost(
                        address = it.getString("addr"),
                        port = it.getInt("port"),
                        name = it.getString("name"),
                        fpHex = it.getString("fp"),
                        paired = it.getBoolean("paired"),
                        mac = it.getJSONArray("mac").strings(),
                        os = it.getString("os"),
                        mgmtPort = it.optIntOrNull("mgmt_port"),
                        id = it.getString("id"),
                        clipboardSync = it.getBoolean("clipboard"),
                        presetId = if (it.isNull("preset")) null else it.getString("preset"),
                        pinnedPresetIds = it.getJSONArray("pins").strings(),
                        gamePresets = picks.keys().asSequence().associateWith(picks::getString),
                        addedAt = it.optLongOrNull("added"),
                        lastUsed = it.optLongOrNull("last_used"),
                        asProfile = it.optJSONObject("profile")?.let { p ->
                            ProfilePick(p.getString("id"), p.optString("display_name"), p.optBoolean("remember"))
                        },
                        keepAddress = it.getBoolean("keep_addr"),
                        addedAddresses = it.getJSONArray("added_addrs").let { given ->
                            List(given.length()) { i -> given.getJSONObject(i) }
                                .map { a -> HostAddr(a.getString("addr"), a.getInt("port")) }
                        },
                    )
                }
            }
            val discovered = case.getJSONArray("discovered").let { a ->
                List(a.length()) { a.getJSONObject(it) }.map {
                    DiscoveredHost(
                        key = it.getString("name"),
                        name = it.getString("name"),
                        host = it.getString("addr"),
                        port = it.getInt("port"),
                        fingerprint = it.getString("fp"),
                        os = it.getString("os"),
                        mgmtPort = it.optIntOrNull("mgmt_port"),
                    )
                }
            }
            val presets = case.getJSONArray("presets").strings().map { StreamPreset(id = it, name = it) }
            // The store hands its records over by name; the added stamps restore store order.
            val rows = JSONArray(
                ConsoleJson.hostRows(
                    saved.sortedWith(nameOrder { it.name }),
                    discovered,
                    case.getJSONArray("online").strings().toSet(),
                    presets,
                    case.getBoolean("auto_wake"),
                ),
            )
            val want = case.getJSONArray("rows")
            assertEquals("$name row count", want.length(), rows.length())
            for (r in 0 until want.length()) {
                val w = want.getJSONObject(r)
                val got = rows.getJSONObject(r)
                val at = "$name row $r"
                for (k in w.keys()) {
                    val written = got.field(k)
                    assertTrue("$at $k: $written, not ${w.get(k)}", same(w.get(k), written))
                }
            }
        }
    }

    /** A preset chip carries the host screen it pins, for the console's card under that preset. */
    @Test
    fun aPresetChipCarriesItsHostScreen() {
        val couch = StreamPreset("couch", "Couch", overrides = SettingsOverlay(hostScreen = "second"))
        val desk = KnownHost(
            "10.0.0.2", 9777, "Desk", "ab12", paired = true,
            presetId = "couch", pinnedPresetIds = listOf("couch"),
        )
        val rows = JSONArray(ConsoleJson.hostRows(listOf(desk), emptyList(), emptySet(), listOf(couch), true))
        assertEquals("second", rows.getJSONObject(0).getJSONObject("bound_preset").getString("host_screen"))
        assertEquals("second", rows.getJSONObject(1).getJSONObject("pin").getString("host_screen"))
    }

    /** A host no sweep has asked says so, and is not called asleep. */
    @Test
    fun aHostNotYetAskedSaysUnasked() {
        val desk = KnownHost("10.0.0.2", 9777, "Desk", "ab12", paired = true, mac = listOf("aa:bb:cc:dd:ee:ff"))
        val row = JSONArray(
            ConsoleJson.hostRows(listOf(desk), emptyList(), emptySet(), emptyList(), true, asked = emptySet()),
        ).getJSONObject(0)
        assertEquals(true, row.getBoolean("unasked"))
        assertEquals(false, row.getBoolean("can_wake"))
    }

    /** The game this device left running rides the host's row and its pinned card's. */
    @Test
    fun aRowNamesTheGameThisDeviceCanResume() {
        val desk = KnownHost(
            "10.0.0.2", 9777, "Desk", "ab12", paired = true, pinnedPresetIds = listOf("couch"),
        )
        fun rows(vararg up: RunningGame) = JSONArray(
            ConsoleJson.hostRows(
                listOf(desk), emptyList(), emptySet(), listOf(StreamPreset("couch", "Couch")), true,
                running = mapOf("ab12" to up.toList()),
            ),
        )
        val other = RunningGame("steam:1", "Other", "running")
        val mine = rows(other, RunningGame("steam:2", "Mine", "running", endable = true))
        for (i in 0..1) {
            assertEquals("Other", mine.getJSONObject(i).getString("running"))
            assertEquals("steam:2", mine.getJSONObject(i).getJSONObject("resume").getString("id"))
        }
        assertTrue(rows(other).getJSONObject(0).isNull("resume"))
    }
}
