// The Sense controllers of a VR stream on a Vision Pro, with fakes for GameController and ARKit: which
// controller is which hand, controllers that come, leave and are refused, what a state holds, and
// where a pulse goes.

#if os(macOS)
import os
import PunktfunkCore
import simd
import XCTest
@testable import PunktfunkKit

final class SpatialControllersTests: XCTestCase {
    private let ms: Int64 = 1_000_000
    private let clock = OSAllocatedUnfairLock<Int64>(initialState: 1_000_000_000_000)
    private let told = OSAllocatedUnfairLock(initialState: 0)
    private var system: FakeSpatialSystem!
    private var spatial: SpatialControllers!

    override func setUp() {
        system = FakeSpatialSystem()
        let clock = clock
        spatial = SpatialControllers(
            system: system, retryWaitsS: [0.01, 0.01], now: { clock.withLock { $0 } })
        open()
    }

    override func tearDown() {
        close()
        spatial = nil
    }

    private func open() {
        let told = told
        spatial.open(onReport: { told.withLock { $0 += 1 } })
    }

    private func close() {
        let released = DispatchGroup()
        spatial.close(in: released)
        XCTAssertEqual(released.wait(timeout: .now() + 60), .success)
    }

    private func pass(_ time: Int64) { clock.withLock { $0 += time } }

    private func wait(line: UInt = #line, _ condition: () -> Bool) {
        let end = Date().addingTimeInterval(60)
        while !condition(), Date() < end { usleep(500) }
        XCTAssertTrue(condition(), line: line)
    }

    private func connect(_ hand: SenseHand?, refusals: Int = 0, answersSlowly: Bool = false) -> FakeSpatialDevice {
        let device = FakeSpatialDevice(hand, refusals: refusals)
        device.answersSlowly = answersSlowly
        system.connect(device)
        return device
    }

    /// Connected and taken.
    private func taken(_ hand: SenseHand, line: UInt = #line) -> FakeSpatialDevice {
        let device = connect(hand)
        wait(line: line) { device.isOpen }
        return device
    }

    private func state(at ns: Int64 = 0, toHostNs: Int64 = 0, complete: Bool = true) -> PunktfunkVrState {
        var s = PunktfunkVrState.empty
        if complete { s.present = UInt8(PUNKTFUNK_VR_STATE_COMPLETE) }
        spatial.add(to: &s, at: ns, toHostNs: toHostNs)
        return s
    }

    private func has(_ s: PunktfunkVrState, _ bit: Int32) -> Bool { s.present & UInt8(bit) != 0 }

    private func pulse(_ number: UInt8, _ hand: SenseHand, amplitude: Float = 0.5) -> PunktfunkVrOutput {
        var o = PunktfunkVrOutput.silence(hand)
        (o.pulse, o.amplitude, o.frequency_hz, o.remaining_us) = (number, amplitude, 120, 200_000)
        return o
    }

    private func vibration(_ seconds: Double) -> SpatialPulses.Step {
        .start(SpatialVibration(intensity: 0.5, sharpness: 0.5, seconds: seconds))
    }

    // MARK: A state

    func testNothingIsAddedWithoutAController() {
        XCTAssertEqual(state().present, UInt8(PUNKTFUNK_VR_STATE_COMPLETE))
    }

    func testInputsGoOutBeforeAnythingPlacesTheController() {
        let left = taken(.left)
        XCTAssertFalse(has(state(), PUNKTFUNK_VR_STATE_LEFT), "no input came yet")
        left.send(SpatialInputs(pressed: .trigger, trigger: 1))
        var s = state(toHostNs: 5)
        XCTAssertTrue(has(s, PUNKTFUNK_VR_STATE_LEFT))
        XCTAssertFalse(has(s, PUNKTFUNK_VR_STATE_LEFT_HAND))
        XCTAssertFalse(has(s, PUNKTFUNK_VR_STATE_RIGHT))
        XCTAssertEqual(s.left.trigger, 1)
        XCTAssertEqual(s.left.edges.0, 1)
        XCTAssertEqual(s.left.reported_ns, UInt64(clock.withLock { $0 } + 5))
        XCTAssertEqual(told.withLock { $0 }, 1)

        system.place(left, x: 1)
        s = state(at: 42)
        XCTAssertTrue(has(s, PUNKTFUNK_VR_STATE_LEFT_HAND))
        XCTAssertEqual(s.left_hand.position.0, 1)
        XCTAssertEqual(system.asked.last, 42, "the place at the state's moment")
    }

