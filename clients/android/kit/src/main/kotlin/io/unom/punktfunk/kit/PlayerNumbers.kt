package io.unom.punktfunk.kit

import android.content.Context
import android.graphics.Color
import android.hardware.input.InputManager
import android.hardware.lights.Light
import android.hardware.lights.LightState
import android.hardware.lights.LightsManager
import android.hardware.lights.LightsRequest
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyCharacterMap
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.CopyOnWriteArrayList

/**
 * Player numbers on Android: which controller is Player 1, 2, 3. The rules and the remembered
 * order live once, in Rust (`pf_client_core::players::table`), behind [NativeBridge.nativePlayers];
 * this object feeds them what Android sees and hands their [Board] to the console and the
 * stream's [GamepadRouter], whose wire index for a controller is its number minus one.
 *
 * A controller is named by its `InputDevice` id, a capture link's synthetic id, or
 * [MENU_STEAM_PAD]. Its serial is `InputDevice.getDescriptor()`, which goes into the table and
 * never comes back out or into a log.
 *
 * While the app is on screen with no stream, each numbered controller shows its number: the
 * number's colour on its light bar and the number on its player lights (API 33+, where
 * `LightsManager` can set them). In a stream the host's lights win; in the background the
 * system's do. Calls come from the main thread and the capture links' threads,
 * so the table's calls are synchronized.
 */
object PlayerNumbers {
    /** One card of the board: a connected controller, or a held number with [pad] null. */
    class Card(
        val pad: Int?,
        /** The console's `PadInfo::id`. */
        val id: String,
        val name: String,
        /** Null while it rests. */
        val number: Int?,
        val placed: Boolean,
        /** Seconds a held number still waits. */
        val held: Int?,
        /** A held number's line with its time left, as the rules word it. */
        val heldLine: String?,
        val acting: Boolean,
        /** Change order waits for this controller's first press. */
        val awaits: Boolean,
        /** The number's colour as an opaque ARGB int; null without a number. */
        val colour: Int?,
        /** In use in a running game with no number: every wire pad is taken. */
        val leftOut: Boolean,
        /** A person pressed it since it connected. */
        val pressed: Boolean,
    )

    /** What the table answers to every event. */
    class Board(
        val cards: List<Card>,
        /** Numbers whose wire pad leaves the host now; a drop in a game not listed is held. */
        val removed: List<Int>,
        val waitsOn: Int?,
        /** Something a card shows moved. */
        val moved: Boolean,
    ) {
        fun card(pad: Int): Card? = cards.firstOrNull { it.pad == pad }

        /** The held numbers the note over the stream names, in board order. */
        val held: List<Card> get() = cards.filter { it.pad == null && it.number != null && it.heldLine != null }

        /** Wire pad [index] belongs to a held number: the host keeps it at rest. */
        fun holds(index: Int): Boolean = cards.any { it.pad == null && it.number == index + 1 }

        companion object {
            val EMPTY = Board(emptyList(), emptyList(), null, false)
            private const val OPAQUE = 0xFF shl 24

            fun parse(json: String): Board {
                val o = JSONObject(json)
                val list = o.optJSONArray("controllers") ?: JSONArray()
                val cards = (0 until list.length()).map { i ->
                    val c = list.getJSONObject(i)
                    Card(
                        pad = c.optIntOrNull("pad"),
                        id = c.optString("id"),
                        name = c.optString("name"),
                        number = c.optIntOrNull("number"),
                        placed = c.optBoolean("placed"),
                        held = c.optIntOrNull("held"),
                        heldLine = if (c.isNull("held_line")) null else c.optString("held_line"),
                        acting = c.optBoolean("acting"),
                        awaits = c.optBoolean("awaits"),
                        colour = c.optJSONArray("colour")?.let {
                            OPAQUE or (it.getInt(0) shl 16) or (it.getInt(1) shl 8) or it.getInt(2)
                        },
                        leftOut = c.optBoolean("left_out"),
                        pressed = c.optBoolean("pressed"),
                    )
                }
                val removed = o.optJSONArray("removed") ?: JSONArray()
                return Board(
                    cards,
                    (0 until removed.length()).map { removed.getInt(it) },
                    o.optIntOrNull("waits_on"),
                    o.optBoolean("board"),
                )
            }

            private fun JSONObject.optIntOrNull(key: String): Int? =
                if (isNull(key)) null else optInt(key)
        }
    }

