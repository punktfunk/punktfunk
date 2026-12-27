package io.unom.punktfunk

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.IntrinsicMeasurable
import androidx.compose.ui.layout.IntrinsicMeasureScope
import androidx.compose.ui.layout.LayoutModifier
import androidx.compose.ui.layout.Measurable
import androidx.compose.ui.layout.MeasureScope
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.unom.punktfunk.StatsPanel.Key
import io.unom.punktfunk.StatsPanel.Kind
import io.unom.punktfunk.kit.R
import kotlin.math.ceil
import kotlin.math.roundToInt

/** One overlay line from the shared formatter: [role] 0 primary, 1 detail, 2 muted, 3 warning. */
internal data class HudLine(val role: Int, val text: String)

/** `<role>\t<text>\n` per line, as `nativeVideoStatsLines` returns it. Malformed lines drop. */
internal fun decodeHudLines(encoded: String?): List<HudLine> =
    encoded.orEmpty().lineSequence().mapNotNull { line ->
        val tab = line.indexOf('\t')
        if (tab <= 0) null else HudLine(line.substring(0, tab).toIntOrNull() ?: 0, line.substring(tab + 1))
    }.toList()

/** A cross-client `hud_placement` name as a Compose corner; "" and unknown are top left. */
internal fun hudAlignment(name: String): Alignment = when (name) {
    "topTrailing" -> Alignment.TopEnd
    "bottomLeading" -> Alignment.BottomStart
    "bottomTrailing" -> Alignment.BottomEnd
    else -> Alignment.TopStart
}

/** A line's ink on the companion panel's text page. */
internal fun roleColor(role: Int): Color = when (role) {
    1 -> Color(0xFFB0D0FF)
    2 -> Color(0xFF9AA6B8)
    ROLE_WARN -> Color(0xFFFFD9A0)
    else -> Color.White
}

private const val ROLE_WARN = 3

private fun white(alpha: Float) = Color.White.copy(alpha = alpha)

/** Text by weight: a figure, a word, a caption or a unit. Red is a fault or a low battery. */
private val TEXT = white(0.92f)
private val SECOND = white(0.70f)
private val THIRD = white(0.55f)
private val FAULT = Color(0xFFFF938A)
private val LOW_BATTERY = Color(0xFFED4F47)

private val INSET = 12.dp
private val ROW = 18.dp
private val GAP = 6.dp

/** The least widths of the frames, latency and link columns. A longer language widens them. */
private val NORMAL = listOf(85.dp, 99.dp, 114.dp)
private val DETAILED = listOf(150.dp, 190.dp, 170.dp)

/** Every figure is one width, so a number that changes moves nothing beside it. */
private val FINE = TextStyle(
    fontFamily = Geist, fontSize = 12.sp, lineHeight = 18.sp, letterSpacing = 0.sp, fontFeatureSettings = "tnum",
    lineHeightStyle = LineHeightStyle(LineHeightStyle.Alignment.Center, LineHeightStyle.Trim.None),
)
private val NOTE = FINE.copy(fontSize = 13.sp, fontWeight = FontWeight.Medium)
private val FIELD = FINE.copy(fontSize = 14.sp, fontWeight = FontWeight.Medium, color = TEXT)
private val SENTENCE = FINE.copy(lineHeight = 17.sp)

/**
 * The live statistics in their [corner]: the core's [panel] laid out and painted. The core decides
 * the tier, the vocabulary and every word, number and chart. [scale] is the player's Statistics
 * size. The panel grows and shrinks as one piece, with the system's text size too, because its
 * columns have fixed widths.
 */
@Composable
internal fun StatsOverlay(panel: StatsPanel, corner: Alignment, modifier: Modifier = Modifier, scale: Float = 1f) {
    val screen = LocalDensity.current
    val density = Density(screen.density * screen.fontScale * scale.coerceIn(0.5f, 4f), fontScale = 1f)
    Box(modifier.shrinkToFit()) {
        CompositionLocalProvider(LocalDensity provides density) {
            when (panel) {
                is StatsPanel.Chip -> Capsule(panel, corner)
                is StatsPanel.Grid -> Plate(panel)
            }
        }
    }
}

/** The content at its own size, or drawn smaller as one piece where the screen has less room. */
private fun Modifier.shrinkToFit() = layout { measurable, room ->
    val own = measurable.measure(Constraints())
    val fit = minOf(1f, room.maxWidth.toFloat() / own.width, room.maxHeight.toFloat() / own.height)
    layout((own.width * fit).roundToInt(), (own.height * fit).roundToInt()) {
        own.placeWithLayer(0, 0) {
            scaleX = fit
            scaleY = fit
            transformOrigin = TransformOrigin(0f, 0f)
        }
    }
}

