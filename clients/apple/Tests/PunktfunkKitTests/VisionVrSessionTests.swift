// The life of a VR stream on a Vision Pro, with fakes for the presenter, the connection, the controllers
// and the redial budget: the dial, frames, states, outputs, the card, redials, every end, and what a stream
// leaves behind. No headset and no host.

#if os(macOS)
import os
import PunktfunkCore
import simd
import XCTest
@testable import PunktfunkKit

final class VisionVrSessionTests: XCTestCase {
    // MARK: Start and dial

    func testTheWaitingRoomComesBeforeTheDial() throws {
        let rig = VisionRig([.success(FakeVrLink())])
        rig.session?.start()
        try rig.waitFor { rig.space.started }
        try rig.spin(0.1)
        XCTAssertEqual(rig.space.card, VrWords(headline: "Connecting to Desk…"))
        XCTAssertEqual(rig.events.all, ["space.start"], "the host is asked only for a headset that is described")
        rig.space.describe()
        try rig.waitFor { rig.events.all.contains("link.start") }
        XCTAssertEqual(rig.events.all, ["space.start", "dial", "controllers.open", "link.start", "pads.start"])
        XCTAssertEqual(rig.asks.count, 1)
        let ask = try XCTUnwrap(rig.asks.first)
        XCTAssertEqual([ask.width, ask.height, ask.milliHz], [4000, 2040, 100_000], "both eyes side by side, at the display's rate")
        XCTAssertEqual(ask.headset, FakeVrSpace.headset)
        try rig.waitFor { rig.space.card == VrWords(headline: "Starting SteamVR on the host…") }
        try rig.stop()
    }

    // MARK: Frames

    /// A frame goes on with its render pose, its shape and the tracking generation in force at its predicted
    /// time, and with none near a generation's start or without a pose.
    func testFramesCarryPoseGenerationAndShape() throws {
        let link = FakeVrLink(offsetNs: 5_000_000_000), rig = try VisionRig.streaming([.success(link)])
        let t0 = VrClock.uptimeNowNs()
        rig.space.refresh(generation: 1, at: t0)
        rig.space.refresh(generation: 2, at: t0 + 1_000_000_000)
        func frame(_ ms: Int64, shape: SIMD2<Float> = VrShape.flat) -> VrRenderPose {
            let pose = VrRenderPose.predicted(forUptimeNs: t0 + ms * 1_000_000, offsetNs: 5_000_000_000, shape: shape)
            link.frame(renderPose: pose)
            return pose
        }
        let poses = [frame(500, shape: [0.5, 0.25]), frame(900), frame(1100, shape: [0.9, 0.9]), frame(1500)]
        link.frame(renderPose: nil)
        let got = rig.space.submitted
        XCTAssertEqual(got.map(\.renderPose), poses + [nil])
        XCTAssertEqual(got.map(\.generation), [1, nil, nil, 2, nil])
        XCTAssertEqual(got.map(\.shape), [[0.5, 0.25], .zero, .zero, .zero, .zero], "over the strongest shape is flat")
        try rig.stop()
    }

    func testAFrameOfTheOlderLinkIsDropped() throws {
        let old = FakeVrLink(), rig = try VisionRig.streaming([.success(old), .success(FakeVrLink())], waits: [.zero])
        old.onEnd?(.connectionLost)
        try rig.waitFor { rig.starts == 2 }
        old.frame(renderPose: nil)
        XCTAssertEqual(rig.space.submitted.count, 0)
        rig.link(1).frame(renderPose: nil)
        XCTAssertEqual(rig.space.submitted.count, 1)
        try rig.stop()
    }

    // MARK: States

    /// One state a refresh, with the head as the presenter gave it, the refresh's moment in host time, and
    /// the controllers for the same moment. The host's clock is read anew for each.
    func testEachRefreshSendsTheHeadAndTheControllers() throws {
        let link = FakeVrLink(offsetNs: 7_000_000_000), rig = try VisionRig.streaming([.success(link)])
        rig.controllers.trigger = 0.5
        let at = VrClock.uptimeNowNs() + 30_000_000
        rig.space.refresh(generation: 1, at: at - 10_000_000, x: 0)
        try rig.waitFor { link.sent.count == 1 }
        rig.space.refresh(generation: 1, at: at, x: 0.02)
        try rig.waitFor { link.sent.count == 2 }
        let state = try XCTUnwrap(link.sent.last), head = try XCTUnwrap(rig.space.poses.last).body
        XCTAssertEqual(state.present, UInt8(PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_HEAD | PUNKTFUNK_VR_STATE_LEFT))
        XCTAssertEqual(state.head.position.0, 0.02)
        XCTAssertEqual(state.head.position.1, 1.6)
        XCTAssertEqual(state.head.linear_velocity.0, 2, accuracy: 0.01, "2 cm in 10 ms")
        XCTAssertEqual(state.head.linear_velocity.0, head.linearVelocity.x)
        XCTAssertEqual(state.head.tracking, VrBody.Tracking.tracked.rawValue)
        XCTAssertEqual(state.lens_distance_m, 0.064, accuracy: 1e-6)
        XCTAssertEqual(state.left.trigger, 0.5)
        let host = VrClock.hostNs(uptimeNs: at, offsetNs: 7_000_000_000)
        XCTAssertEqual(Double(state.pose_ns), Double(host), accuracy: 2e6)
        let ask = try XCTUnwrap(rig.controllers.asked.last)
        XCTAssertEqual(ask.ns, at)
        XCTAssertEqual(ask.ns + ask.toHostNs, Int64(state.pose_ns), "one moment for the head and the hands")
        link.offsetNs = 8_000_000_000
        rig.space.refresh(generation: 1, at: at + 10_000_000)
        try rig.waitFor { link.sent.count == 3 }
        XCTAssertEqual(Double(link.sent[2].pose_ns) - Double(state.pose_ns), 1.01e9, accuracy: 2e6)
        try rig.stop()
    }

    /// Without a head the state is complete all the same: the host takes the head for gone.
    func testARefreshWithoutAPoseSendsTheRest() throws {
        let link = FakeVrLink(), rig = try VisionRig.streaming([.success(link)])
        rig.space.refresh(nil, at: VrClock.uptimeNowNs())
        try rig.waitFor { link.sent.count == 1 }
        XCTAssertEqual(link.sent[0].present, UInt8(PUNKTFUNK_VR_STATE_COMPLETE))
        try rig.stop()
    }

