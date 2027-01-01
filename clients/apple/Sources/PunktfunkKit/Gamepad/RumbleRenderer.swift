import CoreHaptics
import Foundation
import GameController
import os
import PunktfunkShared

private let log = ClientLog(category: "gamepad")

/// Tuning constants + the pure scheduling decisions of the rumble renderer, split out so the
/// policy is unit-testable without a `CHHapticEngine` or a physical pad.
enum RumbleTuning {
    /// Haptic segment length. **No event is ever infinite**: a player the renderer loses track
    /// of (a stop dropped inside CoreHaptics, an engine race) self-silences when its segment
    /// expires, so this is the hard ceiling on how long the actuator can diverge from the
    /// target state.
    static let segmentSeconds: TimeInterval = 4.0
    /// Re-arm the successor segment once the current one has less than this left. Generous
    /// against the ticker period so a steady rumble can never miss the boundary and gap.
    static let rearmHeadroom: TimeInterval = 1.0
    /// Renderer ticker period while anything is (or should be) audible. Silence runs no timer.
    static let tickSeconds: TimeInterval = 0.05
    /// Minimum spacing between player rebuilds for nonzero→nonzero level changes — a game
    /// ramping rumble per frame would otherwise stop/start players at 60+ Hz, which is exactly
    /// the churn that lost stops inside CoreHaptics. Newest level wins when the window opens;
    /// zero is never throttled.
    static let minRebakeSeconds: TimeInterval = 0.025
    /// Levels closer than this (≈0.4 % of full scale) are the same level — an identical host
    /// refresh must never rebuild a player.
    static let levelEpsilon: Float = 1.0 / 256.0
    /// macOS DualSense raw-HID path: re-write an unchanged nonzero level this often so the
    /// pad's firmware never times the rumble out mid-effect (Bluetooth pads watchdog output
    /// reports), and a dropped report heals.
    static let hidKeepaliveSeconds: TimeInterval = 0.9

    /// `CHHapticEvent` sharpness = actuator frequency. A DualSense's voice-coil motors need a
    /// defined frequency to move at all (an intensity-only event left them silent) while a
    /// classic Xbox ERM rotor ignores it. On split-handle pads the wire's two motors render at
    /// distinct frequencies mirroring the real hardware they emulate — low/left ≈ the heavy
    /// low-frequency rotor, high/right ≈ the light buzzer; a single combined actuator keeps the
    /// proven mid value. The impulse-trigger motors are small and light — the same character as
    /// the high/right buzzer — so they reuse `sharpnessHigh` rather than introduce a number
    /// nobody has measured on real trigger hardware.
    static let sharpnessLow: Float = 0.3
    static let sharpnessHigh: Float = 0.7
    static let sharpnessCombined: Float = 0.5

    /// Wire amplitude (0...0xFFFF) → CoreHaptics intensity (0...1).
    static func amplitude(_ wire: UInt16) -> Float { Float(wire) / 65535 }
    /// Wire amplitude → DualSense HID motor byte, floored at 1 for a nonzero command: the top
    /// byte of a level below 0x0100 is 0, and a weak rumble must still move. Android's
    /// `wireAmplitudeToByte` floors the same way.
    static func hidByte(_ wire: UInt16) -> UInt8 {
        let b = UInt8(wire >> 8)
        return wire != 0 && b == 0 ? 1 : b
    }
    /// A level 0...1 → wire amplitude.
    static func wire(_ level: Float) -> UInt16 { UInt16((min(max(level, 0), 1) * 65535).rounded()) }
    /// The level writes that play `steps`, which are in time order: one at 0, one as each step
    /// starts, and a stop where a step ends before the next has started. The last is a stop.
    static func writes(_ steps: [MotorStep]) -> [MotorWrite] {
        var out = steps.first?.at == 0 ? [] : [MotorWrite(at: 0, low: 0, high: 0)]
        for (i, step) in steps.enumerated() {
            out.append(MotorWrite(at: step.at, low: wire(step.low), high: wire(step.high)))
            let end = step.at + step.length
            if i + 1 == steps.count || steps[i + 1].at > end {
                out.append(MotorWrite(at: end, low: 0, high: 0))
            }
        }
        return out
    }
    /// Single-actuator pads render whichever motor is stronger.
    static func combined(low: UInt16, high: UInt16) -> UInt16 { max(low, high) }
    /// Are two baked levels the same (skip the rebuild)?
    static func sameLevel(_ a: Float, _ b: Float) -> Bool { abs(a - b) <= levelEpsilon }
    /// Time for a segment handoff to act (engine timeline).
    static func shouldRearm(endsAt: TimeInterval, now: TimeInterval) -> Bool {
        endsAt - now <= rearmHeadroom
    }
    /// When the successor segment starts: exactly as the current one expires — unless that
    /// already passed (the gap already happened; start now).
    static func handoffStart(endsAt: TimeInterval, now: TimeInterval) -> TimeInterval {
        max(endsAt, now)
    }
    /// How long the next haptic engine waits after `failures` in a row: 0.5 s, doubled each time up to
    /// 4 s. A broken connection to the system's haptics fails every engine until that restarts.
    static func retrySeconds(afterFailures failures: Int) -> TimeInterval {
        min(0.5 * Double(1 << min(failures - 1, 4)), 4)
    }
}

/// Two motors' levels, 0...1, for a stretch of a menu cue. Times are in seconds.
struct MotorStep: Equatable {
    let at: TimeInterval
    let length: TimeInterval
    let low: Float
    let high: Float
}

