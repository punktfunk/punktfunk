// A VR stream in a Vision Pro's immersive space: `VisionVrSession` with ARKit's head tracking and the
// presenter that draws into the space's layer.

#if os(visionOS)
import ARKit
import CompositorServices
import Foundation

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
            // The controllers go here: they take `tracking.run`.
            host: host, presenter: presenter, controllers: nil,
            dial: { VrConnectionLink(try dial($0, $1, $2, $3)) }, redial: RedialBudget(),
            onEnd: {
                await onEnd($0)
                tracking.stop()
            })
        tracking.start(onFailure: { [weak self] in self?.spaceFailed() })
    }
}

/// ARKit for one VR stream: the head from the start, and later the newest set of controllers beside it.
final class VrSpaceTracking: @unchecked Sendable {
    let world = WorldTrackingProvider()
    private let session = ARKitSession()
    /// The head's start. Set once, before anything runs beside it.
    private var started: Task<Void, Never>?

    /// Without the head's pose the system shows nothing of the space, so `onFailure` has to end the stream.
    @MainActor
    func start(onFailure: @escaping @Sendable () -> Void) {
        started = Task { [session, world] in
            do { try await session.run([world]) } catch {
                spaceLog.warning("start vr head tracking: \(error)")
                onFailure()
            }
        }
    }

    /// Runs `accessories` beside the head's provider, in place of the last one given. One call at a time.
    @Sendable func run(_ accessories: AccessoryTrackingProvider) async throws {
        await started?.value
        try await session.run([world, accessories])
    }

    func stop() { session.stop() }
}
#endif
