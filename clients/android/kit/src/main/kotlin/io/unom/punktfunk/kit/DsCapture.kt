package io.unom.punktfunk.kit

import android.content.Context
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbManager
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.InputDevice

/**
 * One captured Sony pad (DualSense / DualSense Edge / DualShock 4) over USB — stream mode only.
 * The capture exists to fix what the InputDevice path structurally can't: rumble depends on the
 * phone's kernel exposing force feedback (many don't), adaptive triggers have NO platform API
 * (through API 37), and lightbar / player LEDs reach an InputDevice only through `LightsManager`
 * (bound from API 33, where the kernel exposes lights). Claiming the pad's HID interface makes
 * all of it work on any phone, plus the touchpad the standard path never captures and gyro below
 * API 31, where [PadSensors] cannot read it.
 *
 * Unlike [Sc2Capture] there is no raw passthrough — the host's DualSense/DS4 backends consume
 * only typed events — and no UI mode: an UNcaptured Sony pad is a perfectly good InputDevice, so
 * outside a stream the ordinary path drives the console UI and this class isn't constructed.
 * That also makes the InputDevice path the automatic fallback whenever the capture doesn't
 * engage (toggle off, permission denied, Bluetooth).
 *
 * Input: parse ([DsDevice.parseState]) → typed mirror on an [GamepadRouter.ExternalPad] (buttons
 * diffed, axes on-change — the exit chord participates like any pad) + the rich plane (touch
 * normalized to the wire's 0..65535 screen space on-change; motion forwarded per report, rescaled
 * into the wire's units by this pad's own calibration — read once per claim, off the claiming
 * thread, with the nominal scaling standing in for the millisecond that read is in flight rather
 * than the UI waiting on a control transfer). The wire slot is claimed when the capture engages,
 * with the first parsed report as the fallback for a claim that found no free index, and freed on
 * unplug/[stop], so indices never leak. [lend] gives the claim back and keeps the slot.
 *
 * Feedback: implements [GamepadFeedback.PadFeedbackSink] — rumble / trigger / lightbar / player
 * LED events addressed to this pad's wire index become USB output reports on the physical pad
 * ([DsDevice] builders). Rendering runs on the feedback poll threads; [HidUsbLink.writeRaw] is
 * thread-safe (bounded queue, each feedback kind coalesced to its newest report, sent at once while
 * the endpoint is idle). A USB pad holds its rumble level until written zero, so a backstop timer re-arms per
 * command and writes the stop itself if the poll thread stalls — the engine's explicit zeros
 * remain the real stop mechanism.
 */