/// The motors' wire amplitudes from `at` seconds into a menu cue.
struct MotorWrite: Equatable {
    let at: TimeInterval
    let low: UInt16
    let high: UInt16
}

/// A pad whose motors take this app's own reports instead of CoreHaptics: a DualSense on macOS
/// (`DualSenseHID`), a GameSir G8+ MFi or a Razer Kishi on iOS (`AccessoryRumble`).
protocol ReportRumblePad: AnyObject {
    /// How often an unchanged nonzero level is written again.
    var keepaliveSeconds: TimeInterval { get }
    /// The backend's name in the debug test panel.
    var backendNote: String { get }
    /// Drive the motors, each 0...255; (0, 0) stops. Returns whether the write reached the pad.
    func rumble(low: UInt8, high: UInt8) -> Bool
    /// Hand the motors to the pad's own audio device, for a pad that has one.
    func armCoils()
    /// Point that device's sound at the pad's own speaker.
    func enableSpeaker()
    /// Stop the motors and release the pad.
    func close()
}

extension ReportRumblePad {
    func armCoils() {}
    func enableSpeaker() {}
}

/// Rumble → the active physical controller (CoreHaptics; a `ReportRumblePad` takes its own
/// reports instead, and a Switch Pro on macOS plays the host's Switch rumble reports once they
/// arrive, see `SwitchProHID`). Rumble is idempotent state on a lossy channel, and the
/// actuator's divergence from that state is bounded:
///  1. **No infinite events.** A motor plays finite `segmentSeconds` segments; while the level
///     holds, the successor is scheduled on the engine timeline to start exactly when the
///     current segment expires. A leaked player therefore self-silences in ≤ `segmentSeconds`.
///  2. **Idempotent targets.** An update equal to the current target (the host's `RumbleLeases`
///     renews an active level inside its TTL) is a liveness stamp, never a player rebuild.
///  3. **Zero is immediate, ramps are throttled.** (0,0) stops players the moment it lands;
///     nonzero→nonzero changes rebuild at most every `minRebakeSeconds` per motor.
///  4. **Escalating stop.** A throwing `player.stop` stops the whole engine, which is rebuilt
///     lazily behind the exponential backoff.
///  5. **No deadlines here.** punktfunk-core's policy engine (`rumble.rs`) owns lease expiry,
///     staleness and session close, and ends each level with an explicit zero command.
///
/// Engines are created lazily on the first nonzero amplitude and torn down on retarget;
/// failures downgrade to silence, but staying silent when told to stop is not best-effort.
///
/// `@unchecked Sendable`: every property is read and written only inside `queue` closures.
final class RumbleRenderer: @unchecked Sendable {
    /// Which physical actuator this renderer drives: the forwarded controller's haptics engine
    /// (the default), or THIS device's own Taptic Engine (`CHHapticEngine()`) — the opt-in
    /// "rumble on this device" mirror for phone-clip pads that ship without rumble motors.
    /// Device mode ignores `retarget`'s controller and always renders one combined motor
    /// (a phone body has a single actuator).
    enum Actuator {
        case controller
        case device
    }

    private let queue = DispatchQueue(label: "io.unom.punktfunk.haptics", qos: .userInteractive)
    private let actuator: Actuator

    /// One finite haptic play on a motor: the player plus when (engine timeline) it expires.
    /// A PLAIN pattern player on purpose: the controller haptics server (gamecontrollerd)
    /// advertises `adv players: 0`, and as of iOS 27 beta 2 an advanced-player sequence load
    /// doesn't degrade gracefully there — the daemon faults decoding the XPC message and drops
    /// it (CoreHaptics -4811/4097, rumble dead). We only need `start(atTime:)`/`stop(atTime:)`,
    /// which the plain protocol has.
    private struct Segment {
        let player: CHHapticPatternPlayer
        let endsAt: TimeInterval
    }

    /// One actuator's started engine and the segment(s) realizing `level` on it. `retiring` is
    /// the predecessor across a segment handoff — left to expire naturally (its successor
    /// starts the instant it ends), but the reference is held so a level change or stop can
    /// still force-stop it.
    private struct Motor {
        let engine: CHHapticEngine
        let sharpness: Float
        var level: Float = 0
        var current: Segment?
        var retiring: Segment?
        var lastRebake = DispatchTime(uptimeNanoseconds: 0)
    }

    private var controller: GCController?
    private var low: Motor?
    private var high: Motor?
    /// The two Xbox impulse-trigger motors, when the pad offers
    /// `GCHapticsLocality.leftTrigger`/`.rightTrigger`. **Nil is the normal case** — every pad but
    /// an Xbox One/Series/Elite has no such actuator, and an Xbox pad can expose no haptics
    /// engine at all (see `broken`) — so their absence is never logged and never counts as a
    /// setup failure. Independent of the handle split: a pad may offer trigger
    /// localities with or without split handles, and losing one does not implicate the other.
    private var leftTrigger: Motor?
    private var rightTrigger: Motor?
    /// Wire-truth target (raw wire units) — the engine command's four levels, applied verbatim;
    /// the core policy engine owns when it ends (explicit zero commands), so no deadline lives
    /// here. The trigger levels are only ever non-zero against a Windows HID Xbox host pad; every
    /// other backend on every OS lacks the channel entirely (XInput's `XINPUT_VIBRATION` and
    /// evdev's `FF_RUMBLE` each carry exactly two magnitudes).
    private var target: (low: UInt16, high: UInt16, leftTrigger: UInt16, rightTrigger: UInt16) =
        (0, 0, 0, 0)
    /// Counts the menu cues (`play`): the writes of any but the newest are dropped.
    private var cue = 0
    /// When `target` last changed.
    private var targetChangedAt: ContinuousClock.Instant?
    /// Runs while anything is (or should be) audible: segment re-arm, throttled-level catch-up,
    /// engine rebuild after a reset, HID keepalive. Nil while silent,
    /// so an idle controller costs no timer wakeups and no radio traffic.
    private var ticker: DispatchSourceTimer?

