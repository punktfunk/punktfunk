// The VR stream's wiring with fakes for the headset, the presenter, the connection and the redial
// budget: the start order, every end and its teardown, the frames' tracking generations and the
// poses. No hardware and no host.

#if os(macOS)
import CoreVideo
import os
import PunktfunkCore
import simd
import XCTest
@testable import PunktfunkKit

final class VrStreamSessionTests: XCTestCase {
    // MARK: Start

    func testThePresenterRunsBeforeTheConnect() throws {
        let rig = VrRig([.success(FakeVrLink())])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        XCTAssertEqual(rig.events.all, ["headset.open", "presenter.start", "dial", "link.start"])
        XCTAssertEqual(rig.states.all, [.openingHeadset, .connecting, .streaming])
        XCTAssertEqual(rig.asked.last, rig.headset.optics.headset(refreshMilliHz: [90_000]))
        rig.session.stop()
        try rig.waitForEnd()
    }

    func testAPlainAnswerEndsTheStreamWithNothingSubmitted() throws {
        let plain = FakeVrLink(eyeSize: nil)
        let rig = VrRig([.success(plain)])
        rig.session.start()
        try rig.waitForEnd()
        XCTAssertEqual(rig.states.last, .ended(.hostAnsweredPlain))
        XCTAssertFalse(rig.events.all.contains("link.start"))
        plain.frame(renderPose: nil)
        XCTAssertTrue(rig.presenter.submitted.isEmpty)
        rig.assertTeardown(links: 1)
    }

    // MARK: Ends

    func testEachEndTearsDownInOrderOnce() throws {
        let cases: [(VrStreamEnd, (VrRig) -> Void)] = [
            (.stopped, { $0.session.stop() }),
            (.headsetLeft, { $0.headset.onGone?() }),
            (.displayGone, { rig in MainActor.assumeIsolated { rig.presenter.onEnd?(.displayGone) } }),
            (.hostEnded, { $0.link(0).onEnd?(false) }),
            (.connectionLost, { $0.link(0).onEnd?(true) }),
        ]
        for (reason, trigger) in cases {
            let rig = VrRig([.success(FakeVrLink())])
            rig.session.start()
            try rig.waitFor { rig.states.last == .streaming }
            trigger(rig)
            try rig.waitForEnd()
            XCTAssertEqual(rig.states.last, .ended(reason), "\(reason)")
            rig.assertTeardown(links: 1)
        }
    }

    func testEndsBeforeStreaming() throws {
        let noHeadset = VrRig([])
        noHeadset.headset.fails = true
        noHeadset.session.start()
        try noHeadset.waitForEnd()
        XCTAssertEqual(noHeadset.states.last, .ended(.headsetUnavailable))
        XCTAssertEqual(noHeadset.events.all, ["headset.open", "headset.close"])

        let noDisplay = VrRig([])
        noDisplay.presenter.fails = true
        noDisplay.session.start()
        try noDisplay.waitForEnd()
        XCTAssertEqual(noDisplay.states.last, .ended(.displayUnavailable))
        XCTAssertFalse(noDisplay.events.all.contains("dial"))
        noDisplay.assertTeardown(links: 0)

        let noHost = VrRig([.failure(PunktfunkClientError.connectFailed)])
        noHost.session.start()
        try noHost.waitForEnd()
        XCTAssertEqual(noHost.states.last, .ended(.connectFailed))
        noHost.assertTeardown(links: 0)
    }

    func testALostLinkRedialsWithTheWaitingRoomUp() throws {
        let rig = VrRig([.success(FakeVrLink()), .success(FakeVrLink())], waits: [.zero])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        rig.link(0).onEnd?(true)
        try rig.waitFor { rig.events.all.filter { $0 == "link.start" }.count == 2 }
        try rig.waitFor { rig.states.last == .streaming }
        XCTAssertEqual(rig.states.all.suffix(2), [.reconnecting, .streaming])
        XCTAssertFalse(rig.events.all.contains("presenter.stop"))
        XCTAssertEqual(rig.redial.streamedCount, 2)
        // A redial that fails asks the budget again; a spent budget is a lost connection.
        rig.link(1).onEnd?(true)
        try rig.waitForEnd()
        XCTAssertEqual(rig.states.last, .ended(.connectionLost))
        rig.assertTeardown(links: 2)
    }

