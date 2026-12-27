package io.unom.punktfunk.kit

import android.content.Context
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbManager
import android.os.Build
import android.os.CombinedVibration
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.util.Log
import android.view.InputDevice
import java.util.concurrent.Executors
import java.util.concurrent.Future
import java.util.concurrent.TimeUnit
import kotlin.math.roundToInt

/**
 * Plays the console's cues ([Feel]) on what the player holds. A cue for a controller goes to the
 * first of these the driving pad has:
 *
 * 1. a captured Steam Controller's own haptics;
 * 2. a Razer Kishi's voice coils, as in a stream;
 * 3. a Bluetooth DualSense's voice coils, once [DsBtCues] has reached the pad;
 * 4. the pad's motors, as Android reports them;
 * 5. the voice coils of a wired DualSense whose motors Android does not report;
 * 6. this device's own vibrator, which a clip-on pad without motors leaves in the hands.
 *
 * With "Rumble on this device" on, this device's vibrator plays every one of these cues as well.
 *
 * A wired DualSense with motors stays on them. Its firmware mutes the coils' audio path after a
 * rumble, and only the pad's HID interface, which the kernel holds in the menus, opens it again.
 * Over Bluetooth every report opens it.
 *
 * The newest cue replaces one still playing. All of it runs on one thread: finding and driving a
 * vibrator are binder calls. A voice-coil lane opens on a cue, closes [LINGER_MS] after its last
 * one, and never asks for USB or Bluetooth access. [release] hands every pad to a stream.
 */
object FeelPlayer {
    /** What is in the player's hands, and which of a DualSense's audio lanes are turned on. */
    class Held(
        /** The driving pad's `InputDevice` id. */
        val padId: Int,
        /** The captured Steam Controller that drives the menu, else null. */
        val steam: Sc2Capture?,
        /** "DualSense over USB" is on: a wired one's audio stream may be opened. */
        val usb: Boolean,
        /** "Controller haptics" may use the coils. */
        val coils: Boolean,
        /** The speaker volume, 0 to 100, of the pad with this `vendor:product:name` key. */
        val speaker: (padKey: String) -> Int,
        /** "Rumble on this device" is on: its vibrator plays a controller's cue too. */
        val mirror: Boolean,
        /** The system's touch feedback is on. */
        val touchFeedback: Boolean,
    )

    private const val TAG = "pf.feel"

    /** How long a voice-coil lane stays open after its last cue: the next one starts without delay. */
    private const val LINGER_MS = 5_000L

    /** The longest a starting stream waits for a lane to close. */
    private const val RELEASE_WAIT_MS = 500L

    /** Added to a cue's length before it counts as over. */
    private const val TAIL_MS = 60L

    private val thread = Executors.newSingleThreadScheduledExecutor { r ->
        Thread(r, "pf-feel").apply { isDaemon = true }
    }

    /** The cue asked for last; an older one still waiting for the thread is dropped. */
    @Volatile private var newest: Feel? = null

    // Everything below belongs to the thread.

    /** What ends the cue being played, and when it ends by itself (`elapsedRealtime`). */
    private val stops = ArrayList<() -> Unit>()
    private var until = 0L

    /** The rest of a cue this thread times itself, step by step. */
    private val steps = ArrayList<Future<*>>()

    private var kishi: KishiCoils? = null

    /** The wired DualSense whose cue lane is open, by its USB path, and its connection. */
    private var wired: Pair<String, UsbDeviceConnection>? = null

    /** The Bluetooth DualSense whose cue lane is open or opening. Native code holds one lane, so
     *  this or [wired] is null. */
    private var bluetooth: DsBtCues? = null

    /** Pads whose lane failed, by USB path or, over Bluetooth, by [btKey]. A pad that is plugged in
     *  or connected again gets a new one. */
    private val refused = HashSet<String>()
    private var closing: Future<*>? = null

