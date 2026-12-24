// A flat game in a VR stream, from the ask to the room screen, over a fake link with two streams: what
// the host's layout shows and hides, what a decoder may still hand on, and what a stream pays without one.

#if os(macOS)
import Foundation
import XCTest
@testable import PunktfunkKit

final class VrRoomScreenFeedTests: XCTestCase {
    /// What happened to the room screen and its decoder, in order.
    private func room(_ rig: VrRig) -> [String] { rig.events.all.filter { $0.hasPrefix("room.") && $0 != "room.picture.begin" } }

    private func streaming(_ links: [FakeVrLink] = [FakeVrLink()], waits: [Duration] = []) throws -> VrRig {
        let rig = VrRig(links.map { .success($0) }, waits: waits)
        rig.session.start()
        try rig.waitFor { rig.states.last == .streaming }
        return rig
    }

    /// Until the session has read the layout as it is now, and acted on it.
    private func waitForLooks(_ rig: VrRig, _ link: FakeVrLink) throws {
        let from = link.looks
        try rig.waitFor { link.looks >= from + 2 }
    }

    /// A stream whose host names the screen, with one picture on it.
    private func showing(_ links: [FakeVrLink] = [FakeVrLink()], waits: [Duration] = []) throws -> VrRig {
        let rig = try streaming(links, waits: waits)
        links[0].tell(named: true)
        try rig.waitFor { !links[0].roomScreens.isEmpty }
        links[0].roomScreens[0].picture(FakeVrLink.image())
        XCTAssertEqual(room(rig), ["room.shown", "room.start", "room.picture"])
        return rig
    }

    func testEveryConnectAsksForTheRoomScreenBesideTheEyes() {
        for hz in [UInt32(90), 120] {
            let ask = VrDial.screens(beside: (4000, 2040, hz))
            XCTAssertEqual(ask.records.map(\.index), [0, 1])
            XCTAssertEqual(ask.records.map { [$0.width, $0.height, $0.refresh_hz] }, [[4000, 2040, hz], [2560, 1440, hz]])
            XCTAssertEqual(ask.records.map(\.x), [0, 4000])
            XCTAssertEqual(ask.records.map(\.primary), [1, 0])
            XCTAssertTrue(ask.views.isEmpty && ask.areas.isEmpty)
        }
    }

    // MARK: Without a flat game

    /// A host without further screens sends no layout; one with them names the eyes alone until a flat
    /// game runs. Neither gets a decoder, and the presenter hears of no screen, so it makes no texture
    /// for one (`VrRoomScreenTests.testNoScreenCostsNothing`).
    func testAStreamWithoutAFlatGameMakesNothing() throws {
        for layouts in [0, 1, 3] {
            let link = FakeVrLink(), rig = try streaming([link])
            for _ in 0..<layouts {
                link.tell(named: false)
                try waitForLooks(rig, link)
            }
            try waitForLooks(rig, link)
            rig.session.stop()
            try rig.waitForEnd()
            XCTAssertEqual(room(rig), [], "\(layouts) layouts")
        }
    }

    // MARK: The layout

    /// Each flat game gets a decoder of its own. The screen leaves before the decoder is stopped, which
    /// takes a while.
    func testTheLayoutShowsAndHidesTheScreen() throws {
        let link = FakeVrLink(), rig = try showing([link])
        try waitForLooks(rig, link)
        link.tell(named: true)
        try waitForLooks(rig, link)
        XCTAssertEqual(room(rig).count, 3, "a layout that still names it changes nothing")
        link.tell(named: false)
        try rig.waitFor { self.room(rig).last == "room.stop" }
        XCTAssertEqual(room(rig).suffix(2), ["room.hidden", "room.stop"])
        link.tell(named: true)
        try rig.waitFor { link.roomScreens.count == 2 }
        link.roomScreens[0].picture(FakeVrLink.image())
        XCTAssertEqual(room(rig).suffix(2), ["room.shown", "room.start"], "the last game's picture stays out")
        link.roomScreens[1].picture(FakeVrLink.image())
        XCTAssertEqual(room(rig).last, "room.picture")
        XCTAssertEqual(rig.session.stats().framesReceived, 0, "not the eyes'")
        rig.session.stop()
        try rig.waitForEnd()
    }

