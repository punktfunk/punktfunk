// The decisions that stop a rebuild loop, driven with a synthetic clock.
//
// The loop's shape, for the plant-the-defect cases below: the voice-processing engine fails to
// start (~1.9 s spent trying), the fallback comes up, and its own HAL fallout retriggers the
// recovery ~0.6 s later — forever. Restore either defect (retry the failed topology, or keep the
// flat 0.5 s floor) and the session pays an audio gap every ~2.5 s for as long as it lives.

import XCTest

@testable import PunktfunkKit

final class AudioRebuildPolicyTests: XCTestCase {
    // MARK: - RebuildBackoff

    /// The first trigger of a session waits only the burst-coalescing debounce.
    func testFirstTriggerWaitsOnlyTheDebounce() {
        var backoff = RebuildBackoff()
        XCTAssertEqual(backoff.delay(now: 1000), RebuildBackoff.debounce)
    }

    /// One rebuild, then quiet: the next real device switch minutes later is answered at full
    /// responsiveness — the ladder must never make a HEALTHY recovery sluggish.
    func testAnIsolatedSwitchLongAfterTheLastRebuildResetsTheChain() {
        var backoff = RebuildBackoff()
        _ = backoff.delay(now: 1000)
        backoff.noteRebuild(at: 1000.2)
        // Chained once (a second switch soon after — legitimate, e.g. AirPods out then back in).
        _ = backoff.delay(now: 1001)
        backoff.noteRebuild(at: 1002)
        // Minutes of quiet, then a fresh switch: base debounce again, chain forgotten.
        XCTAssertEqual(backoff.delay(now: 1300), RebuildBackoff.debounce)
        XCTAssertEqual(backoff.chain, 0)
    }

    /// The looping recovery, against the real constants: a trigger 0.6 s after every rebuild, ten
    /// minutes long. The flat 0.5 s floor produced a rebuild every ~2.5 s — ~240 audio gaps.
    /// The ladder must cut that by an order of magnitude and settle at the floor cap.
    func testAChainedLoopBacksOffToTheFloorCap() {
        var backoff = RebuildBackoff()
        var now: TimeInterval = 0
        var rebuilds = 0
        var lastDelay: TimeInterval = 0
        let end: TimeInterval = 600
        while now < end {
            lastDelay = backoff.delay(now: now)
            now += lastDelay // the scheduled rebuild fires...
            backoff.noteRebuild(at: now)
            rebuilds += 1
            now += 0.6 // ...and its fallout retriggers the recovery 0.6 s later.
        }
        XCTAssertEqual(
            lastDelay, RebuildBackoff.floorCap - 0.6, accuracy: 0.01,
            "a persistent loop should settle at one rebuild per floorCap")
        XCTAssertLessThanOrEqual(
            rebuilds, 30,
            "\(rebuilds) rebuilds in 10 min — the ladder is not escalating (the shipped flat "
                + "floor produced ~240)")
        // And the loop's END must restore responsiveness: quiet, then a real switch.
        XCTAssertEqual(backoff.delay(now: now + 120), RebuildBackoff.debounce)
    }

    /// The ladder's exponent is clamped — a loop that runs for hours must neither overflow nor
    /// push the interval past the cap.
    func testTheFloorNeverExceedsTheCap() {
        var backoff = RebuildBackoff()
        var now: TimeInterval = 0
        for _ in 0..<1000 {
            let delay = backoff.delay(now: now)
            XCTAssertLessThanOrEqual(delay, RebuildBackoff.floorCap)
            now += delay
            backoff.noteRebuild(at: now)
            now += 0.1
        }
    }

    #if os(macOS)
    // MARK: - CombinedTopologyGate

    /// The loop's fuel: re-attempting the voice-processing start that just failed. Same input
    /// device ⇒ never again.
    func testAFailureLatchesForTheDeviceItFailedOn() {
        var gate = CombinedTopologyGate()
        XCTAssertTrue(gate.shouldTry(input: 42), "an unfailed gate must allow the attempt")
        gate.noteFailure(input: 42)
        XCTAssertFalse(gate.shouldTry(input: 42))
        XCTAssertFalse(gate.shouldTry(input: 42), "the latch must hold across rebuilds")
    }

    /// The failure is a property of the DEVICE: a different default input earns a fresh attempt,
    /// and its own failure latches again — one attempt per device change can never loop.
    func testADifferentInputDeviceEarnsOneFreshAttempt() {
        var gate = CombinedTopologyGate()
        gate.noteFailure(input: 42)
        XCTAssertTrue(gate.shouldTry(input: 7))
        gate.noteFailure(input: 7)
        XCTAssertFalse(gate.shouldTry(input: 7))
        // Back to the first device: the earlier failure may have been mid-transition — one fresh
        // attempt again, not a permanent ban.
        XCTAssertTrue(gate.shouldTry(input: 42))
    }

