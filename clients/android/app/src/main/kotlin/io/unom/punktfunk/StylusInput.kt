package io.unom.punktfunk

import android.os.SystemClock
import android.view.InputDevice
import android.view.MotionEvent
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.input.pointer.PointerEvent
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.PointerId
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.PointerType
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlin.math.roundToInt

// Wire PEN_* state bits (punktfunk_core::quic::pen; mirrored, asserted by the Rust shim's docs).
private const val PEN_IN_RANGE = 1f
private const val PEN_TOUCHING = 2f
private const val PEN_BARREL1 = 4f
private const val PEN_BARREL2 = 8f
private const val STRIDE = 10
// Ceiling on samples per emit, NOT the wire batch size: the JNI layer splits an over-8 run into
// consecutive wire batches (never truncates — a long historical run means the UI thread hitched,
// which is exactly when dropping its head would notch the stroke). 64 samples ≈ >250 ms of
// 240 Hz history; anything past that clamp is a pathological stall, not stroke geometry.
private const val MAX_SAMPLES = 64
// Room for the next stylus event after a lift or a cancel; a stylus that sends none has gone.
private const val LEAVE_GRACE_MS = 150L

/** Wire azimuth, 0..359: where the pen's top leans, clockwise from screen-up. AXIS_ORIENTATION
 *  is where its tip points (0 up, π/2 right), the opposite way. */
internal fun wireAzimuth(orientRad: Float): Float =
    (Math.toDegrees(orientRad.toDouble()) + 180.0).roundToInt().mod(360).toFloat()

/** AXIS_DISTANCE across the device's own [min]..[min]+[span], 0..1; -1, the wire's unknown, when
 *  the device reports none. */
internal fun wireDistance(value: Float, min: Float, span: Float): Float =
    if (span > 0f) ((value - min) / span).coerceIn(0f, 1f) else -1f

/** The stylus lane's own pointer handler: it sees every event on this layer, whatever a finger
 *  gesture waits for. When it ends, the pen starts to [StylusStream.leave] unless another layer
 *  has claimed it since. */
internal suspend fun PointerInputScope.streamStylus(stylus: StylusStream, video: () -> VideoFrame) {
    try {
        awaitPointerEventScope {
            while (true) stylus.intercept(awaitPointerEvent(), video().at(size), this@streamStylus)
        }
    } finally {
        stylus.leave(this) // This layer stops seeing the pen; another may claim it.
    }
}

/**
 * Android stylus → the state-full pen plane (design/pen-tablet-input.md §7): pressure, tilt
 * (`AXIS_TILT`, radians from the surface normal), azimuth ([wireAzimuth]: `AXIS_ORIENTATION` is
 * where the tip points, the wire wants where the top leans, half a turn round), hover with
 * `AXIS_DISTANCE`, the eraser tool, both stylus barrel buttons, and historical (coalesced)
 * samples batched oldest-first for full capture-rate fidelity. Android has no barrel-roll
 * axis — roll stays unknown on this client.
 *
 * [streamStylus], the layer's own pointer handler, feeds [intercept] every event in every
 * touch-input mode; the finger paths skip stylus/eraser pointers by type, so a finger gesture
 * never holds back the pen.
 * [heartbeatLoop] implements the ≤100 ms keepalive wire contract: a stationary held stylus is
 * silent in Android's input pipeline, and the host force-releases a stroke after 200 ms
 * without samples.
 *
 * Every pen sample goes out through [send] (the session's JNI call in the app, a recorder in
 * tests); [now] is the clock the leave grace reads.
 */
