package io.unom.punktfunk.kit

import android.content.Context
import android.hardware.usb.UsbDevice
import android.os.Handler
import android.os.Looper
import android.util.Log
import java.nio.ByteBuffer
import java.util.concurrent.ConcurrentHashMap

/**
 * The captured Steam Controllers of one transport link ([Sc2UsbLink] / [Sc2BleLink]) — a
 * cable or Bluetooth link carries one pad, a dongle one per slot interface — and one of two
 * consumers. A 2015 pad ([Sc1Device]) takes the same path, its state parsed into the
 * Steam Controller 2's layout and its raw reports mirrored by the host as a `28DE:1102`:
 *
 * **Stream mode** (`router != null`, owned by StreamScreen):
 * - **Raw plane:** every input report goes to core ([GamepadRouter.ExternalPad.hidReport]) for
 *   the host's as-is virtual `28DE:1302` pad, which Steam Input drives like the physical
 *   controller. Core gates it as on every client: the frozen IMU block, the ring, the
 *   system-button policy. When the Controller type names another kind, core sends the report's
 *   trackpads and motion typed in its place.
 * - **Typed mirror:** buttons/sticks/triggers are ALSO diffed onto the ordinary per-transition
 *   plane: for the shortcuts, and for a host pad that reads no raw report.
 * - **Raw return:** the host's hidraw writes (Steam's `0x80` rumble output reports, lizard/IMU
 *   feature settings) arrive via [GamepadFeedback.onHidRaw] → [onHidRaw] → the link, landing on
 *   the real controller's motors/firmware unless [hostWriteRefused] names them. A host pad of
 *   another kind sends rumble levels instead, which arrive as a [GamepadFeedback.PadFeedbackSink].
 *
 * **UI mode** (`router == null`, owned by MainActivity while NOT streaming): the lizard-mode
 * kb/mouse never produces gamepad events, so an uncaptured SC2 can't drive the console UI at
 * all. Here the first pad's parsed state is edge-detected into [onUiKey] navigation transitions
 * instead (every button; the left stick synthesizes one D-pad step per push, mirroring
 * MainActivity's stick-to-focus behavior for ordinary pads). The pad has its player number
 * there too ([PlayerNumbers.MENU_STEAM_PAD]), and [streamTo] takes both into a stream.
 *
 * Each pad's wire slot is claimed lazily on its FIRST state report — a Puck slot with no
 * controller powered on stays invisible to the host — and released (with a wireless-disconnect
 * event or on [stop]) so pad indices never leak. A dropped BLE link releases the slot but keeps
 * its transport SELECTED, because [Sc2BleLink] re-acquires by itself; the slot comes back with
 * the reports.
 *
 * Report callbacks arrive on the link's own thread; the router's slot table and chord timer are
 * thread-safe for this (same contract as the feedback poll threads), and UI-mode consumers hop to
 * the main thread themselves.
 */
