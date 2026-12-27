// The Sense controllers of a Vision Pro for real: GameController for their inputs and motors, ARKit for
// their place in the room. Both run only on a headset, so the rules are elsewhere, in
// `SpatialRules.swift` and `SpatialControllers.swift`, and this file only passes values on.

#if os(visionOS)
import ARKit
import CoreHaptics
import Foundation
import GameController
import os

private let hardwareLog = ClientLog(category: "vr")

extension SpatialControllers: VrControllersPort {
    /// `run` starts the provider on the VR session's own ARKit session, beside the session's other
    /// providers and in place of the last one given.
    convenience init(run: @escaping SpatialHardware.Run) { self.init(system: SpatialHardware(run: run)) }
}

final class SpatialHardware: SpatialSystem, @unchecked Sendable {
    typealias Run = @Sendable (AccessoryTrackingProvider) async throws -> Void

    /// Nobody sees the real controllers during VR, so a hand goes where it is, not where the camera
    /// picture would show it.
    private static let correction = ARKitCoordinateSpace.Correction.none

    private let run: Run
    private let provider = OSAllocatedUnfairLock<AccessoryTrackingProvider?>(initialState: nil)
    /// Main thread, like every notice of GameController.
    private var observers: [NSObjectProtocol] = []
    private var pads: [ObjectIdentifier: SpatialPad] = [:]

    init(run: @escaping Run) { self.run = run }

    func start(found: @escaping @Sendable (SpatialDevice) -> Void, left: @escaping @Sendable (SpatialDevice) -> Void) {
        DispatchQueue.main.async { [self] in
            // A notice that came just after the last stop can have left one.
            pads = [:]
            let take = { [weak self] (c: GCController) in
                guard let self, c.productCategory == GCProductCategorySpatialController,
                      pads[ObjectIdentifier(c)] == nil else { return }
                let pad = SpatialPad(c)
                pads[ObjectIdentifier(c)] = pad
                found(pad)
            }
            let center = NotificationCenter.default
            observers = [
                center.addObserver(forName: .GCControllerDidConnect, object: nil, queue: .main) {
                    if let c = $0.object as? GCController { take(c) }
                },
                center.addObserver(forName: .GCControllerDidDisconnect, object: nil, queue: .main) { [weak self] in
                    guard let c = $0.object as? GCController,
                          let pad = self?.pads.removeValue(forKey: ObjectIdentifier(c)) else { return }
                    left(pad)
                },
            ]
            GCController.controllers().forEach(take)
        }
    }

    func stop() {
        provider.withLock { $0 = nil }
        DispatchQueue.main.async { [self] in
            observers.forEach(NotificationCenter.default.removeObserver)
            (observers, pads) = ([], [:])
        }
    }

    /// visionOS 26 can't change the controllers of a provider that runs, so each new set takes a new
    /// provider. The old one answers until the new one runs.
    func follow(_ devices: [SpatialDevice], isWanted: @escaping @Sendable () -> Bool) async throws {
        guard AccessoryTrackingProvider.isSupported else {
            return hardwareLog.warning("spatial controllers not tracked: no accessory tracking on this device")
        }
        let accessories = devices.compactMap { ($0 as? SpatialPad)?.accessory }
        if #available(visionOS 27.0, *), let running = provider.withLock({ $0 }), running.state != .stopped {
            do { return try await running.updateAccessories(accessories) } catch {
                hardwareLog.warning("spatial controllers not changed, new provider: \(error)")
            }
        }
        guard isWanted() else { return }
        let next = AccessoryTrackingProvider(accessories: accessories)
        try await run(next)
        // `stop` can have come meanwhile. It is told after `isWanted` is false.
        provider.withLock { if isWanted() { $0 = next } }
    }

    /// ARKit's times are seconds of mach absolute time, which `CLOCK_UPTIME_RAW` counts in nanoseconds.
    func anchor(of device: SpatialDevice, at ns: Int64) -> SpatialAnchor? {
        guard let id = (device as? SpatialPad)?.accessory?.id, let provider = provider.withLock({ $0 }),
              let newest = provider.latestAnchors.first(where: { $0.accessory.id == id }) else { return nil }
        let anchor = provider.predictAnchor(for: newest, at: Double(ns) / 1e9) ?? newest
        let place = { (space: ARKitCoordinateSpace) in space.ancestorFromSpaceTransformFloat().matrix }
        return SpatialAnchor(
            // The anchor's own transform has the correction `.rendered`.
            originFromAnchor: anchor.originFromAnchorTransform,
            ancestorFromAnchor: place(anchor.coordinateSpace(correction: .rendered)),
            ancestorFromController: place(anchor.coordinateSpace(correction: Self.correction)),
            ancestorFromGrip: place(anchor.coordinateSpace(for: .grip, correction: Self.correction)),
            velocity: anchor.velocity, angularVelocity: anchor.angularVelocity,
            tracking: Self.tracking(anchor.trackingState))
    }

    private static func tracking(_ state: AccessoryAnchor.TrackingState) -> SpatialAnchor.Tracking {
        switch state {
        case .untracked: .untracked
        case .orientationTracked: .orientationTracked
        case .positionOrientationTracked: .positionOrientationTracked
        case .positionOrientationTrackedLowAccuracy: .positionOrientationTrackedLowAccuracy
        @unknown default: .untracked
        }
    }
}

