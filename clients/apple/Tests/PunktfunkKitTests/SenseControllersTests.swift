// The Sense controllers of a VR stream, with fakes for the HID devices over the real core: which
// device is which hand, devices that come, go, stall and refuse, the calibration's retries, the
// reports told at once and the output reports at their times. No controller and no headset.

#if os(macOS)
import os
import PunktfunkCore
import XCTest
@testable import PunktfunkKit

final class SenseControllersTests: XCTestCase {
    private let ms: Int64 = 1_000_000
    private let openWaitsS = [0.05, 0.1]
    private static let free: [UInt8] = [5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    /// Resistance from the middle of the trigger's way.
    private static let stiff: [UInt8] = [0x21, 0xE0, 3, 0, 0, 0, 0, 0, 0, 0, 0]
    private let told = OSAllocatedUnfairLock(initialState: 0)
    private var pulse: UInt8 = 0
    /// When every report of a test arrives and every state is asked for, also the head's last
    /// report: a slow test is no silence.
    private let t = Int64(Psvr2Device.now())
    private var bus: FakeSenseBus!
    private var sense: SenseControllers!

    /// The head lies still: without a head there are no hands.
    private func stillTracker() throws -> Psvr2Tracker {
        let tracker = try XCTUnwrap(Psvr2Tracker())
        let still = try VrWrapperTests.still()
        let last = try XCTUnwrap(still.last { $0.stream == 1 || $0.stream == 2 }).ns
        let shift = t - last
        for (stream, ns, data) in still {
            switch stream {
            case 1: try tracker.feedMotion(data, arrivalNs: ns + shift)
            case 2: try tracker.feedPose(data, arrivalNs: ns + shift)
            default: continue
            }
        }
        return tracker
    }

    override func setUpWithError() throws {
        let tracker = try stillTracker()
        let bus = FakeSenseBus()
        self.bus = bus
        // No test here is slow enough for silence to move a hand: those below that test it make their own.
        sense = try XCTUnwrap(
            SenseControllers(tracker: tracker, openWaitsS: openWaitsS, silentS: 60, makeBus: { bus }))
        open()
        XCTAssertEqual(bus.started.wait(timeout: .now() + 60), .success)
    }

    override func tearDown() {
        sense.close()
        sense = nil
    }

    private func open() {
        let told = told
        sense.open(onReport: { told.withLock { $0 += 1 } })
    }

    /// The controllers the stream sends at `ns`, of `controllers` or else of the test's own.
    private func at(
        _ ns: Int64, of controllers: SenseControllers? = nil
    ) -> (left: PunktfunkVrController?, right: PunktfunkVrController?) {
        var s = PunktfunkVrState.empty
        (controllers ?? sense).add(to: &s, at: ns, toHostNs: 0)
        let has = { (bit: Int32) in Int32(s.present) & bit != 0 }
        return (has(PUNKTFUNK_VR_STATE_LEFT) ? s.left : nil, has(PUNKTFUNK_VR_STATE_RIGHT) ? s.right : nil)
    }

    private func edges(_ c: PunktfunkVrController) -> [UInt8] { withUnsafeBytes(of: c.edges) { [UInt8]($0) } }

    /// A new pulse at 160 Hz, or with no length only the effect.
    private func play(_ hand: SenseHand, amplitude: Float = 1, seconds: Double = 0, effect: [UInt8] = free) {
        pulse &+= 1
        var o = PunktfunkVrOutput.silence(hand)
        (o.pulse, o.frequency_hz, o.amplitude) = (pulse, 160, amplitude)
        o.remaining_us = UInt32(seconds * 1e6)
        withUnsafeMutableBytes(of: &o.trigger_effect) { $0.copyBytes(from: effect) }
        sense.play(o)
    }

    /// Its first report, and the one it gets for it: silence and a free trigger.
    private func wake(_ device: FakeSenseDevice) throws {
        device.report(at: t)
        try wait { device.sent.count == 1 }
        XCTAssertEqual(device.amplitudes, [0])
        XCTAssertEqual(device.effects, [Self.free])
    }

    private func wait(_ timeout: TimeInterval = 60, for condition: () -> Bool) throws {
        let end = Date() + timeout
        while !condition() {
            guard Date() < end else { throw VrTimeout() }
            Thread.sleep(forTimeInterval: 0.002)
        }
    }

    func testEachControllerIsTheHandOfItsProduct() throws {
        XCTAssertEqual(SenseHidBus.hands, [0x0E45: .left, 0x0E46: .right])
        let left = bus.connect(.left), right = bus.connect(.right)
        left.report(trigger: 51, at: t)
        right.report(trigger: 255, buttons: [0x20, 0x10, 0], at: t)
        let hands = at(t)
        XCTAssertEqual(try XCTUnwrap(hands.left).trigger, 0.2, accuracy: 1e-6)
        let r = try XCTUnwrap(hands.right)
        XCTAssertEqual([r.trigger, r.grip], [1, 1])
        XCTAssertEqual(edges(r), [0, 1, 0, 1, 0, 0, 0, 0], "grip and PS are down")
        XCTAssertEqual(Int32(r.model), PUNKTFUNK_VR_MODEL_PSVR2_SENSE)
        var state = PunktfunkVrState.empty
        sense.add(to: &state, at: t, toHostNs: 7)
        XCTAssertEqual(Int32(state.right_hand.tracking), PUNKTFUNK_VR_TRACKING_ROTATION_ONLY)
        XCTAssertEqual(state.right.reported_ns, r.reported_ns + 7)
    }

    /// Each report is told as it comes, with a press or without one. One that is broken, or of a
    /// controller that left, is not.
    func testEachReportIsToldAtOnce() throws {
        let left = bus.connect(.left), right = bus.connect(.right)
        let count = { self.told.withLock { $0 } }
        right.report(at: t)
        XCTAssertEqual(count(), 1)
        right.report(at: t)
        XCTAssertEqual(count(), 2, "nothing changed")
        left.report(trigger: 90, at: t)
        XCTAssertEqual(count(), 3)
        left.brokenReport(at: t)
        XCTAssertEqual(count(), 3)
        bus.disconnect(left)
        left.report(at: t)
        XCTAssertEqual(count(), 3)
    }

    func testACabledControllerGetsTheCablesReport() throws {
        let left = bus.connect(.left), right = bus.connect(.right)
        left.reportOnCable(at: t)
        right.report(at: t)
        try wait { left.sent.count == 1 && right.sent.count == 1 }
        XCTAssertEqual([left.sent[0].bytes.count, right.sent[0].bytes.count], [39, 78])
        XCTAssertEqual([left.sent[0].bytes[0], right.sent[0].bytes[0]], [0x02, 0x31])
    }

    func testASecondControllerOfAHandWaitsForTheFirstToLeave() throws {
        let first = bus.connect(.left), second = bus.connect(.left), third = bus.connect(.left)
        XCTAssertEqual([first.opens, second.opens, third.opens], [1, 0, 0])
        first.report(trigger: 255, at: t)
        bus.disconnect(second)
        bus.disconnect(first)
        XCTAssertEqual([second.opens, third.opens], [0, 1])
        try wait { first.closes == 1 }
        XCTAssertNil(at(t).left, "nothing of the first is left")
        third.report(trigger: 0, at: t)
        XCTAssertEqual(at(t).left?.trigger, 0)
        // A report of the first that was under way changes nothing.
        first.report(trigger: 255, at: t)
        XCTAssertEqual(at(t).left?.trigger, 0)
    }

    func testAControllerThatConnectsMidStreamJoins() throws {
        let left = bus.connect(.left)
        left.report(at: t)
        XCTAssertNil(at(t).right)
        let right = bus.connect(.right)
        XCTAssertNil(at(t).right, "connected, and nothing heard yet")
        right.report(at: t)
        left.report(at: t)
        let hands = at(t)
        XCTAssertNotNil(hands.left)
        XCTAssertNotNil(hands.right)
    }

    /// IOKit names a controller that is connected already while the bus starts, once, and no
    /// later callback repeats it: it has to be opened and its input sent like any other.
    func testAControllerThatIsConnectedBeforeTheStreamJoins() throws {
        let left = FakeSenseDevice(.left), right = FakeSenseDevice(.right)
        let early = FakeSenseBus(present: [left, right])
        let told = told
        let controllers = try XCTUnwrap(
            SenseControllers(tracker: try stillTracker(), openWaitsS: openWaitsS, makeBus: { early }))
        defer { controllers.close() }
        controllers.open(onReport: { told.withLock { $0 += 1 } })
        XCTAssertEqual(early.started.wait(timeout: .now() + 60), .success)
        early.settle()
        XCTAssertEqual([left.opens, right.opens], [1, 1], "both opened, with no callback after the start")
        left.report(trigger: 51, at: t)
        right.report(at: t)
        right.report(trigger: 255, buttons: [0x20, 0, 0], at: t)
        let hands = at(t, of: controllers)
        XCTAssertEqual(try XCTUnwrap(hands.left).trigger, 0.2, accuracy: 1e-6)
        XCTAssertEqual(try XCTUnwrap(hands.right).grip, 1)
        XCTAssertEqual(told.withLock { $0 }, 3)
        try wait { left.sent.count == 1 && right.sent.count == 1 }
    }

    /// Silence for 500 ms takes the one hand out of the pose; its next report brings it back.
    func testASilentControllerLeavesThePose() throws {
        let left = bus.connect(.left), right = bus.connect(.right)
        left.report(at: t - 495 * ms)
        right.report(at: t)
        XCTAssertNotNil(at(t).left)
        let later = at(t + 10 * ms)
        XCTAssertNil(later.left)
        XCTAssertNotNil(later.right)
        left.report(at: t + 10 * ms)
        XCTAssertNotNil(at(t + 10 * ms).left)
        XCTAssertEqual(left.opens, 1)
    }

    /// An empty battery takes the device away in the middle of an effect and of a press. Nothing more
    /// is sent to it. Its press ends, and what its hand plays goes on with the next controller,
    /// from that one's first report on.
    func testTheNextControllerTakesUpWhatTheHandPlays() throws {
        let dying = bus.connect(.right)
        try wake(dying)
        dying.report(trigger: 255, buttons: [0x20, 0, 0], at: t)
        play(.right, effect: Self.stiff)
        try wait { dying.effects == [Self.free, Self.stiff] }
        bus.disconnect(dying)
        XCTAssertNil(at(t).right)
        let back = bus.connect(.right)
        XCTAssertEqual(back.opens, 1)
        bus.settle()
        Thread.sleep(forTimeInterval: 0.05)
        XCTAssertEqual(back.sent.count, 0, "nothing says yet which report it takes")
        back.report(at: t)
        let c = try XCTUnwrap(at(t).right)
        XCTAssertEqual(c.trigger, 0)
        XCTAssertEqual(edges(c), [0, 2, 0, 0, 0, 0, 0, 0], "pressed, and let go of")
        try wait { back.sent.count == 1 }
        XCTAssertEqual(back.effects, [Self.stiff])
        XCTAssertEqual(back.sent[0].bytes[41], 0, "its reports are numbered from the start")
        XCTAssertEqual(dying.sent.count, 2)
    }

    /// The motor stops by itself and never before the pulse's end, whatever the other hand plays.
    func testAPulseLastsAsLongAsTheHostSays() throws {
        let left = bus.connect(.left), right = bus.connect(.right)
        try wake(left)
        try wake(right)
        let pulses: [(SenseHand, FakeSenseDevice, Float, Double)] = [(.left, left, 1, 0.4), (.right, right, 0.5, 0.2)]
        var ends: [UInt64] = []
        for (hand, device, amplitude, seconds) in pulses {
            ends.append(Psvr2Device.now() + UInt64(seconds * 1e9))
            // One that is over before its report could leave is dropped: then play another.
            while device.sent.count == 1 {
                play(hand, amplitude: amplitude, seconds: seconds)
                let end = Date() + seconds
                while Date() < end, device.sent.count == 1 { Thread.sleep(forTimeInterval: 0.002) }
            }
        }
        for (device, loud, end) in [(left, UInt8(255), ends[0]), (right, 127, ends[1])] {
            try wait { device.amplitudes.last == 0 }
            let stop = try XCTUnwrap(device.amplitudes.dropFirst().firstIndex(of: 0))
            XCTAssertEqual(Set(device.amplitudes[1..<stop]), [loud])
            XCTAssertGreaterThanOrEqual(device.sent[stop].ns, end)
        }
    }

    func testTheCloseStopsTheMotorsAndReleasesEveryDevice() throws {
        let left = bus.connect(.left), right = bus.connect(.right), spare = bus.connect(.right)
        try wake(left)
        play(.left, seconds: 10, effect: Self.stiff)
        try wait { left.effects.last == Self.stiff }
        bus.disconnect(spare)
        bus.disconnect(right)
        play(.right, seconds: 10, effect: Self.stiff)
        sense.close()
        try wait { left.closes == 1 && right.closes == 1 }
        bus.settle()
        XCTAssertEqual(left.log.suffix(2), ["send", "close"])
        XCTAssertEqual(left.amplitudes.last, 0)
        XCTAssertEqual(left.effects.last, Self.free)
        let sent = left.sent.count
        XCTAssertEqual([spare.opens, bus.stops], [0, 1])
        left.report(at: t)
        XCTAssertNil(at(t).left)
        sense.close()
        bus.settle()
        XCTAssertEqual([left.closes, bus.stops], [1, 1])
        // The host's last output can come after the close.
        play(.left, seconds: 10, effect: Self.stiff)
        // Opened again, it starts over with what is connected then, and nothing that played.
        open()
        try wake(bus.connect(.left))
        try wake(bus.connect(.right))
        XCTAssertNotNil(at(t).left)
        XCTAssertEqual(left.sent.count, sent)
    }

    /// A report that macOS refuses goes again as it is, and nothing follows it.
    func testARefusedReportGoesAgain() throws {
        let left = bus.connect(.left)
        try wake(left)
        play(.left, effect: Self.stiff)
        try wait { left.sent.count == 2 }
        left.refuse(1)
        play(.left)
        try wait { left.sent.count == 3 }
        XCTAssertEqual(left.effects, [Self.free, Self.stiff, Self.free])
        XCTAssertEqual(left.refused, [left.sent[2].bytes])
    }

    /// A refused report is dropped for a newer one, and never sent after it.
    func testARefusedReportNeverFollowsANewerOne() throws {
        let left = bus.connect(.left)
        try wake(left)
        left.refuse(1)
        play(.left, effect: Self.stiff)
        try wait { left.refused.count == 1 }
        play(.left)
        try wait { left.sent.count > 1 && left.effects.last == Self.free }
        Thread.sleep(forTimeInterval: SenseControllers.resendWaitsS[0] + 0.1)
        XCTAssertEqual(left.effects.last, Self.free)
    }

    /// The close says when the last report is out and the device closed, not before a write under
    /// way returns.
    func testTheCloseSaysWhenTheLastReportIsOut() throws {
        let left = bus.connect(.left)
        try wake(left)
        let write = DispatchSemaphore(value: 0)
        left.stallNextWrite(until: write)
        play(.left, effect: Self.stiff)
        try wait { left.log.last == "write" }
        let released = DispatchGroup()
        sense.close(in: released)
        XCTAssertEqual(released.wait(timeout: .now()), .timedOut, "the close itself is still to run")
        bus.settle()
        XCTAssertEqual(released.wait(timeout: .now()), .timedOut)
        XCTAssertEqual(left.closes, 0)
        write.signal()
        XCTAssertEqual(released.wait(timeout: .now() + 60), .success)
        XCTAssertEqual(left.log.suffix(3), ["send", "send", "close"])
        XCTAssertEqual(left.effects, [Self.free, Self.stiff, Self.free])
    }

    /// The report that frees the trigger goes again at the close too.
    func testARefusedLastReportGoesAgainBeforeTheDeviceCloses() throws {
        let left = bus.connect(.left)
        try wake(left)
        play(.left, effect: Self.stiff)
        try wait { left.sent.count == 2 }
        left.refuse(1)
        sense.close()
        try wait { left.closes == 1 }
        XCTAssertEqual(left.log.suffix(3), ["send", "send", "close"])
        XCTAssertEqual(left.effects, [Self.free, Self.stiff, Self.free])
    }

    /// The tries end for a controller that refuses every report. The close tries once more: what
    /// the controller refused last is all it has to be told. One that left is not tried again.
    func testTheTriesOfARefusedReportEnd() throws {
        let left = bus.connect(.left), gone = bus.connect(.right)
        for (device, hand) in [(left, SenseHand.left), (gone, .right)] {
            try wake(device)
            play(hand, effect: Self.stiff)
            try wait { device.sent.count == 2 }
            device.refuse(.max)
            play(hand)
        }
        let tries = 1 + SenseControllers.resendWaitsS.count
        try wait { left.refused.count == tries && gone.refused.count == tries }
        Thread.sleep(forTimeInterval: 0.3)
        XCTAssertEqual(left.refused.count, tries)
        bus.disconnect(gone)
        try wait { gone.closes == 1 }
        XCTAssertEqual(gone.refused.count, tries)

        let right = bus.connect(.right)
        try wake(right)
        play(.right, effect: Self.stiff)
        try wait { right.sent.count == 2 }
        right.refuse(.max)
        left.refuse(0)
        sense.close()
        try wait { left.closes == 1 && right.closes == 1 }
        XCTAssertEqual(left.effects, [Self.free, Self.stiff, Self.free])
        XCTAssertEqual(right.log.suffix(5), ["send", "send", "send", "send", "close"])
        XCTAssertEqual(right.refused.count, 4)
    }

    /// A controller that left is closed without a last report: no write to it has a time limit.
    func testAControllerThatLeftGetsNoLastReport() throws {
        let stall = DispatchSemaphore(value: 0)
        let device = FakeSenseDevice(.left, stall: stall)
        bus.connectLater(device)
        try wait { device.reads == 1 }
        device.report(at: t)
        play(.left, effect: Self.stiff)
        bus.disconnect(device)
        stall.signal()
        try wait { device.closes == 1 }
        XCTAssertEqual(device.sent.count, 0)
    }

    /// A controller that dies in the middle of a read holds up neither the stream nor its end,
    /// and goes back once the read returns. A call that waited for it would come back with it closed.
    func testNothingWaitsForAControllerThatStalls() throws {
        let stall = DispatchSemaphore(value: 0)
        let device = FakeSenseDevice(.left, stall: stall)
        bus.connectLater(device)
        try wait { device.reads == 1 }
        device.report(at: t)
        open()
        play(.left, effect: Self.stiff)
        XCTAssertNotNil(at(t).left)
        sense.close()
        XCTAssertEqual(device.closes, 0, "the read is still under way")
        stall.signal()
        try wait { device.closes == 1 }
        bus.settle()
        XCTAssertEqual(bus.stops, 1)
    }

    /// While one controller stalls in a read, the other is told what it plays and goes back.
    func testAStalledControllerDoesNotHoldUpTheOther() throws {
        let stall = DispatchSemaphore(value: 0)
        let stalled = FakeSenseDevice(.left, stall: stall), right = FakeSenseDevice(.right)
        bus.connectLater(stalled)
        try wait { stalled.reads == 1 }
        bus.connectLater(right)
        try wait { right.opens == 1 }
        bus.settle()
        stalled.report(at: t)
        try wake(right)
        play(.left, effect: Self.stiff)
        play(.right, effect: Self.stiff)
        try wait { right.effects == [Self.free, Self.stiff] }
        sense.close()
        try wait { right.closes == 1 }
        bus.settle()
        XCTAssertEqual([stalled.closes, bus.stops], [0, 1])
        stall.signal()
        try wait { stalled.closes == 1 }
        XCTAssertEqual(stalled.effects, [Self.free], "an effect that could not start is dropped")
    }

    /// The app that had the controllers quits: each refused open is tried again after its waits,
    /// and after those when a controller comes or goes. An open one is left alone.
    func testARefusedOpenIsTriedAgain() throws {
        let left = bus.connect(.left, refuses: 2)
        try wait { left.opens == 3 }
        bus.settle()
        left.report(at: t)
        XCTAssertNotNil(at(t).left)

        let right = bus.connect(.right, refuses: 4)
        try wait { right.opens == 3 }
        Thread.sleep(forTimeInterval: 0.3)
        XCTAssertEqual(right.opens, 3, "its waits are over")
        let spare = bus.connect(.left)
        try wait { right.opens == 5 }
        bus.settle()
        right.report(at: t)
        XCTAssertNotNil(at(t).right)
        XCTAssertEqual([left.opens, spare.opens], [3, 0])
    }

    func testAnOpenThatIsRefusedEndsWithTheStream() throws {
        let refused = bus.connect(.left, refuses: .max)
        sense.close()
        bus.settle()
        let opens = refused.opens
        Thread.sleep(forTimeInterval: 0.3)
        XCTAssertEqual(refused.opens, opens)
        XCTAssertEqual(refused.reads, 0)
        // The next stream finds its devices itself.
        open()
        bus.settle()
        _ = bus.connect(.right)
        XCTAssertEqual(refused.opens, opens)
    }

    func testADeviceThatDoesNotOpenLeavesTheHandFree() throws {
        _ = bus.connect(.left, refuses: .max)
        let other = bus.connect(.left)
        other.report(at: t)
        XCTAssertNotNil(at(t).left)
    }

    /// A waking controller refuses the calibration, and one half twice is no calibration: it is
    /// read again until both came, then no more. One that left is not read.
    func testTheCalibrationIsReadUntilBothHalvesCame() throws {
        let a = Self.calibration(part: 0x00), b = Self.calibration(part: 0x81)
        let waking = bus.connect(.right, halves: [nil, a, a, b, a])
        try wait { waking.reads == 5 }
        Thread.sleep(forTimeInterval: SenseControllers.calibrationWaitsS[2] + 0.2)
        XCTAssertEqual(waking.reads, 5)
        let gone = bus.connect(.left, halves: [nil])
        try wait { gone.reads > 0 }
        bus.disconnect(gone)
        try wait { gone.closes == 1 }
        let reads = gone.reads
        Thread.sleep(forTimeInterval: SenseControllers.calibrationWaitsS[2] + 0.2)
        XCTAssertEqual(gone.reads, reads)
    }

    /// Controllers that count `silentS` without a report as silence, on a bus of their own.
    private func quick(silentS: Double = 0.2) throws -> (SenseControllers, FakeSenseBus) {
        let bus = FakeSenseBus()
        let controllers = try XCTUnwrap(SenseControllers(
            tracker: try stillTracker(), openWaitsS: openWaitsS, silentS: silentS, makeBus: { bus }))
        controllers.open(onReport: {})
        XCTAssertEqual(bus.started.wait(timeout: .now() + 60), .success)
        return (controllers, bus)
    }

    /// macOS may not say that a controller went. When its hand comes again, the silent one gives
    /// way, and a removal of it that still comes changes nothing.
    func testASilentControllerGivesWayToANewOneOfItsHand() throws {
        let (controllers, bus) = try quick()
        defer { controllers.close() }
        let old = bus.connect(.left)
        old.report(trigger: 255, at: t)
        Thread.sleep(forTimeInterval: 0.25)
        let new = bus.connect(.left)
        XCTAssertEqual(new.opens, 1)
        try wait { old.closes == 1 }
        new.report(trigger: 0, at: t)
        XCTAssertEqual(at(t, of: controllers).left?.trigger, 0)
        bus.disconnect(old)
        bus.settle()
        XCTAssertEqual([old.closes, new.closes], [1, 0])
        new.report(trigger: 51, at: t)
        XCTAssertEqual(try XCTUnwrap(at(t, of: controllers).left).trigger, 0.2, accuracy: 1e-6)
        XCTAssertEqual(bus.live(.left), 1)
    }

    /// One that comes while the hand's controller reports waits, and takes the hand once that one
    /// leaves, or falls silent. Twelve reports in each silence: a stalled scheduler opens nothing.
    func testANewControllerWaitsWhileTheHandsOneReports() throws {
        let (controllers, bus) = try quick(silentS: 0.6)
        defer { controllers.close() }
        let first = bus.connect(.left), second = bus.connect(.left)
        XCTAssertEqual(second.opens, 0, "the first one opened just now")
        bus.disconnect(first)
        XCTAssertEqual(second.opens, 1)

        let third = bus.connect(.left)
        for _ in 0..<10 {
            second.report(at: t)
            Thread.sleep(forTimeInterval: 0.05)
            XCTAssertEqual(third.opens, 0)
        }
        second.report(at: t)
        let quiet = Date()
        try wait(5) { third.opens == 1 }
        XCTAssertGreaterThanOrEqual(Date().timeIntervalSince(quiet), 0.59)
        try wait { second.closes == 1 }
        third.report(trigger: 0, at: t)
        XCTAssertNotNil(at(t, of: controllers).left)
    }

    /// One that waited behind a reporting controller, and that macOS refuses once that one falls
    /// silent, is opened on a later try without another controller coming or going.
    func testAWaitingControllerRefusedAfterTheSilenceIsTriedAgain() throws {
        let (controllers, bus) = try quick(silentS: 0.6)
        defer { controllers.close() }
        let holder = bus.connect(.left)
        let waiting = bus.connect(.left, refuses: 1)
        for _ in 0..<5 {
            holder.report(at: t)
            Thread.sleep(forTimeInterval: 0.05)
        }
        XCTAssertEqual(waiting.opens, 0)
        try wait(5) { waiting.opens == 2 }
        try wait { holder.closes == 1 }
        bus.settle()
        waiting.report(trigger: 0, at: t)
        XCTAssertNotNil(at(t, of: controllers).left)
    }

    /// The same when the silent holder gives way to a controller that comes.
    func testANewControllerRefusedAfterTheSilenceIsTriedAgain() throws {
        let (controllers, bus) = try quick()
        defer { controllers.close() }
        let holder = bus.connect(.left)
        Thread.sleep(forTimeInterval: 0.25)
        let new = bus.connect(.left, refuses: 1)
        XCTAssertNoThrow(try wait { holder.closes == 1 }, "the silent holder was not closed")
        try wait(5) { new.opens == 2 }
        bus.settle()
        new.report(trigger: 0, at: t)
        XCTAssertNotNil(at(t, of: controllers).left)
    }

    /// Of two that wait, the newer takes the free hand. The older never displaces it, also not
    /// across a gap: it may be a device that went without a removal.
    func testAnOlderSpareNeverDisplacesALaterHolder() throws {
        let (controllers, bus) = try quick()
        defer { controllers.close() }
        let first = bus.connect(.left)
        let older = bus.connect(.left), newer = bus.connect(.left)
        bus.disconnect(first)
        XCTAssertEqual([older.opens, newer.opens], [0, 1])
        newer.report(at: t)
        Thread.sleep(forTimeInterval: 0.5)
        newer.report(trigger: 0, at: t)
        XCTAssertEqual([older.opens, newer.closes], [0, 0])
        XCTAssertNotNil(at(t, of: controllers).left)
    }

    /// The log lines since `begin` that hold `text`, without their time.
    private func logged(_ text: String, since begin: String) -> [String] {
        let all = ClientLogRing.render(header: "").components(separatedBy: begin)
        return all.last!.split(separator: "\n").filter { $0.contains(text) }.map { line in
            line.range(of: "sense controller").map { String(line[$0.lowerBound...]) } ?? String(line)
        }
    }

    private func begin() -> String {
        let begin = "begin \(UUID().uuidString)"
        ClientLogRing.note(begin)
        return begin
    }

    /// A silence that ends with the device still connected is logged with its length, and with how
    /// late the report that ends it was read. A damaged report ends none.
    func testTheLogHasEachSilenceThatEnds() throws {
        let (controllers, bus) = try quick(silentS: 0.5)
        defer { controllers.close() }
        let begin = begin(), again = "sense controller reports again"
        let left = bus.connect(.left), right = bus.connect(.right)
        // The first report comes long after the opening, and no report was before it.
        right.report(at: t + 5_000 * ms)
        left.report(at: t)
        left.report(at: t + 499 * ms, lateNs: 450 * ms)
        left.brokenReport(at: t + 1_200 * ms)
        XCTAssertEqual(logged(again, since: begin), [])
        left.report(at: t + 2_369 * ms, lateNs: 3 * ms)
        XCTAssertEqual(logged(again, since: begin), ["\(again) hand=left silent_ms=1870 late_ms=3"])
        left.report(at: t + 2_384 * ms)
        right.report(at: t + 5_500 * ms, lateNs: 498 * ms)
        XCTAssertEqual(logged(again, since: begin).dropFirst(), ["\(again) hand=right silent_ms=500 late_ms=498"])
        XCTAssertEqual([left.opens, left.closes], [1, 0])
    }

    /// A controller's end says how long it was there, how long it was silent before it went, its
    /// longest gap before that, and the longest that a report waited to be read.
    func testTheLogTellsHowAControllerWasBeforeItWent() throws {
        let begin = begin(), released = "sense controller released"
        let left = bus.connect(.left), right = bus.connect(.right)
        let now = Int64(Psvr2Device.now())
        for (at, lateNs) in [(-3_000, 2), (-2_985, 0), (-1_752, 41), (-1_700, 5)] as [(Int64, Int64)] {
            left.report(at: now + at * ms, lateNs: lateNs * ms)
        }
        left.brokenReport(at: now)
        for _ in 0..<2 { right.brokenReport(at: now) }
        Thread.sleep(forTimeInterval: 0.3)
        bus.disconnect(left)
        bus.disconnect(right)
        let line = { (text: String) in self.logged(released + text, since: begin).first }
        let (ofLeft, ofRight) = (" hand=left reports=4 refused=1 ", " hand=right reports=0 refused=2 ")
        try wait { line(ofLeft) != nil && line(ofRight) != nil }
        func number(_ name: String, _ line: String) throws -> Double {
            let word = try XCTUnwrap(line.split(separator: " ").first { $0.hasPrefix(name + "=") })
            return try XCTUnwrap(Double(word.dropFirst(name.count + 1)))
        }
        let l = try XCTUnwrap(line(ofLeft))
        XCTAssertTrue(l.hasSuffix(" longest_gap_ms=1233 late_ms=41"), l)
        // 60: a slow machine.
        XCTAssertTrue((0.3...60).contains(try number("lived_s", l)), l)
        XCTAssertTrue((2_000...61_700).contains(try number("silent_ms", l)), l)
        // One without a report that the core took was silent from its opening.
        let r = try XCTUnwrap(line(ofRight))
        XCTAssertTrue(r.hasSuffix(" longest_gap_ms=0 late_ms=0"), r)
        XCTAssertTrue((300...60_000).contains(try number("silent_ms", r)), r)
    }

    /// A controller that macOS refuses at each try is named once after the last, and again after the
    /// tries that a controller which comes or goes starts. One that waits for its hand is not named.
    func testTheLogNamesAControllerThatStaysClosed() throws {
        let begin = begin(), closed = "sense controller stays closed"
        _ = bus.connect(.left)
        _ = bus.connect(.left)
        let refused = bus.connect(.right, refuses: .max)
        try wait { logged(closed, since: begin).count == 1 }
        XCTAssertEqual(refused.opens, 3)
        XCTAssertEqual(logged(closed, since: begin), ["\(closed) hand=right tries=3: macOS refused each"])
        Thread.sleep(forTimeInterval: 0.3)
        XCTAssertEqual(logged(closed, since: begin).count, 1)
        bus.disconnect(bus.connect(.left))
        try wait { logged(closed, since: begin).count == 2 }
        XCTAssertEqual(logged(closed, since: begin).last, "\(closed) hand=right tries=3: macOS refused each")
    }

    /// A clear while a spare waits for its holder's silence: the look that was due opens nothing.
    func testAClearStopsTheWatchForSilence() {
        final class Heard { var ns = Int64(Psvr2Device.now()) }
        let queue = DispatchQueue(label: "hands"), heard = Heard()
        let hands = SenseHands(
            queue: queue, silentS: 0.1, take: { $0.open(onReport: { _, _, _ in }) },
            heardNs: { _ in heard.ns }, release: { _ in }, forget: { _ in })
        let holder = FakeSenseDevice(.left), waiting = FakeSenseDevice(.left)
        queue.sync {
            hands.found(holder)
            hands.found(waiting)
            hands.clear()
            heard.ns = 0
        }
        Thread.sleep(forTimeInterval: 0.3)
        queue.sync {}
        XCTAssertEqual([holder.opens, waiting.opens], [1, 0])
    }

    /// Controllers switched off and on again whose removals never come leave one device per hand,
    /// on the bus too.
    func testPowerCyclesInARowLeaveOneDevicePerHand() throws {
        let (controllers, bus) = try quick()
        defer { controllers.close() }
        var cycles: [FakeSenseDevice] = []
        for _ in 0..<5 {
            let device = bus.connect(.left)
            device.report(at: t)
            cycles.append(device)
            Thread.sleep(forTimeInterval: 0.25)
        }
        XCTAssertEqual(cycles.map(\.opens), [1, 1, 1, 1, 1])
        try wait { cycles.dropLast().allSatisfy { $0.closes == 1 } }
        XCTAssertEqual(cycles.last?.closes, 0)
        XCTAssertEqual(bus.live(.left), 1)
    }

    /// One half of a plausible calibration: 540°/s over 4420 counts, 1 g over 4080.
    static func calibration(part: UInt8) -> [UInt8] {
        var data = [UInt8](repeating: 0, count: 116)
        func put(_ at: Int, _ v: Int16) {
            data[at] = UInt8(truncatingIfNeeded: v)
            data[at + 1] = UInt8(truncatingIfNeeded: v >> 8)
        }
        for k in 0..<3 {
            put(k * 14, 4080)
            put(k * 14 + 6, -4080)
            put(0x2A + k * 14, 4420)
            put(0x30 + k * 14, -4420)
        }
        put(0x4E, 540)
        put(0x50, 540)
        let half = part == 0 ? data[..<58] : data[58...]
        let body: [UInt8] = [0x05, part] + half
        let crc = DualSenseHID.crc32(seed: 0xA3, body).littleEndian
        return body + withUnsafeBytes(of: crc) { [UInt8]($0) }
    }
}

/// Connects and disconnects fakes as IOKit's callbacks do, on the queue it was given. `present`
/// are connected already: `start` names them before it returns, as IOKit does.
final class FakeSenseBus: SenseBus {
    private var queue: DispatchQueue?
    private var found: ((SenseDevice) -> Void)?
    private var left: ((SenseDevice) -> Void)?
    private let present: [FakeSenseDevice]
    private(set) var stops = 0
    /// Connected, and neither disconnected nor forgotten. Touched on `queue`.
    private var connected: [FakeSenseDevice] = []
    let started = DispatchSemaphore(value: 0)

