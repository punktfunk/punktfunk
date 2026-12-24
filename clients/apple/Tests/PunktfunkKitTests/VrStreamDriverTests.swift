// VrStreamDriver: when Start in VR shows, how a start waits for the headset, what each end says,
// and that every way out ends the wait or reaches the session's stop without holding the main
// thread.

#if os(macOS)
import AppKit
import Combine
import PunktfunkCore
import XCTest
import os

@testable import PunktfunkKit

@MainActor
final class VrStreamDriverTests: XCTestCase {
    private let host = UUID()
    /// The driver's clock, in seconds.
    private var clock: TimeInterval = 100
    private static let up = VrHeadsetFacts(usb: true, display: .desktop)
    private static let off = VrHeadsetFacts()
    private static let kept = VrHeadsetFacts(usb: true, display: .offDesktop)

    /// A driver on a Mac that saw a headset before only when `seen`, whose facts have settled.
    private func driver(
        access: Bool = true, facts: VrHeadsetFacts = VrHeadsetFacts(usb: true, display: .desktop), seen: Bool = false,
        center: NotificationCenter = NotificationCenter(),
        askForDesktop: @escaping @MainActor () -> VrDisplay.Asked = { .unavailable },
        takeOffDesktop: @escaping @MainActor () -> Void = {},
        quitWaitS: Double = VrStreamDriver.quitWaitS
    ) -> VrStreamDriver {
        let suite = "vr-driver-tests"
        let defaults = UserDefaults(suiteName: suite)!
        defaults.removePersistentDomain(forName: suite)
        addTeardownBlock { UserDefaults.standard.removePersistentDomain(forName: suite) }
        if seen { defaults.set(true, forKey: DefaultsKey.vrHeadsetSeen) }
        let driver = VrStreamDriver(
            access: access, watches: false, windows: false, defaults: defaults, center: center,
            askForDesktop: askForDesktop, takeOffDesktop: takeOffDesktop, quitWaitS: quitWaitS, now: { self.clock })
        driver.headsetChanged(facts)
        clock += VrHeadsetWait.settleS
        return driver
    }