    func testEndsThatRaceTearDownOnce() throws {
        for _ in 0..<20 {
            let rig = VrRig([.success(FakeVrLink())])
            rig.session.start()
            try rig.waitFor { rig.states.last == .streaming }
            let link = rig.link(0)
            DispatchQueue.concurrentPerform(iterations: 4) { i in
                switch i {
                case 0: rig.session.stop()
                case 1: rig.headset.onGone?()
                case 2: link.onEnd?(false)
                default: rig.presenter.onEnd?(.displayGone)
                }
            }
            rig.session.stop()
            try rig.waitForEnd()
            XCTAssertEqual(rig.states.all.filter { if case .ended = $0 { true } else { false } }.count, 1)
            rig.assertTeardown(links: 1)
        }
    }

    // MARK: Frames

    func testFramesCarryTheGenerationOfTheirPredictedTime() throws {
        let rig = VrRig([.success(FakeVrLink())])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let t0 = Int64(Psvr2Device.now())
        rig.presenter.refresh(generation: 1, at: t0)
        rig.presenter.refresh(generation: 2, at: t0 + 1_000_000_000)
        let link = rig.link(0)
        link.frame(predictedUptimeNs: t0 + 500_000_000)
        link.frame(predictedUptimeNs: t0 + 950_000_000)
        link.frame(predictedUptimeNs: t0 + 1_500_000_000)
        link.frame(renderPose: nil)
        let got = rig.presenter.submitted
        XCTAssertEqual(got.map(\.generation), [1, nil, 2, nil])
        XCTAssertEqual(got.map { $0.renderPose != nil }, [true, true, true, false])
        let s = rig.session.stats()
        XCTAssertEqual(s.framesReceived, 4)
        XCTAssertEqual(s.framesWithoutRenderPose, 1)
        XCTAssertEqual(s.framesHeldForGeneration, 1)
        XCTAssertEqual(s.eyeWidth, 2000)
        XCTAssertEqual(s.codec, .hevc)
        rig.session.stop()
        try rig.waitForEnd()
        link.frame(renderPose: nil)
        XCTAssertEqual(rig.presenter.submitted.count, 4, "no frame after the end")
    }

    func testTheGenerationLogAtItsBoundaries() {
        let g: Int64 = 100
        var log = VrGenerationLog()
        XCTAssertNil(log.generation(at: 0, guardNs: g))
        log.note(1, at: 1000)
        log.note(2, at: 2000)
        XCTAssertNil(log.generation(at: 1000 - g - 1, guardNs: g), "before the first change")
        XCTAssertNil(log.generation(at: 1000 + g - 1, guardNs: g))
        XCTAssertEqual(log.generation(at: 1000 + g, guardNs: g), 1)
        XCTAssertEqual(log.generation(at: 2000 - g, guardNs: g), 1)
        XCTAssertNil(log.generation(at: 2000 - g + 1, guardNs: g))
        XCTAssertNil(log.generation(at: 2000, guardNs: g))
        XCTAssertNil(log.generation(at: 2000 + g - 1, guardNs: g))
        XCTAssertEqual(log.generation(at: 2000 + g, guardNs: g), 2)
        XCTAssertEqual(log.generation(at: .max, guardNs: g), 2)
        XCTAssertNil(log.generation(at: .min, guardNs: g))
        // Past its capacity the log forgets the oldest changes, and their times map to none.
        for i in 3...10 { log.note(UInt64(i), at: Int64(i) * 1000) }
        XCTAssertNil(log.generation(at: 2500, guardNs: g))
        XCTAssertEqual(log.generation(at: 3500, guardNs: g), 3)
    }

    func testTheClocksConvertBothWays() {
        let host = VrClock.hostNs(uptimeNs: 5_000, offsetNs: 7, realNow: 1_000_000, upNow: 4_000)
        XCTAssertEqual(host, 1_001_007)
        XCTAssertEqual(VrClock.uptimeNs(hostNs: UInt64(host), offsetNs: 7, realNow: 1_000_000, upNow: 4_000), 5_000)
        _ = VrClock.uptimeNs(hostNs: .max, offsetNs: .min, realNow: .max, upNow: .min) // wraps, no trap
    }

    // MARK: Poses

