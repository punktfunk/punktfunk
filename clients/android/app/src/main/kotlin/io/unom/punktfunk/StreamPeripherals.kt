package io.unom.punktfunk

import android.content.BroadcastReceiver
import android.content.Context
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbManager
import android.util.Log
import android.view.SurfaceView
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.unit.IntSize
import io.unom.punktfunk.console.SkiaConsole
import io.unom.punktfunk.kit.DeviceGyro
import io.unom.punktfunk.kit.DsBluetooth
import io.unom.punktfunk.kit.DsCapture
import io.unom.punktfunk.kit.FeelPlayer
import io.unom.punktfunk.kit.Gamepad
import io.unom.punktfunk.kit.GamepadFeedback
import io.unom.punktfunk.kit.GamepadRouter
import io.unom.punktfunk.kit.KishiCoils
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.PadMic
import io.unom.punktfunk.kit.PadSensors
import io.unom.punktfunk.kit.Sc2Capture
import io.unom.punktfunk.kit.SessionAccess
import io.unom.punktfunk.kit.SessionEndClass
import io.unom.punktfunk.kit.Shortcuts
import io.unom.punktfunk.kit.VideoFit
import io.unom.punktfunk.kit.WiredPads
import io.unom.punktfunk.models.ActiveSession
import io.unom.punktfunk.kit.deviceBodyVibrator

/**
 * Everything that runs beside the picture for one session — the pad router and its chords, the
 * physical mouse, the host's cursor and the TV remote-as-pointer, the shared clipboard, host→pad
 * feedback, the phone and pad sensors, and the two USB captures — built in [start] and released
 * in [stop], in the order the handle's lifetime needs. Writes its state through [ui]; reads the
 * views it needs through the lambdas, which resolve live (the views attach after this object
 * exists).
 *
 * In a pad session ([ActiveSession.padOnly]) the controllers are all there is: no quick-action
 * ring, no pointer and no keyboard for the host. The parameters with a default are the picture's,
 * and such a session leaves them out.
 */