    // `broken` latches OFF only for a controller that genuinely has no haptics engine (an Xbox pad
    // on an OS that doesn't expose rumble through GameController, a Siri Remote) — nothing to retry
    // until the controller changes. A transient engine failure does NOT latch it; it tears down for
    // a lazy rebuild instead, so a single hiccup can't kill rumble for the whole session.
    private var broken = false
    /// Last logged active/silent state — for a one-line transition log, not per-event spam.
    private var wasActive = false
    // Backoff after an engine failure. A broken `gamecontrollerd.haptics` XPC connection (CoreHaptics
    // -4811 "server connection broke") fails EVERY rebuild until the service relaunches — and that
    // break fires neither stoppedHandler nor resetHandler, so without a cooldown the next rumble
    // update immediately rebuilds into the same dead connection, flooding the log and never
    // recovering. Delay the next setup() — growing 0.5→1→2→4 s on repeated failure — and clear it
    // the moment a player is actually running (or the controller changes).
    private var retryAfter = DispatchTime(uptimeNanoseconds: 0)
    private var consecutiveFailures = 0
    /// Downgrade after split-handle engines fail: retry with ONE combined `.default` engine —
    /// the configuration virtually every iOS game (and this app's own menu haptics) uses — before
    /// treating the service as unreachable. A haptics daemon that mishandles per-handle
    /// localities for a particular pad can still serve the combined engine. One-way per
    /// controller; retarget resets it.
    private var preferCombined = false
    /// Health reporting for the debug test panel: a human-readable problem while rumble cannot
    /// work (nil = healthy). Without this, a wedged system haptics service (gamecontrollerd
    /// refusing every XPC connection — CoreHaptics -4811/4097, which no in-app retry can fix)
    /// reads as "the app's rumble is broken" when actually no app on the device can rumble.
    private var healthSink: ((String?) -> Void)?
    private var lastHealth: String?

    /// Set when the active pad takes its own reports (see `ReportRumblePad`); CoreHaptics does
    /// not reach its motors. nil for every other controller, which keeps the CoreHaptics path.
    private var reportPad: ReportRumblePad?
    private var lastReport: (levels: (UInt8, UInt8), at: DispatchTime) =
        ((0, 0), DispatchTime(uptimeNanoseconds: 0))
    #if os(macOS)
    /// Set from the host's first Switch rumble report for a Switch Pro. While set, those reports
    /// own the motors: `target` still records each level command, and `render` plays none.
    private var switchHID: SwitchProHID?
    private var switchPacer: SwitchRumble.Pacer?
    /// Runs every `SwitchRumble.tickMs` while the pacer is busy; the 50 ms ticker is too slow.
    private var switchTicker: DispatchSourceTimer?
    /// This controller plays levels only: it is not a Switch Pro, or its device did not open or
    /// refused a write. `retarget` clears it.
    private var levelsOnly = false
    /// This pad's audio device plays the game's sound (`PadAudio`). Outlives a swap of the
    /// controller, as `target` does.
    private var padAudio = false
    /// The game's haptics play on the coils: `target` is recorded and not written.
    private var hapticsLive = false
    #endif

    /// `reportPad` stands in for a pad that takes its own reports, for tests.
    init(actuator: Actuator = .controller, reportPad: ReportRumblePad? = nil) {
        self.actuator = actuator
        self.reportPad = reportPad
    }

    /// `onBackend`, if given, is invoked (on the internal queue) with a human-readable name of the
    /// rumble backend now in use; `onHealth` with a problem description whenever rumble transitions
    /// between working and structurally failing (nil = healthy) — both for the debug test panel.
    func retarget(
        _ c: GCController?, onBackend: ((String) -> Void)? = nil,
        onHealth: ((String?) -> Void)? = nil
    ) {
        queue.async {
            self.teardown()
            self.closeReportPad()
            self.closeSwitch()
            // A RELEASE clears the level; a swap keeps it (see `render` below). `updateTicker`
            // keys off `target`, so a non-zero one left behind here spins a 50 ms timer against
            // no controller for the rest of the process, and deallocates an active source.
            if c == nil { self.target = (0, 0, 0, 0) }
            self.controller = c
            self.broken = false
            self.preferCombined = false
            self.consecutiveFailures = 0
            self.retryAfter = DispatchTime(uptimeNanoseconds: 0)
            if let onHealth { self.healthSink = onHealth }
            self.lastHealth = nil
            self.healthSink?(nil)
            self.openReportPad(c)
            onBackend?(self.backendNote(for: c))
            // The target survives a SWAP: render replays the current level onto the new pad right
            // away, so a mid-rumble controller change keeps rumbling.
            self.render()
        }
    }

    /// Set the wire-truth target: one policy-engine command's four motor levels, applied verbatim.
    /// Called with every 0xCA state the host sends — level changes AND renewals — and the core
    /// engine owns when a level ends (it emits explicit zero commands), so nothing here decides.
    ///
    /// `leftTrigger`/`rightTrigger` are the Xbox impulse-trigger motors. They default to zero so
    /// handle-only callers (the debug test panel, the tuning tests) read unchanged, which is also
    /// the wire's own rule: on a level-triggered plane an absent level is off, never "keep what
    /// you had".
    func apply(
        low lowAmp: UInt16, high highAmp: UInt16, leftTrigger ltAmp: UInt16 = 0,
        rightTrigger rtAmp: UInt16 = 0
    ) {
        queue.async { self.take((lowAmp, highAmp, ltAmp, rtAmp)) }
    }

