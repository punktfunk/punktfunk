// A VR stream's recording: the file byte for byte, what stays out of it, a disk that stalls or fills
// up, and every place that writes to it, over the real core with fakes for the controllers. The only
// real bytes are `still-desk.hallrec`, a headset lying on a desk; all others are made up.

#if os(macOS)
import os
import PunktfunkCore
import XCTest
@testable import PunktfunkKit

final class VrRecordingTests: XCTestCase {
    private typealias Stream = VrRecording.Stream
    private typealias Record = (stream: UInt8, ns: Int64, data: Data)

    private let ms: Int64 = 1_000_000
    private let startNs: Int64 = 5_000_000_000_000
    private let clock = OSAllocatedUnfairLock<Int64>(initialState: 5_000_000_000_000)
    private let room = OSAllocatedUnfairLock<Int64>(initialState: 100_000_000_000)
    private let disk = DispatchQueue(label: "test-disk")
    private let folder = FileManager.default.temporaryDirectory
        .appendingPathComponent("vr-recording-\(UUID().uuidString)/recordings", isDirectory: true)
    /// Every line of the client's log, with its category.
    private let lines = OSAllocatedUnfairLock<[(category: String, text: String)]>(initialState: [])

    override func setUp() { hearLog() }

    override func tearDown() {
        ClientLog.tap.withLock { $0 = nil }
        try? FileManager.default.removeItem(at: folder.deletingLastPathComponent())
    }

    /// Beside whoever hears the log already.
    private func hearLog() {
        ClientLog.tap.withLock { [lines] tap in
            let next = tap
            tap = { category, text in
                next?(category, text)
                lines.withLock { $0.append((category, text)) }
            }
        }
    }

    private func logged(_ start: String) -> [String] {
        lines.withLock { $0.map(\.text).filter { $0.hasPrefix(start) } }
    }

    /// On the test's own clock, or on the Mac's.
    private func recording(freeEvery: Int = 100_000_000, realClock: Bool = false) -> VrRecording {
        VrRecording(
            folder: folder, unixNs: 1_766_000_000_000_000_000,
            now: { [clock] in realClock ? Int64(Psvr2Device.now()) : clock.withLock { $0 } },
            freeBytes: { [room] in room.withLock { $0 } }, freeEvery: freeEvery, queue: disk)
    }

    private func at(_ ms: Int64) -> Int64 {
        let ns = startNs + ms * self.ms
        clock.withLock { $0 = ns }
        return ns
    }

    private func write(_ recording: VrRecording, _ stream: Stream, _ bytes: [UInt8], at ns: Int64) {
        bytes.withUnsafeBytes { recording.write(stream, $0, at: ns) }
    }