    /// The decoder's callback is in the presenter as the layout drops the screen: `hidden` waits for it.
    /// A picture that comes as the screen is hidden, or later, goes nowhere.
    func testTheScreenIsHiddenOnlyOnceNoPictureIsUnderWay() throws {
        let link = FakeVrLink(), rig = try showing([link]), presenter = try XCTUnwrap(rig.presenter)
        let gate = DispatchSemaphore(value: 0), done = DispatchGroup()
        presenter.roomScreenGate = gate
        presenter.onHidden = { [unowned link] in link.roomScreens[0].picture(FakeVrLink.image()) }
        DispatchQueue.global().async(group: done) { link.roomScreens[0].picture(FakeVrLink.image()) }
        try rig.waitFor { rig.events.all.last == "room.picture.begin" }
        let looks = link.looks
        link.tell(named: false)
        try rig.waitFor { link.looks > looks }
        Thread.sleep(forTimeInterval: 0.3)
        XCTAssertFalse(room(rig).contains("room.hidden"), "the picture is still under way")
        gate.signal()
        done.wait()
        try rig.waitFor { self.room(rig).last == "room.stop" }
        XCTAssertEqual(room(rig).suffix(3), ["room.picture", "room.hidden", "room.stop"])
        presenter.roomScreenGate = nil
        link.roomScreens[0].picture(FakeVrLink.image())
        XCTAssertEqual(room(rig).last, "room.stop", "a late one")
        rig.session.stop()
        try rig.waitForEnd()
    }

    // MARK: A decoder that ends

    /// A feed on a clock of its own, whose host names the screen.
    private final class Clocked {
        let events = VrEvents(), link = FakeVrLink(), control = DispatchQueue(label: "test")
        var time = 100.0
        private let presenter: FakeVrPresenter
        private var feed: VrRoomScreenFeed!

        init() {
            presenter = FakeVrPresenter(events: events, fails: false)
            feed = VrRoomScreenFeed(control: control, now: { [unowned self] in time }, presenter: { [presenter] in presenter })
            link.events = events
            link.tell(named: true)
            look()
        }

        /// `s` seconds after what the control queue already has to do.
        func look(after s: Double = 0) {
            control.sync {
                time += s
                feed.look(at: link)
            }
        }
        func count(_ event: String) -> Int { events.all.filter { $0 == event }.count }
        var screen: [String] { events.all.filter { ["room.shown", "room.hidden"].contains($0) } }
    }

    /// The screen keeps its last picture. A new decoder comes 2 s later, three times in one layout; then
    /// the screen goes, and the host is asked once for the eyes alone. Its answer starts nothing. A layout
    /// that names the screen all the same starts the count again. One that can't start counts like one that
    /// ended.
    func testADecoderThatEndsIsMadeAgainAFewTimes() {
        let c = Clocked(), link = c.link
        for retry in 1...3 {
            if retry == 2 { link.roomScreenFails = true }
            if retry < 3 { link.roomScreens[retry - 1].end() }
            c.control.sync {}
            XCTAssertEqual(c.screen, ["room.shown"])
            XCTAssertEqual(c.count("room.eyesOnly"), 0, "a retry is left")
            c.look(after: 1.9)
            XCTAssertEqual(c.count("room.start"), retry, "too soon")
            c.look(after: 0.2)
            XCTAssertEqual(c.count("room.start"), retry + 1)
        }
        XCTAssertEqual(c.events.all.suffix(3), ["room.hidden", "room.eyesOnly", "room.stop"], "given up")
        c.look(after: 60)
        XCTAssertEqual([c.count("room.start"), c.count("room.eyesOnly")], [4, 1], "for good")
        link.roomScreenFails = false
        link.tell(named: true)
        c.look()
        XCTAssertEqual(c.count("room.start"), 5)
        link.roomScreens[0].end()
        c.look()
        XCTAssertEqual(c.count("room.stop"), 4, "an older decoder's end stops nothing")
        XCTAssertEqual(c.screen, ["room.shown", "room.hidden", "room.shown"])
    }