    /// Runs on `queue`: `next` is the target from here on.
    private func take(
        _ next: (low: UInt16, high: UInt16, leftTrigger: UInt16, rightTrigger: UInt16)
    ) {
        let active = next != (0, 0, 0, 0)
        if active != wasActive {
            wasActive = active
            log.debug(
                "rumble: \(active ? "active" : "stop", privacy: .public) low=\(next.low, privacy: .public) high=\(next.high, privacy: .public) lt=\(next.leftTrigger, privacy: .public) rt=\(next.rightTrigger, privacy: .public)")
        }
        guard next != target else { return }
        target = next
        targetChangedAt = .now
        render()
    }

    /// Play a menu cue in place of one still playing; no steps silence it.
    func play(_ steps: [MotorStep]) {
        queue.async {
            self.cue &+= 1
            self.write(RumbleTuning.writes(steps)[...], from: .now(), cue: self.cue)
        }
    }

    /// Runs on `queue`: take the first of `writes` before anything asked of the renderer since,
    /// and the rest each at its time after `start`, until another cue or `stop()`.
    private func write(_ writes: ArraySlice<MotorWrite>, from start: DispatchTime, cue: Int) {
        guard cue == self.cue, let first = writes.first else { return }
        take((first.low, first.high, 0, 0))
        let rest = writes.dropFirst()
        guard let next = rest.first else { return }
        queue.asyncAfter(deadline: start + next.at) { [weak self] in
            self?.write(rest, from: start, cue: cue)
        }
    }

    /// Silence the motors and drop the engines. Blocks until done — call off the main actor.
    func stop() {
        queue.sync {
            self.cue &+= 1
            self.ticker?.cancel()
            self.ticker = nil
            self.target = (0, 0, 0, 0)
            self.wasActive = false
            self.teardown()
            self.closeReportPad()
            self.closeSwitch()
        }
    }

    // MARK: - Reconciliation (all on `queue`)

    /// Drive the actuators toward `target`. Idempotent — safe to call from every wire update,
    /// tick, and retarget; when everything already matches it does nothing. A pad playing the
    /// host's Switch rumble reports gets nothing, and runs no ticker.
    private func render() {
        #if os(macOS)
        if switchPacer != nil { return }
        #endif
        defer { updateTicker() }
        if renderReports() { return }
        guard !broken else { return }
        let audible = target != (0, 0, 0, 0)
        if audible, low == nil, high == nil, DispatchTime.now() >= retryAfter {
            setup()
        }
        // Reconcile BOTH motors (no short-circuit skipping the second on a first-motor error),
        // and tear down OUTSIDE the `inout` accesses so teardown() never mutates a motor a
        // reconcile call still holds an exclusive reference to.
        let ok: Bool
        if high != nil {
            // Per-handle: low = left/heavy motor, high = right/light — the XInput convention
            // the wire carries.
            let okLow = reconcile(&low, to: RumbleTuning.amplitude(target.low))
            let okHigh = reconcile(&high, to: RumbleTuning.amplitude(target.high))
            ok = okLow && okHigh
        } else {
            let mixed = RumbleTuning.combined(low: target.low, high: target.high)
            ok = reconcile(&low, to: RumbleTuning.amplitude(mixed))
        }
        // Impulse triggers render only on their own actuators (a nil slot drops the level), and
        // stay out of `ok`: a trigger engine error must not tear down the handles or flip
        // `preferCombined`. A failed slot keeps its Motor for the next tick; a dead engine's
        // stopped/reset handler tears all four down.
        _ = reconcile(&leftTrigger, to: RumbleTuning.amplitude(target.leftTrigger))
        _ = reconcile(&rightTrigger, to: RumbleTuning.amplitude(target.rightTrigger))
        if !ok {
            let wasSplit = high != nil
            teardown()
            scheduleRetryBackoff()
            if wasSplit, !preferCombined {
                preferCombined = true
                log.info("rumble: split-handle engines failing — will retry with one combined engine")
            }
        } else if low?.current != nil || high?.current != nil {
            // A player is actually running — the path has recovered; clear the backoff.
            consecutiveFailures = 0
            retryAfter = DispatchTime(uptimeNanoseconds: 0)
            reportHealth(nil)
        }
    }

    /// Publish a health transition to the test panel (deduped — transitions only).
    private func reportHealth(_ problem: String?) {
        guard problem != lastHealth else { return }
        lastHealth = problem
        healthSink?(problem)
    }

