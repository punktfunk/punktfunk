// The pad session the console asked for with its `PadSession` command, as the app answers it.
// `clients/shared/console-bridge-vectors.json` holds the command and a sample push.

import Foundation

/// One pad session of the console's. Its command carries a `req`: every push goes back under
/// that `req`, word for word, and a `LeavePadSession` names the session by it.
public struct ConsolePadSession {
    private let req: Any

    public init(req: Any) { self.req = req }

    /// Whether a command under `other` means this pad session.
    public func owns(_ other: Any) -> Bool { (req as AnyObject).isEqual(other) }

    /// The `padSession` push for a session in `phase`: `null` once it is over or was refused.
    /// `approval`: the host holds the dial for its operator. `leave` says how a controller
    /// leaves the live session, nil when none can.
    public func push(
        _ phase: SessionPhase, approval: Bool = false, leave: String? = nil
    ) -> String {
        let said: Any =
            switch phase {
            case .connecting, .awaitingTrust: approval ? "AwaitingApproval" : "Connecting"
            case .controlling: ["Live": ["leave": leave ?? NSNull()] as [String: Any]]
            case .idle, .streaming: NSNull()
            }
        return ConsoleJSON.string(["req": req, "phase": said])
    }
}
