// The VR stream's wiring with fakes for the headset, the presenter, the connection and the redial
// budget: the start order, every end and its teardown, redials, the frames' tracking generations,
// the poses and what a released session leaves behind. No hardware and no host.

#if os(macOS)
import AppKit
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
        XCTAssertEqual(
            rig.events.all, ["headset.open", "presenter.start", "dial", "controllers.open", "link.start"])
        XCTAssertEqual(rig.states.all, [.openingHeadset, .connecting, .streaming])
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// The mirror is the presenter's, for as long as the session has one.
    @MainActor
    func testTheMirrorIsThePresenters() throws {
        let rig = VrRig([.success(FakeVrLink())])
        XCTAssertNil(rig.session.makeMirror())
        rig.session.start()
        try rig.waitFor { rig.states.last == .connecting || rig.states.last == .streaming }
        XCTAssertTrue(rig.session.makeMirror() === rig.presenter?.mirror)
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertNil(rig.session.makeMirror())
    }

    /// One rate reaches the presenter, the host and the poses: the mode's whole hertz picks the
    /// display mode, and the host and the poses get what the panel runs at in it. The host hears of
    /// the panel's lower rates after it, never of a higher one.
    func testTheSessionRunsAtThePanelsOwnRate() throws {
        let cases: [(Int, [UInt32], UInt32)] = [(90, [89_910], 5_157), (120, [119_880, 89_910], 3_868)]
        for (hz, milliHz, photonUs) in cases {
            let link = FakeVrLink(refreshMilliHz: milliHz[0])
            let rig = VrRig([.success(link)], refreshHz: hz)
            rig.session.start()
            try rig.waitFor { rig.states.last == .streaming }
            XCTAssertEqual(rig.presenter?.refreshHz, hz)
            XCTAssertEqual(rig.asked.last, rig.headset.optics.headset(refreshMilliHz: milliHz))
            rig.presenter?.refresh(generation: 1, at: Int64(Psvr2Device.now()))
            try rig.waitFor { !link.sent.isEmpty }
            XCTAssertEqual(link.sent.last?.photon_latency_us, photonUs)
            rig.session.stop()
            try rig.waitForEnd()
        }
    }

    // MARK: A host that grants less than the ask

    /// What the presenter and the link did, in order.
    private func shown(_ rig: VrRig) -> [String] {
        rig.events.all.filter { ["presenter.start", "presenter.stop", "link.start"].contains($0) }
    }

    /// At 120 Hz a stream at 89.91 has a picture for three refreshes in four, so a new presenter shows it
    /// at 90, before the link decodes. The poses, the words and the frames are the new one's.
    @MainActor
    func testARateThePanelShowsUnevenlyMovesThePanel() throws {
        let link = FakeVrLink(refreshMilliHz: 89_910)
        let rig = VrRig([.success(link)], refreshHz: 120)
        rig.session.say(VrWords(headline: "one"))
        var first: FakeVrPresenter?
        rig.onDial = { _ in
            first = rig.presenter
            first?.refresh(generation: 1, at: Int64(Psvr2Device.now()) - 1_000_000_000)
        }
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        XCTAssertEqual(shown(rig), ["presenter.start", "presenter.stop", "presenter.start", "link.start"])
        XCTAssertEqual(rig.states.all, [.openingHeadset, .connecting, .streaming])
        let second = try XCTUnwrap(rig.presenter)
        XCTAssertFalse(second === first)
        XCTAssertEqual([first?.refreshHz, second.refreshHz], [120, 90])
        XCTAssertEqual(rig.session.stats().presenters, 2)
        XCTAssertTrue(rig.session.makeMirror() === second.mirror)
        XCTAssertEqual(second.saidBeforeStart, [VrWords(headline: "one")])
        let at = Int64(Psvr2Device.now())
        second.refresh(generation: 1, at: at)
        try rig.waitFor { link.sent.last?.photon_latency_us == 5_157 }
        link.frame(predictedUptimeNs: at)
        XCTAssertEqual(second.submitted.map(\.generation), [1], "tracking is the same: turned at once")
        XCTAssertEqual(first?.submitted.count, 0)
        first = nil
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(
            rig.teardownSteps, ["presenter.stop", "link.quit", "link.close", "presenter.stop", "headset.close"])
    }

    func testARateThePanelShowsEvenlyChangesNothing() throws {
        // The last two no panel rate shows evenly.
        for milliHz in [119_880, 59_940, 39_960, 29_970, 100_000, 0] as [UInt32] {
            let rig = VrRig([.success(FakeVrLink(refreshMilliHz: milliHz))], refreshHz: 120)
            rig.session.start()
            try rig.waitFor { rig.states.last == .streaming }
            XCTAssertEqual(shown(rig), ["presenter.start", "link.start"], "\(milliHz)")
            XCTAssertEqual(rig.session.stats().presenters, 1)
            rig.session.stop()
            try rig.waitForEnd()
            rig.assertTeardown(quits: [true])
        }
    }

    /// A display without the lower mode lists one rate, and an uneven grant leaves its panel as it is.
    func testADisplayWithoutTheLowerModeListsOneRate() throws {
        func mode(_ w: Int, _ hz: Double) -> VrDisplay.ModeFacts {
            VrDisplay.ModeFacts(pixelWidth: w, pixelHeight: 2040, width: w, hz: hz, current: false)
        }
        XCTAssertEqual(VrDisplay.rates(below: 120, in: [mode(4000, 120), mode(4000, 90)]), [90])
        XCTAssertEqual(VrDisplay.rates(below: 120, in: [mode(4000, 89.91), mode(4000, 119.88)]), [90])
        XCTAssertEqual(VrDisplay.rates(below: 90, in: [mode(4000, 120), mode(4000, 90)]), [])
        for modes in [[mode(4000, 120)], [mode(4000, 120), mode(3840, 90), mode(4000, 60)], []] {
            XCTAssertEqual(VrDisplay.rates(below: 120, in: modes), [], "\(modes)")
        }
        let rig = VrRig([.success(FakeVrLink(refreshMilliHz: 89_910))], refreshHz: 120, lowerHz: [])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        XCTAssertEqual(rig.asked.map(\.refreshMilliHz), [[119_880]])
        XCTAssertEqual(shown(rig), ["presenter.start", "link.start"])
        rig.session.stop()
        try rig.waitForEnd()
    }

    func testThePanelRateForAStream() {
        let cases: [(milliHz: UInt32, now: Int, hz: Int)] = [
            (119_880, 120, 120), (89_910, 120, 90), (59_940, 120, 120), (44_955, 120, 90), (39_960, 120, 120),
            (29_970, 120, 120), (22_477, 120, 90),
            (119_880, 90, 120), (89_910, 90, 90), (59_940, 90, 120), (44_955, 90, 90), (29_970, 90, 90),
            (90_000, 120, 120), (60_000, 90, 90), (20_000, 120, 120),
        ]
        for c in cases {
            XCTAssertEqual(VrStreamSession.panelRate(showing: c.milliHz, among: [120, 90], now: c.now), c.hz, "\(c)")
        }
        XCTAssertEqual(VrStreamSession.panelRate(showing: 59_940, among: [90], now: 90), 90, "a rate it may not run at")
    }

    /// Each redial's answer counts anew, and asks for the session's own rate first again. The new
    /// presenter starts in SDR light, so the headset gets that light's level first.
    func testARedialAtAnotherRateMovesThePanelAgain() throws {
        let rates: [UInt32] = [89_910, 44_955, 119_880, 59_940]
        let rig = VrRig(rates.map { .success(FakeVrLink(refreshMilliHz: $0)) },
                        waits: Array(repeating: .zero, count: 3), refreshHz: 120, hdr: VrLightTests.measured)
        rig.session.start()
        var ran: [Int?] = []
        for i in rates.indices {
            try rig.waitFor { rig.events.all.filter { $0 == "link.start" }.count == i + 1 }
            ran.append(rig.presenter?.refreshHz)
            if i < 3 { rig.link(i).onEnd?(.connectionLost) }
        }
        XCTAssertEqual(ran, [90, 90, 120, 120])
        XCTAssertEqual(
            rig.events.all.filter { $0.hasPrefix("presenter") || $0.hasPrefix("level") || $0 == "link.start" },
            ["level 12", "presenter.start", "presenter.stop", "level 12", "presenter.start", "link.start", "link.start",
             "presenter.stop", "level 12", "presenter.start", "link.start", "link.start"])
        XCTAssertEqual(rig.asked.map(\.refreshMilliHz), Array(repeating: [119_880, 89_910], count: 4))
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// The host names the room screen while the panel changes: the new presenter shows it.
    func testTheRoomScreenWaitsForThePanelsChange() throws {
        let link = FakeVrLink(refreshMilliHz: 89_910)
        link.tell(named: true)
        let rig = VrRig([.success(link)], refreshHz: 120)
        rig.onPresenter = { event, _ in
            if event == "stop" { Thread.sleep(forTimeInterval: 3 * VrRoomScreenFeed.lookS) }
        }
        rig.session.start()
        try rig.waitFor { rig.events.all.contains("room.start") }
        XCTAssertNotNil(rig.presenter?.roomSince)
        rig.onPresenter = nil
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// The stream ends as the first presenter stops, as the second one starts, or because it does not
    /// start. Nothing decodes, and what runs then is stopped once.
    func testAnEndDuringThePanelsChangeTearsDownOnce() throws {
        for (at, stops, end) in [("stop", 1, .stopped), ("start", 2, .stopped), ("fail", 2, .displayUnavailable)]
            as [(String, Int, VrStreamEnd)] {
            let rig = VrRig([.success(FakeVrLink(refreshMilliHz: 89_910))], refreshHz: 120)
            rig.onPresenter = { [unowned rig] event, presenter in
                guard event == (at == "stop" ? "stop" : "start"), rig.asked.count == 1 else { return }
                rig.onPresenter = nil
                if at == "fail" { presenter.fails = true } else { rig.session.stop() }
            }
            rig.session.start()
            try rig.waitForEnd()
            XCTAssertEqual(rig.states.all.filter { if case .ended = $0 { true } else { false } }, [.ended(end)], at)
            XCTAssertFalse(rig.states.all.contains(.streaming), at)
            XCTAssertFalse(rig.events.all.contains("link.start"), at)
            XCTAssertEqual(rig.events.all.filter { $0 == "presenter.stop" }.count, stops, at)
            XCTAssertEqual(rig.events.all.filter { $0 == "presenter.start" }.count, stops, at)
            for once in ["link.quit", "link.close", "headset.close"] {
                XCTAssertEqual(rig.events.all.filter { $0 == once }.count, 1, "\(at) \(once)")
            }
        }
    }

    func testAPlainAnswerEndsTheStreamWithNothingSubmitted() throws {
        // A link that is started hands on a frame at once, so starting a plain one shows.
        let rig = VrRig([.success(FakeVrLink(eyeSize: nil, framesOnStart: 1))])
        rig.session.start()
        try rig.waitForEnd()
        XCTAssertEqual(rig.states.last, .ended(.hostAnsweredPlain))
        XCTAssertFalse(rig.events.all.contains("link.start"))
        XCTAssertFalse(rig.events.all.contains("presenter.submit"))
        XCTAssertFalse(rig.events.all.contains("controllers.open"))
        rig.assertTeardown(quits: [true])
    }

    // MARK: Ends

    func testEachEndTearsDownInOrderOnce() throws {
        let cases: [(VrStreamEnd, [Bool], (VrRig) -> Void)] = [
            (.stopped, [true], { $0.session.stop() }),
            (.headsetLeft, [true], { $0.headset.onGone?() }),
            (.displayGone, [true], { rig in MainActor.assumeIsolated { rig.presenter!.onEnd?(.displayGone) } }),
            (.hostEnded, [false], { $0.link(0).onEnd?(.hostEnded) }),
            (.connectionLost, [false], { $0.link(0).onEnd?(.connectionLost) }),
            (.refused(.busy, said: "SteamVR stopped"), [false],
             { $0.link(0).onEnd?(.refused(.busy, said: "SteamVR stopped")) }),
        ]
        for (reason, quits, trigger) in cases {
            let rig = VrRig([.success(FakeVrLink())])
            rig.session.start()
            try rig.waitFor { rig.states.last == .streaming }
            trigger(rig)
            try rig.waitForEnd()
            XCTAssertEqual(rig.states.last, .ended(reason), "\(reason)")
            rig.assertTeardown(quits: quits)
        }
    }

    /// A link's end reads as the app reads a session's: the host's typed close keeps its reason
    /// and sentence, a dead link is lost, any other close is the host ending it.
    func testALinksEndKeepsTheHostsTypedClose() {
        XCTAssertEqual(
            VrConnectionLink.end(reason: .hostEnded, rejection: .busy, said: "SteamVR stopped"),
            .refused(.busy, said: "SteamVR stopped"))
        XCTAssertEqual(
            VrConnectionLink.end(reason: .hostError, rejection: .accessExpired, said: nil),
            .refused(.accessExpired, said: nil))
        XCTAssertEqual(VrConnectionLink.end(reason: .lost, rejection: nil, said: nil), .connectionLost)
        XCTAssertEqual(VrConnectionLink.end(reason: .hostEnded, rejection: nil, said: nil), .hostEnded)
        XCTAssertEqual(VrConnectionLink.end(reason: .hostError, rejection: nil, said: nil), .hostError)
    }

    /// Every close a session states in a sentence reads the same at the end of a VR stream.
    func testALinksEndSaysWhatASessionsEndSays() {
        let reasons: [PunktfunkConnection.SessionEndReason] =
            [.none, .local, .gameExited, .hostEnded, .hostError, .lost]
        let rejections: [HostRejection?] = [nil, .busy, .accessExpired, .denied]
        var compared = 0
        for reason in reasons {
            for rejection in rejections {
                for said in [nil, "SteamVR stopped"] {
                    let route = SessionEndRoute.decide(
                        phase: .streaming, reason: reason, rejection: rejection, said: said,
                        wakeDelay: nil, dialed: nil, live: Data(), shelf: false)
                    guard case .message(let session) = route else { continue }
                    let vr = VrConnectionLink.end(reason: reason, rejection: rejection, said: said)
                    XCTAssertEqual(
                        vr.message(host: "Desk"), session.text(host: "Desk"),
                        "\(reason) \(String(describing: rejection)) \(said ?? "-")")
                    compared += 1
                }
            }
        }
        XCTAssertGreaterThan(compared, 20)
    }

    func testEndsBeforeStreaming() throws {
        let noHeadset = VrRig([])
        noHeadset.headset.fails = true
        noHeadset.session.start()
        try noHeadset.waitForEnd()
        XCTAssertEqual(noHeadset.states.last, .ended(.headsetUnavailable))
        XCTAssertEqual(noHeadset.events.all, ["headset.open", "headset.close"])

        let noDisplay = VrRig([])
        noDisplay.presenterFails = true
        noDisplay.session.start()
        try noDisplay.waitForEnd()
        XCTAssertEqual(noDisplay.states.last, .ended(.displayUnavailable))
        XCTAssertFalse(noDisplay.events.all.contains("dial"))
        noDisplay.assertTeardown(quits: [])

        for rate in [0, -1, 60] {
            let badRate = VrRig([], refreshHz: rate)
            XCTAssertEqual(badRate.session.stats().state, .openingHeadset)
            badRate.session.start()
            try badRate.waitForEnd()
            XCTAssertEqual(badRate.states.last, .ended(.displayUnavailable))
        }

        let noHost = VrRig([.failure(PunktfunkClientError.connectFailed)])
        noHost.session.start()
        try noHost.waitForEnd()
        XCTAssertEqual(noHost.states.last, .ended(.connectFailed))
        noHost.assertTeardown(quits: [])

        let refused = VrRig([.failure(PunktfunkClientError.rejected(.denied))])
        refused.session.start()
        try refused.waitForEnd()
        XCTAssertEqual(refused.states.last, .ended(.refused(.denied, said: nil)))

        let said = VrRig([.failure(PunktfunkClientError.rejected(.denied, said: "Steam is not running"))])
        said.session.start()
        try said.waitForEnd()
        XCTAssertEqual(said.states.last, .ended(.refused(.denied, said: "Steam is not running")))

        let noDecoder = VrRig([.success(FakeVrLink(startFails: true))])
        noDecoder.session.start()
        try noDecoder.waitForEnd()
        XCTAssertEqual(noDecoder.states.last, .ended(.displayUnavailable))
        XCTAssertFalse(noDecoder.states.all.contains(.streaming))
        noDecoder.assertTeardown(quits: [true])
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
                case 2: link.onEnd?(.hostEnded)
                default: rig.presenter?.onEnd?(.displayGone)
                }
            }
            rig.session.stop()
            try rig.waitForEnd()
            XCTAssertEqual(rig.states.all.filter { if case .ended = $0 { true } else { false } }.count, 1)
            let steps = rig.teardownSteps
            XCTAssertEqual(steps.filter { $0 == "link.close" }.count, 1)
            XCTAssertEqual(Array(steps.suffix(2)), ["presenter.stop", "headset.close"])
        }
    }

    func testADialThatLandsAfterTheEndIsClosedAsAQuit() throws {
        let rig = VrRig([.success(FakeVrLink())])
        let gate = DispatchSemaphore(value: 0)
        rig.dialGate = gate
        rig.session.start()
        try rig.waitFor { rig.events.all.contains("dial") }
        rig.session.stop()
        try rig.waitForEnd()
        gate.signal()
        try rig.waitFor { rig.events.all.contains("link.close") }
        XCTAssertEqual(Array(rig.teardownSteps.suffix(2)), ["link.quit", "link.close"])
        XCTAssertFalse(rig.events.all.contains("link.start"))
    }

    // MARK: Redials

    func testALostLinkRedialsUntilTheBudgetIsSpent() throws {
        let rig = VrRig(
            [.success(FakeVrLink()), .success(FakeVrLink()), .failure(PunktfunkClientError.connectFailed)],
            waits: [.zero, .zero])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        rig.link(0).onEnd?(.connectionLost)
        try rig.waitFor { rig.events.all.filter { $0 == "link.start" }.count == 2 }
        try rig.waitFor { rig.states.last == .streaming }
        XCTAssertEqual(rig.states.all.suffix(2), [.reconnecting, .streaming])
        XCTAssertFalse(rig.events.all.contains("presenter.stop"))
        XCTAssertEqual(rig.redial.streamedCount, 2)
        // An unreachable host asks the budget again; a spent budget is a lost connection.
        rig.link(1).onEnd?(.connectionLost)
        try rig.waitForEnd()
        XCTAssertEqual(rig.states.last, .ended(.connectionLost))
        XCTAssertEqual(rig.events.all.filter { $0 == "dial" }.count, 3)
        XCTAssertEqual(rig.redial.nextCount, 3)
        rig.assertTeardown(quits: [false, false])
    }

    func testARefusedRedialEndsWithItsReason() throws {
        let rig = VrRig(
            [.success(FakeVrLink()), .failure(PunktfunkClientError.rejected(.accessExpired))],
            waits: [.zero, .zero, .zero])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        rig.link(0).onEnd?(.connectionLost)
        try rig.waitForEnd()
        XCTAssertEqual(rig.states.last, .ended(.refused(.accessExpired, said: nil)))
        XCTAssertEqual(rig.redial.nextCount, 1)
        XCTAssertTrue(VrStreamSession.redials(after: PunktfunkClientError.connectFailed))
        XCTAssertFalse(VrStreamSession.redials(after: PunktfunkClientError.rejected(.busy)))
    }

    func testARedialThatAnswersPlainEndsTheStream() throws {
        let rig = VrRig([.success(FakeVrLink()), .success(FakeVrLink(eyeSize: nil, framesOnStart: 1))],
                        waits: [.zero])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        rig.link(0).onEnd?(.connectionLost)
        try rig.waitForEnd()
        XCTAssertEqual(rig.states.last, .ended(.hostAnsweredPlain))
        XCTAssertFalse(rig.events.all.contains("presenter.submit"))
        rig.assertTeardown(quits: [false, true])
    }

    func testAFrameFromTheOlderLinkIsDropped() throws {
        let rig = VrRig([.success(FakeVrLink()), .success(FakeVrLink())], waits: [.zero])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let older = rig.link(0)
        older.onEnd?(.connectionLost)
        try rig.waitFor { rig.events.all.filter { $0 == "link.start" }.count == 2 }
        older.frame(renderPose: nil)
        XCTAssertEqual(rig.session.stats().framesReceived, 0)
        rig.link(1).frame(renderPose: nil)
        XCTAssertEqual(rig.session.stats().framesReceived, 1)
        rig.session.stop()
        try rig.waitForEnd()
    }

    // MARK: Frames

    func testFramesCarryTheGenerationOfTheirPredictedTime() throws {
        let rig = VrRig([.success(FakeVrLink())])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let presenter = try XCTUnwrap(rig.presenter)
        let t0 = Int64(Psvr2Device.now())
        presenter.refresh(generation: 1, at: t0)
        presenter.refresh(generation: 2, at: t0 + 1_000_000_000)
        let link = rig.link(0)
        link.frame(predictedUptimeNs: t0 + 500_000_000)
        link.frame(predictedUptimeNs: t0 + 950_000_000)
        link.frame(predictedUptimeNs: t0 + 1_500_000_000)
        link.frame(renderPose: nil)
        let got = presenter.submitted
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
        XCTAssertEqual(presenter.submitted.count, 4, "no frame after the end")
    }

    // MARK: The shape

    /// A value that names no shape gets one line in the client's log, any other none.
    func testTheSwitchNamesOneShapeForBothAxes() {
        func strongest(_ asked: String?, warnings: Int) -> SIMD2<Float> {
            let marker = "switch \(UUID().uuidString)"
            ClientLogRing.note(marker)
            let shape = VrFrameShapes.strongest(asked: asked)
            let said = ClientLogRing.render(header: "").components(separatedBy: marker).last!
            XCTAssertEqual(said.components(separatedBy: "PUNKTFUNK_VR_SHAPE=\(asked ?? "")").count - 1, warnings, asked ?? "unset")
            return shape
        }
        for asked in ["", "x", "0,8", "0.8,1", "-0.5", "1.01", "nan", "inf"] {
            XCTAssertEqual(strongest(asked, warnings: 1), VrShape.flat, asked)
        }
        XCTAssertEqual(strongest(nil, warnings: 0), VrFrameShapes.preferred)
        XCTAssertEqual(strongest("0", warnings: 0), VrShape.flat)
        XCTAssertEqual(strongest("0.8", warnings: 0), SIMD2(0.8, 0.8))
        XCTAssertEqual(strongest("1", warnings: 0), .one)
    }

    /// A shape that is none, or over the strongest on one axis alone, reads as flat. A frame without a
    /// trailer has the shape of the frame before it, and flat before any.
    func testAFramesShapeIsReadUpToTheStrongest() {
        let k = SIMD2<Float>(0.4, 0.5), flat = VrShape.flat
        var shapes = VrFrameShapes(strongest: SIMD2(0.8, 0.9))
        let frames: [(named: SIMD2<Float>?, drawn: SIMD2<Float>)] = [
            (nil, flat), (k, k), (nil, k), (nil, k), (SIMD2(0.8, 0.9), SIMD2(0.8, 0.9)), (SIMD2(0.81, 0.5), flat),
            (nil, flat), (k, k), (SIMD2(0.4, 0.91), flat), (SIMD2(-0.1, 0.5), flat), (SIMD2(0.4, -0.1), flat),
            (SIMD2(.nan, 0.5), flat), (SIMD2(0.4, .infinity), flat), (SIMD2(0, 0.5), SIMD2(0, 0.5)), (flat, flat), (nil, flat)]
        for (i, frame) in frames.enumerated() { XCTAssertEqual(shapes.next(frame.named), frame.drawn, "frame \(i)") }
        XCTAssertEqual(shapes.line, "strongest=0.800,0.900 shaped=6 refused=6 last=0.000,0.000")
        var none = VrFrameShapes(strongest: flat)
        for named in [flat, SIMD2(1e-6, 0), .one, nil] { XCTAssertEqual(none.next(named), flat) }
    }

    /// Each connect names the strongest shape, the redial too, each frame reaches the presenter with the
    /// shape to draw it with, and the client's log says at the end how it went.
    func testTheShapeIsAskedForAndReachesThePresenter() throws {
        for strongest in [VrShape.flat, SIMD2<Float>(repeating: 0.8)] {
            let marker = "shape \(UUID().uuidString)", k = SIMD2<Float>(0.4, 0.5)
            ClientLogRing.note(marker)
            let rig = VrRig([.success(FakeVrLink()), .success(FakeVrLink())], waits: [.zero], strongestShape: strongest)
            rig.session.start()
            try rig.waitFor { rig.states.last == .streaming }
            for named in [k, .one] { rig.link(0).frame(renderPose: .predicted(forUptimeNs: 0, shape: named)) }
            rig.link(0).frame(renderPose: .predicted(forUptimeNs: 0, shape: k))
            rig.link(0).onEnd?(.connectionLost)
            try rig.waitFor { rig.events.all.filter { $0 == "link.start" }.count == 2 }
            rig.link(1).frame(renderPose: nil)
            XCTAssertEqual(rig.asked.map(\.strongestShape), [strongest, strongest])
            let shaped = strongest == VrShape.flat ? VrShape.flat : k
            XCTAssertEqual(rig.presenter?.submitted.map(\.shape), [shaped, VrShape.flat, shaped, shaped])
            rig.session.stop()
            try rig.waitForEnd()
            let said = ClientLogRing.render(header: "").components(separatedBy: marker).last!
            XCTAssertTrue(said.contains(strongest == VrShape.flat
                ? "vr shape frames=4 strongest=0.000,0.000 shaped=0 refused=3 last=0.000,0.000"
                : "vr shape frames=4 strongest=0.800,0.800 shaped=3 refused=1 last=0.400,0.500"), said)
        }
    }

    /// Refreshes, frames and the end each arrive on a thread of their own, as in a real stream.
    func testNoFrameReachesThePresenterAfterItsStop() throws {
        for _ in 0..<5 {
            let rig = VrRig([.success(FakeVrLink())])
            rig.session.start()
            try rig.waitFor { rig.states.last == .streaming }
            let presenter = try XCTUnwrap(rig.presenter)
            presenter.submitDelay = 0.001
            let link = rig.link(0), done = OSAllocatedUnfairLock(initialState: false)
            let feeding = DispatchGroup()
            DispatchQueue.global().async(group: feeding) {
                while !done.withLock({ $0 }) { presenter.refresh(generation: 1, at: Int64(Psvr2Device.now())) }
            }
            DispatchQueue.global().async(group: feeding) {
                while !done.withLock({ $0 }) { link.frame(renderPose: nil) }
            }
            try rig.waitFor { rig.session.stats().posesSent > 0 && !presenter.submitted.isEmpty }
            DispatchQueue.global().async { rig.headset.onGone?() }
            try rig.waitForEnd()
            done.withLock { $0 = true }
            feeding.wait()
            XCTAssertEqual(rig.states.last, .ended(.headsetLeft))
            let events = rig.events.all
            let stop = try XCTUnwrap(events.firstIndex(of: "presenter.stop"))
            XCTAssertFalse(events[stop...].contains("presenter.submit"))
        }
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

    // MARK: The pose lead

    private static let ms: Int64 = 1_000_000

    func testTheLeadStaysZeroForThirtyPicturesThenSteps() {
        var lead = VrLead()
        for _ in 0..<30 {
            lead.shown(delayNs: 40 * Self.ms)
            XCTAssertEqual(lead.ns, 0)
        }
        lead.shown(delayNs: 40 * Self.ms)
        XCTAssertEqual(lead.ns, VrLead.stepNs)
    }

    func testTheLeadMovesOneStepAtMostAndStaysInItsBounds() {
        var lead = VrLead(), random = SystemRandomNumberGenerator()
        for i in 0..<20_000 {
            let before = lead.ns
            // Long runs at either end, so both bounds are reached.
            let delay = i % 4000 < 1500 ? 0 : i % 4000 < 3000 ? 250 * Self.ms
                : Int64.random(in: VrLead.trueNs, using: &random)
            lead.shown(delayNs: delay)
            XCTAssertLessThanOrEqual(abs(lead.ns - before), VrLead.stepNs)
            XCTAssertTrue((0...VrLead.maxNs).contains(lead.ns), "\(lead.ns)")
        }
        for _ in 0..<1000 { lead.shown(delayNs: 250 * Self.ms) }
        XCTAssertEqual(lead.ns, VrLead.maxNs)
    }

    /// One picture in five far off moves it a step each: it settles on 0.7 of the usual delay.
    func testTheLeadSettlesOnPartOfTheMiddleDelay() {
        var lead = VrLead()
        for i in 0..<2000 { lead.shown(delayNs: i % 5 == 0 ? 200 * Self.ms : 30 * Self.ms) }
        XCTAssertEqual(Double(lead.ns), 0.7 * 30e6, accuracy: Double(VrLead.stepNs))
    }

    func testAnImpossibleDelayDoesNotCount() {
        var lead = VrLead()
        for _ in 0..<40 {
            XCTAssertFalse(lead.shown(delayNs: -1))
            XCTAssertFalse(lead.shown(delayNs: 250 * Self.ms + 1))
        }
        for _ in 0..<30 { XCTAssertTrue(lead.shown(delayNs: 40 * Self.ms)) }
        XCTAssertEqual(lead.ns, 0, "the impossible ones counted as pictures")
        lead.shown(delayNs: 40 * Self.ms)
        lead.shown(delayNs: -5 * Self.ms)
        XCTAssertEqual(lead.ns, VrLead.stepNs)
    }

    /// The state goes out stamped the lead earlier than the moment its poses are for. The head,
    /// and the moment the hands are asked for, are as without a lead; the button edges' own
    /// stamps go by the moment's host time unshifted.
    func testTheStampIsTheLeadEarlierThanThePoses() throws {
        let link = FakeVrLink(offsetNs: 5_000_000_000)
        let rig = VrRig([.success(link)])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let presenter = try XCTUnwrap(rig.presenter)
        let t0 = Int64(Psvr2Device.now()) + 600_000_000_000
        presenter.show(35, delayNs: 40 * Self.ms, from: t0, offsetNs: link.offsetNs)
        let at = t0 + 1_000_000_000
        presenter.refresh(generation: 1, at: at, x: 7)
        try rig.waitFor { link.sent.last?.head.position.0 == 7 }
        let state = try XCTUnwrap(link.sent.last), asked = try XCTUnwrap(rig.controllers.asked.last)
        XCTAssertEqual(asked.ns, at)
        XCTAssertEqual(asked.ns + asked.toHostNs - Int64(state.pose_ns), 5 * VrLead.stepNs)
        XCTAssertEqual(state.head.position.1, 1.6)
        rig.session.stop()
        try rig.waitForEnd()
    }

    func testARedialStartsTheLeadAtZero() throws {
        let links = [FakeVrLink(), FakeVrLink()]
        let rig = VrRig(links.map { .success($0) }, waits: [.zero])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let presenter = try XCTUnwrap(rig.presenter)
        let t0 = Int64(Psvr2Device.now()) + 600_000_000_000
        presenter.show(40, delayNs: 40 * Self.ms, from: t0)
        links[0].onEnd?(.connectionLost)
        try rig.waitFor { rig.events.all.filter { $0 == "link.start" }.count == 2 }
        presenter.refresh(generation: 1, at: t0 + 1_000_000_000, x: 7)
        try rig.waitFor { links[1].sent.last?.head.position.0 == 7 }
        let state = try XCTUnwrap(links[1].sent.last), asked = try XCTUnwrap(rig.controllers.asked.last)
        XCTAssertEqual(asked.ns + asked.toHostNs, Int64(state.pose_ns))
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// The controllers go alone once the moment the refresh's poses are for has passed, not
    /// its stamp: a report between the stamp and that moment still sends the whole state.
    func testAReportBeforeThePosesMomentSendsTheWholeState() throws {
        let link = FakeVrLink()
        let rig = VrRig([.success(link)])
        rig.controllers.trigger = (nil, 1)
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let presenter = try XCTUnwrap(rig.presenter), report = try XCTUnwrap(rig.controllers.onReport)
        presenter.show(VrLead.warmup + 700, delayNs: 100 * Self.ms, from: Int64(Psvr2Device.now()) + 600_000_000_000)
        let complete = PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_HEAD | PUNKTFUNK_VR_STATE_RIGHT
        var judged = false, run = 0
        // A run slower than 50 ms passes the moment itself and proves nothing: it goes again, with
        // a head of its own, or the last run's state reads as this one's. A busy machine misses
        // many in a row, so the time ends the tries, not their number.
        let end = Date() + 60
        while !judged, Date() < end {
            run += 1
            let at = Int64(Psvr2Device.now()) + 50 * Self.ms // the stamp is 10 ms in the past
            presenter.refresh(generation: 1, at: at, x: Float(run))
            try rig.waitFor { link.sent.last?.head.position.0 == Float(run) }
            let n = link.sent.count
            report()
            try rig.waitFor { link.sent.count == n + 1 }
            guard Int64(Psvr2Device.now()) < at else { continue }
            judged = true
            XCTAssertEqual(link.sent.last.map { Int32($0.present) }, complete)
            XCTAssertEqual(rig.controllers.asked.last?.ns, at)
        }
        XCTAssertTrue(judged, "every run passed the moment")
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// The light delay and the stamp go by the same clock offset. One that is `e` wrong reads as
    /// `e` more delay, and the lead covers it as it covers the delay: SteamVR lands 0.3 × (g + e)
    /// short of the light where it lands g + e short with no lead.
    func testAnOffsetErrorCountsAsDelay() throws {
        let g = 30 * Self.ms, e = 20 * Self.ms
        let link = FakeVrLink(offsetNs: e) // the true offset is 0
        let rig = VrRig([.success(link)])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let presenter = try XCTUnwrap(rig.presenter)
        let t0 = Int64(Psvr2Device.now()) + 600_000_000_000
        presenter.show(400, delayNs: g, from: t0)
        presenter.refresh(generation: 1, at: t0 + 10_000_000_000, x: 7)
        try rig.waitFor { link.sent.last?.head.position.0 == 7 }
        let state = try XCTUnwrap(link.sent.last), asked = try XCTUnwrap(rig.controllers.asked.last)
        let lead = asked.ns + asked.toHostNs - Int64(state.pose_ns)
        XCTAssertEqual(Double(lead), VrLead.share * Double(g + e), accuracy: 0.25e6)
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// Turned 10° and moved 1 cm along the head's velocities, about the tracking axes, over a
    /// lead of 10 ms: without the lead the render pose meets the head.
    func testTheHeadsErrorWithoutTheLeadCarriesTheRenderPoseBack() {
        // The head is pitched, so turning the render pose about the head's own axes would miss it.
        let pitched = simd_quatf(angle: 20 * .pi / 180, axis: SIMD3(1, 0, 0))
        var render = VrRenderPose.predicted(forUptimeNs: 0)
        render.orientation = simd_quatf(angle: 10 * .pi / 180, axis: SIMD3(0, 1, 0)) * pitched
        render.position = SIMD3(0.01, 0, 0)
        let head = Psvr2Pose(
            trackingGeneration: 1, poseAgeNs: 0, position: .zero, orientation: pitched,
            linearVelocity: SIMD3(1, 0, 0), angularVelocity: SIMD3(0, 1000 * .pi / 180, 0), predicted: true)
        let now = VrLeadLog.error(render.orientation, render.position, head)
        XCTAssertEqual(now.deg, 10, accuracy: 1e-3)
        XCTAssertEqual(now.cm, 1, accuracy: 1e-4)
        let unled = VrLeadLog.unled(render, by: 10 * Self.ms, head)
        let before = VrLeadLog.error(unled.orientation, unled.position, head)
        XCTAssertEqual(before.deg, 0, accuracy: 0.05)
        XCTAssertEqual(before.cm, 0, accuracy: 1e-4)
    }

    func testTheClocksConvertBothWays() {
        let host = VrClock.hostNs(uptimeNs: 5_000, offsetNs: 7, realNow: 1_000_000, upNow: 4_000)
        XCTAssertEqual(host, 1_001_007)
        XCTAssertEqual(VrClock.uptimeNs(hostNs: UInt64(host), offsetNs: 7, realNow: 1_000_000, upNow: 4_000), 5_000)
        _ = VrClock.uptimeNs(hostNs: .max, offsetNs: .min, realNow: .max, upNow: .min) // wraps, no trap
    }

    // MARK: Poses

    func testOnePosePerRefreshWhileStreamingAndNoneAfterTheEnd() throws {
        let hour: Int64 = 3_600_000_000_000
        let link = FakeVrLink(offsetNs: hour)
        let rig = VrRig([.success(link)])
        let gate = DispatchSemaphore(value: 0)
        rig.dialGate = gate
        rig.session.start()
        try rig.waitFor { rig.events.all.contains("dial") }
        let presenter = try XCTUnwrap(rig.presenter)
        presenter.refresh(generation: 1, at: Int64(Psvr2Device.now()))
        Thread.sleep(forTimeInterval: 0.05)
        XCTAssertTrue(link.sent.isEmpty, "no pose before a link is up")
        gate.signal()
        try rig.waitFor { rig.states.last == .streaming }
        for k in 1...10 {
            let at = Int64(Psvr2Device.now()) + 10_000_000
            presenter.refresh(generation: 1, at: at)
            try rig.waitFor { link.sent.count == k }
            // Two readings of two clocks apart: the hour's offset shows, a slow run does not.
            let expected = VrClock.hostNs(uptimeNs: at, offsetNs: hour)
            XCTAssertLessThan(abs(Int64(link.sent[k - 1].pose_ns) - expected), hour / 2)
        }
        let state = try XCTUnwrap(link.sent.last)
        XCTAssertEqual(Int32(state.present), PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_HEAD)
        XCTAssertEqual(
            state.photon_latency_us, UInt32((VrPresenter.photonDelayRefreshes / 89.91 * 1e6).rounded()))
        XCTAssertEqual(state.lens_distance_m, 0.063, accuracy: 1e-6)
        XCTAssertEqual(rig.session.stats().posesSent, 10)
        rig.session.stop()
        try rig.waitForEnd()
        let eyes = rig.session.stats().eyeHeightM
        XCTAssertEqual(eyes.count, 11, "one refresh before the link, ten after it")
        XCTAssertEqual(eyes.median, 1.6, accuracy: 0.005)
        XCTAssertTrue(eyes.logged.hasSuffix("/1.60"), eyes.logged)
        for _ in 0..<5 { presenter.refresh(generation: 1, at: Int64(Psvr2Device.now())) }
        Thread.sleep(forTimeInterval: 0.05)
        XCTAssertEqual(link.sent.count, 10)
    }

    /// The state carries the controllers at the head's own moment. What the host wants them to play
    /// reaches them with no refresh at all, in order; the end silences both hands.
    func testTheStateCarriesTheControllersAndTheOutputsReachThem() throws {
        let link = FakeVrLink(offsetNs: 5_000_000_000)
        let rig = VrRig([.success(link)])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        link.outputs = [output(.left, 0.25), output(.right, 0.5)]
        try rig.waitFor { rig.controllers.played.count == 2 }
        XCTAssertTrue(link.sent.isEmpty)

        let presenter = try XCTUnwrap(rig.presenter)
        rig.controllers.trigger = (0.75, nil)
        let at = Int64(Psvr2Device.now()) + 10_000_000
        presenter.refresh(generation: 1, at: at)
        try rig.waitFor { !link.sent.isEmpty }
        let state = try XCTUnwrap(link.sent.last)
        XCTAssertEqual(state.left.trigger, 0.75)
        XCTAssertEqual(
            Int32(state.present),
            PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_HEAD | PUNKTFUNK_VR_STATE_LEFT)
        XCTAssertEqual(rig.controllers.asked.map(\.ns), [at])
        XCTAssertEqual(rig.controllers.asked.map { $0.ns + $0.toHostNs }, [Int64(state.pose_ns)])

        rig.session.stop()
        try rig.waitForEnd()
        try rig.waitFor { rig.controllers.played.count == 4 }
        XCTAssertEqual(rig.controllers.played.map(\.hand), [0, 1, 0, 1])
        XCTAssertEqual(rig.controllers.played.map(\.amplitude), [0.25, 0.5, 0, 0])
        link.outputs = [output(.left, 1)]
        presenter.refresh(generation: 1, at: at)
        Thread.sleep(forTimeInterval: 0.05)
        XCTAssertEqual(rig.controllers.played.count, 4)
    }

    /// Between two refreshes a report sends the state at once: the last refresh's head and moment,
    /// with the controllers as they are now. Before any refresh, and once that moment has passed,
    /// it sends the controllers alone, at its own moment. Without a link it goes nowhere.
    func testAReportSendsTheStateAtOnce() throws {
        let link = FakeVrLink()
        let rig = VrRig([.success(link)])
        rig.controllers.trigger = (nil, 0.25)
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let report = try XCTUnwrap(rig.controllers.onReport), presenter = try XCTUnwrap(rig.presenter)
        func alone(_ n: Int) throws {
            let before = Int64(Psvr2Device.now())
            report()
            try rig.waitFor { link.sent.count == n }
            XCTAssertEqual(link.sent.last.map { Int32($0.present) }, PUNKTFUNK_VR_STATE_RIGHT)
            let asked = try XCTUnwrap(rig.controllers.asked.last).ns
            XCTAssertGreaterThanOrEqual(asked, before)
            XCTAssertLessThanOrEqual(asked, Int64(Psvr2Device.now()))
        }
        try alone(1)

        // Far enough ahead that a slow test does not pass it.
        let ahead = Int64(Psvr2Device.now()) + 600_000_000_000
        presenter.refresh(generation: 1, at: ahead, x: 0.5)
        try rig.waitFor { link.sent.count == 2 }
        rig.controllers.trigger = (nil, 0.75)
        report()
        try rig.waitFor { link.sent.count == 3 }
        XCTAssertEqual(
            link.sent.suffix(2).map { Int32($0.present) }, Array(
                repeating: PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_HEAD | PUNKTFUNK_VR_STATE_RIGHT,
                count: 2))
        XCTAssertEqual(link.sent.suffix(2).map(\.head.position.0), [0.5, 0.5])
        XCTAssertEqual(link.sent.suffix(2).map(\.right.trigger), [0.25, 0.75])
        XCTAssertEqual(rig.controllers.asked.suffix(2).map(\.ns), [ahead, ahead])

        presenter.refresh(generation: 1, at: Int64(Psvr2Device.now()))
        try rig.waitFor { link.sent.count == 4 }
        try alone(5)
        XCTAssertEqual(rig.session.stats().posesSent, 2, "one a refresh")
        rig.session.stop()
        try rig.waitForEnd()
        report()
        Thread.sleep(forTimeInterval: 0.05)
        XCTAssertEqual(link.sent.count, 5)
    }

    /// Every state of one refresh has its moment as the same number, though the clock offset moved
    /// meanwhile. The next refresh goes by the new offset.
    func testEveryStateOfARefreshHasTheSameMoment() throws {
        let hour: Int64 = 3_600_000_000_000
        let link = FakeVrLink()
        let rig = VrRig([.success(link)])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let report = try XCTUnwrap(rig.controllers.onReport), presenter = try XCTUnwrap(rig.presenter)
        let ahead = Int64(Psvr2Device.now()) + 600_000_000_000
        presenter.refresh(generation: 1, at: ahead)
        try rig.waitFor { link.sent.count == 1 }
        link.offsetNs = hour
        for k in 2...20 {
            report()
            try rig.waitFor { link.sent.count == k }
        }
        XCTAssertEqual(Set(link.sent.map(\.pose_ns)).count, 1)
        XCTAssertEqual(Set(rig.controllers.asked.map(\.toHostNs)).count, 1)
        presenter.refresh(generation: 1, at: ahead + 1)
        try rig.waitFor { link.sent.count == 21 }
        XCTAssertGreaterThan(Int64(link.sent[20].pose_ns) - Int64(link.sent[0].pose_ns), hour / 2)
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// After a redial a report may come before the new link's first refresh. It repeats the last
    /// refresh on the new link's clock, or, once that moment has passed, sends the controllers alone.
    func testAReportAfterARedialGoesByTheNewLinksClock() throws {
        let hour: Int64 = 3_600_000_000_000
        let complete = PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_HEAD | PUNKTFUNK_VR_STATE_RIGHT
        for (lead, present) in [(600_000_000_000, complete), (0, PUNKTFUNK_VR_STATE_RIGHT)] {
            let links = [FakeVrLink(), FakeVrLink(offsetNs: hour)]
            let rig = VrRig(links.map { .success($0) }, waits: [.zero])
            rig.controllers.trigger = (nil, 1)
            rig.session.start()
            try rig.waitFor { rig.states.last == .streaming }
            let at = Int64(Psvr2Device.now()) + Int64(lead)
            try XCTUnwrap(rig.presenter).refresh(generation: 1, at: at)
            try rig.waitFor { links[0].sent.count == 1 }
            links[0].onEnd?(.connectionLost)
            try rig.waitFor { rig.events.all.filter { $0 == "link.start" }.count == 2 }
            try XCTUnwrap(rig.controllers.onReport)()
            try rig.waitFor { links[1].sent.count == 1 }
            XCTAssertEqual(Int32(links[1].sent[0].present), present)
            let asked = rig.controllers.asked.map(\.toHostNs)
            XCTAssertGreaterThan(asked[1] - asked[0], hour / 2)
            rig.session.stop()
            try rig.waitForEnd()
        }
    }

    /// However many reports come while a send is under way, with a refresh or without one, the
    /// next send has them all.
    func testABurstOfReportsIsOneSend() throws {
        let gate = DispatchSemaphore(value: 0)
        let link = FakeVrLink(sendGate: gate)
        let rig = VrRig([.success(link)])
        rig.controllers.trigger = (nil, 1)
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let report = try XCTUnwrap(rig.controllers.onReport), presenter = try XCTUnwrap(rig.presenter)
        let begun = { rig.events.all.filter { $0 == "link.send.begin" }.count }
        let ahead = Int64(Psvr2Device.now()) + 600_000_000_000
        presenter.refresh(generation: 1, at: ahead, x: 1)
        try rig.waitFor { begun() == 1 }
        for _ in 0..<8 { report() }
        gate.signal()
        try rig.waitFor { begun() == 2 }
        for _ in 0..<4 { report() }
        presenter.refresh(generation: 1, at: ahead + 1, x: 2)
        for _ in 0..<4 { report() }
        gate.signal()
        try rig.waitFor { begun() == 3 }
        gate.signal()
        try rig.waitFor { link.sent.count == 3 }
        Thread.sleep(forTimeInterval: 0.05)
        XCTAssertEqual(begun(), 3)
        XCTAssertEqual(link.sent.map(\.head.position.0), [1, 1, 2])
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// A refresh without a head pose still tells the host everything else, and that the head is
    /// gone. So does a report after it.
    func testARefreshWithoutAHeadPoseSendsTheRest() throws {
        let link = FakeVrLink()
        let rig = VrRig([.success(link)])
        rig.controllers.trigger = (1, nil)
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        try XCTUnwrap(rig.presenter).onRefresh?(nil, Int64(Psvr2Device.now()) + 600_000_000_000, nil)
        try rig.waitFor { link.sent.count == 1 }
        try XCTUnwrap(rig.controllers.onReport)()
        try rig.waitFor { link.sent.count == 2 }
        XCTAssertEqual(
            link.sent.map { Int32($0.present) },
            Array(repeating: PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_LEFT, count: 2))
        XCTAssertEqual(rig.session.stats().posesSent, 0)
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// A lost link silences both hands before the next one says what they play.
    func testALostLinkSilencesTheControllers() throws {
        let next = FakeVrLink()
        next.outputs = [output(.right, 0.5)]
        let rig = VrRig([.success(FakeVrLink()), .success(next)], waits: [.zero])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        rig.link(0).outputs = [output(.right, 1)]
        try rig.waitFor { rig.controllers.played.count == 1 }
        rig.link(0).onEnd?(.connectionLost)
        try rig.waitFor { rig.controllers.played.count == 4 }
        XCTAssertEqual(rig.controllers.played.map(\.hand), [1, 0, 1, 1])
        XCTAssertEqual(rig.controllers.played.map(\.amplitude), [1, 0, 0, 0.5])
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// Controller rumble off plays every output with no vibration and its own trigger effect, silence
    /// too. Switched off in the middle of a pulse, it stops the motor with no output from the host.
    func testControllerRumbleOffStopsTheMotorsAndKeepsTheTriggers() throws {
        setControllerRumble(true)
        let rig = VrRig([.success(FakeVrLink())])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let link = rig.link(0)
        link.outputs = [output(.left, 0.25, trigger: 0x21)]
        try rig.waitFor { rig.controllers.played.count == 1 }
        setControllerRumble(false)
        try rig.waitFor { rig.controllers.played.count == 2 }
        link.outputs = [output(.right, 1, trigger: 0x26), output(.right, 0)]
        try rig.waitFor { rig.controllers.played.count == 4 }
        setControllerRumble(true)
        link.outputs = [output(.right, 0.5)]
        try rig.waitFor { rig.controllers.played.count == 5 }
        let played = rig.controllers.played
        XCTAssertEqual(played.map(\.hand), [0, 0, 1, 1, 1])
        XCTAssertEqual(played.map(\.amplitude), [0.25, 0, 0, 0, 0.5])
        XCTAssertEqual(played.map(\.trigger_effect.0), [0x21, 0x21, 0x26, 0, 0])
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// The controllers stay taken through a redial, and go back before the last link closes.
    func testTheControllersAreHeldFromTheFirstLinkToTheEnd() throws {
        let rig = VrRig([.success(FakeVrLink()), .success(FakeVrLink())], waits: [.zero])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        rig.link(0).onEnd?(.connectionLost)
        try rig.waitFor { rig.events.all.filter { $0 == "link.start" }.count == 2 }
        XCTAssertFalse(rig.events.all.contains("controllers.close"))
        rig.session.stop()
        try rig.waitForEnd()
        let events = rig.events.all
        XCTAssertLessThan(try XCTUnwrap(events.firstIndex(of: "controllers.close")),
                          try XCTUnwrap(events.lastIndex(of: "link.close")))
        rig.assertTeardown(quits: [false, true])
    }

    /// The app may exit at the end it hears of, so a last report still under way comes first. The
    /// rest of the teardown does not wait for it.
    func testTheEndWaitsForTheControllersLastReports() throws {
        let rig = VrRig([.success(FakeVrLink())])
        let write = DispatchSemaphore(value: 0)
        rig.controllers.lastWrite = write
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        rig.session.stop()
        try rig.waitFor { rig.events.all.contains("headset.close") }
        RunLoop.main.run(until: Date() + 0.1)
        XCTAssertEqual(rig.states.last, .streaming)
        write.signal()
        try rig.waitForEnd()
        XCTAssertEqual(rig.events.all.last, "released")
    }

    /// A write to a controller that just died has no time limit; the end has one.
    func testAControllerThatStallsHoldsUpNoEnd() throws {
        let rig = VrRig([.success(FakeVrLink())], releaseWaitS: 0.05)
        let write = DispatchSemaphore(value: 0)
        rig.controllers.lastWrite = write
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        rig.session.stop()
        try rig.waitForEnd()
        rig.session.waitForControllers()
        XCTAssertFalse(rig.events.all.contains("released"))
        write.signal()
        try rig.waitFor { rig.events.all.contains("released") }
    }

    /// Sleep waits on the main thread, also while a lost link's close waits for that thread.
    func testTheMainThreadMayWaitForTheControllers() throws {
        let link = FakeVrLink()
        link.closesOnMain = true
        let rig = VrRig([.success(link)])
        let write = DispatchSemaphore(value: 0)
        rig.controllers.lastWrite = write
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        link.onEnd?(.connectionLost)
        // Not `waitFor`: the main thread serves nothing from here to the release.
        let end = Date() + 60
        while !rig.events.all.contains("link.closing"), Date() < end { Thread.sleep(forTimeInterval: 0.002) }
        rig.session.stop()
        DispatchQueue.global().asyncAfter(deadline: .now() + 0.05) { write.signal() }
        rig.session.waitForControllers()
        XCTAssertTrue(rig.events.all.contains("released"))
        XCTAssertFalse(rig.events.all.contains("link.close"))
        try rig.waitForEnd()
    }

    /// A stop just as the link lands closes the controllers, whichever of the two comes first.
    func testAStopAsTheLinkLandsTakesNoController() throws {
        let link = FakeVrLink()
        let rig = VrRig([.success(link)])
        link.onLanding = { [weak rig] in rig?.session.stop() }
        rig.session.start()
        try rig.waitForEnd()
        rig.assertTeardown(quits: [true])
        XCTAssertTrue(rig.events.all.contains("controllers.close"))
    }

    private func output(_ hand: SenseHand, _ amplitude: Float, trigger mode: UInt8 = 0) -> PunktfunkVrOutput {
        var o = PunktfunkVrOutput.silence(hand)
        o.amplitude = amplitude
        o.trigger_effect.0 = mode
        return o
    }

    func testTheNewestPoseWinsWhileASendIsSlow() throws {
        let gate = DispatchSemaphore(value: 0)
        let link = FakeVrLink(sendGate: gate)
        let rig = VrRig([.success(link)])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let presenter = try XCTUnwrap(rig.presenter)
        presenter.refresh(generation: 1, at: Int64(Psvr2Device.now()), x: 1)
        try rig.waitFor { rig.events.all.contains("link.send.begin") }
        for x in 2...4 { presenter.refresh(generation: 1, at: Int64(Psvr2Device.now()), x: Float(x)) }
        for _ in 0..<5 { gate.signal() }
        try rig.waitFor { link.sent.count == 2 }
        Thread.sleep(forTimeInterval: 0.05)
        XCTAssertEqual(link.sent.map { $0.head.position.0 }, [1, 4])
        rig.session.stop()
        try rig.waitForEnd()
    }

    func testTheTeardownWaitsOutASendBeforeTheClose() throws {
        let gate = DispatchSemaphore(value: 0)
        let rig = VrRig([.success(FakeVrLink(sendGate: gate))])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        rig.presenter!.refresh(generation: 1, at: Int64(Psvr2Device.now()))
        try rig.waitFor { rig.events.all.contains("link.send.begin") }
        rig.session.stop()
        Thread.sleep(forTimeInterval: 0.1)
        XCTAssertFalse(rig.events.all.contains("link.close"), "closed under a send")
        gate.signal()
        try rig.waitForEnd()
        let events = rig.events.all
        XCTAssertLessThan(try XCTUnwrap(events.firstIndex(of: "link.send.end")),
                          try XCTUnwrap(events.firstIndex(of: "link.close")))
    }

    // MARK: The panel's level

    /// While nobody has measured the headset's own level, none is sent and HDR is not asked for.
    func testWithoutAMeasuredLevelNothingIsSentAndNoHdrAskedFor() throws {
        var hdr = VrLightTests.measured
        hdr.sdrLevel = nil
        let rig = VrRig([.success(FakeVrLink())], hdr: hdr)
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        XCTAssertEqual(rig.asked.last?.peakOverSdrWhite, 1)
        XCTAssertNil(try XCTUnwrap(rig.presenter).setLight)
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertFalse(rig.events.all.contains { $0.hasPrefix("level") })
    }

    /// The headset's own level goes out before the presenter shows anything, when HDR gives way, and
    /// after the last picture, before the headset closes.
    func testTheHeadsetsOwnLevelIsSentAtTheStartAfterHdrAndAtTheEnd() throws {
        let rig = VrRig([.success(FakeVrLink())], hdr: VrLightTests.measured)
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        XCTAssertEqual(Array(rig.events.all.prefix(4)), ["headset.open", "level 12", "presenter.start", "dial"])
        XCTAssertEqual(rig.asked.last?.peakOverSdrWhite, 2.4)
        let setLight = try XCTUnwrap(XCTUnwrap(rig.presenter).setLight)
        let taken = OSAllocatedUnfairLock(initialState: [Bool]())
        setLight(.hdr) { ok in taken.withLock { $0.append(ok) } }
        setLight(.sdr) { ok in taken.withLock { $0.append(ok) } }
        try rig.waitFor { taken.withLock { $0.count } == 2 }
        XCTAssertEqual(taken.withLock { $0 }, [true, true])
        // Still under way at the end: the headset's own level comes after it.
        rig.headset.levelTakes = 0.1
        setLight(.hdr) { _ in }
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(rig.events.all.filter { $0.hasPrefix("level") },
                       ["level 12", "level 31", "level 12", "level 31", "level 12"])
        XCTAssertEqual(rig.events.all.filter { !$0.hasPrefix("link") && !$0.hasPrefix("controllers") }.suffix(2),
                       ["level 12", "headset.close"])
        XCTAssertLessThan(try XCTUnwrap(rig.events.all.lastIndex(of: "presenter.stop")),
                          try XCTUnwrap(rig.events.all.lastIndex(of: "level 12")))
    }

    /// A request that fails may have reached the panel all the same. The level of the light that stays
    /// goes out before the switch hears of it, again until the headset takes it, and never after the end.
    func testAfterAFailedLevelTheOneThatStaysIsSentUntilItIsTaken() throws {
        let events = VrEvents(), headset = FakeVrHeadset(events: events)
        let levels = VrLevels(VrLightTests.measured, headset: headset)
        XCTAssertTrue(levels.begin())
        func set(_ light: VrLight) -> (taken: Bool, sent: [String]) {
            let heard = DispatchSemaphore(value: 0), answer = OSAllocatedUnfairLock(initialState: (false, [String]()))
            levels.set(light) { ok in
                answer.withLock { $0 = (ok, events.all) }
                heard.signal()
            }
            XCTAssertEqual(heard.wait(timeout: .now() + 60), .success)
            return answer.withLock { $0 }
        }
        headset.refusals = 1
        var got = set(.hdr)
        XCTAssertFalse(got.taken)
        XCTAssertEqual(got.sent, ["level 12", "level 31", "level 12"])
        XCTAssertTrue(set(.hdr).taken)
        headset.refusals = 3
        got = set(.sdr)
        XCTAssertFalse(got.taken)
        XCTAssertEqual(got.sent.suffix(3), ["level 31", "level 12", "level 31"])
        let end = Date() + 60
        while events.all.count < 8, Date() < end { Thread.sleep(forTimeInterval: 0.01) }
        XCTAssertEqual(events.all.suffix(4), ["level 12", "level 31", "level 31", "level 31"], "until one is taken")
        headset.refusals = 2
        _ = set(.sdr)
        levels.restore()
        Thread.sleep(forTimeInterval: 0.4) // past the first repeat, 0.25 s
        XCTAssertEqual(events.all.suffix(3), ["level 12", "level 31", "level 12"], "the headset's own level is the last")
    }

    /// No HDR is asked for where the headset takes no level or its display's profile does not fit. The
    /// stream runs as without HDR.
    func testAHeadsetThatCannotShowHdrIsNotOfferedAsOne() throws {
        for (refuses, unfit) in [(true, false), (false, true)] {
            let rig = VrRig([.success(FakeVrLink())], hdr: VrLightTests.measured)
            rig.headset.refusals = refuses ? 1 : 0
            rig.presenterDrawsPanelCodes = !unfit
            rig.session.start()
            try rig.waitFor { rig.states.last == .streaming }
            XCTAssertEqual(rig.asked.last?.peakOverSdrWhite, 1)
            XCTAssertEqual(try XCTUnwrap(rig.presenter).setLight == nil, refuses)
            rig.session.stop()
            try rig.waitForEnd()
            XCTAssertEqual(rig.events.all.filter { $0.hasPrefix("level") }.count, refuses ? 3 : 2)
            rig.assertTeardown(quits: [true])
        }
    }

    // MARK: The card of text

    /// The words set before the headset is open are on the presenter's first refresh; later ones go
    /// straight to it, and none after the end.
    @MainActor
    func testAPresenterThatStartsLateGetsTheWords() throws {
        let rig = VrRig([.success(FakeVrLink())])
        rig.session.say(VrWords(headline: "one"))
        rig.session.say(VrWords(headline: "two"))
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        let presenter = try XCTUnwrap(rig.presenter)
        XCTAssertEqual(presenter.saidBeforeStart, [VrWords(headline: "two")])
        rig.session.say(nil)
        XCTAssertEqual(presenter.said, [VrWords(headline: "two"), nil])
        rig.session.stop()
        try rig.waitForEnd()
        rig.session.say(VrWords(headline: "late"))
        XCTAssertEqual(presenter.said.count, 2)
    }

    // MARK: The gaze

    private func agreed() throws -> UserDefaults {
        let defaults = try VrGazeTests.emptyDefaults()
        VrGazeConsent.answer(true, defaults)
        return defaults
    }

    private let asking = VrRenderPose.predicted(forUptimeNs: 0, gazeWanted: true)

    /// Runs `rig` until its headset reports gaze, each report 5 ms old when it is read. The times read.
    private func gazing(_ rig: VrRig) throws -> OSAllocatedUnfairLock<Set<Int64>> {
        let read = OSAllocatedUnfairLock(initialState: Set<Int64>())
        rig.headset.gazeReport = {
            let ns = Int64(Psvr2Device.now()) - 5 * Self.ms
            read.withLock { _ = $0.insert(ns) }
            return VrGazeReading(gaze: .made(), ns: ns)
        }
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        try rig.waitFor {
            rig.link(0).frame(renderPose: self.asking)
            return rig.events.all.contains("gaze on")
        }
        return read
    }

    /// A refresh and the frame before it, until the newest state has a gaze.
    private func waitForEyes(_ rig: VrRig, _ link: FakeVrLink) throws {
        let presenter = try XCTUnwrap(rig.presenter)
        try rig.waitFor {
            link.frame(renderPose: self.asking)
            presenter.refresh(generation: 1, at: Int64(Psvr2Device.now()) + 10 * Self.ms)
            return link.sent.last.map { $0.present & UInt8(PUNKTFUNK_VR_STATE_EYES) != 0 } ?? false
        }
    }

    /// The recording is written where the controllers are added, so the eyes come after them. Their
    /// time is their report's, on the host's clock.
    func testTheEyesComeAfterTheControllersAndCarryTheirOwnTime() throws {
        let link = FakeVrLink(offsetNs: 3_600_000_000_000)
        let rig = VrRig([.success(link)], gazeDefaults: try agreed())
        rig.controllers.trigger = (0.5, nil)
        let read = try gazing(rig)
        try waitForEyes(rig, link)
        rig.session.stop()
        try rig.waitForEnd()
        let i = try XCTUnwrap(link.sent.lastIndex { $0.present & UInt8(PUNKTFUNK_VR_STATE_EYES) != 0 })
        let state = link.sent[i]
        XCTAssertEqual(
            Int32(state.present), PUNKTFUNK_VR_STATE_COMPLETE | PUNKTFUNK_VR_STATE_HEAD
                | PUNKTFUNK_VR_STATE_LEFT | PUNKTFUNK_VR_STATE_EYES)
        XCTAssertFalse(rig.controllers.sawEyes)
        XCTAssertEqual(vec3(state.eyes.gaze.0), Psvr2Gaze.made().left.direction)
        XCTAssertEqual(vec3(state.eyes.gaze.1), Psvr2Gaze.made().right.direction)
        let measured = Int64(state.eyes_ns) - rig.controllers.asked[i].toHostNs
        XCTAssertTrue(read.withLock { $0.contains(measured) })
        XCTAssertNotEqual(state.eyes_ns, state.pose_ns)
    }

    /// Such a state is not complete: the host keeps the head it has, and the gaze with it.
    func testAStateForTheControllersAloneHasNoEyes() throws {
        let link = FakeVrLink()
        let rig = VrRig([.success(link)], gazeDefaults: try agreed())
        rig.controllers.trigger = (nil, 0.5)
        _ = try gazing(rig)
        try waitForEyes(rig, link)
        let report = try XCTUnwrap(rig.controllers.onReport)
        try rig.waitFor {
            link.frame(renderPose: self.asking)
            report()
            return link.sent.last.map { Int32($0.present) } == PUNKTFUNK_VR_STATE_RIGHT
        }
        XCTAssertEqual(link.sent.last?.eyes_ns, 0)
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// The headset is told while nothing is dialed yet, and what the old link's last frames asked for
    /// is nothing to the new one.
    func testALostLinkTurnsTheGazeOff() throws {
        let rig = VrRig([.success(FakeVrLink()), .success(FakeVrLink())], waits: [.zero],
                        gazeDefaults: try agreed())
        _ = try gazing(rig)
        let older = rig.link(0), gate = DispatchSemaphore(value: 0)
        rig.dialGate = gate
        older.onEnd?(.connectionLost)
        try rig.waitFor(10) { rig.events.all.contains("gaze off") }
        gate.signal()
        try rig.waitFor { rig.events.all.filter { $0 == "link.start" }.count == 2 }
        older.frame(renderPose: asking)
        try rig.waitFor { rig.link(1).looks >= 3 }
        XCTAssertEqual(rig.events.all.filter { $0.hasPrefix("gaze") }, ["gaze on", "gaze off"])
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(rig.events.all.filter { $0.hasPrefix("gaze") }.count, 2, "it was off already")
    }

    /// No gaze is read while the player reads why the stream ended. The headset takes its time for the
    /// request, so an end that does not wait for it is held first.
    func testTheTeardownTurnsTheGazeOffBeforeTheEndIsHeld() throws {
        let rig = VrRig([.success(FakeVrLink())], holdS: 600, gazeDefaults: try agreed())
        rig.headset.sensor = true
        _ = try gazing(rig)
        rig.headset.gazeTakes = 0.1
        var atTheHold: [String] = []
        rig.onState = { [events = rig.events] in if $0 == .ending(.hostEnded) { atTheHold = events.all } }
        rig.link(0).onEnd?(.hostEnded)
        try rig.waitFor { rig.states.last == .ending(.hostEnded) }
        XCTAssertEqual(atTheHold.filter { $0.hasPrefix("gaze") }, ["gaze on", "gaze off"])
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(rig.events.all.filter { $0.hasPrefix("gaze") }.count, 2)
    }

    /// It gets one more, and may refuse that too. The end is told, held and over as with a headset that
    /// took the first.
    func testARefusedOffDoesNotHoldUpTheEnd() throws {
        let mark = "begin \(UUID().uuidString)"
        ClientLogRing.note(mark)
        let rig = VrRig([.success(FakeVrLink())], holdS: 600, gazeDefaults: try agreed())
        rig.headset.sensor = true
        _ = try gazing(rig)
        try rig.waitFor { rig.headset.gaze != nil } // it took the "on"
        rig.headset.gazeRefusals = 2
        rig.link(0).onEnd?(.hostEnded)
        try rig.waitFor { rig.states.last == .ending(.hostEnded) }
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(rig.events.all.filter { $0.hasPrefix("gaze") || $0 == "headset.close" },
                       ["gaze on", "gaze off", "gaze off", "headset.close"])
        let log = ClientLogRing.render(header: "").components(separatedBy: mark).last ?? ""
        XCTAssertTrue(log.contains("switch vr gaze off: refused"), log)
        XCTAssertTrue(log.contains("vr gaze on_s="), log)
    }

    /// Nothing asks the headset again while a lost link is dialed. Without a new link the end does,
    /// before the player reads why.
    func testARefusedOffGoesAgainWhenTheRedialsRunOut() throws {
        let rig = VrRig([.success(FakeVrLink()), .failure(PunktfunkClientError.connectFailed)], waits: [.zero],
                        holdS: 600, gazeDefaults: try agreed())
        rig.headset.sensor = true
        _ = try gazing(rig)
        try rig.waitFor { rig.headset.gaze != nil } // it took the "on"
        rig.headset.gazeRefusals = 1
        let gate = DispatchSemaphore(value: 0)
        rig.dialGate = gate
        rig.link(0).onEnd?(.connectionLost)
        try rig.waitFor { rig.events.all.contains("gaze off") }
        XCTAssertNotNil(rig.headset.gaze, "it goes on reporting")
        gate.signal()
        try rig.waitFor { rig.states.last == .ending(.connectionLost) }
        XCTAssertNil(rig.headset.gaze)
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(rig.events.all.filter { $0.hasPrefix("gaze") }, ["gaze on", "gaze off", "gaze off"])
    }

    // MARK: An end held in the headset

    /// A session with a headset somebody wears. The hold is longer than any wait here, so a hold that
    /// ends late fails the test.
    private func worn(_ links: [Result<FakeVrLink, Error>] = [.success(FakeVrLink())], holdS: Double = 600,
                      hdr: VrHdr = .psvr2) -> VrRig {
        let rig = VrRig(links, holdS: holdS, hdr: hdr)
        rig.headset.sensor = true
        rig.session.start()
        return rig
    }

    private func streaming(holdS: Double = 600, hdr: VrHdr = .psvr2) throws -> VrRig {
        let rig = worn(holdS: holdS, hdr: hdr)
        try rig.waitFor { rig.states.last == .streaming }
        return rig
    }

    /// The link and the controllers go back before the hold is told, so a window may dial the host by
    /// then, and the headset only after it: the room and its text need the presenter and the head's pose.
    func testAnEndIsHeldBetweenTheLinkAndThePresenter() throws {
        let ends: [VrStreamEnd] = [
            .hostEnded, .hostError, .unknown, .connectionLost, .refused(.busy, said: "SteamVR didn't start")]
        for reason in ends {
            let rig = try streaming()
            rig.link(0).closesOnMain = true
            var atTheHold: [String] = []
            rig.onState = { [events = rig.events] in if $0 == .ending(reason) { atTheHold = events.all.suffix(3) } }
            rig.link(0).onEnd?(reason)
            try rig.waitFor { rig.states.last == .ending(reason) }
            XCTAssertEqual(atTheHold.sorted(), ["controllers.close", "link.close", "link.closing"])
            try rig.waitForLooks()
            XCTAssertEqual(rig.states.last, .ending(reason), "still held")
            XCTAssertEqual(rig.session.stats().state, .ending(reason))
            XCTAssertFalse(rig.teardownSteps.contains("presenter.stop"))
            rig.session.stop()
            try rig.waitForEnd()
            XCTAssertEqual(rig.states.all.suffix(2), [.ending(reason), .ended(reason)], "the reason stays")
            XCTAssertEqual(rig.states.all.count, 5)
            rig.assertTeardown(quits: [false])
        }
    }

    /// The room is still drawn in the codes of the light the panel is in, so the headset's own level
    /// comes back only after the hold.
    func testThePanelKeepsItsLevelInTheHold() throws {
        let rig = try streaming(hdr: VrLightTests.measured)
        let taken = OSAllocatedUnfairLock(initialState: false)
        try XCTUnwrap(XCTUnwrap(rig.presenter).setLight)(.hdr) { ok in taken.withLock { $0 = ok } }
        try rig.waitFor { taken.withLock { $0 } }
        rig.link(0).onEnd?(.hostEnded)
        try rig.waitFor { rig.states.last == .ending(.hostEnded) }
        try rig.waitForLooks()
        XCTAssertEqual(rig.events.all.filter { $0.hasPrefix("level") }, ["level 12", "level 31"])
        rig.session.stop()
        try rig.waitForEnd()
        XCTAssertEqual(rig.events.all.suffix(3), ["presenter.stop", "level 12", "headset.close"])
    }

    /// A connect that fails is held too: the presenter runs before the dial.
    func testAConnectThatFailsIsHeld() throws {
        for (links, reason, quits) in [
            ([.failure(PunktfunkClientError.connectFailed)], VrStreamEnd.connectFailed, [Bool]()),
            ([.success(FakeVrLink(eyeSize: nil))], .hostAnsweredPlain, [true]),
        ] as [([Result<FakeVrLink, Error>], VrStreamEnd, [Bool])] {
            let rig = worn(links)
            try rig.waitFor { rig.states.last == .ending(reason) }
            rig.session.stop()
            try rig.waitForEnd()
            rig.assertTeardown(quits: quits)
        }
    }

    /// A headset shifted on the head reads "off" for a moment: only a second of it without a break ends
    /// the hold.
    func testTakingTheHeadsetOffEndsTheHold() throws {
        let rig = try streaming()
        rig.link(0).onEnd?(.hostEnded)
        try rig.waitFor { rig.states.last == .ending(.hostEnded) }
        for off in [0.3, 0.9] {
            rig.headset.sensor = false
            rig.headset.pass(off)
            try rig.waitForLooks()
            XCTAssertEqual(rig.states.last, .ending(.hostEnded), "off for \(off) s")
            rig.headset.sensor = true
            rig.headset.pass(5)
            try rig.waitForLooks()
            XCTAssertEqual(rig.states.last, .ending(.hostEnded), "worn again")
        }
        rig.headset.sensor = false
        rig.headset.pass(1.2)
        try rig.waitForEnd()
        XCTAssertEqual(rig.states.last, .ended(.hostEnded))
        rig.assertTeardown(quits: [false])
    }

    /// An "off" of a moment just as the stream ends does not lose the reason either.
    func testAnEndWhileTheHeadsetIsShiftedIsHeld() throws {
        let rig = try streaming()
        XCTAssertTrue(rig.session.worn)
        rig.headset.sensor = false
        rig.headset.pass(0.3)
        rig.link(0).onEnd?(.hostEnded)
        try rig.waitFor { rig.states.last == .ending(.hostEnded) }
        rig.headset.pass(0.9)
        try rig.waitForEnd()
        XCTAssertFalse(rig.session.worn)
        rig.assertTeardown(quits: [false])
    }

    func testTheHoldEndsByTime() throws {
        XCTAssertEqual(VrStreamSession.holdS, 20)
        let rig = try streaming(holdS: 0.6)
        // Before the end, so however late this thread runs, the hold lies inside.
        let before = DispatchTime.now()
        rig.link(0).onEnd?(.hostEnded)
        try rig.waitForEnd()
        XCTAssertGreaterThanOrEqual(DispatchTime.now().uptimeNanoseconds - before.uptimeNanoseconds, 600_000_000)
        XCTAssertEqual(rig.states.all.suffix(2), [.ending(.hostEnded), .ended(.hostEnded)])
        rig.assertTeardown(quits: [false])
    }

    /// The player's own stop and a lost headset or display end at once, though the headset is worn. So
    /// does every end of a headset nobody wears.
    func testWhatIsNotHeld() throws {
        let cases: [(VrStreamEnd, worn: Bool, (VrRig) -> Void)] = [
            (.stopped, true, { $0.session.stop() }),
            (.headsetLeft, true, { $0.headset.onGone?() }),
            (.displayGone, true, { rig in MainActor.assumeIsolated { rig.presenter!.onEnd?(.displayGone) } }),
            (.displayUnavailable, true, { $0.link(0).onEnd?(.displayUnavailable) }),
            (.hostEnded, false, { $0.link(0).onEnd?(.hostEnded) }),
        ]
        for (reason, worn, trigger) in cases {
            let rig = try streaming()
            if !worn {
                rig.headset.sensor = false
                rig.headset.pass(1.2)
            }
            trigger(rig)
            try rig.waitForEnd()
            XCTAssertEqual(rig.states.all.suffix(2), [.streaming, .ended(reason)], "\(reason)")
        }
        // Without a presenter there is nothing to read it on.
        let noDisplay = VrRig([])
        noDisplay.headset.sensor = true
        noDisplay.presenterFails = true
        noDisplay.session.start()
        try noDisplay.waitForEnd()
        XCTAssertFalse(noDisplay.states.all.contains { if case .ending = $0 { true } else { false } })
    }

    /// During the hold another end keeps the reason. One that takes the headset away ends the hold,
    /// any other leaves it alone.
    func testALaterEndKeepsTheReason() throws {
        let ways: [(String, (VrRig) -> Void)] = [
            ("headset", { $0.headset.onGone?() }),
            ("display", { rig in MainActor.assumeIsolated { rig.presenter!.onEnd?(.displayGone) } }),
        ]
        for (name, lose) in ways {
            let rig = try streaming()
            let link = rig.link(0)
            link.onEnd?(.hostEnded)
            try rig.waitFor { rig.states.last == .ending(.hostEnded) }
            link.onEnd?(.hostError)
            try rig.waitForLooks()
            XCTAssertEqual(rig.states.last, .ending(.hostEnded), name)
            lose(rig)
            try rig.waitForEnd()
            XCTAssertEqual(rig.states.all.suffix(2), [.ending(.hostEnded), .ended(.hostEnded)], name)
            rig.assertTeardown(quits: [false])
        }
    }

    /// A stop in the same moment as the end: no hold outlives it, whichever claims the end and
    /// wherever the teardown is.
    func testAStopThatRacesTheEndHoldsNothing() throws {
        for i in 0..<30 {
            let rig = try streaming(), link = rig.link(0)
            DispatchQueue.concurrentPerform(iterations: 3) { j in
                if j == 0 { link.onEnd?(.hostEnded) } else {
                    Thread.sleep(forTimeInterval: Double(i % 6) * 0.0002)
                    rig.session.stop()
                }
            }
            try rig.waitForEnd()
            RunLoop.main.run(until: Date() + 0.01)
            XCTAssertEqual(rig.states.all.filter { if case .ended = $0 { true } else { false } }.count, 1)
            XCTAssertEqual(Array(rig.teardownSteps.suffix(2)), ["presenter.stop", "headset.close"])
            XCTAssertEqual(rig.teardownSteps.filter { $0 == "presenter.stop" }.count, 1)
        }
    }

    /// A session let go during the hold ends it, and leaves nothing behind.
    func testASessionReleasedDuringTheHoldEnds() throws {
        let rig = try streaming()
        rig.link(0).onEnd?(.hostEnded)
        try rig.waitFor { rig.states.last == .ending(.hostEnded) }
        weak var session = rig.session, presenter = rig.presenter
        rig.session = nil
        try rig.waitForEnd()
        XCTAssertEqual(rig.states.last, .ended(.hostEnded))
        rig.assertTeardown(quits: [false])
        try rig.waitFor { session == nil && presenter == nil }
    }

    // MARK: Release

    func testAStoppedSessionLeavesNothingBehind() throws {
        let rig = VrRig([.success(FakeVrLink())])
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        weak var session = rig.session, presenter = rig.presenter, link = rig.link(0)
        rig.session.stop()
        try rig.waitForEnd()
        rig.session = nil
        try rig.waitFor { session == nil && presenter == nil && link == nil }
    }

    func testAReleasedSessionEndsAsAStop() throws {
        let rig = VrRig([.success(FakeVrLink())])
        // Worn, and not held all the same.
        rig.headset.sensor = true
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        weak var session = rig.session, presenter = rig.presenter, link = rig.link(0)
        rig.session = nil
        try rig.waitForEnd()
        XCTAssertEqual(rig.states.all.suffix(2), [.streaming, .ended(.stopped)])
        rig.assertTeardown(quits: [true])
        try rig.waitFor { session == nil && presenter == nil && link == nil }
    }
}

// MARK: - Fakes

/// What the fakes did, in order.
extension XCTestCase {
    /// Sets the player's switch for controller rumble. The test's end puts the old value back.
    func setControllerRumble(_ on: Bool) {
        let saved = UserDefaults.standard.object(forKey: DefaultsKey.padRumble)
        addTeardownBlock { UserDefaults.standard.set(saved, forKey: DefaultsKey.padRumble) }
        UserDefaults.standard.set(on, forKey: DefaultsKey.padRumble)
    }
}

final class VrEvents: @unchecked Sendable {
    private let lock = NSLock()
    private var list: [String] = []
    func add(_ e: String) { lock.withLock { list.append(e) } }
    var all: [String] { lock.withLock { list } }
    func clear() { lock.withLock { list = [] } }
}

/// One session over the fakes, with every state it reported. It holds the presenter and the
/// links it dialed weakly, as a test of what a session leaves behind needs.
final class VrRig: @unchecked Sendable {
    let events: VrEvents
    let headset: FakeVrHeadset
    let controllers: FakeVrControllers
    let redial: FakeVrRedial
    var session: VrStreamSession!
    var presenterFails = false
    /// Hears a presenter's "start" and "stop" as each begins, on the main thread.
    var onPresenter: ((String, FakeVrPresenter) -> Void)?
    var presenterDrawsPanelCodes = true
    /// Runs in each dial, and fails it when it throws.
    var onDial: ((VrHeadset) throws -> Void)?
    /// Holds each dial until signalled.
    var dialGate: DispatchSemaphore?
    private(set) weak var presenter: FakeVrPresenter?
    /// Hears each state on the main thread.
    var onState: ((VrStreamState) -> Void)?
    private let lock = NSLock()
    private var pending: [Result<FakeVrLink, Error>]
    private var dialed: [() -> FakeVrLink?] = []
    private var heard: [VrStreamState] = []
    private var asks: [VrHeadset] = []

    /// `releaseWaitS` is long here, so no test ends because it ran slowly. The session gets `real`
    /// in place of the fake controllers, if given.
    init(_ links: [Result<FakeVrLink, Error>], waits: [Duration] = [], refreshHz: Int = 90, lowerHz: [Int]? = nil,
         releaseWaitS: Double = 60, holdS: Double = 60, hdr: VrHdr = .psvr2, events: VrEvents = VrEvents(),
         real: VrControllersPort? = nil, gazeDefaults: UserDefaults = .standard,
         strongestShape: SIMD2<Float> = VrShape.flat) {
        self.events = events
        headset = FakeVrHeadset(events: events)
        controllers = FakeVrControllers(events: events)
        redial = FakeVrRedial(waits: waits)
        pending = links
        session = VrStreamSession(
            refreshHz: refreshHz, lowerHz: lowerHz ?? [90].filter { $0 < refreshHz }, headset: headset,
            controllers: real ?? controllers,
            makePresenter: { [unowned self] _ in
                let made = FakeVrPresenter(events: events, fails: presenterFails)
                made.drawsPanelCodes = presenterDrawsPanelCodes
                made.onEvent = { [unowned self, unowned made] in onPresenter?($0, made) }
                presenter = made
                return made
            },
            dial: { [unowned self] ask in try self.dial(ask) }, redial: redial, releaseWaitS: releaseWaitS,
            holdS: holdS, hdr: hdr, gazeDefaults: gazeDefaults, strongestShape: strongestShape,
            onState: { [unowned self] state in
                self.lock.withLock { self.heard.append(state) }
                self.onState?(state)
            })
    }

    private func dial(_ ask: VrHeadset) throws -> VrStreamLink {
        events.add("dial")
        dialGate?.wait()
        let next = lock.withLock { () -> Result<FakeVrLink, Error>? in
            asks.append(ask)
            return pending.isEmpty ? nil : pending.removeFirst()
        }
        try onDial?(ask)
        guard let next else { throw PunktfunkClientError.connectFailed }
        let link = try next.get()
        link.events = events
        lock.withLock { dialed.append { [weak link] in link } }
        return link
    }

    var states: States { States(all: lock.withLock { heard }) }
    var asked: [VrHeadset] { lock.withLock { asks } }
    func link(_ i: Int) -> FakeVrLink { lock.withLock { dialed[i]()! } }

    struct States {
        let all: [VrStreamState]
        var last: VrStreamState? { all.last }
    }

    /// Spins the main run loop, which the session's main-thread steps need.
    func waitFor(_ timeout: TimeInterval = 60, _ condition: () -> Bool) throws {
        let end = Date() + timeout
        while !condition() {
            guard Date() < end else { throw VrTimeout() }
            RunLoop.main.run(until: Date() + 0.005)
        }
    }

    /// Until the session has looked `n` more times whether the headset is worn, or has ended.
    func waitForLooks(_ n: Int = 3) throws {
        let from = headset.looks
        try waitFor { if case .ended = self.states.last { true } else { headset.looks >= from + n } }
    }

    func waitForEnd() throws {
        try waitFor { if case .ended = self.states.last { true } else { false } }
    }

    var teardownSteps: [String] {
        events.all.filter { ["link.quit", "link.close", "presenter.stop", "headset.close"].contains($0) }
    }

    /// Each link closed once, told of a quit or not as `quits` says, then the presenter stopped
    /// and the USB session closed, once. The controllers, where a link took them, went back once.
    func assertTeardown(quits: [Bool], file: StaticString = #filePath, line: UInt = #line) {
        let links = quits.flatMap { $0 ? ["link.quit", "link.close"] : ["link.close"] }
        XCTAssertEqual(teardownSteps, links + ["presenter.stop", "headset.close"], file: file, line: line)
        let controllers = events.all.filter { $0.hasPrefix("controllers.") }
        XCTAssertTrue([[], ["controllers.open", "controllers.close"]].contains(controllers),
                      "\(controllers)", file: file, line: line)
    }
}

struct VrTimeout: Error {}

final class FakeVrHeadset: VrHeadsetPort, @unchecked Sendable {
    let events: VrEvents
    let optics = Psvr2Optics(distortion: Psvr2Distortion(params: .zero, version: 4), ipdMM: 63)
    var fails = false
    /// The next so many levels fail.
    var refusals = 0
    /// How long the headset takes for a level, seconds.
    var levelTakes = 0.0
    /// Why its light and calibration streams do not open.
    var refusesHands: Psvr2Error?
    /// Holds each open until signalled, or for a minute.
    var openGate: DispatchSemaphore?
    /// The camera modes it does not take, and how many of the next requests it refuses.
    var refusedCameras: Set<Psvr2CameraMode> = []
    var cameraRefusals = 0
    /// Holds a request of the mode until signalled, or for a minute.
    var cameraGates: [Psvr2CameraMode: DispatchSemaphore] = [:]
    private(set) var onGone: (@Sendable () -> Void)?
    /// What gets the light reports, as `Psvr2Headset`'s USB session holds it.
    private(set) var cameras: SenseCameras?

    init(events: VrEvents) { self.events = events }

    func open(cameras: SenseCameras?, onGone: @escaping @Sendable () -> Void) throws -> Psvr2Optics {
        events.add(cameras == nil ? "headset.open" : "headset.open hands")
        _ = openGate?.wait(timeout: .now() + 60)
        if fails { throw Psvr2Error.notFound }
        if cameras != nil, let refusesHands { throw refusesHands }
        (self.cameras, self.onGone) = (cameras, onGone)
        return optics
    }

    func setCameras(_ mode: Psvr2CameraMode) throws {
        events.add("cameras \(mode.rawValue)")
        _ = cameraGates[mode]?.wait(timeout: .now() + 60)
        if refusedCameras.contains(mode) { throw Psvr2Error.notOpen }
        guard cameraRefusals == 0 else {
            cameraRefusals -= 1
            throw Psvr2Error.io("aborted")
        }
    }

    func setBrightness(_ level: Int) throws {
        Thread.sleep(forTimeInterval: levelTakes)
        events.add("level \(level)")
        guard refusals == 0 else {
            refusals -= 1
            throw Psvr2Error.io("refused")
        }
    }

    /// What it reports while it was told to report gaze; nothing without this.
    var gazeReport: (@Sendable () -> VrGazeReading?)?
    /// How long it takes for a gaze request, seconds, and how many of the next ones it refuses.
    var gazeTakes = 0.0
    var gazeRefusals = 0
    /// Signals `asked` for each gaze request, and holds it until `answer` or for a minute.
    var gazeGate: (asked: DispatchSemaphore, answer: DispatchSemaphore)?
    /// The USB session is over, so that no request goes out.
    var gazeOver = false
    private let gazeState = OSAllocatedUnfairLock(initialState: (reports: false, lost: false))
    var gaze: VrGazeReading? { gazeState.withLock { $0.reports } ? gazeReport?() : nil }
    var gazeLost: Bool {
        get { gazeState.withLock { $0.lost } }
        set { gazeState.withLock { $0.lost = newValue } }
    }

    @discardableResult
    func setGaze(_ on: Bool) throws -> Bool {
        Thread.sleep(forTimeInterval: gazeTakes)
        gazeGate?.asked.signal()
        _ = gazeGate?.answer.wait(timeout: .now() + 60)
        events.add("gaze \(on ? "on" : "off")")
        if gazeRefusals > 0 {
            gazeRefusals -= 1
            throw Psvr2Error.io("refused")
        }
        gazeState.withLock { $0.reports = on }
        return !gazeOver
    }

    func close() {
        cameras = nil
        events.add("headset.close")
    }
    var ipdMM: UInt8 { 63 }

    private let wearing = OSAllocatedUnfairLock(initialState: (reading: false, ns: Int64(0), worn: VrWorn(), looks: 0))
    /// What the sensor reads in each report. Off, so no end is held.
    var sensor: Bool {
        get { wearing.withLock { $0.reading } }
        set {
            wearing.withLock {
                $0.worn.note($0.reading, at: $0.ns)
                $0.reading = newValue
            }
        }
    }
    /// Lets `s` seconds pass for the reports. No others pass, however slow the machine is.
    func pass(_ s: Double) { wearing.withLock { $0.ns += Int64(s * 1e9) } }
    /// How often the session has asked whether somebody wears it.
    var looks: Int { wearing.withLock { $0.looks } }
    var worn: Bool {
        wearing.withLock {
            $0.looks += 1
            $0.worn.note($0.reading, at: $0.ns)
            return $0.worn.isWorn(at: $0.ns)
        }
    }
}

final class FakeVrControllers: VrControllersPort, @unchecked Sendable {
    let events: VrEvents
    /// How far the trigger of each is pulled; nil for one that is off.
    var trigger: (left: Float?, right: Float?) = (nil, nil)
    private(set) var onReport: (@Sendable () -> Void)?
    /// Holds the last report of a close until signalled, or for a minute.
    var lastWrite: DispatchSemaphore?
    private let lock = NSLock()
    private var isOpen = false
    private var asks: [(ns: Int64, toHostNs: Int64)] = []
    private var eyesCame = false
    private var outputs: [PunktfunkVrOutput] = []

    init(events: VrEvents) { self.events = events }

    /// Makes the cameras' side, which this fake's close leaves alone.
    var hands: ((@escaping @Sendable (Psvr2CameraMode) throws -> Void) -> SenseCameras)?

    func startHands(setCameras: @escaping @Sendable (Psvr2CameraMode) throws -> Void) -> SenseCameras? {
        hands?(setCameras)
    }

    func open(onReport: @escaping @Sendable () -> Void) {
        self.onReport = onReport
        guard lock.withLock({ () -> Bool in defer { isOpen = true }; return !isOpen }) else { return }
        events.add("controllers.open")
    }

    func close(in released: DispatchGroup) {
        guard lock.withLock({ () -> Bool in defer { isOpen = false }; return isOpen }) else { return }
        events.add("controllers.close")
        guard let lastWrite else { return }
        DispatchQueue.global().async(group: released) { [events] in
            _ = lastWrite.wait(timeout: .now() + 60)
            events.add("released")
        }
    }

    func add(to state: inout PunktfunkVrState, at ns: Int64, toHostNs: Int64) {
        lock.withLock {
            asks.append((ns, toHostNs))
            if state.present & UInt8(PUNKTFUNK_VR_STATE_EYES) != 0 { eyesCame = true }
        }
        if let left = trigger.left {
            state.left.trigger = left
            state.present |= UInt8(PUNKTFUNK_VR_STATE_LEFT)
        }
        if let right = trigger.right {
            state.right.trigger = right
            state.present |= UInt8(PUNKTFUNK_VR_STATE_RIGHT)
        }
    }

    func play(_ output: PunktfunkVrOutput) { lock.withLock { outputs.append(output) } }

    var asked: [(ns: Int64, toHostNs: Int64)] { lock.withLock { asks } }
    /// Whether a state it was handed held eyes already.
    var sawEyes: Bool { lock.withLock { eyesCame } }
    var played: [PunktfunkVrOutput] { lock.withLock { outputs } }
}

/// Holds `onRefresh` after its stop, as `VrPresenter` does.
final class FakeVrPresenter: VrPresenting, @unchecked Sendable {
    struct Submit {
        let renderPose: VrRenderPose?
        let generation: UInt64?
        let shape: SIMD2<Float>
    }

    let events: VrEvents
    var fails: Bool
    var onEvent: ((String) -> Void)?
    /// How long each submit takes.
    var submitDelay: TimeInterval = 0
    var drawsPanelCodes = true
    private(set) var refreshHz: Int?
    private(set) var setLight: VrPresenter.SetLight?
    private(set) var onRefresh: ((Psvr2Pose?, Int64, VrRenderPose?) -> Void)?
    private(set) var onEnd: ((VrPresenterError) -> Void)?
    private let lock = NSLock()
    private var submits: [Submit] = []

    init(events: VrEvents, fails: Bool) {
        self.events = events
        self.fails = fails
    }

    @MainActor
    func start(refreshHz: Int, setLight: VrPresenter.SetLight?, onRefresh: ((Psvr2Pose?, Int64, VrRenderPose?) -> Void)?,
               onEnd: ((VrPresenterError) -> Void)?) throws {
        events.add("presenter.start")
        saidBeforeStart = said
        onEvent?("start")
        if fails || refreshHz <= 0 { throw VrPresenterError.noDisplay }
        _ = try VrPresenter.period(refreshHz: refreshHz)
        self.refreshHz = refreshHz
        self.setLight = setLight
        self.onRefresh = onRefresh
        self.onEnd = onEnd
    }

    @MainActor func stop() {
        events.add("presenter.stop")
        onEvent?("stop")
    }

    /// Each card of text it was handed, in order.
    private(set) var said: [VrWords?] = []
    private(set) var saidBeforeStart: [VrWords?] = []
    @MainActor func say(_ words: VrWords?) { said.append(words) }

    func submit(_ image: ReadyImage, renderPose: VrRenderPose?, trackingGeneration: UInt64?, shape: SIMD2<Float>) {
        if submitDelay > 0 { Thread.sleep(forTimeInterval: submitDelay) }
        lock.withLock { submits.append(Submit(renderPose: renderPose, generation: trackingGeneration, shape: shape)) }
        events.add("presenter.submit")
    }

    /// Holds each picture of the room screen until signalled, or for a minute.
    var roomScreenGate: DispatchSemaphore?
    func submitRoomScreen(_ image: ReadyImage) {
        events.add("room.picture.begin")
        _ = roomScreenGate?.wait(timeout: .now() + 60)
        events.add("room.picture")
        lock.withLock { roomSince = CACurrentMediaTime() }
    }
    /// When the room screen was shown or got its last picture, nil while it is hidden, as the presenter
    /// keeps it. A test moves it back to let time pass.
    var roomSince: TimeInterval?
    /// Runs as the room screen is hidden.
    var onHidden: (() -> Void)?
    func setRoomScreen(_ state: VrRoomScreenState) {
        events.add("room.\(state)")
        lock.withLock { roomSince = state == .hidden ? nil : roomSince ?? CACurrentMediaTime() }
        if state == .hidden { onHidden?() }
    }

    func stats() -> VrPresentStats {
        var stats = VrPresentStats()
        stats.roomScreenWaitS = lock.withLock { roomSince }.map { CACurrentMediaTime() - $0 }
        return stats
    }

    let mirror = NSView()
    @MainActor func makeMirror() -> NSView? { mirror }

    var submitted: [Submit] { lock.withLock { submits } }

    /// One refresh, as the presenter's link thread makes it, drawing the picture of `drawn` for
    /// the first time.
    func refresh(generation: UInt64, at ns: Int64, x: Float = 0, drawn: VrRenderPose? = nil) {
        let pose = Psvr2Pose(
            trackingGeneration: generation, poseAgeNs: 0, position: SIMD3(x, 1.6, 0),
            orientation: simd_quatf(ix: 0, iy: 0, iz: 0, r: 1), linearVelocity: nil,
            angularVelocity: nil, predicted: true)
        onRefresh?(pose, ns, drawn)
    }

    /// `count` refreshes from `t0`, each the first drawing of a picture that lights `delayNs`
    /// after the time it was predicted for, on a host clock `offsetNs` ahead of this Mac's.
    func show(_ count: Int, delayNs: Int64, from t0: Int64, offsetNs: Int64 = 0) {
        for i in 0..<count {
            let at = t0 + Int64(i) * 11_000_000
            refresh(generation: 1, at: at, drawn: .predicted(forUptimeNs: at - delayNs, offsetNs: offsetNs))
        }
    }
}

final class FakeVrLink: VrStreamLink, @unchecked Sendable {
    var events: VrEvents?
    let eyeSize: (width: UInt32, height: UInt32)?
    let codec = VideoCodec.hevc
    let refreshMilliHz: UInt32
    /// Runs as the session takes the link in.
    var onLanding: (() -> Void)?
    /// The close needs the main thread, as the real link's does.
    var closesOnMain = false
    var clockOffsetNs: Int64 {
        onLanding?()
        return offsetNs
    }
    var offsetNs: Int64
    private let startFails: Bool
    private let framesOnStart: Int
    /// Each send waits for one signal, and logs its start and end.
    private let sendGate: DispatchSemaphore?
    private(set) var onFrame: (@Sendable (ReadyImage, VrRenderPose?) -> Void)?
    private(set) var onEnd: (@Sendable (VrStreamEnd) -> Void)?
    private let lock = NSLock()
    private var states: [PunktfunkVrState] = []
    private var waiting: [PunktfunkVrOutput] = []
    private var closed = false

    init(eyeSize: (width: UInt32, height: UInt32)? = (2000, 2040), refreshMilliHz: UInt32 = 89_910,
         offsetNs: Int64 = 0, startFails: Bool = false, framesOnStart: Int = 0, sendGate: DispatchSemaphore? = nil) {
        self.eyeSize = eyeSize
        self.refreshMilliHz = refreshMilliHz
        self.offsetNs = offsetNs
        self.startFails = startFails
        self.framesOnStart = framesOnStart
        self.sendGate = sendGate
    }

    @MainActor
    func start(onFrame: @escaping @Sendable (ReadyImage, VrRenderPose?) -> Void,
               onEnd: @escaping @Sendable (VrStreamEnd) -> Void) -> Bool {
        events?.add("link.start")
        if startFails { return false }
        self.onFrame = onFrame
        self.onEnd = onEnd
        for _ in 0..<framesOnStart { frame(renderPose: nil) }
        return true
    }

    func send(_ state: PunktfunkVrState) -> Bool {
        if let sendGate {
            events?.add("link.send.begin")
            sendGate.wait()
        }
        lock.withLock { states.append(state) }
        if sendGate != nil { events?.add("link.send.end") }
        return true
    }

    func close(quit: Bool) {
        if quit { events?.add("link.quit") }
        lock.withLock { closed = true }
        if closesOnMain {
            events?.add("link.closing")
            DispatchQueue.main.sync {}
        }
        events?.add("link.close")
    }

    private var layout: (layout: UInt32, named: Bool)?
    private var layoutReads = 0
    /// The host's screen layout: whether it names the room screen; nil before one came.
    func tell(named: Bool) { lock.withLock { layout = ((layout?.layout ?? 0) + 1, named) } }
    /// How often the session has looked at the layout.
    var looks: Int { lock.withLock { layoutReads } }
    var roomScreen: (layout: UInt32, named: Bool)? {
        lock.withLock {
            layoutReads += 1
            return layout
        }
    }
    /// The callbacks of each decoder of the room screen's stream, the last one the newest.
    var roomScreens: [(picture: @Sendable (ReadyImage) -> Void, end: @Sendable () -> Void)] { lock.withLock { decoders } }
    private var decoders: [(picture: @Sendable (ReadyImage) -> Void, end: @Sendable () -> Void)] = []
    var roomScreenFails = false

    func startRoomScreen(onPicture: @escaping @Sendable (ReadyImage) -> Void,
                         onEnd: @escaping @Sendable () -> Void) -> Bool {
        events?.add("room.start")
        if roomScreenFails { return false }
        lock.withLock { decoders.append((onPicture, onEnd)) }
        return true
    }

    func stopRoomScreen() { events?.add("room.stop") }

    /// Answers as a host does: its next layout names the eyes alone.
    func askForEyesOnly() {
        events?.add("room.eyesOnly")
        tell(named: false)
    }

    var sent: [PunktfunkVrState] { lock.withLock { states } }
    /// The host's outputs not yet pulled.
    var outputs: [PunktfunkVrOutput] {
        get { lock.withLock { waiting } }
        set { lock.withLock { waiting = newValue } }
    }

    func nextOutput() throws -> PunktfunkVrOutput? {
        Thread.sleep(forTimeInterval: 0.002)
        return try lock.withLock {
            if closed { throw PunktfunkClientError.closed }
            return waiting.isEmpty ? nil : waiting.removeFirst()
        }
    }

    /// One decoded frame, as a decoder's callback thread hands it on.
    func frame(renderPose: VrRenderPose?) { onFrame?(Self.image(), renderPose) }

    static func image() -> ReadyImage {
        var buffer: CVPixelBuffer?
        CVPixelBufferCreate(nil, 16, 16, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, nil, &buffer)
        return .video(buffer!, isHDR: false)
    }

    /// A frame whose trailer predicted it for `ns` on this Mac's uptime clock.
    func frame(predictedUptimeNs ns: Int64) {
        frame(renderPose: .predicted(forUptimeNs: ns, offsetNs: clockOffsetNs))
    }
}

extension VrRenderPose {
    /// A render pose predicted for `ns` on this Mac's clock, by a host clock `offsetNs` ahead.
    static func predicted(forUptimeNs ns: Int64, offsetNs: Int64 = 0, gazeWanted: Bool = false,
                          shape: SIMD2<Float> = VrShape.flat) -> VrRenderPose {
        var c = PunktfunkVrRenderPose()
        c.shape = (shape.x, shape.y)
        c.gaze_wanted = gazeWanted ? 1 : 0
        c.predicted_ns = UInt64(bitPattern: VrClock.hostNs(uptimeNs: ns, offsetNs: offsetNs))
        c.orientation = (1, 0, 0, 0)
        return VrRenderPose(c)
    }
}

final class FakeVrRedial: VrRedialPolicy {
    private let lock = NSLock()
    private var waits: [Duration]
    private var streams = 0
    private var asked = 0

    init(waits: [Duration]) { self.waits = waits }

    func next() -> Duration? {
        lock.withLock {
            asked += 1
            return waits.isEmpty ? nil : waits.removeFirst()
        }
    }

    func streamed() { lock.withLock { streams += 1 } }
    var streamedCount: Int { lock.withLock { streams } }
    var nextCount: Int { lock.withLock { asked } }
}
#endif
