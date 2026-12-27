// A Steam Controller keeps its player number from the menus into the stream that captures it, and
// a controller numbered after it opens after it. No hardware: the menus' pad is a card the test
// connects, the Mac's GameController twin a snapshot controller with that name.

import GameController
import XCTest

@testable import PunktfunkKit

@MainActor
final class Sc2ClaimTests: XCTestCase {
    private let manager = GamepadManager.shared

    /// GameController names this Mac's own controllers a moment after the first ask.
    override func setUp() async throws {
        try await Task.sleep(for: .milliseconds(300))
    }

    private final class Twin: GCController {
        override var vendorName: String? { "Steam Controller Test" }
    }

    private func discovered(_ c: GCController) -> GamepadManager.DiscoveredController {
        .init(
            id: "sc2-claim", name: "Pad", productCategory: "Pad", isExtended: true, kind: .xbox360,
            hasLight: false, hasHaptics: false, hasMotion: false, hasAdaptiveTriggers: false,
            batteryLevel: nil, isCharging: false, controller: c)
    }

    /// Change order, with `pads` pressing in turn.
    private func order(_ pads: [Int32]) {
        manager.order("start", by: self)
        for pad in pads { manager.pressed(handle: pad) }
        manager.order("done", by: self)
    }

    private func leave(_ pads: [Int32]) {
        for pad in pads {
            manager.forget(String(pad))
            manager.feed(["event": "gone", "pad": pad])
        }
    }

    func testTheMenusPadIsClaimedUnderItsNumber() throws {
        let other = discovered(GCController.withExtendedGamepad())
        let before = manager.forwarded
        manager.count(before + [other])
        let builtIn = try XCTUnwrap(manager.handle(for: other))
        let steam = manager.connectExternal(key: "sc2:test", atStart: true)
        manager.sc2Pad = steam
        defer {
            manager.count(before)
            leave([steam])
        }
        XCTAssertNil(manager.sc2Card?.number, "it rests until its first press")
        XCTAssertFalse(manager.waitsForSc2(other))

        order([steam, builtIn])
        XCTAssertEqual(manager.sc2Card?.number, 1)
        XCTAssertEqual(manager.card(for: other)?.number, 2)

        let claimed = try XCTUnwrap(manager.claimSc2Pad(.steamController2))
        XCTAssertEqual(claimed.handle, steam)
        XCTAssertEqual(claimed.index, 0)
        XCTAssertTrue(manager.board.placed(0))
        XCTAssertNil(manager.sc2Pad, "the capture has the card now")
        XCTAssertTrue(manager.waitsForSc2(other), "its arrival is not sent yet")
        manager.claimSc2(0, kind: nil)
        XCTAssertFalse(manager.waitsForSc2(other))
        manager.forget(String(builtIn))
    }

    /// Without Change order a game's own order is by who plays first, so nobody waits.
    func testNobodyWaitsForAnUnplacedSteamController() throws {
        let other = discovered(GCController.withExtendedGamepad())
        let before = manager.forwarded
        let steam = manager.connectExternal(key: "sc2:test")
        manager.count(before + [other])
        manager.sc2Pad = steam
        defer {
            manager.count(before)
            leave([steam])
        }
        let claimed = try XCTUnwrap(manager.claimSc2Pad(.steamController2))
        XCTAssertEqual(claimed.handle, steam)
        XCTAssertFalse(manager.waitsForSc2(other))
        manager.claimSc2(0, kind: nil)
    }

    /// A Mac's menus count the GameController twin. The claim takes that card, and the twin that
    /// stays connected does not end it.
    func testAMacsTwinHandsItsCardToTheClaim() throws {
        let twin = discovered(Twin())
        manager.count(manager.forwarded + [twin])
        manager.controllers.append(twin)
        let pad = try XCTUnwrap(manager.handle(for: twin))
        defer { leave([pad]) }
        order([pad])

        let claimed = try XCTUnwrap(manager.claimSc2Pad(.steamController2Puck))
        XCTAssertEqual(claimed.handle, pad)
        XCTAssertEqual(claimed.index, 0)
        XCTAssertEqual(manager.steamController2Claims, 1, "the twin is suppressed")
        XCTAssertNil(manager.handle(for: twin))
        XCTAssertEqual(manager.board.card(pad)?.number, 1)

        // The stream ends: the twin is a controller of its own again, with the same card.
        manager.controllers.append(twin)
        manager.sc2Lent[ObjectIdentifier(twin.controller)] = pad
        manager.count(manager.forwarded + [twin])
        manager.releaseExternalPad(pad)
        XCTAssertEqual(manager.handle(for: twin), pad)
        XCTAssertEqual(manager.card(for: twin)?.number, 1)
        XCTAssertEqual(manager.card(for: twin)?.placed, true)
        manager.claimSc2(0, kind: nil)
    }

    /// With no card, a claimed pad joins the rules in use at once.
    func testAPadWithNoCardGetsOne() throws {
        let claimed = try XCTUnwrap(manager.claimSc2Pad(.steamController))
        XCTAssertLessThan(claimed.handle, 0)
        XCTAssertEqual(manager.board.card(claimed.handle)?.number.map(UInt32.init), claimed.index + 1)
        leave([claimed.handle])
    }
}