/** What stands behind text over the picture. The edge keeps it readable on a bright one. */
private fun Modifier.plate(shape: Shape) =
    background(Color.Black.copy(alpha = 0.62f), shape).border(1.dp, white(0.22f), shape)

/** Compact, with its sentences on a plate of their own on the side away from the screen's edge. */
@Composable
private fun Capsule(chip: StatsPanel.Chip, corner: Alignment) {
    val capsule: @Composable () -> Unit = {
        Row(
            Modifier.plate(CircleShape).height(34.dp).padding(horizontal = 14.dp),
            horizontalArrangement = Arrangement.spacedBy(GAP),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            chip.fields.forEachIndexed { i, field ->
                if (i > 0) Line("·", FIELD.copy(color = THIRD))
                Line(field, FIELD)
            }
            chip.battery?.let { BatteryFigure(it, Modifier.padding(start = 4.dp)) }
        }
    }
    val right = corner == Alignment.TopEnd || corner == Alignment.BottomEnd
    val bottom = corner == Alignment.BottomStart || corner == Alignment.BottomEnd
    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        horizontalAlignment = if (right) Alignment.End else Alignment.Start,
    ) {
        if (!bottom) capsule()
        if (chip.notes.isNotEmpty()) {
            Column(Modifier.plate(RoundedCornerShape(14.dp)).widthIn(max = 344.dp).padding(INSET, 8.dp)) {
                Sentences(chip.notes)
            }
        }
        if (bottom) capsule()
    }
}

/** Normal and Detailed: the head, three columns of sections, and a foot of sentences. */
@Composable
private fun Plate(grid: StatsPanel.Grid) {
    val detailed = grid.columns.any { sections -> sections.any { it.chart != null } }
    Column(Modifier.plate(RoundedCornerShape(14.dp)).padding(INSET).width(IntrinsicSize.Max)) {
        Head(grid)
        Row(Modifier.fillMaxWidth().underRule(), horizontalArrangement = Arrangement.spacedBy(28.dp)) {
            grid.columns.zip(if (detailed) DETAILED else NORMAL) { sections, least ->
                Column(
                    Modifier.widthIn(min = least).width(IntrinsicSize.Max),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    sections.forEach { Section(it, detailed) }
                }
            }
        }
        if (grid.notes.isNotEmpty()) {
            Column(Modifier.fillMaxWidth().underRule().then(WrapsWithin)) { Sentences(grid.notes) }
        }
    }
}

/** Sets the block off from the one above it with a hairline from one edge of the plate to the other. */
private fun Modifier.underRule() = drawBehind {
    val inset = INSET.toPx()
    drawRect(white(0.12f), Offset(-inset, 8.dp.toPx()), Size(size.width + 2 * inset, 1.dp.toPx()))
}.padding(top = 17.dp)

/** What the stream is, then the preset and the battery at the right end. */
@Composable
private fun Head(grid: StatsPanel.Grid) {
    Row(
        Modifier.fillMaxWidth().height(ROW),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BasicText(
            buildAnnotatedString {
                append(listOfNotNull(grid.player, grid.mode).joinToString(" · "))
                withStyle(SpanStyle(color = SECOND)) { grid.facts.forEach { append(" · $it") } }
            },
            style = NOTE.copy(color = TEXT), softWrap = false, maxLines = 1,
        )
        if (grid.preset != null || grid.battery != null) {
            Row(
                Modifier.padding(start = 28.dp),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                grid.preset?.let { Line(it, FINE.copy(color = THIRD)) }
                grid.battery?.let { BatteryFigure(it) }
            }
        }
    }
}

/**
 * A caption, the chart in Detailed, and the rows. In Detailed a row spans the column and the
 * rows are the chart's legend. In Normal the numbers stand beside their labels.
 */
