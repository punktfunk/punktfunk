// The console's haptic cues, played with Core Haptics. A controller Core Haptics does not reach
// takes motor reports, and a DualSense on a Mac's USB also PCM for its voice coils and its speaker
// (`MenuCoils`). With "Rumble on this device" on, an iPhone plays a controller's cues as well.
// The console decides what a cue feels like and who acted; this file only plays it. No cue plays
// on a controller a stream holds: `GamepadFeedback` drives that one.

import Combine
import CoreHaptics
import Foundation
import GameController
import PunktfunkShared

/// One cue as the console raises it: the object under `feel`, which `feel_json` in
/// `pf-console-ui`'s `bridge.rs` writes. Its beats are in Core Haptics' own terms.
public struct MenuFeel {
    /// The cue plays on this device, which a finger touched, not on a controller.
    let onBody: Bool
    /// -1 plays in the left hand, 1 in the right, 0 in both.
    let pan: Double
    let events: [CHHapticEvent]
    /// The same cue for two motors.
    let steps: [MotorStep]
    /// Names the cue to `punktfunk_feel_coils`, which renders it for two voice coils.
    let key: String?

    /// Nil for a cue with no known place or no beat to play.
    public init?(_ feel: [String: Any]) {
        switch feel["hands"] as? String {
        case "pad": onBody = false
        case "body": onBody = true
        default: return nil
        }
        pan = feel["pan"] as? Double ?? 0
        events = (feel["beats"] as? [[String: Any]] ?? []).compactMap(Self.event)
        steps = (feel["motors"] as? [[String: Any]] ?? []).compactMap(Self.step)
        key = feel["key"] as? String
        if events.isEmpty { return nil }
    }

    /// A beat with no length is one click; any other is held for its length. Times are ms.
    private static func event(_ beat: [String: Any]) -> CHHapticEvent? {
        guard let at = beat["at"] as? Double, let length = beat["len"] as? Double,
            let intensity = beat["i"] as? Double, let sharpness = beat["s"] as? Double
        else { return nil }
        let parameters = [
            CHHapticEventParameter(parameterID: .hapticIntensity, value: Float(intensity)),
            CHHapticEventParameter(parameterID: .hapticSharpness, value: Float(sharpness)),
        ]
        guard length > 0 else {
            return CHHapticEvent(
                eventType: .hapticTransient, parameters: parameters, relativeTime: at / 1000)
        }
        return CHHapticEvent(
            eventType: .hapticContinuous, parameters: parameters, relativeTime: at / 1000,
            duration: length / 1000)
    }

    private static func step(_ motors: [String: Any]) -> MotorStep? {
        guard let at = motors["at"] as? Double, let length = motors["ms"] as? Double,
            let low = motors["low"] as? Double, let high = motors["high"] as? Double
        else { return nil }
        return MotorStep(at: at / 1000, length: length / 1000, low: Float(low), high: Float(high))
    }
}

/// Plays each cue on the controller that acted, on this device, or on both. An actuator that is
/// missing or fails plays nothing, and the next cue tries again.
@MainActor
public final class MenuHaptics {
    /// Where an engine plays: a part of the bound controller, or this device.
    private enum Place: Hashable {
        case pad(GCHapticsLocality)
        case body
    }

    /// The controllers with the same actuator in both handles. In any other pad one handle has a
    /// heavy motor and the other a light one, so one handle alone would change the cue.
    private nonisolated static let twinHandles: Set<PunktfunkConnection.GamepadType> = [
        .dualSense, .dualSenseEdge, .switchPro, .joyConPair,
    ]

    /// Seconds after the last cue until `motorsOn` is let go.
    private static let motorsIdle = 5.0

    private let manager: GamepadManager
    /// The started engines. Those of a controller are `boundController`'s.
    private var engines: [Place: CHHapticEngine] = [:]
    private weak var boundController: GCController?
    /// The last cue, which may still play on a controller and on this device.
    private var playing: [CHHapticPatternPlayer] = []
    /// Plays the motor steps, as a session's renderer plays rumble. Made for the first controller
    /// that needs it.
    private var motors: RumbleRenderer?
    #if os(macOS)
    /// The voice coils of `motorsOn`, which play its cues while their device is open.
    private var coils: MenuCoils?
    #endif
    /// The controller `motors` holds open.
    private weak var motorsOn: GCController?
    /// Lets go of `motorsOn` once `motorsIdle` has passed.
    private var motorsRest: Task<Void, Never>?
    /// The controller of the last cue, by the player rules' handle.
    private var lastPad: Int32?
    private var moved: AnyCancellable?

    public init(manager: GamepadManager) {
        self.manager = manager
        // `letGo` comes before a stream's renderer opens the controller, so the two never write
        // to it at once.
        moved = manager.sidesMoved.sink { [weak self] move in
            MainActor.assumeIsolated { if move == .letGo { self?.yieldPad() } }
        }
    }

