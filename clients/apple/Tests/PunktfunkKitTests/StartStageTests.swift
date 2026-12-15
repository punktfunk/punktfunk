import XCTest

import PunktfunkKit

/// The start line names the percent only when the host knows it, as `start_line` does.
final class StartStageTests: XCTestCase {
    func testUpdatingLineNamesAKnownPercent() {
        typealias Stage = PunktfunkConnection.StartStage
        XCTAssertEqual(Stage.updatingSteam(percent: 42).line, "Steam is updating… 42%")
        XCTAssertEqual(Stage.updatingSteam(percent: nil).line, "Steam is updating…")
        XCTAssertEqual(Stage.startingSteam.line, "Starting Steam…")
    }
}
