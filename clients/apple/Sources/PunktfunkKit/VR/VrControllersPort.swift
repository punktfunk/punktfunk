// What the session of a VR stream asks of its two controllers. `SenseControllers` answers on a Mac with
// a PS VR2, `SpatialControllers` on a Vision Pro.

#if os(macOS) || os(visionOS)
import Foundation
import PunktfunkCore

/// The controllers, as the session of a VR stream uses them. No call waits for a controller: a read
/// or a write under way on one that just died has no time limit.
protocol VrControllersPort: AnyObject, Sendable {
    #if os(macOS)
    /// Has the headset's cameras place the hands from here to `close`, when the core has the hand
    /// library: by this Mac's hand calibration, and without one by what the core learns of the cameras
    /// during play. The headset then gives its light reports and camera calibration to the answer.
    /// Nil: the hands stay at their assumed place beside the head.
    /// `setCameras` sends the headset one camera mode request and may block. Call it before `open`.
    func startHands(setCameras: @escaping @Sendable (Psvr2CameraMode) throws -> Void) -> SenseCameras?
    #endif
    /// Takes the controllers: those connected now, and each one that connects until `close`. A
    /// second open changes nothing. `onReport` runs at each report taken, on the thread that took
    /// it: it must not wait.
    func open(onReport: @escaping @Sendable () -> Void)
    /// Stops their motors and gives them back to the system, after any read or write under way. On a
    /// PS VR2 their triggers are freed and other apps get them back too. With `startHands` their
    /// lights go off before that, which takes about a second. `released` ends once they are back and
    /// the cameras are off too. Safe when not open.
    func close(in released: DispatchGroup)
    /// Adds both to `state` as they are at `ns` on `CLOCK_UPTIME_RAW`, with the poses of their
    /// hands. One that is off is left out, and on a PS VR2 one that is silent too. A Vision Pro's system
    /// reports changes alone, so there a controller has a fresh report in every state until the system
    /// says that it is gone. `toHostNs` turns a time on that clock into host time.
    func add(to state: inout PunktfunkVrState, at ns: Int64, toHostNs: Int64)
    /// Plays what the host wants from now, also on a controller that connects later.
    func play(_ output: PunktfunkVrOutput)
}

#if os(macOS)
extension VrControllersPort {
    /// Controllers that no camera of a headset places.
    func startHands(setCameras: @escaping @Sendable (Psvr2CameraMode) throws -> Void) -> SenseCameras? { nil }
}
#endif

/// What the session on a Vision Pro asks as well: there the app is one of several, and ARKit tracks the
/// controllers.
protocol VisionVrControllers: VrControllersPort {
    /// From the return on, every state has them with no button down, and both motors stop, until `resume`.
    /// They stay tracked. A button held through it goes down with the next change of its controller.
    func pause()
    func resume()
    /// The system stopped tracking them.
    func trackAgain()
    /// The wearer allowed the tracking, maybe after refusing it.
    func trackingAllowed()
}
#endif
