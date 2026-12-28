package io.unom.punktfunk.kit

import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.hypot
import android.content.Context
import android.hardware.input.InputManager
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import java.util.Collections
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger

/**
 * Multi-controller router for one stream session — the Android analogue of the Linux client's
 * gamepad `Worker`/`Slot` model (`pf-client-core/src/gamepad/worker.rs`) over the shared
 * native-plane wire contract (`punktfunk-core/src/input.rs`). Each physical controller (Android
 * `deviceId`) plays on its player number minus one ([PlayerNumbers]), a wire pad index (0..15)
 * that numbers frozen by the stream keep for its lifetime, so a pad dropping never renumbers the
 * others. Every forwarded event carries that pad index; a
 * [NativeBridge.nativeSendGamepadArrival] declaring the pad's type is sent once BEFORE its first
 * input. On disconnect a [NativeBridge.nativeSendGamepadRemove] goes out, unless the rules hold
 * the number: then the pad stays on the host at rest until a controller resumes it or the hold
 * ends, and every remove goes out before the next arrival on its index. Per-device axis state
 * lives in each slot's [Gamepad.AxisMapper] so a second controller can't clobber the first. Feedback
 * (rumble / HID) is routed BACK to the originating device by pad index via [deviceForPad].
 *
 * Selection: forward EVERY real controller. A device gets its slot on its first pad input
 * ([opensSlotOnKey], or stick motion), never for being connected: TV remotes and system devices
 * declare gamepad buttons they never press. A resting controller opens on its first press.
 *
 * Threading: real controllers' slot mutation + dispatch run on the main thread (Android input
 * dispatch and the InputManager hot-plug callbacks both land there); a capture link opens and
 * closes its [ExternalPad] slot from its own threads. [deviceForPad] is read from the feedback poll
 * threads, [padPresent]/[padHasOwnMotion] from the phone-gyro thread and [deviceMotion] from the
 * pad-sensor thread, so the slot table is a [ConcurrentHashMap].
 */
/** What a pad does to the quick-action ring while it owns the pad (design/touch-client-overlay.md
 *  §2.6): the D-pad steps the highlight, the left stick aims it, A fires, B backs out, Y returns
 *  it to the centre. */
sealed interface RingNav {
    data object Up : RingNav
    data object Down : RingNav
    data object Left : RingNav
    data object Right : RingNav
    data object Confirm : RingNav
    data object Back : RingNav
    data object Centre : RingNav

    /** The left stick's 60° sector: slot [slot] clockwise from 12 o'clock, null back at neutral.
     *  A dial follows the thumb — stepping one disc per push is the thing it must not do. */
    data class Sector(val slot: Int?) : RingNav
}

/**
 * The ring's other input vocabulary: a TV remote's or keyboard's keys, mapped the way the router
 * maps a pad's buttons. A remote is not a gamepad — no `SOURCE_GAMEPAD`, no `BUTTON_*` — so it
 * reaches the router through nothing, and the ring it just opened would be undrivable without
 * this. Null means the ring has no meaning for the key; the caller swallows it either way (bar the
 * system keys and modifiers), because a key aimed at a menu must not reach the game under it.
 */
fun ringNavForKey(keyCode: Int): RingNav? = when (keyCode) {
    KeyEvent.KEYCODE_DPAD_UP -> RingNav.Up
    KeyEvent.KEYCODE_DPAD_DOWN -> RingNav.Down
    KeyEvent.KEYCODE_DPAD_LEFT -> RingNav.Left
    KeyEvent.KEYCODE_DPAD_RIGHT -> RingNav.Right
    KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_ENTER,
    KeyEvent.KEYCODE_NUMPAD_ENTER, KeyEvent.KEYCODE_SPACE,
    -> RingNav.Confirm
    KeyEvent.KEYCODE_BACK, KeyEvent.KEYCODE_ESCAPE -> RingNav.Back
    else -> null
}

