// Psvr2Device without a headset: the closed request list, the read gate, the gaze re-arm clock.
// `PUNKTFUNK_PSVR2_SECONDS=60 swift test --filter Psvr2DeviceTests` also reads a plugged-in
// headset for that long, checks the session wiring on it, and prints what arrived.

#if os(macOS)

import IOKit
import IOKit.usb
import XCTest
@testable import PunktfunkKit

final class Psvr2DeviceTests: XCTestCase {
    private func fields(_ r: IOUSBDeviceRequest) -> [Int] {
        [Int(r.bmRequestType), Int(r.bRequest), Int(r.wValue), Int(r.wIndex), Int(r.wLength)]
    }

    func testRequestTable() throws {
        let brightness: [UInt8] = [0x12, 0, 1, 0, 1, 0, 0, 0, 31]
        let camera: [UInt8] = [0x0B, 0, 1, 0, 8, 0, 0, 0, 1, 0, 0, 0, 4, 0, 0, 0]
        let rows: [(Psvr2Request, [Int], [UInt8])] = [
            (.gazeOn, [0x42, 0x09, 0x0C, 0, 8], [0x0C, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]),
            (.gazeOff, [0x42, 0x09, 0x0C, 0, 8], [0x0C, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00]),
            (.brightness(packet: brightness), [0x42, 0x09, 0x12, 0, 9], brightness),
            (.cameraMode(packet: camera), [0x42, 0x09, 0x0B, 0, 16], camera),
            (.lensCalibration, [0xC2, 0x01, 0x8F, 0, 264], [UInt8](repeating: 0, count: 264)),
        ]
        for (request, setup, data) in rows {
            let t = try request.transfer()
            XCTAssertEqual(fields(t.setup), setup, "\(request)")
            XCTAssertEqual(t.data, data, "\(request)")
        }
    }

    func testOnlyTheLensCalibrationIsAGet() throws {
        let all: [Psvr2Request] = [
            .gazeOn, .gazeOff, .brightness(packet: [0x12, 0, 1, 0, 1, 0, 0, 0, 0]),
            .cameraMode(packet: [0x0B, 0, 1, 0, 8, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]), .lensCalibration,
        ]
        XCTAssertEqual(Set(all.map(\.report)), [0x0C, 0x12, 0x0B, 0x8F])
        let gets = try all.filter { try $0.transfer().setup.bmRequestType & 0x80 != 0 }
        XCTAssertEqual(gets, [.lensCalibration])
    }

    func testPacketMustBeItsCasesShape() {
        let bad: [(Psvr2Request, String)] = [
            (.brightness(packet: [0x0C, 0, 1, 0, 1, 0, 0, 0, 31]), "report 0xc in a 0x12 request"),
            (.brightness(packet: [0x12, 0, 0xFF, 0xFF, 1, 0, 0, 0, 31]), "sub-command 65535, not 1"),
            (.brightness(packet: [0x12, 0, 0, 0, 1, 0, 0, 0, 31]), "sub-command 0, not 1"),
            (.brightness(packet: [0x12, 0, 1, 0, 2, 0, 0, 0, 31]), "length field 2, not 1"),
            (.brightness(packet: [0x12, 0, 1, 0, 1, 0, 0, 0, 32]), "brightness 32, not 0 to 31"),
            (.brightness(packet: [0x12, 0, 1, 0, 0, 0, 0, 0]), "length 8, not 9"),
            (.cameraMode(packet: [0x0B, 0, 1, 0, 8, 0, 0, 0, 2, 0, 0, 0, 4, 0, 0, 0]), "camera word 2, not 1"),
            (.cameraMode(packet: [0x0B, 0, 1]), "length 3, not 16"),
        ]
        for (request, why) in bad {
            XCTAssertThrowsError(try request.transfer()) { error in
                XCTAssertEqual(error as? Psvr2Error, .badPacket(why))
            }
        }
    }