    func testOnePosePerRefreshWhileStreamingAndNoneAfterTheEnd() throws {
        let link = FakeVrLink(offsetNs: 5_000_000_000)
        let rig = VrRig([.success(link)])
        let gate = DispatchSemaphore(value: 0)
        rig.dialGate = gate
        rig.session.start()
        try rig.waitFor { rig.events.all.contains("dial") }
        rig.presenter.refresh(generation: 1, at: Int64(Psvr2Device.now()))
        Thread.sleep(forTimeInterval: 0.05)
        XCTAssertTrue(link.sent.isEmpty, "no pose before a link is up")
        gate.signal()
        try rig.waitFor { rig.states.last == .streaming }
        for k in 1...10 {
            let at = Int64(Psvr2Device.now()) + 10_000_000
            rig.presenter.refresh(generation: 1, at: at)
            try rig.waitFor { link.sent.count == k }
            let expected = VrClock.hostNs(uptimeNs: at, offsetNs: 5_000_000_000)
            XCTAssertLessThan(abs(Int64(link.sent[k - 1].sampleNs) - expected), 1_000_000)
        }
        let pose = try XCTUnwrap(link.sent.last)
        XCTAssertNotNil(pose.head)
        XCTAssertNil(pose.left)
        XCTAssertNil(pose.right)
        XCTAssertNil(pose.eyes)
        XCTAssertEqual(pose.photonLatencyUs, UInt32((VrPresenter.photonDelayRefreshes / 90 * 1e6).rounded()))
        XCTAssertEqual(pose.lensDistanceM, 0.063, accuracy: 1e-6)
        XCTAssertEqual(rig.session.stats().posesSent, 10)
        rig.session.stop()
        try rig.waitForEnd()
        for _ in 0..<5 { rig.presenter.refresh(generation: 1, at: Int64(Psvr2Device.now())) }
        Thread.sleep(forTimeInterval: 0.05)
        XCTAssertEqual(link.sent.count, 10)
    }
}

// MARK: - Fakes

/// What the fakes did, in order.
final class VrEvents: @unchecked Sendable {
    private let lock = NSLock()
    private var list: [String] = []
    func add(_ e: String) { lock.withLock { list.append(e) } }
    var all: [String] { lock.withLock { list } }
}

/// One session over the fakes, with every state it reported.
final class VrRig: @unchecked Sendable {
    let events = VrEvents()
    let headset: FakeVrHeadset
    let presenter: FakeVrPresenter
    let redial: FakeVrRedial
    private(set) var session: VrStreamSession!
    private let lock = NSLock()
    private var pending: [Result<FakeVrLink, Error>]
    private var dialed: [FakeVrLink] = []
    private var heard: [VrStreamState] = []
    private var asks: [VrHeadset] = []
    /// Holds each dial until signalled.
    var dialGate: DispatchSemaphore?

    init(_ links: [Result<FakeVrLink, Error>], waits: [Duration] = []) {
        headset = FakeVrHeadset(events: events)
        presenter = FakeVrPresenter(events: events)
        redial = FakeVrRedial(waits: waits)
        pending = links
        let presenter = presenter
        session = VrStreamSession(
            refreshHz: 90, headset: headset, makePresenter: { _ in presenter },
            dial: { [unowned self] ask in try self.dial(ask) }, redial: redial,
            onState: { [unowned self] state in self.lock.withLock { self.heard.append(state) } })
    }

    private func dial(_ ask: VrHeadset) throws -> VrStreamLink {
        events.add("dial")
        dialGate?.wait()
        let next = lock.withLock { () -> Result<FakeVrLink, Error>? in
            asks.append(ask)
            return pending.isEmpty ? nil : pending.removeFirst()
        }
        guard let next else { throw PunktfunkClientError.connectFailed }
        let link = try next.get()
        link.events = events
        lock.withLock { dialed.append(link) }
        return link
    }

    var states: States { States(all: lock.withLock { heard }) }
    var asked: [VrHeadset] { lock.withLock { asks } }
    func link(_ i: Int) -> FakeVrLink { lock.withLock { dialed[i] } }

    struct States {
        let all: [VrStreamState]
        var last: VrStreamState? { all.last }
    }

    /// Spins the main run loop, which the session's main-thread steps need.
    func waitFor(_ timeout: TimeInterval = 5, _ condition: () -> Bool) throws {
        let end = Date() + timeout
        while !condition() {
            guard Date() < end else { throw VrTimeout() }
            RunLoop.main.run(until: Date() + 0.005)
        }
    }

    func waitForEnd() throws {
        try waitFor { if case .ended = self.states.last { true } else { false } }
    }

    /// Every link was closed once, then the presenter stopped and the USB session closed, once.
    func assertTeardown(links: Int, file: StaticString = #filePath, line: UInt = #line) {
        let steps = events.all.filter { ["link.close", "presenter.stop", "headset.close"].contains($0) }
        XCTAssertEqual(steps, Array(repeating: "link.close", count: links) + ["presenter.stop", "headset.close"],
                       file: file, line: line)
    }
}

struct VrTimeout: Error {}

final class FakeVrHeadset: VrHeadsetPort, @unchecked Sendable {
    let events: VrEvents
    let optics = Psvr2Optics(distortion: Psvr2Distortion(params: .zero, version: 4), ipdMM: 63)
    var fails = false
    private(set) var onGone: (@Sendable () -> Void)?