    func testEachControllerIsInItsOwnHand() {
        let right = taken(.right), left = taken(.left)
        right.send(SpatialInputs(trigger: 0.25))
        left.send(SpatialInputs(trigger: 0.75))
        system.place(right, x: 2)
        system.place(left, x: -2)
        let s = state()
        XCTAssertEqual([s.left.trigger, s.right.trigger], [0.75, 0.25])
        XCTAssertEqual([s.left_hand.position.0, s.right_hand.position.0], [-2, 2])
        XCTAssertEqual(s.present, 64 | 16 | 32 | 2 | 4)
    }

    func testAStateOfControllersAloneCarriesNoPose() {
        let left = taken(.left)
        left.send(SpatialInputs())
        system.place(left, x: 1)
        XCTAssertEqual(state(complete: false).present, UInt8(PUNKTFUNK_VR_STATE_LEFT))
        XCTAssertEqual(system.asked, [])
    }

    /// The host lets go of what a controller holds when its report is half a second old.
    func testAFingerThatHoldsStillGoesOnReporting() {
        let right = taken(.right)
        right.send(SpatialInputs(pressed: .grip))
        pass(3000 * ms)
        let s = state(toHostNs: 9)
        XCTAssertEqual(s.right.reported_ns, UInt64(clock.withLock { $0 } + 9))
        XCTAssertEqual(s.right.edges.1, 1)
    }

    func testATapBetweenTwoStatesShows() {
        let right = taken(.right)
        right.send(SpatialInputs(pressed: .lower))
        right.send(SpatialInputs())
        XCTAssertEqual(state().right.edges.5, 2)
        XCTAssertEqual(told.withLock { $0 }, 2)
    }

    func testTheLeftMenuButtonHeldOpensTheDashboardAndTheRightOneDoesNot() {
        let left = taken(.left), right = taken(.right)
        for device in [left, right] { device.send(SpatialInputs(pressed: .menu)) }
        pass(1000 * ms)
        let s = state()
        XCTAssertEqual([s.left.edges.3, s.left.edges.4], [1, 1])
        XCTAssertEqual([s.right.edges.3, s.right.edges.4], [0, 1])
    }

    func testTheRightStickMakesTheHoldTheDPadAndTheLeftOneDoesNot() {
        let left = taken(.left), right = taken(.right)
        left.send(SpatialInputs(pressed: .menu, stick: SIMD2(1, 0)))
        pass(1000 * ms)
        XCTAssertEqual(state().left.edges.3, 1, "the left stick is not asked")
        left.send(SpatialInputs())
        right.send(SpatialInputs(stick: SIMD2(1, 0)))
        left.send(SpatialInputs(pressed: .menu))
        pass(1000 * ms)
        XCTAssertEqual(state().left.edges.3, 2)
        left.send(SpatialInputs())
        right.send(SpatialInputs(pressed: .stick))
        left.send(SpatialInputs(pressed: .menu))
        pass(1000 * ms)
        XCTAssertEqual(state().left.edges.3, 2, "nor with the right stick pressed in")
        // A controller that leaves with its stick out or pressed takes that with it.
        left.send(SpatialInputs())
        right.send(SpatialInputs(pressed: .stick, stick: SIMD2(1, 0)))
        system.disconnect(right)
        wait { !right.isOpen }
        left.send(SpatialInputs(pressed: .menu))
        pass(1000 * ms)
        XCTAssertEqual(state().left.edges.3, 3)
    }

    func testAHoldGoesOnWhenTheRightControllerLeavesAtRestAndIsNoneWhenItLeavesPushed() {
        let left = taken(.left)
        for (stick, system) in [(SIMD2<Float>.zero, UInt8(1)), (SIMD2(1, 0), 2)] {
            let right = taken(.right)
            left.send(SpatialInputs(pressed: .menu))
            pass(400 * ms)
            right.send(SpatialInputs(stick: stick))
            self.system.disconnect(right)
            wait { !right.isOpen }
            pass(600 * ms)
            XCTAssertEqual(state().left.edges.3, system, "\(stick)")
            left.send(SpatialInputs())
        }
    }