    /** The table's last answer. */
    @Volatile
    var board: Board = Board.EMPTY
        private set

    private val listeners = CopyOnWriteArrayList<(Board) -> Unit>()
    private val main = Handler(Looper.getMainLooper())
    private var started = false
    private var playing = false
    private var foreground = true

    /** The controllers show their numbers' lights now. */
    private val showing get() = foreground && !playing
    private var lastPress = 0L

    /** The rules hear the time once a second: resting and holds count in minutes. */
    private val tick = object : Runnable {
        override fun run() {
            synchronized(PlayerNumbers) { send(JSONObject().put("event", "tick")) }
            main.postDelayed(this, 1000)
        }
    }

    /**
     * Open the table once per process: the order is kept in the app's files dir, and every
     * controller connected now joins. [console]: the console opens first, so the controllers
     * already connected rest until their first press. After a stream that opens first, one
     * controller alone is numbered at once and several each wait for a press.
     */
    @Synchronized
    fun start(context: Context, console: Boolean) {
        if (started) return
        started = true
        send(
            JSONObject().put("event", "open").put("dir", context.filesDir.absolutePath)
                .put("stream_first", !console),
        )
        Gamepad.pads().forEach { connected(it, atStart = true) }
        context.getSystemService(InputManager::class.java)?.registerInputDeviceListener(
            object : InputManager.InputDeviceListener {
                override fun onInputDeviceAdded(deviceId: Int) {
                    InputDevice.getDevice(deviceId)?.takeIf { Gamepad.looksLikeController(it) }?.let { connected(it) }
                }
                override fun onInputDeviceRemoved(deviceId: Int) {
                    gone(deviceId)
                }
                override fun onInputDeviceChanged(deviceId: Int) {}
            },
            main,
        )
        main.postDelayed(tick, 1000)
    }

    /** [dev] joins the rules, once. [atStart]: it was connected as the table opened. */
    @Synchronized
    fun connected(dev: InputDevice, atStart: Boolean = false): Board {
        if (board.card(dev.id) != null) return board
        return send(
            JSONObject().put("event", "connected").put("pad", dev.id)
                .put("serial", dev.descriptor ?: JSONObject.NULL)
                .put("key", "${dev.vendorId}:${dev.productId}:${dev.name}")
                .put("name", dev.name)
                .put("at_start", atStart),
        )
    }

    /**
     * A capture link's or the on-screen pad's synthetic id joins the rules, in use at once, or
     * with [atStart] at rest until its first press. The remembered order knows it by its kind
     * [pref], so a Steam Controller has one place in the menu and in a stream. Before [start] it
     * does not join: a table with a controller in it no longer reads the order kept on disk.
     */
    @Synchronized
    fun connectedExternal(pad: Int, pref: Int, atStart: Boolean = false): Board {
        if (!started || board.card(pad) != null) return board
        return send(
            JSONObject().put("event", "connected").put("pad", pad).put("key", "external:$pref")
                .put("name", "").put("at_start", atStart),
        )
    }

    @Synchronized
    fun gone(pad: Int): Board = send(JSONObject().put("event", "gone").put("pad", pad))

    /**
     * A button, or a stick past half its travel. The same controller acting again within a
     * second tells the rules nothing new, so it is not sent.
     */
    @Synchronized
    fun pressed(pad: Int): Board {
        val now = SystemClock.uptimeMillis()
        val c = board.card(pad)
        if (c != null && c.number != null && c.acting && !c.awaits && now - lastPress < 1000) return board
        lastPress = now
        return send(JSONObject().put("event", "pressed").put("pad", pad))
    }

    /** A stream starts or ends. The host's lights win while it runs; after, the numbers' show. */
    @Synchronized
    fun playing(on: Boolean): Board {
        playing = on
        lastPress = 0
        if (on) closeLights()
        return send(JSONObject().put("event", "playing").put("on", on)).also { if (showing) showLights(it) }
    }

    /** The app comes on screen or leaves it: the system's lights come back while it is away. */
    @Synchronized
    fun foreground(on: Boolean) {
        foreground = on
        if (showing) showLights(board) else closeLights()
    }

