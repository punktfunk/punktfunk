package io.unom.punktfunk

/**
 * The statistics overlay as the core lays it out: a [Chip] at Compact, a [Grid] at Normal and
 * Detailed. Every word and number is ready to draw. A role is [HudLine.role]'s code.
 */
internal sealed interface StatsPanel {
    /** Set only while this device runs on its battery. */
    val battery: Battery?

    /** Whole sentences, such as a warning. */
    val notes: List<HudLine>

    data class Chip(
        val fields: List<String>,
        override val battery: Battery? = null,
        override val notes: List<HudLine> = emptyList(),
    ) : StatsPanel

    /** [columns] are three, left to right: frames, latency, link. A column can be empty. */
    data class Grid(
        val player: String?,
        val mode: String,
        val facts: List<String>,
        val preset: String?,
        override val battery: Battery?,
        val columns: List<List<Section>>,
        override val notes: List<HudLine> = emptyList(),
    ) : StatsPanel

    data class Battery(val percent: Int, val low: Boolean)

    /** [note] follows the title: the unit its rows share, or what the figures are. */
    data class Section(val title: String, val note: String, val chart: Chart?, val rows: List<Row>)

    /** [key] is the series of the section's chart that this row names, [pairs] the figures under it. */
    data class Row(
        val label: String,
        val value: String,
        val unit: String = "",
        val key: Key? = null,
        val role: Int = 0,
        val pairs: List<Pair<String, String>> = emptyList(),
    )

    /** [top] is the value at the chart's upper edge. A stack's first series is the lowest. */
    data class Chart(val kind: Kind, val top: Float, val series: List<Series>)

    /** One point a second, the newest last. `null` = not measured in that second. */
    data class Series(val key: Key, val points: List<Float?>)

    enum class Kind { FRAMES, STACK, LINK, LOAD }

    enum class Key {
        RECEIVED, PRESENTED, HOST, NETWORK, HOST_NETWORK, DECODE, DISPLAY, BITRATE, TARGET, LOST, GPU, CPU,
    }
}

/** The most points a chart draws, one a second. */
internal const val CHART_SPAN_S = 60

/**
 * The records `nativeVideoStatsPanel` returns, whose format is the comment of `hud::encode_panel`
 * in the core. A record, a chart kind, a key and a field this build does not know are skipped. A
 * text that breaks the format is no panel.
 */
internal fun decodeStatsPanel(encoded: String?): StatsPanel? = runCatching {
    val records = encoded.orEmpty().lines().map { it.split('\t') }
    fun texts(tag: String) = records.filter { it[0] == tag }.map { it[1] }
    val battery = records.find { it[0] == "battery" }?.let { StatsPanel.Battery(it[1].toInt(), it[2] == "1") }
    val notes = records.filter { it[0] == "note" }.map { HudLine(it[1].toInt(), it[2]) }
    when (records[0][0]) {
        "chip" -> StatsPanel.Chip(texts("field"), battery, notes)
        "grid" -> StatsPanel.Grid(
            player = texts("player").firstOrNull(),
            mode = texts("mode").single(),
            facts = texts("fact"),
            preset = texts("preset").firstOrNull(),
            battery = battery,
            columns = records.runs("column").map { it.runs("section").map(::section) }.also { check(it.size == 3) },
            notes = notes,
        )
        else -> null
    }
}.getOrNull()

/** Each [tag] record with the records up to the next one of its kind: what belongs to it. */
private fun List<List<String>>.runs(tag: String): List<List<List<String>>> {
    val starts = indices.filter { this[it][0] == tag }
    return starts.zip(starts.drop(1) + size) { from, to -> subList(from, to) }
}

private fun section(records: List<List<String>>): StatsPanel.Section {
    val chart = records.find { it[0] == "chart" }?.let { chart ->
        StatsPanel.Kind.entries.find { it.name.equals(chart[1], ignoreCase = true) }?.let { kind ->
            val series = records.filter { it[0] == "series" }.mapNotNull { s ->
                val points = s[2].split(' ').map(String::toFloatOrNull)
                key(s[1])?.let { StatsPanel.Series(it, points.takeLast(CHART_SPAN_S)) }
            }
            StatsPanel.Chart(kind, chart[2].toFloat(), series)
        }
    }
    val rows = records.runs("row").map { run ->
        val (_, role, key, label, value) = run[0]
        val pairs = run.filter { it[0] == "pair" }.map { it[1] to it[2] }
        StatsPanel.Row(label, value, run[0][5], key(key), role.toInt(), pairs)
    }
    return StatsPanel.Section(records[0][1], records[0][2], chart, rows)
}

private fun key(name: String) = StatsPanel.Key.entries.find { it.name.equals(name, ignoreCase = true) }