    /// A report sends at once: with the refresh's head until that refresh's moment, then alone.
    func testAReportSendsAtOnce() throws {
        let link = FakeVrLink(), rig = try VisionRig.streaming([.success(link)])
        rig.space.refresh(generation: 1, at: VrClock.uptimeNowNs() + 60_000_000_000)
        try rig.waitFor { link.sent.count == 1 }
        rig.controllers.onReport?()
        try rig.waitFor { link.sent.count == 2 }
        XCTAssertEqual(link.sent[1].pose_ns, link.sent[0].pose_ns)
        rig.space.refresh(generation: 1, at: VrClock.uptimeNowNs() - 1)
        try rig.waitFor { link.sent.count == 3 }
        rig.controllers.onReport?()
        try rig.waitFor { link.sent.count == 4 }
        XCTAssertEqual(link.sent[3].present, 0, "the controllers alone")
        try rig.stop()
    }

    /// Pictures light 50 ms after the time they were drawn for. The stamp goes ahead of the poses by the
    /// Mac's rule, and starts at none on the next link.
    func testTheStampLeadsByTheMacsRule() throws {
        let rig = try VisionRig.streaming([.success(FakeVrLink()), .success(FakeVrLink())], waits: [.zero])
        var rule = VrLead()
        let t0 = VrClock.uptimeNowNs()
        for i in 0..<60 {
            let at = t0 + Int64(i) * 11_000_000
            rig.space.refresh(generation: 1, at: at, drawn: .predicted(forUptimeNs: at - 50_000_000))
            rule.shown(delayNs: 50_000_000)
        }
        XCTAssertGreaterThan(rule.ns, 0)
        func leadNs(_ link: FakeVrLink) throws -> Double {
            let n = link.sent.count, at = VrClock.uptimeNowNs() + 60_000_000_000
            rig.space.refresh(generation: 1, at: at)
            try rig.waitFor { link.sent.count > n && link.sent.last!.pose_ns > UInt64(VrClock.hostNs(uptimeNs: at, offsetNs: 0)) - 1_000_000_000 }
            return Double(VrClock.hostNs(uptimeNs: at, offsetNs: 0)) - Double(link.sent.last!.pose_ns)
        }
        XCTAssertEqual(try leadNs(rig.link(0)), Double(rule.ns), accuracy: 1e6)
        rig.link(0).onEnd?(.connectionLost)
        try rig.waitFor { rig.starts == 2 }
        XCTAssertEqual(try leadNs(rig.link(1)), 0, accuracy: 1e6)
        try rig.stop()
    }

    // MARK: Outputs

    func testTheHostsOutputsPlayAndALostLinkSilencesBoth() throws {
        let link = FakeVrLink(), rig = try VisionRig.streaming([.success(link), .success(FakeVrLink())], waits: [.zero])
        setControllerRumble(true)
        link.outputs = [Self.pulse(.left, 0.7), Self.pulse(.right, 0.3)]
        try rig.waitFor { rig.controllers.played.count == 2 }
        XCTAssertEqual(rig.controllers.played.map(\.amplitude), [0.7, 0.3])
        link.close(quit: false)
        link.onEnd?(.connectionLost)
        try rig.waitFor { rig.controllers.played.count == 4 }
        XCTAssertEqual(rig.controllers.played.dropFirst(2).map(\.hand), [0, 1])
        XCTAssertEqual(rig.controllers.played.dropFirst(2).map(\.amplitude), [0, 0])
        try rig.waitFor { rig.starts == 2 }
        rig.link(1).outputs = [Self.pulse(.right, 0.9)]
        try rig.waitFor { rig.controllers.played.last?.amplitude == 0.9 }
        try rig.stop()
        XCTAssertEqual(rig.controllers.played.count, 5, "the close silences them at the end")
    }

    func testControllerRumbleOffPlaysNoVibration() throws {
        let link = FakeVrLink(), rig = try VisionRig.streaming([.success(link)])
        setControllerRumble(false)
        link.outputs = [Self.pulse(.left, 0.7)]
        try rig.waitFor { !rig.controllers.played.isEmpty }
        XCTAssertEqual(rig.controllers.played.map(\.amplitude), [0])
        try rig.stop()
    }

    private static func pulse(_ hand: SenseHand, _ amplitude: Float) -> PunktfunkVrOutput {
        var output = PunktfunkVrOutput.silence(hand)
        output.amplitude = amplitude
        return output
    }

    // MARK: Redials

    func testALostLinkIsDialedAgainUntilTheBudgetIsSpent() throws {
        let rig = try VisionRig.streaming(
            [.success(FakeVrLink()), .success(FakeVrLink()), .failure(PunktfunkClientError.connectFailed)],
            waits: [.milliseconds(1), .zero])
        try rig.play(rig.link(0)) { rig.space.card == nil }
        rig.link(0).onEnd?(.connectionLost)
        try rig.waitFor { rig.starts == 2 }
        XCTAssertTrue(rig.space.said.contains(VrWords(headline: "Connection lost. Reconnecting…")))
        try rig.waitFor { rig.space.card == VrWords(headline: "Waiting for the picture from Desk…") }
        XCTAssertEqual(rig.asks.count, 2)
        XCTAssertEqual(rig.asks[1].width, 4000)
        XCTAssertEqual(rig.redial.streamedCount, 2)
        XCTAssertEqual(rig.events.all.filter { $0 == "space.start" }.count, 1, "the waiting room stays")
        rig.link(1).onEnd?(.connectionLost)
        try rig.waitForEnd()
        XCTAssertEqual(rig.ends, [.connectionLost])
        XCTAssertEqual([rig.asks.count, rig.redial.nextCount], [3, 3])
    }

    func testARefusedRedialEndsWithItsReason() throws {
        let rig = try VisionRig.streaming(
            [.success(FakeVrLink()), .failure(PunktfunkClientError.rejected(.accessExpired))], waits: [.zero, .zero])
        rig.link(0).onEnd?(.connectionLost)
        try rig.waitForEnd()
        XCTAssertEqual(rig.ends, [.refused(.accessExpired, said: nil)])
        XCTAssertEqual(rig.redial.nextCount, 1)
    }

