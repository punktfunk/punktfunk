// Host→client gamepad feedback rendering: one drain thread polls the rumble (0xCA) and
// HID-output (0xCD) planes and replays each update on the forwarded physical controller its
// wire pad index names —
//
//   rumble        → CHHapticEngine players (per-handle localities when the pad has them,
//                   one combined engine otherwise), a RumbleRenderer per pad,
//   lightbar      → GCDeviceLight,
//   player LEDs   → GCController.playerIndex (the DS bit patterns map to player 1–4),
//   trigger FX    → DualSenseTriggerEffect.parse → GCDualSenseAdaptiveTrigger,
//   pad sound     → PadAudio (macOS, a DualSense on USB; its own thread and core plane).
//
// Every forwarded controller on the session's side gets a per-pad feedback slot (its
// RumbleRenderer + last light / player-LED / trigger state) keyed on the wire index GamepadCapture
// streams it on; an update for a pad with no live slot is dropped, so one side's host never
// rumbles another side's controller. The drain waits only on the rumble pull (8 ms with a pad
// to drive, 50 ms without) and takes HID output without waiting, so it never spins.
// GameController profile mutation happens on main, CHHapticEngine work on the renderer's serial
// queue; the drain routes rumble under a lock and hops HID to main. A controller that leaves the
// forwarded set is reset (triggers off, player index unset) and its renderer silenced.
//
// `.hidRaw` never reaches main, as no GameController profile is involved. The drain hands it to
// `setSc2`'s capture (Steam's raw writes to an as-is Steam Controller 2). On macOS a virtual
// Switch Pro's rumble report also goes to the pad's RumbleRenderer, for a physical Switch Pro.

import Combine
import CoreHaptics
import Foundation
import GameController
import PunktfunkShared

public final class GamepadFeedback {
    private let connection: PunktfunkConnection
    private let manager: GamepadManager
    /// The session's side (`GamepadCapture.side`): only the controllers placed there are fed.
    private let side: UUID
    private let flag = StopFlag()
    private let drainDone = DispatchSemaphore(value: 0)
    private var drainStarted = false
    private var forwardedSub: AnyCancellable?
    private var movedSub: AnyCancellable?

    /// One forwarded controller's non-rumble feedback state (main-actor) — the GC target plus the
    /// last applied lightbar / player-LED / trigger, replayed if the controller on this pad swaps.
    @MainActor private final class Slot {
        var controller: GCController?
        var lastLight: (r: UInt8, g: UInt8, b: UInt8)?
        var lastPlayerBits: UInt8?
        var lastMicMode: UInt8?
        var lastTrigger: [DualSenseTriggerEffect?] = [nil, nil]
        init(controller: GCController?) { self.controller = controller }
    }
    /// HID / lightbar / player-LED slots, keyed by wire pad index. Main-actor only.
    @MainActor private var slots: [UInt8: Slot] = [:]

    /// Rumble renderers keyed by wire pad index, guarded by `routingLock` so the background drain
    /// thread can route an incoming envelope to the right pad's renderer while the main actor
    /// reconciles the set. RumbleRenderer serializes on its own queue, so calling `apply` from the
    /// drain thread is safe — only the map lookup needs the lock.
    private let routingLock = NSLock()
    private var rumbleByPad: [UInt8: RumbleRenderer] = [:]
    /// Another window's session owns the pads: rumble drops, and lightbar, player-LED and trigger
    /// writes are only cached until `setSilenced(false)` replays them. Guarded by `routingLock`.
    private(set) var silenced = false
    /// `stop()` ran: no renderer is built or retargeted after it. Guarded by `routingLock`.
    private var stopped = false