class GamepadRouter(
    context: Context,
    private val handle: Long,
    setting: Int,
    /**
     * Forward this device's controllers to the host at all (`Settings.gamepadForwarding`).
     * Off is for a couch whose controller reaches the host another way — USB
     * passthrough such as VirtualHere, or a pad plugged into the host itself — where forwarding
     * as well would give the host two pads for one pair of hands.
     *
     * Off still opens slots and tracks held state; it only stops the wire sends. That is
     * deliberate: the shortcuts are read off the same slots, and a couch that lost its quit
     * shortcut because a forwarding preference was off would be the worse bug. Nothing is
     * claimed by keeping a slot — the Android input stack shares controllers — unlike the USB
     * capture links, which `StreamPeripherals` does not start at all while this is off.
     */
    forwarding: Boolean = true,
    /**
     * Forward raw guide/QAM presses (`Settings.systemButtons` as `Settings.systemButtonsForward`
     * resolves it; `local` exists for cross-client preset parity with the Gaming-Mode clients).
     * Off keeps them entirely with this device.
     */
    private val systemForward: Boolean = true,
    /**
     * This session's pad shortcuts, the actions it cannot perform already left out. One
     * [Shortcuts.Engine] per slot reads them before the ring's mask: what it forwards reaches
     * the host or the ring, what it fires always acts. [Shortcuts.Action.Ring] counts only while
     * [onRingChord] listens.
     */
    private val shortcuts: List<Shortcuts.Binding> = emptyList(),
) {

    /** The ctor's forwarding preference, fixed for the session — one term of [forwarding]. */
    private val forwardingSetting = forwarding

    /** The Controller type (`Gamepad.PREF_*`, Auto = each as itself), which [declaredKind] reads:
     *  the ctor's setting until [setPadType] changes it for this stream. */
    @Volatile
    var padType: Int = setting
        private set

    /**
     * Whether this session's access includes the GAMEPAD grant ([SessionAccess.GAMEPAD]) —
     * seeded from the Welcome and kept live by the stream's access poll, which calls
     * `StreamPeripherals.applyAccess` (an `AccessUpdate` can revoke or restore it mid-session,
     * latest-wins). Gates the wire sends, never the slots — the shortcuts must keep working on a
     * Controller-less access level too (they are local controls that happen to be read off pad
     * buttons). A controller's arrival and removal go out without it: the host records them, so
     * a controller swapped meanwhile is the right one once the grant is back. The host enforces
     * regardless; this stops the client paying to send events that will be dropped. Volatile:
     * the sensor and USB-capture threads read it per sample through [forwarding].
     */
    @Volatile
    var gamepadGranted: Boolean = true

    /** Send on the wire at all — the forwarding preference AND the session's GAMEPAD grant. */
    private val forwarding: Boolean get() = forwardingSetting && gamepadGranted

    /** One forwarded controller: its stable wire pad index, per-device axis state, and held buttons. */
    private class Slot(
        val index: Int,
        val mapper: Gamepad.AxisMapper,
        /**
         * Whether motion sent for this pad can reach the game at all, asked once at open off the
         * kind it declared ([NativeBridge.nativePadMotionReaches]). False means the host built it a
         * backend with no motion plane, so [deviceMotion] drops the sample here rather than paying
         * to send one the host will decode and discard — at a controller's full sensor rate, for
         * the whole session. [ExternalPad.motion] reads the same flag.
         */
        val motionReaches: Boolean = true,
        /**
         * Whether [Gamepad.BTN_MISC1] means a MUTE button on this particular pad — the one bit
         * whose physical meaning differs per controller, and the gate on the mic toggle in
         * [slotButton].
         *
         * A DualSense has one; a Steam Controller 2 puts its QAM button on the same wire bit
         * (`Sc2Device`), and QAM must not mute anyone's microphone. Asked once at open, off the
         * fact each path actually knows: the report order for an [InputDevice] (only
         * [Gamepad.PadButtons.GENERIC_SONY] mints this bit there), the pad itself for a
         * [TypedLink], the declared kind for any other external pad.
         */
        val hasMuteButton: Boolean = false,
        /**
         * Whether this pad brings a motion source of its own, so the phone-gyro mirror stands
         * down for it ([padHasOwnMotion]): every capture link's pad. A real controller earns it
         * later through [PadSensors]; the on-screen pad never does.
         */
        val ownMotion: Boolean = false,
        /** The kind this slot's Arrival declared; [setPadType] re-plugs the slots it moves. */
        val declared: Int,
        /** Set for a capture link's pad that plays as the kind the Controller type names. */
        val typed: TypedLink? = null,
        /** This pad's shortcuts: every transition goes through it before the wire. */
        val engine: Shortcuts.Engine,
        /** This pad's touch contacts and motion, with the ring's mask over them. */
        val touchMotion: PadTouchMotion,
    ) {
        /** Button bits down on the host (Gamepad.BTN_*): what [releaseHeld] lifts. */
        var held = 0

        /** Where this pad's left stick aims the open ring. */
        val ringAim = RingAim()

        /** When this slot's [PadStatus] goes out. A pad plugged in again on the index is a new
         *  pad to the host, so it starts over. */
        val statusGate = PadStatusGate()
    }

    /**
     * A capture link that parses its pad ([DsCapture]): its buttons, axes, touches and motion all
     * go out typed, so the host may build the pad as any kind and the Controller type applies to
     * it as to a framework controller. The Steam Controller links forward raw reports that only
     * their own kind can read, and never are one.
     */
    class TypedLink(
        /** The physical pad's own kind, declared on Automatic. */
        val own: Int,
        /** The physical pad raises [Gamepad.BTN_MISC1] from a mute button. */
        val hasMute: Boolean,
        /** [setPadType] plugged the pad in again as another kind, on the same index. Main thread. */
        val onRetyped: () -> Unit,
    )

    /** deviceId → slot. Concurrent: the feedback poll threads read it via [deviceForPad]. */
    private val slots = ConcurrentHashMap<Int, Slot>()

    /** Wire index → the kind declared there, for each index a held number keeps on the host. */
    private val held = ConcurrentHashMap<Int, Int>()

    /** Synthetic ids handed to [ExternalPad]s so far. */
    private val externals = AtomicInteger()

    /** A hold that ends sends its index's remove now, before any arrival takes the index. */
    private val onBoard: (PlayerNumbers.Board) -> Unit = { b ->
        for (n in b.removed) {
            if (held.remove(n - 1) != null && forwardingSetting) NativeBridge.nativeSendGamepadRemove(handle, n - 1)
        }
    }

    /**
     * deviceIds whose own gyro [PadSensors] is currently reading — see [setDeviceHasSensorMotion].
     * Written on the main thread, read from the phone-gyro thread, hence a concurrent set.
     */
    private val sensorDevices: MutableSet<Int> =
        Collections.newSetFromMap(ConcurrentHashMap<Int, Boolean>())

    /**
     * Invoked with the deviceId whenever a slot closes — hot-unplug, a capture link's
     * [releaseDevice] claim, or session teardown — on the main thread, except an [ExternalPad]'s
     * [ExternalPad.close], which runs on whichever thread closes it. `StreamPeripherals` wires this
     * to `GamepadFeedback.onDeviceRemoved` so a disconnected pad's rumble / lights bindings are
     * released promptly instead of leaking until the feedback threads stop, and to
     * [PadSensors.onSlotClosed] so the controller's own sensor listeners come off with it.
     */
    var onSlotClosed: ((deviceId: Int) -> Unit)? = null

    /**
     * Invoked (main thread) with the deviceId whenever a slot opens for a REAL controller — its
     * first pad input. Not fired for [openExternal]: a capture link's pad has no [InputDevice]
     * behind it and streams motion from its own IMU already. `StreamPeripherals` wires this to
     * [PadSensors.onSlotOpened].
     */
    var onSlotOpened: ((deviceId: Int) -> Unit)? = null

    /**
     * Invoked (main thread) when a pad fires End stream — by default the exit chord held for
     * [Shortcuts.HOLD_MS] — after its held buttons are lifted on the host. `StreamPeripherals`
     * wires this to the deliberate-quit exit.
     */
    var onExitChord: (() -> Unit)? = null

    /**
     * Invoked (main thread) with `true` while a pad holds an End stream chord that has not fired
     * yet, `false` once it fires or a button lifts. `StreamPeripherals` wires it to the "Hold to
     * quit…" hint.
     */
    var onExitArmed: ((armed: Boolean) -> Unit)? = null

    /**
     * Invoked (main thread) when a pad's own mute button ([Gamepad.BTN_MISC1] — a DualSense's) is
     * pressed: the couch's microphone toggle. The press still reaches the host.
     */
    var onMicChord: (() -> Unit)? = null

    /**
     * A pad fired [Shortcuts.Action.Ring], by default `Select + A` ([Shortcuts.defaults]): the
     * quick-action ring's opener.
     * On a gamepad-only session this is the only route to the ring: Back is a wire button while
     * streaming, and the twist needs a touchscreen. Carries the pad's wire index.
     */
    var onRingChord: ((Int) -> Unit)? = null
        set(value) {
            field = value
            pushSc2Gate()
        }

    /** A pad press while the ring owns the pad ([setRingOpen]). Main thread. */
    var onRingNav: ((RingNav) -> Unit)? = null

    /**
     * A pad fired any other action: the ring's own effect for that slot, a key combination's keys
     * down and up by [Shortcuts.Phase], a host action armed. Main thread. Ring, End stream, Guide
     * and Quick access never come here: the router acts on those itself.
     */
    var onShortcut: ((Shortcuts.Action, Shortcuts.Phase) -> Unit)? = null

    /** The ring owns every pad ([setRingOpen]). Read from the capture and sensor threads. */
    @Volatile
    var ringOpen = false
        private set

    /**
     * The ring is up: everything held is released on the host NOW (a held sprint must not
     * survive a menu), touch contacts and rotation included. Until the ring closes every forwarded
     * press becomes [onRingNav] instead of a wire send, and touch and motion samples are dropped;
     * shortcuts still fire. On close nothing is replayed: the next physical press, touch or motion
     * sample goes out as a new one.
     */
    fun setRingOpen(open: Boolean) {
        if (ringOpen == open) return
        ringOpen = open
        slots.values.forEach { it.ringAim.reset() }
        if (open) slots.values.forEach { releaseHeld(it) }
        pushSc2Gate()
    }

    /**
     * Core holds back of a Steam Controller 2's raw reports what this router holds back of the
     * typed plane: everything while the ring is up, Steam and QAM under a local system-button
     * policy, and the ring's own Select+A. Harmless on a pad that sends no raw reports.
     */
    private fun pushSc2Gate() {
        val gate = (if (ringOpen) SC2_GATE_MASKED else 0) or
            (if (!systemForward) SC2_GATE_SYSTEM_LOCAL else 0) or
            (if (onRingChord != null) SC2_GATE_CHORDS else 0)
        slots.values.forEach { NativeBridge.nativeSetSc2Gate(handle, it.index, gate) }
    }

    /**
     * A one-shot synthetic tap of a system button on the host's pad (pf-client-core's
     * `GamepadService::tap_button`), on the first forwarded slot's wire index — pad 0 when none
     * is open, which is best-effort (the host pad may not exist). [Gamepad.BTN_MISC1] is the
     * Quick Access action, pressed as that pad's host device reads it
     * ([Gamepad.quickAccessPresses]). Deliberately past [slotButton]: this is the ring's own
     * press, not the player's, so neither [ringOpen] nor the system-button policy may swallow it.
     */
    fun tapButton(bit: Int) {
        val slot = slots.values.minByOrNull { it.index }
        sendPresses(slot?.index ?: 0, tapEvents(systemPresses(slot, bit)))
    }

    /** What a Guide or Quick access press puts on the wire, in order. [Gamepad.BTN_MISC1] is Quick
     *  access as [slot]'s host pad reads it ([Gamepad.quickAccessPresses]). */
    private fun systemPresses(slot: Slot?, bit: Int): List<Int> = if (bit == Gamepad.BTN_MISC1) {
        // -1: no forwarded pad declared a kind, so the session default answers.
        Gamepad.quickAccessPresses(NativeBridge.nativePadHasQuickAccess(handle, slot?.declared ?: -1))
    } else {
        listOf(bit)
    }

    /** [tapEvents]' timed transitions on wire pad [pad], past the ring's mask and the policy. */
    private fun sendPresses(pad: Int, events: List<Triple<Int, Boolean, Long>>) {
        if (!forwarding) return
        for ((b, down, afterMs) in events) {
            if (afterMs == 0L) {
                NativeBridge.nativeSendGamepadButton(handle, b, down, pad)
            } else {
                mainHandler.postDelayed({ NativeBridge.nativeSendGamepadButton(handle, b, down, pad) }, afterMs)
            }
        }
    }

    private fun ringNavFor(bit: Int): RingNav? = when (bit) {
        Gamepad.BTN_DPAD_UP -> RingNav.Up
        Gamepad.BTN_DPAD_DOWN -> RingNav.Down
        Gamepad.BTN_DPAD_LEFT -> RingNav.Left
        Gamepad.BTN_DPAD_RIGHT -> RingNav.Right
        Gamepad.BTN_A -> RingNav.Confirm
        Gamepad.BTN_B -> RingNav.Back
        Gamepad.BTN_Y -> RingNav.Centre
        else -> null
    }

    /**
     * Invoked (main thread) once per pad when a captured controller WITH a gyro turns out to be in
     * a session whose virtual pad has no motion plane — its motion is not being sent, because every
     * sample would be decoded and dropped host-side.
     *
     * It exists because the failure is otherwise completely silent: the gyro just does nothing, and
     * from the couch that is indistinguishable from a broken sensor. The fix is the Controller type
     * setting, so whatever shows this has to name it. `StreamPeripherals` wires it to a brief
     * notice.
     */
    var onMotionUnreachable: (() -> Unit)? = null

    private val mainHandler = Handler(Looper.getMainLooper())

    /** Ticks every engine when the next hold or owed release comes due ([settle]). */
    private val tick = Runnable {
        val now = SystemClock.uptimeMillis()
        for (slot in slots.values.toList()) apply(slot, slot.engine.tick(now))
        settle()
    }

    /** What [onExitArmed] last said. */
    private var exitArmed = false

    private val inputManager = context.getSystemService(InputManager::class.java)
    private val listener = object : InputManager.InputDeviceListener {
        override fun onInputDeviceAdded(deviceId: Int) {}
        override fun onInputDeviceRemoved(deviceId: Int) = closeSlot(deviceId)
        override fun onInputDeviceChanged(deviceId: Int) {}
    }

    init {
        inputManager?.registerInputDeviceListener(listener, mainHandler)
        PlayerNumbers.start(context, console = false)
        PlayerNumbers.listen(onBoard)
        PlayerNumbers.playing(true)
    }

    /**
     * One gamepad button transition for the device that produced [event] (already resolved to BTN_*
     * bit [bit]). False when the device has no slot and this key may not open one
     * ([opensSlotOnKey]): the caller handles it as a plain key. Otherwise the slot's shortcuts
     * read it ([slotButton]) and what they forward goes out on the slot's pad index.
     */
    fun onButton(event: KeyEvent, bit: Int): Boolean {
        val dev = event.device ?: return false
        val down = event.action == KeyEvent.ACTION_DOWN
        val slot = slots[dev.id]
            ?: if (opensSlotOnKey(KeyEvent.isGamepadButton(event.keyCode), Gamepad.hasStick(dev))) {
                slotFor(dev, press = down)
            } else {
                null
            }
            ?: return false
        if (down && event.repeatCount == 0) PlayerNumbers.pressed(dev.id)
        when (event.action) {
            // repeatCount guard: don't re-send a held button as auto-repeat.
            KeyEvent.ACTION_DOWN -> slotButton(slot, bit, down = true, send = event.repeatCount == 0)
            KeyEvent.ACTION_UP -> slotButton(slot, bit, down = false, send = true)
        }
        return true
    }

    /**
     * An L2/R2 key edge. True when [event]'s pad has no trigger axis
     * ([Gamepad.PadMap.digitalTriggers]), so the key IS its trigger; false leaves the event alone.
     */
    fun onTriggerKey(event: KeyEvent, keyCode: Int): Boolean {
        val left = when (keyCode) {
            KeyEvent.KEYCODE_BUTTON_L2 -> true
            KeyEvent.KEYCODE_BUTTON_R2 -> false
            else -> return false
        }
        val dev = event.device ?: return false
        // Asked before [slotFor], so a false answer opens no slot.
        if (!Gamepad.padMap(dev).digitalTriggers) return false
        val slot = slotFor(dev, press = event.action == KeyEvent.ACTION_DOWN) ?: return false
        if (!ringOpen && forwarding) slot.mapper.onTriggerKey(left, event.action == KeyEvent.ACTION_DOWN)
        return true
    }

    /**
     * Is this bit's WIRE SEND kept with this device, though the bit is otherwise tracked normally?
     *
     * Exactly one is: a real mute button ([Slot.hasMuteButton]) under the "local" [systemForward]
     * policy. It still toggles the mic and reaches the shortcuts, but every send site has to ask,
     * including [releaseHeld]'s close-time flush, or a mute held across a disconnect would put a
     * release on the wire for a press that never went out. Every other system button under that
     * policy leaves [slotButton] at the top and never reaches a send at all.
     */
    private fun localOnly(slot: Slot, bit: Int): Boolean =
        !systemForward && bit == Gamepad.BTN_MISC1 && slot.hasMuteButton

    /**
     * One button transition on [slot] — the shared body behind [onButton] and an [ExternalPad]'s
     * transitions. An auto-repeat ([send] false) is no transition. The slot's engine reads the
     * press before the ring's mask; [apply] routes what it says.
     */
    private fun slotButton(slot: Slot, bit: Int, down: Boolean, send: Boolean) {
        if (down && !send) return
        // Raw system buttons stay local under the "local" policy, on both edges, so they reach
        // no shortcut either. A Steam Controller 2's QAM button is BTN_MISC1 and keeps that.
        //
        // A real MUTE button ([Slot.hasMuteButton]) is exempt: that policy keeps the button with
        // this device, and toggling this device's microphone is what a mute button does. It
        // loses only its wire send ([localOnly]).
        if (!systemForward &&
            (bit == Gamepad.BTN_GUIDE || (bit == Gamepad.BTN_MISC1 && !slot.hasMuteButton))
        ) {
            return
        }
        // BTN_MISC1 is also a Steam Controller 2's QAM, which must not mute anyone.
        if (down && bit == Gamepad.BTN_MISC1 && slot.hasMuteButton) onMicChord?.invoke()
        apply(slot, slot.engine.step(bit, down, SystemClock.uptimeMillis()))
        settle()
    }

    /** One engine's outputs for [slot]: a forward obeys the ring's mask, a fire and a lift do not. */
    private fun apply(slot: Slot, outs: List<Shortcuts.Out>) {
        for (o in outs) {
            when (o) {
                is Shortcuts.Out.Forward ->
                    if (!ringOpen) {
                        wire(slot, o.id, o.down)
                    } else if (o.down) {
                        ringNavFor(o.id)?.let { onRingNav?.invoke(it) }
                    }
                is Shortcuts.Out.Lift -> o.ids.forEach { wire(slot, it, false) }
                is Shortcuts.Out.Fire -> fire(slot, o.action, o.phase)
            }
        }
    }

    /** One transition on [slot]'s wire pad. A release of a button the host does not hold (the
     *  ring's flush lifted it) sends nothing. */
    private fun wire(slot: Slot, bit: Int, down: Boolean) {
        if (!down && slot.held and bit == 0) return
        if (forwarding && !localOnly(slot, bit)) NativeBridge.nativeSendGamepadButton(handle, bit, down, slot.index)
        slot.held = if (down) slot.held or bit else slot.held and bit.inv()
    }

    /** A pad shortcut fired. Guide and Quick access go out on this pad's wire index. */
    private fun fire(slot: Slot, action: Shortcuts.Action, phase: Shortcuts.Phase) {
        val id = (action as? Shortcuts.Action.Slot)?.slot
        when {
            action == Shortcuts.Action.Ring -> onRingChord?.invoke(slot.index)
            id == SlotId.EndStream -> {
                releaseHeld(slot)
                onExitChord?.invoke()
            }
            id == SlotId.Guide || id == SlotId.Qam -> {
                val events = tapEvents(systemPresses(slot, if (id == SlotId.Guide) Gamepad.BTN_GUIDE else Gamepad.BTN_MISC1))
                sendPresses(
                    slot.index,
                    when (phase) {
                        Shortcuts.Phase.DOWN -> events.filter { it.second }
                        // A tap's releases trail its last press, so an early lift cannot pass it.
                        Shortcuts.Phase.UP -> events.filter { !it.second }
                        else -> events
                    },
                )
            }
            else -> onShortcut?.invoke(action, phase)
        }
    }

    /** After a step or tick: the "hold to quit" cue, and the next tick. */
    private fun settle() {
        val armed = slots.values.any { it.engine.armedAction == END_STREAM }
        if (armed != exitArmed) {
            exitArmed = armed
            onExitArmed?.invoke(armed)
        }
        mainHandler.removeCallbacks(tick)
        val due = slots.values.mapNotNull { it.engine.nextDue() }.minOrNull() ?: return
        mainHandler.postDelayed(tick, (due - SystemClock.uptimeMillis()).coerceAtLeast(0))
    }

    /**
     * One joystick MotionEvent — routed to the producing device's own [Gamepad.AxisMapper] (per-device
     * state). Returns true if consumed. Only a real gamepad drives a pad: a DualSense/DS4 motion-sensor
     * sibling node classifies as bare joystick (no GAMEPAD source class) and reports every pad axis as
     * 0, so [isForwardable] filters it out before it can open a slot or clobber axes.
     */
    fun onMotion(event: MotionEvent): Boolean {
        if (!event.isFromSource(InputDevice.SOURCE_JOYSTICK)) return false
        if (event.actionMasked != MotionEvent.ACTION_MOVE) return false
        val dev = event.device ?: return false
        if (!isForwardable(dev)) return false
        // A resting controller's drift opens nothing; past half its travel it is a press.
        val slot = slotFor(dev, press = pastHalf(event)) ?: return true
        if (ringOpen) {
            aimRing(slot, event.getAxisValue(MotionEvent.AXIS_X), event.getAxisValue(MotionEvent.AXIS_Y))
            return true
        }
        if (forwarding) slot.mapper.onMotion(event)
        return true
    }

    /** [slot]'s left stick over the open ring, [x] and [y] in -1..1 with +y down. */
    private fun aimRing(slot: Slot, x: Float, y: Float) {
        slot.ringAim.to(x, y)?.let { onRingNav?.invoke(it) }
    }

    /**
     * The controller currently mapped to wire pad [pad], for feedback routing; null if that index
     * holds no live slot (a pad that just unplugged — the update is then dropped) OR the slot is
     * an [ExternalPad] (its synthetic id resolves to no InputDevice, so rumble binds naturally
     * fall through to the capture link's own feedback path). Read from the feedback poll threads.
     */
    fun deviceForPad(pad: Int): InputDevice? {
        for ((deviceId, slot) in slots) {
            if (slot.index == pad) return InputDevice.getDevice(deviceId)
        }
        return null
    }

    /** Whether ANY live slot currently holds wire pad [pad]. Read from the phone-gyro thread. */
    fun padPresent(pad: Int): Boolean = slots.values.any { it.index == pad }

    /**
     * Whether wire sends are on at all — the forwarding preference AND the session's GAMEPAD
     * grant. For the writers that ride the pad planes from OUTSIDE this router (the phone-gyro
     * mirror), which must stand down with it. Read from the sensor thread.
     */
    fun sendsEnabled(): Boolean = forwarding

    /** Wire pad indices of the open slots, a bit per pad. */
    fun padMask(): Int = slots.values.fold(0) { m, s -> m or (1 shl s.index) }

    /**
     * Whether wire pad [pad]'s motion already comes from the controller's OWN IMU — a capture
     * link's pad (USB DualSense / SC2, opened with `ownMotion`), or a real controller whose gyro
     * [PadSensors] is reading through the platform sensor framework (a Bluetooth DualSense /
     * Switch Pro / 8BitDo). The on-screen pad has none, so the phone's gyro may speak for it.
     * The phone-gyro mirror stands down for the rest: two motion writers on one wire pad would
     * fight, and the pad's own IMU is the one attached to the player's hands.
     * Read from the phone-gyro thread (both tables are concurrent).
     */
    fun padHasOwnMotion(pad: Int): Boolean =
        slots.any { (id, slot) -> slot.index == pad && (slot.ownMotion || id in sensorDevices) }

    /**
     * Declare (or withdraw) that real controller [deviceId] is sourcing its own rotation — see
     * [padHasOwnMotion]. Called by [PadSensors] as it registers and unregisters listeners, on the
     * main thread; read from the phone-gyro thread, hence the concurrent set. Keyed by device
     * rather than by pad index so a controller that changes wire index (a lower one freed up while
     * it was captured) carries the fact with it.
     */
    fun setDeviceHasSensorMotion(deviceId: Int, has: Boolean) {
        if (has) sensorDevices.add(deviceId) else sensorDevices.remove(deviceId)
        // This is the first moment we know a Bluetooth pad actually HAS a gyro — `openSlot` only
        // knows what kind it declared. So it is the honest place to raise the notice when that
        // gyro has nowhere to go, and the only one that cannot nag about a pad that never had one.
        if (has && forwarding && slots[deviceId]?.motionReaches == false) {
            onMotionUnreachable?.invoke()
        }
    }

    /**
     * One motion sample from real controller [deviceId]'s own sensors, on whatever wire index its
     * slot currently holds — [ExternalPad.motion] for pads the input stack still owns. Silently
     * drops when the slot is gone (unplugged, or claimed by a capture link between the sensor
     * callback and here) rather than writing to an index that may already belong to someone else,
     * when the pad's host backend has no motion plane ([Slot.motionReaches]), and while the ring
     * is open. Called from [PadSensors]' sensor thread.
     */
    fun deviceMotion(deviceId: Int, gyro: IntArray, accel: IntArray) {
        val slot = slots[deviceId] ?: return
        if (slot.motionReaches) slot.touchMotion.motion(gyro, accel)
    }

    /** The wire pad [deviceId] holds, or null without a slot. */
    fun padOf(deviceId: Int): Int? = slots[deviceId]?.index

    /**
     * Whether [deviceId]'s touchpad goes to its pad: the host builds this pad as a kind that has
     * one, or will once the controller has joined. A pad declared as anything else keeps its
     * touchpad as the system's pointer.
     */
    fun takesTouch(deviceId: Int): Boolean {
        val dev = InputDevice.getDevice(deviceId) ?: return false
        return Gamepad.hasTouchpad(dev) && isForwardable(dev) &&
            (slots[deviceId]?.declared ?: declaredFor(dev)) in TOUCHPAD_PREFS
    }

    /**
     * One touchpad contact from real controller [deviceId] — [ExternalPad.touch] for a pad the
     * input stack still owns. A finger that lands joins the controller, as a button press does.
     */
    fun deviceTouch(deviceId: Int, finger: Int, active: Boolean, x: Int, y: Int) {
        val slot = if (active) slotFor(InputDevice.getDevice(deviceId), press = true) else slots[deviceId]
        slot?.touchMotion?.touch(finger, active, x, y)
    }

    /** The click of [deviceId]'s touchpad, which Android reports as a mouse button. It is a button
     *  of the pad like any other, shortcuts included. */
    fun deviceTouchClick(deviceId: Int, down: Boolean) {
        slotButton(slots[deviceId] ?: return, Gamepad.BTN_TOUCHPAD, down, send = true)
    }

    /**
     * Open a slot for each numbered controller someone pressed before this stream and send it a
     * neutral frame. The host builds a pad at its first frame, so a game that reads controllers
     * only as it starts finds these. Call once the router's listeners are set.
     */
    fun wakeHeld() {
        for (dev in Gamepad.pads()) {
            if (PlayerNumbers.board.card(dev.id)?.pressed != true) continue
            val slot = slotFor(dev, press = false) ?: continue
            if (forwarding) NativeBridge.nativeSendGamepadAxis(handle, Gamepad.AXIS_LS_X, 0, slot.index)
        }
    }

    /** Snapshot of the REAL controllers currently forwarded, as deviceIds — the set [PadSensors]
     *  sweeps at start. */
    fun forwardedDevices(): List<Int> = slots.keys.filter { it >= 0 }

    /**
     * A synthetic pad occupying a wire slot without an Android [InputDevice] — a capture link's
     * (the as-is Steam Controller 2 passthrough, USB/BLE claimed directly and invisible to the
     * input stack, or a captured Sony pad) or the on-screen pad. Shares the real slots'
     * lifecycle: its player number's index, Arrival-before-input, held-state flush + Remove or a
     * hold on [close], and its own shortcuts engine.
     */
    inner class ExternalPad internal constructor(
        private val syntheticId: Int,
        val index: Int,
    ) {
        // Live lookup instead of a captured reference: after [close] (or a router release) the
        // slot is gone from the table and every entry point below degrades to a safe no-op.
        private val slot get() = slots[syntheticId]

        private val motionReaches get() = slot?.motionReaches == true

        /** The kind the host was told to build, which [setPadType] moves for a [TypedLink]. */
        val declared: Int get() = slot?.declared ?: Gamepad.PREF_AUTO

        /** One button transition (a wire [Gamepad].BTN_* bit). On-change only — the caller diffs. */
        fun button(bit: Int, down: Boolean) {
            slot?.let { slotButton(it, bit, down, send = true) }
        }

        /**
         * One axis update ([Gamepad].AXIS_*: stick i16 +y=up / trigger 0..255). On-change only.
         * Dropped while the ring owns the pad, like a button: [setRingOpen] zeroed the axes on
         * the wire, and a stick still held under the ring must not write over that.
         */
        fun axis(id: Int, value: Int) {
            if (forwarding && !ringOpen) slot?.mapper?.sendAxis(id, value)
        }

        /** The left stick of one report, in [axis]'s units: it aims the ring while that is open. */
        fun aim(x: Int, y: Int) {
            if (ringOpen) slot?.let { aimRing(it, x / 32767f, -y / 32767f) }
        }

        /** The pad's identity, for the host's virtual pad ([NativeBridge.nativeSendPadIdentity]). */
        fun identity(puckSlot: Int, serial: String, replies: ByteArray) {
            if (slot != null && forwarding) {
                NativeBridge.nativeSendPadIdentity(handle, index, puckSlot, serial, replies)
            }
        }

        /**
         * The pad's battery and plugs as its latest report has them, null where it names none.
         * Call per report: what goes out is a change or one of [PadStatusGate]'s repeats. No
         * input, so an open ring does not hold it.
         */
        fun status(now: PadStatus?) {
            val s = slot
            if (now == null || s == null || !forwarding) return
            if (s.statusGate.due(now, SystemClock.uptimeMillis())) {
                NativeBridge.nativeSendPadStatus(handle, index, now.battery, now.flags)
            }
        }

        /** One raw HID report, forwarded verbatim for the host's as-is virtual pad. */
        fun hidReport(buf: java.nio.ByteBuffer, len: Int) {
            if (slot != null && forwarding) NativeBridge.nativeSendPadHidReport(handle, index, buf, len)
        }

        /** One touchpad contact on the rich plane: [finger] 0/1, x/y normalized 0..65535 in
         *  SCREEN convention (+y down); `active = false` lifts the finger. On-change only.
         *  Dropped while the ring owns the pad: [setRingOpen] lifted what was down. */
        fun touch(finger: Int, active: Boolean, x: Int, y: Int) {
            slot?.touchMotion?.touch(finger, active, x, y)
        }

        /** One motion sample on the rich plane (gyro pitch/yaw/roll + accel, raw device i16
         *  units — the host passes them straight into the virtual pad's report). Per report.
         *  Dropped while the ring owns the pad: [setRingOpen] stopped the rotation. */
        fun motion(gyro: IntArray, accel: IntArray) {
            if (motionReaches) slot?.touchMotion?.motion(gyro, accel)
        }

        /**
         * Lift everything the pad holds and keep it plugged in on the host, on its index and its
         * player number. For a link that gives the physical pad away for a while. Main thread.
         */
        fun rest() {
            val s = slot ?: return
            apply(s, s.engine.flush())
            releaseHeld(s)
            settle()
        }

        /** Flush held state, signal the removal, and free the wire index. Idempotent. */
        fun close() = closeSlot(syntheticId)
    }

    /**
     * Open a slot for a synthetic pad of kind [pref] on its player number's index; null when every
     * number is taken. Called from the main thread and from the capture links' own threads
     * ([Sc2Capture], [DsCapture]).
     *
     * With [typed] it declares what a framework controller would: the kind an index a held number
     * kept was built as, else the one the Controller type names. Without, it declares [pref].
     *
     * [ownMotion] says whether the pad has an IMU at all ([padHasOwnMotion]): true for every
     * capture link (the Steam Controller 2's rides in its passthrough report), false only for
     * the on-screen pad, which the phone's own gyro may then drive.
     */
    fun openExternal(pref: Int, typed: TypedLink? = null, ownMotion: Boolean = true): ExternalPad? {
        // Synthetic ids live below any real InputDevice id (those are positive), so they can't
        // collide and InputDevice.getDevice(id) resolves them to null for the feedback path.
        val syntheticId = EXTERNAL_ID_BASE - externals.getAndIncrement()
        val card = PlayerNumbers.connectedExternal(syntheticId, pref).card(syntheticId) ?: return null
        val index = (card.number ?: return null) - 1
        val kept = held.remove(index)
        val declared = if (typed == null) pref else kept ?: declaredKind(padType, typed.own)
        plugExternal(syntheticId, index, declared, typed, ownMotion)
        return ExternalPad(syntheticId, index)
    }

    /** Declare a synthetic pad to the host as kind [pref] and put its slot in the table. */
    private fun plugExternal(id: Int, index: Int, pref: Int, typed: TypedLink?, ownMotion: Boolean) {
        val placed = PlayerNumbers.board.card(id)?.placed == true
        if (forwardingSetting) NativeBridge.nativeSendGamepadArrival(handle, pref, arrivalFlags(index, placed))
        // Asked off the kind this pad just DECLARED — not off the session's resolved backend,
        // which under Automatic answers for whichever pad happened to be active at dial time. A
        // Steam Controller's motion rides in its raw report, so only a typed link gets the notice.
        val motionReaches = NativeBridge.nativePadMotionReaches(handle, pref)
        if (forwarding && typed != null && !motionReaches) onMotionUnreachable?.invoke()
        slots[id] = Slot(
            index,
            Gamepad.AxisMapper(handle, index),
            motionReaches,
            hasMuteButton = typed?.hasMute ?: (pref == Gamepad.PREF_DUALSENSE || pref == Gamepad.PREF_DUALSENSEEDGE),
            ownMotion = ownMotion,
            declared = pref,
            typed = typed,
            engine = newEngine(),
            touchMotion = newTouchMotion(index),
        )
        pushSc2Gate()
    }

    /**
     * Take a physical controller a capture link just claimed out of the slots and the player
     * numbers, slot or not, before the link's [ExternalPad] opens: its number goes to the capture
     * rather than to the system's later removal callback. Safe to over-match: a same-VID/PID
     * sibling that still exists as an InputDevice rejoins the numbers and reopens a slot on its
     * next input event. Main thread, like the hot-plug callbacks.
     */
    fun releaseDevice(deviceId: Int) {
        if (slots.containsKey(deviceId)) closeSlot(deviceId) else PlayerNumbers.gone(deviceId)
    }

    /**
     * Emulate [pref] for the rest of this stream. The host builds a pad from its Arrival and never
     * swaps a built one, so each controller whose declared kind moves is closed and reopened: the
     * framework's and a [TypedLink]'s. Main thread.
     */
    fun setPadType(pref: Int) {
        padType = pref
        for (id in forwardedDevices()) {
            val dev = InputDevice.getDevice(id) ?: continue
            if (slots[id]?.declared == declaredFor(dev)) continue
            closeSlot(id, leaves = false)
            openSlot(dev)
        }
        for ((id, slot) in slots.toMap()) {
            val typed = slot.typed ?: continue
            val kind = declaredKind(padType, typed.own)
            if (slot.declared == kind) continue
            closeSlot(id, leaves = false)
            plugExternal(id, slot.index, kind, typed, slot.ownMotion)
            typed.onRetyped()
        }
    }

    /** Whether [setPadType] has a controller to change: a framework one or a [TypedLink]'s. */
    fun takesPadType(): Boolean = slots.any { (id, slot) -> id >= 0 || slot.typed != null }

    /** The kind [dev] declares; its own comes from its VID/PID. */
    private fun declaredFor(dev: InputDevice): Int = declaredKind(padType, Gamepad.prefFor(dev))

    /**
     * Flush + drop every slot, end every hold, and unregister the hot-plug listener. Call on session
     * teardown, AFTER the feedback poll threads are joined (they read [deviceForPad]).
     */
    fun release() {
        inputManager?.unregisterInputDeviceListener(listener)
        // Snapshot the ids first — closeSlot mutates the map.
        val ids = slots.keys.toList()
        for (id in ids) closeSlot(id, leaves = false)
        mainHandler.removeCallbacks(tick) // no hold fires after teardown
        // A hold ends with its session.
        PlayerNumbers.unlisten(onBoard)
        held.clear()
        PlayerNumbers.playing(false)
        // A capture link's pad and the on-screen pad exist only in a stream.
        ids.filter { it < 0 }.forEach { PlayerNumbers.gone(it) }
    }

    // ---- slots ----

    /** A real, non-virtual controller we forward — its source classes include GAMEPAD (excludes a pad's bare-joystick sensor node). */
    private fun isForwardable(dev: InputDevice): Boolean =
        !dev.isVirtual && dev.sources and InputDevice.SOURCE_GAMEPAD == InputDevice.SOURCE_GAMEPAD

    /**
     * The slot for [dev], opening one (and declaring the pad) if this device is unseen; null when [dev]
     * isn't a forwardable controller, has no number ([press] gives a resting one its number), or
     * every number is taken. The [isForwardable] gate lives here — the single lazy-open chokepoint
     * [onButton], [onTriggerKey] and [onMotion] funnel through — so no entry point can open a
     * phantom slot for a virtual/non-gamepad source ([setPadType] calls [openSlot] directly, only
     * for a device that already held a slot).
     */
    private fun slotFor(dev: InputDevice?, press: Boolean): Slot? {
        if (dev == null) return null
        slots[dev.id]?.let { return it }
        if (!isForwardable(dev)) return null
        val card = PlayerNumbers.connected(dev).card(dev.id)
        val numbered = card?.number != null || (press && PlayerNumbers.pressed(dev.id).card(dev.id)?.number != null)
        if (!numbered) return null
        return openSlot(dev)
    }

    /**
     * Open a slot for [dev] on its number's wire index, declaring its kind ([NativeBridge.nativeSendGamepadArrival])
     * before any input so the host builds a matching virtual device (mixed types across pads). An
     * index a held number kept is resumed as the kind the host already built there, so the game
     * keeps its pad. Idempotent; null when [dev] has no number.
     */
    private fun openSlot(dev: InputDevice): Slot? {
        slots[dev.id]?.let { return it }
        val card = PlayerNumbers.board.card(dev.id) ?: return null
        val index = (card.number ?: return null) - 1
        if (slots.values.any { it.index == index }) return null
        val pref = held.remove(index) ?: declaredFor(dev)
        if (forwardingSetting) NativeBridge.nativeSendGamepadArrival(handle, pref, arrivalFlags(index, card.placed))
        // The bundle names the device behind each wire pad. No native library in a JVM test.
        runCatching {
            NativeBridge.nativeLogCaps(
                "pad $index: \"${dev.name}\" ${"%04x:%04x".format(dev.vendorId, dev.productId)} " +
                    "sources=0x${dev.sources.toString(16)} kind=$pref forwarding=$forwarding",
            )
        }
        // Asked here, off the kind this pad just DECLARED — not off the session's resolved backend,
        // which under Automatic answers for whichever pad happened to be active at dial time. Held
        // for the slot's life; the sensor path reads it on every sample.
        val map = Gamepad.padMap(dev)
        val slot = Slot(
            index,
            Gamepad.AxisMapper(handle, index, map),
            NativeBridge.nativePadMotionReaches(handle, pref),
            // The only route to BTN_MISC1 on this path is GENERIC_SONY's `0x13e` row, so the
            // report order IS the answer — and unlike `pref` it survives the user pinning every
            // pad to one type, which would otherwise cost a DualSense its mute button.
            hasMuteButton = map.buttons == Gamepad.PadButtons.GENERIC_SONY,
            declared = pref,
            engine = newEngine(),
            touchMotion = newTouchMotion(index),
        )
        slots[dev.id] = slot
        // After the table holds the slot, so a listener that sends on this device the moment it is
        // told ([PadSensors]) finds an index to send on rather than dropping its first samples.
        onSlotOpened?.invoke(dev.id)
        return slot
    }

    /**
     * Flush a slot's held wire state (so nothing sticks host-side), then signal the removal, or keep
     * the index when the rules hold the number of a controller that [leaves]. Safe against an
     * already-gone device — the flush emits wire events only, no device access.
     */
    private fun closeSlot(deviceId: Int, leaves: Boolean = true) {
        val slot = slots.remove(deviceId) ?: return
        // A held Guide or key combination comes up, an owed tap release goes out now.
        apply(slot, slot.engine.flush())
        releaseHeld(slot)
        if (leaves && PlayerNumbers.gone(deviceId).holds(slot.index)) {
            held[slot.index] = slot.declared
        } else if (forwardingSetting) {
            NativeBridge.nativeSendGamepadRemove(handle, slot.index)
        }
        settle()
        // Release this controller's feedback bindings (close its lights session / cancel rumble).
        onSlotClosed?.invoke(deviceId)
    }

    /** A new slot's engine. Opening the ring counts only while something opens it. */
    private fun newEngine() = Shortcuts.Engine(
        shortcuts.filter { it.action != Shortcuts.Action.Ring || onRingChord != null },
        Shortcuts.Device.PAD,
    )

    /** The touch contacts and motion of a new slot on wire pad [index]. */
    private fun newTouchMotion(index: Int) = PadTouchMotion(
        masked = { ringOpen },
        sendTouch = { finger, active, x, y ->
            if (forwarding) NativeBridge.nativeSendPadTouch(handle, index, finger, active, x, y)
        },
        sendMotion = { gyro, accel ->
            if (forwarding) {
                NativeBridge.nativeSendPadMotion(
                    handle, index,
                    gyro[0], gyro[1], gyro[2],
                    accel[0], accel[1], accel[2],
                )
            }
        },
    )

    /** Lift every held button and touch contact, zero the axes/HAT dpad and stop the rotation for
     *  [slot] (wire events only, all on its index). */
    private fun releaseHeld(slot: Slot) {
        var bits = slot.held
        while (bits != 0) {
            val bit = bits and -bits // lowest set bit
            if (forwarding && !localOnly(slot, bit)) {
                NativeBridge.nativeSendGamepadButton(handle, bit, false, slot.index)
            }
            bits = bits and bit.inv()
        }
        slot.held = 0
        if (forwarding) slot.mapper.reset() // zero sticks/triggers + release the HAT dpad
        slot.touchMotion.release()
    }

    /** A stick or trigger past half its travel: a press, as the rules count one. */
    private fun pastHalf(event: MotionEvent): Boolean = PRESS_AXES.any { abs(event.getAxisValue(it)) > 0.5f }

    // `internal` rather than private: the pure helpers are the only part of this router a JVM
    // unit test can reach; everything else needs an InputManager, a main Looper and live
    // InputDevices. Still invisible to :app, which is what private bought.
    internal companion object {
        /** Mirror of `punktfunk-core::input::ARRIVAL_FLAG_PLACED`: the person placed this pad. */
        const val ARRIVAL_FLAG_PLACED = 1 shl 10

        /** The kind a controller of kind [own] declares: its own on Automatic, else the kind the
         *  Controller type [setting] names. */
        internal fun declaredKind(setting: Int, own: Int): Int =
            if (setting == Gamepad.PREF_AUTO) own else setting

        /** The kinds whose virtual pad has a touchpad that takes contacts. */
        private val TOUCHPAD_PREFS =
            setOf(Gamepad.PREF_DUALSENSE, Gamepad.PREF_DUALSENSEEDGE, Gamepad.PREF_DUALSHOCK4)

        /** The axes whose travel counts as a press. */
        private val PRESS_AXES = intArrayOf(
            MotionEvent.AXIS_X, MotionEvent.AXIS_Y, MotionEvent.AXIS_Z, MotionEvent.AXIS_RZ,
            MotionEvent.AXIS_LTRIGGER, MotionEvent.AXIS_RTRIGGER, MotionEvent.AXIS_HAT_X, MotionEvent.AXIS_HAT_Y,
        )

        /**
         * The arrival's `pad` word for wire pad [index]. Unplaced it is the index alone, as an
         * older host reads it; placed adds [ARRIVAL_FLAG_PLACED], which such a host masks away.
         */
        internal fun arrivalFlags(index: Int, placed: Boolean): Int =
            index or if (placed) ARRIVAL_FLAG_PLACED else 0

        /** The C ABI's `PUNKTFUNK_SC2_GATE_*` bits, for [NativeBridge.nativeSetSc2Gate]. */
        const val SC2_GATE_MASKED = 1
        const val SC2_GATE_SYSTEM_LOCAL = 2
        const val SC2_GATE_CHORDS = 4

        /** A sector, once engaged, keeps the stick until the angle is this far past its 30° edge —
         *  a thumb resting between two slots would otherwise flicker between them. */
        const val SECTOR_OVERLAP_DEG = 5.0

        /**
         * The ring slot the left stick points at, given the sector already engaged: past the dead
         * zone by MAGNITUDE (a diagonal counts) the angle falls into one of six 60° sectors centred
         * on the slots, slot `k` at `-90° + 60°·k`, 12 o'clock first, clockwise. The Kotlin half of
         * `pf_client_core::menu_nav::ring_sector` — same 0.5 engage / 0.3 release thresholds, so
         * the dial feels identical on a phone and on a Steam Deck. [MotionEvent.AXIS_Y] is +down,
         * which is already the screen's own sense.
         */
        fun ringSector(x: Float, y: Float, current: Int?): Int? {
            if (hypot(x, y) <= (if (current == null) 0.5f else 0.3f)) return null
            // Degrees clockwise from 12 o'clock, so slot k's centre is at 60·k. atan2 spans
            // (-180°, 180°], so the +90 turn can only reach -90 — one wrap covers it.
            var deg = Math.toDegrees(atan2(y.toDouble(), x.toDouble())) + 90.0
            if (deg < 0) deg += 360.0
            if (current != null) {
                // Signed distance from the engaged slot's centre, folded into ±180°.
                val off = (deg - 60.0 * current + 540.0) % 360.0 - 180.0
                if (abs(off) <= 30.0 + SECTOR_OVERLAP_DEG) return current
            }
            return ((deg + 30.0) / 60.0).toInt() % 6
        }

        private val END_STREAM = Shortcuts.Action.Slot(SlotId.EndStream)

        /**
         * A synthetic tap's wire events as (bit, down, after ms) — pf-client-core's
         * `pad_events`: each press [Shortcuts.TAP_PRESS_MS] after the one before, then every
         * release together, last pressed first. Apart, because core folds per-transition sends
         * into one state, and because a chord's first button has to be held before its second
         * counts. A [android.os.Handler] runs equal delays in the order they were posted.
         */
        internal fun tapEvents(presses: List<Int>): List<Triple<Int, Boolean, Long>> {
            val downs = presses.mapIndexed { i, bit -> Triple(bit, true, i * Shortcuts.TAP_PRESS_MS) }
            val up = presses.size * Shortcuts.TAP_PRESS_MS
            return downs + presses.reversed().map { Triple(it, false, up) }
        }

        /**
         * Whether a key from a device with no slot yet opens one: a `KEYCODE_BUTTON_*` key, or any
         * pad key from a device with a stick. A TV remote's D-pad, OK and Back stay keys.
         */
        internal fun opensSlotOnKey(gamepadButton: Boolean, hasStick: Boolean): Boolean =
            gamepadButton || hasStick

        /** Synthetic slot-key base for [ExternalPad]s — below every real (positive) InputDevice id. */
        const val EXTERNAL_ID_BASE = -1000
    }
}