    func testAPauseLetsGoOfEverythingAndStopsTheMotors() {
        let left = taken(.left), right = taken(.right)
        system.place(left, x: 1)
        left.send(SpatialInputs(pressed: [.menu, .trigger], touched: .stick, trigger: 1, charge: 0.5))
        right.send(SpatialInputs(pressed: .grip, stick: SIMD2(1, 0)))
        spatial.play(pulse(1, .right))
        wait { right.steps.count == 1 }
        pass(2000 * ms)
        spatial.pause()
        let s = state()
        XCTAssertEqual([s.left.edges.0, s.left.edges.4, s.right.edges.1], [2, 2, 2])
        XCTAssertEqual(s.left.edges.3, 0, "and presses no system button on the way")
        XCTAssertEqual([s.left.trigger, s.right.grip, s.right.stick.0], [0, 0, 0])
        XCTAssertEqual([s.left.touched, s.left.charge], [0, 50])
        XCTAssertTrue(has(s, PUNKTFUNK_VR_STATE_LEFT_HAND), "still tracked")
        wait { right.steps == [vibration(0.2), .stop] }

        left.send(SpatialInputs(pressed: .trigger, trigger: 1))
        spatial.play(pulse(2, .right))
        XCTAssertEqual([state().left.edges.0, UInt8(state().left.trigger)], [2, 0], "nothing goes out")
        spatial.resume()
        spatial.play(pulse(3, .right, amplitude: 1))
        wait { right.steps.count == 3 }
        XCTAssertEqual(right.steps[2], .start(SpatialVibration(intensity: 1, sharpness: 0.5, seconds: 0.2)))
        left.send(SpatialInputs(pressed: [.trigger, .grip], trigger: 1))
        XCTAssertEqual([state().left.edges.0, state().left.edges.1], [3, 1])
    }

    func testAPauseEndsTheHoldAndForgetsTheStick() {
        let left = taken(.left), right = taken(.right)
        left.send(SpatialInputs(pressed: .menu))
        right.send(SpatialInputs(stick: SIMD2(1, 0)))
        spatial.pause()
        spatial.resume()
        pass(5000 * ms)
        XCTAssertEqual(state().left.edges.3, 0)
        left.send(SpatialInputs(pressed: .menu))
        pass(1000 * ms)
        XCTAssertEqual(state().left.edges.3, 1)
    }

    // MARK: Controllers that come and leave

    func testAControllerThatLeavesIsGoneAndHoldsNothing() {
        let first = taken(.right)
        first.send(SpatialInputs(pressed: .trigger))
        system.disconnect(first)
        wait { !first.isOpen }
        XCTAssertEqual(state().present, UInt8(PUNKTFUNK_VR_STATE_COMPLETE))
        let reports = told.withLock { $0 }
        first.send(SpatialInputs(pressed: .grip))
        XCTAssertEqual(state().present, UInt8(PUNKTFUNK_VR_STATE_COMPLETE), "a late report of the one that left")
        XCTAssertEqual(told.withLock { $0 }, reports, "which sends no state either")
        let second = taken(.right)
        second.send(SpatialInputs())
        XCTAssertEqual(state().right.edges.0, 2, "the count goes on, and the trigger is up")
        XCTAssertEqual(state().right.edges.1, 0)
    }

    func testTheFirstControllerKeepsTheHandUntilItLeaves() {
        let first = taken(.left), second = connect(.left)
        let marker = taken(.right)
        first.send(SpatialInputs(trigger: 0.5))
        XCTAssertFalse(second.isOpen)
        XCTAssertEqual(state().left.trigger, 0.5)
        system.disconnect(first)
        wait { second.isOpen }
        XCTAssertTrue(marker.isOpen, "the other hand is not touched")
        XCTAssertEqual(marker.closes, 0)
    }

    func testAControllerNamedTwiceIsTakenOnce() {
        let left = taken(.left)
        system.connect(left)
        _ = taken(.right)
        XCTAssertEqual([left.opens, left.closes, left.handAsks], [1, 0, 1])
    }