    init(present: [FakeSenseDevice] = []) { self.present = present }

    func start(on queue: DispatchQueue, found: @escaping (SenseDevice) -> Void,
               left: @escaping (SenseDevice) -> Void) {
        (self.queue, self.found, self.left) = (queue, found, left)
        present.forEach(found)
        started.signal()
    }

    func stop() {
        stops += 1
        (found, left) = (nil, nil)
    }

    func forget(_ device: SenseDevice) { connected.removeAll { $0 === device } }

    func live(_ hand: SenseHand) -> Int { queue?.sync { connected.filter { $0.hand == hand }.count } ?? 0 }

    func connect(_ hand: SenseHand, refuses: Int = 0, halves: [[UInt8]?] = []) -> FakeSenseDevice {
        let device = FakeSenseDevice(hand, refuses: refuses, halves: halves)
        queue?.sync {
            connected.append(device)
            found?(device)
        }
        return device
    }

    func connectLater(_ device: FakeSenseDevice) { queue?.async { self.found?(device) } }

    /// Also one it was told to forget: a removal that comes late.
    func disconnect(_ device: FakeSenseDevice) {
        queue?.sync {
            connected.removeAll { $0 === device }
            left?(device)
        }
    }

    /// Returns once everything queued before has run.
    func settle() { queue?.sync {} }
}

/// One controller lying still. It keeps `onReport` past its close, as a report under way does.
final class FakeSenseDevice: SenseDevice, @unchecked Sendable {
    struct Sent {
        let bytes: [UInt8]
        let ns: UInt64
    }

