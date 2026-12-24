// When the Mac reads the headset's gaze and what of it goes into a state: the player's answer,
// the frames that ask, the times. The headset is a fake, every gaze here is made up, and time passes
// only as a test lets it.

#if os(macOS)
import os
import PunktfunkCore
import XCTest
@testable import PunktfunkKit

final class VrGazeTests: XCTestCase {
    private static let ms: Int64 = 1_000_000
    private static let toHostNs: Int64 = 70_000_000_000
    private let events = VrEvents()
    private var headset: FakeVrHeadset!
    private var defaults: UserDefaults!
    private let clock = OSAllocatedUnfairLock<Int64>(initialState: 5_000_000_000_000)
    private let queue = DispatchQueue(label: "test-gaze")

    /// A defaults suite of the gaze tests' own, with nothing in it.
    static func emptyDefaults() throws -> UserDefaults {
        let suite = "vr-gaze-tests"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defaults.removePersistentDomain(forName: suite)
        return defaults
    }

    override func setUpWithError() throws {
        defaults = try Self.emptyDefaults()
        headset = FakeVrHeadset(events: events)
        report(.made())
    }

    private var now: Int64 { clock.withLock { $0 } }
    private func pass(_ ms: Int64) { clock.withLock { $0 += ms * Self.ms } }

    /// The headset's newest report from here on, `age` ms old each time it is read.
    private func report(_ gaze: Psvr2Gaze, age: Int64 = 0) {
        headset.gazeReport = { [clock] in VrGazeReading(gaze: gaze, ns: clock.withLock { $0 } - age * Self.ms) }
    }

    private func gaze(agreed: Bool? = true, from: VrGazeFrom = .both) -> VrGaze {
        if let agreed { VrGazeConsent.answer(agreed, defaults) }
        return VrGaze(headset: headset, defaults: defaults, from: from,
                      now: { [clock] in clock.withLock { $0 } }, requests: queue)
    }

    private func frame(_ gaze: VrGaze, wanted: Bool = true) {
        gaze.frame(.predicted(forUptimeNs: 0, gazeWanted: wanted))
    }

    /// What the headset was asked in all, after one more look.
    private func requests(_ gaze: VrGaze) -> [String] {
        gaze.look()
        queue.sync {}
        return events.all
    }

    private func state(_ gaze: VrGaze) -> PunktfunkVrState {
        var state = VrState(poseNs: 1).c
        gaze.add(to: &state, toHostNs: Self.toHostNs)
        return state
    }

    private func hasEyes(_ gaze: VrGaze) -> Bool { state(gaze).present & UInt8(PUNKTFUNK_VR_STATE_EYES) != 0 }

    // MARK: The player's answer

    /// The host asks, and the headset would answer.
    func testNoAnswerNoRequestAndNoGaze() {
        for answer in [nil, false] as [Bool?] {
            let gaze = gaze(agreed: answer)
            for _ in 0..<20 {
                frame(gaze)
                XCTAssertEqual(requests(gaze), [])
                try? headset.setGaze(true) // as if another part had asked it
                XCTAssertFalse(hasEyes(gaze))
                XCTAssertEqual(state(gaze).eyes_ns, 0)
                try? headset.setGaze(false)
                events.clear()
                pass(100)
            }
        }
    }

    func testTheAnswerTakenBackEndsItAtOnce() {
        let gaze = gaze()
        frame(gaze)
        XCTAssertEqual(requests(gaze), ["gaze on"])
        XCTAssertTrue(hasEyes(gaze))
        defaults.set(false, forKey: DefaultsKey.vrShareGaze)
        XCTAssertFalse(hasEyes(gaze), "with the next state, before the headset was told")
        XCTAssertEqual(requests(gaze), ["gaze on", "gaze off"])
        frame(gaze)
        XCTAssertEqual(requests(gaze).count, 2)
        defaults.set(true, forKey: DefaultsKey.vrShareGaze)
        XCTAssertEqual(requests(gaze), ["gaze on", "gaze off", "gaze on"])
    }