    /// A voice processor that starts and then stops itself, after every rebuild (#2569, a
    /// Scarlett 4i4: stops 0.1–3.4 s after each start). Unlatched, the session never plays.
    func testAVoiceProcessorThatKeepsDyingLatchesOnItsSecondChance() {
        typealias Gate = CombinedTopologyGate
        XCTAssertFalse(
            Gate.stoppedEngineFailed(stopped: true, devicesMoved: false, attempt: 0, chain: 0),
            "the first stop after a fresh start may be the hardware moving: one more try")
        XCTAssertTrue(
            Gate.stoppedEngineFailed(stopped: true, devicesMoved: false, attempt: 0, chain: 1),
            "stopped again within the chain window of the rebuild that started it")
        XCTAssertTrue(
            Gate.stoppedEngineFailed(stopped: true, devicesMoved: false, attempt: 1, chain: 0),
            "dead before the rebuild's own liveness check, then retried")
        XCTAssertFalse(
            Gate.stoppedEngineFailed(stopped: false, devicesMoved: false, attempt: 2, chain: 3),
            "a running engine, or none, is no voice-processing failure")
    }

    /// A USB headset unplugged: the output moves (rebuild 1), then the input moves and stops the
    /// engine rebuild 1 started (rebuild 2, chained). That is the hardware moving twice, not the
    /// processor failing: echo cancellation must survive it.
    func testAStopThatFollowsADeviceSwitchIsNoVoiceProcessingFailure() {
        XCTAssertFalse(CombinedTopologyGate.stoppedEngineFailed(
            stopped: true, devicesMoved: true, attempt: 0, chain: 1))
        XCTAssertFalse(CombinedTopologyGate.stoppedEngineFailed(
            stopped: true, devicesMoved: true, attempt: 1, chain: 0))
    }

    /// "No resolvable input device" is a real failure key too, distinct from "never failed".
    func testFailingWithNoInputDeviceLatchesForNoInputDevice() {
        var gate = CombinedTopologyGate()
        gate.noteFailure(input: nil)
        XCTAssertFalse(gate.shouldTry(input: nil))
        XCTAssertTrue(gate.shouldTry(input: 42), "a device appearing is a device change")
    }

    // MARK: - MicChannelWait

    /// The seconds a wait that began at 100 lasts, polled as `MicChannelWatch` does, on a mic that
    /// starts on `channels`. `switches` are its later channel counts and when each one lands.
    private func waited(
        builtIn: Bool, channels: Int, switches: [(at: TimeInterval, channels: Int)] = []
    ) -> TimeInterval {
        let wait = MicChannelWait(builtIn: builtIn)
        var now: TimeInterval = 100
        while true {
            let last = switches.last { $0.at <= now }
            guard let left = wait.remaining(
                now: now, began: 100, changedAt: last?.at, channels: last?.channels ?? channels)
            else { break }
            now += min(left, 0.05)
        }
        return now - 100
    }

    /// A built-in mic switches 0.1–0.65 s into the wait. A start before the switch, or right on
    /// it, is stopped by the engine's own reconfiguration up to 0.25 s later.
    func testABuiltInMicStartsOnlyAfterItsSwitchHasSettled() {
        for delay in [0.1, 0.4, 0.65] {
            let total = waited(builtIn: true, channels: 1, switches: [(100 + delay, 3)])
            XCTAssertGreaterThan(total, delay + 0.25, "started while the engine reconfigures")
            XCTAssertLessThan(total, delay + MicChannelWait.quiet + 0.06)
        }
    }

    /// A switch that landed while the engine was being built counts from when it landed.
    func testASwitchDuringTheBuildIsNotWaitedForAgain() {
        XCTAssertEqual(waited(builtIn: true, channels: 1, switches: [(99.5, 3)]), 0)
        XCTAssertEqual(
            waited(builtIn: true, channels: 1, switches: [(99.9, 3)]),
            MicChannelWait.quiet - 0.1, accuracy: 0.001)
    }

    /// Another voice processor lets go of the mic while ours is being engaged: the drop to one
    /// channel is not the switch to wait for, the return to the raw channels is.
    func testAMicReleasedDuringTheBuildWaitsForItsOwnSwitch() {
        let total = waited(builtIn: true, channels: 3, switches: [(99.9, 1), (100.5, 3)])
        XCTAssertEqual(total, 0.5 + MicChannelWait.quiet, accuracy: 0.06)
    }

    /// A built-in mic that never switches must not hold the session's audio back for good.
    func testABuiltInMicThatNeverSwitchesStartsAtTheDeadline() {
        XCTAssertEqual(
            waited(builtIn: true, channels: 1), MicChannelWait.appear, accuracy: 0.001)
    }

    /// An external mic, or a built-in one already on its raw channels, starts at once.
    func testAMicWithNoSwitchComingStartsAtOnce() {
        XCTAssertEqual(waited(builtIn: false, channels: 1), 0)
        XCTAssertEqual(waited(builtIn: true, channels: 3), 0)
    }

    /// An external mic that did switch during the build gets the same quiet stretch.
    func testAnExternalMicThatSwitchedSettlesToo() {
        XCTAssertEqual(
            waited(builtIn: false, channels: 2, switches: [(100, 1)]),
            MicChannelWait.quiet, accuracy: 0.001)
    }

    /// A mic whose channel count changes every 0.2 s for 5 s, from just before the wait, starts at
    /// the cap, not after the last change.
    func testAMicThatKeepsChangingStartsAtTheCap() {
        let flapping: [(at: TimeInterval, channels: Int)] = (0..<25).map { n in
            (at: 99.9 + Double(n) * 0.2, channels: n.isMultiple(of: 2) ? 1 : 3)
        }
        let cap = MicChannelWait.appear + MicChannelWait.quiet
        for builtIn in [true, false] {
            XCTAssertEqual(
                waited(builtIn: builtIn, channels: 3, switches: flapping), cap, accuracy: 0.001)
        }
    }
    #endif
}