    /// The two sessions keep the redial rule and the words of a failed dial apart, so this holds them equal.
    func testAFailedDialReadsAsOnTheMac() {
        let errors: [Error] = [
            PunktfunkClientError.connectFailed, PunktfunkClientError.closed, PunktfunkClientError.rejected(.busy),
            PunktfunkClientError.rejected(.denied, said: "no"), PunktfunkClientError.rejected(.accessExpired),
            CancellationError(),
        ]
        for error in errors {
            XCTAssertEqual(VisionVrSession.redials(after: error), VrStreamSession.redials(after: error), "\(error)")
            XCTAssertEqual(VisionVrSession.end(after: error), VrStreamSession.end(after: error), "\(error)")
        }
    }

    // MARK: Ends

    /// Each end says why on the card, gives the link and the controllers back, has the caller dismiss the
    /// space, and stops the drawing only then.
    func testEachEnd() throws {
        let cases: [(end: VrStreamEnd, card: String?, quits: Bool, by: (VisionRig) -> Void)] = [
            (.stopped, nil, true, { $0.session?.stop() }),
            (.spaceClosed, "The VR stream ended — the immersive view was closed", true, { $0.space.end() }),
            (.spaceUnavailable, "Couldn't start VR on this device. Restart it, then try again.", true, { $0.session?.spaceFailed() }),
            (.hostEnded, "Desk ended the stream", false, { $0.link(0).onEnd?(.hostEnded) }),
            (.hostError, "Desk ended the stream with an error", false, { $0.link(0).onEnd?(.hostError) }),
            (.unknown, "The stream from Desk ended", false, { $0.link(0).onEnd?(.unknown) }),
            (.connectionLost, "Lost the connection to Desk", false, { $0.link(0).onEnd?(.connectionLost) }),
            (.refused(.busy, said: "SteamVR stopped"), "Desk: SteamVR stopped", false,
             { $0.link(0).onEnd?(.refused(.busy, said: "SteamVR stopped")) }),
        ]
        for c in cases {
            let rig = try VisionRig.streaming([.success(FakeVrLink())])
            c.by(rig)
            try rig.waitForEnd()
            XCTAssertEqual(rig.ends, [c.end])
            XCTAssertEqual(rig.space.card, c.card.map { VrWords(body: $0) }, "\(c.end)")
            let close = c.quits ? ["controllers.close", "pads.stop", "link.quit", "link.close"]
                : ["pads.stop", "link.close", "controllers.close"]
            XCTAssertEqual(rig.events.all.filter { !$0.hasSuffix("start") && $0 != "dial" && $0 != "controllers.open" },
                           close + ["dismiss", "dismissed", "space.stop"], "\(c.end)")
        }
    }

    func testEndsBeforeStreaming() throws {
        let cases: [(link: Result<FakeVrLink, Error>, end: VrStreamEnd, words: String)] = [
            (.failure(PunktfunkClientError.connectFailed), .connectFailed,
             "Couldn't reach Desk — it may be asleep, or its identity changed since you paired. Pair with it again from its host card."),
            (.failure(PunktfunkClientError.rejected(.denied, said: "Steam is not running")),
             .refused(.denied, said: "Steam is not running"), "Desk: Steam is not running"),
            (.success(FakeVrLink(eyeSize: nil, framesOnStart: 1)), .hostAnsweredPlain, "Desk didn't start a VR stream"),
            (.success(FakeVrLink(startFails: true)), .spaceUnavailable,
             "Couldn't start VR on this device. Restart it, then try again."),
        ]
        for c in cases {
            let rig = VisionRig([c.link], waits: [.zero, .zero])
            rig.session?.start()
            try rig.waitFor { rig.space.started }
            rig.space.describe()
            try rig.waitForEnd()
            XCTAssertEqual(rig.ends, [c.end])
            XCTAssertEqual(rig.space.card, VrWords(body: c.words))
            XCTAssertEqual(rig.asks.count, 1, "a first connect is not repeated")
            XCTAssertEqual(rig.space.submitted.count, 0)
            XCTAssertEqual(rig.events.all.suffix(3), ["dismiss", "dismissed", "space.stop"])
            if case .success(let link) = c.link { XCTAssertTrue(link.isClosed) }
        }
    }

    /// The system's end of the space can come right after a stop, or a stop after it. One end is told.
    func testEndsThatRaceAreOne() throws {
        for _ in 0..<20 {
            let rig = try VisionRig.streaming([.success(FakeVrLink())]), link = rig.link(0)
            DispatchQueue.concurrentPerform(iterations: 3) { i in
                switch i {
                case 0: rig.session?.stop()
                case 1: rig.space.end()
                default: link.onEnd?(.hostEnded)
                }
            }
            try rig.waitForEnd()
            XCTAssertEqual(rig.ends.count, 1)
            XCTAssertEqual(rig.events.all.filter { $0 == "link.close" }.count, 1)
        }
        let rig = try VisionRig.streaming([.success(FakeVrLink())])
        rig.session?.stop()
        rig.space.end()
        try rig.waitForEnd()
        XCTAssertEqual(rig.ends, [.stopped], "an end after a stop means nothing")
    }