    func testTheOtherStreamsStartAtTheFirstMotionReport() {
        var gate = Psvr2ReadGate()
        XCTAssertEqual(gate.completed(.motion, status: kIOReturnSuccess, count: 0, capacity: 1024),
                       .deliver(count: 0, startOthers: false), "an empty read holds no motion sample")
        XCTAssertEqual(gate.completed(.motion, status: kIOReturnSuccess, count: 128, capacity: 1024),
                       .deliver(count: 128, startOthers: true))
        XCTAssertEqual(gate.completed(.motion, status: kIOReturnSuccess, count: 128, capacity: 1024),
                       .deliver(count: 128, startOthers: false))
        XCTAssertEqual(gate.completed(.pose, status: kIOReturnSuccess, count: 512, capacity: 1024),
                       .deliver(count: 512, startOthers: false))
    }

    func testAGoneDeviceEndsAsUnpluggedOnceAndNothingFollows() {
        for status in [kIOReturnAborted, kIOReturnNoDevice, kIOReturnNotResponding, kIOReturnOffline] {
            var gate = Psvr2ReadGate()
            XCTAssertEqual(gate.completed(.pose, status: status, count: 0, capacity: 1024), .fail(.unplugged))
        }
        var gate = Psvr2ReadGate()
        XCTAssertTrue(gate.end())
        XCTAssertFalse(gate.end())
        XCTAssertEqual(gate.completed(.motion, status: kIOReturnSuccess, count: 64, capacity: 1024), .drop)
        XCTAssertEqual(gate.completed(.gaze, status: kIOReturnAborted, count: 0, capacity: 1024), .drop)
    }

    func testAnOtherErrorNamesItself() {
        var gate = Psvr2ReadGate()
        guard case .fail(.io(let line)) = gate.completed(.gaze, status: kIOReturnOverrun, count: 0, capacity: 1024)
        else { return XCTFail("an overrun must end the session") }
        XCTAssertTrue(line.hasPrefix("read psvr2 gaze stream: (iokit/common) "), line)
        XCTAssertTrue(line.hasSuffix(" (0xe00002e8)"), line)
    }

    func testALengthPastTheBufferIsRefused() {
        var gate = Psvr2ReadGate()
        XCTAssertEqual(gate.completed(.gaze, status: kIOReturnSuccess, count: 1025, capacity: 1024),
                       .fail(.io("read psvr2 gaze stream: 1025 bytes into 1024")))
        XCTAssertEqual(gate.completed(.gaze, status: kIOReturnSuccess, count: -1, capacity: 1024),
                       .fail(.io("read psvr2 gaze stream: -1 bytes into 1024")))
    }

    func testGazeRearmAfterHalfASecondOfSilence() {
        let ms: UInt64 = 1_000_000
        var rearm = Psvr2GazeRearm()
        XCTAssertFalse(rearm.due(at: 10_000 * ms), "not wanted yet")
        rearm.want(at: 1000 * ms)
        XCTAssertFalse(rearm.due(at: 1499 * ms))
        rearm.heard(at: 1400 * ms)
        XCTAssertFalse(rearm.due(at: 1899 * ms))
        XCTAssertTrue(rearm.due(at: 1900 * ms))
        XCTAssertFalse(rearm.due(at: 2399 * ms), "the SET counts as heard")
        XCTAssertTrue(rearm.due(at: 2400 * ms))
        rearm.heard(at: 2300 * ms)
        XCTAssertFalse(rearm.due(at: 2800 * ms), "an older report does not move the clock back")
        rearm.stop()
        XCTAssertFalse(rearm.due(at: 10_000 * ms), "stopped")
    }

    /// `open` runs this before it claims an interface; only the list's shape is tested, so no
    /// headset on this Mac is touched.
    func testAStreamListMustStartWithMotionAndNameEachOnce() throws {
        try Psvr2Device.Stream.check(Psvr2Device.Stream.session)
        try Psvr2Device.Stream.check([.motion, .pose, .lights, .calibration, .pictures])
        for wrong: [Psvr2Device.Stream] in [[], [.pose], [.pose, .motion], [.motion, .lights, .lights], [.motion, .motion]] {
            XCTAssertThrowsError(try Psvr2Device.Stream.check(wrong), "\(wrong)")
        }
    }

