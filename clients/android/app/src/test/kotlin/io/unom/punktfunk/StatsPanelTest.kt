package io.unom.punktfunk

import io.unom.punktfunk.StatsPanel.Key
import io.unom.punktfunk.StatsPanel.Kind
import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The encoded panels of `clients/shared/stats-panel-vectors.json` by name, as the core wrote them. */
internal fun statsPanelVectors(): Map<String, String> {
    // Gradle runs unit tests with the module dir as cwd (clients/android/app).
    val file = File("../../shared/stats-panel-vectors.json")
    assertTrue("the shared vector file must be reachable at ${file.absolutePath}", file.isFile)
    val cases = JSONObject(file.readText()).getJSONArray("cases")
    return (0 until cases.length()).map(cases::getJSONObject).associate { case ->
        val lines = case.getJSONArray("lines")
        case.getString("name") to (0 until lines.length()).joinToString("") { lines.getString(it) + "\n" }
    }
}

/** The wire between the core's `hud::encode_panel` and the overlay. */
class StatsPanelTest {
    private val vectors = statsPanelVectors()

    private fun grid(name: String) = decodeStatsPanel(vectors.getValue(name)) as StatsPanel.Grid

    @Test
    fun compactIsAChip() {
        assertEquals(
            StatsPanel.Chip(
                listOf("player 2", "118 fps", "48.2 Mb/s", "decode 2.0 ms", "lost 2.5%", "TV"),
                StatsPanel.Battery(18, low = true),
                listOf(HudLine(3, "weak network")),
            ),
            decodeStatsPanel(vectors.getValue("compact")),
        )
    }

    /** Every record lands under the one it belongs to, in every size and vocabulary. */
    @Test
    fun aGridHoldsWhatTheCoreWrote() {
        val normal = grid("normal-standard")
        assertEquals("player 2", normal.player)
        assertEquals("2560×1440 · 120 Hz", normal.mode)
        assertEquals(listOf("HEVC 10-bit", "HDR", "native-vulkan"), normal.facts)
        assertEquals("TV", normal.preset)
        assertEquals(
            listOf(listOf("Frames" to "fps"), listOf("Latency" to "ms · avg"), listOf("Link" to "")),
            normal.columns.map { column -> column.map { it.title to it.note } },
        )
        assertTrue(normal.columns.flatten().all { it.chart == null })
        val link = normal.columns[2].single().rows
        assertEquals(StatsPanel.Row("bitrate", "48.2", "Mb/s"), link[0])
        assertEquals(StatsPanel.Row("lost", "2.5", "%", role = 3), link[1])

        val detailed = grid("detailed-advanced")
        assertEquals(listOf("Frames", "Host load"), detailed.columns[0].map { it.title })
        assertEquals(
            StatsPanel.Chart(
                Kind.FRAMES, 120f,
                listOf(
                    StatsPanel.Series(Key.RECEIVED, listOf(118f, 118f, 118f)),
                    StatsPanel.Series(Key.PRESENTED, listOf(null, 117f, 117f)),
                ),
            ),
            detailed.columns[0][0].chart,
        )
        val latency = detailed.columns[1].single()
        assertEquals(listOf(Key.HOST, Key.NETWORK, Key.DECODE, Key.DISPLAY), latency.chart?.series?.map { it.key })
        assertEquals(listOf(null, Key.HOST, Key.NETWORK, Key.DECODE, Key.DISPLAY), latency.rows.map { it.key })
        assertEquals(
            listOf("queue" to "0.6", "encode" to "1.8", "xfer" to "0.2", "pace" to "0.5"),
            latency.rows[1].pairs,
        )
        assertNull(detailed.columns[2][1].chart)
        assertEquals(listOf(HudLine(3, "weak network"), HudLine(2, "present: mailbox")), detailed.notes)
    }

    @Test
    fun whatThisBuildDoesNotKnowIsSkipped() {
        val panel = decodeStatsPanel(
            "grid\tlater\nmode\t1\nglow\t9\ncolumn\nsection\tA\tb\tlater\nchart\tstack\t12\tlater\n" +
                "series\thost_network\t1 2\nseries\tmoon\t3 4\nrow\t0\thost_network\thost+network\t2\tms\tlater\n" +
                "row\t0\tmoon\tm\t4\t\nsection\tB\t\nchart\tspiral\t3\nseries\tgpu\t1\ncolumn\ncolumn\n",
        ) as StatsPanel.Grid
        val (a, b) = panel.columns[0]
        assertEquals(listOf(StatsPanel.Series(Key.HOST_NETWORK, listOf(1f, 2f))), a.chart?.series)
        assertEquals(StatsPanel.Row("host+network", "2", "ms", Key.HOST_NETWORK), a.rows[0])
        assertEquals(StatsPanel.Row("m", "4"), a.rows[1])
        assertNull(b.chart)
    }

    @Test
    fun aBrokenTextIsNoPanel() {
        val whole = vectors.getValue("detailed-advanced")
        val broken = listOf(
            null, "", "\n", "pie\n", "grid\n", "grid\nmode\t1\ncolumn\n",
            whole.replace("mode\t", "mode "), whole.replace("battery\t18", "battery\tfull"),
            whole.replace("chart\tframes\t120", "chart\tframes"), whole.replace("row\t0", "row"),
        )
        for (text in broken) assertNull("$text", decodeStatsPanel(text))
        // Cut anywhere, it is a panel or none, never a crash.
        for (end in whole.indices) decodeStatsPanel(whole.substring(0, end))
    }
}