internal class StylusStream(
    private val now: () -> Long = SystemClock::uptimeMillis,
    private val send: (samples: FloatArray, count: Int) -> Unit,
) {
    private var inRange = false
    private var touching = false
    private var sawHover = false
    /** When the stylus started leaving range: a lift that kept it in range, Compose's cancel, a
     *  hover that left the layer that last claimed it, or that layer going away. The next
     *  stylus event claims it; otherwise [heartbeatLoop] leaves range [LEAVE_GRACE_MS] later.
     *  A stylus that leaves range in the lift's own scan gets no HOVER_EXIT. */
    private var leavingAt: Long? = null

    /** The layer that last claimed the pen; only it can start a [leave]. */
    private var owner: Any? = null
    private val last = FloatArray(STRIDE)
    private val batch = FloatArray(MAX_SAMPLES * STRIDE)

    /** The host takes a pen. Withdrawing it lifts what is down. Main thread. */
    var offered = true
        set(value) {
            if (field == value) return
            field = value
            if (!value) reset()
        }

    /** The contacts that began while [offered]: the pen lane's until they lift. */
    private val pens = HashSet<PointerId>()

    /**
     * Whether stylus pointer [id] is the pen lane's and not a finger. A contact keeps the route
     * it began on; a hover, and each new contact ([heldBefore] false), follows [offered].
     */
    fun takes(id: PointerId, heldBefore: Boolean): Boolean {
        if (!heldBefore) {
            if (offered) pens.add(id) else pens.remove(id)
        }
        return id in pens
    }

    /** Wakes [heartbeatLoop] when the pen comes into range. */
    private val cameInRange = Channel<Unit>(Channel.CONFLATED)

    /** Root-view → gesture-layer offset of the event being consumed. */
    private var origin = 0f to 0f

    init {
        idle(last)
    }

    /** Consumes the event's stylus pointers on [layer] into pen samples, and [layer] claims the
     *  pen; an event without one is left alone. Compose's own cancel, or a hover that left
     *  [layer], starts a [leave] instead. */
    @OptIn(ExperimentalComposeUiApi::class)
    fun intercept(ev: PointerEvent, rect: FrameMap, layer: Any) {
        val stylusChanges = ev.changes.filter {
            (it.type == PointerType.Stylus || it.type == PointerType.Eraser) &&
                takes(it.id, it.previousPressed)
        }
        if (stylusChanges.isEmpty()) return
        stylusChanges.forEach { it.consume() }
        if (!offered) return // a stroke the host withdrew: still not a finger
        val me = ev.motionEvent
        // Compose's own cancel has no MotionEvent; a hover that moves off this layer comes typed
        // Exit, carrying the move.
        val hoverLeft = ev.type == PointerEventType.Exit && stylusChanges.none { it.pressed } &&
            me?.actionMasked != MotionEvent.ACTION_HOVER_EXIT
        if (me == null || hoverLeft) return leave(layer)
        owner = layer
        if (rect.isEmpty) return
        // At most one stylus exists — find its pointer index by tool type.
        val idx = (0 until me.pointerCount).firstOrNull {
            me.getToolType(it) == MotionEvent.TOOL_TYPE_STYLUS ||
                me.getToolType(it) == MotionEvent.TOOL_TYPE_ERASER
        } ?: return
        // The MotionEvent is in root-view pixels; `rect` is this layer's, which a cutout inset
        // moves. The change's own position says by how much.
        val at = stylusChanges.first().position
        origin = (at.x - me.getX(idx)) to (at.y - me.getY(idx))

        val wasOut = !inRange && !touching
        var action = me.actionMasked
        // A finger's own down or up in an event that also carries the stylus moves the stylus.
        if ((action == MotionEvent.ACTION_POINTER_DOWN || action == MotionEvent.ACTION_POINTER_UP) &&
            me.actionIndex != idx
        ) {
            action = MotionEvent.ACTION_MOVE
        }
        when (action) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN,
            MotionEvent.ACTION_MOVE,
            -> {
                touching = true
                inRange = true
                leavingAt = null
                emitSamples(me, idx, rect)
            }
            MotionEvent.ACTION_HOVER_ENTER, MotionEvent.ACTION_HOVER_MOVE -> {
                sawHover = true
                inRange = true
                touching = false
                leavingAt = null
                emitSamples(me, idx, rect)
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                touching = false
                // Hover-capable hardware keeps proximity until a hover claims it or
                // LEAVE_GRACE_MS ends it; anything else leaves range on lift.
                inRange = sawHover
                leavingAt = if (sawHover) now() else null
                emitSamples(me, idx, rect)
            }
            MotionEvent.ACTION_HOVER_EXIT -> release()
            else -> {}
        }
        if (wasOut && (inRange || touching)) cameInRange.trySend(Unit)
    }

    /** [layer] starts the pen leaving range: the next stylus event claims it, else
     *  [heartbeatLoop] lifts it [LEAVE_GRACE_MS] later. A pen out of range, already leaving, or
     *  last claimed by another layer is left alone. */
    fun leave(layer: Any) {
        if (layer !== owner) return
        if ((inRange || touching) && leavingAt == null) leavingAt = now()
    }

    /** Session/composition teardown: leave range so the host lifts anything still inked. */
    fun reset() {
        if (inRange || touching) release()
        sawHover = false
    }

    /** The ≤100 ms keepalive (80 ms leaves headroom for one lost datagram). Runs until
     *  cancelled; resends the last state-full sample while the pen is in range, leaves range
     *  once a [leave] goes [LEAVE_GRACE_MS] without a stylus event, and waits with no timer
     *  while the pen is out of range. */
    suspend fun heartbeatLoop() {
        try {
            while (true) {
                if (!inRange && !touching) cameInRange.receive()
                delay(80)
                val leaving = leavingAt
                if (leaving != null && now() - leaving >= LEAVE_GRACE_MS) {
                    release()
                } else if (inRange || touching) {
                    last[9] = 0f // dt
                    send(last, 1)
                }
            }
        } finally {
            reset()
        }
    }

    private fun release() {
        touching = false
        inRange = false
        leavingAt = null
        last[0] = 0f // state: out of range
        last[4] = 0f // pressure
        send(last, 1)
    }

    /** Historical (coalesced) samples oldest-first, then the current one — one emit; the JNI
     *  layer splits runs longer than the wire's 8-sample batch cap into consecutive sends. Tilt,
     *  azimuth and distance read against the device's own ranges; an axis the device does not
     *  report goes out as unknown. */
    private fun emitSamples(me: MotionEvent, idx: Int, rect: FrameMap) {
        val dev = me.device
        // AOSP reports AXIS_ORIENTATION as a pointing direction only on a device with tilt.
        val tilted = dev?.getMotionRange(MotionEvent.AXIS_TILT, me.source) != null
        val dist = dev?.getMotionRange(MotionEvent.AXIS_DISTANCE, me.source)
        val history = minOf(me.historySize, MAX_SAMPLES - 1)
        var count = 0
        var prevT = if (history > 0) me.getHistoricalEventTime(0) else me.eventTime
        for (h in (me.historySize - history) until me.historySize) {
            val t = me.getHistoricalEventTime(h)
            fill(
                batch, count * STRIDE, rect,
                x = me.getHistoricalX(idx, h), y = me.getHistoricalY(idx, h),
                pressure = me.getHistoricalPressure(idx, h),
                tiltRad = me.getHistoricalAxisValue(MotionEvent.AXIS_TILT, idx, h),
                orientRad = me.getHistoricalAxisValue(MotionEvent.AXIS_ORIENTATION, idx, h),
                distance = me.getHistoricalAxisValue(MotionEvent.AXIS_DISTANCE, idx, h),
                tilted = tilted, dist = dist,
                buttons = me.buttonState, tool = me.getToolType(idx),
                dtUs = ((t - prevT) * 1000).coerceIn(0, 65535).toFloat(),
            )
            prevT = t
            count++
        }
        fill(
            batch, count * STRIDE, rect,
            x = me.getX(idx), y = me.getY(idx), pressure = me.getPressure(idx),
            tiltRad = me.getAxisValue(MotionEvent.AXIS_TILT, idx),
            orientRad = me.getAxisValue(MotionEvent.AXIS_ORIENTATION, idx),
            distance = me.getAxisValue(MotionEvent.AXIS_DISTANCE, idx),
            tilted = tilted, dist = dist,
            buttons = me.buttonState, tool = me.getToolType(idx),
            dtUs = ((me.eventTime - prevT) * 1000).coerceIn(0, 65535).toFloat(),
        )
        count++
        batch.copyInto(last, 0, (count - 1) * STRIDE, count * STRIDE)
        send(batch, count)
    }

    private fun fill(
        out: FloatArray,
        off: Int,
        rect: FrameMap,
        x: Float,
        y: Float,
        pressure: Float,
        tiltRad: Float,
        orientRad: Float,
        distance: Float,
        tilted: Boolean,
        dist: InputDevice.MotionRange?,
        buttons: Int,
        tool: Int,
        dtUs: Float,
    ) {
        var state = 0f
        if (inRange || touching) state += PEN_IN_RANGE
        if (touching) state += PEN_TOUCHING
        if (buttons and MotionEvent.BUTTON_STYLUS_PRIMARY != 0) state += PEN_BARREL1
        if (buttons and MotionEvent.BUTTON_STYLUS_SECONDARY != 0) state += PEN_BARREL2
        out[off + 0] = state
        out[off + 1] = if (tool == MotionEvent.TOOL_TYPE_ERASER) 1f else 0f
        // Normalised across the frame through the half the point is over (a contact on a bar
        // clamps to its edge), in this layer's coordinates.
        val lx = x + origin.first
        val ly = y + origin.second
        val m = rect.forY(ly)
        out[off + 2] = m.nx(lx)
        out[off + 3] = m.ny(ly)
        out[off + 4] = if (touching) pressure.coerceIn(0f, 1f) else 0f
        out[off + 5] = if (touching) 0f else wireDistance(distance, dist?.min ?: 0f, dist?.range ?: 0f)
        out[off + 6] = if (tilted) Math.toDegrees(tiltRad.toDouble()).toFloat().coerceIn(0f, 90f) else -1f
        out[off + 7] = if (tilted) wireAzimuth(orientRad) else -1f
        out[off + 8] = -1f // no barrel-roll axis on Android
        out[off + 9] = dtUs
    }

    private fun idle(out: FloatArray) {
        out.fill(0f)
        out[5] = -1f // distance unknown
        out[6] = -1f // tilt unknown
        out[7] = -1f // azimuth unknown
        out[8] = -1f // roll unknown
    }
}