    /// A stop in every phase ends the stream once. Nothing reaches a part afterwards, whatever its parts
    /// still tell it, and nothing stays in memory.
    func testAStopInEachPhaseLeavesNothing() throws {
        let gate = DispatchSemaphore(value: 0)
        let phases: [(name: String, reach: (VisionRig) throws -> Void)] = [
            ("before the start", { _ in }),
            ("before the headset is described", { try $0.start() }),
            ("during the dial", { rig in
                rig.dialGate = gate
                try rig.start()
                rig.space.describe()
                try rig.waitFor { rig.asks.count == 1 }
            }),
            ("as the link starts", { rig in
                rig.onLanding = { rig.session?.stop() }
                try rig.start()
                rig.space.describe()
                try rig.waitFor { !rig.ends.isEmpty }
            }),
            ("while streaming", { try $0.stream() }),
            ("while it waits to dial again", { rig in
                try rig.stream()
                rig.link(0).onEnd?(.connectionLost)
                try rig.waitFor { rig.redial.nextCount == 1 }
            }),
        ]
        for phase in phases {
            let rig = VisionRig([.success(FakeVrLink())], waits: [.seconds(3600)])
            try phase.reach(rig)
            rig.session?.stop()
            try rig.waitForEnd()
            if phase.name == "during the dial" { gate.signal() }
            try rig.waitFor { rig.links.count == rig.asks.count && rig.links.allSatisfy(\.isClosed) }
            let events = rig.events.all, said = rig.space.said.count, sent = rig.links.map(\.sent.count)
            XCTAssertEqual(events.filter { $0 == "link.quit" }.count, phase.name.hasPrefix("while it waits") ? 0 : rig.links.count, phase.name)
            rig.session?.start()
            rig.session?.recentred()
            rig.session?.setActive(false)
            rig.session?.setActive(true)
            rig.session?.trackControllersAgain()
            rig.session?.controllerTrackingAllowed()
            rig.session?.stop()
            rig.space.pokeAfterStop()
            rig.controllers.onReport?()
            for link in rig.links { link.frame(renderPose: nil) }
            try rig.spin(0.1)
            XCTAssertEqual(rig.events.all, events, phase.name)
            XCTAssertEqual(rig.space.said.count, said, phase.name)
            XCTAssertEqual(rig.links.map(\.sent.count), sent, phase.name)
            XCTAssertEqual(rig.ends, [.stopped], phase.name)
            weak var session = rig.session
            rig.session = nil
            rig.forgetLinks()
            rig.space.forget()
            if phase.name != "while it waits to dial again" { // the wait holds the session for its hour
                try rig.waitFor { session == nil }
            }
        }
    }

    /// Parts of the link's close run on the main thread, which goes on asking things of the session meanwhile.
    func testACloseThatNeedsTheMainThread() throws {
        for end in [VrStreamEnd.stopped, .hostEnded] {
            let link = FakeVrLink(), rig = try VisionRig.streaming([.success(link)])
            link.closesOnMain = true
            if end == .stopped { rig.session?.stop() } else { link.onEnd?(end) }
            rig.session?.recentred()
            rig.session?.setActive(false)
            rig.session?.trackControllersAgain()
            try rig.waitForEnd()
            XCTAssertEqual(rig.ends, [end])
            XCTAssertEqual(rig.events.all.filter { $0 == "link.close" }.count, 1)
        }
    }

    /// The link stays open for a send under way, and nothing of the caller waits for that.
    func testAnEndWhileASendBlocks() throws {
        let gate = DispatchSemaphore(value: 0)
        let link = FakeVrLink(sendGate: gate), rig = try VisionRig.streaming([.success(link)])
        rig.space.refresh(generation: 1, at: VrClock.uptimeNowNs())
        try rig.waitFor { rig.events.all.contains("link.send.begin") }
        rig.session?.stop()
        try rig.spin(0.1)
        XCTAssertFalse(rig.events.all.contains("link.close"))
        gate.signal()
        try rig.waitForEnd()
        let events = rig.events.all
        XCTAssertLessThan(try XCTUnwrap(events.firstIndex(of: "link.send.end")), try XCTUnwrap(events.firstIndex(of: "link.close")))
        XCTAssertEqual(link.sent.count, 1)
    }

    // MARK: Gamepads

    /// On each link once it streams, and off it before it closes, so what is held down is let go on the host.
    func testTheGamepadsFollowTheLink() throws {
        let rig = try VisionRig.streaming([.success(FakeVrLink()), .success(FakeVrLink())], waits: [.zero])
        rig.link(0).onEnd?(.connectionLost)
        try rig.waitFor { rig.events.all.filter { $0 == "pads.start" }.count == 2 }
        rig.session?.setActive(false)
        rig.session?.setActive(true)
        try rig.stop()
        XCTAssertEqual(rig.events.all.filter { $0.hasPrefix("pads.") || $0 == "link.start" || $0 == "link.close" }, [
            "link.start", "pads.start", "pads.stop", "link.close",
            "link.start", "pads.start", "pads.active false", "pads.active true", "pads.stop", "link.close",
        ])
    }

    @MainActor func testTheGamepadsEndStreamShortcutStops() throws {
        let rig = try VisionRig.streaming([.success(FakeVrLink())])
        try rig.waitFor { rig.pads.endStream != nil }
        rig.pads.endStream?()
        try rig.waitForEnd()
        XCTAssertEqual(rig.ends, [.stopped])
    }

    /// The real ones, on two connections to a demo host one after the other.
    @MainActor func testTheGamepadsRunOnTheConnection() throws {
        let host = try XCTUnwrap(DemoHost(titles: [:]))
        let links = try (0..<2).map { _ in
            try PunktfunkConnection(
                host: "127.0.0.1", port: host.port, width: 640, height: 480, refreshHz: 30, pinSHA256: host.fingerprint,
                videoCodecs: PunktfunkConnection.codecH264, settings: EffectiveSettings())
        }
        defer {
            links.forEach { $0.close() }
            host.stop()
        }
        let pads = VrConnectionPads(), manager = GamepadManager.shared
        var ends = 0
        for (link, isActive) in zip(links, [true, false]) {
            pads.setActive(isActive)
            pads.start(on: VrConnectionLink(link)) { ends += 1 }
            let feedback = try XCTUnwrap(pads.parts.part(GamepadFeedback.self))
            XCTAssertFalse(manager.sides.parked(pads.side))
            XCTAssertTrue(manager.sides.streams.contains(pads.side))
            XCTAssertEqual(feedback.silenced, !isActive, "a stream that starts behind an alert is quiet too")
            pads.setActive(!isActive)
            XCTAssertEqual(feedback.silenced, isActive)
            pads.parts.part(GamepadCapture.self)?.onDisconnectRequest?()
            pads.stop()
            XCTAssertNil(pads.parts.part(GamepadCapture.self))
            XCTAssertFalse(manager.sides.streams.contains(pads.side))
            XCTAssertNil(manager.sides.windows[pads.side])
        }
        XCTAssertEqual(ends, 2)
    }