    /// The raw-report sink for `.hidRaw` events — the Steam Controller 2 capture's
    /// `Sc2Capture.onHidRaw(pad:kind:data:)`, registered by the session owner. Guarded by
    /// `routingLock` (set on the main actor, read on the drain thread). Routed WITHOUT the
    /// main-actor hop the led/trigger path takes: the Triton protocol re-sends rumble every
    /// ~40 ms (SDL's driver), the sink filters by pad itself, and its GATT write hops to the BLE
    /// queue anyway. nil (no capture registered) drops the event — the shape every unroutable
    /// feedback takes.
    private var hidRawSink: ((_ pad: UInt8, _ kind: UInt8, _ data: [UInt8]) -> Void)?
    /// The same capture's `Sc2Capture.onRumble(pad:low:high:)`, for a rumble no renderer takes:
    /// true when the capture holds that pad. Guarded by `routingLock`.
    private var sc2RumbleSink: ((_ pad: UInt8, _ low: UInt16, _ high: UInt16) -> Bool)?

    /// Opt-in device mirror (`DefaultsKey.rumbleOnDevice`, iPhone only): rumble the host
    /// addresses to controller 1 (wire pad 0) is ALSO rendered on this device's own Taptic
    /// Engine — for phone-clip pads that ship without rumble motors, where the phone body is the
    /// only actuator in the player's hands. Session-scoped (the setting is read once here); nil
    /// when off or where the device has no haptic actuator.
    private let deviceRumble: RumbleRenderer?

    #if os(macOS)
    /// A game's haptics and speaker sound, on the DualSense that plays them.
    private let padAudio: PadAudio
    #endif

    public init(connection: PunktfunkConnection, manager: GamepadManager, side: UUID) {
        self.connection = connection
        self.manager = manager
        self.side = side
        #if os(macOS)
        padAudio = PadAudio(connection: connection, hostSends: connection.hostSendsPadAudio)
        #endif
        #if os(iOS) || os(visionOS)
        if UserDefaults.standard.bool(forKey: DefaultsKey.rumbleOnDevice),
            CHHapticEngine.capabilitiesForHardware().supportsHaptics {
            deviceRumble = RumbleRenderer(actuator: .device)
        } else {
            deviceRumble = nil
        }
        #else
        deviceRumble = nil
        #endif
        // Capture self weakly in the hop too, so the inner sink's weak capture isn't shadowing
        // an implicit strong one — and the subscription (stored on self) never retain-cycles.
        Task { @MainActor [weak self] in
            guard let self else { return }
            self.forwardedSub = manager.$forwarded.sink { [weak self] list in
                MainActor.assumeIsolated { self?.reconcile(list) }
            }
            self.movedSub = manager.sidesMoved.sink { [weak self] move in
                MainActor.assumeIsolated {
                    if move == .take, let self { self.reconcile(self.manager.forwarded) }
                }
            }
        }
    }

    /// Safety net: the drain thread captures `connection` strongly and only `self` weakly, so if
    /// this is dropped without `stop()` (an abrupt teardown) the thread would poll forever and
    /// leak the connection — signal it to exit. (`stop()` is the normal path and also joins it.)
    deinit { flag.stop() }

    /// Map the DualSense player-LED bit patterns (5 LEDs, hid-playstation's player
    /// conventions) onto GCControllerPlayerIndex. Unknown patterns fall back to the lit
    /// count, clamped to the four indices GC offers.
    public static func playerIndex(forBits bits: UInt8) -> GCControllerPlayerIndex {
        switch bits & 0x1F {
        case 0: return .indexUnset
        case 0b00100: return .index1
        case 0b01010: return .index2
        case 0b10101: return .index3
        case 0b11011: return .index4
        default:
            let lit = (bits & 0x1F).nonzeroBitCount
            return GCControllerPlayerIndex(rawValue: min(lit, 4) - 1) ?? .index1
        }
    }

