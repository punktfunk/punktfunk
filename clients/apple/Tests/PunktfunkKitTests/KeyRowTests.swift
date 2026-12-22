// Replays `clients/shared/key-row-vectors.json`, which the Android client replays too: what a
// keyboard row button sends on a tap and a long press, and what the latch does with typed text.
// A new rule belongs in that file.

import PunktfunkCore
import XCTest
@testable import PunktfunkKit
@testable import PunktfunkShared

final class KeyRowTests: XCTestCase {
    /// Read from the repo, not a bundle copy: four levels up from this file is `clients/`.
    private func vectors() throws -> [String: Any] {
        var url = URL(fileURLWithPath: #filePath)
        for _ in 0..<4 { url.deleteLastPathComponent() }
        url.appendPathComponent("shared/key-row-vectors.json")
        let file = try JSONSerialization.jsonObject(with: Data(contentsOf: url))
        return try XCTUnwrap(file as? [String: Any])
    }

    private func hex(_ vk: UInt32) -> String { String(format: "%02X", vk) }

    private func word(_ out: KeyRowOut) -> String {
        switch out {
        case .key(let vk, let down, _, let typed): return (down ? "+" : "-") + hex(vk) + (typed ? "c" : "")
        case .text(let text): return "text:\(text)"
        case .fire(let action, let phase): return "fire:\(phase):\(action.id)"
        }
    }

    func testSharedVectorsSendWhatTheySay() throws {
        let cases = try XCTUnwrap(try vectors()["cases"] as? [[String: Any]])
        XCTAssertGreaterThanOrEqual(cases.count, 10, "the vector file is the contract")
        for c in cases {
            let name = c["name"] as? String ?? "?"
            var row = KeyRowEngine()
            var out: [KeyRowOut] = []
            for step in try XCTUnwrap(c["steps"] as? [[String]], name) {
                let button = step.count > 1 ? RowSlot.parse(step[1]) : nil
                switch step[0] {
                case "tap": out += row.tap(try XCTUnwrap(button, "\(name): \(step)"))
                case "hold": out += row.hold(try XCTUnwrap(button, "\(name): \(step)"))
                case "lift": out += row.lift(try XCTUnwrap(button, "\(name): \(step)"))
                case "type": out += try XCTUnwrap(row.type(step[1]), "\(name): typed with no latch")
                case "release": out += row.release()
                default: XCTFail("\(name): step \(step)")
                }
            }
            XCTAssertEqual(out.map(word), c["out"] as? [String], name)
        }
    }

    /// The vectors name a tap release as a plain up; this pins which ups the row marks.
    func testOnlyAPressMadeUpAtOnceReleasesAsATap() throws {
        var row = KeyRowEngine()
        _ = row.tap(.key("ctrl"))
        XCTAssertEqual(row.tap(.key("tab")), [
            .key(0x09, down: true), .key(0x09, down: false, tap: true), .key(0x11, down: false, tap: true),
        ])
        _ = row.tap(.key("ctrl"))
        let chord = try XCTUnwrap(RowSlot.parse("shortcut:s1"))
        XCTAssertEqual(row.tap(chord), [.fire(.slot(.shortcut("s1")), .tap), .key(0x11, down: false, tap: true)])
        _ = row.tap(.key("ctrl"))
        _ = row.hold(.key("tab"))
        XCTAssertEqual(row.lift(.key("tab")), [.key(0x09, down: false), .key(0x11, down: false)])
        XCTAssertEqual(row.tap(.key("alt")), [.key(0x12, down: true)])
        XCTAssertEqual(row.tap(.key("alt")), [.key(0x12, down: false)])
    }

    func testOnlyAnUpCarriesTheTapReleaseBit() {
        let bit = UInt32(PUNKTFUNK_TAP_RELEASE)
        XCTAssertEqual(PunktfunkInputEvent.key(0x41, down: false, tapRelease: true).flags, bit)
        XCTAssertEqual(PunktfunkInputEvent.mouseButton(1, down: false, tapRelease: true).flags, bit)
        XCTAssertEqual(PunktfunkInputEvent.key(0x41, down: true, tapRelease: true).flags, 0)
        XCTAssertEqual(PunktfunkInputEvent.mouseButton(1, down: false).flags, 0)
        let typed = PunktfunkInputEvent.key(0x5A, down: true, byCharacter: true)
        XCTAssertEqual(typed.flags, UInt32(PUNKTFUNK_KEY_BY_CHARACTER))
    }

    func testATypedCharacterFindsItsKeyInTheUsOrder() throws {
        let typed = try XCTUnwrap(try vectors()["typed"] as? [[Any]])
        XCTAssertFalse(typed.isEmpty)
        for row in typed {
            let text = try XCTUnwrap(row[0] as? String)
            XCTAssertEqual(KeyRowEngine.typedVk(try XCTUnwrap(text.first)).map(hex), row[1] as? String, text)
        }
    }

    /// Typing with nothing latched is not the row's: the stream view sends it as it always does.
    func testTypingWithNoLatchIsLeftToTheCaller() {
        var row = KeyRowEngine()
        XCTAssertNil(row.type("c"))
        _ = row.tap(.key("ctrl"))
        XCTAssertTrue(row.isLatched(.key("control")))
        XCTAssertNotNil(row.type("c"))
        XCTAssertFalse(row.isLatched(.key("ctrl")))
    }
}
