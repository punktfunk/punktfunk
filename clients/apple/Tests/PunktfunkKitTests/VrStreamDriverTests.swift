// VrStreamDriver: when Start in VR shows, what each end says, and that every way out reaches the
// session's stop without holding the main thread.

#if os(macOS)
import AppKit
import XCTest

@testable import PunktfunkKit

@MainActor
final class VrStreamDriverTests: XCTestCase {
    private let host = UUID()

    private func driver(
        access: Bool = true, display: Bool = true, usb: Bool = true,
        center: NotificationCenter = NotificationCenter()
    ) -> VrStreamDriver {
        let driver = VrStreamDriver(access: access, watches: false, windows: false, center: center)
        driver.headsetChanged(display: display, usb: usb)
        return driver
    }

    @discardableResult
    private func start(_ driver: VrStreamDriver, _ fake: FakeVrControl = FakeVrControl()) -> FakeVrControl {
        driver.start(hostID: host, hostName: "Desk", tier: .normal, coreLines: { _ in [] }) {
            fake.onState = $0
            return fake
        }
        return fake
    }

    private func spin(_ timeout: TimeInterval = 5, until condition: () -> Bool) throws {
        let end = Date() + timeout
        while !condition() {
            guard Date() < end else { throw VrTimeout() }
            RunLoop.main.run(until: Date() + 0.005)
        }
    }

    // MARK: Start in VR

    /// Only a build that may read the headset, with its display and USB both present, and no VR
    /// stream running, can start one.
    func testStartNeedsAccessDisplayAndUsbWithNoStreamRunning() {
        for access in [false, true] {
            for display in [false, true] {
                for usb in [false, true] {
                    let d = driver(access: access, display: display, usb: usb)
                    XCTAssertEqual(d.canStart, access && display && usb, "\(access) \(display) \(usb)")
                }
            }
        }
        let d = driver()
        start(d)
        XCTAssertFalse(d.canStart)
    }

    /// The App Store build has no USB exception and offers nothing; an unsandboxed run may.
    func testOnlyASandboxWithTheUsbExceptionMayReadTheHeadset() {
        XCTAssertTrue(VrUsbAccess.allowed(sandboxed: false, userClients: []))
        XCTAssertTrue(VrUsbAccess.allowed(sandboxed: true, userClients: [VrUsbAccess.userClient]))
        XCTAssertFalse(VrUsbAccess.allowed(sandboxed: true, userClients: []))
        XCTAssertFalse(VrUsbAccess.allowed(sandboxed: true, userClients: ["AppleUSBHostDeviceUserClient"]))
    }

    func testAStartThatCannotRunMakesNoSession() {
        var made = false
        let d = driver(usb: false)
        XCTAssertFalse(d.start(hostID: host, hostName: "Desk", tier: .normal, coreLines: { _ in [] }) { _ in
            made = true
            return FakeVrControl()
        })
        XCTAssertFalse(made)
        XCTAssertNil(d.live)
    }

    // MARK: Ends

    /// Each end reads as the matching normal-session end, or in words of its own for the headset.
    func testEachEndReadsAsTheMatchingSessionEnd() {
        let cases: [(VrStreamEnd, String?)] = [
            (.stopped, nil),
            (.headsetUnavailable, String(localized: L10n.appleVrHeadsetUnavailable)),
            (.headsetLeft, String(localized: L10n.appleVrHeadsetLeft)),
            (.displayGone, String(localized: L10n.appleVrHeadsetLeft)),
            (.displayUnavailable, String(localized: L10n.appleVrDisplayUnavailable)),
            (.hostAnsweredPlain, L10n.appleVrHostPlain(host: "Desk")),
            (.connectFailed, L10n.appleDialUnreachablePinned(host: "Desk")),
            (.refused(.busy, said: nil),
             L10n.dialHostReason(host: "Desk", reason: HostRejection.busy.userMessage)),
            (.refused(.busy, said: "SteamVR stopped"),
             L10n.dialHostReason(host: "Desk", reason: "SteamVR stopped")),
            (.connectionLost, L10n.appleEndedLost(host: "Desk")),
            (.hostEnded, L10n.appleEndedByHost(host: "Desk")),
        ]
        for (end, said) in cases {
            let d = driver()
            let fake = start(d)
            fake.onState?(.ended(end))
            XCTAssertEqual(d.endMessage, said, "\(end)")
            XCTAssertNil(d.live, "\(end)")
            XCTAssertTrue(d.canStart, "\(end)")
        }
    }