    /// The question is a view of the app target, which no test can build, so its source is read: Return
    /// answers nothing, Escape is Don't share, and no stream starts before the answer.
    func testTheQuestionComesFirstAndNobodyAgreesByAccident() throws {
        let folder = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources/PunktfunkClient/Session")
        let read = { try String(contentsOf: folder.appendingPathComponent($0), encoding: .utf8) }
        let question = try read("VrGazeQuestion.swift"), launcher = try read("VrLauncher.swift")
        XCTAssertNotNil(question.range(
            of: #"appleVrGazeDontShare\) \{ answer\(false\) \}\s+\.keyboardShortcut\(\.cancelAction\)"#,
            options: .regularExpression))
        XCTAssertEqual(question.components(separatedBy: ".keyboardShortcut").count - 1, 1)
        XCTAssertTrue(question.contains("appleVrGazeShare) { answer(true) }"))
        let asked = try XCTUnwrap(launcher.range(of: "guard VrGazeConsent.isAsked() else"))
        let started = try XCTUnwrap(launcher.range(of: "VrStreamDriver.shared.start("))
        XCTAssertLessThan(asked.lowerBound, started.lowerBound)
        let app = folder.deletingLastPathComponent()
        let files = try XCTUnwrap(FileManager.default.enumerator(at: app, includingPropertiesForKeys: nil))
        let starts = try files.compactMap { $0 as? URL }.filter { $0.pathExtension == "swift" }
            .map { try String(contentsOf: $0, encoding: .utf8).components(separatedBy: "VrStreamDriver.shared.start(").count - 1 }
        XCTAssertGreaterThan(starts.count, 50, "the app's sources")
        XCTAssertEqual(starts.reduce(0, +), 1, "nothing starts VR around the question")
    }

    // MARK: The frames that ask

    func testGazeComesOnWithTheFirstWantedFrameAndGoesOffAfterTheLast() {
        let gaze = gaze()
        XCTAssertEqual(requests(gaze), [])
        frame(gaze, wanted: false)
        XCTAssertEqual(requests(gaze), [])
        for _ in 0..<30 {
            frame(gaze)
            XCTAssertEqual(requests(gaze), ["gaze on"])
            pass(100)
        }
        pass(899)
        XCTAssertEqual(requests(gaze), ["gaze on"])
        pass(1)
        XCTAssertEqual(requests(gaze), ["gaze on", "gaze off"])
        frame(gaze)
        XCTAssertEqual(requests(gaze), ["gaze on", "gaze off", "gaze on"])
    }

    func testAShortGapDoesNotSwitchTheHeadset() {
        let gaze = gaze()
        for _ in 0..<5 {
            frame(gaze)
            XCTAssertEqual(requests(gaze), ["gaze on"])
            for _ in 0..<9 {
                pass(100)
                frame(gaze, wanted: false)
                XCTAssertEqual(requests(gaze), ["gaze on"])
            }
        }
    }

    func testANotWantedFrameEndsTheFieldWithTheNextState() {
        let gaze = gaze()
        frame(gaze)
        _ = requests(gaze)
        XCTAssertTrue(hasEyes(gaze))
        frame(gaze, wanted: false)
        let state = state(gaze)
        XCTAssertEqual(Int32(state.present), PUNKTFUNK_VR_STATE_COMPLETE)
        XCTAssertEqual(state.eyes_ns, 0)
        XCTAssertEqual(state.eyes.valid, 0)
    }

    func testAFrameWithoutARenderPoseChangesNothing() {
        let gaze = gaze()
        frame(gaze)
        _ = requests(gaze)
        for _ in 0..<9 {
            gaze.frame(nil)
            XCTAssertTrue(hasEyes(gaze))
            pass(10)
        }
        XCTAssertEqual(requests(gaze), ["gaze on"])
        frame(gaze, wanted: false)
        gaze.frame(nil)
        XCTAssertFalse(hasEyes(gaze), "nor does it ask")
    }

    /// The host's picture stands still, and nobody says whether a game still draws it.
    func testFramesThatStopEndTheFieldAfterATenthOfASecond() {
        let gaze = gaze()
        frame(gaze)
        _ = requests(gaze)
        pass(100)
        XCTAssertTrue(hasEyes(gaze))
        pass(1)
        XCTAssertFalse(hasEyes(gaze))
        XCTAssertEqual(requests(gaze), ["gaze on"])
    }

    // MARK: What goes into a state

    func testAnOldReportIsNotSent() {
        let gaze = gaze()
        frame(gaze)
        _ = requests(gaze)
        report(.made(), age: 100)
        let state = state(gaze)
        XCTAssertEqual(Int64(state.eyes_ns), now - 100 * Self.ms + Self.toHostNs, "the time it came")
        report(.made(), age: 101)
        XCTAssertFalse(hasEyes(gaze))
        headset.gazeReport = nil
        XCTAssertFalse(hasEyes(gaze), "none came yet")
    }