    /// The one file, once the disk did all it was told.
    private func file() throws -> Data {
        disk.sync {}
        let files = try FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)
        XCTAssertEqual(files.map(\.lastPathComponent), ["play-20251217T193320Z.rec"])
        return try Data(contentsOf: files[0])
    }

    private func of(_ stream: Stream, _ records: [Record]) -> [[UInt8]] {
        records.filter { $0.stream == stream.rawValue }.map { [UInt8]($0.data) }
    }

    private func notes(_ records: [Record]) -> [String] {
        of(.note, records).map { String(decoding: $0, as: UTF8.self) }
    }

    /// A report with a byte of its own at each place.
    private func report(_ id: UInt8, _ count: Int) -> [UInt8] {
        [id] + (1..<count).map { UInt8(truncatingIfNeeded: $0 * 3 + 1) }
    }

    private func body(
        _ p: (Float, Float, Float), _ q: (Float, Float, Float, Float), _ v: (Float, Float, Float),
        _ w: (Float, Float, Float), _ tracking: UInt8
    ) -> PunktfunkVrBody {
        PunktfunkVrBody(
            position: p, orientation: q, linear_velocity: v, angular_velocity: w, tracking: tracking,
            reserved: (0, 0, 0))
    }

    // MARK: The file

    /// `tests/play_recording.rs` in `pf-psvr2` has the crate's writer make the same file, and reads it.
    func testTheAppAndTheCrateWriteTheSameFile() throws {
        let r = recording()
        _ = at(1)
        r.heard("vr", "vr cameras on, for the hands")
        write(r, .motion, [1, 2, 3, 4], at: at(2))
        write(r, .pose, [5, 6], at: at(3))
        write(r, .lights, [7, 8, 9], at: at(4))
        write(r, .cameraCalibration, [10], at: at(5))
        report(0x31, 78).withUnsafeBytes { r.input(.left, $0, took: true, at: at(6)) }
        report(0x01, 64).withUnsafeBytes { r.input(.right, $0, took: true, at: at(7)) }
        report(0x01, 64).withUnsafeBytes { r.input(.right, $0, took: false, at: at(8)) }
        _ = at(9)
        r.calibration(.right, [[5, 0, 1], [5, 0x81, 2]])
        _ = at(10)
        // A new light command. A vibration then repeats it, and one before any command has none.
        var out = report(0x31, 78)
        r.sent(out, to: .left)
        (out[3], out[5]) = (0x03, 0xFF)
        r.sent(out, to: .left)
        out[24] = 0
        r.sent(out, to: .right)
        r.sent(report(0x02, 39), to: .right)
        _ = at(11)
        var state = PunktfunkVrState.empty
        state.present = UInt8(2 | 4 | 16 | 32)
        state.left_hand = body((-0.25, 1.5, -0.5), (1, 0, 0, 0), (0.5, 0, 0), (0, 0.25, 0), 1)
        state.right_hand = body((0.25, 1.25, -0.5), (0, 1, 0, 0), (0, 0, 0), (0, 0, 0), 2)
        r.shown(state, for: startNs + 46 * ms)
        _ = at(12)
        r.end()
        write(r, .motion, [11], at: at(12))
        r.end()
        XCTAssertEqual(try file(), try VrWrapperTests.fixture("play-made-up.hallrec"))
        XCTAssertEqual(try folder.resourceValues(forKeys: [.isExcludedFromBackupKey]).isExcludedFromBackup, true)
        XCTAssertEqual(logged("vr recording"), [
            "vr recording started file=play-20251217T193320Z.rec free_gb=100",
            "vr recording ended file=play-20251217T193320Z.rec mb=0 dropped=0 reason=end",
        ])
    }

    /// A crash loses the last second at most: what came before is in the file without an end.
    func testARecordIsInTheFileWithinASecondOrSo() throws {
        let r = recording(), start = Date()
        write(r, .motion, [1, 2, 3], at: at(0))
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
        while !FileManager.default.fileExists(atPath: folder.path), Date() < start + 60 {
            Thread.sleep(forTimeInterval: 0.05)
        }
        XCTAssertLessThan(Date().timeIntervalSince(start), 5)
        XCTAssertEqual(of(.motion, VrWrapperTests.records(try file())), [[1, 2, 3]])
        r.end()
    }

    func testOnlyTheSwitchMakesARecordingAndOnlyAHeadsetAFile() throws {
        for off in [[:], ["PUNKTFUNK_VR_RECORD": ""], ["PUNKTFUNK_VR_RECORD": "0"]] {
            XCTAssertNil(VrRecording.asked(off))
        }
        XCTAssertNil(try XCTUnwrap(Psvr2Tracker()).recording)
        let asked = try XCTUnwrap(VrRecording.asked(["PUNKTFUNK_VR_RECORD": "1"]))
        XCTAssertTrue(asked.folder.path.hasSuffix("/Application Support/vr/recordings"), asked.folder.path)
        XCTAssertGreaterThan(VrRecording.freeOnDisk(), 0)
        ClientLog.tap.withLock { $0 = nil }
        hearLog()
        // A start without a headset: the log goes on, and nothing else comes.
        let r = recording()
        r.heard("vr", "open vr headset: not found")
        r.end()
        disk.sync {}
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
        XCTAssertEqual(logged("vr recording"), [])
    }

    // MARK: The disk

    /// The disk takes nothing for 74 MB of light reports. Each write returns all the same. Past the
    /// bound they are dropped, and later ones are in the file again, after a note that says how many
    /// are missing there.
    func testAStalledDiskHoldsNobodyUp() throws {
        let r = recording(), lights = [UInt8](repeating: 7, count: 36_944), sent = 2000
        disk.suspend()
        for _ in 0..<sent { write(r, .lights, lights, at: at(1)) }
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
        disk.resume()
        disk.sync {}
        for _ in 0..<2 { write(r, .lights, lights, at: at(2)) }
        r.end()
        let records = VrWrapperTests.records(try file()), kept = VrRecording.mostWaiting / (13 + lights.count)
        XCTAssertEqual(of(.lights, records).count, kept + 2)
        let tail = records.suffix(4)
        XCTAssertEqual(tail.map(\.stream), [Stream.note, .lights, .lights, .note].map(\.rawValue))
        XCTAssertEqual(tail.prefix(3).map(\.ns), [2 * ms, 2 * ms, 2 * ms])
        XCTAssertEqual(notes(records).filter { $0.hasPrefix("dropped=") }, ["dropped=\(sent - kept)"])
        XCTAssertEqual(notes(records).last, "vr recording ended dropped=\(sent - kept) reason=end")
        let end = Date() + 60
        while logged("vr recording can't keep up").isEmpty, Date() < end { Thread.sleep(forTimeInterval: 0.01) }
        XCTAssertEqual(logged("vr recording can't keep up").count, 1)
    }

    func testAFullDiskGetsNoRecording() throws {
        room.withLock { $0 = VrRecording.leastFree - 1 }
        let r = recording()
        write(r, .motion, [1], at: at(1))
        r.end()
        disk.sync {}
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
        XCTAssertEqual(logged("vr recording"), ["vr recording not started reason=low_disk free_gb=19"])
    }

    /// The room is looked at every 2.5 MB here, and a chunk is 1 MB: the fourth is not written.
    func testARecordingStopsWhenTheDiskFillsUp() throws {
        let r = recording(freeEvery: 2_500_000), chunk = [UInt8](repeating: 7, count: VrRecording.chunkBytes)
        for n in 0..<5 {
            write(r, .lights, chunk, at: at(Int64(n)))
            disk.sync {}
            room.withLock { $0 = VrRecording.leastFree - 1 }
        }
        r.end()
        let records = VrWrapperTests.records(try file())
        XCTAssertEqual(of(.lights, records).count, 3)
        XCTAssertEqual(notes(records).last, "vr recording ended dropped=0 reason=low_disk")
        XCTAssertEqual(logged("vr recording ended").count, 1)
    }

    /// This process may write files of 2.5 MB at most here, so the third chunk goes out in part.
    /// The file then ends after the second one, and the last note says why.
    func testAWriteThatFailsLeavesAWholeFile() throws {
        var old = rlimit()
        XCTAssertEqual(getrlimit(RLIMIT_FSIZE, &old), 0)
        var small = old
        small.rlim_cur = 2_500_000
        let onSignal = signal(SIGXFSZ, SIG_IGN)
        XCTAssertEqual(setrlimit(RLIMIT_FSIZE, &small), 0)
        defer {
            setrlimit(RLIMIT_FSIZE, &old)
            signal(SIGXFSZ, onSignal)
        }
        let r = recording(), chunk = [UInt8](repeating: 7, count: VrRecording.chunkBytes)
        for n in 0..<4 {
            write(r, .lights, chunk, at: at(Int64(n)))
            disk.sync {}
        }
        r.end()
        let data = try file()
        guard data.count < 2_100_000 else { return XCTFail("\(data.count) bytes, with a part of the third chunk") }
        let records = VrWrapperTests.records(data)
        XCTAssertEqual(of(.lights, records), [chunk, chunk])
        let last = try XCTUnwrap(notes(records).last)
        XCTAssertTrue(last.hasPrefix("vr recording ended dropped=0 reason=write:"), last)
    }

    func testAFolderThatCannotBeMadeGetsNoRecording() throws {
        let above = folder.deletingLastPathComponent()
        try Data().write(to: above)
        let r = recording()
        write(r, .motion, [1], at: at(1))
        r.end()
        disk.sync {}
        let line = try XCTUnwrap(logged("vr recording").first)
        XCTAssertTrue(line.hasPrefix("vr recording not started reason=write:NSCocoaErrorDomain:"), line)
        XCTAssertFalse(line.contains(above.lastPathComponent), "no path in the log")
        XCTAssertEqual(logged("vr recording").count, 1)
    }

    // MARK: What stays out

    /// A report with every bit set, on both links: the motion, the controller's clocks, the number and
    /// the charge are left, and the core takes it with nothing pressed or touched.
    func testABlankedReportHasNothingAPlayerDid() throws {
        for (id, count, common) in [(UInt8(0x31), 78, 2), (0x01, 64, 1)] {
            var raw = [UInt8](repeating: 0xFF, count: count)
            raw[0] = id
            let blank = raw.withUnsafeBytes { VrRecording.blanked($0) }
            guard blank.count == count else {
                XCTFail("\(blank.count) of \(count) bytes")
                continue
            }
            let ranges = [0..<1, common + 11..<common + 31, common + 41..<common + 43, common + 47..<common + 51]
            let kept = Set(ranges.joined())
            for i in 0..<(common == 2 ? 74 : count) {
                let rests: UInt8 = i == common || i == common + 1 ? 128 : 0
                XCTAssertEqual(blank[i], kept.contains(i) ? raw[i] : rests, "byte \(i) of \(count)")
            }
            let core = try XCTUnwrap(SenseCore(tracker: try stillTracker()))
            let now = Int64(Psvr2Device.now())
            XCTAssertTrue(blank.withUnsafeBytes { core.feed(PUNKTFUNK_PSVR2_SOURCE_LEFT, $0, at: now) })
            var state = PunktfunkVrState.empty
            core.add(to: &state, at: now, toHostNs: 0)
            XCTAssertNotEqual(Int32(state.present) & PUNKTFUNK_VR_STATE_LEFT, 0)
            let c = state.left
            XCTAssertEqual([c.trigger, c.grip, c.trigger_near, c.grip_near, c.stick.0, c.stick.1],
                           [0, 0, 0, 0, 0, 0])
            XCTAssertEqual(c.touched, 0)
            XCTAssertEqual(withUnsafeBytes(of: c.edges) { [UInt8]($0) }, [UInt8](repeating: 0, count: 8))
        }
        for other in [report(0x31, 77), report(0x31, 64), report(0x01, 78), report(0x05, 64), []] {
            XCTAssertEqual(other.withUnsafeBytes { VrRecording.blanked($0) }, [])
        }
    }

    /// The error of a connect names the host here, and the host's own sentence does. Both are in the
    /// log and neither is in the notes. A line reworded in `VrStreamSession` fails this too.
    func testTheNotesNameNoHost() throws {
        struct Unreachable: Error { let host = "attic-pc.example" }
        let busy = VrStreamEnd.refused(.busy, said: "attic-pc.example is busy")
        let failed = VrRig([.failure(Unreachable())])
        failed.session.start()
        try failed.waitForEnd()
        let ended = VrRig([.success(FakeVrLink())])
        ended.session.start()
        try ended.waitFor { ended.states.last == .streaming }
        ended.link(0).onEnd?(busy)
        try ended.waitForEnd()
        let all = lines.withLock { $0 }
        XCTAssertGreaterThanOrEqual(all.filter { $0.text.contains("attic-pc") }.count, 2)
        let kept = all.compactMap { VrRecording.kept($0.category, $0.text) }
        XCTAssertEqual(kept.filter { $0.contains("attic-pc") }, [])
        XCTAssertTrue(kept.contains("vr stream ended reason=refused"), "\(kept)")
        XCTAssertNil(VrRecording.kept("session", "vr of another category"))
        XCTAssertNotNil(VrRecording.kept("core.pf_psvr2", "pf_psvr2::hands vr hand tracking hand=left"))
    }

    // MARK: Where it is written

    private func stillTracker(_ recording: VrRecording? = nil) throws -> Psvr2Tracker {
        let tracker = try XCTUnwrap(Psvr2Tracker(recording: recording))
        let still = try VrWrapperTests.still().filter { $0.stream == 1 || $0.stream == 2 }
        let shift = Int64(Psvr2Device.now()) - still.last!.ns
        for (stream, ns, data) in still {
            if stream == 1 {
                try tracker.feedMotion(data, arrivalNs: ns + shift)
            } else {
                try tracker.feedPose(data, arrivalNs: ns + shift)
            }
        }
        return tracker
    }

    /// The core with light commands, which it has only with the hand library: each report says
    /// the newest one.
    private final class LitCore: SenseCore, @unchecked Sendable {
        let number = OSAllocatedUnfairLock<UInt8>(initialState: 1)

        override func nextOutput(_ hand: SenseHand, at ns: Int64) -> (report: [UInt8]?, due: Int64) {
            var next = super.nextOutput(hand, at: ns)
            next.report?.replaceSubrange(22..<25, with: [1, number.withLock { $0 }, 32])
            return next
        }
    }

    /// The core beside the head, whatever the framework was built with.
    private final class PlainCore: SenseCore, @unchecked Sendable {
        override var hasHands: Bool { false }
    }

    /// The file says neither where the player looks nor that a state had a gaze, for a state on its
    /// own and for those of a session, nor has it a line of the log about gaze. The numbers are made up.
    func testNoEyesAreInTheFile() throws {
        let r = recording(realClock: true)
        r.listen()
        let directions: [SIMD3<Float>] = [SIMD3(0.123456, 0.234567, -0.964226), SIMD3(-0.345678, 0.012345, -0.938274)]
        let gaze = Psvr2Gaze.made(left: directions[0], right: directions[1])
        let now = Int64(Psvr2Device.now())
        var state = VrState(poseNs: 1).c
        (state.eyes, state.eyes_ns) = (VrGazeFrom.both.eyes(gaze, measuredNs: 9).c, 9)
        state.present |= UInt8(PUNKTFUNK_VR_STATE_EYES)
        r.shown(state, for: now)

        let defaults = try VrGazeTests.emptyDefaults()
        VrGazeConsent.answer(true, defaults)
        var tracker: Psvr2Tracker? = try stillTracker(r) // its last reference ends the recording
        let core = try XCTUnwrap(PlainCore(tracker: tracker!)), link = FakeVrLink()
        let rig = VrRig(
            [.success(link)], real: SenseControllers(core: core, handsFile: nil, makeBus: { FakeSenseBus() }),
            gazeDefaults: defaults)
        rig.headset.gazeReport = { VrGazeReading(gaze: gaze, ns: Int64(Psvr2Device.now())) }
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let presenter = try XCTUnwrap(rig.presenter), eyes = UInt8(PUNKTFUNK_VR_STATE_EYES)
        try rig.waitFor {
            link.frame(renderPose: .predicted(forUptimeNs: 0, gazeWanted: true))
            presenter.refresh(generation: 1, at: Int64(Psvr2Device.now()) + 10 * ms)
            return link.sent.contains { $0.present & eyes != 0 }
        }
        rig.session.stop()
        try rig.waitForEnd()
        tracker = nil

        let data = try file()
        let shown = of(.shown, VrWrapperTests.records(data))
        XCTAssertEqual(shown.count, 1 + link.sent.count)
        XCTAssertEqual(shown.filter { $0[8] & eyes != 0 }.count, 0)
        XCTAssertTrue(shown.allSatisfy { $0[8] & UInt8(PUNKTFUNK_VR_STATE_COMPLETE) != 0 }, "the byte is there")
        for number in directions.flatMap({ [$0.x, $0.y, $0.z] }) {
            XCTAssertNil(data.range(of: withUnsafeBytes(of: number) { Data($0) }))
        }
        XCTAssertNotNil(data.range(of: Data("vr stream ended".utf8)), "the log's lines are there")
        XCTAssertNil(data.range(of: Data("vr gaze".utf8)))
    }

    /// Everything a session does with the tracker, the cameras and the controllers, and what of it is
    /// in the file. The last reference to the tracker ends the recording.
    func testASessionIsInTheFile() throws {
        let r = recording(realClock: true)
        r.listen()
        hearLog()
        var tracker: Psvr2Tracker? = try stillTracker(r)
        XCTAssertThrowsError(try tracker!.feedPose(Data([1, 2, 3]), arrivalNs: Int64(Psvr2Device.now())))
        var core: LitCore? = try XCTUnwrap(LitCore(tracker: tracker!))

        // One whose placing ended takes nothing more, as one that falls behind drops some.
        let cameras = SenseCameras(core: core!, foreign: "", setMode: { _ in }, onFed: {}, onLost: { _ in })
        cameras.stop()
        for n in UInt8(1)...6 {
            [n, n].withUnsafeBytes { cameras.lights($0, at: Int64(Psvr2Device.now())) }
            [n].withUnsafeBytes { cameras.calibration($0, at: Int64(Psvr2Device.now())) }
        }

        let bus = FakeSenseBus()
        var sense: SenseControllers? = SenseControllers(core: core!, handsFile: nil, silentS: 60, makeBus: { bus })
        sense!.open(onReport: { r.heard("vr", "told") })
        XCTAssertEqual(bus.started.wait(timeout: .now() + 60), .success)
        let halves = [UInt8(0), 0x81].map(SenseControllersTests.calibration)
        let left = bus.connect(.left, halves: halves), t = Int64(Psvr2Device.now())
        // The first of its reports is refused, and goes again.
        left.refuse(1)
        left.report(trigger: 255, buttons: [0xFF, 0xFF, 0xFF], at: t)
        left.brokenReport(at: t)
        let end = Date() + 60
        while left.sent.isEmpty || logged("sense controller calibration read").isEmpty, Date() < end {
            Thread.sleep(forTimeInterval: 0.002)
        }
        var state = PunktfunkVrState.empty
        sense!.add(to: &state, at: t + 35 * ms, toHostNs: 7)
        // A motor that runs is stopped by the last report before the close.
        var output = PunktfunkVrOutput.silence(.left)
        (output.pulse, output.frequency_hz, output.amplitude, output.remaining_us) = (1, 160, 1, 1_000_000)
        sense!.play(output)
        while left.amplitudes.last == 0, Date() < end { Thread.sleep(forTimeInterval: 0.002) }
        core!.number.withLock { $0 = 2 }
        let released = DispatchGroup(), write = DispatchSemaphore(value: 0)
        left.stallNextWrite(until: write)
        sense!.close(in: released)
        bus.settle()
        // Its release has begun and waits for the last report to go.
        left.report(at: t)
        write.signal()
        XCTAssertEqual(released.wait(timeout: .now() + 60), .success)
        (sense, core, tracker) = (nil, nil, nil)

        let records = VrWrapperTests.records(try file())
        let still = try VrWrapperTests.still()
        for (stream, id) in [(Stream.motion, 1), (.pose, 2)] {
            let real = still.filter { $0.stream == id }.map { [UInt8]($0.data) }
            XCTAssertEqual(of(stream, records), real + (id == 2 ? [[1, 2, 3]] : []))
        }
        XCTAssertEqual(of(.lights, records), (1...6).map { [$0, $0] })
        XCTAssertEqual(of(.cameraCalibration, records), (1...4).map { [$0] })
        let inputs = of(.leftIn, records)
        XCTAssertEqual(inputs.filter { $0.first == 5 }, halves)
        XCTAssertEqual(inputs.filter(\.isEmpty).count, 1, "the broken one")
        let blank = try XCTUnwrap(inputs.first { $0.first == 0x31 })
        XCTAssertEqual([UInt8](blank[2..<13]), [128, 128] + [UInt8](repeating: 0, count: 9))
        XCTAssertEqual(inputs.count, 4, "none after the release")
        let told = try XCTUnwrap(records.firstIndex { $0.data == Data("told".utf8) })
        let written = try XCTUnwrap(records.firstIndex { $0.stream == Stream.leftIn.rawValue && $0.data.first == 0x31 })
        XCTAssertLessThan(told, written, "the pose goes out first")

        // Of the first report, the running motor's and the last one, the two with a new command.
        XCTAssertEqual(left.refused.count, 1)
        XCTAssertTrue(left.amplitudes.contains(255))
        let lit = [try XCTUnwrap(left.sent.first), try XCTUnwrap(left.sent.last)].map(\.bytes)
        XCTAssertEqual(lit.map { $0[23] }, [1, 2])
        XCTAssertEqual(of(.leftOut, records), lit.map { sent in
            sent.indices.map { $0 == 0 || (18..<37).contains($0) ? sent[$0] : 0 }
        })
        let texts = notes(records)
        let start = try XCTUnwrap(texts.first.flatMap { Int64($0.dropFirst("uptime_ns=".count)) })
        let taken = try XCTUnwrap(records.first { $0.stream == Stream.leftOut.rawValue }).ns + start
        XCTAssertGreaterThanOrEqual(taken, Int64(left.sent[0].ns), "not when it was refused")
        let shown = try XCTUnwrap(of(.shown, records).first)
        XCTAssertEqual(shown.count, 128)
        XCTAssertEqual(shown[8], UInt8(state.present))
        XCTAssertEqual([UInt8](shown[16..<72]), withUnsafeBytes(of: state.left_hand) { [UInt8]($0) })
        XCTAssertEqual(
            shown.withUnsafeBytes { UInt64(littleEndian: $0.load(as: UInt64.self)) }, UInt64(t + 35 * ms - start))
        XCTAssertTrue(texts.contains("sense controllers wanted"))
        XCTAssertTrue(texts.contains { $0.hasPrefix("sense controller released hand=left") })
        XCTAssertEqual(texts.last, "vr recording ended dropped=0 reason=end")
    }
}
#endif