    func testAControllerForNeitherHandIsLeftOut() {
        let stylus = connect(nil)
        wait { stylus.handAsks == 1 }
        _ = taken(.left)
        XCTAssertFalse(stylus.isOpen)
    }

    func testAControllerTheSystemDoesNotKnowYetIsAskedAgain() {
        let slow = connect(.left, refusals: 2)
        wait { slow.isOpen }
        XCTAssertEqual(slow.handAsks, 3)
        let lost = connect(.right, refusals: 100)
        wait { lost.handAsks == 3 }
        usleep(50_000)
        XCTAssertEqual(lost.handAsks, 3, "given up")
    }

    // MARK: The place in the room

    func testEachNewControllerIsPlacedWithTheOther() {
        let left = taken(.left)
        wait { self.system.follows == [[left.id]] }
        let right = taken(.right)
        wait { self.system.follows.count == 2 }
        XCTAssertEqual(system.follows.last, [left.id, right.id])
        system.disconnect(left)
        wait { !left.isOpen }
        let again = taken(.left)
        wait { self.system.follows.count == 3 }
        XCTAssertEqual(system.follows.last, [again.id, right.id], "and not when one left")
    }

    func testWhatComesDuringAStartIsPlacedAfterIt() {
        system.holds = true
        let left = taken(.left)
        wait { self.system.follows.count == 1 }
        let right = taken(.right)
        XCTAssertEqual(system.follows.count, 1)
        system.holds = false
        wait { self.system.follows.count == 2 }
        XCTAssertEqual(system.follows, [[left.id], [left.id, right.id]])
        XCTAssertFalse(system.overlapped)
    }

    func testAStartThatFailsIsTriedAgainAndThenAtTheNextController() {
        system.refusals = 100
        let left = taken(.left)
        wait { self.system.follows.count == 3 }
        usleep(50_000)
        XCTAssertEqual(system.follows.count, 3, "given up")
        left.send(SpatialInputs())
        XCTAssertTrue(has(state(), PUNKTFUNK_VR_STATE_LEFT), "its inputs do not need a place")
        system.refusals = 0
        let right = taken(.right)
        wait { self.system.follows.count == 4 }
        XCTAssertEqual(system.follows.last, [left.id, right.id])
    }

    func testAControllerThatComesDuringTheLastTryIsPlacedToo() {
        (system.refusals, system.heldStart) = (3, 3)
        let left = taken(.left)
        wait { self.system.follows.count == 3 }
        let right = taken(.right)
        system.heldStart = nil
        wait { self.system.follows.count == 4 }
        XCTAssertEqual(system.follows.last, [left.id, right.id])
    }

    func testATrackingThatStopsIsStartedAgain() {
        let left = taken(.left)
        wait { self.system.runs == 1 && self.system.isIdle }
        pass(10_000 * ms)
        spatial.trackAgain()
        wait { self.system.runs == 2 }
        XCTAssertEqual(system.follows, [[left.id], [left.id]])
    }

    /// As with a permission that the player refuses: each start ends at once.
    func testATrackingThatNeverHoldsIsGivenUpAndTriedAgainLater() {
        let left = taken(.left)
        for n in 1...3 {
            wait { self.system.runs == n && self.system.isIdle }
            spatial.trackAgain()
        }
        usleep(50_000)
        XCTAssertEqual(system.runs, 3, "two waits, so three starts")
        spatial.trackAgain()
        usleep(50_000)
        XCTAssertEqual(system.runs, 3)
        pass(10_000 * ms)
        spatial.trackAgain()
        wait { self.system.runs == 4 }
        XCTAssertEqual(system.follows.last, [left.id])
    }

    /// The player says yes just after the last try was refused.
    func testAPermissionStartsTheTriesAnew() {
        system.refusals = 4
        let left = taken(.left)
        wait { self.system.follows.count == 3 && self.system.isIdle }
        spatial.trackingAllowed()
        wait { self.system.follows.count == 5 }
        XCTAssertEqual(system.follows, Array(repeating: [left.id], count: 5))
    }