    /// The headset's facts change, and the driver's timer runs once they have settled.
    private func settle(_ driver: VrStreamDriver, _ facts: VrHeadsetFacts) {
        driver.headsetChanged(facts)
        clock += VrHeadsetWait.settleS
        driver.tick()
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

    /// Only a build that may read the headset, on a Mac that has seen one, with no VR stream
    /// running or waiting, can start one. The headset may be off.
    func testStartNeedsAccessAndAHeadsetSeenOnceWithNoStreamRunning() {
        let places: [VrDisplay.Place] = [.nowhere, .offDesktop, .desktop]
        for access in [false, true] {
            for seen in [false, true] {
                for usb in [false, true] {
                    for display in places {
                        let facts = VrHeadsetFacts(usb: usb, display: display)
                        XCTAssertEqual(
                            driver(access: access, facts: facts, seen: seen).canStart,
                            access && (seen || usb || display != .nowhere), "\(access) \(seen) \(facts)")
                    }
                }
            }
        }
        let d = driver()
        start(d)
        XCTAssertFalse(d.canStart)
        let waiting = driver(facts: Self.off, seen: true)
        start(waiting)
        XCTAssertFalse(waiting.canStart)
    }

    /// A headset seen once is remembered: gone again, and at the next launch, VR stays offered.
    func testASeenHeadsetIsRemembered() throws {
        let d = driver()
        d.headsetChanged(Self.off)
        XCTAssertTrue(d.canStart)
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "vr-driver-tests"))
        XCTAssertTrue(
            VrStreamDriver(access: true, watches: false, windows: false, defaults: defaults).canStart)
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
        let d = driver(facts: Self.off)
        XCTAssertFalse(d.start(hostID: host, hostName: "Desk", tier: .normal, coreLines: { _ in [] }) { _ in
            made = true
            return FakeVrControl()
        })
        XCTAssertFalse(made)
        XCTAssertNil(d.live)
    }

    /// A session that can't be built (the headset's USB did not open) says so, and the next
    /// click may try again.
    func testASessionThatCannotBeBuiltSaysSo() {
        let d = driver()
        XCTAssertFalse(d.start(hostID: host, hostName: "Desk", tier: .normal, coreLines: { _ in [] }) { _ in nil })
        XCTAssertNil(d.live)
        XCTAssertTrue(d.canStart)
        XCTAssertEqual(d.status.endMessage, String(localized: L10n.appleVrHeadsetUnavailable))
    }

    /// A home observes the driver: a stream's states and stats ticks never redraw it, only its
    /// start and end.
    func testOnlyAStartAndAnEndRedrawAHome() {
        let d = driver()
        var redraws = 0
        let watch = d.objectWillChange.sink { redraws += 1 }
        defer { watch.cancel() }
        let fake = start(d)
        XCTAssertEqual(redraws, 1)
        for n in 1...3 {
            fake.onState?(n == 2 ? .reconnecting : .streaming)
            fake.statsValue.present.missedRefreshes = n
            d.tick()
        }
        d.headsetChanged(VrHeadsetFacts(display: .desktop))
        XCTAssertEqual(redraws, 1)
        XCTAssertEqual(d.status.lines.count, 3)
        fake.onState?(.ended(.stopped))
        XCTAssertEqual(redraws, 2)
    }

    /// What the host says on the connection is in the window a second later, with the statistics
    /// on or off, and gone with the stream or once the host takes it back. A host that says
    /// nothing leaves the window without.
    func testTheHostsNoticeReachesTheWindow() {
        for tier in [StatsVerbosity.off, .normal] {
            let (d, fake) = (driver(), FakeVrControl())
            var said: String?
            d.start(hostID: host, hostName: "Desk", tier: tier, coreLines: { _ in [] }, hostNotice: { said }) {
                fake.onState = $0
                return fake
            }
            fake.onState?(.streaming)
            d.tick()
            XCTAssertNil(d.status.notice)
            said = "SteamVR Home keeps crashing on the host."
            d.tick()
            XCTAssertEqual(d.status.notice, said)
            XCTAssertEqual(d.status.lines.isEmpty, tier == .off, "the notice is no statistics line")
            said = nil
            d.tick()
            XCTAssertNil(d.status.notice, "taken back while the stream runs")
            said = "SteamVR Home keeps crashing on the host."
            d.tick()
            XCTAssertEqual(d.status.notice, said)
            fake.onState?(.ended(.stopped))
            XCTAssertNil(d.status.notice)
        }
    }

    // MARK: What the headset says

    private let connecting = VrWords(headline: L10n.dialConnectingTo(host: "Desk"))
    private let reconnecting = VrWords(headline: String(localized: L10n.noticeReconnecting))
    private let starting = VrWords(headline: String(localized: L10n.appleVrStarting))
    private let waiting = VrWords(headline: L10n.appleVrWaitingPicture(host: "Desk"))

    /// From the click to the first picture the headset says what the stream waits for, once: neither
    /// a tick nor the next state draws the same words again.
    func testTheHeadsetSaysThatItConnectsUntilTheFirstPicture() {
        let d = driver(), fake = start(d)
        for state in [VrStreamState.openingHeadset, .connecting, .streaming] {
            fake.onState?(state)
            for _ in 0..<3 { d.tick() }
        }
        XCTAssertEqual(fake.said, [connecting, starting])
        XCTAssertEqual(d.status.words, starting)
        fake.statsValue.framesReceived = 1
        d.tick()
        XCTAssertEqual(fake.said, [connecting, starting, nil])
        for n in 2...5 {
            fake.statsValue.framesReceived = n
            d.tick()
        }
        XCTAssertEqual(fake.said.count, 3)
    }

    /// A stream whose host tells the player `notice`; `second` lets one pass, with pictures or without.
    @MainActor
    private final class Told {
        let driver: VrStreamDriver, fake = FakeVrControl()
        var notice: String?
        let pass: () -> Void

        init(_ driver: VrStreamDriver, host: UUID, pass: @escaping () -> Void) {
            (self.driver, self.pass) = (driver, pass)
            driver.start(hostID: host, hostName: "Desk", tier: .off, coreLines: { _ in [] },
                         hostNotice: { [unowned self] in notice }) { [fake] in
                fake.onState = $0
                return fake
            }
            fake.onState?(.streaming)
        }

        func second(pictures: Bool = true, _ count: Int = 1) {
            for _ in 0..<count {
                pass()
                if pictures { fake.statsValue.framesReceived += 90 }
                driver.tick()
            }
        }

        var says: VrWords? { fake.said.last ?? nil }
    }

    private func told() -> Told { Told(driver(), host: host) { self.clock += 1 } }
    private let crash = "SteamVR Home keeps crashing on the host."
    private var card: VrWords { VrWords(body: crash, overGame: true) }

    /// Pictures that stop are waited for, with the notice below if there is one.
    func testAStallSaysThatThePictureIsMissing() {
        let t = told()
        t.notice = crash
        t.second(pictures: false)
        XCTAssertEqual(t.says, VrWords(headline: starting.headline, body: crash), "below the headline")
        t.second()
        t.second(pictures: false)
        XCTAssertEqual(t.says, VrWords(headline: waiting.headline, body: crash))
        t.notice = nil
        t.second()
        XCTAssertNil(t.says)
        t.second(pictures: false)
        XCTAssertEqual(t.says, waiting)
    }

    /// A notice that comes while pictures arrive covers them for 15 s, drawn once, and does not come
    /// back by itself. Nothing else ever covers a picture.
    func testANoticeCoversTheGameFor15Seconds() {
        XCTAssertEqual(VrStreamDriver.noticeS, 15)
        let t = told()
        t.second(5)
        XCTAssertNil(t.says)
        let before = t.fake.said.count
        t.notice = crash
        t.second()
        XCTAssertEqual(t.says, card)
        t.second(14)
        XCTAssertEqual(t.says, card, "14 s later")
        XCTAssertEqual(t.driver.status.notice, crash)
        t.second()
        XCTAssertNil(t.says)
        XCTAssertEqual(t.fake.said.count, before + 2, "drawn once, gone once")
        t.second(100)
        XCTAssertEqual(t.fake.said.count, before + 2)
        XCTAssertEqual(t.driver.status.notice, crash, "the window keeps it")
        t.second(pictures: false)
        XCTAssertEqual(t.says, VrWords(headline: waiting.headline, body: crash))
        t.second()
        XCTAssertNil(t.says, "it had its time")
        XCTAssertFalse(t.fake.said.contains { $0?.overGame == true && $0 != card })
    }

    /// A notice known before the first picture has its 15 s over the game all the same.
    func testANoticeFromBeforeTheFirstPictureCoversTheGameOnce() {
        let t = told()
        t.notice = crash
        t.second(pictures: false, 30)
        XCTAssertEqual(t.says?.overGame, false)
        t.second()
        XCTAssertEqual(t.says, card)
        t.second(14)
        XCTAssertEqual(t.says, card)
        t.second()
        XCTAssertNil(t.says)
    }

    /// The seconds count while the notice covers the game and the headset is worn: not on a desk, and not
    /// while the picture stands still and the notice is below the headline.
    func testOnlySecondsOverTheGameOfAWornHeadsetCount() {
        let t = told()
        t.second()
        t.fake.worn = false
        t.notice = crash
        t.second(60)
        XCTAssertEqual(t.says, card)
        t.fake.worn = true
        t.second(10)
        t.second(pictures: false, 40)
        XCTAssertEqual(t.says?.headline, waiting.headline)
        t.second()
        XCTAssertEqual(t.says, card, "5 s less one tick are left")
        t.second(3)
        XCTAssertEqual(t.says, card)
        t.second()
        XCTAssertNil(t.says)
    }

    /// A notice taken back goes with the next tick. The same words sent again, and other words, have
    /// their own 15 s.
    func testATakenBackNoticeGoesAndANewOneHasItsOwnTime() {
        let t = told()
        t.second()
        t.notice = crash
        t.second(5)
        t.notice = nil
        t.second()
        XCTAssertNil(t.says)
        XCTAssertNil(t.driver.status.notice)
        t.notice = crash
        t.second(14)
        XCTAssertEqual(t.says, card, "sent again")
        t.notice = "Another one."
        t.second(15)
        XCTAssertEqual(t.says, VrWords(body: "Another one.", overGame: true))
        t.second()
        XCTAssertNil(t.says)
    }

    /// While the room screen shows, every word is over it: it would hide the others. The screen's own
    /// pictures are the ones waited for, also before the eyes' first.
    func testOverTheRoomScreenEveryWordIsReadable() {
        func over(_ words: VrWords) -> VrWords { VrWords(headline: words.headline, body: words.body, overGame: true) }
        let t = told()
        t.second(pictures: false)
        XCTAssertEqual(t.says, starting)
        t.fake.statsValue.present.roomScreenWaitS = 0.1
        t.second(pictures: false)
        XCTAssertNil(t.says, "the flat game shows")
        t.fake.statsValue.present.roomScreenWaitS = 2.1
        t.second()
        XCTAssertEqual(t.says, over(waiting), "its picture stopped, not the eyes'")
        t.fake.onState?(.reconnecting)
        XCTAssertEqual(t.says, over(reconnecting))
        t.fake.statsValue.present.roomScreenWaitS = nil // the session hides the screen as it ends
        t.fake.onState?(.ending(.hostEnded))
        XCTAssertEqual(t.says, VrWords(body: L10n.appleEndedByHost(host: "Desk")))
    }

    /// Over a real session: what the host's layout does to the room screen reaches the headset's words.
    func testTheWordsFollowTheRoomScreenOfARealSession() throws {
        let events = VrEvents(), link = FakeVrLink(), d = driver()
        let presenter = FakeVrPresenter(events: events, fails: false)
        link.events = events
        d.start(hostID: host, hostName: "Desk", tier: .off, coreLines: { _ in [] }) {
            VrStreamSession(
                refreshHz: 90, headset: FakeVrHeadset(events: events), controllers: FakeVrControllers(events: events),
                makePresenter: { _ in presenter }, dial: { _ in link }, redial: FakeVrRedial(waits: []), onState: $0)
        }
        func says(_ words: VrWords?, _ why: String) {
            d.tick()
            XCTAssertEqual(presenter.said.last, .some(words), why)
        }
        try spin(60) { d.status.state == .streaming }
        says(starting, "the eyes' first picture is awaited")
        link.tell(named: true)
        try spin(60) { !link.roomScreens.isEmpty }
        link.roomScreens[0].picture(FakeVrLink.image())
        says(nil, "the flat game shows")
        presenter.roomSince? -= VrRoomScreen.staleS
        says(VrWords(headline: waiting.headline, overGame: true), "its picture stopped")
        link.roomScreens[0].picture(FakeVrLink.image())
        says(nil, "it goes on")
        link.tell(named: false)
        try spin(60) { events.all.last == "room.stop" }
        says(starting, "the flat game is gone")
        d.stop()
        try spin(60) { d.live == nil }
    }

    /// Below the headline over a room screen whose picture stopped, the notice does not lose its time.
    func testANoticeKeepsItsTimeBelowAHeadlineOverTheRoomScreen() {
        let t = told()
        t.fake.statsValue.present.roomScreenWaitS = 0.1
        t.notice = crash
        t.second(5)
        XCTAssertEqual(t.says, card)
        t.fake.statsValue.present.roomScreenWaitS = 9
        t.second(40)
        XCTAssertEqual(t.says, VrWords(headline: waiting.headline, body: crash, overGame: true))
        t.fake.statsValue.present.roomScreenWaitS = 0.1
        t.second(5)
        XCTAssertEqual(t.says, card)
        t.second(10)
        XCTAssertNil(t.says)
    }

    /// The end's reason takes the place of a notice that covers the game, and is under no rule of 15 s.
    func testAnEndReplacesTheNotice() {
        let t = told()
        t.notice = crash
        t.second(2)
        XCTAssertEqual(t.says, card)
        t.fake.onState?(.ending(.hostEnded))
        XCTAssertEqual(t.says, VrWords(body: L10n.appleEndedByHost(host: "Desk")))
        t.second(30)
        XCTAssertEqual(t.says, VrWords(body: L10n.appleEndedByHost(host: "Desk")))
    }

    /// A lost link says so, and the next link's pictures count anew: the ones before it are not the
    /// first picture.
    func testALostLinkSaysSoAndTheNextOneWaitsForItsOwnPicture() {
        let d = driver(), fake = start(d)
        fake.onState?(.streaming)
        fake.statsValue.framesReceived = 90
        d.tick()
        fake.statsValue.framesReceived = 130
        fake.onState?(.reconnecting)
        d.tick()
        XCTAssertEqual(fake.said, [connecting, starting, nil, reconnecting])
        fake.onState?(.streaming)
        d.tick()
        XCTAssertEqual(fake.said.last, waiting, "SteamVR runs already")
        fake.statsValue.framesReceived = 131
        d.tick()
        XCTAssertEqual(fake.said, [connecting, starting, nil, reconnecting, waiting, nil])
        // A link lost before any picture: SteamVR may still be starting.
        let early = driver(), none = start(early)
        for state in [VrStreamState.streaming, .reconnecting, .streaming] { none.onState?(state) }
        XCTAssertEqual(none.said, [connecting, starting, reconnecting, starting])
    }

    /// While the headset is waited for there is nothing to draw on; the session made after it is
    /// told its words like the first.
    func testASecondSessionIsToldItsWords() {
        let d = driver(), fake = start(d)
        d.headsetChanged(Self.off)
        fake.onState?(.ended(.headsetLeft))
        XCTAssertNil(d.status.words)
        settle(d, Self.up)
        XCTAssertEqual(fake.starts, 2)
        XCTAssertEqual(fake.said, [connecting, connecting])
    }

    /// The window's headline is the headset's, so it does not claim a stream before a picture came.
    func testTheWindowClaimsAStreamOnlyWithAPicture() {
        let d = driver(), fake = start(d)
        func headline() -> String { VrStreamView(driver: d, status: d.status).headline }
        fake.onState?(.streaming)
        d.tick()
        XCTAssertEqual(headline(), starting.headline)
        fake.statsValue.framesReceived = 1
        d.tick()
        XCTAssertEqual(headline(), L10n.appleVrStreaming(host: "Desk"))
        fake.onState?(.reconnecting)
        XCTAssertEqual(headline(), reconnecting.headline)
    }

    // MARK: Waiting for the headset

    /// With the headset up the session starts inside the click, and nothing shows a wait.
    func testAHeadsetThatIsUpShowsNoWait() {
        let d = driver()
        var waits = 0
        let watch = d.status.$state.dropFirst().sink { if case .waiting = $0 { waits += 1 } }
        defer { watch.cancel() }
        XCTAssertEqual(start(d).starts, 1)
        XCTAssertEqual(d.status.state, .openingHeadset)
        XCTAssertEqual(waits, 0)
    }

    /// Without it the stream waits, names the missing part, opens nothing and dials no one; then
    /// it goes on by itself.
    func testAStartWithoutTheHeadsetWaitsThenGoesOn() {
        let d = driver(facts: Self.off, seen: true)
        let fake = start(d)
        XCTAssertEqual(d.live?.hostID, host)
        XCTAssertEqual(d.status.state, .waiting(.headset))
        settle(d, VrHeadsetFacts(usb: true))
        XCTAssertEqual(d.status.state, .waiting(.display))
        clock += 3600
        d.tick()
        XCTAssertEqual(d.status.state, .waiting(.display), "a wait has no time limit")
        d.headsetChanged(Self.up)
        d.tick()
        XCTAssertEqual(d.status.state, .waiting(nil), "up, but not settled")
        XCTAssertNil(fake.onState, "no session yet")
        clock += VrHeadsetWait.settleS
        d.tick()
        XCTAssertEqual(fake.starts, 1)
        XCTAssertEqual(d.status.state, .openingHeadset)
        d.tick()
        XCTAssertEqual(fake.starts, 1)
    }

    /// The driver's timer, once a second for `seconds`.
    private func run(_ driver: VrStreamDriver, seconds: Int = 20) {
        for _ in 0..<seconds {
            clock += 1
            driver.tick()
        }
    }

    /// macOS takes the display back after the first ask and leaves it after the second; then the
    /// stream opens by itself.
    func testADisplayOffTheDesktopIsAskedOntoIt() {
        var asks = 0
        let d = driver(facts: Self.kept) {
            asks += 1
            return .taken
        }
        var texts: [VrStreamState] = []
        let watch = d.status.$state.sink { texts.append($0) }
        defer { watch.cancel() }
        run(d)
        XCTAssertEqual(asks, 0, "no stream was started")
        let fake = start(d)
        run(d, seconds: 1)
        XCTAssertEqual(asks, 1)
        d.headsetChanged(Self.up)
        clock += 0.5
        settle(d, Self.kept)
        XCTAssertEqual(asks, 2)
        XCTAssertEqual(fake.starts, 0)
        settle(d, Self.up)
        XCTAssertEqual(fake.starts, 1)
        XCTAssertFalse(texts.contains(.waiting(.desktop)))
        d.headsetChanged(Self.kept)
        run(d)
        XCTAssertEqual(asks, 2, "a session runs")
    }

    /// An ask holds the main thread and moves windows: the click only shows the wait, and a
    /// Cancel before the timer runs leaves the displays alone.
    func testTheClickItselfAsksNothing() {
        var asks = 0
        let count: @MainActor () -> VrDisplay.Asked = {
            asks += 1
            return .taken
        }
        let d = driver(facts: Self.kept, askForDesktop: count)
        start(d)
        XCTAssertEqual(d.status.state, .waiting(nil))
        XCTAssertNotNil(d.live)
        XCTAssertEqual(asks, 0)
        d.tick()
        XCTAssertEqual(asks, 1)
        let cancelled = driver(facts: Self.kept, askForDesktop: count)
        start(cancelled)
        cancelled.stop()
        run(cancelled)
        XCTAssertEqual(asks, 1)
    }

    /// The 2 s between two asks run from the first one's return.
    func testASlowAskIsNotFollowedByAnotherAtOnce() {
        var returns: [TimeInterval] = []
        var gaps: [TimeInterval] = []
        let d = driver(facts: Self.kept) {
            if let last = returns.last { gaps.append(self.clock - last) }
            self.clock += VrHeadsetWait.settleS
            returns.append(self.clock)
            return .taken
        }
        start(d)
        run(d)
        XCTAssertEqual(gaps, Array(repeating: VrHeadsetWait.settleS, count: VrHeadsetWait.asks - 1))
    }

    /// Refused or without effect, every ask is made; without the call one is enough. Each ends in
    /// the text about the desktop, and the wait goes on.
    func testAskingInVainEndsInTheText() {
        for (answer, count) in [(VrDisplay.Asked.taken, VrHeadsetWait.asks), (.refused, VrHeadsetWait.asks), (.unavailable, 1)] {
            var asks = 0
            let d = driver(facts: Self.kept) {
                asks += 1
                return answer
            }
            let fake = start(d)
            XCTAssertEqual(d.status.state, .waiting(nil), "\(answer)")
            run(d)
            XCTAssertEqual(asks, count, "\(answer)")
            XCTAssertEqual(d.status.state, .waiting(.desktop), "\(answer)")
            XCTAssertNotNil(d.live, "\(answer)")
            settle(d, Self.up)
            XCTAssertEqual(fake.starts, 1, "\(answer)")
        }
    }

    /// Nothing is asked after a stop, nor for a display that is on the desktop.
    func testNothingIsAskedAfterAStopOrOnTheDesktop() {
        var asks = 0
        let count: @MainActor () -> VrDisplay.Asked = {
            asks += 1
            return .taken
        }
        let stopped = driver(facts: Self.off, seen: true, askForDesktop: count)
        start(stopped)
        stopped.headsetChanged(Self.kept)
        stopped.stop()
        run(stopped)
        let up = driver(askForDesktop: count)
        start(up)
        run(up)
        XCTAssertEqual(asks, 0)
    }

    /// A display that the app's ask put on the desktop leaves it once, when the stream is over: not
    /// at a lost link, nor while the session still ends. The next start asks again.
    func testADisplayTheAppBroughtLeavesTheDesktopAtTheEnd() {
        for end in [VrStreamEnd.stopped, .headsetUnavailable, .connectionLost, .hostError] {
            var asks = 0, back = 0
            let d = driver(facts: Self.kept, askForDesktop: {
                asks += 1
                return .taken
            }, takeOffDesktop: { back += 1 })
            for round in 1...2 {
                let fake = start(d)
                run(d, seconds: 1)
                settle(d, Self.up)
                XCTAssertEqual(fake.starts, 1, "\(end)")
                for state in [VrStreamState.connecting, .streaming, .reconnecting, .streaming] {
                    fake.onState?(state)
                    d.tick()
                }
                if end == .stopped { d.stop() } else { fake.onState?(.ending(end)) }
                d.tick()
                XCTAssertEqual(back, round - 1, "\(end)")
                fake.onState?(.ended(end))
                XCTAssertEqual(back, round, "\(end)")
                d.dismissEnd()
                settle(d, Self.kept)
                XCTAssertEqual(back, round, "\(end)")
                XCTAssertEqual(asks, round, "\(end)")
            }
        }
    }

    /// A Cancel takes it back too. A wait that goes on doesn't, nor one that begins anew because the
    /// headset left before the dial.
    func testACancelTakesTheDisplayOffTheDesktop() {
        var back = 0
        let d = driver(facts: Self.kept, askForDesktop: { .taken }, takeOffDesktop: { back += 1 })
        let fake = start(d)
        run(d, seconds: 1)
        settle(d, Self.up)
        fake.onState?(.ended(.displayGone))
        XCTAssertEqual(d.status.state, .waiting(nil))
        run(d, seconds: 1)
        XCTAssertEqual(back, 0)
        d.stop()
        XCTAssertNil(d.live)
        XCTAssertEqual(back, 1)
        d.stop()
        XCTAssertEqual(back, 1)
    }

    /// A display that macOS or the player put on the desktop stays there: without an ask that macOS
    /// took, and once the window has told the player to do it.
    func testADisplayTheAppDidNotBringStays() {
        let answers: [VrDisplay.Asked?] = [nil, .refused, .unavailable, .taken]
        for answer in answers {
            for cancels in [true, false] {
                let d = driver(
                    facts: answer == nil ? Self.up : Self.kept, askForDesktop: { answer ?? .refused },
                    takeOffDesktop: { XCTFail("\(String(describing: answer)) \(cancels)") })
                let fake = start(d)
                if answer != nil {
                    run(d)
                    XCTAssertEqual(d.status.state, .waiting(.desktop))
                    if !cancels { settle(d, Self.up) }
                }
                d.stop()
                fake.onState?(.ended(.stopped))
                XCTAssertNil(d.live)
            }
        }
    }

    /// Cancel, the window's close button and sleep end a wait without a word; the headset coming
    /// up later starts nothing.
    func testEveryWayOutEndsAWait() {
        let center = NotificationCenter()
        let ways: [(String, @MainActor (VrStreamDriver) -> Void)] = [
            ("cancel", { $0.stop() }),
            ("close", { $0.windowClosed() }),
            ("sleep", { _ in center.post(name: NSWorkspace.willSleepNotification, object: nil) }),
            ("connect", { $0.yieldHost(self.host) }),
        ]
        for (name, leave) in ways {
            let d = driver(facts: Self.off, seen: true, center: center)
            let fake = start(d)
            leave(d)
            XCTAssertNil(d.live, name)
            XCTAssertNil(d.status.endMessage, name)
            settle(d, Self.up)
            XCTAssertNil(fake.onState, name)
            XCTAssertTrue(d.canStart, name)
        }
    }

    /// There is no session to end, so a quit need not wait for one.
    func testAQuitDuringAWaitQuitsAtOnce() {
        let d = driver(facts: Self.off, seen: true)
        start(d)
        XCTAssertFalse(d.terminate { _ in XCTFail("no reply is due") })
    }

    /// A window's connect takes over the host of a wait, never that of a stream or another host's.
    func testOnlyAWaitYieldsItsHost() {
        let waiting = driver(facts: Self.off, seen: true)
        start(waiting)
        waiting.yieldHost(UUID())
        XCTAssertNotNil(waiting.live)
        let streaming = driver()
        let fake = start(streaming)
        streaming.yieldHost(host)
        XCTAssertEqual(fake.stops, 0)
        XCTAssertNotNil(streaming.live)
    }

    /// A headset lost before the dial brings the wait back, and a new session once it is up again.
    func testAHeadsetLostBeforeTheDialIsWaitedForAgain() {
        let d = driver()
        let fake = start(d)
        d.headsetChanged(Self.off)
        let first = fake.onState
        first?(.ended(.headsetLeft))
        XCTAssertEqual(d.status.state, .waiting(nil))
        XCTAssertNotNil(d.live)
        settle(d, Self.off)
        XCTAssertEqual(d.status.state, .waiting(.headset))
        settle(d, Self.up)
        XCTAssertEqual(fake.starts, 2)
        XCTAssertEqual(d.status.state, .openingHeadset)
        first?(.ended(.headsetLeft))
        XCTAssertEqual(d.status.state, .openingHeadset, "the first session is past")
    }

    /// From the dial on a lost headset ends the stream.
    func testAHeadsetLostAfterTheDialEndsTheStream() {
        for state in [VrStreamState.connecting, .streaming, .reconnecting] {
            let d = driver()
            let fake = start(d)
            fake.onState?(state)
            d.headsetChanged(Self.off)
            fake.onState?(.ended(.headsetLeft))
            XCTAssertNil(d.live, "\(state)")
            XCTAssertEqual(d.status.endMessage, String(localized: L10n.appleVrHeadsetLeft), "\(state)")
        }
    }

    /// Disconnect wins over a headset that left in the same moment.
    func testAStopBeforeTheDialIsNotWaitedOut() {
        let d = driver()
        let fake = start(d)
        d.stop()
        d.headsetChanged(Self.off)
        fake.onState?(.ended(.headsetLeft))
        XCTAssertNil(d.live)
    }

    // MARK: Mouse and keyboard

    /// Two links to a demo host, as a VR stream dials them one after the other.
    private func links() throws -> [PunktfunkConnection] {
        let host = try XCTUnwrap(DemoHost(titles: [:]))
        var settings = EffectiveSettings()
        settings.mouseMode = MouseInputMode.desktop.rawValue
        let links = try (0..<2).map { _ in
            try PunktfunkConnection(
                host: "127.0.0.1", port: host.port, width: 640, height: 480, refreshHz: 30,
                pinSHA256: host.fingerprint, videoCodecs: PunktfunkConnection.codecH264, settings: settings)
        }
        addTeardownBlock {
            links.forEach { $0.close() }
            host.stop()
        }
        return links
    }

    /// A stream whose newest connection is `link`, with the headset on the desk. No window is key
    /// here, so capture is asked for and never taken.
    @MainActor
    private final class Playing {
        let driver: VrStreamDriver, fake = FakeVrControl()
        var link: PunktfunkConnection

        init(_ driver: VrStreamDriver, host: UUID, link: PunktfunkConnection) {
            (self.driver, self.link) = (driver, link)
            fake.worn = false
            driver.start(hostID: host, hostName: "Desk", tier: .off, coreLines: { _ in [] },
                         connection: { [unowned self] in self.link }) { [fake] in
                fake.onState = $0
                return fake
            }
        }

        /// The headset goes on or off, and stays so for as long as a capture needs.
        func wear(_ on: Bool) {
            fake.worn = on
            for _ in 0..<VrStreamDriver.wornTicksToCapture { driver.tick() }
        }

        /// The connection that gets the mouse and keyboard, once the window is in front.
        var captures: PunktfunkConnection? {
            driver.input.captureEnabled && driver.input.wantsCapture ? driver.input.connection : nil
        }
    }

    func testOnlyAWornHeadsetOnARunningStreamCaptures() throws {
        let link = try links()[0]
        for state in [VrStreamState.openingHeadset, .connecting, .streaming, .reconnecting, .ending(.hostEnded)] {
            for worn in [false, true] {
                let p = Playing(driver(), host: host, link: link)
                p.fake.onState?(state)
                p.wear(worn)
                XCTAssertEqual(p.captures === link, state == .streaming && worn, "\(state) \(worn)")
                p.wear(false)
                XCTAssertNil(p.captures, "\(state)")
                p.driver.stop()
            }
        }
    }

    /// A hand on the sensor is worn for one tick: it takes nothing and shows no window. A headset
    /// that goes on brings the window to the front once, whatever happens while it stays on.
    func testATouchOfTheSensorTakesNothing() throws {
        let link = try links()[0]
        let p = Playing(driver(), host: host, link: link)
        var fronts = 0
        p.driver.comeToFront = { fronts += 1 }
        p.fake.onState?(.streaming)
        for _ in 0..<3 {
            for worn in [false, true, false] {
                p.fake.worn = worn
                p.driver.tick()
                p.fake.onState?(.streaming) // no tick: it must not count as one
                XCTAssertNil(p.captures)
            }
        }
        XCTAssertEqual(fronts, 0)
        for turn in 1...2 {
            p.fake.worn = true
            p.driver.tick()
            XCTAssertNil(p.captures)
            p.driver.tick()
            XCTAssertTrue(p.captures === link)
            XCTAssertEqual(fronts, turn)
            NotificationCenter.default.post(name: .punktfunkReleaseCapture, object: link)
            for state in [VrStreamState.reconnecting, .streaming] {
                p.fake.onState?(state)
                p.driver.tick()
            }
            XCTAssertEqual(fronts, turn, "once each time it goes on")
            p.fake.worn = false
            p.driver.tick()
            XCTAssertFalse(p.driver.input.captureEnabled, "off at once")
        }
        p.driver.stop()
    }

    /// The saved mouse model is the desktop one, which needs a picture to point at.
    func testTheMouseIsRelativeWhateverTheSetting() throws {
        let p = Playing(driver(), host: host, link: try links()[0])
        p.fake.onState?(.streaming)
        XCTAssertNotNil(p.driver.input.connection)
        XCTAssertFalse(p.driver.input.desktopMouse)
        p.driver.stop()
    }

    func testANewConnectionAfterALostLinkCaptures() throws {
        let links = try links()
        let p = Playing(driver(), host: host, link: links[0])
        p.fake.onState?(.streaming)
        p.wear(true)
        XCTAssertTrue(p.captures === links[0])
        p.fake.onState?(.reconnecting)
        XCTAssertNil(p.driver.input.connection)
        p.link = links[1]
        p.driver.tick()
        XCTAssertNil(p.driver.input.connection, "not streaming yet")
        p.fake.onState?(.streaming)
        XCTAssertTrue(p.captures === links[1])
        p.driver.stop()
    }

    /// The player's own release outlives a lost link, and ends with the headset off and on.
    func testAReleasedCaptureStaysReleasedUntilTheHeadsetWasOff() throws {
        let links = try links()
        let p = Playing(driver(), host: host, link: links[0])
        p.fake.onState?(.streaming)
        p.wear(true)
        NotificationCenter.default.post(name: .punktfunkReleaseCapture, object: links[0])
        for _ in 0..<3 { p.driver.tick() }
        XCTAssertNil(p.captures)
        p.fake.onState?(.reconnecting)
        p.link = links[1]
        p.fake.onState?(.streaming)
        p.driver.tick()
        XCTAssertNil(p.captures)
        p.wear(false)
        XCTAssertNil(p.captures)
        p.wear(true)
        XCTAssertTrue(p.captures === links[1])
        p.driver.stop()
    }

    /// The Mac has its mouse and keyboard back before the session is told to stop, and no later
    /// tick gives them to a session that still ends.
    func testEveryEndStopsTheCapture() throws {
        let link = try links()[0]
        let center = NotificationCenter()
        let ends: [(String, @MainActor (Playing) -> Void)] = [
            ("disconnect", { $0.driver.stop() }),
            ("end stream", { $0.driver.input.onShortcut?(.slot(.endStream), .once) }),
            ("close", { $0.driver.windowClosed() }),
            ("quit", { _ = $0.driver.terminate { _ in } }),
            ("sleep", { _ in center.post(name: NSWorkspace.willSleepNotification, object: nil) }),
            ("shown", { $0.fake.onState?(.ending(.hostEnded)) }),
            ("host", { $0.fake.onState?(.ended(.hostEnded)) }),
            ("headset", { $0.fake.onState?(.ended(.headsetLeft)) }),
        ]
        for (name, end) in ends {
            let p = Playing(driver(center: center), host: host, link: link)
            p.fake.onState?(.streaming)
            p.wear(true)
            var connected = false
            p.fake.onStop = { connected = p.driver.input.connection != nil }
            end(p)
            XCTAssertFalse(connected, name)
            for _ in 0..<2 { p.driver.tick() }
            XCTAssertNil(p.driver.input.connection, name)
            XCTAssertFalse(p.driver.input.captureEnabled, name)
        }
    }

    func testOfTheShortcutsOnlyEndStreamStops() throws {
        let p = Playing(driver(), host: host, link: try links()[0])
        p.fake.onState?(.streaming)
        for action in [Shortcuts.Action.ring, .slot(.stats), .slot(.releaseInput), .slot(.disconnectLinger)] {
            p.driver.input.onShortcut?(action, .once)
        }
        XCTAssertEqual(p.fake.stops, 0)
        p.driver.input.onShortcut?(.slot(.endStream), .once)
        XCTAssertEqual(p.fake.stops, 1)
    }

    /// The capture view fills the stream's window, and moving into it loses no capture.
    func testTheCaptureViewFillsTheWindow() throws {
        let p = Playing(driver(), host: host, link: try links()[0])
        p.fake.onState?(.streaming)
        p.wear(true)
        let window = VrStreamWindow(driver: p.driver)
        let input = p.driver.input
        try spin { input.bounds.width >= 380 && input.window?.contentView?.bounds.size == input.bounds.size }
        XCTAssertNotNil(p.captures)
        window.close()
        XCTAssertNil(p.driver.input.connection)
    }

    /// The mirror comes with the first picture in the headset, stays through a lost link and an end the
    /// headset shows, and goes with the session. The window grows for it in the middle of the screen, takes
    /// the player's size and place, and is as large as its words again. The capture view lies over it.
    func testTheMirrorIsInTheWindowWhileTheHeadsetShowsAnything() throws {
        for shows in [true, false] {
            let d = driver(), fake = start(d)
            fake.onState?(.openingHeadset)
            let stream = VrStreamWindow(driver: d)
            try spin { d.input.bounds.width >= 380 && d.input.window?.contentView?.bounds.size == d.input.bounds.size }
            let window = try XCTUnwrap(d.input.window), content = try XCTUnwrap(window.contentView)
            let words = content.bounds.height
            XCTAssertNil(d.status.mirror)
            let mirror = NSView()
            fake.mirror = shows ? mirror : nil
            fake.onState?(.connecting)
            guard shows else {
                RunLoop.main.run(until: Date() + 0.2)
                XCTAssertEqual(content.bounds.height, words, "a mirror that can't be made changes nothing")
                stream.close()
                continue
            }
            let high = try XCTUnwrap(window.screen ?? .main).visibleFrame.height * 0.75
            try spin { mirror.window === window && abs(content.bounds.height - high) < 1 && abs(content.bounds.width - high) < 1 }
            XCTAssertGreaterThan(mirror.bounds.height, content.bounds.height / 2)
            XCTAssertEqual(mirror.bounds.width, content.bounds.width)
            XCTAssertEqual(d.input.bounds.size, content.bounds.size)
            XCTAssertEqual(window.collectionBehavior, .fullScreenPrimary)
            let placed = window.frame
            window.center()
            XCTAssertEqual(window.frame, placed, "in the middle")
            window.setContentSize(NSSize(width: 700, height: 600))
            window.setFrameTopLeftPoint(NSPoint(x: 90, y: 700))
            // Ends without a message, so no alert comes up.
            for state in [VrStreamState.streaming, .reconnecting, .streaming, .ending(.stopped)] {
                fake.mirror = NSView()
                fake.onState?(state)
                d.tick()
                XCTAssertTrue(d.status.mirror === mirror, "\(state)")
            }
            RunLoop.main.run(until: Date() + 0.2)
            XCTAssertEqual(content.bounds.size, NSSize(width: 700, height: 600))
            fake.onState?(.ended(.stopped))
            XCTAssertNil(d.status.mirror)
            try spin { mirror.window == nil && content.bounds.height < 2 * words && content.bounds.width < 500 }
            XCTAssertEqual(NSPoint(x: window.frame.minX, y: window.frame.maxY), NSPoint(x: 90, y: 700), "it stays there")
            XCTAssertEqual(window.collectionBehavior, .fullScreenNone)
            stream.close()
        }
    }

    /// The host answers with a rate that takes another panel rate, and so a new presenter: its mirror takes
    /// the place of the first one's, which goes. The window keeps its size, and stays in full screen.
    func testANewPresentersMirrorTakesTheOldOnesPlace() throws {
        for fullScreen in [false, true] {
            let events = VrEvents(), link = FakeVrLink(refreshMilliHz: 89_910), answer = DispatchSemaphore(value: 0)
            let d = driver()
            var presenters: [FakeVrPresenter] = []
            d.start(hostID: host, hostName: "Desk", tier: .off, coreLines: { _ in [] }) {
                VrStreamSession(
                    refreshHz: 120, lowerHz: [90], headset: FakeVrHeadset(events: events),
                    makePresenter: { _ in
                        presenters.append(FakeVrPresenter(events: events, fails: false))
                        return presenters.last
                    },
                    dial: { _ in
                        _ = answer.wait(timeout: .now() + 60)
                        return link
                    }, redial: FakeVrRedial(waits: []), onState: $0)
            }
            let stream = VrStreamWindow(driver: d)
            try spin(60) { d.status.state == .connecting && d.input.window != nil }
            let window = try XCTUnwrap(d.input.window), content = try XCTUnwrap(window.contentView)
            let high = try XCTUnwrap(window.screen ?? .main).visibleFrame.height * 0.75
            try spin { presenters[0].mirror.window === window && abs(content.bounds.height - high) < 1 }
            XCTAssertTrue(d.status.mirror === presenters[0].mirror)
            if fullScreen { NotificationCenter.default.post(name: NSWindow.willEnterFullScreenNotification, object: window) }
            window.setContentSize(NSSize(width: 700, height: 600))
            let frame = window.frame

            answer.signal()
            try spin(60) { d.status.state == .streaming }
            XCTAssertEqual(presenters.map(\.refreshHz), [120, 90])
            XCTAssertTrue(d.status.mirror === presenters[1].mirror)
            try spin { presenters[1].mirror.window === window && presenters[0].mirror.window == nil }
            RunLoop.main.run(until: Date() + 0.2)
            XCTAssertEqual(window.frame, frame)
            XCTAssertEqual(presenters[1].mirror.bounds.width, content.bounds.width)
            XCTAssertEqual(d.status.fullScreen, fullScreen)
            XCTAssertEqual(window.collectionBehavior, .fullScreenPrimary)
            weak var old = presenters[0].mirror
            presenters.removeFirst()
            try spin { old == nil }
            stream.close()
            try spin(60) { d.live == nil }
            XCTAssertNil(d.status.mirror)
        }
    }

    /// A presenter that gave its mirror is not asked again. A new presenter is, and one that can't make a
    /// mirror leaves the window without. An end asks for none. The next session's first presenter is new.
    func testEachPresenterIsAskedForItsMirrorOnce() {
        let d = driver(), fake = start(d), views = [NSView(), NSView(), NSView()]
        let steps: [(state: VrStreamState, presenters: Int, gives: NSView?, shows: NSView?, asks: Int)] = [
            (.openingHeadset, 0, nil, nil, 1),
            (.connecting, 1, nil, nil, 2),
            (.streaming, 2, nil, nil, 3), // changed before there was any mirror
            (.reconnecting, 2, views[0], views[0], 4),
            (.streaming, 2, views[1], views[0], 4),
            (.reconnecting, 2, views[1], views[0], 4),
            (.streaming, 3, views[1], views[1], 5),
            (.reconnecting, 3, views[2], views[1], 5),
            (.streaming, 4, nil, nil, 6),
            (.reconnecting, 4, views[2], views[2], 7),
            (.ending(.connectionLost), 4, views[0], views[2], 7),
            (.ended(.connectionLost), 4, views[0], nil, 7),
        ]
        for (i, step) in steps.enumerated() {
            (fake.statsValue.presenters, fake.mirror) = (step.presenters, step.gives)
            fake.onState?(step.state)
            XCTAssertTrue(d.status.mirror === step.shows, "step \(i)")
            XCTAssertEqual(fake.mirrorsAsked, step.asks, "step \(i)")
        }
        let next = start(d)
        (next.statsValue.presenters, next.mirror) = (4, views[1])
        next.onState?(.connecting)
        XCTAssertTrue(d.status.mirror === views[1])
    }

    /// The player has moved the window before the mirror comes: it grows there, and only as much of a
    /// move as shows all of it, with the Disconnect button at its foot.
    func testTheMirrorLeavesAMovedWindowWhereItIs() throws {
        let all = try XCTUnwrap(NSScreen.main).visibleFrame
        for (at, moves) in [(NSPoint(x: all.minX + 5, y: all.maxY - 7), false), (NSPoint(x: all.maxX - 400, y: all.minY + 150), true)] {
            let d = driver(), fake = start(d)
            fake.onState?(.openingHeadset)
            let stream = VrStreamWindow(driver: d)
            try spin { d.input.bounds.width >= 380 && d.input.window?.contentView?.bounds.size == d.input.bounds.size }
            let window = try XCTUnwrap(d.input.window)
            window.setFrameTopLeftPoint(at)
            window.delegate?.windowWillMove?(Notification(name: NSWindow.willMoveNotification))
            fake.mirror = NSView()
            fake.onState?(.connecting)
            try spin { window.frame.height > all.height * 0.7 }
            let now = window.frame
            XCTAssertTrue(all.contains(now), "\(now) in \(all)")
            if moves {
                XCTAssertEqual(NSPoint(x: now.maxX, y: now.minY), NSPoint(x: all.maxX, y: all.minY))
            } else {
                XCTAssertEqual(NSPoint(x: now.minX, y: now.maxY), at)
            }
            stream.close()
        }
    }

    /// AppKit's own words for full screen, without one: on the way in, inside and on the way out the
    /// window keeps the size AppKit gave it, whatever comes or goes. A stream that ends inside leaves its
    /// words in the whole screen. Outside again, the window takes the size of what is left.
    func testNothingResizesTheWindowInFullScreen() throws {
        let d = driver(), fake = start(d)
        fake.onState?(.openingHeadset)
        let stream = VrStreamWindow(driver: d), mirror = NSView()
        try spin { d.input.bounds.width >= 380 && d.input.window?.contentView?.bounds.size == d.input.bounds.size }
        let window = try XCTUnwrap(d.input.window), content = try XCTUnwrap(window.contentView)
        let words = content.bounds.height
        let post = { NotificationCenter.default.post(name: $0, object: window) }
        fake.mirror = mirror
        fake.onState?(.connecting)
        try spin { mirror.window === window && content.bounds.height > 2 * words }
        let before = window.frame

        post(NSWindow.willEnterFullScreenNotification)
        window.setContentSize(NSSize(width: 1500, height: 900))
        let whole = window.frame
        for state in [VrStreamState.streaming, .reconnecting, .streaming, .ending(.stopped), .ended(.stopped)] {
            fake.onState?(state)
            RunLoop.main.run(until: Date() + 0.2)
            XCTAssertEqual(window.frame, whole, "\(state)")
            XCTAssertEqual(content.bounds.size, NSSize(width: 1500, height: 900))
            XCTAssertEqual(mirror.window == nil, state == .ended(.stopped))
        }
        XCTAssertEqual(d.input.bounds.size, content.bounds.size, "the Disconnect button and the words are laid out in all of it")
        window.setFrame(before, display: false)
        XCTAssertEqual(window.frame, before, "still on the way out")
        post(NSWindow.didExitFullScreenNotification)
        try spin { content.bounds.height < 2 * words && content.bounds.width < 500 }

        // A window that did not get there, and one that closes inside: the next is as any other.
        post(NSWindow.willEnterFullScreenNotification)
        XCTAssertTrue(d.status.fullScreen)
        window.delegate?.windowDidFailToEnterFullScreen?(window)
        XCTAssertFalse(d.status.fullScreen)
        post(NSWindow.willEnterFullScreenNotification)
        stream.close()
        XCTAssertFalse(d.status.fullScreen)
    }

    // MARK: Gamepads

    /// The gamepads' capture and feedback run on `p`'s side.
    private func padsRun(_ p: Playing) -> Bool {
        let (capture, feedback) = (p.driver.pads.part(GamepadCapture.self), p.driver.pads.part(GamepadFeedback.self))
        XCTAssertEqual(capture == nil, feedback == nil)
        XCTAssertEqual(capture != nil, GamepadManager.shared.sides.streams.contains(p.driver.side))
        return capture != nil
    }

    /// For as long as a connection lives, with the headset on the desk or worn.
    func testThePadsFollowTheConnection() throws {
        let links = try links()
        let p = Playing(driver(), host: host, link: links[0])
        p.driver.tick()
        XCTAssertFalse(padsRun(p))
        p.fake.onState?(.streaming)
        XCTAssertTrue(padsRun(p), "on the desk")
        let first = p.driver.pads.part(GamepadCapture.self)
        for worn in [true, false] {
            p.wear(worn)
            XCTAssertTrue(p.driver.pads.part(GamepadCapture.self) === first, "\(worn)")
        }
        p.fake.onState?(.reconnecting)
        XCTAssertFalse(padsRun(p))
        p.link = links[1]
        p.fake.onState?(.streaming)
        XCTAssertTrue(padsRun(p))
        XCTAssertFalse(p.driver.pads.part(GamepadCapture.self) === first)
        p.driver.stop()
        XCTAssertFalse(padsRun(p))
        p.driver.windowClosed()
    }

    func testThePadsEndStreamShortcutStops() throws {
        let p = Playing(driver(), host: host, link: try links()[0])
        p.fake.onState?(.streaming)
        p.driver.pads.part(GamepadCapture.self)?.onDisconnectRequest?()
        XCTAssertEqual(p.fake.stops, 1)
        XCTAssertFalse(padsRun(p))
        p.driver.windowClosed()
    }

    /// In front the stream's window has the pads. Another window in front parks them, and a closed
    /// one leaves nothing behind.
    func testTheWindowInFrontHasThePads() throws {
        let manager = GamepadManager.shared
        let p = Playing(driver(), host: host, link: try links()[0])
        let window = VrStreamWindow(driver: p.driver)
        let other = UUID()
        manager.place(window: other, .one(other))
        defer { manager.forget(window: other) }
        manager.bringToFront(side: other)
        let key = Notification(name: NSWindow.didBecomeKeyNotification)
        window.windowDidBecomeKey(key)
        XCTAssertEqual(manager.sides.front, p.driver.side, "before the stream runs, too")
        p.fake.onState?(.streaming)
        XCTAssertFalse(manager.sides.parked(p.driver.side))
        manager.bringToFront(side: other)
        XCTAssertTrue(manager.sides.parked(p.driver.side))
        window.windowDidBecomeKey(key)
        XCTAssertFalse(manager.sides.parked(p.driver.side))
        window.close()
        XCTAssertNil(manager.sides.windows[p.driver.side])
        XCTAssertNil(manager.sides.front)
        XCTAssertFalse(padsRun(p))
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
            (.hostError, L10n.appleEndedHostError(host: "Desk")),
            (.unknown, L10n.appleEndedUnknown(host: "Desk")),
        ]
        for (end, said) in cases {
            let d = driver()
            let fake = start(d)
            // From the dial on: before it, a lost headset is waited for again.
            fake.onState?(.connecting)
            fake.onState?(.ended(end))
            XCTAssertEqual(d.status.endMessage, said, "\(end)")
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
        XCTAssertEqual(d.status.state, .openingHeadset)
        XCTAssertNil(d.status.endMessage)
        second.onState?(.streaming)
        XCTAssertEqual(d.status.state, .streaming)
    }

    /// An end the headset still shows: the window's alert and the headset say the same at once, and
    /// Start in VR stays off. Once it is over the alert stays, raised once.
    func testAnEndThatTheHeadsetShowsIsInTheWindowAtOnce() {
        let d = driver(), fake = start(d)
        fake.statsValue.framesReceived = 1
        fake.onState?(.streaming)
        d.tick()
        let said = L10n.dialHostReason(host: "Desk", reason: "SteamVR didn't start.")
        fake.onState?(.ending(.refused(.setupFailed, said: "SteamVR didn't start.")))
        XCTAssertEqual(d.status.endMessage, said)
        XCTAssertEqual(fake.said.last, VrWords(body: said))
        XCTAssertEqual(d.status.lines, [])
        XCTAssertFalse(d.canStart)
        let count = fake.said.count
        for _ in 0..<3 { d.tick() }
        XCTAssertEqual(fake.said.count, count)
        XCTAssertEqual(d.status.lines, [], "the ended link's statistics stay away")
        XCTAssertEqual(fake.stops, 0)
        var raised = 0
        let watch = d.status.$endMessage.removeDuplicates().dropFirst().sink { if $0 != nil { raised += 1 } }
        defer { watch.cancel() }
        fake.onState?(.ended(.refused(.setupFailed, said: "SteamVR didn't start.")))
        XCTAssertEqual(d.status.endMessage, said)
        XCTAssertEqual(raised, 0)
        XCTAssertTrue(d.canStart)
    }

    /// The alert answered in the window ends the show in the headset too, and is not raised again.
    func testAnAnsweredAlertIsNotRaisedAgain() {
        for answer in [{ $0.dismissEnd() }, { $0.windowClosed() }] as [@MainActor (VrStreamDriver) -> Void] {
            let d = driver(), fake = start(d)
            fake.onState?(.ending(.hostEnded))
            answer(d)
            XCTAssertGreaterThan(fake.stops, 0)
            XCTAssertNil(d.status.endMessage)
            XCTAssertFalse(d.canStart, "until the headset is given back")
            fake.onState?(.ended(.hostEnded))
            XCTAssertNil(d.status.endMessage)
            XCTAssertTrue(d.canStart)
        }
    }

    /// Sleep and a window that streams the host end the show; another host's window does not.
    func testSleepAndTheHostsWindowEndTheShow() {
        let center = NotificationCenter()
        let d = driver(center: center), fake = start(d)
        XCTAssertTrue(d.yieldHost(host), "a stream runs")
        fake.onState?(.ending(.hostEnded))
        XCTAssertFalse(d.yieldHost(UUID()))
        XCTAssertEqual(fake.stops, 0)
        XCTAssertFalse(d.yieldHost(host), "its link is closed")
        XCTAssertEqual(fake.stops, 1)
        center.post(name: NSWorkspace.willSleepNotification, object: nil)
        XCTAssertEqual(fake.stops, 2)
    }

    // MARK: The Mac's screen

    /// From the headset's opening to the end of the stream, whatever ends it. A wait for the
    /// headset holds nothing, before the first session or after one lost before its dial.
    func testAStreamHoldsTheScreenAwakeUntilItEnds() {
        for end in [VrStreamEnd.stopped, .headsetLeft, .displayGone, .displayUnavailable, .connectFailed,
                    .connectionLost, .hostEnded, .hostError] {
            let d = driver(facts: Self.off, seen: true), fake = FakeVrControl()
            var held = false
            d.holdAwake = { held = $0 }
            start(d, fake)
            settle(d, Self.off)
            XCTAssertFalse(held, "waits for the headset")
            settle(d, Self.up)
            XCTAssertTrue(held, "opens the headset")
            d.headsetChanged(Self.off)
            fake.onState?(.ended(.headsetLeft))
            XCTAssertFalse(held, "waits for it again")
            settle(d, Self.up)
            for state in [VrStreamState.connecting, .streaming, .reconnecting, .ending(end)] {
                fake.onState?(state)
                d.tick()
                XCTAssertTrue(held, "\(state)")
            }
            d.stop()
            XCTAssertTrue(held, "the headset is not given back yet")
            fake.onState?(.ended(end))
            XCTAssertFalse(held, "\(end)")
        }
        let d = driver()
        var held = false
        d.holdAwake = { held = $0 }
        d.start(hostID: host, hostName: "Desk", tier: .normal, coreLines: { _ in [] }) { _ in nil }
        XCTAssertFalse(held, "the session can't be built")
    }

    /// With "Keep screen awake" off, a headset on the desk lets the Mac sleep.
    func testWithKeepAwakeOffOnlyAWornHeadsetHoldsTheScreen() throws {
        let d = driver()
        try XCTUnwrap(UserDefaults(suiteName: "vr-driver-tests")).set(false, forKey: DefaultsKey.keepAwake)
        var held = false
        d.holdAwake = { held = $0 }
        let fake = start(d)
        for worn in [true, false, true] {
            fake.worn = worn
            d.tick()
            XCTAssertEqual(held, worn)
        }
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

    /// The window's delegate, driven without putting the window on screen.
    func testTheWindowsCloseReachesStop() {
        let d = driver()
        let fake = start(d)
        VrStreamWindow(driver: d).windowWillClose(Notification(name: NSWindow.willCloseNotification))
        XCTAssertEqual(fake.stops, 1)
    }

    func testSleepStops() {
        let center = NotificationCenter()
        let d = driver(center: center)
        let fake = start(d)
        center.post(name: NSWorkspace.willSleepNotification, object: nil)
        XCTAssertEqual(fake.stops, 1)
        XCTAssertEqual(fake.stopsBeforeWait, 1, "the Mac sleeps once the observer returns")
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
        try spin { d.status.state == .streaming }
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

    /// Over a real session whose end somebody reads in the headset: the reason reaches the headset
    /// before the presenter goes, and a quit then ends within its wait.
    func testAQuitWhileTheHeadsetShowsTheEndIsInTime() throws {
        let events = VrEvents(), headset = FakeVrHeadset(events: events), link = FakeVrLink()
        headset.sensor = true
        link.events = events
        var presenter: FakeVrPresenter?
        // The quit is answered by the end alone, however slow the machine is.
        let d = driver(quitWaitS: 600)
        d.start(hostID: host, hostName: "Desk", tier: .normal, coreLines: { _ in [] }) {
            VrStreamSession(
                refreshHz: 90, headset: headset, controllers: FakeVrControllers(events: events),
                makePresenter: { _ in
                    presenter = FakeVrPresenter(events: events, fails: false)
                    return presenter
                },
                dial: { _ in link }, redial: FakeVrRedial(waits: []), onState: $0)
        }
        try spin(60) { d.status.state == .streaming }
        link.onEnd?(.hostEnded)
        try spin(60) { d.status.endMessage != nil }
        XCTAssertEqual(presenter?.said.last, VrWords(body: L10n.appleEndedByHost(host: "Desk")))
        XCTAssertFalse(events.all.contains("presenter.stop"))
        var replies: [Bool] = []
        let beats = Beats()
        XCTAssertTrue(d.terminate { replies.append($0) })
        try spin(60) { !replies.isEmpty }
        XCTAssertLessThan(beats.count, 50, "half a second with parts that take no time")
        XCTAssertNil(d.live)
        XCTAssertEqual(events.all.suffix(2), ["presenter.stop", "headset.close"])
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
        try spin { d.status.state == .streaming }
        headset.onGone?()
        try spin { d.live == nil }
        XCTAssertEqual(d.status.endMessage, String(localized: L10n.appleVrHeadsetLeft))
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
        XCTAssertEqual(d.status.lines.map(\.text), [
            "core",
            L10n.appleOverlayVrMissed(value: "3 (1.5%)"),
            L10n.appleOverlayVrHeld(value: "4"),
            L10n.appleOverlayVrNoPose(value: "5"),
        ])
        fake.onState?(.ended(.stopped))
        XCTAssertEqual(d.status.lines, [])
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

    // MARK: Build

    private func workflow() throws -> String {
        let workflow = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent(".gitea/workflows/apple.yml")
        guard let text = try? String(contentsOf: workflow, encoding: .utf8) else {
            throw XCTSkip("no \(workflow.path) beside this source")
        }
        return text
    }

    /// The DMG step adds the exception this code reads; a typo on either side turns VR off.
    func testTheDmgBuildAddsTheExceptionThisCodeReads() throws {
        let text = try workflow()
        XCTAssertTrue(text.contains("\"Add :\(VrUsbAccess.exceptionKey) array\""))
        XCTAssertTrue(text.contains(
            "\"Add :\(VrUsbAccess.exceptionKey):0 string \(VrUsbAccess.userClient)\""))
    }

    /// The App Store archive leaves the private display call out, and is searched for its name.
    func testTheAppStoreBuildLeavesThePrivateDisplayCallOut() throws {
        let text = try workflow()
        let step = try XCTUnwrap(text.range(of: "- name: macOS App Store"))
        let store = text[step.upperBound...].components(separatedBy: "\n      - name:")[0]
        XCTAssertTrue(store.contains("SWIFT_ACTIVE_COMPILATION_CONDITIONS='$(inherited) PUNKTFUNK_APP_STORE'"))
        XCTAssertTrue(store.contains(#"grep -raq SLSConfigureDisplayIndependentOutput "${MAS_BIN%/Contents/MacOS/*}" || FOUND=$?"#))
        XCTAssertFalse(text[..<step.lowerBound].contains("(inherited) PUNKTFUNK_APP_STORE"), "the DMG keeps the call")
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

    private func dialOffer(_ settings: EffectiveSettings, hdr: Bool = false, pyroWave: Bool = true,
                           hw444: Bool = false, hw444TenBit: Bool = false) -> ConnectOffer {
        VrDial.offer(
            settings, headset: VrPresenterTests.optics.headset(refreshMilliHz: [90_000], peakOverSdrWhite: hdr ? 2.4 : 1),
            mode: (4000, 2040, 90), pyroWave: pyroWave, hw444: hw444, hw444TenBit: hw444TenBit)
    }

    /// HDR is asked for only with a headset that shows it and the player's setting on. The 10-bit SDR
    /// setting asks for nothing in VR.
    func testTheDialAsksForHdrWhereTheHeadsetShowsItAndThePlayerWantsIt() {
        let hdr = PunktfunkConnection.videoCap10Bit | PunktfunkConnection.videoCapHDR
        for tenBitSdr in [false, true] {
            for (wanted, shows, caps) in [(true, true, hdr), (false, true, 0), (true, false, 0), (false, false, 0)] {
                var s = EffectiveSettings()
                (s.hdrEnabled, s.tenBitSdr) = (wanted, tenBitSdr)
                XCTAssertEqual(dialOffer(s, hdr: shows).videoCaps, caps, "\(wanted) \(shows) \(tenBitSdr)")
            }
        }
        // The stream can be 8-bit SDR or HDR, so 4:4:4 takes a decoder for both depths.
        var s = EffectiveSettings()
        s.enable444 = true
        XCTAssertEqual(dialOffer(s, hdr: true, hw444: true).videoCaps, hdr)
        XCTAssertEqual(dialOffer(s, hdr: true, hw444: true, hw444TenBit: true).videoCaps, hdr | PunktfunkConnection.videoCap444)
        XCTAssertEqual(dialOffer(s, hw444: true).videoCaps, PunktfunkConnection.videoCap444)
    }

    /// A card's preset decides the codec and the rate of its VR stream, whatever the globals say;
    /// the host's own card takes the preset the host is bound to, and the globals without one.
    func testAPresetReachesTheDialOverTheGlobals() throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "vr-dial-tests"))
        defaults.removePersistentDomain(forName: "vr-dial-tests")
        defer { defaults.removePersistentDomain(forName: "vr-dial-tests") }
        defaults.set("hevc", forKey: DefaultsKey.codec)
        var pyro = StreamPreset(name: "PyroWave", id: "aaaaaaaaaaaa")
        pyro.overrides.codec = "pyrowave"
        pyro.overrides.bitrateKbps = 900_000
        let catalog = PresetCatalog(presets: [pyro])
        var desk = StoredHost(name: "Desk", address: "10.0.0.2")
        func dial(_ selection: PresetSelection) -> ConnectOffer {
            dialOffer(.resolve(host: desk, selection: selection, catalog: catalog, defaults: defaults))
        }
        XCTAssertEqual(dial(.inherit).preferredCodec, PunktfunkConnection.codecHEVC)
        XCTAssertEqual(dial(.preset(pyro.id)).preferredCodec, PunktfunkConnection.codecPyroWave)
        XCTAssertEqual(dial(.preset(pyro.id)).bitrateKbps, 900_000)
        desk.presetID = pyro.id
        XCTAssertEqual(dial(.inherit).preferredCodec, PunktfunkConnection.codecPyroWave)
        XCTAssertEqual(dial(.defaults).preferredCodec, PunktfunkConnection.codecHEVC)
    }

    /// The first dial and a redial name the profile the card shows, and none without a pick. The demo
    /// host resolves whichever profile a connect asks for.
    func testEveryDialPlaysAsTheProfileOnTheCard() throws {
        let demo = try XCTUnwrap(punktfunk_demo_host_start(UInt8(PUNKTFUNK_CODEC_HEVC)))
        defer { punktfunk_demo_host_stop(demo) }
        var pin = [UInt8](repeating: 0, count: 32)
        XCTAssertEqual(punktfunk_demo_host_fingerprint(demo, &pin), 0)
        for pick in [nil, ProfilePick(id: "9a3f1c2b7e40", remember: true), ProfilePick(id: "9a3f1c2b7e40")] {
            var desk = StoredHost(name: "Desk", address: "127.0.0.1", port: punktfunk_demo_host_port(demo))
            (desk.pinnedSHA256, desk.pickedProfile) = (Data(pin), pick)
            let played = OSAllocatedUnfairLock(initialState: [String?]())
            let rig = VrRig([.success(FakeVrLink()), .success(FakeVrLink())], waits: [.zero])
            rig.onDial = { [desk] headset in
                let connection = try VrDial.connect(
                    host: desk, settings: EffectiveSettings(), headset: headset, width: 2000, height: 1020,
                    refreshMilliHz: 90_000, identity: nil, pq: nil)
                played.withLock { $0.append(connection.resolvedProfileID) }
                connection.close()
            }
            rig.session.start()
            try rig.waitFor { rig.states.last == .streaming }
            rig.link(0).onEnd?(.connectionLost)
            try rig.waitFor { played.withLock { $0.count } == 2 && rig.states.last == .streaming }
            XCTAssertEqual(played.withLock { $0 }, [pick?.id, pick?.id])
            rig.session.stop()
            try rig.waitForEnd()
        }
    }

    /// The host hears the controller type the player set, and automatic without one. The demo host
    /// answers with the type a connect asks for.
    func testTheDialNamesThePlayersControllerType() throws {
        let demo = try XCTUnwrap(punktfunk_demo_host_start(UInt8(PUNKTFUNK_CODEC_HEVC)))
        defer { punktfunk_demo_host_stop(demo) }
        var pin = [UInt8](repeating: 0, count: 32)
        XCTAssertEqual(punktfunk_demo_host_fingerprint(demo, &pin), 0)
        var desk = StoredHost(name: "Desk", address: "127.0.0.1", port: punktfunk_demo_host_port(demo))
        desk.pinnedSHA256 = Data(pin)
        for (set, heard) in [(nil, .auto), (4, .dualShock4), (1, .xbox360)] as [(Int?, PunktfunkConnection.GamepadType)] {
            var settings = EffectiveSettings()
            if let set { settings.gamepadType = set }
            let connection = try VrDial.connect(
                host: desk, settings: settings, headset: VrPresenterTests.optics.headset(refreshMilliHz: [90_000]),
                width: 2000, height: 1020, refreshMilliHz: 90_000, identity: nil, pq: nil)
            XCTAssertEqual(connection.resolvedGamepad, heard)
            connection.close()
        }
    }

    /// The rate, the sound and 4:4:4 go out as a window session's would; the mode stays the
    /// headset's.
    func testTheDialCarriesWhatAVrStreamTakes() {
        var s = EffectiveSettings()
        (s.width, s.height, s.refreshHz, s.renderScale) = (1280, 720, 60, 2)
        s.bitrateKbps = 80_000
        s.audioChannels = 6
        s.audioFormat = AudioFormatChoice.lossless96.rawValue
        s.audioOutput = AudioOutput.both.rawValue
        s.enable444 = true
        s.mouseMode = MouseInputMode.desktop.rawValue
        let o = dialOffer(s, hw444: true)
        XCTAssertEqual([o.width, o.height, o.hz], [4000, 2040, 90])
        XCTAssertEqual(o.bitrateKbps, 80_000)
        XCTAssertEqual(o.audioChannels, 6)
        XCTAssertEqual(o.audioRateHz, 96_000)
        XCTAssertEqual(o.audioBits, 24)
        XCTAssertEqual(
            o.clientCaps,
            PunktfunkConnection.clientCapKeepHostAudio | PunktfunkConnection.clientCapPadAudio)
        XCTAssertEqual(o.videoCaps, PunktfunkConnection.videoCap444)
        XCTAssertEqual(dialOffer(s, hw444: false).videoCaps, 0, "no real-time 4:4:4 decoder")
        s.codec = "pyrowave"
        XCTAssertEqual(dialOffer(s, hw444: false).videoCaps, PunktfunkConnection.videoCap444)
        let plain = PunktfunkConnection.clientCapKeepHostAudio | PunktfunkConnection.clientCapPadAudio
        XCTAssertEqual(dialOffer(s, hw444: false).clientCaps,
                       plain | PunktfunkConnection.clientCapPyroWaveOnly444)
        XCTAssertEqual(dialOffer(s, hw444: true).clientCaps, plain)
        // VR offers no other codec: a pick of one reads as automatic.
        s.codec = "h264"
        let h264 = dialOffer(s)
        XCTAssertEqual(h264.videoCodecs, PunktfunkConnection.codecHEVC | PunktfunkConnection.codecPyroWave)
        XCTAssertEqual(h264.preferredCodec, 0)
    }
}

/// Counts the 10 ms sleeps of a thread of its own: time as a slow machine has it.
private final class Beats: @unchecked Sendable {
    private let lock = NSLock()
    private var beats = 0
    var count: Int { lock.withLock { beats } }

    init() {
        Thread.detachNewThread { [weak self] in
            while self?.beat() != nil { Thread.sleep(forTimeInterval: 0.01) }
        }
    }

    private func beat() { lock.withLock { beats += 1 } }
}

/// A VR stream that does nothing but count, and reports the states a test gives it.
final class FakeVrControl: VrStreamControl {
    var onState: (@MainActor (VrStreamState) -> Void)?
    var statsValue = VrStreamStats()
    private(set) var starts = 0
    private(set) var stops = 0
    var onStop: (() -> Void)?
    /// The stops it had when asked to wait for the controllers; nil when never asked.
    private(set) var stopsBeforeWait: Int?
    /// Each card of text it was handed, in order.
    private(set) var said: [VrWords?] = []
    var worn = true

    func start() { starts += 1 }
    func stop() {
        stops += 1
        onStop?()
    }
    func waitForControllers() { stopsBeforeWait = stops }
    func say(_ words: VrWords?) { said.append(words) }
    func stats() -> VrStreamStats { statsValue }
    var mirror: NSView?
    private(set) var mirrorsAsked = 0
    func makeMirror() -> NSView? {
        mirrorsAsked += 1
        return mirror
    }
}
#endif