    @Synchronized
    fun step(pad: Int, to: Int): Board = send(JSONObject().put("event", "step").put("pad", pad).put("to", to))

    @Synchronized
    fun forget(pad: Int): Board = send(JSONObject().put("event", "forget").put("pad", pad))

    /** Change order: `start`, `done` or `back`. */
    @Synchronized
    fun order(ask: String): Board = send(JSONObject().put("event", "order").put("ask", ask))

    fun listen(l: (Board) -> Unit) = listeners.add(l)

    fun unlisten(l: (Board) -> Unit) = listeners.remove(l)

    /** One event in; listeners hear a board that moved or removed a number. */
    private fun send(event: JSONObject): Board {
        // No native library in a JVM test: the board stays as it was.
        val b = runCatching { Board.parse(NativeBridge.nativePlayers(event.toString())) }.getOrElse { return board }
        board = b
        if (b.moved || b.removed.isNotEmpty()) {
            if (showing) showLights(b)
            listeners.forEach { it(b) }
        }
        return b
    }

    // ---- lights ----

    /** One controller's open lights session, the lights it has, and what it shows. */
    private class Lit(val session: LightsManager.LightsSession, val rgb: Light?, val player: Light?) {
        var shown: Int? = null
        fun close() = runCatching { session.close() }
    }

    /** By device id; null caches a controller with no lights. */
    private val lights = HashMap<Int, Lit?>()

    private fun closeLights() {
        lights.values.forEach { it?.close() }
        lights.clear()
    }

    /** Each numbered controller shows its number; the rest go back to the system's lights. */
    private fun showLights(b: Board) {
        if (Build.VERSION.SDK_INT < 33) return
        val gone = lights.keys.filter { id -> b.card(id)?.number == null }
        gone.forEach { lights.remove(it)?.close() }
        for (c in b.cards) {
            val pad = c.pad ?: continue
            val number = c.number ?: continue
            val lit = litFor(pad) ?: continue
            if (lit.shown == number) continue
            lit.shown = number
            write(lit, c.colour ?: Color.BLACK, number)
        }
    }

    private fun litFor(pad: Int): Lit? {
        if (lights.containsKey(pad)) return lights[pad]
        val lit = InputDevice.getDevice(pad)?.let { dev ->
            runCatching {
                val lm = dev.lightsManager
                val rgb = lm.lights.firstOrNull { it.hasRgbControl() }
                val player = lm.lights.firstOrNull { it.type == Light.LIGHT_TYPE_PLAYER_ID }
                if (rgb == null && player == null) null else Lit(lm.openSession(), rgb, player)
            }.getOrNull()
        }
        lights[pad] = lit
        return lit
    }

    private fun write(lit: Lit, argb: Int, player: Int) {
        val req = LightsRequest.Builder()
        lit.rgb?.let { req.addLight(it, LightState.Builder().setColor(argb).build()) }
        lit.player?.let { req.addLight(it, LightState.Builder().setPlayerId(player).build()) }
        runCatching { lit.session.requestLights(req.build()) }
    }

    /** Identify: three white flashes over about a second, then the number's light again. */
    @Synchronized
    fun flash(pad: Int) {
        if (Build.VERSION.SDK_INT < 33 || !showing) return
        val lit = litFor(pad) ?: return
        val number = board.card(pad)?.number ?: return
        for (step in 0 until FLASHES) {
            main.postDelayed({
                synchronized(this) {
                    if (showing) write(lit, if (step % 2 == 0) Color.WHITE else Color.BLACK, number)
                }
            }, step * FLASH_MS)
        }
        main.postDelayed({
            synchronized(this) {
                lit.shown = null
                if (showing) showLights(board)
            }
        }, FLASHES * FLASH_MS)
    }

    /** The Steam Controller that [Sc2Capture] reads for the menu: the device id its key events
     *  carry, since it has no `InputDevice`. In a stream it has a capture link's synthetic id. */
    const val MENU_STEAM_PAD = KeyCharacterMap.VIRTUAL_KEYBOARD

    /** Identify's light changes this often, this many times: on, off, on… */
    private const val FLASH_MS = 150L
    private const val FLASHES = 6
}