    /// With `onLost` each stream for the hands fails alone. The motion stream and an unplug
    /// end the session whichever stream says so.
    func testAStreamForTheHandsFailsAlone() throws {
        let all = Psvr2Device.Stream.session + Psvr2Device.Stream.hands
        try Psvr2Device.Stream.check(all)
        XCTAssertEqual(all, [.motion, .pose, .gaze, .lights, .calibration, .pictures])
        for stream in Psvr2Device.Stream.hands {
            XCTAssertTrue(Psvr2ReadGate.failsAlone(stream, .io("read")))
            XCTAssertFalse(Psvr2ReadGate.failsAlone(stream, .unplugged))
        }
        XCTAssertFalse(Psvr2ReadGate.failsAlone(.motion, .io("read")))
    }

    /// A session whose light reads do not start, or are not queued again, goes on without them. Without
    /// `onLost`, and for the motion stream, it ends.
    func testASessionGoesOnWithoutAStreamForTheHands() throws {
        final class Reads {
            var queued: [(IOReturn, Int) -> Void] = [], fails = false
            func finish() { queued.removeFirst()(kIOReturnSuccess, 4) }
        }
        for (atStart, alone, fails) in [
            (true, true, Psvr2Device.Stream.lights), (false, true, .lights), (true, false, .lights),
            (false, false, .lights), (false, true, .motion),
        ] {
            let what = "\(fails) at start \(atStart), alone \(alone)"
            var read: [Psvr2Device.Stream] = [], lost: [Psvr2Device.Stream] = [], ended = 0
            let session = Psvr2Device.Session(
                queue: DispatchQueue(label: "psvr2"), streams: [.motion, .lights],
                onReport: { stream, _, _ in read.append(stream) },
                onLost: alone ? { stream, _ in lost.append(stream) } : nil, onEnd: { _ in ended += 1 })
            let reads = [Psvr2Device.Stream.motion: Reads(), .lights: Reads()]
            for stream in session.streams {
                let reads = reads[stream]!
                session.reads.append(.init(buffer: { NSMutableData(length: $0)! }, queue: { _, done in
                    if reads.fails { throw Psvr2Error.io("stalled") }
                    reads.queued.append(done)
                }))
            }
            let motion = reads[.motion]!, lights = reads[.lights]!
            try session.start(.motion)
            lights.fails = atStart
            motion.finish()
            if !atStart {
                reads[fails]!.fails = true
                reads[fails]!.finish()
            }
            let goesOn = alone && fails == .lights
            XCTAssertEqual(lost, goesOn ? [.lights] : [], what)
            XCTAssertEqual(ended, goesOn ? 0 : 1, what)
            read = []
            if !lights.queued.isEmpty { lights.finish() }
            motion.finish()
            XCTAssertEqual(read, goesOn ? [.motion] : [], what)
        }
    }

    /// Gaze waits for its switch. It stands before the cameras' streams in the list, which don't.
    func testTheFirstMotionReportStartsEveryStreamButGaze() throws {
        let streams = Psvr2Device.Stream.session + Psvr2Device.Stream.hands
        let session = Psvr2Device.Session(
            queue: DispatchQueue(label: "psvr2"), streams: streams, onReport: { _, _, _ in }, onLost: nil,
            onEnd: { _ in })
        var queued: [Psvr2Device.Stream: [(IOReturn, Int) -> Void]] = [:]
        session.reads = streams.map { stream in
            .init(buffer: { NSMutableData(length: $0)! }) { _, done in queued[stream, default: []].append(done) }
        }
        try session.start(.motion)
        XCTAssertEqual(queued.mapValues(\.count), [.motion: 4])
        let first = try XCTUnwrap(queued[.motion]?.removeFirst())
        first(kIOReturnSuccess, 4)
        XCTAssertEqual(queued.mapValues(\.count),
                       [.motion: 4, .pose: 4, .lights: 4, .calibration: 4, .pictures: 4])
        session.end(nil)
    }

    /// The reads of a session's gaze stream that wait for a report.
    private final class GazeReads {
        var queued: [(buffer: NSMutableData, done: (IOReturn, Int) -> Void)] = []
        var fails = false
        /// The buffer of each read under way, none twice.
        var slots: Set<ObjectIdentifier> { Set(queued.map { ObjectIdentifier($0.buffer) }) }
        /// A report comes to the read that waits longest.
        func report() { queued.removeFirst().done(kIOReturnSuccess, 4) }
        func fail(_ status: IOReturn) { queued.removeFirst().done(status, 0) }
    }

