package io.unom.punktfunk.kit

import android.os.VibrationEffect
import org.json.JSONArray
import org.json.JSONObject
import kotlin.math.roundToInt

/**
 * One console cue, as the console's `feel` event carries it (`feel_json` in pf-console-ui's
 * `bridge.rs`). Times are ms after the cue, levels 0 to 1. What follows turns it into plain data
 * a vibrator takes; [FeelPlayer] picks the actuator and plays it.
 */
class Feel(
    /** Names the cue to the native renderers (`feel.rs`). */
    val key: String,
    /** A finger on this device's screen acted, not a controller. */
    val onBody: Boolean,
    val beats: List<Beat>,
    val motors: List<Motor>,
) {
    /** One event of the pattern: a click when [len] is 0, else a buzz that long. */
    data class Beat(val at: Int, val len: Int, val strength: Float, val sharpness: Float)

    /** A stretch of the same cue for a heavy ([low]) and a light ([high]) motor. */
    data class Motor(val at: Int, val ms: Int, val low: Float, val high: Float)

    companion object {
        /** The object under the event's `feel` key. */
        fun from(j: JSONObject): Feel = Feel(
            key = j.optString("key"),
            onBody = j.optString("hands") == "body",
            beats = j.optJSONArray("beats").each {
                Beat(it.getInt("at"), it.getInt("len"), it.level("i"), it.level("s"))
            },
            motors = j.optJSONArray("motors").each {
                Motor(it.getInt("at"), it.getInt("ms"), it.level("low"), it.level("high"))
            },
        )

        private fun JSONObject.level(name: String) = getDouble(name).toFloat().coerceIn(0f, 1f)

        private fun <T> JSONArray?.each(read: (JSONObject) -> T): List<T> =
            if (this == null) emptyList() else List(length()) { read(getJSONObject(it)) }
    }
}

/** A click the vibrator's maker tuned, and the Android release that named it. */
internal enum class TapKind(val primitive: Int, val sdk: Int) {
    TICK(VibrationEffect.Composition.PRIMITIVE_TICK, 30),
    CLICK(VibrationEffect.Composition.PRIMITIVE_CLICK, 30),
    LOW_TICK(VibrationEffect.Composition.PRIMITIVE_LOW_TICK, 31),
    THUD(VibrationEffect.Composition.PRIMITIVE_THUD, 31),
}

/** What one vibrator plays for a cue. */
internal sealed interface Buzz {
    /** Tuned clicks, each [Tap.delayMs] after the one before it has ended. */
    data class Taps(val taps: List<Tap>) : Buzz

    /** `createWaveform`'s timings and amplitudes. */
    data class Wave(val timings: List<Long>, val amplitudes: List<Int>) : Buzz

    /** One buzz at the vibrator's only strength. */
    data class Once(val ms: Long) : Buzz
}

internal data class Tap(val kind: TapKind, val scale: Float, val delayMs: Int)

/** Below this sharpness a click is a [TapKind.THUD]. */
private const val THUD_BELOW = 0.25f

/** Below this sharpness a click is a [TapKind.LOW_TICK]. */
private const val LOW_TICK_BELOW = 0.45f

/** Below this sharpness a click is a [TapKind.CLICK], from it on a [TapKind.TICK]. */
private const val CLICK_BELOW = 0.7f

/** How late a click may start behind one still ringing. A later one is left out. */
private const val TAP_SLIP_MS = 40

/** The body's share of full amplitude: a menu cue at full strength is a phone call. */
private const val BODY_GAIN = 0.5f

/** A plain vibrator's click at sharpness 1. */
private const val BODY_CLICK_MS = 10

/** How much longer that click lasts at sharpness 0. */
private const val BODY_DULL_MS = 20

/** The shortest run a controller's motor answers: it spins up, and a report may come late. */
private const val PAD_MIN_MS = 30

/**
 * [beats] for this device's own vibrator. Clicks alone play as tuned ones, from [taps]: the kinds
 * the vibrator has and how long each lasts. Anything else is a waveform when the vibrator has
 * [amplitudes], or one buzz as long as the pattern.
 */
internal fun bodyBuzz(beats: List<Feel.Beat>, taps: Map<TapKind, Int>, amplitudes: Boolean): Buzz? {
    if (beats.isEmpty()) return null
    if (beats.all { it.len == 0 } && TapKind.TICK in taps && TapKind.CLICK in taps) {
        return Buzz.Taps(tapsOf(beats, taps))
    }
    val steps = beats.map { b ->
        val click = BODY_CLICK_MS + ((1f - b.sharpness) * BODY_DULL_MS).roundToInt()
        Step(b.at, if (b.len == 0) click else b.len, b.strength * BODY_GAIN)
    }
    return if (amplitudes) wave(steps) else Buzz.Once(steps.maxOf { it.at + it.ms }.toLong())
}

/** A thud rings on by itself, so an echo that falls inside it is left out. */
private fun tapsOf(beats: List<Feel.Beat>, lengths: Map<TapKind, Int>): List<Tap> {
    val out = ArrayList<Tap>()
    var end = 0
    for (b in beats) {
        val gap = b.at - end
        if (gap < -TAP_SLIP_MS) continue
        val kind = when {
            b.sharpness < THUD_BELOW -> TapKind.THUD.takeIf { it in lengths } ?: TapKind.CLICK
            b.sharpness < LOW_TICK_BELOW -> TapKind.LOW_TICK.takeIf { it in lengths } ?: TapKind.TICK
            b.sharpness < CLICK_BELOW -> TapKind.CLICK
            else -> TapKind.TICK
        }
        val delay = gap.coerceAtLeast(0)
        out += Tap(kind, b.strength, delay)
        end += delay + lengths.getValue(kind)
    }
    return out
}

/**
 * [motors] as a controller's motors can follow them: none shorter than [PAD_MIN_MS], none running
 * into the next.
 */
internal fun fitted(motors: List<Feel.Motor>): List<Feel.Motor> = motors.mapIndexed { i, m ->
    val next = motors.getOrNull(i + 1)?.at ?: Int.MAX_VALUE
    m.copy(ms = m.ms.coerceAtLeast(PAD_MIN_MS).coerceAtMost(next - m.at))
}

/** One motor's part of [motors], [level] naming which. Null when that motor rests throughout. */
internal fun motorWave(motors: List<Feel.Motor>, level: (Feel.Motor) -> Float): Buzz.Wave? =
    wave(fitted(motors).map { Step(it.at, it.ms, level(it)) })

private class Step(val at: Int, val ms: Int, val level: Float)

/** [steps], in time order, as alternating rests and levels. A step ends where the next begins. */
private fun wave(steps: List<Step>): Buzz.Wave? {
    if (steps.none { it.level > 0f }) return null
    val timings = ArrayList<Long>()
    val amplitudes = ArrayList<Int>()
    fun add(ms: Int, amplitude: Int) {
        if (ms <= 0) return
        timings += ms.toLong()
        amplitudes += amplitude
    }
    var now = 0
    steps.forEachIndexed { i, s ->
        add(s.at - now, 0)
        now = minOf(s.at + s.ms, steps.getOrNull(i + 1)?.at ?: Int.MAX_VALUE)
        // 1 is the weakest level there is: a soft step must not round away.
        add(now - s.at, if (s.level > 0f) (s.level * 255).roundToInt().coerceIn(1, 255) else 0)
    }
    return Buzz.Wave(timings, amplitudes)
}