    /// The last try asked before the player said yes, and hears of its refusal afterwards.
    func testAPermissionDuringTheLastTryStartsTheTriesAnew() {
        (system.refusals, system.heldStart) = (3, 3)
        let left = taken(.left)
        wait { self.system.follows.count == 3 }
        spatial.trackingAllowed()
        // It is behind the call above on the class's queue, and asks for no start.
        let stylus = connect(nil)
        wait { stylus.handAsks == 1 }
        XCTAssertEqual(system.follows.count, 3)
        system.heldStart = nil
        wait { self.system.follows.count == 4 }
        XCTAssertEqual(system.follows.last, [left.id])
        XCTAssertFalse(system.overlapped)
    }

    func testAPermissionLeavesATrackingThatHolds() {
        let left = taken(.left)
        wait { self.system.runs == 1 && self.system.isIdle }
        spatial.trackingAllowed()
        let stylus = connect(nil)
        wait { stylus.handAsks == 1 }
        XCTAssertEqual(system.follows, [[left.id]])
    }

    /// A start that is refused can end its provider too, and the session tells of that.
    func testARefusalThatIsToldOfTwiceMakesNoMoreTries() {
        system.refusals = 100
        _ = taken(.left)
        wait { self.system.follows.count == 1 && self.system.isIdle }
        // Spread, so that a retry of each would find the start before it over.
        for _ in 1...5 {
            spatial.trackAgain()
            usleep(2000)
        }
        wait { self.system.follows.count == 3 }
        usleep(100_000)
        XCTAssertEqual(system.follows.count, 3)
    }

    func testATrackingThatStopsDuringEachStartIsGivenUp() {
        let spatial = spatial!
        system.onFollow = { spatial.trackAgain() }
        _ = taken(.left)
        wait { self.system.follows.count == 3 }
        usleep(100_000)
        XCTAssertEqual(system.follows.count, 3)
        system.onFollow = nil
    }

    func testATrackingThatStopsDuringItsStartIsStartedAfterIt() {
        system.holds = true
        _ = taken(.left)
        wait { self.system.follows.count == 1 }
        spatial.trackAgain()
        // It is behind the call above on the class's queue, and asks for no start.
        let stylus = connect(nil)
        wait { stylus.handAsks == 1 }
        XCTAssertEqual(system.follows.count, 1)
        system.holds = false
        wait { self.system.follows.count == 2 }
        XCTAssertFalse(system.overlapped)
    }

    // MARK: Pulses

    func testAPulseGoesToItsHandAndSilenceStopsIt() {
        let left = taken(.left), right = taken(.right)
        spatial.play(pulse(1, .right))
        spatial.play(pulse(1, .right))
        wait { !right.steps.isEmpty }
        spatial.play(pulse(1, .right, amplitude: 0))
        wait { right.steps.count == 2 }
        XCTAssertEqual(right.steps, [vibration(0.2), .stop])
        XCTAssertEqual(left.steps, [])
    }

    func testAControllerThatComesDuringAPulsePlaysTheRest() {
        spatial.play(pulse(1, .left))
        pass(150 * ms)
        let left = taken(.left)
        wait { left.steps == [vibration(0.05)] }
    }

    // MARK: Open and close

    func testCloseIsDoneOnceTheMotorsWereStopped() {
        let left = taken(.left)
        left.stopsSlowly = true
        let released = DispatchGroup()
        spatial.close(in: released)
        XCTAssertEqual(released.wait(timeout: .now() + 0.05), .timedOut)
        XCTAssertFalse(left.isOpen, "the controller is back before that")
        left.endStop()
        XCTAssertEqual(released.wait(timeout: .now() + 60), .success)
    }

    func testACloseWhileTheHandIsAskedTakesNothing() {
        let left = connect(.left, answersSlowly: true)
        wait { left.handAsks == 1 }
        close()
        left.answersSlowly = false
        open()
        let next = taken(.left)
        XCTAssertEqual([left.opens, next.opens], [0, 1])
    }