    func testAClosedEyeIsOpennessZeroAndNoDirectionIsMadeUp() {
        let gaze = gaze()
        frame(gaze)
        _ = requests(gaze)
        report(.made(left: nil, closed: (true, nil)))
        let eyes = state(gaze).eyes
        XCTAssertEqual(Int32(eyes.valid), PUNKTFUNK_VR_EYE_RIGHT_GAZE | PUNKTFUNK_VR_EYE_LEFT_OPENNESS)
        XCTAssertEqual(eyes.openness.0, 0)
        XCTAssertEqual(vec3(eyes.gaze.0), .zero)
        XCTAssertEqual(vec3(eyes.gaze.1), Psvr2Gaze.made().right.direction)
        report(.made())
        XCTAssertEqual(state(gaze).eyes.openness.0, 1)
    }

    func testTheSwitchPicksTheEyeThatFeedsTheStates() {
        XCTAssertEqual([nil, "", "both", "Left", "left", "right", "combined"].map(VrGazeFrom.init(asked:)),
                       [.both, .both, .both, .both, .left, .right, .combined])
        let made = Psvr2Gaze.made(closed: (true, false))
        let (left, right, combined) = (made.left.direction, made.right.direction, made.combinedDirection)
        let rows: [(VrGazeFrom, [SIMD3<Float>?], [Float?])] = [
            (.both, [left, right], [0, 1]), (.left, [left, nil], [0, nil]), (.right, [nil, right], [nil, 1]),
            (.combined, [combined, combined], [0, 1]),
        ]
        for (from, directions, openness) in rows {
            let eyes = from.eyes(made, measuredNs: 9)
            XCTAssertEqual([eyes.leftGaze, eyes.rightGaze], directions, "\(from)")
            XCTAssertEqual([eyes.leftOpenness, eyes.rightOpenness], openness, "\(from)")
            XCTAssertEqual(eyes.measuredNs, 9)
        }
    }

    // MARK: The requests

    /// Each tenth of a second at which the headset was asked, from now on until `seconds` passed.
    private func asked(_ gaze: VrGaze, for seconds: Int, wanted: Bool = true) -> [Int] {
        var at: [Int] = [], count = events.all.count
        for tenth in 0..<seconds * 10 {
            frame(gaze, wanted: wanted)
            let asked = requests(gaze).count
            if asked != count { at.append(tenth) }
            count = asked
            pass(100)
        }
        return at
    }

    /// The first refusal of a row is logged, and the wait doubles up to 30 s.
    func testARefusedRequestGoesAgainEverLaterAndIsLoggedOnce() {
        let mark = "begin \(UUID().uuidString)"
        ClientLogRing.note(mark)
        headset.gazeRefusals = 7
        let gaze = gaze()
        XCTAssertEqual(asked(gaze, for: 100), [0, 10, 30, 70, 150, 310, 610, 910])
        XCTAssertEqual(Set(events.all), ["gaze on"])
        let log = { ClientLogRing.render(header: "").components(separatedBy: mark).last ?? "" }
        XCTAssertEqual(log().components(separatedBy: "switch vr gaze on: ").count - 1, 1, log())
        headset.gazeRefusals = 1
        defaults.set(false, forKey: DefaultsKey.vrShareGaze)
        XCTAssertEqual(asked(gaze, for: 5), [0, 10], "a new row waits a second again")
        XCTAssertEqual(log().components(separatedBy: "switch vr gaze off: ").count - 1, 1, log())
    }

    /// The headset of a player who took the answer back goes on reporting until it takes an "off".
    func testARefusedOffGoesAgainAfterASecond() {
        let gaze = gaze()
        frame(gaze)
        XCTAssertEqual(requests(gaze), ["gaze on"])
        headset.gazeRefusals = 1
        defaults.set(false, forKey: DefaultsKey.vrShareGaze)
        XCTAssertEqual(asked(gaze, for: 5), [0, 10])
        XCTAssertEqual(events.all, ["gaze on", "gaze off", "gaze off"])
    }

    /// The headset may have taken a request all the same.
    func testOffFollowsARefusedOn() {
        headset.gazeRefusals = 1
        let gaze = gaze()
        frame(gaze)
        XCTAssertEqual(requests(gaze), ["gaze on"])
        gaze.linkLost()
        queue.sync {}
        XCTAssertEqual(events.all, ["gaze on", "gaze off"])
    }

    /// Nobody gets a gaze any more, so the headset is told to stop, and is not asked again.
    func testALostGazeStreamSwitchesTheHeadsetOff() {
        let gaze = gaze()
        frame(gaze)
        XCTAssertEqual(requests(gaze), ["gaze on"])
        headset.gazeLost = true
        XCTAssertEqual(asked(gaze, for: 3), [0])
        XCTAssertEqual(asked(gaze, for: 2, wanted: false), [])
        XCTAssertEqual(asked(gaze, for: 3), [])
        XCTAssertEqual(events.all, ["gaze on", "gaze off"])
    }