    /** Play [feel] on what [held] names. Returns at once. */
    fun play(context: Context, feel: Feel, held: Held) {
        val app = context.applicationContext
        newest = feel
        thread.execute {
            if (newest !== feel) return@execute
            runCatching { render(app, feel, held) }.onFailure { Log.w(TAG, "cue ${feel.key} did not play", it) }
        }
    }

    /** Stop the cue being played and close every lane, for a stream that takes the pads now. */
    fun release() {
        runCatching { alone {}.get(RELEASE_WAIT_MS, TimeUnit.MILLISECONDS) }
    }

    /** Run [block] on the cues' own thread with every lane closed. A cue asked for meanwhile is dropped. */
    fun alone(block: () -> Unit): Future<*> {
        newest = null
        return thread.submit {
            runCatching { quiet() }
            closeLanes()
            block()
            newest = null
        }
    }

    private fun render(context: Context, feel: Feel, held: Held) {
        quiet()
        val onPad = !feel.onBody && playPad(context, feel, held)
        if (!playsOnBody(feel.onBody, onPad, held.mirror, held.touchFeedback)) return
        deviceBodyVibrator(context)?.let { playBody(it, feel, asRumble = !feel.onBody && held.mirror) }
    }

    /** False when nothing on the driving pad plays [feel]. */
    private fun playPad(context: Context, feel: Feel, held: Held): Boolean {
        held.steam?.let {
            playSteam(it, feel)
            return true
        }
        val pad = InputDevice.getDevice(held.padId) ?: return false
        if (playKishi(context, pad, feel) || playBluetooth(context, pad, feel, held)) return true
        val motors = playMotors(pad, feel)
        return playWired(context, pad, feel, held, motors) || motors
    }

    /** Silence what still plays: the next cue may go to another actuator. */
    private fun quiet() {
        steps.forEach { it.cancel(false) }
        steps.clear()
        if (SystemClock.elapsedRealtime() < until) stops.forEach { it() }
        stops.clear()
    }

    /** [feel] started on an actuator that [stop] silences. A cue can play on the pad and the body. */
    private fun playing(feel: Feel, stop: () -> Unit) {
        val end = maxOf(
            feel.beats.maxOfOrNull { it.at + it.len } ?: 0,
            feel.motors.maxOfOrNull { it.at + it.ms } ?: 0,
        )
        until = SystemClock.elapsedRealtime() + end + TAIL_MS
        stops += stop
    }

    private fun after(ms: Int, step: () -> Unit) {
        steps += thread.schedule(step, ms.toLong(), TimeUnit.MILLISECONDS)
    }

    // ---- vibrators ----

    /** The cue on this device's vibrator: a controller's [asRumble], a finger's as touch feedback. */
    private fun playBody(v: Vibrator, feel: Feel, asRumble: Boolean) {
        val effect = when (val buzz = bodyBuzz(feel.beats, tapsOf(v), v.hasAmplitudeControl())) {
            null -> return
            is Buzz.Wave -> buzz.effect()
            is Buzz.Once -> VibrationEffect.createOneShot(buzz.ms, VibrationEffect.DEFAULT_AMPLITUDE)
            is Buzz.Taps -> {
                if (Build.VERSION.SDK_INT < 30) return
                val taps = VibrationEffect.startComposition()
                for (t in buzz.taps) taps.addPrimitive(t.kind.primitive, t.scale, t.delayMs)
                taps.compose()
            }
        }
        if (asRumble) v.rumble(effect) else v.vibrate(effect)
        playing(feel, v::cancel)
    }

    /** The tuned clicks [v] has, each with its length. Android 11 does not tell the length. */
    private fun tapsOf(v: Vibrator): Map<TapKind, Int> {
        if (Build.VERSION.SDK_INT < 30) return emptyMap()
        val kinds = TapKind.entries.filter {
            it.sdk <= Build.VERSION.SDK_INT && v.areAllPrimitivesSupported(it.primitive)
        }
        if (Build.VERSION.SDK_INT < 31 || kinds.isEmpty()) return kinds.associateWith { 0 }
        val lengths = v.getPrimitiveDurations(*IntArray(kinds.size) { kinds[it].primitive })
        return kinds.withIndex().associate { (i, kind) -> kind to lengths[i] }
    }