@Composable
private fun Section(section: StatsPanel.Section, detailed: Boolean) {
    val density = LocalDensity.current
    val measurer = rememberTextMeasurer()
    fun widest(style: TextStyle, words: List<String>) = with(density) {
        (words.maxOfOrNull { measurer.measure(it, style, softWrap = false).size.width } ?: 0).toDp()
    }
    val labels = widest(FINE, section.rows.map { it.label })
    val numbers = widest(NOTE, section.rows.map { roomy(it.value) })
    val units = widest(FINE, section.rows.map { it.unit })
    val label = FINE.copy(color = SECOND)
    Column(Modifier.fillMaxWidth()) {
        BasicText(
            buildAnnotatedString {
                withStyle(SpanStyle(fontWeight = FontWeight.SemiBold)) { append(section.title) }
                if (section.note.isNotEmpty()) append(" · ${section.note}")
            },
            style = FINE.copy(color = THIRD), softWrap = false, maxLines = 1,
        )
        section.chart?.let { chart ->
            Canvas(Modifier.padding(top = 3.dp, bottom = 5.dp).fillMaxWidth().height(34.dp)) { chart(chart) }
        }
        section.rows.forEach { row ->
            Row(
                Modifier.fillMaxWidth().height(ROW),
                horizontalArrangement = Arrangement.spacedBy(GAP),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (detailed) KeyMark(row.key, section.chart)
                Line(row.label, label, if (detailed) Modifier.weight(1f).padding(end = GAP) else Modifier.width(labels))
                val ink = if (row.role == ROLE_WARN) FAULT else TEXT
                Line(row.value, NOTE.copy(color = ink, textAlign = TextAlign.End), Modifier.width(numbers))
                if (units > 0.dp) Line(row.unit, FINE.copy(color = THIRD), Modifier.width(units))
            }
            if (row.pairs.isNotEmpty()) Pairs(row.pairs)
        }
    }
}

/** [value] with three figures before the point: the room its column keeps for a larger one. */
private fun roomy(value: String): String =
    "0".repeat((3 - value.substringBefore('.').count(Char::isDigit)).coerceAtLeast(0)) + value

/** The figures that belong to the row above them, under its label. */
@Composable
private fun Pairs(pairs: List<Pair<String, String>>) {
    FlowRow(
        Modifier.padding(start = 14.dp, bottom = 2.dp).then(WrapsWithin),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        for ((label, value) in pairs) {
            BasicText(
                buildAnnotatedString {
                    append("$label ")
                    withStyle(SpanStyle(color = SECOND, fontWeight = FontWeight.Medium)) { append(value) }
                },
                style = SENTENCE.copy(color = THIRD), softWrap = false, maxLines = 1,
            )
        }
    }
}

@Composable
private fun Sentences(notes: List<HudLine>) {
    notes.forEach { BasicText(it.text, style = SENTENCE.copy(color = if (it.role == ROLE_WARN) FAULT else SECOND)) }
}

/** Text that keeps to one line. */
@Composable
private fun Line(text: String, style: TextStyle, modifier: Modifier = Modifier) =
    BasicText(text, modifier, style, softWrap = false, maxLines = 1)

/** Content that wraps to the width its neighbours give the block, and never widens the block. */
private object WrapsWithin : LayoutModifier {
    override fun MeasureScope.measure(measurable: Measurable, constraints: Constraints) =
        measurable.measure(constraints).run { layout(width, height) { place(0, 0) } }

    override fun IntrinsicMeasureScope.minIntrinsicWidth(measurable: IntrinsicMeasurable, height: Int) = 0
    override fun IntrinsicMeasureScope.maxIntrinsicWidth(measurable: IntrinsicMeasurable, height: Int) = 0
}

/** The charge as a cell of four bars beside its percent. */
@Composable
private fun BatteryFigure(battery: StatsPanel.Battery, modifier: Modifier = Modifier) {
    val ink = if (battery.low) LOW_BATTERY else SECOND
    val spoken = stringResource(R.string.overlay_battery, "${battery.percent}%")
    Row(
        modifier.clearAndSetSemantics { contentDescription = spoken },
        horizontalArrangement = Arrangement.spacedBy(GAP),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Canvas(Modifier.size(19.dp, 9.dp)) {
            val u = 1.dp.toPx()
            val cell = 15.5f
            drawRoundRect(ink, Offset.Zero, Size(cell * u, size.height), CornerRadius(2 * u), Stroke(1.2f * u))
            drawRoundRect(ink, Offset((cell + 1.5f) * u, 2.5f * u), Size(1.8f * u, 4 * u), CornerRadius(0.9f * u))
            val bar = (cell - 3.2f) / 4
            repeat(ceil(battery.percent / 25f).toInt().coerceAtMost(4)) { i ->
                drawRect(ink, Offset((2 + i * bar) * u, 1.6f * u), Size((bar - 0.8f) * u, size.height - 3.2f * u))
            }
        }
        Line("${battery.percent} %", FINE.copy(color = ink))
    }
}