    let hand: SenseHand
    /// How many opens it refuses first.
    private let refuses: Int
    /// Holds the first read until signalled, or for a minute: a call that waits for it fails its
    /// test and does not hang it.
    private let stall: DispatchSemaphore?
    private let lock = NSLock()
    private var halves: [[UInt8]?]
    private var onReport: ((UnsafeRawBufferPointer, Int64, Int64) -> Void)?
    private var sequence: UInt32 = 0
    private var reports: [Sent] = []
    private var refusals: [[UInt8]] = []
    /// How many of the next output reports it refuses.
    private var refusing = 0
    /// Holds the next write until signalled, or for a minute.
    private var writeStall: DispatchSemaphore?
    private var calls: [String] = []

    init(_ hand: SenseHand, refuses: Int = 0, halves: [[UInt8]?] = [],
         stall: DispatchSemaphore? = nil) {
        (self.hand, self.refuses, self.halves, self.stall) = (hand, refuses, halves, stall)
    }

    private func note(_ call: String) { lock.withLock { calls.append(call) } }
    private func count(_ call: String) -> Int { log.filter { $0 == call }.count }
    var log: [String] { lock.withLock { calls } }
    var opens: Int { count("open") }
    var closes: Int { count("close") }
    var reads: Int { count("read") }
    /// The output reports it took, and those it refused.
    var sent: [Sent] { lock.withLock { reports } }
    var refused: [[UInt8]] { lock.withLock { refusals } }
    func refuse(_ count: Int) { lock.withLock { refusing = count } }
    func stallNextWrite(until signal: DispatchSemaphore) { lock.withLock { writeStall = signal } }
    var amplitudes: [UInt8] { sent.map { $0.bytes[5] } }
    var effects: [[UInt8]] { sent.map { [UInt8]($0.bytes[7..<18]) } }

