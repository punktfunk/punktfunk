// `clients/shared/session-end-vectors.json` against the Swift side: each class's byte against
// `SessionEndClass`, each class case through `PunktfunkConnection.endClass`, and each redial case
// marked `abi` through `RedialBudget`. The core owns both rules and replays every case; this pins
// the Swift mirror and the C calls it makes.

import Foundation
import XCTest

@testable import PunktfunkKit

final class SessionEndVectorTests: XCTestCase {
    private struct VectorFile: Decodable {
        let classes: [String: UInt8]
        let classCases: [ClassCase]
        let redialCases: [RedialCase]
    }

    private struct ClassCase: Decodable {
        let name: String
        let reason: String
        let reject: String?
        let expect: String
    }

    private struct RedialCase: Decodable {
        let name: String
        let abi: Bool?
        let steps: [Step]
    }

    private struct Step: Decodable {
        let ev: String
        let wantMs: Int64?
    }

    /// Read from the repo, like the other shared vectors: `Tests/PunktfunkKitTests/` → `clients/`.
    private static var vectors: VectorFile {
        get throws {
            let url = URL(fileURLWithPath: #filePath)
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .appendingPathComponent("shared/session-end-vectors.json")
            let decoder = JSONDecoder()
            decoder.keyDecodingStrategy = .convertFromSnakeCase
            return try decoder.decode(VectorFile.self, from: Data(contentsOf: url))
        }
    }

    private static let classes: [String: PunktfunkConnection.SessionEndClass] = [
        "unknown": .unknown, "local": .local, "game-exited": .gameExited,
        "host-ended": .hostEnded, "host-error": .hostError, "lost": .lost,
        "access-expired": .accessExpired, "rejected": .rejected,
    ]

    private static let reasons: [String: PunktfunkConnection.SessionEndReason] = [
        "none": .none, "local": .local, "game-exited": .gameExited,
        "host-ended": .hostEnded, "host-error": .hostError, "lost": .lost,
    ]

    /// The typed closes the cases name. A new one in the file is added here.
    private static let rejections: [String: HostRejection] = [
        "access-expired": .accessExpired, "setup-failed": .setupFailed,
        "host-power": .hostPower, "profile-locked": .profileLocked,
        "taken-over": .takenOver,
    ]

    func testEachClassHasTheCoresByte() throws {
        let file = try Self.vectors
        XCTAssertEqual(Set(file.classes.keys), Set(Self.classes.keys))
        for (name, byte) in file.classes {
            XCTAssertEqual(Self.classes[name]?.rawValue, byte, name)
        }
    }

    func testEachEndGetsItsClass() throws {
        for c in try Self.vectors.classCases {
            let reason = try XCTUnwrap(Self.reasons[c.reason], "\(c.name): reason")
            let rejection = try c.reject.map { try XCTUnwrap(Self.rejections[$0], "\(c.name): \($0)") }
            XCTAssertEqual(
                PunktfunkConnection.endClass(reason: reason, rejection: rejection),
                Self.classes[c.expect], c.name)
        }
    }

    func testEachClockFreeRedialCaseThroughTheBudget() throws {
        let cases = try Self.vectors.redialCases.filter { $0.abi == true }
        XCTAssertFalse(cases.isEmpty, "the vector marks at least one case for the C ABI")
        for c in cases {
            let budget = RedialBudget()
            for (i, step) in c.steps.enumerated() {
                switch step.ev {
                case "streamed": budget.streamed()
                case "lost":
                    XCTAssertEqual(budget.next(), step.wantMs.map { .milliseconds($0) }, "\(c.name): step \(i)")
                default: XCTFail("\(c.name): unknown event \(step.ev)")
                }
            }
        }
    }
}
