// Comeback: where a player lands who returns to a stream that leaving the app ended.

import XCTest

@testable import PunktfunkKit

@MainActor
final class ComebackTests: XCTestCase {
    private func game(_ id: String, _ state: String, endable: Bool = true) -> RunningGame {
        RunningGame(appID: id, title: id, state: state, endable: endable)
    }

    /// `answers` in order, one per ask; the waits run out after `waits` asks.
    private func decide(
        _ launchID: String?, launcher: Bool = false, waits: Int = 5, _ answers: [[RunningGame]?] = []
    ) async -> (lands: Comeback, asked: Int) {
        var (waited, asked) = (0, 0)
        let lands = await Comeback.decide(
            launchID: launchID, launcher: launcher,
            nextWait: { waited += 1; return waited <= waits ? .zero : nil },
            games: { asked += 1; return asked <= answers.count ? answers[asked - 1] : nil })
        return (lands, asked)
    }

    /// Neither starts a game, so the host is not asked.
    func testADesktopAndALauncherStreamAgain() async {
        for (id, launcher) in [(nil, false), ("steam:big-picture", true)] {
            let (lands, asked) = await decide(id, launcher: launcher)
            XCTAssertEqual(lands, .stream)
            XCTAssertEqual(asked, 0)
        }
    }

    func testAGameThatStillRunsStreamsAgain() async {
        for state in ["running", "window", "grace", "detached"] {
            let (lands, _) = await decide("steam:570", [[game("steam:570", state)]])
            XCTAssertEqual(lands, .stream, state)
        }
    }

    /// A dial would start the game anew.
    func testAGameThatQuitIsNotDialed() async {
        let rows: [[RunningGame]] = [
            [], [game("steam:570", "exited")], [game("steam:440", "running")],
            [game("steam:570", "running", endable: false)],
        ]
        for up in rows {
            let (lands, _) = await decide("steam:570", [up])
            XCTAssertEqual(lands, .gameGone, "\(up)")
        }
    }

    /// The network may still be waking with the device.
    func testAHostThatDoesNotAnswerIsAskedAgain() async {
        let late = await decide("steam:570", [nil, nil, [game("steam:570", "detached")]])
        XCTAssertEqual(late.lands, .stream)
        XCTAssertEqual(late.asked, 3)
        let never = await decide("steam:570", waits: 2)
        XCTAssertEqual(never.lands, .noAnswer)
        XCTAssertEqual(never.asked, 2)
    }
}