    func open(onReport: @escaping (UnsafeRawBufferPointer, Int64, Int64) -> Void) -> Bool {
        note("open")
        if opens <= refuses { return false }
        self.onReport = onReport
        return true
    }

    func send(_ report: [UInt8]) -> Bool {
        if let stall = lock.withLock({ () -> DispatchSemaphore? in defer { writeStall = nil }; return writeStall }) {
            note("write")
            _ = stall.wait(timeout: .now() + 60)
        }
        return lock.withLock {
            calls.append("send")
            guard refusing == 0 else {
                refusing -= 1
                refusals.append(report)
                return false
            }
            reports.append(Sent(bytes: report, ns: Psvr2Device.now()))
            return true
        }
    }

    func feature(_ id: UInt8) -> [UInt8]? {
        note("read")
        if reads == 1 { _ = stall?.wait(timeout: .now() + 60) }
        return lock.withLock { halves.isEmpty ? nil : halves.removeFirst() }
    }

    func close() { note("close") }

    /// A Bluetooth report at rest, which macOS had `lateNs` before.
    func report(trigger: UInt8 = 0, buttons: [UInt8] = [0, 0, 0], at ns: Int64, lateNs: Int64 = 0) {
        sequence += 1
        var b = [UInt8](repeating: 0, count: 78)
        b[0] = 0x31
        b[2] = 128
        b[3] = 128
        b[4] = trigger
        b.replaceSubrange(9..<12, with: buttons)
        withUnsafeBytes(of: sequence.littleEndian) { b.replaceSubrange(13..<17, with: $0) }
        withUnsafeBytes(of: Int16(4080).littleEndian) { b.replaceSubrange(25..<27, with: $0) }
        withUnsafeBytes(of: (sequence * 45_000).littleEndian) { b.replaceSubrange(29..<33, with: $0) }
        withUnsafeBytes(of: DualSenseHID.crc32(seed: 0xA1, b[..<74]).littleEndian) {
            b.replaceSubrange(74..<78, with: $0)
        }
        b.withUnsafeBytes { onReport?($0, ns, lateNs) }
    }

    /// A Bluetooth report whose checksum does not fit.
    func brokenReport(at ns: Int64) {
        var b = [UInt8](repeating: 0, count: 78)
        b[0] = 0x31
        b.withUnsafeBytes { onReport?($0, ns, 0) }
    }

    /// The same on a cable: 64 bytes, without a checksum.
    func reportOnCable(at ns: Int64) {
        sequence += 1
        var b = [UInt8](repeating: 0, count: 64)
        b[0] = 0x01
        withUnsafeBytes(of: sequence.littleEndian) { b.replaceSubrange(12..<16, with: $0) }
        b.withUnsafeBytes { onReport?($0, ns, 0) }
    }
}
#endif
