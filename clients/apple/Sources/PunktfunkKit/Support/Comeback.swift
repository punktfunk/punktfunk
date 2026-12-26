// Where a player lands who comes back to a stream that leaving the app ended (`ComebackTests`).
// `SessionModel.resumeLeft` asks the host and performs the answer.

import Foundation

public enum Comeback: Equatable {
    /// Dial it again: its game still runs, or it launched none.
    case stream
    /// Its game quit meanwhile, and a dial would start it anew.
    case gameGone
    /// The host never said.
    case noAnswer

    /// How long after its stream ended coming back to the app resumes it: 30 minutes, a short
    /// break. After a longer one the player may be here for something else, and a stream can turn
    /// the host's monitors off.
    public static let limit: Duration = .seconds(30 * 60)

    /// For a stream that launched `launchID`; nil is the desktop. A `launcher` tile's program is
    /// never tracked, and opening it again is harmless. For a game the host is asked through
    /// `games`, nil for no answer, after each wait of `nextWait` until that runs out.
    @MainActor public static func decide(
        launchID: String?, launcher: Bool, nextWait: () -> Duration?,
        games: () async -> [RunningGame]?
    ) async -> Comeback {
        guard let launchID, !launcher else { return .stream }
        while let wait = nextWait() {
            try? await Task.sleep(for: wait)
            guard let up = await games() else { continue }
            return up.contains { $0.appID == launchID && $0.resumable } ? .stream : .gameGone
        }
        return .noAnswer
    }
}