    /// A decoder that fails every picture may never say so. Without one 3 s after its start it counts as
    /// ended, and its late pictures go nowhere. One picture is enough: later silence is no end.
    func testADecoderWithoutAPictureCountsAsEnded() {
        let c = Clocked()
        for retry in 1...4 {
            c.look(after: 2.9)
            XCTAssertEqual(c.count("room.stop"), retry - 1, "it may still come")
            c.look(after: 0.2)
            XCTAssertEqual(c.count("room.stop"), retry)
            c.link.roomScreens[retry - 1].picture(FakeVrLink.image())
            c.look(after: 2.1)
            XCTAssertEqual(c.count("room.start"), min(retry + 1, 4))
        }
        XCTAssertEqual(c.count("room.picture"), 0)
        XCTAssertEqual(c.screen, ["room.shown", "room.hidden"])
        XCTAssertEqual(c.count("room.eyesOnly"), 1)
        c.link.tell(named: true)
        c.look()
        c.link.roomScreens[4].picture(FakeVrLink.image())
        c.look(after: 600)
        XCTAssertEqual([c.count("room.start"), c.count("room.stop")], [5, 4])
        XCTAssertEqual(c.screen.last, "room.shown")
        c.link.roomScreens[4].end()
        c.look(after: 2.1)
        c.look(after: 3.1)
        XCTAssertEqual([c.count("room.start"), c.count("room.stop")], [6, 6], "the next one owes a picture of its own")
    }

    /// The host dropped the screen and named it again between two looks. The old stream's decoder ends
    /// after the look that saw the new layout: the new stream's comes at once, with every retry left.
    func testTheEndOfAnOlderLayoutsDecoderCountsForNothing() {
        let c = Clocked()
        c.link.tell(named: false)
        c.link.tell(named: true)
        c.look()
        c.link.roomScreens[0].end()
        c.look()
        XCTAssertEqual(c.count("room.start"), 2)
        for retry in 1...3 {
            c.link.roomScreens[retry].end()
            c.look(after: 2.1)
        }
        XCTAssertEqual(c.count("room.start"), 5)
        XCTAssertEqual(c.screen, ["room.shown"])
        XCTAssertEqual(c.count("room.eyesOnly"), 0, "every retry was left")
    }

    /// The game ends, and with it the last decoder left, before the next look at the layout. That is no
    /// failure: the next flat game gets its screen.
    func testTheEndOfAGameIsNoFailure() {
        let c = Clocked()
        for retry in 0..<3 {
            c.link.roomScreens[retry].end()
            c.look(after: 2.1)
        }
        c.link.roomScreens[3].picture(FakeVrLink.image())
        c.link.tell(named: false)
        c.link.roomScreens[3].end()
        c.look()
        XCTAssertEqual(c.screen, ["room.shown", "room.hidden"])
        XCTAssertEqual(c.count("room.eyesOnly"), 0)
        c.link.tell(named: true)
        c.look()
        XCTAssertEqual(c.count("room.start"), 5)
        XCTAssertEqual(c.screen.last, "room.shown")
    }

