// The motor of a spatial controller with a fake for Core Haptics: which steps play when an engine is slow,
// throws or is ended by the system, and that a close waits for none of it.

#if os(macOS)
import os
import XCTest
@testable import PunktfunkKit

final class SpatialMotorTests: XCTestCase {
    private let ms: Int64 = 1_000_000
    private let clock = OSAllocatedUnfairLock<Int64>(initialState: 1_000_000_000_000)
    private let haptics = FakeHaptics()
    private let queue = DispatchQueue(label: "spatial-motor-tests")
    private var motor: SpatialMotor!

    override func setUp() {
        let clock = clock, haptics = haptics
        motor = SpatialMotor(queue: queue, now: { clock.withLock { $0 } }, make: { try haptics.make($0) })
    }

    private func pass(_ time: Int64) { clock.withLock { $0 += time } }

    /// By its strength, which the log of the fake names. 100 ms long.
    private func pulse(_ strength: Float) -> SpatialPulses.Step {
        .start(SpatialVibration(intensity: strength, sharpness: 0.5, seconds: 0.1))
    }

    private func wait(line: UInt = #line, _ log: [String]) {
        let end = Date().addingTimeInterval(60)
        while haptics.log != log, haptics.log.count <= log.count, Date() < end { usleep(500) }
        XCTAssertEqual(haptics.log, log, line: line)
    }

    /// Plays `step` and waits until the motor has come to it.
    private func play(_ step: SpatialPulses.Step) {
        motor.play(step)
        queue.sync {}
    }

    func testAPulsePlaysAndANewOneTakesItsPlace() {
        play(pulse(1))
        play(pulse(2))
        play(.stop)
        play(.stop)
        wait(["made", "1.0", "end", "2.0", "end"])
    }

    func testAVibrationThatEndedIsNotStopped() {
        play(pulse(1))
        pass(100 * ms)
        haptics.set(.stopThrows)
        play(pulse(2))
        wait(["made", "1.0", "2.0"])
    }

    func testOnlyTheNewestStepWaitsForASlowEngine() {
        haptics.set(.isSlow)
        motor.play(pulse(1))
        wait(["made"])
        for n in 2...5 { motor.play(pulse(Float(n))) }
        haptics.set(nil)
        queue.sync {}
        wait(["made", "1.0", "end", "5.0"])
    }

    func testAnEngineThatIsRefusedWaitsLongerEachTime() {
        haptics.set(.makeThrows)
        for (waitMs, refusals) in [(Int64(0), 1), (499, 1), (1, 2), (999, 2), (1, 3), (2000, 4), (4000, 5), (3999, 5), (1, 6)] {
            pass(waitMs * ms)
            play(pulse(1))
            XCTAssertEqual(haptics.log.count, refusals, "after \(waitMs) ms more")
        }
        haptics.set(nil)
        pass(4000 * ms)
        play(pulse(1))
        XCTAssertEqual(haptics.log.suffix(2), ["made", "1.0"])
        // It played, so the waits begin anew.
        haptics.set(.startThrows)
        play(pulse(2))
        pass(500 * ms)
        haptics.set(nil)
        play(pulse(3))
        XCTAssertEqual(haptics.log.suffix(4), ["end", "stop", "made", "3.0"])
    }

    func testAVibrationThatCannotBeStoppedTakesItsEngineWithIt() {
        play(pulse(1))
        haptics.set(.stopThrows)
        play(.stop)
        wait(["made", "1.0", "stop"])
        play(pulse(2))
        wait(["made", "1.0", "stop"])
        pass(500 * ms)
        play(pulse(3))
        wait(["made", "1.0", "stop", "made", "3.0"])
    }

    func testAnEngineThatTheSystemEndedIsMadeAgainAtTheNextPulse() {
        play(pulse(1))
        let first = haptics.ended
        first?()
        play(pulse(2))
        wait(["made", "1.0", "made", "2.0"])
        first?()
        play(pulse(3))
        wait(["made", "1.0", "made", "2.0", "end", "3.0"])
    }

    func testAControllerWithoutAMotorPlaysNothing() {
        haptics.set(.isMissing)
        play(pulse(1))
        play(.stop)
        XCTAssertEqual(haptics.log, [])
    }

    func testCloseReturnsAtOnceAndIsDoneOnceTheMotorWasStopped() {
        haptics.set(.isSlow)
        motor.play(pulse(1))
        wait(["made"])
        motor.play(pulse(2))
        let released = DispatchGroup()
        motor.close(in: released)
        XCTAssertEqual(released.wait(timeout: .now() + 0.05), .timedOut, "the engine still starts")
        haptics.set(nil)
        XCTAssertEqual(released.wait(timeout: .now() + 60), .success)
        XCTAssertEqual(haptics.log, ["made", "1.0", "stop"], "and what waited is dropped")
        play(pulse(3))
        XCTAssertEqual(haptics.log, ["made", "1.0", "stop"], "nothing plays after it")
    }
}

/// Every engine's calls, in one log.
private final class FakeHaptics: @unchecked Sendable {
    enum Fault { case makeThrows, startThrows, stopThrows, isSlow, isMissing }
    private struct Refused: Error {}

    private final class Engine: SpatialEngine {
        let haptics: FakeHaptics
        init(_ haptics: FakeHaptics) { self.haptics = haptics }

        func start(_ vibration: SpatialVibration) throws {
            if haptics.has(.startThrows) { throw Refused() }
            haptics.add("\(vibration.intensity)")
        }

        func stopVibration() throws {
            if haptics.has(.stopThrows) { throw Refused() }
            haptics.add("end")
        }

        func stop() { haptics.add("stop") }
    }

    private let lock = NSLock()
    private var lines: [String] = []
    private var fault: Fault?
    private var newestEnded: (@Sendable () -> Void)?

    func make(_ ended: @escaping @Sendable () -> Void) throws -> SpatialEngine? {
        if has(.isMissing) { return nil }
        if has(.makeThrows) {
            add("refused")
            throw Refused()
        }
        lock.withLock { newestEnded = ended }
        add("made")
        let end = Date().addingTimeInterval(10)
        while has(.isSlow), Date() < end { usleep(500) }
        return Engine(self)
    }

    /// One at a time; nil ends it.
    func set(_ fault: Fault?) { lock.withLock { self.fault = fault } }
    func has(_ fault: Fault) -> Bool { lock.withLock { self.fault == fault } }
    func add(_ line: String) { lock.withLock { lines.append(line) } }
    var log: [String] { lock.withLock { lines } }
    /// What the newest engine calls when the system ends it.
    var ended: (@Sendable () -> Void)? { lock.withLock { newestEnded } }
}
#endif