/// One controller of GameController.
private final class SpatialPad: SpatialDevice, @unchecked Sendable {
    /// More changes than come while the queue is busy. GameController drops the oldest past it.
    private static let waitingInputs = 20

    private let controller: GCController
    private let inputs = DispatchQueue(label: "io.unom.punktfunk.vr-spatial-in", qos: .userInteractive)
    private let made = OSAllocatedUnfairLock<Accessory?>(initialState: nil)
    private let motor: SpatialMotor

    init(_ controller: GCController) {
        self.controller = controller
        motor = SpatialMotor { [controller] ended in
            guard let haptics = controller.haptics else { return nil }
            return try SpatialHaptics(haptics, ended: ended)
        }
    }

    /// Nil before `hand` answered.
    var accessory: Accessory? { made.withLock { $0 } }

    func hand() async throws -> SenseHand? {
        let accessory = try await Accessory(device: controller)
        made.withLock { $0 = accessory }
        return switch accessory.inherentChirality {
        case .left: .left
        case .right: .right
        case .unspecified: nil
        @unknown default: nil
        }
    }

    func open(onInputs: @escaping @Sendable (SpatialInputs) -> Void) {
        let input = controller.input
        hardwareLog.info("""
            spatial controller vendor=\(controller.vendorName ?? "none") haptics=\(controller.haptics != nil) \
            elements=\(controller.physicalInputProfile.elements.keys.sorted().joined(separator: ","))
            """)
        input.queue = inputs
        input.inputStateQueueDepth = Self.waitingInputs
        input.inputStateAvailableHandler = { [weak controller] input in
            while let state = input.nextInputState() { onInputs(Self.inputs(state, controller?.battery)) }
        }
        inputs.async { [controller] in onInputs(Self.inputs(input.capture(), controller.battery)) }
        claimGestures(true)
    }

    func play(_ step: SpatialPulses.Step) { motor.play(step) }

    func close(in released: DispatchGroup) {
        controller.input.inputStateAvailableHandler = nil
        controller.input.queue = nil
        claimGestures(false)
        motor.close(in: released)
    }

    /// While it is taken, a press of any button is the game's and no gesture of the system, as with a
    /// gamepad that streams.
    private func claimGestures(_ claim: Bool) {
        DispatchQueue.main.async { [controller] in
            for element in controller.physicalInputProfile.elements.values {
                element.preferredSystemGestureState = claim ? .disabled : .enabled
            }
        }
    }

    /// GameController names a button by its place on a gamepad, which half a pair has only half of, and
    /// does not say which name the menu button and the face buttons get. So both names are asked.
    private static func inputs(_ state: any GCDevicePhysicalInputState, _ battery: GCDeviceBattery?) -> SpatialInputs {
        let buttons = state.buttons
        let named: [(VrButtons, (any GCButtonElement)?)] = [
            (.trigger, buttons[.trigger]), (.grip, buttons[.grip]), (.stick, buttons[.thumbstickButton]),
            (.menu, buttons[.menu]), (.menu, buttons[.options]),
            (.lower, buttons[.a]), (.lower, buttons[.x]), (.upper, buttons[.b]), (.upper, buttons[.y]),
        ]
        var inputs = SpatialInputs()
        for case (let button, let element?) in named {
            inputs.add(
                button, isPressed: element.pressedInput.isPressed, isTouched: element.touchedInput?.isTouched == true)
        }
        inputs.trigger = buttons[.trigger]?.pressedInput.value ?? 0
        if let stick = state.dpads[.thumbstick]?.xyAxes.value { inputs.stick = SIMD2(stick.x, stick.y) }
        if let battery {
            inputs.charge = battery.batteryLevel
            inputs.power = switch battery.batteryState {
            case .discharging: .battery
            case .charging: .charging
            case .full: .full
            case .unknown: .unknown
            @unknown default: .unknown
            }
        }
        return inputs
    }
}

/// The haptic engine of one controller, by Core Haptics.
private final class SpatialHaptics: SpatialEngine, @unchecked Sendable {
    private struct NoEngine: Error {}

    private let engine: CHHapticEngine
    private var player: CHHapticPatternPlayer?

    init(_ haptics: GCDeviceHaptics, ended: @escaping @Sendable () -> Void) throws {
        guard let engine = haptics.createEngine(withLocality: .default) else { throw NoEngine() }
        self.engine = engine
        // It has no sound, so it stays out of the app's audio session.
        engine.playsHapticsOnly = true
        engine.stoppedHandler = { _ in ended() }
        engine.resetHandler = ended
        try engine.start()
    }

    func start(_ vibration: SpatialVibration) throws {
        let event = CHHapticEvent(
            eventType: .hapticContinuous,
            parameters: [
                CHHapticEventParameter(parameterID: .hapticIntensity, value: vibration.intensity),
                CHHapticEventParameter(parameterID: .hapticSharpness, value: vibration.sharpness),
            ],
            relativeTime: 0, duration: vibration.seconds)
        let next = try engine.makePlayer(with: CHHapticPattern(events: [event], parameters: []))
        try next.start(atTime: CHHapticTimeImmediate)
        player = next
    }

    func stopVibration() throws { try player?.stop(atTime: CHHapticTimeImmediate) }
    func stop() { engine.stop() }
}
#endif