    /// A state from a session that already ended changes nothing about the next one.
    func testAnEarlierSessionsStateIsIgnored() {
        let d = driver()
        let first = start(d)
        first.onState?(.ended(.stopped))
        let second = start(d)
        first.onState?(.ended(.hostEnded))
        XCTAssertEqual(d.live?.state, .openingHeadset)
        XCTAssertNil(d.endMessage)
        second.onState?(.streaming)
        XCTAssertEqual(d.live?.state, .streaming)
    }

    // MARK: Every way out reaches stop

    func testDisconnectStops() {
        let d = driver()
        let fake = start(d)
        d.stop()
        XCTAssertEqual(fake.stops, 1)
    }

    /// The window's close button, and the OK under an end message, close the window.
    func testClosingTheWindowStops() {
        let d = driver()
        let fake = start(d)
        d.windowClosed()
        XCTAssertEqual(fake.stops, 1)
    }

    func testTheRealWindowsCloseButtonStops() {
        let d = VrStreamDriver(access: true, watches: false, windows: true, center: NotificationCenter())
        d.headsetChanged(display: true, usb: true)
        let fake = start(d)
        d.window?.close()
        XCTAssertEqual(fake.stops, 1)
        XCTAssertNil(d.window)
    }

    func testSleepStops() {
        let center = NotificationCenter()
        let d = driver(center: center)
        let fake = start(d)
        center.post(name: NSWorkspace.willSleepNotification, object: nil)
        XCTAssertEqual(fake.stops, 1)
    }

    func testAQuitWithNoStreamQuitsAtOnce() {
        XCTAssertFalse(driver().terminate { _ in XCTFail("no reply is due") })
    }

    /// A quit stops the stream and answers once it has ended, once.
    func testAQuitWaitsForTheEnd() throws {
        let d = driver()
        let fake = start(d)
        var replies: [Bool] = []
        XCTAssertTrue(d.terminate { replies.append($0) })
        XCTAssertEqual(fake.stops, 1)
        XCTAssertEqual(replies, [])
        fake.onState?(.ended(.stopped))
        XCTAssertEqual(replies, [true])
        RunLoop.main.run(until: Date() + VrStreamDriver.quitWaitS + 0.3)
        XCTAssertEqual(replies, [true])
    }

    func testAQuitGivesUpWaitingAfterTheCap() throws {
        let d = driver()
        start(d)
        var replies: [Bool] = []
        XCTAssertTrue(d.terminate { replies.append($0) })
        try spin(VrStreamDriver.quitWaitS + 1) { !replies.isEmpty }
        XCTAssertEqual(replies, [true])
    }

    /// Over a real session: the quit's teardown runs on the main thread while the quit waits, and
    /// the host hears the quit.
    func testAQuitOverARealSessionTearsDownWithoutHoldingTheMainThread() throws {
        let events = VrEvents()
        let headset = FakeVrHeadset(events: events)
        let d = driver()
        XCTAssertTrue(d.start(hostID: host, hostName: "Desk", tier: .normal, coreLines: { _ in [] }) {
            VrStreamSession(
                refreshHz: 90, headset: headset,
                makePresenter: { _ in FakeVrPresenter(events: events, fails: false) },
                dial: { _ in
                    let link = FakeVrLink()
                    link.events = events
                    return link
                },
                redial: FakeVrRedial(waits: []), onState: $0)
        })
        try spin { d.live?.state == .streaming }
        var replies: [Bool] = []
        let asked = Date()
        XCTAssertTrue(d.terminate { replies.append($0) })
        XCTAssertLessThan(Date().timeIntervalSince(asked), 0.1, "the quit returns to the run loop")
        try spin(VrStreamDriver.quitWaitS - 0.5) { !replies.isEmpty }
        XCTAssertNil(d.live)
        XCTAssertEqual(
            events.all.filter { ["link.quit", "link.close", "presenter.stop", "headset.close"].contains($0) },
            ["link.quit", "link.close", "presenter.stop", "headset.close"])
    }