    // MARK: Recentring and the app behind others

    func testARecentringGoesToThePresenter() throws {
        let rig = try VisionRig.streaming([.success(FakeVrLink())])
        rig.session?.recentred()
        XCTAssertEqual(rig.events.all.last, "space.recentred")
        try rig.stop()
    }

    func testAPermissionGoesToTheControllers() throws {
        let rig = try VisionRig.streaming([.success(FakeVrLink())])
        rig.session?.controllerTrackingAllowed()
        XCTAssertEqual(rig.events.all.last, "controllers.trackingAllowed")
        try rig.stop()
    }

    /// The head's tracking stopped for good: nothing is shown any more, or never was.
    func testALostHeadEndsTheStream() throws {
        let rig = try VisionRig.streaming([.success(FakeVrLink())])
        rig.space.refresh(generation: 1, at: VrClock.uptimeNowNs())
        rig.session?.spaceFailed()
        try rig.waitForEnd()
        XCTAssertEqual(rig.ends, [.spaceClosed])
    }

    /// An alert of the system pauses the space: no refresh comes, and maybe no picture. The card says nothing
    /// of that until somebody sees it, and the stream goes on.
    func testAPausedSpaceSaysNothingFalse() throws {
        let link = FakeVrLink(), rig = try VisionRig.streaming([.success(link)])
        try rig.play(link) { rig.space.card == nil }
        for _ in 0..<10 { try rig.look() }
        XCTAssertNil(rig.space.card, "ten looks without a picture, but nobody was there to see them")
        XCTAssertEqual(rig.ends, [])
        try rig.play(nil) { rig.space.card == VrWords(headline: "Waiting for the picture from Desk…") }
        try rig.play(link) { rig.space.card == nil }
        try rig.stop()
    }

    /// Nobody sees the stream for 60 looks: the headset is off, or an alert stays unanswered.
    func testAnUnseenStreamEnds() throws {
        let rig = try VisionRig.streaming([.success(FakeVrLink())])
        for _ in 0..<59 { try rig.look() }
        rig.space.refresh(generation: 1, at: VrClock.uptimeNowNs())
        for _ in 0..<60 { try rig.look() }
        XCTAssertEqual(rig.ends, [], "the first of them saw the refresh")
        try rig.look()
        try rig.waitForEnd()
        XCTAssertEqual(rig.ends, [.spaceClosed])
        let dark = VisionRig([])
        try dark.start()
        for _ in 0..<60 {
            dark.space.refresh(nil, at: VrClock.uptimeNowNs())
            try dark.look()
        }
        try dark.waitForEnd()
        XCTAssertEqual(dark.ends, [.spaceUnavailable], "without the head's pose the system shows nothing")
    }

    // MARK: The real controllers

    /// `SpatialControllers` in the session, over the fakes of GameController and ARKit.
    private func spatialStream() throws -> (rig: VisionRig, system: FakeSpatialSystem, link: FakeVrLink) {
        let system = FakeSpatialSystem(), link = FakeVrLink()
        let rig = VisionRig([.success(link)], spatial: SpatialControllers(system: system, retryWaitsS: [0.01, 0.01]))
        try rig.start()
        XCTAssertEqual(system.starts, 0, "none is taken before the host has answered")
        try rig.stream()
        try rig.waitFor { system.starts == 1 }
        return (rig, system, link)
    }

    private func take(_ hand: SenseHand, _ system: FakeSpatialSystem, _ rig: VisionRig) throws -> FakeSpatialDevice {
        let device = FakeSpatialDevice(hand, refusals: 0)
        system.connect(device)
        try rig.waitFor { device.isOpen }
        return device
    }

    /// Its first report goes out at once, and each refresh has it in the hand, placed for that refresh.
    func testAControllerFoundLaterIsInTheNextState() throws {
        let (rig, system, link) = try spatialStream(), at = VrClock.uptimeNowNs() + 60_000_000_000
        rig.space.refresh(generation: 1, at: at)
        try rig.waitFor { link.sent.count == 1 }
        XCTAssertEqual(link.sent[0].present, UInt8(PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_HEAD))
        let left = try take(.left, system, rig)
        system.place(left, x: 0.25)
        left.send(SpatialInputs(pressed: .trigger, trigger: 1))
        try rig.waitFor { link.sent.count == 2 }
        rig.space.refresh(generation: 1, at: at + 10_000_000)
        try rig.waitFor { link.sent.count == 3 }
        for state in link.sent.suffix(2) {
            XCTAssertEqual(state.present, UInt8(
                PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_HEAD | PUNKTFUNK_VR_STATE_LEFT | PUNKTFUNK_VR_STATE_LEFT_HAND))
            XCTAssertEqual([state.left.trigger, state.left_hand.position.0], [1, 0.25])
        }
        XCTAssertEqual(system.asked, [at, at + 10_000_000], "for the head's own moment")
        try rig.stop()
    }

    /// The app is not active: the very next state has every button up, without a refresh to carry it, and
    /// nothing goes down until it is active again and the controller changes.
    func testAnAppThatIsNotActiveHoldsNoButton() throws {
        let (rig, system, link) = try spatialStream(), left = try take(.left, system, rig)
        left.send(SpatialInputs(pressed: .trigger, trigger: 1))
        try rig.waitFor { link.sent.count == 1 }
        XCTAssertEqual([UInt8(link.sent[0].left.trigger), link.sent[0].left.edges.0], [1, 1])
        rig.session?.setActive(false)
        try rig.waitFor { link.sent.count == 2 }
        XCTAssertEqual([UInt8(link.sent[1].left.trigger), link.sent[1].left.edges.0], [0, 2])
        left.send(SpatialInputs(pressed: .trigger, trigger: 0.9))
        try rig.waitFor { link.sent.count == 3 }
        XCTAssertEqual([UInt8(link.sent[2].left.trigger), link.sent[2].left.edges.0], [0, 2])
        rig.session?.setActive(true)
        left.send(SpatialInputs(pressed: .trigger, trigger: 1))
        try rig.waitFor { link.sent.count == 4 }
        XCTAssertEqual([UInt8(link.sent[3].left.trigger), link.sent[3].left.edges.0], [1, 3])
        try rig.stop()
    }