class Sc2Capture(
    context: Context,
    @Volatile private var router: GamepadRouter? = null,
) : GamepadFeedback.PadFeedbackSink {
    private val usb = Sc2UsbLink(context, ::onReport, ::onLinkClosed)
    private val ble = Sc2BleLink(context, { report, len -> onReport(report, len, BLE_IFACE) }, ::onLinkClosed)
    @Volatile private var activeLink: Int = LINK_NONE

    /** True when the live link carries a 2015 pad ([Sc1Device]) rather than a Steam Controller 2. */
    val classic: Boolean
        get() = when (activeLink) {
            LINK_USB -> usb.isClassic
            LINK_BLE -> ble.isClassic
            else -> false
        }

    /** True when the USB link is a dongle — the only transport whose wireless-status
     *  reports are authoritative. A WIRED pad also emits them, truthfully reporting "no radio
     *  link", and acting on that would tear its slot down. */
    @Volatile private var dongleLink = false

    /** One pad the link carries, by the interface its reports come in on: [pref] is its own kind,
     *  and [puck] says it is on a Puck's slot. */
    private class Pad(val iface: Int, val pref: Int, val puck: Boolean) {
        @Volatile var wire: GamepadRouter.ExternalPad? = null

        /** Set while [claim] reads the pad's identity; a stream's reports until then are dropped. */
        @Volatile var claiming = false

        /** The identity [claim] read, null when the pad answered nothing; set once [identified]. */
        var identity: Pair<String, ByteArray>? = null
        @Volatile var identified = false

        /** Bumped by [releasePad]: a claim that finishes after it opens no slot. */
        @Volatile var epoch = 0

        // Typed-mirror diff state (wire units).
        val state = Sc2Device.State()
        var mirror = TypedMirror()
    }

    private val pads = ConcurrentHashMap<Int, Pad>()
    private val rawBuf: ByteBuffer = ByteBuffer.allocateDirect(64)

    /** Report ids seen so far — each logged once, for remote diagnosis of what the pad emits. */
    private val seenIds = HashSet<Int>()

    /** Whether the live transport is delivering reports. Deliberately not `activeLink !=
     *  LINK_NONE`: a BLE link stays selected while it re-acquires a pad that was switched off. */
    @Volatile private var reporting = false

    // UI-mode state (router == null), under [uiLock]: the pad that drives the menu, whether the
    // player numbers count it, its held navigation keys and the stick's current synth direction.
    private val uiLock = Any()
    @Volatile private var uiIface = NO_IFACE
    private var uiCounted = false
    private var uiHeld = HashSet<Int>()
    private var uiStickDir = 0

    /**
     * UI-mode sink: one navigation key transition (an Android `KeyEvent.KEYCODE_*`), invoked on
     * the LINK thread — the consumer hops to the main thread. Set before [startUsb]/[startBle].
     */
    @Volatile
    var onUiKey: ((keyCode: Int, down: Boolean) -> Unit)? = null

    /**
     * UI-mode sink for the input test, which draws every control: the menu pad's parsed state
     * each time it changes, and whether it is a 2015 pad. A copy the sink may keep, handed over
     * on the LINK thread.
     */
    @Volatile
    var onUiState: ((state: Sc2Device.State, classic: Boolean) -> Unit)? = null

    /** The state [onUiState] last saw; null re-arms it after the menu pad changes or drops. */
    private var uiLast: Sc2Device.State? = null

    /**
     * Fired (link thread) when the capture engages or drops — lets the app surface "SC2
     * connected" in the console-UI gate and the Controllers screen.
     */
    @Volatile
    var onActiveChanged: ((active: Boolean) -> Unit)? = null

    val isActive: Boolean get() = activeLink != LINK_NONE

    /** The live link is the one a new capture would pick: USB when a pad is on it, else BLE. */
    val isPreferredLink: Boolean
        get() = activeLink == LINK_USB || (activeLink == LINK_BLE && findUsbDevice() == null)

    /**
     * Turn a live UI-mode capture into [router]'s stream-mode one, on the same link. The menu
     * pad goes on under its player number, and its arrival is sent before this returns, so the
     * host can build it ahead of the controllers numbered after it. Main thread, once
     * [GamepadRouter] runs.
     */
    fun streamTo(router: GamepadRouter) {
        menuRumble(0, 0) // the firmware holds a menu cue's level
        synchronized(uiLock) {
            val pad = pads[uiIface]
            releaseUi()
            onUiKey = null
            onUiState = null
            onActiveChanged = null
            this.router = router
            // Not identified yet: the claim that reads it opens the slot.
            if (pad != null && pad.identified) synchronized(pad) { open(router, pad) }
        }
    }

    /** First attached SC2/Puck USB device, for the permission flow. */
    fun findUsbDevice(): UsbDevice? = usb.findDevice()

    /**
     * The first already-bonded BLE Steam Controller's address, or null — also null, with a log
     * line, when [Sc2BleLink.CONNECT_PERMISSION] is not granted.
     */
    fun pairedBleAddress(): String? = ble.pairedControllers().firstOrNull()?.address

    /** Start capturing [dev] over USB (permission already granted). */
    fun startUsb(dev: UsbDevice): Boolean {
        if (activeLink != LINK_NONE) return false
        val ok = usb.start(dev)
        if (ok) {
            dongleLink = dev.productId != if (usb.isClassic) Sc1Device.PID_WIRED else Sc2Device.PID_WIRED
            activeLink = LINK_USB
            reporting = true
            onActiveChanged?.invoke(true)
        }
        return ok
    }

    /** Start capturing the bonded BLE controller at [address]. */
    fun startBle(address: String): Boolean {
        if (activeLink != LINK_NONE) return false
        val ok = ble.start(address)
        if (ok) {
            activeLink = LINK_BLE
            reporting = true
            onActiveChanged?.invoke(true)
        }
        return ok
    }

    /**
     * Replay a host raw write on the physical pad — wire to [GamepadFeedback.onHidRaw]. A write
     * [hostWriteRefused] names stays off the pad.
     */
    fun onHidRaw(padIndex: Int, kind: Int, data: ByteArray) {
        val pad = pads.values.firstOrNull { it.wire?.index == padIndex } ?: return // another pad's
        hostWriteRefused(classic, kind, data)?.let { reason ->
            val head = data.take(2).joinToString(" ") { "%02x".format(it) }
            Log.d(TAG, "host write refused (kind=$kind, head $head): $reason")
            return
        }
        writeLink(kind, data, pad.iface)
    }

    // ---- PadFeedbackSink (feedback poll threads) ----

    /** Only a pad whose host pad is of another kind: its own kind's rumble is Steam's raw report. */
    override fun ownsPad(pad: Int): Boolean =
        pads.values.any { p -> p.wire?.let { it.index == pad && !readsRaw(p.pref, it.declared) } == true }

    /** Core repeats a level for as long as it lasts. A 2015 pad has no motors to play it on. */
    override fun rumble(pad: Int, low: Int, high: Int, backstopMs: Long) {
        val p = pads.values.firstOrNull { it.wire?.index == pad } ?: return
        if (!classic) writeLink(HID_RAW_OUTPUT, Sc2Device.rumbleFrame(low, high), p.iface)
    }

    override fun led(pad: Int, r: Int, g: Int, b: Int) = Unit

    override fun playerLeds(pad: Int, bits: Int) = Unit

    override fun trigger(pad: Int, which: Int, effect: ByteArray) = Unit

    /**
     * Buzz every pad's grip motors for [RUMBLE_MS] — the client's own rumble test, since a
     * captured pad leaves the input stack and has no Android vibrator to pulse. False when no
     * link is delivering reports. The stop frame is not optional: `0x80` carries a level the
     * firmware holds until the next one.
     */
    fun testRumble(): Boolean {
        if (!reporting) return false
        val ifaces = pads.keys.toList().ifEmpty { listOf(HidUsbLink.ANY_IFACE) }
        if (classic) {
            // The 2015 pad buzzes its trackpads: a finite pulse train, so no stop frame.
            Thread({
                for (iface in ifaces) for (side in 0..1) writeLink(HID_RAW_FEATURE, CLASSIC_BUZZ[side], iface)
            }, "pf-sc1-buzz").start()
            return true
        }
        for (iface in ifaces) writeLink(HID_RAW_OUTPUT, Sc2Device.rumbleFrame(0xFFFF, 0xFFFF), iface)
        Handler(Looper.getMainLooper()).postDelayed(
            { for (iface in ifaces) writeLink(HID_RAW_OUTPUT, RUMBLE_STOP, iface) },
            RUMBLE_MS,
        )
        return true
    }

    /**
     * The menu pad's grip motors at these levels, `0..0xFFFF`, until the next call: the firmware
     * holds a level, so every cue ends in `(0, 0)`. Nothing on a 2015 pad, which has no motors.
     */
    fun menuRumble(low: Int, high: Int) {
        val iface = uiIface
        if (!reporting || classic || iface == NO_IFACE) return
        writeLink(HID_RAW_OUTPUT, Sc2Device.rumbleFrame(low, high), iface)
    }

    /**
     * One pulse train on a 2015 menu pad's trackpads: [side] 0 left, 1 right, 2 both. Over USB it
     * blocks for up to 25 ms a side, so not on the main thread.
     */
    fun menuPulse(side: Int, onUs: Int, offUs: Int, count: Int) {
        val iface = uiIface
        if (!reporting || !classic || iface == NO_IFACE) return
        // The 2015 pad numbers its right trackpad 0 and its left one 1.
        if (side != 1) writeLink(HID_RAW_FEATURE, Sc1Device.hapticPulse(1, onUs, offUs, count), iface)
        if (side != 0) writeLink(HID_RAW_FEATURE, Sc1Device.hapticPulse(0, onUs, offUs, count), iface)
    }

    /** Hand one id-first report to [iface] on whichever transport is selected; no link, no write. */
    private fun writeLink(kind: Int, data: ByteArray, iface: Int) {
        when (activeLink) {
            LINK_USB -> usb.writeRaw(kind, data, iface)
            LINK_BLE -> ble.writeRaw(kind, data)
        }
    }

    /** Stop the link and free every wire slot (host tears the virtual pads down). Idempotent. */
    fun stop() {
        val wasActive = activeLink != LINK_NONE
        // The firmware holds the last rumble level it got: put the motors down before letting go.
        // USB writes blocking, since the interrupt queue stops draining with the reader.
        for (iface in pads.keys.takeIf { !classic }.orEmpty()) {
            when (activeLink) {
                LINK_USB -> usb.writeBlocking(RUMBLE_STOP, iface)
                LINK_BLE -> ble.writeRaw(HID_RAW_OUTPUT, RUMBLE_STOP)
            }
        }
        when (activeLink) {
            LINK_USB -> usb.stop()
            LINK_BLE -> ble.stop()
        }
        activeLink = LINK_NONE
        dongleLink = false
        reporting = false
        releaseAll()
        if (wasActive) onActiveChanged?.invoke(false)
    }

    // ---- link callbacks (link thread) ----

    private fun onReport(report: ByteArray, len: Int, iface: Int) {
        if (len == 0) return // a zero-length BLE notification has no id to read
        // The reader runs before the link is selected, which tells what kind of pad this is.
        if (activeLink == LINK_NONE) return
        if (!reporting) {
            reporting = true
            onActiveChanged?.invoke(true) // a re-acquired BLE pad is live again
        }
        // A 2015 pad's frames have no id: its frame type stands in.
        val id = report[if (classic && len >= 3) 2 else 0].toInt() and 0xFF
        if (seenIds.add(id)) Log.i(TAG, "SC2 report id=0x%02x seen (len=%d)".format(id, len))
        // Wireless status: authoritative ONLY through a Puck dongle (powering the pad off frees
        // its wire index + the host's virtual device). A wired/BLE pad emits it too — truthfully
        // saying "no radio link" — and must NOT tear the slot down (SDL's wired path likewise
        // marks the controller connected unconditionally and reconnects on any state report).
        val wireless = if (classic) {
            Sc1Device.isFrame(report, len, Sc1Device.TYPE_WIRELESS)
        } else {
            (id == Sc2Device.ID_WIRELESS || id == Sc2Device.ID_WIRELESS_X) && len >= 2
        }
        if (wireless) {
            val off = if (classic) {
                Sc1Device.isWirelessDisconnect(report, len)
            } else {
                report[1].toInt() and 0xFF == Sc2Device.WIRELESS_DISCONNECT
            }
            if (dongleLink && off) {
                Log.i(TAG, "dongle reports the controller on interface $iface powered off — releasing its wire slot")
                pads.remove(iface)?.let(::releasePad)
            }
            return
        }
        val pad = pads.getOrPut(iface) { newPad(iface) }
        val parsed = if (classic) {
            Sc1Device.parseState(report, len, pad.state)
        } else {
            Sc2Device.parseState(report, len, pad.state)
        }
        if (!parsed) {
            // Battery/status and future report types still belong to the as-is stream.
            forwardRaw(pad, report, len)
            return
        }
        if (router == null) {
            synchronized(uiLock) { if (router == null) onUiReport(pad) }
            return
        }
        val wire = pad.wire ?: return claim(pad)
        forwardRaw(pad, report, len)
        pad.mirror.push(
            wire, Sc2Device.wireButtons(pad.state.buttons),
            pad.state.lsX, pad.state.lsY, pad.state.rsX, pad.state.rsY, pad.state.lt, pad.state.rt,
        )
    }

    /**
     * UI mode, under [uiLock]: the first pad to report drives the menu. It joins the player
     * numbers as soon as they run, at rest until a person has pressed it, and its identity is read
     * here so that [streamTo] need not wait for it.
     */
    private fun onUiReport(pad: Pad) {
        if (uiIface == NO_IFACE) uiIface = pad.iface
        if (pad.iface != uiIface) return
        if (!uiCounted) {
            uiCounted = PlayerNumbers
                .connectedExternal(PlayerNumbers.MENU_STEAM_PAD, pad.pref, atStart = !uiPressed)
                .card(PlayerNumbers.MENU_STEAM_PAD) != null
        }
        if (!pad.identified) claim(pad)
        mirrorUi(pad.state)
        val sink = onUiState
        if (sink != null && pad.state != uiLast) {
            val seen = pad.state.copy()
            uiLast = seen
            sink(seen.copy(), classic)
        }
    }

    private fun newPad(iface: Int): Pad {
        val puck = dongleLink && !classic
        val pref = when {
            classic -> Gamepad.PREF_STEAMCONTROLLER
            puck -> Gamepad.PREF_STEAMCONTROLLER2_PUCK
            else -> Gamepad.PREF_STEAMCONTROLLER2
        }
        return Pad(iface, pref, puck)
    }

    /**
     * Read the pad's identity, then in a stream open its wire slot. On its own thread — a query
     * through a Puck blocks up to a second, and a GATT read must not wait inside a GATT callback.
     */
    private fun claim(pad: Pad) {
        if (pad.claiming) return
        pad.claiming = true
        val (wasClassic, link, started) = Triple(classic, activeLink, pad.epoch)
        Thread({
            val identity = if (pad.identified) {
                pad.identity
            } else {
                runCatching { readIdentity(link, pad.puck, wasClassic, pad.iface) }.getOrNull()
            }
            synchronized(pad) {
                if (started == pad.epoch) {
                    pad.identity = identity
                    pad.identified = true
                    router?.let { open(it, pad) }
                }
                pad.claiming = false
            }
        }, "pf-sc2-claim").start()
    }

    /**
     * Open [pad]'s wire slot and send its identity: the host builds the virtual pad from it, and
     * seats pads of one Puck on one virtual Puck. With every player number taken, reports drop
     * until one frees. Under the pad's lock.
     */
    private fun open(router: GamepadRouter, pad: Pad) {
        if (pad.wire != null) return
        // A Puck's pad slots are its interfaces 2–5. The host mirrors each 2015 pad as wired.
        val slot = if (pad.puck) (pad.iface - 2).coerceIn(0, 3) else 0
        val typed = GamepadRouter.TypedLink(pad.pref, hasMute = false) { onRetyped(pad) }
        pad.wire = router.openExternal(pad.pref, typed)?.also { p ->
            pad.identity?.let { (serial, replies) -> p.identity(slot, serial, replies) }
            val via = if (pad.puck) "Puck slot $slot" else "direct"
            Log.i(TAG, "SC2 captured → wire pad ${p.index} kind=${p.declared} ($via)")
        }
    }

    /**
     * The Controller type moved [pad] to another kind. Its motors stop: whoever drove them, Steam
     * through raw writes or the game through [rumble], drives them no longer.
     */
    private fun onRetyped(pad: Pad) {
        if (!classic) writeLink(HID_RAW_OUTPUT, RUMBLE_STOP, pad.iface)
    }

    /**
     * The serial and packed replies the host mirrors: the USB serial over a cable or Puck, the
     * engraved serial (`0xAE` attribute 1) over Bluetooth. Null when the pad answered nothing.
     */
    private fun readIdentity(link: Int, puck: Boolean, classic: Boolean, iface: Int): Pair<String, ByteArray>? {
        val packed = java.io.ByteArrayOutputStream()
        var unitSerial = ""
        var answered = 0
        var asked = 0
        while (true) {
            val request = if (classic) {
                NativeBridge.nativeSc1IdentityRequest(asked)
            } else {
                NativeBridge.nativeSc2IdentityRequest(puck, asked)
            } ?: break
            asked++
            val reply = when (link) {
                LINK_USB -> usb.exchange(request, iface)
                LINK_BLE -> ble.exchange(request)
                else -> null
            } ?: continue
            for (part in arrayOf(request, reply)) {
                val n = part.size.coerceAtMost(64)
                packed.write(n)
                packed.write(part, 0, n)
            }
            answered++
            if (request.drop(1).toByteArray().contentEquals(SERIAL_QUERY)) {
                unitSerial = reply.drop(4).takeWhile { it != 0.toByte() }.toByteArray().decodeToString()
            }
        }
        val serial = (if (link == LINK_USB) usb.serialNumber() else null) ?: unitSerial
        Log.i(TAG, "SC2 identity on interface $iface, serial=${serial.isNotEmpty()}, $answered/$asked replies")
        return if (answered == 0 && serial.isEmpty()) null else serial to packed.toByteArray()
    }

    private fun forwardRaw(pad: Pad, report: ByteArray, len: Int) {
        val wire = pad.wire ?: return
        val n = len.coerceAtMost(rawBuf.capacity())
        rawBuf.clear()
        rawBuf.put(report, 0, n)
        wire.hidReport(rawBuf, n)
    }

    /**
     * UI mode: edge-detect the parsed state into navigation key transitions. Buttons and triggers
     * map to their Android keycodes (press AND release, so the focus system sees real holds); the left
     * stick synthesizes ONE D-pad step per push past half deflection — the same single-move
     * behavior MainActivity gives ordinary pads' sticks.
     */
    private fun mirrorUi(state: Sc2Device.State) {
        val sink = onUiKey ?: return
        val held = HashSet<Int>(8)
        var i = 0
        while (i < UI_KEY_MAP.size) {
            if (state.buttons and UI_KEY_MAP[i] != 0) held.add(UI_KEY_MAP[i + 1])
            i += 2
        }
        // A trigger is a key past half its travel, and stays one until it is back at 0.3.
        fun pull(travel: Int, key: Int) {
            val floor = if (key in uiHeld) 76 else 127
            if (travel > floor) held.add(key)
        }
        pull(state.lt, android.view.KeyEvent.KEYCODE_BUTTON_L2)
        pull(state.rt, android.view.KeyEvent.KEYCODE_BUTTON_R2)
        for (key in held) if (key !in uiHeld) sink(key, true)
        for (key in uiHeld) if (key !in held) sink(key, false)
        uiHeld = held
        // Left stick → a HELD D-pad direction (device convention: +y = up): pressed while
        // deflected, released on centre/direction change. The console UI's probe machinery
        // turns a held direction into its own auto-repeat, exactly like a physical D-pad; the
        // focus-hook path moves once per press edge either way.
        val dir = when {
            state.lsX <= -STICK_NAV -> android.view.KeyEvent.KEYCODE_DPAD_LEFT
            state.lsX >= STICK_NAV -> android.view.KeyEvent.KEYCODE_DPAD_RIGHT
            state.lsY >= STICK_NAV -> android.view.KeyEvent.KEYCODE_DPAD_UP
            state.lsY <= -STICK_NAV -> android.view.KeyEvent.KEYCODE_DPAD_DOWN
            else -> 0
        }
        if (held.isNotEmpty() || dir != 0) uiPressed = true
        if (dir != uiStickDir) {
            // The D-pad bits share these keycodes; don't release a direction the physical
            // D-pad itself still holds (uiHeld tracks the button-sourced state).
            if (uiStickDir != 0 && uiStickDir !in uiHeld) sink(uiStickDir, false)
            if (dir != 0 && dir !in uiHeld) sink(dir, true)
            uiStickDir = dir
        }
    }

    /**
     * The menu pad drops, stops or goes to a stream: every held UI-mode key goes up, so nothing
     * sticks in the focus system, and its menu card leaves the player numbers.
     */
    private fun releaseUi() = synchronized(uiLock) {
        val sink = onUiKey
        if (sink != null) {
            for (key in uiHeld) sink(key, false)
            if (uiStickDir != 0 && uiStickDir !in uiHeld) sink(uiStickDir, false)
        }
        uiHeld = HashSet()
        uiStickDir = 0
        uiIface = NO_IFACE
        uiLast = null
        if (uiCounted) PlayerNumbers.gone(PlayerNumbers.MENU_STEAM_PAD)
        uiCounted = false
    }

    private fun onLinkClosed() {
        Log.i(TAG, "SC2 link closed (unplug / power-off)")
        releaseAll()
        reporting = false
        // BLE holds a standing connection request, so leave the transport selected: host raw
        // writes keep routing to it and the next state report re-opens the slot. USB has no such
        // request — release it (see the note in DsCapture.onLinkClosed) and go idle, or the same
        // process leaks a link per power-cycle, which the Puck does many times in one session.
        if (activeLink == LINK_USB) {
            activeLink = LINK_NONE
            dongleLink = false
            usb.stop()
        }
        onActiveChanged?.invoke(false)
    }

    /** Free [pad]'s wire slot; the UI keys it held go up. */
    private fun releasePad(pad: Pad) {
        synchronized(pad) {
            pad.epoch++
            pad.wire?.close()
            pad.wire = null
            pad.mirror = TypedMirror()
        }
        if (pad.iface == uiIface) releaseUi()
    }

    private fun releaseAll() {
        for (iface in pads.keys.toList()) pads.remove(iface)?.let(::releasePad)
        releaseUi()
    }

    private companion object {
        const val TAG = "Sc2Capture"
        const val LINK_NONE = 0
        const val LINK_USB = 1
        const val LINK_BLE = 2

        /** A Bluetooth link carries one pad; this is its key. */
        const val BLE_IFACE = 0
        const val NO_IFACE = -2

        /** A person pressed the menu pad in this process, so its card no longer waits for a press
         *  when the link comes back from a stream or a pause. */
        @Volatile var uiPressed = false

        val RUMBLE_STOP = Sc2Device.rumbleFrame(0, 0)

        /** The `0xAE` query for attribute 1, the engraved serial, after its report id. */
        val SERIAL_QUERY = byteArrayOf(0xAE.toByte(), 0x15, 0x01)

        /** The C ABI's `HID_RAW_OUTPUT` — the kind every output report goes out as. */
        const val HID_RAW_OUTPUT = 0
        const val HID_RAW_FEATURE = 1

        /** Right, then left trackpad: 2 ms on, 2 ms off, for [RUMBLE_MS]. */
        val CLASSIC_BUZZ = Array(2) { Sc1Device.hapticPulse(it, 2000, 2000, (RUMBLE_MS / 4).toInt()) }

        /** Matches the vibrator pulse the ordinary pad test gives: long enough to feel, short
         *  enough that a stuck stop frame is not a running motor. */
        const val RUMBLE_MS = 300L

        /** Half deflection (device i16 range) — the stick-to-focus threshold. */
        const val STICK_NAV = 16384

        /**
         * UI-mode mapping: SC2 button bit → Android keycode, as (bit, key) pairs. The menu acts
         * on the first twelve; the rest only count as a press for the player numbers.
         */
        val UI_KEY_MAP = intArrayOf(
            Sc2Device.DPAD_UP, android.view.KeyEvent.KEYCODE_DPAD_UP,
            Sc2Device.DPAD_DOWN, android.view.KeyEvent.KEYCODE_DPAD_DOWN,
            Sc2Device.DPAD_LEFT, android.view.KeyEvent.KEYCODE_DPAD_LEFT,
            Sc2Device.DPAD_RIGHT, android.view.KeyEvent.KEYCODE_DPAD_RIGHT,
            Sc2Device.A, android.view.KeyEvent.KEYCODE_BUTTON_A,
            Sc2Device.B, android.view.KeyEvent.KEYCODE_BUTTON_B,
            Sc2Device.X, android.view.KeyEvent.KEYCODE_BUTTON_X,
            Sc2Device.Y, android.view.KeyEvent.KEYCODE_BUTTON_Y,
            Sc2Device.LB, android.view.KeyEvent.KEYCODE_BUTTON_L1,
            Sc2Device.RB, android.view.KeyEvent.KEYCODE_BUTTON_R1,
            Sc2Device.MENU, android.view.KeyEvent.KEYCODE_BUTTON_START,
            Sc2Device.VIEW, android.view.KeyEvent.KEYCODE_BUTTON_SELECT,
            Sc2Device.L3, android.view.KeyEvent.KEYCODE_BUTTON_THUMBL,
            Sc2Device.R3, android.view.KeyEvent.KEYCODE_BUTTON_THUMBR,
            Sc2Device.STEAM, android.view.KeyEvent.KEYCODE_BUTTON_MODE,
            Sc2Device.L4, android.view.KeyEvent.KEYCODE_BUTTON_C,
            Sc2Device.R4, android.view.KeyEvent.KEYCODE_BUTTON_Z,
            Sc2Device.QAM, android.view.KeyEvent.KEYCODE_BUTTON_1,
            Sc2Device.L5, android.view.KeyEvent.KEYCODE_BUTTON_2,
            Sc2Device.R5, android.view.KeyEvent.KEYCODE_BUTTON_3,
            Sc2Device.LPAD_CLICK, android.view.KeyEvent.KEYCODE_BUTTON_4,
            Sc2Device.RPAD_CLICK, android.view.KeyEvent.KEYCODE_BUTTON_5,
        )
    }
}