    init(events: VrEvents) { self.events = events }

    func open(onGone: @escaping @Sendable () -> Void) throws -> Psvr2Optics {
        events.add("headset.open")
        if fails { throw Psvr2Error.notFound }
        self.onGone = onGone
        return optics
    }

    func close() { events.add("headset.close") }
    var ipdMM: UInt8 { 63 }
}

final class FakeVrPresenter: VrPresenting, @unchecked Sendable {
    struct Submit {
        let renderPose: VrRenderPose?
        let generation: UInt64?
    }

    let events: VrEvents
    var fails = false
    private(set) var onRefresh: ((Psvr2Pose, Int64) -> Void)?
    private(set) var onEnd: ((VrPresenterError) -> Void)?
    private let lock = NSLock()
    private var submits: [Submit] = []

    init(events: VrEvents) { self.events = events }

    @MainActor
    func start(refreshHz: Int, onRefresh: ((Psvr2Pose, Int64) -> Void)?,
               onEnd: ((VrPresenterError) -> Void)?) throws {
        events.add("presenter.start")
        if fails { throw VrPresenterError.noDisplay }
        self.onRefresh = onRefresh
        self.onEnd = onEnd
    }

    @MainActor func stop() { events.add("presenter.stop") }

    func submit(_ image: ReadyImage, renderPose: VrRenderPose?, trackingGeneration: UInt64?) {
        lock.withLock { submits.append(Submit(renderPose: renderPose, generation: trackingGeneration)) }
    }

    func stats() -> VrPresentStats { VrPresentStats() }

    var submitted: [Submit] { lock.withLock { submits } }

    /// One refresh, as the presenter's link thread makes it.
    func refresh(generation: UInt64, at ns: Int64) {
        let pose = Psvr2Pose(
            trackingGeneration: generation, poseAgeNs: 0, position: SIMD3(0, 1.6, 0),
            orientation: simd_quatf(ix: 0, iy: 0, iz: 0, r: 1), linearVelocity: nil,
            angularVelocity: nil, predicted: true)
        onRefresh?(pose, ns)
    }
}

final class FakeVrLink: VrStreamLink, @unchecked Sendable {
    var events: VrEvents?
    let eyeSize: (width: UInt32, height: UInt32)?
    let codec = VideoCodec.hevc
    let clockOffsetNs: Int64
    private(set) var onFrame: (@Sendable (ReadyImage, VrRenderPose?) -> Void)?
    private(set) var onEnd: (@Sendable (Bool) -> Void)?
    private let lock = NSLock()
    private var poses: [VrPose] = []

    init(eyeSize: (width: UInt32, height: UInt32)? = (2000, 2040), offsetNs: Int64 = 0) {
        self.eyeSize = eyeSize
        clockOffsetNs = offsetNs
    }

    @MainActor
    func start(onFrame: @escaping @Sendable (ReadyImage, VrRenderPose?) -> Void,
               onEnd: @escaping @Sendable (Bool) -> Void) {
        events?.add("link.start")
        self.onFrame = onFrame
        self.onEnd = onEnd
    }

    func send(_ pose: VrPose) -> Bool {
        lock.withLock { poses.append(pose) }
        return true
    }

    func close() { events?.add("link.close") }

    var sent: [VrPose] { lock.withLock { poses } }

    /// One decoded frame, as a decoder's callback thread hands it on.
    func frame(renderPose: VrRenderPose?) {
        var buffer: CVPixelBuffer?
        CVPixelBufferCreate(nil, 16, 16, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, nil, &buffer)
        onFrame?(.video(buffer!, isHDR: false), renderPose)
    }

    /// A frame whose trailer predicted it for `ns` on this Mac's uptime clock.
    func frame(predictedUptimeNs ns: Int64) {
        var c = PunktfunkVrRenderPose()
        c.predicted_ns = UInt64(VrClock.hostNs(uptimeNs: ns, offsetNs: clockOffsetNs))
        c.orientation = (1, 0, 0, 0)
        frame(renderPose: VrRenderPose(c))
    }
}

final class FakeVrRedial: VrRedialPolicy {
    private let lock = NSLock()
    private var waits: [Duration]
    private var streams = 0

    init(waits: [Duration]) { self.waits = waits }

    func next() -> Duration? { lock.withLock { waits.isEmpty ? nil : waits.removeFirst() } }
    func streamed() { lock.withLock { streams += 1 } }
    var streamedCount: Int { lock.withLock { streams } }
}
#endif