    /// A device with a session that has heard of motion. `sent` gets each control request, with the
    /// number of gaze reads under way then.
    private func gazeDevice(
        _ reads: GazeReads, onReport: @escaping (Psvr2Device.Stream) -> Void = { _ in },
        onLost: @escaping (Psvr2Device.Stream) -> Void = { _ in }, onEnd: @escaping () -> Void = {},
        sent: @escaping ([UInt8], Int) -> Void
    ) throws -> (Psvr2Device, motion: () -> Void) {
        let session = Psvr2Device.Session(
            queue: DispatchQueue(label: "psvr2"), streams: [.motion, .gaze],
            onReport: { stream, _, _ in onReport(stream) }, onLost: { stream, _ in onLost(stream) },
            onEnd: { _ in onEnd() })
        var motion: [(IOReturn, Int) -> Void] = []
        let buffer = { (n: Int) in NSMutableData(length: n)! }
        session.reads = [
            .init(buffer: buffer) { _, done in motion.append(done) },
            .init(buffer: buffer) {
                if reads.fails { throw Psvr2Error.io("stalled") }
                reads.queued.append(($0, $1))
            },
        ]
        session.control = { _, data in
            sent([UInt8](data as Data), reads.queued.count)
            return data.length
        }
        try session.start(.motion)
        let device = Psvr2Device { _ in }
        device.sessionObject = session
        return (device, { motion.removeFirst()(kIOReturnSuccess, 4) })
    }

    /// Nobody's eyes are read before gaze is switched on or after it is switched off. The reads wait
    /// already when the headset is asked, and one that outlasted a pause is not queued twice.
    func testGazeIsReadBetweenOnAndOffAlone() throws {
        let reads = GazeReads()
        var sent: [(packet: UInt8, reads: Int)] = [], reports: [Psvr2Device.Stream] = []
        let (device, motion) = try gazeDevice(reads, onReport: { reports.append($0) }) { sent.append(($0[2], $1)) }
        for _ in 0..<8 { motion() }
        XCTAssertEqual(reads.queued.count, 0, "nobody switched gaze on")
        XCTAssertEqual(reports, Array(repeating: .motion, count: 8))
        reports = []

        try device.send(.gazeOn)
        XCTAssertEqual(sent.map(\.reads), [4], "before the request")
        reads.report()
        XCTAssertEqual(reports, [], "it may have waited in the headset")
        reads.report()
        XCTAssertEqual(reports, [.gaze])
        XCTAssertEqual(reads.slots.count, 4)

        XCTAssertTrue(try device.gazeOff())
        reads.report()
        XCTAssertEqual(reads.queued.count, 3, "not queued again")
        XCTAssertEqual(reports, [.gaze])

        try device.send(.gazeOn)
        XCTAssertEqual(reads.queued.count, 4)
        XCTAssertEqual(reads.slots.count, 4, "each once")
        reads.report()
        XCTAssertEqual(reports, [.gaze], "the first one after the pause too")
        reads.report()
        XCTAssertEqual(reports, [.gaze, .gaze])
        XCTAssertEqual(sent.map(\.packet), [1, 2, 1])
        device.close()
    }

    /// The headset may end the reads that wait when it is told to stop. That is neither a lost stream
    /// nor an unplugged headset. With gaze on it is one.
    func testAReadThatFailsAfterOffCostsNothing() throws {
        let reads = GazeReads()
        var motions = 0, lost: [Psvr2Device.Stream] = [], ended = 0
        let (device, motion) = try gazeDevice(
            reads, onReport: { if $0 == .motion { motions += 1 } }, onLost: { lost.append($0) }, onEnd: { ended += 1 }
        ) { _, _ in }
        motion()
        try device.send(.gazeOn)
        XCTAssertTrue(try device.gazeOff())
        reads.fail(kIOReturnAborted)
        reads.fail(kIOReturnOverrun)
        XCTAssertEqual(reads.queued.count, 2)
        XCTAssertEqual(lost, [])
        XCTAssertEqual(ended, 0)
        motion()
        XCTAssertEqual(motions, 2)

        try device.send(.gazeOn)
        XCTAssertEqual(reads.queued.count, 4)
        XCTAssertEqual(reads.slots.count, 4, "each once")
        reads.fail(kIOReturnOverrun)
        XCTAssertEqual(lost, [.gaze])
        XCTAssertEqual(ended, 0)
        device.close()
    }