    func testATrackingThatStopsIsStartedOnceAgain() throws {
        let (rig, system, _) = try spatialStream(), left = try take(.left, system, rig)
        for n in 1...2 {
            try rig.waitFor { system.runs == n && system.isIdle }
            try rig.spin(0.1)
            XCTAssertEqual(system.follows, Array(repeating: [left.id], count: n))
            rig.session?.trackControllersAgain()
        }
        try rig.waitFor { system.runs == 3 }
        try rig.stop()
    }

    func testTheEndGivesTheControllersBack() throws {
        let (rig, system, _) = try spatialStream(), left = try take(.left, system, rig), right = try take(.right, system, rig)
        rig.session?.stop()
        try rig.waitForEnd()
        try rig.waitFor { system.stops == 1 && !left.isOpen && !right.isOpen }
        XCTAssertEqual([left.closes, right.closes], [1, 1])
    }

    // MARK: The room screen

    private func screen(_ rig: VisionRig) -> [String] {
        rig.events.all.filter { $0.hasPrefix("screen.") || $0.hasPrefix("room.") }
    }

    /// A stream whose host runs a flat game, with one picture of it.
    private func flatGame(_ links: [FakeVrLink] = [FakeVrLink()], waits: [Duration] = []) throws -> VisionRig {
        let rig = try VisionRig.streaming(links.map { .success($0) }, waits: waits)
        XCTAssertEqual(screen(rig), [], "none without a flat game")
        links[0].tell(named: true)
        try rig.waitFor { !links[0].roomScreens.isEmpty }
        links[0].roomScreens[0].picture(FakeVrLink.image())
        XCTAssertEqual(screen(rig), ["screen.shown", "room.start", "screen.picture"])
        return rig
    }

    func testAFlatGameIsOnTheRoomScreen() throws {
        let link = FakeVrLink(), rig = try flatGame([link])
        link.tell(named: false)
        try rig.waitFor { self.screen(rig).last == "room.stop" }
        XCTAssertEqual(screen(rig).suffix(2), ["screen.hidden", "room.stop"])
        link.roomScreens[0].picture(FakeVrLink.image())
        XCTAssertEqual(screen(rig).count, 5, "a late picture would show in the next flat game")
        try rig.stop()
    }

    /// The screen keeps its last picture while the link is lost. The next host may never send a layout.
    func testTheRoomScreenStaysUntilTheNextLinkLands() throws {
        let links = [FakeVrLink(), FakeVrLink()], rig = try flatGame(links, waits: [.zero])
        let gate = DispatchSemaphore(value: 0)
        rig.dialGate = gate
        links[0].onEnd?(.connectionLost)
        try rig.waitFor { rig.asks.count == 2 }
        links[0].roomScreens[0].picture(FakeVrLink.image())
        XCTAssertEqual(screen(rig).count, 3, "no picture of the lost link")
        gate.signal()
        try rig.waitFor { rig.starts == 2 }
        XCTAssertEqual(rig.events.all.filter { $0 == "dial" || $0.hasPrefix("screen.") }.suffix(2), ["dial", "screen.hidden"])
        try rig.stop()
    }

    /// The end's words stand in the waiting room: a card behind the screen can't be read.
    func testTheEndTakesTheRoomScreenAway() throws {
        let rig = try flatGame()
        rig.link(0).onEnd?(.hostEnded)
        try rig.waitForEnd()
        XCTAssertEqual(rig.space.card, VrWords(body: "Desk ended the stream"))
        XCTAssertEqual(screen(rig).last, "screen.hidden")
    }

    /// The card tells of the screen's pictures, and stands over it. The host's notice is read alone: below a
    /// headline its time does not run.
    func testTheCardIsOverTheRoomScreen() throws {
        let link = FakeVrLink(), rig = try flatGame([link])
        try rig.play(nil) { rig.space.card == nil }
        rig.notice = "Steam needs your PIN"
        rig.space.screenWaitS = 9
        let late = VrWords(headline: "Waiting for the picture from Desk…", body: "Steam needs your PIN", overGame: true)
        try rig.play(nil) { rig.space.card == late }
        var looks = 0
        try rig.play(nil) {
            looks += 1
            return looks == 20 // more than a notice has over a game
        }
        XCTAssertEqual(rig.space.card, late)
        rig.space.screenWaitS = 0.1
        try rig.play(nil) { rig.space.card == VrWords(body: "Steam needs your PIN", overGame: true) }
        try rig.play(nil) { rig.space.card == nil }
        try rig.stop()
    }

    // MARK: The card

    /// The Mac's own words, in every state the two sessions share.
    @MainActor func testTheCardSaysWhatTheMacsDoes() {
        let states: [(VisionVrSession.State, VrStreamState)] = [
            (.connecting, .connecting), (.streaming, .streaming), (.reconnecting, .reconnecting),
        ] + [VrStreamEnd.stopped, .spaceClosed, .spaceUnavailable, .hostAnsweredPlain, .connectFailed, .hostEnded, .hostError,
             .refused(.busy, said: nil), .connectionLost, .unknown].map { (.ended($0), .ending($0)) }
        let pictures: [(VisionVrSession.Pictures, VrPictures)] = [(.awaited, .awaited), (.arriving, .arriving), (.stopped, .stopped)]
        for (state, macState) in states {
            for (picture, macPicture) in pictures {
                for notice in [nil, "Steam needs your PIN"] {
                    for overGame in [false, true] {
                        for (screen, macScreen) in [(nil, nil)] + pictures.dropFirst().map({ (Optional($0), Optional($1)) }) {
                            // A stream that ended has no screen.
                            if case .ended = state, screen != nil { continue }
                            let mac = VrStreamDriver.words(
                                macState, pictures: macPicture, roomScreen: macScreen, notice: notice, overGame: overGame, host: "Desk")
                            XCTAssertEqual(
                                VisionVrSession.words(
                                    state, pictures: picture, roomScreen: screen, notice: notice, overGame: overGame, host: "Desk"),
                                mac == VrWords() ? nil : mac, "\(state) \(picture)")
                        }
                    }
                }
            }
        }
    }

