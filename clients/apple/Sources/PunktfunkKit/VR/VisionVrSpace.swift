// A VR stream in a Vision Pro's immersive space: `VisionVrSession` with ARKit's head tracking and the
// presenter that draws into the space's layer.

#if os(visionOS)
import ARKit
import CompositorServices
import Foundation
import os

private let spaceLog = ClientLog(category: "vr")

extension VisionVrSession {
    /// Nil without a Metal device. `layer` is the open space's, made with `VrSpaceConfiguration`. `onEnd`
    /// runs once: it brings the app's window back and dismisses the space.
    @MainActor
    public convenience init?(host: String, layer: LayerRenderer, dial: @escaping Dial,
                             onEnd: @escaping @MainActor (VrStreamEnd) async -> Void) {
        let tracking = VrSpaceTracking()
        guard let presenter = VrSpacePresenter(layer: layer, tracking: tracking.world) else { return nil }
        self.init(
            host: host, presenter: presenter, controllers: SpatialControllers(run: tracking.run), pads: VrConnectionPads(),
            dial: { VrConnectionLink(try dial($0, $1, $2, $3)) }, redial: RedialBudget(),
            onEnd: {
                await onEnd($0)
                tracking.stop()
            })
        tracking.start(
            onHeadLost: { [weak self] in self?.spaceFailed() },
            onControllersLost: { [weak self] in self?.trackControllersAgain() },
            onControllersAllowed: { [weak self] in self?.controllerTrackingAllowed() })
    }
}

/// ARKit for one VR stream: the head from the start, and later the newest set of controllers. Each has a session
/// of its own: a run names every provider that shall go on, and ARKit ends the app when one of them has stopped.
final class VrSpaceTracking: @unchecked Sendable {
    let world = WorldTrackingProvider()
    private let head = ARKitSession(), controllers = ARKitSession()
    /// Set once, by `start`.
    private var tasks: [Task<Void, Never>] = []
    /// The controllers' provider that was given last.
    private let newest = OSAllocatedUnfairLock<AccessoryTrackingProvider?>(initialState: nil)

    /// `onHeadLost` has to end the stream: the system shows nothing of the space without the head's pose, and
    /// a provider that stopped never runs again. `onControllersLost` runs when the newest provider given to
    /// `run` stops, and `onControllersAllowed` at each answer of the wearer that allows the tracking.
    @MainActor
    func start(onHeadLost: @escaping @Sendable () -> Void, onControllersLost: @escaping @Sendable () -> Void,
               onControllersAllowed: @escaping @Sendable () -> Void) {
        tasks = [
            Task { [events = head.events] in
                for await case .dataProviderStateChanged(_, .stopped, let error) in events {
                    spaceLog.warning("vr head tracking stopped: \(error.map { "\($0)" } ?? "no error")")
                    onHeadLost()
                }
            },
            Task { [events = controllers.events, newest] in
                for await event in events {
                    switch event {
                    case .dataProviderStateChanged(let providers, .stopped, let error):
                        // One that a newer set of controllers replaced stops too, and is not missed.
                        guard newest.withLock({ newest in providers.contains { $0 === newest } }) else { continue }
                        spaceLog.warning("vr controller tracking stopped: \(error.map { "\($0)" } ?? "no error")")
                        onControllersLost()
                    case .authorizationChanged(.accessoryTracking, .allowed): onControllersAllowed()
                    default: break
                    }
                }
            },
            Task { [head, world] in
                do { try await head.run([world]) } catch {
                    spaceLog.warning("start vr head tracking: \(error)")
                    onHeadLost()
                }
            },
        ]
    }

    /// Runs `next` in place of the last one given. One call at a time.
    @Sendable func run(_ next: AccessoryTrackingProvider) async throws {
        newest.withLock { $0 = next }
        try await controllers.run([next])
    }

    func stop() {
        tasks.forEach { $0.cancel() }
        head.stop()
        controllers.stop()
    }
}
#endif