    func testGazeReadsThatDoNotStartEndGazeAlone() throws {
        let reads = GazeReads()
        reads.fails = true
        var sent = 0, reports = 0, lost: [Psvr2Device.Stream] = [], ended = 0
        let (device, motion) = try gazeDevice(
            reads, onReport: { _ in reports += 1 }, onLost: { lost.append($0) }, onEnd: { ended += 1 }
        ) { _, _ in sent += 1 }
        motion()
        for _ in 0..<2 {
            XCTAssertThrowsError(try device.send(.gazeOn)) { error in
                XCTAssertTrue("\(error)".hasPrefix("start psvr2 gaze reads: "), "\(error)")
            }
        }
        motion()
        XCTAssertEqual(lost, [.gaze])
        XCTAssertEqual([sent, ended, reports], [0, 0, 2], "the headset is not asked, and motion goes on")
        device.close()
    }

    /// A session that reads gaze, with the gaze reads that wait for their end. No time passes for its
    /// repeat, which would need a headset.
    private func gazeSession(_ lost: @escaping (Psvr2Device.Stream) -> Void, _ onEnd: @escaping () -> Void)
        throws -> (Psvr2Device.Session, failGaze: () -> Void) {
        let session = Psvr2Device.Session(
            queue: DispatchQueue(label: "psvr2"), streams: [.motion, .gaze], onReport: { _, _, _ in },
            onLost: { stream, _ in lost(stream) }, onEnd: { _ in onEnd() })
        var motion: [(IOReturn, Int) -> Void] = [], gaze = motion
        let buffer = { (n: Int) in NSMutableData(length: n)! }
        session.reads = [
            .init(buffer: buffer) { _, done in motion.append(done) },
            .init(buffer: buffer) { _, done in gaze.append(done) },
        ]
        try session.start(.motion)
        motion[0](kIOReturnSuccess, 4)
        try session.startGaze()
        session.wantGaze(at: .max)
        XCTAssertNotNil(session.timer)
        return (session, { gaze[0](kIOReturnOverrun, 0) })
    }

    /// The request goes out when no `.gazeOn` can follow it. A headset that refuses it is not asked
    /// for gaze again either, and a session that ended is asked nothing.
    func testGazeOffStopsTheRepeat() throws {
        for refused in [false, true] {
            let (session, _) = try gazeSession({ _ in }, {})
            let device = Psvr2Device { _ in }
            device.sessionObject = session
            var sent: [[UInt8]] = []
            session.control = { [unowned session] _, data in
                XCTAssertNil(session.timer)
                XCTAssertFalse(session.rearm.wanted)
                sent.append([UInt8](data as Data))
                if refused { throw NSError(domain: NSMachErrorDomain, code: Int(kIOReturnTimeout)) }
                return data.length
            }
            if refused {
                XCTAssertThrowsError(try device.gazeOff()) { error in
                    XCTAssertTrue("\(error)".hasPrefix("send psvr2 report 0xc: "), "\(error)")
                }
            } else {
                XCTAssertTrue(try device.gazeOff())
            }
            XCTAssertEqual(sent, [[0x0C, 0, 2, 0, 0, 0, 0, 0]])
            XCTAssertFalse(device.gazeRearmArmed)
            device.close()
            XCTAssertFalse(try device.gazeOff())
            XCTAssertEqual(sent.count, 1)
        }
    }

    /// Nobody reads the reports of a stream that failed, so the headset is not kept measuring eyes.
    func testAFailedGazeStreamIsNotAskedForAgain() throws {
        var lost: [Psvr2Device.Stream] = [], ended = 0
        let (session, failGaze) = try gazeSession({ lost.append($0) }, { ended += 1 })
        failGaze()
        XCTAssertEqual(lost, [.gaze])
        XCTAssertEqual(ended, 0)
        XCTAssertNil(session.timer)
        session.wantGaze(at: .max)
        XCTAssertNil(session.timer)
        session.end(nil)
    }