    /// Bring the per-pad feedback slots in line with the forwarded controllers on this side:
    /// drop pads no longer there (silence + release their renderer, reset their controller), add
    /// a slot + renderer for each new pad, and retarget a pad whose controller changed (a re-plug
    /// into the same freed index) — replaying its cached feedback onto the new device. A no-op
    /// after `stop()`.
    @MainActor
    private func reconcile(_ forwarded: [GamepadManager.DiscoveredController]) {
        guard !withRouting({ stopped }) else { return }
        let sides = manager.sides
        var want: [UInt8: GCController] = [:]
        for dc in forwarded {
            guard let handle = manager.handle(for: dc), sides.on(handle, side) else { continue }
            if let pad = manager.padIndex(for: dc) { want[pad] = dc.controller }
        }
        for (pad, slot) in slots where want[pad] == nil {
            reset(slot.controller)
            slots[pad] = nil
            let renderer = withRouting { rumbleByPad.removeValue(forKey: pad) }
            // `stop()` blocks on XPC to gamecontrollerd and a HID write to a departed pad: keep it
            // off main (the presenter's display link) and off the cooperative pool.
            if let renderer { DispatchQueue.global(qos: .utility).async { renderer.stop() } }
        }
        for (pad, controller) in want {
            if let slot = slots[pad] {
                guard slot.controller !== controller else { continue }
                reset(slot.controller)
                slot.controller = controller
                withRouting { rumbleByPad[pad]?.retarget(controller) }
                replay(pad, slot)
            } else {
                slots[pad] = Slot(controller: controller)
                let renderer = RumbleRenderer()
                // One lock span with `stop()`'s drain: it either stops this renderer or never sees it.
                withRouting {
                    guard !stopped else { return }
                    renderer.retarget(controller)
                    rumbleByPad[pad] = renderer
                }
            }
        }
        #if os(macOS)
        padAudio.update(withRouting { rumbleByPad })
        #endif
    }

    public func start() {
        guard !drainStarted else { return }
        drainStarted = true
        let thread = Thread { [connection, flag, drainDone, weak self] in
            // Per-iteration autorelease pool: no runloop on this thread, and the haptics/HID
            // rendering below autoreleases ObjC temporaries. `false` = session over.
            var alive = true
            while alive, !flag.isStopped {
                alive = autoreleasepool { () -> Bool in
                do {
                    // The pull blocks: the core wakes it on a wire update, and the timeout is the
                    // HID-output cadence. HDR metadata has its own lock, so nothing starves.
                    // Commands are EFFECTIVE levels from the core's policy engine
                    // (design/rumble-root-fix.md §D): leases, staleness and close-drain zeros are
                    // its, and the per-pad mailbox coalesces. Apply verbatim, in order.
                    let idle = self?.hasNoTarget ?? true // no pad to drive: 20 Hz is plenty
                    var rumbleBurst = 0
                    var next = try connection.nextRumbleCommand(timeoutMs: idle ? 50 : 8)
                    while rumbleBurst < 64, !flag.isStopped, let c = next {
                        self?.routeRumble(
                            pad: UInt8(truncatingIfNeeded: c.pad), low: c.low, high: c.high,
                            leftTrigger: c.leftTrigger, rightTrigger: c.rightTrigger)
                        rumbleBurst += 1
                        next = try connection.nextRumbleCommand(timeoutMs: 0)
                    }
                    // Drain a BOUNDED burst of hidout events so sustained 0xCD traffic (a game writing
                    // per-frame LED/trigger reports) can't spin here or block stop() past one cycle.
                    var burst = 0
                    while burst < 64, !flag.isStopped,
                          let ev = try connection.nextHidOutput(timeoutMs: 0) {
                        self?.render(ev)
                        burst += 1
                    }
                    return true
                } catch {
                    return false // .closed (or fatal) — the session is over
                }
                }
            }
            drainDone.signal()
        }
        thread.name = "punktfunk-feedback"
        thread.qualityOfService = .userInteractive
        thread.start()
    }

    /// Stop the drain and silence every pad's motors. Blocks until the drain thread exits (≤ one
    /// poll cycle) — call off the main actor, before `connection.close()`.
    public func stop() {
        flag.stop()
        if drainStarted {
            drainDone.wait()
            drainStarted = false
        }
        #if os(macOS)
        padAudio.stop()
        #endif
        let renderers = withRouting { () -> [RumbleRenderer] in
            stopped = true
            let r = Array(rumbleByPad.values)
            rumbleByPad.removeAll()
            hidRawSink = nil // no raw replay onto a capture the session owner is tearing down
            sc2RumbleSink = nil
            return r
        }
        for r in renderers { r.stop() }
        deviceRumble?.stop()
        // Drop the subscription and every dead pad's cached feedback — a controller change after
        // teardown must not replay this session's triggers/LEDs.
        Task { @MainActor in
            self.forwardedSub = nil
            self.movedSub = nil
            for slot in self.slots.values { self.reset(slot.controller) }
            self.slots.removeAll()
        }
    }