    /**
     * False when Android reports no motor for [pad]. Of two motors the first is the light one, as
     * `GamepadFeedback` assumes for a stream's rumble. One motor, or a pad without levels, plays the
     * stronger of the two parts.
     */
    private fun playMotors(pad: InputDevice, feel: Feel): Boolean {
        val both = motorWave(feel.motors) { maxOf(it.low, it.high) }
        if (Build.VERSION.SDK_INT < 31) {
            @Suppress("DEPRECATION")
            val v = pad.vibrator
            if (!v.hasVibrator()) return false
            v.vibrate((both ?: return true).effect())
            playing(feel, v::cancel)
            return true
        }
        val vm = pad.vibratorManager
        val ids = vm.vibratorIds
        if (ids.isEmpty()) return false
        if (both == null) return true
        val parts = CombinedVibration.startParallel()
        if (ids.size >= 2 && ids.all { vm.getVibrator(it).hasAmplitudeControl() }) {
            motorWave(feel.motors) { it.high }?.let { parts.addVibrator(ids[0], it.effect()) }
            motorWave(feel.motors) { it.low }?.let { parts.addVibrator(ids[1], it.effect()) }
        } else {
            for (id in ids) parts.addVibrator(id, both.effect())
        }
        vm.vibrate(parts.combine())
        playing(feel, vm::cancel)
        return true
    }

    private fun Buzz.Wave.effect(): VibrationEffect =
        VibrationEffect.createWaveform(timings.toLongArray(), amplitudes.toIntArray(), -1)

    // ---- a captured Steam Controller ----

    /** The 2015 pad's trackpads take pulse trains, the newer pad's grips a level until the next. */
    private fun playSteam(pad: Sc2Capture, feel: Feel) {
        if (pad.classic) {
            for (p in NativeBridge.nativeFeelPulses(feel.key).toList().chunked(5)) {
                val (at, side, onUs, offUs, count) = p
                after(at) { pad.menuPulse(side, onUs, offUs, count) }
            }
            return
        }
        for (m in fitted(feel.motors)) {
            after(m.at) { pad.menuRumble(word(m.low), word(m.high)) }
            after(m.at + m.ms) { pad.menuRumble(0, 0) }
        }
        playing(feel) { pad.menuRumble(0, 0) }
    }

    private fun word(level: Float) = (level * 0xFFFF).roundToInt()

    // ---- voice coils ----

    private fun playKishi(context: Context, pad: InputDevice, feel: Feel): Boolean {
        val coils = kishi ?: KishiCoils(context).also { kishi = it }
        if (!coils.plays(pad)) {
            val dev = coils.grantedFor(pad) ?: return false
            coils.stop()
            if (!opened(dev) { coils.start(dev) }) return false
        }
        coils.play(NativeBridge.nativeFeelCoils(feel.key, KishiCoils.RATE))
        playing(feel) { coils.play(ShortArray(0)) }
        closeLater()
        return true
    }

    /**
     * The cue on a Bluetooth DualSense's coils, with its speaker's part. False leaves it to the
     * motors: the first cue only asks for the lane, and a pad without the permission, or whose lane
     * failed, stays on them.
     */
    private fun playBluetooth(context: Context, pad: InputDevice, feel: Feel, held: Held): Boolean {
        val model = DsBluetooth.modelOf(pad) ?: return false
        val attached = usb(context).deviceList.values.map { it.vendorId to it.productId }
        if (!held.coils) {
            // The lane's reports would mute the motors.
            if (bluetooth != null) closeDualSense()
            return false
        }
        if (!overBluetooth(pad.vendorId, pad.productId, attached)) return false
        if (btKey(pad.id) in refused || !DsBluetooth.usable(context)) return false
        val lane = bluetooth?.takeIf { it.padId == pad.id } ?: run {
            closeDualSense()
            DsBtCues(context, pad, model, thread).also {
                bluetooth = it
                it.open()
            }
        }
        closeLater()
        if (lane.play(feel.key, held.speaker(padKey(pad)))) {
            playing(feel) { NativeBridge.nativePadCue(feel.key, false, 0) }
            return true
        }
        if (lane.failed) {
            refused += btKey(pad.id)
            closeDualSense()
        }
        return false
    }