    /// The port is reset once, for a silent headset alone, and the claim is then tried until the
    /// time is up. The clock here moves a second with each look.
    func testASilentHeadsetGetsOnePortResetAndIsClaimedAgain() throws {
        let silent = NSError(domain: NSMachErrorDomain, code: Int(kIOReturnNotResponding))
        func run(_ answers: [Error?], resets: Bool = true) -> (result: Result<Int, Error>, claims: Int, resets: Int) {
            var (claims, asked, clock) = (0, 0, UInt64(0))
            let result = Result {
                try Psvr2Device.claimed(reset: { asked += 1; return resets },
                                        now: { clock += 1_000_000_000; return clock }, pause: {}) {
                    claims += 1
                    if let error = answers[min(claims, answers.count) - 1] { throw error }
                    return claims
                }
            }
            return (result, claims, asked)
        }
        // The interfaces are gone for a moment after the reset.
        var ran = run([silent, Psvr2Error.notFound, nil])
        XCTAssertEqual(try ran.result.get(), 3)
        XCTAssertEqual(ran.resets, 1)
        // A headset that stays silent is asked for `resetS`, and reset once.
        ran = run([silent])
        XCTAssertThrowsError(try ran.result.get()) { XCTAssertEqual(Psvr2Error.status($0), kIOReturnNotResponding) }
        XCTAssertEqual([ran.claims, ran.resets], [1 + Int(Psvr2Device.resetS), 1])
        // Any other failure, and a reset that macOS refuses, end the open at once.
        for (answers, resets, asked) in [([Psvr2Error.busy as Error?], true, 0), ([silent], false, 1)] {
            ran = run(answers, resets: resets)
            XCTAssertThrowsError(try ran.result.get())
            XCTAssertEqual([ran.claims, ran.resets], [1, asked])
        }
    }

    func testClosedDeviceRefusesRequests() {
        let device = Psvr2Device { _ in }
        device.close()
        XCTAssertThrowsError(try device.send(.gazeOn)) { error in
            XCTAssertEqual(error as? Psvr2Error, .notOpen)
        }
    }