    /// Ends far apart in one long game never use up the retries, as long as each decoder showed pictures
    /// for a minute. One that showed a picture and ended sooner counts as a failure, whatever came before.
    func testADecoderThatWorkedForAMinuteStartsTheCountAgain() {
        for (lived, starts, asks) in [(60.1, 7, 0), (59.0, 4, 1)] {
            let c = Clocked()
            for decoder in 0..<6 where c.link.roomScreens.count > decoder {
                c.link.roomScreens[decoder].picture(FakeVrLink.image())
                c.look(after: lived)
                c.link.roomScreens[decoder].end()
                c.look(after: 2.1)
            }
            XCTAssertEqual([c.count("room.start"), c.count("room.eyesOnly")], [starts, asks], "\(lived) s each")
        }
        let c = Clocked()
        for decoder in 0..<8 where c.link.roomScreens.count > decoder {
            c.link.roomScreens[decoder].picture(FakeVrLink.image())
            if decoder == 3 { c.look(after: 600) }
            c.link.roomScreens[decoder].end()
            c.look(after: 2.1)
        }
        XCTAssertEqual([c.count("room.start"), c.count("room.eyesOnly")], [7, 1], "three retries after the one that worked")
    }

    /// The ask for the eyes alone keeps the eyes' record: a list without it names no first screen.
    func testTheAskForTheEyesAloneDropsTheRoomScreenOnly() {
        let both = VrDial.screens(beside: (4000, 2040, 90)).records
        let ask = VrConnectionLink.eyesOnly(both)
        XCTAssertEqual(ask.map { [UInt32($0.index), $0.width, $0.height, $0.refresh_hz] }, [[0, 4000, 2040, 90]])
        XCTAssertEqual(ask.map(\.primary), [1])
    }

    // MARK: The end and the redial

    /// Every end takes the screen away before the presenter stops, and before the headset says why the
    /// stream ended. No picture comes after it.
    func testAnEndTakesTheScreenAway() throws {
        for (worn, end) in [(false, { $0.session.stop() }), (true, { $0.link(0).onEnd?(.hostEnded) }), (false, { $0.headset.onGone?() })]
            as [(Bool, (VrRig) -> Void)] {
            let link = FakeVrLink(), rig = try showing([link]), presenter = try XCTUnwrap(rig.presenter)
            rig.headset.sensor = worn
            var atTheEnd: [String] = []
            rig.onState = { [unowned self, unowned rig] in if case .ending = $0 { atTheEnd = self.room(rig) } }
            end(rig)
            if worn {
                try rig.waitFor { rig.states.last == .ending(.hostEnded) }
                XCTAssertEqual(atTheEnd.last, "room.hidden")
                rig.session.stop()
            }
            try rig.waitForEnd()
            link.roomScreens[0].picture(FakeVrLink.image())
            XCTAssertEqual(room(rig), ["room.shown", "room.start", "room.picture", "room.hidden"])
            let all = rig.events.all
            XCTAssertLessThan(try XCTUnwrap(all.firstIndex(of: "room.hidden")), try XCTUnwrap(all.firstIndex(of: "presenter.stop")))
            withExtendedLifetime(presenter) {}
        }
    }

    /// The screen keeps its last picture while the link is lost and goes when the next one lands, whose
    /// host may name it again or never send a layout.
    func testARedialKeepsTheScreenUntilItLands() throws {
        for again in [true, false] {
            let links = [FakeVrLink(), FakeVrLink()], rig = try showing(links, waits: [.milliseconds(300)])
            links[0].onEnd?(.connectionLost)
            try rig.waitFor { rig.states.last == .reconnecting }
            links[0].roomScreens[0].picture(FakeVrLink.image())
            links[0].roomScreens[0].end()
            XCTAssertEqual(room(rig), ["room.shown", "room.start", "room.picture"], "the last picture stays")
            try rig.waitFor { rig.states.last == .streaming }
            XCTAssertEqual(room(rig).last, "room.hidden")
            if again { links[1].tell(named: true) }
            try waitForLooks(rig, links[1])
            XCTAssertEqual(Array(room(rig).dropFirst(4)), again ? ["room.shown", "room.start"] : [])
            links[0].roomScreens[0].picture(FakeVrLink.image())
            XCTAssertNotEqual(room(rig).last, "room.picture", "the old link's")
            if again {
                links[1].roomScreens[0].picture(FakeVrLink.image())
                XCTAssertEqual(room(rig).last, "room.picture")
            }
            rig.session.stop()
            try rig.waitForEnd()
        }
    }
}
#endif