    /// Drive one motor toward `desired`, per the invariants above. Returns false when the
    /// engine errored — the caller then tears everything down (outside this `inout` access) for
    /// a lazy, backoff-gated rebuild.
    private func reconcile(_ slot: inout Motor?, to desired: Float) -> Bool {
        guard var m = slot else { return true }
        defer { slot = m }
        // Release a handed-off predecessor 0.25 s after its scheduled end: a handle dropped while
        // it might still play could never be force-stopped.
        if let r = m.retiring, m.engine.currentTime >= r.endsAt + 0.25 {
            m.retiring = nil
        }
        if desired <= RumbleTuning.levelEpsilon {
            guard m.level > 0 || m.current != nil || m.retiring != nil else { return true }
            m.level = 0
            return stopSegments(&m)
        }
        if RumbleTuning.sameLevel(desired, m.level), m.current != nil {
            return rearmIfNeeded(&m)
        }
        // Nonzero level change. Throttled: the ticker re-runs render() and lands the newest
        // value once the window opens (zero above is never throttled).
        if m.current != nil, seconds(since: m.lastRebake) < RumbleTuning.minRebakeSeconds {
            return true
        }
        guard stopSegments(&m) else { return false }
        do {
            m.current = try makeSegment(
                m.engine, sharpness: m.sharpness, amplitude: desired, at: CHHapticTimeImmediate)
            m.level = desired
            m.lastRebake = .now()
            return true
        } catch {
            // A transient failure (the engine stopped/reset between its handler firing and now).
            // Signal a rebuild — do NOT latch rumble off for the session.
            log.warning("rumble: haptic start failed — rebuilding: \(error, privacy: .public)")
            return false
        }
    }

    /// Keep a steady level seamless across the finite-segment boundary: when the current
    /// segment nears its end, start the successor ON the engine timeline exactly as it expires
    /// — no stop call, no race, no gap. The old segment is kept as `retiring` until it dies
    /// naturally, so a level change can still force-stop it.
    private func rearmIfNeeded(_ m: inout Motor) -> Bool {
        guard let cur = m.current else { return true }
        let now = m.engine.currentTime
        guard RumbleTuning.shouldRearm(endsAt: cur.endsAt, now: now) else { return true }
        // A predecessor still held this deep into the segment already expired; drop it.
        m.retiring = nil
        do {
            let next = try makeSegment(
                m.engine, sharpness: m.sharpness, amplitude: m.level,
                at: RumbleTuning.handoffStart(endsAt: cur.endsAt, now: now))
            m.retiring = m.current
            m.current = next
            return true
        } catch {
            log.warning("rumble: segment re-arm failed — rebuilding: \(error, privacy: .public)")
            return false
        }
    }

    /// Stop every segment on the motor NOW. False = a stop threw, so the engine's real state is
    /// unknown (a player may still run with its handle gone) — the caller must escalate to a
    /// full engine teardown, whose `engine.stop()` silences every player the engine hosts.
    private func stopSegments(_ m: inout Motor) -> Bool {
        var ok = true
        for seg in [m.current, m.retiring].compactMap({ $0 }) {
            do {
                try seg.player.stop(atTime: CHHapticTimeImmediate)
            } catch {
                log.warning(
                    "rumble: player stop failed — escalating to engine stop: \(error, privacy: .public)")
                ok = false
            }
        }
        m.current = nil
        m.retiring = nil
        return ok
    }

    /// Build + start one finite continuous event at `amplitude`. `at` is `CHHapticTimeImmediate`
    /// or an absolute engine-timeline instant (a scheduled handoff). The intensity is BAKED into
    /// the event: a fixed event scaled by a dynamic `.hapticIntensityControl` parameter drives
    /// the iPhone Taptic Engine but is silent on a controller's haptic engine.
    private func makeSegment(
        _ engine: CHHapticEngine, sharpness: Float, amplitude: Float, at start: TimeInterval
    ) throws -> Segment {
        let event = CHHapticEvent(
            eventType: .hapticContinuous,
            parameters: [
                CHHapticEventParameter(parameterID: .hapticIntensity, value: amplitude),
                CHHapticEventParameter(parameterID: .hapticSharpness, value: sharpness),
            ],
            relativeTime: 0,
            duration: RumbleTuning.segmentSeconds)
        let player = try engine.makePlayer(
            with: CHHapticPattern(events: [event], parameters: []))
        try player.start(atTime: start)
        let begins = start == CHHapticTimeImmediate ? engine.currentTime : start
        return Segment(player: player, endsAt: begins + RumbleTuning.segmentSeconds)
    }

    /// The ticker runs only while something needs tending — any nonzero target (throttle
    /// catch-up, report keepalive, post-reset engine rebuild) or segments still alive.
    /// A pad with nothing to drive has nothing to tend, whatever the target.
    private func updateTicker() {
        let inert = broken && reportPad == nil
        let audible = target != (0, 0, 0, 0)
            || low?.current != nil || low?.retiring != nil
            || high?.current != nil || high?.retiring != nil
            || leftTrigger?.current != nil || leftTrigger?.retiring != nil
            || rightTrigger?.current != nil || rightTrigger?.retiring != nil
        let needed = audible && !inert
        if needed, ticker == nil {
            let t = DispatchSource.makeTimerSource(queue: queue)
            t.schedule(
                deadline: .now() + RumbleTuning.tickSeconds, repeating: RumbleTuning.tickSeconds)
            t.setEventHandler { [weak self] in self?.render() }
            t.resume()
            ticker = t
        } else if !needed, let t = ticker {
            t.cancel()
            ticker = nil
        }
    }

    // MARK: - Engine lifecycle