    /// With the USB session over, nothing told the headset to stop.
    func testTheLogSaysOffOnlyWhenTheRequestWentOut() {
        for over in [false, true] {
            let mark = "begin \(UUID().uuidString)"
            ClientLogRing.note(mark)
            headset.gazeOver = false
            let gaze = gaze()
            frame(gaze)
            _ = requests(gaze)
            headset.gazeOver = over
            gaze.linkLost()
            gaze.end()
            let log = ClientLogRing.render(header: "").components(separatedBy: mark).last ?? ""
            XCTAssertTrue(log.contains("vr gaze on\n"), log)
            XCTAssertEqual(log.contains("vr gaze off"), !over, log)
        }
    }

    /// The headset's own gate. No USB session is open, so each request fails or is left out.
    func testTheHeadsetTakesNoReportBeforeOnOrAfterOff() throws {
        let real = try XCTUnwrap(Psvr2Headset())
        var report = Data(count: 328)
        report.replaceSubrange(0..<2, with: Data("GS".utf8))
        let gazeNs = { (ns: Int64) -> Int64? in
            report.withUnsafeBytes { real.take(gaze: $0, at: ns) }
            return real.gaze?.ns
        }
        XCTAssertNil(gazeNs(1))
        XCTAssertThrowsError(try real.setGaze(true)) { XCTAssertEqual($0 as? Psvr2Error, .notOpen) }
        XCTAssertNil(real.gaze)
        XCTAssertEqual(gazeNs(2), 2)
        XCTAssertFalse(try real.setGaze(false))
        XCTAssertNil(real.gaze)
        XCTAssertNil(gazeNs(3))
    }

    /// Two requests that take their full time would hold up the end for twice that. "Off" still goes
    /// out once the headset answers.
    func testTheEndWaitsForNoMoreThanOneRequest() {
        let gate = (asked: DispatchSemaphore(value: 0), answer: DispatchSemaphore(value: 0))
        headset.gazeGate = gate
        let gaze = gaze()
        frame(gaze)
        gaze.look()
        XCTAssertEqual(gate.asked.wait(timeout: .now() + 30), .success)
        gaze.linkLost()
        gaze.end()
        XCTAssertEqual(events.all, [], "the headset has answered neither yet")
        gate.answer.signal()
        gate.answer.signal()
        queue.sync {}
        XCTAssertEqual(events.all, ["gaze on", "gaze off"])
    }

    /// The end waits for "off", asks nothing after it and logs counts. No line and nothing printed
    /// holds a number of the gaze.
    func testTheEndSwitchesItOffAndLogsCountsAlone() {
        let mark = "begin \(UUID().uuidString)"
        ClientLogRing.note(mark)
        let made = Psvr2Gaze.made(left: SIMD3(0.123456, 0.234567, -0.964226))
        report(made)
        let gaze = gaze()
        frame(gaze)
        _ = requests(gaze)
        for i in 0..<25 {
            if i == 20 { report(.made(left: nil, right: nil)) }
            frame(gaze)
            _ = state(gaze)
            pass(100)
        }
        gaze.linkLost()
        gaze.end()
        XCTAssertEqual(events.all, ["gaze on", "gaze off"])
        VrGazeConsent.answer(true, defaults)
        frame(gaze)
        XCTAssertEqual(requests(gaze).count, 2)
        let log = ClientLogRing.render(header: "").components(separatedBy: mark).last ?? ""
        XCTAssertTrue(log.contains("vr gaze on_s=2 states=25 with_gaze=20"), log)
        let reading = VrGazeReading(gaze: made, ns: 7)
        var dumped = ""
        dump(reading, to: &dumped)
        for said in [log, "\(reading)", String(reflecting: reading), dumped] {
            for digits in ["123456", "234567", "964226"] { XCTAssertFalse(said.contains(digits)) }
        }
    }
}

extension Psvr2Gaze {
    /// A made gaze: no person's eye. `closed` for the left and the right eye, nil where the headset
    /// does not know.
    static func made(
        left: SIMD3<Float>? = SIMD3(0.6, 0, -0.8), right: SIMD3<Float>? = SIMD3(-0.6, 0, -0.8),
        combined: SIMD3<Float>? = SIMD3(0, 0, -1), closed: (left: Bool?, right: Bool?) = (false, false)
    ) -> Psvr2Gaze {
        let eye = { (direction: SIMD3<Float>?, closed: Bool?) -> Psvr2Eye in
            var eye = Psvr2Eye(PunktfunkPsvr2Eye())
            (eye.direction, eye.blink) = (direction, closed)
            return eye
        }
        return Psvr2Gaze(
            left: eye(left, closed.left), right: eye(right, closed.right), combinedDirection: combined,
            valid: true, timestampUs: 7)
    }
}
#endif
