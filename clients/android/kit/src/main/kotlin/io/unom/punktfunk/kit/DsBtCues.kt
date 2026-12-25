package io.unom.punktfunk.kit

import android.bluetooth.BluetoothProfile
import android.content.Context
import android.util.Log
import android.view.InputDevice
import java.util.concurrent.Executor

/**
 * The console's cues on one Bluetooth DualSense: its voice coils and, when the player turned it
 * on, its speaker. They reach the pad as a stream's pad audio does, through
 * [DsBluetooth.askHidHost] and a [DsBtPad].
 *
 * [open] returns at once, and the platform hands its HID host over later. Until then [play]
 * answers false and the motors have the cue. Nothing is written to the pad in that time, since a
 * report would stop the motors.
 *
 * [thread] is the caller's one thread. Everything here runs on it.
 */
internal class DsBtCues(
    private val context: Context,
    private val pad: InputDevice,
    private val model: DsDevice.Model,
    private val thread: Executor,
) : BluetoothProfile.ServiceListener {
    /** This pad can't be reached, or it refused a write. */
    var failed = false
        private set

    val padId: Int = pad.id

    private var closed = false
    private var host: BluetoothProfile? = null
    private var out: DsBtPad? = null

    /** What the pad's output was set up for: with its speaker or without. Null before a cue. */
    private var withSpeaker: Boolean? = null

    fun open() {
        failed = !DsBluetooth.askHidHost(context, this)
    }

    /** Play the cue named [key] in place of the one still playing. False when the motors have it. */
    fun play(key: String, speakerPercent: Int): Boolean {
        val out = out ?: return false
        if (!setUp(out, speakerPercent > 0)) {
            failed = true
            Log.i(TAG, "pad $padId refused a report over Bluetooth: its cues play on the motors")
            return false
        }
        failed = !NativeBridge.nativePadCue(key, true, speakerPercent) // which logged why
        return !failed
    }

    /** Give the pad back. Returns once nothing writes to it. */
    fun close() {
        closed = true
        if (out != null) NativeBridge.nativePadCuesClose()
        out = null
        host?.let { DsBluetooth.closeHidHost(context, it) }
        host = null
    }

    /** The platform's rumble mutes the coils until a report without it. */
    private fun setUp(out: DsBtPad, speaker: Boolean): Boolean {
        if (withSpeaker == speaker) return true
        val report = if (speaker) DsDevice.ds5SpeakerRouteReport(model) else DsDevice.ds5AudioHapticsReport(model)
        if (!out.write(DsDevice.ds5BluetoothReport(report))) return false
        withSpeaker = speaker
        return true
    }

    private fun reached(proxy: BluetoothProfile) {
        if (closed) return DsBluetooth.closeHidHost(context, proxy)
        host = proxy
        val found = DsBtPad.find(proxy, pad)
        found?.wake()
        if (found != null && NativeBridge.nativePadCuesOpenBt(found)) {
            out = found
        } else {
            failed = true
            Log.i(TAG, "pad $padId is not on Bluetooth's list: its cues play on the motors")
        }
    }

    override fun onServiceConnected(profile: Int, proxy: BluetoothProfile) = thread.execute { reached(proxy) }

    /** Bluetooth went off: the pad has left, and [FeelPlayer] closes the lane when it is idle. */
    override fun onServiceDisconnected(profile: Int) = Unit

    private companion object {
        const val TAG = "pf.feel"
    }
}