    private fun btKey(padId: Int) = "bluetooth $padId"

    /** The console's key for [pad]. */
    private fun padKey(pad: InputDevice) = "${pad.vendorId}:${pad.productId}:${pad.name}"

    private fun usb(context: Context) = context.getSystemService(Context.USB_SERVICE) as UsbManager

    /**
     * The cue on a wired DualSense's audio stream: its coils when no [motors] played it, and its
     * speaker. True when the coils play it. The speaker is heard once a stream has pointed the pad's
     * output at it, which the pad keeps until it is switched off.
     */
    private fun playWired(context: Context, pad: InputDevice, feel: Feel, held: Held, motors: Boolean): Boolean {
        if (!held.usb || DsBluetooth.modelOf(pad) == null) return false
        val coils = held.coils && !motors
        val speaker = held.speaker(padKey(pad))
        if (!coils && speaker <= 0) return false
        val usb = usb(context)
        val dev = usb.deviceList.values.firstOrNull {
            it.vendorId == pad.vendorId && it.productId == pad.productId && usb.hasPermission(it)
        } ?: return false
        if (wired?.first != dev.deviceName) {
            closeDualSense()
            if (!opened(dev) { openWired(usb, dev) }) return false
        }
        if (!NativeBridge.nativePadCue(feel.key, coils, speaker)) {
            closeDualSense()
            return false
        }
        closeLater()
        if (coils) playing(feel) { NativeBridge.nativePadCue(feel.key, false, 0) }
        return coils
    }

    /** A connection of its own: two transfer engines on one descriptor take each other's completions. */
    private fun openWired(usb: UsbManager, dev: UsbDevice): Boolean {
        val conn = usb.openDevice(dev) ?: return false
        if (!NativeBridge.nativePadCuesOpen(conn.fileDescriptor)) {
            conn.close()
            return false
        }
        wired = dev.deviceName to conn
        return true
    }

    /** Whether [open] opened [dev]'s lane. A pad that refused once is not asked again. */
    private fun opened(dev: UsbDevice, open: () -> Boolean): Boolean {
        if (dev.deviceName in refused) return false
        return open().also { if (!it) refused += dev.deviceName }
    }

    private fun closeLater() {
        closing?.cancel(false)
        closing = thread.schedule(::closeLanes, LINGER_MS, TimeUnit.MILLISECONDS)
    }

    private fun closeLanes() {
        closing?.cancel(false)
        kishi?.stop()
        closeDualSense()
    }

    private fun closeDualSense() {
        bluetooth?.close()
        bluetooth = null
        val conn = wired?.second ?: return
        wired = null
        NativeBridge.nativePadCuesClose() // joins the thread that drives the descriptor
        conn.close()
    }
}

/**
 * Whether the pad with these ids is a DualSense that reaches this device over Bluetooth alone.
 * [attached] holds the ids on USB: a wired one, or one that charges here, keeps its motors and its
 * own audio stream.
 */
internal fun overBluetooth(vendor: Int, product: Int, attached: Collection<Pair<Int, Int>>): Boolean =
    DsDevice.dualSense(vendor, product) != null && (vendor to product) !in attached

/**
 * Whether this device's own vibrator plays a cue: one a finger on the screen raised ([touched]), or
 * one the pad could not play, as the system's touch feedback allows; every cue under [mirror].
 */
internal fun playsOnBody(touched: Boolean, onPad: Boolean, mirror: Boolean, touchFeedback: Boolean): Boolean =
    if (touched) touchFeedback else mirror || (!onPad && touchFeedback)