    /// Engines per handle when the pad distinguishes them (low = left/heavy motor,
    /// high = right/light — the Xbox/XInput convention the wire carries); one combined
    /// engine otherwise, driven by whichever amplitude is stronger.
    private func setup() {
        if actuator == .device {
            setupDevice()
            return
        }
        guard let haptics = controller?.haptics else {
            // No haptics engine at all — an Xbox controller on an OS/firmware that doesn't expose
            // rumble through GameController (works on Android via the standard Vibrator path, but
            // Apple's support is controller/OS-dependent), or a Siri Remote. Nothing to retry until
            // the controller changes; latch off (retarget clears it) and say so once.
            log.info("rumble: active controller exposes no haptics engine — rumble unavailable")
            broken = true
            reportHealth(String(localized: L10n.applePadtestHealthNoEngine))
            return
        }
        let localities = haptics.supportedLocalities
        let split =
            !preferCombined && localities.contains(.leftHandle)
            && localities.contains(.rightHandle)
        if split {
            low = makeMotor(haptics, .leftHandle, sharpness: RumbleTuning.sharpnessLow)
            high = makeMotor(haptics, .rightHandle, sharpness: RumbleTuning.sharpnessHigh)
            // Half a split renders wrong (no `high` plays the mix on the left handle, no `low`
            // drops the heavy motor) yet reads healthy: tear the survivor down and fall to the
            // combined engine below.
            if low == nil || high == nil {
                log.warning("rumble: only one split-handle engine came up — falling back to combined")
                teardown() // disarms handlers, stops the survivor's players + engine, nils both
            }
        } else {
            low = makeMotor(haptics, .default, sharpness: RumbleTuning.sharpnessCombined)
        }
        if low == nil, high == nil {
            // Haptics present but no engine could be built right now (server busy / XPC broken). Do
            // NOT latch broken — back off and a later render past the cooldown retries.
            log.warning("rumble: haptics present but engine setup failed — backing off, will retry")
            scheduleRetryBackoff()
            if split {
                preferCombined = true
                log.info("rumble: split-handle engines failing — will retry with one combined engine")
            }
            // Return before the trigger engines: the retry path re-enters setup() on the same
            // `low == nil, high == nil` condition, so building them here would leak a fresh pair
            // on every attempt (teardown() only runs on the failure paths above, and this is not
            // one of them).
            return
        }
        // Impulse-trigger motors, best-effort and outside the failure test above: nil is the
        // normal state of every pad but an Xbox One/Series/Elite, so it never backs off the
        // handles or logs. A locality the pad lacks leaves the slot nil and `reconcile` no-ops.
        if localities.contains(.leftTrigger) {
            leftTrigger = makeMotor(haptics, .leftTrigger, sharpness: RumbleTuning.sharpnessHigh)
        }
        if localities.contains(.rightTrigger) {
            rightTrigger = makeMotor(haptics, .rightTrigger, sharpness: RumbleTuning.sharpnessHigh)
        }
    }

    /// Push the next engine-build attempt out after a failure (capped exponential backoff), so a
    /// broken `gamecontrollerd.haptics` connection gets time to relaunch instead of being re-hit on
    /// every rumble update.
    private func scheduleRetryBackoff() {
        consecutiveFailures += 1
        retryAfter = .now() + RumbleTuning.retrySeconds(afterFailures: consecutiveFailures)
        if consecutiveFailures >= 2 {
            // One failure is a hiccup; repeated ones are the wedged-service signature (every
            // XPC connection to gamecontrollerd.haptics breaks — no app on the device can
            // rumble until it relaunches). Say so instead of failing silently.
            reportHealth(String(localized: L10n.applePadtestHealthService))
        }
    }

    /// Device-actuator mode: one combined motor on this device's own Taptic Engine. Only an
    /// iPhone has one — everything else (iPad, Mac, TV) reports no haptic hardware and latches
    /// off (nothing to retry; the settings toggle is hidden there anyway, this is the backstop).
    private func setupDevice() {
        #if os(iOS) || os(visionOS)
        guard CHHapticEngine.capabilitiesForHardware().supportsHaptics else {
            log.info("rumble: this device has no haptic actuator — device rumble unavailable")
            broken = true
            reportHealth(String(localized: L10n.applePadtestHealthNoActuator))
            return
        }
        do {
            low = startMotor(try CHHapticEngine(), sharpness: RumbleTuning.sharpnessCombined)
        } catch {
            log.warning("rumble: device haptic engine creation failed: \(error, privacy: .public)")
        }
        if low == nil {
            // Same shape as the controller path: haptics exist but the engine couldn't be built
            // right now — back off and retry, don't latch off.
            scheduleRetryBackoff()
        }
        #else
        broken = true
        #endif
    }

    private func makeMotor(
        _ haptics: GCDeviceHaptics, _ locality: GCHapticsLocality, sharpness: Float
    ) -> Motor? {
        guard let engine = haptics.createEngine(withLocality: locality) else { return nil }
        return startMotor(engine, sharpness: sharpness)
    }

    /// Configure + start an engine (controller-locality or the device's own) into a [`Motor`].
    private func startMotor(_ engine: CHHapticEngine, sharpness: Float) -> Motor? {
        // A controller's motors carry no audio, so keep this engine OUT of the app's audio session
        // (the default is to join it). Streaming keeps an AVAudioSession active the whole time;
        // letting a haptics-only engine join it is a needless coupling that can get its
        // gamecontrollerd XPC connection interrupted (the repeated -4811 server-connection breaks).
        engine.playsHapticsOnly = true
        // The haptic server can stop or reset the engine out from under us (backgrounding, an
        // audio-session interruption, a server crash); left unhandled, every later rumble throws.
        // Tear down on the serial queue; the ticker (or the next wire update) lazily rebuilds
        // the engine and re-renders the still-current target.
        engine.stoppedHandler = { [weak self] reason in
            log.info("rumble: haptic engine stopped (reason \(reason.rawValue, privacy: .public)) — will rebuild")
            self?.queue.async { self?.teardown() }
        }
        engine.resetHandler = { [weak self] in
            log.info("rumble: haptic engine reset — will rebuild")
            self?.queue.async { self?.teardown() }
        }
        do {
            // Start the engine now; the players that actually move the motor are the finite
            // segments `reconcile` bakes per level.
            try engine.start()
            return Motor(engine: engine, sharpness: sharpness)
        } catch {
            log.warning("haptic engine setup failed: \(error, privacy: .public)")
            return nil
        }
    }

