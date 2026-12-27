// The hands placed by the headset's cameras: whether a stream asks for them, the order of its
// start, the light reports' queue, a stream that fails alone, and the order of every end. The core's
// hand library is a fake, so the tests hold with and without it; the rest of the core is real.
// No headset, no controller and no host.

#if os(macOS)
import os
import PunktfunkCore
import XCTest
@testable import PunktfunkKit

final class VrHandsTests: XCTestCase {
    private var events: VrEvents!
    private var library: HandLibrary!
    private var bus: FakeSenseBus!
    private var folder: URL!
    private var file: URL { folder.appendingPathComponent("hands-calibration.json") }
    private var store: String { folder.appendingPathComponent("hands").path }

    override func setUpWithError() throws {
        events = VrEvents()
        library = HandLibrary(events)
        bus = FakeSenseBus()
        folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try Data("{}".utf8).write(to: file)
        ClientLogRing.note("begin \(folder.lastPathComponent)")
    }

    override func tearDownWithError() throws { try FileManager.default.removeItem(at: folder) }

    /// The log lines of this test that hold `text`.
    private func logged(_ text: String) -> Int {
        let all = ClientLogRing.render(header: "").components(separatedBy: "begin \(folder.lastPathComponent)")
        return all.last!.split(separator: "\n").filter { $0.contains(text) }.count
    }

    private func controllers() throws -> SenseControllers {
        let core = try XCTUnwrap(FakeHandsCore(library, tracker: XCTUnwrap(Psvr2Tracker())))
        let bus = bus!
        return SenseControllers(core: core, handsFile: file, makeBus: { bus })
    }

    private func rig(releaseWaitS: Double = 60) throws -> VrRig {
        VrRig([.success(FakeVrLink())], releaseWaitS: releaseWaitS, events: events, real: try controllers())
    }

    /// A stream that runs with both controllers there and lit.
    private func streaming(_ rig: VrRig) throws -> (left: FakeSenseDevice, right: FakeSenseDevice) {
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        XCTAssertEqual(bus.started.wait(timeout: .now() + 60), .success)
        let pair = (bus.connect(.left), bus.connect(.right))
        for device in [pair.0, pair.1] { device.report(at: Int64(Psvr2Device.now())) }
        try rig.waitFor { pair.0.sent.count == 1 && pair.1.sent.count == 1 }
        library.set { $0.lit = [.left, .right] }
        return pair
    }

    private func light(_ number: UInt8, to cameras: SenseCameras) {
        [number].withUnsafeBytes { cameras.lights($0, at: Int64(number)) }
    }

    /// What the hands do, of all that happened.
    private var steps: [String] {
        events.all.filter { e in
            ["hands", "learn", "headset", "cameras", "off", "free"].contains { e.hasPrefix($0) }
        }
    }

    // MARK: The start