internal class StreamPeripherals(
    private val context: Context,
    private val activity: MainActivity?,
    private val session: ActiveSession,
    private val ui: StreamUi,
    private val ring: RingState? = null,
    private val haptics: ConsoleHaptics? = null,
    private val isTv: Boolean = false,
    private val stopMic: () -> Unit = {},
    private val keyCapture: () -> KeyCaptureView?,
    private val videoView: () -> SurfaceView? = { null },
    private val containerSize: () -> IntSize = { IntSize.Zero },
    private val video: () -> VideoFrame = { VideoFrame(VideoFit.FIT, 0, 0) },
    private val onSessionEnded: (SessionEndClass) -> Unit,
) {
    private val handle = session.handle
    private val settings = session.settings
    private lateinit var router: GamepadRouter
    private val padMic = PadMic(settings.systemButtonsForward())
    private lateinit var mouse: MouseForwarder
    private var remote: RemotePointer? = null
    private var hostCursor: HostCursor? = null
    private var clip: ClipboardSync? = null
    private lateinit var feedback: GamepadFeedback
    private var phoneGyro: DeviceGyro? = null
    private var padSensors: PadSensors? = null
    private var sc2: Sc2Capture? = null
    private var sc2UsbReceiver: BroadcastReceiver? = null
    private val usb = context.getSystemService(Context.USB_SERVICE) as UsbManager
    private var wired: WiredPads<UsbDevice>? = null
    private var dsBluetooth: DsBluetooth? = null
    private var dsUsbReceiver: BroadcastReceiver? = null
    private var kishi: KishiCoils? = null
    private var kishiUsbReceiver: BroadcastReceiver? = null
    private var decor: android.view.View? = null

    /** A pad or the keyboard fired a shortcut the router does not act on itself ([fireShortcut]). */
    var onShortcut: ((Shortcuts.Action, Shortcuts.Phase) -> Unit)? = null

    /** The key row's modifiers ([KeyRow]), which the system keyboard's keys go under too. */
    val keyLatch = KeyLatch { vk, down, flags -> NativeBridge.nativeSendKey(handle, vk, down, flags) }

    fun start() {
        activity?.padSession = session.padOnly
        activity?.streamHandle = handle // route hardware keys to this session
        activity?.keyLatch = keyLatch
        // A menu cue may still hold a pad's coils, which a capture below claims.
        FeelPlayer.release()
        // Multi-controller router: a stable wire pad index per connected controller, per-device axis
        // state, Arrival/Remove on hot-plug, and feedback routed back by pad index. Forwards every
        // controller (Automatic). Built here, released on dispose.
        // The session's shortcuts, less what Android cannot do: one engine per pad, one for keys.
        val shortcuts = if (session.padOnly) {
            settings.padSessionShortcuts()
        } else {
            val ringCfg = OverlayConfig.parse(settings.overlayActions)
            settings.shortcutBindings().bindings.filter { it.actsHere(ringCfg) }
        }
        router = GamepadRouter(
            context, handle, settings.gamepad, settings.gamepadForwarding,
            settings.systemButtonsForward(), shortcuts,
        )
        activity?.gamepadRouter = router
        // A pad gets its slot on its first press, so the start banner asks what is connected.
        ui.padPresent = Gamepad.pads().isNotEmpty()
        // End stream from a pad (by default the exit chord held 1 s) is a deliberate quit: signal
        // it so the host skips the keep-alive linger, unlike a host-ended / backgrounded drop.
        activity?.requestStreamExit = { NativeBridge.nativeDisconnectQuit(handle); onSessionEnded(SessionEndClass.LOCAL) }
        router.onExitChord = { activity?.requestStreamExit?.invoke() }
        // "Keep holding to leave…" while an End stream hold counts down. Runs on the main thread.
        router.onExitArmed = { armed -> ui.exitArming = armed }
        // A captured Sony pad whose motion this session cannot carry. Fires once per pad, at the
        // moment it is claimed, on the main thread.
        router.onMotionUnreachable = { ui.motionHint = true }
        // A pad's own mute button. Ignored when no capture is running: a "Microphone muted" hint
        // over a mic nobody opened would be a lie.
        router.onMicChord = {
            if (ui.micRunning) ui.mute(!ui.micMuted)
        }
        // Quick actions from a pad (Select + A by default) opens the ring at the screen centre;
        // while it is up the pad belongs to it.
        if (ring != null) {
            router.onRingChord = { pad ->
                haptics?.confirm()
                ring.openAt(Offset(containerSize().width / 2f, containerSize().height / 2f))
                ring.opener = pad
            }
            router.onRingNav = { ring.nav(it) }
        }
        router.onShortcut = { a, p -> onShortcut?.invoke(a, p) }
        activity?.keyShortcuts = Shortcuts.Engine(shortcuts, Shortcuts.Device.KEYBOARD)
        activity?.fireShortcut = { a, p -> onShortcut?.invoke(a, p) }
        // Both of the ring's claims on its input, taken and dropped on the same edge: the pad
        // through the router, everything key-shaped through the activity. A TV remote is neither a
        // finger nor a pad, so without the second one the ring opens and cannot be driven.
        ring?.onOpenChange = { open ->
            router.setRingOpen(open)
            activity?.ringKeys = if (open) ({ nav -> ring.nav(nav) }) else null
            // A mouse drives the ring like a finger (StreamPointer shows its pointer), and no
            // click lands in the game.
            mouse.setSuspended(open)
        }
        // Physical mouse: uncaptured hover/click/wheel forwards as absolute pointing; captured
        // (setting or Release input, Ctrl+Alt+Shift+Q by default) raw deltas as relative mouse-look.
        decor = activity?.window?.decorView
        val viewConfig = android.view.ViewConfiguration.get(context)
        mouse = MouseForwarder(
            handle,
            // A pad session grabs the pointer for a controller's touchpad alone.
            captureWanted = settings.mouseMode == MouseMode.CAPTURE && !session.padOnly,
            // A touchpad's ACTION_SCROLL axes price distance through the OS scroll factors;
            // the display density turns those pixels into the wire's DIP.
            scrollFactorV = viewConfig.scaledVerticalScrollFactor,
            scrollFactorH = viewConfig.scaledHorizontalScrollFactor,
            density = context.resources.displayMetrics.density,
            // Window point → frame pixel through the picture's placement (see MouseForwarder.frameAt)
            // — read live, so it is right from the frame the SurfaceView is first laid out. The
            // SurfaceView sits at the placement's rect, so the container's origin is its origin
            // less that offset.
            frameAt = { wx, wy ->
                videoView()?.takeIf { it.width > 0 && it.height > 0 }?.let { v ->
                    val map = video().at(containerSize())
                    if (map.isEmpty) return@let null
                    val loc = IntArray(2)
                    v.getLocationInWindow(loc)
                    val p = map.placement
                    val cx = wx - (loc[0] - p.dstX)
                    val cy = wy - (loc[1] - p.dstY)
                    val onPicture = cx >= p.dstX && cx < p.dstX + p.dstW && cy >= p.dstY && cy < p.dstY + p.dstH
                    intArrayOf(map.x(cx), map.y(cy), map.width, map.height, if (onPicture) 1 else 0)
                }
            },
            touchpad = { ui.touchpad },
            takenBack = activity?.takenBack ?: TakenBack(),
            padTouchpad = PadTouchpad(router),
            takesTouch = router::takesTouch,
        )
        mouse.onRequestCapture = {
            // The grab needs the (focusable) capture view: focus it, then ask. Posted so a
            // request racing view attach/focus settles on the next frame.
            keyCapture()?.let { v ->
                v.post {
                    v.requestFocus()
                    mouse.grab(v)
                }
            }
        }
        // Capture is the window's, so the decor view releases it too — and unlike the capture
        // view it is still attached when stop() runs from the composable's dispose.
        mouse.onReleaseCapture = { decor?.releasePointerCapture() }
        activity?.mouseForwarder = mouse
        followCursor()
        // TV remote-as-pointer: hold SELECT ≈ 0.8 s to toggle; the D-pad then glides the host
        // cursor (see RemotePointer). TV only — a phone's remote-less keys stay on the VK path.
        remote = if (isTv) {
            RemotePointer(
                handle,
                // Moves are host pixels, so the glide scales with the stream's width, not the TV's.
                surfaceWidth = {
                    video().width.takeIf { it > 0 }
                        ?: videoView()?.width?.takeIf { it > 0 } ?: decor?.width ?: 1920
                },
                onActiveChanged = { on ->
                    ui.remotePointerOn = on
                    if (on) handBack() // the remote steers the host pointer now
                },
                // The toggle TYPES — summoning also needs the KEYBOARD grant (hiding is free).
                onKeyboardToggle = {
                    keyCapture()?.let { v ->
                        if (v.imeShown || ui.accessGrants and SessionAccess.KEYBOARD != 0) {
                            v.setImeVisible(!v.imeShown)
                        }
                    }
                },
            )
        } else {
            null
        }
        activity?.remotePointer = remote
        // Everything the grant gates hang off now exists — apply the session's access level once
        // up front (the poll only re-applies on change, and a restricted session is restricted
        // from its first event, not from its first poll).
        applyAccess(ui.accessGrants)
        // Shared clipboard (text v1): only when the user setting is on AND the session's access
        // includes the clipboard AND the host has a working clipboard service. Ungranted, the
        // host's policy resolution declines everything anyway (grants AND into it); not starting
        // the sync is the client-side mirror — no offers announced, no poll thread for a plane
        // that cannot move. Applied at session start only, like the host's own coordinator gate.
        clip = if (session.clipboardSync &&
            ui.accessGrants and SessionAccess.CLIPBOARD != 0 &&
            NativeBridge.nativeClipSupported(handle)
        ) {
            ClipboardSync(context, handle).also { it.start() }
        } else {
            null
        }
        // Host→client feedback (rumble + DualSense lightbar/LEDs), routed to each controller by pad
        // index via the router; poll threads stopped + joined before the router is released and the
        // session closed. The device's own vibrator plays a motorless built-in pad's rumble, and
        // with "Rumble on this phone" (opt-in) it also mirrors controller 1's.
        feedback = GamepadFeedback(
            handle,
            router,
            padMic,
            bodyVibrator = deviceBodyVibrator(context),
            mirrorPad0 = settings.rumbleOnPhone,
            rumble = settings.padRumble,
        ).also { it.start() }
        // Ahead of the links below, which show the microphone's state on the pad they open.
        val followMic = { if (padMic.follow(ui.micMuted, ui.micRunning)) feedback.showMicLight() }
        ui.onMicChange = followMic
        followMic()
        // "Gyro from this phone" (opt-in): this device's IMU speaks for controller 1's motion
        // while wire pad 0 is a controller without a gyro of its own — the rumble mirror's
        // sibling, data flowing the other way. The mirror gates itself per sample (it stands
        // down whenever pad 0's controller has motion of its own — a capture link below, or a
        // pad whose own sensors PadSensors is reading), so it composes without coordination here.
        phoneGyro = if (settings.gyroOnPhone && settings.gamepadForwarding) {
            DeviceGyro(context, handle, router).also { it.start() }
        } else {
            null
        }
        // A Bluetooth controller's OWN gyro, through the platform sensor framework (API 31+):
        // a BT DualSense / DS4 / Switch Pro / 8BitDo is an ordinary InputDevice, so none of the
        // capture links below ever sees it. No separate setting — this is the pad's own IMU doing
        // what the pad is for, and unlike the USB captures it claims nothing; forwarding being
        // off is the only thing that silences it.
        padSensors = if (settings.gamepadForwarding) {
            PadSensors(router).also { it.start() }
        } else {
            null
        }
        // Free a disconnected controller's rumble/lights bindings promptly (else the open lights
        // session leaks until the session ends), and take its sensor listeners off with it — the
        // same callback also fires when a USB capture below CLAIMS the pad, which is what keeps
        // the claimed pad from being fed motion twice. The router owns hot-plug; the feedback owns
        // the binds. Assigned before the captures are constructed, so their claims land on it.
        router.onSlotClosed = { deviceId ->
            feedback.onDeviceRemoved(deviceId)
            padSensors?.onSlotClosed(deviceId)
            dsBluetooth?.onSlotClosed(deviceId)
            // A capture link's pad closes on the link's thread.
            decor?.post { mouse.padsChanged() }
        }
        // The other edge: a controller that arrives (or first speaks) mid-session gets its sensors
        // read too. The pads already connected were swept by PadSensors.start() above — both run
        // on the main thread with nothing between them, so no controller falls through the gap.
        router.onSlotOpened = { deviceId ->
            padSensors?.onSlotOpened(deviceId)
            dsBluetooth?.onSlotOpened(deviceId)
            mouse.padsChanged()
            // A pad that wakes up a second into the stream still deserves the chord banner — the
            // desktop rebuilds its banner text every frame for exactly this case.
            ui.padPresent = true
        }
        // A Bluetooth DualSense's triggers, lights, haptics and speaker, where this Android lets an
        // app write to the pad. Nothing to opt out of: it claims nothing and falls back by itself.
        dsBluetooth = if (settings.gamepadForwarding) {
            DsBluetooth(context, router, padMic).also { bt ->
                bt.onLinked = feedback::onDeviceRemoved
                if (settings.padHaptics || settings.padSpeaker) {
                    bt.padSpeaker = settings.padSpeaker
                    bt.padAudio = object : DsBluetooth.PadAudioHook {
                        override fun start(link: DsBluetooth.Link): Boolean {
                            NativeBridge.nativeSetPadSpeakerVolume(
                                link.pad,
                                SkiaConsole.padSpeakerVolume(context, link.key),
                            )
                            return NativeBridge.nativeStartPadAudioBt(
                                handle,
                                link.pad,
                                link.out,
                                settings.padHaptics,
                                settings.padSpeaker,
                            )
                        }

                        override fun stop(pad: Int) = NativeBridge.nativeStopPadAudio(handle, pad)
                    }
                }
                bt.start()
            }
        } else {
            null
        }
        // Steam Controller 2 as-is passthrough (opt-out): capture a wired/Puck USB pad — or an
        // already-paired BLE one — and forward its raw reports; the host mirrors a real
        // 28DE:1302 that its Steam drives directly, and Steam's rumble/settings writes come back
        // through feedback.onHidRaw onto the physical controller. With another Controller type the
        // host builds that pad, and its rumble comes back through feedback.sinks. Engages only when
        // such a pad is actually present; the wire slot is claimed lazily on its first state report.
        // A menu-time capture (UI navigation) goes on as the stream's, on the same link: the pad
        // keeps its player number and plays at once. A new one starts in onDispose, once the
        // stream has released the link.
        val menu = activity?.takeSc2Menu()
        val sc2 = if (settings.gamepadForwarding) {
            menu ?: Sc2Capture(context, router)
        } else {
            menu?.stop()
            null
        }
        this.sc2 = sc2
        if (sc2 != null) feedback.onHidRaw = sc2::onHidRaw
        menu?.takeIf { it === sc2 }?.streamTo(router)
        // After every listener above: a slot keeps what it found set when it opened. After the
        // Steam Controller's arrival: the host builds a lower placed pad first once it is declared.
        router.wakeHeld()
        if (sc2 != null && !sc2.isActive) {
            val usbDev = sc2.findUsbDevice()
            if (usbDev != null) {
                sc2UsbReceiver = requestUsbCapture(
                    context, usbDev, "io.unom.punktfunk.SC2_USB_PERMISSION", 0, "SC2", start = sc2::startUsb,
                )
            } else {
                // No USB pad: fall back to a bonded BLE one. The Bluetooth-permission gate lives
                // inside pairedBleAddress() (it answers null, and says why, when the grant is
                // missing) rather than being restated here — the grant itself is asked for where
                // a user can act on it, in the console UI and the Controllers screen.
                sc2.pairedBleAddress()?.let { addr ->
                    Log.i("punktfunk", "SC2: no USB pad — using the paired BLE controller")
                    sc2.startBle(addr)
                }
            }
        }
        // Sony pad capture (DualSense / Edge / DualShock 4, opt-out): claim each USB-connected
        // pad's HID interface and drive it directly — rumble without a kernel force-feedback
        // driver, plus adaptive triggers (no platform API), the touchpad, and lightbar, player
        // LEDs (platform path: API 33+) and gyro (API 31+). Uncaptured (toggle
        // off / permission denied / Bluetooth) the pad stays on the ordinary InputDevice path —
        // the automatic fallback. Host feedback routes back through feedback.sinks; the claim
        // frees the pad's InputDevice slot itself (see DsCapture.startUsb), so the wire index
        // hands over deterministically.
        feedback.sinks = listOfNotNull(dsBluetooth, sc2)
        if (settings.dsCapture && settings.gamepadForwarding) {
            wired = WiredPads({ DsCapture.attached(usb) }, usb::hasPermission, ::wiredCapture).also { it.sync() }
            askForWiredPads(DsCapture.attached(usb))
        }
        // A Razer Kishi's coils: Android reports no vibrator for them, so its rumble goes over
        // USB. The gamepad itself stays on the InputDevice path.
        val kishi = if (settings.padRumble && settings.gamepadForwarding) KishiCoils(context) else null
        this.kishi = kishi
        feedback.coils = kishi
        kishi?.findDevice()?.let { usbDev ->
            kishiUsbReceiver = requestUsbCapture(
                context, usbDev, "io.unom.punktfunk.KISHI_USB_PERMISSION", 3, "Kishi",
            ) { kishi.start(it) }
        }
        activity?.recaptureUsbPads = ::recaptureUsbPads
    }

    /** One wired Sony pad's capture, which renders the host's feedback for the pad it holds. */
    private fun wiredCapture(): DsCapture {
        val ds = DsCapture(context, router, padMic)
        // Tier-A pad audio: render the host's 0xD1 streams on the pad's own 4-channel USB
        // audio device. Bound here rather than inside DsCapture because the session handle
        // lives at this layer; DsCapture decides WHEN (it knows the wire index and the link
        // lifetime), this decides WHETHER.
        if (settings.padHaptics || settings.padSpeaker) {
            ds.padSpeaker = settings.padSpeaker
            ds.padAudio = object : DsCapture.PadAudioHook {
                override fun start(pad: Int, fd: Int): Boolean {
                    // The console's per-controller volume, set before the first frame decodes.
                    val volume = ds.padKey?.let { SkiaConsole.padSpeakerVolume(context, it) } ?: 100
                    NativeBridge.nativeSetPadSpeakerVolume(pad, volume)
                    val ok = NativeBridge.nativeStartPadAudio(
                        handle,
                        pad,
                        fd,
                        settings.padHaptics,
                        settings.padSpeaker,
                    )
                    Log.i("punktfunk", "pad audio on pad $pad: ${if (ok) "started" else "unavailable"}")
                    return ok
                }

                // Returns only once the render thread is joined — DsCapture calls this before
                // closing the connection whose descriptor that thread borrows.
                override fun stop(pad: Int) = NativeBridge.nativeStopPadAudio(handle, pad)
            }
        }
        feedback.sinks += ds
        return ds
    }

    /**
     * Ask for each of [pads] without a grant, one after the other: Android may drop a second
     * request while the first one's dialog is up. A refused pad stays on the ordinary input path.
     */
    private fun askForWiredPads(pads: List<UsbDevice>) {
        dsUsbReceiver?.let { runCatching { context.unregisterReceiver(it) } }
        dsUsbReceiver = null
        val left = pads.dropWhile(usb::hasPermission)
        val dev = left.firstOrNull() ?: return
        val answered = {
            wired?.sync()
            askForWiredPads(left.drop(1))
        }
        // Its OWN action, not [DS_USB_PERMISSION_ACTION] — the Controllers screen, MainActivity
        // and the console shell request their grants with that one, and a stream must not
        // answer them. requestCode 2: 0/1 are the SC2 stream/menu grants.
        dsUsbReceiver = requestUsbCapture(
            context, dev, "io.unom.punktfunk.DS_USB_PERMISSION", 2, "Sony pad", denied = answered,
        ) { answered() }
    }

    /**
     * The host's forwarded cursor, on only while the host offers it: then the mouse pointer wears
     * it while the mouse drives it. A standing one says again who draws, since the host
     * composites after a switch until it hears that. Main thread, after [start].
     */
    fun followCursor() {
        hostCursor = followOffer(
            hostCursor,
            ui.caps.cursor,
            make = {
                HostCursor(
                    handle,
                    // The channel is read here too, so a withdrawn one hides within one poll.
                    mouseFree = {
                        !mouse.captured && mouse.pointerGranted && NativeBridge.nativeCursorChannel(handle)
                    },
                    publish = { ui.hostPointer = it },
                ).also {
                    mouse.onAbs = it::mouseAt
                    it.start()
                }
            },
            again = HostCursor::resend,
            drop = {
                mouse.onAbs = null
                it.stop()
                ui.hostPointer = null
            },
        )
    }

    /** Touch or the remote moved the host pointer: a client-drawn cursor goes back to the host. */
    fun handBack() {
        hostCursor?.handBack()
    }

    /**
     * A pad plugged in or out mid-stream: capture each whose grant already stands. An unplug ends
     * the link; without this the pad stays on the plain input path for the rest of the session.
     * Never asks — a permission dialog does not belong in the middle of a game.
     */
    private fun recaptureUsbPads() {
        wired?.sync()
        sc2?.takeIf { !it.isActive }?.findUsbDevice()?.takeIf(usb::hasPermission)?.let { sc2?.startUsb(it) }
        kishi?.takeIf { !it.isActive }?.findDevice()?.takeIf(usb::hasPermission)?.let { kishi?.start(it) }
    }

    /** The stream left the screen but lives on, or is about to end there; false once it is back. */
    fun setAway(away: Boolean) {
        wired?.setAway(away)
    }

    /**
     * Push a grant mask into every gate that consults one — at session start (once the
     * router/forwarders exist) and again whenever the poll sees the mask change (an AccessUpdate
     * revoked or restored something mid-session). The gates it does NOT reach — the Compose-side
     * ones (the touch layer, the IME summon, the banner line, the chip) — key on
     * `ui.accessGrants` directly and re-run on the state write.
     */
    fun applyAccess(grants: Int) {
        activity?.streamAccess = grants
        activity?.gamepadRouter?.gamepadGranted = grants and SessionAccess.GAMEPAD != 0
        val pointerOk = grants and SessionAccess.POINTER != 0
        activity?.mouseForwarder?.let { m ->
            m.pointerGranted = pointerOk
            // A revocation must also let an existing grab go (and lift held buttons): a captured
            // mouse that moves nothing reads as a broken mouse, not a spectator session.
            if (!pointerOk) m.release()
        }
        activity?.remotePointer?.setGranted(pointerOk)
        // Mic revoked mid-session: stop the capture. The host drops mic frames against the live
        // grant, and an open mic (with the platform's recording indicator lit) feeding a plane
        // the host drops would be the worst kind of lie. Not restarted here on a re-grant, though
        // the host would forward again.
        if (grants and SessionAccess.MIC == 0 && ui.micRunning) stopMic()
    }

    /** Release in the order the handle's lifetime needs; the caller closes the handle after. */
    fun stop() {
        activity?.recaptureUsbPads = null
        clip?.stop() // stop + join the clipboard poll thread BEFORE the handle is freed
        mouse.onAbs = null
        hostCursor?.stop() // same: its poll thread pulls through the handle
        feedback.onHidRaw = null
        feedback.sinks = emptyList()
        feedback.coils = null
        feedback.stop() // stop + join the poll threads BEFORE the router is released / handle freed
        kishiUsbReceiver?.let { runCatching { context.unregisterReceiver(it) } }
        kishi?.stop() // after the join: no rumble command is still on its way to the coils
        phoneGyro?.stop() // join the sensor thread + park pad 0's rotation at zero, same ordering rule
        // After the mirror, so it cannot resume writing pad 0 in the gap when a pad's own
        // sensors let go of it; before the router is released, so the parks still find slots.
        padSensors?.stop()
        dsBluetooth?.stop() // its renderer is joined and the pads are neutral before the slots go
        sc2UsbReceiver?.let { runCatching { context.unregisterReceiver(it) } }
        sc2?.stop() // release the USB/BLE link + free the wire slot (host tears the pad down)
        dsUsbReceiver?.let { runCatching { context.unregisterReceiver(it) } }
        wired?.stop() // rumble-stop on the physical pad + release the USB link + free the wire slot
        wired = null // a late lifecycle event must not claim it again
        router.onExitArmed = null // don't poke Compose state from release()'s flush while tearing down
        router.onMicChord = null // same: no mute toggle on buttons released during teardown
        ui.onMicChange = null
        router.onShortcut = null // same: no action fired by a held key combination coming up
        router.onRingChord = null
        router.onRingNav = null
        ring?.onOpenChange = null
        activity?.ringKeys = null // a session torn down with the ring up must not keep the keys
        activity?.keyShortcuts = null
        activity?.fireShortcut = null
        keyLatch.release()
        activity?.keyLatch = null
        router.onMotionUnreachable = null // same: no notice raised by a slot closing at teardown
        router.release() // flush every slot (nothing sticks host-side) + drop the hot-plug listener
        activity?.gamepadRouter = null
        // Mouse/remote-pointer teardown: lift held buttons, drop the grab.
        mouse.release()
        activity?.mouseForwarder = null
        remote?.release()
        activity?.remotePointer = null
        activity?.streamHandle = 0L
        activity?.padSession = false
        activity?.streamAccess = SessionAccess.ALL // grants are per session, like the handle
        activity?.requestStreamExit = null
        // Back in the menus: the SC2 (if present) resumes driving the console UI.
        activity?.startSc2MenuNav()
    }
}