    /// Route one engine command to its pad's renderer, or to the Steam Controller capture that
    /// holds the pad (drain thread). A command for any other pad — one that just left the
    /// forwarded set — is dropped.
    private func routeRumble(
        pad: UInt8, low: UInt16, high: UInt16, leftTrigger: UInt16, rightTrigger: UInt16
    ) {
        let (renderer, sc2) = withRouting { (silenced ? nil : rumbleByPad[pad], sc2RumbleSink) }
        // Controller rumble off plays every command as a stop, so a motor already running halts.
        let off = Self.rumbleOff
        let (low, high) = off ? (0, 0) : (low, high)
        if let renderer {
            renderer.apply(
                low: low, high: high,
                leftTrigger: off ? 0 : leftTrigger, rightTrigger: off ? 0 : rightTrigger)
        } else if sc2?(pad, low, high) != true {
            return
        }
        // The opt-in mirror follows controller 1 ungated (probing cannot see a motor-less MFi
        // pad), handles only: folding trigger rumble onto the phone's one actuator would buzz it
        // at levels the game never asked for, so it drops them like any pad without trigger motors.
        if pad == 0 { deviceRumble?.apply(low: low, high: high) }
    }

    /// Quiet this session's feedback while another capture owns the pads, and put its lightbar,
    /// player LEDs and triggers back when it takes them again.
    @MainActor
    public func setSilenced(_ on: Bool) {
        let playing = withRouting { () -> [RumbleRenderer] in
            silenced = on
            return on ? Array(rumbleByPad.values) : []
        }
        for renderer in playing {
            renderer.apply(low: 0, high: 0, leftTrigger: 0, rightTrigger: 0)
            renderer.releaseSwitch()
        }
        #if os(macOS)
        padAudio.setSilenced(on)
        #endif
        if !on { for (pad, slot) in slots { replay(pad, slot) } }
    }

    /// Controller rumble is switched off in Settings; an unset key is on.
    static var rumbleOff: Bool {
        UserDefaults.standard.object(forKey: DefaultsKey.padRumble) as? Bool == false
    }

    private func withRouting<R>(_ body: () -> R) -> R {
        routingLock.lock()
        defer { routingLock.unlock() }
        return body()
    }

    /// No pad renderer and no raw sink: every rumble and HID command would be dropped.
    private var hasNoTarget: Bool { withRouting { rumbleByPad.isEmpty && hidRawSink == nil } }

    /// Register (or clear) the Steam Controller capture that plays `.hidRaw` events and its own
    /// pads' rumble. The session owner sets it beside starting the capture, and clears it BEFORE
    /// stopping either side, as Android's teardown does.
    public func setSc2(_ capture: Sc2Capture?) {
        withRouting {
            hidRawSink = capture?.onHidRaw
            sc2RumbleSink = capture?.onRumble
        }
    }

    private func render(_ ev: PunktfunkConnection.HidOutputEvent) {
        // Raw reports stay on the drain thread — no GameController profile is touched, and the
        // main-actor hop would only add latency to rumble's ~40 ms resends.
        if case let .hidRaw(pad, kind, data) = ev {
            #if os(macOS)
            // The renderer plays it only on a Switch Pro; controller rumble off drops it.
            if kind == 0, !Self.rumbleOff, let report = SwitchRumble.report(data),
               let renderer = withRouting({ silenced ? nil : rumbleByPad[pad] }) {
                renderer.playSwitchReport(report)
            }
            #endif
            let sink = withRouting { hidRawSink }
            // Controller rumble off plays Steam's rumble report as a stop, like every pad's.
            let muted = Self.rumbleOff && kind == 0 && data.first == 0x80
            sink?(pad, kind, muted ? [0x80] + [UInt8](repeating: 0, count: 9) : data)
            return
        }
        #if os(macOS)
        if case let .audioControl(pad, flags, raw) = ev {
            withRouting { silenced ? nil : rumbleByPad[pad] }?.playAudioControl(flags: flags, raw: raw)
            return
        }
        #endif
        DispatchQueue.main.async {
            MainActor.assumeIsolated { self.apply(ev) }
        }
    }

