// The console's haptic cues, played with Core Haptics. The console decides what a cue feels
// like and who acted; this file only plays it. No cue plays on a controller a stream holds:
// `GamepadFeedback` drives that one.

import CoreHaptics
import Foundation
import GameController

/// One cue as the console raises it: the object under `feel`, which `feel_json` in
/// `pf-console-ui`'s `bridge.rs` writes. Its beats are in Core Haptics' own terms.
public struct MenuFeel {
    /// The cue plays on this device, which a finger touched, not on a controller.
    let onBody: Bool
    /// -1 plays in the left hand, 1 in the right, 0 in both.
    let pan: Double
    let events: [CHHapticEvent]

    /// Nil for a cue with no known place or no beat to play.
    public init?(_ feel: [String: Any]) {
        switch feel["hands"] as? String {
        case "pad": onBody = false
        case "body": onBody = true
        default: return nil
        }
        pan = feel["pan"] as? Double ?? 0
        events = (feel["beats"] as? [[String: Any]] ?? []).compactMap(Self.event)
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
}

/// Plays each cue on the controller that acted or on this device. An actuator that is missing
/// or fails plays nothing, and the next cue tries again.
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

    private let manager: GamepadManager
    /// The started engines. Those of a controller are `boundController`'s.
    private var engines: [Place: CHHapticEngine] = [:]
    private weak var boundController: GCController?
    /// The last cue, which may still play.
    private var playing: CHHapticPatternPlayer?

    public init(manager: GamepadManager) {
        self.manager = manager
    }

    /// Plays `feel` in place of a cue still playing. `pad` is the controller that acted, by the
    /// player rules' handle.
    public func play(_ feel: MenuFeel, pad: Int32?) {
        guard let engine = feel.onBody ? bodyEngine() : padEngine(pad, pan: feel.pan) else { return }
        try? playing?.stop(atTime: CHHapticTimeImmediate)
        do {
            let player = try engine.makePlayer(
                with: CHHapticPattern(events: feel.events, parameters: []))
            try player.start(atTime: CHHapticTimeImmediate)
            playing = player
        } catch {
            stop()
        }
    }

    /// Silences the last cue and lets go of every engine. The next cue starts its own.
    public func stop() {
        for engine in engines.values { engine.stop(completionHandler: nil) }
        engines = [:]
        boundController = nil
        playing = nil
    }

    /// The part of a controller that plays a cue panned to `pan`, given the parts it `offers`.
    nonisolated static func locality(
        pan: Double, kind: PunktfunkConnection.GamepadType, offers: Set<GCHapticsLocality>
    ) -> GCHapticsLocality {
        let handle: GCHapticsLocality = pan < 0 ? .leftHandle : .rightHandle
        return pan != 0 && twinHandles.contains(kind) && offers.contains(handle) ? handle : .default
    }

    /// Nil for a controller that left, has no haptics, or is held by a stream. A handle whose
    /// engine does not start leaves the cue to the whole controller.
    private func padEngine(_ pad: Int32?, pan: Double) -> CHHapticEngine? {
        guard let pad, manager.sides.stream(holding: pad) == nil,
            let found = manager.controller(pad), let haptics = found.controller.haptics
        else { return nil }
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