    private func teardown() {
        for m in [low, high, leftTrigger, rightTrigger].compactMap({ $0 }) {
            // Disarm the handlers before stopping so stop() can't re-enter teardown via them.
            // (Both properties are non-optional closures on this SDK, so assign no-ops, not nil.)
            m.engine.stoppedHandler = { _ in }
            m.engine.resetHandler = {}
            for seg in [m.current, m.retiring].compactMap({ $0 }) {
                try? seg.player.stop(atTime: CHHapticTimeImmediate)
            }
            // The authoritative silencer: a stopped engine plays nothing, including any player
            // whose individual stop was dropped.
            m.engine.stop()
        }
        low = nil
        high = nil
        leftTrigger = nil
        rightTrigger = nil
    }

    private func seconds(since t: DispatchTime) -> TimeInterval {
        TimeInterval(DispatchTime.now().uptimeNanoseconds - t.uptimeNanoseconds) / 1_000_000_000
    }

    // MARK: - Pads that take their own reports
    //
    // CHHapticEngine does not reach a DualSense's motors on macOS or an accessory pad's on iOS,
    // so those take reports from a `ReportRumblePad`; every other pad keeps the CoreHaptics path.
    // Runs on the serial `queue`, like the rest of the renderer state.

    /// Set a DualSense's mic-mute LED over raw HID (macOS); a no-op for any other pad.
    func setMicLED(_ mode: UInt8) {
        #if os(macOS)
        queue.async { (self.reportPad as? DualSenseHID)?.micLED(mode: mode) }
        #endif
    }

    #if os(macOS)
    /// The IOKit location of the DualSense this renderer drives, if that is on USB. Waits for a
    /// `retarget` still in the queue.
    func usbDualSenseLocation() -> UInt32? {
        queue.sync {
            guard let hid = reportPad as? DualSenseHID, hid.onUSB else { return nil }
            return hid.locationID
        }
    }

    /// The pad's audio device plays from here on, or no longer does.
    func setPadAudio(_ on: Bool) {
        queue.async {
            self.padAudio = on
            if on { self.preparePadAudio() } else { self.takeCoils(live: false) }
        }
    }

    /// Haptics own the coils while they arrive. The level the host still asks for is written once
    /// they end.
    func setHapticsLive(_ live: Bool) {
        queue.async { self.takeCoils(live: live) }
    }

    /// Point the pad's sound at its own speaker.
    func enableSpeaker() {
        queue.async { self.reportPad?.enableSpeaker() }
    }

    private func takeCoils(live: Bool) {
        guard live != hapticsLive else { return }
        hapticsLive = live
        if live {
            reportPad?.armCoils()
            lastReport = ((0, 0), DispatchTime(uptimeNanoseconds: 0))
        }
        render()
    }

    /// Replay a game's sound routing, on a pad whose audio device plays.
    func playAudioControl(flags: UInt8, raw: [UInt8]) {
        queue.async {
            guard self.padAudio else { return }
            (self.reportPad as? DualSenseHID)?.audioControl(flags: flags, raw: raw)
        }
    }

    private func preparePadAudio() {
        guard padAudio, let hid = reportPad as? DualSenseHID else { return }
        hid.armCoils()
        hid.enableSpeaker()
    }
    #endif

    /// The motors of `c` take reports, and this build can send them.
    static func takesReports(_ c: GCController) -> Bool {
        #if os(macOS)
        return c.extendedGamepad is GCDualSenseGamepad
        #elseif os(iOS)
        return AccessoryRumble.pad(for: c) != nil
        #else
        return false
        #endif
    }

    private func openReportPad(_ c: GCController?) {
        guard actuator == .controller else { return }
        #if os(macOS)
        guard let c, c.extendedGamepad is GCDualSenseGamepad else { return }
        let hid = DualSenseHID()
        // Ask for the device this renderer's controller actually is, so two attached DualSenses
        // do not both get driven through whichever one an unordered Set happened to yield first.
        let id = Self.hidLocationID(for: c, among: DualSenseHID.attachedLocationIDs()) {
            $0.extendedGamepad is GCDualSenseGamepad
        }
        guard hid.open(preferringLocationID: id) else { return }
        reportPad = hid
        preparePadAudio()
        #elseif os(iOS)
        reportPad = AccessoryRumble.open(for: c)
        #endif
    }

    #if os(macOS)
    /// Correlate a `GCController` with an IOKit location id: `ids` are the attached devices of
    /// the kind that `peer` picks out of GameController's controllers.
    ///
    /// GameController exposes no location id, so there is no direct mapping. What it does expose is
    /// a stable per-controller ordering, and IOKit's location ids are stable per port: pairing the
    /// two by rank makes each renderer pick a *distinct* device. With one pad attached, that
    /// pad's id is the answer.
    static func hidLocationID(
        for c: GCController, among ids: [UInt32], peer: (GCController) -> Bool
    ) -> UInt32? {
        guard ids.count > 1 else { return ids.first }
        let peers = GCController.controllers().filter(peer)
        guard let rank = peers.firstIndex(where: { $0 === c }), rank < ids.count else {
            return ids.first
        }
        return ids[rank]
    }
    #endif