    /// Over the message in the app's window: a stream that ran did not fail to connect.
    func testTheTitleOfAnEndIsTrue() {
        let titles: [(String, [VrStreamEnd])] = [
            ("Connection failed", [.connectFailed, .hostAnsweredPlain, .refused(.busy, said: nil)]),
            ("Start in VR", [.spaceUnavailable]),
            ("Stream ended", [.spaceClosed, .connectionLost, .hostEnded, .hostError, .unknown]),
        ]
        for (title, ends) in titles {
            for end in ends { XCTAssertEqual(String(localized: end.alertTitle), title, "\(end)") }
        }
    }

    /// The host's notice stands below the headline while no picture comes, then alone over the game, for its
    /// time.
    func testTheHostsNoticeIsOnTheCard() throws {
        let link = FakeVrLink(), rig = VisionRig([.success(link)])
        rig.notice = "Steam needs your PIN"
        try rig.stream()
        try rig.play(nil) {
            rig.space.card == VrWords(headline: "Starting SteamVR on the host…", body: "Steam needs your PIN")
        }
        try rig.play(link) { rig.space.card == VrWords(body: "Steam needs your PIN", overGame: true) }
        try rig.play(link) { rig.space.card == nil }
        try rig.stop()
    }
}

// MARK: - Fakes

/// One session over the fakes. Its caller's `onEnd` writes "dismiss" and "dismissed".
private final class VisionRig: @unchecked Sendable {
    let events = VrEvents()
    let space: FakeVrSpace
    let controllers: FakeVisionControllers
    let pads: FakeVisionPads
    let redial: FakeVrRedial
    var session: VisionVrSession?
    var notice: String?
    /// Holds each dial until signalled.
    var dialGate: DispatchSemaphore?
    /// Runs as the session takes a link in.
    var onLanding: (() -> Void)?
    private let lock = NSLock()
    private var pending: [Result<FakeVrLink, Error>]
    private var dialed: [FakeVrLink] = []
    private var heard: [VrStreamEnd] = []
    private(set) var asks: [(headset: VrHeadset, width: UInt32, height: UInt32, milliHz: UInt32)] = []

    init(_ links: [Result<FakeVrLink, Error>], waits: [Duration] = [], spatial: SpatialControllers? = nil) {
        (space, controllers) = (FakeVrSpace(events: events), FakeVisionControllers(events: events))
        pads = FakeVisionPads(events: events)
        (redial, pending) = (FakeVrRedial(waits: waits), links)
        session = VisionVrSession(
            host: "Desk", presenter: space, controllers: spatial ?? controllers, pads: pads,
            dial: { [weak self] in
                guard let self else { throw VrTimeout() }
                return try dial($0, $1, $2, $3)
            },
            redial: redial, lookS: 3600, notice: { [weak self] _ in self?.notice },
            onEnd: { [weak self] end in
                guard let self else { return }
                events.add("dismiss")
                lock.withLock { self.heard.append(end) }
                try? await Task.sleep(for: .milliseconds(5))
                events.add("dismissed")
            })
    }

    /// A session whose first link decodes.
    static func streaming(_ links: [Result<FakeVrLink, Error>], waits: [Duration] = []) throws -> VisionRig {
        let rig = VisionRig(links, waits: waits)
        try rig.stream()
        return rig
    }

    private func dial(_ headset: VrHeadset, _ width: UInt32, _ height: UInt32, _ milliHz: UInt32) throws -> VrStreamLink {
        let next = lock.withLock { () -> Result<FakeVrLink, Error>? in
            asks.append((headset, width, height, milliHz))
            return pending.isEmpty ? nil : pending.removeFirst()
        }
        events.add("dial")
        dialGate?.wait()
        guard let next else { throw PunktfunkClientError.connectFailed }
        let link = try next.get()
        link.events = events
        link.onLanding = onLanding
        lock.withLock { dialed.append(link) }
        return link
    }

    var ends: [VrStreamEnd] { lock.withLock { heard } }
    var links: [FakeVrLink] { lock.withLock { dialed } }
    func link(_ i: Int) -> FakeVrLink { links[i] }
    func forgetLinks() { lock.withLock { dialed = [] } }
    var starts: Int { events.all.filter { $0 == "link.start" }.count }

    /// Spins the main run loop, which the session's main-thread steps need.
    func waitFor(_ timeout: TimeInterval = 60, _ condition: () -> Bool) throws {
        let end = Date() + timeout
        while !condition() {
            guard Date() < end else { throw VrTimeout() }
            RunLoop.main.run(until: Date() + 0.005)
        }
    }

    /// Refreshes, with a picture of `link` and a look for each, until `condition`.
    func play(_ link: FakeVrLink?, until condition: () -> Bool) throws {
        let end = Date() + 60
        repeat {
            guard Date() < end else { throw VrTimeout() }
            space.refresh(generation: 1, at: VrClock.uptimeNowNs())
            link?.frame(renderPose: nil)
            try look()
        } while !condition()
    }

    /// One look of the session, which makes none by itself here, and its words.
    func look() throws {
        let looked = OSAllocatedUnfairLock(initialState: false)
        session?.lookNow { looked.withLock { $0 = true } }
        try waitFor { looked.withLock { $0 } }
    }

    func spin(_ seconds: TimeInterval) throws {
        let end = Date() + seconds
        try waitFor { Date() >= end }
    }

    func start() throws {
        session?.start()
        try waitFor { space.started }
    }

    /// Until the first link decodes and its card is up.
    func stream() throws {
        try start()
        space.describe()
        try waitFor { space.card?.headline == "Starting SteamVR on the host…" }
    }

    func waitForEnd() throws { try waitFor { events.all.contains("space.stop") } }

    func stop() throws {
        session?.stop()
        try waitForEnd()
    }
}

/// The presenter: lets go of its callbacks once its loop is over, as `VrSpacePresenter` does.
private final class FakeVrSpace: VrSpacePresenting, @unchecked Sendable {
    static let headset = VrHeadset(
        leftProjection: [-1.2, 1, -1.1, 1.1], rightProjection: [-1, 1.2, -1.1, 1.1],
        leftEyeOffset: [-0.032, 0, 0], rightEyeOffset: [0.032, 0, 0],
        refreshMilliHz: [100_000], strongestShape: VrFrameShapes.preferred)

