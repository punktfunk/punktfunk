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
        XCTAssertFalse(question.contains("defaultAction"))
        XCTAssertNotNil(question.range(
            of: #"appleVrGazeDontShare\) \{ answer\(false\) \}\s+\.keyboardShortcut\(\.cancelAction\)"#,
            options: .regularExpression))
        let asked = try XCTUnwrap(launcher.range(of: "guard VrGazeConsent.isAsked() else"))
        let started = try XCTUnwrap(launcher.range(of: "VrStreamDriver.shared.start("))
        XCTAssertLessThan(asked.lowerBound, started.lowerBound)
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

    /// It goes again after a second. The headset may have taken one all the same, so "off" follows it.
    func testARefusedRequestGoesAgain() {
        headset.gazeRefusals = 2
        let gaze = gaze()
        for ask in 1...25 {
            frame(gaze)
            XCTAssertEqual(requests(gaze).count, ask <= 10 ? 1 : ask <= 20 ? 2 : 3)
            pass(100)
        }
        XCTAssertEqual(events.all, ["gaze on", "gaze on", "gaze on"])

        events.clear()
        headset.gazeRefusals = 1
        let other = self.gaze()
        frame(other)
        XCTAssertEqual(requests(other), ["gaze on"])
        other.linkLost()
        queue.sync {}
        XCTAssertEqual(events.all, ["gaze on", "gaze off"])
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