    func testHardwareReadsTheHeadset() throws {
        guard let seconds = ProcessInfo.processInfo.environment["PUNKTFUNK_PSVR2_SECONDS"].flatMap(Double.init)
        else { throw XCTSkip("set PUNKTFUNK_PSVR2_SECONDS to read a plugged-in PS VR2") }

        final class Tally: @unchecked Sendable {
            let lock = NSLock()
            var count = [0, 0, 0], bytes = [0, 0, 0], first = [UInt64](repeating: 0, count: 3)
            var last = [UInt64](repeating: 0, count: 3), maxGap = [UInt64](repeating: 0, count: 3)
            var ended: Psvr2Error?
            var presence: [Bool] = []

            func counts() -> [Int] { lock.withLock { count } }

            func take(_ stream: Psvr2Device.Stream, _ bytes: Int, _ t: UInt64) {
                let i = stream.rawValue
                lock.withLock {
                    if count[i] == 0 { first[i] = t } else { maxGap[i] = max(maxGap[i], t - last[i]) }
                    count[i] += 1
                    self.bytes[i] += bytes
                    last[i] = t
                }
            }
        }
        /// Another session may hold the headset for a moment.
        func open(_ device: Psvr2Device, _ tally: Tally, onReport: Psvr2Device.ReportHandler? = nil) throws {
            let busyUntil = Date() + 120
            while true {
                do {
                    return try device.open(
                        onReport: { stream, bytes, t in
                            tally.take(stream, bytes.count, t)
                            onReport?(stream, bytes, t)
                        },
                        onEnd: { e in tally.lock.withLock { tally.ended = e } })
                } catch Psvr2Error.busy where Date() < busyUntil {
                    Thread.sleep(forTimeInterval: 5)
                }
            }
        }
        func cpu() -> Double {
            var r = rusage()
            getrusage(RUSAGE_SELF, &r)
            return Double(r.ru_utime.tv_sec + r.ru_stime.tv_sec) + Double(r.ru_utime.tv_usec + r.ru_stime.tv_usec) / 1e6
        }
        func frozenAfterClose(_ tally: Tally, _ why: String) {
            let closed = tally.counts()
            Thread.sleep(forTimeInterval: 0.3)
            XCTAssertEqual(tally.counts(), closed, why)
        }

        let tally = Tally()
        let device = Psvr2Device { p in tally.lock.withLock { tally.presence.append(p) } }
        Thread.sleep(forTimeInterval: 1)
        XCTAssertEqual(tally.lock.withLock { tally.presence }, [true], "present once interfaces 3, 5 and 7 are")

        // A full session: rates, motion first, the closed requests, gaze re-arm on and off.
        try open(device, tally)
        weak var firstSession = device.sessionObject
        let cpuStart = cpu()
        let start = Psvr2Device.now()
        XCTAssertThrowsError(try Psvr2Device { _ in }.open(onReport: { _, _, _ in }, onEnd: { _ in })) {
            XCTAssertEqual($0 as? Psvr2Error, .busy)
        }
        Thread.sleep(forTimeInterval: 1)
        let gazeBeforeSet = tally.counts()[2]
        let calibration = try device.send(.lensCalibration)
        XCTAssertFalse(device.gazeRearmArmed)
        try device.send(.gazeOn)
        XCTAssertTrue(device.gazeRearmArmed, "gaze on arms the re-arm")
        Thread.sleep(forTimeInterval: max(seconds - 2, 1))
        XCTAssertTrue(try device.gazeOff())
        XCTAssertFalse(device.gazeRearmArmed, "gaze off stops the re-arm")
        // Reads again without asking. The scope lets go of the session before the close.
        do {
            let session = try XCTUnwrap(device.sessionObject)
            Thread.sleep(forTimeInterval: 0.5)
            let before = tally.counts()[2]
            try session.queue.sync { try session.startGaze() }
            Thread.sleep(forTimeInterval: 1)
            let after = tally.counts()[2] - before
            print("psvr2: \(after) gaze reports in the second after gaze off")
            XCTAssertLessThanOrEqual(after, 4, "the headset stopped")
        }
        device.close()
        let wall = Double(Psvr2Device.now() - start) / 1e9
        let cpuPercent = (cpu() - cpuStart) / wall * 100
        frozenAfterClose(tally, "no report after close")
        XCTAssertNil(firstSession, "session released after close")

        print(String(format: "psvr2: %.1f s, process CPU %.2f %% of one core", wall, cpuPercent))
        for stream in Psvr2Device.Stream.session {
            let i = stream.rawValue
            print(String(format: "psvr2 %@: %d reports, %.2f a second, largest gap %.2f ms, %d bytes",
                         "\(stream)", tally.count[i], Double(tally.count[i]) / wall,
                         Double(tally.maxGap[i]) / 1e6, tally.bytes[i]))
        }
        // A motion report is a 32-byte header and 24-byte samples (`protocol.rs`).
        let samples = Double(tally.bytes[0] - 32 * tally.count[0]) / 24
        print(String(format: "psvr2: %.0f motion samples a second; lens calibration %d bytes, version %d",
                     samples / wall, calibration.count, calibration.first ?? 0))
        XCTAssertNil(tally.ended)
        XCTAssertGreaterThan(tally.count[0], 0)
        XCTAssertLessThan(tally.first[0], tally.first[1], "motion before pose")
        XCTAssertEqual(gazeBeforeSet, 0, "gaze is not read before its SET")
        XCTAssertGreaterThan(tally.count[2], 0, "gaze after its SET")

        // Close from inside a report, then open again from the same callback.
        let inside = Tally(), reopened = Tally()
        var reopenError: Error?
        try open(device, inside) { _, _, _ in
            guard inside.count.reduce(0, +) == 300 else { return }
            device.close()
            do { try open(device, reopened) } catch { reopenError = error }
        }
        weak var insideSession = device.sessionObject
        Thread.sleep(forTimeInterval: 2)
        XCTAssertNil(reopenError)
        XCTAssertEqual(inside.counts().reduce(0, +), 300, "no report after a close from inside one")
        XCTAssertNil(insideSession, "session released after a close from inside a report")
        XCTAssertGreaterThan(reopened.counts()[0], 0, "reopen from inside a report reads")
        device.close()
        frozenAfterClose(reopened, "no report after the reopened session's close")
        XCTAssertNil(reopened.ended)
        XCTAssertEqual(tally.lock.withLock { tally.presence }, [true], "own opens do not move presence")
    }
}

#endif
