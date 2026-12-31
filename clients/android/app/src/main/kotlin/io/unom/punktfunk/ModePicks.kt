package io.unom.punktfunk

/** Where a mode ask stands ([modeAsk]). */
internal enum class ModeAsk { WAITING, TAKEN, REFUSED, UNANSWERED }

/** An ask the host has not answered: its `[w, h, hz, milliHz]`, the host's refusal count before it, and
 *  whether the player [picked] it. */
internal class AskedMode(val mode: IntArray, val refusals: Int, val picked: Boolean)

/** How long an ask is followed. A host that rebuilds its display takes a few seconds to deliver. */
internal const val MODE_ASK_MS = 5_000L

/**
 * What became of an ask for the mode [asked], [waitedMs] after it was sent. [live] is the mode the
 * stream runs at now, and [refused] says the host's refusal count moved since the ask. Both modes
 * are `[w, h, hz]`: a host may round an exact rate, which is still the asked one.
 */
internal fun modeAsk(asked: IntArray, live: IntArray, refused: Boolean, waitedMs: Long): ModeAsk = when {
    (0..2).all { asked[it] == live.getOrNull(it) } -> ModeAsk.TAKEN
    refused -> ModeAsk.REFUSED
    waitedMs >= MODE_ASK_MS -> ModeAsk.UNANSWERED
    else -> ModeAsk.WAITING
}

private val SIZE_PRESETS = listOf("1440p" to (2560 to 1440), "1080p" to (1920 to 1080), "720p" to (1280 to 720))
private val RATE_PRESETS = listOf(120, 60)

/** The short name of a [w]×[h] picture, or null where it has none. */
internal fun sizePreset(w: Int, h: Int): String? = SIZE_PRESETS.firstOrNull { it.second == (w to h) }?.first

/** The sizes a stream can be set to: the screen's own first, one it runs at outside the list last, none
 *  twice. The order holds still while [live] moves. */
internal fun sizeChoices(native: Pair<Int, Int>, live: Pair<Int, Int>): List<Pair<Int, Int>> =
    (listOf(native) + SIZE_PRESETS.map { it.second } + live).distinct()

/** The rates a stream can be set to, ordered as [sizeChoices]. */
internal fun rateChoices(native: Int, live: Int): List<Int> = (listOf(native) + RATE_PRESETS + live).distinct()