    let events: VrEvents
    private let lock = NSLock()
    private var onHeadset: ((VrHeadset) -> Void)?
    private var onRefresh: ((VrHeadPose?, Int64, VrRenderPose?) -> Void)?
    private var onEnd: (() -> Void)?
    private var cards: [VrWords?] = []
    private var submits: [(renderPose: VrRenderPose?, generation: UInt64?, shape: SIMD2<Float>)] = []
    /// The head's poses so far. Render thread.
    private(set) var poses: [VrHeadPose] = []

    init(events: VrEvents) { self.events = events }

    @MainActor func start(onHeadset: @escaping (VrHeadset) -> Void,
                          onRefresh: @escaping (VrHeadPose?, Int64, VrRenderPose?) -> Void,
                          onEnd: @escaping () -> Void) {
        lock.withLock { (self.onHeadset, self.onRefresh, self.onEnd) = (onHeadset, onRefresh, onEnd) }
        events.add("space.start")
    }

    @MainActor func stop() { events.add("space.stop") }
    @MainActor func say(_ words: VrWords?) { lock.withLock { cards.append(words) } }
    func submit(_ image: ReadyImage, renderPose: VrRenderPose?, trackingGeneration: UInt64?, shape: SIMD2<Float>) {
        lock.withLock { submits.append((renderPose, trackingGeneration, shape)) }
    }
    func submitRoomScreen(_ image: ReadyImage) { events.add("screen.picture") }
    func setRoomScreen(_ state: VrRoomScreenState) {
        screenWaitS = state == .hidden ? nil : 0
        events.add("screen.\(state)")
    }
    func recentred() { events.add("space.recentred") }
    func stats() -> VrPresentStats {
        var stats = VrPresentStats()
        stats.roomScreenWaitS = screenWaitS
        return stats
    }
    /// How long the room screen waits for a picture; nil while there is none.
    var screenWaitS: Double? {
        get { lock.withLock { waitS } }
        set { lock.withLock { waitS = newValue } }
    }
    private var waitS: Double?

    var started: Bool { lock.withLock { onRefresh != nil } }
    var said: [VrWords?] { lock.withLock { cards } }
    var card: VrWords? { said.last ?? nil }
    var submitted: [(renderPose: VrRenderPose?, generation: UInt64?, shape: SIMD2<Float>)] { lock.withLock { submits } }

    func describe() { lock.withLock { onHeadset }?(Self.headset) }
    func end() { lock.withLock { onEnd }?() }

    func refresh(_ pose: VrHeadPose?, at ns: Int64, drawn: VrRenderPose? = nil) {
        if let pose { poses.append(pose) }
        lock.withLock { onRefresh }?(pose, ns, drawn)
    }

    /// The head 1.6 m up, `x` to the side. A new generation is a recentring.
    func refresh(generation: UInt64, at ns: Int64, x: Float = 0, drawn: VrRenderPose? = nil) {
        var m = matrix_identity_float4x4
        m[3] = [x, 1.6, 0, 1]
        let last = poses.last
        refresh(VrHeadPose(m, tracking: .tracked, uptimeNs: ns, recentred: last.map { $0.trackingGeneration < generation } ?? false, after: last),
                at: ns, drawn: drawn)
    }

    /// A refresh under way when the stop came, and the system's word that the space is gone.
    func pokeAfterStop() {
        refresh(generation: 1, at: VrClock.uptimeNowNs())
        end()
    }

    func forget() { lock.withLock { (onHeadset, onRefresh, onEnd) = (nil, nil, nil) } }
}

@MainActor
private final class FakeVisionPads: VisionVrPads {
    let events: VrEvents
    private(set) var endStream: (() -> Void)?

    nonisolated init(events: VrEvents) { self.events = events }

    func start(on link: VrStreamLink, endStream: @escaping () -> Void) {
        self.endStream = endStream
        events.add("pads.start")
    }

    func stop() {
        if endStream != nil { events.add("pads.stop") }
        endStream = nil
    }

    func setActive(_ isActive: Bool) { events.add("pads.active \(isActive)") }
}

private final class FakeVisionControllers: VisionVrControllers, @unchecked Sendable {
    let events: VrEvents
    private let lock = NSLock()
    private var report: (@Sendable () -> Void)?
    private var pulled: Float?
    private var asks: [(ns: Int64, toHostNs: Int64)] = []
    private var outputs: [PunktfunkVrOutput] = []
    private var isOpen = false

    init(events: VrEvents) { self.events = events }

    func open(onReport: @escaping @Sendable () -> Void) {
        guard lock.withLock({ () -> Bool in defer { (isOpen, report) = (true, onReport) }; return !isOpen }) else { return }
        events.add("controllers.open")
    }

    func close(in released: DispatchGroup) {
        guard lock.withLock({ () -> Bool in defer { isOpen = false }; return isOpen }) else { return }
        events.add("controllers.close")
    }

    func add(to state: inout PunktfunkVrState, at ns: Int64, toHostNs: Int64) {
        lock.withLock {
            asks.append((ns, toHostNs))
            guard let pulled else { return }
            state.left.trigger = pulled
            state.present |= UInt8(PUNKTFUNK_VR_STATE_LEFT)
        }
    }

    func play(_ output: PunktfunkVrOutput) { lock.withLock { outputs.append(output) } }

    func pause() { events.add("controllers.pause") }
    func resume() { events.add("controllers.resume") }
    func trackAgain() { events.add("controllers.trackAgain") }
    func trackingAllowed() { events.add("controllers.trackingAllowed") }

    var onReport: (@Sendable () -> Void)? { lock.withLock { report } }
    /// How far the left trigger is pulled; nil while that controller is off.
    var trigger: Float? {
        get { lock.withLock { pulled } }
        set { lock.withLock { pulled = newValue } }
    }
    var asked: [(ns: Int64, toHostNs: Int64)] { lock.withLock { asks } }
    var played: [PunktfunkVrOutput] { lock.withLock { outputs } }
}

extension FakeVrLink {
    /// The session closed it.
    var isClosed: Bool { do { _ = try nextOutput(); return false } catch { return true } }
}
#endif
