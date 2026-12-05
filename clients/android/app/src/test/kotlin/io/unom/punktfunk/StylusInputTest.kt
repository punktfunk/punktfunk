package io.unom.punktfunk

import android.os.Looper
import android.view.InputDevice
import android.view.MotionEvent
import android.view.MotionEvent.ACTION_DOWN
import android.view.MotionEvent.ACTION_HOVER_ENTER
import android.view.MotionEvent.ACTION_HOVER_EXIT
import android.view.MotionEvent.ACTION_HOVER_MOVE
import android.view.MotionEvent.ACTION_MOVE
import android.view.MotionEvent.ACTION_UP
import android.view.View
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import io.unom.punktfunk.kit.VideoFit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.time.Duration

/**
 * The pen lane, fed real MotionEvents through Compose's own dispatch and read back off a
 * recorder in place of the JNI send. Each test plays the sequence Android's input reader sends:
 * HOVER_EXIT and DOWN from one scan, a lift's HOVER_ENTER before any HOVER_MOVE.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class StylusInputTest {
    @get:Rule
    val compose = createComposeRule()

    private var clock = 1_000L
    private val sent = mutableListOf<FloatArray>()
    private val stylus = StylusStream(now = { clock }) { s, n ->
        repeat(n) { sent += s.copyOfRange(it * 10, it * 10 + 10) }
    }

    // 360 x 800 dp at xxhdpi is 1080 x 2400 px, so this frame fills the window.
    private val frame = { VideoFrame(VideoFit.FIT, 1080, 2400) }
    private lateinit var view: View
    private var layer = IntSize.Zero
    private var downTime = 0L

    private class Ptr(val id: Int, val tool: Int, val x: Float, val y: Float, val pressure: Float)

    private fun pen(x: Float, pressure: Float = 0f, id: Int = 0) =
        Ptr(id, MotionEvent.TOOL_TYPE_STYLUS, x, 1200f, pressure)

    private fun finger(x: Float, id: Int = 1) = Ptr(id, MotionEvent.TOOL_TYPE_FINGER, x, 1600f, 1f)

    @Composable
    private fun PenLayer(modifier: Modifier = Modifier.fillMaxSize()) {
        Box(modifier.onSizeChanged { layer = it }.pointerInput(stylus) { streamStylus(stylus, frame) })
    }

    /** The pen lane beside the finger gestures, as the stream's gesture layer has them. */
    @Composable
    private fun FingerAndPenLayer() {
        Box(
            Modifier.fillMaxSize().onSizeChanged { layer = it }
                .pointerInput(stylus) { streamStylus(stylus, frame) }
                .pointerInput(Unit) {
                    streamTouchInput(
                        DroppedTouchSink, stylus, frame, trackpad = true,
                        onCycleStats = {}, onKeyboard = {}, onDial = {},
                    )
                },
        )
    }

    private fun compose(content: @Composable () -> Unit = { PenLayer() }) {
        compose.mainClock.autoAdvance = false
        compose.setContent {
            view = LocalView.current
            LaunchedEffect(stylus) { stylus.heartbeatLoop() }
            content()
        }
    }

    private fun ev(action: Int, vararg ptrs: Ptr, index: Int = 0): MotionEvent {
        if (action == ACTION_DOWN || action == ACTION_HOVER_ENTER) downTime = clock
        val props = ptrs.map { p ->
            MotionEvent.PointerProperties().apply { id = p.id; toolType = p.tool }
        }.toTypedArray()
        val coords = ptrs.map { p ->
            MotionEvent.PointerCoords().apply { x = p.x; y = p.y; pressure = p.pressure }
        }.toTypedArray()
        return MotionEvent.obtain(
            downTime, clock, action or (index shl MotionEvent.ACTION_POINTER_INDEX_SHIFT), ptrs.size,
            props, coords, 0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_TOUCHSCREEN or InputDevice.SOURCE_STYLUS, 0,
        )
    }

    /** Dispatches as the view root does: hover through the generic path, the rest as touch. */
    private fun send(action: Int, vararg ptrs: Ptr, index: Int = 0) {
        val e = ev(action, *ptrs, index = index)
        compose.runOnUiThread {
            when (action) {
                ACTION_HOVER_ENTER, ACTION_HOVER_MOVE, ACTION_HOVER_EXIT -> view.dispatchGenericMotionEvent(e)
                else -> view.dispatchTouchEvent(e)
            }
        }
    }

    /** Moves the stream's clock, the looper (Compose's deferred hover exit) and the heartbeat. */
    private fun elapse(ms: Long) {
        repeat((ms / 16).toInt()) {
            clock += 16
            shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(16))
            compose.mainClock.advanceTimeBy(16)
        }
    }

    /** A pen that hovers in at [x] and touches down there, as one scan sends it. */
    private fun hoverThenTouch(x: Float) {
        send(ACTION_HOVER_ENTER, pen(x))
        send(ACTION_HOVER_MOVE, pen(x + 10f))
        send(ACTION_HOVER_EXIT, pen(x + 10f))
        send(ACTION_DOWN, pen(x + 10f, 0.5f))
    }

    private fun states() = sent.map { it[0].toInt() }

    /** Where a layer x lands on the wire. */
    private fun nx(x: Float) = frame().at(layer).nx(x)

    @Test
    fun hoverDownMoveUpHoverSendsTheStateBits() {
        compose()
        hoverThenTouch(200f)
        send(ACTION_MOVE, pen(260f, 0.5f))
        send(ACTION_UP, pen(260f))
        send(ACTION_HOVER_ENTER, pen(270f))
        send(ACTION_HOVER_MOVE, pen(280f))
        assertEquals(listOf(1, 1, 3, 3, 1, 1, 1), states())
        sent.forEach { assertEquals(if (it[0].toInt() == 3) 0.5f else 0f, it[4]) }
        val xs = sent.map { it[2] }
        assertEquals(xs.sorted(), xs)
        assertTrue(xs.first() < xs.last())
    }

    @Test
    fun aStillPenPressingHarderSendsTheNewPressure() {
        compose()
        hoverThenTouch(200f)
        send(ACTION_MOVE, pen(210f, 0.9f))
        assertEquals(3, states().last())
        assertEquals(0.9f, sent.last()[4])
    }

    @Test
    fun aLiftNoHoverClaimsLeavesRangeAfterTheGrace() {
        compose()
        hoverThenTouch(200f)
        send(ACTION_MOVE, pen(260f, 0.5f))
        send(ACTION_UP, pen(260f))
        assertEquals(1, states().last())
        elapse(300)
        assertEquals(0, states().last())
    }

    @Test
    fun aHoverAfterTheLiftKeepsRange() {
        compose()
        hoverThenTouch(200f)
        send(ACTION_MOVE, pen(260f, 0.5f))
        send(ACTION_UP, pen(260f))
        send(ACTION_HOVER_ENTER, pen(270f))
        send(ACTION_HOVER_MOVE, pen(280f))
        elapse(300)
        assertTrue(states().none { it == 0 })
        assertEquals(1, states().last())
    }

    @Test
    fun orientationTurnsHalfRoundIntoTheWireAzimuth() {
        val pi = Math.PI.toFloat()
        assertEquals(180f, wireAzimuth(0f)) // top toward the user
        assertEquals(90f, wireAzimuth(-pi / 2)) // top leans right
        assertEquals(270f, wireAzimuth(pi / 2))
        assertEquals(135f, wireAzimuth(-pi / 4)) // a right-hander's lean
        assertEquals(0f, wireAzimuth(pi))
        assertEquals(0f, wireAzimuth(-pi))
    }

    @Test
    fun aFingerLiftMidStrokeLeavesThePenStroking() {
        compose { FingerAndPenLayer() }
        hoverThenTouch(200f)
        send(MotionEvent.ACTION_POINTER_DOWN, pen(220f, 0.5f), finger(600f), index = 1)
        send(MotionEvent.ACTION_POINTER_UP, pen(240f, 0.5f), finger(600f), index = 1)
        send(ACTION_MOVE, pen(300f, 0.5f))
        send(ACTION_MOVE, pen(400f, 0.5f))
        assertTrue(sent.any { it[0].toInt() == 3 && it[2] == nx(400f) })
    }

    @Test
    fun aCancelMidStrokeLiftsThePenAfterTheGrace() {
        compose()
        hoverThenTouch(200f)
        send(ACTION_MOVE, pen(260f, 0.5f))
        val before = sent.size
        send(MotionEvent.ACTION_CANCEL, pen(260f, 0.5f))
        assertEquals(before, sent.size)
        elapse(300)
        assertEquals(0, states().last())
    }

    @Test
    fun aFingerJoiningMidStrokeLeavesThePenDown() {
        compose { FingerAndPenLayer() }
        hoverThenTouch(200f)
        send(MotionEvent.ACTION_POINTER_DOWN, pen(220f, 0.5f), finger(600f), index = 1)
        send(MotionEvent.ACTION_POINTER_UP, pen(240f, 0.5f), finger(600f), index = 1)
        send(ACTION_MOVE, pen(300f, 0.5f))
        assertEquals(listOf(1, 1, 3, 3, 3, 3), states())
    }

    @Test
    fun aFingerUnderThePenLiftingFirstKeepsTheStroke() {
        compose { FingerAndPenLayer() }
        send(ACTION_DOWN, finger(600f, id = 0))
        send(MotionEvent.ACTION_POINTER_DOWN, finger(600f, id = 0), pen(200f, 0.5f, id = 1), index = 1)
        send(MotionEvent.ACTION_POINTER_UP, finger(600f, id = 0), pen(220f, 0.5f, id = 1), index = 0)
        // The tool at index 0 changes here: Compose cancels before it dispatches this move.
        send(ACTION_MOVE, pen(260f, 0.5f, id = 1))
        assertEquals(listOf(3, 3, 3), states())
        // The move claimed the pen back from the cancel's leave: the heartbeat keeps it down.
        elapse(300)
        assertTrue(states().all { it == 3 })
    }

    @Test
    fun aHoverOntoAnOverlayLeavesRange() {
        compose {
            Box(Modifier.fillMaxSize()) {
                PenLayer()
                // Declared after the pen layer, so it is on top, as the pad and the ring are.
                Box(
                    Modifier.fillMaxHeight().fillMaxWidth(0.5f).align(Alignment.CenterEnd).pointerInput(Unit) {
                        awaitPointerEventScope { while (true) awaitPointerEvent() }
                    },
                )
            }
        }
        send(ACTION_HOVER_ENTER, pen(200f))
        send(ACTION_HOVER_MOVE, pen(300f))
        send(ACTION_HOVER_MOVE, pen(800f))
        send(ACTION_HOVER_EXIT, pen(800f))
        elapse(300)
        assertEquals(0, states().last())
    }

    @Test
    fun aLayerThatGoesAwayLeavesRange() {
        var shown by mutableStateOf(true)
        compose { if (shown) PenLayer() }
        send(ACTION_HOVER_ENTER, pen(200f))
        send(ACTION_HOVER_MOVE, pen(210f))
        shown = false
        Snapshot.sendApplyNotifications() // so the first frame of elapse() removes the layer
        elapse(300)
        assertEquals(0, states().last())
    }

    @Test
    fun anotherLayerGoingAwayKeepsThePenDown() {
        var second by mutableStateOf(true)
        compose {
            Box(Modifier.fillMaxSize()) {
                PenLayer(Modifier.fillMaxHeight().fillMaxWidth(0.5f).align(Alignment.CenterStart))
                if (second) PenLayer(Modifier.fillMaxHeight().fillMaxWidth(0.5f).align(Alignment.CenterEnd))
            }
        }
        // The pen hovers over the right layer first, so its handler is running, then touches the left.
        send(ACTION_HOVER_ENTER, pen(800f))
        send(ACTION_HOVER_MOVE, pen(810f))
        send(ACTION_HOVER_MOVE, pen(200f))
        send(ACTION_HOVER_EXIT, pen(200f))
        send(ACTION_DOWN, pen(200f, 0.5f))
        send(ACTION_MOVE, pen(260f, 0.5f))
        second = false
        Snapshot.sendApplyNotifications()
        elapse(300)
        assertTrue(states().none { it == 0 })
        assertEquals(3, states().last())
    }

    /** A fold's two halves of one picture, 1200 px each: a stroke from the upper one goes on below. */
    @Test
    fun aStrokeCarriesOnPastTheHinge() {
        val (upper, lower) = spannedHalves(VideoFrame(VideoFit.FIT, 1080, 2400), 1200, FoldSplit(1200, 0), 2400)
        compose {
            Column(Modifier.fillMaxSize()) {
                Box(Modifier.fillMaxWidth().height(400.dp).pointerInput(stylus) { streamStylus(stylus) { upper } })
                Box(Modifier.fillMaxWidth().height(400.dp).pointerInput(stylus) { streamStylus(stylus) { lower } })
            }
        }
        send(ACTION_DOWN, Ptr(0, MotionEvent.TOOL_TYPE_STYLUS, 500f, 1000f, 0.5f))
        send(ACTION_MOVE, Ptr(0, MotionEvent.TOOL_TYPE_STYLUS, 500f, 1800f, 0.5f))
        assertEquals(3, states().last())
        assertEquals(1800f / 2399, sent.last()[3], 1e-3f)
    }

    @Test
    fun distanceReadsAcrossTheDeviceRange() {
        assertEquals(0.317f, wireDistance(20f, 0f, 63f), 0.001f)
        assertEquals(0f, wireDistance(0f, 0f, 63f))
        assertEquals(1f, wireDistance(63f, 0f, 63f))
        assertEquals(0.5f, wireDistance(30f, 10f, 40f))
        assertEquals(-1f, wireDistance(5f, 0f, 0f)) // no range: unknown
    }

    /** A frame passed as a new reference to the same function, with other captures, is read. */
    @Test
    fun aLiveFrameCallsTheNewestReference() {
        var wide by mutableStateOf(false)
        var live: (() -> Int)? = null
        compose.setContent {
            val w = wide
            fun width(): Int = if (w) 2 else 1
            live = rememberLive(::width)
        }
        compose.waitForIdle()
        assertEquals(1, live!!())
        wide = true
        compose.waitForIdle()
        assertEquals(2, live!!())
    }
}
