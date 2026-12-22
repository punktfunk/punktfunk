// The card of text in the headset without a headset: that every message fits on it in each shipped
// language, how it is drawn, and when it moves.

#if os(macOS)
import CoreText
import simd
import XCTest
@testable import PunktfunkKit

final class VrTextTests: XCTestCase {
    // MARK: The words on the card

    private static let root = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent().deletingLastPathComponent()

    private static func json<T>(_ path: String, as type: T.Type = T.self) throws -> T {
        let data = try Data(contentsOf: root.appendingPathComponent(path))
        return try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? T, path)
    }

    /// The messages of the parts the app reads, of one shipped language after the other. A message
    /// without a translation reads English.
    private static func eachLanguage(_ check: (_ language: String, _ message: (String) throws -> String) throws -> Void) throws {
        let shipped: [String] = try XCTUnwrap((json("l10n/locales.json") as [String: Any])["shipped"] as? [String])
        XCTAssertGreaterThanOrEqual(shipped.count, 6)
        func messages(_ language: String) throws -> [String: Any] {
            try ["common", "client", "apple", "host"].reduce(into: [:]) { all, part in
                try all.merge(json("l10n/messages/\(part)/\(language).json") as [String: Any]) { $1 }
            }
        }
        let english = try messages("en")
        for language in shipped {
            let own = try messages(language)
            try check(language) { key in try XCTUnwrap((own[key] ?? english[key]) as? String, key) }
        }
    }

    private static let host = "Wohnzimmer-Rechner im ersten Obergeschoss"

    private func assertFits(_ words: VrWords, _ name: String, file: StaticString = #filePath, line: UInt = #line) {
        let layout = VrCardLayout(words)
        XCTAssertFalse(layout.cut, "\(name): \(words)", file: file, line: line)
        let texture = CGRect(x: 0, y: 0, width: VrCardLayout.width, height: VrCardLayout.height)
        XCTAssertTrue(texture.insetBy(dx: 1, dy: 1).contains(layout.card), "\(name): \(layout.card)", file: file, line: line)
    }

    /// Everything the headset can say, with a host name of 41 letters.
    func testEveryTextFitsInEveryLanguage() throws {
        XCTAssertGreaterThanOrEqual(Self.host.count, 40)
        let host: [String: Any] = try Self.json("l10n/messages/host/en.json")
        let reasons = host.keys.filter { $0.hasPrefix("close_vr_") || $0.hasPrefix("reject_") }.sorted()
        XCTAssertGreaterThan(reasons.count, 20)
        try Self.eachLanguage { language, message in
            func said(_ key: String) throws -> String {
                try message(key).replacingOccurrences(of: "{host}", with: Self.host)
            }
            let notices = try ["launch_vr_home_crashing", "launch_vr_openxr_not_steamvr"].map(said)
            for key in ["dial_connecting_to", "apple_vr_starting", "apple_vr_waiting_picture", "notice_reconnecting"] {
                assertFits(VrWords(headline: try said(key)), "\(language) \(key)")
                for notice in notices {
                    assertFits(VrWords(headline: try said(key), body: notice), "\(language) \(key) over a notice")
                }
            }
            for notice in notices {
                assertFits(VrWords(body: notice), "\(language) notice")
            }
            for key in ["apple_vr_host_plain", "apple_dial_unreachable_pinned", "apple_ended_lost", "apple_ended_by_host",
                        "apple_ended_host_error", "apple_ended_unknown"] {
                assertFits(VrWords(body: try said(key)), "\(language) \(key)")
            }
            for reason in reasons {
                let sentence = try said("dial_host_reason").replacingOccurrences(of: "{reason}", with: message(reason))
                XCTAssertFalse(sentence.contains("{"), sentence)
                assertFits(VrWords(body: sentence), "\(language) \(reason)")
            }
        }
    }

    /// The longest sentence a host may send, `REFUSED_REASON_MAX` in the core, fits behind the host's
    /// name. A longer text ends in "…" and stays inside the card.
    func testTheLongestSentenceFitsAndALongerOneIsCut() {
        let words = "SteamVR on the host is using another headset, so it can't start this one now. "
        func sentence(_ letters: Int) -> String { String(String(repeating: words, count: 20).prefix(letters)) }
        assertFits(VrWords(body: "\(Self.host): \(sentence(256))"), "256 letters")
        let long = VrCardLayout(VrWords(headline: sentence(60), body: sentence(900)))
        XCTAssertTrue(long.cut)
        XCTAssertLessThanOrEqual(long.card.height, CGFloat(VrCardLayout.height))
        // One word longer than a line breaks inside it.
        assertFits(VrWords(headline: String(repeating: "W", count: 40)), "one word")
    }

    /// The letters are as large as the numbers say, and the card no larger than its text.
    func testTheCardIsAsLargeAsItsText() {
        // 49 mm at 2 m, on a texture 1.3 m wide.
        XCTAssertEqual(VrCardLayout.pixels(VrCardLayout.bodyDeg), 0.0489 / 1.2997 * 1024, accuracy: 0.1)
        let one = VrCardLayout(VrWords(body: "Short"))
        let five = VrCardLayout(VrWords(headline: "Short", body: String(repeating: "Longer words here. ", count: 9)))
        XCTAssertEqual(one.lineCount, 1)
        XCTAssertGreaterThan(five.lineCount, 3)
        XCTAssertLessThan(one.card.width, 250)
        XCTAssertGreaterThan(five.card.width, 800)
        XCTAssertGreaterThan(five.card.height, one.card.height + 120)
        XCTAssertEqual(one.card.midX, CGFloat(VrCardLayout.width) / 2, accuracy: 1)
        XCTAssertEqual(one.card.midY, CGFloat(VrCardLayout.height) / 2, accuracy: 1)
    }

    /// Grey, no code above the ink's, clear outside the card, with the text upright inside it.
    func testTheCardIsGreyDimAndClearAroundIt() {
        let layout = VrCardLayout(VrWords(headline: "L", body: "L"))
        var inkRows: [Int] = [], brightest: UInt8 = 0
        layout.draw { bytes, bytesPerRow in
            let px = bytes.assumingMemoryBound(to: UInt8.self)
            for y in 0..<VrCardLayout.height {
                var ink = 0
                for x in 0..<VrCardLayout.width {
                    let p = px + y * bytesPerRow + x * 4
                    XCTAssertTrue(p[0] == p[1] && p[1] == p[2], "a colour at \(x),\(y)")
                    let inside = layout.card.contains(CGPoint(x: Double(x) + 0.5, y: Double(VrCardLayout.height - y) - 0.5))
                    if !inside { XCTAssertEqual(p[3], 0, "outside the card at \(x),\(y)") }
                    brightest = max(brightest, p[0])
                    if p[0] > 150 { ink += 1 }
                }
                if ink > 0 { inkRows.append(ink) }
            }
        }
        XCTAssertEqual(Double(brightest), 255 * VrCardLayout.ink, accuracy: 1)
        // An "L" has its bar at its foot: row by row from the top the ink ends in the widest rows.
        XCTAssertGreaterThan(inkRows.last ?? 0, 2 * (inkRows.first ?? 0), "the text stands on its head")
    }

    // MARK: Where it stands

    private func yaw(_ deg: Float) -> simd_quatf { simd_quatf(angle: deg * .pi / 180, axis: SIMD3(0, 1, 0)) }
    private func pitch(_ deg: Float) -> simd_quatf { simd_quatf(angle: deg * .pi / 180, axis: SIMD3(1, 0, 0)) }
    private func head(_ q: simd_quatf, at p: SIMD3<Float> = VrView.standing.position) -> VrView {
        VrView(position: p, orientation: q)
    }

    /// Refreshes at 100 Hz with a fixed view: what the last one draws.
    private func run(_ rule: inout VrCardRule, _ time: inout Double, _ seconds: Double, _ card: UInt64 = 1,
                     _ view: VrView, generation: UInt64? = 1) -> VrCardDraw? {
        var last: VrCardDraw?
        for _ in 0..<Int((seconds * 100).rounded()) {
            time += 0.01
            last = rule.refresh(card, view: view, generation: generation, at: time)
        }
        return last
    }

    /// 2 m away, 12° below the eyes, level whatever the head looked at.
    func testTheCardStandsAheadALittleBelowTheEyes() {
        for up in [Float(0), 60, -60] {
            let place = VrCardPlace(for: head(yaw(30) * pitch(up)), last: nil)
            let to = place.centre - VrView.standing.position
            XCTAssertEqual(simd_length(to), 2, accuracy: 1e-4)
            XCTAssertEqual(asin(to.y / 2) * 180 / .pi, -12, accuracy: 1e-2)
            XCTAssertEqual(atan2(-to.x, -to.z) * 180 / .pi, 30, accuracy: 1e-2)
        }
    }

    func testACardMovesOnlyOnceItIsFarAsideForASecond() throws {
        var time = 100.0
        func after(_ seconds: Double, _ turned: VrView) -> (before: VrCardDraw, after: VrCardDraw?) {
            var rule = VrCardRule()
            let before = run(&rule, &time, 0.5, head(yaw(0)))!
            let last = run(&rule, &time, seconds, turned)
            return (before, last)
        }
        for (deg, seconds) in [(Float(39), 5.0), (-39, 5), (41, 0.9), (-41, 0.9)] {
            let r = after(seconds, head(yaw(deg)))
            XCTAssertEqual(r.after, r.before, "\(deg)° for \(seconds) s")
            XCTAssertEqual(r.before.weight, 1)
        }
        for deg in [Float(41), -41, 180] {
            let gone = after(1 + VrCardRule.fadeS, head(yaw(deg)))
            XCTAssertLessThan(gone.after?.weight ?? 0, 0.15, "faded out by now, \(deg)°")
            let moved = after(1.5, head(yaw(deg)))
            XCTAssertEqual(moved.after?.weight, 1)
            XCTAssertEqual(moved.after?.place, VrCardPlace(for: head(yaw(deg)), last: nil))
        }
    }

    /// Two glances of 0.9 s each are not one of 1.8 s.
    func testAGlanceBackStartsTheSecondAnew() {
        var rule = VrCardRule(), time = 100.0
        let before = run(&rule, &time, 0.5, head(yaw(0)))
        for _ in 0..<3 {
            _ = run(&rule, &time, 0.9, head(yaw(60)))
            _ = run(&rule, &time, 0.1, head(yaw(0)))
        }
        XCTAssertEqual(run(&rule, &time, 0.01, head(yaw(0))), before)
    }

    /// 0.7 m aside or to the card.
    func testACardFollowsAHeadThatWalksAway() {
        let from = VrView.standing.position
        for way in [SIMD3<Float>(1, 0, 0), SIMD3(0, 0, -1)] {
            for (m, moves) in [(Float(0.69), false), (0.71, true)] {
                var rule = VrCardRule(), time = 100.0
                let before = run(&rule, &time, 0.5, head(yaw(0)))
                let there = head(yaw(0), at: from + m * way)
                let after = run(&rule, &time, 1.5, there)
                XCTAssertEqual(after?.place, moves ? VrCardPlace(for: there, last: nil) : before?.place, "\(way) \(m)")
            }
        }
    }

    /// Standing up or sitting down moves it, straightening up does not.
    func testACardFollowsTheEyesUpAndDown() {
        for (m, moves) in [(Float(0.29), false), (-0.29, false), (0.31, true), (-0.31, true)] {
            var rule = VrCardRule(), time = 100.0
            let before = run(&rule, &time, 0.5, head(yaw(0)))
            let there = head(yaw(0), at: VrView.standing.position + SIMD3(0, m, 0))
            XCTAssertEqual(run(&rule, &time, 0.9, there), before, "\(m) for 0.9 s")
            let after = run(&rule, &time, 0.6, there)
            XCTAssertEqual(after?.place, moves ? VrCardPlace(for: there, last: nil) : before?.place, "\(m)")
        }
    }

    /// Lifted off a table and put on: the core then puts the floor 1.6 m under the eyes, in the same
    /// tracking generation. The card ends 12° below them.
    func testACardIsBelowTheEyesOfAHeadsetJustPutOn() throws {
        var rule = VrCardRule(), time = 100.0
        _ = run(&rule, &time, 1, head(yaw(0)))
        _ = run(&rule, &time, 1.5, head(yaw(0), at: SIMD3(0.5, 2.2, 0)))
        let worn = SIMD3<Float>(0.5, 1.6, 0)
        let to = try XCTUnwrap(run(&rule, &time, 1.5, head(yaw(0), at: worn))).place.centre - worn
        XCTAssertEqual(asin(to.y / simd_length(to)) * 180 / .pi, -12, accuracy: 1e-2)
    }

    /// The poses of a new tracking generation are in other axes: the card moves at once, unfaded.
    func testANewTrackingGenerationMovesTheCardAtOnce() {
        var rule = VrCardRule(), time = 100.0
        _ = run(&rule, &time, 0.5, head(yaw(0)))
        let there = head(yaw(20), at: SIMD3(0.1, 1.6, 0))
        let after = run(&rule, &time, 0.01, there, generation: 2)
        XCTAssertEqual(after?.weight, 1)
        XCTAssertEqual(after?.place, VrCardPlace(for: there, last: nil))
    }

    func testLookingUpOrDownNeverMovesTheCard() {
        for deg in [Float(-89), -60, 60, 89] {
            var rule = VrCardRule(), time = 100.0
            let before = run(&rule, &time, 0.5, head(yaw(25)))
            XCTAssertEqual(run(&rule, &time, 5, head(yaw(25) * pitch(deg))), before, "\(deg)°")
        }
        // Straight down, turned round and moved: it follows the walk and keeps the direction.
        var rule = VrCardRule(), time = 100.0
        _ = run(&rule, &time, 0.5, head(yaw(25)))
        let after = run(&rule, &time, 1.5, head(yaw(160) * pitch(-90), at: SIMD3(1, 1.6, 0)))
        XCTAssertEqual(after?.place, VrCardPlace(for: head(yaw(25), at: SIMD3(1, 1.6, 0)), last: nil))
    }

    /// New words fade the old card out and come in at the same place; no card fades out too. The
    /// next card after none stands where the head looks by then.
    func testAChangeOfWordsFades() throws {
        var rule = VrCardRule(), time = 100.0
        let first = try XCTUnwrap(run(&rule, &time, 0.5, 1, head(yaw(0))))
        let turned = head(yaw(30))
        let leaving = try XCTUnwrap(run(&rule, &time, 0.08, 2, turned))
        XCTAssertEqual(leaving.number, 1)
        XCTAssertEqual(leaving.weight, 0.5, accuracy: 0.1)
        let second = try XCTUnwrap(run(&rule, &time, 0.4, 2, turned))
        XCTAssertEqual(second, VrCardDraw(number: 2, place: first.place, weight: 1))
        XCTAssertEqual(try XCTUnwrap(run(&rule, &time, 0.08, 0, turned)).number, 2)
        XCTAssertNil(run(&rule, &time, 0.1, 0, turned))
        XCTAssertEqual(run(&rule, &time, 0.3, 3, turned)?.place, VrCardPlace(for: turned, last: nil))
    }

    /// A card leaves on the side of the picture it was on, so a waiting line never covers the game
    /// that ends it, and a notice does not vanish under the game before it has faded.
    func testACardStaysOnItsSideOfThePictureWhileItFades() throws {
        var rule = VrCardRule(), time = 100.0
        func after(_ seconds: Double, _ card: UInt64, over: Bool) -> VrCardDraw? {
            var last: VrCardDraw?
            for _ in 0..<Int((seconds * 100).rounded()) {
                time += 0.01
                last = rule.refresh(card, overGame: over, view: head(yaw(0)), generation: 1, at: time)
            }
            return last
        }
        XCTAssertEqual(after(0.3, 1, over: false)?.overGame, false)
        let leaving = try XCTUnwrap(after(0.05, 2, over: true))
        XCTAssertEqual(leaving.number, 1)
        XCTAssertFalse(leaving.overGame)
        let notice = try XCTUnwrap(after(0.4, 2, over: true))
        XCTAssertEqual(notice, VrCardDraw(number: 2, place: leaving.place, weight: 1, overGame: true))
        XCTAssertEqual(try XCTUnwrap(after(0.05, 0, over: false)).overGame, true, "taken back")
        XCTAssertNil(after(0.15, 0, over: false))
    }

    private func run(_ rule: inout VrCardRule, _ time: inout Double, _ seconds: Double, _ view: VrView,
                     generation: UInt64? = 1) -> VrCardDraw? {
        run(&rule, &time, seconds, 1, view, generation: generation)
    }
}
#endif
