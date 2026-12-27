// The ordinary gamepads of a VR stream. The VR controllers go another way: on a Mac they have no gamepad
// profile, and on a Vision Pro `GamepadManager` leaves them out.

#if os(macOS) || os(visionOS)
import Foundation

extension SessionResources {
    /// Every gamepad on `connection`, with the player's settings, and the host's rumble, lights and
    /// triggers back on it, until the resources stop. A Steam Controller 2 goes as an ordinary gamepad,
    /// whatever its passthrough setting says. The pad's End stream shortcut runs `endStream`; its shortcut
    /// for the dial stays with the game.
    func startGamepads(on connection: PunktfunkConnection, side: UUID, endStream: @escaping () -> Void) {
        let settings = connection.settings
        let feedback = GamepadFeedback(connection: connection, manager: .shared, side: side)
        feedback.start()
        add(feedback, join: { feedback.stop() })
        let capture = GamepadCapture(
            connection: connection, manager: .shared, side: side,
            padType: PunktfunkConnection.GamepadType(rawValue: UInt32(clamping: settings.gamepadType)) ?? .auto,
            forwarding: settings.gamepadForwarding, systemForward: settings.systemButtonsForward)
        capture.onDisconnectRequest = endStream
        capture.start()
        capture.onOwnershipChange = { [weak feedback] owned in feedback?.setSilenced(!owned) }
        add(capture, stop: capture.stop)
    }
}

/// The gamepads, as the session on a Vision Pro uses them.
@MainActor
protocol VisionVrPads: AnyObject {
    /// Has them on the link's connection, until `stop`.
    func start(on link: VrStreamLink, endStream: @escaping () -> Void)
    /// Lets go on the host what is held down, so call it before the link closes. Safe when not started.
    func stop()
    /// While the app is not active, no gamepad vibrates. `GamepadCapture` itself lets every button go then.
    func setActive(_ isActive: Bool)
}

@MainActor
final class VrConnectionPads: VisionVrPads {
    let parts = SessionResources()
    /// The stream's side of the space (CONTEXT.md, *Side*). `GamepadCapture` puts it in front.
    let side = UUID()
    private var isActive = true

    func start(on link: VrStreamLink, endStream: @escaping () -> Void) {
        guard let connection = (link as? VrConnectionLink)?.connection else { return }
        parts.startGamepads(on: connection, side: side, endStream: endStream)
        setActive(isActive)
    }

    func stop() {
        parts.stop(then: {})
        GamepadManager.shared.forget(window: side)
    }

    func setActive(_ isActive: Bool) {
        self.isActive = isActive
        parts.part(GamepadFeedback.self)?.setSilenced(!isActive)
    }
}
#endif