    /// Plays `feel` in place of a cue still playing. `pad` is the controller that acted, by the
    /// player rules' handle.
    public func play(_ feel: MenuFeel, pad: Int32?) {
        for player in playing { try? player.stop(atTime: CHHapticTimeImmediate) }
        playing = []
        motors?.play([])
        #if os(macOS)
        coils?.hush()
        #endif
        if feel.onBody {
            bodyEngine().map { play(feel, on: $0) }
        } else if let pad, manager.sides.stream(holding: pad) == nil,
            let found = manager.controller(pad)
        {
            if RumbleRenderer.takesReports(found.controller) {
                drive(feel, on: found.controller)
            } else {
                padEngine(found, pan: feel.pan).map { play(feel, on: $0) }
            }
            // As a stream mirrors rumble (`GamepadFeedback`).
            if UserDefaults.standard.bool(forKey: DefaultsKey.rumbleOnDevice) {
                bodyEngine().map { play(feel, on: $0) }
            }
            lastPad = pad
        }
    }

    private func play(_ feel: MenuFeel, on engine: CHHapticEngine) {
        do {
            let player = try engine.makePlayer(
                with: CHHapticPattern(events: feel.events, parameters: []))
            try player.start(atTime: CHHapticTimeImmediate)
            playing.append(player)
        } catch {
            stop()
        }
    }

    /// Plays the cue on the coils or the motors of `controller`, which stays open until
    /// `motorsIdle` passes with no cue.
    private func drive(_ feel: MenuFeel, on controller: GCController) {
        let motors = self.motors ?? RumbleRenderer()
        self.motors = motors
        if motorsOn !== controller { hold(controller) }
        if !playOnCoils(feel, beside: motors) { motors.play(feel.steps) }
        motorsRest?.cancel()
        motorsRest = Task { [weak self] in
            try? await Task.sleep(for: .seconds(Self.motorsIdle))
            guard !Task.isCancelled else { return }
            self?.hold(nil)
        }
    }

    /// Points the motors at `controller`, or at none, and closes the coils of the one before.
    private func hold(_ controller: GCController?) {
        motorsOn = controller
        #if os(macOS)
        coils?.rest()
        #endif
        motors?.retarget(controller)
    }

    /// False leaves the cue to `motors`.
    private func playOnCoils(_ feel: MenuFeel, beside motors: RumbleRenderer) -> Bool {
        #if os(macOS)
        guard let key = feel.key else { return false }
        let coils = self.coils ?? MenuCoils(motors: motors)
        self.coils = coils
        return coils.play(MenuCoils.samples(key))
        #else
        return false
        #endif
    }

    /// A stream took the last cue's controller: let go of it.
    private func yieldPad() {
        if let lastPad, manager.sides.stream(holding: lastPad) != nil { stop() }
    }

    /// Silences the last cue and lets go of every engine and controller; the next cue starts its
    /// own. Blocks until the coils' device is closed and the last motor report is out, so that a
    /// stream opens and writes after it.
    public func stop() {
        for engine in engines.values { engine.stop(completionHandler: nil) }
        engines = [:]
        boundController = nil
        playing = []
        motorsRest?.cancel()
        motorsOn = nil
        #if os(macOS)
        coils?.close()
        #endif
        motors?.stop()
        lastPad = nil
    }

    /// The part of a controller that plays a cue panned to `pan`, given the parts it `offers`.
    nonisolated static func locality(
        pan: Double, kind: PunktfunkConnection.GamepadType, offers: Set<GCHapticsLocality>
    ) -> GCHapticsLocality {
        let handle: GCHapticsLocality = pan < 0 ? .leftHandle : .rightHandle
        return pan != 0 && twinHandles.contains(kind) && offers.contains(handle) ? handle : .default
    }

    /// Nil for a controller with no haptics. A handle whose engine does not start leaves the cue
    /// to the whole controller.
    private func padEngine(
        _ found: GamepadManager.DiscoveredController, pan: Double
    ) -> CHHapticEngine? {
        guard let haptics = found.controller.haptics else { return nil }
        if boundController !== found.controller {
            stop()
            boundController = found.controller
        }
        let part = Self.locality(pan: pan, kind: found.kind, offers: haptics.supportedLocalities)
        return engine(.pad(part)) { haptics.createEngine(withLocality: part) }
            ?? engine(.pad(.default)) { haptics.createEngine(withLocality: .default) }
    }

    /// This device's Taptic Engine. Only an iPhone has one.
    private func bodyEngine() -> CHHapticEngine? {
        guard CHHapticEngine.capabilitiesForHardware().supportsHaptics else { return nil }
        return engine(.body) { try? CHHapticEngine() }
    }

    /// The engine for `place`, made and started on first use. The system may stop or reset an
    /// engine at any time; it is dropped then, and the next cue makes a new one.
    private func engine(_ place: Place, make: () -> CHHapticEngine?) -> CHHapticEngine? {
        if let engine = engines[place] { return engine }
        guard let built = make() else { return nil }
        // A cue has no sound, so the engine stays out of the app's audio session.
        built.playsHapticsOnly = true
        // The system stops the phone's idle engine.
        built.isAutoShutdownEnabled = place == .body
        let id = ObjectIdentifier(built)
        built.stoppedHandler = { [weak self] _ in Task { @MainActor in self?.drop(id) } }
        built.resetHandler = { [weak self] in Task { @MainActor in self?.drop(id) } }
        guard (try? built.start()) != nil else { return nil }
        engines[place] = built
        return built
    }

    private func drop(_ id: ObjectIdentifier) {
        engines = engines.filter { ObjectIdentifier($0.value) != id }
    }
}