    func testACloseWhileAStartIsUnderWayStartsNothing() {
        system.holds = true
        _ = taken(.left)
        wait { self.system.follows.count == 1 }
        close()
        system.holds = false
        wait { self.system.isIdle }
        XCTAssertEqual(system.runs, 0)
        open()
        let next = taken(.left)
        wait { self.system.runs == 1 }
        XCTAssertEqual(system.follows.last, [next.id])
    }

    /// The start of the first open is over only once the second open lasts.
    func testAStartOfAnEarlierOpenStartsNothingInTheNextOne() {
        system.holds = true
        _ = taken(.left)
        wait { self.system.follows.count == 1 }
        close()
        open()
        let next = taken(.left)
        system.holds = false
        wait { self.system.runs == 1 && self.system.isIdle }
        XCTAssertEqual(system.follows.count, 2)
        XCTAssertEqual(system.follows.last, [next.id])
    }

    func testAControllerFoundForAnEarlierOpenIsNotTaken() {
        wait { self.system.starts == 1 }
        let found = system.found
        close()
        open()
        wait { self.system.starts == 2 }
        let old = FakeSpatialDevice(.left, refusals: 0), new = connect(.left)
        found?(old)
        wait { new.isOpen }
        found?(old)
        _ = taken(.right)
        XCTAssertEqual([old.handAsks, new.opens], [0, 1])
    }

    func testCloseGivesBothBackAndAnOpenTakesThemAgain() {
        let left = taken(.left), right = taken(.right)
        open()
        left.send(SpatialInputs(pressed: .grip))
        close()
        XCTAssertEqual([left.isOpen, right.isOpen], [false, false])
        XCTAssertEqual([left.opens, left.closes, system.starts, system.stops], [1, 1, 1, 1], "opened once")
        XCTAssertEqual(state().present, UInt8(PUNKTFUNK_VR_STATE_COMPLETE))
        close()
        XCTAssertEqual(system.stops, 1, "safe when not open")
        let asks = system.follows.count
        open()
        let next = taken(.left)
        next.send(SpatialInputs())
        XCTAssertEqual(state().left.edges.1, 2)
        wait { self.system.follows.count > asks }
        XCTAssertEqual(system.follows.last, [next.id], "a new start places them anew")
    }
}

private struct Refused: Error {}

final class FakeSpatialDevice: SpatialDevice, @unchecked Sendable {
    let id = UUID()
    private let made: SenseHand?
    private let lock = NSLock()
    private var refusals: Int
    private var onInputs: ((SpatialInputs) -> Void)?
    private var counts = (asks: 0, opens: 0, closes: 0)
    private var played: [SpatialPulses.Step] = []
    private var stopping: DispatchGroup?
    var answersSlowly: Bool {
        get { lock.withLock { isSlow } }
        set { lock.withLock { isSlow = newValue } }
    }
    private var isSlow = false
    /// Set before its close.
    var stopsSlowly = false

    init(_ hand: SenseHand?, refusals: Int) { (made, self.refusals) = (hand, refusals) }

    func hand() async throws -> SenseHand? {
        lock.withLock { counts.asks += 1 }
        while answersSlowly { try await Task.sleep(nanoseconds: 1_000_000) }
        return try lock.withLock {
            guard refusals == 0 else {
                refusals -= 1
                throw Refused()
            }
            return made
        }
    }

    func open(onInputs: @escaping @Sendable (SpatialInputs) -> Void) {
        lock.withLock { (self.onInputs, counts.opens) = (onInputs, counts.opens + 1) }
    }

    func play(_ step: SpatialPulses.Step) { lock.withLock { played.append(step) } }
    /// With `stopsSlowly` its motor is told to stop at `endStop`.
    func close(in released: DispatchGroup) {
        lock.withLock {
            counts.closes += 1
            guard stopsSlowly else { return }
            released.enter()
            stopping = released
        }
    }
    func endStop() { lock.withLock { stopping }?.leave() }

    /// Also after a close: a report can be under way.
    func send(_ inputs: SpatialInputs) { lock.withLock { onInputs }?(inputs) }

    var isOpen: Bool { lock.withLock { counts.opens > counts.closes } }
    var handAsks: Int { lock.withLock { counts.asks } }
    var opens: Int { lock.withLock { counts.opens } }
    var closes: Int { lock.withLock { counts.closes } }
    var steps: [SpatialPulses.Step] { lock.withLock { played } }
}

