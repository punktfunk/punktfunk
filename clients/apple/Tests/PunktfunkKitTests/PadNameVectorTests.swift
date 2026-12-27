// Replays `clients/shared/pad-name-vectors.json` against `GamepadManager.padKind(name:)`. Core's
// `config::tests::pad_name_vectors` and the Android PadNameVectorTest read the same file.

import Foundation
import XCTest

@testable import PunktfunkKit

final class PadNameVectorTests: XCTestCase {
    func testEveryNameGivesItsPinnedKind() throws {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent() // PunktfunkKitTests
            .deletingLastPathComponent() // Tests
            .deletingLastPathComponent() // apple
            .deletingLastPathComponent() // clients
            .appendingPathComponent("shared/pad-name-vectors.json")
        let raw = try JSONSerialization.jsonObject(with: Data(contentsOf: url))
        let file = try XCTUnwrap(raw as? [String: Any])
        let rows = try XCTUnwrap(file["names"] as? [[String: Any]])
        XCTAssertFalse(rows.isEmpty)
        for row in rows {
            let name = try XCTUnwrap(row["name"] as? String)
            let kind = GamepadManager.padKind(name: name)
            XCTAssertEqual(kind?.canonicalName, row["kind"] as? String, name)
        }
    }

    /// Only the wired G8 shows no battery: a real DualSense and the G8+ keep theirs.
    func testOnlyTheWiredG8InventsABattery() {
        XCTAssertTrue(GamepadManager.inventsBattery(name: "GameSir-G8", kind: .dualSense))
        XCTAssertFalse(GamepadManager.inventsBattery(name: "GameSir-G8", kind: .dualShock4))
        XCTAssertFalse(GamepadManager.inventsBattery(name: "GameSir-G8+", kind: .dualSense))
        XCTAssertFalse(
            GamepadManager.inventsBattery(name: "DualSense Wireless Controller", kind: .dualSense))
        XCTAssertFalse(GamepadManager.inventsBattery(name: nil, kind: .dualSense))
    }
}