    /// Write the target to the `reportPad` if there is one; false → none, so the caller renders
    /// via CoreHaptics. Deduped on the pad's 0...255 resolution, with a keepalive re-write every
    /// `keepaliveSeconds` while nonzero (the ticker calls back in here). Nothing is written while
    /// haptics own the coils: any rumble report, a stop included, mutes them.
    ///
    /// **The impulse-trigger levels are dropped here.** Neither pad has trigger motors. A
    /// DualSense's *adaptive* triggers are unrelated hardware, driven by the separate 0xCD
    /// `HidOutput.Trigger` plane: routing trigger rumble into its handle bytes or its trigger
    /// parameter block would fabricate feedback the game never asked for.
    private func renderReports() -> Bool {
        guard let pad = reportPad else { return false }
        #if os(macOS)
        if hapticsLive { return true }
        #endif
        let levels = (RumbleTuning.hidByte(target.low), RumbleTuning.hidByte(target.high))
        let keepalive = levels != (0, 0)
            && seconds(since: lastReport.at) > pad.keepaliveSeconds
        if levels != lastReport.levels || keepalive {
            if pad.rumble(low: levels.0, high: levels.1) {
                lastReport = (levels, .now())
            } else {
                // Do not stamp the clock: a stop that never landed has no keepalive behind it,
                // and the motors would keep running. Drop the pad back to CoreHaptics (a
                // reconnect rebuilds it) and report the health so the state is visible.
                log.error("rumble: report write failed — dropping the pad, falling back")
                closeReportPad()
                reportHealth(String(localized: L10n.applePadtestHealthHidLost))
                return false
            }
        }
        return true
    }

    private func closeReportPad() {
        reportPad?.close() // writes (0,0) before releasing
        reportPad = nil
        lastReport = ((0, 0), DispatchTime(uptimeNanoseconds: 0))
    }

    // MARK: - Switch Pro rumble reports (macOS)
    //
    // A game's rumble reports to the host's virtual Switch Pro, written to a physical Switch Pro
    // over raw HID (see `SwitchProHID`). Runs on the serial `queue`, like the rest of the renderer.

    #if os(macOS)
    /// Play one of the host's Switch rumble reports. Only a Switch Pro whose device opens takes
    /// them; from the first one they own its motors, and the level players stop.
    func playSwitchReport(_ report: [UInt8]) {
        queue.async { self.takeSwitchReport(report) }
    }

    private func takeSwitchReport(_ report: [UInt8]) {
        let now = ContinuousClock.now
        if switchPacer == nil {
            guard !levelsOnly else { return }
            guard let c = controller, Self.isSwitchPro(c) else {
                levelsOnly = true
                return
            }
            let hid = SwitchProHID()
            let id = Self.hidLocationID(
                for: c, among: SwitchProHID.attachedLocationIDs(), peer: Self.isSwitchPro)
            guard hid.open(preferringLocationID: id) else {
                levelsOnly = true
                return
            }
            teardown()
            ticker?.cancel()
            ticker = nil
            switchHID = hid
            // Only level players that may still be writing make the first report wait.
            let recent = targetChangedAt.map { now - $0 < SwitchRumble.settle } ?? false
            let levels = target != (0, 0, 0, 0) || recent
            switchPacer = SwitchRumble.Pacer(notBefore: levels ? now + SwitchRumble.settle : nil)
        }
        switchPacer?.take(report, now: now)
        tickSwitch()
    }

    /// Write the report that is due, and keep the fast ticker running while the pacer is busy.
    /// A refused write hands the motors back to the level path for this controller.
    private func tickSwitch() {
        guard let hid = switchHID else { return }
        if let report = switchPacer?.due(.now), !hid.write(report) {
            switchPacer = nil // no stop: the pad ends an unrefreshed rumble on its own
            closeSwitch()
            levelsOnly = true
            render()
            return
        }
        let busy = switchPacer?.busy ?? false
        if busy, switchTicker == nil {
            let tick = DispatchTimeInterval.milliseconds(SwitchRumble.tickMs)
            let t = DispatchSource.makeTimerSource(queue: queue)
            t.schedule(deadline: .now() + tick, repeating: tick)
            t.setEventHandler { [weak self] in self?.tickSwitch() }
            t.resume()
            switchTicker = t
        } else if !busy, let t = switchTicker {
            t.cancel()
            switchTicker = nil
        }
    }

    /// The controller is a Switch Pro Controller, as `GamepadManager` detects one.
    static func isSwitchPro(_ c: GCController) -> Bool {
        GamepadManager.padKind(c.extendedGamepad, productCategory: c.productCategory) == .switchPro
    }
    #endif

    /// Stop the host's Switch rumble reports now and give the pad back, for a session that no
    /// longer owns the pads. The next report takes the pad again.
    func releaseSwitch() {
        queue.async { self.closeSwitch() }
    }

    /// Release the Switch Pro. A report still playing gets a stop, written after the gap.
    private func closeSwitch() {
        #if os(macOS)
        if let hid = switchHID, let wait = switchPacer?.stopWait(.now) {
            let c = wait.components
            Thread.sleep(forTimeInterval: Double(c.seconds) + Double(c.attoseconds) / 1e18)
            _ = hid.write(SwitchRumble.neutral)
        }
        switchTicker?.cancel()
        switchTicker = nil
        switchHID?.close()
        switchHID = nil
        switchPacer = nil
        levelsOnly = false
        #endif
    }

    private func backendNote(for c: GCController?) -> String {
        if let pad = reportPad { return pad.backendNote }
        return c == nil ? "—" : "CoreHaptics"
    }
}