    func testTheStartAsksOpensAndSwitchesTheCamerasOnInOrder() throws {
        library.set { $0.askAgainS = 3600 }
        let rig = try rig()
        let (left, right) = try streaming(rig)
        XCTAssertEqual(
            events.all.prefix(4), ["hands hands-calibration.json", "headset.open hands", "cameras 4", "presenter.start"])
        XCTAssertEqual(logged("without a calibration"), 0)
        let cameras = try XCTUnwrap(rig.headset.cameras)
        [7].withUnsafeBytes { cameras.calibration($0, at: 70) }
        light(8, to: cameras)
        try rig.waitFor { self.library.now.fed.count == 2 }
        XCTAssertEqual(library.now.fed.map(\.source),
                       [PUNKTFUNK_PSVR2_SOURCE_CAMERA_CALIBRATION, PUNKTFUNK_PSVR2_SOURCE_LIGHTS])
        XCTAssertEqual(library.now.fed.map(\.ns), [70, 8], "each with its own arrival")
        // Nothing else makes a report due: the light report has both controllers asked again.
        library.set { $0.waiting = [.left, .right] }
        light(9, to: cameras)
        try rig.waitFor { left.sent.count == 2 && right.sent.count == 2 }
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// While the hands run the core wants to be asked every 100 ms, with nothing else going on.
    func testTheControllersAreAskedAtTheTimeTheCoreSays() throws {
        let rig = try rig()
        let (left, _) = try streaming(rig)
        for sent in 2...4 {
            library.set { $0.waiting = [.left] }
            try rig.waitFor { left.sent.count == sent }
        }
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// The stream is today's: no light stream, no camera mode, no wait at the end.
    func testWithoutTheLibraryOrWithARefusedStartNothingChanges() throws {
        let cases: [(String, [String], String, () throws -> Void)] = [
            ("no library", [], "vr hands start without", { self.library.set { $0.linked = false } }),
            ("refused", ["hands hands-calibration.json"], "head: hands-calibration.json refused, status", {
                self.library.set { ($0.linked, $0.answer) = (true, PUNKTFUNK_STATUS_INVALID_ARG.rawValue) } }),
            ("no file", ["learn \(store)"], "a start without a calibration refused, status", {
                try FileManager.default.removeItem(at: self.file) }),
        ]
        for (name, asked, line, given) in cases {
            try given()
            events = VrEvents()
            library.set { $0.events = self.events }
            bus = FakeSenseBus()
            let before = logged(line), rig = try rig()
            rig.session.start()
            try rig.waitFor { rig.states.last == .streaming }
            rig.session.stop()
            try rig.waitForEnd()
            XCTAssertEqual(steps.filter { $0 != "free" }, asked + ["headset.open", "headset.close"], name)
            XCTAssertEqual(logged(line) - before, name == "no library" ? 0 : 1, name)
            XCTAssertEqual(logged("vr hands solved"), 0, name)
            XCTAssertEqual(logged(folder.path), 0, name)
        }
        // The library as this framework has it, or has it not, takes no file that is none.
        try Data("{}".utf8).write(to: file)
        let real = SenseControllers(core: try XCTUnwrap(SenseCore(tracker: XCTUnwrap(Psvr2Tracker()))),
                                    handsFile: file, makeBus: { FakeSenseBus() })
        XCTAssertNil(real.startHands(setCameras: { _ in }))
    }

    /// Without a file the start is the same, but for the core's call: it gets the directory beside the
    /// file's place, which the app does not make. The log has the directory's name and no path.
    func testWithoutAFileTheCoreLearnsTheCameras() throws {
        try FileManager.default.removeItem(at: file)
        let rig = try rig()
        _ = try streaming(rig)
        XCTAssertEqual(events.all.prefix(4), ["learn \(store)", "headset.open hands", "cameras 4", "presenter.start"])
        XCTAssertEqual(logged("vr hands start without a calibration, store=hands"), 1)
        XCTAssertFalse(FileManager.default.fileExists(atPath: store))
        library.set { $0.status.headset = UInt8(PUNKTFUNK_PSVR2_HEADSET_FOREIGN) }
        [0].withUnsafeBytes { rig.headset.cameras?.calibration($0, at: 0) }
        try rig.waitFor { self.events.all.contains("cameras 0") }
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(logged("beside the head: the headset's camera calibration is no headset's"), 1)
        XCTAssertEqual(logged("calibration file"), 0)
        // The path of this test's folder stands in none of its lines after the first.
        XCTAssertEqual(logged(folder.path), 0)
    }

    /// A Mac without the folder still learns, for one stream.
    func testWithoutAFolderTheCoreKeepsNothing() throws {
        let core = try XCTUnwrap(FakeHandsCore(library, tracker: XCTUnwrap(Psvr2Tracker()))), bus = bus!
        let sense = SenseControllers(core: core, handsFile: nil, makeBus: { bus })
        XCTAssertNotNil(sense.startHands(setCameras: { _ in }))
        XCTAssertEqual(events.all, ["learn -"])
        XCTAssertEqual(logged("vr hands start without a calibration, store=-"), 1)
        let released = DispatchGroup()
        sense.close(in: released)
        XCTAssertEqual(released.wait(timeout: .now() + 60), .success)
    }

    /// The real library without a file: it waits for the headset's camera calibration, ends before
    /// that within the end's limit, and starts again.
    func testTheRealLibraryStartsWithoutAFile() throws {
        try FileManager.default.removeItem(at: file)
        let core = try XCTUnwrap(SenseCore(tracker: XCTUnwrap(Psvr2Tracker()))), bus = bus!
        try XCTSkipUnless(core.hasHands, "a framework built without the hands")
        let real = SenseControllers(core: core, handsFile: file, makeBus: { bus })
        for _ in 0..<2 {
            let cameras = try XCTUnwrap(real.startHands(setCameras: { _ in }))
            let status = try XCTUnwrap(core.handsStatus(at: Int64(Psvr2Device.now())))
            XCTAssertEqual(Int32(status.headset), PUNKTFUNK_PSVR2_HEADSET_UNKNOWN)
            XCTAssertEqual(core.learnHands(store), PUNKTFUNK_STATUS_INVALID_ARG.rawValue, "one at a time")
            light(1, to: cameras)
            let released = DispatchGroup()
            real.close(in: released)
            XCTAssertEqual(released.wait(timeout: .now() + 60), .success)
            XCTAssertNil(core.handsStatus(at: Int64(Psvr2Device.now())))
            XCTAssertEqual(logged("may still be lit"), 0, "it did not end by itself")
        }
        XCTAssertFalse(FileManager.default.fileExists(atPath: store))
    }

    /// The real library learns the cameras of the calibration that comes, into the store it was given.
    func testTheRealLibraryKeepsWhatItLearnsInTheStore() throws {
        CoreLog.install()
        defer { _ = punktfunk_set_log_callback(0, nil, nil) }
        for (path, sessionOnly) in [(store, 0), (nil, 1)] {
            let core = try XCTUnwrap(SenseCore(tracker: XCTUnwrap(Psvr2Tracker())))
            try XCTSkipUnless(core.hasHands, "a framework built without the hands")
            XCTAssertEqual(core.learnHands(path), PUNKTFUNK_STATUS_OK.rawValue)
            let now = Int64(Psvr2Device.now())
            XCTAssertTrue(Self.cameraCalibration.withUnsafeBytes {
                core.feed(PUNKTFUNK_PSVR2_SOURCE_CAMERA_CALIBRATION, $0, at: now)
            })
            XCTAssertEqual(core.handsStatus(at: now).map { Int32($0.headset) }, PUNKTFUNK_PSVR2_HEADSET_SAME)
            XCTAssertEqual(logged("learned for this session only"), sessionOnly)
            core.endHands()
        }
    }

    /// The transfer with a headset's camera calibration, every number made up: four cameras 10 cm
    /// apart that look straight ahead.
    private static let cameraCalibration: [UInt8] = {
        let lenses = 24, links = lenses + 4 * 228, size = links + 3 * 52
        var block = [UInt8](repeating: 0, count: size)
        func put<T>(_ value: T, _ at: Int, in bytes: inout [UInt8]) {
            withUnsafeBytes(of: value) { bytes.replaceSubrange(at..<at + $0.count, with: $0) }
        }
        block.replaceSubrange(0..<4, with: Array("SIE\u{1}".utf8))
        put(UInt16(size), 4, in: &block)
        (block[15], block[16]) = (4, 3)
        for camera in 0..<4 {
            let lens = lenses + camera * 228
            block[lens] = UInt8(camera)
            for side in [4, 6] { put(UInt16(1016), lens + side, in: &block) }
            for (k, v) in [(0, 380), (2, 508), (4, 380), (5, 507), (8, 1)] as [(Int, Float)] {
                put(v, lens + 8 + k * 4, in: &block)
            }
        }
        for n in 0..<3 {
            let link = links + n * 52
            block[link] = UInt8(n + 1)
            for k in [0, 4, 8] { put(Float(1), link + 4 + k * 4, in: &block) }
            put(Float(0.1), link + 40 + n * 4, in: &block)
        }
        var head = [UInt8](repeating: 0, count: 44)
        head.replaceSubrange(0..<4, with: [0x56, 0x44, 0, 2])
        head[8] = 1
        for (at, v) in [(4, 44 + size), (32, 0x11), (36, size), (40, 44)] { put(UInt32(v), at, in: &head) }
        return head + block
    }()

    /// The real library, from a framework built with it: it takes the file, and a stream with no light lit
    /// ends within the end's limit.
    func testTheRealLibraryTakesACalibration() throws {
        guard let path = ProcessInfo.processInfo.environment["PUNKTFUNK_HANDS_FILE"]
        else { throw XCTSkip("set PUNKTFUNK_HANDS_FILE to a hand calibration, on a framework built with the hands") }
        let core = try XCTUnwrap(SenseCore(tracker: XCTUnwrap(Psvr2Tracker()))), bus = bus!
        let real = SenseControllers(core: core, handsFile: URL(fileURLWithPath: path), makeBus: { bus })
        let events = events!
        let cameras = try XCTUnwrap(real.startHands(setCameras: { events.add("cameras \($0.rawValue)") }))
        cameras.begin()
        real.open(onReport: {})
        XCTAssertNotNil(core.handsStatus(at: Int64(Psvr2Device.now())))
        light(1, to: cameras)
        let released = DispatchGroup()
        real.close(in: released)
        XCTAssertEqual(released.wait(timeout: .now() + 60), .success)
        XCTAssertEqual(logged("may still be lit"), 0, "it did not end by itself")
        XCTAssertNil(core.handsStatus(at: Int64(Psvr2Device.now())))
        XCTAssertEqual(events.all, ["cameras 4", "cameras 0"])
        XCTAssertEqual(logged("headset=unknown"), 1)
    }

    // MARK: The light reports' queue

    /// The USB queue gets its thread back at once, whatever the core does. Past the bound the
    /// oldest light report goes, and the newest calibration transfer.
    func testABacklogDropsTheOldestLightReports() throws {
        let rig = try rig()
        _ = try streaming(rig)
        let cameras = try XCTUnwrap(rig.headset.cameras)
        let solve = DispatchSemaphore(value: 0)
        library.set { $0.solve = solve }
        let usb = DispatchQueue(label: "usb")
        usb.sync { light(1, to: cameras) }
        try rig.waitFor { self.library.now.fed.count == 1 }
        usb.sync {
            for number in 20...26 { [0].withUnsafeBytes { cameras.calibration($0, at: Int64(number)) } }
            for number in 2...10 { light(UInt8(number), to: cameras) }
        }
        XCTAssertEqual(library.now.fed.count, 1, "the first one is still being solved")
        XCTAssertEqual(cameras.dropped, 9 - SenseCameras.mostLights)
        library.set { $0.solve = nil }
        solve.signal()
        try rig.waitFor { self.library.now.fed.count == 8 }
        XCTAssertEqual(library.now.fed.map(\.ns), [1, 20, 21, 22, 23, 8, 9, 10])
        XCTAssertEqual(Set(library.now.fed.map(\.queue)), ["io.unom.punktfunk.vr-lights"])
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(logged("dropped=6"), 1)
    }

    /// A state, an output and an input report go on while a light report is solved, also while the
    /// calibration of the motion sensor waits for that solve.
    func testNothingElseWaitsForASolve() throws {
        for calibrating in [false, true] {
            (library, bus) = (HandLibrary(events), FakeSenseBus())
            let solve = DispatchSemaphore(value: 0), told = OSAllocatedUnfairLock(initialState: 0)
            defer { solve.signal() }
            library.set { if calibrating { $0.calibrating = solve } else { $0.solve = solve } }
            let sense = try controllers()
            let cameras = try XCTUnwrap(sense.startHands(setCameras: { _ in }))
            sense.open(onReport: { told.withLock { $0 += 1 } })
            XCTAssertEqual(bus.started.wait(timeout: .now() + 60), .success)
            let half = SenseControllersTests.calibration(part: 0)
            let left = bus.connect(.left, halves: calibrating ? [half, half] : [])
            let given = Date()
            if !calibrating { light(1, to: cameras) }
            // The solve is held for a minute.
            XCTAssertLessThan(Date().timeIntervalSince(given), 30)
            wait { calibrating ? self.library.now.calibrates : !self.library.now.fed.isEmpty }
            let begun = Date()
            left.report(at: Int64(Psvr2Device.now()))
            var state = PunktfunkVrState.empty
            sense.add(to: &state, at: Int64(Psvr2Device.now()), toHostNs: 0)
            XCTAssertLessThan(Date().timeIntervalSince(begun), 30)
            XCTAssertEqual(told.withLock { $0 }, 1)
            // A controller's own output does wait for its own calibration.
            if !calibrating {
                var o = PunktfunkVrOutput.silence(.left)
                (o.pulse, o.frequency_hz, o.amplitude, o.remaining_us) = (1, 160, 1, 10_000_000)
                sense.play(o)
                wait(10) { left.amplitudes.last == 255 }
            }
            solve.signal()
            let released = DispatchGroup()
            sense.close(in: released)
            XCTAssertEqual(released.wait(timeout: .now() + 60), .success)
        }
    }

    private func wait(_ timeout: TimeInterval = 60, line: UInt = #line, _ condition: () -> Bool) {
        let end = Date() + timeout
        while !condition(), Date() < end { Thread.sleep(forTimeInterval: 0.002) }
        XCTAssertTrue(condition(), line: line)
    }

    // MARK: The placing ends, the stream goes on

    func testALostLightStreamEndsThePlacingAlone() throws {
        let rig = try rig()
        let (left, right) = try streaming(rig)
        let cameras = try XCTUnwrap(rig.headset.cameras)
        cameras.lost(Psvr2Error.io("read psvr2 lights stream: overrun"))
        try rig.waitFor { self.events.all.contains("cameras 0") }
        XCTAssertEqual(steps.suffix(4).map { $0.hasPrefix("off") ? "off" : $0 }, ["hands end", "off", "off", "cameras 0"])
        light(1, to: cameras)
        Thread.sleep(forTimeInterval: 0.05)
        XCTAssertEqual(library.now.fed.count, 0)
        XCTAssertEqual(rig.states.last, .streaming)
        XCTAssertEqual([left.closes, right.closes], [0, 0])
        rig.session.stop()
        try rig.waitForEnd()
        for once in ["hands end", "cameras 0"] { XCTAssertEqual(events.all.filter { $0 == once }.count, 1) }
        XCTAssertEqual(logged("vr hands go back beside the head: read psvr2 lights stream: overrun"), 1)
        XCTAssertEqual([left.closes, right.closes], [1, 1])
    }

    /// The pictures are read and dropped: none reaches the light reports' queue or the core, and the
    /// placing goes on when their stream ends. The other two streams for the hands end it.
    func testThePicturesReachNothingAndAreNotMissed() throws {
        let rig = try rig()
        _ = try streaming(rig)
        let cameras = try XCTUnwrap(rig.headset.cameras), real = try XCTUnwrap(Psvr2Headset())
        func give(_ stream: Psvr2Device.Stream, at ns: Int64) {
            [0].withUnsafeBytes { Psvr2Headset.pass(stream, $0, at: ns, to: cameras) }
        }
        let error = Psvr2Error.io("read psvr2 pictures stream: overrun")
        give(.pictures, at: 1)
        XCTAssertTrue(real.goesOn(without: .pictures, error, cameras))
        give(.calibration, at: 2)
        give(.lights, at: 3)
        try rig.waitFor { self.library.now.fed.count == 2 }
        XCTAssertEqual(library.now.fed.map(\.ns), [2, 3])
        XCTAssertFalse(steps.contains("hands end"))
        XCTAssertEqual(logged("read psvr2 pictures stream: overrun"), 1)
        for needed in [Psvr2Device.Stream.motion, .pose] {
            XCTAssertFalse(real.goesOn(without: needed, error, cameras))
            XCTAssertFalse(real.goesOn(without: needed, error, nil))
        }
        XCTAssertTrue(real.goesOn(without: .lights, .io("read psvr2 lights stream: overrun"), cameras))
        try rig.waitFor { self.events.all.contains("cameras 0") }
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(logged("vr hands go back beside the head: read psvr2 lights stream: overrun"), 1)
    }

    /// The stream and the hands go on without the gaze reports, also where no camera places a hand. The
    /// headset gives no old gaze then, and says that its stream is lost.
    func testALostGazeStreamEndsNothingElse() throws {
        let rig = try rig(), real = try XCTUnwrap(Psvr2Headset())
        _ = try streaming(rig)
        XCTAssertThrowsError(try real.setGaze(true), "no USB session is open")
        var report = Data(count: 328)
        report.replaceSubrange(0..<2, with: Data("GS".utf8))
        report.withUnsafeBytes { real.take(gaze: $0, at: 1) }
        XCTAssertNotNil(real.gaze)
        XCTAssertFalse(real.gazeLost)
        let error = Psvr2Error.io("read psvr2 gaze stream: overrun")
        XCTAssertTrue(real.goesOn(without: .gaze, error, try XCTUnwrap(rig.headset.cameras)))
        XCTAssertTrue(real.goesOn(without: .gaze, error, nil))
        XCTAssertTrue(real.gazeLost)
        XCTAssertNil(real.gaze)
        XCTAssertEqual(logged("vr gaze ended, the stream goes on: read psvr2 gaze stream: overrun"), 2)
        Thread.sleep(forTimeInterval: 0.05)
        XCTAssertFalse(steps.contains("hands end"))
        XCTAssertEqual(rig.states.last, .streaming)
        rig.session.stop()
        try rig.waitForEnd()
    }

    func testAnotherHeadsetThanTheFilesEndsThePlacing() throws {
        let rig = try rig()
        _ = try streaming(rig)
        library.set { $0.status.headset = UInt8(PUNKTFUNK_PSVR2_HEADSET_FOREIGN) }
        [0].withUnsafeBytes { rig.headset.cameras?.calibration($0, at: 0) }
        try rig.waitFor { self.events.all.contains("cameras 0") }
        XCTAssertEqual(rig.states.last, .streaming)
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(logged("the headset is not the calibration file's"), 1)
        XCTAssertEqual(logged("headset=foreign"), 1)
    }

    /// A mode request that failed may still have reached the cameras, so "off" goes out after it.
    func testCamerasThatDoNotStartAreSwitchedOff() throws {
        let rig = try rig()
        rig.headset.refusedCameras = [.controllers]
        _ = try streaming(rig)
        try rig.waitFor { self.events.all.contains("cameras 0") }
        XCTAssertEqual(rig.states.last, .streaming)
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// An "off" that failed in the stream goes again at its end, and one that was taken does not.
    func testCamerasThatStayedOnAreSwitchedOffAtTheEnd() throws {
        let rig = try rig()
        rig.headset.refusedCameras = [.controllers, .off]
        _ = try streaming(rig)
        try rig.waitFor { self.logged("vr cameras may still be on") == 1 }
        XCTAssertEqual(events.all.filter { $0 == "cameras 0" }.count, 3)
        rig.headset.refusedCameras = []
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(events.all.filter { $0 == "cameras 0" }.count, 4)
        XCTAssertEqual(steps.suffix(2), ["cameras 0", "headset.close"])
        XCTAssertEqual(logged("vr cameras may still be on"), 1)
    }

    func testAHeadsetThatRefusesTheLightStreamOpensWithoutIt() throws {
        let rig = try rig()
        rig.headset.refusesHands = .busy
        _ = try streaming(rig)
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(steps.filter { $0.hasPrefix("headset") }, ["headset.open hands", "headset.open", "headset.close"])
        XCTAssertFalse(steps.contains { $0.hasPrefix("cameras") })
        XCTAssertEqual(logged("vr hands go back beside the head"), 1)
    }

    /// A second open would only make the player wait longer for the news.
    func testAHeadsetThatIsNotThereIsOpenedOnce() throws {
        for error in [Psvr2Error.notFound, .unplugged] {
            events = VrEvents()
            library = HandLibrary(events)
            let rig = try rig()
            rig.headset.refusesHands = error
            rig.session.start()
            try rig.waitForEnd()
            XCTAssertEqual(rig.states.last, .ended(.headsetUnavailable))
            XCTAssertEqual(steps.filter { $0.hasPrefix("headset.open") }, ["headset.open hands"])
        }
    }

    /// A stop while the headset opens: the cameras stay off, and no second open follows a failed one.
    /// The controllers here are a fake whose close leaves the cameras' side running, so the session
    /// has to look at its own end.
    func testAStopDuringTheOpenLeavesTheCamerasOff() throws {
        for error in [nil, Psvr2Error.busy] {
            events = VrEvents()
            let core = try XCTUnwrap(SenseCore(tracker: XCTUnwrap(Psvr2Tracker())))
            let rig = VrRig([], events: events), gate = DispatchSemaphore(value: 0)
            rig.controllers.hands = { SenseCameras(core: core, foreign: "", setMode: $0, onFed: {}, onLost: { _ in }) }
            (rig.headset.openGate, rig.headset.refusesHands) = (gate, error)
            rig.session.start()
            try rig.waitFor { self.events.all.contains("headset.open hands") }
            rig.session.stop()
            gate.signal()
            try rig.waitFor { self.events.all.contains("headset.close") }
            XCTAssertEqual(steps, ["headset.open hands", "headset.close"])
            try rig.waitForEnd()
        }
    }

    /// The request to switch them on is under way: "off" follows it.
    func testAStopWhileTheCamerasStartSwitchesThemOff() throws {
        let rig = try rig(), gate = DispatchSemaphore(value: 0)
        rig.headset.cameraGates[.controllers] = gate
        rig.session.start()
        try rig.waitFor { self.events.all.contains("cameras 4") }
        rig.session.stop()
        Thread.sleep(forTimeInterval: 0.1)
        XCTAssertFalse(events.all.contains("cameras 0"))
        gate.signal()
        try rig.waitForEnd()
        XCTAssertLessThan(try XCTUnwrap(steps.firstIndex(of: "cameras 4")), try XCTUnwrap(steps.firstIndex(of: "cameras 0")))
        XCTAssertEqual(steps.last, "headset.close")
    }

    // MARK: The end

    /// The lights go off, then the cameras, then the USB session closes and the core's side is
    /// freed. On an unplug the cameras cannot be told, and the log says so.
    func testEachEndPutsOutTheLightsThenTheCamerasThenFrees() throws {
        let ends: [(String, (VrRig) -> Void)] = [
            ("stop", { $0.session.stop() }),
            ("error", { $0.link(0).onEnd?(.hostError) }),
            ("unplug", { rig in
                rig.headset.refusedCameras = [.off]
                rig.headset.onGone?()
            }),
            ("release", { $0.session = nil }),
        ]
        for (name, end) in ends {
            events = VrEvents()
            library = HandLibrary(events)
            bus = FakeSenseBus()
            let warned = logged("vr cameras may still be on"), late = logged("may still be lit")
            let rig = try rig()
            let (left, right) = try streaming(rig)
            library.set { $0.offAfterS = 0.2 }
            end(rig)
            try rig.waitForEnd()
            rig.session = nil
            try rig.waitFor { self.events.all.contains { $0.hasPrefix("core freed") } }
            // In the background only after an end that took too long, as a stalled machine makes one.
            XCTAssertEqual(
                events.all.last == "core freed on com.apple.root.utility-qos", logged("may still be lit") > late, name)
            XCTAssertEqual(
                steps.map { $0.hasPrefix("off") ? "off" : $0 },
                ["hands hands-calibration.json", "headset.open hands", "cameras 4",
                 "hands end", "off", "off"] + Array(repeating: "cameras 0", count: name == "unplug" ? 3 : 1)
                    + ["headset.close", "free"], name)
            for device in [left, right] {
                XCTAssertTrue(device.sent.contains { $0.bytes[1] == HandLibrary.offMark }, name)
                XCTAssertEqual(device.log.last, "close", name)
                XCTAssertEqual(device.closes, 1, name)
            }
            XCTAssertEqual(logged("vr cameras may still be on") - warned, name == "unplug" ? 1 : 0, name)
        }
    }

    /// A controller whose light stays on for an hour holds an end up for `handsEndS` at least, and not
    /// for the hour. The core is then freed on a background queue, not on the main thread.
    func testAControllerThatStaysLitDoesNotHoldTheEndForGood() throws {
        let rig = try rig()
        let (left, _) = try streaming(rig)
        library.set { $0.offAfterS = 3600 }
        let begun = Date()
        rig.session.stop()
        try rig.waitFor { left.closes == 1 }
        XCTAssertGreaterThanOrEqual(Date().timeIntervalSince(begun), SenseControllers.handsEndS)
        try rig.waitForEnd()
        XCTAssertEqual(steps.suffix(2), ["cameras 0", "headset.close"])
        XCTAssertEqual(logged("a sense controller may still be lit"), 1)
        rig.session = nil
        try rig.waitFor { self.events.all.contains { $0.hasPrefix("core freed") } }
        XCTAssertEqual(events.all.last, "core freed on com.apple.root.utility-qos")
    }

    /// macOS refuses the report that puts a light off: it goes again before the controller is released.
    func testARefusedLightsOffGoesAgain() throws {
        let rig = try rig()
        let (left, _) = try streaming(rig)
        left.refuse(2)
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(left.refused.map { $0[1] }, [HandLibrary.offMark, HandLibrary.offMark])
        XCTAssertEqual(left.sent.last?.bytes[1], HandLibrary.offMark)
        XCTAssertEqual(left.log.last, "close")
    }

    /// The end of the USB session cuts the request off, and the next one gets through.
    func testCamerasThatRefuseToStopAreAskedAgain() throws {
        let rig = try rig()
        _ = try streaming(rig)
        rig.headset.cameraRefusals = 2
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(steps.suffix(4), ["cameras 0", "cameras 0", "cameras 0", "headset.close"])
        XCTAssertEqual(logged("vr cameras may still be on"), 0)
    }

    /// The motors do not run on for the second the lights take: their stop goes out before the "off".
    func testTheMotorsStopBeforeTheLights() throws {
        let rig = try rig()
        let (left, _) = try streaming(rig)
        var o = PunktfunkVrOutput.silence(.left)
        (o.pulse, o.frequency_hz, o.amplitude, o.remaining_us) = (1, 160, 1, 10_000_000)
        rig.link(0).outputs = [o]
        try rig.waitFor { left.amplitudes.last == 255 }
        library.set { $0.offAfterS = 0.5 }
        rig.session.stop()
        try rig.waitForEnd()
        let sent = left.sent
        let runs = try XCTUnwrap(sent.lastIndex { $0.bytes[5] == 255 })
        let stop = try XCTUnwrap(sent[runs...].first { $0.bytes[5] == 0 })
        XCTAssertNotEqual(stop.bytes[1], HandLibrary.offMark)
        XCTAssertTrue(sent.contains { $0.bytes[1] == HandLibrary.offMark })
    }

    /// Controller rumble off, in the middle of a pulse: the controller gets one report that stops the
    /// motor and keeps the trigger's effect, and from there every light command and no vibration.
    func testControllerRumbleOffKeepsTheLightCommands() throws {
        setControllerRumble(true)
        let rig = try rig()
        let (left, _) = try streaming(rig)
        var o = PunktfunkVrOutput.silence(.left)
        (o.frequency_hz, o.amplitude, o.remaining_us, o.trigger_effect.0) = (160, 1, 10_000_000, 0x21)
        func play(_ pulse: UInt8) {
            o.pulse = pulse
            rig.link(0).outputs = [o]
        }
        play(1)
        try rig.waitFor { left.amplitudes.last == 255 }
        let before = left.sent.count
        setControllerRumble(false)
        try rig.waitFor { left.sent.count == before + 1 }
        XCTAssertEqual(left.amplitudes.last, 0)
        XCTAssertEqual(left.effects.last?.first, 0x21)
        for n in 1...3 {
            play(UInt8(n + 1))
            library.set { $0.waiting = [.left] }
            try rig.waitFor { left.sent.count == before + 1 + n }
        }
        // The library's light command, whole: the fake makes it of zeros.
        XCTAssertEqual(left.sent.suffix(3).map(\.bytes), Array(repeating: [UInt8](repeating: 0, count: 78), count: 3))
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// Sleep waits on the main thread, for the lights and the cameras too, past `releaseWaitS`.
    func testTheWaitForTheControllersCoversTheCameras() throws {
        let rig = try rig(releaseWaitS: 0.01)
        _ = try streaming(rig)
        library.set { $0.offAfterS = 0.3 }
        rig.session.stop()
        rig.session.waitForControllers()
        XCTAssertTrue(events.all.contains("cameras 0"))
        try rig.waitForEnd()
    }

    /// The limits of an end with hands add up to less than a quit waits for.
    @MainActor
    func testTheEndFitsAQuit() {
        XCTAssertLessThan(VrStreamSession.releaseWaitS + VrStreamSession.handsWaitS, VrStreamDriver.quitWaitS)
    }

    /// Lights that never go off and a headset that never answers, then a controller's last write
    /// that never ends too. The stream ends all the same, and the log says what may still be on. The
    /// headset is closed once the cameras or the whole end had their time.
    @MainActor
    func testAnEndComesWhenNothingAnswers() throws {
        for stalled in [false, true] {
            events = VrEvents()
            (library, bus) = (HandLibrary(events), FakeSenseBus())
            let warned = logged("vr cameras may still be on: no answer"), late = logged("not given back in time")
            let rig = try rig(releaseWaitS: VrStreamSession.releaseWaitS)
            let (left, right) = try streaming(rig)
            let camera = DispatchSemaphore(value: 0), write = DispatchSemaphore(value: 0)
            defer { [camera, write].forEach { $0.signal() } }
            rig.headset.cameraGates[.off] = camera
            library.set { $0.offAfterS = 3600 }
            if stalled {
                // The motor's stop is the write that hangs.
                var o = PunktfunkVrOutput.silence(.right)
                (o.pulse, o.frequency_hz, o.amplitude, o.remaining_us) = (1, 160, 1, 10_000_000)
                rig.link(0).outputs = [o]
                try rig.waitFor { right.amplitudes.last == 255 }
                right.stallNextWrite(until: write)
            }
            rig.session.stop()
            try rig.waitFor { left.closes == 1 }
            let closed = events.all.contains("headset.close")
            let gaveUp = logged("vr cameras may still be on: no answer") > warned
            try rig.waitForEnd()
            XCTAssertTrue(
                !closed || gaveUp || logged("not given back in time") > late, "the cameras still have their time")
            XCTAssertEqual(right.closes, stalled ? 0 : 1)
            // A late end does not wait for the cameras.
            try rig.waitFor { logged("vr cameras may still be on: no answer") > warned }
            XCTAssertEqual(logged("vr cameras may still be on: no answer") - warned, 1)
        }
    }

    func testTheLogLineHasEachNumber() {
        var s = PunktfunkPsvr2Hands()
        (s.exposures, s.headset) = (900, UInt8(PUNKTFUNK_PSVR2_HEADSET_SAME))
        (s.left.seen, s.left.restarts, s.left.light_delay_us) = (800, 1, 12_070)
        (s.right.seen, s.right.restarts, s.right.light_delay_us) = (700, 2, -1)
        XCTAssertEqual(
            SenseCameras.line(s, dropped: 5),
            "vr hands solved=900 dropped=5 headset=same left_seen=800 left_restarts=1 left_light_delay_us=12070 "
                + "right_seen=700 right_restarts=2 right_light_delay_us=-1")
        s.headset = UInt8(PUNKTFUNK_PSVR2_HEADSET_FOREIGN)
        XCTAssertTrue(SenseCameras.line(s, dropped: 0).contains("headset=foreign"))
        s.headset = UInt8(PUNKTFUNK_PSVR2_HEADSET_UNKNOWN)
        XCTAssertTrue(SenseCameras.line(s, dropped: 0).contains("headset=unknown"))
    }
}

/// What a test sets for `FakeHandsCore` and reads from it. Apart from it, so a test does not keep
/// the core from being freed.
private final class HandLibrary: @unchecked Sendable {
    /// The second byte of a report that puts the lights off.
    static let offMark: UInt8 = 0xEE

    struct State {
        var events: VrEvents
        var linked = true
        var answer = PUNKTFUNK_STATUS_OK.rawValue
        var status = PunktfunkPsvr2Hands()
        var running = false
        /// When the "off" of each lit controller is due, from the end on.
        var offNs: Int64?
        var offAfterS = 0.0
        var lit: Set<SenseHand> = []
        /// How soon it wants to be asked again.
        var askAgainS = 0.1
        /// Hands with a light command to send.
        var waiting: Set<SenseHand> = []
        var fed: [(source: Int32, ns: Int64, queue: String)] = []
        /// Holds each solve, and each motion calibration, until signalled or for a minute.
        var solve: DispatchSemaphore?
        var calibrating: DispatchSemaphore?
        var calibrates = false
    }

    private let lock: OSAllocatedUnfairLock<State>
    init(_ events: VrEvents) { lock = OSAllocatedUnfairLock(uncheckedState: State(events: events)) }
    var now: State { lock.withLockUnchecked { $0 } }
    @discardableResult
    func set<T>(_ change: (inout State) -> T) -> T { lock.withLockUnchecked(change) }
}

/// The core with a hand library that answers as the test says, in the order the C ABI gives.
private final class FakeHandsCore: SenseCore, @unchecked Sendable {
    private let library: HandLibrary
    private let events: VrEvents

    init?(_ library: HandLibrary, tracker: Psvr2Tracker) {
        (self.library, events) = (library, library.now.events)
        super.init(tracker: tracker) { [events] in
            events.add("core freed on \(String(cString: __dispatch_queue_get_label(nil)))")
            punktfunk_psvr2_controllers_free($0)
        }
    }

    deinit { events.add("free") }

    override var hasHands: Bool { library.now.linked }

    override func startHands(_ path: String) -> Int32 {
        events.add("hands \((path as NSString).lastPathComponent)")
        return library.set {
            $0.running = $0.answer == PUNKTFUNK_STATUS_OK.rawValue
            return $0.answer
        }
    }

    override func learnHands(_ store: String?) -> Int32 {
        events.add("learn \(store ?? "-")")
        return library.set {
            $0.running = $0.answer == PUNKTFUNK_STATUS_OK.rawValue
            return $0.answer
        }
    }

    override func endHands() {
        events.add("hands end")
        library.set { $0.offNs = Int64(Psvr2Device.now()) + Int64($0.offAfterS * 1e9) }
    }

    override func handsStatus(at ns: Int64) -> PunktfunkPsvr2Hands? {
        library.set { $0.running ? $0.status : nil }
    }

    override func feed(_ source: Int32, _ bytes: UnsafeRawBufferPointer, at ns: Int64) -> Bool {
        guard source >= PUNKTFUNK_PSVR2_SOURCE_LIGHTS else { return super.feed(source, bytes, at: ns) }
        let queue = String(cString: __dispatch_queue_get_label(nil))
        let solve = library.set {
            $0.fed.append((source, ns, queue))
            return $0.solve
        }
        _ = solve?.wait(timeout: .now() + 60)
        return true
    }

    override func calibrate(_ hand: SenseHand, _ a: [UInt8], _ b: [UInt8]) -> Bool {
        let held = library.set {
            $0.calibrates = true
            return $0.calibrating
        }
        _ = held?.wait(timeout: .now() + 60)
        return true
    }

    override func detach(_ hand: SenseHand) {
        super.detach(hand)
        library.set { _ = $0.lit.remove(hand) }
    }

    /// The library is asked at least every 100 ms while it runs, and sees its end only then.
    override func nextOutput(_ hand: SenseHand, at ns: Int64) -> (report: [UInt8]?, due: Int64) {
        let own = super.nextOutput(hand, at: ns)
        guard own.report == nil, library.now.running else { return own }
        let (report, off) = library.set { s -> ([UInt8]?, Bool) in
            var report = [UInt8](repeating: 0, count: 78)
            if let offNs = s.offNs {
                let off = ns >= offNs && s.lit.remove(hand) != nil
                if s.lit.isEmpty { s.running = false }
                report[1] = HandLibrary.offMark
                return (off ? report : nil, off)
            }
            return (s.waiting.remove(hand) == nil ? nil : report, false)
        }
        if off { events.add("off \(hand)") }
        return (report, min(own.due, ns + Int64(library.now.askAgainS * 1e9)))
    }
}
#endif