    @MainActor
    private func apply(_ ev: PunktfunkConnection.HidOutputEvent) {
        switch ev {
        case let .led(pad, r, g, b):
            guard let slot = slots[pad] else { return }
            slot.lastLight = (r, g, b)
            guard !withRouting({ silenced }) else { return }
            slot.controller?.light?.color = GCColor(
                red: Float(r) / 255, green: Float(g) / 255, blue: Float(b) / 255)
        case let .playerLEDs(pad, bits):
            guard let slot = slots[pad] else { return }
            slot.lastPlayerBits = bits
            guard !withRouting({ silenced }) else { return }
            slot.controller?.playerIndex = Self.playerIndex(forBits: bits)
        case let .micLED(pad, mode):
            // No GameController API: only the macOS raw-HID path lights it.
            guard let slot = slots[pad] else { return }
            slot.lastMicMode = mode
            guard !withRouting({ silenced }) else { return }
            withRouting { rumbleByPad[pad] }?.setMicLED(mode)
        case let .triggerEffect(pad, which, effect):
            guard which < 2, let slot = slots[pad] else { return }
            let parsed = DualSenseTriggerEffect.parse(effect)
            slot.lastTrigger[Int(which)] = parsed
            if !withRouting({ silenced }), let trigger = adaptiveTrigger(slot.controller, which) {
                parsed.apply(to: trigger)
            }
        case .hidRaw:
            // Routed on the drain thread (`render`) straight to the registered sink — a raw
            // report never touches a GameController profile, so it never reaches this actor.
            break
        #if os(macOS)
        case .audioControl:
            break // `render` hands it to the pad's renderer
        #endif
        }
    }

    /// Replay a pad's cached feedback onto its (swapped-in) controller so a re-plug looks the same.
    @MainActor
    private func replay(_ pad: UInt8, _ slot: Slot) {
        if let (r, g, b) = slot.lastLight {
            slot.controller?.light?.color = GCColor(
                red: Float(r) / 255, green: Float(g) / 255, blue: Float(b) / 255)
        }
        if let bits = slot.lastPlayerBits {
            slot.controller?.playerIndex = Self.playerIndex(forBits: bits)
        }
        if let mode = slot.lastMicMode {
            withRouting { rumbleByPad[pad] }?.setMicLED(mode)
        }
        for which in 0..<2 {
            if let effect = slot.lastTrigger[which],
               let trigger = adaptiveTrigger(slot.controller, UInt8(which)) {
                effect.apply(to: trigger)
            }
        }
    }

    @MainActor
    private func reset(_ controller: GCController?) {
        guard let c = controller else { return }
        c.playerIndex = .indexUnset
        // Put the lightbar out too: this class turned it on (`.led`, `.playerLEDs`), and every
        // DS write is valid-flag-selective, so a game's colour stays lit in firmware after the
        // stream or once the pad leaves the forwarded set. A DS4 has no player LEDs; a
        // DualSense's sit apart from its lightbar.
        c.light?.color = GCColor(red: 0, green: 0, blue: 0)
        if let ds = c.extendedGamepad as? GCDualSenseGamepad {
            ds.leftTrigger.setModeOff()
            ds.rightTrigger.setModeOff()
        }
    }

    @MainActor
    private func adaptiveTrigger(_ controller: GCController?, _ which: UInt8) -> GCDualSenseAdaptiveTrigger? {
        guard let ds = controller?.extendedGamepad as? GCDualSenseGamepad else { return nil }
        return which == 0 ? ds.leftTrigger : ds.rightTrigger
    }
}