/** Whether a host pad declared as [declared] reads the raw reports of a captured pad of kind
 *  [own], as core decides it (punktfunk-core `client/sc2.rs` `reads`). */
internal fun readsRaw(own: Int, declared: Int): Boolean =
    if (own == Gamepad.PREF_STEAMCONTROLLER) {
        declared == own
    } else {
        declared == Gamepad.PREF_STEAMCONTROLLER2 || declared == Gamepad.PREF_STEAMCONTROLLER2_PUCK
    }

/** The feature commands a host may send a 2015 pad after its report id 0. */
private val CLASSIC_HOST_COMMANDS = setOf(0x87, 0x8F, 0x9F, 0xB6, 0xC1, 0xCE)

/** What a host never sends a Steam Controller 2: lizard mode off and on, the factory settings. */
internal val TRITON_HELD_BACK = setOf(0x81, 0x85, 0x8E)

/**
 * Why a host write must not reach the pad, or null to write it. [kind] 1 is a feature report; a
 * Steam Controller 2's command is its first byte from `0x80`, else its second. Its output
 * reports (kind 0) carry an id from `0x80` to `0x89`. pf-client-core `sc2_capture.rs` refuses
 * the same (`clients/shared/pad-write-vectors.json`).
 */
internal fun hostWriteRefused(classic: Boolean, kind: Int, data: ByteArray): String? {
    if (kind == 0 && !classic) {
        val id = data.firstOrNull()?.toInt()?.and(0xFF)
        return if (id in 0x80..0x89) null else "not an output report the pad declares"
    }
    if (kind != 1) return if (classic) "a 2015 pad takes feature reports only" else null
    val bytes = data.map { it.toInt() and 0xFF }
    if (classic) {
        if (bytes.size < 2 || bytes[0] != 0) return "not a feature frame with report id 0"
        return if (bytes[1] in CLASSIC_HOST_COMMANDS) null else "command is not one the host forwards"
    }
    val first = bytes.firstOrNull() ?: return null
    val cmd = if (first >= 0x80) first else bytes.getOrNull(1) ?: return null
    return if (cmd in TRITON_HELD_BACK) "lizard mode and factory settings stay on the host" else null
}
