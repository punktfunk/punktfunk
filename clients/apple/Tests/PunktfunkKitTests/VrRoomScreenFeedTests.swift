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

    /// The screen keeps its last picture. A new decoder comes 2 s later, three times in one layout, and
    /// the next layout starts the count again. One that can't start counts like one that ended.
    func testADecoderThatEndsIsMadeAgainAFewTimes() {
        let events = VrEvents(), link = FakeVrLink(), presenter = FakeVrPresenter(events: events, fails: false)
        let control = DispatchQueue(label: "test")
        var time = 100.0
        let feed = VrRoomScreenFeed(control: control, now: { time }, presenter: { presenter })
        func look() { control.sync { feed.look(at: link) } }
        func starts() -> Int { events.all.filter { $0 == "room.start" }.count }
        link.events = events
        link.tell(named: true)
        look()
        for retry in 1...3 {
            if retry == 2 { link.roomScreenFails = true }
            if retry < 3 { link.roomScreens[retry - 1].end() }
            control.sync {}
            time += 1.9
            look()
            XCTAssertEqual(starts(), retry, "too soon")
            time += 0.2
            look()
            XCTAssertEqual(starts(), retry + 1)
        }
        time += 60
        look()
        XCTAssertEqual(starts(), 4, "given up in this layout")
        link.roomScreenFails = false
        link.tell(named: true)
        look()
        XCTAssertEqual(starts(), 5)
        link.roomScreens[0].end()
        look()
        XCTAssertEqual(events.all.filter { $0 == "room.stop" }.count, 4, "an older decoder's end stops nothing")
        XCTAssertEqual(events.all.filter { ["room.shown", "room.hidden"].contains($0) }, ["room.shown"])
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