final class FakeSpatialSystem: SpatialSystem, @unchecked Sendable {
    private struct State {
        var found: ((SpatialDevice) -> Void)?
        var left: ((SpatialDevice) -> Void)?
        var starts = 0, stops = 0
        var follows: [[UUID]] = []
        /// The starts that got as far as the ARKit session.
        var runs = 0
        var running = 0, overlapped = false
        var holds = false, refusals = 0
        /// Runs within each start.
        var onFollow: (@Sendable () -> Void)?
        /// The number of the one start that is held.
        var heldStart: Int?
        var places: [UUID: Float] = [:]
        var asked: [Int64] = []
    }

    private let state = OSAllocatedUnfairLock(uncheckedState: State())

    func start(found: @escaping @Sendable (SpatialDevice) -> Void, left: @escaping @Sendable (SpatialDevice) -> Void) {
        state.withLockUnchecked { ($0.found, $0.left, $0.starts) = (found, left, $0.starts + 1) }
    }

    func stop() { state.withLockUnchecked { $0.stops += 1 } }

    /// Waits until the class has opened the bus.
    func connect(_ device: FakeSpatialDevice) {
        while starts == stops { usleep(500) }
        state.withLockUnchecked { $0.found }?(device)
    }

    func disconnect(_ device: FakeSpatialDevice) { state.withLockUnchecked { $0.left }?(device) }
    func place(_ device: FakeSpatialDevice, x: Float) { state.withLockUnchecked { $0.places[device.id] = x } }

    func follow(_ devices: [SpatialDevice], isWanted: @escaping @Sendable () -> Bool) async throws {
        let (number, refused) = state.withLockUnchecked { s -> (Int, Bool) in
            s.follows.append(devices.compactMap { ($0 as? FakeSpatialDevice)?.id })
            s.running += 1
            s.overlapped = s.overlapped || s.running > 1
            defer { s.refusals = max(0, s.refusals - 1) }
            return (s.follows.count, s.refusals > 0)
        }
        state.withLockUnchecked { $0.onFollow }?()
        while holds || heldStart == number { try await Task.sleep(nanoseconds: 1_000_000) }
        state.withLockUnchecked {
            $0.running -= 1
            if isWanted() { $0.runs += 1 }
        }
        if refused { throw Refused() }
    }

    func anchor(of device: SpatialDevice, at ns: Int64) -> SpatialAnchor? {
        state.withLockUnchecked { s in
            s.asked.append(ns)
            guard let device = device as? FakeSpatialDevice, let x = s.places[device.id] else { return nil }
            var place = matrix_identity_float4x4
            place.columns.3.x = x
            return SpatialAnchor(
                originFromController: place, controllerFromGrip: matrix_identity_float4x4,
                velocity: .zero, angularVelocity: .zero, tracking: .positionOrientationTracked)
        }
    }

    var starts: Int { state.withLockUnchecked { $0.starts } }
    var stops: Int { state.withLockUnchecked { $0.stops } }
    var found: ((SpatialDevice) -> Void)? { state.withLockUnchecked { $0.found } }
    var runs: Int { state.withLockUnchecked { $0.runs } }
    var isIdle: Bool { state.withLockUnchecked { $0.running == 0 } }
    var follows: [[UUID]] { state.withLockUnchecked { $0.follows } }
    var asked: [Int64] { state.withLockUnchecked { $0.asked } }
    var overlapped: Bool { state.withLockUnchecked { $0.overlapped } }
    var holds: Bool {
        get { state.withLockUnchecked { $0.holds } }
        set { state.withLockUnchecked { $0.holds = newValue } }
    }
    var onFollow: (@Sendable () -> Void)? {
        get { state.withLockUnchecked { $0.onFollow } }
        set { state.withLockUnchecked { $0.onFollow = newValue } }
    }
    var heldStart: Int? {
        get { state.withLockUnchecked { $0.heldStart } }
        set { state.withLockUnchecked { $0.heldStart = newValue } }
    }
    var refusals: Int {
        get { state.withLockUnchecked { $0.refusals } }
        set { state.withLockUnchecked { $0.refusals = newValue } }
    }
}
#endif