class DsCapture(
    context: Context,
    private val router: GamepadRouter,
    private val mic: PadMic,
) : GamepadFeedback.PadFeedbackSink, WiredPad<UsbDevice> {
    private val usb = HidUsbLink(
        context,
        HidUsbLink.Config(
            tag = TAG,
            threadName = "pf-ds-usb",
            deviceMatch = ::isSonyPad,
            // No ifaceFilter: the pad's audio interfaces are not HID class, so the link's built-in
            // class check already leaves them (and the pad's headset routing) to Android; the
            // single HID interface is the only claim.
            leaving = { report -> held.let { (low, high) -> DsDevice.ds5HoldRumble(report, low, high) } },
        ),
        { report, len, _ -> onReport(report, len) },
        ::onLinkClosed,
    )

    @Volatile private var model: DsDevice.Model? = null
    @Volatile private var pad: GamepadRouter.ExternalPad? = null

    /** This pad's factory motion scale, read once per capture on [calReader] and handed to the
     *  link thread, which scales nominally until it lands — see [MotionCalHandoff]. */
    private val motionCal = MotionCalHandoff()

    /** The thread doing the claim-time calibration read, kept for the teardown wait. */
    @Volatile private var calReader: Thread? = null

    // Typed-mirror diff state (wire units) + rich-plane on-change mirrors. Link thread only.
    private val state = DsDevice.State()
    private var mirror = TypedMirror()
    private val lastTouchActive = BooleanArray(2)
    private val lastTouchX = IntArray(2) { -1 }
    private val lastTouchY = IntArray(2) { -1 }

    // DS4 composed feedback (its writes are full-state — see DsDevice.ds4Report). Feedback threads.
    // The lightbar starts at hid-sony's player-1 blue so the first composed write (usually a
    // rumble, before any host Led lands) doesn't black the bar out.
    @Volatile private var ds4Low = 0
    @Volatile private var ds4High = 0
    @Volatile private var ds4Rgb = 0x000040

    // The rumble a DS5 plays, as `(low, high)`, which each of its reports carries. Set before the
    // rumble report is queued: a report that left with the older level is then ahead of it.
    @Volatile private var held = 0 to 0

    // Rumble backstop: a USB pad holds its level until told zero, so a stalled poll thread would
    // leave the motors running — re-armed per command, cancelled by an explicit (0,0).
    private val mainHandler = Handler(Looper.getMainLooper())
    @Volatile private var backstop: Runnable? = null

    /**
     * Fired when the capture engages or drops, on the thread that ran [startUsb], [stop] or the
     * link's drop signal — the Controllers screen's status.
     */
    @Volatile
    var onActiveChanged: ((active: Boolean) -> Unit)? = null

    /**
     * Tier-A pad audio, bound by the app layer (which owns the session handle).
     *
     * [start] is called once the router has assigned this pad a wire index, which the host uses to
     * address the `0xD1` stream. [stop] is called **before** the USB link closes — on [stop] and on
     * unplug alike — and must not return until nothing is still writing to the descriptor.
     */
    interface PadAudioHook {
        /** Whether a renderer now runs for [pad]. False leaves [fd] unused and the pad without
         *  audio; its input, rumble and lights work on. */
        fun start(pad: Int, fd: Int): Boolean
        fun stop(pad: Int)
    }

    @Volatile
    var padAudio: PadAudioHook? = null

    /** The speaker lane is on, so [route] points the pad's output at its speaker or its jack. */
    @Volatile
    var padSpeaker = false

    private val route = SpeakerRoute { usb.writeRaw(0, it) }

    /** The console's key for this pad (`vendor:product:name` of its InputDevice), if it had one. */
    @Volatile
    var padKey: String? = null
        private set

    /** True once [PadAudioHook.start] has run for the current capture, so it fires exactly once. */
    @Volatile private var padAudioStarted = false

    /**
     * The renderer's OWN connection to the pad.
     *
     * It must not share [usb]'s descriptor: two transfer engines on one usbfs descriptor reap each
     * other's completions (see [HidUsbLink.openAuxConnection]), which strands both the HID reader
     * and the audio ring. Closed only after the hook's stop has returned.
     */
    @Volatile private var padAudioConn: android.hardware.usb.UsbDeviceConnection? = null

    @Volatile
    override var device: UsbDevice? = null
        private set

    @Volatile
    override var isLent = false
        private set

    /**
     * Start capturing [dev] (permission already granted). Claims the HID interface — the kernel
     * driver detaches and the pad's InputDevice node vanishes; its router slot (if the router
     * already opened one from the pre-claim InputDevice) is released HERE, at claim time, rather
     * than waiting for the system's removal callback — so the freed wire index is deterministic
     * for this capture's ExternalPad instead of racing the first report against the callback. A
     * released sibling that still exists as an InputDevice (a same-model Bluetooth pad) lazily
     * reopens a slot on its next input event, so over-matching self-heals.
     *
     * A pad that was lent out ([lend]) goes on with the slot it kept.
     */
    override fun startUsb(dev: UsbDevice): Boolean {
        if (model != null) return false
        val m = DsDevice.modelFor(dev.productId) ?: return false
        val lent = isLent
        // Read before the claim: the InputDevice leaves with the kernel driver. Right after a
        // stream came back it may not be there yet, so a lent pad keeps the key it had.
        if (!lent) {
            padKey = InputDevice.getDeviceIds().toList().mapNotNull { InputDevice.getDevice(it) }
                .firstOrNull { it.vendorId == dev.vendorId && it.productId == dev.productId }
                ?.let { "${it.vendorId}:${it.productId}:${it.name}" }
        }
        if (!usb.start(dev)) return false
        device = dev
        isLent = false
        // Before `model`, which is what lets the link thread into the parse at all: opening the
        // claim forgets the last pad's calibration, so reports arriving while this pad's own read
        // (below, off this thread) is in flight fall back to the nominal scaling rather than to
        // another unit's factory numbers.
        val claim = motionCal.begin()
        model = m
        for (id in InputDevice.getDeviceIds()) {
            val d = InputDevice.getDevice(id) ?: continue
            if (d.vendorId != dev.vendorId || d.productId != dev.productId) continue
            // A lent pad's InputDevice opened no slot: one with a slot is a sibling at play.
            if (lent && router.padOf(id) != null) continue
            router.releaseDevice(id)
        }
        // Release the firmware's lightbar animation once so host lightbar writes take effect
        // (the same init hid-playstation/SDL send on open).
        if (m != DsDevice.Model.DUALSHOCK4) usb.writeRaw(0, DsDevice.ds5InitReport(m))
        Log.i(TAG, "Sony pad captured over USB: PID=0x%04x model=%s".format(dev.productId, m))
        ensureSlot(m)
        onActiveChanged?.invoke(true)
        readMotionCalAsync(m, claim)
        return true
    }

    /**
     * Start this claim's calibration read, on its own thread.
     *
     * Off the caller's thread because [startUsb] runs on the main one — stream setup, and the
     * USB-permission broadcast — and the read is a blocking EP0 control transfer: a pad that is
     * there answers in about a millisecond, but one that is stalling takes the link's whole write
     * timeout, and the interface must wait for neither. The pad is live throughout, its motion
     * nominally scaled until this lands ([onReport]), so even a pad that never answers costs
     * precision rather than the UI or the controller.
     *
     * One thread per claim, daemon and named, matching how [HidUsbLink] runs its reader; it is
     * awaited by [awaitCalRead] before the connection it reads from can be closed.
     */
    private fun readMotionCalAsync(m: DsDevice.Model, claim: Int) {
        val t = Thread({
            // A read that throws would otherwise leave the capture on the nominal scaling with
            // nothing in the log to say why — the one outcome that looks identical to a pad whose
            // calibration is genuinely nominal. Publish the fallback explicitly, and say so.
            val cal = runCatching { readMotionCal(m) }.getOrElse {
                Log.w(TAG, "motion calibration read failed — nominal scaling", it)
                DsDevice.MotionCal.NOMINAL
            }
            // Discarded when the claim is already over (unplug, stop, or a re-claim beat us here):
            // scaling the NEXT pad by this one's factory numbers would be worse than not reading.
            if (!motionCal.publish(claim, cal)) {
                Log.i(TAG, "motion calibration arrived after the claim ended — discarded")
            }
        }, "pf-ds-cal")
        calReader = t
        t.isDaemon = true
        t.start()
    }

    /**
     * Wait for an in-flight calibration read to let go of the USB connection, before a teardown
     * closes it.
     *
     * Not politeness: the read is a control transfer on the very connection [HidUsbLink.stop] is
     * about to close, and closing a descriptor with a transfer in flight pulls it out from under
     * the kernel — the same rule the pad-audio borrow follows. Bounded, and in every case but a
     * pad that has stopped answering the thread is long gone, so this returns immediately. It can
     * never deadlock: the reading thread waits on nothing this one holds ([MotionCalHandoff] has
     * its own monitor, and the read itself takes no lock).
     */
    private fun awaitCalRead() {
        val t = calReader ?: return
        calReader = null
        if (!t.isAlive) return
        runCatching { t.join(CAL_JOIN_MS) }
        if (t.isAlive) Log.w(TAG, "calibration read still in flight at teardown")
    }

    /**
     * Read this pad's IMU calibration — the feature report that says how many raw counts this
     * individual unit puts on a °/s and on a g ([DsDevice.MotionCal]).
     *
     * Once, at claim time, and nowhere else: the calibration is fixed for the life of the
     * connection, so doing it per input report would buy nothing and cost the capture its latency.
     * A pad that refuses keeps the nominal scaling rather than losing motion altogether.
     */
    private fun readMotionCal(m: DsDevice.Model): DsDevice.MotionCal {
        val blob = usb.getReport(HidUsbLink.REPORT_TYPE_FEATURE, m.calReportId, m.calReportLen)
        val cal = DsDevice.MotionCal.parse(blob, m.calReportId)
        // Worth a line either way: a pad whose blob was read declares its own resolution, the
        // fallback declares the wire's.
        if (cal === DsDevice.MotionCal.NOMINAL) {
            Log.w(
                TAG,
                "motion calibration 0x%02x unreadable (%d/%d B) — nominal scaling (%s)".format(
                    m.calReportId, blob?.size ?: 0, m.calReportLen, cal,
                ),
            )
        } else {
            Log.i(TAG, "motion calibration 0x%02x: %s".format(m.calReportId, cal))
        }
        return cal
    }

    /** Stop the link and free the wire slot (host tears the virtual pad down). Idempotent. */
    override fun stop() {
        val wasActive = letGo()
        releaseSlot()
        isLent = false
        device = null
        if (wasActive) onActiveChanged?.invoke(false)
    }

    /**
     * Give the pad back to Android and leave its wire slot plugged in, at rest, for [startUsb] to
     * go on with. The pad's InputDevice comes back, so other apps can use it. Main thread.
     */
    override fun lend() {
        if (!letGo()) return
        isLent = pad != null
        if (!isLent) device = null // no wire slot was free, so there is none to keep
        restSlot()
        onActiveChanged?.invoke(false)
    }

    /**
     * Release the claim with the pad neutral. The blocking stop and reset reports are the last the
     * pad gets: the feedback threads may still write, and a rumble after the stop would run until
     * the pad is unplugged. False when there was no claim.
     */
    private fun letGo(): Boolean {
        usb.sealOutput()
        // Before anything touches the link: the pad-audio renderer borrows this connection's
        // descriptor, and `usb.stop()` closes it. The hook does not return until its thread is
        // joined, so ordering this first is what makes the borrow sound.
        stopPadAudio()
        val m = model
        if (m != null) {
            // The interfaces are about to release with the kernel driver still detached — a
            // mid-rumble teardown would leave the motors running with nobody to stop them.
            // Blocking (the reader thread is stopping; the queue would never drain).
            // Nothing can retry after this point, so a failure is worth saying out loud: it is
            // the difference between a quiet pad and one that buzzes until it is unplugged.
            if (!usb.writeBlocking(stopReport(m))) Log.w(TAG, "teardown rumble stop was not written")
            // Motors silenced above; this hands back the lightbar, player LEDs and adaptive
            // triggers the game was holding, which outlive the link just as stubbornly.
            resetRichFeedback(m)
        }
        disarmBackstop()
        // End the claim before waiting on it: a calibration that lands after this publishes
        // nothing, and then the wait makes sure nothing is still reading the connection below.
        motionCal.end()
        awaitCalRead()
        usb.stop()
        model = null
        return m != null
    }

    // ---- link callbacks (link thread) ----

    private fun onReport(report: ByteArray, len: Int) {
        val m = model ?: return
        // Nominal scaling until this claim's calibration read lands (see MotionCalHandoff): for
        // that millisecond only the motion scale is off, and the buttons never wait on a control
        // transfer.
        if (!DsDevice.parseState(m, report, len, state, motionCal.effective)) return
        // Normally claimed already, at capture time; this is the retry for a capture that engaged
        // while every wire index was taken.
        val p = pad ?: ensureSlot(m) ?: return // all 16 taken — drop until one frees
        mirrorTyped(p)
        mirrorRich(p, m)
        // Muted as the mic light shows it: only while that light answers for this device's mute.
        p.status(PadStatus.fromUsbReport(m, report, len, micMuted = mic.light == 1))
        if (padSpeaker && padAudioStarted) route.follow(m, state.headphones)
    }

    /**
     * Claim this capture's wire slot, then start pad audio on it and show the microphone's state.
     * A lent pad that is back keeps its slot. Null when all 16 indices are taken.
     *
     * Claimed when the capture engages rather than on the first report, because a pad that reports
     * nothing is still a pad: a lazy claim would leave a captured-but-silent pad with no host
     * arrival, hence no virtual pad, no pad-audio capability and so no `0xD1` — a renderer sitting
     * at zero frames, indistinguishable from a broken pipeline. Callable from the main thread
     * (capture start) and the link thread (the fallback).
     *
     * The slot is a [GamepadRouter.TypedLink]'s: it declares the kind the Controller type names.
     */
    @Synchronized
    private fun ensureSlot(m: DsDevice.Model): GamepadRouter.ExternalPad? {
        val typed = GamepadRouter.TypedLink(m.pref, hasMute = m != DsDevice.Model.DUALSHOCK4, ::onRetyped)
        val p = pad ?: router.openExternal(m.pref, typed) ?: return null
        pad = p
        Log.i(TAG, "captured $m → wire pad ${p.index} kind=${p.declared}")
        // The wire index exists from here on, and the host addresses pad audio by it.
        startPadAudio(p)
        mic.light?.let { micLed(p.index, it) }
        return p
    }

    /** The Controller type moved this pad to another kind, which may or may not play audio. */
    @Synchronized
    private fun onRetyped() {
        stopPadAudio()
        pad?.let(::startPadAudio)
    }

    /**
     * Hand the renderer its own descriptor, for a pad [DsDevice.playsPadAudio] names. Caller holds
     * the monitor; fires once per capture.
     */
    private fun startPadAudio(p: GamepadRouter.ExternalPad) {
        val hook = padAudio ?: return
        if (padAudioStarted || model?.let { DsDevice.playsPadAudio(it, p.declared) } != true) return
        // A dedicated connection, NOT usb.fileDescriptor — see padAudioConn.
        val conn = usb.openAuxConnection()
        val fd = conn?.fileDescriptor ?: -1
        if (fd < 0) {
            conn?.close()
            Log.w(TAG, "pad audio: second USB connection failed")
            return
        }
        route.reset()
        padAudioStarted = true
        // Real-world self test, opt-in: `adb shell setprop debug.punktfunk.pad_audio_selftest 3`
        // drives the voice coils for N seconds through the actual client path before the renderer
        // takes over — the one check that proves the descriptor, the interface claim and the write
        // path all work on THIS device, without needing a host to be streaming. Same convention as
        // debug.punktfunk.force_parts.
        val secs = runCatching {
            Class.forName("android.os.SystemProperties")
                .getMethod("get", String::class.java, String::class.java)
                .invoke(null, "debug.punktfunk.pad_audio_selftest", "0") as String
        }.getOrNull()?.toIntOrNull() ?: 0
        if (secs > 0) {
            // Diagnostic mode: the self test OWNS this connection and closes it once the native
            // call returns, so teardown never closes it mid-write. The renderer must not also drive
            // it — two engines on one usbfs descriptor reap each other's completions.
            Thread({
                val r = try {
                    NativeBridge.nativePadAudioSelfTest(fd, secs, 60)
                } finally {
                    conn?.close()
                }
                Log.i(TAG, "pad audio self-test → ${if (r > 0) "PASS ($r frames)" else "FAIL ($r)"}")
            }, "pf-pad-selftest").start()
        } else {
            // Hand the coils back before the first haptics frame. Any rumble earlier in this
            // session asserted HAPTICS_SELECT, which firmware-mutes them, so without this the
            // stream renders into a muted actuator and looks for all the world like the host is
            // sending nothing.
            restoreAudioHaptics()
            padAudioStarted = hook.start(p.index, fd)
            if (padAudioStarted) padAudioConn = conn else conn?.close()
        }
    }

    /**
     * Clear the rumble/haptics-select bits so the pad's voice coils answer the audio-haptics
     * path again. Blocking, like the other out-of-band writes here: this has to land even when
     * the interrupt-OUT queue is busy or draining, and it is idempotent.
     */
    private fun restoreAudioHaptics() {
        val m = model ?: return
        if (m == DsDevice.Model.DUALSHOCK4) return // no voice coils, no audio-haptics path
        if (!usb.writeBlocking(DsDevice.ds5AudioHapticsReport(m))) {
            Log.w(TAG, "pad audio: handing the coils back to audio haptics failed")
        }
    }

    /**
     * Stop the renderer, then close the connection whose descriptor it borrows — in that order.
     *
     * Runs on [stop] and on unplug alike. Skipping it on unplug would leave the render thread
     * writing to a descriptor whose device is gone, leak the connection, and leave the started
     * flag set, so the pad gets no pad audio on the way back in.
     */
    @Synchronized
    private fun stopPadAudio() {
        if (!padAudioStarted) return
        padAudioStarted = false
        // The hook's stop joins the render thread, so nothing is using the descriptor once it
        // returns — only then is it safe to close the connection that owns it.
        pad?.let { padAudio?.stop(it.index) }
        padAudioConn?.close()
        padAudioConn = null
    }

    private fun onLinkClosed() {
        Log.i(TAG, "Sony USB link closed (unplug)")
        // Before releaseSlot(), which forgets the wire index the renderer is addressed by.
        stopPadAudio()
        disarmBackstop()
        held = 0 to 0
        val wasActive = model != null
        model = null
        releaseSlot()
        // As in letGo(): end the claim so a late calibration publishes nothing, then wait for the
        // read to let go of the connection the line below closes.
        motionCal.end()
        awaitCalRead()
        // Release the transport too: the link only *signals* the drop, so without this an unplug
        // leaves its connection open, its interfaces claimed and its detach receiver registered.
        usb.stop()
        device = null // last: a device plugged in meanwhile must not start a link still closing
        if (wasActive) onActiveChanged?.invoke(false)
    }

    /** Diff the parsed state onto the per-transition plane (buttons + axes, on change only). */
    private fun mirrorTyped(p: GamepadRouter.ExternalPad) =
        mirror.push(p, state.buttons, state.lsX, state.lsY, state.rsX, state.rsY, state.lt, state.rt)

    /**
     * The rich plane: touch contacts normalized to the wire's 0..65535 screen space, forwarded
     * on change per slot; motion forwarded every report (already in wire units — the parse applies
     * this pad's calibration, and sensor noise makes per-report dedup pointless).
     */
    private fun mirrorRich(p: GamepadRouter.ExternalPad, m: DsDevice.Model) {
        for (f in 0 until 2) {
            if (state.touchActive[f]) {
                val x = (state.touchX[f].coerceIn(0, m.touchW - 1) * 65535) / (m.touchW - 1)
                val y = (state.touchY[f].coerceIn(0, m.touchH - 1) * 65535) / (m.touchH - 1)
                if (!lastTouchActive[f] || x != lastTouchX[f] || y != lastTouchY[f]) {
                    p.touch(f, true, x, y)
                    lastTouchActive[f] = true
                    lastTouchX[f] = x
                    lastTouchY[f] = y
                }
            } else if (lastTouchActive[f]) {
                p.touch(f, false, lastTouchX[f], lastTouchY[f])
                lastTouchActive[f] = false
            }
        }
        p.motion(state.gyro, state.accel)
    }

    private fun releaseSlot() {
        liftTouches()
        pad?.close()
        pad = null
        mirror = TypedMirror()
    }

    /** Leave the slot plugged in with nothing held: no button, stick, contact or rotation. */
    private fun restSlot() {
        val p = pad ?: return
        liftTouches()
        p.rest()
        mirror = TypedMirror()
    }

    /** Lift any still-touching finger so the host's virtual touchpad doesn't hold a contact. */
    private fun liftTouches() {
        pad?.let { p ->
            for (f in 0 until 2) if (lastTouchActive[f]) p.touch(f, false, lastTouchX[f], lastTouchY[f])
        }
        lastTouchActive.fill(false)
        lastTouchX.fill(-1)
        lastTouchY.fill(-1)
    }

    // ---- PadFeedbackSink (feedback poll threads) ----

    override fun ownsPad(pad: Int): Boolean = pad == this.pad?.index

    override fun rumble(pad: Int, low: Int, high: Int, backstopMs: Long) {
        val m = model ?: return
        val stop = low == 0 && high == 0
        if (!stop) armBackstop(backstopMs)
        val sent = if (m == DsDevice.Model.DUALSHOCK4) {
            ds4Low = low
            ds4High = high
            writeDs4()
        } else {
            held = low to high
            usb.writeRaw(0, DsDevice.ds5RumbleReport(m, low, high), OutReportQueue.KEY_RUMBLE)
        }
        if (stop) {
            // Disarm only once the stop is actually on its way. Dropping the net *before* the
            // write would let a discarded stop leave the motors running with nothing scheduled
            // to try again; a USB pad holds its last level until told zero.
            if (sent) disarmBackstop() else armBackstop(STOP_RETRY_MS)
        }
    }

    override fun led(pad: Int, r: Int, g: Int, b: Int) {
        val m = model ?: return
        if (m == DsDevice.Model.DUALSHOCK4) {
            ds4Rgb = (r shl 16) or (g shl 8) or b
            writeDs4()
        } else {
            usb.writeRaw(0, DsDevice.ds5LightbarReport(m, r, g, b), OutReportQueue.KEY_LIGHTBAR)
        }
    }

    override fun playerLeds(pad: Int, bits: Int) {
        val m = model ?: return
        if (m == DsDevice.Model.DUALSHOCK4) return // no player LEDs on a DS4 (host never sends any)
        usb.writeRaw(0, DsDevice.ds5PlayerLedsReport(m, bits), OutReportQueue.KEY_PLAYER_LEDS)
    }

    override fun micLed(pad: Int, mode: Int) {
        val m = model ?: return
        if (m == DsDevice.Model.DUALSHOCK4) return // no mic LED on a DS4
        usb.writeRaw(0, DsDevice.ds5MicLedReport(m, mode), OutReportQueue.KEY_MIC_LED)
    }

    override fun trigger(pad: Int, which: Int, effect: ByteArray) {
        val m = model ?: return
        if (m == DsDevice.Model.DUALSHOCK4) return // no adaptive triggers on a DS4
        usb.writeRaw(0, DsDevice.ds5TriggerReport(m, which, effect), OutReportQueue.triggerKey(which))
    }

    override fun audioCtl(pad: Int, flags: Int, raw: ByteArray) {
        val m = model ?: return
        if (m == DsDevice.Model.DUALSHOCK4) return // no speaker
        // With headphones in the pad, the output path the game asks for stays out.
        val kept = route.allowed(flags)
        if (padAudioStarted) {
            usb.writeRaw(0, DsDevice.ds5AudioCtlReport(m, kept, raw), OutReportQueue.audioCtlKey(kept))
        }
    }

    // Coalescable: the DS4's write is full-state (motors AND lightbar, rebuilt from the current
    // fields on every call), so a newer one supersedes an older one wholesale — nothing is lost by
    // collapsing a backlog of them down to the last.
    private fun writeDs4() = usb.writeRaw(
        0,
        DsDevice.ds4Report(
            ds4Low,
            ds4High,
            (ds4Rgb shr 16) and 0xFF,
            (ds4Rgb shr 8) and 0xFF,
            ds4Rgb and 0xFF,
        ),
        OutReportQueue.KEY_RUMBLE,
    )

    /**
     * Hand the pad back neutral: adaptive triggers released, lightbar dark, player and mic LEDs
     * clear.
     *
     * Rumble stops the moment nothing renews it, but these are LATCHED in the controller's
     * firmware: they outlive the stream and the app. Ending a session while a game holds a
     * weapon's trigger resistance would leave the physical trigger stiff afterwards, with nothing
     * to release it but another game that happens to set one.
     *
     * Blocking like the rumble stop above: the reader thread is stopping, so the interrupt-OUT
     * queue would never drain. Writes are best-effort — the pad may already be gone.
     */
    private fun resetRichFeedback(m: DsDevice.Model) {
        if (m == DsDevice.Model.DUALSHOCK4) {
            // No adaptive triggers or player LEDs on a DS4, and its write is full-state, so
            // blacking the lightbar is a single composed report.
            ds4Rgb = 0
            usb.writeBlocking(DsDevice.ds4Report(0, 0, 0, 0, 0))
            return
        }
        for (report in DsDevice.ds5ResetReports(m)) usb.writeBlocking(report)
    }

    /** The report that stops the motors. It also zeroes the level this capture holds. The DS4's
     *  is a full-state write, so it carries the current lightbar. */
    private fun stopReport(m: DsDevice.Model): ByteArray = if (m == DsDevice.Model.DUALSHOCK4) {
        ds4Low = 0
        ds4High = 0
        DsDevice.ds4Report(
            0,
            0,
            (ds4Rgb shr 16) and 0xFF,
            (ds4Rgb shr 8) and 0xFF,
            ds4Rgb and 0xFF,
        )
    } else {
        held = 0 to 0
        DsDevice.ds5RumbleReport(m, 0, 0)
    }

    /** (Re)arm the stalled-poll-thread net: write a rumble stop at the command's backstop. */
    private fun armBackstop(ms: Long) {
        backstop?.let { mainHandler.removeCallbacks(it) }
        val r = Runnable {
            backstop = null
            val m = model ?: return@Runnable
            // The net itself can be refused (a full queue, a connection going away). Re-arm rather
            // than give up: this is the last thing between a stalled poll thread and a pad that
            // buzzes until it is unplugged. It stops re-arming as soon as the link closes, which
            // clears `model` and disarms.
            if (!usb.writeRaw(0, stopReport(m), OutReportQueue.KEY_RUMBLE)) armBackstop(STOP_RETRY_MS)
        }
        backstop = r
        mainHandler.postDelayed(r, ms.coerceAtLeast(1))
    }

    private fun disarmBackstop() {
        backstop?.let { mainHandler.removeCallbacks(it) }
        backstop = null
    }

    companion object {
        private const val TAG = "DsCapture"

        /** The Sony pads on USB, in a stable order. Needs no permission to enumerate. */
        fun attached(usb: UsbManager): List<UsbDevice> =
            usb.deviceList.values.filter(::isSonyPad).sortedBy { it.deviceName }

        private fun isSonyPad(dev: UsbDevice) =
            dev.vendorId == DsDevice.VID_SONY && dev.productId in DsDevice.USB_PIDS

        /** How soon to retry a rumble stop whose write was rejected. Short: the motors are running
         *  and the host has already moved on, so nothing else is coming to silence them. */
        private const val STOP_RETRY_MS = 100L

        /** Teardown's budget for an in-flight calibration read. Comfortably past the link's own
         *  EP0 timeout, so it only ever elapses for a pad that has stopped answering entirely. */
        private const val CAL_JOIN_MS = 500L
    }
}