/** The mark that joins a row to its series in [chart]. A row without one keeps the mark's room. */
@Composable
private fun KeyMark(key: Key?, chart: StatsPanel.Chart?) {
    Canvas(Modifier.size(8.dp)) {
        val dash = Size(3.dp.toPx(), 1.dp.toPx())
        when {
            key == null || chart == null -> {}
            key == Key.TARGET -> for (x in listOf(0f, size.width - dash.width)) {
                drawRect(white(0.6f), Offset(x, (size.height - dash.height) / 2), dash)
            }
            else -> drawRoundRect(ink(key, chart), cornerRadius = CornerRadius(2.dp.toPx()))
        }
    }
}

/** A stack's bands from its foot up. */
private val BANDS = listOf(0.74f, 0.52f, 0.35f, 0.22f)

/** The ink of a series: the figure that counts is strong and the one beside it dim. */
private fun ink(key: Key, chart: StatsPanel.Chart): Color = when {
    chart.kind == Kind.STACK -> white(BANDS.getOrElse(chart.series.indexOfFirst { it.key == key }) { BANDS.last() })
    key == Key.LOST -> FAULT
    key == Key.RECEIVED || key == Key.CPU || key == Key.TARGET -> white(0.45f)
    else -> white(0.9f)
}

/** The last minute, the newest second at the right edge. A second without a figure is a gap. */
private fun DrawScope.chart(chart: StatsPanel.Chart) {
    val px = 1.dp.toPx()
    val foot = size.height - px

    fun point(i: Int, of: Int, value: Float) = Offset(
        (CHART_SPAN_S - of + i) * size.width / (CHART_SPAN_S - 1),
        foot - (value / chart.top).coerceIn(0f, 1f) * (size.height - 3 * px),
    )

    fun values(key: Key) = chart.series.find { it.key == key }?.points.orEmpty()

    /** The runs of seconds that all have a figure. */
    fun runs(key: Key): List<List<Offset>> {
        val out = mutableListOf<MutableList<Offset>>()
        val values = values(key)
        values.forEachIndexed { i, v ->
            if (v == null) return@forEachIndexed
            if (values.getOrNull(i - 1) == null) out += mutableListOf<Offset>()
            out.last() += point(i, values.size, v)
        }
        return out
    }

    fun outline(points: List<Offset>) = Path().apply {
        moveTo(points[0].x, points[0].y)
        points.forEach { lineTo(it.x, it.y) }
    }

    fun line(key: Key, width: Float = 1.25f, dash: PathEffect? = null) = runs(key).forEach {
        val pen = Stroke(width * px, cap = StrokeCap.Round, join = StrokeJoin.Round, pathEffect = dash)
        drawPath(outline(it), ink(key, chart), style = pen)
    }

    fun area(key: Key) = runs(key).forEach {
        val down = listOf(Offset(it.last().x, size.height), Offset(it[0].x, size.height))
        drawPath(outline(it + down), Brush.verticalGradient(listOf(white(0.18f), white(0f)), 0f, size.height))
    }

    when (chart.kind) {
        Kind.FRAMES -> {
            area(Key.PRESENTED)
            line(Key.RECEIVED)
            line(Key.PRESENTED)
        }
        Kind.STACK -> {
            var floor = chart.series.firstOrNull()?.points.orEmpty().map { 0f }
            for (band in chart.series) {
                val top = floor.zip(band.points) { below, v -> below + (v ?: 0f) }
                val edges = listOf(top, floor).map { edge -> edge.mapIndexed { i, v -> point(i, edge.size, v) } }
                if (top.isNotEmpty()) drawPath(outline(edges[0] + edges[1].reversed()), ink(band.key, chart))
                floor = top
            }
        }
        Kind.LINK -> {
            area(Key.BITRATE)
            line(Key.TARGET, 1f, PathEffect.dashPathEffect(floatArrayOf(3 * px, 3 * px)))
            line(Key.BITRATE)
            val lost = values(Key.LOST)
            val second = size.width / CHART_SPAN_S
            lost.forEachIndexed { i, n ->
                val x = (CHART_SPAN_S - lost.size + i) * second
                if ((n ?: 0f) > 0f) drawRect(FAULT, Offset(x - px / 2, foot - 10 * px), Size(second + px, 10 * px))
            }
        }
        Kind.LOAD -> {
            line(Key.CPU)
            line(Key.GPU)
        }
    }
    drawRect(white(0.16f), Offset(0f, foot), Size(size.width, px))
}