    /// An unplugged headset ends the stream by itself and says so.
    func testAnUnpluggedHeadsetEndsTheStream() throws {
        let events = VrEvents()
        let headset = FakeVrHeadset(events: events)
        let d = driver()
        d.start(hostID: host, hostName: "Desk", tier: .normal, coreLines: { _ in [] }) {
            VrStreamSession(
                refreshHz: 90, headset: headset,
                makePresenter: { _ in FakeVrPresenter(events: events, fails: false) },
                dial: { _ in FakeVrLink() }, redial: FakeVrRedial(waits: []), onState: $0)
        }
        try spin { d.live?.state == .streaming }
        headset.onGone?()
        try spin { d.live == nil }
        XCTAssertEqual(d.endMessage, String(localized: L10n.appleVrHeadsetLeft))
        XCTAssertTrue(events.all.contains("headset.close"))
    }

    // MARK: Stats overlay

    func testTheOverlayAddsTheVrLinesAfterTheCoreLines() throws {
        let d = driver()
        let fake = FakeVrControl()
        fake.statsValue.present.refreshes = 200
        fake.statsValue.present.missedRefreshes = 3
        fake.statsValue.framesHeldForGeneration = 4
        fake.statsValue.framesWithoutRenderPose = 5
        let core = PunktfunkConnection.HudLine(role: .primary, text: "core")
        d.start(hostID: host, hostName: "Desk", tier: .normal, coreLines: { _ in [core] }) {
            fake.onState = $0
            return fake
        }
        d.tick()
        XCTAssertEqual(d.lines.map(\.text), [
            "core",
            L10n.appleOverlayVrMissed(value: "3 (1.5%)"),
            L10n.appleOverlayVrHeld(value: "4"),
            L10n.appleOverlayVrNoPose(value: "5"),
        ])
        fake.onState?(.ended(.stopped))
        XCTAssertEqual(d.lines, [])
    }

    /// Compact shows missed refreshes alone; Off shows nothing.
    func testTheVrLinesFollowTheTier() {
        var stats = VrStreamStats()
        stats.present.missedRefreshes = 1
        XCTAssertEqual(VrStatsLines.lines(stats, tier: .off), [])
        XCTAssertEqual(VrStatsLines.lines(stats, tier: .compact).map(\.text),
                       [L10n.appleOverlayVrMissed(value: "1 (0.0%)")])
        XCTAssertEqual(VrStatsLines.lines(stats, tier: .detailed).count, 3)
    }

    // MARK: Dial

    /// HEVC always, PyroWave where this Mac decodes it; the player's pick leads when offered.
    func testTheDialOffersHevcAndPyroWaveWithThePlayersPick() {
        let hevc = PunktfunkConnection.codecHEVC
        let pyro = PunktfunkConnection.codecPyroWave
        XCTAssertEqual(VrDial.codecs(setting: "auto", pyroWave: false).offered, hevc)
        XCTAssertEqual(VrDial.codecs(setting: "auto", pyroWave: true).offered, hevc | pyro)
        XCTAssertEqual(VrDial.codecs(setting: "pyrowave", pyroWave: true).preferred, pyro)
        XCTAssertEqual(VrDial.codecs(setting: "pyrowave", pyroWave: false).preferred, 0)
        XCTAssertEqual(VrDial.codecs(setting: "hevc", pyroWave: true).preferred, hevc)
        XCTAssertEqual(VrDial.codecs(setting: "h264", pyroWave: true).preferred, 0)
    }
}

/// A VR stream that does nothing but count, and reports the states a test gives it.
final class FakeVrControl: VrStreamControl {
    var onState: (@MainActor (VrStreamState) -> Void)?
    var statsValue = VrStreamStats()
    private(set) var starts = 0
    private(set) var stops = 0

    func start() { starts += 1 }
    func stop() { stops += 1 }
    func stats() -> VrStreamStats { statsValue }
}
#endif
